//! System tray: status / open window / capture mode / default exit switcher / exit,
//! plus an icon whose color follows the active global capture mode (TUN / system proxy / off).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};

use crate::core::apply::ApplyOutcome;
use crate::core::process::CoreState;
use crate::desktop::{CaptureMode, Desktop, DesktopState};
use crate::model::health::{ExitStatus, ListenerStatus};
use crate::model::resolve::{self, Resolved};
use crate::model::{ExitId, ExitKind, FaultPolicy, GroupStrategy, Listener, ListenerId, Model, NodeRef, ProcessRule};
use crate::procroute::{ComponentState, ProcRouteManager, ProcRouteStatus};
use crate::runtime::{Runtime, RuntimeStatus};
use crate::stats::delay::DelayResult;

const TRAY_ID: &str = "main";
/// Maximum number of candidate nodes shown in the tray submenu.
const MAX_TRAY_NODES: usize = 30;
/// Upper bound on waiting for the service to confirm the disable before exiting.
const DISABLE_CONFIRM_WAIT: Duration = Duration::from_secs(3);
/// Re-checks procroute & desktop capture state, which raise no runtime event.
const POLL: Duration = Duration::from_secs(2);

// 32 px: Windows scales the tray image down at 100% / 150% DPI and shows it
// as is at 200%; macOS uses it at 16 pt @2x. Sources: designs/routa-icon-final/png/tray-*-32.png.
const ICON_OFF: &[u8] = include_bytes!("../icons/tray/tray-off.png");
const ICON_SYSTEM: &[u8] = include_bytes!("../icons/tray/tray-system.png");
const ICON_TUN: &[u8] = include_bytes!("../icons/tray/tray-tun.png");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayIconState {
    /// Capture is off, or not yet effective (starting / stopped / failed).
    Off,
    /// Global system proxy capture is active.
    System,
    /// Global TUN capture is active.
    Tun,
}

/// Maps the desktop capture state to the tray icon color:
/// - `Tun` (green): global TUN capture is active.
/// - `System` (brand blue): system proxy capture is active.
/// - `Off` (grey-blue): capture is off or not effective (per-app auto-TUN is ignored).
pub fn tray_icon_state(desktop: Option<&DesktopState>) -> TrayIconState {
    match desktop.and_then(|d| d.connection) {
        Some(CaptureMode::Tun) => TrayIconState::Tun,
        Some(CaptureMode::System) => TrayIconState::System,
        None => TrayIconState::Off,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayState {
    /// Before the first start finishes.
    Idle,
    Connected,
    /// The core runs but something configured is not in effect.
    Warning,
    Disconnected,
}

/// Three-state mapping (plus `Idle` for the initial start):
/// - Disconnected: the core is stopped, crashed or recovering from a crash, or
///   mihomo holds no config (last apply closed everything / stopped the core).
/// - Warning: the core runs, but the last apply was rejected (previous config
///   kept), a listener port is taken, an exit is broken (missing node, NIC
///   unavailable), an active listener is not in mihomo's config, a Tailscale
///   exit node failed, or process routing reports apply errors / failed rules.
/// - Connected: the core runs and none of the above.
pub fn tray_state(s: &RuntimeStatus, pr: &ProcRouteStatus) -> TrayState {
    match s.core {
        CoreState::Running => {}
        CoreState::Starting if !s.core_recovering => return TrayState::Idle,
        _ => return TrayState::Disconnected,
    }
    match &s.last_apply {
        Some(ApplyOutcome::FailedClosed { .. } | ApplyOutcome::FailedCoreStopped { .. } | ApplyOutcome::NotRunning { .. }) => {
            return TrayState::Disconnected
        }
        Some(ApplyOutcome::StopUnconfirmed { .. } | ApplyOutcome::FailedKeptPrevious { .. }) => return TrayState::Warning,
        _ => {}
    }
    let exit_broken = s.health.exits.values().any(|h| h.status != ExitStatus::Ok);
    let listener_broken = s.health.listeners.iter().any(|(id, st)| match st {
        ListenerStatus::Active => !s.effective_listeners.contains(id),
        ListenerStatus::DisabledByUser => false,
        ListenerStatus::NoExit | ListenerStatus::ExitBroken { .. } => true,
    });
    let procroute_broken = !pr.apply_errors.is_empty() || pr.actions.values().any(|r| r.action == "Failed");
    if exit_broken
        || listener_broken
        || procroute_broken
        || !s.failed_listeners.is_empty()
        || !s.tailscale_exit_errors.is_empty()
    {
        TrayState::Warning
    } else {
        TrayState::Connected
    }
}

fn icon_for(state: TrayIconState) -> tauri::Result<Image<'static>> {
    Image::from_bytes(match state {
        TrayIconState::Off => ICON_OFF,
        TrayIconState::System => ICON_SYSTEM,
        TrayIconState::Tun => ICON_TUN,
    })
}

/// Icon currently shown, so unchanged polls do not touch the tray.
static SHOWN: Mutex<Option<TrayIconState>> = Mutex::new(None);

/// Recomputes the tray icon and menu from the runtime / procroute / desktop state; no-op when nothing changed or the tray is not built yet.
pub fn refresh(app: &AppHandle) {
    refresh_menu(app);
    refresh_icon(app);
}

fn current_icon_state(app: &AppHandle) -> TrayIconState {
    let desktop = app
        .try_state::<Arc<Runtime>>()
        .zip(app.try_state::<Arc<Desktop>>())
        .map(|(rt, dt)| dt.state(&rt));
    tray_icon_state(desktop.as_ref())
}

fn refresh_icon(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    let state = current_icon_state(app);
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if *shown == Some(state) {
        return;
    }
    match icon_for(state).and_then(|icon| tray.set_icon(Some(icon))) {
        Ok(()) => *shown = Some(state),
        Err(e) => eprintln!("set tray icon failed: {e}"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayNodeItem {
    pub node: NodeRef,
    pub label: String,
    pub proxy_name: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitSwitchTarget {
    /// Update an `ExitKind::Node` exit directly (or via `Desktop::select_node`).
    NodeExit(ExitId),
    /// Select a member of a `GroupStrategy::Select` exit.
    SelectGroup(ExitId),
    /// Default listener exists without an exit yet: create/update via `Desktop::select_node`.
    DesktopDefault,
}

/// Complete snapshot of the native tray menu, compared for equality so unchanged
/// refreshes do not rebuild the OS menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenuView {
    pub status_label: String,
    pub capture_mode: Option<CaptureMode>,
    pub default_port: Option<u16>,
    pub can_system: bool,
    pub can_tun: bool,
    pub switch_target: Option<ExitSwitchTarget>,
    pub nodes: Vec<TrayNodeItem>,
    pub testable_proxies: Vec<String>,
    pub can_test_delay: bool,
}

fn node_display_name(model: &Model, r: &NodeRef) -> String {
    match r {
        NodeRef::Subscription { name, .. } => name.clone(),
        NodeRef::Manual { manual_id } => model
            .manual_nodes
            .iter()
            .find(|n| &n.id == manual_id)
            .map(|n| n.name.clone())
            .unwrap_or_else(|| "未知节点".into()),
    }
}

fn proxy_name_of(model: &Model, r: &NodeRef) -> Option<String> {
    match resolve::resolve(model, r)? {
        Resolved::Copyable { base_name, .. } => Some(base_name),
        Resolved::Tailscale { node, .. } | Resolved::Chain { node, .. } => Some(resolve::manual_proxy_name(node)),
    }
}

fn all_model_nodes(model: &Model) -> Vec<NodeRef> {
    let mut out = Vec::new();
    for s in &model.subscriptions {
        for n in &s.nodes {
            out.push(NodeRef::Subscription {
                subscription_id: s.id.clone(),
                name: n.name.clone(),
            });
        }
    }
    for n in &model.manual_nodes {
        out.push(NodeRef::Manual { manual_id: n.id.clone() });
    }
    out
}

fn cap_nodes(mut candidates: Vec<NodeRef>, selected: Option<&NodeRef>, max: usize) -> Vec<NodeRef> {
    if candidates.len() <= max {
        return candidates;
    }
    let selected_pos = selected.and_then(|sel| candidates.iter().position(|n| n == sel));
    if let Some(pos) = selected_pos {
        if pos >= max {
            let chosen = candidates.remove(pos);
            candidates.truncate(max.saturating_sub(1));
            candidates.insert(0, chosen);
            return candidates;
        }
    }
    candidates.truncate(max);
    candidates
}

fn format_delay_suffix(delay: Option<&DelayResult>) -> String {
    match delay {
        Some(DelayResult { ms: Some(ms), .. }) => format!("  ({ms}ms)"),
        Some(DelayResult { ms: None, error: Some(_), .. }) => "  (超时)".into(),
        _ => String::new(),
    }
}

fn resolve_default_listener<'a>(model: &'a Model, desktop: Option<&DesktopState>) -> Option<&'a Listener> {
    let preferred: Option<&ListenerId> = desktop.and_then(|d| d.preferences.listener_id.as_ref());
    if let Some(id) = preferred {
        if let Some(found) = model.listeners.iter().find(|l| &l.id == id) {
            return Some(found);
        }
    }
    model.listeners.first()
}

pub fn build_menu_view(
    model: &Model,
    status: &RuntimeStatus,
    pr: &ProcRouteStatus,
    desktop: Option<&DesktopState>,
) -> TrayMenuView {
    let state = tray_state(status, pr);
    let listener = resolve_default_listener(model, desktop);
    let exit = listener
        .and_then(|l| l.exit.as_ref())
        .and_then(|eid| model.exits.iter().find(|e| &e.id == eid));

    let (active_label, selected_ref, switch_target, candidate_refs, extra_testable): (
        String,
        Option<NodeRef>,
        Option<ExitSwitchTarget>,
        Vec<NodeRef>,
        Vec<NodeRef>,
    ) = match exit {
        Some(e) => match &e.kind {
            ExitKind::Node { node } => (
                node_display_name(model, node),
                Some(node.clone()),
                Some(ExitSwitchTarget::NodeExit(e.id.clone())),
                all_model_nodes(model),
                vec![],
            ),
            ExitKind::Group { strategy: GroupStrategy::Select, members, selected } => {
                let expanded = resolve::expand(model, members).nodes;
                let label = selected
                    .as_ref()
                    .map(|r| node_display_name(model, r))
                    .unwrap_or_else(|| "尚未选择节点".into());
                (
                    label,
                    selected.clone(),
                    Some(ExitSwitchTarget::SelectGroup(e.id.clone())),
                    expanded,
                    vec![],
                )
            }
            ExitKind::Group { strategy, members, .. } => {
                let expanded = resolve::expand(model, members).nodes;
                let label = match strategy {
                    GroupStrategy::LoadBalance => "按连接均衡分配".into(),
                    _ => "由内核自动优选".into(),
                };
                (label, None, None, vec![], expanded)
            }
            ExitKind::Direct => ("直连".into(), None, None, vec![], vec![]),
        },
        None => {
            let can_desktop_default = desktop
                .is_some_and(|d| d.preferences.listener_id.is_some() && d.preferences.exit_id.is_some());
            let (target, candidates) = if can_desktop_default {
                (Some(ExitSwitchTarget::DesktopDefault), all_model_nodes(model))
            } else {
                (None, vec![])
            };
            ("未选择出口".into(), None, target, candidates, vec![])
        }
    };

    let active_proxy_key = selected_ref
        .as_ref()
        .and_then(|r| proxy_name_of(model, r))
        .or_else(|| exit.map(|e| e.name.clone()));
    let active_delay = active_proxy_key
        .as_deref()
        .and_then(|k| status.delays.get(k))
        .or_else(|| exit.and_then(|e| status.delays.get(&e.name)));
    let active_delay_inline = match active_delay {
        Some(DelayResult { ms: Some(ms), .. }) => format!(" {ms}ms"),
        _ => String::new(),
    };

    let status_label = match state {
        TrayState::Disconnected => "核心已停 · 已断开".into(),
        TrayState::Idle => "启动中 · 准备本地代理".into(),
        TrayState::Warning => format!("存在告警 · {active_label}{active_delay_inline}"),
        TrayState::Connected => format!("运行中 · {active_label}{active_delay_inline}"),
    };

    let capped = cap_nodes(candidate_refs, selected_ref.as_ref(), MAX_TRAY_NODES);
    let mut nodes = Vec::with_capacity(capped.len());
    let mut testable_proxies = Vec::new();
    for r in capped {
        let Some(proxy_name) = proxy_name_of(model, &r) else { continue };
        let delay = status.delays.get(&proxy_name);
        let label = format!("{}{}", node_display_name(model, &r), format_delay_suffix(delay));
        let selected = selected_ref.as_ref() == Some(&r);
        testable_proxies.push(proxy_name.clone());
        nodes.push(TrayNodeItem { node: r, label, proxy_name, selected });
    }
    if testable_proxies.is_empty() {
        for r in extra_testable.into_iter().take(MAX_TRAY_NODES) {
            if let Some(proxy_name) = proxy_name_of(model, &r) {
                testable_proxies.push(proxy_name);
            }
        }
    }

    let capture_mode = desktop.and_then(|d| d.requested);
    let has_listener = listener.is_some();
    let core_running = matches!(status.core, CoreState::Running);

    TrayMenuView {
        status_label,
        capture_mode,
        default_port: listener.map(|l| l.port),
        can_system: has_listener,
        can_tun: cfg!(windows) && (exit.is_some() || desktop.and_then(|d| d.preferences.exit_id.as_ref()).is_some_and(|id| model.exits.iter().any(|e| &e.id == id))),
        switch_target,
        nodes,
        can_test_delay: core_running && !testable_proxies.is_empty(),
        testable_proxies,
    }
}

/// Display name, same as the frontend's `ruleLabel`: the name, else the
/// programs (by file name) as "a.exe" / "a.exe 等 N 个".
pub fn rule_label(r: &ProcessRule) -> String {
    let name = r.name.trim();
    if !name.is_empty() {
        return name.to_string();
    }
    let mut programs: Vec<&str> = vec![];
    for p in &r.processes {
        let file = p.value.rsplit(['\\', '/']).next().filter(|f| !f.is_empty()).unwrap_or(&p.value);
        if !programs.iter().any(|x| x.to_lowercase() == file.to_lowercase()) {
            programs.push(file);
        }
    }
    match programs.as_slice() {
        [] => "未命名规则".into(),
        [one] => (*one).into(),
        [first, ..] => format!("{first} 等 {} 个", programs.len()),
    }
}

fn blocking_rules(m: &Model) -> impl Iterator<Item = &ProcessRule> {
    m.process_routing.rules.iter().filter(move |r| r.user_enabled && r.on_fault == FaultPolicy::Block)
}

/// Names of the enabled rules that cut their programs off while Routa is not running.
pub fn blocking_rule_names(m: &Model) -> Vec<String> {
    blocking_rules(m).map(rule_label).collect()
}

/// Quitting would leave some programs offline and the user still wants to be asked.
pub fn exit_needs_confirm(m: &Model) -> bool {
    m.process_routing.exit_prompt && blocking_rules(m).next().is_some()
}

/// What "停用所有规则并退出" does after the disable was saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisableExit {
    /// Nothing is blocking any more (or no service is installed): exit.
    ExitNow,
    /// The service has not confirmed the new rules yet (it may still be
    /// starting: the client starts a stopped service by itself).
    Wait,
    /// Programs may still be blocked: do not exit. The reason, for the user.
    Fail(String),
}

/// Decides from the component state, whether the service confirmed the
/// current (disabled) rules, and whether the wait ran out.
pub fn disable_exit_decision(component: &ComponentState, confirmed: bool, timed_out: bool) -> DisableExit {
    match component {
        ComponentState::NotInstalled => DisableExit::ExitNow,
        // Stopped is also the state before the first connection and during a
        // maintenance pause, and a really stopped service leaves its WFP blocks
        // in place: only the service's confirmation makes exiting safe.
        ComponentState::Running | ComponentState::Stopped if confirmed => DisableExit::ExitNow,
        ComponentState::Running | ComponentState::Stopped if !timed_out => DisableExit::Wait,
        ComponentState::Running => DisableExit::Fail("分流服务没有确认新的规则".into()),
        ComponentState::Stopped => DisableExit::Fail(
            "分流服务没有运行，之前的阻断规则可能还在生效。可以在「设置 → 进程分流 → 清理残留阻断规则」中清理".into(),
        ),
        ComponentState::NeedsUpdate => DisableExit::Fail("分流服务需要更新".into()),
        ComponentState::OwnedByOtherUser => DisableExit::Fail("分流服务属于其他 Windows 用户".into()),
        ComponentState::Error { message } => DisableExit::Fail(message.clone()),
    }
}

fn not_disabled(reason: &str) -> String {
    format!("进程分流还没有停用成功，暂不退出：{reason}")
}

/// Temporarily withdraws process routing rules on the service (without disabling
/// `user_enabled` in saved config) and exits once no program can stay blocked:
/// right away without a service (NotInstalled), otherwise after the service
/// confirmed the empty desired rules (at most `DISABLE_CONFIRM_WAIT`). Any other
/// outcome restores normal rule sync, returns the reason, and does not exit.
pub async fn disable_routing_and_quit(
    app: &AppHandle,
    rt: &Runtime,
    pr: &ProcRouteManager,
    dont_ask_again: bool,
) -> Result<(), String> {
    pr.set_exit_unblock(true);
    let deadline = tokio::time::Instant::now() + DISABLE_CONFIRM_WAIT;
    loop {
        let timed_out = tokio::time::Instant::now() >= deadline;
        match disable_exit_decision(&pr.status().component, pr.current_rules_confirmed(rt), timed_out) {
            DisableExit::ExitNow => break,
            DisableExit::Wait => tokio::time::sleep(Duration::from_millis(100)).await,
            DisableExit::Fail(reason) => {
                pr.set_exit_unblock(false);
                return Err(not_disabled(&reason));
            }
        }
    }
    if dont_ask_again {
        // Not asking next time is secondary; the user still wants to quit.
        if let Err(e) = rt.mutate_process_routing(|p| p.exit_prompt = false).await {
            eprintln!("set exit_prompt failed: {}", crate::desktop::validation(e));
        }
    }
    // Goes through RunEvent::ExitRequested, which runs the shutdown.
    app.exit(0);
    Ok(())
}

/// A second tray 退出 this soon after a confirm-exit prompt exits directly, so
/// the user can always quit (e.g. when the window never answers the prompt).
const REPROMPT_WINDOW: Duration = Duration::from_secs(30);

/// When the last confirm-exit prompt was sent.
static LAST_PROMPT: Mutex<Option<Instant>> = Mutex::new(None);

/// Whether tray 退出 skips the prompt because one was sent moments ago.
pub fn quit_without_prompt(last_prompt: Option<Instant>, now: Instant) -> bool {
    last_prompt.is_some_and(|t| now.saturating_duration_since(t) < REPROMPT_WINDOW)
}

/// Tray "退出" / window close: asks in the main window first when block rules would cut programs off.
pub(crate) fn request_quit(app: &AppHandle) {
    let now = Instant::now();
    let mut last = LAST_PROMPT.lock().unwrap_or_else(|e| e.into_inner());
    match app.try_state::<Arc<Runtime>>().map(|rt| rt.model()) {
        Some(m) if exit_needs_confirm(&m) && !quit_without_prompt(*last, now) => {
            show_main_window(app);
            match app.emit("confirm-exit", blocking_rule_names(&m)) {
                Ok(()) => *last = Some(now),
                Err(e) => {
                    eprintln!("emit confirm-exit failed: {e}");
                    app.exit(0);
                }
            }
        }
        // Goes through RunEvent::ExitRequested, which runs the shutdown.
        _ => app.exit(0),
    }
}

/// Snapshot of the menu currently shown, so unchanged refreshes keep the OS menu
/// and click handlers can resolve indexed node items.
static SHOWN_MENU: Mutex<Option<TrayMenuView>> = Mutex::new(None);

fn current_menu_view(app: &AppHandle) -> Option<TrayMenuView> {
    let rt = app.try_state::<Arc<Runtime>>()?;
    let model = rt.model();
    let status = rt.status();
    let pr = app
        .try_state::<Arc<ProcRouteManager>>()
        .map(|p| p.status())
        .unwrap_or_else(ProcRouteStatus::initial);
    let desktop = app.try_state::<Arc<Desktop>>().map(|dt| dt.state(&rt));
    Some(build_menu_view(&model, &status, &pr, desktop.as_ref()))
}

fn build_menu(app: &AppHandle, view: &TrayMenuView) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;

    // Group 1: read-only status + open main window
    menu.append(&MenuItem::with_id(app, "status", &view.status_label, false, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "open", "打开主窗口", true, None::<&str>)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;

    // Group 2: capture mode single-select
    let system_label = view
        .default_port
        .map(|p| format!("系统代理 (:{p})"))
        .unwrap_or_else(|| "系统代理".into());
    menu.append(&CheckMenuItem::with_id(
        app,
        "capture-system",
        system_label,
        view.can_system,
        view.capture_mode == Some(CaptureMode::System),
        None::<&str>,
    )?)?;
    #[cfg(windows)]
    menu.append(&CheckMenuItem::with_id(
        app,
        "capture-tun",
        "虚拟网卡 (TUN)",
        view.can_tun,
        view.capture_mode == Some(CaptureMode::Tun),
        None::<&str>,
    )?)?;
    menu.append(&CheckMenuItem::with_id(
        app,
        "capture-off",
        "关闭系统接管",
        true,
        view.capture_mode.is_none(),
        None::<&str>,
    )?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;

    // Group 3: switch default exit submenu + delay test
    let exit_submenu = Submenu::with_id(app, "switch-exit", "切换默认出口", true)?;
    if view.nodes.is_empty() {
        exit_submenu.append(&MenuItem::with_id(app, "node-empty", "暂无可切换节点", false, None::<&str>)?)?;
    } else {
        for (idx, item) in view.nodes.iter().enumerate() {
            exit_submenu.append(&CheckMenuItem::with_id(
                app,
                format!("node:{idx}"),
                &item.label,
                true,
                item.selected,
                None::<&str>,
            )?)?;
        }
    }
    exit_submenu.append(&PredefinedMenuItem::separator(app)?)?;
    exit_submenu.append(&MenuItem::with_id(
        app,
        "test-delays",
        "立即测速",
        view.can_test_delay,
        None::<&str>,
    )?)?;
    menu.append(&exit_submenu)?;

    // Group 4: exit
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?)?;
    Ok(menu)
}

/// Rebuilds the menu when runtime, capture mode, exit selection, or delays changed.
fn refresh_menu(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    let Some(view) = current_menu_view(app) else { return };
    let mut shown = SHOWN_MENU.lock().unwrap_or_else(|e| e.into_inner());
    if shown.as_ref() == Some(&view) {
        return;
    }
    match build_menu(app, &view).and_then(|menu| tray.set_menu(Some(menu))) {
        Ok(()) => *shown = Some(view),
        Err(e) => eprintln!("set tray menu failed: {e}"),
    }
}

fn switch_capture(app: &AppHandle, mode: Option<CaptureMode>) {
    let Some(rt) = app.try_state::<Arc<Runtime>>().map(|s| Arc::clone(&*s)) else { return };
    let Some(dt) = app.try_state::<Arc<Desktop>>().map(|s| Arc::clone(&*s)) else { return };
    let Some(pr) = app.try_state::<Arc<ProcRouteManager>>().map(|s| Arc::clone(&*s)) else { return };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = dt.connect(&rt, &pr, mode).await {
            report_error(&app, e);
        }
        refresh(&app);
    });
}

fn switch_node(app: &AppHandle, idx: usize) {
    let picked = {
        let shown = SHOWN_MENU.lock().unwrap_or_else(|e| e.into_inner());
        let Some(view) = shown.as_ref() else { return };
        let Some(target) = view.switch_target.clone() else { return };
        let Some(item) = view.nodes.get(idx) else { return };
        (target, item.node.clone())
    };
    let Some(rt) = app.try_state::<Arc<Runtime>>().map(|s| Arc::clone(&*s)) else { return };
    let dt = app.try_state::<Arc<Desktop>>().map(|s| Arc::clone(&*s));
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let (target, node) = picked;
        let res: Result<(), String> = match target {
            ExitSwitchTarget::SelectGroup(exit_id) => {
                crate::commands::ops::select_group_member(&rt, exit_id, node)
                    .await
                    .map(|_| ())
                    .map_err(crate::desktop::validation)
            }
            ExitSwitchTarget::DesktopDefault => match dt {
                Some(dt) => dt.select_node(&rt, node).await,
                None => Err("默认代理服务未就绪".into()),
            },
            ExitSwitchTarget::NodeExit(exit_id) => {
                let managed_by_desktop = dt
                    .as_ref()
                    .is_some_and(|d| d.state(&rt).preferences.exit_id.as_ref() == Some(&exit_id));
                if managed_by_desktop {
                    dt.unwrap().select_node(&rt, node).await
                } else {
                    rt.mutate(|m| {
                        if let Some(e) = m.exits.iter_mut().find(|e| e.id == exit_id) {
                            e.kind = ExitKind::Node { node };
                        }
                    })
                    .await
                    .map(|_| ())
                    .map_err(crate::desktop::validation)
                }
            }
        };
        if let Err(e) = res {
            report_error(&app, e);
        }
        refresh(&app);
    });
}

fn trigger_delay_test(app: &AppHandle) {
    let proxies = {
        let shown = SHOWN_MENU.lock().unwrap_or_else(|e| e.into_inner());
        let Some(view) = shown.as_ref() else { return };
        if !view.can_test_delay || view.testable_proxies.is_empty() {
            return;
        }
        view.testable_proxies.clone()
    };
    let Some(rt) = app.try_state::<Arc<Runtime>>().map(|s| Arc::clone(&*s)) else { return };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = rt.test_delays(proxies).await;
        refresh(&app);
    });
}

/// A tray action failed: open the window and show why there (the frontend's
/// result snackbar listens for "exit-error").
fn report_error(app: &AppHandle, message: String) {
    eprintln!("tray: {message}");
    show_main_window(app);
    if let Err(e) = app.emit("exit-error", message) {
        eprintln!("emit exit-error failed: {e}");
    }
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let view = current_menu_view(app).unwrap_or_else(|| TrayMenuView {
        status_label: "启动中 · 准备本地代理".into(),
        capture_mode: None,
        default_port: None,
        can_system: false,
        can_tun: false,
        switch_target: None,
        nodes: vec![],
        testable_proxies: vec![],
        can_test_delay: false,
    });
    let menu = build_menu(app, &view)?;

    let initial_icon = current_icon_state(app);
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon_for(initial_icon)?)
        .tooltip("Routa")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "capture-system" => switch_capture(app, Some(CaptureMode::System)),
            "capture-tun" => switch_capture(app, Some(CaptureMode::Tun)),
            "capture-off" => switch_capture(app, None),
            "test-delays" => trigger_delay_test(app),
            "quit" => request_quit(app),
            id => {
                if let Some(idx) = id.strip_prefix("node:").and_then(|s| s.parse::<usize>().ok()) {
                    switch_node(app, idx);
                }
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    *SHOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some(initial_icon);
    *SHOWN_MENU.lock().unwrap_or_else(|e| e.into_inner()) = Some(view);

    // Runtime status changes refresh immediately (see lib.rs); this catches
    // procroute & desktop capture state changes.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut tick = tokio::time::interval(POLL);
        loop {
            tick.tick().await;
            refresh(&handle);
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::core::apply::FailedListener;
    use crate::model::ProcessEntry;
    use crate::model::health::Health;
    use crate::model::ListenerId;
    use crate::procroute::{ComponentState, RuleView};
    use crate::stats::delay::DelayBook;

    fn running() -> RuntimeStatus {
        RuntimeStatus {
            core: CoreState::Running,
            core_version: None,
            tun_mode: crate::config_gen::TunMode::Off,
            tun_app_count: 0,
            tun_route_warning: None,
            last_apply: Some(ApplyOutcome::Reloaded { cut: 0, uncut: 0, failed_listeners: vec![] }),
            health: Health { exits: HashMap::new(), listeners: HashMap::new() },
            delays: DelayBook::default(),
            traffic: None,
            interfaces: vec![],
            failed_listeners: vec![],
            effective_listeners: vec![],
            startup_error: None,
            save_error: None,
            tailscale: HashMap::new(),
            tailscale_exit_errors: HashMap::new(),
            tailscale_exit_retrying: HashMap::new(),
            core_stop_reason: None,
            core_recovering: false,
            monitor: Default::default(),
        }
    }

    fn pr() -> ProcRouteStatus {
        ProcRouteStatus {
            component: ComponentState::NotInstalled,
            tun_ready: false,
            guard_state: crate::procroute::GuardState::Inactive,
            actions: HashMap::new(),
            last_interruption: None,
            conflicts: vec![],
            apply_errors: vec![],
        }
    }

    fn lid(s: &str) -> ListenerId {
        serde_json::from_value(serde_json::json!(s)).unwrap()
    }

    #[test]
    fn core_state_maps_to_idle_or_disconnected() {
        let mut s = running();
        assert_eq!(tray_state(&s, &pr()), TrayState::Connected);
        s.core = CoreState::Starting;
        assert_eq!(tray_state(&s, &pr()), TrayState::Idle);
        s.core_recovering = true;
        assert_eq!(tray_state(&s, &pr()), TrayState::Disconnected);
        s.core = CoreState::Stopped;
        assert_eq!(tray_state(&s, &pr()), TrayState::Disconnected);
        s.core = CoreState::Crashed { exit_code: Some(1) };
        assert_eq!(tray_state(&s, &pr()), TrayState::Disconnected);
    }

    #[test]
    fn apply_outcome_maps() {
        let mut s = running();
        s.last_apply = Some(ApplyOutcome::FailedClosed { error: "x".into(), uncut: 0 });
        assert_eq!(tray_state(&s, &pr()), TrayState::Disconnected);
        s.last_apply = Some(ApplyOutcome::FailedKeptPrevious { error: "x".into() });
        assert_eq!(tray_state(&s, &pr()), TrayState::Warning);
        s.last_apply = None;
        assert_eq!(tray_state(&s, &pr()), TrayState::Connected);
    }

    #[test]
    fn listener_problems_warn() {
        let mut s = running();
        let id = lid("l1");
        s.health.listeners.insert(id.clone(), ListenerStatus::Active);
        assert_eq!(tray_state(&s, &pr()), TrayState::Warning, "active but not in mihomo's config");
        s.effective_listeners.push(id.clone());
        assert_eq!(tray_state(&s, &pr()), TrayState::Connected);
        s.failed_listeners.push(FailedListener { id: id.clone(), name: "l1".into(), port: 7890 });
        assert_eq!(tray_state(&s, &pr()), TrayState::Warning);
        s.failed_listeners.clear();
        s.health.listeners.insert(id, ListenerStatus::DisabledByUser);
        assert_eq!(tray_state(&s, &pr()), TrayState::Connected);
        s.tailscale_exit_errors.insert("手动/ts".into(), "bad".into());
        assert_eq!(tray_state(&s, &pr()), TrayState::Warning);
    }

    #[test]
    fn procroute_failures_warn() {
        let s = running();
        let mut p = pr();
        p.apply_errors.push("boom".into());
        assert_eq!(tray_state(&s, &p), TrayState::Warning);
        let mut p = pr();
        let rule = RuleView { action: "Failed".into(), reason: None, up_bps: 0, down_bps: 0 };
        p.actions.insert(serde_json::from_value(serde_json::json!("r1")).unwrap(), rule);
        assert_eq!(tray_state(&s, &p), TrayState::Warning);
    }

    fn block_rule(on_fault: FaultPolicy, user_enabled: bool) -> ProcessRule {
        ProcessRule {
            name: "游戏".into(),
            processes: vec![ProcessEntry::name("game.exe")],
            on_fault,
            user_enabled,
            ..ProcessRule::default()
        }
    }

    fn with_rules(rules: Vec<ProcessRule>) -> Model {
        let mut m = Model::default();
        m.process_routing.rules = rules;
        m
    }

    #[test]
    fn exit_needs_confirm_only_with_enabled_block_rules() {
        assert!(!exit_needs_confirm(&with_rules(vec![])), "no rules");
        assert!(!exit_needs_confirm(&with_rules(vec![block_rule(FaultPolicy::Direct, true)])), "direct only");
        assert!(!exit_needs_confirm(&with_rules(vec![block_rule(FaultPolicy::Block, false)])), "disabled block rule");
        let m = with_rules(vec![block_rule(FaultPolicy::Direct, true), block_rule(FaultPolicy::Block, true)]);
        assert!(exit_needs_confirm(&m), "enabled block rule");
        assert_eq!(blocking_rule_names(&m), vec!["游戏".to_string()]);
        let mut off = m.clone();
        off.process_routing.exit_prompt = false;
        assert!(!exit_needs_confirm(&off), "exit_prompt off");
        let mut off = m;
        for rule in &mut off.process_routing.rules { rule.user_enabled = false; }
        assert!(!exit_needs_confirm(&off), "all rules off");
    }

    #[test]
    fn disable_exit_waits_for_confirmation_and_never_exits_blocked() {
        use DisableExit::*;
        assert_eq!(disable_exit_decision(&ComponentState::NotInstalled, false, false), ExitNow);
        for c in [ComponentState::Running, ComponentState::Stopped] {
            assert_eq!(disable_exit_decision(&c, true, false), ExitNow, "{c:?}");
            assert_eq!(disable_exit_decision(&c, true, true), ExitNow, "{c:?}");
            assert_eq!(disable_exit_decision(&c, false, false), Wait, "{c:?}");
            assert!(matches!(disable_exit_decision(&c, false, true), Fail(_)), "{c:?}");
        }
        match disable_exit_decision(&ComponentState::Stopped, false, true) {
            Fail(reason) => assert!(reason.contains("清理残留阻断规则"), "{reason}"),
            other => panic!("{other:?}"),
        }
        let err = ComponentState::Error { message: "服务启动失败".into() };
        assert_eq!(disable_exit_decision(&err, true, false), Fail("服务启动失败".into()));
        for c in [ComponentState::NeedsUpdate, ComponentState::OwnedByOtherUser] {
            assert!(matches!(disable_exit_decision(&c, true, false), Fail(_)), "{c:?}");
        }
        assert_eq!(not_disabled("x"), "进程分流还没有停用成功，暂不退出：x");
    }

    #[test]
    fn second_quit_soon_after_a_prompt_exits_directly() {
        let now = Instant::now();
        assert!(!quit_without_prompt(None, now));
        assert!(quit_without_prompt(Some(now), now));
        assert!(quit_without_prompt(Some(now), now + Duration::from_secs(29)));
        assert!(!quit_without_prompt(Some(now), now + Duration::from_secs(30)));
        assert!(!quit_without_prompt(Some(now), now + Duration::from_secs(120)));
    }

    #[test]
    fn rule_label_falls_back_to_programs() {
        let mut r = block_rule(FaultPolicy::Block, true);
        assert_eq!(rule_label(&r), "游戏");
        r.name = "  ".into();
        assert_eq!(rule_label(&r), "game.exe");
        r.processes.push(ProcessEntry::path(r"C:\x\Game.exe"));
        r.processes.push(ProcessEntry::name("b.exe"));
        assert_eq!(rule_label(&r), "game.exe 等 2 个");
        r.processes.clear();
        assert_eq!(rule_label(&r), "未命名规则");
    }

    fn sample_desktop(listener_id: Option<ListenerId>, conn: Option<CaptureMode>) -> DesktopState {
        DesktopState {
            preferences: crate::desktop::UiPreferences {
                listener_id,
                ..Default::default()
            },
            connection: conn,
            requested: conn,
            error: None,
            core_service_available: false,
            auto_tun: None,
            tun_block_reason: None,
            taskbar_status_supported: false,
        }
    }

    fn manual_node(name: &str) -> crate::model::ManualNode {
        crate::model::ManualNode {
            id: crate::model::ManualNodeId::new(),
            name: name.into(),
            kind: crate::model::ManualNodeKind::Proxy {
                raw: serde_json::json!({ "name": name, "type": "ss" }),
            },
            groups: vec![],
        }
    }

    #[test]
    fn menu_view_builds_status_capture_and_node_candidates() {
        let hk = manual_node("香港 HK-01");
        let sg = manual_node("新加坡 SG-02");
        let hk_ref = NodeRef::Manual { manual_id: hk.id.clone() };
        let sg_ref = NodeRef::Manual { manual_id: sg.id.clone() };
        let exit = crate::model::Exit {
            id: ExitId::new(),
            name: "默认代理".into(),
            kind: ExitKind::Node { node: hk_ref.clone() },
            interface: None,

        };
        let mut listener = Listener::new_default("默认监听器".into(), 7881);
        listener.exit = Some(exit.id.clone());

        let mut model = Model::default();
        model.manual_nodes = vec![hk, sg];
        model.exits = vec![exit.clone()];
        model.listeners = vec![listener.clone()];

        let mut s = running();
        s.delays.record("手动/香港 HK-01".into(), DelayResult { ms: Some(38), tested_at: 1, error: None, stale: false });
        s.delays.record("手动/新加坡 SG-02".into(), DelayResult::failed(crate::stats::delay::DelayError::Timeout, 1));

        let desktop = sample_desktop(Some(listener.id.clone()), Some(CaptureMode::System));
        let view = build_menu_view(&model, &s, &pr(), Some(&desktop));

        assert_eq!(view.status_label, "运行中 · 香港 HK-01 38ms");
        assert_eq!(view.capture_mode, Some(CaptureMode::System));
        assert_eq!(view.default_port, Some(7881));
        assert!(view.can_system && view.can_tun && view.can_test_delay);
        assert_eq!(view.switch_target, Some(ExitSwitchTarget::NodeExit(exit.id)));
        assert_eq!(view.nodes.len(), 2);
        assert_eq!(view.nodes[0].label, "香港 HK-01  (38ms)");
        assert!(view.nodes[0].selected);
        assert_eq!(view.nodes[1].node, sg_ref);
        assert_eq!(view.nodes[1].label, "新加坡 SG-02  (超时)");
        assert!(!view.nodes[1].selected);
        assert_eq!(view.testable_proxies, vec!["手动/香港 HK-01", "手动/新加坡 SG-02"]);

        // Disconnected state reflects in status_label and disables delay testing
        s.core = CoreState::Stopped;
        let off = build_menu_view(&model, &s, &pr(), Some(&desktop));
        assert_eq!(off.status_label, "核心已停 · 已断开");
        assert!(!off.can_test_delay);
    }

    #[test]
    fn menu_view_handles_select_group_and_caps_nodes_keeping_selected() {
        let mut model = Model::default();
        let mut members = Vec::new();
        for i in 0..(MAX_TRAY_NODES + 5) {
            let n = manual_node(&format!("节点 {i}"));
            members.push(crate::model::ExitMember::Node(NodeRef::Manual { manual_id: n.id.clone() }));
            model.manual_nodes.push(n);
        }
        let last_ref = NodeRef::Manual { manual_id: model.manual_nodes.last().unwrap().id.clone() };
        let exit = crate::model::Exit {
            id: ExitId::new(),
            name: "手动组".into(),
            kind: ExitKind::Group {
                strategy: GroupStrategy::Select,
                members,
                selected: Some(last_ref.clone()),
            },
            interface: None,

        };
        let mut listener = Listener::new_default("默认".into(), 7890);
        listener.exit = Some(exit.id.clone());
        model.exits = vec![exit.clone()];
        model.listeners = vec![listener];

        let view = build_menu_view(&model, &running(), &pr(), None);
        assert_eq!(view.switch_target, Some(ExitSwitchTarget::SelectGroup(exit.id)));
        assert_eq!(view.nodes.len(), MAX_TRAY_NODES);
        assert!(view.nodes.iter().any(|n| n.node == last_ref && n.selected));
        assert_eq!(view.capture_mode, None);
    }

    #[test]
    fn tray_keeps_user_intent_separate_from_auto_tun() {
        let mut model = Model::default();
        model.process_routing.rules.push(crate::model::ProcessRule { user_enabled: true, ..Default::default() });
        let mut status = running();
        status.tun_mode = crate::config_gen::TunMode::Auto;
        let mut desktop = sample_desktop(None, None);
        let auto = build_menu_view(&model, &status, &pr(), Some(&desktop));
        assert_eq!(auto.capture_mode, None);
        desktop.requested = Some(CaptureMode::Tun);
        let pending = build_menu_view(&model, &status, &pr(), Some(&desktop));
        assert_eq!(pending.capture_mode, Some(CaptureMode::Tun));
    }

    #[test]
    fn icon_state_follows_effective_global_capture_only() {
        assert_eq!(tray_icon_state(None), TrayIconState::Off);

        let mut desktop = sample_desktop(None, None);
        desktop.requested = Some(CaptureMode::Tun);
        desktop.auto_tun = Some(crate::desktop::AutoTun { apps: 2 });
        assert_eq!(tray_icon_state(Some(&desktop)), TrayIconState::Off);

        desktop.connection = Some(CaptureMode::System);
        assert_eq!(tray_icon_state(Some(&desktop)), TrayIconState::System);

        desktop.connection = Some(CaptureMode::Tun);
        assert_eq!(tray_icon_state(Some(&desktop)), TrayIconState::Tun);
    }

    #[test]
    fn icons_decode() {
        for state in [TrayIconState::Off, TrayIconState::System, TrayIconState::Tun] {
            let img = icon_for(state).unwrap();
            assert_eq!((img.width(), img.height()), (32, 32));
        }
    }
}
