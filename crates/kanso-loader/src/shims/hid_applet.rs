//! `nn::hid` controller applet take-over for Switch 1 games.
//!
//! The Switch 1 SDK's `nn::hid::ShowControllerSupport*`, `ShowControllerStrapGuide`, and
//! `ShowControllerFirmwareUpdate*` open a library applet via `nn::applet::CreateLibraryApplet`,
//! which calls `nn::am::GetSelfController` and dereferences the SDK's `nn::am` applet proxy
//! singleton created by `nn::oe::Initialize`. Because Kanso replaces `nn::oe::Initialize` for
//! Switch 1 games (`shims::sys`), that singleton is null and dereferencing it faults with console
//! error `2168-0002` (Ori and the Will of the Wisps during title init, run `ori-04`).
//!
//! These shims log the call (rate-limited) and return success with a sensible
//! `ControllerSupportResultInfo` matching the active handheld/docked mode so the game continues
//! cleanly without entering the uninitialized SDK applet client.

#![allow(non_snake_case)]

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::elf_link::Linker;
use crate::shims::cached_op_mode;
use crate::shims::core::log_rust;

const NPAD_ID_NO1: u32 = 0;
const NPAD_ID_HANDHELD: u32 = 0x20;
const RES_OK: u32 = 0;
const LOG_LIMIT: u32 = 16;

static LOG_COUNT: AtomicU32 = AtomicU32::new(0);

/// ABI layout of `nn::hid::ControllerSupportResultInfo` (`playerCount`, 3-byte pad, `selectedId`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ControllerSupportResultInfo {
    pub player_count: i8,
    pub _pad: [u8; 3],
    pub selected_id: u32,
}

const _: () = assert!(core::mem::size_of::<ControllerSupportResultInfo>() == 8);

/// Reads `(player_count_min, player_count_max, enable_single_mode)` from offsets 0, 1, and 5 of
/// `nn::hid::ControllerSupportArg`, returning `(1, 1, true)` when `arg` is null.
pub(crate) unsafe fn read_arg_summary(arg: *const u8) -> (i8, i8, bool) {
    if arg.is_null() {
        return (1, 1, true);
    }
    let min_players = core::ptr::read_unaligned(arg as *const i8);
    let max_players = core::ptr::read_unaligned(arg.add(1) as *const i8);
    let single_mode = core::ptr::read_unaligned(arg.add(5)) != 0;
    (min_players, max_players, single_mode)
}

/// Builds a valid `ControllerSupportResultInfo` for the requested player bounds and `op_mode`
/// (`0` = handheld, non-zero = docked/player 1).
pub(crate) fn build_result_info(
    min_players: i8,
    max_players: i8,
    single_mode: bool,
    op_mode: u32,
) -> ControllerSupportResultInfo {
    let player_count = if single_mode { 1 } else { min_players.clamp(1, max_players.max(1)) };
    let selected_id = if op_mode == 0 { NPAD_ID_HANDHELD } else { NPAD_ID_NO1 };
    ControllerSupportResultInfo { player_count, _pad: [0; 3], selected_id }
}

unsafe fn write_result(out: *mut ControllerSupportResultInfo, info: ControllerSupportResultInfo) {
    if !out.is_null() {
        core::ptr::write_unaligned(out, info);
    }
}

fn log_limited(args: core::fmt::Arguments<'_>) {
    if LOG_COUNT.fetch_add(1, Ordering::Relaxed) < LOG_LIMIT {
        log_rust(args);
    }
}

unsafe fn complete_controller_support(label: &str, out: *mut ControllerSupportResultInfo, arg: *const u8) -> u32 {
    let (min_players, max_players, single_mode) = read_arg_summary(arg);
    let info = build_result_info(min_players, max_players, single_mode, cached_op_mode());
    write_result(out, info);
    log_limited(format_args!(
        "[hid] {label}(min={min_players} max={max_players} single={single_mode}) -> players={} id=0x{:x}",
        info.player_count, info.selected_id
    ));
    RES_OK
}

unsafe extern "C" fn shim_hid_ShowControllerSupport(arg: *const u8) -> u32 {
    complete_controller_support("ShowControllerSupport", core::ptr::null_mut(), arg)
}

unsafe extern "C" fn shim_hid_ShowControllerSupport_res(out: *mut ControllerSupportResultInfo, arg: *const u8) -> u32 {
    complete_controller_support("ShowControllerSupport", out, arg)
}

unsafe extern "C" fn shim_hid_ShowControllerSupportForSystem(arg: *const u8, _suspend: bool) -> u32 {
    complete_controller_support("ShowControllerSupportForSystem", core::ptr::null_mut(), arg)
}

unsafe extern "C" fn shim_hid_ShowControllerSupportForSystem_res(
    out: *mut ControllerSupportResultInfo,
    arg: *const u8,
    _suspend: bool,
) -> u32 {
    complete_controller_support("ShowControllerSupportForSystem", out, arg)
}

unsafe extern "C" fn shim_hid_ShowControllerSupportCore(
    out: *mut ControllerSupportResultInfo,
    arg: *const u8,
    _priv_arg: *const c_void,
) -> u32 {
    complete_controller_support("ShowControllerSupportCore", out, arg)
}

unsafe extern "C" fn shim_hid_ShowControllerStrapGuide() {
    log_limited(format_args!("[hid] ShowControllerStrapGuide -> ok"));
}

unsafe extern "C" fn shim_hid_ShowControllerFirmwareUpdate(_arg: *const c_void) -> u32 {
    log_limited(format_args!("[hid] ShowControllerFirmwareUpdate -> ok"));
    RES_OK
}

unsafe extern "C" fn shim_hid_ShowControllerFirmwareUpdateForSystem(_arg: *const c_void, _caller: u32) -> u32 {
    log_limited(format_args!("[hid] ShowControllerFirmwareUpdateForSystem -> ok"));
    RES_OK
}

unsafe extern "C" fn shim_hid_ShowControllerFirmwareUpdateCore(_arg: *const c_void, _priv_arg: *const c_void) -> u32 {
    log_limited(format_args!("[hid] ShowControllerFirmwareUpdateCore -> ok"));
    RES_OK
}

/// For Switch 1 games only, where Kanso replaces `nn::oe::Initialize` (see `shims::sys`).
pub fn register_hid_applet(linker: &mut Linker) {
    let mut reg = |sym: &str, addr: usize| {
        linker.register_shim(sym, addr);
    };
    reg(
        "_ZN2nn3hid21ShowControllerSupportERKNS0_20ControllerSupportArgE",
        shim_hid_ShowControllerSupport as *const () as usize,
    );
    reg(
        "_ZN2nn3hid21ShowControllerSupportEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgE",
        shim_hid_ShowControllerSupport_res as *const () as usize,
    );
    reg(
        "_ZN2nn3hid6system30ShowControllerSupportForSystemERKNS0_20ControllerSupportArgEb",
        shim_hid_ShowControllerSupportForSystem as *const () as usize,
    );
    reg(
        "_ZN2nn3hid6system30ShowControllerSupportForSystemEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgEb",
        shim_hid_ShowControllerSupportForSystem_res as *const () as usize,
    );
    reg(
        "_ZN2nn3hid6detail25ShowControllerSupportCoreEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgERKNS0_6system27ControllerSupportArgPrivateE",
        shim_hid_ShowControllerSupportCore as *const () as usize,
    );
    reg("_ZN2nn3hid24ShowControllerStrapGuideEv", shim_hid_ShowControllerStrapGuide as *const () as usize);
    reg(
        "_ZN2nn3hid28ShowControllerFirmwareUpdateERKNS0_27ControllerFirmwareUpdateArgE",
        shim_hid_ShowControllerFirmwareUpdate as *const () as usize,
    );
    reg(
        "_ZN2nn3hid6system37ShowControllerFirmwareUpdateForSystemERKNS0_27ControllerFirmwareUpdateArgENS1_23ControllerSupportCallerE",
        shim_hid_ShowControllerFirmwareUpdateForSystem as *const () as usize,
    );
    reg(
        "_ZN2nn3hid6detail32ShowControllerFirmwareUpdateCoreERKNS0_27ControllerFirmwareUpdateArgERKNS0_6system27ControllerSupportArgPrivateE",
        shim_hid_ShowControllerFirmwareUpdateCore as *const () as usize,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_result_info_handles_modes_and_player_bounds() {
        assert_eq!(
            build_result_info(1, 4, true, 0),
            ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_HANDHELD }
        );
        assert_eq!(
            build_result_info(2, 4, false, 1),
            ControllerSupportResultInfo { player_count: 2, _pad: [0; 3], selected_id: NPAD_ID_NO1 }
        );
        assert_eq!(
            build_result_info(0, 0, false, 0),
            ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_HANDHELD }
        );
        assert_eq!(
            build_result_info(6, 2, false, 1),
            ControllerSupportResultInfo { player_count: 2, _pad: [0; 3], selected_id: NPAD_ID_NO1 }
        );
    }

    #[test]
    fn write_result_handles_non_null_and_null_and_reads_arg() {
        let mut arg = [0u8; 8];
        arg[0] = 2;
        arg[1] = 4;
        arg[5] = 0;
        assert_eq!(unsafe { read_arg_summary(arg.as_ptr()) }, (2, 4, false));
        assert_eq!(unsafe { read_arg_summary(core::ptr::null()) }, (1, 1, true));

        let mut out = ControllerSupportResultInfo { player_count: 0, _pad: [0xFF; 3], selected_id: 0 };
        let info = build_result_info(2, 4, false, 0);
        unsafe { write_result(&mut out, info) };
        assert_eq!(out, info);
        unsafe { write_result(core::ptr::null_mut(), info) };
    }

    #[test]
    fn every_hid_applet_shim_resolves_as_a_shim() {
        let mut linker = Linker::new();
        register_hid_applet(&mut linker);
        for sym in [
            "_ZN2nn3hid21ShowControllerSupportERKNS0_20ControllerSupportArgE",
            "_ZN2nn3hid21ShowControllerSupportEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgE",
            "_ZN2nn3hid6system30ShowControllerSupportForSystemERKNS0_20ControllerSupportArgEb",
            "_ZN2nn3hid6system30ShowControllerSupportForSystemEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgEb",
            "_ZN2nn3hid6detail25ShowControllerSupportCoreEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgERKNS0_6system27ControllerSupportArgPrivateE",
            "_ZN2nn3hid24ShowControllerStrapGuideEv",
            "_ZN2nn3hid28ShowControllerFirmwareUpdateERKNS0_27ControllerFirmwareUpdateArgE",
            "_ZN2nn3hid6system37ShowControllerFirmwareUpdateForSystemERKNS0_27ControllerFirmwareUpdateArgENS1_23ControllerSupportCallerE",
            "_ZN2nn3hid6detail32ShowControllerFirmwareUpdateCoreERKNS0_27ControllerFirmwareUpdateArgERKNS0_6system27ControllerSupportArgPrivateE",
        ] {
            assert!(linker.resolve_symbol(sym).1, "missing shim {sym}");
        }
    }
}
