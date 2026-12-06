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

> [!NOTE]
> This project was written largely by AI coding agents (Anthropic's Claude) under the maintainer's direction and review. It is tested (see the test sections), but expect rough edges; issues and reports are welcome.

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

One line, from the latest release (Windows x64 builds only so far; on other systems the script
says so and stops):

```powershell
# PowerShell (Windows PowerShell 5.1 or PowerShell 7)
irm https://raw.githubusercontent.com/Bluscream/openrgb-esphome-plugin-rs/main/tools/install.ps1 | iex
```

```sh
# sh (Git Bash / MSYS2 on Windows; Linux and macOS once builds exist)
curl -fsSL https://raw.githubusercontent.com/Bluscream/openrgb-esphome-plugin-rs/main/tools/install.sh | sh
```

The scripts verify the download against the release's `SHA256SUMS` and copy the DLL into OpenRGB's
plugins folder (`%APPDATA%\OpenRGB\plugins`, elsewhere `$XDG_CONFIG_HOME/OpenRGB/plugins` or
`~/.config/OpenRGB/plugins`). If OpenRGB is running they ask whether to restart it (default no;
it is closed gracefully, then started again with the same arguments). Options:

| PowerShell | sh | Environment | Effect |
|---|---|---|---|
| `-PluginsDir <dir>` | `--plugins-dir <dir>` | `OPENRGB_PLUGINS_DIR` | install into another folder |
| `-Yes` | `--yes` | `OPENRGB_RESTART=yes` | restart a running OpenRGB without asking |
| `-NoRestart` | `--no-restart` | `OPENRGB_RESTART=no` | never restart; only warn |

Options with the one-liners: `& ([scriptblock]::Create((irm <url>))) -Yes` and
`curl -fsSL <url> | sh -s -- --yes`. Without a terminal (CI, no `/dev/tty`) they never ask.

Or by hand:

1. Download **[openrgb_esphome_plugin-windows-x64.zip](https://github.com/Bluscream/openrgb-esphome-plugin-rs/releases/latest/download/openrgb_esphome_plugin-windows-x64.zip)**
   from the [latest release](https://github.com/Bluscream/openrgb-esphome-plugin-rs/releases/latest) and put `openrgb_esphome_plugin.dll`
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

## Screenshots

<details><summary><b>Click to show the screenshots</b></summary>

<table>
<tr><th colspan="2">Plugin tab</th></tr>
<tr><td><img src="docs/screenshots/tab-esphome-connected.png" alt="ESPHome tab connected to a real node with one RGB light" width="400"><br>Connected to a real node with one RGB light (captured by hand; addresses replaced with documentation addresses)</td><td><img src="docs/screenshots/tab-esphome.png" alt="ESPHome tab with one placeholder node (not reachable)" width="400"><br>One placeholder node, not reachable (generated by <code>tools/screenshots.ps1</code>)</td></tr>
<tr><th colspan="2">OpenRGB</th></tr>
<tr><td><img src="docs/screenshots/plugin-list.png" alt="The plugin's entry in Settings > Plugins" width="400"><br>The plugin's entry in Settings > Plugins</td></tr>
</table>

Regenerate with `pwsh tools/screenshots.ps1` after a release build. It runs a separate OpenRGB with a throwaway configuration and placeholder data (`tools/screenshots/`), so nothing personal shows up.

</details>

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

## Logos and trademarks

The plugin icon (`docs/icon.png`, regenerated by `tools/icon/make-icon.ps1`) combines:

- The ESPHome logo (`public/images/logo.svg` from [esphome/esphome.io](https://github.com/esphome/esphome.io), CC BY-NC-SA 4.0), rasterised and scaled. The logo belongs to the ESPHome project (Open Home Foundation) and is used here only to identify the integration; this plugin is not affiliated with or endorsed by it.
- The [Rust logo](https://github.com/rust-lang/rust-artwork/tree/master/logo) (`rust-logo.svg`) by the Rust Foundation, licensed [CC-BY 4.0](https://creativecommons.org/licenses/by/4.0/); changed: recoloured to Rust orange (#CE422B), rotated and scaled (`tools/icon/make-badge.ps1`). Rust and the Rust logo are trademarks of the Rust Foundation; this project is not official or endorsed by the Rust Project.

## License

The source is [0BSD](LICENSE): use it for anything, no attribution needed. The logos in `tools/icon` and `docs/icon.png` keep their own licences (see *Logos and trademarks*).

Built plugins are a different matter: the DLL / .so links OpenRGB's GPL-2.0-or-later plugin interface (vendored in [openrgb-plugin-rs](https://github.com/Bluscream/openrgb-plugin-rs)) and Qt (LGPL-3.0), and is loaded into OpenRGB (GPL-2.0-or-later). Whoever distributes a built plugin should treat the binary as GPL-2.0-or-later and comply with the Qt licence. This is a summary, not legal advice.
