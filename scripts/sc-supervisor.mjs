import { execFileSync, execSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

export const REPO_ROOT = path.resolve(__dirname, '..');

export function getSessionFilePath() {
  return path.join(os.tmpdir(), 'sc-dev-session.json');
}

export function getLockFilePath() {
  return path.join(os.tmpdir(), 'sc-dev-teardown.lock');
}

export function sleepSync(ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    // Busy-wait for short synchronous teardown drains only
  }
}

export function writeSessionState(state, filePath = getSessionFilePath()) {
  try {
    fs.writeFileSync(filePath, JSON.stringify(state, null, 2), 'utf8');
  } catch {}
}

export function readSessionState(filePath = getSessionFilePath()) {
  try {
    if (!fs.existsSync(filePath)) return null;
    return JSON.parse(fs.readFileSync(filePath, 'utf8'));
  } catch {
    return null;
  }
}

export function acquireTeardownLock(sessionToken) {
  const lockPath = getLockFilePath();
  try {
    const fd = fs.openSync(lockPath, 'wx');
    fs.writeFileSync(fd, `${sessionToken}:${process.pid}`, 'utf8');
    fs.closeSync(fd);
    return lockPath;
  } catch {
    return null;
  }
}

export function releaseTeardownLock(lockPath) {
  if (!lockPath) return;
  try {
    if (fs.existsSync(lockPath)) fs.unlinkSync(lockPath);
  } catch {}
}

export function clearStaleLock() {
  try {
    const lockPath = getLockFilePath();
    if (fs.existsSync(lockPath)) fs.unlinkSync(lockPath);
  } catch {}
}

/**
 * Lists running dev `sc.exe` processes whose executable lives inside `<repoRoot>\target\`.
 */
export function listDevScPids(repoRoot = REPO_ROOT) {
  if (process.platform !== 'win32') return [];
  const targetPrefix = path.join(repoRoot, 'target').toLowerCase();
  try {
    const ps = `
      Get-Process -Name 'sc' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.ToLower().StartsWith('${targetPrefix.replace(/'/g, "''")}') } |
        Select-Object -ExpandProperty Id
    `;
    const out = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps], {
      windowsHide: true,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    return out
      .split(/\r?\n/)
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isInteger(n) && n > 0);
  } catch {
    return [];
  }
}

/**
 * Gracefully signals any active `sc` controller window (IDM_EXIT = 1003) so the tray icon
 * unmounts cleanly (NIM_DELETE) and Ctrl+Shift+G is unregistered before falling back to taskkill.
 */
export function detachAndCleanDevSc(repoRoot = REPO_ROOT) {
  if (process.platform !== 'win32') return { graceful: false, killed: 0 };

  const pidsBefore = listDevScPids(repoRoot);
  if (pidsBefore.length === 0) {
    return { graceful: true, killed: 0 };
  }

  let graceful = false;
  try {
    const ps = `
      Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class ScWinMsg {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string cls, string title);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
}
"@
      $h = [ScWinMsg]::FindWindowW("SC_ControllerWindowClass", "sc")
      if ($h -ne [IntPtr]::Zero) {
        [ScWinMsg]::PostMessageW($h, 0x0111, [IntPtr]1003, [IntPtr]::Zero) | Out-Null
        Write-Output "SENT"
      }
    `;
    const res = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps], {
      windowsHide: true,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    if (res.includes('SENT')) {
      for (let i = 0; i < 8; i++) {
        sleepSync(60);
        if (listDevScPids(repoRoot).length === 0) {
          graceful = true;
          break;
        }
      }
    }
  } catch {}

  const remaining = listDevScPids(repoRoot);
  let killed = 0;
  for (const pid of remaining) {
    try {
      execSync(`taskkill /F /T /PID ${pid} 2>nul || exit 0`, {
        windowsHide: true,
        shell: true,
        stdio: 'ignore',
      });
      killed++;
    } catch {}
  }

  return { graceful, killed };
}

/**
 * Finds the installed production `sc.exe` (either currently running outside `<repoRoot>\target\`
 * or installed at `%LOCALAPPDATA%\Programs\sc\sc.exe`).
 */
export function findInstalledScExe(repoRoot = REPO_ROOT) {
  if (process.platform !== 'win32') return null;
  const targetPrefix = path.join(repoRoot, 'target').toLowerCase();
  try {
    const ps = `
      Get-Process -Name 'sc' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and -not $_.Path.ToLower().StartsWith('${targetPrefix.replace(/'/g, "''")}') } |
        Select-Object -First 1 -ExpandProperty Path
    `;
    const runningPath = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps], {
      windowsHide: true,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    }).trim();
    if (runningPath && fs.existsSync(runningPath)) {
      return runningPath;
    }
  } catch {}

  const localApp = process.env.LOCALAPPDATA;
  if (localApp) {
    const defaultInstalled = path.join(localApp, 'Programs', 'sc', 'sc.exe');
    if (fs.existsSync(defaultInstalled)) {
      return defaultInstalled;
    }
  }
  return null;
}

function listInstalledScPids(repoRoot = REPO_ROOT) {
  if (process.platform !== 'win32') return [];
  const targetPrefix = path.join(repoRoot, 'target').toLowerCase();
  try {
    const ps = `
      Get-Process -Name 'sc' -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and -not $_.Path.ToLower().StartsWith('${targetPrefix.replace(/'/g, "''")}') } |
        Select-Object -ExpandProperty Id
    `;
    const out = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps], {
      windowsHide: true,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    return out
      .split(/\r?\n/)
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isInteger(n) && n > 0);
  } catch {
    return [];
  }
}

/**
 * Gracefully detaches any running installed `sc.exe` so dev `sc.exe` can mount the tray & hotkey.
 * Returns `{ detached: boolean, exePath: string | null }`.
 */
export function detachInstalledSc(repoRoot = REPO_ROOT) {
  if (process.platform !== 'win32') return { detached: false, exePath: null };

  const exePath = findInstalledScExe(repoRoot);
  const pids = listInstalledScPids(repoRoot);
  if (pids.length === 0) {
    return { detached: false, exePath };
  }

  try {
    const ps = `
      Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class ScInstWinMsg {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string cls, string title);
  [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
}
"@
      $h = [ScInstWinMsg]::FindWindowW("SC_ControllerWindowClass", "sc")
      if ($h -ne [IntPtr]::Zero) {
        [ScInstWinMsg]::PostMessageW($h, 0x0111, [IntPtr]1003, [IntPtr]::Zero) | Out-Null
      }
    `;
    execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps], {
      windowsHide: true,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'ignore'],
    });
    for (let i = 0; i < 8; i++) {
      sleepSync(60);
      if (listInstalledScPids(repoRoot).length === 0) {
        break;
      }
    }
  } catch {}

  for (const pid of listInstalledScPids(repoRoot)) {
    try {
      execSync(`taskkill /F /T /PID ${pid} 2>nul || exit 0`, {
        windowsHide: true,
        shell: true,
        stdio: 'ignore',
      });
    } catch {}
  }

  return { detached: true, exePath };
}

/**
 * Restores the installed `sc.exe` silently in the system tray after dev detaches.
 */
export function restoreInstalledSc(exePath) {
  if (process.platform !== 'win32' || !exePath || !fs.existsSync(exePath)) {
    return false;
  }
  try {
    const child = spawn(exePath, [], {
      cwd: path.dirname(exePath),
      detached: true,
      windowsHide: true,
      stdio: 'ignore',
    });
    child.unref();
    return true;
  } catch {
    return false;
  }
}

/**
 * Resets stale OTA version marker & debug swap remnants so `npm run dev` always starts fresh at pkg version (0.0.1).
 */
export function resetDevOtaState(repoRoot = REPO_ROOT) {
  if (process.platform !== 'win32') return;
  try {
    execSync('reg delete "HKCU\\Software\\sc" /v LastOtaVersion /f 2>nul || exit 0', {
      windowsHide: true,
      shell: true,
      stdio: 'ignore',
    });
  } catch {}

  const debugDir = path.join(repoRoot, 'target', 'debug');
  for (const name of ['sc.exe.old', 'sc.exe.tmp', 'sc.exe.bad']) {
    try {
      const p = path.join(debugDir, name);
      if (fs.existsSync(p)) fs.unlinkSync(p);
    } catch {}
  }
}
