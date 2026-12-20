use crate::display::compute_target_rect;
use anyhow::{bail, Context, Result};
use lively_models::{DisplayMonitor, ScreenRect, WallpaperArrangement};
use windows::core::w;
use windows::Win32::Foundation::{
    GetLastError, SetLastError, BOOL, COLORREF, HWND, LPARAM, POINT, TRUE, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetForegroundWindow, GetParent, GetWindow,
    GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, SendMessageTimeoutW,
    SetLayeredWindowAttributes, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, GWL_EXSTYLE, GWL_STYLE, GW_HWNDNEXT, HWND_BOTTOM, LWA_ALPHA, SMTO_NORMAL,
    SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WS_CAPTION, WS_CHILD,
    WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_LAYERED,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_STATICEDGE, WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX,
    WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};

const WM_SPAWN_WORKER_W: u32 = 0x052C;

/// Manages Windows desktop layer discovery, wallpaper HWND parenting, Z-order maintenance,
/// and Explorer restart detection on both classic (Win10/Win11 <= 23H2) and raised-desktop
/// (Win11 24H2/25H2 Build 26100/26200+) shells.
pub struct DesktopHost {
    is_worker_w_parent: bool,
    is_raised_desktop: bool,
    progman: HWND,
    worker_w: HWND,
    shell_dll_def_view: HWND,
    original_worker_w: HWND,
    prev_explorer_pid: u32,
}

impl DesktopHost {
    /// Creates a new `DesktopHost` and initializes the desktop layer immediately.
    pub fn new(is_worker_w_parent: bool) -> Result<Self> {
        let mut host = Self {
            is_worker_w_parent,
            is_raised_desktop: false,
            progman: HWND::default(),
            worker_w: HWND::default(),
            shell_dll_def_view: HWND::default(),
            original_worker_w: HWND::default(),
            prev_explorer_pid: 0,
        };
        host.setup_desktop_layer()?;
        Ok(host)
    }

    /// Discovers `Progman`, detects Win11 24H2+/25H2 raised desktop mode, spawns `WorkerW`,
    /// locates `SHELLDLL_DefView` and `WorkerW`, and records the current Explorer PID.
    pub fn setup_desktop_layer(&mut self) -> Result<()> {
        let progman = unsafe { FindWindowW(w!("Progman"), None) }
            .context("failed to find Progman window")?;
        if progman.is_invalid() {
            bail!("Progman window handle is invalid");
        }

        let progman_ex_style = unsafe { GetWindowLongPtrW(progman, GWL_EXSTYLE) };
        let is_raised_desktop =
            (progman_ex_style & (WS_EX_NOREDIRECTIONBITMAP.0 as isize)) != 0;

        // Ask Progman to spawn the wallpaper WorkerW behind SHELLDLL_DefView.
        let sent = unsafe {
            SendMessageTimeoutW(
                progman,
                WM_SPAWN_WORKER_W,
                WPARAM(0x0D),
                LPARAM(0x01),
                SMTO_NORMAL,
                1000,
                None,
            )
        };
        if sent.0 == 0 {
            log::warn!("SendMessageTimeoutW(0x052C) to Progman returned 0");
        }

        let mut search = DefViewSearch::default();
        unsafe {
            let _ = EnumWindows(
                Some(find_def_view_proc),
                LPARAM(&mut search as *mut DefViewSearch as isize),
            );
        }

        let mut shell_dll_def_view = search.def_view;
        let mut worker_w = search.sibling_worker_w;

        if is_raised_desktop {
            worker_w = unsafe { FindWindowExW(progman, HWND::default(), w!("WorkerW"), None) }
                .unwrap_or_default();
            if shell_dll_def_view.is_invalid() {
                shell_dll_def_view = unsafe {
                    FindWindowExW(progman, HWND::default(), w!("SHELLDLL_DefView"), None)
                }
                .unwrap_or_default();
            }
        }

        let original_worker_w = get_desktop_worker_w(progman, search.def_view_host);
        let prev_explorer_pid = get_explorer_pid();

        self.progman = progman;
        self.is_raised_desktop = is_raised_desktop;
        self.shell_dll_def_view = shell_dll_def_view;
        self.worker_w = worker_w;
        self.original_worker_w = original_worker_w;
        self.prev_explorer_pid = prev_explorer_pid;

        log::info!(
            "Desktop layer initialized: raised={}, worker_w_parent={}, progman={:?}, worker_w={:?}, def_view={:?}, orig_worker_w={:?}, explorer_pid={}",
            self.is_raised_desktop,
            self.is_worker_w_parent,
            self.progman.0,
            self.worker_w.0,
            self.shell_dll_def_view.0,
            self.original_worker_w.0,
            self.prev_explorer_pid
        );

        Ok(())
    }

    pub fn is_raised_desktop(&self) -> bool {
        self.is_raised_desktop
    }

    pub fn progman(&self) -> HWND {
        self.progman
    }

    pub fn worker_w(&self) -> HWND {
        self.worker_w
    }

    pub fn shell_dll_def_view(&self) -> HWND {
        self.shell_dll_def_view
    }

    pub fn original_worker_w(&self) -> HWND {
        self.original_worker_w
    }

    /// Parents `hwnd` into the desktop layer, positions it for `arrangement` and `target`,
    /// and refreshes the desktop once (skipped on raised desktops).
    pub fn attach_wallpaper(
        &self,
        hwnd: HWND,
        arrangement: WallpaperArrangement,
        target: &DisplayMonitor,
        virtual_bounds: ScreenRect,
    ) -> Result<()> {
        self.attach_wallpaper_no_refresh(hwnd, arrangement, target, virtual_bounds)?;
        self.refresh_desktop();
        Ok(())
    }

    /// Parents `hwnd` into the desktop layer and positions it for `arrangement` and `target`
    /// without issuing `SPI_SETDESKWALLPAPER`. Call [`Self::refresh_desktop`] once after
    /// batching multiple monitor attaches.
    pub fn attach_wallpaper_no_refresh(
        &self,
        hwnd: HWND,
        arrangement: WallpaperArrangement,
        target: &DisplayMonitor,
        virtual_bounds: ScreenRect,
    ) -> Result<()> {
        if !is_window_alive(hwnd) {
            bail!("cannot attach invalid wallpaper HWND {:?}", hwnd.0);
        }

        prepare_wallpaper_window_style(hwnd);

        if self.is_raised_desktop && !self.is_worker_w_parent {
            self.attach_raised_desktop(hwnd, arrangement, target, virtual_bounds)?;
        } else {
            self.attach_classic_desktop(hwnd, arrangement, target, virtual_bounds)?;
        }

        Ok(())
    }

    fn attach_raised_desktop(
        &self,
        hwnd: HWND,
        arrangement: WallpaperArrangement,
        target: &DisplayMonitor,
        virtual_bounds: ScreenRect,
    ) -> Result<()> {
        if !is_window_alive(self.progman) {
            bail!("Progman window is no longer alive");
        }

        // CRITICAL (Win11 24H2+/25H2): WS_CHILD, WS_EX_LAYERED, and SetLayeredWindowAttributes
        // MUST be applied BEFORE SetParent(hwnd, progman).
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let child_style = (style & !(WS_POPUP.0 as isize)) | (WS_CHILD.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_STYLE, child_style);

            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style | (WS_EX_LAYERED.0 as isize));

            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)
                .context("SetLayeredWindowAttributes failed for raised desktop wallpaper")?;
        }

        set_parent_checked(hwnd, self.progman, "raised desktop")?;

        unsafe {
            if is_window_alive(self.shell_dll_def_view) {
                let _ = SetWindowPos(
                    hwnd,
                    self.shell_dll_def_view,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }

        self.ensure_worker_w_z_order();

        let rect = compute_target_rect(arrangement, target, virtual_bounds);
        unsafe {
            SetWindowPos(
                hwnd,
                HWND::default(),
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
            .context("SetWindowPos failed positioning wallpaper on raised desktop")?;

            if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        Ok(())
    }

    fn attach_classic_desktop(
        &self,
        hwnd: HWND,
        arrangement: WallpaperArrangement,
        target: &DisplayMonitor,
        virtual_bounds: ScreenRect,
    ) -> Result<()> {
        let parent = if is_window_alive(self.worker_w) {
            self.worker_w
        } else if is_window_alive(self.progman) {
            self.progman
        } else {
            bail!("neither WorkerW nor Progman is alive");
        };

        let screen_rect = match arrangement {
            WallpaperArrangement::Span => virtual_bounds,
            WallpaperArrangement::Per | WallpaperArrangement::Duplicate => target.bounds,
        };

        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let child_style = (style & !(WS_POPUP.0 as isize)) | (WS_CHILD.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_STYLE, child_style);
        }

        set_parent_checked(hwnd, parent, "classic desktop")?;

        let mut pts = [
            POINT {
                x: screen_rect.x,
                y: screen_rect.y,
            },
            POINT {
                x: screen_rect.x.saturating_add(screen_rect.width),
                y: screen_rect.y.saturating_add(screen_rect.height),
            },
        ];

        unsafe {
            let _ = MapWindowPoints(HWND::default(), parent, &mut pts);

            SetWindowPos(
                hwnd,
                HWND::default(),
                pts[0].x,
                pts[0].y,
                pts[1].x.saturating_sub(pts[0].x),
                pts[1].y.saturating_sub(pts[0].y),
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
            .context("SetWindowPos failed positioning wallpaper on classic desktop")?;

            if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        Ok(())
    }

    /// Repositions an already-attached wallpaper window for updated bounds or arrangement.
    pub fn update_wallpaper_rect(
        &self,
        hwnd: HWND,
        arrangement: WallpaperArrangement,
        target: &DisplayMonitor,
        virtual_bounds: ScreenRect,
    ) {
        if !is_window_alive(hwnd) {
            return;
        }

        let rect = if !self.is_raised_desktop || self.is_worker_w_parent {
            let parent = unsafe { GetParent(hwnd) }.unwrap_or(self.worker_w);
            if is_window_alive(parent) {
                let screen_rect = match arrangement {
                    WallpaperArrangement::Span => virtual_bounds,
                    WallpaperArrangement::Per | WallpaperArrangement::Duplicate => target.bounds,
                };
                let mut pts = [
                    POINT {
                        x: screen_rect.x,
                        y: screen_rect.y,
                    },
                    POINT {
                        x: screen_rect.x.saturating_add(screen_rect.width),
                        y: screen_rect.y.saturating_add(screen_rect.height),
                    },
                ];
                unsafe {
                    let _ = MapWindowPoints(HWND::default(), parent, &mut pts);
                }
                ScreenRect::new(
                    pts[0].x,
                    pts[0].y,
                    pts[1].x.saturating_sub(pts[0].x),
                    pts[1].y.saturating_sub(pts[0].y),
                )
            } else {
                compute_target_rect(arrangement, target, virtual_bounds)
            }
        } else {
            compute_target_rect(arrangement, target, virtual_bounds)
        };

        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    /// Moves `worker_w` to `HWND_BOTTOM` under `progman` if it is a child of `progman`
    /// and is not already the last sibling.
    pub fn ensure_worker_w_z_order(&self) {
        if !self.is_raised_desktop || self.is_worker_w_parent {
            return;
        }
        if !is_window_alive(self.worker_w) || !is_window_alive(self.progman) {
            return;
        }
        let parent = unsafe { GetParent(self.worker_w) }.unwrap_or_default();
        if parent != self.progman {
            return;
        }
        let next = unsafe { GetWindow(self.worker_w, GW_HWNDNEXT) }.unwrap_or_default();
        if !next.is_invalid() {
            unsafe {
                let _ = SetWindowPos(
                    self.worker_w,
                    HWND_BOTTOM,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    /// Requests Explorer to repaint the desktop background on classic desktops.
    /// Deliberately skipped on Win11 24H2+/25H2 raised desktops where `SPI_SETDESKWALLPAPER`
    /// tears down the raised desktop composition order.
    pub fn refresh_desktop(&self) {
        if self.is_raised_desktop {
            return;
        }
        unsafe {
            let _ = SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, None, SPIF_UPDATEINIFILE);
        }
    }

    /// Returns `true` when the desktop itself (`original_worker_w` or `progman`) has focus.
    pub fn is_desktop_foreground(&self) -> bool {
        let fg = unsafe { GetForegroundWindow() };
        !fg.is_invalid() && (fg == self.original_worker_w || fg == self.progman)
    }

    /// Returns `true` only when `Shell_TrayWnd` belongs to a different Explorer PID than last seen.
    /// Ignores transient PID 0 during restart and filters out DPI-triggered `TaskbarCreated` events.
    pub fn has_explorer_restarted(&mut self) -> bool {
        let current_pid = get_explorer_pid();
        if current_pid == 0 {
            return false;
        }
        if self.prev_explorer_pid == 0 {
            self.prev_explorer_pid = current_pid;
            return false;
        }
        if current_pid != self.prev_explorer_pid {
            log::info!(
                "Explorer restart detected: PID {} -> {}",
                self.prev_explorer_pid,
                current_pid
            );
            self.prev_explorer_pid = current_pid;
            return true;
        }
        false
    }

    /// Re-places each alive wallpaper window directly behind `SHELLDLL_DefView` (in slice order)
    /// and ensures `WorkerW` remains at the bottom of `Progman`.
    pub fn reassert_z_order(&self, hwnds: &[HWND]) {
        if is_window_alive(self.shell_dll_def_view) {
            let mut insert_after = self.shell_dll_def_view;
            for &hwnd in hwnds {
                if !is_window_alive(hwnd) {
                    continue;
                }
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        insert_after,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                insert_after = hwnd;
            }
        }
        self.ensure_worker_w_z_order();
    }

    /// Hides and unparents `hwnd`, clears `WS_CHILD` and restores `WS_POPUP` if needed,
    /// without issuing `SPI_SETDESKWALLPAPER`. Call [`Self::refresh_desktop`] once after
    /// batching multiple monitor detaches.
    pub fn detach_without_refresh(&self, hwnd: HWND) {
        if is_window_alive(hwnd) {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
                let _ = SetParent(hwnd, HWND::default());
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                if (style & (WS_CHILD.0 as isize)) != 0 {
                    let restored = (style & !(WS_CHILD.0 as isize)) | (WS_POPUP.0 as isize);
                    SetWindowLongPtrW(hwnd, GWL_STYLE, restored);
                }
            }
        }
    }

    /// Hides and unparents `hwnd`, clears `WS_CHILD` and restores `WS_POPUP` if needed,
    /// and refreshes the desktop.
    pub fn detach_and_refresh(&self, hwnd: HWND) {
        self.detach_without_refresh(hwnd);
        self.refresh_desktop();
    }
}

/// Applies borderless chrome removal and taskbar/Alt-Tab removal in a single `SWP_FRAMECHANGED`.
pub fn prepare_wallpaper_window_style(hwnd: HWND) {
    if !is_window_alive(hwnd) {
        return;
    }
    apply_borderless_style_no_refresh(hwnd);
    apply_remove_from_taskbar_no_refresh(hwnd);
    notify_frame_changed(hwnd);
}

/// Strips titlebar, borders, and sizing chrome from `hwnd`.
pub fn borderless_window_style(hwnd: HWND) {
    if !is_window_alive(hwnd) {
        return;
    }
    apply_borderless_style_no_refresh(hwnd);
    notify_frame_changed(hwnd);
}

/// Removes `hwnd` from the taskbar and Alt-Tab switcher by applying `WS_EX_TOOLWINDOW`
/// and clearing `WS_EX_APPWINDOW`.
pub fn remove_from_taskbar(hwnd: HWND) {
    if !is_window_alive(hwnd) {
        return;
    }
    apply_remove_from_taskbar_no_refresh(hwnd);
    notify_frame_changed(hwnd);
}

fn apply_borderless_style_no_refresh(hwnd: HWND) {
    let remove_style = (WS_CAPTION.0
        | WS_THICKFRAME.0
        | WS_MINIMIZEBOX.0
        | WS_MAXIMIZEBOX.0
        | WS_SYSMENU.0) as isize;
    let remove_ex = (WS_EX_DLGMODALFRAME.0
        | WS_EX_CLIENTEDGE.0
        | WS_EX_STATICEDGE.0
        | WS_EX_WINDOWEDGE.0) as isize;

    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !remove_style);

        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !remove_ex);
    }
}

fn apply_remove_from_taskbar_no_refresh(hwnd: HWND) {
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let new_ex = (ex_style | (WS_EX_TOOLWINDOW.0 as isize)) & !(WS_EX_APPWINDOW.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
    }
}

fn notify_frame_changed(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

fn set_parent_checked(child: HWND, new_parent: HWND, label: &str) -> Result<()> {
    unsafe {
        SetLastError(WIN32_ERROR(0));
        match SetParent(child, new_parent) {
            Ok(_) => Ok(()),
            Err(e) => {
                // SetParent returns NULL on failure OR when the previous parent was NULL.
                // Only treat NULL as failure when GetLastError() is non-zero.
                let last_err = GetLastError();
                if last_err != WIN32_ERROR(0) {
                    Err(anyhow::anyhow!(e).context(format!(
                        "SetParent failed for {label} (Win32 error {})",
                        last_err.0
                    )))
                } else {
                    Ok(())
                }
            }
        }
    }
}

/// Toggles visibility of the desktop icon list (`SysListView32` under `SHELLDLL_DefView`).
pub fn set_desktop_icons_visible(visible: bool) {
    let def_view = find_shell_dll_def_view();
    if !is_window_alive(def_view) {
        return;
    }
    let list_view =
        unsafe { FindWindowExW(def_view, HWND::default(), w!("SysListView32"), None) }
            .unwrap_or_default();
    if is_window_alive(list_view) {
        unsafe {
            let _ = ShowWindow(list_view, if visible { SW_SHOW } else { SW_HIDE });
        }
    }
}

/// Returns `true` if `hwnd` is non-null and currently refers to an existing window.
#[inline]
pub fn is_window_alive(hwnd: HWND) -> bool {
    !hwnd.is_invalid() && unsafe { IsWindow(hwnd).as_bool() }
}

#[derive(Default)]
struct DefViewSearch {
    def_view: HWND,
    def_view_host: HWND,
    sibling_worker_w: HWND,
}

unsafe extern "system" fn find_def_view_proc(top_handle: HWND, data: LPARAM) -> BOOL {
    let state = &mut *(data.0 as *mut DefViewSearch);
    let def_view = FindWindowExW(top_handle, HWND::default(), w!("SHELLDLL_DefView"), None)
        .unwrap_or_default();
    if !def_view.is_invalid() {
        state.def_view = def_view;
        state.def_view_host = top_handle;
        state.sibling_worker_w =
            FindWindowExW(HWND::default(), top_handle, w!("WorkerW"), None).unwrap_or_default();
        return BOOL(0);
    }
    TRUE
}

fn find_shell_dll_def_view() -> HWND {
    if let Ok(progman) = unsafe { FindWindowW(w!("Progman"), None) } {
        if !progman.is_invalid() {
            if let Ok(def_view) =
                unsafe { FindWindowExW(progman, HWND::default(), w!("SHELLDLL_DefView"), None) }
            {
                if !def_view.is_invalid() {
                    return def_view;
                }
            }
        }
    }
    let mut search = DefViewSearch::default();
    unsafe {
        let _ = EnumWindows(
            Some(find_def_view_proc),
            LPARAM(&mut search as *mut DefViewSearch as isize),
        );
    }
    search.def_view
}

fn get_desktop_worker_w(progman: HWND, def_view_host: HWND) -> HWND {
    // Classic Windows: the top-level WorkerW hosting SHELLDLL_DefView is distinct from
    // the sibling WorkerW that receives wallpaper windows.
    if is_window_alive(def_view_host) && def_view_host != progman {
        return def_view_host;
    }
    // Win11 24H2+/25H2 (or unsplit Progman): prefer Progman's child WorkerW if present.
    let child_worker_w = unsafe { FindWindowExW(progman, HWND::default(), w!("WorkerW"), None) }
        .unwrap_or_default();
    if is_window_alive(child_worker_w) {
        child_worker_w
    } else {
        progman
    }
}

fn get_explorer_pid() -> u32 {
    let tray = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.unwrap_or_default();
    if tray.is_invalid() {
        return 0;
    }
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(tray, Some(&mut pid));
    }
    pid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_parent_checked_fails_on_invalid_hwnd() {
        let err = set_parent_checked(HWND::default(), HWND::default(), "test")
            .expect_err("SetParent on invalid HWND should return Err");
        let msg = format!("{err:#}");
        assert!(msg.contains("SetParent failed for test"), "unexpected error: {msg}");
    }

    #[test]
    fn attach_wallpaper_no_refresh_rejects_invalid_hwnd() {
        let host = DesktopHost {
            is_worker_w_parent: false,
            is_raised_desktop: true,
            progman: HWND::default(),
            worker_w: HWND::default(),
            shell_dll_def_view: HWND::default(),
            original_worker_w: HWND::default(),
            prev_explorer_pid: 0,
        };
        let mon = DisplayMonitor::default();
        let vb = ScreenRect::new(0, 0, 1920, 1080);
        let res = host.attach_wallpaper_no_refresh(
            HWND::default(),
            WallpaperArrangement::Per,
            &mon,
            vb,
        );
        assert!(res.is_err());
    }

    #[test]
    fn ensure_worker_w_z_order_noop_when_not_raised_or_worker_w_parent() {
        let classic = DesktopHost {
            is_worker_w_parent: false,
            is_raised_desktop: false,
            progman: HWND::default(),
            worker_w: HWND::default(),
            shell_dll_def_view: HWND::default(),
            original_worker_w: HWND::default(),
            prev_explorer_pid: 0,
        };
        classic.ensure_worker_w_z_order();

        let worker_parent = DesktopHost {
            is_worker_w_parent: true,
            is_raised_desktop: true,
            ..classic
        };
        worker_parent.ensure_worker_w_z_order();
    }
}
