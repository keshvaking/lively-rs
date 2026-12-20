#![windows_subsystem = "windows"]

use anyhow::Result;
use lively_models::IpcCommand;
use lively_rs::cli::{parse_args, CliAction};
use lively_rs::daemon;
use lively_rs::ipc::{send_client_command, SingleInstanceGuard};
use lively_rs::ui;
use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn main() -> Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();

    // Hidden background daemon mode (spawned automatically on first double-click).
    if raw_args.iter().any(|a| a.eq_ignore_ascii_case("--daemon")) {
        let filtered: Vec<String> = raw_args
            .into_iter()
            .filter(|a| !a.eq_ignore_ascii_case("--daemon"))
            .collect();
        let parsed = parse_args(&filtered).map_err(|e| anyhow::anyhow!(e))?;
        let guard = SingleInstanceGuard::acquire()?;
        if !guard.is_primary {
            return Ok(());
        }
        return daemon::run_daemon(parsed);
    }

    // Explicit `ui` / `settings` args or plain double-click (no args):
    let parsed = parse_args(&raw_args).unwrap_or_else(|_| parse_args(&["ui".to_string()]).unwrap());
    let (smoke_test, start_settings) = match parsed.action {
        CliAction::OpenUi {
            smoke_test,
            start_settings,
        } => (smoke_test, start_settings),
        CliAction::RunDaemon if raw_args.is_empty() => (false, false),
        CliAction::SetWallpaper { file, monitor } => {
            ensure_daemon_running();
            let _ = send_client_command(&IpcCommand::SetWallpaper { file, monitor });
            return Ok(());
        }
        CliAction::Shutdown => {
            let _ = send_client_command(&IpcCommand::Shutdown);
            return Ok(());
        }
        _ => (false, false),
    };

    ensure_daemon_running();
    ui::run_ui_with_view(smoke_test, start_settings)
}

fn ensure_daemon_running() {
    if send_client_command(&IpcCommand::Ping).is_ok() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .arg("--daemon")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        for _ in 0..20 {
            if send_client_command(&IpcCommand::Ping).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}
