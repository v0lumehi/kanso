//! Measurement: the mutexes the game waits on with `svcArbitrateLock`.
//!
//! Run 2026-12-09-ssbu26 froze with the shim lock free while the game called `svcArbitrateLock` about 2000
//! times a second and `svcArbitrateUnlock` 60 times: a wait that the kernel ends at once, so the caller spins.
//! In runs 24 and 25 the main thread spun in the same SDK wait function on core 0 and starved the thread that
//! held `NVN_TABLES`. The loader passes the call to the kernel and does not see its result, so before each
//! call this notes the mutex word, the owner handle the game names and its own tag. The kernel waits only when
//! the word is the owner's handle with the waiter bit; a word that matches and still no wait points at the
//! owner handle.
//!
//! Always on: one look through a table of [`SLOTS`] entries per call.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The mutexes noted.
pub(crate) const SLOTS: usize = 8;

/// The waiter bit of a Horizon mutex word.
const WAITERS: u32 = 0x4000_0000;

struct Slot {
    addr: AtomicU64,
    owner: AtomicU32,
    tag: AtomicU32,
    word: AtomicU32,
    calls: AtomicU64,
    /// Calls whose word was `owner | WAITERS`, the case in which the kernel waits.
    word_matched: AtomicU64,
    tls: AtomicU64,
}

impl Slot {
    const fn new() -> Self {
        Self {
            addr: AtomicU64::new(0),
            owner: AtomicU32::new(0),
            tag: AtomicU32::new(0),
            word: AtomicU32::new(0),
            calls: AtomicU64::new(0),
            word_matched: AtomicU64::new(0),
            tls: AtomicU64::new(0),
        }
    }
}

pub(crate) struct ArbTable {
    slots: [Slot; SLOTS],
    other: AtomicU64,
}

impl ArbTable {
    pub(crate) const fn new() -> Self {
        Self { slots: [const { Slot::new() }; SLOTS], other: AtomicU64::new(0) }
    }

    /// Notes one call for the mutex at `addr` whose word is `word` now.
    pub(crate) fn note(&self, addr: u64, owner: u32, tag: u32, word: u32, tls: u64) {
        if addr == 0 {
            return;
        }
        let slot = self.slots.iter().find(|s| {
            let a = s.addr.load(Ordering::Relaxed);
            a == addr || (a == 0 && s.addr.compare_exchange(0, addr, Ordering::Relaxed, Ordering::Relaxed).is_ok())
        });
        let Some(s) = slot else {
            self.other.fetch_add(1, Ordering::Relaxed);
            return;
        };
        s.owner.store(owner, Ordering::Relaxed);
        s.tag.store(tag, Ordering::Relaxed);
        s.word.store(word, Ordering::Relaxed);
        s.tls.store(tls, Ordering::Relaxed);
        s.calls.fetch_add(1, Ordering::Relaxed);
        if word == owner | WAITERS {
            s.word_matched.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// One line per mutex noted, the most called first.
    pub(crate) fn report(&self, sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
        let mut order: [usize; SLOTS] = core::array::from_fn(|i| i);
        order.sort_by_key(|&i| core::cmp::Reverse(self.slots[i].calls.load(Ordering::Relaxed)));
        for &i in &order {
            let s = &self.slots[i];
            let calls = s.calls.load(Ordering::Relaxed);
            if calls == 0 {
                continue;
            }
            sink(format_args!(
                "[arb] mutex=0x{:x} calls={} word_matched={} last: owner=0x{:x} word=0x{:x} tag=0x{:x} tls=0x{:x}",
                s.addr.load(Ordering::Relaxed),
                calls,
                s.word_matched.load(Ordering::Relaxed),
                s.owner.load(Ordering::Relaxed),
                s.word.load(Ordering::Relaxed),
                s.tag.load(Ordering::Relaxed),
                s.tls.load(Ordering::Relaxed)
            ));
        }
        let other = self.other.load(Ordering::Relaxed);
        if other != 0 {
            sink(format_args!("[arb] calls on other mutexes: {other}"));
        }
    }
}

static TABLE: ArbTable = ArbTable::new();

/// Notes a `svcArbitrateLock` before it goes to the kernel (`x0` owner handle, `x1` word address, `x2` tag).
///
/// # Safety
/// `r` is the saved register frame of the SVC; `x1` is an address the game passes as its mutex word.
pub(crate) unsafe fn on_arbitrate_lock(r: *const u64) {
    let addr = *r.add(1);
    if addr == 0 || addr % 4 != 0 {
        return;
    }
    let word = core::ptr::read_volatile(addr as *const u32);
    TABLE.note(addr, *r as u32, *r.add(2) as u32, word, crate::ffi_switch::arm_get_tls() as u64);
}

/// Writes the mutexes noted, as [`ArbTable::report`].
pub(crate) fn report(sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
    TABLE.report(sink);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    #[test]
    fn a_mutex_called_often_is_reported_first_with_its_owner_and_whether_the_word_matched() {
        let t = ArbTable::new();
        t.note(0x1000, 0x81ff, 0x5201d7, 0x81ff | WAITERS, 0xa00);
        t.note(0x2000, 0x4e81e9, 0x81ff, 0x4e81e9 | WAITERS, 0xb00);
        t.note(0x2000, 0x4e81e9, 0x81ff, 0x4e81e9 | WAITERS, 0xb00);
        t.note(0x2000, 0x4e81e9, 0x81ff, 0, 0xb00);
        let mut lines: Vec<String> = Vec::new();
        t.report(&mut |a| lines.push(a.to_string()));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("[arb] mutex=0x2000 calls=3 word_matched=2 last: owner=0x4e81e9 word=0x0"));
        assert!(lines[1].starts_with("[arb] mutex=0x1000 calls=1 word_matched=1"));
    }

    #[test]
    fn calls_past_the_table_are_counted_apart() {
        let t = ArbTable::new();
        for i in 0..SLOTS as u64 + 3 {
            t.note(0x1000 + i * 4, 1, 2, 0, 0);
        }
        let mut lines: Vec<String> = Vec::new();
        t.report(&mut |a| lines.push(a.to_string()));
        assert_eq!(lines.last().map(String::as_str), Some("[arb] calls on other mutexes: 3"));
    }
}
