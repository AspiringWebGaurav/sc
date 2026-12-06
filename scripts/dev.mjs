#!/usr/bin/env node

/**
 * sc — Development Runner, Live Auto-Reload & Process Lifecycle Supervisor
 *
 * 1. Runs `scripts/predev.mjs` to ensure no stale dev `sc.exe` or tray hooks remain.
 * 2. Spawns a detached background watchdog (`scripts/dev-watchdog.mjs`) so abrupt
 *    terminal closure still cleanly detaches `sc.exe` and unmounts its tray icon.
 * 3. Compiles debug binary (`cargo build`, NEVER `--release`) and launches `target\debug\sc.exe`.
 * 4. Watches `src/` and `Cargo.toml` for changes: rebuilds in the background, keeps the
 *    previous instance alive on compile errors, and gracefully hot-swaps on success.
 */

import { execSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';
import {
  REPO_ROOT,
  acquireTeardownLock,
  detachAndCleanDevSc,
  getSessionFilePath,
  readSessionState,
  releaseTeardownLock,
  restoreInstalledSc,
  writeSessionState,
} from './sc-supervisor.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

process.env.NODE_NO_WARNINGS = '1';

const DEBUG_EXE = path.join(
  REPO_ROOT,
  'target',
  'debug',
  process.platform === 'win32' ? 'sc.exe' : 'sc'
);

console.log('\n===============================================================');
console.log('  ⚡ sc (Screen Capture) — Local Dev Environment');
console.log('===============================================================');
console.log(`  📁 Repository:  ${REPO_ROOT}`);
console.log('  🚀 Runtime:     Pure Rust + Native Win32 (Dev Mode Only)');
console.log('  🔁 Live Reload: Watching src/ & Cargo.toml (debug hot-swap)');
console.log('  ⌨️  Hotkey:      Ctrl + Shift + G (Active Monitor -> Clipboard)');
console.log('  💾 SSD Policy:  Zero Disk Writes (100% In-RAM until Save As)');
console.log('  🔄 Watchdog:    Detached Exit Watchdog & Clean Tray Unmount');
console.log('  🛑 To Stop:     Press Ctrl+C once or close terminal to detach');
console.log('===============================================================\n');

const sessionFile = getSessionFilePath();
const sessionToken = `${Date.now()}_${process.pid}`;

// 1. Run Pre-Dev Cleanup
try {
  execSync(`"${process.execPath}" "${path.join(__dirname, 'predev.mjs')}"`, {
    cwd: REPO_ROOT,
    stdio: 'inherit',
    windowsHide: true,
    env: { ...process.env, NODE_NO_WARNINGS: '1' },
  });
} catch {}

// 2. Record active dev session (preserving installedExePath from predev) & launch detached watchdog
const predevState = readSessionState(sessionFile);
const installedExePath = predevState?.installedExePath || null;

writeSessionState(
  {
    sessionToken,
    devPid: process.pid,
    state: 'active',
    installedExePath,
    startedAt: Date.now(),
  },
  sessionFile
);

try {
  const wd = spawn(
    process.execPath,
    [
      path.join(__dirname, 'dev-watchdog.mjs'),
      `--dev-pid=${process.pid}`,
      `--token=${sessionToken}`,
      `--session=${sessionFile}`,
      `--repo=${REPO_ROOT}`,
    ],
    {
      cwd: REPO_ROOT,
      detached: true,
      windowsHide: true,
      stdio: 'ignore',
      env: { ...process.env, NODE_NO_WARNINGS: '1' },
    }
  );
  wd.unref();
} catch {}

let appChild = null;
let buildChild = null;
let hasCleanedUp = false;
let suppressChildExit = false;
let debounceTimer = null;
let isRebuilding = false;
let pendingRebuild = false;
const watchers = [];

function killPidTree(pid) {
  if (!pid) return;
  try {
    if (process.platform === 'win32') {
      execSync(`taskkill /F /T /PID ${pid} 2>nul || exit 0`, {
        windowsHide: true,
        shell: true,
        stdio: 'ignore',
      });
    } else {
      process.kill(pid, 'SIGKILL');
    }
  } catch {}
}

function cleanExit(signal = 'EXIT') {
  if (hasCleanedUp) return;
  hasCleanedUp = true;

  if (debounceTimer) clearTimeout(debounceTimer);
  for (const w of watchers) {
    try {
      w.close();
    } catch {}
  }

  console.log(`\n🛑 Received ${signal}: Detaching sc and unmounting tray/hotkey...`);

  const lockPath = acquireTeardownLock(sessionToken);

  try {
    if (buildChild && buildChild.pid) killPidTree(buildChild.pid);
    detachAndCleanDevSc(REPO_ROOT);
    if (appChild && appChild.pid) killPidTree(appChild.pid);

    const cur = readSessionState(sessionFile);
    if (cur && cur.sessionToken === sessionToken) {
      writeSessionState({ ...cur, state: 'done' }, sessionFile);
    }
    if (restoreInstalledSc(installedExePath)) {
      console.log('🔁 Restored installed sc in system tray.');
    }
  } finally {
    releaseTeardownLock(lockPath);
  }

  console.log('✨ sc detached cleanly (zero orphan processes, zero disk artifacts).\n');
  process.exit(0);
}

for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK']) {
  try {
    process.on(sig, () => cleanExit(sig));
  } catch {}
}
process.on('exit', () => cleanExit('EXIT'));

function launchDebugApp(extraArgs = []) {
  if (hasCleanedUp) return;
  suppressChildExit = false;
  appChild = spawn(DEBUG_EXE, extraArgs, {
    cwd: REPO_ROOT,
    stdio: 'inherit',
    shell: false,
    windowsHide: false,
    env: { ...process.env, SC_DEV_SUPERVISOR: '1' },
  });

  appChild.on('exit', (code) => {
    if (!hasCleanedUp && !suppressChildExit) {
      if (code === 42) {
        console.log('\n🔄 OTA swap complete — restarting fresh sc.exe in terminal...');
        setTimeout(() => {
          if (!hasCleanedUp) launchDebugApp(['--restarted', '--show']);
        }, 250);
        return;
      }
      console.log(`\nℹ️ sc exited (code ${code ?? 0}). Cleaning up session...`);
      cleanExit('CHILD_EXIT');
    }
  });

  appChild.on('error', (err) => {
    if (!hasCleanedUp) {
      console.error('❌ Failed to launch dev binary:', err.message);
      cleanExit('SPAWN_ERROR');
    }
  });
}

function runCargoAsync(args) {
  return new Promise((resolve) => {
    buildChild = spawn('cargo', args, {
      cwd: REPO_ROOT,
      stdio: 'inherit',
      shell: false,
      windowsHide: true,
      env: { ...process.env },
    });
    buildChild.on('exit', (code) => {
      buildChild = null;
      resolve(code === 0);
    });
    buildChild.on('error', () => {
      buildChild = null;
      resolve(false);
    });
  });
}

async function triggerHotSwap(reason) {
  if (hasCleanedUp) return;
  if (isRebuilding) {
    pendingRebuild = true;
    return;
  }

  isRebuilding = true;
  console.log(`\n🔄 Change detected (${reason}) — checking & rebuilding dev binary...`);

  // 1. Type-check while old sc.exe stays running so compile errors never interrupt you.
  const checkOk = await runCargoAsync(['check']);
  if (hasCleanedUp) {
    isRebuilding = false;
    return;
  }
  if (!checkOk) {
    isRebuilding = false;
    console.log('⚠️  Compile error — keeping previous sc instance running.');
    if (pendingRebuild) {
      pendingRebuild = false;
      void triggerHotSwap('queued edit');
    }
    return;
  }

  // 2. Detach running sc.exe to release Windows .exe lock before linking new debug binary.
  suppressChildExit = true;
  detachAndCleanDevSc(REPO_ROOT);
  if (appChild && appChild.pid) {
    killPidTree(appChild.pid);
    appChild = null;
  }

  const buildOk = await runCargoAsync(['build']);
  isRebuilding = false;

  if (hasCleanedUp) return;

  if (buildOk) {
    console.log('✅ Rebuilt — hot-swapping sc...');
    launchDebugApp();
  } else {
    console.log('⚠️  Link failed — waiting for next save.');
  }

  if (pendingRebuild) {
    pendingRebuild = false;
    void triggerHotSwap('queued edit');
  }
}

function startWatchers() {
  const schedule = (file) => {
    if (hasCleanedUp) return;
    if (debounceTimer) clearTimeout(debounceTimer);
    debounceTimer = setTimeout(() => {
      void triggerHotSwap(file || 'src');
    }, 250);
  };

  try {
    const srcWatcher = fs.watch(
      path.join(REPO_ROOT, 'src'),
      { recursive: true },
      (_event, filename) => {
        if (!filename || filename.endsWith('.rs')) {
          schedule(filename ? `src/${filename}` : 'src');
        }
      }
    );
    watchers.push(srcWatcher);
  } catch {}

  try {
    const cargoWatcher = fs.watch(path.join(REPO_ROOT, 'Cargo.toml'), () => {
      schedule('Cargo.toml');
    });
    watchers.push(cargoWatcher);
  } catch {}
}

// Initial debug build + launch
(async () => {
  const ok = await runCargoAsync(['build']);
  if (hasCleanedUp) return;
  if (!ok) {
    console.error('❌ Initial cargo build failed.');
    cleanExit('BUILD_FAILED');
    return;
  }
  startWatchers();
  launchDebugApp();
})();
