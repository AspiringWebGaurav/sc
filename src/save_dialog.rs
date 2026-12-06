use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileSaveDialog, IFileSaveDialog, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_STRICTFILETYPES,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::config;
use crate::state::CapturedFrame;

pub const WM_APP_SAVE_DONE: u32 = 0x8000 + 21;

struct CoUninitGuard;
impl Drop for CoUninitGuard {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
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

fn pick_save_path(default_name: &str) -> Result<Option<PathBuf>, String> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok()
            .map_err(|e| format!("CoInitializeEx failed: {e}"))?;
    }
    let _co_guard = CoUninitGuard;

    let dialog: IFileSaveDialog = unsafe {
        CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL)
            .map_err(|e| format!("CoCreateInstance(FileSaveDialog) failed: {e}"))?
    };

    let filters = [COMDLG_FILTERSPEC {
        pszName: w!("PNG Image (*.png)"),
        pszSpec: w!("*.png"),
    }];

    let wide_name = to_wide_null(default_name);

    unsafe {
        dialog
            .SetFileTypes(&filters)
            .map_err(|e| format!("SetFileTypes failed: {e}"))?;
        dialog
            .SetFileTypeIndex(1)
            .map_err(|e| format!("SetFileTypeIndex failed: {e}"))?;
        dialog
            .SetDefaultExtension(w!("png"))
            .map_err(|e| format!("SetDefaultExtension failed: {e}"))?;
        dialog
            .SetFileName(PCWSTR(wide_name.as_ptr()))
            .map_err(|e| format!("SetFileName failed: {e}"))?;
        dialog
            .SetTitle(w!("Save Screen Capture"))
            .map_err(|e| format!("SetTitle failed: {e}"))?;

        let opts = dialog
            .GetOptions()
            .map_err(|e| format!("GetOptions failed: {e}"))?;
        dialog
            .SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST | FOS_STRICTFILETYPES)
            .map_err(|e| format!("SetOptions failed: {e}"))?;

        if let Err(err) = dialog.Show(HWND::default()) {
            // HRESULT 0x800704C7 == ERROR_CANCELLED
            if err.code().0 as u32 == 0x8007_04C7 {
                return Ok(None);
            }
            return Err(format!("Save dialog error: {err}"));
        }

        let item = dialog
            .GetResult()
            .map_err(|e| format!("GetResult failed: {e}"))?;
        let raw_path = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|e| format!("GetDisplayName failed: {e}"))?;
        let _mem_guard = CoTaskMemGuard(raw_path);

        let path_str = raw_path
            .to_string()
            .map_err(|e| format!("Path UTF-16 conversion failed: {e}"))?;
        Ok(Some(PathBuf::from(path_str)))
    }
}

fn classify_io_error(err: &std::io::Error) -> usize {
    if err.kind() == std::io::ErrorKind::PermissionDenied
        || err.raw_os_error() == Some(5)
    {
        3usize // Permission denied
    } else {
        2usize // Generic save failure
    }
}

/// Launches the native Windows Save As dialog on a dedicated STA thread so the main app loop
/// never blocks. Only encodes and writes to disk if the user confirms a file path.
pub fn spawn_save_dialog(frame: Arc<CapturedFrame>, notify_hwnd_raw: isize) {
    std::thread::spawn(move || {
        let default_name = frame.default_filename();
        let saved_ok = match pick_save_path(&default_name) {
            Ok(Some(path)) => match frame.encode_png_in_memory() {
                Ok(png_bytes) => match std::fs::write(&path, &png_bytes) {
                    Ok(()) => {
                        #[cfg(debug_assertions)]
                        println!("[sc] Saved capture to {}", path.display());
                        1usize
                    }
                    Err(e) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[sc] Failed writing file: {e}");
                        classify_io_error(&e)
                    }
                },
                Err(e) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[sc] PNG encode error: {e}");
                    let _ = e;
                    2usize
                }
            },
            Ok(None) => {
                #[cfg(debug_assertions)]
                println!("[sc] Save cancelled — 0 bytes written to disk.");
                0usize
            }
            Err(e) => {
                #[cfg(debug_assertions)]
                eprintln!("[sc] Save dialog failed: {e}");
                let _ = e;
                2usize
            }
        };

        let hwnd = HWND(notify_hwnd_raw as *mut _);
        unsafe {
            let _ = PostMessageW(hwnd, WM_APP_SAVE_DONE, WPARAM(saved_ok), LPARAM(0));
        }
    });
}

/// Silently writes the in-RAM PNG directly to `target_dir` on a background thread without
/// dismissing the active toast. Posts `WM_APP_SAVE_DONE` only on failure so errors surface cleanly.
pub fn spawn_auto_save(frame: Arc<CapturedFrame>, target_dir: PathBuf, notify_hwnd_raw: isize) {
    std::thread::spawn(move || {
        let err_code = if let Err(e) = std::fs::create_dir_all(&target_dir) {
            #[cfg(debug_assertions)]
            eprintln!("[sc] Auto-save folder error ({}): {e}", target_dir.display());
            Some(classify_io_error(&e))
        } else {
            let dest = config::unique_target_path(&target_dir, &frame.default_filename());
            match frame.encode_png_in_memory() {
                Ok(png_bytes) => match std::fs::write(&dest, &png_bytes) {
                    Ok(()) => {
                        #[cfg(debug_assertions)]
                        println!("[sc] Auto-saved capture to {}", dest.display());
                        None
                    }
                    Err(e) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[sc] Auto-save failed: {e}");
                        Some(classify_io_error(&e))
                    }
                },
                Err(e) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[sc] Auto-save PNG encode error: {e}");
                    let _ = e;
                    Some(2usize)
                }
            }
        };

        if let Some(code) = err_code {
            let hwnd = HWND(notify_hwnd_raw as *mut _);
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_SAVE_DONE, WPARAM(code), LPARAM(0));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{RectPx, TimestampParts};

    #[test]
    fn spawn_auto_save_writes_valid_png_to_target_dir() {
        let tmp = std::env::temp_dir().join(format!("sc_autosave_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let frame = Arc::new(CapturedFrame {
            width: 2,
            height: 2,
            pixels_per_meter: 3780,
            bgra: vec![
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
            ],
            png_cache: None,
            spill_file: None,
            monitor_work_area: RectPx {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            captured_at: TimestampParts {
                year: 2026,
                month: 12,
                day: 4,
                hour: 20,
                minute: 45,
                second: 0,
            },
        });

        let expected = tmp.join(frame.default_filename());
        spawn_auto_save(frame, tmp.clone(), 0);

        for _ in 0..40 {
            if expected.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }

        assert!(expected.exists(), "Auto-save PNG file was not written");
        let bytes = std::fs::read(&expected).unwrap();
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

/// Writes the in-RAM PNG directly to `target_dir` on a background thread with collision-safe
/// filename incrementing (`_1`, `_2`, ...) and zero UI blocking.
pub fn spawn_direct_save(frame: Arc<CapturedFrame>, target_dir: PathBuf, notify_hwnd_raw: isize) {
    std::thread::spawn(move || {
        let saved_ok = if let Err(e) = std::fs::create_dir_all(&target_dir) {
            #[cfg(debug_assertions)]
            eprintln!("[sc] Target folder error ({}): {e}", target_dir.display());
            classify_io_error(&e)
        } else {
            let dest = config::unique_target_path(&target_dir, &frame.default_filename());
            match frame.encode_png_in_memory() {
                Ok(png_bytes) => match std::fs::write(&dest, &png_bytes) {
                    Ok(()) => {
                        #[cfg(debug_assertions)]
                        println!("[sc] Saved capture to {}", dest.display());
                        1usize
                    }
                    Err(e) => {
                        #[cfg(debug_assertions)]
                        eprintln!("[sc] Direct save failed: {e}");
                        classify_io_error(&e)
                    }
                },
                Err(e) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[sc] PNG encode error: {e}");
                    let _ = e;
                    2usize
                }
            }
        };

        let hwnd = HWND(notify_hwnd_raw as *mut _);
        unsafe {
            let _ = PostMessageW(hwnd, WM_APP_SAVE_DONE, WPARAM(saved_ok), LPARAM(0));
        }
    });
}
