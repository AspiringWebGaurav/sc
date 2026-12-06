//! Dynamic Windows power, CPU priority, and working-set management.
//!
//! When `sc` is idle in the system tray, it enters Windows EcoQoS (Efficiency Mode),
//! lowers its scheduling priority to `BELOW_NORMAL_PRIORITY_CLASS`, and trims freed
//! heap pages from its working set — zero polling, zero sleep loops, zero SSD writes.
//!
//! The instant the user presses `Ctrl+Shift+G` or opens the Settings UI, `sc`
//! dynamically exits EcoQoS and restores `NORMAL_PRIORITY_CLASS` so capture and
//! rendering run at full native speed, then drops back to Efficiency Mode once done.

use std::mem::size_of;
use std::sync::atomic::{AtomicU8, Ordering};

use windows::Win32::System::Threading::{
    GetCurrentProcess, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    SetProcessWorkingSetSize, BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PowerMode {
    Unknown = 0,
    Idle = 1,
    Active = 2,
}

static CURRENT_MODE: AtomicU8 = AtomicU8::new(PowerMode::Unknown as u8);

/// Returns the current tracked power mode (for diagnostics & unit tests).
#[cfg(test)]
pub fn current_mode() -> PowerMode {
    match CURRENT_MODE.load(Ordering::Acquire) {
        1 => PowerMode::Idle,
        2 => PowerMode::Active,
        _ => PowerMode::Unknown,
    }
}

fn apply_eco_qos(enable: bool) -> bool {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enable {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as *const std::ffi::c_void,
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok()
    }
}

/// Releases freed heap pages back to Windows without touching the SSD pagefile.
pub fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Switches `sc.exe` into Windows Efficiency Mode (EcoQoS + Below Normal + trimmed RAM).
/// Safe and cheap to call repeatedly; skips redundant OS syscalls if already idle.
pub fn enter_idle_mode() {
    let prev = CURRENT_MODE.swap(PowerMode::Idle as u8, Ordering::AcqRel);
    if prev != PowerMode::Idle as u8 {
        apply_eco_qos(true);
        unsafe {
            let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
        }
    }
    trim_working_set();
}

/// Switches `sc.exe` to full-performance normal priority for active capture or UI work.
/// Skips redundant OS syscalls if already active.
pub fn enter_active_mode() {
    let prev = CURRENT_MODE.swap(PowerMode::Active as u8, Ordering::AcqRel);
    if prev != PowerMode::Active as u8 {
        apply_eco_qos(false);
        unsafe {
            let _ = SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eco_qos_and_priority_scaling_stress_1000_cycles() {
        enter_active_mode();
        assert_eq!(current_mode(), PowerMode::Active);
        enter_idle_mode();
        assert_eq!(current_mode(), PowerMode::Idle);

        for _ in 0..1000 {
            enter_active_mode();
            assert_eq!(current_mode(), PowerMode::Active);
            enter_idle_mode();
            assert_eq!(current_mode(), PowerMode::Idle);
        }
        assert!(apply_eco_qos(true));
        assert!(apply_eco_qos(false));
        enter_idle_mode();
        assert_eq!(current_mode(), PowerMode::Idle);
    }
}
