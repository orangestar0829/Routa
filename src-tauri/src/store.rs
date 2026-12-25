use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::model::{ListenerId, ManualNodeKind, Model};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, specta::Type)]
pub struct Bytes {
    pub up: u64,
    pub down: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, specta::Type)]
pub struct TrafficTotals {
    pub total: Bytes,
    pub per_listener: HashMap<ListenerId, Bytes>,
}

pub struct Store {
    dir: PathBuf,
}

const STATE_FILE: &str = "state.json";
const BEFORE_MULTIHOP: &str = "state.before-multihop.json";
const TRAFFIC_FILE: &str = "traffic.json";
const CORE_DIR: &str = "mihomo";

fn invalid_data(path: &Path, e: serde_json::Error) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: {e}", path.display()),
    )
}

/// Missing file -> `Ok(None)`; unreadable or malformed file -> error (never a silent default).
pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| invalid_data(path, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Restricts directory permissions to owner-only (`0700`) on Unix.
pub(crate) fn set_dir_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Restricts file permissions to owner-only (`0600`) on Unix.
pub(crate) fn set_file_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Creates a new/truncated file with owner-only permissions (`0600`) on Unix.
pub(crate) fn create_private_file(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts.open(path)?;
    set_file_private(path)?;
    Ok(f)
}

/// Write `<path>.tmp`, flush + sync, then rename over the target.
pub(crate) fn write_bytes_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if !dir.exists() {
            fs::create_dir_all(dir)?;
            set_dir_private(dir)?;
        }
    }
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    let result = (|| {
        let mut f = create_private_file(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Write `<path>.tmp`, flush + sync, then rename over the target.
pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let data = serde_json::to_vec_pretty(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_bytes_atomic(path, &data)
}

const PROCESS_ROUTING_VERSION: u64 = 2;

/// Reset only the resources formerly created for application routing.
fn reset_legacy_rules(raw: &mut serde_json::Value) {
    if let Some(routing) = raw.get_mut("process_routing").and_then(|v| v.as_object_mut()) {
        routing.insert("rules".into(), serde_json::json!([]));
        routing.remove("enabled");
    }
}

fn drop_legacy_endpoints(raw: &mut serde_json::Value) -> bool {
    let mut removed = false;
    for key in ["listeners", "exits"] {
        if let Some(items) = raw.get_mut(key).and_then(|v| v.as_array_mut()) {
            let before = items.len();
            items.retain(|item| item.get("hidden").and_then(|v| v.as_bool()) != Some(true));
            removed |= before != items.len();
        }
    }
    removed
}

impl Store {
    pub fn open(dir: PathBuf) -> io::Result<Self> {
        let core_dir = dir.join(CORE_DIR);
        fs::create_dir_all(&core_dir)?;
        set_dir_private(&dir)?;
        set_dir_private(&core_dir)?;
        Ok(Self { dir })
    }

    pub fn load_model(&self) -> io::Result<Model> {
        let raw: Option<serde_json::Value> = read_json(&self.dir.join(STATE_FILE))?;
        let Some(mut raw) = raw else { return Ok(Model::default()); };
        let version = raw.get("process_routing_version").map_or(Ok(0), |v| {
            v.as_u64()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid process_routing_version"))
        })?;
        if version > PROCESS_ROUTING_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "process_routing_version is from a newer app release",
            ));
        }
        let reset = version < PROCESS_ROUTING_VERSION;
        if reset { reset_legacy_rules(&mut raw); }
        let removed_endpoints = drop_legacy_endpoints(&mut raw);
        let old = raw.get("proxy_layout_version").and_then(|v| v.as_u64()).unwrap_or(0) < 1;
        let mut model: Model = serde::Deserialize::deserialize(&raw).map_err(|e| invalid_data(&self.state_path(), e))?;
        if old {
            crate::model::migrate::private_outbounds(&mut model);
        }
        model.settings.core_path = None;
        if reset || removed_endpoints {
            if old {
                self.save_model(&model)?;
            } else {
                raw["process_routing_version"] = PROCESS_ROUTING_VERSION.into();
                write_json_atomic(&self.state_path(), &raw)?;
            }
        }
        Ok(model)
    }

    pub fn save_model(&self, m: &Model) -> io::Result<()> {
        let mut value = serde_json::to_value(m).map_err(io::Error::other)?;
        value["process_routing_version"] = PROCESS_ROUTING_VERSION.into();
        value["proxy_layout_version"] = serde_json::json!(1);
        // Keep the old preview readable until the profile actually uses
        // more than two hops. IPC always exposes the canonical ordered list.
        let mut needs_new_reader = false;
        for (i, node) in m.manual_nodes.iter().enumerate() {
            if let ManualNodeKind::Chain(chain) = &node.kind {
                if let [entry, exit] = chain.hops.as_slice() {
                    value["manual_nodes"][i]["kind"]["Chain"] = serde_json::json!({"entry":entry, "exit":exit});
                } else {
                    needs_new_reader = true;
                }
            }
        }
        if needs_new_reader { self.backup_before_multihop()?; }
        write_json_atomic(&self.state_path(), &value)
    }

    /// Called under the same single-writer model save as state.json. A
    /// failed backup aborts the incompatible save; never replace a backup.
    fn backup_before_multihop(&self) -> io::Result<()> {
        let backup = self.dir.join(BEFORE_MULTIHOP);
        match fs::metadata(&backup) {
            Ok(info) if info.is_file() => return Ok(()),
            Ok(_) => return Err(io::Error::other("multi-hop backup path is not a file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let path = self.state_path();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let old: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| invalid_data(&path, e))?;
        let already_ordered = old["manual_nodes"].as_array().into_iter().flatten()
            .any(|node| node.pointer("/kind/Chain/hops").is_some());
        if !already_ordered { write_bytes_atomic(&backup, &bytes)?; }
        Ok(())
    }

    pub fn load_totals(&self) -> io::Result<TrafficTotals> {
        Ok(read_json(&self.dir.join(TRAFFIC_FILE))?.unwrap_or_default())
    }

    pub fn save_totals(&self, t: &TrafficTotals) -> io::Result<()> {
        write_json_atomic(&self.dir.join(TRAFFIC_FILE), t)
    }

    pub fn state_path(&self) -> PathBuf {
        self.dir.join(STATE_FILE)
    }

    pub fn traffic_path(&self) -> PathBuf {
        self.dir.join(TRAFFIC_FILE)
    }

    pub fn config_path(&self) -> PathBuf {
        self.core_workdir().join("config.yaml")
    }

    pub fn core_workdir(&self) -> PathBuf {
        self.dir.join(CORE_DIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_tmp() -> (tempfile::TempDir, Store) {
        let td = tempfile::tempdir().unwrap();
        let store = Store::open(td.path().join("data")).unwrap();
        (td, store)
    }

    #[test]
    fn legacy_chain_reads_in_order_without_rewriting_or_changing_references() {
        use serde_json::json;
        let (_td, store) = open_tmp();
        let entry = json!({"subscription_id":"s1", "name":"original entry"});
        let exit = json!({"manual_id":"n3"});
        let chain_ref = json!({"manual_id":"stable-chain"});
        let raw = json!({
            "process_routing_version": PROCESS_ROUTING_VERSION,
            "proxy_layout_version": 1,
            "manual_nodes":[{"id":"stable-chain", "name":"My chain", "kind":{
                "Chain":{"entry":entry, "exit":exit}
            }}],
            "exits":[{"id":"port-out", "name":"out", "kind":{"Node":{"node":chain_ref}}}],
            "listeners":[{"id":"listener", "name":"p", "port":7891,"exit":"port-out"}],
            "shared_rules":[{"enabled":true,"matcher":"Domain","value":"local.test",
                "action":{"Target":{"target":chain_ref,"unavailable":"Reject"}}}]
        });
        let bytes = serde_json::to_vec_pretty(&raw).unwrap();
        fs::write(store.state_path(), &bytes).unwrap();
        let mut m = store.load_model().unwrap();
        assert_eq!(fs::read(store.state_path()).unwrap(), bytes);
        assert_eq!(serde_json::to_value(&m).unwrap()["manual_nodes"][0]["kind"]["Chain"], json!({"hops":[entry, exit]}));
        store.save_model(&m).unwrap();
        assert_eq!(store.load_model().unwrap(), m);
        let pair_bytes = fs::read(store.state_path()).unwrap();
        let pair: serde_json::Value = serde_json::from_slice(&pair_bytes).unwrap();
        assert_eq!(pair["manual_nodes"][0]["kind"], raw["manual_nodes"][0]["kind"]);
        let backup = store.dir.join(BEFORE_MULTIHOP);
        assert!(!backup.exists(), "two-hop-only save stays readable without migration");
        let chain = &mut m.manual_nodes[0];
        assert_eq!(chain.id.0, "stable-chain");
        let ManualNodeKind::Chain(c) = &mut chain.kind else { panic!("lost chain") };
        assert_eq!(serde_json::to_value(&c.hops).unwrap(), json!([entry, exit]));
        c.hops.insert(1, serde_json::from_value(json!({"manual_id":"n2"})).unwrap());
        // If the pre-multihop snapshot can't be made, the old state survives.
        fs::create_dir(&backup).unwrap();
        assert!(store.save_model(&m).is_err());
        assert_eq!(fs::read(store.state_path()).unwrap(), pair_bytes);
        fs::remove_dir(&backup).unwrap();
        store.save_model(&m).unwrap();
        let saved: serde_json::Value = read_json(&store.state_path()).unwrap().unwrap();
        assert_eq!(saved["manual_nodes"][0]["kind"]["Chain"], json!({"hops":[entry, {"manual_id":"n2"}, exit]}));
        assert_eq!(saved["exits"][0]["kind"]["Node"]["node"], chain_ref);
        assert_eq!(saved["listeners"][0]["exit"], "port-out");
        assert_eq!(saved["shared_rules"], raw["shared_rules"]);
        assert_eq!(store.load_model().unwrap(), m);
        assert_eq!(fs::read(&backup).unwrap(), pair_bytes);
        m.manual_nodes[0].name = "new name".into();
        store.save_model(&m).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), pair_bytes, "never overwrite the rollback copy");
        for ambiguous in [
            json!({"entry":entry}), json!({"hops":[entry, exit],"entry":entry,"exit":exit}),
        ] {
            assert!(serde_json::from_value::<ManualNodeKind>(json!({"Chain":ambiguous})).is_err());
        }
    }

    #[test]
    fn legacy_layout_preserves_user_exit_without_backup() {
        let (_td, store) = open_tmp();
        let mut model = Model::default();
        let e = crate::model::Exit { name: "旧方案".into(), ..Default::default() };
        model.exits.push(e.clone());
        let original = serde_json::to_vec(&model).unwrap();
        fs::write(store.state_path(), &original).unwrap();
        let migrated = store.load_model().unwrap();
        assert_eq!(migrated.listeners.len(),1);
        assert!(!migrated.listeners[0].user_enabled);
        assert_eq!(migrated.listeners[0].exit,Some(e.id));
        assert!(!store.dir.join("state.before-v43.json").exists());
        store.save_model(&migrated).unwrap();
        assert_eq!(store.load_model().unwrap(),migrated);
        assert!(!store.dir.join("state.before-v43.json").exists());
    }
    #[test]
    fn legacy_rules_reset_once_preserving_user_resources() {
        let (_td, store) = open_tmp();
        let raw = serde_json::json!({
            "proxy_layout_version": 1,
            "subscriptions": [{"id":"s","name":"订阅","url":"https://example.org/sub"}],
            "listeners": [{"id":"mine","exit":"out"},{"id":"auto","hidden":true}],
            "exits": [{"id":"out"},{"id":"private","hidden":true}],
            "process_routing":{"exit_prompt":false,"rules":[{"node":"old"},{"exe_path":"old"}]}
        });
        write_json_atomic(&store.state_path(), &raw).unwrap();
        let mut m = store.load_model().unwrap();
        assert!(m.process_routing.rules.is_empty());
        assert!(!m.process_routing.exit_prompt);
        assert_eq!((m.listeners.len(), m.exits.len(), m.subscriptions.len()), (1,1,1));
        assert_eq!(m.listeners[0].exit.as_ref(), Some(&m.exits[0].id));
        let saved: serde_json::Value = read_json(&store.state_path()).unwrap().unwrap();
        assert_eq!(saved["process_routing_version"], PROCESS_ROUTING_VERSION);
        assert_eq!(fs::read_dir(&store.dir).unwrap().count(), 2); // state.json and mihomo/
        m.process_routing.rules.push(crate::model::ProcessRule {
            target: Some(crate::model::RuleTarget::Direct), ..Default::default()
        });
        store.save_model(&m).unwrap();
        assert_eq!(store.load_model().unwrap(), m);
    }

    #[test]
    fn removing_obsolete_hidden_endpoints_preserves_v2_rules() {
        let (_td, store) = open_tmp();
        let mut model = Model::default();
        model.process_routing.rules.push(crate::model::ProcessRule::default());
        store.save_model(&model).unwrap();
        let mut raw: serde_json::Value = read_json(&store.state_path()).unwrap().unwrap();
        raw["listeners"] = serde_json::json!([{"id":"unused","hidden":true}]);
        write_json_atomic(&store.state_path(), &raw).unwrap();
        assert_eq!(store.load_model().unwrap(), model);
        let saved: serde_json::Value = read_json(&store.state_path()).unwrap().unwrap();
        assert_eq!(saved["listeners"], serde_json::json!([]));
    }

    #[test]
    fn open_creates_dirs_and_paths() {
        let (td, s) = open_tmp();
        assert!(td.path().join("data").is_dir());
        assert!(td.path().join("data").join("mihomo").is_dir());
        assert_eq!(s.core_workdir(), td.path().join("data").join("mihomo"));
        assert_eq!(
            s.config_path(),
            td.path().join("data").join("mihomo").join("config.yaml")
        );
    }

    #[test]
    fn load_missing_returns_default() {
        let (_td, s) = open_tmp();
        assert_eq!(s.load_model().unwrap(), Model::default());
        assert_eq!(s.load_totals().unwrap(), TrafficTotals::default());
    }

    #[test]
    fn save_then_load_roundtrip() {
        let (_td, s) = open_tmp();
        let mut m = Model::default();
        m.settings.controller_port = 9123;
        s.save_model(&m).unwrap();
        assert_eq!(s.load_model().unwrap(), m);

        let mut t = TrafficTotals::default();
        t.total = Bytes { up: 1, down: 2 };
        t.per_listener
            .insert(ListenerId("l-1".into()), Bytes { up: 3, down: 4 });
        s.save_totals(&t).unwrap();
        assert_eq!(s.load_totals().unwrap(), t);
    }

    #[test]
    fn listener_id_map_key_is_plain_string() {
        let mut t = TrafficTotals::default();
        t.per_listener
            .insert(ListenerId("abc".into()), Bytes { up: 1, down: 2 });
        let v: serde_json::Value = serde_json::to_value(&t).unwrap();
        assert_eq!(v["per_listener"]["abc"]["down"], 2);
    }

    #[test]
    fn save_is_atomic_leaves_no_tmp() {
        let (td, s) = open_tmp();
        s.save_model(&Model::default()).unwrap();
        s.save_model(&Model::default()).unwrap();
        s.save_totals(&TrafficTotals::default()).unwrap();
        let names: Vec<String> = fs::read_dir(td.path().join("data"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"state.json".to_string()));
        assert!(names.contains(&"traffic.json".to_string()));
        assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
    }

    #[test]
    fn corrupt_state_json_is_error_not_default() {
        let (td, s) = open_tmp();
        fs::write(td.path().join("data").join("state.json"), "{ not json").unwrap();
        let err = s.load_model().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        // the corrupt file must be left untouched
        assert_eq!(
            fs::read_to_string(td.path().join("data").join("state.json")).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn corrupt_traffic_json_is_error_not_default() {
        let (td, s) = open_tmp();
        fs::write(td.path().join("data").join("traffic.json"), "").unwrap();
        let err = s.load_totals().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
