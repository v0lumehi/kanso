#![cfg_attr(target_os = "none", no_std)]

extern crate alloc;

pub mod autotest;
pub mod bootwd;
pub mod config;
pub mod elf_link;
pub mod entry;
pub mod exc;
pub mod ffi_nvn;
pub mod ffi_switch;
pub mod ffi_titles;
pub mod heap_plan;
pub mod host_args;
pub mod input_script;
pub mod movie_trace;
pub mod nso;
pub mod nso_loader;
pub mod nvdrv;
pub mod ovk_nvn;
pub mod ovk_types;
pub mod ovk_vk;
pub mod printf;
pub mod prio_boost;
pub mod prof;
pub mod romfs;
pub mod shim_audit;
pub mod shims;
pub mod splash;
pub mod spvpack;
pub mod svc;
pub mod tracechan;
pub mod vk_ffi;
pub mod zbic;

#[cfg(target_os = "none")]
pub use crate::entry::{
    __libnx_exception_handler, __libnx_initheap, __nx_exception_ignoredebug, __nx_exception_stack,
    __nx_exception_stack_size, diagAbortWithResult, main, userAppInit,
};
#[cfg(target_os = "none")]
pub use crate::shims::diag::abort;
#[cfg(target_os = "none")]
pub use crate::svc::{
    kanso_call_on_big_stack, kanso_nvk_stack, kanso_own_stacks, kanso_own_used, kanso_svc_dispatch, kanso_svc_entry,
    kanso_svc_get_watchdog_counts, kanso_svc_init, kanso_svc_register_module, kanso_svc_set_heap_bounds,
    kanso_svc_set_verbose, kanso_svc_stubs,
};

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void, CStr};

use config::{parse_game_cfg, parse_npdm_info};
use elf_link::{patch_nro_svc_thunks, ElfModule, Linker};
use nso::{nso_to_nro0_with_zstd, ZstdDecompressFn};
use romfs::{RomFsIndex, RomFsRead};
use spvpack::{compute_nvn_stage_key, compute_shader_key, parse_switch2_pack_meta, SpvPack};

#[cfg(all(not(test), target_os = "none"))]
pub(crate) mod switch_rt {
    use core::alloc::{GlobalAlloc, Layout};
    use core::ffi::c_void;
    use core::panic::PanicInfo;

    #[repr(C)]
    struct KansoTlsGuard {
        saved_ipc: [u8; 0x100],
        saved_tail: [u64; 4],
    }

    extern "C" {
        fn malloc(size: usize) -> *mut c_void;
        fn realloc(ptr: *mut c_void, new_size: usize) -> *mut c_void;
        fn free(ptr: *mut c_void);
        fn kanso_shims_tls_enter() -> KansoTlsGuard;
        fn kanso_shims_tls_exit(guard: KansoTlsGuard);
    }

    /// Runs `f` (a call of the host's allocator) with host thread variables in place.
    ///
    /// The words at `TLS + 0x1E0` decide: a thread that has usable host words calls `f` directly, any other
    /// thread takes the shim lock, which puts the host words there. The magic alone is not enough for this:
    /// the main thread keeps it while the game's SDK has its own values at `+0x1F0` and `+0x1F8`. The host
    /// allocator finds its per-thread data through `+0x1F8`; with the game's value there it reads and writes
    /// in the game's data. So words with the main thread's thread pointer must also have the host main
    /// thread's last two words (`kanso_svc::thread_tags::tail_is_host_ready`). That is true for the main
    /// thread in host code and for a game thread that owns the shim lock; a thread of the host runtime has
    /// another thread pointer and its own words.
    #[inline]
    unsafe fn with_host_tls<R>(f: impl FnOnce() -> R) -> R {
        let tls: usize;
        core::arch::asm!(
            "mrs {}, tpidrro_el0",
            out(reg) tls,
            options(nostack, readonly, preserves_flags),
        );
        let tail = (tls + 0x1E0) as *const u64;
        let mut current = [0u64; 4];
        for (i, word) in current.iter_mut().enumerate() {
            *word = core::ptr::read_volatile(tail.add(i));
        }
        let host_main = crate::shims::core::host_main_tail();
        if kanso_svc::thread_tags::tail_is_host_ready(&current, &host_main) {
            f()
        } else {
            let guard = kanso_shims_tls_enter();
            let res = f();
            kanso_shims_tls_exit(guard);
            res
        }
    }

    struct LibcAlloc;

    /// Bytes the loader's Rust code holds on the host heap now (for the boot watchdog line).
    pub static RUST_HEAP_BYTES: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(0);

    fn rust_heap_add(n: isize) {
        RUST_HEAP_BYTES.fetch_add(n as i64, core::sync::atomic::Ordering::Relaxed);
    }

    unsafe impl GlobalAlloc for LibcAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            rust_heap_add(layout.size() as isize);
            if layout.align() <= core::mem::align_of::<u128>() {
                with_host_tls(|| malloc(layout.size().max(1))) as *mut u8
            } else {
                let extra = layout.align() + core::mem::size_of::<usize>();
                let raw = with_host_tls(|| malloc(layout.size() + extra)) as usize;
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
            rust_heap_add(-(layout.size() as isize));
            if layout.align() <= core::mem::align_of::<u128>() {
                with_host_tls(|| free(ptr as *mut c_void));
            } else {
                let raw = *((ptr as usize - core::mem::size_of::<usize>()) as *const usize);
                with_host_tls(|| free(raw as *mut c_void));
            }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            if layout.align() <= core::mem::align_of::<u128>() {
                rust_heap_add(new_size as isize - layout.size() as isize);
                with_host_tls(|| realloc(ptr as *mut c_void, new_size.max(1))) as *mut u8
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
    fn panic(info: &PanicInfo) -> ! {
        unsafe {
            crate::shims::core::kanso_shims_force_restore_tls();
            crate::shims::core::force_log_rust(format_args!("SOFT-EXIT RUST PANIC: {}", info));
            crate::ffi_switch::svcExitProcess();
        }
    }
}

#[repr(C)]
pub struct CNro0Result {
    pub ptr: *mut u8,
    pub len: usize,
    pub bss_size: usize,
    pub build_id: [u8; 32],
    pub text_size_raw: usize,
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

pub type CRomFsReadFn = unsafe extern "C" fn(ctx: *mut c_void, offset: u64, buf: *mut u8, len: usize) -> isize;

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
    core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast::<u8>(), n);
    *(dst.cast::<u8>().add(n)) = 0;
}

/// Converts raw `NSO0` bytes + optional `.ips`/`.ips32` patch blobs into an aligned `NRO0` buffer.
/// # Safety
/// All non-null pointers (`nso_ptr`, `patch_ptrs`, `patch_lens`, `out`, `err_buf`) must be valid for their respective lengths.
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
    kanso_loader_nso_to_nro0_zstd(nso_ptr, nso_len, patch_ptrs, patch_lens, patch_count, None, out, err_buf, err_cap)
}

/// Converts raw `NSO0` bytes (including Switch 2 `ZBIC` segments via `zstd_fn`) into an `NRO0` buffer.
/// # Safety
/// All non-null pointers (`nso_ptr`, `patch_ptrs`, `patch_lens`, `out`, `err_buf`) must be valid for their respective lengths.
#[no_mangle]
pub unsafe extern "C" fn kanso_loader_nso_to_nro0_zstd(
    nso_ptr: *const u8,
    nso_len: usize,
    patch_ptrs: *const *const u8,
    patch_lens: *const usize,
    patch_count: usize,
    zstd_fn: Option<ZstdDecompressFn>,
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

    match nso_to_nro0_with_zstd(nso_slice, &patches, zstd_fn) {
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
                text_size_raw: img.text_size_raw,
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

/// # Safety
/// `ptr` and `len` must match a boxed slice previously returned by `kanso-loader`.
#[no_mangle]
pub unsafe extern "C" fn kanso_loader_free_buf(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        let _ = Box::from_raw(core::ptr::slice_from_raw_parts_mut(ptr, len));
    }
}

/// # Safety
/// `hdr_ptr` (`hdr_len` bytes) and `out_id` (`32` bytes) must be valid non-null pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_loader_read_nso_build_id(hdr_ptr: *const u8, hdr_len: usize, out_id: *mut u8) -> bool {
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

/// # Safety
/// `ips_ptr` (`ips_len` bytes) and `build_id` (`32` bytes) must be valid when non-null.
#[no_mangle]
pub unsafe extern "C" fn kanso_loader_ips_matches_build_id(filename: *const c_char, build_id: *const u8) -> bool {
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

/// # Safety
/// `linker` must be null or a unique pointer returned by `kanso_linker_new`.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_free(linker: *mut Linker) {
    if !linker.is_null() {
        drop(Box::from_raw(linker));
    }
}

/// # Safety
/// `linker`, `name`, and `mod_ptr` must be valid per the C linker module registration ABI.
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

/// # Safety
/// `linker` and NUL-terminated `name` must be valid non-null pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_register_shim(linker: *mut Linker, symbol: *const c_char, addr: usize) {
    if linker.is_null() || symbol.is_null() {
        return;
    }
    if let Ok(sym) = CStr::from_ptr(symbol).to_str() {
        (*linker).register_shim(sym, addr);
    }
}

pub type CLinkProgressFn = extern "C" fn(*const c_char, usize, usize, usize);

/// # Safety
/// `linker`, `out`, and optional `unres_cb` must obey the C linker callback ABI.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_link_all_cb(
    linker: *mut Linker,
    progress_cb: Option<CLinkProgressFn>,
    out_report: *mut CLinkReport,
    unresolved_buf: *mut c_char,
    unresolved_cap: usize,
) {
    if linker.is_null() || out_report.is_null() {
        return;
    }
    let report = (*linker).apply_relocations_with_progress(&mut |mod_name, mod_idx, mod_total, done| {
        if let Some(cb) = progress_cb {
            let mut buf = [0 as c_char; 40];
            let bytes = mod_name.as_bytes();
            let n = bytes.len().min(buf.len() - 1);
            for i in 0..n {
                buf[i] = bytes[i] as c_char;
            }
            cb(buf.as_ptr(), mod_idx, mod_total, done);
        }
    });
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

/// # Safety
/// `linker` and `out` must be valid pointers to `Linker` and `CLinkStats`.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_link_all(
    linker: *mut Linker,
    out_report: *mut CLinkReport,
    unresolved_buf: *mut c_char,
    unresolved_cap: usize,
) {
    kanso_linker_link_all_cb(linker, None, out_report, unresolved_buf, unresolved_cap);
}

/// # Safety
/// `linker` and NUL-terminated `name` must be valid pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_lookup(linker: *const Linker, symbol: *const c_char) -> usize {
    if linker.is_null() || symbol.is_null() {
        return 0;
    }
    let Ok(sym) = CStr::from_ptr(symbol).to_str() else {
        return 0;
    };
    (*linker).resolve_symbol(sym).0.unwrap_or(0)
}

/// # Safety
/// `linker` and NUL-terminated `name` must be valid pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_lookup_module_symbol(linker: *const Linker, symbol: *const c_char) -> usize {
    if linker.is_null() || symbol.is_null() {
        return 0;
    }
    let Ok(sym) = CStr::from_ptr(symbol).to_str() else {
        return 0;
    };
    (*linker).find_module_symbol(sym).unwrap_or(0)
}

/// # Safety
/// `linker` and `out_addrs` (`cap` elements) must be valid writable pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_collect_init_arrays(
    linker: *const Linker,
    out_buf: *mut usize,
    max_cap: usize,
) -> usize {
    if linker.is_null() {
        return 0;
    }
    let fns = (*linker).collect_init_arrays();
    if !out_buf.is_null() && max_cap > 0 {
        let take = fns.len().min(max_cap);
        for (i, &addr) in fns.iter().take(take).enumerate() {
            *out_buf.add(i) = addr;
        }
    }
    fns.len()
}

/// # Safety
/// `linker` and `out_addrs` (`cap` elements) must be valid writable pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_collect_fini_arrays(
    linker: *const Linker,
    out_buf: *mut usize,
    max_cap: usize,
) -> usize {
    if linker.is_null() {
        return 0;
    }
    let fns = (*linker).collect_fini_arrays();
    if !out_buf.is_null() && max_cap > 0 {
        let take = fns.len().min(max_cap);
        for (i, &addr) in fns.iter().take(take).enumerate() {
            *out_buf.add(i) = addr;
        }
    }
    fns.len()
}

/// # Safety
/// `nro_buf` (`nro_len` bytes) and `out_report` must be valid writable pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_loader_patch_nro_svc_thunks(
    nro_buf: *mut u8,
    nro_len: usize,
    text_size_raw: usize,
    ro_start: usize,
    svc_entry_addr: usize,
    out_next_header_off: *mut usize,
) -> usize {
    if nro_buf.is_null() || nro_len <= 0x1000 || svc_entry_addr == 0 {
        if !out_next_header_off.is_null() {
            *out_next_header_off = 0x200;
        }
        return 0;
    }
    let slice = core::slice::from_raw_parts_mut(nro_buf, nro_len);
    let rep = patch_nro_svc_thunks(slice, text_size_raw, ro_start, svc_entry_addr);
    if !out_next_header_off.is_null() {
        *out_next_header_off = rep.next_header_off;
    }
    rep.patched_count
}

/// # Safety
/// `linker`, `nro_buf` (`nro_len` bytes), and `out_report` must be valid pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_linker_patch_nro_inline_shims(
    linker: *const Linker,
    mod_name: *const c_char,
    nro_buf: *mut u8,
    nro_len: usize,
    ro_start: usize,
    start_slot_off: usize,
    fallback_abort_addr: usize,
    sample_buf: *mut c_char,
    sample_cap: usize,
) -> usize {
    if linker.is_null() || nro_buf.is_null() || nro_len <= 0x1000 {
        return 0;
    }
    let name = if mod_name.is_null() { "module" } else { CStr::from_ptr(mod_name).to_str().unwrap_or("module") };
    let slice = core::slice::from_raw_parts_mut(nro_buf, nro_len);
    let report = (*linker).patch_nro_inline_shims(name, slice, ro_start, start_slot_off, fallback_abort_addr);
    if !sample_buf.is_null() && sample_cap > 0 {
        let joined = report.sample.join(", ");
        copy_str_to_c(sample_buf, sample_cap, &joined);
    }
    report.patched_count
}

/// # Safety
/// `linker` must be a valid pointer to a linked `Linker` whose init_array function pointers are valid to invoke.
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

/// # Safety
/// `read_cb` and `err_buf` (`err_cap` bytes) must satisfy the C RomFS reader callback ABI.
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

/// # Safety
/// `idx` must be null or a unique pointer returned by `kanso_romfs_open`.
#[no_mangle]
pub unsafe extern "C" fn kanso_romfs_close(idx: *mut RomFsIndex) {
    if !idx.is_null() {
        drop(Box::from_raw(idx));
    }
}

/// # Safety
/// `idx`, NUL-terminated `path`, `out_off`, and `out_size` must be valid pointers.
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

/// # Safety
/// `idx` and NUL-terminated `path` must be valid pointers.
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

/// # Safety
/// `idx`, NUL-terminated `path`, and `out` (`cap` elements) must be valid pointers.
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
            let mut item = CRomFsDirItem { name: [0u8; 256], is_dir: ch.is_dir, file_size: ch.file_size };
            let bytes = ch.name.as_bytes();
            let n = bytes.len().min(255);
            item.name[..n].copy_from_slice(&bytes[..n]);
            *out_items.add(i) = item;
        }
    }
    true
}

/// # Safety
/// `npdm_ptr` (`npdm_len` bytes) and `out` must be valid pointers.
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

/// # Safety
/// `text_ptr` (`text_len` bytes) and `out` must be valid pointers.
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

/// # Safety
/// `nacp_ptr` (`nacp_len` bytes) and `out_buf` (`out_cap` bytes) must be valid pointers.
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

#[repr(C)]
pub struct CSpvPackInfo {
    pub entry_count: u32,
    pub _pad: u32,
    pub total_size: u64,
}

#[repr(C)]
pub struct CSpvLookupResult {
    pub stage: u8,
    pub entry_flags: u8,
    pub binding_count: u16,
    pub push_const_count: u16,
    pub _pad: u16,
    pub spv_word_count: u32,
    pub spv_words: *const u32,
    pub bindings_ptr: *const u8,
    pub push_consts_ptr: *const u8,
    pub builtin_in_mask: u32,
    pub builtin_out_mask: u32,
    pub local_size: [u32; 3],
    pub entry_point: [c_char; 64],
}

#[repr(C)]
pub struct CSwitch2PackConfig {
    pub resolution_scale: f32,
    pub present_interval: i32,
    pub target_fps: u32,
    pub docked_width: u32,
    pub docked_height: u32,
    pub handheld_width: u32,
    pub handheld_height: u32,
    pub flip_y: bool,
    pub remap_ndc_z: bool,
}

/// # Safety
/// `data` (`len` bytes) and `out_err` (`err_cap` bytes) must be valid pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_spvpack_open(
    data: *const u8,
    len: usize,
    out_info: *mut CSpvPackInfo,
    err_buf: *mut c_char,
    err_cap: usize,
) -> *mut SpvPack {
    if data.is_null() || len == 0 {
        copy_str_to_c(err_buf, err_cap, "Null buffer to kanso_spvpack_open");
        return core::ptr::null_mut();
    }
    let slice = core::slice::from_raw_parts(data, len);
    match SpvPack::parse(slice.to_vec()) {
        Ok(pack) => {
            if !out_info.is_null() {
                *out_info = CSpvPackInfo { entry_count: pack.entry_count(), _pad: 0, total_size: pack.total_size() };
            }
            Box::into_raw(Box::new(pack))
        }
        Err(e) => {
            copy_str_to_c(err_buf, err_cap, &e);
            core::ptr::null_mut()
        }
    }
}

/// # Safety
/// `pack` must be null or a unique pointer returned by `kanso_spvpack_open`.
#[no_mangle]
pub unsafe extern "C" fn kanso_spvpack_close(pack: *mut SpvPack) {
    if !pack.is_null() {
        drop(Box::from_raw(pack));
    }
}

/// # Safety
/// `pack`, `hash_8` (`8` bytes), and `out` must be valid pointers; `pack` must outlive returned slice pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_spvpack_lookup(
    pack: *const SpvPack,
    hash: *const u8,
    out: *mut CSpvLookupResult,
) -> bool {
    if pack.is_null() || hash.is_null() || out.is_null() {
        return false;
    }
    let mut key = [0u8; 8];
    core::ptr::copy_nonoverlapping(hash, key.as_mut_ptr(), 8);
    let pack = &*pack;
    let Some(view) = pack.lookup(key) else {
        return false;
    };
    // kanso_spvpack_open always makes a whole pack.
    let Some(spv) = pack.whole_code(view.code) else {
        return false;
    };
    let mut res = CSpvLookupResult {
        stage: view.stage,
        entry_flags: view.entry_flags,
        binding_count: view.binding_count,
        push_const_count: view.push_const_count,
        _pad: 0,
        spv_word_count: view.spv_word_count,
        spv_words: spv.as_ptr() as *const u32,
        bindings_ptr: view.bindings_bytes.as_ptr(),
        push_consts_ptr: view.push_consts_bytes.as_ptr(),
        builtin_in_mask: view.builtin_in_mask,
        builtin_out_mask: view.builtin_out_mask,
        local_size: view.local_size,
        entry_point: [0; 64],
    };
    copy_str_to_c(res.entry_point.as_mut_ptr(), 64, view.entry_point);
    *out = res;
    true
}

/// # Safety
/// `out_hash` must be non-null (`8` bytes); `control`/`code` must be valid for their byte lengths when non-null.
#[no_mangle]
pub unsafe extern "C" fn kanso_spvpack_hash_shader(
    control: *const u8,
    control_len: usize,
    code: *const u8,
    code_len: usize,
    out_hash: *mut u8,
) {
    if out_hash.is_null() {
        return;
    }
    let ctl =
        if control.is_null() || control_len == 0 { &[] } else { core::slice::from_raw_parts(control, control_len) };
    let cd = if code.is_null() || code_len == 0 { &[] } else { core::slice::from_raw_parts(code, code_len) };
    let key = compute_shader_key(ctl, cd);
    core::ptr::copy_nonoverlapping(key.as_ptr(), out_hash, 8);
}

/// # Safety
/// `control_ptr` (at least `0x48` bytes) and `out_hash` (`8` bytes) must be valid non-null pointers.
#[no_mangle]
pub unsafe extern "C" fn kanso_spvpack_hash_nvn_stage(
    control_ptr: *const u8,
    code_ptr: *const u8,
    code_gpu_addr: u64,
    out_hash: *mut u8,
) -> bool {
    if control_ptr.is_null() || out_hash.is_null() {
        return false;
    }
    let mut head = [0u8; 0x48];
    core::ptr::copy_nonoverlapping(control_ptr, head.as_mut_ptr(), 0x48);
    let key = compute_nvn_stage_key(
        &head,
        |sz| Some(core::slice::from_raw_parts(control_ptr, sz).to_vec()),
        code_gpu_addr,
        |clen| {
            if code_ptr.is_null() {
                None
            } else {
                Some(core::slice::from_raw_parts(code_ptr, clen))
            }
        },
    );
    let Some(k) = key else {
        return false;
    };
    core::ptr::copy_nonoverlapping(k.as_ptr(), out_hash, 8);
    true
}

/// # Safety
/// `json` (`len` bytes) and `out` must be valid pointers for reading UTF-8 metadata and writing `CSwitch2PackConfig`.
#[no_mangle]
pub unsafe extern "C" fn kanso_spvpack_parse_meta(json: *const u8, len: usize, out: *mut CSwitch2PackConfig) -> bool {
    if json.is_null() || len == 0 || out.is_null() {
        return false;
    }
    let slice = core::slice::from_raw_parts(json, len);
    let Ok(text) = core::str::from_utf8(slice) else {
        return false;
    };
    let cfg = parse_switch2_pack_meta(text);
    *out = CSwitch2PackConfig {
        resolution_scale: cfg.resolution_scale,
        present_interval: cfg.present_interval,
        target_fps: cfg.target_fps,
        docked_width: cfg.docked_width,
        docked_height: cfg.docked_height,
        handheld_width: cfg.handheld_width,
        handheld_height: cfg.handheld_height,
        flip_y: cfg.flip_y,
        remap_ndc_z: cfg.remap_ndc_z,
    };
    true
}

#[allow(dead_code)]
fn _keep_alloc_linked(_: String) {}
