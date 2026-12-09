//! Switch 2 menu MTP bridge: thin wrapper over [`kanso_usbmtp::server`] that maps
//! `kanso-mtp` status snapshots to `kanso_core::platform::UsbMtpStatus` for the UI.

use kanso_core::platform::{UsbMtpDir, UsbMtpState};
use kanso_mtp::{AppState, XferDir};

pub const fn map_app_state(st: AppState) -> UsbMtpState {
    match st {
        AppState::Starting => UsbMtpState::Starting,
        AppState::WaitingCable => UsbMtpState::WaitingCable,
        AppState::Connected => UsbMtpState::Connected,
        AppState::Session => UsbMtpState::Session,
        AppState::Transfer => UsbMtpState::Transferring,
        AppState::Error => UsbMtpState::Error,
    }
}

pub const fn map_xfer_dir(dir: XferDir) -> UsbMtpDir {
    match dir {
        XferDir::None => UsbMtpDir::None,
        XferDir::ToPc => UsbMtpDir::ToPc,
        XferDir::ToSwitch => UsbMtpDir::ToSwitch,
        XferDir::Copy => UsbMtpDir::Copy,
    }
}

pub const fn compute_speed_kbs(done: u64, start_ms: u64, now_ms: u64) -> u32 {
    if start_ms == 0 || now_ms <= start_ms {
        return 0;
    }
    let elapsed = now_ms - start_ms;
    ((done.saturating_mul(1000)) / (elapsed.saturating_mul(1024))) as u32
}

/// Menu worker thread priority.
pub const MTP_THREAD_PRIO: i32 = 0x24;
/// Preferred menu worker core (falls back to `kanso_usbmtp::server::FALLBACK_CORE`).
pub const MTP_THREAD_CORE: i32 = 2;

#[cfg(target_os = "none")]
mod imp {
    use super::*;
    use alloc::string::String;

    use kanso_core::platform::UsbMtpStatus;
    use kanso_usbmtp::server;

    use crate::ffi::{arm_get_system_tick, arm_ticks_to_ms};

    pub fn shutdown() {
        server::stop();
    }

    pub fn set_enabled(enabled: bool) {
        if !enabled {
            shutdown();
            return;
        }
        // Errors are recorded in the shared status block and surfaced via `poll_status`.
        let _ = server::start(MTP_THREAD_PRIO, MTP_THREAD_CORE);
    }

    pub fn poll_status() -> UsbMtpStatus {
        if !server::is_active() {
            return UsbMtpStatus::default();
        }
        let snap = server::status();
        let now_ms = unsafe { arm_ticks_to_ms(arm_get_system_tick()) };
        let speed_kbs =
            if snap.state == AppState::Transfer { compute_speed_kbs(snap.done, snap.start_ms, now_ms) } else { 0 };
        let name = if snap.state == AppState::Error && !snap.error_str().is_empty() {
            String::from(snap.error_str())
        } else {
            String::from(snap.name_str())
        };
        UsbMtpStatus {
            state: map_app_state(snap.state),
            speed_mps: snap.usb_speed_mps,
            dir: map_xfer_dir(snap.dir),
            done: snap.done,
            total: snap.total,
            speed_kbs,
            files_received: snap.files_to_switch,
            sd_changes: snap.sd_changes,
            name,
        }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;
