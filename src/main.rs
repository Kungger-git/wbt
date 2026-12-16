//! `wbt` binary entry point: CLI parsing, `doctor`, the hidden privilege
//! helper, and the interactive TUI.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{Parser, Subcommand};

use wbt::app::{spawn_snapshot_loop, App};
use wbt::backend::dbus::{execute_helper_request, DbusBackend};
use wbt::backend::{
    Backend, BackendError, HelperRequest, HelperResponse, PairingMessage, UnavailableBackend,
};
use wbt::config::{resolve_config_path, state_log_path, Config};
use wbt::privilege::{command_in_path, env_status};
use wbt::ui;

#[derive(Parser, Debug)]
#[command(
    name = "wbt",
    version,
    about = "WiFi Bluetooth TUI - manage NetworkManager Wi-Fi and BlueZ Bluetooth from the terminal"
)]
struct Cli {
    /// Write diagnostic messages to the state log file
    #[arg(long)]
    debug: bool,

    /// Disable colors (same as theme = "no-color")
    #[arg(long)]
    no_color: bool,

    /// Path to config.toml (default: ~/.config/wbt/config.toml)
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Check configuration, services, and optional sudo-helper setup
    Doctor,
    /// Internal mode invoked through sudo; reads one JSON request from stdin
    #[command(name = "__helper", hide = true)]
    Helper,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Helper) => {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("wbt helper: cannot start runtime: {}", e);
                    return ExitCode::from(2);
                }
            };
            runtime.block_on(run_helper_mode())
        }
        Some(Command::Doctor) => {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("doctor: cannot start runtime: {}", e);
                    return ExitCode::from(2);
                }
            };
            let ok = runtime.block_on(run_doctor(&cli));
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        None => run_tui_main(cli),
    }
}

// ---------------------------------------------------------------------------
// Minimal debug logging

static DEBUG_LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);

fn init_debug_log() -> Option<PathBuf> {
    let path = state_log_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    *DEBUG_LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    Some(path)
}

fn debug_log(message: &str) {
    let mut guard = DEBUG_LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(file) = guard.as_mut() else {
        return;
    };
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = writeln!(file, "[{}] {}", secs, message);
}

// ---------------------------------------------------------------------------
// Hidden helper mode

async fn run_helper_mode() -> ExitCode {
    let mut input = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut input) {
        let resp = HelperResponse::err(format!("cannot read helper request: {}", e));
        println!("{}", serde_json::to_string(&resp).unwrap_or_default());
        return ExitCode::from(2);
    }
    let request: HelperRequest = match serde_json::from_str(&input) {
        Ok(req) => req,
        Err(e) => {
            let resp = HelperResponse::err(format!("invalid helper request: {}", e));
            println!("{}", serde_json::to_string(&resp).unwrap_or_default());
            return ExitCode::from(2);
        }
    };
    let response = execute_helper_request(&request).await;
    let ok = response.ok;
    println!("{}", serde_json::to_string(&response).unwrap_or_default());
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

// ---------------------------------------------------------------------------
// Doctor

async fn run_doctor(cli: &Cli) -> bool {
    println!("wbt {} doctor", env!("CARGO_PKG_VERSION"));
    let mut critical_ok = true;

    // Configuration
    let config_path = match resolve_config_path(cli.config.clone()) {
        Ok(p) => p,
        Err(e) => {
            println!("[fail] config path: {}", e);
            return false;
        }
    };
    let explicit = cli.config.is_some();
    match Config::load(&config_path, explicit) {
        Ok(cfg) => {
            println!(
                "[ ok ] config {} (theme: {}, refresh: {}ms, mouse: {}, sudo_fallback: {})",
                config_path.display(),
                cfg.theme.name,
                cfg.general.refresh_interval_ms,
                cfg.general.mouse,
                cfg.privileges.sudo_fallback
            );
        }
        Err(e) => {
            println!("[fail] config {}: {}", config_path.display(), e);
            critical_ok = false;
        }
    }

    // System D-Bus and services (read-only snapshot)
    match DbusBackend::connect(false, None, 10).await {
        Ok(backend) => {
            let snapshot = backend.snapshot().await;
            if snapshot.wifi.available {
                println!(
                    "[ ok ] NetworkManager: Wi-Fi {} (hardware {}), connectivity {}, {} network(s)",
                    if snapshot.wifi.enabled { "on" } else { "off" },
                    if snapshot.wifi.hardware_enabled {
                        "enabled"
                    } else {
                        "blocked"
                    },
                    snapshot.wifi.connectivity.label(),
                    snapshot.wifi.networks.len()
                );
            } else {
                println!(
                    "[fail] NetworkManager: {}",
                    snapshot
                        .wifi
                        .error
                        .clone()
                        .unwrap_or_else(|| "unavailable".to_string())
                );
                critical_ok = false;
            }
            if snapshot.bluetooth.available {
                println!(
                    "[ ok ] BlueZ: Bluetooth {} ({} device(s){})",
                    if snapshot.bluetooth.enabled {
                        "on"
                    } else {
                        "off"
                    },
                    snapshot.bluetooth.devices.len(),
                    if snapshot.bluetooth.adapter_path.is_some() {
                        ""
                    } else {
                        ", no adapter"
                    }
                );
            } else {
                println!(
                    "[warn] BlueZ: {}",
                    snapshot
                        .bluetooth
                        .error
                        .clone()
                        .unwrap_or_else(|| "unavailable".to_string())
                );
            }
            if snapshot.audio.available {
                println!(
                    "[ ok ] Audio: pactl available, {} card(s)",
                    snapshot.audio.cards.len()
                );
            } else {
                println!(
                    "[info] Audio: {}",
                    snapshot
                        .audio
                        .error
                        .clone()
                        .unwrap_or_else(|| "pactl unavailable; audio profiles disabled".to_string())
                );
            }
        }
        Err(e) => {
            println!("[fail] system D-Bus: {}", e.message());
            critical_ok = false;
        }
    }

    // Optional tools
    for tool in ["nmcli", "bluetoothctl", "pactl", "sudo"] {
        if command_in_path(tool) {
            println!("[ ok ] tool {} found in PATH", tool);
        } else if tool == "pactl" {
            println!("[info] tool pactl not found (audio profiles disabled)");
        } else {
            println!("[info] tool {} not found in PATH", tool);
        }
    }

    // Sudo fallback setup; env_status never reads or prints the password.
    let env = env_status();
    match (env.exists, env.secure, env.has_password) {
        (true, true, true) => {
            println!("[ ok ] {}: {}", env.path.display(), env.detail);
        }
        _ => {
            println!(
                "[info] {}: {} (only needed if D-Bus/polkit denies an operation)",
                env.path.display(),
                env.detail
            );
        }
    }

    if let Some(log) = state_log_path() {
        println!("[info] state log: {}", log.display());
    }
    critical_ok
}

// ---------------------------------------------------------------------------
// Interactive TUI

fn run_tui_main(cli: Cli) -> ExitCode {
    if cli.debug {
        if let Some(path) = init_debug_log() {
            debug_log("wbt starting with --debug");
            let _ = path;
        }
    }

    let config_path = match resolve_config_path(cli.config.clone()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("wbt: {}", e);
            return ExitCode::from(1);
        }
    };
    let explicit = cli.config.is_some();
    let config = match Config::load(&config_path, explicit) {
        Ok(cfg) => cfg,
        Err(e) => {
            debug_log(&format!("config error: {}", e));
            eprintln!("wbt: {}", e);
            return ExitCode::from(1);
        }
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("wbt: cannot start runtime: {}", e);
            return ExitCode::from(1);
        }
    };

    let result = runtime.block_on(async_main(config, cli.no_color));
    match result {
        Ok(()) => {
            debug_log("wbt exited normally");
            ExitCode::SUCCESS
        }
        Err(e) => {
            debug_log(&format!("wbt error: {}", e));
            eprintln!("wbt: {}", e);
            ExitCode::from(1)
        }
    }
}

async fn async_main(config: Config, no_color: bool) -> Result<(), String> {
    let (prompt_tx, prompt_rx) = tokio::sync::mpsc::unbounded_channel::<PairingMessage>();
    let backend: Arc<dyn Backend> = match DbusBackend::connect(
        config.privileges.sudo_fallback,
        Some(prompt_tx),
        config.general.scan_timeout_secs,
    )
    .await
    {
        Ok(b) => {
            debug_log("connected to system D-Bus backend");
            Arc::new(b)
        }
        Err(e) => {
            debug_log(&format!("backend unavailable: {}", e.message()));
            Arc::new(UnavailableBackend {
                reason: e.message(),
            })
        }
    };

    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
    let (refresh_tx, refresh_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(config, backend.clone(), no_color)?;
    app.attach_tasks(event_tx.clone(), refresh_tx);
    let interval = app.config.general.refresh_interval_ms;
    spawn_snapshot_loop(backend, event_tx, refresh_rx, interval);

    ui::run_tui(app, event_rx, prompt_rx)
        .await
        .map_err(|e| format!("terminal error: {}", e))
}

// Keep the error type referenced when compiling with reduced feature sets.
#[allow(dead_code)]
fn _error_type_is_used(e: BackendError) -> String {
    e.message()
}
