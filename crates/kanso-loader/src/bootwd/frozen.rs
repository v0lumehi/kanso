//! Frozen-thread watch (`sdmc:/kanso/wd_frozen`), for a game that dies late without a report.
//!
//! On Switch 2 a thread that faults stays where it faulted, with all its registers, until the system ends the
//! process some seconds later (Super Smash Bros. Ultimate: 2.8 s, run 2026-12-09-ssbu09). The dense phase finds
//! that thread but slows the game so much that a late death takes minutes and the game goes another way (run
//! ssbu14). This watch samples every game thread only every [`STEP_MS`] ms after the first frame, at full game
//! speed, and logs a thread whose registers did not change for [`FROZEN_MS`] ms while it is not in a kernel call:
//! its registers, the instructions at its pc, its callers, and which of its registers point at no memory, to
//! `sdmc:/kanso/wd_frozen.log`.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, Ordering};

use super::{frame_chain, get_thread_context3, read_u64_checked, set_thread_activity, ThreadContext, MAX_THREADS};
use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq, svcQueryMemory, svcSleepThread, MemoryInfo};
use crate::prof::StackBuf;
use crate::shims::core::log_rust;

/// How often the threads are sampled.
const STEP_MS: u64 = 20;
/// How long a thread must stay unchanged outside a kernel call to be logged.
const FROZEN_MS: u64 = 200;
/// Threads logged at most.
const MAX_REPORTS: u32 = 8;

static ARMED: AtomicBool = AtomicBool::new(false);

/// Arms the watch when the switch file exists. Called at the watchdog's start.
///
/// # Safety
/// Call when the card's file system is usable.
pub unsafe fn arm_from_file() {
    if crate::nso_loader::file_exists_non_dir("sdmc:/kanso/wd_frozen") {
        ARMED.store(true, Ordering::Release);
        log_rust(format_args!(
            "[boot-wd] frozen watch: on (sdmc:/kanso/wd_frozen); after the first frame each thread is sampled every {STEP_MS} ms"
        ));
    }
}

/// Whether a word is an `svc`: at or right before a sampled pc, the thread waits in the kernel and the same
/// registers mean nothing.
const fn is_svc(word: u32) -> bool {
    word & 0xffe0_001f == 0xd400_0001
}

/// What stays the same while a thread does not run: pc, sp, lr and all general registers.
fn fingerprint(ctx: &ThreadContext) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for v in ctx.x.iter().chain([ctx.fp, ctx.lr, ctx.sp, ctx.pc].iter()) {
        h = (h ^ v).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Per thread: the fingerprint, since when it is unchanged, and whether the thread was logged already.
#[derive(Clone, Copy, Default)]
struct Track {
    print: u64,
    since_ms: u64,
    logged: bool,
}

impl Track {
    /// Takes a new sample at `now_ms`; true when the thread is frozen now and was not logged before.
    fn step(&mut self, print: u64, in_kernel: bool, now_ms: u64) -> bool {
        if print != self.print || in_kernel {
            *self = Track { print, since_ms: now_ms, logged: self.logged && print == self.print };
            return false;
        }
        if self.logged || now_ms.saturating_sub(self.since_ms) < FROZEN_MS {
            return false;
        }
        self.logged = true;
        true
    }
}

/// The 32-bit word at `addr`, when it is mapped readable.
unsafe fn read_u32(addr: u64) -> Option<u32> {
    let w = read_u64_checked(addr & !7)?;
    Some((w >> ((addr & 4) * 8)) as u32)
}

/// Writes one frozen thread to `out`.
unsafe fn report(out: &mut StackBuf<4096>, handle: u32, ctx: &ThreadContext, frozen_ms: u64) {
    let mut frames = [0u64; 12];
    let k = frame_chain(ctx, &mut frames);
    let _ = writeln!(
        out,
        "thread 0x{handle:x} unchanged for {frozen_ms} ms outside a kernel call: pc=0x{:x} lr=0x{:x} sp=0x{:x} fp=0x{:x} ret={:x?}",
        ctx.pc,
        super::return_address(ctx.lr),
        ctx.sp,
        ctx.fp,
        &frames[..k]
    );
    let _ = writeln!(out, "  x0..x28={:x?}", &ctx.x);
    let code: [Option<u32>; 5] = core::array::from_fn(|i| read_u32(ctx.pc.wrapping_sub(8).wrapping_add(4 * i as u64)));
    let _ = writeln!(out, "  code at pc-8..pc+8={code:x?}");
    for (r, &v) in ctx.x.iter().enumerate() {
        if !(0x1000_0000..1u64 << 39).contains(&v) {
            continue;
        }
        let mut mi = MemoryInfo::default();
        let mut pi = 0u32;
        if svcQueryMemory(&mut mi, &mut pi, v) == 0 && (mi.type_ == 0 || mi.perm & 3 != 3) {
            let _ = writeln!(
                out,
                "  x{r}=0x{v:x} in block 0x{:x}+0x{:x} type=0x{:x} perm=0x{:x}",
                mi.addr, mi.size, mi.type_, mi.perm
            );
        }
    }
}

/// Runs the watch until the process ends, when it is armed. Call from the watchdog thread after the first frame.
///
/// # Safety
/// Call from the watchdog thread only.
pub unsafe fn watch_if_armed() {
    if !ARMED.load(Ordering::Acquire) {
        return;
    }
    // The report goes through an fs session of its own: the frozen thread can hold the shim lock that
    // `log_rust` takes (Smash's main thread replays NVN commands under it).
    let mut file = match super::rawfile::RawFile::create(c"/kanso/wd_frozen.log") {
        Ok(f) => f,
        Err(why) => {
            log_rust(format_args!("[boot-wd] frozen watch: cannot make the report file ({why})"));
            return;
        }
    };
    log_rust(format_args!("[boot-wd] frozen watch: running, reports go to sdmc:/kanso/wd_frozen.log"));
    let mut out = StackBuf::<4096>::new();
    let freq = arm_get_system_tick_freq().max(1);
    let mut tracks = [Track::default(); MAX_THREADS];
    let mut refusals = [Track::default(); MAX_THREADS];
    let mut ctx = core::mem::MaybeUninit::<ThreadContext>::zeroed();
    let mut reports = 0u32;
    while reports < MAX_REPORTS {
        svcSleepThread((STEP_MS * 1_000_000) as i64);
        let n = super::N_THREADS.load(Ordering::Acquire).min(MAX_THREADS);
        for i in 0..n {
            let track = &mut tracks[i];
            let h = super::THREADS[i].load(Ordering::Acquire);
            if h == 0 {
                continue;
            }
            let section = super::pause_section();
            let pause_rc = set_thread_activity(h, true);
            if pause_rc != 0 {
                // A thread that faulted may no longer be paused: its registers are read anyway, once it was
                // refused for long enough.
                drop(section);
                let now_ms = arm_get_system_tick() * 1000 / freq;
                if refusals[i].step(u64::from(pause_rc), false, now_ms) {
                    let ctx_rc = get_thread_context3(ctx.as_mut_ptr(), h);
                    out.clear();
                    let _ = writeln!(
                        out,
                        "thread 0x{h:x} refused to pause for {} ms: rc=0x{pause_rc:x}; reading its registers anyway: rc=0x{ctx_rc:x}",
                        now_ms - refusals[i].since_ms
                    );
                    if ctx_rc == 0 {
                        report(&mut out, h, ctx.assume_init_ref(), 0);
                    }
                    let _ = file.write(out.as_bytes());
                    reports += 1;
                }
                continue;
            }
            refusals[i] = Track::default();
            let ok = get_thread_context3(ctx.as_mut_ptr(), h) == 0;
            let _ = set_thread_activity(h, false);
            drop(section);
            if !ok {
                continue;
            }
            let c = ctx.assume_init_ref();
            // A waiting thread's pc is the `svc` itself on Switch 2 (run 2026-12-09-ssbu15: every thread in Kanso's
            // SVC stubs was reported), elsewhere the word after it.
            let in_kernel = read_u32(c.pc).is_some_and(is_svc) || read_u32(c.pc.wrapping_sub(4)).is_some_and(is_svc);
            let now_ms = arm_get_system_tick() * 1000 / freq;
            if track.step(fingerprint(c), in_kernel, now_ms) {
                out.clear();
                report(&mut out, h, c, now_ms - track.since_ms);
                let _ = file.write(out.as_bytes());
                reports += 1;
            }
        }
    }
    file.close();
    log_rust(format_args!("[boot-wd] frozen watch: {reports} threads logged, done"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_svc_instruction_is_recognised() {
        assert!(is_svc(0xd400_0001));
        assert!(is_svc(0xd400_0661)); // svc 0x33
        assert!(!is_svc(0xd65f_03c0)); // ret
        assert!(!is_svc(0xd400_0002)); // hvc
    }

    #[test]
    fn a_thread_is_logged_once_after_it_stayed_unchanged_outside_the_kernel() {
        let mut t = Track::default();
        assert!(!t.step(7, false, 0));
        assert!(!t.step(7, false, FROZEN_MS - 1));
        assert!(t.step(7, false, FROZEN_MS));
        assert!(!t.step(7, false, FROZEN_MS * 3));
        let mut w = Track::default();
        assert!(!w.step(9, true, 0));
        assert!(!w.step(9, true, FROZEN_MS * 5));
        let mut m = Track::default();
        assert!(!m.step(1, false, 0));
        assert!(!m.step(2, false, FROZEN_MS));
        assert!(!m.step(2, false, FROZEN_MS + 10));
        assert!(m.step(2, false, FROZEN_MS * 2));
    }
}
