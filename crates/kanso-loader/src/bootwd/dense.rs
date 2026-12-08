//! Dense sampling of the main thread, for a game that dies without a crash report.
//!
//! The kernel puts the exception record on the faulting thread's stack. A thread whose stack pointer is not
//! good (a stack that ran over) gets no record, the process ends, and `crash.log` is not written. The normal
//! watchdog samples each 2 ms, which is too coarse to see where such a thread was.
//!
//! With the file `sdmc:/kanso/wd_dense` the watchdog does this once, from the moment the game's
//! initialisers are done ([`go`]): it lets the main thread run for a very short slice, stops it, and writes
//! its position and stack pointer to `sdmc:/kanso/wd_dense.log`, flushed to the card while the thread is still
//! stopped. The last line of that file is then at most one slice before the end of the process, also when the
//! whole system goes down. See [`run`] for the one case where a line waits in memory.
//!
//! The file has raw addresses only: to name them, the module table's lock is necessary, and the stopped
//! thread can be the one that holds it. The `mapped ...` lines of `loader.log` give the module bases.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::{frame_chain, get_thread_context3, set_thread_activity, ThreadContext};
use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, fsync, open, svcQueryMemory,
    svcSleepThread, write, MemoryInfo, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY,
};
use crate::prof::StackBuf;
use crate::shims::core::log_rust;

/// Samples at most. A game that does not die gets its normal speed back after these.
const STEPS: u32 = 400_000;
/// Lines at most, and the longest time the phase runs.
const MAX_LINES: u32 = 30_000;
const MAX_MS: u64 = 40_000;
/// How long the main thread runs between two samples. The kernel's timer makes this longer in practice.
const SLICE_NS: i64 = 20_000;
/// Lines that wait for a moment where a write is safe. Used by the watchdog thread only.
static mut PENDING: StackBuf<65536> = StackBuf::new();
/// With this many bytes waiting, the lines are written although the thread runs meanwhile.
const PENDING_HIGH: usize = 48_000;

static ARMED: AtomicBool = AtomicBool::new(false);
static GO: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
/// The lowest and the highest address of the game's code. A thread that is stopped there holds no lock of the
/// loader's file layer, so the sample can be written while it is stopped.
static CODE_LO: AtomicU64 = AtomicU64::new(u64::MAX);
static CODE_HI: AtomicU64 = AtomicU64::new(0);
/// The loader's own code. A thread that is stopped there is not inside the host's file layer (that code is in
/// another module), so a write is safe too.
static LOADER_LO: AtomicU64 = AtomicU64::new(0);
static LOADER_HI: AtomicU64 = AtomicU64::new(0);

/// Records the code range of a game module.
pub fn note_game_code(base: u64, len: u64) {
    CODE_LO.fetch_min(base, Ordering::Relaxed);
    CODE_HI.fetch_max(base.saturating_add(len), Ordering::Relaxed);
}

/// Reads the switch file. Called on the loader's main thread before the hand-off.
///
/// # Safety
/// Uses the loader's file layer: call it where a file can be opened.
pub unsafe fn arm_from_file() {
    let fd = open(c"sdmc:/kanso/wd_dense".as_ptr(), O_RDONLY, 0u32);
    if fd >= 0 {
        close(fd);
        let mut mi = MemoryInfo::default();
        let mut pi = 0u32;
        if svcQueryMemory(&mut mi, &mut pi, arm_from_file as usize as u64) == 0 {
            LOADER_LO.store(mi.addr, Ordering::Relaxed);
            LOADER_HI.store(mi.addr.saturating_add(mi.size), Ordering::Relaxed);
        }
        ARMED.store(true, Ordering::Release);
        log_rust(format_args!(
            "[boot-wd] dense: on (sdmc:/kanso/wd_dense); samples go to sdmc:/kanso/wd_dense.log"
        ));
    }
}

/// The game's initialisers are done: the dense phase starts at the watchdog's next step.
pub fn go() {
    GO.store(true, Ordering::Release);
}

/// True when the dense phase must run now.
pub fn due() -> bool {
    ARMED.load(Ordering::Acquire) && GO.load(Ordering::Acquire) && !DONE.load(Ordering::Acquire)
}

/// One line for a sample. `us` is the time since the phase started.
fn sample_line(out: &mut StackBuf<512>, us: u64, ctx: &ThreadContext, frames: &[u64]) {
    let _ = write!(
        out,
        "{us}us pc=0x{:x} lr=0x{:x} sp=0x{:x} fp=0x{:x} x0=0x{:x} x1=0x{:x} ret=[",
        ctx.pc, ctx.lr, ctx.sp, ctx.fp, ctx.x[0], ctx.x[1]
    );
    for (i, f) in frames.iter().enumerate() {
        let _ = write!(out, "{}0x{f:x}", if i == 0 { "" } else { " " });
    }
    let _ = out.write_str("]\n");
}

/// Runs the dense phase on the main thread `main`.
///
/// Each step stops the thread, reads its position and lets it run for one slice. A line is written to the card
/// (with a flush) while the thread is still stopped, when it is stopped in game code or in the loader's own
/// code: the file then has every such position up to the last slice before the end. A thread that is stopped
/// inside the host runtime can hold a lock of the file layer; its lines wait in memory until the next safe stop.
///
/// # Safety
/// Call from the watchdog thread only, with the handle of the game's main thread.
pub unsafe fn run(main: u32) {
    DONE.store(true, Ordering::Release);
    let fd = open(
        c"sdmc:/kanso/wd_dense.log".as_ptr(),
        O_WRONLY | O_CREAT | O_TRUNC,
        0o644u32,
    );
    if fd < 0 {
        log_rust(format_args!("[boot-wd] dense: cannot open the sample file"));
        return;
    }
    let pending = &mut *core::ptr::addr_of_mut!(PENDING);
    pending.clear();
    let flush = |p: &mut StackBuf<65536>| {
        if p.len > 0 {
            let _ = write(fd, p.buf.as_ptr().cast(), p.len);
            let _ = fsync(fd);
            p.clear();
        }
    };
    let (lo, hi) = (CODE_LO.load(Ordering::Relaxed), CODE_HI.load(Ordering::Relaxed));
    let (llo, lhi) = (LOADER_LO.load(Ordering::Relaxed), LOADER_HI.load(Ordering::Relaxed));
    let (t0, freq) = (arm_get_system_tick(), arm_get_system_tick_freq().max(1));
    let _ = writeln!(pending, "game code 0x{lo:x}..0x{hi:x}; loader code 0x{llo:x}..0x{lhi:x}");
    let (mut last_pc, mut last_sp, mut min_sp, mut written) = (0u64, 0u64, u64::MAX, 0u32);
    // The stack block the last sample was in: a sample outside it gets a line with its block.
    let (mut blk_lo, mut blk_hi) = (0u64, 0u64);
    let mut steps = 0u32;
    for _ in 0..STEPS {
        steps += 1;
        let ms = (arm_get_system_tick() - t0) * 1000 / freq;
        if written >= MAX_LINES || ms >= MAX_MS {
            break;
        }
        let mut ctx = core::mem::MaybeUninit::<ThreadContext>::zeroed();
        if set_thread_activity(main, true) != 0 {
            pending.push_bytes(b"main thread cannot be stopped (gone)\n");
            break;
        }
        if get_thread_context3(ctx.as_mut_ptr(), main) != 0 {
            let _ = set_thread_activity(main, false);
            svcSleepThread(SLICE_NS);
            continue;
        }
        let ctx = ctx.assume_init();
        let safe = (ctx.pc >= lo && ctx.pc < hi) || (ctx.pc >= llo && ctx.pc < lhi);
        min_sp = min_sp.min(ctx.sp);
        if ctx.pc != last_pc || ctx.sp != last_sp {
            (last_pc, last_sp) = (ctx.pc, ctx.sp);
            if ctx.sp < blk_lo || ctx.sp >= blk_hi {
                let mut mi = MemoryInfo::default();
                let mut pi = 0u32;
                let rc = svcQueryMemory(&mut mi, &mut pi, ctx.sp);
                (blk_lo, blk_hi) = (mi.addr, mi.addr.saturating_add(mi.size));
                let _ = writeln!(
                    pending,
                    "stack block rc=0x{rc:x} addr=0x{:x} size=0x{:x} type=0x{:x} perm=0x{:x}; sp is 0x{:x} above its start",
                    mi.addr,
                    mi.size,
                    mi.type_,
                    mi.perm,
                    ctx.sp.wrapping_sub(mi.addr)
                );
            }
            let mut frames = [0u64; 12];
            let n = frame_chain(&ctx, &mut frames);
            let us = (arm_get_system_tick() - t0) * 1_000_000 / freq;
            let mut line = StackBuf::<512>::new();
            sample_line(&mut line, us, &ctx, &frames[..n]);
            pending.push_bytes(line.as_bytes());
            written += 1;
        }
        if safe {
            flush(pending);
            let _ = set_thread_activity(main, false);
        } else {
            let _ = set_thread_activity(main, false);
            if pending.len >= PENDING_HIGH {
                flush(pending);
            }
        }
        svcSleepThread(SLICE_NS);
    }
    let _ = writeln!(pending, "end: {written} lines in {steps} steps, lowest sp=0x{min_sp:x}");
    flush(pending);
    close(fd);
    log_rust(format_args!(
        "[boot-wd] dense: done, {written} lines in {steps} steps, lowest sp=0x{min_sp:x}"
    ));
}
