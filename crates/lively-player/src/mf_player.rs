use crate::scaler::{compute_video_layout, needs_background_clear};
use crate::traits::{PlayerOptions, WallpaperPlayer};
use anyhow::{anyhow, Context, Result};
use lively_models::{GraphicsAdapterPref, WallpaperScaler};
use log::{debug, info, warn};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Once};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, S_OK, WPARAM};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
    D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11RenderTargetView, ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIFactory2,
    IDXGISwapChain1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFDXGIDeviceManager, IMFMediaEngine,
    IMFMediaEngineClassFactory, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
    MFCreateAttributes, MFCreateDXGIDeviceManager, MFShutdown, MFStartup, MFARGB,
    MFSTARTUP_FULL, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER,
    MF_MEDIA_ENGINE_EVENT_CANPLAY, MF_MEDIA_ENGINE_EVENT_CANPLAYTHROUGH,
    MF_MEDIA_ENGINE_EVENT_ENDED, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY, MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA,
    MF_MEDIA_ENGINE_EVENT_PAUSE, MF_MEDIA_ENGINE_EVENT_PLAYING,
    MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowThreadProcessId,
    MsgWaitForMultipleObjectsEx, PeekMessageW, PostThreadMessageW, RegisterClassW, SetWindowPos,
    TranslateMessage, HCURSOR, HICON, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, WM_CLOSE, WM_ERASEBKGND, WM_NULL, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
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
use windows_core::{implement, w, BSTR, HRESULT, Interface, PCWSTR};

const READY_LOADING: u8 = 0;
const READY_LOADED: u8 = 1;
const READY_ERROR: u8 = 2;

const DXGI_ERROR_DEVICE_REMOVED: i32 = 0x887A_0005u32 as i32;
const DXGI_ERROR_DEVICE_HUNG: i32 = 0x887A_0006u32 as i32;
const DXGI_ERROR_DEVICE_RESET: i32 = 0x887A_0007u32 as i32;

const PAUSED_WAIT: Duration = Duration::from_millis(100);
const ERROR_WAIT: Duration = Duration::from_millis(200);
const IDLE_FRAME_WAIT: Duration = Duration::from_millis(4);
const POS_POLL_INTERVAL: Duration = Duration::from_millis(120);

static REGISTER_CLASS_ONCE: Once = Once::new();
const CLASS_NAME: PCWSTR = w!("LivelyRsMfPlayerWindow");

#[inline]
fn is_device_lost_hr(hr: HRESULT) -> bool {
    matches!(
        hr.0,
        DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_HUNG | DXGI_ERROR_DEVICE_RESET
    )
}

/// Compute a validated, clamped seek target in seconds.
/// Returns `None` for non-finite inputs or invalid durations.
fn compute_seek_target(cur: f64, dur: f64, percent: f64, relative: bool) -> Option<f64> {
    if !percent.is_finite() || !dur.is_finite() || dur <= 0.0 {
        return None;
    }
    let target = if relative {
        if !cur.is_finite() {
            return None;
        }
        cur + dur * (percent.clamp(-100.0, 100.0) / 100.0)
    } else {
        dur * (percent.clamp(0.0, 100.0) / 100.0)
    };
    target.is_finite().then(|| target.clamp(0.0, dur))
}

/// Convert a local Windows path or stream URL into a URI accepted by `IMFMediaEngine::SetSource`.
pub fn path_to_media_source(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("file://")
        || lower.starts_with("mms://")
    {
        return trimmed.to_owned();
    }

    // Prefer canonical path when available, stripping Windows extended-length prefix.
    let normalized = std::fs::canonicalize(path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| trimmed.to_owned());

    let stripped = normalized
        .strip_prefix(r"\\?\UNC\")
        .map(|s| format!(r"\\{s}"))
        .unwrap_or_else(|| {
            normalized
                .strip_prefix(r"\\?\")
                .unwrap_or(&normalized)
                .to_owned()
        });

    let slashed = stripped.replace('\\', "/");
    let mut uri = String::with_capacity(slashed.len() + 16);
    if slashed.starts_with("//") {
        // UNC path: \\server\share -> file://server/share
        uri.push_str("file:");
    } else {
        uri.push_str("file:///");
    }

    for &b in slashed.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_'
                    | b'.'
                    | b'~'
                    | b'/'
                    | b':'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b'@'
            );
        if keep {
            uri.push(b as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            uri.push('%');
            uri.push(HEX[(b >> 4) as usize] as char);
            uri.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    uri
}

fn is_remote_url(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("mms://")
}

struct MfShared {
    paused: AtomicBool,
    muted: AtomicBool,
    volume: AtomicI32,
    position_bits: AtomicU64,
    duration_bits: AtomicU64,
    frames_rendered: AtomicU64,
    ready_state: AtomicU8,
    error_code: AtomicU32,
    video_w: AtomicU32,
    video_h: AtomicU32,
    gpu_name: std::sync::Mutex<String>,
}

impl MfShared {
    fn new(volume: i32, muted: bool) -> Self {
        Self {
            paused: AtomicBool::new(false),
            muted: AtomicBool::new(muted),
            volume: AtomicI32::new(volume.clamp(0, 100)),
            position_bits: AtomicU64::new(0.0f64.to_bits()),
            duration_bits: AtomicU64::new(0.0f64.to_bits()),
            frames_rendered: AtomicU64::new(0),
            ready_state: AtomicU8::new(READY_LOADING),
            error_code: AtomicU32::new(0),
            video_w: AtomicU32::new(0),
            video_h: AtomicU32::new(0),
            gpu_name: std::sync::Mutex::new(String::new()),
        }
    }
}

#[implement(IMFMediaEngineNotify)]
struct MediaEngineCallback {
    shared: Arc<MfShared>,
}

impl IMFMediaEngineNotify_Impl for MediaEngineCallback_Impl {
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> windows_core::Result<()> {
        match event as i32 {
            x if x == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0
                || x == MF_MEDIA_ENGINE_EVENT_CANPLAY.0
                || x == MF_MEDIA_ENGINE_EVENT_CANPLAYTHROUGH.0
                || x == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY.0 =>
            {
                let prev = self.shared.ready_state.load(Ordering::Acquire);
                if prev != READY_ERROR {
                    self.shared.ready_state.store(READY_LOADED, Ordering::Release);
                }
                debug!("MF event ready ({event})");
            }
            x if x == MF_MEDIA_ENGINE_EVENT_PLAYING.0 => {
                debug!("MF event playing");
            }
            x if x == MF_MEDIA_ENGINE_EVENT_PAUSE.0 => {
                debug!("MF event pause");
            }
            x if x == MF_MEDIA_ENGINE_EVENT_ENDED.0 => {
                debug!("MF event ended");
            }
            x if x == MF_MEDIA_ENGINE_EVENT_ERROR.0 => {
                warn!("MF media engine error: code={param1}, hr=0x{param2:08X}");
                self.shared.error_code.store(param1 as u32, Ordering::Release);
                self.shared.ready_state.store(READY_ERROR, Ordering::Release);
            }
            _ => {}
        }
        Ok(())
    }
}

enum MfCommand {
    Pause,
    Resume,
    SetVolume(i32),
    SetMuted(bool),
    SetScaler(WallpaperScaler),
    SetTargetFps(u32),
    SetResolutionScale(u32),
    SeekPercent { percent: f64, relative: bool },
    Resize { width: u32, height: u32 },
    Stop,
}

unsafe extern "system" fn mf_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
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
            lpfnWndProc: Some(mf_wnd_proc),
            hInstance: hinst,
            hIcon: HICON::default(),
            hCursor: HCURSOR::default(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        let atom = RegisterClassW(&wc);
        if atom == 0 {
            let last = windows::Win32::Foundation::GetLastError();
            // ERROR_CLASS_ALREADY_EXISTS (1410) is benign.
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

fn create_player_window(width: u32, height: u32) -> Result<HWND> {
    ensure_window_class()?;
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS_NAME,
            w!("lively-rs-mf-player"),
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
        .context("CreateWindowExW failed for MfPlayer")?;
        Ok(hwnd)
    }
}

fn select_dxgi_adapter(pref: GraphicsAdapterPref) -> Option<(IDXGIAdapter1, String)> {
    if pref == GraphicsAdapterPref::Auto {
        return None;
    }
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().ok()? };
    let mut best: Option<(IDXGIAdapter1, String, bool, usize)> = None;
    let mut idx = 0u32;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(idx) } {
            Ok(a) => a,
            Err(_) => break,
        };
        idx += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let end = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]);
        let vram = desc.DedicatedVideoMemory;
        let is_intel = desc.VendorId == 0x8086;
        let take = match (&best, pref) {
            (None, _) => true,
            (Some((_, _, best_intel, best_vram)), GraphicsAdapterPref::Integrated) => {
                (is_intel && !*best_intel) || (is_intel == *best_intel && vram < *best_vram)
            }
            (Some((_, _, best_intel, best_vram)), GraphicsAdapterPref::HighPerformance) => {
                vram > *best_vram || (vram == *best_vram && !is_intel && *best_intel)
            }
            (_, GraphicsAdapterPref::Auto) => false,
        };
        if take {
            best = Some((adapter, name, is_intel, vram));
        }
    }
    best.map(|(a, name, _, _)| (a, name))
}

fn create_d3d11_device(
    hw_accel: bool,
    adapter_pref: GraphicsAdapterPref,
) -> Result<(ID3D11Device, ID3D11DeviceContext, String)> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];

    let try_create =
        |adapter: Option<&IDXGIAdapter>, driver, flags| -> Result<(ID3D11Device, ID3D11DeviceContext)> {
            let mut device = None;
            let mut context = None;
            unsafe {
                D3D11CreateDevice(
                    adapter,
                    driver,
                    windows::Win32::Foundation::HMODULE::default(),
                    flags,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )?;
            }
            Ok((
                device.ok_or_else(|| anyhow!("D3D11CreateDevice returned null device"))?,
                context.ok_or_else(|| anyhow!("D3D11CreateDevice returned null context"))?,
            ))
        };

    let (device, context, gpu_name) = if hw_accel {
        let chosen: Option<(IDXGIAdapter, String)> = select_dxgi_adapter(adapter_pref)
            .and_then(|(a, n)| a.cast::<IDXGIAdapter>().ok().map(|ad| (ad, n)));
        let (adapter_ref, driver, name) = match &chosen {
            Some((a, n)) => (Some(a), D3D_DRIVER_TYPE_UNKNOWN, n.clone()),
            None => (None, D3D_DRIVER_TYPE_HARDWARE, "Default Hardware GPU".to_string()),
        };
        let created = match try_create(
            adapter_ref,
            driver,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        ) {
            Ok(pair) => Ok(pair),
            Err(e) => {
                warn!("D3D11 VIDEO_SUPPORT flag rejected ({e}); retrying with BGRA_SUPPORT only");
                try_create(adapter_ref, driver, D3D11_CREATE_DEVICE_BGRA_SUPPORT)
            }
        };
        match created {
            Ok((d, c)) => (d, c, name),
            Err(e) if adapter_ref.is_some() => {
                warn!("Preferred GPU '{name}' failed ({e}); falling back to default GPU");
                let (d, c) = try_create(None, D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT)?;
                (d, c, "Default Hardware GPU".to_string())
            }
            Err(e) => return Err(e),
        }
    } else {
        let (d, c) = try_create(None, D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT)
            .context("D3D11 WARP software device creation failed")?;
        (d, c, "WARP (Software)".to_string())
    };

    // Query actual adapter description when using default hardware device.
    let final_name = if gpu_name == "Default Hardware GPU" {
        unsafe {
            device
                .cast::<IDXGIDevice>()
                .ok()
                .and_then(|dd| dd.GetAdapter().ok())
                .and_then(|a| a.GetDesc().ok())
                .map(|desc| {
                    let end = desc
                        .Description
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(desc.Description.len());
                    String::from_utf16_lossy(&desc.Description[..end])
                })
                .unwrap_or(gpu_name)
        }
    } else {
        gpu_name
    };

    // Enable thread-safe access since Media Foundation decoder threads share this device.
    unsafe {
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
    }

    Ok((device, context, final_name))
}

fn create_swapchain(
    device: &ID3D11Device,
    hwnd: HWND,
    width: u32,
    height: u32,
) -> Result<IDXGISwapChain1> {
    unsafe {
        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter = dxgi_device.GetAdapter()?;
        let factory: IDXGIFactory2 = adapter.GetParent()?;

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width.max(1),
            Height: height.max(1),
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: 0,
        };

        let swapchain = factory
            .CreateSwapChainForHwnd(device, hwnd, &desc, None, None)
            .context("CreateSwapChainForHwnd failed")?;
        let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
        Ok(swapchain)
    }
}

fn acquire_backbuffer(
    device: &ID3D11Device,
    swapchain: &IDXGISwapChain1,
) -> Result<(ID3D11Texture2D, ID3D11RenderTargetView)> {
    unsafe {
        let backbuffer: ID3D11Texture2D = swapchain.GetBuffer(0)?;
        let mut rtv = None;
        device.CreateRenderTargetView(&backbuffer, None, Some(&mut rtv))?;
        let rtv = rtv.ok_or_else(|| anyhow!("CreateRenderTargetView returned null"))?;
        Ok((backbuffer, rtv))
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

fn on_video_stream_tick(engine: &IMFMediaEngine) -> bool {
    unsafe {
        let mut pts: i64 = 0;
        let hr = (Interface::vtable(engine).OnVideoStreamTick)(Interface::as_raw(engine), &mut pts);
        hr == S_OK
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RenderOutcome {
    Rendered,
    Skipped,
    DeviceLost,
}

struct MfRuntime {
    hwnd: HWND,
    device: Option<ID3D11Device>,
    context: Option<ID3D11DeviceContext>,
    swapchain: Option<IDXGISwapChain1>,
    backbuffer: Option<ID3D11Texture2D>,
    rtv: Option<ID3D11RenderTargetView>,
    dxgi_manager: Option<IMFDXGIDeviceManager>,
    engine: Option<IMFMediaEngine>,
    mf_started: bool,
    com_started: bool,
}

impl Drop for MfRuntime {
    fn drop(&mut self) {
        // Strict reverse teardown so COM & GPU references release before MF/COM shutdown.
        unsafe {
            if let Some(engine) = self.engine.take() {
                let _ = engine.Shutdown();
            }
            self.rtv.take();
            self.backbuffer.take();
            self.swapchain.take();
            self.dxgi_manager.take();
            self.context.take();
            self.device.take();
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
            if self.mf_started {
                let _ = MFShutdown();
                self.mf_started = false;
            }
            if self.com_started {
                CoUninitialize();
                self.com_started = false;
            }
        }
    }
}

struct WorkerState {
    width: u32,
    height: u32,
    render_scale_pct: u32,
    target_fps: u32,
    scaler: WallpaperScaler,
    paused: bool,
    need_clear: bool,
    fatal_error: bool,
    last_pos_poll: Instant,
    last_render: Instant,
}

impl WorkerState {
    fn render_size(&self) -> (u32, u32) {
        let pct = self.render_scale_pct.clamp(25, 100);
        let rw = ((self.width as u64 * pct as u64) / 100).max(1) as u32;
        let rh = ((self.height as u64 * pct as u64) / 100).max(1) as u32;
        (rw, rh)
    }

    fn frame_interval(&self) -> Option<Duration> {
        let fps = self.target_fps.clamp(5, 240);
        if fps >= 120 {
            None
        } else {
            Some(Duration::from_micros(1_000_000 / fps as u64))
        }
    }
}

fn resize_swapchain(rt: &mut MfRuntime, st: &mut WorkerState) {
    let (rw, rh) = st.render_size();
    rt.rtv.take();
    rt.backbuffer.take();
    if let (Some(device), Some(swapchain)) = (rt.device.as_ref(), rt.swapchain.as_ref()) {
        unsafe {
            let _ = SetWindowPos(
                rt.hwnd,
                None,
                0,
                0,
                st.width as i32,
                st.height as i32,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            match swapchain.ResizeBuffers(
                2,
                rw,
                rh,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_SWAP_CHAIN_FLAG(0),
            ) {
                Ok(()) => match acquire_backbuffer(device, swapchain) {
                    Ok((bb, rtv)) => {
                        rt.backbuffer = Some(bb);
                        rt.rtv = Some(rtv);
                    }
                    Err(e) => {
                        warn!("re-acquiring backbuffer failed: {e}");
                        if is_device_lost_hr(
                            e.downcast_ref::<windows_core::Error>()
                                .map_or(HRESULT(0), |we| we.code()),
                        ) {
                            st.fatal_error = true;
                        }
                    }
                },
                Err(e) => {
                    warn!("swapchain ResizeBuffers failed: {e}");
                    if is_device_lost_hr(e.code()) {
                        st.fatal_error = true;
                    } else if let Ok((bb, rtv)) = acquire_backbuffer(device, swapchain) {
                        rt.backbuffer = Some(bb);
                        rt.rtv = Some(rtv);
                    }
                }
            }
        }
    }
    st.need_clear = true;
}

fn handle_command(
    cmd: MfCommand,
    rt: &mut MfRuntime,
    shared: &MfShared,
    st: &mut WorkerState,
) -> bool {
    match cmd {
        MfCommand::Pause => {
            st.paused = true;
            shared.paused.store(true, Ordering::Relaxed);
            if let Some(ref eng) = rt.engine {
                unsafe {
                    let _ = eng.Pause();
                }
            }
        }
        MfCommand::Resume => {
            st.paused = false;
            shared.paused.store(false, Ordering::Relaxed);
            st.last_pos_poll = Instant::now() - POS_POLL_INTERVAL;
            if let Some(ref eng) = rt.engine {
                unsafe {
                    let _ = eng.Play();
                }
            }
        }
        MfCommand::SetVolume(vol) => {
            let clamped = vol.clamp(0, 100);
            shared.volume.store(clamped, Ordering::Relaxed);
            if let Some(ref eng) = rt.engine {
                unsafe {
                    let _ = eng.SetVolume(clamped as f64 / 100.0);
                }
            }
        }
        MfCommand::SetMuted(muted) => {
            shared.muted.store(muted, Ordering::Relaxed);
            if let Some(ref eng) = rt.engine {
                unsafe {
                    let _ = eng.SetMuted(muted);
                }
            }
        }
        MfCommand::SetScaler(new_scaler) => {
            if st.scaler != new_scaler {
                st.scaler = new_scaler;
                st.need_clear = true;
            }
        }
        MfCommand::SetTargetFps(fps) => {
            st.target_fps = fps.clamp(5, 240);
        }
        MfCommand::SetResolutionScale(pct) => {
            let clamped = pct.clamp(25, 100);
            if clamped != st.render_scale_pct {
                st.render_scale_pct = clamped;
                resize_swapchain(rt, st);
            }
        }
        MfCommand::SeekPercent { percent, relative } => {
            if !percent.is_finite() {
                return true;
            }
            if let Some(ref eng) = rt.engine {
                unsafe {
                    let dur = eng.GetDuration();
                    let cur = eng.GetCurrentTime();
                    if let Some(target) = compute_seek_target(cur, dur, percent, relative) {
                        let _ = eng.SetCurrentTime(target);
                        shared
                            .position_bits
                            .store(target.to_bits(), Ordering::Relaxed);
                        shared.duration_bits.store(dur.to_bits(), Ordering::Relaxed);
                        st.need_clear = true;
                    }
                }
            }
        }
        MfCommand::Resize {
            width: new_w,
            height: new_h,
        } => {
            let nw = new_w.max(1);
            let nh = new_h.max(1);
            if nw != st.width || nh != st.height {
                st.width = nw;
                st.height = nh;
                resize_swapchain(rt, st);
            }
        }
        MfCommand::Stop => return false,
    }
    true
}

fn run_mf_thread(
    opts: PlayerOptions,
    shared: Arc<MfShared>,
    rx: Receiver<MfCommand>,
    ready_tx: mpsc::SyncSender<Result<isize>>,
) {
    let source_uri = path_to_media_source(&opts.file_path);
    let remote = is_remote_url(&source_uri);
    let mut rt = MfRuntime {
        hwnd: HWND::default(),
        device: None,
        context: None,
        swapchain: None,
        backbuffer: None,
        rtv: None,
        dxgi_manager: None,
        engine: None,
        mf_started: false,
        com_started: false,
    };

    let init = (|| -> Result<HWND> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr.is_ok() {
                rt.com_started = true;
            } else if hr.0 != 0x8001_0106u32 as i32 {
                // RPC_E_CHANGED_MODE is okay if already initialized in another apartment.
                hr.ok().context("CoInitializeEx failed")?;
            }

            MFStartup(MF_VERSION, MFSTARTUP_FULL).context("MFStartup failed")?;
            rt.mf_started = true;
        }

        let width = opts.width.max(1);
        let height = opts.height.max(1);
        let hwnd = create_player_window(width, height)?;
        rt.hwnd = hwnd;

        let (device, context, gpu_name) = create_d3d11_device(opts.hw_accel, opts.adapter_pref)?;
        if let Ok(mut g) = shared.gpu_name.lock() {
            *g = gpu_name.clone();
        }
        info!("MfPlayer using GPU: {gpu_name}");
        let res_pct = opts.render_resolution_pct.clamp(25, 100);
        let init_rw = ((width as u64 * res_pct as u64) / 100).max(1) as u32;
        let init_rh = ((height as u64 * res_pct as u64) / 100).max(1) as u32;
        let swapchain = create_swapchain(&device, hwnd, init_rw, init_rh)?;
        let (backbuffer, rtv) = acquire_backbuffer(&device, &swapchain)?;

        // Always create and attach IMFDXGIDeviceManager so D3D11 TransferVideoFrame works
        // in both hardware and software (WARP) modes.
        let dxgi_manager = {
            let mut reset_token = 0u32;
            let mut mgr = None;
            unsafe {
                MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr)
                    .context("MFCreateDXGIDeviceManager failed")?;
                let mgr = mgr.ok_or_else(|| anyhow!("MFCreateDXGIDeviceManager returned null"))?;
                mgr.ResetDevice(&device, reset_token)
                    .context("IMFDXGIDeviceManager::ResetDevice failed")?;
                mgr
            }
        };

        let callback: IMFMediaEngineNotify = MediaEngineCallback {
            shared: Arc::clone(&shared),
        }
        .into();

        let engine: IMFMediaEngine = unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 3).context("MFCreateAttributes failed")?;
            let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes returned null"))?;
            attrs.SetUINT32(
                &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
            )?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &dxgi_manager)?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &callback)?;

            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                    .context("CoCreateInstance(MFMediaEngineClassFactory) failed")?;
            factory
                .CreateInstance(0, &attrs)
                .context("IMFMediaEngineClassFactory::CreateInstance failed")?
        };

        unsafe {
            engine.SetLoop(true)?;
            engine.SetAutoPlay(true)?;
            engine.SetMuted(opts.muted)?;
            let vol = (opts.volume.clamp(0, 100) as f64 / 100.0).clamp(0.0, 1.0);
            engine.SetVolume(vol)?;
            let src_bstr = BSTR::from(source_uri.as_str());
            engine
                .SetSource(&src_bstr)
                .with_context(|| format!("IMFMediaEngine::SetSource failed for {source_uri}"))?;
        }

        // Keep owned resources alive inside runtime guard.
        rt.device = Some(device);
        rt.context = Some(context);
        rt.swapchain = Some(swapchain);
        rt.backbuffer = Some(backbuffer);
        rt.rtv = Some(rtv);
        rt.dxgi_manager = Some(dxgi_manager);
        rt.engine = Some(engine);

        // Wait up to ~5s for LoadedMetadata or Error so caller can fall back to mpv on failure.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            pump_messages();
            match shared.ready_state.load(Ordering::Acquire) {
                READY_LOADED => {
                    if let Some(ref eng) = rt.engine {
                        let mut vw = 0u32;
                        let mut vh = 0u32;
                        unsafe {
                            if eng
                                .GetNativeVideoSize(Some(&mut vw), Some(&mut vh))
                                .is_ok()
                                && vw > 0
                                && vh > 0
                            {
                                shared.video_w.store(vw, Ordering::Relaxed);
                                shared.video_h.store(vh, Ordering::Relaxed);
                            }
                            let dur = eng.GetDuration();
                            if dur.is_finite() && dur >= 0.0 {
                                shared.duration_bits.store(dur.to_bits(), Ordering::Relaxed);
                            }
                            let _ = eng.Play();
                        }
                    }
                    break;
                }
                READY_ERROR => {
                    let code = shared.error_code.load(Ordering::Acquire);
                    return Err(anyhow!(
                        "Media Foundation failed to load {source_uri} (MF_MEDIA_ENGINE_ERR={code})"
                    ));
                }
                _ => {
                    if Instant::now() >= deadline {
                        if remote {
                            warn!("MF stream metadata wait timed out; continuing asynchronously");
                            break;
                        }
                        return Err(anyhow!(
                            "Media Foundation timed out loading {source_uri}"
                        ));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }

        Ok(hwnd)
    })();

    match init {
        Ok(h) => {
            info!(
                "MfPlayer initialized for {} (hw_accel={})",
                source_uri, opts.hw_accel
            );
            let _ = ready_tx.send(Ok(h.0 as isize));
        }
        Err(e) => {
            warn!("MfPlayer init failed: {e:#}");
            let _ = ready_tx.send(Err(e));
            return;
        }
    }
    drop(source_uri);

    let mut st = WorkerState {
        width: opts.width.max(1),
        height: opts.height.max(1),
        render_scale_pct: opts.render_resolution_pct.clamp(25, 100),
        target_fps: opts.target_fps.clamp(5, 240),
        scaler: opts.scaler,
        paused: false,
        need_clear: true,
        fatal_error: false,
        last_pos_poll: Instant::now() - POS_POLL_INTERVAL,
        last_render: Instant::now() - Duration::from_secs(1),
    };

    let black_border = MFARGB {
        rgbBlue: 0,
        rgbGreen: 0,
        rgbRed: 0,
        rgbAlpha: 255,
    };
    let black_clear = [0.0f32, 0.0f32, 0.0f32, 1.0f32];

    let render_frame = |rt: &mut MfRuntime,
                        width: u32,
                        height: u32,
                        scaler: WallpaperScaler,
                        force_clear: bool|
     -> RenderOutcome {
        if rt.backbuffer.is_none() || rt.rtv.is_none() {
            if let (Some(device), Some(swapchain)) = (rt.device.as_ref(), rt.swapchain.as_ref()) {
                match acquire_backbuffer(device, swapchain) {
                    Ok((bb, rtv)) => {
                        rt.backbuffer = Some(bb);
                        rt.rtv = Some(rtv);
                    }
                    Err(e) => {
                        debug!("acquire_backbuffer retry failed: {e}");
                        if is_device_lost_hr(
                            e.downcast_ref::<windows_core::Error>()
                                .map_or(HRESULT(0), |we| we.code()),
                        ) {
                            return RenderOutcome::DeviceLost;
                        }
                        return RenderOutcome::Skipped;
                    }
                }
            } else {
                return RenderOutcome::Skipped;
            }
        }

        let (Some(engine), Some(context), Some(swapchain), Some(backbuffer), Some(rtv)) = (
            rt.engine.as_ref(),
            rt.context.as_ref(),
            rt.swapchain.as_ref(),
            rt.backbuffer.as_ref(),
            rt.rtv.as_ref(),
        ) else {
            return RenderOutcome::Skipped;
        };

        let mut vw = shared.video_w.load(Ordering::Relaxed);
        let mut vh = shared.video_h.load(Ordering::Relaxed);
        if vw == 0 || vh == 0 {
            unsafe {
                if engine
                    .GetNativeVideoSize(Some(&mut vw), Some(&mut vh))
                    .is_ok()
                    && vw > 0
                    && vh > 0
                {
                    shared.video_w.store(vw, Ordering::Relaxed);
                    shared.video_h.store(vh, Ordering::Relaxed);
                }
            }
        }

        let layout = compute_video_layout(vw, vh, width, height, scaler);
        unsafe {
            if force_clear || needs_background_clear(&layout, width, height) {
                context.ClearRenderTargetView(rtv, &black_clear);
            }
            if let Err(err) = engine.TransferVideoFrame(
                backbuffer,
                Some(&layout.src_norm),
                &layout.dst,
                Some(&black_border),
            ) {
                debug!("TransferVideoFrame failed: {err}");
                if is_device_lost_hr(err.code()) {
                    return RenderOutcome::DeviceLost;
                }
                return RenderOutcome::Skipped;
            }
            let hr = swapchain.Present(1, DXGI_PRESENT(0));
            if hr.is_err() {
                debug!("IDXGISwapChain1::Present returned 0x{:08X}", hr.0 as u32);
                if is_device_lost_hr(hr) {
                    return RenderOutcome::DeviceLost;
                }
                return RenderOutcome::Skipped;
            }
        }
        shared.frames_rendered.fetch_add(1, Ordering::Relaxed);
        RenderOutcome::Rendered
    };

    'outer: loop {
        pump_messages();

        // Drain pending commands.
        loop {
            match rx.try_recv() {
                Ok(cmd) => {
                    if !handle_command(cmd, &mut rt, &shared, &mut st) {
                        break 'outer;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'outer,
            }
        }

        // Stop spinning on runtime MF errors or lost DXGI devices.
        if !st.fatal_error && shared.ready_state.load(Ordering::Acquire) == READY_ERROR {
            let code = shared.error_code.load(Ordering::Acquire);
            warn!("MfPlayer encountered runtime media error (MF_MEDIA_ENGINE_ERR={code}); idling");
            st.fatal_error = true;
        }

        if st.fatal_error {
            wait_for_msg_or_timeout(ERROR_WAIT);
            continue 'outer;
        }

        let (rw, rh) = st.render_size();
        let mut rendered = false;
        if !st.paused {
            let interval = st.frame_interval();
            let pacing_ok = interval.is_none_or(|d| st.last_render.elapsed() >= d);
            if pacing_ok {
                if let Some(ref eng) = rt.engine {
                    if on_video_stream_tick(eng) {
                        match render_frame(&mut rt, rw, rh, st.scaler, st.need_clear) {
                            RenderOutcome::Rendered => {
                                st.need_clear = false;
                                st.last_render = Instant::now();
                                rendered = true;
                            }
                            RenderOutcome::DeviceLost => {
                                warn!("MfPlayer DXGI device lost/reset; idling until closed");
                                st.fatal_error = true;
                                continue 'outer;
                            }
                            RenderOutcome::Skipped => {}
                        }
                    }
                }
            }

            if st.last_pos_poll.elapsed() >= POS_POLL_INTERVAL {
                if let Some(ref eng) = rt.engine {
                    unsafe {
                        let pos = eng.GetCurrentTime();
                        let dur = eng.GetDuration();
                        if pos.is_finite() && pos >= 0.0 {
                            shared.position_bits.store(pos.to_bits(), Ordering::Relaxed);
                        }
                        if dur.is_finite() && dur >= 0.0 {
                            shared.duration_bits.store(dur.to_bits(), Ordering::Relaxed);
                        }
                    }
                }
                st.last_pos_poll = Instant::now();
            }

            if !rendered {
                let wait = st
                    .frame_interval()
                    .map(|d| d.saturating_sub(st.last_render.elapsed()).min(IDLE_FRAME_WAIT))
                    .unwrap_or(IDLE_FRAME_WAIT);
                thread::sleep(wait.max(Duration::from_millis(2)));
            }
            // When rendered == true, swapchain.Present(1, 0) already paced the thread to vsync;
            // sleeping after Present would drop 60fps video down to 30fps on Windows' 15.6ms timer.
        } else {
            if st.need_clear {
                // Re-present current frame cleanly if scaler/size/seek changed while paused.
                match render_frame(&mut rt, rw, rh, st.scaler, true) {
                    RenderOutcome::Rendered => st.need_clear = false,
                    RenderOutcome::DeviceLost => {
                        warn!("MfPlayer DXGI device lost/reset while paused; idling until closed");
                        st.fatal_error = true;
                        continue 'outer;
                    }
                    RenderOutcome::Skipped => {}
                }
            }

            // Skip polling GetCurrentTime/GetDuration while paused, keeping the HWND message pump live.
            wait_for_msg_or_timeout(PAUSED_WAIT);
        }
    }

    debug!("MfPlayer thread exiting cleanly");
}

/// Hardware-accelerated native Media Foundation (`IMFMediaEngine`) + D3D11
/// (`IDXGISwapChain1`) video wallpaper player.
pub struct MfPlayer {
    hwnd: HWND,
    shared: Arc<MfShared>,
    tx: Sender<MfCommand>,
    thread: Option<JoinHandle<()>>,
    closed: bool,
}

// SAFETY: `HWND` is an opaque Win32 handle safe to pass across threads; all
// COM/D3D11 objects stay strictly confined to the worker thread.
unsafe impl Send for MfPlayer {}

impl MfPlayer {
    pub fn spawn(opts: PlayerOptions) -> Result<Self> {
        let shared = Arc::new(MfShared::new(opts.volume, opts.muted));
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);

        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("lively-mf-player".to_owned())
            .spawn(move || run_mf_thread(opts, worker_shared, rx, ready_tx))
            .context("failed to spawn lively-mf-player thread")?;

        match ready_rx.recv() {
            Ok(Ok(raw_hwnd)) => Ok(Self {
                hwnd: HWND(raw_hwnd as *mut core::ffi::c_void),
                shared,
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
                Err(anyhow!("MfPlayer worker thread exited before reporting readiness"))
            }
        }
    }
}

impl WallpaperPlayer for MfPlayer {
    fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn backend_name(&self) -> &'static str {
        "media-foundation"
    }

    fn pause(&mut self) -> Result<()> {
        let r = self
            .tx
            .send(MfCommand::Pause)
            .map_err(|_| anyhow!("MfPlayer thread is not running"));
        wake_worker(self.hwnd);
        r
    }

    fn resume(&mut self) -> Result<()> {
        let r = self
            .tx
            .send(MfCommand::Resume)
            .map_err(|_| anyhow!("MfPlayer thread is not running"));
        wake_worker(self.hwnd);
        r
    }

    fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Relaxed)
    }

    fn set_volume(&mut self, volume: i32) -> Result<()> {
        self.tx
            .send(MfCommand::SetVolume(volume.clamp(0, 100)))
            .map_err(|_| anyhow!("MfPlayer thread is not running"))
    }

    fn volume(&self) -> i32 {
        self.shared.volume.load(Ordering::Relaxed)
    }

    fn set_muted(&mut self, muted: bool) -> Result<()> {
        self.tx
            .send(MfCommand::SetMuted(muted))
            .map_err(|_| anyhow!("MfPlayer thread is not running"))
    }

    fn is_muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }

    fn set_scaler(&mut self, scaler: WallpaperScaler) {
        let _ = self.tx.send(MfCommand::SetScaler(scaler));
        wake_worker(self.hwnd);
    }

    fn set_target_fps(&mut self, fps: u32) {
        let _ = self.tx.send(MfCommand::SetTargetFps(fps.clamp(5, 240)));
        wake_worker(self.hwnd);
    }

    fn set_resolution_scale(&mut self, pct: u32) {
        let _ = self.tx.send(MfCommand::SetResolutionScale(pct.clamp(25, 100)));
        wake_worker(self.hwnd);
    }

    fn gpu_name(&self) -> String {
        self.shared
            .gpu_name
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn seek_percent(&mut self, percent: f64, relative: bool) -> Result<()> {
        if !percent.is_finite() {
            return Ok(());
        }
        let r = self
            .tx
            .send(MfCommand::SeekPercent { percent, relative })
            .map_err(|_| anyhow!("MfPlayer thread is not running"));
        wake_worker(self.hwnd);
        r
    }

    fn resize(&mut self, width: u32, height: u32) {
        let _ = self.tx.send(MfCommand::Resize { width, height });
        wake_worker(self.hwnd);
    }

    fn position_duration(&self) -> (f64, f64) {
        let pos = f64::from_bits(self.shared.position_bits.load(Ordering::Relaxed));
        let dur = f64::from_bits(self.shared.duration_bits.load(Ordering::Relaxed));
        (pos, dur)
    }

    fn frames_rendered(&self) -> u64 {
        self.shared.frames_rendered.load(Ordering::Relaxed)
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        let _ = self.tx.send(MfCommand::Stop);
        wake_worker(self.hwnd);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MfPlayer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_source_preserves_urls() {
        assert_eq!(
            path_to_media_source(Path::new("https://example.com/v.mp4?a=1")),
            "https://example.com/v.mp4?a=1"
        );
        assert_eq!(
            path_to_media_source(Path::new("file:///C:/Videos/test.mp4")),
            "file:///C:/Videos/test.mp4"
        );
    }

    #[test]
    fn media_source_encodes_spaces_and_backslashes() {
        let p = Path::new(r"C:\My Videos\hello world #1.mp4");
        let uri = path_to_media_source(p);
        assert_eq!(uri, "file:///C:/My%20Videos/hello%20world%20%231.mp4");
    }

    #[test]
    fn seek_target_guards_nan_and_inf() {
        assert_eq!(compute_seek_target(10.0, 100.0, f64::NAN, false), None);
        assert_eq!(compute_seek_target(10.0, 100.0, f64::INFINITY, true), None);
        assert_eq!(compute_seek_target(10.0, 100.0, f64::NEG_INFINITY, false), None);
        assert_eq!(compute_seek_target(f64::NAN, 100.0, 10.0, true), None);
        assert_eq!(compute_seek_target(f64::INFINITY, 100.0, -5.0, true), None);
        assert_eq!(compute_seek_target(0.0, f64::NAN, 50.0, false), None);
        assert_eq!(compute_seek_target(0.0, 0.0, 50.0, false), None);
        assert_eq!(compute_seek_target(0.0, -10.0, 50.0, false), None);
        assert_eq!(compute_seek_target(20.0, 100.0, 10.0, true), Some(30.0));
        assert_eq!(compute_seek_target(95.0, 100.0, 20.0, true), Some(100.0));
        assert_eq!(compute_seek_target(5.0, 100.0, -20.0, true), Some(0.0));
        assert_eq!(compute_seek_target(f64::NAN, 100.0, 50.0, false), Some(50.0));
        assert_eq!(compute_seek_target(0.0, 100.0, 150.0, false), Some(100.0));
    }

    #[test]
    fn device_lost_hr_detection() {
        assert!(is_device_lost_hr(HRESULT(DXGI_ERROR_DEVICE_REMOVED)));
        assert!(is_device_lost_hr(HRESULT(DXGI_ERROR_DEVICE_RESET)));
        assert!(is_device_lost_hr(HRESULT(DXGI_ERROR_DEVICE_HUNG)));
        assert!(!is_device_lost_hr(S_OK));
    }
}
