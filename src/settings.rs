//! Persisted settings, stored in `OpenRGB.json` under `EsphomePlugin`.

use crate::node::Endpoint;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MIN_INTERVAL_FLOOR_MS: i64 = 10;
pub const MIN_INTERVAL_CEILING_MS: i64 = 5_000;
const DEFAULT_INTERVAL_MS: i64 = 50;

/// A node the user added or gave credentials to. Discovered nodes need no entry unless they
/// use encryption or should be ignored.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeConfig {
    /// `host`, `host:port`, an IP address, or the name the node announces over mDNS.
    pub address: String,
    /// Base64 API encryption key (`api: encryption: key:` in the node's YAML), empty for none.
    pub encryption_key: String,
    /// Legacy API password, empty for none.
    pub password: String,
    /// Connect to the node; false keeps the entry but leaves the node alone.
    pub enabled: bool,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            address: String::new(),
            encryption_key: String::new(),
            password: String::new(),
            enabled: true,
        }
    }
}

impl std::fmt::Debug for NodeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeConfig")
            .field("address", &self.address)
            .field("encryption_key", &redacted(&self.encryption_key))
            .field("password", &redacted(&self.password))
            .field("enabled", &self.enabled)
            .finish()
    }
}

fn redacted(secret: &str) -> &'static str {
    if secret.is_empty() { "" } else { "<redacted>" }
}

impl NodeConfig {
    /// The matching key of this entry (normalized host), or `None` if the address is unusable.
    pub fn host_key(&self) -> Option<String> {
        Endpoint::parse(&self.address).map(|e| e.name_key())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub nodes: Vec<NodeConfig>,
    /// Find nodes on the local network over mDNS (`_esphomelib._tcp`).
    pub discovery: bool,
    /// Per-light minimum time between commands.
    pub min_interval_ms: i64,
    /// Mirror changes made on the node (Home Assistant, buttons, automations) into OpenRGB.
    pub sync_from_node: bool,
    /// Black = off, otherwise the dimmest "on" state.
    pub black_turns_off: bool,
    /// Lights the user hid, as `<node name>/<object id>`.
    pub excluded: BTreeSet<String>,
    /// Tab layout: widths of the left (options, node form) and right (tables) columns, as
    /// last dragged; empty until the handle is first moved.
    pub tab_columns: Vec<u32>,
    /// Tab layout: heights of the Nodes and Lights panes, as last dragged.
    pub tab_rows: Vec<u32>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            discovery: true,
            min_interval_ms: DEFAULT_INTERVAL_MS,
            sync_from_node: true,
            black_turns_off: true,
            excluded: BTreeSet::new(),
            tab_columns: Vec::new(),
            tab_rows: Vec::new(),
        }
    }
}

// Hand-written in NodeConfig so keys and passwords never end up in a log line.
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("nodes", &self.nodes)
            .field("discovery", &self.discovery)
            .field("min_interval_ms", &self.min_interval_ms)
            .field("sync_from_node", &self.sync_from_node)
            .field("black_turns_off", &self.black_turns_off)
            .field("excluded", &self.excluded)
            .field("tab_columns", &self.tab_columns)
            .field("tab_rows", &self.tab_rows)
            .finish()
    }
}

/// Clamps a command interval to the supported range.
pub fn clamp_interval(ms: i64) -> u64 {
    // The clamp makes the value positive, so the conversion cannot fail.
    u64::try_from(ms.clamp(MIN_INTERVAL_FLOOR_MS, MIN_INTERVAL_CEILING_MS)).unwrap_or(50)
}

/// Why an encryption key cannot be used. The key itself is never part of the message.
pub fn check_key(key: &str) -> Result<(), &'static str> {
    if key.is_empty() {
        return Ok(());
    }
    match STANDARD.decode(key) {
        Ok(bytes) if bytes.len() == 32 => Ok(()),
        Ok(_) => Err("The encryption key must be 32 bytes (44 base64 characters)."),
        Err(_) => Err("The encryption key is not valid base64."),
    }
}

impl Settings {
    /// Trims strings, clamps the interval, drops unusable and duplicate node entries (the
    /// last entry for a host wins) and empty light ids.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.min_interval_ms = self
            .min_interval_ms
            .clamp(MIN_INTERVAL_FLOOR_MS, MIN_INTERVAL_CEILING_MS);
        let mut seen = BTreeSet::new();
        let mut nodes = Vec::new();
        for mut node in std::mem::take(&mut self.nodes).into_iter().rev() {
            node.address = String::from(node.address.trim());
            node.encryption_key = String::from(node.encryption_key.trim());
            if let Some(key) = node.host_key()
                && seen.insert(key)
            {
                nodes.push(node);
            }
        }
        nodes.reverse();
        self.nodes = nodes;
        self.excluded.retain(|e| !e.is_empty());
        self
    }

    pub fn node(&self, host_key: &str) -> Option<&NodeConfig> {
        self.nodes
            .iter()
            .find(|n| n.host_key().as_deref() == Some(host_key))
    }

    fn node_mut(&mut self, host_key: &str) -> Option<&mut NodeConfig> {
        self.nodes
            .iter_mut()
            .find(|n| n.host_key().as_deref() == Some(host_key))
    }

    /// Adds `node` or replaces the entry with the same host.
    pub fn upsert_node(&mut self, node: NodeConfig) {
        let Some(key) = node.host_key() else {
            return;
        };
        match self.node_mut(&key) {
            Some(existing) => *existing = node,
            None => self.nodes.push(node),
        }
    }

    /// Removes the entry for `host_key`; false if there was none.
    pub fn remove_node(&mut self, host_key: &str) -> bool {
        let before = self.nodes.len();
        self.nodes
            .retain(|n| n.host_key().as_deref() != Some(host_key));
        self.nodes.len() != before
    }

    /// Enables or disables a node, creating an entry for a node that was only discovered.
    pub fn set_node_enabled(&mut self, host_key: &str, enabled: bool) {
        if let Some(node) = self.node_mut(host_key) {
            node.enabled = enabled;
        } else {
            self.nodes.push(NodeConfig {
                address: host_key.to_owned(),
                enabled,
                ..NodeConfig::default()
            });
        }
    }

    pub fn is_shown(&self, light_id: &str) -> bool {
        !self.excluded.contains(light_id)
    }

    pub fn set_shown(&mut self, light_id: &str, shown: bool) {
        if shown {
            self.excluded.remove(light_id);
        } else {
            self.excluded.insert(light_id.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "AAECAwQFBgcICRAREhMUFRYXGBkgISIjJCUmJygpMDE=";

    fn from(value: serde_json::Value) -> Settings {
        serde_json::from_value::<Settings>(value)
            .unwrap()
            .normalized()
    }

    fn node(address: &str) -> NodeConfig {
        NodeConfig {
            address: address.into(),
            ..NodeConfig::default()
        }
    }

    #[test]
    fn defaults_from_empty_json() {
        let s = from(json!({}));
        assert_eq!(s.min_interval_ms, 50);
        assert!(s.discovery && s.sync_from_node && s.black_turns_off);
        assert!(s.nodes.is_empty() && s.excluded.is_empty());
        let n: NodeConfig = serde_json::from_value(json!({"address": "x"})).unwrap();
        assert!(n.enabled, "entries are enabled unless stored otherwise");
    }

    #[test]
    fn round_trip() {
        let s = Settings {
            nodes: vec![NodeConfig {
                address: "192.168.1.5:6053".into(),
                encryption_key: KEY.into(),
                password: String::new(),
                enabled: false,
            }],
            discovery: false,
            min_interval_ms: 100,
            sync_from_node: false,
            black_turns_off: false,
            excluded: ["desk/strip".into()].into(),
            tab_columns: vec![420, 900],
            tab_rows: vec![160, 400],
        };
        let value = serde_json::to_value(&s).unwrap();
        assert_eq!(value["nodes"][0]["address"], "192.168.1.5:6053");
        assert_eq!(from(value), s);
    }

    #[test]
    fn normalizes_and_dedupes_nodes() {
        let s = from(
            json!({"min_interval_ms": 1, "excluded": ["", "a/b"], "nodes": [
                {"address": " desk.local ", "encryption_key": " k1 "},
                {"address": ""},
                {"address": "bad host"},
                {"address": "DESK:6053", "encryption_key": "k2"},
                {"address": "10.0.0.2"}
            ]}),
        );
        assert_eq!(s.min_interval_ms, 10);
        assert_eq!(s.excluded, ["a/b".to_owned()].into());
        let addresses: Vec<_> = s.nodes.iter().map(|n| n.address.as_str()).collect();
        assert_eq!(
            addresses,
            ["DESK:6053", "10.0.0.2"],
            "last entry per host wins"
        );
        assert_eq!(s.nodes[0].encryption_key, "k2");
        assert_eq!(
            from(json!({"min_interval_ms": 999_999})).min_interval_ms,
            5000
        );
        assert_eq!(clamp_interval(-1), 10);
    }

    #[test]
    fn upsert_remove_and_enable() {
        let mut s = Settings::default();
        s.upsert_node(node("desk"));
        s.upsert_node(NodeConfig {
            encryption_key: KEY.into(),
            ..node("desk.local:6053")
        });
        assert_eq!(s.nodes.len(), 1);
        assert_eq!(s.node("desk").unwrap().encryption_key, KEY);

        s.set_node_enabled("desk", false);
        s.set_node_enabled("closet", false);
        assert!(!s.node("desk").unwrap().enabled);
        assert!(!s.node("closet").unwrap().enabled, "entry created");

        assert!(s.remove_node("closet"));
        assert!(!s.remove_node("closet"));
        s.upsert_node(node(""));
        assert_eq!(s.nodes.len(), 1, "unusable address ignored");
    }

    #[test]
    fn debug_hides_secrets() {
        let s = Settings {
            nodes: vec![NodeConfig {
                address: "desk".into(),
                encryption_key: KEY.into(),
                password: "hunter2".into(),
                enabled: true,
            }],
            ..Settings::default()
        };
        let text = format!("{s:?}");
        assert!(!text.contains(KEY) && !text.contains("hunter2"), "{text}");
        assert!(text.contains("<redacted>"));
    }

    #[test]
    fn checks_keys_without_echoing_them() {
        assert_eq!(check_key(""), Ok(()));
        assert_eq!(check_key(KEY), Ok(()));
        let short = STANDARD.encode([1u8; 16]);
        assert!(check_key(&short).unwrap_err().contains("32 bytes"));
        let bad = check_key("not base64!").unwrap_err();
        assert!(!bad.contains("not base64!"));
    }

    #[test]
    fn visibility() {
        let mut s = Settings::default();
        assert!(s.is_shown("n/a"));
        s.set_shown("n/a", false);
        assert!(!s.is_shown("n/a"));
        s.set_shown("n/a", true);
        assert!(s.excluded.is_empty());
    }
}
