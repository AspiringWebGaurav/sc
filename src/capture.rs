use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetDeviceCaps,
    GetMonitorInfoW, MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, LOGPIXELSX, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY, SRCCOPY,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetCursorPos, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL,
    ICONINFO,
};
#[cfg(not(debug_assertions))]
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR,
};

use crate::state::{CapturedFrame, RectPx, TimestampParts};

struct ThreadDpiGuard(DPI_AWARENESS_CONTEXT);
impl Drop for ThreadDpiGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

struct ScreenDcGuard(HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseDC(HWND::default(), self.0);
            }
        }
    }
}

struct MemDcGuard(HDC);
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

struct SelectGuard {
    dc: HDC,
    prev: HGDIOBJ,
}
impl Drop for SelectGuard {
    fn drop(&mut self) {
        if !self.dc.is_invalid() && !self.prev.is_invalid() {
            unsafe {
                let _ = SelectObject(self.dc, self.prev);
            }
        }
    }
}

fn current_local_timestamp() -> TimestampParts {
    let st = unsafe { GetLocalTime() };
    TimestampParts {
        year: st.wYear,
        month: st.wMonth,
        day: st.wDay,
        hour: st.wHour,
        minute: st.wMinute,
        second: st.wSecond,
    }
}

pub fn normalize_bgra_alpha_inplace(bgra: &mut [u8]) {
    for px in bgra.chunks_exact_mut(4) {
        px[3] = 0xFF;
    }
}

/// Captures the monitor currently containing the mouse cursor (with Primary Monitor fallback)
/// strictly in RAM at full native physical resolution across any DPI/multi-monitor setup.
pub fn capture_active_monitor() -> Result<CapturedFrame, String> {
    capture_active_monitor_with_bounds().map(|(frame, _)| frame)
}

/// Captures the active monitor and also returns its full physical monitor rectangle (`rcMonitor`).
pub fn capture_active_monitor_with_bounds() -> Result<(CapturedFrame, RectPx), String> {
    // Enforce Per-Monitor DPI v2 on the calling thread so coordinates and BitBlt are always 1:1 physical pixels.
    let prev_dpi_ctx = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let _dpi_guard = ThreadDpiGuard(prev_dpi_ctx);

    let mut cursor = POINT { x: 0, y: 0 };
    unsafe {
        if GetCursorPos(&mut cursor).is_err() {
            cursor = POINT { x: 0, y: 0 };
        }
    }

    let hmon = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY) };
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { !GetMonitorInfoW(hmon, &mut mi).as_bool() } {
        return Err("GetMonitorInfoW failed".to_string());
    }

    let mon_rect = mi.rcMonitor;
    let width = (mon_rect.right - mon_rect.left).max(1);
    let height = (mon_rect.bottom - mon_rect.top).max(1);

    let screen_dc = ScreenDcGuard(unsafe { GetDC(HWND::default()) });
    if screen_dc.0.is_invalid() {
        return Err("GetDC(NULL) returned invalid handle".to_string());
    }

    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_err() {
        let caps_dpi = unsafe { GetDeviceCaps(screen_dc.0, LOGPIXELSX) };
        if caps_dpi > 0 {
            dpi_x = caps_dpi as u32;
        }
    }
    let pixels_per_meter = ((dpi_x.max(72) as f64) * 39.3701).round() as i32;

    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_invalid() {
        return Err("CreateCompatibleDC failed".to_string());
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbitmap = BitmapGuard(unsafe {
        CreateDIBSection(mem_dc.0, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
            .map_err(|e| format!("CreateDIBSection failed: {e}"))?
    });

    if bits_ptr.is_null() {
        return Err("CreateDIBSection returned null pixel pointer".to_string());
    }

    let prev = unsafe { SelectObject(mem_dc.0, hbitmap.0) };
    if prev.is_invalid() {
        return Err("SelectObject failed".to_string());
    }
    let _select_guard = SelectGuard {
        dc: mem_dc.0,
        prev,
    };

    unsafe {
        let captureblt_res = BitBlt(
            mem_dc.0,
            0,
            0,
            width,
            height,
            screen_dc.0,
            mon_rect.left,
            mon_rect.top,
            SRCCOPY | CAPTUREBLT,
        );
        if let Err(first_err) = captureblt_res {
            // Failsafe: if a protected/layered window rejects CAPTUREBLT, fall back to plain SRCCOPY.
            BitBlt(
                mem_dc.0,
                0,
                0,
                width,
                height,
                screen_dc.0,
                mon_rect.left,
                mon_rect.top,
                SRCCOPY,
            )
            .map_err(|_| format!("BitBlt failed: {first_err}"))?;
        }

        if crate::config::get_include_cursor() {
            let mut ci = CURSORINFO {
                cbSize: size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_ok()
                && (ci.flags.0 & CURSOR_SHOWING.0) != 0
                && !ci.hCursor.is_invalid()
            {
                let mut ii = ICONINFO::default();
                let mut draw_x = ci.ptScreenPos.x - mon_rect.left;
                let mut draw_y = ci.ptScreenPos.y - mon_rect.top;
                if GetIconInfo(ci.hCursor, &mut ii).is_ok() {
                    draw_x -= ii.xHotspot as i32;
                    draw_y -= ii.yHotspot as i32;
                    if !ii.hbmMask.is_invalid() {
                        let _ = DeleteObject(ii.hbmMask);
                    }
                    if !ii.hbmColor.is_invalid() {
                        let _ = DeleteObject(ii.hbmColor);
                    }
                }
                let _ = DrawIconEx(
                    mem_dc.0,
                    draw_x,
                    draw_y,
                    ci.hCursor,
                    0,
                    0,
                    0,
                    None,
                    DI_NORMAL,
                );
            }
        }
    }

    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Captured frame size overflow".to_string())?;

    let mut bgra = vec![0u8; byte_len];
    unsafe {
        std::ptr::copy_nonoverlapping(bits_ptr as *const u8, bgra.as_mut_ptr(), byte_len);
    }

    // Ensure opaque alpha across all pixels so DIBV5/PNG renders cleanly in every target app.
    normalize_bgra_alpha_inplace(&mut bgra);

    let frame = CapturedFrame {
        width: width as u32,
        height: height as u32,
        pixels_per_meter,
        bgra,
        png_cache: None,
        spill_file: None,
        monitor_work_area: RectPx {
            left: mi.rcWork.left,
            top: mi.rcWork.top,
            right: mi.rcWork.right,
            bottom: mi.rcWork.bottom,
        },
        captured_at: current_local_timestamp(),
    };
    let bounds = RectPx {
        left: mon_rect.left,
        top: mon_rect.top,
        right: mon_rect.right,
        bottom: mon_rect.bottom,
    };
    Ok((frame, bounds))
}

pub fn monitor_work_area_near(x: i32, y: i32) -> RectPx {
    let pt = POINT { x, y };
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return RectPx {
                left: mi.rcWork.left,
                top: mi.rcWork.top,
                right: mi.rcWork.right,
                bottom: mi.rcWork.bottom,
            };
        }
    }
    RectPx {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    }
}

/// Returns the work area (`rcWork`) of the monitor under the cursor, falling back to primary
/// screen bounds so error/status modals always anchor cleanly even if `BitBlt` is blocked.
pub fn active_monitor_work_area() -> RectPx {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    monitor_work_area_near(pt.x, pt.y)
}

/// Excludes `hwnd` from screen sharing & capture APIs (Zoom, Google Meet, Teams, OBS, BitBlt,
/// Desktop Duplication) in **production builds** so the user sees it locally while meeting
/// viewers never see it. Disabled in `debug_assertions` dev builds so UI/modals can be captured.
pub fn exclude_window_from_capture(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    #[cfg(debug_assertions)]
    {
        false
    }
    #[cfg(not(debug_assertions))]
    unsafe {
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok() {
            return true;
        }
        SetWindowDisplayAffinity(hwnd, WDA_MONITOR).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_bgra_sets_alpha_opaque_without_changing_rgb() {
        let mut buf = vec![10, 20, 30, 0, 40, 50, 60, 128];
        normalize_bgra_alpha_inplace(&mut buf);
        assert_eq!(buf, vec![10, 20, 30, 255, 40, 50, 60, 255]);
    }

    #[test]
    fn live_capture_active_monitor_or_headless_boundary() {
        match capture_active_monitor() {
            Ok(frame) => {
                assert!(frame.width > 0);
                assert!(frame.height > 0);
                assert_eq!(frame.bgra.len(), (frame.width * frame.height * 4) as usize);
                assert_eq!(frame.bgra[3], 0xFF);
            }
            Err(err) => {
                // Non-interactive/sandboxed sessions deny desktop BitBlt (ERROR_ACCESS_DENIED / ERROR_INVALID_HANDLE).
                assert!(
                    err.contains("Access is denied") || err.contains("handle is invalid"),
                    "Unexpected capture error: {err}"
                );
            }
        }
    }

    #[test]
    fn live_capture_with_include_cursor_enabled_succeeds() {
        let orig = crate::config::get_include_cursor();
        let _ = crate::config::set_include_cursor(true);
        let res = capture_active_monitor();
        let _ = crate::config::set_include_cursor(orig);
        match res {
            Ok(frame) => {
                assert!(frame.width > 0);
                assert!(frame.height > 0);
                assert_eq!(frame.bgra.len(), (frame.width * frame.height * 4) as usize);
                assert_eq!(frame.bgra[3], 0xFF);
            }
            Err(err) => {
                assert!(
                    err.contains("Access is denied") || err.contains("handle is invalid"),
                    "Unexpected capture error: {err}"
                );
            }
        }
    }

    #[test]
    fn exclude_window_from_capture_sets_display_affinity() {
        use windows::core::w;
        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowDisplayAffinity,
            RegisterClassW, CW_USEDEFAULT, WINDOW_EX_STYLE, WNDCLASSW, WS_POPUP,
        };

        unsafe extern "system" fn test_wnd_proc(
            h: HWND,
            m: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> LRESULT {
            unsafe { DefWindowProcW(h, m, w, l) }
        }

        let hinst = unsafe { GetModuleHandleW(None) }.unwrap();
        let cls = w!("SC_TestAffinityClass");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(test_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                cls,
                w!(""),
                WS_POPUP,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                16,
                16,
                None,
                None,
                hinst,
                None,
            )
        }
        .unwrap();

        let applied = exclude_window_from_capture(hwnd);
        let mut affinity: u32 = 0;
        let ok = unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity).is_ok() };
        assert!(ok);
        #[cfg(debug_assertions)]
        {
            assert!(!applied);
            assert_eq!(affinity, 0);
        }
        #[cfg(not(debug_assertions))]
        {
            assert!(applied);
            assert!(
                affinity == WDA_EXCLUDEFROMCAPTURE.0 || affinity == WDA_MONITOR.0,
                "Unexpected display affinity: {affinity}"
            );
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
