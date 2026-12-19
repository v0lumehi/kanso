//! `nn::mii` library-applet take-over for Switch 1 games.
//!
//! The Switch 1 SDK's `nn::mii::AppendMii`, `ShowMiiEdit`, `AppendMiiImage`, `UpdateMiiImage`, and
//! `StartApplet` call `nn::applet::CreateLibraryApplet`, which dereferences the uninitialized
//! `nn::am` singleton because Kanso replaces `nn::oe::Initialize` for Switch 1 games. Selecting
//! "Mii erstellen" in Mario Kart 8 Deluxe's Mii selector calls `nn::mii::AppendMii` and crashes HOS.
//!
//! Returning `nn::mii::ResultCanceled` (`0xE7E`, module 126, description 7) cleanly cancels the
//! applet request and lets the game return to its selector.

#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::elf_link::Linker;
use crate::ffi_switch::makeresult;
use crate::shims::core::log_rust;

/// `nn::mii::ResultCanceled` (module 126, description 7 = `0xE7E`).
pub(crate) const RESULT_CANCELED: u32 = makeresult(126, 7);

const LOG_LIMIT: u32 = 8;
static LOG_COUNT: AtomicU32 = AtomicU32::new(0);

fn log_cancel(name: &str) {
    if LOG_COUNT.fetch_add(1, Ordering::Relaxed) < LOG_LIMIT {
        log_rust(format_args!("[mii] {name}() -> canceled (0x{RESULT_CANCELED:x})"));
    }
}

unsafe extern "C" fn shim_mii_AppendMii(_out_index: *mut i32) -> u32 {
    log_cancel("AppendMii");
    RESULT_CANCELED
}

unsafe extern "C" fn shim_mii_ShowMiiEdit() -> u32 {
    log_cancel("ShowMiiEdit");
    RESULT_CANCELED
}

unsafe extern "C" fn shim_mii_AppendMiiImage(_out_index: *mut i32, _uuid: *const c_void, _type_mask: i32) -> u32 {
    log_cancel("AppendMiiImage");
    RESULT_CANCELED
}

unsafe extern "C" fn shim_mii_UpdateMiiImage(
    _out_index: *mut i32,
    _uuid: *const c_void,
    _out_uuid: *mut c_void,
    _type_mask: i32,
) -> u32 {
    log_cancel("UpdateMiiImage");
    RESULT_CANCELED
}

unsafe extern "C" fn shim_mii_StartApplet(_out: *mut c_void, _input: *const c_void) -> u32 {
    log_cancel("StartApplet");
    RESULT_CANCELED
}

/// Registers `nn::mii` applet take-over shims for Switch 1 games.
pub fn register_mii_applet(linker: &mut Linker) {
    linker.register_shim("_ZN2nn3mii9AppendMiiEPi", shim_mii_AppendMii as *const () as usize);
    linker.register_shim("_ZN2nn3mii11ShowMiiEditEv", shim_mii_ShowMiiEdit as *const () as usize);
    linker
        .register_shim("_ZN2nn3mii14AppendMiiImageEPiPKNS_4util4UuidEi", shim_mii_AppendMiiImage as *const () as usize);
    linker.register_shim(
        "_ZN2nn3mii14UpdateMiiImageEPiRKNS_4util4UuidEPS4_i",
        shim_mii_UpdateMiiImage as *const () as usize,
    );
    linker.register_shim(
        "_ZN2nn3mii11StartAppletEPNS0_12AppletOutputERKNS0_11AppletInputE",
        shim_mii_StartApplet as *const () as usize,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_canceled_matches_sdk_value() {
        assert_eq!(RESULT_CANCELED, 0xE7E);
    }

    #[test]
    fn registers_mii_applet_symbols() {
        let mut linker = Linker::new();
        register_mii_applet(&mut linker);
        for sym in [
            "_ZN2nn3mii9AppendMiiEPi",
            "_ZN2nn3mii11ShowMiiEditEv",
            "_ZN2nn3mii14AppendMiiImageEPiPKNS_4util4UuidEi",
            "_ZN2nn3mii14UpdateMiiImageEPiRKNS_4util4UuidEPS4_i",
            "_ZN2nn3mii11StartAppletEPNS0_12AppletOutputERKNS0_11AppletInputE",
        ] {
            assert!(linker.resolve_symbol(sym).0.is_some(), "missing shim for {sym}");
        }
    }
}
