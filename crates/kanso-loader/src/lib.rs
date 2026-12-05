#![cfg_attr(target_os = "none", no_std)]

extern crate alloc;

pub mod config;
pub mod elf_link;
pub mod nso;
pub mod romfs;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void, CStr};

use config::{parse_game_cfg, parse_npdm_info};
use elf_link::{ElfModule, Linker};
use nso::nso_to_nro0;
use romfs::{RomFsIndex, RomFsRead};

#[cfg(all(not(test), target_os = "none"))]
mod switch_rt {
    use core::alloc::{GlobalAlloc, Layout};
    use core::ffi::c_void;
    use core::panic::PanicInfo;

    extern "C" {
        fn malloc(size: usize) -> *mut c_void;
        fn realloc(ptr: *mut c_void, new_size: usize) -> *mut c_void;
        fn free(ptr: *mut c_void);
    }

    struct LibcAlloc;

    unsafe impl GlobalAlloc for LibcAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if layout.align() <= core::mem::align_of::<u128>() {
                malloc(layout.size().max(1)) as *mut u8
            } else {
                let extra = layout.align() + core::mem::size_of::<usize>();
                let raw = malloc(layout.size() + extra) as usize;
                if raw == 0 {
                    return core::ptr::null_mut();
                }
                let aligned = (raw + extra) & !(layout.align() - 1);
                *((aligned - core::mem::size_of::<usize>()) as *mut usize) = raw;
                aligned as *mut u8
            }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            if ptr.is_null() {
                return;
            }
            if layout.align() <= core::mem::align_of::<u128>() {
                free(ptr as *mut c_void);
            } else {
                let raw = *((ptr as usize - core::mem::size_of::<usize>()) as *const usize);
                free(raw as *mut c_void);
            }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            if layout.align() <= core::mem::align_of::<u128>() {
                realloc(ptr as *mut c_void, new_size.max(1)) as *mut u8
            } else {
                let new_ptr = self.alloc(Layout::from_size_align_unchecked(new_size, layout.align()));
                if !new_ptr.is_null() {
                    core::ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size));
                    self.dealloc(ptr, layout);
                }
                new_ptr
            }
        }
    }

    #[global_allocator]
    static ALLOC: LibcAlloc = LibcAlloc;

    #[panic_handler]
    fn panic(_info: &PanicInfo) -> ! {
        loop {}
    }
}

#[repr(C)]
pub struct CNro0Result {
    pub ptr: *mut u8,
    pub len: usize,
    pub bss_size: usize,
    pub build_id: [u8; 32],
    pub ro_start: usize,
    pub data_start: usize,
    pub mod0_offset: usize,
}

#[repr(C)]
pub struct CLinkReport {
    pub modules_linked: usize,
    pub relocs_applied: usize,
    pub shims_bound: usize,
    pub tls_relocs: usize,
    pub unresolved_count: usize,
}

#[repr(C)]
pub struct CRomFsDirItem {
    pub name: [u8; 256],
    pub is_dir: bool,
    pub file_size: u64,
}

pub type CRomFsReadFn =
    unsafe extern "C" fn(ctx: *mut c_void, offset: u64, buf: *mut u8, len: usize) -> isize;

struct CCallbackReader {
    ctx: *mut c_void,
    read_fn: CRomFsReadFn,
}

impl RomFsRead for CCallbackReader {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, ()> {
        let got = unsafe { (self.read_fn)(self.ctx, offset, buf.as_mut_ptr(), buf.len()) };
        if got < 0 {
            Err(())
        } else {
            Ok(got as usize)
        }
    }
}

unsafe fn copy_str_to_c(dst: *mut c_char, cap: usize, s: &str) {
    if dst.is_null() || cap == 0 {
        return;
    }
    let bytes = s.as_bytes();
    let n = bytes.len().min(cap - 1);
    core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst as *mut u8, n);
    *((dst as *mut u8).add(n)) = 0;
}

/// Converts raw `NSO0` bytes + optional `.ips`/`.ips32` patch blobs into an aligned `NRO0` buffer.
#[no_mangle]
pub unsafe extern "C" fn kanso_loader_nso_to_nro0(
    nso_ptr: *const u8,
    nso_len: usize,
    patch_ptrs: *const *const u8,
    patch_lens: *const usize,
    patch_count: usize,
    out: *mut CNro0Result,
    err_buf: *mut c_char,
    err_cap: usize,
) -> bool {
    if nso_ptr.is_null() || out.is_null() {
        copy_str_to_c(err_buf, err_cap, "Null argument to nso_to_nro0");
        return false;
    }
    let nso_slice = core::slice::from_raw_parts(nso_ptr, nso_len);
    let mut patches: Vec<&[u8]> = Vec::with_capacity(patch_count);
    if !patch_ptrs.is_null() && !patch_lens.is_null() {
        for i in 0..patch_count {
            let p = *patch_ptrs.add(i);
            let l = *patch_lens.add(i);
            if !p.is_null() && l > 0 {
                patches.push(core::slice::from_raw_parts(p, l));
            }
        }
    }

    match nso_to_nro0(nso_slice, &patches) {
        Ok(img) => {
            let mut boxed = img.nro_bytes.into_boxed_slice();
            let ptr = boxed.as_mut_ptr();
            let len = boxed.len();
            Box::leak(boxed);
            *out = CNro0Result {
                ptr,
                len,
                bss_size: img.bss_size,
                build_id: img.build_id,
                ro_start: img.ro_start,
                data_start: img.data_start,
                mod0_offset: img.mod0_offset,
            };
            true
        }
        Err(e) => {
            copy_str_to_c(err_buf, err_cap, &e);
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_loader_free_buf(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        let _ = Box::from_raw(core::slice::from_raw_parts_mut(ptr, len));
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_loader_read_nso_build_id(
    hdr_ptr: *const u8,
    hdr_len: usize,
    out_id: *mut u8,
) -> bool {
    if hdr_ptr.is_null() || out_id.is_null() {
        return false;
    }
    let slice = core::slice::from_raw_parts(hdr_ptr, hdr_len);
    let Some(id) = kanso_core::nso_patch::read_nso_build_id(slice) else {
        return false;
    };
    core::ptr::copy_nonoverlapping(id.as_ptr(), out_id, 32);
    true
}

#[no_mangle]
pub unsafe extern "C" fn kanso_loader_ips_matches_build_id(
    filename: *const c_char,
    build_id: *const u8,
) -> bool {
    if filename.is_null() || build_id.is_null() {
        return false;
    }
    let Ok(name) = CStr::from_ptr(filename).to_str() else {
        return false;
    };
    let mut id = [0u8; 32];
    core::ptr::copy_nonoverlapping(build_id, id.as_mut_ptr(), 32);
    kanso_core::nso_patch::ips_name_matches_build_id(name, &id)
}

#[no_mangle]
pub extern "C" fn kanso_linker_new() -> *mut Linker {
    Box::into_raw(Box::new(Linker::new()))
}

#[no_mangle]
pub unsafe extern "C" fn kanso_linker_free(linker: *mut Linker) {
    if !linker.is_null() {
        drop(Box::from_raw(linker));
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_linker_add_module(
    linker: *mut Linker,
    name: *const c_char,
    game_base: usize,
    mem_span: usize,
    err_buf: *mut c_char,
    err_cap: usize,
) -> bool {
    if linker.is_null() || name.is_null() {
        copy_str_to_c(err_buf, err_cap, "Null linker or module name");
        return false;
    }
    let mod_name = CStr::from_ptr(name).to_str().unwrap_or("module");
    match ElfModule::parse(mod_name, game_base, mem_span) {
        Ok(m) => {
            (*linker).add_module(m);
            true
        }
        Err(e) => {
            copy_str_to_c(err_buf, err_cap, &e);
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_linker_register_shim(
    linker: *mut Linker,
    symbol: *const c_char,
    addr: usize,
) {
    if linker.is_null() || symbol.is_null() {
        return;
    }
    if let Ok(sym) = CStr::from_ptr(symbol).to_str() {
        (*linker).register_shim(sym, addr);
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_linker_link_all(
    linker: *mut Linker,
    out_report: *mut CLinkReport,
    unresolved_buf: *mut c_char,
    unresolved_cap: usize,
) {
    if linker.is_null() || out_report.is_null() {
        return;
    }
    let report = (*linker).apply_relocations();
    *out_report = CLinkReport {
        modules_linked: report.modules_linked,
        relocs_applied: report.relocs_applied,
        shims_bound: report.shims_bound,
        tls_relocs: report.tls_relocs,
        unresolved_count: report.unresolved_count,
    };
    if !unresolved_buf.is_null() && unresolved_cap > 0 {
        let joined = report.unresolved_sample.join(", ");
        copy_str_to_c(unresolved_buf, unresolved_cap, &joined);
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_linker_lookup(
    linker: *const Linker,
    symbol: *const c_char,
) -> usize {
    if linker.is_null() || symbol.is_null() {
        return 0;
    }
    let Ok(sym) = CStr::from_ptr(symbol).to_str() else {
        return 0;
    };
    (*linker).resolve_symbol(sym).0.unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn kanso_linker_lookup_module_symbol(
    linker: *const Linker,
    symbol: *const c_char,
) -> usize {
    if linker.is_null() || symbol.is_null() {
        return 0;
    }
    let Ok(sym) = CStr::from_ptr(symbol).to_str() else {
        return 0;
    };
    (*linker).find_module_symbol(sym).unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn kanso_linker_run_init_arrays(linker: *const Linker) -> usize {
    if linker.is_null() {
        return 0;
    }
    let fns = (*linker).collect_init_arrays();
    let count = fns.len();
    for addr in fns {
        let init_fn: extern "C" fn() = core::mem::transmute(addr);
        init_fn();
    }
    count
}

#[no_mangle]
pub unsafe extern "C" fn kanso_romfs_open(
    ctx: *mut c_void,
    read_fn: CRomFsReadFn,
    err_buf: *mut c_char,
    err_cap: usize,
) -> *mut RomFsIndex {
    let reader = CCallbackReader { ctx, read_fn };
    match RomFsIndex::parse(&reader) {
        Ok(idx) => Box::into_raw(Box::new(idx)),
        Err(e) => {
            copy_str_to_c(err_buf, err_cap, &e);
            core::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_romfs_close(idx: *mut RomFsIndex) {
    if !idx.is_null() {
        drop(Box::from_raw(idx));
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_romfs_lookup_file(
    idx: *const RomFsIndex,
    path: *const c_char,
    out_offset: *mut u64,
    out_size: *mut u64,
) -> bool {
    if idx.is_null() || path.is_null() || out_offset.is_null() || out_size.is_null() {
        return false;
    }
    let Ok(p) = CStr::from_ptr(path).to_str() else {
        return false;
    };
    let Some(entry) = (*idx).lookup_file(p) else {
        return false;
    };
    *out_offset = entry.data_offset;
    *out_size = entry.size;
    true
}

#[no_mangle]
pub unsafe extern "C" fn kanso_romfs_is_dir(idx: *const RomFsIndex, path: *const c_char) -> bool {
    if idx.is_null() || path.is_null() {
        return false;
    }
    let Ok(p) = CStr::from_ptr(path).to_str() else {
        return false;
    };
    (*idx).is_dir(p)
}

#[no_mangle]
pub unsafe extern "C" fn kanso_romfs_list_dir(
    idx: *const RomFsIndex,
    path: *const c_char,
    out_items: *mut CRomFsDirItem,
    max_items: usize,
    out_total: *mut usize,
) -> bool {
    if idx.is_null() || path.is_null() || out_total.is_null() {
        return false;
    }
    let Ok(p) = CStr::from_ptr(path).to_str() else {
        return false;
    };
    let Some(children) = (*idx).list_dir(p) else {
        return false;
    };
    *out_total = children.len();
    if !out_items.is_null() {
        let take = children.len().min(max_items);
        for (i, ch) in children.iter().take(take).enumerate() {
            let mut item = CRomFsDirItem {
                name: [0u8; 256],
                is_dir: ch.is_dir,
                file_size: ch.file_size,
            };
            let bytes = ch.name.as_bytes();
            let n = bytes.len().min(255);
            item.name[..n].copy_from_slice(&bytes[..n]);
            *out_items.add(i) = item;
        }
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn kanso_loader_parse_npdm(
    npdm_ptr: *const u8,
    npdm_len: usize,
    out_title_id: *mut u64,
    out_sys_res: *mut u32,
    out_stack: *mut u32,
) -> bool {
    if npdm_ptr.is_null() {
        return false;
    }
    let slice = core::slice::from_raw_parts(npdm_ptr, npdm_len);
    let Some(info) = parse_npdm_info(slice) else {
        return false;
    };
    if !out_title_id.is_null() {
        *out_title_id = info.title_id;
    }
    if !out_sys_res.is_null() {
        *out_sys_res = info.system_resource_size;
    }
    if !out_stack.is_null() {
        *out_stack = info.main_thread_stack_size;
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn kanso_loader_parse_cfg(
    cfg_ptr: *const u8,
    cfg_len: usize,
    out_memory_mb: *mut u32,
    out_log_enabled: *mut bool,
) {
    let text = if cfg_ptr.is_null() || cfg_len == 0 {
        ""
    } else {
        core::str::from_utf8(core::slice::from_raw_parts(cfg_ptr, cfg_len)).unwrap_or("")
    };
    let parsed = parse_game_cfg(text);
    if !out_memory_mb.is_null() {
        *out_memory_mb = parsed.memory_mb;
    }
    if !out_log_enabled.is_null() {
        *out_log_enabled = parsed.log_enabled;
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_loader_parse_nacp_version(
    nacp_ptr: *const u8,
    nacp_len: usize,
    out_ver: *mut c_char,
    out_cap: usize,
) -> bool {
    if nacp_ptr.is_null() || out_ver.is_null() || out_cap == 0 {
        return false;
    }
    let slice = core::slice::from_raw_parts(nacp_ptr, nacp_len);
    let Some(parsed) = kanso_core::library::parse_nacp(slice) else {
        return false;
    };
    let ver = parsed.version.trim();
    if ver.is_empty() {
        return false;
    }
    copy_str_to_c(out_ver, out_cap, ver);
    true
}

#[allow(dead_code)]
fn _keep_alloc_linked(_: String) {}
