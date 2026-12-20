use anyhow::{Context, Result};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "LivelyRS";

pub fn is_startup_enabled() -> bool {
    let key_w = to_wide(RUN_KEY);
    let val_w = to_wide(VALUE_NAME);
    let mut hkey = HKEY::default();
    let ok = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if ok.is_err() {
        return false;
    }
    let mut size = 0u32;
    let exists = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
    }
    .is_ok()
        && size > 0;
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    exists
}

pub fn set_startup_enabled(enable: bool) -> Result<()> {
    let key_w = to_wide(RUN_KEY);
    let val_w = to_wide(VALUE_NAME);
    let mut hkey = HKEY::default();
    unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    }
    .ok()
    .context("RegOpenKeyExW HKCU Run failed")?;

    let result = if enable {
        let exe = std::env::current_exe().context("failed to get current_exe")?;
        let data = format!("\"{}\"", exe.display());
        let data_w = to_wide(&data);
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(data_w.as_ptr() as *const u8, data_w.len() * 2) };
        unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                0,
                REG_SZ,
                Some(bytes),
            )
        }
        .ok()
        .context("RegSetValueExW failed")
    } else {
        let _ = unsafe { RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr())) };
        Ok(())
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}
