# OpenRGB ESPHome Plugin (Rust)

Makes every [ESPHome](https://esphome.io/) RGB light an [OpenRGB](https://openrgb.org/) device. Colour them from
OpenRGB, save them in profiles, or drive them with effects, together with your PC hardware.

The plugin talks to each node **directly over the ESPHome native API** (TCP port 6053, protobuf, optional Noise
encryption), the same API Home Assistant uses. There is no Home Assistant in the path, so a colour reaches the light
in one hop. For lights that are not ESPHome, see
[openrgb-hass-plugin-rs](https://github.com/Bluscream/openrgb-hass-plugin-rs), which goes through Home Assistant.

Built on [openrgb-plugin-rs](https://github.com/Bluscream/openrgb-plugin-rs); the native API client is
[esphome-client](https://github.com/daanoz/esphome-client).

![ESPHome tab](docs/tab.png)

## Features

- **Finds nodes over mDNS** (`_esphomelib._tcp`, like Home Assistant's zeroconf discovery) and connects to any you
  add by hand (`192.168.1.50`, `esphome-desk.local:6053`).
- **Encryption and legacy passwords**: each node takes an optional encryption key (`api: encryption: key:` from
  its YAML) or legacy API password. A node that announces encryption is not contacted until you give it a key.
  Wrong or missing credentials stop the retries for that node until you change them; network errors are retried
  with back-off (1 s up to 30 s). A node that goes silent for 60 s is reconnected.
- Every light with an **RGB colour mode** (RGB, RGBW, RGB + colour temperature, RGBWW) becomes a one-LED OpenRGB
  device of type *Light*, named after the node and the light. Other lights (on/off, brightness, white only) are
  skipped. Addressable strips are driven as one LED for now.
- **Colour mapping**: hue as `rgb` at full scale plus `brightness` from the brightest channel, white channels off,
  transition 0 so lights follow OpenRGB effects, a running ESPHome effect is stopped. Black turns the light off
  (optional: dimmest setting instead).
- **Coalesced writes**: OpenRGB effects push colours at 30-60 fps. The plugin keeps only the newest colour per light,
  sends at most one command per light per interval (default 50 ms, 10-5000 ms), skips colours the light already
  shows, and is woken by new colours rather than polling. Nodes are independent.
- **Live state**: changes made on the node (Home Assistant, buttons, automations) show up in OpenRGB (optional).
- **You choose** which nodes to connect to and which lights appear (checkboxes in the tab).

## Install

1. Download `openrgb_esphome_plugin-windows-x64.zip` from the
   [releases](https://github.com/Bluscream/openrgb-esphome-plugin-rs/releases) and put `openrgb_esphome_plugin.dll`
   into `%APPDATA%\OpenRGB\plugins\`.
2. Restart OpenRGB and open the **ESPHome** tab. Nodes on your network appear by themselves. For a node that uses
   encryption, enter its name (as listed) or address under **Add or change a node** with its key and click
   **Save node**.

Needs OpenRGB **1.1** (plugin API 5). The release is built with Qt 6.8.3 and MSVC, like official OpenRGB 1.1 for
Windows. Linux: build from source and copy `libopenrgb_esphome_plugin.so` to `~/.config/OpenRGB/plugins/`.

Do not also expose the same lights through the Home Assistant plugin, or every colour is sent twice.

## Network

The PC running OpenRGB must reach each node on TCP 6053. mDNS only works inside one network segment: if your
ESPHome nodes live on a separate (IoT) network, discovery finds nothing and you add nodes by address, which needs a
route or firewall rule from the PC to that network.

## Settings

Stored in `OpenRGB.json` under `EsphomePlugin`:

```json
"EsphomePlugin": {
    "nodes": [{"address": "192.168.1.50", "encryption_key": "…", "password": "", "enabled": true}],
    "discovery": true,
    "min_interval_ms": 50,
    "sync_from_node": true,
    "black_turns_off": true,
    "excluded": ["esphome-desk/rgb_led_strip"]
}
```

Keys and passwords are stored in plain text in `OpenRGB.json`, as OpenRGB has no secret store. They are never
written to the log or shown in the tab.

## How Home Assistant finds ESPHome nodes, and what this plugin does

Home Assistant's ESPHome integration discovers nodes through zeroconf (`_esphomelib._tcp.local.`, the TXT record
`api_encryption` says a key is needed), DHCP (to follow address changes of known nodes), MQTT
(`esphome/discover/#`) and the ESPHome Device Builder add-on, from whose dashboard it can also fetch encryption
keys. This plugin uses the zeroconf route plus manual addresses; it does not read keys from a dashboard.

## Limits

- One LED per light: segments and addressable effects are driven as a whole.
- **SDK server**: devices created by plugins are not served to OpenRGB SDK clients by openrgb-plugin-rs.
- Recent ESPHome versions no longer send entity object ids; the plugin derives them from the light name, so
  renaming a light in its YAML gives it a new id (hide list and OpenRGB profiles refer to that id).
- Uses ESPHome API 1.16 messages; newer nodes work as long as the light messages stay compatible (unknown messages
  are skipped).

## Build

Needs the MSVC Rust toolchain on Windows (GCC/Clang on Linux) and **Qt 6 matching your OpenRGB**:

```sh
QMAKE=/path/to/Qt/6.8.3/<kit>/bin/qmake cargo build --release
```

Checks: `cargo fmt --check`, `cargo clippy --all-targets` (pedantic, zero warnings), `cargo test`. The tests link
the Qt shim, so put Qt's `bin` directory on `PATH` when running them on Windows.

A live test against a real node is included but ignored by default; it changes one light and restores it:

```sh
ESPHOME_LIVE_ADDRESS=192.168.1.50:6053 ESPHOME_LIVE_KEY_FILE=node.key ESPHOME_LIVE_OBJECT=rgb_led_strip \
  cargo test live_ -- --ignored --nocapture
```

`esphome-client` is pinned to the head of [PR #29](https://github.com/daanoz/esphome-client/pull/29), which fixes a
panic in the 0.2.1 release's Noise frame decoder; see `Cargo.toml`.

## License

GPL-2.0-or-later, like OpenRGB.
