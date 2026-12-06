use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateBitmap, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    FillRect, FrameRect, GetDC, InvalidateRect, LineTo, MoveToEx, ReleaseDC, SelectObject,
    SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER,
    DT_NOCLIP, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_SEMIBOLD, HBITMAP, HBRUSH, HDC, HFONT,
    HGDIOBJ, HPEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyCursor, DestroyWindow,
    LoadCursorW, PostMessageW, RegisterClassW, SetCursor, SetForegroundWindow, HCURSOR, ICONINFO,
    IDC_CROSS, WA_INACTIVE, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use crate::capture;
use crate::state::{CapturedFrame, RectPx};

/// Posted to `owner_hwnd` when region snip completes:
/// - `wparam = 1`: cropped `CapturedFrame` ready in `take_pending_snip()`
/// - `wparam = 0`: snip cancelled by user
pub const WM_APP_SNIP_DONE: u32 = 0x8026;

static SNIP_CLASS_REGISTERED: OnceLock<()> = OnceLock::new();
static PENDING_SNIP: Mutex<Option<CapturedFrame>> = Mutex::new(None);

thread_local! {
    static SNIP_STATE: RefCell<Option<SnipOverlay>> = const { RefCell::new(None) };
}

pub fn is_active() -> bool {
    SNIP_STATE.with(|s| s.borrow().is_some())
}

/// Cancels any active snip overlay cleanly (e.g. on display change, sleep, or session end).
pub fn cancel_if_active() {
    let active_hwnd = SNIP_STATE.with(|s| s.borrow().as_ref().map(|st| st.hwnd));
    if let Some(hwnd) = active_hwnd {
        finish_snip(hwnd, false);
    }
}

pub fn take_pending_snip() -> Option<CapturedFrame> {
    PENDING_SNIP.lock().ok().and_then(|mut g| g.take())
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

struct DibSurface {
    dc: HDC,
    bmp: HBITMAP,
    prev: HGDIOBJ,
}

impl DibSurface {
    fn from_bgra(
        screen_dc: HDC,
        width: i32,
        height: i32,
        src_bgra: &[u8],
        dimmed: bool,
    ) -> Result<Self, String> {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let bmp = unsafe {
            CreateDIBSection(screen_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
                .map_err(|e| format!("CreateDIBSection(snip) failed: {e}"))?
        };
        if bmp.is_invalid() || bits_ptr.is_null() {
            return Err("CreateDIBSection(snip) returned null".to_string());
        }

        let byte_len = src_bgra.len();
        let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u8, byte_len) };
        if dimmed {
            for (d, s) in dst.chunks_exact_mut(4).zip(src_bgra.chunks_exact(4)) {
                d[0] = ((s[0] as u32 * 132) >> 8) as u8;
                d[1] = ((s[1] as u32 * 132) >> 8) as u8;
                d[2] = ((s[2] as u32 * 132) >> 8) as u8;
                d[3] = 255;
            }
        } else {
            dst.copy_from_slice(src_bgra);
        }

        let dc = unsafe { CreateCompatibleDC(screen_dc) };
        if dc.is_invalid() {
            unsafe {
                let _ = DeleteObject(bmp);
            }
            return Err("CreateCompatibleDC(snip) failed".to_string());
        }
        let prev = unsafe { SelectObject(dc, HGDIOBJ(bmp.0)) };
        Ok(Self { dc, bmp, prev })
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.dc.is_invalid() && !self.prev.is_invalid() {
                let _ = SelectObject(self.dc, self.prev);
            }
            if !self.dc.is_invalid() {
                let _ = DeleteDC(self.dc);
            }
            if !self.bmp.is_invalid() {
                let _ = DeleteObject(self.bmp);
            }
        }
    }
}

struct SnipOverlay {
    hwnd: HWND,
    owner_hwnd: HWND,
    frame: CapturedFrame,
    width: i32,
    height: i32,
    dpi_scale: f32,
    sharp: DibSurface,
    dimmed: DibSurface,
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_prev: HGDIOBJ,
    font_badge: HFONT,
    custom_cursor: HCURSOR,
    dragging: bool,
    anchor: POINT,
    cursor: POINT,
    finished: bool,
}

impl Drop for SnipOverlay {
    fn drop(&mut self) {
        unsafe {
            if !self.back_dc.is_invalid() && !self.back_prev.is_invalid() {
                let _ = SelectObject(self.back_dc, self.back_prev);
            }
            if !self.back_dc.is_invalid() {
                let _ = DeleteDC(self.back_dc);
            }
            if !self.back_bmp.is_invalid() {
                let _ = DeleteObject(self.back_bmp);
            }
            if !self.font_badge.is_invalid() {
                let _ = DeleteObject(self.font_badge);
            }
            if !self.custom_cursor.is_invalid() {
                let _ = DestroyCursor(self.custom_cursor);
            }
        }
    }
}

/// Generates an 8x8-supersampled high-contrast precision crosshair cursor in RAM
/// (bold dark slate outer halo + crisp white inner arms + emerald center target dot)
/// so it never disappears over crowded text or light/dark desktop backgrounds.
fn create_high_contrast_crosshair(dpi_scale: f32) -> HCURSOR {
    let sz = (((38.0 * dpi_scale).round() as i32).clamp(36, 64)) & !1;

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sz,
            biHeight: -sz, // top-down 32bpp premultiplied BGRA
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let color_bmp: HBITMAP = match unsafe {
        CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
    } {
        Ok(b) if !b.is_invalid() && !bits_ptr.is_null() => b,
        _ => return HCURSOR::default(),
    };

    let sample = |nx: f32, ny: f32| -> (f32, f32, f32, f32) {
        let ax = nx.abs();
        let ay = ny.abs();

        // 4 arms with open center gap (0.20..0.90)
        let h_outer = (ax - 0.55).abs() - 0.35;
        let h_outer_y = ay - 0.115;
        let d_h_outer = h_outer.max(h_outer_y);

        let v_outer = (ay - 0.55).abs() - 0.35;
        let v_outer_x = ax - 0.115;
        let d_v_outer = v_outer.max(v_outer_x);

        let d_arms_outer = d_h_outer.min(d_v_outer);

        let h_inner = (ax - 0.55).abs() - 0.31;
        let h_inner_y = ay - 0.055;
        let d_h_inner = h_inner.max(h_inner_y);

        let v_inner = (ay - 0.55).abs() - 0.31;
        let v_inner_x = ax - 0.055;
        let d_v_inner = v_inner.max(v_inner_x);

        let d_arms_inner = d_h_inner.min(d_v_inner);

        // Center target dot
        let dist = nx.hypot(ny);
        let d_dot_outer = dist - 0.125;
        let d_dot_inner = dist - 0.072;

        let aa = 18.0;
        let outer_cov = ((-d_arms_outer.min(d_dot_outer)) * aa + 0.5).clamp(0.0, 1.0);
        if outer_cov <= 0.001 {
            return (0.0, 0.0, 0.0, 0.0);
        }

        let white_cov = ((-d_arms_inner) * aa + 0.5).clamp(0.0, 1.0);
        let dot_cov = ((-d_dot_inner) * aa + 0.5).clamp(0.0, 1.0);

        // Base dark slate (#090D16) halo
        let mut r = 9.0f32;
        let mut g = 13.0f32;
        let mut b = 22.0f32;

        // Crisp pure white (#FFFFFF) cross arms
        r = r * (1.0 - white_cov) + 255.0 * white_cov;
        g = g * (1.0 - white_cov) + 255.0 * white_cov;
        b = b * (1.0 - white_cov) + 255.0 * white_cov;

        // Emerald (#10B981) center precision dot
        r = r * (1.0 - dot_cov) + 16.0 * dot_cov;
        g = g * (1.0 - dot_cov) + 185.0 * dot_cov;
        b = b * (1.0 - dot_cov) + 129.0 * dot_cov;

        (r, g, b, outer_cov)
    };

    let pixels = unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (sz * sz * 4) as usize) };
    let half = (sz as f32) * 0.5;
    for y in 0..sz {
        for x in 0..sz {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;
            for sy in 0..8 {
                for sx in 0..8 {
                    let fx = (x as f32) + (sx as f32 + 0.5) / 8.0;
                    let fy = (y as f32) + (sy as f32 + 0.5) / 8.0;
                    let nx = (fx - half) / half;
                    let ny = (fy - half) / half;
                    let (r, g, b, a) = sample(nx, ny);
                    acc_r += r * a;
                    acc_g += g * a;
                    acc_b += b * a;
                    acc_a += a;
                }
            }
            let a = (acc_a / 64.0).clamp(0.0, 1.0);
            let idx = ((y * sz + x) * 4) as usize;
            pixels[idx] = (acc_b / 64.0).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = (acc_g / 64.0).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = (acc_r / 64.0).round().clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    let mask_stride = (((sz + 15) / 16) * 2) as usize;
    let mask_bytes = vec![0u8; mask_stride * (sz as usize)];
    let mask_bmp = unsafe { CreateBitmap(sz, sz, 1, 1, Some(mask_bytes.as_ptr() as *const c_void)) };
    if mask_bmp.is_invalid() {
        unsafe {
            let _ = DeleteObject(color_bmp);
        }
        return HCURSOR::default();
    }

    let ii = ICONINFO {
        fIcon: false.into(),
        xHotspot: (sz / 2) as u32,
        yHotspot: (sz / 2) as u32,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let hicon = unsafe { CreateIconIndirect(&ii).unwrap_or_default() };
    unsafe {
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
    }
    HCURSOR(hicon.0)
}

fn clamp_point(pt: POINT, w: i32, h: i32) -> POINT {
    POINT {
        x: pt.x.clamp(0, w),
        y: pt.y.clamp(0, h),
    }
}

fn normalized_rect(a: POINT, b: POINT, w: i32, h: i32) -> RECT {
    let x1 = a.x.min(b.x).clamp(0, w);
    let y1 = a.y.min(b.y).clamp(0, h);
    let x2 = a.x.max(b.x).clamp(0, w);
    let y2 = a.y.max(b.y).clamp(0, h);
    RECT {
        left: x1,
        top: y1,
        right: x2,
        bottom: y2,
    }
}

fn draw_pill(dc: HDC, font: HFONT, rect: RECT, bg: COLORREF, border: COLORREF, fg: COLORREF, text: &str) {
    unsafe {
        let br: HBRUSH = CreateSolidBrush(bg);
        let _ = FillRect(dc, &rect, br);
        let _ = DeleteObject(br);

        let bdr_br: HBRUSH = CreateSolidBrush(border);
        let _ = FrameRect(dc, &rect, bdr_br);
        let _ = DeleteObject(bdr_br);

        let prev_font = SelectObject(dc, HGDIOBJ(font.0));
        let _ = SetBkMode(dc, TRANSPARENT);
        let _ = SetTextColor(dc, fg);
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut r = rect;
        let _ = DrawTextW(dc, &mut wide, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        let _ = SelectObject(dc, prev_font);
    }
}

fn measure_text_width(dc: HDC, font: HFONT, text: &str) -> i32 {
    unsafe {
        let prev = SelectObject(dc, HGDIOBJ(font.0));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let _ = DrawTextW(dc, &mut wide, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOCLIP);
        let _ = SelectObject(dc, prev);
        r.right - r.left
    }
}

impl SnipOverlay {
    fn s(&self, logical_px: f32) -> i32 {
        (logical_px * self.dpi_scale).round().max(1.0) as i32
    }

    fn paint(&self, hdc: HDC) {
        unsafe {
            let _ = BitBlt(
                self.back_dc,
                0,
                0,
                self.width,
                self.height,
                self.dimmed.dc,
                0,
                0,
                SRCCOPY,
            );

            let sel = normalized_rect(self.anchor, self.cursor, self.width, self.height);
            let sel_w = sel.right - sel.left;
            let sel_h = sel.bottom - sel.top;

            if self.dragging && sel_w > 0 && sel_h > 0 {
                // Restore full-brightness original pixels inside the selection rectangle.
                let _ = BitBlt(
                    self.back_dc,
                    sel.left,
                    sel.top,
                    sel_w,
                    sel_h,
                    self.sharp.dc,
                    sel.left,
                    sel.top,
                    SRCCOPY,
                );

                // Crisp 1px outer emerald border + 1px inner white contrast hairline.
                let outer_pen: HPEN = CreatePen(PS_SOLID, 1, rgb(16, 185, 129));
                let prev_pen = SelectObject(self.back_dc, HGDIOBJ(outer_pen.0));
                let _ = MoveToEx(self.back_dc, sel.left, sel.top, None);
                let _ = LineTo(self.back_dc, sel.right - 1, sel.top);
                let _ = LineTo(self.back_dc, sel.right - 1, sel.bottom - 1);
                let _ = LineTo(self.back_dc, sel.left, sel.bottom - 1);
                let _ = LineTo(self.back_dc, sel.left, sel.top);
                let _ = SelectObject(self.back_dc, prev_pen);
                let _ = DeleteObject(outer_pen);

                if sel_w >= 4 && sel_h >= 4 {
                    let inner_pen: HPEN = CreatePen(PS_SOLID, 1, rgb(255, 255, 255));
                    let prev_pen2 = SelectObject(self.back_dc, HGDIOBJ(inner_pen.0));
                    let _ = MoveToEx(self.back_dc, sel.left + 1, sel.top + 1, None);
                    let _ = LineTo(self.back_dc, sel.right - 2, sel.top + 1);
                    let _ = LineTo(self.back_dc, sel.right - 2, sel.bottom - 2);
                    let _ = LineTo(self.back_dc, sel.left + 1, sel.bottom - 2);
                    let _ = LineTo(self.back_dc, sel.left + 1, sel.top + 1);
                    let _ = SelectObject(self.back_dc, prev_pen2);
                    let _ = DeleteObject(inner_pen);
                }

                // Live pixel dimensions pill (e.g. "840 × 420")
                let label = format!("{sel_w} × {sel_h}");
                let pill_w = measure_text_width(self.back_dc, self.font_badge, &label) + self.s(18.0);
                let pill_h = self.s(24.0);
                let margin = self.s(8.0);

                let mut px = (sel.right - pill_w).max(sel.left);
                if px + pill_w > self.width - margin {
                    px = (self.width - margin - pill_w).max(margin);
                }
                let mut py = sel.bottom + self.s(6.0);
                if py + pill_h > self.height - margin {
                    py = (sel.top - pill_h - self.s(6.0)).max(margin);
                }

                draw_pill(
                    self.back_dc,
                    self.font_badge,
                    RECT {
                        left: px,
                        top: py,
                        right: px + pill_w,
                        bottom: py + pill_h,
                    },
                    rgb(15, 23, 42),
                    rgb(51, 65, 85),
                    rgb(248, 250, 252),
                    &label,
                );
            } else if !self.dragging {
                let hint = "Drag to snip area  ·  Esc or Right-Click to cancel";
                let pill_w = measure_text_width(self.back_dc, self.font_badge, hint) + self.s(26.0);
                let pill_h = self.s(30.0);
                let px = (self.width - pill_w) / 2;
                let py = self.s(22.0);
                draw_pill(
                    self.back_dc,
                    self.font_badge,
                    RECT {
                        left: px,
                        top: py,
                        right: px + pill_w,
                        bottom: py + pill_h,
                    },
                    rgb(15, 23, 42),
                    rgb(51, 65, 85),
                    rgb(248, 250, 252),
                    hint,
                );
            }

            let _ = BitBlt(hdc, 0, 0, self.width, self.height, self.back_dc, 0, 0, SRCCOPY);
        }
    }
}

fn ensure_class_registered() -> Result<(), String> {
    if SNIP_CLASS_REGISTERED.get().is_some() {
        return Ok(());
    }
    let hinst = unsafe {
        GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW(snip) failed: {e}"))?
    };
    let cursor = unsafe { LoadCursorW(None, IDC_CROSS).unwrap_or_default() };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(snip_wnd_proc),
        hInstance: hinst.into(),
        hCursor: cursor,
        lpszClassName: w!("sc_snip_overlay"),
        ..Default::default()
    };
    let atom = unsafe { RegisterClassW(&wc) };
    if atom == 0 {
        return Err("RegisterClassW(sc_snip_overlay) failed".to_string());
    }
    let _ = SNIP_CLASS_REGISTERED.set(());
    Ok(())
}

/// Captures a freeze-frame of the active monitor under the cursor and opens the
/// zero-flicker rectangle snip overlay. Sends `WM_APP_SNIP_DONE` to `owner_hwnd`.
pub fn start_region_snip(owner_hwnd: HWND) -> Result<(), String> {
    if is_active() {
        return Ok(());
    }
    ensure_class_registered()?;

    let (frame, mon_rect): (CapturedFrame, RectPx) = capture::capture_active_monitor_with_bounds()?;
    let w = (mon_rect.right - mon_rect.left).max(1);
    let h = (mon_rect.bottom - mon_rect.top).max(1);
    let dpi_scale = ((frame.pixels_per_meter as f32) / (96.0 * 39.3701)).clamp(1.0, 4.0);

    let screen_dc = unsafe { GetDC(HWND::default()) };
    if screen_dc.is_invalid() {
        return Err("GetDC(NULL) failed for snip overlay".to_string());
    }

    let sharp = DibSurface::from_bgra(screen_dc, w, h, &frame.bgra, false);
    let dimmed = DibSurface::from_bgra(screen_dc, w, h, &frame.bgra, true);
    let back_dc = unsafe { CreateCompatibleDC(screen_dc) };
    let back_bmp = unsafe { CreateCompatibleBitmap(screen_dc, w, h) };
    unsafe {
        let _ = ReleaseDC(HWND::default(), screen_dc);
    }

    let sharp = sharp?;
    let dimmed = dimmed?;
    if back_dc.is_invalid() || back_bmp.is_invalid() {
        unsafe {
            if !back_dc.is_invalid() {
                let _ = DeleteDC(back_dc);
            }
            if !back_bmp.is_invalid() {
                let _ = DeleteObject(back_bmp);
            }
        }
        return Err("Failed to create backbuffer for snip overlay".to_string());
    }
    let back_prev = unsafe { SelectObject(back_dc, HGDIOBJ(back_bmp.0)) };

    let font_px = -((12.5 * dpi_scale).round().max(11.0) as i32);
    let font_badge = unsafe {
        CreateFontW(
            font_px,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        )
    };

    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("sc_snip_overlay"),
            w!("sc Snip"),
            WS_POPUP | WS_VISIBLE,
            mon_rect.left,
            mon_rect.top,
            w,
            h,
            None,
            None,
            hinst,
            None,
        )
        .map_err(|e| format!("CreateWindowExW(snip) failed: {e}"))?
    };

    let _ = capture::exclude_window_from_capture(hwnd);

    let custom_cursor = create_high_contrast_crosshair(dpi_scale);

    SNIP_STATE.with(|cell| {
        *cell.borrow_mut() = Some(SnipOverlay {
            hwnd,
            owner_hwnd,
            frame,
            width: w,
            height: h,
            dpi_scale,
            sharp,
            dimmed,
            back_dc,
            back_bmp,
            back_prev,
            font_badge,
            custom_cursor,
            dragging: false,
            anchor: POINT { x: 0, y: 0 },
            cursor: POINT { x: 0, y: 0 },
            finished: false,
        });
    });

    unsafe {
        if !custom_cursor.is_invalid() {
            let _ = SetCursor(custom_cursor);
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
    Ok(())
}

fn finish_snip(hwnd: HWND, confirm: bool) {
    let result = SNIP_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let mut st = borrow.take()?;
        if st.finished {
            return None;
        }
        st.finished = true;

        let cropped = if confirm && st.dragging {
            let sel = normalized_rect(st.anchor, st.cursor, st.width, st.height);
            let sw = sel.right - sel.left;
            let sh = sel.bottom - sel.top;
            if sw >= 4 && sh >= 4 {
                st.frame
                    .crop(sel.left as u32, sel.top as u32, sw as u32, sh as u32)
                    .ok()
            } else {
                None
            }
        } else {
            None
        };

        Some((st.owner_hwnd, cropped))
    });

    unsafe {
        let _ = ReleaseCapture();
        let _ = DestroyWindow(hwnd);
    }

    if let Some((owner_hwnd, cropped)) = result {
        if let Some(frame) = cropped {
            if let Ok(mut g) = PENDING_SNIP.lock() {
                *g = Some(frame);
            }
            unsafe {
                let _ = PostMessageW(owner_hwnd, WM_APP_SNIP_DONE, WPARAM(1), LPARAM(0));
            }
        } else {
            unsafe {
                let _ = PostMessageW(owner_hwnd, WM_APP_SNIP_DONE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

unsafe extern "system" fn snip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            let handled = SNIP_STATE.with(|cell| {
                if let Some(st) = cell.borrow().as_ref() {
                    if !st.custom_cursor.is_invalid() {
                        let _ = SetCursor(st.custom_cursor);
                        return true;
                    }
                }
                false
            });
            if handled {
                LRESULT(1)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            SNIP_STATE.with(|cell| {
                if let Some(st) = cell.borrow().as_ref() {
                    st.paint(hdc);
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            SNIP_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let clamped = clamp_point(pt, st.width, st.height);
                    st.dragging = true;
                    st.anchor = clamped;
                    st.cursor = clamped;
                }
            });
            let _ = SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let needs_paint = SNIP_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.dragging {
                        st.cursor = clamp_point(pt, st.width, st.height);
                        return true;
                    }
                }
                false
            });
            if needs_paint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            finish_snip(hwnd, true);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            finish_snip(hwnd, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                finish_snip(hwnd, false);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                finish_snip(hwnd, false);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
