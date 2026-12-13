//! The word of the shim lock (the one lock around host code) and the rules for it.
//!
//! The word has the layout the kernel arbitrates, which is also the layout of the host runtime's mutex:
//! the owner's thread handle, and bit 30 when a thread waits in the kernel. A waiter that gives the kernel
//! the owner's handle sleeps there without CPU time, and the kernel lends the owner the waiter's priority
//! until the owner releases the lock. Without that, a waiter of a higher priority that looks again every
//! microsecond keeps a core, and an owner of a lower priority does not run (measured on Octopath Traveler II:
//! the owner got 55 ms of CPU time in 31 s while two waiters and one busy thread had the three cores).
//!
//! A thread takes the free lock with one compare-and-swap, before it knows its own handle: the word is
//! [`LOCK_BUSY`] then. The owner writes its handle a moment later ([`ShimLock::publish`]), when it has it
//! at no cost. A waiter that sees [`LOCK_BUSY`] looks again after a short sleep; a waiter that sees a handle
//! waits in the kernel. A thread without a known handle never waits in the kernel and its handle is never in
//! the word: for such threads the lock is as it was before this module.
//!
//! The kernel calls are behind [`LockKernel`], so the rules run in host tests with a stand-in.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// The lock is free.
pub const LOCK_FREE: u32 = 0;
/// The lock is taken and the owner's handle is not in the word. Not a handle (see [`is_thread_handle`]).
pub const LOCK_BUSY: u32 = 1;
/// A thread waits for the lock in the kernel (the kernel's "has listeners" bit).
pub const LOCK_WAITERS: u32 = 0x4000_0000;

/// Whether `handle` can be a thread handle of this process: a table index in the low 15 bits and a count
/// that is not zero above them, below bit 30. The pseudo handles (`0xFFFF8000`, `0xFFFF8001`) are not.
pub const fn is_thread_handle(handle: u32) -> bool {
    handle >= 0x8000 && handle & 0xC000_0000 == 0
}

/// The kernel calls the lock needs.
pub trait LockKernel {
    /// `svcArbitrateLock`: sleep until the owner hands the lock at `word` to this thread. Returns at once
    /// with 0 when the word is not `owner | LOCK_WAITERS`. 0 is success.
    fn arbitrate_lock(&self, owner: u32, word: &AtomicU32, me: u32) -> u32;
    /// `svcArbitrateUnlock`: give the lock at `word` to the waiter of the highest priority (the kernel
    /// writes that waiter's handle to the word), or write 0 when no thread waits. 0 is success.
    fn arbitrate_unlock(&self, word: &AtomicU32) -> u32;
    /// A short sleep before the caller looks at the word again.
    fn nap(&self);
    /// Sleeps for `ns` nanoseconds before the caller looks at the word again.
    /// Defaults to [`Self::nap`] for stand-ins that do not distinguish durations.
    fn nap_ns(&self, _ns: u64) {
        self.nap();
    }
}

/// Numbers that say how threads waited for the lock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShimLockStats {
    /// `true`: no handle goes into the word, every waiter looks again after a short sleep.
    pub spin_only: bool,
    /// Waits in the kernel.
    pub kernel_waits: u64,
    /// Short sleeps of waiters that could not wait in the kernel.
    pub naps: u64,
    /// Kernel calls that failed (the owner's handle was not valid any more, for example).
    pub kernel_errors: u32,
}

/// The lock word and its counters.
pub struct ShimLock {
    word: AtomicU32,
    spin_only: AtomicBool,
    kernel_waits: AtomicU64,
    naps: AtomicU64,
    kernel_errors: AtomicU32,
}

impl Default for ShimLock {
    fn default() -> Self {
        Self::new()
    }
}

impl ShimLock {
    pub const fn new() -> Self {
        Self {
            word: AtomicU32::new(LOCK_FREE),
            spin_only: AtomicBool::new(false),
            kernel_waits: AtomicU64::new(0),
            naps: AtomicU64::new(0),
            kernel_errors: AtomicU32::new(0),
        }
    }

    /// `true`: the lock is as it was before this module (for a comparison run).
    pub fn set_spin_only(&self, on: bool) {
        self.spin_only.store(on, Ordering::Release);
    }

    /// The word as it is now (for a status line).
    pub fn word(&self) -> u32 {
        self.word.load(Ordering::Relaxed)
    }

    /// Takes the lock when it is free. `true` when the caller owns it now.
    #[inline(always)]
    pub fn try_acquire(&self) -> bool {
        self.word.compare_exchange(LOCK_FREE, LOCK_BUSY, Ordering::Acquire, Ordering::Relaxed).is_ok()
    }

    /// Waits until the caller owns the lock. Call it after [`ShimLock::try_acquire`] gave `false`.
    ///
    /// `own_handle` gives the caller's thread handle, or 0 when it is not known. It is asked one time, and
    /// only when the caller could wait in the kernel.
    pub fn acquire_slow<K: LockKernel>(&self, kernel: &K, own_handle: impl FnOnce() -> u32) {
        let mut own_handle = Some(own_handle);
        // 0 until asked; `u32::MAX` when the caller has no handle the kernel can use.
        let mut me = 0u32;
        let mut nap_ns = 1_000u64;
        loop {
            let value = self.word.load(Ordering::Relaxed);
            if value == LOCK_FREE {
                if self.try_acquire() {
                    return;
                }
                continue;
            }
            if value == LOCK_BUSY || self.spin_only.load(Ordering::Relaxed) {
                self.nap_for(kernel, nap_ns);
                nap_ns = (nap_ns * 2).min(1_000_000);
                continue;
            }
            if me == 0 {
                let handle = own_handle.take().map_or(0, |f| f());
                me = if is_thread_handle(handle) { handle } else { u32::MAX };
            }
            let owner = value & !LOCK_WAITERS;
            if me == u32::MAX || me == owner {
                // No handle, or the word names this thread while it does not own the lock (a handle that
                // the kernel gave to a new thread): do not wait in the kernel.
                self.nap_for(kernel, nap_ns);
                nap_ns = (nap_ns * 2).min(1_000_000);
                continue;
            }
            if value & LOCK_WAITERS == 0
                && self
                    .word
                    .compare_exchange(value, value | LOCK_WAITERS, Ordering::Relaxed, Ordering::Relaxed)
                    .is_err()
            {
                continue;
            }
            self.kernel_waits.fetch_add(1, Ordering::Relaxed);
            if kernel.arbitrate_lock(owner, &self.word, me) != 0 {
                self.kernel_errors.fetch_add(1, Ordering::Relaxed);
                self.nap_for(kernel, nap_ns);
                nap_ns = (nap_ns * 2).min(1_000_000);
                continue;
            }
            nap_ns = 1_000;
            if self.word.load(Ordering::Acquire) & !LOCK_WAITERS == me {
                // The owner gave the lock to this thread; the handle is in the word already.
                return;
            }
        }
    }

    fn nap_for<K: LockKernel>(&self, kernel: &K, ns: u64) {
        self.naps.fetch_add(1, Ordering::Relaxed);
        kernel.nap_ns(ns);
    }

    /// The owner tells its thread handle (0 when it is not known), so that the next waiter can wait in the
    /// kernel. Only the owner calls this.
    #[inline(always)]
    pub fn publish(&self, handle: u32) {
        if is_thread_handle(handle) && !self.spin_only.load(Ordering::Relaxed) {
            // Fails when the word has the handle already (the lock came from the kernel).
            let _ = self.word.compare_exchange(LOCK_BUSY, handle, Ordering::Release, Ordering::Relaxed);
        }
    }

    /// Releases the lock. Only the owner calls this.
    #[inline(always)]
    pub fn release<K: LockKernel>(&self, kernel: &K) {
        let mut value = self.word.load(Ordering::Relaxed);
        loop {
            if value & LOCK_WAITERS != 0 {
                self.release_to_waiter(kernel);
                return;
            }
            match self.word.compare_exchange_weak(value, LOCK_FREE, Ordering::Release, Ordering::Relaxed) {
                Ok(_) => return,
                Err(now) => value = now,
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn release_to_waiter<K: LockKernel>(&self, kernel: &K) {
        if kernel.arbitrate_unlock(&self.word) != 0 {
            // The kernel did not take the word. Free it: a waiter in the kernel would stay there, and a
            // free word at least lets every other thread go on. The count makes it visible.
            self.kernel_errors.fetch_add(1, Ordering::Relaxed);
            self.word.store(LOCK_FREE, Ordering::Release);
        }
    }

    pub fn stats(&self) -> ShimLockStats {
        ShimLockStats {
            spin_only: self.spin_only.load(Ordering::Relaxed),
            kernel_waits: self.kernel_waits.load(Ordering::Relaxed),
            naps: self.naps.load(Ordering::Relaxed),
            kernel_errors: self.kernel_errors.load(Ordering::Relaxed),
        }
    }
}
