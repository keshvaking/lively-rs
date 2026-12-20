use lively_models::{
    AppRules, ApplicationRulesModel, DisplayAudioMode, DisplayMonitor, DisplayPause,
    ProcessMonitorAlgorithm, ScreenRect, SettingsModel, WallpaperArrangement,
};

/// Default coverage ratio above which a single window is treated as covering a display.
pub const DEFAULT_FULLSCREEN_THRESHOLD: f64 = 0.95;

/// Shell / desktop / overlay window classes ignored by Lively's playback monitor.
pub const EXCLUDED_DESKTOP_CLASSES: &[&str] = &[
    "WorkerW",
    "Progman",
    "Windows.UI.Core.CoreWindow",
    "MultitaskingViewFrame",
    "XamlExplorerHostIslandWindow",
    "WindowsDashboard",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "RainmeterMeterWindow",
    "_cls_desk_",
];

/// Returns `true` if `class_name` matches one of [`EXCLUDED_DESKTOP_CLASSES`] (case-insensitive).
pub fn is_excluded_desktop_class(class_name: &str) -> bool {
    EXCLUDED_DESKTOP_CLASSES
        .iter()
        .any(|c| c.eq_ignore_ascii_case(class_name))
}

/// Per-display playback and audio volume decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayDecision {
    pub device_id: String,
    pub should_pause: bool,
    pub volume: i32,
}

/// Combined playback decision produced by [`evaluate_playback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackDecision {
    pub pause_all: bool,
    pub per_display: Vec<DisplayDecision>,
}

/// System-wide state flags sampled before evaluating window rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SystemSnapshot {
    pub always_paused: bool,
    pub is_lock_screen: bool,
    pub is_remote_session: bool,
    pub on_battery: bool,
    pub battery_saver_on: bool,
}

/// Snapshot of a single Win32 window relevant to playback decisions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowSample {
    pub hwnd: isize,
    pub class_name: String,
    pub exe_stem: String,
    pub rect: ScreenRect,
    pub is_zoomed: bool,
    pub monitor_device_id: String,
}

/// Returns `true` if the intersection of `window_rect` and `working_area` covers
/// at least `threshold` (0.0..=1.0) of `working_area`.
pub fn is_rect_covering_display(
    window_rect: ScreenRect,
    working_area: ScreenRect,
    threshold: f64,
) -> bool {
    let display_area = working_area.area();
    if display_area <= 0 {
        return false;
    }
    let inter = window_rect.intersection(working_area);
    let ratio = inter.area() as f64 / display_area as f64;
    ratio >= threshold
}

/// Matches Lively's grid coverage algorithm:
/// 1. If any single rect covers `>= 0.95` of `working_area`, returns `true` immediately.
/// 2. Otherwise divides `working_area` into `tile_size` px tiles (returning `false` if `tile_size <= 0`),
///    clamps `tile_size` to at least 8 px (and grows if needed to bound total tile count),
///    marks only tile indices overlapped by each `rect` in O(tiles_covered), and returns `true` iff
///    `(total - covered) / total <= uncovered_threshold`.
pub fn is_display_covered_by_grid(
    rects: &[ScreenRect],
    working_area: ScreenRect,
    tile_size: i32,
    uncovered_threshold: f64,
) -> bool {
    const MIN_TILE_SIZE: i64 = 8;
    const MAX_GRID_TILES: i64 = 250_000;

    if working_area.is_empty() || rects.is_empty() {
        return false;
    }

    if rects
        .iter()
        .any(|&r| is_rect_covering_display(r, working_area, DEFAULT_FULLSCREEN_THRESHOLD))
    {
        return true;
    }

    if tile_size <= 0 {
        return false;
    }

    let wa_left = working_area.left() as i64;
    let wa_top = working_area.top() as i64;
    let wa_right = working_area.right() as i64;
    let wa_bottom = working_area.bottom() as i64;
    let wa_w = working_area.width as i64;
    let wa_h = working_area.height as i64;

    let mut step = (tile_size as i64).max(MIN_TILE_SIZE);
    let (cols, rows) = loop {
        let c = (wa_w + step - 1) / step;
        let r = (wa_h + step - 1) / step;
        if c.saturating_mul(r) <= MAX_GRID_TILES || step >= wa_w.max(wa_h) {
            break (c, r);
        }
        step = step.saturating_mul(2);
    };

    let total_i64 = cols.saturating_mul(rows);
    if total_i64 <= 0 {
        return false;
    }
    let total = total_i64 as usize;
    let cols_usize = cols as usize;
    let mut bits = vec![0u64; (total + 63) / 64];
    let mut covered: usize = 0;

    let tile_center_x = |col: i64| -> i64 {
        let tx0 = wa_left + col * step;
        let tx1 = (tx0 + step).min(wa_right);
        tx0 + (tx1 - tx0) / 2
    };
    let tile_center_y = |row: i64| -> i64 {
        let ty0 = wa_top + row * step;
        let ty1 = (ty0 + step).min(wa_bottom);
        ty0 + (ty1 - ty0) / 2
    };

    for &r in rects {
        let inter = r.intersection(working_area);
        if inter.is_empty() {
            continue;
        }
        let ix0 = inter.left() as i64;
        let ix1 = inter.right() as i64;
        let iy0 = inter.top() as i64;
        let iy1 = inter.bottom() as i64;

        let mut c0 = ((ix0 - wa_left) / step).clamp(0, cols - 1);
        let mut c1 = ((ix1 - 1 - wa_left) / step).clamp(0, cols - 1);
        if c0 <= c1 && tile_center_x(c0) < ix0 {
            c0 += 1;
        }
        if c0 <= c1 && tile_center_x(c1) >= ix1 {
            c1 -= 1;
        }
        if c0 > c1 {
            continue;
        }

        let mut r0 = ((iy0 - wa_top) / step).clamp(0, rows - 1);
        let mut r1 = ((iy1 - 1 - wa_top) / step).clamp(0, rows - 1);
        if r0 <= r1 && tile_center_y(r0) < iy0 {
            r0 += 1;
        }
        if r0 <= r1 && tile_center_y(r1) >= iy1 {
            r1 -= 1;
        }
        if r0 > r1 {
            continue;
        }

        for row in r0..=r1 {
            let row_offset = row as usize * cols_usize;
            for col in c0..=c1 {
                let idx = row_offset + col as usize;
                let word = &mut bits[idx >> 6];
                let mask = 1u64 << (idx & 63);
                if (*word & mask) == 0 {
                    *word |= mask;
                    covered += 1;
                }
            }
        }

        if covered == total {
            return true;
        }
    }

    let uncovered_ratio = (total - covered) as f64 / total as f64;
    uncovered_ratio <= uncovered_threshold
}

/// Returns `true` if `exe_stem` matches an explicit [`AppRules::Pause`] rule (case-insensitive).
/// Rules with `Ignore` or `Kill` return `false`.
pub fn matches_pause_rule(exe_stem: &str, app_rules: &[ApplicationRulesModel]) -> bool {
    if exe_stem.is_empty() {
        return false;
    }
    app_rules
        .iter()
        .any(|rule| rule.rule == AppRules::Pause && rule.app_name.eq_ignore_ascii_case(exe_stem))
}

/// Returns `true` if global system state requires pausing all wallpapers.
pub fn should_pause_for_system(settings: &SettingsModel, sys: &SystemSnapshot) -> bool {
    sys.always_paused
        || sys.is_lock_screen
        || (sys.is_remote_session && settings.remote_desktop_pause == AppRules::Pause)
        || (sys.on_battery && settings.battery_pause == AppRules::Pause)
        || (sys.battery_saver_on && settings.power_save_mode_pause == AppRules::Pause)
}

fn mark_display_paused(displays: &[DisplayMonitor], paused: &mut [bool], device_id: &str) {
    if device_id.is_empty() {
        return;
    }
    for (idx, d) in displays.iter().enumerate() {
        if d.device_id == device_id {
            paused[idx] = true;
        }
    }
}

fn mark_all_paused(paused: &mut [bool]) {
    for p in paused {
        *p = true;
    }
}

fn pause_game_mode_target(
    displays: &[DisplayMonitor],
    paused: &mut [bool],
    foreground: Option<&WindowSample>,
) {
    if let Some(fg) = foreground {
        if displays.iter().any(|d| d.device_id == fg.monitor_device_id) {
            mark_display_paused(displays, paused, &fg.monitor_device_id);
            return;
        }
    }
    mark_all_paused(paused);
}

fn pause_all_decision(displays: &[DisplayMonitor]) -> PlaybackDecision {
    PlaybackDecision {
        pause_all: true,
        per_display: displays
            .iter()
            .map(|d| DisplayDecision {
                device_id: d.device_id.clone(),
                should_pause: true,
                volume: 0,
            })
            .collect(),
    }
}

fn resolve_selected_audio_device_id<'a>(
    settings: &SettingsModel,
    displays: &'a [DisplayMonitor],
) -> Option<&'a str> {
    if let Some(sel) = settings.selected_audio_output_display.as_ref() {
        if let Some(found) = displays.iter().find(|d| d.device_id == sel.device_id) {
            return Some(found.device_id.as_str());
        }
    }
    displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first())
        .map(|d| d.device_id.as_str())
}

fn display_has_visible_app_window(visible_windows: &[WindowSample], display: &DisplayMonitor) -> bool {
    visible_windows.iter().any(|w| {
        if is_excluded_desktop_class(&w.class_name) {
            return false;
        }
        if !w.monitor_device_id.is_empty() {
            w.monitor_device_id == display.device_id
        } else {
            !w.rect.intersection(display.working_area).is_empty()
        }
    })
}

/// Evaluates Lively's complete playback, pause, and audio decision engine.
pub fn evaluate_playback(
    settings: &SettingsModel,
    app_rules: &[ApplicationRulesModel],
    displays: &[DisplayMonitor],
    sys: &SystemSnapshot,
    foreground: Option<&WindowSample>,
    visible_windows: &[WindowSample],
    game_mode_d3d_fullscreen: bool,
) -> PlaybackDecision {
    if should_pause_for_system(settings, sys) {
        return pause_all_decision(displays);
    }

    let global_vol = settings.audio_volume_global.clamp(0, 100);

    // GameMode matches Lively Playback.cs: only checks D3D fullscreen to pause all,
    // otherwise plays all at global volume (ignoring app rules, focus, fullscreen,
    // display pause, audio-only-on-desktop, and display audio selection).
    if settings.process_monitor_algorithm == ProcessMonitorAlgorithm::GameMode {
        let should_pause = game_mode_d3d_fullscreen;
        let volume = if should_pause { 0 } else { global_vol };
        return PlaybackDecision {
            pause_all: should_pause,
            per_display: displays
                .iter()
                .map(|d| DisplayDecision {
                    device_id: d.device_id.clone(),
                    should_pause,
                    volume,
                })
                .collect(),
        };
    }

    let mut paused = vec![false; displays.len()];
    let mut force_pause_all = false;
    let fg_is_desktop = foreground.is_none_or(|fg| is_excluded_desktop_class(&fg.class_name));
    let fg_app = foreground.filter(|fg| !is_excluded_desktop_class(&fg.class_name));
    let fullscreen_pause_enabled = settings.app_fullscreen_pause == AppRules::Pause;
    let focus_pause_enabled = fullscreen_pause_enabled && settings.app_focus_pause == AppRules::Pause;

    match settings.process_monitor_algorithm {
        ProcessMonitorAlgorithm::Foreground => {
            if let Some(fg) = fg_app {
                if matches_pause_rule(&fg.exe_stem, app_rules) {
                    force_pause_all = true;
                } else if fullscreen_pause_enabled {
                    if focus_pause_enabled {
                        mark_display_paused(displays, &mut paused, &fg.monitor_device_id);
                    } else {
                        for (idx, d) in displays.iter().enumerate() {
                            if d.device_id == fg.monitor_device_id
                                && (fg.is_zoomed
                                    || game_mode_d3d_fullscreen
                                    || is_rect_covering_display(
                                        fg.rect,
                                        d.working_area,
                                        DEFAULT_FULLSCREEN_THRESHOLD,
                                    ))
                            {
                                paused[idx] = true;
                            }
                        }
                    }
                }
            }
            if !force_pause_all
                && game_mode_d3d_fullscreen
                && fullscreen_pause_enabled
                && !paused.iter().any(|&p| p)
            {
                pause_game_mode_target(displays, &mut paused, fg_app);
            }
        }
        ProcessMonitorAlgorithm::All => {
            if let Some(fg) = fg_app {
                if matches_pause_rule(&fg.exe_stem, app_rules) {
                    force_pause_all = true;
                } else if fullscreen_pause_enabled {
                    if focus_pause_enabled {
                        mark_display_paused(displays, &mut paused, &fg.monitor_device_id);
                    }
                    for (idx, d) in displays.iter().enumerate() {
                        if d.device_id == fg.monitor_device_id
                            && (fg.is_zoomed
                                || is_rect_covering_display(
                                    fg.rect,
                                    d.working_area,
                                    DEFAULT_FULLSCREEN_THRESHOLD,
                                ))
                        {
                            paused[idx] = true;
                        }
                    }
                }
            }

            if !force_pause_all {
                for w in visible_windows {
                    if is_excluded_desktop_class(&w.class_name) {
                        continue;
                    }
                    if matches_pause_rule(&w.exe_stem, app_rules) {
                        force_pause_all = true;
                        break;
                    }
                    if fullscreen_pause_enabled {
                        for (idx, d) in displays.iter().enumerate() {
                            if d.device_id == w.monitor_device_id
                                && (w.is_zoomed
                                    || is_rect_covering_display(
                                        w.rect,
                                        d.working_area,
                                        DEFAULT_FULLSCREEN_THRESHOLD,
                                    ))
                            {
                                paused[idx] = true;
                            }
                        }
                    }
                }
            }

            if !force_pause_all && game_mode_d3d_fullscreen && fullscreen_pause_enabled {
                pause_game_mode_target(displays, &mut paused, fg_app);
            }
        }
        ProcessMonitorAlgorithm::Grid => {
            if let Some(fg) = fg_app {
                if matches_pause_rule(&fg.exe_stem, app_rules) {
                    force_pause_all = true;
                } else if focus_pause_enabled {
                    mark_display_paused(displays, &mut paused, &fg.monitor_device_id);
                }
            }

            if !force_pause_all {
                for w in visible_windows {
                    if is_excluded_desktop_class(&w.class_name) {
                        continue;
                    }
                    if matches_pause_rule(&w.exe_stem, app_rules) {
                        force_pause_all = true;
                        break;
                    }
                }
            }

            if !force_pause_all && fullscreen_pause_enabled {
                let mut display_rects: Vec<ScreenRect> = Vec::new();
                for (idx, d) in displays.iter().enumerate() {
                    if paused[idx] {
                        continue;
                    }
                    display_rects.clear();
                    let mut zoomed_on_display = false;
                    for w in visible_windows {
                        if is_excluded_desktop_class(&w.class_name) {
                            continue;
                        }
                        if w.is_zoomed && w.monitor_device_id == d.device_id {
                            zoomed_on_display = true;
                            break;
                        }
                        if !w.rect.intersection(d.working_area).is_empty() {
                            display_rects.push(w.rect);
                        }
                    }
                    if zoomed_on_display
                        || is_display_covered_by_grid(
                            &display_rects,
                            d.working_area,
                            settings.process_monitor_grid_tile_size,
                            settings.process_monitor_grid_tile_coverage_threshold,
                        )
                    {
                        paused[idx] = true;
                    }
                }

                if game_mode_d3d_fullscreen {
                    pause_game_mode_target(displays, &mut paused, fg_app);
                }
            }
        }
        ProcessMonitorAlgorithm::GameMode => unreachable!("handled above"),
    }

    if force_pause_all {
        return pause_all_decision(displays);
    }

    let effective_pause_mode = match settings.wallpaper_arrangement {
        WallpaperArrangement::Duplicate => DisplayPause::All,
        WallpaperArrangement::Per | WallpaperArrangement::Span => settings.display_pause_settings,
    };

    let any_paused = if displays.is_empty() {
        game_mode_d3d_fullscreen && fullscreen_pause_enabled
    } else {
        paused.iter().any(|&p| p)
    };
    let all_paused = !displays.is_empty() && paused.iter().all(|&p| p);

    let pause_all = match effective_pause_mode {
        DisplayPause::All => any_paused,
        DisplayPause::PerDisplay => all_paused,
    };

    let effective_audio_mode = match settings.wallpaper_arrangement {
        WallpaperArrangement::Span | WallpaperArrangement::Duplicate => DisplayAudioMode::All,
        WallpaperArrangement::Per => settings.display_audio_output,
    };
    let selected_audio_device_id = match effective_audio_mode {
        DisplayAudioMode::All => None,
        DisplayAudioMode::Selection => resolve_selected_audio_device_id(settings, displays),
    };
    let per_display_desktop_check = matches!(
        settings.process_monitor_algorithm,
        ProcessMonitorAlgorithm::All | ProcessMonitorAlgorithm::Grid
    );

    let per_display = displays
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            let should_pause = match (effective_pause_mode, settings.wallpaper_arrangement) {
                (DisplayPause::All, _) => pause_all,
                (DisplayPause::PerDisplay, WallpaperArrangement::Span) => all_paused,
                (DisplayPause::PerDisplay, _) => paused[idx],
            };
            let audio_display_allowed = match effective_audio_mode {
                DisplayAudioMode::All => true,
                DisplayAudioMode::Selection => selected_audio_device_id == Some(d.device_id.as_str()),
            };
            let audio_allowed_by_desktop = if !settings.audio_only_on_desktop {
                true
            } else if per_display_desktop_check {
                !display_has_visible_app_window(visible_windows, d)
            } else {
                fg_is_desktop
            };
            let volume = if should_pause || !audio_allowed_by_desktop || !audio_display_allowed {
                0
            } else {
                global_vol
            };
            DisplayDecision {
                device_id: d.device_id.clone(),
                should_pause,
                volume,
            }
        })
        .collect();

    PlaybackDecision {
        pause_all,
        per_display,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lively_models::HMonitorRef;

    fn make_display(id: &str, x: i32, y: i32, w: i32, h: i32) -> DisplayMonitor {
        let rect = ScreenRect::new(x, y, w, h);
        DisplayMonitor {
            is_stale: false,
            bounds: rect,
            device_id: id.to_string(),
            device_name: id.to_string(),
            display_name: id.to_string(),
            h_monitor: HMonitorRef { value: 0 },
            index: 0,
            is_primary: x == 0 && y == 0,
            working_area: rect,
        }
    }

    fn make_window(
        class_name: &str,
        exe_stem: &str,
        rect: ScreenRect,
        is_zoomed: bool,
        monitor_device_id: &str,
    ) -> WindowSample {
        WindowSample {
            hwnd: 1,
            class_name: class_name.to_string(),
            exe_stem: exe_stem.to_string(),
            rect,
            is_zoomed,
            monitor_device_id: monitor_device_id.to_string(),
        }
    }

    fn base_settings() -> SettingsModel {
        SettingsModel {
            app_focus_pause: AppRules::Ignore,
            app_fullscreen_pause: AppRules::Pause,
            battery_pause: AppRules::Ignore,
            remote_desktop_pause: AppRules::Pause,
            power_save_mode_pause: AppRules::Ignore,
            display_pause_settings: DisplayPause::PerDisplay,
            wallpaper_arrangement: WallpaperArrangement::Per,
            process_monitor_algorithm: ProcessMonitorAlgorithm::Foreground,
            process_monitor_grid_tile_size: 50,
            process_monitor_grid_tile_coverage_threshold: 0.05,
            audio_only_on_desktop: true,
            display_audio_output: DisplayAudioMode::All,
            audio_volume_global: 80,
            ..SettingsModel::default()
        }
    }

    #[test]
    fn excluded_desktop_classes_case_insensitive() {
        assert!(is_excluded_desktop_class("WorkerW"));
        assert!(is_excluded_desktop_class("workerw"));
        assert!(is_excluded_desktop_class("PROGMAN"));
        assert!(is_excluded_desktop_class("shell_traywnd"));
        assert!(is_excluded_desktop_class("Shell_SecondaryTrayWnd"));
        assert!(is_excluded_desktop_class("windows.ui.core.corewindow"));
        assert!(is_excluded_desktop_class("_CLS_DESK_"));
        assert!(is_excluded_desktop_class("RainmeterMeterWindow"));
        assert!(!is_excluded_desktop_class("Chrome_WidgetWin_1"));
        assert!(!is_excluded_desktop_class("Notepad"));
        assert!(!is_excluded_desktop_class(""));
    }

    #[test]
    fn system_state_short_circuits() {
        let mut settings = base_settings();
        settings.battery_pause = AppRules::Pause;
        settings.power_save_mode_pause = AppRules::Pause;
        let displays = vec![make_display("D1", 0, 0, 1920, 1080)];

        let cases = [
            SystemSnapshot {
                always_paused: true,
                ..Default::default()
            },
            SystemSnapshot {
                is_lock_screen: true,
                ..Default::default()
            },
            SystemSnapshot {
                is_remote_session: true,
                ..Default::default()
            },
            SystemSnapshot {
                on_battery: true,
                ..Default::default()
            },
            SystemSnapshot {
                battery_saver_on: true,
                ..Default::default()
            },
        ];

        for sys in cases {
            assert!(should_pause_for_system(&settings, &sys));
            let dec = evaluate_playback(&settings, &[], &displays, &sys, None, &[], false);
            assert!(dec.pause_all);
            assert!(dec.per_display[0].should_pause);
            assert_eq!(dec.per_display[0].volume, 0);
        }

        // Ignoring battery/saver/RDP should not pause.
        settings.battery_pause = AppRules::Ignore;
        settings.power_save_mode_pause = AppRules::Ignore;
        settings.remote_desktop_pause = AppRules::Ignore;
        let active_sys = SystemSnapshot {
            on_battery: true,
            battery_saver_on: true,
            is_remote_session: true,
            ..Default::default()
        };
        assert!(!should_pause_for_system(&settings, &active_sys));
        let dec = evaluate_playback(&settings, &[], &displays, &active_sys, None, &[], false);
        assert!(!dec.pause_all);
        assert!(!dec.per_display[0].should_pause);
        assert_eq!(dec.per_display[0].volume, 80);
    }

    #[test]
    fn grid_coverage_cases() {
        let wa = ScreenRect::new(0, 0, 1000, 1000);

        // Empty rects -> not covered
        assert!(!is_display_covered_by_grid(&[], wa, 50, 0.05));

        // Single maximized rect -> covered directly
        assert!(is_display_covered_by_grid(&[wa], wa, 50, 0.05));

        // Two side-by-side windows covering 96% (gap = 40px out of 1000px = 4% uncovered <= 5%)
        // Choose 20x20 grid (50px tiles): left covers 0..480 (10 tile centers: 25..475),
        // right covers 520..1000 (10 tile centers: 525..975) -> 100% tile centers covered.
        let left_96 = ScreenRect::new(0, 0, 480, 1000);
        let right_96 = ScreenRect::new(520, 0, 480, 1000);
        assert!(is_display_covered_by_grid(
            &[left_96, right_96],
            wa,
            50,
            0.05
        ));

        // Gap leaving > 5% uncovered (e.g. 200px gap out of 1000px = 20% uncovered)
        let left_gap = ScreenRect::new(0, 0, 400, 1000);
        let right_gap = ScreenRect::new(600, 0, 400, 1000);
        assert!(!is_display_covered_by_grid(
            &[left_gap, right_gap],
            wa,
            50,
            0.05
        ));

        // Tiny rect that lies strictly inside a tile without hitting its center
        let tiny_wa = ScreenRect::new(0, 0, 100, 100);
        let miss_center = ScreenRect::new(40, 0, 5, 100);
        assert!(!is_display_covered_by_grid(&[miss_center], tiny_wa, 50, 0.99));

        // Overlapping rects do not double-count covered tiles
        let left_half = ScreenRect::new(0, 0, 500, 1000);
        assert!(!is_display_covered_by_grid(
            &[left_half, left_half, left_half],
            wa,
            50,
            0.05
        ));

        // Invalid tile_size (0 and negative) safely returns false for non-fullscreen rects
        let half = ScreenRect::new(0, 0, 500, 1000);
        assert!(!is_display_covered_by_grid(&[half], wa, 0, 0.05));
        assert!(!is_display_covered_by_grid(&[half], wa, -10, 0.05));

        // Invalid tile_size still returns true if a single rect covers >= 0.95 directly
        assert!(is_display_covered_by_grid(&[wa], wa, 0, 0.05));
    }

    #[test]
    fn grid_coverage_tiny_tile_size_on_4k_is_fast_and_accurate() {
        let uhd = ScreenRect::new(0, 0, 3840, 2160);
        let left = ScreenRect::new(0, 0, 1900, 2160);
        let right = ScreenRect::new(1940, 0, 1900, 2160);

        let start = std::time::Instant::now();
        // 40px gap out of 3840px = 1.04% uncovered <= 5%
        assert!(is_display_covered_by_grid(&[left, right], uhd, 1, 0.05));
        // 500px gap out of 3840px = 13% uncovered > 5%
        let left_g = ScreenRect::new(0, 0, 1670, 2160);
        let right_g = ScreenRect::new(2170, 0, 1670, 2160);
        assert!(!is_display_covered_by_grid(&[left_g, right_g], uhd, 1, 0.05));
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn app_rules_pause_matching() {
        let rules = vec![
            ApplicationRulesModel {
                app_name: "vlc".to_string(),
                rule: AppRules::Pause,
            },
            ApplicationRulesModel {
                app_name: "obs64".to_string(),
                rule: AppRules::Ignore,
            },
            ApplicationRulesModel {
                app_name: "notepad".to_string(),
                rule: AppRules::Kill,
            },
        ];

        assert!(matches_pause_rule("vlc", &rules));
        assert!(matches_pause_rule("VLC", &rules));
        assert!(!matches_pause_rule("obs64", &rules));
        assert!(!matches_pause_rule("notepad", &rules));
        assert!(!matches_pause_rule("chrome", &rules));
        assert!(!matches_pause_rule("", &rules));
    }

    #[test]
    fn focus_pause_is_gated_by_fullscreen_pause() {
        let d1 = make_display("D1", 0, 0, 1920, 1080);
        let d2 = make_display("D2", 1920, 0, 1920, 1080);
        let displays = [d1, d2];
        let sys = SystemSnapshot::default();
        let small_fg = make_window("Notepad", "notepad", ScreenRect::new(100, 100, 400, 300), false, "D1");
        let full_fg = make_window("GameWnd", "game", ScreenRect::new(0, 0, 1920, 1080), true, "D1");

        for algo in [
            ProcessMonitorAlgorithm::Foreground,
            ProcessMonitorAlgorithm::All,
            ProcessMonitorAlgorithm::Grid,
        ] {
            // Focus pause = Pause, Fullscreen pause = Ignore -> NEVER pauses for focus or fullscreen
            let mut s = base_settings();
            s.process_monitor_algorithm = algo;
            s.app_focus_pause = AppRules::Pause;
            s.app_fullscreen_pause = AppRules::Ignore;

            let dec_small = evaluate_playback(
                &s,
                &[],
                &displays,
                &sys,
                Some(&small_fg),
                &[small_fg.clone()],
                false,
            );
            assert!(!dec_small.pause_all);
            assert!(!dec_small.per_display[0].should_pause);
            assert!(!dec_small.per_display[1].should_pause);

            let dec_full = evaluate_playback(
                &s,
                &[],
                &displays,
                &sys,
                Some(&full_fg),
                &[full_fg.clone()],
                true,
            );
            assert!(!dec_full.pause_all);
            assert!(!dec_full.per_display[0].should_pause);
            assert!(!dec_full.per_display[1].should_pause);

            // Focus pause = Pause, Fullscreen pause = Pause -> pauses focused display
            s.app_fullscreen_pause = AppRules::Pause;
            let dec_active = evaluate_playback(
                &s,
                &[],
                &displays,
                &sys,
                Some(&small_fg),
                &[small_fg.clone()],
                false,
            );
            assert!(!dec_active.pause_all);
            assert!(dec_active.per_display[0].should_pause);
            assert!(!dec_active.per_display[1].should_pause);
        }
    }

    #[test]
    fn explicit_app_rules_pause_pauses_all_monitors() {
        let d1 = make_display("D1", 0, 0, 1920, 1080);
        let d2 = make_display("D2", 1920, 0, 1920, 1080);
        let displays = [d1, d2];
        let sys = SystemSnapshot::default();
        let rules = vec![ApplicationRulesModel {
            app_name: "vlc".to_string(),
            rule: AppRules::Pause,
        }];
        let vlc_small = make_window("Qt5QWindow", "vlc", ScreenRect::new(100, 100, 400, 300), false, "D1");
        let desktop_fg = make_window("WorkerW", "explorer", ScreenRect::new(0, 0, 1920, 1080), false, "D1");

        for algo in [
            ProcessMonitorAlgorithm::Foreground,
            ProcessMonitorAlgorithm::All,
            ProcessMonitorAlgorithm::Grid,
        ] {
            let mut s = base_settings();
            s.process_monitor_algorithm = algo;
            s.display_pause_settings = DisplayPause::PerDisplay;
            // Even when fullscreen pause is Ignore, explicit AppRules::Pause still pauses all
            s.app_fullscreen_pause = AppRules::Ignore;

            let dec_fg = evaluate_playback(
                &s,
                &rules,
                &displays,
                &sys,
                Some(&vlc_small),
                &[vlc_small.clone()],
                false,
            );
            assert!(dec_fg.pause_all);
            assert!(dec_fg.per_display.iter().all(|d| d.should_pause && d.volume == 0));

            // For All/Grid, a non-focused visible window matching AppRules::Pause also pauses all
            if algo != ProcessMonitorAlgorithm::Foreground {
                let dec_bg = evaluate_playback(
                    &s,
                    &rules,
                    &displays,
                    &sys,
                    Some(&desktop_fg),
                    &[vlc_small.clone()],
                    false,
                );
                assert!(dec_bg.pause_all);
                assert!(dec_bg.per_display.iter().all(|d| d.should_pause && d.volume == 0));
            }
        }
    }

    #[test]
    fn foreground_algorithm_per_display_and_all_and_duplicate() {
        let d1 = make_display("D1", 0, 0, 1920, 1080);
        let d2 = make_display("D2", 1920, 0, 1920, 1080);
        let displays = [d1, d2];
        let sys = SystemSnapshot::default();
        let fg = make_window("GameWnd", "game", ScreenRect::new(0, 0, 1920, 1080), true, "D1");
        let bg = make_window(
            "OtherWnd",
            "other",
            ScreenRect::new(1920, 0, 1920, 1080),
            true,
            "D2",
        );

        // Foreground + PerDisplay + Per: pauses only D1, ignores bg on D2
        let settings = base_settings();
        let dec = evaluate_playback(
            &settings,
            &[],
            &displays,
            &sys,
            Some(&fg),
            &[fg.clone(), bg.clone()],
            false,
        );
        assert!(!dec.pause_all);
        assert!(dec.per_display[0].should_pause);
        assert!(!dec.per_display[1].should_pause);

        // Foreground + Duplicate forces DisplayPause::All
        let mut dup = base_settings();
        dup.wallpaper_arrangement = WallpaperArrangement::Duplicate;
        let dec_dup = evaluate_playback(&dup, &[], &displays, &sys, Some(&fg), &[fg.clone()], false);
        assert!(dec_dup.pause_all);
        assert!(dec_dup.per_display[0].should_pause);
        assert!(dec_dup.per_display[1].should_pause);

        // Span + PerDisplay pauses iff every display pauses
        let mut span = base_settings();
        span.wallpaper_arrangement = WallpaperArrangement::Span;
        span.process_monitor_algorithm = ProcessMonitorAlgorithm::All;
        let dec_span_one =
            evaluate_playback(&span, &[], &displays, &sys, Some(&fg), &[fg.clone()], false);
        assert!(!dec_span_one.pause_all);
        assert!(!dec_span_one.per_display[0].should_pause);
        assert!(!dec_span_one.per_display[1].should_pause);

        let dec_span_both = evaluate_playback(
            &span,
            &[],
            &displays,
            &sys,
            Some(&fg),
            &[fg.clone(), bg.clone()],
            false,
        );
        assert!(dec_span_both.pause_all);
        assert!(dec_span_both.per_display[0].should_pause);
        assert!(dec_span_both.per_display[1].should_pause);
    }

    #[test]
    fn all_and_grid_and_gamemode_algorithms() {
        let d1 = make_display("D1", 0, 0, 1000, 1000);
        let d2 = make_display("D2", 1000, 0, 1000, 1000);
        let displays = [d1.clone(), d2];
        let sys = SystemSnapshot::default();
        let desktop_fg = make_window("WorkerW", "explorer", ScreenRect::new(0, 0, 1000, 1000), false, "D1");

        // All: background maximized window on D2 pauses D2 even when desktop is focused
        let mut all_s = base_settings();
        all_s.process_monitor_algorithm = ProcessMonitorAlgorithm::All;
        let bg_d2 = make_window("AppWnd", "app", ScreenRect::new(1000, 0, 1000, 1000), false, "D2");
        let dec_all = evaluate_playback(
            &all_s,
            &[],
            &displays,
            &sys,
            Some(&desktop_fg),
            &[bg_d2],
            false,
        );
        assert!(!dec_all.pause_all);
        assert!(!dec_all.per_display[0].should_pause);
        assert!(dec_all.per_display[1].should_pause);

        // Grid: two tiled windows on D1 pause D1, leave D2 playing
        let mut grid_s = base_settings();
        grid_s.process_monitor_algorithm = ProcessMonitorAlgorithm::Grid;
        let w_left = make_window("AppWnd", "a", ScreenRect::new(0, 0, 480, 1000), false, "D1");
        let w_right = make_window("AppWnd", "b", ScreenRect::new(520, 0, 480, 1000), false, "D1");
        let dec_grid = evaluate_playback(
            &grid_s,
            &[],
            &displays,
            &sys,
            Some(&desktop_fg),
            &[w_left, w_right],
            false,
        );
        assert!(!dec_grid.pause_all);
        assert!(dec_grid.per_display[0].should_pause);
        assert!(!dec_grid.per_display[1].should_pause);

        // GameMode exact Lively 2.2.x parity:
        // Ignores app_fullscreen_pause, display_pause_settings, app_rules, app_focus_pause,
        // audio_only_on_desktop, and display_audio_output.
        let mut gm_s = base_settings();
        gm_s.process_monitor_algorithm = ProcessMonitorAlgorithm::GameMode;
        gm_s.app_fullscreen_pause = AppRules::Ignore;
        gm_s.app_focus_pause = AppRules::Pause;
        gm_s.display_pause_settings = DisplayPause::PerDisplay;
        gm_s.audio_only_on_desktop = true;
        gm_s.display_audio_output = DisplayAudioMode::Selection;
        gm_s.selected_audio_output_display = Some(d1);
        gm_s.audio_volume_global = 77;
        let rules = vec![ApplicationRulesModel {
            app_name: "app".to_string(),
            rule: AppRules::Pause,
        }];
        let max_fg = make_window("AppWnd", "app", ScreenRect::new(0, 0, 1000, 1000), true, "D1");

        // D3D fullscreen false -> plays ALL displays at global volume
        let dec_gm_off =
            evaluate_playback(&gm_s, &rules, &displays, &sys, Some(&max_fg), &[max_fg.clone()], false);
        assert!(!dec_gm_off.pause_all);
        assert!(!dec_gm_off.per_display[0].should_pause);
        assert!(!dec_gm_off.per_display[1].should_pause);
        assert_eq!(dec_gm_off.per_display[0].volume, 77);
        assert_eq!(dec_gm_off.per_display[1].volume, 77);

        // D3D fullscreen true -> pauses ALL displays even with app_fullscreen_pause=Ignore and PerDisplay
        let dec_gm_on =
            evaluate_playback(&gm_s, &rules, &displays, &sys, Some(&max_fg), &[max_fg.clone()], true);
        assert!(dec_gm_on.pause_all);
        assert!(dec_gm_on.per_display[0].should_pause);
        assert!(dec_gm_on.per_display[1].should_pause);
        assert_eq!(dec_gm_on.per_display[0].volume, 0);
        assert_eq!(dec_gm_on.per_display[1].volume, 0);
    }

    #[test]
    fn audio_only_on_desktop_and_display_audio_mode() {
        let d1 = make_display("D1", 0, 0, 1920, 1080);
        let d2 = make_display("D2", 1920, 0, 1920, 1080);
        let disconnected = make_display("GONE", 3840, 0, 1920, 1080);
        let displays = [d1.clone(), d2.clone()];
        let sys = SystemSnapshot::default();
        let desktop_fg = make_window("Progman", "explorer", ScreenRect::new(0, 0, 1920, 1080), false, "D1");
        let app_fg = make_window("Notepad", "notepad", ScreenRect::new(100, 100, 400, 400), false, "D1");

        // AudioOnlyOnDesktop = true, DisplayAudioMode = All, desktop focused -> volume clamped to 100
        let mut s = base_settings();
        s.audio_volume_global = 150;
        let dec = evaluate_playback(&s, &[], &displays, &sys, Some(&desktop_fg), &[], false);
        assert_eq!(dec.per_display[0].volume, 100);
        assert_eq!(dec.per_display[1].volume, 100);

        // Negative global volume clamped to 0
        s.audio_volume_global = -20;
        let dec_neg = evaluate_playback(&s, &[], &displays, &sys, Some(&desktop_fg), &[], false);
        assert_eq!(dec_neg.per_display[0].volume, 0);
        assert_eq!(dec_neg.per_display[1].volume, 0);

        // Non-desktop foreground with audio_only_on_desktop = true in Foreground mode -> muted
        s.audio_volume_global = 65;
        let dec_muted = evaluate_playback(&s, &[], &displays, &sys, Some(&app_fg), &[], false);
        assert!(!dec_muted.per_display[0].should_pause);
        assert_eq!(dec_muted.per_display[0].volume, 0);
        assert_eq!(dec_muted.per_display[1].volume, 0);

        // audio_only_on_desktop = false + DisplayAudioMode::Selection -> only selected display audible
        s.audio_only_on_desktop = false;
        s.display_audio_output = DisplayAudioMode::Selection;
        s.selected_audio_output_display = Some(d2.clone());
        let dec_sel = evaluate_playback(&s, &[], &displays, &sys, Some(&app_fg), &[], false);
        assert_eq!(dec_sel.per_display[0].volume, 0);
        assert_eq!(dec_sel.per_display[1].volume, 65);

        // Selection with None -> falls back to primary display (D1)
        s.selected_audio_output_display = None;
        let dec_none = evaluate_playback(&s, &[], &displays, &sys, Some(&app_fg), &[], false);
        assert_eq!(dec_none.per_display[0].volume, 65);
        assert_eq!(dec_none.per_display[1].volume, 0);

        // Selection with disconnected display -> falls back to primary display (D1)
        s.selected_audio_output_display = Some(disconnected);
        let dec_disc = evaluate_playback(&s, &[], &displays, &sys, Some(&app_fg), &[], false);
        assert_eq!(dec_disc.per_display[0].volume, 65);
        assert_eq!(dec_disc.per_display[1].volume, 0);

        // Selection with single non-primary display and None -> falls back to that display
        let single_non_primary = [d2];
        let dec_single = evaluate_playback(&s, &[], &single_non_primary, &sys, Some(&app_fg), &[], false);
        assert_eq!(dec_single.per_display[0].volume, 65);

        // Span and Duplicate force DisplayAudioMode::All
        s.selected_audio_output_display = Some(d1);
        for arrangement in [WallpaperArrangement::Span, WallpaperArrangement::Duplicate] {
            s.wallpaper_arrangement = arrangement;
            let dec_forced = evaluate_playback(&s, &[], &displays, &sys, Some(&app_fg), &[], false);
            assert_eq!(dec_forced.per_display[0].volume, 65);
            assert_eq!(dec_forced.per_display[1].volume, 65);
        }

        // All / Grid: audio_only_on_desktop computes is_desktop per display
        for algo in [ProcessMonitorAlgorithm::All, ProcessMonitorAlgorithm::Grid] {
            let mut per_s = base_settings();
            per_s.process_monitor_algorithm = algo;
            per_s.audio_only_on_desktop = true;
            per_s.display_audio_output = DisplayAudioMode::All;
            per_s.audio_volume_global = 55;
            // Small window only on D1: D1 is muted, D2 (empty desktop) plays at 55
            let dec_pd = evaluate_playback(
                &per_s,
                &[],
                &displays,
                &sys,
                Some(&app_fg),
                &[app_fg.clone()],
                false,
            );
            assert!(!dec_pd.per_display[0].should_pause);
            assert!(!dec_pd.per_display[1].should_pause);
            assert_eq!(dec_pd.per_display[0].volume, 0);
            assert_eq!(dec_pd.per_display[1].volume, 55);
        }
    }
}
