#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod capture;
mod clipboard;
mod config;
mod flush_engine;
mod power;
mod save_dialog;
mod settings;
mod snip;
mod state;
mod toast;
mod tray;
mod updater;

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    KillTimer, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetTimer,
    TranslateMessage, CW_USEDEFAULT, MSG, WINDOW_EX_STYLE, WM_COMMAND, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_ENDSESSION, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_POWERBROADCAST,
    WM_QUERYENDSESSION, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
};

#[link(name = "user32")]
extern "system" {
    fn MessageBeep(u_type: u32) -> i32;
}

use flush_engine::{FlushDecision, FlushEngine};
use state::{AppLifecycle, LifecyclePhase};
use toast::{
    ToastWindow, SAVE_TARGET_CUSTOM, SAVE_TARGET_DESKTOP, SAVE_TARGET_DOWNLOADS,
    SAVE_TARGET_SAVE_AS, WM_APP_SAVE_TARGET, WM_APP_TOAST_EXPIRED,
};
use tray::{
    TrayIcon, IDM_CAPTURE_NOW, IDM_CYCLE_AUTOSAVE, IDM_CYCLE_DELAY, IDM_EXIT,
    IDM_OPEN_SAVE_FOLDER, IDM_SETTINGS, IDM_SNIP_AREA, IDM_TOGGLE_CURSOR, IDM_TOGGLE_SOUND,
    WM_APP_TRAY,
};

const HOTKEY_CAPTURE_ID: i32 = 1;
const VK_G: u32 = 0x47;
const TIMER_TRAY_RETRY_ID: usize = 99;
const TRAY_RETRY_INTERVAL_MS: u32 = 2000;
const TRAY_MAX_RETRIES: u8 = 15;
const TIMER_CLIPBOARD_FLUSH_ID: usize = 100;
const TIMER_OTA_PERIODIC_ID: usize = 102;
const TIMER_CAPTURE_DELAY_ID: usize = 103;
const SNIP_CHORD_WINDOW: Duration = Duration::from_millis(1500);
const OTA_UI_OPEN_MS: u32 = 15 * 1000;
const WM_CLIPBOARDUPDATE: u32 = 0x031D;
pub const WM_APP_UI_STATE: u32 = 0x8025;
pub const WM_APP_ERROR_UI: u32 = 0x8027;

struct MutexGuard(HANDLE);
impl Drop for MutexGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct HotKeyGuard {
    hwnd: HWND,
    id: i32,
    registered: bool,
}
impl Drop for HotKeyGuard {
    fn drop(&mut self) {
        if self.registered && !self.hwnd.is_invalid() {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, self.id);
            }
        }
    }
}

struct ControllerState {
    lifecycle: AppLifecycle,
    flush_engine: FlushEngine,
    toast: Option<ToastWindow>,
    tray: Option<TrayIcon>,
    taskbar_created_msg: u32,
    tray_retries: u8,
    clipboard_listener_ok: bool,
    notify_tray_on_close: bool,
    last_hotkey_at: Option<Instant>,
    pending_delay_secs: u32,
    pending_delay_is_snip: bool,
}

pub fn pending_delay_secs() -> u32 {
    APP.with(|c| {
        c.borrow()
            .as_ref()
            .map(|a| a.pending_delay_secs)
            .unwrap_or(0)
    })
}

/// Immediate-capture + 1.5s double-G upgrade:
/// - 1st `Ctrl+Shift+G`: returns `false` -> captures & shows `Captured` modal immediately.
/// - 2nd `G` within `1.5s`: returns `true` -> wipes previous capture/modal and opens Region Snip.
fn should_trigger_snip(last_tap: &mut Option<Instant>, now: Instant) -> bool {
    if let Some(prev) = *last_tap {
        if now.saturating_duration_since(prev) <= SNIP_CHORD_WINDOW {
            *last_tap = None;
            return true;
        }
    }
    *last_tap = Some(now);
    false
}

thread_local! {
    static APP: RefCell<Option<ControllerState>> = const { RefCell::new(None) };
}

fn maybe_enter_idle_mode() {
    let toast_idle = APP.with(|c| {
        c.borrow()
            .as_ref()
            .map(|app| app.lifecycle.phase() == LifecyclePhase::Idle)
            .unwrap_or(true)
    });
    if toast_idle && !settings::is_ui_open() {
        power::enter_idle_mode();
    } else {
        power::trim_working_set();
    }
}

fn apply_flush_decision(hwnd: HWND, decision: FlushDecision) {
    match decision {
        FlushDecision::NoOp => {}
        FlushDecision::ArmTimerMs(ms) => unsafe {
            let _ = SetTimer(hwnd, TIMER_CLIPBOARD_FLUSH_ID, ms, None);
        },
        FlushDecision::ReleaseTrackingOnly => {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_CLIPBOARD_FLUSH_ID);
            }
            maybe_enter_idle_mode();
        }
        FlushDecision::FlushClipboardNow { expected_seq } => {
            let flushed = clipboard::flush_clipboard_if_unchanged(hwnd, Some(expected_seq));
            let next = APP.with(|c| {
                c.borrow_mut()
                    .as_mut()
                    .map(|app| app.flush_engine.on_flush_attempt_result(flushed, Instant::now()))
                    .unwrap_or(FlushDecision::NoOp)
            });
            if flushed {
                #[cfg(debug_assertions)]
                println!("[sc] Smart Flush: cleared unused capture from clipboard & trimmed RAM.");
                maybe_enter_idle_mode();
            }
            apply_flush_decision(hwnd, next);
        }
    }
}

fn friendly_capture_error(err: &str) -> &'static str {
    if err.contains("Access is denied") || err.contains("denied") {
        "Capture blocked by system"
    } else if err.contains("BitBlt") || err.contains("GetDC") || err.contains("handle is invalid") {
        "Screen unavailable right now"
    } else {
        "Capture failed — try again"
    }
}

fn prepare_for_new_capture_or_snip(hwnd: HWND) {
    power::enter_active_mode();
    let was_toast_visible = APP.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if let Some(app) = borrow.as_mut() {
            let visible = app.lifecycle.phase() != LifecyclePhase::Idle;
            if let Some(toast) = &app.toast {
                toast.hide_immediately();
            }
            // Flush any previous capture from RAM before allocating the new frame.
            app.lifecycle.force_dismiss();
            app.flush_engine.prepare_for_new_capture();
            visible
        } else {
            false
        }
    });

    unsafe {
        let _ = KillTimer(hwnd, TIMER_CLIPBOARD_FLUSH_ID);
    }
    if was_toast_visible {
        clipboard::trim_process_working_set();
        // Allow DWM to composite out the old toast before BitBlt snaps the screen.
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn show_capture_failure(err: &str) {
    #[cfg(debug_assertions)]
    eprintln!("[sc] Capture failed: {err}");
    let msg = friendly_capture_error(err);
    if err.contains("Access is denied") || err.contains("denied") {
        state::set_app_error(
            "ACCESS DENIED",
            "Screen capture permission denied",
            "Windows or security software blocked screen capture. Check permissions and retry.",
        );
    } else {
        state::set_app_error(
            "CAPTURE ERROR",
            msg,
            "Screen surface is temporarily unavailable. Move cursor to an active display and retry.",
        );
    }
    settings::invalidate_if_open();
    let work_area = capture::active_monitor_work_area();
    let shown = APP.with(|cell| {
        if let Some(app) = cell.borrow().as_ref() {
            if let Some(toast) = &app.toast {
                toast.show_rejected(work_area, msg);
                return true;
            }
        }
        false
    });
    if !shown {
        maybe_enter_idle_mode();
    }
}

fn commit_captured_frame(hwnd: HWND, mut frame: state::CapturedFrame, is_snip: bool) {
    state::clear_app_error();
    settings::invalidate_if_open();
    let clipboard_ok = match clipboard::push_frame_to_clipboard(&mut frame, hwnd) {
        Ok(()) => true,
        Err(e) => {
            #[cfg(debug_assertions)]
            eprintln!("[sc] Clipboard commit failed: {e}");
            let _ = e;
            false
        }
    };

    let clipboard_seq = if clipboard_ok {
        clipboard::current_clipboard_sequence()
    } else {
        0
    };
    frame.release_raw_and_spill_if_large();
    power::trim_working_set();

    #[cfg(debug_assertions)]
    {
        let png_mb = frame
            .png_cache
            .as_ref()
            .map(|b| b.len() as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0);
        println!(
            "[sc] Captured {}x{} ({:.2} MB PNG in RAM, clipboard={})",
            frame.width, frame.height, png_mb, clipboard_ok
        );
    }

    let work_area = frame.monitor_work_area;
    let custom_label = config::get_custom_save_dir()
        .as_deref()
        .map(config::folder_display_label);
    let auto_save_dir = match config::get_auto_save_mode() {
        config::AutoSaveMode::Off => None,
        config::AutoSaveMode::Downloads => config::known_downloads_dir().ok(),
        config::AutoSaveMode::Desktop => config::known_desktop_dir().ok(),
        config::AutoSaveMode::Custom => config::get_custom_save_dir()
            .or_else(|| config::known_downloads_dir().ok()),
    };

    if config::get_capture_sound() {
        unsafe {
            let _ = MessageBeep(0);
        }
    }

    let (decision, auto_save_frame) = APP.with(|cell| {
        if let Some(app) = cell.borrow_mut().as_mut() {
            app.lifecycle.on_capture_complete_with_mode(frame, clipboard_ok, is_snip);
            let arc_frame = if auto_save_dir.is_some() {
                app.lifecycle.active_frame_arc()
            } else {
                None
            };
            let status = app.lifecycle.status();
            if let Some(toast) = &app.toast {
                toast.show(work_area, status, custom_label.as_deref());
            }
            let dec = if clipboard_ok {
                app.flush_engine.on_clipboard_committed(clipboard_seq, Instant::now())
            } else {
                FlushDecision::NoOp
            };
            (dec, arc_frame)
        } else {
            (FlushDecision::NoOp, None)
        }
    });

    if let (Some(dir), Some(arc_frame)) = (auto_save_dir, auto_save_frame) {
        save_dialog::spawn_auto_save(arc_frame, dir, hwnd.0 as isize);
    }

    apply_flush_decision(hwnd, decision);
}

fn execute_capture_now(hwnd: HWND) {
    prepare_for_new_capture_or_snip(hwnd);
    let frame = match capture::capture_active_monitor() {
        Ok(f) => f,
        Err(e) => {
            show_capture_failure(&e);
            return;
        }
    };
    commit_captured_frame(hwnd, frame, false);
}

fn execute_region_snip_now(hwnd: HWND) {
    if snip::is_active() {
        return;
    }
    prepare_for_new_capture_or_snip(hwnd);
    if let Err(e) = snip::start_region_snip(hwnd) {
        show_capture_failure(&e);
    }
}

fn start_or_run_delayed_capture(hwnd: HWND, is_snip: bool) {
    let delay = config::get_capture_delay_secs();
    if delay == 0 {
        if is_snip {
            execute_region_snip_now(hwnd);
        } else {
            execute_capture_now(hwnd);
        }
        return;
    }

    let already_pending = APP.with(|c| {
        if let Some(app) = c.borrow_mut().as_mut() {
            if app.pending_delay_secs > 0 {
                if is_snip && !app.pending_delay_is_snip {
                    app.pending_delay_is_snip = true;
                }
                return true;
            }
            app.pending_delay_secs = delay;
            app.pending_delay_is_snip = is_snip;
        }
        false
    });

    if !already_pending {
        unsafe {
            let _ = SetTimer(hwnd, TIMER_CAPTURE_DELAY_ID, 1000, None);
        }
    }
    settings::invalidate_if_open();
}

fn trigger_capture(hwnd: HWND) {
    start_or_run_delayed_capture(hwnd, false);
}

fn trigger_region_snip(hwnd: HWND) {
    start_or_run_delayed_capture(hwnd, true);
}

fn handle_save_target(hwnd: HWND, target_id: usize) {
    let target_label = match target_id {
        SAVE_TARGET_SAVE_AS => "Save".to_string(),
        SAVE_TARGET_DOWNLOADS => "Downloads".to_string(),
        SAVE_TARGET_DESKTOP => "Desktop".to_string(),
        SAVE_TARGET_CUSTOM => config::get_custom_save_dir()
            .as_deref()
            .map(config::folder_display_label)
            .unwrap_or_else(|| "Folder".to_string()),
        _ => "Save".to_string(),
    };

    let maybe_frame = APP.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if let Some(app) = borrow.as_mut() {
            if let Some(toast) = &app.toast {
                toast.show_saving(&target_label);
            }
            app.lifecycle.take_frame_for_save()
        } else {
            None
        }
    });

    let Some(frame) = maybe_frame else {
        APP.with(|cell| {
            if let Some(app) = cell.borrow().as_ref() {
                if let Some(toast) = &app.toast {
                    toast.hide_immediately();
                }
            }
        });
        return;
    };

    match target_id {
        SAVE_TARGET_SAVE_AS => save_dialog::spawn_save_dialog(frame, hwnd.0 as isize),
        SAVE_TARGET_DOWNLOADS => match config::known_downloads_dir() {
            Ok(dir) => save_dialog::spawn_direct_save(frame, dir, hwnd.0 as isize),
            Err(_) => save_dialog::spawn_save_dialog(frame, hwnd.0 as isize),
        },
        SAVE_TARGET_DESKTOP => match config::known_desktop_dir() {
            Ok(dir) => save_dialog::spawn_direct_save(frame, dir, hwnd.0 as isize),
            Err(_) => save_dialog::spawn_save_dialog(frame, hwnd.0 as isize),
        },
        SAVE_TARGET_CUSTOM => match config::get_custom_save_dir() {
            Some(dir) => save_dialog::spawn_direct_save(frame, dir, hwnd.0 as isize),
            None => save_dialog::spawn_save_dialog(frame, hwnd.0 as isize),
        },
        _ => save_dialog::spawn_save_dialog(frame, hwnd.0 as isize),
    }
}

unsafe extern "system" fn controller_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let taskbar_msg = APP.with(|c| {
        c.borrow()
            .as_ref()
            .map(|a| a.taskbar_created_msg)
            .unwrap_or(0)
    });

    if taskbar_msg != 0 && msg == taskbar_msg {
        // Explorer restarted: re-register tray icon automatically.
        APP.with(|c| {
            if let Some(app) = c.borrow_mut().as_mut() {
                app.tray = None;
                app.tray = TrayIcon::register(hwnd).ok();
            }
        });
        return LRESULT(0);
    }

    match msg {
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_CAPTURE_ID {
                if snip::is_active() {
                    return LRESULT(0);
                }
                let now = Instant::now();
                let is_snip = APP.with(|c| {
                    c.borrow_mut()
                        .as_mut()
                        .map(|app| should_trigger_snip(&mut app.last_hotkey_at, now))
                        .unwrap_or(false)
                });
                if is_snip {
                    trigger_region_snip(hwnd);
                } else {
                    trigger_capture(hwnd);
                }
            }
            LRESULT(0)
        }
        snip::WM_APP_SNIP_DONE => {
            if wparam.0 == 1 {
                if let Some(frame) = snip::take_pending_snip() {
                    commit_captured_frame(hwnd, frame, true);
                } else {
                    maybe_enter_idle_mode();
                }
            } else {
                power::trim_working_set();
                maybe_enter_idle_mode();
            }
            LRESULT(0)
        }
        WM_APP_SAVE_TARGET => {
            handle_save_target(hwnd, wparam.0);
            LRESULT(0)
        }
        WM_APP_TOAST_EXPIRED => {
            APP.with(|c| {
                if let Some(app) = c.borrow_mut().as_mut() {
                    app.lifecycle.force_dismiss();
                }
            });
            maybe_enter_idle_mode();
            LRESULT(0)
        }
        save_dialog::WM_APP_SAVE_DONE => {
            match wparam.0 {
                1 => {
                    state::clear_app_error();
                    settings::invalidate_if_open();
                    APP.with(|c| {
                        if let Some(app) = c.borrow().as_ref() {
                            if let Some(toast) = &app.toast {
                                toast.show_saved();
                            }
                        }
                    });
                }
                3 => {
                    state::set_app_error(
                        "SAVE DENIED",
                        "Folder permission denied",
                        "Windows blocked saving to that folder. Choose another folder or check permissions.",
                    );
                    settings::invalidate_if_open();
                    let work_area = capture::active_monitor_work_area();
                    APP.with(|c| {
                        if let Some(app) = c.borrow().as_ref() {
                            if let Some(toast) = &app.toast {
                                toast.show_rejected(work_area, "Folder permission denied");
                            }
                        }
                    });
                }
                2 => {
                    state::set_app_error(
                        "SAVE FAILED",
                        "Could not save screenshot",
                        "Saving the image failed. Check disk space or try another folder.",
                    );
                    settings::invalidate_if_open();
                    APP.with(|c| {
                        if let Some(app) = c.borrow().as_ref() {
                            if let Some(toast) = &app.toast {
                                toast.show_save_failed();
                            }
                        }
                    });
                }
                _ => {
                    APP.with(|c| {
                        if let Some(app) = c.borrow().as_ref() {
                            if let Some(toast) = &app.toast {
                                toast.hide_immediately();
                            }
                        }
                    });
                }
            }
            if wparam.0 == 0 {
                maybe_enter_idle_mode();
            } else {
                power::trim_working_set();
            }
            LRESULT(0)
        }
        WM_APP_ERROR_UI => {
            settings::invalidate_if_open();
            let title = state::get_app_error()
                .map(|e| e.title)
                .unwrap_or_else(|| "Permission denied".to_string());
            let work_area = capture::active_monitor_work_area();
            APP.with(|c| {
                if let Some(app) = c.borrow().as_ref() {
                    if let Some(toast) = &app.toast {
                        toast.show_rejected(work_area, &title);
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_UI_STATE => {
            if wparam.0 != 0 {
                power::enter_active_mode();
                let _ = SetTimer(hwnd, TIMER_OTA_PERIODIC_ID, OTA_UI_OPEN_MS, None);
            } else {
                // 1:1 ScheduleMe zero-burn tray standby: kill periodic OTA timer when UI is closed.
                let _ = KillTimer(hwnd, TIMER_OTA_PERIODIC_ID);
                APP.with(|c| {
                    if let Some(app) = c.borrow_mut().as_mut() {
                        if app.notify_tray_on_close {
                            app.notify_tray_on_close = false;
                            if let Some(tray) = &app.tray {
                                tray.show_info(
                                    "sc is running in the system tray",
                                    "Ctrl+Shift+G snaps screen · Ctrl+Shift+G+G snips area · Click tray to reopen.",
                                );
                            }
                        }
                    }
                });
                maybe_enter_idle_mode();
            }
            LRESULT(0)
        }
        updater::WM_APP_OTA_STATUS => {
            settings::invalidate_if_open();
            LRESULT(0)
        }
        updater::WM_APP_OTA_SWAP_EXIT => {
            settings::close_if_open();
            let _ = DestroyWindow(hwnd);
            if std::env::var_os("SC_DEV_SUPERVISOR").is_some() {
                std::process::exit(updater::EXIT_CODE_OTA_RESTART);
            }
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_RBUTTONUP {
                APP.with(|c| {
                    if let Some(app) = c.borrow().as_ref() {
                        if let Some(tray) = &app.tray {
                            tray.show_context_menu();
                        }
                    }
                });
            } else if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                settings::open_settings_window(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = (wparam.0 & 0xFFFF) as usize;
            match cmd {
                IDM_CAPTURE_NOW => trigger_capture(hwnd),
                IDM_SNIP_AREA => trigger_region_snip(hwnd),
                IDM_SETTINGS => settings::open_settings_window(hwnd),
                IDM_OPEN_SAVE_FOLDER => {
                    let target = match config::get_auto_save_mode() {
                        config::AutoSaveMode::Desktop => config::known_desktop_dir().ok(),
                        config::AutoSaveMode::Custom => config::get_custom_save_dir()
                            .or_else(|| config::known_downloads_dir().ok()),
                        config::AutoSaveMode::Downloads => config::known_downloads_dir().ok(),
                        config::AutoSaveMode::Off => config::get_custom_save_dir()
                            .or_else(|| config::known_downloads_dir().ok()),
                    };
                    if let Some(dir) = target {
                        let _ = std::fs::create_dir_all(&dir);
                        let mut wide: Vec<u16> = dir.to_string_lossy().encode_utf16().collect();
                        wide.push(0);
                        unsafe {
                            let _ = windows::Win32::UI::Shell::ShellExecuteW(
                                None,
                                w!("open"),
                                windows::core::PCWSTR(wide.as_ptr()),
                                None,
                                None,
                                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
                            );
                        }
                    }
                }
                IDM_TOGGLE_CURSOR => {
                    let next = !config::get_include_cursor();
                    let _ = config::set_include_cursor(next);
                    settings::invalidate_if_open();
                }
                IDM_CYCLE_AUTOSAVE => {
                    let has_custom = config::get_custom_save_dir().is_some();
                    let next = config::get_auto_save_mode().next(has_custom);
                    let _ = config::set_auto_save_mode(next);
                    settings::invalidate_if_open();
                }
                IDM_CYCLE_DELAY => {
                    let next = config::next_capture_delay_secs(config::get_capture_delay_secs());
                    let _ = config::set_capture_delay_secs(next);
                    settings::invalidate_if_open();
                }
                IDM_TOGGLE_SOUND => {
                    let next = !config::get_capture_sound();
                    let _ = config::set_capture_sound(next);
                    settings::invalidate_if_open();
                }
                IDM_EXIT => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLIPBOARDUPDATE => {
            let now_seq = clipboard::current_clipboard_sequence();
            let decision = APP.with(|c| {
                c.borrow_mut()
                    .as_mut()
                    .map(|app| app.flush_engine.on_clipboard_changed(now_seq))
                    .unwrap_or(FlushDecision::NoOp)
            });
            apply_flush_decision(hwnd, decision);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            snip::cancel_if_active();
            APP.with(|c| {
                if let Some(app) = c.borrow_mut().as_mut() {
                    if let Some(toast) = &app.toast {
                        toast.hide_immediately();
                    }
                    app.lifecycle.force_dismiss();
                }
            });
            maybe_enter_idle_mode();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_POWERBROADCAST => {
            snip::cancel_if_active();
            APP.with(|c| {
                if let Some(app) = c.borrow_mut().as_mut() {
                    if let Some(toast) = &app.toast {
                        toast.hide_immediately();
                    }
                    app.lifecycle.force_dismiss();
                }
            });
            let now_seq = clipboard::current_clipboard_sequence();
            let decision = APP.with(|c| {
                c.borrow_mut()
                    .as_mut()
                    .map(|app| app.flush_engine.evaluate_expiry(now_seq, Instant::now()))
                    .unwrap_or(FlushDecision::NoOp)
            });
            apply_flush_decision(hwnd, decision);
            maybe_enter_idle_mode();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                snip::cancel_if_active();
                APP.with(|c| {
                    if let Some(app) = c.borrow_mut().as_mut() {
                        if let Some(toast) = &app.toast {
                            toast.hide_immediately();
                        }
                        app.lifecycle.force_dismiss();
                    }
                });
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TRAY_RETRY_ID {
                let stop_timer = APP.with(|c| {
                    if let Some(app) = c.borrow_mut().as_mut() {
                        if app.tray.is_some() {
                            return true;
                        }
                        if let Ok(t) = TrayIcon::register(hwnd) {
                            app.tray = Some(t);
                            return true;
                        }
                        app.tray_retries = app.tray_retries.saturating_add(1);
                        return app.tray_retries >= TRAY_MAX_RETRIES;
                    }
                    true
                });
                if stop_timer {
                    let _ = KillTimer(hwnd, TIMER_TRAY_RETRY_ID);
                }
            } else if wparam.0 == TIMER_CLIPBOARD_FLUSH_ID {
                let _ = KillTimer(hwnd, TIMER_CLIPBOARD_FLUSH_ID);
                let now_seq = clipboard::current_clipboard_sequence();
                let decision = APP.with(|c| {
                    c.borrow_mut()
                        .as_mut()
                        .map(|app| app.flush_engine.evaluate_expiry(now_seq, Instant::now()))
                        .unwrap_or(FlushDecision::NoOp)
                });
                apply_flush_decision(hwnd, decision);
            } else if wparam.0 == TIMER_OTA_PERIODIC_ID {
                if settings::is_ui_open() {
                    updater::spawn_update_check(false, hwnd);
                }
            } else if wparam.0 == TIMER_CAPTURE_DELAY_ID {
                let action: Option<bool> = APP.with(|c| {
                    if let Some(app) = c.borrow_mut().as_mut() {
                        if app.pending_delay_secs > 1 {
                            app.pending_delay_secs -= 1;
                            return None;
                        }
                        if app.pending_delay_secs == 1 {
                            app.pending_delay_secs = 0;
                            let is_snip = app.pending_delay_is_snip;
                            app.pending_delay_is_snip = false;
                            return Some(is_snip);
                        }
                    }
                    None
                });
                let still_waiting = APP.with(|c| {
                    c.borrow().as_ref().map(|a| a.pending_delay_secs > 0).unwrap_or(false)
                });
                if !still_waiting {
                    let _ = KillTimer(hwnd, TIMER_CAPTURE_DELAY_ID);
                }
                settings::invalidate_if_open();
                if let Some(is_snip) = action {
                    if is_snip {
                        execute_region_snip_now(hwnd);
                    } else {
                        execute_capture_now(hwnd);
                    }
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_TRAY_RETRY_ID);
            let _ = KillTimer(hwnd, TIMER_CLIPBOARD_FLUSH_ID);
            let _ = KillTimer(hwnd, TIMER_OTA_PERIODIC_ID);
            let _ = KillTimer(hwnd, TIMER_CAPTURE_DELAY_ID);
            let owned_seq = APP.with(|c| {
                if let Some(mut app) = c.borrow_mut().take() {
                    if app.clipboard_listener_ok {
                        clipboard::unregister_clipboard_listener(hwnd);
                    }
                    if let Some(toast) = app.toast.take() {
                        toast.hide_immediately();
                        drop(toast);
                    }
                    app.tray.take();
                    app.lifecycle.force_dismiss();
                    app.flush_engine.owned_sequence()
                } else {
                    None
                }
            });
            if let Some(seq) = owned_seq {
                let _ = clipboard::flush_clipboard_if_unchanged(hwnd, Some(seq));
            }
            clipboard::trim_process_working_set();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn run() -> Result<(), String> {
    // 0. Post-OTA restart cleanup (wait for exiting parent & remove .old/.tmp)
    let (just_updated, show_ui, show_pos) = updater::handle_post_restart_cleanup();

    // 1. Single-instance mutex guard (if just_updated, wait briefly for exiting parent to release mutex)
    let mut mutex_handle = unsafe {
        CreateMutexW(None, false, w!("Local\\SC_ScreenCapture_Mutex"))
            .map_err(|e| format!("CreateMutexW failed: {e}"))?
    };
    if just_updated && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        for _ in 0..25 {
            unsafe {
                let _ = CloseHandle(mutex_handle);
            }
            std::thread::sleep(Duration::from_millis(100));
            mutex_handle = unsafe {
                CreateMutexW(None, false, w!("Local\\SC_ScreenCapture_Mutex"))
                    .map_err(|e| format!("CreateMutexW failed: {e}"))?
            };
            if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                break;
            }
        }
    }
    let _mutex_guard = MutexGuard(mutex_handle);
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if let Ok(existing) = unsafe { FindWindowW(w!("SC_ControllerWindowClass"), None) } {
            if !existing.is_invalid() {
                unsafe {
                    let _ = PostMessageW(existing, WM_COMMAND, WPARAM(IDM_SETTINGS), LPARAM(0));
                }
            }
        }
        #[cfg(debug_assertions)]
        println!("[sc] Another instance of sc is already running — opened existing UI.");
        return Ok(());
    }

    // 2. Per-Monitor DPI Awareness v2 & Default Auto-Start ON out of the box
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    autostart::ensure_default_enabled();
    state::cleanup_stale_spill_files();

    // 3. Register controller window (top-level hidden WS_OVERLAPPED so it receives system broadcasts)
    let hinstance = unsafe { GetModuleHandleW(None) }
        .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
    let class_name = w!("SC_ControllerWindowClass");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(controller_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("sc"),
            WS_OVERLAPPED,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )
        .map_err(|e| format!("CreateWindowExW(controller) failed: {e}"))?
    };

    let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let toast = ToastWindow::create(hwnd)?;
    // Tray registration can fail briefly at boot before Explorer's shell is ready;
    // keep running and attach automatically when TaskbarCreated arrives.
    let tray = match TrayIcon::register(hwnd) {
        Ok(t) => Some(t),
        Err(e) => {
            #[cfg(debug_assertions)]
            eprintln!("[sc] Tray deferred (shell not ready): {e}");
            let _ = e;
            None
        }
    };

    // 4. Register Ctrl + Shift + G global hotkey (0% CPU idle)
    let hotkey_ok = unsafe {
        RegisterHotKey(
            hwnd,
            HOTKEY_CAPTURE_ID,
            MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
            VK_G,
        )
        .is_ok()
    };
    let _hotkey_guard = HotKeyGuard {
        hwnd,
        id: HOTKEY_CAPTURE_ID,
        registered: hotkey_ok,
    };

    if !hotkey_ok {
        state::set_app_error(
            "HOTKEY BLOCKED",
            "Shortcut permission blocked",
            "Ctrl+Shift+G is held by another app or blocked. Use Home buttons or tray menu.",
        );
        if let Some(t) = &tray {
            t.show_warning(
                "sc — Hotkey In Use",
                "Ctrl+Shift+G is claimed by another app. Double-click the tray icon to capture.",
            );
        }
    }

    let clipboard_listener_ok = clipboard::register_clipboard_listener(hwnd);
    let tray_missing = tray.is_none();
    APP.with(|c| {
        *c.borrow_mut() = Some(ControllerState {
            lifecycle: AppLifecycle::new(),
            flush_engine: FlushEngine::new(),
            toast: Some(toast),
            tray,
            taskbar_created_msg,
            tray_retries: 0,
            clipboard_listener_ok,
            notify_tray_on_close: show_ui && !just_updated,
            last_hotkey_at: None,
            pending_delay_secs: 0,
            pending_delay_is_snip: false,
        });
    });

    if tray_missing {
        unsafe {
            let _ = SetTimer(hwnd, TIMER_TRAY_RETRY_ID, TRAY_RETRY_INTERVAL_MS, None);
        }
    }
    if just_updated {
        updater::show_post_update_up_to_date(hwnd);
    }
    if show_ui {
        settings::open_settings_window_at(hwnd, show_pos);
    }
    maybe_enter_idle_mode();

    #[cfg(debug_assertions)]
    println!("[sc] Running in dev mode. Press Ctrl+Shift+G to capture active monitor.");

    // 5. Win32 event loop (0% CPU when idle)
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    Ok(())
}

fn main() {
    if let Err(err) = run() {
        #[cfg(debug_assertions)]
        eprintln!("[sc] Fatal error: {err}");
        let _ = err;
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_g_within_1500ms_triggers_snip_and_after_resets() {
        let mut last_tap = None;
        let t0 = Instant::now();

        // 1st tap -> immediate full-screen capture
        assert!(!should_trigger_snip(&mut last_tap, t0));
        // 2nd tap within 1.5s -> triggers region snip & resets
        assert!(should_trigger_snip(&mut last_tap, t0 + Duration::from_millis(1200)));
        assert!(last_tap.is_none());

        // Fresh tap after > 1.5s -> normal capture again
        let t1 = t0 + Duration::from_secs(5);
        assert!(!should_trigger_snip(&mut last_tap, t1));
        assert!(!should_trigger_snip(&mut last_tap, t1 + Duration::from_millis(1600)));
    }
}
