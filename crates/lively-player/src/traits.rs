use anyhow::Result;
use lively_models::{GraphicsAdapterPref, WallpaperScaler};
use std::path::PathBuf;
use windows::Win32::Foundation::HWND;

/// Options passed when spawning any wallpaper player backend.
#[derive(Debug, Clone)]
pub struct PlayerOptions {
    pub file_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub scaler: WallpaperScaler,
    pub volume: i32,
    pub muted: bool,
    pub hw_accel: bool,
    pub prefer_mpv: bool,
    pub target_fps: u32,
    pub render_resolution_pct: u32,
    pub adapter_pref: GraphicsAdapterPref,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        Self {
            file_path: PathBuf::new(),
            width: 1920,
            height: 1080,
            scaler: WallpaperScaler::UniformFill,
            volume: 0,
            muted: true,
            hw_accel: true,
            prefer_mpv: false,
            target_fps: 30,
            render_resolution_pct: 100,
            adapter_pref: GraphicsAdapterPref::Integrated,
        }
    }
}

/// Uniform control interface implemented by all wallpaper playback backends.
pub trait WallpaperPlayer: Send {
    fn hwnd(&self) -> HWND;
    fn backend_name(&self) -> &'static str;
    fn pause(&mut self) -> Result<()>;
    fn resume(&mut self) -> Result<()>;
    fn is_paused(&self) -> bool;
    fn set_volume(&mut self, volume: i32) -> Result<()>;
    fn volume(&self) -> i32;
    fn set_muted(&mut self, muted: bool) -> Result<()>;
    fn is_muted(&self) -> bool;
    fn set_scaler(&mut self, scaler: WallpaperScaler);
    fn set_target_fps(&mut self, _fps: u32) {}
    fn set_resolution_scale(&mut self, _pct: u32) {}
    fn gpu_name(&self) -> String {
        String::new()
    }
    fn seek_percent(&mut self, percent: f64, relative: bool) -> Result<()>;
    fn resize(&mut self, width: u32, height: u32);
    fn position_duration(&self) -> (f64, f64);
    fn frames_rendered(&self) -> u64;
    fn close(&mut self);
}
