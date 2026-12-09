//! The loader's side of the per-thread lock owner tag: the state, the kernel call for a thread id, the two hooks
//! of the SVC dispatch, the switch for a comparison run, and the log lines.
//!
//! The rules are in `kanso_svc::thread_tags`. In short: a thread that enters host code gets the host main
//! thread's thread variables at `TLS + 0x1E0`, and a thread the game created gets its own kernel handle in them
//! (`+0x1E4`). The host runtime tags its locks with that handle, and the kernel wakes a waiter only through the
//! thread the tag names.

use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use kanso_svc::thread_tags::{
    tail_has_magic, tail_is_host_ready, Swap, ThreadTagStats, ThreadTags, Who, ANOMALY_CLOSED_ACTIVE,
    ANOMALY_REGISTRY_FULL, ANOMALY_TID_FAILED, ANOMALY_UNKNOWN, REGISTRY_SLOTS,
};

use crate::ffi_switch::{s_isdir, stat, CStat, CUR_THREAD_HANDLE};
use crate::shims::core::log_rust_locked;

/// The game's threads and the tag each of them gets.
pub(crate) static TAGS: ThreadTags = ThreadTags::new();

/// The main-thread line for "the words are not the host's" is written.
const PROBE_CHANGE: u8 = 1;
/// The main-thread line for "the game runs" is written.
const PROBE_RUNNING: u8 = 2;
/// Which main-thread lines are written (`PROBE_*`).
static MAIN_PROBE: AtomicU8 = AtomicU8::new(0);

/// Asks the kernel for the id of the thread with this handle.
///
/// `svc 0x25` (GetThreadId): the handle goes in `w1`; the result comes in `w0` and the thread id in `x1`.
///
/// Never inlined: the call marks all registers a C call can change as changed, and the function that enters
/// host code must not pay for that (it would save the floating-point registers on every entry).
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[inline(never)]
fn thread_id_of(handle: u32) -> Option<u64> {
    let rc: u64;
    let tid: u64;
    unsafe {
        core::arch::asm!(
            "svc 0x25",
            inout("x0") 0u64 => rc,
            inout("x1") u64::from(handle) => tid,
            clobber_abi("C"),
        );
    }
    (rc as u32 == 0).then_some(tid)
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
std::thread_local! {
    /// What stands in for the kernel on the host: a test sets it for its own thread. Without it there is no
    /// thread id, as when the kernel call fails.
    static HOST_THREAD_ID_OF: core::cell::Cell<Option<fn(u32) -> Option<u64>>> =
        const { core::cell::Cell::new(None) };
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
fn thread_id_of(handle: u32) -> Option<u64> {
    HOST_THREAD_ID_OF.with(|f| f.get()).and_then(|f| f(handle))
}

/// The kernel thread id of the calling thread.
pub(crate) fn current_thread_id() -> Option<u64> {
    thread_id_of(CUR_THREAD_HANDLE)
}

/// The game created a thread with this handle. The thread does not run yet (the game starts it later), so it is
/// in the registry before it can enter host code.
///
/// Runs in the SVC dispatch, on the game's TLS and without the shim lock: atomics and one system call.
pub fn on_thread_created(handle: u32) {
    TAGS.thread_created(handle, thread_id_of(handle));
}

/// The game closes this handle. If it is a game thread's, the thread leaves the registry.
///
/// Runs in the SVC dispatch, on the game's TLS and without the shim lock: atomics only.
pub fn on_handle_closed(handle: u32) {
    if TAGS.handle_closed(handle) && thread_still_runs(handle) {
        CLOSED_ALIVE.fetch_add(1, Ordering::Relaxed);
    }
}

/// Thread handles the game closed while the thread had not ended.
///
/// Such a thread is an unknown thread from its next entry on (main's tag). A lock of host code that it took
/// with its own handle as tag before the close cannot be given to a waiter any more: the kernel no longer
/// knows the handle, and libnx ends the process (`svcBreak`) when the lock call fails. An SDK thread is
/// joined before its handle is closed, so the count is expected to stay 0; the heartbeat prints it.
static CLOSED_ALIVE: AtomicU32 = AtomicU32::new(0);

/// The count of [`CLOSED_ALIVE`].
pub fn closed_alive() -> u32 {
    CLOSED_ALIVE.load(Ordering::Relaxed)
}

/// Whether the thread of this handle has not ended. One system call with no wait: a thread handle is
/// signalled when its thread ended. Called before the kernel closes the handle.
fn thread_still_runs(handle: u32) -> bool {
    /// Kernel result "timed out": the handle is valid and not signalled.
    const TIMED_OUT: u32 = 0xEA01;
    let mut index = 0i32;
    // SAFETY: a raw system call on a handle the game still owns; it reads one handle and writes `index`.
    let rc = unsafe { crate::ffi_switch::svcWaitSynchronization(&mut index, &handle, 1, 0) };
    rc == TIMED_OUT
}

/// The TLS address of the game's main thread (0 before it is known).
pub fn main_tls() -> u64 {
    TAGS.main_key() as u64
}

/// Numbers for a status line.
pub fn stats() -> ThreadTagStats {
    TAGS.stats()
}

/// Reads the switch for a comparison run and writes which mode is on.
///
/// With the file `sdmc:/kanso/tag_main` every thread gets the main thread's words, as before the per-thread
/// tag. Called one time at start, by the main thread, which owns the shim lock.
///
/// # Safety
/// The caller must own the shim lock (the call reads the SD card and writes the log).
pub(crate) unsafe fn init_mode_locked() {
    let mut st = CStat::default();
    let tag_main = stat(c"sdmc:/kanso/tag_main".as_ptr(), &mut st) == 0 && !s_isdir(st.st_mode);
    TAGS.set_tag_main_mode(tag_main);
    if tag_main {
        log_rust_locked(format_args!(
            "[tag] mode=main: every thread gets the main thread's lock owner tag (sdmc:/kanso/tag_main is there) main_tls=0x{:x}",
            TAGS.main_key()
        ));
    } else {
        log_rust_locked(format_args!(
            "[tag] mode=own: each game thread gets its own handle as lock owner tag (no sdmc:/kanso/tag_main) main_tls=0x{:x}",
            TAGS.main_key()
        ));
    }
}

/// The end of a first entry into host code: the thread owns the shim lock and its words are in place, so a log
/// line is legal here. Writes the lines that are due; most of the time that is none, at the cost of two loads.
///
/// `saved` are the words the thread had at `TLS + 0x1E0`, `host_main` the host main thread's.
#[inline(always)]
pub(crate) fn after_swap(swap: &Swap, me: usize, saved: &[u64; 4], host_main: &[u64; 4]) {
    if swap.who == Who::Main {
        let seen = MAIN_PROBE.load(Ordering::Relaxed);
        if seen != (PROBE_CHANGE | PROBE_RUNNING)
            && ((seen & PROBE_CHANGE == 0 && !same_words(saved, host_main))
                || (seen & PROBE_RUNNING == 0 && TAGS.created() != 0))
        {
            main_probe(saved, host_main);
        }
    }
    if TAGS.has_anomalies() {
        report_anomalies(me, saved);
    }
}

/// `true` when the two sets of words are the same. Four compares in place, no call.
#[inline(always)]
fn same_words(a: &[u64; 4], b: &[u64; 4]) -> bool {
    ((a[0] ^ b[0]) | (a[1] ^ b[1]) | (a[2] ^ b[2]) | (a[3] ^ b[3])) == 0
}

/// Writes what the game had at `TLS + 0x1E0` on the main thread when it entered host code: one line the first
/// time the words are not the host's, and one line at the first entry after the game created a thread.
///
/// The allocator runs without the shim lock only when host code can use the words (`tail_is_host_ready`). The
/// game's SDK keeps the magic on the main thread but puts its own value at `+0x1F8`: the allocator takes the
/// lock there. These lines show the words and say which of the two holds.
#[cold]
#[inline(never)]
fn main_probe(saved: &[u64; 4], host_main: &[u64; 4]) {
    let seen = MAIN_PROBE.load(Ordering::Relaxed);
    let mut now = 0;
    if seen & PROBE_CHANGE == 0 && !same_words(saved, host_main) {
        now |= PROBE_CHANGE;
    }
    if seen & PROBE_RUNNING == 0 && TAGS.created() != 0 {
        now |= PROBE_RUNNING;
    }
    if now == 0 {
        return;
    }
    MAIN_PROBE.store(seen | now, Ordering::Relaxed);
    let when = match now {
        PROBE_CHANGE => "first entry with other words than the host's",
        PROBE_RUNNING => "first entry after the game created a thread",
        _ => "first entry with other words than the host's, and the game created a thread",
    };
    let lock = if tail_is_host_ready(saved, host_main) {
        "host code can use these words: the allocator runs without the shim lock on the main thread outside host code"
    } else if tail_has_magic(saved) {
        "magic is there but the words are the game's: the allocator takes the shim lock on the main thread outside host code"
    } else {
        "no magic: the allocator takes the shim lock on the main thread outside host code"
    };
    log_rust_locked(format_args!(
        "[tag] main thread words at 0x1E0 ({when}): game=[{:#x} {:#x} {:#x} {:#x}] host=[{:#x} {:#x} {:#x} {:#x}] {lock}",
        saved[0], saved[1], saved[2], saved[3],
        host_main[0], host_main[1], host_main[2], host_main[3],
    ));
}

/// Writes one line for each counter that left zero since the last call.
#[cold]
#[inline(never)]
fn report_anomalies(me: usize, saved: &[u64; 4]) {
    let bits = TAGS.take_anomalies();
    let s = TAGS.stats();
    if bits & ANOMALY_UNKNOWN != 0 {
        if s.first_unknown_key == me {
            log_rust_locked(format_args!(
                "[tag] anomaly: a thread the game did not create and that has no host thread variables entered host code: tls=0x{me:x} words=[{:#x} {:#x} {:#x} {:#x}]; it gets the main thread's lock owner tag",
                saved[0], saved[1], saved[2], saved[3],
            ));
        } else {
            log_rust_locked(format_args!(
                "[tag] anomaly: a thread the game did not create and that has no host thread variables entered host code: tls=0x{:x}; it gets the main thread's lock owner tag",
                s.first_unknown_key
            ));
        }
    }
    if bits & ANOMALY_REGISTRY_FULL != 0 {
        log_rust_locked(format_args!(
            "[tag] anomaly: the thread registry is full ({REGISTRY_SLOTS} threads, {} created): a new game thread gets the main thread's lock owner tag",
            s.created
        ));
    }
    if bits & ANOMALY_TID_FAILED != 0 {
        log_rust_locked(format_args!(
            "[tag] anomaly: the kernel gave no thread id (GetThreadId failed): that thread gets the main thread's lock owner tag"
        ));
    }
    if bits & ANOMALY_CLOSED_ACTIVE != 0 {
        log_rust_locked(format_args!(
            "[tag] anomaly: the game closed the handle of a thread while that thread ran host code with the handle as lock owner tag"
        ));
    }
}

/// Sets what the kernel call gives on this thread (host tests).
#[cfg(test)]
pub(crate) fn set_host_thread_id_of(f: Option<fn(u32) -> Option<u64>>) {
    HOST_THREAD_ID_OF.with(|c| c.set(f));
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanso_svc::svc_id;

    /// Handles and thread ids no other test uses.
    const H_A: u32 = 0x0077_0001;
    const TID_A: u64 = 0x7700_0000_0001;
    const H_B: u32 = 0x0077_0002;
    const TID_B: u64 = 0x7700_0000_0002;

    fn fake_kernel(handle: u32) -> Option<u64> {
        match handle {
            H_A => Some(TID_A),
            H_B => Some(TID_B),
            _ => None,
        }
    }

    #[test]
    fn created_thread_is_registered_and_closed_handle_is_removed() {
        set_host_thread_id_of(Some(fake_kernel));
        on_thread_created(H_A);
        assert_eq!(TAGS.handle_of(TID_A), Some(H_A));
        let epoch = stats().epoch;
        // A handle that is no game thread's changes nothing.
        on_handle_closed(0x0077_00FF);
        assert_eq!(TAGS.handle_of(TID_A), Some(H_A));
        on_handle_closed(H_A);
        assert_eq!(TAGS.handle_of(TID_A), None);
        assert_ne!(stats().epoch, epoch);
        set_host_thread_id_of(None);
    }

    #[test]
    fn close_handle_svc_removes_a_registered_thread() {
        set_host_thread_id_of(Some(fake_kernel));
        on_thread_created(H_B);
        assert_eq!(TAGS.handle_of(TID_B), Some(H_B));
        let mut regs = [0u64; 20];
        regs[0] = u64::from(H_B);
        // 0: the dispatch lets the kernel close the handle.
        let handled = unsafe { crate::svc::kanso_svc_dispatch(regs.as_mut_ptr(), svc_id::CLOSE_HANDLE) };
        assert_eq!(handled, 0);
        assert_eq!(TAGS.handle_of(TID_B), None);
        set_host_thread_id_of(None);
    }

    #[test]
    fn a_thread_without_a_kernel_answer_is_not_registered() {
        set_host_thread_id_of(None);
        let before = stats().tid_failures;
        on_thread_created(0x0077_0003);
        assert!(stats().tid_failures > before);
        on_handle_closed(0x0077_0003);
    }
}
