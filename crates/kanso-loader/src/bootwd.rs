//! Boot watchdog: from the hand-off to the game until its first presented frame.
//!
//! A game that stops before its first frame leaves no trace in the log: its
//! remaining calls are quiet SVCs (waits, locks, sleeps) or file reads through
//! the FS shims, and a crash takes the process down without an exception
//! reaching the loader (exceptions go to the process entry, not to the NRO).
//! This thread samples every game thread every 2 ms for the first 3 s, then
//! every 100 ms until 15 s, and logs each change of position, each thread that
//! went away and every new file opened;
//! after that it logs, every 2 s, how far the boot is (file reads,
//! the last file opened, the watchdog SVC counters) and, when no file data
//! moved, where every game thread is: each thread is paused for one
//! `GetThreadContext3`, resumed, and its pc, lr and frame chain are logged as
//! `module+offset`. It stops at the first frame or after `MAX_TICKS`.

pub mod dense;
pub mod frozen;
pub mod gate;
pub mod rawfile;

use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, svcSleepThread, threadCreate, threadStart, Thread,
};
use crate::prof::{get_last_open, PROF_FS_BYTES, PROF_FS_CALLS, PROF_LOCK_WAITS};
use crate::shims::core::{log_rust, log_rust_nosync};
use crate::svc::{format_backtrace, kanso_svc_get_watchdog_counts};

pub(super) const MAX_THREADS: usize = 128;
/// `last_pc` marker for a thread that can no longer be paused.
const GONE: u64 = u64::MAX - 1;
const TICK_NS: i64 = 2_000_000_000;
const MAX_TICKS: u32 = 150;
const SAMPLE_EVERY: u32 = 3;
/// Burst: every 2 ms for the first 3 s, then every 100 ms until 15 s.
const BURST_MS: u32 = 2;
const BURST_STEPS: u32 = 1500;
const FAST_MS: u32 = 100;
const FAST_STEPS: u32 = 120;

pub(super) static THREADS: [AtomicU32; MAX_THREADS] = [const { AtomicU32::new(0) }; MAX_THREADS];
pub(super) static N_THREADS: AtomicUsize = AtomicUsize::new(0);

/// libnx `threadCreate` takes caller stack memory only when it is page-aligned (else `BadInput`).
#[repr(C, align(4096))]
struct Stack([u8; 0x10000]);
static mut WD_STACK: Stack = Stack([0; 0x10000]);
static mut WD_THREAD: core::mem::MaybeUninit<Thread> = core::mem::MaybeUninit::zeroed();
static mut HB_STACK: Stack = Stack([0; 0x10000]);
static mut HB_THREAD: core::mem::MaybeUninit<Thread> = core::mem::MaybeUninit::zeroed();

/// `svcGetInfo` type for the time a thread has run (handle: the thread, sub-id -1: on all cores), in system ticks.
const INFO_THREAD_TICK_COUNT: u32 = 25;

/// Horizon `ThreadContext` (`svcGetThreadContext3`), 0x320 bytes.
#[repr(C)]
pub(crate) struct ThreadContext {
    x: [u64; 29],
    fp: u64,
    lr: u64,
    pub(crate) sp: u64,
    pc: u64,
    psr: u32,
    _pad: u32,
    v: [u128; 32],
    fpcr: u32,
    fpsr: u32,
    tpidr: u64,
}
const _: () = assert!(core::mem::size_of::<ThreadContext>() == 0x320);

/// Records a game thread handle for sampling (the main thread and every `CreateThread`).
pub fn register_thread(handle: u32) {
    if handle == 0 {
        return;
    }
    let i = N_THREADS.fetch_add(1, Ordering::AcqRel);
    if i < MAX_THREADS {
        THREADS[i].store(handle, Ordering::Release);
    }
}

/// Removes a closed thread handle so the watchdog does not sample or log stale handles.
pub fn unregister_thread(handle: u32) {
    if handle == 0 {
        return;
    }
    let n = N_THREADS.load(Ordering::Acquire).min(MAX_THREADS);
    for slot in &THREADS[..n] {
        let _ = slot.compare_exchange(handle, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

static STACK_WALK_READERS: AtomicU32 = AtomicU32::new(0);
static UNMAP_WRITERS: AtomicU32 = AtomicU32::new(0);

/// Reader guard blocking `svcUnmapMemory` while a thread's context/stack is inspected.
///
/// Must always be acquired BEFORE pausing any target thread so `enter_stack_walk` never waits for
/// a paused thread stuck inside `with_unmap_barrier`.
pub(crate) struct StackWalkGuard;

impl Drop for StackWalkGuard {
    fn drop(&mut self) {
        STACK_WALK_READERS.fetch_sub(1, Ordering::Release);
    }
}

struct UnmapWriterGuard;

impl Drop for UnmapWriterGuard {
    fn drop(&mut self) {
        UNMAP_WRITERS.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) fn enter_stack_walk() -> StackWalkGuard {
    loop {
        while UNMAP_WRITERS.load(Ordering::Acquire) != 0 {
            unsafe { svcSleepThread(50_000) };
        }
        STACK_WALK_READERS.fetch_add(1, Ordering::SeqCst);
        if UNMAP_WRITERS.load(Ordering::SeqCst) == 0 {
            return StackWalkGuard;
        }
        STACK_WALK_READERS.fetch_sub(1, Ordering::Release);
    }
}

/// Delays `svcUnmapMemory` until any active stack walk completes, preventing unmapped-stack reads.
pub(crate) fn with_unmap_barrier<T>(f: impl FnOnce() -> T) -> T {
    UNMAP_WRITERS.fetch_add(1, Ordering::SeqCst);
    let _guard = UnmapWriterGuard;
    while STACK_WALK_READERS.load(Ordering::SeqCst) != 0 {
        unsafe { svcSleepThread(50_000) };
    }
    f()
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) unsafe fn set_thread_activity(handle: u32, paused: bool) -> u32 {
    let rc: u64;
    core::arch::asm!("svc 0x32", inout("x0") u64::from(handle) => rc, in("x1") u64::from(paused),
        clobber_abi("C"));
    rc as u32
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) unsafe fn get_thread_context3(out: *mut ThreadContext, handle: u32) -> u32 {
    let rc: u64;
    core::arch::asm!("svc 0x33", inout("x0") out as u64 => rc, in("x1") u64::from(handle),
        clobber_abi("C"));
    rc as u32
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub(crate) unsafe fn set_thread_activity(_handle: u32, _paused: bool) -> u32 {
    1
}

/// Waits until the game holds no thread paused and starts the watchdog's section ([`gate`]).
fn pause_section() -> gate::WatchdogSection {
    let freq = arm_get_system_tick_freq().max(1);
    gate::WatchdogSection::enter(
        || arm_get_system_tick() * 1000 / freq,
        || unsafe {
            svcSleepThread(50_000);
        },
    )
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub(crate) unsafe fn get_thread_context3(_out: *mut ThreadContext, _handle: u32) -> u32 {
    1
}

/// The handle of the game's main thread, for the dense phase.
static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);

/// The kernel handle of the game's main thread (0 before the boot watchdog started).
pub(crate) fn main_thread_handle() -> u32 {
    MAIN_THREAD.load(Ordering::Acquire)
}

/// Starts the watchdog thread. Called once, right before the hand-off to the game.
///
/// # Safety
/// Must be called once, from the loader's main thread, before `nn::init::Start`.
pub unsafe fn start(main_thread: u32) {
    register_thread(main_thread);
    MAIN_THREAD.store(main_thread, Ordering::Release);
    dense::arm_from_file();
    frozen::arm_from_file();
    let thr = (&raw mut WD_THREAD).cast::<Thread>();
    let stk = (&raw mut WD_STACK).cast::<c_void>();
    // The game's NPDM bounds the kernel priorities (Switch 1 apps: 0x1C..0x3B); take the highest allowed.
    let mut rc = 1;
    let mut prio = 0;
    for p in [0x1C, 0x2C, 0x3B] {
        prio = p;
        rc = threadCreate(thr, run, core::ptr::null_mut(), stk, 0x10000, p, -2);
        if rc == 0 {
            rc = threadStart(thr);
            break;
        }
    }
    let wd_cores = if rc == 0 { allow_all_cores(thr) } else { 0 };
    log_rust(format_args!(
        "[boot-wd] start rc=0x{rc:x} prio=0x{prio:x} main=0x{main_thread:x} cores_rc=0x{wd_cores:x}"
    ));
    let hb = (&raw mut HB_THREAD).cast::<Thread>();
    let hb_stk = (&raw mut HB_STACK).cast::<c_void>();
    let mut hb_rc = threadCreate(hb, heartbeat, core::ptr::null_mut(), hb_stk, 0x10000, prio, -2);
    if hb_rc == 0 {
        hb_rc = threadStart(hb);
    }
    let hb_cores = if hb_rc == 0 { allow_all_cores(hb) } else { 0 };
    log_rust(format_args!("[hb] start rc=0x{hb_rc:x} cores_rc=0x{hb_cores:x}"));
}

/// Kernel value for "keep the thread's ideal core" in `svcSetThreadCoreMask`.
const IDEAL_CORE_NO_UPDATE: i32 = -3;

/// Lets a loader thread run on every core the process may use; its ideal core stays the same.
///
/// A libnx thread runs on the process's default core only. Horizon does not preempt a thread for another
/// one of the same priority, so a game thread that spins on that core at the same priority would starve
/// the watchdog, the heartbeat and the test deadline. With the wider mask an idle core takes the thread.
/// Returns the kernel result code.
///
/// # Safety
/// `t` is a thread that `threadCreate` made.
pub unsafe fn allow_all_cores(t: *const Thread) -> u32 {
    use crate::ffi_switch::{svcGetInfo, svcSetThreadCoreMask, CUR_PROCESS_HANDLE, INFO_TYPE_CORE_MASK};
    let mut mask = 0u64;
    let rc = svcGetInfo(&mut mask, INFO_TYPE_CORE_MASK, CUR_PROCESS_HANDLE, 0);
    if rc != 0 {
        return rc;
    }
    // libnx `Thread`: the kernel handle is the first field.
    let handle = (*t).raw[0] as u32;
    svcSetThreadCoreMask(handle, IDEAL_CORE_NO_UPDATE, mask as u32)
}

unsafe extern "C" fn run(_arg: *mut c_void) {
    // Fast phase: a game that dies early takes the whole process down within milliseconds,
    // and the exception never reaches the loader. Dense sampling leaves the last known
    // position of every thread in the log; only changes are written.
    let mut last_pc = [0u64; MAX_THREADS];
    let mut last_open = [0u8; 96];
    // Times are real milliseconds since the hand-off: logging slows the loop down.
    let (t0, freq) = (arm_get_system_tick(), arm_get_system_tick_freq().max(1));
    let mut last_stage = 0u32;
    for step in 1..=BURST_STEPS + FAST_STEPS {
        let dt = if step <= BURST_STEPS { BURST_MS } else { FAST_MS };
        if dense::due() {
            dense::run(MAIN_THREAD.load(Ordering::Acquire));
        }
        svcSleepThread(i64::from(dt) * 1_000_000);
        let t_ms = ((arm_get_system_tick() - t0) * 1000 / freq) as u32;
        exc_stage_check(t_ms, &mut last_stage);
        if crate::ovk_vk::present::present_count() > 0 || crate::ovk_vk::pass_present::pass_present_count() > 0 {
            log_rust(format_args!("[boot-wd] first frame after {t_ms}ms, stopping"));
            dense::run_when_due(MAIN_THREAD.load(Ordering::Acquire));
            frozen::watch_if_armed();
            return;
        }
        let mut lo = [0u8; 96];
        get_last_open(&mut lo);
        if lo != last_open {
            last_open = lo;
            let n = lo.iter().position(|&x| x == 0).unwrap_or(0);
            log_rust(format_args!(
                "[boot-wd] {}ms open {} fs={}/{}KB",
                t_ms,
                core::str::from_utf8(&lo[..n]).unwrap_or("?"),
                PROF_FS_CALLS.load(Ordering::Relaxed),
                PROF_FS_BYTES.load(Ordering::Relaxed) >> 10
            ));
        }
        sample_threads(t_ms, &mut last_pc);
    }

    let (mut fs_calls, mut fs_bytes, mut locks) = (0u64, 0u64, 0u64);
    let mut svc_prev = [0u32; 8];
    for tick in 1..=MAX_TICKS {
        svcSleepThread(TICK_NS);
        exc_stage_check(tick * 2000, &mut last_stage);
        if crate::ovk_vk::present::present_count() > 0 || crate::ovk_vk::pass_present::pass_present_count() > 0 {
            log_rust(format_args!("[boot-wd] first frame, stopping"));
            dense::run_when_due(MAIN_THREAD.load(Ordering::Acquire));
            frozen::watch_if_armed();
            return;
        }
        let c = PROF_FS_CALLS.load(Ordering::Relaxed);
        let b = PROF_FS_BYTES.load(Ordering::Relaxed);
        let l = PROF_LOCK_WAITS.load(Ordering::Relaxed);
        let mut svc = [0u32; 8];
        kanso_svc_get_watchdog_counts(svc.as_mut_ptr());
        let d = |i: usize| svc[i].wrapping_sub(svc_prev[i]);
        let mut lo = [0u8; 96];
        get_last_open(&mut lo);
        let lo_len = lo.iter().position(|&x| x == 0).unwrap_or(0);
        let last = core::str::from_utf8(&lo[..lo_len]).unwrap_or("?");
        let moved = b - fs_bytes;
        log_rust(format_args!(
            "[boot-wd] t=+{}s fs=+{}/+{}KB lk=+{} svc(slp={} pri={} ws={} cs={} al={} au={} ipc={} wk={}) heap_free={}MiB game={}MiB images={}MiB pools={}MiB rust={}MiB recorded={}/{}/{} vtx_old_gpu_data={} gpu_ssbos={} ro_gpu={} ro_evict={} last_open={}",
            tick * 2,
            c - fs_calls,
            moved >> 10,
            l - locks,
            d(0),
            d(1),
            d(2),
            d(3),
            d(4),
            d(5),
            d(6),
            d(7),
            unsafe { crate::ffi_switch::heapGetFreeSize() } >> 20,
            (crate::svc::GAME_HEAP_NOW.load(Ordering::Relaxed) + crate::svc::GAME_PHYS_MAPPED.load(Ordering::Relaxed)) >> 20,
            crate::ovk_vk::mem::image_mem_bytes() >> 20,
            crate::ovk_vk::core::POOL_VK_BYTES.load(Ordering::Relaxed) >> 20,
            rust_heap_mib(),
            crate::ovk_nvn::cmdbuf::RECORDED_MADE.load(Ordering::Relaxed),
            crate::ovk_nvn::cmdbuf::RECORDED_FREED.load(Ordering::Relaxed),
            crate::ovk_nvn::cmdbuf::RECORDED_FINALIZED.load(Ordering::Relaxed),
            crate::ovk_vk::draw::VTX_OLD_GPU_DATA.swap(0, Ordering::Relaxed),
            crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Relaxed),
            crate::ovk_vk::draw::RO_SSBO_GPU_HIT.swap(0, Ordering::Relaxed),
            crate::ovk_vk::draw::RO_SSBO_CPU_EVICT.swap(0, Ordering::Relaxed),
            last
        ));
        (fs_calls, fs_bytes, locks, svc_prev) = (c, b, l, svc);
        if moved == 0 && tick % SAMPLE_EVERY == 0 {
            let mut fresh = [0u64; MAX_THREADS];
            sample_threads(tick * 2000, &mut fresh);
        }
    }
    log_rust(format_args!("[boot-wd] no frame, stopping"));
}

/// Pauses each game thread for one context read and logs it when its pc moved since `last_pc`.
unsafe fn sample_threads(t_ms: u32, last_pc: &mut [u64; MAX_THREADS]) {
    let n = N_THREADS.load(Ordering::Acquire).min(MAX_THREADS);
    for (i, slot) in THREADS[..n].iter().enumerate() {
        let h = slot.load(Ordering::Acquire);
        if h == 0 {
            continue;
        }
        let mut ctx = core::mem::MaybeUninit::<ThreadContext>::zeroed();
        let walk = enter_stack_walk();
        let section = pause_section();
        let rc_p = set_thread_activity(h, true);
        if rc_p != 0 {
            drop(section);
            drop(walk);
            // A thread that has exited (or a closed handle) cannot be paused.
            if last_pc[i] != GONE {
                last_pc[i] = GONE;
                log_rust_nosync(format_args!("[boot-wd] {t_ms}ms thr=0x{h:x} gone rc=0x{rc_p:x}"));
            }
            continue;
        }
        let rc_c = get_thread_context3(ctx.as_mut_ptr(), h);
        if rc_c != 0 {
            let _ = set_thread_activity(h, false);
            drop(section);
            drop(walk);
            if last_pc[i] != u64::MAX {
                last_pc[i] = u64::MAX;
                log_rust_nosync(format_args!("[boot-wd] {t_ms}ms thr=0x{h:x} ctx rc=0x{rc_c:x}"));
            }
            continue;
        }
        let ctx = ctx.assume_init();
        if ctx.pc == last_pc[i] {
            let _ = set_thread_activity(h, false);
            drop(section);
            drop(walk);
            continue;
        }
        last_pc[i] = ctx.pc;
        let mut bt = [0u8; 768];
        format_backtrace(&[ctx.pc, ctx.lr], ctx.fp, &mut bt);
        let _ = set_thread_activity(h, false);
        drop(section);
        drop(walk);
        let len = bt.iter().position(|&x| x == 0).unwrap_or(0);
        log_rust_nosync(format_args!(
            "[boot-wd] {t_ms}ms thr=0x{h:x} x0=0x{:x} x1=0x{:x} sp=0x{:x} bt=[{}]",
            ctx.x[0],
            ctx.x[1],
            ctx.sp,
            core::str::from_utf8(&bt[..len]).unwrap_or("?")
        ));
    }
}

/// Logs the process memory map and writes the process entry module (the first `CodeStatic`
/// image: hbloader's text, rodata and data) to `sdmc:/kanso/hbl.bin`. The kernel delivers every
/// CPU exception to that module's entry point, so its exception path decides whether a crash can
/// ever reach the loader.
///
/// # Safety
/// Reads every readable mapping of the own process; call once, before the hand-off.
pub unsafe fn dump_process_map() {
    use crate::ffi_switch::{close, open, svcQueryMemory, write, MemoryInfo, O_CREAT, O_TRUNC, O_WRONLY};
    const CODE_STATIC: u32 = 3;
    const CODE_MUTABLE: u32 = 4;
    let mut addr = 0u64;
    let mut entry: Option<(u64, u64)> = None;
    let mut entry_open = false;
    for _ in 0..512 {
        let mut mi = MemoryInfo::default();
        let mut pi = 0u32;
        if svcQueryMemory(&mut mi, &mut pi, addr) != 0 || mi.size == 0 {
            break;
        }
        let ty = mi.type_ & 0xFF;
        if ty != 0 {
            log_rust(format_args!(
                "[procmap] 0x{:x}-0x{:x} type=0x{:x} perm={} attr=0x{:x}",
                mi.addr,
                mi.addr + mi.size,
                mi.type_,
                mi.perm,
                mi.attr
            ));
        }
        match (entry, ty) {
            (None, CODE_STATIC) if mi.perm & 4 != 0 => {
                entry = Some((mi.addr, mi.size));
                entry_open = true;
            }
            (Some((a, s)), CODE_STATIC | CODE_MUTABLE) if entry_open && mi.addr == a + s => {
                entry = Some((a, s + mi.size));
            }
            _ => entry_open = false,
        }
        let next = mi.addr.wrapping_add(mi.size);
        if next <= addr {
            break;
        }
        addr = next;
    }
    let Some((base, size)) = entry else {
        return;
    };
    let fd = open(c"sdmc:/kanso/hbl.bin".as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
    if fd < 0 {
        return;
    }
    // Unreadable pages (guards) are written as zeros so file offsets stay image offsets.
    static ZERO: [u8; 0x1000] = [0; 0x1000];
    let mut off = 0u64;
    let mut written = 0u64;
    while off < size {
        let mut mi = MemoryInfo::default();
        let mut pi = 0u32;
        if svcQueryMemory(&mut mi, &mut pi, base + off) != 0 {
            break;
        }
        let end = (mi.addr + mi.size).min(base + size);
        let len = (end - (base + off)) as usize;
        if mi.perm & 1 != 0 {
            let _ = write(fd, (base + off) as *const c_void, len);
            written += len as u64;
        } else {
            for _ in 0..len.div_ceil(ZERO.len()) {
                let _ = write(fd, ZERO.as_ptr().cast(), ZERO.len());
            }
        }
        off += len as u64;
    }
    close(fd);
    log_rust(format_args!("[procmap] entry module 0x{base:x}+0x{size:x}: {written} bytes -> sdmc:/kanso/hbl.bin"));
}

/// Heartbeat ticks (`4 Hz`) between `sdmc:/kanso/thread_dump` dumps; `0` when disabled.
static THREAD_DUMP_TICKS: AtomicU32 = AtomicU32::new(0);

/// Parses optional interval seconds from `sdmc:/kanso/thread_dump`, clamping non-zero values to `5..=300`
/// and defaulting to `30` when empty or invalid.
fn parse_thread_dump_secs(bytes: &[u8]) -> u32 {
    let Ok(s) = core::str::from_utf8(bytes) else {
        return 30;
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return 30;
    }
    match trimmed.parse::<u32>() {
        Ok(0) | Err(_) => 30,
        Ok(secs) => secs.clamp(5, 300),
    }
}

/// Reads `sdmc:/kanso/thread_dump` once at boot: `0` when missing, else heartbeat ticks (`secs * 4`).
unsafe fn read_thread_dump_ticks() -> u32 {
    if !crate::nso_loader::file_exists_non_dir("sdmc:/kanso/thread_dump") {
        return 0;
    }
    let mut buf = [0u8; 32];
    let mut got = 0usize;
    let fd = crate::ffi_switch::open(c"sdmc:/kanso/thread_dump".as_ptr().cast(), crate::ffi_switch::O_RDONLY, 0u32);
    if fd >= 0 {
        let r = crate::ffi_switch::read(fd, buf.as_mut_ptr().cast(), buf.len());
        if r > 0 {
            got = (r as usize).min(buf.len());
        }
        let _ = crate::ffi_switch::close(fd);
    }
    parse_thread_dump_secs(&buf[..got]) * 4
}

/// Logs every registered game thread's position (fsync'd), resuming each one afterwards.
/// Used by the crash report; the faulting thread itself cannot be paused and is skipped.
pub fn log_all_threads(tag: &str, sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
    let n = N_THREADS.load(Ordering::Acquire).min(MAX_THREADS);
    for slot in &THREADS[..n] {
        let h = slot.load(Ordering::Acquire);
        if h == 0 {
            continue;
        }
        unsafe {
            let walk = enter_stack_walk();
            let section = pause_section();
            if set_thread_activity(h, true) != 0 {
                continue;
            }
            let mut ctx = core::mem::MaybeUninit::<ThreadContext>::zeroed();
            let rc = get_thread_context3(ctx.as_mut_ptr(), h);
            let mut bt = [0u8; 768];
            let mut sp = 0u64;
            let mut fp = 0u64;
            if rc == 0 {
                let c = ctx.assume_init();
                sp = c.sp;
                fp = c.fp;
                format_backtrace(&[c.pc, c.lr], fp, &mut bt);
            }
            let _ = set_thread_activity(h, false);
            drop(section);
            drop(walk);
            if rc != 0 {
                continue;
            }
            let len = bt.iter().position(|&x| x == 0).unwrap_or(0);
            sink(format_args!(
                "[{tag}] thr=0x{h:x} sp=0x{sp:x} bt=[{}]",
                core::str::from_utf8(&bt[..len]).unwrap_or("?")
            ));
            crate::svc::wait_trace::describe(h, fp, sink);
        }
    }
}

/// Logs progress of an exception through the crash path (see `exc::stage`).
fn exc_stage_check(t_ms: u32, last: &mut u32) {
    let s = crate::exc::stage();
    if s != *last {
        *last = s;
        log_rust(format_args!("[boot-wd] {t_ms}ms exc stage={s}"));
    }
}

/// Lock-free heartbeat for two minutes: one line every 250 ms, written past the shim lock, with
/// the lock's owner, the present count and the time. If the normal log stops while these lines
/// go on, a thread holds the shim lock (the owner names it); if they stop too, the process died.
/// How often the heartbeat thread writes the title's record files once the measurement is over.
const RECORD_EVERY_NS: i64 = 5_000_000_000;

/// Highest number of own SVC stacks seen in use, and the fallback count last logged.
static OWN_MAX_USED: AtomicUsize = AtomicUsize::new(0);
static OWN_FALLBACKS_LOGGED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Logs the use of the 32 own SVC stacks when it reaches a new high or when calls ran on the caller's stack
/// because all were taken (`kanso_own_fallbacks`): such a call runs Kanso's dispatch on a game thread's stack,
/// which may be too small for it (a data abort with no report; Super Smash Bros. Ultimate, 2026-12-12).
fn log_own_stacks() {
    use crate::svc::entry_asm::{kanso_own_fallbacks, kanso_own_used};
    // SAFETY: plain reads of bytes and a word that the SVC entry changes atomically.
    let (used, fallbacks) = unsafe {
        let slots = &*core::ptr::addr_of!(kanso_own_used);
        let used = slots.iter().filter(|b| core::ptr::read_volatile(*b) != 0).count();
        (used, core::ptr::read_volatile(core::ptr::addr_of!(kanso_own_fallbacks)))
    };
    let prev = OWN_MAX_USED.fetch_max(used, Ordering::Relaxed);
    let max = prev.max(used);
    let new_high = used > prev && used >= 8;
    let before = OWN_FALLBACKS_LOGGED.swap(fallbacks, Ordering::Relaxed);
    if fallbacks != before || new_high {
        crate::shims::core::log_raw(format_args!(
            "[own] SVC stacks in use now={used} of 32, highest={max}; calls on the caller's stack so far={fallbacks}"
        ));
    }
}

unsafe extern "C" fn heartbeat(_arg: *mut c_void) {
    let (mut held_by, mut held_ticks, mut dumps) = (0usize, 0u32, 0u32);
    let mut hook_lost = false;
    let (t0, freq) = (arm_get_system_tick(), arm_get_system_tick_freq().max(1));
    // Two minutes of measurement; in test mode until the test ends, and after two minutes one line per 2 s.
    for tick in 0u32.. {
        if tick >= 480 && !crate::autotest::active() {
            // A normal run after two minutes: no more measurement and no log lines. The thread only keeps the
            // title's record files current (shader gaps, pipeline cache), which a bug report reads.
            svcSleepThread(RECORD_EVERY_NS);
            let _ = crate::ovk_vk::pipe_record::snapshot();
            continue;
        }
        svcSleepThread(250_000_000);
        // Test mode: the first-frame and end lines, and the result write when the test ends.
        crate::autotest::on_heartbeat();
        crate::movie_trace::flush();
        // Unreadable game memory that the read guard kept from Kanso's reads (`sdmc:/kanso/guard_reads`).
        crate::ovk_nvn::read_guard::log_new(&mut |a| crate::shims::core::log_raw(a));
        log_own_stacks();
        // The crash hook: once, when its slot no longer names the crash entry.
        if let Some((now, ok)) = crate::exc::hook_check() {
            if !ok && !hook_lost {
                hook_lost = true;
                crate::shims::core::log_raw(format_args!(
                    "[exc] the crash hook slot 0x{:x} was overwritten: it holds 0x{now:x}; a fault now ends the process without a report",
                    crate::exc::HOOK_SLOT.load(Ordering::Relaxed)
                ));
            }
        }
        // Flag file `sdmc:/kanso/thread_dump` (a measurement): periodic dump of each game thread's location,
        // defaulting to every 30 s (or an integer second interval `5..=300` stored in the file).
        if tick == 0 {
            let ticks = read_thread_dump_ticks();
            THREAD_DUMP_TICKS.store(ticks, Ordering::Relaxed);
            if ticks > 0 {
                crate::svc::wait_trace::enable();
            }
        }
        let td_ticks = THREAD_DUMP_TICKS.load(Ordering::Relaxed);
        if td_ticks > 0 && tick % td_ticks == td_ticks - 1 {
            let mut svc = [0u32; 8];
            kanso_svc_get_watchdog_counts(svc.as_mut_ptr());
            crate::shims::core::log_raw(format_args!(
                "[hb] thread dump at {}s (sdmc:/kanso/thread_dump) vsync_signals={} svc slp={} pri={} ws={} cs={} al={} au={} ipc={} wk={}",
                (tick + 1) / 4,
                crate::ovk_nvn::dispatch::vsync_signals(),
                svc[0], svc[1], svc[2], svc[3], svc[4], svc[5], svc[6], svc[7]
            ));
            log_all_threads("dump", &mut |a| crate::shims::core::log_raw(a));
            crate::movie_trace::summary(&mut |a| crate::shims::core::log_raw(a));
        }
        // Every 5 s: the title's record files. Never waits for the shim lock (`Busy` = next time).
        if tick % 20 == 19 {
            let _ = crate::ovk_vk::pipe_record::snapshot();
        }
        let t_ms = (arm_get_system_tick() - t0) * 1000 / freq;
        let (owner, depth) = crate::shims::core::shim_lock_state();
        if owner != 0 && owner == held_by {
            held_ticks += 1;
        } else {
            held_by = owner;
            held_ticks = 0;
        }
        // A dump after 1 s, 3 s, 7 s and 15 s of one hold: one sample cannot tell a loop from slow progress, and
        // several samples of the same hold can.
        if held_ticks >= 4
            && (held_ticks / 4 + 1).is_power_of_two()
            && held_ticks % 4 == 0
            && dumps < 12
            && crate::ovk_vk::present::present_count() > 0
        {
            dumps += 1;
            crate::shims::core::log_raw(format_args!(
                "[hb] shim lock held by 0x{owner:x} for {}s: thread dump",
                held_ticks / 4
            ));
            dump_threads_raw();
            crate::svc::log_svc_counts_raw();
            crate::svc::arb_trace::report(&mut |a| crate::shims::core::log_raw(a));
            crate::prio_boost::report(&mut |a| crate::shims::core::log_raw(a));
            match crate::ovk_nvn::NVN_TABLES.holder() {
                Some((at, tls)) => crate::shims::core::log_raw(format_args!(
                    "[hb] NVN_TABLES held by tls=0x{tls:x}, taken at {}:{}",
                    at.file(),
                    at.line()
                )),
                None if crate::ovk_nvn::NVN_TABLES.is_locked() => {
                    crate::shims::core::log_raw(format_args!("[hb] NVN_TABLES held, holder not noted yet"))
                }
                None => crate::shims::core::log_raw(format_args!("[hb] NVN_TABLES is free")),
            }
            let mut waiters = [crate::shims::core::LockWaiter::default(); crate::shims::core::WAITER_SLOTS];
            let n = crate::shims::core::shim_lock_waiters(&mut waiters);
            for w in &waiters[..n] {
                let mut code = [0u64; STACK_CODE];
                let k = code_addresses_on_stack(w.sp as u64, &mut code);
                crate::shims::core::log_raw(format_args!(
                    "[hb] waits for the shim lock: tls=0x{:x} at=0x{:x} sp=0x{:x} code on stack={:x?}",
                    w.tls,
                    w.at,
                    w.sp,
                    &code[..k]
                ));
            }
        }
        // A window of 256 MiB of uploads is written now: in Smash the 150 MiB per frame before a crash came after the
        // last perf line (upload_stats).
        if crate::ovk_vk::upload_stats::STATS.due() {
            crate::ovk_vk::upload_stats::STATS
                .report_and_reset(crate::ovk_vk::progress::now_ms(), &mut |a| crate::shims::core::log_raw(a));
            crate::ovk_vk::progress::log_memory(&mut |a| crate::shims::core::log_raw(a));
        }
        if tick >= 480 && tick % 8 != 0 {
            continue;
        }
        let waits = crate::shims::core::shim_lock_waits();
        crate::shims::core::log_raw(format_args!(
            "[hb] {t_ms}ms shim_owner=0x{owner:x} depth={depth} presents={} waits={} wait_ms={} waiting={} | {}",
            crate::ovk_vk::total_presents(),
            waits.0,
            waits.1 * 1000 / freq,
            waits.2,
            crate::ovk_vk::progress::snapshot()
        ));
        // Every 5 s: the thread tag counters. `unknown`, `full`, `tid_fail` and `closed_active` stay 0 in a
        // sound run; `slow` grows only when threads are created or closed.
        if tick % 20 == 19 {
            let t = crate::shims::thread_tags::stats();
            crate::shims::core::log_raw(format_args!(
                "[hb] tags main_mode={} threads={} created={} slow={} unknown={} full={} tid_fail={} closed_active={} closed_alive={}",
                u8::from(t.tag_main_mode),
                t.registered,
                t.created,
                t.slow_lookups,
                t.unknown_entries,
                t.registry_full,
                t.tid_failures,
                t.closed_active,
                crate::shims::thread_tags::closed_alive()
            ));
            // How threads waited for the shim lock. `kernel_err` stays 0 in a sound run; `naps` grows only
            // while the owner has no handle in the word (`spin=1`, or a thread that is not known).
            let (lock, word) = crate::shims::core::shim_lock_kernel_stats();
            crate::shims::core::log_raw(format_args!(
                "[hb] lock spin={} kernel_waits={} naps={} kernel_err={} word=0x{word:x}",
                u8::from(lock.spin_only),
                lock.kernel_waits,
                lock.naps,
                lock.kernel_errors
            ));
        }
    }
}

/// Reads one u64 of this process, only when the page is mapped readable (a bad frame pointer
/// must not fault the dump).
pub(super) unsafe fn read_u64_checked(addr: u64) -> Option<u64> {
    use crate::ffi_switch::{svcQueryMemory, MemoryInfo};
    if addr == 0 || addr & 7 != 0 {
        return None;
    }
    let mut mi = MemoryInfo::default();
    let mut pi = 0u32;
    if svcQueryMemory(&mut mi, &mut pi, addr) != 0 || mi.perm & 1 == 0 || addr + 8 > mi.addr + mi.size {
        return None;
    }
    Some(core::ptr::read_volatile(addr as *const u64))
}

/// The permission bit of `svcQueryMemory` for memory that can run.
const EXECUTE: u32 = 4;
/// How many code addresses one stack scan gives.
const STACK_CODE: usize = 16;

/// Whether an address is in memory that can run. `seen` keeps the area of the last address that was asked for,
/// so that a run of addresses in one module costs one system call.
unsafe fn is_code(addr: u64, seen: &mut crate::ffi_switch::MemoryInfo) -> bool {
    use crate::ffi_switch::{svcQueryMemory, MemoryInfo};
    if addr < 0x10_0000 || addr & 3 != 0 {
        return false;
    }
    if seen.size == 0 || addr < seen.addr || addr >= seen.addr + seen.size {
        let mut pi = 0u32;
        if svcQueryMemory(seen, &mut pi, addr) != 0 {
            *seen = MemoryInfo::default();
            return false;
        }
    }
    seen.perm & EXECUTE != 0
}

/// The words on a stack that point into code, lowest address first: the return addresses of the callers (and
/// now and then an old one that a later call did not overwrite). For a thread whose code has no frame pointers.
///
/// Reads up to 1024 words from `sp`, inside the one memory area `sp` is in. That is more than the largest frame
/// of the loader (the logger keeps a 1024-byte buffer), so the scan gets past it to the caller.
unsafe fn code_addresses_on_stack(sp: u64, out: &mut [u64; STACK_CODE]) -> usize {
    use crate::ffi_switch::{svcQueryMemory, MemoryInfo};
    const WORDS: u64 = 1024;
    if sp == 0 || sp & 7 != 0 {
        return 0;
    }
    let mut stack = MemoryInfo::default();
    let mut pi = 0u32;
    if svcQueryMemory(&mut stack, &mut pi, sp) != 0 || stack.perm & 1 == 0 {
        return 0;
    }
    let end = (sp + WORDS * 8).min(stack.addr + stack.size);
    let mut seen = MemoryInfo::default();
    let mut n = 0;
    let mut at = sp;
    while at + 8 <= end && n < out.len() {
        let word = core::ptr::read_volatile(at as *const u64);
        at += 8;
        if is_code(word, &mut seen) {
            out[n] = word;
            n += 1;
        }
    }
    n
}

/// Reads four bytes when the address is mapped and readable.
unsafe fn read_u32_checked(addr: u64) -> Option<u32> {
    use crate::ffi_switch::{svcQueryMemory, MemoryInfo};
    if addr == 0 || addr & 3 != 0 {
        return None;
    }
    let mut mi = MemoryInfo::default();
    let mut pi = 0u32;
    if svcQueryMemory(&mut mi, &mut pi, addr) != 0 || mi.perm & 1 == 0 || addr + 4 > mi.addr + mi.size {
        return None;
    }
    Some(core::ptr::read_volatile(addr as *const u32))
}

/// Pauses a thread, reads its registers and lets it run again. `None` when the handle is not a thread that can
/// be paused (gone, not a thread, or the calling thread).
unsafe fn sample_thread(h: u32) -> Option<ThreadContext> {
    let mut ctx = core::mem::MaybeUninit::<ThreadContext>::zeroed();
    let _section = pause_section();
    if set_thread_activity(h, true) != 0 {
        return None;
    }
    let rc = get_thread_context3(ctx.as_mut_ptr(), h);
    let _ = set_thread_activity(h, false);
    (rc == 0).then(|| ctx.assume_init())
}

/// The return addresses on a sampled thread's stack, innermost first, as far as the frame-pointer chain goes.
///
/// The loader has no frame pointers and uses x29 like any other register, so the chain ends at the first word
/// that is not a code address: a thread that sits in loader code gets an empty chain here, and the caller scans
/// its stack.
/// A return address as saved on the stack, without its pointer authentication code. Games built with PAC
/// (`pacibsp`/`retab`, Super Mario Bros. Wonder) sign the return address in the high bits; without this the walk
/// stops at the first game frame (run 2026-12-09-smbw4: `ret=[]` for every sample in game code).
pub(crate) const fn return_address(saved: u64) -> u64 {
    kanso_svc::mask_addr_39(saved)
}

unsafe fn frame_chain(ctx: &ThreadContext, frames: &mut [u64; 12]) -> usize {
    let mut seen = crate::ffi_switch::MemoryInfo::default();
    let mut fp = ctx.fp;
    let mut k = 0;
    while k < frames.len() {
        let (Some(next), Some(signed)) = (read_u64_checked(fp), read_u64_checked(fp + 8)) else {
            break;
        };
        let ret = return_address(signed);
        if !is_code(ret, &mut seen) {
            break;
        }
        frames[k] = ret;
        k += 1;
        if next <= fp {
            break;
        }
        fp = next;
    }
    k
}

/// Up to `words.len()` words from a sampled thread's stack.
unsafe fn stack_words(sp: u64, words: &mut [u64]) -> usize {
    let mut w = 0;
    while w < words.len() {
        let Some(word) = read_u64_checked(sp + 8 * w as u64) else {
            break;
        };
        words[w] = word;
        w += 1;
    }
    w
}

/// The CPU time a thread has had so far in milliseconds, -1 when the kernel does not say.
unsafe fn thread_cpu_ms(h: u32) -> i64 {
    let mut cpu_ticks = 0u64;
    if crate::ffi_switch::svcGetInfo(&mut cpu_ticks, INFO_THREAD_TICK_COUNT, h, u64::MAX) == 0 {
        (cpu_ticks.saturating_mul(1000) / arm_get_system_tick_freq().max(1)) as i64
    } else {
        -1
    }
}

/// Priority, preferred core and core mask of a thread; -1 (and mask 0) where the kernel refuses.
unsafe fn thread_sched(h: u32) -> (i32, i32, u64) {
    let mut prio = -1i32;
    if crate::ffi_switch::svcGetThreadPriority(&mut prio, h) != 0 {
        prio = -1;
    }
    let mut core = -1i32;
    let mut mask = 0u64;
    if crate::ffi_switch::svcGetThreadCoreMask(&mut core, &mut mask, h) != 0 {
        core = -1;
        mask = 0;
    }
    (prio, core, mask)
}

/// How a thread handle looks: a table index below this in the low 15 bits and a non-zero count above them.
/// Only a filter for [`unknown_thread_handles`], so that not every number in a register costs a system call.
const HANDLE_INDEX_LIMIT: u32 = 0x400;

fn looks_like_handle(value: u32) -> bool {
    value >> 15 != 0 && value & 0x7FFF < HANDLE_INDEX_LIMIT
}

/// The registers a function keeps for its caller (x19 to x28).
const KEPT_REGISTERS: core::ops::Range<usize> = 19..29;

/// Logs every game thread's pc, lr and frame-pointer chain past the shim lock, with raw
/// addresses (no module lookup, which takes a lock): symbolize them with the `[procmap]` lines.
///
/// The list has only the threads the game made. A thread that a library made (the graphics driver's workers) is
/// found through the thread that waits for it: libounce keeps the new thread's record in a kept register while
/// it waits for the thread to report its start, and the record begins with the handle. So each kept register of
/// each sampled thread is tried as a handle and as a pointer to one, and a thread found this way is logged with
/// the registers and the stack words of the thread it was found through.
unsafe fn dump_threads_raw() {
    let n = N_THREADS.load(Ordering::Acquire).min(MAX_THREADS);
    let mut found = [0u32; 8];
    let mut n_found = 0usize;
    for slot in &THREADS[..n] {
        let h = slot.load(Ordering::Acquire);
        if h == 0 {
            continue;
        }
        let Some(ctx) = sample_thread(h) else {
            continue;
        };
        let mut frames = [0u64; 12];
        let k = frame_chain(&ctx, &mut frames);
        // The CPU time the thread has had so far. Two dumps of one hold show who ran in between: the owner of
        // the lock, or the threads that wait for it.
        let cpu_ms = thread_cpu_ms(h);
        // Priority (a lower number runs first), the core the thread prefers and the cores it may run on. A
        // thread whose CPU time stands still while its pc is in plain code is one the scheduler does not run:
        // these three values name the thread that keeps its core.
        let (prio, core, mask) = thread_sched(h);
        crate::shims::core::log_raw(format_args!(
            "[hb] thr=0x{h:x} cpu={cpu_ms}ms prio={prio} core={core} mask=0x{mask:x} pc=0x{:x} lr=0x{:x} sp=0x{:x} x0=0x{:x} x1=0x{:x} fp={:x?}",
            ctx.pc,
            ctx.lr,
            ctx.sp,
            ctx.x[0],
            ctx.x[1],
            &frames[..k]
        ));
        if k == 0 {
            // No frame chain (loader code has no frame pointers): the callers are on the stack all the same.
            let mut code = [0u64; STACK_CODE];
            let c = code_addresses_on_stack(ctx.sp, &mut code);
            crate::shims::core::log_raw(format_args!("[hb] thr=0x{h:x} code on stack={:x?}", &code[..c]));
        }
        for reg in KEPT_REGISTERS {
            let value = ctx.x[reg];
            let direct = u32::try_from(value).ok();
            let pointed = read_u32_checked(value);
            for candidate in [direct, pointed].into_iter().flatten() {
                if n_found == found.len()
                    || !looks_like_handle(candidate)
                    || found[..n_found].contains(&candidate)
                    || THREADS[..n].iter().any(|t| t.load(Ordering::Acquire) == candidate)
                {
                    continue;
                }
                let Some(other) = sample_thread(candidate) else {
                    continue;
                };
                found[n_found] = candidate;
                n_found += 1;
                dump_found_thread(candidate, &other, h, reg, &ctx);
            }
        }
    }
}

/// Logs a thread that is not in the list, and what the thread it was found through holds.
///
/// For a thread that is in a system call the kernel gives only pc, lr, sp, the frame pointer and x19 to x28; the
/// arguments of the call are not in the registers it reports. So the thread's stack is logged too: libounce's
/// `mutexLock` keeps the mutex address and the thread's own tag there (third and fourth word) while it waits, and
/// the word at that address is the owner the kernel was told.
unsafe fn dump_found_thread(h: u32, ctx: &ThreadContext, via: u32, reg: usize, via_ctx: &ThreadContext) {
    let mut frames = [0u64; 12];
    let k = frame_chain(ctx, &mut frames);
    let cpu_ms = thread_cpu_ms(h);
    crate::shims::core::log_raw(format_args!(
        "[hb] thr=0x{h:x} (not a game thread, found in x{reg} of 0x{via:x}) cpu={cpu_ms}ms pc=0x{:x} lr=0x{:x} \
         sp=0x{:x} fp={:x?}",
        ctx.pc,
        ctx.lr,
        ctx.sp,
        &frames[..k]
    ));
    crate::shims::core::log_raw(format_args!("[hb] thr=0x{h:x} x19..x28={:x?}", &ctx.x[KEPT_REGISTERS]));
    let mut words = [0u64; 24];
    let w = stack_words(ctx.sp, &mut words[..16]);
    let pointed = if w > 2 { read_u32_checked(words[2]) } else { None };
    crate::shims::core::log_raw(format_args!(
        "[hb] thr=0x{h:x} stack={:x?} word at stack[2]={:x?}",
        &words[..w],
        pointed
    ));
    let mut code = [0u64; STACK_CODE];
    let c = code_addresses_on_stack(ctx.sp, &mut code);
    crate::shims::core::log_raw(format_args!("[hb] thr=0x{h:x} code on stack={:x?}", &code[..c]));
    crate::shims::core::log_raw(format_args!("[hb] thr=0x{via:x} x19..x28={:x?}", &via_ctx.x[KEPT_REGISTERS]));
    let w = stack_words(via_ctx.sp, &mut words);
    crate::shims::core::log_raw(format_args!("[hb] thr=0x{via:x} sp=0x{:x} stack={:x?}", via_ctx.sp, &words[..w]));
}

/// MiB the loader's Rust code holds on the host heap (0 in host tests).
fn rust_heap_mib() -> i64 {
    #[cfg(all(not(test), target_os = "none"))]
    {
        crate::switch_rt::RUST_HEAP_BYTES.load(Ordering::Relaxed) >> 20
    }
    #[cfg(not(all(not(test), target_os = "none")))]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::parse_thread_dump_secs;

    #[test]
    fn thread_dump_interval_parses_and_clamps() {
        assert_eq!(parse_thread_dump_secs(b""), 30);
        assert_eq!(parse_thread_dump_secs(b"5\n"), 5);
        assert_eq!(parse_thread_dump_secs(b"1"), 5);
        assert_eq!(parse_thread_dump_secs(b"600"), 300);
        assert_eq!(parse_thread_dump_secs(b"bad"), 30);
    }

    #[test]
    fn unregister_thread_clears_registered_handle() {
        use core::sync::atomic::Ordering;
        let h = 0x7FFF_1234u32;
        super::register_thread(h);
        let n = super::N_THREADS.load(Ordering::Acquire).min(super::MAX_THREADS);
        assert!(super::THREADS[..n].iter().any(|s| s.load(Ordering::Acquire) == h));

        super::unregister_thread(h);
        assert!(!super::THREADS[..n].iter().any(|s| s.load(Ordering::Acquire) == h));
    }

    #[test]
    fn stack_walk_and_unmap_barrier_counters_balance_cleanly() {
        use core::sync::atomic::Ordering;
        assert_eq!(super::STACK_WALK_READERS.load(Ordering::Acquire), 0);
        assert_eq!(super::UNMAP_WRITERS.load(Ordering::Acquire), 0);

        {
            let _walk = super::enter_stack_walk();
            assert_eq!(super::STACK_WALK_READERS.load(Ordering::Acquire), 1);
            assert_eq!(super::UNMAP_WRITERS.load(Ordering::Acquire), 0);
        }
        assert_eq!(super::STACK_WALK_READERS.load(Ordering::Acquire), 0);

        let res = super::with_unmap_barrier(|| {
            assert_eq!(super::UNMAP_WRITERS.load(Ordering::Acquire), 1);
            assert_eq!(super::STACK_WALK_READERS.load(Ordering::Acquire), 0);
            42
        });
        assert_eq!(res, 42);
        assert_eq!(super::UNMAP_WRITERS.load(Ordering::Acquire), 0);
        assert_eq!(super::STACK_WALK_READERS.load(Ordering::Acquire), 0);
    }
}
