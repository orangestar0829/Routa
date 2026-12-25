use std::collections::VecDeque;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::mpsc;

use super::*;
use crate::core::api::{Conn, ConnMeta, ConnectionsSnapshot, MihomoApi};
use crate::core::apply::ApplyOutcome;
use crate::core::fake::FakeApi;
use crate::core::ports::FakePortOwners;
use crate::core::process::{CheckError, CoreHandleLike, CoreLauncher, CoreState};
use crate::model::health::ListenerStatus;
use crate::model::*;
use crate::netif::{FakeInterfaces, NetInterface};
use crate::stats::traffic::Rate;
use crate::store::{Bytes, Store};

const PID: u32 = 4242;

#[tokio::test]
async fn desktop_initialization_creates_one_loopback_listener_and_keeps_its_identity() {
    let h=harness_with(None, |_|{});
    let ui=crate::desktop::Desktop::open(h.data.clone()).unwrap();
    ui.initialize(&h.rt).await.unwrap();
    let first=ui.state(&h.rt).preferences;
    ui.initialize(&h.rt).await.unwrap();
    let second=ui.state(&h.rt).preferences;
    assert_eq!(first.listener_id,second.listener_id);
    assert_eq!(h.rt.model().listeners.len(),1);
    let l=h.rt.model().listeners[0].clone();assert_eq!(l.port,7881);assert_eq!(l.listen,"127.0.0.1");assert_eq!(l.listener_type,ListenerType::Mixed);assert!(l.managed.is_some());assert_eq!(l.name,"系统代理");
}

#[tokio::test]
async fn tray_node_selection_does_not_overwrite_existing_user_exit_or_listener() {
    let original=model_with_listener(false);
    let h=harness(&original);
    let ui=crate::desktop::Desktop::open(h.data.clone()).unwrap();
    ui.initialize(&h.rt).await.unwrap();
    let n=ManualNode{id:ManualNodeId("tray-node".into()),name:"用户节点".into(),groups:vec![],kind:ManualNodeKind::Proxy{raw:serde_json::json!({"name":"用户节点","type":"socks5","server":"127.0.0.1","port":1080})}};
    h.rt.mutate(|m|m.manual_nodes.push(n.clone())).await.unwrap();
    ui.select_node(&h.rt,NodeRef::Manual{manual_id:n.id}).await.unwrap();
    let after=h.rt.model();assert_eq!(after.listeners[0],original.listeners[0]);assert_eq!(after.exits[0],original.exits[0]);
    assert_ne!(after.listeners[0].exit,after.listeners[1].exit);
}
const PORT: u16 = 7891;
const NIC_GUID: &str = "{11111111-0000-0000-0000-000000000001}";
/// What `FakeLauncher` reports as the binary it launches.
#[cfg(windows)]
const BUNDLED_CORE: &str = r"C:\Routa\mihomo.exe";
#[cfg(not(windows))]
const BUNDLED_CORE: &str = "/opt/routa/routa-mihomo";
#[cfg(windows)]
const GAME_EXE: &str = r"C:\Apps\game.exe";
#[cfg(not(windows))]
const GAME_EXE: &str = "/opt/apps/game";

type ExitCell = Arc<Mutex<Option<Option<i32>>>>;

struct FakeHandle {
    exit: ExitCell,
    stopped: Arc<AtomicBool>,
    stop_fails: Arc<AtomicBool>,
}

#[async_trait]
impl CoreHandleLike for FakeHandle {
    async fn stop(&mut self) -> io::Result<()> {
        if self.stop_fails.load(Ordering::SeqCst) {
            return Err(io::Error::other("fake kill error"));
        }
        self.stopped.store(true, Ordering::SeqCst);
        let mut e = self.exit.lock().unwrap();
        if e.is_none() {
            *e = Some(None);
        }
        Ok(())
    }
    async fn try_wait(&mut self) -> Option<Option<i32>> {
        *self.exit.lock().unwrap()
    }
    fn known_exited(&mut self) -> bool { self.exit.lock().unwrap().is_some() }
    fn pid(&self) -> u32 {
        PID
    }
}

#[derive(Default)]
struct FakeLauncher {
    /// Config file content at the moment of each launch.
    launches: Mutex<Vec<String>>,
    exits: Mutex<Vec<ExitCell>>,
    stopped: Mutex<Vec<Arc<AtomicBool>>>,
    stop_fails: Arc<AtomicBool>,
    /// `check_config` results consumed in call order; once exhausted every check is Ok.
    check_results: Mutex<VecDeque<Result<(), CheckError>>>,
    /// Config file content at the moment of each check.
    checks: Mutex<Vec<String>>,
}

impl FakeLauncher {
    fn count(&self) -> usize {
        self.launches.lock().unwrap().len()
    }
    fn crash(&self, i: usize, code: i32) {
        *self.exits.lock().unwrap()[i].lock().unwrap() = Some(Some(code));
    }
    fn stopped(&self, i: usize) -> bool {
        self.stopped.lock().unwrap()[i].load(Ordering::SeqCst)
    }
    fn push_check(&self, r: Result<(), CheckError>) {
        self.check_results.lock().unwrap().push_back(r);
    }
}

#[async_trait]
impl CoreLauncher for FakeLauncher {
    async fn launch(&self, config: &Path) -> io::Result<Box<dyn CoreHandleLike + Send>> {
        let content = std::fs::read_to_string(config).unwrap_or_default();
        self.launches.lock().unwrap().push(content);
        let exit: ExitCell = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        self.exits.lock().unwrap().push(exit.clone());
        self.stopped.lock().unwrap().push(stopped.clone());
        Ok(Box::new(FakeHandle { exit, stopped, stop_fails: self.stop_fails.clone() }))
    }
    async fn check_config(&self, config: &Path) -> Result<(), CheckError> {
        let content = std::fs::read_to_string(config).unwrap_or_default();
        self.checks.lock().unwrap().push(content);
        self.check_results.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }
    fn core_binary(&self) -> Option<PathBuf> {
        Some(PathBuf::from(BUNDLED_CORE))
    }
}

struct Harness {
    _td: tempfile::TempDir,
    data: PathBuf,
    rt: Runtime,
    api: Arc<FakeApi>,
    launcher: Arc<FakeLauncher>,
    nics: Arc<FakeInterfaces>,
    ports: Arc<FakePortOwners>,
    events: mpsc::Receiver<RuntimeEvent>,
    api_args: Arc<Mutex<Vec<(u16, String)>>>,
}

impl Harness {
    // Mark the existing fake handle and fake controller as the session's hosted instance.
    async fn attach_test_host(&self) {
        struct TestChannel(Arc<FakePortOwners>);
        #[async_trait]
        impl CoreChannel for TestChannel {
            async fn core(&self, _: u64, op: routa_procsvc_proto::CoreRequest) -> Result<routa_procsvc_proto::Response, String> {
                assert!(matches!(op, routa_procsvc_proto::CoreRequest::Start { .. }));
                Ok(routa_procsvc_proto::Response::CoreState(routa_procsvc_proto::CoreState { pid: Some(PID), last_exit: None }))
            }

            async fn listening_owners(
                &self,
                ports: &[u16],
            ) -> Result<HashMap<u16, u32>, String> {
                Ok(self.0.listening_owners(ports))
            }
        }
        let channel: Arc<dyn CoreChannel> = Arc::new(TestChannel(self.ports.clone()));
        {
            let mut eng = self.rt.inner.engine.lock().await;
            let core = eng.core.as_mut().unwrap();
            core.service = Some(channel.clone());
            core.applier.set_service(Some(channel.clone()));
        }
        let managed = ManagedCore::start(channel.clone(), self.rt.model().settings.controller_port).await.unwrap();
        self.rt.inner.live.lock().unwrap().managed = Some(managed);
        self.rt.set_core_channel(Some(channel));
    }

    async fn enable_test_tun(&self) -> Result<(), crate::error::BackendError> {
        self.attach_test_host().await;
        self.rt.set_tun_exit(Some(ExitId("exit-1".into()))).await
    }
}

fn nic() -> NetInterface {
    NetInterface {
        guid: InterfaceGuid(NIC_GUID.into()),
        friendly_name: "以太网 2".into(),
        description: "Test Adapter".into(),
        is_up: true,
        ipv4: vec![Ipv4Addr::new(192, 168, 1, 10)],
        ipv6: vec![],
        mihomo_name: "以太网 2".into(),
    }
}

fn harness_with(model: Option<&Model>, prepare: impl FnOnce(&Path)) -> Harness {
    let td = tempfile::tempdir().unwrap();
    let data = td.path().join("data");
    let store = Store::open(data.clone()).unwrap();
    if let Some(m) = model {
        store.save_model(m).unwrap();
    }
    prepare(&data);
    let api = Arc::new(FakeApi::new());
    let launcher = Arc::new(FakeLauncher::default());
    let nics = Arc::new(FakeInterfaces::new(vec![nic()]));
    // The first hidden process-routing ports listen too, as they would in mihomo.
    let ports = Arc::new(FakePortOwners(Mutex::new(
        [(PORT, PID), (19097, PID), (37800, PID), (37801, PID)].into_iter().collect(),
    )));
    let (tx, rx) = mpsc::channel(4096);
    let api_args = Arc::new(Mutex::new(Vec::new()));
    let launcher_for: LauncherFor = {
        let l = launcher.clone();
        Arc::new(move |_s: &Settings| l.clone() as Arc<dyn CoreLauncher>)
    };
    let api_for: ApiFor = {
        let a = api.clone();
        let args = api_args.clone();
        Box::new(move |port, secret| {
            args.lock().unwrap().push((port, secret));
            a.clone() as Arc<dyn MihomoApi>
        })
    };
    let rt = Runtime::new(store, nics.clone(), launcher_for, api_for, ports.clone(), tx);
    Harness { _td: td, data, rt, api, launcher, nics, ports, events: rx, api_args }
}

fn harness(model: &Model) -> Harness {
    harness_with(Some(model), |_| {})
}

/// One direct exit (optionally bound to the test NIC) and listener `L1` on it.
fn model_with_listener(bind_nic: bool) -> Model {
    let exit = Exit {
        id: ExitId("exit-1".into()),
        name: "直连出口".into(),
        kind: ExitKind::Direct,
        interface: bind_nic.then(|| InterfaceGuid(NIC_GUID.into())),

    };
    let mut l = Listener::new_default("L1".into(), PORT);
    l.id = ListenerId("lis-1".into());
    l.exit = Some(exit.id.clone());
    let mut m = Model { exits: vec![exit], listeners: vec![l], ..Model::default() };
    m.settings.delay_test_interval_mins = None;
    m
}

fn listener_names(yaml: &str) -> Vec<String> {
    let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap();
    v["listeners"]
        .as_sequence()
        .map(|seq| {
            seq.iter()
                .map(|l| l["name"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn last_reload(api: &FakeApi) -> String {
    api.reloads.lock().unwrap().last().expect("no reload").1.clone()
}

fn conn(id: &str, inbound: &str, up: u64, down: u64) -> Conn {
    Conn {
        id: id.into(),
        chains: vec![],
        upload: up,
        download: down,
        metadata: ConnMeta { inbound_name: inbound.into(), ..Default::default() },
    }
}

#[test]
fn connection_details_use_recorded_leaf_route_and_preserve_slashes_in_node_names() {
    let mut m = model_with_listener(false);
    m.manual_nodes.push(ManualNode {
        id: ManualNodeId("m1".into()), name: "香港/家宽01".into(), groups: vec![],
        kind: ManualNodeKind::Proxy { raw: serde_json::json!({"name":"香港/家宽01","type":"socks5","server":"127.0.0.1","port":1080}) },
    });
    m.exits[0].name = "机场".into();
    m.exits[0].kind = ExitKind::Group {
        strategy: GroupStrategy::Select,
        members: vec![ExitMember::Node(NodeRef::Manual { manual_id: ManualNodeId("m1".into()) })],
        selected: None,
    };
    let names = generate_for_capture(&GenInput { model: &m, health: &evaluate(&m, &[]), secret: "test", fetch_listeners: &[], nics: &[] }, TunMode::Off).route_names;
    let mut c = conn("c1", "代理", 1024, 2048);
    c.chains = vec!["机场/手动/香港/家宽01".into(), "机场".into()];
    c.metadata.process = "chrome.exe".into();
    c.metadata.network = "tcp".into();
    c.metadata.destination_ip = "2001:db8::1".into();
    c.metadata.destination_port = "443".into();
    let info = connection_info(c.clone(), &names);
    assert_eq!(info.node, "香港/家宽01");
    assert_eq!(info.listener, "代理");
    let mut fetch = c.clone();
    fetch.metadata.inbound_name = "__fetch__fixture".into();
    assert_eq!(connection_info(fetch, &names).listener, "__fetch__fixture");

    assert_eq!(info.process, "chrome.exe");
    assert_eq!(info.protocol, "TCP");
    assert_eq!(info.target, "[2001:db8::1]:443");
    assert_eq!(info.uploaded, 1024);
    c.chains = vec!["已删除订阅/旧节点".into(), "机场".into()];
    let unknown = connection_info(c.clone(), &names);
    assert!(unknown.node.is_empty(), "don't infer a failed/unknown leaf from its group");
    assert_eq!(unknown.route.as_deref(), Some("L1"));
    assert_eq!(unknown.raw_path[0], "已删除订阅/旧节点");
    c.chains = vec!["机场".into()];
    let group = connection_info(c.clone(), &names);
    assert!(group.node.is_empty());
    assert_eq!(group.route.as_deref(), Some("L1"));
    let (routes, leaves) = names.logs();
    assert_eq!(leaves.get("DIRECT").map(String::as_str), Some("DIRECT"));
    assert_eq!(leaves.get("REJECT").map(String::as_str), Some("REJECT"));
    assert!(routes.contains_key("机场") && !leaves.contains_key("机场"));
    c.chains = vec!["DIRECT".into(), "机场".into()];
    let direct = connection_info(c.clone(), &names);
    assert!(direct.node.is_empty());
    assert_eq!(direct.route.as_deref(), Some("DIRECT"));
    c.chains.clear();
    assert!(connection_info(c, &names).node.is_empty());
}

#[test]
fn shared_group_labels_do_not_guess_a_listener() {
    use crate::model::{ExitMember, GroupStrategy, Node, NodeRef, Subscription};
    let mut model = model_with_listener(false);
    let sub = SubscriptionId("source".into());
    let mut second = model.listeners[0].clone();
    second.id = ListenerId("lis-2".into());
    second.name = "其他端口".into();
    second.port += 1;
    model.listeners.push(second);
    model.subscriptions.push(Subscription {
        id: sub.clone(), name: "订阅".into(),
        nodes: vec![Node { name: "节点".into(), server: "127.0.0.1".into(), proxy_type: "http".into(),
            raw: serde_json::json!({"type": "http", "server": "127.0.0.1", "port": 1080}) }],
        ..Default::default()
    });
    model.exits[0].kind = ExitKind::Group {
        strategy: GroupStrategy::Fallback, selected: None,
        members: vec![ExitMember::Node(NodeRef::Subscription { subscription_id: sub, name: "节点".into() })],
    };
    for (alias, label) in [("测试组", "测试组"), ("代理-5bc87a98-bedc-493a-bb70-df207816409c", "Group")] {
        model.exits[0].name = alias.into();
        let names = generate_for_capture(&GenInput {
            model: &model, health: &evaluate(&model, &[]), secret: "test", fetch_listeners: &[], nics: &[],
        }, TunMode::Off).route_names;
        assert_eq!(names.get(alias), Some(&RouteName::Route(label.into())));
    }
}

#[tokio::test(start_paused = true)]
async fn connection_details_keep_the_applied_fixed_node_after_a_rejected_save() {
    let mut m = model_with_listener(false);
    m.manual_nodes.push(ManualNode {
        id: ManualNodeId("m1".into()), name: "原节点".into(), groups: vec![],
        kind: ManualNodeKind::Proxy { raw: serde_json::json!({"name":"原节点","type":"socks5","server":"127.0.0.1","port":1080}) },
    });
    m.exits[0].kind = ExitKind::Node { node: NodeRef::Manual { manual_id: ManualNodeId("m1".into()) } };
    let h = harness(&m);
    h.rt.restart_core().await;
    let mut c = conn("c1", "L1", 10, 20);
    c.chains = vec![m.exits[0].name.clone()];
    h.api.set_connections(ConnectionsSnapshot { connections: vec![c], ..Default::default() });
    assert_eq!(h.rt.connection_details().await.unwrap()[0].node, "原节点");
    let logs = h.rt.core_log_snapshot("原始日志".into());
    assert_eq!(logs.text, "原始日志");
    assert_eq!(logs.routes.get(&m.exits[0].name).unwrap(), "原节点");
    assert_eq!(logs.leaves.get(&m.exits[0].name).unwrap(), "原节点");
    assert!(logs.labels_since.is_some());
    h.api.reload_results.lock().unwrap().push_back(Err(crate::core::api::ApiError::Rejected { status: 400, message: "bad".into() }));
    let out = h.rt.mutate(|m| m.manual_nodes[0].name = "新节点".into()).await.unwrap();
    assert!(matches!(out, ApplyOutcome::FailedKeptPrevious { .. }), "{out:?}");
    assert_eq!(h.rt.model().manual_nodes[0].name, "新节点");
    assert_eq!(h.rt.connection_details().await.unwrap()[0].node, "原节点");
    let after_rejection = h.rt.core_log_snapshot(String::new());
    assert_eq!(after_rejection.routes, logs.routes);
    assert_eq!(after_rejection.labels_since, logs.labels_since);
    h.rt.mutate(|_m| {}).await.unwrap();
    let repointed = h.rt.core_log_snapshot(String::new());
    let alias = &m.exits[0].name;
    assert!(!repointed.routes.contains_key(alias) && !repointed.leaves.contains_key(alias));
    assert!(repointed.unlabelled.contains(alias));
    assert!(repointed.unlabelled.contains(&"手动/原节点".into()));
    // Outstanding flows/dials can still report the old adapter with the exact
    // reused alias, so it must not be interpreted as the new node in this core.
    let lingering = h.rt.connection_details().await.unwrap();
    assert!(lingering[0].node.is_empty());
    assert_eq!(&lingering[0].raw_path, &[alias.clone()]);
    h.rt.mutate(|_m| {}).await.unwrap();
    assert!(!h.rt.core_log_snapshot(String::new()).routes.contains_key(alias));
    h.rt.restart_core().await;
    let fresh = h.rt.core_log_snapshot(String::new());
    assert_eq!(fresh.routes.get(alias).unwrap(), "新节点");
    assert_eq!(h.rt.connection_details().await.unwrap()[0].node, "新节点");
    h.rt.shutdown().await;
    let stopped = h.rt.core_log_snapshot("仍可读".into());
    assert!(stopped.routes.is_empty() && stopped.labels_since.is_none());
    assert_eq!(stopped.text, "仍可读");
}

#[tokio::test(start_paused = true)]
async fn fail_closed_retains_aliases_from_a_candidate_that_may_have_run() {
    let h = harness(&model_with_listener(false));
    h.rt.restart_core().await;
    let alias = "候选出口";
    let node_ref = |id: &str| NodeRef::Manual { manual_id: ManualNodeId(id.into()) };
    let first = node_ref("candidate");
    let next = node_ref("next");
    h.api.select_results.lock().unwrap().push_back(Err(crate::core::api::ApiError::Rejected {
        status: 400, message: "failed to select candidate group".into(),
    }));
    let reloads_before = h.api.reloads.lock().unwrap().len();
    let out = h.rt.mutate(|model| {
        for (id, name) in [("candidate", "候选节点"), ("next", "恢复后的节点")] {
            model.manual_nodes.push(ManualNode {
                id: ManualNodeId(id.into()), name: name.into(), groups: vec![],
                kind: ManualNodeKind::Proxy { raw: serde_json::json!({
                    "name": name, "type": "http", "server": "127.0.0.1", "port": 1080
                }) },
            });
        }
        model.exits.push(Exit {
            id: ExitId("candidate-route".into()), name: alias.into(),
            kind: ExitKind::Node { node: first.clone() }, ..Default::default()
        });
        model.exits.push(Exit {
            id: ExitId("candidate-select".into()), name: "候选组".into(),
            kind: ExitKind::Group {
                strategy: GroupStrategy::Select, members: vec![ExitMember::Node(first.clone())],
                selected: Some(first.clone()),
            },
            ..Default::default()
        });
    }).await.unwrap();
    assert!(matches!(out, ApplyOutcome::FailedClosed { .. }), "{out:?}");
    {
        let reloads = h.api.reloads.lock().unwrap();
        assert_eq!(reloads.len(), reloads_before + 2);
        assert!(reloads[reloads_before].1.contains(alias), "candidate was loaded");
        assert!(!reloads.last().unwrap().1.contains(alias), "then replaced by empty config");
    }

    let mut old_candidate = conn("late-candidate-dial", "__fetch__pending", 0, 0);
    old_candidate.chains = vec![alias.into()];
    h.api.set_connections(ConnectionsSnapshot { connections: vec![old_candidate], ..Default::default() });
    let out = h.rt.mutate(|model| {
        model.exits[1].kind = ExitKind::Node { node: next };
    }).await.unwrap();
    assert!(matches!(out, ApplyOutcome::Reloaded { .. }), "{out:?}");
    assert!(h.rt.connection_details().await.unwrap()[0].node.is_empty());
    let logs = h.rt.core_log_snapshot(String::new());
    assert!(!logs.routes.contains_key(alias) && !logs.leaves.contains_key(alias));
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn ambiguous_apply_and_unconfirmed_stop_keep_names_unattributed_until_restart() {
    let mut m = model_with_listener(false);
    m.manual_nodes.push(ManualNode {
        id: ManualNodeId("m1".into()), name: "原节点".into(), groups: vec![],
        kind: ManualNodeKind::Proxy { raw: serde_json::json!({"name":"原节点","type":"socks5","server":"127.0.0.1","port":1080}) },
    });
    m.exits[0].kind = ExitKind::Node { node: NodeRef::Manual { manual_id: ManualNodeId("m1".into()) } };
    let h = harness(&m);
    h.rt.restart_core().await;
    let alias = &m.exits[0].name;
    let mut c = conn("maybe-old", "L1", 10, 20);
    c.chains = vec![alias.clone()];
    h.api.set_connections(ConnectionsSnapshot { connections: vec![c], ..Default::default() });
    assert_eq!(h.rt.connection_details().await.unwrap()[0].node, "原节点");

    h.launcher.stop_fails.store(true, Ordering::SeqCst);
    // Both the candidate PUT and fallback PUT time out: the fake core may
    // still hold either configuration, and it cannot confirm shutdown.
    for _ in 0..2 {
        h.api.reload_results.lock().unwrap().push_back(Err(
            crate::core::api::ApiError::Unreachable("fake timeout".into()),
        ));
    }
    let outcome = h.rt.mutate(|m| m.manual_nodes[0].name = "新节点".into()).await.unwrap();
    assert!(matches!(outcome, ApplyOutcome::StopUnconfirmed { .. }), "{outcome:?}");
    let log = h.rt.core_log_snapshot("原始日志".into());
    assert!(log.routes.is_empty() && log.leaves.is_empty() && log.labels_since.is_none());
    let detail = &h.rt.connection_details().await.unwrap()[0];
    assert!(detail.node.is_empty());
    assert_eq!(&detail.raw_path, &[alias.clone()]);

    h.launcher.stop_fails.store(false, Ordering::SeqCst);
    let next = h.rt.mutate(|_| {}).await.unwrap();
    assert!(matches!(next, ApplyOutcome::Reloaded { .. }), "{next:?}");
    assert_eq!(h.rt.core_log_snapshot(String::new()).leaves.get(alias).unwrap(), "新节点");
    h.rt.shutdown().await;
}

#[tokio::test(start_paused=true)]
async fn aborted_apply_does_not_mislabel_accepted_candidate() {
    let mut m = model_with_listener(false);
    let reference = |id: &str| NodeRef::Manual { manual_id: ManualNodeId(id.into()) };
    for (id,name,port) in [("first","旧节点",1080),("candidate","候选节点",1081)] {
        m.manual_nodes.push(ManualNode { id:ManualNodeId(id.into()),name:name.into(),groups:vec![],
            kind:ManualNodeKind::Proxy { raw:serde_json::json!({"name":name,"type":"http","server":"127.0.0.1","port":port}) } });
    }
    m.exits[0].kind=ExitKind::Node{node:reference("first")};
    let h=harness(&m);
    h.rt.restart_core().await;
    let alias=m.exits[0].name.clone();
    assert_eq!(h.rt.core_log_snapshot(String::new()).routes.get(&alias).map(String::as_str),Some("旧节点"));
    let prev=h.api.reloads.lock().unwrap().len();
    // Fake API accepts the candidate reload. A same-port change then sleeps 200 ms
    // between connection cuts. Drop the future while it is paused at that await.
    tokio::select! {
      biased;
      out = h.rt.mutate(|m|m.exits[0].kind=ExitKind::Node{node:reference("candidate")}) => panic!("expected in-flight apply, got {out:?}"),
      _ = tokio::task::yield_now() => {}
    };
    assert_eq!(h.api.reloads.lock().unwrap().len(),prev+1);
    assert!(last_reload(&h.api).contains("port: 1081"));
    assert!(h.rt.core_log_snapshot(String::new()).routes.is_empty());
    assert!(matches!(h.rt.mutate(|m|m.exits[0].kind=ExitKind::Node{node:reference("first")}).await.unwrap(),ApplyOutcome::Reloaded{..}));
    let mut candidate=conn("old-inflight-dial","L1",0,0);
    candidate.chains=vec![alias.clone()];
    h.api.set_connections(ConnectionsSnapshot{connections:vec![candidate],..Default::default()});
    let details=h.rt.connection_details().await.unwrap();
    assert_eq!(&details[0].raw_path,&[alias.clone()]);
    assert!(details[0].node.is_empty(),"must not guess node for alias accepted by aborted apply: {:?}",details[0]);
    assert!(!h.rt.core_log_snapshot(String::new()).routes.contains_key(&alias));
}

fn drain(rx: &mut mpsc::Receiver<RuntimeEvent>) -> Vec<RuntimeEvent> {
    let mut out = Vec::new();
    while let Ok(e) = rx.try_recv() {
        out.push(e);
    }
    out
}

#[tokio::test(start_paused = true)]
async fn mutate_invalid_returns_errors_and_does_not_save() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    let reloads_before = h.api.reloads.lock().unwrap().len();
    let before = std::fs::read_to_string(h.data.join("state.json")).unwrap();

    let res = h
        .rt
        .mutate(|m| {
            let mut dup = m.listeners[0].clone();
            dup.id = ListenerId("lis-2".into());
            m.listeners.push(dup); // duplicate name and port
        })
        .await;

    let errs = res.unwrap_err();
    assert!(!errs.is_empty());
    assert_eq!(std::fs::read_to_string(h.data.join("state.json")).unwrap(), before);
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads_before);
    assert_eq!(h.rt.model(), m);
}

#[tokio::test(start_paused = true)]
async fn mutate_valid_saves_and_applies() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;

    let out = h
        .rt
        .mutate(|m| m.listeners[0].name = "监听 😀".into())
        .await
        .unwrap();

    assert!(matches!(out, ApplyOutcome::Reloaded { uncut: 0, .. }), "{out:?}");
    let saved = Store::open(h.data.clone()).unwrap().load_model().unwrap();
    assert_eq!(saved.listeners[0].name, "监听 😀");
    assert_eq!(h.rt.model(), saved);
    assert_eq!(listener_names(&last_reload(&h.api)), vec!["监听 😀".to_string()]);
    let st = h.rt.status();
    assert_eq!(st.last_apply, Some(out));
    assert_eq!(st.core, CoreState::Running);
}

#[tokio::test(start_paused = true)]
async fn first_apply_after_empty_config() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;

    let (port, secret) = h.api_args.lock().unwrap()[0].clone();
    assert_eq!(port, 19097);
    assert_eq!(secret.len(), 64);
    assert!(secret.chars().all(|c| c.is_ascii_hexdigit()));
    // mihomo is launched with the empty config, then the model is applied.
    assert_eq!(
        h.launcher.launches.lock().unwrap()[0],
        crate::config_gen::empty_config(19097, &secret)
    );
    let reloads = h.api.reloads.lock().unwrap().clone();
    assert_eq!(reloads.len(), 1);
    assert_eq!(listener_names(&reloads[0].1), vec!["L1".to_string()]);
    assert!(reloads[0].1.contains(&secret));
    // The secret never lands in the persisted model.
    assert!(!std::fs::read_to_string(h.data.join("state.json")).unwrap().contains(&secret));

    // A restart uses a fresh secret.
    h.rt.restart_core().await;
    let args = h.api_args.lock().unwrap().clone();
    assert_eq!(args.len(), 2);
    assert_ne!(args[0].1, args[1].1);
}

#[tokio::test(start_paused = true)]
async fn interface_unplug_disables_listener() {
    let m = model_with_listener(true);
    let h = harness(&m);
    h.rt.restart_core().await;
    assert_eq!(listener_names(&last_reload(&h.api)), vec!["L1".to_string()]);
    h.api.set_connections(ConnectionsSnapshot {
        connections: vec![conn("c1", "L1", 0, 0)],
        ..Default::default()
    });

    // mihomo closes the removed listener's socket.
    h.ports.0.lock().unwrap().remove(&PORT);
    h.nics.interfaces.lock().unwrap().clear();
    assert!(h.rt.refresh_interfaces().await);

    assert!(listener_names(&last_reload(&h.api)).is_empty());
    assert_eq!(h.api.closed.lock().unwrap().clone(), vec!["c1".to_string()]);
    let st = h.rt.status();
    assert!(matches!(st.last_apply, Some(ApplyOutcome::Reloaded { .. })), "{:?}", st.last_apply);
    assert!(st.interfaces.is_empty());
    assert!(matches!(
        st.health.listeners[&ListenerId("lis-1".into())],
        ListenerStatus::ExitBroken { .. }
    ));
    // No further change: nothing to do.
    assert!(!h.rt.refresh_interfaces().await);
}

#[tokio::test(start_paused = true)]
async fn interface_replug_restores_listener() {
    let m = model_with_listener(true);
    let h = harness(&m);
    h.nics.interfaces.lock().unwrap().clear();
    h.rt.restart_core().await;
    assert!(listener_names(&last_reload(&h.api)).is_empty());

    h.nics.interfaces.lock().unwrap().push(nic());
    assert!(h.rt.refresh_interfaces().await);

    assert_eq!(listener_names(&last_reload(&h.api)), vec!["L1".to_string()]);
    assert!(last_reload(&h.api).contains("以太网 2"));
    assert_eq!(
        h.rt.status().health.listeners[&ListenerId("lis-1".into())],
        ListenerStatus::Active
    );
}

#[tokio::test(start_paused = true)]
async fn failed_listener_retried_until_port_free() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.ports.0.lock().unwrap().insert(PORT, 999); // someone else holds the port
    h.rt.start().await.unwrap();

    let st = h.rt.status();
    assert_eq!(st.failed_listeners.len(), 1);
    assert_eq!(st.failed_listeners[0].port, PORT);
    let reloads = h.api.reloads.lock().unwrap().len();

    h.ports.0.lock().unwrap().insert(PORT, PID); // port freed, mihomo got it
    tokio::time::sleep(Duration::from_secs(31)).await;

    assert!(h.rt.status().failed_listeners.is_empty());
    let after = h.api.reloads.lock().unwrap().clone();
    assert!(after.len() > reloads);
    assert_eq!(listener_names(&after.last().unwrap().1), vec!["L1".to_string()]);
    let reloads = after.len();

    // Once empty, no further retries.
    tokio::time::sleep(Duration::from_secs(61)).await;
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn crash_restart_uses_latest_model() {
    let m = model_with_listener(false);
    let mut h = harness(&m);
    h.rt.start().await.unwrap();
    h.rt.mutate(|m| m.listeners[0].name = "新改动".into()).await.unwrap();

    h.launcher.crash(0, 3);
    tokio::time::sleep(Duration::from_secs(5)).await;

    assert_eq!(h.launcher.count(), 2);
    assert_eq!(listener_names(&last_reload(&h.api)), vec!["新改动".to_string()]);
    assert_eq!(h.rt.status().core, CoreState::Running);
    let crashed = drain(&mut h.events).into_iter().any(|e| {
        matches!(e, RuntimeEvent::Status(s) if s.core == CoreState::Crashed { exit_code: Some(3) })
    });
    assert!(crashed);

    // stop_core stops supervision: a later exit is not restarted.
    h.rt.stop_core().await;
    assert_eq!(h.rt.status().core, CoreState::Stopped);
    assert!(h.launcher.stopped(1));
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(h.launcher.count(), 2);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn uncut_connections_trigger_core_restart() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    h.api.set_connections(ConnectionsSnapshot {
        connections: vec![conn("c1", "L1", 0, 0)],
        ..Default::default()
    });
    h.api.close_fails.lock().unwrap().insert("c1".into());
    // mihomo closes the disabled listener's socket.
    h.ports.0.lock().unwrap().remove(&PORT);

    let out = h.rt.mutate(|m| m.listeners[0].user_enabled = false).await.unwrap();

    assert!(matches!(out, ApplyOutcome::Reloaded { uncut: 1, .. }), "{out:?}");
    assert_eq!(h.launcher.count(), 2);
    assert!(h.launcher.stopped(0));
    assert_eq!(h.rt.status().core, CoreState::Running);
    // The restarted core gets the empty config first, then the latest model.
    let secret = h.api_args.lock().unwrap()[1].1.clone();
    assert_eq!(
        h.launcher.launches.lock().unwrap()[1],
        crate::config_gen::empty_config(19097, &secret)
    );
    assert!(listener_names(&last_reload(&h.api)).is_empty());
}

#[tokio::test(start_paused = true)]
async fn corrupt_state_is_quarantined_not_overwritten() {
    let h = harness_with(None, |data| {
        std::fs::write(data.join("state.json"), "{ not json").unwrap();
        std::fs::write(data.join("traffic.json"), "").unwrap();
    });

    let st = h.rt.status();
    let err = st.startup_error.expect("startup_error");
    assert_eq!(err.code, crate::error::ErrorCode::MultipleErrors, "{err:?}");
    assert!(
        err.causes.iter().any(|c| {
            c.code == crate::error::ErrorCode::StoreFileBackedUpReset
                && c.params.get("path").is_some_and(|p| p.ends_with("state.json"))
        }),
        "{err:?}"
    );
    assert!(
        err.causes.iter().any(|c| {
            c.code == crate::error::ErrorCode::StoreFileBackedUpReset
                && c.params.get("path").is_some_and(|p| p.ends_with("traffic.json"))
        }),
        "{err:?}"
    );
    assert_eq!(h.rt.model(), Model::default());

    let names: Vec<String> = std::fs::read_dir(&h.data)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let corrupt = names
        .iter()
        .find(|n| n.starts_with("state.json.corrupt-"))
        .unwrap_or_else(|| panic!("{names:?}"));
    assert!(names.iter().any(|n| n.starts_with("traffic.json.corrupt-")), "{names:?}");
    assert!(!names.contains(&"state.json".to_string()), "{names:?}");

    h.rt.restart_core().await;
    h.rt.mutate(|m| m.settings.autostart = true).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(h.data.join(corrupt)).unwrap(),
        "{ not json"
    );
    assert!(Store::open(h.data.clone()).unwrap().load_model().unwrap().settings.autostart);
}

#[tokio::test]
async fn subscription_due_is_fetched_and_applied() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "proxies:\n  - {name: a, type: ss, server: 1.1.1.1, port: 1, cipher: aes-128-gcm, password: x}\n",
        ))
        .mount(&server)
        .await;

    let sub_id = SubscriptionId("sub-1".into());
    let mut m = model_with_listener(false);
    m.exits[0].kind = ExitKind::Node {
        node: NodeRef::Subscription { subscription_id: sub_id.clone(), name: "a".into() },
    };
    m.subscriptions.push(Subscription {
        info: None,
        fallback_listener: None,
        id: sub_id.clone(),
        name: "订阅".into(),
        url: format!("{}/sub", server.uri()),
        update_interval_mins: Some(60),
        fallback_exit: None,
        last_updated: None,
        last_result: None,
        nodes: vec![],
    });
    let h = harness(&m);
    h.rt.restart_core().await;
    assert!(listener_names(&last_reload(&h.api)).is_empty()); // node missing

    h.rt.update_due_subscriptions().await;

    let model = h.rt.model();
    assert_eq!(model.subscriptions[0].nodes.len(), 1);
    assert_eq!(model.subscriptions[0].last_result, Some(FetchResult::Ok { node_count: 1, skipped_tailscale: 0 }));
    assert!(model.subscriptions[0].last_updated.is_some());
    let saved = Store::open(h.data.clone()).unwrap().load_model().unwrap();
    assert_eq!(saved, model);
    let yaml = last_reload(&h.api);
    assert!(yaml.contains("订阅/a"), "{yaml}");
    assert_eq!(listener_names(&yaml), vec!["L1".to_string()]);

    // Not due any more.
    let reloads = h.api.reloads.lock().unwrap().len();
    h.rt.update_due_subscriptions().await;
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// Startup install exits before `start()`: shutdown must not launch the core.
#[tokio::test(start_paused = true)]
async fn shutdown_before_start_launches_nothing() {
    let h = harness(&model_with_listener(false));
    let model_before = std::fs::read(h.data.join("state.json")).unwrap();
    h.rt.shutdown().await;
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(h.launcher.count(), 0);
    assert!(h.launcher.checks.lock().unwrap().is_empty());
    assert_eq!(h.rt.status().core, CoreState::Stopped);
    assert_eq!(std::fs::read(h.data.join("state.json")).unwrap(), model_before);
}

#[tokio::test(start_paused = true)]
async fn shutdown_persists_totals() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.api.set_connections(ConnectionsSnapshot {
        upload_total: 100,
        download_total: 200,
        connections: vec![conn("c1", "L1", 100, 200)],
    });
    h.rt.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let tick = h.rt.status().traffic.expect("traffic sampled");
    assert_eq!(tick.totals.per_listener[&ListenerId("lis-1".into())], Bytes { up: 100, down: 200 });

    h.rt.shutdown().await;

    let totals = Store::open(h.data.clone()).unwrap().load_totals().unwrap();
    assert_eq!(totals.per_listener[&ListenerId("lis-1".into())], Bytes { up: 100, down: 200 });
    assert!(h.launcher.stopped(0));
    assert_eq!(h.rt.status().core, CoreState::Stopped);
    // No background task survives shutdown.
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(h.launcher.count(), 1);
}

#[tokio::test(start_paused = true)]
async fn stopping_publishes_zero_rates_and_preserves_totals_without_more_samples() {
    let mut h = harness(&model_with_listener(false));
    h.rt.start().await.unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    h.api.set_connections(ConnectionsSnapshot {
        upload_total: 100, download_total: 200,
        connections: vec![conn("c1", "L1", 100, 200)],
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    let before = h.rt.status().traffic.unwrap();
    assert!(before.total_rate.up > 0);
    assert!(before.per_listener_rate[&ListenerId("lis-1".into())].down > 0);
    drain(&mut h.events);

    h.rt.stop_core().await;

    let stopped = h.rt.status().traffic.unwrap();
    assert_eq!(stopped.total_rate, Rate::default());
    assert!(stopped.per_listener_rate.is_empty());
    assert_eq!(stopped.totals, before.totals);
    assert!(drain(&mut h.events).iter().any(|e| matches!(e, RuntimeEvent::TrafficSnapshot(t) if *t == stopped)));
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(h.rt.status().traffic.unwrap(), stopped);
    assert!(!drain(&mut h.events).iter().any(|e| matches!(e, RuntimeEvent::Traffic(_))));
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn reset_publishes_totals_only_and_discards_older_in_flight_samples() {
    let mut h = harness(&model_with_listener(false));
    h.rt.restart_core().await;
    let generation = h.rt.inner.live.lock().unwrap().traffic_generation;
    let first = ConnectionsSnapshot {
        upload_total: 100, download_total: 200,
        connections: vec![conn("c1", "L1", 100, 200)],
    };
    let next = ConnectionsSnapshot {
        upload_total: 110, download_total: 220,
        connections: vec![conn("c1", "L1", 110, 220)],
    };
    h.rt.inner.record_traffic_sample(generation, &first, Duration::from_secs(1));
    h.rt.inner.record_traffic_sample(generation, &next, Duration::from_secs(1));
    let before = h.rt.status().traffic.unwrap();
    drain(&mut h.events);

    h.rt.reset_traffic().await;

    let cleared = h.rt.status().traffic.unwrap();
    assert_eq!(cleared.total_rate, before.total_rate);
    assert_eq!(cleared.per_listener_rate, before.per_listener_rate);
    assert_eq!(cleared.totals, TrafficTotals::default());
    assert_eq!(Store::open(h.data.clone()).unwrap().load_totals().unwrap(), cleared.totals);
    let events = drain(&mut h.events);
    assert!(events.iter().any(|e| matches!(e, RuntimeEvent::TrafficSnapshot(t) if *t == cleared)));
    assert!(!events.iter().any(|e| matches!(e, RuntimeEvent::Traffic(_))));

    // A request issued before reset may complete afterwards. It must not
    // restore old totals or move the aggregator's preserved baselines.
    let late = ConnectionsSnapshot { upload_total: 9999, download_total: 9999, connections: vec![] };
    h.rt.inner.record_traffic_sample(generation, &late, Duration::from_secs(1));
    assert_eq!(h.rt.status().traffic.unwrap(), cleared);
    assert!(drain(&mut h.events).is_empty());
    let current_generation = h.rt.inner.live.lock().unwrap().traffic_generation;
    let fresh = ConnectionsSnapshot {
        upload_total: 120, download_total: 240,
        connections: vec![conn("c1", "L1", 120, 240)],
    };
    h.rt.inner.record_traffic_sample(current_generation, &fresh, Duration::from_secs(1));
    let resumed = h.rt.status().traffic.unwrap();
    assert_eq!(resumed.totals.total, Bytes { up: 10, down: 20 });
    assert_eq!(resumed.totals.per_listener[&ListenerId("lis-1".into())], Bytes { up: 10, down: 20 });
}

#[tokio::test(start_paused = true)]
async fn reset_while_stopped_updates_the_snapshot_immediately() {
    let mut h = harness(&model_with_listener(false));
    h.rt.restart_core().await;
    let generation = h.rt.inner.live.lock().unwrap().traffic_generation;
    h.rt.inner.record_traffic_sample(generation, &ConnectionsSnapshot {
        upload_total: 100, download_total: 200,
        connections: vec![conn("c1", "L1", 100, 200)],
    }, Duration::from_secs(1));
    h.rt.stop_core().await;
    drain(&mut h.events);

    h.rt.reset_traffic().await;

    let tick = h.rt.status().traffic.unwrap();
    assert_eq!(tick, TrafficTick::default());
    assert!(drain(&mut h.events).iter().any(|e| matches!(e, RuntimeEvent::TrafficSnapshot(t) if *t == tick)));
    // Even after another start, an old core's response is still stale.
    h.rt.restart_core().await;
    h.rt.inner.record_traffic_sample(generation, &ConnectionsSnapshot {
        upload_total: 9999, download_total: 9999, connections: vec![],
    }, Duration::from_secs(1));
    assert_eq!(h.rt.status().traffic.unwrap(), tick);
}

#[tokio::test(start_paused = true)]
async fn a_crash_also_publishes_zero_rates_without_clearing_totals() {
    let mut h = harness(&model_with_listener(false));
    h.rt.start().await.unwrap();
    let generation = h.rt.inner.live.lock().unwrap().traffic_generation;
    h.rt.inner.record_traffic_sample(generation, &ConnectionsSnapshot {
        upload_total: 100, download_total: 200,
        connections: vec![conn("c1", "L1", 100, 200)],
    }, Duration::from_secs(1));
    let before = h.rt.status().traffic.unwrap().totals;
    drain(&mut h.events);
    h.launcher.crash(0, 3);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let after = h.rt.status().traffic.unwrap();
    assert_eq!(after.total_rate, Rate::default());
    assert!(after.per_listener_rate.is_empty());
    assert_eq!(after.totals, before);
    assert!(drain(&mut h.events).iter().any(|e| matches!(e, RuntimeEvent::TrafficSnapshot(t) if *t == after)));
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn delay_test_records_results() {
    let mut m = model_with_listener(false);
    m.settings.delay_test_interval_mins = Some(10);
    let h = harness(&m);
    h.api.set_delay("直连出口", Ok(42));
    h.rt.start().await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let st = h.rt.status();
    assert_eq!(st.delays.get("直连出口").unwrap().ms, Some(42));
    let calls = h.api.delay_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, "http://cp.cloudflare.com/generate_204");

    let res = h.rt.test_delays(vec!["x".into()]).await;
    assert_eq!(res[0].1.ms, None);
    assert!(res[0].1.error.is_some());
    assert!(h.rt.status().delays.get("x").is_some());
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn delay_results_follow_node_selection_and_nic_but_not_listener_metadata() {
    let mut m = model_with_listener(false);
    m.manual_nodes = [("node-a", "甲"), ("node-b", "乙")].iter().map(|(id, name)| ManualNode {
        id: ManualNodeId((*id).into()), name: (*name).into(), groups: vec![],
        kind: ManualNodeKind::Proxy { raw: serde_json::json!({"name":name,"type":"socks5","server":"127.0.0.1","port":1080}) },
    }).collect();
    let a = NodeRef::Manual { manual_id: ManualNodeId("node-a".into()) };
    let b = NodeRef::Manual { manual_id: ManualNodeId("node-b".into()) };
    m.exits[0].kind = ExitKind::Group { strategy: GroupStrategy::Select, members: vec![ExitMember::Node(a.clone()), ExitMember::Node(b.clone())], selected: Some(a) };
    let h = harness(&m);
    h.rt.start().await.unwrap();
    h.api.set_delay("直连出口", Ok(170));
    h.api.set_delay("手动/甲", Ok(487));
    h.rt.test_delays(vec!["直连出口".into(), "手动/甲".into()]).await;
    assert!(!h.rt.status().delays.get("直连出口").unwrap().stale);
    h.rt.mutate(|m| m.listeners[0].name = "新名称".into()).await.unwrap();
    assert!(!h.rt.status().delays.get("直连出口").unwrap().stale);
    h.rt.mutate(|m| { if let ExitKind::Group { selected, .. } = &mut m.exits[0].kind { *selected = Some(b); } }).await.unwrap();
    assert!(h.rt.status().delays.get("直连出口").unwrap().stale);
    assert_eq!(h.rt.status().delays.get("直连出口").unwrap().ms, Some(170));
    assert!(!h.rt.status().delays.get("手动/甲").unwrap().stale);
    h.rt.test_delays(vec!["直连出口".into()]).await;
    h.rt.mutate(|m| m.exits[0].interface = Some(InterfaceGuid(NIC_GUID.into()))).await.unwrap();
    assert!(h.rt.status().delays.get("直连出口").unwrap().stale);
    assert!(!h.rt.status().delays.get("手动/甲").unwrap().stale);
    let mut settings = h.rt.model().settings;
    settings.delay_test_url = "https://example.test/check".into();
    h.rt.save_settings(settings, |_| Ok(())).await.unwrap();
    assert!(h.rt.status().delays.get("手动/甲").unwrap().stale);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn late_delay_cannot_replace_a_fresh_result_even_after_a_path_changes_back() {
    let h = harness(&model_with_listener(false));
    h.rt.start().await.unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *h.api.delay_gate.lock().unwrap() = Some((entered.clone(), release.clone()));
    h.api.set_delay("直连出口", Ok(999));
    let pending_runtime = Runtime { inner: h.rt.inner.clone() };
    let pending = tokio::spawn(async move { pending_runtime.test_delays(vec!["直连出口".into()]).await });
    entered.notified().await;
    h.rt.mutate(|m| m.exits[0].interface = Some(InterfaceGuid(NIC_GUID.into()))).await.unwrap();
    h.rt.mutate(|m| m.exits[0].interface = None).await.unwrap();
    h.api.set_delay("直连出口", Ok(80));
    h.rt.test_delays(vec!["直连出口".into()]).await;
    release.notify_one();
    let old = pending.await.unwrap();
    assert!(old[0].1.stale);
    assert_eq!(h.rt.status().delays.get("直连出口").unwrap().ms, Some(80));
    assert!(!h.rt.status().delays.get("直连出口").unwrap().stale);
    h.rt.shutdown().await;
}

/// Task 14 awaits these from Tauri commands, which require `Send` futures.
#[allow(dead_code)]
fn runtime_futures_are_send(rt: &Runtime) {
    fn send<T: Send>(_: T) {}
    send(rt.start());
    send(rt.shutdown());
    send(rt.mutate(|_| {}));
    send(rt.refresh_interfaces());
    send(rt.restart_core());
    send(rt.stop_core());
    send(rt.refresh_subscription(SubscriptionId("x".into())));
    send(rt.test_delays(vec![]));
    send(rt.reset_traffic());
}

#[tokio::test(start_paused = true)]
async fn save_failure_is_reported_in_status() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    // A directory where state.json should be: the atomic rename fails.
    let state = h.data.join("state.json");
    std::fs::remove_file(&state).unwrap();
    std::fs::create_dir(&state).unwrap();

    let out = h.rt.mutate(|m| m.listeners[0].name = "改名".into()).await.unwrap();
    assert!(matches!(out, ApplyOutcome::Reloaded { .. }), "{out:?}");
    let err = h.rt.status().save_error.expect("save_error");
    assert_eq!(err.code, crate::error::ErrorCode::StoreSaveModelFailed, "{err:?}");

    std::fs::remove_dir(&state).unwrap();
    h.rt.mutate(|m| m.listeners[0].name = "再改".into()).await.unwrap();
    assert_eq!(h.rt.status().save_error, None);
    assert_eq!(Store::open(h.data.clone()).unwrap().load_model().unwrap().listeners[0].name, "再改");
}

#[tokio::test(start_paused = true)]
async fn no_core_launch_after_shutdown() {
    let mut m = model_with_listener(false);
    m.settings.delay_test_interval_mins = Some(10);
    let h = harness(&m);
    h.api.set_delay("直连出口", Ok(42));
    h.rt.start().await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(h.rt.status().delays.get("直连出口").unwrap().ms, Some(42));
    h.rt.shutdown().await;
    let state_before = std::fs::read_to_string(h.data.join("state.json")).unwrap();
    let reloads_before = h.api.reloads.lock().unwrap().len();

    h.rt.restart_core().await;
    assert!(h.rt.start().await.is_err());
    let out = h.rt.mutate(|m| m.listeners[0].name = "x".into()).await.unwrap();
    assert!(matches!(out, ApplyOutcome::FailedCoreStopped { .. }), "{out:?}");
    assert!(matches!(
        h.rt.refresh_subscription(SubscriptionId("none".into())).await,
        FetchResult::Failed { .. }
    ));
    // No core: Nones go to the caller only, the DelayBook keeps old results.
    let res = h.rt.test_delays(vec!["直连出口".into()]).await;
    assert_eq!(res[0].1.ms, None);
    assert_eq!(res[0].1.error, Some(crate::stats::delay::DelayError::NoCore));
    assert_eq!(h.rt.status().delays.get("直连出口").unwrap().ms, Some(42));
    assert!(!h.rt.refresh_interfaces().await);
    tokio::time::sleep(Duration::from_secs(120)).await;

    assert_eq!(h.launcher.count(), 1);
    assert_eq!(h.rt.status().core, CoreState::Stopped);
    assert_eq!(std::fs::read_to_string(h.data.join("state.json")).unwrap(), state_before);
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads_before);
    assert_eq!(h.rt.model(), m);
}

#[tokio::test]
async fn stale_fetch_discarded_when_url_changed() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(
                    "proxies:\n  - {name: a, type: ss, server: 1.1.1.1, port: 1, cipher: aes-128-gcm, password: x}\n",
                )
                .set_delay(Duration::from_millis(500)),
        )
        .mount(&server)
        .await;

    let sub_id = SubscriptionId("sub-1".into());
    let mut m = model_with_listener(false);
    m.subscriptions.push(Subscription {
        info: None,
        fallback_listener: None,
        id: sub_id.clone(),
        name: "订阅".into(),
        url: format!("{}/old", server.uri()),
        update_interval_mins: Some(60),
        fallback_exit: None,
        last_updated: None,
        last_result: None,
        nodes: vec![],
    });
    let h = harness(&m);
    h.rt.restart_core().await;
    let new_url = format!("{}/new", server.uri());

    let (res, _) = tokio::join!(h.rt.refresh_subscription(sub_id.clone()), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let u = new_url.clone();
        h.rt.mutate(move |m| m.subscriptions[0].url = u).await.unwrap();
    });

    assert!(
        matches!(&res, FetchResult::Failed { reason } if reason.code == crate::error::ErrorCode::SubscriptionUrlChangedDiscarded),
        "{res:?}"
    );
    let sub = h.rt.model().subscriptions[0].clone();
    assert_eq!(sub.url, new_url);
    assert!(sub.nodes.is_empty());
    assert_eq!(sub.last_updated, None);
    assert_eq!(sub.last_result, None);
}

#[tokio::test(start_paused = true)]
async fn foreign_controller_is_not_used() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.ports.0.lock().unwrap().insert(19097, PID + 1);
    h.rt.restart_core().await;
    let st = h.rt.status();
    assert!(matches!(st.core, CoreState::Crashed { .. }), "{:?}", st.core);
    let msg = st.startup_error.expect("startup_error set");
    assert_eq!(msg.code, crate::error::ErrorCode::ControllerPortBusy, "{msg:?}");
    assert_eq!(msg.params.get("port").map(|s| s.as_str()), Some("19097"));
    assert!(h.launcher.stopped(0), "our child was stopped");
    assert!(h.api_args.lock().unwrap().is_empty(), "no API client was even created");
    assert!(h.api.reloads.lock().unwrap().is_empty(), "no reload reached the foreign controller");
}

/// Names of the leftover `check-*.yaml` files in the core workdir.
fn check_files(data: &Path) -> Vec<String> {
    std::fs::read_dir(data.join("mihomo"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("check-"))
        .collect()
}

#[tokio::test]
async fn invalid_nodes_rejected_by_core_keep_old_nodes() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "proxies:
  - {name: bad, type: ss, server: 2.2.2.2, port: 1, password: x}
",
        ))
        .mount(&server)
        .await;

    let sub_id = SubscriptionId("sub-1".into());
    let old = Node {
        name: "a".into(),
        proxy_type: "ss".into(),
        server: "1.1.1.1".into(),
        raw: serde_json::json!({"name": "a", "type": "ss", "server": "1.1.1.1", "port": 1, "cipher": "aes-128-gcm", "password": "x"}),
    };
    let mut m = model_with_listener(false);
    m.subscriptions.push(Subscription {
        info: None,
        fallback_listener: None,
        id: sub_id.clone(),
        name: "订阅".into(),
        url: format!("{}/sub", server.uri()),
        update_interval_mins: Some(60),
        fallback_exit: None,
        last_updated: None,
        last_result: None,
        nodes: vec![old.clone()],
    });
    let h = harness(&m);
    h.rt.restart_core().await;
    let reloads = h.api.reloads.lock().unwrap().len();
    h.launcher.push_check(Err(CheckError::Rejected("proxy 0: '' has unset fields: cipher".into())));

    let res = h.rt.refresh_subscription(sub_id).await;

    let reason = match &res {
        FetchResult::Failed { reason } => reason.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        reason,
        crate::error::BackendError::detail(
            crate::error::ErrorCode::SubscriptionCoreRejected,
            "proxy 0: '' has unset fields: cipher",
        )
    );
    let sub = h.rt.model().subscriptions[0].clone();
    assert_eq!(sub.nodes, vec![old]);
    assert_eq!(sub.last_result, Some(res));
    assert_eq!(Store::open(h.data.clone()).unwrap().load_model().unwrap(), h.rt.model());
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads, "nothing applied");
    // The checked config held just the fetched nodes, under their generated names.
    let checked = h.launcher.checks.lock().unwrap().last().cloned().unwrap();
    let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&checked).unwrap();
    assert_eq!(v["proxies"].as_sequence().unwrap().len(), 1);
    assert_eq!(v["proxies"][0]["name"], "订阅/bad");
    assert!(v["listeners"].as_sequence().unwrap().is_empty());
    assert!(check_files(&h.data).is_empty(), "temp config removed");
}

#[tokio::test(start_paused = true)]
async fn mutate_rejected_by_core_is_not_saved_or_applied() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    let reloads = h.api.reloads.lock().unwrap().len();
    let before = std::fs::read_to_string(h.data.join("state.json")).unwrap();
    h.launcher.push_check(Err(CheckError::Rejected("proxy group[0]: format error".into())));

    let errs = h.rt.mutate(|m| m.listeners[0].name = "新名字".into()).await.unwrap_err();

    assert_eq!(
        errs,
        vec![ValidationError::CoreRejected { message: "proxy group[0]: format error".into() }]
    );
    assert_eq!(std::fs::read_to_string(h.data.join("state.json")).unwrap(), before);
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    assert_eq!(h.rt.model(), m);
    // The generated config was what got checked, without the real secret.
    let checked = h.launcher.checks.lock().unwrap().last().cloned().unwrap();
    assert_eq!(listener_names(&checked), vec!["新名字".to_string()]);
    let secret = h.api_args.lock().unwrap()[0].1.clone();
    assert!(!checked.contains(&secret));
    assert!(check_files(&h.data).is_empty(), "temp config removed");
}

#[tokio::test(start_paused = true)]
async fn mutate_skips_check_when_core_cannot_run() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    h.launcher.push_check(Err(CheckError::Unavailable("无法运行 mihomo".into())));

    let out = h.rt.mutate(|m| m.listeners[0].name = "新名字".into()).await.unwrap();

    assert!(matches!(out, ApplyOutcome::Reloaded { .. }), "{out:?}");
    assert_eq!(h.rt.model().listeners[0].name, "新名字");
    assert_eq!(listener_names(&last_reload(&h.api)), vec!["新名字".to_string()]);
}

#[tokio::test(start_paused = true)]
async fn failed_apply_is_retried() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.ports.0.lock().unwrap().insert(7892, PID);
    h.rt.start().await.unwrap();
    let rejected = || crate::core::api::ApiError::Rejected { status: 400, message: "bad".into() };

    // Renaming is restrictive: the rejected reload fails closed.
    h.api.reload_results.lock().unwrap().push_back(Err(rejected()));
    let out = h.rt.mutate(|m| m.listeners[0].name = "改名".into()).await.unwrap();
    assert!(matches!(out, ApplyOutcome::FailedClosed { .. }), "{out:?}");
    assert!(listener_names(&last_reload(&h.api)).is_empty());
    tokio::time::sleep(Duration::from_secs(31)).await;
    assert!(matches!(h.rt.status().last_apply, Some(ApplyOutcome::Reloaded { .. })));
    assert_eq!(listener_names(&last_reload(&h.api)), vec!["改名".to_string()]);

    // Adding a listener is not: the rejected reload keeps the previous config.
    h.api.reload_results.lock().unwrap().push_back(Err(rejected()));
    let out = h
        .rt
        .mutate(|m| {
            let mut l = Listener::new_default("L2".into(), 7892);
            l.exit = m.listeners[0].exit.clone();
            m.listeners.push(l);
        })
        .await
        .unwrap();
    assert!(matches!(out, ApplyOutcome::FailedKeptPrevious { .. }), "{out:?}");
    tokio::time::sleep(Duration::from_secs(31)).await;
    assert!(matches!(h.rt.status().last_apply, Some(ApplyOutcome::Reloaded { .. })));
    assert_eq!(listener_names(&last_reload(&h.api)), vec!["改名".to_string(), "L2".to_string()]);

    // Once applied, no further retries.
    let reloads = h.api.reloads.lock().unwrap().len();
    tokio::time::sleep(Duration::from_secs(61)).await;
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn effective_listeners_stay_empty_while_mihomo_holds_the_empty_config() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.start().await.unwrap();
    let id = h.rt.model().listeners[0].id.clone();
    assert_eq!(h.rt.status().effective_listeners, vec![id.clone()]);
    let rejected = || crate::core::api::ApiError::Rejected { status: 400, message: "bad".into() };

    h.api.reload_results.lock().unwrap().push_back(Err(rejected()));
    let out = h.rt.mutate(|m| m.listeners[0].name = "改名".into()).await.unwrap();
    assert!(matches!(out, ApplyOutcome::FailedClosed { .. }), "{out:?}");
    assert!(h.rt.status().effective_listeners.is_empty());

    // The retry is rejected again; from the empty config that is no longer
    // tightening, so it reports FailedKeptPrevious: still nothing in effect.
    h.api.reload_results.lock().unwrap().push_back(Err(rejected()));
    tokio::time::sleep(Duration::from_secs(31)).await;
    let st = h.rt.status();
    assert!(matches!(st.last_apply, Some(ApplyOutcome::FailedKeptPrevious { .. })), "{:?}", st.last_apply);
    assert!(st.effective_listeners.is_empty());

    tokio::time::sleep(Duration::from_secs(30)).await;
    let st = h.rt.status();
    assert!(matches!(st.last_apply, Some(ApplyOutcome::Reloaded { .. })), "{:?}", st.last_apply);
    assert_eq!(st.effective_listeners, vec![id]);

    h.rt.stop_core().await;
    assert!(h.rt.status().effective_listeners.is_empty());
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn mutate_without_core_is_saved_but_not_running() {
    let m = model_with_listener(false);
    let h = harness(&m);
    let out = h.rt.mutate(|m| m.listeners[0].name = "改名".into()).await.unwrap();
    assert!(matches!(out, ApplyOutcome::NotRunning { .. }), "{out:?}");
    assert_eq!(Store::open(h.data.clone()).unwrap().load_model().unwrap().listeners[0].name, "改名");
}

#[tokio::test(start_paused = true)]
async fn settings_preferences_save_without_check_reload_or_restart() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    let reloads = h.api.reloads.lock().unwrap().len();
    let checks = h.launcher.checks.lock().unwrap().len();
    let toggles = Mutex::new(vec![]);
    let mut settings = m.settings.clone();
    settings.autostart = true;
    settings.delay_test_interval_mins = Some(15);
    settings.delay_test_url = "https://example.test/204".into();
    let outcome = h.rt.save_settings(settings.clone(), |on| { toggles.lock().unwrap().push(on); Ok(()) }).await.unwrap();
    assert!(matches!(outcome, ApplyOutcome::Reloaded { .. }));
    assert_eq!(*toggles.lock().unwrap(), vec![true]);
    assert_eq!(h.rt.model().settings, settings);
    assert_eq!(Store::open(h.data.clone()).unwrap().load_model().unwrap().settings, settings);
    settings.delay_test_interval_mins = None;
    h.rt.save_settings(settings, |_| panic!("unchanged autostart must not touch the OS")).await.unwrap();
    assert_eq!(h.launcher.count(), 1);
    assert_eq!(h.launcher.checks.lock().unwrap().len(), checks);
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    h.rt.shutdown().await;
}

fn model_with_dns_exit(bind_nic: bool) -> Model {
    let mut m = model_with_listener(false);
    let node_id = ManualNodeId("dns-node".into());
    m.manual_nodes.push(ManualNode {
        id: node_id.clone(),
        name: "DNS HTTP".into(),
        groups: vec![],
        kind: ManualNodeKind::Proxy { raw: serde_json::json!({
            "name": "DNS HTTP", "type": "http", "server": "127.0.0.1", "port": 8123,
        }) },
    });
    let id = ExitId("dns-exit".into());
    m.exits.push(Exit {
        id: id.clone(),
        name: "DNS 出口".into(),
        kind: ExitKind::Node { node: NodeRef::Manual { manual_id: node_id } },
        interface: bind_nic.then(|| InterfaceGuid(NIC_GUID.into())),
    });
    m.settings.dns_protection.proxy_exit = Some(id);
    m
}

fn dns_alias_target(yaml: &str) -> Option<String> {
    let config: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap();
    config["proxy-groups"].as_sequence().unwrap().iter()
        .find(|g| g["name"].as_str() == Some("__routa_dns__"))
        .and_then(|g| g["proxies"][0].as_str())
        .map(str::to_string)
}

#[tokio::test]
async fn dns_save_validates_new_selection_and_restarts_only_active_policy() {
    let m = model_with_dns_exit(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    let mut settings = m.settings.clone();
    // Adjusting pending values while off must not check or replace live YAML.
    settings.dns_protection.direct_dns = "1.2.3.4".into();
    h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    assert_eq!(h.launcher.count(), 1);
    assert!(h.launcher.checks.lock().unwrap().is_empty());
    assert!(dns_alias_target(&last_reload(&h.api)).is_none());

    settings.dns_protection.enabled = true;
    settings.dns_protection.proxy_exit = Some(m.exits[0].id.clone()); // Direct is never eligible.
    let error = h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap_err();
    assert!(matches!(error, SettingsSaveError::Validation(_)));
    assert_eq!(h.launcher.count(), 1);
    assert!(!h.rt.model().settings.dns_protection.enabled);

    settings.dns_protection.proxy_exit = Some(m.exits[1].id.clone());
    assert!(matches!(h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap(), ApplyOutcome::Reloaded { .. }));
    assert_eq!(h.launcher.count(), 2);
    assert!(h.launcher.stopped(0));
    let protected = last_reload(&h.api);
    assert_eq!(dns_alias_target(&protected).as_deref(), Some("DNS 出口"));
    assert_eq!(listener_names(&protected), vec!["L1".to_string()]);

    let mut next = settings;
    next.dns_protection.enabled = false;
    assert!(matches!(h.rt.save_settings(next, |_| Ok(())).await.unwrap(), ApplyOutcome::Reloaded { .. }));
    assert_eq!(h.launcher.count(), 3);
    assert!(h.launcher.stopped(1));
    assert!(dns_alias_target(&last_reload(&h.api)).is_none());
    h.rt.shutdown().await;
}

#[tokio::test]
async fn dns_enable_does_not_save_when_core_validation_is_unavailable() {
    let m = model_with_dns_exit(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    let mut settings = m.settings.clone();
    settings.dns_protection.enabled = true;
    h.launcher.push_check(Err(CheckError::Unavailable("fake unavailable".into())));
    let error = h.rt.save_settings(settings, |_| Ok(())).await.unwrap_err();
    assert!(matches!(error, SettingsSaveError::Validation(ref errors)
        if matches!(errors.as_slice(), [ValidationError::InvalidProxy { name, .. }] if name == "DNS")));
    assert!(!h.rt.model().settings.dns_protection.enabled);
    assert_eq!(h.launcher.count(), 1);
    assert!(dns_alias_target(&last_reload(&h.api)).is_none());
    h.rt.shutdown().await;
}

#[tokio::test]
async fn dns_restart_refuses_to_reload_or_replace_a_core_that_will_not_stop() {
    let m = model_with_dns_exit(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    h.launcher.stop_fails.store(true, Ordering::SeqCst);
    let reloads = h.api.reloads.lock().unwrap().len();
    let mut settings = m.settings.clone();
    settings.dns_protection.enabled = true;
    let outcome = h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    assert!(matches!(outcome, ApplyOutcome::StopUnconfirmed { .. }));
    assert_eq!(h.rt.status().last_apply, Some(outcome));
    assert_eq!(h.rt.status().core, CoreState::Running);
    assert_eq!(h.launcher.count(), 1);
    assert!(!h.launcher.stopped(0));
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    assert!(dns_alias_target(&last_reload(&h.api)).is_none());

    h.launcher.stop_fails.store(false, Ordering::SeqCst);
    let retry = h.rt.save_settings(settings, |_| Ok(())).await.unwrap();
    assert!(matches!(retry, ApplyOutcome::Reloaded { .. }));
    assert!(h.launcher.stopped(0));
    assert_eq!(dns_alias_target(&last_reload(&h.api)).as_deref(), Some("DNS 出口"));
    h.rt.shutdown().await;
}

#[tokio::test]
async fn dns_disable_retry_restarts_after_the_previous_apply_stopped_the_core() {
    let mut m = model_with_dns_exit(false);
    m.settings.dns_protection.enabled = true;
    let h = harness(&m);
    h.rt.restart_core().await;
    let mut settings = m.settings.clone();
    settings.dns_protection.enabled = false;
    // In the fresh unprotected process, the first reload is ambiguous and
    // loading the empty config also fails, so no live process remains.
    for _ in 0..2 {
        h.api.reload_results.lock().unwrap().push_back(Err(
            crate::core::api::ApiError::Unreachable("fake timeout".into()),
        ));
    }
    let failed = h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    assert!(matches!(failed, ApplyOutcome::FailedCoreStopped { .. }));
    assert!(h.launcher.stopped(0));
    assert!(h.launcher.stopped(1));

    let retry = h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    assert!(matches!(retry, ApplyOutcome::Reloaded { .. }));
    assert_eq!(h.launcher.count(), 3);
    assert!(dns_alias_target(&last_reload(&h.api)).is_none());
    // Once applied, this is a preference save again.
    let reloads = h.api.reloads.lock().unwrap().len();
    h.rt.save_settings(settings, |_| Ok(())).await.unwrap();
    assert_eq!(h.launcher.count(), 3);
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    h.rt.shutdown().await;
}

#[tokio::test]
async fn dns_restarts_on_egress_loss_but_not_unrelated_edits() {
    let mut m = model_with_dns_exit(true);
    m.settings.dns_protection.enabled = true;
    let h = harness(&m);
    h.rt.restart_core().await;
    assert_eq!(dns_alias_target(&last_reload(&h.api)).as_deref(), Some("DNS 出口"));

    h.rt.mutate(|m| m.listeners[0].auth = Some(Auth {
        username: "new".into(), password: "secret".into(),
    })).await.unwrap();
    assert_eq!(h.launcher.count(), 1);

    // Disabling the bound NIC must not reuse a DoH connection from the old
    // process or resolve through the system interface.
    h.nics.interfaces.lock().unwrap().clear();
    assert!(h.rt.refresh_interfaces().await);
    assert_eq!(h.launcher.count(), 2);
    assert!(h.launcher.stopped(0));
    assert_eq!(dns_alias_target(&last_reload(&h.api)).as_deref(), Some("REJECT"));

    h.nics.interfaces.lock().unwrap().push(nic());
    assert!(h.rt.refresh_interfaces().await);
    assert_eq!(h.launcher.count(), 3);
    assert!(h.launcher.stopped(1));
    assert_eq!(dns_alias_target(&last_reload(&h.api)).as_deref(), Some("DNS 出口"));

    let out = h.rt.mutate(|m| m.exits.retain(|e| e.id.0 != "dns-exit")).await.unwrap();
    assert!(matches!(out, ApplyOutcome::Reloaded { .. }));
    assert_eq!(h.launcher.count(), 4);
    assert_eq!(dns_alias_target(&last_reload(&h.api)).as_deref(), Some("REJECT"));
    assert_eq!(h.rt.model().settings.dns_protection.proxy_exit, Some(ExitId("dns-exit".into())));
    h.rt.shutdown().await;
}

#[tokio::test]
async fn protected_apply_failure_stops_core_without_reloading_empty_config() {
    let mut m = model_with_dns_exit(false);
    m.settings.dns_protection.enabled = true;
    let h = harness(&m);
    h.rt.restart_core().await;
    let before = h.api.reloads.lock().unwrap().len();
    reject_next_reload(&h.api);
    let out = h.rt.mutate(|m| m.settings.autostart = true).await.unwrap();
    assert!(matches!(out, ApplyOutcome::FailedCoreStopped { .. }));
    assert_eq!(h.api.reloads.lock().unwrap().len(), before + 1); // No unprotected fallback PUT.
    assert!(h.launcher.stopped(0));
    assert!(h.rt.status().effective_listeners.is_empty());
    assert_eq!(h.rt.status().core_stop_reason, Some(CoreStopReason::FailClosed));
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn ordinary_dns_does_not_mask_managed_only_tun_admission() {
    let mut m = model_with_dns_exit(false);
    m.settings.dns_protection.enabled = true;
    let h = harness(&m);
    h.rt.restart_core().await;
    let capture_exit = m.exits[0].id.clone();
    assert!(h.rt.set_tun_exit(Some(capture_exit)).await.is_err());
    assert_eq!(h.launcher.count(), 1);
    assert_eq!(dns_alias_target(&last_reload(&h.api)).as_deref(), Some("DNS 出口"));
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn dns_supervisor_recovers_from_detached_service_only_after_confirmed_exit() {
    let mut model = model_with_dns_exit(false);
    model.settings.dns_protection.enabled = true;
    let h = harness(&model);
    h.rt.start().await.unwrap();
    h.attach_test_host().await;
    // The old service session no longer responds to STOP. No replacement
    // is safe while its original process remains alive, even if the pipe is gone.
    h.launcher.stop_fails.store(true, Ordering::SeqCst);
    h.rt.set_core_channel(None);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(h.launcher.count(), 1);
    assert!(matches!(h.rt.status().last_apply, Some(ApplyOutcome::StopUnconfirmed { .. })));
    // Once the OS confirms exit, the supervisor can start the local core
    // with the still-configured ordinary DNS policy and no unprotected reload.
    h.launcher.crash(0, 3);
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(h.launcher.count(), 2);
    assert_eq!(h.rt.status().core, CoreState::Running);
    assert_eq!(dns_alias_target(&last_reload(&h.api)).as_deref(), Some("DNS 出口"));
    h.launcher.stop_fails.store(false, Ordering::SeqCst);
    h.rt.shutdown().await;
}

#[tokio::test]
async fn dns_reload_stop_failure_retains_handle_and_retries_before_any_new_reload() {
    let mut model = model_with_dns_exit(false);
    model.settings.dns_protection.enabled = true;
    let h = harness(&model);
    h.rt.restart_core().await;
    h.launcher.stop_fails.store(true, Ordering::SeqCst);
    reject_next_reload(&h.api);
    let before = h.api.reloads.lock().unwrap().len();
    let first = h.rt.mutate(|m| m.settings.autostart = !m.settings.autostart).await.unwrap();
    assert!(matches!(first, ApplyOutcome::StopUnconfirmed { .. }));
    assert!(h.rt.inner.engine.lock().await.core.is_some());
    assert_ne!(h.rt.status().core_stop_reason, Some(CoreStopReason::FailClosed));
    let next = h.rt.mutate(|m| m.settings.autostart = !m.settings.autostart).await.unwrap();
    assert!(matches!(next, ApplyOutcome::StopUnconfirmed { .. }));
    assert_eq!(h.api.reloads.lock().unwrap().len(), before + 1); // no empty or other PUT
    assert_eq!(h.launcher.count(), 1);
    h.launcher.stop_fails.store(false, Ordering::SeqCst);
    let next = h.rt.mutate(|m| m.settings.autostart = !m.settings.autostart).await.unwrap();
    assert!(matches!(next, ApplyOutcome::Reloaded { .. }));
    assert_eq!(h.launcher.count(), 2);
    assert!(h.launcher.stopped(0));
    assert_eq!(dns_alias_target(&last_reload(&h.api)).as_deref(), Some("DNS 出口"));
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn dns_managed_transitions_keep_auto_and_manual_capture_and_respect_system_mode() {
    use routa_procsvc_proto::{CoreRequest as Op, Response, CoreState as State};
    use serde_json::{json, Value};
    #[derive(Default)]
    struct Service { state: Mutex<(Option<u64>,u16)>, writes: Mutex<Vec<Value>>, owners: Mutex<HashMap<u16,u32>> }
    #[async_trait]
    impl CoreChannel for Service {
        async fn core(&self, instance:u64, op:Op)->Result<Response,String> {
            let mut state=self.state.lock().unwrap();
            if let Op::Start{ controller_port }=op {
                assert!(state.0.is_none(), "two managed instances may not overlap");
                *state=(Some(instance),controller_port);
                self.owners.lock().unwrap().insert(controller_port, PID);
            } else if state.0!=Some(instance) {
                return Err("stale managed instance".into());
            } else {
                match op {
                    Op::Stop=>{ state.0=None; self.owners.lock().unwrap().clear(); },
                    Op::State=>{},
                    Op::Version=>return Ok(Response::CoreData(json!("fixture"))),
                    Op::Connections=>return Ok(Response::CoreData(json!({"connections":[],"uploadTotal":0,"downloadTotal":0}))),
                    Op::Traffic=>return Ok(Response::CoreData(json!({"up":0,"down":0}))),
                    Op::CloseAllConnections | Op::CloseConnection { .. } | Op::Select { .. } => return Ok(Response::CoreData(Value::Null)),
                    Op::Logs { after }=>return Ok(Response::CoreData(json!({"cursor":after,"lines":[]}))),
                    Op::ApplyConfig { config }=>{
                        let rendered=routa_procsvc_proto::managed_config::render(config,state.1,"fixture")?;
                        let config: Value = serde_json::from_slice(&rendered).unwrap();
                        let mut owners = self.owners.lock().unwrap();
                        owners.clear(); owners.insert(state.1, PID);
                        if let Some(listeners) = config["listeners"].as_array() {
                            for listener in listeners {
                                if let Some(port) = listener["port"].as_u64() { owners.insert(port as u16, PID); }
                            }
                        }
                        self.writes.lock().unwrap().push(config);
                    },
                    other=>return Err(format!("unexpected operation: {other:?}")),
                }
            }
            Ok(Response::CoreState(State { pid:state.0.map(|_| PID), last_exit:None }))
        }
        async fn listening_owners(&self, ports: &[u16]) -> Result<HashMap<u16,u32>,String> {
            let owners = self.owners.lock().unwrap();
            Ok(ports.iter().filter_map(|p| owners.get(p).map(|pid| (*p,*pid))).collect())
        }
    }
    let mut model=model_with_dns_exit(false);
    model.settings.dns_protection.enabled=true;
    let h=harness(&model);
    let service=Arc::new(Service::default());
    h.rt.set_core_channel(Some(service.clone()));
    h.rt.restart_core().await;
    let mut settings=model.settings;
    settings.dns_protection.tun_fake_ip=true;
    let count=service.writes.lock().unwrap().len();
    h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    assert_eq!(service.writes.lock().unwrap().len(), count); // armed; no silent TUN/reload
    assert_eq!(h.rt.status().tun_mode, TunMode::Off);
    let capture=model.exits[0].id.clone();
    h.rt.mutate_process_routing(|rules| rules.rules.push(ProcessRule {
        processes:vec![ProcessEntry::name("chat.exe")],
        target:Some(RuleTarget::Node(NodeRef::Manual { manual_id:ManualNodeId("dns-node".into()) })),
        ..Default::default()
    })).await.unwrap();
    let last=||service.writes.lock().unwrap().last().unwrap().clone();
    assert_eq!(h.rt.status().tun_mode,TunMode::Auto);
    assert_eq!(last()["dns"]["enhanced-mode"],"fake-ip");
    assert_eq!(last()["dns"]["nameserver"][0],"https://1.1.1.1/dns-query#__routa_dns__");
    h.rt.set_tun_exit(Some(capture.clone())).await.unwrap();
    assert_eq!(h.rt.status().tun_mode,TunMode::User(capture));
    settings.dns_mode=DnsMode::System;
    h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    assert_eq!(last()["dns"]["nameserver"],json!(["system"]));
    assert!(last().get("hosts").is_none());
    h.rt.set_tun_exit(None).await.unwrap();
    assert_eq!(h.rt.status().tun_mode,TunMode::Auto);
    settings.dns_mode=DnsMode::FakeIp;
    settings.dns_protection.direct_suffixes.push("lan".into());
    h.rt.save_settings(settings, |_| Ok(())).await.unwrap();
    assert_eq!(last()["dns"]["nameserver-policy"]["+.lan"][0],"223.5.5.5");
    h.rt.mutate_process_routing(|rules| rules.rules.clear()).await.unwrap();
    assert_eq!(h.rt.status().tun_mode,TunMode::Off);
    assert_eq!(last()["dns"]["enhanced-mode"],"redir-host");
    assert_eq!(h.launcher.count(),0, "never fall back to unmanaged core");
    h.rt.shutdown().await;
}

#[tokio::test]
async fn settings_autostart_failure_keeps_model_and_file_unchanged() {
    let m = model_with_listener(false);
    let h = harness(&m);
    let before = std::fs::read_to_string(h.data.join("state.json")).unwrap();
    let mut settings = m.settings.clone();
    settings.autostart = true;
    let error = h.rt.save_settings(settings, |_| Err("fake OS error".into())).await.unwrap_err();
    assert!(matches!(error, SettingsSaveError::Operation(_)));
    assert_eq!(h.rt.model(), m);
    assert_eq!(std::fs::read_to_string(h.data.join("state.json")).unwrap(), before);
    assert_eq!(h.launcher.count(), 0);
    assert!(h.api.reloads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn settings_disk_failure_rolls_back_autostart_and_allows_retry() {
    let m = model_with_listener(false);
    let h = harness(&m);
    let state = h.data.join("state.json");
    std::fs::remove_file(&state).unwrap();
    std::fs::create_dir(&state).unwrap();
    let toggles = Mutex::new(vec![]);
    let mut settings = m.settings.clone();
    settings.autostart = true;
    let error = h.rt.save_settings(settings.clone(), |on| { toggles.lock().unwrap().push(on); Ok(()) }).await.unwrap_err();
    assert!(matches!(error, SettingsSaveError::Operation(_)));
    assert_eq!(*toggles.lock().unwrap(), vec![true, false]);
    assert_eq!(h.rt.model(), m);
    assert!(h.rt.status().save_error.is_some());
    assert!(h.api.reloads.lock().unwrap().is_empty());
    std::fs::remove_dir(&state).unwrap();
    h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    assert!(h.rt.status().save_error.is_none());
    assert_eq!(Store::open(h.data.clone()).unwrap().load_model().unwrap().settings, settings);
}

#[tokio::test(start_paused = true)]
async fn settings_core_save_validates_then_restarts_once_and_preserves_preferences() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    h.ports.0.lock().unwrap().insert(19100, PID);
    let mut settings = m.settings.clone();
    settings.autostart = true;
    settings.delay_test_url = "https://example.test/204".into();
    h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    settings.controller_port = 19100;
    h.launcher.push_check(Err(CheckError::Rejected("fake rejection".into())));
    let before = h.rt.model();
    let error = h.rt.save_settings(settings.clone(), |_| panic!("unchanged autostart")).await.unwrap_err();
    assert!(matches!(error, SettingsSaveError::Validation(_)));
    assert_eq!(h.rt.model(), before);
    assert_eq!(h.launcher.count(), 1);
    let outcome = h.rt.save_settings(settings.clone(), |_| panic!("unchanged autostart")).await.unwrap();
    assert!(matches!(outcome, ApplyOutcome::Reloaded { .. }));
    assert_eq!(h.launcher.count(), 2);
    assert_eq!(h.rt.model().settings, settings);
    h.rt.stop_core().await;
    settings.controller_port = 19097;
    let outcome = h.rt.save_settings(settings.clone(), |_| Ok(())).await.unwrap();
    assert!(matches!(outcome, ApplyOutcome::NotRunning { .. }));
    assert_eq!(h.launcher.count(), 2);
    h.rt.shutdown().await;
    assert!(h.rt.save_settings(settings, |_| Ok(())).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn controller_port_or_core_path_change_restarts_core() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.ports.0.lock().unwrap().insert(19100, PID);
    h.rt.start().await.unwrap();

    // Unrelated settings: hot reload only.
    h.rt.mutate(|m| m.settings.autostart = true).await.unwrap();
    assert_eq!(h.launcher.count(), 1);

    let out = h.rt.mutate(|m| m.settings.controller_port = 19100).await.unwrap();
    assert!(matches!(out, ApplyOutcome::Reloaded { .. }), "{out:?}");
    assert_eq!(h.launcher.count(), 2);
    assert!(h.launcher.stopped(0));
    let secret = h.api_args.lock().unwrap().last().unwrap().1.clone();
    assert_eq!(h.api_args.lock().unwrap().last().unwrap().0, 19100);
    assert_eq!(h.launcher.launches.lock().unwrap()[1], crate::config_gen::empty_config(19100, &secret));
    assert_eq!(listener_names(&last_reload(&h.api)), vec!["L1".to_string()]);

    h.rt.mutate(|m| m.settings.core_path = Some("C:/mihomo.exe".into())).await.unwrap();
    assert_eq!(h.launcher.count(), 3);
    assert_eq!(h.rt.status().core, CoreState::Running);

    // A stopped core stays stopped.
    h.rt.stop_core().await;
    let out = h.rt.mutate(|m| m.settings.controller_port = 19097).await.unwrap();
    assert!(matches!(out, ApplyOutcome::NotRunning { .. }), "{out:?}");
    assert_eq!(h.launcher.count(), 3);
    h.rt.shutdown().await;
}

#[tokio::test]
async fn fallback_fetch_only_through_a_port_our_core_owns() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(403)).mount(&server).await;

    let sub_id = SubscriptionId("sub-1".into());
    let mut m = model_with_listener(false);
    m.subscriptions.push(Subscription {
        info: None,
        fallback_listener: None,
        id: sub_id.clone(),
        name: "订阅".into(),
        url: format!("{}/sub?token=x", server.uri()),
        update_interval_mins: None,
        fallback_exit: Some(ExitId("exit-1".into())),
        last_updated: None,
        last_result: None,
        nodes: vec![],
    });
    let h = harness(&m);
    h.rt.restart_core().await;
    let yaml = last_reload(&h.api);
    let v: serde_yaml_ng::Value = serde_yaml_ng::from_str(&yaml).unwrap();
    let fetch = v["listeners"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "__fetch__exit-1")
        .expect("fetch listener");
    let port = fetch["port"].as_u64().unwrap() as u16;
    let reason = |r: FetchResult| match r {
        FetchResult::Failed { reason } => reason,
        other => panic!("{other:?}"),
    };

    // Another process holds the fetch port: no proxy attempt at all.
    h.ports.0.lock().unwrap().insert(port, PID + 1);
    let r = reason(h.rt.refresh_subscription(sub_id.clone()).await);
    assert_eq!(
        r,
        crate::error::BackendError::detail(crate::error::ErrorCode::SubscriptionHttpFailed, "HTTP 403")
    );

    // Our mihomo holds it: the fallback is tried.
    h.ports.0.lock().unwrap().insert(port, PID);
    let r = reason(h.rt.refresh_subscription(sub_id).await);
    assert_eq!(r.code, crate::error::ErrorCode::SubscriptionDirectAndProxyFailed, "{r:?}");
}

fn ts_manual(name: &str, iface: Option<&str>) -> ManualNode {
    let mut o = TailscaleOpts::defaults_for(name);
    o.interface = iface.map(|g| InterfaceGuid(g.into()));
    ManualNode {
        id: ManualNodeId(format!("ts-{}", name.bytes().map(|b| format!("{b:02x}")).collect::<String>())),
        name: name.into(),
        groups: vec![],
        kind: ManualNodeKind::Tailscale(o),
    }
}

fn delay_proxies(api: &FakeApi) -> Vec<String> {
    api.delay_calls.lock().unwrap().iter().map(|c| c.0.clone()).collect()
}

#[tokio::test(start_paused = true)]
async fn applied_mutation_prewarms_tailscale_instances() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(delay_proxies(&h.api).is_empty(), "no Tailscale instance -> no prewarm");

    let out = h
        .rt
        .mutate(|m| {
            m.manual_nodes.push(ts_manual("家里", None));
            // Bound to an adapter that does not exist: not emitted, not prewarmed.
            m.manual_nodes.push(ts_manual("缺网卡", Some("{99999999-0000-0000-0000-000000000000}")));
        })
        .await
        .unwrap();
    assert!(matches!(out, ApplyOutcome::Reloaded { .. }), "{out:?}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let calls = h.api.delay_calls.lock().unwrap().clone();
    assert_eq!(delay_proxies(&h.api), vec!["手动/家里".to_string()]);
    assert_eq!(calls[0].1, h.rt.model().settings.delay_test_url);
    assert_eq!(calls[0].2, crate::stats::delay::DEFAULT_TIMEOUT_MS);
    // The cold-start dial is not a measurement: nothing lands in the DelayBook.
    assert!(h.rt.status().delays.get("手动/家里").is_none(), "{:?}", h.rt.status().delays);

    // A core (re)start prewarms too.
    h.rt.restart_core().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(delay_proxies(&h.api).len(), 2);
    assert!(h.rt.status().delays.get("手动/家里").is_none());
}

#[tokio::test(start_paused = true)]
async fn applied_mutation_without_tailscale_does_not_prewarm() {
    let m = model_with_listener(false);
    let h = harness(&m);
    h.rt.restart_core().await;
    h.rt.mutate(|m| m.listeners[0].name = "L2".into()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(delay_proxies(&h.api).is_empty());
}

#[tokio::test(start_paused = true)]
async fn group_now_reports_known_selections() {
    let m = model_with_listener(false);
    let h = harness(&m);
    assert!(h.rt.group_now(vec!["组".into()]).await.is_empty(), "no core -> empty");
    h.rt.restart_core().await;
    h.api.proxy_nows.lock().unwrap().insert("组".into(), "组/订阅/HK".into());
    let got = h.rt.group_now(vec!["组".into(), "别的".into()]).await;
    assert_eq!(got, [("组".to_string(), "组/订阅/HK".to_string())].into_iter().collect());
}

const TS_NEEDS: &str = "[Tailscale](手动/家里) LocalBackend state is NeedsLogin; running StartLoginInteractive...";
const TS_URL: &str =
    "[Tailscale](手动/家里) To start this tsnet server, restart with TS_AUTHKEY set, or go to: https://login.tailscale.com/a/1654b85a0197ca";
const TS_RUNNING: &str = "[Tailscale](手动/家里) AuthLoop: state is Running; done";

fn ts_state(h: &Harness, name: &str) -> Option<crate::tailscale::TailscaleState> {
    h.rt.status().tailscale.get(name).cloned()
}

#[tokio::test(start_paused = true)]
async fn tailscale_state_follows_core_log() {
    use crate::tailscale::TailscaleState;
    let mut m = model_with_listener(false);
    m.manual_nodes.push(ts_manual("家里", None));
    let mut h = harness(&m);
    assert!(h.rt.status().tailscale.is_empty());
    h.rt.restart_core().await;
    h.api.push_log(TS_NEEDS);
    h.api.push_log(TS_URL);
    drain(&mut h.events);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let want = TailscaleState::NeedsLogin {
        url: Some("https://login.tailscale.com/a/1654b85a0197ca".into()),
    };
    assert_eq!(ts_state(&h, "手动/家里"), Some(want.clone()));
    // The change reached the frontend as a status event.
    let emitted = drain(&mut h.events).into_iter().any(|e| {
        matches!(e, RuntimeEvent::Status(s) if s.tailscale.get("手动/家里") == Some(&want))
    });
    assert!(emitted);

    // A new core process starts from scratch: the old URL is gone.
    h.rt.restart_core().await;
    assert_eq!(ts_state(&h, "手动/家里"), None);
    h.api.push_log(TS_RUNNING);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(ts_state(&h, "手动/家里"), Some(TailscaleState::LoggedIn { ip: None }));

    // A deleted node is forgotten after the next apply.
    h.rt.mutate(|m| m.manual_nodes.clear()).await.unwrap();
    assert_eq!(ts_state(&h, "手动/家里"), None);

    // Stopping the core clears every state.
    h.rt.mutate(|m| m.manual_nodes.push(ts_manual("家里", None))).await.unwrap();
    h.api.push_log(TS_RUNNING);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(ts_state(&h, "手动/家里").is_some());
    h.rt.stop_core().await;
    assert!(h.rt.status().tailscale.is_empty());
}

const TS_EXIT_FAIL: &str = "[Tailscale](手动/家里) set exit node failed: no node found in netmap with IP 100.64.0.9";
const TS_STARTED: &str = r"[Tailscale](手动/家里) tsnet running state path C:\x\tailscaled.state";

#[tokio::test(start_paused = true)]
async fn exit_node_failure_reloads_up_to_the_limit() {
    let name = "手动/家里";
    let mut m = model_with_listener(false);
    m.manual_nodes.push(ts_manual("家里", None));
    let h = harness(&m);
    h.rt.restart_core().await;
    let reloads = || h.api.reloads.lock().unwrap().len();
    let retrying = || h.rt.status().tailscale_exit_retrying.get(name).copied();
    let base = reloads();

    for i in 1..=EXIT_NODE_MAX_RETRIES {
        h.api.push_log(TS_EXIT_FAIL);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(retrying(), Some(i), "retry {i} scheduled");
        assert!(h.rt.status().tailscale_exit_errors.contains_key(name));
        assert_eq!(reloads(), base + i as usize - 1, "not yet reloaded");
        tokio::time::sleep(EXIT_NODE_RETRY_DELAY + Duration::from_secs(1)).await;
        assert_eq!(reloads(), base + i as usize, "retry {i} reloaded");
        assert_eq!(retrying(), None);
        // The restarted instance clears the failure.
        h.api.push_log(TS_STARTED);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!h.rt.status().tailscale_exit_errors.contains_key(name));
    }

    // Out of retries: the failure stays, nothing reloads.
    h.api.push_log(TS_EXIT_FAIL);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(reloads(), base + EXIT_NODE_MAX_RETRIES as usize);
    assert_eq!(retrying(), None);
    assert!(h.rt.status().tailscale_exit_errors.contains_key(name));

    // Asking again reloads at once and renews the budget.
    h.rt.retry_tailscale_exit_nodes().await;
    assert_eq!(reloads(), base + EXIT_NODE_MAX_RETRIES as usize + 1);
    h.api.push_log(TS_STARTED);
    h.api.push_log(TS_EXIT_FAIL);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(retrying(), Some(1));

    // Stopping the core forgets the pending retry.
    h.rt.stop_core().await;
    assert!(h.rt.status().tailscale_exit_retrying.is_empty());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(reloads(), base + EXIT_NODE_MAX_RETRIES as usize + 1, "no reload without a core");
}

#[tokio::test(start_paused = true)]
async fn crash_sets_recovering_until_running() {
    let m = model_with_listener(false);
    let mut h = harness(&m);
    h.rt.start().await.unwrap();
    assert!(!h.rt.status().core_recovering);
    drain(&mut h.events);

    h.launcher.crash(0, 3);
    tokio::time::sleep(Duration::from_secs(5)).await;

    let statuses: Vec<RuntimeStatus> = drain(&mut h.events)
        .into_iter()
        .filter_map(|e| match e {
            RuntimeEvent::Status(s) => Some(s),
            _ => None,
        })
        .collect();
    let crashed = statuses.iter().find(|s| matches!(s.core, CoreState::Crashed { .. })).unwrap();
    assert!(crashed.core_recovering);
    let starting = statuses.iter().find(|s| s.core == CoreState::Starting).unwrap();
    assert!(starting.core_recovering, "the restart after a crash is a recovery");
    let st = h.rt.status();
    assert_eq!(st.core, CoreState::Running);
    assert!(!st.core_recovering);
    assert_eq!(st.core_stop_reason, None);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn stop_core_records_user_reason() {
    let m = model_with_listener(false);
    let h = harness(&m);
    assert_eq!(h.rt.status().core_stop_reason, None);
    h.rt.restart_core().await;

    h.rt.stop_core().await;

    let st = h.rt.status();
    assert_eq!(st.core, CoreState::Stopped);
    assert_eq!(st.core_stop_reason, Some(CoreStopReason::User));
    assert!(!st.core_recovering);
    // shutdown keeps the reason.
    h.rt.shutdown().await;
    assert_eq!(h.rt.status().core_stop_reason, Some(CoreStopReason::User));
}

fn statuses(rx: &mut mpsc::Receiver<RuntimeEvent>) -> Vec<RuntimeStatus> {
    drain(rx)
        .into_iter()
        .filter_map(|e| match e {
            RuntimeEvent::Status(s) => Some(s),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn fail_closed_records_reason() {
    let m = model_with_listener(false);
    let mut h = harness(&m);
    h.rt.start().await.unwrap();
    let rejected = || crate::core::api::ApiError::Rejected { status: 400, message: "bad".into() };
    // Renaming is restrictive; the empty config fails too: the core is stopped.
    h.api.reload_results.lock().unwrap().extend([Err(rejected()), Err(rejected())]);

    let out = h.rt.mutate(|m| m.listeners[0].name = "改名".into()).await.unwrap();

    assert!(matches!(out, ApplyOutcome::FailedCoreStopped { .. }), "{out:?}");
    let st = h.rt.status();
    assert!(matches!(st.core, CoreState::Crashed { .. }), "{:?}", st.core);
    assert_eq!(st.core_stop_reason, Some(CoreStopReason::FailClosed));
    assert!(!st.core_recovering, "a fail-closed stop is not a crash recovery");
    drain(&mut h.events);

    // The supervisor's restart is still a fail-closed state until it is Running.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let all = statuses(&mut h.events);
    let starting = all.iter().find(|s| s.core == CoreState::Starting).expect("supervisor restarted");
    assert_eq!(starting.core_stop_reason, Some(CoreStopReason::FailClosed));
    assert!(!starting.core_recovering);
    let st = h.rt.status();
    assert_eq!(st.core, CoreState::Running);
    assert_eq!(st.core_stop_reason, None);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn restart_clears_reason() {
    let m = model_with_listener(false);
    let mut h = harness(&m);
    h.rt.restart_core().await;
    h.rt.stop_core().await;
    assert_eq!(h.rt.status().core_stop_reason, Some(CoreStopReason::User));
    drain(&mut h.events);

    h.rt.restart_core().await;

    // Cleared as soon as the user asks, not only once Running is reached.
    let starting = statuses(&mut h.events).into_iter().find(|s| s.core == CoreState::Starting).unwrap();
    assert_eq!(starting.core_stop_reason, None);
    assert!(!starting.core_recovering);
    let st = h.rt.status();
    assert_eq!(st.core, CoreState::Running);
    assert_eq!(st.core_stop_reason, None);
    assert!(!st.core_recovering);
}

#[test]
fn connection_shows_the_actual_inbound_name() {
    let names = RouteNames::default();
    let c = conn("c1", "RoutaTun", 1, 2);
    assert_eq!(connection_info(c, &names).listener, "RoutaTun");
}

fn process_rule(exe: &str) -> ProcessRule {
    ProcessRule { processes: vec![ProcessEntry::path(exe)], ..ProcessRule::default() }
}

#[tokio::test(start_paused = true)]
async fn process_routing_change_does_not_reload_core() {
    let m = model_with_listener(false);
    let mut h = harness(&m);
    h.rt.restart_core().await;
    let reloads = h.api.reloads.lock().unwrap().len();
    let checks = h.launcher.checks.lock().unwrap().len();
    drain(&mut h.events);

    h.rt
        .mutate_process_routing(|pr| {

            pr.rules.push(process_rule(GAME_EXE));
        })
        .await
        .unwrap();

    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    assert_eq!(h.launcher.checks.lock().unwrap().len(), checks);
    assert_eq!(h.launcher.count(), 1);
    let saved = Store::open(h.data.clone()).unwrap().load_model().unwrap();
    assert_eq!(saved.process_routing.rules[0].processes, vec![ProcessEntry::path(GAME_EXE)]);
    assert_eq!(h.rt.model(), saved);
    assert!(drain(&mut h.events).iter().any(|e| matches!(e, RuntimeEvent::Status(_))));
    // The engine's copy changed too: a later mutation keeps the rule.
    h.rt.mutate(|m| m.listeners[0].name = "改名".into()).await.unwrap();
    assert_eq!(h.rt.model().process_routing.rules.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn process_routing_rejects_forbidden_and_invalid_rules() {
    let mut m = model_with_listener(false);
    m.settings.core_path = None;
    let h = harness(&m);
    let before = std::fs::read_to_string(h.data.join("state.json")).unwrap();
    let own = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    let helper_name = if cfg!(windows) { "routa-procsvc.exe" } else { "routa-procsvc" };
    let helper = std::env::current_exe().unwrap().with_file_name(helper_name).to_string_lossy().into_owned();
    let mut forbidden = vec![own, BUNDLED_CORE.to_string(), helper];
    #[cfg(windows)]
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        forbidden.push(
            Path::new(&pf)
                .join(r"Routa\ProcessRouting\ROUTA-PROCSVC.EXE")
                .to_string_lossy()
                .into_owned(),
        );
    }
    #[cfg(target_os = "macos")]
    forbidden.push("/Library/Application Support/Routa/service/ROUTA-PROCSVC".into());
    #[cfg(all(unix, not(target_os = "macos")))]
    forbidden.push("/usr/local/libexec/routa-procsvc/ROUTA-PROCSVC".into());

    for exe in &forbidden {
        let errs = h
            .rt
            .mutate_process_routing(|pr| pr.rules.push(process_rule(exe)))
            .await
            .unwrap_err();
        assert!(errs.iter().any(|e| matches!(e, ValidationError::InvalidExePath { .. })), "{exe}: {errs:?}");
    }
    // The full model validation runs too (one program, one rule).
    let errs = h
        .rt
        .mutate_process_routing(|pr| {
            pr.rules.push(process_rule(GAME_EXE));
            let mut dup = process_rule(GAME_EXE);
            dup.id = ProcessRuleId::new();
            pr.rules.push(dup);
        })
        .await
        .unwrap_err();
    assert!(errs.iter().any(|e| matches!(e, ValidationError::DuplicateProcessRule { .. })), "{errs:?}");

    assert_eq!(std::fs::read_to_string(h.data.join("state.json")).unwrap(), before);
    assert_eq!(h.rt.model(), m);

    // After shutdown nothing is saved.
    h.rt.shutdown().await;
    h.rt
        .mutate_process_routing(|pr| pr.rules.push(process_rule(GAME_EXE)))
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(h.data.join("state.json")).unwrap(), before);
    assert_eq!(h.rt.model(), m);
}

fn m1_ref() -> NodeRef {
    NodeRef::Manual { manual_id: ManualNodeId("m1".into()) }
}

/// `model_with_listener` plus manual node `m1`.
fn model_with_node() -> Model {
    let mut m = model_with_listener(false);
    m.manual_nodes.push(ManualNode {
        id: ManualNodeId("m1".into()),
        name: "节点1".into(),
        groups: vec![],
        kind: ManualNodeKind::Proxy { raw: serde_json::json!({"name":"节点1","type":"socks5","server":"127.0.0.1","port":1080}) },
    });
    m
}

fn node_rule(exe: &str) -> ProcessRule {
    ProcessRule { processes: vec![ProcessEntry::path(exe)], target: Some(RuleTarget::Node(m1_ref())), ..ProcessRule::default() }
}

#[tokio::test(start_paused = true)]
async fn rule_edit_rejects_a_different_interface_for_a_shared_tailscale_node() {
    let mut model = model_with_node();
    model.manual_nodes[0].kind = ManualNodeKind::Tailscale(crate::model::TailscaleOpts::defaults_for("shared"));
    let h = harness(&model);
    let mut rule = node_rule(GAME_EXE);
    rule.interface = Some(InterfaceGuid("other".into()));
    let errors = h.rt.mutate_process_routing(|pr| pr.rules.push(rule.clone())).await.unwrap_err();
    assert!(errors.iter().any(|e| matches!(e, ValidationError::RuleInterfaceMismatch { .. })));
    assert!(h.rt.model().process_routing.rules.is_empty());
    rule.interface = None;
    h.rt.mutate_process_routing(|pr| pr.rules.push(rule)).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn saving_local_rule_does_not_allocate_a_port_or_reload() {
    let h = harness(&model_with_node());
    h.rt.restart_core().await;
    let reloads = h.api.reloads.lock().unwrap().len();

    crate::commands::ops::save_process_rule(&h.rt, node_rule(GAME_EXE)).await.unwrap();

    assert_eq!(h.rt.model().listeners.len(), 1);
    assert_eq!(h.rt.model().exits.len(), 1);
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    assert_eq!(Store::open(h.data.clone()).unwrap().load_model().unwrap(), h.rt.model());
}

#[tokio::test(start_paused = true)]
async fn renaming_rule_does_not_reload() {
    let h = harness(&model_with_node());
    h.rt.restart_core().await;
    let mut rule = node_rule(GAME_EXE);
    crate::commands::ops::save_process_rule(&h.rt, rule.clone()).await.unwrap();
    let reloads = h.api.reloads.lock().unwrap().len();
    let checks = h.launcher.checks.lock().unwrap().len();

    rule.name = "游戏".into();
    crate::commands::ops::save_process_rule(&h.rt, rule).await.unwrap();

    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    assert_eq!(h.launcher.checks.lock().unwrap().len(), checks);
    assert_eq!(h.rt.model().process_routing.rules[0].name, "游戏");
}

#[tokio::test(start_paused = true)]
async fn deleting_manual_node_used_by_rule_succeeds() {
    let h = harness(&model_with_node());
    h.rt.restart_core().await;
    crate::commands::ops::save_process_rule(&h.rt, node_rule(GAME_EXE)).await.unwrap();
    assert_eq!(h.rt.model().listeners.len(), 1);

    crate::commands::ops::delete_manual_node_replacing(&h.rt, ManualNodeId("m1".into()), None).await.unwrap();

    let m = h.rt.model();
    assert!(m.process_routing.rules[0].user_enabled);
    assert_eq!(m.process_routing.rules[0].node().cloned(), Some(m1_ref()));
    assert_eq!(m.listeners.len(), 1);
    assert_eq!(m.exits.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn app_rules_leave_ports_available_to_user_listeners() {
    let h = harness(&model_with_node());
    h.rt.restart_core().await;
    crate::commands::ops::save_process_rule(&h.rt, node_rule(GAME_EXE)).await.unwrap();
    assert_eq!(h.rt.model().listeners.len(), 1);

    let mut l = Listener::new_default("L2".into(), 37800);
    l.exit = Some(ExitId("exit-1".into()));
    crate::commands::ops::save_listener(&h.rt, l).await.unwrap();

    let m = h.rt.model();
    assert!(m.listeners.iter().any(|l| l.port == 37800));
    assert_eq!(m.listeners.len(), 2);
}

fn noop_procroute() -> crate::procroute::ProcRouteManager {
    crate::procroute::ProcRouteManager::new(Arc::new(crate::procroute::platform::noop::NoopBackend))
}

#[tokio::test(start_paused = true)]
async fn set_rule_enabled_preserves_user_listeners() {
    let h = harness(&model_with_node());
    h.rt.restart_core().await;
    h.enable_test_tun().await.unwrap();
    let ui = crate::desktop::Desktop::open(h.data.clone()).unwrap();
    let pr = noop_procroute();
    let rule = node_rule(GAME_EXE);
    crate::commands::ops::save_process_rule(&h.rt, rule.clone()).await.unwrap();
    assert_eq!(h.rt.model().listeners.len(), 1);
    let reloads = h.api.reloads.lock().unwrap().len();

    ui.set_process_rule_enabled(&h.rt, &pr, rule.id.clone(), false).await.unwrap();
    let m = h.rt.model();
    assert!(!m.process_routing.rules[0].user_enabled);
    assert_eq!(m.listeners.len(), 1);
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads + 1);

    ui.set_process_rule_enabled(&h.rt, &pr, rule.id.clone(), true).await.unwrap();
    let m = h.rt.model();
    assert!(m.process_routing.rules[0].user_enabled);
    assert_eq!(m.listeners.len(), 1);
    assert!(ui.set_process_rule_enabled(&h.rt, &pr, ProcessRuleId::new(), true).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn change_process_node_updates_target_without_allocating_a_port() {
    let mut m = model_with_node();
    m.manual_nodes.push(ManualNode {
        id: ManualNodeId("m2".into()),
        name: "节点2".into(),
        groups: vec![],
        kind: ManualNodeKind::Proxy { raw: serde_json::json!({"name":"节点2","type":"socks5","server":"127.0.0.1","port":1081}) },
    });
    let h = harness(&m);
    h.rt.restart_core().await;
    let ui = crate::desktop::Desktop::open(h.data.clone()).unwrap();
    let pr = noop_procroute();
    let rule = node_rule(GAME_EXE);
    crate::commands::ops::save_process_rule(&h.rt, rule.clone()).await.unwrap();
    let m2 = NodeRef::Manual { manual_id: ManualNodeId("m2".into()) };

    ui.change_process_node(&h.rt, &pr, rule.id.clone(), m2.clone()).await.unwrap();
    let m = h.rt.model();
    assert_eq!(m.process_routing.rules[0].node().cloned(), Some(m2));
    assert_eq!(m.listeners.len(), 1);
    let gone = NodeRef::Manual { manual_id: ManualNodeId("nope".into()) };
    assert_eq!(
        ui.change_process_node(&h.rt, &pr, rule.id.clone(), gone).await.unwrap_err(),
        crate::error::BackendError::new(crate::error::ErrorCode::NodeStaleSelectAgain)
    );
}

fn model_with_two_nodes() -> Model {
    let mut m = model_with_node();
    m.manual_nodes.push(ManualNode {
        id: ManualNodeId("m2".into()),
        name: "节点2".into(),
        groups: vec![],
        kind: ManualNodeKind::Proxy { raw: serde_json::json!({"name":"节点2","type":"socks5","server":"127.0.0.1","port":1081}) },
    });
    m
}

fn reject_next_reload(api: &FakeApi) {
    api.reload_results
        .lock()
        .unwrap()
        .push_back(Err(crate::core::api::ApiError::Rejected { status: 400, message: "bad".into() }));
}

#[tokio::test]
async fn subscription_preview_is_read_only_and_requires_fresh_reference_confirmation() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(200)
        .insert_header("subscription-userinfo", "upload=0; download=100; total=1000")
        .set_body_string("proxies:\n  - {name: next, type: socks5, server: example.test, port: 1080}\n"))
        .mount(&server).await;
    let mut m = model_with_listener(false);
    let mut sub = Subscription { name: "来源".into(), url: server.uri(), ..Default::default() };
    sub.nodes = crate::subscription::parse_subscription("proxies:\n  - {name: old, type: socks5, server: example.test, port: 1080}\n").unwrap().nodes;
    let id = sub.id.clone();
    m.exits[0].kind = ExitKind::Node { node: NodeRef::Subscription { subscription_id: id.clone(), name: "old".into() } };
    m.subscriptions.push(sub.clone());
    let h = harness(&m);
    let before = h.rt.model();
    let duplicate = Subscription { name: "重复地址".into(), url: sub.url.clone(), ..Default::default() };
    assert!(h.rt.preview_subscription(duplicate).await.is_err());
    assert!(server.received_requests().await.unwrap().is_empty());
    let preview = h.rt.preview_subscription(sub).await.unwrap();
    assert_eq!(before,h.rt.model());
    assert!(!preview.affected.is_empty());
    assert_eq!(preview.subscription.info.as_ref().unwrap().usage.as_ref().unwrap().download,Some(100));
    assert!(h.rt.commit_subscription_preview(preview.clone(),None).await.is_err());
    assert_eq!(before,h.rt.model());
    h.rt.mutate(|m| m.subscriptions[0].name = "新名称".into()).await.unwrap();
    assert!(h.rt.commit_subscription_preview(preview,None).await.is_err());
    assert_eq!(h.rt.model().subscriptions[0].nodes[0].name,"old");
    let preview = h.rt.preview_subscription(h.rt.model().subscriptions[0].clone()).await.unwrap();
    h.rt.commit_subscription_preview(preview,Some(NodeRef::Subscription { subscription_id: id, name: "next".into() })).await.unwrap();
    assert_eq!(h.rt.model().subscriptions[0].nodes[0].name,"next");
    assert!(h.rt.model().subscriptions[0].info.as_ref().unwrap().history[0].apply.is_some());
}

#[tokio::test]
async fn subscription_delete_undo_never_overwrites_later_configuration() {
    let sub = Subscription { name: "待删除".into(), url: "https://example.test/sub".into(), ..Default::default() };
    let mut m = model_with_listener(false); m.subscriptions.push(sub.clone());
    let h = harness(&m);
    let before = h.rt.model();
    let deleted = h.rt.delete_subscription_replacing(sub.id.clone(),None).await.unwrap();
    assert!(h.rt.model().subscriptions.is_empty());
    h.rt.restore_subscription(deleted.token).await.unwrap();
    assert_eq!(h.rt.model(),before);
    let deleted = h.rt.delete_subscription_replacing(sub.id,None).await.unwrap();
    h.rt.mutate(|m| m.settings.delay_test_url = "https://changed.test/".into()).await.unwrap();
    assert!(h.rt.restore_subscription(deleted.token).await.is_err());
    assert_eq!(h.rt.model().settings.delay_test_url,"https://changed.test/");
    assert!(h.rt.model().subscriptions.is_empty());
}

#[tokio::test(start_paused = true)]
async fn process_rule_save_and_delete_return_the_reload_outcome() {
    let h = harness(&model_with_node());
    h.rt.restart_core().await;
    h.enable_test_tun().await.unwrap();
    let mut rule = node_rule(GAME_EXE);
    reject_next_reload(&h.api);
    let out = crate::commands::ops::save_process_rule(&h.rt, rule.clone()).await.unwrap();
    assert!(matches!(out, Some(ApplyOutcome::FailedClosed { .. })), "{out:?}");

    rule.name = "游戏".into();
    assert_eq!(crate::commands::ops::save_process_rule(&h.rt, rule.clone()).await.unwrap(), None);

    let out = crate::commands::ops::delete_process_rule(&h.rt, rule.id).await.unwrap();
    assert!(matches!(out, Some(ApplyOutcome::Reloaded { .. })), "{out:?}");
}

#[tokio::test(start_paused = true)]
async fn change_process_node_reverts_when_the_reload_fails() {
    let h = harness(&model_with_two_nodes());
    h.rt.restart_core().await;
    h.enable_test_tun().await.unwrap();
    let ui = crate::desktop::Desktop::open(h.data.clone()).unwrap();
    let pr = noop_procroute();
    let rule = node_rule(GAME_EXE);
    crate::commands::ops::save_process_rule(&h.rt, rule.clone()).await.unwrap();
    let m2 = NodeRef::Manual { manual_id: ManualNodeId("m2".into()) };

    reject_next_reload(&h.api);
    let err = ui.change_process_node(&h.rt, &pr, rule.id.clone(), m2).await.unwrap_err();
    assert_eq!(err.code, crate::error::ErrorCode::CoreReloadFailed, "{err:?}");
    let m = h.rt.model();
    assert_eq!(m.process_routing.rules[0].node().cloned(), Some(m1_ref()));
    assert_eq!(m.listeners.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn set_rule_enabled_reverts_when_the_reload_fails() {
    let h = harness(&model_with_node());
    h.rt.restart_core().await;
    h.enable_test_tun().await.unwrap();
    let ui = crate::desktop::Desktop::open(h.data.clone()).unwrap();
    let pr = noop_procroute();
    let rule = node_rule(GAME_EXE);
    crate::commands::ops::save_process_rule(&h.rt, rule.clone()).await.unwrap();

    reject_next_reload(&h.api);
    let err = ui.set_process_rule_enabled(&h.rt, &pr, rule.id.clone(), false).await.unwrap_err();
    assert_eq!(err.code, crate::error::ErrorCode::CoreReloadFailed, "{err:?}");
    let m = h.rt.model();
    assert!(m.process_routing.rules[0].user_enabled);
    assert_eq!(m.listeners.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn confirmed_rule_save_without_component_saves_and_returns_outcome() {
    let h = harness(&model_with_node());
    h.rt.restart_core().await;
    let ui = crate::desktop::Desktop::open(h.data.clone()).unwrap();
    let pr = noop_procroute();
    let mut rule = node_rule(GAME_EXE);

    let out = ui.save_process_rule_confirmed(&h.rt, &pr, rule.clone()).await.unwrap();
    assert_eq!(out, None);
    assert_eq!(h.rt.model().process_routing.rules, vec![rule.clone()]);
    assert_eq!(h.rt.model().listeners.len(), 1);

    rule.name = "游戏".into();
    assert_eq!(ui.save_process_rule_confirmed(&h.rt, &pr, rule.clone()).await.unwrap(), None);
    assert_eq!(h.rt.model().process_routing.rules[0].name, "游戏");

    let bad = ProcessRule { processes: vec![ProcessEntry::name(r"C:\app\a.exe")], ..ProcessRule::default() };
    let err = ui.save_process_rule_confirmed(&h.rt, &pr, bad).await.unwrap_err();
    assert!(matches!(err, crate::desktop::RuleSaveError::Validation(ref e) if !e.is_empty()), "{err:?}");
    assert_eq!(h.rt.model().process_routing.rules.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn confirmed_rule_save_reverts_when_the_reload_fails() {
    let h = harness(&model_with_two_nodes());
    h.rt.restart_core().await;
    h.enable_test_tun().await.unwrap();
    let ui = crate::desktop::Desktop::open(h.data.clone()).unwrap();
    let pr = noop_procroute();
    let rule = node_rule(GAME_EXE);

    // A new rule is removed again.
    reject_next_reload(&h.api);
    let err = ui.save_process_rule_confirmed(&h.rt, &pr, rule.clone()).await.unwrap_err();
    assert!(
        matches!(err, crate::desktop::RuleSaveError::Operation(ref e) if e.code == crate::error::ErrorCode::CoreReloadFailed),
        "{err:?}"
    );
    assert!(h.rt.model().process_routing.rules.is_empty());
    assert_eq!(h.rt.model().listeners.len(), 1);

    // An edited rule gets its previous version back.
    ui.save_process_rule_confirmed(&h.rt, &pr, rule.clone()).await.unwrap();
    let mut edited = rule.clone();
    edited.target = Some(RuleTarget::Node(NodeRef::Manual { manual_id: ManualNodeId("m2".into()) }));
    reject_next_reload(&h.api);
    assert!(ui.save_process_rule_confirmed(&h.rt, &pr, edited).await.is_err());
    assert_eq!(h.rt.model().process_routing.rules, vec![rule]);
}

#[tokio::test]
async fn test_delays_with_passes_timeout() {
    let h = harness(&model_with_listener(false));
    h.api.set_delay("直连出口", Ok(42));
    h.rt.start().await.unwrap();
    h.api.delay_calls.lock().unwrap().clear();
    h.rt.inner.test_delays_with(vec!["直连出口".into()], 5000).await;
    let calls = h.api.delay_calls.lock().unwrap().clone();
    assert_eq!(calls[0].2, 5000);
    h.rt.shutdown().await;
}

#[tokio::test]
async fn status_has_default_monitor() {
    let h = harness(&model_with_listener(false));
    assert_eq!(h.rt.status().monitor, crate::monitor::MonitorStatus::default());
}

/// Node `m1`'s own proxy: what the monitor probes for it.
const MON_PROXY: &str = "手动/节点1";

/// `model_with_node` with exit `直连出口` switched to node `m1` (so it is in
/// use) and no scheduled delay test to muddy `delay_calls`.
fn monitored_model() -> Model {
    let mut m = model_with_node();
    m.exits[0].kind = ExitKind::Node { node: m1_ref() };
    m.settings.delay_test_interval_mins = None;
    m
}

async fn set_monitor(h: &Harness, enabled: bool, interval_secs: u32) {
    let mut s = h.rt.model().settings;
    s.node_monitor.enabled = enabled;
    s.node_monitor.members = vec![ExitMember::Node(m1_ref())];
    s.node_monitor.interval_secs = interval_secs;
    h.rt.save_settings(s, |_| Ok(())).await.unwrap();
}

/// Timeouts of the monitor probes so far.
fn monitor_calls(api: &FakeApi) -> Vec<u32> {
    api.delay_calls.lock().unwrap().iter().filter(|c| c.0 == MON_PROXY).map(|c| c.2).collect()
}

async fn wait_secs(s: u64) {
    tokio::time::sleep(Duration::from_secs(s)).await;
}

#[tokio::test]
async fn monitor_in_use_nodes_lists_the_exit_node() {
    let h = harness(&monitored_model());
    assert_eq!(
        h.rt.monitor_in_use_nodes(),
        crate::monitor::InUseNodes { nodes: vec![m1_ref()], auto_exits: vec![] }
    );
}

#[tokio::test(start_paused = true)]
async fn monitor_probes_immediately_when_enabled_then_on_interval() {
    let h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Ok(42));
    h.rt.start().await.unwrap();
    set_monitor(&h, true, 10).await;
    wait_secs(2).await;
    assert_eq!(monitor_calls(&h.api), vec![crate::monitor::MONITOR_TIMEOUT_MS]);
    let st = h.rt.status().monitor;
    assert_eq!(st.targets.len(), 1);
    assert!(st.targets[0].probed);
    assert!(!st.probing);
    assert_eq!(st.next_run, st.last_run.map(|t| t + 10));
    wait_secs(5).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);
    wait_secs(6).await;
    assert_eq!(monitor_calls(&h.api).len(), 2);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_sends_notify_after_threshold() {
    let mut h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Err(crate::core::api::ApiError::Rejected { status: 504, message: "timeout".into() }));
    h.rt.start().await.unwrap();
    set_monitor(&h, true, 10).await;
    wait_secs(2).await;
    wait_secs(10).await;
    assert_eq!(monitor_calls(&h.api).len(), 2);
    let notices: Vec<_> = drain(&mut h.events)
        .into_iter()
        .filter_map(|e| match e {
            RuntimeEvent::Notify(n) => Some(n),
            _ => None,
        })
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    let expected_prefix = crate::i18n::native()
        .notifications
        .monitor
        .node_down_title
        .split("{label}")
        .next()
        .unwrap();
    assert!(notices[0].title.starts_with(expected_prefix), "{}", notices[0].title);
    assert!(notices[0].title.contains("节点1"), "{}", notices[0].title);
    assert!(h.rt.status().monitor.targets[0].down);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_skips_when_core_not_running() {
    let h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Ok(42));
    h.rt.start().await.unwrap();
    h.rt.stop_core().await;
    h.api.delay_calls.lock().unwrap().clear();
    set_monitor(&h, true, 10).await;
    wait_secs(30).await;
    assert!(h.api.delay_calls.lock().unwrap().is_empty());
    assert_eq!(h.rt.status().monitor.paused_reason, Some(crate::monitor::MonitorPause::CoreNotRunning));

    // Back to running: the pause clears and the first round runs.
    h.rt.restart_core().await;
    wait_secs(2).await;
    assert_eq!(h.rt.status().monitor.paused_reason, None);
    assert_eq!(monitor_calls(&h.api).len(), 1);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_pauses_while_the_new_config_is_not_applied() {
    let h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Ok(42));
    h.rt.start().await.unwrap();
    set_monitor(&h, true, 300).await;
    wait_secs(2).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);

    h.api.reload_results.lock().unwrap().push_back(Err(crate::core::api::ApiError::Rejected { status: 400, message: "bad".into() }));
    // Adding a listener is rejected without touching the running ones.
    let out = h
        .rt
        .mutate(|m| {
            let mut l = Listener::new_default("L2".into(), 7892);
            l.exit = m.listeners[0].exit.clone();
            m.listeners.push(l);
        })
        .await
        .unwrap();
    assert!(matches!(out, ApplyOutcome::FailedKeptPrevious { .. }), "{out:?}");
    wait_secs(10).await;
    assert_eq!(h.rt.status().monitor.paused_reason, Some(crate::monitor::MonitorPause::ConfigNotApplied));
    h.rt.monitor_probe_now();
    wait_secs(2).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);

    // Applied again: the pause clears and a round runs right away.
    let out = h.rt.mutate(|m| { m.listeners.pop(); }).await.unwrap();
    assert!(matches!(out, ApplyOutcome::Reloaded { .. }), "{out:?}");
    wait_secs(2).await;
    assert_eq!(h.rt.status().monitor.paused_reason, None);
    assert_eq!(monitor_calls(&h.api).len(), 2);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_probes_right_after_core_restart() {
    let h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Ok(42));
    h.rt.start().await.unwrap();
    set_monitor(&h, true, 300).await;
    wait_secs(2).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);

    h.rt.stop_core().await;
    wait_secs(10).await;
    assert_eq!(h.rt.status().monitor.paused_reason, Some(crate::monitor::MonitorPause::CoreNotRunning));

    // Far inside the 300 s interval, but the core just came back: probe now.
    h.rt.restart_core().await;
    wait_secs(2).await;
    assert_eq!(h.rt.status().monitor.paused_reason, None);
    assert_eq!(monitor_calls(&h.api).len(), 2);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_rounds_never_overlap() {
    let h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Ok(42));
    h.rt.start().await.unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *h.api.delay_gate.lock().unwrap() = Some((entered.clone(), release.clone()));
    set_monitor(&h, true, 10).await;
    wait_secs(60).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);
    assert!(h.rt.status().monitor.probing);
    release.notify_one();
    wait_secs(11).await;
    assert_eq!(monitor_calls(&h.api).len(), 2);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_probe_now_runs_without_waiting() {
    let h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Ok(42));
    h.rt.start().await.unwrap();
    set_monitor(&h, true, 300).await;
    wait_secs(2).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);
    h.rt.monitor_probe_now();
    wait_secs(2).await;
    assert_eq!(monitor_calls(&h.api).len(), 2);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_disabling_clears_targets() {
    let mut h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Err(crate::core::api::ApiError::Rejected { status: 504, message: "timeout".into() }));
    h.rt.start().await.unwrap();
    set_monitor(&h, true, 10).await;
    wait_secs(2).await;
    assert_eq!(h.rt.status().monitor.targets.len(), 1);
    drain(&mut h.events);
    set_monitor(&h, false, 10).await;
    wait_secs(2).await;
    let st = h.rt.status().monitor;
    assert!(st.targets.is_empty());
    assert_eq!((st.last_run, st.next_run), (None, None));
    assert!(!drain(&mut h.events).iter().any(|e| matches!(e, RuntimeEvent::Notify(_))));
    wait_secs(30).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_settings_change_does_not_reapply() {
    let h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Ok(42));
    h.rt.start().await.unwrap();
    let reloads = h.api.reloads.lock().unwrap().len();
    let config = last_reload(&h.api);
    set_monitor(&h, true, 10).await;
    wait_secs(2).await;
    set_monitor(&h, true, 30).await;
    wait_secs(2).await;
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    assert_eq!(last_reload(&h.api), config);
    // The interval change probes again right away.
    assert_eq!(monitor_calls(&h.api).len(), 2);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_round_in_flight_is_dropped_when_monitoring_is_turned_off() {
    let mut h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Err(crate::core::api::ApiError::Rejected { status: 504, message: "timeout".into() }));
    h.rt.start().await.unwrap();
    let mut s = h.rt.model().settings;
    s.node_monitor.fail_threshold = 1; // the held round alone would notify
    h.rt.save_settings(s, |_| Ok(())).await.unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *h.api.delay_gate.lock().unwrap() = Some((entered.clone(), release.clone()));
    set_monitor(&h, true, 10).await;
    entered.notified().await;
    set_monitor(&h, false, 10).await;
    release.notify_one();
    wait_secs(2).await;
    assert!(!drain(&mut h.events).iter().any(|e| matches!(e, RuntimeEvent::Notify(_))));
    let st = h.rt.status().monitor;
    assert!(st.targets.is_empty());
    assert!(!st.probing);
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_round_in_flight_is_dropped_when_the_interval_changes() {
    let mut h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Err(crate::core::api::ApiError::Rejected { status: 504, message: "timeout".into() }));
    h.rt.start().await.unwrap();
    let mut s = h.rt.model().settings;
    s.node_monitor.fail_threshold = 1;
    h.rt.save_settings(s, |_| Ok(())).await.unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *h.api.delay_gate.lock().unwrap() = Some((entered.clone(), release.clone()));
    set_monitor(&h, true, 10).await;
    entered.notified().await;
    set_monitor(&h, true, 30).await;
    h.api.set_delay(MON_PROXY, Ok(42));
    release.notify_one(); // the held probe still answers 504
    // The held round was not judged; the next tick probes for the new settings.
    wait_secs(2).await;
    assert_eq!(monitor_calls(&h.api).len(), 2);
    assert!(!drain(&mut h.events).iter().any(|e| matches!(e, RuntimeEvent::Notify(_))));
    assert!(!h.rt.status().monitor.targets[0].down);
    assert_eq!(h.rt.status().monitor.next_run, h.rt.status().monitor.last_run.map(|t| t + 30));
    h.rt.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn monitor_voided_round_retries_soon_instead_of_waiting_the_interval() {
    let h = harness(&monitored_model());
    h.api.set_delay(MON_PROXY, Err(crate::core::api::ApiError::Unreachable("core gone".into())));
    h.rt.start().await.unwrap();
    set_monitor(&h, true, 3600).await;
    wait_secs(2).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);
    let st = h.rt.status().monitor;
    assert_eq!((st.last_run, st.probing), (None, false));
    // Backoff, not a probe every tick.
    wait_secs(5).await;
    assert_eq!(monitor_calls(&h.api).len(), 1);
    h.api.set_delay(MON_PROXY, Ok(42));
    wait_secs(6).await;
    assert_eq!(monitor_calls(&h.api).len(), 2);
    assert!(h.rt.status().monitor.last_run.is_some());
    // A completed round goes back to the interval.
    wait_secs(60).await;
    assert_eq!(monitor_calls(&h.api).len(), 2);
    h.rt.shutdown().await;
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "requires the isolated desktop_service_fixture and bundled mihomo"]
async fn desktop_service_lifecycle() {
    use crate::core::{api::HttpMihomoApi, ports::WindowsPortOwners, process::ProcessLauncher};
    use crate::procroute::platform::windows::fixture_session;
    let control = PathBuf::from(std::env::var_os("ROUTA_TEST_DESKTOP_DIR").unwrap());
    let pipe = std::fs::read_to_string(control.join("pipe")).unwrap();
    let mut session = fixture_session(&pipe).await;
    let td = tempfile::tempdir().unwrap();
    let store = Store::open(td.path().join("desktop")).unwrap();
    let config = store.config_path();
    let binary = PathBuf::from(std::env::var_os("ROUTA_TEST_MIHOMO").unwrap());
    let launcher = Arc::new(ProcessLauncher {
        bin: binary,
        workdir: store.core_workdir(),
    });
    let free = || std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let reservations = [free(), free(), free()];
    let [controller, listener, new_listener] = reservations
        .each_ref()
        .map(|s| s.local_addr().unwrap().port());
    let mut model = model_with_listener(false);
    model.settings.controller_port = controller;
    model.listeners[0].port = listener;
    store.save_model(&model).unwrap();
    let (tx, _rx) = mpsc::channel(512);
    let rt = Runtime::new(
        store,
        Arc::new(FakeInterfaces::new(vec![])),
        Arc::new(move |_| launcher.clone()),
        Box::new(|port, secret| Arc::new(HttpMihomoApi::new(port, secret))),
        Arc::new(WindowsPortOwners),
        tx,
    );
    drop(reservations);
    rt.set_core_channel(session.core_channel());
    rt.start().await.unwrap();
    assert!(rt.has_managed_core());
    assert!(
        !config.is_file(),
        "managed config must stay in the service directory"
    );
    assert_eq!(
        rt.status().effective_listeners,
        vec![ListenerId("lis-1".into())]
    );
    let pid = WindowsPortOwners.listening_owners(&[controller])[&controller];
    assert_eq!(
        WindowsPortOwners.listening_owners(&[listener])[&listener],
        pid
    );
    let result = rt
        .mutate(|model| model.listeners[0].port = new_listener)
        .await
        .unwrap();
    assert!(
        matches!(result, ApplyOutcome::Reloaded { uncut: 0, .. }),
        "{result:?}"
    );
    assert_eq!(
        WindowsPortOwners.listening_owners(&[new_listener])[&new_listener],
        pid
    );
    assert!(!WindowsPortOwners
        .listening_owners(&[listener])
        .contains_key(&listener));
    assert!(rt.connections_snapshot().await.is_some());
    assert!(!rt.managed_log_tail().await.unwrap().unwrap().is_empty());
    let test_origin = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/", test_origin.local_addr().unwrap());
    let origin = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut socket, _) = test_origin.accept().await.unwrap();
        let mut buf = [0; 1024];
        let _ = socket.read(&mut buf).await.unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        socket
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    });
    let api = rt.inner.live.lock().unwrap().api.clone().unwrap();
    let (delay, status) = tokio::join!(api.delay("DIRECT", &url, 3000), session.get_status());
    assert!(delay.is_ok(), "{delay:?}");
    assert_eq!(status.unwrap().core.pid, Some(pid));
    origin.await.unwrap();
    assert!(matches!(api.delay("missing-test-proxy",&url,200).await,Err(crate::core::api::ApiError::Rejected {status:404,..})));

    rt.stop_core().await;
    assert!(session.get_status().await.unwrap().core.pid.is_none());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(matches!(rt.status().core, CoreState::Stopped));
    rt.restart_core().await;
    assert!(rt.has_managed_core());
    // Losing this session reclaims its child. A supervised runtime can now
    // launch locally, and a newly registered session takes over on its next tick.
    drop(session);
    rt.set_core_channel(None);
    tokio::time::timeout(Duration::from_secs(16), async {
        while rt.has_managed_core()
            || !config.exists()
            || !matches!(rt.status().core, CoreState::Running)
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let mut session = fixture_session(&pipe).await;
    rt.set_core_channel(session.core_channel());
    tokio::time::timeout(Duration::from_secs(16), async {
        while !rt.has_managed_core() || rt.status().effective_listeners.is_empty() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let final_rules = routa_procsvc_proto::DesiredState {
        rules: Vec::new(),
        routa_pid: std::process::id(),
    };
    assert!(matches!(
        session.apply(final_rules, false).await.unwrap(),
        crate::procroute::backend::BackendApplyResult::Ok
    ));
    assert!(session.goodbye().await.unwrap());
    rt.shutdown().await;
    assert!(session.get_status().await.unwrap().core.pid.is_none());
    assert!(WindowsPortOwners
        .listening_owners(&[controller, new_listener])
        .is_empty());
    std::fs::write(control.join("done"), b"done").unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_occupied_listener_port_does_not_block_user_tun() {
    let h = harness(&model_with_listener(false));
    h.ports.0.lock().unwrap().insert(PORT, 999);
    h.rt.start().await.unwrap();
    h.enable_test_tun().await.unwrap();
    assert_eq!(h.rt.status().tun_mode, TunMode::User(ExitId("exit-1".into())));
    assert_eq!(h.rt.status().failed_listeners[0].port, PORT);
    h.rt.set_tun_exit(None).await.unwrap();
    assert_eq!(h.rt.status().tun_mode, TunMode::Off);
}

#[tokio::test(start_paused = true)]
async fn dns_change_reloads_user_tun_without_restarting_or_rewriting_rules() {
    let mut model = model_with_node();
    let mut rule = node_rule(GAME_EXE);
    rule.on_fault = FaultPolicy::Block;
    model.process_routing.rules.push(rule.clone());
    let h = harness(&model);
    h.rt.restart_core().await;
    h.enable_test_tun().await.unwrap();
    let starts = h.launcher.count();
    let mut settings = h.rt.model().settings;
    settings.dns_mode = DnsMode::System;
    h.rt.save_settings(settings, |_| Ok(())).await.unwrap();
    assert!(last_reload(&h.api).contains("redir-host"));
    assert!(last_reload(&h.api).contains(routa_procsvc_proto::TUN_DEVICE_NAME));
    let saved = Store::open(h.data.clone()).unwrap().load_model().unwrap();
    assert_eq!(saved.settings.dns_mode, DnsMode::System);
    assert_eq!(saved.process_routing.rules, vec![rule]);
    assert_eq!(h.launcher.count(), starts);
}

#[tokio::test(start_paused = true)]
async fn route_conflicts_gate_new_tuns_and_only_warn_for_active_tuns() {
    let h = harness(&model_with_node());
    h.rt.start().await.unwrap();
    let warning = crate::error::BackendError::params(
        crate::error::ErrorCode::TunRouteConflict,
        [("adapters", "Office VPN (IPv4)")],
    );
    *h.nics.route_warning.lock().unwrap() = Some(warning.clone());
    let target = Some(ExitId("exit-1".into()));
    assert_eq!(h.rt.set_tun_exit(target.clone()).await.unwrap_err(), warning);
    let rule = node_rule(GAME_EXE);
    assert!(h.rt.mutate_process_routing(|r| r.rules.push(rule.clone())).await.is_err());
    assert!(h.rt.model().process_routing.rules.is_empty());

    *h.nics.route_warning.lock().unwrap() = None;
    assert_eq!(
        h.rt.set_tun_exit(target).await.unwrap_err().code,
        crate::error::ErrorCode::TunServiceNotHostingCore
    );
    assert_eq!(h.rt.status().tun_mode, TunMode::Off);
    h.enable_test_tun().await.unwrap();
    assert_eq!(h.rt.status().tun_mode, TunMode::User(ExitId("exit-1".into())));
    let reloads = h.api.reloads.lock().unwrap().len();
    *h.nics.route_warning.lock().unwrap() = Some(warning.clone());
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(h.rt.status().tun_route_warning, Some(warning));
    assert_eq!(h.rt.status().tun_mode, TunMode::User(ExitId("exit-1".into())));
    assert_eq!(h.api.reloads.lock().unwrap().len(), reloads);
    h.rt.set_tun_exit(None).await.unwrap();
    assert_eq!(h.rt.status().tun_mode, TunMode::Off);

    *h.nics.route_warning.lock().unwrap() = None;
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(h.rt.status().tun_route_warning.is_none());
    h.rt.shutdown().await;
}

#[cfg(windows)]
#[tokio::test(start_paused = true)]
async fn switching_between_user_and_auto_tun_uses_one_host_and_needs_only_an_exit() {
    use crate::desktop::{CaptureMode, Desktop};
    let mut model = model_with_node();
    model.listeners.clear();
    let h = harness(&model);
    h.rt.restart_core().await;
    h.attach_test_host().await;
    let mut adapter = nic();
    adapter.mihomo_name = "RoutaTun".into();
    h.nics.interfaces.lock().unwrap().push(adapter);
    h.rt.mutate_process_routing(|p| p.rules.push(node_rule(r"C:\Apps\editor.exe"))).await.unwrap();
    let starts = h.launcher.count();
    crate::store::write_json_atomic(&h.data.join("ui-preferences.json"), &serde_json::json!({"exit_id": "exit-1"})).unwrap();
    let desktop = Desktop::open(h.data.clone()).unwrap();
    let pr = Arc::new(noop_procroute());
    let auto = desktop.state(&h.rt);
    assert_eq!(auto.connection, None);
    assert_eq!(auto.auto_tun.unwrap().apps, 1);
    assert!(auto.tun_block_reason.is_none());
    let user = desktop.connect(&h.rt, &pr, Some(CaptureMode::Tun)).await.unwrap();
    assert_eq!(user.connection, Some(CaptureMode::Tun));
    assert!(user.auto_tun.is_none());
    assert!(last_reload(&h.api).contains("MATCH,__routa_tun__"));
    let auto = desktop.connect(&h.rt, &pr, None).await.unwrap();
    assert_eq!(auto.auto_tun.unwrap().apps, 1);
    assert!(last_reload(&h.api).contains("MATCH,DIRECT"));
    h.rt.mutate_process_routing(|p| p.rules.clear()).await.unwrap();
    assert_eq!(h.rt.status().tun_mode, TunMode::Off);
    assert_eq!(h.launcher.count(), starts);
}

#[tokio::test(start_paused = true)]
async fn managed_core_starts_cleanly_when_local_port_owners_reports_sentinel_zero() {
    use routa_procsvc_proto::{CoreRequest as Op, CoreState as SvcCoreState, Response};
    use serde_json::{json, Value};

    const ROOT_CORE_PID: u32 = 77_777;

    struct HostedMock {
        owners: Mutex<HashMap<u16, u32>>,
    }

    #[async_trait]
    impl CoreChannel for HostedMock {
        async fn core(&self, _: u64, op: Op) -> Result<Response, String> {
            match op {
                Op::Start { controller_port } => {
                    self.owners
                        .lock()
                        .unwrap()
                        .insert(controller_port, ROOT_CORE_PID);
                    Ok(Response::CoreState(SvcCoreState {
                        pid: Some(ROOT_CORE_PID),
                        last_exit: None,
                    }))
                }
                Op::State | Op::ApplyConfig { .. } => Ok(Response::CoreState(SvcCoreState {
                    pid: Some(ROOT_CORE_PID),
                    last_exit: None,
                })),
                Op::Stop => {
                    self.owners.lock().unwrap().clear();
                    Ok(Response::CoreState(SvcCoreState {
                        pid: None,
                        last_exit: Some(0),
                    }))
                }
                Op::Version => Ok(Response::CoreData(json!("v1.19.33"))),
                Op::Traffic => Ok(Response::CoreData(json!({ "up": 0, "down": 0 }))),
                Op::Logs { after } => Ok(Response::CoreData(
                    json!({ "cursor": after, "lines": Vec::<String>::new() }),
                )),
                Op::Connections => Ok(Response::CoreData(json!({
                    "uploadTotal": 0,
                    "downloadTotal": 0,
                    "connections": []
                }))),
                Op::CloseAllConnections | Op::CloseConnection { .. } | Op::Select { .. } => {
                    Ok(Response::CoreData(Value::Null))
                }
                Op::Selected { .. } => Ok(Response::CoreData(Value::Null)),
                Op::BeginDelay { .. } => Ok(Response::CoreData(json!(1u64))),
                Op::PollDelay { .. } | Op::Delay { .. } => Ok(Response::CoreData(json!(20u32))),
            }
        }

        async fn listening_owners(&self, ports: &[u16]) -> Result<HashMap<u16, u32>, String> {
            let table = self.owners.lock().unwrap();
            Ok(ports
                .iter()
                .filter_map(|p| table.get(p).map(|pid| (*p, *pid)))
                .collect())
        }
    }

    let model = model_with_node();
    let ctrl_port = model.settings.controller_port;
    let listener_port = model.listeners[0].port;
    let h = harness(&model);

    // Local user-mode PortOwners can only see sentinel PID 0 for root sockets on macOS/Linux.
    *h.ports.0.lock().unwrap() = HashMap::from([(ctrl_port, 0), (listener_port, 0)]);

    let hosted = Arc::new(HostedMock {
        owners: Mutex::new(HashMap::from([(listener_port, ROOT_CORE_PID)])),
    });
    let channel: Arc<dyn CoreChannel> = hosted.clone();
    h.rt.set_core_channel(Some(channel.clone()));

    h.rt.restart_core().await;
    assert_eq!(h.rt.status().core, CoreState::Running);
    assert!(h.rt.status().startup_error.is_none());
    assert_eq!(h.rt.status().effective_listeners.len(), 1);
    assert!(
        h.rt.inner
            .port_owned_by(listener_port, ROOT_CORE_PID, Some(&channel))
            .await
    );

    // Simulate retiring_controller fallback when switching back to local mode (service == None):
    // while sentinel 0 remains on ctrl_port, launch_core must wait for release before proceeding.
    h.rt.set_core_channel(None);
    {
        let mut eng = h.rt.inner.engine.lock().await;
        eng.core = None;
        eng.retiring_controller = Some((ctrl_port, ROOT_CORE_PID));
    }
    let local_ports = h.ports.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        local_ports.0.lock().unwrap().insert(ctrl_port, PID);
        local_ports.0.lock().unwrap().insert(listener_port, PID);
    });
    h.rt.restart_core().await;
    assert_eq!(h.rt.status().core, CoreState::Running);
    h.rt.shutdown().await;
}
