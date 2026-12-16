//! Theme presets. The no-color preset uses only attributes (bold, reverse, dim)
//! so wbt remains usable on monochrome terminals and with NO_COLOR.

use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone)]
pub struct Theme {
    pub name: String,
    pub no_color: bool,
    pub accent: Style,
    pub title: Style,
    pub text: Style,
    pub muted: Style,
    pub success: Style,
    pub warning: Style,
    pub error: Style,
    pub border: Style,
    pub border_focus: Style,
    pub selected: Style,
    pub header: Style,
    pub tab_active: Style,
    pub tab_inactive: Style,
    pub modal_border: Style,
    pub key: Style,
    pub detail_label: Style,
    pub bar_filled: Style,
    pub bar_empty: Style,
}

impl Theme {
    pub fn from_name(name: &str, force_no_color: bool) -> Self {
        let env_no_color = std::env::var_os("NO_COLOR")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let wanted = name.to_ascii_lowercase();
        if force_no_color || env_no_color || wanted == "no-color" {
            return Self::no_color();
        }
        if wanted == "high-contrast" {
            return Self::high_contrast();
        }
        Self::default_dark()
    }

    fn default_dark() -> Self {
        Self {
            name: "default".to_string(),
            no_color: false,
            accent: Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
            title: Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
            text: Style::default(),
            muted: Style::default().fg(Color::DarkGray),
            success: Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
            warning: Style::default().fg(Color::Yellow),
            error: Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            border: Style::default().fg(Color::DarkGray),
            border_focus: Style::default().fg(Color::Cyan),
            selected: Style::default()
                .bg(Color::Indexed(24))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
            header: Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
            tab_active: Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
            tab_inactive: Style::default().fg(Color::DarkGray),
            modal_border: Style::default().fg(Color::Cyan),
            key: Style::default().fg(Color::Yellow),
            detail_label: Style::default().fg(Color::DarkGray),
            bar_filled: Style::default().fg(Color::Green),
            bar_empty: Style::default().fg(Color::DarkGray),
        }
    }

    fn high_contrast() -> Self {
        Self {
            name: "high-contrast".to_string(),
            no_color: false,
            accent: Style::default()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
            title: Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            text: Style::default().fg(Color::White),
            muted: Style::default().fg(Color::Gray),
            success: Style::default()
                .fg(Color::LightGreen)
                .add_modifier(Modifier::BOLD),
            warning: Style::default()
                .fg(Color::LightYellow)
                .add_modifier(Modifier::BOLD),
            error: Style::default()
                .fg(Color::LightRed)
                .add_modifier(Modifier::BOLD),
            border: Style::default().fg(Color::White),
            border_focus: Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            selected: Style::default()
                .bg(Color::Yellow)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
            header: Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            tab_active: Style::default()
                .bg(Color::Yellow)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
            tab_inactive: Style::default().fg(Color::White),
            modal_border: Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            key: Style::default()
                .fg(Color::LightYellow)
                .add_modifier(Modifier::BOLD),
            detail_label: Style::default().fg(Color::Gray),
            bar_filled: Style::default()
                .fg(Color::LightGreen)
                .add_modifier(Modifier::BOLD),
            bar_empty: Style::default().fg(Color::Gray),
        }
    }

    fn no_color() -> Self {
        let plain = Style::default();
        Self {
            name: "no-color".to_string(),
            no_color: true,
            accent: Style::default().add_modifier(Modifier::BOLD),
            title: Style::default().add_modifier(Modifier::BOLD),
            text: plain,
            muted: Style::default().add_modifier(Modifier::DIM),
            success: Style::default().add_modifier(Modifier::BOLD),
            warning: Style::default().add_modifier(Modifier::BOLD),
            error: Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            border: plain,
            border_focus: Style::default().add_modifier(Modifier::BOLD),
            selected: Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            header: Style::default().add_modifier(Modifier::BOLD),
            tab_active: Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            tab_inactive: Style::default().add_modifier(Modifier::DIM),
            modal_border: Style::default().add_modifier(Modifier::BOLD),
            key: Style::default().add_modifier(Modifier::BOLD),
            detail_label: Style::default().add_modifier(Modifier::DIM),
            bar_filled: Style::default().add_modifier(Modifier::BOLD),
            bar_empty: Style::default().add_modifier(Modifier::DIM),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_are_selected_by_name() {
        let t = Theme::from_name("high-contrast", false);
        assert_eq!(t.name, "high-contrast");
        assert!(!t.no_color);
        let n = Theme::from_name("no-color", false);
        assert!(n.no_color);
        // Forced no-color always wins.
        let forced = Theme::from_name("default", true);
        assert_eq!(forced.name, "no-color");
    }
}
