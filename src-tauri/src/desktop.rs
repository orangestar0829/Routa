//! Persisted presentation preferences and the single explicitly managed proxy.
use crate::{
    apps::{rules as app_rules, CatalogApp, ManagedApps},
    core::{apply::ApplyOutcome, process::CoreState},
    error::{BackendError, ErrorCode},
    i18n::{self, Language, ResolvedLanguage},
    model::*,
    procroute::{ComponentState, ProcRouteManager},
    runtime::Runtime,
    store::{read_json, write_json_atomic},
    system_proxy::{AuthMode, SystemProxy},
};
use serde::{Deserialize, Serialize};
#[cfg(any(target_os = "macos", test))]
use std::path::Path;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

/// Display name and first candidate port of the system proxy entry.
pub const SYSTEM_PROXY_NAME: &str = "系统代理";
pub const DEFAULT_SYSTEM_PORT: u16 = 7881;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub enum CaptureMode {
    #[default]
    System,
    Tun,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub enum TaskbarStatusMode {
    #[default]
    Rotate,
    Fixed(ListenerId),
}
/// The bar shows one of the two, to stay narrow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub enum TaskbarTraffic {
    #[default]
    Values,
    Chart,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(default)]
pub struct TaskbarStatusPrefs {
    pub enabled: bool,
    pub mode: TaskbarStatusMode,
    pub traffic: TaskbarTraffic,
}
impl Default for TaskbarStatusPrefs {
    fn default() -> Self {
        Self { enabled: true, mode: TaskbarStatusMode::Rotate, traffic: TaskbarTraffic::Values }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, specta::Type)]
#[serde(default)]
pub struct UiPreferences {
    pub listener_id: Option<ListenerId>,
    pub exit_id: Option<ExitId>,
    #[serde(deserialize_with = "read_capture_preference")]
    pub capture_mode: CaptureMode,
    pub close_to_tray: bool,
    pub taskbar_status: TaskbarStatusPrefs,
    /// Displays fixed-width live throughput beside the macOS menu bar tray icon.
    #[serde(default)]
    pub menubar_speed: bool,
    /// The apps page no longer asks before resetting an app's connections.
    #[serde(default, alias = "skip_ai_reset_prompt")]
    pub skip_app_reset_prompt: bool,
    /// UI language preference; updated exclusively via `set_language`.
    #[serde(default)]
    pub language: Language,
}
#[derive(Clone, Debug, Serialize, specta::Type)]
pub struct AutoTun {
    pub apps: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "lowercase")]
pub enum DesktopPlatform {
    Windows,
    Macos,
    Linux,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct DesktopCapabilities {
    pub process_routing: bool,
    pub tun: bool,
    pub guard: bool,
    pub taskbar_status: bool,
    pub tray_available: bool,
    pub app_translocated: bool,
}

pub fn current_platform() -> DesktopPlatform {
    #[cfg(windows)]
    {
        DesktopPlatform::Windows
    }
    #[cfg(target_os = "macos")]
    {
        DesktopPlatform::Macos
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        DesktopPlatform::Linux
    }
}

/// Detects whether a macOS executable is running directly from a mounted DMG (`/Volumes/`)
/// or Gatekeeper's randomized read-only App Translocation path (`/AppTranslocation/`).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_macos_translocated_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("/Volumes/") || s.contains("/AppTranslocation/")
}

pub fn is_app_translocated() -> bool {
    #[cfg(target_os = "macos")]
    {
        std::env::current_exe()
            .map(|p| is_macos_translocated_path(&p))
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Builds a synchronous `AtDocumentStart` initialization script injecting `{ platform, capabilities }`
/// so the frontend renders frame 0 without waiting for async `desktop_state` IPC (eliminating
/// titlebar traffic-light shifts, taskbar/menubar card swaps, and Linux BTF/non-BTF guard flashes).
pub fn bootstrap_init_script() -> String {
    #[derive(Serialize)]
    struct BootstrapPayload {
        platform: DesktopPlatform,
        capabilities: DesktopCapabilities,
    }

    let tray_available = {
        #[cfg(target_os = "linux")]
        {
            crate::tray::is_supported_on_linux() && crate::tray::has_status_notifier_watcher()
        }
        #[cfg(not(target_os = "linux"))]
        {
            true
        }
    };
    let payload = BootstrapPayload {
        platform: current_platform(),
        capabilities: DesktopCapabilities {
            process_routing: cfg!(any(windows, unix)),
            tun: cfg!(any(windows, unix)),
            guard: crate::procroute::platform::supports_guard(),
            taskbar_status: taskbar_status_supported(),
            tray_available,
            app_translocated: is_app_translocated(),
        },
    };
    let json = serde_json::to_string(&payload).expect("serialize desktop bootstrap");
    format!("window.__ROUTA_DESKTOP_BOOTSTRAP__ = {json};")
}

#[derive(Clone, Debug, Serialize, specta::Type)]
pub struct DesktopState {
    pub platform: DesktopPlatform,
    pub capabilities: DesktopCapabilities,
    pub preferences: UiPreferences,
    pub resolved_language: ResolvedLanguage,
    pub connection: Option<CaptureMode>,
    pub requested: Option<CaptureMode>,
    pub error: Option<BackendError>,
    pub auto_tun: Option<AutoTun>,
    pub tun_block_reason: Option<BackendError>,
    pub core_service_available: bool,
    pub taskbar_status_supported: bool,
}
fn taskbar_status_supported() -> bool {
    #[cfg(windows)]
    return crate::taskbar_status::host::supported();
    #[cfg(not(windows))]
    false
}
fn read_capture_preference<'de, D: serde::Deserializer<'de>>(d: D) -> Result<CaptureMode, D::Error> {
    match String::deserialize(d)?.as_str() {
        "System" | "Apps" => Ok(CaptureMode::System),
        "Tun" => Ok(CaptureMode::Tun),
        other => Err(serde::de::Error::unknown_variant(other, &["System", "Tun"])),
    }
}

pub struct Desktop {
    file: PathBuf,
    prefs: Mutex<UiPreferences>,
    active: Mutex<Option<CaptureMode>>,
    error: Mutex<Option<BackendError>>,
    pub(crate) operation: tokio::sync::Mutex<()>,
    proxy: SystemProxy,
    tray_available: AtomicBool,
}
pub(crate) fn result_ok(outcome: &ApplyOutcome) -> Result<(), BackendError> {
    match outcome {
        ApplyOutcome::Reloaded {
            failed_listeners,
            uncut,
            ..
        } if failed_listeners.is_empty() && *uncut == 0 => Ok(()),
        ApplyOutcome::Reloaded {
            failed_listeners, ..
        } => Err(BackendError::params(
            ErrorCode::ApplyPartialListeners,
            [(
                "listeners",
                failed_listeners
                    .iter()
                    .map(|l| format!("{} ({})", l.name, l.port))
                    .collect::<Vec<_>>()
                    .join(", "),
            )],
        )),
        ApplyOutcome::StopUnconfirmed { error }
        | ApplyOutcome::FailedKeptPrevious { error }
        | ApplyOutcome::FailedClosed { error, .. }
        | ApplyOutcome::FailedCoreStopped { error } => {
            Err(BackendError::detail(ErrorCode::ApplyFailed, error.clone()))
        }
        ApplyOutcome::NotRunning { start_error } => match start_error {
            Some(err) => Err(BackendError::detail(ErrorCode::ApplyFailed, err.clone())),
            None => Err(ErrorCode::CoreNotRunningDeferred.into()),
        },
    }
}
pub(crate) fn validation(e: Vec<ValidationError>) -> BackendError {
    BackendError::validation(e)
}
impl Desktop {
    pub fn close_to_tray(&self) -> bool {
        self.tray_available.load(Ordering::Relaxed) && self.prefs().close_to_tray
    }
    pub fn set_tray_available(&self, available: bool) {
        self.tray_available.store(available, Ordering::Relaxed);
        if !available {
            self.prefs.lock().unwrap().close_to_tray = false;
        }
    }
    pub fn is_app_translocated(&self) -> bool {
        is_app_translocated()
    }
    pub fn open(dir: PathBuf) -> Result<Self, BackendError> {
        let file = dir.join("ui-preferences.json");
        let raw = read_json::<serde_json::Value>(&file)
            .map_err(|e| BackendError::detail(ErrorCode::UiPrefsReadFailed, e.to_string()))?;
        let loaded = if let Some(mut raw) = raw {
            let cleaned = raw
                .as_object_mut()
                .map(|p| p.remove("legacy_rule_ids").is_some() | p.remove("auto_connect").is_some())
                .unwrap_or(false);
            let prefs = UiPreferences::deserialize(&raw)
                .map_err(|e| BackendError::detail(ErrorCode::UiPrefsReadFailed, e.to_string()))?;
            if cleaned {
                write_json_atomic(&file, &raw)
                    .map_err(|e| BackendError::detail(ErrorCode::UiPrefsWriteFailed, e.to_string()))?;
            }
            Some(prefs)
        } else {
            None
        };
        let default_close_to_tray = {
            #[cfg(target_os = "linux")]
            {
                crate::tray::is_supported_on_linux() && crate::tray::has_status_notifier_watcher()
            }
            #[cfg(not(target_os = "linux"))]
            {
                true
            }
        };
        let prefs = loaded.unwrap_or_else(|| UiPreferences {
            close_to_tray: default_close_to_tray,
            ..Default::default()
        });
        let proxy = SystemProxy::new(dir.join("system-proxy-lease.json"));
        // Recover a previous interrupted run, but never clobber a newer proxy owner,
        // never spawn interactive authorization dialogs during app startup, and never
        // block app startup if OS proxy tools are temporarily unavailable.
        let mut startup_error = None;
        if let Err(e) = proxy.release_non_interactive() {
            if SystemProxy::is_auth_interaction_required(&e) {
                if matches!(proxy.owns(), Ok(true)) {
                    startup_error = Some(e);
                }
            } else {
                eprintln!("system proxy recovery on startup failed: {e}");
            }
        }
        proxy.refresh_cached_port();
        Ok(Self {
            file,
            prefs: Mutex::new(prefs),
            active: Mutex::new(None),
            error: Mutex::new(startup_error),
            operation: tokio::sync::Mutex::new(()),
            proxy,
            tray_available: AtomicBool::new(true),
        })
    }
    fn prefs(&self) -> UiPreferences {
        self.prefs.lock().unwrap().clone()
    }
    fn persist(&self, p: UiPreferences) -> Result<UiPreferences, BackendError> {
        write_json_atomic(&self.file, &p)
            .map_err(|e| BackendError::detail(ErrorCode::UiPrefsWriteFailed, e.to_string()))?;
        *self.prefs.lock().unwrap() = p.clone();
        Ok(p)
    }
    pub async fn initialize(&self, rt: &Runtime) -> Result<(), BackendError> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await
    }
    /// The system proxy / TUN entry always exists exactly once, owned by the app.
    async fn ensure_managed(&self, rt: &Runtime) -> Result<(), BackendError> {
        let m = rt.model();
        let mut p = self.prefs();
        if let Some(existing) = m.listeners.iter().find(|l| l.managed.is_some()) {
            if p.listener_id.as_ref() != Some(&existing.id) || p.exit_id.is_none() {
                p.listener_id = Some(existing.id.clone());
                if p.exit_id.is_none() {
                    p.exit_id = Some(ExitId::new());
                }
                self.persist(p)?;
            }
            return Ok(());
        }
        let port = (DEFAULT_SYSTEM_PORT..=u16::MAX)
            .find(|port| *port != m.settings.controller_port && !m.listeners.iter().any(|l| l.port == *port))
            .ok_or(ErrorCode::NoAvailableSystemProxyPort)?;
        let mut name = SYSTEM_PROXY_NAME.to_string();
        for i in 2.. {
            if !m.listeners.iter().any(|l| l.name == name) {
                break;
            }
            name = format!("{SYSTEM_PROXY_NAME} {i}");
        }
        let mut listener = Listener::new_default(name, port);
        listener.listen = "127.0.0.1".into();
        listener.managed = Some(ManagedListener::default());
        p.listener_id = Some(listener.id.clone());
        // Keep an existing exit that nothing else uses (a user TUN exit); never share one.
        let reusable = p.exit_id.clone().filter(|id| {
            m.exits.iter().any(|e| &e.id == id) && !m.listeners.iter().any(|l| l.exit.as_ref() == Some(id))
        });
        p.exit_id = Some(reusable.unwrap_or_else(ExitId::new));
        // Reserve identifiers durably before creating model objects.
        self.persist(p)?;
        rt.mutate(|m| m.listeners.push(listener)).await.map_err(validation)?;
        Ok(())
    }
    /// Changes the system proxy port; it must not collide with any other listener.
    pub async fn set_system_port(&self, rt: &Runtime, port: u16) -> Result<DesktopState, BackendError> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await?;
        if port == 0 {
            return Err(ErrorCode::InvalidPortRange.into());
        }
        let before = rt.model();
        let old = before
            .listeners
            .iter()
            .find(|l| l.managed.is_some())
            .cloned()
            .ok_or(ErrorCode::SystemProxyEntryMissing)?;
        if old.port == port {
            return Ok(self.state(rt));
        }
        let outcome = rt
            .mutate(|m| {
                if let Some(l) = m.listeners.iter_mut().find(|l| l.managed.is_some()) {
                    l.port = port;
                }
            })
            .await
            .map_err(validation)?;
        if !matches!(outcome, ApplyOutcome::NotRunning { .. }) {
            if let Err(error) = result_ok(&outcome) {
                let _ = rt
                    .mutate(|m| {
                        if let Some(l) = m.listeners.iter_mut().find(|l| l.managed.is_some()) {
                            l.port = old.port;
                        }
                    })
                    .await;
                return Err(error);
            }
        }
        if *self.active.lock().unwrap() == Some(CaptureMode::System) {
            self.proxy.enable(port)?;
        }
        Ok(self.state(rt))
    }
    /// Toggles LAN access on the managed system proxy listener (`127.0.0.1` vs `0.0.0.0`).
    /// Does not touch OS system proxy settings (which always point to `127.0.0.1:<port>`).
    pub async fn set_system_lan(&self, rt: &Runtime, allow: bool) -> Result<DesktopState, BackendError> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await?;
        let target_listen = if allow { "0.0.0.0" } else { "127.0.0.1" };
        let before = rt.model();
        let old_listen = before
            .listeners
            .iter()
            .find(|l| l.managed.is_some())
            .map(|l| l.listen.clone())
            .ok_or(ErrorCode::SystemProxyEntryMissing)?;
        if old_listen == target_listen {
            return Ok(self.state(rt));
        }
        let outcome = rt
            .mutate(|m| {
                if let Some(l) = m.listeners.iter_mut().find(|l| l.managed.is_some()) {
                    l.listen = target_listen.to_string();
                }
            })
            .await
            .map_err(validation)?;
        if !matches!(outcome, ApplyOutcome::NotRunning { .. }) {
            if let Err(error) = result_ok(&outcome) {
                let _ = rt
                    .mutate(|m| {
                        if let Some(l) = m.listeners.iter_mut().find(|l| l.managed.is_some()) {
                            l.listen = old_listen.clone();
                        }
                    })
                    .await;
                return Err(error);
            }
        }
        Ok(self.state(rt))
    }
    /// Rule / global / direct for the system proxy and TUN.
    pub async fn set_system_mode(
        &self,
        rt: &Runtime,
        mode: ProxyMode,
    ) -> Result<DesktopState, BackendError> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await?;
        let before = rt.model();
        let old = before
            .listeners
            .iter()
            .find(|l| l.managed.is_some())
            .and_then(|l| l.managed.as_ref())
            .map(|m| m.mode)
            .ok_or(ErrorCode::SystemProxyEntryMissing)?;
        if old == mode {
            return Ok(self.state(rt));
        }
        let set = |m: &mut Model, mode: ProxyMode| {
            if let Some(managed) = m.listeners.iter_mut().find_map(|l| l.managed.as_mut()) {
                managed.mode = mode;
            }
        };
        let outcome = rt.mutate(|m| set(m, mode)).await.map_err(validation)?;
        if !matches!(outcome, ApplyOutcome::NotRunning { .. }) {
            if let Err(error) = result_ok(&outcome) {
                let _ = rt.mutate(|m| set(m, old)).await;
                return Err(error);
            }
        }
        Ok(self.state(rt))
    }
    pub fn state(&self, rt: &Runtime) -> DesktopState {
        let prefs = self.prefs();
        let requested = *self.active.lock().unwrap();
        use crate::config_gen::TunMode;
        let status = rt.status();
        let running = matches!(status.core, crate::core::process::CoreState::Running);
        let service = rt.core_service_available();
        let tun_ready = status.tun_mode != TunMode::Off && running && rt.tun_adapter_ready();
        let effective = prefs
            .listener_id
            .as_ref()
            .is_some_and(|id| status.effective_listeners.contains(id));
        let valid = running
            && match requested {
                Some(CaptureMode::System) => {
                    let id = prefs.listener_id.as_ref();
                    effective && rt.model()
                        .listeners
                        .iter()
                        .find(|l| Some(&l.id) == id)
                        .is_some_and(|l| self.proxy.owns_port_cached(l.port))
                }
                Some(CaptureMode::Tun) => tun_ready && matches!(status.tun_mode, TunMode::User(_)),
                None => false,
            };
        let resolved_language = i18n::resolve_language(prefs.language);
        let taskbar_supported = taskbar_status_supported();
        let tray_available = self.tray_available.load(Ordering::Relaxed);
        DesktopState {
            platform: current_platform(),
            capabilities: DesktopCapabilities {
                process_routing: cfg!(any(windows, unix)),
                tun: cfg!(any(windows, unix)),
                guard: crate::procroute::platform::supports_guard(),
                taskbar_status: taskbar_supported,
                tray_available,
                app_translocated: is_app_translocated(),
            },
            preferences: prefs,
            resolved_language,
            connection: requested.filter(|_| valid),
            requested,
            error: self.error.lock().unwrap().clone(),
            auto_tun: (tun_ready && status.tun_mode == TunMode::Auto).then(|| AutoTun { apps: status.tun_app_count }),
            tun_block_reason: if !cfg!(any(windows, unix)) {
                Some(ErrorCode::TunUnsupportedOnPlatform.into())
            } else if !service {
                Some(ErrorCode::TunRequiresServiceInstall.into())
            } else if status.tun_mode == TunMode::Off {
                status.tun_route_warning
            } else if !tun_ready {
                #[cfg(target_os = "macos")]
                const TUN_ADAPTER_NAME: &str = "utun1989";
                #[cfg(not(target_os = "macos"))]
                const TUN_ADAPTER_NAME: &str = "RoutaTun";
                Some(BackendError::params(
                    ErrorCode::TunWaitingAdapter,
                    [("adapter", TUN_ADAPTER_NAME)],
                ))
            } else {
                None
            },
            core_service_available: service,
            taskbar_status_supported: taskbar_supported,
        }
    }
    pub fn resolved_language(&self) -> ResolvedLanguage {
        i18n::resolve_language(self.prefs().language)
    }
    pub async fn save_preferences(&self, input: UiPreferences) -> Result<UiPreferences, BackendError> {
        let _guard = self.operation.lock().await;
        let mut p = self.prefs();
        // Management IDs and `language` are excluded: language changes go exclusively through `set_language`.
        p.close_to_tray = self.tray_available.load(Ordering::Relaxed) && input.close_to_tray;
        p.taskbar_status = input.taskbar_status;
        p.menubar_speed = input.menubar_speed;
        p.skip_app_reset_prompt = input.skip_app_reset_prompt;
        if self.active.lock().unwrap().is_none() {
            p.capture_mode = input.capture_mode;
        }
        self.persist(p)
    }
    pub async fn set_language(&self, lang: Language) -> Result<ResolvedLanguage, BackendError> {
        let _guard = self.operation.lock().await;
        let mut p = self.prefs();
        p.language = lang;
        self.persist(p)?;
        Ok(i18n::resolve_language(lang))
    }
    pub fn taskbar_status(&self) -> TaskbarStatusPrefs {
        self.prefs().taskbar_status
    }
    pub fn menubar_speed(&self) -> bool {
        self.prefs().menubar_speed
    }
    /// The capture switched on and the listener it goes through, without the
    /// health checks `state` runs.
    pub fn active_capture(&self) -> Option<(CaptureMode, ListenerId)> {
        let mode = (*self.active.lock().unwrap())?;
        Some((mode, self.prefs().listener_id?))
    }
    pub async fn disable_taskbar_status(&self) -> Result<UiPreferences, BackendError> {
        let _guard = self.operation.lock().await;
        let mut p = self.prefs();
        p.taskbar_status.enabled = false;
        self.persist(p)
    }
    pub async fn select_node(&self, rt: &Runtime, node: NodeRef) -> Result<(), BackendError> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await?;
        let p = self.prefs();
        let before = rt.model();
        if crate::model::resolve::resolve(&before, &node).is_none() {
            return Err(ErrorCode::NodeStaleSelectAgain.into());
        }
        let id = p.listener_id.ok_or(ErrorCode::SelectDefaultListenerFirst)?;
        let exit_id = p.exit_id.ok_or(ErrorCode::DefaultProxyUnconfigured)?;
        let previous_listener = before
            .listeners
            .iter()
            .find(|l| l.id == id)
            .cloned()
            .ok_or(ErrorCode::DefaultListenerDeleted)?;
        let previous_exit = before.exits.iter().find(|e| e.id == exit_id).cloned();
        let outcome = rt
            .mutate(|m| {
                let name = previous_exit.as_ref().map(|e| e.name.clone()).unwrap_or_else(|| {
                    let mut n = "默认代理".to_string();
                    let mut i = 2;
                    while m.exits.iter().any(|e| e.name == n) {
                        n = format!("默认代理 {i}");
                        i += 1;
                    }
                    n
                });
                let exit = Exit {
                    id: exit_id.clone(),
                    name,
                    kind: ExitKind::Node { node: node.clone() },
                    interface: None,

                };
                if let Some(e) = m.exits.iter_mut().find(|e| e.id == exit_id) {
                    *e = exit;
                } else {
                    m.exits.push(exit);
                }
                let l = m.listeners.iter_mut().find(|l| l.id == id).unwrap();
                l.exit = Some(exit_id.clone());
                l.user_enabled = true;
            })
            .await
            .map_err(validation)?;
        // Offline edits can be saved; connect later starts and verifies the core.
        if !matches!(outcome, ApplyOutcome::NotRunning { .. }) {
            if let Err(error) = result_ok(&outcome) {
                let _ = rt
                    .mutate(|m| {
                        if let Some(l) = m.listeners.iter_mut().find(|l| l.id == id) {
                            *l = previous_listener;
                        }
                        m.exits.retain(|e| e.id != exit_id);
                        if let Some(e) = previous_exit {
                            m.exits.push(e);
                        }
                    })
                    .await;
                return Err(error);
            }
        }
        if self.active.lock().unwrap().as_ref() == Some(&CaptureMode::Tun) {
            rt.set_tun_exit(Some(exit_id)).await?;
        }
        Ok(())
    }
    async fn disable_capture_with_auth(
        &self,
        rt: &Runtime,
        _pr: Option<&ProcRouteManager>,
        auth: AuthMode,
    ) -> Result<(), BackendError> {
        self.proxy.release_with_auth(auth)?;
        let active = *self.active.lock().unwrap();
        if active == Some(CaptureMode::Tun) {
            // 清除用户出口；启用中的应用规则继续使用自动 TUN。
            rt.set_tun_exit(None).await?;
        }
        *self.active.lock().unwrap() = None;
        Ok(())
    }
    async fn enable_capture(
        &self,
        rt: &Runtime,
        pr: &ProcRouteManager,
        mode: CaptureMode,
    ) -> Result<(), BackendError> {
        let p = self.prefs();
        let model = rt.model();
        let listener = p.listener_id.as_ref()
            .and_then(|id| model.listeners.iter().find(|l| &l.id == id));
        if mode == CaptureMode::Tun && pr.capabilities().requires_helper_for_tun && (!pr.is_running() || !rt.has_managed_core()) {
            return Err(ErrorCode::TunRequiresRunningService.into());
        }
        if !matches!(rt.status().core, crate::core::process::CoreState::Running) {
            rt.start()
                .await
                .map_err(|e| match e.downcast::<BackendError>() {
                    Ok(be) => be,
                    Err(other) => BackendError::detail(ErrorCode::CoreStartFailed, other.to_string()),
                })?;
        }
        match mode {
            CaptureMode::System => {
                let l = listener.ok_or(ErrorCode::SelectDefaultListenerFirst)?;
                if !l.user_enabled || l.exit.is_none() {
                    return Err(ErrorCode::EnableDefaultListenerFirst.into());
                }
                if !rt.status().effective_listeners.contains(&l.id) {
                    return Err(ErrorCode::DefaultListenerNotEffective.into());
                }
                if l.listener_type != ListenerType::Mixed {
                    return Err(ErrorCode::SystemProxyRequiresMixed.into());
                }
                if !matches!(l.listen.as_str(), "127.0.0.1" | "0.0.0.0" | "localhost") {
                    return Err(ErrorCode::SystemProxyRequiresLocalIpv4.into());
                }
                self.proxy.enable(l.port)?;
            }
            CaptureMode::Tun => {
                // 配置重载后等网卡和守护规则分别确认。
                let exit = listener
                    .and_then(|l| l.exit.as_ref())
                    .or(p.exit_id.as_ref())
                    .ok_or(ErrorCode::TunSelectDefaultExit)?;
                rt.set_tun_exit(Some(exit.clone())).await?;
                for _ in 0..20 {
                    if rt.tun_adapter_ready() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                if !rt.tun_adapter_ready() {
                    let _ = rt.set_tun_exit(None).await;
                    return Err(ErrorCode::TunAdapterNotReady.into());
                }
                if let Err(e) = pr.wait_for_current_rules(rt).await {
                    let _ = rt.set_tun_exit(None).await;
                    return Err(e);
                }
            }
        }
        Ok(())
    }
    pub async fn connect(
        &self,
        rt: &Runtime,
        pr: &Arc<ProcRouteManager>,
        mode: Option<CaptureMode>,
    ) -> Result<DesktopState, BackendError> {
        self.connect_for(rt, pr, mode).await
    }
    async fn connect_for(
        &self,
        rt: &Runtime,
        pr: &Arc<ProcRouteManager>,
        mode: Option<CaptureMode>,
    ) -> Result<DesktopState, BackendError> {
        // 在拿 operation 锁前做 TUN 准入检查：UAC 安装/等待不阻塞监控或退出。
        if mode == Some(CaptureMode::Tun) {
            if !cfg!(any(windows, unix)) {
                return Err(ErrorCode::TunUnsupportedOnPlatform.into());
            }
            rt.check_tun_admission()?;
            if pr.capabilities().requires_helper_for_tun {
                ensure_component(pr).await?;
                rt.start()
                    .await
                    .map_err(|e| match e.downcast::<BackendError>() {
                        Ok(be) => be,
                        Err(other) => {
                            BackendError::detail(ErrorCode::CoreStartFailed, other.to_string())
                        }
                    })?;
                if !wait_until(COMPONENT_WAIT, || rt.has_managed_core()).await {
                    return Err(ErrorCode::TunServiceNotHostingCore.into());
                }
            }
        }
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await?;
        let previous = *self.active.lock().unwrap();
        if mode == previous
            && mode.is_some()
            && self.state(rt).connection == mode
        {
            return Ok(self.state(rt));
        }
        self.disable_capture_with_auth(rt, Some(pr), AuthMode::Interactive).await?;
        if let Some(mode) = mode {
            if let Err(error) = self.enable_capture(rt, pr, mode).await {
                *self.error.lock().unwrap() = Some(error.clone());
                if let Some(old) = previous {
                    if self.enable_capture(rt, pr, old).await.is_ok() {
                        *self.active.lock().unwrap() = Some(old);
                    }
                }
                return Err(error);
            }
            *self.active.lock().unwrap() = Some(mode);
            let mut p = self.prefs();
            p.capture_mode = mode;
            if let Err(e) = self.persist(p) {
                let _ = self.disable_capture_with_auth(rt, Some(pr), AuthMode::NonInteractive).await;
                return Err(e);
            }
        }
        *self.error.lock().unwrap() = None;
        Ok(self.state(rt))
    }
    /// Best-effort synchronous system proxy cleanup (idempotent via lease file).
    /// Safe to invoke early on exit or OS shutdown without waiting for async locks,
    /// and strictly non-interactive so exit/signals never trigger password dialogs.
    pub fn release_system_proxy(&self) {
        if let Err(e) = self.proxy.release_non_interactive() {
            if !SystemProxy::is_auth_interaction_required(&e) {
                eprintln!("release system proxy: {e}");
            }
        } else if let Ok(mut active) = self.active.lock() {
            if *active == Some(CaptureMode::System) {
                *active = None;
            }
        }
    }
    /// Reentrancy-safe panic-hook cleanup (`try_lock` only; never blocks or aborts recursively).
    pub fn release_system_proxy_on_panic(&self) {
        if self.proxy.try_release_on_panic() {
            if let Ok(mut active) = self.active.try_lock() {
                if *active == Some(CaptureMode::System) {
                    *active = None;
                }
            }
        }
    }
    pub async fn shutdown(&self, rt: &Runtime) {
        let _guard = self.operation.lock().await;
        if let Err(e) = self.disable_capture_with_auth(rt, None, AuthMode::NonInteractive).await {
            if !SystemProxy::is_auth_interaction_required(&e) {
                eprintln!("restore capture on exit: {e}");
            }
        }
    }
    pub fn spawn_monitor(self: Arc<Self>, rt: Arc<Runtime>, app: tauri::AppHandle) {
        self.proxy.start_watcher();
        let notify = self.proxy.subscribe_changes();
        tauri::async_runtime::spawn(async move {
            let mut auth_reconcile_suppressed = false;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    _ = notify.notified() => {}
                }
                let _guard = self.operation.lock().await;
                if self.active.lock().unwrap().as_ref() == Some(&CaptureMode::System) {
                    let state = rt.status();
                    if matches!(state.core, crate::core::process::CoreState::Starting) {
                        continue;
                    }
                    let id = self.prefs().listener_id;
                    let model = rt.model();
                    let target = model.listeners.iter().find(|l| {
                        Some(&l.id) == id.as_ref()
                            && l.listener_type == ListenerType::Mixed
                            && matches!(l.listen.as_str(), "127.0.0.1" | "localhost" | "0.0.0.0")
                            && state.effective_listeners.contains(&l.id)
                    });
                    let running = matches!(state.core, crate::core::process::CoreState::Running);
                    // Fast path: when core is running with a valid target listener and `owns_port`
                    // already matches, skip a second `owns()` probe (halves Linux `gsettings` calls).
                    if let Some(l) = target.filter(|_| running) {
                        if self.proxy.owns_port(l.port) {
                            auth_reconcile_suppressed = false;
                            continue;
                        }
                    }
                    let owns = self.proxy.owns();
                    let result = if let Some(l) = target.filter(|_| matches!(owns, Ok(true)) && running) {
                        if auth_reconcile_suppressed {
                            Ok(())
                        } else {
                            match self.proxy.enable_non_interactive(l.port) {
                                Ok(()) => {
                                    auth_reconcile_suppressed = false;
                                    crate::tray::refresh(&app);
                                    Ok(())
                                }
                                Err(e) if SystemProxy::is_auth_interaction_required(&e) => {
                                    auth_reconcile_suppressed = true;
                                    Ok(())
                                }
                                Err(e) => Err(e),
                            }
                        }
                    } else {
                        auth_reconcile_suppressed = false;
                        let external_change = running && target.is_some() && matches!(owns, Ok(false));
                        let rel = self.proxy.release_non_interactive();
                        let auth_suppressed = rel
                            .as_ref()
                            .is_err_and(SystemProxy::is_auth_interaction_required);
                        if rel.is_ok() || external_change || auth_suppressed {
                            *self.active.lock().unwrap() = None;
                            crate::tray::refresh(&app);
                            if external_change {
                                let n = &i18n::native().notifications;
                                crate::notify::show_simple(
                                    &app,
                                    &n.system_proxy_disconnected_title,
                                    &n.system_proxy_disconnected_body,
                                );
                            }
                        }
                        if auth_suppressed && !matches!(self.proxy.owns(), Ok(true)) {
                            Ok(())
                        } else {
                            rel
                        }
                    };
                    if let Err(e) = result {
                        *self.error.lock().unwrap() = Some(e);
                    }
                } else {
                    auth_reconcile_suppressed = false;
                }
            }
        });
    }
}

type Dt<'a> = tauri::State<'a, Arc<Desktop>>;
type Rt<'a> = tauri::State<'a, Arc<Runtime>>;
type Pr<'a> = tauri::State<'a, Arc<ProcRouteManager>>;
#[tauri::command]
#[specta::specta]
pub async fn desktop_state(dt: Dt<'_>, rt: Rt<'_>) -> Result<DesktopState, BackendError> {
    dt.initialize(&rt).await?;
    Ok(dt.state(&rt))
}
#[tauri::command]
#[specta::specta]
pub async fn save_ui_preferences(
    app: tauri::AppHandle,
    dt: Dt<'_>,
    input: UiPreferences,
) -> Result<UiPreferences, BackendError> {
    let saved = dt.save_preferences(input).await?;
    crate::tray::sync_menubar_speed(&app);
    Ok(saved)
}
#[tauri::command]
#[specta::specta]
pub async fn set_language(
    app: tauri::AppHandle,
    dt: Dt<'_>,
    rt: Rt<'_>,
    pr: Pr<'_>,
    lang: Language,
) -> Result<ResolvedLanguage, BackendError> {
    use tauri::Emitter;
    #[cfg(windows)]
    use tauri::Manager;
    let resolved = dt.set_language(lang).await?;
    i18n::set_global(resolved);
    crate::tray::refresh(&app);
    #[cfg(windows)]
    if let Some(tb) = app.try_state::<crate::taskbar_status::TaskbarStatus>() {
        tb.wake();
    }
    pr.runtime_changed();
    let _ = app.emit("ui-preferences-changed", ());
    let _ = app.emit("runtime-status", rt.status());
    let _ = app.emit("procroute-status", pr.status());
    Ok(resolved)
}
#[tauri::command]
#[specta::specta]
pub async fn set_system_proxy_port(
    dt: Dt<'_>,
    rt: Rt<'_>,
    port: u16,
) -> Result<DesktopState, BackendError> {
    dt.set_system_port(&rt, port).await
}
#[tauri::command]
#[specta::specta]
pub async fn set_system_proxy_lan(
    dt: Dt<'_>,
    rt: Rt<'_>,
    allow: bool,
) -> Result<DesktopState, BackendError> {
    dt.set_system_lan(&rt, allow).await
}
#[tauri::command]
#[specta::specta]
pub async fn select_system_node(
    dt: Dt<'_>,
    rt: Rt<'_>,
    node: NodeRef,
) -> Result<DesktopState, BackendError> {
    dt.select_node(&rt, node).await?;
    Ok(dt.state(&rt))
}
#[tauri::command]
#[specta::specta]
pub async fn set_system_proxy_mode(
    dt: Dt<'_>,
    rt: Rt<'_>,
    mode: ProxyMode,
) -> Result<DesktopState, BackendError> {
    dt.set_system_mode(&rt, mode).await
}
#[tauri::command]
#[specta::specta]
pub async fn set_desktop_connection(
    dt: Dt<'_>,
    rt: Rt<'_>,
    pr: Pr<'_>,
    mode: Option<CaptureMode>,
) -> Result<DesktopState, BackendError> {
    dt.connect(&rt, &pr, mode).await
}
#[tauri::command]
#[specta::specta]
pub async fn get_connection_details(
    rt: Rt<'_>,
) -> Result<Vec<crate::runtime::ConnectionInfo>, BackendError> {
    rt.connection_details().await
}
#[tauri::command]
#[specta::specta]
pub async fn close_connection(rt: Rt<'_>, id: String) -> Result<(), BackendError> {
    rt.close_connection(&id).await
}
#[tauri::command]
#[specta::specta]
pub async fn close_all_connections(rt: Rt<'_>) -> Result<(), BackendError> {
    rt.close_all_connections().await
}
#[tauri::command]
#[specta::specta]
pub async fn read_core_log(rt: Rt<'_>) -> Result<crate::runtime::CoreLogSnapshot, BackendError> {
    let text = match rt.managed_log_tail().await {
        Some(result) => result?,
        None => read_log_tail(&rt.core_workdir().join("mihomo.log"), 64 * 1024)
            .map_err(|e| BackendError::detail(ErrorCode::ReadCoreLogFailed, e))?,
    };
    Ok(rt.core_log_snapshot(text))
}

fn read_log_tail(path: &std::path::Path, max_bytes: u64) -> Result<String, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e.to_string()),
    };
    let length = f.metadata().map_err(|e| e.to_string())?.len();
    let start = length.saturating_sub(max_bytes);
    // Include the preceding byte to tell a line boundary from a partial record.
    let offset = start.saturating_sub(1);
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    f.take(length - offset).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    let first = if start > 0 {
        bytes.iter().position(|b| *b == b'\n').map_or(bytes.len(), |i| i + 1)
    } else { 0 };
    Ok(String::from_utf8_lossy(&bytes[first..]).into_owned())
}
/// Asks the process routing component to pick up the current rules and waits
/// up to 5 s for it to confirm them. Returns whether it confirmed; if not,
/// applies `revert` to the process routing and returns `Ok(false)`.
async fn confirm_or_revert(
    rt: &Runtime,
    pr: &ProcRouteManager,
    revert: impl FnOnce(&mut ProcessRouting),
) -> Result<bool, BackendError> {
    pr.runtime_changed();
    for _ in 0..50 {
        if pr.current_rules_confirmed(rt) {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    rt.mutate_process_routing(revert).await.map_err(validation)?;
    Ok(false)
}

/// Why the rule dialog's save failed: field errors for the form, or a structured error.
#[derive(Serialize, Debug, PartialEq, specta::Type)]
#[serde(untagged)]
pub enum RuleSaveError {
    Validation(Vec<ValidationError>),
    Operation(BackendError),
}

/// `Err` with the user-facing error when a reload happened and did not
/// fully succeed.
fn reload_ok(outcome: &Option<ApplyOutcome>) -> Result<(), BackendError> {
    match outcome {
        Some(o) => result_ok(o).map_err(|e| BackendError::cause(ErrorCode::CoreReloadFailed, e)),
        None => Ok(()),
    }
}

impl Desktop {
    /// Points rule `id` at `node`. While the rule is
    /// enabled, waits for the component to confirm; otherwise restores the
    /// previous node.
    pub async fn change_process_node(
        &self,
        rt: &Runtime,
        pr: &ProcRouteManager,
        id: ProcessRuleId,
        node: NodeRef,
    ) -> Result<(), BackendError> {
        let _guard = self.operation.lock().await;
        let model = rt.model();
        let old = model
            .process_routing
            .rules
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or(ErrorCode::RuleNotFound)?;
        if resolve(&model, &node).is_none() {
            return Err(ErrorCode::NodeStaleSelectAgain.into());
        }
        let outcome = rt
            .mutate_process_routing(|pr| {
                if let Some(r) = pr.rules.iter_mut().find(|r| r.id == id) {
                    r.target = Some(crate::model::RuleTarget::Node(node.clone()));
                }
            })
            .await
            .map_err(validation)?;
        let revert = |pr: &mut ProcessRouting| {
            if let Some(r) = pr.rules.iter_mut().find(|r| r.id == id && r.node() == Some(&node)) {
                r.target = old.target.clone();
            }
        };
        if let Err(e) = reload_ok(&outcome) {
            let _ = rt.mutate_process_routing(revert).await;
            return Err(e);
        }
        if !(old.user_enabled && pr.is_running()) {
            return Ok(());
        }
        let confirmed = confirm_or_revert(rt, pr, revert).await?;
        if confirmed {
            Ok(())
        } else {
            Err(ErrorCode::NodeSwitchUnconfirmedReverted.into())
        }
    }

    /// Saves (creates or edits) `rule` from the rule dialog. While the rule
    /// is (or was) enabled, waits for the component
    /// to confirm; a failed reload or a missing confirmation restores the
    /// previous rule (or removes a new one).
    pub async fn save_process_rule_confirmed(
        &self,
        rt: &Runtime,
        pr: &ProcRouteManager,
        mut rule: ProcessRule,
    ) -> Result<Option<ApplyOutcome>, RuleSaveError> {
        let _guard = self.operation.lock().await;
        if !pr.capabilities().supports_guard || matches!(rule.target, Some(RuleTarget::Direct)) {
            rule.on_fault = routa_procsvc_proto::FaultPolicy::Direct;
        }
        let model = rt.model();
        let id = rule.id.clone();
        let old = model.process_routing.rules.iter().find(|r| r.id == id).cloned();
        let enabled = rule.user_enabled || old.as_ref().is_some_and(|o| o.user_enabled);
        let outcome = crate::commands::ops::save_process_rule(rt, rule)
            .await
            .map_err(RuleSaveError::Validation)?;
        let saved = rt.model().process_routing.rules.iter().find(|r| r.id == id).cloned();
        let revert = |pr: &mut ProcessRouting| {
            let Some(pos) = pr.rules.iter().position(|r| Some(r) == saved.as_ref()) else { return };
            match &old {
                Some(o) => pr.rules[pos] = o.clone(),
                None => {
                    pr.rules.remove(pos);
                }
            }
        };
        if let Err(e) = reload_ok(&outcome) {
            let _ = rt.mutate_process_routing(revert).await;
            return Err(RuleSaveError::Operation(e));
        }
        if !(enabled && pr.is_running()) {
            return Ok(outcome);
        }
        if confirm_or_revert(rt, pr, revert).await.map_err(RuleSaveError::Operation)? {
            Ok(outcome)
        } else {
            Err(RuleSaveError::Operation(
                ErrorCode::RuleSaveUnconfirmedReverted.into(),
            ))
        }
    }

    /// Enables or disables rule `id`. While the component runs, waits for
    /// the component to confirm; otherwise restores the previous state.
    pub async fn set_process_rule_enabled(
        &self,
        rt: &Runtime,
        pr: &ProcRouteManager,
        id: ProcessRuleId,
        enabled: bool,
    ) -> Result<(), BackendError> {
        let _guard = self.operation.lock().await;
        let model = rt.model();
        let old = model
            .process_routing
            .rules
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.user_enabled)
            .ok_or(ErrorCode::RuleNotFound)?;
        let outcome = rt
            .mutate_process_routing(|pr| {
                if let Some(r) = pr.rules.iter_mut().find(|r| r.id == id) {
                    r.user_enabled = enabled;
                }
            })
            .await
            .map_err(validation)?;
        let revert = |pr: &mut ProcessRouting| {
            if let Some(r) = pr.rules.iter_mut().find(|r| r.id == id && r.user_enabled == enabled) {
                r.user_enabled = old;
            }
        };
        if let Err(e) = reload_ok(&outcome) {
            let _ = rt.mutate_process_routing(revert).await;
            return Err(e);
        }
        if !pr.is_running() {
            return Ok(());
        }
        let confirmed = confirm_or_revert(rt, pr, revert).await?;
        if confirmed {
            Ok(())
        } else if enabled {
            Err(ErrorCode::RuleEnableUnconfirmedReverted.into())
        } else {
            Err(ErrorCode::RuleDisableUnconfirmedReverted.into())
        }
    }
}

/// How long the AI apps page waits for the core / the component to come up.
const CORE_WAIT: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(10) };
const COMPONENT_WAIT: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(10) };
/// Same bound as `confirm_or_revert`.
const CONFIRM_WAIT: Duration = Duration::from_secs(5);

/// Polls `ready` every 100 ms until it holds or `timeout` passes.
async fn wait_until(timeout: Duration, ready: impl Fn() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if ready() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Undoes a whole-routing change, unless something else changed it since.
pub(crate) fn revert_to(before: ProcessRouting, after: ProcessRouting) -> impl FnOnce(&mut ProcessRouting) {
    move |pr| {
        if *pr == after {
            *pr = before;
        }
    }
}

/// At startup, an enabled app needs the core even without auto connect.
pub(crate) fn apps_need_core(model: &Model) -> bool {
    model.process_routing.rules.iter().any(|r| r.app_id.is_some() && r.user_enabled)
}

async fn ensure_core(rt: &Runtime) -> Result<(), BackendError> {
    if matches!(rt.status().core, CoreState::Stopped | CoreState::Crashed { .. }) {
        rt.restart_core().await;
    }
    if wait_until(CORE_WAIT, || matches!(rt.status().core, CoreState::Running)).await {
        Ok(())
    } else {
        Err(ErrorCode::CoreStartFailed.into())
    }
}

async fn ensure_component(pr: &Arc<ProcRouteManager>) -> Result<(), BackendError> {
    match pr.status().component {
        ComponentState::Running => return Ok(()),
        ComponentState::NotInstalled | ComponentState::NeedsUpdate => pr.install().await?,
        ComponentState::Stopped => pr.retry().await?,
        ComponentState::OwnedByOtherUser => {
            return Err(ErrorCode::ComponentOwnedByOtherUser.into())
        }
        ComponentState::Error { message } => {
            return Err(BackendError::cause(ErrorCode::ComponentError, message))
        }
    }
    if wait_until(COMPONENT_WAIT, || pr.is_running()).await {
        Ok(())
    } else {
        Err(ErrorCode::ComponentStartFailed.into())
    }
}

/// Commits `f` to the process routing; a failed reload or (while the
/// component runs) a missing confirmation restores the whole routing.
pub(crate) async fn apply_confirmed(
    rt: &Runtime,
    pr: &ProcRouteManager,
    f: impl FnOnce(&mut ProcessRouting),
    unconfirmed_code: ErrorCode,
) -> Result<(), BackendError> {
    let before = rt.model().process_routing.clone();
    let outcome = rt.mutate_process_routing(f).await.map_err(validation)?;
    let revert = revert_to(before, rt.model().process_routing.clone());
    if let Err(e) = reload_ok(&outcome) {
        let _ = rt.mutate_process_routing(revert).await;
        return Err(e);
    }
    if pr.is_running() && !confirm_or_revert(rt, pr, revert).await? {
        return Err(unconfirmed_code.into());
    }
    Ok(())
}

impl Desktop {
    /// Makes sure the core runs and the component is Running, then applies
    /// `rules::enable` and waits for the service to confirm; on failure the
    /// whole process routing is restored.
    pub async fn enable_app(
        &self,
        rt: &Runtime,
        pr: &Arc<ProcRouteManager>,
        app: &CatalogApp,
        target: RuleTarget,
        interface: Option<InterfaceGuid>,
        reset_on_change: bool,
    ) -> Result<(), BackendError> {
        let node_ok = || match &target {
            RuleTarget::Direct => true,
            RuleTarget::Node(node) => resolve(&rt.model(), node).is_some(),
        };
        // Checked first so a stale node fails before any UAC prompt or wait.
        if !node_ok() {
            return Err(ErrorCode::NodeStaleSelectAgain.into());
        }
        rt.check_tun_admission()?;
        // Outside the lock: a UAC prompt and the waits must not block the
        // proxy monitor or exit. Both are idempotent and touch no Desktop state.
        ensure_core(rt).await?;
        ensure_component(pr).await?;
        let _guard = self.operation.lock().await;
        if !node_ok() {
            return Err(ErrorCode::NodeStaleSelectAgain.into());
        }
        apply_confirmed(
            rt,
            pr,
            |p| {
                let new_rule = app_rules::app_rule(p, &app.id).is_none();
                app_rules::enable(p, app, target);
                if new_rule {
                    if let Some(rule) = p.rules.iter_mut().find(|r| r.app_id.as_ref() == Some(&app.id)) {
                        rule.interface = interface;
                        rule.reset_on_change = reset_on_change;
                    }
                }
            },
            ErrorCode::AppRoutingUnconfirmedReverted,
        )
        .await
    }

    /// `rules::disable`, then waits for the service to confirm; on failure restores.
    pub async fn disable_app(
        &self,
        rt: &Runtime,
        pr: &ProcRouteManager,
        app_id: &str,
    ) -> Result<(), BackendError> {
        let _guard = self.operation.lock().await;
        if app_rules::app_rule(&rt.model().process_routing, app_id).is_none() {
            return Ok(());
        }
        apply_confirmed(
            rt,
            pr,
            |p| app_rules::disable(p, app_id),
            ErrorCode::AppDisableUnconfirmedReverted,
        )
        .await
    }

    /// Before "启动": ensure the core and component are running.
    /// The app's rule must already be enabled.
    pub async fn prepare_app(
        &self,
        rt: &Runtime,
        pr: &Arc<ProcRouteManager>,
        app_id: &str,
    ) -> Result<(), BackendError> {
        let app_enabled = || {
            let routing = rt.model().process_routing;
            app_rules::app_rule(&routing, app_id).is_some_and(|r| r.user_enabled)
        };
        if !app_enabled() {
            return Err(ErrorCode::AppSelectNodeFirst.into());
        }
        // Outside the lock, as in `enable_app`.
        ensure_core(rt).await?;
        ensure_component(pr).await?;
        let _guard = self.operation.lock().await;
        if !app_enabled() {
            return Err(ErrorCode::AppSelectNodeFirst.into());
        }
        // A core or component that just came up: the service may still hold
        // fallback targets. Returns at once when already confirmed.
        pr.runtime_changed();
        if !wait_until(CONFIRM_WAIT, || pr.current_rules_confirmed(rt)).await {
            return Err(ErrorCode::RuleUnconfirmedRetry.into());
        }
        let model = rt.model();
        let rule = app_rules::app_rule(&model.process_routing, app_id).ok_or(ErrorCode::AppRuleRemoved)?;
        if !rt.applied_app_rules().get(&rule.id).is_some_and(|applied| applied.matches(rule) && applied.target != "REJECT") {
            return Err(ErrorCode::AppExitUnavailable.into());
        }
        Ok(())
    }
}

#[tauri::command]
#[specta::specta]
pub async fn change_process_node(
    dt: Dt<'_>,
    rt: Rt<'_>,
    pr: Pr<'_>,
    id: ProcessRuleId,
    node: NodeRef,
) -> Result<(), BackendError> {
    dt.change_process_node(&rt, &pr, id, node).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_process_rule_confirmed(
    dt: Dt<'_>,
    rt: Rt<'_>,
    pr: Pr<'_>,
    rule: ProcessRule,
) -> Result<Option<ApplyOutcome>, RuleSaveError> {
    dt.save_process_rule_confirmed(&rt, &pr, rule).await
}

#[tauri::command]
#[specta::specta]
pub async fn set_process_rule_enabled(
    dt: Dt<'_>,
    rt: Rt<'_>,
    pr: Pr<'_>,
    id: ProcessRuleId,
    enabled: bool,
) -> Result<(), BackendError> {
    dt.set_process_rule_enabled(&rt, &pr, id, enabled).await
}

#[tauri::command]
#[specta::specta]
pub async fn enable_app(
    apps: tauri::State<'_, Arc<ManagedApps>>,
    dt: Dt<'_>,
    rt: Rt<'_>,
    pr: Pr<'_>,
    app_id: String,
    target: RuleTarget,
) -> Result<(), BackendError> {
    let app = crate::apps::commands::find_effective_app(&apps, &app_id)?;
    dt.enable_app(&rt, &pr, &app.catalog, target, app.interface, app.reset_on_change).await
}

#[tauri::command]
#[specta::specta]
pub async fn disable_app(
    dt: Dt<'_>,
    rt: Rt<'_>,
    pr: Pr<'_>,
    app_id: String,
) -> Result<(), BackendError> {
    dt.disable_app(&rt, &pr, &app_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn log_tail_starts_at_a_complete_record_and_preserves_utf8() {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("mihomo.log");
        let last = "time=\"2026-10-30T20:00:00+08:00\" level=info msg=\"启动成功\"\n";
        std::fs::write(&path, format!("很长的旧错误详情\n{last}")).unwrap();
        assert_eq!(read_log_tail(&path, last.len() as u64).unwrap(), last);
        assert_eq!(read_log_tail(&path, last.len() as u64 + 5).unwrap(), last);
        assert_eq!(read_log_tail(&path, 3).unwrap(), "");
        assert_eq!(read_log_tail(&path, 0).unwrap(), "");
    }
    #[test]
    fn log_tail_keeps_short_files_and_handles_missing_files() {
        let td = tempfile::tempdir().unwrap();
        let path = td.path().join("mihomo.log");
        assert_eq!(read_log_tail(&path, 65536).unwrap(), "");
        std::fs::write(&path, "启动成功\n").unwrap();
        assert_eq!(read_log_tail(&path, 65536).unwrap(), "启动成功\n");
    }
    #[test]
    fn old_preferences_file_defaults_taskbar_status_to_on_and_rotate() {
        let p: UiPreferences = serde_json::from_str(r#"{"close_to_tray":true}"#).unwrap();
        assert!(p.taskbar_status.enabled);
        assert_eq!(p.taskbar_status.mode, TaskbarStatusMode::Rotate);
        assert_eq!(p.taskbar_status.traffic, TaskbarTraffic::Values);
        let p: UiPreferences = serde_json::from_str(r#"{"taskbar_status":{"enabled":false}}"#).unwrap();
        assert_eq!(p.taskbar_status.traffic, TaskbarTraffic::Values);
    }
    #[tokio::test]
    async fn taskbar_status_preferences_survive_a_restart() {
        let td = tempfile::tempdir().unwrap();
        let dt = Desktop::open(td.path().into()).unwrap();
        assert!(dt.taskbar_status().enabled);
        let mut p = dt.prefs();
        p.taskbar_status.mode = TaskbarStatusMode::Fixed(ListenerId("l1".into()));
        dt.save_preferences(p).await.unwrap();
        dt.disable_taskbar_status().await.unwrap();
        let dt = Desktop::open(td.path().into()).unwrap();
        assert!(!dt.taskbar_status().enabled);
        assert_eq!(dt.taskbar_status().mode, TaskbarStatusMode::Fixed(ListenerId("l1".into())));
    }
    fn catalog_app(id: &str, procs: &[&str]) -> CatalogApp {
        CatalogApp {
            id: id.into(),
            name: id.to_uppercase(),
            icon: String::new(),
            download_url: String::new(),
            on_fault: FaultPolicy::Block,
            install: vec![],
            processes: procs.iter().map(|s| s.to_string()).collect(),
            macos: None,
            linux: None,
        }
    }
    fn manual_node() -> NodeRef {
        NodeRef::Manual { manual_id: ManualNodeId("n".into()) }
    }
    #[test]
    fn enable_reverts_whole_routing_on_failure() {
        let before = ProcessRouting {
            rules: vec![ProcessRule {
                id: ProcessRuleId("manual".into()),
                processes: vec![ProcessEntry::name("ChatGPT.exe"), ProcessEntry::name("notepad.exe")],
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut after = before.clone();
        crate::apps::rules::enable(&mut after, &catalog_app("chatgpt", &["ChatGPT.exe"]), RuleTarget::Node(manual_node()));
        let mut pr = after.clone();
        revert_to(before.clone(), after.clone())(&mut pr);
        assert_eq!(pr, before);
        assert!(crate::apps::rules::app_rule(&pr, "chatgpt").is_none());
        assert_eq!(pr.rules[0].processes.len(), 2);
        // Changed elsewhere since: left alone.
        let mut elsewhere = after.clone();
        elsewhere.exit_prompt = !elsewhere.exit_prompt;
        let expected = elsewhere.clone();
        revert_to(before, after)(&mut elsewhere);
        assert_eq!(elsewhere, expected);
    }
    fn noop_procroute() -> Arc<ProcRouteManager> {
        Arc::new(ProcRouteManager::new(Arc::new(crate::procroute::platform::noop::NoopBackend)))
    }
    #[tokio::test]
    async fn enable_rejects_a_missing_node_and_leaves_routing_unchanged() {
        let td = tempfile::tempdir().unwrap();
        let rt = crate::commands::tests::runtime(&td);
        let dt = Desktop::open(td.path().into()).unwrap();
        let pr = noop_procroute();
        let before = rt.model().process_routing;
        let err = dt
            .enable_app(&rt, &pr, &catalog_app("chatgpt", &["ChatGPT.exe"]), RuleTarget::Node(manual_node()), None, true)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NodeStaleSelectAgain);
        assert_eq!(rt.model().process_routing, before);
    }
    #[tokio::test]
    async fn enable_fails_without_core_and_leaves_routing_unchanged() {
        let td = tempfile::tempdir().unwrap();
        let rt = crate::commands::tests::runtime(&td);
        let dt = Desktop::open(td.path().into()).unwrap();
        let pr = noop_procroute();
        rt.mutate(|m| {
            m.manual_nodes.push(ManualNode {
                id: ManualNodeId("n".into()),
                name: "n".into(),
                groups: vec![],
                kind: ManualNodeKind::Proxy { raw: serde_json::json!({"type": "ss", "name": "n"}) },
            })
        })
        .await
        .unwrap();
        let before = rt.model().process_routing;
        let err = dt
            .enable_app(&rt, &pr, &catalog_app("chatgpt", &["ChatGPT.exe"]), RuleTarget::Node(manual_node()), None, true)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::CoreStartFailed);
        assert_eq!(rt.model().process_routing, before);
    }
    #[tokio::test]
    async fn prepare_requires_an_enabled_app_rule() {
        let td = tempfile::tempdir().unwrap();
        let rt = crate::commands::tests::runtime(&td);
        let dt = Desktop::open(td.path().into()).unwrap();
        let pr = noop_procroute();
        assert_eq!(
            dt.prepare_app(&rt, &pr, "chatgpt").await.unwrap_err().code,
            ErrorCode::AppSelectNodeFirst
        );
        // A disabled app rule (no node needed while it is off).
        rt.mutate_process_routing(|pr| {
            pr.rules.push(ProcessRule {
                app_id: Some("chatgpt".into()),
                processes: vec![ProcessEntry::name("ChatGPT.exe")],
                user_enabled: false,
                ..Default::default()
            });
        })
        .await
        .unwrap();
        assert!(crate::apps::rules::app_rule(&rt.model().process_routing, "chatgpt").is_some());
        assert_eq!(
            dt.prepare_app(&rt, &pr, "chatgpt").await.unwrap_err().code,
            ErrorCode::AppSelectNodeFirst
        );
    }
    #[test]
    fn startup_core_needed_only_for_enabled_app_rules() {
        let rule = |managed: bool, enabled: bool| ProcessRule {
            app_id: managed.then(|| "chatgpt".to_string()),
            user_enabled: enabled,
            processes: vec![ProcessEntry::name("ChatGPT.exe")],
            ..Default::default()
        };
        let model = |r: ProcessRule| {
            let mut m = Model::default();
            m.process_routing.rules = vec![r];
            m
        };
        assert!(apps_need_core(&model(rule(true, true))));
        assert!(!apps_need_core(&model(rule(true, false))));
        assert!(!apps_need_core(&model(rule(false, true))));
        assert!(!apps_need_core(&Model::default()));
    }
    #[tokio::test]
    async fn app_reset_prompt_preference_is_saved() {
        let td = tempfile::tempdir().unwrap();
        let dt = Desktop::open(td.path().into()).unwrap();
        let p = UiPreferences { skip_app_reset_prompt: true, ..dt.prefs() };
        dt.save_preferences(p).await.unwrap();
        let dt = Desktop::open(td.path().into()).unwrap();
        assert!(dt.prefs().skip_app_reset_prompt);
    }
    #[test]
    fn opens_legacy_capture_preferences() {
        let td = tempfile::tempdir().unwrap();
        std::fs::write(td.path().join("ui-preferences.json"),
            r#"{"mode":"Simple","capture_mode":"Apps","listener_id":"existing","close_to_tray":true,"legacy_rule_ids":["old"]}"#).unwrap();
        let dt = Desktop::open(td.path().into()).unwrap();
        assert_eq!(dt.prefs().capture_mode, CaptureMode::System);
        assert_eq!(dt.prefs().listener_id, Some(ListenerId("existing".into())));
        assert!(dt.prefs().close_to_tray);
        let raw: serde_json::Value = read_json(&dt.file).unwrap().unwrap();
        assert!(raw.get("legacy_rule_ids").is_none());
        assert_eq!(raw["mode"], "Simple");
    }
    #[tokio::test]
    async fn managed_entry_is_created_once_and_follows_port_and_mode() {
        let td = tempfile::tempdir().unwrap();
        let rt = crate::commands::tests::runtime(&td);
        let dt = Desktop::open(td.path().into()).unwrap();
        rt.mutate(|m| m.listeners.push(Listener::new_default("用户代理".into(), 7881)))
            .await
            .unwrap();
        dt.initialize(&rt).await.unwrap();
        dt.initialize(&rt).await.unwrap();
        let model = rt.model();
        let managed: Vec<_> = model.listeners.iter().filter(|l| l.managed.is_some()).collect();
        assert_eq!(managed.len(), 1);
        assert_eq!(managed[0].name, SYSTEM_PROXY_NAME);
        assert_eq!(managed[0].port, 7882, "the first free port after the user's listener");
        assert_eq!(dt.prefs().listener_id, Some(managed[0].id.clone()));

        let state = dt.set_system_port(&rt, 7895).await.unwrap();
        assert_eq!(state.preferences.listener_id, Some(managed[0].id.clone()));
        assert_eq!(rt.model().listeners.iter().find(|l| l.managed.is_some()).unwrap().port, 7895);
        let err = dt.set_system_port(&rt, 7881).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationFailed);
        assert!(
            matches!(
                err.validation.as_slice(),
                [ValidationError::PortConflict {
                    port: 7881,
                    with: crate::model::validate::PortConflictTarget::Listener(name),
                }] if name == "用户代理"
            ),
            "{err:?}"
        );
        assert_eq!(rt.model().listeners.iter().find(|l| l.managed.is_some()).unwrap().port, 7895);

        dt.set_system_mode(&rt, ProxyMode::Direct).await.unwrap();
        let mode = |rt: &Runtime| rt.model().listeners.iter().find_map(|l| l.managed.as_ref()).unwrap().mode;
        assert_eq!(mode(&rt), ProxyMode::Direct);
        dt.set_system_mode(&rt, ProxyMode::Global).await.unwrap();
        assert_eq!(mode(&rt), ProxyMode::Global);
    }
    #[tokio::test]
    async fn managed_entry_cannot_be_deleted_or_redefined_by_callers() {
        let td = tempfile::tempdir().unwrap();
        let rt = crate::commands::tests::runtime(&td);
        let dt = Desktop::open(td.path().into()).unwrap();
        dt.initialize(&rt).await.unwrap();
        let managed = rt.model().listeners.iter().find(|l| l.managed.is_some()).cloned().unwrap();
        crate::commands::ops::delete_listener(&rt, managed.id.clone()).await.unwrap();
        assert!(rt.model().listeners.iter().any(|l| l.id == managed.id));
        let mut edited = managed.clone();
        edited.name = "改名".into();
        edited.port = 9999;
        edited.managed = None;
        edited.routing = Some(ListenerRouting { rules: vec![], unmatched: RuleAction::Reject });
        crate::commands::ops::save_listener(&rt, edited).await.unwrap();
        let after = rt.model().listeners.iter().find(|l| l.id == managed.id).cloned().unwrap();
        assert_eq!(after.name, managed.name);
        assert_eq!(after.port, managed.port);
        assert!(after.managed.is_some());
        assert_eq!(after.routing.unwrap().unmatched, RuleAction::Reject);
        let mut fake = Listener::new_default("伪造".into(), 9001);
        fake.managed = Some(ManagedListener::default());
        crate::commands::ops::save_listener(&rt, fake).await.unwrap();
        assert_eq!(rt.model().listeners.iter().filter(|l| l.managed.is_some()).count(), 1);
    }
    #[tokio::test]
    async fn set_system_lan_toggles_managed_listen_address() {
        let td = tempfile::tempdir().unwrap();
        let rt = crate::commands::tests::runtime(&td);
        let dt = Desktop::open(td.path().into()).unwrap();
        dt.initialize(&rt).await.unwrap();
        let listen = |rt: &Runtime| {
            rt.model()
                .listeners
                .iter()
                .find(|l| l.managed.is_some())
                .unwrap()
                .listen
                .clone()
        };
        assert_eq!(listen(&rt), "127.0.0.1");
        dt.set_system_lan(&rt, true).await.unwrap();
        assert_eq!(listen(&rt), "0.0.0.0");
        dt.set_system_lan(&rt, false).await.unwrap();
        assert_eq!(listen(&rt), "127.0.0.1");
    }
    #[test]
    fn macos_translocated_paths_are_detected() {
        assert!(is_macos_translocated_path(Path::new("/Volumes/Routa/routa.app/Contents/MacOS/routa")));
        assert!(is_macos_translocated_path(Path::new(
            "/private/var/folders/xx/T/AppTranslocation/ABCD/d/routa.app/Contents/MacOS/routa"
        )));
        assert!(!is_macos_translocated_path(Path::new("/Applications/routa.app/Contents/MacOS/routa")));
    }
    #[tokio::test]
    async fn unavailable_tray_blocks_close_to_tray_and_save_preferences() {
        let td = tempfile::tempdir().unwrap();
        let dt = Desktop::open(td.path().into()).unwrap();
        dt.set_tray_available(false);
        assert!(!dt.close_to_tray());

        let saved = dt
            .save_preferences(UiPreferences {
                close_to_tray: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!saved.close_to_tray);
        assert!(!dt.close_to_tray());

        // Persisted file also records `close_to_tray = false`.
        let reopened = Desktop::open(td.path().into()).unwrap();
        assert!(!reopened.close_to_tray());
    }
}
