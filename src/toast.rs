use std::cell::RefCell;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    EnumDisplaySettingsW, FillRect, GetDC, InvalidateRect, ReleaseDC, RoundRect, SelectObject,
    SetBkMode, SetTextColor, SetWindowRgn, UpdateWindow, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DEVMODEW, DT_CALCRECT, DT_CENTER, DT_LEFT, DT_SINGLELINE,
    DT_VCENTER, ENUM_CURRENT_SETTINGS, FF_MODERN, FF_SWISS, FW_SEMIBOLD, HBRUSH, HDC, HFONT,
    HGDIOBJ, HPEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, KillTimer, LoadCursorW, PostMessageW,
    RegisterClassW, SetCursor, SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow,
    CW_USEDEFAULT, HWND_TOPMOST, HTCLIENT, IDC_ARROW, IDC_HAND, LWA_ALPHA, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_CREATE,
    WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_TIMER,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::state::{AppLifecycle, RectPx, ToastStatus, TOAST_DURATION_MS};

pub const WM_APP_SAVE_TARGET: u32 = 0x8000 + 20;
pub const WM_APP_TOAST_EXPIRED: u32 = 0x8000 + 22;

pub const SAVE_TARGET_SAVE_AS: usize = 1;
pub const SAVE_TARGET_DOWNLOADS: usize = 2;
pub const SAVE_TARGET_DESKTOP: usize = 3;
pub const SAVE_TARGET_CUSTOM: usize = 4;

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_TICK_ID: usize = 1;
const FADE_IN_MS: f32 = 420.0;
const FADE_OUT_MS: f32 = 420.0;
const TEXT_FADE_OUT_MS: f32 = 220.0;
const TEXT_FADE_IN_MS: f32 = 280.0;
const ENTRANCE_SLIDE_DP: f32 = 10.0;
const MIN_SAVING_VISUAL_MS: f32 = 1500.0;
const MIN_SAVED_VISUAL_MS: f32 = 1500.0;
const COPIED_HOLD_MS: f32 = 2500.0;
const MAX_ALPHA: u8 = 248;

#[derive(Clone, Copy)]
struct ToastTheme {
    bg: u32,
    border: u32,
    text: u32,
    accent: u32,
    btn_bg: u32,
    btn_hover: u32,
    btn_text: u32,
    track: u32,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn lerp_color(bg: u32, fg: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let r0 = (bg & 0xFF) as f32;
    let g0 = ((bg >> 8) & 0xFF) as f32;
    let b0 = ((bg >> 16) & 0xFF) as f32;
    let r1 = (fg & 0xFF) as f32;
    let g1 = ((fg >> 8) & 0xFF) as f32;
    let b1 = ((fg >> 16) & 0xFF) as f32;
    rgb(
        (r0 + (r1 - r0) * t).round() as u8,
        (g0 + (g1 - g0) * t).round() as u8,
        (b0 + (b1 - b0) * t).round() as u8,
    )
}

fn is_windows_light_theme() -> bool {
    let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let val = w!("AppsUseLightTheme");
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &mut hkey) }.is_err() {
        return true;
    }
    let mut data: u32 = 1;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let mut kind = REG_DWORD;
    let ok = unsafe {
        RegQueryValueExW(
            hkey,
            val,
            None,
            Some(&mut kind as *mut _ as *mut _),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok()
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    !ok || data != 0
}

fn active_theme(status: ToastStatus) -> ToastTheme {
    let accent = match status {
        ToastStatus::Captured | ToastStatus::Snipped => rgb(16, 185, 129), // Emerald 500
        ToastStatus::ClipboardBusy => rgb(245, 158, 11),                   // Amber 500
    };
    if is_windows_light_theme() {
        ToastTheme {
            bg: rgb(255, 255, 255),          // App UI crisp white
            border: rgb(228, 228, 231),      // zinc-200
            text: rgb(9, 9, 11),             // zinc-950
            accent,
            btn_bg: rgb(250, 250, 250),      // zinc-50
            btn_hover: rgb(244, 244, 245),   // zinc-100
            btn_text: rgb(9, 9, 11),         // zinc-950
            track: rgb(244, 244, 245),       // zinc-100
        }
    } else {
        ToastTheme {
            bg: rgb(9, 9, 11),               // zinc-950 (matches App UI)
            border: rgb(39, 39, 42),         // zinc-800
            text: rgb(250, 250, 250),        // zinc-50
            accent,
            btn_bg: rgb(24, 24, 27),         // zinc-900
            btn_hover: rgb(39, 39, 42),      // zinc-800
            btn_text: rgb(250, 250, 250),    // zinc-50
            track: rgb(24, 24, 27),          // zinc-900
        }
    }
}

#[derive(Clone)]
struct ActionButton {
    target_id: usize,
    label: String,
    rect: RECT,
}

#[derive(Clone, PartialEq, Eq)]
enum SavePhase {
    Saving(String),
    Saved(String),
    CopiedToClipboard,
    Rejected(String),
    Failed,
}

struct ToastViewState {
    owner_hwnd: HWND,
    visible: bool,
    fading_out: bool,
    fade_elapsed_ms: f32,
    fade_in_duration_ms: f32,
    fade_out_duration_ms: f32,
    fade_start_alpha: u8,
    slide_on_fade_in: bool,
    alpha: u8,
    hovered_target: Option<usize>,
    tracking_leave: bool,
    countdown: AppLifecycle,
    last_tick: Instant,
    anchor_right: i32,
    anchor_y: i32,
    anchor_bottom: i32,
    width: i32,
    height: i32,
    buttons: Vec<ActionButton>,
    save_phase: Option<SavePhase>,
    pending_saved: Option<String>,
    pending_copied: bool,
    text_fade_t: f32,
    text_fading_out: bool,
    text_fade_elapsed_ms: f32,
    pending_text_phase: Option<SavePhase>,
    save_anim_ms: f32,
    saved_anim_ms: f32,
    save_bar_start_ms: f32,
    saved_bar_start_ms: f32,
}

impl Default for ToastViewState {
    fn default() -> Self {
        Self {
            owner_hwnd: HWND::default(),
            visible: false,
            fading_out: false,
            fade_elapsed_ms: 0.0,
            fade_in_duration_ms: FADE_IN_MS,
            fade_out_duration_ms: FADE_OUT_MS,
            fade_start_alpha: MAX_ALPHA,
            slide_on_fade_in: true,
            alpha: 0,
            hovered_target: None,
            tracking_leave: false,
            countdown: AppLifecycle::new(),
            last_tick: Instant::now(),
            anchor_right: 0,
            anchor_y: 0,
            anchor_bottom: 0,
            width: 340,
            height: 46,
            buttons: Vec::new(),
            save_phase: None,
            pending_saved: None,
            pending_copied: false,
            text_fade_t: 1.0,
            text_fading_out: false,
            text_fade_elapsed_ms: 0.0,
            pending_text_phase: None,
            save_anim_ms: 0.0,
            saved_anim_ms: 0.0,
            save_bar_start_ms: 0.0,
            saved_bar_start_ms: 0.0,
        }
    }
}

thread_local! {
    static TOAST_STATE: RefCell<ToastViewState> = RefCell::new(ToastViewState::default());
}

fn measure_compact_width(hwnd: HWND, text: &str, scale: f32) -> i32 {
    let left_pad = (14.0 + 7.0 + 8.0) * scale;
    let right_pad = 12.0 * scale;
    let fallback = (left_pad + right_pad + (text.len() as f32 * 6.5 * scale)).round() as i32;
    let hdc = unsafe { GetDC(hwnd) };
    if hdc.is_invalid() {
        return fallback.max((110.0 * scale) as i32);
    }
    let font = GdiFontGuard(unsafe {
        CreateFontW(
            -(11.5 * scale) as i32,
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
            (DEFAULT_PITCH.0 | FF_MODERN.0) as u32,
            w!("Consolas"),
        )
    });
    let old_font = unsafe { SelectObject(hdc, font.0) };
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rc = RECT::default();
    let h = unsafe { DrawTextW(hdc, &mut wide, &mut rc, DT_CALCRECT | DT_SINGLELINE) };
    unsafe {
        SelectObject(hdc, old_font);
        let _ = ReleaseDC(hwnd, hdc);
    }
    if h > 0 && rc.right > 0 {
        ((left_pad + right_pad).round() as i32 + rc.right).max((110.0 * scale) as i32)
    } else {
        fallback.max((110.0 * scale) as i32)
    }
}

fn format_save_label(phase: &SavePhase) -> String {
    match phase {
        SavePhase::Saving(target) => {
            if target == "Save" {
                "SAVING...".to_string()
            } else {
                format!("SAVING TO {}...", target.to_uppercase())
            }
        }
        SavePhase::Saved(target) => {
            if target == "Save" {
                "SAVED".to_string()
            } else {
                format!("SAVED TO {}", target.to_uppercase())
            }
        }
        SavePhase::CopiedToClipboard => "COPIED TO CLIPBOARD".to_string(),
        SavePhase::Rejected(msg) => msg.to_uppercase(),
        SavePhase::Failed => "SAVE FAILED".to_string(),
    }
}

fn ensure_topmost(hwnd: HWND) {
    if !hwnd.is_invalid() {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

fn detect_monitor_timer_ms() -> u32 {
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let hz = if unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() } {
        dm.dmDisplayFrequency.clamp(60, 240)
    } else {
        60
    };
    (1000 / hz).max(4)
}

fn measure_button_text_width(hwnd: HWND, text: &str, scale: f32) -> i32 {
    let upper = text.to_uppercase();
    let fallback = ((upper.chars().count() as f32) * 7.2 * scale).round() as i32;
    let hdc = unsafe { GetDC(hwnd) };
    if hdc.is_invalid() {
        return fallback;
    }
    let font = GdiFontGuard(unsafe {
        CreateFontW(
            -(11.0 * scale) as i32,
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
            (DEFAULT_PITCH.0 | FF_MODERN.0) as u32,
            w!("Consolas"),
        )
    });
    let old_font = unsafe { SelectObject(hdc, font.0) };
    let mut wide: Vec<u16> = upper.encode_utf16().collect();
    let mut rc = RECT::default();
    let h = unsafe { DrawTextW(hdc, &mut wide, &mut rc, DT_CALCRECT | DT_SINGLELINE) };
    unsafe {
        SelectObject(hdc, old_font);
        let _ = ReleaseDC(hwnd, hdc);
    }
    if h > 0 && rc.right > 0 {
        rc.right
    } else {
        fallback
    }
}

fn build_action_buttons(
    hwnd: HWND,
    custom_label: Option<&str>,
    status_w: i32,
    max_work_w: i32,
    scale: f32,
) -> (i32, i32, Vec<ActionButton>) {
    let mut specs: Vec<(usize, String)> = vec![
        (SAVE_TARGET_SAVE_AS, "Save".to_string()),
        (SAVE_TARGET_DOWNLOADS, "Downloads".to_string()),
        (SAVE_TARGET_DESKTOP, "Desktop".to_string()),
    ];
    if let Some(name) = custom_label {
        if !name.is_empty() {
            specs.push((SAVE_TARGET_CUSTOM, name.to_string()));
        }
    }

    let pad_btn_x = (22.0 * scale) as i32;
    let min_btn_w = (54.0 * scale) as i32;
    let measured_widths: Vec<i32> = specs
        .iter()
        .map(|(_, lbl)| (measure_button_text_width(hwnd, lbl, scale) + pad_btn_x).max(min_btn_w))
        .collect();

    let gap = (6.0 * scale) as i32;
    let pad_right = (10.0 * scale) as i32;
    let single_row_w = status_w
        + measured_widths.iter().sum::<i32>()
        + gap * (specs.len().saturating_sub(1) as i32)
        + pad_right;

    // Decision engine: use 1 compact row when <= 3 buttons or short custom name fits comfortably;
    // dynamically switch to a symmetric 2x2 grid when a long custom folder name is present.
    let single_row_limit = ((490.0 * scale) as i32).min(max_work_w - (32.0 * scale) as i32);
    if specs.len() <= 3 || single_row_w <= single_row_limit {
        let h = (46.0 * scale) as i32;
        let btn_h = (28.0 * scale) as i32;
        let btn_top = (h - btn_h) / 2;
        let mut x = status_w;
        let mut buttons = Vec::with_capacity(specs.len());
        for ((id, label), btn_w) in specs.into_iter().zip(measured_widths.into_iter()) {
            buttons.push(ActionButton {
                target_id: id,
                label,
                rect: RECT {
                    left: x,
                    top: btn_top,
                    right: x + btn_w,
                    bottom: btn_top + btn_h,
                },
            });
            x += btn_w + gap;
        }
        return (single_row_w, h, buttons);
    }

    // Symmetric 2x2 Grid (2 options row 1, 2 options row 2) with equal-width columns
    let side_pad = (12.0 * scale) as i32;
    let col_gap = (8.0 * scale) as i32;
    let row_gap = (6.0 * scale) as i32;
    let header_h = (32.0 * scale) as i32;
    let btn_h = (28.0 * scale) as i32;
    let bottom_pad = (12.0 * scale) as i32;

    let max_col_allowed = ((max_work_w - side_pad * 2 - col_gap - (32.0 * scale) as i32) / 2).max(min_btn_w);
    let col_w = measured_widths
        .into_iter()
        .max()
        .unwrap_or(min_btn_w)
        .max((128.0 * scale) as i32)
        .min(max_col_allowed);

    let total_w = side_pad * 2 + col_w * 2 + col_gap;
    let total_h = header_h + btn_h * 2 + row_gap + bottom_pad;

    let mut buttons = Vec::with_capacity(specs.len());
    for (idx, (id, label)) in specs.into_iter().enumerate() {
        let row = (idx / 2) as i32;
        let col = (idx % 2) as i32;
        let left = side_pad + col * (col_w + col_gap);
        let top = header_h + row * (btn_h + row_gap);
        buttons.push(ActionButton {
            target_id: id,
            label,
            rect: RECT {
                left,
                top,
                right: left + col_w,
                bottom: top + btn_h,
            },
        });
    }

    (total_w, total_h, buttons)
}

fn point_in_rect(pt: POINT, r: RECT) -> bool {
    pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom
}

struct GdiFontGuard(HFONT);
impl Drop for GdiFontGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

struct GdiBrushGuard(HBRUSH);
impl Drop for GdiBrushGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

struct GdiPenGuard(HPEN);
impl Drop for GdiPenGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

fn paint_toast(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_invalid() {
        return;
    }
    paint_toast_to_dc(hwnd, hdc);
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

fn paint_toast_to_dc(hwnd: HWND, hdc: HDC) {

    let (w, h, status, bar_remaining_ms, hovered_target, buttons, save_phase, save_anim_ms, text_fade_t) =
        TOAST_STATE.with(|s| {
            let st = s.borrow();
            let rem_f = match &st.save_phase {
                Some(SavePhase::Saving(_)) => {
                    let t = (st.save_anim_ms / MIN_SAVING_VISUAL_MS).clamp(0.0, 1.0);
                    st.save_bar_start_ms * (1.0 - 0.5 * t)
                }
                Some(SavePhase::Saved(_))
                | Some(SavePhase::CopiedToClipboard)
                | Some(SavePhase::Rejected(_))
                | Some(SavePhase::Failed) => {
                    let t = (st.saved_anim_ms / MIN_SAVED_VISUAL_MS).clamp(0.0, 1.0);
                    st.saved_bar_start_ms * (1.0 - t)
                }
                None => st.countdown.remaining_ms() as f32,
            };
            (
                st.width,
                st.height,
                st.countdown.status(),
                rem_f,
                st.hovered_target,
                st.buttons.clone(),
                st.save_phase.clone(),
                st.save_anim_ms,
                st.text_fade_t,
            )
        });

    let scale = unsafe { GetDpiForWindow(hwnd) as f32 / 96.0 }.max(1.0);
    let light = is_windows_light_theme();
    let mut theme = active_theme(status);
    if let Some(ref sp) = save_phase {
        match sp {
            SavePhase::Saving(_) => {
                theme.accent = rgb(14, 165, 233);
            }
            SavePhase::Saved(_) | SavePhase::CopiedToClipboard => {
                theme.accent = rgb(16, 185, 129);
            }
            SavePhase::Rejected(_) | SavePhase::Failed => {
                theme.accent = rgb(225, 29, 72);
                theme.bg = if light { rgb(255, 241, 242) } else { rgb(68, 12, 24) };
                theme.border = if light { rgb(254, 205, 211) } else { rgb(136, 19, 55) };
                theme.text = if light { rgb(190, 18, 60) } else { rgb(253, 164, 175) };
            }
        }
    }

    unsafe {
        let mem_dc: HDC = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp: HGDIOBJ = SelectObject(mem_dc, bmp);

        let bg_brush = GdiBrushGuard(CreateSolidBrush(COLORREF(theme.bg)));
        let border_pen = GdiPenGuard(CreatePen(PS_SOLID, 1, COLORREF(theme.border)));
        let full_rect = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        FillRect(mem_dc, &full_rect, bg_brush.0);

        let old_brush = SelectObject(mem_dc, bg_brush.0);
        let old_pen = SelectObject(mem_dc, border_pen.0);
        let corner = (6.0 * scale) as i32;
        let _ = RoundRect(mem_dc, 0, 0, w, h, corner, corner);
        SelectObject(mem_dc, old_brush);
        SelectObject(mem_dc, old_pen);

        let is_two_row = buttons.len() >= 4 && buttons[2].rect.top > buttons[0].rect.bottom;
        let header_h = if is_two_row {
            (32.0 * scale) as i32
        } else {
            h
        };

        // Status indicator dot on the left
        let dot_size = (7.0 * scale) as i32;
        let dot_x = (14.0 * scale) as i32;
        let dot_y = (header_h - dot_size) / 2;
        let dot_brush = GdiBrushGuard(CreateSolidBrush(COLORREF(theme.accent)));
        let dot_pen = GdiPenGuard(CreatePen(PS_SOLID, 1, COLORREF(theme.accent)));
        let ob = SelectObject(mem_dc, dot_brush.0);
        let op = SelectObject(mem_dc, dot_pen.0);
        let _ = RoundRect(
            mem_dc,
            dot_x,
            dot_y,
            dot_x + dot_size,
            dot_y + dot_size,
            dot_size,
            dot_size,
        );
        SelectObject(mem_dc, ob);
        SelectObject(mem_dc, op);

        // App UI matched typography: Consolas mono for save/status badges, Segoe UI semibold for initial prompt
        let font = if save_phase.is_some() {
            GdiFontGuard(CreateFontW(
                -(11.5 * scale) as i32,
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
                (DEFAULT_PITCH.0 | FF_MODERN.0) as u32,
                w!("Consolas"),
            ))
        } else {
            GdiFontGuard(CreateFontW(
                -(13.0 * scale) as i32,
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
                (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                w!("Segoe UI"),
            ))
        };
        let old_font = SelectObject(mem_dc, font.0);
        SetBkMode(mem_dc, TRANSPARENT);
        let blended_text = lerp_color(theme.bg, theme.text, text_fade_t);
        SetTextColor(mem_dc, COLORREF(blended_text));

        let right_bound = if is_two_row {
            w - (12.0 * scale) as i32
        } else {
            buttons
                .first()
                .map(|b| b.rect.left - (6.0 * scale) as i32)
                .unwrap_or_else(|| w - (12.0 * scale) as i32)
        };
        let has_bottom_bar = save_phase.is_none();
        let mut label_rect = RECT {
            left: dot_x + dot_size + (8.0 * scale) as i32,
            top: if is_two_row { (2.0 * scale) as i32 } else { 0 },
            right: right_bound,
            bottom: if is_two_row {
                header_h
            } else if has_bottom_bar {
                h - (2.0 * scale) as i32
            } else {
                h
            },
        };
        let label_str = match &save_phase {
            Some(SavePhase::Saving(target)) => {
                let dots = match ((save_anim_ms / 280.0) as usize) % 4 {
                    0 => "",
                    1 => ".",
                    2 => "..",
                    _ => "...",
                };
                if target == "Save" {
                    format!("SAVING{dots}")
                } else {
                    format!("SAVING TO {}{dots}", target.to_uppercase())
                }
            }
            Some(sp) => format_save_label(sp),
            None => match status {
                ToastStatus::Captured => "Captured".to_string(),
                ToastStatus::Snipped => "Snipped".to_string(),
                ToastStatus::ClipboardBusy => "Clipboard busy".to_string(),
            },
        };
        let mut label_buf: Vec<u16> = label_str.encode_utf16().collect();
        let align_flag = match &save_phase {
            Some(SavePhase::Saved(_)) | Some(SavePhase::CopiedToClipboard) => DT_CENTER,
            _ => DT_LEFT,
        };
        DrawTextW(
            mem_dc,
            &mut label_buf,
            &mut label_rect,
            align_flag | DT_VCENTER | DT_SINGLELINE,
        );

        // Action pills (App UI matched Consolas mono uppercase buttons + crisp 4dp corners)
        let btn_font = GdiFontGuard(CreateFontW(
            -(11.0 * scale) as i32,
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
            (DEFAULT_PITCH.0 | FF_MODERN.0) as u32,
            w!("Consolas"),
        ));
        SelectObject(mem_dc, btn_font.0);
        SetTextColor(mem_dc, COLORREF(theme.btn_text));

        for btn in &buttons {
            let is_hovered = hovered_target == Some(btn.target_id);
            let btn_color = if is_hovered {
                theme.btn_hover
            } else {
                theme.btn_bg
            };
            let btn_brush = GdiBrushGuard(CreateSolidBrush(COLORREF(btn_color)));
            let btn_pen = GdiPenGuard(CreatePen(PS_SOLID, 1, COLORREF(theme.border)));
            let ob2 = SelectObject(mem_dc, btn_brush.0);
            let op2 = SelectObject(mem_dc, btn_pen.0);
            let _ = RoundRect(
                mem_dc,
                btn.rect.left,
                btn.rect.top,
                btn.rect.right,
                btn.rect.bottom,
                (4.0 * scale) as i32,
                (4.0 * scale) as i32,
            );
            SelectObject(mem_dc, ob2);
            SelectObject(mem_dc, op2);

            let mut btn_rect = btn.rect;
            let mut btn_text: Vec<u16> = btn.label.to_uppercase().encode_utf16().collect();
            DrawTextW(
                mem_dc,
                &mut btn_text,
                &mut btn_rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }

        // Smooth high-FPS bottom countdown bar (hidden for "Copied to clipboard")
        if has_bottom_bar {
            let bar_h = (2.0 * scale).max(2.0) as i32;
            let track_rect = RECT {
                left: 4,
                top: h - bar_h - 1,
                right: w - 4,
                bottom: h - 1,
            };
            let track_brush = GdiBrushGuard(CreateSolidBrush(COLORREF(theme.track)));
            FillRect(mem_dc, &track_rect, track_brush.0);

            let track_w = (w - 8).max(1);
            let ratio = (bar_remaining_ms / TOAST_DURATION_MS as f32).clamp(0.0, 1.0);
            let fill_w = (track_w as f32 * ratio) as i32;
            if fill_w > 0 {
                let fill_rect = RECT {
                    left: 4,
                    top: h - bar_h - 1,
                    right: 4 + fill_w,
                    bottom: h - 1,
                };
                let acc_brush = GdiBrushGuard(CreateSolidBrush(COLORREF(theme.accent)));
                FillRect(mem_dc, &fill_rect, acc_brush.0);
            }
        }

        SelectObject(mem_dc, old_font);

        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
    }
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => LRESULT(0),
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_PAINT => {
            paint_toast(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hovered = TOAST_STATE.with(|s| s.borrow().hovered_target.is_some());
            let cursor_id = if hovered { IDC_HAND } else { IDC_ARROW };
            if let Ok(cur) = LoadCursorW(None, cursor_id) {
                SetCursor(cur);
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let pt = POINT { x, y };
            let need_redraw = TOAST_STATE.with(|s| {
                let mut st = s.borrow_mut();
                if st.save_phase.is_none() {
                    st.countdown.on_hover_enter();
                }
                if !st.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    st.tracking_leave = true;
                }
                let hit = st
                    .buttons
                    .iter()
                    .find(|b| point_in_rect(pt, b.rect))
                    .map(|b| b.target_id);
                let changed = hit != st.hovered_target;
                st.hovered_target = hit;
                changed
            });
            if need_redraw {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let need_redraw = TOAST_STATE.with(|s| {
                let mut st = s.borrow_mut();
                st.countdown.on_hover_leave();
                st.last_tick = Instant::now();
                st.tracking_leave = false;
                let changed = st.hovered_target.is_some();
                st.hovered_target = None;
                changed
            });
            if need_redraw {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let pt = POINT { x, y };
            let (clicked_target, owner) = TOAST_STATE.with(|s| {
                let st = s.borrow();
                let hit = st
                    .buttons
                    .iter()
                    .find(|b| point_in_rect(pt, b.rect))
                    .map(|b| b.target_id);
                (hit, st.owner_hwnd)
            });
            if let Some(target_id) = clicked_target {
                if !owner.is_invalid() {
                    let _ = PostMessageW(owner, WM_APP_SAVE_TARGET, WPARAM(target_id), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TICK_ID {
                let scale = unsafe { GetDpiForWindow(hwnd) as f32 / 96.0 }.max(1.0);
                let (alpha_update, swap_rect, slide_rect, hide_now, repaint) = TOAST_STATE.with(|s| {
                    let mut st = s.borrow_mut();
                    if !st.visible {
                        return (None, None, None, false, false);
                    }
                    let now = Instant::now();
                    let dt_ms = now.duration_since(st.last_tick).as_secs_f32() * 1000.0;
                    st.last_tick = now;

                    // Movie-credits text dissolve (old fades out cleanly, swaps word, new fades in)
                    if st.text_fading_out {
                        st.text_fade_elapsed_ms += dt_ms;
                        let frac = (1.0 - (st.text_fade_elapsed_ms / TEXT_FADE_OUT_MS)).clamp(0.0, 1.0);
                        st.text_fade_t = frac * frac;
                        if frac <= 0.0 {
                            st.text_fading_out = false;
                            st.text_fade_elapsed_ms = 0.0;
                            st.text_fade_t = 0.0;
                            if let Some(next_p) = st.pending_text_phase.take() {
                                st.save_phase = Some(next_p);
                                st.saved_anim_ms = 0.0;
                            }
                        }
                    } else if st.text_fade_t < 1.0 {
                        st.text_fade_elapsed_ms += dt_ms;
                        let frac = (st.text_fade_elapsed_ms / TEXT_FADE_IN_MS).clamp(0.0, 1.0);
                        st.text_fade_t = 1.0 - (1.0 - frac).powi(3);
                    }

                    // Keep save progress timer ticking smoothly even during fade transitions
                    match &mut st.save_phase {
                        Some(SavePhase::Saving(_)) => {
                            st.save_anim_ms += dt_ms;
                        }
                        Some(SavePhase::Saved(_))
                        | Some(SavePhase::CopiedToClipboard)
                        | Some(SavePhase::Rejected(_))
                        | Some(SavePhase::Failed) => {
                            if !st.text_fading_out && st.text_fade_t >= 1.0 {
                                st.saved_anim_ms += dt_ms;
                            }
                        }
                        None => {}
                    }

                    if st.fading_out {
                        st.fade_elapsed_ms += dt_ms;
                        let dur = st.fade_out_duration_ms.max(1.0);
                        let t = (st.fade_elapsed_ms / dur).clamp(0.0, 1.0);
                        // Exact mirror of entrance: cubic ease-out alpha (MAX_ALPHA -> 0) + 10dp downward slide
                        let eased = 1.0 - (1.0 - t).powi(3);
                        let next = (st.fade_start_alpha as f32 * (1.0 - eased)).round() as u8;
                        st.alpha = next;
                        let drift_y = if st.pending_copied {
                            None
                        } else {
                            let dy = ((ENTRANCE_SLIDE_DP * scale) * eased).round() as i32;
                            let cur_x = st.anchor_right - st.width;
                            Some((cur_x, st.anchor_y + dy, st.width, st.height))
                        };
                        if t >= 1.0 {
                            if st.pending_copied {
                                st.pending_copied = false;
                                let label = format_save_label(&SavePhase::CopiedToClipboard);
                                let new_w = measure_compact_width(hwnd, &label, scale);
                                let new_h = (46.0 * scale) as i32;
                                let start_slide_y = (6.0 * scale).round() as i32;
                                st.buttons.clear();
                                st.hovered_target = None;
                                st.width = new_w;
                                st.height = new_h;
                                st.save_phase = Some(SavePhase::CopiedToClipboard);
                                st.text_fade_t = 1.0;
                                st.text_fading_out = false;
                                st.text_fade_elapsed_ms = 0.0;
                                st.pending_text_phase = None;
                                st.saved_anim_ms = 0.0;
                                st.fading_out = false;
                                st.fade_elapsed_ms = 0.0;
                                st.fade_in_duration_ms = 320.0;
                                st.slide_on_fade_in = true;
                                st.alpha = 0;
                                let new_x = st.anchor_right - new_w;
                                return (
                                    Some(0),
                                    Some((new_x, st.anchor_y + start_slide_y, new_w, st.height)),
                                    None,
                                    false,
                                    false,
                                );
                            }
                            st.visible = false;
                            st.fading_out = false;
                            return (Some(0), None, None, true, false);
                        }
                        return (Some(next), None, drift_y, false, false);
                    }

                    let mut new_alpha = None;
                    let mut slide_to = None;
                    if st.alpha < MAX_ALPHA {
                        st.fade_elapsed_ms += dt_ms;
                        let dur = st.fade_in_duration_ms.max(1.0);
                        let frac = (st.fade_elapsed_ms / dur).clamp(0.0, 1.0);
                        let eased = 1.0 - (1.0 - frac).powi(3);
                        let next = (MAX_ALPHA as f32 * eased).round() as u8;
                        if next != st.alpha {
                            st.alpha = next;
                            new_alpha = Some(next);
                        }
                        if st.slide_on_fade_in {
                            let slide_y = ((ENTRANCE_SLIDE_DP * scale) * (1.0 - eased)).round() as i32;
                            let cur_x = st.anchor_right - st.width;
                            slide_to = Some((cur_x, st.anchor_y + slide_y, st.width, st.height));
                        }
                    }

                    let dt_u32 = dt_ms.round().max(1.0) as u32;
                    let mut promote_target: Option<String> = None;
                    match &st.save_phase {
                        Some(SavePhase::Saving(_)) => {
                            if !st.text_fading_out && st.save_anim_ms >= MIN_SAVING_VISUAL_MS {
                                promote_target = st.pending_saved.take();
                            }
                        }
                        Some(SavePhase::Saved(_))
                        | Some(SavePhase::Rejected(_))
                        | Some(SavePhase::Failed) => {
                            if st.alpha >= MAX_ALPHA
                                && !st.text_fading_out
                                && st.text_fade_t >= 1.0
                                && st.saved_anim_ms >= MIN_SAVED_VISUAL_MS
                            {
                                st.fading_out = true;
                                st.fade_elapsed_ms = 0.0;
                                st.fade_out_duration_ms = FADE_OUT_MS;
                                st.fade_start_alpha = st.alpha;
                            }
                        }
                        Some(SavePhase::CopiedToClipboard) => {
                            if st.alpha >= MAX_ALPHA
                                && !st.text_fading_out
                                && st.text_fade_t >= 1.0
                                && st.saved_anim_ms >= COPIED_HOLD_MS
                            {
                                st.fading_out = true;
                                st.fade_elapsed_ms = 0.0;
                                st.fade_out_duration_ms = FADE_OUT_MS;
                                st.fade_start_alpha = st.alpha;
                            }
                        }
                        None => {
                            if st.alpha >= MAX_ALPHA && st.countdown.tick(dt_u32) {
                                st.fading_out = true;
                                st.fade_elapsed_ms = 0.0;
                                st.fade_start_alpha = st.alpha;
                                if matches!(
                                    st.countdown.status(),
                                    ToastStatus::Captured | ToastStatus::Snipped
                                ) {
                                    st.pending_copied = true;
                                    st.fade_out_duration_ms = 240.0;
                                } else {
                                    st.pending_copied = false;
                                    st.fade_out_duration_ms = FADE_OUT_MS;
                                }
                            }
                        }
                    }
                    if let Some(target) = promote_target {
                        st.text_fading_out = true;
                        st.text_fade_elapsed_ms = 0.0;
                        st.pending_text_phase = Some(SavePhase::Saved(target));
                    }
                    (new_alpha, None, slide_to, false, true)
                });

                if let Some(a) = alpha_update {
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), a, LWA_ALPHA);
                }
                if let Some((nx, ny, nw, nh)) = swap_rect {
                    let corner = (6.0 * scale) as i32;
                    let rgn = CreateRoundRectRgn(0, 0, nw + 1, nh + 1, corner, corner);
                    if !rgn.is_invalid() && SetWindowRgn(hwnd, rgn, false) == 0 {
                        let _ = DeleteObject(rgn);
                    }
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        nx,
                        ny,
                        nw,
                        nh,
                        SWP_NOACTIVATE | SWP_NOREDRAW | SWP_SHOWWINDOW,
                    );
                    let _ = InvalidateRect(hwnd, None, false);
                    let _ = UpdateWindow(hwnd);
                } else if let Some((nx, ny, nw, nh)) = slide_rect {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        nx,
                        ny,
                        nw,
                        nh,
                        SWP_NOACTIVATE,
                    );
                } else if TOAST_STATE.with(|s| s.borrow().save_phase.is_some()) {
                    ensure_topmost(hwnd);
                }
                if hide_now {
                    let _ = KillTimer(hwnd, TIMER_TICK_ID);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    let owner = TOAST_STATE.with(|s| s.borrow().owner_hwnd);
                    if !owner.is_invalid() {
                        let _ = PostMessageW(owner, WM_APP_TOAST_EXPIRED, WPARAM(0), LPARAM(0));
                    }
                } else if repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub struct ToastWindow {
    hwnd: HWND,
}

impl ToastWindow {
    pub fn create(owner_hwnd: HWND) -> Result<Self, String> {
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
        let class_name = w!("SC_PoliteToastClass");

        let wc = WNDCLASSW {
            lpfnWndProc: Some(toast_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

        // Floating toast: topmost so it renders above the active IDE/app, while
        // WS_EX_NOACTIVATE ensures it never steals keyboard or mouse focus.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                class_name,
                w!("sc capture toast"),
                WS_POPUP,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                248,
                46,
                None,
                None,
                hinstance,
                None,
            )
            .map_err(|e| format!("CreateWindowExW(toast) failed: {e}"))?
        };

        let _ = crate::capture::exclude_window_from_capture(hwnd);

        TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.owner_hwnd = owner_hwnd;
        });

        Ok(Self { hwnd })
    }

    /// Synchronously hides the toast before capturing so it never photobombs a rapid re-capture.
    pub fn hide_immediately(&self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_TICK_ID);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.visible = false;
            st.fading_out = false;
            st.fade_elapsed_ms = 0.0;
            st.alpha = 0;
            st.hovered_target = None;
            st.tracking_leave = false;
            st.save_phase = None;
            st.pending_saved = None;
            st.text_fade_t = 1.0;
            st.text_fading_out = false;
            st.pending_text_phase = None;
            st.countdown.force_dismiss();
        });
    }

    pub fn show_saving(&self, target_label: &str) {
        if self.hwnd.is_invalid() {
            return;
        }
        let scale = unsafe { GetDpiForWindow(self.hwnd) as f32 / 96.0 }.max(1.0);
        let phase = SavePhase::Saving(target_label.to_string());
        let label = format_save_label(&phase);
        // Keep exact same modal width for both Saving and Saved (no resize jump during word transition)
        let saved_label = format_save_label(&SavePhase::Saved(target_label.to_string()));
        let new_h = (46.0 * scale) as i32;
        let new_w = measure_compact_width(self.hwnd, &label, scale)
            .max(measure_compact_width(self.hwnd, &saved_label, scale));
        let (nx, ny, nh) = TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.visible = true;
            st.fading_out = false;
            st.fade_elapsed_ms = 0.0;
            st.alpha = MAX_ALPHA;
            st.hovered_target = None;
            st.buttons.clear();
            st.countdown.on_hover_leave();
            st.last_tick = Instant::now();
            st.width = new_w;
            st.height = new_h;
            st.anchor_y = st.anchor_bottom - new_h;
            st.save_phase = Some(phase);
            st.pending_saved = None;
            st.pending_copied = false;
            st.text_fade_t = 0.0;
            st.text_fading_out = false;
            st.text_fade_elapsed_ms = 0.0;
            st.pending_text_phase = None;
            st.save_anim_ms = 0.0;
            (st.anchor_right - new_w, st.anchor_y, new_h)
        });
        unsafe {
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), MAX_ALPHA, LWA_ALPHA);
            let corner = (6.0 * scale) as i32;
            let rgn = CreateRoundRectRgn(0, 0, new_w + 1, nh + 1, corner, corner);
            if !rgn.is_invalid() && SetWindowRgn(self.hwnd, rgn, false) == 0 {
                let _ = DeleteObject(rgn);
            }
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                nx,
                ny,
                new_w,
                nh,
                SWP_NOACTIVATE | SWP_NOREDRAW | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(self.hwnd, None, false);
            let _ = UpdateWindow(self.hwnd);
        }
    }

    pub fn show_saved(&self) {
        if self.hwnd.is_invalid() {
            return;
        }
        TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            let target = match &st.save_phase {
                Some(SavePhase::Saving(t)) => t.clone(),
                _ => "Save".to_string(),
            };
            if matches!(st.save_phase, Some(SavePhase::Saving(_)))
                && st.save_anim_ms < MIN_SAVING_VISUAL_MS
            {
                st.pending_saved = Some(target);
                return;
            }
            st.text_fading_out = true;
            st.text_fade_elapsed_ms = 0.0;
            st.pending_text_phase = Some(SavePhase::Saved(target));
            st.pending_saved = None;
        });
        ensure_topmost(self.hwnd);
    }

    pub fn show_save_failed(&self) {
        if self.hwnd.is_invalid() {
            return;
        }
        TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.text_fading_out = true;
            st.text_fade_elapsed_ms = 0.0;
            st.pending_text_phase = Some(SavePhase::Failed);
            st.pending_saved = None;
        });
        ensure_topmost(self.hwnd);
    }

    /// Shows a clean Rose-accented rejection/error modal inside the UI when the OS blocks
    /// capture, startup permission, or save access (never fails silently in the air).
    pub fn show_rejected(&self, work_area: RectPx, message: &str) {
        if self.hwnd.is_invalid() {
            return;
        }
        let scale = unsafe { GetDpiForWindow(self.hwnd) as f32 / 96.0 }.max(1.0);
        let phase = SavePhase::Rejected(message.to_string());
        let label = format_save_label(&phase);
        let w = measure_compact_width(self.hwnd, &label, scale);
        let h = (46.0 * scale) as i32;
        let x = (work_area.right - w).max(work_area.left);
        let y = (work_area.bottom - h).max(work_area.top);
        let interval_ms = detect_monitor_timer_ms();
        let start_slide_y = (ENTRANCE_SLIDE_DP * scale).round() as i32;

        TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.visible = true;
            st.fading_out = false;
            st.fade_elapsed_ms = 0.0;
            st.fade_in_duration_ms = FADE_IN_MS;
            st.fade_out_duration_ms = FADE_OUT_MS;
            st.fade_start_alpha = MAX_ALPHA;
            st.slide_on_fade_in = true;
            st.alpha = 0;
            st.hovered_target = None;
            st.tracking_leave = false;
            st.buttons.clear();
            st.last_tick = Instant::now();
            st.anchor_right = x + w;
            st.anchor_y = y;
            st.anchor_bottom = y + h;
            st.width = w;
            st.height = h;
            st.save_phase = Some(phase);
            st.pending_saved = None;
            st.text_fade_t = 1.0;
            st.text_fading_out = false;
            st.pending_text_phase = None;
            st.saved_anim_ms = 0.0;
        });

        unsafe {
            let _ = crate::capture::exclude_window_from_capture(self.hwnd);
            let corner = (6.0 * scale) as i32;
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, corner, corner);
            if !rgn.is_invalid() && SetWindowRgn(self.hwnd, rgn, false) == 0 {
                let _ = DeleteObject(rgn);
            }
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), 0, LWA_ALPHA);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y + start_slide_y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(self.hwnd, None, false);
            let _ = UpdateWindow(self.hwnd);
            TOAST_STATE.with(|s| {
                s.borrow_mut().last_tick = Instant::now();
            });
            let _ = SetTimer(self.hwnd, TIMER_TICK_ID, interval_ms, None);
        }
    }

    pub fn show(&self, work_area: RectPx, status: ToastStatus, custom_label: Option<&str>) {
        let scale = unsafe { GetDpiForWindow(self.hwnd) as f32 / 96.0 }.max(1.0);
        let status_w = if status == ToastStatus::ClipboardBusy {
            (142.0 * scale) as i32
        } else {
            (108.0 * scale) as i32
        };
        let max_work_w = (work_area.right - work_area.left).max((360.0 * scale) as i32);
        let (w, h, buttons) =
            build_action_buttons(self.hwnd, custom_label, status_w, max_work_w, scale);
        let x = (work_area.right - w).max(work_area.left);
        let y = (work_area.bottom - h).max(work_area.top);
        let interval_ms = detect_monitor_timer_ms();

        let start_slide_y = (ENTRANCE_SLIDE_DP * scale).round() as i32;
        TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.visible = true;
            st.fading_out = false;
            st.fade_elapsed_ms = 0.0;
            st.fade_in_duration_ms = FADE_IN_MS;
            st.fade_out_duration_ms = FADE_OUT_MS;
            st.fade_start_alpha = MAX_ALPHA;
            st.slide_on_fade_in = true;
            st.alpha = 0;
            st.hovered_target = None;
            st.tracking_leave = false;
            st.last_tick = Instant::now();
            st.countdown.start_toast_countdown(status);
            st.anchor_right = x + w;
            st.anchor_y = y;
            st.anchor_bottom = y + h;
            st.width = w;
            st.height = h;
            st.buttons = buttons;
            st.save_phase = None;
            st.pending_saved = None;
            st.pending_copied = false;
            st.text_fade_t = 1.0;
            st.text_fading_out = false;
            st.pending_text_phase = None;
            st.save_anim_ms = 0.0;
            st.saved_anim_ms = 0.0;
            st.save_bar_start_ms = 0.0;
            st.saved_bar_start_ms = 0.0;
        });

        unsafe {
            let _ = crate::capture::exclude_window_from_capture(self.hwnd);
            let corner = (6.0 * scale) as i32;
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, corner, corner);
            if !rgn.is_invalid() && SetWindowRgn(self.hwnd, rgn, true) == 0 {
                let _ = DeleteObject(rgn);
            }
            // Start at alpha=0 and pre-paint synchronously before fading in so there is zero flash.
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), 0, LWA_ALPHA);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y + start_slide_y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(self.hwnd, None, false);
            let _ = UpdateWindow(self.hwnd);
            TOAST_STATE.with(|s| {
                s.borrow_mut().last_tick = Instant::now();
            });
            let _ = SetTimer(self.hwnd, TIMER_TICK_ID, interval_ms, None);
        }
    }
}

impl Drop for ToastWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_TICK_ID);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

#[cfg(test)]
mod visual_tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::{
        CreateDIBSection, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };

    fn save_hwnd_png(hwnd: HWND, path: &str) {
        let (w, h) = TOAST_STATE.with(|s| {
            let st = s.borrow();
            (st.width.max(1), st.height.max(1))
        });
        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(mem_dc, dib);
            paint_toast_to_dc(hwnd, mem_dc);
            let byte_len = (w as usize) * (h as usize) * 4;
            let raw = std::slice::from_raw_parts(bits as *const u8, byte_len);
            let mut rgba = Vec::with_capacity(byte_len);
            for px in raw.chunks_exact(4) {
                rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
            SelectObject(mem_dc, old);
            let _ = DeleteObject(dib);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            let mut png_bytes = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut png_bytes, w as u32, h as u32);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                let mut writer = enc.write_header().unwrap();
                writer.write_image_data(&rgba).unwrap();
            }
            std::fs::write(path, png_bytes).unwrap();
        }
    }

    #[test]
    #[ignore]
    fn render_custom_save_modal_snapshots() {
        let out_dir = r"C:\Users\gaura\.gemini\antigravity\brain\2f2a63cb-3bf1-4ef5-b7ae-113c02ce3acf\scratch";
        let _ = std::fs::create_dir_all(out_dir);
        let toast = ToastWindow::create(HWND::default()).unwrap();
        let wa = RectPx {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        toast.show(wa, ToastStatus::Captured, Some("Gaurav's Screenshots"));
        TOAST_STATE.with(|s| s.borrow_mut().alpha = MAX_ALPHA);
        save_hwnd_png(toast.hwnd, &format!(r"{out_dir}\custom_01_captured.png"));

        toast.show_saving("Gaurav's Screenshots");
        TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.text_fade_t = 1.0;
            st.save_anim_ms = 560.0;
        });
        save_hwnd_png(toast.hwnd, &format!(r"{out_dir}\custom_02_saving.png"));

        TOAST_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.save_phase = Some(SavePhase::Saved("Gaurav's Screenshots".to_string()));
            st.text_fade_t = 1.0;
            st.text_fading_out = false;
        });
        save_hwnd_png(toast.hwnd, &format!(r"{out_dir}\custom_03_saved.png"));
    }
}
