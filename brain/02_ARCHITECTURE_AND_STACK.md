# Architecture & Tech Stack — `sc`

| Layer | Choice | Rationale |
| :--- | :--- | :--- |
| **Language & Runtime** | Pure Rust (`windows` 0.58, `png` 0.17) | Native speed, single tiny binary, zero Electron/WebView2 (`~100 MB+`) overhead. |
| **Global Hotkey** | Win32 `RegisterHotKey` (`Ctrl + Shift + G`) | `0%` CPU idle, no low-level keyboard hook (`WH_KEYBOARD_LL`), zero AV false positives. |
| **Capture Engine** | Win32 `BitBlt` into 32-bit DIB section in RAM | Captures active monitor under cursor (`MonitorFromPoint`) with Per-Monitor DPI v2 accuracy. |
| **Clipboard** | Win32 `CF_DIBV5` (bottom-up 32bpp) | Instant RAM copy (`<5 ms`), compatible with Paint, Word, Chrome, Discord, WhatsApp, Figma. |
| **Floating Toast** | Win32 Layered Window (`WS_EX_TOOLWINDOW \| WS_EX_LAYERED \| WS_EX_NOACTIVATE`) | Double-buffered GDI (zero flicker), auto-matches Windows Light/Dark theme (`AppsUseLightTheme`). |
| **Save As Dialog** | Win32 `IFileSaveDialog` on STA worker thread | Non-blocking modal dialog; encodes PNG in RAM only when confirmed. |
| **System Tray** | Win32 `Shell_NotifyIconW` (in-RAM 32×32 icon) | Zero `.ico` files on disk; right-click menu for Capture, Start with Windows, Exit. |

## Module Map (`src/`)
- `src/state.rs` — `AppLifecycle` FSM, `CapturedFrame`, in-memory PNG encoder, unit tests.
- `src/capture.rs` — Cursor monitor resolution + RAII GDI capture (`CAPTUREBLT` with `SRCCOPY` fallback).
- `src/clipboard.rs` — RAII `ClipboardGuard` / `HGlobalGuard` + 5×15 ms retry commit.
- `src/toast.rs` — Polite layered toast window, hover pause, alpha fade, DPI scaling.
- `src/save_dialog.rs` — Dedicated STA COM thread for `IFileSaveDialog`.
- `src/tray.rs` & `src/autostart.rs` — Programmatic tray icon + `HKCU\...\Run` toggle.
- `src/main.rs` — Single-instance mutex, controller message loop, hotkey & system broadcast handlers.
