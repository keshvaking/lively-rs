use crate::enums::{ProcessMonitorAlgorithm, WallpaperArrangement, WallpaperScaler, WallpaperType};
use crate::graphics::{ExtendedSettings, GraphicsSettings, PlaylistSettings};
use serde::{Deserialize, Serialize};

/// Lightweight JSON-line IPC protocol over Windows Named Pipes (`\\.\pipe\lively-rs-<user>`),
/// replacing Lively's heavy gRPC/Protobuf/HTTP2 stack.
pub fn default_pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "default".to_string());
    let sanitized: String = user
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!(r"\\.\pipe\lively-rs-{}", sanitized)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcCommand {
    Ping,
    Status,
    ListLibrary,
    SetWallpaper {
        file: String,
        #[serde(default)]
        monitor: Option<i32>,
    },
    CloseWallpaper {
        #[serde(default)]
        monitor: Option<i32>,
    },
    Pause {
        paused: bool,
    },
    TogglePause,
    SetVolume {
        volume: String,
    },
    Seek {
        value: String,
        #[serde(default)]
        monitor: Option<i32>,
    },
    SetLayout {
        layout: WallpaperArrangement,
    },
    SetScaler {
        scaler: WallpaperScaler,
    },
    SetPauseAlgorithm {
        algorithm: ProcessMonitorAlgorithm,
    },
    SetFullscreenPause {
        pause: bool,
    },
    SetFocusPause {
        pause: bool,
    },
    SetBatteryPause {
        pause: bool,
    },
    SetPowerSaverPause {
        pause: bool,
    },
    SetRemoteDesktopPause {
        pause: bool,
    },
    SetAudioOnlyOnDesktop {
        enabled: bool,
    },
    SetMuted {
        muted: bool,
    },
    SetHwAccel {
        enabled: bool,
    },
    SetBackendPreferMpv {
        prefer_mpv: bool,
    },
    SetGraphics {
        settings: GraphicsSettings,
    },
    SetPlaylist {
        settings: PlaylistSettings,
    },
    SetHotkeysEnabled {
        enabled: bool,
    },
    SetDesktopIcons {
        visible: bool,
    },
    RandomWallpaper,
    Reload,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveWallpaperInfo {
    pub monitor_index: i32,
    pub device_name: String,
    pub title: String,
    pub file_path: String,
    pub wallpaper_type: WallpaperType,
    pub paused: bool,
    pub muted: bool,
    pub volume: i32,
    pub backend: String,
    pub position_sec: f64,
    pub duration_sec: f64,
    pub frames_rendered: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryItemSummary {
    pub title: String,
    pub info_dir: String,
    pub file_path: String,
    pub wallpaper_type: WallpaperType,
    #[serde(default)]
    pub thumbnail_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub version: String,
    pub pid: u32,
    pub paused_global: bool,
    #[serde(default)]
    pub muted_global: bool,
    pub arrangement: WallpaperArrangement,
    pub scaler: WallpaperScaler,
    pub volume_global: i32,
    #[serde(default)]
    pub audio_only_on_desktop: bool,
    #[serde(default)]
    pub pause_on_fullscreen: bool,
    #[serde(default)]
    pub pause_on_focus: bool,
    #[serde(default)]
    pub pause_on_battery: bool,
    #[serde(default)]
    pub pause_on_power_saver: bool,
    #[serde(default)]
    pub pause_on_remote_desktop: bool,
    #[serde(default)]
    pub hw_accel: bool,
    #[serde(default)]
    pub prefer_mpv: bool,
    #[serde(default)]
    pub active_gpu_name: String,
    #[serde(default)]
    pub wallpaper_dir: String,
    #[serde(default)]
    pub extended: ExtendedSettings,
    pub raised_desktop: bool,
    pub algorithm: String,
    pub wallpapers: Vec<ActiveWallpaperInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Ok {
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    Status(DaemonStatus),
    Library {
        items: Vec<LibraryItemSummary>,
    },
    Error {
        message: String,
    },
}
