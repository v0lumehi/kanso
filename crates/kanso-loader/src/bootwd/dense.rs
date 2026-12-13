//! Dense sampling of all game threads, for a game that dies without a crash report.
//!
//! The kernel puts the exception record on the faulting thread's stack. A thread whose stack pointer is not
//! good (a stack that ran over) gets no record, the process ends, and `crash.log` is not written. On Switch 2
//! no fault reaches the crash entry at all. The normal watchdog samples each 2 ms, which is too coarse to see
//! where such a thread was.
//!
//! With the file `sdmc:/kanso/wd_dense` the watchdog does this once, from the moment the game's
//! initialisers are done ([`go`]): it stops every thread the game made, reads where each one is, writes a line
//! for each thread that moved to `sdmc:/kanso/wd_dense.log`, flushed to the card while the threads are still
//! stopped, and lets them run for a very short slice. The last lines of that file are then at most one slice
//! before the end of the process, for the thread that faulted too (Super Mario Bros. Wonder: the main thread was
//! in plain code when the process ended, run 2026-12-09-smbw5). The file is written on an fs session of its own
//! ([`super::rawfile`]), so a thread stopped in the host runtime stays stopped during the write too. Only when
//! that file cannot be made does the host's `write` take its place, and such a thread runs again before the
//! write (see [`run`]).
//!
//! The first line of the switch file can be a text (three characters or more): the phase then starts at the
//! first line of `loader.log` that has this text, for a game that ends late in its start.
//!
//! The third line can be a number: the slice in microseconds (default 20). With some milliseconds the game runs
//! at about half its speed, so the phase can start seconds before the end.
//!
//! The fourth line can be a number: the most steps of the phase (default 400,000).
//!
//! The second line can be a text too: from the first line of `loader.log` after the start of the phase that has
//! it, the watchdog does not sleep between two steps, and each line has all general registers. The slices are
//! then only as long as one step takes to stop and read the threads. Pokémon Brilliant Diamond ended in every
//! run a few slices after its render thread mapped 0x1040000 bytes for the second time (runs 2026-12-09-bdsp2 to
//! bdsp8): a second line `x1=0x1040000` gives the last of those slices at full detail.
//!
//! The file has raw addresses only: to name them, the module table's lock is necessary, and the stopped
//! thread can be the one that holds it. The `mapped ...` lines of `loader.log` give the module bases.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use super::{frame_chain, get_thread_context3, set_thread_activity, ThreadContext, MAX_THREADS};
use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, fsync, open, read, svcQueryMemory, svcSleepThread, write,
    MemoryInfo, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY,
};
use crate::prof::StackBuf;
use crate::shims::core::log_rust;

/// Kernel result `InvalidHandle`.
const INVALID_HANDLE: u32 = 0xe401;
/// Samples at most, unless the switch file gives another count. A game that does not die gets its normal speed
/// back after these.
const STEPS: u32 = 400_000;
/// The step count from the fourth line of the switch file. Without sleeps, 400,000 steps were only 18 ms of
/// Minecraft for Nintendo Switch, which died about a second later (run 2026-12-10-minecraft3).
static STEPS_MAX: AtomicU32 = AtomicU32::new(STEPS);
/// Lines at most, and the longest time the phase runs.
const MAX_LINES: u32 = 150_000;
const MAX_MS: u64 = 120_000;
/// How long the threads run between two samples, unless the switch file gives another time. The kernel's timer
/// makes this longer in practice.
const SLICE_NS: i64 = 20_000;
/// The slice from the third line of the switch file, in nanoseconds.
static SLICE: AtomicU64 = AtomicU64::new(SLICE_NS as u64);
/// The lines of one sample, until they are written. Used by the watchdog thread only.
static mut PENDING: StackBuf<65536> = StackBuf::new();
/// The registers of each game thread of one step (0x320 bytes each: too large for the watchdog's 64 KiB stack).
/// Used by the watchdog thread only.
static mut CTXS: [core::mem::MaybeUninit<ThreadContext>; MAX_THREADS] =
    [const { core::mem::MaybeUninit::zeroed() }; MAX_THREADS];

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
/// Text of a log line that starts the fine part of the phase, from the second line of the switch file. Written
/// once in [`arm_from_file`], before the watchdog thread exists.
static mut FINE_TRIGGER: [u8; 64] = [0; 64];
static FINE_TRIGGER_LEN: AtomicUsize = AtomicUsize::new(0);
/// Set by the log line with the fine trigger text: no sleep between steps, all registers in each line.
static FINE: AtomicBool = AtomicBool::new(false);
/// `true` when line 5 of `sdmc:/kanso/wd_dense` is `rr` (step one thread at a time).
static ROUND_ROBIN: AtomicBool = AtomicBool::new(false);

/// The slice in nanoseconds from line 2 of the switch file (microseconds, 1 to 1_000_000), if it has one.
/// The fourth line of the switch file: the most steps of the phase.
fn steps(file: &[u8]) -> Option<u32> {
    let line = file.split(|&b| b == b'\n').nth(3)?.trim_ascii();
    let n = core::str::from_utf8(line).ok()?.parse::<u32>().ok()?;
    (1..=1_000_000_000).contains(&n).then_some(n)
}

fn slice_ns(file: &[u8]) -> Option<u64> {
    let line = file.split(|&b| b == b'\n').nth(2)?.trim_ascii();
    let us = core::str::from_utf8(line).ok()?.parse::<u64>().ok()?;
    (1..=1_000_000).contains(&us).then_some(us * 1000)
}

/// `true` when the fifth line of the switch file is `rr`.
fn round_robin(file: &[u8]) -> bool {
    file.split(|&b| b == b'\n').nth(4).is_some_and(|l| l.trim_ascii() == b"rr")
}

/// Line `index` of the switch file (0: the trigger of the phase, 1: the trigger of its fine part) without the
/// spaces around it. A line with less than three such characters (the usual `1`) has no trigger.
fn switch_line(file: &[u8], index: usize) -> &[u8] {
    let line = file.split(|&b| b == b'\n').nth(index).unwrap_or(b"");
    let line = line.trim_ascii();
    if line.len() < 3 || line.len() > 64 {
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
        let mut text = [0u8; 160];
        let n = read(fd, text.as_mut_ptr().cast(), text.len()).max(0) as usize;
        close(fd);
        let file = &text[..n.min(text.len())];
        let trig = switch_line(file, 0);
        let dst = &mut *core::ptr::addr_of_mut!(TRIGGER);
        dst[..trig.len()].copy_from_slice(trig);
        TRIGGER_LEN.store(trig.len(), Ordering::Release);
        let fine = switch_line(file, 1);
        let dst = &mut *core::ptr::addr_of_mut!(FINE_TRIGGER);
        dst[..fine.len()].copy_from_slice(fine);
        FINE_TRIGGER_LEN.store(fine.len(), Ordering::Release);
        if let Some(n) = steps(file) {
            STEPS_MAX.store(n, Ordering::Relaxed);
            log_rust(format_args!("[boot-wd] dense: {n} steps at most"));
        }
        if let Some(ns) = slice_ns(file) {
            SLICE.store(ns, Ordering::Relaxed);
            log_rust(format_args!("[boot-wd] dense: slice {} us", ns / 1000));
        }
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
        if !fine.is_empty() {
            log_rust(format_args!(
                "[boot-wd] dense: no sleep and all registers from the log line with '{}'",
                core::str::from_utf8(fine).unwrap_or("?")
            ));
        }
        let rr = round_robin(file);
        ROUND_ROBIN.store(rr, Ordering::Relaxed);
        if rr {
            log_rust(format_args!(
                "[boot-wd] dense: round-robin mode ({})",
                if fine.is_empty() { "one thread at a time" } else { "one thread at a time, starting at fine trigger" }
            ));
        }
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
/// starts the dense phase at the watchdog's next step. After that, the line with the fine trigger text starts
/// the fine part.
#[inline]
pub fn on_log_line(line: &[u8]) {
    if !ARMED.load(Ordering::Relaxed) || FINE.load(Ordering::Relaxed) {
        return;
    }
    if GO.load(Ordering::Relaxed) {
        let len = FINE_TRIGGER_LEN.load(Ordering::Acquire);
        // SAFETY: the text is written once, before `ARMED` is set, and never changes after that.
        let trig = unsafe { &(&(*core::ptr::addr_of!(FINE_TRIGGER)))[..len] };
        if contains(line, trig) {
            FINE.store(true, Ordering::Release);
        }
        return;
    }
    let len = TRIGGER_LEN.load(Ordering::Acquire);
    // SAFETY: the text is written once, before `ARMED` is set, and never changes after that.
    let trig = unsafe { &(&(*core::ptr::addr_of!(TRIGGER)))[..len] };
    if contains(line, trig) {
        GO.store(true, Ordering::Release);
    }
}

/// For a phase that starts after the first frame, where the boot watchdog stops: waits on this thread until the
/// phase is due and runs it. Returns at once when no phase is armed or it already ran. Super Smash Bros.
/// Ultimate ends 15 s and some 170 frames in (run 2026-12-09-ssbu11); a trigger that late never started the phase
/// (run 2026-12-09-ssbu12).
///
/// # Safety
/// Call from the watchdog thread only, with the handle of the game's main thread.
pub unsafe fn run_when_due(main: u32) {
    if !ARMED.load(Ordering::Acquire) || DONE.load(Ordering::Acquire) {
        return;
    }
    log_rust(format_args!("[boot-wd] dense: the watchdog waits for the trigger after the first frame"));
    while !due() {
        svcSleepThread(1_000_000);
    }
    run(main);
}

/// True when the dense phase must run now.
pub fn due() -> bool {
    ARMED.load(Ordering::Acquire) && GO.load(Ordering::Acquire) && !DONE.load(Ordering::Acquire)
}

/// One line for a sample. `us` is the time since the phase started. With `all_regs`, x2 to x28 follow.
fn sample_line(
    out: &mut StackBuf<LINE>,
    us: u64,
    thread: u32,
    ctx: &ThreadContext,
    frames: &[u64],
    tls: Option<[u64; 4]>,
    all_regs: bool,
    unmapped: u32,
) {
    let _ = write!(
        out,
        "{us}us thr=0x{thread:x} pc=0x{:x} lr=0x{:x} sp=0x{:x} fp=0x{:x} x0=0x{:x} x1=0x{:x} ret=[",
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
    let _ = out.write_str("]");
    // The main thread: x8 and the four words at TLS+0x1E0 (libnx thread vars; nn::os reads its ThreadType from
    // +0x1F8). Super Mario Bros. Wonder ended with its main thread about to load [TLS+0x1F8]+0x1B0 in
    // nn::os IsLockedByCurrentThread (run 2026-12-09-smbw7).
    if let Some(w) = tls {
        let _ = write!(out, " x8=0x{:x} tls1e0=[0x{:x} 0x{:x} 0x{:x} 0x{:x}]", ctx.x[8], w[0], w[1], w[2], w[3]);
    }
    if all_regs {
        let _ = out.write_str(" regs=[");
        for (k, r) in ctx.x.iter().enumerate().skip(2) {
            let _ = write!(out, "{}0x{r:x}", if k == 2 { "" } else { " " });
        }
        let _ = out.write_str("]");
        write_unmapped(out, ctx, unmapped);
    }
    let _ = out.write_str("\n");
}

/// Names the registers whose value is an address with no memory (`unmapped`, bit n for xn). The thread that
/// faults on such an address leaves no report on Switch 2 (Super Smash Bros. Ultimate, run 2026-12-09-ssbu04:
/// three threads ran in game code up to the end).
fn write_unmapped(out: &mut StackBuf<LINE>, ctx: &ThreadContext, unmapped: u32) {
    if unmapped == 0 {
        return;
    }
    let _ = out.write_str(" unmapped=[");
    let mut first = true;
    for (k, r) in ctx.x.iter().enumerate() {
        if unmapped & (1 << k) != 0 {
            let _ = write!(out, "{}x{k}=0x{r:x}", if first { "" } else { " " });
            first = false;
        }
    }
    let _ = out.write_str("]");
}

/// A value that can be an address of the game's memory (not a small number, not a code or kernel address).
fn may_be_data_address(v: u64) -> bool {
    (0x1000_0000..1u64 << 39).contains(&v)
}

/// Bit n set when xn holds an address in no mapped block.
unsafe fn unmapped_mask(ctx: &ThreadContext) -> u32 {
    let mut mask = 0u32;
    for (k, &r) in ctx.x.iter().enumerate() {
        if !may_be_data_address(r) {
            continue;
        }
        let mut mi = MemoryInfo::default();
        let mut pi = 0u32;
        if svcQueryMemory(&mut mi, &mut pi, r) == 0 && mi.type_ == 0 {
            mask |= 1 << k;
        }
    }
    mask
}

/// Room for one sample line: 12 frames and 27 registers in hexadecimal fit.
const LINE: usize = 1536;

/// The four words at TLS+0x1E0 of the game's main thread, if its TLS address is known.
unsafe fn main_tls_words() -> Option<[u64; 4]> {
    let tls = crate::shims::thread_tags::main_tls();
    if tls == 0 {
        return None;
    }
    let mut w = [0u64; 4];
    for (k, word) in w.iter_mut().enumerate() {
        *word = super::read_u64_checked(tls + 0x1E0 + 8 * k as u64)?;
    }
    Some(w)
}

/// The number of game threads in the watchdog's list (the main thread included).
fn thread_count() -> usize {
    super::N_THREADS.load(Ordering::Acquire).min(MAX_THREADS)
}

/// The handle of game thread `i` of the list, 0 if none.
fn thread_handle(i: usize) -> u32 {
    super::THREADS[i].load(Ordering::Acquire)
}

/// The indices `0..n` with the one for which `is_main` is true first.
fn main_first(n: usize, is_main: impl Fn(usize) -> bool) -> impl Iterator<Item = usize> {
    let m = (0..n).find(|&i| is_main(i));
    m.into_iter().chain((0..n).filter(move |&i| Some(i) != m))
}

/// Lets the stopped threads `i < n` for which `pick(i)` is true run again.
unsafe fn resume(stopped: &[bool; MAX_THREADS], n: usize, pick: impl Fn(usize) -> bool) {
    for i in 0..n {
        if stopped[i] && pick(i) {
            let _ = set_thread_activity(thread_handle(i), false);
        }
    }
}

/// Where the samples go: the file's own fs session, or the host's `write` when that session cannot be made.
enum Sink {
    Own(super::rawfile::RawFile),
    Host(i32),
}

impl Sink {
    unsafe fn put(&mut self, bytes: &[u8]) {
        match self {
            Sink::Own(f) => {
                let _ = f.write(bytes);
            }
            Sink::Host(fd) => {
                let _ = write(*fd, bytes.as_ptr().cast(), bytes.len());
                let _ = fsync(*fd);
            }
        }
    }

    unsafe fn flush_buf<const CAP: usize>(&mut self, p: &mut StackBuf<CAP>) {
        if p.len > 0 {
            self.put(&p.buf[..p.len]);
            p.clear();
        }
    }

    unsafe fn close(self) {
        match self {
            Sink::Own(f) => f.close(),
            Sink::Host(fd) => {
                close(fd);
            }
        }
    }
}

/// Runs the dense phase on all game threads (`main` is the game's main thread).
///
/// Each step stops every thread, reads its position and lets it run for one slice. The lines are written to
/// the card (with a flush) while the threads are still stopped: the file then has every position up to the last
/// slice before the end. Only with the host's `write` (when the own fs session cannot be made) does a thread
/// that is stopped inside the host runtime run again first, as it can hold a lock of the file layer.
///
/// # Safety
/// Call from the watchdog thread only, with the handle of the game's main thread.
pub unsafe fn run(main: u32) {
    DONE.store(true, Ordering::Release);
    let mut sink = match super::rawfile::RawFile::create(c"/kanso/wd_dense.log") {
        Ok(f) => {
            log_rust(format_args!(
                "[boot-wd] dense: samples go through an fs session of their own; every thread stays stopped while they are written"
            ));
            Sink::Own(f)
        }
        Err(why) => {
            let fd = open(c"sdmc:/kanso/wd_dense.log".as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
            if fd < 0 {
                log_rust(format_args!("[boot-wd] dense: cannot open the sample file ({why})"));
                return;
            }
            log_rust(format_args!(
                "[boot-wd] dense: no fs session of its own ({why}); a thread in the host runtime runs during each write"
            ));
            Sink::Host(fd)
        }
    };
    let holds_all = matches!(sink, Sink::Own(_));
    let pending = &mut *core::ptr::addr_of_mut!(PENDING);
    pending.clear();
    let (lo, hi) = (CODE_LO.load(Ordering::Relaxed), CODE_HI.load(Ordering::Relaxed));
    let (llo, lhi) = (LOADER_LO.load(Ordering::Relaxed), LOADER_HI.load(Ordering::Relaxed));
    let (t0, freq) = (arm_get_system_tick(), arm_get_system_tick_freq().max(1));
    let _ = writeln!(pending, "game code 0x{lo:x}..0x{hi:x}; loader code 0x{llo:x}..0x{lhi:x}");
    if ROUND_ROBIN.load(Ordering::Relaxed) && holds_all && FINE_TRIGGER_LEN.load(Ordering::Acquire) == 0 {
        let (rr_written, rr_steps, rr_min_sp) = run_round_robin(main, pending, &mut sink, t0, freq);
        let _ = writeln!(pending, "end: {rr_written} lines in {rr_steps} steps, lowest sp=0x{rr_min_sp:x}");
        sink.flush_buf(pending);
        sink.close();
        log_rust(format_args!(
            "[boot-wd] dense: done, {rr_written} lines in {rr_steps} steps, lowest sp=0x{rr_min_sp:x}"
        ));
        return;
    }
    if ROUND_ROBIN.load(Ordering::Relaxed) && !holds_all {
        log_rust(format_args!("[boot-wd] dense: round-robin requested but holds_all=false"));
    }
    let (mut min_sp, mut written) = (u64::MAX, 0u32);
    // Per game thread: the last position written, so that a thread that did not move gets no new line.
    let mut last = [(0u64, 0u64); MAX_THREADS];
    // The stack block the main thread's last sample was in: a sample outside it gets a line with its block.
    let (mut blk_lo, mut blk_hi) = (0u64, 0u64);
    let mut steps = 0u32;
    let mut fine = false;
    let mut main_refusals = 0u32;
    for _ in 0..STEPS_MAX.load(Ordering::Relaxed) {
        steps += 1;
        let ms = (arm_get_system_tick() - t0) * 1000 / freq;
        if written >= MAX_LINES || ms >= MAX_MS {
            break;
        }
        // Stop every game thread, then read where each one is. A thread that the kernel will not stop is gone:
        // the game holds none paused in the section (its collector pauses threads too, see `gate`).
        let section = super::pause_section();
        if !section.clean {
            pending.push_bytes(b"the game held a thread paused for 200 ms; sampled anyway\n");
        }
        let n = thread_count();
        let mut stopped = [false; MAX_THREADS];
        let ctxs = &mut *core::ptr::addr_of_mut!(CTXS);
        let mut have = [false; MAX_THREADS];
        let mut main_gone = false;
        for i in main_first(n, |i| thread_handle(i) == main) {
            let h = thread_handle(i);
            if h == 0 {
                continue;
            }
            let rc = set_thread_activity(h, true);
            if rc != 0 {
                // Only a closed handle means the thread is gone. The kernel refuses to pause a thread that is
                // paused already or busy in a kernel call (run 2026-12-09-ssbu13 ended there 24 s in, before the
                // fault): that thread is sampled at the next step.
                if h == main {
                    main_gone |= rc == INVALID_HANDLE;
                    if rc != INVALID_HANDLE && main_refusals < 8 {
                        main_refusals += 1;
                        let _ = writeln!(pending, "main thread not paused this step: rc=0x{rc:x}");
                    }
                }
                continue;
            }
            stopped[i] = true;
            have[i] = get_thread_context3(ctxs[i].as_mut_ptr(), h) == 0;
        }
        if main_gone {
            let _ = writeln!(pending, "main thread is gone (handle closed)");
            resume(&stopped, n, |_| true);
            drop(section);
            break;
        }
        let us = (arm_get_system_tick() - t0) * 1_000_000 / freq;
        if !fine && FINE.load(Ordering::Acquire) {
            if ROUND_ROBIN.load(Ordering::Relaxed) && holds_all {
                let _ = writeln!(pending, "{us}us fine: switching to round-robin mode");
                sink.flush_buf(pending);
                resume(&stopped, n, |_| true);
                drop(section);
                let (rr_written, rr_steps, rr_min_sp) = run_round_robin(main, pending, &mut sink, t0, freq);
                let total_written = written.saturating_add(rr_written);
                let total_min_sp = min_sp.min(rr_min_sp);
                let _ =
                    writeln!(pending, "end: {total_written} lines in {rr_steps} steps, lowest sp=0x{total_min_sp:x}");
                sink.flush_buf(pending);
                sink.close();
                log_rust(format_args!(
                    "[boot-wd] dense: done, {total_written} lines in {rr_steps} steps, lowest sp=0x{total_min_sp:x}"
                ));
                return;
            }
            fine = true;
            let _ = writeln!(pending, "{us}us fine: no sleep from here, all registers");
        }
        for i in 0..n {
            if !have[i] {
                continue;
            }
            let ctx = ctxs[i].assume_init_ref();
            if (ctx.pc, ctx.sp) == last[i] {
                continue;
            }
            last[i] = (ctx.pc, ctx.sp);
            let h = thread_handle(i);
            if h == main {
                min_sp = min_sp.min(ctx.sp);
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
            }
            let mut frames = [0u64; 12];
            let k = frame_chain(ctx, &mut frames);
            let mut line = StackBuf::<LINE>::new();
            let tls = if h == main { main_tls_words() } else { None };
            let unmapped = if fine { unmapped_mask(ctx) } else { 0 };
            sample_line(&mut line, us, h, ctx, &frames[..k], tls, fine, unmapped);
            pending.push_bytes(line.as_bytes());
            written += 1;
        }
        // With the host's `write`, a thread stopped in the host runtime can hold a lock that the write needs:
        // those run again first. The others stay stopped until the samples are on the card, so the file has every
        // thread's position up to the last slice before the end, also when the whole system goes down. With the
        // file's own session nothing of the host is needed, and every thread stays stopped.
        let safe = |i: usize| {
            holds_all
                || have[i] && {
                    let c = ctxs[i].assume_init_ref();
                    (c.pc >= lo && c.pc < hi) || (c.pc >= llo && c.pc < lhi)
                }
        };
        // The main thread runs again last and is stopped first: between two of its samples it runs only for the
        // few calls that end one step and start the next (run 2026-12-09-ssbu08: with the other order it ran
        // through some functions per step and its last sample was too far from the end).
        let is_main = |i: usize| thread_handle(i) == main;
        resume(&stopped, n, |i| !safe(i) && !is_main(i));
        sink.flush_buf(pending);
        resume(&stopped, n, |i| safe(i) && !is_main(i));
        resume(&stopped, n, is_main);
        drop(section);
        if !fine {
            svcSleepThread(SLICE.load(Ordering::Relaxed) as i64);
        }
    }
    let _ = writeln!(pending, "end: {written} lines in {steps} steps, lowest sp=0x{min_sp:x}");
    sink.flush_buf(pending);
    sink.close();
    log_rust(format_args!("[boot-wd] dense: done, {written} lines in {steps} steps, lowest sp=0x{min_sp:x}"));
}

/// Runs one paused game thread at a time while every other thread stays paused, flushing an `RR_RUN` line
/// before resuming that single thread. Only valid when `sink` is backed by `RawFile` (`holds_all == true`).
unsafe fn run_round_robin(
    main: u32,
    pending: &mut StackBuf<65536>,
    sink: &mut Sink,
    t0: u64,
    freq: u64,
) -> (u32, u32, u64) {
    let section = super::pause_section();
    if !section.clean {
        pending.push_bytes(b"the game held a thread paused for 200 ms; sampled anyway\n");
    }
    let ctxs = &mut *core::ptr::addr_of_mut!(CTXS);
    let mut stopped = [false; MAX_THREADS];
    let mut have = [false; MAX_THREADS];
    let mut moved = [true; MAX_THREADS];
    let mut n = thread_count();
    for i in main_first(n, |i| thread_handle(i) == main) {
        let h = thread_handle(i);
        if h == 0 {
            continue;
        }
        if set_thread_activity(h, true) == 0 {
            stopped[i] = true;
            have[i] = get_thread_context3(ctxs[i].as_mut_ptr(), h) == 0;
        }
    }

    let (mut min_sp, mut written, mut steps) = (u64::MAX, 0u32, 0u32);
    let max_rounds = STEPS_MAX.load(Ordering::Relaxed);
    let slice_ns = SLICE.load(Ordering::Relaxed) as i64;
    'rounds: for _ in 0..max_rounds {
        steps += 1;
        let ms = (arm_get_system_tick() - t0) * 1000 / freq;
        if written >= MAX_LINES || ms >= MAX_MS {
            break;
        }
        let cur_n = thread_count();
        if cur_n > n {
            for j in n..cur_n {
                let h = thread_handle(j);
                if h != 0 && set_thread_activity(h, true) == 0 {
                    stopped[j] = true;
                    have[j] = get_thread_context3(ctxs[j].as_mut_ptr(), h) == 0;
                    moved[j] = true;
                }
            }
            n = cur_n;
        }
        for i in main_first(n, |i| thread_handle(i) == main) {
            if !stopped[i] || (!moved[i] && steps % 32 != 1) {
                continue;
            }
            let h = thread_handle(i);
            if h == 0 {
                stopped[i] = false;
                have[i] = false;
                continue;
            }
            if !have[i] {
                have[i] = get_thread_context3(ctxs[i].as_mut_ptr(), h) == 0;
                if !have[i] {
                    continue;
                }
            }
            let (old_pc, old_sp) = {
                let ctx = ctxs[i].assume_init_ref();
                if h == main {
                    min_sp = min_sp.min(ctx.sp);
                }
                let us = (arm_get_system_tick() - t0) * 1_000_000 / freq;
                let mut frames = [0u64; 12];
                let k = frame_chain(ctx, &mut frames);
                let mut line = StackBuf::<LINE>::new();
                let tls = if h == main { main_tls_words() } else { None };
                let unmapped = unmapped_mask(ctx);
                sample_line(&mut line, us, h, ctx, &frames[..k], tls, true, unmapped);
                pending.push_bytes(b"RR_RUN ");
                pending.push_bytes(line.as_bytes());
                written += 1;
                sink.flush_buf(pending);
                (ctx.pc, ctx.sp)
            };
            let _ = set_thread_activity(h, false);
            svcSleepThread(if moved[i] { slice_ns } else { 50_000 });
            let rc = set_thread_activity(h, true);
            if rc == INVALID_HANDLE {
                stopped[i] = false;
                have[i] = false;
                if h == main {
                    let _ = writeln!(pending, "main thread is gone (handle closed)");
                    break 'rounds;
                }
            } else if rc == 0 {
                have[i] = get_thread_context3(ctxs[i].as_mut_ptr(), h) == 0;
                if have[i] {
                    let new = ctxs[i].assume_init_ref();
                    moved[i] = (new.pc, new.sp) != (old_pc, old_sp);
                }
            }
        }
    }
    resume(&stopped, n, |_| true);
    drop(section);
    (written, steps, min_sp)
}

#[cfg(test)]
mod tests {
    use super::{contains, main_first, may_be_data_address, round_robin, slice_ns, steps, switch_line};

    #[test]
    fn the_main_thread_is_stopped_first() {
        let order: Vec<usize> = main_first(4, |i| i == 2).collect();
        assert_eq!(order, [2, 0, 1, 3]);
        let order: Vec<usize> = main_first(3, |_| false).collect();
        assert_eq!(order, [0, 1, 2]);
    }

    #[test]
    fn the_fourth_line_of_the_switch_file_gives_the_steps() {
        assert_eq!(steps(b"[init] 3/3\ncall_initializator done\n-\n20000000\n"), Some(20_000_000));
        assert_eq!(steps(b"a\nb\n-\n"), None);
        assert_eq!(steps(b"a\nb\n-\n0\n"), None);
        assert_eq!(steps(b"a\nb\n-\nmany\n"), None);
    }

    #[test]
    fn the_third_line_of_the_switch_file_gives_the_slice() {
        assert_eq!(slice_ns(b"presents=1\n-\n2000\n"), Some(2_000_000));
        assert_eq!(slice_ns(b"presents=1\r\n-\r\n 500 \r\n"), Some(500_000));
        assert_eq!(slice_ns(b"presents=1\n-\n"), None);
        assert_eq!(slice_ns(b"presents=1\n-\n0\n"), None);
        assert_eq!(slice_ns(b"presents=1\n-\nfast\n"), None);
        assert_eq!(switch_line(b"presents=1\n-\n2000\n", 1), b"");
    }

    #[test]
    fn the_switch_file_gives_a_trigger_text_or_none() {
        assert_eq!(switch_line(b"1\n", 0), b"");
        assert_eq!(switch_line(b"", 0), b"");
        assert_eq!(switch_line(b"  surfaceFmts raw \r\nsecond line", 0), b"surfaceFmts raw");
        assert!(contains(b"[vk-pass] surfaceFmts raw: n=1", b"surfaceFmts raw"));
        assert!(!contains(b"[vk-pass] surfaceCaps", b"surfaceFmts raw"));
        assert!(!contains(b"any line", b""));
    }

    #[test]
    fn the_second_line_of_the_switch_file_gives_the_fine_trigger() {
        let file = b"implemented: nvnCommandBufferSetPointSize\r\n x1=0x1040000 \n";
        assert_eq!(switch_line(file, 0), b"implemented: nvnCommandBufferSetPointSize");
        assert_eq!(switch_line(file, 1), b"x1=0x1040000");
        assert_eq!(switch_line(b"only one line\n", 1), b"");
        assert_eq!(switch_line(b"only one line", 1), b"");
        assert_eq!(switch_line(b"first\nx1\n", 1), b"");
        assert!(contains(b"[svc] call MapPhysicalMemory (0x2c) x0=0x604d400000 x1=0x1040000", switch_line(file, 1)));
    }

    #[test]
    fn a_pac_signed_return_address_is_a_code_address() {
        // The lr of a sample of Super Mario Bros. Wonder (run 2026-12-09-smbw2), signed with pacibsp.
        assert_eq!(super::super::return_address(0xa922_3980_09ed_5d34), 0x9ed_5d34);
        // An address without a code stays as it is.
        assert_eq!(super::super::return_address(0x73_dd07_c4f0), 0x73_dd07_c4f0);
    }

    #[test]
    fn the_fifth_line_of_the_switch_file_turns_on_round_robin() {
        assert!(round_robin(b"a\nb\n500\n1000\nrr\n"));
        assert!(round_robin(b"a\nb\n500\n1000\n rr \r\n"));
        assert!(!round_robin(b"a\nb\n500\n1000\n"));
        assert!(!round_robin(b"a\nb\n500\n1000\nother\n"));
    }

    #[test]
    fn small_numbers_and_kernel_addresses_are_not_checked_as_data_addresses() {
        // Run 2026-12-09-ssbu04: counters and bit masks beside heap pointers of the game.
        assert!(!may_be_data_address(0x917));
        assert!(!may_be_data_address(0x6148));
        assert!(!may_be_data_address(0xffff_ff80_0000_0000));
        assert!(may_be_data_address(0x3f_c5c5_23bc));
        assert!(may_be_data_address(0x40_0fee_2000));
    }
}
