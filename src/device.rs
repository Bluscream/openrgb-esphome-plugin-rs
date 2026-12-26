//! One virtual one-LED OpenRGB device per shown ESPHome RGB light.

use crate::light::{LightInfo, LightState};
use crate::queue::{ColorQueue, Order};
use openrgb_plugin::{Color, Device, DeviceHandler, DeviceSpec, DeviceType, Host, ZoneSpec};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

fn spec(info: &LightInfo) -> DeviceSpec {
    DeviceSpec {
        name: info.name.clone(),
        vendor: "ESPHome".into(),
        description: format!("ESPHome light ({}) on {}", info.mode_name(), info.node),
        version: env!("CARGO_PKG_VERSION").into(),
        serial: format!("esphome:{}", info.id),
        location: format!("ESPHome: {}", info.id),
        device_type: DeviceType::Light,
        zones: vec![ZoneSpec {
            name: "Light".into(),
            led_names: vec![info.name.clone()],
            ..ZoneSpec::single("Light")
        }],
        // The light's own effects, selectable next to "Direct".
        modes: info.effects.clone(),
        active_mode: 0,
    }
}

/// Where colours for the light go. Replaced when the node reconnects.
struct Route {
    queue: Arc<ColorQueue>,
    entity_key: u32,
    available: bool,
}

/// Turns OpenRGB's colour and mode changes into queued orders. Called from any OpenRGB thread, so it
/// only touches its own state and the (thread-safe) queue.
struct Handler {
    route: Mutex<Route>,
    /// The device's modes after "Direct".
    effects: Vec<String>,
}

impl Handler {
    fn lock(&self) -> MutexGuard<'_, Route> {
        self.route.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl DeviceHandler for Handler {
    fn on_colors(&self, colors: &[Color]) {
        let Some(&color) = colors.first() else {
            return;
        };
        let route = self.lock();
        if route.available {
            route.queue.submit(route.entity_key, color);
        }
    }

    fn on_mode(&self, mode: usize, colors: &[Color]) {
        let Some(index) = mode.checked_sub(1) else {
            return self.on_colors(colors); // "Direct": back to OpenRGB's colour
        };
        let Some(effect) = self.effects.get(index) else {
            return;
        };
        let route = self.lock();
        if route.available {
            route
                .queue
                .submit(route.entity_key, Order::Effect(effect.clone()));
        }
    }
}

pub struct LightDevice {
    device: Device,
    handler: Arc<Handler>,
    name: String,
}

impl LightDevice {
    /// Registers the device in OpenRGB, showing the light's current colour.
    ///
    /// # Errors
    /// When OpenRGB rejects the device.
    pub fn create(
        host: &Host,
        queue: Arc<ColorQueue>,
        info: &LightInfo,
    ) -> Result<Self, openrgb_plugin::Error> {
        let handler = Arc::new(Handler {
            route: Mutex::new(Route {
                queue,
                entity_key: info.entity_key,
                available: info.available,
            }),
            effects: info.effects.clone(),
        });
        let device = host.create_device(&spec(info), handler.clone())?;
        device.set_colors(&[info.state.color]);
        Ok(Self {
            device,
            handler,
            name: info.name.clone(),
        })
    }

    /// Whether the device still offers the light's effects; if not, it has to be created anew.
    pub fn offers(&self, info: &LightInfo) -> bool {
        self.handler.effects == info.effects
    }

    /// The node (re)listed the light: new route, maybe a new name.
    pub fn rebind(&mut self, queue: Arc<ColorQueue>, info: &LightInfo) {
        {
            let mut route = self.handler.lock();
            route.queue = queue;
            route.entity_key = info.entity_key;
            route.available = info.available;
        }
        if self.name != info.name {
            self.device.update(&spec(info));
            self.device.set_colors(&[info.state.color]);
            info.name.clone_into(&mut self.name);
        }
    }

    pub fn set_available(&self, available: bool) {
        self.handler.lock().available = available;
    }

    /// Shows what the node reports. The queue already knows it, so nothing echoes back.
    pub fn show(&self, state: &LightState) {
        self.device.set_colors(&[state.color]);
        let mode = if state.effect.is_empty() {
            0
        } else {
            match self.handler.effects.iter().position(|e| *e == state.effect) {
                Some(index) => index + 1,
                None => return,
            }
        };
        let route = self.handler.lock();
        let settled = route.queue.is_settled(route.entity_key);
        drop(route); // selecting a mode calls the handler
        if settled {
            self.device.set_mode(mode);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use esphome_client::types::ColorMode;

    fn info() -> LightInfo {
        LightInfo {
            id: "esphome-desk/strip".into(),
            entity_key: 5,
            name: "Desk Strip".into(),
            node: "Desk".into(),
            mode: ColorMode::Rgb,
            effects: vec!["Rainbow".into(), "Pulse".into()],
            available: true,
            state: LightState::default(),
        }
    }

    #[test]
    fn spec_describes_a_single_led_light() {
        let s = spec(&info());
        assert_eq!(s.led_count(), 1);
        assert_eq!(s.serial, "esphome:esphome-desk/strip");
        assert_eq!(s.device_type, DeviceType::Light);
        assert_eq!(s.description, "ESPHome light (RGB) on Desk");
        assert_eq!(s.modes, ["Rainbow", "Pulse"]);
        assert_eq!(s.zones[0].led_names, vec!["Desk Strip".to_owned()]);
    }

    #[test]
    fn handler_queues_only_while_available() {
        let queue = Arc::new(ColorQueue::default());
        let handler = Handler {
            route: Mutex::new(Route {
                queue: queue.clone(),
                entity_key: 5,
                available: true,
            }),
            effects: info().effects,
        };
        handler.on_colors(&[Color::new(1, 2, 3)]);
        assert_eq!(
            queue.take_due_at(0, 50),
            vec![(5, Color::new(1, 2, 3).into())]
        );

        handler.on_mode(2, &[]);
        assert_eq!(
            queue.take_due_at(100, 50),
            vec![(5, Order::Effect("Pulse".into()))]
        );
        handler.on_mode(9, &[]); // unknown: ignored
        handler.on_mode(0, &[Color::new(1, 2, 3)]);
        assert_eq!(
            queue.take_due_at(200, 50),
            vec![(5, Color::new(1, 2, 3).into())],
            "Direct brings the colour back"
        );

        handler.lock().available = false;
        handler.on_mode(1, &[]);
        handler.on_colors(&[Color::new(9, 9, 9)]);
        handler.on_colors(&[]);
        assert_eq!(queue.take_due_at(10_000, 50), vec![]);
    }
}
