#![allow(dead_code)]

use core::ffi::{c_char, c_int, c_void, CStr};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use kanso_svc::{
    clamp_core_mask, clamp_create_thread_core, clamp_get_info_core_mask, is_stood_handle, mask_addr_39,
    should_pin_default_core0, svc_id, svc_table, ModuleRegistry, SvcWatchdogCounters, ThreadCorePolicy, VerboseBudget,
    DEFAULT_VERBOSE_BUDGET,
};

use crate::ffi_switch::{
    r_succeeded, svcConnectToNamedPort, svcCreateThread, svcCreateTransferMemory, svcExitProcess, svcGetInfo,
    svcMapMemory, svcMapPhysicalMemory, svcMapSharedMemory, svcQueryMemory, svcSetHeapSize, svcSetMemoryAttribute,
    svcSetMemoryPermission, svcSetThreadCoreMask, svcSleepThread, svcUnmapMemory, svcUnmapPhysicalMemory,
    svcWaitSynchronization, AccountUid, MemoryInfo, CUR_PROCESS_HANDLE, INFO_TYPE_CORE_MASK,
    INFO_TYPE_HEAP_REGION_ADDRESS,
};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_force_log, kanso_shims_log};

pub(crate) mod arb_trace;
pub mod entry_asm;
pub(crate) mod events;
pub(crate) mod gc_context;
pub mod ipc;
pub(crate) mod last_svc;
pub(crate) mod stand_in;
pub mod stood;
pub(crate) mod sw2_vi2;
pub(crate) mod wait_trace;

pub use entry_asm::{
    kanso_call_on_big_stack, kanso_nvk_stack, kanso_own_stacks, kanso_own_used, kanso_svc_entry, kanso_svc_stubs,
};

pub(crate) static SVC_IS_SWITCH2: AtomicBool = AtomicBool::new(false);
/// Whether a new default-core thread of a Switch 1 game is pinned to core 0: the title profile's answer
/// ([`set_thread_core_policy`]). Until the profile is resolved it is the core default of a Switch 1 title.
static PIN_DEFAULT_CORE0: AtomicBool = AtomicBool::new(true);
static LIVE_BASE: AtomicU64 = AtomicU64::new(0);
static LIVE_HOST: AtomicU64 = AtomicU64::new(0);
static GAME_HEAP_MAX: AtomicU64 = AtomicU64::new(0);
static TOLD_HEAP_MAX: AtomicU64 = AtomicU64::new(0);
static GAME_PROGRAM_BYTES: AtomicU64 = AtomicU64::new(128u64 << 20);
static S2_FULL_PROCESS_TOTAL: AtomicBool = AtomicBool::new(false);
pub(crate) static GAME_HEAP_NOW: AtomicU64 = AtomicU64::new(0);
pub(crate) static GAME_PHYS_MAPPED: AtomicU64 = AtomicU64::new(0);

static UNMAP_LOGS: AtomicU32 = AtomicU32::new(0);
/// Unmaps of the game that ended memory of a live NVN pool (see [`crate::ovk_nvn::pool_unmap`]).
static UNMAPS_UNDER_POOL: AtomicU32 = AtomicU32::new(0);

/// Measurement: logs an unmap of the game that ends memory of a live NVN pool, before it goes to the kernel.
fn log_unmap_under_live_pool(addr: u64, size: u64) {
    let (n, first) = crate::ovk_nvn::pool_unmap::live_pools_in_tables(addr, size);
    let Some(h) = first else {
        return;
    };
    let idx = UNMAPS_UNDER_POOL.fetch_add(1, Ordering::Relaxed);
    if idx < 32 {
        crate::shims::core::log_rust(format_args!(
            "[svc] UnmapPhysicalMemory(addr=0x{addr:x} size=0x{size:x}) ends memory of {n} live NVN pool(s), \
             unmap #{}: first key=0x{:x} cpu=0x{:x} size=0x{:x} gpu=0x{:x} flags=0x{:x}",
            idx + 1,
            h.key,
            h.cpu,
            h.size,
            h.gpu,
            h.flags
        ));
    }
}

/// Kernel result `LimitReached`: the process has no memory left for the call.
const KERNEL_LIMIT_REACHED: u32 = 0x10801;

/// Gives the kernel heap back down to what the host and the game's heap use. hbloader hands the loader a
/// heap over all the memory of the process, so a game that maps physical memory instead of growing its heap
/// gets nothing (Fire Emblem Fortune's Weave: 9116 of 9120 MiB used before its first large map, run
/// 2026-12-09-few02). `SetHeapSize` of the game grows the kernel heap again. `false` when nothing changed.
unsafe fn shrink_kernel_heap_to_game() -> bool {
    let live_base = LIVE_BASE.load(Ordering::Acquire);
    if live_base == 0 {
        return false;
    }
    let mut region = 0u64;
    if svcGetInfo(&mut region, INFO_TYPE_HEAP_REGION_ADDRESS, CUR_PROCESS_HANDLE, 0) != 0 {
        region = live_base;
    }
    let want = crate::heap_plan::s2_kernel_heap_size(
        region,
        live_base,
        LIVE_HOST.load(Ordering::Acquire),
        GAME_HEAP_NOW.load(Ordering::Acquire),
    );
    let (mut used_before, mut used_after) = (0u64, 0u64);
    let _ = svcGetInfo(&mut used_before, 7, CUR_PROCESS_HANDLE, 0);
    let mut at: *mut c_void = core::ptr::null_mut();
    let rc = svcSetHeapSize(&mut at, want);
    let _ = svcGetInfo(&mut used_after, 7, CUR_PROCESS_HANDLE, 0);
    crate::shims::core::log_rust(format_args!(
        "[svc] kernel heap set to {} MiB for physical memory: rc=0x{rc:x}, process used {} -> {} MiB",
        want >> 20,
        used_before >> 20,
        used_after >> 20
    ));
    rc == 0 && used_after < used_before
}

pub(crate) static SVC_DISPLAY_VER: SpinLock<[u8; 16]> =
    SpinLock::new_ranked(*b"1.0.0\0\0\0\0\0\0\0\0\0\0\0", "SVC_DISPLAY_VER", 38);
static SVC_COUNTS: SvcWatchdogCounters = SvcWatchdogCounters::new();
/// SVCs whose refusal was logged (one line per SVC, see [`refuse_unlisted`]).
static SVC_REFUSED: svc_table::SvcOnce = svc_table::SvcOnce::new();
pub(crate) static SVC_VERBOSE: VerboseBudget = VerboseBudget::new(DEFAULT_VERBOSE_BUDGET);
static SVC_MODS: SpinLock<ModuleRegistry> = SpinLock::new_ranked(ModuleRegistry::new(), "SVC_MODS", 38);

static GI_LOGS: AtomicU32 = AtomicU32::new(0);
static MAP_LOGS: AtomicU32 = AtomicU32::new(0);
static RW_LOGS: AtomicU32 = AtomicU32::new(0);
static DBG_LOGS: AtomicU32 = AtomicU32::new(0);

/// Flight recorder (`sdmc:/kanso/svc_trace`): a synced log line before every game SVC and around every
/// IPC message. A whole-system crash is set off by one of these calls (or the GPU, see `gpu_sync`),
/// so the last line written names the call that caused it.
pub(crate) static SVC_TRACE: AtomicBool = AtomicBool::new(false);
/// Optional `from=<frame>` threshold in `sdmc:/kanso/svc_trace`: trace lines start at `present_count >= from`.
pub(crate) static SVC_TRACE_FROM_FRAME: AtomicU32 = AtomicU32::new(0);

#[inline]
pub(crate) fn svc_trace_on() -> bool {
    SVC_TRACE.load(Ordering::Relaxed)
        && crate::ovk_vk::present::present_count() >= SVC_TRACE_FROM_FRAME.load(Ordering::Relaxed)
}

/// Takes the thread core policy from the title's resolved profile. Called once at hand-off, before the game runs.
pub(crate) fn set_thread_core_policy(policy: ThreadCorePolicy) {
    PIN_DEFAULT_CORE0.store(policy.pin_default_core0, Ordering::Release);
}

/// Thread-sync and clock SVCs: frequent, and they only touch the calling process, so the
/// recorder skips them.
/// Trace (`sdmc:/kanso/svc_trace`): the first wait of at least one second on each handle set, with its
/// handles, so a thread that never wakes can be matched to the IPC answer that gave it the handle
/// (`ipc< ... got=`).
fn trace_long_wait(all: &[u32], timeout_ns: i64) {
    static SEEN: SpinLock<[u32; 128]> = SpinLock::new_ranked([0; 128], "SVC_WAIT_SEEN", 39);
    if !svc_trace_on() || (timeout_ns >= 0 && timeout_ns < 1_000_000_000) {
        return;
    }
    let key = all.iter().fold(0x811c_9dc5u32, |k, &h| (k ^ h).wrapping_mul(0x0100_0193)) | 1;
    {
        let mut seen = SEEN.lock();
        if seen.contains(&key) {
            return;
        }
        if let Some(slot) = seen.iter_mut().find(|s| **s == 0) {
            *slot = key;
        } else {
            return;
        }
    }
    let mut hs = [0u32; 8];
    let n = all.len().min(8);
    hs[..n].copy_from_slice(&all[..n]);
    crate::shims::core::log_rust(format_args!(
        "[trace] wait timeout={}ms n={} h={:x?}",
        if timeout_ns < 0 { -1 } else { timeout_ns / 1_000_000 },
        all.len(),
        &hs[..n]
    ));
}

fn svc_trace_skips(n: u32) -> bool {
    matches!(n, 0x0B | 0x10 | 0x11 | 0x12 | 0x17 | 0x18 | 0x1A | 0x1B | 0x1C | 0x1D | 0x1E | 0x25 | 0x34 | 0x35)
}

/// Horizon name of SVC `n` for log lines, from the SVC table of `kanso-svc`.
const fn svc_name_cstr(n: u32) -> &'static CStr {
    svc_table::svc_full_name(n)
}

fn svc_find_module_copy(addr: u64, out_name: &mut [u8; 32]) -> Option<(usize, u64)> {
    SVC_MODS.lock().find_copy(addr, out_name)
}

fn bt_append_str(dst: &mut [u8], pos: &mut usize, s: &[u8]) {
    if dst.is_empty() || *pos + 1 >= dst.len() {
        return;
    }
    for &b in s {
        if b == 0 || *pos + 1 >= dst.len() {
            break;
        }
        dst[*pos] = b;
        *pos += 1;
    }
    dst[*pos] = 0;
}

fn bt_append_hex(dst: &mut [u8], pos: &mut usize, mut v: u64) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut tmp = [0u8; 16];
    let mut len = 0usize;
    if v == 0 {
        tmp[0] = b'0';
        len = 1;
    } else {
        while v != 0 && len < 16 {
            tmp[len] = HEX[(v & 0xF) as usize];
            len += 1;
            v >>= 4;
        }
    }
    bt_append_str(dst, pos, b"0x");
    while len > 0 && *pos + 1 < dst.len() {
        len -= 1;
        dst[*pos] = tmp[len];
        *pos += 1;
    }
    if *pos < dst.len() {
        dst[*pos] = 0;
    }
}

/// Formats `seeds` (e.g. pc, lr) and the frame-pointer chain from `fp` as `module+off <- …` into `bt`.
/// Each frame is checked against the mapping that holds `fp` before it is read.
///
/// # Safety
/// `fp` may be any value; it is only dereferenced inside a readable mapping of this process.
pub(crate) unsafe fn format_backtrace(seeds: &[u64], mut fp: u64, bt: &mut [u8; 768]) {
    let mut pos = 0usize;
    bt[0] = 0;
    let mut pcs = [0u64; 18];
    let mut n_pcs = 0usize;
    for &s in seeds.iter().take(4) {
        pcs[n_pcs] = mask_addr_39(s);
        n_pcs += 1;
    }

    let mut smi = MemoryInfo::default();
    let mut spi = 0u32;
    if fp != 0 && r_succeeded(svcQueryMemory(&mut smi, &mut spi, fp)) && smi.perm >= 1 {
        let mut f = 0;
        while f < 17 && n_pcs < 18 {
            if fp < smi.addr || fp.saturating_add(16) > smi.addr.saturating_add(smi.size) || (fp & 7) != 0 {
                break;
            }
            let fr = fp as *const u64;
            let nfp = *fr;
            let nlr = mask_addr_39(*fr.add(1));
            if nlr != 0 {
                pcs[n_pcs] = nlr;
                n_pcs += 1;
            }
            if nfp <= fp {
                break;
            }
            fp = nfp;
            f += 1;
        }
    }

    let mut mn = [0u8; 32];
    for &pc in &pcs[..n_pcs] {
        if pos > 0 {
            bt_append_str(bt, &mut pos, b" <- ");
        }
        if let Some((nlen, mo)) = svc_find_module_copy(pc, &mut mn) {
            bt_append_str(bt, &mut pos, &mn[..nlen]);
            bt_append_str(bt, &mut pos, b"+");
            bt_append_hex(bt, &mut pos, mo);
        } else {
            bt_append_hex(bt, &mut pos, pc);
        }
    }
}

#[inline(never)]
unsafe fn svc_log_large_map_bt(addr: u64, size: u64, rc: u32, fp: u64, lr: u64) {
    let mut bt = [0u8; 768];
    format_backtrace(&[lr], fp, &mut bt);

    kanso_shims_log(
        c"[svc] LARGE MapPhysicalMemory(addr=0x%llx size=0x%llx) -> 0x%x bt=[%s]".as_ptr(),
        addr,
        size,
        u64::from(rc),
        bt.as_ptr() as u64,
        0,
        0,
        0,
    );
}

/// Initializes runtime SVC interception state, heap bounds, display version, and UID.
///
/// # Safety
/// `display_version` (NUL-terminated) and `uid` must be null or valid for reading.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_svc_init(
    is_switch2: bool,
    live_base: u64,
    live_host: u64,
    game_heap_max: u64,
    told_heap_max: u64,
    display_version: *const c_char,
    uid: *const AccountUid,
) {
    SVC_IS_SWITCH2.store(is_switch2, Ordering::Release);
    LIVE_BASE.store(live_base, Ordering::Release);
    LIVE_HOST.store(live_host, Ordering::Release);
    GAME_HEAP_MAX.store(game_heap_max, Ordering::Release);
    TOLD_HEAP_MAX.store(if told_heap_max != 0 { told_heap_max } else { game_heap_max }, Ordering::Release);
    GAME_PROGRAM_BYTES.store(128u64 << 20, Ordering::Release);
    S2_FULL_PROCESS_TOTAL.store(false, Ordering::Release);
    GAME_HEAP_NOW.store(0, Ordering::Release);
    GAME_PHYS_MAPPED.store(0, Ordering::Release);
    SVC_COUNTS.reset();
    SVC_REFUSED.reset();
    GI_LOGS.store(0, Ordering::Relaxed);
    MAP_LOGS.store(0, Ordering::Relaxed);
    RW_LOGS.store(0, Ordering::Relaxed);
    DBG_LOGS.store(0, Ordering::Relaxed);
    ipc::ipc_reset();
    SVC_MODS.lock().clear();
    SVC_VERBOSE.reset(DEFAULT_VERBOSE_BUDGET);

    if !display_version.is_null() && *display_version != 0 {
        let bytes = CStr::from_ptr(display_version).to_bytes();
        let mut dv = [0u8; 16];
        let n = bytes.len().min(15);
        dv[..n].copy_from_slice(&bytes[..n]);
        *SVC_DISPLAY_VER.lock() = dv;
    }
    if !uid.is_null() && ((*uid).uid[0] != 0 || (*uid).uid[1] != 0) {
        stood::presel_set_uid((*uid).uid[0], (*uid).uid[1]);
    }
}

/// Updates live host/game heap bounds after NSO loading.
///
/// # Safety
/// Safe to call from single-threaded loader setup or synchronized contexts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_svc_set_heap_bounds(live_host: u64, game_heap_max: u64, told_heap_max: u64) {
    LIVE_HOST.store(live_host, Ordering::Release);
    GAME_HEAP_MAX.store(game_heap_max, Ordering::Release);
    TOLD_HEAP_MAX.store(if told_heap_max != 0 { told_heap_max } else { game_heap_max }, Ordering::Release);
}

/// Records the page-aligned loaded program size (`perm_bytes`) reported in Switch 2 `GetInfo(6/7/21/22)`.
pub fn kanso_svc_set_program_bytes(bytes: u64) {
    let aligned = if bytes > 0 { (bytes + 0xFFF) & !0xFFF } else { 128u64 << 20 };
    GAME_PROGRAM_BYTES.store(aligned, Ordering::Release);
}

/// Controls whether Switch 2 `GetInfo(7/22)` defers charging the host memory gap until heap or physical memory is mapped.
pub fn kanso_svc_set_s2_full_process_total(enabled: bool) {
    S2_FULL_PROCESS_TOTAL.store(enabled, Ordering::Release);
}

/// Registers a loaded NSO/NRO module range for 39-bit backtrace and RW-lock resolution.
///
/// # Safety
/// `name` must be null or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_svc_register_module(name: *const c_char, game_base: u64, map_span: usize) {
    if name.is_null() {
        return;
    }
    let Ok(s) = CStr::from_ptr(name).to_str() else {
        return;
    };
    let _ = SVC_MODS.lock().register(s, game_base, map_span);
}

/// Enables or disables verbose SVC logging.
///
/// # Safety
/// Safe to call from any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_svc_set_verbose(enabled: bool) {
    SVC_VERBOSE.set_enabled(enabled);
}

/// Snapshots the 8 watchdog SVC counters into `out`.
///
/// # Safety
/// `out` must be null or valid for writing 8 `u32` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_svc_get_watchdog_counts(out: *mut u32) {
    if out.is_null() {
        return;
    }
    let snap = SVC_COUNTS.watchdog_snapshot();
    core::ptr::copy_nonoverlapping(snap.as_ptr(), out, snap.len());
}

/// Logs the count of each SVC the game called so far (only those called at all), in one line.
///
/// The hang dump of the boot watchdog writes it at each sample, so two samples give what the threads call
/// while one holds the shim lock (run 2026-12-09-ssbu25: the main thread ran at full load in an SDK wait
/// function and starved the thread that held `NVN_TABLES`; the log did not say which SVC it called).
pub(crate) fn log_svc_counts_raw() {
    let mut line = crate::prof::StackBuf::<1024>::new();
    let _ = core::fmt::Write::write_str(&mut line, "[hb] svc counts:");
    for id in 0..kanso_svc::policy::SVC_TABLE_LEN as u32 {
        let n = SVC_COUNTS.count(id);
        if n != 0 {
            let _ = core::fmt::Write::write_fmt(&mut line, format_args!(" {id:02x}={n}"));
        }
    }
    crate::shims::core::log_raw(format_args!(
        "{}",
        core::str::from_utf8(line.as_bytes()).unwrap_or("[hb] svc counts: ?")
    ));
}

const RESULT_TIMED_OUT: u32 = 0xEA01;

#[inline]
const fn wait_stood_only_outcome(timeout: u64, first_stood_idx: u32) -> (u32, u64, u64) {
    if timeout == u64::MAX {
        (0, first_stood_idx as u64, 1_000_000)
    } else {
        let sleep_ns = if timeout > 0 {
            if timeout < 10_000_000 {
                timeout
            } else {
                10_000_000
            }
        } else {
            0
        };
        (RESULT_TIMED_OUT, u64::MAX, sleep_ns)
    }
}

/// Dispatches an intercepted game SVC from `kanso_svc_entry` on a 64 KiB pool stack.
///
/// # Safety
/// `r` must be null or point to a valid 20-element saved register frame (`x0..x15, x17..x18, x29..x30`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_svc_dispatch(r: *mut u64, n: u32) -> c_int {
    if r.is_null() {
        return 0;
    }

    if SVC_COUNTS.record(n) == Some(0) {
        kanso_shims_log(
            c"[svc] first %s (0x%x) x0=0x%llx x1=0x%llx".as_ptr(),
            svc_name_cstr(n).as_ptr() as u64,
            u64::from(n),
            *r,
            *r.add(1),
            0,
            0,
            0,
        );
    }

    if svc_trace_on() && n != svc_id::SEND_SYNC_REQUEST && !svc_trace_skips(n) {
        crate::shims::core::log_rust(format_args!(
            "[trace] svc {} 0x{:x} x0=0x{:x} x1=0x{:x} x2=0x{:x}",
            svc_name_cstr(n).to_str().unwrap_or("?"),
            n,
            *r,
            *r.add(1),
            *r.add(2)
        ));
    }

    let verbose_on = SVC_VERBOSE.is_enabled();
    if verbose_on && n != svc_id::SEND_SYNC_REQUEST && SVC_VERBOSE.try_consume_for(n) {
        kanso_shims_log(
            c"[svc] call %s (0x%x) x0=0x%llx x1=0x%llx x2=0x%llx".as_ptr(),
            svc_name_cstr(n).as_ptr() as u64,
            u64::from(n),
            *r,
            *r.add(1),
            *r.add(2),
            0,
            0,
        );
    }

    last_svc::on_svc(r, n);
    wait_trace::on_svc(r, n);
    if n == svc_id::ARBITRATE_LOCK {
        arb_trace::on_arbitrate_lock(r);
    }

    let is_switch2 = SVC_IS_SWITCH2.load(Ordering::Acquire);
    let answered = dispatch_arms(r, n, is_switch2, verbose_on);
    // On Switch 1 the kernel is the game's own kernel: every call goes there as before.
    if answered != 0 || !is_switch2 {
        return answered;
    }
    refuse_unlisted(r, n)
}

/// A call that no arm answered. The SVC table of `kanso-svc` says whether it may go to the Switch 2 kernel.
/// A call the kernel may not get is not given to it: the kernel would end the process at once, with no crash
/// report (`svcCreateEvent`, run 2026-12-08-mario18). Instead, one log line per SVC (name, number, registers,
/// caller) and an error result for the game. Returns 0 to give the call to the kernel, 1 when it is refused.
///
/// # Safety
/// `r` must point to the saved register frame of [`kanso_svc_dispatch`].
unsafe fn refuse_unlisted(r: *mut u64, n: u32) -> c_int {
    let rc = match svc_table::fallthrough(n) {
        svc_table::Fallthrough::Kernel => return 0,
        svc_table::Fallthrough::Refuse(rc) => rc,
    };
    if SVC_REFUSED.first(n) {
        let entry = svc_table::svc_entry(n);
        let lr = mask_addr_39(*r.add(19));
        let mut mod_name = [0u8; 32];
        let (module, off) = match svc_find_module_copy(lr, &mut mod_name) {
            Some((len, off)) => (core::str::from_utf8(&mod_name[..len]).unwrap_or("?"), off),
            None => ("", lr),
        };
        crate::shims::core::log_rust(format_args!(
            "[svc] refused {} (0x{:02x}, {}): not given to the kernel -> rc=0x{:x} \
             x0=0x{:x} x1=0x{:x} x2=0x{:x} x3=0x{:x} x4=0x{:x} x5=0x{:x} lr={}+0x{:x}",
            entry.name_str(),
            n,
            svc_table::action_word(entry.action),
            rc,
            *r,
            *r.add(1),
            *r.add(2),
            *r.add(3),
            *r.add(4),
            *r.add(5),
            module,
            off
        ));
    }
    *r = u64::from(rc);
    1
}

/// The arms of [`kanso_svc_dispatch`]: 1 when the loader answered the call, 0 to leave it for the kernel.
///
/// # Safety
/// `r` must point to the saved register frame of [`kanso_svc_dispatch`].
unsafe fn dispatch_arms(r: *mut u64, n: u32, is_switch2: bool, verbose_on: bool) -> c_int {
    match n {
        svc_id::SLEEP_THREAD => {
            if !is_switch2 && crate::shims::core::shim_lock_state().0 == 0 {
                crate::ovk_vk::core::try_poll_completed_reports_throttled();
            }
            0
        }

        svc_id::SEND_SYNC_REQUEST => ipc::handle_sync_request(r, verbose_on),

        // A session of the emulated `nvdrv` with the message in a buffer of the client.
        crate::nvdrv::SVC_SEND_SYNC_REQUEST_WITH_USER_BUFFER if crate::nvdrv::is_session(*r.add(2) as u32) => {
            *r = u64::from(crate::nvdrv::answer(*r as *mut u8, *r.add(1) as usize, *r.add(2) as u32, true));
            1
        }

        svc_id::CONNECT_TO_NAMED_PORT => {
            let mut h = 0u32;
            let name = *r.add(1) as *const c_char;
            let rc = svcConnectToNamedPort(&mut h, name);
            if rc == 0 && !name.is_null() {
                let bytes = CStr::from_ptr(name).to_bytes();
                if bytes.starts_with(b"sm:") {
                    ipc::session_set(h, "sm:", None, None);
                }
            }
            *r = u64::from(rc);
            *r.add(1) = u64::from(h);
            1
        }

        svc_id::CLOSE_HANDLE => {
            let h = *r as u32;
            if events::close(h) {
                *r = 0;
                return 1;
            }
            ipc::session_forget(h);
            crate::bootwd::unregister_thread(h);
            crate::shims::thread_tags::on_handle_closed(h);
            if is_stood_handle(h) {
                crate::nvdrv::on_handle_closed(h);
                *r = 0;
                1
            } else {
                0
            }
        }

        svc_id::RESET_SIGNAL | svc_id::CLEAR_EVENT => {
            let h = *r as u32;
            if events::is_event(h) {
                *r = u64::from(if n == svc_id::RESET_SIGNAL { events::reset_signal(h) } else { events::clear(h) });
                return 1;
            }
            if is_stood_handle(*r as u32) {
                *r = 0;
                1
            } else {
                0
            }
        }

        svc_id::WAIT_SYNCHRONIZATION => {
            let all_ptr = *r.add(1) as *const u32;
            let count = *r.add(2) as usize;
            if all_ptr.is_null() || count == 0 || count > 64 {
                return 0;
            }
            let all = core::slice::from_raw_parts(all_ptr, count);
            trace_long_wait(all, *r.add(3) as i64);
            if let Some((rc, idx)) = events::wait(all, *r.add(3) as i64) {
                *r = u64::from(rc);
                *r.add(1) = idx;
                return 1;
            }
            if is_switch2 {
                if let Some(k) = ipc::applet_focus_match(all) {
                    *r = 0;
                    *r.add(1) = k as u64;
                    return 1;
                }
            }
            let mut real = [0u32; 64];
            let mut orig_idx = [0u32; 64];
            let mut real_n = 0usize;
            let mut stood_n = 0usize;
            let mut first_stood_idx: Option<u32> = None;
            for (k, &h) in all.iter().enumerate() {
                if is_stood_handle(h) {
                    if first_stood_idx.is_none() {
                        first_stood_idx = Some(k as u32);
                    }
                    stood_n += 1;
                } else {
                    real[real_n] = h;
                    orig_idx[real_n] = k as u32;
                    real_n += 1;
                }
            }
            if stood_n > 0 {
                if real_n == 0 {
                    let (rc, out_idx, sleep_ns) = wait_stood_only_outcome(*r.add(3), first_stood_idx.unwrap_or(0));
                    if sleep_ns > 0 {
                        svcSleepThread(sleep_ns as i64);
                    }
                    *r = u64::from(rc);
                    *r.add(1) = out_idx;
                } else {
                    let mut idx: i32 = -1;
                    let rc = svcWaitSynchronization(&mut idx, real.as_ptr(), real_n as i32, *r.add(3));
                    *r = u64::from(rc);
                    *r.add(1) = if rc == 0 && idx >= 0 && (idx as usize) < real_n {
                        u64::from(orig_idx[idx as usize])
                    } else {
                        idx as i64 as u64
                    };
                }
                1
            } else {
                0
            }
        }

        svc_id::SET_HEAP_SIZE => {
            let live_base = LIVE_BASE.load(Ordering::Acquire);
            if !is_switch2 || live_base == 0 {
                return 0;
            }
            let live_host = LIVE_HOST.load(Ordering::Acquire);
            let game_heap_max = GAME_HEAP_MAX.load(Ordering::Acquire);
            let req = *r.add(1);
            let mut at: *mut c_void = core::ptr::null_mut();
            let mut region = 0u64;
            if svcGetInfo(&mut region, INFO_TYPE_HEAP_REGION_ADDRESS, CUR_PROCESS_HANDLE, 0) != 0 {
                region = live_base;
            }
            let rc = if req > game_heap_max {
                0x10801
            } else {
                svcSetHeapSize(&mut at, crate::heap_plan::s2_kernel_heap_size(region, live_base, live_host, req))
            };
            if rc == 0 {
                GAME_HEAP_NOW.store(req, Ordering::Release);
                // Measurement: what the kernel says about the process memory and the top of the heap after the
                // call. Tears of the Kingdom ended at its first write to the last MiB of a 7786 MiB heap
                // (run 2026-12-09-totk11), with no exception.
                let (mut total, mut used) = (0u64, 0u64);
                let rt = svcGetInfo(&mut total, 6, CUR_PROCESS_HANDLE, 0);
                let ru = svcGetInfo(&mut used, 7, CUR_PROCESS_HANDLE, 0);
                let top = live_base + live_host + req - 0x1000;
                let mut mi = MemoryInfo::default();
                let mut pi = 0u32;
                let rq = svcQueryMemory(&mut mi, &mut pi, top);
                kanso_shims_log(
                    c"[svc] SetHeapSize: kernel base=0x%llx; process total=%llu MiB (rc 0x%x) used=%llu MiB (rc 0x%x)"
                        .as_ptr(),
                    at as u64,
                    total >> 20,
                    u64::from(rt),
                    used >> 20,
                    u64::from(ru),
                    0,
                    0,
                );
                kanso_shims_log(
                    c"[svc] SetHeapSize: top page 0x%llx: block 0x%llx+0x%llx type=0x%x perm=0x%x attr=0x%x (rc 0x%x)"
                        .as_ptr(),
                    top,
                    mi.addr,
                    mi.size,
                    u64::from(mi.type_),
                    u64::from(mi.perm),
                    u64::from(mi.attr),
                    u64::from(rq),
                );
            }
            kanso_shims_log(
                c"[svc] SetHeapSize(%llu MiB) -> rc=0x%x base=0x%llx".as_ptr(),
                req >> 20,
                u64::from(rc),
                live_base + live_host,
                0,
                0,
                0,
                0,
            );
            *r = u64::from(rc);
            *r.add(1) = live_base + live_host;
            1
        }

        svc_id::GET_INFO => {
            let typ = *r.add(1) as u32;
            if !is_switch2 {
                let mut val = 0u64;
                let h = *r.add(2) as u32;
                let sub = *r.add(3);
                let rc = svcGetInfo(&mut val, typ, h, sub);
                if rc == 0 {
                    val = clamp_get_info_core_mask(typ, h, CUR_PROCESS_HANDLE, val);
                }
                if GI_LOGS.fetch_add(1, Ordering::Relaxed) < 24 {
                    kanso_shims_log(
                        c"[svc] GetInfo(type=%u h=0x%x sub=%llu) -> rc=0x%x val=0x%llx".as_ptr(),
                        u64::from(typ),
                        u64::from(h),
                        sub,
                        u64::from(rc),
                        val,
                        0,
                        0,
                    );
                }
                *r = u64::from(rc);
                *r.add(1) = val;
                return 1;
            }
            let game_heap_max = GAME_HEAP_MAX.load(Ordering::Acquire);
            if game_heap_max == 0 {
                return 0;
            }
            if matches!(typ, 6 | 7 | 21 | 22) {
                let told = TOLD_HEAP_MAX.load(Ordering::Acquire);
                let prog = GAME_PROGRAM_BYTES.load(Ordering::Acquire);
                let heap_now = GAME_HEAP_NOW.load(Ordering::Acquire);
                let phys = GAME_PHYS_MAPPED.load(Ordering::Acquire);
                let defer_gap = S2_FULL_PROCESS_TOTAL.load(Ordering::Acquire) && heap_now == 0;
                let used = crate::heap_plan::s2_game_used(
                    prog,
                    heap_now,
                    phys,
                    if defer_gap { game_heap_max } else { told },
                    game_heap_max,
                );
                *r = 0;
                *r.add(1) = if typ == 6 || typ == 21 { prog + told } else { used };
                1
            } else {
                0
            }
        }

        svc_id::MAP_PHYSICAL_MEMORY | svc_id::UNMAP_PHYSICAL_MEMORY => {
            let is_map = n == svc_id::MAP_PHYSICAL_MEMORY;
            let addr = *r;
            let size = *r.add(1);
            let rc = if is_map {
                let mut rc = svcMapPhysicalMemory(addr as *mut c_void, size);
                if rc == KERNEL_LIMIT_REACHED && is_switch2 && shrink_kernel_heap_to_game() {
                    rc = svcMapPhysicalMemory(addr as *mut c_void, size);
                }
                rc
            } else {
                log_unmap_under_live_pool(addr, size);
                crate::ovk_nvn::device::vwatch_release_phys_range(addr as usize, size as usize);
                svcUnmapPhysicalMemory(addr as *mut c_void, size)
            };
            if rc == 0 {
                if is_map {
                    let before = GAME_PHYS_MAPPED.fetch_add(size, Ordering::Relaxed);
                    if svc_trace_on() && (before >> 26) != ((before + size) >> 26) {
                        let (mut used, mut total) = (0u64, 0u64);
                        let _ = svcGetInfo(&mut used, 7, CUR_PROCESS_HANDLE, 0);
                        let _ = svcGetInfo(&mut total, 6, CUR_PROCESS_HANDLE, 0);
                        crate::shims::core::log_rust(format_args!(
                            "[trace] mem game_phys={} MiB process used={} MiB / total={} MiB",
                            (before + size) >> 20,
                            used >> 20,
                            total >> 20
                        ));
                    }
                } else {
                    let mut cur = GAME_PHYS_MAPPED.load(Ordering::Relaxed);
                    loop {
                        let next = cur.saturating_sub(size);
                        match GAME_PHYS_MAPPED.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
                            Ok(_) => break,
                            Err(actual) => cur = actual,
                        }
                    }
                }
            }
            if rc != 0 && is_map {
                let (mut used, mut total, mut sys_used, mut sys_total) = (0u64, 0u64, 0u64, 0u64);
                let _ = svcGetInfo(&mut total, 6, CUR_PROCESS_HANDLE, 0);
                let _ = svcGetInfo(&mut used, 7, CUR_PROCESS_HANDLE, 0);
                let _ = svcGetInfo(&mut sys_total, 21, CUR_PROCESS_HANDLE, 0);
                let _ = svcGetInfo(&mut sys_used, 22, CUR_PROCESS_HANDLE, 0);
                crate::shims::core::log_rust(format_args!(
                    "[svc] map refused: process total={} MiB used={} MiB (without system resource {} / {} MiB); game heap={} MiB phys={} MiB, told max={} MiB; host heap free={} of {} MiB",
                    total >> 20,
                    used >> 20,
                    sys_total >> 20,
                    sys_used >> 20,
                    GAME_HEAP_NOW.load(Ordering::Relaxed) >> 20,
                    GAME_PHYS_MAPPED.load(Ordering::Relaxed) >> 20,
                    TOLD_HEAP_MAX.load(Ordering::Relaxed) >> 20,
                    crate::ffi_switch::heapGetFreeSize() >> 20,
                    crate::ffi_switch::heapGetTotalSize() >> 20
                ));
            }
            let idx = MAP_LOGS.fetch_add(1, Ordering::Relaxed);
            // Unmaps are few; each can end memory a finalizer or the GPU still uses (run 2026-12-09-ssbu05).
            let unmap_logged = !is_map && UNMAP_LOGS.fetch_add(1, Ordering::Relaxed) < 1024;
            if rc != 0 || idx < 8 || unmap_logged {
                let tag = if is_map { c"MapPhysicalMemory" } else { c"UnmapPhysicalMemory" };
                kanso_shims_log(
                    c"[svc] %s(addr=0x%llx size=0x%llx) -> 0x%x".as_ptr(),
                    tag.as_ptr() as u64,
                    addr,
                    size,
                    u64::from(rc),
                    0,
                    0,
                    0,
                );
            }
            if is_map && size >= (256u64 << 20) {
                svc_log_large_map_bt(addr, size, rc, *r.add(18), *r.add(19));
            }
            *r = u64::from(rc);
            1
        }

        svc_id::SET_MEMORY_PERMISSION | svc_id::SET_MEMORY_ATTRIBUTE => {
            let addr = *r;
            let size = *r.add(1);
            let arg2 = *r.add(2) as u32;
            let arg3 = *r.add(3) as u32;
            let is_lock =
                if n == svc_id::SET_MEMORY_PERMISSION { arg2 == 1 } else { (arg2 & 0x10) != 0 && (arg3 & 0x10) != 0 };
            let mut mod_name = [0u8; 32];
            if is_lock {
                if let Some((_len, mod_off)) = svc_find_module_copy(addr, &mut mod_name) {
                    if RW_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
                        kanso_shims_log(
                            c"[svc] %s of %s+0x%llx size=0x%llx -> kept RW".as_ptr(),
                            svc_name_cstr(n).as_ptr() as u64,
                            mod_name.as_ptr() as u64,
                            mod_off,
                            size,
                            0,
                            0,
                            0,
                        );
                    }
                    *r = 0;
                    return 1;
                }
            }
            let rc = if n == svc_id::SET_MEMORY_PERMISSION {
                svcSetMemoryPermission(addr as *mut c_void, size, arg2)
            } else {
                svcSetMemoryAttribute(addr as *mut c_void, size, arg2, arg3)
            };
            if rc != 0 {
                kanso_shims_log(
                    c"[svc] %s(addr=0x%llx size=0x%llx) -> rc=0x%x".as_ptr(),
                    svc_name_cstr(n).as_ptr() as u64,
                    addr,
                    size,
                    u64::from(rc),
                    0,
                    0,
                    0,
                );
            }
            *r = u64::from(rc);
            1
        }

        svc_id::MAP_MEMORY => {
            let rc = svcMapMemory(*r as *mut c_void, *r.add(1) as *mut c_void, *r.add(2));
            if rc != 0 {
                kanso_shims_log(
                    c"[svc] MapMemory(dst=0x%llx src=0x%llx size=0x%llx) -> rc=0x%x".as_ptr(),
                    *r,
                    *r.add(1),
                    *r.add(2),
                    u64::from(rc),
                    0,
                    0,
                    0,
                );
            }
            *r = u64::from(rc);
            1
        }

        svc_id::UNMAP_MEMORY => {
            let rc = crate::bootwd::with_unmap_barrier(|| {
                svcUnmapMemory(*r as *mut c_void, *r.add(1) as *mut c_void, *r.add(2))
            });
            *r = u64::from(rc);
            1
        }

        svc_id::MAP_SHARED_MEMORY => {
            let rc = svcMapSharedMemory(*r as u32, *r.add(1) as *mut c_void, *r.add(2) as usize, *r.add(3) as u32);
            // The first results are logged also when the call is good: a log that ends at the call
            // then shows whether the kernel came back.
            static SHOWN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            if rc != 0 || SHOWN.fetch_add(1, Ordering::Relaxed) < 8 {
                kanso_shims_log(
                    c"[svc] MapSharedMemory(h=0x%x addr=0x%llx size=0x%llx perm=0x%x) -> rc=0x%x".as_ptr(),
                    *r & 0xFFFF_FFFF,
                    *r.add(1),
                    *r.add(2),
                    *r.add(3) & 0xFFFF_FFFF,
                    u64::from(rc),
                    0,
                    0,
                );
            }
            *r = u64::from(rc);
            1
        }

        svc_id::CREATE_TRANSFER_MEMORY => {
            let mut h = 0u32;
            let rc = svcCreateTransferMemory(&mut h, *r.add(1) as *mut c_void, *r.add(2) as usize, *r.add(3) as u32);
            if rc != 0 {
                kanso_shims_log(
                    c"[svc] CreateTransferMemory(addr=0x%llx size=0x%llx perm=0x%x) -> rc=0x%x".as_ptr(),
                    *r.add(1),
                    *r.add(2),
                    *r.add(3) & 0xFFFF_FFFF,
                    u64::from(rc),
                    0,
                    0,
                    0,
                );
            }
            *r = u64::from(rc);
            *r.add(1) = u64::from(h);
            1
        }

        svc_id::CREATE_EVENT => {
            // Never the kernel: the Switch 2 process of Kanso may not call svcCreateEvent; the kernel ends the
            // process at the call, without a crash report (run mario18, 2026-12-08). See `events`.
            let (rc, w, rd) = events::create();
            if rc != 0 {
                kanso_shims_log(
                    c"[svc] CreateEvent (made by the loader) -> rc=0x%x".as_ptr(),
                    u64::from(rc),
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
            *r = u64::from(rc);
            *r.add(1) = u64::from(w);
            *r.add(2) = u64::from(rd);
            1
        }

        svc_id::SIGNAL_EVENT => {
            let h = *r as u32;
            if events::is_event(h) {
                *r = u64::from(events::signal(h));
                1
            } else {
                0
            }
        }

        svc_id::SET_THREAD_CORE_MASK => {
            if is_switch2 {
                return 0;
            }
            let (ideal, mask) = clamp_core_mask(*r.add(1) as i32, *r.add(2), false);
            *r = u64::from(svcSetThreadCoreMask(*r as u32, ideal, mask as u32));
            1
        }

        svc_id::CREATE_THREAD => {
            let mut h = 0u32;
            let req_core = *r.add(5) as i32;
            let core = clamp_create_thread_core(req_core, is_switch2);
            let rc = svcCreateThread(
                &mut h,
                *r.add(1) as *mut c_void,
                *r.add(2) as *mut c_void,
                *r.add(3) as *mut c_void,
                *r.add(4) as c_int,
                core,
            );
            if rc != 0 {
                kanso_shims_log(
                    c"[svc] CreateThread(entry=0x%llx prio=%d core=%d) -> rc=0x%x".as_ptr(),
                    *r.add(1),
                    *r.add(4) as i32 as i64 as u64,
                    req_core as i64 as u64,
                    u64::from(rc),
                    0,
                    0,
                    0,
                );
            }
            if rc == 0 && !is_switch2 && req_core == -2 {
                let mut allowed = 0u64;
                if r_succeeded(svcGetInfo(&mut allowed, INFO_TYPE_CORE_MASK, CUR_PROCESS_HANDLE, 0))
                    && should_pin_default_core0(
                        req_core,
                        allowed,
                        ThreadCorePolicy { is_switch2, pin_default_core0: PIN_DEFAULT_CORE0.load(Ordering::Acquire) },
                    )
                {
                    let _ = svcSetThreadCoreMask(h, 0, 1);
                }
            }
            if rc == 0 {
                crate::bootwd::register_thread(h);
                crate::shims::thread_tags::on_thread_created(h);
            }
            *r = u64::from(rc);
            *r.add(1) = u64::from(h);
            1
        }

        svc_id::EXIT_PROCESS => {
            kanso_shims_force_log(c"[svc] ExitProcess invoked by game".as_ptr(), 0, 0, 0, 0, 0, 0, 0);
            svcExitProcess();
        }

        svc_id::BREAK => {
            if (*r & 0x8000_0000) != 0 {
                *r = 0;
                return 1;
            }
            let lr = mask_addr_39(*r.add(19));
            let given = if *r.add(1) != 0 && *r.add(2) == 4 { *(*r.add(1) as *const u32) } else { 0 };
            let mut refused = [0u8; 12];
            stood::refused_core_copy(&mut refused);
            let mut mod_name = [0u8; 32];
            if let Some((_len, mod_off)) = svc_find_module_copy(lr, &mut mod_name) {
                kanso_shims_force_log(
                    c"[svc] SOFT-EXIT Break reason=0x%llx lr=%s+0x%llx res=0x%x refused='%s'".as_ptr(),
                    *r,
                    mod_name.as_ptr() as u64,
                    mod_off,
                    u64::from(given),
                    refused.as_ptr() as u64,
                    0,
                    0,
                );
            } else {
                kanso_shims_force_log(
                    c"[svc] SOFT-EXIT Break reason=0x%llx lr=0x%llx res=0x%x refused='%s'".as_ptr(),
                    *r,
                    lr,
                    u64::from(given),
                    refused.as_ptr() as u64,
                    0,
                    0,
                    0,
                );
            }
            svcExitProcess();
        }

        svc_id::OUTPUT_DEBUG_STRING => {
            if DBG_LOGS.fetch_add(1, Ordering::Relaxed) < 120 && *r != 0 && *r.add(1) != 0 {
                let mut msg = [0u8; 192];
                let mut len = (*r.add(1) as usize).min(msg.len() - 1);
                let src = *r as *const u8;
                core::ptr::copy_nonoverlapping(src, msg.as_mut_ptr(), len);
                while len > 0 && (msg[len - 1] == b'\n' || msg[len - 1] == b'\r') {
                    len -= 1;
                }
                msg[len] = 0;
                kanso_shims_log(c"[game-dbg] %s".as_ptr(), msg.as_ptr() as u64, 0, 0, 0, 0, 0, 0);
            }
            *r = 0;
            1
        }

        // Unity's collector pauses every thread and reads its registers. The pause goes through the gate, so that
        // it never meets a pause of the watchdog (`bootwd::gate`); if the target holds `SHIM_LOCK`, give it a
        // short chance to finish its shim call before pausing it.
        svc_id::SET_THREAD_ACTIVITY => {
            let handle = *r as u32;
            let paused = *r.add(1) != 0;
            if paused && kanso_svc::shim_lock::is_thread_handle(handle) {
                for _ in 0..200 {
                    if crate::shims::core::shim_lock_owner_handle() != handle {
                        break;
                    }
                    svcSleepThread(50_000);
                }
            }
            *r = u64::from(crate::bootwd::gate::game_set_activity(
                handle,
                paused,
                |h, p| crate::bootwd::set_thread_activity(h, p),
                || {
                    svcSleepThread(50_000);
                },
            ));
            1
        }
        // The collector scans the stack from the sp it reads: a thread on a Kanso stack is reported at the game's sp.
        svc_id::GET_THREAD_CONTEXT3 => {
            *r = u64::from(gc_context::get_context_for_game(
                *r as usize as *mut crate::bootwd::ThreadContext,
                *r.add(1) as u32,
            ));
            1
        }

        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bt_append_str_and_hex_truncate_and_nul_terminate() {
        let mut buf = [0xAAu8; 10];
        let mut pos = 0;
        bt_append_str(&mut buf, &mut pos, b"main+");
        bt_append_hex(&mut buf, &mut pos, 0x1a2b3c);
        // "main+0x1a" (9 chars + NUL = 10)
        assert_eq!(pos, 9);
        assert_eq!(&buf[..9], b"main+0x1a");
        assert_eq!(buf[9], 0);

        let mut zbuf = [0x55u8; 8];
        let mut zpos = 0;
        bt_append_hex(&mut zbuf, &mut zpos, 0);
        assert_eq!(&zbuf[..zpos], b"0x0");
        assert_eq!(zbuf[zpos], 0);
    }

    #[test]
    fn svc_init_module_lookup_and_dispatch_smoke() {
        unsafe {
            let uid = AccountUid { uid: [0x11, 0x22] };
            kanso_svc_init(true, 0x8000_0000, 0x1000_0000, 0x4000_0000, 0x8000_0000, c"1.2.3".as_ptr(), &uid);
            kanso_svc_register_module(c"main".as_ptr(), 0x0080_0000_00, 0x0010_0000);

            let mut mname = [0u8; 32];
            let (mlen, moff) = svc_find_module_copy(0xAB00_0080_0004_20, &mut mname).unwrap();
            assert_eq!(&mname[..mlen], b"main");
            assert_eq!(moff, 0x420);

            // Stood handle close returns 1 and sets r[0] = 0
            let mut regs = [0u64; 20];
            regs[0] = 0x4000_0001;
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::CLOSE_HANDLE), 1);
            assert_eq!(regs[0], 0);

            // Real handle close passes through (returns 0)
            regs[0] = 0x1234;
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::CLOSE_HANDLE), 0);

            // Switch 2 GetInfo(6) returns 128 MiB + told_heap_max
            regs[0] = 0;
            regs[1] = 6;
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::GET_INFO), 1);
            assert_eq!(regs[0], 0);
            assert_eq!(regs[1], (128u64 << 20) + 0x8000_0000);

            let mut wd = [0u32; 8];
            kanso_svc_get_watchdog_counts(wd.as_mut_ptr());
            assert_eq!(wd, [0u32; 8]);

            // WaitSynchronization with stood-only handles must not pass 0 handles to kernel wait
            let handles = [0x4000_0001u32, 0x4000_0002u32];
            regs = [0u64; 20];
            regs[1] = handles.as_ptr() as usize as u64;
            regs[2] = handles.len() as u64;
            regs[3] = 0; // non-blocking poll
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::WAIT_SYNCHRONIZATION), 1);
            assert_eq!(regs[0], u64::from(RESULT_TIMED_OUT));

            regs[1] = handles.as_ptr() as usize as u64;
            regs[2] = handles.len() as u64;
            regs[3] = u64::MAX; // infinite wait
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::WAIT_SYNCHRONIZATION), 1);
            assert_eq!(regs[0], 0);
            assert_eq!(regs[1], 0);

            // Unity GC SVCs log first hit via SVC_COUNTS. SetThreadActivity goes through the watchdog's gate (the
            // host stub of the kernel call answers 1); so does GetThreadContext3, which Kanso makes itself to report
            // the game's sp for a thread on a Kanso stack (`gc_context`).
            regs = [0u64; 20];
            assert_eq!(svc_name_cstr(svc_id::SET_THREAD_ACTIVITY), c"SetThreadActivity");
            assert_eq!(svc_name_cstr(svc_id::GET_THREAD_CONTEXT3), c"GetThreadContext3");
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::SET_THREAD_ACTIVITY), 1);
            assert_eq!(regs[0], 1);
            regs = [0u64; 20];
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::GET_THREAD_CONTEXT3), 1);
            assert_eq!(regs[0], 1);
            assert_eq!(SVC_COUNTS.count(svc_id::SET_THREAD_ACTIVITY), 1);
            assert_eq!(SVC_COUNTS.count(svc_id::GET_THREAD_CONTEXT3), 1);

            // An unknown SVC (GetResourceLimitLimitValue) is not given to the kernel on Switch 2: the game
            // gets NotImplemented, and the refusal is logged once.
            regs = [0u64; 20];
            regs[0] = 0x1234;
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), 0x30), 1);
            assert_eq!(regs[0], u64::from(svc_table::RESULT_NOT_IMPLEMENTED));
            assert!(!SVC_REFUSED.first(0x30));
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), 0x30), 1);
            assert_eq!(regs[0], u64::from(svc_table::RESULT_NOT_IMPLEMENTED));

            // SignalEvent on a kernel handle goes to the kernel: a service can give the game a writable kernel
            // event (Mario Kart World, applet command 204; refused, the game aborted, run 2026-12-08-mkw2).
            regs = [0u64; 20];
            regs[0] = 0x1234;
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::SIGNAL_EVENT), 0);
            assert_eq!(regs[0], 0x1234);

            // A call that games made in runs still goes to the kernel (CancelSynchronization has no arm).
            regs = [0u64; 20];
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::CANCEL_SYNCHRONIZATION), 0);
            // ResetSignal and ClearEvent on a kernel handle go to the kernel.
            regs[0] = 0x1234;
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::RESET_SIGNAL), 0);
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::CLEAR_EVENT), 0);
            assert_eq!(regs[0], 0x1234);
        }
    }

    #[test]
    fn wait_synchronization_stood_only_handles_timeout_and_infinite_wait() {
        assert_eq!(wait_stood_only_outcome(0, 2), (RESULT_TIMED_OUT, u64::MAX, 0));
        assert_eq!(wait_stood_only_outcome(5_000, 1), (RESULT_TIMED_OUT, u64::MAX, 5_000));
        assert_eq!(wait_stood_only_outcome(50_000_000, 1), (RESULT_TIMED_OUT, u64::MAX, 10_000_000));
        assert_eq!(wait_stood_only_outcome(u64::MAX, 3), (0, 3, 1_000_000));
    }

    #[test]
    fn get_info_reports_set_program_bytes_without_inflating_used_memory() {
        unsafe {
            let uid = AccountUid { uid: [0x11, 0x22] };
            let max = 0x4000_0000u64;
            kanso_svc_init(true, 0x8000_0000, 0x1000_0000, max, max, c"1.0.0".as_ptr(), &uid);
            kanso_svc_set_program_bytes(96u64 << 20);

            let mut regs = [0u64; 20];
            regs[1] = 6;
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::GET_INFO), 1);
            assert_eq!(regs[0], 0);
            let total = regs[1];
            assert_eq!(total, (96u64 << 20) + max);

            regs = [0u64; 20];
            regs[1] = 7;
            assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::GET_INFO), 1);
            assert_eq!(regs[0], 0);
            let used = regs[1];
            assert_eq!(used, 96u64 << 20);
            assert_eq!(total - used, max);

            kanso_svc_set_program_bytes(0);
        }
    }

    #[test]
    fn s2_full_process_total_defers_host_gap_until_set_heap_size() {
        unsafe {
            let uid = AccountUid { uid: [0x11, 0x22] };
            let mib = 1u64 << 20;
            let (game_max, told_max) = (8778 * mib, 9024 * mib);
            kanso_svc_init(true, 0x8000_0000, 226 * mib, game_max, told_max, c"1.0.0".as_ptr(), &uid);
            kanso_svc_set_program_bytes(96 * mib);
            kanso_svc_set_s2_full_process_total(true);

            let query = |typ: u64| -> u64 {
                let mut regs = [0u64; 20];
                regs[1] = typ;
                assert_eq!(kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::GET_INFO), 1);
                assert_eq!(regs[0], 0);
                regs[1]
            };

            // Pre-SetHeapSize: even after an early SDK MapPhysicalMemory(0x1000), host gap is deferred.
            GAME_PHYS_MAPPED.store(0x1000, Ordering::Release);
            assert_eq!(query(6), 9120 * mib);
            assert_eq!(query(7), 96 * mib + 0x1000);
            assert_eq!(query(21), 9120 * mib);
            assert_eq!(query(22), 96 * mib + 0x1000);

            // Post-SetHeapSize(6222 MiB): host gap (9024 - 8778 = 246 MiB) now counts in used.
            GAME_PHYS_MAPPED.store(0, Ordering::Release);
            GAME_HEAP_NOW.store(6222 * mib, Ordering::Release);
            assert_eq!(query(6), 9120 * mib);
            assert_eq!(query(7), (96 + 6222 + 246) * mib);
            assert_eq!(query(6) - query(7), 2556 * mib);

            GAME_HEAP_NOW.store(0, Ordering::Release);
            GAME_PHYS_MAPPED.store(0, Ordering::Release);
            kanso_svc_set_s2_full_process_total(false);
            kanso_svc_set_program_bytes(0);
        }
    }
}
