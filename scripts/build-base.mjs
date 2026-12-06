import { execSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = process.cwd();
const MAKENSIS_CANDIDATES = [
  'C:\\Users\\gaura\\AppData\\Local\\tauri\\NSIS\\makensis.exe',
  'C:\\Users\\gaura\\AppData\\Local\\tauri\\NSIS\\nsis-3.08\\makensis.exe',
  'C:\\Program Files (x86)\\NSIS\\makensis.exe',
  'C:\\Program Files\\NSIS\\makensis.exe',
];
const MAKENSIS = MAKENSIS_CANDIDATES.find((p) => fs.existsSync(p));
if (!MAKENSIS) {
  throw new Error(`makensis.exe not found in: ${MAKENSIS_CANDIDATES.join(', ')}`);
}
const NSI_SCRIPT = path.join(ROOT, 'installer', 'sc.nsi');
const OUT_DIR = 'C:\\GITHUB\\all-base-app';
const OUT_EXE = path.join(OUT_DIR, 'scsetup.exe');

if (!fs.existsSync(OUT_DIR)) {
  fs.mkdirSync(OUT_DIR, { recursive: true });
}
if (fs.existsSync(OUT_EXE)) {
  fs.unlinkSync(OUT_EXE);
}

console.log('1. Building release binary (cargo build --release)...');
execSync('cargo build --release', { cwd: ROOT, stdio: 'inherit' });

const exePath = path.join(ROOT, 'target', 'release', 'sc.exe');
if (!fs.existsSync(exePath)) {
  throw new Error(`Missing release binary at ${exePath}`);
}

console.log('2. Compiling NSIS installer (scsetup.exe)...');
execSync(`"${MAKENSIS}" "${NSI_SCRIPT}"`, { cwd: ROOT, stdio: 'inherit' });

if (!fs.existsSync(OUT_EXE)) {
  throw new Error(`Expected installer not found at ${OUT_EXE}`);
}

console.log('3. Refreshing live file timestamps on scsetup.exe...');
const touchCmd = `$f = Get-Item '${OUT_EXE}'; $now = Get-Date; $f.CreationTime = $now; $f.LastWriteTime = $now; $f.LastAccessTime = $now`;
execSync(`powershell -NoProfile -Command "${touchCmd}"`, { stdio: 'inherit' });

const stat = fs.statSync(OUT_EXE);
console.log(`\n✅ Built ${OUT_EXE} (${(stat.size / (1024 * 1024)).toFixed(2)} MB)`);
