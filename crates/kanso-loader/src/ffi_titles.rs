use core::ffi::c_char;
use core::ptr;

use kanso_abi::{api_cname, family_cname, EngineFamily, GraphicsApi, RuntimeProfile};
use kanso_titles::resolve_profile;

/// # Safety
/// `out` must be null or point to writable `RuntimeProfile`-sized storage.
#[no_mangle]
pub unsafe extern "C" fn kanso_titles_resolve_profile(
    title_id: u64,
    is_switch2: bool,
    out: *mut RuntimeProfile,
) {
    if !out.is_null() {
        ptr::write_unaligned(out, resolve_profile(title_id, is_switch2));
    }
}

#[no_mangle]
pub extern "C" fn kanso_titles_family_name(family: u8) -> *const c_char {
    family_cname(EngineFamily::from_u8(family)).as_ptr()
}

#[no_mangle]
pub extern "C" fn kanso_titles_api_name(api: u8) -> *const c_char {
    api_cname(GraphicsApi::from_u8(api)).as_ptr()
}
