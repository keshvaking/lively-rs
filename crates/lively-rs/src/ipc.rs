use anyhow::{Context, Result};
use lively_models::{default_pipe_name, IpcCommand, IpcResponse};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc::Sender;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_PIPE_CONNECTED, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Threading::CreateMutexW;

const MUTEX_NAME: &str = "LIVELY_RS:DESKTOPWALLPAPERSYSTEM";
const MAX_IPC_LINE_BYTES: usize = 64 * 1024;

pub struct SingleInstanceGuard {
    handle: HANDLE,
    pub is_primary: bool,
}

impl SingleInstanceGuard {
    pub fn acquire() -> Result<Self> {
        let wide = to_wide(MUTEX_NAME);
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
            .context("CreateMutexW failed")?;
        let err = unsafe { GetLastError() };
        Ok(Self {
            handle,
            is_primary: err != ERROR_ALREADY_EXISTS,
        })
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() && !self.handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

pub struct IpcMessage {
    pub cmd: IpcCommand,
    pub reply: Sender<IpcResponse>,
}

pub fn send_client_command(cmd: &IpcCommand) -> Result<IpcResponse> {
    let pipe = default_pipe_name();
    let wide = to_wide(&pipe);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    }
    .with_context(|| format!("could not connect to running lively-rs daemon at {pipe}"))?;

    let result = (|| -> Result<IpcResponse> {
        let mut line = serde_json::to_vec(cmd)?;
        line.push(b'\n');
        write_all(handle, &line)?;
        let resp_line = read_line(handle)?;
        let resp: IpcResponse =
            serde_json::from_slice(&resp_line).context("invalid IPC response JSON")?;
        Ok(resp)
    })();

    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

/// Briefly opens and closes the daemon's named pipe so a blocking `ConnectNamedPipe`
/// wakes up and observes `stop_flag == true` during shutdown.
pub fn wake_pipe_server() {
    let pipe = default_pipe_name();
    let wide = to_wide(&pipe);
    if let Ok(handle) = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    } {
        if !handle.is_invalid() && !handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
    }
}

pub fn run_pipe_server(
    tx: Sender<IpcMessage>,
    on_wake: impl Fn() + Send + 'static,
    stop_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let pipe_name = default_pipe_name();
    let wide = to_wide(&pipe_name);
    log::info!("IPC pipe listening at {pipe_name}");

    while !stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                4,
                8192,
                8192,
                0,
                None,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.0.is_null() {
            log::error!("CreateNamedPipeW failed");
            std::thread::sleep(std::time::Duration::from_millis(250));
            continue;
        }

        let connected = unsafe { ConnectNamedPipe(handle, None) };
        let ok = connected.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        if stop_flag.load(std::sync::atomic::Ordering::Relaxed) {
            unsafe {
                let _ = CloseHandle(handle);
            }
            break;
        }
        if !ok {
            unsafe {
                let _ = CloseHandle(handle);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        }

        if let Ok(req_bytes) = read_line(handle) {
            let response = match serde_json::from_slice::<IpcCommand>(&req_bytes) {
                Ok(cmd) => {
                    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                    if tx.send(IpcMessage { cmd, reply: reply_tx }).is_ok() {
                        on_wake();
                        reply_rx
                            .recv_timeout(std::time::Duration::from_secs(10))
                            .unwrap_or_else(|_| IpcResponse::Error {
                                message: "daemon timed out handling command".to_string(),
                            })
                    } else {
                        IpcResponse::Error {
                            message: "daemon shutting down".to_string(),
                        }
                    }
                }
                Err(e) => IpcResponse::Error {
                    message: format!("invalid command JSON: {e}"),
                },
            };
            if let Ok(mut out) = serde_json::to_vec(&response) {
                out.push(b'\n');
                let _ = write_all(handle, &out);
                unsafe {
                    let _ = FlushFileBuffers(handle);
                }
            }
        }

        unsafe {
            let _ = DisconnectNamedPipe(handle);
            let _ = CloseHandle(handle);
        }
    }
}

fn write_all(handle: HANDLE, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        let mut written = 0u32;
        unsafe { WriteFile(handle, Some(data), Some(&mut written), None) }
            .context("WriteFile to pipe failed")?;
        if written == 0 {
            anyhow::bail!("WriteFile to pipe wrote 0 bytes");
        }
        let step = (written as usize).min(data.len());
        data = &data[step..];
    }
    Ok(())
}

fn read_line(handle: HANDLE) -> Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(256);
    let mut chunk = [0u8; 512];
    loop {
        let mut read = 0u32;
        let res = unsafe { ReadFile(handle, Some(&mut chunk), Some(&mut read), None) };
        if read == 0 {
            if let Err(e) = res {
                return Err(e.into());
            }
            break;
        }
        let slice = &chunk[..read as usize];
        if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > MAX_IPC_LINE_BYTES {
                anyhow::bail!("IPC message too large");
            }
            buf.extend_from_slice(&slice[..pos]);
            break;
        }
        if buf.len() + slice.len() > MAX_IPC_LINE_BYTES {
            anyhow::bail!("IPC message too large");
        }
        buf.extend_from_slice(slice);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(buf)
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}
