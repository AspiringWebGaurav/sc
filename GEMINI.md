# `sc` Project Directives & Agent Rules

This file mirrors [AGENTS.md](./AGENTS.md) and the [`brain/`](./brain/) folder for `c:\GITHUB\sc`.

## Mandatory Directives

1. **NO BUILDS AT ANY COST:**
   - **NEVER** run `cargo build --release`, `npm run build`, `tauri build`, or any packaging/installer build command.
   - Do **NOT** create release binaries or `.exe` installers until the user explicitly commands to build.
2. **DEV MODE ONLY (`npm run dev`):**
   - The project must run and be testable via `npm run dev`.
   - Keep all verification at code-level (`cargo check` / `npm run dev`).
3. **ZERO SSD WEAR & MINIMALISM:**
   - Captures must remain **100% in RAM** (clipboard by default). Never write temp files to disk.
   - Pure Rust + Win32 (`windows-rs`) only — no Electron, no WebView2, no heavy frameworks.
4. **LOCKED FEATURE SPEC:**
   - Hotkey: `Ctrl + Shift + G` (`RegisterHotKey`).
   - Target: Active monitor under mouse cursor (`MonitorFromPoint`).
   - Output: Immediate Windows Clipboard + polite non-focus-stealing auto-dismiss toast (~3s, pauses on hover) with `[ Save ]` button opening native Windows `Save As` dialog.
   - Startup: Auto-start on Windows boot/restart + minimal system tray icon.
