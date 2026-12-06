use std::time::{Duration, Instant};

pub const CLIPBOARD_IDLE_TTL: Duration = Duration::from_secs(20 * 60); // 20 minutes
pub const CLIPBOARD_LOCK_RETRY_DELAY: Duration = Duration::from_secs(10);
pub const MAX_FLUSH_LOCK_RETRIES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardOwnership {
    None,
    OwnedBySc {
        seq: u32,
        expires_at: Instant,
        retry_count: u8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushDecision {
    NoOp,
    ArmTimerMs(u32),
    FlushClipboardNow { expected_seq: u32 },
    ReleaseTrackingOnly,
}

/// Deterministic state machine governing RAM & Windows Clipboard lifetime.
/// Guarantees at most 1 active capture, 20-minute auto-flush if unreplaced,
/// immediate release when another app copies, and retry on transient clipboard locks.
#[derive(Debug)]
pub struct FlushEngine {
    ownership: ClipboardOwnership,
}

impl Default for FlushEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl FlushEngine {
    pub fn new() -> Self {
        Self {
            ownership: ClipboardOwnership::None,
        }
    }

    pub fn owned_sequence(&self) -> Option<u32> {
        match self.ownership {
            ClipboardOwnership::OwnedBySc { seq, .. } => Some(seq),
            ClipboardOwnership::None => None,
        }
    }

    /// Called right before capturing `image2`: clears previous tracking immediately.
    pub fn prepare_for_new_capture(&mut self) {
        self.ownership = ClipboardOwnership::None;
    }

    /// Called after `sc` successfully writes a capture to Windows Clipboard.
    pub fn on_clipboard_committed(&mut self, seq: u32, now: Instant) -> FlushDecision {
        if seq == 0 {
            self.ownership = ClipboardOwnership::None;
            return FlushDecision::NoOp;
        }
        self.ownership = ClipboardOwnership::OwnedBySc {
            seq,
            expires_at: now + CLIPBOARD_IDLE_TTL,
            retry_count: 0,
        };
        FlushDecision::ArmTimerMs(CLIPBOARD_IDLE_TTL.as_millis() as u32)
    }

    /// Called when `WM_CLIPBOARDUPDATE` fires. If another app wrote to clipboard (`current_seq != owned_seq`),
    /// immediately releases ownership so `sc` never flushes another app's data.
    pub fn on_clipboard_changed(&mut self, current_seq: u32) -> FlushDecision {
        match self.ownership {
            ClipboardOwnership::OwnedBySc { seq, .. } if current_seq != seq => {
                self.ownership = ClipboardOwnership::None;
                FlushDecision::ReleaseTrackingOnly
            }
            _ => FlushDecision::NoOp,
        }
    }

    /// Called on 20-min timer tick OR system wake (`WM_POWERBROADCAST`).
    pub fn evaluate_expiry(&mut self, current_seq: u32, now: Instant) -> FlushDecision {
        match self.ownership {
            ClipboardOwnership::None => FlushDecision::NoOp,
            ClipboardOwnership::OwnedBySc { seq, expires_at, .. } => {
                if current_seq != seq {
                    self.ownership = ClipboardOwnership::None;
                    return FlushDecision::ReleaseTrackingOnly;
                }
                if now >= expires_at {
                    FlushDecision::FlushClipboardNow { expected_seq: seq }
                } else {
                    let rem_ms = expires_at
                        .saturating_duration_since(now)
                        .as_millis()
                        .clamp(1, u32::MAX as u128) as u32;
                    FlushDecision::ArmTimerMs(rem_ms)
                }
            }
        }
    }

    /// Called after attempting `EmptyClipboard()` when `FlushClipboardNow` was returned.
    pub fn on_flush_attempt_result(&mut self, flushed: bool, now: Instant) -> FlushDecision {
        match self.ownership {
            ClipboardOwnership::None => FlushDecision::NoOp,
            ClipboardOwnership::OwnedBySc {
                seq, retry_count, ..
            } => {
                if flushed {
                    self.ownership = ClipboardOwnership::None;
                    FlushDecision::NoOp
                } else if retry_count + 1 < MAX_FLUSH_LOCK_RETRIES {
                    self.ownership = ClipboardOwnership::OwnedBySc {
                        seq,
                        expires_at: now + CLIPBOARD_LOCK_RETRY_DELAY,
                        retry_count: retry_count + 1,
                    };
                    FlushDecision::ArmTimerMs(CLIPBOARD_LOCK_RETRY_DELAY.as_millis() as u32)
                } else {
                    // Give up cleanly after bounded retries so we never loop forever.
                    self.ownership = ClipboardOwnership::None;
                    FlushDecision::ReleaseTrackingOnly
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenario_a_new_capture_replaces_old_and_rearms_20min_ttl() {
        let mut fe = FlushEngine::new();
        let t0 = Instant::now();

        assert_eq!(
            fe.on_clipboard_committed(101, t0),
            FlushDecision::ArmTimerMs(1_200_000)
        );
        assert_eq!(fe.owned_sequence(), Some(101));

        // Capture image2 before image1 expires
        fe.prepare_for_new_capture();
        assert_eq!(fe.owned_sequence(), None);

        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(
            fe.on_clipboard_committed(102, t1),
            FlushDecision::ArmTimerMs(1_200_000)
        );
        assert_eq!(fe.owned_sequence(), Some(102));
    }

    #[test]
    fn scenario_b_20min_unused_triggers_flush_and_is_idempotent() {
        let mut fe = FlushEngine::new();
        let t0 = Instant::now();
        fe.on_clipboard_committed(200, t0);

        // At 19m59s -> not expired yet, re-arms remaining 1s
        let before = t0 + Duration::from_secs(20 * 60 - 1);
        assert_eq!(
            fe.evaluate_expiry(200, before),
            FlushDecision::ArmTimerMs(1000)
        );

        // At 20m00s -> flush!
        let at_ttl = t0 + CLIPBOARD_IDLE_TTL;
        assert_eq!(
            fe.evaluate_expiry(200, at_ttl),
            FlushDecision::FlushClipboardNow { expected_seq: 200 }
        );

        assert_eq!(fe.on_flush_attempt_result(true, at_ttl), FlushDecision::NoOp);
        assert_eq!(fe.owned_sequence(), None);

        // Repeated check after flush is a strict NoOp
        assert_eq!(fe.evaluate_expiry(200, at_ttl), FlushDecision::NoOp);
    }

    #[test]
    fn scenario_c_external_copy_immediately_releases_sc_ownership() {
        let mut fe = FlushEngine::new();
        let t0 = Instant::now();
        fe.on_clipboard_committed(300, t0);

        // Another app copied text (seq changed 300 -> 301)
        assert_eq!(
            fe.on_clipboard_changed(301),
            FlushDecision::ReleaseTrackingOnly
        );
        assert_eq!(fe.owned_sequence(), None);

        // Even if timer fires later, sc will NEVER flush another app's clipboard
        assert_eq!(
            fe.evaluate_expiry(301, t0 + CLIPBOARD_IDLE_TTL),
            FlushDecision::NoOp
        );
    }

    #[test]
    fn scenario_d_sleep_wake_jump_flushes_immediately() {
        let mut fe = FlushEngine::new();
        let t0 = Instant::now();
        fe.on_clipboard_committed(400, t0);

        // System wakes 45 minutes later
        let after_wake = t0 + Duration::from_secs(45 * 60);
        assert_eq!(
            fe.evaluate_expiry(400, after_wake),
            FlushDecision::FlushClipboardNow { expected_seq: 400 }
        );
    }

    #[test]
    fn scenario_e_clipboard_lock_retries_bounded_then_releases() {
        let mut fe = FlushEngine::new();
        let t0 = Instant::now();
        fe.on_clipboard_committed(500, t0);

        let t1 = t0 + CLIPBOARD_IDLE_TTL;
        assert_eq!(
            fe.evaluate_expiry(500, t1),
            FlushDecision::FlushClipboardNow { expected_seq: 500 }
        );

        // Lock failure 1 -> retry in 10s
        assert_eq!(
            fe.on_flush_attempt_result(false, t1),
            FlushDecision::ArmTimerMs(10_000)
        );
        // Lock failure 2 -> retry in 10s
        assert_eq!(
            fe.on_flush_attempt_result(false, t1 + Duration::from_secs(10)),
            FlushDecision::ArmTimerMs(10_000)
        );
        // Lock failure 3 -> bounded give-up, release tracking
        assert_eq!(
            fe.on_flush_attempt_result(false, t1 + Duration::from_secs(20)),
            FlushDecision::ReleaseTrackingOnly
        );
        assert_eq!(fe.owned_sequence(), None);
    }
}
