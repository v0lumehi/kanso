//! Tests for `kanso_svc::shim_lock`: the lock word's rules, against a stand-in for the kernel that keeps
//! the waiters of each owner as the kernel does.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use kanso_svc::shim_lock::{is_thread_handle, LockKernel, ShimLock, LOCK_BUSY, LOCK_FREE, LOCK_WAITERS};

const INVALID_HANDLE: u32 = 0xE401;

std::thread_local! {
    /// The handle of the thread that runs now, as the stand-in kernel knows it.
    static CURRENT: Cell<u32> = const { Cell::new(0) };
}

struct Waiter {
    owner: u32,
    tag: u32,
    woken: bool,
}

/// The kernel's side of the lock: who waits for which owner. The word is read and written under one mutex,
/// as the kernel does it under its scheduler lock.
#[derive(Default)]
struct FakeKernel {
    waiters: Mutex<Vec<Waiter>>,
    wake: Condvar,
    /// Handles the kernel does not know.
    closed: Mutex<Vec<u32>>,
    naps: AtomicU64,
    nap_durations: Mutex<Vec<u64>>,
}

impl LockKernel for FakeKernel {
    fn arbitrate_lock(&self, owner: u32, word: &AtomicU32, me: u32) -> u32 {
        let mut waiters = self.waiters.lock().unwrap();
        if word.load(Ordering::SeqCst) != owner | LOCK_WAITERS {
            return 0;
        }
        if self.closed.lock().unwrap().contains(&owner) {
            return INVALID_HANDLE;
        }
        waiters.push(Waiter { owner, tag: me, woken: false });
        loop {
            waiters = self.wake.wait(waiters).unwrap();
            if let Some(i) = waiters.iter().position(|w| w.tag == me && w.woken) {
                waiters.remove(i);
                return 0;
            }
        }
    }

    fn arbitrate_unlock(&self, word: &AtomicU32) -> u32 {
        let mut waiters = self.waiters.lock().unwrap();
        let current = CURRENT.with(Cell::get);
        let mine: Vec<usize> =
            (0..waiters.len()).filter(|&i| waiters[i].owner == current && !waiters[i].woken).collect();
        let Some(&next) = mine.first() else {
            word.store(LOCK_FREE, Ordering::SeqCst);
            return 0;
        };
        let next_tag = waiters[next].tag;
        waiters[next].woken = true;
        // The other waiters wait for the new owner from now on.
        for &i in &mine[1..] {
            waiters[i].owner = next_tag;
        }
        let more = if mine.len() > 1 { LOCK_WAITERS } else { 0 };
        word.store(next_tag | more, Ordering::SeqCst);
        self.wake.notify_all();
        0
    }

    fn nap(&self) {
        self.naps.fetch_add(1, Ordering::Relaxed);
        std::thread::yield_now();
    }

    fn nap_ns(&self, ns: u64) {
        self.nap_durations.lock().unwrap().push(ns);
        self.naps.fetch_add(1, Ordering::Relaxed);
        std::thread::yield_now();
    }
}

/// A counter that only the owner of the lock may change: a lost update shows two owners at one time.
struct Guarded(std::cell::UnsafeCell<u64>);
unsafe impl Sync for Guarded {}

fn run_threads(handles: &[u32], rounds: u64, spin_only: bool) -> (Arc<ShimLock>, Arc<FakeKernel>) {
    let lock = Arc::new(ShimLock::new());
    lock.set_spin_only(spin_only);
    let kernel = Arc::new(FakeKernel::default());
    let shared = Arc::new(Guarded(std::cell::UnsafeCell::new(0)));
    let mut joins = Vec::new();
    for &handle in handles {
        let (lock, kernel, shared) = (lock.clone(), kernel.clone(), shared.clone());
        joins.push(std::thread::spawn(move || {
            CURRENT.with(|c| c.set(handle));
            for _ in 0..rounds {
                if !lock.try_acquire() {
                    lock.acquire_slow(&*kernel, || handle);
                }
                lock.publish(handle);
                // SAFETY: only the owner of the lock is here.
                unsafe {
                    let value = shared.0.get();
                    let seen = *value;
                    std::hint::spin_loop();
                    *value = seen + 1;
                }
                lock.release(&*kernel);
            }
        }));
    }
    for join in joins {
        join.join().unwrap();
    }
    // SAFETY: all threads ended.
    assert_eq!(unsafe { *shared.0.get() }, handles.len() as u64 * rounds);
    assert_eq!(lock.word(), LOCK_FREE);
    assert!(kernel.waiters.lock().unwrap().is_empty());
    (lock, kernel)
}

#[test]
fn a_thread_handle_is_told_from_the_other_values() {
    assert!(is_thread_handle(0x81ff));
    assert!(is_thread_handle(0x005f_01b0));
    assert!(!is_thread_handle(LOCK_FREE));
    assert!(!is_thread_handle(LOCK_BUSY));
    // The pseudo handles for "this thread" and "this process".
    assert!(!is_thread_handle(0xFFFF_8000));
    assert!(!is_thread_handle(0xFFFF_8001));
    assert!(!is_thread_handle(0x81ff | LOCK_WAITERS));
}

#[test]
fn the_free_lock_is_taken_and_released_without_the_kernel() {
    let lock = ShimLock::new();
    let kernel = FakeKernel::default();
    assert!(lock.try_acquire());
    assert_eq!(lock.word(), LOCK_BUSY);
    assert!(!lock.try_acquire());
    lock.publish(0x81ff);
    assert_eq!(lock.word(), 0x81ff);
    lock.release(&kernel);
    assert_eq!(lock.word(), LOCK_FREE);
    assert_eq!(lock.stats().kernel_waits, 0);
    assert_eq!(lock.stats().kernel_errors, 0);
}

#[test]
fn an_owner_without_a_handle_leaves_the_word_busy() {
    let lock = ShimLock::new();
    let kernel = FakeKernel::default();
    assert!(lock.try_acquire());
    lock.publish(0);
    assert_eq!(lock.word(), LOCK_BUSY);
    lock.publish(0xFFFF_8000);
    assert_eq!(lock.word(), LOCK_BUSY);
    lock.release(&kernel);
    assert_eq!(lock.word(), LOCK_FREE);
}

#[test]
fn threads_with_handles_wait_in_the_kernel_and_never_own_the_lock_together() {
    let handles = [0x8101, 0x8202, 0x8303, 0x8404, 0x8505, 0x8606];
    let (lock, _) = run_threads(&handles, 4000, false);
    assert_eq!(lock.stats().kernel_errors, 0);
}

#[test]
fn threads_without_a_handle_share_the_lock_with_threads_that_have_one() {
    // 0: a thread whose handle is not known. It never waits in the kernel.
    let handles = [0x8101, 0, 0x8303, 0, 0x8505];
    let (lock, _) = run_threads(&handles, 4000, false);
    assert_eq!(lock.stats().kernel_errors, 0);
}

#[test]
fn spin_only_never_asks_the_kernel() {
    let handles = [0x8101, 0x8202, 0x8303, 0x8404];
    let (lock, _) = run_threads(&handles, 4000, true);
    let stats = lock.stats();
    assert!(stats.spin_only);
    assert_eq!(stats.kernel_waits, 0);
}

#[test]
fn a_waiter_goes_on_when_the_kernel_does_not_know_the_owner() {
    let lock = Arc::new(ShimLock::new());
    let kernel = Arc::new(FakeKernel::default());
    kernel.closed.lock().unwrap().push(0x8101);
    assert!(lock.try_acquire());
    lock.publish(0x8101);
    let waiter = {
        let (lock, kernel) = (lock.clone(), kernel.clone());
        std::thread::spawn(move || {
            CURRENT.with(|c| c.set(0x8202));
            lock.acquire_slow(&*kernel, || 0x8202);
            lock.publish(0x8202);
            lock.release(&*kernel);
        })
    };
    // The waiter asks the kernel, gets the error and sleeps; let it do that at least one time.
    while lock.stats().kernel_errors == 0 {
        std::thread::yield_now();
    }
    CURRENT.with(|c| c.set(0x8101));
    lock.release(&*kernel);
    waiter.join().unwrap();
    assert_eq!(lock.word(), LOCK_FREE);
    assert!(lock.stats().kernel_errors >= 1);
}

#[test]
fn the_lock_from_the_kernel_carries_the_new_owners_handle() {
    let lock = Arc::new(ShimLock::new());
    let kernel = Arc::new(FakeKernel::default());
    CURRENT.with(|c| c.set(0x8101));
    assert!(lock.try_acquire());
    lock.publish(0x8101);
    let seen = Arc::new(AtomicU32::new(0));
    let waiter = {
        let (lock, kernel, seen) = (lock.clone(), kernel.clone(), seen.clone());
        std::thread::spawn(move || {
            CURRENT.with(|c| c.set(0x8202));
            lock.acquire_slow(&*kernel, || 0x8202);
            seen.store(lock.word(), Ordering::SeqCst);
            lock.publish(0x8202);
            lock.release(&*kernel);
        })
    };
    while kernel.waiters.lock().unwrap().is_empty() {
        std::thread::yield_now();
    }
    assert_eq!(lock.word(), 0x8101 | LOCK_WAITERS);
    lock.release(&*kernel);
    waiter.join().unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 0x8202);
    assert_eq!(lock.word(), LOCK_FREE);
    assert_eq!(lock.stats().kernel_waits, 1);
}

#[test]
fn busy_waiter_backs_off_nap_duration_to_one_millisecond() {
    let lock = Arc::new(ShimLock::new());
    let kernel = Arc::new(FakeKernel::default());
    CURRENT.with(|c| c.set(0x8101));
    assert!(lock.try_acquire());
    let waiter = {
        let (lock, kernel) = (lock.clone(), kernel.clone());
        std::thread::spawn(move || {
            CURRENT.with(|c| c.set(0x8202));
            lock.acquire_slow(&*kernel, || 0x8202);
            lock.publish(0x8202);
            lock.release(&*kernel);
        })
    };
    while kernel.nap_durations.lock().unwrap().iter().filter(|&&d| d == 1_000_000).count() < 2 {
        std::thread::yield_now();
    }
    lock.release(&*kernel);
    waiter.join().unwrap();
    let durs = kernel.nap_durations.lock().unwrap().clone();
    assert!(durs.len() >= 12, "expected exponential backoff up to 1 ms, got {durs:?}");
    assert_eq!(durs[0], 1_000);
    for (i, w) in durs.windows(2).enumerate() {
        let expected = (w[0] * 2).min(1_000_000);
        assert_eq!(w[1], expected, "step {i}: {durs:?}");
    }
    assert_eq!(lock.word(), LOCK_FREE);
}
