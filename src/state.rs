use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const HYBRID_SSD_SPILL_THRESHOLD_BYTES: usize = 2 * 1024 * 1024; // 2 MB
static SPILL_COUNTER: AtomicU64 = AtomicU64::new(1);

/// RAII guard for a Tier-2 SSD spill file. Automatically deletes the temp PNG from SSD
/// the instant the last `Arc<CapturedFrame>` reference is dropped.
#[derive(Debug)]
pub struct SpillFileGuard(pub PathBuf);

impl Drop for SpillFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn default_spill_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let trimmed = local.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("sc").join("tmp");
        }
    }
    std::env::temp_dir().join("sc_spool")
}

/// Removes any orphaned `sc_spill_*.png` files from `dir` (e.g. after unexpected power loss).
pub fn cleanup_spill_dir(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with("sc_spill_") && name.ends_with(".png") {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

pub fn cleanup_stale_spill_files() {
    cleanup_spill_dir(&default_spill_dir());
}

pub const TOAST_DURATION_MS: u32 = 1500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppError {
    pub badge: String,
    pub title: String,
    pub detail: String,
}

static APP_ERROR: Mutex<Option<AppError>> = Mutex::new(None);

pub fn set_app_error(badge: &str, title: &str, detail: &str) {
    if let Ok(mut g) = APP_ERROR.lock() {
        *g = Some(AppError {
            badge: badge.to_string(),
            title: title.to_string(),
            detail: detail.to_string(),
        });
    }
}

pub fn clear_app_error() {
    if let Ok(mut g) = APP_ERROR.lock() {
        *g = None;
    }
}

pub fn get_app_error() -> Option<AppError> {
    APP_ERROR.lock().ok().and_then(|g| g.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectPx {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimestampParts {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    /// Actual physical pixels-per-meter of the captured monitor (derived from monitor DPI).
    pub pixels_per_meter: i32,
    /// Top-down 32-bit BGRA pixel buffer (alpha always 0xFF).
    pub bgra: Vec<u8>,
    /// Optional pre-encoded lossless PNG bytes in RAM (shared between Clipboard "PNG" and Save As).
    pub png_cache: Option<Vec<u8>>,
    /// Tier-2 SSD spill file guard when PNG exceeds `HYBRID_SSD_SPILL_THRESHOLD_BYTES`.
    pub spill_file: Option<Arc<SpillFileGuard>>,
    /// Work area (excluding taskbar) of the captured monitor, in physical pixels.
    pub monitor_work_area: RectPx,
    pub captured_at: TimestampParts,
}

impl CapturedFrame {
    pub fn default_filename(&self) -> String {
        let t = self.captured_at;
        let (hour12, meridiem) = match t.hour {
            0 => (12, "am"),
            1..=11 => (t.hour, "am"),
            12 => (12, "pm"),
            _ => (t.hour - 12, "pm"),
        };
        format!(
            "sc_{:02}-{:02}-{:04}_{}.{:02}{}.png",
            t.month, t.day, t.year, hour12, t.minute, meridiem
        )
    }

    /// Slices a physical-pixel sub-rectangle `(x, y, width, height)` directly from this frame in RAM.
    pub fn crop(&self, x: u32, y: u32, width: u32, height: u32) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("Crop region cannot be empty".to_string());
        }
        let end_x = x.checked_add(width).ok_or_else(|| "Crop X overflow".to_string())?;
        let end_y = y.checked_add(height).ok_or_else(|| "Crop Y overflow".to_string())?;
        if end_x > self.width || end_y > self.height {
            return Err("Crop region exceeds captured frame bounds".to_string());
        }

        let src_stride = (self.width as usize) * 4;
        let dst_stride = (width as usize) * 4;
        let dst_len = dst_stride
            .checked_mul(height as usize)
            .ok_or_else(|| "Crop byte length overflow".to_string())?;
        let mut bgra = Vec::with_capacity(dst_len);
        let x_off = (x as usize) * 4;

        for row in 0..(height as usize) {
            let src_row_start = ((y as usize) + row) * src_stride + x_off;
            bgra.extend_from_slice(&self.bgra[src_row_start..src_row_start + dst_stride]);
        }

        Ok(Self {
            width,
            height,
            pixels_per_meter: self.pixels_per_meter,
            bgra,
            png_cache: None,
            spill_file: None,
            monitor_work_area: self.monitor_work_area,
            captured_at: self.captured_at,
        })
    }

    /// Smart Hybrid RAM + SSD resource manager:
    /// 1. Always drops the heavy uncompressed `bgra` buffer (`8–33 MB`) once `png_cache` is built.
    /// 2. If compressed PNG `<= 2 MB`: keeps it in RAM (0 SSD writes, 0 flash wear).
    /// 3. If compressed PNG `> 2 MB`: spills to `%LOCALAPPDATA%\sc\tmp\sc_spill_*.png` on SSD
    ///    and frees `png_cache` from RAM (0 image bytes in `sc.exe`), auto-deleted on drop.
    pub fn release_raw_and_spill_if_large(&mut self) {
        self.release_raw_and_spill_with(&default_spill_dir(), HYBRID_SSD_SPILL_THRESHOLD_BYTES);
    }

    pub fn release_raw_and_spill_with(&mut self, spill_dir: &Path, threshold_bytes: usize) {
        if self.png_cache.is_none() {
            return;
        }
        if !self.bgra.is_empty() {
            self.bgra = Vec::new();
        }
        let should_spill = self
            .png_cache
            .as_ref()
            .map(|b| b.len() > threshold_bytes)
            .unwrap_or(false);
        if !should_spill {
            return;
        }

        if std::fs::create_dir_all(spill_dir).is_err() {
            return; // Graceful RAM fallback
        }
        let id = SPILL_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = spill_dir.join(format!("sc_spill_{}_{}.png", std::process::id(), id));
        if let Some(bytes) = self.png_cache.as_ref() {
            if std::fs::write(&path, bytes).is_ok() {
                self.spill_file = Some(Arc::new(SpillFileGuard(path)));
                self.png_cache = None;
            }
        }
    }

    /// Converts top-down BGRA in RAM into a lossless HD PNG byte buffer (Tier 1 RAM -> Tier 2 SSD -> encode).
    pub fn encode_png_in_memory(&self) -> Result<Vec<u8>, String> {
        if let Some(cached) = &self.png_cache {
            return Ok(cached.clone());
        }
        if let Some(spill) = &self.spill_file {
            return std::fs::read(&spill.0)
                .map_err(|e| format!("Failed reading SSD spill cache: {e}"));
        }

        let expected_len = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "Frame dimensions overflow".to_string())?;

        if self.bgra.len() != expected_len {
            return Err(format!(
                "Buffer length mismatch: expected {}, got {}",
                expected_len,
                self.bgra.len()
            ));
        }

        let mut rgba = Vec::with_capacity(expected_len);
        for px in self.bgra.chunks_exact(4) {
            rgba.push(px[2]); // R
            rgba.push(px[1]); // G
            rgba.push(px[0]); // B
            rgba.push(px[3]); // A
        }

        let pixel_count = (self.width as u64) * (self.height as u64);
        // Adaptive lossless PNG strategy:
        // - Region snips (<= 1.2MP): Default compression + Paeth filter for crispest UI/text & compact size.
        // - Standard screens (<= 2.5MP): Fast + Sub for lowest latency.
        // - 4K+ screens (> 2.5MP): Fast + Paeth to avoid oversized files.
        let (compression, filter) = if pixel_count <= 1_200_000 {
            (png::Compression::Default, png::FilterType::Paeth)
        } else if pixel_count > 2_500_000 {
            (png::Compression::Fast, png::FilterType::Paeth)
        } else {
            (png::Compression::Fast, png::FilterType::Sub)
        };

        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(compression);
            encoder.set_filter(filter);
            encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
            if self.pixels_per_meter > 0 {
                encoder.set_pixel_dims(Some(png::PixelDimensions {
                    xppu: self.pixels_per_meter as u32,
                    yppu: self.pixels_per_meter as u32,
                    unit: png::Unit::Meter,
                }));
            }
            let mut writer = encoder
                .write_header()
                .map_err(|e| format!("PNG header failed: {e}"))?;
            writer
                .write_image_data(&rgba)
                .map_err(|e| format!("PNG encode failed: {e}"))?;
        }
        Ok(out)
    }

    pub fn ensure_png_cached(&mut self) -> Result<&[u8], String> {
        if self.png_cache.is_none() {
            let bytes = self.encode_png_in_memory()?;
            self.png_cache = Some(bytes);
        }
        Ok(self.png_cache.as_deref().unwrap())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecyclePhase {
    Idle,
    ToastActive,
    ToastPaused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastStatus {
    Captured,
    Snipped,
    ClipboardBusy,
}

#[derive(Debug)]
pub struct AppLifecycle {
    phase: LifecyclePhase,
    status: ToastStatus,
    remaining_ms: u32,
    active_frame: Option<Arc<CapturedFrame>>,
}

impl Default for AppLifecycle {
    fn default() -> Self {
        Self::new()
    }
}

impl AppLifecycle {
    pub fn new() -> Self {
        Self {
            phase: LifecyclePhase::Idle,
            status: ToastStatus::Captured,
            remaining_ms: 0,
            active_frame: None,
        }
    }

    pub fn phase(&self) -> LifecyclePhase {
        self.phase
    }

    pub fn status(&self) -> ToastStatus {
        self.status
    }

    pub fn active_frame_arc(&self) -> Option<Arc<CapturedFrame>> {
        self.active_frame.clone()
    }

    pub fn remaining_ms(&self) -> u32 {
        self.remaining_ms
    }

    #[cfg(test)]
    pub fn has_active_frame(&self) -> bool {
        self.active_frame.is_some()
    }

    /// Commits a newly captured frame and resets the toast countdown.
    #[cfg(test)]
    pub fn on_capture_complete(&mut self, frame: CapturedFrame, clipboard_ok: bool) {
        self.on_capture_complete_with_mode(frame, clipboard_ok, false);
    }

    pub fn on_capture_complete_with_mode(
        &mut self,
        frame: CapturedFrame,
        clipboard_ok: bool,
        is_snip: bool,
    ) {
        self.active_frame = Some(Arc::new(frame));
        self.status = if !clipboard_ok {
            ToastStatus::ClipboardBusy
        } else if is_snip {
            ToastStatus::Snipped
        } else {
            ToastStatus::Captured
        };
        self.remaining_ms = TOAST_DURATION_MS;
        self.phase = LifecyclePhase::ToastActive;
    }

    pub fn on_hover_enter(&mut self) {
        if self.phase == LifecyclePhase::ToastActive {
            self.phase = LifecyclePhase::ToastPaused;
        }
    }

    pub fn on_hover_leave(&mut self) {
        if self.phase == LifecyclePhase::ToastPaused {
            self.phase = LifecyclePhase::ToastActive;
        }
    }

    /// Advances the auto-dismiss countdown. Returns `true` when the toast should dismiss.
    pub fn tick(&mut self, elapsed_ms: u32) -> bool {
        if self.phase != LifecyclePhase::ToastActive {
            return false;
        }
        self.remaining_ms = self.remaining_ms.saturating_sub(elapsed_ms);
        if self.remaining_ms == 0 {
            self.force_dismiss();
            true
        } else {
            false
        }
    }

    /// Clones `Arc<CapturedFrame>` if present without mutating countdown; used for controller ownership.
    pub fn start_toast_countdown(&mut self, status: ToastStatus) {
        self.status = status;
        self.remaining_ms = TOAST_DURATION_MS;
        self.phase = LifecyclePhase::ToastActive;
    }

    /// Detaches an `Arc<CapturedFrame>` snapshot for the Save As worker and clears toast state.
    pub fn take_frame_for_save(&mut self) -> Option<Arc<CapturedFrame>> {
        let snapshot = self.active_frame.take();
        self.phase = LifecyclePhase::Idle;
        self.remaining_ms = 0;
        snapshot
    }

    /// Drops the in-RAM frame immediately and returns to Idle (0 bytes written to disk).
    pub fn force_dismiss(&mut self) {
        self.active_frame = None;
        self.phase = LifecyclePhase::Idle;
        self.remaining_ms = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_frame(w: u32, h: u32) -> CapturedFrame {
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for i in 0..(w * h) {
            bgra.push((i % 255) as u8);
            bgra.push(120);
            bgra.push(200);
            bgra.push(255);
        }
        CapturedFrame {
            width: w,
            height: h,
            pixels_per_meter: 3780,
            bgra,
            png_cache: None,
            spill_file: None,
            monitor_work_area: RectPx {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            captured_at: TimestampParts {
                year: 2026,
                month: 12,
                day: 4,
                hour: 10,
                minute: 15,
                second: 7,
            },
        }
    }

    #[test]
    fn default_filename_format_is_clean() {
        let mut f = dummy_frame(2, 2);
        assert_eq!(f.default_filename(), "sc_12-04-2026_10.15am.png");

        f.captured_at.hour = 15;
        f.captured_at.minute = 35;
        assert_eq!(f.default_filename(), "sc_12-04-2026_3.35pm.png");

        f.captured_at.hour = 0;
        f.captured_at.minute = 5;
        assert_eq!(f.default_filename(), "sc_12-04-2026_12.05am.png");

        f.captured_at.hour = 12;
        f.captured_at.minute = 0;
        assert_eq!(f.default_filename(), "sc_12-04-2026_12.00pm.png");
    }

    #[test]
    fn png_encoding_in_memory_produces_valid_png_signature() {
        let f = dummy_frame(4, 4);
        let bytes = f.encode_png_in_memory().expect("PNG encode should succeed");
        assert!(bytes.len() > 24);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn hd_1080p_png_size_benchmark_in_memory() {
        let w = 1920u32;
        let h = 1080u32;
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                // Mix smooth UI panels + high-frequency text/code-like edges
                let is_edge = (x % 11 == 0) ^ (y % 17 == 0);
                let b = if is_edge { 235 } else { ((x ^ y) & 0x1F) as u8 + 24 };
                let g = if is_edge { 240 } else { ((y * 3) & 0x1F) as u8 + 28 };
                let r = if is_edge { 250 } else { ((x * 5) & 0x1F) as u8 + 20 };
                bgra.extend_from_slice(&[b, g, r, 255]);
            }
        }
        let frame = CapturedFrame {
            width: w,
            height: h,
            pixels_per_meter: 3780,
            bgra,
            png_cache: None,
            spill_file: None,
            monitor_work_area: RectPx {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            captured_at: TimestampParts {
                year: 2026,
                month: 12,
                day: 4,
                hour: 10,
                minute: 32,
                second: 0,
            },
        };
        let t0 = std::time::Instant::now();
        let png = frame.encode_png_in_memory().expect("1080p encode");
        let elapsed_ms = t0.elapsed().as_millis();
        println!(
            "[bench] 1920x1080 PNG: {} bytes ({:.2} MB) in {} ms",
            png.len(),
            png.len() as f64 / (1024.0 * 1024.0),
            elapsed_ms
        );
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn lifecycle_countdown_pauses_on_hover_and_frees_ram_on_dismiss() {
        let mut lc = AppLifecycle::new();
        assert_eq!(lc.phase(), LifecyclePhase::Idle);
        assert!(!lc.has_active_frame());

        lc.on_capture_complete(dummy_frame(2, 2), true);
        assert_eq!(lc.phase(), LifecyclePhase::ToastActive);
        assert_eq!(lc.status(), ToastStatus::Captured);
        assert!(lc.has_active_frame());

        assert!(!lc.tick(300));
        assert_eq!(lc.remaining_ms(), TOAST_DURATION_MS - 300);

        // Hover freezes timer
        lc.on_hover_enter();
        assert_eq!(lc.phase(), LifecyclePhase::ToastPaused);
        assert!(!lc.tick(5000));
        assert_eq!(lc.remaining_ms(), TOAST_DURATION_MS - 300);

        // Leave resumes timer
        lc.on_hover_leave();
        assert_eq!(lc.phase(), LifecyclePhase::ToastActive);
        let rem = lc.remaining_ms();
        assert!(!lc.tick(rem - 500));
        assert_eq!(lc.remaining_ms(), 500);

        // Expiry frees RAM frame and returns to Idle
        assert!(lc.tick(500));
        assert_eq!(lc.phase(), LifecyclePhase::Idle);
        assert!(!lc.has_active_frame());
    }

    #[test]
    fn clipboard_busy_failsafe_retains_frame_for_save() {
        let mut lc = AppLifecycle::new();
        lc.on_capture_complete(dummy_frame(2, 2), false);
        assert_eq!(lc.status(), ToastStatus::ClipboardBusy);
        assert!(lc.has_active_frame());

        let snap = lc.take_frame_for_save().expect("Frame snapshot should exist");
        assert_eq!(snap.width, 2);
        assert_eq!(lc.phase(), LifecyclePhase::Idle);
        assert!(!lc.has_active_frame());
    }

    #[test]
    fn new_capture_resets_timer_and_replaces_frame() {
        let mut lc = AppLifecycle::new();
        lc.on_capture_complete(dummy_frame(2, 2), true);
        assert!(!lc.tick(400));
        assert_eq!(lc.remaining_ms(), TOAST_DURATION_MS - 400);

        lc.on_capture_complete(dummy_frame(8, 8), true);
        assert_eq!(lc.remaining_ms(), TOAST_DURATION_MS);
        let snap = lc.take_frame_for_save().unwrap();
        assert_eq!(snap.width, 8);
    }

    #[test]
    fn crop_slices_exact_subregion_in_ram() {
        let mut frame = dummy_frame(4, 4);
        // Mark pixel at (2, 1) with distinct BGRA [11, 22, 33, 255]
        let idx = (1 * 4 + 2) * 4;
        frame.bgra[idx..idx + 4].copy_from_slice(&[11, 22, 33, 255]);

        let cropped = frame.crop(2, 1, 2, 2).expect("Crop should succeed");
        assert_eq!(cropped.width, 2);
        assert_eq!(cropped.height, 2);
        assert_eq!(&cropped.bgra[0..4], &[11, 22, 33, 255]);
        assert!(frame.crop(3, 3, 2, 2).is_err());
    }

    #[test]
    fn app_error_state_sets_reads_and_clears() {
        clear_app_error();
        assert!(get_app_error().is_none());

        set_app_error("ACCESS DENIED", "Capture blocked", "Windows denied screen capture.");
        let err = get_app_error().expect("AppError should be stored");
        assert_eq!(err.badge, "ACCESS DENIED");
        assert_eq!(err.title, "Capture blocked");

        clear_app_error();
        assert!(get_app_error().is_none());
    }

    #[test]
    fn hybrid_small_frame_stays_in_ram_without_ssd_write() {
        let dir = std::env::temp_dir().join(format!("sc_test_small_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut frame = dummy_frame(16, 16);
        assert_eq!(frame.bgra.len(), 16 * 16 * 4);
        frame.ensure_png_cached().expect("PNG cache should succeed");
        let expected = frame.png_cache.clone().unwrap();

        frame.release_raw_and_spill_with(&dir, HYBRID_SSD_SPILL_THRESHOLD_BYTES);
        assert_eq!(frame.bgra.capacity(), 0);
        assert!(frame.png_cache.is_some());
        assert!(frame.spill_file.is_none());
        assert!(!dir.exists(), "Small frame must perform 0 SSD writes");
        assert_eq!(frame.encode_png_in_memory().unwrap(), expected);

        drop(frame);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hybrid_large_frame_spills_to_ssd_frees_ram_and_wipes_on_drop() {
        let dir = std::env::temp_dir().join(format!("sc_test_spill_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut frame = dummy_frame(64, 64);
        frame.ensure_png_cached().expect("PNG cache should succeed");
        let expected = frame.png_cache.clone().unwrap();
        assert!(expected.len() > 64);

        // Force Tier-2 SSD spill with a 64-byte threshold
        frame.release_raw_and_spill_with(&dir, 64);
        assert_eq!(frame.bgra.capacity(), 0, "Raw BGRA must be freed from RAM");
        assert!(frame.png_cache.is_none(), "PNG cache must be freed from RAM after SSD spill");
        let spill_path = frame
            .spill_file
            .as_ref()
            .expect("Large frame should spill to SSD")
            .0
            .clone();
        assert!(spill_path.exists(), "Spill file should exist while frame is active");
        assert_eq!(frame.encode_png_in_memory().unwrap(), expected);

        // Dropping frame must wipe SSD spill file immediately
        drop(frame);
        assert!(!spill_path.exists(), "Spill file must be wiped from SSD on drop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_spill_dir_wipes_orphaned_files() {
        let dir = std::env::temp_dir().join(format!("sc_test_orphan_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let orphan = dir.join("sc_spill_99999_1.png");
        let unrelated = dir.join("keep.txt");
        std::fs::write(&orphan, b"stale").unwrap();
        std::fs::write(&unrelated, b"keep").unwrap();

        cleanup_spill_dir(&dir);
        assert!(!orphan.exists(), "Orphaned spill file must be wiped");
        assert!(unrelated.exists(), "Unrelated files must not be touched");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
