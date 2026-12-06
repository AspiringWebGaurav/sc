#!/usr/bin/env node

import fs from 'node:fs';
import path from 'node:path';
import { execSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const rootDir = path.resolve(__dirname, '..');

function loadEnvLocal() {
  const envPath = path.join(rootDir, '.env.local');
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
const GPHOST_API_BASE = process.env.GPHOST_API_BASE || 'https://gphost.eu.cc';
const GPHOST_BASE_SLUG = process.env.GPHOST_BASE_SLUG || 'sc-desktop';
const GPHOST_FOLDER = process.env.GPHOST_FOLDER || 'sc.dynamic.ota';
const GPHOST_BASE_FOLDER = `${GPHOST_FOLDER}/base`;

const installerName = 'scsetup.exe';
const localBaseTarget = path.join('C:\\GITHUB\\all-base-app', installerName);

if (process.argv.includes('--build') || !fs.existsSync(localBaseTarget)) {
  console.log('Building fresh scsetup.exe via build-base.mjs...');
  execSync('node scripts/build-base.mjs', { cwd: rootDir, stdio: 'inherit' });
}

if (process.argv.includes('--local-only')) {
  process.exit(0);
}

if (!GPHOST_API_KEY) throw new Error('Missing GPHOST_API_KEY in .env.local');
if (!fs.existsSync(localBaseTarget)) throw new Error(`Missing ${localBaseTarget}`);

async function ensureBaseFolder() {
  const mk = (name, parentPath) =>
    fetch(`${GPHOST_API_BASE}/api/v1/folders`, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Authorization: `Bearer ${GPHOST_API_KEY}`,
      },
      body: JSON.stringify(parentPath ? { name, parentPath } : { name }),
    }).catch(() => {});

  await mk(GPHOST_FOLDER);
  await mk('base', GPHOST_FOLDER);
}

await ensureBaseFolder();

// Clean up any prior scsetup.exe / sc-desktop records in sc.dynamic.ota/base
try {
  const listRes = await fetch(
    `${GPHOST_API_BASE}/api/v1/files?page=1&limit=50&folder=${encodeURIComponent(GPHOST_BASE_FOLDER)}`,
    { headers: { 'x-api-key': GPHOST_API_KEY } }
  );
  if (listRes.ok) {
    const listData = await listRes.json();
    const files = Array.isArray(listData) ? listData : listData.files || listData.data || [];
    for (const f of files) {
      if (f.id && (f.slug === GPHOST_BASE_SLUG || f.filename === installerName)) {
        await fetch(`${GPHOST_API_BASE}/api/v1/files/${f.id}`, {
          method: 'DELETE',
          headers: { Authorization: `Bearer ${GPHOST_API_KEY}` },
        }).catch(() => {});
      }
    }
  }
} catch {}

const buf = fs.readFileSync(localBaseTarget);
const initRes = await fetch(`${GPHOST_API_BASE}/api/v1/upload`, {
  method: 'POST',
  headers: {
    'Content-Type': 'application/json',
    Authorization: `Bearer ${GPHOST_API_KEY}`,
  },
  body: JSON.stringify({
    filename: installerName,
    byteSize: buf.length,
    mimeType: 'application/vnd.microsoft.portable-executable',
    folder: GPHOST_BASE_FOLDER,
    slug: GPHOST_BASE_SLUG,
    noShareLink: false,
    isPermanent: true,
    expiry_preset: 'never',
    is_release_locked: true,
    overwrite: true,
  }),
});

if (!initRes.ok) {
  const errText = await initRes.text().catch(() => '');
  throw new Error(`Base upload init failed HTTP ${initRes.status}: ${errText}`);
}

const initData = await initRes.json();
const { uploadUrl, fileId, completeUrl } = initData;

if (uploadUrl) {
  const putRes = await fetch(uploadUrl, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/vnd.microsoft.portable-executable' },
    body: buf,
  });
  if (!putRes.ok) {
    throw new Error(`Base R2 PUT failed HTTP ${putRes.status}`);
  }
}

const compRes = await fetch(completeUrl || `${GPHOST_API_BASE}/api/v1/complete-upload`, {
  method: 'POST',
  headers: {
    'Content-Type': 'application/json',
    Authorization: `Bearer ${GPHOST_API_KEY}`,
  },
  body: JSON.stringify({
    fileId,
    slug: GPHOST_BASE_SLUG,
    noShareLink: false,
    isPermanent: true,
    expiry_preset: 'never',
    is_release_locked: true,
  }),
});

if (!compRes.ok) {
  const errText = await compRes.text().catch(() => '');
  throw new Error(`Base complete upload failed HTTP ${compRes.status}: ${errText}`);
}

const compData = await compRes.json().catch(() => ({}));
console.log(`Uploaded immutable ${installerName} (${(buf.length / (1024 * 1024)).toFixed(2)} MB) to ${GPHOST_BASE_FOLDER}`);
console.log(`Raw URL: ${compData.rawUrl || `${GPHOST_API_BASE}/raw/${GPHOST_BASE_SLUG}`}`);
console.log(`Page URL: ${compData.downloadUrl || `${GPHOST_API_BASE}/f/${GPHOST_BASE_SLUG}`}`);
