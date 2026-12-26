//! What the plugin knows (nodes, lights, OpenRGB devices) and how network events change it.

use crate::client::{Events, NodeStatus};
use crate::device::LightDevice;
use crate::form::{self, NodeRow};
use crate::light::{LightInfo, LightState, NodeIdentity};
use crate::node::Target;
use crate::queue::ColorQueue;
use crate::settings::Settings;
use openrgb_plugin::ui::Update;
use openrgb_plugin::{Host, LogLevel};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub fn log(host: &Host, level: LogLevel, message: &str) {
    host.log(level, format!("[ESPHome] {message}"));
}

pub struct NodeEntry {
    pub target: Target,
    pub status: NodeStatus,
    pub text: String,
    /// Friendly name the node reported when it was last connected.
    pub name: String,
    /// The address in use, or the one tried last.
    pub address: String,
}

pub struct LightEntry {
    pub info: LightInfo,
    /// Key of the node that provides the light.
    pub node: String,
    pub queue: Arc<ColorQueue>,
}

#[derive(Default)]
pub struct State {
    pub host: Option<Host>,
    pub settings: Settings,
    pub nodes: BTreeMap<String, NodeEntry>,
    pub lights: BTreeMap<String, LightEntry>,
    pub devices: HashMap<String, LightDevice>,
}

impl State {
    pub fn log(&self, level: LogLevel, message: &str) {
        if let Some(host) = &self.host {
            log(host, level, message);
        }
    }

    pub fn node_rows(&self) -> Vec<NodeRow<'_>> {
        self.nodes
            .values()
            .map(|n| NodeRow {
                target: &n.target,
                name: &n.name,
                status: n.status,
                status_text: &n.text,
                address: &n.address,
            })
            .collect()
    }

    fn refresh_nodes(&self) {
        if let Some(host) = &self.host {
            host.update_ui(&Update::rows(
                form::NODES,
                form::node_rows(self.node_rows()),
            ));
        }
    }

    fn refresh_lights(&self) {
        if let Some(host) = &self.host {
            let rows = form::light_rows(&self.settings, self.lights.values().map(|l| &l.info));
            host.update_ui(&Update::rows(form::LIGHTS, rows));
        }
    }

    /// Creates devices for shown lights, updates the others and drops hidden or gone ones.
    pub fn sync_devices(&mut self) {
        let Some(host) = self.host.clone() else {
            return;
        };
        let (lights, settings) = (&self.lights, &self.settings);
        self.devices
            .retain(|id, _| lights.contains_key(id) && settings.is_shown(id));
        for (id, light) in &self.lights {
            if !self.settings.is_shown(id) {
                continue;
            }
            if self.devices.get(id).is_some_and(|d| !d.offers(&light.info)) {
                self.devices.remove(id);
            }
            if let Some(device) = self.devices.get_mut(id) {
                device.rebind(light.queue.clone(), &light.info);
                continue;
            }
            match LightDevice::create(&host, light.queue.clone(), &light.info) {
                Ok(device) => {
                    self.devices.insert(id.clone(), device);
                }
                Err(e) => log(&host, LogLevel::Error, &e.to_string()),
            }
        }
        self.refresh_lights();
    }

    fn set_node_available(&mut self, node: &str, available: bool) -> bool {
        let mut changed = false;
        for light in self.lights.values_mut().filter(|l| l.node == node) {
            changed |= light.info.available != available;
            light.info.available = available;
            if let Some(device) = self.devices.get(&light.info.id) {
                device.set_available(available);
            }
        }
        changed
    }
}

#[derive(Default)]
pub struct Shared {
    state: Mutex<State>,
}

impl Shared {
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Events for Shared {
    fn nodes_changed(&self, targets: &[Target]) {
        let mut state = self.state();
        let mut old = std::mem::take(&mut state.nodes);
        state.nodes = targets
            .iter()
            .map(|t| {
                let first = || t.addresses.first().cloned().unwrap_or_default();
                let entry = match old.remove(&t.key) {
                    Some(previous) => NodeEntry {
                        target: t.clone(),
                        address: if t.addresses.contains(&previous.address) {
                            previous.address
                        } else {
                            first()
                        },
                        ..previous
                    },
                    None => NodeEntry {
                        target: t.clone(),
                        status: NodeStatus::Idle,
                        text: String::new(),
                        name: String::new(),
                        address: first(),
                    },
                };
                (t.key.clone(), entry)
            })
            .collect();
        state.refresh_nodes();
    }

    fn node_status(&self, node: &str, status: NodeStatus, text: &str) {
        let mut state = self.state();
        let level = match status {
            NodeStatus::Failed => LogLevel::Warning,
            NodeStatus::Connecting | NodeStatus::Idle => LogLevel::Debug,
            NodeStatus::Connected | NodeStatus::Disconnected => LogLevel::Info,
        };
        state.log(level, &format!("{node}: {text}"));
        if let Some(entry) = state.nodes.get_mut(node) {
            entry.status = status;
            text.clone_into(&mut entry.text);
        }
        let lights_changed =
            status != NodeStatus::Connected && state.set_node_available(node, false);
        state.refresh_nodes();
        if lights_changed {
            state.refresh_lights();
        }
    }

    fn node_address(&self, node: &str, address: &str) {
        let mut state = self.state();
        if let Some(entry) = state.nodes.get_mut(node)
            && entry.address != address
        {
            address.clone_into(&mut entry.address);
            state.refresh_nodes();
        }
    }

    fn node_info(&self, node: &str, identity: &NodeIdentity) {
        let mut state = self.state();
        state.log(
            LogLevel::Debug,
            &format!(
                "{node} is {} ({}), ESPHome {} on {}",
                identity.name, identity.friendly_name, identity.esphome_version, identity.model
            ),
        );
        if let Some(entry) = state.nodes.get_mut(node) {
            identity.friendly_name.clone_into(&mut entry.name);
            state.refresh_nodes();
        }
    }

    fn lights_loaded(&self, node: &str, queue: &Arc<ColorQueue>, lights: Vec<LightInfo>) {
        let mut state = self.state();
        let ids: BTreeSet<String> = lights.iter().map(|l| l.id.clone()).collect();
        state
            .lights
            .retain(|id, l| l.node != node || ids.contains(id));
        let mut same_as = None;
        for info in lights {
            if let Some(other) = state.lights.get(&info.id)
                && other.node != node
                && state
                    .nodes
                    .get(&other.node)
                    .is_some_and(|n| n.status == NodeStatus::Connected)
            {
                same_as = Some(other.node.clone());
                continue;
            }
            let entry = LightEntry {
                info,
                node: node.to_owned(),
                queue: queue.clone(),
            };
            state.lights.insert(entry.info.id.clone(), entry);
        }
        if let Some(other) = same_as {
            state.log(
                LogLevel::Warning,
                &format!("{node} is the same node as {other}; its lights are used once"),
            );
        }
        state.sync_devices();
    }

    fn light_state(&self, node: &str, entity_key: u32, light_state: &LightState) {
        let mut guard = self.state();
        let State {
            lights,
            devices,
            settings,
            ..
        } = &mut *guard;
        let Some(entry) = lights
            .values_mut()
            .find(|l| l.node == node && l.info.entity_key == entity_key)
        else {
            return;
        };
        let on_changed = entry.info.state.on != light_state.on;
        entry.info.state = light_state.clone();
        if settings.sync_from_node
            && let Some(device) = devices.get(&entry.info.id)
        {
            device.show(light_state);
        }
        if on_changed {
            guard.refresh_lights();
        }
    }

    fn node_removed(&self, node: &str) {
        let mut state = self.state();
        state.lights.retain(|_, l| l.node != node);
        state.sync_devices();
    }

    fn message(&self, level: LogLevel, text: &str) {
        self.state().log(level, text);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use esphome_client::types::ColorMode;
    use openrgb_plugin::{Backend, Color};

    pub struct FakeDevice {
        pub host_id: u64,
        pub rust_id: u64,
        pub spec: String,
        /// What OpenRGB holds for the device (set by the "user").
        pub colors: Vec<u32>,
    }

    /// OpenRGB stand-in: records devices, colours shown and tab updates.
    #[derive(Default)]
    pub struct FakeData {
        pub settings: Mutex<String>,
        pub devices: Mutex<Vec<FakeDevice>>,
        pub shown: Mutex<Vec<(u64, Vec<u32>)>>,
        pub ui: Mutex<Vec<String>>,
        pub logs: Mutex<Vec<String>>,
        /// Modes selected by the plugin.
        pub modes: Mutex<Vec<(u64, usize)>>,
        /// The mode OpenRGB holds (set by the "user"), the same for every device.
        pub held_mode: Mutex<usize>,
    }

    pub struct Fake(pub Arc<FakeData>);

    impl Backend for Fake {
        fn log(&self, _: LogLevel, message: &str) {
            self.0.logs.lock().unwrap().push(message.to_owned());
        }
        fn settings(&self) -> String {
            let s = self.0.settings.lock().unwrap();
            if s.is_empty() { "{}".into() } else { s.clone() }
        }
        fn set_settings(&self, json: &str) {
            json.clone_into(&mut self.0.settings.lock().unwrap());
        }
        fn device_create(&self, spec: &str, rust_id: u64) -> Option<u64> {
            let host_id = rust_id + 100;
            self.0.devices.lock().unwrap().push(FakeDevice {
                host_id,
                rust_id,
                spec: spec.to_owned(),
                colors: vec![0],
            });
            Some(host_id)
        }
        fn device_update(&self, device: u64, spec: &str) {
            for d in self.0.devices.lock().unwrap().iter_mut() {
                if d.host_id == device {
                    spec.clone_into(&mut d.spec);
                }
            }
        }
        fn device_remove(&self, device: u64) {
            self.0
                .devices
                .lock()
                .unwrap()
                .retain(|d| d.host_id != device);
        }
        fn device_colors(&self, device: u64) -> Vec<u32> {
            let devices = self.0.devices.lock().unwrap();
            devices
                .iter()
                .find(|d| d.host_id == device)
                .map(|d| d.colors.clone())
                .unwrap_or_default()
        }
        fn device_set_colors(&self, device: u64, colors: &[u32]) {
            self.0.shown.lock().unwrap().push((device, colors.to_vec()));
        }
        fn device_mode(&self, _: u64) -> usize {
            *self.0.held_mode.lock().unwrap()
        }
        fn device_set_mode(&self, device: u64, mode: usize) {
            self.0.modes.lock().unwrap().push((device, mode));
        }
        fn ui_update(&self, json: &str) {
            self.0.ui.lock().unwrap().push(json.to_owned());
        }
    }

    pub fn fake_host() -> (Host, Arc<FakeData>) {
        let data = Arc::new(FakeData::default());
        (Host::new(Box::new(Fake(data.clone()))), data)
    }

    fn light(id: &str, key: u32) -> LightInfo {
        LightInfo {
            id: id.into(),
            entity_key: key,
            name: id.to_uppercase(),
            node: "N".into(),
            mode: ColorMode::Rgb,
            effects: vec!["Rainbow".into()],
            available: true,
            state: LightState::default(),
        }
    }

    fn shared() -> (Shared, Arc<FakeData>) {
        let (host, data) = fake_host();
        let shared = Shared::default();
        shared.state().host = Some(host);
        (shared, data)
    }

    #[test]
    fn loaded_lights_become_devices_unless_hidden() {
        let (shared, data) = shared();
        shared.state().settings.set_shown("n/hidden", false);
        let queue = Arc::new(ColorQueue::default());
        shared.lights_loaded("n", &queue, vec![light("n/a", 1), light("n/hidden", 2)]);
        assert_eq!(data.devices.lock().unwrap().len(), 1);
        assert_eq!(shared.state().lights.len(), 2, "hidden lights stay listed");

        // Relisted without "n/a": its device goes.
        shared.lights_loaded("n", &queue, vec![light("n/hidden", 2)]);
        assert!(data.devices.lock().unwrap().is_empty());
        assert_eq!(shared.state().lights.len(), 1);
    }

    #[test]
    fn states_are_mirrored_and_drive_availability() {
        let (shared, data) = shared();
        let queue = Arc::new(ColorQueue::default());
        shared.lights_loaded("n", &queue, vec![light("n/a", 1)]);
        data.shown.lock().unwrap().clear();

        let red = LightState {
            on: true,
            color: Color::new(255, 0, 0),
            effect: String::new(),
        };
        shared.light_state("n", 1, &red);
        shared.light_state("other", 1, &red); // unknown node: ignored
        assert_eq!(
            data.shown.lock().unwrap().as_slice(),
            [(101, vec![0x0000_00FF])]
        );
        assert!(shared.state().lights["n/a"].info.state.on);

        shared.state().settings.sync_from_node = false;
        shared.light_state("n", 1, &LightState::default());
        assert_eq!(data.shown.lock().unwrap().len(), 1, "not mirrored");

        shared.node_status("n", NodeStatus::Disconnected, "gone");
        assert!(!shared.state().lights["n/a"].info.available);
        shared.lights_loaded("n", &queue, vec![light("n/a", 1)]);
        assert!(
            shared.state().lights["n/a"].info.available,
            "back after relisting"
        );
    }

    #[test]
    fn running_effect_selects_its_mode() {
        let (shared, data) = shared();
        let queue = Arc::new(ColorQueue::default());
        shared.lights_loaded("n", &queue, vec![light("n/a", 1)]);
        let state = |effect: &str| LightState {
            on: true,
            color: Color::new(1, 2, 3),
            effect: effect.into(),
        };
        for effect in ["Rainbow", "Unknown", ""] {
            shared.light_state("n", 1, &state(effect));
        }
        assert_eq!(*data.modes.lock().unwrap(), [(101, 1), (101, 0)]);

        queue.submit(1, Color::new(9, 9, 9)); // the report predates this
        shared.light_state("n", 1, &state("Rainbow"));
        assert_eq!(data.modes.lock().unwrap().len(), 2);

        // New firmware with other effects: a new device.
        let mut changed = light("n/a", 1);
        changed.effects.push("Pulse".into());
        shared.lights_loaded("n", &queue, vec![changed]);
        let devices = data.devices.lock().unwrap();
        assert_eq!(devices.len(), 1);
        assert!(devices[0].spec.contains("Pulse"));
    }

    #[test]
    fn same_node_via_two_addresses_is_used_once() {
        let (shared, data) = shared();
        let queue = Arc::new(ColorQueue::default());
        let target = |key: &str| Target {
            key: key.into(),
            label: key.into(),
            addresses: vec!["10.0.0.1:6053".into(), "10.0.0.2:6053".into()],
            credentials: crate::node::Credentials::default(),
            source: crate::node::Source::Settings,
            needs_key: false,
            enabled: true,
        };
        shared.nodes_changed(&[target("first"), target("second")]);
        shared.node_info(
            "first",
            &NodeIdentity {
                friendly_name: "Closet".into(),
                ..NodeIdentity::default()
            },
        );
        assert_eq!(shared.state().nodes["first"].address, "10.0.0.1:6053");
        shared.node_address("first", "10.0.0.2:6053");
        shared.nodes_changed(&[target("first"), target("second")]);
        assert_eq!(shared.state().nodes["first"].name, "Closet", "kept");
        assert_eq!(shared.state().nodes["first"].address, "10.0.0.2:6053");
        shared.lights_loaded("first", &queue, vec![light("n/a", 1)]);
        shared.node_status("first", NodeStatus::Connected, "ok");
        shared.lights_loaded("second", &queue, vec![light("n/a", 1)]);
        assert_eq!(shared.state().lights["n/a"].node, "first");
        assert_eq!(data.devices.lock().unwrap().len(), 1);
        assert!(
            data.logs
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.contains("same node")),
            "warned"
        );

        shared.node_removed("first");
        assert!(data.devices.lock().unwrap().is_empty());
        assert_eq!(shared.state().nodes["first"].text, "ok", "status kept");
    }
}
