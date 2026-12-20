use crate::traits::{PlayerOptions, WallpaperPlayer};
use anyhow::{anyhow, Context, Result};
use lively_models::WallpaperScaler;
use log::{debug, warn};
use serde_json::{json, Value};
use std::env;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{BOOL, HANDLE, HWND, LPARAM};
use windows::Win32::System::Pipes::PeekNamedPipe;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowLongPtrW, GetWindowThreadProcessId, SetWindowLongPtrW,
    SetWindowPos, GWL_EXSTYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

static PIPE_COUNTER: AtomicU64 = AtomicU64::new(1);

fn default_lively_mpv_path() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA").map(|dir| {
        PathBuf::from(dir)
            .join("Programs")
            .join("Lively Wallpaper")
            .join("plugins")
            .join("mpv")
            .join("mpv.exe")
    })
}

/// Locate `mpv.exe` from `%LOCALAPPDATA%\Programs\Lively Wallpaper\plugins\mpv\`,
/// adjacent `plugins\mpv\`, or `PATH`.
pub fn find_mpv_executable() -> Option<PathBuf> {
    if let Some(known) = default_lively_mpv_path() {
        if known.is_file() {
            return Some(known);
        }
    }

    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("plugins").join("mpv").join("mpv.exe");
            if local.is_file() {
                return Some(local);
            }
            let sibling = dir.join("mpv.exe");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("mpv.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

fn scaler_mpv_props(scaler: WallpaperScaler) -> (&'static str, &'static str, f64) {
    // Returns (video-unscaled, keepaspect, panscan)
    match scaler {
        WallpaperScaler::None => ("yes", "yes", 0.0),
        WallpaperScaler::Fill => ("no", "no", 0.0),
        WallpaperScaler::Uniform | WallpaperScaler::Auto => ("no", "yes", 0.0),
        WallpaperScaler::UniformFill => ("no", "yes", 1.0),
    }
}

fn clamp_seek_percent(percent: f64, relative: bool) -> Option<f64> {
    if !percent.is_finite() {
        return None;
    }
    Some(if relative {
        percent.clamp(-100.0, 100.0)
    } else {
        percent.clamp(0.0, 100.0)
    })
}

struct EnumSearch {
    pid: u32,
    found: HWND,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = &mut *(lparam.0 as *mut EnumSearch);
    let mut win_pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    if win_pid != search.pid {
        return BOOL(1);
    }

    let mut class_buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut class_buf);
    if len > 0 {
        let name = String::from_utf16_lossy(&class_buf[..len as usize]);
        if name.eq_ignore_ascii_case("mpv") {
            search.found = hwnd;
            return BOOL(0);
        }
    }

    // Remember first window belonging to this PID if class name doesn't match exactly.
    if search.found.0.is_null() {
        search.found = hwnd;
    }
    BOOL(1)
}

fn find_window_for_pid(pid: u32) -> Option<HWND> {
    let mut search = EnumSearch {
        pid,
        found: HWND::default(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut search as *mut EnumSearch as isize),
        );
    }
    if search.found.0.is_null() {
        None
    } else {
        Some(search.found)
    }
}

fn apply_wallpaper_ex_styles(hwnd: HWND) {
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let desired = ex_style | (WS_EX_TOOLWINDOW.0 as isize) | (WS_EX_NOACTIVATE.0 as isize);
        if desired != ex_style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

/// Non-blocking drain of any pending IPC replies/events so mpv's pipe buffer
/// never fills and stalls playback.
fn drain_pipe_nonblocking(file: &mut File) {
    let handle = HANDLE(file.as_raw_handle());
    let mut scratch = [0u8; 4096];
    for _ in 0..16 {
        let mut avail: u32 = 0;
        let ok = unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut avail), None).is_ok() };
        if !ok || avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(scratch.len());
        match file.read(&mut scratch[..to_read]) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

fn connect_pipe(pipe_path: &str, timeout: Duration) -> Result<File> {
    let deadline = Instant::now() + timeout;
    loop {
        match OpenOptions::new().read(true).write(true).open(pipe_path) {
            Ok(file) => return Ok(file),
            Err(err) => {
                if Instant::now() >= deadline {
                    return Err(err)
                        .with_context(|| format!("failed to open mpv IPC pipe {pipe_path}"));
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// Optional fallback backend wrapping an external `mpv.exe` process with
/// minimal-RAM flags and JSON named-pipe IPC.
pub struct MpvFallbackPlayer {
    child: Option<Child>,
    hwnd: HWND,
    pipe_path: String,
    pipe: Mutex<Option<File>>,
    next_req_id: AtomicU64,
    paused: AtomicBool,
    muted: AtomicBool,
    volume: AtomicI32,
    closed: AtomicBool,
}

// SAFETY: `HWND` is an opaque Win32 handle safe to send across threads for
// window positioning / IPC control.
unsafe impl Send for MpvFallbackPlayer {}

impl MpvFallbackPlayer {
    pub fn spawn(opts: PlayerOptions) -> Result<Self> {
        let mpv_exe = find_mpv_executable().ok_or_else(|| {
            anyhow!("mpv.exe not found in %LOCALAPPDATA% Lively install dir, plugin dir, or PATH")
        })?;

        let source = opts.file_path.to_string_lossy().into_owned();
        if source.is_empty() {
            return Err(anyhow!("empty media path for mpv fallback"));
        }

        let is_url = source.contains("://");
        if !is_url && !Path::new(&opts.file_path).exists() {
            return Err(anyhow!(
                "media file does not exist: {}",
                opts.file_path.display()
            ));
        }

        let seq = PIPE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let pipe_path = format!(r"\\.\pipe\lively-rs-mpv-{pid}-{seq}");

        let w = opts.width.max(1);
        let h = opts.height.max(1);
        let vol = opts.volume.clamp(0, 100);
        let (unscaled, keepaspect, panscan) = scaler_mpv_props(opts.scaler);

        let mut cmd = Command::new(&mpv_exe);
        cmd.arg("--cache=no")
            .arg("--demuxer-max-bytes=4M")
            .arg("--demuxer-max-back-bytes=1M")
            .arg("--loop-file=inf")
            .arg(if opts.hw_accel {
                "--hwdec=auto-safe"
            } else {
                "--hwdec=no"
            })
            .arg("--no-osc")
            .arg("--no-osd-bar")
            .arg("--no-border")
            .arg("--no-terminal")
            .arg("--force-window=yes")
            .arg(format!("--geometry={w}x{h}+-9999+0"))
            .arg(format!("--volume={vol}"))
            .arg(if opts.muted { "--mute=yes" } else { "--mute=no" })
            .arg(format!("--video-unscaled={unscaled}"))
            .arg(format!("--keepaspect={keepaspect}"))
            .arg(format!("--panscan={panscan:.3}"))
            .arg(format!("--input-ipc-server={pipe_path}"))
            .arg("--")
            .arg(&source)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        debug!("spawning mpv fallback: {}", mpv_exe.display());
        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn mpv at {}", mpv_exe.display()))?;
        let child_pid = child.id();

        let deadline = Instant::now() + Duration::from_secs(6);
        let mut hwnd = None;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(anyhow!("mpv exited prematurely with status {status}"));
            }
            if let Some(h) = find_window_for_pid(child_pid) {
                hwnd = Some(h);
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }

        let hwnd = match hwnd {
            Some(h) => h,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(anyhow!("timed out waiting for mpv window (pid {child_pid})"));
            }
        };

        apply_wallpaper_ex_styles(hwnd);

        let pipe = match connect_pipe(&pipe_path, Duration::from_secs(3)) {
            Ok(f) => Some(f),
            Err(err) => {
                warn!("mpv IPC pipe not ready on startup ({err}); will retry on demand");
                None
            }
        };

        Ok(Self {
            child: Some(child),
            hwnd,
            pipe_path,
            pipe: Mutex::new(pipe),
            next_req_id: AtomicU64::new(1),
            paused: AtomicBool::new(false),
            muted: AtomicBool::new(opts.muted),
            volume: AtomicI32::new(vol),
            closed: AtomicBool::new(false),
        })
    }

    /// Send a fire-and-forget command without `request_id` and drain any queued
    /// pipe output so mpv never blocks on a full IPC buffer.
    fn send_command(&self, args: Value) -> Result<()> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(anyhow!("mpv player is closed"));
        }
        let payload = json!({
            "command": args,
        });
        let mut line = serde_json::to_string(&payload)?;
        line.push('\n');

        let mut guard = self.pipe.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(connect_pipe(&self.pipe_path, Duration::from_millis(500))?);
        }

        if let Some(file) = guard.as_mut() {
            drain_pipe_nonblocking(file);
            if let Err(err) = file.write_all(line.as_bytes()).and_then(|()| file.flush()) {
                // Reconnect once in case mpv restarted the pipe endpoint.
                *guard = None;
                let mut reconnected = connect_pipe(&self.pipe_path, Duration::from_millis(500))
                    .with_context(|| {
                        format!("mpv IPC write failed ({err}) and reconnect failed")
                    })?;
                drain_pipe_nonblocking(&mut reconnected);
                reconnected.write_all(line.as_bytes())?;
                reconnected.flush()?;
                *guard = Some(reconnected);
            }
        }
        Ok(())
    }

    fn query_f64_property(&self, name: &str) -> Option<f64> {
        if self.closed.load(Ordering::Relaxed) {
            return None;
        }
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({
            "command": ["get_property", name],
            "request_id": req_id,
        });
        let mut line = serde_json::to_string(&payload).ok()?;
        line.push('\n');

        let mut guard = self.pipe.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = connect_pipe(&self.pipe_path, Duration::from_millis(200)).ok();
        }
        let file = guard.as_mut()?;
        // Drain stale replies/events before issuing a request so we match promptly.
        drain_pipe_nonblocking(file);
        file.write_all(line.as_bytes()).ok()?;
        file.flush().ok()?;

        let clone = file.try_clone().ok()?;
        let mut reader = BufReader::new(clone);
        let mut buf = String::new();
        for _ in 0..32 {
            buf.clear();
            let n = reader.read_line(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            if let Ok(val) = serde_json::from_str::<Value>(&buf) {
                if val.get("request_id").and_then(Value::as_u64) == Some(req_id) {
                    return val.get("data").and_then(Value::as_f64).filter(|v| v.is_finite());
                }
            }
        }
        None
    }
}

impl WallpaperPlayer for MpvFallbackPlayer {
    fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn backend_name(&self) -> &'static str {
        "mpv-fallback"
    }

    fn pause(&mut self) -> Result<()> {
        self.send_command(json!(["set_property", "pause", true]))?;
        self.paused.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        self.send_command(json!(["set_property", "pause", false]))?;
        self.paused.store(false, Ordering::Relaxed);
        Ok(())
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn set_volume(&mut self, volume: i32) -> Result<()> {
        let vol = volume.clamp(0, 100);
        self.send_command(json!(["set_property", "volume", vol]))?;
        self.volume.store(vol, Ordering::Relaxed);
        Ok(())
    }

    fn volume(&self) -> i32 {
        self.volume.load(Ordering::Relaxed)
    }

    fn set_muted(&mut self, muted: bool) -> Result<()> {
        self.send_command(json!(["set_property", "mute", muted]))?;
        self.muted.store(muted, Ordering::Relaxed);
        Ok(())
    }

    fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    fn set_scaler(&mut self, scaler: WallpaperScaler) {
        let (unscaled, keepaspect, panscan) = scaler_mpv_props(scaler);
        let _ = self.send_command(json!(["set_property", "video-unscaled", unscaled]));
        let _ = self.send_command(json!(["set_property", "keepaspect", keepaspect]));
        let _ = self.send_command(json!(["set_property", "panscan", panscan]));
    }

    fn seek_percent(&mut self, percent: f64, relative: bool) -> Result<()> {
        let Some(clamped) = clamp_seek_percent(percent, relative) else {
            return Ok(());
        };
        let mode = if relative {
            "relative-percent"
        } else {
            "absolute-percent"
        };
        self.send_command(json!(["seek", clamped, mode]))
    }

    fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1) as i32;
        let h = height.max(1) as i32;
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                w,
                h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn position_duration(&self) -> (f64, f64) {
        let pos = self.query_f64_property("time-pos").unwrap_or(0.0);
        let dur = self.query_f64_property("duration").unwrap_or(0.0);
        (pos, dur)
    }

    fn frames_rendered(&self) -> u64 {
        0
    }

    fn close(&mut self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        // Best-effort graceful quit.
        if let Ok(mut guard) = self.pipe.lock() {
            if let Some(file) = guard.as_mut() {
                drain_pipe_nonblocking(file);
                let _ = file.write_all(b"{\"command\":[\"quit\"]}\n");
                let _ = file.flush();
            }
            *guard = None;
        }
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_millis(500);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    _ => break,
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for MpvFallbackPlayer {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_seek_percent_guards_nan_and_inf() {
        assert_eq!(clamp_seek_percent(f64::NAN, false), None);
        assert_eq!(clamp_seek_percent(f64::INFINITY, true), None);
        assert_eq!(clamp_seek_percent(f64::NEG_INFINITY, false), None);
        assert_eq!(clamp_seek_percent(150.0, false), Some(100.0));
        assert_eq!(clamp_seek_percent(-10.0, false), Some(0.0));
        assert_eq!(clamp_seek_percent(-150.0, true), Some(-100.0));
        assert_eq!(clamp_seek_percent(25.0, true), Some(25.0));
    }

    #[test]
    fn default_mpv_path_uses_localappdata() {
        if let Some(path) = default_lively_mpv_path() {
            assert!(path.ends_with(Path::new("Programs").join("Lively Wallpaper").join("plugins").join("mpv").join("mpv.exe")));
        }
    }
}
