//! Tauri-independent orchestration: model + store + health + config generation
//! + fail-closed apply + mihomo supervision + schedulers + NIC watch.
//!
//! Locking: every model mutation, Store save, apply and core (re)start runs
//! under the one async `engine` mutex. `status`, the model mirror and the
//! live api/plan are std mutexes, never held across an await. Traffic updates
//! take `live` before `traffic`/`status` so samples and corrections stay ordered.

mod host;
mod tasks;
mod subscriptions;
pub use subscriptions::SubscriptionDeleted;

use crate::model::ExitId;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::config_gen::{
    delay_fingerprints, emitted_tailscale_names, generate_for_capture, node_proxy_name, nodes_check_config, GenInput, RouteName, RouteNames, TunMode,
};
use crate::core::api::{ConnectionsSnapshot, MihomoApi};
use crate::core::apply::{Applier, ApplyOutcome, FailedListener};
use crate::core::ports::PortOwners;
use crate::core::managed::{CoreChannel, ManagedCore};
use crate::core::process::{wait_ready, CheckError, CoreHandleLike, CoreLauncher, CoreState};
use crate::error::{BackendError, ErrorCode};
use crate::model::health::{evaluate, ExitStatus, Health};
use crate::model::normalize::normalize;
use crate::model::{
    validate, validate::validate_forbidden_exes, FetchResult, ListenerId, Model, Node, ProcessRouting, Settings,
    Subscription, SubscriptionId, ProxyProblem, ValidationError,
};
use crate::monitor::{MonitorBook, MonitorNotice, MonitorStatus};
use crate::netif::{InterfaceSource, NetInterface};
use crate::stats::delay::{test_many, test_many_each, DelayBook, DelayError, DelayResult, DEFAULT_CONCURRENCY, DEFAULT_TIMEOUT_MS};
use crate::stats::traffic::{TrafficAggregator, TrafficTick};
use crate::store::{Store, TrafficTotals};
use crate::subscription::fetch::{fetch_listener_ports, record_result, download_subscription, FetchError, PortAllocator};
use crate::subscription::Parsed;
use crate::tailscale::{TailscaleState, TailscaleTracker};

/// Builds the launcher for the current settings (core_path or sidecar); called
/// at every (re)start so a changed `core_path` takes effect on restart.
pub type LauncherFor = Arc<dyn Fn(&Settings) -> Arc<dyn CoreLauncher> + Send + Sync>;
/// `(controller_port, secret)` -> API client for that core instance.
pub type ApiFor = Box<dyn Fn(u16, String) -> Arc<dyn MihomoApi> + Send + Sync>;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, specta::Type)]
pub enum SettingsOpError {
    ShuttingDown,
    AutostartFailed,
    WriteFailed,
    WriteAndRollbackFailed,
}

#[derive(Serialize, Debug, specta::Type)]
#[serde(untagged)]
pub enum SettingsSaveError {
    Validation(Vec<ValidationError>),
    Operation(SettingsOpError),
}

/// Require an eligible exit when DNS protection is explicitly enabled or
/// repointed. Do not block later edits/refreshes when that already-selected
/// exit disappears: config generation sends those DNS lookups to REJECT.
fn validate_dns_exit_change(old: &Model, new: &Model) -> Result<(), Vec<ValidationError>> {
    let previous = &old.settings.dns_protection;
    let current = &new.settings.dns_protection;
    if !current.enabled || (previous.enabled && previous.proxy_exit == current.proxy_exit
        && (!current.tun_fake_ip || previous.tun_fake_ip)) {
        return Ok(());
    }
    let eligible = current.proxy_exit.as_ref().is_some_and(|id| {
        new.exits.iter().any(|exit| &exit.id == id && crate::model::dns::eligible_exit(new, exit))
    });
    if eligible {
        Ok(())
    } else {
        Err(vec![ValidationError::InvalidProxy {
            name: "DNS".into(),
            reason: ProxyProblem::DnsExitIneligible,
        }])
    }
}

const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// Stands in for the real secret in configs that are only checked (`mihomo -t`).
const CHECK_SECRET: &str = "config-check";

#[derive(Serialize, Clone, Debug, PartialEq, specta::Type)]
pub struct RuntimeStatus {
    pub core: CoreState,
    #[specta(optional)]
    pub core_version: Option<String>,
    /// TUN is enabled in the configuration last accepted by the current core.
    pub tun_mode: TunMode,
    pub tun_app_count: usize,
    pub tun_route_warning: Option<BackendError>,
    pub last_apply: Option<ApplyOutcome>,
    pub health: Health,
    pub delays: DelayBook,
    pub traffic: Option<TrafficTick>,
    pub interfaces: Vec<NetInterface>,
    pub failed_listeners: Vec<FailedListener>,
    /// Listeners in the config mihomo currently holds (empty when no core
    /// runs or after a fail-closed apply). An active listener missing here is
    /// not in effect, whatever `last_apply` says.
    pub effective_listeners: Vec<ListenerId>,
    /// Problems found while loading persisted state (e.g. a corrupt state.json
    /// that was moved aside).
    pub startup_error: Option<BackendError>,
    /// Last state.json / traffic.json save failure; cleared once that file
    /// saves successfully again.
    pub save_error: Option<BackendError>,
    /// Login state per Tailscale proxy name (`手动/<名>`), from the log of
    /// the current mihomo process; empty while no core runs.
    pub tailscale: HashMap<String, TailscaleState>,
    /// Per Tailscale proxy name: why mihomo could not apply its `exit-node`
    /// (until that instance restarts).
    pub tailscale_exit_errors: HashMap<String, String>,
    /// Per Tailscale proxy name: the automatic retry (1..=EXIT_NODE_MAX_RETRIES)
    /// scheduled for its exit node failure. A failure without an entry here is final.
    pub tailscale_exit_retrying: HashMap<String, u32>,
    /// Why Routa last stopped the core itself; `None` once a start succeeds
    /// (and before any stop). `shutdown` leaves it as it was.
    pub core_stop_reason: Option<CoreStopReason>,
    /// The core exited unexpectedly and has not reached `Running` since: a
    /// `Starting` in this state is a recovery, not a normal start. Not set by
    /// a fail-closed stop (`core_stop_reason` says `FailClosed` instead).
    pub core_recovering: bool,
    /// Node monitor snapshot (targets, round timing, network verdict).
    pub monitor: MonitorStatus,
}

#[derive(Serialize, Clone, Debug, PartialEq, specta::Type)]
pub enum CoreStopReason {
    /// `stop_core`.
    User,
    /// An apply failed; an empty reload was unsafe or also failed.
    FailClosed,
}

#[derive(Serialize, Clone, Debug, PartialEq, specta::Type)]
pub enum RuntimeEvent {
    Status(RuntimeStatus),
    Traffic(TrafficTick),
    /// A stop/reset correction, not a new rate sample for the history chart.
    TrafficSnapshot(TrafficTick),
    /// A node monitor notice to show the user.
    Notify(MonitorNotice),
}

/// One running mihomo instance.
struct CoreRun {
    controller_port: u16,
    service: Option<Arc<dyn CoreChannel>>,
    handle: Box<dyn CoreHandleLike + Send>,
    secret: String,
    pid: u32,
    applier: Applier,
    started: Instant,
    log_stream: JoinHandle<()>,
}

/// Tailscale login tracking for the current core process. `generation` is
/// bumped whenever a core is dropped so a log task that outlives its abort
/// cannot write states of an old process.
#[derive(Default)]
struct TailscaleTrack {
    generation: u64,
    tracker: TailscaleTracker,
    /// Automatic reloads spent per proxy name on an exit node mihomo failed
    /// to apply; reset by any reload that is not one of them.
    exit_retries: HashMap<String, u32>,
    /// Names waiting for the scheduled reload (status: "retrying n/MAX").
    exit_retrying: HashMap<String, u32>,
    /// The reload in flight is one of those retries.
    healing: bool,
}

/// mihomo v1.19.33 applies `exit-node` once, right after the instance starts,
/// and gives up when the netmap has not arrived yet (about half of the starts
/// here): the instance then has no exit node until it restarts. A reload
/// restarts it.
pub const EXIT_NODE_MAX_RETRIES: u32 = 5;
const EXIT_NODE_RETRY_DELAY: Duration = Duration::from_secs(2);
/// How often a running delay test pushes the results so far.
const DELAY_EMIT_EVERY: Duration = Duration::from_millis(250);

/// State guarded by the engine mutex.
struct Engine {
    model: Model,
    core: Option<CoreRun>,
    retiring_controller: Option<(u16,u32)>,
    /// Whether the supervisor restarts the core when it is not running.
    supervise: bool,
    user_tun: Option<ExitId>,
    dns_settings_pending: bool,

    alloc: PortAllocator,
}

#[derive(Debug)]
struct RestartDnsCore;

/// What the samplers need without taking the engine lock.
#[derive(Default)]
struct Live {
    tun_rules: std::collections::BTreeMap<crate::model::ProcessRuleId,crate::procroute::tun::PlannedTunRule>,
    managed: Option<ManagedCore>,
    api: Option<Arc<dyn MihomoApi>>,
    /// Invalidates requests started before a core change or totals reset.
    traffic_generation: u64,
    name_to_id: HashMap<String, ListenerId>,
    /// Labels follow the last accepted config, not an edited model.
    route_names_applied: RouteNames,
    route_names_observed: RouteNames,
    /// An apply may be cancelled after the core accepted its reload.
    route_names_pending: Option<RouteNames>,
    route_names: Arc<RouteNames>,
    route_names_since: Option<i64>,
    /// Invalidate snapshots in flight if route names are being replaced.
    route_names_revision: u64,
    route_names_updating: bool,
    last_delay_run: Option<i64>,
    delay_contexts: HashMap<String, u64>,
    /// Revisions also detect an A -> B -> A path change during a request.
    delay_versions: HashMap<String, u64>,
    delay_generation: u64,
}

/// Node monitor loop state. Lock rule: never held together with `status`.
#[derive(Default)]
struct MonitorRun {
    book: MonitorBook,
    /// Set by `monitor_probe_now`: run a round at the next opportunity.
    force: bool,
    probing: bool,
    last_end: Option<Instant>,
    /// After a voided round: no new round before this, whatever is due.
    retry_at: Option<Instant>,
    last_run: Option<i64>,
    /// Settings the current book was built for.
    settings_key: Option<crate::model::NodeMonitorSettings>,
}

struct Inner {
    service: Mutex<Option<Arc<dyn CoreChannel>>>,
    store: Store,
    nics: Arc<dyn InterfaceSource>,
    launcher_for: LauncherFor,
    api_for: ApiFor,
    ports: Arc<dyn PortOwners>,
    events: mpsc::Sender<RuntimeEvent>,
    engine: tokio::sync::Mutex<Engine>,
    model: Mutex<Model>,
    status: Mutex<RuntimeStatus>,
    /// Never locked while holding `status` (or the reverse).
    monitor: Mutex<MonitorRun>,
    live: Mutex<Live>,
    traffic: Mutex<TrafficAggregator>,
    /// Lock order: `tailscale` before `status`.
    tailscale: Mutex<TailscaleTrack>,
    /// false when a corrupt file could not be moved aside: never overwrite it.
    persist_model: bool,
    persist_totals: bool,
    /// (state.json error, traffic.json error) feeding `RuntimeStatus::save_error`.
    save_errors: Mutex<(Option<BackendError>, Option<BackendError>)>,
    /// Set by `shutdown`: nothing may launch a core or start work afterwards.
    shut_down: AtomicBool,
    /// True when `status.startup_error` was set due to controller port occupation.
    controller_port_busy: AtomicBool,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    subscription_undo: Mutex<Option<subscriptions::DeletedSnapshot>>,
}

#[derive(Clone, Debug, serde::Serialize, specta::Type)]
pub struct ConnectionInfo {
    pub id: String,
    pub listener: String,
    pub process: String,
    pub target: String,
    pub node: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    #[specta(optional)]
    pub route: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    #[specta(optional)]
    pub raw_path: Vec<String>,
    pub protocol: String,
    pub uploaded: u64,
    pub downloaded: u64,
}

fn connection_info(c: crate::core::api::Conn, names: &RouteNames) -> ConnectionInfo {
    // The pinned core reports the actual leaf first and groups after it.
    // A group-only route or an unknown first element cannot prove a node.
    let leaf = c.chains.first().and_then(|id| names.get(id));
    let (node, route) = match leaf {
        Some(RouteName::Node { name, path }) => (name.clone(), path.clone()),
        Some(RouteName::Route(label) | RouteName::Terminal(label)) => (String::new(), Some(label.clone())),
        None => (String::new(), c.chains.iter().skip(1).find_map(|id| match names.get(id) {
            Some(RouteName::Route(label)) => Some(label.clone()),
            _ => None,
        })),
    };
    let host = if c.metadata.host.is_empty() { &c.metadata.destination_ip } else { &c.metadata.host };
    let target = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{}", c.metadata.destination_port)
    } else {
        format!("{host}:{}", c.metadata.destination_port)
    };
    ConnectionInfo {
        id: c.id,
        listener: c.metadata.inbound_name,
        process: if c.metadata.process_path.is_empty() { c.metadata.process } else { c.metadata.process_path },
        target,
        node,
        route,
        raw_path: c.chains,
        protocol: c.metadata.network.to_uppercase(),
        uploaded: c.upload,
        downloaded: c.download,
    }
}

#[derive(Debug, serde::Serialize, specta::Type)]
pub struct CoreLogSnapshot {
    pub text: String,
    pub routes: HashMap<String, String>,
    pub leaves: HashMap<String, String>,
    pub unlabelled: Vec<String>,
    pub labels_since: Option<i64>,
}

pub struct Runtime {
    inner: Arc<Inner>,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn random_secret() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("OS random source");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// Loads a persisted file; on failure moves it to `<name>.corrupt-<unix ts>`
/// and starts from the default. Returns `(value, may_save)`.
fn load_or_quarantine<T: Default>(
    loaded: io::Result<T>,
    path: &Path,
    errors: &mut Vec<BackendError>,
) -> (T, bool) {
    let e = match loaded {
        Ok(v) => return (v, true),
        Err(e) => e,
    };
    if e.kind() != io::ErrorKind::InvalidData {
        errors.push(BackendError::params_detail(
            ErrorCode::StoreFileUnreadableSkipped,
            [("path", path.display().to_string())],
            e.to_string(),
        ));
        return (T::default(), false);
    }
    let mut target = path.as_os_str().to_owned();
    target.push(format!(".corrupt-{}", now_unix()));
    match std::fs::rename(path, &target) {
        Ok(()) => {
            errors.push(BackendError::params_detail(
                ErrorCode::StoreFileBackedUpReset,
                [
                    ("path", path.display().to_string()),
                    ("backup", Path::new(&target).display().to_string()),
                ],
                e.to_string(),
            ));
            (T::default(), true)
        }
        Err(re) => {
            errors.push(BackendError::params_detail(
                ErrorCode::StoreFileBackupFailedReadonly,
                [
                    ("path", path.display().to_string()),
                    ("backup_error", re.to_string()),
                ],
                e.to_string(),
            ));
            (T::default(), false)
        }
    }
}

fn uncut(o: &ApplyOutcome) -> usize {
    match o {
        ApplyOutcome::Reloaded { uncut, .. } | ApplyOutcome::FailedClosed { uncut, .. } => *uncut,
        _ => 0,
    }
}

/// Returned in internal ApplyOutcome strings after `shutdown`.
const SHUT_DOWN: &str = "shutting down";

fn core_not_running() -> ApplyOutcome {
    ApplyOutcome::NotRunning { start_error: None }
}

impl Inner {
    /// Called with `live` held: corrections and samples must be published in
    /// the same order in which they update the traffic state.
    fn publish_traffic(&self, tick: TrafficTick, sampled: bool) {
        self.status.lock().unwrap().traffic = Some(tick.clone());
        let event = if sampled {
            RuntimeEvent::Traffic(tick)
        } else {
            RuntimeEvent::TrafficSnapshot(tick)
        };
        let _ = self.events.try_send(event);
    }

    fn record_traffic_sample(&self, generation: u64, snap: &ConnectionsSnapshot, elapsed: Duration) {
        let live = self.live.lock().unwrap();
        if live.api.is_none() || live.traffic_generation != generation {
            return;
        }
        let tun_mode = self.status.lock().unwrap().tun_mode.clone();
        let tick = self.traffic.lock().unwrap().ingest(snap, &live.name_to_id, &tun_mode, elapsed);
        self.publish_traffic(tick, true);
    }

    fn emit_status(&self) {
        let s = self.status.lock().unwrap().clone();
        // Status events are full snapshots: dropping one when the consumer
        // lags loses nothing the next one will not carry.
        let _ = self.events.try_send(RuntimeEvent::Status(s));
    }

    /// Copies the monitor book into `status.monitor` and emits it. The two
    /// locks are taken one after the other, never together.
    fn publish_monitor(&self) {
        let snap = {
            let m = self.monitor.lock().unwrap();
            let next_run = match (&m.settings_key, m.last_run) {
                (Some(k), Some(t)) if k.enabled => Some(t + i64::from(k.interval_secs)),
                _ => None,
            };
            (m.book.targets(), m.book.network_down(), m.probing, m.last_run, next_run)
        };
        {
            let mut st = self.status.lock().unwrap();
            let paused_reason = st.monitor.paused_reason.take();
            st.monitor = MonitorStatus {
                last_run: snap.3,
                next_run: snap.4,
                probing: snap.2,
                paused_reason,
                network_down: snap.1,
                targets: snap.0,
            };
        }
        self.emit_status();
    }

    fn set_core_state(&self, state: CoreState) {
        set_core(&mut self.status.lock().unwrap(), state);
        self.emit_status();
    }

    fn is_shut_down(&self) -> bool {
        self.shut_down.load(Ordering::SeqCst)
    }

    /// Records one file's save result in `status.save_error`; emits on change.
    fn note_save(&self, model_file: bool, result: io::Result<()>) {
        let new = result.err().map(|e| {
            let code = if model_file {
                ErrorCode::StoreSaveModelFailed
            } else {
                ErrorCode::StoreSaveTrafficFailed
            };
            BackendError::detail(code, e.to_string())
        });
        if let Some(msg) = &new {
            eprintln!("runtime: {msg}");
        }
        let changed = {
            let mut errs = self.save_errors.lock().unwrap();
            let slot = if model_file { &mut errs.0 } else { &mut errs.1 };
            let changed = *slot != new;
            *slot = new;
            let joined: Vec<BackendError> = [errs.0.clone(), errs.1.clone()]
                .into_iter()
                .flatten()
                .collect();
            self.status.lock().unwrap().save_error = BackendError::join(joined);
            changed
        };
        if changed {
            self.emit_status();
        }
    }

    fn save_model(&self, m: &Model) {
        if self.persist_model {
            self.note_save(true, self.store.save_model(m));
        }
    }

    fn save_totals(&self) {
        if !self.persist_totals {
            return;
        }
        let totals = self.traffic.lock().unwrap().totals.clone();
        self.note_save(false, self.store.save_totals(&totals));
    }

    /// Replaces the model (already validated) and persists it.
    fn commit_model(&self, eng: &mut Engine, m: Model) {
        self.save_model(&m);
        *self.model.lock().unwrap() = m.clone();
        eng.model = m;
        self.sync_delay_contexts(&eng.model);
    }

    fn update_delay_contexts(&self, next: HashMap<String, u64>) {
        let changed = {
            let mut live = self.live.lock().unwrap();
            let changed: std::collections::HashSet<_> = live.delay_contexts.keys().chain(next.keys())
                .filter(|name| live.delay_contexts.get(*name) != next.get(*name)).cloned().collect();
            for name in &changed { *live.delay_versions.entry(name.clone()).or_default() += 1; }
            live.delay_contexts = next;
            changed
        };
        let mut st = self.status.lock().unwrap();
        for (name, result) in &mut st.delays.0 { if changed.contains(name) { result.stale = true; } }
    }

    fn sync_delay_contexts(&self, model: &Model) {
        let nics = self.nics.list();
        self.update_delay_contexts(delay_fingerprints(model, &evaluate(model, &nics), &nics));
    }

    /// Executables a process rule must not name: Routa itself, the bundled
    /// mihomo, the custom core (`settings.core_path`) if one is set, and the
    /// process routing service exe (bundled helper and installed copy).
    fn forbidden_exes(&self, settings: &Settings) -> Vec<PathBuf> {
        let bundled = Settings {
            core_path: None,
            ..settings.clone()
        };
        let mut out = Vec::new();
        match std::env::current_exe() {
            Ok(p) => out.push(p),
            Err(e) => eprintln!("runtime: cannot resolve Routa's own exe for process rule checks: {e}"),
        }
        out.extend((self.launcher_for)(&bundled).core_binary());
        out.extend(
            settings
                .core_path
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .map(PathBuf::from),
        );
        out.extend(crate::procroute::platform::component_exes());
        out
    }

    /// Writes `yaml` to a temp file inside the core workdir, runs `mihomo -t`
    /// on it (with the launcher for `settings`) and deletes the file.
    async fn check_yaml(&self, settings: &Settings, yaml: &str) -> Result<(), CheckError> {
        let path = self
            .store
            .core_workdir()
            .join(format!("check-{}.yaml", &random_secret()[..16]));
        std::fs::write(&path, yaml)
            .map_err(|e| CheckError::Unavailable(format!("failed to write check config: {e}")))?;
        let res = (self.launcher_for)(settings).check_config(&path).await;
        if let Err(e) = std::fs::remove_file(&path) {
            eprintln!("runtime: removing {} failed: {e}", path.display());
        }
        res
    }

    /// `m` is normalized and validated: `mihomo -t` → save → apply. A changed
    /// controller port or core path restarts a supervised core instead (the
    /// restart applies the new model). A rejected config changes nothing.
    async fn check_commit_apply(
        self: &Arc<Self>,
        eng: &mut Engine,
        m: Model,
    ) -> Result<ApplyOutcome, Vec<ValidationError>> {
        validate_dns_exit_change(&eng.model, &m)?;
        self.check_model(eng, &m).await?;
        // A new controller port or binary only takes effect on a fresh core.
        let (old, new) = (&eng.model.settings, &m.settings);
        let restart = eng.supervise && (old.controller_port != new.controller_port || old.core_path != new.core_path);
        self.commit_model(eng, m);
        if restart {
            return Ok(self.restart_and_outcome(eng).await);
        }
        Ok(self.apply(eng).await)
    }

    /// The config `m` would generate must pass `mihomo -t`, or mihomo rejects
    /// the whole config on every later apply. A check that cannot run (e.g.
    /// the core binary is missing) is skipped: nothing would start anyway.
    async fn check_model(&self, eng: &mut Engine, m: &Model) -> Result<(), Vec<ValidationError>> {
        let nics = self.nics.list();
        let health = evaluate(m, &nics);
        let fetch = fetch_listener_ports(m, &mut eng.alloc);
        let managed = eng.core.as_ref().is_some_and(|run| run.service.is_some());
        let input = GenInput { model: m, health: &health, secret: CHECK_SECRET, fetch_listeners: &fetch, nics: &nics };
        let mode = TunMode::effective(m, eng.user_tun.as_ref(), managed);
        if mode != TunMode::Off && m.settings.dns_protection.enabled {
            self.check_generated(&m.settings, &generate_for_capture(&input, TunMode::Off), managed).await?;
        } else if mode == TunMode::Off && m.settings.dns_protection.enabled &&
            m.settings.dns_protection.tun_fake_ip && m.settings.dns_mode == crate::model::DnsMode::FakeIp {
            // Validate the future managed shape without starting a service or TUN device.
            self.check_generated(&m.settings, &generate_for_capture(&input, TunMode::Auto), true).await?;
        }
        self.check_generated(&m.settings, &generate_for_capture(&input, mode), managed).await
    }

    async fn check_generated(
        &self, settings: &Settings, generated: &crate::config_gen::Generated, managed: bool,
    ) -> Result<(), Vec<ValidationError>> {
        if managed && generated.protected_dns_fingerprint.is_some() {
            // Use the same service whitelist before saving, not only after applying the model.
            let value: serde_json::Value = serde_yaml_ng::from_str(&generated.yaml)
                .expect("generated config is valid YAML");
            routa_procsvc_proto::managed_config::render(value, settings.controller_port, CHECK_SECRET)
                .map_err(|e| vec![ValidationError::CoreRejected { message: e }])?;
        }
        match self.check_yaml(settings, &generated.yaml).await {
            Ok(()) => Ok(()),
            Err(CheckError::Rejected(message)) => Err(vec![ValidationError::CoreRejected { message }]),
            Err(CheckError::Unavailable(_)) if generated.protected_dns_fingerprint.is_some() => {
                Err(vec![ValidationError::InvalidProxy {
                    name: "DNS".into(),
                    reason: ProxyProblem::DnsValidationUnavailable,
                }])
            }
            Err(CheckError::Unavailable(e)) => {
                eprintln!("runtime: config check skipped: {e}");
                Ok(())
            }
        }
    }

    /// Fetched nodes are accepted only if mihomo accepts them (one invalid
    /// proxy makes it reject the entire config). Skipped when the check
    /// cannot run.
    async fn check_nodes(&self, sub: &Subscription, nodes: Vec<Node>) -> Result<Vec<Node>, FetchError> {
        let settings = self.model.lock().unwrap().settings.clone();
        let yaml = nodes_check_config(settings.controller_port, CHECK_SECRET, sub, &nodes);
        match self.check_yaml(&settings, &yaml).await {
            Ok(()) => Ok(nodes),
            Err(CheckError::Rejected(msg)) => Err(FetchError::CoreRejected(msg)),
            Err(CheckError::Unavailable(e)) => {
                eprintln!("runtime: subscription node check skipped: {e}");
                Ok(nodes)
            }
        }
    }

    /// Stops and forgets the current core instance (no-op without one).
    async fn drop_core(&self, eng: &mut Engine) -> bool {
        let protected = eng.model.settings.dns_protection.enabled
            || eng.core.as_ref().is_some_and(|run| run.applier.has_protected_dns() || run.applier.stop_pending());
        if protected {
            if let Some(run) = eng.core.as_mut() {
                if let Err(error) = crate::core::process::stop_confirmed(run.handle.as_mut()).await {
                    run.applier.mark_stop_pending();
                    self.status.lock().unwrap().last_apply = Some(ApplyOutcome::StopUnconfirmed { error: error.to_string() });
                    self.emit_status();
                    return false;
                }
            }
        }
        self.drop_core_inner(eng, protected).await;
        true
    }

    async fn drop_core_inner(&self, eng: &mut Engine, confirmed_stopped: bool) {
        if let Some(mut run) = eng.core.take() {
            run.log_stream.abort();
            if !confirmed_stopped {
              if let Err(e) = run.handle.stop().await {
                if run.service.is_some() {
                    // Losing the pipe can precede the service reclaiming its job.
                    eng.retiring_controller = Some((run.controller_port,run.pid));
                } else {
                    eprintln!("runtime: stopping mihomo failed: {e}");
                }
              }
            }
        }
        {
            let mut live = self.live.lock().unwrap();
            live.api = None;
            live.tun_rules.clear();
            live.delay_generation += 1;
            live.traffic_generation += 1;
            live.name_to_id.clear();
            live.route_names_applied = RouteNames::default();
            live.route_names_observed = RouteNames::default();
            live.route_names_pending = None;
            live.route_names = Arc::default();
            live.route_names_since = None;
            live.route_names_updating = false;
            live.route_names_revision += 1;
            let totals = self.traffic.lock().unwrap().totals.clone();
            self.publish_traffic(
                TrafficTick {
                    totals,
                    ..TrafficTick::default()
                },
                false,
            );
        }
        {
            // A new process logs every login state afresh.
            let mut ts = self.tailscale.lock().unwrap();
            ts.generation += 1;
            ts.tracker.reset();
            ts.exit_retrying.clear();
            let mut st = self.status.lock().unwrap();
            st.effective_listeners.clear();
            st.tun_mode = TunMode::Off;
            st.tun_app_count = 0;
            for result in st.delays.0.values_mut() { result.stale = true; }
            st.tailscale.clear();
            st.tailscale_exit_errors.clear();
            st.tailscale_exit_retrying.clear();
        }
    }

    /// Feeds one core log line from the log task of `generation`; updates the
    /// status and emits when a login state changed.
    fn on_core_log(self: &Arc<Self>, generation: u64, line: &str) {
        let heal = {
            let mut ts = self.tailscale.lock().unwrap();
            if ts.generation != generation {
                return;
            }
            let before = ts.tracker.exit_errors();
            if !ts.tracker.on_log_line(line) {
                return;
            }
            let mut heal = false;
            for name in ts.tracker.exit_errors().into_keys().filter(|n| !before.contains_key(n)) {
                let used = ts.exit_retries.get(&name).copied().unwrap_or(0);
                if used < EXIT_NODE_MAX_RETRIES {
                    ts.exit_retries.insert(name.clone(), used + 1);
                    ts.exit_retrying.insert(name, used + 1);
                    heal = true;
                }
            }
            sync_tailscale(&ts, &mut self.status.lock().unwrap());
            heal
        };
        self.emit_status();
        if heal {
            self.schedule_exit_node_retry();
        }
    }

    /// Reloads the config shortly (once for every failure reported meanwhile).
    fn schedule_exit_node_retry(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(EXIT_NODE_RETRY_DELAY).await;
            let mut eng = me.engine.lock().await;
            {
                let mut ts = me.tailscale.lock().unwrap();
                if ts.exit_retrying.is_empty() {
                    return; // An earlier scheduled retry covered it.
                }
                ts.exit_retrying.clear();
                ts.healing = true;
                sync_tailscale(&ts, &mut me.status.lock().unwrap());
            }
            if !me.is_shut_down() && eng.core.is_some() {
                eprintln!("runtime: a Tailscale exit node was not applied; reloading to restart the instance");
                me.apply(&mut eng).await;
            }
            me.tailscale.lock().unwrap().healing = false;
            me.emit_status();
        });
    }

    /// Forgets automatic retries, e.g. before a reload the user asked for.
    fn reset_exit_node_retries(&self) {
        let mut ts = self.tailscale.lock().unwrap();
        if ts.healing {
            return;
        }
        ts.exit_retries.clear();
        ts.exit_retrying.clear();
        sync_tailscale(&ts, &mut self.status.lock().unwrap());
    }

    /// Forgets login states of Tailscale nodes no longer in the config.
    fn retain_tailscale(&self, names: &[String]) {
        let mut ts = self.tailscale.lock().unwrap();
        if ts.tracker.retain(names) {
            sync_tailscale(&ts, &mut self.status.lock().unwrap());
        }
    }

    /// (Re)starts mihomo: fresh secret, empty config, launch, wait for the
    /// API, fresh Applier, then apply the latest model.
    async fn start_core(self: &Arc<Self>, eng: &mut Engine) -> Result<(), BackendError> {
        if self.is_shut_down() {
            return Err(ErrorCode::ShuttingDown.into());
        }
        // When either the current or the requested config protects DNS,
        // do not replace the process until the OS confirms the old one is
        // gone. On failure keep its handle/plan for diagnostics and retry.
        let protected = eng.model.settings.dns_protection.enabled
            || eng.core.as_ref().is_some_and(|run| run.applier.has_protected_dns() || run.applier.stop_pending());
        let mut confirmed_stopped = false;
        if protected {
            if let Some(run) = eng.core.as_mut() {
                if let Err(e) = crate::core::process::stop_confirmed(run.handle.as_mut()).await {
                    let error = format!("previous core stop is unconfirmed; DNS changes not applied: {e}");
                    eprintln!("runtime: {error}");
                    run.applier.mark_stop_pending();
                    let error = BackendError::detail(ErrorCode::CoreStartFailed, error);
                    self.status.lock().unwrap().last_apply = Some(ApplyOutcome::StopUnconfirmed { error: error.to_string() });
                    self.emit_status();
                    return Err(error);
                }
                confirmed_stopped = true;
            }
        }
        self.drop_core_inner(eng, confirmed_stopped).await;
        self.set_core_state(CoreState::Starting);
        let res = self.launch_core(eng).await;
        match &res {
            Ok(()) => {
                {
                    let mut st = self.status.lock().unwrap();
                    set_core(&mut st, CoreState::Running);
                    st.core_stop_reason = None;
                    if self.controller_port_busy.swap(false, Ordering::Relaxed) {
                        st.startup_error = None;
                    }
                }
                // A fresh core has no connections, so `uncut` here is moot.
                let applied = self.apply_once(eng).await;
                debug_assert!(applied.is_ok(), "a fresh core cannot need a DNS restart");
            }
            Err(e) => {
                eprintln!("runtime: {e}");
                self.set_core_state(CoreState::Crashed { exit_code: None });
            }
        }
        res
    }

    async fn resolve_listening_owners(
        &self,
        service: Option<&Arc<dyn CoreChannel>>,
        ports: &[u16],
    ) -> (HashMap<u16, u32>, bool) {
        if let Some(ch) = service {
            if let Ok(owners) = ch.listening_owners(ports).await {
                return (owners, true);
            }
        }
        (self.ports.listening_owners_immediate(ports), false)
    }

    pub(super) async fn port_owned_by(
        &self,
        port: u16,
        pid: u32,
        service: Option<&Arc<dyn CoreChannel>>,
    ) -> bool {
        if let Some(ch) = service {
            match ch.listening_owners(&[port]).await {
                Ok(owners) => return owners.get(&port) == Some(&pid),
                Err(_) => return false,
            }
        }
        self.ports.listening_owners(&[port]).get(&port) == Some(&pid)
    }

    async fn restart_and_outcome(self: &Arc<Self>, eng: &mut Engine) -> ApplyOutcome {
        match self.start_core(eng).await {
            Ok(()) => self.status.lock().unwrap().last_apply.clone().unwrap_or_else(core_not_running),
            Err(error) if eng.core.as_ref().is_some_and(|r| r.applier.stop_pending()) => ApplyOutcome::StopUnconfirmed { error: error.to_string() },
            Err(error) if eng.core.is_some() => ApplyOutcome::FailedKeptPrevious { error: error.to_string() },
            Err(error) => ApplyOutcome::NotRunning { start_error: Some(error.to_string()) },
        }
    }

    async fn launch_core(self: &Arc<Self>, eng: &mut Engine) -> Result<(), BackendError> {
        if let Some((port, pid)) = eng.retiring_controller {
            let deadline = Instant::now() + READY_TIMEOUT;
            loop {
                let current_service = self.service.lock().unwrap().clone();
                let (owners, from_service) = self
                    .resolve_listening_owners(current_service.as_ref(), &[port])
                    .await;
                let still_held = match owners.get(&port) {
                    Some(&owner) => owner == pid || (!from_service && owner == 0),
                    None => false,
                };
                if !still_held {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(ErrorCode::CoreWaitingPortRelease.into());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            eng.retiring_controller = None;
        }
        let port = eng.model.settings.controller_port;
        let config = self.store.config_path();
        let service = self.service.lock().unwrap().clone();
        use host::{CoreHost, LocalCoreHost, ServiceCoreHost, StartedCore};
        let mut started = match &service {
            Some(channel) => ServiceCoreHost(channel.clone())
                .start(port, &config)
                .await
                .map_err(|e| BackendError::detail(ErrorCode::CoreStartFailed, e))?,
            None => LocalCoreHost {
                launcher: (self.launcher_for)(&eng.model.settings),
            }
            .start(port, &config)
            .await
            .map_err(|e| BackendError::detail(ErrorCode::CoreStartFailed, e))?,
        };
        let pid = started.handle.pid();
        // Never talk to a controller we do not own (it could be another
        // app's mihomo without a secret): wait until our child holds the port.
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let owners = match &service {
                Some(channel) => match channel.listening_owners(&[port]).await {
                    Ok(map) => map,
                    Err(e) => {
                        let _ = started.handle.stop().await;
                        return Err(BackendError::detail(ErrorCode::CoreStartFailed, e));
                    }
                },
                None => self.ports.listening_owners(&[port]),
            };
            match owners.get(&port) {
                Some(&owner) if owner != pid => {
                    let _ = started.handle.stop().await;
                    let err = BackendError::params(
                        ErrorCode::ControllerPortBusy,
                        [("port", port.to_string())],
                    );
                    self.status.lock().unwrap().startup_error = Some(err.clone());
                    self.controller_port_busy.store(true, Ordering::Relaxed);
                    return Err(err);
                }
                Some(_) => break,
                None if Instant::now() >= deadline => {
                    let _ = started.handle.stop().await;
                    return Err(BackendError::params(
                        ErrorCode::CorePortListenTimeout,
                        [("port", port.to_string())],
                    ));
                }
                None => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        let api = started.controller(port, &self.api_for);
        let StartedCore { mut handle, secret, managed } = started;
        let left = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(1));
        let version = match wait_ready(api.as_ref(), left).await {
            Ok(version) => version,
            Err(e) => {
                let _ = handle.stop().await;
                return Err(BackendError::detail(ErrorCode::CoreReadyTimeout, e.to_string()));
            }
        };
        if !version.is_empty() {
            self.status.lock().unwrap().core_version = Some(version);
        }
        // Subscribed before the first apply, so the Tailscale prewarm's log
        // lines are seen.
        let generation = self.tailscale.lock().unwrap().generation;
        let log_stream = tokio::spawn(tasks::log_stream(self.clone(), api.clone(), generation));
        {
            let mut live = self.live.lock().unwrap();
            live.api = Some(api.clone());
            live.managed = managed;
        }
        eng.core = Some(CoreRun {
            controller_port: port,
            service: service.clone(),
            handle,
            secret,
            pid,
            applier: Applier::new(api, self.ports.clone(), config).with_service(service),
            started: Instant::now(),
            log_stream,
        });
        Ok(())
    }

    fn outbound_nics(&self) -> Vec<NetInterface> {
        self.nics
            .list()
            .into_iter()
            .filter(|n| !n.is_own_tun())
            .collect()
    }

    /// evaluate → generate → apply (when a core runs) → update status → emit.
    /// `None` when no core is running (health and interfaces still update).
    /// After a successful reload the Tailscale instances are prewarmed.
    async fn apply_once(self: &Arc<Self>, eng: &mut Engine) -> Result<Option<ApplyOutcome>, RestartDnsCore> {
        let nics = self.outbound_nics();
        let Engine {
            model,
            core,
            alloc,
            user_tun,
            dns_settings_pending,
            ..
        } = eng;
        let health = evaluate(model, &nics);
        self.update_delay_contexts(delay_fingerprints(model, &health, &nics));
        let fetch = fetch_listener_ports(model, alloc);
        let tailscales = emitted_tailscale_names(model, &nics);
        let outcome = match core.as_mut() {
            Some(run) => {
                let mut generated = generate_for_capture(
                    &GenInput {
                        model,
                        health: &health,
                        secret: &run.secret,
                        fetch_listeners: &fetch,
                        nics: &nics,
                    },
                    TunMode::effective(model, user_tun.as_ref(), run.service.is_some()),
                );
                if run.applier.requires_dns_restart(generated.protected_dns_fingerprint) {
                    return Err(RestartDnsCore);
                }
                let plan = generated.plan.clone();
                let next_route_names = std::mem::take(&mut generated.route_names);
                let resumed_after_cancellation = {
                    let mut live = self.live.lock().unwrap();
                    // Normal returns take the pending entry below. If one is
                    // left, the prior caller was cancelled after it may have
                    // installed the candidate; do not trust reused aliases.
                    let abandoned = live.route_names_pending.replace(next_route_names);
                    let resumed = abandoned.is_some();
                    if let Some(abandoned) = abandoned {
                        live.route_names_observed.merge(abandoned);
                    }
                    if resumed || live.route_names_pending.as_ref() != Some(&live.route_names_applied) {
                        live.route_names_updating = true;
                        live.route_names_revision += 1;
                    }
                    resumed
                };
                let CoreRun {
                    handle,
                    applier,
                    secret,
                    pid,
                    ..
                } = run;
                let out = applier
                    .apply(generated, model.settings.controller_port, secret, *pid, async || {
                        crate::core::process::stop_confirmed(handle.as_mut()).await
                    })
                    .await;
                if !matches!(out, ApplyOutcome::Reloaded { .. }) {
                    eprintln!("runtime: applying configuration failed: {out:?}");
                }
                {
                    let mut st = self.status.lock().unwrap();
                    st.effective_listeners = applier.effective_listeners();
                    match &out {
                        ApplyOutcome::Reloaded { .. } => {
                            st.tun_mode = plan.tun_mode.clone();
                            st.tun_app_count = plan.tun_rules.len();
                        }
                        ApplyOutcome::FailedClosed { .. } | ApplyOutcome::FailedCoreStopped { .. } => {
                            st.tun_mode = TunMode::Off;
                            st.tun_app_count = 0;
                        }
                        _ => {}
                    }
                }
                // Keep login states only for nodes in the config mihomo now holds.
                match &out {
                    ApplyOutcome::Reloaded { .. } => self.retain_tailscale(&tailscales),
                    ApplyOutcome::FailedClosed { .. } => self.retain_tailscale(&[]),
                    _ => {}
                }
                let mut live = self.live.lock().unwrap();
                // The engine lock serializes applies and restarts.
                let next_route_names = live.route_names_pending.take().expect("pending route labels");
                match &out {
                    ApplyOutcome::Reloaded { .. } => {
                        live.tun_rules = plan.tun_rules;
                        if live.route_names_updating {
                            live.route_names_observed.merge(next_route_names.clone());
                            live.route_names = Arc::new(next_route_names.unambiguous(&live.route_names_observed));
                            live.route_names_applied = next_route_names;
                            // Allow only records in subsequent whole seconds;
                            // rotation and legacy log formats do not share a
                            // reliable sub-second boundary.
                            live.route_names_since = Some(now_unix());
                        }
                        live.name_to_id = plan
                            .listeners
                            .iter()
                            .map(|(name, l)| (name.clone(), l.id.clone()))
                            .collect();
                    }
                    ApplyOutcome::FailedClosed { .. } | ApplyOutcome::FailedCoreStopped { .. }
                    | ApplyOutcome::StopUnconfirmed { .. } => {
                        if !matches!(out, ApplyOutcome::StopUnconfirmed { .. }) {
                            live.tun_rules.clear();
                            live.name_to_id.clear();
                        }
                        if !matches!(out, ApplyOutcome::FailedCoreStopped { .. }) {
                            // The candidate may have run, and pending dials can
                            // survive fallback. If stopping is unconfirmed we
                            // cannot attribute live traffic to either config.
                            live.route_names_observed.merge(next_route_names);
                        }
                        live.route_names_applied = RouteNames::default();
                        live.route_names = Arc::default();
                        live.route_names_since = None;
                        live.route_names_revision += 1;
                    }
                    ApplyOutcome::FailedKeptPrevious { .. } | ApplyOutcome::NotRunning { .. } => {
                        if resumed_after_cancellation {
                            // A rejection proves the current attempt had no
                            // effect, not that the cancelled one was rejected.
                            live.route_names = Arc::new(live.route_names_applied.unambiguous(&live.route_names_observed));
                            live.route_names_since = Some(now_unix());
                        }
                    }
                }
                live.route_names_updating = false;
                Some(out)
            }
            None => None,
        };

        if matches!(&outcome, Some(ApplyOutcome::Reloaded { .. })) {
            *dns_settings_pending = false;
        }
        if let Some(ApplyOutcome::FailedCoreStopped { .. }) = &outcome {
            // The applier already stopped it; the supervisor restarts it
            // (empty config first) with backoff.
            self.drop_core_inner(eng, true).await;
            let mut st = self.status.lock().unwrap();
            set_core(&mut st, CoreState::Crashed { exit_code: None });
            // Routa stopped it on purpose (fail closed), it did not crash:
            // the reason, not a recovery, describes it until a start reaches
            // Running, including the supervisor's Starting retries.
            st.core_recovering = false;
            st.core_stop_reason = Some(CoreStopReason::FailClosed);
        }
        {
            let mut st = self.status.lock().unwrap();
            st.health = health;
            st.interfaces = nics;
            match &outcome {
                Some(ApplyOutcome::Reloaded { failed_listeners, .. }) => {
                    st.failed_listeners = failed_listeners.clone();
                }
                Some(ApplyOutcome::StopUnconfirmed { .. } | ApplyOutcome::FailedKeptPrevious { .. }) => {}
                _ => st.failed_listeners.clear(),
            }
            if let Some(o) = &outcome {
                st.last_apply = Some(o.clone());
            }
        }
        self.emit_status();
        if matches!(outcome, Some(ApplyOutcome::Reloaded { .. })) {
            self.prewarm_tailscales(tailscales);
        }
        Ok(outcome)
    }

    /// mihomo recreates each Tailscale instance lazily on its first dial
    /// after a reload, so new connections would fail for a few seconds: dial
    /// them now with a delay call. Fire-and-forget; the results (typically a
    /// cold-start timeout) are not measurements, so they stay out of the DelayBook.
    fn prewarm_tailscales(self: &Arc<Self>, names: Vec<String>) {
        if names.is_empty() {
            return;
        }
        let api = self.live.lock().unwrap().api.clone();
        let Some(api) = api.filter(|_| !self.is_shut_down()) else {
            return;
        };
        let url = self.model.lock().unwrap().settings.delay_test_url.clone();
        tokio::spawn(async move {
            test_many(api.as_ref(), &names, &url, DEFAULT_CONCURRENCY, DEFAULT_TIMEOUT_MS).await;
        });
    }

    /// `apply_once`, escalating to a core restart when connections that must
    /// not continue could not be cut (a restart drops every connection).
    async fn apply(self: &Arc<Self>, eng: &mut Engine) -> ApplyOutcome {
        self.reset_exit_node_retries();
        match self.apply_once(eng).await {
            Ok(Some(out)) => {
                if uncut(&out) > 0 {
                    eprintln!(
                        "runtime: {} connection(s) could not be cut; restarting mihomo",
                        uncut(&out)
                    );
                    let _ = self.start_core(eng).await;
                }
                out
            }
            Ok(None) => core_not_running(),
            Err(RestartDnsCore) => self.restart_and_outcome(eng).await,
        }
    }

    /// Fetches one subscription (fallback through its exit's internal
    /// listener when that exit is healthy), records the result, saves, and
    /// re-applies when the nodes changed. `None` if the subscription is gone.
    async fn update_one_subscription(self: &Arc<Self>, id: &SubscriptionId) -> Option<FetchResult> {
        if self.is_shut_down() {
            return Some(FetchResult::Failed {
                reason: ErrorCode::ShuttingDown.into(),
            });
        }
        let (sub, candidate) = {
            let mut eng = self.engine.lock().await;
            let sub = eng.model.subscriptions.iter().find(|s| &s.id == id)?.clone();
            let core_info = eng.core.as_ref().map(|c| (c.pid, c.service.clone()));
            let Engine { model, alloc, .. } = &mut *eng;
            let fetch = fetch_listener_ports(model, alloc);
            let st = self.status.lock().unwrap();
            let candidate = sub.fallback_exit.as_ref().and_then(|exit| {
                if sub
                    .fallback_listener
                    .as_ref()
                    .is_some_and(|id| !st.effective_listeners.contains(id))
                {
                    return None;
                }
                let ok = st.health.exits.get(exit).is_some_and(|h| h.status == ExitStatus::Ok);
                let (pid, svc) = core_info.filter(|_| ok)?;
                let port = fetch.iter().find(|(e, _)| e == exit).map(|(_, p)| *p)?;
                Some((port, pid, svc))
            });
            (sub, candidate)
        };
        let port = match candidate {
            Some((port, pid, svc)) => {
                // The URL carries the subscription token: only hand it to a
                // port our own mihomo listens on.
                let owned = self.port_owned_by(port, pid, svc.as_ref()).await;
                if !owned {
                    eprintln!("runtime: fetch port {port} is not held by mihomo; skipping the fallback");
                }
                owned.then_some(port)
            }
            None => None,
        };

        let downloaded = download_subscription(&sub, port).await;
        let usage = downloaded.as_ref().ok().and_then(|d| d.usage.clone());
        let via_proxy = downloaded.as_ref().is_ok_and(|d| d.via_proxy);
        let downloaded_ok = downloaded.is_ok();
        let result = match downloaded {
            Ok(d) => self.check_nodes(&sub, d.parsed.nodes).await.map(|nodes| Parsed {
                nodes,
                skipped_tailscale: d.parsed.skipped_tailscale,
            }),
            Err(e) => Err(e),
        };

        let mut eng = self.engine.lock().await;
        if self.is_shut_down() {
            return Some(FetchResult::Failed {
                reason: ErrorCode::ShuttingDown.into(),
            });
        }
        let mut m = eng.model.clone();
        let target = m.subscriptions.iter_mut().find(|s| &s.id == id)?;
        if target.url != sub.url {
            // Edited while the fetch was in flight: the result belongs to the
            // old URL. Record nothing (not even last_updated).
            return Some(FetchResult::Failed {
                reason: ErrorCode::SubscriptionUrlChangedDiscarded.into(),
            });
        }
        let old_nodes = target.nodes.clone();
        crate::subscription::review::initialize_info(target);
        record_result(target, result, now_unix());
        let fetch_result = target.last_result.clone();
        let changed = target.nodes != old_nodes || matches!(fetch_result, Some(FetchResult::Ok { .. })) && target.info.as_ref().and_then(|i| i.history.first()).and_then(|h| h.apply.as_ref()).is_some_and(crate::subscription::review::application_failed);
        if downloaded_ok { target.info.get_or_insert_with(Default::default).usage = usage; }
        let (added, removed) = crate::subscription::review::changes(&old_nodes, &target.nodes);
        // New nodes may invalidate a Select exit's selection.
        normalize(&mut m);
        self.commit_model(&mut eng, m);
        let applied = if changed {
            Some(self.apply(&mut eng).await)
        } else {
            None
        };
        let mut m = eng.model.clone();
        if let Some(target) = m.subscriptions.iter_mut().find(|s| &s.id == id) {
            crate::subscription::review::record(target, fetch_result.clone()?, added, removed, via_proxy, applied, now_unix());
        }
        self.commit_model(&mut eng, m);
        self.emit_status();
        fetch_result
    }

    async fn update_due_subscriptions(self: &Arc<Self>) {
        let subs = self.model.lock().unwrap().subscriptions.clone();
        for id in crate::scheduler::due_subscriptions(&subs, now_unix()) {
            self.update_one_subscription(&id).await;
        }
    }

    fn apply_tun_route_check_result(&self, active: bool, result: &Result<(), BackendError>) {
        let warning = result.as_ref().err();
        let mut status = self.status.lock().unwrap();
        if (status.tun_mode != TunMode::Off) == active && status.tun_route_warning.as_ref() != warning {
            status.tun_route_warning = warning.cloned();
            drop(status);
            self.emit_status();
        }
    }

    fn refresh_tun_routes(&self) -> Result<(), BackendError> {
        let active = self.status.lock().unwrap().tun_mode != TunMode::Off;
        let result = self.nics.check_tun_routes(active);
        self.apply_tun_route_check_result(active, &result);
        result
    }

    async fn refresh_tun_routes_async(self: &Arc<Self>) -> Result<(), BackendError> {
        let active = self.status.lock().unwrap().tun_mode != TunMode::Off;
        let nics = Arc::clone(&self.nics);
        let result = tokio::task::spawn_blocking(move || nics.check_tun_routes(active))
            .await
            .map_err(|e| BackendError::detail(ErrorCode::TunRouteCheckFailed, e.to_string()))?;
        self.apply_tun_route_check_result(active, &result);
        result
    }

    fn check_tun_admission(&self) -> Result<(), BackendError> {
        if self.status.lock().unwrap().tun_mode != TunMode::Off {
            return Ok(());
        }
        self.refresh_tun_routes()
    }

    async fn refresh_interfaces(self: &Arc<Self>) -> bool {
        let mut eng = self.engine.lock().await;
        if self.is_shut_down() {
            return false;
        }
        let current = self.outbound_nics();
        if self.status.lock().unwrap().interfaces == current {
            return false;
        }
        self.apply(&mut eng).await;
        true
    }

    /// Every node proxy plus every healthy exit.
    fn delay_targets(&self) -> Vec<String> {
        let m = self.model.lock().unwrap().clone();
        let st = self.status.lock().unwrap();
        let mut names: Vec<String> = m
            .subscriptions
            .iter()
            .flat_map(|s| s.nodes.iter().map(move |n| node_proxy_name(s, n)))
            .collect();
        names.extend(
            m.exits
                .iter()
                .filter(|e| st.health.exits.get(&e.id).is_some_and(|h| h.status == ExitStatus::Ok))
                .map(|e| e.name.clone()),
        );
        names
    }

    async fn test_delays(&self, names: Vec<String>) -> Vec<(String, DelayResult)> {
        self.test_delays_with(names, DEFAULT_TIMEOUT_MS).await
    }

    async fn test_delays_with(&self, names: Vec<String>, timeout_ms: u32) -> Vec<(String, DelayResult)> {
        // Take the snapshot after any in-flight apply, but release the engine
        // while measuring so node switches remain responsive.
        let (api, versions, generation, url, applied) = {
            let eng = self.engine.lock().await;
            self.sync_delay_contexts(&eng.model);
            let live = self.live.lock().unwrap();
            let applied = matches!(self.status.lock().unwrap().last_apply, Some(ApplyOutcome::Reloaded { .. }));
            (live.api.clone(), live.delay_versions.clone(), live.delay_generation, eng.model.settings.delay_test_url.clone(), applied)
        };
        let Some(api) = api.filter(|_| !self.is_shut_down()) else {
            // No core to test through: report failures, keep the DelayBook.
            return names
                .into_iter()
                .map(|n| (n, DelayResult::failed(DelayError::NoCore, now_unix())))
                .collect();
        };
        let stale = |name: &str, live: &Live, st: &RuntimeStatus| {
            let same_core = live.delay_generation == generation && live.api.as_ref().is_some_and(|now| Arc::ptr_eq(now, &api));
            let current_applied = matches!(st.last_apply, Some(ApplyOutcome::Reloaded { .. }));
            let same_path = live.delay_versions.get(name).copied().unwrap_or(0) == versions.get(name).copied().unwrap_or(0);
            !same_core || !same_path || !applied || !current_applied
        };
        // Record each result as it lands so the page fills in while slow
        // nodes are still timing out; status pushes are throttled.
        let mut last_emit = std::time::Instant::now();
        let mut results = test_many_each(api.as_ref(), &names, &url, DEFAULT_CONCURRENCY, timeout_ms, |name, r| {
            {
                let live = self.live.lock().unwrap();
                let mut st = self.status.lock().unwrap();
                if stale(name, &live, &st) { return; }
                st.delays.record(name.to_string(), r.clone());
            }
            if last_emit.elapsed() >= DELAY_EMIT_EVERY {
                last_emit = std::time::Instant::now();
                self.emit_status();
            }
        })
        .await;
        // Final check with the engine held (contexts synced): the authority.
        // An early record that has gone stale since is marked so.
        {
            let eng = self.engine.lock().await;
            self.sync_delay_contexts(&eng.model);
            let live = self.live.lock().unwrap();
            let mut st = self.status.lock().unwrap();
            for (name, r) in &mut results {
                r.stale = stale(name, &live, &st);
                // A late old-path result must never replace a fresh current one.
                if r.stale {
                    if let Some(early) = st.delays.0.get_mut(name.as_str()).filter(|b| b.tested_at == r.tested_at && b.ms == r.ms && b.error == r.error) {
                        early.stale = true;
                    }
                } else {
                    st.delays.record(name.clone(), r.clone());
                }
            }
        }
        self.emit_status();
        results
    }
}

/// Sets the core state and tracks `core_recovering`: an unexpected stop
/// (`Crashed`) starts a recovery, reaching `Running` or a stop ends it.
fn set_core(st: &mut RuntimeStatus, state: CoreState) {
    match state {
        CoreState::Crashed { .. } => st.core_recovering = true,
        CoreState::Running | CoreState::Stopped => st.core_recovering = false,
        CoreState::Starting => {}
    }
    st.core = state;
}

fn sync_tailscale(ts: &TailscaleTrack, st: &mut RuntimeStatus) {
    st.tailscale = ts.tracker.states();
    st.tailscale_exit_errors = ts.tracker.exit_errors();
    st.tailscale_exit_retrying = ts.exit_retrying.clone();
}

impl Runtime {
    /// Loads persisted state. A corrupt state.json / traffic.json is moved
    /// aside (`*.corrupt-<unix ts>`), the default is used and the problem is
    /// reported in `RuntimeStatus::startup_error`. Does not start anything.
    pub fn new(
        store: Store,
        nics: Arc<dyn InterfaceSource>,
        launcher_for: LauncherFor,
        api_for: ApiFor,
        ports: Arc<dyn PortOwners>,
        events: mpsc::Sender<RuntimeEvent>,
    ) -> Self {
        let mut errors = Vec::new();
        let (mut model, persist_model) =
            load_or_quarantine(store.load_model(), &store.state_path(), &mut errors);
        let before_norm = model.clone();
        normalize(&mut model);
        if persist_model && model != before_norm && validate(&model).is_ok() {
            if let Err(e) = store.save_model(&model) {
                eprintln!("runtime: failed to persist normalized model on startup: {e}");
            }
        }
        let (totals, persist_totals): (TrafficTotals, bool) =
            load_or_quarantine(store.load_totals(), &store.traffic_path(), &mut errors);
        let interfaces = nics.list();
        let status = RuntimeStatus {
            core: CoreState::Stopped,
            core_version: None,
            tun_mode: TunMode::Off,
            tun_app_count: 0,
            tun_route_warning: None,
            last_apply: None,
            health: evaluate(&model, &interfaces),
            delays: DelayBook::default(),
            traffic: None,
            interfaces,
            failed_listeners: Vec::new(),
            effective_listeners: Vec::new(),
            startup_error: BackendError::join(errors),
            save_error: None,
            tailscale: HashMap::new(),
            tailscale_exit_errors: HashMap::new(),
            tailscale_exit_retrying: HashMap::new(),
            core_stop_reason: None,
            core_recovering: false,
            monitor: MonitorStatus::default(),
        };
        let inner = Inner {
            service: Mutex::new(None),
            store,
            nics,
            launcher_for,
            api_for,
            ports,
            events,
            engine: tokio::sync::Mutex::new(Engine {
                model: model.clone(),
                core: None,
                retiring_controller: None,
                supervise: false,
                user_tun: None,
                dns_settings_pending: false,
                alloc: PortAllocator::new(),
            }),
            model: Mutex::new(model),
            status: Mutex::new(status),
            monitor: Mutex::new(MonitorRun::default()),
            live: Mutex::new(Live::default()),
            traffic: Mutex::new(TrafficAggregator::new(totals)),
            tailscale: Mutex::new(TailscaleTrack::default()),
            persist_model,
            persist_totals,
            save_errors: Mutex::new((None, None)),
            shut_down: AtomicBool::new(false),
            controller_port_busy: AtomicBool::new(false),
            tasks: Mutex::new(Vec::new()),
            subscription_undo: Mutex::new(None),
        };
        Self { inner: Arc::new(inner) }
    }

    pub(crate) fn set_core_channel(&self, service: Option<Arc<dyn CoreChannel>>) {
        *self.inner.service.lock().unwrap() = service;
    }
    pub fn core_service_available(&self) -> bool {
        self.inner.service.lock().unwrap().is_some()
    }
    pub(crate) fn applied_app_rules(
        &self,
    ) -> std::collections::BTreeMap<crate::model::ProcessRuleId, crate::procroute::tun::PlannedTunRule>
    {
        self.inner.live.lock().unwrap().tun_rules.clone()
    }
    pub fn has_managed_core(&self) -> bool {
        let live = self.inner.live.lock().unwrap();
        live.api.is_some() && live.managed.is_some()
    }
    pub async fn managed_log_tail(&self) -> Option<Result<String, BackendError>> {
        let core = self.inner.live.lock().unwrap().managed.clone()?;
        Some(
            core.logs(0)
                .await
                .map(|(_, lines)| lines.join("\n"))
                .map_err(|e| BackendError::detail(ErrorCode::ReadCoreLogFailed, e.to_string())),
        )
    }

    /// Starts mihomo (empty config → latest model) and the background tasks.
    /// The tasks run even if the first start fails; the supervisor retries.
    /// After `shutdown` it does nothing and returns an error.
    pub async fn start(&self) -> anyhow::Result<()> {
        let res = {
            let mut eng = self.inner.engine.lock().await;
            if self.inner.is_shut_down() {
                anyhow::bail!(SHUT_DOWN);
            }
            eng.supervise = true;
            if eng.core.is_none() {
                self.inner.start_core(&mut eng).await
            } else {
                Ok(())
            }
        };
        {
            let mut t = self.inner.tasks.lock().unwrap();
            if t.is_empty() {
                *t = tasks::spawn_all(&self.inner);
            }
        }
        res.map_err(anyhow::Error::new)
    }

    /// Stops the background tasks, persists traffic totals, stops mihomo.
    /// Final: later calls do not launch a core or start work.
    pub async fn shutdown(&self) {
        self.inner.shut_down.store(true, Ordering::SeqCst);
        for t in self.inner.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
        let mut eng = self.inner.engine.lock().await;
        eng.supervise = false;
        self.inner.save_totals();
        if self.inner.drop_core(&mut eng).await {
            self.inner.set_core_state(CoreState::Stopped);
        }
    }

    /// Persist UI-only preferences without a reload. Core parameters and
    /// changes to the enabled DNS diversion policy take the apply path.
    /// Keep OS autostart and persistence failures observable to the caller.
    pub async fn save_settings(
        &self,
        mut settings: Settings,
        set_autostart: impl Fn(bool) -> Result<(), String>,
    ) -> Result<ApplyOutcome, SettingsSaveError> {
        let mut eng = self.inner.engine.lock().await;
        if self.inner.is_shut_down() {
            return Err(SettingsSaveError::Operation(SettingsOpError::ShuttingDown));
        }
        settings.core_path = None;
        let old_autostart = eng.model.settings.autostart;
        let autostart_changed = settings.autostart != old_autostart;
        let restart_needed = settings.controller_port != eng.model.settings.controller_port
            || settings.core_path != eng.model.settings.core_path;
        let dns_changed = settings.dns_mode != eng.model.settings.dns_mode;
        let managed = eng.core.as_ref().is_some_and(|r| r.service.is_some());
        let tun_enabled = TunMode::effective(&eng.model, eng.user_tun.as_ref(), managed) != TunMode::Off;
        let old_settings = &eng.model.settings;
        let was_protected = old_settings.dns_protection.enabled
            || eng.core.as_ref().is_some_and(|run| run.applier.has_protected_dns());
        let policy_changed = settings.dns_protection != old_settings.dns_protection
            && (settings.dns_protection.enabled || old_settings.dns_protection.enabled);
        let retry_policy = eng.dns_settings_pending || ((settings.dns_protection.enabled || was_protected)
            && matches!(&self.inner.status.lock().unwrap().last_apply,
                Some(ApplyOutcome::StopUnconfirmed { .. } | ApplyOutcome::FailedKeptPrevious { .. } | ApplyOutcome::FailedClosed { .. }
                    | ApplyOutcome::FailedCoreStopped { .. } | ApplyOutcome::NotRunning { .. })));
        let old = &old_settings.dns_protection;
        let new = &settings.dns_protection;
        let active = |p: &crate::model::DnsProtection, mode: crate::model::DnsMode|
            p.enabled && (!tun_enabled || (p.tun_fake_ip && mode == crate::model::DnsMode::FakeIp));
        let mut old_for_mode = old.clone();
        if !tun_enabled { old_for_mode.tun_fake_ip = new.tun_fake_ip; }
        let affected = active(old, old_settings.dns_mode) || active(new, settings.dns_mode);
        let apply_policy = (affected && (&old_for_mode != new || retry_policy)) || eng.dns_settings_pending;
        let core_changed = restart_needed || (dns_changed && tun_enabled) || apply_policy;
        let mut model = eng.model.clone();
        model.settings = settings;
        normalize(&mut model);
        validate(&model).map_err(SettingsSaveError::Validation)?;
        validate_dns_exit_change(&eng.model, &model).map_err(SettingsSaveError::Validation)?;
        if core_changed || policy_changed {
            self.inner.check_model(&mut eng, &model).await.map_err(SettingsSaveError::Validation)?;
        }
        if autostart_changed {
            set_autostart(model.settings.autostart).map_err(|_| {
                SettingsSaveError::Operation(SettingsOpError::AutostartFailed)
            })?;
        }
        if self.inner.persist_model {
            let result = self.inner.store.save_model(&model);
            let failed = result.is_err();
            self.inner.note_save(true, result);
            if failed {
                let rollback_failed = autostart_changed && set_autostart(old_autostart).is_err();
                return Err(SettingsSaveError::Operation(if rollback_failed {
                    SettingsOpError::WriteAndRollbackFailed
                } else {
                    SettingsOpError::WriteFailed
                }));
            }
        }
        *self.inner.model.lock().unwrap() = model.clone();
        eng.model = model;
        eng.dns_settings_pending |= apply_policy;
        self.inner.sync_delay_contexts(&eng.model);
        if !core_changed {
            self.inner.emit_status();
            return Ok(ApplyOutcome::Reloaded { cut: 0, uncut: 0, failed_listeners: vec![] });
        }
        if (restart_needed || (apply_policy && eng.core.is_none())) && eng.supervise {
            return Ok(self.inner.restart_and_outcome(&mut eng).await);
        }
        Ok(self.inner.apply(&mut eng).await)
    }

    /// clone → f → validate → `mihomo -t` → save → evaluate → generate → apply.
    /// A changed controller port or core path restarts a supervised core
    /// instead (the restart applies the new model).
    /// Validation errors (including a config mihomo rejects) leave everything
    /// untouched. After `shutdown` nothing
    /// is saved or applied and `FailedCoreStopped` is returned.
    pub async fn mutate(&self, f: impl FnOnce(&mut Model)) -> Result<ApplyOutcome, Vec<ValidationError>> {
        self.mutate_with(|m| {
            f(m);
            Ok(())
        })
        .await
        .map(|(outcome, ())| outcome)
    }

    /// Like `mutate`, but `f` may reject the change (nothing is saved) and
    /// hand a value back, computed against the model it actually edited.
    pub async fn mutate_with<R>(
        &self,
        f: impl FnOnce(&mut Model) -> Result<R, Vec<ValidationError>>,
    ) -> Result<(ApplyOutcome, R), Vec<ValidationError>> {
        let mut eng = self.inner.engine.lock().await;
        if self.inner.is_shut_down() {
            return Ok((
                ApplyOutcome::FailedCoreStopped {
                    error: SHUT_DOWN.into(),
                },
                f(&mut eng.model.clone())?,
            ));
        }
        let mut m = eng.model.clone();
        let r = f(&mut m)?;
        normalize(&mut m);
        validate(&m)?;
        Ok((self.inner.check_commit_apply(&mut eng, m).await?, r))
    }

    /// Validate and persist the edit. Reload when listeners, exits or active TUN
    /// rules change. Edits to display names and learned paths only update the model.
    pub async fn mutate_process_routing(
        &self,
        f: impl FnOnce(&mut ProcessRouting),
    ) -> Result<Option<ApplyOutcome>, Vec<ValidationError>> {
        let mut eng = self.inner.engine.lock().await;
        if self.inner.is_shut_down() {
            return Ok(None);
        }
        let mut m = eng.model.clone();
        f(&mut m.process_routing);
        let interfaces = self.status().interfaces;
        for rule in &mut m.process_routing.rules {
            rule.interface_name = rule.interface.as_ref().and_then(|guid| {
                interfaces.iter().find(|nic| &nic.guid == guid).map(|nic| nic.mihomo_name.clone())
                    .or_else(|| eng.model.process_routing.rules.iter()
                        .find(|old| old.id == rule.id && old.interface.as_ref() == Some(guid))
                        .and_then(|old| old.interface_name.clone()))
            });
        }
        normalize(&mut m);
        let mut errors = validate_forbidden_exes(&m.process_routing, &self.inner.forbidden_exes(&m.settings))
            .err()
            .unwrap_or_default();
        errors.extend(validate(&m).err().unwrap_or_default());
        for rule in &m.process_routing.rules {
            if eng.model.process_routing.rules.iter().any(|old|
                old.id == rule.id && old.target == rule.target && old.interface == rule.interface
            ) {
                continue;
            }
            let Some(crate::model::RuleTarget::Node(target)) = &rule.target else { continue };
            if let Some(crate::model::Resolved::Tailscale { node, opts }) = crate::model::resolve(&m, target) {
                if !opts.permits_rule_interface(rule.interface.as_ref()) {
                    errors.push(ValidationError::RuleInterfaceMismatch {
                        rule: crate::model::validate::process_rule_label(rule),
                        node: node.name.clone(),
                    });
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if m.process_routing.requests_auto_tun() && !eng.model.process_routing.requests_auto_tun() {
            self.inner.check_tun_admission().map_err(|err| {
                let (conflicts, detail) = if err.code == ErrorCode::TunRouteConflict {
                    let list = err
                        .params
                        .get("adapters")
                        .map(|s| s.split(", ").filter(|v| !v.is_empty()).map(str::to_owned).collect())
                        .unwrap_or_default();
                    (list, err.detail)
                } else {
                    (Vec::new(), err.detail.clone().or_else(|| Some(err.to_string())))
                };
                vec![ValidationError::TunUnavailable { conflicts, detail }]
            })?;
        }
        let tun_rules_changed = eng.core.as_ref().is_some_and(|run| run.service.is_some())
            && crate::procroute::tun::rules_signature(&eng.model)
                != crate::procroute::tun::rules_signature(&m);
        let outcome = if m.listeners != eng.model.listeners || m.exits != eng.model.exits || tun_rules_changed {
            Some(self.inner.check_commit_apply(&mut eng, m).await?)
        } else {
            self.inner.commit_model(&mut eng, m);
            None
        };
        self.inner.emit_status();
        Ok(outcome)
    }

    /// Re-lists adapters; on any change re-evaluates and re-applies.
    pub async fn refresh_interfaces(&self) -> bool {
        self.inner.refresh_interfaces().await
    }

    /// (Re)starts mihomo with the latest model and re-enables supervision.
    pub async fn restart_core(&self) {
        let mut eng = self.inner.engine.lock().await;
        if self.inner.is_shut_down() {
            return;
        }
        eng.supervise = true;
        // Asked for by the user: not a recovery and no longer a stop,
        // whatever happened before.
        {
            let mut st = self.inner.status.lock().unwrap();
            st.core_recovering = false;
            st.core_stop_reason = None;
        }
        let _ = self.inner.start_core(&mut eng).await;
    }

    /// Stops mihomo; the supervisor leaves it stopped until `restart_core`/`start`.
    pub async fn stop_core(&self) {
        let mut eng = self.inner.engine.lock().await;
        eng.supervise = false;
        if !self.inner.drop_core(&mut eng).await { return; }
        {
            let mut st = self.inner.status.lock().unwrap();
            st.failed_listeners.clear();
            st.core_stop_reason = Some(CoreStopReason::User);
        }
        self.inner.set_core_state(CoreState::Stopped);
    }

    /// Change TUN under the same engine lock used by config edits and restarts.
    pub async fn set_tun_exit(&self, target: Option<ExitId>) -> Result<(), BackendError> {
        let mut eng = self.inner.engine.lock().await;
        if self.inner.is_shut_down() {
            return Err(ErrorCode::ShuttingDown.into());
        }
        if let Some(id) = &target {
            self.inner.check_tun_admission()?;
            if !eng.core.as_ref().is_some_and(|run| run.service.is_some()) {
                return Err(ErrorCode::TunServiceNotHostingCore.into());
            }
            if !self
                .status()
                .health
                .exits
                .get(id)
                .is_some_and(|h| h.status == crate::model::health::ExitStatus::Ok)
            {
                return Err(ErrorCode::TunExitUnavailable.into());
            }
        }
        let old = eng.user_tun.clone();
        if target.is_none() && eng.core.is_none() {
            eng.user_tun = None;
            return Ok(());
        }
        eng.user_tun = target;
        let outcome = self.inner.apply(&mut eng).await;
        // Listener bind errors are reported separately and do not affect the applied TUN exit.
        if !matches!(&outcome, ApplyOutcome::Reloaded { uncut: 0, .. }) {
            eng.user_tun = old;
            if eng.core.is_none() && eng.supervise && eng.model.settings.dns_protection.enabled {
                let _ = self.inner.start_core(&mut eng).await;
            } else {
                let _ = self.inner.apply(&mut eng).await;
            }
            return Err(BackendError::detail(
                ErrorCode::TunApplyFailed,
                format!("{outcome:?}"),
            ));
        }
        Ok(())
    }

    pub fn check_tun_admission(&self) -> Result<(), BackendError> {
        self.inner.check_tun_admission()
    }

    pub fn managed_tun_ready(&self) -> bool {
        let active = {
            let st = self.inner.status.lock().unwrap();
            st.core == CoreState::Running && st.tun_mode != TunMode::Off
        };
        active && self.has_managed_core() && self.tun_adapter_ready()
    }

    pub fn tun_adapter_ready(&self) -> bool {
        self.inner.nics.list().iter().any(|n| {
            n.is_up
                && (routa_procsvc_proto::is_routa_tun_device(&n.friendly_name)
                    || routa_procsvc_proto::is_routa_tun_device(&n.mihomo_name))
        })
    }

    pub fn status(&self) -> RuntimeStatus {
        self.inner.status.lock().unwrap().clone()
    }

    pub async fn connection_details(&self) -> Result<Vec<ConnectionInfo>, BackendError> {
        let (api, names, revision) = {
            let live = self.inner.live.lock().unwrap();
            if live.route_names_updating {
                return Err(ErrorCode::ProxyConfigUpdatedRetry.into());
            }
            (live.api.clone().ok_or(ErrorCode::CoreNotRunning)?, live.route_names.clone(), live.route_names_revision)
        };
        let snapshot = api
            .connections()
            .await
            .map_err(|e| BackendError::detail(ErrorCode::OperationFailed, e.to_string()))?;
        {
            let live = self.inner.live.lock().unwrap();
            if !live.api.as_ref().is_some_and(|now| Arc::ptr_eq(now, &api)) || live.route_names_revision != revision || live.route_names_updating {
                return Err(ErrorCode::ProxyConfigUpdatedRetry.into());
            }
        }
        Ok(snapshot.connections.into_iter().map(|c| connection_info(c, &names)).collect())
    }

    pub fn core_log_snapshot(&self, text: String) -> CoreLogSnapshot {
        let (names, labels_since) = {
            let live = self.inner.live.lock().unwrap();
            if live.route_names_updating { (Arc::default(), None) }
            else { (live.route_names.clone(), live.route_names_since) }
        };
        let (routes, leaves) = names.logs();
        CoreLogSnapshot { text, routes, leaves, unlabelled: names.unlabelled(), labels_since }
    }

    pub async fn connections_snapshot(&self) -> Option<crate::core::api::ConnectionsSnapshot> {
        let api = self.inner.live.lock().unwrap().api.clone()?;
        api.connections().await.ok()
    }

    pub async fn close_connection(&self, id: &str) -> Result<(), BackendError> {
        let api = self
            .inner
            .live
            .lock()
            .unwrap()
            .api
            .clone()
            .ok_or(ErrorCode::CoreNotRunning)?;
        api.close_connection(id)
            .await
            .map_err(|e| BackendError::detail(ErrorCode::OperationFailed, e.to_string()))
    }

    pub async fn close_all_connections(&self) -> Result<(), BackendError> {
        let api = self
            .inner
            .live
            .lock()
            .unwrap()
            .api
            .clone()
            .ok_or(ErrorCode::CoreNotRunning)?;
        api.close_all_connections()
            .await
            .map_err(|e| BackendError::detail(ErrorCode::OperationFailed, e.to_string()))
    }

    /// Directory holding mihomo's working files (config.yaml, mihomo.log).
    pub fn core_workdir(&self) -> std::path::PathBuf {
        self.inner.store.core_workdir()
    }

    pub fn model(&self) -> Model {
        self.inner.model.lock().unwrap().clone()
    }

    /// Fetches one subscription now (regardless of its schedule).
    pub async fn refresh_subscription(&self, id: SubscriptionId) -> FetchResult {
        self.inner
            .update_one_subscription(&id)
            .await
            .unwrap_or_else(|| FetchResult::Failed {
                reason: ErrorCode::SubscriptionNotFound.into(),
            })
    }

    /// One pass of the subscription scheduler (normally run every 60 s).
    pub async fn update_due_subscriptions(&self) {
        self.inner.update_due_subscriptions().await;
    }

    /// Tests `names` through mihomo and records the results in `status().delays`.
    /// Without a running core every result is `ms: None` and nothing is recorded.
    pub async fn test_delays(&self, names: Vec<String>) -> Vec<(String, DelayResult)> {
        self.inner.test_delays(names).await
    }

    /// Nodes the listeners and process rules use now: the default monitor members.
    pub fn monitor_in_use_nodes(&self) -> crate::monitor::InUseNodes {
        crate::monitor::in_use_nodes(&self.inner.model.lock().unwrap())
    }

    /// Asks the node monitor to run a round now (ignoring the interval).
    pub fn monitor_probe_now(&self) {
        self.inner.monitor.lock().unwrap().force = true;
    }

    /// Reloads the config so every Tailscale instance restarts and applies
    /// its exit node again, with a fresh budget of automatic retries.
    pub async fn retry_tailscale_exit_nodes(&self) -> ApplyOutcome {
        let mut eng = self.inner.engine.lock().await;
        if self.inner.is_shut_down() {
            return ApplyOutcome::FailedCoreStopped {
                error: SHUT_DOWN.into(),
            };
        }
        self.inner.apply(&mut eng).await
    }

    /// Exit name -> the member mihomo currently uses for it. Names mihomo
    /// does not know (or that are not groups) are omitted; empty without a core.
    pub async fn group_now(&self, names: Vec<String>) -> HashMap<String, String> {
        let api = self.inner.live.lock().unwrap().api.clone();
        let Some(api) = api.filter(|_| !self.inner.is_shut_down()) else {
            return HashMap::new();
        };
        let mut out = HashMap::new();
        for name in names {
            match api.proxy_now(&name).await {
                Ok(Some(now)) => {
                    out.insert(name, now);
                }
                Ok(None) => {}
                Err(e) => eprintln!("runtime: reading {name} current member failed: {e}"),
            }
        }
        out
    }

    /// Zeroes the cumulative traffic totals and persists that.
    pub async fn reset_traffic(&self) {
        {
            let mut live = self.inner.live.lock().unwrap();
            live.traffic_generation += 1;
            let totals = {
                let mut t = self.inner.traffic.lock().unwrap();
                t.reset();
                t.totals.clone()
            };
            let mut tick = self.inner.status.lock().unwrap().traffic.clone().unwrap_or_default();
            tick.totals = totals;
            self.inner.publish_traffic(tick, false);
        }
        self.inner.save_totals();
        self.inner.emit_status();
    }
}

#[cfg(test)]
mod tests;
