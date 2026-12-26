//! Live test against a real node, ignored by default. It drives the whole plugin (fake OpenRGB
//! host, real network side) and changes exactly one light, restoring its state afterwards.
//!
//! ```text
//! ESPHOME_LIVE_ADDRESS=host:port          node to use
//! ESPHOME_LIVE_KEY_FILE=path              file holding the node's encryption key (optional)
//! ESPHOME_LIVE_OBJECT=desk_rgb_led_strip  object id of the light to change
//! ESPHOME_LIVE_DIRECT=ip:port             what the test's own state reads connect to
//!                                         (optional; default ESPHOME_LIVE_ADDRESS)
//! ESPHOME_LIVE_DISCOVERY=1               let the plugin browse mDNS, as the tab's default
//!                                         does (a typed name then connects to the announced
//!                                         address; without it, only the OS resolver is used)
//! cargo test live_ -- --ignored --nocapture
//! ```

use crate::EsphomePlugin;
use crate::state::tests::{FakeData, fake_host};
use esphome_client::EspHomeClient;
use esphome_client::types::{
    EspHomeMessage, LightCommandRequest, LightStateResponse, ListEntitiesRequest,
    SubscribeStatesRequest,
};
use openrgb_plugin::{Color, Host, Plugin};
use std::time::{Duration, Instant};

struct Live {
    /// What the plugin is given, as typed into the tab.
    address: String,
    /// What the test's own reads and the restore connect to.
    direct: String,
    key: Option<String>,
    object: String,
}

fn live() -> Option<Live> {
    let address = std::env::var("ESPHOME_LIVE_ADDRESS").ok()?;
    let object = std::env::var("ESPHOME_LIVE_OBJECT").ok()?;
    let key = std::env::var("ESPHOME_LIVE_KEY_FILE")
        .ok()
        .map(|path| std::fs::read_to_string(path).unwrap().trim().to_owned());
    let direct = std::env::var("ESPHOME_LIVE_DIRECT").unwrap_or_else(|_| address.clone());
    Some(Live {
        address,
        direct,
        key,
        object,
    })
}

async fn connect(live: &Live) -> EspHomeClient {
    let mut builder = EspHomeClient::builder().address(&live.direct);
    if let Some(key) = &live.key {
        builder = builder.key(key);
    }
    builder.connect().await.unwrap()
}

/// The light's entity key and current state, read over a separate connection.
async fn read_state(live: &Live) -> (u32, LightStateResponse) {
    let mut client = connect(live).await;
    client
        .try_write(ListEntitiesRequest::default())
        .await
        .unwrap();
    let mut key = None;
    let mut seen = Vec::new();
    loop {
        match client.try_read().await {
            Ok(EspHomeMessage::ListEntitiesLightResponse(l)) => {
                let id = crate::light::object_id(&l);
                if id == live.object {
                    key = Some(l.key);
                }
                seen.push(format!("{id} ({})", l.name));
            }
            Ok(EspHomeMessage::ListEntitiesDoneResponse(_)) => break,
            _ => {}
        }
    }
    let key = key.unwrap_or_else(|| panic!("light not found; the node has {seen:?}"));
    client
        .try_write(SubscribeStatesRequest::default())
        .await
        .unwrap();
    loop {
        if let Ok(EspHomeMessage::LightStateResponse(s)) = client.try_read().await
            && s.key == key
        {
            return (key, s);
        }
    }
}

/// Puts the light back exactly as it was (colour, brightness and effect kept by the node).
async fn restore(live: &Live, key: u32, s: &LightStateResponse) {
    let client = connect(live).await;
    let effect = !s.effect.is_empty() && s.effect != "None";
    client
        .write_stream()
        .try_write(LightCommandRequest {
            key,
            has_state: true,
            state: s.state,
            has_brightness: true,
            brightness: s.brightness,
            has_color_mode: s.color_mode != 0,
            color_mode: s.color_mode,
            has_color_brightness: true,
            color_brightness: s.color_brightness,
            has_rgb: true,
            red: s.red,
            green: s.green,
            blue: s.blue,
            has_transition_length: true,
            transition_length: 0,
            has_effect: effect,
            effect: if effect {
                s.effect.clone()
            } else {
                String::new()
            },
            ..LightCommandRequest::default()
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    client.close().await.unwrap();
}

fn wait_for<T>(what: &str, timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// (host id, rust id) of the device for the test light.
fn find_device(data: &FakeData, object: &str) -> Option<(u64, u64)> {
    let needle = format!("/{object}\"");
    data.devices
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.spec.contains(&needle))
        .map(|d| (d.host_id, d.rust_id))
}

/// Sets what OpenRGB holds for the device, like a user or an effect would.
fn set_held(data: &FakeData, host_id: u64, color: Color) {
    for d in data.devices.lock().unwrap().iter_mut() {
        if d.host_id == host_id {
            d.colors = vec![color.to_openrgb()];
        }
    }
}

fn near(a: u32, b: Color) -> bool {
    let a = Color::from_openrgb(a);
    a.r.abs_diff(b.r) <= 3 && a.g.abs_diff(b.g) <= 3 && a.b.abs_diff(b.b) <= 3
}

/// Changes the device's colour the way OpenRGB does and waits until the node reports it back.
fn paint(host: &Host, data: &FakeData, ids: (u64, u64), color: Color) -> Duration {
    let mark = data.shown.lock().unwrap().len();
    set_held(data, ids.0, color);
    let start = Instant::now();
    host.device_changed(ids.1);
    wait_for(
        "the node to report the colour",
        Duration::from_secs(5),
        || {
            let shown = data.shown.lock().unwrap();
            shown[mark..]
                .iter()
                .any(|(id, c)| *id == ids.0 && c.first().is_some_and(|c| near(*c, color)))
                .then_some(())
        },
    );
    start.elapsed()
}

/// Runs each of the light's effects by choosing its mode the way OpenRGB does, then stops the
/// last one with a colour. The node is asked over a separate connection.
fn run_effects(
    host: &Host,
    data: &FakeData,
    ids: (u64, u64),
    asked: impl Fn() -> LightStateResponse,
) {
    let spec: serde_json::Value = data
        .devices
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.host_id == ids.0)
        .and_then(|d| serde_json::from_str(&d.spec).ok())
        .unwrap();
    let effects: Vec<&str> = spec["modes"]
        .as_array()
        .map(|modes| modes.iter().filter_map(|m| m.as_str()).collect())
        .unwrap_or_default();
    println!("effects: {effects:?}");
    for (index, effect) in effects.iter().enumerate() {
        *data.held_mode.lock().unwrap() = index + 1;
        host.device_mode_changed(ids.1);
        std::thread::sleep(Duration::from_millis(700));
        let state = asked();
        assert!(
            state.state && state.effect == *effect,
            "{effect}: {state:?}"
        );
        println!("effect {effect}: running");
    }
    *data.held_mode.lock().unwrap() = 0;
    set_held(data, ids.0, Color::new(0, 0, 200));
    host.device_mode_changed(ids.1);
    std::thread::sleep(Duration::from_millis(700));
    let state = asked();
    assert!(
        matches!(state.effect.as_str(), "" | "None"),
        "stopped: {state:?}"
    );
    println!("Direct: effect stopped");
}

#[test]
#[ignore = "needs a real ESPHome node, see the module docs"]
fn live_round_trip() {
    let Some(live) = live() else {
        panic!("set ESPHOME_LIVE_ADDRESS and ESPHOME_LIVE_OBJECT");
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (key, before) = rt.block_on(read_state(&live));
    println!(
        "before: on={} brightness={:.3} rgb=({:.3},{:.3},{:.3}) effect={:?}",
        before.state, before.brightness, before.red, before.green, before.blue, before.effect
    );

    let (host, data) = fake_host();
    *data.settings.lock().unwrap() = serde_json::json!({
        "discovery": std::env::var("ESPHOME_LIVE_DISCOVERY").is_ok_and(|v| v == "1"),
        "min_interval_ms": 50,
        "nodes": [{"address": live.address, "encryption_key": live.key.clone().unwrap_or_default()}],
    })
    .to_string();
    let plugin = EsphomePlugin::default();
    let started = Instant::now();
    plugin.load(host.clone());
    let ids = wait_for("the light's device", Duration::from_secs(90), || {
        find_device(&data, &live.object)
    });
    println!("device after {:?}", started.elapsed());

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for color in [
            Color::new(255, 0, 0),
            Color::new(0, 255, 0),
            Color::new(0, 0, 128),
        ] {
            let took = paint(&host, &data, ids, color);
            println!("{color:?}: reported back after {took:?}");
        }
        // An effect-like burst: 100 colours in 1 s; the light must end on the last one.
        for i in 0..100u8 {
            let c = Color::new(i.wrapping_mul(2), 255 - i.wrapping_mul(2), 40);
            set_held(&data, ids.0, c);
            host.device_changed(ids.1);
            std::thread::sleep(Duration::from_millis(10));
        }
        let last = Color::new(198, 57, 40);
        let took = paint(&host, &data, ids, last);
        println!("after burst, last colour reported after {took:?}");
        run_effects(&host, &data, ids, || rt.block_on(read_state(&live)).1);
        paint(&host, &data, ids, Color::BLACK);
        println!("black: light off");
    }));

    plugin.unload();
    rt.block_on(restore(&live, key, &before));
    let (_, after) = rt.block_on(read_state(&live));
    println!(
        "after restore: on={} brightness={:.3} rgb=({:.3},{:.3},{:.3}) effect={:?}",
        after.state, after.brightness, after.red, after.green, after.blue, after.effect
    );
    let logs = data.logs.lock().unwrap().join("\n");
    if let Some(key) = &live.key {
        assert!(!logs.contains(key.as_str()), "key in the log");
    }
    println!("plugin log:\n{logs}");
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    assert_eq!(after.state, before.state, "state restored");
    assert!(
        (after.brightness - before.brightness).abs() < 0.01,
        "brightness restored"
    );
}
