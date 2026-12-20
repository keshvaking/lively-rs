use crate::enums::*;
use crate::rect::ScreenRect;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Matches `IntPtr` serialized by Newtonsoft as `{ "value": 65537 }` or integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HMonitorRef {
    pub value: isize,
}

impl Serialize for HMonitorRef {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("HMonitorRef", 1)?;
        s.serialize_field("value", &self.value)?;
        s.end()
    }
}

impl<'de> Deserialize<'de> for HMonitorRef {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Num(isize),
            Obj { value: isize },
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Num(value) => Self { value },
            Repr::Obj { value } => Self { value },
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct DisplayMonitor {
    #[serde(rename = "isStale")]
    pub is_stale: bool,
    pub bounds: ScreenRect,
    pub device_id: String,
    pub device_name: String,
    pub display_name: String,
    #[serde(rename = "HMonitor")]
    pub h_monitor: HMonitorRef,
    pub index: i32,
    pub is_primary: bool,
    pub working_area: ScreenRect,
}

impl PartialEq for DisplayMonitor {
    fn eq(&self, other: &Self) -> bool {
        self.device_id == other.device_id
    }
}
impl Eq for DisplayMonitor {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SettingsModel {
    pub app_version: String,
    pub app_previous_version: String,
    pub language: String,
    pub startup: bool,
    pub generate_tile: bool,
    pub lively_zip_generate: bool,
    pub water_mark_tile: bool,
    pub is_first_run: bool,
    pub control_panel_opened: bool,
    pub app_focus_pause: AppRules,
    pub app_fullscreen_pause: AppRules,
    pub battery_pause: AppRules,
    pub remote_desktop_pause: AppRules,
    pub power_save_mode_pause: AppRules,
    pub display_pause_settings: DisplayPause,
    pub process_monitor_algorithm: ProcessMonitorAlgorithm,
    pub live_tile: bool,
    pub scaler_video: WallpaperScaler,
    pub scaler_gif: WallpaperScaler,
    pub wallpaper_arrangement: WallpaperArrangement,
    #[serde(rename = "SavedURL")]
    pub saved_url: String,
    pub ignore_update_tag: Option<String>,
    pub process_timer_interval: i32,
    pub wallpaper_wait_time: i32,
    pub safe_shutdown: bool,
    pub is_restart: bool,
    pub input_forward: InputForwardMode,
    pub mouse_input_mov_always: bool,
    pub tile_size: i32,
    pub display_identification: DisplayIdentificationMode,
    pub video_player: LivelyMediaPlayer,
    pub video_player_hw_accel: bool,
    pub gif_player: LivelyGifPlayer,
    pub picture_player: LivelyPicturePlayer,
    pub web_browser: LivelyWebBrowser,
    pub gif_capture: bool,
    pub multi_file_auto_import: bool,
    pub selected_display: Option<DisplayMonitor>,
    #[serde(rename = "UIMode")]
    pub ui_mode: LivelyGuiState,
    pub wallpaper_dir: String,
    pub wallpaper_dir_move_existing_wallpaper_new_dir: bool,
    pub sys_tray_icon: bool,
    pub auto_detect_online_streams: bool,
    pub extract_stream_meta_data: bool,
    pub web_debug_port: String,
    pub wallpaper_bundle_version: i32,
    pub stream_quality: StreamQualitySuggestion,
    pub audio_volume_global: i32,
    pub audio_only_on_desktop: bool,
    pub wallpaper_scaling: WallpaperScaler,
    pub cef_disk_cache: bool,
    pub debug_menu: bool,
    pub is_beta_opt_in: bool,
    pub application_theme: AppTheme,
    pub lock_screen_auto_wallpaper: bool,
    pub desktop_auto_wallpaper: bool,
    pub system_taskbar_theme: TaskbarTheme,
    pub screensaver_type: ScreensaverType,
    /// Preserves exact Lively JSON typo `ScreensaverArragement` (missing `n`).
    pub screensaver_arragement: WallpaperArrangement,
    pub screensaver_idle_delay: ScreensaverIdleTime,
    pub screensaver_oled_warning: bool,
    pub screensaver_empty_screen_show_black: bool,
    pub screensaver_lock_on_resume: bool,
    pub screensaver_global_volume: i32,
    pub screensaver_fade_in: bool,
    pub screensaver_grace_period: i32,
    pub screensaver_lock_wait_timeout: i32,
    pub screensaver_audio_idle_check: bool,
    #[serde(rename = "KeepAwakeUI")]
    pub keep_awake_ui: bool,
    pub remember_selected_screen: bool,
    pub is_worker_w_parent: bool,
    pub is_restart_after_lockscreen: bool,
    pub is_updated: bool,
    pub is_updated_notify: bool,
    pub visualizer_audio_device_id: String,
    pub is_screensaver_plugin_notify: bool,
    pub application_theme_background_path: Option<String>,
    pub application_theme_background: AppThemeBackground,
    pub theme_bundle_version: i32,
    pub taskbar_crash_time_out_delay: i32,
    pub process_monitor_grid_tile_coverage_threshold: f64,
    pub process_monitor_grid_tile_size: i32,
    pub video_target_color_space_mode: TargetColorspaceHintMode,
    pub display_audio_output: DisplayAudioMode,
    pub selected_audio_output_display: Option<DisplayMonitor>,
}

impl Default for SettingsModel {
    fn default() -> Self {
        let default_wp_dir = default_lively_data_dir()
            .join("Library")
            .to_string_lossy()
            .into_owned();
        Self {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            app_previous_version: String::new(),
            language: String::new(),
            startup: true,
            generate_tile: true,
            lively_zip_generate: false,
            water_mark_tile: true,
            is_first_run: true,
            control_panel_opened: false,
            app_focus_pause: AppRules::Ignore,
            app_fullscreen_pause: AppRules::Pause,
            battery_pause: AppRules::Ignore,
            remote_desktop_pause: AppRules::Pause,
            power_save_mode_pause: AppRules::Ignore,
            display_pause_settings: DisplayPause::PerDisplay,
            process_monitor_algorithm: ProcessMonitorAlgorithm::Grid,
            live_tile: false,
            scaler_video: WallpaperScaler::Fill,
            scaler_gif: WallpaperScaler::Fill,
            wallpaper_arrangement: WallpaperArrangement::Per,
            saved_url: "https://livelywallpaper.net/demo".to_string(),
            ignore_update_tag: None,
            process_timer_interval: 500,
            wallpaper_wait_time: 20_000,
            safe_shutdown: true,
            is_restart: false,
            input_forward: InputForwardMode::Mouse,
            mouse_input_mov_always: true,
            tile_size: 1,
            display_identification: DisplayIdentificationMode::DeviceId,
            video_player: LivelyMediaPlayer::Wmf,
            video_player_hw_accel: true,
            gif_player: LivelyGifPlayer::Mpv,
            picture_player: LivelyPicturePlayer::Mpv,
            web_browser: LivelyWebBrowser::WebView2,
            gif_capture: true,
            multi_file_auto_import: true,
            selected_display: None,
            ui_mode: LivelyGuiState::Normal,
            wallpaper_dir: default_wp_dir,
            wallpaper_dir_move_existing_wallpaper_new_dir: true,
            sys_tray_icon: true,
            auto_detect_online_streams: true,
            extract_stream_meta_data: true,
            web_debug_port: String::new(),
            wallpaper_bundle_version: -1,
            stream_quality: StreamQualitySuggestion::High,
            audio_volume_global: 75,
            audio_only_on_desktop: true,
            wallpaper_scaling: WallpaperScaler::Fill,
            cef_disk_cache: false,
            debug_menu: false,
            is_beta_opt_in: false,
            application_theme: AppTheme::Dark,
            lock_screen_auto_wallpaper: false,
            desktop_auto_wallpaper: false,
            system_taskbar_theme: TaskbarTheme::None,
            screensaver_type: ScreensaverType::Wallpaper,
            screensaver_arragement: WallpaperArrangement::Per,
            screensaver_idle_delay: ScreensaverIdleTime::None,
            screensaver_oled_warning: false,
            screensaver_empty_screen_show_black: true,
            screensaver_lock_on_resume: false,
            screensaver_global_volume: 0,
            screensaver_fade_in: false,
            screensaver_grace_period: 5,
            screensaver_lock_wait_timeout: 5,
            screensaver_audio_idle_check: true,
            keep_awake_ui: false,
            remember_selected_screen: true,
            is_worker_w_parent: false,
            is_restart_after_lockscreen: false,
            is_updated: false,
            is_updated_notify: false,
            visualizer_audio_device_id: String::new(),
            is_screensaver_plugin_notify: true,
            application_theme_background_path: None,
            application_theme_background: AppThemeBackground::DefaultMica,
            theme_bundle_version: -1,
            taskbar_crash_time_out_delay: 30,
            process_monitor_grid_tile_coverage_threshold: 0.05,
            process_monitor_grid_tile_size: 50,
            video_target_color_space_mode: TargetColorspaceHintMode::Target,
            display_audio_output: DisplayAudioMode::All,
            selected_audio_output_display: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct WallpaperLayoutModel {
    pub lively_screen: DisplayMonitor,
    pub lively_info_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct ApplicationRulesModel {
    pub app_name: String,
    pub rule: AppRules,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct LivelyInfoModel {
    pub app_version: String,
    pub title: Option<String>,
    pub thumbnail: Option<String>,
    pub preview: Option<String>,
    pub desc: Option<String>,
    pub author: Option<String>,
    pub license: Option<String>,
    pub contact: Option<String>,
    #[serde(rename = "Type")]
    pub wallpaper_type: WallpaperType,
    pub file_name: Option<String>,
    pub arguments: Option<String>,
    pub is_absolute_path: bool,
    pub id: Option<String>,
    pub tags: Option<Vec<String>>,
    pub version: i32,
}

impl Default for LivelyInfoModel {
    fn default() -> Self {
        Self {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            title: None,
            thumbnail: None,
            preview: None,
            desc: None,
            author: None,
            license: None,
            contact: None,
            wallpaper_type: WallpaperType::Web,
            file_name: None,
            arguments: None,
            is_absolute_path: false,
            id: None,
            tags: None,
            version: 0,
        }
    }
}

/// Returns `%LOCALAPPDATA%\Lively Wallpaper` (original Lively data dir, read-compatible).
pub fn default_lively_data_dir() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app_data).join("Lively Wallpaper")
    } else {
        PathBuf::from(".").join("Lively Wallpaper")
    }
}

/// Returns `%LOCALAPPDATA%\lively-rs` (isolated writable config dir so original Lively stays untouched).
pub fn default_rs_config_dir() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app_data).join("lively-rs")
    } else {
        PathBuf::from(".").join("lively-rs")
    }
}

pub fn load_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read JSON file {}", path.display()))?;
    // Strip UTF-8 BOM if present (Newtonsoft/Windows sometimes emits BOM).
    let trimmed = content.strip_prefix('\u{feff}').unwrap_or(&content);
    serde_json::from_str(trimmed)
        .with_context(|| format!("failed to parse JSON file {}", path.display()))
}

pub fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    use std::io::Write;

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let data = serde_json::to_string_pretty(value).context("failed to serialize JSON")?;

    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    let write_res = (|| -> Result<()> {
        let mut file = fs::File::create(&tmp_path)
            .with_context(|| format!("failed to create temp JSON file {}", tmp_path.display()))?;
        file.write_all(data.as_bytes())
            .with_context(|| format!("failed to write temp JSON file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to sync temp JSON file {}", tmp_path.display()))?;
        drop(file);
        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "failed to replace JSON file {} with {}",
                path.display(),
                tmp_path.display()
            )
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

pub fn load_settings_with_fallback(rs_dir: &Path, lively_dir: &Path) -> SettingsModel {
    let rs_path = rs_dir.join("Settings.json");
    if rs_path.exists() {
        if let Ok(s) = load_json::<SettingsModel>(&rs_path) {
            return s;
        }
    }
    let lively_path = lively_dir.join("Settings.json");
    if lively_path.exists() {
        if let Ok(s) = load_json::<SettingsModel>(&lively_path) {
            return s;
        }
    }
    SettingsModel::default()
}

pub fn load_layout_with_fallback(rs_dir: &Path, lively_dir: &Path) -> Vec<WallpaperLayoutModel> {
    let rs_path = rs_dir.join("WallpaperLayout.json");
    if rs_path.exists() {
        if let Ok(v) = load_json::<Vec<WallpaperLayoutModel>>(&rs_path) {
            return v;
        }
    }
    let lively_path = lively_dir.join("WallpaperLayout.json");
    if lively_path.exists() {
        if let Ok(v) = load_json::<Vec<WallpaperLayoutModel>>(&lively_path) {
            return v;
        }
    }
    Vec::new()
}

pub fn load_app_rules_with_fallback(rs_dir: &Path, lively_dir: &Path) -> Vec<ApplicationRulesModel> {
    let rs_path = rs_dir.join("AppRules.json");
    if rs_path.exists() {
        if let Ok(v) = load_json::<Vec<ApplicationRulesModel>>(&rs_path) {
            return v;
        }
    }
    let lively_path = lively_dir.join("AppRules.json");
    if lively_path.exists() {
        if let Ok(v) = load_json::<Vec<ApplicationRulesModel>>(&lively_path) {
            return v;
        }
    }
    Vec::new()
}
