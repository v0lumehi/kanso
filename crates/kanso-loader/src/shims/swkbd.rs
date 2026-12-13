//! `nn::swkbd` take-over for Switch 1 games: the software keyboard of the console.
//!
//! The SDK's `ShowKeyboard` starts the keyboard applet through `nn::la` on the application proxy that
//! `nn::oe::Initialize` opens. Kanso replaces `nn::oe::Initialize` for Switch 1 games (`shims::sys`), so the SDK
//! has no proxy of its own. Pokémon Brilliant Diamond ends with a data abort (console error 2168-0002, runs
//! 2026-12-09-bdsp24 and bdsp25) when it opens the keyboard for the name of the player. This shim shows the
//! keyboard of the console with libounce on Kanso's own proxy instead.
//!
//! `ShowKeyboardArg` starts with the `KeyboardConfig` that the applet reads, and its first 0x3c0 bytes have the
//! layout of libnx's `SwkbdArgCommon` (type, OK text, header 0x24, sub text 0xa6, guide 0x1a8, lengths 0x3ac and
//! 0x3b0). The SDK keeps the initial text as UTF-16 in its work buffer (pointer at 0x4d0, offset 0x3c0, units
//! 0x3c4). The offsets are those that nxkit's `nn::swkbd` take-over reads (`nxkit-svc-system/src/sdk/swkbd.rs`).
//!
//! When the applet cannot start, the shim logs why and returns the initial text, or a fixed name, so that the game
//! does not ask again forever.

#![allow(non_snake_case)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};

use crate::elf_link::Linker;
use crate::ffi_switch::{swkbdClose, swkbdConfigMakePresetDefault, swkbdConfigSetInitialText, swkbdCreate, swkbdShow};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};

/// Bytes at the start of `ShowKeyboardArg` that have the layout of libnx's `SwkbdArgCommon`.
pub(crate) const ARG_COMMON: usize = 0x3c0;
const ARG_MAXLEN: usize = 0x3ac;
const ARG_MINLEN: usize = 0x3b0;
/// The SDK's "return text as UTF-8" flag. In `SwkbdArgCommon` this byte is the high byte of the newline flag.
const ARG_UTF8: usize = 0x3bd;
const ARG_INIT_OFF: usize = 0x3c0;
const ARG_INIT_LEN: usize = 0x3c4;
const ARG_WORKBUF: usize = 0x4d0;
/// The SDK's result for a keyboard the player closed (module 159, description 1).
const CANCELED: u32 = 0x29f;
/// libnx's `LibnxError_LibAppletBadExit`: the player cancelled, or the applet ended abnormally.
const APPLET_CLOSED: u32 = 0x5d59;
/// Bytes kept for libnx's `SwkbdConfig` (it is about 0x430 bytes).
const CONFIG_BYTES: usize = 0x800;
/// Bytes of the UTF-8 text the applet returns (it returns at most 500 UTF-16 units).
const OUT_BYTES: usize = 0x800;
/// Most UTF-16 units of an initial text.
const INITIAL_UNITS: usize = 500;
/// The name the game gets when the keyboard cannot be shown and it has no initial text.
const FALLBACK_TEXT: &str = "Kanso";

/// The `SwkbdArgCommon` bytes for the applet from the game's argument: the game's UTF-8 flag is not a field of the
/// applet's struct and would turn on its Return key.
pub(crate) fn applet_arg_common(arg: &[u8]) -> [u8; ARG_COMMON] {
    let mut out = [0u8; ARG_COMMON];
    let n = arg.len().min(ARG_COMMON);
    out[..n].copy_from_slice(&arg[..n]);
    out[ARG_UTF8] = 0;
    out
}

fn read_i32(b: &[u8], at: usize) -> i32 {
    b.get(at..at + 4).map_or(0, |w| i32::from_le_bytes([w[0], w[1], w[2], w[3]]))
}

/// The text the game gets, cut to `max_len` UTF-16 units (none when 0 or less) without splitting a pair.
fn cut_to_units(text: &str, max_len: i32) -> Vec<u16> {
    let max = if max_len > 0 { max_len as usize } else { usize::MAX };
    let mut out = Vec::new();
    for c in text.chars() {
        let mut b = [0u16; 2];
        let u = c.encode_utf16(&mut b);
        if out.len() + u.len() > max {
            break;
        }
        out.extend_from_slice(u);
    }
    out
}

/// The bytes to write into the game's `String` buffer of `cap` bytes, which is zeroed first: UTF-16 units, or
/// UTF-8 when the game asked for it, always with room for the terminator and without a split character.
pub(crate) fn game_string_bytes(text: &str, max_len: i32, utf8: bool, cap: usize) -> Vec<u8> {
    let units = cut_to_units(text, max_len);
    let mut out = Vec::new();
    if utf8 {
        for c in char::decode_utf16(units.iter().copied()) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            let mut b = [0u8; 4];
            let s = c.encode_utf8(&mut b);
            if out.len() + s.len() + 1 > cap {
                break;
            }
            out.extend_from_slice(s.as_bytes());
        }
    } else {
        let fit = (cap / 2).saturating_sub(1);
        let mut n = units.len().min(fit);
        // Do not end on the first half of a pair.
        if n > 0 && n < units.len() && (0xd800..0xdc00).contains(&units[n - 1]) {
            n -= 1;
        }
        for u in &units[..n] {
            out.extend_from_slice(&u.to_le_bytes());
        }
    }
    out
}

/// The text the game gets when the keyboard cannot be shown: its initial text, or a fixed name; `None` when that
/// is shorter than the game's minimum.
pub(crate) fn fallback_text(initial: &str, min_len: i32, max_len: i32) -> Option<String> {
    let base = if initial.is_empty() { FALLBACK_TEXT } else { initial };
    let units = cut_to_units(base, max_len);
    if (units.len() as i64) < i64::from(min_len) {
        return None;
    }
    Some(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect())
}

/// UTF-16 units up to the first 0, as text.
fn text_of_units(units: &[u16]) -> String {
    let n = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    char::decode_utf16(units[..n].iter().copied()).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// Shows the console's keyboard. `Err` has the libounce result.
unsafe fn show_console_keyboard(common: &[u8; ARG_COMMON], initial: &str) -> Result<String, u32> {
    let mut config = vec![0u64; CONFIG_BYTES / 8];
    let c = config.as_mut_ptr() as *mut c_void;
    let rc = swkbdCreate(c, 0);
    if rc != 0 {
        return Err(rc);
    }
    swkbdConfigMakePresetDefault(c);
    core::ptr::copy_nonoverlapping(common.as_ptr(), c as *mut u8, ARG_COMMON);
    if !initial.is_empty() {
        let mut z = Vec::from(initial.as_bytes());
        z.push(0);
        swkbdConfigSetInitialText(c, z.as_ptr() as *const c_char);
    }
    let mut out = vec![0u8; OUT_BYTES];
    let rc = swkbdShow(c, out.as_mut_ptr() as *mut c_char, out.len());
    swkbdClose(c);
    if rc != 0 {
        return Err(rc);
    }
    let n = out.iter().position(|&b| b == 0).unwrap_or(out.len());
    Ok(String::from_utf8_lossy(&out[..n]).into_owned())
}

/// `nn::swkbd::ShowKeyboard(String*, ShowKeyboardArg const&)`.
unsafe extern "C" fn shim_swkbd_ShowKeyboard(out: *mut u64, arg: *const u8) -> u32 {
    if out.is_null() || arg.is_null() {
        return CANCELED;
    }
    let guard = kanso_shims_tls_enter();
    let a = core::slice::from_raw_parts(arg, ARG_WORKBUF + 8);
    let (max_len, min_len) = (read_i32(a, ARG_MAXLEN), read_i32(a, ARG_MINLEN));
    let utf8 = a[ARG_UTF8] != 0;
    let work = core::ptr::read_unaligned(arg.add(ARG_WORKBUF) as *const u64);
    let (init_off, init_len) = (read_i32(a, ARG_INIT_OFF), read_i32(a, ARG_INIT_LEN));
    let initial = if work != 0 && init_off >= 0 && init_len > 0 {
        let p = (work as usize + init_off as usize) as *const u16;
        let units: Vec<u16> =
            (0..(init_len as usize).min(INITIAL_UNITS)).map(|i| core::ptr::read_unaligned(p.add(i))).collect();
        text_of_units(&units)
    } else {
        String::new()
    };
    let text = if crate::input_script::is_active() {
        let t = fallback_text(&initial, min_len, max_len);
        log_rust(format_args!("[swkbd] input_script active: auto-submitting {:?}", t.as_deref().unwrap_or("a cancel")));
        t
    } else {
        let common = applet_arg_common(a);
        match show_console_keyboard(&common, &initial) {
            Ok(t) => Some(t),
            Err(APPLET_CLOSED) => None,
            Err(rc) => {
                let t = fallback_text(&initial, min_len, max_len);
                log_rust(format_args!(
                    "[swkbd] the console keyboard did not start (rc=0x{rc:x}): the game gets {:?}",
                    t.as_deref().unwrap_or("a cancel")
                ));
                t
            }
        }
    };
    let res = match &text {
        Some(t) => {
            let (buf, cap) = (*out as *mut u8, *out.add(1) as usize);
            if !buf.is_null() && cap > 0 {
                core::ptr::write_bytes(buf, 0, cap);
                let bytes = game_string_bytes(t, max_len, utf8, cap);
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
            }
            0
        }
        None => CANCELED,
    };
    log_rust(format_args!(
        "[swkbd] ShowKeyboard initial {:?} length {}..{} utf8 {} -> {}",
        initial,
        min_len,
        max_len,
        utf8,
        match &text {
            Some(t) => alloc::format!("{t:?}"),
            None => String::from("cancel"),
        }
    ));
    crate::ovk_vk::core::KEYBOARD_SHOWN.store(true, core::sync::atomic::Ordering::Relaxed);
    kanso_shims_tls_exit(guard);
    res
}

/// For Switch 1 games only, where Kanso replaces `nn::oe::Initialize` (see `shims::sys`).
pub fn register_swkbd(linker: &mut Linker) {
    linker.register_shim(
        "_ZN2nn5swkbd12ShowKeyboardEPNS0_6StringERKNS0_15ShowKeyboardArgE",
        shim_swkbd_ShowKeyboard as *const () as usize,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16_bytes(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    /// The name the player types on the console reaches the game as UTF-16, cut to the game's maximum.
    #[test]
    fn the_typed_name_reaches_the_game_as_utf16_within_its_limits() {
        assert_eq!(game_string_bytes("Lucas", 12, false, 26), utf16_bytes("Lucas"));
        assert_eq!(game_string_bytes("Lucas", 3, false, 26), utf16_bytes("Luc"));
        // A buffer of 8 bytes has room for three units and the terminator.
        assert_eq!(game_string_bytes("Lucas", 12, false, 8), utf16_bytes("Luc"));
        // A pair is not split.
        assert_eq!(game_string_bytes("a😀", 2, false, 26), utf16_bytes("a"));
        assert_eq!(game_string_bytes("a😀", 3, false, 26), utf16_bytes("a😀"));
    }

    #[test]
    fn a_game_that_asks_for_utf8_gets_utf8_with_room_for_the_terminator() {
        assert_eq!(game_string_bytes("Löwe", 12, true, 32), "Löwe".as_bytes());
        assert_eq!(game_string_bytes("Löwe", 12, true, 3), b"L");
        assert_eq!(game_string_bytes("Löwe", 12, true, 4), "Lö".as_bytes());
    }

    #[test]
    fn the_applet_does_not_see_the_games_utf8_flag() {
        let mut arg = vec![0xabu8; 0x4d8];
        arg[ARG_MAXLEN..ARG_MAXLEN + 4].copy_from_slice(&12i32.to_le_bytes());
        let c = applet_arg_common(&arg);
        assert_eq!(c[ARG_UTF8], 0);
        assert_eq!(c[ARG_UTF8 - 1], 0xab);
        assert_eq!(read_i32(&c, ARG_MAXLEN), 12);
        assert_eq!(c.len(), 0x3c0);
    }

    #[test]
    fn without_the_applet_the_game_gets_its_initial_text_or_a_fixed_name() {
        assert_eq!(fallback_text("Rowan", 1, 12).as_deref(), Some("Rowan"));
        assert_eq!(fallback_text("", 1, 12).as_deref(), Some("Kanso"));
        assert_eq!(fallback_text("", 1, 3).as_deref(), Some("Kan"));
        assert_eq!(fallback_text("", 8, 12), None);
        assert_eq!(text_of_units(&[0x41, 0x42, 0, 0x43]), "AB");
    }
}
