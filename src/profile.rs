//! What an OpenRGB profile stores for this plugin: which lights are shown, the command options
//! and which nodes are enabled. Node addresses, encryption keys and passwords stay in the
//! plugin settings and are never written into a profile.

use crate::settings::Settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Format version written into every profile; newer or older versions are ignored.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    /// Hidden lights, `<node name>/<object id>`.
    excluded: BTreeSet<String>,
    min_interval_ms: i64,
    sync_from_node: bool,
    black_turns_off: bool,
    /// Enabled flag per saved node, keyed by its normalized host name (not its address).
    nodes: BTreeMap<String, bool>,
}

/// The profile data for `settings`.
pub fn save(settings: &Settings) -> Value {
    let snapshot = Snapshot {
        version: VERSION,
        excluded: settings.excluded.clone(),
        min_interval_ms: settings.min_interval_ms,
        sync_from_node: settings.sync_from_node,
        black_turns_off: settings.black_turns_off,
        nodes: settings
            .nodes
            .iter()
            .filter_map(|n| n.host_key().map(|k| (k, n.enabled)))
            .collect(),
    };
    serde_json::to_value(snapshot).unwrap_or(Value::Null)
}

/// `settings` with the profile `data` applied, or why it was ignored. Nodes the profile names
/// but the settings do not have are left alone unless the profile disables them (like the
/// tab's node toggle does).
pub fn apply(settings: &Settings, data: &Value) -> Result<Settings, String> {
    if data.is_null() {
        return Err("the profile has no data for this plugin".into());
    }
    let version = data.get("version").and_then(Value::as_u64);
    if version != Some(u64::from(VERSION)) {
        return Err(format!("unsupported profile data version {version:?}"));
    }
    let snapshot: Snapshot =
        serde_json::from_value(data.clone()).map_err(|e| format!("invalid profile data: {e}"))?;
    let mut out = settings.clone();
    out.excluded = snapshot.excluded;
    out.min_interval_ms = snapshot.min_interval_ms;
    out.sync_from_node = snapshot.sync_from_node;
    out.black_turns_off = snapshot.black_turns_off;
    for (key, enabled) in snapshot.nodes {
        if enabled && out.node(&key).is_none() {
            continue;
        }
        out.set_node_enabled(&key, enabled);
    }
    Ok(out.normalized())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::NodeConfig;
    use serde_json::json;

    const KEY: &str = "AAECAwQFBgcICRAREhMUFRYXGBkgISIjJCUmJygpMDE=";

    fn settings() -> Settings {
        Settings {
            nodes: vec![NodeConfig {
                address: "Desk.local:6053".into(),
                encryption_key: KEY.into(),
                password: "hunter2".into(),
                enabled: false,
            }],
            min_interval_ms: 120,
            sync_from_node: false,
            black_turns_off: false,
            excluded: ["desk/strip".into()].into(),
            ..Settings::default()
        }
    }

    #[test]
    fn round_trip() {
        let saved = save(&settings());
        let restored = apply(&Settings::default(), &saved);
        // Unknown-but-disabled nodes get an entry; the rest comes back as saved.
        let restored = restored.unwrap();
        assert_eq!(restored.excluded, settings().excluded);
        assert_eq!(restored.min_interval_ms, 120);
        assert!(!restored.sync_from_node && !restored.black_turns_off);
        assert!(!restored.node("desk").unwrap().enabled);
        assert_eq!(apply(&settings(), &saved).unwrap(), settings());
    }

    #[test]
    fn secrets_and_addresses_never_saved() {
        let saved = save(&settings());
        let keys: BTreeSet<&str> = saved
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "black_turns_off",
                "excluded",
                "min_interval_ms",
                "nodes",
                "sync_from_node",
                "version"
            ]
            .into()
        );
        assert_eq!(saved["nodes"], json!({"desk": false}));
        let text = saved.to_string();
        for secret in [
            KEY,
            "hunter2",
            "Desk.local",
            "6053",
            "encryption_key",
            "password",
            "address",
        ] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
    }

    #[test]
    fn invalid_data_is_ignored() {
        let base = settings();
        for data in [
            Value::Null,
            json!("x"),
            json!({}),
            json!({"version": 2, "excluded": []}),
            json!({"version": 1, "excluded": 5}),
            json!({"version": 1}),
        ] {
            assert!(apply(&base, &data).is_err(), "{data}");
        }
    }

    #[test]
    fn enabling_unknown_nodes_adds_nothing() {
        let mut data = save(&Settings::default());
        data["nodes"] = json!({"closet": true});
        assert_eq!(apply(&Settings::default(), &data).unwrap().nodes, vec![]);
    }
}
