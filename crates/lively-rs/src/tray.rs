use lively_models::WallpaperScaler;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, SetForegroundWindow,
    TrackPopupMenu, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_NULL,
};

pub const WM_TRAY_CALLBACK: u32 = WM_APP + 10;

pub const ID_OPEN_UI: u32 = 1000;
pub const ID_PAUSE: u32 = 1001;
pub const ID_NEXT_RANDOM: u32 = 1002;
pub const ID_MUTE_TOGGLE: u32 = 1003;
pub const ID_RELOAD: u32 = 1004;
pub const ID_CLOSE_ALL: u32 = 1005;
pub const ID_STARTUP: u32 = 1006;
pub const ID_SCALER_NONE: u32 = 1010;
pub const ID_SCALER_FILL: u32 = 1011;
pub const ID_SCALER_UNIFORM: u32 = 1012;
pub const ID_SCALER_UNIFORM_FILL: u32 = 1013;
pub const ID_EXIT: u32 = 1099;

pub struct TrayIcon {
    nid: NOTIFYICONDATAW,
    active: bool,
}

impl TrayIcon {
    pub fn add(hwnd: HWND, tooltip: &str) -> Self {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: crate::icon::load_app_icon(32),
            ..Default::default()
        };
        set_tip(&mut nid.szTip, tooltip);
        let active = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        Self { nid, active }
    }

    pub fn set_tooltip(&mut self, tooltip: &str) {
        if !self.active {
            return;
        }
        set_tip(&mut self.nid.szTip, tooltip);
        self.nid.uFlags = NIF_TIP;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.nid);
        }
    }

    pub fn show_context_menu(
        hwnd: HWND,
        paused: bool,
        muted: bool,
        scaler: WallpaperScaler,
        startup_enabled: bool,
    ) -> u32 {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return 0;
            };
            let pause_flags = if paused { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING;
            let mute_flags = if muted { MF_CHECKED } else { MF_UNCHECKED } | MF_STRING;
            let startup_flags = if startup_enabled {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            } | MF_STRING;

            let _ = AppendMenuW(
                menu,
                MF_STRING,
                ID_OPEN_UI as usize,
                PCWSTR(to_wide("Open Control Panel").as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                pause_flags,
                ID_PAUSE as usize,
                PCWSTR(to_wide("Pause Wallpapers").as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                ID_NEXT_RANDOM as usize,
                PCWSTR(to_wide("Change Wallpaper (Random)").as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                mute_flags,
                ID_MUTE_TOGGLE as usize,
                PCWSTR(to_wide("Mute Audio").as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            for (id, label, s) in [
                (ID_SCALER_NONE, "Scale: None", WallpaperScaler::None),
                (ID_SCALER_FILL, "Scale: Fill", WallpaperScaler::Fill),
                (
                    ID_SCALER_UNIFORM,
                    "Scale: Uniform (Fit)",
                    WallpaperScaler::Uniform,
                ),
                (
                    ID_SCALER_UNIFORM_FILL,
                    "Scale: Uniform Fill (Cover)",
                    WallpaperScaler::UniformFill,
                ),
            ] {
                let f = if scaler == s {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                } | MF_STRING;
                let _ = AppendMenuW(menu, f, id as usize, PCWSTR(to_wide(label).as_ptr()));
            }

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                ID_RELOAD as usize,
                PCWSTR(to_wide("Reload").as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                ID_CLOSE_ALL as usize,
                PCWSTR(to_wide("Close Wallpapers").as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                startup_flags,
                ID_STARTUP as usize,
                PCWSTR(to_wide("Start with Windows").as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                ID_EXIT as usize,
                PCWSTR(to_wide("Exit").as_ptr()),
            );

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                hwnd,
                None,
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                hwnd,
                WM_NULL,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
            let _ = DestroyMenu(menu);
            cmd.0 as u32
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.nid);
            }
            self.active = false;
        }
        if !self.nid.hIcon.0.is_null() {
            unsafe {
                let _ = DestroyIcon(self.nid.hIcon);
            }
        }
    }
}

fn set_tip(buf: &mut [u16; 128], text: &str) {
    buf.fill(0);
    for (dst, src) in buf.iter_mut().zip(text.encode_utf16().take(127)) {
        *dst = src;
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}
