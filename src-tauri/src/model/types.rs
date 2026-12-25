use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, specta::Type)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new() -> Self {
                Self(uuid::Uuid::new_v4().to_string())
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
    };
}

id_type!(SubscriptionId);
id_type!(ExitId);
id_type!(ListenerId);
id_type!(ManualNodeId);
id_type!(NodeGroupId);
id_type!(ProcessRuleId);

pub use routa_procsvc_proto::{FaultPolicy, ProcessKind};

/// Windows 网卡标识（GUID）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, specta::Type)]
#[serde(transparent)]
pub struct InterfaceGuid(pub String);

/// 指向一个节点。untagged：旧 JSON `{subscription_id, name}` 直接落到
/// `Subscription` 变体，存回去的形状也不变。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, specta::Type)]
#[serde(untagged)]
pub enum NodeRef {
    Subscription { subscription_id: SubscriptionId, name: String },
    Manual { manual_id: ManualNodeId },
}

/// 指向一组节点：一个订阅的全部节点，或一个自定义节点组。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, specta::Type)]
pub enum GroupRef {
    Subscription(SubscriptionId),
    Custom(NodeGroupId),
}

/// 出口组的成员：单个节点，或整组节点。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, specta::Type)]
#[serde(untagged)]
pub enum ExitMember {
    Node(NodeRef),
    Group { group: GroupRef },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub struct Node {
    pub name: String,
    pub proxy_type: String,
    pub server: String,
    /// 原样的 mihomo proxy 映射
    pub raw: serde_json::Value,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum FetchResult {
    Ok {
        node_count: u32,
        /// 解析时丢弃的 `type: tailscale` 条目数
        #[serde(default)]
        skipped_tailscale: u32,
    },
    Failed { reason: crate::error::BackendError },
}

// Schema evolution: the persisted structs are `#[serde(default)]` at struct
// level (missing fields come from `Default`), so a state.json written before
// a field existed still loads. Struct level keeps the TS fields required.

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct Subscription {
    pub id: SubscriptionId,
    pub name: String,
    pub url: String,
    pub update_interval_mins: Option<u32>,
    pub fallback_exit: Option<ExitId>,
    #[specta(optional)]
    pub fallback_listener: Option<ListenerId>,
    /// unix 秒
    pub last_updated: Option<i64>,
    pub last_result: Option<FetchResult>,
    pub nodes: Vec<Node>,
    #[specta(optional)]
    pub info: Option<SubscriptionInfo>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, specta::Type)]
#[serde(default)]
pub struct SubscriptionUsage {
    pub upload: Option<u64>,
    pub download: Option<u64>,
    pub total: Option<u64>,
    pub expire: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, specta::Type)]
#[serde(default)]
pub struct SubscriptionInfo {
    pub usage: Option<SubscriptionUsage>,
    pub last_success: Option<i64>,
    pub history: Vec<SubscriptionUpdate>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub struct SubscriptionUpdate {
    pub at: i64,
    pub result: FetchResult,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub via_proxy: bool,
    /// None means download failed before application was attempted.
    pub apply: Option<crate::core::apply::ApplyOutcome>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum GroupStrategy {
    UrlTest,
    Fallback,
    LoadBalance,
    Select,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum ExitKind {
    Node {
        node: NodeRef,
    },
    Group {
        strategy: GroupStrategy,
        members: Vec<ExitMember>,
        selected: Option<NodeRef>,
    },
    Direct,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct Exit {
    pub id: ExitId,
    pub name: String,
    pub kind: ExitKind,
    pub interface: Option<InterfaceGuid>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum ListenerType {
    Mixed,
    Http,
    Socks,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub struct Auth {
    pub username: String,
    pub password: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct Listener {
    pub id: ListenerId,
    pub name: String,
    pub listener_type: ListenerType,
    pub listen: String,
    pub port: u16,
    pub auth: Option<Auth>,
    pub exit: Option<ExitId>,
    pub user_enabled: bool,
    #[serde(default)]
    #[specta(optional)]
    pub routing: Option<ListenerRouting>,
    #[specta(optional)]
    pub inherit_shared_rules: bool,
    /// System-owned entry (the system proxy / TUN port). Never listed on the proxy page.
    #[serde(default)]
    #[specta(optional)]
    pub managed: Option<ManagedListener>,
}

/// How the system proxy and TUN forward traffic.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, specta::Type)]
pub enum ProxyMode {
    /// Use the managed listener's own rules; without rules this behaves like `Global`.
    #[default]
    Rule,
    /// Everything goes through the listener's exit.
    Global,
    /// Everything goes direct; the saved exit and rules are kept.
    Direct,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, specta::Type)]
pub struct ManagedListener {
    pub mode: ProxyMode,
}

impl Listener {
    /// Routing in effect: a managed listener follows its mode, others use their own rules.
    pub fn effective_routing(&self) -> Option<ListenerRouting> {
        match self.managed.as_ref().map(|m| m.mode) {
            None | Some(ProxyMode::Rule) => self.routing.clone(),
            Some(ProxyMode::Global) => None,
            Some(ProxyMode::Direct) => Some(ListenerRouting { rules: Vec::new(), unmatched: RuleAction::Direct }),
        }
    }
    /// Routing used when something is forwarded *through* the exit (subscription fetches):
    /// direct mode must not send those direct.
    pub fn forward_routing(&self) -> Option<ListenerRouting> {
        match self.managed.as_ref().map(|m| m.mode) {
            Some(ProxyMode::Direct) => None,
            _ => self.effective_routing(),
        }
    }
}

/// Local per-port rules and fallback; independent of shared-rule opt-in.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub struct ListenerRouting {
    pub rules: Vec<PortRule>,
    pub unmatched: RuleAction,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum RuleAction {
    Proxy,
    Direct,
    Reject,
    Target {
        target: ExitMember,
        #[serde(default)]
        #[specta(optional)]
        unavailable: RuleUnavailable,
    },
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, specta::Type)]
pub enum RuleUnavailable {
    #[default]
    Reject,
    Direct,
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum RuleMatch { Domain, DomainSuffix, DomainKeyword, Ipv4Cidr, Ipv6Cidr, Geosite, Geoip, RuleSet, ProcessName, ProcessPath }
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub struct PortRule {
    pub matcher: RuleMatch,
    pub value: String,
    pub action: RuleAction,
}

impl Default for Subscription {
    fn default() -> Self {
        Self {
            id: SubscriptionId::new(),
            name: String::new(),
            url: String::new(),
            update_interval_mins: Some(1440),
            fallback_exit: None,
            fallback_listener: None,
            last_updated: None,
            last_result: None,
            nodes: Vec::new(),
            info: None,
        }
    }
}

impl Default for Exit {
    fn default() -> Self {
        Self { id: ExitId::new(), name: String::new(), kind: ExitKind::Direct, interface: None }
    }
}

impl Default for Listener {
    fn default() -> Self {
        Self::new_default(String::new(), 0)
    }
}

impl Listener {
    pub fn new_default(name: String, port: u16) -> Self {
        Self {
            id: ListenerId::new(),
            name,
            listener_type: ListenerType::Mixed,
            listen: "127.0.0.1".to_string(),
            port,
            auth: None,
            exit: None,
            user_enabled: true,
            routing: None,
            managed: None,
            inherit_shared_rules: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, specta::Type)]
pub enum DnsMode {
    #[default]
    FakeIp,
    System,
}

/// Shared by the ordinary mihomo resolver, never inferred from per-port rules.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct DnsProtection {
    pub enabled: bool,
    pub proxy_exit: Option<ExitId>,
    pub direct_dns: String,
    pub proxy_doh: String,
    pub bootstrap_dns: String,
    pub direct_suffixes: Vec<String>,
    pub direct_geosite_cn: bool,
    /// Reuse this policy with Fake-IP only when the user separately enters TUN.
    pub tun_fake_ip: bool,
}

impl DnsProtection {
    fn is_default(&self) -> bool { self == &Self::default() }
}

impl Default for DnsProtection {
    fn default() -> Self {
        Self {
            enabled: false,
            proxy_exit: None,
            direct_dns: "223.5.5.5".into(),
            proxy_doh: "https://1.1.1.1/dns-query".into(),
            bootstrap_dns: "https://223.5.5.5/dns-query".into(),
            direct_suffixes: vec![],
            direct_geosite_cn: false,
            tun_fake_ip: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub struct SharedRule {
    pub enabled: bool,
    pub matcher: RuleMatch,
    pub value: String,
    pub action: RuleAction,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum RuleProviderBehavior {
    Domain,
    IpCidr,
    Classical,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum RuleProviderFormat {
    Yaml,
    Text,
    Mrs,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub struct SharedRuleProvider {
    pub name: String,
    pub url: String,
    pub behavior: RuleProviderBehavior,
    pub format: RuleProviderFormat,
    /// Mihomo update interval in seconds.
    pub interval: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct Settings {
    pub dns_mode: DnsMode,
    pub autostart: bool,
    pub core_path: Option<String>,
    pub controller_port: u16,
    pub delay_test_interval_mins: Option<u32>,
    pub delay_test_url: String,
    pub node_monitor: NodeMonitorSettings,
    #[serde(skip_serializing_if = "DnsProtection::is_default", default)]
    #[specta(optional)]
    pub dns_protection: DnsProtection,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dns_mode: DnsMode::FakeIp,
            autostart: false,
            core_path: None,
            controller_port: 19097,
            delay_test_interval_mins: Some(10),
            delay_test_url: "http://cp.cloudflare.com/generate_204".to_string(),
            node_monitor: NodeMonitorSettings::default(),
            dns_protection: DnsProtection::default(),
        }
    }
}

/// 允许的监测间隔（秒）。
pub const MONITOR_INTERVALS: [u32; 8] = [10, 30, 60, 180, 300, 600, 1800, 3600];
/// 允许的连续失败阈值。
pub const MONITOR_THRESHOLDS: [u32; 4] = [1, 2, 3, 5];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct NodeMonitorSettings {
    pub enabled: bool,
    /// 监测的节点或整组；首次开启时前端用当前正在使用的节点预填。
    pub members: Vec<ExitMember>,
    pub interval_secs: u32,
    pub fail_threshold: u32,
    /// None = 不限
    pub latency_limit_ms: Option<u32>,
    pub notify_recovery: bool,
}

impl Default for NodeMonitorSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            members: vec![],
            interval_secs: 300,
            fail_threshold: 2,
            latency_limit_ms: Some(1000),
            notify_recovery: true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct TailscaleOpts {
    pub hostname: String,
    pub exit_node: String,
    pub ephemeral: bool,
    pub udp: bool,
    pub auth_key: Option<String>,
    /// None = 走系统默认网卡
    pub interface: Option<InterfaceGuid>,
}

impl TailscaleOpts {
    /// All rules using this instance share its single outbound interface.
    pub fn permits_rule_interface(&self, interface: Option<&InterfaceGuid>) -> bool {
        interface.is_none() || interface == self.interface.as_ref()
    }

    pub fn defaults_for(name: &str) -> Self {
        Self {
            hostname: format!("mihomo-{name}"),
            // `auto:any` never selects an exit node on mihomo v1.19.33
            // (spike/TAILSCALE.md); the user picks one after logging in.
            exit_node: String::new(),
            ephemeral: false,
            udp: true,
            auth_key: None,
            interface: None,
        }
    }
}

impl Default for TailscaleOpts {
    fn default() -> Self {
        Self::defaults_for("")
    }
}

/// Physical nodes in TCP dialing order. Only the final hop is the exit.
#[derive(Serialize, Clone, Debug, PartialEq, specta::Type)]
pub struct ProxyChain {
    pub hops: Vec<NodeRef>,
}

pub const MIN_CHAIN_HOPS: usize = 2;
pub const MAX_CHAIN_HOPS: usize = 8;

impl ProxyChain {
    pub fn shape_problem(&self) -> Option<super::validate::ProxyProblem> {
        if !(MIN_CHAIN_HOPS..=MAX_CHAIN_HOPS).contains(&self.hops.len()) {
            return Some(super::validate::ProxyProblem::ChainHopCount);
        }
        if self.hops.iter().enumerate().any(|(i, hop)| self.hops[..i].contains(hop)) {
            return Some(super::validate::ProxyProblem::ChainDuplicateHop);
        }
        None
    }
}

// Older previews persisted {entry, exit}. Decode into the same ordered model:
// the chain ID and all external references stay intact, no on-open rewrite.
// Reject mixed representations rather than guessing which route was intended.
impl<'de> Deserialize<'de> for ProxyChain {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Stored {
            Ordered { hops: Vec<NodeRef> },
            Pair { entry: NodeRef, exit: NodeRef },
        }
        Ok(Self { hops: match Stored::deserialize(deserializer)? {
            Stored::Ordered { hops } => hops,
            Stored::Pair { entry, exit } => vec![entry, exit],
        } })
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
pub enum ManualNodeKind {
    /// 原样的 mihomo proxy 映射
    Proxy { raw: serde_json::Value },
    Tailscale(TailscaleOpts),
    /// Ordered TCP route with an independent stable node ID.
    Chain(ProxyChain),
}

impl Default for ManualNodeKind {
    fn default() -> Self {
        Self::Proxy { raw: serde_json::Value::Null }
    }
}

/// 手动添加的节点。组成员关系存在节点上（`groups`）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, specta::Type)]
#[serde(default)]
pub struct ManualNode {
    pub id: ManualNodeId,
    pub name: String,
    pub groups: Vec<NodeGroupId>,
    pub kind: ManualNodeKind,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, specta::Type)]
#[serde(default)]
pub struct NodeGroup {
    pub id: NodeGroupId,
    pub name: String,
    #[specta(optional)]
    pub members: Vec<NodeRef>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, specta::Type)]
#[serde(default)]
pub struct Model {
    pub subscriptions: Vec<Subscription>,
    pub exits: Vec<Exit>,
    pub listeners: Vec<Listener>,
    #[specta(optional)]
    pub shared_rules: Vec<SharedRule>,
    #[specta(optional)]
    pub shared_rule_providers: Vec<SharedRuleProvider>,
    pub settings: Settings,
    pub manual_nodes: Vec<ManualNode>,
    pub node_groups: Vec<NodeGroup>,
    pub process_routing: ProcessRouting,
}

/// 规则里的一个程序：按进程名（`a.exe`）或完整路径（`C:\…\a.exe`）匹配。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, specta::Type)]
pub struct ProcessEntry {
    pub kind: ProcessKind,
    pub value: String,
}

impl ProcessEntry {
    pub fn name(v: impl Into<String>) -> Self {
        Self { kind: ProcessKind::Name, value: v.into() }
    }

    pub fn path(v: impl Into<String>) -> Self {
        Self { kind: ProcessKind::Path, value: v.into() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, specta::Type)]
pub enum RuleTarget {
    Node(NodeRef),
    Direct,
}

/// An application route can be saved before its target is selected.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct ProcessRule {
    pub id: ProcessRuleId,
    /// 显示名称；为空时界面用第一个进程名代替。
    pub name: String,
    /// 规则里的程序，每个条目自带匹配方式。
    pub processes: Vec<ProcessEntry>,
    /// 按进程名匹配的条目已知的完整路径（从 mihomo 连接记录中学习），用于 WFP 守护。
    pub learned: Vec<String>,
    pub target: Option<RuleTarget>,
    pub interface: Option<InterfaceGuid>,
    /// Last known mihomo interface name, retained while the adapter is offline.
    pub interface_name: Option<String>,
    pub on_fault: FaultPolicy,
    pub reset_on_change: bool,
    pub user_enabled: bool,
    /// 由「应用」页管理的规则所属的应用 id；进程分流页不显示、不可编辑。
    #[serde(default, alias = "ai_app")]
    pub app_id: Option<String>,
}

impl ProcessRule {
    pub fn node(&self) -> Option<&NodeRef> {
        match &self.target {
            Some(RuleTarget::Node(node)) => Some(node),
            _ => None,
        }
    }
}

impl Default for ProcessRule {
    fn default() -> Self {
        Self {
            id: ProcessRuleId::new(),
            name: String::new(),
            processes: vec![],
            learned: vec![],
            target: None,
            interface_name: None,
            interface: None,
            on_fault: FaultPolicy::Direct,
            reset_on_change: false,
            user_enabled: true,
            app_id: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, specta::Type)]
#[serde(default)]
pub struct ProcessRouting {
    pub rules: Vec<ProcessRule>,
    /// 退出 Routa 时是否提示（默认提示）。
    pub exit_prompt: bool,
}
impl ProcessRouting {
    pub fn requests_auto_tun(&self) -> bool {
        self.rules.iter().any(|r| r.user_enabled && !r.processes.is_empty())
    }
}


impl Default for ProcessRouting {
    fn default() -> Self {
        Self { rules: vec![], exit_prompt: true }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_monitor_defaults() {
        let m = Settings::default().node_monitor;
        assert!(!m.enabled);
        assert!(m.members.is_empty());
        assert_eq!(m.interval_secs, 300);
        assert_eq!(m.fail_threshold, 2);
        assert_eq!(m.latency_limit_ms, Some(1000));
        assert!(m.notify_recovery);
    }

    #[test]
    fn old_state_without_node_monitor_loads_defaults() {
        let s: Settings = serde_json::from_str(r#"{"autostart":true,"controller_port":19097}"#).unwrap();
        assert!(s.autostart);
        assert_eq!(s.node_monitor, NodeMonitorSettings::default());
    }

    #[test]
    fn legacy_model_loads_routing_without_shared_opt_in() {
        let m: Model = serde_json::from_str(r#"{
            "listeners":[{"id":"legacy","name":"local","port":1080,"routing":{
                "rules":[{"matcher":"DomainSuffix","value":"example.com","action":"Direct"}],
                "unmatched":"Reject"
            }}]
        }"#).unwrap();
        assert!(m.shared_rules.is_empty() && m.shared_rule_providers.is_empty());
        assert!(!m.listeners[0].inherit_shared_rules);
        let routing = m.listeners[0].routing.as_ref().unwrap();
        assert_eq!(routing.rules[0].matcher, RuleMatch::DomainSuffix);
        assert_eq!(routing.unmatched, RuleAction::Reject);
    }

    #[test]
    fn explicit_rule_destination_defaults_to_block_when_missing() {
        let rule: RuleAction = serde_json::from_str(r#"{"Target":{"target":{"manual_id":"node"}}}"#).unwrap();
        assert_eq!(rule, RuleAction::Target {
            target: ExitMember::Node(NodeRef::Manual { manual_id: ManualNodeId("node".into()) }),
            unavailable: RuleUnavailable::Reject,
        });
        let direct: RuleAction = serde_json::from_str(r#"{"Target":{"target":{"group":{"Custom":"group"}},"unavailable":"Direct"}}"#).unwrap();
        assert_eq!(direct, RuleAction::Target {
            target: ExitMember::Group { group: GroupRef::Custom(NodeGroupId("group".into())) },
            unavailable: RuleUnavailable::Direct,
        });
    }

    #[test]
    fn entries_round_trip() {
        let entries = vec![ProcessEntry::name("a.exe"), ProcessEntry::path(r"C:\x\a.exe")];
        let v = serde_json::to_value(&entries).unwrap();
        assert_eq!(
            v,
            serde_json::json!([{"kind": "Name", "value": "a.exe"}, {"kind": "Path", "value": r"C:\x\a.exe"}])
        );
        let back: Vec<ProcessEntry> = serde_json::from_value(v).unwrap();
        assert_eq!(back, entries);
    }

    #[test]
    fn learned_defaults_empty_and_exit_prompt_defaults_true() {
        let r: ProcessRule = serde_json::from_str(r#"{"processes":[{"kind":"Name","value":"a.exe"}]}"#).unwrap();
        assert!(r.learned.is_empty());
        assert!(ProcessRule::default().learned.is_empty());
        let pr: ProcessRouting = serde_json::from_str("{}").unwrap();
        assert!(pr.exit_prompt);
        assert!(ProcessRouting::default().exit_prompt);
        let r = ProcessRule { learned: vec![r"C:\x\a.exe".into()], ..ProcessRule::default() };
        let back: ProcessRule = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back.learned, r.learned);
    }

    #[test]
    fn legacy_rule_with_listener_loads_without_node() {
        let r: ProcessRule =
            serde_json::from_str(r#"{"id":"r1","processes":[{"kind":"Name","value":"a.exe"}],"listener":"l1"}"#).unwrap();
        assert_eq!(r.target, None);
        assert_eq!(r.interface, None);
    }

    #[test]
    fn settings_defaults() {
        let s = Settings::default();
        assert!(!s.autostart);
        assert_eq!(s.core_path, None);
        assert_eq!(s.controller_port, 19097);
        assert_eq!(s.delay_test_interval_mins, Some(10));
        assert_eq!(s.delay_test_url, "http://cp.cloudflare.com/generate_204");
    }

    #[test]
    fn old_state_json_missing_fields_loads_with_defaults() {
        let json = r#"{
            "subscriptions": [{"id": "s1", "name": "订阅", "url": "https://x/sub"}],
            "exits": [{"id": "e1", "name": "直连", "kind": "Direct"}],
            "listeners": [{"id": "l1", "name": "L", "listener_type": "Mixed", "listen": "0.0.0.0", "port": 7891}],
            "settings": {"autostart": true, "core_path": null, "controller_port": 19098, "delay_test_interval_mins": 5}
        }"#;
        let m: Model = serde_json::from_str(json).unwrap();
        assert_eq!(m.settings.delay_test_url, Settings::default().delay_test_url);
        assert_eq!(m.settings.dns_protection, DnsProtection::default());
        let pre_fake_ip: DnsProtection = serde_json::from_str(r#"{"enabled":true,"proxy_exit":"old"}"#).unwrap();
        assert!(pre_fake_ip.enabled && !pre_fake_ip.tun_fake_ip);
        assert!(serde_json::to_value(&m.settings).unwrap().get("dns_protection").is_none());
        // A disabled but customized profile survives toggling/round trips.
        let mut settings = m.settings.clone();
        settings.dns_protection.direct_suffixes.push("internal.example".into());
        let back: Settings = serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
        assert_eq!(settings, back);
        assert_eq!((m.settings.autostart, m.settings.controller_port), (true, 19098));
        let s = &m.subscriptions[0];
        assert_eq!(s.fallback_exit, None);
        assert!(s.nodes.is_empty() && s.last_result.is_none());
        assert_eq!(m.exits[0].interface, None);
        let l = &m.listeners[0];
        assert!(l.user_enabled && l.auth.is_none() && l.exit.is_none());
        // A missing top-level section is the default too.
        let m: Model = serde_json::from_str("{}").unwrap();
        assert_eq!(m, Model::default());
    }

    #[test]
    fn old_state_json_without_process_routing_loads() {
        let m: Model = serde_json::from_str(r#"{"subscriptions": [], "listeners": []}"#).unwrap();
        assert_eq!(m.process_routing, ProcessRouting::default());
        assert!(m.process_routing.rules.is_empty());
        // 规则缺字段取默认值
        let r: ProcessRule = serde_json::from_str(r#"{"processes": [{"kind": "Name", "value": "a.exe"}]}"#).unwrap();
        assert_eq!((r.on_fault, r.reset_on_change, r.user_enabled), (FaultPolicy::Direct, false, true));
        assert!(r.learned.is_empty() && r.name.is_empty());
    }

    #[test]
    fn model_json_roundtrip() {
        let sub_id = SubscriptionId::new();
        let group = NodeGroup {members: vec![],  id: NodeGroupId::new(), name: "家用 🏠".into() };
        let proxy_node = ManualNode {
            id: ManualNodeId::new(),
            name: "自建 🇯🇵".into(),
            groups: vec![group.id.clone()],
            kind: ManualNodeKind::Proxy {
                raw: serde_json::json!({"name": "自建 🇯🇵", "type": "ss", "server": "5.6.7.8", "port": 8388}),
            },
        };
        let ts_node = ManualNode {
            id: ManualNodeId::new(),
            name: "家里".into(),
            groups: vec![],
            kind: ManualNodeKind::Tailscale(TailscaleOpts {
                auth_key: Some("tskey-x".into()),
                interface: Some(InterfaceGuid("{def}".into())),
                ..TailscaleOpts::defaults_for("家里")
            }),
        };
        let exit = Exit {
            id: ExitId::new(),
            name: "出口 🚀 \"q\": x".into(),
            kind: ExitKind::Group {
                strategy: GroupStrategy::UrlTest,
                members: vec![
                    ExitMember::Node(NodeRef::Subscription { subscription_id: sub_id.clone(),
                        name: "香港 🇭🇰 01".into(),
                    }),
                    ExitMember::Node(NodeRef::Manual { manual_id: proxy_node.id.clone() }),
                    ExitMember::Group { group: GroupRef::Custom(group.id.clone()) },
                ],
                selected: None,
            },
            interface: Some(InterfaceGuid("{abc}".into())),

        };
        let mut l = Listener::new_default("监听 😀".into(), 7891);
        l.exit = Some(exit.id.clone());
        l.auth = Some(Auth {
            username: "u".into(),
            password: "p".into(),
        });
        let m = Model {
            subscriptions: vec![Subscription {
                info: None,
                fallback_listener: None,
                id: sub_id,
                name: "订阅 ✨".into(),
                url: "https://example.com/sub".into(),
                update_interval_mins: Some(1440),
                fallback_exit: None,
                last_updated: Some(1_700_000_000),
                last_result: Some(FetchResult::Ok { node_count: 1, skipped_tailscale: 2 }),
                nodes: vec![Node {
                    name: "香港 🇭🇰 01".into(),
                    proxy_type: "ss".into(),
                    server: "1.2.3.4".into(),
                    raw: serde_json::json!({"name": "香港 🇭🇰 01", "port": 443}),
                }],
            }],
            exits: vec![
                exit,
                Exit {
                    id: ExitId::new(),
                    name: "直连".into(),
                    kind: ExitKind::Direct,
                    interface: None,

                },
            ],
            listeners: vec![l],
            shared_rules: vec![],
            shared_rule_providers: vec![],
            settings: Settings::default(),
            manual_nodes: vec![proxy_node, ts_node],
            node_groups: vec![group],
            process_routing: ProcessRouting {
                exit_prompt: false,
                rules: vec![ProcessRule {
                    name: "测试".into(),
                    processes: vec![ProcessEntry::path(r"C:\测试\a.exe"), ProcessEntry::name("b.exe")],
                    learned: vec![r"D:\测试\b.exe".into()],
                    on_fault: FaultPolicy::Block,
                    reset_on_change: true,
                    ..ProcessRule::default()
                }],
            },
        };
        let json = serde_json::to_string(&m).unwrap();
        let back: Model = serde_json::from_str(&json).unwrap();
        assert_eq!(m, back);
    }

    #[test]
    fn old_node_refs_load_as_subscription_refs() {
        let json = r#"{"exits":[{"id":"e1","name":"g","kind":{"Group":{"strategy":"Select",
            "members":[{"subscription_id":"s1","name":"HK"}],
            "selected":{"subscription_id":"s1","name":"HK"}}}}]}"#;
        let m: Model = serde_json::from_str(json).unwrap();
        let hk = NodeRef::Subscription { subscription_id: SubscriptionId("s1".into()), name: "HK".into() };
        let ExitKind::Group { members, selected, .. } = &m.exits[0].kind else { panic!() };
        assert_eq!(members, &vec![ExitMember::Node(hk.clone())]);
        assert_eq!(selected, &Some(hk));
        // 存回去的结构与旧格式一致
        let back = serde_json::to_value(&m.exits[0].kind).unwrap();
        assert_eq!(back["Group"]["members"][0], serde_json::json!({"subscription_id":"s1","name":"HK"}));
        assert!(m.manual_nodes.is_empty() && m.node_groups.is_empty());
    }

    #[test]
    fn new_refs_roundtrip() {
        let members = vec![
            ExitMember::Node(NodeRef::Manual { manual_id: ManualNodeId("m1".into()) }),
            ExitMember::Group { group: GroupRef::Subscription(SubscriptionId("s1".into())) },
            ExitMember::Group { group: GroupRef::Custom(NodeGroupId("g1".into())) },
        ];
        let j = serde_json::to_string(&members).unwrap();
        assert_eq!(serde_json::from_str::<Vec<ExitMember>>(&j).unwrap(), members);
    }

    #[test]
    fn old_fetch_result_loads() {
        let r: FetchResult = serde_json::from_str(r#"{"Ok":{"node_count":3}}"#).unwrap();
        assert_eq!(r, FetchResult::Ok { node_count: 3, skipped_tailscale: 0 });
    }

    #[test]
    fn tailscale_defaults() {
        let t = TailscaleOpts::defaults_for("家里");
        assert_eq!((t.hostname.as_str(), t.exit_node.as_str(), t.ephemeral, t.udp), ("mihomo-家里", "", false, true));
        assert_eq!((t.auth_key, t.interface), (None, None));
    }
}
