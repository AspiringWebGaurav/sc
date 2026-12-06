use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, EnumDisplaySettingsW, FillRect,
    IntersectClipRect, InvalidateRect, LineTo, MoveToEx, RestoreDC, SaveDC, SelectObject,
    SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DEVMODEW, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOCLIP, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    ENUM_CURRENT_SETTINGS, FF_MODERN, FF_SWISS, FW_BOLD, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD,
    HBRUSH, HDC, HFONT, HGDIOBJ, HPEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, ShellExecuteW, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, GetClientRect, GetWindowRect,
    KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SendMessageW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, HICON, ICON_BIG, ICON_SMALL,
    IDC_ARROW, IDC_HAND, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOWNORMAL, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SETICON,
    WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_WINDOWEDGE, WS_SYSMENU, WS_VISIBLE,
};

static UI_OPEN: AtomicBool = AtomicBool::new(false);
static UI_HWND: AtomicIsize = AtomicIsize::new(0);

use crate::{
    config, state, tray,
    tray::{IDM_CAPTURE_NOW, IDM_SNIP_AREA},
    updater,
    updater::OtaStage,
};

const BASE_W: f32 = 560.0;
const BASE_H: f32 = 492.0;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const WM_SYSCOMMAND: u32 = 0x0112;
const WM_ACTIVATE: u32 = 0x0006;
const HTCAPTION: usize = 2;
const SC_MOVE: usize = 0xF010;
const TIMER_KEY_ANIM_ID: usize = 1;
const TIMER_SCROLL_ANIM_ID: usize = 2;
const KEY_ANIM_INTERVAL_MS: u32 = 45;
const KEY_ANIM_CYCLE_MS: u32 = 2000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavPage {
    Capture,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitId {
    NavCapture,
    NavSettings,
    FooterTerms,
    FooterPrivacy,
    FooterDeveloper,
    CaptureNow,
    SnipArea,
    GoSettings,
    ChooseFolder,
    ClearFolder,
    CycleAutoSave,
    ToggleIncludeCursor,
    CycleCaptureDelay,
    ToggleCaptureSound,
    DismissError,
}

#[derive(Clone)]
struct HitZone {
    id: HitId,
    rect: RECT,
}

struct UiState {
    hwnd: HWND,
    controller_hwnd: HWND,
    app_icon: HICON,
    page: NavPage,
    hovered: Option<HitId>,
    snip_row_hovered: bool,
    snip_row_rect: RECT,
    tracking_leave: bool,
    zones: Vec<HitZone>,
    anim_ms: u32,
    settings_scroll: f32,
    settings_target_scroll: f32,
    settings_max_scroll: i32,
    scroll_last_tick: Option<std::time::Instant>,
    last_activate_ota: Option<std::time::Instant>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            controller_hwnd: HWND::default(),
            app_icon: HICON::default(),
            page: NavPage::Capture,
            hovered: None,
            snip_row_hovered: false,
            snip_row_rect: RECT::default(),
            tracking_leave: false,
            zones: Vec::new(),
            anim_ms: 0,
            settings_scroll: 0.0,
            settings_target_scroll: 0.0,
            settings_max_scroll: 0,
            scroll_last_tick: None,
            last_activate_ota: None,
        }
    }
}

thread_local! {
    static UI: RefCell<UiState> = RefCell::new(UiState::default());
}

struct CoUninitGuard;
impl Drop for CoUninitGuard {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

struct CoTaskMemGuard(windows::core::PWSTR);
impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 .0 as *const _));
            }
        }
    }
}

struct GdiFont(HFONT);
impl Drop for GdiFont {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

struct GdiBrush(HBRUSH);
impl Drop for GdiBrush {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

struct GdiPen(HPEN);
impl Drop for GdiPen {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[derive(Clone, Copy)]
struct Theme {
    bg: u32,
    surface: u32,
    border: u32,
    text: u32,
    muted: u32,
    subtle_bg: u32,
    subtle_hover: u32,
    callout_bg: u32,
    callout_border: u32,
    callout_text: u32,
    primary: u32,
    primary_hover: u32,
    primary_text: u32,
    emerald: u32,
    rose: u32,
    err_bg: u32,
    err_border: u32,
    err_text: u32,
}

fn is_light_theme() -> bool {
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

fn theme() -> Theme {
    if is_light_theme() {
        Theme {
            bg: rgb(255, 255, 255),
            surface: rgb(255, 255, 255),
            border: rgb(228, 228, 231),      // zinc-200
            text: rgb(9, 9, 11),             // zinc-950
            muted: rgb(113, 113, 122),       // zinc-500
            subtle_bg: rgb(250, 250, 250),   // zinc-50
            subtle_hover: rgb(244, 244, 245),// zinc-100
            callout_bg: rgb(240, 249, 255),  // sky-50
            callout_border: rgb(186, 230, 253), // sky-200
            callout_text: rgb(39, 39, 42),   // zinc-800
            primary: rgb(15, 23, 42),        // sharp slate-900 (ScheduleMe crisp dark CTA)
            primary_hover: rgb(30, 41, 59),
            primary_text: rgb(255, 255, 255),
            emerald: rgb(16, 185, 129),
            rose: rgb(225, 29, 72),
            err_bg: rgb(255, 241, 242),
            err_border: rgb(254, 205, 211),
            err_text: rgb(159, 18, 57),
        }
    } else {
        Theme {
            bg: rgb(9, 9, 11),               // zinc-950
            surface: rgb(16, 16, 19),
            border: rgb(39, 39, 42),         // zinc-800
            text: rgb(250, 250, 250),        // zinc-50
            muted: rgb(161, 161, 170),       // zinc-400
            subtle_bg: rgb(24, 24, 27),      // zinc-900
            subtle_hover: rgb(39, 39, 42),   // zinc-800
            callout_bg: rgb(12, 26, 38),
            callout_border: rgb(24, 58, 84),
            callout_text: rgb(186, 230, 253),
            primary: rgb(250, 250, 250),
            primary_hover: rgb(228, 228, 231),
            primary_text: rgb(9, 9, 11),
            emerald: rgb(16, 185, 129),
            rose: rgb(251, 113, 133),
            err_bg: rgb(45, 16, 24),
            err_border: rgb(136, 19, 55),
            err_text: rgb(254, 205, 211),
        }
    }
}

fn make_sans(px: i32, weight: i32) -> GdiFont {
    GdiFont(unsafe {
        CreateFontW(
            px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            w!("Segoe UI"),
        )
    })
}

fn make_mono(px: i32, weight: i32) -> GdiFont {
    GdiFont(unsafe {
        CreateFontW(
            px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_MODERN.0) as u32,
            w!("Cascadia Mono"),
        )
    })
}

fn draw_text(hdc: HDC, text: &str, mut rect: RECT, flags: DRAW_TEXT_FORMAT, color: u32) {
    unsafe {
        SetTextColor(hdc, COLORREF(color));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(hdc, &mut wide, &mut rect, flags | DT_NOPREFIX);
    }
}

fn measure_text_w(hdc: HDC, text: &str) -> i32 {
    unsafe {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        DrawTextW(hdc, &mut wide, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOCLIP | DT_NOPREFIX);
        r.right - r.left
    }
}

/// ScheduleMe signature sharp 0px bordered box.
fn draw_sharp_box(hdc: HDC, r: RECT, fill: u32, border: u32) {
    unsafe {
        let b = GdiBrush(CreateSolidBrush(COLORREF(fill)));
        let p = GdiPen(CreatePen(PS_SOLID, 1, COLORREF(border)));
        FillRect(hdc, &r, b.0);
        let old_p = SelectObject(hdc, p.0);
        let _ = MoveToEx(hdc, r.left, r.top, None);
        let _ = LineTo(hdc, r.right - 1, r.top);
        let _ = LineTo(hdc, r.right - 1, r.bottom - 1);
        let _ = LineTo(hdc, r.left, r.bottom - 1);
        let _ = LineTo(hdc, r.left, r.top);
        SelectObject(hdc, old_p);
    }
}

fn draw_hline(hdc: HDC, left: i32, right: i32, y: i32, color: u32) {
    unsafe {
        let p = GdiPen(CreatePen(PS_SOLID, 1, COLORREF(color)));
        let old_p = SelectObject(hdc, p.0);
        let _ = MoveToEx(hdc, left, y, None);
        let _ = LineTo(hdc, right, y);
        SelectObject(hdc, old_p);
    }
}

fn pick_folder_dialog(owner: HWND) -> Option<PathBuf> {
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).is_err() {
            return None;
        }
    }
    let _co = CoUninitGuard;

    let dialog: IFileOpenDialog =
        match unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL) } {
            Ok(d) => d,
            Err(_) => return None,
        };

    unsafe {
        let Ok(opts) = dialog.GetOptions() else {
            return None;
        };
        if dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
            .is_err()
        {
            return None;
        }
        let _ = dialog.SetTitle(w!("Choose Custom Screenshot Folder"));
        if dialog.Show(owner).is_err() {
            return None;
        }
        let Ok(item) = dialog.GetResult() else {
            return None;
        };
        let Ok(raw_path) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
            return None;
        };
        let _mem = CoTaskMemGuard(raw_path);
        raw_path.to_string().ok().map(PathBuf::from)
    }
}

fn open_external_url(url: windows::core::PCWSTR) {
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            url,
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

fn point_in_rect(pt: POINT, r: RECT) -> bool {
    pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom
}

fn paint_app_ui(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_invalid() {
        return;
    }

    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let scale = unsafe { GetDpiForWindow(hwnd) as f32 / 96.0 }.max(1.0);
    let s = |v: f32| -> i32 { (v * scale).round() as i32 };

    let mut snip_row_rect = RECT::default();
    let mut settings_max_scroll = 0i32;
    let (page, hovered, snip_row_hovered, anim_ms, mut settings_scroll_f) = UI.with(|u| {
        let st = u.borrow();
        (
            st.page,
            st.hovered,
            st.snip_row_hovered,
            st.anim_ms,
            st.settings_scroll,
        )
    });

    let th = theme();
    let mut zones: Vec<HitZone> = Vec::new();

    unsafe {
        let mem_dc = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp: HGDIOBJ = SelectObject(mem_dc, bmp);

        let bg_brush = GdiBrush(CreateSolidBrush(COLORREF(th.bg)));
        FillRect(mem_dc, &rc, bg_brush.0);
        SetBkMode(mem_dc, TRANSPARENT);

        let f_h1 = make_sans(-s(24.0), FW_BOLD.0 as i32);
        let f_row_title = make_sans(-s(13.0), FW_SEMIBOLD.0 as i32);
        let f_body = make_sans(-s(12.0), FW_NORMAL.0 as i32);
        let f_mono_eyebrow = make_mono(-s(10.5), FW_MEDIUM.0 as i32);
        let f_mono_btn = make_mono(-s(11.0), FW_SEMIBOLD.0 as i32);
        let f_nav = make_mono(-s(11.0), FW_MEDIUM.0 as i32);

        let old_font = SelectObject(mem_dc, f_body.0);
        let pad = s(24.0);
        let content_w = w - pad * 2;

        // =========================================================================
        // SYMMETRIC TOP NAV BAR (Single clean nav, no duplicate logo/title)
        // =========================================================================
        let top_h = s(50.0);
        let nav_items = [
            (NavPage::Capture, HitId::NavCapture, "HOME", s(72.0)),
            (NavPage::Settings, HitId::NavSettings, "SETTINGS", s(84.0)),
        ];
        let mut nx = pad;

        SelectObject(mem_dc, f_nav.0);
        for (p_val, id, label, bw) in nav_items {
            let nr = RECT { left: nx, top: s(11.0), right: nx + bw, bottom: s(39.0) };
            let active = page == p_val;
            let fill = if active {
                th.primary
            } else if hovered == Some(id) {
                th.subtle_hover
            } else {
                th.bg
            };
            let border = if active { th.primary } else { th.bg };
            let fg = if active { th.primary_text } else { th.muted };
            draw_sharp_box(mem_dc, nr, fill, border);
            draw_text(mem_dc, label, nr, DT_CENTER | DT_VCENTER | DT_SINGLELINE, fg);
            zones.push(HitZone { id, rect: nr });
            nx += bw + s(6.0);
        }

        let app_err = state::get_app_error();

        // Right-aligned live lifecycle status indicator (Countdown, Error/Denial badge, or READY)
        let delay_rem = crate::pending_delay_secs();
        let delay_label = format!("IN {delay_rem}S");
        let (status_label, status_color) = if delay_rem > 0 {
            (delay_label.as_str(), rgb(217, 119, 6))
        } else {
            match &app_err {
                Some(err) => (err.badge.as_str(), th.rose),
                None => ("READY", th.emerald),
            }
        };
        SelectObject(mem_dc, f_mono_eyebrow.0);
        draw_text(
            mem_dc,
            status_label,
            RECT { left: w - pad - s(140.0), top: s(11.0), right: w - pad, bottom: s(39.0) },
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
            status_color,
        );

        draw_hline(mem_dc, 0, w, top_h, th.border);

        // =========================================================================
        // SYMMETRIC PAGE HEADER (Eyebrow + Bold Title.)
        // =========================================================================
        let (eyebrow, title) = match page {
            NavPage::Capture => ("SCREEN CAPTURE", "Home."),
            NavPage::Settings => ("PREFERENCES", "Settings."),
        };

        SelectObject(mem_dc, f_mono_eyebrow.0);
        draw_text(
            mem_dc,
            eyebrow,
            RECT { left: pad, top: top_h + s(20.0), right: w - pad, bottom: top_h + s(36.0) },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            th.muted,
        );

        SelectObject(mem_dc, f_h1.0);
        draw_text(
            mem_dc,
            title,
            RECT { left: pad, top: top_h + s(36.0), right: w - pad, bottom: top_h + s(68.0) },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            th.text,
        );

        let body_top = top_h + s(82.0);
        let btn_w = s(138.0);
        let btn_h = s(32.0);

        // =========================================================================
        // SYMMETRIC PAGE BODY
        // =========================================================================
        match page {
            NavPage::Capture => {
                // Callout banner (switches to Rose Error State UI if permission/access is denied)
                let callout_r = RECT {
                    left: pad,
                    top: body_top,
                    right: w - pad,
                    bottom: body_top + s(72.0),
                };
                if let Some(err) = &app_err {
                    draw_sharp_box(mem_dc, callout_r, th.err_bg, th.err_border);
                    let dis_w = s(76.0);
                    let dis_r = RECT {
                        left: callout_r.right - s(12.0) - dis_w,
                        top: callout_r.top + (s(72.0) - btn_h) / 2,
                        right: callout_r.right - s(12.0),
                        bottom: callout_r.top + (s(72.0) + btn_h) / 2,
                    };
                    let dis_bg = if hovered == Some(HitId::DismissError) { th.subtle_hover } else { th.surface };
                    draw_sharp_box(mem_dc, dis_r, dis_bg, th.err_border);
                    SelectObject(mem_dc, f_mono_btn.0);
                    draw_text(mem_dc, "DISMISS", dis_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.err_text);
                    zones.push(HitZone { id: HitId::DismissError, rect: dis_r });

                    SelectObject(mem_dc, f_row_title.0);
                    draw_text(
                        mem_dc,
                        &err.title,
                        RECT {
                            left: callout_r.left + s(14.0),
                            top: callout_r.top + s(9.0),
                            right: dis_r.left - s(10.0),
                            bottom: callout_r.top + s(27.0),
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        th.rose,
                    );
                    SelectObject(mem_dc, f_body.0);
                    draw_text(
                        mem_dc,
                        &err.detail,
                        RECT {
                            left: callout_r.left + s(14.0),
                            top: callout_r.top + s(29.0),
                            right: dis_r.left - s(10.0),
                            bottom: callout_r.bottom - s(6.0),
                        },
                        DT_LEFT | DT_WORDBREAK,
                        th.err_text,
                    );
                } else {
                    draw_sharp_box(mem_dc, callout_r, th.callout_bg, th.callout_border);
                    SelectObject(mem_dc, f_row_title.0);
                    draw_text(
                        mem_dc,
                        "Instant screenshot, no clutter",
                        RECT {
                            left: callout_r.left + s(14.0),
                            top: callout_r.top + s(9.0),
                            right: callout_r.right - s(14.0),
                            bottom: callout_r.top + s(27.0),
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                        th.text,
                    );
                    SelectObject(mem_dc, f_body.0);
                    draw_text(
                        mem_dc,
                        "Ctrl + Shift + G captures screen  ·  Ctrl + Shift + G + G snips area.\nCopied to clipboard instantly — nothing saves unless you click.",
                        RECT {
                            left: callout_r.left + s(14.0),
                            top: callout_r.top + s(29.0),
                            right: callout_r.right - s(14.0),
                            bottom: callout_r.bottom - s(6.0),
                        },
                        DT_LEFT | DT_WORDBREAK,
                        th.callout_text,
                    );
                }

                // Divided 3-row symmetric grid (Capture Screen, Snip Area, Extra Save Folder)
                let grid_top = callout_r.bottom + s(12.0);
                let row_h = s(62.0);
                let grid_r = RECT {
                    left: pad,
                    top: grid_top,
                    right: w - pad,
                    bottom: grid_top + row_h * 3,
                };
                draw_sharp_box(mem_dc, grid_r, th.surface, th.border);
                draw_hline(mem_dc, grid_r.left, grid_r.right, grid_top + row_h, th.border);
                draw_hline(mem_dc, grid_r.left, grid_r.right, grid_top + row_h * 2, th.border);

                // Row 1: Capture Screen (Ctrl+Shift+G)
                let r1_btn = RECT {
                    left: grid_r.right - s(16.0) - btn_w,
                    top: grid_top + (row_h - btn_h) / 2,
                    right: grid_r.right - s(16.0),
                    bottom: grid_top + (row_h + btn_h) / 2,
                };
                let cap_bg = if hovered == Some(HitId::CaptureNow) { th.primary_hover } else { th.primary };
                draw_sharp_box(mem_dc, r1_btn, cap_bg, cap_bg);
                SelectObject(mem_dc, f_mono_btn.0);
                draw_text(mem_dc, "CAPTURE NOW", r1_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.primary_text);
                zones.push(HitZone { id: HitId::CaptureNow, rect: r1_btn });

                let r1_left = grid_r.left + s(16.0);
                let r1_right = r1_btn.left - s(12.0);
                SelectObject(mem_dc, f_row_title.0);
                draw_text(
                    mem_dc,
                    "Capture Screen",
                    RECT { left: r1_left, top: grid_top + s(10.0), right: r1_right, bottom: grid_top + s(28.0) },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    th.text,
                );
                let sub_top1 = grid_top + s(32.0);
                let sub_bot1 = grid_top + s(51.0);
                SelectObject(mem_dc, f_body.0);
                let r1_prefix = "Captures screen ";
                let r1_pw = measure_text_w(mem_dc, r1_prefix);
                draw_text(
                    mem_dc,
                    r1_prefix,
                    RECT { left: r1_left, top: sub_top1, right: r1_right, bottom: sub_bot1 },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    th.muted,
                );
                SelectObject(mem_dc, f_mono_eyebrow.0);
                let r1_key = "Ctrl + Shift + G";
                let r1_kw = measure_text_w(mem_dc, r1_key) + s(12.0);
                let r1_kr = RECT {
                    left: r1_left + r1_pw + s(2.0),
                    top: sub_top1 + s(1.0),
                    right: (r1_left + r1_pw + s(2.0) + r1_kw).min(r1_right),
                    bottom: sub_bot1 - s(1.0),
                };
                if r1_kr.right > r1_kr.left + s(20.0) {
                    draw_sharp_box(mem_dc, r1_kr, th.callout_bg, th.callout_border);
                    draw_text(mem_dc, r1_key, r1_kr, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.text);
                }

                // Row 2: Snip Area (Ctrl+Shift+G+G, animates double-press on hover)
                let r2_top = grid_top + row_h;
                snip_row_rect = RECT {
                    left: grid_r.left,
                    top: r2_top,
                    right: grid_r.right,
                    bottom: r2_top + row_h,
                };
                let r2_snip = RECT {
                    left: grid_r.right - s(16.0) - btn_w,
                    top: r2_top + (row_h - btn_h) / 2,
                    right: grid_r.right - s(16.0),
                    bottom: r2_top + (row_h + btn_h) / 2,
                };
                let snip_bg = if hovered == Some(HitId::SnipArea) { th.subtle_hover } else { th.subtle_bg };
                draw_sharp_box(mem_dc, r2_snip, snip_bg, th.border);
                SelectObject(mem_dc, f_mono_btn.0);
                draw_text(mem_dc, "SNIP AREA", r2_snip, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.text);
                zones.push(HitZone { id: HitId::SnipArea, rect: r2_snip });

                let r2_right = r2_snip.left - s(12.0);
                SelectObject(mem_dc, f_row_title.0);
                draw_text(
                    mem_dc,
                    "Snip Area",
                    RECT { left: r1_left, top: r2_top + s(10.0), right: r2_right, bottom: r2_top + s(28.0) },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    th.text,
                );
                let sub_top2 = r2_top + s(32.0);
                let sub_bot2 = r2_top + s(51.0);
                SelectObject(mem_dc, f_body.0);
                let r2_prefix = "Snip ";
                let r2_pw = measure_text_w(mem_dc, r2_prefix);
                draw_text(
                    mem_dc,
                    r2_prefix,
                    RECT { left: r1_left, top: sub_top2, right: r2_right, bottom: sub_bot2 },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    th.muted,
                );

                SelectObject(mem_dc, f_mono_eyebrow.0);
                let mod_key = "Ctrl + Shift";
                let mod_w = measure_text_w(mem_dc, mod_key) + s(10.0);
                let mod_r = RECT {
                    left: r1_left + r2_pw + s(2.0),
                    top: sub_top2 + s(1.0),
                    right: (r1_left + r2_pw + s(2.0) + mod_w).min(r2_right),
                    bottom: sub_bot2 - s(1.0),
                };
                if mod_r.right > mod_r.left + s(20.0) {
                    draw_sharp_box(mem_dc, mod_r, th.callout_bg, th.callout_border);
                    draw_text(mem_dc, mod_key, mod_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.text);
                }

                SelectObject(mem_dc, f_body.0);
                let plus_txt = "+";
                let plus_w = measure_text_w(mem_dc, plus_txt);
                let plus_l = mod_r.right + s(3.0);
                if plus_l + plus_w < r2_right {
                    draw_text(
                        mem_dc,
                        plus_txt,
                        RECT { left: plus_l, top: sub_top2, right: plus_l + plus_w, bottom: sub_bot2 },
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        th.muted,
                    );
                }

                // Animate sequential double-press [G] [G] only while mouse hovers Snip Area row
                let phase = anim_ms % KEY_ANIM_CYCLE_MS;
                let tap1 = snip_row_hovered && phase < 280;
                let tap2 = snip_row_hovered && (440..720).contains(&phase);

                SelectObject(mem_dc, f_mono_eyebrow.0);
                let g_w = measure_text_w(mem_dc, "G") + s(10.0);
                let g1_l = plus_l + plus_w + s(3.0);
                let g1_dy = if tap1 { s(1.0) } else { 0 };
                let g1_r = RECT {
                    left: g1_l,
                    top: sub_top2 + s(1.0) + g1_dy,
                    right: (g1_l + g_w).min(r2_right),
                    bottom: sub_bot2 - s(1.0) + g1_dy,
                };
                if g1_r.right > g1_r.left + s(12.0) {
                    let (bg, bdr, fg) = if tap1 {
                        (th.emerald, th.emerald, rgb(255, 255, 255))
                    } else {
                        (th.callout_bg, th.callout_border, th.text)
                    };
                    draw_sharp_box(mem_dc, g1_r, bg, bdr);
                    draw_text(mem_dc, "G", g1_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, fg);
                }

                let g2_l = g1_r.right + s(3.0);
                let g2_dy = if tap2 { s(1.0) } else { 0 };
                let g2_r = RECT {
                    left: g2_l,
                    top: sub_top2 + s(1.0) + g2_dy,
                    right: (g2_l + g_w).min(r2_right),
                    bottom: sub_bot2 - s(1.0) + g2_dy,
                };
                if g2_r.right > g2_r.left + s(12.0) {
                    let (bg, bdr, fg) = if tap2 {
                        (th.emerald, th.emerald, rgb(255, 255, 255))
                    } else {
                        (th.callout_bg, th.callout_border, th.text)
                    };
                    draw_sharp_box(mem_dc, g2_r, bg, bdr);
                    draw_text(mem_dc, "G", g2_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, fg);
                }

                SelectObject(mem_dc, f_body.0);
                let hint_l = g2_r.right + s(6.0);
                if hint_l + s(24.0) < r2_right {
                    draw_text(
                        mem_dc,
                        "double press G in 1.5s",
                        RECT { left: hint_l, top: sub_top2, right: r2_right, bottom: sub_bot2 },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        th.muted,
                    );
                }

                // Row 3: Custom Save Folder Summary (dynamic Reset + Change when set, Settings when unset)
                let r3_top = grid_top + row_h * 2;
                let custom_dir = config::get_custom_save_dir();
                let text_right = if custom_dir.is_some() {
                    let chg_w = s(76.0);
                    let rst_w = s(68.0);
                    let chg_r = RECT {
                        left: grid_r.right - s(16.0) - chg_w,
                        top: r3_top + (row_h - btn_h) / 2,
                        right: grid_r.right - s(16.0),
                        bottom: r3_top + (row_h + btn_h) / 2,
                    };
                    let rst_r = RECT {
                        left: chg_r.left - s(6.0) - rst_w,
                        top: chg_r.top,
                        right: chg_r.left - s(6.0),
                        bottom: chg_r.bottom,
                    };
                    let rst_bg = if hovered == Some(HitId::ClearFolder) { th.subtle_hover } else { th.subtle_bg };
                    draw_sharp_box(mem_dc, rst_r, rst_bg, th.border);
                    SelectObject(mem_dc, f_mono_btn.0);
                    draw_text(mem_dc, "RESET", rst_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.text);
                    zones.push(HitZone { id: HitId::ClearFolder, rect: rst_r });

                    let chg_bg = if hovered == Some(HitId::ChooseFolder) { th.subtle_hover } else { th.subtle_bg };
                    draw_sharp_box(mem_dc, chg_r, chg_bg, th.border);
                    draw_text(mem_dc, "CHANGE", chg_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.text);
                    zones.push(HitZone { id: HitId::ChooseFolder, rect: chg_r });

                    rst_r.left - s(12.0)
                } else {
                    let r3_btn = RECT {
                        left: grid_r.right - s(16.0) - btn_w,
                        top: r3_top + (row_h - btn_h) / 2,
                        right: grid_r.right - s(16.0),
                        bottom: r3_top + (row_h + btn_h) / 2,
                    };
                    let cfg_bg = if hovered == Some(HitId::GoSettings) { th.subtle_hover } else { th.subtle_bg };
                    draw_sharp_box(mem_dc, r3_btn, cfg_bg, th.border);
                    SelectObject(mem_dc, f_mono_btn.0);
                    draw_text(mem_dc, "SETTINGS", r3_btn, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.text);
                    zones.push(HitZone { id: HitId::GoSettings, rect: r3_btn });
                    r3_btn.left - s(12.0)
                };

                let custom_desc = match custom_dir {
                    Some(p) => p.to_string_lossy().to_string(),
                    None => "Not set — Save As, Downloads & Desktop are ready".to_string(),
                };
                SelectObject(mem_dc, f_row_title.0);
                draw_text(
                    mem_dc,
                    "Extra Save Folder",
                    RECT { left: grid_r.left + s(16.0), top: r3_top + s(11.0), right: text_right, bottom: r3_top + s(29.0) },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    th.text,
                );
                SelectObject(mem_dc, f_body.0);
                draw_text(
                    mem_dc,
                    &custom_desc,
                    RECT { left: grid_r.left + s(16.0), top: r3_top + s(31.0), right: text_right, bottom: r3_top + s(51.0) },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    th.muted,
                );
            }
            NavPage::Settings => {
                // Soft callout banner (or Rose Error State UI if permission/access is denied)
                let callout_r = RECT {
                    left: pad,
                    top: body_top,
                    right: w - pad,
                    bottom: body_top + s(62.0),
                };
                if let Some(err) = &app_err {
                    draw_sharp_box(mem_dc, callout_r, th.err_bg, th.err_border);
                    let dis_w = s(76.0);
                    let dis_r = RECT {
                        left: callout_r.right - s(12.0) - dis_w,
                        top: callout_r.top + (s(62.0) - btn_h) / 2,
                        right: callout_r.right - s(12.0),
                        bottom: callout_r.top + (s(62.0) + btn_h) / 2,
                    };
                    let dis_bg = if hovered == Some(HitId::DismissError) { th.subtle_hover } else { th.surface };
                    draw_sharp_box(mem_dc, dis_r, dis_bg, th.err_border);
                    SelectObject(mem_dc, f_mono_btn.0);
                    draw_text(mem_dc, "DISMISS", dis_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.err_text);
                    zones.push(HitZone { id: HitId::DismissError, rect: dis_r });

                    SelectObject(mem_dc, f_row_title.0);
                    draw_text(
                        mem_dc,
                        &err.title,
                        RECT {
                            left: callout_r.left + s(14.0),
                            top: callout_r.top + s(10.0),
                            right: dis_r.left - s(10.0),
                            bottom: callout_r.top + s(28.0),
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        th.rose,
                    );
                    SelectObject(mem_dc, f_body.0);
                    draw_text(
                        mem_dc,
                        &err.detail,
                        RECT {
                            left: callout_r.left + s(14.0),
                            top: callout_r.top + s(30.0),
                            right: dis_r.left - s(10.0),
                            bottom: callout_r.bottom - s(6.0),
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        th.err_text,
                    );
                } else {
                    draw_sharp_box(mem_dc, callout_r, th.callout_bg, th.callout_border);
                    SelectObject(mem_dc, f_row_title.0);
                    draw_text(
                        mem_dc,
                        "Simple & lightweight",
                        RECT {
                            left: callout_r.left + s(14.0),
                            top: callout_r.top + s(10.0),
                            right: callout_r.right - s(14.0),
                            bottom: callout_r.top + s(28.0),
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                        th.text,
                    );
                    SelectObject(mem_dc, f_body.0);
                    draw_text(
                        mem_dc,
                        "If you pick a custom folder below, it appears as a quick-save button right after you take a screenshot.",
                        RECT {
                            left: callout_r.left + s(14.0),
                            top: callout_r.top + s(30.0),
                            right: callout_r.right - s(14.0),
                            bottom: callout_r.bottom - s(8.0),
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        th.callout_text,
                    );
                }

                // Scrollable 5-row settings viewport matching Home's exact window height
                let grid_top = callout_r.bottom + s(12.0);
                let grid_bottom = h - s(38.0) - s(14.0);
                let viewport_h = (grid_bottom - grid_top).max(s(120.0));
                let row_h = s(62.0);
                let total_h = row_h * 5;
                settings_max_scroll = (total_h - viewport_h).max(0);
                settings_scroll_f = settings_scroll_f.clamp(0.0, settings_max_scroll as f32);
                let settings_scroll = settings_scroll_f.round() as i32;

                let grid_r = RECT {
                    left: pad,
                    top: grid_top,
                    right: w - pad,
                    bottom: grid_bottom,
                };
                draw_sharp_box(mem_dc, grid_r, th.surface, th.border);

                let saved_dc = SaveDC(mem_dc);
                let _ = IntersectClipRect(
                    mem_dc,
                    grid_r.left + 1,
                    grid_r.top + 1,
                    grid_r.right - 1,
                    grid_r.bottom - 1,
                );

                let content_top = grid_top - settings_scroll;
                let sb_pad = if settings_max_scroll > 0 { s(10.0) } else { 0 };
                for idx in 1..5 {
                    let line_y = content_top + row_h * idx;
                    if line_y > grid_r.top && line_y < grid_r.bottom {
                        draw_hline(mem_dc, grid_r.left, grid_r.right, line_y, th.border);
                    }
                }

                let push_clipped_zone = |zones_out: &mut Vec<HitZone>, id: HitId, r: RECT| {
                    let clipped = RECT {
                        left: r.left,
                        top: r.top.max(grid_r.top + 1),
                        right: r.right,
                        bottom: r.bottom.min(grid_r.bottom - 1),
                    };
                    if clipped.bottom > clipped.top {
                        zones_out.push(HitZone { id, rect: clipped });
                    }
                };

                // Helper for single-button toggle / cycle rows
                let draw_toggle_row = |row_idx: i32,
                                       title_txt: &str,
                                       sub_txt: &str,
                                       btn_txt: &str,
                                       active: bool,
                                       hit_id: HitId,
                                       zones_out: &mut Vec<HitZone>| {
                    let r_top = content_top + row_h * row_idx;
                    let btn_r = RECT {
                        left: grid_r.right - s(16.0) - sb_pad - btn_w,
                        top: r_top + (row_h - btn_h) / 2,
                        right: grid_r.right - s(16.0) - sb_pad,
                        bottom: r_top + (row_h + btn_h) / 2,
                    };
                    let btn_bg = if active {
                        th.emerald
                    } else if hovered == Some(hit_id) {
                        th.subtle_hover
                    } else {
                        th.subtle_bg
                    };
                    let btn_border = if active { th.emerald } else { th.border };
                    let btn_fg = if active { rgb(255, 255, 255) } else { th.text };
                    draw_sharp_box(mem_dc, btn_r, btn_bg, btn_border);
                    SelectObject(mem_dc, f_mono_btn.0);
                    draw_text(mem_dc, btn_txt, btn_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, btn_fg);
                    push_clipped_zone(zones_out, hit_id, btn_r);

                    SelectObject(mem_dc, f_row_title.0);
                    draw_text(
                        mem_dc,
                        title_txt,
                        RECT { left: grid_r.left + s(16.0), top: r_top + s(11.0), right: btn_r.left - s(12.0), bottom: r_top + s(29.0) },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                        th.text,
                    );
                    SelectObject(mem_dc, f_body.0);
                    draw_text(
                        mem_dc,
                        sub_txt,
                        RECT { left: grid_r.left + s(16.0), top: r_top + s(31.0), right: btn_r.left - s(12.0), bottom: r_top + s(51.0) },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                        th.muted,
                    );
                };

                // Row 1: Custom Save Folder (Change + Reset when set, Choose when unset)
                let r1_top = content_top;
                let custom_dir = config::get_custom_save_dir();

                let choose_w = if custom_dir.is_some() { s(82.0) } else { btn_w };
                let choose_r = RECT {
                    left: grid_r.right - s(16.0) - sb_pad - choose_w,
                    top: r1_top + (row_h - btn_h) / 2,
                    right: grid_r.right - s(16.0) - sb_pad,
                    bottom: r1_top + (row_h + btn_h) / 2,
                };
                let ch_bg = if hovered == Some(HitId::ChooseFolder) { th.primary_hover } else { th.primary };
                draw_sharp_box(mem_dc, choose_r, ch_bg, ch_bg);
                SelectObject(mem_dc, f_mono_btn.0);
                let choose_label = if custom_dir.is_some() { "CHANGE" } else { "CHOOSE" };
                draw_text(mem_dc, choose_label, choose_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.primary_text);
                push_clipped_zone(&mut zones, HitId::ChooseFolder, choose_r);

                let text_right = if custom_dir.is_some() {
                    let clr_r = RECT {
                        left: choose_r.left - s(6.0) - s(68.0),
                        top: choose_r.top,
                        right: choose_r.left - s(6.0),
                        bottom: choose_r.bottom,
                    };
                    let clr_bg = if hovered == Some(HitId::ClearFolder) { th.subtle_hover } else { th.subtle_bg };
                    draw_sharp_box(mem_dc, clr_r, clr_bg, th.border);
                    draw_text(mem_dc, "RESET", clr_r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, th.text);
                    push_clipped_zone(&mut zones, HitId::ClearFolder, clr_r);
                    clr_r.left - s(12.0)
                } else {
                    choose_r.left - s(12.0)
                };

                let path_str = match &custom_dir {
                    Some(p) => p.to_string_lossy().to_string(),
                    None => "Not set — hidden until you pick a folder".to_string(),
                };
                SelectObject(mem_dc, f_row_title.0);
                draw_text(
                    mem_dc,
                    "Custom Save Folder",
                    RECT { left: grid_r.left + s(16.0), top: r1_top + s(11.0), right: text_right, bottom: r1_top + s(29.0) },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    th.text,
                );
                SelectObject(mem_dc, f_body.0);
                draw_text(
                    mem_dc,
                    &path_str,
                    RECT { left: grid_r.left + s(16.0), top: r1_top + s(31.0), right: text_right, bottom: r1_top + s(51.0) },
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    th.muted,
                );

                // Row 2: Auto-Save Captures
                let auto_save = config::get_auto_save_mode();
                let auto_save_sub = match auto_save {
                    config::AutoSaveMode::Off => "Clipboard only — click toast to save to disk",
                    config::AutoSaveMode::Downloads => "Automatically saves every capture to Downloads",
                    config::AutoSaveMode::Desktop => "Automatically saves every capture to Desktop",
                    config::AutoSaveMode::Custom => "Automatically saves every capture to custom folder",
                };
                draw_toggle_row(
                    1,
                    "Auto-Save Captures",
                    auto_save_sub,
                    auto_save.label(),
                    auto_save != config::AutoSaveMode::Off,
                    HitId::CycleAutoSave,
                    &mut zones,
                );

                // Row 3: Include Mouse Cursor
                let cursor_on = config::get_include_cursor();
                draw_toggle_row(
                    2,
                    "Include Mouse Cursor",
                    if cursor_on {
                        "Mouse pointer is visible in screenshots"
                    } else {
                        "Mouse pointer is hidden in screenshots"
                    },
                    if cursor_on { "ON" } else { "OFF" },
                    cursor_on,
                    HitId::ToggleIncludeCursor,
                    &mut zones,
                );

                // Row 4: Capture Delay
                let delay_secs = config::get_capture_delay_secs();
                let delay_btn = match delay_secs {
                    0 => "INSTANT".to_string(),
                    n => format!("{n} SEC"),
                };
                let delay_sub = match delay_secs {
                    0 => "Captures immediately with no countdown".to_string(),
                    n => format!("Waits {n} seconds before snapping (for menus)"),
                };
                draw_toggle_row(
                    3,
                    "Capture Delay",
                    &delay_sub,
                    &delay_btn,
                    delay_secs > 0,
                    HitId::CycleCaptureDelay,
                    &mut zones,
                );

                // Row 5: Capture Sound
                let sound_on = config::get_capture_sound();
                draw_toggle_row(
                    4,
                    "Capture Sound",
                    if sound_on {
                        "Plays a subtle chime when capture finishes"
                    } else {
                        "Silent capture with no sound"
                    },
                    if sound_on { "ON" } else { "OFF" },
                    sound_on,
                    HitId::ToggleCaptureSound,
                    &mut zones,
                );

                // Minimalist scrollbar thumb inside viewport
                if settings_max_scroll > 0 {
                    let track_top = grid_r.top + s(4.0);
                    let track_bot = grid_r.bottom - s(4.0);
                    let track_h = (track_bot - track_top).max(s(24.0));
                    let thumb_h = ((viewport_h as f32 / total_h as f32) * track_h as f32)
                        .round()
                        .max(s(24.0) as f32) as i32;
                    let max_thumb_travel = (track_h - thumb_h).max(0);
                    let thumb_y = track_top
                        + ((settings_scroll as f32 / settings_max_scroll as f32)
                            * max_thumb_travel as f32)
                            .round() as i32;
                    let thumb_r = RECT {
                        left: grid_r.right - s(7.0),
                        top: thumb_y,
                        right: grid_r.right - s(3.0),
                        bottom: thumb_y + thumb_h,
                    };
                    let thumb_b = GdiBrush(CreateSolidBrush(COLORREF(th.border)));
                    FillRect(mem_dc, &thumb_r, thumb_b.0);
                }

                let _ = RestoreDC(mem_dc, saved_dc);
            }
        }
        // =========================================================================
        // SYMMETRIC FOOTER BAR (Terms • Privacy | ScheduleMe OTA Middle | By Gaurav Patil)
        // =========================================================================
        let foot_y = h - s(38.0);
        draw_hline(mem_dc, 0, w, foot_y, th.border);
        SelectObject(mem_dc, f_mono_eyebrow.0);

        let tr = RECT { left: pad, top: foot_y, right: pad + s(44.0), bottom: h };
        let pr = RECT { left: pad + s(58.0), top: foot_y, right: pad + s(116.0), bottom: h };
        let t_col = if hovered == Some(HitId::FooterTerms) { th.text } else { th.muted };
        let p_col = if hovered == Some(HitId::FooterPrivacy) { th.text } else { th.muted };

        draw_text(mem_dc, "TERMS", tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE, t_col);
        draw_text(
            mem_dc,
            "•",
            RECT { left: pad + s(44.0), top: foot_y, right: pad + s(58.0), bottom: h },
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            th.muted,
        );
        draw_text(mem_dc, "PRIVACY", pr, DT_LEFT | DT_VCENTER | DT_SINGLELINE, p_col);
        zones.push(HitZone { id: HitId::FooterTerms, rect: tr });
        zones.push(HitZone { id: HitId::FooterPrivacy, rect: pr });

        // Middle: ScheduleMe 1:1 OTA Version & Stage Pill
        let ota = updater::current_snapshot();
        let ver_label = format!("V{}", updater::active_display_version());
        let (stage_label, stage_fg, stage_wash, dl_pct): (String, u32, Option<u32>, u8) =
            match &ota.stage {
                OtaStage::Checking => (
                    "CHECKING".to_string(),
                    th.text,
                    Some(th.subtle_hover),
                    0,
                ),
                OtaStage::Available(_) => (
                    "UPDATE AVAILABLE".to_string(),
                    rgb(16, 185, 129),
                    Some(if is_light_theme() { rgb(236, 253, 245) } else { rgb(6, 44, 34) }),
                    0,
                ),
                OtaStage::Downloading(pct) => (
                    format!("DOWNLOADING ({pct}%)"),
                    rgb(16, 185, 129),
                    Some(if is_light_theme() { rgb(236, 253, 245) } else { rgb(6, 44, 34) }),
                    *pct,
                ),
                OtaStage::Verifying => (
                    "VERIFYING".to_string(),
                    rgb(99, 102, 241),
                    Some(if is_light_theme() { rgb(238, 242, 255) } else { rgb(30, 27, 75) }),
                    100,
                ),
                OtaStage::Queued => (
                    "QUEUED".to_string(),
                    rgb(217, 119, 6),
                    Some(if is_light_theme() { rgb(255, 251, 235) } else { rgb(69, 26, 3) }),
                    0,
                ),
                OtaStage::Patching => (
                    "PATCHING".to_string(),
                    rgb(139, 92, 246),
                    Some(if is_light_theme() { rgb(245, 243, 255) } else { rgb(46, 16, 101) }),
                    100,
                ),
                OtaStage::Working => (
                    "WORKING".to_string(),
                    rgb(14, 165, 233),
                    Some(if is_light_theme() { rgb(240, 249, 255) } else { rgb(12, 74, 110) }),
                    100,
                ),
                OtaStage::Restarting => (
                    "RESTARTING".to_string(),
                    rgb(168, 85, 247),
                    Some(if is_light_theme() { rgb(250, 245, 255) } else { rgb(59, 7, 100) }),
                    100,
                ),
                OtaStage::UpToDate if ota.show_result => (
                    "UP TO DATE".to_string(),
                    rgb(16, 185, 129),
                    Some(if is_light_theme() { rgb(236, 253, 245) } else { rgb(6, 44, 34) }),
                    0,
                ),
                OtaStage::Failed if ota.show_result => (
                    "FAILED".to_string(),
                    rgb(225, 29, 72),
                    Some(if is_light_theme() { rgb(255, 241, 242) } else { rgb(76, 5, 25) }),
                    0,
                ),
                _ => (ver_label.clone(), th.muted, None, 0),
            };

        let mid_w = s(154.0);
        let mid_x = (w - mid_w) / 2;
        let ver_r = RECT {
            left: mid_x,
            top: foot_y + s(1.0),
            right: mid_x + mid_w,
            bottom: h,
        };
        if let Some(wash) = stage_wash {
            let wb = GdiBrush(CreateSolidBrush(COLORREF(wash)));
            FillRect(mem_dc, &ver_r, wb.0);
        }
        if dl_pct > 0 {
            let fill_w = ((mid_w as f32) * (dl_pct.min(100) as f32 / 100.0)).round() as i32;
            if fill_w > 0 {
                let bar_b = GdiBrush(CreateSolidBrush(COLORREF(rgb(16, 185, 129))));
                FillRect(
                    mem_dc,
                    &RECT {
                        left: ver_r.left,
                        top: h - s(2.0),
                        right: ver_r.left + fill_w,
                        bottom: h,
                    },
                    bar_b.0,
                );
            }
        }
        draw_text(
            mem_dc,
            &stage_label,
            ver_r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            stage_fg,
        );

        // Right end: Developer portfolio link
        let dev_r = RECT {
            left: w - pad - s(130.0),
            top: foot_y,
            right: w - pad,
            bottom: h,
        };
        let dev_col = if hovered == Some(HitId::FooterDeveloper) { th.text } else { th.muted };
        draw_text(mem_dc, "BY GAURAV PATIL", dev_r, DT_RIGHT | DT_VCENTER | DT_SINGLELINE, dev_col);
        zones.push(HitZone { id: HitId::FooterDeveloper, rect: dev_r });

        let _ = content_w;
        SelectObject(mem_dc, old_font);
        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }

    UI.with(|u| {
        let mut st = u.borrow_mut();
        st.zones = zones;
        st.snip_row_rect = snip_row_rect;
        st.settings_max_scroll = settings_max_scroll;
        st.settings_scroll = settings_scroll_f.clamp(0.0, settings_max_scroll as f32);
        st.settings_target_scroll = st
            .settings_target_scroll
            .clamp(0.0, settings_max_scroll as f32);
    });
}

fn display_frame_interval_ms() -> u32 {
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let hz = unsafe {
        if EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm).as_bool()
            && dm.dmDisplayFrequency >= 60
            && dm.dmDisplayFrequency <= 240
        {
            dm.dmDisplayFrequency
        } else {
            60
        }
    };
    (1000.0 / hz as f32).round().clamp(4.0, 16.0) as u32
}

fn centered_rect(scale: f32) -> (i32, i32, i32, i32) {
    let w = (BASE_W * scale).round() as i32;
    let h = ((BASE_H + 34.0) * scale).round() as i32;
    let wa = crate::capture::active_monitor_work_area();
    let x = wa.left + ((wa.right - wa.left) - w) / 2;
    let y = wa.top + ((wa.bottom - wa.top) - h) / 2;
    (x.max(wa.left), y.max(wa.top), w, h)
}

fn center_window(hwnd: HWND) {
    let scale = unsafe { GetDpiForWindow(hwnd) as f32 / 96.0 }.max(1.0);
    let (x, y, w, h) = centered_rect(scale);
    unsafe {
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

unsafe extern "system" fn app_ui_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCLBUTTONDOWN if wparam.0 == HTCAPTION => LRESULT(0),
        WM_SYSCOMMAND if (wparam.0 & 0xFFF0) == SC_MOVE => LRESULT(0),
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) != 0 {
                let ctrl = UI.with(|u| {
                    let mut st = u.borrow_mut();
                    let now = std::time::Instant::now();
                    let due = st
                        .last_activate_ota
                        .map(|t| now.duration_since(t).as_secs() >= 3)
                        .unwrap_or(true);
                    if due {
                        st.last_activate_ota = Some(now);
                        Some(st.controller_hwnd)
                    } else {
                        None
                    }
                });
                if let Some(c) = ctrl {
                    if !c.is_invalid() {
                        updater::spawn_update_check(false, c);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PAINT => {
            paint_app_ui(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hover = UI.with(|u| u.borrow().hovered.is_some());
            if hover {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            } else if let Ok(cur) = LoadCursorW(None, IDC_ARROW) {
                SetCursor(cur);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let pt = POINT { x, y };
            let (changed, start_anim, stop_anim) = UI.with(|u| {
                let mut st = u.borrow_mut();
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
                let hit = st.zones.iter().find(|z| point_in_rect(pt, z.rect)).map(|z| z.id);
                let row_now = st.page == NavPage::Capture && point_in_rect(pt, st.snip_row_rect);
                let row_prev = st.snip_row_hovered;
                st.snip_row_hovered = row_now;
                if row_now != row_prev {
                    st.anim_ms = 0;
                }
                let diff = hit != st.hovered || row_now != row_prev;
                st.hovered = hit;
                (diff, row_now && !row_prev, !row_now && row_prev)
            });
            if start_anim {
                let _ = SetTimer(hwnd, TIMER_KEY_ANIM_ID, KEY_ANIM_INTERVAL_MS, None);
            } else if stop_anim {
                let _ = KillTimer(hwnd, TIMER_KEY_ANIM_ID);
            }
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let _ = KillTimer(hwnd, TIMER_KEY_ANIM_ID);
            let changed = UI.with(|u| {
                let mut st = u.borrow_mut();
                st.tracking_leave = false;
                let diff = st.hovered.is_some() || st.snip_row_hovered;
                st.hovered = None;
                st.snip_row_hovered = false;
                st.anim_ms = 0;
                diff
            });
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            let scale = unsafe { GetDpiForWindow(hwnd) as f32 / 96.0 }.max(1.0);
            let step = 48.0 * scale;
            let should_start = UI.with(|u| {
                let mut st = u.borrow_mut();
                if st.page != NavPage::Settings || st.settings_max_scroll <= 0 {
                    return false;
                }
                let max_s = st.settings_max_scroll as f32;
                let next_target =
                    (st.settings_target_scroll - (delta as f32 / 120.0) * step).clamp(0.0, max_s);
                if (next_target - st.settings_scroll).abs() < 0.25 {
                    return false;
                }
                st.settings_target_scroll = next_target;
                st.hovered = None;
                if st.scroll_last_tick.is_none() {
                    st.scroll_last_tick = Some(std::time::Instant::now());
                }
                true
            });
            if should_start {
                let interval = display_frame_interval_ms();
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_SCROLL_ANIM_ID, interval, None);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let pt = POINT { x, y };
            let (clicked, ctrl) = UI.with(|u| {
                let st = u.borrow();
                let hit = st.zones.iter().find(|z| point_in_rect(pt, z.rect)).map(|z| z.id);
                (hit, st.controller_hwnd)
            });

            if let Some(id) = clicked {
                match id {
                    HitId::NavCapture => {
                        UI.with(|u| {
                            let mut st = u.borrow_mut();
                            st.page = NavPage::Capture;
                            st.anim_ms = 0;
                        });
                    }
                    HitId::NavSettings | HitId::GoSettings => {
                        let _ = KillTimer(hwnd, TIMER_KEY_ANIM_ID);
                        UI.with(|u| {
                            let mut st = u.borrow_mut();
                            st.page = NavPage::Settings;
                            st.snip_row_hovered = false;
                            st.anim_ms = 0;
                        });
                    }
                    HitId::FooterTerms => open_external_url(w!("https://gauravpatil.site/terms")),
                    HitId::FooterPrivacy => {
                        open_external_url(w!("https://gauravpatil.site/privacy"))
                    }
                    HitId::FooterDeveloper => open_external_url(w!("https://gauravpatil.site")),
                    HitId::ChooseFolder => {
                        if let Some(dir) = pick_folder_dialog(hwnd) {
                            if config::set_custom_save_dir(Some(&dir)).is_err() {
                                state::set_app_error(
                                    "SAVE DENIED",
                                    "Folder permission denied",
                                    "Could not save folder setting. Check app write permissions.",
                                );
                                if !ctrl.is_invalid() {
                                    let _ = PostMessageW(ctrl, crate::WM_APP_ERROR_UI, WPARAM(0), LPARAM(0));
                                }
                            } else {
                                state::clear_app_error();
                            }
                        }
                    }
                    HitId::ClearFolder => {
                        if config::set_custom_save_dir(None).is_err() {
                            state::set_app_error(
                                "SAVE DENIED",
                                "Folder permission denied",
                                "Could not reset folder setting. Check app write permissions.",
                            );
                            if !ctrl.is_invalid() {
                                let _ = PostMessageW(ctrl, crate::WM_APP_ERROR_UI, WPARAM(0), LPARAM(0));
                            }
                        } else {
                            state::clear_app_error();
                        }
                    }
                    HitId::CycleAutoSave => {
                        let has_custom = config::get_custom_save_dir().is_some();
                        let next = config::get_auto_save_mode().next(has_custom);
                        if config::set_auto_save_mode(next).is_err() {
                            state::set_app_error(
                                "SAVE DENIED",
                                "Settings permission denied",
                                "Could not save Auto-Save preference.",
                            );
                        } else {
                            state::clear_app_error();
                        }
                    }
                    HitId::ToggleIncludeCursor => {
                        let next = !config::get_include_cursor();
                        if config::set_include_cursor(next).is_err() {
                            state::set_app_error(
                                "SAVE DENIED",
                                "Settings permission denied",
                                "Could not save Mouse Cursor preference.",
                            );
                        } else {
                            state::clear_app_error();
                        }
                    }
                    HitId::CycleCaptureDelay => {
                        let next = config::next_capture_delay_secs(config::get_capture_delay_secs());
                        if config::set_capture_delay_secs(next).is_err() {
                            state::set_app_error(
                                "SAVE DENIED",
                                "Settings permission denied",
                                "Could not save Capture Delay preference.",
                            );
                        } else {
                            state::clear_app_error();
                        }
                    }
                    HitId::ToggleCaptureSound => {
                        let next = !config::get_capture_sound();
                        if config::set_capture_sound(next).is_err() {
                            state::set_app_error(
                                "SAVE DENIED",
                                "Settings permission denied",
                                "Could not save Capture Sound preference.",
                            );
                        } else {
                            state::clear_app_error();
                        }
                    }
                    HitId::DismissError => {
                        state::clear_app_error();
                    }
                    HitId::CaptureNow => {
                        if !ctrl.is_invalid() {
                            let _ = PostMessageW(ctrl, WM_COMMAND, WPARAM(IDM_CAPTURE_NOW), LPARAM(0));
                        }
                    }
                    HitId::SnipArea => {
                        if !ctrl.is_invalid() {
                            let _ = PostMessageW(ctrl, WM_COMMAND, WPARAM(IDM_SNIP_AREA), LPARAM(0));
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_KEY_ANIM_ID {
                let repaint = UI.with(|u| {
                    let mut st = u.borrow_mut();
                    if st.page == NavPage::Capture && st.snip_row_hovered {
                        st.anim_ms = (st.anim_ms + KEY_ANIM_INTERVAL_MS) % KEY_ANIM_CYCLE_MS;
                        true
                    } else {
                        false
                    }
                });
                if repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    let _ = KillTimer(hwnd, TIMER_KEY_ANIM_ID);
                }
            } else if wparam.0 == TIMER_SCROLL_ANIM_ID {
                let (repaint, keep_running) = UI.with(|u| {
                    let mut st = u.borrow_mut();
                    if st.page != NavPage::Settings || st.settings_max_scroll <= 0 {
                        st.scroll_last_tick = None;
                        return (false, false);
                    }
                    let now = std::time::Instant::now();
                    let dt = st
                        .scroll_last_tick
                        .map(|t| now.saturating_duration_since(t).as_secs_f32())
                        .unwrap_or(0.016)
                        .clamp(0.001, 0.05);
                    st.scroll_last_tick = Some(now);

                    let diff = st.settings_target_scroll - st.settings_scroll;
                    if diff.abs() < 0.35 {
                        st.settings_scroll = st.settings_target_scroll;
                        st.scroll_last_tick = None;
                        (true, false)
                    } else {
                        let alpha = 1.0 - (-dt * 18.0).exp();
                        st.settings_scroll += diff * alpha;
                        (true, true)
                    }
                });
                if !keep_running {
                    let _ = KillTimer(hwnd, TIMER_SCROLL_ANIM_ID);
                }
                if repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_KEY_ANIM_ID);
            let _ = KillTimer(hwnd, TIMER_SCROLL_ANIM_ID);
            UI.with(|u| {
                let mut st = u.borrow_mut();
                if !st.app_icon.is_invalid() {
                    unsafe {
                        let _ = DestroyIcon(st.app_icon);
                    }
                    st.app_icon = HICON::default();
                }
                let ctrl = st.controller_hwnd;
                st.hwnd = HWND::default();
                UI_OPEN.store(false, Ordering::Release);
                UI_HWND.store(0, Ordering::Release);
                st.hovered = None;
                st.zones.clear();
                if !ctrl.is_invalid() {
                    let _ = PostMessageW(ctrl, crate::WM_APP_UI_STATE, WPARAM(0), LPARAM(0));
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Returns true if the App UI window is currently open (safe from any thread).
pub fn is_ui_open() -> bool {
    UI_OPEN.load(Ordering::Acquire)
}

/// Returns the current `(left, top)` screen position of the App UI window if open.
pub fn current_ui_position() -> Option<(i32, i32)> {
    if !is_ui_open() {
        return None;
    }
    let raw = UI_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return None;
    }
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(HWND(raw as *mut _), &mut rc).is_ok() } {
        Some((rc.left, rc.top))
    } else {
        None
    }
}

/// Closes the App UI window if currently open.
pub fn close_if_open() {
    let existing = UI.with(|u| u.borrow().hwnd);
    if !existing.is_invalid() {
        unsafe {
            let _ = DestroyWindow(existing);
        }
    }
}

/// Repaints the App UI if currently open (used when background OTA stage updates).
pub fn invalidate_if_open() {
    let existing = UI.with(|u| u.borrow().hwnd);
    if !existing.is_invalid() {
        unsafe {
            let _ = InvalidateRect(existing, None, false);
        }
    }
}

/// Opens (or brings to foreground) the ScheduleMe-style sharp minimal Win32 App UI.
/// Triggers a silent ScheduleMe-style update check when the UI opens.
/// Uses 0 resources when closed.
pub fn open_settings_window(controller_hwnd: HWND) {
    open_settings_window_at(controller_hwnd, None);
}

/// Opens the App UI window, restoring `pos` `(x, y)` when provided (e.g. after OTA restart).
pub fn open_settings_window_at(controller_hwnd: HWND, pos: Option<(i32, i32)>) {
    crate::power::enter_active_mode();
    let existing = UI.with(|u| u.borrow().hwnd);
    if !existing.is_invalid() {
        UI.with(|u| {
            let mut st = u.borrow_mut();
            st.controller_hwnd = controller_hwnd;
            st.page = NavPage::Capture;
            st.settings_scroll = 0.0;
            st.settings_target_scroll = 0.0;
            st.scroll_last_tick = None;
        });
        center_window(existing);
        unsafe {
            let _ = ShowWindow(existing, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(existing);
            let _ = InvalidateRect(existing, None, false);
        }
        if !controller_hwnd.is_invalid() {
            unsafe {
                let _ = PostMessageW(controller_hwnd, crate::WM_APP_UI_STATE, WPARAM(1), LPARAM(0));
            }
            if !matches!(updater::current_snapshot().stage, OtaStage::UpToDate) {
                updater::spawn_update_check(false, controller_hwnd);
            }
        }
        return;
    }

    let Ok(hinst) = (unsafe { GetModuleHandleW(None) }) else {
        return;
    };
    let app_icon = tray::create_in_memory_tray_icon().unwrap_or_default();
    let class_name = w!("SC_ScheduleMeStyleUiClass");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(app_ui_wnd_proc),
        hInstance: hinst.into(),
        hIcon: app_icon,
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }

    let sys_scale = unsafe { GetDpiForSystem() as f32 / 96.0 }.max(1.0);
    let (cx, cy, w, h) = centered_rect(sys_scale);
    let (x, y) = if let Some((px, py)) = pos {
        let wa = crate::capture::monitor_work_area_near(px + 20, py + 20);
        (
            px.clamp(wa.left, (wa.right - w).max(wa.left)),
            py.clamp(wa.top, (wa.bottom - h).max(wa.top)),
        )
    } else {
        (cx, cy)
    };

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WS_EX_WINDOWEDGE,
            class_name,
            w!("sc"),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            w,
            h,
            None,
            None,
            hinst,
            None,
        )
    }) else {
        if !app_icon.is_invalid() {
            unsafe {
                let _ = DestroyIcon(app_icon);
            }
        }
        return;
    };

    UI.with(|u| {
        let mut st = u.borrow_mut();
        st.hwnd = hwnd;
        st.controller_hwnd = controller_hwnd;
        st.app_icon = app_icon;
        st.page = NavPage::Capture;
    });
    UI_HWND.store(hwnd.0 as isize, Ordering::Release);
    UI_OPEN.store(true, Ordering::Release);

    unsafe {
        let _ = crate::capture::exclude_window_from_capture(hwnd);
        if !app_icon.is_invalid() {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(app_icon.0 as isize));
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(app_icon.0 as isize));
        }
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
    if !controller_hwnd.is_invalid() {
        unsafe {
            let _ = PostMessageW(controller_hwnd, crate::WM_APP_UI_STATE, WPARAM(1), LPARAM(0));
        }
        if !matches!(updater::current_snapshot().stage, OtaStage::UpToDate) {
            updater::spawn_update_check(false, controller_hwnd);
        }
    }
}
