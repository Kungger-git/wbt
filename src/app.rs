//! Application state, reducer-style input handling, and async action plumbing.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use rand::distributions::{Alphanumeric, DistString};
use ratatui::layout::Rect;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use zeroize::Zeroize;

use crate::backend::{
    Backend, BackendResult, PairingMessage, PairingPrompt, PairingPromptKind, PairingReply,
};
use crate::config::Config;
use crate::keys::{Action, KeyChord, Keymap};
use crate::model::{
    AudioCard, AudioProfile, BluetoothState, BtDevice, HotspotBand, HotspotRequest, Snapshot,
    WifiNetwork, WifiState,
};
use crate::ui::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Wifi,
    Bluetooth,
}

impl Tab {
    pub fn title(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi",
            Self::Bluetooth => "Bluetooth",
        }
    }
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    ForgetWifi { name: String, uuid: String },
    RemoveBluetooth { name: String, path: String },
    StopHotspot { ssid: String },
}

#[derive(Debug)]
pub enum Modal {
    Password {
        ssid: Vec<u8>,
        name: String,
        input: String,
        error: Option<String>,
    },
    Confirm {
        title: String,
        message: String,
        action: ConfirmAction,
    },
    Hotspot {
        ssid: String,
        password: String,
        band: HotspotBand,
        focus: usize,
        error: Option<String>,
    },
    Pairing {
        prompt: PairingPrompt,
        input: String,
        error: Option<String>,
    },
    Audio {
        device_name: String,
        card_name: String,
        profiles: Vec<AudioProfile>,
        selected: usize,
    },
    Help,
}

impl Drop for Modal {
    fn drop(&mut self) {
        match self {
            Modal::Password { input, .. } => input.zeroize(),
            Modal::Hotspot { password, .. } => password.zeroize(),
            Modal::Pairing { input, .. } => input.zeroize(),
            Modal::Confirm { .. } | Modal::Audio { .. } | Modal::Help => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct Status {
    pub text: String,
    pub kind: StatusKind,
    pub expires_at: Instant,
}

#[derive(Debug, Clone)]
pub struct Busy {
    pub label: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HitAreas {
    pub tab_wifi: Rect,
    pub tab_bluetooth: Rect,
    /// Inner rectangle of the active list, one row per item.
    pub list: Rect,
}

#[derive(Debug)]
pub enum AppEvent {
    Snapshot(Box<Snapshot>),
    ActionFinished {
        label: String,
        success: String,
        result: Result<(), String>,
    },
}

pub struct App {
    pub config: Config,
    pub keymap: Keymap,
    pub theme: Theme,
    pub tab: Tab,
    pub wifi: WifiState,
    pub bluetooth: BluetoothState,
    pub audio: crate::model::AudioState,
    pub wifi_selected: usize,
    pub bt_selected: usize,
    pub wifi_filter: String,
    pub bt_filter: String,
    pub modal: Option<Modal>,
    pub filter_mode: bool,
    pub show_details: bool,
    pub status: Option<Status>,
    pub busy: Option<Busy>,
    pub should_quit: bool,
    pub spinner_tick: usize,
    pub snapshot_loaded: bool,
    pub wifi_scanning_until: Option<Instant>,
    pub hit: HitAreas,

    backend: Arc<dyn Backend>,
    event_tx: Option<UnboundedSender<AppEvent>>,
    refresh_tx: Option<UnboundedSender<()>>,
}

impl App {
    pub fn new(
        config: Config,
        backend: Arc<dyn Backend>,
        force_no_color: bool,
    ) -> Result<Self, String> {
        let keymap = Keymap::from_config(&config.keys)?;
        let theme = Theme::from_name(&config.theme.name, force_no_color);
        Ok(Self {
            config,
            keymap,
            theme,
            tab: Tab::Wifi,
            wifi: WifiState::default(),
            bluetooth: BluetoothState::default(),
            audio: crate::model::AudioState::default(),
            wifi_selected: 0,
            bt_selected: 0,
            wifi_filter: String::new(),
            bt_filter: String::new(),
            modal: None,
            filter_mode: false,
            show_details: true,
            status: None,
            busy: None,
            should_quit: false,
            spinner_tick: 0,
            snapshot_loaded: false,
            wifi_scanning_until: None,
            hit: HitAreas::default(),
            backend,
            event_tx: None,
            refresh_tx: None,
        })
    }

    pub fn attach_tasks(
        &mut self,
        event_tx: UnboundedSender<AppEvent>,
        refresh_tx: UnboundedSender<()>,
    ) {
        self.event_tx = Some(event_tx);
        self.refresh_tx = Some(refresh_tx);
    }

    // ---- Lookups --------------------------------------------------------

    pub fn wifi_indices(&self) -> Vec<usize> {
        let needle = self.wifi_filter.to_lowercase();
        self.wifi
            .networks
            .iter()
            .enumerate()
            .filter(|(_, n)| needle.is_empty() || n.name.to_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn bt_indices(&self) -> Vec<usize> {
        let needle = self.bt_filter.to_lowercase();
        self.bluetooth
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| needle.is_empty() || d.display_name().to_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn selected_wifi(&self) -> Option<&WifiNetwork> {
        let indices = self.wifi_indices();
        indices
            .get(self.wifi_selected)
            .and_then(|&i| self.wifi.networks.get(i))
    }

    pub fn selected_bt(&self) -> Option<&BtDevice> {
        let indices = self.bt_indices();
        indices
            .get(self.bt_selected)
            .and_then(|&i| self.bluetooth.devices.get(i))
    }

    pub fn current_filter(&self) -> &str {
        match self.tab {
            Tab::Wifi => &self.wifi_filter,
            Tab::Bluetooth => &self.bt_filter,
        }
    }

    fn current_filter_mut(&mut self) -> &mut String {
        match self.tab {
            Tab::Wifi => &mut self.wifi_filter,
            Tab::Bluetooth => &mut self.bt_filter,
        }
    }

    pub fn selection_len(&self) -> usize {
        match self.tab {
            Tab::Wifi => self.wifi_indices().len(),
            Tab::Bluetooth => self.bt_indices().len(),
        }
    }

    pub fn selection(&self) -> usize {
        match self.tab {
            Tab::Wifi => self.wifi_selected,
            Tab::Bluetooth => self.bt_selected,
        }
    }

    pub fn set_selection(&mut self, index: usize) {
        match self.tab {
            Tab::Wifi => self.wifi_selected = index,
            Tab::Bluetooth => self.bt_selected = index,
        }
    }

    pub fn clamp_selections(&mut self) {
        let wifi_len = self.wifi_indices().len();
        if wifi_len == 0 {
            self.wifi_selected = 0;
        } else if self.wifi_selected >= wifi_len {
            self.wifi_selected = wifi_len - 1;
        }
        let bt_len = self.bt_indices().len();
        if bt_len == 0 {
            self.bt_selected = 0;
        } else if self.bt_selected >= bt_len {
            self.bt_selected = bt_len - 1;
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.selection_len();
        if len == 0 {
            self.set_selection(0);
            return;
        }
        let current = self.selection() as isize;
        let next = (current + delta).clamp(0, len as isize - 1) as usize;
        self.set_selection(next);
    }

    pub fn is_wifi_scanning(&self) -> bool {
        self.wifi_scanning_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }

    pub fn spinner(&self) -> &'static str {
        const UNICODE: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        const ASCII: [&str; 4] = ["|", "/", "-", "\\"];
        if self.theme.no_color {
            ASCII[self.spinner_tick % ASCII.len()]
        } else {
            UNICODE[self.spinner_tick % UNICODE.len()]
        }
    }

    // ---- Status ---------------------------------------------------------

    pub fn set_info(&mut self, text: impl Into<String>) {
        self.set_status(StatusKind::Info, text, 5);
    }

    pub fn set_success(&mut self, text: impl Into<String>) {
        self.set_status(StatusKind::Success, text, 6);
    }

    pub fn set_error(&mut self, text: impl Into<String>) {
        self.set_status(StatusKind::Error, text, 12);
    }

    fn set_status(&mut self, kind: StatusKind, text: impl Into<String>, secs: u64) {
        self.status = Some(Status {
            text: text.into(),
            kind,
            expires_at: Instant::now() + Duration::from_secs(secs),
        });
    }

    // ---- Events ---------------------------------------------------------

    pub fn apply_snapshot(&mut self, snapshot: Snapshot) {
        let wifi_key = self.selected_wifi().map(|n| n.name.clone());
        let bt_key = self.selected_bt().map(|d| d.path.clone());
        self.wifi = snapshot.wifi;
        self.bluetooth = snapshot.bluetooth;
        self.audio = snapshot.audio;
        if let Some(key) = wifi_key {
            let indices = self.wifi_indices();
            if let Some(pos) = indices
                .iter()
                .position(|&i| self.wifi.networks.get(i).map(|n| &n.name) == Some(&key))
            {
                self.wifi_selected = pos;
            }
        }
        if let Some(key) = bt_key {
            let indices = self.bt_indices();
            if let Some(pos) = indices
                .iter()
                .position(|&i| self.bluetooth.devices.get(i).map(|d| &d.path) == Some(&key))
            {
                self.bt_selected = pos;
            }
        }
        self.snapshot_loaded = true;
        self.clamp_selections();
    }

    pub fn handle_app_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::Snapshot(snapshot) => self.apply_snapshot(*snapshot),
            AppEvent::ActionFinished {
                label,
                success,
                result,
            } => {
                self.busy = None;
                match result {
                    Ok(()) => self.set_success(success),
                    Err(err) => self.set_error(format!("{}: {}", label, err)),
                }
                if let Some(tx) = &self.refresh_tx {
                    let _ = tx.send(());
                }
            }
        }
    }

    pub fn handle_pairing_message(&mut self, message: PairingMessage) {
        match message {
            PairingMessage::Prompt(prompt) => {
                self.modal = Some(Modal::Pairing {
                    prompt,
                    input: String::new(),
                    error: None,
                });
            }
            PairingMessage::Cancelled => {
                if matches!(self.modal, Some(Modal::Pairing { .. })) {
                    self.modal = None;
                    self.set_info("Pairing prompt cancelled");
                }
            }
        }
    }

    pub fn on_tick(&mut self) {
        self.spinner_tick = self.spinner_tick.wrapping_add(1);
        if let Some(status) = &self.status {
            if Instant::now() >= status.expires_at {
                self.status = None;
            }
        }
        if let Some(until) = self.wifi_scanning_until {
            if Instant::now() >= until {
                self.wifi_scanning_until = None;
            }
        }
    }

    // ---- Input ----------------------------------------------------------

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return;
        }
        if self.modal.is_some() {
            self.handle_modal_key(key);
        } else if self.filter_mode {
            self.handle_filter_key(key);
        } else {
            self.handle_normal_key(key);
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        let chord = KeyChord::from_event(key);
        let action = self.keymap.action_for(chord).or_else(|| {
            if chord
                .mods
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                None
            } else {
                Keymap::nav_fallback(key.code)
            }
        });
        let Some(action) = action else {
            return;
        };

        let mutating = matches!(
            action,
            Action::Rescan
                | Action::Primary
                | Action::Disconnect
                | Action::Forget
                | Action::Pair
                | Action::Trust
                | Action::ToggleRadio
                | Action::Hotspot
                | Action::Audio
        );
        if mutating {
            if let Some(busy) = &self.busy {
                let label = busy.label.clone();
                self.set_info(format!("Please wait: {}", label));
                return;
            }
        }

        match action {
            Action::Quit => self.should_quit = true,
            Action::Help => self.modal = Some(Modal::Help),
            Action::TabNext => {
                self.tab = match self.tab {
                    Tab::Wifi => Tab::Bluetooth,
                    Tab::Bluetooth => Tab::Wifi,
                };
            }
            Action::TabWifi => self.tab = Tab::Wifi,
            Action::TabBluetooth => self.tab = Tab::Bluetooth,
            Action::Rescan => self.rescan_action(),
            Action::Filter => self.filter_mode = true,
            Action::Up => self.move_selection(-1),
            Action::Down => self.move_selection(1),
            Action::PageUp => self.move_selection(-10),
            Action::PageDown => self.move_selection(10),
            Action::Top => self.set_selection(0),
            Action::Bottom => {
                let len = self.selection_len();
                if len > 0 {
                    self.set_selection(len - 1);
                }
            }
            Action::Primary => self.primary_action(),
            Action::Disconnect => self.disconnect_action(),
            Action::Forget => self.forget_action(),
            Action::Pair => self.pair_action(),
            Action::Trust => self.trust_action(),
            Action::ToggleRadio => self.toggle_radio_action(),
            Action::Hotspot => self.hotspot_action(),
            Action::Audio => self.audio_action(),
            Action::ToggleDetails => self.show_details = !self.show_details,
        }
        self.clamp_selections();
    }

    fn handle_filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.current_filter_mut().clear();
                self.filter_mode = false;
            }
            KeyCode::Enter => self.filter_mode = false,
            KeyCode::Backspace => {
                self.current_filter_mut().pop();
            }
            KeyCode::Up => self.move_selection(-1),
            KeyCode::Down => self.move_selection(1),
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.current_filter_mut().clear();
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control() =>
            {
                self.current_filter_mut().push(c);
            }
            _ => {}
        }
        self.clamp_selections();
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.modal.is_some() || self.filter_mode {
            return;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let col = mouse.column;
                let row = mouse.row;
                let inside = |r: Rect| {
                    r.width > 0
                        && r.height > 0
                        && col >= r.x
                        && col < r.x + r.width
                        && row >= r.y
                        && row < r.y + r.height
                };
                if inside(self.hit.tab_wifi) {
                    self.tab = Tab::Wifi;
                    return;
                }
                if inside(self.hit.tab_bluetooth) {
                    self.tab = Tab::Bluetooth;
                    return;
                }
                if inside(self.hit.list) {
                    let clicked = (row - self.hit.list.y) as usize;
                    if clicked < self.selection_len() {
                        if clicked == self.selection() {
                            if self.busy.is_none() {
                                self.primary_action();
                            }
                        } else {
                            self.set_selection(clicked);
                        }
                    }
                }
            }
            MouseEventKind::ScrollDown => self.move_selection(1),
            MouseEventKind::ScrollUp => self.move_selection(-1),
            _ => {}
        }
    }

    // ---- Actions --------------------------------------------------------

    fn spawn_action<F>(&mut self, label: &str, success: &str, future: F)
    where
        F: Future<Output = BackendResult<()>> + Send + 'static,
    {
        if self.busy.is_some() {
            if let Some(busy) = &self.busy {
                let text = format!("Please wait: {}", busy.label);
                self.set_info(text);
            }
            return;
        }
        let Some(tx) = self.event_tx.clone() else {
            self.set_info("Background tasks are not attached");
            return;
        };
        self.busy = Some(Busy {
            label: label.to_string(),
        });
        let label = label.to_string();
        let success = success.to_string();
        tokio::spawn(async move {
            let result = future.await.map_err(|e| e.message());
            let _ = tx.send(AppEvent::ActionFinished {
                label,
                success,
                result,
            });
        });
    }

    fn primary_action(&mut self) {
        match self.tab {
            Tab::Wifi => self.wifi_primary(),
            Tab::Bluetooth => self.bluetooth_primary(),
        }
    }

    fn wifi_primary(&mut self) {
        let Some(net) = self.selected_wifi().cloned() else {
            self.set_info("No Wi-Fi network selected");
            return;
        };
        if !self.wifi.available {
            let msg = self
                .wifi
                .error
                .clone()
                .unwrap_or_else(|| "NetworkManager is unavailable".to_string());
            self.set_error(msg);
            return;
        }
        if net.active {
            self.set_info(format!("Already connected to {}", net.name));
            return;
        }
        if !net.in_range {
            self.set_info(format!(
                "{} is out of range. Move closer and rescan to use the saved profile.",
                net.name
            ));
            return;
        }
        if let Some(uuid) = net.saved_uuid.clone() {
            let backend = self.backend.clone();
            let ssid = net.ssid.clone();
            let name = net.name.clone();
            self.spawn_action(
                &format!("Connect to {}", name),
                &format!("Connected to {}", name),
                async move { backend.wifi_connect(&ssid, None, Some(uuid)).await },
            );
            return;
        }
        if net.security == crate::model::SecurityKind::Open {
            let backend = self.backend.clone();
            let ssid = net.ssid.clone();
            let name = net.name.clone();
            self.spawn_action(
                &format!("Connect to {}", name),
                &format!("Connected to {}", name),
                async move { backend.wifi_connect(&ssid, None, None).await },
            );
        } else if net.security.needs_password() {
            self.modal = Some(Modal::Password {
                ssid: net.ssid.clone(),
                name: net.name.clone(),
                input: String::new(),
                error: None,
            });
        } else {
            self.set_error(format!(
                "{} uses {} security, which wbt does not support. Use nmcli or nm-applet.",
                net.name,
                net.security.label()
            ));
        }
    }

    fn bluetooth_primary(&mut self) {
        let Some(dev) = self.selected_bt().cloned() else {
            self.set_info("No Bluetooth device selected");
            return;
        };
        if !self.bluetooth.available {
            let msg = self
                .bluetooth
                .error
                .clone()
                .unwrap_or_else(|| "Bluetooth service is unavailable".to_string());
            self.set_error(msg);
            return;
        }
        if !self.bluetooth.enabled {
            self.set_info("Bluetooth is turned off. Press Space to enable it.");
            return;
        }
        let name = dev.display_name();
        if !dev.is_known() {
            self.spawn_pair(&dev);
        } else if !dev.connected {
            let backend = self.backend.clone();
            let path = dev.path.clone();
            self.spawn_action(
                &format!("Connect {}", name),
                &format!("Connected to {}", name),
                async move { backend.bluetooth_connect(&path).await },
            );
        } else {
            self.set_info(format!("{} is connected. Press d to disconnect.", name));
        }
    }

    fn spawn_pair(&mut self, dev: &BtDevice) {
        let backend = self.backend.clone();
        let path = dev.path.clone();
        let name = dev.display_name();
        self.spawn_action(
            &format!("Pair {}", name),
            &format!("Paired with {}. Press Enter to connect.", name),
            async move { backend.bluetooth_pair(&path).await },
        );
    }

    fn disconnect_action(&mut self) {
        match self.tab {
            Tab::Wifi => {
                if self.wifi.active.is_some() {
                    let backend = self.backend.clone();
                    let success = self
                        .wifi
                        .active
                        .as_ref()
                        .map(|a| format!("Disconnected from {}", a.ssid))
                        .unwrap_or_else(|| "Disconnected".to_string());
                    self.spawn_action("Disconnect Wi-Fi", &success, async move {
                        backend.wifi_disconnect().await
                    });
                } else if self.wifi.hotspot.is_some() {
                    self.set_info("A hotspot is active. Press h to stop it.");
                } else {
                    self.set_info("Not connected to Wi-Fi");
                }
            }
            Tab::Bluetooth => {
                let Some(dev) = self.selected_bt().cloned() else {
                    self.set_info("No Bluetooth device selected");
                    return;
                };
                if !dev.connected {
                    self.set_info(format!("{} is not connected", dev.display_name()));
                    return;
                }
                let backend = self.backend.clone();
                let path = dev.path.clone();
                let name = dev.display_name();
                self.spawn_action(
                    &format!("Disconnect {}", name),
                    &format!("Disconnected from {}", name),
                    async move { backend.bluetooth_disconnect(&path).await },
                );
            }
        }
    }

    fn forget_action(&mut self) {
        match self.tab {
            Tab::Wifi => {
                let Some(net) = self.selected_wifi().cloned() else {
                    self.set_info("No Wi-Fi network selected");
                    return;
                };
                let Some(uuid) = net.saved_uuid.clone() else {
                    self.set_info(format!("No saved profile for {}", net.name));
                    return;
                };
                let note = if net.active {
                    " This will also disconnect it."
                } else {
                    ""
                };
                self.modal = Some(Modal::Confirm {
                    title: "Forget Wi-Fi network".to_string(),
                    message: format!("Forget saved profile for '{}'?{}", net.name, note),
                    action: ConfirmAction::ForgetWifi {
                        name: net.name.clone(),
                        uuid,
                    },
                });
            }
            Tab::Bluetooth => {
                let Some(dev) = self.selected_bt().cloned() else {
                    self.set_info("No Bluetooth device selected");
                    return;
                };
                let name = dev.display_name();
                self.modal = Some(Modal::Confirm {
                    title: "Remove Bluetooth device".to_string(),
                    message: format!(
                        "Remove '{}' ({}) from the adapter? This unpairs it.",
                        name, dev.address
                    ),
                    action: ConfirmAction::RemoveBluetooth {
                        name,
                        path: dev.path.clone(),
                    },
                });
            }
        }
    }

    fn pair_action(&mut self) {
        if self.tab != Tab::Bluetooth {
            self.set_info("Pairing is available on the Bluetooth tab");
            return;
        }
        let Some(dev) = self.selected_bt().cloned() else {
            self.set_info("No Bluetooth device selected");
            return;
        };
        if !self.bluetooth.enabled {
            self.set_info("Bluetooth is turned off. Press Space to enable it.");
            return;
        }
        if dev.is_known() {
            self.set_info(format!("{} is already paired", dev.display_name()));
            return;
        }
        self.spawn_pair(&dev);
    }

    fn trust_action(&mut self) {
        if self.tab != Tab::Bluetooth {
            self.set_info("Trust settings are available on the Bluetooth tab");
            return;
        }
        let Some(dev) = self.selected_bt().cloned() else {
            self.set_info("No Bluetooth device selected");
            return;
        };
        if !dev.is_known() {
            self.set_info(format!(
                "Pair {} before marking it trusted",
                dev.display_name()
            ));
            return;
        }
        let backend = self.backend.clone();
        let path = dev.path.clone();
        let name = dev.display_name();
        let target = !dev.trusted;
        let success = if target {
            format!("Trusted {}", name)
        } else {
            format!("Removed trust for {}", name)
        };
        self.spawn_action(
            &format!("Update trust for {}", name),
            &success,
            async move { backend.bluetooth_set_trusted(&path, target).await },
        );
    }

    fn toggle_radio_action(&mut self) {
        match self.tab {
            Tab::Wifi => {
                if !self.wifi.available {
                    let msg = self
                        .wifi
                        .error
                        .clone()
                        .unwrap_or_else(|| "NetworkManager is unavailable".to_string());
                    self.set_error(msg);
                    return;
                }
                if !self.wifi.hardware_enabled {
                    self.set_error("Wi-Fi is blocked by a hardware switch or rfkill");
                    return;
                }
                let target = !self.wifi.enabled;
                let backend = self.backend.clone();
                let success = if target {
                    "Wi-Fi enabled"
                } else {
                    "Wi-Fi disabled"
                };
                self.spawn_action(
                    if target {
                        "Enable Wi-Fi"
                    } else {
                        "Disable Wi-Fi"
                    },
                    success,
                    async move { backend.wifi_set_enabled(target).await },
                );
            }
            Tab::Bluetooth => {
                if !self.bluetooth.available {
                    let msg = self
                        .bluetooth
                        .error
                        .clone()
                        .unwrap_or_else(|| "Bluetooth service is unavailable".to_string());
                    self.set_error(msg);
                    return;
                }
                if self.bluetooth.adapter_path.is_none() {
                    self.set_error("No Bluetooth adapter found");
                    return;
                }
                let target = !self.bluetooth.enabled;
                let backend = self.backend.clone();
                let success = if target {
                    "Bluetooth enabled"
                } else {
                    "Bluetooth disabled"
                };
                self.spawn_action(
                    if target {
                        "Enable Bluetooth"
                    } else {
                        "Disable Bluetooth"
                    },
                    success,
                    async move { backend.bluetooth_set_enabled(target).await },
                );
            }
        }
    }

    fn rescan_action(&mut self) {
        match self.tab {
            Tab::Wifi => {
                if !self.wifi.available {
                    let msg = self
                        .wifi
                        .error
                        .clone()
                        .unwrap_or_else(|| "NetworkManager is unavailable".to_string());
                    self.set_error(msg);
                    return;
                }
                if !self.wifi.enabled {
                    self.set_info("Wi-Fi is turned off. Press Space to enable it.");
                    return;
                }
                self.wifi_scanning_until = Some(Instant::now() + Duration::from_secs(4));
                let backend = self.backend.clone();
                self.spawn_action("Scan Wi-Fi", "Wi-Fi scan requested", async move {
                    backend.wifi_scan().await
                });
            }
            Tab::Bluetooth => {
                if !self.bluetooth.available {
                    let msg = self
                        .bluetooth
                        .error
                        .clone()
                        .unwrap_or_else(|| "Bluetooth service is unavailable".to_string());
                    self.set_error(msg);
                    return;
                }
                if !self.bluetooth.enabled {
                    self.set_info("Bluetooth is turned off. Press Space to enable it.");
                    return;
                }
                let backend = self.backend.clone();
                let secs = self.config.general.scan_timeout_secs;
                self.spawn_action(
                    "Start Bluetooth scan",
                    &format!("Scanning for Bluetooth devices ({}s)", secs),
                    async move { backend.bluetooth_scan(true).await },
                );
            }
        }
    }

    fn hotspot_action(&mut self) {
        if self.tab != Tab::Wifi {
            self.set_info("The hotspot is managed on the Wi-Fi tab");
            return;
        }
        if !self.wifi.available {
            let msg = self
                .wifi
                .error
                .clone()
                .unwrap_or_else(|| "NetworkManager is unavailable".to_string());
            self.set_error(msg);
            return;
        }
        if let Some(hotspot) = self.wifi.hotspot.clone() {
            self.modal = Some(Modal::Confirm {
                title: "Stop hotspot".to_string(),
                message: format!("Stop the hotspot '{}'?", hotspot.ssid),
                action: ConfirmAction::StopHotspot { ssid: hotspot.ssid },
            });
            return;
        }
        if !self.wifi.enabled {
            self.set_info("Wi-Fi is turned off. Press Space to enable it.");
            return;
        }
        let password: String = Alphanumeric.sample_string(&mut rand::thread_rng(), 12);
        self.modal = Some(Modal::Hotspot {
            ssid: "wbt-hotspot".to_string(),
            password,
            band: HotspotBand::Bg,
            focus: 0,
            error: None,
        });
    }

    fn audio_action(&mut self) {
        if self.tab != Tab::Bluetooth {
            self.set_info("Audio profiles are available on the Bluetooth tab");
            return;
        }
        let Some(dev) = self.selected_bt().cloned() else {
            self.set_info("No Bluetooth device selected");
            return;
        };
        let name = dev.display_name();
        let Some(card) = AudioCard::find_by_address(&self.audio.cards, &dev.address).cloned()
        else {
            if let Some(err) = &self.audio.error {
                self.set_error(format!("Audio profiles unavailable: {}", err));
            } else {
                self.set_info(format!(
                    "No audio card for {}. Connect the device and make sure PipeWire/PulseAudio is running.",
                    name
                ));
            }
            return;
        };
        if card.profiles.is_empty() {
            self.set_info(format!("No audio profiles reported for {}", name));
            return;
        }
        let selected = card
            .profiles
            .iter()
            .position(|p| p.name == card.active_profile)
            .unwrap_or(0);
        self.modal = Some(Modal::Audio {
            device_name: name,
            card_name: card.name,
            profiles: card.profiles,
            selected,
        });
    }

    // ---- Modals ---------------------------------------------------------

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let Some(mut modal) = self.modal.take() else {
            return;
        };
        let mut keep = true;
        match &mut modal {
            Modal::Help => {
                keep = false;
            }
            Modal::Confirm { action, .. } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    keep = false;
                    let action = action.clone();
                    self.execute_confirmed(action);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    keep = false;
                }
                _ => {}
            },
            Modal::Password {
                ssid,
                name,
                input,
                error,
            } => match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Enter => match validate_wifi_password(input) {
                    Ok(()) => {
                        let backend = self.backend.clone();
                        let ssid = ssid.clone();
                        let label_name = name.clone();
                        let mut password = input.clone();
                        let label = format!("Connect to {}", label_name);
                        let success = format!("Connected to {}", label_name);
                        keep = false;
                        self.spawn_action(&label, &success, async move {
                            let result = backend
                                .wifi_connect(&ssid, Some(password.clone()), None)
                                .await;
                            password.zeroize();
                            result
                        });
                    }
                    Err(msg) => *error = Some(msg),
                },
                KeyCode::Backspace => {
                    input.pop();
                    *error = None;
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    input.clear();
                    *error = None;
                }
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && !c.is_control() =>
                {
                    input.push(c);
                    *error = None;
                }
                _ => {}
            },
            Modal::Hotspot {
                ssid,
                password,
                band,
                focus,
                error,
            } => match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Tab | KeyCode::Down => *focus = (*focus + 1) % 3,
                KeyCode::BackTab | KeyCode::Up => *focus = (*focus + 2) % 3,
                KeyCode::Left | KeyCode::Right if *focus == 2 => *band = band.toggle(),
                KeyCode::Char(' ') if *focus == 2 => *band = band.toggle(),
                KeyCode::Enter => {
                    if *focus < 2 {
                        *focus += 1;
                    } else {
                        match validate_hotspot(ssid, password) {
                            Ok(()) => {
                                let backend = self.backend.clone();
                                let request = HotspotRequest {
                                    ssid: ssid.clone().into_bytes(),
                                    password: password.clone(),
                                    band: *band,
                                };
                                keep = false;
                                self.spawn_action("Start hotspot", "Hotspot started", async move {
                                    backend.wifi_start_hotspot(request).await
                                });
                            }
                            Err(msg) => *error = Some(msg),
                        }
                    }
                }
                KeyCode::Backspace => {
                    match *focus {
                        0 => {
                            ssid.pop();
                        }
                        1 => {
                            password.pop();
                        }
                        _ => {}
                    }
                    *error = None;
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    match *focus {
                        0 => ssid.clear(),
                        1 => password.clear(),
                        _ => {}
                    }
                    *error = None;
                }
                KeyCode::Char(c)
                    if *focus < 2
                        && !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && !c.is_control() =>
                {
                    if *focus == 0 && ssid.len() < 32 {
                        ssid.push(c);
                    } else if *focus == 1 && password.len() < 63 {
                        password.push(c);
                    }
                    *error = None;
                }
                _ => {}
            },
            Modal::Audio {
                device_name: _,
                card_name,
                profiles,
                selected,
            } => match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Up | KeyCode::Char('k') => {
                    *selected = selected.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < profiles.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Home => *selected = 0,
                KeyCode::End => {
                    if !profiles.is_empty() {
                        *selected = profiles.len() - 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(profile) = profiles.get(*selected).cloned() {
                        if !profile.available {
                            self.set_error(format!(
                                "Audio profile '{}' is not available",
                                profile.description
                            ));
                        } else {
                            let backend = self.backend.clone();
                            let card = card_name.clone();
                            let success = format!("Audio profile: {}", profile.description);
                            keep = false;
                            self.spawn_action("Switch audio profile", &success, async move {
                                backend.audio_set_profile(&card, &profile.name).await
                            });
                        }
                    }
                }
                _ => {}
            },
            Modal::Pairing {
                prompt,
                input,
                error,
            } => {
                let kind = prompt.kind.clone();
                match kind {
                    PairingPromptKind::ConfirmPasskey(_)
                    | PairingPromptKind::Authorize
                    | PairingPromptKind::AuthorizeService(_) => match key.code {
                        KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                            prompt.responder.answer(PairingReply::Accept);
                            keep = false;
                        }
                        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                            prompt.responder.answer(PairingReply::Reject);
                            keep = false;
                        }
                        _ => {}
                    },
                    PairingPromptKind::DisplayPin(_) | PairingPromptKind::DisplayPasskey { .. } => {
                        match key.code {
                            KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' ') => {
                                prompt.responder.answer(PairingReply::Accept);
                                keep = false;
                            }
                            _ => {}
                        }
                    }
                    PairingPromptKind::RequestPin | PairingPromptKind::RequestPasskey => {
                        let numeric = matches!(&prompt.kind, PairingPromptKind::RequestPasskey);
                        match key.code {
                            KeyCode::Esc => {
                                prompt.responder.answer(PairingReply::Reject);
                                keep = false;
                            }
                            KeyCode::Enter => {
                                let trimmed = input.trim().to_string();
                                if trimmed.is_empty() {
                                    *error = Some(if numeric {
                                        "Enter the numeric passkey".to_string()
                                    } else {
                                        "Enter the PIN".to_string()
                                    });
                                } else if numeric
                                    && (trimmed.parse::<u32>().is_err()
                                        || trimmed.parse::<u32>().unwrap_or(1_000_000) > 999_999)
                                {
                                    *error = Some(
                                        "Passkey must be a number from 0 to 999999".to_string(),
                                    );
                                } else {
                                    prompt.responder.answer(PairingReply::Text(trimmed));
                                    keep = false;
                                }
                            }
                            KeyCode::Backspace => {
                                input.pop();
                                *error = None;
                            }
                            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                                input.clear();
                                *error = None;
                            }
                            KeyCode::Char(c)
                                if !key
                                    .modifiers
                                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                            {
                                if numeric {
                                    if c.is_ascii_digit() && input.len() < 6 {
                                        input.push(c);
                                        *error = None;
                                    }
                                } else if !c.is_control() && input.len() < 32 {
                                    input.push(c);
                                    *error = None;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if keep {
            self.modal = Some(modal);
        }
    }

    fn execute_confirmed(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::ForgetWifi { name, uuid } => {
                let backend = self.backend.clone();
                self.spawn_action(
                    &format!("Forget {}", name),
                    &format!("Forgot {}", name),
                    async move { backend.wifi_forget(&uuid).await },
                );
            }
            ConfirmAction::RemoveBluetooth { name, path } => {
                let backend = self.backend.clone();
                self.spawn_action(
                    &format!("Remove {}", name),
                    &format!("Removed {}", name),
                    async move { backend.bluetooth_remove(&path).await },
                );
            }
            ConfirmAction::StopHotspot { ssid } => {
                let backend = self.backend.clone();
                let _ = ssid;
                self.spawn_action("Stop hotspot", "Hotspot stopped", async move {
                    backend.wifi_stop_hotspot().await
                });
            }
        }
    }
}

pub fn validate_wifi_password(password: &str) -> Result<(), String> {
    if password.is_empty() {
        return Err("Enter the Wi-Fi password".to_string());
    }
    let len = password.len();
    if len < 8 {
        return Err("WPA passwords must be at least 8 characters".to_string());
    }
    let is_hex64 = len == 64 && password.chars().all(|c| c.is_ascii_hexdigit());
    if len > 63 && !is_hex64 {
        return Err("Password must be 63 characters or fewer (or 64 hex digits)".to_string());
    }
    Ok(())
}

pub fn validate_hotspot(ssid: &str, password: &str) -> Result<(), String> {
    if ssid.is_empty() {
        return Err("Enter a hotspot name".to_string());
    }
    if ssid.len() > 32 {
        return Err("Hotspot name must be at most 32 bytes".to_string());
    }
    if ssid.chars().any(|c| c.is_control()) {
        return Err("Hotspot name must not contain control characters".to_string());
    }
    let count = password.chars().count();
    if count < 8 {
        return Err("Hotspot password must be at least 8 characters".to_string());
    }
    if count > 63 {
        return Err("Hotspot password must be at most 63 characters".to_string());
    }
    if password.chars().any(|c| c.is_control()) {
        return Err("Hotspot password must not contain control characters".to_string());
    }
    Ok(())
}

/// Background snapshot refresher: immediately fetches, then repeats on the
/// refresh interval or whenever an action requests a refresh.
pub fn spawn_snapshot_loop(
    backend: Arc<dyn Backend>,
    tx: UnboundedSender<AppEvent>,
    mut refresh_rx: UnboundedReceiver<()>,
    interval_ms: u64,
) {
    tokio::spawn(async move {
        let interval = Duration::from_millis(interval_ms.max(500));
        loop {
            let snapshot = backend.snapshot().await;
            if tx.send(AppEvent::Snapshot(Box::new(snapshot))).is_err() {
                break;
            }
            tokio::select! {
                _ = tokio::time::sleep(interval) => {}
                msg = refresh_rx.recv() => {
                    if msg.is_none() {
                        break;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mock::MockBackend;
    use crate::model::{BtDevice, WifiNetwork};
    use crossterm::event::KeyEventState;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        }
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::empty(),
        }
    }

    fn sample_snapshot() -> Snapshot {
        let mut snap = Snapshot::default();
        snap.wifi.available = true;
        snap.wifi.enabled = true;
        snap.wifi.hardware_enabled = true;
        snap.wifi.device_path = Some("/dev/wifi0".into());
        snap.wifi.device_interface = Some("wlan0".into());
        snap.wifi.device_state = "connected".into();
        snap.wifi.active = Some(crate::model::ActiveWifi {
            ssid: "HomeNet".into(),
            uuid: Some("uuid-home".into()),
            ipv4: Some("192.168.1.42/24".into()),
            gateway: Some("192.168.1.1".into()),
            active_connection_path: "/ac/1".into(),
        });
        snap.wifi.networks = vec![
            WifiNetwork {
                ssid: b"HomeNet".to_vec(),
                name: "HomeNet".into(),
                bssid: "AA:BB:CC:DD:EE:01".into(),
                strength: 82,
                security: crate::model::SecurityKind::Wpa2Psk,
                frequency: 5180,
                max_bitrate: 866000,
                saved_uuid: Some("uuid-home".into()),
                in_range: true,
                active: true,
                ap_path: Some("/ap/1".into()),
                device_path: Some("/dev/wifi0".into()),
            },
            WifiNetwork {
                ssid: b"CafeGuest".to_vec(),
                name: "CafeGuest".into(),
                bssid: "AA:BB:CC:DD:EE:02".into(),
                strength: 55,
                security: crate::model::SecurityKind::Open,
                frequency: 2412,
                max_bitrate: 144000,
                saved_uuid: None,
                in_range: true,
                active: false,
                ap_path: Some("/ap/2".into()),
                device_path: Some("/dev/wifi0".into()),
            },
        ];
        snap.bluetooth.available = true;
        snap.bluetooth.enabled = true;
        snap.bluetooth.adapter_path = Some("/org/bluez/hci0".into());
        snap.bluetooth.adapter_name = "hci0".into();
        snap.bluetooth.adapter_address = "00:11:22:33:44:55".into();
        snap.bluetooth.devices = vec![
            BtDevice {
                path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01".into(),
                address: "AA:BB:CC:DD:EE:01".into(),
                name: "Headphones".into(),
                alias: "Headphones".into(),
                paired: true,
                bonded: true,
                trusted: true,
                connected: true,
                rssi: Some(-45),
                battery: Some(80),
                icon: Some("audio-headphones".into()),
                uuids: vec!["0000110b-0000-1000-8000-00805f9b34fb".into()],
                adapter: "/org/bluez/hci0".into(),
            },
            BtDevice {
                path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_02".into(),
                address: "AA:BB:CC:DD:EE:02".into(),
                name: "Keyboard".into(),
                alias: "Keyboard".into(),
                paired: false,
                bonded: false,
                trusted: false,
                connected: false,
                rssi: Some(-60),
                battery: None,
                icon: None,
                uuids: vec![],
                adapter: "/org/bluez/hci0".into(),
            },
        ];
        snap
    }

    fn test_app() -> App {
        let backend: Arc<dyn Backend> = Arc::new(MockBackend::default());
        let mut app = App::new(Config::default(), backend, false).unwrap();
        app.apply_snapshot(sample_snapshot());
        app
    }

    #[test]
    fn snapshot_preserves_selection_by_key() {
        let mut app = test_app();
        app.move_selection(1);
        assert_eq!(app.selected_wifi().unwrap().name, "CafeGuest");
        let mut snap = sample_snapshot();
        snap.wifi.networks.insert(
            0,
            WifiNetwork {
                ssid: b"New".to_vec(),
                name: "New".into(),
                bssid: String::new(),
                strength: 90,
                security: crate::model::SecurityKind::Open,
                frequency: 2412,
                max_bitrate: 0,
                saved_uuid: None,
                in_range: true,
                active: false,
                ap_path: None,
                device_path: None,
            },
        );
        app.apply_snapshot(snap);
        assert_eq!(app.selected_wifi().unwrap().name, "CafeGuest");
    }

    #[test]
    fn filter_narrows_list_and_esc_clears() {
        let mut app = test_app();
        app.handle_key(key(KeyCode::Char('/')));
        assert!(app.filter_mode);
        for c in "cafe".chars() {
            app.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(app.selection_len(), 1);
        assert_eq!(app.selected_wifi().unwrap().name, "CafeGuest");
        app.handle_key(key(KeyCode::Enter));
        assert!(!app.filter_mode);
        assert_eq!(app.current_filter(), "cafe");
        app.handle_key(key(KeyCode::Char('/')));
        app.handle_key(key(KeyCode::Esc));
        assert!(!app.filter_mode);
        assert!(app.current_filter().is_empty());
        assert_eq!(app.selection_len(), 2);
    }

    #[test]
    fn tabs_switch_and_keep_separate_filters() {
        let mut app = test_app();
        app.handle_key(key(KeyCode::Char('2')));
        assert_eq!(app.tab, Tab::Bluetooth);
        assert_eq!(app.selected_bt().unwrap().display_name(), "Headphones");
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.tab, Tab::Wifi);
    }

    #[test]
    fn password_modal_validates_and_closes() {
        let mut app = test_app();
        // Select CafeGuest (open) would connect directly, so test the modal helper directly.
        app.modal = Some(Modal::Password {
            ssid: b"Secure".to_vec(),
            name: "Secure".into(),
            input: "short".into(),
            error: None,
        });
        app.handle_key(key(KeyCode::Enter));
        match &app.modal {
            Some(Modal::Password { error, .. }) => {
                assert!(error.as_ref().unwrap().contains("at least 8"))
            }
            other => panic!("expected password modal, got {:?}", other),
        }
        app.handle_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());
    }

    #[test]
    fn forget_requires_confirmation_and_escape_cancels() {
        let mut app = test_app();
        app.handle_key(key(KeyCode::Char('f')));
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        app.handle_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());
        app.handle_key(key(KeyCode::Char('f')));
        app.handle_key(key(KeyCode::Char('n')));
        assert!(app.modal.is_none());
    }

    #[test]
    fn hotspot_form_moves_focus_and_validates() {
        let mut app = test_app();
        app.handle_key(key(KeyCode::Char('h')));
        match &app.modal {
            Some(Modal::Hotspot { .. }) => {}
            other => panic!("expected hotspot modal, got {:?}", other),
        }
        // Clear the prefilled password and try to submit with a short one.
        app.handle_key(key(KeyCode::Tab)); // focus password
        app.handle_key(ctrl(KeyCode::Char('u')));
        app.handle_key(key(KeyCode::Char('x')));
        app.handle_key(key(KeyCode::Tab)); // focus band
        app.handle_key(key(KeyCode::Right));
        match &app.modal {
            Some(Modal::Hotspot { band, focus, .. }) => {
                assert_eq!(*band, HotspotBand::A);
                assert_eq!(*focus, 2);
            }
            other => panic!("expected hotspot modal, got {:?}", other),
        }
        app.handle_key(key(KeyCode::Enter));
        match &app.modal {
            Some(Modal::Hotspot { error, .. }) => {
                assert!(error.as_ref().unwrap().contains("at least 8"))
            }
            other => panic!("expected hotspot modal, got {:?}", other),
        }
    }

    #[test]
    fn help_opens_and_closes() {
        let mut app = test_app();
        app.handle_key(key(KeyCode::Char('?')));
        assert!(matches!(app.modal, Some(Modal::Help)));
        app.handle_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());
    }

    #[tokio::test]
    async fn pairing_prompt_is_answered() {
        let mut app = test_app();
        let responder = crate::backend::PairingResponder::default();
        let wait = {
            let responder = responder.clone();
            tokio::spawn(async move { responder.wait().await })
        };
        app.handle_pairing_message(PairingMessage::Prompt(PairingPrompt {
            id: 1,
            device: "Phone".into(),
            kind: PairingPromptKind::ConfirmPasskey(123456),
            responder,
        }));
        assert!(matches!(app.modal, Some(Modal::Pairing { .. })));
        app.handle_key(key(KeyCode::Char('y')));
        assert!(app.modal.is_none());
        let reply = wait.await.unwrap();
        assert_eq!(reply, PairingReply::Accept);
    }

    #[test]
    fn wifi_password_validation() {
        assert!(validate_wifi_password("").is_err());
        assert!(validate_wifi_password("short").is_err());
        assert!(validate_wifi_password("longenough").is_ok());
        assert!(validate_wifi_password(&"a".repeat(64)).is_ok());
        assert!(validate_wifi_password(&"z".repeat(64)).is_err());
        assert!(validate_wifi_password(&"a".repeat(63)).is_ok());
    }

    #[test]
    fn hotspot_validation() {
        assert!(validate_hotspot("", "password1").is_err());
        assert!(validate_hotspot("ok", "short").is_err());
        assert!(validate_hotspot(&"a".repeat(33), "password1").is_err());
        assert!(validate_hotspot("ok", "password1").is_ok());
    }

    #[test]
    fn busy_blocks_new_actions() {
        let mut app = test_app();
        app.busy = Some(Busy {
            label: "Pairing".into(),
        });
        app.handle_key(key(KeyCode::Char('r')));
        // No task channel attached: without the busy guard this would set the
        // "not attached" message; busy guard must win.
        assert!(app.status.as_ref().unwrap().text.contains("Please wait"));
    }
}
