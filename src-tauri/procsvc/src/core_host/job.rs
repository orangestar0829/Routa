#[cfg(windows)]
mod imp {
    use super::super::wide;
    use std::{
        fs::File,
        io,
        mem::{size_of, zeroed},
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        path::Path,
        ptr::{null, null_mut},
        sync::Arc,
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        Security::SECURITY_ATTRIBUTES,
        System::{JobObjects::*, Pipes::CreatePipe, Threading::*},
    };

    pub(crate) type ProcessGuard = OwnedHandle;

    pub(crate) struct Child {
        job: OwnedHandle,
        pub process: Arc<ProcessGuard>,
        pub pid: u32,
    }
fn ok(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Child {
    /// JOB_LIST 在创建进程时绑定 Job。即使服务在 CreateProcessW 返回前退出，内核也由 Job 回收。
    pub fn spawn(exe: &Path, dir: &Path) -> io::Result<(Self, File)> {
        unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            ok(SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as _,
            ))?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as _,
                lpSecurityDescriptor: null_mut(),
                bInheritHandle: 1,
            };
            let (mut rd, mut wr) = (null_mut(), null_mut());
            ok(CreatePipe(&mut rd, &mut wr, &sa, 0))?;
            let reader = File::from_raw_handle(rd);
            let writer = OwnedHandle::from_raw_handle(wr);
            let mut bytes = 0;
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
            let mut attrs = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let attr = attrs.as_mut_ptr().cast();
            ok(InitializeProcThreadAttributeList(attr, 2, 0, &mut bytes))?;
            let result = (|| {
                let jobs = [job.as_raw_handle()];
                let inherited = [writer.as_raw_handle()];
                for (key, handle) in [
                    (PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs),
                    (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &inherited),
                ] {
                    ok(UpdateProcThreadAttribute(
                        attr,
                        0,
                        key as _,
                        handle.as_ptr().cast(),
                        size_of::<HANDLE>(),
                        null_mut(),
                        null(),
                    ))?;
                }
                let mut si: STARTUPINFOEXW = zeroed();
                si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as _;
                si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                si.StartupInfo.hStdOutput = writer.as_raw_handle();
                si.StartupInfo.hStdError = writer.as_raw_handle();
                si.lpAttributeList = attr;
                // 完整 exe 路径由 lpApplicationName 指定；配置和工作目录由服务固定。
                let mut cmd = wide(std::ffi::OsStr::new("mihomo.exe -d . -f config.yaml"));
                let mut pi: PROCESS_INFORMATION = zeroed();
                ok(CreateProcessW(
                    wide(exe.as_os_str()).as_ptr(),
                    cmd.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                    null(),
                    wide(dir.as_os_str()).as_ptr(),
                    &si.StartupInfo,
                    &mut pi,
                ))?;
                drop(OwnedHandle::from_raw_handle(pi.hThread));
                Ok((
                    Self {
                        job,
                        process: Arc::new(OwnedHandle::from_raw_handle(pi.hProcess)),
                        pid: pi.dwProcessId,
                    },
                    reader,
                ))
            })();
            DeleteProcThreadAttributeList(attr);
            result
        }
    }
    /// A successful request is an acknowledgement about the original process
    /// handle, not merely about sending TerminateJobObject.
    pub fn stop_confirmed(&self) -> io::Result<()> {
        // SAFETY: our original Job and process handles outlive both calls.
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_OBJECT_0 { return Ok(()); }
            let kill = ok(TerminateJobObject(self.job.as_raw_handle(), 1));
            match WaitForSingleObject(self.process.as_raw_handle(), 3000) {
                WAIT_OBJECT_0 => Ok(()),
                windows_sys::Win32::Foundation::WAIT_TIMEOUT => Err(kill.err().unwrap_or_else(||
                    io::Error::new(io::ErrorKind::TimedOut, "managed core did not exit"))),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    pub fn exit_code(&self) -> Option<u32> {
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), 0) != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0;
            GetExitCodeProcess(self.process.as_raw_handle(), &mut code);
            Some(code)
        }
    }
}
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.stop_confirmed();
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::{
        fs::{self, File, OpenOptions},
        io::{self, Write},
        os::{
            fd::{AsRawFd, OwnedFd},
            unix::{fs::OpenOptionsExt, process::CommandExt},
        },
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    const PID_FILE_NAME: &str = "mihomo.pid";

    pub(crate) struct ProcessGuard;

    pub(crate) struct Watchdog {
        write_fd: Option<OwnedFd>,
        child: std::process::Child,
    }

    pub(crate) fn create_cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
        let (reader, writer) = std::io::pipe()?;
        Ok((OwnedFd::from(reader), OwnedFd::from(writer)))
    }

    impl Watchdog {
        pub(crate) fn spawn_with_helper(
            helper_bin: &Path,
            child_pid: u32,
            workdir: &Path,
        ) -> io::Result<Self> {
            let (read_fd, write_fd) = create_cloexec_pipe()?;
            let mut cmd = Command::new(helper_bin);
            cmd.arg("--watch-parent-eof")
                .arg("--child-pid")
                .arg(child_pid.to_string())
                .arg("--workdir")
                .arg(workdir)
                .stdin(Stdio::from(read_fd))
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // 独立进程组：防止 launchd / systemd 按服务进程组强杀时连带杀死看门狗而放过内核。
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let child = cmd.spawn()?;
            Ok(Self {
                write_fd: Some(write_fd),
                child,
            })
        }

        fn disarm_and_reap(&mut self) {
            if let Some(fd) = self.write_fd.take() {
                let byte = [b'Q'];
                unsafe {
                    libc::write(fd.as_raw_fd(), byte.as_ptr().cast(), byte.len());
                }
                drop(fd);
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    _ => {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        return;
                    }
                }
            }
        }
    }

    impl Drop for Watchdog {
        fn drop(&mut self) {
            self.disarm_and_reap();
        }
    }

    fn locate_watchdog_helper(core_exe: &Path) -> Option<PathBuf> {
        if let Some(sibling) = core_exe
            .parent()
            .map(|d| d.join("routa-procsvc"))
            .filter(|p| p.is_file())
        {
            return Some(sibling);
        }
        std::env::current_exe().ok().filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "routa-procsvc")
        })
    }

    fn cleanup_stale_pid_file(dir: &Path) {
        let pid_path = dir.join(PID_FILE_NAME);
        let Ok(text) = fs::read_to_string(&pid_path) else {
            return;
        };
        let Some(old_pid) = text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&p| p > 1 && p != std::process::id())
        else {
            let _ = fs::remove_file(&pid_path);
            return;
        };
        if !crate::unix_service::pid_alive(old_pid)
            || !crate::unix_service::child_matches_workdir(old_pid, dir)
        {
            let _ = fs::remove_file(&pid_path);
            return;
        };
        let target = old_pid as libc::pid_t;
        unsafe {
            libc::kill(-target, libc::SIGTERM);
            libc::kill(target, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        while crate::unix_service::pid_alive(old_pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        if crate::unix_service::pid_alive(old_pid) {
            unsafe {
                libc::kill(-target, libc::SIGKILL);
                libc::kill(target, libc::SIGKILL);
            }
        }
        let _ = fs::remove_file(&pid_path);
    }

    fn write_pid_file(path: &Path, pid: u32) {
        let _ = fs::remove_file(path);
        if let Ok(mut f) = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            let _ = writeln!(f, "{pid}");
        }
    }

    fn remove_pid_file_if_owned(path: &Path, pid: u32) {
        if let Ok(text) = fs::read_to_string(path) {
            if text.trim().parse::<u32>().ok() == Some(pid) {
                let _ = fs::remove_file(path);
            }
        }
    }

    pub(crate) struct Child {
        watchdog: Option<Watchdog>,
        pid_file: PathBuf,
        child: Mutex<std::process::Child>,
        pub process: Arc<ProcessGuard>,
        pub pid: u32,
    }

    impl Child {
        pub fn spawn(exe: &Path, dir: &Path) -> io::Result<(Self, File)> {
            cleanup_stale_pid_file(dir);

            let (read_fd, write_fd) = create_cloexec_pipe()?;
            let reader = File::from(read_fd);
            let writer_out = File::from(write_fd);
            let writer_err = writer_out.try_clone()?;

            let config_path = dir.join("config.yaml");
            let mut cmd = Command::new(exe);
            // 传入绝对路径 `-d <dir>`，确保 `--watch-parent-eof` 的 `child_matches_workdir` 精确命中。
            cmd.arg("-d")
                .arg(dir)
                .arg("-f")
                .arg(&config_path)
                .current_dir(dir)
                .stdin(Stdio::null())
                .stdout(Stdio::from(writer_out))
                .stderr(Stdio::from(writer_err));

            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }

            let child = cmd.spawn()?;
            let pid = child.id();
            let pid_file = dir.join(PID_FILE_NAME);
            write_pid_file(&pid_file, pid);

            let watchdog = locate_watchdog_helper(exe)
                .and_then(|helper| Watchdog::spawn_with_helper(&helper, pid, dir).ok());

            Ok((
                Self {
                    watchdog,
                    pid_file,
                    child: Mutex::new(child),
                    process: Arc::new(ProcessGuard),
                    pid,
                },
                reader,
            ))
        }

        /// Wait on the actual owned child, not on an inferred socket or PID alone.
        pub fn stop_confirmed(&self) -> io::Result<()> {
            let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
            if guard.try_wait()?.is_some() {
                remove_pid_file_if_owned(&self.pid_file, self.pid);
                return Ok(());
            }
            let target = self.pid as libc::pid_t;
            for signal in [libc::SIGTERM, libc::SIGKILL] {
                // The original child handle is held until wait confirms its exit.
                unsafe {
                    libc::kill(-target, signal);
                    libc::kill(target, signal);
                }
                let deadline = Instant::now() + Duration::from_millis(1500);
                loop {
                    if guard.try_wait()?.is_some() {
                        remove_pid_file_if_owned(&self.pid_file, self.pid);
                        return Ok(());
                    }
                    if Instant::now() >= deadline { break; }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            Err(io::Error::new(io::ErrorKind::TimedOut, "managed core did not exit"))
        }

        pub fn exit_code(&self) -> Option<u32> {
            let mut guard = self.child.lock().unwrap_or_else(|e| e.into_inner());
            match guard.try_wait() {
                Ok(Some(status)) => Some(status.code().unwrap_or(1) as u32),
                _ => None,
            }
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            // A confirmed child was already reaped; do not signal a stale PID again.
            let stopped = self.stop_confirmed().is_ok();
            if stopped {
                if let Some(mut wd) = self.watchdog.take() {
                    wd.disarm_and_reap();
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) use Watchdog as TestWatchdog;

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        #[test]
        fn child_passes_explicit_workdir_and_watchdog_uses_independent_process_group() {
            let dir = tempfile::tempdir().unwrap();
            let fake_core = dir.path().join("fake-mihomo.sh");
            fs::write(&fake_core, "#!/bin/sh\nsleep 30\n").unwrap();
            fs::set_permissions(&fake_core, fs::Permissions::from_mode(0o755)).unwrap();

            let (child, _reader) = Child::spawn(&fake_core, dir.path()).unwrap();
            assert_eq!(
                fs::read_to_string(dir.path().join("mihomo.pid"))
                    .unwrap()
                    .trim()
                    .parse::<u32>()
                    .unwrap(),
                child.pid
            );
            assert!(
                crate::unix_service::child_matches_workdir(child.pid, dir.path()),
                "spawned child command line must match child_matches_workdir"
            );

            let fake_helper = dir.path().join("fake-helper.sh");
            fs::write(&fake_helper, "#!/bin/sh\ncat >/dev/null\n").unwrap();
            fs::set_permissions(&fake_helper, fs::Permissions::from_mode(0o755)).unwrap();

            let wd = TestWatchdog::spawn_with_helper(&fake_helper, child.pid, dir.path()).unwrap();
            let wd_pid = wd.child.id() as libc::pid_t;
            let wd_pgid = unsafe { libc::getpgid(wd_pid) };
            let self_pgid = unsafe { libc::getpgid(0) };
            assert_eq!(wd_pgid, wd_pid);
            assert_ne!(wd_pgid, self_pgid);

            drop(wd);
            drop(child);
            assert!(!dir.path().join("mihomo.pid").exists());
        }
    }
}

pub(crate) use imp::{Child, ProcessGuard};
