//! Domain types shared by the TUI, the D-Bus backend, and tests.
//! Nothing in this file knows about D-Bus wire types.

use std::fmt;

pub const DETAILS_WIDTH: u16 = 42;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityKind {
    Open,
    WpaPsk,
    Wpa2Psk,
    Wpa3Sae,
    Wpa2Wpa3,
    Wep,
    Enterprise,
    Unknown,
}

impl SecurityKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::WpaPsk => "WPA-PSK",
            Self::Wpa2Psk => "WPA2-PSK",
            Self::Wpa3Sae => "WPA3-SAE",
            Self::Wpa2Wpa3 => "WPA2/WPA3",
            Self::Wep => "WEP",
            Self::Enterprise => "Enterprise",
            Self::Unknown => "Unknown",
        }
    }

    pub fn connectable(self) -> bool {
        matches!(
            self,
            Self::Open | Self::WpaPsk | Self::Wpa2Psk | Self::Wpa3Sae | Self::Wpa2Wpa3
        )
    }

    pub fn needs_password(self) -> bool {
        matches!(
            self,
            Self::WpaPsk | Self::Wpa2Psk | Self::Wpa3Sae | Self::Wpa2Wpa3
        )
    }
}

impl fmt::Display for SecurityKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

// NetworkManager NM80211ApFlags / NM80211ApSecurityFlags values.
const AP_FLAG_PRIVACY: u32 = 0x0000_0001;
const AP_SEC_KEY_MGMT_PSK: u32 = 0x0000_0100;
const AP_SEC_KEY_MGMT_802_1X: u32 = 0x0000_0200;
const AP_SEC_KEY_MGMT_SAE: u32 = 0x0000_0400;
const AP_SEC_KEY_MGMT_OWE: u32 = 0x0000_0800;
const AP_SEC_KEY_MGMT_EAP_SUITE_B: u32 = 0x0000_2000;

/// Convert NetworkManager AccessPoint Flags, WpaFlags and RsnFlags to a
/// user-facing security classification.
pub fn classify_security(flags: u32, wpa_flags: u32, rsn_flags: u32) -> SecurityKind {
    let has_psk = (wpa_flags | rsn_flags) & AP_SEC_KEY_MGMT_PSK != 0;
    let has_sae = rsn_flags & AP_SEC_KEY_MGMT_SAE != 0;
    let has_enterprise =
        (wpa_flags | rsn_flags) & (AP_SEC_KEY_MGMT_802_1X | AP_SEC_KEY_MGMT_EAP_SUITE_B) != 0;
    let has_owe = rsn_flags & AP_SEC_KEY_MGMT_OWE != 0;

    if has_enterprise {
        return SecurityKind::Enterprise;
    }
    if has_sae && has_psk {
        return SecurityKind::Wpa2Wpa3;
    }
    if has_sae {
        return SecurityKind::Wpa3Sae;
    }
    if has_psk {
        if rsn_flags & AP_SEC_KEY_MGMT_PSK != 0 {
            return SecurityKind::Wpa2Psk;
        }
        return SecurityKind::WpaPsk;
    }
    if has_owe {
        return SecurityKind::Open;
    }
    if flags & AP_FLAG_PRIVACY != 0 || wpa_flags != 0 || rsn_flags != 0 {
        return SecurityKind::Wep;
    }
    SecurityKind::Open
}

/// Replace control characters so untrusted SSIDs and device names cannot inject
/// terminal escape sequences into the TUI.
pub fn sanitize_label(input: &str) -> String {
    input
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

pub fn display_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "(hidden)".to_string();
    }
    let decoded = String::from_utf8_lossy(bytes);
    let cleaned = sanitize_label(&decoded);
    if cleaned.is_empty() {
        "(hidden)".to_string()
    } else {
        cleaned
    }
}

pub fn band_label(frequency: u32) -> &'static str {
    match frequency {
        2400..=2500 => "2.4 GHz",
        4900..=5900 => "5 GHz",
        5925..=7125 => "6 GHz",
        0 => "-",
        _ => "Other",
    }
}

pub fn channel_for_frequency(frequency: u32) -> Option<u32> {
    match frequency {
        2412..=2484 => Some((frequency - 2407) / 5),
        5000..=5900 => Some((frequency - 5000) / 5),
        5955..=7115 => Some((frequency - 5950) / 5),
        _ => None,
    }
}

pub fn format_frequency(frequency: u32) -> String {
    if frequency == 0 {
        return "-".to_string();
    }
    match channel_for_frequency(frequency) {
        Some(ch) => format!("{} MHz ({}, ch {})", frequency, band_label(frequency), ch),
        None => format!("{} MHz", frequency),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WifiNetwork {
    pub ssid: Vec<u8>,
    pub name: String,
    pub bssid: String,
    pub strength: u8,
    pub security: SecurityKind,
    pub frequency: u32,
    pub max_bitrate: u32,
    pub saved_uuid: Option<String>,
    pub in_range: bool,
    pub active: bool,
    pub ap_path: Option<String>,
    pub device_path: Option<String>,
}

impl WifiNetwork {
    pub fn selection_key(&self) -> String {
        self.name.clone()
    }

    /// 0..=4 signal bars, or None for an out-of-range saved profile.
    pub fn signal_level(&self) -> Option<u8> {
        if !self.in_range {
            return None;
        }
        Some(match self.strength {
            0..=20 => 1,
            21..=40 => 2,
            41..=60 => 3,
            61..=80 => 4,
            _ => 5,
        })
    }

    pub fn signal_text(&self) -> String {
        if !self.in_range {
            return "out of range".to_string();
        }
        format!("{}%", self.strength)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Connectivity {
    #[default]
    Unknown,
    None,
    Portal,
    Limited,
    Full,
}

impl Connectivity {
    pub fn from_nm(code: u32) -> Self {
        match code {
            1 => Self::None,
            2 => Self::Portal,
            3 => Self::Limited,
            4 => Self::Full,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::None => "no internet",
            Self::Portal => "captive portal",
            Self::Limited => "limited",
            Self::Full => "online",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWifi {
    pub ssid: String,
    pub uuid: Option<String>,
    pub ipv4: Option<String>,
    pub gateway: Option<String>,
    pub active_connection_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotspotState {
    pub ssid: String,
    pub active_connection_path: String,
    pub settings_path: Option<String>,
    pub uuid: Option<String>,
}

impl HotspotState {
    pub fn selection_key(&self) -> String {
        self.ssid.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct WifiState {
    pub available: bool,
    pub error: Option<String>,
    pub enabled: bool,
    pub hardware_enabled: bool,
    pub scanning: bool,
    pub connectivity: Connectivity,
    pub device_path: Option<String>,
    pub device_interface: Option<String>,
    pub device_state: String,
    pub networks: Vec<WifiNetwork>,
    pub active: Option<ActiveWifi>,
    pub hotspot: Option<HotspotState>,
}

impl WifiState {
    pub fn sort_networks(&mut self) {
        self.networks.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.in_range.cmp(&a.in_range))
                .then_with(|| b.strength.cmp(&a.strength))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    pub path: String,
    pub address: String,
    pub name: String,
    pub alias: String,
    pub paired: bool,
    pub bonded: bool,
    pub trusted: bool,
    pub connected: bool,
    pub rssi: Option<i16>,
    pub battery: Option<u8>,
    pub icon: Option<String>,
    pub uuids: Vec<String>,
    pub adapter: String,
}

impl BtDevice {
    pub fn display_name(&self) -> String {
        let chosen = if !self.alias.is_empty() {
            &self.alias
        } else if !self.name.is_empty() {
            &self.name
        } else {
            &self.address
        };
        sanitize_label(chosen)
    }

    pub fn is_known(&self) -> bool {
        self.paired || self.bonded
    }

    pub fn selection_key(&self) -> String {
        self.path.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct BluetoothState {
    pub available: bool,
    pub error: Option<String>,
    pub enabled: bool,
    pub discovering: bool,
    pub adapter_path: Option<String>,
    pub adapter_name: String,
    pub adapter_address: String,
    pub devices: Vec<BtDevice>,
}

impl BluetoothState {
    pub fn sort_devices(&mut self) {
        self.devices.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| b.is_known().cmp(&a.is_known()))
                .then_with(|| {
                    a.display_name()
                        .to_lowercase()
                        .cmp(&b.display_name().to_lowercase())
                })
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioProfile {
    pub name: String,
    pub description: String,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCard {
    pub name: String,
    pub address: String,
    pub description: String,
    pub active_profile: String,
    pub profiles: Vec<AudioProfile>,
}

impl AudioCard {
    pub fn find_by_address<'a>(cards: &'a [AudioCard], address: &str) -> Option<&'a AudioCard> {
        let wanted = address.to_uppercase();
        cards
            .iter()
            .find(|c| c.address.eq_ignore_ascii_case(&wanted))
    }
}

#[derive(Debug, Clone, Default)]
pub struct AudioState {
    pub available: bool,
    pub error: Option<String>,
    pub cards: Vec<AudioCard>,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub wifi: WifiState,
    pub bluetooth: BluetoothState,
    pub audio: AudioState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotspotBand {
    Bg,
    A,
}

impl HotspotBand {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bg => "2.4 GHz",
            Self::A => "5 GHz",
        }
    }

    pub fn nm_band(self) -> &'static str {
        match self {
            Self::Bg => "bg",
            Self::A => "a",
        }
    }

    pub fn channel(self) -> u32 {
        match self {
            Self::Bg => 6,
            Self::A => 36,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Bg => Self::A,
            Self::A => Self::Bg,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotspotRequest {
    pub ssid: Vec<u8>,
    pub password: String,
    pub band: HotspotBand,
}

/// Friendly names for a handful of common Bluetooth service UUIDs.
pub fn friendly_uuid(uuid: &str) -> String {
    let lower = uuid.to_ascii_lowercase();
    let known = match lower.as_str() {
        "0000110b-0000-1000-8000-00805f9b34fb" => "Audio Sink",
        "0000110a-0000-1000-8000-00805f9b34fb" => "Audio Source",
        "0000110e-0000-1000-8000-00805f9b34fb" => "AVRCP",
        "0000110c-0000-1000-8000-00805f9b34fb" => "Remote Control",
        "0000111e-0000-1000-8000-00805f9b34fb" => "Hands-Free",
        "0000111f-0000-1000-8000-00805f9b34fb" => "Hands-Free Audio Gateway",
        "00001108-0000-1000-8000-00805f9b34fb" => "Headset",
        "00001112-0000-1000-8000-00805f9b34fb" => "Headset Audio Gateway",
        "00001124-0000-1000-8000-00805f9b34fb" => "HID",
        "00001812-0000-1000-8000-00805f9b34fb" => "HID over GATT",
        "00001115-0000-1000-8000-00805f9b34fb" => "PAN",
        "00001116-0000-1000-8000-00805f9b34fb" => "PAN",
        "00001104-0000-1000-8000-00805f9b34fb" => "SAP",
        "00001105-0000-1000-8000-00805f9b34fb" => "Telephony",
        "00001132-0000-1000-8000-00805f9b34fb" => "Message Access",
        "0000112d-0000-1000-8000-00805f9b34fb" => "SIM Access",
        _ => return uuid.to_string(),
    };
    format!("{} ({})", known, short_uuid(&lower))
}

fn short_uuid(uuid: &str) -> &str {
    uuid.get(4..8).unwrap_or(uuid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_classification_covers_common_aps() {
        assert_eq!(classify_security(0, 0, 0), SecurityKind::Open);
        assert_eq!(classify_security(1, 0, 0), SecurityKind::Wep);
        assert_eq!(
            classify_security(1, AP_SEC_KEY_MGMT_PSK, AP_SEC_KEY_MGMT_PSK),
            SecurityKind::Wpa2Psk
        );
        assert_eq!(
            classify_security(1, AP_SEC_KEY_MGMT_PSK, 0),
            SecurityKind::WpaPsk
        );
        assert_eq!(
            classify_security(1, 0, AP_SEC_KEY_MGMT_SAE),
            SecurityKind::Wpa3Sae
        );
        assert_eq!(
            classify_security(
                1,
                AP_SEC_KEY_MGMT_PSK,
                AP_SEC_KEY_MGMT_PSK | AP_SEC_KEY_MGMT_SAE
            ),
            SecurityKind::Wpa2Wpa3
        );
        assert_eq!(
            classify_security(1, 0, AP_SEC_KEY_MGMT_802_1X),
            SecurityKind::Enterprise
        );
        assert_eq!(
            classify_security(1, 0, AP_SEC_KEY_MGMT_OWE),
            SecurityKind::Open
        );
    }

    #[test]
    fn labels_are_sanitized() {
        assert_eq!(sanitize_label("evil\x1b[31m"), "evil?[31m");
        assert_eq!(display_bytes(&[]), "(hidden)");
        assert_eq!(display_bytes(b"caf\xc3\xa9"), "café");
        assert_eq!(display_bytes(b"bad\xffname"), "bad\u{fffd}name");
    }

    #[test]
    fn frequency_helpers() {
        assert_eq!(channel_for_frequency(2412), Some(1));
        assert_eq!(channel_for_frequency(5180), Some(36));
        assert_eq!(channel_for_frequency(5955), Some(1));
        assert_eq!(band_label(2412), "2.4 GHz");
        assert_eq!(band_label(5180), "5 GHz");
        assert_eq!(format_frequency(0), "-");
    }

    #[test]
    fn uuid_friendly_names() {
        assert!(friendly_uuid("0000110b-0000-1000-8000-00805f9b34fb").contains("Audio Sink"));
        assert_eq!(friendly_uuid("1234"), "1234");
    }
}
