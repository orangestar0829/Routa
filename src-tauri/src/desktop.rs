//! Persisted presentation preferences and the single explicitly managed proxy.
use crate::{
    apps::{rules as app_rules, CatalogApp, ManagedApps},
    core::{apply::ApplyOutcome, process::CoreState},
    model::*,
    procroute::{ComponentState, ProcRouteManager},
    runtime::Runtime,
    store::{read_json, write_json_atomic},
    system_proxy::SystemProxy,
};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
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
    pub auto_connect: bool,
    pub close_to_tray: bool,
    pub taskbar_status: TaskbarStatusPrefs,
    /// The apps page no longer asks before resetting an app's connections.
    #[serde(default, alias = "skip_ai_reset_prompt")]
    pub skip_app_reset_prompt: bool,
}
#[derive(Clone, Debug, Serialize, specta::Type)]
pub struct AutoTun {
    pub apps: usize,
}

#[derive(Clone, Debug, Serialize, specta::Type)]
pub struct DesktopState {
    pub preferences: UiPreferences,
    pub connection: Option<CaptureMode>,
    pub requested: Option<CaptureMode>,
    pub error: Option<String>,
    pub auto_tun: Option<AutoTun>,
    pub tun_block_reason: Option<String>,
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
    error: Mutex<Option<String>>,
    pub(crate) operation: tokio::sync::Mutex<()>,
    proxy: SystemProxy,
}
pub(crate) fn result_ok(outcome: &ApplyOutcome) -> Result<(), String> {
    match outcome {
        ApplyOutcome::Reloaded {
            failed_listeners,
            uncut,
            ..
        } if failed_listeners.is_empty() && *uncut == 0 => Ok(()),
        ApplyOutcome::Reloaded { failed_listeners, .. } => Err(format!(
            "配置尚未完全生效，请检查监听端口或现有连接：{}",
            failed_listeners
                .iter()
                .map(|l| format!("{} ({})", l.name, l.port))
                .collect::<Vec<_>>()
                .join("、")
        )),
        ApplyOutcome::StopUnconfirmed { error }
        | ApplyOutcome::FailedKeptPrevious { error }
        | ApplyOutcome::FailedClosed { error, .. }
        | ApplyOutcome::FailedCoreStopped { error }
        | ApplyOutcome::NotRunning { error } => Err(format!("配置未能生效：{error}")),
    }
}
pub(crate) fn validation(e: Vec<ValidationError>) -> String {
    e.into_iter()
        .map(|e| match e {
            ValidationError::DuplicateName { name, .. } => format!("名称「{name}」已存在"),
            ValidationError::PortConflict { port, with } => format!("端口 {port} 已被「{with}」占用"),
            ValidationError::InvalidName { reason, .. }
            | ValidationError::InvalidProxy { reason, .. }
            | ValidationError::InvalidExePath { reason, .. } => reason,
            ValidationError::IntervalOutOfRange { .. } => "更新间隔不在允许范围内".into(),
            ValidationError::DanglingRef { .. } => "引用的监听器、出口或节点已不存在，请重新选择".into(),
            ValidationError::InterfaceMismatch { exit, node } => {
                format!("出口「{exit}」与节点「{node}」使用的网卡不一致")
            }
            ValidationError::RuleInterfaceMismatch { rule, node } => {
                format!("规则「{rule}」的网卡需要与 Tailscale 节点「{node}」一致")
            }
            ValidationError::TunUnavailable { message } => message,
            ValidationError::CoreRejected { message } => format!("内核未接受配置：{message}"),
            ValidationError::DuplicateProcessRule { exe_path } => format!("{exe_path} 已有分流规则"),
            ValidationError::EmptyProcessRule { rule } => format!("规则「{rule}」至少要有一个进程"),
            ValidationError::AppProcess { exe_path, app } => format!("{exe_path} 已由应用「{app}」管理，请在应用页操作"),
        })
        .collect::<Vec<_>>()
        .join("；")
}
impl Desktop {
    pub fn close_to_tray(&self) -> bool {
        self.prefs().close_to_tray
    }
    pub fn open(dir: PathBuf) -> Result<Self, String> {
        let file = dir.join("ui-preferences.json");
        let raw = read_json::<serde_json::Value>(&file).map_err(|e| format!("读取界面设置失败：{e}"))?;
        let loaded = if let Some(mut raw) = raw {
            let cleaned = raw.as_object_mut().and_then(|p| p.remove("legacy_rule_ids")).is_some();
            let prefs = UiPreferences::deserialize(&raw).map_err(|e| format!("读取界面设置失败：{e}"))?;
            if cleaned {
                write_json_atomic(&file, &raw).map_err(|e| format!("保存界面设置失败：{e}"))?;
            }
            Some(prefs)
        } else {
            None
        };
        let prefs = loaded.unwrap_or_else(|| UiPreferences {
            close_to_tray: true,
            ..Default::default()
        });
        let proxy = SystemProxy::new(dir.join("system-proxy-lease.json"));
        // Recover a previous interrupted run, but never clobber a newer proxy owner.
        proxy.release()?;
        Ok(Self {
            file,
            prefs: Mutex::new(prefs),
            active: Mutex::new(None),
            error: Mutex::new(None),
            operation: tokio::sync::Mutex::new(()),
            proxy,
        })
    }
    fn prefs(&self) -> UiPreferences {
        self.prefs.lock().unwrap().clone()
    }
    fn persist(&self, p: UiPreferences) -> Result<UiPreferences, String> {
        write_json_atomic(&self.file, &p).map_err(|e| format!("保存界面设置失败：{e}"))?;
        *self.prefs.lock().unwrap() = p.clone();
        Ok(p)
    }
    pub async fn initialize(&self, rt: &Runtime) -> Result<(), String> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await
    }
    /// The system proxy / TUN entry always exists exactly once, owned by the app.
    async fn ensure_managed(&self, rt: &Runtime) -> Result<(), String> {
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
            .ok_or("没有可用的系统代理端口")?;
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
    pub async fn set_system_port(&self, rt: &Runtime, port: u16) -> Result<DesktopState, String> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await?;
        if port == 0 {
            return Err("端口需在 1–65535 之间".into());
        }
        let before = rt.model();
        let old = before.listeners.iter().find(|l| l.managed.is_some()).cloned().ok_or("系统代理入口不存在")?;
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
    /// Rule / global / direct for the system proxy and TUN.
    pub async fn set_system_mode(&self, rt: &Runtime, mode: ProxyMode) -> Result<DesktopState, String> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await?;
        let before = rt.model();
        let old = before
            .listeners
            .iter()
            .find(|l| l.managed.is_some())
            .and_then(|l| l.managed.as_ref())
            .map(|m| m.mode)
            .ok_or("系统代理入口不存在")?;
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
                        .is_some_and(|l| self.proxy.owns_port(l.port))
                }
                Some(CaptureMode::Tun) => tun_ready && matches!(status.tun_mode, TunMode::User(_)),
                None => false,
            };
        DesktopState {
            preferences: prefs,
            connection: requested.filter(|_| valid),
            requested,
            error: self.error.lock().unwrap().clone(),
            auto_tun: (tun_ready && status.tun_mode == TunMode::Auto).then(|| AutoTun { apps: status.tun_app_count }),
            tun_block_reason: if !cfg!(windows) {
                Some("当前平台暂不支持 TUN 接管".into())
            } else if !service {
                Some("开启 TUN 需要安装并启动分流服务".into())
            } else if status.tun_mode == TunMode::Off {
                status.tun_route_warning
            } else if !tun_ready {
                Some("等待 RoutaTun 网卡就绪".into())
            } else {
                None
            },
            core_service_available: service,
            taskbar_status_supported: taskbar_status_supported(),
        }
    }
    pub async fn save_preferences(&self, input: UiPreferences) -> Result<UiPreferences, String> {
        let _guard = self.operation.lock().await;
        let mut p = self.prefs();
        // Management IDs are backend-owned, not mutable presentation settings.
        p.auto_connect = input.auto_connect;
        p.close_to_tray = input.close_to_tray;
        p.taskbar_status = input.taskbar_status;
        p.skip_app_reset_prompt = input.skip_app_reset_prompt;
        if self.active.lock().unwrap().is_none() {
            p.capture_mode = input.capture_mode;
        }
        self.persist(p)
    }
    pub fn taskbar_status(&self) -> TaskbarStatusPrefs {
        self.prefs().taskbar_status
    }
    /// The capture switched on and the listener it goes through, without the
    /// health checks `state` runs.
    pub fn active_capture(&self) -> Option<(CaptureMode, ListenerId)> {
        let mode = (*self.active.lock().unwrap())?;
        Some((mode, self.prefs().listener_id?))
    }
    pub async fn disable_taskbar_status(&self) -> Result<UiPreferences, String> {
        let _guard = self.operation.lock().await;
        let mut p = self.prefs();
        p.taskbar_status.enabled = false;
        self.persist(p)
    }
    pub async fn select_node(&self, rt: &Runtime, node: NodeRef) -> Result<(), String> {
        let _guard = self.operation.lock().await;
        self.ensure_managed(rt).await?;
        let p = self.prefs();
        let before = rt.model();
        if crate::model::resolve::resolve(&before, &node).is_none() {
            return Err("节点已失效，请重新选择".into());
        }
        let id = p.listener_id.ok_or("请先选择默认监听器")?;
        let exit_id = p.exit_id.ok_or("默认代理未配置，请重新绑定监听器")?;
        let previous_listener = before
            .listeners
            .iter()
            .find(|l| l.id == id)
            .cloned()
            .ok_or("默认监听器已删除，请重新选择")?;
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
    async fn disable_capture(&self, rt: &Runtime, _pr: Option<&ProcRouteManager>) -> Result<(), String> {
        self.proxy.release()?;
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
    ) -> Result<(), String> {
        let p = self.prefs();
        let model = rt.model();
        let listener = p.listener_id.as_ref()
            .and_then(|id| model.listeners.iter().find(|l| &l.id == id));
        if mode == CaptureMode::Tun && pr.capabilities().requires_helper_for_tun && (!pr.is_running() || !rt.has_managed_core()) {
            return Err("开启 TUN 需要服务组件处于运行状态，请先安装或启动组件".into());
        }
        if !matches!(rt.status().core, crate::core::process::CoreState::Running) {
            rt.start().await.map_err(|e| e.to_string())?;
        }
        match mode {
            CaptureMode::System => {
                let l = listener.ok_or("请先选择默认监听器")?;
                if !l.user_enabled || l.exit.is_none() {
                    return Err("请先选择节点并启用默认监听器".into());
                }
                if !rt.status().effective_listeners.contains(&l.id) {
                    return Err("默认监听器未能生效，请检查端口或节点".into());
                }
                if l.listener_type != ListenerType::Mixed {
                    return Err("系统代理需要混合监听器，请在代理页更改类型或绑定混合监听器".into());
                }
                if !matches!(l.listen.as_str(), "127.0.0.1" | "0.0.0.0" | "localhost") {
                    return Err("系统代理需要监听本机 IPv4 地址".into());
                }
                self.proxy.enable(l.port)?;
            }
            CaptureMode::Tun => {
                // 配置重载后等网卡和守护规则分别确认。
                let exit = listener.and_then(|l| l.exit.as_ref()).or(p.exit_id.as_ref())
                    .ok_or("请先选择可用的 TUN 默认出口")?;
                rt.set_tun_exit(Some(exit.clone())).await?;
                for _ in 0..20 {
                    if rt.tun_adapter_ready() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                if !rt.tun_adapter_ready() {
                    let _ = rt.set_tun_exit(None).await;
                    return Err("TUN 网卡未就绪，请检查分流服务和内核日志".into());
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
    ) -> Result<DesktopState, String> {
        self.connect_for(rt, pr, mode).await
    }
    async fn connect_for(
        &self,
        rt: &Runtime,
        pr: &Arc<ProcRouteManager>,
        mode: Option<CaptureMode>,
    ) -> Result<DesktopState, String> {
        // 在拿 operation 锁前做 TUN 准入检查：UAC 安装/等待不阻塞监控或退出。
        if mode == Some(CaptureMode::Tun) {
            if !cfg!(windows) {
                return Err("当前平台暂不支持 TUN 接管".into());
            }
            rt.check_tun_admission()?;
            if pr.capabilities().requires_helper_for_tun {
                ensure_component(pr).await?;
                rt.start().await.map_err(|e| e.to_string())?;
                if !wait_until(COMPONENT_WAIT, || rt.has_managed_core()).await {
                    return Err("分流服务尚未托管内核，请检查组件状态后重试".into());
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
        self.disable_capture(rt, Some(pr)).await?;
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
                let _ = self.disable_capture(rt, Some(pr)).await;
                return Err(e);
            }
        }
        *self.error.lock().unwrap() = None;
        Ok(self.state(rt))
    }
    pub async fn shutdown(&self, rt: &Runtime) {
        let _guard = self.operation.lock().await;
        if let Err(e) = self.disable_capture(rt, None).await {
            eprintln!("restore capture on exit: {e}");
        }
    }
    pub fn spawn_monitor(self: Arc<Self>, rt: Arc<Runtime>) {
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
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
                    let owns = self.proxy.owns().unwrap_or(false);
                    let result = if let Some(l) =
                        target.filter(|_| owns && matches!(state.core, crate::core::process::CoreState::Running))
                    {
                        if self.proxy.owns_port(l.port) {
                            Ok(())
                        } else {
                            self.proxy.enable(l.port)
                        }
                    } else {
                        let result = self.proxy.release();
                        if result.is_ok() {
                            *self.active.lock().unwrap() = None;
                        }
                        result
                    };
                    if let Err(e) = result {
                        *self.error.lock().unwrap() = Some(e);
                    }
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
pub async fn desktop_state(dt: Dt<'_>, rt: Rt<'_>) -> Result<DesktopState, String> {
    dt.initialize(&rt).await?;
    Ok(dt.state(&rt))
}
#[tauri::command]
#[specta::specta]
pub async fn save_ui_preferences(dt: Dt<'_>, input: UiPreferences) -> Result<UiPreferences, String> {
    dt.save_preferences(input).await
}
#[tauri::command]
#[specta::specta]
pub async fn set_system_proxy_port(dt: Dt<'_>, rt: Rt<'_>, port: u16) -> Result<DesktopState, String> {
    dt.set_system_port(&rt, port).await
}
#[tauri::command]
#[specta::specta]
pub async fn select_system_node(dt: Dt<'_>, rt: Rt<'_>, node: NodeRef) -> Result<DesktopState, String> {
    dt.select_node(&rt, node).await?;
    Ok(dt.state(&rt))
}
#[tauri::command]
#[specta::specta]
pub async fn set_system_proxy_mode(dt: Dt<'_>, rt: Rt<'_>, mode: ProxyMode) -> Result<DesktopState, String> {
    dt.set_system_mode(&rt, mode).await
}
#[tauri::command]
#[specta::specta]
pub async fn set_desktop_connection(
    dt: Dt<'_>,
    rt: Rt<'_>,
    pr: Pr<'_>,
    mode: Option<CaptureMode>,
) -> Result<DesktopState, String> {
    dt.connect(&rt, &pr, mode).await
}
#[tauri::command]
#[specta::specta]
pub async fn get_connection_details(rt: Rt<'_>) -> Result<Vec<crate::runtime::ConnectionInfo>, String> {
    rt.connection_details().await
}
#[tauri::command]
#[specta::specta]
pub async fn close_connection(rt: Rt<'_>, id: String) -> Result<(), String> {
    rt.close_connection(&id).await
}
#[tauri::command]
#[specta::specta]
pub async fn close_all_connections(rt: Rt<'_>) -> Result<(), String> {
    rt.close_all_connections().await
}
#[tauri::command]
#[specta::specta]
pub async fn read_core_log(rt: Rt<'_>) -> Result<crate::runtime::CoreLogSnapshot, String> {
    let text = match rt.managed_log_tail().await {
        Some(result) => result?,
        None => read_log_tail(&rt.core_workdir().join("mihomo.log"), 64 * 1024)?,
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
) -> Result<bool, String> {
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

/// Why the rule dialog's save failed: field errors for the form, or a message.
#[derive(Serialize, Debug, PartialEq, specta::Type)]
#[serde(untagged)]
pub enum RuleSaveError {
    Validation(Vec<ValidationError>),
    Operation(String),
}

/// `Err` with the user-facing message when a reload happened and did not
/// fully succeed.
fn reload_ok(outcome: &Option<ApplyOutcome>) -> Result<(), String> {
    match outcome {
        Some(o) => result_ok(o).map_err(|e| format!("内核重载失败：{e}")),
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
    ) -> Result<(), String> {
        let _guard = self.operation.lock().await;
        let model = rt.model();
        let old = model
            .process_routing
            .rules
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or("规则已不存在")?;
        if resolve(&model, &node).is_none() {
            return Err("节点已失效，请重新选择".into());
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
            Err("节点切换未能确认生效，已恢复原节点，请检查组件状态后重试".into())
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
        rule: ProcessRule,
    ) -> Result<Option<ApplyOutcome>, RuleSaveError> {
        let _guard = self.operation.lock().await;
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
                "规则保存未能确认生效，已恢复原状态，请检查组件状态后重试".into(),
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
    ) -> Result<(), String> {
        let _guard = self.operation.lock().await;
        let model = rt.model();
        let old = model
            .process_routing
            .rules
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.user_enabled)
            .ok_or("规则已不存在")?;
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
        } else {
            let what = if enabled { "启用" } else { "停用" };
            Err(format!("规则{what}未能确认生效，已恢复原状态，请检查组件状态后重试"))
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

async fn ensure_core(rt: &Runtime) -> Result<(), String> {
    if matches!(rt.status().core, CoreState::Stopped | CoreState::Crashed { .. }) {
        rt.restart_core().await;
    }
    if wait_until(CORE_WAIT, || matches!(rt.status().core, CoreState::Running)).await {
        Ok(())
    } else {
        Err("内核未能启动，请查看日志".into())
    }
}

async fn ensure_component(pr: &Arc<ProcRouteManager>) -> Result<(), String> {
    match pr.status().component {
        ComponentState::Running => return Ok(()),
        ComponentState::NotInstalled | ComponentState::NeedsUpdate => pr.install().await?,
        ComponentState::Stopped => pr.retry().await?,
        ComponentState::OwnedByOtherUser => {
            return Err("服务组件被其他 Windows 用户占用，请在该用户下卸载后重试".into())
        }
        ComponentState::Error { message } => return Err(format!("服务组件出错：{message}")),
    }
    if wait_until(COMPONENT_WAIT, || pr.is_running()).await {
        Ok(())
    } else {
        Err("服务组件未能启动，请在进程分流页查看组件状态".into())
    }
}

/// Commits `f` to the process routing; a failed reload or (while the
/// component runs) a missing confirmation restores the whole routing.
pub(crate) async fn apply_confirmed(
    rt: &Runtime,
    pr: &ProcRouteManager,
    f: impl FnOnce(&mut ProcessRouting),
    failed: &str,
) -> Result<(), String> {
    let before = rt.model().process_routing.clone();
    let outcome = rt.mutate_process_routing(f).await.map_err(validation)?;
    let revert = revert_to(before, rt.model().process_routing.clone());
    if let Err(e) = reload_ok(&outcome) {
        let _ = rt.mutate_process_routing(revert).await;
        return Err(e);
    }
    if pr.is_running() && !confirm_or_revert(rt, pr, revert).await? {
        return Err(format!("{failed}未能确认生效，已恢复原状态，请检查组件状态后重试"));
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
    ) -> Result<(), String> {
        let node_ok = || match &target {
            RuleTarget::Direct => true,
            RuleTarget::Node(node) => resolve(&rt.model(), node).is_some(),
        };
        // Checked first so a stale node fails before any UAC prompt or wait.
        if !node_ok() {
            return Err("节点已失效，请重新选择".into());
        }
        rt.check_tun_admission()?;
        // Outside the lock: a UAC prompt and the waits must not block the
        // proxy monitor or exit. Both are idempotent and touch no Desktop state.
        ensure_core(rt).await?;
        ensure_component(pr).await?;
        let _guard = self.operation.lock().await;
        if !node_ok() {
            return Err("节点已失效，请重新选择".into());
        }
        apply_confirmed(rt, pr, |p| {
            let new_rule = app_rules::app_rule(p, &app.id).is_none();
            app_rules::enable(p, app, target);
            if new_rule {
                if let Some(rule) = p.rules.iter_mut().find(|r| r.app_id.as_ref() == Some(&app.id)) {
                    rule.interface = interface;
                    rule.reset_on_change = reset_on_change;
                }
            }
        }, "应用分流").await
    }

    /// `rules::disable`, then waits for the service to confirm; on failure restores.
    pub async fn disable_app(&self, rt: &Runtime, pr: &ProcRouteManager, app_id: &str) -> Result<(), String> {
        let _guard = self.operation.lock().await;
        if app_rules::app_rule(&rt.model().process_routing, app_id).is_none() {
            return Ok(());
        }
        apply_confirmed(rt, pr, |p| app_rules::disable(p, app_id), "应用停用").await
    }

    /// Before "启动": ensure the core and component are running.
    /// The app's rule must already be enabled.
    pub async fn prepare_app(
        &self,
        rt: &Runtime,
        pr: &Arc<ProcRouteManager>,
        app_id: &str,
    ) -> Result<(), String> {
        let app_enabled = || {
            let routing = rt.model().process_routing;
            app_rules::app_rule(&routing, app_id).is_some_and(|r| r.user_enabled)
        };
        if !app_enabled() {
            return Err("请先选择节点".into());
        }
        // Outside the lock, as in `enable_app`.
        ensure_core(rt).await?;
        ensure_component(pr).await?;
        let _guard = self.operation.lock().await;
        if !app_enabled() {
            return Err("请先选择节点".into());
        }
        // A core or component that just came up: the service may still hold
        // fallback targets. Returns at once when already confirmed.
        pr.runtime_changed();
        if !wait_until(CONFIRM_WAIT, || pr.current_rules_confirmed(rt)).await {
            return Err("规则未确认生效，请检查组件状态后重试".into());
        }
        let model = rt.model();
        let rule = app_rules::app_rule(&model.process_routing, app_id).ok_or("应用规则已移除")?;
        if !rt.applied_app_rules().get(&rule.id).is_some_and(|applied| applied.matches(rule) && applied.target != "REJECT") {
            return Err("应用出口不可用，请检查所选节点和出站网卡".into());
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
) -> Result<(), String> {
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
) -> Result<(), String> {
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
) -> Result<(), String> {
    let app = crate::apps::commands::find_effective_app(&apps, &app_id)?;
    dt.enable_app(&rt, &pr, &app.catalog, target, app.interface, app.reset_on_change).await
}

#[tauri::command]
#[specta::specta]
pub async fn disable_app(dt: Dt<'_>, rt: Rt<'_>, pr: Pr<'_>, app_id: String) -> Result<(), String> {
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
            test_url: String::new(),
            on_fault: FaultPolicy::Block,
            install: vec![],
            processes: procs.iter().map(|s| s.to_string()).collect(),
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
        assert_eq!(err, "节点已失效，请重新选择");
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
        assert_eq!(err, "内核未能启动，请查看日志");
        assert_eq!(rt.model().process_routing, before);
    }
    #[tokio::test]
    async fn prepare_requires_an_enabled_app_rule() {
        let td = tempfile::tempdir().unwrap();
        let rt = crate::commands::tests::runtime(&td);
        let dt = Desktop::open(td.path().into()).unwrap();
        let pr = noop_procroute();
        assert_eq!(dt.prepare_app(&rt, &pr, "chatgpt").await.unwrap_err(), "请先选择节点");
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
        assert_eq!(dt.prepare_app(&rt, &pr, "chatgpt").await.unwrap_err(), "请先选择节点");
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
        assert!(err.contains("用户代理"), "{err}");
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
}
