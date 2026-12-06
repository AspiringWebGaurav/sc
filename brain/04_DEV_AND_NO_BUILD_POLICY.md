# Development & No-Build Policy — `sc`

## Mandatory No-Build Directive
1. **NO PRODUCTION BUILDS AT ANY COST:**
   - **NEVER** run `cargo build --release`, `npm run build`, `tauri build`, NSIS packaging, or any `.exe` installer/release command until the user explicitly requests a build.
2. **DEV-MODE ONLY (`npm run dev`):**
   - All testing and live runs execute strictly in dev mode via `npm run dev` (`scripts/dev.mjs` → `cargo run`).

## Dev Process Lifecycle (`scripts/`)
- `scripts/predev.mjs` (`npm run kill:dev`): Gracefully signals `SC_ControllerWindowClass` (`IDM_EXIT`) so the tray icon and `Ctrl+Shift+G` hotkey unmount cleanly before falling back to `taskkill` on `<repo>\target\`.
- `scripts/dev-watchdog.mjs`: Detached background watchdog that monitors the dev terminal PID and automatically detaches `sc.exe` if the terminal is closed or killed abruptly.
- `scripts/dev.mjs`: Prints the dev banner, runs `predev.mjs`, launches the watchdog, and spawns `cargo run` with `shell: false`.

## Future Versioning Rule (When Builds Are Authorized)
- Strict single-digit decimal progression: `0.0.1` → `0.0.2` … `0.0.9` → `0.1.0` → … `0.9.9` → `1.0.0` (never `0.0.10` or `0.10.0`).
