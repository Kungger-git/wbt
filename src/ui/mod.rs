//! Ratatui rendering and the terminal event loop.

pub mod theme;

use std::io::{self, Stdout};
use std::time::Duration;

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event as CrosstermEvent};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use tokio::sync::mpsc::UnboundedReceiver;
use unicode_width::UnicodeWidthStr;

use crate::app::{App, AppEvent, Modal, StatusKind, Tab};
use crate::backend::PairingMessage;
use crate::model::{
    band_label, format_frequency, friendly_uuid, sanitize_label, AudioCard, BtDevice, Connectivity,
    WifiNetwork,
};
use crate::ui::theme::Theme;

// ---------------------------------------------------------------------------
// Terminal lifecycle

pub fn init_terminal(mouse: bool) -> io::Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    if mouse {
        execute!(stdout, EnableMouseCapture)?;
    }
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;
    Ok(terminal)
}

pub fn restore_terminal(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    mouse: bool,
) -> io::Result<()> {
    disable_raw_mode()?;
    if mouse {
        let _ = execute!(terminal.backend_mut(), DisableMouseCapture);
    }
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()
}

pub fn install_panic_hook(mouse: bool) {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        if mouse {
            let _ = execute!(io::stdout(), DisableMouseCapture);
        }
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        original(info);
    }));
}

/// Run the TUI event loop. The caller owns the backend refresh task and passes
/// the receiving ends of the app and pairing channels.
pub async fn run_tui(
    mut app: App,
    mut event_rx: UnboundedReceiver<AppEvent>,
    mut prompt_rx: UnboundedReceiver<PairingMessage>,
) -> io::Result<()> {
    let mouse = app.config.general.mouse;
    install_panic_hook(mouse);
    let mut terminal = init_terminal(mouse)?;

    let (term_tx, mut term_rx) = tokio::sync::mpsc::unbounded_channel::<CrosstermEvent>();
    std::thread::spawn(move || loop {
        match event::poll(Duration::from_millis(100)) {
            Ok(true) => match event::read() {
                Ok(ev) => {
                    if term_tx.send(ev).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            },
            Ok(false) => {}
            Err(_) => break,
        }
    });

    let mut ticker = tokio::time::interval(Duration::from_millis(200));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let result = async {
        loop {
            terminal
                .draw(|frame| render(frame, &mut app))
                .map_err(io::Error::other)?;
            if app.should_quit {
                break;
            }
            tokio::select! {
                maybe = term_rx.recv() => {
                    match maybe {
                        Some(CrosstermEvent::Key(k)) => app.handle_key(k),
                        Some(CrosstermEvent::Mouse(m)) => app.handle_mouse(m),
                        Some(_) => {}
                        None => break,
                    }
                }
                Some(ev) = event_rx.recv() => app.handle_app_event(ev),
                Some(msg) = prompt_rx.recv() => app.handle_pairing_message(msg),
                _ = ticker.tick() => app.on_tick(),
            }
        }
        Ok::<(), io::Error>(())
    }
    .await;

    let restore = restore_terminal(&mut terminal, mouse);
    result.and(restore)
}

// ---------------------------------------------------------------------------
// Rendering entry point

pub fn render(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = app.theme.clone();
    let show_filter = app.filter_mode || !app.current_filter().is_empty();

    let mut constraints = vec![Constraint::Length(1), Constraint::Length(1)];
    if show_filter {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Min(3));
    constraints.push(Constraint::Length(1));
    constraints.push(Constraint::Length(1));
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);
    let mut idx = 0;
    let header_area = chunks[idx];
    idx += 1;
    let tabs_area = chunks[idx];
    idx += 1;
    let filter_area = if show_filter {
        let a = chunks[idx];
        idx += 1;
        Some(a)
    } else {
        None
    };
    let main_area = chunks[idx];
    idx += 1;
    let status_area = chunks[idx];
    idx += 1;
    let footer_area = chunks[idx];

    render_header(frame, header_area, app, &theme);
    render_tabs(frame, tabs_area, app, &theme);
    if let Some(area) = filter_area {
        render_filter_bar(frame, area, app, &theme);
    }
    render_main(frame, main_area, app, &theme);
    render_status(frame, status_area, app, &theme);
    render_footer(frame, footer_area, app, &theme);

    if app.modal.is_some() {
        render_modal(frame, area, app, &theme);
    }
}

// ---------------------------------------------------------------------------
// Header / tabs / footer

fn state_dot(enabled: bool) -> &'static str {
    if enabled {
        "●"
    } else {
        "○"
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let mut spans: Vec<Span<'static>> = Vec::new();
    spans.push(Span::styled(" wbt ", theme.tab_active));
    spans.push(Span::raw("  "));

    // Wi-Fi summary
    if !app.snapshot_loaded {
        spans.push(Span::styled("Wi-Fi …", theme.muted));
    } else if !app.wifi.available {
        spans.push(Span::styled("Wi-Fi unavailable", theme.error));
    } else {
        let style = if app.wifi.enabled {
            theme.success
        } else {
            theme.muted
        };
        spans.push(Span::styled(
            format!(
                "Wi-Fi {} {}",
                state_dot(app.wifi.enabled),
                if app.wifi.enabled { "on" } else { "off" }
            ),
            style,
        ));
    }
    spans.push(Span::styled("  │  ", theme.border));

    // Bluetooth summary
    if !app.snapshot_loaded {
        spans.push(Span::styled("Bluetooth …", theme.muted));
    } else if !app.bluetooth.available {
        spans.push(Span::styled("Bluetooth unavailable", theme.error));
    } else if app.bluetooth.adapter_path.is_none() {
        spans.push(Span::styled("Bluetooth: no adapter", theme.warning));
    } else {
        let style = if app.bluetooth.enabled {
            theme.success
        } else {
            theme.muted
        };
        let label = if !app.bluetooth.enabled {
            "off".to_string()
        } else if app.bluetooth.discovering {
            "discovering".to_string()
        } else {
            "on".to_string()
        };
        spans.push(Span::styled(
            format!("Bluetooth {} {}", state_dot(app.bluetooth.enabled), label),
            style,
        ));
    }
    spans.push(Span::styled("  │  ", theme.border));

    // Connectivity
    if app.wifi.available {
        let (label, style) = match app.wifi.connectivity {
            Connectivity::Full => ("online", theme.success),
            Connectivity::Portal | Connectivity::Limited => ("limited", theme.warning),
            Connectivity::None => ("no internet", theme.muted),
            Connectivity::Unknown => ("unknown", theme.muted),
        };
        spans.push(Span::styled(format!("Internet: {}", label), style));
    } else {
        spans.push(Span::styled("Internet: -", theme.muted));
    }

    if let Some(hotspot) = &app.wifi.hotspot {
        spans.push(Span::styled("  │  ", theme.border));
        spans.push(Span::styled(
            format!("Hotspot: {}", hotspot.ssid),
            theme.warning,
        ));
    }

    let line = Line::from(spans);
    let para = Paragraph::new(line).style(theme.text);
    frame.render_widget(para, area);
}

fn render_tabs(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let wifi_active = app.tab == Tab::Wifi;
    let tabs: [(&str, bool); 2] = [(" 1 Wi-Fi ", wifi_active), (" 2 Bluetooth ", !wifi_active)];
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    let mut x = area.x + 1;
    let mut rects = [Rect::default(); 2];
    for (i, (label, active)) in tabs.iter().enumerate() {
        let w = UnicodeWidthStr::width(*label) as u16;
        rects[i] = Rect::new(x, area.y, w, 1);
        spans.push(Span::styled(
            label.to_string(),
            if *active {
                theme.tab_active
            } else {
                theme.tab_inactive
            },
        ));
        spans.push(Span::raw(" "));
        x = x.saturating_add(w + 1);
    }
    app.hit.tab_wifi = rects[0];
    app.hit.tab_bluetooth = rects[1];
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_filter_bar(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let tab = app.tab.title();
    let cursor = if app.filter_mode { "█" } else { "" };
    let line = Line::from(vec![
        Span::styled(
            format!(" Filter {}: ", tab),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::styled(app.current_filter().to_string(), theme.accent),
        Span::styled(cursor.to_string(), theme.accent),
        if app.filter_mode {
            Span::styled("   (Enter apply, Esc clear)", theme.muted)
        } else {
            Span::raw("")
        },
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn key_hint(theme: &Theme, key: &str, text: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!("[{}]", key), theme.key),
        Span::raw(format!(" {}  ", text)),
    ]
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    if app.filter_mode {
        for (k, t) in [("Enter", "apply"), ("Esc", "clear"), ("↑/↓", "move")] {
            spans.extend(key_hint(theme, k, t));
        }
    } else {
        match app.tab {
            Tab::Wifi => {
                for (k, t) in [
                    ("Enter", "connect"),
                    ("d", "disconnect"),
                    ("f", "forget"),
                    ("r", "scan"),
                    ("h", "hotspot"),
                    ("Space", "radio"),
                    ("/", "filter"),
                    ("?", "help"),
                    ("q", "quit"),
                ] {
                    spans.extend(key_hint(theme, k, t));
                }
            }
            Tab::Bluetooth => {
                for (k, t) in [
                    ("Enter", "pair/connect"),
                    ("d", "disconnect"),
                    ("p", "pair"),
                    ("t", "trust"),
                    ("f", "remove"),
                    ("a", "audio"),
                    ("r", "scan"),
                    ("Space", "radio"),
                    ("/", "filter"),
                    ("?", "help"),
                    ("q", "quit"),
                ] {
                    spans.extend(key_hint(theme, k, t));
                }
            }
        }
    }
    let para = Paragraph::new(Line::from(spans)).style(theme.muted);
    frame.render_widget(para, area);
}

fn render_status(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let line = if let Some(busy) = &app.busy {
        Line::from(vec![
            Span::styled(format!(" {} ", app.spinner()), theme.warning),
            Span::styled(
                sanitize_label(&busy.label),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::styled("…", theme.warning),
        ])
    } else if let Some(status) = &app.status {
        let style = match status.kind {
            StatusKind::Info => theme.accent,
            StatusKind::Success => theme.success,
            StatusKind::Error => theme.error,
        };
        let prefix = match status.kind {
            StatusKind::Info => "i",
            StatusKind::Success => "✓",
            StatusKind::Error => "!",
        };
        Line::from(vec![
            Span::styled(format!(" {} ", prefix), style),
            Span::styled(sanitize_label(&status.text), style),
        ])
    } else {
        Line::from("")
    };
    frame.render_widget(Paragraph::new(line), area);
}

// ---------------------------------------------------------------------------
// Main area: list + details

fn signal_bars(level: Option<u8>) -> &'static str {
    match level {
        None => "    ",
        Some(1) => "▂   ",
        Some(2) => "▂▄  ",
        Some(3) => "▂▄▆ ",
        Some(_) => "▂▄▆█",
    }
}

fn pad_line(
    spans: Vec<Span<'static>>,
    suffix: Option<Span<'static>>,
    width: usize,
) -> Line<'static> {
    let left_width: usize = spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let suffix_width = suffix
        .as_ref()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .unwrap_or(0);
    if let Some(suffix) = suffix {
        if left_width + suffix_width < width {
            let pad = width - left_width - suffix_width;
            let mut spans = spans;
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(suffix);
            return Line::from(spans);
        }
    }
    Line::from(spans)
}

fn render_main(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let main_chunks: Vec<Rect> = if app.show_details {
        if area.width >= 88 {
            Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Min(36), Constraint::Length(42)])
                .split(area)
                .to_vec()
        } else {
            Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
                .split(area)
                .to_vec()
        }
    } else {
        vec![area]
    };

    let list_area = main_chunks[0];
    render_list(frame, list_area, app, theme);
    if app.show_details {
        if let Some(details_area) = main_chunks.get(1) {
            render_details(frame, *details_area, app, theme);
        }
    }
}

fn render_list(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    let (title, count, line_count) = match app.tab {
        Tab::Wifi => {
            let scanning = if app.is_wifi_scanning() {
                " · scanning"
            } else {
                ""
            };
            (
                format!(" Wi-Fi · {}{} ", app.wifi_indices().len(), scanning),
                app.wifi_indices().len(),
                true,
            )
        }
        Tab::Bluetooth => {
            let scanning = if app.bluetooth.discovering {
                " · discovering"
            } else {
                ""
            };
            (
                format!(" Bluetooth · {}{} ", app.bt_indices().len(), scanning),
                app.bt_indices().len(),
                false,
            )
        }
    };
    let _ = (count, line_count);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme.border_focus)
        .title(Span::styled(title, theme.title))
        .style(theme.text);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    app.hit.list = Rect::default();

    if inner.width == 0 || inner.height == 0 {
        return;
    }
    app.hit.list = inner;

    if app.tab == Tab::Wifi {
        let indices = app.wifi_indices();
        if indices.is_empty() {
            let msg = empty_list_message(
                app.snapshot_loaded,
                app.wifi.available,
                app.wifi.error.as_deref(),
                &app.wifi_filter,
                app.wifi.enabled,
                "networks",
            );
            let style = if app.wifi.error.is_some() && !app.wifi.available {
                theme.error
            } else {
                theme.muted
            };
            let para = Paragraph::new(msg).style(style).wrap(Wrap { trim: false });
            let msg_area = Rect::new(
                inner.x + 1,
                inner.y,
                inner.width.saturating_sub(2),
                inner.height,
            );
            frame.render_widget(para, msg_area);
            return;
        }
        let height = inner.height as usize;
        let offset = app.wifi_selected.saturating_sub(height.saturating_sub(1));
        for (row, &net_idx) in indices.iter().enumerate().skip(offset).take(height) {
            let Some(net) = app.wifi.networks.get(net_idx) else {
                continue;
            };
            let selected = row == app.wifi_selected;
            let line = wifi_row(net, inner.width as usize, selected, theme);
            let row_rect = Rect::new(inner.x, inner.y + (row - offset) as u16, inner.width, 1);
            let para =
                Paragraph::new(line).style(if selected { theme.selected } else { theme.text });
            frame.render_widget(para, row_rect);
        }
    } else {
        let indices = app.bt_indices();
        if indices.is_empty() {
            let msg = empty_list_message(
                app.snapshot_loaded,
                app.bluetooth.available,
                app.bluetooth.error.as_deref(),
                &app.bt_filter,
                app.bluetooth.enabled,
                "devices",
            );
            let style = if app.bluetooth.error.is_some() && !app.bluetooth.available {
                theme.error
            } else {
                theme.muted
            };
            let para = Paragraph::new(msg).style(style).wrap(Wrap { trim: false });
            let msg_area = Rect::new(
                inner.x + 1,
                inner.y,
                inner.width.saturating_sub(2),
                inner.height,
            );
            frame.render_widget(para, msg_area);
            return;
        }
        let height = inner.height as usize;
        let offset = app.bt_selected.saturating_sub(height.saturating_sub(1));
        for (row, &dev_idx) in indices.iter().enumerate().skip(offset).take(height) {
            let Some(dev) = app.bluetooth.devices.get(dev_idx) else {
                continue;
            };
            let selected = row == app.bt_selected;
            let line = bt_row(dev, inner.width as usize, selected, theme);
            let row_rect = Rect::new(inner.x, inner.y + (row - offset) as u16, inner.width, 1);
            let para =
                Paragraph::new(line).style(if selected { theme.selected } else { theme.text });
            frame.render_widget(para, row_rect);
        }
    }
}

fn empty_list_message(
    loaded: bool,
    available: bool,
    error: Option<&str>,
    filter: &str,
    enabled: bool,
    noun: &str,
) -> String {
    if !loaded {
        return "Waiting for first snapshot…".to_string();
    }
    if !available {
        return error
            .map(|e| format!("Unavailable: {}", sanitize_label(e)))
            .unwrap_or_else(|| "Service unavailable".to_string());
    }
    if !enabled {
        return "Radio is off. Press Space to turn it on, or r to rescan.".to_string();
    }
    if !filter.is_empty() {
        return format!(
            "No {} match '{}'. Press / then Esc to clear the filter.",
            noun, filter
        );
    }
    format!("No {} found. Press r to scan.", noun)
}

fn wifi_row(net: &WifiNetwork, width: usize, selected: bool, theme: &Theme) -> Line<'static> {
    let bars = signal_bars(net.signal_level());
    let marker = if net.active {
        "●"
    } else if net.saved_uuid.is_some() {
        "★"
    } else {
        " "
    };
    let lock = if net.security == crate::model::SecurityKind::Open {
        " "
    } else {
        "L"
    };
    let name = net.name.clone();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let bar_style = if selected {
        Style::default()
    } else if net.in_range {
        match net.signal_level().unwrap_or(0) {
            0..=2 => theme.error,
            3 => theme.warning,
            _ => theme.success,
        }
    } else {
        theme.muted
    };
    spans.push(Span::styled(bars.to_string(), bar_style));
    spans.push(Span::raw(" "));
    let marker_style = if selected {
        Style::default()
    } else if net.active {
        theme.success
    } else {
        theme.warning
    };
    spans.push(Span::styled(marker.to_string(), marker_style));
    spans.push(Span::styled(
        lock.to_string(),
        if selected {
            Style::default()
        } else {
            theme.muted
        },
    ));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        name,
        if net.active {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        },
    ));

    let suffix_text = if !net.in_range {
        "saved · out of range".to_string()
    } else if net.active {
        "connected".to_string()
    } else if net.saved_uuid.is_some() {
        format!("saved · {}%", net.strength)
    } else {
        format!("{}%", net.strength)
    };
    let suffix = Span::styled(
        suffix_text,
        if selected {
            Style::default()
        } else {
            theme.muted
        },
    );
    pad_line(spans, Some(suffix), width)
}

fn bt_row(dev: &BtDevice, width: usize, selected: bool, theme: &Theme) -> Line<'static> {
    let marker = if dev.connected {
        "●"
    } else if dev.is_known() {
        "◆"
    } else {
        " "
    };
    let mut spans: Vec<Span<'static>> = Vec::new();
    let marker_style = if selected {
        Style::default()
    } else if dev.connected {
        theme.success
    } else if dev.is_known() {
        theme.accent
    } else {
        theme.muted
    };
    spans.push(Span::styled(marker.to_string(), marker_style));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(
        dev.display_name(),
        if dev.connected {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        },
    ));
    let suffix_text = if dev.connected {
        match dev.battery {
            Some(b) => format!("{}% · connected", b),
            None => "connected".to_string(),
        }
    } else if dev.is_known() {
        if dev.trusted {
            "trusted".to_string()
        } else {
            "paired".to_string()
        }
    } else if let Some(rssi) = dev.rssi {
        format!("{} dBm", rssi)
    } else {
        "new".to_string()
    };
    let suffix = Span::styled(
        suffix_text,
        if selected {
            Style::default()
        } else {
            theme.muted
        },
    );
    pad_line(spans, Some(suffix), width)
}

// ---------------------------------------------------------------------------
// Details pane

fn kv(theme: &Theme, label: &str, value: impl Into<String>) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!(" {:<12}", label), theme.detail_label),
        Span::styled(sanitize_label(&value.into()), theme.text),
    ])
}

fn section(title: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        format!(" {}", title),
        theme.accent.add_modifier(Modifier::BOLD),
    ))
}

fn render_details(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme.border)
        .title(Span::styled(" Details ", theme.title))
        .style(theme.text);
    let lines = match app.tab {
        Tab::Wifi => wifi_details(app, theme),
        Tab::Bluetooth => bt_details(app, theme),
    };
    let para = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false })
        .style(theme.text);
    frame.render_widget(para, area);
}

fn wifi_details(app: &App, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if !app.wifi.available {
        if let Some(err) = &app.wifi.error {
            lines.push(Line::from(Span::styled(
                format!(" {}", sanitize_label(err)),
                theme.error,
            )));
        } else {
            lines.push(Line::from(Span::styled(
                " Waiting for snapshot…",
                theme.muted,
            )));
        }
        return lines;
    }

    let Some(net) = app.selected_wifi() else {
        lines.push(Line::from(Span::styled(
            " Select a network to see details.",
            theme.muted,
        )));
        lines.push(Line::from(""));
        lines.push(section("Adapter", theme));
        if let Some(iface) = &app.wifi.device_interface {
            lines.push(kv(theme, "Interface", iface.clone()));
        }
        lines.push(kv(
            theme,
            "Radio",
            if app.wifi.enabled { "on" } else { "off" },
        ));
        lines.push(kv(
            theme,
            "Hardware",
            if app.wifi.hardware_enabled {
                "enabled"
            } else {
                "blocked"
            },
        ));
        return lines;
    };

    lines.push(Line::from(Span::styled(
        format!(" {}", net.name),
        theme.accent.add_modifier(Modifier::BOLD),
    )));
    let status = if net.active {
        "Connected"
    } else if !net.in_range {
        "Out of range (saved)"
    } else if net.saved_uuid.is_some() {
        "In range (saved)"
    } else {
        "In range"
    };
    lines.push(kv(theme, "Status", status));
    lines.push(kv(
        theme,
        "Signal",
        if net.in_range {
            format!(
                "{}% {}",
                net.strength,
                signal_bars(net.signal_level()).trim_end()
            )
        } else {
            "-".to_string()
        },
    ));
    lines.push(kv(theme, "Security", net.security.label()));
    lines.push(kv(theme, "Frequency", format_frequency(net.frequency)));
    if net.in_range {
        lines.push(kv(theme, "Band", band_label(net.frequency)));
    }
    lines.push(kv(
        theme,
        "BSSID",
        if net.bssid.is_empty() {
            "-"
        } else {
            &net.bssid
        },
    ));
    lines.push(kv(
        theme,
        "Max rate",
        if net.max_bitrate > 0 {
            format!("{} Mbps", net.max_bitrate / 1000)
        } else {
            "-".to_string()
        },
    ));
    lines.push(kv(
        theme,
        "Saved",
        match &net.saved_uuid {
            Some(_) => "yes",
            None => "no",
        },
    ));

    lines.push(Line::from(""));
    lines.push(section("Current connection", theme));
    if let Some(active) = &app.wifi.active {
        lines.push(kv(theme, "SSID", active.ssid.clone()));
        lines.push(kv(
            theme,
            "IPv4",
            active.ipv4.clone().unwrap_or_else(|| "-".into()),
        ));
        lines.push(kv(
            theme,
            "Gateway",
            active.gateway.clone().unwrap_or_else(|| "-".into()),
        ));
    } else {
        lines.push(Line::from(Span::styled(" Not connected", theme.muted)));
    }
    if let Some(hotspot) = &app.wifi.hotspot {
        lines.push(kv(theme, "Hotspot", format!("{} (active)", hotspot.ssid)));
    }

    lines.push(Line::from(""));
    lines.push(section("Adapter", theme));
    lines.push(kv(
        theme,
        "Interface",
        app.wifi
            .device_interface
            .clone()
            .unwrap_or_else(|| "-".to_string()),
    ));
    lines.push(kv(theme, "State", app.wifi.device_state.clone()));
    lines.push(kv(
        theme,
        "Radio",
        if app.wifi.enabled { "on" } else { "off" },
    ));
    lines.push(kv(theme, "Internet", app.wifi.connectivity.label()));
    lines
}

fn bt_details(app: &App, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if !app.bluetooth.available {
        if let Some(err) = &app.bluetooth.error {
            lines.push(Line::from(Span::styled(
                format!(" {}", sanitize_label(err)),
                theme.error,
            )));
        } else {
            lines.push(Line::from(Span::styled(
                " Waiting for snapshot…",
                theme.muted,
            )));
        }
        return lines;
    }

    let Some(dev) = app.selected_bt() else {
        lines.push(Line::from(Span::styled(
            " Select a device to see details.",
            theme.muted,
        )));
        lines.push(Line::from(""));
        lines.push(section("Adapter", theme));
        if app.bluetooth.adapter_path.is_none() {
            lines.push(Line::from(Span::styled(
                " No Bluetooth adapter found",
                theme.warning,
            )));
        } else {
            lines.push(kv(theme, "Name", app.bluetooth.adapter_name.clone()));
            lines.push(kv(theme, "Address", app.bluetooth.adapter_address.clone()));
            lines.push(kv(
                theme,
                "Power",
                if app.bluetooth.enabled { "on" } else { "off" },
            ));
        }
        return lines;
    };

    lines.push(Line::from(Span::styled(
        format!(" {}", dev.display_name()),
        theme.accent.add_modifier(Modifier::BOLD),
    )));
    lines.push(kv(theme, "Address", dev.address.clone()));
    let status = if dev.connected {
        "Connected"
    } else if dev.paired || dev.bonded {
        "Paired"
    } else {
        "Not paired"
    };
    lines.push(kv(theme, "Status", status));
    lines.push(kv(theme, "Paired", if dev.paired { "yes" } else { "no" }));
    lines.push(kv(theme, "Trusted", if dev.trusted { "yes" } else { "no" }));
    lines.push(kv(
        theme,
        "Signal",
        dev.rssi
            .map(|r| format!("{} dBm", r))
            .unwrap_or_else(|| "-".to_string()),
    ));
    lines.push(kv(
        theme,
        "Battery",
        dev.battery
            .map(|b| format!("{}%", b))
            .unwrap_or_else(|| "-".to_string()),
    ));
    if let Some(icon) = &dev.icon {
        lines.push(kv(theme, "Type", icon.clone()));
    }

    lines.push(Line::from(""));
    lines.push(section("Audio", theme));
    if let Some(card) = AudioCard::find_by_address(&app.audio.cards, &dev.address) {
        lines.push(kv(theme, "Card", card.description.clone()));
        let active = card
            .profiles
            .iter()
            .find(|p| p.name == card.active_profile)
            .map(|p| p.description.clone())
            .unwrap_or_else(|| card.active_profile.clone());
        lines.push(kv(theme, "Profile", active));
        lines.push(Line::from(Span::styled(
            " Press a to switch profile",
            theme.muted,
        )));
    } else if let Some(err) = &app.audio.error {
        lines.push(Line::from(Span::styled(
            format!(" {}", sanitize_label(err)),
            theme.muted,
        )));
    } else {
        lines.push(Line::from(Span::styled(
            " No audio card for this device",
            theme.muted,
        )));
    }

    lines.push(Line::from(""));
    lines.push(section("Services", theme));
    if dev.uuids.is_empty() {
        lines.push(Line::from(Span::styled(" None reported", theme.muted)));
    } else {
        for uuid in dev.uuids.iter().take(8) {
            lines.push(Line::from(Span::styled(
                format!("  {}", friendly_uuid(uuid)),
                theme.text,
            )));
        }
        if dev.uuids.len() > 8 {
            lines.push(Line::from(Span::styled(
                format!("  … and {} more", dev.uuids.len() - 8),
                theme.muted,
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(section("Adapter", theme));
    if let Some(adapter) = app.bluetooth.adapter_path.as_ref() {
        lines.push(kv(theme, "Adapter", app.bluetooth.adapter_name.clone()));
        lines.push(kv(theme, "Path", adapter.clone()));
    }
    lines
}

// ---------------------------------------------------------------------------
// Modals

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width.saturating_sub(2)).max(1);
    let h = height.min(area.height.saturating_sub(2)).max(1);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

fn modal_frame(
    frame: &mut Frame,
    title: &str,
    width: u16,
    height: u16,
    area: Rect,
    theme: &Theme,
) -> Rect {
    let rect = centered_rect(width, height, area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme.modal_border)
        .title(Span::styled(format!(" {} ", title), theme.title))
        .style(theme.text);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    inner
}

fn render_modal(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let Some(modal) = &app.modal else {
        return;
    };
    match modal {
        Modal::Help => render_help_modal(frame, area, app, theme),
        Modal::Confirm { title, message, .. } => {
            let inner = modal_frame(frame, title, 78, 8, area, theme);
            let lines = vec![
                Line::from(Span::styled(
                    format!(" {}", sanitize_label(message)),
                    theme.text,
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled(" [y]", theme.key),
                    Span::raw(" confirm    "),
                    Span::styled("[n / Esc]", theme.key),
                    Span::raw(" cancel"),
                ]),
            ];
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .style(theme.text),
                inner,
            );
        }
        Modal::Password {
            name, input, error, ..
        } => {
            let inner = modal_frame(frame, "Wi-Fi password", 62, 9, area, theme);
            let mask = if theme.no_color { "*" } else { "•" };
            let masked = mask.repeat(input.chars().count());
            let mut lines = vec![
                Line::from(Span::styled(
                    format!(" Enter password for '{}'", sanitize_label(name)),
                    theme.text,
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled(" Password: ", theme.accent),
                    Span::raw(masked),
                    Span::styled("█", theme.accent),
                ]),
                Line::from(""),
            ];
            if let Some(err) = error {
                lines.push(Line::from(Span::styled(
                    format!(" {}", sanitize_label(err)),
                    theme.error,
                )));
            } else {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(vec![
                Span::styled(" [Enter]", theme.key),
                Span::raw(" connect   "),
                Span::styled("[Esc]", theme.key),
                Span::raw(" cancel"),
            ]));
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        Modal::Hotspot {
            ssid,
            password,
            band,
            focus,
            error,
        } => {
            let inner = modal_frame(frame, "Start Wi-Fi hotspot", 68, 14, area, theme);
            let cursor = Span::styled("█", theme.accent);
            let field_style = |idx: usize| {
                if *focus == idx {
                    theme.accent.add_modifier(Modifier::BOLD)
                } else {
                    theme.muted
                }
            };
            let mask = if theme.no_color { "*" } else { "•" };
            let mut lines = vec![
                Line::from(vec![
                    Span::styled(
                        if *focus == 0 {
                            " > Name     : "
                        } else {
                            "   Name     : "
                        },
                        field_style(0),
                    ),
                    Span::raw(ssid.clone()),
                    if *focus == 0 {
                        cursor.clone()
                    } else {
                        Span::raw("")
                    },
                ]),
                Line::from(vec![
                    Span::styled(
                        if *focus == 1 {
                            " > Password : "
                        } else {
                            "   Password : "
                        },
                        field_style(1),
                    ),
                    Span::raw(mask.repeat(password.chars().count())),
                    if *focus == 1 {
                        cursor.clone()
                    } else {
                        Span::raw("")
                    },
                ]),
                Line::from(vec![
                    Span::styled(
                        if *focus == 2 {
                            " > Band     : "
                        } else {
                            "   Band     : "
                        },
                        field_style(2),
                    ),
                    Span::raw(format!("< {} >", band.label())),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    " WPA2-PSK hotspot. Starting it may disconnect current Wi-Fi.",
                    theme.warning,
                )),
                Line::from(""),
            ];
            if let Some(err) = error {
                lines.push(Line::from(Span::styled(
                    format!(" {}", sanitize_label(err)),
                    theme.error,
                )));
            } else {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(vec![
                Span::styled(" [Tab/↑/↓]", theme.key),
                Span::raw(" field  "),
                Span::styled("[←/→]", theme.key),
                Span::raw(" band  "),
                Span::styled("[Enter]", theme.key),
                Span::raw(" next/start  "),
                Span::styled("[Esc]", theme.key),
                Span::raw(" cancel"),
            ]));
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        Modal::Audio {
            device_name,
            profiles,
            selected,
            ..
        } => {
            let height = (profiles.len() as u16 + 5).clamp(8, 24);
            let inner = modal_frame(
                frame,
                &format!("Audio profile · {}", sanitize_label(device_name)),
                64,
                height,
                area,
                theme,
            );
            let rows = inner.height.saturating_sub(2) as usize;
            let offset = if rows == 0 {
                0
            } else {
                selected.saturating_sub(rows.saturating_sub(1))
            };
            let mut lines: Vec<Line<'static>> = Vec::new();
            for (i, profile) in profiles.iter().enumerate().skip(offset).take(rows) {
                let is_sel = i == *selected;
                let mut spans = vec![
                    Span::raw(" "),
                    Span::styled(
                        if is_sel { "› " } else { "  " }.to_string(),
                        if is_sel {
                            Style::default()
                        } else {
                            theme.muted
                        },
                    ),
                    Span::raw(profile.description.clone()),
                ];
                if !profile.available {
                    spans.push(Span::styled(" (unavailable)", theme.muted));
                }
                let mut line = Line::from(spans);
                if is_sel {
                    let width = inner.width as usize;
                    let w: usize = line
                        .spans
                        .iter()
                        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                        .sum();
                    if w < width {
                        line.spans.push(Span::raw(" ".repeat(width - w)));
                    }
                }
                let _ = line;
                let line = if is_sel {
                    // Apply selection style to the whole row through padding and style.
                    let width = inner.width as usize;
                    let mut spans: Vec<Span<'static>> = vec![Span::styled(
                        format!(
                            " › {}{}",
                            profile.description,
                            if profile.available {
                                ""
                            } else {
                                " (unavailable)"
                            }
                        ),
                        theme.selected,
                    )];
                    let used = 3
                        + UnicodeWidthStr::width(profile.description.as_str())
                        + if profile.available { 0 } else { 14 };
                    if used < width {
                        spans.push(Span::styled(" ".repeat(width - used), theme.selected));
                    }
                    Line::from(spans)
                } else {
                    Line::from(vec![
                        Span::raw("   "),
                        Span::raw(profile.description.clone()),
                        if profile.available {
                            Span::raw("")
                        } else {
                            Span::styled(" (unavailable)", theme.muted)
                        },
                    ])
                };
                lines.push(line);
            }
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" [↑/↓]", theme.key),
                Span::raw(" choose  "),
                Span::styled("[Enter]", theme.key),
                Span::raw(" apply  "),
                Span::styled("[Esc]", theme.key),
                Span::raw(" cancel"),
            ]));
            frame.render_widget(Paragraph::new(lines), inner);
        }
        Modal::Pairing {
            prompt,
            input,
            error,
        } => render_pairing_modal(frame, area, prompt, input, error.as_deref(), theme),
    }
}

fn render_pairing_modal(
    frame: &mut Frame,
    area: Rect,
    prompt: &crate::backend::PairingPrompt,
    input: &str,
    error: Option<&str>,
    theme: &Theme,
) {
    use crate::backend::PairingPromptKind::*;
    let inner = modal_frame(frame, "Bluetooth pairing", 64, 12, area, theme);
    let device = sanitize_label(&prompt.device);
    let mut lines: Vec<Line<'static>> = vec![Line::from(Span::styled(
        format!(" Device: {}", device),
        theme.accent.add_modifier(Modifier::BOLD),
    ))];
    let mut interactive_input = false;
    match &prompt.kind {
        ConfirmPasskey(passkey) => {
            lines.push(Line::from(
                " Confirm this passkey matches the one shown on the device:",
            ));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("        {:06}        ", passkey),
                theme.accent.add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" [Enter / y]", theme.key),
                Span::raw(" confirm   "),
                Span::styled("[Esc / n]", theme.key),
                Span::raw(" reject"),
            ]));
        }
        RequestPin => {
            lines.push(Line::from(
                " Enter the PIN shown on or provided by the device:",
            ));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" PIN: ", theme.accent),
                Span::raw(input.to_string()),
                Span::styled("█", theme.accent),
            ]));
            interactive_input = true;
        }
        RequestPasskey => {
            lines.push(Line::from(" Enter the numeric passkey for the device:"));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" Passkey: ", theme.accent),
                Span::raw(input.to_string()),
                Span::styled("█", theme.accent),
            ]));
            interactive_input = true;
        }
        DisplayPin(pin) => {
            lines.push(Line::from(format!(" Enter this PIN on '{}':", device)));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("        {}        ", pin),
                theme.accent.add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" [Enter / Esc]", theme.key),
                Span::raw(" done"),
            ]));
        }
        DisplayPasskey { passkey, entered } => {
            lines.push(Line::from(format!(" Enter this passkey on '{}':", device)));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("        {:06}        ", passkey),
                theme.accent.add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(format!(" ({} digits entered)", entered)));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" [Enter / Esc]", theme.key),
                Span::raw(" done"),
            ]));
        }
        AuthorizeService(uuid) => {
            lines.push(Line::from(format!(
                " Allow '{}' to use this service?",
                device
            )));
            lines.push(Line::from(Span::styled(
                format!(" {}", friendly_uuid(uuid)),
                theme.text,
            )));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" [Enter / y]", theme.key),
                Span::raw(" allow   "),
                Span::styled("[Esc / n]", theme.key),
                Span::raw(" deny"),
            ]));
        }
        Authorize => {
            lines.push(Line::from(format!(" Allow '{}' to connect?", device)));
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(" [Enter / y]", theme.key),
                Span::raw(" allow   "),
                Span::styled("[Esc / n]", theme.key),
                Span::raw(" deny"),
            ]));
        }
    }
    if interactive_input {
        if let Some(err) = error {
            lines.push(Line::from(Span::styled(
                format!(" {}", sanitize_label(err)),
                theme.error,
            )));
        } else {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(vec![
            Span::styled(" [Enter]", theme.key),
            Span::raw(" send   "),
            Span::styled("[Esc]", theme.key),
            Span::raw(" reject"),
        ]));
    } else if let Some(err) = error {
        lines.push(Line::from(Span::styled(
            format!(" {}", sanitize_label(err)),
            theme.error,
        )));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_help_modal(frame: &mut Frame, area: Rect, app: &App, theme: &Theme) {
    let height = (area.height.saturating_sub(4)).clamp(10, 34);
    let inner = modal_frame(frame, "Help", 74, height, area, theme);
    let k = &app.config.keys;
    let pair = |label: &str, keys: &str| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!(" {:<18}", label), theme.accent),
            Span::raw(keys.to_string()),
        ])
    };
    let lines = vec![
        Line::from(Span::styled(
            " Navigation & lists",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        pair("Move", &format!("{} / {} / ↑ / ↓", k.up, k.down)),
        pair("Page up/down", &format!("{} / {} / ← / →", k.page_up, k.page_down)),
        pair("Top / bottom", &format!("{} / {} / Home / End", k.top, k.bottom)),
        pair("Switch tabs", &format!("{} / {} / {}", k.tab_wifi, k.tab_bluetooth, k.tab_next)),
        pair("Filter", &format!("{} (Enter apply, Esc clear)", k.filter)),
        pair("Details pane", &k.toggle_details),
        pair("Help / quit", &format!("{} / {} / {}", k.help, k.quit, k.quit_alt)),
        Line::from(""),
        Line::from(Span::styled(
            " Wi-Fi",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        pair("Connect", &format!("{} (saved, open, or password prompt)", k.primary)),
        pair("Disconnect", &k.disconnect),
        pair("Forget saved profile", &format!("{} (then press y)", k.forget)),
        pair("Rescan", &k.rescan),
        pair("Radio on/off", &k.toggle_radio),
        pair("Hotspot", &format!("{} (start form or stop confirm)", k.hotspot)),
        Line::from(""),
        Line::from(Span::styled(
            " Bluetooth",
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        )),
        pair("Pair / connect", &format!("{} (pairs if new, else connects)", k.primary)),
        pair("Pair explicitly", &k.pair),
        pair("Disconnect", &k.disconnect),
        pair("Trust / untrust", &k.trust),
        pair("Remove device", &format!("{} (then press y)", k.forget)),
        pair("Audio profiles", &format!("{} (PipeWire/PulseAudio cards)", k.audio)),
        pair("Scan", &k.rescan),
        pair("Radio on/off", &k.toggle_radio),
        Line::from(""),
        Line::from(Span::styled(
            " Legend: ● connected  ★ saved  L secured  ◆ paired  › selected",
            theme.muted,
        )),
        Line::from(Span::styled(
            " Mouse: click tabs, click a row to select, click again (or Enter) to activate, wheel scrolls.",
            theme.muted,
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(" [Esc / Enter / ?]", theme.key),
            Span::raw(" close help"),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

// ---------------------------------------------------------------------------
// Test helpers / UI tests

#[cfg(test)]
pub fn buffer_lines(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
    let area = buffer.area;
    let mut lines = Vec::new();
    for y in area.y..area.y + area.height {
        let mut row = String::new();
        for x in area.x..area.x + area.width {
            row.push_str(buffer[(x, y)].symbol());
        }
        lines.push(row);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ConfirmAction;
    use crate::backend::mock::MockBackend;
    use crate::config::Config;
    use crate::model::{
        ActiveWifi, AudioCard, AudioProfile, BtDevice, SecurityKind, Snapshot, WifiNetwork,
    };
    use ratatui::backend::TestBackend;

    fn sample_snapshot() -> Snapshot {
        let mut snap = Snapshot::default();
        snap.wifi.available = true;
        snap.wifi.enabled = true;
        snap.wifi.hardware_enabled = true;
        snap.wifi.connectivity = Connectivity::Full;
        snap.wifi.device_interface = Some("wlan0".into());
        snap.wifi.device_state = "connected".into();
        snap.wifi.active = Some(ActiveWifi {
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
                security: SecurityKind::Wpa2Psk,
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
                security: SecurityKind::Open,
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
        snap.bluetooth.devices = vec![BtDevice {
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
        }];
        snap.audio.available = true;
        snap.audio.cards = vec![AudioCard {
            name: "bluez_card.AA_BB_CC_DD_EE_01".into(),
            address: "AA:BB:CC:DD:EE:01".into(),
            description: "Headphones".into(),
            active_profile: "a2dp-sink".into(),
            profiles: vec![
                AudioProfile {
                    name: "a2dp-sink".into(),
                    description: "High Fidelity Playback (A2DP Sink)".into(),
                    available: true,
                },
                AudioProfile {
                    name: "headset-head-unit".into(),
                    description: "Headset Head Unit (HSP/HFP)".into(),
                    available: true,
                },
            ],
        }];
        snap
    }

    fn draw_at(width: u16, height: u16, app: &mut App) -> Vec<String> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
        buffer_lines(terminal.backend().buffer())
    }

    fn app_with_sample() -> App {
        let backend: std::sync::Arc<dyn crate::backend::Backend> =
            std::sync::Arc::new(MockBackend::default());
        let mut app = App::new(Config::default(), backend, false).unwrap();
        app.apply_snapshot(sample_snapshot());
        app
    }

    #[test]
    fn wifi_tab_shows_list_and_details() {
        let mut app = app_with_sample();
        let lines = draw_at(120, 32, &mut app);
        let text = lines.join("\n");
        assert!(text.contains("wbt"));
        assert!(text.contains("HomeNet"));
        assert!(text.contains("CafeGuest"));
        assert!(text.contains("192.168.1.42/24"));
        assert!(text.contains("WPA2-PSK"));
        assert!(text.contains("connect"));
        assert!(app.hit.tab_wifi.width > 0);
        assert!(app.hit.list.height > 0);
    }

    #[test]
    fn bluetooth_tab_shows_device_battery_and_services() {
        let mut app = app_with_sample();
        app.tab = Tab::Bluetooth;
        let lines = draw_at(120, 32, &mut app);
        let text = lines.join("\n");
        assert!(text.contains("Headphones"));
        assert!(text.contains("80%"));
        assert!(text.contains("Audio Sink"));
        assert!(text.contains("High Fidelity Playback"));
    }

    #[test]
    fn password_modal_masks_input() {
        let mut app = app_with_sample();
        app.modal = Some(Modal::Password {
            ssid: b"HomeNet".to_vec(),
            name: "HomeNet".into(),
            input: "supersecret".into(),
            error: None,
        });
        let text = draw_at(100, 30, &mut app).join("\n");
        assert!(text.contains("Wi-Fi password"));
        assert!(!text.contains("supersecret"));
        assert!(text.contains("••••"));
    }

    #[test]
    fn help_modal_survives_small_terminal() {
        let mut app = app_with_sample();
        app.modal = Some(Modal::Help);
        for (w, h) in [(40, 12), (80, 24), (160, 50)] {
            let text = draw_at(w, h, &mut app).join("\n");
            assert!(text.contains("Help"));
        }
    }

    #[test]
    fn narrow_layout_does_not_panic() {
        let mut app = app_with_sample();
        for (w, h) in [(1, 1), (20, 8), (60, 16), (87, 24)] {
            let _ = draw_at(w, h, &mut app);
        }
    }

    #[test]
    fn unavailable_services_show_errors() {
        let backend: std::sync::Arc<dyn crate::backend::Backend> =
            std::sync::Arc::new(MockBackend::default());
        let mut app = App::new(Config::default(), backend, false).unwrap();
        let snap = crate::backend::unavailable_snapshot("system D-Bus unavailable: test");
        app.apply_snapshot(snap);
        let text = draw_at(100, 28, &mut app).join("\n");
        assert!(text.contains("Unavailable"));
        assert!(text.contains("system D-Bus unavailable"));
    }

    #[test]
    fn confirm_modal_shows_message() {
        let mut app = app_with_sample();
        app.modal = Some(Modal::Confirm {
            title: "Forget Wi-Fi network".into(),
            message: "Forget saved profile for 'HomeNet'? This will also disconnect it.".into(),
            action: ConfirmAction::ForgetWifi {
                name: "HomeNet".into(),
                uuid: "u".into(),
            },
        });
        let text = draw_at(100, 30, &mut app).join("\n");
        assert!(text.contains("Forget Wi-Fi network"));
        assert!(text.contains("This will also disconnect it"));
        assert!(text.contains("[y]"));
    }
}
