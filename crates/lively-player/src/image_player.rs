use crate::scaler::{compute_video_layout, needs_background_clear};
use crate::traits::{PlayerOptions, WallpaperPlayer};
use anyhow::{anyhow, Context, Result};
use lively_models::WallpaperScaler;
use log::{debug, info, warn};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Once};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{GENERIC_READ, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
    ExcludeClipRect, FillRect, GetDC, GetStockObject, InvalidateRect, ReleaseDC, RestoreDC,
    SaveDC, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLACK_BRUSH, DIB_RGB_COLORS, HALFTONE, HBITMAP, HBRUSH, HDC,
    HGDIOBJ, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapDecoder, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
    WICRect,
};
use windows::Win32::Media::MediaFoundation::MFVideoNormalizedRect;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowThreadProcessId,
    MsgWaitForMultipleObjectsEx, PeekMessageW, PostThreadMessageW, RegisterClassW, SetWindowPos,
    TranslateMessage, HCURSOR, HICON, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, WM_CLOSE, WM_ERASEBKGND, WM_NULL, WM_PAINT,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

fn wait_for_msg_or_timeout(timeout: Duration) {
    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    unsafe {
        let _ = MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    }
}

fn wake_worker(hwnd: HWND) {
    let tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
    if tid != 0 {
        unsafe {
            let _ = PostThreadMessageW(tid, WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
}
use windows_core::{w, PCWSTR};

static REGISTER_CLASS_ONCE: Once = Once::new();
const CLASS_NAME: PCWSTR = w!("LivelyRsImagePlayerWindow");

const STATIC_WAIT: Duration = Duration::from_millis(500);
const ANIM_MAX_WAIT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy)]
struct GifFrameMeta {
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    delay_ms: u32,
    disposal: u8,
}

fn skip_gif_sub_blocks<R: Read + Seek>(
    reader: &mut R,
    max_len: Option<u64>,
) -> Option<()> {
    let mut len_buf = [0u8; 1];
    loop {
        if reader.read_exact(&mut len_buf).is_err() {
            return None;
        }
        let len = len_buf[0] as u64;
        if len == 0 {
            return Some(());
        }
        let cur = reader.stream_position().ok()?;
        let next = cur.checked_add(len)?;
        if let Some(limit) = max_len {
            if next > limit {
                return None;
            }
        }
        if reader.seek(SeekFrom::Current(len as i64)).is_err() {
            return None;
        }
    }
}

/// Streaming GIF87a/GIF89a metadata parser that seeks past compressed image data
/// without loading multi-MB GIF files fully into RAM.
fn parse_gif_metadata_reader<R: Read + Seek>(
    reader: &mut R,
    max_len: Option<u64>,
) -> Option<(u32, u32, Vec<GifFrameMeta>)> {
    let mut header = [0u8; 13];
    reader.read_exact(&mut header).ok()?;
    if &header[0..6] != b"GIF87a" && &header[0..6] != b"GIF89a" {
        return None;
    }

    let screen_w = u16::from_le_bytes([header[6], header[7]]) as u32;
    let screen_h = u16::from_le_bytes([header[8], header[9]]) as u32;
    let packed = header[10];

    if (packed & 0x80) != 0 {
        let gct_bytes = (1u64 << ((packed & 0x07) + 1)) * 3;
        let cur = reader.stream_position().ok()?;
        let next = cur.checked_add(gct_bytes)?;
        if let Some(limit) = max_len {
            if next > limit {
                return None;
            }
        }
        reader.seek(SeekFrom::Current(gct_bytes as i64)).ok()?;
    }

    let mut frames = Vec::new();
    let mut pending_delay_ms = 100u32;
    let mut pending_disposal = 0u8;
    let mut byte = [0u8; 1];

    loop {
        if reader.read_exact(&mut byte).is_err() {
            break;
        }
        match byte[0] {
            0x21 => {
                // Extension block
                if reader.read_exact(&mut byte).is_err() {
                    break;
                }
                let label = byte[0];
                if label == 0xF9 {
                    if reader.read_exact(&mut byte).is_err() {
                        break;
                    }
                    let block_size = byte[0];
                    if block_size == 4 {
                        let mut gce = [0u8; 4];
                        if reader.read_exact(&mut gce).is_err() {
                            break;
                        }
                        let ext_packed = gce[0];
                        let delay_cs = u16::from_le_bytes([gce[1], gce[2]]) as u32;
                        pending_disposal = (ext_packed >> 2) & 0x07;
                        // Match browser convention: <=10ms delays clamp to 100ms.
                        pending_delay_ms = if delay_cs <= 1 { 100 } else { delay_cs * 10 };
                    } else if block_size > 0 {
                        if reader.seek(SeekFrom::Current(block_size as i64)).is_err() {
                            break;
                        }
                    }
                    if skip_gif_sub_blocks(reader, max_len).is_none() {
                        break;
                    }
                } else if skip_gif_sub_blocks(reader, max_len).is_none() {
                    break;
                }
            }
            0x2C => {
                // Image descriptor
                let mut desc = [0u8; 9];
                if reader.read_exact(&mut desc).is_err() {
                    break;
                }
                let left = u16::from_le_bytes([desc[0], desc[1]]) as u32;
                let top = u16::from_le_bytes([desc[2], desc[3]]) as u32;
                let width = u16::from_le_bytes([desc[4], desc[5]]) as u32;
                let height = u16::from_le_bytes([desc[6], desc[7]]) as u32;
                let img_packed = desc[8];

                if (img_packed & 0x80) != 0 {
                    let lct_bytes = (1u64 << ((img_packed & 0x07) + 1)) * 3;
                    let cur = match reader.stream_position() {
                        Ok(p) => p,
                        Err(_) => break,
                    };
                    let next = match cur.checked_add(lct_bytes) {
                        Some(n) => n,
                        None => break,
                    };
                    if let Some(limit) = max_len {
                        if next > limit {
                            break;
                        }
                    }
                    if reader.seek(SeekFrom::Current(lct_bytes as i64)).is_err() {
                        break;
                    }
                }

                // Skip LZW minimum code size byte
                if reader.read_exact(&mut byte).is_err() {
                    break;
                }
                if skip_gif_sub_blocks(reader, max_len).is_none() {
                    break;
                }

                frames.push(GifFrameMeta {
                    left,
                    top,
                    width,
                    height,
                    delay_ms: pending_delay_ms,
                    disposal: pending_disposal,
                });
                pending_delay_ms = 100;
                pending_disposal = 0;
            }
            0x3B => break, // Trailer
            _ => break,
        }
    }

    if frames.is_empty() {
        None
    } else {
        Some((screen_w, screen_h, frames))
    }
}

/// Pure-Rust parser for GIF87a/GIF89a frame descriptors & graphic control extensions.
/// Returns logical screen `(width, height)` and per-frame metadata without needing `PROPVARIANT`.
#[cfg(test)]
fn parse_gif_metadata(bytes: &[u8]) -> Option<(u32, u32, Vec<GifFrameMeta>)> {
    let mut cursor = std::io::Cursor::new(bytes);
    parse_gif_metadata_reader(&mut cursor, Some(bytes.len() as u64))
}

fn parse_gif_metadata_file(path: &Path) -> Option<(u32, u32, Vec<GifFrameMeta>)> {
    let file = File::open(path).ok()?;
    let file_len = file.metadata().ok().map(|m| m.len());
    let mut reader = BufReader::with_capacity(8192, file);
    parse_gif_metadata_reader(&mut reader, file_len)
}

/// Compute clamped integer `StretchBlt` source coordinates so `src_x + src_w <= width`
/// and `src_y + src_h <= height` even under floating-point rounding.
fn compute_src_rect(
    src_norm: MFVideoNormalizedRect,
    width: u32,
    height: u32,
) -> (i32, i32, i32, i32) {
    let w = width.max(1) as i32;
    let h = height.max(1) as i32;
    let src_x = (src_norm.left * w as f32).round().clamp(0.0, (w - 1) as f32) as i32;
    let src_y = (src_norm.top * h as f32).round().clamp(0.0, (h - 1) as f32) as i32;
    let max_sw = (w - src_x).max(1);
    let max_sh = (h - src_y).max(1);
    let src_w = ((src_norm.right - src_norm.left) * w as f32)
        .round()
        .clamp(1.0, max_sw as f32) as i32;
    let src_h = ((src_norm.bottom - src_norm.top) * h as f32)
        .round()
        .clamp(1.0, max_sh as f32) as i32;
    (src_x, src_y, src_w, src_h)
}

#[inline]
fn resolve_frame_origin(cw: u32, ch: u32, fw: u32, fh: u32, left: u32, top: u32) -> (u32, u32) {
    if fw == cw && fh == ch {
        (0, 0)
    } else {
        (left, top)
    }
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

struct DibCanvas {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl DibCanvas {
    fn new(width: u32, height: u32) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let _ = ReleaseDC(None, screen_dc);
            if mem_dc.0.is_null() {
                return Err(anyhow!("CreateCompatibleDC failed"));
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    // Negative height = top-down DIB matching WIC row order!
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .context("CreateDIBSection failed")?;
            if bitmap.0.is_null() || bits.is_null() {
                let _ = DeleteDC(mem_dc);
                return Err(anyhow!("CreateDIBSection returned null buffer"));
            }

            let old_obj = SelectObject(mem_dc, bitmap);
            Ok(Self {
                mem_dc,
                bitmap,
                old_obj,
                bits: bits as *mut u8,
                width: w,
                height: h,
            })
        }
    }

    fn as_bytes_mut(&mut self) -> &mut [u8] {
        let len = (self.width as usize) * (self.height as usize) * 4;
        unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
    }

    fn as_bytes(&self) -> &[u8] {
        let len = (self.width as usize) * (self.height as usize) * 4;
        unsafe { std::slice::from_raw_parts(self.bits, len) }
    }

    fn paint_to(&self, hdc: HDC, target_w: u32, target_h: u32, scaler: WallpaperScaler) {
        let layout = compute_video_layout(self.width, self.height, target_w, target_h, scaler);
        unsafe {
            if needs_background_clear(&layout, target_w, target_h) {
                // Exclude the image destination rect before filling black bars so we never
                // flash black over the displayed frame during resize or animated updates.
                let saved = SaveDC(hdc);
                let _ = ExcludeClipRect(
                    hdc,
                    layout.dst.left,
                    layout.dst.top,
                    layout.dst.right,
                    layout.dst.bottom,
                );
                let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                let full = RECT {
                    left: 0,
                    top: 0,
                    right: target_w.max(1) as i32,
                    bottom: target_h.max(1) as i32,
                };
                FillRect(hdc, &full, brush);
                if saved != 0 {
                    let _ = RestoreDC(hdc, saved);
                }
            }

            let (src_x, src_y, src_w, src_h) =
                compute_src_rect(layout.src_norm, self.width, self.height);
            let dst_w = (layout.dst.right - layout.dst.left).max(1);
            let dst_h = (layout.dst.bottom - layout.dst.top).max(1);

            let _ = SetStretchBltMode(hdc, HALFTONE);
            let _ = SetBrushOrgEx(hdc, 0, 0, None);
            let _ = StretchBlt(
                hdc,
                layout.dst.left,
                layout.dst.top,
                dst_w,
                dst_h,
                self.mem_dc,
                src_x,
                src_y,
                src_w,
                src_h,
                SRCCOPY,
            );
        }
    }
}

impl Drop for DibCanvas {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.0.is_null() {
                if !self.old_obj.0.is_null() {
                    let _ = SelectObject(self.mem_dc, self.old_obj);
                }
                if !self.bitmap.0.is_null() {
                    let _ = DeleteObject(self.bitmap);
                }
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

fn decode_wic_frame_bgra(
    factory: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
    frame_index: u32,
    out_buf: &mut Vec<u8>,
) -> Result<(u32, u32)> {
    unsafe {
        let frame = decoder.GetFrame(frame_index)?;
        let mut fw = 0u32;
        let mut fh = 0u32;
        frame.GetSize(&mut fw, &mut fh)?;
        if fw == 0 || fh == 0 {
            return Err(anyhow!("WIC frame {frame_index} has zero dimensions"));
        }

        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeMedianCut,
        )?;

        let stride = fw * 4;
        let needed = (stride as usize) * (fh as usize);
        if out_buf.len() < needed {
            out_buf.resize(needed, 0);
        }

        let rc = WICRect {
            X: 0,
            Y: 0,
            Width: fw as i32,
            Height: fh as i32,
        };
        converter.CopyPixels(&rc, stride, &mut out_buf[..needed])?;
        Ok((fw, fh))
    }
}

fn blend_frame_onto_canvas(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    frame: &[u8],
    frame_w: u32,
    frame_h: u32,
    left: u32,
    top: u32,
) {
    let cw = canvas_w as usize;
    let ch = canvas_h as usize;
    let fw = frame_w as usize;
    let fh = frame_h as usize;
    let ox = left as usize;
    let oy = top as usize;

    for y in 0..fh {
        let dy = oy + y;
        if dy >= ch {
            break;
        }
        for x in 0..fw {
            let dx = ox + x;
            if dx >= cw {
                break;
            }
            let si = (y * fw + x) * 4;
            let di = (dy * cw + dx) * 4;
            let a = frame[si + 3] as u32;
            if a == 255 {
                canvas[di..di + 4].copy_from_slice(&frame[si..si + 4]);
            } else if a > 0 {
                let inv = 255 - a;
                canvas[di] = ((frame[si] as u32 * a + canvas[di] as u32 * inv) / 255) as u8;
                canvas[di + 1] =
                    ((frame[si + 1] as u32 * a + canvas[di + 1] as u32 * inv) / 255) as u8;
                canvas[di + 2] =
                    ((frame[si + 2] as u32 * a + canvas[di + 2] as u32 * inv) / 255) as u8;
                canvas[di + 3] = 255;
            }
        }
    }
}

fn clear_canvas_rect(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
) {
    let cw = canvas_w as usize;
    let ch = canvas_h as usize;
    let x0 = (left as usize).min(cw);
    let y0 = (top as usize).min(ch);
    let x1 = (x0 + width as usize).min(cw);
    let y1 = (y0 + height as usize).min(ch);
    for y in y0..y1 {
        let start = (y * cw + x0) * 4;
        let end = (y * cw + x1) * 4;
        canvas[start..end].fill(0);
    }
}

struct ImageWindowState {
    canvas: DibCanvas,
    target_w: u32,
    target_h: u32,
    scaler: WallpaperScaler,
}

enum ImgCommand {
    Pause,
    Resume,
    SetScaler(WallpaperScaler),
    Resize { width: u32, height: u32 },
    Stop,
}

unsafe extern "system" fn img_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            ) as *const ImageWindowState;
            if !ptr.is_null() {
                let state = &*ptr;
                state
                    .canvas
                    .paint_to(hdc, state.target_w, state.target_h, state.scaler);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn ensure_window_class() -> Result<()> {
    let mut err: Option<anyhow::Error> = None;
    REGISTER_CLASS_ONCE.call_once(|| unsafe {
        let hinst = match GetModuleHandleW(None) {
            Ok(h) => h.into(),
            Err(e) => {
                err = Some(anyhow!("GetModuleHandleW failed: {e}"));
                return;
            }
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(img_wnd_proc),
            hInstance: hinst,
            hIcon: HICON::default(),
            hCursor: HCURSOR::default(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            let last = windows::Win32::Foundation::GetLastError();
            if last.0 != 1410 {
                err = Some(anyhow!("RegisterClassW failed: {last:?}"));
            }
        }
    });
    if let Some(e) = err {
        Err(e)
    } else {
        Ok(())
    }
}

fn create_image_window(width: u32, height: u32) -> Result<HWND> {
    ensure_window_class()?;
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS_NAME,
            w!("lively-rs-image-player"),
            WS_POPUP,
            -9999,
            0,
            width.max(1) as i32,
            height.max(1) as i32,
            None,
            None,
            windows::Win32::Foundation::HINSTANCE::from(hinst),
            None,
        )
        .context("CreateWindowExW failed for ImagePlayer")
    }
}

fn pump_messages() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

struct ComGuard(bool);
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct AnimState {
    factory: IWICImagingFactory,
    decoder: IWICBitmapDecoder,
    metas: Vec<GifFrameMeta>,
    idx: usize,
    next_at: Instant,
    frame_buf: Vec<u8>,
    prev_canvas: Vec<u8>,
}

fn advance_next_frame_time(next_at: Instant, now: Instant, delay_ms: u32) -> Instant {
    let delay = Duration::from_millis(delay_ms as u64);
    let candidate = next_at + delay;
    // Preserve exact frame cadence when slightly late; reset if we stalled past one frame.
    if candidate <= now {
        now + delay
    } else {
        candidate
    }
}

fn run_image_thread(
    opts: PlayerOptions,
    paused_flag: Arc<AtomicBool>,
    frames_rendered: Arc<AtomicU64>,
    rx: Receiver<ImgCommand>,
    ready_tx: mpsc::SyncSender<Result<isize>>,
) {
    let com_guard = unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_ok() {
            ComGuard(true)
        } else if hr.0 == 0x8001_0106u32 as i32 {
            ComGuard(false)
        } else {
            let _ = ready_tx.send(Err(anyhow!("CoInitializeEx failed: {:?}", hr)));
            return;
        }
    };

    let is_gif_ext = opts
        .file_path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("gif"));
    let mut gif_meta = if is_gif_ext {
        parse_gif_metadata_file(&opts.file_path)
    } else {
        None
    };

    let init = (|| -> Result<(
        HWND,
        DibCanvas,
        Option<(IWICImagingFactory, IWICBitmapDecoder, Vec<GifFrameMeta>, Vec<u8>)>,
    )> {
        if !opts.file_path.is_file() {
            return Err(anyhow!(
                "image file does not exist: {}",
                opts.file_path.display()
            ));
        }

        let factory: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
                .context("CoCreateInstance(WICImagingFactory) failed")?;

        let wide_path = to_wide_null(opts.file_path.as_os_str());
        let decoder = unsafe {
            factory.CreateDecoderFromFilename(
                PCWSTR(wide_path.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
        }
        .with_context(|| format!("WIC failed to decode {}", opts.file_path.display()))?;

        let frame_count = unsafe { decoder.GetFrameCount()? };
        if frame_count == 0 {
            return Err(anyhow!("image contains zero frames"));
        }

        let is_animated = frame_count > 1
            && gif_meta
                .as_ref()
                .is_some_and(|(_, _, metas)| metas.len() > 1);

        let mut frame_buf = Vec::new();
        let (canvas, anim) = if is_animated {
            let (sw, sh, mut metas) = gif_meta.take().unwrap();
            let count = frame_count.min(metas.len() as u32) as usize;
            metas.truncate(count);
            let (fw, fh) = decode_wic_frame_bgra(&factory, &decoder, 0, &mut frame_buf)?;
            let cw = sw.max(fw).max(1);
            let ch = sh.max(fh).max(1);
            let mut canvas = DibCanvas::new(cw, ch)?;
            canvas.as_bytes_mut().fill(0);
            let m0 = metas[0];
            // Initialize disposal == 3 snapshot from the blank canvas before frame 0 is drawn.
            let initial_prev = if m0.disposal == 3 {
                canvas.as_bytes().to_vec()
            } else {
                Vec::new()
            };
            let (ox, oy) = resolve_frame_origin(cw, ch, fw, fh, m0.left, m0.top);
            blend_frame_onto_canvas(
                canvas.as_bytes_mut(),
                cw,
                ch,
                &frame_buf,
                fw,
                fh,
                ox,
                oy,
            );
            (canvas, Some((factory, decoder, metas, initial_prev)))
        } else {
            let (fw, fh) = decode_wic_frame_bgra(&factory, &decoder, 0, &mut frame_buf)?;
            let mut canvas = DibCanvas::new(fw, fh)?;
            let byte_len = (fw as usize) * (fh as usize) * 4;
            canvas.as_bytes_mut().copy_from_slice(&frame_buf[..byte_len]);
            // Drop factory & decoder immediately for static images so RAM stays minimal.
            (canvas, None)
        };

        let hwnd = create_image_window(opts.width.max(1), opts.height.max(1))?;
        Ok((hwnd, canvas, anim))
    })();

    let (hwnd, canvas, anim_opt) = match init {
        Ok(tuple) => tuple,
        Err(e) => {
            warn!("ImagePlayer init failed: {e:#}");
            let _ = ready_tx.send(Err(e));
            return;
        }
    };

    let mut state = Box::new(ImageWindowState {
        canvas,
        target_w: opts.width.max(1),
        target_h: opts.height.max(1),
        scaler: opts.scaler,
    });

    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            state.as_mut() as *mut ImageWindowState as isize,
        );
    }

    let paint_now = |hwnd: HWND, state: &ImageWindowState| unsafe {
        let hdc = GetDC(hwnd);
        if !hdc.0.is_null() {
            state
                .canvas
                .paint_to(hdc, state.target_w, state.target_h, state.scaler);
            let _ = ReleaseDC(hwnd, hdc);
        }
    };

    paint_now(hwnd, &state);
    frames_rendered.fetch_add(1, Ordering::Relaxed);
    info!(
        "ImagePlayer initialized for {} (animated={})",
        opts.file_path.display(),
        anim_opt.is_some()
    );
    let _ = ready_tx.send(Ok(hwnd.0 as isize));

    let mut paused = false;
    let mut anim_state = anim_opt.map(|(factory, decoder, metas, prev_canvas)| {
        let delay = Duration::from_millis(metas[0].delay_ms as u64);
        AnimState {
            factory,
            decoder,
            metas,
            idx: 0,
            next_at: Instant::now() + delay,
            frame_buf: Vec::new(),
            prev_canvas,
        }
    });

    let handle_cmd = |cmd: ImgCommand,
                      state: &mut ImageWindowState,
                      paused: &mut bool,
                      anim_state: &mut Option<AnimState>,
                      need_repaint: &mut bool|
     -> bool {
        match cmd {
            ImgCommand::Pause => {
                *paused = true;
                paused_flag.store(true, Ordering::Relaxed);
            }
            ImgCommand::Resume => {
                *paused = false;
                paused_flag.store(false, Ordering::Relaxed);
                if let Some(anim) = anim_state.as_mut() {
                    anim.next_at =
                        Instant::now() + Duration::from_millis(anim.metas[anim.idx].delay_ms as u64);
                }
            }
            ImgCommand::SetScaler(new_scaler) => {
                if state.scaler != new_scaler {
                    state.scaler = new_scaler;
                    *need_repaint = true;
                }
            }
            ImgCommand::Resize { width, height } => {
                let nw = width.max(1);
                let nh = height.max(1);
                if nw != state.target_w || nh != state.target_h {
                    state.target_w = nw;
                    state.target_h = nh;
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            0,
                            0,
                            nw as i32,
                            nh as i32,
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        // Invalidate only (do NOT also call paint_now) to avoid double-painting.
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    *need_repaint = false;
                }
            }
            ImgCommand::Stop => return false,
        }
        true
    };

    'outer: loop {
        pump_messages();

        let mut need_repaint = false;
        let mut resized = false;
        loop {
            match rx.try_recv() {
                Ok(cmd) => {
                    let is_resize = matches!(cmd, ImgCommand::Resize { .. });
                    if !handle_cmd(cmd, &mut state, &mut paused, &mut anim_state, &mut need_repaint)
                    {
                        break 'outer;
                    }
                    if is_resize {
                        resized = true;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'outer,
            }
        }

        if need_repaint {
            paint_now(hwnd, &state);
        }

        // If a resize invalidated the window, loop immediately so WM_PAINT runs without delay.
        if resized {
            continue 'outer;
        }

        if !paused {
            if let Some(anim) = anim_state.as_mut() {
                let now = Instant::now();
                if now >= anim.next_at {
                    let prev_meta = anim.metas[anim.idx];
                    let cw = state.canvas.width;
                    let ch = state.canvas.height;

                    match prev_meta.disposal {
                        2 => clear_canvas_rect(
                            state.canvas.as_bytes_mut(),
                            cw,
                            ch,
                            prev_meta.left,
                            prev_meta.top,
                            prev_meta.width,
                            prev_meta.height,
                        ),
                        3 if anim.prev_canvas.len() == state.canvas.as_bytes().len() => {
                            state.canvas.as_bytes_mut().copy_from_slice(&anim.prev_canvas);
                        }
                        _ => {}
                    }

                    anim.idx = (anim.idx + 1) % anim.metas.len();
                    let cur = anim.metas[anim.idx];
                    if anim.idx == 0 {
                        state.canvas.as_bytes_mut().fill(0);
                    }
                    if cur.disposal == 3 {
                        anim.prev_canvas.clear();
                        anim.prev_canvas.extend_from_slice(state.canvas.as_bytes());
                    }

                    match decode_wic_frame_bgra(
                        &anim.factory,
                        &anim.decoder,
                        anim.idx as u32,
                        &mut anim.frame_buf,
                    ) {
                        Ok((fw, fh)) => {
                            let (ox, oy) =
                                resolve_frame_origin(cw, ch, fw, fh, cur.left, cur.top);
                            blend_frame_onto_canvas(
                                state.canvas.as_bytes_mut(),
                                cw,
                                ch,
                                &anim.frame_buf,
                                fw,
                                fh,
                                ox,
                                oy,
                            );
                            paint_now(hwnd, &state);
                            frames_rendered.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => debug!("GIF frame {} decode error: {e}", anim.idx),
                    }
                    anim.next_at = advance_next_frame_time(anim.next_at, now, cur.delay_ms);
                }

                let wait = anim
                    .next_at
                    .saturating_duration_since(Instant::now())
                    .min(ANIM_MAX_WAIT);
                if !wait.is_zero() {
                    wait_for_msg_or_timeout(wait);
                }
                continue 'outer;
            }
        }

        // Static image or paused GIF: wait efficiently while keeping the HWND message pump live.
        wait_for_msg_or_timeout(STATIC_WAIT);
    }

    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            0,
        );
        let _ = DestroyWindow(hwnd);
    }
    drop(anim_state);
    drop(state);
    drop(com_guard);
    debug!("ImagePlayer thread exiting cleanly");
}

/// Lightweight WIC + GDI static image and animated GIF wallpaper player.
pub struct ImagePlayer {
    hwnd: HWND,
    paused: Arc<AtomicBool>,
    frames_rendered: Arc<AtomicU64>,
    tx: Sender<ImgCommand>,
    thread: Option<JoinHandle<()>>,
    closed: bool,
}

unsafe impl Send for ImagePlayer {}

impl ImagePlayer {
    pub fn spawn(opts: PlayerOptions) -> Result<Self> {
        let paused = Arc::new(AtomicBool::new(false));
        let frames_rendered = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);

        let p = Arc::clone(&paused);
        let f = Arc::clone(&frames_rendered);
        let thread = thread::Builder::new()
            .name("lively-image-player".to_owned())
            .spawn(move || run_image_thread(opts, p, f, rx, ready_tx))
            .context("failed to spawn lively-image-player thread")?;

        match ready_rx.recv() {
            Ok(Ok(raw_hwnd)) => Ok(Self {
                hwnd: HWND(raw_hwnd as *mut core::ffi::c_void),
                paused,
                frames_rendered,
                tx,
                thread: Some(thread),
                closed: false,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow!("ImagePlayer thread exited before reporting readiness"))
            }
        }
    }
}

impl WallpaperPlayer for ImagePlayer {
    fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn backend_name(&self) -> &'static str {
        "wic-gdi"
    }

    fn pause(&mut self) -> Result<()> {
        let r = self
            .tx
            .send(ImgCommand::Pause)
            .map_err(|_| anyhow!("ImagePlayer thread is not running"));
        wake_worker(self.hwnd);
        r
    }

    fn resume(&mut self) -> Result<()> {
        let r = self
            .tx
            .send(ImgCommand::Resume)
            .map_err(|_| anyhow!("ImagePlayer thread is not running"));
        wake_worker(self.hwnd);
        r
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn set_volume(&mut self, _volume: i32) -> Result<()> {
        Ok(())
    }

    fn volume(&self) -> i32 {
        0
    }

    fn set_muted(&mut self, _muted: bool) -> Result<()> {
        Ok(())
    }

    fn is_muted(&self) -> bool {
        true
    }

    fn set_scaler(&mut self, scaler: WallpaperScaler) {
        let _ = self.tx.send(ImgCommand::SetScaler(scaler));
        wake_worker(self.hwnd);
    }

    fn seek_percent(&mut self, _percent: f64, _relative: bool) -> Result<()> {
        Ok(())
    }

    fn resize(&mut self, width: u32, height: u32) {
        let _ = self.tx.send(ImgCommand::Resize { width, height });
        wake_worker(self.hwnd);
    }

    fn position_duration(&self) -> (f64, f64) {
        (0.0, 0.0)
    }

    fn frames_rendered(&self) -> u64 {
        self.frames_rendered.load(Ordering::Relaxed)
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let _ = self.tx.send(ImgCommand::Stop);
        wake_worker(self.hwnd);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ImagePlayer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_minimal_gif_metadata() {
        // GIF89a 4x4, no GCT, GCE (delay=5cs -> 50ms, disposal=2), ImageDesc (1,2,3,4), empty LZW, trailer
        let data: &[u8] = &[
            b'G', b'I', b'F', b'8', b'9', b'a',
            4, 0, 4, 0, 0x00, 0, 0,
            0x21, 0xF9, 0x04, 0x08, 5, 0, 0, 0x00,
            0x2C, 1, 0, 2, 0, 3, 0, 4, 0, 0x00,
            0x02, 0x00,
            0x3B,
        ];
        let (w, h, frames) = parse_gif_metadata(data).expect("should parse gif");
        assert_eq!((w, h), (4, 4));
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].left, 1);
        assert_eq!(frames[0].top, 2);
        assert_eq!(frames[0].width, 3);
        assert_eq!(frames[0].height, 4);
        assert_eq!(frames[0].delay_ms, 50);
        assert_eq!(frames[0].disposal, 2);
    }

    #[test]
    fn parse_invalid_gif_returns_none() {
        assert!(parse_gif_metadata(b"not a gif").is_none());
        assert!(parse_gif_metadata(b"").is_none());
    }

    #[test]
    fn src_rect_never_exceeds_dimensions() {
        let r = MFVideoNormalizedRect {
            left: 0.3333,
            top: 0.3333,
            right: 1.0,
            bottom: 1.0,
        };
        let (sx, sy, sw, sh) = compute_src_rect(r, 101, 77);
        assert!(sx >= 0 && sy >= 0);
        assert!(sw >= 1 && sh >= 1);
        assert!(sx + sw <= 101);
        assert!(sy + sh <= 77);

        let full_oob = MFVideoNormalizedRect {
            left: 0.9999,
            top: 0.9999,
            right: 1.5,
            bottom: 1.5,
        };
        let (sx, sy, sw, sh) = compute_src_rect(full_oob, 10, 10);
        assert!(sx < 10 && sy < 10);
        assert!(sx + sw <= 10 && sy + sh <= 10);
    }

    #[test]
    fn full_canvas_subframe_resets_origin() {
        assert_eq!(resolve_frame_origin(100, 80, 100, 80, 10, 5), (0, 0));
        assert_eq!(resolve_frame_origin(100, 80, 50, 40, 10, 5), (10, 5));
    }

    #[test]
    fn advance_frame_time_preserves_cadence_and_catches_up() {
        let t0 = Instant::now();
        let t_late = t0 + Duration::from_millis(5);
        assert_eq!(
            advance_next_frame_time(t0, t_late, 50),
            t0 + Duration::from_millis(50)
        );
        let t_stalled = t0 + Duration::from_millis(200);
        assert_eq!(
            advance_next_frame_time(t0, t_stalled, 50),
            t_stalled + Duration::from_millis(50)
        );
    }
}
