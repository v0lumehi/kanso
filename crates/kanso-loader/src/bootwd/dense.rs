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
//! whole system goes down. A stop in the host runtime is written after the thread runs again (see [`run`]).
//!
//! The first line of the switch file can be a text (three characters or more): the phase then starts at the
//! first line of `loader.log` that has this text, for a game that ends late in its start.
//!
//! The file has raw addresses only: to name them, the module table's lock is necessary, and the stopped
//! thread can be the one that holds it. The `mapped ...` lines of `loader.log` give the module bases.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use super::{frame_chain, get_thread_context3, set_thread_activity, ThreadContext};
use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, fsync, open, read, svcQueryMemory, svcSleepThread, write,
    MemoryInfo, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY,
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
/// The lines of one sample, until they are written. Used by the watchdog thread only.
static mut PENDING: StackBuf<65536> = StackBuf::new();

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

/// Text of a log line that starts the phase, from the switch file. Empty: the phase starts when the game's
/// initialisers are done. Written once in [`arm_from_file`], before the watchdog thread exists.
static mut TRIGGER: [u8; 64] = [0; 64];
static TRIGGER_LEN: AtomicUsize = AtomicUsize::new(0);

/// The part of the switch file that is a trigger text: the first line without the spaces around it. A file
/// with less than three such characters (the usual `1`) has no trigger.
fn trigger_text(file: &[u8]) -> &[u8] {
    let line = file.split(|&b| b == b'\n' || b == b'\r').next().unwrap_or(b"");
    let line = line.trim_ascii();
    if line.len() < 3 {
        b""
    } else {
        line
    }
}

/// True when `line` has `needle` in it.
fn contains(line: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && line.windows(needle.len()).any(|w| w == needle)
}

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
        let mut text = [0u8; 64];
        let n = read(fd, text.as_mut_ptr().cast(), text.len()).max(0) as usize;
        close(fd);
        let trig = trigger_text(&text[..n.min(text.len())]);
        let dst = &mut *core::ptr::addr_of_mut!(TRIGGER);
        dst[..trig.len()].copy_from_slice(trig);
        TRIGGER_LEN.store(trig.len(), Ordering::Release);
        let mut mi = MemoryInfo::default();
        let mut pi = 0u32;
        if svcQueryMemory(&mut mi, &mut pi, arm_from_file as *const () as usize as u64) == 0 {
            LOADER_LO.store(mi.addr, Ordering::Relaxed);
            LOADER_HI.store(mi.addr.saturating_add(mi.size), Ordering::Relaxed);
        }
        log_rust(format_args!(
            "[boot-wd] dense: on (sdmc:/kanso/wd_dense); samples go to sdmc:/kanso/wd_dense.log; starts {} '{}'",
            if trig.is_empty() { "when the initialisers are done" } else { "at the log line with" },
            core::str::from_utf8(trig).unwrap_or("?")
        ));
        // After the line above: it has the trigger text in it and must not start the phase.
        ARMED.store(true, Ordering::Release);
    }
}

/// The game's initialisers are done: the dense phase starts at the watchdog's next step, unless the switch
/// file names a log line to wait for.
pub fn go() {
    if TRIGGER_LEN.load(Ordering::Acquire) == 0 {
        GO.store(true, Ordering::Release);
    }
}

/// Called for every line of the loader log. With a trigger text in the switch file, the line that has it
/// starts the dense phase at the watchdog's next step.
#[inline]
pub fn on_log_line(line: &[u8]) {
    if !ARMED.load(Ordering::Relaxed) || GO.load(Ordering::Relaxed) {
        return;
    }
    let len = TRIGGER_LEN.load(Ordering::Acquire);
    // SAFETY: the text is written once, before `ARMED` is set, and never changes after that.
    let trig = unsafe { &(&(*core::ptr::addr_of!(TRIGGER)))[..len] };
    if contains(line, trig) {
        GO.store(true, Ordering::Release);
    }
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
        ctx.pc,
        super::return_address(ctx.lr),
        ctx.sp,
        ctx.fp,
        ctx.x[0],
        ctx.x[1]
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
/// inside the host runtime can hold a lock of the file layer: it runs again first, and its line is written then.
/// The thread runs without samples for the time of that write (about 1 ms).
///
/// # Safety
/// Call from the watchdog thread only, with the handle of the game's main thread.
pub unsafe fn run(main: u32) {
    DONE.store(true, Ordering::Release);
    let fd = open(c"sdmc:/kanso/wd_dense.log".as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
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
            // In the host runtime the thread can hold a lock that the write needs: let it run first, then
            // write. A game that takes the whole system down then leaves its last host position on the card;
            // the cost is that the thread runs without samples for the time of the write.
            let _ = set_thread_activity(main, false);
            flush(pending);
        }
        svcSleepThread(SLICE_NS);
    }
    let _ = writeln!(pending, "end: {written} lines in {steps} steps, lowest sp=0x{min_sp:x}");
    flush(pending);
    close(fd);
    log_rust(format_args!("[boot-wd] dense: done, {written} lines in {steps} steps, lowest sp=0x{min_sp:x}"));
}

#[cfg(test)]
mod tests {
    use super::{contains, trigger_text};

    #[test]
    fn the_switch_file_gives_a_trigger_text_or_none() {
        assert_eq!(trigger_text(b"1\n"), b"");
        assert_eq!(trigger_text(b""), b"");
        assert_eq!(trigger_text(b"  surfaceFmts raw \r\nsecond line"), b"surfaceFmts raw");
        assert!(contains(b"[vk-pass] surfaceFmts raw: n=1", b"surfaceFmts raw"));
        assert!(!contains(b"[vk-pass] surfaceCaps", b"surfaceFmts raw"));
        assert!(!contains(b"any line", b""));
    }

    #[test]
    fn a_pac_signed_return_address_is_a_code_address() {
        // The lr of a sample of Super Mario Bros. Wonder (run 2026-12-09-smbw2), signed with pacibsp.
        assert_eq!(super::super::return_address(0xa922_3980_09ed_5d34), 0x9ed_5d34);
        // An address without a code stays as it is.
        assert_eq!(super::super::return_address(0x73_dd07_c4f0), 0x73_dd07_c4f0);
    }
}
