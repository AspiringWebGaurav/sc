use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;

use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0";
const APP_VALUE_NAME: &str = "sc\0";
const SC_PREFS_SUBKEY: &str = "Software\\sc\0";
const AUTOSTART_INIT_VAL: &str = "AutostartConfigured\0";

struct RegKeyGuard(HKEY);
impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsString::from(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn current_exe_path() -> Result<String, String> {
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
    if len == 0 || len >= buf.len() {
        return Err("GetModuleFileNameW failed".to_string());
    }
    Ok(String::from_utf16_lossy(&buf[..len]))
}

pub fn is_dev_binary_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase().replace('/', "\\");
    lower.contains("\\target\\debug\\")
}

fn read_run_value() -> Option<String> {
    let subkey = to_wide_null(RUN_SUBKEY.trim_end_matches('\0'));
    let val_name = to_wide_null(APP_VALUE_NAME.trim_end_matches('\0'));
    let mut hkey = HKEY::default();

    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey) }
        .is_err()
    {
        return None;
    }
    let _guard = RegKeyGuard(hkey);

    let mut byte_len: u32 = 0;
    if unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            None,
            Some(&mut byte_len),
        )
    }
    .is_err()
        || byte_len < 2
    {
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    if unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
    }
    .is_err()
    {
        return None;
    }

    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

#[allow(dead_code)]
pub fn is_autostart_enabled() -> bool {
    match read_run_value() {
        Some(v) => !is_dev_binary_path(&v),
        None => false,
    }
}

pub fn set_autostart_enabled(enable: bool) -> Result<(), String> {
    if enable {
        let exe = current_exe_path()?;
        if cfg!(debug_assertions) || is_dev_binary_path(&exe) {
            return Err("Startup autostart cannot register a dev/debug binary".to_string());
        }
    }

    let subkey = to_wide_null(RUN_SUBKEY.trim_end_matches('\0'));
    let val_name = to_wide_null(APP_VALUE_NAME.trim_end_matches('\0'));
    let mut hkey = HKEY::default();

    unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("RegOpenKeyExW failed: {e}"))?;
    }
    let _guard = RegKeyGuard(hkey);

    if enable {
        let path = current_exe_path()?;
        let quoted = to_wide_null(&format!("\"{path}\""));
        let byte_len = quoted.len() * 2;
        let bytes = unsafe { std::slice::from_raw_parts(quoted.as_ptr() as *const u8, byte_len) };
        unsafe {
            RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes))
                .ok()
                .map_err(|e| format!("RegSetValueExW failed: {e}"))?;
        }
    } else {
        let res = unsafe { RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr())) };
        if let Err(err) = res.ok() {
            if err.code() != ERROR_FILE_NOT_FOUND.to_hresult() {
                return Err(format!("RegDeleteValueW failed: {err}"));
            }
        }
    }
    mark_autostart_configured();
    Ok(())
}

#[cfg(not(debug_assertions))]
fn is_autostart_configured() -> bool {
    let subkey = to_wide_null(SC_PREFS_SUBKEY.trim_end_matches('\0'));
    let val = to_wide_null(AUTOSTART_INIT_VAL.trim_end_matches('\0'));
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey) }
        .is_err()
    {
        return false;
    }
    let _guard = RegKeyGuard(hkey);
    unsafe { RegQueryValueExW(hkey, PCWSTR(val.as_ptr()), None, None, None, None).is_ok() }
}

fn mark_autostart_configured() {
    let subkey = to_wide_null(SC_PREFS_SUBKEY.trim_end_matches('\0'));
    let val = to_wide_null(AUTOSTART_INIT_VAL.trim_end_matches('\0'));
    let mut hkey = HKEY::default();
    if unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    }
    .is_ok()
    {
        let _guard = RegKeyGuard(hkey);
        let one: u32 = 1;
        let bytes = one.to_le_bytes();
        unsafe {
            let _ = RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_DWORD, Some(&bytes));
        }
    }
}

/// Scrubs any stale dev/debug binary (`\target\debug\`) from Windows Startup so a console
/// debug binary never flashes a terminal window on system restart, and enables autostart by
/// default only in production/release builds.
pub fn ensure_default_enabled() {
    if let Some(existing) = read_run_value() {
        if is_dev_binary_path(&existing) {
            let _ = set_autostart_enabled(false);
        }
    }

    #[cfg(not(debug_assertions))]
    {
        if !is_autostart_configured() && !is_autostart_enabled() {
            let _ = set_autostart_enabled(true);
        } else if !is_autostart_configured() {
            mark_autostart_configured();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_binary_path_detection_blocks_debug_autostart() {
        assert!(is_dev_binary_path(r#""C:\GITHUB\sc\target\debug\sc.exe""#));
        assert!(is_dev_binary_path("C:/GITHUB/sc/target/debug/sc.exe"));
        assert!(!is_dev_binary_path(r#""C:\Program Files\sc\sc.exe""#));
        assert!(!is_dev_binary_path(r#""C:\Users\gaura\AppData\Local\Programs\sc\sc.exe""#));
    }
}
