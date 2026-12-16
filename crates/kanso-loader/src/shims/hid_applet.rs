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
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::elf_link::Linker;
use crate::ffi_switch::svcSleepThread;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::shims::{active_linker_with_mut, cached_console_op_mode, is_switch2_mode, pump_applet_messages_locked};

const NPAD_ID_NO1: u32 = 0;
const NPAD_ID_HANDHELD: u32 = 0x20;
const PAD_IDS: [u32; 4] = [0, 1, 2, 3];
const STYLE_FULL_KEY: u32 = 1 << 0;
const STYLE_HANDHELD: u32 = 1 << 1;
const STYLE_JOY_DUAL: u32 = 1 << 2;
const STYLE_JOY_LEFT: u32 = 1 << 3;
const STYLE_JOY_RIGHT: u32 = 1 << 4;
const RES_OK: u32 = 0;
const LOG_LIMIT: u32 = 16;
const TRANSITION_LOG_LIMIT: u32 = 32;

static LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static LAST_CS_SIG: AtomicU64 = AtomicU64::new(u64::MAX);
static LAST_POLL_SIG: AtomicU64 = AtomicU64::new(u64::MAX);
static POLL_LOG_COUNT: AtomicU32 = AtomicU32::new(0);

static FN_GET_NPAD_STYLE_SET: AtomicUsize = AtomicUsize::new(0);
static FN_SET_JOY_DUAL: AtomicUsize = AtomicUsize::new(0);
static FN_MERGE_SINGLE_JOY: AtomicUsize = AtomicUsize::new(0);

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

/// Chooses the actually connected controller from live `nn::hid::GetNpadStyleSet` bitmasks so
/// detached Joy-Cons or wireless controllers never receive a disconnected `NPAD_ID_HANDHELD`.
pub(crate) fn select_connected_controller(
    min_players: i8,
    max_players: i8,
    single_mode: bool,
    console_op_mode: u32,
    hh_style: u32,
    pad_styles: [u32; 4],
) -> ControllerSupportResultInfo {
    let connected_count = pad_styles.iter().filter(|&&s| s != 0).count();
    let best_pad = pad_styles
        .iter()
        .position(|&s| (s & (STYLE_FULL_KEY | STYLE_JOY_DUAL)) != 0)
        .or_else(|| pad_styles.iter().position(|&s| s != 0))
        .map(|i| PAD_IDS[i]);

    if console_op_mode == 0 && (hh_style & STYLE_HANDHELD) != 0 || (console_op_mode == 0 && hh_style != 0) {
        return ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_HANDHELD };
    }
    if let Some(id) = best_pad {
        let player_count = if single_mode {
            1
        } else {
            let max_p = max_players.max(1);
            let min_p = min_players.clamp(1, max_p);
            (connected_count as i8).clamp(min_p, max_p)
        };
        return ControllerSupportResultInfo { player_count, _pad: [0; 3], selected_id: id };
    }
    if hh_style != 0 {
        return ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_HANDHELD };
    }
    let player_count = if single_mode { 1 } else { min_players.clamp(1, max_players.max(1)) };
    ControllerSupportResultInfo { player_count, _pad: [0; 3], selected_id: NPAD_ID_NO1 }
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

fn resolve_hid_fn(slot: &AtomicUsize, sym: &str) -> Option<usize> {
    let cached = slot.load(Ordering::Acquire);
    if cached == usize::MAX {
        return None;
    }
    if cached != 0 {
        return Some(cached);
    }
    let addr = active_linker_with_mut(|l| l.find_module_symbol(sym))?;
    let val = addr.unwrap_or(usize::MAX);
    slot.store(val, Ordering::Release);
    addr
}

/// Queries `(handheld, [no1, no2, no3, no4])` via the game's SDK `nn::hid::GetNpadStyleSet`.
/// Must be called OUTSIDE `kanso_shims_tls_enter()` so game TLS and IPC session are active.
unsafe fn query_live_styles() -> Option<(u32, [u32; 4])> {
    let addr = resolve_hid_fn(&FN_GET_NPAD_STYLE_SET, "_ZN2nn3hid15GetNpadStyleSetERKj")?;
    let get_style: unsafe extern "C" fn(*const u32) -> u32 = core::mem::transmute(addr);
    let hh = get_style(&NPAD_ID_HANDHELD);
    let pads = [get_style(&PAD_IDS[0]), get_style(&PAD_IDS[1]), get_style(&PAD_IDS[2]), get_style(&PAD_IDS[3])];
    Some((hh, pads))
}

/// If detached single Joy-Cons sit unmerged as `JoyLeft` + `JoyRight` across `No1..No4`,
/// sets dual assignment mode and merges them into a single dual-Joy-Con controller.
/// Must be called OUTSIDE `kanso_shims_tls_enter()`.
unsafe fn try_merge_detached_joycons(pads: &mut [u32; 4]) -> bool {
    let is_single_left = |s: u32| (s & STYLE_JOY_LEFT) != 0 && (s & (STYLE_FULL_KEY | STYLE_JOY_DUAL)) == 0;
    let is_single_right = |s: u32| (s & STYLE_JOY_RIGHT) != 0 && (s & (STYLE_FULL_KEY | STYLE_JOY_DUAL)) == 0;
    let Some(i) = pads.iter().position(|&s| is_single_left(s)) else {
        return false;
    };
    let Some(j) = pads.iter().enumerate().position(|(idx, &s)| idx != i && is_single_right(s)) else {
        return false;
    };
    if let Some(addr) = resolve_hid_fn(&FN_SET_JOY_DUAL, "_ZN2nn3hid28SetNpadJoyAssignmentModeDualERKj") {
        let set_dual: unsafe extern "C" fn(*const u32) = core::mem::transmute(addr);
        set_dual(&PAD_IDS[i]);
        set_dual(&PAD_IDS[j]);
    }
    if let Some(addr) = resolve_hid_fn(&FN_MERGE_SINGLE_JOY, "_ZN2nn3hid24MergeSingleJoyAsDualModeERKjS2_") {
        let merge: unsafe extern "C" fn(*const u32, *const u32) -> u32 = core::mem::transmute(addr);
        let _ = merge(&PAD_IDS[i], &PAD_IDS[j]);
    }
    if let Some((_, updated)) = query_live_styles() {
        *pads = updated;
    }
    true
}

fn pack_style_sig(hh: u32, pads: [u32; 4], extra: u32) -> u64 {
    ((extra as u64 & 0xF) << 60)
        | ((hh as u64 & 0xFFFFF) << 40)
        | ((pads[0] as u64 & 0xFFFFF) << 20)
        | (pads[1] as u64 & 0xFFFFF)
}

/// Polls live `nn::hid` controller styles periodically and auto-merges detached Joy-Cons when
/// handheld rails disconnect. Must be called OUTSIDE `kanso_shims_tls_enter()` with no locks held.
pub(crate) unsafe fn poll_controller_mode() {
    if is_switch2_mode() {
        return;
    }
    let Some((hh, mut pads)) = query_live_styles() else {
        return;
    };
    let merged = if hh == 0 { try_merge_detached_joycons(&mut pads) } else { false };
    let console_op = cached_console_op_mode();
    let sig = pack_style_sig(hh, pads, console_op);
    if LAST_POLL_SIG.swap(sig, Ordering::AcqRel) != sig
        && POLL_LOG_COUNT.fetch_add(1, Ordering::Relaxed) < TRANSITION_LOG_LIMIT
    {
        log_rust(format_args!(
            "[hid] live styles: hh=0x{:x} no1=0x{:x} no2=0x{:x} console_op={} merged={}",
            hh, pads[0], pads[1], console_op, merged as u8
        ));
    }
}

unsafe fn complete_controller_support(label: &str, out: *mut ControllerSupportResultInfo, arg: *const u8) -> u32 {
    let g = kanso_shims_tls_enter();
    let _ = pump_applet_messages_locked();
    kanso_shims_tls_exit(g);

    let (min_players, max_players, single_mode) = read_arg_summary(arg);
    let console_op = cached_console_op_mode();
    if let Some((mut hh, mut pads)) = query_live_styles() {
        for iter in 0..24 {
            if hh == 0 {
                let _ = try_merge_detached_joycons(&mut pads);
            }
            if hh != 0 || pads.iter().any(|&s| s != 0) {
                break;
            }
            if iter == 23 {
                break;
            }
            svcSleepThread(25_000_000);
            if let Some((nhh, npads)) = query_live_styles() {
                hh = nhh;
                pads = npads;
            } else {
                break;
            }
        }
        let info = select_connected_controller(min_players, max_players, single_mode, console_op, hh, pads);
        write_result(out, info);
        let sig = pack_style_sig(hh, pads, info.selected_id ^ (info.player_count as u32));
        if LAST_CS_SIG.swap(sig, Ordering::AcqRel) != sig {
            log_rust(format_args!(
                "[hid] {label}(min={min_players} max={max_players} single={single_mode}) -> players={} id=0x{:x} (op={console_op} hh=0x{:x} no1=0x{:x} no2=0x{:x})",
                info.player_count, info.selected_id, hh, pads[0], pads[1]
            ));
        }
        return RES_OK;
    }

    let info = build_result_info(min_players, max_players, single_mode, console_op);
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

    #[test]
    fn select_connected_controller_tracks_detach_dock_and_reattach() {
        // Handheld attached (console_op=0, handheld style set) -> NPAD_ID_HANDHELD
        assert_eq!(
            select_connected_controller(1, 4, true, 0, STYLE_HANDHELD, [0; 4]),
            ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_HANDHELD }
        );
        // Tabletop Joy-Cons detached (console_op=0, hh=0, No1=JoyDual) -> NPAD_ID_NO1, never stale 0x20
        assert_eq!(
            select_connected_controller(0, 4, true, 0, 0, [STYLE_JOY_DUAL, 0, 0, 0]),
            ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_NO1 }
        );
        // Docked with Pro Controller (console_op=1, No1=FullKey) -> NPAD_ID_NO1
        assert_eq!(
            select_connected_controller(0, 4, true, 1, 0, [STYLE_FULL_KEY, 0, 0, 0]),
            ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_NO1 }
        );
        // Docked 2-player multiplayer
        assert_eq!(
            select_connected_controller(1, 4, false, 1, 0, [STYLE_FULL_KEY, STYLE_JOY_DUAL, 0, 0]),
            ControllerSupportResultInfo { player_count: 2, _pad: [0; 3], selected_id: NPAD_ID_NO1 }
        );
        // Re-attached handheld after undock
        assert_eq!(
            select_connected_controller(1, 4, true, 0, STYLE_HANDHELD, [0; 4]),
            ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_HANDHELD }
        );
        // Temporarily zero controllers connected -> safe fallback to No1 (never stale 0x20)
        assert_eq!(
            select_connected_controller(0, 4, true, 0, 0, [0; 4]),
            ControllerSupportResultInfo { player_count: 1, _pad: [0; 3], selected_id: NPAD_ID_NO1 }
        );
    }
}
