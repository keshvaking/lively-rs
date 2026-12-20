use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, LoadIconW, HICON, IDI_APPLICATION, LR_DEFAULTCOLOR,
};

const ICON_ICO: &[u8] = include_bytes!("../../../assets/lively-rs.ico");

/// Loads the embedded Lively RS icon at the closest size from `assets/lively-rs.ico`
/// (supports PNG-in-ICO frames on Windows Vista+), falling back to `IDI_APPLICATION`.
pub fn load_app_icon(desired_px: i32) -> HICON {
    if let Some(png_bytes) = pick_ico_entry(ICON_ICO, desired_px) {
        let icon = unsafe {
            CreateIconFromResourceEx(
                png_bytes,
                true,
                0x0003_0000,
                desired_px,
                desired_px,
                LR_DEFAULTCOLOR,
            )
        };
        if let Ok(h) = icon {
            if !h.0.is_null() {
                return h;
            }
        }
    }
    unsafe { LoadIconW(None, IDI_APPLICATION).unwrap_or_default() }
}

fn pick_ico_entry(ico: &[u8], desired_px: i32) -> Option<&[u8]> {
    if ico.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if reserved != 0 || ico_type != 1 || count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }
    let mut best: Option<(i32, &[u8])> = None;
    for i in 0..count {
        let off = 6 + i * 16;
        let w = if ico[off] == 0 { 256 } else { ico[off] as i32 };
        let size = u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]]) as usize;
        let start = u32::from_le_bytes([ico[off + 12], ico[off + 13], ico[off + 14], ico[off + 15]]) as usize;
        let Some(end) = start.checked_add(size) else {
            continue;
        };
        if end > ico.len() {
            continue;
        }
        // Prefer exact match, otherwise smallest frame >= desired, otherwise largest frame.
        let score = if w == desired_px {
            0
        } else if w > desired_px {
            w - desired_px
        } else {
            1000 + (desired_px - w)
        };
        if best.is_none_or(|(bs, _)| score < bs) {
            best = Some((score, &ico[start..end]));
        }
    }
    best.map(|(_, data)| data)
}
