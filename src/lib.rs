//! OpenRGB plugin that makes every ESPHome RGB light an OpenRGB device, talking to each node
//! directly over the ESPHome native API (no Home Assistant in between).
//!
//! Threads: OpenRGB calls `load`/`ui`/`on_ui_event` on its GUI thread and device handlers from
//! any thread; the network side runs on its own thread and reports through
//! `client::Events`, implemented by `state::Shared`.
//! Lock order: `EsphomePlugin::client` is never taken while `State` is held, and the client is
//! joined without holding `State`.

mod client;
mod device;
mod discovery;
mod form;
mod light;
#[cfg(test)]
mod live_test;
mod mapping;
mod node;
mod profile;
mod queue;
mod session;
mod settings;
mod state;

use client::{Client, Events, Options};
use node::Endpoint;
use openrgb_plugin::ui::{Event, Form, Update};
use openrgb_plugin::{Host, LogLevel, Plugin, PluginInfo, export_plugin};
use settings::{NodeConfig, Settings, check_key};
use state::{Shared, log};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const SETTINGS_KEY: &str = "EsphomePlugin";

struct EsphomePlugin {
    shared: Arc<Shared>,
    options: Arc<Options>,
    client: Mutex<Option<Client>>,
}

impl Default for EsphomePlugin {
    fn default() -> Self {
        let defaults = Settings::default();
        Self {
            shared: Arc::new(Shared::default()),
            options: Arc::new(Options::new(
                defaults.min_interval_ms,
                defaults.black_turns_off,
            )),
            client: Mutex::new(None),
        }
    }
}

impl EsphomePlugin {
    fn client(&self) -> MutexGuard<'_, Option<Client>> {
        self.client.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores, saves and applies `settings`, then (re)connects as they say.
    fn apply_settings(&self, settings: Settings) {
        let settings = settings.normalized();
        self.options
            .set(settings.min_interval_ms, settings.black_turns_off);
        {
            let mut state = self.shared.state();
            state.settings = settings.clone();
            if let Some(host) = &state.host
                && let Err(e) = host.save_settings(&state.settings)
            {
                log(
                    host,
                    LogLevel::Error,
                    &format!("Saving settings failed: {e}"),
                );
            }
            state.sync_devices();
        }
        if let Some(client) = self.client().as_ref() {
            client.configure(settings.nodes, settings.discovery);
        }
    }

    /// Stores where a tab splitter came to rest. Only saves: nothing to reconnect or re-sync.
    fn save_layout(&self, event: &Event) {
        let Some(sizes) = event.resized(&event.id, 2) else {
            return;
        };
        let mut state = self.shared.state();
        if event.id == form::COLUMNS {
            state.settings.tab_columns = sizes;
        } else {
            state.settings.tab_rows = sizes;
        }
        if let Some(host) = &state.host
            && let Err(e) = host.save_settings(&state.settings)
        {
            log(
                host,
                LogLevel::Error,
                &format!("Saving settings failed: {e}"),
            );
        }
    }

    fn settings(&self) -> Settings {
        self.shared.state().settings.clone()
    }

    fn update_ui(&self, update: &Update) {
        if let Some(host) = &self.shared.state().host {
            host.update_ui(update);
        }
    }

    /// "Save node": adds or changes an entry. Empty secret fields keep the stored secret.
    fn save_node(&self, event: &Event) -> String {
        let address = event.text(form::NODE_ADDRESS).unwrap_or_default().trim();
        let Some(endpoint) = Endpoint::parse(address) else {
            return "Enter an address: an IP address, a host name or host:port.".into();
        };
        let key = event.text(form::NODE_KEY).unwrap_or_default().trim();
        if let Err(problem) = check_key(key) {
            return problem.into();
        }
        let password = event.text(form::NODE_PASSWORD).unwrap_or_default();
        let mut settings = self.settings();
        let existing = settings
            .node(&endpoint.name_key())
            .cloned()
            .unwrap_or_default();
        settings.upsert_node(NodeConfig {
            address: address.to_owned(),
            encryption_key: if key.is_empty() {
                existing.encryption_key
            } else {
                key.to_owned()
            },
            password: if password.is_empty() {
                existing.password
            } else {
                password.to_owned()
            },
            enabled: existing.enabled,
        });
        self.apply_settings(settings);
        self.update_ui(&form::clear(form::NODE_KEY));
        self.update_ui(&form::clear(form::NODE_PASSWORD));
        format!("Saved {address}.")
    }

    fn remove_node(&self, event: &Event) -> String {
        let address = event.text(form::NODE_ADDRESS).unwrap_or_default().trim();
        let Some(endpoint) = Endpoint::parse(address) else {
            return "Enter the address of the node to remove.".into();
        };
        let mut settings = self.settings();
        if !settings.remove_node(&endpoint.name_key()) {
            return format!("No saved node has the address {address}.");
        }
        self.apply_settings(settings);
        format!("Removed {address}.")
    }

    /// A click on a node row loads it into "Add or change a node". The secrets stay out of
    /// the form: left empty, saving keeps the stored ones.
    fn edit_node(&self, event: &Event) {
        let Some(key) = event.key.as_deref().filter(|k| !k.is_empty()) else {
            return;
        };
        let address = {
            let state = self.shared.state();
            match state.settings.node(key) {
                Some(saved) => saved.address.clone(),
                // Found over mDNS only: its name is what "Save node" matches it by.
                None => key.to_owned(),
            }
        };
        self.update_ui(&Update::value(
            form::NODE_ADDRESS,
            serde_json::Value::String(address.clone()),
        ));
        self.update_ui(&form::clear(form::NODE_KEY));
        self.update_ui(&form::clear(form::NODE_PASSWORD));
        self.update_ui(&Update::text(
            form::NODE_STATUS,
            format!("Editing {address}. Empty key and password fields keep the stored ones."),
        ));
    }

    fn toggled(&self, event: &Event, apply: impl FnOnce(&mut Settings, &str, bool)) {
        if let (Some(key), Some(checked)) = (event.key.as_deref(), event.checked) {
            let mut settings = self.settings();
            apply(&mut settings, key, checked);
            self.apply_settings(settings);
        }
    }
}

/// Plugin-list icon, generated by `tools/icon/make-icon.ps1`.
const ICON_PNG: &[u8] = include_bytes!("../docs/icon.png");

impl Plugin for EsphomePlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            description: "Drives ESPHome RGB lights directly over the ESPHome native API".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            url: "https://github.com/Bluscream/openrgb-esphome-plugin-rs".into(),
            tab_label: "ESPHome".into(),
            icon_png: ICON_PNG.to_vec(),
            ..PluginInfo::new(SETTINGS_KEY, "ESPHome Rust Plugin")
        }
    }

    fn load(&self, host: Host) {
        let settings = host
            .settings::<Settings>()
            .unwrap_or_else(|e| {
                log(&host, LogLevel::Warning, &format!("Settings reset: {e}"));
                Settings::default()
            })
            .normalized();
        self.options
            .set(settings.min_interval_ms, settings.black_turns_off);
        {
            let mut state = self.shared.state();
            state.host = Some(host.clone());
            state.settings = settings.clone();
        }
        let events: Arc<dyn Events> = self.shared.clone();
        match Client::spawn(events, self.options.clone()) {
            Ok(client) => {
                client.configure(settings.nodes, settings.discovery);
                *self.client() = Some(client);
            }
            Err(e) => log(&host, LogLevel::Error, &format!("Cannot start: {e}")),
        }
    }

    fn unload(&self) {
        // Joined outside the state lock: the client thread may be waiting for it.
        let client = self.client().take();
        drop(client);
        let mut state = self.shared.state();
        state.devices.clear(); // dropping a device removes it from OpenRGB
        state.lights.clear();
        state.nodes.clear();
    }

    fn ui(&self) -> Option<Form> {
        let state = self.shared.state();
        Some(form::build(
            &state.settings,
            "",
            state.node_rows(),
            state.lights.values().map(|l| &l.info),
        ))
    }

    fn on_ui_event(&self, event: Event) {
        match event.id.as_str() {
            form::SAVE => {
                let mut settings = self.settings();
                form::apply_options(&mut settings, &event);
                self.apply_settings(settings);
                self.update_ui(&Update::text(form::STATUS, "Saved."));
            }
            form::NODE_SAVE => {
                let status = self.save_node(&event);
                self.update_ui(&Update::text(form::NODE_STATUS, status));
            }
            form::NODE_REMOVE => {
                let status = self.remove_node(&event);
                self.update_ui(&Update::text(form::NODE_STATUS, status));
            }
            form::NODES if event.event == "clicked" => self.edit_node(&event),
            form::NODES => self.toggled(&event, Settings::set_node_enabled),
            form::LIGHTS => self.toggled(&event, Settings::set_shown),
            form::COLUMNS | form::ROWS if event.event == "resized" => self.save_layout(&event),
            _ => {}
        }
    }

    fn on_profile_load(&self, data: serde_json::Value) {
        let current = self.settings();
        match profile::apply(&current, &data) {
            Ok(settings) => {
                // Stored like a tab change, so a restart keeps what the profile set.
                self.apply_settings(settings.clone());
                self.update_ui(&Update::value(form::INTERVAL, settings.min_interval_ms));
                self.update_ui(&Update::value(form::SYNC, settings.sync_from_node));
                self.update_ui(&Update::value(form::BLACK_OFF, settings.black_turns_off));
                self.update_ui(&Update::text(form::STATUS, "Profile loaded."));
            }
            Err(why) => {
                if let Some(host) = &self.shared.state().host {
                    log(host, LogLevel::Info, &format!("Profile not applied: {why}"));
                }
            }
        }
    }

    fn on_profile_save(&self) -> serde_json::Value {
        profile::save(&self.settings())
    }
}

export_plugin!(EsphomePlugin::default());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::fake_host;
    use serde_json::json;

    const KEY: &str = "AAECAwQFBgcICRAREhMUFRYXGBkgISIjJCUmJygpMDE=";

    fn event(id: &str, values: &serde_json::Value) -> Event {
        serde_json::from_value(json!({"id": id, "event": "clicked", "values": values})).unwrap()
    }

    /// A loaded plugin without nodes or discovery, so nothing touches the network.
    fn loaded() -> (EsphomePlugin, Arc<state::tests::FakeData>) {
        let (host, data) = fake_host();
        *data.settings.lock().unwrap() = json!({"discovery": false}).to_string();
        let plugin = EsphomePlugin::default();
        plugin.load(host);
        (plugin, data)
    }

    fn stored(data: &state::tests::FakeData) -> serde_json::Value {
        serde_json::from_str(&data.settings.lock().unwrap()).unwrap()
    }

    #[test]
    fn saving_a_node_keeps_secrets_out_of_the_tab_and_log() {
        let (plugin, data) = loaded();
        plugin.on_ui_event(event(
            form::NODE_SAVE,
            &json!({"node_address": "192.0.2.1:6053", "node_key": KEY, "node_password": ""}),
        ));
        let s = stored(&data);
        assert_eq!(s["nodes"][0]["address"], "192.0.2.1:6053");
        assert_eq!(s["nodes"][0]["encryption_key"], KEY);

        // Saving again without a key keeps it; the key fields are cleared after saving.
        plugin.on_ui_event(event(
            form::NODE_SAVE,
            &json!({"node_address": "192.0.2.1"}),
        ));
        assert_eq!(stored(&data)["nodes"][0]["encryption_key"], KEY);
        let ui = data.ui.lock().unwrap().join("\n");
        assert!(ui.contains(r#"{"id":"node_key","value":""}"#), "{ui}");
        assert!(!ui.contains(KEY));
        assert!(!data.logs.lock().unwrap().iter().any(|l| l.contains(KEY)));
        plugin.unload();
    }

    #[test]
    fn clicking_a_node_loads_it_into_the_form_without_secrets() {
        let (plugin, data) = loaded();
        plugin.on_ui_event(event(
            form::NODE_SAVE,
            &json!({"node_address": "Desk.local:6053", "node_key": KEY}),
        ));
        data.ui.lock().unwrap().clear();
        let click = |key: &str| {
            serde_json::from_value::<Event>(
                json!({"id": form::NODES, "event": "clicked", "key": key, "values": {}}),
            )
            .unwrap()
        };
        plugin.on_ui_event(click("desk"));
        plugin.on_ui_event(click("esphome-closet")); // found over mDNS only
        let ui = data.ui.lock().unwrap().join("\n");
        assert!(
            ui.contains(r#"{"id":"node_address","value":"Desk.local:6053"}"#),
            "{ui}"
        );
        assert!(
            ui.contains(r#"{"id":"node_address","value":"esphome-closet"}"#),
            "{ui}"
        );
        assert!(ui.contains(r#"{"id":"node_key","value":""}"#), "{ui}");
        assert!(!ui.contains(KEY));
        // A click is not a toggle: the node stays enabled.
        assert_eq!(stored(&data)["nodes"][0]["enabled"], true);
        plugin.unload();
    }

    #[test]
    fn invalid_node_input_is_rejected() {
        let (plugin, data) = loaded();
        plugin.on_ui_event(event(form::NODE_SAVE, &json!({"node_address": "a b"})));
        plugin.on_ui_event(event(
            form::NODE_SAVE,
            &json!({"node_address": "desk", "node_key": "short"}),
        ));
        plugin.on_ui_event(event(form::NODE_REMOVE, &json!({"node_address": "desk"})));
        assert_eq!(plugin.settings().nodes, vec![]);
        let ui = data.ui.lock().unwrap().join("\n");
        assert!(ui.contains("Enter an address"), "{ui}");
        assert!(ui.contains("not valid base64"), "{ui}");
        assert!(ui.contains("No saved node"), "{ui}");
        plugin.unload();
    }

    #[test]
    fn options_toggles_and_removal() {
        let (plugin, data) = loaded();
        plugin.on_ui_event(event(
            form::SAVE,
            &json!({"interval": 120, "discovery": false, "sync": false, "black_off": false}),
        ));
        assert_eq!(plugin.options.interval_ms(), 120);
        assert!(!plugin.options.mapping().black_turns_off);

        plugin.on_ui_event(event(
            form::NODE_SAVE,
            &json!({"node_address": "desk.local"}),
        ));
        let toggle = |id: &str, key: &str| {
            serde_json::from_value::<Event>(
                json!({"id": id, "event": "toggled", "key": key, "checked": false, "values": {}}),
            )
            .unwrap()
        };
        plugin.on_ui_event(toggle(form::NODES, "desk"));
        plugin.on_ui_event(toggle(form::LIGHTS, "desk/strip"));
        let s = stored(&data);
        assert_eq!(s["nodes"][0]["enabled"], false);
        assert_eq!(s["excluded"], json!(["desk/strip"]));
        assert_eq!(s["sync_from_node"], false);

        plugin.on_ui_event(event(form::NODE_REMOVE, &json!({"node_address": "DESK"})));
        assert_eq!(plugin.settings().nodes, vec![]);
        assert!(plugin.ui().is_some());
        plugin.unload();
    }

    #[test]
    fn dragged_splitters_are_saved_and_restored() {
        let (plugin, data) = loaded();
        let resized = |id: &str, value: serde_json::Value| {
            serde_json::from_value::<Event>(
                json!({"id": id, "event": "resized", "value": value, "values": {}}),
            )
            .unwrap()
        };
        plugin.on_ui_event(resized(form::COLUMNS, json!([380, 900])));
        plugin.on_ui_event(resized(form::ROWS, json!([200, 450])));
        plugin.on_ui_event(resized(form::ROWS, json!([200]))); // incomplete: ignored
        let s = stored(&data);
        assert_eq!(s["tab_columns"], json!([380, 900]));
        assert_eq!(s["tab_rows"], json!([200, 450]));

        let ui = serde_json::to_value(plugin.ui().unwrap()).unwrap();
        assert_eq!(ui["items"][0]["sizes"], json!([380, 900]));
        assert_eq!(ui["items"][0]["items"][1]["sizes"], json!([200, 450]));
        plugin.unload();
    }

    #[test]
    fn profile_hooks_restore_and_persist() {
        let (plugin, data) = loaded();
        plugin.on_ui_event(event(
            form::NODE_SAVE,
            &json!({"node_address": "192.0.2.1:6053", "node_key": KEY}),
        ));
        let saved = plugin.on_profile_save();
        assert!(!saved.to_string().contains(KEY));
        assert!(!saved.to_string().contains("192.0.2.1:6053"));

        plugin.on_ui_event(event(
            form::SAVE,
            &json!({"interval": 300, "sync": false, "black_off": false}),
        ));
        plugin.on_profile_about_to_load();
        plugin.on_profile_load(saved);
        let s = stored(&data);
        assert_eq!(s["min_interval_ms"], 50);
        assert_eq!(s["sync_from_node"], true);
        assert_eq!(s["nodes"][0]["encryption_key"], KEY, "secrets kept");
        assert!(
            data.ui
                .lock()
                .unwrap()
                .join("\n")
                .contains("Profile loaded.")
        );

        plugin.on_profile_load(json!({"version": 99}));
        plugin.on_profile_load(serde_json::Value::Null);
        assert_eq!(stored(&data)["min_interval_ms"], 50);
        plugin.unload();
    }
}

#[cfg(test)]
mod icon_tests {
    /// The embedded plugin-list icon is a 525x525 RGBA PNG (the size the official OpenRGB
    /// Effects plugin uses).
    #[test]
    fn icon_is_525_rgba_png() {
        let png = super::ICON_PNG;
        assert_eq!(png.get(..8), Some(&b"\x89PNG\r\n\x1a\n"[..]));
        assert_eq!(png.get(12..16), Some(&b"IHDR"[..]));
        // Width, height (big-endian 525 = 0x020D), bit depth 8, colour type 6 (RGBA).
        assert_eq!(png.get(16..26), Some(&[0, 0, 2, 13, 0, 0, 2, 13, 8, 6][..]));
    }
}
