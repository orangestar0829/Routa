use super::normalize::normalize_exe_path;
use super::types::*;
pub use routa_procsvc_proto::ExePathProblem;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, specta::Type)]
pub enum DuplicateKind {
    RuleProvider,
    ManualNode,
    NodeGroup,
    Subscription,
    Exit,
    ExitOrSubscription,
    Listener,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, specta::Type)]
pub enum PortConflictTarget {
    Controller,
    Listener(String),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, specta::Type)]
pub enum NameProblem {
    Empty,
    ReservedDoubleUnderscore,
    ContainsSlash,
    ReservedManualPrefix,
    ReservedMihomoBuiltin,
    InvalidGroupId,
    DuplicateGroupId,
    DirectFaultPolicyMustBeDirect,
    AppRuleEditInAppsPage,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, specta::Type)]
pub enum ProxyProblem {
    ChainHopCount,
    ChainDuplicateHop,
    ChainInvalidHop,
    ChainNested,
    ChainGroupUnsupported,
    ChainBatchEditOnly,
    ProviderNameInvalid,
    ProviderUrlInvalid,
    ProviderFormatMismatch,
    InvalidRoutingValue { value: String },
    InvalidRuleTarget,
    InvalidUnmatchedTarget,
    DnsExitMissing,
    DnsInvalidProxyDoh,
    DnsInvalidDirect,
    DnsInvalidBootstrap,
    DnsTooManySuffixes,
    DnsInvalidSuffix,
    DnsDuplicateSuffix,
    DnsExitIneligible,
    DnsValidationUnavailable,
    InvalidNodeId,
    DuplicateNodeId,
    MustBeObject,
    MissingType,
    TailscaleUseTailscalePage,
    MissingName,
    HostnameEmpty,
    InvalidDomainOrCidr { value: String },
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, specta::Type)]
pub enum IntervalField {
    RuleProviderSecs { name: String },
    DelayTestIntervalMins,
    SubscriptionUpdateIntervalMins { subscription: String },
    NodeMonitorIntervalSecs,
    NodeMonitorFailThreshold,
    NodeMonitorLatencyLimitMs,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, specta::Type)]
pub enum DanglingTarget {
    ChainHop { chain: String, node: String },
    RuleProvider { owner: String, name: String },
    ManualNodeGroup { node: String, group_id: String },
    ListenerExit { listener: String, exit_id: String },
    SubscriptionFallbackListener { subscription: String },
    SubscriptionFallbackExit { subscription: String, exit_id: String },
    ExitNotFound,
    NotGroupMember,
    ExitNotGroup,
    ReplacementIsDeletedNode,
    ShuttingDown,
    SubscriptionPreviewStale,
    SubscriptionUrlDuplicate,
    ReplacementRequired,
    ReplacementUnavailable,
    ReplacementFromOtherSource,
    SubscriptionRestoreExpired,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, specta::Type)]
pub enum ValidationError {
    DuplicateName { kind: DuplicateKind, name: String },
    PortConflict { port: u16, with: PortConflictTarget },
    InvalidName { name: String, reason: NameProblem },
    IntervalOutOfRange { field: IntervalField, value: u32 },
    DanglingRef { target: DanglingTarget },
    /// A Tailscale instance used by the exit is bound to a different interface than the exit.
    InterfaceMismatch { exit: String, node: String },
    RuleInterfaceMismatch { rule: String, node: String },
    InvalidProxy { name: String, reason: ProxyProblem },
    /// The generated config was rejected by `mihomo -t`.
    CoreRejected { message: String },
    TunUnavailable {
        conflicts: Vec<String>,
        detail: Option<String>,
    },
    /// 同一个进程名或同一条路径出现在多处：同类条目只能属于一条规则。
    DuplicateProcessRule { exe_path: String },
    InvalidExePath { exe_path: String, reason: ExePathProblem },
    EmptyProcessRule { rule: String },
    /// 手动规则里的进程已由应用页管理；`app` 是应用规则的名称（应用显示名）。
    AppProcess { exe_path: String, app: String },
}

/// 规则的显示名：名称为空时用第一个进程的文件名。
pub fn process_rule_label(r: &ProcessRule) -> String {
    if !r.name.is_empty() {
        return r.name.clone();
    }
    r.processes.first().map(|p| process_file_name(&p.value).to_string()).unwrap_or_default()
}

/// 进程（进程名或完整路径）的文件名部分。
pub fn process_file_name(p: &str) -> &str {
    p.rsplit(['\\', '/']).next().unwrap_or(p)
}

pub(crate) fn process_entry_problem(kind: ProcessKind, value: &str) -> Option<ExePathProblem> {
    if value.chars().any(char::is_control) {
        return Some(ExePathProblem::ControlChars);
    }
    match kind {
        ProcessKind::Path => routa_procsvc_proto::exe_path_problem(value),
        ProcessKind::Name if !routa_procsvc_proto::is_process_name(value) =>
            Some(ExePathProblem::ProcessNameContainsPath),
        ProcessKind::Name => routa_procsvc_proto::process_name_problem(value),
    }
}

fn validate_process_routing(model: &Model, errors: &mut Vec<ValidationError>) {
    let pr = &model.process_routing;
    // 应用规则的进程名（按平台大小写规则折叠）→ 应用规则名称。
    let app_names: std::collections::HashMap<String, &str> = pr
        .rules
        .iter()
        .filter(|r| r.app_id.is_some())
        .flat_map(|r| r.processes.iter().filter(|e| e.kind == ProcessKind::Name).map(move |e| (r, e)))
        .map(|(r, e)| (super::normalize::fold_exe_key(&e.value), r.name.as_str()))
        .collect();
    // 每个合法条目按 (类型, 判同键) 分组，按出现顺序记下所在规则与规范化后的值。
    type Hits<'a> = Vec<(&'a ProcessRule, String)>;
    let mut groups: Vec<((ProcessKind, String), Hits)> = Vec::new();
    let mut index: std::collections::HashMap<(ProcessKind, String), usize> = std::collections::HashMap::new();
    for r in &pr.rules {
        if matches!(r.target, Some(RuleTarget::Direct)) && r.on_fault != FaultPolicy::Direct {
            errors.push(ValidationError::InvalidName {
                name: process_rule_label(r),
                reason: NameProblem::DirectFaultPolicyMustBeDirect,
            });
        }
        if r.processes.is_empty() {
            errors.push(ValidationError::EmptyProcessRule { rule: process_rule_label(r) });
        }
        for entry in &r.processes {
            let p = normalize_exe_path(&entry.value);
            if let Some(reason) = process_entry_problem(entry.kind, &p) {
                errors.push(ValidationError::InvalidExePath { exe_path: p, reason });
                continue;
            }
            // 进程名只与进程名比、路径只与路径比；按路径的规则优先，二者共存不算重复。
            let key = (entry.kind, super::normalize::fold_exe_key(&p));
            let i = *index.entry(key.clone()).or_insert_with(|| {
                groups.push((key, Vec::new()));
                groups.len() - 1
            });
            groups[i].1.push((r, p));
        }
    }
    for ((kind, folded), hits) in &groups {
        let manual = hits.iter().find(|(r, _)| r.app_id.is_none());
        // 与应用规则重复，或手动规则的路径指向应用规则管理的进程名（服务优先按路径匹配，
        // 应用开关会因此失效）：提示该进程由哪个应用管理。
        let shared_app = hits.iter().map(|(r, _)| *r).find(|r| r.app_id.is_some() && hits.len() > 1);
        let path_app = || {
            manual
                .filter(|_| *kind == ProcessKind::Path)
                .and_then(|_| app_names.get(process_file_name(folded)).copied())
        };
        match shared_app.map(|r| r.name.as_str()).or_else(path_app) {
            Some(app) => errors.push(ValidationError::AppProcess {
                exe_path: manual.unwrap_or_else(|| &hits[1]).1.clone(),
                app: app.to_string(),
            }),
            None if hits.len() > 1 => errors.push(ValidationError::DuplicateProcessRule { exe_path: hits[1].1.clone() }),
            None => {}
        }
    }

}

/// 规则的 exe 不得是 Routa 自身、内置 mihomo 或自定义内核（大小写不敏感）。
pub fn validate_forbidden_exes(pr: &ProcessRouting, forbidden: &[std::path::PathBuf]) -> Result<(), Vec<ValidationError>> {
    let keys: Vec<String> = forbidden
        .iter()
        .map(|p| normalize_exe_path(&p.to_string_lossy()).to_lowercase())
        .collect();
    // 按进程名的规则比较文件名，按完整路径的规则比较整条路径。
    let hits = |e: &ProcessEntry| {
        let p = normalize_exe_path(&e.value).to_lowercase();
        keys.iter().any(|k| if e.kind == ProcessKind::Path { *k == p } else { process_file_name(k) == p })
    };
    let errors: Vec<ValidationError> = pr
        .rules
        .iter()
        .flat_map(|r| r.processes.iter().filter(|p| hits(p)))
        .map(|p| ValidationError::InvalidExePath {
            exe_path: p.value.clone(),
            reason: ExePathProblem::ForbiddenSelfOrCore,
        })
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// An id safe to use as a single path component (e.g. `tailscale/<id>`): non-empty, `[A-Za-z0-9-]` only.
pub fn is_plain_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

const MAX_INTERVAL_MINS: u32 = 525_600;

fn check_interval(field: IntervalField, v: Option<u32>, errors: &mut Vec<ValidationError>) {
    if let Some(value) = v {
        if !(1..=MAX_INTERVAL_MINS).contains(&value) {
            errors.push(ValidationError::IntervalOutOfRange { field, value });
        }
    }
}

/// 监测成员引用不存在的节点不算错误（订阅更新后节点可能消失），只校验数值范围。
fn check_node_monitor(m: &NodeMonitorSettings, errors: &mut Vec<ValidationError>) {
    let mut bad = |field: IntervalField, value: u32| {
        errors.push(ValidationError::IntervalOutOfRange { field, value })
    };
    if !MONITOR_INTERVALS.contains(&m.interval_secs) {
        bad(IntervalField::NodeMonitorIntervalSecs, m.interval_secs);
    }
    if !MONITOR_THRESHOLDS.contains(&m.fail_threshold) {
        bad(IntervalField::NodeMonitorFailThreshold, m.fail_threshold);
    }
    if let Some(v) = m.latency_limit_ms {
        if !(1..=60_000).contains(&v) {
            bad(IntervalField::NodeMonitorLatencyLimitMs, v);
        }
    }
}

fn check_name(name: &str, forbid_slash: bool, errors: &mut Vec<ValidationError>) {
    let mut invalid = |reason: NameProblem| {
        errors.push(ValidationError::InvalidName {
            name: name.to_string(),
            reason,
        })
    };
    if name.trim().is_empty() {
        invalid(NameProblem::Empty);
    }
    if name.starts_with("__") {
        invalid(NameProblem::ReservedDoubleUnderscore);
    }
    if forbid_slash && name.contains('/') {
        invalid(NameProblem::ContainsSlash);
    }
}

fn check_unique<'a>(
    kind: DuplicateKind,
    names: impl Iterator<Item = &'a str>,
    errors: &mut Vec<ValidationError>,
) {
    let mut seen = std::collections::HashSet::new();
    let mut reported = std::collections::HashSet::new();
    for n in names {
        if !seen.insert(n) && reported.insert(n) {
            errors.push(ValidationError::DuplicateName {
                kind,
                name: n.to_string(),
            });
        }
    }
}

fn validate_manual(model: &Model, errors: &mut Vec<ValidationError>) {
    check_unique(DuplicateKind::ManualNode, model.manual_nodes.iter().map(|n| n.name.as_str()), errors);
    check_unique(DuplicateKind::NodeGroup, model.node_groups.iter().map(|g| g.name.as_str()), errors);

    // Exit and subscription names share the proxy-name namespace with manual nodes ("手动/...").
    let reserved = model.subscriptions.iter().map(|s| &s.name).chain(model.exits.iter().map(|e| &e.name));
    for name in reserved {
        if name == super::resolve::MANUAL_PREFIX {
            errors.push(ValidationError::InvalidName {
                name: name.clone(),
                reason: NameProblem::ReservedManualPrefix,
            });
        }
    }
    let mut seen_group_ids = std::collections::HashSet::new();
    for g in &model.node_groups {
        if g.name.trim().is_empty() {
            errors.push(ValidationError::InvalidName {
                name: g.name.clone(),
                reason: NameProblem::Empty,
            });
        }
        let reason = if !is_plain_id(&g.id.0) {
            Some(NameProblem::InvalidGroupId)
        } else if !seen_group_ids.insert(&g.id.0) {
            Some(NameProblem::DuplicateGroupId)
        } else {
            None
        };
        if let Some(reason) = reason {
            errors.push(ValidationError::InvalidName { name: g.name.clone(), reason });
        }
    }

    let group_ids: std::collections::HashSet<&NodeGroupId> = model.node_groups.iter().map(|g| &g.id).collect();

    let manual_ids: std::collections::HashSet<_> = model.manual_nodes.iter().map(|n| &n.id).collect();
    let mut seen_node_ids = std::collections::HashSet::new();
    for n in &model.manual_nodes {
        check_name(&n.name, false, errors);
        let mut bad: Vec<ProxyProblem> = Vec::new();
        // The id names the Tailscale state dir (`tailscale/<id>`).
        if !is_plain_id(&n.id.0) {
            bad.push(ProxyProblem::InvalidNodeId);
        } else if !seen_node_ids.insert(&n.id.0) {
            bad.push(ProxyProblem::DuplicateNodeId);
        }
        match &n.kind {
            ManualNodeKind::Proxy { raw } => match raw.as_object() {
                None => bad.push(ProxyProblem::MustBeObject),
                Some(o) => {
                    let non_empty = |k: &str| o.get(k).and_then(|v| v.as_str()).is_some_and(|v| !v.trim().is_empty());
                    if !non_empty("type") {
                        bad.push(ProxyProblem::MissingType);
                    } else if o["type"].as_str().is_some_and(|t| t.trim().eq_ignore_ascii_case("tailscale")) {
                        bad.push(ProxyProblem::TailscaleUseTailscalePage);
                    }
                    if !non_empty("name") {
                        bad.push(ProxyProblem::MissingName);
                    }
                }
            },
            ManualNodeKind::Tailscale(o) => {
                if o.hostname.trim().is_empty() {
                    bad.push(ProxyProblem::HostnameEmpty);
                }
            }
            ManualNodeKind::Chain(chain) => {
                if let Some(problem) = chain.shape_problem() { bad.push(problem); }
                if !n.groups.is_empty() { bad.push(ProxyProblem::ChainGroupUnsupported); }
                for hop in &chain.hops {
                    // A subscription is externally mutable. Leave a missing
                    // subscription hop unresolved so unrelated edits and
                    // subscription updates remain possible without retargeting.
                    if let NodeRef::Manual { manual_id } = hop {
                        if !manual_ids.contains(manual_id) {
                            errors.push(ValidationError::DanglingRef {
                                target: DanglingTarget::ChainHop { chain: n.name.clone(), node: manual_id.0.clone() },
                            });
                        } else if super::resolve::is_chain_ref(model, hop) {
                            bad.push(ProxyProblem::ChainNested);
                        } else if super::resolve::resolve_chain_hop(model, hop).is_none() {
                            bad.push(ProxyProblem::ChainInvalidHop);
                        }
                    }
                }
            }
        }
        for reason in bad {
            errors.push(ValidationError::InvalidProxy { name: n.name.clone(), reason });
        }
        for g in &n.groups {
            if !group_ids.contains(g) {
                errors.push(ValidationError::DanglingRef {
                    target: DanglingTarget::ManualNodeGroup {
                        node: n.name.clone(),
                        group_id: g.0.clone(),
                    },
                });
            }
        }
    }

    for group in &model.node_groups {
        if group.members.iter().any(|r| super::resolve::is_chain_ref(model, r)) {
            errors.push(ValidationError::InvalidProxy {
                name: group.name.clone(), reason: ProxyProblem::ChainGroupUnsupported,
            });
        }
    }

    // Missing manual nodes and custom groups in exits are health states
    // (`NodeMissing` / `AllMembersMissing`), matching subscription nodes.
    for e in &model.exits {
        if let ExitKind::Group { members, .. } = &e.kind {
            if members.iter().any(|m| super::resolve::member_has_chain(model, m)) {
                errors.push(ValidationError::InvalidProxy {name: e.name.clone(), reason:ProxyProblem::ChainGroupUnsupported});
            }
        }
        for t in super::resolve::exit_tailscales(model, e) {
            if let ManualNodeKind::Tailscale(o) = &t.kind {
                if o.interface != e.interface {
                    errors.push(ValidationError::InterfaceMismatch { exit: e.name.clone(), node: t.name.clone() });
                }
            }
        }
    }
}

use routa_procsvc_proto::managed_config::{valid_provider_name, valid_provider_url};

fn validate_routing(model: &Model, errors: &mut Vec<ValidationError>) {
    use std::collections::HashSet;
    let mut providers = HashSet::new();
    for p in &model.shared_rule_providers {
        let invalid = if !valid_provider_name(&p.name) {
            Some(ProxyProblem::ProviderNameInvalid)
        } else if !valid_provider_url(&p.url) {
            Some(ProxyProblem::ProviderUrlInvalid)
        } else if p.format == RuleProviderFormat::Mrs && p.behavior == RuleProviderBehavior::Classical {
            Some(ProxyProblem::ProviderFormatMismatch)
        } else {
            None
        };
        if let Some(reason) = invalid {
            errors.push(ValidationError::InvalidProxy {
                name: p.name.clone(), reason,
            });
        }
        if !(60..=31_536_000).contains(&p.interval) {
            errors.push(ValidationError::IntervalOutOfRange {
                field: IntervalField::RuleProviderSecs { name: p.name.clone() }, value: p.interval,
            });
        }
        if !providers.insert(p.name.as_str()) {
            errors.push(ValidationError::DuplicateName {
                kind: DuplicateKind::RuleProvider, name: p.name.clone(),
            });
        }
    }

    let check = |owner: &str, matcher: &RuleMatch, value: &str, action: &RuleAction, errors: &mut Vec<ValidationError>| {
        let valid = match matcher {
            RuleMatch::Domain | RuleMatch::DomainSuffix => !value.is_empty()
                && value.len() <= 253
                && value.split('.').all(|part| !part.is_empty()
                    && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')),
            RuleMatch::DomainKeyword => !value.is_empty() && value.len() <= 253
                && value.bytes().any(|c| c.is_ascii_alphanumeric())
                && value.bytes().all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c)),
            RuleMatch::Ipv4Cidr => value.split_once('/').is_some_and(|(ip, bits)| {
                ip.parse::<std::net::Ipv4Addr>().is_ok()
                    && bits.parse::<u8>().is_ok_and(|n| n <= 32)
            }),
            RuleMatch::Ipv6Cidr => value.split_once('/').is_some_and(|(ip, bits)| {
                ip.parse::<std::net::Ipv6Addr>().is_ok()
                    && bits.parse::<u8>().is_ok_and(|n| n <= 128)
            }),
            RuleMatch::ProcessName => !value.chars().any(char::is_control)
                && value.len() <= 255 && value.trim() == value
                && !value.contains(['<', '>', '|'])
                && routa_procsvc_proto::process_name_problem(value).is_none(),
            RuleMatch::ProcessPath => {
                let path = normalize_exe_path(value);
                let common = !value.chars().any(char::is_control)
                    && value.len() <= 4096 && value.trim() == value
                    && !value.contains(['*', '?', '"', '<', '>', '|'])
                    && routa_procsvc_proto::exe_path_problem(&path).is_none();
                #[cfg(windows)]
                let components_ok = !value.as_bytes().get(2..).is_some_and(|rest| rest.contains(&b':'))
                    && path.get(3..).is_some_and(|rest| rest.split('\\').all(|part| {
                        !part.is_empty() && part != "." && part != ".." && !part.ends_with(['.', ' '])
                    }));
                #[cfg(not(windows))]
                let components_ok = !path.contains('\\') && path.strip_prefix('/').is_some_and(|rest|
                    rest.split('/').all(|part| !part.is_empty() && part != "." && part != ".."));
                common && components_ok
            }
            RuleMatch::Geosite => value.len() <= 128 && value.split('@').all(|tag| {
                let t = tag.strip_prefix('!').unwrap_or(tag);
                !t.is_empty() && t.as_bytes()[0].is_ascii_alphanumeric()
                    && t.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-!".contains(&c))
            }),
            RuleMatch::Geoip => {
                !value.is_empty() && value.len() <= 64 && value.as_bytes()[0].is_ascii_alphanumeric()
                    && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            }
            RuleMatch::RuleSet => valid_provider_name(value),
        };
        if !valid {
            errors.push(ValidationError::InvalidProxy {
                name: owner.to_owned(),
                reason: ProxyProblem::InvalidRoutingValue { value: value.to_owned() },
            });
        } else if *matcher == RuleMatch::RuleSet && !providers.contains(value) {
            errors.push(ValidationError::DanglingRef {
                target: DanglingTarget::RuleProvider { owner: owner.to_owned(), name: value.to_owned() },
            });
        }
        // A deleted node/group is an intentional, recoverable configuration
        // state, but a fabricated empty target cannot be saved.
        if let RuleAction::Target { target, .. } = action {
            let key_ok = |key: &str| !key.trim().is_empty() && key.len() <= 512
                && !key.chars().any(char::is_control);
            let valid = match target {
                ExitMember::Node(NodeRef::Manual { manual_id }) => key_ok(&manual_id.0),
                ExitMember::Node(NodeRef::Subscription { subscription_id, name }) => {
                    key_ok(&subscription_id.0) && key_ok(name)
                }
                ExitMember::Group { group: GroupRef::Custom(id) } => key_ok(&id.0),
                ExitMember::Group { group: GroupRef::Subscription(id) } => key_ok(&id.0),
            };
            if !valid {
                errors.push(ValidationError::InvalidProxy {
                    name: owner.to_owned(), reason: ProxyProblem::InvalidRuleTarget,
                });
            }
        }
    };

    for l in &model.listeners {
        if let Some(routing) = &l.routing {
            for r in &routing.rules {
                check(&l.name, &r.matcher, &r.value, &r.action, errors);
            }
            if matches!(&routing.unmatched, RuleAction::Target { .. }) {
                errors.push(ValidationError::InvalidProxy {
                    name: l.name.clone(), reason: ProxyProblem::InvalidUnmatchedTarget,
                });
            }
        }
    }
    for (i, r) in model.shared_rules.iter().enumerate().filter(|(_, r)| r.enabled) {
        check(&format!("共享规则 {}", i + 1), &r.matcher, &r.value, &r.action, errors);
    }
}

pub fn validate(model: &Model) -> Result<(), Vec<ValidationError>> {
    let mut errors = Vec::new();
    validate_routing(model, &mut errors);
    if let Some(reason) = model.settings.dns_protection.problem() {
        errors.push(ValidationError::InvalidProxy { name: "DNS".into(), reason });
    }

    check_unique(DuplicateKind::Subscription, model.subscriptions.iter().map(|s| s.name.as_str()), &mut errors);
    check_unique(DuplicateKind::Exit, model.exits.iter().map(|e| e.name.as_str()), &mut errors);
    // 出口名与订阅名共用一个命名空间：节点名可含 "/"，
    // "{订阅}/{节点}" 可能等于 "{出口}/{订阅}/{节点}"。
    check_unique(
        DuplicateKind::ExitOrSubscription,
        model
            .exits
            .iter()
            .map(|e| e.name.as_str())
            .chain(model.subscriptions.iter().map(|s| s.name.as_str())),
        &mut errors,
    );
    check_unique(DuplicateKind::Listener, model.listeners.iter().map(|l| l.name.as_str()), &mut errors);

    for s in &model.subscriptions {
        check_name(&s.name, true, &mut errors);
    }
    for e in &model.exits {
        check_name(&e.name, true, &mut errors);
        const BUILTIN: [&str; 6] = ["DIRECT", "REJECT", "REJECT-DROP", "PASS", "COMPATIBLE", "GLOBAL"];
        if BUILTIN.iter().any(|b| b.eq_ignore_ascii_case(&e.name)) {
            errors.push(ValidationError::InvalidName {
                name: e.name.clone(),
                reason: NameProblem::ReservedMihomoBuiltin,
            });
        }
    }
    for l in &model.listeners {
        check_name(&l.name, false, &mut errors);
    }

    // 端口冲突（含用户停用的 listener：宁可拒绝也不留隐患）
    let controller = model.settings.controller_port;
    let mut port_owner: std::collections::HashMap<u16, &str> = std::collections::HashMap::new();
    for l in &model.listeners {
        if l.port == controller {
            errors.push(ValidationError::PortConflict {
                port: l.port,
                with: PortConflictTarget::Controller,
            });
        }
        match port_owner.get(&l.port) {
            Some(other) => errors.push(ValidationError::PortConflict {
                port: l.port,
                with: PortConflictTarget::Listener((*other).to_string()),
            }),
            None => {
                port_owner.insert(l.port, l.name.as_str());
            }
        }
    }

    check_interval(
        IntervalField::DelayTestIntervalMins,
        model.settings.delay_test_interval_mins,
        &mut errors,
    );
    for s in &model.subscriptions {
        check_interval(
            IntervalField::SubscriptionUpdateIntervalMins { subscription: s.name.clone() },
            s.update_interval_mins,
            &mut errors,
        );
    }
    check_node_monitor(&model.settings.node_monitor, &mut errors);

    // 引用的出口必须存在（节点缺失不是校验错误，而是健康状态）
    let exit_ids: std::collections::HashSet<&ExitId> = model.exits.iter().map(|e| &e.id).collect();
    for l in &model.listeners {
        if let Some(id) = &l.exit {
            if !exit_ids.contains(id) {
                errors.push(ValidationError::DanglingRef {
                    target: DanglingTarget::ListenerExit {
                        listener: l.name.clone(),
                        exit_id: id.0.clone(),
                    },
                });
            }
        }
    }
    for s in &model.subscriptions {
        if let Some(id) = &s.fallback_listener {
            if !model.listeners.iter().any(|l| &l.id == id) {
                errors.push(ValidationError::DanglingRef {
                    target: DanglingTarget::SubscriptionFallbackListener { subscription: s.name.clone() },
                });
            }
        }
        if let Some(id) = &s.fallback_exit {
            if !exit_ids.contains(id) {
                errors.push(ValidationError::DanglingRef {
                    target: DanglingTarget::SubscriptionFallbackExit {
                        subscription: s.name.clone(),
                        exit_id: id.0.clone(),
                    },
                });
            }
        }
    }

    validate_manual(model, &mut errors);
    validate_process_routing(model, &mut errors);

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit(name: &str) -> Exit {
        Exit {
            id: ExitId::new(),
            name: name.into(),
            kind: ExitKind::Direct,
            interface: None,

        }
    }
    fn sub(name: &str) -> Subscription {
        Subscription {
            info: None,
            fallback_listener: None,
            id: SubscriptionId::new(),
            name: name.into(),
            url: "https://x".into(),
            update_interval_mins: Some(1440),
            fallback_exit: None,
            last_updated: None,
            last_result: None,
            nodes: vec![],
        }
    }
    fn errs(m: &Model) -> Vec<ValidationError> {
        validate(m).err().unwrap_or_default()
    }
    fn provider() -> SharedRuleProvider {
        SharedRuleProvider {
            name: "test-rules".into(), url: "https://rules.example.test/list.mrs".into(),
            behavior: RuleProviderBehavior::IpCidr, format: RuleProviderFormat::Mrs, interval: 3600,
        }
    }

    #[test]
    fn shared_rules_require_valid_payloads_and_existing_enabled_refs() {
        let mut m = Model::default();
        m.shared_rules = vec![
            SharedRule { enabled: true, matcher: RuleMatch::Geosite, value: "geolocation-!cn@!ads".into(), action: RuleAction::Direct },
            SharedRule { enabled: true, matcher: RuleMatch::Geoip, value: "CN".into(), action: RuleAction::Direct },
            SharedRule { enabled: false, matcher: RuleMatch::RuleSet, value: "not-registered".into(), action: RuleAction::Reject },
            SharedRule { enabled: false, matcher: RuleMatch::Domain, value: "".into(), action: RuleAction::Reject },
        ];
        assert!(validate(&m).is_ok());
        m.shared_rules[2].enabled = true;
        assert!(matches!(errs(&m).as_slice(), [ValidationError::DanglingRef { .. }]));
        m.shared_rules[2].value = "test-rules".into();
        m.shared_rule_providers.push(provider());
        assert!(validate(&m).is_ok());
        m.shared_rules[0].value = "cn,DIRECT".into();
        assert!(matches!(errs(&m).as_slice(), [ValidationError::InvalidProxy { .. }]));
    }

    #[test]
    fn validates_extended_matchers_and_rejects_targets_in_unmatched() {
        let existing_missing = ExitMember::Node(NodeRef::Manual { manual_id: ManualNodeId("removed".into()) });
        let selected = RuleAction::Target { target: existing_missing, unavailable: RuleUnavailable::Reject };
        let good = [
            (RuleMatch::DomainKeyword, "api-"),
            (RuleMatch::Ipv6Cidr, "2001:db8::/112"),
            (RuleMatch::ProcessName, "my app.exe"),
            #[cfg(windows)]
            (RuleMatch::ProcessPath, "C:/Program Files/Tools/probe.exe"),
            #[cfg(not(windows))]
            (RuleMatch::ProcessPath, "/usr/local/bin/probe"),
        ];
        let bad = [
            (RuleMatch::DomainKeyword, "api,REJECT"),
            (RuleMatch::Ipv6Cidr, "::1/129"),
            (RuleMatch::ProcessName, "name.exe\n"),
            (RuleMatch::ProcessName, "C:/tools/probe.exe"),
            (RuleMatch::ProcessName, "name|other.exe"),
            (RuleMatch::ProcessPath, "C:/tools/../probe.exe"),
            (RuleMatch::ProcessPath, "C:/tools//probe.exe"),
            (RuleMatch::ProcessPath, "//server/share/probe.exe"),
            (RuleMatch::ProcessPath, "C:/tools/probe.exe,REJECT"),
            (RuleMatch::ProcessPath, "/usr/local/../bin/probe"),
            (RuleMatch::ProcessPath, "/usr/local//bin/probe"),
            (RuleMatch::ProcessPath, "/usr/bin/probe,REJECT"),
        ];
        let model = |matcher, value: &str| Model {
            shared_rules: vec![SharedRule { enabled: true, matcher, value: value.into(), action: selected.clone() }],
            ..Model::default()
        };
        for (matcher, value) in good { assert!(validate(&model(matcher, value)).is_ok(), "{value}"); }
        for (matcher, value) in bad { assert!(validate(&model(matcher, value)).is_err(), "{value}"); }
        let mut listener = Listener::new_default("port".into(), 1080);
        listener.routing = Some(ListenerRouting { rules: vec![], unmatched: selected.clone() });
        assert!(matches!(errs(&Model { listeners: vec![listener], ..Model::default() }).as_slice(),
            [ValidationError::InvalidProxy { reason: ProxyProblem::InvalidUnmatchedTarget, .. }]));
        let mut invalid = model(RuleMatch::Domain, "example.test");
        invalid.shared_rules[0].action = RuleAction::Target {
            target: ExitMember::Node(NodeRef::Manual { manual_id: ManualNodeId("".into()) }),
            unavailable: RuleUnavailable::Reject,
        };
        assert!(matches!(errs(&invalid).as_slice(),
            [ValidationError::InvalidProxy { reason: ProxyProblem::InvalidRuleTarget, .. }]));
    }

    #[test]
    fn rejects_non_http_provider_invalid_mrs_and_duplicate_names() {
        let mut m = Model::default();
        let mut p = provider();
        for url in ["file:///tmp/list.mrs", "https://user:pw@example.com/rules", "https:///rules", "https://example.com/rules#fragment"] {
            p.url = url.into();
            m.shared_rule_providers = vec![p.clone()];
            assert!(matches!(errs(&m).as_slice(), [ValidationError::InvalidProxy { .. }]));
        }
        let mut p = provider();
        p.behavior = RuleProviderBehavior::Classical;
        assert!(matches!(errs(&Model { shared_rule_providers: vec![p], ..Model::default() }).as_slice(), [ValidationError::InvalidProxy { .. }]));
        let mut p = provider();
        p.interval = 1;
        assert!(matches!(errs(&Model { shared_rule_providers: vec![p], ..Model::default() }).as_slice(), [ValidationError::IntervalOutOfRange { .. }]));
        m.shared_rule_providers = vec![provider(), provider()];
        assert!(matches!(errs(&m).as_slice(), [ValidationError::DuplicateName { .. }]));
    }

    fn count_invalid(m: &Model, name: &str) -> usize {
        errs(m)
            .iter()
            .filter(|x| matches!(x, ValidationError::InvalidName { name: n, .. } if n == name))
            .count()
    }

    /// 按完整路径匹配的单进程规则。
    fn prule(path: &str, _l: &Listener) -> ProcessRule {
        ProcessRule { processes: vec![ProcessEntry::path(path)], ..ProcessRule::default() }
    }
    /// 按进程名匹配的规则。
    fn nrule(names: &[&str], _l: &Listener) -> ProcessRule {
        ProcessRule { processes: names.iter().map(|s| ProcessEntry::name(*s)).collect(), ..ProcessRule::default() }
    }

    fn dups(m: &Model) -> usize {
        errs(m).iter().filter(|x| matches!(x, ValidationError::DuplicateProcessRule { .. })).count()
    }

    #[test]
    fn name_rule_can_block() {
        let m = pmodel(|l| vec![ProcessRule { on_fault: FaultPolicy::Block, ..nrule(&["a.exe"], l) }]);
        assert_eq!(validate(&m), Ok(()));
        assert_eq!(validate(&pmodel(|l| vec![nrule(&["ChatGPT.exe", "codex.exe"], l)])), Ok(()));
        let e = errs(&pmodel(|l| vec![nrule(&[], l)]));
        assert!(matches!(&e[..], [ValidationError::EmptyProcessRule { .. }]), "{e:?}");
    }

    #[test]
    fn kind_must_match_value() {
        let e = errs(&pmodel(|l| vec![nrule(&[r"C:\a\b.exe"], l)]));
        assert!(matches!(&e[..], [ValidationError::InvalidExePath { reason: ExePathProblem::ProcessNameContainsPath, .. }]), "{e:?}");
        let e = errs(&pmodel(|l| vec![prule("b.exe", l)]));
        assert!(matches!(&e[..], [ValidationError::InvalidExePath { .. }]), "{e:?}");
    }

    #[test]
    fn name_and_path_of_same_program_coexist() {
        #[cfg(windows)]
        let (name, path) = ("a.exe", r"C:\x\a.exe");
        #[cfg(not(windows))]
        let (name, path) = ("a", "/opt/x/a");
        let m = pmodel(|l| vec![ProcessRule { processes: vec![ProcessEntry::name(name), ProcessEntry::path(path)], ..nrule(&[], l) }]);
        assert_eq!(validate(&m), Ok(()));
    }

    #[test]
    fn name_vs_other_rule_path_is_not_duplicate() {
        #[cfg(windows)]
        let (name, path) = ("a.exe", r"C:\x\A.exe");
        #[cfg(not(windows))]
        let (name, path) = ("a", "/opt/x/A");
        assert_eq!(validate(&pmodel(|l| vec![nrule(&[name], l), prule(path, l)])), Ok(()));
    }

    #[test]
    fn name_vs_name_and_same_path_are_duplicates() {
        #[cfg(windows)]
        let (n_dup, p1, p2) = ("A.EXE", r"C:\x\a.exe", "c:/X/A.exe");
        #[cfg(target_os = "macos")]
        let (n_dup, p1, p2) = ("A.EXE", "/opt/x/a", " /opt/X/A ");
        #[cfg(not(any(windows, target_os = "macos")))]
        let (n_dup, p1, p2) = (" a.exe ", "/opt/x/a", " /opt/x/a ");
        for m in [
            pmodel(|l| vec![nrule(&["a.exe"], l), nrule(&["b.exe", n_dup], l)]),
            pmodel(|l| vec![prule(p1, l), prule(p2, l)]),
            pmodel(|l| vec![nrule(&["a.exe", n_dup], l)]),
        ] {
            assert_eq!(dups(&m), 1, "{:?}", errs(&m));
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            assert_eq!(validate(&pmodel(|l| vec![nrule(&["cursor", "Cursor"], l)])), Ok(()));
            assert_eq!(validate(&pmodel(|l| vec![prule("/opt/x/a", l), prule("/opt/X/A", l)])), Ok(()));
        }
    }

    #[test]
    fn disabled_rules_still_count_for_duplicates() {
        let m = pmodel(|l| vec![ProcessRule { user_enabled: false, ..nrule(&["a.exe"], l) }, nrule(&["a.exe"], l)]);
        assert_eq!(dups(&m), 1);
    }

    #[test]
    fn forbidden_exe_by_name() {
        let m = pmodel(|l| vec![nrule(&["Mihomo.EXE"], l)]);
        let forbidden = vec![std::path::PathBuf::from("c:\\core\\mihomo.exe")];
        assert!(validate_forbidden_exes(&m.process_routing, &forbidden).is_err());
    }
    #[test]
    fn duplicate_with_app_rule_reports_app_process() {
        #[cfg(any(windows, target_os = "macos"))]
        let manual_name = "chatgpt.exe";
        #[cfg(not(any(windows, target_os = "macos")))]
        let manual_name = "ChatGPT.exe";
        let mut m = Model::default();
        m.process_routing.rules.push(ProcessRule {
            name: "ChatGPT".into(),
            app_id: Some("chatgpt".into()),
            processes: vec![ProcessEntry::name("ChatGPT.exe")],
            ..Default::default()
        });
        m.process_routing.rules.push(ProcessRule { processes: vec![ProcessEntry::name(manual_name)], ..Default::default() });
        let e = errs(&m);
        assert!(e.contains(&ValidationError::AppProcess { exe_path: manual_name.into(), app: "ChatGPT".into() }), "{e:?}");
        assert!(!e.iter().any(|e| matches!(e, ValidationError::DuplicateProcessRule { .. })));
    }

    fn chatgpt_app_rule() -> ProcessRule {
        ProcessRule {
            name: "ChatGPT".into(),
            app_id: Some("chatgpt".into()),
            processes: vec![ProcessEntry::name("ChatGPT.exe")],
            ..Default::default()
        }
    }

    #[test]
    fn manual_path_to_app_process_name_reports_app_process() {
        #[cfg(windows)]
        let path = r"C:\Apps\chatgpt.EXE";
        #[cfg(target_os = "macos")]
        let path = "/opt/apps/chatgpt.EXE";
        #[cfg(not(any(windows, target_os = "macos")))]
        let path = "/opt/apps/ChatGPT.exe";
        let manual = ProcessRule { processes: vec![ProcessEntry::path(path)], ..Default::default() };
        for rules in [vec![chatgpt_app_rule(), manual.clone()], vec![manual, chatgpt_app_rule()]] {
            let mut m = Model::default();
            m.process_routing.rules = rules;
            let e = errs(&m);
            assert_eq!(e, vec![ValidationError::AppProcess { exe_path: path.into(), app: "ChatGPT".into() }]);
        }
    }

    #[test]
    fn app_rule_after_two_manual_duplicates_reports_app_process() {
        #[cfg(any(windows, target_os = "macos"))]
        let manual_name = "chatgpt.exe";
        #[cfg(not(any(windows, target_os = "macos")))]
        let manual_name = "ChatGPT.exe";
        let manual = || ProcessRule { processes: vec![ProcessEntry::name(manual_name)], ..Default::default() };
        let mut m = Model::default();
        m.process_routing.rules = vec![manual(), manual(), chatgpt_app_rule()];
        let e = errs(&m);
        assert_eq!(e, vec![ValidationError::AppProcess { exe_path: manual_name.into(), app: "ChatGPT".into() }]);
    }

    fn pmodel(rules: impl FnOnce(&Listener) -> Vec<ProcessRule>) -> Model {
        let mut m = Model::default();
        let l = Listener::new_default("l1".into(), 7891);
        m.process_routing.rules = rules(&l);
        m.listeners.push(l);
        m
    }

    #[test]
    fn process_rule_duplicate_path_respects_platform_case_rules() {
        #[cfg(windows)]
        let (p1, p2, single) = ("C:\\测试\\Ä.exe", "c:/测试/ä.EXE", " C:/a/b.exe ");
        #[cfg(target_os = "macos")]
        let (p1, p2, single) = ("/opt/测试/Ä", "/OPT/测试/ä", " /opt/a/b ");
        #[cfg(not(any(windows, target_os = "macos")))]
        let (p1, p2, single) = ("/opt/测试/Ä", " /opt/测试/Ä ", " /opt/a/b ");
        let m = pmodel(|l| vec![prule(p1, l), prule(p2, l)]);
        let e = errs(&m);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(matches!(&e[0], ValidationError::DuplicateProcessRule { .. }));
        assert_eq!(validate(&pmodel(|l| vec![prule(single, l)])), Ok(()));
    }

    #[test]
    fn process_rule_without_node_or_with_missing_node_is_valid() {
        let dangling = |e: &[ValidationError]| e.iter().any(|x| matches!(x, ValidationError::DanglingRef { .. }));
        #[cfg(windows)]
        let path = r"C:\a.exe";
        #[cfg(not(windows))]
        let path = "/opt/a";
        // node = None.
        let mut m = pmodel(|l| vec![prule(path, l)]);
        assert!(!dangling(&errs(&m)), "{:?}", errs(&m));
        assert_eq!(validate(&m), Ok(()));
        // node = a subscription node that does not exist.
        m.process_routing.rules[0].target = Some(RuleTarget::Node(NodeRef::Subscription {
            subscription_id: SubscriptionId("nope".into()),
            name: "n1".into(),
        }));
        assert!(!dangling(&errs(&m)), "{:?}", errs(&m));
        assert_eq!(validate(&m), Ok(()));
    }

    #[test]
    fn process_rule_rejects_relative_or_network_path() {
        for p in [
            "a.exe",
            "sub\\a.exe",
            "C:a.exe",
            "C:\\a.txt",
            "",
            "C:\\a,b.exe",
            "C:\\a;b.exe",
            r"\\srv\share\a.exe",
            "//srv/share/a.exe",
            r"\\?\C:\a.exe",
        ] {
            let e = errs(&pmodel(|l| vec![prule(p, l)]));
            assert!(
                e.iter().any(|x| matches!(x, ValidationError::InvalidExePath { .. })),
                "{p:?} should be rejected: {e:?}"
            );
        }
    }

    #[test]
    fn process_rule_rejects_core_exe() {
        #[cfg(windows)]
        let (target_path, other_path, core_path) = ("C:/Core/Mihomo.EXE", "C:\\Other\\x.exe", "c:\\core\\mihomo.exe");
        #[cfg(not(windows))]
        let (target_path, other_path, core_path) = ("/opt/Core/Routa-Mihomo", "/opt/Other/x", "/opt/core/routa-mihomo");
        let m = pmodel(|l| vec![prule(target_path, l)]);
        let forbidden = vec![std::path::PathBuf::from(other_path), std::path::PathBuf::from(core_path)];
        let e = validate_forbidden_exes(&m.process_routing, &forbidden).unwrap_err();
        assert!(matches!(&e[0], ValidationError::InvalidExePath { .. }));
        assert_eq!(validate_forbidden_exes(&m.process_routing, &forbidden[..1]), Ok(()));
    }

    #[test]
    fn valid_model_passes() {
        let mut m = Model::default();
        m.exits.push(exit("e1"));
        let mut l = Listener::new_default("l1".into(), 7891);
        l.exit = Some(m.exits[0].id.clone());
        m.listeners.push(l);
        m.subscriptions.push(sub("s1"));
        assert_eq!(validate(&m), Ok(()));
    }

    #[test]
    fn rejects_duplicate_listener_port() {
        let mut m = Model::default();
        m.listeners.push(Listener::new_default("a".into(), 7891));
        m.listeners.push(Listener::new_default("b".into(), 7891));
        let e = errs(&m);
        assert!(
            e.iter().any(|x| matches!(x, ValidationError::PortConflict { port: 7891, with: PortConflictTarget::Listener(w) } if w == "a")),
            "{e:?}"
        );
    }

    #[test]
    fn rejects_port_equal_to_controller() {
        let mut m = Model::default();
        m.listeners.push(Listener::new_default("a".into(), 19097));
        let e = errs(&m);
        assert!(
            e.contains(&ValidationError::PortConflict { port: 19097, with: PortConflictTarget::Controller }),
            "{e:?}"
        );
    }

    #[test]
    fn rejects_duplicate_exit_name() {
        let mut m = Model::default();
        m.exits.push(exit("x"));
        m.exits.push(exit("x"));
        assert!(errs(&m).contains(&ValidationError::DuplicateName { kind: DuplicateKind::Exit, name: "x".into() }));
    }

    #[test]
    fn rejects_exit_name_equal_to_subscription_name() {
        let mut m = Model::default();
        m.exits.push(exit("x"));
        m.subscriptions.push(sub("x"));
        assert!(errs(&m).contains(&ValidationError::DuplicateName { kind: DuplicateKind::ExitOrSubscription, name: "x".into() }));
    }

    #[test]
    fn rejects_builtin_proxy_names_for_exits() {
        for n in ["DIRECT", "reject", "Reject-Drop", "pass", "Compatible", "global"] {
            let mut m = Model::default();
            m.exits.push(exit(n));
            assert!(
                errs(&m).contains(&ValidationError::InvalidName { name: n.into(), reason: NameProblem::ReservedMihomoBuiltin }),
                "{n}"
            );
        }
        let mut m = Model::default();
        m.exits.push(exit("direct-2"));
        assert_eq!(validate(&m), Ok(()));
    }

    #[test]
    fn rejects_duplicate_listener_name() {
        let mut m = Model::default();
        m.listeners.push(Listener::new_default("x".into(), 7891));
        m.listeners.push(Listener::new_default("x".into(), 7892));
        assert!(errs(&m).contains(&ValidationError::DuplicateName { kind: DuplicateKind::Listener, name: "x".into() }));
    }

    #[test]
    fn rejects_duplicate_subscription_name() {
        let mut m = Model::default();
        m.subscriptions.push(sub("x"));
        m.subscriptions.push(sub("x"));
        assert!(errs(&m).contains(&ValidationError::DuplicateName { kind: DuplicateKind::Subscription, name: "x".into() }));
    }

    #[test]
    fn rejects_slash_in_exit_and_subscription_name() {
        let mut m = Model::default();
        m.exits.push(exit("a/b"));
        m.subscriptions.push(sub("a/b"));
        assert_eq!(count_invalid(&m, "a/b"), 2);
    }

    #[test]
    fn rejects_names_starting_with_double_underscore() {
        let mut m = Model::default();
        m.exits.push(exit("__fetch"));
        m.subscriptions.push(sub("__fetch"));
        m.listeners.push(Listener::new_default("__fetch".into(), 7891));
        assert_eq!(count_invalid(&m, "__fetch"), 3);
    }

    #[test]
    fn rejects_empty_and_whitespace_names() {
        for n in ["", "  ", "	"] {
            let mut m = Model::default();
            m.exits.push(exit(n));
            m.subscriptions.push(sub(&format!("{n}{n}")));
            m.listeners.push(Listener::new_default(n.into(), 7891));
            let e = errs(&m);
            let empty = e
                .iter()
                .filter(|x| matches!(x, ValidationError::InvalidName { reason: NameProblem::Empty, .. }))
                .count();
            assert_eq!(empty, 3, "{n:?} {e:?}");
        }
    }

    #[test]
    fn validate_rejects_bad_monitor_values() {
        type Edit = fn(&mut NodeMonitorSettings);
        let cases: [(Edit, IntervalField, u32); 4] = [
            (|n| n.interval_secs = 5, IntervalField::NodeMonitorIntervalSecs, 5),
            (|n| n.fail_threshold = 4, IntervalField::NodeMonitorFailThreshold, 4),
            (|n| n.latency_limit_ms = Some(0), IntervalField::NodeMonitorLatencyLimitMs, 0),
            (|n| n.latency_limit_ms = Some(60001), IntervalField::NodeMonitorLatencyLimitMs, 60001),
        ];
        for (edit, field, value) in cases {
            let mut m = Model::default();
            edit(&mut m.settings.node_monitor);
            let e = errs(&m);
            assert!(
                e.contains(&ValidationError::IntervalOutOfRange { field: field.clone(), value }),
                "{field:?} {e:?}"
            );
        }
        for v in [None, Some(60000)] {
            let mut m = Model::default();
            m.settings.node_monitor.latency_limit_ms = v;
            assert!(validate(&m).is_ok(), "{v:?}");
        }
    }

    #[test]
    fn validate_ignores_missing_monitor_members() {
        let mut m = Model::default();
        m.settings.node_monitor.members = vec![
            ExitMember::Node(NodeRef::Subscription { subscription_id: SubscriptionId("gone".into()), name: "n".into() }),
            ExitMember::Node(mref("zz")),
        ];
        assert!(validate(&m).is_ok());
    }

    #[test]
    fn interval_bounds() {
        for (v, ok) in [
            (Some(0), false),
            (Some(525601), false),
            (None, true),
            (Some(1), true),
            (Some(525600), true),
        ] {
            let mut m = Model::default();
            m.settings.delay_test_interval_mins = v;
            let mut s = sub("s");
            s.update_interval_mins = v;
            m.subscriptions.push(s);
            let e = errs(&m);
            assert_eq!(e.is_empty(), ok, "{v:?} {e:?}");
            if !ok {
                let value = v.unwrap();
                assert!(e.contains(&ValidationError::IntervalOutOfRange {
                    field: IntervalField::DelayTestIntervalMins,
                    value
                }));
                assert!(e.contains(&ValidationError::IntervalOutOfRange {
                    field: IntervalField::SubscriptionUpdateIntervalMins { subscription: "s".into() },
                    value
                }));
            }
        }
    }

    #[test]
    fn rejects_listener_referencing_unknown_exit() {
        let mut m = Model::default();
        let mut l = Listener::new_default("a".into(), 7891);
        l.exit = Some(ExitId::new());
        m.listeners.push(l);
        assert!(errs(&m).iter().any(|x| matches!(x, ValidationError::DanglingRef { .. })));
    }

    #[test]
    fn rejects_subscription_fallback_unknown_exit() {
        let mut m = Model::default();
        let mut s = sub("s");
        s.fallback_exit = Some(ExitId::new());
        m.subscriptions.push(s);
        assert!(errs(&m).iter().any(|x| matches!(x, ValidationError::DanglingRef { .. })));
    }

    fn mnode(id: &str, name: &str, kind: ManualNodeKind) -> ManualNode {
        ManualNode { id: ManualNodeId(id.into()), name: name.into(), groups: vec![], kind }
    }
    fn proxy(raw: serde_json::Value) -> ManualNodeKind {
        ManualNodeKind::Proxy { raw }
    }
    fn ss() -> ManualNodeKind {
        proxy(serde_json::json!({"type": "ss", "name": "x"}))
    }
    fn mref(id: &str) -> NodeRef {
        NodeRef::Manual { manual_id: ManualNodeId(id.into()) }
    }
    fn gexit(name: &str, members: Vec<ExitMember>, selected: Option<NodeRef>) -> Exit {
        Exit {
            id: ExitId::new(),
            name: name.into(),
            kind: ExitKind::Group { strategy: GroupStrategy::Select, members, selected },
            interface: None,

        }
    }

    #[test]
    fn manual_node_names_unique() {
        let mut m = Model::default();
        m.manual_nodes.push(mnode("a", "x", ss()));
        m.manual_nodes.push(mnode("b", "x", ss()));
        m.node_groups.push(NodeGroup {members: vec![],  id: NodeGroupId("g1".into()), name: "g".into() });
        m.node_groups.push(NodeGroup {members: vec![],  id: NodeGroupId("g2".into()), name: "g".into() });
        let e = errs(&m);
        assert!(e.contains(&ValidationError::DuplicateName { kind: DuplicateKind::ManualNode, name: "x".into() }), "{e:?}");
        assert!(e.contains(&ValidationError::DuplicateName { kind: DuplicateKind::NodeGroup, name: "g".into() }), "{e:?}");
        let mut m = Model::default();
        m.manual_nodes.push(mnode("a", "", ss()));
        m.manual_nodes.push(mnode("b", "__x", ss()));
        assert_eq!(errs(&m).iter().filter(|x| matches!(x, ValidationError::InvalidName { .. })).count(), 2);
    }

    #[test]
    fn subscription_named_manual_rejected() {
        let mut m = Model::default();
        m.subscriptions.push(sub("手动"));
        assert!(errs(&m).contains(&ValidationError::InvalidName {
            name: "手动".into(),
            reason: NameProblem::ReservedManualPrefix
        }));
    }

    #[test]
    fn exit_named_manual_rejected() {
        let mut m = Model::default();
        m.exits.push(exit("手动"));
        assert!(errs(&m).contains(&ValidationError::InvalidName {
            name: "手动".into(),
            reason: NameProblem::ReservedManualPrefix
        }));
    }

    #[test]
    fn manual_node_ids_validated() {
        for bad in ["", "../x", "a/b", "a b", "a_b", ".", "a:b", "节点"] {
            let mut m = Model::default();
            m.manual_nodes.push(mnode(bad, "n", ss()));
            assert!(
                errs(&m).contains(&ValidationError::InvalidProxy { name: "n".into(), reason: ProxyProblem::InvalidNodeId }),
                "{bad:?}: {:?}",
                errs(&m)
            );
        }
        let mut m = Model::default();
        m.manual_nodes.push(mnode("a", "n1", ss()));
        m.manual_nodes.push(mnode("a", "n2", ss()));
        assert!(errs(&m).contains(&ValidationError::InvalidProxy { name: "n2".into(), reason: ProxyProblem::DuplicateNodeId }));
        let mut m = Model::default();
        m.manual_nodes.push(ManualNode { id: ManualNodeId::new(), name: "n".into(), groups: vec![], kind: ss() });
        m.manual_nodes.push(mnode("0f8fad5b-d9cb-469f-a165-70867728950e", "n2", ss()));
        assert!(validate(&m).is_ok(), "{:?}", errs(&m));
    }

    #[test]
    fn node_group_ids_validated() {
        let mut m = Model::default();
        m.node_groups.push(NodeGroup {members: vec![],  id: NodeGroupId("".into()), name: "g0".into() });
        m.node_groups.push(NodeGroup {members: vec![],  id: NodeGroupId("g1".into()), name: "g1".into() });
        m.node_groups.push(NodeGroup {members: vec![],  id: NodeGroupId("g1".into()), name: "g2".into() });
        let e = errs(&m);
        assert!(e.contains(&ValidationError::InvalidName { name: "g0".into(), reason: NameProblem::InvalidGroupId }), "{e:?}");
        assert!(e.contains(&ValidationError::InvalidName { name: "g2".into(), reason: NameProblem::DuplicateGroupId }), "{e:?}");
        let mut m = Model::default();
        m.node_groups.push(NodeGroup {members: vec![],  id: NodeGroupId::new(), name: "g".into() });
        assert!(validate(&m).is_ok(), "{:?}", errs(&m));
    }

    #[test]
    fn plain_id_check() {
        assert!(is_plain_id("abc-DEF-123"));
        assert!(is_plain_id(&ManualNodeId::new().0));
        for bad in ["", ".", "..", "a/b", r"a\b", "a:b", "a.b", "a_b"] {
            assert!(!is_plain_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn pasted_proxy_needs_type_and_name() {
        let bad = [
            serde_json::json!({"name": "x"}),
            serde_json::json!({"type": "tailscale", "name": "x"}),
            serde_json::json!({"type": "ss"}),
            serde_json::json!({"type": " ", "name": "x"}),
            serde_json::Value::Null,
            serde_json::json!("str"),
        ];
        for raw in bad {
            let mut m = Model::default();
            m.manual_nodes.push(mnode("a", "n", proxy(raw.clone())));
            assert!(
                errs(&m).iter().any(|x| matches!(x, ValidationError::InvalidProxy { name, .. } if name == "n")),
                "{raw}"
            );
        }
        let mut m = Model::default();
        m.manual_nodes.push(mnode("a", "n", ss()));
        assert_eq!(validate(&m), Ok(()));
        // persisted default kind (Proxy with Null raw) is rejected
        let mut m = Model::default();
        m.manual_nodes.push(ManualNode { name: "d".into(), ..ManualNode::default() });
        assert!(errs(&m).iter().any(|x| matches!(x, ValidationError::InvalidProxy { .. })));
    }

    #[test]
    fn tailscale_hostname_required() {
        let mut m = Model::default();
        let mut o = TailscaleOpts::defaults_for("t");
        o.hostname = "  ".into();
        m.manual_nodes.push(mnode("a", "t", ManualNodeKind::Tailscale(o)));
        assert!(errs(&m).iter().any(|x| matches!(x, ValidationError::InvalidProxy { .. })));
        m.manual_nodes[0].kind = ManualNodeKind::Tailscale(TailscaleOpts::defaults_for("t"));
        assert_eq!(validate(&m), Ok(()));
    }

    #[test]
    fn dangling_manual_and_custom_group_refs() {
        let dangling = |m: &Model| errs(m).iter().filter(|x| matches!(x, ValidationError::DanglingRef { .. })).count();
        // Missing manual nodes and custom groups in exits stay health-state only,
        // matching subscription-side gaps.
        let mut m = Model::default();
        m.exits.push(gexit("e", vec![ExitMember::Node(mref("zz"))], None));
        assert_eq!(validate(&m), Ok(()));
        let mut m = Model::default();
        m.exits.push(gexit(
            "e",
            vec![ExitMember::Group { group: GroupRef::Custom(NodeGroupId("gz".into())) }],
            Some(mref("zz")),
        ));
        assert_eq!(validate(&m), Ok(()));
        let mut m = Model::default();
        m.exits.push(Exit { id: ExitId::new(), name: "n".into(), kind: ExitKind::Node { node: mref("zz") }, interface: None });
        assert_eq!(validate(&m), Ok(()));
        // A manual node's own `groups` list still cannot reference a non-existent group.
        let mut m = Model::default();
        let mut n = mnode("a", "n", ss());
        n.groups.push(NodeGroupId("gz".into()));
        m.manual_nodes.push(n);
        assert_eq!(dangling(&m), 1);
        // subscription-side gaps stay health-state only
        let mut m = Model::default();
        m.exits.push(gexit(
            "e",
            vec![
                ExitMember::Group { group: GroupRef::Subscription(SubscriptionId("sz".into())) },
                ExitMember::Node(NodeRef::Subscription { subscription_id: SubscriptionId("sz".into()), name: "n".into() }),
            ],
            None,
        ));
        assert_eq!(validate(&m), Ok(()));
    }

    #[test]
    fn tailscale_interface_must_match_exit() {
        let a = Some(InterfaceGuid("{A}".into()));
        let mut o = TailscaleOpts::defaults_for("t");
        o.interface = a.clone();
        let mut m = Model::default();
        m.manual_nodes.push(mnode("t", "ts", ManualNodeKind::Tailscale(o)));
        m.exits.push(gexit(
            "e",
            vec![
                ExitMember::Node(NodeRef::Subscription { subscription_id: SubscriptionId("s".into()), name: "n".into() }),
                ExitMember::Node(mref("t")),
            ],
            None,
        ));
        assert!(errs(&m).contains(&ValidationError::InterfaceMismatch { exit: "e".into(), node: "ts".into() }));
        m.exits[0].interface = a;
        assert_eq!(validate(&m), Ok(()));
    }
}
