use std::mem::size_of;

use lively_models::{
    ApplicationRulesModel, DisplayMonitor, ProcessMonitorAlgorithm, ScreenRect, SettingsModel,
};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow,
    GetSystemMetrics, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, GA_ROOT, GWL_EXSTYLE,
    SM_REMOTESESSION, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};

use crate::rules::{
    evaluate_playback, should_pause_for_system, PlaybackDecision, SystemSnapshot, WindowSample,
};

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn query_window_class(hwnd: windows::Win32::Foundation::HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn query_process_exe_stem(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => OwnedHandle(h),
        Err(_) => return String::new(),
    };

    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    if ok.is_err() || len == 0 {
        return String::new();
    }

    let full_path = String::from_utf16_lossy(&buf[..len as usize]);
    let file_name = full_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(&full_path);
    match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => file_name.to_string(),
    }
}

fn is_window_cloaked(hwnd: windows::Win32::Foundation::HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    hr.is_ok() && cloaked != 0
}

fn monitor_device_id_for_hwnd(
    hwnd: windows::Win32::Foundation::HWND,
    displays: &[DisplayMonitor],
) -> String {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let hmon_val = hmon.0 as isize;
    displays
        .iter()
        .find(|d| d.h_monitor.value == hmon_val)
        .map(|d| d.device_id.clone())
        .unwrap_or_default()
}

fn build_window_sample(
    hwnd: windows::Win32::Foundation::HWND,
    displays: &[DisplayMonitor],
    rect: RECT,
) -> WindowSample {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    WindowSample {
        hwnd: hwnd.0 as isize,
        class_name: query_window_class(hwnd),
        exe_stem: query_process_exe_stem(pid),
        rect: ScreenRect::new(
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
        ),
        is_zoomed: unsafe { IsZoomed(hwnd).as_bool() },
        monitor_device_id: monitor_device_id_for_hwnd(hwnd, displays),
    }
}

fn is_desktop_or_shell_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return true;
    }
    let desktop = unsafe { GetDesktopWindow() };
    if !desktop.is_invalid() && hwnd == desktop {
        return true;
    }
    let shell = unsafe { GetShellWindow() };
    if !shell.is_invalid() && hwnd == shell {
        return true;
    }
    false
}

/// Returns the window rect if `hwnd` passes Lively's visible top-level window filter
/// and is neither the desktop window nor the shell window.
fn is_visible_top_level_window(hwnd: HWND) -> Option<RECT> {
    if hwnd.is_invalid() || is_desktop_or_shell_hwnd(hwnd) {
        return None;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        if is_window_cloaked(hwnd) {
            return None;
        }

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0)) != 0 {
            return None;
        }
        if IsIconic(hwnd).as_bool() {
            return None;
        }
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return None;
        }
        if (ex_style & WS_EX_NOACTIVATE.0) != 0 && (ex_style & WS_EX_APPWINDOW.0) == 0 {
            return None;
        }

        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err()
            || rect.right <= rect.left
            || rect.bottom <= rect.top
        {
            return None;
        }
        if GetWindowTextLengthW(hwnd) <= 0 {
            return None;
        }
        if GetAncestor(hwnd, GA_ROOT) != hwnd {
            return None;
        }
        Some(rect)
    }
}

/// Queries battery, battery saver, remote session, and lock-screen state.
pub fn query_system_snapshot(always_paused: bool) -> SystemSnapshot {
    query_system_snapshot_with_lock(always_paused, false)
}

/// Queries system state, combining an authoritative session-lock flag (e.g. from
/// `WTS_SESSION_LOCK`/`WTS_SESSION_UNLOCK`) with the `"LockApp"` foreground fallback.
pub fn query_system_snapshot_with_lock(
    always_paused: bool,
    session_locked: bool,
) -> SystemSnapshot {
    let mut on_battery = false;
    let mut battery_saver_on = false;

    let mut power = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut power) }.is_ok() {
        on_battery = power.ACLineStatus == 0;
        battery_saver_on = power.SystemStatusFlag == 1;
    }

    let is_remote_session = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;

    let is_lock_screen = session_locked || {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() {
            false
        } else {
            let mut pid: u32 = 0;
            unsafe {
                GetWindowThreadProcessId(fg, Some(&mut pid));
            }
            query_process_exe_stem(pid).eq_ignore_ascii_case("LockApp")
        }
    };

    SystemSnapshot {
        always_paused,
        is_lock_screen,
        is_remote_session,
        on_battery,
        battery_saver_on,
    }
}

/// Returns `true` when Windows reports a Direct3D exclusive fullscreen app (`QUNS_RUNNING_D3D_FULL_SCREEN`).
pub fn is_d3d_fullscreen_game_mode() -> bool {
    matches!(
        unsafe { SHQueryUserNotificationState() },
        Ok(QUNS_RUNNING_D3D_FULL_SCREEN)
    )
}

/// Samples the current foreground window and maps it to a matching [`DisplayMonitor`].
/// Returns `None` for the desktop/shell window, tool windows, cloaked overlays, or non-visible windows.
pub fn sample_foreground(displays: &[DisplayMonitor]) -> Option<WindowSample> {
    let hwnd = unsafe { GetForegroundWindow() };
    let rect = is_visible_top_level_window(hwnd)?;
    Some(build_window_sample(hwnd, displays, rect))
}

struct EnumContext<'a> {
    displays: &'a [DisplayMonitor],
    out: Vec<WindowSample>,
}

unsafe extern "system" fn enum_visible_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let Some(rect) = is_visible_top_level_window(hwnd) else {
        return BOOL(1);
    };
    let ctx = &mut *(lparam.0 as *mut EnumContext<'_>);
    ctx.out.push(build_window_sample(hwnd, ctx.displays, rect));
    BOOL(1)
}

/// Enumerates visible top-level windows using Lively's exact filter criteria.
pub fn sample_visible_windows(displays: &[DisplayMonitor]) -> Vec<WindowSample> {
    let mut ctx = EnumContext {
        displays,
        out: Vec::new(),
    };
    let lparam = LPARAM((&mut ctx as *mut EnumContext<'_>) as isize);
    unsafe {
        let _ = EnumWindows(Some(enum_visible_proc), lparam);
    }
    ctx.out
}

/// Samples live Win32 state and evaluates Lively's playback decision engine.
pub fn evaluate_live(
    settings: &SettingsModel,
    app_rules: &[ApplicationRulesModel],
    displays: &[DisplayMonitor],
    always_paused: bool,
) -> PlaybackDecision {
    evaluate_live_with_lock(settings, app_rules, displays, always_paused, false)
}

/// Samples live Win32 state with an authoritative session-lock flag (combined with the
/// `"LockApp"` foreground fallback) and evaluates Lively's playback decision engine.
pub fn evaluate_live_with_lock(
    settings: &SettingsModel,
    app_rules: &[ApplicationRulesModel],
    displays: &[DisplayMonitor],
    always_paused: bool,
    session_locked: bool,
) -> PlaybackDecision {
    let sys = query_system_snapshot_with_lock(always_paused, session_locked);
    if should_pause_for_system(settings, &sys) {
        return evaluate_playback(settings, app_rules, displays, &sys, None, &[], false);
    }

    let foreground = sample_foreground(displays);
    let visible = match settings.process_monitor_algorithm {
        ProcessMonitorAlgorithm::All | ProcessMonitorAlgorithm::Grid => {
            sample_visible_windows(displays)
        }
        ProcessMonitorAlgorithm::Foreground | ProcessMonitorAlgorithm::GameMode => Vec::new(),
    };
    let game_mode = is_d3d_fullscreen_game_mode();

    evaluate_playback(
        settings,
        app_rules,
        displays,
        &sys,
        foreground.as_ref(),
        &visible,
        game_mode,
    )
}
