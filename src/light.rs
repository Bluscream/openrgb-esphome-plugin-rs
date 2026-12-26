//! An ESPHome light entity as far as this plugin cares: only lights with an RGB colour mode
//! become OpenRGB devices.

use esphome_client::types::{
    ColorMode, DeviceInfoResponse, LightStateResponse, ListEntitiesLightResponse,
};
use openrgb_plugin::Color;

/// RGB-capable colour modes, in order of preference for sending colours.
const RGB_MODES: [ColorMode; 4] = [
    ColorMode::Rgb,
    ColorMode::RgbWhite,
    ColorMode::RgbColorTemperature,
    ColorMode::RgbColdWarmWhite,
];

/// Who a node says it is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NodeIdentity {
    /// Node name from the YAML (`esphome: name:`), stable across address changes.
    pub name: String,
    /// `friendly_name`, falls back to `name`.
    pub friendly_name: String,
    pub esphome_version: String,
    pub model: String,
}

impl NodeIdentity {
    pub fn from_response(info: &DeviceInfoResponse) -> Self {
        let name = info.name.trim().to_owned();
        let friendly = info.friendly_name.trim();
        Self {
            friendly_name: if friendly.is_empty() {
                name.clone()
            } else {
                friendly.to_owned()
            },
            name,
            esphome_version: info.esphome_version.clone(),
            model: info.model.clone(),
        }
    }
}

/// What the node last reported for a light.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LightState {
    pub on: bool,
    /// Colour scaled by brightness, black when off.
    pub color: Color,
    /// Running effect, empty for none.
    pub effect: String,
}

/// Rounds and clamps a 0..1 value to a colour channel.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 0..=255 and rounded first"
)]
fn channel(value: f32) -> u8 {
    (value * 255.0).clamp(0.0, 255.0).round() as u8
}

impl LightState {
    pub fn from_response(state: &LightStateResponse) -> Self {
        let effect = match state.effect.as_str() {
            "None" => String::new(),
            other => other.to_owned(),
        };
        let level = state.brightness * state.color_brightness;
        Self {
            on: state.state,
            color: if state.state {
                Color::new(
                    channel(state.red * level),
                    channel(state.green * level),
                    channel(state.blue * level),
                )
            } else {
                Color::BLACK
            },
            effect,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightInfo {
    /// `<node name>/<object id>`: stable id used for the hide list and the device serial.
    pub id: String,
    /// Entity key on the node (changes when the node's configuration changes).
    pub entity_key: u32,
    /// Display name: node friendly name plus light name.
    pub name: String,
    /// Node friendly name.
    pub node: String,
    /// Colour mode used for commands.
    pub mode: ColorMode,
    /// Names of the effects the node can run on this light, without "None".
    pub effects: Vec<String>,
    /// Connected and listed.
    pub available: bool,
    pub state: LightState,
}

/// The entity's object id. Recent ESPHome versions no longer send one, so it is derived from
/// the name the way ESPHome used to (lowercase, non-alphanumerics as `_`).
pub fn object_id(entity: &ListEntitiesLightResponse) -> String {
    let source = if entity.object_id.is_empty() {
        entity.name.as_str()
    } else {
        entity.object_id.as_str()
    };
    let id: String = source
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if id.is_empty() {
        format!("{:08x}", entity.key)
    } else {
        id
    }
}

fn effect_names(listed: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in listed {
        if !name.is_empty() && name != "None" && !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
}

fn display_name(node: &str, light: &str) -> String {
    let light = light.trim();
    if light.is_empty() || light == node {
        node.to_owned()
    } else if light.starts_with(node) {
        light.to_owned()
    } else {
        format!("{node} {light}")
    }
}

impl LightInfo {
    /// `None` for lights without an RGB colour mode.
    pub fn from_entity(node: &NodeIdentity, entity: &ListEntitiesLightResponse) -> Option<Self> {
        let modes: Vec<ColorMode> = entity
            .supported_color_modes
            .iter()
            .filter_map(|m| ColorMode::try_from(*m).ok())
            .collect();
        let mode = RGB_MODES.into_iter().find(|m| modes.contains(m))?;
        Some(Self {
            id: format!("{}/{}", node.name, object_id(entity)),
            entity_key: entity.key,
            name: display_name(&node.friendly_name, &entity.name),
            node: node.friendly_name.clone(),
            mode,
            effects: effect_names(&entity.effects),
            available: true,
            state: LightState::default(),
        })
    }

    pub fn mode_name(&self) -> &'static str {
        match self.mode {
            ColorMode::RgbWhite => "RGBW",
            ColorMode::RgbColorTemperature => "RGB + colour temperature",
            ColorMode::RgbColdWarmWhite => "RGBWW",
            _ => "RGB",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> NodeIdentity {
        NodeIdentity::from_response(&DeviceInfoResponse {
            name: "esphome-desk".into(),
            friendly_name: "Desk".into(),
            ..DeviceInfoResponse::default()
        })
    }

    fn entity(modes: &[ColorMode]) -> ListEntitiesLightResponse {
        ListEntitiesLightResponse {
            object_id: "rgb_strip".into(),
            key: 0xABCD,
            name: "RGB Strip".into(),
            supported_color_modes: modes.iter().map(|m| i32::from(*m)).collect(),
            ..ListEntitiesLightResponse::default()
        }
    }

    #[test]
    fn identity_falls_back_to_name() {
        let id = NodeIdentity::from_response(&DeviceInfoResponse {
            name: "n".into(),
            ..DeviceInfoResponse::default()
        });
        assert_eq!(id.friendly_name, "n");
    }

    #[test]
    fn rgb_light_is_mapped() {
        let l = LightInfo::from_entity(&node(), &entity(&[ColorMode::Rgb])).unwrap();
        assert_eq!(l.id, "esphome-desk/rgb_strip");
        assert_eq!(l.entity_key, 0xABCD);
        assert_eq!(l.name, "Desk RGB Strip");
        assert_eq!(l.node, "Desk");
        assert_eq!(l.mode, ColorMode::Rgb);
        assert_eq!(l.mode_name(), "RGB");
        assert_eq!(l.effects, Vec::<String>::new());
    }

    #[test]
    fn prefers_plain_rgb_over_white_modes() {
        let l = LightInfo::from_entity(
            &node(),
            &entity(&[ColorMode::RgbColdWarmWhite, ColorMode::Rgb]),
        )
        .unwrap();
        assert_eq!(l.mode, ColorMode::Rgb);
        let w = LightInfo::from_entity(&node(), &entity(&[ColorMode::RgbWhite])).unwrap();
        assert_eq!(w.mode_name(), "RGBW");
    }

    #[test]
    fn non_rgb_lights_are_skipped() {
        for modes in [
            vec![ColorMode::OnOff],
            vec![ColorMode::Brightness],
            vec![ColorMode::ColorTemperature, ColorMode::ColdWarmWhite],
            vec![],
        ] {
            assert!(LightInfo::from_entity(&node(), &entity(&modes)).is_none());
        }
        let mut unknown = entity(&[]);
        unknown.supported_color_modes = vec![999];
        assert!(LightInfo::from_entity(&node(), &unknown).is_none());
    }

    #[test]
    fn effects_are_listed_without_none() {
        let mut e = entity(&[ColorMode::Rgb]);
        e.effects = ["None", "Rainbow", "", "Pulse", "Rainbow"]
            .map(String::from)
            .to_vec();
        let l = LightInfo::from_entity(&node(), &e).unwrap();
        assert_eq!(l.effects, ["Rainbow", "Pulse"]);
    }

    #[test]
    fn object_id_fallbacks() {
        let mut e = entity(&[ColorMode::Rgb]);
        e.object_id = String::new();
        e.name = "Desk Strip #2".into();
        assert_eq!(object_id(&e), "desk_strip__2");
        e.name = String::new();
        assert_eq!(object_id(&e), "0000abcd");
    }

    #[test]
    fn display_names() {
        assert_eq!(display_name("Desk", ""), "Desk");
        assert_eq!(display_name("Desk", "Desk"), "Desk");
        assert_eq!(display_name("Desk", "Desk Lamp"), "Desk Lamp");
        assert_eq!(display_name("Desk", "Strip"), "Desk Strip");
    }

    #[test]
    fn state_colour_is_scaled_by_both_brightnesses() {
        let s = LightState::from_response(&LightStateResponse {
            state: true,
            brightness: 0.5,
            color_brightness: 1.0,
            red: 1.0,
            green: 0.5,
            blue: 0.0,
            effect: "None".into(),
            ..LightStateResponse::default()
        });
        assert!(s.on);
        assert_eq!(s.color, Color::new(128, 64, 0));
        assert_eq!(s.effect, "", "\"None\" means no effect");

        let off = LightState::from_response(&LightStateResponse {
            state: false,
            brightness: 1.0,
            color_brightness: 1.0,
            red: 1.0,
            effect: "Rainbow".into(),
            ..LightStateResponse::default()
        });
        assert_eq!(off.color, Color::BLACK);
        assert_eq!(off.effect, "Rainbow");
    }
}
