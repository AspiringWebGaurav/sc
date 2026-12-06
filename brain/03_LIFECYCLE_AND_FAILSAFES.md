# Lifecycle State Machine & Failsafes — `sc`

## Invariants
1. **Bounded RAM (`≤ 1` active frame):** Only one `CapturedFrame` lives in memory; new captures atomically replace it, and dismissing the toast clears it immediately.
2. **Zero-Disk Guarantee:** No file-write path exists outside `save_dialog.rs` after explicit user confirmation.
3. **RAII Handle Safety:** Every Win32 handle (`HDC`, `HBITMAP`, `HFONT`, `HBRUSH`, `HPEN`, `HANDLE`, `HKEY`, `HGLOBAL`, `Clipboard`) is wrapped in a `Drop` guard.

## State Machine
- `Idle` — Waiting on `GetMessageW` (`0%` CPU, `~2–8 MB` RAM).
- `ToastActive` — 3.0s countdown ticking every 30ms; fades in smoothly without focus steal.
- `ToastPaused` — Mouse hovering over toast (`WM_MOUSEMOVE` + `TME_LEAVE`); countdown frozen until `WM_MOUSELEAVE`.
- `SaveDialogOpen` — `Arc<CapturedFrame>` snapshot handed to STA worker thread; toast hidden so hotkeys/tray stay responsive.

## Failsafe Mechanisms
- **Clipboard Contention:** Retries `OpenClipboard` 5×15 ms (`75 ms` max). If still locked, switches toast to amber `Clipboard busy` while retaining `[ Save ]` in RAM.
- **Protected Window Capture:** `BitBlt` tries `SRCCOPY | CAPTUREBLT` and falls back to `SRCCOPY` if a protected/layered window rejects `CAPTUREBLT`.
- **No-Photobomb Re-Capture:** `toast.hide_immediately()` + 25 ms DWM drain runs before capturing if a previous toast was visible.
- **Boot Tray Race:** Non-fatal `Shell_NotifyIconW(NIM_ADD)` at boot; retries via `TaskbarCreated` broadcast and a 2-second retry timer (up to 15 attempts).
- **Hotkey Conflict:** If `Ctrl+Shift+G` is claimed by another app, shows a tray warning instead of crashing.
- **Display / Sleep / Shutdown:** `WM_DISPLAYCHANGE`, `WM_POWERBROADCAST`, `WM_QUERYENDSESSION`, `WM_ENDSESSION` dismiss stale toasts and clean up tray + hotkey cleanly.
