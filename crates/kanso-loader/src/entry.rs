#![allow(dead_code, non_upper_case_globals)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_void};
use core::fmt::Write as _;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::config::{parse_game_cfg, parse_npdm_info};
use crate::elf_link::{HosModSpan, Linker};
use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, envGetArgv, envGetHeapOverrideAddr, envGetHeapOverrideSize,
    envGetMainThreadHandle, envHasArgv, envHasHeapOverride, envHasNextLoad, envSetNextLoad, fake_heap_end,
    fake_heap_start, fsync, heapGetFreeSize, hidExit, ldrRoExit, ldrRoInitialize, makeresult, mkdir, nwindowGetDefault,
    nwindowReleaseVi2Layer, open, r_description, r_failed, r_module, r_succeeded, svcExitProcess, svcGetInfo,
    svcSetHeapSize, svcSetThreadCoreMask, timeExit, write, KansoGameRuntimeConfig, CUR_PROCESS_HANDLE,
    CUR_THREAD_HANDLE, INFO_TYPE_CORE_MASK, INFO_TYPE_HEAP_REGION_ADDRESS, INFO_TYPE_HEAP_REGION_SIZE,
    INFO_TYPE_SYSTEM_RESOURCE_SIZE_TOTAL, INFO_TYPE_TOTAL_MEMORY_SIZE, INFO_TYPE_USED_MEMORY_SIZE,
    LIBNX_ERROR_HEAP_ALLOC_FAILED, MODULE_LIBNX, O_APPEND, O_CREAT, O_TRUNC, O_WRONLY,
};
use crate::nso_loader::{
    dir_exists, file_exists_non_dir, flush_caches, format_addr_c, format_addr_to_buf, is_mod_disabled, list_subdirs,
    load_single_nso, mod_count, peek_nso_header, read_file_bytes, show_fatal_error, to_sd_path, unload_all_mods,
    NsoModPatchConfig, PatchSource,
};
use crate::prof::{SpinLock, StackBuf};
use crate::shims::core::{
    force_log_rust, kanso_shims_force_restore_tls, kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust,
    set_addr_formatter,
};
use crate::shims::fs::cstr_bytes;
use crate::shims::{
    cached_uid, kanso_shims_init, kanso_shims_init_game_heap, kanso_shims_shutdown, register_all, set_active_linker,
    set_mod_romfs_overrides,
};
use crate::svc::{kanso_svc_init, kanso_svc_set_heap_bounds, kanso_svc_set_verbose};
use crate::{ovk_nvn, splash};

#[repr(C, align(16))]
pub struct AlignedExceptionStack(pub [u8; 0x10000]);

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub static mut __nx_exception_stack: AlignedExceptionStack = AlignedExceptionStack([0u8; 0x10000]);

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub static mut __nx_exception_stack_size: u64 = 0x10000;

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub static mut __nx_exception_ignoredebug: u32 = 1;

struct HeapGlobals {
    live_base: u64,
    live_host: u64,
    malloc_host: u64,
    nso_arena_cur: u64,
    live_total: u64,
    game_heap_max: u64,
    total_mem_bytes: u64,
    live_from_override: bool,
    nso_exact_split: bool,
}

impl HeapGlobals {
    const fn new() -> Self {
        Self {
            live_base: 0,
            live_host: 0,
            malloc_host: 0,
            nso_arena_cur: 0,
            live_total: 0,
            game_heap_max: 0,
            total_mem_bytes: 0,
            live_from_override: false,
            nso_exact_split: false,
        }
    }
}

static HEAP: SpinLock<HeapGlobals> = SpinLock::new_ranked(HeapGlobals::new(), "HEAP", 35);
static INIT_FNS: SpinLock<Vec<usize>> = SpinLock::new_ranked(Vec::new(), "INIT_FNS", 35);
static FINI_FNS: SpinLock<Vec<usize>> = SpinLock::new_ranked(Vec::new(), "FINI_FNS", 35);
static USER_APP_INIT_RAN: AtomicBool = AtomicBool::new(false);

unsafe fn argv_str<'a>() -> &'a str {
    if !envHasArgv() {
        return "";
    }
    let av = envGetArgv() as *const c_char;
    if av.is_null() {
        return "";
    }
    core::str::from_utf8(cstr_bytes(av, 2048)).unwrap_or("")
}

unsafe fn argv_is_switch2_game() -> bool {
    let av = argv_str();
    av.contains("/switch2/") || av.contains("s2=1")
}

unsafe fn argv_parse_nso_mb() -> u64 {
    let av = argv_str();
    let Some(idx) = av.find("nso_mb=") else {
        return 0;
    };
    let rest = &av.as_bytes()[idx + 7..];
    let mut v = 0u64;
    for &b in rest {
        if b.is_ascii_digit() {
            v = v.saturating_mul(10).saturating_add((b - b'0') as u64);
        } else {
            break;
        }
    }
    v
}

/// On Switch 2: the game heap and the size the game is told, both cut to what the kernel's heap region holds
/// above the host's live heap ([`crate::heap_plan::s2_game_heap_ceiling`]). Unchanged on Switch 1 or when the
/// kernel does not answer.
unsafe fn s2_heap_region_clamp(
    is_switch2: bool,
    live_base: u64,
    live_host: u64,
    game_heap_max: u64,
    told_max: u64,
) -> (u64, u64) {
    if !is_switch2 {
        return (game_heap_max, told_max);
    }
    let (mut region, mut region_size) = (0u64, 0u64);
    if r_failed(svcGetInfo(&mut region, INFO_TYPE_HEAP_REGION_ADDRESS, CUR_PROCESS_HANDLE, 0))
        || r_failed(svcGetInfo(&mut region_size, INFO_TYPE_HEAP_REGION_SIZE, CUR_PROCESS_HANDLE, 0))
        || region_size == 0
    {
        return (game_heap_max, told_max);
    }
    let ceiling = crate::heap_plan::s2_game_heap_ceiling(region, region_size, live_base, live_host);
    let (g, t) = (game_heap_max.min(ceiling), told_max.min(ceiling));
    log_rust(format_args!(
        "heap region: 0x{region:x}+{} MiB, live heap at +{} MiB, host {} MiB -> game heap at most {} MiB (was {} MiB), told {} MiB (was {} MiB)",
        region_size >> 20,
        live_base.saturating_sub(region) >> 20,
        live_host >> 20,
        g >> 20,
        game_heap_max >> 20,
        t >> 20,
        told_max >> 20
    ));
    (g, t)
}

/// # Safety
/// Must be called once during libnx startup before heap allocations begin.
pub unsafe fn initheap_impl() {
    let s2 = argv_is_switch2_game();
    let nso_mb = if s2 { 0 } else { argv_parse_nso_mb() };
    let mut addr: *mut c_void = null_mut();
    let mut total_size: u64;
    let malloc_sz: u64;
    let mut live_sz: u64;
    let from_override: bool;

    if envHasHeapOverride() {
        addr = envGetHeapOverrideAddr();
        total_size = envGetHeapOverrideSize();
        live_sz = total_size;
        from_override = true;
    } else {
        let mut mem_total = 0u64;
        let mut mem_used = 0u64;
        let _ = svcGetInfo(&mut mem_total, INFO_TYPE_TOTAL_MEMORY_SIZE, CUR_PROCESS_HANDLE, 0);
        let _ = svcGetInfo(&mut mem_used, INFO_TYPE_USED_MEMORY_SIZE, CUR_PROCESS_HANDLE, 0);
        let avail = if mem_total > mem_used + (4u64 << 20) {
            (mem_total - mem_used - (4u64 << 20)) & !0x1F_FFFFu64
        } else {
            512u64 << 20
        };
        if !s2 && nso_mb > 0 {
            total_size = crate::heap_plan::s1_total_size(avail, nso_mb << 20);
            while total_size >= (256u64 << 20) && r_failed(svcSetHeapSize(&mut addr, total_size)) {
                addr = null_mut();
                total_size = total_size.saturating_sub(16u64 << 20);
            }
            live_sz = total_size;
        } else {
            let cap = if s2 {
                crate::heap_plan::s2_host_malloc_cap(avail)
            } else if avail >= (1024u64 << 20) {
                256u64 << 20
            } else {
                128u64 << 20
            };
            live_sz = avail.min(cap);
            if r_failed(svcSetHeapSize(&mut addr, live_sz)) {
                addr = null_mut();
            }
            total_size = avail;
        }
        if addr.is_null() {
            diag_abort_with_result_impl(makeresult(MODULE_LIBNX, LIBNX_ERROR_HEAP_ALLOC_FAILED), 0);
        }
        from_override = false;
    }

    let live_base = addr as usize as u64;
    let exact_split: bool;
    let game_heap_max: u64;
    if !s2 && nso_mb > 0 {
        let nso_res = nso_mb << 20;
        let min_m = if total_size >= (256u64 << 20) { 128u64 << 20 } else { total_size / 2 };
        let mut msz =
            if total_size > nso_res + min_m { (total_size - nso_res) & !0x1F_FFFFu64 } else { min_m & !0x1F_FFFFu64 };
        if msz > crate::heap_plan::S1_HOST_HEAP_MAX {
            msz = crate::heap_plan::S1_HOST_HEAP_MAX;
        }
        let mut hr = 0u64;
        let mut hrs = 0u64;
        if from_override
            && total_size > (2048u64 << 20)
            && r_succeeded(svcGetInfo(&mut hr, INFO_TYPE_HEAP_REGION_ADDRESS, CUR_PROCESS_HANDLE, 0))
            && r_succeeded(svcGetInfo(&mut hrs, INFO_TYPE_HEAP_REGION_SIZE, CUR_PROCESS_HANDLE, 0))
            && live_base >= hr
            && live_base + total_size <= hr + hrs
        {
            let pfx = live_base - hr;
            let kernel_now = pfx + total_size;
            // What the process has free now decides how large the heap may stay (heap_plan::s1_fit).
            let mut mem_total = 0u64;
            let mut mem_used = 0u64;
            let _ = svcGetInfo(&mut mem_total, INFO_TYPE_TOTAL_MEMORY_SIZE, CUR_PROCESS_HANDLE, 0);
            let _ = svcGetInfo(&mut mem_used, INFO_TYPE_USED_MEMORY_SIZE, CUR_PROCESS_HANDLE, 0);
            let fit = crate::heap_plan::s1_fit(msz, pfx, kernel_now, nso_res, mem_total.saturating_sub(mem_used));
            crate::heap_plan::note_s1_fit(&fit, msz, mem_total);
            if fit.short == 0 {
                let cut = fit.malloc < msz;
                msz = fit.malloc;
                crate::heap_plan::set_game_view(fit.view);
                let nk = fit.kernel_heap;
                let mut shrunk: *mut c_void = null_mut();
                if (cut || nk + (256u64 << 20) < kernel_now)
                    && nk < kernel_now
                    && r_succeeded(svcSetHeapSize(&mut shrunk, nk))
                    && (shrunk as usize as u64) == hr
                {
                    live_sz = nk - pfx;
                }
            }
        }
        malloc_sz = msz;
        game_heap_max = 0;
        exact_split = true;
    } else {
        let cap = if s2 {
            crate::heap_plan::s2_host_malloc_cap(total_size)
        } else if total_size >= (1024u64 << 20) {
            256u64 << 20
        } else {
            128u64 << 20
        };
        malloc_sz = if from_override {
            if total_size > cap + (128u64 << 20) {
                cap
            } else {
                total_size
            }
        } else {
            live_sz
        };
        live_sz = malloc_sz;
        game_heap_max = if total_size > malloc_sz { (total_size - malloc_sz) & !0x1F_FFFFu64 } else { 0 };
        exact_split = false;
    }

    fake_heap_start = addr as *mut c_char;
    fake_heap_end = (addr as *mut c_char).add(malloc_sz as usize);

    let mut h = HEAP.lock();
    h.live_base = live_base;
    h.live_host = live_sz;
    h.malloc_host = malloc_sz;
    h.nso_arena_cur = live_base + malloc_sz;
    h.live_total = total_size;
    h.game_heap_max = game_heap_max;
    h.live_from_override = from_override;
    h.nso_exact_split = exact_split;
}

unsafe fn ensure_host_heap_size(min_host_bytes: u64) -> bool {
    let mut h = HEAP.lock();
    let min_game = if h.live_total >= (1024u64 << 20) {
        256u64 << 20
    } else if h.live_total >= (256u64 << 20) {
        128u64 << 20
    } else {
        0
    };
    let max_host =
        if h.live_total > min_game { (h.live_total - min_game) & !0x1F_FFFFu64 } else { h.live_total & !0x1F_FFFFu64 };
    let target = (min_host_bytes + 0x1F_FFFFu64) & !0x1F_FFFFu64;
    if target > max_host {
        return false;
    }
    if target <= h.live_host {
        return true;
    }
    if !h.live_from_override {
        let mut at = null_mut();
        if r_failed(svcSetHeapSize(&mut at, target)) {
            return false;
        }
    }
    h.live_host = target;
    h.game_heap_max = if h.live_total > target { (h.live_total - target) & !0x1F_FFFFu64 } else { 0 };
    true
}

/// # Safety
/// Must only be called after `initheap_impl` has initialized the NSO arena; returned pointer is page-aligned.
pub unsafe fn alloc_nso_mem(size: usize) -> *mut u8 {
    if size == 0 {
        return null_mut();
    }
    let alloc_sz = ((size as u64) + 0xFFF) & !0xFFF;
    let (live_base, live_host, cur) = {
        let h = HEAP.lock();
        if h.live_base == 0 {
            return null_mut();
        }
        let c = (h.nso_arena_cur + 0xFFF) & !0xFFF;
        (h.live_base, h.live_host, c)
    };
    let Some(end) = cur.checked_add(alloc_sz) else {
        return null_mut();
    };
    if end > live_base + live_host {
        let need_host = ((end - live_base) + 0x1F_FFFF) & !0x1F_FFFF;
        if !ensure_host_heap_size(need_host) {
            return null_mut();
        }
        let h = HEAP.lock();
        if need_host > h.live_host {
            return null_mut();
        }
    }
    HEAP.lock().nso_arena_cur = end;
    cur as usize as *mut u8
}

pub fn free_nso_mem(_ptr: *mut u8, _size: usize) {}

pub fn reset_nso_arena() {
    let mut h = HEAP.lock();
    h.nso_arena_cur = h.live_base + h.malloc_host;
}

/// # Safety
/// libnx C startup hook; invoked before `main` when configuring the process heap.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __libnx_initheap() {
    initheap_impl();
}

/// # Safety
/// libnx exception handler ABI; `ctx` may be null or point to a valid `ThreadExceptionDump`.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __libnx_exception_handler(ctx: *mut crate::ffi_switch::ThreadExceptionDump) {
    kanso_shims_force_restore_tls();
    crate::autotest::on_crash();
    if ctx.is_null() {
        force_log_rust(format_args!("EXCEPTION: null ctx"));
        svcExitProcess();
    }
    let c = &*ctx;
    let mut pc_buf = [0u8; 64];
    let mut lr_buf = [0u8; 64];
    let pn = format_addr_to_buf(c.pc as usize, &mut pc_buf);
    let ln = format_addr_to_buf(c.lr as usize, &mut lr_buf);
    let pc_s = core::str::from_utf8(&pc_buf[..pn]).unwrap_or("");
    let lr_s = core::str::from_utf8(&lr_buf[..ln]).unwrap_or("");
    force_log_rust(format_args!(
        "EXCEPTION: desc=0x{:x} esr=0x{:x} far=0x{:x} pc={} lr={} sp=0x{:x}",
        c.error_desc, c.esr, c.far, pc_s, lr_s, c.sp
    ));
    force_log_rust(format_args!(
        "  x0=0x{:x} x1=0x{:x} x2=0x{:x} x3=0x{:x} x4=0x{:x} x5=0x{:x} x6=0x{:x} x7=0x{:x}",
        c.cpu_gprs[0],
        c.cpu_gprs[1],
        c.cpu_gprs[2],
        c.cpu_gprs[3],
        c.cpu_gprs[4],
        c.cpu_gprs[5],
        c.cpu_gprs[6],
        c.cpu_gprs[7]
    ));
    let mut bt = StackBuf::<512>::new();
    crate::shims::diag::walk_fp_backtrace(c.fp, c.lr, 8, &mut bt);
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    let ctx_s = crate::shims::diag::read_abort_ctx_str();
    force_log_rust(format_args!("  bt=[{}] ctx=[{}]", bt_s, ctx_s));
    svcExitProcess();
}

/// # Safety
/// Logs the fatal result and terminates the process; must only be invoked on unrecoverable abort.
pub unsafe fn diag_abort_with_result_impl(res: u32, lr: usize) -> ! {
    diag_abort_with_result_bt(res, lr, 0)
}

/// [`diag_abort_with_result_impl`] with the caller's frame pointer: the line then has the thread's TLS and a
/// backtrace.
/// A `LibnxError_BadReent` (0x1959) names only newlib's `__getreent` as `lr`. The backtrace shows the game thread
/// that called the host's newlib without libnx thread data (Minecraft for Nintendo Switch after its first
/// swapchain image, run 2026-12-10-minecraft10).
unsafe fn diag_abort_with_result_bt(res: u32, lr: usize, fp: u64) -> ! {
    kanso_shims_force_restore_tls();
    let mut lbuf = [0u8; 64];
    let n = format_addr_to_buf(lr, &mut lbuf);
    let lr_s = core::str::from_utf8(&lbuf[..n]).unwrap_or("");
    // The thread's TLS block names it (the heartbeat and the boot watchdog log TLS addresses too).
    #[allow(unused_mut)]
    let mut tls: u64 = 0;
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    core::arch::asm!("mrs {}, tpidrro_el0", out(reg) tls, options(nostack, nomem, preserves_flags));
    let mut bt = StackBuf::<512>::new();
    if fp != 0 {
        crate::shims::diag::walk_fp_backtrace(fp, 0, 12, &mut bt);
    }
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    force_log_rust(format_args!(
        "SOFT-EXIT diagAbortWithResult(0x{:x} mod={} desc={}) lr={} tls=0x{:x} bt=[{}]",
        res,
        r_module(res),
        r_description(res),
        lr_s,
        tls,
        bt_s
    ));
    svcExitProcess();
}

/// # Safety
/// `nn::diag::Abort` shim ABI; records caller link register and terminates the process.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn diagAbortWithResult(res: u32) -> ! {
    let (mut lr, mut fp): (u64, u64) = (0, 0);
    #[cfg(target_arch = "aarch64")]
    core::arch::asm!("mov {}, x30", "mov {}, x29", out(reg) lr, out(reg) fp, options(nostack, nomem, preserves_flags));
    diag_abort_with_result_bt(res, lr as usize, fp)
}

unsafe extern "C" fn on_exception_handler_ready() {
    log_rust(format_args!("nn::init::Start -> notify_exception_handler_ready"));
}

unsafe extern "C" fn call_initializator() {
    let fns: Vec<usize> = {
        let guard = kanso_shims_tls_enter();
        let v = INIT_FNS.lock().clone();
        kanso_shims_tls_exit(guard);
        v
    };
    let first = fns.first().copied().unwrap_or(0);
    log_rust(format_args!("nn::init::Start -> call_initializator ({} fns, first=0x{:x})", fns.len(), first));
    let total = fns.len().max(1);
    for (i, &addr) in fns.iter().enumerate() {
        if addr == 0 {
            continue;
        }
        if fns.len() <= 32 {
            let mut fbuf = [0u8; 64];
            let n = format_addr_to_buf(addr, &mut fbuf);
            let fs = core::str::from_utf8(&fbuf[..n]).unwrap_or("");
            log_rust(format_args!("[init] {}/{} {}", i + 1, fns.len(), fs));
        }
        let mut msg = StackBuf::<48>::new();
        let _ = write!(msg, "Init {}/{}...", i + 1, fns.len());
        let ms = core::str::from_utf8(msg.as_bytes()).unwrap_or("Init...");
        let pct = 86 + (((i + 1) * 8) / total) as i32;
        let guard = kanso_shims_tls_enter();
        splash::update(ms, pct);
        kanso_shims_tls_exit(guard);
        let f: unsafe extern "C" fn() = core::mem::transmute(addr);
        f();
    }
    log_rust(format_args!("nn::init::Start -> call_initializator done"));
    crate::bootwd::dense::go();
    kanso_svc_set_verbose(true);
}

unsafe extern "C" fn call_finalizator() {
    let fns: Vec<usize> = {
        let guard = kanso_shims_tls_enter();
        let v = FINI_FNS.lock().clone();
        kanso_shims_tls_exit(guard);
        v
    };
    log_rust(format_args!("nn::init::Start -> call_finalizator ({} fns)", fns.len()));
    for &addr in fns.iter() {
        if addr != 0 {
            let f: unsafe extern "C" fn() = core::mem::transmute(addr);
            f();
        }
    }
}

/// Writes `msg` to the loader log without the shim layer: `sdmc:/kanso/loader.log` before `run_logs::select` (no
/// title id yet, so an early crash stays visible there), the log in the title's run folder after it.
unsafe fn write_early_breadcrumb(msg: &str, truncate: bool) {
    let _ = mkdir(c"sdmc:/kanso".as_ptr().cast::<c_char>(), 0o777);
    let flags = O_WRONLY | O_CREAT | if truncate { O_TRUNC } else { O_APPEND };
    let path = crate::shims::run_logs::path(crate::shims::run_logs::LOADER_LOG);
    let fd = open(path.as_ptr(), flags, 0o666u32);
    if fd >= 0 {
        let _ = write(fd, msg.as_ptr() as *const c_void, msg.len());
        let _ = fsync(fd);
        let _ = close(fd);
    }
}

/// # Safety
/// libnx C startup hook invoked once during application initialization.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn userAppInit() {
    USER_APP_INIT_RAN.store(true, Ordering::Release);
    write_early_breadcrumb("STAGE_INIT: userAppInit ok\n", true);
}

fn set_fixed_str(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let b = s.as_bytes();
    let n = b.len().min(dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&b[..n]);
}

/// Logs the title profile: nxkit's engine id of the game, and for every value the layer that states it and the
/// kind of evidence behind it (`default/none` when no layer has an opinion). A bug report then shows whether the
/// loader ran the game on measured or on guessed values.
fn log_title_profile(title_id: u64, e: &kanso_titles::Explained) {
    fn origin<T>(s: &kanso_titles::Sourced<T>) -> (&'static str, &'static str) {
        match s.from {
            Some((layer, evidence)) => (layer.name(), evidence.kind()),
            None => ("default", "none"),
        }
    }
    let (pin, stride) = (origin(&e.pin_default_core0), origin(&e.vk_unaligned_stride_fix));
    let (heap, fps) = (origin(&e.shrink_heap_for_phys_mb), origin(&e.stock_fps));
    log_rust(format_args!(
        "title profile: engine={} pin_core0={} [{}/{}] stride_fix={} [{}/{}] shrink_heap_mb={} [{}/{}] stock_fps={} [{}/{}]",
        kanso_titles::nxkit_engine(title_id).unwrap_or("unknown"),
        e.pin_default_core0.value as u8,
        pin.0,
        pin.1,
        e.vk_unaligned_stride_fix.value as u8,
        stride.0,
        stride.1,
        e.shrink_heap_for_phys_mb.value,
        heap.0,
        heap.1,
        e.stock_fps.value,
        fps.0,
        fps.1,
    ));
}

unsafe fn run_main(argc: c_int, argv: *const *const c_char) -> c_int {
    let a0 = if argc > 0 && !argv.is_null() && !(*argv).is_null() {
        core::str::from_utf8(cstr_bytes(*argv, 256)).unwrap_or("<non-utf8>")
    } else {
        "<null>"
    };
    let a1 = if argc > 1 && !argv.is_null() && !(*argv.add(1)).is_null() {
        core::str::from_utf8(cstr_bytes(*argv.add(1), 256)).unwrap_or("<non-utf8>")
    } else {
        "<null>"
    };
    let mut early = StackBuf::<512>::new();
    let _ = writeln!(early, "STAGE0: main argc={} arg0={} arg1={}", argc, a0, a1);
    let early_s = core::str::from_utf8(early.as_bytes()).unwrap_or("");
    write_early_breadcrumb(early_s, !USER_APP_INIT_RAN.load(Ordering::Acquire));

    let mut cfg = KansoGameRuntimeConfig::default();
    set_fixed_str(&mut cfg.menu_path, "sdmc:/switch/kanso/kanso.nro");
    set_fixed_str(&mut cfg.display_version, "1.0.0");
    cfg.log_enabled = true;

    let mut game_dir_s = String::new();
    let mut menu_path_s = String::from("sdmc:/switch/kanso/kanso.nro");
    let mut autotest_t0 = None;
    for i in 1..(argc.max(0) as usize) {
        if argv.is_null() {
            break;
        }
        let p = *argv.add(i);
        if p.is_null() {
            continue;
        }
        let s = core::str::from_utf8(cstr_bytes(p, 512)).unwrap_or("");
        if let Some(rest) = s.strip_prefix("menu=") {
            menu_path_s = to_sd_path(rest);
            set_fixed_str(&mut cfg.menu_path, &menu_path_s);
        } else if s.starts_with("nso_mb=") || s.starts_with("s2=") {
            continue;
        } else if let Some(t0) = s.strip_prefix(crate::autotest::T0_ARG) {
            autotest_t0 = Some(t0);
        } else if game_dir_s.is_empty() {
            game_dir_s = to_sd_path(s);
            set_fixed_str(&mut cfg.game_dir, &game_dir_s);
        }
    }
    crate::autotest::load(autotest_t0);

    if envHasNextLoad() {
        let mut mp = Vec::from(menu_path_s.as_bytes());
        mp.push(0);
        let ma = format!("\"{}\"\0", menu_path_s);
        let _ = envSetNextLoad(mp.as_ptr() as *const c_char, ma.as_ptr() as *const c_char);
    }

    if game_dir_s.is_empty() {
        kanso_shims_init(&cfg);
        show_fatal_error("Missing game folder argument", "Start the game from the Kanso menu.");
        kanso_shims_shutdown();
        return 1;
    }

    let npdm_path = format!("{}/exefs/main.npdm", game_dir_s);
    let mut game_page_tables = 0u64;
    if let Some(npdm_raw) = read_file_bytes(&npdm_path) {
        if let Some(info) = parse_npdm_info(&npdm_raw) {
            cfg.title_id = info.title_id;
            game_page_tables = u64::from(info.system_resource_size);
        }
    }

    let nacp_path = format!("{}/control.nacp", game_dir_s);
    if let Some(nacp_raw) = read_file_bytes(&nacp_path) {
        crate::shims::account::set_cache_storage_max(&nacp_raw);
        if let Some(parsed) = kanso_core::library::parse_nacp(&nacp_raw) {
            let ver = parsed.version.trim();
            if !ver.is_empty() {
                set_fixed_str(&mut cfg.display_version, ver);
            }
        }
    }

    let tid_hex = format!("{:016x}", cfg.title_id);
    crate::shims::run_logs::select(cfg.title_id, argv_parse_nso_mb() == 0);
    crate::autotest::write_running_result(cfg.title_id);
    let disabled_mods: Vec<String> = if cfg.title_id != 0 {
        let dpath = format!("sdmc:/kanso/{}/mods_disabled.txt", tid_hex);
        read_file_bytes(&dpath)
            .and_then(|raw| String::from_utf8(raw).ok())
            .map(|text| text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mod_roots: Vec<String> = if cfg.title_id != 0 {
        [format!("sdmc:/kanso/{}", tid_hex), format!("sdmc:/nx2-flow/{}", tid_hex)]
            .into_iter()
            .filter(|r| dir_exists(r))
            .collect()
    } else {
        Vec::new()
    };
    let mut enabled_packs: Vec<(String, String)> = Vec::new();
    for root in &mod_roots {
        let mods_dir = format!("{}/mods", root);
        for name in list_subdirs(&mods_dir) {
            if !name.eq_ignore_ascii_case("romfs")
                && !name.eq_ignore_ascii_case("exefs")
                && !name.eq_ignore_ascii_case("exefs_patches")
                && !is_mod_disabled(&disabled_mods, &format!("pack:{name}"))
            {
                enabled_packs.push((root.clone(), name));
            }
        }
    }
    if cfg.title_id != 0 {
        set_fixed_str(&mut cfg.save_dir, &format!("sdmc:/kanso/{}/save", tid_hex));
    } else {
        set_fixed_str(&mut cfg.save_dir, &format!("{}/save", game_dir_s));
    }
    let mut romfs_candidates: Vec<String> = Vec::new();
    if cfg.title_id != 0 && !is_mod_disabled(&disabled_mods, "romfs:all") {
        for root in &mod_roots {
            for sub in ["mods/romfs", "romfs"] {
                let d = format!("{}/{}", root, sub);
                if dir_exists(&d) {
                    romfs_candidates.push(d);
                }
            }
        }
    }
    for (pack_root, pack) in &enabled_packs {
        let pr = format!("{}/mods/{}/romfs", pack_root, pack);
        if dir_exists(&pr) {
            romfs_candidates.push(pr);
        }
    }
    let mut extra_romfs_dirs: Vec<Vec<u8>> = Vec::new();
    let mut romfs_iter = romfs_candidates.into_iter();
    if let Some(first_romfs) = romfs_iter.next() {
        set_fixed_str(&mut cfg.mod_romfs_dir, &first_romfs);
    }
    for extra in romfs_iter {
        extra_romfs_dirs.push(extra.into_bytes());
    }
    let disabled_romfs_files: Vec<String> = disabled_mods
        .iter()
        .filter_map(|id| {
            let suffix = id.strip_prefix("romfs:").or_else(|| id.strip_prefix("ROMFS:"))?;
            if suffix.eq_ignore_ascii_case("all") {
                None
            } else {
                Some(String::from(suffix))
            }
        })
        .collect();
    let extra_romfs_cnt = extra_romfs_dirs.len();
    set_mod_romfs_overrides(extra_romfs_dirs, disabled_romfs_files);

    let gcfg_path = format!("sdmc:/kanso/{}/game.cfg", tid_hex);
    if let Some(gcfg_raw) = read_file_bytes(&gcfg_path) {
        if let Ok(text) = core::str::from_utf8(&gcfg_raw) {
            let parsed = parse_game_cfg(text);
            cfg.requested_memory_mb = parsed.memory_mb;
            cfg.log_enabled = parsed.log_enabled;
        }
    }

    let mut patch_sources: Vec<PatchSource> = Vec::new();
    for root in &mod_roots {
        patch_sources.push(PatchSource {
            dir: format!("{}/exefs_patches", root),
            id_prefix: "ips:",
            top_dir_prefix: Some("ipsdir:"),
            recursive: true,
        });
        patch_sources.push(PatchSource {
            dir: format!("{}/exefs", root),
            id_prefix: "exefs_ips:",
            top_dir_prefix: None,
            recursive: false,
        });
    }
    for (pack_root, pack) in &enabled_packs {
        patch_sources.push(PatchSource {
            dir: format!("{}/mods/{}/exefs_patches", pack_root, pack),
            id_prefix: "",
            top_dir_prefix: None,
            recursive: true,
        });
    }
    let patch_sources_cnt = patch_sources.len();
    let patch_cfg = NsoModPatchConfig { sources: patch_sources, disabled_mods: disabled_mods.clone() };

    let is_switch2 = (cfg.title_id >> 56) == 0x04;
    const MOD_ORDER: [&str; 12] = [
        "main", "subsdk0", "subsdk1", "subsdk2", "subsdk3", "subsdk4", "subsdk5", "subsdk6", "subsdk7", "subsdk8",
        "subsdk9", "sdk",
    ];

    let mut perm_bytes = 0u64;
    let mut total_mods = 0usize;
    let mut hos_cursor = 0u64;
    let mut hos_layout: Vec<HosModSpan> = Vec::new();
    let mut resolved_mods: Vec<(&'static str, String, bool)> = Vec::new();
    for &mname in MOD_ORDER.iter() {
        let mut chosen: Option<(String, bool)> = None;
        let mod_enabled = !is_mod_disabled(&disabled_mods, &format!("exefs_mod:{mname}"));
        if mod_enabled {
            for root in &mod_roots {
                for sub in ["mods/exefs", "exefs"] {
                    let cand = format!("{}/{}/{}", root, sub, mname);
                    if file_exists_non_dir(&cand) {
                        chosen = Some((cand, true));
                        break;
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }
        }
        if chosen.is_none() && mod_enabled {
            for (pack_root, pack) in &enabled_packs {
                let cand = format!("{}/mods/{}/exefs/{}", pack_root, pack, mname);
                if file_exists_non_dir(&cand) {
                    chosen = Some((cand, true));
                    break;
                }
            }
        }
        if chosen.is_none() {
            let cand = format!("{}/exefs/{}", game_dir_s, mname);
            if file_exists_non_dir(&cand) {
                chosen = Some((cand, false));
            }
        }
        if let Some((cand, is_mod)) = chosen {
            total_mods += 1;
            let hos_span = if let Some(pk) = peek_nso_header(&cand) {
                let bss = if pk.bss_sz > 0 { pk.bss_sz } else { 0x1000 };
                perm_bytes += (0x1000 + pk.flat_len) + bss;
                pk.hos_span
            } else {
                0
            };
            hos_layout.push(HosModSpan { name: mname, hos_off: hos_cursor, hos_span });
            hos_cursor += hos_span;
            resolved_mods.push((mname, cand, is_mod));
        }
    }

    let nso_exact_split = HEAP.lock().nso_exact_split;
    if !is_switch2 && !nso_exact_split && envHasNextLoad() && perm_bytes > 0 {
        let need_nso_mb = ((perm_bytes + (16u64 << 20)) >> 20) + 2;
        let self_path =
            to_sd_path(if a0 != "<null>" && !a0.is_empty() { a0 } else { "/switch/kanso/kanso-loader.nro" });
        let next_argv = format!(
            "\"{}\" \"{}\" menu={} nso_mb={}{}\0",
            self_path,
            game_dir_s,
            menu_path_s,
            need_nso_mb,
            crate::autotest::restart_arg()
        );
        let mut self_z = Vec::from(self_path.as_bytes());
        self_z.push(0);
        let _ = envSetNextLoad(self_z.as_ptr() as *const c_char, next_argv.as_ptr() as *const c_char);
        return 0;
    }

    use crate::heap_plan::{donor_fit, s1_too_small, DonorFit};
    let mut donor_page_tables = 0u64;
    let rc = svcGetInfo(&mut donor_page_tables, INFO_TYPE_SYSTEM_RESOURCE_SIZE_TOTAL, CUR_PROCESS_HANDLE, 0);
    let fit = donor_fit(s1_too_small(), (rc == 0).then_some(donor_page_tables), game_page_tables);
    if let DonorFit::InsufficientHeap { total_mib, short_mib } = fit {
        kanso_shims_init(&cfg);
        log_rust(format_args!("{}", crate::heap_plan::s1_fit_line()));
        let detail = format!(
            "The donor title gives this game {total_mib} MiB of memory; it needs about {short_mib} MiB more. \
             Start it with a donor title that has more memory."
        );
        show_fatal_error("Not enough memory for this game", &detail);
        kanso_shims_shutdown();
        return 1;
    }

    write_early_breadcrumb("STAGE1: pre-linker\n", false);
    let boot_freq = arm_get_system_tick_freq().max(1);
    let t_boot0 = arm_get_system_tick();
    let mut linker = Linker::new();
    set_active_linker(Some(&mut linker as *mut Linker));
    kanso_shims_init(&cfg);
    if cfg.title_id != 0 {
        log_rust(format_args!(
            "[mods] roots={} packs={} extra_romfs={} disabled={} patch_sources={}",
            mod_roots.len(),
            enabled_packs.len(),
            extra_romfs_cnt,
            disabled_mods.len(),
            patch_sources_cnt
        ));
    }
    let t_shims_ms = (arm_get_system_tick().wrapping_sub(t_boot0) * 1000) / boot_freq;
    if fit == DonorFit::SmallerReservation {
        log_rust(format_args!(
            "system resource: game reserves {} KiB, donor provides {} KiB; continuing with the donor's budget",
            game_page_tables >> 10,
            donor_page_tables >> 10
        ));
    }
    set_addr_formatter(Some(format_addr_c));
    register_all(&mut linker, is_switch2);
    crate::movie_trace::register(&mut linker);
    crate::input_script::register(&mut linker);
    if is_switch2 && crate::input_script::is_active() {
        crate::shims::hid_applet::register_hid_applet(&mut linker);
    }

    let mut total_mem_bytes = 0u64;
    let _ = svcGetInfo(&mut total_mem_bytes, INFO_TYPE_TOTAL_MEMORY_SIZE, CUR_PROCESS_HANDLE, 0);
    HEAP.lock().total_mem_bytes = total_mem_bytes;

    splash::show(is_switch2, "Loading game modules...");
    if !is_switch2 {
        ovk_nvn::register_shims(&mut linker);
    }

    let (_live_base, live_host, malloc_host, _game_heap_max, live_total, live_from_override) = {
        let h = HEAP.lock();
        (h.live_base, h.live_host, h.malloc_host, h.game_heap_max, h.live_total, h.live_from_override)
    };
    if nso_exact_split {
        let mut mem_used = 0u64;
        let _ = svcGetInfo(&mut mem_used, INFO_TYPE_USED_MEMORY_SIZE, CUR_PROCESS_HANDLE, 0);
        log_rust(format_args!("{}", crate::heap_plan::s1_fit_line()));
        log_rust(format_args!(
            "unified split: malloc+vk={} MiB (free={} MiB) nso_arena={} MiB (need={} MiB) phys_used={}/{} MiB total={} MiB",
            malloc_host >> 20,
            heapGetFreeSize() >> 20,
            (live_host.saturating_sub(malloc_host)) >> 20,
            perm_bytes >> 20,
            mem_used >> 20,
            total_mem_bytes >> 20,
            live_total >> 20
        ));
    } else {
        let _ = ensure_host_heap_size(malloc_host + perm_bytes);
        let (malloc_h, live_h, g_max, live_tot) = {
            let h = HEAP.lock();
            (h.malloc_host, h.live_host, h.game_heap_max, h.live_total)
        };
        log_rust(format_args!(
            "dynamic heap: malloc={} MiB nso_perm={} MiB -> live_host={} MiB game_heap_max={} MiB total={} MiB",
            malloc_h >> 20,
            perm_bytes >> 20,
            live_h >> 20,
            g_max >> 20,
            live_tot >> 20
        ));
    }

    let explained = kanso_titles::explain_profile(cfg.title_id, is_switch2);
    let prof = explained.profile();
    let (live_base, live_host, game_heap_max) = {
        let h = HEAP.lock();
        (h.live_base, h.live_host, h.game_heap_max)
    };
    let raw_told = crate::heap_plan::s2_told_heap_max(
        game_heap_max,
        total_mem_bytes,
        perm_bytes,
        explained.s2_full_process_total.value,
    );
    let (game_heap_max, told_max) = s2_heap_region_clamp(is_switch2, live_base, live_host, game_heap_max, raw_told);
    let uid = cached_uid();
    let dv = core::str::from_utf8(crate::shims::fs::fixed_cstr_bytes(&cfg.display_version)).unwrap_or("1.0.0");
    let mut dv_z = Vec::from(dv.as_bytes());
    dv_z.push(0);
    kanso_svc_init(is_switch2, live_base, live_host, game_heap_max, told_max, dv_z.as_ptr() as *const c_char, &uid);
    crate::svc::kanso_svc_set_s2_full_process_total(explained.s2_full_process_total.value);
    if is_switch2 && perm_bytes > 0 {
        crate::svc::kanso_svc_set_program_bytes(perm_bytes);
    }

    crate::svc::set_thread_core_policy(kanso_svc::ThreadCorePolicy::from_profile(&prof, is_switch2));
    log_rust(format_args!(
        "runtime mode: {} [family={} api={}] (live_host={} MiB game_heap_max={} MiB told_max={} MiB program={} MiB)",
        if is_switch2 { "Switch 2 native (GSV1/VI2/aud:u/SVC)" } else { "Switch 1 compat" },
        kanso_titles::family_name(prof.engine_family),
        kanso_titles::api_name(prof.graphics_api),
        live_host >> 20,
        game_heap_max >> 20,
        told_max >> 20,
        perm_bytes >> 20
    ));
    log_title_profile(cfg.title_id, &explained);
    if is_switch2 {
        if total_mem_bytes > 0 && total_mem_bytes < (7800u64 << 20) {
            log_rust(format_args!(
                "note: process CPU RAM is {} MiB (< 7800 MiB); large 9 GiB Switch 2 titles may not fit",
                total_mem_bytes >> 20
            ));
        }
        let mut rem_total = 0u64;
        let mut rem_used = 0u64;
        let _ = svcGetInfo(&mut rem_total, 31, CUR_PROCESS_HANDLE, 0);
        let _ = svcGetInfo(&mut rem_used, 32, CUR_PROCESS_HANDLE, 0);
        log_rust(format_args!("switch2 remote gpu mem: total={} MiB used={} MiB", rem_total >> 20, rem_used >> 20));
    }

    let rc = ldrRoInitialize();
    if r_failed(rc) {
        let msg = format!("ldrRoInitialize failed: rc=0x{:x} (requires kaiHEN)", rc);
        splash::close();
        show_fatal_error("Cannot initialize ldr:ro", &msg);
        set_active_linker(None);
        kanso_shims_shutdown();
        return 1;
    }

    let t_nso0 = arm_get_system_tick();
    for (idx, (mname, cand, is_mod)) in resolved_mods.iter().enumerate() {
        let msg = format!("Loading {} ({}/{})...", mname, idx + 1, total_mods.max(1));
        let pct = 15 + ((idx * 40) / total_mods.max(1)) as i32;
        splash::update(&msg, pct);
        if let Err(err) =
            load_single_nso(&mut linker, mname, cand, &patch_cfg, *is_mod, hos_layout.get(idx), &hos_layout)
        {
            splash::close();
            show_fatal_error(if *is_mod { "Module load failed (mod override)" } else { "Module load failed" }, &err);
            unload_all_mods();
            ldrRoExit();
            set_active_linker(None);
            kanso_shims_shutdown();
            return 1;
        }
    }

    if mod_count() == 0 {
        splash::close();
        show_fatal_error("No NSO modules loaded", "Game folder is missing exefs/main.");
        ldrRoExit();
        set_active_linker(None);
        kanso_shims_shutdown();
        return 1;
    }
    let t_nso_ms = (arm_get_system_tick().wrapping_sub(t_nso0) * 1000) / boot_freq;

    let (live_base, live_host, game_heap_max) = {
        let h = HEAP.lock();
        (h.live_base, h.live_host, h.game_heap_max)
    };
    let raw_told = crate::heap_plan::s2_told_heap_max(
        game_heap_max,
        total_mem_bytes,
        perm_bytes,
        explained.s2_full_process_total.value,
    );
    let (game_heap_max, told_max) = s2_heap_region_clamp(is_switch2, live_base, live_host, game_heap_max, raw_told);
    kanso_svc_set_heap_bounds(live_host, game_heap_max, told_max);

    splash::update("Linking modules...", 55);
    let t_link0 = arm_get_system_tick();
    let report = linker.apply_relocations_with_progress(&mut |mname, m_idx, m_total, done| {
        let tot = m_total.max(1);
        let pct = (55 + ((m_idx.saturating_sub(1) * 27) / tot)).min(82) as i32;
        let mut msg = StackBuf::<64>::new();
        if done >= 1000 {
            let _ = write!(msg, "Linking {} ({}/{}) - {}k relocs", mname, m_idx, tot, done / 1000);
        } else {
            let _ = write!(msg, "Linking {} ({}/{})...", mname, m_idx, tot);
        }
        splash::update(core::str::from_utf8(msg.as_bytes()).unwrap_or("Linking..."), pct);
    });
    {
        let sus = crate::shim_audit::suspects(&linker);
        if !sus.is_empty() {
            log_rust(format_args!(
                "[shim-audit] {} imports run SDK code in a library Kanso partly shims (missing shims?):",
                sus.len()
            ));
            for s in &sus {
                log_rust(format_args!("[shim-audit]   {s}"));
            }
        }
    }
    let unresolved = report.unresolved_sample.join(", ");
    log_rust(format_args!(
        "linked {} modules: relocs={} shims={} tls={} unresolved={} sample=[{}] malloc_free={} MiB",
        report.modules_linked,
        report.relocs_applied,
        report.shims_bound,
        report.tls_relocs,
        report.unresolved_count,
        unresolved,
        heapGetFreeSize() >> 20
    ));
    if report.cross_mod_relocs > 0 {
        log_rust(format_args!("[nso] cross-mod relocs applied: {}", report.cross_mod_relocs));
    }

    crate::movie_trace::resolve_all(&linker);

    splash::update("Flushing caches...", 84);
    flush_caches();
    let t_link_ms = (arm_get_system_tick().wrapping_sub(t_link0) * 1000) / boot_freq;

    let mut t_ovk_ms = 0u64;
    if !is_switch2 {
        let mut heap_bytes = 0usize;
        kanso_shims_init_game_heap(
            live_base,
            live_host,
            game_heap_max,
            live_from_override,
            cfg.requested_memory_mb,
            Some(&mut heap_bytes),
        );
        write_early_breadcrumb("STAGE_OVK: init start\n", false);
        let t_ovk0 = arm_get_system_tick();
        let mut tid_z = Vec::from(tid_hex.as_bytes());
        tid_z.push(0);
        let ovk_ok = ovk_nvn::kanso_ouncevk_init(tid_z.as_ptr() as *const c_char);
        t_ovk_ms = (arm_get_system_tick().wrapping_sub(t_ovk0) * 1000) / boot_freq;
        let mut obuf = StackBuf::<96>::new();
        let _ = writeln!(obuf, "STAGE_OVK: init done ok={}", ovk_ok as u8);
        write_early_breadcrumb(core::str::from_utf8(obuf.as_bytes()).unwrap_or(""), false);
        log_rust(format_args!("STAGE_OVK: init done ok={}", ovk_ok as u8));
    }

    let nn_main = linker.resolve_symbol("nnMain").0.unwrap_or(0);
    if nn_main == 0 {
        splash::close();
        show_fatal_error("Entry point nnMain not found", "Ensure exefs/main and exefs/sdk are unpacked cleanly.");
        unload_all_mods();
        ldrRoExit();
        set_active_linker(None);
        kanso_shims_shutdown();
        return 1;
    }

    let nn_init_start5 = linker.resolve_symbol("_ZN2nn4init5StartEmmPFvvES2_S2_").0.unwrap_or(0);
    let nn_init_start4 =
        if nn_init_start5 != 0 { 0 } else { linker.resolve_symbol("_ZN2nn4init5StartEmmPFvvES2_").0.unwrap_or(0) };
    let nn_init_args = if nn_init_start5 != 0 {
        5
    } else if nn_init_start4 != 0 {
        4
    } else {
        0
    };
    let nn_startup = linker.resolve_symbol("nninitStartup").0.unwrap_or(0);

    let init_vec = linker.collect_init_arrays();
    let fini_vec = linker.collect_fini_arrays();
    let init_clone = init_vec.clone();
    let fini_clone = fini_vec.clone();
    let old_init = core::mem::replace(&mut *INIT_FNS.lock(), init_clone);
    let old_fini = core::mem::replace(&mut *FINI_FNS.lock(), fini_clone);
    drop((old_init, old_fini));

    let t_total_ms = (arm_get_system_tick().wrapping_sub(t_boot0) * 1000) / boot_freq;
    log_rust(format_args!(
        "[boot-time] shims={}ms nso={}ms link={}ms ovk={}ms total={}ms",
        t_shims_ms, t_nso_ms, t_link_ms, t_ovk_ms, t_total_ms
    ));
    let main_thread = envGetMainThreadHandle();
    log_rust(format_args!(
        "handoff: thread=0x{:x} nn::init::Start({})=0x{:x} nninitStartup=0x{:x} nnMain=0x{:x} init={} fini={}",
        main_thread,
        nn_init_args,
        if nn_init_start5 != 0 { nn_init_start5 } else { nn_init_start4 },
        nn_startup,
        nn_main,
        init_vec.len(),
        fini_vec.len()
    ));
    let debug = crate::nso_loader::file_exists_non_dir("sdmc:/kanso/debug");
    // Test mode must end on its own: no parked crash, and no debug MTP server.
    let autotest = crate::autotest::active();
    crate::exc::KEEP_ALIVE.store(debug && !autotest, core::sync::atomic::Ordering::Release);
    let svc_trace = crate::nso_loader::file_exists_non_dir("sdmc:/kanso/svc_trace");
    if svc_trace {
        let bytes = crate::nso_loader::read_file_bytes("sdmc:/kanso/svc_trace").unwrap_or_default();
        let from = crate::ovk_vk::core::parse_gpu_sync_from_frame(&bytes);
        crate::svc::SVC_TRACE_FROM_FRAME.store(from, core::sync::atomic::Ordering::Release);
        crate::svc::SVC_TRACE.store(true, core::sync::atomic::Ordering::Release);
        log_rust(format_args!("[trace] on (from={from}): every game SVC and IPC message is logged before it runs"));
    } else {
        crate::svc::SVC_TRACE_FROM_FRAME.store(0, core::sync::atomic::Ordering::Release);
        crate::svc::SVC_TRACE.store(false, core::sync::atomic::Ordering::Release);
    }
    crate::svc::stand_in::load();
    let no_audio = crate::nso_loader::file_exists_non_dir("sdmc:/kanso/no_audio");
    crate::svc::ipc::AUDIO_OFF.store(no_audio, core::sync::atomic::Ordering::Release);
    if no_audio {
        log_rust(format_args!("[debug] no_audio: audio services are refused"));
    }
    if crate::nso_loader::file_exists_non_dir("sdmc:/kanso/no_cpu_linear") {
        crate::ovk_vk::cpu_linear::OFF.store(true, core::sync::atomic::Ordering::Release);
        log_rust(format_args!("[debug] no_cpu_linear: CPU-written linear textures are not checked for changes"));
    }
    if crate::nso_loader::file_exists_non_dir("sdmc:/kanso/guard_reads") {
        crate::ovk_nvn::read_guard::ON.store(true, core::sync::atomic::Ordering::Release);
        log_rust(format_args!("[debug] guard_reads: game memory is checked before Kanso reads it"));
    }
    if crate::nso_loader::file_exists_non_dir("sdmc:/kanso/nvn_fin_trace") {
        crate::ovk_nvn::fin_trace::ON.store(true, core::sync::atomic::Ordering::Release);
        log_rust(format_args!("[debug] nvn_fin_trace: the first NVN finalizer calls are logged"));
    }
    let gpu_sync = crate::nso_loader::file_exists_non_dir("sdmc:/kanso/gpu_sync");
    crate::ovk_vk::core::GPU_SYNC.store(gpu_sync, core::sync::atomic::Ordering::Release);
    if gpu_sync {
        let gpu_sync_bytes = crate::nso_loader::read_file_bytes("sdmc:/kanso/gpu_sync").unwrap_or_default();
        let each_draw = gpu_sync_bytes.windows(4).any(|w| w == b"draw");
        let after_keyboard = gpu_sync_bytes.windows(8).any(|w| w == b"keyboard");
        let quiet = gpu_sync_bytes.windows(5).any(|w| w == b"quiet");
        let from_frame = crate::ovk_vk::core::parse_gpu_sync_from_frame(&gpu_sync_bytes);
        crate::ovk_vk::core::GPU_SYNC_QUIET.store(quiet, core::sync::atomic::Ordering::Release);
        crate::ovk_vk::core::GPU_SYNC_EACH_DRAW.store(each_draw, core::sync::atomic::Ordering::Release);
        crate::ovk_vk::core::GPU_SYNC_AFTER_KEYBOARD.store(after_keyboard, core::sync::atomic::Ordering::Release);
        crate::ovk_vk::core::GPU_SYNC_FROM_FRAME.store(from_frame, core::sync::atomic::Ordering::Release);
        log_rust(format_args!(
            "[gpu-sync] on: every GPU submit is awaited and logged{}{}{}",
            match (each_draw, after_keyboard) {
                (true, true) => ", each draw on its own after the console keyboard",
                (true, false) => ", each draw on its own",
                _ => "",
            },
            if from_frame > 0 { alloc::format!(" from frame {from_frame}") } else { alloc::string::String::new() },
            if quiet { " (quiet: only failed or slow waits)" } else { "" }
        ));
    }
    // Trace channels: `sdmc:/kanso/trace_channels` lists the channels to turn on (see `tracechan`).
    crate::tracechan::load_from_file(crate::tracechan::TRACE_FILE);
    if debug {
        crate::bootwd::dump_process_map();
        // USB MTP server for the whole run: logs and files stay reachable from the Mac while
        // the game runs, and after a crash (the faulting thread is parked, see `exc`).
        #[cfg(target_os = "none")]
        if !autotest {
            match kanso_usbmtp::server::start(0x2C, -2) {
                Ok(()) => log_rust(format_args!("[debug] USB MTP server started")),
                Err(e) => log_rust(format_args!("[debug] USB MTP server failed: {e}")),
            }
        }
    }
    match crate::exc::install() {
        Some(slot) => log_rust(format_args!(
            "[exc] crash hook installed slot=0x{slot:x} prev=0x{:x} debug={debug}",
            crate::exc::HOOK_PREV.load(core::sync::atomic::Ordering::Relaxed)
        )),
        None => log_rust(format_args!("[exc] crash hook: entry module not recognised")),
    }
    crate::bootwd::start(main_thread);
    crate::autotest::start();
    crate::input_script::start();
    if debug && crate::nso_loader::read_file_bytes("sdmc:/kanso/debug").is_some_and(|b| b.starts_with(b"selftest")) {
        // Proves the crash path end to end: this read faults, the report lands in crash.log and
        // the main thread is parked with the USB server still up.
        log_rust(format_args!("[exc] selftest: faulting on purpose in 500 ms"));
        crate::ffi_switch::svcSleepThread(500_000_000);
        let p = core::hint::black_box(8usize) as *const u64;
        let _ = core::ptr::read_volatile(p);
    }

    splash::update("Starting engine...", 95);
    log_rust(format_args!("releasing libounce services (hid/time{})...", if is_switch2 { "/win" } else { "" }));
    hidExit();
    timeExit();
    if is_switch2 {
        splash::close();
        let _ = nwindowReleaseVi2Layer(nwindowGetDefault());
    } else {
        let mut cm = 0u64;
        if r_succeeded(svcGetInfo(&mut cm, INFO_TYPE_CORE_MASK, CUR_PROCESS_HANDLE, 0)) && (cm & 1) != 0 {
            let _ = svcSetThreadCoreMask(CUR_THREAD_HANDLE, 0, 1);
        }
    }

    // The game's own SDK reads this block in `nn::init::Start`. Without `nn::init::Start` nobody reads it.
    let host_args = explained.host_args;
    let host_args_addr = crate::host_args::prepare(host_args.value);
    if host_args_addr == 0 && !host_args.value.is_empty() {
        log_rust(format_args!("host args: \"{}\" not passed (a quote, or too long for the block)", host_args.value));
    }
    if host_args_addr != 0 {
        let (layer, kind) = match host_args.from {
            Some((layer, evidence)) => (layer.name(), evidence.kind()),
            None => ("default", "none"),
        };
        log_rust(format_args!(
            "host args: \"{} {}\" [{}/{}] block=0x{:x}{}",
            crate::host_args::PROGRAM_NAME,
            host_args.value,
            layer,
            kind,
            host_args_addr,
            if nn_init_args == 0 { " (not read: this game has no nn::init::Start)" } else { "" }
        ));
    }

    if nn_init_start5 != 0 {
        log_rust(format_args!("calling nn::init::Start (5-arg)..."));
        let f: unsafe extern "C" fn(
            usize,
            usize,
            unsafe extern "C" fn(),
            unsafe extern "C" fn(),
            unsafe extern "C" fn(),
        ) = core::mem::transmute(nn_init_start5);
        crate::shims::core::hand_main_tail_to_game();
        f(main_thread as usize, host_args_addr, on_exception_handler_ready, call_initializator, call_finalizator);
    } else if nn_init_start4 != 0 {
        log_rust(format_args!("calling nn::init::Start (4-arg)..."));
        let f: unsafe extern "C" fn(usize, usize, unsafe extern "C" fn(), unsafe extern "C" fn()) =
            core::mem::transmute(nn_init_start4);
        crate::shims::core::hand_main_tail_to_game();
        f(main_thread as usize, host_args_addr, on_exception_handler_ready, call_initializator);
    } else {
        crate::shims::core::hand_main_tail_to_game();
        if nn_startup != 0 {
            let f: unsafe extern "C" fn() = core::mem::transmute(nn_startup);
            f();
        }
        call_initializator();
        let f: unsafe extern "C" fn() = core::mem::transmute(nn_main);
        f();
        call_finalizator();
    }

    // Host code from here: the main thread's host words back (`hand_main_tail_to_game` cleared them).
    crate::shims::core::kanso_shims_force_restore_tls();
    // Test mode: the game ended by returning; end the test and restart (does not return in test mode).
    crate::autotest::main_returned();
    ovk_nvn::kanso_ouncevk_shutdown();
    unload_all_mods();
    ldrRoExit();
    set_active_linker(None);
    kanso_shims_shutdown();
    0
}

/// # Safety
/// Standard C `main` entry point invoked by libnx CRT0 with valid `(argc, argv)`.
#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    // Force GNU ld archive extraction and --gc-sections retention for all runtime hooks.
    core::hint::black_box(userAppInit as *const ());
    core::hint::black_box(__libnx_initheap as *const ());
    core::hint::black_box(__libnx_exception_handler as *const ());
    core::hint::black_box(diagAbortWithResult as *const ());
    core::hint::black_box(crate::shims::diag::abort as *const ());
    core::hint::black_box(core::ptr::addr_of!(__nx_exception_stack));
    core::hint::black_box(core::ptr::addr_of!(__nx_exception_stack_size));
    core::hint::black_box(core::ptr::addr_of!(__nx_exception_ignoredebug));
    core::hint::black_box(ovk_nvn::kanso_ouncevk_init as *const ());
    core::hint::black_box(ovk_nvn::kanso_ouncevk_get_proc_address as *const ());
    core::hint::black_box(crate::svc::kanso_svc_entry as *const ());
    core::hint::black_box(core::ptr::addr_of!(crate::svc::kanso_svc_stubs));
    core::hint::black_box(crate::svc::kanso_call_on_big_stack as *const ());
    core::hint::black_box(crate::svc::kanso_svc_dispatch as *const ());
    core::hint::black_box(core::ptr::addr_of!(crate::svc::kanso_own_stacks));
    core::hint::black_box(core::ptr::addr_of!(crate::svc::kanso_nvk_stack));

    run_main(argc, argv)
}
