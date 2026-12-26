//! Translates an OpenRGB colour into a `LightCommandRequest`:
//!
//! - hue: `red`/`green`/`blue` with the brightest channel at full scale (ESPHome normalizes the
//!   same way), so hue and brightness stay separate,
//! - brightness: the brightest channel,
//! - white channels of RGBW/RGBWW lights are switched off, so the colour is what OpenRGB shows,
//! - a running effect is stopped (OpenRGB is in control now); effects chosen as an OpenRGB mode
//!   are started by name,
//! - transition length 0, so lights follow OpenRGB effects instead of fading behind them,
//! - black turns the light off (or, optionally, to its dimmest "on" state).

use crate::light::LightInfo;
use esphome_client::types::{ColorMode, LightCommandRequest};
use openrgb_plugin::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MappingOptions {
    /// false: black becomes the dimmest "on" state instead of off
    pub black_turns_off: bool,
}

impl Default for MappingOptions {
    fn default() -> Self {
        Self {
            black_turns_off: true,
        }
    }
}

fn unit(value: u8) -> f32 {
    f32::from(value) / 255.0
}

fn base(light: &LightInfo) -> LightCommandRequest {
    let stop_effect = !light.effects.is_empty() && !light.state.effect.is_empty();
    LightCommandRequest {
        key: light.entity_key,
        has_transition_length: true,
        transition_length: 0,
        has_effect: stop_effect,
        effect: if stop_effect {
            "None".into()
        } else {
            String::new()
        },
        ..LightCommandRequest::default()
    }
}

/// Starts one of the light's own effects (and switches the light on).
pub fn effect_command(light: &LightInfo, effect: &str) -> LightCommandRequest {
    LightCommandRequest {
        key: light.entity_key,
        has_state: true,
        state: true,
        has_effect: true,
        effect: effect.to_owned(),
        ..LightCommandRequest::default()
    }
}

pub fn command(light: &LightInfo, color: Color, options: MappingOptions) -> LightCommandRequest {
    let peak = color.max_channel();
    let mut cmd = base(light);
    cmd.has_state = true;
    if peak == 0 {
        if options.black_turns_off {
            cmd.state = false;
        } else {
            cmd.state = true;
            cmd.has_brightness = true;
            cmd.brightness = unit(1);
        }
        return cmd;
    }
    let scale = |v: u8| f32::from(v) / f32::from(peak);
    cmd.state = true;
    cmd.has_brightness = true;
    cmd.brightness = unit(peak);
    cmd.has_color_mode = true;
    cmd.color_mode = i32::from(light.mode);
    cmd.has_color_brightness = true;
    cmd.color_brightness = 1.0;
    cmd.has_rgb = true;
    cmd.red = scale(color.r);
    cmd.green = scale(color.g);
    cmd.blue = scale(color.b);
    match light.mode {
        ColorMode::RgbWhite | ColorMode::RgbColorTemperature => {
            cmd.has_white = true;
            cmd.white = 0.0;
        }
        ColorMode::RgbColdWarmWhite => {
            cmd.has_cold_white = true;
            cmd.cold_white = 0.0;
            cmd.has_warm_white = true;
            cmd.warm_white = 0.0;
        }
        _ => {}
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::light::LightState;

    fn light(mode: ColorMode) -> LightInfo {
        LightInfo {
            id: "n/l".into(),
            entity_key: 7,
            name: "L".into(),
            node: "N".into(),
            mode,
            effects: Vec::new(),
            available: true,
            state: LightState::default(),
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn colour_splits_hue_and_brightness() {
        let cmd = command(
            &light(ColorMode::Rgb),
            Color::new(102, 51, 0),
            MappingOptions::default(),
        );
        assert_eq!(cmd.key, 7);
        assert!(cmd.has_state && cmd.state);
        assert!(cmd.has_brightness && close(cmd.brightness, 0.4));
        assert!(
            cmd.has_rgb && close(cmd.red, 1.0) && close(cmd.green, 0.5) && close(cmd.blue, 0.0)
        );
        assert!(cmd.has_color_mode && cmd.color_mode == i32::from(ColorMode::Rgb));
        assert!(cmd.has_color_brightness && close(cmd.color_brightness, 1.0));
        assert!(cmd.has_transition_length && cmd.transition_length == 0);
        assert!(!cmd.has_white && !cmd.has_effect);
    }

    #[test]
    fn black_turns_off_or_dims() {
        let off = command(
            &light(ColorMode::Rgb),
            Color::BLACK,
            MappingOptions::default(),
        );
        assert!(off.has_state && !off.state);
        assert!(!off.has_rgb && !off.has_brightness);
        assert!(off.has_transition_length);

        let dim = command(
            &light(ColorMode::Rgb),
            Color::BLACK,
            MappingOptions {
                black_turns_off: false,
            },
        );
        assert!(dim.state && dim.has_brightness);
        assert!(dim.brightness > 0.0 && dim.brightness < 0.01);
        assert!(!dim.has_rgb, "keeps the hue");
    }

    #[test]
    fn white_channels_are_cleared() {
        let rgbw = command(
            &light(ColorMode::RgbWhite),
            Color::new(255, 255, 255),
            MappingOptions::default(),
        );
        assert!(rgbw.has_white && close(rgbw.white, 0.0));
        assert_eq!(rgbw.color_mode, i32::from(ColorMode::RgbWhite));

        let rgbww = command(
            &light(ColorMode::RgbColdWarmWhite),
            Color::new(1, 2, 3),
            MappingOptions::default(),
        );
        assert!(rgbww.has_cold_white && rgbww.has_warm_white);
        assert!(!rgbww.has_white);
    }

    #[test]
    fn effect_is_started_without_touching_the_colour() {
        let cmd = effect_command(&light(ColorMode::Rgb), "Rainbow");
        assert_eq!((cmd.key, cmd.effect.as_str()), (7, "Rainbow"));
        assert!(cmd.has_state && cmd.state && cmd.has_effect);
        assert!(!cmd.has_rgb && !cmd.has_brightness && !cmd.has_transition_length);
    }

    #[test]
    fn running_effect_is_stopped() {
        let mut l = light(ColorMode::Rgb);
        l.effects = vec!["Rainbow".into()];
        let idle = command(&l, Color::new(9, 9, 9), MappingOptions::default());
        assert!(!idle.has_effect, "no effect running");

        l.state.effect = "Rainbow".into();
        let cmd = command(&l, Color::new(9, 9, 9), MappingOptions::default());
        assert!(cmd.has_effect);
        assert_eq!(cmd.effect, "None");
        let off = command(&l, Color::BLACK, MappingOptions::default());
        assert!(off.has_effect, "also when switching off");
    }
}
