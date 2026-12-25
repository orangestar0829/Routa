pub mod apps;
pub mod commands;
pub mod config_gen;
pub mod core;
pub mod desktop;
pub mod error;
pub mod i18n;
pub mod model;
pub mod monitor;
pub mod netif;
pub mod notify;
pub mod procroute;
pub mod runtime;
pub mod scheduler;
pub mod stats;
pub mod store;
pub mod subscription;
pub mod system_proxy;
pub mod tailnet;
pub mod tailscale;
#[cfg(windows)]
pub mod taskbar_status;
pub mod tray;
pub mod updater;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::{Emitter, Manager, RunEvent, WindowEvent};
use tauri_specta::{collect_commands, Builder};
use tokio::sync::mpsc;

use crate::core::api::{HttpMihomoApi, MihomoApi};
use crate::core::ports::default_port_owners;
use crate::core::process::{CoreLauncher, ProcessLauncher};
use crate::model::Settings;
use crate::netif::default_interfaces;
use crate::runtime::{ApiFor, LauncherFor, Runtime, RuntimeEvent};
use crate::store::Store;

/// The bundled mihomo: next to the executable in production (`mihomo.exe` on
/// Windows, `routa-mihomo` on Unix), falling back to `src-tauri/binaries/` in
/// debug builds.
fn sidecar_path() -> PathBuf {
    #[cfg(windows)]
    const PROD_NAME: &str = "mihomo.exe";
    #[cfg(not(windows))]
    const PROD_NAME: &str = "routa-mihomo";

    if let Some(p) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(PROD_NAME)))
        .filter(|p| p.exists())
    {
        return p;
    }
    #[cfg(debug_assertions)]
    {
        let bin_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("binaries");
        #[cfg(windows)]
        {
            return bin_dir.join(format!("mihomo-{}.exe", env!("ROUTA_TARGET_TRIPLE")));
        }
        #[cfg(not(windows))]
        {
            let suffixed = bin_dir.join(format!("routa-mihomo-{}", env!("ROUTA_TARGET_TRIPLE")));
            if suffixed.is_file() {
                return suffixed;
            }
            return bin_dir.join(PROD_NAME);
        }
    }
    #[cfg(not(debug_assertions))]
    {
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join(PROD_NAME)))
            .unwrap_or_else(|| PathBuf::from(PROD_NAME))
    }
}

/// The main window is created here rather than from tauri.conf.json so that
/// its config is looked up and built in one place, avoiding RFC 7396 JSON Merge
/// Patch array replacement across platform config overrides.
fn create_main_window(app: &tauri::App) -> tauri::Result<()> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")
        .expect("main window missing from tauri.conf.json")
        .clone();
    #[allow(unused_mut)]
    let mut builder = tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?
        .initialization_script(desktop::bootstrap_init_script());
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .decorations(true)
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(14.0, 20.0));
    }
    builder.build()?;
    Ok(())
}

fn build_runtime(
    app: &tauri::AppHandle,
    data_dir: PathBuf,
    procroute: Arc<procroute::ProcRouteManager>,
) -> Result<Arc<Runtime>, Box<dyn std::error::Error>> {
    let store = Store::open(data_dir)?;
    let workdir = store.core_workdir();
    let launcher_for: LauncherFor = Arc::new(move |_s: &Settings| {
        Arc::new(ProcessLauncher {
            bin: sidecar_path(),
            workdir: workdir.clone(),
        }) as Arc<dyn CoreLauncher>
    });
    let api_for: ApiFor = Box::new(|port, secret| Arc::new(HttpMihomoApi::new(port, secret)) as Arc<dyn MihomoApi>);
    let (tx, mut rx) = mpsc::channel::<RuntimeEvent>(1024);
    let rt = Arc::new(Runtime::new(
        store,
        default_interfaces(),
        launcher_for,
        api_for,
        default_port_owners(),
        tx,
    ));
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(ev) = rx.recv().await {
            let res = match ev {
                RuntimeEvent::Status(s) => {
                    procroute.runtime_changed();
                    tray::refresh(&handle);
                    handle.emit("runtime-status", s)
                }
                RuntimeEvent::Traffic(t) => {
                    tray::update_menubar_traffic(&handle, t.total_rate.up, t.total_rate.down);
                    handle.emit("traffic", t)
                }
                RuntimeEvent::TrafficSnapshot(t) => {
                    tray::update_menubar_traffic(&handle, t.total_rate.up, t.total_rate.down);
                    handle.emit("traffic-snapshot", t)
                }
                RuntimeEvent::Notify(n) => {
                    notify::show(&handle, n);
                    Ok(())
                }
            };
            if let Err(e) = res {
                eprintln!("emit event failed: {e}");
            }
        }
    });
    Ok(rt)
}

/// Passed by the OS autostart entry so a boot-time start never blocks on the
/// "install update?" dialog.
const AUTOSTART_ARG: &str = "--autostart";

/// Shared shutdown state machine gate (`0 = running`, `1 = shutting down`, `2 = done`).
/// Allows `InstallThenRestart` to mark shutdown complete after explicit teardown.
#[derive(Clone)]
pub struct ExitGate(Arc<AtomicU8>);

impl ExitGate {
    pub fn mark_done(&self) {
        self.0.store(2, Ordering::SeqCst);
    }
}

/// Detects and removes legacy lowercase `~/Library/LaunchAgents/routa.plist` before
/// `tauri_plugin_autostart` writes uppercase `Routa.plist`.
///
/// Must delete `routa.plist` *before* `autostart.enable()`: on default case-insensitive APFS,
/// `routa.plist` and `Routa.plist` share the same directory entry, so deleting `routa.plist`
/// *after* `enable()` would remove the newly written `Routa.plist`.
#[cfg(any(target_os = "macos", test))]
fn cleanup_legacy_lowercase_launch_agent(
    agents_dir: &std::path::Path,
    bootout: impl FnOnce(&std::path::Path),
) -> bool {
    let Ok(entries) = std::fs::read_dir(agents_dir) else {
        return false;
    };
    let legacy_path = entries
        .flatten()
        .find(|e| e.file_name().to_str() == Some("routa.plist"))
        .map(|e| e.path());
    let Some(path) = legacy_path else {
        return false;
    };
    bootout(&path);
    let _ = std::fs::remove_file(&path);
    true
}

/// Entries registered by older versions lack `--autostart` (or use legacy lowercase
/// `~/Library/LaunchAgents/routa.plist` pointing at `routa.app`); enabling again
/// rewrites them cleanly. Only for installed builds, so a dev build never points
/// the user's autostart entry at itself.
fn reregister_autostart(app: &tauri::AppHandle) {
    use tauri_plugin_autostart::ManagerExt;
    if !updater::is_updater_supported() {
        return;
    }
    let autostart = app.autolaunch();
    #[allow(unused_mut)]
    let mut should_enable = autostart.is_enabled().unwrap_or(false);
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        let agents_dir = PathBuf::from(home).join("Library/LaunchAgents");
        let migrated = cleanup_legacy_lowercase_launch_agent(&agents_dir, |plist_path| {
            let uid = unsafe { libc::geteuid() };
            let domain = format!("gui/{uid}");
            let _ = std::process::Command::new("/bin/launchctl")
                .args(["bootout", &domain])
                .arg(plist_path)
                .output();
        });
        should_enable |= migrated;
    }
    if should_enable {
        if let Err(e) = autostart.enable() {
            eprintln!("autostart: re-register failed: {e}");
        }
    }
}

/// Commands and extra types exported to `src/bindings.ts`.
fn specta_builder() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new()
        .commands(collect_commands![
            commands::get_model,
            commands::get_status,
            commands::save_listener,
            commands::save_proxy,
            commands::save_shared_routing,
            commands::delete_listener,
            commands::save_exit,
            commands::delete_exit,
            commands::save_subscription,
            commands::delete_subscription,
            commands::refresh_subscription,
            commands::preview_subscription,
            commands::commit_subscription_preview,
            commands::delete_subscription_replacing,
            commands::restore_subscription,
            commands::retry_subscription_apply,
            commands::select_group_member,
            commands::test_delays,
            commands::monitor_probe_now,
            commands::monitor_in_use_nodes,
            commands::save_settings,
            commands::save_manual_node,
            commands::delete_manual_node,
            commands::delete_manual_node_replacing,
            commands::save_node_group,
            commands::delete_node_group,
            commands::parse_proxy_yaml,
            commands::parse_proxy_yaml_batch,
            commands::parse_share_link,
            commands::save_manual_nodes,
            commands::group_now,
            commands::reset_traffic,
            commands::core_start,
            commands::core_stop,
            commands::core_restart,
            commands::open_log_dir,
            commands::tailnet_peers,
            commands::open_login_url,
            commands::open_project_link,
            commands::retry_tailscale_exit_nodes,
            commands::save_process_rule,
            commands::remove_learned_process_path,
            commands::delete_process_rule,
            commands::set_exit_prompt,
            commands::quit_app,
            commands::disable_routing_and_quit,
            commands::procroute_status,
            commands::procroute_retry,
            commands::procroute_install,
            commands::procroute_uninstall,
            commands::procroute_cleanup,
            commands::list_running_processes,
            desktop::desktop_state,
            desktop::save_ui_preferences,
            desktop::set_language,
            desktop::set_desktop_connection,
            desktop::set_system_proxy_port,
            desktop::set_system_proxy_lan,
            desktop::set_system_proxy_mode,
            desktop::select_system_node,
            desktop::change_process_node,
            desktop::set_process_rule_enabled,
            desktop::save_process_rule_confirmed,
            desktop::get_connection_details,
            desktop::close_connection,
            desktop::close_all_connections,
            desktop::read_core_log,
            desktop::enable_app,
            desktop::disable_app,
            apps::commands::apps_list,
            apps::commands::app_conflicts,
            apps::commands::launch_app,
            apps::commands::open_app_download,
            apps::commands::save_app_config,
            apps::commands::delete_or_hide_app,
            apps::commands::restore_hidden_app,
            apps::commands::reset_builtin_app,
            apps::commands::pick_exe_file,
            apps::commands::resolve_process_input,
            updater::update_status,
            updater::update_check,
            updater::update_install,
        ])
        // Payload of the "procroute-flows" event (not returned by any command).
        .typ::<routa_procsvc_proto::Flow>()
        .typ::<crate::model::NodeMonitorSettings>()
        .typ::<crate::monitor::InUseNodes>()
        .typ::<crate::monitor::MonitorStatus>()
        .typ::<crate::monitor::MonitorNotice>()
        .typ::<crate::error::BackendError>()
}

/// Writes `src/bindings.ts` (debug builds do this at every start).
#[cfg(debug_assertions)]
fn export_bindings(builder: &Builder<tauri::Wry>) {
    builder
        .export(
            // i64/u64 values (timestamps, byte counters) stay far below 2^53.
            specta_typescript::Typescript::default()
                .bigint(specta_typescript::BigIntExportBehavior::Number)
                .header("// @ts-nocheck"),
            concat!(env!("CARGO_MANIFEST_DIR"), "/../src/bindings.ts"),
        )
        .expect("failed to export typescript bindings");
}

pub fn run() {
    #[cfg(target_os = "linux")]
    {
        // Work around blank/flickering WebKitGTK DMA-BUF rendering on Wayland + NVIDIA.
        if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && std::path::Path::new("/proc/driver/nvidia/version").exists()
            && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
        {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }

    let builder = specta_builder();
    #[cfg(debug_assertions)]
    {
        export_bindings(&builder);
        // `routa --export-bindings`: regenerate the bindings without starting the app.
        if std::env::args().any(|a| a == "--export-bindings") {
            return;
        }
    }

    let tauri_builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![AUTOSTART_ARG]),
        ))
        .plugin(tauri_plugin_updater::Builder::new().build());
    #[cfg(unix)]
    let tauri_builder = if notify::unix_notifications_supported() {
        tauri_builder.plugin(tauri_plugin_notification::init())
    } else {
        tauri_builder
    };

    let app = tauri_builder
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            create_main_window(app)?;
            let data_dir = app.path().app_data_dir()?;
            // Dev builds toast as PowerShell (see notify.rs); keep their registry clean.
            #[cfg(windows)]
            if !cfg!(debug_assertions) {
                notify::register_app_id(&app.config().identifier, &data_dir);
            }
            let desktop = Arc::new(desktop::Desktop::open(data_dir.clone()).map_err(std::io::Error::other)?);
            i18n::set_global(desktop.resolved_language());
            {
                let dt = desktop.clone();
                let prev = std::panic::take_hook();
                std::panic::set_hook(Box::new(move |info| {
                    dt.release_system_proxy_on_panic();
                    prev(info);
                }));
            }
            {
                let sig_app = app.handle().clone();
                let sig_dt = desktop.clone();
                tauri::async_runtime::spawn(async move {
                    #[cfg(unix)]
                    {
                        use tokio::signal::unix::{signal, SignalKind};
                        let mut term = signal(SignalKind::terminate()).ok();
                        let mut hup = signal(SignalKind::hangup()).ok();
                        tokio::select! {
                            _ = tokio::signal::ctrl_c() => {}
                            _ = async { if let Some(s) = term.as_mut() { s.recv().await; } else { std::future::pending::<()>().await; } } => {}
                            _ = async { if let Some(s) = hup.as_mut() { s.recv().await; } else { std::future::pending::<()>().await; } } => {}
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = tokio::signal::ctrl_c().await;
                    }
                    sig_dt.release_system_proxy();
                    sig_app.exit(0);
                });
            }
            let updater = Arc::new(updater::Updater::new(app.handle().clone(), data_dir.clone()));
            let managed_apps = Arc::new(apps::ManagedApps::new(data_dir.join("ai-apps.json")));
            let procroute = procroute::create_manager();
            let rt = build_runtime(app.handle(), data_dir, procroute.clone())?;
            app.manage(desktop.clone());
            app.manage(rt.clone());
            app.manage(updater.clone());
            app.manage(managed_apps.clone());
            app.manage(procroute.clone());
            #[cfg(target_os = "linux")]
            {
                if tray::is_supported_on_linux() && tray::has_status_notifier_watcher() {
                    if let Err(e) = tray::setup(app.handle()) {
                        eprintln!("tray setup failed, continuing without tray: {e}");
                        desktop.set_tray_available(false);
                    }
                } else {
                    eprintln!("tray unavailable (missing appindicator library or StatusNotifierWatcher); disabling tray");
                    desktop.set_tray_available(false);
                }
            }
            #[cfg(not(target_os = "linux"))]
            tray::setup(app.handle())?;
            #[cfg(windows)]
            if let Some(status) = taskbar_status::spawn(app.handle(), rt.clone(), desktop.clone()) {
                app.manage(status);
            }
            if !desktop.is_app_translocated() {
                reregister_autostart(app.handle());
            }
            let autostarted = std::env::args().any(|a| a == AUTOSTART_ARG);
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                // First, before anything touches the core or the service: a
                // ready update may be installed now, in which case Routa exits
                // without starting the core or the procroute client (whose
                // Attach would otherwise be displaced by settle_graceful).
                if updater::install::startup_gate(&handle, &updater, &procroute, autostarted).await {
                    return;
                }
                if let Err(e) = desktop.initialize(&rt).await {
                    eprintln!("default proxy initialization: {e}");
                }
                apps::commands::sync_rules(&rt, &managed_apps.effective_catalog()).await;
                {
                    let sync_rt = rt.clone();
                    let sync_dt = desktop.clone();
                    let sync_apps = managed_apps.clone();
                    let sync_handle = handle.clone();
                    apps::fetch::spawn_refresh(managed_apps, move |_catalog| {
                        let (rt, dt, apps, handle) = (
                            sync_rt.clone(),
                            sync_dt.clone(),
                            sync_apps.clone(),
                            sync_handle.clone(),
                        );
                        tauri::async_runtime::spawn(async move {
                            let _op = dt.operation.lock().await;
                            apps::commands::sync_rules(&rt, &apps.effective_catalog()).await;
                            if let Err(e) = handle.emit("apps-changed", ()) {
                                eprintln!("emit apps-changed failed: {e}");
                            }
                        });
                    });
                }
                let session = procroute.startup_session(&rt).await;
                match rt.start().await {
                    Ok(()) => eprintln!("runtime: started"),
                    Err(e) => eprintln!("runtime: start failed: {e}"),
                }
                // Only now: before the first start the core reads as Stopped
                // (no reason), which would push Block to every rule. Until
                // then the service keeps its own "Routa absent" fallback.
                procroute.spawn(rt.clone(), handle.clone(), session);
                if updater::is_updater_supported() && !desktop.is_app_translocated() {
                    updater.spawn_background();
                }
                desktop.clone().spawn_monitor(rt.clone(), handle);
                // Enabled apps need the core whatever capture state says.
                if desktop::apps_need_core(&rt.model())
                    && matches!(rt.status().core, crate::core::process::CoreState::Stopped)
                {
                    rt.restart_core().await;
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window
                    .app_handle()
                    .try_state::<Arc<desktop::Desktop>>()
                    .is_none_or(|d| d.close_to_tray())
                {
                    api.prevent_close();
                    tray::hide_main_window_to_tray(window);
                } else {
                    api.prevent_close();
                    tray::request_quit(window.app_handle());
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    // Shutdown (stop mihomo, persist totals) must run exactly once on any
    // exit path and finish before the process goes away. State 0 = running,
    // 1 = shutdown in progress (every exit request is prevented), 2 = done
    // (set right before our own app.exit; requests then pass). RunEvent::Exit
    // is the fallback for paths that skip ExitRequested.
    let state = Arc::new(AtomicU8::new(0));
    app.manage(ExitGate(state.clone()));
    app.run(move |app, event| match event {
        RunEvent::ExitRequested { api, .. } => {
            if state.load(Ordering::SeqCst) == 2 {
                return;
            }
            api.prevent_exit();
            if state
                .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return; // already shutting down
            }
            if let Some(dt) = app.try_state::<Arc<desktop::Desktop>>() {
                dt.release_system_proxy();
            }
            #[cfg(windows)]
            if let Some(status) = app.try_state::<taskbar_status::TaskbarStatus>() {
                status.shutdown();
            }
            let app = app.clone();
            let state = state.clone();
            tauri::async_runtime::spawn(async move {
                // Before the core stops: tells the service this is a normal
                // exit (rules fall back per on_fault). Waits for the bounded management reply.
                let pr = app
                    .try_state::<Arc<procroute::ProcRouteManager>>()
                    .map(|p| Arc::clone(&*p));
                let bye = match &pr {
                    Some(pr) => pr.goodbye().await,
                    None => procroute::GoodbyeOutcome::NotSpawned,
                };
                if let Some(rt) = app.try_state::<Arc<Runtime>>() {
                    let rt = Arc::clone(&*rt);
                    if let Some(dt) = app.try_state::<Arc<desktop::Desktop>>() {
                        dt.shutdown(&rt).await;
                    }
                    // Spawned so a panic is caught; bounded so exit cannot hang.
                    let job = tauri::async_runtime::spawn(async move { rt.shutdown().await });
                    match tokio::time::timeout(Duration::from_secs(10), job).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => eprintln!("shutdown failed: {e}"),
                        Err(_) => eprintln!("shutdown timed out after 10s"),
                    }
                }
                state.store(2, Ordering::SeqCst);
                // Launches only once the service confirmed Goodbye (settling
                // it directly if `bye` was not confirmed).
                if let Some(pr) = &pr {
                    updater::install::run_pending_install(&app, pr, bye).await;
                }
                app.exit(0);
            });
        }
        RunEvent::Exit => {
            if let Some(dt) = app.try_state::<Arc<desktop::Desktop>>() {
                dt.release_system_proxy();
            }
            #[cfg(windows)]
            if let Some(status) = app.try_state::<taskbar_status::TaskbarStatus>() {
                status.shutdown();
            }
            if state.swap(2, Ordering::SeqCst) == 0 {
                let pr = app
                    .try_state::<Arc<procroute::ProcRouteManager>>()
                    .map(|p| Arc::clone(&*p));
                let bye = match &pr {
                    Some(pr) => tauri::async_runtime::block_on(pr.goodbye()),
                    None => procroute::GoodbyeOutcome::NotSpawned,
                };
                if let Some(rt) = app.try_state::<Arc<Runtime>>() {
                    if let Some(dt) = app.try_state::<Arc<desktop::Desktop>>() {
                        tauri::async_runtime::block_on(dt.shutdown(&rt));
                    }
                    tauri::async_runtime::block_on(rt.shutdown());
                }
                // Only on this path, which said Goodbye just above.
                if let Some(pr) = &pr {
                    tauri::async_runtime::block_on(updater::install::run_pending_install(app, pr, bye));
                }
            }
            // Runs after plugins' `RunEvent::Exit` (so `tauri-plugin-single-instance` has
            // already released its D-Bus name / Unix socket) and regardless of whether
            // shutdown happened in `update_install`, `ExitRequested`, or `Exit`.
            #[cfg(unix)]
            updater::run_pending_relaunch();
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            tray::show_main_window(app);
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_legacy_lowercase_launch_agent_removes_before_uppercase_write() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("routa.plist");
        std::fs::write(&legacy, b"<plist>old</plist>").unwrap();

        let mut booted_out = None;
        let found = cleanup_legacy_lowercase_launch_agent(dir.path(), |p| {
            booted_out = Some(p.to_path_buf());
        });
        assert!(found);
        assert_eq!(booted_out, Some(legacy));
        assert!(!dir.path().join("routa.plist").exists());

        // Subsequent write of uppercase `Routa.plist` preserves exact uppercase entry
        // even on default case-insensitive APFS, and a second pass does not touch `Routa.plist`!
        let upper = dir.path().join("Routa.plist");
        std::fs::write(&upper, b"<plist>new</plist>").unwrap();
        let found_again = cleanup_legacy_lowercase_launch_agent(dir.path(), |_| {
            panic!("uppercase Routa.plist must not be treated as legacy lowercase routa.plist");
        });
        assert!(!found_again);
        assert!(upper.is_file());
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        assert_eq!(names, vec!["Routa.plist".to_string()]);
    }
}
