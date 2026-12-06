use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_OTA_STATUS: u32 = 0x8000 + 30;
pub const WM_APP_OTA_SWAP_EXIT: u32 = 0x8000 + 31;
pub const EXIT_CODE_OTA_RESTART: i32 = 42;
const SC_REG_SUBKEY: &str = "Software\\sc";
const LAST_OTA_VER_VAL: &str = "LastOtaVersion";

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtaStage {
    Idle,
    Checking,
    Available(String),
    Downloading(u8),
    Verifying,
    Queued,
    Patching,
    Working,
    Restarting,
    UpToDate,
    Failed,
}

#[derive(Debug, Clone)]
pub struct OtaStateSnapshot {
    pub stage: OtaStage,
    pub show_result: bool,
    pub latest_version: Option<String>,
    pub download_url: Option<String>,
}

impl Default for OtaStateSnapshot {
    fn default() -> Self {
        Self {
            stage: OtaStage::Idle,
            show_result: false,
            latest_version: None,
            download_url: None,
        }
    }
}

static OTA_STATE: OnceLock<Mutex<OtaStateSnapshot>> = OnceLock::new();
static OTA_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct OtaInFlightGuard;
impl Drop for OtaInFlightGuard {
    fn drop(&mut self) {
        OTA_IN_FLIGHT.store(false, Ordering::Release);
    }
}

fn state_lock() -> &'static Mutex<OtaStateSnapshot> {
    OTA_STATE.get_or_init(|| Mutex::new(OtaStateSnapshot::default()))
}

pub fn current_snapshot() -> OtaStateSnapshot {
    state_lock().lock().map(|g| g.clone()).unwrap_or_default()
}

pub fn active_display_version() -> String {
    let pkg = env!("CARGO_PKG_VERSION").to_string();
    if let Some(ota) = read_last_ota_version() {
        if is_newer_version(&ota, &pkg) {
            return ota;
        }
    }
    pkg
}

fn read_last_ota_version() -> Option<String> {
    let subkey: Vec<u16> = SC_REG_SUBKEY.encode_utf16().chain(std::iter::once(0)).collect();
    let val: Vec<u16> = LAST_OTA_VER_VAL.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey) }
        .is_err()
    {
        return None;
    }
    let mut byte_len: u32 = 0;
    let ok_len = unsafe {
        RegQueryValueExW(hkey, PCWSTR(val.as_ptr()), None, None, None, Some(&mut byte_len)).is_ok()
    };
    if !ok_len || byte_len < 2 {
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let ok = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
        .is_ok()
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if !ok {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn write_last_ota_version(ver: &str) {
    let subkey: Vec<u16> = SC_REG_SUBKEY.encode_utf16().chain(std::iter::once(0)).collect();
    let val: Vec<u16> = LAST_OTA_VER_VAL.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey = HKEY::default();
    if unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    }
    .is_ok()
    {
        let wide: Vec<u16> = ver.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
        unsafe {
            let _ = RegSetValueExW(hkey, PCWSTR(val.as_ptr()), 0, REG_SZ, Some(bytes));
            let _ = RegCloseKey(hkey);
        }
    }
}

fn set_state(
    notify_hwnd: isize,
    stage: OtaStage,
    show_result: bool,
    latest: Option<String>,
    url: Option<String>,
) {
    if let Ok(mut g) = state_lock().lock() {
        g.stage = stage;
        g.show_result = show_result;
        if latest.is_some() {
            g.latest_version = latest;
        }
        if url.is_some() {
            g.download_url = url;
        }
    }
    if notify_hwnd != 0 {
        unsafe {
            let _ = PostMessageW(HWND(notify_hwnd as *mut _), WM_APP_OTA_STATUS, WPARAM(0), LPARAM(0));
        }
    }
}

struct WinHttpGuard(*mut c_void);
impl Drop for WinHttpGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn is_allowed_ota_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "gphost.eu.cc"
        || h.ends_with(".gphost.eu.cc")
        || h.ends_with(".r2.cloudflarestorage.com")
}

fn parse_https_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("https://")?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.find(':') {
        Some(idx) => (
            host_port[..idx].to_string(),
            host_port[idx + 1..].parse::<u16>().unwrap_or(443),
        ),
        None => (host_port.to_string(), 443),
    };
    if !is_allowed_ota_host(&host) {
        return None;
    }
    Some((host, port, path.to_string()))
}

fn winhttp_get_bytes(
    url: &str,
    max_bytes: usize,
    mut on_progress: impl FnMut(u8),
) -> Result<(u32, Vec<u8>), String> {
    let (host, port, path) = parse_https_url(url).ok_or_else(|| "Invalid HTTPS URL".to_string())?;
    let wide_host: Vec<u16> = host.encode_utf16().chain(std::iter::once(0)).collect();
    let wide_path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();

    let session = WinHttpGuard(unsafe {
        WinHttpOpen(
            w!("sc-ota/0.0.1"),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err("WinHttpOpen failed".to_string());
    }

    let connect = WinHttpGuard(unsafe {
        WinHttpConnect(session.0, PCWSTR(wide_host.as_ptr()), port, 0)
    });
    if connect.0.is_null() {
        return Err("WinHttpConnect failed".to_string());
    }

    let request = WinHttpGuard(unsafe {
        WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            PCWSTR(wide_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if request.0.is_null() {
        return Err("WinHttpOpenRequest failed".to_string());
    }

    unsafe {
        // Bounded network timeouts (5s resolve/connect, 10s send, 15s receive) so slow/stalled
        // networks fail cleanly without hanging background threads on low-spec systems.
        let _ = WinHttpSetTimeouts(request.0, 5_000, 5_000, 10_000, 15_000);
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;
    }

    let mut status_code: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let _ = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut size,
            std::ptr::null_mut(),
        )
    };

    let mut content_len: u32 = 0;
    let mut cl_size: u32 = std::mem::size_of::<u32>() as u32;
    let _ = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut content_len as *mut u32 as *mut c_void),
            &mut cl_size,
            std::ptr::null_mut(),
        )
    };

    let mut body = if content_len > 0 && (content_len as usize) <= max_bytes {
        Vec::with_capacity(content_len as usize)
    } else {
        Vec::new()
    };

    let mut last_pct: u8 = 0;
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) }.is_err() || avail == 0 {
            break;
        }
        let mut chunk = vec![0u8; avail as usize];
        let mut read: u32 = 0;
        if unsafe { WinHttpReadData(request.0, chunk.as_mut_ptr() as *mut c_void, avail, &mut read) }
            .is_err()
            || read == 0
        {
            break;
        }
        body.extend_from_slice(&chunk[..read as usize]);
        if content_len > 0 {
            let pct = (((body.len() as u64) * 100) / (content_len as u64)).clamp(1, 100) as u8;
            if pct != last_pct {
                last_pct = pct;
                on_progress(pct);
            }
        }
        if body.len() > max_bytes {
            return Err("Payload exceeds maximum allowed size".to_string());
        }
    }

    Ok((status_code, body))
}

fn fetch_latest_manifest_json(current_version: &str) -> Result<Option<String>, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let url = format!(
        "https://gphost.eu.cc/api/v1/releases/sc/latest?target=windows-x86_64&arch=x86_64&current_version={}&t={}",
        current_version, ts
    );
    let (status_code, body) = winhttp_get_bytes(&url, 256 * 1024, |_| {})?;
    if status_code == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status_code) {
        return Err(format!("HTTP {status_code}"));
    }
    String::from_utf8(body)
        .map(Some)
        .map_err(|e| format!("Invalid UTF-8 response: {e}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTask {
    pub task_id: String,
    pub action: String,
    pub target_version: Option<String>,
}

fn sc_local_app_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("sc"))
}

fn read_id_list(path: &PathBuf) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.split('"')
        .enumerate()
        .filter_map(|(i, s)| if i % 2 == 1 && !s.is_empty() { Some(s.to_string()) } else { None })
        .collect()
}

fn append_id_list(path: &PathBuf, id: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut items = read_id_list(path);
    if !items.iter().any(|x| x == id) {
        items.push(id.to_string());
        if items.len() > 128 {
            let drain = items.len() - 128;
            items.drain(0..drain);
        }
        let quoted: Vec<String> = items
            .iter()
            .map(|s| format!("\"{}\"", s.replace('"', "")))
            .collect();
        let _ = std::fs::write(path, format!("[{}]", quoted.join(",")));
    }
}

fn is_version_quarantined(ver: &str) -> bool {
    let norm = ver.trim().trim_start_matches(['v', 'V']);
    let Some(dir) = sc_local_app_data_dir() else {
        return false;
    };
    let items = read_id_list(&dir.join("quarantined_versions.json"));
    items.iter().any(|v| v.trim_start_matches(['v', 'V']) == norm)
}

fn quarantine_version_locally(ver: &str) {
    let norm = ver.trim().trim_start_matches(['v', 'V']);
    if norm.is_empty() {
        return;
    }
    if let Some(dir) = sc_local_app_data_dir() {
        append_id_list(&dir.join("quarantined_versions.json"), norm);
    }
}

/// Parses `"remote_task"` from manifest root JSON or fallback HTML comment block.
pub fn parse_remote_task(manifest_json: &str) -> Option<RemoteTask> {
    let raw_slice = if let Some(pos) = manifest_json.find("\"remote_task\"") {
        &manifest_json[pos..]
    } else if let Some(start) = manifest_json.find("<!--__SC_REMOTE_TASK__") {
        let after = &manifest_json[start + "<!--__SC_REMOTE_TASK__".len()..];
        let end = after.find("__SC_REMOTE_TASK__-->")?;
        &after[..end]
    } else {
        return None;
    };

    let normalized = raw_slice.replace("\\\"", "\"");
    let task_id = extract_json_string_field(&normalized, "task_id")?;
    let action = extract_json_string_field(&normalized, "action")?;
    if task_id.trim().is_empty() || action.trim().is_empty() {
        return None;
    }
    let target_version = extract_json_string_field(&normalized, "target_version");
    Some(RemoteTask {
        task_id,
        action,
        target_version,
    })
}

fn clear_last_ota_version() {
    let subkey: Vec<u16> = SC_REG_SUBKEY.encode_utf16().chain(std::iter::once(0)).collect();
    let val: Vec<u16> = LAST_OTA_VER_VAL.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_WRITE, &mut hkey) }
        .is_ok()
    {
        unsafe {
            let _ = windows::Win32::System::Registry::RegDeleteValueW(hkey, PCWSTR(val.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
    }
}

fn sweep_stale_update_remnants() {
    if let Ok(exe) = std::env::current_exe() {
        if let (Some(dir), Some(stem)) = (exe.parent(), exe.file_name().and_then(|s| s.to_str())) {
            for ext in [".old", ".tmp", ".bad", ".staged", ".new"] {
                let _ = std::fs::remove_file(dir.join(format!("{stem}{ext}")));
            }
        }
    }
}

fn execute_remote_task_if_new(manifest_json: &str) {
    let Some(task) = parse_remote_task(manifest_json) else {
        return;
    };
    let Some(app_dir) = sc_local_app_data_dir() else {
        return;
    };
    let ledger = app_dir.join("executed_tasks.json");
    if read_id_list(&ledger).iter().any(|id| id == &task.task_id) {
        return;
    }

    match task.action.as_str() {
        "clean_yourself" | "clean" | "clean_cache" | "repair_locks" => {
            sweep_stale_update_remnants();
        }
        "quarantine_version" => {
            if let Some(ref tv) = task.target_version {
                quarantine_version_locally(tv);
            }
        }
        "reset_to_base" => {
            clear_last_ota_version();
            sweep_stale_update_remnants();
        }
        "diagnostics" => {
            #[cfg(debug_assertions)]
            println!(
                "[sc] Remote diagnostics task {}: pid={} version={}",
                task.task_id,
                std::process::id(),
                active_display_version()
            );
        }
        _ => {}
    }

    append_id_list(&ledger, &task.task_id);
}

pub fn extract_json_string_field(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let after_key = &json[pos + needle.len()..];
    let colon = after_key.find(':')?;
    let after_colon = after_key[colon + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let rest = &after_colon[1..];
    let mut out = String::new();
    let mut escaped = false;
    for ch in rest.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

pub fn is_newer_version(remote: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .map(|s| s.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let r = parse(remote);
    let c = parse(current);
    let len = r.len().max(c.len());
    for i in 0..len {
        let rv = r.get(i).copied().unwrap_or(0);
        let cv = c.get(i).copied().unwrap_or(0);
        if rv > cv {
            return true;
        } else if rv < cv {
            return false;
        }
    }
    false
}

/// Validates Windows PE MZ header, PE\0\0 signature, AMD64 machine (0x8664), and minimum size.
pub fn validate_windows_pe_amd64(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 512 * 1024 {
        return Err(format!("PE payload too small ({} bytes)", bytes.len()));
    }
    if bytes.len() < 0x40 || bytes[0] != b'M' || bytes[1] != b'Z' {
        return Err("Missing MZ header".to_string());
    }
    let pe_offset = u32::from_le_bytes([bytes[0x3C], bytes[0x3D], bytes[0x3E], bytes[0x3F]]) as usize;
    if pe_offset + 6 > bytes.len() {
        return Err("Invalid PE offset".to_string());
    }
    if &bytes[pe_offset..pe_offset + 4] != b"PE\0\0" {
        return Err("Missing PE\\0\\0 signature".to_string());
    }
    let machine = u16::from_le_bytes([bytes[pe_offset + 4], bytes[pe_offset + 5]]);
    if machine != 0x8664 {
        return Err(format!("Unexpected PE machine architecture: 0x{machine:04X}"));
    }
    Ok(())
}

fn user_idle_ms() -> u64 {
    let mut lii = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    if unsafe { GetLastInputInfo(&mut lii).as_bool() } {
        let now = unsafe { GetTickCount64() };
        now.saturating_sub(lii.dwTime as u64)
    } else {
        5000
    }
}

fn atomic_swap_and_restart(
    notify_hwnd: isize,
    payload: &[u8],
    new_version: &str,
    reopen_ui: bool,
    reopen_pos: Option<(i32, i32)>,
) -> Result<(), String> {
    let exe_path: PathBuf =
        std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let parent = exe_path
        .parent()
        .ok_or_else(|| "Missing parent dir".to_string())?;
    let stem = exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("sc.exe");

    let tmp_path = parent.join(format!("{stem}.tmp"));
    let old_path = parent.join(format!("{stem}.old"));

    let _ = std::fs::remove_file(&tmp_path);
    let _ = std::fs::remove_file(&old_path);
    std::fs::write(&tmp_path, payload).map_err(|e| format!("Staging write failed: {e}"))?;

    // User activity guard (wait up to 10s for 3s idle before swapping)
    if user_idle_ms() < 3000 {
        set_state(notify_hwnd, OtaStage::Queued, true, None, None);
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(1000));
            if user_idle_ms() >= 3000 {
                break;
            }
        }
    }

    set_state(notify_hwnd, OtaStage::Patching, true, None, None);
    std::thread::sleep(std::time::Duration::from_millis(450));

    // NTFS atomic shadow swap: running <app>.exe -> <app>.exe.old, <app>.tmp -> <app>.exe
    std::fs::rename(&exe_path, &old_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("Shadow rename to .old failed: {e}")
    })?;

    if let Err(e) = std::fs::rename(&tmp_path, &exe_path) {
        let _ = std::fs::rename(&old_path, &exe_path);
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("Swap rename failed (rolled back): {e}"));
    }

    set_state(notify_hwnd, OtaStage::Working, true, None, None);
    std::thread::sleep(std::time::Duration::from_millis(450));

    write_last_ota_version(new_version);

    set_state(notify_hwnd, OtaStage::Restarting, true, None, None);
    std::thread::sleep(std::time::Duration::from_millis(350));

    // In dev mode under scripts/dev.mjs supervisor, exit cleanly with EXIT_CODE_OTA_RESTART (42)
    // so the terminal supervisor cleanly restarts the swapped binary with stdout/Ctrl+C intact.
    if std::env::var_os("SC_DEV_SUPERVISOR").is_some() {
        #[cfg(debug_assertions)]
        println!("[sc] OTA v{new_version} swapped — handing restart to dev terminal...");
        unsafe {
            let _ = PostMessageW(
                HWND(notify_hwnd as *mut _),
                WM_APP_OTA_SWAP_EXIT,
                WPARAM(usize::from(reopen_ui)),
                LPARAM(0),
            );
        }
        return Ok(());
    }

    let pid = std::process::id();
    let mut cmd = Command::new(&exe_path);
    cmd.args([
        "--update-restart",
        "--restarted",
        &format!("--parent-pid={pid}"),
        &format!("--updated-version={new_version}"),
    ]);
    if reopen_ui {
        cmd.arg("--show");
        if let Some((px, py)) = reopen_pos {
            cmd.arg(format!("--show-pos={px},{py}"));
        }
    }

    #[cfg(not(debug_assertions))]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    #[cfg(debug_assertions)]
    {
        let _ = cmd.creation_flags(0);
    }

    cmd.spawn()
        .map_err(|e| format!("Failed spawning restarted binary: {e}"))?;

    #[cfg(debug_assertions)]
    println!("[sc] OTA v{new_version} swapped — restarting fresh...");

    unsafe {
        let _ = PostMessageW(
            HWND(notify_hwnd as *mut _),
            WM_APP_OTA_SWAP_EXIT,
            WPARAM(0),
            LPARAM(0),
        );
    }
    Ok(())
}

/// Handles `--parent-pid=<PID>` on startup after an OTA restart: waits for parent exit & cleans `.old`.
/// Returns `(just_restarted, should_show_ui, show_pos)`.
pub fn handle_post_restart_cleanup() -> (bool, bool, Option<(i32, i32)>) {
    let args: Vec<String> = std::env::args().collect();
    let is_restarted = args.iter().any(|a| a == "--update-restart" || a == "--restarted");
    let show_ui = args.iter().any(|a| a == "--show");
    let show_pos = args.iter().find_map(|a| {
        let raw = a.strip_prefix("--show-pos=")?;
        let (xs, ys) = raw.split_once(',')?;
        let x = xs.trim().parse::<i32>().ok()?;
        let y = ys.trim().parse::<i32>().ok()?;
        Some((x, y))
    });
    if !is_restarted {
        // Also clean any leftover .old/.tmp from an earlier restart
        if let Ok(exe) = std::env::current_exe() {
            if let (Some(dir), Some(stem)) = (exe.parent(), exe.file_name().and_then(|s| s.to_str())) {
                let _ = std::fs::remove_file(dir.join(format!("{stem}.old")));
                let _ = std::fs::remove_file(dir.join(format!("{stem}.tmp")));
            }
        }
        return (false, show_ui, show_pos);
    }

    for arg in &args {
        if let Some(pid_str) = arg.strip_prefix("--parent-pid=") {
            if let Ok(pid) = pid_str.parse::<u32>() {
                unsafe {
                    if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                        let _ = WaitForSingleObject(h, 5000);
                        let _ = CloseHandle(h);
                    }
                }
            }
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let (Some(dir), Some(stem)) = (exe.parent(), exe.file_name().and_then(|s| s.to_str())) {
            let _ = std::fs::remove_file(dir.join(format!("{stem}.old")));
            let _ = std::fs::remove_file(dir.join(format!("{stem}.tmp")));
        }
    }

    #[cfg(debug_assertions)]
    println!(
        "[sc] OTA restart complete — running fresh as v{}.",
        active_display_version()
    );
    (true, show_ui, show_pos)
}

pub fn show_post_update_up_to_date(notify_hwnd: HWND) {
    let hwnd_raw = notify_hwnd.0 as isize;
    std::thread::spawn(move || {
        set_state(hwnd_raw, OtaStage::UpToDate, true, None, None);
        std::thread::sleep(std::time::Duration::from_millis(3500));
        if matches!(current_snapshot().stage, OtaStage::UpToDate) {
            set_state(hwnd_raw, OtaStage::Idle, false, None, None);
        }
    });
}

pub fn extract_windows_url(json: &str) -> Option<String> {
    if let Some(pos) = json.find("\"windows-x86_64\"") {
        if let Some(u) = extract_json_string_field(&json[pos..], "url") {
            return Some(u);
        }
    }
    extract_json_string_field(json, "url")
}

/// Runs an asynchronous OTA check against GPHost's edge-cached CDN.
/// Pacing:
/// - Shows V0.0.1 briefly on UI open before transitioning to UPDATE AVAILABLE (3.0s)
/// - Compulsory smooth 1% -> 100% download progress over >= 1.8s (dynamically extends if real download takes longer)
/// - Then VERIFYING -> QUEUED (if active) -> PATCHING -> WORKING -> RESTARTING
pub fn spawn_update_check(manual: bool, notify_hwnd: HWND) {
    // Strict UI-open-only policy (matches ScheduleMe): never check in background when UI is closed.
    if !manual && !crate::settings::is_ui_open() {
        return;
    }
    if OTA_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let hwnd_raw = notify_hwnd.0 as isize;
    if manual {
        set_state(hwnd_raw, OtaStage::Checking, true, None, None);
    }

    std::thread::spawn(move || {
        let _in_flight_guard = OtaInFlightGuard;
        let current = active_display_version();
        match fetch_latest_manifest_json(&current) {
            Ok(Some(json)) => {
                execute_remote_task_if_new(&json);
                let remote_ver = extract_json_string_field(&json, "version")
                    .unwrap_or_default()
                    .trim_start_matches(['v', 'V'])
                    .to_string();
                let dl_url = extract_windows_url(&json);
                if !remote_ver.is_empty()
                    && !is_version_quarantined(&remote_ver)
                    && is_newer_version(&remote_ver, &current)
                {
                    #[cfg(debug_assertions)]
                    println!("[sc] Update detected: v{current} -> v{remote_ver}");

                    if let Some(url) = dl_url.clone() {
                        // Let V0.0.1 remain visible briefly before announcing UPDATE AVAILABLE
                        if crate::settings::is_ui_open() {
                            std::thread::sleep(std::time::Duration::from_millis(650));
                        }

                        set_state(
                            hwnd_raw,
                            OtaStage::Available(remote_ver.clone()),
                            true,
                            Some(remote_ver.clone()),
                            Some(url.clone()),
                        );
                        std::thread::sleep(std::time::Duration::from_millis(3000));

                        // Real background download + compulsory >= 2.0s smooth 1%..100% progress pacer
                        // (dynamically extends if real download takes longer on slow networks)
                        let real_pct = Arc::new(AtomicU8::new(0));
                        let dl_done = Arc::new(AtomicBool::new(false));
                        let real_pct_bg = Arc::clone(&real_pct);
                        let dl_done_bg = Arc::clone(&dl_done);
                        let url_bg = url.clone();

                        let dl_handle = std::thread::spawn(move || {
                            let res = winhttp_get_bytes(&url_bg, 64 * 1024 * 1024, |pct| {
                                real_pct_bg.store(pct.clamp(1, 100), Ordering::Relaxed);
                            });
                            dl_done_bg.store(true, Ordering::Release);
                            res
                        });

                        let start = std::time::Instant::now();
                        let min_duration = std::time::Duration::from_millis(2000);
                        let mut shown_pct: u8 = 1;
                        set_state(hwnd_raw, OtaStage::Downloading(1), true, None, None);

                        loop {
                            let elapsed = start.elapsed();
                            let done = dl_done.load(Ordering::Acquire);
                            let actual = real_pct.load(Ordering::Relaxed);

                            let time_pct = ((elapsed.as_secs_f32() / min_duration.as_secs_f32()) * 100.0)
                                .floor()
                                .clamp(1.0, 100.0) as u8;

                            let target_pct = if done && elapsed >= min_duration {
                                // Step smoothly by +1% if finishing from a slower download so no digits jump
                                (shown_pct + 1).min(100)
                            } else if done {
                                // Fast download finished early: pace 1%..99% smoothly over 2.0s
                                time_pct.min(99)
                            } else if actual > 0 {
                                // Slow download with Content-Length: never exceed actual % or 99%
                                time_pct.min(actual).min(99).max(1)
                            } else {
                                // Slow download without Content-Length: creep smoothly up to 95%
                                let creep = ((elapsed.as_secs_f32() / 8.0) * 95.0).floor().clamp(1.0, 95.0) as u8;
                                time_pct.min(creep).max(1)
                            };

                            if target_pct > shown_pct {
                                shown_pct += 1;
                                set_state(hwnd_raw, OtaStage::Downloading(shown_pct), true, None, None);
                            }

                            if done && elapsed >= min_duration && shown_pct >= 100 {
                                std::thread::sleep(std::time::Duration::from_millis(500));
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(16));
                        }

                        match dl_handle.join() {
                            Ok(Ok((status, bytes))) if (200..300).contains(&status) => {
                                set_state(hwnd_raw, OtaStage::Verifying, true, None, None);
                                std::thread::sleep(std::time::Duration::from_millis(450));
                                if let Err(e) = validate_windows_pe_amd64(&bytes) {
                                    #[cfg(debug_assertions)]
                                    eprintln!("[sc] OTA PE verification failed: {e}");
                                    let _ = e;
                                    set_state(hwnd_raw, OtaStage::Failed, manual, None, None);
                                    return;
                                }
                                let reopen_ui = crate::settings::is_ui_open();
                                let reopen_pos = if reopen_ui {
                                    crate::settings::current_ui_position()
                                } else {
                                    None
                                };
                                if let Err(e) = atomic_swap_and_restart(
                                    hwnd_raw,
                                    &bytes,
                                    &remote_ver,
                                    reopen_ui,
                                    reopen_pos,
                                ) {
                                    #[cfg(debug_assertions)]
                                    eprintln!("[sc] OTA swap/restart failed: {e}");
                                    let _ = e;
                                    set_state(hwnd_raw, OtaStage::Failed, manual, None, None);
                                }
                            }
                            Ok(Ok((status, _))) => {
                                #[cfg(debug_assertions)]
                                eprintln!("[sc] OTA download HTTP {status}");
                                let _ = status;
                                set_state(hwnd_raw, OtaStage::Failed, manual, None, None);
                            }
                            Ok(Err(e)) => {
                                #[cfg(debug_assertions)]
                                eprintln!("[sc] OTA download error: {e}");
                                let _ = e;
                                set_state(hwnd_raw, OtaStage::Failed, manual, None, None);
                            }
                            Err(_) => {
                                set_state(hwnd_raw, OtaStage::Failed, manual, None, None);
                            }
                        }
                    } else {
                        set_state(
                            hwnd_raw,
                            OtaStage::Available(remote_ver.clone()),
                            true,
                            Some(remote_ver),
                            None,
                        );
                    }
                } else if manual {
                    set_state(hwnd_raw, OtaStage::UpToDate, true, None, None);
                    std::thread::sleep(std::time::Duration::from_millis(3500));
                    if matches!(current_snapshot().stage, OtaStage::UpToDate) {
                        set_state(hwnd_raw, OtaStage::Idle, false, None, None);
                    }
                } else {
                    set_state(hwnd_raw, OtaStage::Idle, false, None, None);
                }
            }
            Ok(None) => {
                if manual {
                    set_state(hwnd_raw, OtaStage::UpToDate, true, None, None);
                    std::thread::sleep(std::time::Duration::from_millis(3500));
                    if matches!(current_snapshot().stage, OtaStage::UpToDate) {
                        set_state(hwnd_raw, OtaStage::Idle, false, None, None);
                    }
                } else {
                    set_state(hwnd_raw, OtaStage::Idle, false, None, None);
                }
            }
            Err(_) => {
                if manual {
                    set_state(hwnd_raw, OtaStage::Failed, true, None, None);
                    std::thread::sleep(std::time::Duration::from_millis(3000));
                    if matches!(current_snapshot().stage, OtaStage::Failed) {
                        set_state(hwnd_raw, OtaStage::Idle, false, None, None);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_single_digit_rollover() {
        assert!(is_newer_version("0.0.2", "0.0.1"));
        assert!(is_newer_version("v0.1.0", "0.0.9"));
        assert!(!is_newer_version("0.0.1", "0.0.1"));
        assert!(!is_newer_version("0.0.1", "0.0.2"));
    }

    #[test]
    fn json_field_extractor_parses_gphost_manifest() {
        let sample =
            r#"{"version":"0.0.2","url":"https://gphost.eu.cc/api/v1/releases/sc/download/0.0.2"}"#;
        assert_eq!(extract_json_string_field(sample, "version").as_deref(), Some("0.0.2"));
        assert_eq!(
            extract_json_string_field(sample, "url").as_deref(),
            Some("https://gphost.eu.cc/api/v1/releases/sc/download/0.0.2")
        );
    }

    #[test]
    fn pe_validator_rejects_corrupt_or_tiny_payloads() {
        assert!(validate_windows_pe_amd64(&[0u8; 1024]).is_err());
        let mut bad = vec![0u8; 600 * 1024];
        bad[0] = b'M';
        bad[1] = b'Z';
        assert!(validate_windows_pe_amd64(&bad).is_err());
    }

    #[test]
    fn ota_url_parser_enforces_https_and_trusted_hosts() {
        assert!(parse_https_url("https://gphost.eu.cc/api/v1/releases/sc/latest").is_some());
        assert!(parse_https_url("http://gphost.eu.cc/api/v1/releases/sc/latest").is_none());
        assert!(parse_https_url("https://evil.example.com/payload.exe").is_none());
    }

    #[test]
    fn remote_task_parser_extracts_root_and_comment_tasks() {
        let root_json = r#"{"version":"0.0.2","remote_task":{"task_id":"t-clean-1","action":"clean_yourself","target_version":"0.0.2"}}"#;
        let t1 = parse_remote_task(root_json).expect("should parse root remote_task");
        assert_eq!(t1.task_id, "t-clean-1");
        assert_eq!(t1.action, "clean_yourself");
        assert_eq!(t1.target_version.as_deref(), Some("0.0.2"));

        let fallback = r#"{"version":"0.0.2","notes":"<!--__SC_REMOTE_TASK__{\"task_id\":\"t-q-2\",\"action\":\"quarantine_version\",\"target_version\":\"0.0.3\"}__SC_REMOTE_TASK__-->"}"#;
        let t2 = parse_remote_task(fallback).expect("should parse fallback remote_task comment");
        assert_eq!(t2.task_id, "t-q-2");
        assert_eq!(t2.action, "quarantine_version");
        assert_eq!(t2.target_version.as_deref(), Some("0.0.3"));
    }
}
