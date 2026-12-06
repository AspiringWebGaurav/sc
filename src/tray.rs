use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIIF_INFO, NIIF_WARNING, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP,
    NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_NULL,
};

pub const WM_APP_TRAY: u32 = 0x8000 + 10;
pub const IDM_CAPTURE_NOW: usize = 1001;
pub const IDM_EXIT: usize = 1003;
pub const IDM_SETTINGS: usize = 1004;
pub const IDM_SNIP_AREA: usize = 1005;
pub const IDM_OPEN_SAVE_FOLDER: usize = 1006;
pub const IDM_TOGGLE_CURSOR: usize = 1007;
pub const IDM_CYCLE_AUTOSAVE: usize = 1008;
pub const IDM_CYCLE_DELAY: usize = 1009;
pub const IDM_TOGGLE_SOUND: usize = 1010;

fn copy_utf16_into(dst: &mut [u16], text: &str) {
    dst.fill(0);
    for (i, unit) in text.encode_utf16().take(dst.len().saturating_sub(1)).enumerate() {
        dst[i] = unit;
    }
}

/// Axis-aligned box SDF centered at (cx, cy) with half-extents (hx, hy).
fn sd_box_at(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32) -> f32 {
    let dx = (px - cx).abs() - hx;
    let dy = (py - cy).abs() - hy;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.min(dy).min(0.0)
}

/// Generates a crisp 32x32 8x8-supersampled HD brand icon via 32-bit DIBSection (zero .ico files on disk).
/// Locked Option 3 (ScheduleMe Swiss style): Pure #FFFFFF square + #D4D4D8 rim, Slate (#0F172A) corners & Emerald (#10B981) dot.
pub fn create_in_memory_tray_icon() -> Result<HICON, String> {
    const W: i32 = 32;
    const H: i32 = 32;

    let sample = |nx: f32, ny: f32| -> (f32, f32, f32, f32) {
        // Pure #FFFFFF square with crisp #D4D4D8 1px hairline rim
        let max_c = nx.abs().max(ny.abs());
        let on_rim = max_c >= 0.92;
        let mut r = if on_rim { 212.0 } else { 255.0 };
        let mut g = if on_rim { 212.0 } else { 255.0 };
        let mut b = if on_rim { 216.0 } else { 255.0 };

        // Bold Slate-900 (#0F172A) L-corner viewfinder brackets
        let ax = nx.abs();
        let ay = ny.abs();
        let d_h = sd_box_at(ax, ay, 0.37, 0.50, 0.17, 0.065);
        let d_v = sd_box_at(ax, ay, 0.50, 0.37, 0.065, 0.17);
        let d_brackets = d_h.min(d_v);
        let br_cov = ((-d_brackets) * 16.0 + 0.5).clamp(0.0, 1.0);

        r = r * (1.0 - br_cov) + 15.0 * br_cov;
        g = g * (1.0 - br_cov) + 23.0 * br_cov;
        b = b * (1.0 - br_cov) + 42.0 * br_cov;

        // Live Emerald-500 (#10B981) center shutter dot
        let d_dot = nx.hypot(ny) - 0.21;
        let dot_cov = ((-d_dot) * 16.0 + 0.5).clamp(0.0, 1.0);

        r = r * (1.0 - dot_cov) + 16.0 * dot_cov;
        g = g * (1.0 - dot_cov) + 185.0 * dot_cov;
        b = b * (1.0 - dot_cov) + 129.0 * dot_cov;

        (r, g, b, 1.0)
    };

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: W,
            biHeight: -H, // top-down 32bpp DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let color_bmp: HBITMAP = unsafe {
        CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
            .map_err(|e| format!("CreateDIBSection(icon) failed: {e}"))?
    };
    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(color_bmp);
        }
        return Err("CreateDIBSection returned null".to_string());
    }

    let pixels = unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (W * H) as usize) };
    for y in 0..H {
        for x in 0..W {
            let mut sr = 0.0_f32;
            let mut sg = 0.0_f32;
            let mut sb = 0.0_f32;
            let mut sa = 0.0_f32;

            // 8x8 supersampling (64 samples/pixel) for smooth anti-aliased edges
            for sy in 0..8 {
                for sx in 0..8 {
                    let px = x as f32 + (sx as f32 + 0.5) / 8.0;
                    let py = y as f32 + (sy as f32 + 0.5) / 8.0;
                    let nx = (px / W as f32) * 2.0 - 1.0;
                    let ny = (py / H as f32) * 2.0 - 1.0;
                    let (r, g, b, a) = sample(nx, ny);
                    sr += r * a;
                    sg += g * a;
                    sb += b * a;
                    sa += a;
                }
            }

            let idx = (y * W + x) as usize;
            if sa > 0.01 {
                let r = (sr / sa).round().clamp(0.0, 255.0) as u32;
                let g = (sg / sa).round().clamp(0.0, 255.0) as u32;
                let b = (sb / sa).round().clamp(0.0, 255.0) as u32;
                let a = ((sa / 64.0) * 255.0).round().clamp(0.0, 255.0) as u32;
                pixels[idx] = (a << 24) | (r << 16) | (g << 8) | b;
            } else {
                pixels[idx] = 0;
            }
        }
    }

    let mask_bytes = vec![0u8; ((W * H) / 8) as usize];
    let mask_bmp: HBITMAP = unsafe {
        CreateBitmap(W, H, 1, 1, Some(mask_bytes.as_ptr() as *const _))
    };
    if mask_bmp.is_invalid() {
        unsafe {
            let _ = DeleteObject(color_bmp);
        }
        return Err("CreateBitmap(mask) failed".to_string());
    }

    let info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };

    let hicon = unsafe { CreateIconIndirect(&info) };
    unsafe {
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
    }
    hicon.map_err(|e| format!("CreateIconIndirect failed: {e}"))
}

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
}

impl TrayIcon {
    pub fn register(hwnd: HWND) -> Result<Self, String> {
        let hicon = create_in_memory_tray_icon()?;
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: hicon,
            ..Default::default()
        };
        let tip = format!(
            "sc V{}\ncapture-Ctrl+Shift+G",
            crate::updater::active_display_version()
        );
        copy_utf16_into(&mut nid.szTip, &tip);

        if unsafe { !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() } {
            unsafe {
                let _ = DestroyIcon(hicon);
            }
            return Err("Shell_NotifyIconW(NIM_ADD) failed".to_string());
        }

        Ok(Self { hwnd, hicon })
    }

    pub fn show_warning(&self, title: &str, message: &str) {
        self.show_balloon(title, message, NIIF_WARNING);
    }

    pub fn show_info(&self, title: &str, message: &str) {
        self.show_balloon(title, message, NIIF_INFO);
    }

    fn show_balloon(&self, title: &str, message: &str, flags: windows::Win32::UI::Shell::NOTIFY_ICON_INFOTIP_FLAGS) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_INFO,
            dwInfoFlags: flags,
            ..Default::default()
        };
        copy_utf16_into(&mut nid.szInfoTitle, title);
        copy_utf16_into(&mut nid.szInfo, message);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn show_context_menu(&self) {
        unsafe {
            let Ok(hmenu) = CreatePopupMenu() else {
                return;
            };

            let auto_mode = crate::config::get_auto_save_mode();
            let cursor_on = crate::config::get_include_cursor();
            let delay_secs = crate::config::get_capture_delay_secs();
            let sound_on = crate::config::get_capture_sound();

            let auto_label = match auto_mode {
                crate::config::AutoSaveMode::Off => "Auto-Save: Off".to_string(),
                crate::config::AutoSaveMode::Downloads => "Auto-Save: Downloads".to_string(),
                crate::config::AutoSaveMode::Desktop => "Auto-Save: Desktop".to_string(),
                crate::config::AutoSaveMode::Custom => "Auto-Save: Custom".to_string(),
            };
            let delay_label = match delay_secs {
                0 => "Capture Delay: Instant".to_string(),
                n => format!("Capture Delay: {n}s"),
            };

            let cap_txt: Vec<u16> = "Capture Screen (Ctrl+Shift+G)\0".encode_utf16().collect();
            let snip_txt: Vec<u16> = "Snip Area (Ctrl+Shift+G+G)\0".encode_utf16().collect();
            let set_txt: Vec<u16> = "Open sc\0".encode_utf16().collect();
            let folder_txt: Vec<u16> = "Open Save Folder\0".encode_utf16().collect();
            let cursor_txt: Vec<u16> = "Include Mouse Cursor\0".encode_utf16().collect();
            let auto_txt: Vec<u16> = format!("{auto_label}\0").encode_utf16().collect();
            let delay_txt: Vec<u16> = format!("{delay_label}\0").encode_utf16().collect();
            let sound_txt: Vec<u16> = "Capture Sound\0".encode_utf16().collect();
            let exit_txt: Vec<u16> = "Exit sc\0".encode_utf16().collect();

            let _ = AppendMenuW(hmenu, MF_STRING, IDM_CAPTURE_NOW, PCWSTR(cap_txt.as_ptr()));
            let _ = AppendMenuW(hmenu, MF_STRING, IDM_SNIP_AREA, PCWSTR(snip_txt.as_ptr()));
            let _ = AppendMenuW(hmenu, MF_STRING, IDM_SETTINGS, PCWSTR(set_txt.as_ptr()));
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(hmenu, MF_STRING, IDM_OPEN_SAVE_FOLDER, PCWSTR(folder_txt.as_ptr()));
            let _ = AppendMenuW(
                hmenu,
                if cursor_on { MF_STRING | MF_CHECKED } else { MF_STRING | MF_UNCHECKED },
                IDM_TOGGLE_CURSOR,
                PCWSTR(cursor_txt.as_ptr()),
            );
            let _ = AppendMenuW(
                hmenu,
                if auto_mode != crate::config::AutoSaveMode::Off {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING | MF_UNCHECKED
                },
                IDM_CYCLE_AUTOSAVE,
                PCWSTR(auto_txt.as_ptr()),
            );
            let _ = AppendMenuW(
                hmenu,
                if delay_secs > 0 { MF_STRING | MF_CHECKED } else { MF_STRING | MF_UNCHECKED },
                IDM_CYCLE_DELAY,
                PCWSTR(delay_txt.as_ptr()),
            );
            let _ = AppendMenuW(
                hmenu,
                if sound_on { MF_STRING | MF_CHECKED } else { MF_STRING | MF_UNCHECKED },
                IDM_TOGGLE_SOUND,
                PCWSTR(sound_txt.as_ptr()),
            );
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(hmenu, MF_STRING, IDM_EXIT, PCWSTR(exit_txt.as_ptr()));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                hmenu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                self.hwnd,
                WM_NULL,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
            let _ = DestroyMenu(hmenu);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}
