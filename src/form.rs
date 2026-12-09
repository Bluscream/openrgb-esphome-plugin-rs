//! The settings tab: options, the node list with an add/change form, and the light list.

use crate::client::NodeStatus;
use crate::light::LightInfo;
use crate::node::Target;
use crate::settings::{MIN_INTERVAL_CEILING_MS, MIN_INTERVAL_FLOOR_MS, Settings};
use openrgb_plugin::ui::{Event, Form, Item, Row, Split, Update};
use serde_json::Value;

pub const INTERVAL: &str = "interval";
pub const DISCOVERY: &str = "discovery";
pub const SYNC: &str = "sync";
pub const BLACK_OFF: &str = "black_off";
pub const SAVE: &str = "save";
pub const STATUS: &str = "status";
pub const NODES: &str = "nodes";
pub const NODE_ADDRESS: &str = "node_address";
pub const NODE_KEY: &str = "node_key";
pub const NODE_PASSWORD: &str = "node_password";
pub const NODE_SAVE: &str = "node_save";
pub const NODE_REMOVE: &str = "node_remove";
pub const NODE_STATUS: &str = "node_status";
pub const LIGHTS: &str = "lights";
/// Splitter between the left column (options, node form) and the tables.
pub const COLUMNS: &str = "columns";
/// Splitter between the Nodes and Lights tables.
pub const ROWS: &str = "rows";

/// Smallest widths of the left column and the tables.
const MIN_COLUMNS: [u32; 2] = [260, 360];
/// Smallest heights of the Nodes and Lights panes.
const MIN_ROWS: [u32; 2] = [90, 140];

/// What the tab shows about one node.
pub struct NodeRow<'a> {
    pub target: &'a Target,
    /// Friendly name the node reported, empty before the first connection.
    pub name: &'a str,
    pub status: NodeStatus,
    pub status_text: &'a str,
}

/// Copies the option inputs of any tab event into `settings`.
pub fn apply_options(settings: &mut Settings, event: &Event) {
    if let Some(v) = event.int(INTERVAL) {
        settings.min_interval_ms = v.clamp(MIN_INTERVAL_FLOOR_MS, MIN_INTERVAL_CEILING_MS);
    }
    if let Some(v) = event.check(DISCOVERY) {
        settings.discovery = v;
    }
    if let Some(v) = event.check(SYNC) {
        settings.sync_from_node = v;
    }
    if let Some(v) = event.check(BLACK_OFF) {
        settings.black_turns_off = v;
    }
}

/// Clears a text or password input.
pub fn clear(id: &str) -> Update {
    Update::value(id, Value::String(String::new()))
}

pub fn node_rows<'a>(nodes: impl IntoIterator<Item = NodeRow<'a>>) -> Vec<Row> {
    nodes
        .into_iter()
        .map(|n| Row {
            key: n.target.key.clone(),
            checked: Some(n.target.enabled),
            cells: vec![
                if n.name.is_empty() {
                    n.target.label.clone()
                } else {
                    n.name.to_owned()
                },
                n.target.address.clone(),
                n.target.source.label().into(),
                n.target.encryption_label().into(),
                if n.status_text.is_empty() {
                    format!("{:?}", n.status)
                } else {
                    n.status_text.to_owned()
                },
            ],
            tooltip: "Untick to leave this node alone".into(),
        })
        .collect()
}

pub fn light_rows<'a>(
    settings: &Settings,
    lights: impl IntoIterator<Item = &'a LightInfo>,
) -> Vec<Row> {
    let mut lights: Vec<&LightInfo> = lights.into_iter().collect();
    lights.sort_by_cached_key(|l| (l.name.to_lowercase(), l.id.clone()));
    lights
        .into_iter()
        .map(|l| {
            let state = if !l.available {
                "unavailable"
            } else if l.state.on {
                "on"
            } else {
                "off"
            };
            Row {
                key: l.id.clone(),
                checked: Some(settings.is_shown(&l.id)),
                cells: vec![
                    l.name.clone(),
                    l.node.clone(),
                    l.mode_name().into(),
                    state.into(),
                ],
                tooltip: String::new(),
            }
        })
        .collect()
}

fn options_group(s: &Settings, status: &str) -> Item {
    Item::Group {
        title: "Options".into(),
        form: true,
        stretch: false,
        items: vec![
            Item::Int {
                id: INTERVAL.into(),
                label: "Command interval".into(),
                value: s.min_interval_ms,
                min: MIN_INTERVAL_FLOOR_MS,
                max: MIN_INTERVAL_CEILING_MS,
                step: 10,
                suffix: " ms".into(),
                tooltip: "Minimum time between two colours sent to the same light. Lower is \
                          smoother; ESPHome on Wi-Fi copes with 20-50 ms."
                    .into(),
            },
            Item::Check {
                id: DISCOVERY.into(),
                label: "Find nodes on the local network (mDNS)".into(),
                value: s.discovery,
                tooltip: String::new(),
            },
            Item::Check {
                id: SYNC.into(),
                label: "Show changes made on the node in OpenRGB".into(),
                value: s.sync_from_node,
                tooltip: "Changes from Home Assistant, buttons or automations".into(),
            },
            Item::Check {
                id: BLACK_OFF.into(),
                label: "Black turns the light off (otherwise: dimmest setting)".into(),
                value: s.black_turns_off,
                tooltip: String::new(),
            },
            Item::Button {
                id: SAVE.into(),
                label: "Save && reconnect".into(),
            },
            Item::Label {
                id: STATUS.into(),
                text: status.into(),
            },
        ],
    }
}

fn node_form() -> Item {
    Item::Group {
        title: "Add or change a node".into(),
        form: true,
        stretch: false,
        items: vec![
            Item::Text {
                id: NODE_ADDRESS.into(),
                label: "Address".into(),
                value: String::new(),
                placeholder: "192.168.1.50, esphome-desk.local:6053 or a found node's name".into(),
                tooltip: "To add a key to a node found over mDNS, enter its name as shown in the \
                          list."
                    .into(),
            },
            Item::Password {
                id: NODE_KEY.into(),
                label: "Encryption key".into(),
                value: String::new(),
                placeholder: "api: encryption: key: (base64); empty keeps the stored key".into(),
                tooltip: String::new(),
            },
            Item::Password {
                id: NODE_PASSWORD.into(),
                label: "API password (legacy)".into(),
                value: String::new(),
                placeholder: "empty keeps the stored password".into(),
                tooltip: String::new(),
            },
            Item::Button {
                id: NODE_SAVE.into(),
                label: "Save node".into(),
            },
            Item::Button {
                id: NODE_REMOVE.into(),
                label: "Remove node".into(),
            },
            Item::Label {
                id: NODE_STATUS.into(),
                text: String::new(),
            },
        ],
    }
}

/// Pane sizes to start with: the saved ones when complete (kept above the minimums), else
/// none, so Qt sizes the panes from their contents.
fn pane_sizes(saved: &[u32], min: [u32; 2]) -> Vec<u32> {
    if saved.len() == min.len() && saved.iter().all(|s| *s > 0) {
        saved.iter().zip(min).map(|(s, m)| (*s).max(m)).collect()
    } else {
        Vec::new()
    }
}

/// The pane sizes a splitter's `resized` event reports, if there is one per pane.
pub fn resized(event: &Event) -> Option<Vec<u32>> {
    let sizes: Vec<u32> = event
        .value
        .as_ref()?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_u64().and_then(|s| u32::try_from(s).ok()))
        .collect();
    (sizes.len() == 2).then_some(sizes)
}

fn nodes_group(nodes: Vec<Row>) -> Item {
    Item::Group {
        title: "Nodes".into(),
        form: false,
        stretch: false,
        items: vec![Item::Table {
            id: NODES.into(),
            columns: vec![
                "Use".into(),
                "Node".into(),
                "Address".into(),
                "Found by".into(),
                "Encryption".into(),
                "Status".into(),
            ],
            rows: nodes,
            // Fills the pane, whose height the splitter sets.
            stretch: true,
        }],
    }
}

fn lights_group(lights: Vec<Row>) -> Item {
    Item::Group {
        title: "Lights".into(),
        form: false,
        stretch: true,
        items: vec![
            Item::Label {
                id: String::new(),
                text: "Every ESPHome light with an RGB colour mode becomes a one-LED OpenRGB \
                       device. Untick a light to hide it from OpenRGB."
                    .into(),
            },
            Item::Table {
                id: LIGHTS.into(),
                columns: vec![
                    "Show".into(),
                    "Light".into(),
                    "Node".into(),
                    "Colour mode".into(),
                    "State".into(),
                ],
                rows: lights,
                stretch: true,
            },
        ],
    }
}

pub fn build<'a>(
    settings: &Settings,
    status: &str,
    nodes: impl IntoIterator<Item = NodeRow<'a>>,
    lights: impl IntoIterator<Item = &'a LightInfo>,
) -> Form {
    // Settings and the node editor on the left, the tables on the right; both handles drag,
    // and the sizes they rest at are kept in the settings.
    Form {
        items: vec![Item::Split(Split {
            id: COLUMNS.into(),
            items: vec![
                Item::Stack {
                    stretch: false,
                    items: vec![options_group(settings, status), node_form()],
                },
                Item::Split(Split {
                    id: ROWS.into(),
                    items: vec![
                        nodes_group(node_rows(nodes)),
                        lights_group(light_rows(settings, lights)),
                    ],
                    sizes: pane_sizes(&settings.tab_rows, MIN_ROWS),
                    min_sizes: MIN_ROWS.to_vec(),
                    vertical: true,
                    stretch: true,
                }),
            ],
            sizes: pane_sizes(&settings.tab_columns, MIN_COLUMNS),
            min_sizes: MIN_COLUMNS.to_vec(),
            vertical: false,
            stretch: true,
        })],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::light::LightState;
    use crate::node::{Credentials, Source};
    use esphome_client::types::ColorMode;

    fn target(key: &str, enabled: bool) -> Target {
        Target {
            key: key.into(),
            label: format!("{key} label"),
            address: "10.0.0.1:6053".into(),
            credentials: Credentials::default(),
            source: Source::Discovered,
            needs_key: true,
            enabled,
        }
    }

    fn light(id: &str, name: &str) -> LightInfo {
        LightInfo {
            id: id.into(),
            entity_key: 1,
            name: name.into(),
            node: "Node".into(),
            mode: ColorMode::Rgb,
            has_effects: false,
            available: true,
            state: LightState::default(),
        }
    }

    #[test]
    fn options_are_applied_and_clamped() {
        let event: Event = serde_json::from_str(
            r#"{"id":"save","event":"clicked","values":{"interval":1,"discovery":false,
                "sync":false,"black_off":false}}"#,
        )
        .unwrap();
        let mut s = Settings::default();
        apply_options(&mut s, &event);
        assert_eq!(s.min_interval_ms, MIN_INTERVAL_FLOOR_MS);
        assert!(!s.discovery && !s.sync_from_node && !s.black_turns_off);
    }

    #[test]
    fn node_rows_show_state() {
        let t = target("desk", false);
        let rows = node_rows([
            NodeRow {
                target: &t,
                name: "",
                status: NodeStatus::Idle,
                status_text: "",
            },
            NodeRow {
                target: &t,
                name: "Desk Node",
                status: NodeStatus::Connected,
                status_text: "Connected",
            },
        ]);
        assert_eq!(rows[0].key, "desk");
        assert_eq!(rows[0].checked, Some(false));
        assert_eq!(
            rows[0].cells,
            ["desk label", "10.0.0.1:6053", "mDNS", "key needed", "Idle"]
        );
        assert_eq!(rows[1].cells[0], "Desk Node", "reported name wins");
        assert_eq!(rows[1].cells[4], "Connected");
    }

    #[test]
    fn light_rows_are_sorted_and_marked() {
        let a = light("n/a", "beta");
        let mut b = light("n/b", "Alpha");
        b.available = false;
        let mut c = light("m/c", "gamma");
        c.state.on = true;
        let mut s = Settings::default();
        s.set_shown("n/a", false);
        let rows = light_rows(&s, [&a, &b, &c]);
        let keys: Vec<_> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["n/b", "n/a", "m/c"]);
        assert_eq!(rows[0].cells[3], "unavailable");
        assert_eq!(rows[1].checked, Some(false));
        assert_eq!(rows[1].cells[3], "off");
        assert_eq!(rows[2].cells, ["gamma", "Node", "RGB", "on"]);
    }

    #[test]
    fn panes_split_and_keep_saved_sizes_above_the_minimum() {
        let value = |s: &Settings| serde_json::to_value(build(s, "", [], [])).unwrap();
        let fresh = value(&Settings::default());
        let columns = &fresh["items"][0];
        assert_eq!(columns["kind"], "split");
        assert_eq!(columns["id"], COLUMNS);
        assert_eq!(columns["vertical"], false);
        assert_eq!(
            columns["sizes"],
            serde_json::json!([]),
            "Qt sizes a fresh tab"
        );
        let rows = &columns["items"][1];
        assert_eq!(rows["kind"], "split");
        assert_eq!(rows["id"], ROWS);
        assert_eq!(rows["vertical"], true);
        assert_eq!(rows["items"][0]["title"], "Nodes");
        assert_eq!(rows["items"][1]["title"], "Lights");

        let saved = Settings {
            tab_columns: vec![10, 900],
            tab_rows: vec![300, 0],
            ..Settings::default()
        };
        let restored = value(&saved);
        assert_eq!(restored["items"][0]["sizes"], serde_json::json!([260, 900]));
        assert_eq!(
            restored["items"][0]["items"][1]["sizes"],
            serde_json::json!([]),
            "an unset pane drops the saved rows"
        );
    }

    #[test]
    fn secrets_use_password_fields_and_start_empty() {
        let s = Settings::default();
        let form = build(&s, "", [], []);
        let json = serde_json::to_string(&form).unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        // Column split > left stack > node form
        let node_form = &value["items"][0]["items"][0]["items"][1]["items"];
        for id in [NODE_KEY, NODE_PASSWORD] {
            let item = node_form
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["id"] == id)
                .unwrap();
            assert_eq!(item["kind"], "password");
            assert_eq!(item["value"], "");
        }
        assert_eq!(
            serde_json::to_value(clear(NODE_KEY)).unwrap(),
            serde_json::json!({"id": NODE_KEY, "value": ""})
        );
    }
}
