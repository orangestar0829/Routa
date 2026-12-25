//! Tauri command layer. The logic lives in `ops` (plain functions over
//! `&Runtime`, testable without a Tauri runtime); the `#[tauri::command]`
//! wrappers below are thin.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_autostart::ManagerExt;

use crate::core::apply::ApplyOutcome;
use crate::error::{BackendError, ErrorCode};
use crate::model::*;
use crate::procroute;
use crate::procroute::processes::RunningProcess;
use crate::procroute::{ProcRouteManager, ProcRouteStatus};
use crate::runtime::{Runtime, RuntimeStatus, SettingsSaveError};
use crate::stats::delay::DelayResult;

type Rt<'a> = State<'a, Arc<Runtime>>;
type Pr<'a> = State<'a, Arc<ProcRouteManager>>;
pub type CmdResult = Result<ApplyOutcome, Vec<ValidationError>>;

fn upsert<T>(items: &mut Vec<T>, item: T, same: impl Fn(&T) -> bool) {
    match items.iter_mut().find(|x| same(x)) {
        Some(slot) => *slot = item,
        None => items.push(item),
    }
}

/// Plain functions over the runtime (no Tauri types).
pub mod ops {
    use super::*;

    pub async fn save_listener(rt: &Runtime, mut l: Listener) -> CmdResult {
        rt.mutate(|m| {
            let id = l.id.clone();
            // The managed system entry is created by the app; a caller only edits its rules.
            l.managed = None;
            if let Some(old) = m.listeners.iter().find(|x| x.id == id && x.managed.is_some()) {
                let mut kept = old.clone();
                kept.routing = l.routing.take();
                l = kept;
            }
            upsert(&mut m.listeners, l, |x| x.id == id)
        })
        .await
    }

    /// Listener and its private outbound commit together, with one validation/reload.
    pub async fn save_proxy(rt: &Runtime, mut l: Listener, mut target: Exit) -> CmdResult {
        rt.mutate(|m| {
            if m.listeners.iter().any(|x| x.id == l.id && x.managed.is_some()) {
                return;
            }
            l.managed = None;
            target.id = ExitId(format!("proxy-{}", l.id.0));
            // Internal private outbound name (also used in mihomo YAML / logs); MUST NOT be localized.
            target.name = format!("代理-{}", l.id.0);
            l.exit = Some(target.id.clone());
            let old = m.listeners.iter().find(|other| other.id == l.id).and_then(|other| other.exit.clone());
            let eid = target.id.clone();
            let lid = l.id.clone();
            upsert(&mut m.exits, target, |x| x.id == eid);
            upsert(&mut m.listeners, l, |x| x.id == lid);
            if let Some(old) = old.filter(|old| old != &eid) {
                if !m.listeners.iter().any(|l| l.exit.as_ref() == Some(&old)) {
                    for s in &mut m.subscriptions { if s.fallback_exit.as_ref() == Some(&old) { s.fallback_exit = Some(eid.clone()); } }
                    m.exits.retain(|e| e.id != old);
                }
            }
        }).await
    }

    /// Persist rule/provider changes together, so references cannot be half-applied.
    pub async fn save_shared_routing(
        rt: &Runtime, rules: Vec<SharedRule>, providers: Vec<SharedRuleProvider>,
    ) -> CmdResult {
        rt.mutate(|m| {
            m.shared_rules = rules;
            m.shared_rule_providers = providers;
        }).await
    }

    pub async fn delete_listener(rt: &Runtime, id: ListenerId) -> CmdResult {
        rt.mutate(|m| {
            if m.listeners.iter().any(|l| l.id == id && l.managed.is_some()) {
                return;
            }
            let eid = m.listeners.iter().find(|l| l.id == id).and_then(|l| l.exit.clone());
            m.listeners.retain(|l| l.id != id);
            for sub in &mut m.subscriptions { if sub.fallback_listener.as_ref() == Some(&id) { sub.fallback_listener = None; sub.fallback_exit = None; } }
            if let Some(eid) = eid {
                if !m.listeners.iter().any(|l| l.exit.as_ref() == Some(&eid)) {
                    for sub in &mut m.subscriptions {
                        if sub.fallback_exit.as_ref() == Some(&eid) { sub.fallback_exit = None; }
                    }
                    m.exits.retain(|e| e.id != eid);
                }
            }
        }).await
    }

    pub async fn save_exit(rt: &Runtime, e: Exit) -> CmdResult {
        rt.mutate(|m| {
            let id = e.id.clone();
            upsert(&mut m.exits, e, |x| x.id == id)
        })
        .await
    }

    /// Rejected with `DanglingRef` while a listener or subscription fallback
    /// still references the exit (validation fails, nothing changes).
    pub async fn delete_exit(rt: &Runtime, id: ExitId) -> CmdResult {
        rt.mutate(|m| m.exits.retain(|e| e.id != id)).await
    }

    /// Upsert. Returns the outcome and whether the subscription should be
    /// fetched now (new, or its URL changed). An existing subscription keeps
    /// its server-side nodes and fetch state: the caller's copy may be stale.
    /// The merge runs inside the mutation, against the model being edited.
    pub async fn save_subscription(
        rt: &Runtime,
        s: Subscription,
    ) -> Result<(ApplyOutcome, bool), Vec<ValidationError>> {
        rt.mutate_with(|m| {
            let mut s = s;
            let mut fetch_now = true;
            if let Some(old) = m.subscriptions.iter().find(|x| x.id == s.id) {
                fetch_now = old.url != s.url;
                s.nodes = old.nodes.clone();
                s.last_updated = old.last_updated;
                s.last_result = old.last_result.clone();
                s.info = old.info.clone();
            }
            let id = s.id.clone();
            upsert(&mut m.subscriptions, s, |x| x.id == id);
            Ok(fetch_now)
        })
        .await
    }

    pub async fn delete_subscription(rt: &Runtime, id: SubscriptionId) -> CmdResult {
        rt.mutate(|m| m.subscriptions.retain(|s| s.id != id)).await
    }

    /// Errors (`DanglingRef`) when the exit is missing, not a group, or
    /// `member` is not one of its expanded member nodes.
    pub async fn select_group_member(rt: &Runtime, exit: ExitId, member: NodeRef) -> CmdResult {
        rt.mutate_with(|m| {
            let bad = |target: DanglingTarget| Err(vec![ValidationError::DanglingRef { target }]);
            let Some(i) = m.exits.iter().position(|e| e.id == exit) else {
                return bad(DanglingTarget::ExitNotFound);
            };
            let is_member = match &m.exits[i].kind {
                ExitKind::Group { members, .. } => expand(m, members).nodes.contains(&member),
                _ => false,
            };
            match &mut m.exits[i].kind {
                ExitKind::Group { selected, .. } if is_member => {
                    *selected = Some(member);
                    Ok(())
                }
                ExitKind::Group { .. } => bad(DanglingTarget::NotGroupMember),
                _ => bad(DanglingTarget::ExitNotGroup),
            }
        })
        .await
        .map(|(outcome, ())| outcome)
    }

    pub async fn save_settings(rt: &Runtime, s: Settings) -> Result<ApplyOutcome, SettingsSaveError> {
        rt.save_settings(s, |_| Ok(())).await
    }

    pub async fn save_manual_node(rt: &Runtime, n: ManualNode) -> CmdResult {
        rt.mutate_with(|m| {
            if let ManualNodeKind::Chain(chain) = &n.kind {
                if crate::model::resolve_chain_hops(m, chain).is_none() {
                    return Err(vec![ValidationError::InvalidProxy {
                        name: n.name.clone(),
                        reason: chain.shape_problem().unwrap_or(ProxyProblem::ChainInvalidHop),
                    }]);
                }
            }
            let id = n.id.clone();
            for g in &mut m.node_groups {
                g.members.retain(|r| r != &NodeRef::Manual { manual_id: id.clone() });
            }
            upsert(&mut m.manual_nodes, n, |x| x.id == id);
            Ok(())
        })
        .await
        .map(|(outcome, ())| outcome)
    }

    /// Removes the manual node directly; referencing exits keep their ref and
    /// report `NodeMissing` / `AllMembersMissing` health status. A deleted
    /// Tailscale instance also loses its state dir
    /// (`<core_workdir>/tailscale/<id>`); failing to remove it is only logged.
    pub async fn delete_manual_node(rt: &Runtime, id: ManualNodeId) -> CmdResult {
        let (outcome, was_tailscale) = rt
            .mutate_with(|m| {
                let ts = m
                    .manual_nodes
                    .iter()
                    .any(|n| n.id == id && matches!(n.kind, ManualNodeKind::Tailscale(_)));
                m.manual_nodes.retain(|n| n.id != id);
                Ok(ts)
            })
            .await?;
        if was_tailscale {
            remove_tailscale_state(rt, &id);
        }
        Ok(outcome)
    }

    pub async fn delete_manual_node_replacing(
        rt: &Runtime,
        id: ManualNodeId,
        replacement: Option<NodeRef>,
    ) -> CmdResult {
        let is_target = |r: &NodeRef| matches!(r, NodeRef::Manual { manual_id } if manual_id == &id);
        let (outcome, was_tailscale) = rt
            .mutate_with(|m| {
                if let Some(ref rep) = replacement {
                    if is_target(rep) {
                        return Err(vec![ValidationError::DanglingRef {
                            target: DanglingTarget::ReplacementIsDeletedNode,
                        }]);
                    }
                }
                let ts = m
                    .manual_nodes
                    .iter()
                    .any(|n| n.id == id && matches!(n.kind, ManualNodeKind::Tailscale(_)));

                if let Some(ref node) = replacement {
                    replace_chain_hops(m, &is_target, node)?;
                }

                // Replace or clean references in exits
                for exit in &mut m.exits {
                    match &mut exit.kind {
                        ExitKind::Node { node } if is_target(node) => {
                            if let Some(ref rep) = replacement {
                                *node = rep.clone();
                            } else {
                                exit.kind = ExitKind::Direct;
                            }
                        }
                        ExitKind::Group { members, selected, .. } => {
                            let mut next = Vec::with_capacity(members.len());
                            for mem in members.drain(..) {
                                match mem {
                                    ExitMember::Node(ref r) if is_target(r) => {
                                        if let Some(ref rep) = replacement {
                                            let rep_mem = ExitMember::Node(rep.clone());
                                            if !next.contains(&rep_mem) {
                                                next.push(rep_mem);
                                            }
                                        }
                                    }
                                    other => {
                                        if !next.contains(&other) {
                                            next.push(other);
                                        }
                                    }
                                }
                            }
                            *members = next;
                            if selected.as_ref().is_some_and(is_target) {
                                *selected = replacement.clone();
                            }
                        }
                        _ => {}
                    }
                }

                // A missing node keeps its rule pointed at REJECT until restored or replaced.
                if let Some(node) = &replacement {
                    for rule in &mut m.process_routing.rules {
                        if rule.node().is_some_and(is_target) {
                            rule.target = Some(RuleTarget::Node(node.clone()));
                        }
                    }
                }

                // Clean references in custom node groups
                for group in &mut m.node_groups {
                    group.members.retain(|r| !is_target(r));
                }

                // Clean references in node_monitor members
                m.settings.node_monitor.members.retain(|mem| {
                    !matches!(mem, ExitMember::Node(r) if is_target(r))
                });

                // Remove the manual node itself
                m.manual_nodes.retain(|n| n.id != id);
                Ok(ts)
            })
            .await?;
        if was_tailscale {
            remove_tailscale_state(rt, &id);
        }
        Ok(outcome)
    }

    fn remove_tailscale_state(rt: &Runtime, id: &ManualNodeId) {
        // The id names a directory: never let it step outside tailscale/.
        if !crate::model::validate::is_plain_id(&id.0) {
            eprintln!("delete_manual_node: refusing to remove state dir for id {:?}", id.0);
            return;
        }
        let dir = rt.core_workdir().join(tailscale_state_dir(id));
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("delete_manual_node: removing {} failed: {e}", dir.display()),
        }
    }

    pub async fn save_node_group(rt: &Runtime, g: NodeGroup) -> CmdResult {
        rt.mutate(|m| {
            let mut g = g;
            let id = g.id.clone();
            // Membership edits replace legacy manual memberships atomically.
            for n in &mut m.manual_nodes {
                n.groups.retain(|v| v != &id);
                if g.members.contains(&NodeRef::Manual { manual_id: n.id.clone() }) { n.groups.push(id.clone()); }
            }
            g.members.retain(|r| !matches!(r, NodeRef::Manual { .. }));
            upsert(&mut m.node_groups, g, |x| x.id == id)
        })
        .await
    }

    /// Removes the group directly and drops it from every manual node's
    /// `groups`; referencing exits keep their ref and report health status.
    pub async fn delete_node_group(rt: &Runtime, id: NodeGroupId) -> CmdResult {
        rt.mutate(|m| {
            m.node_groups.retain(|g| g.id != id);
            for n in &mut m.manual_nodes {
                n.groups.retain(|g| *g != id);
            }
        })
        .await
    }

    /// Upsert by id. Changes affecting the active TUN rules reload mihomo.
    /// The stored rule's `learned` is kept (the incoming one is ignored; a new
    /// rule starts empty). Process names that newly enter learning (Name +
    /// Block) get the paths of their currently running exes recorded first.
    pub async fn save_process_rule(rt: &Runtime, rule: ProcessRule) -> Result<Option<ApplyOutcome>, Vec<ValidationError>> {
        let model = rt.model();
        let before = model.process_routing.rules.iter().find(|r| r.id == rule.id);
        // 只在可能预记录时枚举进程（较慢，且在引擎锁外做）。
        let running = if !procroute::learn::newly_learning(before, &rule).is_empty() {
            tauri::async_runtime::spawn_blocking(procroute::processes::running_processes).await.unwrap_or_default()
        } else {
            vec![]
        };
        save_process_rule_seeded(rt, rule, &running).await
    }

    /// [`save_process_rule`] with the running processes given (testable).
    pub(crate) async fn save_process_rule_seeded(
        rt: &Runtime,
        mut rule: ProcessRule,
        running: &[RunningProcess],
    ) -> Result<Option<ApplyOutcome>, Vec<ValidationError>> {
        let id = rule.id.clone();
        let is_app = |p: &ProcessRouting| p.rules.iter().any(|x| x.id == id && x.app_id.is_some());
        if is_app(&rt.model().process_routing) {
            return Err(vec![ValidationError::InvalidName {
                name: rule.name,
                reason: NameProblem::AppRuleEditInAppsPage,
            }]);
        }
        // 应用规则只由应用页创建，这里保存的一律是手动规则。
        rule.app_id = None;
        #[cfg(not(windows))]
        {
            let mut normalized_entries = Vec::with_capacity(rule.processes.len());
            let mut seen_keys = std::collections::HashSet::new();
            let home = std::env::var("HOME").ok();
            for entry in rule.processes {
                match entry.kind {
                    ProcessKind::Path => {
                        let raw_val = entry.value.trim();
                        let expanded_val = if raw_val.starts_with("~/") {
                            crate::apps::platform::expand_tilde_with(raw_val, home.as_deref())
                                .map(|p| p.to_string_lossy().into_owned())
                                .unwrap_or_else(|| raw_val.to_string())
                        } else {
                            raw_val.to_string()
                        };
                        #[cfg(target_os = "macos")]
                        if crate::apps::platform::macos::is_app_bundle_path_str(&expanded_val) {
                            let clean_bundle =
                                crate::apps::platform::trim_unix_trailing_slash(&expanded_val);
                            let expanded = crate::apps::platform::macos::expand_app_bundle(
                                std::path::Path::new(clean_bundle),
                            );
                            if expanded.rejected_only_scripts {
                                return Err(vec![ValidationError::InvalidExePath {
                                    exe_path: clean_bundle.to_string(),
                                    reason: routa_procsvc_proto::ExePathProblem::ScriptNotSupported,
                                }]);
                            }
                            for item in expanded.rule_processes {
                                let key = (
                                    item.kind,
                                    crate::model::normalize::fold_exe_key(&item.value),
                                );
                                if seen_keys.insert(key) {
                                    normalized_entries.push(item);
                                }
                            }
                            continue;
                        }
                        let path = std::path::Path::new(&expanded_val);
                        if crate::apps::platform::is_shebang_script(path) {
                            return Err(vec![ValidationError::InvalidExePath {
                                exe_path: expanded_val,
                                reason: routa_procsvc_proto::ExePathProblem::ScriptNotSupported,
                            }]);
                        }
                        let (_, rule_entry, _) =
                            crate::apps::platform::normalize_unix_binary_entries(path, false);
                        let key = (
                            rule_entry.kind,
                            crate::model::normalize::fold_exe_key(&rule_entry.value),
                        );
                        if seen_keys.insert(key) {
                            normalized_entries.push(rule_entry);
                        }
                    }
                    ProcessKind::Name => {
                        let key = (
                            entry.kind,
                            crate::model::normalize::fold_exe_key(&entry.value),
                        );
                        if seen_keys.insert(key) {
                            normalized_entries.push(entry);
                        }
                    }
                }
            }
            rule.processes = normalized_entries;
        }
        rt.mutate_process_routing(|p| {
            if is_app(p) {
                return;
            }
            let snapshot = Model { process_routing: p.clone(), ..Model::default() };
            let before = p.rules.iter().find(|x| x.id == id);
            // `learned` belongs to the service: a dialog may hold a stale copy.
            rule.learned = before.map(|b| b.learned.clone()).unwrap_or_default();
            procroute::learn::seed(&snapshot, before, &mut rule, running);
            upsert(&mut p.rules, rule, |x| x.id == id)
        })
        .await
    }

    /// Forgets one known location of rule `id` (matched via platform [`procroute::learn::exe_key`]).
    pub async fn remove_learned_process_path(
        rt: &Runtime,
        id: ProcessRuleId,
        path: String,
    ) -> Result<Option<ApplyOutcome>, Vec<ValidationError>> {
        let key = procroute::learn::exe_key(&path);
        rt.mutate_process_routing(|p| {
            if let Some(r) = p.rules.iter_mut().find(|r| r.id == id) {
                r.learned.retain(|l| procroute::learn::exe_key(l) != key);
            }
        })
        .await
    }

    pub async fn delete_process_rule(rt: &Runtime, id: ProcessRuleId) -> Result<Option<ApplyOutcome>, Vec<ValidationError>> {
        rt.mutate_process_routing(|p| p.rules.retain(|r| r.id != id || r.app_id.is_some())).await
    }

    /// Through the connected service when there is one, else an elevated
    /// one-shot `--cleanup` (works without the service running).
    pub async fn procroute_cleanup(pr: &Arc<ProcRouteManager>) -> Result<(), BackendError> {
        pr.cleanup().await
    }

    pub fn parse_proxy_yaml_batch(text: String) -> Result<Vec<ParsedProxy>, BackendError> {
        let value: serde_json::Value = serde_yaml_ng::from_str(&text)
            .map_err(|e| BackendError::detail(ErrorCode::YamlParseFailed, e.to_string()))?;
        let value = value.get("proxies").cloned().unwrap_or(value);
        let items = match value {
            serde_json::Value::Array(items) => items,
            other => vec![other],
        };
        if items.is_empty() {
            return Err(ErrorCode::NoNodesFound.into());
        }
        items
            .into_iter()
            .map(|item| {
                parse_proxy_yaml(
                    serde_json::to_string(&item)
                        .map_err(|e| BackendError::detail(ErrorCode::YamlParseFailed, e.to_string()))?,
                )
            })
            .collect()
    }
    pub async fn save_manual_nodes(rt: &Runtime, nodes: Vec<ManualNode>) -> CmdResult {
        rt.mutate_with(|m| {
            if let Some(node) = nodes.iter().find(|n| {
                matches!(n.kind, ManualNodeKind::Chain(_))
                    || crate::model::resolve::is_chain_ref(m, &NodeRef::Manual { manual_id: n.id.clone() })
            }) {
                return Err(vec![ValidationError::InvalidProxy {
                    name: node.name.clone(), reason: ProxyProblem::ChainBatchEditOnly,
                }]);
            }
            for n in nodes { let id = n.id.clone(); upsert(&mut m.manual_nodes, n, |x| x.id == id); }
            Ok(())
        }).await.map(|(outcome, ())| outcome)
    }

    /// Parses the first non-empty line of `text` as a share link
    /// (`vless://`, `vmess://`, `ss://`, ...) into a mihomo proxy mapping.
    pub fn parse_share_link(text: String) -> Result<ParsedProxy, BackendError> {
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .ok_or(ErrorCode::NoShareLinkFound)?;
        let raw = crate::subscription::parse_share_link(line)
            .ok_or(ErrorCode::UnrecognizedShareLink)?;
        parse_proxy_yaml(
            serde_json::to_string(&raw)
                .map_err(|e| BackendError::detail(ErrorCode::YamlParseFailed, e.to_string()))?,
        )
    }

    /// Keys a pasted proxy must not carry: the exit decides the interface,
    /// and only a typed proxy chain can configure a dialer-proxy.
    const STRIPPED_KEYS: [&str; 3] = ["interface-name", "routing-mark", "dialer-proxy"];

    /// Parses one pasted mihomo proxy: a mapping, or a one-element sequence
    /// (`- {...}`). `type: tailscale` is returned as-is (the UI converts it).
    pub fn parse_proxy_yaml(text: String) -> Result<ParsedProxy, BackendError> {
        use serde_json::Value;
        let v: Value = serde_yaml_ng::from_str(&text)
            .map_err(|e| BackendError::detail(ErrorCode::YamlParseFailed, e.to_string()))?;
        let v = match v {
            Value::Array(mut items) => match items.len() {
                1 => items.remove(0),
                0 => return Err(ErrorCode::NoNodesFound.into()),
                n => {
                    return Err(BackendError::params(
                        ErrorCode::SingleNodeExpected,
                        [("count", n.to_string())],
                    ))
                }
            },
            other => other,
        };
        let Value::Object(mut map) = v else {
            return Err(ErrorCode::NodeMustBeMapping.into());
        };
        for key in ["name", "type"] {
            if map.get(key).and_then(Value::as_str).is_none_or(|s| s.trim().is_empty()) {
                return Err(BackendError::params(ErrorCode::NodeMissingField, [("field", key)]));
            }
        }
        let mut stripped = Vec::new();
        for protected in STRIPPED_KEYS {
            stripped.extend(map.keys().filter(|key| crate::config_gen::proxy_option_matches(key, protected)).cloned());
        }
        for key in &stripped {
            map.remove(key);
        }
        Ok(ParsedProxy { raw: Value::Object(map), stripped })
    }
}

/// A pasted proxy, ready to become `ManualNodeKind::Proxy { raw }`.
#[derive(Serialize, Clone, Debug, PartialEq, specta::Type)]
pub struct ParsedProxy {
    pub raw: serde_json::Value,
    /// Keys removed from the paste, grouped by `interface-name`,
    /// `routing-mark`, and `dialer-proxy`, including alternate spellings.
    pub stripped: Vec<String>,
}

#[tauri::command]
#[specta::specta]
pub fn get_model(rt: Rt<'_>) -> Model {
    rt.model()
}

#[tauri::command]
#[specta::specta]
pub fn get_status(rt: Rt<'_>) -> RuntimeStatus {
    rt.status()
}

#[tauri::command]
#[specta::specta]
pub async fn save_proxy(rt: Rt<'_>, l: Listener, target: Exit) -> CmdResult {
    ops::save_proxy(&rt, l, target).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_shared_routing(
    rt: Rt<'_>, rules: Vec<SharedRule>, providers: Vec<SharedRuleProvider>,
) -> CmdResult {
    ops::save_shared_routing(&rt, rules, providers).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_listener(rt: Rt<'_>, l: Listener) -> CmdResult {
    ops::save_listener(&rt, l).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_listener(rt: Rt<'_>, id: ListenerId) -> CmdResult {
    ops::delete_listener(&rt, id).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_exit(rt: Rt<'_>, e: Exit) -> CmdResult {
    ops::save_exit(&rt, e).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_exit(rt: Rt<'_>, id: ExitId) -> CmdResult {
    ops::delete_exit(&rt, id).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_subscription(rt: Rt<'_>, s: Subscription) -> CmdResult {
    let id = s.id.clone();
    let (outcome, fetch_now) = ops::save_subscription(&rt, s).await?;
    if fetch_now {
        // Do not hold the command open for the network fetch.
        let rt = Arc::clone(&rt);
        tauri::async_runtime::spawn(async move {
            rt.refresh_subscription(id).await;
        });
    }
    Ok(outcome)
}

#[tauri::command]
#[specta::specta]
pub async fn delete_subscription(rt: Rt<'_>, id: SubscriptionId) -> CmdResult {
    ops::delete_subscription(&rt, id).await
}

#[tauri::command]
#[specta::specta]
pub async fn refresh_subscription(rt: Rt<'_>, id: SubscriptionId) -> Result<FetchResult, ()> {
    Ok(rt.refresh_subscription(id).await)
}

#[tauri::command]
#[specta::specta]
pub async fn preview_subscription(
    rt: Rt<'_>,
    s: Subscription,
) -> Result<crate::subscription::review::SubscriptionPreview, BackendError> {
    rt.preview_subscription(s).await
}

#[tauri::command]
#[specta::specta]
pub async fn commit_subscription_preview(rt: Rt<'_>, preview: crate::subscription::review::SubscriptionPreview, replacement: Option<NodeRef>) -> CmdResult {
    rt.commit_subscription_preview(preview, replacement).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_subscription_replacing(rt: Rt<'_>, id: SubscriptionId, replacement: Option<NodeRef>) -> Result<crate::runtime::SubscriptionDeleted, Vec<ValidationError>> {
    rt.delete_subscription_replacing(id, replacement).await
}

#[tauri::command]
#[specta::specta]
pub async fn restore_subscription(rt: Rt<'_>, token: String) -> CmdResult {
    rt.restore_subscription(token).await
}

#[tauri::command]
#[specta::specta]
pub async fn retry_subscription_apply(rt: Rt<'_>, id: SubscriptionId) -> Result<ApplyOutcome, BackendError> {
    rt.retry_subscription_apply(id).await
}

#[tauri::command]
#[specta::specta]
pub async fn select_group_member(rt: Rt<'_>, exit: ExitId, member: NodeRef) -> CmdResult {
    ops::select_group_member(&rt, exit, member).await
}

#[tauri::command]
#[specta::specta]
pub async fn test_delays(rt: Rt<'_>, proxy_names: Vec<String>) -> Result<Vec<(String, DelayResult)>, ()> {
    Ok(rt.test_delays(proxy_names).await)
}

#[tauri::command]
#[specta::specta]
pub async fn monitor_probe_now(rt: Rt<'_>) -> Result<(), ()> {
    rt.monitor_probe_now();
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn monitor_in_use_nodes(rt: Rt<'_>) -> Result<crate::monitor::InUseNodes, ()> {
    Ok(rt.monitor_in_use_nodes())
}

#[tauri::command]
#[specta::specta]
pub async fn save_settings(app: AppHandle, rt: Rt<'_>, s: Settings) -> Result<ApplyOutcome, SettingsSaveError> {
    rt.save_settings(s, |enabled| {
        let mgr = app.autolaunch();
        let result = match mgr.is_enabled() {
            Ok(on) if on == enabled => Ok(()),
            _ if enabled => mgr.enable(),
            _ => mgr.disable(),
        };
        result.map_err(|e| e.to_string())
    }).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_manual_node(rt: Rt<'_>, n: ManualNode) -> CmdResult {
    ops::save_manual_node(&rt, n).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_manual_node(rt: Rt<'_>, id: ManualNodeId) -> CmdResult {
    ops::delete_manual_node(&rt, id).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_manual_node_replacing(
    rt: Rt<'_>,
    id: ManualNodeId,
    replacement: Option<NodeRef>,
) -> CmdResult {
    ops::delete_manual_node_replacing(&rt, id, replacement).await
}

#[tauri::command]
#[specta::specta]
pub async fn save_node_group(rt: Rt<'_>, g: NodeGroup) -> CmdResult {
    ops::save_node_group(&rt, g).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_node_group(rt: Rt<'_>, id: NodeGroupId) -> CmdResult {
    ops::delete_node_group(&rt, id).await
}

#[tauri::command]
#[specta::specta]
pub fn parse_proxy_yaml_batch(text: String) -> Result<Vec<ParsedProxy>, BackendError> {
    ops::parse_proxy_yaml_batch(text)
}
#[tauri::command]
#[specta::specta]
pub async fn save_manual_nodes(rt: Rt<'_>, nodes: Vec<ManualNode>) -> CmdResult {
    ops::save_manual_nodes(&rt, nodes).await
}

#[tauri::command]
#[specta::specta]
pub fn parse_proxy_yaml(text: String) -> Result<ParsedProxy, BackendError> {
    ops::parse_proxy_yaml(text)
}

#[tauri::command]
#[specta::specta]
pub fn parse_share_link(text: String) -> Result<ParsedProxy, BackendError> {
    ops::parse_share_link(text)
}

/// Exit name -> member mihomo currently uses; unknown names are omitted.
#[tauri::command]
#[specta::specta]
pub async fn group_now(rt: Rt<'_>, names: Vec<String>) -> Result<HashMap<String, String>, ()> {
    Ok(rt.group_now(names).await)
}

#[tauri::command]
#[specta::specta]
pub async fn reset_traffic(rt: Rt<'_>) -> Result<(), ()> {
    rt.reset_traffic().await;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn core_start(rt: Rt<'_>) -> Result<(), ()> {
    rt.restart_core().await;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn core_stop(rt: Rt<'_>, desktop: State<'_, Arc<crate::desktop::Desktop>>) -> Result<(), ()> {
    desktop.shutdown(&rt).await;
    rt.stop_core().await;
    if rt.status().core == crate::core::process::CoreState::Stopped { Ok(()) } else { Err(()) }
}

#[tauri::command]
#[specta::specta]
pub async fn core_restart(rt: Rt<'_>) -> Result<(), ()> {
    rt.restart_core().await;
    Ok(())
}

pub(crate) fn open_in_os(target: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
    #[cfg(windows)]
    let prog = "explorer.exe";
    #[cfg(target_os = "macos")]
    let prog = "open";
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let prog = "xdg-open";
    let mut child = std::process::Command::new(prog)
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    // Reap the launcher process in the background so Unix systems do not accumulate zombies.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn open_log_dir(rt: Rt<'_>) -> Result<(), BackendError> {
    open_in_os(rt.core_workdir())
        .map_err(|e| BackendError::detail(ErrorCode::OpenLogDirFailed, e.to_string()))
}

/// Devices of the system Tailscale client's tailnet (exit node choices and
/// the instances' own addresses). An error says why there is no list.
#[tauri::command]
#[specta::specta]
pub async fn tailnet_peers() -> Result<Vec<crate::tailnet::TailnetPeer>, BackendError> {
    crate::tailnet::system_peers().await
}

/// Restarts every Tailscale instance (one reload) so each applies its exit
/// node again; also renews the automatic retries.
#[tauri::command]
#[specta::specta]
pub async fn retry_tailscale_exit_nodes(rt: Rt<'_>) -> Result<ApplyOutcome, ()> {
    Ok(rt.retry_tailscale_exit_nodes().await)
}

/// Opens a Tailscale login link in the default browser.
#[tauri::command]
#[specta::specta]
pub fn open_login_url(url: String) -> Result<(), BackendError> {
    if !crate::tailnet::is_login_url(&url) {
        return Err(ErrorCode::InvalidTailscaleLoginUrl.into());
    }
    open_in_os(&url).map_err(|e| BackendError::detail(ErrorCode::OpenBrowserFailed, e.to_string()))
}

/// A project page linked from Settings → About; the URLs live here so the
/// frontend can only open these two.
#[derive(serde::Deserialize, Clone, Copy, Debug, PartialEq, specta::Type)]
pub enum ProjectLink {
    Website,
    GitHub,
}

impl ProjectLink {
    pub fn url(self) -> &'static str {
        match self {
            ProjectLink::Website => "https://www.routa.cn",
            ProjectLink::GitHub => "https://github.com/c0010c/Routa",
        }
    }
}

/// Opens the project website or GitHub repository in the default browser.
#[tauri::command]
#[specta::specta]
pub fn open_project_link(link: ProjectLink) -> Result<(), BackendError> {
    open_in_os(link.url())
        .map_err(|e| BackendError::detail(ErrorCode::OpenBrowserFailed, e.to_string()))
}

#[tauri::command]
#[specta::specta]
pub async fn save_process_rule(
    rt: Rt<'_>,
    mut rule: ProcessRule,
) -> Result<Option<ApplyOutcome>, Vec<ValidationError>> {
    if !crate::procroute::platform::supports_guard()
        || matches!(rule.target, Some(crate::model::RuleTarget::Direct))
    {
        rule.on_fault = routa_procsvc_proto::FaultPolicy::Direct;
    }
    ops::save_process_rule(&rt, rule).await
}

#[tauri::command]
#[specta::specta]
pub async fn remove_learned_process_path(
    rt: Rt<'_>,
    id: ProcessRuleId,
    path: String,
) -> Result<Option<ApplyOutcome>, Vec<ValidationError>> {
    ops::remove_learned_process_path(&rt, id, path).await
}

#[tauri::command]
#[specta::specta]
pub async fn delete_process_rule(rt: Rt<'_>, id: ProcessRuleId) -> Result<Option<ApplyOutcome>, Vec<ValidationError>> {
    ops::delete_process_rule(&rt, id).await
}

#[tauri::command]
#[specta::specta]
pub async fn set_exit_prompt(rt: Rt<'_>, enabled: bool) -> Result<(), Vec<ValidationError>> {
    rt.mutate_process_routing(|p| p.exit_prompt = enabled).await.map(|_| ())
}

/// Exits right away (the shutdown runs in RunEvent::ExitRequested).
#[tauri::command]
#[specta::specta]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

/// Turns process routing off and exits once the service confirmed it; otherwise
/// returns why Routa did not exit. `dont_ask_again` turns the exit prompt off
/// only when Routa really exits.
#[tauri::command]
#[specta::specta]
pub async fn disable_routing_and_quit(
    app: AppHandle,
    rt: Rt<'_>,
    pr: Pr<'_>,
    dont_ask_again: bool,
) -> Result<(), BackendError> {
    crate::tray::disable_routing_and_quit(&app, &rt, &pr, dont_ask_again).await
}

#[tauri::command]
#[specta::specta]
pub fn procroute_status(pr: Pr<'_>) -> ProcRouteStatus {
    pr.status()
}

#[tauri::command]
#[specta::specta]
pub async fn procroute_retry(pr: Pr<'_>) -> Result<(), BackendError> {
    pr.retry().await
}

/// Registers the service (one UAC prompt), then connects right away.
#[tauri::command]
#[specta::specta]
pub async fn procroute_install(pr: Pr<'_>) -> Result<(), BackendError> {
    pr.install().await
}

#[tauri::command]
#[specta::specta]
pub async fn procroute_uninstall(pr: Pr<'_>) -> Result<(), BackendError> {
    pr.uninstall().await
}

#[tauri::command]
#[specta::specta]
pub async fn procroute_cleanup(pr: Pr<'_>) -> Result<(), BackendError> {
    ops::procroute_cleanup(&pr).await
}

/// One entry per exe path, sorted by name.
#[tauri::command]
#[specta::specta]
pub async fn list_running_processes() -> Vec<RunningProcess> {
    tauri::async_runtime::spawn_blocking(procroute::processes::running_processes)
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod project_link_tests {
    use super::ProjectLink;

    #[test]
    fn project_links_point_to_fixed_https_pages() {
        assert_eq!(ProjectLink::Website.url(), "https://www.routa.cn");
        assert_eq!(ProjectLink::GitHub.url(), "https://github.com/c0010c/Routa");
    }

    #[test]
    fn project_link_deserializes_from_variant_name_only() {
        assert_eq!(serde_json::from_str::<ProjectLink>("\"GitHub\"").unwrap(), ProjectLink::GitHub);
        assert!(serde_json::from_str::<ProjectLink>("\"https://evil.example\"").is_err());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use tokio::sync::mpsc;

    use super::ops;
    use crate::core::api::MihomoApi;
    use crate::core::fake::FakeApi;
    use crate::core::ports::FakePortOwners;
    use crate::core::process::{CheckError, CoreHandleLike, CoreLauncher};
    use crate::model::*;
    use crate::netif::FakeInterfaces;
    use crate::runtime::{ApiFor, LauncherFor, Runtime};
    use crate::store::Store;

    /// Launching always fails: these tests only exercise the model layer.
    struct NoLauncher;

    #[async_trait]
    impl CoreLauncher for NoLauncher {
        async fn launch(&self, _config: &Path) -> io::Result<Box<dyn CoreHandleLike + Send>> {
            Err(io::Error::other("no core in tests"))
        }
        async fn check_config(&self, _config: &Path) -> Result<(), CheckError> {
            Err(CheckError::Unavailable("no core in tests".into()))
        }
    }

    pub(crate) fn runtime(td: &tempfile::TempDir) -> Runtime {
        let store = Store::open(td.path().join("data")).unwrap();
        let launcher_for: LauncherFor = Arc::new(|_s: &Settings| Arc::new(NoLauncher) as Arc<dyn CoreLauncher>);
        let api_for: ApiFor = Box::new(|_, _| Arc::new(FakeApi::new()) as Arc<dyn MihomoApi>);
        let (tx, _rx) = mpsc::channel(16);
        Runtime::new(
            store,
            Arc::new(FakeInterfaces::new(vec![])),
            launcher_for,
            api_for,
            Arc::new(FakePortOwners(Mutex::new(Default::default()))),
            tx,
        )
    }

    fn direct_exit(name: &str) -> Exit {
        Exit { id: ExitId::new(), name: name.into(), kind: ExitKind::Direct, interface: None }
    }

    #[tokio::test]
    async fn private_proxy_and_subscription_reference_lifecycle() {
        let td = tempfile::tempdir().unwrap(); let rt=runtime(&td);
        let l=Listener::new_default("独立代理".into(),7881);
        let target=Exit { name:"ignored".into(), ..Default::default() };
        ops::save_proxy(&rt,l.clone(),target.clone()).await.unwrap();
        let eid=ExitId(format!("proxy-{}",l.id.0));
        assert_eq!(rt.model().listeners[0].exit,Some(eid.clone()));
        let sub=Subscription { name:"sub".into(),url:"https://example.test/sub".into(), fallback_listener:Some(l.id.clone()),..Default::default() };
        ops::save_subscription(&rt,sub).await.unwrap();
        assert_eq!(rt.model().subscriptions[0].fallback_exit,Some(eid));
        let mut invalid=l.clone(); invalid.port=rt.model().settings.controller_port;
        let before=rt.model(); assert!(ops::save_proxy(&rt,invalid,target).await.is_err()); assert_eq!(rt.model(),before);
        ops::delete_listener(&rt,l.id).await.unwrap();
        let m=rt.model();assert!(m.listeners.is_empty());assert!(m.exits.is_empty());
        assert!(m.subscriptions[0].fallback_listener.is_none());assert!(m.subscriptions[0].fallback_exit.is_none());
    }
    #[tokio::test]
    async fn saves_shared_routing_atomically_and_rejects_dangling_refs() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let rule = SharedRule {
            enabled: true, matcher: RuleMatch::RuleSet, value: "domains".into(), action: RuleAction::Direct,
        };
        let provider = SharedRuleProvider {
            name: "domains".into(), url: "https://example.test/domains.mrs".into(),
            behavior: RuleProviderBehavior::Domain, format: RuleProviderFormat::Mrs, interval: 3600,
        };
        assert!(ops::save_shared_routing(&rt, vec![rule.clone()], vec![]).await.is_err());
        assert!(rt.model().shared_rules.is_empty());
        ops::save_shared_routing(&rt, vec![rule.clone()], vec![provider]).await.unwrap();
        let before = rt.model();
        assert_eq!(before.shared_rules, vec![rule.clone()]);
        assert_eq!(before.shared_rule_providers.len(), 1);
        assert!(ops::save_shared_routing(&rt, vec![rule], vec![]).await.is_err());
        assert_eq!(rt.model(), before);
    }

    #[test]
    fn batch_yaml_preserves_nested_values_and_rejects_partial_invalid_input() {
        let parsed=ops::parse_proxy_yaml_batch("proxies:\n - {name: a, type: vless, ws-opts: {headers: {Host: example.test}}}\n - {name: b, type: http}".into()).unwrap();
        assert_eq!(parsed.len(),2);assert_eq!(parsed[0].raw["ws-opts"]["headers"]["Host"],"example.test");
        assert!(ops::parse_proxy_yaml_batch("[{name: a, type: http}, {name: broken}]".into()).is_err());
    }
    #[tokio::test]
    async fn delete_exit_in_use_is_rejected() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let exit = direct_exit("直连");
        let mut l = Listener::new_default("L1".into(), 7891);
        l.exit = Some(exit.id.clone());
        ops::save_exit(&rt, exit.clone()).await.unwrap();
        ops::save_listener(&rt, l).await.unwrap();

        let errs = ops::delete_exit(&rt, exit.id.clone()).await.unwrap_err();
        assert!(errs.iter().any(|e| matches!(e, ValidationError::DanglingRef { .. })));
        assert_eq!(rt.model().exits.len(), 1, "nothing changed");
    }

    #[tokio::test]
    async fn delete_unused_exit_and_upsert_listener() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let exit = direct_exit("直连");
        ops::save_exit(&rt, exit.clone()).await.unwrap();
        let mut l = Listener::new_default("L1".into(), 7891);
        ops::save_listener(&rt, l.clone()).await.unwrap();
        l.port = 7892;
        ops::save_listener(&rt, l.clone()).await.unwrap();
        assert_eq!(rt.model().listeners.len(), 1);
        assert_eq!(rt.model().listeners[0].port, 7892);
        ops::delete_exit(&rt, exit.id).await.unwrap();
        assert!(rt.model().exits.is_empty());
        ops::delete_listener(&rt, l.id).await.unwrap();
        assert!(rt.model().listeners.is_empty());
    }

    #[tokio::test]
    async fn process_rule_upsert_delete_and_settings() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let l = Listener::new_default("L1".into(), 7891);
        ops::save_listener(&rt, l.clone()).await.unwrap();
        let mut rule = ProcessRule { processes: vec![ProcessEntry::name("a.exe")], ..ProcessRule::default() };
        ops::save_process_rule(&rt, rule.clone()).await.unwrap();
        rule.reset_on_change = true;
        ops::save_process_rule(&rt, rule.clone()).await.unwrap();
        assert_eq!(rt.model().process_routing.rules, vec![rule.clone()]);

        let bad = ProcessRule { processes: vec![ProcessEntry::name(r"C:\app\a.exe")], ..ProcessRule::default() };
        assert!(ops::save_process_rule(&rt, bad).await.is_err());
        assert_eq!(rt.model().process_routing.rules.len(), 1, "nothing changed");


        ops::delete_process_rule(&rt, rule.id).await.unwrap();
        assert!(rt.model().process_routing.rules.is_empty());
    }

    #[tokio::test]
    async fn save_rule_cannot_touch_app_rule() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let app_rule = ProcessRule {
            name: "ChatGPT".into(),
            app_id: Some("chatgpt".into()),
            processes: vec![ProcessEntry::name("chatgpt.exe")],
            ..ProcessRule::default()
        };
        rt.mutate_process_routing(|p| p.rules.push(app_rule.clone())).await.unwrap();

        let hijack = ProcessRule { app_id: None, reset_on_change: true, ..app_rule.clone() };
        assert!(ops::save_process_rule(&rt, hijack).await.is_err());
        assert_eq!(rt.model().process_routing.rules, vec![app_rule.clone()], "model unchanged");

        // delete_process_rule leaves app rules alone.
        ops::delete_process_rule(&rt, app_rule.id.clone()).await.unwrap();
        assert_eq!(rt.model().process_routing.rules, vec![app_rule.clone()]);

        // A new rule cannot claim to be an app rule.
        let sneaky = ProcessRule {
            app_id: Some("x".into()),
            processes: vec![ProcessEntry::name("other.exe")],
            ..ProcessRule::default()
        };
        ops::save_process_rule(&rt, sneaky.clone()).await.unwrap();
        let stored = rt.model().process_routing.rules.into_iter().find(|r| r.id == sneaky.id).unwrap();
        assert_eq!(stored.app_id, None);
    }

    #[tokio::test]
    async fn save_seeds_running_paths_and_remove_learned_forgets_one() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        #[cfg(windows)]
        let (proc_name, proc_name2, p1, p2, p2_remove) = (
            "a.exe",
            "A.EXE",
            r"C:\A\a.exe",
            r"C:\B\A.EXE",
            r"c:/b/a.exe",
        );
        #[cfg(target_os = "macos")]
        let (proc_name, proc_name2, p1, p2, p2_remove) = (
            "a",
            "A",
            "/opt/A/a",
            "/opt/B/a",
            " /opt/b/a ",
        );
        #[cfg(not(any(windows, target_os = "macos")))]
        let (proc_name, proc_name2, p1, p2, p2_remove) = (
            "a",
            "a",
            "/opt/A/a",
            "/opt/B/a",
            " /opt/B/a ",
        );

        let rule = ProcessRule {
            processes: vec![ProcessEntry::name(proc_name)],
            on_fault: FaultPolicy::Block,
            ..ProcessRule::default()
        };
        let running = [
            crate::procroute::processes::RunningProcess { pid: 1, name: proc_name.into(), exe_path: p1.into() },
            crate::procroute::processes::RunningProcess { pid: 2, name: proc_name2.into(), exe_path: p2.into() },
        ];
        ops::save_process_rule_seeded(&rt, rule.clone(), &running).await.unwrap();
        let learned = |rt: &Runtime| rt.model().process_routing.rules[0].learned.clone();
        assert_eq!(learned(&rt), vec![p1.to_string(), p2.to_string()]);

        #[cfg(not(any(windows, target_os = "macos")))]
        {
            ops::remove_learned_process_path(&rt, rule.id.clone(), "/opt/b/a".into()).await.unwrap();
            assert_eq!(learned(&rt), vec![p1.to_string(), p2.to_string()]);
        }
        ops::remove_learned_process_path(&rt, rule.id.clone(), p2_remove.into()).await.unwrap();
        assert_eq!(learned(&rt), vec![p1.to_string()]);
    }

    #[tokio::test]
    async fn save_keeps_stored_learned_and_ignores_incoming() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        #[cfg(windows)]
        let (proc_name, p_x, p_a, p_old) = ("a.exe", r"C:\X\a.exe", r"C:\A\a.exe", r"C:\Old\a.exe");
        #[cfg(not(windows))]
        let (proc_name, p_x, p_a, p_old) = ("a", "/opt/X/a", "/opt/A/a", "/opt/Old/a");

        let rule = ProcessRule {
            processes: vec![ProcessEntry::name(proc_name)],
            on_fault: FaultPolicy::Block,
            // A new rule starts with nothing recorded, whatever it carries.
            learned: vec![p_x.into()],
            ..ProcessRule::default()
        };
        ops::save_process_rule_seeded(&rt, rule.clone(), &[]).await.unwrap();
        let learned = |rt: &Runtime| rt.model().process_routing.rules[0].learned.clone();
        assert!(learned(&rt).is_empty());

        // The service learned a location while a dialog was open on a stale copy.
        rt.mutate_process_routing(|p| p.rules[0].learned = vec![p_a.into()]).await.unwrap();
        let stale = ProcessRule { reset_on_change: true, learned: vec![p_old.into()], ..rule };
        ops::save_process_rule_seeded(&rt, stale, &[]).await.unwrap();
        assert_eq!(learned(&rt), vec![p_a.to_string()]);
        assert!(rt.model().process_routing.rules[0].reset_on_change);
    }

    #[tokio::test]
    async fn select_group_member_sets_selected() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let sub_id = SubscriptionId::new();
        let node = NodeRef::Subscription { subscription_id: sub_id.clone(), name: "n1".into() };
        let sub = Subscription {
            info: None,
            fallback_listener: None,
            id: sub_id,
            name: "s".into(),
            url: "http://127.0.0.1:1/x".into(),
            update_interval_mins: None,
            fallback_exit: None,
            last_updated: None,
            last_result: None,
            nodes: vec![Node {
                name: "n1".into(),
                proxy_type: "ss".into(),
                server: "1.2.3.4".into(),
                raw: serde_json::json!({"name": "n1"}),
            }],
        };
        // Insert via the model directly: save_subscription would fetch.
        rt.mutate(|m| m.subscriptions.push(sub)).await.unwrap();
        let group = Exit {
            id: ExitId::new(),
            name: "组".into(),
            kind: ExitKind::Group {
                strategy: GroupStrategy::Select,
                members: vec![ExitMember::Node(node.clone())],
                selected: None,
            },
            interface: None,

        };
        ops::save_exit(&rt, group.clone()).await.unwrap();
        ops::select_group_member(&rt, group.id.clone(), node.clone()).await.unwrap();
        let m = rt.model();
        let ExitKind::Group { selected, .. } = &m.exits[0].kind else { panic!() };
        assert_eq!(selected.as_ref(), Some(&node));
    }

    fn sub(url: &str) -> Subscription {
        Subscription {
            info: None,
            fallback_listener: None,
            id: SubscriptionId::new(),
            name: "s".into(),
            url: url.into(),
            update_interval_mins: None,
            fallback_exit: None,
            last_updated: Some(5),
            last_result: None,
            nodes: vec![],
        }
    }

    #[tokio::test]
    async fn save_subscription_fetch_now_rules() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let mut s = sub("http://a/x");
        let (_, fetch) = ops::save_subscription(&rt, s.clone()).await.unwrap();
        assert!(fetch, "new -> fetch");

        // Server-side nodes exist; the caller's copy is stale (no nodes).
        let node = Node {
            name: "n".into(),
            proxy_type: "ss".into(),
            server: "1.1.1.1".into(),
            raw: serde_json::json!({"name": "n"}),
        };
        let id = s.id.clone();
        rt.mutate(|m| m.subscriptions.iter_mut().find(|x| x.id == id).unwrap().nodes = vec![node]).await.unwrap();

        s.name = "renamed".into();
        s.last_updated = None;
        let (_, fetch) = ops::save_subscription(&rt, s.clone()).await.unwrap();
        assert!(!fetch, "url unchanged -> no fetch");
        let saved = rt.model().subscriptions[0].clone();
        assert_eq!(saved.name, "renamed");
        assert_eq!(saved.nodes.len(), 1, "server-side nodes kept");
        assert_eq!(saved.last_updated, Some(5), "fetch state kept");

        s.url = "http://b/y".into();
        let (_, fetch) = ops::save_subscription(&rt, s).await.unwrap();
        assert!(fetch, "url changed -> fetch");
    }

    #[tokio::test]
    async fn select_group_member_rejects_bad_targets() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let direct = direct_exit("直连");
        ops::save_exit(&rt, direct.clone()).await.unwrap();
        let node = NodeRef::Subscription { subscription_id: SubscriptionId::new(), name: "n".into() };
        let missing = ops::select_group_member(&rt, ExitId::new(), node.clone()).await;
        assert!(matches!(missing.unwrap_err()[0], ValidationError::DanglingRef { .. }));
        let not_group = ops::select_group_member(&rt, direct.id, node.clone()).await;
        assert!(matches!(not_group.unwrap_err()[0], ValidationError::DanglingRef { .. }));
        let group = Exit {
            id: ExitId::new(),
            name: "组".into(),
            kind: ExitKind::Group { strategy: GroupStrategy::Select, members: vec![], selected: None },
            interface: None,

        };
        ops::save_exit(&rt, group.clone()).await.unwrap();
        let not_member = ops::select_group_member(&rt, group.id, node).await;
        assert!(matches!(not_member.unwrap_err()[0], ValidationError::DanglingRef { .. }));
    }

    // ---- manual nodes / groups ----

    fn ts_node(name: &str, iface: Option<InterfaceGuid>) -> ManualNode {
        let mut o = TailscaleOpts::defaults_for(name);
        o.interface = iface;
        ManualNode { id: ManualNodeId::new(), name: name.into(), groups: vec![], kind: ManualNodeKind::Tailscale(o) }
    }

    fn proxy_node(name: &str, groups: Vec<NodeGroupId>) -> ManualNode {
        ManualNode {
            id: ManualNodeId::new(),
            name: name.into(),
            groups,
            kind: ManualNodeKind::Proxy {
                raw: serde_json::json!({"name": name, "type": "socks5", "server": "1.2.3.4", "port": 1080}),
            },
        }
    }

    fn mref(n: &ManualNode) -> NodeRef {
        NodeRef::Manual { manual_id: n.id.clone() }
    }

    #[test]
    fn parse_proxy_yaml_accepts_dash_and_reports_stripped() {
        let p = ops::parse_proxy_yaml("- {name: a, type: vless, server: x, port: 1, dialer-proxy: y}".into()).unwrap();
        assert_eq!(p.stripped, vec!["dialer-proxy".to_string()]);
        assert_eq!(p.raw["name"], "a");
        assert_eq!(p.raw["type"], "vless");
        assert!(p.raw.get("dialer-proxy").is_none());

        let p = ops::parse_proxy_yaml(
            "name: b\ntype: ss\nserver: x\nport: 2\ninterface-name: eth\nrouting-mark: 3\n".into(),
        )
        .unwrap();
        assert_eq!(p.stripped, vec!["interface-name".to_string(), "routing-mark".to_string()]);
        assert_eq!(p.raw["port"], 2);
        let p = ops::parse_proxy_yaml(
            "{name: c, type: http, port: 80, Interface_Name: eth, routing_marK: 77, DIALER_PROXY: DIRECT}".into(),
        ).unwrap();
        assert_eq!(p.stripped, ["Interface_Name", "routing_marK", "DIALER_PROXY"].map(str::to_owned).to_vec());
        assert_eq!(p.raw, serde_json::json!({"name": "c", "type": "http", "port": 80}));
        let ts = ops::parse_proxy_yaml("{name: t, type: tailscale}".into()).unwrap();
        assert_eq!(ts.raw["type"], "tailscale");
    }

    #[test]
    fn parse_proxy_yaml_rejects_two_and_missing_type() {
        assert!(ops::parse_proxy_yaml("- {name: a, type: ss}\n- {name: b, type: ss}".into()).is_err());
        assert!(ops::parse_proxy_yaml("{name: a, server: x}".into()).is_err());
        assert!(ops::parse_proxy_yaml("{type: ss}".into()).is_err());
        assert!(ops::parse_proxy_yaml("just a string".into()).is_err());
        assert!(ops::parse_proxy_yaml("[1, 2".into()).is_err());
        assert!(ops::parse_proxy_yaml("- 5".into()).is_err());
        assert!(ops::parse_proxy_yaml("[]".into()).is_err());
    }

    #[test]
    fn parse_share_link_maps_vless_reality_from_first_line() {
        let link = "  vless://3f1c2a9e-7b4d-4e2a-9c1f-0a1b2c3d4e5f@203.0.113.10:443?encryption=none&flow=xtls-rprx-vision\
                    &security=reality&sni=www.microsoft.com&fp=chrome&pbk=Gq9XwR0oZ3nLk2bYp7VtHc5mJdE1sAfU8iQyN4xKr0M\
                    &sid=6ba85179&type=tcp#%E4%B8%9C%E4%BA%AC\n\nvless://other@1.2.3.4:1?security=reality#b\n";
        let p = ops::parse_share_link(link.into()).unwrap();
        assert_eq!(p.raw["name"], "东京");
        assert_eq!(p.raw["type"], "vless");
        assert_eq!(p.raw["server"], "203.0.113.10");
        assert_eq!(p.raw["flow"], "xtls-rprx-vision");
        assert_eq!(p.raw["reality-opts"]["public-key"], "Gq9XwR0oZ3nLk2bYp7VtHc5mJdE1sAfU8iQyN4xKr0M");
        assert!(p.stripped.is_empty());
    }

    #[test]
    fn parse_share_link_keeps_explicit_mlkem_flag_only() {
        let base = "vless://u@h:443?security=reality&pbk=k&sid=ab&type=tcp";
        let on = ops::parse_share_link(format!("{base}&support-x25519mlkem768=true#a")).unwrap();
        assert_eq!(on.raw["reality-opts"]["support-x25519mlkem768"], true);
        let off = ops::parse_share_link(format!("{base}&support-x25519mlkem768=0#a")).unwrap();
        assert_eq!(off.raw["reality-opts"]["support-x25519mlkem768"], false);
        let absent = ops::parse_share_link(format!("{base}#a")).unwrap();
        assert!(absent.raw["reality-opts"].get("support-x25519mlkem768").is_none());
    }

    #[test]
    fn parse_share_link_rejects_unknown_and_empty() {
        assert!(ops::parse_share_link("".into()).is_err());
        assert!(ops::parse_share_link("  \n ".into()).is_err());
        assert!(ops::parse_share_link("https://example.com".into()).is_err());
        assert!(ops::parse_share_link("vless://@host:443".into()).is_err());
    }

    #[tokio::test]
    async fn delete_referenced_manual_node_marks_exit_missing() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let n = proxy_node("m1", vec![]);
        ops::save_manual_node(&rt, n.clone()).await.unwrap();
        let exit = Exit { id: ExitId::new(), name: "e".into(), kind: ExitKind::Node { node: mref(&n) }, interface: None };
        let exit_id = exit.id.clone();
        ops::save_exit(&rt, exit).await.unwrap();

        ops::delete_manual_node(&rt, n.id.clone()).await.unwrap();
        assert!(rt.model().manual_nodes.is_empty());
        assert_eq!(rt.status().health.exits[&exit_id].status, crate::model::health::ExitStatus::NodeMissing);
    }

    #[tokio::test]
    async fn save_chain_validates_hops_and_updates_without_changing_port_reference() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let hop1 = proxy_node("first", vec![]);
        let hop2 = proxy_node("last", vec![]);
        let hop3 = proxy_node("alternate last", vec![]);
        let mut chain = ManualNode {
            id: ManualNodeId::new(), name: "chain".into(), groups: vec![],
            kind: ManualNodeKind::Chain(ProxyChain { hops: vec![mref(&hop1), mref(&hop2)] }),
        };
        assert!(ops::save_manual_node(&rt, chain.clone()).await.is_err(), "missing hops");
        for hop in [&hop1, &hop2, &hop3] {
            ops::save_manual_node(&rt, hop.clone()).await.unwrap();
        }
        ops::save_manual_node(&rt, chain.clone()).await.unwrap();
        let exit = Exit { id: ExitId::new(), name: "port-outbound".into(), kind: ExitKind::Node { node: mref(&chain) }, interface: None };
        ops::save_exit(&rt, exit.clone()).await.unwrap();
        assert!(ops::delete_manual_node(&rt, hop2.id.clone()).await.is_err(), "still in use");

        chain.name = "renamed chain".into();
        chain.kind = ManualNodeKind::Chain(ProxyChain { hops: vec![mref(&hop1), mref(&hop3)] });
        assert!(ops::save_manual_nodes(&rt, vec![chain.clone()]).await.is_err(), "not a pasted node");
        ops::save_manual_node(&rt, chain.clone()).await.unwrap();
        assert_eq!(rt.model().exits, vec![exit]);
        assert!(rt.model().manual_nodes.contains(&chain));
        ops::delete_manual_node(&rt, hop2.id).await.unwrap();
    }

    #[tokio::test]
    async fn delete_group_removes_membership() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let g = NodeGroup {members: vec![],  id: NodeGroupId::new(), name: "家".into() };
        let keep = NodeGroup {members: vec![],  id: NodeGroupId::new(), name: "留".into() };
        ops::save_node_group(&rt, g.clone()).await.unwrap();
        ops::save_node_group(&rt, keep.clone()).await.unwrap();
        ops::save_manual_node(&rt, proxy_node("a", vec![g.id.clone(), keep.id.clone()])).await.unwrap();
        ops::save_manual_node(&rt, proxy_node("b", vec![g.id.clone()])).await.unwrap();

        ops::delete_node_group(&rt, g.id.clone()).await.unwrap();
        let m = rt.model();
        assert_eq!(m.node_groups, vec![keep.clone()]);
        assert!(m.manual_nodes.iter().all(|n| !n.groups.contains(&g.id)));
        assert_eq!(m.manual_nodes[0].groups, vec![keep.id]);
    }

    #[tokio::test]
    async fn delete_referenced_group_marks_exit_missing() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let g = NodeGroup {members: vec![],  id: NodeGroupId::new(), name: "家".into() };
        ops::save_node_group(&rt, g.clone()).await.unwrap();
        let exit = Exit {
            id: ExitId::new(),
            name: "e".into(),
            kind: ExitKind::Group {
                strategy: GroupStrategy::UrlTest,
                members: vec![ExitMember::Group { group: GroupRef::Custom(g.id.clone()) }],
                selected: None,
            },
            interface: None,

        };
        let exit_id = exit.id.clone();
        ops::save_exit(&rt, exit).await.unwrap();
        ops::delete_node_group(&rt, g.id).await.unwrap();
        assert!(rt.model().node_groups.is_empty());
        assert_eq!(rt.status().health.exits[&exit_id].status, crate::model::health::ExitStatus::AllMembersMissing);
    }

    #[tokio::test]
    async fn delete_tailscale_removes_state_dir() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let t = ts_node("家里", None);
        ops::save_manual_node(&rt, t.clone()).await.unwrap();
        let dir = rt.core_workdir().join("tailscale").join(&t.id.0);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tailscaled.state"), "x").unwrap();

        ops::delete_manual_node(&rt, t.id.clone()).await.unwrap();
        assert!(rt.model().manual_nodes.is_empty());
        assert!(!dir.exists(), "state dir removed");
        // Deleting an instance whose dir never existed still succeeds.
        let t2 = ts_node("b", None);
        ops::save_manual_node(&rt, t2.clone()).await.unwrap();
        ops::delete_manual_node(&rt, t2.id).await.unwrap();
    }

    #[tokio::test]
    async fn mutate_normalizes_tailscale_exit_interface() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let t = ts_node("t", None);
        let p = proxy_node("p", vec![]);
        ops::save_manual_node(&rt, t.clone()).await.unwrap();
        ops::save_manual_node(&rt, p.clone()).await.unwrap();
        let only_ts =
            Exit { id: ExitId::new(), name: "ts".into(), kind: ExitKind::Node { node: mref(&t) }, interface: None };
        let other =
            Exit { id: ExitId::new(), name: "p".into(), kind: ExitKind::Node { node: mref(&p) }, interface: None };
        ops::save_exit(&rt, only_ts.clone()).await.unwrap();
        ops::save_exit(&rt, other.clone()).await.unwrap();

        let guid = Some(InterfaceGuid("{B}".into()));
        let mut t2 = t.clone();
        if let ManualNodeKind::Tailscale(o) = &mut t2.kind {
            o.interface = guid.clone();
        }
        ops::save_manual_node(&rt, t2).await.unwrap();
        let m = rt.model();
        assert_eq!(m.exits.iter().find(|e| e.id == only_ts.id).unwrap().interface, guid);
        assert_eq!(m.exits.iter().find(|e| e.id == other.id).unwrap().interface, None);
    }

    #[tokio::test]
    async fn select_member_from_group_expansion_ok() {
        let td = tempfile::tempdir().unwrap();
        let rt = runtime(&td);
        let mut s = sub("http://127.0.0.1:1/x");
        let n = |name: &str| Node {
            name: name.into(),
            proxy_type: "ss".into(),
            server: "1.2.3.4".into(),
            raw: serde_json::json!({"name": name}),
        };
        s.nodes = vec![n("HK"), n("JP")];
        let sid = s.id.clone();
        rt.mutate(|m| m.subscriptions.push(s)).await.unwrap();
        let group = Exit {
            id: ExitId::new(),
            name: "组".into(),
            kind: ExitKind::Group {
                strategy: GroupStrategy::Select,
                members: vec![ExitMember::Group { group: GroupRef::Subscription(sid.clone()) }],
                selected: None,
            },
            interface: None,

        };
        ops::save_exit(&rt, group.clone()).await.unwrap();
        let jp = NodeRef::Subscription { subscription_id: sid.clone(), name: "JP".into() };
        ops::select_group_member(&rt, group.id.clone(), jp.clone()).await.unwrap();
        let m = rt.model();
        let ExitKind::Group { selected, .. } = &m.exits[0].kind else { panic!() };
        assert_eq!(selected.as_ref(), Some(&jp));
        let gone = NodeRef::Subscription { subscription_id: sid, name: "XX".into() };
        assert!(ops::select_group_member(&rt, group.id, gone).await.is_err());
    }
}
