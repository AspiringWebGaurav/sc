# Vision & Locked Specification — `sc` (Screen Capture)

`sc` is an ultra-lightweight Windows desktop utility that brings instant, browser-style screen capture (`Ctrl+Shift+S`) to **whatever is currently on the PC screen in front of your eyes**—desktop, browser, games, PDFs, videos, or any app.

## Core Principles
1. **Zero SSD Wear & Tear:**
   - Every capture happens **100% in RAM**.
   - Never write temporary PNGs, BMPs, or cache files to disk during capture.
   - Disk I/O happens **only** if the user clicks **`Save`** and confirms a path in the **`Save As`** dialog.
2. **Zero System Load:**
   - Pure Rust + Native Win32 (`~2–8 MB` RAM idle, `0%` CPU when waiting, `<20 ms` capture).
3. **Auto-Start on Boot / Restart:**
   - Toggleable via the system tray (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

## Locked User Flow
1. Press **`Ctrl + Shift + G`** anywhere on Windows.
2. `sc` detects the **active monitor under the mouse cursor** (`MonitorFromPoint`) and captures it in RAM.
3. Pushes the image immediately to the **Windows Clipboard** (`Ctrl+V` ready).
4. Displays a polite, theme-aware floating toast at the bottom-right of that monitor without stealing focus:
   - Shows **`Captured`** + clickable **`[ Save ]`** button.
   - **Auto-dismisses after 3 seconds** (timer pauses on mouse hover; resets if another capture is triggered).
   - **Ignored:** Toast fades out, image stays in clipboard, **0 bytes written to SSD**.
   - **`Save` clicked:** Opens native Windows **`Save As`** dialog pre-filled with `sc_YYYY-MM-DD_HH-MM-SS.png`. Cancel = 0 bytes written.
