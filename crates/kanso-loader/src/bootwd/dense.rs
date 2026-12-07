//! Dense sampling of the main thread, for a game that dies without a crash report.
//!
//! The kernel puts the exception record on the faulting thread's stack. A thread whose stack pointer is not
//! good (a stack that ran over) gets no record, the process ends, and `crash.log` is not written. The normal
//! watchdog samples each 2 ms, which is too coarse to see where such a thread was.
//!
//! With the file `sdmc:/kanso/wd_dense` the watchdog does this once, from the moment the game's
//! initialisers are done ([`go`]): it lets the main thread run for a very short slice, stops it, and writes
//! its position and stack pointer to `sdmc:/kanso/wd_dense.log`, each line flushed to the card. The last line
//! of that file is then at most one slice before the end of the process.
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
const STEPS: u32 = 3000;
/// How long the main thread runs between two samples. The kernel's timer makes this longer in practice.
const SLICE_NS: i64 = 20_000;

static ARMED: AtomicBool = AtomicBool::new(false);
static GO: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
/// The lowest and the highest address of the game's code. A thread that is stopped there holds no lock of the
/// loader's file layer, so the sample can be written while it is stopped.
static CODE_LO: AtomicU64 = AtomicU64::new(u64::MAX);
static CODE_HI: AtomicU64 = AtomicU64::new(0);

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
    let put = |b: &[u8]| {
        let _ = write(fd, b.as_ptr().cast(), b.len());
        let _ = fsync(fd);
    };
    let (lo, hi) = (CODE_LO.load(Ordering::Relaxed), CODE_HI.load(Ordering::Relaxed));
    let (t0, freq) = (arm_get_system_tick(), arm_get_system_tick_freq().max(1));
    let (mut last_pc, mut last_sp, mut min_sp, mut written) = (0u64, 0u64, u64::MAX, 0u32);
    for step in 0..STEPS {
        let mut ctx = core::mem::MaybeUninit::<ThreadContext>::zeroed();
        if set_thread_activity(main, true) != 0 {
            put(b"main thread cannot be stopped (gone)\n");
            break;
        }
        let rc = get_thread_context3(ctx.as_mut_ptr(), main);
        if rc != 0 {
            let _ = set_thread_activity(main, false);
            svcSleepThread(SLICE_NS);
            continue;
        }
        let ctx = ctx.assume_init();
        // In loader code the thread can hold a lock of the file layer: let it run before the write.
        let in_game = ctx.pc >= lo && ctx.pc < hi;
        if !in_game {
            let _ = set_thread_activity(main, false);
        }
        if step == 0 {
            // The memory block the stack pointer is in: its start is the lowest address the stack can use.
            let mut mi = MemoryInfo::default();
            let mut pi = 0u32;
            let rc = svcQueryMemory(&mut mi, &mut pi, ctx.sp);
            let mut head = StackBuf::<512>::new();
            let _ = writeln!(
                head,
                "game code 0x{lo:x}..0x{hi:x}; stack block rc=0x{rc:x} addr=0x{:x} size=0x{:x} type=0x{:x} perm=0x{:x}; sp is 0x{:x} above the block's start",
                mi.addr,
                mi.size,
                mi.type_,
                mi.perm,
                ctx.sp.wrapping_sub(mi.addr)
            );
            put(head.as_bytes());
        }
        min_sp = min_sp.min(ctx.sp);
        if ctx.pc != last_pc || ctx.sp != last_sp {
            (last_pc, last_sp) = (ctx.pc, ctx.sp);
            let mut frames = [0u64; 12];
            let n = frame_chain(&ctx, &mut frames);
            let us = (arm_get_system_tick() - t0) * 1_000_000 / freq;
            let mut line = StackBuf::<512>::new();
            sample_line(&mut line, us, &ctx, &frames[..n]);
            put(line.as_bytes());
            written += 1;
        }
        if in_game {
            let _ = set_thread_activity(main, false);
        }
        svcSleepThread(SLICE_NS);
    }
    let mut tail = StackBuf::<512>::new();
    let _ = writeln!(tail, "end: {written} lines, lowest sp=0x{min_sp:x}");
    put(tail.as_bytes());
    close(fd);
    log_rust(format_args!(
        "[boot-wd] dense: done, {written} lines, lowest sp=0x{min_sp:x}"
    ));
}
