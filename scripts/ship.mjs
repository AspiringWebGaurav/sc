#!/usr/bin/env node

/**
 * sc — Fast, Low-Load In-Process OTA Release Pipeline (sc.dynamic.ota)
 *
 * Matches Downex's fast OTA shipping architecture:
 *   node scripts/ship.mjs [version|next] [-m "release notes"]
 *
 * Optional flags:
 *   --no-build        Reuse existing target binary if present
 *   --full-lto        Use [profile.release] (ThinLTO) instead of fast [profile.ota]
 *   --jobs <N>        Override Cargo parallel jobs (default: 4)
 *   --fake            Package existing target/debug/sc.exe for dev testing
 *   --task <action>   Attach remote task directive (clean_yourself, quarantine_version, etc.)
 *   --task-id <id>    Explicit remote task ID
 */

import { execSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const pipelineStartMs = Date.now();
const timings = {};
function recordTiming(label, startMs) {
  timings[label] = ((Date.now() - startMs) / 1000).toFixed(2);
}

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const REPO_ROOT = path.resolve(__dirname, '..');

function loadEnvLocal() {
  const envPath = path.join(REPO_ROOT, '.env.local');
  if (!fs.existsSync(envPath)) return;
  for (const line of fs.readFileSync(envPath, 'utf8').split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const eq = trimmed.indexOf('=');
    if (eq === -1) continue;
    const key = trimmed.slice(0, eq).trim();
    let val = trimmed.slice(eq + 1).trim();
    if ((val.startsWith('"') && val.endsWith('"')) || (val.startsWith("'") && val.endsWith("'"))) {
      val = val.slice(1, -1);
    }
    if (key && !(key in process.env)) {
      process.env[key] = val;
    }
  }
}

loadEnvLocal();

const GPHOST_API_KEY = process.env.GPHOST_API_KEY || process.env.VITE_GPHOST_API_KEY;
const GPHOST_APP_SLUG = process.env.GPHOST_APP_SLUG || 'sc';
const GPHOST_FOLDER = process.env.GPHOST_FOLDER || 'sc.dynamic.ota';
const NEW_FOLDER = `${GPHOST_FOLDER}/new`;
const OLD_FOLDER = `${GPHOST_FOLDER}/old`;

if (!GPHOST_API_KEY) {
  console.error('[Error] GPHOST_API_KEY not found in .env.local');
  process.exit(1);
}

function parseSemver(ver) {
  const parts = String(ver || '0.0.0').replace(/^v/i, '').trim().split('.').map(Number);
  if (parts.length !== 3 || parts.some((n) => !Number.isFinite(n) || n < 0)) return null;
  return parts;
}

function compareSemver(a, b) {
  const pa = parseSemver(a) || [0, 0, 0];
  const pb = parseSemver(b) || [0, 0, 0];
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] > pb[i] ? 1 : -1;
  }
  return 0;
}

function maxSemver(...versions) {
  let best = '0.0.1';
  for (const v of versions) {
    if (parseSemver(v) && compareSemver(v, best) > 0) {
      best = v.replace(/^v/i, '').trim();
    }
  }
  return best;
}

function getNextSingleDigitVersion(currentVer) {
  const parts = parseSemver(currentVer) || [0, 0, 1];
  let [major, minor, patch] = parts;
  if (patch < 9) {
    patch += 1;
  } else {
    patch = 0;
    if (minor < 9) {
      minor += 1;
    } else {
      minor = 0;
      major += 1;
    }
  }
  return `${major}.${minor}.${patch}`;
}

const args = process.argv.slice(2);
let explicitVersion = null;
let startIndex = 0;
if (args[0] && !args[0].startsWith('-')) {
  const v = args[0].trim().replace(/^v/i, '');
  if (v.toLowerCase() !== 'next') explicitVersion = v;
  startIndex = 1;
}

let isFake = false;
let skipBuild = false;
let fullLto = false;
let buildJobs = Number(process.env.SC_BUILD_JOBS || 4);
if (!Number.isFinite(buildJobs) || buildJobs < 1) buildJobs = 4;
let customNotes = '';
let taskAction = null;
let taskId = null;

for (let i = startIndex; i < args.length; i++) {
  const a = args[i].toLowerCase();
  if (a === '--fake') isFake = true;
  else if (a === '--no-build') skipBuild = true;
  else if (a === '--full-lto') fullLto = true;
  else if ((a === '--jobs' || a === '-j') && args[i + 1]) {
    const n = Number(args[++i]);
    if (Number.isFinite(n) && n >= 1) buildJobs = Math.floor(n);
  } else if ((a === '-m' || a === '--message' || a === '--notes') && args[i + 1]) {
    customNotes = args[++i];
  } else if ((a === '--task' || a === '--action' || a === '--remote-task') && args[i + 1]) {
    taskAction = args[++i];
  } else if ((a === '--task-id' || a === '--id') && args[i + 1]) {
    taskId = args[++i];
  }
}

const pkgJsonPath = path.join(REPO_ROOT, 'package.json');
const cargoTomlPath = path.join(REPO_ROOT, 'Cargo.toml');
const pkg = JSON.parse(fs.readFileSync(pkgJsonPath, 'utf8'));
const cargoMatch = fs.readFileSync(cargoTomlPath, 'utf8').match(/^version\s*=\s*"([^"]+)"/m);
const cargoVersion = cargoMatch ? cargoMatch[1] : pkg.version;

async function detectRemoteVersion() {
  const candidates = [];
  try {
    const res = await fetchWithRetry(
      `https://gphost.eu.cc/api/v1/releases/${GPHOST_APP_SLUG}/latest?target=windows-x86_64&arch=x86_64&current_version=0.0.0&t=${Date.now()}`,
      {},
      2,
      800
    );
    if (res.ok) {
      const data = await res.json();
      if (data?.version) candidates.push(String(data.version).replace(/^v/i, ''));
    }
  } catch {}

  try {
    const res = await fetchWithRetry(
      `https://gphost.eu.cc/api/v1/files?page=1&limit=100&folder=${encodeURIComponent(NEW_FOLDER)}`,
      { headers: { 'x-api-key': GPHOST_API_KEY } },
      2,
      800
    );
    if (res.ok) {
      const data = await res.json();
      const files = Array.isArray(data) ? data : data.files || data.data || [];
      const re = new RegExp(`^update(\\d+\\.\\d+\\.\\d+)\\.${GPHOST_APP_SLUG}\\.bin$`, 'i');
      for (const f of files) {
        const m = String(f.filename || '').match(re);
        if (m) candidates.push(m[1]);
      }
    }
  } catch {}

  return candidates.length > 0 ? maxSemver(...candidates) : null;
}

let targetVersion = explicitVersion;
let remoteTask = null;

function syncVersions(ver) {
  if (pkg.version !== ver) {
    pkg.version = ver;
    fs.writeFileSync(pkgJsonPath, `${JSON.stringify(pkg, null, 2)}\n`, 'utf8');
  }
  const cargoRaw = fs.readFileSync(cargoTomlPath, 'utf8');
  const nextCargo = cargoRaw.replace(/^version\s*=\s*"[^"]*"/m, `version = "${ver}"`);
  if (nextCargo !== cargoRaw) {
    fs.writeFileSync(cargoTomlPath, nextCargo, 'utf8');
  }
}

async function fetchWithRetry(url, options = {}, maxRetries = 3, delayMs = 1200) {
  let lastErr;
  for (let attempt = 1; attempt <= maxRetries; attempt++) {
    try {
      const res = await fetch(url, options);
      if (res.ok || res.status === 206 || res.status === 404) return res;
      lastErr = new Error(`HTTP ${res.status}: ${res.statusText}`);
    } catch (err) {
      lastErr = err;
    }
    if (attempt < maxRetries) {
      await new Promise((r) => setTimeout(r, delayMs));
    }
  }
  throw lastErr;
}

function signMinisign(payload, version) {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
  const spkiDer = publicKey.export({ type: 'spki', format: 'der' });
  const rawPub = spkiDer.subarray(spkiDer.length - 32);
  const keyId = crypto.randomBytes(8);
  const alg = Buffer.from('Ed', 'ascii');

  const pubB64 = Buffer.concat([alg, keyId, rawPub]).toString('base64');
  const rawSig = crypto.sign(null, payload, privateKey);
  const recB64 = Buffer.concat([alg, keyId, rawSig]).toString('base64');
  const trustedBody = `timestamp:${Math.floor(Date.now() / 1000)}\tfile:update${version}.${GPHOST_APP_SLUG}.bin`;
  const globalSig = crypto.sign(null, Buffer.concat([rawSig, Buffer.from(trustedBody, 'utf8')]), privateKey);

  return {
    publicKey: pubB64,
    signature: [
      'untrusted comment: signature from sc release pipeline',
      recB64,
      `trusted comment: ${trustedBody}`,
      globalSig.toString('base64'),
    ].join('\n'),
  };
}

async function ensureFolders() {
  const mk = (name, parentPath) =>
    fetchWithRetry('https://gphost.eu.cc/api/v1/folders', {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Authorization: `Bearer ${GPHOST_API_KEY}`,
      },
      body: JSON.stringify(parentPath ? { name, parentPath } : { name }),
    }).catch(() => {});

  await mk(GPHOST_FOLDER);
  await Promise.all([mk('base', GPHOST_FOLDER), mk('new', GPHOST_FOLDER), mk('old', GPHOST_FOLDER)]);
}

async function archivePreviousNewFiles(keepFileId) {
  try {
    const res = await fetchWithRetry(
      `https://gphost.eu.cc/api/v1/files?page=1&limit=100&folder=${encodeURIComponent(NEW_FOLDER)}`,
      { headers: { 'x-api-key': GPHOST_API_KEY } }
    );
    if (!res.ok) return;
    const data = await res.json();
    const files = Array.isArray(data) ? data : data.files || data.data || [];
    for (const f of files) {
      if (f.id && f.id !== keepFileId) {
        await fetchWithRetry(`https://gphost.eu.cc/api/v1/files/${f.id}`, {
          method: 'PATCH',
          headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${GPHOST_API_KEY}` },
          body: JSON.stringify({ folder: OLD_FOLDER }),
        }).catch(() => {});
      }
    }
  } catch {}
}

async function main() {
  const remoteVer = await detectRemoteVersion();
  const localVer = maxSemver(pkg.version, cargoVersion);
  const effectiveBase = maxSemver(localVer, remoteVer || '0.0.0');
  if (!targetVersion) {
    targetVersion = getNextSingleDigitVersion(effectiveBase);
  } else if (remoteVer && compareSemver(targetVersion, remoteVer) <= 0) {
    throw new Error(
      `Target v${targetVersion} is not newer than live GPHost release v${remoteVer}. Pass a newer version or use 'next'.`
    );
  }
  remoteTask = taskAction
    ? { task_id: taskId || `task-${Date.now()}`, action: taskAction, target_version: targetVersion }
    : null;
  console.log(
    `[0/4] Version check: local=v${localVer}, gphost=${remoteVer ? `v${remoteVer}` : 'none'} -> shipping v${targetVersion}`
  );

  const tBuild = Date.now();
  let exePath;

  if (isFake) {
    exePath = path.join(REPO_ROOT, 'target', 'debug', 'sc.exe');
    if (!fs.existsSync(exePath)) {
      throw new Error(`Debug binary not found at ${exePath}`);
    }
  } else {
    syncVersions(targetVersion);
    const profileFlag = fullLto ? '--release' : '--profile ota';
    const profileDir = fullLto ? 'release' : 'ota';
    exePath = path.join(REPO_ROOT, 'target', profileDir, 'sc.exe');

    if (!skipBuild || !fs.existsSync(exePath)) {
      console.log(`[1/4] Building sc v${targetVersion} (${profileDir}, -j ${buildJobs})...`);
      execSync(`cargo build ${profileFlag} -j ${buildJobs}`, { cwd: REPO_ROOT, stdio: 'inherit' });
    } else {
      console.log(`[1/4] Reusing existing ${exePath} (--no-build)`);
    }
  }
  recordTiming('build', tBuild);

  const binBuffer = fs.readFileSync(exePath);
  const sha256Hex = crypto.createHash('sha256').update(binBuffer).digest('hex');
  const { publicKey, signature } = signMinisign(binBuffer, targetVersion);
  const uploadName = `update${targetVersion}.${GPHOST_APP_SLUG}.bin`;

  const tFolders = Date.now();
  console.log(`[2/4] Preparing ${GPHOST_FOLDER} folders on GPHost...`);
  await ensureFolders();
  recordTiming('folders', tFolders);

  const tUpload = Date.now();
  console.log(`[3/4] Uploading ${uploadName} (${(binBuffer.length / (1024 * 1024)).toFixed(2)} MB)...`);
  const initRes = await fetchWithRetry('https://gphost.eu.cc/api/v1/upload', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${GPHOST_API_KEY}` },
    body: JSON.stringify({
      filename: uploadName,
      byteSize: binBuffer.length,
      mimeType: 'application/octet-stream',
      folder: NEW_FOLDER,
      noShareLink: true,
      isPermanent: true,
      expiry_preset: 'never',
      overwrite: true,
    }),
  });
  if (!initRes.ok) throw new Error(`Upload init failed: HTTP ${initRes.status}`);
  const { uploadUrl, fileId, completeUrl } = await initRes.json();

  const putRes = await fetchWithRetry(uploadUrl, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/octet-stream' },
    body: binBuffer,
  });
  if (!putRes.ok) throw new Error(`R2 PUT failed: HTTP ${putRes.status}`);

  const compRes = await fetchWithRetry(completeUrl || 'https://gphost.eu.cc/api/v1/complete-upload', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${GPHOST_API_KEY}` },
    body: JSON.stringify({ fileId, noShareLink: true, isPermanent: true }),
  });
  if (!compRes.ok) throw new Error(`Upload complete failed: HTTP ${compRes.status}`);

  await archivePreviousNewFiles(fileId);
  recordTiming('upload', tUpload);

  const tPub = Date.now();
  console.log(`[4/4] Publishing v${targetVersion} manifest to GPHost...`);
  const baseNotes = customNotes || `v${targetVersion} release (SHA-256: ${sha256Hex.slice(0, 12)})`;
  const notes = remoteTask
    ? `${baseNotes}\n<!--__SC_REMOTE_TASK__${JSON.stringify(remoteTask)}__SC_REMOTE_TASK__-->`
    : baseNotes;

  const pubRes = await fetchWithRetry(`https://gphost.eu.cc/api/v1/releases/${GPHOST_APP_SLUG}/publish`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${GPHOST_API_KEY}` },
    body: JSON.stringify({
      version: targetVersion,
      binaryFileId: fileId,
      signature,
      publicKey,
      notes,
      force: true,
      allowOverwrite: true,
      ...(remoteTask ? { remote_task: remoteTask } : {}),
    }),
  });
  if (!pubRes.ok) throw new Error(`Publish failed: HTTP ${pubRes.status}`);
  const pubJson = await pubRes.json();
  recordTiming('publish', tPub);

  const totalSec = ((Date.now() - pipelineStartMs) / 1000).toFixed(2);
  console.log(`\n✅ Published sc v${targetVersion} in ${totalSec}s (build=${timings.build}s, upload=${timings.upload}s, publish=${timings.publish}s)`);
  console.log(`   File ID: ${fileId}`);
  if (pubJson?.url) console.log(`   Download URL: ${pubJson.url}`);
}

main().catch((err) => {
  console.error('❌ Ship failed:', err.message || err);
  process.exit(1);
});
