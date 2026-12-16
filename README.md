# wbt — Wi-Fi & Bluetooth TUI

`wbt` is a Linux terminal user interface for managing **NetworkManager Wi-Fi** and **BlueZ Bluetooth** through their native D-Bus APIs. It is a single Rust binary with vi-style keys, mouse support, configurable keybindings, themes, and a narrow sudo fallback for operations denied by D-Bus/polkit.

```
┌ wbt ──────────────────────────────────────────────────────────────────────┐
│ ● Wi-Fi on  │  ● Bluetooth on  │  Internet: online                         │
│  1 Wi-Fi   2 Bluetooth                                                    │
│ ┌ Wi-Fi · 12 ─────────────────────────┐  ┌ Details ────────────────────┐  │
│ │ ▂▄▆█ ●L HomeNet           connected │  │ HomeNet                      │  │
│ │ ▂▄▆  L  CafeGuest              55%  │  │ Status      Connected        │  │
│ └─────────────────────────────────────┘  └─────────────────────────────┘  │
│ [Enter] connect  [d] disconnect  [f] forget  [r] scan  [?] help  [q] quit │
└───────────────────────────────────────────────────────────────────────────┘
```

## Features

### Wi-Fi (NetworkManager)
- Scan and list nearby networks with signal strength, security, band, channel, and BSSID
- Connect to **open**, **WPA2-PSK**, and **WPA3-SAE** networks
- Reconnect saved profiles, including profiles that are currently out of range (shown in the list)
- Disconnect and forget saved profiles (with confirmation)
- Toggle the Wi-Fi radio
- Start and stop a WPA2-PSK hotspot (custom SSID, password, 2.4 GHz `bg` or 5 GHz `a` band)
- Connection details: IPv4 address, gateway, interface, device state, internet connectivity

### Bluetooth (BlueZ)
- Scan/discover nearby devices (discovery stops automatically after `general.scan_timeout_secs`)
- Pair new devices with BlueZ `Agent1` prompts handled inside the TUI (confirm passkey, PIN/passkey entry, display passkey, service authorization)
- Connect, disconnect, trust/untrust, and remove/unpair devices (with confirmation)
- Device details, battery level, RSSI, UUID services, and adapter information
- Toggle the Bluetooth adapter radio

### Audio profiles (optional)
- When `pactl` (PipeWire/PulseAudio) is available, list and switch Bluetooth card profiles (A2DP, HFP/HSP, etc.)

### Interface
- Tabs (`1` Wi-Fi, `2` Bluetooth), vim navigation (`j/k`, `g/G`, `Ctrl+u/d`), arrow/Page keys
- Mouse: click tabs, click a row to select, click the selected row again to activate, wheel to scroll
- Live filter per tab (`/` to filter, Enter to apply, Esc to clear)
- Details pane toggle (`i`)
- Theme presets: `default`, `high-contrast`, `no-color` (also respects `NO_COLOR` and `--no-color`)
- TOML configuration with remappable keys
- `wbt doctor` diagnostics
- `--debug` writes high-level diagnostics to `~/.local/state/wbt/wbt.log` (never logs secrets)

## Requirements
- Linux with system D-Bus
- NetworkManager and/or BlueZ (the TUI still opens and explains what is unavailable)
- Optional: `pactl` for Bluetooth audio profile switching
- Optional: `sudo` and `~/.env` containing `SUDO_PASS=...` (mode `0600`) only if D-Bus/polkit denies an operation

## Installation

### Release archive (recommended)
Download the archive for your architecture from the GitHub Releases page, extract it, and put `wbt` in your `PATH`:

```bash
tar -xzf wbt-0.1.0-x86_64-unknown-linux-gnu.tar.gz
sudo install -m 0755 wbt-0.1.0-x86_64-unknown-linux-gnu/wbt /usr/local/bin/wbt
```

Assets are published for:
- `x86_64-unknown-linux-gnu`
- `x86_64-unknown-linux-musl` (static, works on glibc and musl distros)
- `aarch64-unknown-linux-gnu`

Each release also includes `SHA256SUMS`:

```bash
sha256sum -c SHA256SUMS
```

### Build from source
Requires Rust (stable, MSRV 1.80):

```bash
cargo build --release
sudo install -m 0755 target/release/wbt /usr/local/bin/wbt
```

## Usage

```text
wbt [OPTIONS] [COMMAND]

Options:
      --debug          Write diagnostic messages to the state log file
      --no-color       Disable colors (same as theme = "no-color")
      --config <PATH>  Path to config.toml (default: ~/.config/wbt/config.toml)
  -h, --help           Print help
  -V, --version        Print version

Commands:
  doctor               Check configuration, services, and optional sudo-helper setup
```

Run diagnostics (read-only):

```bash
wbt doctor
```

## Key bindings

Defaults (all remappable in `[keys]`):

| Action | Default key |
| --- | --- |
| Quit | `q`, `Ctrl+c` |
| Help | `?` |
| Next tab / Wi-Fi tab / Bluetooth tab | `Tab` / `1` / `2` |
| Move up / down | `k`, `↑` / `j`, `↓` |
| Page up / down | `Ctrl+u`, `←` / `Ctrl+d`, `→` |
| Top / bottom | `g`, `Home` / `G`, `End` |
| Filter | `/` |
| Connect / pair / connect selected | `Enter` |
| Disconnect | `d` |
| Forget saved Wi-Fi / remove Bluetooth device | `f` |
| Pair Bluetooth device | `p` |
| Trust/untrust Bluetooth device | `t` |
| Toggle radio (current tab) | `Space` |
| Hotspot (Wi-Fi tab) | `h` |
| Audio profile menu (Bluetooth tab) | `a` |
| Toggle details pane | `i` |

Inside modals: `Enter` confirm/apply, `Esc` cancel/close, `y`/`n` for confirmations, `Tab`/`Shift+Tab` or arrows to move between hotspot fields, `←`/`→` to change band. Password and hotspot password fields are masked.

## Configuration

Config path: `$XDG_CONFIG_HOME/wbt/config.toml` or `~/.config/wbt/config.toml`. Use `--config PATH` to override. All fields are optional; defaults are shown below.

```toml
[general]
# How long Bluetooth discovery runs after a scan (3–60 seconds).
scan_timeout_secs = 10
# Background snapshot refresh interval (500–60000 milliseconds).
refresh_interval_ms = 2000
# Enable mouse clicks and scrolling.
mouse = true

[theme]
# "default", "high-contrast", or "no-color"
name = "default"

[privileges]
# Try the narrow sudo helper only when D-Bus/polkit denies an operation.
sudo_fallback = true

[keys]
quit = "q"
quit_alt = "ctrl+c"
help = "?"
tab_next = "tab"
tab_wifi = "1"
tab_bluetooth = "2"
rescan = "r"
filter = "/"
up = "k"
down = "j"
page_up = "ctrl+u"
page_down = "ctrl+d"
top = "g"
bottom = "G"
primary = "enter"
disconnect = "d"
forget = "f"
pair = "p"
trust = "t"
toggle_radio = "space"
hotspot = "h"
audio = "a"
toggle_details = "i"
```

Key names: single characters (case-sensitive; `?` and `G` work as-is) or `space`, `enter`, `esc`, `tab`, `backtab`, `backspace`, `delete`, `home`, `end`, `pageup`, `pagedown`, `up`, `down`, `left`, `right`, `f1`–`f12`, with optional `ctrl+`, `alt+`, or `shift+` prefixes (for example `shift+tab`). Conflicting bindings and invalid values are rejected at startup.

## Privileges and the sudo helper

`wbt` first performs all operations over D-Bus, which lets polkit prompt/authorize normally. It never starts as root and never makes live changes without a direct user action in the TUI.

If a mutating operation fails with a D-Bus authorization error and `privileges.sudo_fallback = true`, `wbt` runs a **single narrow hidden helper** (`wbt __helper`) through `sudo`:

1. `sudo -S -p '' -v` authenticates using the password from `SUDO_PASS` in `~/.env`, written to stdin only.
2. `sudo -n -- <path-to-wbt> __helper` runs only the requested operation. The JSON request (including any Wi-Fi/hotspot secret, when required) is sent over stdin.
3. Secrets are never passed on the command line, in environment variables, or in logs. The JSON request is redacted in debug output and zeroized on drop.
4. `~/.env` must be a regular file owned by you with no group/other permissions (`chmod 600 ~/.env`); otherwise the fallback refuses to read it. `wbt doctor` reports file permissions and whether `SUDO_PASS` is present without printing the value.

BlueZ pairing prompts are handled directly through the D-Bus `org.bluez.Agent1` interface in the user session; pairing is never routed through the root helper.

The helper supports only one operation per invocation: Wi-Fi radio, connect (with optional secret), disconnect, forget, start/stop hotspot, Bluetooth radio, connect, disconnect, trust/untrust, and remove.

## Notes and limitations

- **Deferred features**: OBEX file transfer, WPA2/WPA3-Enterprise connect support, and full 802.1X forms are not implemented. Enterprise networks are visible in the list but connecting explains to use `nmcli`/`nm-applet`.
- Bluetooth pairing uses the `KeyboardDisplay` agent capability and shows prompts in a modal. Audio profile switching requires `pactl`; if it is missing, the rest of the app works normally.
- Snapshots are refreshed by polling D-Bus every `refresh_interval_ms` rather than subscribing to signals.
- The UI is English-only and Linux-only.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
```

Tests use an in-memory mock backend and Ratatui's `TestBackend`; they do not require NetworkManager, BlueZ, or root privileges. `src/backend/audio.rs` tests parse a fixture of `pactl -f json list cards` output.

CI runs formatting, clippy, tests, and a build on pushes and pull requests. Pushing a tag matching `v*` builds release `.tar.gz` archives for the three targets above, generates `SHA256SUMS`, and publishes a GitHub Release.

## License

MIT — see [LICENSE](LICENSE).
