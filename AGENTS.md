# `sc` Project Directives & Agent Rules

This file is automatically read by coding agents working in `c:\GITHUB\sc`.
Full architecture, lifecycles, and policies are maintained in the [`brain/`](./brain/) folder:
- [brain/01_VISION_AND_SPEC.md](./brain/01_VISION_AND_SPEC.md)
- [brain/02_ARCHITECTURE_AND_STACK.md](./brain/02_ARCHITECTURE_AND_STACK.md)
- [brain/03_LIFECYCLE_AND_FAILSAFES.md](./brain/03_LIFECYCLE_AND_FAILSAFES.md)
- [brain/04_DEV_AND_NO_BUILD_POLICY.md](./brain/04_DEV_AND_NO_BUILD_POLICY.md)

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
5. **FRESH CLONE & VAULT DECRYPT DIRECTIVE (`sc-vault.enc`):**
   - On a fresh clone, check whether `.env.local` exists. If missing, **do NOT invent placeholder `.env` values** — immediately tell the user: *"Vault detected (`sc-vault.enc`). Enter your vault password to unlock the workspace."*
   - Run `node scripts/vault.mjs unpack --pass "<password>"` only with the password the user provides (never guess). If decryption fails, relay the vault defense response (`"Nice try... go get a life."` on Attempt 1/2; `"Nice try, hacker... go get a life."` if Attempt 2/2 scrambles the vault).
   - Whenever `.env*`, `brain/`, `AGENTS.md`, or `GEMINI.md` change locally, re-pack via `npm run vault:pack`.
