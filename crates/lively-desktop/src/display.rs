use lively_models::{DisplayMonitor, HMonitorRef, ScreenRect, WallpaperArrangement};
use sha2::{Digest, Sha256};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, DISPLAY_DEVICEW, HDC, HMONITOR,
    MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, EDD_GET_DEVICE_INTERFACE_NAME, MONITORINFOF_PRIMARY, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_REMOTESESSION, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// Enables Per-Monitor V2 DPI awareness for the current process.
/// Safely ignored if awareness was already set (e.g., via manifest or earlier call).
pub fn enable_per_monitor_dpi_awareness() {
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Returns the bounding rectangle of the entire virtual desktop in physical pixels.
/// Origins (`x`, `y`) may be negative when secondary monitors sit left of or above the primary.
pub fn get_virtual_screen_bounds() -> ScreenRect {
    unsafe {
        ScreenRect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// Enumerates all active display monitors with physical pixel bounds, 1-based indices,
/// and stable device interface IDs (falling back to a SHA-256 ID if unavailable).
pub fn enumerate_displays() -> Vec<DisplayMonitor> {
    let mut monitors: Vec<DisplayMonitor> = Vec::new();
    let ptr = &mut monitors as *mut Vec<DisplayMonitor> as isize;
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(monitor_enum_proc), LPARAM(ptr)) };
    monitors
}

/// Computes the target window rectangle relative to the virtual desktop origin.
///
/// - `Span`: covers the entire virtual screen starting at `(0, 0)`.
/// - `Per` / `Duplicate`: covers `target.bounds` shifted into virtual-screen coordinates.
pub fn compute_target_rect(
    arrangement: WallpaperArrangement,
    target: &DisplayMonitor,
    virtual_bounds: ScreenRect,
) -> ScreenRect {
    match arrangement {
        WallpaperArrangement::Span => {
            ScreenRect::new(0, 0, virtual_bounds.width, virtual_bounds.height)
        }
        WallpaperArrangement::Per | WallpaperArrangement::Duplicate => ScreenRect::new(
            target.bounds.x.saturating_sub(virtual_bounds.x),
            target.bounds.y.saturating_sub(virtual_bounds.y),
            target.bounds.width,
            target.bounds.height,
        ),
    }
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let monitors = &mut *(data.0 as *mut Vec<DisplayMonitor>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;

    if !GetMonitorInfoW(hmonitor, (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>())
        .as_bool()
    {
        return TRUE;
    }

    let bounds = rect_to_screen_rect(info.monitorInfo.rcMonitor);
    let working_area = rect_to_screen_rect(info.monitorInfo.rcWork);
    let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
    let device_name = utf16_slice_to_string(&info.szDevice);
    let (mut device_id, mut display_name) = query_display_device(&info.szDevice);

    if device_id.is_empty() {
        let is_remote = GetSystemMetrics(SM_REMOTESESSION) != 0;
        device_id = fallback_device_id(&device_name, bounds, is_remote);
    }
    if display_name.is_empty() {
        display_name = device_name.clone();
    }

    let index = (monitors.len() as i32).saturating_add(1);
    monitors.push(DisplayMonitor {
        is_stale: false,
        bounds,
        device_id,
        device_name,
        display_name,
        h_monitor: HMonitorRef {
            value: hmonitor.0 as isize,
        },
        index,
        is_primary,
        working_area,
    });

    TRUE
}

fn query_display_device(device_name_utf16: &[u16]) -> (String, String) {
    let mut dd = DISPLAY_DEVICEW {
        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };

    let ok = unsafe {
        EnumDisplayDevicesW(
            PCWSTR(device_name_utf16.as_ptr()),
            0,
            &mut dd,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
        .as_bool()
    };
    if ok {
        let id = utf16_slice_to_string(&dd.DeviceID);
        let name = utf16_slice_to_string(&dd.DeviceString);
        if !id.is_empty() {
            return (id, name);
        }
    }

    // Retry without EDD_GET_DEVICE_INTERFACE_NAME to still capture a friendly DeviceString/DeviceID.
    dd = DISPLAY_DEVICEW {
        cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    let ok_fallback =
        unsafe { EnumDisplayDevicesW(PCWSTR(device_name_utf16.as_ptr()), 0, &mut dd, 0).as_bool() };
    if ok_fallback {
        (
            utf16_slice_to_string(&dd.DeviceID),
            utf16_slice_to_string(&dd.DeviceString),
        )
    } else {
        (String::new(), String::new())
    }
}

fn fallback_device_id(device_name: &str, bounds: ScreenRect, is_remote: bool) -> String {
    let prefix = if is_remote {
        r"\\?\DISPLAY#REMOTEDISPLAY#"
    } else {
        r"\\?\DISPLAY#LOCALDISPLAY#"
    };
    let mut hasher = Sha256::new();
    hasher.update(device_name.as_bytes());
    hasher.update(b":");
    hasher.update(bounds.x.to_le_bytes());
    hasher.update(bounds.y.to_le_bytes());
    hasher.update(bounds.width.to_le_bytes());
    hasher.update(bounds.height.to_le_bytes());
    let digest = hasher.finalize();

    let mut id = String::with_capacity(prefix.len() + digest.len() * 2);
    id.push_str(prefix);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut id, "{byte:02X}");
    }
    id
}

#[inline]
fn rect_to_screen_rect(r: RECT) -> ScreenRect {
    ScreenRect::new(
        r.left,
        r.top,
        r.right.saturating_sub(r.left),
        r.bottom.saturating_sub(r.top),
    )
}

#[inline]
fn utf16_slice_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(bounds: ScreenRect) -> DisplayMonitor {
        DisplayMonitor {
            bounds,
            working_area: bounds,
            ..Default::default()
        }
    }

    #[test]
    fn compute_target_rect_per_single_display() {
        let vb = ScreenRect::new(0, 0, 1920, 1080);
        let mon = monitor(ScreenRect::new(0, 0, 1920, 1080));
        assert_eq!(
            compute_target_rect(WallpaperArrangement::Per, &mon, vb),
            ScreenRect::new(0, 0, 1920, 1080)
        );
    }

    #[test]
    fn compute_target_rect_per_with_negative_virtual_origin() {
        // Secondary 1440p monitor sits to the left of primary 1080p monitor.
        let vb = ScreenRect::new(-2560, -360, 4480, 1440);
        let left = monitor(ScreenRect::new(-2560, -360, 2560, 1440));
        let primary = monitor(ScreenRect::new(0, 0, 1920, 1080));

        assert_eq!(
            compute_target_rect(WallpaperArrangement::Per, &left, vb),
            ScreenRect::new(0, 0, 2560, 1440)
        );
        assert_eq!(
            compute_target_rect(WallpaperArrangement::Per, &primary, vb),
            ScreenRect::new(2560, 360, 1920, 1080)
        );
    }

    #[test]
    fn compute_target_rect_duplicate_matches_target_shifted() {
        let vb = ScreenRect::new(-1920, 0, 3840, 1080);
        let left = monitor(ScreenRect::new(-1920, 0, 1920, 1080));
        let right = monitor(ScreenRect::new(0, 0, 1920, 1080));

        assert_eq!(
            compute_target_rect(WallpaperArrangement::Duplicate, &left, vb),
            ScreenRect::new(0, 0, 1920, 1080)
        );
        assert_eq!(
            compute_target_rect(WallpaperArrangement::Duplicate, &right, vb),
            ScreenRect::new(1920, 0, 1920, 1080)
        );
    }

    #[test]
    fn compute_target_rect_span_covers_virtual_bounds_from_origin() {
        let vb = ScreenRect::new(-2560, -200, 4480, 1440);
        let mon = monitor(ScreenRect::new(0, 0, 1920, 1080));

        assert_eq!(
            compute_target_rect(WallpaperArrangement::Span, &mon, vb),
            ScreenRect::new(0, 0, 4480, 1440)
        );
    }

    #[test]
    fn rect_to_screen_rect_saturates_extreme_bounds() {
        let r = RECT {
            left: i32::MIN,
            top: -100,
            right: i32::MAX,
            bottom: i32::MAX,
        };
        let sr = rect_to_screen_rect(r);
        assert_eq!(sr.x, i32::MIN);
        assert_eq!(sr.y, -100);
        assert_eq!(sr.width, i32::MAX);
        assert_eq!(sr.height, i32::MAX);
    }

    #[test]
    fn fallback_device_id_prefixes_and_determinism() {
        let b = ScreenRect::new(0, 0, 1920, 1080);
        let local1 = fallback_device_id(r"\\.\DISPLAY1", b, false);
        let local2 = fallback_device_id(r"\\.\DISPLAY1", b, false);
        let remote = fallback_device_id(r"\\.\DISPLAY1", b, true);
        let other = fallback_device_id(r"\\.\DISPLAY2", b, false);

        assert!(local1.starts_with(r"\\?\DISPLAY#LOCALDISPLAY#"));
        assert!(remote.starts_with(r"\\?\DISPLAY#REMOTEDISPLAY#"));
        assert_eq!(local1, local2);
        assert_ne!(local1, other);
        assert_eq!(local1.len(), r"\\?\DISPLAY#LOCALDISPLAY#".len() + 64);
    }
}
