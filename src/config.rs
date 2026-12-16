//! User configuration loaded from `~/.config/wbt/config.toml`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: GeneralConfig,
    pub theme: ThemeConfig,
    pub keys: KeysConfig,
    pub privileges: PrivilegesConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// How long Bluetooth discovery keeps running after a rescan.
    pub scan_timeout_secs: u64,
    /// How often snapshots are refreshed in the background.
    pub refresh_interval_ms: u64,
    /// Enable mouse clicks and scrolling.
    pub mouse: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            scan_timeout_secs: 10,
            refresh_interval_ms: 2000,
            mouse: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub name: String,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            name: "default".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PrivilegesConfig {
    /// Try the narrow sudo helper when D-Bus returns an authorization error.
    pub sudo_fallback: bool,
}

impl Default for PrivilegesConfig {
    fn default() -> Self {
        Self {
            sudo_fallback: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct KeysConfig {
    pub quit: String,
    pub quit_alt: String,
    pub help: String,
    pub tab_next: String,
    pub tab_wifi: String,
    pub tab_bluetooth: String,
    pub rescan: String,
    pub filter: String,
    pub up: String,
    pub down: String,
    pub page_up: String,
    pub page_down: String,
    pub top: String,
    pub bottom: String,
    pub primary: String,
    pub disconnect: String,
    pub forget: String,
    pub pair: String,
    pub trust: String,
    pub toggle_radio: String,
    pub hotspot: String,
    pub audio: String,
    pub toggle_details: String,
}

impl Default for KeysConfig {
    fn default() -> Self {
        Self {
            quit: "q".into(),
            quit_alt: "ctrl+c".into(),
            help: "?".into(),
            tab_next: "tab".into(),
            tab_wifi: "1".into(),
            tab_bluetooth: "2".into(),
            rescan: "r".into(),
            filter: "/".into(),
            up: "k".into(),
            down: "j".into(),
            page_up: "ctrl+u".into(),
            page_down: "ctrl+d".into(),
            top: "g".into(),
            bottom: "G".into(),
            primary: "enter".into(),
            disconnect: "d".into(),
            forget: "f".into(),
            pair: "p".into(),
            trust: "t".into(),
            toggle_radio: "space".into(),
            hotspot: "h".into(),
            audio: "a".into(),
            toggle_details: "i".into(),
        }
    }
}

impl Config {
    pub fn load(path: &Path, explicit: bool) -> Result<Self, String> {
        if !path.exists() {
            if explicit {
                return Err(format!("config file not found: {}", path.display()));
            }
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
        let cfg: Config = toml::from_str(&text)
            .map_err(|e| format!("invalid config {}: {}", path.display(), e))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<(), String> {
        let theme = self.theme.name.to_ascii_lowercase();
        if !matches!(theme.as_str(), "default" | "high-contrast" | "no-color") {
            return Err(format!(
                "theme.name must be one of default, high-contrast, no-color (got '{}')",
                self.theme.name
            ));
        }
        if !(3..=60).contains(&self.general.scan_timeout_secs) {
            return Err("general.scan_timeout_secs must be between 3 and 60".to_string());
        }
        if !(500..=60_000).contains(&self.general.refresh_interval_ms) {
            return Err("general.refresh_interval_ms must be between 500 and 60000".to_string());
        }
        Ok(())
    }
}

pub fn home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "HOME is not set".to_string())
}

pub fn resolve_config_path(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return Ok(path);
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("wbt").join("config.toml"));
    }
    Ok(home_dir()?.join(".config").join("wbt").join("config.toml"))
}

pub fn state_log_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("wbt").join("wbt.log"));
    }
    home_dir().ok().map(|h| h.join(".local/state/wbt/wbt.log"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn parses_partial_config_with_defaults() {
        let cfg: Config = toml::from_str(
            r#"
            [general]
            refresh_interval_ms = 1000
            [theme]
            name = "high-contrast"
            [keys]
            quit = "x"
            "#,
        )
        .unwrap();
        cfg.validate().unwrap();
        assert_eq!(cfg.general.refresh_interval_ms, 1000);
        assert_eq!(cfg.general.scan_timeout_secs, 10);
        assert_eq!(cfg.theme.name, "high-contrast");
        assert_eq!(cfg.keys.quit, "x");
        assert_eq!(cfg.keys.help, "?");
    }

    #[test]
    fn rejects_bad_values() {
        let mut cfg = Config::default();
        cfg.theme.name = "neon".into();
        assert!(cfg.validate().is_err());

        let mut cfg = Config::default();
        cfg.general.scan_timeout_secs = 0;
        assert!(cfg.validate().is_err());
    }
}
