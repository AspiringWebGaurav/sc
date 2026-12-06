#!/usr/bin/env node

/**
 * sc — Pre-Dev Process Lifecycle Coordinator
 *
 * 1. Gracefully detaches any lingering dev `sc.exe` (unmounts tray icon & unregisters hotkey).
 * 2. Force-cleans any orphaned dev processes from `<repo>\target\` without touching other apps.
 * 3. Clears stale teardown locks so `npm run dev` mounts cleanly every time.
 *
 * Usage:
 *   - `node scripts/predev.mjs`            (pre-dev prep before `cargo run`)
 *   - `node scripts/predev.mjs --dev-only` (explicit `npm run kill:dev` cleanup)
 */

import process from 'node:process';
import {
  REPO_ROOT,
  clearStaleLock,
  detachAndCleanDevSc,
  detachInstalledSc,
  getSessionFilePath,
  readSessionState,
  resetDevOtaState,
  restoreInstalledSc,
  sleepSync,
  writeSessionState,
} from './sc-supervisor.mjs';

function main() {
  const args = new Set(process.argv.slice(2));
  const devOnly = args.has('--dev-only');

  clearStaleLock();
  const { graceful, killed } = detachAndCleanDevSc(REPO_ROOT);
  if (killed > 0 || !graceful) {
    sleepSync(120);
  }

  if (devOnly) {
    const prev = readSessionState(getSessionFilePath());
    const restored = prev?.installedExePath ? restoreInstalledSc(prev.installedExePath) : false;
    console.log(
      restored
        ? '🧹 Pre-dev (--dev-only): Detached dev sc and restored installed sc in system tray.'
        : '🧹 Pre-dev (--dev-only): Detached and cleaned all dev sc processes & tray hooks.'
    );
    return;
  }

  const { detached, exePath } = detachInstalledSc(REPO_ROOT);
  resetDevOtaState(REPO_ROOT);
  const prev = readSessionState(getSessionFilePath()) || {};
  writeSessionState({ ...prev, installedExePath: exePath || null }, getSessionFilePath());

  if (detached) {
    console.log('🔄 Pre-dev: Detached installed sc; ready to run dev sc (will restore on exit).');
  } else if (killed > 0) {
    console.log(`🧹 Pre-dev: Cleaned ${killed} lingering dev sc process(es); ready to mount.`);
  } else {
    console.log('✅ Pre-dev: Clean slate verified; ready to mount sc in system tray.');
  }
}

try {
  main();
} catch (err) {
  console.error('❌ Pre-dev error:', err);
  process.exit(1);
}
