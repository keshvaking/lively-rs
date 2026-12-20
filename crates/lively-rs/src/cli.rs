use lively_models::{WallpaperArrangement, WallpaperScaler};

#[derive(Debug, Clone)]
pub struct ParsedCli {
    pub action: CliAction,
    pub backend_prefer_mpv: bool,
    pub no_tray: bool,
    pub no_restore: bool,
    pub bench_secs: Option<u64>,
    pub bench_ignore_pause: bool,
    pub initial_file: Option<String>,
    pub initial_monitor: Option<i32>,
    pub initial_scaler: Option<WallpaperScaler>,
    pub initial_volume: Option<i32>,
}

#[derive(Debug, Clone)]
pub enum CliAction {
    RunDaemon,
    OpenUi {
        smoke_test: bool,
        start_settings: bool,
    },
    Status,
    ListLibrary,
    SetWallpaper {
        file: String,
        monitor: Option<i32>,
    },
    CloseWallpaper {
        monitor: Option<i32>,
    },
    Pause(bool),
    TogglePause,
    SetVolume(String),
    Seek {
        value: String,
        monitor: Option<i32>,
    },
    SetLayout(WallpaperArrangement),
    SetScaler(WallpaperScaler),
    SetDesktopIcons(bool),
    RandomWallpaper,
    Reload,
    Shutdown,
    SetStartup(bool),
    Help,
}

pub fn parse_args(args: &[String]) -> Result<ParsedCli, String> {
    let mut parsed = ParsedCli {
        action: CliAction::RunDaemon,
        backend_prefer_mpv: false,
        no_tray: false,
        no_restore: false,
        bench_secs: None,
        bench_ignore_pause: false,
        initial_file: None,
        initial_monitor: None,
        initial_scaler: None,
        initial_volume: None,
    };

    if args.is_empty() {
        return Ok(parsed);
    }

    let verb = args[0].to_ascii_lowercase();
    let rest = if !verb.starts_with('-') {
        &args[1..]
    } else {
        args
    };

    let mut file: Option<String> = None;
    let mut monitor: Option<i32> = None;
    let mut value: Option<String> = None;
    let mut volume: Option<String> = None;
    let mut play: Option<bool> = None;
    let mut layout: Option<WallpaperArrangement> = None;
    let mut scaler: Option<WallpaperScaler> = None;
    let mut show_icons: Option<bool> = None;
    let mut startup: Option<bool> = None;
    let mut shutdown = false;
    let mut smoke_test = false;
    let mut start_settings = false;

    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        let next = |idx: &mut usize| -> Result<String, String> {
            *idx += 1;
            rest.get(*idx)
                .cloned()
                .ok_or_else(|| format!("missing value for {arg}"))
        };
        match arg.to_ascii_lowercase().as_str() {
            "-h" | "--help" | "help" => {
                parsed.action = CliAction::Help;
                return Ok(parsed);
            }
            "--file" => file = Some(next(&mut i)?),
            "--monitor" => {
                let s = next(&mut i)?;
                monitor = Some(s.parse::<i32>().map_err(|_| format!("invalid --monitor: {s}"))?);
            }
            "--value" => value = Some(next(&mut i)?),
            "--volume" => volume = Some(next(&mut i)?),
            "--play" => play = Some(parse_bool(&next(&mut i)?)?),
            "--layout" => {
                let s = next(&mut i)?;
                layout = Some(
                    WallpaperArrangement::from_cli_str(&s)
                        .ok_or_else(|| format!("invalid --layout: {s}"))?,
                );
            }
            "--scaler" => {
                let s = next(&mut i)?;
                scaler = Some(
                    WallpaperScaler::from_cli_str(&s)
                        .ok_or_else(|| format!("invalid --scaler: {s}"))?,
                );
            }
            "--showicons" => show_icons = Some(parse_bool(&next(&mut i)?)?),
            "--startup" => startup = Some(parse_bool(&next(&mut i)?)?),
            "--shutdown" => shutdown = parse_bool(&next(&mut i)?)?,
            "--backend" => {
                let b = next(&mut i)?.to_ascii_lowercase();
                parsed.backend_prefer_mpv = match b.as_str() {
                    "mpv" => true,
                    "mf" | "wmf" | "native" | "auto" => false,
                    _ => return Err(format!("invalid --backend: {b} (expected mf or mpv)")),
                };
            }
            "--no-tray" => parsed.no_tray = true,
            "--no-restore" => parsed.no_restore = true,
            "--smoke-test" => smoke_test = true,
            "--settings" => start_settings = true,
            "--unpaused" | "--bench-ignore-pause" => parsed.bench_ignore_pause = true,
            "--bench" => {
                let s = next(&mut i)?;
                parsed.bench_secs = Some(
                    s.parse::<u64>()
                        .map_err(|_| format!("invalid --bench seconds: {s}"))?,
                );
            }
            "--showapp" | "--property" | "--preview" | "--configure" | "--show"
            | "--showexclusive" | "--fadein" => {
                let _ = next(&mut i);
            }
            other => {
                if !other.starts_with('-') && file.is_none() {
                    file = Some(rest[i].clone());
                } else {
                    log::warn!("ignoring unrecognized arg: {}", rest[i]);
                }
            }
        }
        i += 1;
    }

    parsed.initial_file = file.clone();
    parsed.initial_monitor = monitor;
    parsed.initial_scaler = scaler;
    if let Some(ref v) = volume {
        if let Ok(n) = v.parse::<i32>() {
            parsed.initial_volume = Some(n.clamp(0, 100));
        }
    }

    // If `--bench` is provided, always run daemon for N seconds and print diagnostics.
    if parsed.bench_secs.is_some() {
        parsed.action = CliAction::RunDaemon;
        return Ok(parsed);
    }

    parsed.action = match verb.as_str() {
        "help" | "-h" | "--help" => CliAction::Help,
        "ui" | "panel" | "gui" => CliAction::OpenUi {
            smoke_test,
            start_settings,
        },
        "settings" => CliAction::OpenUi {
            smoke_test,
            start_settings: true,
        },
        "status" => CliAction::Status,
        "list" | "library" => CliAction::ListLibrary,
        "setwp" => {
            let f = file.ok_or("setwp requires --file <path|dir|random|reload>")?;
            if f.eq_ignore_ascii_case("random") {
                CliAction::RandomWallpaper
            } else if f.eq_ignore_ascii_case("reload") {
                CliAction::Reload
            } else {
                CliAction::SetWallpaper { file: f, monitor }
            }
        }
        "closewp" => CliAction::CloseWallpaper { monitor },
        "seekwp" => CliAction::Seek {
            value: value.ok_or("seekwp requires --value <0..100|+n|-n>")?,
            monitor,
        },
        "pause" => CliAction::Pause(true),
        "resume" | "play" => CliAction::Pause(false),
        "toggle" => CliAction::TogglePause,
        "random" | "next" => CliAction::RandomWallpaper,
        "reload" => CliAction::Reload,
        "shutdown" | "exit" | "quit" => CliAction::Shutdown,
        "mute" => CliAction::SetVolume("0".to_string()),
        "unmute" => CliAction::SetVolume("75".to_string()),
        "app" | _ if verb.starts_with('-') || verb == "app" => {
            if shutdown {
                CliAction::Shutdown
            } else if let Some(s) = startup {
                CliAction::SetStartup(s)
            } else if let Some(p) = play {
                CliAction::Pause(!p)
            } else if let Some(v) = volume {
                if parsed.initial_file.is_some() {
                    CliAction::RunDaemon
                } else {
                    CliAction::SetVolume(v)
                }
            } else if let Some(l) = layout {
                CliAction::SetLayout(l)
            } else if let Some(sc) = scaler {
                if parsed.initial_file.is_some() {
                    CliAction::RunDaemon
                } else {
                    CliAction::SetScaler(sc)
                }
            } else if let Some(vis) = show_icons {
                CliAction::SetDesktopIcons(vis)
            } else {
                CliAction::RunDaemon
            }
        }
        _ => {
            // Bare file path passed directly
            parsed.initial_file = Some(args[0].clone());
            CliAction::RunDaemon
        }
    };

    Ok(parsed)
}

fn parse_bool(s: &str) -> Result<bool, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(format!("invalid bool: {s}")),
    }
}

pub fn print_help() {
    println!(
        "\
lively-rs {} — Ultra-low-RAM Rust wallpaper engine (Lively 2.2.x compatible)

USAGE:
  lively-rs [OPTIONS]                   Start daemon (restores Lively layout)
  lively-rs ui                          Open native dark-mode control panel (exits to 0 MB)
  lively-rs status                      Show running daemon status
  lively-rs list                        List wallpapers in Lively library
  lively-rs setwp --file <path|dir|random|reload> [--monitor <idx>]
  lively-rs closewp [--monitor <idx|-1>]
  lively-rs pause | resume | toggle
  lively-rs seekwp --value <0..100|+n|-n> [--monitor <idx>]
  lively-rs app --volume <0..100|+n|-n> | --play <bool> | --layout <per|span|duplicate>
                --scaler <none|fill|uniform|uniformFill> | --showIcons <bool>
                --startup <bool> | --shutdown <bool>
  lively-rs reload | random | shutdown

OPTIONS:
  --file <path>         Initial wallpaper file or Lively folder
  --backend <mf|mpv>    Video backend (default: mf = Media Foundation + D3D11)
  --scaler <mode>       none | fill | uniform | uniformFill | auto
  --no-tray             Run without system tray icon
  --no-restore          Don't auto-restore WallpaperLayout.json on startup
  --bench <seconds>     Run for N seconds, print frame & RAM diagnostics, then exit
  --unpaused            Ignore auto-pause rules (alias: --bench-ignore-pause)",
        env!("CARGO_PKG_VERSION")
    );
}
