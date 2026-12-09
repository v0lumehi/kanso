//! `nn::pl` shared fonts for Switch 1 games.
//!
//! The Switch 1 SDK asks `pl:u` for a font with the commands 0 to 4 (request a load, poll its state, size,
//! offset in the font shared memory). The Switch 2 `pl:u` rejects all of them with 0x3e80aa, and the game
//! aborts (Super Smash Bros. Ultimate after its third frame, run 2026-12-09-ssbu10). The console's own commands
//! (2000 for the shared memory, 2020 for the fonts of a language) are what libounce's `plGetSharedFontByType`
//! uses; these shims give the game its answers. The font is always loaded on Switch 2, so there is nothing to
//! wait for.

use core::ffi::c_void;

use crate::elf_link::Linker;
use crate::ffi_switch::{plGetSharedFontByType, plInitialize, PlFontData};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};

/// `nn::pl::SharedFontType`: Standard, ChineseSimple, ChineseSimpleExtension, ChineseTraditional, Korean,
/// NintendoExtension. libounce's `PlSharedFontType` has the same numbers.
const FONT_TYPES: usize = 6;

/// `nn::pl::SharedFontLoadState`.
const LOADING: u32 = 0;
const LOADED: u32 = 1;

/// `PlServiceType_User`.
const PL_USER: u32 = 0;

/// Per font type: not asked yet, or the font (address and size, both 0 when the console has none).
struct Fonts {
    service_rc: Option<u32>,
    fonts: [Option<(usize, usize)>; FONT_TYPES],
}

static FONTS: SpinLock<Fonts> =
    SpinLock::new_ranked(Fonts { service_rc: None, fonts: [None; FONT_TYPES] }, "PL_FONTS", 36);

/// The font of `font_type` as (address, size); (0, 0) when the console has none.
///
/// The shim lock serializes the callers, so the service is opened and each font asked for once; the table's
/// own lock is held only to read or write an entry.
fn font(font_type: u32) -> (usize, usize) {
    let i = font_type as usize;
    if i >= FONT_TYPES {
        return (0, 0);
    }
    let cached = { FONTS.lock().fonts[i] };
    if let Some(f) = cached {
        return f;
    }
    let guard = unsafe { kanso_shims_tls_enter() };
    let (cached, service) = {
        let g = FONTS.lock();
        (g.fonts[i], g.service_rc)
    };
    if let Some(f) = cached {
        unsafe { kanso_shims_tls_exit(guard) };
        return f;
    }
    let rc = service.unwrap_or_else(|| unsafe { plInitialize(PL_USER) });
    let mut data = PlFontData { font_type: 0, offset: 0, size: 0, address: core::ptr::null_mut() };
    let got = if rc == 0 { unsafe { plGetSharedFontByType(&mut data, font_type) } } else { rc };
    let f = if got == 0 && !data.address.is_null() { (data.address as usize, data.size as usize) } else { (0, 0) };
    {
        let mut g = FONTS.lock();
        g.service_rc = Some(rc);
        g.fonts[i] = Some(f);
    }
    // The first and last bytes tell a plain TrueType font (00 01 00 00, "OTTO", "ttcf") from an encrypted
    // or wrapped one.
    let (head, tail) = if f.1 >= 16 {
        unsafe {
            let p = f.0 as *const [u8; 16];
            (core::ptr::read_unaligned(p), core::ptr::read_unaligned((f.0 + f.1 - 16) as *const [u8; 16]))
        }
    } else {
        ([0; 16], [0; 16])
    };
    log_rust(format_args!(
        "[pl] shared font {font_type}: rc=0x{got:x} address=0x{:x} size=0x{:x} head={head:02x?} tail={tail:02x?}",
        f.0, f.1
    ));
    unsafe { kanso_shims_tls_exit(guard) };
    f
}

/// The load state the game sees for a font of `size` bytes.
fn load_state(size: usize) -> u32 {
    if size != 0 {
        LOADED
    } else {
        LOADING
    }
}

/// `nn::pl::RequestSharedFontLoad(SharedFontType)`.
unsafe extern "C" fn shim_pl_RequestSharedFontLoad(font_type: u32) {
    let _ = font(font_type);
}

/// `nn::pl::GetSharedFontLoadState(SharedFontType)`.
unsafe extern "C" fn shim_pl_GetSharedFontLoadState(font_type: u32) -> u32 {
    load_state(font(font_type).1)
}

/// `nn::pl::GetSharedFontAddress(SharedFontType)`.
unsafe extern "C" fn shim_pl_GetSharedFontAddress(font_type: u32) -> *const c_void {
    font(font_type).0 as *const c_void
}

/// `nn::pl::GetSharedFontSize(SharedFontType)`.
unsafe extern "C" fn shim_pl_GetSharedFontSize(font_type: u32) -> usize {
    font(font_type).1
}

/// For Switch 1 games only (a Switch 2 game's SDK uses the console's own commands).
pub fn register_pl(linker: &mut Linker) {
    linker.register_shim(
        "_ZN2nn2pl21RequestSharedFontLoadENS0_14SharedFontTypeE",
        shim_pl_RequestSharedFontLoad as *const () as usize,
    );
    linker.register_shim(
        "_ZN2nn2pl22GetSharedFontLoadStateENS0_14SharedFontTypeE",
        shim_pl_GetSharedFontLoadState as *const () as usize,
    );
    linker.register_shim(
        "_ZN2nn2pl20GetSharedFontAddressENS0_14SharedFontTypeE",
        shim_pl_GetSharedFontAddress as *const () as usize,
    );
    linker.register_shim(
        "_ZN2nn2pl17GetSharedFontSizeENS0_14SharedFontTypeE",
        shim_pl_GetSharedFontSize as *const () as usize,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_the_console_has_is_loaded_and_one_it_lacks_stays_loading() {
        assert_eq!(load_state(0x1000), LOADED);
        assert_eq!(load_state(0), LOADING);
        assert_eq!(font(FONT_TYPES as u32), (0, 0));
    }

    #[test]
    fn smash_ultimate_shared_font_calls_are_shimmed_in_switch1_mode() {
        let mut l = Linker::new();
        crate::shims::register_all(&mut l, false);
        for s in [
            "_ZN2nn2pl21RequestSharedFontLoadENS0_14SharedFontTypeE",
            "_ZN2nn2pl22GetSharedFontLoadStateENS0_14SharedFontTypeE",
            "_ZN2nn2pl20GetSharedFontAddressENS0_14SharedFontTypeE",
            "_ZN2nn2pl17GetSharedFontSizeENS0_14SharedFontTypeE",
        ] {
            assert!(l.resolve_symbol(s).1, "{s}");
        }
    }
}
