//! Unix（Linux systemd / macOS launchd）特权后台服务实现。
//!
//! 职责：
//! - 通过 Unix Domain Socket（`0600`，归属 `owner_uid`，父目录 `root:root 0755`）提供同构 `procsvc-proto` 会话；
//! - 校验连接方 UID 仅放行安装时登记的 `owner_uid`（以及 root），占线时立即返回 `service busy`；
//! - 并发监听 `SIGTERM` / `SIGINT`，即使桌面端保持在线也能即时中断会话并回收 `routa-mihomo`；
//! - 在 `owner.json` 记录服务与内核的 SHA-256 指纹，供桌面端升级检测；
//! - 提供 `--install` / `--uninstall` / `--check-install` / `--service` 子命令。

use std::collections::HashSet;
use std::ffi::{CStr, CString, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, ExitCode};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "macos")]
use routa_procsvc_proto::UNIX_SERVICE_ID;
use routa_procsvc_proto::{
    decode, decode_len, encode, Action, DesiredState, FaultPolicy, GuardBackendState,
    Interruption, InterruptionReason, Request, ResolvedLanguage, Response, RuleSpec, RuleStatus,
    RuleStatusReason, SvcStatus, PROTO_VERSION, UNIX_SOCKET_PATH,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{watch, Mutex};
use tokio::time::Instant;

use crate::core_host::{verify_binary, CoreHost, Prepared};
use crate::engine::{ConnKiller, Guard};
use crate::fallback::{fallback, RoutaGone};
#[cfg(target_os = "linux")]
use crate::linux_guard::{cleanup_pinned_filters, LinuxGuard};
#[cfg(target_os = "linux")]
use crate::linux_tcpkill::LinuxConnKiller;
use crate::persist;
use crate::reconcile::{exe_key, guard_exes, Reconciler};
use crate::validate::validate_desired;

const USAGE: &str = "Usage:
  routa-procsvc --service
  routa-procsvc --install --owner-uid <UID> --source <dir>
  routa-procsvc --uninstall
  routa-procsvc --cleanup
  routa-procsvc --check-install --source <dir> --owner-uid <UID>
  routa-procsvc --watch-parent-eof --child-pid <PID> [--workdir <dir>]
All commands accept --error-file <new-path> and --lang <tag>.";

#[cfg(target_os = "macos")]
const INSTALL_DIR: &str = "/Library/Application Support/Routa/service";
#[cfg(not(target_os = "macos"))]
const INSTALL_DIR: &str = "/usr/local/libexec/routa-procsvc";

#[cfg(target_os = "macos")]
const DATA_DIR: &str = "/Library/Application Support/Routa";
#[cfg(not(target_os = "macos"))]
const DATA_DIR: &str = "/var/lib/routa-procsvc";

#[cfg(target_os = "macos")]
const LAUNCHD_PLIST: &str = "/Library/LaunchDaemons/com.routa.procsvc.plist";
#[cfg(not(target_os = "macos"))]
const SYSTEMD_UNIT: &str = "/etc/systemd/system/routa-procsvc.service";
#[cfg(not(target_os = "macos"))]
const POLKIT_RULES_DIR: &str = "/etc/polkit-1/rules.d";
#[cfg(not(target_os = "macos"))]
const POLKIT_RULE_PATH: &str = "/etc/polkit-1/rules.d/60-routa-procsvc.rules";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct OwnerMeta {
    owner_uid: u32,
    proto_version: u32,
    #[serde(default)]
    service_sha256: String,
    #[serde(default)]
    core_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app_path: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum CliCommand {
    Service,
    Install { owner_uid: u32, source: PathBuf },
    Uninstall,
    Cleanup,
    CheckInstall { owner_uid: u32, source: PathBuf },
    WatchParentEof { child_pid: u32, workdir: Option<PathBuf> },
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn take_error_file(args: Vec<OsString>) -> (Vec<OsString>, Result<Option<PathBuf>, String>) {
    let mut rest = Vec::with_capacity(args.len());
    let mut file = Ok(None);
    let mut iter = args.into_iter();
    while let Some(a) = iter.next() {
        if a != "--error-file" {
            rest.push(a);
            continue;
        }
        file = match (file, iter.next()) {
            (Ok(None), Some(p)) => Ok(Some(PathBuf::from(p))),
            (Ok(None), None) => Err("missing value for --error-file".to_string()),
            (Ok(Some(_)), _) => Err("duplicate argument: --error-file".to_string()),
            (Err(e), _) => Err(e),
        };
    }
    (rest, file)
}

fn write_error_file(path: &Path, msg: &str) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o644)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(msg.as_bytes()).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}

fn parse_args(args: Vec<OsString>) -> Result<CliCommand, String> {
    if args.is_empty() {
        return Ok(CliCommand::Service);
    }
    let first = args[0].to_string_lossy();
    match first.as_ref() {
        "--service" if args.len() == 1 => Ok(CliCommand::Service),
        "--uninstall" if args.len() == 1 => Ok(CliCommand::Uninstall),
        "--cleanup" if args.len() == 1 => Ok(CliCommand::Cleanup),
        "--install" | "--check-install" => {
            let mut owner_uid: Option<u32> = None;
            let mut source: Option<PathBuf> = None;
            let mut i = 1;
            while i < args.len() {
                let flag = args[i].to_string_lossy();
                let next = args
                    .get(i + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                match flag.as_ref() {
                    "--owner-uid" => {
                        let raw = next.to_string_lossy();
                        owner_uid = Some(
                            raw.parse::<u32>()
                                .map_err(|_| format!("invalid --owner-uid: {raw}"))?,
                        );
                    }
                    "--source" => {
                        source = Some(PathBuf::from(next));
                    }
                    other => return Err(format!("unknown argument: {other}")),
                }
                i += 2;
            }
            let owner_uid = owner_uid.ok_or_else(|| "missing --owner-uid".to_string())?;
            let source = source.ok_or_else(|| "missing --source".to_string())?;
            if first == "--install" {
                Ok(CliCommand::Install { owner_uid, source })
            } else {
                Ok(CliCommand::CheckInstall { owner_uid, source })
            }
        }
        "--watch-parent-eof" => {
            let mut child_pid: Option<u32> = None;
            let mut workdir: Option<PathBuf> = None;
            let mut i = 1;
            while i < args.len() {
                let flag = args[i].to_string_lossy();
                let next = args
                    .get(i + 1)
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                match flag.as_ref() {
                    "--child-pid" => {
                        let raw = next.to_string_lossy();
                        child_pid = Some(
                            raw.parse::<u32>()
                                .map_err(|_| format!("invalid --child-pid: {raw}"))?,
                        );
                    }
                    "--workdir" => {
                        workdir = Some(PathBuf::from(next));
                    }
                    other => return Err(format!("unknown argument: {other}")),
                }
                i += 2;
            }
            let child_pid = child_pid.ok_or_else(|| "missing --child-pid".to_string())?;
            Ok(CliCommand::WatchParentEof { child_pid, workdir })
        }
        other => Err(format!("unknown argument: {other}")),
    }
}

fn require_root(lang: ResolvedLanguage) -> Result<(), (u8, String)> {
    if unsafe { libc::geteuid() } != 0 {
        return Err((2, crate::admin_required_message(lang)));
    }
    Ok(())
}

fn run_cmd(program: &str, args: &[&str]) -> Result<(), String> {
    let out = StdCommand::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run {program}: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(format!("{program} {:?} failed: {detail}", args));
    }
    Ok(())
}

fn copy_exec(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("source binary must be a regular file: {}", src.display()));
    }
    let tmp = dst.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    fs::copy(src, &tmp).map_err(|e| format!("failed to copy {}: {e}", src.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("failed to chmod {}: {e}", tmp.display()))?;
    fs::rename(&tmp, dst).map_err(|e| format!("failed to install {}: {e}", dst.display()))?;
    Ok(())
}

fn owner_meta_path() -> PathBuf {
    Path::new(INSTALL_DIR).join("owner.json")
}

fn read_owner_meta() -> Option<OwnerMeta> {
    let bytes = fs::read(owner_meta_path()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_owner_meta_atomic(meta: &OwnerMeta) -> Result<(), String> {
    let meta_bytes = serde_json::to_vec_pretty(meta).map_err(|e| e.to_string())?;
    let meta_path = owner_meta_path();
    let meta_tmp = meta_path.with_extension("tmp");
    fs::write(&meta_tmp, &meta_bytes).map_err(|e| e.to_string())?;
    fs::set_permissions(&meta_tmp, fs::Permissions::from_mode(0o644))
        .map_err(|e| e.to_string())?;
    fs::rename(&meta_tmp, &meta_path).map_err(|e| e.to_string())
}

fn is_transient_or_trash_component(comp: &str) -> bool {
    comp.eq_ignore_ascii_case(".Trash")
        || comp.eq_ignore_ascii_case(".Trashes")
        || comp.eq_ignore_ascii_case("AppTranslocation")
}

/// Extracts the outermost `*.app` bundle root from an executable or `--source` directory path,
/// rejecting relative paths, Trash directories, and Gatekeeper AppTranslocation mounts.
fn extract_macos_app_bundle_root(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    for comp in path.components() {
        if let std::path::Component::Normal(os) = comp {
            if let Some(s) = os.to_str() {
                if is_transient_or_trash_component(s) {
                    return None;
                }
            }
        }
    }
    let mut outermost: Option<&Path> = None;
    for anc in path.ancestors() {
        if anc
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            outermost = Some(anc);
        }
    }
    let bundle = outermost?;
    bundle
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|_| bundle.to_path_buf())
}

#[cfg(any(target_os = "macos", test))]
fn is_routa_macos_main_executable_path(exe_path: &str) -> bool {
    let trimmed = exe_path.trim_end_matches('/');
    trimmed
        .to_ascii_lowercase()
        .ends_with(".app/contents/macos/routa")
}

#[cfg(any(target_os = "macos", test))]
fn standard_app_bundle_exists(system_apps_dir: &Path, owner_home_dir: Option<&Path>) -> bool {
    // Fail-safe: if owner home directory cannot be resolved, do not declare standard paths absent.
    let Some(home) = owner_home_dir else {
        return true;
    };
    let user_apps = home.join("Applications");
    for dir in [system_apps_dir, user_apps.as_path()] {
        for name in ["Routa.app", "routa.app"] {
            if dir.join(name).exists() {
                return true;
            }
        }
    }
    false
}

#[cfg(any(target_os = "macos", test))]
const SELF_CLEANUP_REQUIRED_TICKS: u32 = 5;

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct SelfCleanupSnapshot {
    is_idle: bool,
    owner_uid: u32,
    registered_app_path: Option<PathBuf>,
    console_uid: Option<u32>,
    parent_mounted: bool,
    original_app_exists: bool,
    standard_location_app_exists: bool,
    owner_routa_process_running: bool,
}

#[cfg(any(target_os = "macos", test))]
impl SelfCleanupSnapshot {
    fn all_gates_passed(&self) -> bool {
        if !self.is_idle || self.owner_uid == 0 || self.registered_app_path.is_none() {
            return false;
        }
        // Gate 1 (Session & Volume): owner is actively logged into GUI console & parent dir is mounted.
        if self.console_uid != Some(self.owner_uid) || !self.parent_mounted {
            return false;
        }
        // Gate 2 (Multi-path Absence & Process Table): original path gone, neither /Applications
        // nor ~/Applications has {Routa,routa}.app, and no live */Contents/MacOS/routa process runs.
        !self.original_app_exists
            && !self.standard_location_app_exists
            && !self.owner_routa_process_running
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default)]
struct SelfCleanupTracker {
    consecutive_ticks: u32,
}

#[cfg(any(target_os = "macos", test))]
impl SelfCleanupTracker {
    #[cfg(target_os = "macos")]
    fn reset(&mut self) {
        self.consecutive_ticks = 0;
    }

    fn observe(&mut self, snap: &SelfCleanupSnapshot) -> bool {
        if snap.all_gates_passed() {
            self.consecutive_ticks = self.consecutive_ticks.saturating_add(1);
            self.consecutive_ticks >= SELF_CLEANUP_REQUIRED_TICKS
        } else {
            self.consecutive_ticks = 0;
            false
        }
    }
}

#[cfg(target_os = "macos")]
fn console_owner_uid() -> Option<u32> {
    fs::metadata("/dev/console").ok().map(|m| m.uid())
}

#[cfg(target_os = "macos")]
fn resolve_user_home_dir(uid: u32) -> Option<PathBuf> {
    let mut buf_len = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
    if buf_len <= 0 {
        buf_len = 4096;
    }
    let mut buf = vec![0u8; buf_len as usize];
    loop {
        let mut pwd = unsafe { std::mem::zeroed::<libc::passwd>() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let rc = unsafe {
            libc::getpwuid_r(
                uid as libc::uid_t,
                &mut pwd,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if rc == 0 {
            if result.is_null() || pwd.pw_dir.is_null() {
                return None;
            }
            let raw = unsafe { CStr::from_ptr(pwd.pw_dir) }.to_str().ok()?.trim();
            return (!raw.is_empty()).then(|| PathBuf::from(raw));
        }
        if rc == libc::ERANGE && buf.len() < 1024 * 1024 {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        return None;
    }
}

#[cfg(target_os = "macos")]
fn owner_has_running_routa_process(owner_uid: u32) -> bool {
    use libproc::libproc::proc_pid::pidpath;
    use libproc::processes::{pids_by_type, ProcFilter};

    let Ok(euid_pids) = pids_by_type(ProcFilter::ByUID { uid: owner_uid }) else {
        // Fail-safe: if kernel PID enumeration fails, assume running to prevent false uninstall.
        return true;
    };
    let ruid_pids = pids_by_type(ProcFilter::ByRealUID { ruid: owner_uid }).unwrap_or_default();

    let mut seen = HashSet::with_capacity(euid_pids.len() + ruid_pids.len());
    for pid in euid_pids.into_iter().chain(ruid_pids) {
        if pid == 0 || !seen.insert(pid) {
            continue;
        }
        if let Ok(path) = pidpath(pid as i32) {
            if is_routa_macos_main_executable_path(&path) {
                return true;
            }
        }
    }
    false
}

#[cfg(target_os = "macos")]
fn probe_macos_self_cleanup(
    is_idle: bool,
    owner_uid: u32,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    registered_app_path: Option<PathBuf>,
) -> SelfCleanupSnapshot {
    let console_uid = console_owner_uid();
    let parent_mounted = registered_app_path
        .as_ref()
        .and_then(|p| p.parent())
        .is_some_and(|parent| parent.is_dir());
    let original_app_exists = registered_app_path
        .as_ref()
        .is_some_and(|p| p.exists());
    let owner_home = resolve_user_home_dir(owner_uid);
    let standard_location_app_exists =
        standard_app_bundle_exists(Path::new("/Applications"), owner_home.as_deref());
    let owner_routa_process_running = if is_idle && registered_app_path.is_some() && owner_uid != 0
    {
        owner_has_running_routa_process(owner_uid)
    } else {
        false
    };

    SelfCleanupSnapshot {
        is_idle,
        owner_uid,
        registered_app_path,
        console_uid,
        parent_mounted,
        original_app_exists,
        standard_location_app_exists,
        owner_routa_process_running,
    }
}

#[cfg(target_os = "macos")]
fn maybe_register_client_app_path(st: &mut SessionState, routa_pid: u32) {
    use libproc::libproc::bsd_info::BSDInfo;
    use libproc::libproc::proc_pid::{pidinfo, pidpath};

    if routa_pid == 0 || st.owner_uid == 0 {
        return;
    }
    let Ok(info) = pidinfo::<BSDInfo>(routa_pid as i32, 0) else {
        return;
    };
    if info.pbi_uid != st.owner_uid && info.pbi_ruid != st.owner_uid {
        return;
    }
    let Ok(exe_path) = pidpath(routa_pid as i32) else {
        return;
    };
    if !is_routa_macos_main_executable_path(&exe_path) {
        return;
    }
    let Some(bundle_root) = extract_macos_app_bundle_root(Path::new(&exe_path)) else {
        return;
    };
    if st.registered_app_path.as_ref() == Some(&bundle_root) {
        return;
    }
    st.registered_app_path = Some(bundle_root.clone());
    if let Some(mut meta) = read_owner_meta() {
        if meta.owner_uid == st.owner_uid {
            let next_str = bundle_root.to_string_lossy().into_owned();
            if meta.app_path.as_deref() != Some(next_str.as_str()) {
                meta.app_path = Some(next_str);
                let _ = write_owner_meta_atomic(&meta);
            }
        }
    }
}

#[cfg(target_os = "macos")]
async fn self_uninstall_and_exit(state: &Arc<Mutex<SessionState>>) -> ! {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    // 1. Stop managed core first.
    let _ = state.lock().await.core.stop();

    // 2. Delete LaunchDaemon plist BEFORE launchctl bootout so KeepAlive=true never respawns a zombie.
    let _ = fs::remove_file(LAUNCHD_PLIST);

    // 3. Remove socket, install dir, and data dir.
    let _ = fs::remove_file(UNIX_SOCKET_PATH);
    if let Some(parent) = Path::new(UNIX_SOCKET_PATH).parent() {
        let _ = fs::remove_dir(parent);
    }
    let _ = fs::remove_dir_all(INSTALL_DIR);
    let _ = fs::remove_dir_all(DATA_DIR);

    // 4. Detach into a fresh session to unregister the launchd job, then exit(0).
    let target = format!("system/{UNIX_SERVICE_ID}");
    let mut cmd = StdCommand::new("/bin/launchctl");
    cmd.args(["bootout", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            let _ = libc::setsid();
            Ok(())
        });
    }
    let _ = cmd.spawn();
    std::process::exit(0);
}

fn resolve_source_binaries(source: &Path) -> Result<(PathBuf, PathBuf), (u8, String)> {
    let self_exe = std::env::current_exe().map_err(|e| (3, e.to_string()))?;
    let svc_prod = source.join("routa-procsvc");
    let svc_dev = source.join(format!("routa-procsvc-{}", env!("ROUTA_TARGET_TRIPLE")));
    let svc_source = if svc_prod.is_file() {
        svc_prod
    } else if svc_dev.is_file() {
        svc_dev
    } else {
        self_exe
    };

    let core_prod = source.join("routa-mihomo");
    let core_dev = source.join(format!("routa-mihomo-{}", env!("ROUTA_TARGET_TRIPLE")));
    let src_core = if core_prod.is_file() {
        core_prod
    } else if core_dev.is_file() {
        core_dev
    } else {
        return Err((
            3,
            format!("bundled mihomo binary not found in {}", source.display()),
        ));
    };
    Ok((svc_source, src_core))
}

#[cfg(not(target_os = "macos"))]
fn resolve_username(uid: u32) -> Option<String> {
    let pw = unsafe { libc::getpwuid(uid as libc::uid_t) };
    if pw.is_null() {
        return None;
    }
    let name_ptr = unsafe { (*pw).pw_name };
    if name_ptr.is_null() {
        return None;
    }
    let name = unsafe { CStr::from_ptr(name_ptr) }.to_str().ok()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(not(target_os = "macos"))]
fn render_polkit_rule(username: &str) -> String {
    let quoted_user = serde_json::to_string(username).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "// Managed by Routa (routa-procsvc). Allows only the owning user to start the service.\n\
         polkit.addRule(function(action, subject) {{\n\
             if (action.id == \"org.freedesktop.systemd1.manage-units\" &&\n\
                 action.lookup(\"unit\") == \"routa-procsvc.service\" &&\n\
                 action.lookup(\"verb\") == \"start\" &&\n\
                 subject.user == {quoted_user}) {{\n\
                 return polkit.Result.YES;\n\
             }}\n\
         }});\n"
    )
}

#[cfg(not(target_os = "macos"))]
fn render_systemd_unit(exec_path: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=Routa Privileged TUN and Process Routing Service\n\
         DefaultDependencies=no\n\
         After=local-fs.target\n\
         RequiresMountsFor={DATA_DIR}\n\
         Before=network-pre.target network.target shutdown.target\n\
         Wants=network-pre.target\n\
         Conflicts=shutdown.target\n\
         \n\
         [Service]\n\
         Type=notify\n\
         NotifyAccess=main\n\
         ExecStart={} --service\n\
         Restart=always\n\
         RestartSec=2\n\
         RuntimeDirectory=routa-procsvc\n\
         RuntimeDirectoryMode=0755\n\
         \n\
         [Install]\n\
         WantedBy=multi-user.target\n",
        exec_path.display()
    )
}

#[cfg(not(target_os = "macos"))]
fn notify_systemd_ready_to(raw_socket: &std::ffi::OsStr) -> io::Result<()> {
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let bytes = raw_socket.as_bytes();
    if bytes.is_empty() {
        return Ok(());
    }
    let addr = if bytes[0] == b'@' {
        #[cfg(target_os = "linux")]
        {
            use std::os::linux::net::SocketAddrExt;
            SocketAddr::from_abstract_name(&bytes[1..])?
        }
        #[cfg(not(target_os = "linux"))]
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "abstract notify socket is only supported on Linux",
            ));
        }
    } else if bytes[0] == b'/' {
        SocketAddr::from_pathname(Path::new(raw_socket))?
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported NOTIFY_SOCKET address format",
        ));
    };

    let sock = UnixDatagram::unbound()?;
    sock.send_to_addr(b"READY=1\n", &addr)?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn notify_systemd_ready() {
    if let Some(raw) = std::env::var_os("NOTIFY_SOCKET") {
        if let Err(e) = notify_systemd_ready_to(&raw) {
            eprintln!("systemd READY=1 notification failed: {e}");
        }
    }
}

fn install_service(
    owner_uid: u32,
    source: &Path,
    lang: ResolvedLanguage,
) -> Result<(), (u8, String)> {
    require_root(lang)?;
    let (svc_source, src_core) = resolve_source_binaries(source)?;
    verify_binary(&src_core).map_err(|e| (3, e))?;

    let install_dir = Path::new(INSTALL_DIR);
    fs::create_dir_all(install_dir).map_err(|e| (3, e.to_string()))?;
    fs::set_permissions(install_dir, fs::Permissions::from_mode(0o755))
        .map_err(|e| (3, e.to_string()))?;

    let dst_svc = install_dir.join("routa-procsvc");
    let dst_core = install_dir.join("routa-mihomo");
    copy_exec(&svc_source, &dst_svc).map_err(|e| (3, e))?;
    copy_exec(&src_core, &dst_core).map_err(|e| (3, e))?;

    let service_sha256 = sha256_file(&dst_svc).map_err(|e| (3, e))?;
    let core_sha256 = sha256_file(&dst_core).map_err(|e| (3, e))?;

    let app_path = if cfg!(target_os = "macos") {
        extract_macos_app_bundle_root(source)
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|| {
                read_owner_meta()
                    .filter(|m| m.owner_uid == owner_uid)
                    .and_then(|m| m.app_path)
                    .filter(|p| Path::new(p).exists())
            })
    } else {
        None
    };

    let meta = OwnerMeta {
        owner_uid,
        proto_version: PROTO_VERSION,
        service_sha256,
        core_sha256,
        app_path,
    };
    write_owner_meta_atomic(&meta).map_err(|e| (3, e))?;

    #[cfg(target_os = "macos")]
    {
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{UNIX_SERVICE_ID}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{svc}</string>
    <string>--service</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
</dict>
</plist>
"#,
            svc = dst_svc.display()
        );
        fs::write(LAUNCHD_PLIST, plist).map_err(|e| (3, e.to_string()))?;
        fs::set_permissions(LAUNCHD_PLIST, fs::Permissions::from_mode(0o644))
            .map_err(|e| (3, e.to_string()))?;
        let target = format!("system/{UNIX_SERVICE_ID}");
        let _ = run_cmd("launchctl", &["bootout", &target]);
        run_cmd("launchctl", &["bootstrap", "system", LAUNCHD_PLIST]).map_err(|e| (3, e))?;
        run_cmd("launchctl", &["kickstart", "-k", &target]).map_err(|e| (3, e))?;
    }

    #[cfg(not(target_os = "macos"))]
    {
        let unit = render_systemd_unit(&dst_svc);
        fs::write(SYSTEMD_UNIT, unit).map_err(|e| (3, e.to_string()))?;
        fs::set_permissions(SYSTEMD_UNIT, fs::Permissions::from_mode(0o644))
            .map_err(|e| (3, e.to_string()))?;
        if Path::new(POLKIT_RULES_DIR).is_dir() {
            if let Some(username) = resolve_username(owner_uid) {
                let rule = render_polkit_rule(&username);
                fs::write(POLKIT_RULE_PATH, rule).map_err(|e| (3, e.to_string()))?;
                fs::set_permissions(POLKIT_RULE_PATH, fs::Permissions::from_mode(0o644))
                    .map_err(|e| (3, e.to_string()))?;
            }
        }
        run_cmd("systemctl", &["daemon-reload"]).map_err(|e| (3, e))?;
        run_cmd("systemctl", &["enable", "routa-procsvc.service"]).map_err(|e| (3, e))?;
        run_cmd("systemctl", &["restart", "routa-procsvc.service"]).map_err(|e| (3, e))?;
    }

    Ok(())
}

fn uninstall_service(lang: ResolvedLanguage) -> Result<(), (u8, String)> {
    require_root(lang)?;
    #[cfg(target_os = "macos")]
    {
        let target = format!("system/{UNIX_SERVICE_ID}");
        let _ = run_cmd("launchctl", &["bootout", &target]);
        let _ = fs::remove_file(LAUNCHD_PLIST);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = run_cmd("systemctl", &["disable", "--now", "routa-procsvc.service"]);
        let _ = fs::remove_file(SYSTEMD_UNIT);
        let _ = fs::remove_file(POLKIT_RULE_PATH);
        let _ = run_cmd("systemctl", &["daemon-reload"]);
        #[cfg(target_os = "linux")]
        let _ = cleanup_pinned_filters(Path::new(DATA_DIR));
    }
    let _ = fs::remove_file(UNIX_SOCKET_PATH);
    if let Some(parent) = Path::new(UNIX_SOCKET_PATH).parent() {
        let _ = fs::remove_dir(parent);
    }
    let _ = fs::remove_dir_all(INSTALL_DIR);
    let _ = fs::remove_dir_all(DATA_DIR);
    Ok(())
}

fn cleanup_service_filters(lang: ResolvedLanguage) -> Result<(), (u8, String)> {
    require_root(lang)?;
    #[cfg(target_os = "linux")]
    cleanup_pinned_filters(Path::new(DATA_DIR)).map_err(|e| (3, e))?;
    let _ = fs::remove_file(Path::new(DATA_DIR).join(persist::STATE_FILE));
    Ok(())
}

fn check_install(owner_uid: u32, source: &Path) -> Result<(), (u8, String)> {
    let install_dir = Path::new(INSTALL_DIR);
    let dst_svc = install_dir.join("routa-procsvc");
    let dst_core = install_dir.join("routa-mihomo");
    if !dst_svc.is_file() || !dst_core.is_file() {
        return Err((3, "service binaries are missing".into()));
    }
    verify_binary(&dst_core).map_err(|e| (3, e))?;
    let meta = read_owner_meta().ok_or_else(|| (3, "owner metadata missing".into()))?;
    if meta.owner_uid != owner_uid {
        return Err((3, "service is owned by another user".into()));
    }
    if meta.proto_version != PROTO_VERSION {
        return Err((3, "service protocol version mismatch".into()));
    }
    if let Ok((src_svc, src_core)) = resolve_source_binaries(source) {
        let expected_svc = sha256_file(&src_svc).map_err(|e| (3, e))?;
        let expected_core = sha256_file(&src_core).map_err(|e| (3, e))?;
        let actual_svc = sha256_file(&dst_svc).map_err(|e| (3, e))?;
        let actual_core = sha256_file(&dst_core).map_err(|e| (3, e))?;
        if meta.service_sha256 != expected_svc
            || actual_svc != expected_svc
            || meta.core_sha256 != expected_core
            || actual_core != expected_core
        {
            return Err((3, "installed service binary digest mismatch".into()));
        }
    }
    Ok(())
}

#[cfg(test)]
#[derive(Default)]
struct TestGuard {
    blocks: std::collections::BTreeMap<String, String>,
    cleaned_all: bool,
}

enum UnixGuard {
    #[cfg(target_os = "linux")]
    Linux(LinuxGuard),
    #[cfg(test)]
    Fake(TestGuard),
    Noop,
}

impl UnixGuard {
    fn is_active(&self) -> bool {
        #[cfg(target_os = "linux")]
        if matches!(self, Self::Linux(_)) {
            return true;
        }
        #[cfg(test)]
        if matches!(self, Self::Fake(_)) {
            return true;
        }
        false
    }

    fn refresh_inodes_if_changed(&mut self) {
        #[cfg(target_os = "linux")]
        if let Self::Linux(g) = self {
            g.refresh_inodes_if_changed();
        }
    }
}

impl Guard for UnixGuard {
    fn ensure_block(&mut self, exe: &str) -> Result<(), String> {
        let _ = exe;
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(g) => g.ensure_block(exe),
            #[cfg(test)]
            Self::Fake(g) => {
                g.blocks.insert(exe_key(exe), exe.to_string());
                Ok(())
            }
            Self::Noop => Ok(()),
        }
    }

    fn remove_block(&mut self, exe: &str) -> Result<(), String> {
        let _ = exe;
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(g) => g.remove_block(exe),
            #[cfg(test)]
            Self::Fake(g) => {
                g.blocks.remove(&exe_key(exe));
                Ok(())
            }
            Self::Noop => Ok(()),
        }
    }

    fn tun_luid(&self) -> Option<u64> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(g) => g.tun_luid(),
            #[cfg(test)]
            Self::Fake(_) => None,
            Self::Noop => None,
        }
    }

    fn permit_tun(&mut self, exe: &str, luid: u64) -> Result<(), String> {
        let _ = (exe, luid);
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(g) => g.permit_tun(exe, luid),
            #[cfg(test)]
            Self::Fake(_) => Ok(()),
            Self::Noop => Ok(()),
        }
    }

    fn revoke(&mut self, exe: &str) -> Result<(), String> {
        let _ = exe;
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(g) => g.revoke(exe),
            #[cfg(test)]
            Self::Fake(_) => Ok(()),
            Self::Noop => Ok(()),
        }
    }

    fn cleanup_all(&mut self) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(g) => g.cleanup_all(),
            #[cfg(test)]
            Self::Fake(g) => {
                g.blocks.clear();
                g.cleaned_all = true;
                Ok(())
            }
            Self::Noop => Ok(()),
        }
    }

    fn blocked_exes(&mut self) -> Result<Vec<String>, String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(g) => g.blocked_exes(),
            #[cfg(test)]
            Self::Fake(g) => Ok(g.blocks.values().cloned().collect()),
            Self::Noop => Ok(Vec::new()),
        }
    }
}

enum UnixConnKiller {
    #[cfg(target_os = "linux")]
    Linux(LinuxConnKiller),
    Noop,
}

impl ConnKiller for UnixConnKiller {
    fn reset_ipv4_tcp(&mut self, exe: &str, path_rule_exes: &[String]) -> Result<u32, String> {
        let _ = (exe, path_rule_exes);
        match self {
            #[cfg(target_os = "linux")]
            Self::Linux(k) => k.reset_ipv4_tcp(exe, path_rule_exes),
            Self::Noop => Ok(0),
        }
    }
}

/// 禁止作为规则目标的组件自身二进制：已安装及运行中的 `routa-procsvc` 与 `routa-mihomo`。
fn own_exes() -> Vec<String> {
    let install_dir = Path::new(INSTALL_DIR);
    let mut paths = vec![
        install_dir.join("routa-procsvc"),
        install_dir.join("routa-mihomo"),
    ];
    if let Ok(cur) = std::env::current_exe() {
        if let Some(parent) = cur.parent() {
            paths.push(parent.join("routa-mihomo"));
        }
        paths.push(cur);
    }
    let mut out = Vec::new();
    for p in paths {
        let key = exe_key(&p.to_string_lossy());
        if !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

fn guarded_keys(rules: &[RuleSpec]) -> HashSet<String> {
    rules.iter().flat_map(guard_exes).map(exe_key).collect()
}

fn applied(errors: Vec<String>) -> Response {
    if errors.is_empty() {
        Response::Ok
    } else {
        Response::Applied { errors }
    }
}

struct SessionState {
    core: CoreHost,
    owner_uid: u32,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    registered_app_path: Option<PathBuf>,
    guard_backend: GuardBackendState,
    reconciler: Reconciler<UnixGuard, UnixConnKiller>,
    state_path: PathBuf,
    last: Option<DesiredState>,
    has_desired: bool,
    fallback_retry: Option<Instant>,
    fallback_cleanup: bool,
    last_interruption: Option<Interruption>,
}

impl SessionState {
    fn new(install_dir: PathBuf, data_dir: PathBuf, owner_uid: u32, enable_guard: bool) -> Self {
        #[cfg(target_os = "linux")]
        let (guard, killer, guard_backend) = if enable_guard {
            match LinuxGuard::new(data_dir.clone()) {
                Ok(g) => (
                    UnixGuard::Linux(g),
                    UnixConnKiller::Linux(LinuxConnKiller),
                    GuardBackendState::Active,
                ),
                Err(e) => {
                    eprintln!("linux eBPF guard unavailable, falling back to noop: {e}");
                    (
                        UnixGuard::Noop,
                        UnixConnKiller::Noop,
                        GuardBackendState::Unavailable { reason: e },
                    )
                }
            }
        } else {
            (
                UnixGuard::Noop,
                UnixConnKiller::Noop,
                GuardBackendState::Unsupported,
            )
        };
        #[cfg(not(target_os = "linux"))]
        let (guard, killer, guard_backend) = {
            let _ = enable_guard;
            (
                UnixGuard::Noop,
                UnixConnKiller::Noop,
                GuardBackendState::Unsupported,
            )
        };

        let state_path = data_dir.join(persist::STATE_FILE);
        let mut st = Self {
            core: CoreHost::new(install_dir),
            owner_uid,
            registered_app_path: None,
            guard_backend,
            reconciler: Reconciler::new(guard, killer),
            state_path,
            last: None,
            has_desired: false,
            fallback_retry: None,
            fallback_cleanup: false,
            last_interruption: None,
        };

        if st.reconciler.guard().is_active() {
            let previous_stop_clean = persist::take_clean_stop(&data_dir);
            if let Some(saved) = persist::load(&st.state_path) {
                let why = if previous_stop_clean {
                    RoutaGone::NeverConnected
                } else {
                    RoutaGone::Crashed
                };
                st.fallback_cleanup = true;
                st.last = Some(saved);
                st.enforce_fallback(why);
                if !previous_stop_clean {
                    st.last_interruption = Some(Interruption {
                        at_unix: now_unix(),
                        reason: InterruptionReason::ServiceRestarted,
                    });
                }
            }
        }

        st
    }

    fn apply_desired(&mut self, desired: DesiredState, retry: bool) -> Response {
        if let Err(e) = validate_desired(&desired, &own_exes()) {
            return Response::Error(e);
        }
        if let Some(parent) = self.state_path.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                return Response::Error(format!("failed to create state dir: {e}"));
            }
        }
        if let Err(e) = persist::save(&self.state_path, &desired) {
            return Response::Error(format!("failed to save state: {e}"));
        }
        let tun_active = self.core.tun_active();
        let errors = if self.reconciler.guard().is_active() {
            let rules = if tun_active {
                desired.rules.clone()
            } else {
                fallback(&desired, RoutaGone::NeverConnected)
            };
            let errs = if retry {
                self.reconciler.retry(rules)
            } else {
                self.reconciler.apply(rules)
            };
            self.fallback_retry = (!tun_active && !errs.is_empty())
                .then(|| Instant::now() + Duration::from_secs(2));
            errs
        } else {
            self.fallback_retry = None;
            Vec::new()
        };
        self.has_desired = tun_active;
        self.last = Some(desired);
        applied(errors)
    }

    fn remove_stale_blocks(&mut self, keep: &HashSet<String>) -> Result<Vec<String>, String> {
        let guard = self.reconciler.guard();
        let exes = guard
            .blocked_exes()
            .map_err(|e| format!("failed to query persistent blocks: {e}"))?;
        Ok(exes
            .into_iter()
            .filter(|exe| !keep.contains(&exe_key(exe)))
            .filter_map(|exe| {
                guard
                    .remove_block(&exe)
                    .err()
                    .map(|e| format!("failed to remove persistent block for {exe}: {e}"))
            })
            .collect())
    }

    fn cleanup_stale_filters(&mut self) -> Response {
        let keep = self.reconciler.protected_keys();
        match self.remove_stale_blocks(&keep) {
            Ok(mut errors) => {
                if keep.is_empty() && errors.is_empty() {
                    if let Err(e) = self.reconciler.guard().cleanup_all() {
                        errors.push(e);
                    }
                    if errors.is_empty()
                        && self.last.as_ref().is_none_or(|d| d.rules.is_empty())
                    {
                        let _ = fs::remove_file(&self.state_path);
                        self.last = None;
                        self.has_desired = false;
                    }
                }
                applied(errors)
            }
            Err(e) => Response::Error(e),
        }
    }

    fn enforce_fallback(&mut self, why: RoutaGone) {
        self.has_desired = false;
        if !self.reconciler.guard().is_active() {
            return;
        }
        let Some(saved) = self.last.clone() else {
            return;
        };
        let desired = fallback(&saved, why);
        let keep = guarded_keys(&desired);
        let mut errors = self.reconciler.retry(desired);
        if errors.is_empty() && self.fallback_cleanup {
            match self.remove_stale_blocks(&keep) {
                Ok(cleanup) => errors.extend(cleanup),
                Err(e) => errors.push(e),
            }
            self.fallback_cleanup = !errors.is_empty();
        }
        self.fallback_retry =
            (!errors.is_empty()).then(|| Instant::now() + Duration::from_secs(2));
    }

    fn sync_guard_runtime(&mut self) {
        self.reconciler.guard().refresh_inodes_if_changed();
        if !self.reconciler.guard().is_active() {
            return;
        }
        let tun_active = self.core.tun_active();
        if self.has_desired && !tun_active {
            self.enforce_fallback(RoutaGone::Crashed);
        } else if self.has_desired && self.reconciler.tun_interface_changed() {
            if let Some(saved) = self.last.clone() {
                let _ = self.reconciler.apply(saved.rules);
            }
        } else if self.fallback_retry.is_some_and(|at| Instant::now() >= at) {
            self.enforce_fallback(RoutaGone::NeverConnected);
        }
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

async fn read_request(stream: &mut UnixStream) -> io::Result<Option<Request>> {
    let mut header = [0u8; 4];
    match stream.read_exact(&mut header).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = decode_len(header).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).await?;
    let req = decode(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(req))
}

async fn write_response(stream: &mut UnixStream, resp: &Response) -> io::Result<()> {
    let frame = encode(resp).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    stream.write_all(&frame).await?;
    stream.flush().await
}

fn build_status(st: &mut SessionState) -> SvcStatus {
    st.core.refresh();
    st.sync_guard_runtime();
    let guard_active = st.reconciler.guard().is_active();
    let tun_active = st.core.tun_active();
    let tun_luid = st.reconciler.guard().tun_luid();
    let rules = match &st.guard_backend {
        GuardBackendState::Active => st.reconciler.status(),
        GuardBackendState::Unavailable { .. } => st
            .last
            .as_ref()
            .map(|d| {
                d.rules
                    .iter()
                    .map(|r| {
                        let needs_kernel_guard =
                            r.on_fault == FaultPolicy::Block || r.action == Action::Block;
                        if needs_kernel_guard {
                            RuleStatus {
                                id: r.id.clone(),
                                action: None,
                                reason: Some(RuleStatusReason::GuardStateUnconfirmed),
                            }
                        } else {
                            RuleStatus {
                                id: r.id.clone(),
                                action: Some(if tun_active {
                                    "Tun".to_string()
                                } else {
                                    "Direct".to_string()
                                }),
                                reason: None,
                            }
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        GuardBackendState::Unsupported => st
            .last
            .as_ref()
            .map(|d| {
                d.rules
                    .iter()
                    .map(|r| RuleStatus {
                        id: r.id.clone(),
                        action: Some(if tun_active {
                            "Tun".to_string()
                        } else {
                            "Direct".to_string()
                        }),
                        reason: None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    let needs_guard_sync = guard_active && tun_active && !st.has_desired && st.last.is_some();
    SvcStatus {
        needs_guard_sync,
        guard_backend: st.guard_backend.clone(),
        core: st.core.state(),
        tun_luid,
        version: PROTO_VERSION,
        owner_sid: format!("uid:{}", st.owner_uid),
        last_interruption: st.last_interruption.clone(),
        truncated_flows: false,
        conflicts: Vec::new(),
        rules,
        learned: Vec::new(),
    }
}

async fn reject_short_lived_client(mut stream: UnixStream, msg: &'static str) {
    // 先尝试读取首个请求帧（例如 Hello），避免写完立即关闭引发对端 ECONNRESET 而丢掉错误正文。
    let _ = tokio::time::timeout(Duration::from_millis(500), read_request(&mut stream)).await;
    let _ = write_response(&mut stream, &Response::Error(msg.into())).await;
    let _ = stream.shutdown().await;
}

const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

async fn handle_client(
    stream: UnixStream,
    state: Arc<Mutex<SessionState>>,
    cancel: watch::Receiver<bool>,
) {
    handle_client_with_timeout(stream, state, cancel, HELLO_TIMEOUT).await;
}

async fn handle_client_with_timeout(
    mut stream: UnixStream,
    state: Arc<Mutex<SessionState>>,
    mut cancel: watch::Receiver<bool>,
    unattached_timeout: Duration,
) {
    let peer_pid = stream
        .peer_cred()
        .ok()
        .and_then(|c| c.pid())
        .and_then(|p| u32::try_from(p).ok())
        .filter(|&p| p > 0);
    let unattached_deadline = tokio::time::Instant::now() + unattached_timeout;
    let mut hello_ok = false;
    let mut hello_rejected = false;
    let mut attached_pid: Option<u32> = None;
    let mut said_goodbye = false;
    let mut service_stopping = false;
    let mut watchdog = tokio::time::interval(Duration::from_secs(1));
    watchdog.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        if *cancel.borrow() {
            service_stopping = true;
            break;
        }
        let req = tokio::select! {
            biased;
            _ = cancel.changed() => {
                service_stopping = true;
                break;
            }
            res = async {
                if attached_pid.is_none() {
                    match tokio::time::timeout_at(unattached_deadline, read_request(&mut stream)).await {
                        Ok(r) => r,
                        Err(_) => Ok(None),
                    }
                } else {
                    read_request(&mut stream).await
                }
            } => match res {
                Ok(Some(req)) => req,
                Ok(None) | Err(_) => break,
            },
            _ = watchdog.tick(), if attached_pid.is_some() => {
                if let Some(pid) = attached_pid {
                    if !pid_alive(pid) {
                        break;
                    }
                }
                let mut st = state.lock().await;
                st.sync_guard_runtime();
                continue;
            }
        };

        let resp = match req {
            Request::Hello { version } => {
                let accepted = version == PROTO_VERSION;
                hello_ok = accepted;
                hello_rejected = !accepted;
                let reply = Response::Hello {
                    version: PROTO_VERSION,
                    accepted,
                };
                let _ = write_response(&mut stream, &reply).await;
                if !accepted {
                    return;
                }
                continue;
            }
            _ if !hello_ok => Response::Error(
                if hello_rejected {
                    "protocol version mismatch"
                } else {
                    "first message in session must be Hello"
                }
                .into(),
            ),
            Request::Attach { routa_pid } => {
                if peer_pid != Some(routa_pid) || !pid_alive(routa_pid) {
                    Response::Error("management PID does not match socket client".into())
                } else {
                    attached_pid = Some(routa_pid);
                    #[cfg(target_os = "macos")]
                    {
                        let mut st = state.lock().await;
                        maybe_register_client_app_path(&mut st, routa_pid);
                    }
                    Response::Ok
                }
            }
            Request::Apply(desired) => {
                let routa_pid = desired.routa_pid;
                if peer_pid != Some(routa_pid) || !pid_alive(routa_pid) {
                    Response::Error("management PID does not match socket client".into())
                } else {
                    attached_pid = Some(routa_pid);
                    let mut st = state.lock().await;
                    #[cfg(target_os = "macos")]
                    maybe_register_client_app_path(&mut st, routa_pid);
                    st.apply_desired(desired, false)
                }
            }
            Request::RetryApply(desired) => {
                let routa_pid = desired.routa_pid;
                if peer_pid != Some(routa_pid) || !pid_alive(routa_pid) {
                    Response::Error("management PID does not match socket client".into())
                } else {
                    attached_pid = Some(routa_pid);
                    let mut st = state.lock().await;
                    #[cfg(target_os = "macos")]
                    maybe_register_client_app_path(&mut st, routa_pid);
                    st.apply_desired(desired, true)
                }
            }
            Request::GetStatus => {
                let mut st = state.lock().await;
                Response::Status(build_status(&mut st))
            }
            Request::CleanupFilters => {
                let mut st = state.lock().await;
                st.cleanup_stale_filters()
            }
            Request::ListeningOwners { ports } => crate::ports::listening_owners_response(&ports),
            Request::Goodbye => {
                said_goodbye = true;
                let mut st = state.lock().await;
                let stopped = st.core.stop();
                st.enforce_fallback(RoutaGone::Graceful);
                let response = match stopped {
                    Ok(()) => Response::Ok,
                    Err(message) => Response::CoreStopUnconfirmed { message },
                };
                let _ = write_response(&mut stream, &response).await;
                break;
            }
            Request::Core(op) => {
                if attached_pid.is_none() || said_goodbye {
                    Response::Error(
                        "complete Hello handshake and Attach current management process first"
                            .into(),
                    )
                } else {
                    let prepared = {
                        let mut st = state.lock().await;
                        st.core.prepare(op)
                    };
                    match prepared {
                        Ok(Prepared::Immediate(resp)) => resp,
                        Ok(Prepared::Network(work)) => {
                            let result = tokio::select! {
                                biased;
                                _ = cancel.changed() => {
                                    service_stopping = true;
                                    break;
                                }
                                result = work.execute() => result,
                            };
                            let mut st = state.lock().await;
                            st.core.finish(work, result)
                        }
                        Err(msg) => Response::Error(msg),
                    }
                }
            }
        };

        if write_response(&mut stream, &resp).await.is_err() {
            break;
        }
    }

    if attached_pid.is_some() && !said_goodbye && !service_stopping {
        let mut st = state.lock().await;
        let _ = st.core.stop();
        st.enforce_fallback(RoutaGone::Crashed);
        st.last_interruption = Some(Interruption {
            at_unix: now_unix(),
            reason: InterruptionReason::RoutaCrashed,
        });
    }
}

/// 父目录须保持归属当前服务用户（生产态为 `root:root 0755`），绝不能移交给普通用户以免被 `unlink` 替换 Socket。
fn bind_owner_only_socket(sock_path: &Path, owner_uid: u32) -> Result<UnixListener, String> {
    if let Some(parent) = sock_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let meta = fs::symlink_metadata(parent).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "refusing non-directory socket parent: {}",
                parent.display()
            ));
        }
        let euid = unsafe { libc::geteuid() };
        if euid == 0 && meta.uid() != 0 {
            return Err(format!(
                "socket parent directory must be owned by root (found uid {}): {}",
                meta.uid(),
                parent.display()
            ));
        }
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    match fs::remove_file(sock_path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }

    // 绑定期间使用 0o177 umask，确保 socket 落地瞬间即为 0600，不存在全开放竞态窗口。
    let prev_umask = unsafe { libc::umask(0o177) };
    let bind_res = UnixListener::bind(sock_path);
    unsafe {
        libc::umask(prev_umask);
    }
    let listener = bind_res.map_err(|e| e.to_string())?;

    fs::set_permissions(sock_path, fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    if unsafe { libc::geteuid() } == 0 && owner_uid != 0 {
        let c_path = CString::new(sock_path.as_os_str().as_bytes())
            .map_err(|_| "socket path contains NUL".to_string())?;
        let rc = unsafe { libc::lchown(c_path.as_ptr(), owner_uid, !0 as libc::gid_t) };
        if rc != 0 {
            return Err(format!(
                "failed to chown socket to uid {owner_uid}: {}",
                io::Error::last_os_error()
            ));
        }
    }
    Ok(listener)
}

async fn serve_listener_loop(
    listener: UnixListener,
    state: Arc<Mutex<SessionState>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut active_client: Option<(watch::Sender<bool>, tokio::task::JoinHandle<()>)> = None;
    let mut idle_tick = tokio::time::interval(Duration::from_secs(1));
    idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    #[cfg(target_os = "macos")]
    let mut self_cleanup_tick = {
        let mut iv = tokio::time::interval_at(
            Instant::now() + Duration::from_secs(60),
            Duration::from_secs(60),
        );
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        iv
    };
    #[cfg(target_os = "macos")]
    let mut self_cleanup_tracker = SelfCleanupTracker::default();

    loop {
        if active_client.as_ref().is_some_and(|(_, h)| h.is_finished()) {
            if let Some((_, h)) = active_client.take() {
                let _ = h.await;
            }
        }
        if *shutdown.borrow() {
            break;
        }

        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = idle_tick.tick() => {
                let mut st = state.lock().await;
                st.core.refresh();
                st.sync_guard_runtime();
            }
            _ = async {
                #[cfg(target_os = "macos")]
                {
                    self_cleanup_tick.tick().await;
                }
                #[cfg(not(target_os = "macos"))]
                {
                    std::future::pending::<()>().await;
                }
            } => {
                #[cfg(target_os = "macos")]
                {
                    let client_busy = active_client.as_ref().is_some_and(|(_, h)| !h.is_finished());
                    let (is_idle, owner_uid, app_path) = {
                        let mut st = state.lock().await;
                        st.core.refresh();
                        let core_running = st.core.state().pid.is_some();
                        (!client_busy && !core_running, st.owner_uid, st.registered_app_path.clone())
                    };
                    let snap = probe_macos_self_cleanup(is_idle, owner_uid, app_path);
                    if self_cleanup_tracker.observe(&snap) {
                        self_uninstall_and_exit(&state).await;
                    }
                }
            }
            _ = async {
                match active_client.as_mut() {
                    Some((_, h)) => { let _ = h.await; }
                    None => std::future::pending::<()>().await,
                }
            } => {
                active_client = None;
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let owner_uid = state.lock().await.owner_uid;
                    let peer_uid = match stream.peer_cred() {
                        Ok(cred) => cred.uid(),
                        Err(_) => {
                            tokio::spawn(reject_short_lived_client(stream, "failed to verify peer uid"));
                            continue;
                        }
                    };
                    if peer_uid != owner_uid && peer_uid != 0 {
                        tokio::spawn(reject_short_lived_client(stream, "owned by other user"));
                        continue;
                    }
                    if active_client.as_ref().is_some_and(|(_, h)| !h.is_finished()) {
                        tokio::spawn(reject_short_lived_client(stream, "service busy"));
                        continue;
                    }
                    if let Some((_, finished)) = active_client.take() {
                        let _ = finished.await;
                    }
                    #[cfg(target_os = "macos")]
                    self_cleanup_tracker.reset();
                    let (cancel_tx, cancel_rx) = watch::channel(false);
                    let st = Arc::clone(&state);
                    let handle = tokio::spawn(async move {
                        handle_client(stream, st, cancel_rx).await;
                    });
                    active_client = Some((cancel_tx, handle));
                }
                Err(e) => {
                    eprintln!("unix accept error: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    if let Some((cancel_tx, handle)) = active_client.take() {
        let _ = cancel_tx.send(true);
        let _ = handle.await;
    }
}

async fn run_service_loop() -> Result<(), String> {
    let owner_meta = read_owner_meta();
    let owner_uid = owner_meta.as_ref().map(|m| m.owner_uid).unwrap_or(0);
    let initial_app_path = owner_meta
        .and_then(|m| m.app_path)
        .and_then(|raw| extract_macos_app_bundle_root(Path::new(&raw)));
    let sock_path = Path::new(UNIX_SOCKET_PATH);
    let listener = bind_owner_only_socket(sock_path, owner_uid)?;

    let data_dir = PathBuf::from(DATA_DIR);
    let _ = fs::create_dir_all(&data_dir);
    let mut initial_state = SessionState::new(
        PathBuf::from(INSTALL_DIR),
        data_dir.clone(),
        owner_uid,
        true,
    );
    initial_state.registered_app_path = initial_app_path;
    let state = Arc::new(Mutex::new(initial_state));

    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .map_err(|e| e.to_string())?;
    let mut sigint =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
            .map_err(|e| e.to_string())?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        tokio::select! {
            _ = sigterm.recv() => {}
            _ = sigint.recv() => {}
        }
        let _ = shutdown_tx.send(true);
    });

    // Notify systemd only after socket binding and initial eBPF fallback blocks are active,
    // ensuring `Before=network-pre.target` genuinely holds network bring-up until protected.
    #[cfg(not(target_os = "macos"))]
    notify_systemd_ready();

    serve_listener_loop(listener, Arc::clone(&state), shutdown_rx).await;

    let _ = state.lock().await.core.stop();
    let _ = persist::mark_clean_stop(&data_dir);
    let _ = fs::remove_file(sock_path);
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn child_matches_workdir(pid: u32, workdir: &Path) -> bool {
    let Ok(bytes) = fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let args: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    let raw = workdir.to_string_lossy();
    let canon = workdir.canonicalize().ok();
    let canon_str = canon.as_ref().map(|p| p.to_string_lossy());
    args.windows(2).any(|pair| {
        pair[0] == "-d"
            && (pair[1] == raw.as_ref() || canon_str.as_deref() == Some(pair[1].as_str()))
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn child_matches_workdir(pid: u32, workdir: &Path) -> bool {
    let Ok(out) = StdCommand::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let cmd = String::from_utf8_lossy(&out.stdout);
    let raw = workdir.to_string_lossy();
    let canon = workdir.canonicalize().ok();
    let canon_str = canon.as_ref().map(|p| p.to_string_lossy());
    cmd.contains(&format!("-d {raw}"))
        || canon_str
            .as_deref()
            .is_some_and(|c| cmd.contains(&format!("-d {c}")))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn child_matches_workdir(_pid: u32, _workdir: &Path) -> bool {
    true
}

/// 轻量非特权「父死子随」看门狗（Linux & macOS 通用）：
/// 阻塞等待 stdin 管道；若父进程正常停机前写入 `Q` 则安静退出；
/// 若父进程崩溃或被 `SIGKILL` 导致管道立即 EOF，则校验并终止目标 `child_pid`（`SIGTERM` -> 超时 `SIGKILL`）。
fn run_watch_parent_eof(child_pid: u32, workdir: Option<&Path>) -> Result<(), (u8, String)> {
    if child_pid <= 1 {
        return Err((1, format!("invalid --child-pid: {child_pid}")));
    }
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        pfd.revents = 0;
        let rc = unsafe { libc::poll(&mut pfd, 1, 1000) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if rc == 0 {
            if !pid_alive(child_pid) {
                return Ok(());
            }
            continue;
        }
        let mut buf = [0u8; 16];
        let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
        if n > 0 {
            if buf[..n as usize].contains(&b'Q') {
                // 父进程正常解除守护，直接退出而不向子进程发信号。
                return Ok(());
            }
            continue;
        }
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
        }
        // n == 0 (EOF) 或读取出错：父进程写端已关闭（崩溃 / SIGKILL）。
        break;
    }

    if !pid_alive(child_pid) {
        return Ok(());
    }
    if let Some(dir) = workdir {
        if !child_matches_workdir(child_pid, dir) {
            return Ok(());
        }
    }
    let target = child_pid as libc::pid_t;
    unsafe {
        libc::kill(-target, libc::SIGTERM);
        libc::kill(target, libc::SIGTERM);
    }
    let term_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while pid_alive(child_pid) && std::time::Instant::now() < term_deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    if pid_alive(child_pid) {
        unsafe {
            libc::kill(-target, libc::SIGKILL);
            libc::kill(target, libc::SIGKILL);
        }
        let kill_deadline = std::time::Instant::now() + Duration::from_secs(1);
        while pid_alive(child_pid) && std::time::Instant::now() < kill_deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if let Some(dir) = workdir {
        let pid_path = dir.join("mihomo.pid");
        if let Ok(text) = fs::read_to_string(&pid_path) {
            if text.trim().parse::<u32>().ok() == Some(child_pid) {
                let _ = fs::remove_file(&pid_path);
            }
        }
    }
    Ok(())
}

pub fn run() -> ExitCode {
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    if raw.len() == 1 && raw[0] == "--build-info" {
        // Cross-build verification scans for the contiguous marker before execution.
        // Keep LLVM from folding the string into separate immediate stores on x86_64.
        let format = std::hint::black_box("ROUTA_BUILD_INFO_V1");
        println!(
            "{}",
            serde_json::json!({
                "format": format,
                "protocolVersion": PROTO_VERSION
            })
        );
        return ExitCode::SUCCESS;
    }
    let (raw, lang) = crate::take_lang(raw);
    let (args, err_file) = take_error_file(raw);
    let err_file = match err_file {
        Ok(f) => f,
        Err(msg) => {
            eprintln!("{msg}\n{USAGE}");
            return ExitCode::from(1);
        }
    };
    let cmd = match parse_args(args) {
        Ok(c) => c,
        Err(msg) => {
            if let Some(p) = &err_file {
                let _ = write_error_file(p, &msg);
            }
            eprintln!("{msg}\n{USAGE}");
            return ExitCode::from(1);
        }
    };

    let result = match cmd {
        CliCommand::Service => {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("tokio runtime init failed: {e}");
                    return ExitCode::from(3);
                }
            };
            rt.block_on(run_service_loop()).map_err(|e| (3u8, e))
        }
        CliCommand::Install { owner_uid, source } => install_service(owner_uid, &source, lang),
        CliCommand::Uninstall => uninstall_service(lang),
        CliCommand::Cleanup => cleanup_service_filters(lang),
        CliCommand::CheckInstall { owner_uid, source } => check_install(owner_uid, &source),
        CliCommand::WatchParentEof { child_pid, workdir } => {
            run_watch_parent_eof(child_pid, workdir.as_deref())
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, msg)) => {
            if let Some(p) = &err_file {
                let _ = write_error_file(p, &msg);
            }
            eprintln!("{msg}");
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn exchange_once(stream: &mut UnixStream, req: &Request) -> Response {
        let frame = encode(req).unwrap();
        stream.write_all(&frame).await.unwrap();
        stream.flush().await.unwrap();
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).await.unwrap();
        let mut body = vec![0u8; decode_len(header).unwrap()];
        stream.read_exact(&mut body).await.unwrap();
        decode(&body).unwrap()
    }

    #[test]
    fn owner_meta_deserializes_legacy_without_hashes_as_empty() {
        let legacy = br#"{"owner_uid": 1000, "proto_version": 13}"#;
        let parsed: OwnerMeta = serde_json::from_slice(legacy).unwrap();
        assert_eq!(parsed.owner_uid, 1000);
        assert!(parsed.service_sha256.is_empty() && parsed.core_sha256.is_empty());
    }

    #[tokio::test]
    async fn active_session_immediately_rejects_second_client_with_busy_and_honors_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("routa.sock");
        let uid = unsafe { libc::geteuid() };
        let listener = bind_owner_only_socket(&sock, uid).unwrap();
        let mode = fs::symlink_metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "socket must be owner-only 0600");

        let state = Arc::new(Mutex::new(SessionState::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            uid,
            false,
        )));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server = tokio::spawn(serve_listener_loop(listener, Arc::clone(&state), shutdown_rx));

        let mut first = UnixStream::connect(&sock).await.unwrap();
        let hello = exchange_once(&mut first, &Request::Hello { version: PROTO_VERSION }).await;
        assert!(matches!(hello, Response::Hello { accepted: true, .. }));

        // 第二个并发连接应立即收到 service busy，而不是卡在 backlog 中等 5s 超时。
        let mut second = UnixStream::connect(&sock).await.unwrap();
        let second_reply = tokio::time::timeout(
            Duration::from_secs(1),
            exchange_once(&mut second, &Request::Hello { version: PROTO_VERSION }),
        )
        .await
        .expect("second client must not hang");
        assert_eq!(second_reply, Response::Error("service busy".into()));

        // 发送停服信号后，即使第一个长连接仍在线，服务循环也必须立即退出。
        shutdown_tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(1), server)
            .await
            .expect("service loop must exit promptly on shutdown signal")
            .unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn systemd_unit_and_polkit_rule_match_hardening_requirements() {
        let unit = render_systemd_unit(Path::new("/usr/local/libexec/routa-procsvc/routa-procsvc"));
        for required in [
            "DefaultDependencies=no",
            "After=local-fs.target",
            "RequiresMountsFor=/var/lib/routa-procsvc",
            "Before=network-pre.target network.target shutdown.target",
            "Wants=network-pre.target",
            "Conflicts=shutdown.target",
            "Type=notify",
            "NotifyAccess=main",
            "Restart=always",
        ] {
            assert!(unit.contains(required), "missing {required} in:\n{unit}");
        }
        assert!(
            !unit.contains("sys-fs-bpf.mount"),
            "bpffs is mounted in-process to avoid early-boot ordering cycles"
        );

        let rule = render_polkit_rule("alice");
        assert!(rule.contains("org.freedesktop.systemd1.manage-units"));
        assert!(rule.contains("routa-procsvc.service"));
        assert!(rule.contains("action.lookup(\"verb\") == \"start\""));
        assert!(rule.contains("subject.user == \"alice\""));
        assert!(!rule.contains("\"stop\""));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn systemd_ready_notification_delivers_datagram_to_path_and_abstract_sockets() {
        use std::os::unix::net::UnixDatagram;

        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("notify.sock");
        let rx = UnixDatagram::bind(&sock_path).unwrap();
        notify_systemd_ready_to(sock_path.as_os_str()).unwrap();
        let mut buf = [0u8; 32];
        let n = rx.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1\n");

        #[cfg(target_os = "linux")]
        {
            use std::os::linux::net::SocketAddrExt;
            use std::os::unix::net::SocketAddr;
            let name = format!("routa_notify_test_{}", std::process::id());
            let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
            let rx_abs = UnixDatagram::bind_addr(&addr).unwrap();
            let env_val = OsString::from(format!("@{name}"));
            notify_systemd_ready_to(&env_val).unwrap();
            let n = rx_abs.recv(&mut buf).unwrap();
            assert_eq!(&buf[..n], b"READY=1\n");
        }
    }

    #[test]
    fn parse_args_supports_watch_parent_eof() {
        let parsed = parse_args(vec![
            OsString::from("--watch-parent-eof"),
            OsString::from("--child-pid"),
            OsString::from("4242"),
            OsString::from("--workdir"),
            OsString::from("/tmp/routa-work"),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            CliCommand::WatchParentEof {
                child_pid: 4242,
                workdir: Some(PathBuf::from("/tmp/routa-work")),
            }
        );
    }

    #[test]
    fn unavailable_guard_backend_never_fabricates_healthy_block_rules() {
        let dir = tempfile::tempdir().unwrap();
        let mut st = SessionState::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            1000,
            false,
        );
        st.guard_backend = GuardBackendState::Unavailable {
            reason: "BTF vmlinux missing".into(),
        };
        let desired = DesiredState {
            routa_pid: std::process::id(),
            rules: vec![RuleSpec {
                id: "r1".into(),
                exe_path: "/usr/bin/curl".into(),
                kind: routa_procsvc_proto::ProcessKind::Path,
                guard_paths: vec![],
                action: Action::Tun,
                on_fault: FaultPolicy::Block,
                reset_on_change: false,
            }],
        };
        assert_eq!(st.apply_desired(desired, false), Response::Ok);
        let status = build_status(&mut st);
        assert_eq!(
            status.guard_backend,
            GuardBackendState::Unavailable {
                reason: "BTF vmlinux missing".into()
            }
        );
        assert_eq!(status.rules.len(), 1);
        assert_eq!(status.rules[0].action, None);
        assert_eq!(
            status.rules[0].reason,
            Some(RuleStatusReason::GuardStateUnconfirmed)
        );
    }

    #[test]
    fn apply_rejects_self_or_core_and_cleanup_only_removes_stale_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = TestGuard::default();
        fake.blocks
            .insert(exe_key("/usr/bin/stale-app"), "/usr/bin/stale-app".into());

        let mut st = SessionState {
            core: CoreHost::new(dir.path().to_path_buf()),
            owner_uid: 1000,
            registered_app_path: None,
            guard_backend: GuardBackendState::Active,
            reconciler: Reconciler::new(UnixGuard::Fake(fake), UnixConnKiller::Noop),
            state_path: dir.path().join(persist::STATE_FILE),
            last: None,
            has_desired: false,
            fallback_retry: None,
            fallback_cleanup: false,
            last_interruption: None,
        };

        // 禁止将托管内核加入规则
        let bad = DesiredState {
            routa_pid: std::process::id(),
            rules: vec![RuleSpec {
                id: "bad".into(),
                exe_path: "routa-mihomo".into(),
                kind: routa_procsvc_proto::ProcessKind::Name,
                guard_paths: vec![],
                action: Action::Block,
                on_fault: FaultPolicy::Block,
                reset_on_change: false,
            }],
        };
        assert!(matches!(st.apply_desired(bad, false), Response::Error(_)));

        // 下发一条正常受保护规则
        let good = DesiredState {
            routa_pid: std::process::id(),
            rules: vec![RuleSpec {
                id: "r1".into(),
                exe_path: "/usr/bin/curl".into(),
                kind: routa_procsvc_proto::ProcessKind::Path,
                guard_paths: vec![],
                action: Action::Block,
                on_fault: FaultPolicy::Block,
                reset_on_change: false,
            }],
        };
        assert_eq!(st.apply_desired(good, false), Response::Ok);
        assert!(st.state_path.exists());

        // CleanupFilters 仅删除陈旧的 /usr/bin/stale-app，保留 /usr/bin/curl 与 state.json
        assert_eq!(st.cleanup_stale_filters(), Response::Ok);
        let remaining = st.reconciler.guard().blocked_exes().unwrap();
        assert_eq!(remaining, vec!["/usr/bin/curl".to_string()]);
        assert!(st.state_path.exists());

        // 清空规则后再 CleanupFilters：无任何受保护阻断项时彻底清理
        let empty = DesiredState {
            routa_pid: std::process::id(),
            rules: vec![],
        };
        assert_eq!(st.apply_desired(empty, false), Response::Ok);
        assert_eq!(st.cleanup_stale_filters(), Response::Ok);
        assert!(st.reconciler.guard().blocked_exes().unwrap().is_empty());
        assert!(!st.state_path.exists());
    }

    #[tokio::test]
    async fn handle_client_enforces_hello_gate_listening_owners_and_unattached_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(Mutex::new(SessionState::new(
            dir.path().to_path_buf(),
            dir.path().to_path_buf(),
            unsafe { libc::geteuid() },
            true,
        )));
        let (_cancel_tx, cancel_rx) = watch::channel(false);

        // 1) Half-open connection sending nothing times out and releases the session task.
        let (mut c1, s1) = UnixStream::pair().unwrap();
        let h1 = tokio::spawn(handle_client_with_timeout(
            s1,
            Arc::clone(&state),
            cancel_rx.clone(),
            Duration::from_millis(80),
        ));
        tokio::time::timeout(Duration::from_secs(1), h1)
            .await
            .expect("half-open session must time out")
            .unwrap();
        let mut eof_buf = [0u8; 1];
        assert_eq!(
            tokio::io::AsyncReadExt::read(&mut c1, &mut eof_buf)
                .await
                .unwrap(),
            0
        );

        // 2) Non-Hello first frame is rejected; Hello + ListeningOwners works, then idle unattached times out.
        let (mut c2, s2) = UnixStream::pair().unwrap();
        let h2 = tokio::spawn(handle_client_with_timeout(
            s2,
            Arc::clone(&state),
            cancel_rx.clone(),
            Duration::from_millis(120),
        ));
        tokio::io::AsyncWriteExt::write_all(&mut c2, &encode(&Request::GetStatus).unwrap())
            .await
            .unwrap();
        let resp = read_test_response(&mut c2).await;
        assert!(
            matches!(resp, Response::Error(ref m) if m.contains("Hello")),
            "expected Hello gate error, got {resp:?}"
        );

        let tcp = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = tcp.local_addr().unwrap().port();
        tokio::io::AsyncWriteExt::write_all(
            &mut c2,
            &encode(&Request::Hello {
                version: PROTO_VERSION,
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            read_test_response(&mut c2).await,
            Response::Hello {
                version: PROTO_VERSION,
                accepted: true,
            }
        );

        tokio::io::AsyncWriteExt::write_all(
            &mut c2,
            &encode(&Request::ListeningOwners { ports: vec![port] }).unwrap(),
        )
        .await
        .unwrap();
        match read_test_response(&mut c2).await {
            Response::ListeningOwners(map) => {
                assert_eq!(map.get(&port), Some(&std::process::id()));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        // Without Attach, staying idle past unattached_timeout disconnects automatically.
        tokio::time::timeout(Duration::from_secs(1), h2)
            .await
            .expect("idle unattached session must time out")
            .unwrap();

        // 3) Once Attached, idle session remains alive beyond unattached_timeout.
        let (mut c3, s3) = UnixStream::pair().unwrap();
        let (stop_tx, stop_rx) = watch::channel(false);
        let h3 = tokio::spawn(handle_client_with_timeout(
            s3,
            Arc::clone(&state),
            stop_rx,
            Duration::from_millis(80),
        ));
        tokio::io::AsyncWriteExt::write_all(
            &mut c3,
            &encode(&Request::Hello {
                version: PROTO_VERSION,
            })
            .unwrap(),
        )
        .await
        .unwrap();
        let _ = read_test_response(&mut c3).await;

        // Unattached Request::Core and spoofed routa_pid must both be rejected.
        tokio::io::AsyncWriteExt::write_all(
            &mut c3,
            &encode(&Request::Core(routa_procsvc_proto::CoreRequest::State)).unwrap(),
        )
        .await
        .unwrap();
        assert!(matches!(read_test_response(&mut c3).await, Response::Error(_)));

        tokio::io::AsyncWriteExt::write_all(
            &mut c3,
            &encode(&Request::Attach {
                routa_pid: std::process::id().wrapping_add(100_000),
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert!(matches!(read_test_response(&mut c3).await, Response::Error(_)));

        tokio::io::AsyncWriteExt::write_all(
            &mut c3,
            &encode(&Request::Attach {
                routa_pid: std::process::id(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(read_test_response(&mut c3).await, Response::Ok);

        tokio::time::sleep(Duration::from_millis(220)).await;
        assert!(!h3.is_finished(), "attached live session must not time out");
        let _ = stop_tx.send(true);
        let _ = h3.await;
    }

    async fn read_test_response(stream: &mut UnixStream) -> Response {
        use tokio::io::AsyncReadExt;
        let mut hdr = [0u8; 4];
        stream.read_exact(&mut hdr).await.unwrap();
        let len = decode_len(hdr).unwrap();
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await.unwrap();
        decode(&body).unwrap()
    }

    #[test]
    fn extract_macos_app_bundle_root_picks_outermost_bundle_and_rejects_trash_or_translocation() {
        assert_eq!(
            extract_macos_app_bundle_root(Path::new(
                "/Applications/Routa.app/Contents/MacOS/routa"
            )),
            Some(PathBuf::from("/Applications/Routa.app"))
        );
        assert_eq!(
            extract_macos_app_bundle_root(Path::new("/Applications/Routa.app/Contents/MacOS")),
            Some(PathBuf::from("/Applications/Routa.app"))
        );
        // Nested helper .app inside Routa.app must resolve to the outermost Routa.app bundle
        assert_eq!(
            extract_macos_app_bundle_root(Path::new(
                "/Users/alice/Downloads/Routa.app/Contents/Frameworks/Helper.app/Contents/MacOS/Helper"
            )),
            Some(PathBuf::from("/Users/alice/Downloads/Routa.app"))
        );
        // Trash, Trashes, AppTranslocation, dev binaries, and relative paths must be rejected
        assert_eq!(
            extract_macos_app_bundle_root(Path::new(
                "/Users/alice/.Trash/Routa.app/Contents/MacOS/routa"
            )),
            None
        );
        assert_eq!(
            extract_macos_app_bundle_root(Path::new(
                "/Volumes/Ext/.Trashes/501/Routa.app/Contents/MacOS/routa"
            )),
            None
        );
        assert_eq!(
            extract_macos_app_bundle_root(Path::new(
                "/private/var/folders/xx/AppTranslocation/UUID/d/Routa.app/Contents/MacOS/routa"
            )),
            None
        );
        assert_eq!(
            extract_macos_app_bundle_root(Path::new(
                "/Users/alice/Documents/Routa/src-tauri/target/debug/routa"
            )),
            None
        );
        assert_eq!(
            extract_macos_app_bundle_root(Path::new("Routa.app/Contents/MacOS/routa")),
            None
        );

        assert!(is_routa_macos_main_executable_path(
            "/Applications/Routa.app/Contents/MacOS/routa"
        ));
        assert!(is_routa_macos_main_executable_path(
            "/Users/alice/Downloads/routa.app/Contents/MacOS/routa"
        ));
        assert!(!is_routa_macos_main_executable_path(
            "/Library/Application Support/Routa/service/routa-procsvc"
        ));
        assert!(!is_routa_macos_main_executable_path(
            "/Library/Application Support/Routa/service/routa-mihomo"
        ));
    }

    #[test]
    fn macos_trash_self_cleanup_watchdog_enforces_triple_gates_and_five_consecutive_ticks() {
        let dir = tempfile::tempdir().unwrap();
        let sys_apps = dir.path().join("Applications");
        let home = dir.path().join("home_alice");
        fs::create_dir_all(&sys_apps).unwrap();
        fs::create_dir_all(home.join("Applications")).unwrap();

        // Fail-safe when owner home cannot be resolved
        assert!(standard_app_bundle_exists(&sys_apps, None));
        assert!(!standard_app_bundle_exists(&sys_apps, Some(&home)));

        // Relocated to ~/Applications/Routa.app or /Applications/routa.app -> detected as present
        fs::create_dir_all(home.join("Applications/Routa.app")).unwrap();
        assert!(standard_app_bundle_exists(&sys_apps, Some(&home)));
        fs::remove_dir_all(home.join("Applications/Routa.app")).unwrap();
        fs::create_dir_all(sys_apps.join("routa.app")).unwrap();
        assert!(standard_app_bundle_exists(&sys_apps, Some(&home)));
        fs::remove_dir_all(sys_apps.join("routa.app")).unwrap();
        assert!(!standard_app_bundle_exists(&sys_apps, Some(&home)));

        let ready = SelfCleanupSnapshot {
            is_idle: true,
            owner_uid: 501,
            registered_app_path: Some(PathBuf::from("/Applications/Routa.app")),
            console_uid: Some(501),
            parent_mounted: true,
            original_app_exists: false,
            standard_location_app_exists: false,
            owner_routa_process_running: false,
        };
        assert!(ready.all_gates_passed());

        // Every single gate failure must block self-cleanup
        assert!(!SelfCleanupSnapshot { is_idle: false, ..ready.clone() }.all_gates_passed());
        assert!(!SelfCleanupSnapshot { owner_uid: 0, console_uid: Some(0), ..ready.clone() }.all_gates_passed());
        assert!(!SelfCleanupSnapshot { registered_app_path: None, ..ready.clone() }.all_gates_passed());
        assert!(!SelfCleanupSnapshot { console_uid: Some(502), ..ready.clone() }.all_gates_passed());
        assert!(!SelfCleanupSnapshot { console_uid: None, ..ready.clone() }.all_gates_passed());
        assert!(!SelfCleanupSnapshot { parent_mounted: false, ..ready.clone() }.all_gates_passed());
        assert!(!SelfCleanupSnapshot { original_app_exists: true, ..ready.clone() }.all_gates_passed());
        assert!(!SelfCleanupSnapshot { standard_location_app_exists: true, ..ready.clone() }.all_gates_passed());
        assert!(!SelfCleanupSnapshot { owner_routa_process_running: true, ..ready.clone() }.all_gates_passed());

        // 4 ticks pass -> DMG replacement / app moved to /Applications on tick 5 -> resets to 0!
        let mut tracker = SelfCleanupTracker::default();
        for _ in 0..4 {
            assert!(!tracker.observe(&ready));
        }
        assert_eq!(tracker.consecutive_ticks, 4);
        assert!(!tracker.observe(&SelfCleanupSnapshot {
            standard_location_app_exists: true,
            ..ready.clone()
        }));
        assert_eq!(tracker.consecutive_ticks, 0);

        // Must pass 5 consecutive ticks again after reset before triggering uninstall
        for expected_count in 1..5 {
            assert!(!tracker.observe(&ready));
            assert_eq!(tracker.consecutive_ticks, expected_count);
        }
        assert!(tracker.observe(&ready));
    }
}
