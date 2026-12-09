//! A thread that waits too long for one of the loader's spin locks raises the priority of the thread that holds
//! it, until the holder releases the lock.
//!
//! The loader's locks put threads in a queue the game does not know of. Runs 2026-12-09-ssbu24, -25 and -27
//! (Super Smash Bros. Ultimate) froze for seconds the same way: a job thread of priority 51 that the game had put
//! on core 0 took `NVN_TABLES` and was then preempted by the main thread (priority 44, core 0), which polled for
//! its jobs at full load. The thread that owned the shim lock (core 1) waited for `NVN_TABLES`, and the main
//! thread waited for that thread's job. The holder got 1 ms of CPU time in 6 s. On the console there is no such
//! queue between the two threads, so the game never waits there.
//!
//! The kernel lends a waiter's priority only to the owner of a lock it arbitrates, and a thread of the same
//! priority as the poller would still not run. So the waiter gives the holder [`BOOST_PRIORITY`], above every
//! priority a game may use, and the holder puts its own priority back when it releases the lock.
//!
//! The rules of who puts the priority back are in [`HolderBoost`] and run in host tests with a stand-in kernel.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The priority a holder gets: the highest the NPDM of a Switch 1 game allows (the boot watchdog runs at it).
pub const BOOST_PRIORITY: i32 = 0x1C;

/// Rounds of the spin lock's wait loop before a waiter raises the holder: 8 rounds without a sleep, then naps
/// of 10 us, so about 1 ms.
pub const BOOST_AFTER_ROUNDS: u32 = 100;

/// The kernel calls for thread priorities.
pub trait PrioKernel {
    /// The priority of the thread with this handle.
    fn priority(&self, handle: u32) -> Option<i32>;
    /// Sets the priority of the thread with this handle. `true` on success.
    fn set_priority(&self, handle: u32, priority: i32) -> bool;
}

/// Boosts made and boosts the waiter had to take back, for the hang dump.
static BOOSTS: AtomicU32 = AtomicU32::new(0);
static TAKEN_BACK: AtomicU32 = AtomicU32::new(0);
static NO_HANDLE: AtomicU32 = AtomicU32::new(0);

/// The boost of one lock: the holder's handle and its own priority, 0 when the holder runs at its own priority.
pub struct HolderBoost {
    record: AtomicU64,
}

impl Default for HolderBoost {
    fn default() -> Self {
        Self::new()
    }
}

const fn pack(handle: u32, priority: i32) -> u64 {
    ((handle as u64) << 32) | (priority as u32 as u64)
}

const fn unpack(record: u64) -> (u32, i32) {
    ((record >> 32) as u32, record as u32 as i32)
}

impl HolderBoost {
    pub const fn new() -> Self {
        Self { record: AtomicU64::new(0) }
    }

    /// Called by a waiter: raises the holder with `handle`. `still_held` tells whether the lock is held now.
    ///
    /// The holder can release the lock and put its priority back at any point of this call. When that may have
    /// happened before the raise, the waiter puts the priority back itself: a second put-back does no harm, a
    /// holder that keeps [`BOOST_PRIORITY`] would starve the game.
    pub fn raise<K: PrioKernel>(&self, kernel: &K, handle: u32, still_held: impl Fn() -> bool) {
        if handle == 0 || !still_held() {
            return;
        }
        let Some(own) = kernel.priority(handle) else {
            return;
        };
        if own <= BOOST_PRIORITY {
            return;
        }
        let record = pack(handle, own);
        if self.record.compare_exchange(0, record, Ordering::SeqCst, Ordering::Relaxed).is_err() {
            // Another waiter raised the holder already.
            return;
        }
        if !kernel.set_priority(handle, BOOST_PRIORITY) {
            let _ = self.record.compare_exchange(record, 0, Ordering::SeqCst, Ordering::Relaxed);
            return;
        }
        BOOSTS.fetch_add(1, Ordering::Relaxed);
        // The holder takes the record only after it released the lock. A lock that is still held and a record
        // that is still there: the holder has not taken it, and it will put the priority back after this raise.
        if still_held() && self.record.load(Ordering::SeqCst) == record {
            return;
        }
        let _ = self.record.compare_exchange(record, 0, Ordering::SeqCst, Ordering::Relaxed);
        kernel.set_priority(handle, own);
        TAKEN_BACK.fetch_add(1, Ordering::Relaxed);
    }

    /// Called by the holder after it released the lock: puts its priority back when a waiter raised it.
    #[inline(always)]
    pub fn on_released<K: PrioKernel>(&self, kernel: &K) {
        if self.record.load(Ordering::SeqCst) != 0 {
            self.put_back(kernel);
        }
    }

    #[cold]
    #[inline(never)]
    fn put_back<K: PrioKernel>(&self, kernel: &K) {
        let record = self.record.swap(0, Ordering::SeqCst);
        if record != 0 {
            let (handle, own) = unpack(record);
            kernel.set_priority(handle, own);
        }
    }
}

/// The kernel of the console.
pub struct Horizon;

impl PrioKernel for Horizon {
    fn priority(&self, handle: u32) -> Option<i32> {
        let mut priority = -1i32;
        // SAFETY: a system call that writes one integer.
        let rc = unsafe { crate::ffi_switch::svcGetThreadPriority(&mut priority, handle) };
        (rc == 0).then_some(priority)
    }

    fn set_priority(&self, handle: u32, priority: i32) -> bool {
        // SAFETY: a system call without pointers.
        unsafe { crate::ffi_switch::svcSetThreadPriority(handle, priority as u32) == 0 }
    }
}

/// The kernel handle of the thread whose TLS is at `tls`, when it is the game's main thread or a game thread in
/// the registry; 0 when it is not known.
///
/// A thread in host code carries libnx's thread words at `TLS + 0x1E0` (magic, then its handle). A game thread
/// outside host code has its SDK thread object at `TLS + 0x1F8`, with the handle at `+0x1B0` (the SDK's mutex
/// takes its owner tag from there). The handle must name a thread the loader knows; a layout of another SDK
/// gives a value that does not, and then nothing is raised.
///
/// # Safety
/// `tls` is 0 or the TLS address of a thread of this process. Runs only on a waiter's slow path.
pub unsafe fn holder_handle(tls: usize) -> u32 {
    let handle = if tls == 0 { 0 } else { handle_from_tls(tls) };
    let known = handle != 0
        && (handle == crate::bootwd::main_thread_handle() || crate::shims::thread_tags::TAGS.is_game_thread(handle));
    if known {
        handle
    } else {
        NO_HANDLE.fetch_add(1, Ordering::Relaxed);
        0
    }
}

unsafe fn handle_from_tls(tls: usize) -> u32 {
    let words = core::ptr::read_volatile((tls + 0x1E0) as *const u64);
    if words as u32 == kanso_svc::thread_tags::THREADVARS_MAGIC {
        return (words >> 32) as u32;
    }
    let object = core::ptr::read_volatile((tls + 0x1F8) as *const u64);
    if object == 0 || object % 8 != 0 || !readable(object + 0x1B0, 4) {
        return 0;
    }
    core::ptr::read_volatile((object + 0x1B0) as *const u32)
}

unsafe fn readable(addr: u64, len: u64) -> bool {
    let mut info = crate::ffi_switch::MemoryInfo {
        addr: 0,
        size: 0,
        type_: 0,
        attr: 0,
        perm: 0,
        ipc_refcount: 0,
        device_refcount: 0,
        padding: 0,
    };
    let mut page = 0u32;
    if crate::ffi_switch::svcQueryMemory(&mut info, &mut page, addr) != 0 {
        return false;
    }
    info.type_ != 0 && info.perm & 1 != 0 && addr.saturating_add(len) <= info.addr.saturating_add(info.size)
}

/// `[boost] raised=N taken_back=N no_handle=N`, for the hang dump.
pub fn report(sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
    sink(format_args!(
        "[boost] holders raised={} taken back by the waiter={} holder not known={}",
        BOOSTS.load(Ordering::Relaxed),
        TAKEN_BACK.load(Ordering::Relaxed),
        NO_HANDLE.load(Ordering::Relaxed)
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::{Cell, RefCell};
    use std::vec::Vec;

    /// A kernel with one thread: its priority, and every call to set it.
    struct Stand {
        priority: Cell<i32>,
        sets: RefCell<Vec<i32>>,
        on_set: Cell<Option<fn()>>,
    }

    impl Stand {
        fn new(priority: i32) -> Self {
            Self { priority: Cell::new(priority), sets: RefCell::new(Vec::new()), on_set: Cell::new(None) }
        }
    }

    impl PrioKernel for Stand {
        fn priority(&self, _handle: u32) -> Option<i32> {
            Some(self.priority.get())
        }
        fn set_priority(&self, _handle: u32, priority: i32) -> bool {
            self.priority.set(priority);
            self.sets.borrow_mut().push(priority);
            if let Some(f) = self.on_set.take() {
                f();
            }
            true
        }
    }

    #[test]
    fn a_raised_holder_gets_its_own_priority_back_when_it_releases_the_lock() {
        let kernel = Stand::new(51);
        let boost = HolderBoost::new();
        boost.raise(&kernel, 0x4e81e9, || true);
        assert_eq!(kernel.priority.get(), BOOST_PRIORITY);
        boost.on_released(&kernel);
        assert_eq!(kernel.priority.get(), 51);
        boost.on_released(&kernel);
        assert_eq!(*kernel.sets.borrow(), [BOOST_PRIORITY, 51]);
    }

    #[test]
    fn a_holder_that_released_the_lock_during_the_raise_does_not_keep_the_raised_priority() {
        std::thread_local! {
            static HELD: Cell<bool> = const { Cell::new(true) };
            static BOOST: HolderBoost = const { HolderBoost::new() };
            static KERNEL: Stand = Stand::new(51);
        }
        // The holder releases the lock and puts its priority back while the waiter's raise is in the kernel.
        fn holder_releases() {
            HELD.with(|h| h.set(false));
            BOOST.with(|b| KERNEL.with(|k| b.on_released(k)));
        }
        KERNEL.with(|k| k.on_set.set(Some(holder_releases)));
        BOOST.with(|b| KERNEL.with(|k| b.raise(k, 0x4e81e9, || HELD.with(Cell::get))));
        KERNEL.with(|k| assert_eq!(k.priority.get(), 51));
        BOOST.with(|b| assert_eq!(b.record.load(Ordering::SeqCst), 0));
    }

    #[test]
    fn a_holder_that_released_the_lock_before_the_raise_is_put_back_by_the_waiter() {
        let kernel = Stand::new(51);
        let boost = HolderBoost::new();
        let held = Cell::new(true);
        // The lock is free again by the time the waiter looks after the raise.
        kernel.on_set.set(None);
        let calls = Cell::new(0);
        boost.raise(&kernel, 0x4e81e9, || {
            calls.set(calls.get() + 1);
            calls.get() == 1 && held.get()
        });
        assert_eq!(kernel.priority.get(), 51);
        assert_eq!(boost.record.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_holder_at_a_high_priority_already_or_without_a_handle_is_not_touched() {
        let kernel = Stand::new(BOOST_PRIORITY);
        let boost = HolderBoost::new();
        boost.raise(&kernel, 0x4e81e9, || true);
        boost.raise(&kernel, 0, || true);
        assert!(kernel.sets.borrow().is_empty());
    }

    #[test]
    fn a_second_waiter_does_not_raise_again_and_the_put_back_restores_the_first_priority() {
        let kernel = Stand::new(51);
        let boost = HolderBoost::new();
        boost.raise(&kernel, 0x4e81e9, || true);
        boost.raise(&kernel, 0x4e81e9, || true);
        boost.on_released(&kernel);
        assert_eq!(*kernel.sets.borrow(), [BOOST_PRIORITY, 51]);
    }
}
