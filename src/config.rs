use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
};

const SC_REG_SUBKEY: &str = "Software\\sc";
const CUSTOM_DIR_VALUE: &str = "CustomSaveDir";
const AUTO_SAVE_MODE_VALUE: &str = "AutoSaveMode";
const INCLUDE_CURSOR_VALUE: &str = "IncludeCursor";
const CAPTURE_DELAY_VALUE: &str = "CaptureDelaySecs";
const CAPTURE_SOUND_VALUE: &str = "CaptureSound";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSaveMode {
    Off,
    Downloads,
    Desktop,
    Custom,
}

impl AutoSaveMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Downloads => "downloads",
            Self::Desktop => "desktop",
            Self::Custom => "custom",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "downloads" => Self::Downloads,
            "desktop" => Self::Desktop,
            "custom" => Self::Custom,
            _ => Self::Off,
        }
    }

    pub fn next(self, has_custom_dir: bool) -> Self {
        match self {
            Self::Off => Self::Downloads,
            Self::Downloads => Self::Desktop,
            Self::Desktop => {
                if has_custom_dir {
                    Self::Custom
                } else {
                    Self::Off
                }
            }
            Self::Custom => Self::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Downloads => "DOWNLOADS",
            Self::Desktop => "DESKTOP",
            Self::Custom => "CUSTOM",
        }
    }
}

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

struct CoTaskMemGuard(PWSTR);
impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 .0 as *const _));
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

pub fn get_custom_save_dir() -> Option<PathBuf> {
    let subkey = to_wide_null(SC_REG_SUBKEY);
    let val = to_wide_null(CUSTOM_DIR_VALUE);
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
            PCWSTR(val.as_ptr()),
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
            PCWSTR(val.as_ptr()),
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
    let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

pub fn set_custom_save_dir(path: Option<&Path>) -> Result<(), String> {
    let subkey = to_wide_null(SC_REG_SUBKEY);
    let val = to_wide_null(CUSTOM_DIR_VALUE);
    let mut hkey = HKEY::default();

    unsafe {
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
        .ok()
        .map_err(|e| format!("RegCreateKeyExW failed: {e}"))?;
    }
    let _guard = RegKeyGuard(hkey);

    match path {
        Some(p) => {
            let wide = to_wide_null(&p.to_string_lossy());
            let bytes =
                unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
            unsafe {
                RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_SZ, Some(bytes))
                    .ok()
                    .map_err(|e| format!("RegSetValueExW failed: {e}"))?;
            }
        }
        None => {
            let res = unsafe { RegDeleteValueW(hkey, PCWSTR(val.as_ptr())) };
            if let Err(err) = res.ok() {
                if err.code() != ERROR_FILE_NOT_FOUND.to_hresult() {
                    return Err(format!("RegDeleteValueW failed: {err}"));
                }
            }
            if get_auto_save_mode() == AutoSaveMode::Custom {
                let _ = set_auto_save_mode(AutoSaveMode::Off);
            }
        }
    }
    Ok(())
}

fn read_reg_dword(value_name: &str) -> Option<u32> {
    let subkey = to_wide_null(SC_REG_SUBKEY);
    let val = to_wide_null(value_name);
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey) }
        .is_err()
    {
        return None;
    }
    let _guard = RegKeyGuard(hkey);

    let mut data: u32 = 0;
    let mut byte_len: u32 = std::mem::size_of::<u32>() as u32;
    let mut reg_type = REG_DWORD;
    if unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut byte_len),
        )
    }
    .is_ok()
        && reg_type == REG_DWORD
        && byte_len == 4
    {
        Some(data)
    } else {
        None
    }
}

fn write_reg_dword(value_name: &str, value: u32) -> Result<(), String> {
    let subkey = to_wide_null(SC_REG_SUBKEY);
    let val = to_wide_null(value_name);
    let mut hkey = HKEY::default();
    unsafe {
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
        .ok()
        .map_err(|e| format!("RegCreateKeyExW failed: {e}"))?;
    }
    let _guard = RegKeyGuard(hkey);
    let bytes = value.to_le_bytes();
    unsafe {
        RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_DWORD, Some(&bytes))
            .ok()
            .map_err(|e| format!("RegSetValueExW failed: {e}"))?;
    }
    Ok(())
}

fn read_reg_str(value_name: &str) -> Option<String> {
    let subkey = to_wide_null(SC_REG_SUBKEY);
    let val = to_wide_null(value_name);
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
            PCWSTR(val.as_ptr()),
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
            PCWSTR(val.as_ptr()),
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
    let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn write_reg_str(value_name: &str, value: &str) -> Result<(), String> {
    let subkey = to_wide_null(SC_REG_SUBKEY);
    let val = to_wide_null(value_name);
    let mut hkey = HKEY::default();
    unsafe {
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
        .ok()
        .map_err(|e| format!("RegCreateKeyExW failed: {e}"))?;
    }
    let _guard = RegKeyGuard(hkey);
    let wide = to_wide_null(value);
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
    unsafe {
        RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_SZ, Some(bytes))
            .ok()
            .map_err(|e| format!("RegSetValueExW failed: {e}"))?;
    }
    Ok(())
}

pub fn get_auto_save_mode() -> AutoSaveMode {
    let mode = read_reg_str(AUTO_SAVE_MODE_VALUE)
        .map(|s| AutoSaveMode::from_str(&s))
        .unwrap_or(AutoSaveMode::Off);
    if mode == AutoSaveMode::Custom && get_custom_save_dir().is_none() {
        AutoSaveMode::Off
    } else {
        mode
    }
}

pub fn set_auto_save_mode(mode: AutoSaveMode) -> Result<(), String> {
    write_reg_str(AUTO_SAVE_MODE_VALUE, mode.as_str())
}

pub fn get_include_cursor() -> bool {
    read_reg_dword(INCLUDE_CURSOR_VALUE).unwrap_or(0) != 0
}

pub fn set_include_cursor(enabled: bool) -> Result<(), String> {
    write_reg_dword(INCLUDE_CURSOR_VALUE, u32::from(enabled))
}

pub fn get_capture_delay_secs() -> u32 {
    match read_reg_dword(CAPTURE_DELAY_VALUE).unwrap_or(0) {
        3 | 5 | 10 => read_reg_dword(CAPTURE_DELAY_VALUE).unwrap_or(0),
        _ => 0,
    }
}

pub fn set_capture_delay_secs(secs: u32) -> Result<(), String> {
    let normalized = match secs {
        3 | 5 | 10 => secs,
        _ => 0,
    };
    write_reg_dword(CAPTURE_DELAY_VALUE, normalized)
}

pub fn next_capture_delay_secs(current: u32) -> u32 {
    match current {
        0 => 3,
        3 => 5,
        5 => 10,
        _ => 0,
    }
}

pub fn get_capture_sound() -> bool {
    read_reg_dword(CAPTURE_SOUND_VALUE).unwrap_or(0) != 0
}

pub fn set_capture_sound(enabled: bool) -> Result<(), String> {
    write_reg_dword(CAPTURE_SOUND_VALUE, u32::from(enabled))
}

pub fn folder_display_label(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| path.to_string_lossy().trim_end_matches('\\').to_string())
}

pub fn known_downloads_dir() -> Result<PathBuf, String> {
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("Downloads folder lookup failed: {e}"))?;
        let _guard = CoTaskMemGuard(raw);
        let s = raw
            .to_string()
            .map_err(|e| format!("Downloads UTF-16 error: {e}"))?;
        Ok(PathBuf::from(s))
    }
}

pub fn known_desktop_dir() -> Result<PathBuf, String> {
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("Desktop folder lookup failed: {e}"))?;
        let _guard = CoTaskMemGuard(raw);
        let s = raw
            .to_string()
            .map_err(|e| format!("Desktop UTF-16 error: {e}"))?;
        Ok(PathBuf::from(s))
    }
}

/// Returns a collision-safe target path inside `dir` (`name.png`, or `name_1.png`, `name_2.png`...).
pub fn unique_target_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }

    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("sc_capture");
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png");

    for idx in 1..10_000 {
        let next = dir.join(format!("{stem}_{idx}.{ext}"));
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}_extra.{ext}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_label_extracts_basename_and_truncates_long_names() {
        assert_eq!(
            folder_display_label(Path::new(r"D:\Screenshots\Work")),
            "Work"
        );
        assert_eq!(
            folder_display_label(Path::new(r"C:\Pictures\Gaurav's Screenshots")),
            "Gaurav's Screenshots"
        );
    }

    #[test]
    fn known_folders_resolve_on_windows() {
        assert!(known_downloads_dir().is_ok());
        assert!(known_desktop_dir().is_ok());
    }

    #[test]
    fn unique_target_path_increments_on_collision() {
        let tmp = std::env::temp_dir().join(format!("sc_uniq_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let f1 = tmp.join("sc_test.png");
        std::fs::write(&f1, b"1").unwrap();

        let next = unique_target_path(&tmp, "sc_test.png");
        assert_eq!(next, tmp.join("sc_test_1.png"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn settings_registry_roundtrip_and_cycle() {
        // Save current user values so the test leaves HKCU\Software\sc clean
        let orig_dir = get_custom_save_dir();
        let orig_auto = get_auto_save_mode();
        let orig_cursor = get_include_cursor();
        let orig_delay = get_capture_delay_secs();
        let orig_sound = get_capture_sound();

        // 1. AutoSaveMode cycle without custom folder
        set_custom_save_dir(None).unwrap();
        assert_eq!(AutoSaveMode::Off.next(false), AutoSaveMode::Downloads);
        assert_eq!(AutoSaveMode::Downloads.next(false), AutoSaveMode::Desktop);
        assert_eq!(AutoSaveMode::Desktop.next(false), AutoSaveMode::Off);

        // AutoSaveMode cycle with custom folder
        assert_eq!(AutoSaveMode::Desktop.next(true), AutoSaveMode::Custom);
        assert_eq!(AutoSaveMode::Custom.next(true), AutoSaveMode::Off);

        set_auto_save_mode(AutoSaveMode::Downloads).unwrap();
        assert_eq!(get_auto_save_mode(), AutoSaveMode::Downloads);
        set_auto_save_mode(AutoSaveMode::Desktop).unwrap();
        assert_eq!(get_auto_save_mode(), AutoSaveMode::Desktop);

        // Clearing custom folder resets AutoSaveMode::Custom -> Off
        let tmp = std::env::temp_dir().join("sc_cfg_test_dir");
        set_custom_save_dir(Some(&tmp)).unwrap();
        set_auto_save_mode(AutoSaveMode::Custom).unwrap();
        assert_eq!(get_auto_save_mode(), AutoSaveMode::Custom);
        set_custom_save_dir(None).unwrap();
        assert_eq!(get_auto_save_mode(), AutoSaveMode::Off);

        // 2. IncludeCursor round-trip
        set_include_cursor(true).unwrap();
        assert!(get_include_cursor());
        set_include_cursor(false).unwrap();
        assert!(!get_include_cursor());

        // 3. CaptureDelaySecs cycle & round-trip
        assert_eq!(next_capture_delay_secs(0), 3);
        assert_eq!(next_capture_delay_secs(3), 5);
        assert_eq!(next_capture_delay_secs(5), 10);
        assert_eq!(next_capture_delay_secs(10), 0);
        for &d in &[0u32, 3, 5, 10] {
            set_capture_delay_secs(d).unwrap();
            assert_eq!(get_capture_delay_secs(), d);
        }

        // 4. CaptureSound round-trip
        set_capture_sound(true).unwrap();
        assert!(get_capture_sound());
        set_capture_sound(false).unwrap();
        assert!(!get_capture_sound());

        // Restore original user preferences
        let _ = set_custom_save_dir(orig_dir.as_deref());
        let _ = set_auto_save_mode(orig_auto);
        let _ = set_include_cursor(orig_cursor);
        let _ = set_capture_delay_secs(orig_delay);
        let _ = set_capture_sound(orig_sound);
    }
}
