//! Configurable key bindings.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::KeysConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

impl KeyChord {
    pub fn from_event(event: KeyEvent) -> Self {
        match event.code {
            KeyCode::Char(c) => Self {
                code: KeyCode::Char(c),
                // Shift is already reflected in the character itself. Ignore it
                // so "?" and uppercase letters match regardless of terminal.
                mods: event.modifiers & (KeyModifiers::CONTROL | KeyModifiers::ALT),
            },
            KeyCode::BackTab => Self {
                code: KeyCode::BackTab,
                mods: event.modifiers
                    & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT),
            },
            code => Self {
                code,
                mods: event.modifiers
                    & (KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT),
            },
        }
    }
}

pub fn parse_key(spec: &str) -> Result<KeyChord, String> {
    let raw = spec.trim();
    if raw.is_empty() {
        return Err("empty key binding".to_string());
    }

    let parts: Vec<&str> = raw.split('+').collect();
    let mut mods = KeyModifiers::empty();
    let mut shift = false;
    let mut key_part = "";
    for (idx, part) in parts.iter().enumerate() {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("invalid key binding '{}'", spec));
        }
        if idx + 1 < parts.len() {
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods |= KeyModifiers::CONTROL,
                "alt" | "option" | "meta" => mods |= KeyModifiers::ALT,
                "shift" => shift = true,
                _ => return Err(format!("unknown modifier '{}' in '{}'", token, spec)),
            }
        } else {
            key_part = token;
        }
    }

    let lower = key_part.to_ascii_lowercase();
    let named = match lower.as_str() {
        "space" => Some(KeyCode::Char(' ')),
        "enter" | "return" => Some(KeyCode::Enter),
        "esc" | "escape" => Some(KeyCode::Esc),
        "tab" => Some(KeyCode::Tab),
        "backtab" => Some(KeyCode::BackTab),
        "backspace" => Some(KeyCode::Backspace),
        "delete" | "del" => Some(KeyCode::Delete),
        "insert" => Some(KeyCode::Insert),
        "home" => Some(KeyCode::Home),
        "end" => Some(KeyCode::End),
        "pageup" | "pgup" => Some(KeyCode::PageUp),
        "pagedown" | "pgdn" => Some(KeyCode::PageDown),
        "up" => Some(KeyCode::Up),
        "down" => Some(KeyCode::Down),
        "left" => Some(KeyCode::Left),
        "right" => Some(KeyCode::Right),
        "f1" => Some(KeyCode::F(1)),
        "f2" => Some(KeyCode::F(2)),
        "f3" => Some(KeyCode::F(3)),
        "f4" => Some(KeyCode::F(4)),
        "f5" => Some(KeyCode::F(5)),
        "f6" => Some(KeyCode::F(6)),
        "f7" => Some(KeyCode::F(7)),
        "f8" => Some(KeyCode::F(8)),
        "f9" => Some(KeyCode::F(9)),
        "f10" => Some(KeyCode::F(10)),
        "f11" => Some(KeyCode::F(11)),
        "f12" => Some(KeyCode::F(12)),
        _ => None,
    };

    if let Some(code) = named {
        if code == KeyCode::Tab && shift {
            return Ok(KeyChord {
                code: KeyCode::BackTab,
                mods: mods | KeyModifiers::SHIFT,
            });
        }
        if code == KeyCode::BackTab {
            return Ok(KeyChord {
                code,
                mods: mods | KeyModifiers::SHIFT,
            });
        }
        return Ok(KeyChord { code, mods });
    }

    let mut chars = key_part.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => {
            let c = if shift && c.is_ascii_alphabetic() {
                c.to_ascii_uppercase()
            } else {
                c
            };
            // Shift is part of the character code; do not keep it as a modifier.
            Ok(KeyChord {
                code: KeyCode::Char(c),
                mods: mods & (KeyModifiers::CONTROL | KeyModifiers::ALT),
            })
        }
        _ => Err(format!(
            "unknown key '{}' (use a single character or a name like enter, esc, tab, f1)",
            key_part
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Quit,
    Help,
    TabNext,
    TabWifi,
    TabBluetooth,
    Rescan,
    Filter,
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
    Primary,
    Disconnect,
    Forget,
    Pair,
    Trust,
    ToggleRadio,
    Hotspot,
    Audio,
    ToggleDetails,
}

#[derive(Debug, Clone)]
pub struct Keymap {
    entries: Vec<(KeyChord, Action)>,
}

impl Keymap {
    pub fn from_config(cfg: &KeysConfig) -> Result<Self, String> {
        let pairs: [(&str, &str, Action); 23] = [
            ("quit", &cfg.quit, Action::Quit),
            ("help", &cfg.help, Action::Help),
            ("tab_next", &cfg.tab_next, Action::TabNext),
            ("tab_wifi", &cfg.tab_wifi, Action::TabWifi),
            ("tab_bluetooth", &cfg.tab_bluetooth, Action::TabBluetooth),
            ("rescan", &cfg.rescan, Action::Rescan),
            ("filter", &cfg.filter, Action::Filter),
            ("up", &cfg.up, Action::Up),
            ("down", &cfg.down, Action::Down),
            ("page_up", &cfg.page_up, Action::PageUp),
            ("page_down", &cfg.page_down, Action::PageDown),
            ("top", &cfg.top, Action::Top),
            ("bottom", &cfg.bottom, Action::Bottom),
            ("primary", &cfg.primary, Action::Primary),
            ("disconnect", &cfg.disconnect, Action::Disconnect),
            ("forget", &cfg.forget, Action::Forget),
            ("pair", &cfg.pair, Action::Pair),
            ("trust", &cfg.trust, Action::Trust),
            ("toggle_radio", &cfg.toggle_radio, Action::ToggleRadio),
            ("hotspot", &cfg.hotspot, Action::Hotspot),
            ("audio", &cfg.audio, Action::Audio),
            ("toggle_details", &cfg.toggle_details, Action::ToggleDetails),
            ("quit_alt", &cfg.quit_alt, Action::Quit),
        ];

        let mut entries: Vec<(KeyChord, Action)> = Vec::new();
        for (name, spec, action) in pairs {
            let chord = parse_key(spec).map_err(|e| format!("keys.{}: {}", name, e))?;
            if let Some((_, existing)) = entries.iter().find(|(c, _)| *c == chord) {
                if *existing != action {
                    return Err(format!(
                        "keys.{}: '{}' is already bound to {:?}",
                        name, spec, existing
                    ));
                }
            } else {
                entries.push((chord, action));
            }
        }
        Ok(Self { entries })
    }

    pub fn action_for(&self, chord: KeyChord) -> Option<Action> {
        self.entries
            .iter()
            .find(|(c, _)| *c == chord)
            .map(|(_, a)| *a)
    }

    /// Arrow keys and Home/End always work as navigation in addition to the
    /// configurable vi-style bindings.
    pub fn nav_fallback(code: KeyCode) -> Option<Action> {
        match code {
            KeyCode::Up => Some(Action::Up),
            KeyCode::Down => Some(Action::Down),
            KeyCode::Left => Some(Action::PageUp),
            KeyCode::Right => Some(Action::PageDown),
            KeyCode::Home => Some(Action::Top),
            KeyCode::End => Some(Action::Bottom),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventState;

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: mods,
            kind: crossterm::event::KeyEventKind::Press,
            state: KeyEventState::empty(),
        }
    }

    #[test]
    fn parses_simple_and_named_keys() {
        assert_eq!(parse_key("q").unwrap().code, KeyCode::Char('q'));
        assert_eq!(parse_key("G").unwrap().code, KeyCode::Char('G'));
        assert_eq!(parse_key("space").unwrap().code, KeyCode::Char(' '));
        assert_eq!(parse_key("enter").unwrap().code, KeyCode::Enter);
        assert_eq!(
            parse_key("ctrl+c").unwrap(),
            KeyChord {
                code: KeyCode::Char('c'),
                mods: KeyModifiers::CONTROL
            }
        );
        assert_eq!(parse_key("shift+tab").unwrap().code, KeyCode::BackTab);
        assert_eq!(parse_key("f5").unwrap().code, KeyCode::F(5));
        assert!(parse_key("nope").is_err());
        assert!(parse_key("hyper+x").is_err());
    }

    #[test]
    fn event_matching_ignores_shift_for_punctuation() {
        let question = parse_key("?").unwrap();
        let event = ev(KeyCode::Char('?'), KeyModifiers::SHIFT);
        assert_eq!(KeyChord::from_event(event), question);

        let lowercase_g = parse_key("g").unwrap();
        let uppercase_g = parse_key("G").unwrap();
        assert_ne!(lowercase_g, uppercase_g);
        assert_eq!(
            KeyChord::from_event(ev(KeyCode::Char('G'), KeyModifiers::SHIFT)),
            uppercase_g
        );
    }

    #[test]
    fn default_keymap_has_no_conflicts() {
        let km = Keymap::from_config(&KeysConfig::default()).unwrap();
        assert_eq!(km.action_for(parse_key("q").unwrap()), Some(Action::Quit));
        assert_eq!(km.action_for(parse_key("G").unwrap()), Some(Action::Bottom));
    }

    #[test]
    fn detects_conflicting_bindings() {
        let cfg = KeysConfig {
            quit: "x".into(),
            help: "x".into(),
            ..Default::default()
        };
        assert!(Keymap::from_config(&cfg).is_err());
    }
}
