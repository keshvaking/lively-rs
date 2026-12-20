mod cli;
mod daemon;
mod icon;
mod ipc;
mod startup;
mod tray;
mod ui;

use anyhow::Result;
use cli::{parse_args, print_help, CliAction};
use ipc::{send_client_command, SingleInstanceGuard};
use lively_models::{
    default_lively_data_dir, default_rs_config_dir, load_settings_with_fallback, scan_library,
    IpcCommand, IpcResponse,
};
use std::path::Path;

struct StderrLogger;

static STDERR_LOGGER: StderrLogger = StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("[{}] {}: {}", record.level(), record.target(), record.args());
        }
    }
    fn flush(&self) {}
}

fn init_logger() {
    let level = match std::env::var("RUST_LOG")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "trace" => log::LevelFilter::Trace,
        "debug" => log::LevelFilter::Debug,
        "warn" => log::LevelFilter::Warn,
        "error" => log::LevelFilter::Error,
        "off" => log::LevelFilter::Off,
        _ => log::LevelFilter::Info,
    };
    let _ = log::set_logger(&STDERR_LOGGER);
    log::set_max_level(level);
}

fn main() -> Result<()> {
    init_logger();

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = match parse_args(&raw_args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!("Run `lively-rs --help` for usage.");
            std::process::exit(2);
        }
    };

    match &parsed.action {
        CliAction::Help => {
            print_help();
            return Ok(());
        }
        CliAction::OpenUi {
            smoke_test,
            start_settings,
        } => {
            return ui::run_ui_with_view(*smoke_test, *start_settings);
        }
        CliAction::SetStartup(enable) => {
            startup::set_startup_enabled(*enable)?;
            println!("Start with Windows (LivelyRS): {enable}");
            return Ok(());
        }
        CliAction::ListLibrary => {
            if let Ok(resp) = send_client_command(&IpcCommand::ListLibrary) {
                print_response(&resp);
                return Ok(());
            }
            let lively_dir = default_lively_data_dir();
            let rs_dir = default_rs_config_dir();
            let settings = load_settings_with_fallback(&rs_dir, &lively_dir);
            let mut items = scan_library(Path::new(&settings.wallpaper_dir));
            if items.is_empty() {
                items = scan_library(&lively_dir.join("Library"));
            }
            println!("Found {} wallpaper(s):", items.len());
            for (i, w) in items.iter().enumerate() {
                println!(
                    "  {:>2}. [{}] {} -> {}",
                    i + 1,
                    w.info.wallpaper_type,
                    w.display_title(),
                    w.file_path.display()
                );
            }
            return Ok(());
        }
        action if !matches!(action, CliAction::RunDaemon) => {
            let cmd = action_to_ipc(action).expect("non-daemon action maps to IPC");
            match send_client_command(&cmd) {
                Ok(resp) => {
                    print_response(&resp);
                    if matches!(resp, IpcResponse::Error { .. }) {
                        std::process::exit(1);
                    }
                    return Ok(());
                }
                Err(e) => {
                    eprintln!("error: {e:#}");
                    std::process::exit(1);
                }
            }
        }
        _ => {}
    }

    let guard = SingleInstanceGuard::acquire()?;
    if !guard.is_primary {
        // Forward initial file/command to the already-running daemon.
        let cmd = if let Some(ref f) = parsed.initial_file {
            IpcCommand::SetWallpaper {
                file: f.clone(),
                monitor: parsed.initial_monitor,
            }
        } else {
            IpcCommand::Status
        };
        let resp = send_client_command(&cmd)?;
        print_response(&resp);
        return Ok(());
    }

    daemon::run_daemon(parsed)
}

fn action_to_ipc(action: &CliAction) -> Option<IpcCommand> {
    Some(match action {
        CliAction::Status => IpcCommand::Status,
        CliAction::ListLibrary => IpcCommand::ListLibrary,
        CliAction::SetWallpaper { file, monitor } => IpcCommand::SetWallpaper {
            file: file.clone(),
            monitor: *monitor,
        },
        CliAction::CloseWallpaper { monitor } => IpcCommand::CloseWallpaper { monitor: *monitor },
        CliAction::Pause(p) => IpcCommand::Pause { paused: *p },
        CliAction::TogglePause => IpcCommand::TogglePause,
        CliAction::SetVolume(v) => IpcCommand::SetVolume { volume: v.clone() },
        CliAction::Seek { value, monitor } => IpcCommand::Seek {
            value: value.clone(),
            monitor: *monitor,
        },
        CliAction::SetLayout(layout) => IpcCommand::SetLayout { layout: *layout },
        CliAction::SetScaler(scaler) => IpcCommand::SetScaler { scaler: *scaler },
        CliAction::SetDesktopIcons(visible) => IpcCommand::SetDesktopIcons { visible: *visible },
        CliAction::RandomWallpaper => IpcCommand::RandomWallpaper,
        CliAction::Reload => IpcCommand::Reload,
        CliAction::Shutdown => IpcCommand::Shutdown,
        CliAction::RunDaemon | CliAction::OpenUi { .. } | CliAction::SetStartup(_) | CliAction::Help => return None,
    })
}

fn print_response(resp: &IpcResponse) {
    match resp {
        IpcResponse::Ok { message } => {
            if let Some(m) = message {
                println!("{m}");
            } else {
                println!("ok");
            }
        }
        IpcResponse::Status(s) => {
            if let Ok(json) = serde_json::to_string_pretty(s) {
                println!("{json}");
            }
        }
        IpcResponse::Library { items } => {
            println!("Found {} wallpaper(s):", items.len());
            for (i, w) in items.iter().enumerate() {
                println!(
                    "  {:>2}. [{}] {} -> {}",
                    i + 1,
                    w.wallpaper_type,
                    w.title,
                    w.file_path
                );
            }
        }
        IpcResponse::Error { message } => {
            eprintln!("error: {message}");
        }
    }
}
