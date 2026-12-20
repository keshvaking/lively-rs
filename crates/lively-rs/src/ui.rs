use crate::ipc::send_client_command;
use crate::startup::{is_startup_enabled, set_startup_enabled};
use anyhow::{Context, Result};
use lively_desktop::display::enable_per_monitor_dpi_awareness;
use lively_models::{
    default_lively_data_dir, default_rs_config_dir, load_json, load_settings_with_fallback,
    save_json, scan_library, DaemonStatus, ExtendedSettings, GraphicsAdapterPref,
    GraphicsSettings, IpcCommand, IpcResponse, LibraryItemSummary, PlaylistSettings,
    ProcessMonitorAlgorithm, QualityPreset, ShadowQuality, WallpaperArrangement, WallpaperScaler,
    WallpaperType,
};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, GENERIC_READ, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, GetStockObject, GetTextExtentPoint32W,
    InvalidateRect, LineTo, MoveToEx, Rectangle, RoundRect, SelectClipRgn, SelectObject,
    SetBkMode, SetBrushOrgEx, SetStretchBltMode, SetTextColor, StretchBlt, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_BOLD,
    FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, HALFTONE, HBITMAP, HDC, HFONT, HGDIOBJ, NULL_BRUSH,
    PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeMedianCut,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW, KillTimer, LoadCursorW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer,
    ShowWindow, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT,
    ICON_BIG, ICON_SMALL, IDC_ARROW, IDC_HAND, MF_CHECKED, MF_STRING, MF_UNCHECKED, MSG,
    SW_SHOW, SW_SHOWNORMAL, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN,
    WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_SETICON, WM_SIZE, WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

const UI_CLASS: &str = "LivelyRsControlPanel";
const TIMER_POLL_ID: usize = 1;
const TIMER_SMOKE_ID: usize = 2;

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

// Fluent-inspired dark palette matching the reference Settings screenshot
const COL_BG: COLORREF = rgb(28, 31, 36);
const COL_SURFACE: COLORREF = rgb(23, 26, 31);
const COL_ROW: COLORREF = rgb(39, 43, 49);
const COL_ROW_HOVER: COLORREF = rgb(46, 51, 59);
const COL_ROW_BORDER: COLORREF = rgb(54, 59, 68);
const COL_SEG_BG: COLORREF = rgb(28, 31, 36);
const COL_SEG_ACTIVE: COLORREF = rgb(54, 60, 70);
const COL_TAB_ACTIVE_BG: COLORREF = rgb(34, 54, 72);
const COL_TAB_ACTIVE_BORDER: COLORREF = rgb(79, 148, 190);
const COL_TOGGLE_ON: COLORREF = rgb(72, 189, 238);
const COL_TOGGLE_OFF: COLORREF = rgb(70, 75, 86);
const COL_ACCENT: COLORREF = rgb(79, 148, 190);
const COL_ACCENT_HOVER: COLORREF = rgb(98, 168, 212);
const COL_TEXT: COLORREF = rgb(238, 241, 246);
const COL_TEXT_DIM: COLORREF = rgb(146, 154, 168);
const COL_GREEN: COLORREF = rgb(72, 199, 142);
const COL_AMBER: COLORREF = rgb(245, 180, 66);
const COL_RED: COLORREF = rgb(235, 97, 97);
const COL_BADGE_VIDEO: COLORREF = rgb(46, 98, 186);
const COL_BADGE_GIF: COLORREF = rgb(116, 70, 179);
const COL_BADGE_PIC: COLORREF = rgb(38, 128, 89);
const COL_BADGE_WEB: COLORREF = rgb(156, 102, 28);
const COL_TRACK: COLORREF = rgb(58, 64, 76);

const THUMB_W: u32 = 280;
const THUMB_H: u32 = 158;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Library,
    Settings(SettingsTab),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Quality,
    Playback,
    Playlists,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterMode {
    All,
    Media,
    Web,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    Seek,
    Volume,
    Scrollbar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowIcon {
    Preset,
    Fps,
    Resolution,
    Particles,
    Bloom,
    Shadow,
    Reflections,
    Ssao,
    Gpu,
    Scale,
    Layout,
    Pause,
    Toggle,
    Audio,
    Playlist,
    Hotkey,
    Folder,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    ViewLibrary,
    ViewSettings,
    Tab(SettingsTab),
    Filter(FilterMode),
    AddFile,
    Refresh,
    Card(usize),
    PlayPause,
    Random,
    Reload,
    CloseWp,
    ShutdownDaemon,
    Mute,
    SeekBar,
    VolumeBar,
    Scaler(WallpaperScaler),
    Layout(WallpaperArrangement),
    Algorithm(ProcessMonitorAlgorithm),
    FullscreenPause,
    FocusPause,
    BatteryPause,
    PowerSaverPause,
    RemoteDesktopPause,
    AudioOnlyDesktop,
    Autostart,
    HwAccel,
    BackendMpv,
    DesktopIcons(bool),
    OpenLibraryFolder,
    // Quality & Performance controls (matching screenshot)
    Preset(QualityPreset),
    TargetFps(u32),
    RenderRes(u32),
    ParticleDensity(u32),
    ToggleBloom,
    DropdownShadow,
    ToggleReflections,
    ToggleSsao,
    DropdownAdapter,
    // Playlists & Hotkeys controls
    TogglePlaylist,
    ToggleShuffle,
    PlaylistInterval(u32),
    ToggleHotkeys,
    ScrollTrack,
}

struct HitRect {
    rect: RECT,
    target: HitTarget,
}

struct CachedThumb {
    hbm: HBITMAP,
    w: i32,
    h: i32,
}

impl Drop for CachedThumb {
    fn drop(&mut self) {
        if !self.hbm.0.is_null() {
            unsafe {
                let _ = DeleteObject(self.hbm);
            }
        }
    }
}

struct LibraryCard {
    item: LibraryItemSummary,
    thumb: Option<CachedThumb>,
}

struct UiFonts {
    title: HFONT,
    section: HFONT,
    body: HFONT,
    body_semi: HFONT,
    small: HFONT,
    badge: HFONT,
}

impl UiFonts {
    fn new(scale: f32) -> Self {
        let mk = |px: i32, weight: i32| -> HFONT {
            let face = to_wide("Segoe UI");
            unsafe {
                CreateFontW(
                    -(px as f32 * scale).round() as i32,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    0,
                    0,
                    CLEARTYPE_QUALITY.0 as u32,
                    0,
                    PCWSTR(face.as_ptr()),
                )
            }
        };
        Self {
            title: mk(17, FW_BOLD.0 as i32),
            section: mk(14, FW_SEMIBOLD.0 as i32),
            body: mk(13, FW_NORMAL.0 as i32),
            body_semi: mk(13, FW_MEDIUM.0 as i32),
            small: mk(11, FW_NORMAL.0 as i32),
            badge: mk(10, FW_SEMIBOLD.0 as i32),
        }
    }
}

impl Drop for UiFonts {
    fn drop(&mut self) {
        unsafe {
            for f in [
                self.title,
                self.section,
                self.body,
                self.body_semi,
                self.small,
                self.badge,
            ] {
                if !f.0.is_null() {
                    let _ = DeleteObject(f);
                }
            }
        }
    }
}

struct UiState {
    hwnd: HWND,
    dpi_scale: f32,
    fonts: UiFonts,
    view: ViewMode,
    cards: Vec<LibraryCard>,
    filter: FilterMode,
    status: Option<DaemonStatus>,
    extended: ExtendedSettings,
    daemon_online: bool,
    startup_enabled: bool,
    wallpaper_dir: String,
    toast: String,
    scroll_y: i32,
    max_scroll: i32,
    hover: Option<HitTarget>,
    dragging: Option<DragKind>,
    drag_value: f64,
    scroll_drag_offset: i32,
    hits: Vec<HitRect>,
    thumb_rect_cache: RECT,
    #[allow(dead_code)]
    smoke_test: bool,
}

thread_local! {
    static UI_STATE: RefCell<Option<UiState>> = const { RefCell::new(None) };
}

#[allow(dead_code)]
pub fn run_ui(smoke_test: bool) -> Result<()> {
    run_ui_with_view(smoke_test, false)
}

pub fn run_ui_with_view(smoke_test: bool, start_on_settings: bool) -> Result<()> {
    enable_per_monitor_dpi_awareness();
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();

    let result = (|| -> Result<()> {
        let class_w = to_wide(UI_CLASS);
        let title_w = to_wide("Lively RS — Control Panel & Settings");
        let hinst = unsafe { GetModuleHandleW(None) }?;
        let hicon_big = crate::icon::load_app_icon(48);
        let hicon_small = crate::icon::load_app_icon(16);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(ui_wnd_proc),
            hInstance: hinst.into(),
            hIcon: hicon_big,
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1060,
                780,
                HWND::default(),
                None,
                hinst,
                None,
            )
        }
        .context("CreateWindowExW UI failed")?;

        let dark: i32 = 1;
        unsafe {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(hicon_big.0 as isize));
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(hicon_small.0 as isize));
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
        }

        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };

        let lively_dir = default_lively_data_dir();
        let rs_dir = default_rs_config_dir();
        let fallback_settings = load_settings_with_fallback(&rs_dir, &lively_dir);
        let initial_ext =
            load_json::<ExtendedSettings>(&rs_dir.join("Graphics.json")).unwrap_or_default();

        let mut state = UiState {
            hwnd,
            dpi_scale: scale,
            fonts: UiFonts::new(scale),
            view: if start_on_settings {
                ViewMode::Settings(SettingsTab::Quality)
            } else {
                ViewMode::Library
            },
            cards: Vec::new(),
            filter: FilterMode::All,
            status: None,
            extended: initial_ext,
            daemon_online: false,
            startup_enabled: is_startup_enabled(),
            wallpaper_dir: fallback_settings.wallpaper_dir,
            toast: String::new(),
            scroll_y: 0,
            max_scroll: 0,
            hover: None,
            dragging: None,
            drag_value: 0.0,
            scroll_drag_offset: 0,
            hits: Vec::new(),
            thumb_rect_cache: RECT::default(),
            smoke_test,
        };

        state.poll_status();
        state.reload_library();

        UI_STATE.with(|c| {
            *c.borrow_mut() = Some(state);
        });

        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetTimer(hwnd, TIMER_POLL_ID, 500, None);
            if smoke_test {
                let _ = SetTimer(hwnd, TIMER_SMOKE_ID, 1800, None);
            }
        }

        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).into() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !hicon_small.0.is_null() {
                let _ = DestroyIcon(hicon_small);
            }
            if !hicon_big.0.is_null() {
                let _ = DestroyIcon(hicon_big);
            }
        }
        Ok(())
    })();

    UI_STATE.with(|c| {
        let _ = c.borrow_mut().take();
    });
    if com_ok {
        unsafe { CoUninitialize() };
    }
    result
}

impl UiState {
    fn s(&self, px: i32) -> i32 {
        (px as f32 * self.dpi_scale).round() as i32
    }

    fn poll_status(&mut self) -> bool {
        let prev_online = self.daemon_online;
        let prev_sig = self.status_sig();
        match send_client_command(&IpcCommand::Status) {
            Ok(IpcResponse::Status(st)) => {
                self.daemon_online = true;
                self.extended = st.extended.clone();
                if !st.wallpaper_dir.is_empty() {
                    self.wallpaper_dir = st.wallpaper_dir.clone();
                }
                self.status = Some(st);
            }
            _ => {
                self.daemon_online = false;
                self.status = None;
            }
        }
        prev_online != self.daemon_online || prev_sig != self.status_sig()
    }

    fn status_sig(&self) -> Option<(bool, bool, i32, i32, i32, u64, i64, String)> {
        self.status.as_ref().map(|s| {
            let wp = s.wallpapers.first();
            (
                s.paused_global,
                s.muted_global,
                s.volume_global,
                s.scaler.as_i32(),
                s.arrangement.as_i32(),
                wp.map_or(0, |w| w.frames_rendered),
                wp.map_or(0, |w| (w.position_sec * 10.0).round() as i64),
                format!(
                    "{:?}|{:?}|{}|{}|{}",
                    s.extended.graphics.preset,
                    s.extended.graphics.adapter_pref,
                    s.extended.graphics.target_fps,
                    s.extended.graphics.render_resolution_pct,
                    s.algorithm
                ),
            )
        })
    }

    fn reload_library(&mut self) {
        let items = match send_client_command(&IpcCommand::ListLibrary) {
            Ok(IpcResponse::Library { items }) => items,
            _ => {
                let lively_dir = default_lively_data_dir();
                let mut found = scan_library(Path::new(&self.wallpaper_dir));
                if found.is_empty() {
                    found = scan_library(&lively_dir.join("Library"));
                }
                found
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
                    .collect()
            }
        };

        let wic: Option<IWICImagingFactory> =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() };

        self.cards = items
            .into_iter()
            .map(|item| {
                let thumb = wic.as_ref().and_then(|f| {
                    item.thumbnail_path
                        .as_deref()
                        .and_then(|p| load_thumbnail_dib(f, Path::new(p), THUMB_W, THUMB_H))
                });
                LibraryCard { item, thumb }
            })
            .collect();
        drop(wic);
        self.scroll_y = 0;
        self.toast = format!("Loaded {} wallpaper(s)", self.cards.len());
    }

    fn filtered_indices(&self) -> Vec<usize> {
        self.cards
            .iter()
            .enumerate()
            .filter(|(_, c)| match self.filter {
                FilterMode::All => true,
                FilterMode::Media => matches!(
                    c.item.wallpaper_type,
                    WallpaperType::Video
                        | WallpaperType::VideoStream
                        | WallpaperType::Gif
                        | WallpaperType::Picture
                ),
                FilterMode::Web => matches!(
                    c.item.wallpaper_type,
                    WallpaperType::Web | WallpaperType::WebAudio | WallpaperType::Url
                ),
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn is_card_active(&self, item: &LibraryItemSummary) -> bool {
        self.status.as_ref().is_some_and(|st| {
            st.wallpapers
                .iter()
                .any(|w| w.file_path.eq_ignore_ascii_case(&item.file_path))
        })
    }

    fn send_cmd(&mut self, cmd: IpcCommand) {
        match send_client_command(&cmd) {
            Ok(IpcResponse::Ok { message }) => {
                if let Some(m) = message {
                    self.toast = m;
                }
            }
            Ok(IpcResponse::Error { message }) => {
                self.toast = format!("Error: {message}");
            }
            Ok(_) => {}
            Err(_) => {
                self.toast = "Daemon offline — start LivelyRS.exe first".to_string();
            }
        }
        self.poll_status();
    }

    fn save_graphics_update(&mut self, next: GraphicsSettings) {
        self.extended.graphics = next.clone().sanitized();
        let _ = save_json(
            &default_rs_config_dir().join("Graphics.json"),
            &self.extended,
        );
        self.send_cmd(IpcCommand::SetGraphics {
            settings: self.extended.graphics.clone(),
        });
    }

    fn save_playlist_update(&mut self, next: PlaylistSettings) {
        self.extended.playlist = next.clone();
        let _ = save_json(
            &default_rs_config_dir().join("Graphics.json"),
            &self.extended,
        );
        self.send_cmd(IpcCommand::SetPlaylist { settings: next });
    }

    fn handle_click(&mut self, target: HitTarget, x: i32) {
        match target {
            HitTarget::ViewLibrary => {
                self.view = ViewMode::Library;
                self.scroll_y = 0;
            }
            HitTarget::ViewSettings => {
                self.view = ViewMode::Settings(SettingsTab::Quality);
                self.scroll_y = 0;
            }
            HitTarget::Tab(tab) => {
                self.view = ViewMode::Settings(tab);
                self.scroll_y = 0;
            }
            HitTarget::Filter(f) => {
                self.filter = f;
                self.scroll_y = 0;
            }
            HitTarget::Refresh => {
                self.poll_status();
                self.reload_library();
            }
            HitTarget::AddFile | HitTarget::DropdownShadow | HitTarget::DropdownAdapter => {
                // Handled outside UI_STATE borrow in WM_LBUTTONDOWN.
            }
            HitTarget::Card(idx) => {
                if let Some(card) = self.cards.get(idx) {
                    if matches!(
                        card.item.wallpaper_type,
                        WallpaperType::Web | WallpaperType::WebAudio | WallpaperType::Url
                    ) {
                        self.toast =
                            "Web/HTML wallpapers require WebView2 (omitted to save RAM)"
                                .to_string();
                    } else {
                        let target_path = if Path::new(&card.item.info_dir)
                            .join("LivelyInfo.json")
                            .exists()
                        {
                            card.item.info_dir.clone()
                        } else {
                            card.item.file_path.clone()
                        };
                        self.send_cmd(IpcCommand::SetWallpaper {
                            file: target_path,
                            monitor: None,
                        });
                    }
                }
            }
            HitTarget::PlayPause => self.send_cmd(IpcCommand::TogglePause),
            HitTarget::Random => self.send_cmd(IpcCommand::RandomWallpaper),
            HitTarget::Reload => self.send_cmd(IpcCommand::Reload),
            HitTarget::CloseWp => self.send_cmd(IpcCommand::CloseWallpaper { monitor: None }),
            HitTarget::ShutdownDaemon => self.send_cmd(IpcCommand::Shutdown),
            HitTarget::Mute => {
                let muted = self.status.as_ref().is_some_and(|s| s.muted_global);
                self.send_cmd(IpcCommand::SetMuted { muted: !muted });
            }
            HitTarget::SeekBar => {
                if let Some(r) = self.find_hit_rect(HitTarget::SeekBar) {
                    self.dragging = Some(DragKind::Seek);
                    self.drag_value = slider_frac(x, r);
                    unsafe { SetCapture(self.hwnd) };
                }
            }
            HitTarget::VolumeBar => {
                if let Some(r) = self.find_hit_rect(HitTarget::VolumeBar) {
                    self.dragging = Some(DragKind::Volume);
                    self.drag_value = slider_frac(x, r);
                    unsafe { SetCapture(self.hwnd) };
                }
            }
            HitTarget::Scaler(sc) => self.send_cmd(IpcCommand::SetScaler { scaler: sc }),
            HitTarget::Layout(l) => self.send_cmd(IpcCommand::SetLayout { layout: l }),
            HitTarget::Algorithm(algo) => {
                self.send_cmd(IpcCommand::SetPauseAlgorithm { algorithm: algo })
            }
            HitTarget::FullscreenPause => {
                let cur = self.status.as_ref().is_none_or(|s| s.pause_on_fullscreen);
                self.send_cmd(IpcCommand::SetFullscreenPause { pause: !cur });
            }
            HitTarget::FocusPause => {
                let cur = self.status.as_ref().is_some_and(|s| s.pause_on_focus);
                self.send_cmd(IpcCommand::SetFocusPause { pause: !cur });
            }
            HitTarget::BatteryPause => {
                let cur = self.status.as_ref().is_some_and(|s| s.pause_on_battery);
                self.send_cmd(IpcCommand::SetBatteryPause { pause: !cur });
            }
            HitTarget::PowerSaverPause => {
                let cur = self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.pause_on_power_saver);
                self.send_cmd(IpcCommand::SetPowerSaverPause { pause: !cur });
            }
            HitTarget::RemoteDesktopPause => {
                let cur = self
                    .status
                    .as_ref()
                    .is_none_or(|s| s.pause_on_remote_desktop);
                self.send_cmd(IpcCommand::SetRemoteDesktopPause { pause: !cur });
            }
            HitTarget::AudioOnlyDesktop => {
                let cur = self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.audio_only_on_desktop);
                self.send_cmd(IpcCommand::SetAudioOnlyOnDesktop { enabled: !cur });
            }
            HitTarget::HwAccel => {
                let cur = self.status.as_ref().is_none_or(|s| s.hw_accel);
                self.send_cmd(IpcCommand::SetHwAccel { enabled: !cur });
            }
            HitTarget::BackendMpv => {
                let cur = self
                    .status
                    .as_ref()
                    .map_or(self.extended.prefer_mpv, |s| s.prefer_mpv);
                self.extended.prefer_mpv = !cur;
                let _ = save_json(
                    &default_rs_config_dir().join("Graphics.json"),
                    &self.extended,
                );
                self.send_cmd(IpcCommand::SetBackendPreferMpv { prefer_mpv: !cur });
            }
            HitTarget::DesktopIcons(visible) => {
                self.send_cmd(IpcCommand::SetDesktopIcons { visible })
            }
            HitTarget::OpenLibraryFolder => {
                let p = if Path::new(&self.wallpaper_dir).exists() {
                    self.wallpaper_dir.clone()
                } else {
                    default_lively_data_dir().join("Library").to_string_lossy().into_owned()
                };
                let wide = to_wide(&p);
                let verb = to_wide("open");
                unsafe {
                    let _ = ShellExecuteW(
                        self.hwnd,
                        PCWSTR(verb.as_ptr()),
                        PCWSTR(wide.as_ptr()),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    );
                }
            }
            HitTarget::Autostart => {
                let next = !self.startup_enabled;
                match set_startup_enabled(next) {
                    Ok(()) => {
                        self.startup_enabled = next;
                        self.toast = if next {
                            "Autostart enabled (LivelyRS)".to_string()
                        } else {
                            "Autostart disabled".to_string()
                        };
                    }
                    Err(e) => self.toast = format!("Autostart error: {e:#}"),
                }
            }
            HitTarget::Preset(preset) => {
                let mut g = self.extended.graphics.clone();
                g.apply_preset(preset);
                self.save_graphics_update(g);
            }
            HitTarget::TargetFps(fps) => {
                let mut g = self.extended.graphics.clone();
                g.target_fps = fps;
                g.preset = QualityPreset::Custom;
                self.save_graphics_update(g);
            }
            HitTarget::RenderRes(pct) => {
                let mut g = self.extended.graphics.clone();
                g.render_resolution_pct = pct;
                g.preset = QualityPreset::Custom;
                self.save_graphics_update(g);
            }
            HitTarget::ParticleDensity(pct) => {
                let mut g = self.extended.graphics.clone();
                g.particle_density_pct = pct;
                g.preset = QualityPreset::Custom;
                self.save_graphics_update(g);
            }
            HitTarget::ToggleBloom => {
                let mut g = self.extended.graphics.clone();
                g.bloom = !g.bloom;
                g.preset = QualityPreset::Custom;
                self.save_graphics_update(g);
            }
            HitTarget::ToggleReflections => {
                let mut g = self.extended.graphics.clone();
                g.reflections = !g.reflections;
                g.preset = QualityPreset::Custom;
                self.save_graphics_update(g);
            }
            HitTarget::ToggleSsao => {
                let mut g = self.extended.graphics.clone();
                g.ssao = !g.ssao;
                g.preset = QualityPreset::Custom;
                self.save_graphics_update(g);
            }
            HitTarget::TogglePlaylist => {
                let mut p = self.extended.playlist.clone();
                p.enabled = !p.enabled;
                self.save_playlist_update(p);
            }
            HitTarget::ToggleShuffle => {
                let mut p = self.extended.playlist.clone();
                p.shuffle = !p.shuffle;
                self.save_playlist_update(p);
            }
            HitTarget::PlaylistInterval(mins) => {
                let mut p = self.extended.playlist.clone();
                p.interval_minutes = mins;
                self.save_playlist_update(p);
            }
            HitTarget::ToggleHotkeys => {
                let next = !self.extended.hotkeys_enabled;
                self.extended.hotkeys_enabled = next;
                let _ = save_json(
                    &default_rs_config_dir().join("Graphics.json"),
                    &self.extended,
                );
                self.send_cmd(IpcCommand::SetHotkeysEnabled { enabled: next });
            }
            HitTarget::ScrollTrack => {}
        }
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    fn find_hit_rect(&self, target: HitTarget) -> Option<RECT> {
        self.hits
            .iter()
            .find(|h| h.target == target)
            .map(|h| h.rect)
    }

    fn hit_test(&self, x: i32, y: i32) -> Option<HitTarget> {
        for h in self.hits.iter().rev() {
            if pt_in_rect(x, y, h.rect) {
                return Some(h.target);
            }
        }
        None
    }

    fn paint(&mut self, hdc: HDC, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.hits.clear();

        unsafe {
            let mem_dc = CreateCompatibleDC(hdc);
            let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
            let old_bmp = SelectObject(mem_dc, mem_bmp);
            SetBkMode(mem_dc, TRANSPARENT);

            fill_rect(mem_dc, rect(0, 0, w, h), COL_BG);

            let header_h = self.s(54);
            let dock_h = if self.view == ViewMode::Library {
                self.s(102)
            } else {
                self.s(28)
            };
            let body_top = header_h;
            let body_bottom = (h - dock_h).max(body_top + 1);

            match self.view {
                ViewMode::Library => self.paint_grid(mem_dc, w, body_top, body_bottom),
                ViewMode::Settings(tab) => {
                    self.paint_settings(mem_dc, w, body_top, body_bottom, tab)
                }
            }

            // Header bar (drawn on top to clip scrolled content)
            fill_rect(mem_dc, rect(0, 0, w, header_h), COL_SURFACE);
            fill_rect(mem_dc, rect(0, header_h - 1, w, header_h), COL_ROW_BORDER);
            self.paint_header(mem_dc, w, header_h);

            // Bottom dock / footer
            fill_rect(mem_dc, rect(0, body_bottom, w, h), COL_SURFACE);
            fill_rect(mem_dc, rect(0, body_bottom, w, body_bottom + 1), COL_ROW_BORDER);
            if self.view == ViewMode::Library {
                self.paint_dock(mem_dc, w, body_bottom, h);
            } else {
                self.paint_settings_footer(mem_dc, w, body_bottom, h);
            }

            let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(mem_bmp);
            let _ = DeleteDC(mem_dc);
        }
    }

    fn paint_header(&mut self, hdc: HDC, w: i32, header_h: i32) {
        let pad = self.s(16);
        let cy = header_h / 2;

        draw_text(
            hdc,
            "Lively RS",
            rect(pad, 0, self.s(110), header_h),
            self.fonts.title,
            COL_TEXT,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        // Library / Settings primary switcher
        let btn_h = self.s(30);
        let btn_y = (header_h - btn_h) / 2;
        let sw_x = self.s(118);
        let lib_w = self.s(80);
        let set_w = self.s(86);
        let in_lib = self.view == ViewMode::Library;
        self.draw_tab_btn(
            hdc,
            rect(sw_x, btn_y, sw_x + lib_w, btn_y + btn_h),
            "Library",
            in_lib,
            HitTarget::ViewLibrary,
        );
        self.draw_tab_btn(
            hdc,
            rect(sw_x + lib_w + self.s(5), btn_y, sw_x + lib_w + self.s(5) + set_w, btn_y + btn_h),
            "Settings",
            !in_lib,
            HitTarget::ViewSettings,
        );

        // Status indicator
        let dot_x = sw_x + lib_w + set_w + self.s(26);
        let dot_r = self.s(4);
        let (dot_col, status_txt) = if !self.daemon_online {
            (COL_RED, "Offline".to_string())
        } else if let Some(st) = &self.status {
            if let Some(wp) = st.wallpapers.first() {
                if wp.paused || st.paused_global {
                    (COL_AMBER, format!("Paused · {}f", wp.frames_rendered))
                } else {
                    (COL_GREEN, format!("Playing · {}f", wp.frames_rendered))
                }
            } else {
                (COL_TEXT_DIM, "Idle".to_string())
            }
        } else {
            (COL_TEXT_DIM, "Offline".to_string())
        };
        draw_round_rect(
            hdc,
            rect(dot_x, cy - dot_r, dot_x + dot_r * 2, cy + dot_r),
            dot_r,
            dot_col,
            dot_col,
            1,
        );
        draw_text(
            hdc,
            &status_txt,
            rect(dot_x + dot_r * 2 + self.s(7), 0, dot_x + self.s(180), header_h),
            self.fonts.small,
            COL_TEXT_DIM,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );

        // Right side header actions (only show filter pills in Library view)
        let mut rx = w - pad;
        let refresh_w = self.s(78);
        self.draw_button(
            hdc,
            rect(rx - refresh_w, btn_y, rx, btn_y + btn_h),
            "Refresh",
            false,
            HitTarget::Refresh,
        );
        rx -= refresh_w + self.s(8);

        let add_w = self.s(108);
        self.draw_button(
            hdc,
            rect(rx - add_w, btn_y, rx, btn_y + btn_h),
            "+ Add File",
            true,
            HitTarget::AddFile,
        );
        rx -= add_w + self.s(14);

        if in_lib {
            for (mode, label, fw) in [
                (FilterMode::Web, "Web", self.s(54)),
                (FilterMode::Media, "Media", self.s(62)),
                (FilterMode::All, "All", self.s(48)),
            ] {
                self.draw_pill(
                    hdc,
                    rect(rx - fw, btn_y, rx, btn_y + btn_h),
                    label,
                    self.filter == mode,
                    HitTarget::Filter(mode),
                );
                rx -= fw + self.s(5);
            }
        }
    }

    fn paint_settings(&mut self, hdc: HDC, w: i32, top: i32, bottom: i32, tab: SettingsTab) {
        let max_content_w = self.s(880);
        let side_pad = ((w - max_content_w) / 2).max(self.s(28));
        let content_w = (w - side_pad * 2).max(self.s(360));
        let x0 = side_pad;

        // Scroll calculations (fixed tab bar height = 66px)
        let tab_bar_h = self.s(62);
        let body_top = top + tab_bar_h;
        let row_h = self.s(48);
        let row_gap = self.s(6);

        let row_count = match tab {
            SettingsTab::Quality => 9,
            SettingsTab::Playback => 9,
            SettingsTab::Playlists => 5,
            SettingsTab::System => 7,
        };
        let total_h = self.s(46) + row_count * (row_h + row_gap) + self.s(24);
        let view_h = (bottom - body_top).max(1);
        self.max_scroll = (total_h - view_h).max(0);
        self.scroll_y = self.scroll_y.clamp(0, self.max_scroll);

        let mut y = body_top - self.scroll_y;

        // Section heading
        let section_title = match tab {
            SettingsTab::Quality => "Graphics",
            SettingsTab::Playback => "Playback & Pause Rules",
            SettingsTab::Playlists => "Playlists & Global Hotkeys",
            SettingsTab::System => "Library & System",
        };
        if y + self.s(32) >= body_top && y <= bottom {
            draw_text(
                hdc,
                section_title,
                rect(x0, y, x0 + content_w, y + self.s(28)),
                self.fonts.section,
                COL_TEXT,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
        }
        y += self.s(36);

        match tab {
            SettingsTab::Quality => {
                let g = self.extended.graphics.clone();
                // 1. Quality preset
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Preset, "Quality preset", None);
                    self.draw_segmented_presets(hdc, r, g.preset);
                }
                y += row_h + row_gap;

                // 2. Target framerate
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(
                        hdc,
                        r,
                        RowIcon::Fps,
                        "Target framerate",
                        Some("Lower values reduce GPU usage"),
                    );
                    self.draw_segmented_fps(hdc, r, g.target_fps);
                }
                y += row_h + row_gap;

                // 3. Render resolution
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(
                        hdc,
                        r,
                        RowIcon::Resolution,
                        "Render resolution",
                        None,
                    );
                    self.draw_segmented_pct(
                        hdc,
                        r,
                        &[50, 75, 100],
                        g.render_resolution_pct,
                        |p| HitTarget::RenderRes(p),
                    );
                }
                y += row_h + row_gap;

                // 4. Particle density
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(
                        hdc,
                        r,
                        RowIcon::Particles,
                        "Particle density",
                        None,
                    );
                    self.draw_segmented_pct(
                        hdc,
                        r,
                        &[50, 75, 100],
                        g.particle_density_pct,
                        |p| HitTarget::ParticleDensity(p),
                    );
                }
                y += row_h + row_gap;

                // 5. Bloom
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Bloom, "Bloom", None);
                    self.draw_toggle_switch(hdc, r, g.bloom, HitTarget::ToggleBloom);
                }
                y += row_h + row_gap;

                // 6. 3D shadow quality
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(
                        hdc,
                        r,
                        RowIcon::Shadow,
                        "3D shadow quality",
                        None,
                    );
                    self.draw_dropdown(
                        hdc,
                        r,
                        self.s(110),
                        &g.shadow_quality.to_string(),
                        HitTarget::DropdownShadow,
                    );
                }
                y += row_h + row_gap;

                // 7. 3D reflections
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(
                        hdc,
                        r,
                        RowIcon::Reflections,
                        "3D reflections",
                        None,
                    );
                    self.draw_toggle_switch(hdc, r, g.reflections, HitTarget::ToggleReflections);
                }
                y += row_h + row_gap;

                // 8. Ambient occlusion (SSAO)
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(
                        hdc,
                        r,
                        RowIcon::Ssao,
                        "Ambient occlusion (SSAO)",
                        None,
                    );
                    self.draw_toggle_switch(hdc, r, g.ssao, HitTarget::ToggleSsao);
                }
                y += row_h + row_gap;

                // 9. Graphics adapter
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(
                        hdc,
                        r,
                        RowIcon::Gpu,
                        "Graphics adapter",
                        Some("Prefer integrated GPU to save battery on laptops"),
                    );
                    self.draw_dropdown(
                        hdc,
                        r,
                        self.s(226),
                        g.adapter_pref.label(),
                        HitTarget::DropdownAdapter,
                    );
                }
            }
            SettingsTab::Playback => {
                let st = self.status.clone();
                let cur_scaler = st.as_ref().map_or(WallpaperScaler::Fill, |s| s.scaler);
                let cur_layout = st
                    .as_ref()
                    .map_or(WallpaperArrangement::Per, |s| s.arrangement);
                let cur_algo = st
                    .as_ref()
                    .map(|s| s.algorithm.as_str())
                    .unwrap_or("Grid")
                    .to_string();
                let fs_p = st.as_ref().is_none_or(|s| s.pause_on_fullscreen);
                let fo_p = st.as_ref().is_some_and(|s| s.pause_on_focus);
                let bat_p = st.as_ref().is_some_and(|s| s.pause_on_battery);
                let sav_p = st.as_ref().is_some_and(|s| s.pause_on_power_saver);
                let rdp_p = st.as_ref().is_none_or(|s| s.pause_on_remote_desktop);
                let audio_d = st.as_ref().is_some_and(|s| s.audio_only_on_desktop);

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Scale, "Wallpaper scaling", None);
                    self.draw_segmented_generic(
                        hdc,
                        r,
                        &[
                            ("None", cur_scaler == WallpaperScaler::None, HitTarget::Scaler(WallpaperScaler::None)),
                            ("Fill", cur_scaler == WallpaperScaler::Fill, HitTarget::Scaler(WallpaperScaler::Fill)),
                            ("Fit", cur_scaler == WallpaperScaler::Uniform, HitTarget::Scaler(WallpaperScaler::Uniform)),
                            ("Cover", cur_scaler == WallpaperScaler::UniformFill, HitTarget::Scaler(WallpaperScaler::UniformFill)),
                        ],
                    );
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Layout, "Multi-display layout", None);
                    self.draw_segmented_generic(
                        hdc,
                        r,
                        &[
                            ("Per Screen", cur_layout == WallpaperArrangement::Per, HitTarget::Layout(WallpaperArrangement::Per)),
                            ("Span", cur_layout == WallpaperArrangement::Span, HitTarget::Layout(WallpaperArrangement::Span)),
                            ("Duplicate", cur_layout == WallpaperArrangement::Duplicate, HitTarget::Layout(WallpaperArrangement::Duplicate)),
                        ],
                    );
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Pause, "Pause detection mode", Some("How desktop coverage is detected"));
                    self.draw_segmented_generic(
                        hdc,
                        r,
                        &[
                            ("Grid", cur_algo.eq_ignore_ascii_case("Grid"), HitTarget::Algorithm(ProcessMonitorAlgorithm::Grid)),
                            ("Focus", cur_algo.eq_ignore_ascii_case("Foreground"), HitTarget::Algorithm(ProcessMonitorAlgorithm::Foreground)),
                            ("All", cur_algo.eq_ignore_ascii_case("All"), HitTarget::Algorithm(ProcessMonitorAlgorithm::All)),
                            ("Game", cur_algo.eq_ignore_ascii_case("GameMode"), HitTarget::Algorithm(ProcessMonitorAlgorithm::GameMode)),
                        ],
                    );
                }
                y += row_h + row_gap;

                for (title, sub, val, target, icon) in [
                    ("Pause on fullscreen apps", Some("Automatically pause when a game or app fills the screen"), fs_p, HitTarget::FullscreenPause, RowIcon::Pause),
                    ("Pause when any app focused", Some("Requires fullscreen pause enabled"), fo_p, HitTarget::FocusPause, RowIcon::Toggle),
                    ("Pause on battery power", None, bat_p, HitTarget::BatteryPause, RowIcon::Toggle),
                    ("Pause in Battery Saver mode", None, sav_p, HitTarget::PowerSaverPause, RowIcon::Toggle),
                    ("Pause in Remote Desktop", None, rdp_p, HitTarget::RemoteDesktopPause, RowIcon::Toggle),
                    ("Play audio only on desktop", Some("Mute wallpaper when another app is in front"), audio_d, HitTarget::AudioOnlyDesktop, RowIcon::Audio),
                ] {
                    let r = rect(x0, y, x0 + content_w, y + row_h);
                    if self.row_visible(r, body_top, bottom) {
                        self.draw_settings_row_bg(hdc, r, icon, title, sub);
                        self.draw_toggle_switch(hdc, r, val, target);
                    }
                    y += row_h + row_gap;
                }
            }
            SettingsTab::Playlists => {
                let p = self.extended.playlist.clone();

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Playlist, "Auto-rotate playlist", Some("Automatically cycle through your media wallpapers"));
                    self.draw_toggle_switch(hdc, r, p.enabled, HitTarget::TogglePlaylist);
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Fps, "Rotation interval", Some("Minutes between wallpaper changes"));
                    self.draw_segmented_generic(
                        hdc,
                        r,
                        &[
                            ("1m", p.interval_minutes == 1, HitTarget::PlaylistInterval(1)),
                            ("5m", p.interval_minutes == 5, HitTarget::PlaylistInterval(5)),
                            ("15m", p.interval_minutes == 15, HitTarget::PlaylistInterval(15)),
                            ("30m", p.interval_minutes == 30, HitTarget::PlaylistInterval(30)),
                            ("60m", p.interval_minutes == 60, HitTarget::PlaylistInterval(60)),
                        ],
                    );
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Playlist, "Shuffle order", None);
                    self.draw_toggle_switch(hdc, r, p.shuffle, HitTarget::ToggleShuffle);
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Hotkey, "Global hotkeys", Some("Ctrl+Alt+P pause/resume  ·  Ctrl+Alt+N next wallpaper"));
                    self.draw_toggle_switch(hdc, r, self.extended.hotkeys_enabled, HitTarget::ToggleHotkeys);
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Playlist, "Skip to next wallpaper", None);
                    let bw = self.s(110);
                    let bh = self.s(30);
                    let by = (r.top + r.bottom - bh) / 2;
                    self.draw_button(hdc, rect(r.right - self.s(16) - bw, by, r.right - self.s(16), by + bh), "Next Now", true, HitTarget::Random);
                }
            }
            SettingsTab::System => {
                let hw_accel = self.status.as_ref().is_none_or(|s| s.hw_accel);
                let prefer_mpv = self.status.as_ref().map_or(self.extended.prefer_mpv, |s| s.prefer_mpv);
                let gpu_txt = self
                    .status
                    .as_ref()
                    .map(|s| s.active_gpu_name.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Not active")
                    .to_string();
                let wp_dir_display = self.wallpaper_dir.clone();

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Folder, "Wallpaper library folder", Some(&wp_dir_display));
                    let bw = self.s(110);
                    let bh = self.s(30);
                    let by = (r.top + r.bottom - bh) / 2;
                    self.draw_button(hdc, rect(r.right - self.s(16) - bw, by, r.right - self.s(16), by + bh), "Open Folder", false, HitTarget::OpenLibraryFolder);
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::System, "Start with Windows", Some("Registers HKCU\\...\\Run\\LivelyRS"));
                    self.draw_toggle_switch(hdc, r, self.startup_enabled, HitTarget::Autostart);
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Gpu, "Hardware video acceleration", Some(&format!("Active GPU: {gpu_txt}")));
                    self.draw_toggle_switch(hdc, r, hw_accel, HitTarget::HwAccel);
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Resolution, "Use MPV low-RAM fallback", Some("Turn off for native Media Foundation + D3D11"));
                    self.draw_toggle_switch(hdc, r, prefer_mpv, HitTarget::BackendMpv);
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Layout, "Desktop icons", None);
                    self.draw_segmented_generic(
                        hdc,
                        r,
                        &[
                            ("Show", false, HitTarget::DesktopIcons(true)),
                            ("Hide", false, HitTarget::DesktopIcons(false)),
                        ],
                    );
                }
                y += row_h + row_gap;

                let host_info = self
                    .status
                    .as_ref()
                    .map(|s| format!("PID {} · {} · {} wallpaper(s)", s.pid, if s.raised_desktop { "Win11 24H2+ Raised Desktop" } else { "Classic WorkerW" }, s.wallpapers.len()))
                    .unwrap_or_else(|| "Daemon is not running".to_string());
                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::System, "Daemon status", Some(&host_info));
                    let bh = self.s(30);
                    let by = (r.top + r.bottom - bh) / 2;
                    let rw = self.s(76);
                    self.draw_button(hdc, rect(r.right - self.s(16) - rw * 2 - self.s(8), by, r.right - self.s(16) - rw - self.s(8), by + bh), "Reload", false, HitTarget::Reload);
                    self.draw_button(hdc, rect(r.right - self.s(16) - rw, by, r.right - self.s(16), by + bh), "Stop", false, HitTarget::ShutdownDaemon);
                }
                y += row_h + row_gap;

                let r = rect(x0, y, x0 + content_w, y + row_h);
                if self.row_visible(r, body_top, bottom) {
                    self.draw_settings_row_bg(hdc, r, RowIcon::Folder, "Config storage", Some("%LOCALAPPDATA%\\lively-rs\\Graphics.json (UI exits to 0 MB)"));
                }
            }
        }

        // Fixed 4-tab bar drawn on top so scrolling never bleeds over it
        fill_rect(hdc, rect(0, top, w, body_top), COL_BG);
        let tab_outer = rect(x0, top + self.s(14), x0 + content_w, top + self.s(54));
        draw_round_rect(hdc, tab_outer, self.s(8), rgb(24, 27, 32), COL_ROW_BORDER, 1);
        let tab_pad = self.s(3);
        let tw = (content_w - tab_pad * 2) / 4;
        for (idx, (t, label)) in [
            (SettingsTab::Quality, "Quality & Performance"),
            (SettingsTab::Playback, "Playback & Rules"),
            (SettingsTab::Playlists, "Playlists & Hotkeys"),
            (SettingsTab::System, "Library & System"),
        ]
        .iter()
        .enumerate()
        {
            let tx = tab_outer.left + tab_pad + idx as i32 * tw;
            let tr_right = if idx == 3 {
                tab_outer.right - tab_pad
            } else {
                tx + tw
            };
            let tr = rect(
                tx,
                tab_outer.top + tab_pad,
                tr_right,
                tab_outer.bottom - tab_pad,
            );
            let active = tab == *t;
            let hovered = self.hover == Some(HitTarget::Tab(*t));
            if active {
                draw_round_rect(
                    hdc,
                    tr,
                    self.s(6),
                    COL_TAB_ACTIVE_BG,
                    COL_TAB_ACTIVE_BORDER,
                    1,
                );
            } else if hovered {
                draw_round_rect(hdc, tr, self.s(6), COL_ROW, COL_ROW, 1);
            }
            draw_text(
                hdc,
                label,
                tr,
                if active {
                    self.fonts.body_semi
                } else {
                    self.fonts.body
                },
                if active { COL_TEXT } else { COL_TEXT_DIM },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            self.hits.push(HitRect {
                rect: tr,
                target: HitTarget::Tab(*t),
            });
        }

        // Scrollbar if settings exceed window height
        self.draw_scrollbar(hdc, w, body_top, bottom, view_h, total_h);
    }

    fn row_visible(&self, r: RECT, top: i32, bottom: i32) -> bool {
        r.bottom > top && r.top < bottom
    }

    fn draw_settings_row_bg(
        &self,
        hdc: HDC,
        r: RECT,
        icon: RowIcon,
        title: &str,
        subtitle: Option<&str>,
    ) {
        draw_round_rect(hdc, r, self.s(7), COL_ROW, COL_ROW_BORDER, 1);

        // Simple clean vector icon glyph on the left
        let icx = r.left + self.s(26);
        let icy = (r.top + r.bottom) / 2;
        draw_row_icon(hdc, icx, icy, self.s(7), icon, COL_TEXT_DIM);

        let text_left = r.left + self.s(48);
        let text_right = r.right - self.s(260);
        if let Some(sub) = subtitle {
            draw_text(
                hdc,
                title,
                rect(text_left, r.top + self.s(6), text_right, icy + self.s(1)),
                self.fonts.body_semi,
                COL_TEXT,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            draw_text(
                hdc,
                sub,
                rect(text_left, icy, text_right, r.bottom - self.s(6)),
                self.fonts.small,
                COL_TEXT_DIM,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else {
            draw_text(
                hdc,
                title,
                rect(text_left, r.top, text_right, r.bottom),
                self.fonts.body_semi,
                COL_TEXT,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
    }

    fn draw_segmented_presets(&mut self, hdc: HDC, row: RECT, active: QualityPreset) {
        self.draw_segmented_generic(
            hdc,
            row,
            &[
                ("Low", active == QualityPreset::Low, HitTarget::Preset(QualityPreset::Low)),
                ("Medium", active == QualityPreset::Medium, HitTarget::Preset(QualityPreset::Medium)),
                ("High", active == QualityPreset::High, HitTarget::Preset(QualityPreset::High)),
                ("Ultra", active == QualityPreset::Ultra, HitTarget::Preset(QualityPreset::Ultra)),
                ("Custom", active == QualityPreset::Custom, HitTarget::Preset(QualityPreset::Custom)),
            ],
        );
    }

    fn draw_segmented_fps(&mut self, hdc: HDC, row: RECT, active_fps: u32) {
        let pad_r = self.s(16);
        let badge_w = self.s(62);
        let seg_h = self.s(30);
        let sy = (row.top + row.bottom - seg_h) / 2;

        // Numeric display box on far right (matches screenshot `[ 30 ]`)
        let badge_r = rect(row.right - pad_r - badge_w, sy, row.right - pad_r, sy + seg_h);
        draw_round_rect(hdc, badge_r, self.s(5), rgb(20, 22, 27), COL_ROW_BORDER, 1);
        draw_text(
            hdc,
            &active_fps.to_string(),
            badge_r,
            self.fonts.body_semi,
            COL_TEXT,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        let right_edge = badge_r.left - self.s(8);
        self.draw_segmented_at(
            hdc,
            right_edge,
            sy,
            seg_h,
            &[
                ("15", active_fps == 15, HitTarget::TargetFps(15)),
                ("24", active_fps == 24, HitTarget::TargetFps(24)),
                ("30", active_fps == 30, HitTarget::TargetFps(30)),
                ("60", active_fps == 60, HitTarget::TargetFps(60)),
                ("120", active_fps == 120, HitTarget::TargetFps(120)),
            ],
        );
    }

    fn draw_segmented_pct(
        &mut self,
        hdc: HDC,
        row: RECT,
        values: &[u32],
        active: u32,
        make_target: impl Fn(u32) -> HitTarget,
    ) {
        let items: Vec<(String, bool, HitTarget)> = values
            .iter()
            .map(|&v| (format!("{v}%"), active == v, make_target(v)))
            .collect();
        let refs: Vec<(&str, bool, HitTarget)> =
            items.iter().map(|(s, a, t)| (s.as_str(), *a, *t)).collect();
        self.draw_segmented_generic(hdc, row, &refs);
    }

    fn draw_segmented_generic(
        &mut self,
        hdc: HDC,
        row: RECT,
        items: &[(&str, bool, HitTarget)],
    ) {
        let seg_h = self.s(30);
        let sy = (row.top + row.bottom - seg_h) / 2;
        self.draw_segmented_at(hdc, row.right - self.s(16), sy, seg_h, items);
    }

    fn draw_segmented_at(
        &mut self,
        hdc: HDC,
        right_edge: i32,
        sy: i32,
        seg_h: i32,
        items: &[(&str, bool, HitTarget)],
    ) {
        let pad = self.s(2);
        let widths: Vec<i32> = items
            .iter()
            .map(|(lbl, active, _)| {
                let f = if *active {
                    self.fonts.body_semi
                } else {
                    self.fonts.small
                };
                (measure_text_w(hdc, lbl, f) + self.s(22)).max(self.s(42))
            })
            .collect();
        let total_w: i32 = widths.iter().sum::<i32>() + pad * 2;
        let container = rect(right_edge - total_w, sy, right_edge, sy + seg_h);
        draw_round_rect(hdc, container, self.s(6), COL_SEG_BG, COL_ROW_BORDER, 1);

        let mut x = container.left + pad;
        for (idx, &(lbl, active, target)) in items.iter().enumerate() {
            let iw = widths[idx];
            let ir = rect(x, sy + pad, x + iw, sy + seg_h - pad);
            let hovered = self.hover == Some(target);
            if active {
                draw_round_rect(hdc, ir, self.s(4), COL_SEG_ACTIVE, rgb(84, 92, 106), 1);
            } else if hovered {
                draw_round_rect(hdc, ir, self.s(4), COL_ROW_HOVER, COL_ROW_HOVER, 1);
            }
            draw_text(
                hdc,
                lbl,
                ir,
                if active {
                    self.fonts.body_semi
                } else {
                    self.fonts.small
                },
                if active { COL_TEXT } else { COL_TEXT_DIM },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            self.hits.push(HitRect { rect: ir, target });
            x += iw;
        }
    }

    fn draw_toggle_switch(&mut self, hdc: HDC, row: RECT, on: bool, target: HitTarget) {
        let tw = self.s(40);
        let th = self.s(20);
        let tx = row.right - self.s(16) - tw;
        let ty = (row.top + row.bottom - th) / 2;
        let r = rect(tx, ty, tx + tw, ty + th);
        let bg = if on { COL_TOGGLE_ON } else { COL_TOGGLE_OFF };
        let border = if self.hover == Some(target) {
            COL_TEXT_DIM
        } else {
            bg
        };
        draw_round_rect(hdc, r, th / 2, bg, border, 1);

        let kr = self.s(7);
        let kcx = if on { r.right - self.s(10) } else { r.left + self.s(10) };
        let kcy = (r.top + r.bottom) / 2;
        let knob_col = if on { rgb(18, 22, 28) } else { COL_TEXT };
        draw_round_rect(
            hdc,
            rect(kcx - kr, kcy - kr, kcx + kr, kcy + kr),
            kr,
            knob_col,
            knob_col,
            1,
        );
        self.hits.push(HitRect { rect: r, target });
    }

    fn draw_dropdown(
        &mut self,
        hdc: HDC,
        row: RECT,
        width: i32,
        label: &str,
        target: HitTarget,
    ) {
        let dh = self.s(32);
        let dy = (row.top + row.bottom - dh) / 2;
        let r = rect(row.right - self.s(16) - width, dy, row.right - self.s(16), dy + dh);
        let bg = if self.hover == Some(target) {
            COL_ROW_HOVER
        } else {
            rgb(30, 33, 39)
        };
        draw_round_rect(hdc, r, self.s(5), bg, COL_ROW_BORDER, 1);
        draw_text(
            hdc,
            label,
            rect(r.left + self.s(10), r.top, r.right - self.s(26), r.bottom),
            self.fonts.small,
            COL_TEXT,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        // Down chevron
        let cx = r.right - self.s(14);
        let cy = (r.top + r.bottom) / 2;
        unsafe {
            let pen = CreatePen(PS_SOLID, 1, COL_TEXT_DIM);
            let old = SelectObject(hdc, pen);
            let _ = MoveToEx(hdc, cx - self.s(4), cy - self.s(2), None);
            let _ = LineTo(hdc, cx, cy + self.s(2));
            let _ = LineTo(hdc, cx + self.s(4), cy - self.s(2));
            SelectObject(hdc, old);
            let _ = DeleteObject(pen);
        }
        self.hits.push(HitRect { rect: r, target });
    }

    fn paint_settings_footer(&self, hdc: HDC, w: i32, top: i32, bottom: i32) {
        let pad = self.s(16);
        draw_text(
            hdc,
            &self.toast,
            rect(pad, top, w / 2 + self.s(120), bottom),
            self.fonts.small,
            COL_TEXT_DIM,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        let right_txt = self
            .status
            .as_ref()
            .map(|s| {
                let gpu = if s.active_gpu_name.is_empty() {
                    "Auto GPU"
                } else {
                    &s.active_gpu_name
                };
                format!("{gpu} · {}fps · {}%", s.extended.graphics.target_fps, s.extended.graphics.render_resolution_pct)
            })
            .unwrap_or_else(|| "Settings auto-save to lively-rs/Graphics.json".to_string());
        draw_text(
            hdc,
            &right_txt,
            rect(w / 2, top, w - pad, bottom),
            self.fonts.small,
            COL_TEXT_DIM,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }

    fn paint_grid(&mut self, hdc: HDC, w: i32, top: i32, bottom: i32) {
        let pad = self.s(18);
        let gap = self.s(14);
        let sb_w = self.s(10);
        let avail_w = (w - pad * 2 - sb_w).max(self.s(220));
        let min_card_w = self.s(210);
        let cols = ((avail_w + gap) / (min_card_w + gap)).clamp(1, 5);
        let card_w = ((avail_w - gap * (cols - 1)) / cols).max(self.s(160));
        let thumb_h = (card_w as f32 * 9.0 / 16.0).round() as i32;
        let label_h = self.s(34);
        let card_h = thumb_h + label_h;

        let filtered = self.filtered_indices();
        let rows = (filtered.len() as i32 + cols - 1) / cols;
        let content_h = if rows > 0 {
            pad * 2 + rows * card_h + (rows - 1) * gap
        } else {
            0
        };
        let view_h = (bottom - top).max(1);
        self.max_scroll = (content_h - view_h).max(0);
        self.scroll_y = self.scroll_y.clamp(0, self.max_scroll);

        if filtered.is_empty() {
            draw_text(
                hdc,
                "No wallpapers match this filter. Click '+ Add File...' to pick a video or image.",
                rect(pad, top, w - pad * 2, bottom - top),
                self.fonts.body,
                COL_TEXT_DIM,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            self.thumb_rect_cache = RECT::default();
            return;
        }

        for (slot, &card_idx) in filtered.iter().enumerate() {
            let r_idx = slot as i32 / cols;
            let c_idx = slot as i32 % cols;
            let x = pad + c_idx * (card_w + gap);
            let y = top + pad + r_idx * (card_h + gap) - self.scroll_y;
            if y + card_h < top || y > bottom {
                continue;
            }

            let card_rect = rect(x, y, x + card_w, y + card_h);
            let item = &self.cards[card_idx].item;
            let is_active = self.is_card_active(item);
            let is_hover = self.hover == Some(HitTarget::Card(card_idx));

            let bg = if is_hover { COL_ROW_HOVER } else { COL_ROW };
            let border = if is_active {
                COL_ACCENT
            } else if is_hover {
                rgb(78, 92, 120)
            } else {
                COL_ROW_BORDER
            };
            draw_round_rect(
                hdc,
                card_rect,
                self.s(8),
                bg,
                border,
                if is_active { 2 } else { 1 },
            );

            let pad_in = self.s(1);
            let t_rect = rect(x + pad_in, y + pad_in, x + card_w - pad_in, y + thumb_h);
            let clip_r = self.s(7);
            if let Some(ref thumb) = self.cards[card_idx].thumb {
                draw_bitmap_rounded(hdc, thumb, t_rect, clip_r);
            } else {
                draw_round_rect(hdc, t_rect, clip_r, COL_SEG_BG, COL_SEG_BG, 1);
                draw_text(
                    hdc,
                    type_badge_label(item.wallpaper_type),
                    t_rect,
                    self.fonts.body,
                    COL_TEXT_DIM,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
            // Crisp bottom hairline separating thumbnail from title bar
            fill_rect(hdc, rect(t_rect.left, t_rect.bottom - 1, t_rect.right, t_rect.bottom), rgb(44, 49, 58));

            let (b_label, b_col) = (
                type_badge_label(item.wallpaper_type),
                type_badge_color(item.wallpaper_type),
            );
            let bw = measure_text_w(hdc, b_label, self.fonts.badge) + self.s(16);
            let bh = self.s(20);
            let br = rect(
                t_rect.right - bw - self.s(8),
                t_rect.top + self.s(8),
                t_rect.right - self.s(8),
                t_rect.top + self.s(8) + bh,
            );
            draw_round_rect(hdc, br, self.s(5), b_col, b_col, 1);
            draw_text(
                hdc,
                b_label,
                br,
                self.fonts.badge,
                COL_TEXT,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            if is_active {
                let aw = measure_text_w(hdc, "ACTIVE", self.fonts.badge) + self.s(16);
                let ab = rect(
                    t_rect.left + self.s(8),
                    t_rect.top + self.s(8),
                    t_rect.left + self.s(8) + aw,
                    t_rect.top + self.s(8) + bh,
                );
                draw_round_rect(hdc, ab, self.s(5), COL_ACCENT, COL_ACCENT, 1);
                draw_text(
                    hdc,
                    "ACTIVE",
                    ab,
                    self.fonts.badge,
                    COL_TEXT,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }

            draw_text(
                hdc,
                &item.title,
                rect(x + self.s(10), y + thumb_h, x + card_w - self.s(10), y + card_h),
                self.fonts.body_semi,
                if is_active { COL_TEXT } else { rgb(220, 224, 234) },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            let vis_rect = rect(
                card_rect.left,
                card_rect.top.max(top),
                card_rect.right,
                card_rect.bottom.min(bottom),
            );
            if vis_rect.bottom > vis_rect.top {
                self.hits.push(HitRect {
                    rect: vis_rect,
                    target: HitTarget::Card(card_idx),
                });
            }
        }

        self.draw_scrollbar(hdc, w, top, bottom, view_h, content_h);
    }

    fn draw_scrollbar(
        &mut self,
        hdc: HDC,
        w: i32,
        top: i32,
        bottom: i32,
        view_h: i32,
        content_h: i32,
    ) {
        if self.max_scroll > 0 {
            let track_r = rect(w - self.s(12), top + self.s(8), w - self.s(4), bottom - self.s(8));
            let track_h = (track_r.bottom - track_r.top).max(1);
            let thumb_h = ((view_h as f64 / content_h.max(1) as f64) * track_h as f64)
                .round()
                .max(self.s(28) as f64) as i32;
            let frac = self.scroll_y as f64 / self.max_scroll as f64;
            let ty = track_r.top + ((track_h - thumb_h) as f64 * frac).round() as i32;
            let thumb_r = rect(track_r.left, ty, track_r.right, ty + thumb_h);
            draw_round_rect(hdc, track_r, self.s(3), COL_SEG_BG, COL_SEG_BG, 1);
            draw_round_rect(hdc, thumb_r, self.s(3), rgb(78, 86, 108), rgb(78, 86, 108), 1);
            self.thumb_rect_cache = thumb_r;
            self.hits.push(HitRect {
                rect: track_r,
                target: HitTarget::ScrollTrack,
            });
        } else {
            self.thumb_rect_cache = RECT::default();
        }
    }

    fn paint_dock(&mut self, hdc: HDC, w: i32, top: i32, bottom: i32) {
        let pad = self.s(16);
        let row1_y = top + self.s(12);
        let row1_h = self.s(32);

        let paused = self
            .status
            .as_ref()
            .is_some_and(|s| s.paused_global || s.wallpapers.first().is_some_and(|w| w.paused));
        let muted = self.status.as_ref().is_some_and(|s| s.muted_global);
        let vol = self.status.as_ref().map_or(0, |s| s.volume_global);
        let (pos, dur) = self
            .status
            .as_ref()
            .and_then(|s| s.wallpapers.first())
            .map_or((0.0, 0.0), |wp| (wp.position_sec, wp.duration_sec));
        let cur_scaler = self
            .status
            .as_ref()
            .map_or(WallpaperScaler::Fill, |s| s.scaler);
        let cur_layout = self
            .status
            .as_ref()
            .map_or(WallpaperArrangement::Per, |s| s.arrangement);
        let cur_algo = self
            .status
            .as_ref()
            .map(|s| s.algorithm.clone())
            .unwrap_or_else(|| "Grid".to_string());

        let mut x = pad;
        let pp_w = self.s(82);
        self.draw_button(
            hdc,
            rect(x, row1_y, x + pp_w, row1_y + row1_h),
            if paused { "Play" } else { "Pause" },
            true,
            HitTarget::PlayPause,
        );
        x += pp_w + self.s(7);

        for (label, bw, target) in [
            ("Random", self.s(76), HitTarget::Random),
            ("Reload", self.s(70), HitTarget::Reload),
            ("Close", self.s(64), HitTarget::CloseWp),
        ] {
            self.draw_button(
                hdc,
                rect(x, row1_y, x + bw, row1_y + row1_h),
                label,
                false,
                target,
            );
            x += bw + self.s(7);
        }

        let vol_bar_w = self.s(110);
        let vol_pct_w = self.s(42);
        let mute_w = self.s(62);
        let mut rx = w - pad;

        draw_text(
            hdc,
            &format!(
                "{}%",
                if self.dragging == Some(DragKind::Volume) {
                    (self.drag_value * 100.0).round() as i32
                } else {
                    vol
                }
            ),
            rect(rx - vol_pct_w, row1_y, rx, row1_y + row1_h),
            self.fonts.small,
            COL_TEXT_DIM,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );
        rx -= vol_pct_w + self.s(4);

        let vol_r = rect(rx - vol_bar_w, row1_y, rx, row1_y + row1_h);
        let vol_frac = if self.dragging == Some(DragKind::Volume) {
            self.drag_value
        } else if muted {
            0.0
        } else {
            (vol as f64 / 100.0).clamp(0.0, 1.0)
        };
        self.draw_slider(hdc, vol_r, vol_frac, HitTarget::VolumeBar);
        rx -= vol_bar_w + self.s(8);

        self.draw_button(
            hdc,
            rect(rx - mute_w, row1_y, rx, row1_y + row1_h),
            if muted { "Muted" } else { "Mute" },
            false,
            HitTarget::Mute,
        );
        rx -= mute_w + self.s(14);

        let seek_frac = if self.dragging == Some(DragKind::Seek) {
            self.drag_value
        } else if dur > 0.0 {
            (pos / dur).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let disp_pos = if self.dragging == Some(DragKind::Seek) && dur > 0.0 {
            self.drag_value * dur
        } else {
            pos
        };
        let time_w = self.s(82);
        let seek_left = x + self.s(8);
        let seek_right = (rx - time_w - self.s(6)).max(seek_left + self.s(60));
        self.draw_slider(
            hdc,
            rect(seek_left, row1_y, seek_right, row1_y + row1_h),
            seek_frac,
            HitTarget::SeekBar,
        );
        draw_text(
            hdc,
            &format!("{} / {}", fmt_time(disp_pos), fmt_time(dur)),
            rect(seek_right + self.s(6), row1_y, rx, row1_y + row1_h),
            self.fonts.small,
            COL_TEXT_DIM,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );

        let row2_y = top + self.s(54);
        let row2_h = self.s(26);
        let mut cx = pad;

        draw_text(hdc, "Scale:", rect(cx, row2_y, cx + self.s(42), row2_y + row2_h), self.fonts.small, COL_TEXT_DIM, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        cx += self.s(42);
        for (sc, label, bw) in [
            (WallpaperScaler::None, "None", self.s(50)),
            (WallpaperScaler::Fill, "Fill", self.s(40)),
            (WallpaperScaler::Uniform, "Fit", self.s(38)),
            (WallpaperScaler::UniformFill, "Cover", self.s(52)),
        ] {
            self.draw_pill(hdc, rect(cx, row2_y, cx + bw, row2_y + row2_h), label, cur_scaler == sc, HitTarget::Scaler(sc));
            cx += bw + self.s(4);
        }

        cx += self.s(14);
        draw_text(hdc, "Layout:", rect(cx, row2_y, cx + self.s(48), row2_y + row2_h), self.fonts.small, COL_TEXT_DIM, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        cx += self.s(48);
        for (ly, label, bw) in [
            (WallpaperArrangement::Per, "Per", self.s(40)),
            (WallpaperArrangement::Span, "Span", self.s(48)),
            (WallpaperArrangement::Duplicate, "Dup", self.s(42)),
        ] {
            self.draw_pill(hdc, rect(cx, row2_y, cx + bw, row2_y + row2_h), label, cur_layout == ly, HitTarget::Layout(ly));
            cx += bw + self.s(4);
        }

        cx += self.s(14);
        draw_text(hdc, "Pause:", rect(cx, row2_y, cx + self.s(44), row2_y + row2_h), self.fonts.small, COL_TEXT_DIM, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        cx += self.s(44);
        for (alg, name, label, bw) in [
            (ProcessMonitorAlgorithm::Grid, "Grid", "Grid", self.s(44)),
            (ProcessMonitorAlgorithm::Foreground, "Foreground", "Focus", self.s(50)),
            (ProcessMonitorAlgorithm::All, "All", "All", self.s(38)),
            (ProcessMonitorAlgorithm::GameMode, "GameMode", "Game", self.s(50)),
        ] {
            self.draw_pill(hdc, rect(cx, row2_y, cx + bw, row2_y + row2_h), label, cur_algo.eq_ignore_ascii_case(name), HitTarget::Algorithm(alg));
            cx += bw + self.s(4);
        }

        let r_txt = self
            .status
            .as_ref()
            .map(|s| format!("{} · {}fps · {}%", s.extended.graphics.preset, s.extended.graphics.target_fps, s.extended.graphics.render_resolution_pct))
            .unwrap_or_default();
        draw_text(hdc, &r_txt, rect(cx + self.s(8), row2_y, w - pad, row2_y + row2_h), self.fonts.small, COL_TEXT_DIM, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);

        draw_text(hdc, &self.toast, rect(pad, top + self.s(82), w - pad, bottom - self.s(2)), self.fonts.small, COL_TEXT_DIM, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
    }

    fn draw_tab_btn(&mut self, hdc: HDC, r: RECT, label: &str, active: bool, target: HitTarget) {
        let hovered = self.hover == Some(target);
        let (bg, border) = if active {
            (COL_TAB_ACTIVE_BG, COL_TAB_ACTIVE_BORDER)
        } else if hovered {
            (COL_ROW_HOVER, COL_ROW_BORDER)
        } else {
            (COL_SEG_BG, COL_ROW_BORDER)
        };
        draw_round_rect(hdc, r, self.s(6), bg, border, 1);
        draw_text(hdc, label, r, self.fonts.body_semi, if active { COL_TEXT } else { COL_TEXT_DIM }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        self.hits.push(HitRect { rect: r, target });
    }

    fn draw_button(&mut self, hdc: HDC, r: RECT, label: &str, accent: bool, target: HitTarget) {
        let hovered = self.hover == Some(target);
        let bg = if accent {
            if hovered { COL_ACCENT_HOVER } else { COL_ACCENT }
        } else if hovered {
            COL_ROW_HOVER
        } else {
            COL_ROW
        };
        let border = if accent { bg } else { COL_ROW_BORDER };
        draw_round_rect(hdc, r, self.s(6), bg, border, 1);
        draw_text(hdc, label, r, self.fonts.body_semi, COL_TEXT, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        self.hits.push(HitRect { rect: r, target });
    }

    fn draw_pill(&mut self, hdc: HDC, r: RECT, label: &str, active: bool, target: HitTarget) {
        let hovered = self.hover == Some(target);
        let bg = if active {
            COL_ACCENT
        } else if hovered {
            COL_ROW_HOVER
        } else {
            COL_ROW
        };
        let border = if active { COL_ACCENT } else { COL_ROW_BORDER };
        draw_round_rect(hdc, r, self.s(5), bg, border, 1);
        draw_text(hdc, label, r, self.fonts.small, if active { COL_TEXT } else { COL_TEXT_DIM }, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        self.hits.push(HitRect { rect: r, target });
    }

    fn draw_slider(&mut self, hdc: HDC, r: RECT, frac: f64, target: HitTarget) {
        let cy = (r.top + r.bottom) / 2;
        let th = self.s(4);
        draw_round_rect(hdc, rect(r.left, cy - th / 2, r.right, cy + th / 2), th / 2, COL_TRACK, COL_TRACK, 1);
        let f = frac.clamp(0.0, 1.0);
        let knob_x = r.left + ((r.right - r.left) as f64 * f).round() as i32;
        if knob_x > r.left {
            draw_round_rect(hdc, rect(r.left, cy - th / 2, knob_x, cy + th / 2), th / 2, COL_TOGGLE_ON, COL_TOGGLE_ON, 1);
        }
        let kr = self.s(6);
        let knob_col = if self.hover == Some(target) { COL_ACCENT_HOVER } else { COL_TEXT };
        draw_round_rect(hdc, rect(knob_x - kr, cy - kr, knob_x + kr, cy + kr), kr, knob_col, COL_TOGGLE_ON, 1);
        self.hits.push(HitRect { rect: r, target });
    }
}

fn draw_row_icon(hdc: HDC, cx: i32, cy: i32, r: i32, icon: RowIcon, col: COLORREF) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, col);
        let old_p = SelectObject(hdc, pen);
        let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        match icon {
            RowIcon::Preset => {
                let _ = MoveToEx(hdc, cx - r, cy + r / 2, None);
                let _ = LineTo(hdc, cx - r / 3, cy - r / 4);
                let _ = LineTo(hdc, cx + r / 4, cy + r / 4);
                let _ = LineTo(hdc, cx + r, cy - r / 2);
            }
            RowIcon::Fps => {
                let _ = Ellipse(hdc, cx - r, cy - r, cx + r, cy + r);
                let _ = MoveToEx(hdc, cx, cy, None);
                let _ = LineTo(hdc, cx + r / 2, cy - r / 2);
            }
            RowIcon::Resolution | RowIcon::Layout => {
                let _ = Rectangle(hdc, cx - r, cy - r + 2, cx + r, cy + r - 2);
                let _ = MoveToEx(hdc, cx - r / 3, cy - r + 2, None);
                let _ = LineTo(hdc, cx - r / 3, cy + r - 2);
                let _ = MoveToEx(hdc, cx + r / 3, cy - r + 2, None);
                let _ = LineTo(hdc, cx + r / 3, cy + r - 2);
            }
            RowIcon::Particles => {
                for (dx, dy) in [(-4, -3), (2, -4), (4, 1), (-1, 3), (-4, 3)] {
                    let _ = Rectangle(hdc, cx + dx, cy + dy, cx + dx + 2, cy + dy + 2);
                }
            }
            RowIcon::Bloom => {
                let _ = Ellipse(hdc, cx - r / 2, cy - r / 2, cx + r / 2, cy + r / 2);
                for (dx, dy) in [(0, -r), (0, r), (-r, 0), (r, 0)] {
                    let _ = MoveToEx(hdc, cx + dx / 2, cy + dy / 2, None);
                    let _ = LineTo(hdc, cx + dx, cy + dy);
                }
            }
            RowIcon::Shadow => {
                let _ = MoveToEx(hdc, cx, cy - r, None);
                let _ = LineTo(hdc, cx + r, cy + r - 1);
                let _ = LineTo(hdc, cx - r, cy + r - 1);
                let _ = LineTo(hdc, cx, cy - r);
            }
            RowIcon::Reflections => {
                let _ = MoveToEx(hdc, cx - r, cy, None);
                let _ = LineTo(hdc, cx + r, cy);
                let _ = MoveToEx(hdc, cx - r / 2, cy - r / 2, None);
                let _ = LineTo(hdc, cx + r / 2, cy - r / 2);
                let _ = MoveToEx(hdc, cx - r / 2, cy + r / 2, None);
                let _ = LineTo(hdc, cx + r / 2, cy + r / 2);
            }
            RowIcon::Ssao => {
                let _ = RoundRect(hdc, cx - r, cy - r, cx + r, cy + r, 4, 4);
                let _ = RoundRect(hdc, cx - r / 2, cy - r / 2, cx + r / 2, cy + r / 2, 2, 2);
            }
            RowIcon::Gpu => {
                let _ = Rectangle(hdc, cx - r, cy - r + 2, cx + r, cy + r - 2);
                let _ = MoveToEx(hdc, cx - r / 2, cy - 1, None);
                let _ = LineTo(hdc, cx + r / 2, cy - 1);
                let _ = MoveToEx(hdc, cx - r / 2, cy + 2, None);
                let _ = LineTo(hdc, cx + r / 4, cy + 2);
            }
            _ => {
                let _ = RoundRect(hdc, cx - r + 1, cy - r + 1, cx + r - 1, cy + r - 1, 3, 3);
            }
        }
        SelectObject(hdc, old_b);
        SelectObject(hdc, old_p);
        let _ = DeleteObject(pen);
    }
}

fn show_dropdown_menu(hwnd: HWND, anchor: RECT, items: &[&str], current_idx: usize) -> Option<usize> {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return None;
        };
        for (i, label) in items.iter().enumerate() {
            let flags = if i == current_idx { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING;
            let wide = to_wide(label);
            let _ = AppendMenuW(menu, flags, i + 1, PCWSTR(wide.as_ptr()));
        }
        let mut pt = POINT {
            x: anchor.left,
            y: anchor.bottom,
        };
        let _ = ClientToScreen(hwnd, &mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        if cmd.0 > 0 {
            Some((cmd.0 - 1) as usize)
        } else {
            None
        }
    }
}

unsafe extern "system" fn ui_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            UI_STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint(hdc, rc.right - rc.left, rc.bottom - rc.top);
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            UI_STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let step = st.s(64);
                        st.scroll_y = (st.scroll_y - (delta / 120) * step).clamp(0, st.max_scroll);
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut need_repaint = false;
            let mut clickable = false;
            UI_STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if let Some(drag) = st.dragging {
                            match drag {
                                DragKind::Seek => {
                                    if let Some(r) = st.find_hit_rect(HitTarget::SeekBar) {
                                        st.drag_value = slider_frac(x, r);
                                        need_repaint = true;
                                    }
                                }
                                DragKind::Volume => {
                                    if let Some(r) = st.find_hit_rect(HitTarget::VolumeBar) {
                                        st.drag_value = slider_frac(x, r);
                                        need_repaint = true;
                                    }
                                }
                                DragKind::Scrollbar => {
                                    if let Some(r) = st.find_hit_rect(HitTarget::ScrollTrack) {
                                        let thumb_h = (st.thumb_rect_cache.bottom - st.thumb_rect_cache.top).max(1);
                                        let usable = ((r.bottom - r.top) - thumb_h).max(1);
                                        let frac = ((y - r.top - st.scroll_drag_offset) as f64 / usable as f64).clamp(0.0, 1.0);
                                        st.scroll_y = (frac * st.max_scroll as f64).round() as i32;
                                        need_repaint = true;
                                    }
                                }
                            }
                            clickable = true;
                        } else {
                            let next_hover = st.hit_test(x, y);
                            clickable = next_hover.is_some();
                            if next_hover != st.hover {
                                st.hover = next_hover;
                                need_repaint = true;
                            }
                        }
                    }
                }
            });
            let _ = SetCursor(LoadCursorW(None, if clickable { IDC_HAND } else { IDC_ARROW }).unwrap_or_default());
            if need_repaint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut action = None;
            let mut anchor_rect = RECT::default();
            let mut shadow_idx = 0usize;
            let mut adapter_idx = 0usize;
            UI_STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if let Some(HitTarget::ScrollTrack) = st.hit_test(x, y) {
                            st.dragging = Some(DragKind::Scrollbar);
                            st.scroll_drag_offset = if pt_in_rect(x, y, st.thumb_rect_cache) {
                                y - st.thumb_rect_cache.top
                            } else {
                                (st.thumb_rect_cache.bottom - st.thumb_rect_cache.top) / 2
                            };
                            SetCapture(hwnd);
                        } else if let Some(target) = st.hit_test(x, y) {
                            anchor_rect = st.find_hit_rect(target).unwrap_or_default();
                            shadow_idx = match st.extended.graphics.shadow_quality {
                                ShadowQuality::Off => 0,
                                ShadowQuality::Low => 1,
                                ShadowQuality::Medium => 2,
                                ShadowQuality::High => 3,
                                ShadowQuality::Ultra => 4,
                            };
                            adapter_idx = match st.extended.graphics.adapter_pref {
                                GraphicsAdapterPref::Integrated => 0,
                                GraphicsAdapterPref::HighPerformance => 1,
                                GraphicsAdapterPref::Auto => 2,
                            };
                            action = Some(target);
                        }
                    }
                }
            });
            if let Some(target) = action {
                match target {
                    HitTarget::AddFile => {
                        if let Some(path) = open_file_dialog(hwnd) {
                            UI_STATE.with(|c| {
                                if let Ok(mut b) = c.try_borrow_mut() {
                                    if let Some(st) = b.as_mut() {
                                        st.send_cmd(IpcCommand::SetWallpaper {
                                            file: path,
                                            monitor: None,
                                        });
                                    }
                                }
                            });
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    HitTarget::DropdownShadow => {
                        let opts = ["Off", "Low", "Medium", "High", "Ultra"];
                        if let Some(sel) = show_dropdown_menu(hwnd, anchor_rect, &opts, shadow_idx) {
                            let val = match sel {
                                0 => ShadowQuality::Off,
                                1 => ShadowQuality::Low,
                                2 => ShadowQuality::Medium,
                                3 => ShadowQuality::High,
                                _ => ShadowQuality::Ultra,
                            };
                            UI_STATE.with(|c| {
                                if let Ok(mut b) = c.try_borrow_mut() {
                                    if let Some(st) = b.as_mut() {
                                        let mut g = st.extended.graphics.clone();
                                        g.shadow_quality = val;
                                        g.preset = QualityPreset::Custom;
                                        st.save_graphics_update(g);
                                    }
                                }
                            });
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    HitTarget::DropdownAdapter => {
                        let opts = [
                            "Integrated GPU (Recommended)",
                            "High Performance GPU",
                            "System Default (Auto)",
                        ];
                        if let Some(sel) = show_dropdown_menu(hwnd, anchor_rect, &opts, adapter_idx) {
                            let val = match sel {
                                0 => GraphicsAdapterPref::Integrated,
                                1 => GraphicsAdapterPref::HighPerformance,
                                _ => GraphicsAdapterPref::Auto,
                            };
                            UI_STATE.with(|c| {
                                if let Ok(mut b) = c.try_borrow_mut() {
                                    if let Some(st) = b.as_mut() {
                                        let mut g = st.extended.graphics.clone();
                                        g.adapter_pref = val;
                                        st.save_graphics_update(g);
                                    }
                                }
                            });
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    _ => {
                        UI_STATE.with(|c| {
                            if let Ok(mut b) = c.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    st.handle_click(target, x);
                                }
                            }
                        });
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let mut commit = None;
            UI_STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if let Some(drag) = st.dragging.take() {
                            let _ = ReleaseCapture();
                            commit = Some((drag, st.drag_value));
                        }
                    }
                }
            });
            if let Some((drag, val)) = commit {
                UI_STATE.with(|c| {
                    if let Ok(mut b) = c.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            match drag {
                                DragKind::Seek => {
                                    let pct = (val * 100.0).clamp(0.0, 100.0);
                                    st.send_cmd(IpcCommand::Seek {
                                        value: format!("{pct:.1}"),
                                        monitor: None,
                                    });
                                }
                                DragKind::Volume => {
                                    let vol = (val * 100.0).round().clamp(0.0, 100.0) as i32;
                                    st.send_cmd(IpcCommand::SetVolume {
                                        volume: vol.to_string(),
                                    });
                                }
                                DragKind::Scrollbar => {}
                            }
                        }
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let id = wparam.0;
            if id == TIMER_POLL_ID {
                let mut repaint = false;
                UI_STATE.with(|c| {
                    if let Ok(mut b) = c.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.dragging.is_none() && st.poll_status() {
                                repaint = true;
                            }
                        }
                    }
                });
                if repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            } else if id == TIMER_SMOKE_ID {
                UI_STATE.with(|c| {
                    if let Ok(b) = c.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            let thumbs = st.cards.iter().filter(|c| c.thumb.is_some()).count();
                            let summary = serde_json::json!({
                                "ui_smoke": "ok",
                                "daemon_online": st.daemon_online,
                                "cards_loaded": st.cards.len(),
                                "thumbnails_decoded": thumbs,
                                "view": format!("{:?}", st.view),
                                "graphics_preset": format!("{}", st.extended.graphics.preset),
                                "target_fps": st.extended.graphics.target_fps,
                                "adapter_pref": format!("{}", st.extended.graphics.adapter_pref),
                            });
                            println!("{summary}");
                        }
                    }
                });
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = KillTimer(hwnd, TIMER_POLL_ID);
            let _ = KillTimer(hwnd, TIMER_SMOKE_ID);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn load_thumbnail_dib(
    factory: &IWICImagingFactory,
    path: &Path,
    max_w: u32,
    max_h: u32,
) -> Option<CachedThumb> {
    if !path.is_file() {
        return None;
    }
    unsafe {
        let wide = to_wide_os(path.as_os_str());
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut fw = 0u32;
        let mut fh = 0u32;
        frame.GetSize(&mut fw, &mut fh).ok()?;
        if fw == 0 || fh == 0 {
            return None;
        }
        let scale = (max_w as f64 / fw as f64).min(max_h as f64 / fh as f64);
        let dw = (fw as f64 * scale).round().max(1.0) as u32;
        let dh = (fh as f64 * scale).round().max(1.0) as u32;

        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, dw, dh, WICBitmapInterpolationModeFant).ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .ok()?;

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dw as i32,
                biHeight: -(dh as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm = CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(hbm);
            return None;
        }
        let stride = dw * 4;
        let buf = std::slice::from_raw_parts_mut(bits as *mut u8, (stride * dh) as usize);
        if converter.CopyPixels(std::ptr::null(), stride, buf).is_err() {
            let _ = DeleteObject(hbm);
            return None;
        }
        Some(CachedThumb { hbm, w: dw as i32, h: dh as i32 })
    }
}

fn draw_bitmap_rounded(hdc: HDC, thumb: &CachedThumb, dst: RECT, radius: i32) {
    let dw = (dst.right - dst.left).max(1);
    let dh = (dst.bottom - dst.top).max(1);
    unsafe {
        // Clip top corners smoothly matching the rounded card border while keeping bottom flat.
        let rgn = CreateRoundRectRgn(
            dst.left,
            dst.top,
            dst.right + 1,
            dst.bottom + radius + 1,
            radius * 2,
            radius * 2,
        );
        let _ = SelectClipRgn(hdc, rgn);
        let mem = CreateCompatibleDC(hdc);
        let old = SelectObject(mem, thumb.hbm);
        SetStretchBltMode(hdc, HALFTONE);
        let _ = SetBrushOrgEx(hdc, 0, 0, None);
        let _ = StretchBlt(hdc, dst.left, dst.top, dw, dh, mem, 0, 0, thumb.w, thumb.h, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteDC(mem);
        let _ = SelectClipRgn(hdc, None);
        let _ = DeleteObject(rgn);
    }
}

fn measure_text_w(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut sz = SIZE::default();
    unsafe {
        let old_f = SelectObject(hdc, font);
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut sz);
        SelectObject(hdc, old_f);
    }
    sz.cx
}

fn open_file_dialog(owner: HWND) -> Option<String> {
    let mut file_buf = vec![0u16; 1024];
    let filter: Vec<u16> = "Wallpapers (*.mp4;*.mkv;*.webm;*.mov;*.gif;*.jpg;*.png;*.webp)\0*.mp4;*.mkv;*.webm;*.mov;*.avi;*.wmv;*.m4v;*.gif;*.jpg;*.jpeg;*.png;*.bmp;*.webp\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = to_wide("Select Wallpaper Video or Image");
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    let ok = unsafe { GetOpenFileNameW(&mut ofn) }.as_bool();
    if !ok {
        return None;
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    Some(String::from_utf16_lossy(&file_buf[..end]))
}

fn fill_rect(hdc: HDC, r: RECT, col: COLORREF) {
    unsafe {
        let br = CreateSolidBrush(col);
        let _ = FillRect(hdc, &r, br);
        let _ = DeleteObject(br);
    }
}

fn draw_round_rect(hdc: HDC, r: RECT, radius: i32, fill: COLORREF, border: COLORREF, bw: i32) {
    unsafe {
        let br = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, bw, border);
        let old_br: HGDIOBJ = SelectObject(hdc, br);
        let old_pen: HGDIOBJ = SelectObject(hdc, pen);
        let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
        SelectObject(hdc, old_br);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(br);
        let _ = DeleteObject(pen);
    }
}

fn draw_text(
    hdc: HDC,
    text: &str,
    mut r: RECT,
    font: HFONT,
    color: COLORREF,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    if text.is_empty() || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let needs_ellipsis = (flags.0 & DT_END_ELLIPSIS.0) != 0;
    // CRITICAL: `windows::DrawTextW` passes `cchText = slice.len()`!
    // Passing trailing `\0` padding inside `slice.len()` shifts `DT_CENTER`/`DT_RIGHT` text left!
    // For normal text pass the exact UTF-16 slice (no trailing NULs); for `DT_END_ELLIPSIS`
    // call raw `DrawTextW` with `cchText = -1` and +5 NUL slack bytes so ellipsis never overruns
    // AND centering/alignment stay pixel-exact.
    unsafe {
        let old_f = SelectObject(hdc, font);
        let _ = SetTextColor(hdc, color);
        if needs_ellipsis {
            #[link(name = "user32")]
            extern "system" {
                fn DrawTextW(
                    hdc: HDC,
                    lpchtext: *mut u16,
                    cchtext: i32,
                    lprc: *mut RECT,
                    format: u32,
                ) -> i32;
            }
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            wide.resize(wide.len() + 5, 0);
            let _ = DrawTextW(hdc, wide.as_mut_ptr(), -1, &mut r, (flags | DT_NOPREFIX).0);
        } else {
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            let _ = DrawTextW(hdc, &mut wide, &mut r, flags | DT_NOPREFIX);
        }
        SelectObject(hdc, old_f);
    }
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT { left, top, right, bottom }
}

fn pt_in_rect(x: i32, y: i32, r: RECT) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn slider_frac(x: i32, r: RECT) -> f64 {
    let w = (r.right - r.left).max(1);
    ((x - r.left) as f64 / w as f64).clamp(0.0, 1.0)
}

fn fmt_time(sec: f64) -> String {
    if !sec.is_finite() || sec < 0.0 {
        return "0:00".to_string();
    }
    let total = sec.floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn type_badge_label(t: WallpaperType) -> &'static str {
    match t {
        WallpaperType::Video | WallpaperType::VideoStream => "VIDEO",
        WallpaperType::Gif => "GIF",
        WallpaperType::Picture => "PIC",
        WallpaperType::Web | WallpaperType::WebAudio | WallpaperType::Url => "WEB",
        _ => "APP",
    }
}

fn type_badge_color(t: WallpaperType) -> COLORREF {
    match t {
        WallpaperType::Video | WallpaperType::VideoStream => COL_BADGE_VIDEO,
        WallpaperType::Gif => COL_BADGE_GIF,
        WallpaperType::Picture => COL_BADGE_PIC,
        WallpaperType::Web | WallpaperType::WebAudio | WallpaperType::Url => COL_BADGE_WEB,
        _ => COL_TRACK,
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn to_wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
