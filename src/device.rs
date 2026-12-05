//! One virtual one-LED OpenRGB device per shown ESPHome RGB light.

use crate::light::LightInfo;
use crate::queue::ColorQueue;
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
    }
}

/// Where colours for the light go. Replaced when the node reconnects.
struct Route {
    queue: Arc<ColorQueue>,
    entity_key: u32,
    available: bool,
}

/// Turns OpenRGB colour changes into queued colours. Called from any OpenRGB thread, so it
/// only touches its own state and the (thread-safe) queue.
struct Handler {
    route: Mutex<Route>,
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
        });
        let device = host.create_device(&spec(info), handler.clone())?;
        device.set_colors(&[info.state.color]);
        Ok(Self {
            device,
            handler,
            name: info.name.clone(),
        })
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

    /// Shows a colour reported by the node. Does not call the handler, so nothing echoes back.
    pub fn show(&self, color: Color) {
        self.device.set_colors(&[color]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::light::LightState;
    use esphome_client::types::ColorMode;

    fn info() -> LightInfo {
        LightInfo {
            id: "esphome-desk/strip".into(),
            entity_key: 5,
            name: "Desk Strip".into(),
            node: "Desk".into(),
            mode: ColorMode::Rgb,
            has_effects: false,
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
        };
        handler.on_colors(&[Color::new(1, 2, 3)]);
        assert_eq!(queue.take_due_at(0, 50), vec![(5, Color::new(1, 2, 3))]);

        handler.lock().available = false;
        handler.on_colors(&[Color::new(9, 9, 9)]);
        handler.on_colors(&[]);
        assert_eq!(queue.take_due_at(10_000, 50), vec![]);
    }
}
