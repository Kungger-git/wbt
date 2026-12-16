//! Bluetooth audio-profile discovery and switching through `pactl`.
//!
//! BlueZ 5 no longer exposes audio profiles over D-Bus; PipeWire (via
//! pipewire-pulse) and PulseAudio expose them as cards through pactl. If pactl
//! is missing or the daemon is not running, wbt simply hides audio profiles.

use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;
use tokio::process::Command;

use crate::backend::{BackendError, BackendResult};
use crate::model::{AudioCard, AudioProfile, AudioState};

#[derive(Debug, Deserialize)]
struct RawCard {
    #[serde(default)]
    name: String,
    #[serde(default)]
    active_profile: Option<String>,
    #[serde(default)]
    profiles: HashMap<String, serde_json::Value>,
    #[serde(default)]
    properties: HashMap<String, serde_json::Value>,
}

fn value_as_string(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn value_as_bool(value: &serde_json::Value) -> Option<bool> {
    match value {
        serde_json::Value::Bool(b) => Some(*b),
        serde_json::Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "yes" | "true" | "1" => Some(true),
            "no" | "false" | "0" => Some(false),
            _ => None,
        },
        serde_json::Value::Number(n) => n.as_i64().map(|v| v != 0),
        _ => None,
    }
}

fn address_from_card(card: &RawCard) -> Option<String> {
    if let Some(addr) = card
        .properties
        .get("api.bluez5.address")
        .and_then(value_as_string)
    {
        return Some(addr.to_uppercase());
    }
    // Fall back to names like bluez_card.AA_BB_CC_DD_EE_FF.
    let suffix = card.name.strip_prefix("bluez_card.")?;
    if suffix.len() == 17 && suffix.contains('_') {
        return Some(suffix.replace('_', ":").to_uppercase());
    }
    None
}

pub fn parse_cards_json(json: &str) -> Result<Vec<AudioCard>, String> {
    let raw: Vec<RawCard> =
        serde_json::from_str(json).map_err(|e| format!("cannot parse pactl JSON: {}", e))?;
    let mut cards = Vec::new();
    for card in raw {
        let is_bluetooth = card
            .properties
            .get("device.bus")
            .and_then(value_as_string)
            .map(|s| s.eq_ignore_ascii_case("bluetooth"))
            .unwrap_or(false)
            || card.name.starts_with("bluez_card.");
        if !is_bluetooth {
            continue;
        }
        let Some(address) = address_from_card(&card) else {
            continue;
        };
        let description = card
            .properties
            .get("device.description")
            .and_then(value_as_string)
            .unwrap_or_else(|| card.name.clone());
        let mut profiles: Vec<AudioProfile> = card
            .profiles
            .iter()
            .map(|(name, value)| {
                let description = value
                    .get("description")
                    .and_then(value_as_string)
                    .unwrap_or_else(|| name.clone());
                let available = value
                    .get("available")
                    .and_then(value_as_bool)
                    .unwrap_or(true);
                AudioProfile {
                    name: name.clone(),
                    description,
                    available,
                }
            })
            .collect();
        profiles.sort_by(|a, b| {
            b.available.cmp(&a.available).then_with(|| {
                a.description
                    .to_lowercase()
                    .cmp(&b.description.to_lowercase())
            })
        });
        cards.push(AudioCard {
            name: card.name,
            address,
            description,
            active_profile: card.active_profile.unwrap_or_default(),
            profiles,
        });
    }
    Ok(cards)
}

fn output_error(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("unknown error");
    let cleaned: String = line.chars().filter(|c| !c.is_control()).collect();
    cleaned
}

pub async fn fetch_audio_state() -> AudioState {
    let output = match Command::new("pactl")
        .args(["-f", "json", "list", "cards"])
        .kill_on_drop(true)
        .output()
        .await
    {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return AudioState {
                available: false,
                error: Some("pactl not found (PipeWire/PulseAudio tooling unavailable)".into()),
                cards: Vec::new(),
            }
        }
        Err(e) => {
            return AudioState {
                available: false,
                error: Some(format!("cannot run pactl: {}", e)),
                cards: Vec::new(),
            }
        }
    };

    if !output.status.success() {
        return AudioState {
            available: false,
            error: Some(format!("pactl failed: {}", output_error(&output.stderr))),
            cards: Vec::new(),
        };
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    match parse_cards_json(&stdout) {
        Ok(cards) => AudioState {
            available: true,
            error: None,
            cards,
        },
        Err(e) => AudioState {
            available: false,
            error: Some(e),
            cards: Vec::new(),
        },
    }
}

pub async fn set_audio_profile(card_name: &str, profile: &str) -> BackendResult<()> {
    if card_name.is_empty() || profile.is_empty() {
        return Err(BackendError::Message(
            "audio card and profile must not be empty".to_string(),
        ));
    }
    let fut = Command::new("pactl")
        .args(["set-card-profile", card_name, profile])
        .kill_on_drop(true)
        .output();
    let output = match tokio::time::timeout(Duration::from_secs(8), fut).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(BackendError::Message(format!("cannot run pactl: {}", e))),
        Err(_) => {
            return Err(BackendError::Message(
                "pactl timed out while switching profile".to_string(),
            ))
        }
    };
    if output.status.success() {
        Ok(())
    } else {
        Err(BackendError::Message(format!(
            "cannot switch audio profile: {}",
            output_error(&output.stderr)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"[
      {
        "index": 42,
        "name": "bluez_card.AA_BB_CC_DD_EE_FF",
        "driver": "module-bluez5-device.c",
        "active_profile": "a2dp-sink",
        "profiles": {
          "a2dp-sink": {"description": "High Fidelity Playback (A2DP Sink)", "available": true},
          "headset-head-unit": {"description": "Headset Head Unit (HSP/HFP)", "available": true},
          "off": {"description": "Off", "available": true}
        },
        "properties": {
          "device.bus": "bluetooth",
          "device.description": "WH-1000XM5",
          "api.bluez5.address": "AA:BB:CC:DD:EE:FF"
        }
      },
      {
        "index": 1,
        "name": "alsa_card.pci-0000_00_1f.3",
        "active_profile": "output:analog-stereo",
        "profiles": {},
        "properties": {"device.bus": "pci"}
      }
    ]"#;

    #[test]
    fn parses_and_filters_bluetooth_cards() {
        let cards = parse_cards_json(FIXTURE).unwrap();
        assert_eq!(cards.len(), 1);
        let card = &cards[0];
        assert_eq!(card.address, "AA:BB:CC:DD:EE:FF");
        assert_eq!(card.description, "WH-1000XM5");
        assert_eq!(card.active_profile, "a2dp-sink");
        assert_eq!(card.profiles.len(), 3);
        assert!(card.profiles.iter().any(|p| p.name == "a2dp-sink"));
    }

    #[test]
    fn derives_address_from_card_name() {
        let json = r#"[{"name":"bluez_card.11_22_33_44_55_66","profiles":{},"properties":{}}]"#;
        let cards = parse_cards_json(json).unwrap();
        assert_eq!(cards[0].address, "11:22:33:44:55:66");
    }

    #[test]
    fn rejects_invalid_json() {
        assert!(parse_cards_json("not json").is_err());
    }
}
