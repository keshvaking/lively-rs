use crate::cli::ParsedCli;
use crate::ipc::{run_pipe_server, wake_pipe_server, IpcMessage};
use crate::startup::{is_startup_enabled, set_startup_enabled};
use crate::tray::{
    TrayIcon, ID_CLOSE_ALL, ID_EXIT, ID_MUTE_TOGGLE, ID_NEXT_RANDOM, ID_OPEN_UI, ID_PAUSE,
    ID_RELOAD, ID_SCALER_FILL, ID_SCALER_NONE, ID_SCALER_UNIFORM, ID_SCALER_UNIFORM_FILL,
    ID_STARTUP, WM_TRAY_CALLBACK,
};
use anyhow::{Context, Result};
use lively_desktop::desktop::{set_desktop_icons_visible, DesktopHost};
use lively_desktop::display::{
    enable_per_monitor_dpi_awareness, enumerate_displays, get_virtual_screen_bounds,
};
use lively_models::{
    default_lively_data_dir, default_rs_config_dir, load_app_rules_with_fallback, load_json,
    load_layout_with_fallback, load_settings_with_fallback, resolve_wallpaper, save_json,
    scan_library, ActiveWallpaperInfo, AppRules, ApplicationRulesModel, DaemonStatus,
    DisplayMonitor, ExtendedSettings, IpcCommand, IpcResponse, LibraryItemSummary,
    LivelyInfoModel, ResolvedWallpaper, ScreenRect, SettingsModel, WallpaperArrangement,
    WallpaperLayoutModel, WallpaperScaler, WallpaperType,
};
use lively_playback::evaluate_live_with_lock;
use lively_player::{create_player, PlayerOptions, WallpaperPlayer};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowThreadProcessId, KillTimer, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetTimer, TranslateMessage, EVENT_OBJECT_DESTROY, MSG,
    WINEVENT_OUTOFCONTEXT, WM_APP, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_HOTKEY,
    WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

const WM_IPC_WAKE: u32 = WM_APP + 11;
const WM_WORKERW_DESTROYED: u32 = WM_APP + 12;
const TIMER_PLAYBACK_ID: usize = 1;
const TIMER_BENCH_ID: usize = 2;
const TIMER_PLAYLIST_ID: usize = 3;
const HOTKEY_PAUSE_ID: i32 = 1;
const HOTKEY_NEXT_ID: i32 = 2;
const MSG_WINDOW_CLASS: &str = "LivelyRsMessageWindow";

static GLOBAL_MSG_HWND: AtomicIsize = AtomicIsize::new(0);
static GLOBAL_WORKER_W: AtomicIsize = AtomicIsize::new(0);
static GLOBAL_TASKBAR_CREATED: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingEvent {
    TaskbarCreated,
    IpcWake,
    TimerPlayback,
    TimerBench,
    TimerPlaylist,
    Hotkey(i32),
    DisplayChange,
    WorkerWDestroyed,
    SessionChange(u32),
    TrayCommand(u32),
    Close,
}

impl PendingEvent {
    fn is_coalescible(self) -> bool {
        matches!(
            self,
            PendingEvent::TaskbarCreated
                | PendingEvent::IpcWake
                | PendingEvent::TimerPlayback
                | PendingEvent::TimerBench
                | PendingEvent::TimerPlaylist
                | PendingEvent::DisplayChange
                | PendingEvent::WorkerWDestroyed
                | PendingEvent::Close
        )
    }
}

thread_local! {
    static STATE: RefCell<Option<DaemonState>> = const { RefCell::new(None) };
    static PENDING_EVENTS: RefCell<VecDeque<PendingEvent>> = const { RefCell::new(VecDeque::new()) };
    static IN_DISPATCH: Cell<bool> = const { Cell::new(false) };
}

struct WallpaperSlot {
    display: DisplayMonitor,
    resolved: ResolvedWallpaper,
    player: Box<dyn WallpaperPlayer>,
    user_paused: bool,
    auto_paused: bool,
    muted: bool,
    volume: i32,
}

impl WallpaperSlot {
    fn sync_effective_pause(&mut self, global_paused: bool) {
        let should_pause = global_paused || self.user_paused || self.auto_paused;
        if should_pause != self.player.is_paused() {
            if should_pause {
                let _ = self.player.pause();
            } else {
                let _ = self.player.resume();
            }
        }
    }
}

struct DaemonState {
    host: DesktopHost,
    settings: SettingsModel,
    extended: ExtendedSettings,
    app_rules: Vec<ApplicationRulesModel>,
    displays: Vec<DisplayMonitor>,
    virtual_bounds: ScreenRect,
    slots: Vec<WallpaperSlot>,
    global_paused: bool,
    session_locked: bool,
    muted_global: bool,
    prefer_mpv: bool,
    bench_ignore_pause: bool,
    random_cursor: usize,
    ipc_rx: Receiver<IpcMessage>,
    pipe_thread: Option<JoinHandle<()>>,
    tray: Option<TrayIcon>,
    worker_w_hook: Option<HWINEVENTHOOK>,
    msg_hwnd: HWND,
    stop_flag: Arc<AtomicBool>,
    bench_secs: Option<u64>,
    last_wallpaper_dir_fallback: PathBuf,
    rs_config_dir: PathBuf,
}

impl DaemonState {
    fn install_worker_w_hook(&mut self) {
        if let Some(h) = self.worker_w_hook.take() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        let ww = self.host.worker_w();
        GLOBAL_WORKER_W.store(ww.0 as isize, Ordering::SeqCst);
        if ww.0.is_null() {
            return;
        }
        let tid = unsafe { GetWindowThreadProcessId(ww, None) };
        if tid == 0 {
            return;
        }
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_DESTROY,
                EVENT_OBJECT_DESTROY,
                None,
                Some(win_event_proc),
                0,
                tid,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if !hook.is_invalid() && !hook.0.is_null() {
            self.worker_w_hook = Some(hook);
        }
    }

    fn refresh_displays(&mut self) {
        self.displays = enumerate_displays();
        self.virtual_bounds = get_virtual_screen_bounds();
    }

    fn active_scaler(&self) -> WallpaperScaler {
        self.settings.scaler_video
    }

    fn effective_global_paused(&self) -> bool {
        self.global_paused || self.session_locked
    }

    fn effective_volume_for(&self, is_primary: bool) -> (i32, bool) {
        let vol = self.settings.audio_volume_global.clamp(0, 100);
        let dup_mute =
            self.settings.wallpaper_arrangement == WallpaperArrangement::Duplicate && !is_primary;
        let muted = self.muted_global || dup_mute || vol == 0;
        (vol, muted)
    }

    fn spawn_slot(
        &mut self,
        display: DisplayMonitor,
        resolved: ResolvedWallpaper,
        user_paused: bool,
    ) -> Result<()> {
        let target_rect = lively_desktop::display::compute_target_rect(
            self.settings.wallpaper_arrangement,
            &display,
            self.virtual_bounds,
        );
        let (volume, muted) = self.effective_volume_for(display.is_primary);
        let scaler = match resolved.info.wallpaper_type {
            WallpaperType::Gif => self.settings.scaler_gif,
            WallpaperType::Picture => self.settings.wallpaper_scaling,
            _ => self.settings.scaler_video,
        };

        let opts = PlayerOptions {
            file_path: resolved.file_path.clone(),
            width: target_rect.width.max(1) as u32,
            height: target_rect.height.max(1) as u32,
            scaler,
            volume,
            muted,
            hw_accel: self.settings.video_player_hw_accel,
            prefer_mpv: self.prefer_mpv,
            target_fps: self.extended.graphics.target_fps,
            render_resolution_pct: self.extended.graphics.render_resolution_pct,
            adapter_pref: self.extended.graphics.adapter_pref,
        };

        let mut player = create_player(resolved.info.wallpaper_type, opts).with_context(|| {
            format!(
                "failed to create player for {} ({})",
                resolved.file_path.display(),
                resolved.info.wallpaper_type
            )
        })?;

        let hwnd = player.hwnd();
        if let Err(e) = self.host.attach_wallpaper(
            hwnd,
            self.settings.wallpaper_arrangement,
            &display,
            self.virtual_bounds,
        ) {
            player.close();
            return Err(e);
        }

        // Resize once after parenting in case parent bounds snapped.
        player.resize(
            target_rect.width.max(1) as u32,
            target_rect.height.max(1) as u32,
        );

        let mut slot = WallpaperSlot {
            display,
            resolved,
            player,
            user_paused,
            auto_paused: false,
            muted,
            volume,
        };
        slot.sync_effective_pause(self.effective_global_paused());
        log::info!(
            "attached '{}' on {} via {} (hwnd={:?}, raised_desktop={})",
            slot.resolved.display_title(),
            slot.display.device_name,
            slot.player.backend_name(),
            slot.player.hwnd(),
            self.host.is_raised_desktop()
        );
        self.slots.push(slot);
        self.update_tray_tip();
        Ok(())
    }

    fn close_all(&mut self) {
        let slots = std::mem::take(&mut self.slots);
        for mut s in slots {
            let hwnd = s.player.hwnd();
            self.host.detach_and_refresh(hwnd);
            s.player.close();
        }
        self.update_tray_tip();
    }

    fn close_monitor(&mut self, monitor_idx: Option<i32>) {
        match monitor_idx {
            None | Some(-1) => self.close_all(),
            Some(idx) => {
                if self.settings.wallpaper_arrangement != WallpaperArrangement::Per {
                    self.close_all();
                    return;
                }
                let mut kept = Vec::with_capacity(self.slots.len());
                for mut s in std::mem::take(&mut self.slots) {
                    if s.display.index == idx {
                        let hwnd = s.player.hwnd();
                        self.host.detach_and_refresh(hwnd);
                        s.player.close();
                    } else {
                        kept.push(s);
                    }
                }
                self.slots = kept;
                self.update_tray_tip();
            }
        }
    }

    fn set_wallpaper(&mut self, path_str: &str, monitor_idx: Option<i32>) -> Result<()> {
        let resolved = resolve_wallpaper_or_url(path_str)?;
        self.refresh_displays();
        if self.displays.is_empty() {
            anyhow::bail!("no displays found");
        }

        match self.settings.wallpaper_arrangement {
            WallpaperArrangement::Span => {
                self.close_all();
                let primary = self
                    .displays
                    .iter()
                    .find(|d| d.is_primary)
                    .cloned()
                    .unwrap_or_else(|| self.displays[0].clone());
                self.spawn_slot(primary, resolved, false)?;
            }
            WallpaperArrangement::Duplicate => {
                self.close_all();
                let all_displays = self.displays.clone();
                for d in all_displays {
                    self.spawn_slot(d, resolved.clone(), false)?;
                }
            }
            WallpaperArrangement::Per => {
                let target = monitor_idx
                    .and_then(|idx| self.displays.iter().find(|d| d.index == idx))
                    .or_else(|| self.displays.iter().find(|d| d.is_primary))
                    .unwrap_or(&self.displays[0])
                    .clone();
                self.close_monitor(Some(target.index));
                self.spawn_slot(target, resolved, false)?;
            }
        }
        self.save_layout();
        Ok(())
    }

    fn save_layout(&self) {
        let layout: Vec<WallpaperLayoutModel> = self
            .slots
            .iter()
            .map(|s| WallpaperLayoutModel {
                lively_screen: s.display.clone(),
                lively_info_path: if !s.resolved.is_online
                    && s.resolved.info_dir.join("LivelyInfo.json").exists()
                {
                    s.resolved.info_dir.to_string_lossy().into_owned()
                } else {
                    s.resolved.file_path.to_string_lossy().into_owned()
                },
            })
            .collect();
        let _ = save_json(&self.rs_config_dir.join("WallpaperLayout.json"), &layout);
    }

    fn library_items(&self) -> Vec<ResolvedWallpaper> {
        let wp_dir = Path::new(&self.settings.wallpaper_dir);
        let items = scan_library(wp_dir);
        if !items.is_empty() {
            items
        } else {
            scan_library(&self.last_wallpaper_dir_fallback)
        }
    }

    fn set_random_wallpaper(&mut self) -> Result<String> {
        let supported: Vec<ResolvedWallpaper> = self
            .library_items()
            .into_iter()
            .filter(|w| {
                matches!(
                    w.info.wallpaper_type,
                    WallpaperType::Video
                        | WallpaperType::VideoStream
                        | WallpaperType::Gif
                        | WallpaperType::Picture
                ) && w.file_path.exists()
            })
            .collect();
        if supported.is_empty() {
            anyhow::bail!("no supported video/gif/picture wallpapers found in library");
        }
        let pick = supported[self.random_cursor % supported.len()].clone();
        self.random_cursor = self.random_cursor.wrapping_add(1);
        let target_path = if !pick.is_online && pick.info_dir.join("LivelyInfo.json").exists() {
            pick.info_dir.to_string_lossy().into_owned()
        } else {
            pick.file_path.to_string_lossy().into_owned()
        };
        let title = pick.display_title();
        self.set_wallpaper(&target_path, None)?;
        Ok(title)
    }

    fn reload_wallpapers(&mut self) {
        let primary_dev_id = self
            .displays
            .iter()
            .find(|d| d.is_primary)
            .map(|d| d.device_id.clone());
        let saved: Vec<(DisplayMonitor, ResolvedWallpaper, bool)> = self
            .slots
            .iter()
            .map(|s| (s.display.clone(), s.resolved.clone(), s.user_paused))
            .collect();
        self.close_all();
        let _ = self.host.setup_desktop_layer();
        self.install_worker_w_hook();
        self.refresh_displays();
        if saved.is_empty() || self.displays.is_empty() {
            return;
        }

        let pick_primary = || -> &(DisplayMonitor, ResolvedWallpaper, bool) {
            primary_dev_id
                .as_deref()
                .and_then(|id| saved.iter().find(|(d, _, _)| d.device_id == id))
                .or_else(|| saved.iter().find(|(d, _, _)| d.is_primary))
                .unwrap_or(&saved[0])
        };

        match self.settings.wallpaper_arrangement {
            WallpaperArrangement::Span => {
                let (_, res, user_paused) = pick_primary().clone();
                let primary = self
                    .displays
                    .iter()
                    .find(|d| d.is_primary)
                    .cloned()
                    .unwrap_or_else(|| self.displays[0].clone());
                if let Err(e) = self.spawn_slot(primary, res, user_paused) {
                    log::warn!("failed to reload spanned wallpaper: {e:#}");
                }
            }
            WallpaperArrangement::Duplicate => {
                let (_, res, user_paused) = pick_primary().clone();
                let all_displays = self.displays.clone();
                for disp in all_displays {
                    if let Err(e) = self.spawn_slot(disp, res.clone(), user_paused) {
                        log::warn!("failed to reload duplicated wallpaper: {e:#}");
                    }
                }
            }
            WallpaperArrangement::Per => {
                let mut occupied: Vec<String> = Vec::new();
                for (old_disp, res, user_paused) in saved {
                    let target = self
                        .displays
                        .iter()
                        .find(|d| d.device_id == old_disp.device_id)
                        .or_else(|| self.displays.iter().find(|d| d.is_primary))
                        .cloned();
                    let Some(disp) = target else {
                        continue;
                    };
                    if occupied.iter().any(|id| id == &disp.device_id) {
                        log::info!(
                            "skipping duplicate reload slot for {} (already occupied)",
                            disp.device_name
                        );
                        continue;
                    }
                    if let Err(e) = self.spawn_slot(disp.clone(), res, user_paused) {
                        log::warn!("failed to reload wallpaper: {e:#}");
                    } else {
                        occupied.push(disp.device_id);
                    }
                }
            }
        }
        self.apply_playback_rules();
    }

    fn restore_initial_layout(&mut self, lively_dir: &Path) {
        let layout = load_layout_with_fallback(&self.rs_config_dir, lively_dir);
        if layout.is_empty() {
            log::info!("no saved WallpaperLayout.json found");
            return;
        }
        self.refresh_displays();
        if self.displays.is_empty() {
            log::warn!("no displays found while restoring layout");
            return;
        }

        match self.settings.wallpaper_arrangement {
            WallpaperArrangement::Span => {
                for entry in layout {
                    let p = Path::new(&entry.lively_info_path);
                    if !is_url(&entry.lively_info_path) && !p.exists() {
                        continue;
                    }
                    match resolve_wallpaper_or_url(&entry.lively_info_path) {
                        Ok(res) => {
                            let primary = self
                                .displays
                                .iter()
                                .find(|d| d.is_primary)
                                .cloned()
                                .unwrap_or_else(|| self.displays[0].clone());
                            if let Err(e) = self.spawn_slot(primary, res, false) {
                                log::warn!("skipping '{}': {e:#}", entry.lively_info_path);
                            } else {
                                break;
                            }
                        }
                        Err(e) => {
                            log::warn!("failed to resolve '{}': {e:#}", entry.lively_info_path);
                        }
                    }
                }
            }
            WallpaperArrangement::Duplicate => {
                for entry in layout {
                    let p = Path::new(&entry.lively_info_path);
                    if !is_url(&entry.lively_info_path) && !p.exists() {
                        continue;
                    }
                    match resolve_wallpaper_or_url(&entry.lively_info_path) {
                        Ok(res) => {
                            let all_displays = self.displays.clone();
                            let mut spawned_any = false;
                            for disp in all_displays {
                                if let Err(e) = self.spawn_slot(disp, res.clone(), false) {
                                    log::warn!(
                                        "skipping '{}' on monitor: {e:#}",
                                        entry.lively_info_path
                                    );
                                } else {
                                    spawned_any = true;
                                }
                            }
                            if spawned_any {
                                break;
                            }
                        }
                        Err(e) => {
                            log::warn!("failed to resolve '{}': {e:#}", entry.lively_info_path);
                        }
                    }
                }
            }
            WallpaperArrangement::Per => {
                for entry in layout {
                    let matches_display = self
                        .displays
                        .iter()
                        .find(|d| d.device_id == entry.lively_screen.device_id)
                        .or_else(|| self.displays.iter().find(|d| d.is_primary));
                    let Some(disp) = matches_display.cloned() else {
                        continue;
                    };
                    if self
                        .slots
                        .iter()
                        .any(|s| s.display.device_id == disp.device_id)
                    {
                        log::info!(
                            "skipping '{}' — display '{}' already has a restored wallpaper",
                            entry.lively_info_path,
                            disp.device_name
                        );
                        continue;
                    }
                    let p = Path::new(&entry.lively_info_path);
                    if !is_url(&entry.lively_info_path) && !p.exists() {
                        continue;
                    }
                    match resolve_wallpaper_or_url(&entry.lively_info_path) {
                        Ok(res) => {
                            if let Err(e) = self.spawn_slot(disp, res, false) {
                                log::warn!("skipping '{}': {e:#}", entry.lively_info_path);
                            }
                        }
                        Err(e) => {
                            log::warn!("failed to resolve '{}': {e:#}", entry.lively_info_path);
                        }
                    }
                }
            }
        }
    }

    fn apply_playback_rules(&mut self) {
        if self.slots.is_empty() {
            return;
        }
        let eff_paused = self.effective_global_paused();
        if self.bench_ignore_pause {
            for slot in &mut self.slots {
                slot.auto_paused = false;
                slot.sync_effective_pause(eff_paused);

                let dup_mute =
                    self.settings.wallpaper_arrangement == WallpaperArrangement::Duplicate
                        && !slot.display.is_primary;
                let desired_vol = if self.muted_global || dup_mute {
                    0
                } else {
                    self.settings.audio_volume_global
                }
                .clamp(0, 100);
                if desired_vol != slot.volume {
                    slot.volume = desired_vol;
                    let _ = slot.player.set_volume(desired_vol);
                }
                let desired_mute = self.muted_global || dup_mute || desired_vol == 0;
                if desired_mute != slot.muted {
                    slot.muted = desired_mute;
                    let _ = slot.player.set_muted(desired_mute);
                }
            }
            return;
        }

        let decision = evaluate_live_with_lock(
            &self.settings,
            &self.app_rules,
            &self.displays,
            eff_paused,
            self.session_locked,
        );
        for slot in &mut self.slots {
            let disp_dec = decision
                .per_display
                .iter()
                .find(|d| d.device_id == slot.display.device_id);
            slot.auto_paused = decision.pause_all || disp_dec.is_some_and(|d| d.should_pause);
            slot.sync_effective_pause(eff_paused);

            let dup_mute = self.settings.wallpaper_arrangement == WallpaperArrangement::Duplicate
                && !slot.display.is_primary;
            let desired_vol = if self.muted_global || dup_mute {
                0
            } else {
                disp_dec
                    .map(|d| d.volume)
                    .unwrap_or(self.settings.audio_volume_global)
            }
            .clamp(0, 100);
            if desired_vol != slot.volume {
                slot.volume = desired_vol;
                let _ = slot.player.set_volume(desired_vol);
            }
            let desired_mute = self.muted_global || dup_mute || desired_vol == 0;
            if desired_mute != slot.muted {
                slot.muted = desired_mute;
                let _ = slot.player.set_muted(desired_mute);
            }
        }
    }

    fn on_display_change(&mut self) {
        self.refresh_displays();
        let arr = self.settings.wallpaper_arrangement;
        let vb = self.virtual_bounds;
        let template = self
            .slots
            .first()
            .map(|s| (s.resolved.clone(), s.user_paused));

        let mut kept = Vec::with_capacity(self.slots.len());
        for mut slot in std::mem::take(&mut self.slots) {
            if let Some(updated) = self
                .displays
                .iter()
                .find(|d| d.device_id == slot.display.device_id)
                .cloned()
            {
                slot.display = updated;
                let rect = lively_desktop::display::compute_target_rect(arr, &slot.display, vb);
                self.host
                    .update_wallpaper_rect(slot.player.hwnd(), arr, &slot.display, vb);
                slot.player
                    .resize(rect.width.max(1) as u32, rect.height.max(1) as u32);
                kept.push(slot);
            } else {
                log::info!(
                    "monitor {} disconnected; closing orphaned wallpaper slot",
                    slot.display.device_name
                );
                let hwnd = slot.player.hwnd();
                self.host.detach_and_refresh(hwnd);
                slot.player.close();
            }
        }
        self.slots = kept;

        if let Some((res, user_paused)) = template {
            match arr {
                WallpaperArrangement::Duplicate => {
                    let all_displays = self.displays.clone();
                    for disp in all_displays {
                        if !self
                            .slots
                            .iter()
                            .any(|s| s.display.device_id == disp.device_id)
                        {
                            log::info!(
                                "monitor {} connected; spawning duplicated wallpaper",
                                disp.device_name
                            );
                            if let Err(e) = self.spawn_slot(disp, res.clone(), user_paused) {
                                log::warn!("failed to spawn wallpaper on new monitor: {e:#}");
                            }
                        }
                    }
                }
                WallpaperArrangement::Span => {
                    if self.slots.is_empty() && !self.displays.is_empty() {
                        let primary = self
                            .displays
                            .iter()
                            .find(|d| d.is_primary)
                            .cloned()
                            .unwrap_or_else(|| self.displays[0].clone());
                        if let Err(e) = self.spawn_slot(primary, res, user_paused) {
                            log::warn!("failed to re-anchor spanned wallpaper: {e:#}");
                        }
                    }
                }
                WallpaperArrangement::Per => {}
            }
        }

        self.host.ensure_worker_w_z_order();
        self.update_tray_tip();
        self.apply_playback_rules();
    }

    fn on_worker_w_destroyed(&mut self) {
        if self.host.is_raised_desktop() {
            let _ = self.host.setup_desktop_layer();
            self.install_worker_w_hook();
            let hwnds: Vec<HWND> = self.slots.iter().map(|s| s.player.hwnd()).collect();
            self.host.reassert_z_order(&hwnds);
        } else {
            self.reload_wallpapers();
        }
    }

    fn update_tray_tip(&mut self) {
        let count = self.slots.len();
        let state = if self.session_locked {
            "Locked"
        } else if self.global_paused {
            "Paused"
        } else {
            "Playing"
        };
        let tip = format!("lively-rs ({state}, {count} wallpaper{})", if count == 1 { "" } else { "s" });
        if let Some(tray) = &mut self.tray {
            tray.set_tooltip(&tip);
        }
    }

    fn set_scaler_all(&mut self, scaler: WallpaperScaler) {
        self.settings.scaler_video = scaler;
        self.settings.scaler_gif = scaler;
        self.settings.wallpaper_scaling = scaler;
        for slot in &mut self.slots {
            slot.player.set_scaler(scaler);
        }
    }

    fn handle_volume_str(&mut self, raw: &str) -> Result<i32> {
        let trimmed = raw.trim();
        let next = if let Some(delta) = trimmed.strip_prefix('+') {
            self.settings.audio_volume_global + delta.parse::<i32>()?
        } else if let Some(delta) = trimmed.strip_prefix('-') {
            self.settings.audio_volume_global - delta.parse::<i32>()?
        } else {
            trimmed.parse::<i32>()?
        }
        .clamp(0, 100);
        self.settings.audio_volume_global = next;
        self.muted_global = next == 0;
        self.apply_playback_rules();
        Ok(next)
    }

    fn save_extended(&self) {
        let _ = save_json(&self.rs_config_dir.join("Graphics.json"), &self.extended);
    }

    fn sync_playlist_timer(&self) {
        unsafe {
            let _ = KillTimer(self.msg_hwnd, TIMER_PLAYLIST_ID);
            if self.extended.playlist.enabled {
                let mins = self.extended.playlist.interval_minutes.clamp(1, 240);
                let _ = SetTimer(self.msg_hwnd, TIMER_PLAYLIST_ID, mins * 60 * 1000, None);
            }
        }
    }

    fn sync_hotkeys(&self) {
        unsafe {
            let _ = UnregisterHotKey(self.msg_hwnd, HOTKEY_PAUSE_ID);
            let _ = UnregisterHotKey(self.msg_hwnd, HOTKEY_NEXT_ID);
            if self.extended.hotkeys_enabled {
                let _ = RegisterHotKey(
                    self.msg_hwnd,
                    HOTKEY_PAUSE_ID,
                    MOD_CONTROL | MOD_ALT,
                    b'P' as u32,
                );
                let _ = RegisterHotKey(
                    self.msg_hwnd,
                    HOTKEY_NEXT_ID,
                    MOD_CONTROL | MOD_ALT,
                    b'N' as u32,
                );
            }
        }
    }

    fn build_status(&self) -> DaemonStatus {
        let active_gpu_name = self
            .slots
            .first()
            .map(|s| s.player.gpu_name())
            .unwrap_or_default();
        let wallpapers = self
            .slots
            .iter()
            .map(|s| {
                let (pos, dur) = s.player.position_duration();
                ActiveWallpaperInfo {
                    monitor_index: s.display.index,
                    device_name: s.display.device_name.clone(),
                    title: s.resolved.display_title(),
                    file_path: s.resolved.file_path.to_string_lossy().into_owned(),
                    wallpaper_type: s.resolved.info.wallpaper_type,
                    paused: s.player.is_paused(),
                    muted: s.player.is_muted(),
                    volume: s.player.volume(),
                    backend: s.player.backend_name().to_string(),
                    position_sec: pos,
                    duration_sec: dur,
                    frames_rendered: s.player.frames_rendered(),
                }
            })
            .collect();
        DaemonStatus {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            paused_global: self.global_paused,
            muted_global: self.muted_global,
            arrangement: self.settings.wallpaper_arrangement,
            scaler: self.active_scaler(),
            volume_global: self.settings.audio_volume_global,
            audio_only_on_desktop: self.settings.audio_only_on_desktop,
            pause_on_fullscreen: self.settings.app_fullscreen_pause == AppRules::Pause,
            pause_on_focus: self.settings.app_focus_pause == AppRules::Pause,
            pause_on_battery: self.settings.battery_pause == AppRules::Pause,
            pause_on_power_saver: self.settings.power_save_mode_pause == AppRules::Pause,
            pause_on_remote_desktop: self.settings.remote_desktop_pause == AppRules::Pause,
            hw_accel: self.settings.video_player_hw_accel,
            prefer_mpv: self.prefer_mpv,
            active_gpu_name,
            wallpaper_dir: self.settings.wallpaper_dir.clone(),
            extended: self.extended.clone(),
            raised_desktop: self.host.is_raised_desktop(),
            algorithm: format!("{:?}", self.settings.process_monitor_algorithm),
            wallpapers,
        }
    }

    fn handle_ipc_command(&mut self, cmd: IpcCommand) -> (IpcResponse, bool) {
        let mut quit = false;
        let resp = match cmd {
            IpcCommand::Ping => IpcResponse::Ok {
                message: Some("pong".to_string()),
            },
            IpcCommand::Status => IpcResponse::Status(self.build_status()),
            IpcCommand::ListLibrary => {
                let items = self
                    .library_items()
                    .into_iter()
                    .map(|w| LibraryItemSummary {
                        title: w.display_title(),
                        info_dir: w.info_dir.to_string_lossy().into_owned(),
                        file_path: w.file_path.to_string_lossy().into_owned(),
                        wallpaper_type: w.info.wallpaper_type,
                        thumbnail_path: w
                            .thumbnail_path
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned()),
                    })
                    .collect();
                IpcResponse::Library { items }
            }
            IpcCommand::SetWallpaper { file, monitor } => match self.set_wallpaper(&file, monitor) {
                Ok(()) => IpcResponse::Ok {
                    message: Some(format!("set wallpaper: {file}")),
                },
                Err(e) => IpcResponse::Error {
                    message: format!("{e:#}"),
                },
            },
            IpcCommand::CloseWallpaper { monitor } => {
                self.close_monitor(monitor);
                IpcResponse::Ok {
                    message: Some("closed".to_string()),
                }
            }
            IpcCommand::Pause { paused } => {
                self.global_paused = paused;
                let eff = self.effective_global_paused();
                for s in &mut self.slots {
                    s.sync_effective_pause(eff);
                }
                self.update_tray_tip();
                IpcResponse::Ok {
                    message: Some(if paused { "paused" } else { "resumed" }.to_string()),
                }
            }
            IpcCommand::TogglePause => {
                self.global_paused = !self.global_paused;
                let eff = self.effective_global_paused();
                for s in &mut self.slots {
                    s.sync_effective_pause(eff);
                }
                self.update_tray_tip();
                IpcResponse::Ok {
                    message: Some(
                        if self.global_paused {
                            "paused"
                        } else {
                            "resumed"
                        }
                        .to_string(),
                    ),
                }
            }
            IpcCommand::SetVolume { volume } => match self.handle_volume_str(&volume) {
                Ok(v) => IpcResponse::Ok {
                    message: Some(format!("volume={v}")),
                },
                Err(e) => IpcResponse::Error {
                    message: format!("invalid volume: {e}"),
                },
            },
            IpcCommand::Seek { value, monitor } => {
                let trimmed = value.trim();
                let (rel, parsed) = if let Some(rest) = trimmed.strip_prefix('+') {
                    (true, rest.parse::<f64>())
                } else if let Some(rest) = trimmed.strip_prefix('-') {
                    (true, rest.parse::<f64>().map(|v| -v))
                } else {
                    (false, trimmed.parse::<f64>())
                };
                match parsed {
                    Ok(pct) if pct.is_finite() => {
                        for s in &mut self.slots {
                            if monitor.is_none() || monitor == Some(s.display.index) {
                                let _ = s.player.seek_percent(pct, rel);
                            }
                        }
                        IpcResponse::Ok {
                            message: Some(format!("seek {pct}% (relative={rel})")),
                        }
                    }
                    Ok(_) => IpcResponse::Error {
                        message: "invalid seek value: must be a finite number".to_string(),
                    },
                    Err(e) => IpcResponse::Error {
                        message: format!("invalid seek value: {e}"),
                    },
                }
            }
            IpcCommand::SetLayout { layout } => {
                self.settings.wallpaper_arrangement = layout;
                self.reload_wallpapers();
                IpcResponse::Ok {
                    message: Some(format!("layout={layout}")),
                }
            }
            IpcCommand::SetScaler { scaler } => {
                self.set_scaler_all(scaler);
                IpcResponse::Ok {
                    message: Some(format!("scaler={scaler}")),
                }
            }
            IpcCommand::SetPauseAlgorithm { algorithm } => {
                self.settings.process_monitor_algorithm = algorithm;
                self.apply_playback_rules();
                IpcResponse::Ok {
                    message: Some(format!("algorithm={algorithm:?}")),
                }
            }
            IpcCommand::SetFullscreenPause { pause } => {
                self.settings.app_fullscreen_pause = if pause {
                    AppRules::Pause
                } else {
                    AppRules::Ignore
                };
                self.apply_playback_rules();
                IpcResponse::Ok {
                    message: Some(format!("fullscreen_pause={pause}")),
                }
            }
            IpcCommand::SetFocusPause { pause } => {
                self.settings.app_focus_pause = if pause {
                    AppRules::Pause
                } else {
                    AppRules::Ignore
                };
                self.apply_playback_rules();
                IpcResponse::Ok {
                    message: Some(format!("focus_pause={pause}")),
                }
            }
            IpcCommand::SetBatteryPause { pause } => {
                self.settings.battery_pause = if pause {
                    AppRules::Pause
                } else {
                    AppRules::Ignore
                };
                self.apply_playback_rules();
                IpcResponse::Ok {
                    message: Some(format!("battery_pause={pause}")),
                }
            }
            IpcCommand::SetPowerSaverPause { pause } => {
                self.settings.power_save_mode_pause = if pause {
                    AppRules::Pause
                } else {
                    AppRules::Ignore
                };
                self.apply_playback_rules();
                IpcResponse::Ok {
                    message: Some(format!("power_saver_pause={pause}")),
                }
            }
            IpcCommand::SetRemoteDesktopPause { pause } => {
                self.settings.remote_desktop_pause = if pause {
                    AppRules::Pause
                } else {
                    AppRules::Ignore
                };
                self.apply_playback_rules();
                IpcResponse::Ok {
                    message: Some(format!("remote_desktop_pause={pause}")),
                }
            }
            IpcCommand::SetHwAccel { enabled } => {
                if self.settings.video_player_hw_accel != enabled {
                    self.settings.video_player_hw_accel = enabled;
                    self.reload_wallpapers();
                }
                IpcResponse::Ok {
                    message: Some(format!("hw_accel={enabled}")),
                }
            }
            IpcCommand::SetBackendPreferMpv { prefer_mpv } => {
                if self.prefer_mpv != prefer_mpv {
                    self.prefer_mpv = prefer_mpv;
                    self.extended.prefer_mpv = prefer_mpv;
                    self.save_extended();
                    self.reload_wallpapers();
                }
                IpcResponse::Ok {
                    message: Some(format!("prefer_mpv={prefer_mpv}")),
                }
            }
            IpcCommand::SetGraphics { settings } => {
                let next = settings.sanitized();
                let adapter_changed = next.adapter_pref != self.extended.graphics.adapter_pref;
                let fps_changed = next.target_fps != self.extended.graphics.target_fps;
                let res_changed =
                    next.render_resolution_pct != self.extended.graphics.render_resolution_pct;
                self.extended.graphics = next.clone();
                self.save_extended();
                if adapter_changed {
                    self.reload_wallpapers();
                } else {
                    for s in &mut self.slots {
                        if fps_changed {
                            s.player.set_target_fps(next.target_fps);
                        }
                        if res_changed {
                            s.player.set_resolution_scale(next.render_resolution_pct);
                        }
                    }
                }
                IpcResponse::Ok {
                    message: Some(format!(
                        "graphics={} ({}fps, {}%)",
                        next.preset, next.target_fps, next.render_resolution_pct
                    )),
                }
            }
            IpcCommand::SetPlaylist { settings } => {
                self.extended.playlist = settings;
                self.save_extended();
                self.sync_playlist_timer();
                IpcResponse::Ok {
                    message: Some(format!(
                        "playlist enabled={}, every {}m",
                        self.extended.playlist.enabled, self.extended.playlist.interval_minutes
                    )),
                }
            }
            IpcCommand::SetHotkeysEnabled { enabled } => {
                self.extended.hotkeys_enabled = enabled;
                self.save_extended();
                self.sync_hotkeys();
                IpcResponse::Ok {
                    message: Some(format!("hotkeys={enabled}")),
                }
            }
            IpcCommand::SetAudioOnlyOnDesktop { enabled } => {
                self.settings.audio_only_on_desktop = enabled;
                self.apply_playback_rules();
                IpcResponse::Ok {
                    message: Some(format!("audio_only_on_desktop={enabled}")),
                }
            }
            IpcCommand::SetMuted { muted } => {
                self.muted_global = muted;
                for s in &mut self.slots {
                    let dup_mute =
                        self.settings.wallpaper_arrangement == WallpaperArrangement::Duplicate
                            && !s.display.is_primary;
                    let eff_muted = self.muted_global || dup_mute || s.volume == 0;
                    s.muted = eff_muted;
                    let _ = s.player.set_muted(eff_muted);
                }
                self.apply_playback_rules();
                IpcResponse::Ok {
                    message: Some(format!("muted={muted}")),
                }
            }
            IpcCommand::SetDesktopIcons { visible } => {
                set_desktop_icons_visible(visible);
                IpcResponse::Ok {
                    message: Some(format!("desktop_icons={visible}")),
                }
            }
            IpcCommand::RandomWallpaper => match self.set_random_wallpaper() {
                Ok(title) => IpcResponse::Ok {
                    message: Some(format!("switched to: {title}")),
                },
                Err(e) => IpcResponse::Error {
                    message: format!("{e:#}"),
                },
            },
            IpcCommand::Reload => {
                self.reload_wallpapers();
                IpcResponse::Ok {
                    message: Some("reloaded".to_string()),
                }
            }
            IpcCommand::Shutdown => {
                quit = true;
                IpcResponse::Ok {
                    message: Some("shutting down".to_string()),
                }
            }
        };
        (resp, quit)
    }

    fn handle_tray_command(&mut self, id: u32) -> bool {
        match id {
            ID_OPEN_UI => {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).arg("ui").spawn();
                }
            }
            ID_PAUSE => {
                self.global_paused = !self.global_paused;
                let eff = self.effective_global_paused();
                for s in &mut self.slots {
                    s.sync_effective_pause(eff);
                }
                self.update_tray_tip();
            }
            ID_NEXT_RANDOM => {
                if let Err(e) = self.set_random_wallpaper() {
                    log::warn!("random wallpaper failed: {e:#}");
                }
            }
            ID_MUTE_TOGGLE => {
                self.muted_global = !self.muted_global;
                for s in &mut self.slots {
                    let dup_mute =
                        self.settings.wallpaper_arrangement == WallpaperArrangement::Duplicate
                            && !s.display.is_primary;
                    let muted = self.muted_global || dup_mute || s.volume == 0;
                    s.muted = muted;
                    let _ = s.player.set_muted(muted);
                }
                self.apply_playback_rules();
            }
            ID_SCALER_NONE => self.set_scaler_all(WallpaperScaler::None),
            ID_SCALER_FILL => self.set_scaler_all(WallpaperScaler::Fill),
            ID_SCALER_UNIFORM => self.set_scaler_all(WallpaperScaler::Uniform),
            ID_SCALER_UNIFORM_FILL => self.set_scaler_all(WallpaperScaler::UniformFill),
            ID_RELOAD => self.reload_wallpapers(),
            ID_CLOSE_ALL => self.close_all(),
            ID_STARTUP => {
                let next = !is_startup_enabled();
                if let Err(e) = set_startup_enabled(next) {
                    log::warn!("failed to toggle startup: {e:#}");
                }
            }
            ID_EXIT => return true,
            _ => {}
        }
        false
    }

    fn on_session_change(&mut self, event: u32) {
        match event {
            WTS_SESSION_LOCK => {
                if !self.session_locked {
                    log::info!("session locked; pausing wallpapers");
                    self.session_locked = true;
                    let eff = self.effective_global_paused();
                    for s in &mut self.slots {
                        s.sync_effective_pause(eff);
                    }
                    self.update_tray_tip();
                }
            }
            WTS_SESSION_UNLOCK => {
                log::info!("session unlocked; resuming playback evaluation");
                self.session_locked = false;
                let ww = self.host.worker_w();
                if !ww.0.is_null() && !lively_desktop::desktop::is_window_alive(ww) {
                    self.reload_wallpapers();
                }
                self.apply_playback_rules();
                self.update_tray_tip();
            }
            _ => {}
        }
    }

    fn shutdown(&mut self) {
        GLOBAL_MSG_HWND.store(0, Ordering::SeqCst);
        GLOBAL_WORKER_W.store(0, Ordering::SeqCst);
        self.stop_flag.store(true, Ordering::SeqCst);
        wake_pipe_server();
        unsafe {
            let _ = KillTimer(self.msg_hwnd, TIMER_PLAYBACK_ID);
            let _ = KillTimer(self.msg_hwnd, TIMER_BENCH_ID);
            let _ = KillTimer(self.msg_hwnd, TIMER_PLAYLIST_ID);
            let _ = UnregisterHotKey(self.msg_hwnd, HOTKEY_PAUSE_ID);
            let _ = UnregisterHotKey(self.msg_hwnd, HOTKEY_NEXT_ID);
            let _ = WTSUnRegisterSessionNotification(self.msg_hwnd);
        }
        if let Some(h) = self.worker_w_hook.take() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        self.close_all();
        self.tray = None;
        if let Some(handle) = self.pipe_thread.take() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
            while !handle.is_finished() && std::time::Instant::now() < deadline {
                wake_pipe_server();
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                log::warn!("pipe server thread did not exit within shutdown grace period");
            }
        }
    }
}

pub fn run_daemon(cli: ParsedCli) -> Result<()> {
    enable_per_monitor_dpi_awareness();

    let lively_dir = default_lively_data_dir();
    let rs_config_dir = default_rs_config_dir();
    let mut settings = load_settings_with_fallback(&rs_config_dir, &lively_dir);
    let extended = load_json::<ExtendedSettings>(&rs_config_dir.join("Graphics.json"))
        .unwrap_or_default();
    let app_rules = load_app_rules_with_fallback(&rs_config_dir, &lively_dir);
    let effective_prefer_mpv = cli.backend_prefer_mpv || extended.prefer_mpv;

    if let Some(sc) = cli.initial_scaler {
        settings.scaler_video = sc;
        settings.scaler_gif = sc;
        settings.wallpaper_scaling = sc;
    }
    if let Some(vol) = cli.initial_volume {
        settings.audio_volume_global = vol;
    }

    let host = DesktopHost::new(settings.is_worker_w_parent)
        .context("failed to initialize DesktopHost")?;
    let displays = enumerate_displays();
    let virtual_bounds = get_virtual_screen_bounds();

    let taskbar_msg = unsafe { RegisterWindowMessageW(PCWSTR(to_wide("TaskbarCreated").as_ptr())) };
    GLOBAL_TASKBAR_CREATED.store(taskbar_msg, Ordering::SeqCst);

    let msg_hwnd = create_message_window()?;
    GLOBAL_MSG_HWND.store(msg_hwnd.0 as isize, Ordering::SeqCst);

    unsafe {
        let _ = WTSRegisterSessionNotification(msg_hwnd, NOTIFY_FOR_THIS_SESSION);
    }

    let (ipc_tx, ipc_rx) = mpsc::channel();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = stop_flag.clone();
    let pipe_thread = std::thread::spawn(move || {
        run_pipe_server(
            ipc_tx,
            || {
                let raw = GLOBAL_MSG_HWND.load(Ordering::SeqCst);
                if raw != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(raw as *mut _),
                            WM_IPC_WAKE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            },
            stop_clone,
        );
    });

    let tray = if !cli.no_tray && cli.bench_secs.is_none() {
        Some(TrayIcon::add(msg_hwnd, "lively-rs"))
    } else {
        None
    };

    if cli.bench_ignore_pause {
        log::info!("bench-ignore-pause active: ignoring auto-pause rules");
    }

    let mut state = DaemonState {
        host,
        settings,
        extended,
        app_rules,
        displays,
        virtual_bounds,
        slots: Vec::new(),
        global_paused: false,
        session_locked: false,
        muted_global: false,
        prefer_mpv: effective_prefer_mpv,
        bench_ignore_pause: cli.bench_ignore_pause,
        random_cursor: 0,
        ipc_rx,
        pipe_thread: Some(pipe_thread),
        tray,
        worker_w_hook: None,
        msg_hwnd,
        stop_flag,
        bench_secs: cli.bench_secs,
        last_wallpaper_dir_fallback: lively_dir.join("Library"),
        rs_config_dir,
    };

    state.install_worker_w_hook();
    state.sync_playlist_timer();
    state.sync_hotkeys();

    if let Some(ref file) = cli.initial_file {
        if let Err(e) = state.set_wallpaper(file, cli.initial_monitor) {
            log::error!("failed to load initial wallpaper '{file}': {e:#}");
            if cli.bench_secs.is_some() {
                state.shutdown();
                unsafe {
                    let _ = DestroyWindow(msg_hwnd);
                }
                return Err(e);
            }
        }
    } else if !cli.no_restore {
        state.restore_initial_layout(&lively_dir);
    }

    let timer_ms = state.settings.process_timer_interval.clamp(100, 5000) as u32;
    unsafe {
        let _ = SetTimer(msg_hwnd, TIMER_PLAYBACK_ID, timer_ms, None);
        if let Some(secs) = state.bench_secs {
            let _ = SetTimer(msg_hwnd, TIMER_BENCH_ID, (secs.max(1) * 1000) as u32, None);
        }
    }

    STATE.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Ensure cleanup if loop exited unexpectedly.
    STATE.with(|cell| {
        if let Some(mut st) = cell.borrow_mut().take() {
            st.shutdown();
        }
    });
    Ok(())
}

fn create_message_window() -> Result<HWND> {
    let class_w = to_wide(MSG_WINDOW_CLASS);
    let hinst = unsafe { GetModuleHandleW(None) }?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(class_w.as_ptr()),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }
    // Hidden zero-size top-level WS_POPUP window (NOT HWND_MESSAGE) so Win32 delivers
    // broadcast messages such as WM_DISPLAYCHANGE and TaskbarCreated.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_w.as_ptr()),
            PCWSTR(class_w.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            hinst,
            None,
        )
    }
    .context("CreateWindowExW message window failed")?;
    Ok(hwnd)
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if event == EVENT_OBJECT_DESTROY {
        let ww = GLOBAL_WORKER_W.load(Ordering::SeqCst);
        if ww != 0 && hwnd.0 as isize == ww {
            let msg_hwnd = GLOBAL_MSG_HWND.load(Ordering::SeqCst);
            if msg_hwnd != 0 {
                let _ = PostMessageW(
                    HWND(msg_hwnd as *mut _),
                    WM_WORKERW_DESTROYED,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

struct DispatchGuard;

impl Drop for DispatchGuard {
    fn drop(&mut self) {
        IN_DISPATCH.with(|f| f.set(false));
    }
}

fn enqueue_event(event: PendingEvent) {
    PENDING_EVENTS.with(|q| {
        if let Ok(mut queue) = q.try_borrow_mut() {
            if event.is_coalescible() && queue.contains(&event) {
                return;
            }
            queue.push_back(event);
        }
    });
}

fn pop_event() -> Option<PendingEvent> {
    PENDING_EVENTS.with(|q| q.try_borrow_mut().ok().and_then(|mut queue| queue.pop_front()))
}

fn dispatch_event(hwnd: HWND, initial: PendingEvent) {
    let already_dispatching = IN_DISPATCH.with(|f| {
        if f.get() {
            true
        } else {
            f.set(true);
            false
        }
    });
    if already_dispatching {
        enqueue_event(initial);
        return;
    }

    let _guard = DispatchGuard;
    let mut current = Some(initial);
    while let Some(event) = current {
        let state_opt = STATE.with(|cell| cell.try_borrow_mut().ok().and_then(|mut c| c.take()));
        let Some(mut st) = state_opt else {
            if matches!(event, PendingEvent::Close) {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            break;
        };

        let mut close_now = false;
        let mut post_close = false;
        match event {
            PendingEvent::TaskbarCreated => {
                if st.host.has_explorer_restarted() {
                    log::info!("Explorer restarted; reloading wallpapers");
                    st.reload_wallpapers();
                }
            }
            PendingEvent::IpcWake => {
                while let Ok(req) = st.ipc_rx.try_recv() {
                    let (resp, quit) = st.handle_ipc_command(req.cmd);
                    let _ = req.reply.send(resp);
                    if quit {
                        post_close = true;
                    }
                }
            }
            PendingEvent::TimerPlayback => {
                st.apply_playback_rules();
            }
            PendingEvent::TimerBench => {
                let status = st.build_status();
                if let Ok(json) = serde_json::to_string_pretty(&status) {
                    println!("{json}");
                }
                post_close = true;
            }
            PendingEvent::TimerPlaylist => {
                if st.extended.playlist.enabled {
                    let _ = st.set_random_wallpaper();
                }
            }
            PendingEvent::Hotkey(id) => {
                if id == HOTKEY_PAUSE_ID {
                    st.handle_tray_command(ID_PAUSE);
                } else if id == HOTKEY_NEXT_ID {
                    let _ = st.set_random_wallpaper();
                }
            }
            PendingEvent::DisplayChange => {
                st.on_display_change();
            }
            PendingEvent::WorkerWDestroyed => {
                st.on_worker_w_destroyed();
            }
            PendingEvent::SessionChange(ev) => {
                st.on_session_change(ev);
            }
            PendingEvent::TrayCommand(cmd) => {
                if st.handle_tray_command(cmd) {
                    post_close = true;
                }
            }
            PendingEvent::Close => {
                close_now = true;
            }
        }

        if close_now {
            st.shutdown();
            drop(st);
            PENDING_EVENTS.with(|q| {
                if let Ok(mut queue) = q.try_borrow_mut() {
                    queue.clear();
                }
            });
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            break;
        }

        STATE.with(|cell| {
            if let Ok(mut c) = cell.try_borrow_mut() {
                *c = Some(st);
            }
        });

        if post_close {
            unsafe {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }

        current = pop_event();
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_msg = GLOBAL_TASKBAR_CREATED.load(Ordering::Relaxed);
    if taskbar_msg != 0 && msg == taskbar_msg {
        dispatch_event(hwnd, PendingEvent::TaskbarCreated);
        return LRESULT(0);
    }

    match msg {
        WM_IPC_WAKE => {
            dispatch_event(hwnd, PendingEvent::IpcWake);
            LRESULT(0)
        }
        WM_TIMER => {
            let id = wparam.0;
            if id == TIMER_PLAYBACK_ID {
                dispatch_event(hwnd, PendingEvent::TimerPlayback);
            } else if id == TIMER_BENCH_ID {
                dispatch_event(hwnd, PendingEvent::TimerBench);
            } else if id == TIMER_PLAYLIST_ID {
                dispatch_event(hwnd, PendingEvent::TimerPlaylist);
            }
            LRESULT(0)
        }
        WM_HOTKEY => {
            dispatch_event(hwnd, PendingEvent::Hotkey(wparam.0 as i32));
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            dispatch_event(hwnd, PendingEvent::DisplayChange);
            LRESULT(0)
        }
        WM_WORKERW_DESTROYED => {
            dispatch_event(hwnd, PendingEvent::WorkerWDestroyed);
            LRESULT(0)
        }
        WM_WTSSESSION_CHANGE => {
            let ev = wparam.0 as u32;
            if ev == WTS_SESSION_LOCK || ev == WTS_SESSION_UNLOCK {
                dispatch_event(hwnd, PendingEvent::SessionChange(ev));
            }
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_LBUTTONDBLCLK {
                dispatch_event(hwnd, PendingEvent::TrayCommand(ID_OPEN_UI));
            } else if event == WM_RBUTTONUP && !IN_DISPATCH.with(|f| f.get()) {
                let menu_params = STATE.with(|cell| {
                    cell.try_borrow().ok().and_then(|c| {
                        c.as_ref().map(|st| {
                            (
                                st.global_paused,
                                st.muted_global,
                                st.active_scaler(),
                                is_startup_enabled(),
                            )
                        })
                    })
                });
                if let Some((paused, muted, scaler, startup)) = menu_params {
                    let cmd = TrayIcon::show_context_menu(hwnd, paused, muted, scaler, startup);
                    if cmd != 0 {
                        dispatch_event(hwnd, PendingEvent::TrayCommand(cmd));
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            dispatch_event(hwnd, PendingEvent::Close);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn is_url(s: &str) -> bool {
    let lower = s.trim_start().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn resolve_wallpaper_or_url(raw: &str) -> Result<ResolvedWallpaper> {
    if is_url(raw) {
        let trimmed = raw.trim();
        let info = LivelyInfoModel {
            title: Some(trimmed.to_string()),
            wallpaper_type: WallpaperType::VideoStream,
            file_name: Some(trimmed.to_string()),
            is_absolute_path: true,
            ..Default::default()
        };
        return Ok(ResolvedWallpaper {
            info,
            info_dir: PathBuf::new(),
            file_path: PathBuf::from(trimmed),
            thumbnail_path: None,
            preview_path: None,
            is_online: true,
        });
    }
    resolve_wallpaper(Path::new(raw))
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}
