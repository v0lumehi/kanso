//! Keeps the game's thread pauses and the watchdog's apart.
//!
//! `SetThreadActivity` does not count: a second pause of a paused thread fails, and one resume lets it run. Unity's
//! garbage collector pauses every thread, reads its registers, scans its stack and lets it run again. When the
//! watchdog pauses a thread in that time, the collector's pause fails; when the watchdog then lets it run, the
//! collector scans a thread that runs. Pokémon Brilliant Diamond's main thread could not be paused by the dense
//! watchdog in the middle of its opening (run 2026-12-09-bdsp12): the collector held it.
//!
//! So the loader counts the threads the game holds paused (its `SetThreadActivity` goes through
//! [`game_set_activity`]), the watchdog pauses threads only while that count is 0 ([`WatchdogSection`]), and a
//! pause of the game waits while the watchdog is in such a section.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Threads the game holds paused now.
static GAME_HELD: AtomicU32 = AtomicU32::new(0);
/// The watchdog has threads paused now.
static WD_IN: AtomicBool = AtomicBool::new(false);

/// Whether the game currently holds any thread paused via [`game_set_activity`].
pub(crate) fn game_holds_paused() -> bool {
    GAME_HELD.load(Ordering::Acquire) != 0
}

/// How long the watchdog waits for the game to let its threads run. A count that stays above 0 (a paused thread
/// that the game closed) must not stop the watchdog for good.
const WD_WAIT_MS: u64 = 200;

/// The game's `SetThreadActivity(handle, paused)`, through `svc` (the kernel call) and `nap` (a short sleep).
pub(crate) fn game_set_activity(handle: u32, paused: bool, svc: impl Fn(u32, bool) -> u32, nap: impl Fn()) -> u32 {
    if !paused {
        let rc = svc(handle, false);
        if rc == 0 {
            let mut n = GAME_HELD.load(Ordering::SeqCst);
            while n > 0 {
                match GAME_HELD.compare_exchange_weak(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => break,
                    Err(now) => n = now,
                }
            }
        }
        return rc;
    }
    loop {
        while WD_IN.load(Ordering::SeqCst) {
            nap();
        }
        GAME_HELD.fetch_add(1, Ordering::SeqCst);
        if !WD_IN.load(Ordering::SeqCst) {
            break;
        }
        GAME_HELD.fetch_sub(1, Ordering::SeqCst);
    }
    let rc = svc(handle, true);
    if rc != 0 {
        GAME_HELD.fetch_sub(1, Ordering::SeqCst);
    }
    rc
}

/// The time in which the watchdog may pause game threads. Ends when dropped.
pub(crate) struct WatchdogSection {
    /// False when the game still held threads after [`WD_WAIT_MS`]: the section is entered anyway.
    pub(crate) clean: bool,
}

impl WatchdogSection {
    /// Waits until the game holds no thread paused, then starts the section. `now_ms` gives a time in
    /// milliseconds, `nap` sleeps a short time.
    pub(crate) fn enter(now_ms: impl Fn() -> u64, nap: impl Fn()) -> WatchdogSection {
        let t0 = now_ms();
        loop {
            if let Some(s) = Self::try_enter() {
                return s;
            }
            if now_ms().saturating_sub(t0) >= WD_WAIT_MS {
                WD_IN.store(true, Ordering::SeqCst);
                return WatchdogSection { clean: false };
            }
            nap();
        }
    }

    /// Starts the section when the game holds no thread paused.
    pub(crate) fn try_enter() -> Option<WatchdogSection> {
        if GAME_HELD.load(Ordering::SeqCst) != 0 {
            return None;
        }
        WD_IN.store(true, Ordering::SeqCst);
        if GAME_HELD.load(Ordering::SeqCst) != 0 {
            WD_IN.store(false, Ordering::SeqCst);
            return None;
        }
        Some(WatchdogSection { clean: true })
    }
}

impl Drop for WatchdogSection {
    fn drop(&mut self) {
        WD_IN.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    GAME_HELD.store(0, Ordering::SeqCst);
    WD_IN.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    // One test: the state is global.
    #[test]
    fn the_watchdog_pauses_threads_only_while_the_game_holds_none() {
        reset_for_test();
        assert!(!game_holds_paused());
        let ok = |_h: u32, _p: bool| 0u32;
        let refused = |_h: u32, _p: bool| 0xe401u32;

        // The collector pauses two threads: the watchdog must wait.
        assert_eq!(game_set_activity(1, true, ok, || {}), 0);
        assert!(game_holds_paused());
        assert_eq!(game_set_activity(2, true, ok, || {}), 0);
        assert!(game_holds_paused());
        assert!(WatchdogSection::try_enter().is_none());
        // A pause that the kernel refuses holds nothing.
        assert_eq!(game_set_activity(3, true, refused, || {}), 0xe401);
        assert_eq!(game_set_activity(1, false, ok, || {}), 0);
        assert!(game_holds_paused());
        assert!(WatchdogSection::try_enter().is_none());
        // A resume that the kernel refuses lets nothing go.
        assert_eq!(game_set_activity(2, false, refused, || {}), 0xe401);
        assert!(WatchdogSection::try_enter().is_none());
        assert_eq!(game_set_activity(2, false, ok, || {}), 0);
        assert!(!game_holds_paused());

        // Now the watchdog may: while it is in its section, a pause of the game waits.
        let s = WatchdogSection::try_enter().expect("the game holds no thread");
        assert!(s.clean);
        let naps = Cell::new(0u32);
        let s_cell = Cell::new(Some(s));
        let rc = game_set_activity(
            4,
            true,
            |_h, _p| {
                assert!(!WD_IN.load(Ordering::SeqCst), "the game paused a thread inside the watchdog's section");
                0
            },
            || {
                naps.set(naps.get() + 1);
                if naps.get() == 3 {
                    drop(s_cell.take());
                }
            },
        );
        assert_eq!(rc, 0);
        assert_eq!(naps.get(), 3);
        assert!(WatchdogSection::try_enter().is_none());
        assert_eq!(game_set_activity(4, false, ok, || {}), 0);

        // A count that stays up does not stop the watchdog for good.
        assert_eq!(game_set_activity(5, true, ok, || {}), 0);
        let t = Cell::new(0u64);
        let s = WatchdogSection::enter(
            || {
                t.set(t.get() + 50);
                t.get()
            },
            || {},
        );
        assert!(!s.clean);
        drop(s);
        reset_for_test();
    }
}
