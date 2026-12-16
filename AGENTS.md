# AGENTS.md — durable project context for `wbt`

## What this is
`wbt` (WiFi Bluetooth TUI) is a Rust TUI for managing **NetworkManager Wi-Fi** and **BlueZ Bluetooth** on Linux through native D-Bus (`zbus`), with no shelling out to `nmcli`/`bluetoothctl` for core operations. Optional audio-profile switching shells out to `pactl` when present.

- Repo: `git@github.com:Kungger-git/wbt.git` (branch `main`, version/tag `v0.1.0`, MIT, English UI, Linux-only)
- Stack: Rust (edition 2021, MSRV 1.80), `ratatui 0.29` + `crossterm 0.28`, `tokio 1`, `zbus 4` (resolved 4.4.0), `clap 4`, `serde`/`toml`/`serde_json`, `thiserror 2`, `zeroize`, `rand`, `async-trait`, `unicode-width`, `libc`.

## Commands
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
./target/debug/wbt doctor      # read-only live diagnostics
```
Run `wbt doctor`, `--version`, `--help`, and the UI tests freely. **Do not perform disruptive live Wi-Fi/Bluetooth changes** (connecting/disconnecting, toggling radios, pairing, hotspot, forgetting/removing) without asking the user; use mock/unit tests and read-only checks instead.

## Architecture
- `src/model.rs`: shared domain structs (`Snapshot`, `WifiState`, `WifiNetwork`, `BluetoothState`, `BtDevice`, `AudioState`, `HotspotRequest`, etc.), security classification, sanitization (`sanitize_label`, `display_bytes`), frequency/band/UUID helpers, connectivity.
- `src/config.rs`: TOML config (`Config`, `GeneralConfig`, `ThemeConfig`, `PrivilegesConfig`, `KeysConfig`), defaults, validation, config/state log paths (`XDG_CONFIG_HOME`, `XDG_STATE_HOME`).
- `src/keys.rs`: key spec parser (`parse_key`), `KeyChord`, `Action`, `Keymap` (conflict detection, arrow/Home/End fallback). Shift is folded into character for punctuation/uppercase; `shift+tab` parses to `BackTab`.
- `src/privilege.rs`: `~/.env` metadata checks + `SUDO_PASS` parsing (`Zeroizing`), `env_status()` for doctor (never prints/reads secret into output), and `run_helper()` invoking the hidden `wbt __helper` via `sudo`.
- `src/backend/mod.rs`: `Backend` trait (async, Send+Sync), `BackendError`, pairing types (`PairingPrompt`, `PairingPromptKind`, `PairingReply`, `PairingResponder` notify slot, `PairingMessage`), `HelperRequest`/`HelperOp`/`HelperResponse` protocol, `UnavailableBackend`, `unavailable_snapshot`.
- `src/backend/dbus.rs`: production backend. ZBus proxy traits for NetworkManager (`NmManager`, devices, wireless, access points, active connections, settings, connections, IP4 config) and BlueZ (`BtAdapter`, `BtDevice1`, `BtAgentManager`, etc.); `DbusBackend::connect(allow_sudo, prompt_tx, scan_timeout_secs)`; snapshot polling implementation; direct operations; sudo fallback wrapping failing operations into one `HelperRequest` via `run_helper`; `PairingBroker` + `PairingAgent` registered at `/org/wbt/agent` and `RegisterAgent("KeyboardDisplay")`; `execute_helper_request` for hidden helper mode.
- `src/backend/audio.rs`: `pactl -f json list cards` parsing, Bluetooth card address derivation (`bluez_card.XX_XX...`), `fetch_audio_state()`, `set_audio_profile()`; fixture-based tests.
- `src/backend/mock.rs` (`#[cfg(test)]`): `MockBackend` recording calls for tests.
- `src/app.rs`: `App` state, tabs (`Wi-Fi`, `Bluetooth`), selection/filter state, modals (`Password`, `Confirm`, `Hotspot`, `Pairing`, `Audio`, `Help`), statuses/busy spinner, key dispatch (modal → filter → normal), mouse hit-testing using `HitAreas`, action spawning via `spawn_action` with mockable `Backend`, `spawn_snapshot_loop` (initial fetch then interval or explicit refresh trigger), unit tests.
- `src/ui/theme.rs`: `Theme::from_name` with presets `default`, `high-contrast`, `no-color` (`NO_COLOR` env + `--no-color` force it; `no-color` uses only attributes/reverse/bold/dim). `App::new` takes `force_no_color`.
- `src/ui/mod.rs`: terminal lifecycle (`init_terminal`, `restore_terminal`, panic hook), `run_tui` event loop (crossterm reader thread → mpsc, background events, pairing prompts, 200ms ticker), rendering: header/tabs/filter/main (list + responsive details pane)/status/footer, all modals (masked password fields, hotspot form, pairing prompts, audio profile picker, help, confirm), responsive narrow layout, mouse hit rects, `TestBackend` UI tests.
- `src/main.rs`: clap CLI (`--debug`, `--no-color`, `--config PATH`, subcommands `doctor` and hidden `__helper`), debug file logger to state log (high-level only), doctor read-only diagnostics, helper stdin JSON → `execute_helper_request` → stdout JSON + exit status, TUI wiring with `UnavailableBackend` fallback if system D-Bus cannot be reached.

## Security / behavioral invariants (keep these!)
- Never route through root unless a D-Bus operation explicitly returns an authorization error and `privileges.sudo_fallback` is true.
- Secrets (Wi-Fi password, hotspot password, helper secret) must never appear in argv, environment variables, debug logs, status messages, or error strings. `HelperRequest`'s `Debug` redacts `secret`; `Drop` zeroizes it.
- Helper flow: `sudo -S -p '' -v` with password+newline on stdin (zeroized), then `sudo -n -- <exe> __helper` with JSON request on stdin only. One operation per invocation. Helper protocol is `HelperOp` tagged enum + optional `secret`.
- `~/.env` must be regular, owned by current euid, with mode `& 0o077 == 0`; otherwise refuse. `env_status` reports presence/security without printing the password.
- BlueZ pairing is handled via user-session D-Bus Agent1 prompts (`PairingBroker` → `PairingMessage` → TUI modal → `PairingResponder`); never through the root helper.
- Pairing modal rejects on Esc/n; numeric passkey validated 0–999999; PIN/passkey never logged.
- UI masks password/hotspot/pairing inputs using bullets or `*` in no-color mode; never render secret text.
- SSIDs/labels from D-Bus are sanitized with `sanitize_label`/`display_bytes` before rendering/status.
- `App` blocks mutating actions while `busy` is set (spinner), preventing concurrent operations; refresh loop polls every `refresh_interval_ms` (>= 500ms).
- Unsaved connections require explicit password validation (WPA 8–63 chars or 64 hex); open networks connect directly; unsupported enterprise security shows guidance instead of attempting connect.
- Forgetting Wi-Fi / removing Bluetooth / stopping hotspot require confirm modal (`y`/`n`/Esc).
- Wi-Fi edge cases: active marker uses saved UUID when present, else active AP SSID matching; saved-but-out-of-range networks remain listed (`in_range=false`, `saved_uuid=Some`) and are not connectable until in range.
- Signal snapshot polling, not D-Bus signal subscriptions. Bluetooth scan timeout drives auto `stop_discovery` using `scan_generation` cancellation.

## Testing / CI / release
- Unit tests across model/config/keys/privilege/backend/mock/audio/app/ui (37 tests as of v0.1.0). Keep `cargo clippy --all-targets -- -D warnings` clean.
- `.github/workflows/ci.yml`: push/PR jobs for fmt, clippy (`-D warnings`), tests, build.
- `.github/workflows/release.yml`: on tags `v*`; native matrix:
  - `x86_64-unknown-linux-gnu` on `ubuntu-latest`
  - `x86_64-unknown-linux-musl` on `ubuntu-latest` (install `musl-tools`)
  - `aarch64-unknown-linux-gnu` on `ubuntu-24.04-arm`
  Builds `--release --locked`, packages `wbt-<version>-<target>.tar.gz` with `wbt`, `README.md`, `LICENSE`, uploads artifacts; release job downloads artifacts, generates `SHA256SUMS`, creates/updates GitHub Release via `gh` with `GITHUB_TOKEN` (`contents: write`).
- Release verification: push tag, watch Actions, then `gh release view v0.1.0` / `gh release download` and smoke test downloaded x86_64 binary (`--version`, `doctor`).
- Local user `~/.env` exists (mode 0600) with `SUDO_PASS`; do not read or print it. Only use sudo if the user explicitly asks and it is needed.

## Deferred / roadmap
- OBEX file transfer
- WPA2/WPA3-Enterprise connect support and full 802.1X forms
- Optional: D-Bus signal subscriptions instead of polling, richer Bluetooth agent capabilities, configurable key labels in footer (currently help modal shows configured keys; footer shows defaults).

## Gotchas encountered
- ZBus 4.4 dynamic path proxies borrow the path, so don't return proxies referencing local paths; build proxy inside operation or after owning path (see `bt_adapter_at`).
- `zbus::fdo::Error` vs `zbus::Error`: map with `.into()` where needed; ObjectManager `get_managed_objects` is owned values but `HashMap<String, OwnedValue>` is not `Clone`—borrow entries instead of `.cloned()`.
- `zbus::zvariant::OwnedValue` maps require explicit `prop::<T>` extraction; `AddAndActivateConnection2` returns `(settings_path, active_path, result_map)` and may fail `InvalidProperty` when settings include unsupported fields after creating a profile—operations handle cleanup where relevant.
- `pactl` JSON format has `cards[].profiles` as an object keyed by profile name with `description`, `available`, and card `properties` including `device.bus`/`api.bluez5.address`; audio fixture tests encode this.
- Clippy `-D warnings` is enforced; `let _ = println!(...)` triggers `let_unit_value`; `clap` hidden subcommand `__helper` must not appear in public help output.
