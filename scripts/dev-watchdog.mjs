#!/usr/bin/env node

/**
 * sc — Detached Dev Exit Watchdog
 *
 * Runs silently in the background during `npm run dev`. If the dev terminal is closed
 * or killed abruptly without delivering Ctrl+C signals, this watchdog detects that the
 * parent dev runner exited and cleanly detaches `sc.exe` (unmounting tray + hotkey).
 */

import process from 'node:process';
import {
  REPO_ROOT,
  acquireTeardownLock,
  detachAndCleanDevSc,
  readSessionState,
  releaseTeardownLock,
  restoreInstalledSc,
  writeSessionState,
} from './sc-supervisor.mjs';

function parseArg(prefix) {
  const hit = process.argv.find((a) => a.startsWith(prefix));
  return hit ? hit.slice(prefix.length) : '';
}

const devPid = Number(parseArg('--dev-pid=')) || 0;
const sessionToken = parseArg('--token=');
const sessionFile = parseArg('--session=');
const repoRoot = parseArg('--repo=') || REPO_ROOT;

if (!devPid || !sessionToken || !sessionFile) {
  process.exit(0);
}

for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK']) {
  try {
    process.on(sig, () => {});
  } catch {}
}

function isPidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return Boolean(err && err.code === 'EPERM');
  }
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function monitorLoop() {
  while (true) {
    const state = readSessionState(sessionFile);
    if (!state || state.sessionToken !== sessionToken || state.state === 'done') {
      return;
    }

    if (!isPidAlive(devPid)) {
      await sleep(150);

      const postState = readSessionState(sessionFile);
      if (!postState || postState.sessionToken !== sessionToken || postState.state === 'done') {
        return;
      }

      const lockPath = acquireTeardownLock(sessionToken);
      if (!lockPath) return;

      try {
        detachAndCleanDevSc(repoRoot);
        restoreInstalledSc(postState.installedExePath);
        writeSessionState({ ...postState, state: 'done' }, sessionFile);
      } finally {
        releaseTeardownLock(lockPath);
      }
      return;
    }

    await sleep(350);
  }
}

monitorLoop().catch(() => process.exit(0));
