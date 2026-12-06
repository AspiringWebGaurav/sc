use std::mem::size_of;
use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{BITMAPV5HEADER, BI_BITFIELDS};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber,
    OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND};
use windows::Win32::System::Ole::CF_DIBV5;
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

const LCS_SRGB: u32 = 0x7352_4742;
const LCS_GM_IMAGES: u32 = 4;

use crate::state::CapturedFrame;

const CLIPBOARD_MAX_ATTEMPTS: usize = 5;
const CLIPBOARD_RETRY_MS: u64 = 15;

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct HGlobalGuard(Option<HGLOBAL>);
impl HGlobalGuard {
    fn disarm(&mut self) -> HGLOBAL {
        self.0.take().unwrap()
    }
}
impl Drop for HGlobalGuard {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            unsafe {
                let _ = GlobalFree(h);
            }
        }
    }
}

fn open_clipboard_with_retry(owner: HWND) -> Result<ClipboardGuard, String> {
    for attempt in 0..CLIPBOARD_MAX_ATTEMPTS {
        if unsafe { OpenClipboard(owner) }.is_ok() {
            return Ok(ClipboardGuard);
        }
        if attempt + 1 < CLIPBOARD_MAX_ATTEMPTS {
            std::thread::sleep(Duration::from_millis(CLIPBOARD_RETRY_MS));
        }
    }
    Err("Clipboard is locked by another application".to_string())
}

/// Pushes the captured frame strictly in RAM as bottom-up `CF_DIBV5` AND lossless `"PNG"`
/// so every Windows app (including Chromium/Electron/Discord/Figma) pastes at full native HD resolution.
pub fn push_frame_to_clipboard(frame: &mut CapturedFrame, owner: HWND) -> Result<(), String> {
    // Pre-encode lossless PNG in RAM before acquiring the clipboard lock so lock duration stays <5ms.
    let png_bytes = frame.ensure_png_cached()?.to_vec();

    let _clip = open_clipboard_with_retry(owner)?;

    unsafe {
        EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
    }

    // 1. Push CF_DIBV5 (universal legacy + native Windows compatibility)
    let header_size = size_of::<BITMAPV5HEADER>();
    let stride = (frame.width as usize) * 4;
    let pixel_bytes = stride * (frame.height as usize);
    let total_size = header_size + pixel_bytes;

    let hmem = unsafe {
        GlobalAlloc(GHND, total_size).map_err(|e| format!("GlobalAlloc failed: {e}"))?
    };
    let mut mem_guard = HGlobalGuard(Some(hmem));

    let ptr = unsafe { GlobalLock(hmem) } as *mut u8;
    if ptr.is_null() {
        return Err("GlobalLock failed".to_string());
    }

    let header = BITMAPV5HEADER {
        bV5Size: header_size as u32,
        bV5Width: frame.width as i32,
        bV5Height: frame.height as i32, // bottom-up DIB for maximum app compatibility
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: pixel_bytes as u32,
        bV5XPelsPerMeter: frame.pixels_per_meter,
        bV5YPelsPerMeter: frame.pixels_per_meter,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: LCS_SRGB,
        bV5Intent: LCS_GM_IMAGES,
        ..Default::default()
    };

    unsafe {
        std::ptr::copy_nonoverlapping(
            &header as *const BITMAPV5HEADER as *const u8,
            ptr,
            header_size,
        );

        let dst_pixels = ptr.add(header_size);
        for (dst_row, src_row) in frame.bgra.chunks_exact(stride).rev().enumerate() {
            std::ptr::copy_nonoverlapping(src_row.as_ptr(), dst_pixels.add(dst_row * stride), stride);
        }

        let _ = GlobalUnlock(hmem);
    }

    let hglobal = mem_guard.disarm();
    if unsafe { SetClipboardData(CF_DIBV5.0 as u32, HANDLE(hglobal.0)) }.is_err() {
        let _rearmed = HGlobalGuard(Some(hglobal));
        return Err("SetClipboardData(CF_DIBV5) failed".to_string());
    }

    // 2. Push lossless "PNG" format in RAM for crisp, zero-conversion paste in modern apps
    let png_fmt = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    if png_fmt != 0 {
        if let Ok(hpng) = unsafe { GlobalAlloc(GHND, png_bytes.len()) } {
            let mut png_guard = HGlobalGuard(Some(hpng));
            let pptr = unsafe { GlobalLock(hpng) } as *mut u8;
            if !pptr.is_null() {
                unsafe {
                    std::ptr::copy_nonoverlapping(png_bytes.as_ptr(), pptr, png_bytes.len());
                    let _ = GlobalUnlock(hpng);
                }
                let hpng_raw = png_guard.disarm();
                if unsafe { SetClipboardData(png_fmt, HANDLE(hpng_raw.0)) }.is_err() {
                    let _rearmed = HGlobalGuard(Some(hpng_raw));
                }
            }
        }
    }

    Ok(())
}

pub fn register_clipboard_listener(hwnd: HWND) -> bool {
    unsafe { AddClipboardFormatListener(hwnd).is_ok() }
}

pub fn unregister_clipboard_listener(hwnd: HWND) {
    unsafe {
        let _ = RemoveClipboardFormatListener(hwnd);
    }
}

pub fn current_clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn should_flush_clipboard(recorded_seq: Option<u32>, current_seq: u32) -> bool {
    matches!(recorded_seq, Some(seq) if seq != 0 && seq == current_seq)
}

/// Empties the Windows Clipboard only if it still holds `sc`'s own unreplaced capture (`recorded_seq`).
pub fn flush_clipboard_if_unchanged(owner: HWND, recorded_seq: Option<u32>) -> bool {
    let now_seq = current_clipboard_sequence();
    if !should_flush_clipboard(recorded_seq, now_seq) {
        return false;
    }
    if let Ok(_clip) = open_clipboard_with_retry(owner) {
        // Re-check inside lock to avoid racing another app's copy
        if current_clipboard_sequence() == now_seq {
            let _ = unsafe { EmptyClipboard() };
            return true;
        }
    }
    false
}

/// Returns freed heap pages from `sc.exe`'s working set back to Windows immediately.
pub fn trim_process_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_guard_only_triggers_when_sequence_matches() {
        assert!(!should_flush_clipboard(None, 42));
        assert!(!should_flush_clipboard(Some(0), 0));
        assert!(!should_flush_clipboard(Some(42), 43));
        assert!(should_flush_clipboard(Some(42), 42));
    }
}
