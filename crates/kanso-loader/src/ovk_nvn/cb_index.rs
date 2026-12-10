//! From the address of a game's NVN command buffer to its [`crate::ovk_types::OunceCmdBuf`], without a lock.
//!
//! Every recorded NVN command looks its command buffer up. Before, each lookup took `NVN_TABLES` and searched
//! all command buffers. Super Smash Bros. Ultimate records on three threads at the same time, and the replay on
//! the main thread takes the same lock for each buffer address it resolves: in a fight the recording threads
//! were in that lookup in nearly every sample (run 2026-12-10-ssbu33), and the game ran at about 21 fps.
//!
//! [`CbIndex`] remembers where a key was found last. It is a memory of earlier searches and not a second source
//! of truth: the caller checks each answer against the entry (in use, same key), and a wrong or missing answer
//! falls back to the search under the lock. The entries are boxes that are reused but never freed, so an old
//! answer always points at a live entry. Code that ends or reuses an entry needs no change.
//!
//! The index never asks the allocator for memory, and a lookup takes no lock.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Places for keys, in pairs. A game has some tens of command buffers.
const SLOTS: usize = 1024;

/// The last known entry address of each key: a fixed table of `SLOTS` places, two per key.
pub struct CbIndex {
    /// 0 is an empty place: no caller looks the null address up.
    keys: [AtomicU64; SLOTS],
    at: [AtomicUsize; SLOTS],
}

impl Default for CbIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl CbIndex {
    pub const fn new() -> Self {
        Self { keys: [const { AtomicU64::new(0) }; SLOTS], at: [const { AtomicUsize::new(0) }; SLOTS] }
    }

    /// The two places of `key`.
    fn places(key: u64) -> (usize, usize) {
        let place = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 54) as usize % SLOTS;
        (place & !1, place | 1)
    }

    /// The entry address last entered for `key`, if `is_live(address)` says that the entry there is in use and
    /// has this key. No lock is necessary: the caller's check makes an old or torn answer harmless.
    pub fn get(&self, key: u64, is_live: impl Fn(usize) -> bool) -> Option<usize> {
        if key == 0 {
            return None;
        }
        let (first, second) = Self::places(key);
        for place in [first, second] {
            if self.keys[place].load(Ordering::Acquire) == key {
                let at = self.at[place].load(Ordering::Acquire);
                if at != 0 && is_live(at) {
                    return Some(at);
                }
            }
        }
        None
    }

    /// Enters `at` as the entry of `key`. The caller holds the lock of the table, so there is one writer.
    pub fn put(&self, key: u64, at: usize) {
        if key == 0 || at == 0 {
            return;
        }
        let (first, second) = Self::places(key);
        let old_key = self.keys[first].load(Ordering::Relaxed);
        if old_key != key && old_key != 0 {
            // Keep the key that was in the first place, in the second one.
            self.keys[second].store(0, Ordering::Release);
            self.at[second].store(self.at[first].load(Ordering::Relaxed), Ordering::Release);
            self.keys[second].store(old_key, Ordering::Release);
        }
        self.keys[first].store(0, Ordering::Release);
        self.at[first].store(at, Ordering::Release);
        self.keys[first].store(key, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_was_entered_and_nothing_else() {
        let idx = CbIndex::new();
        assert_eq!(idx.get(0x1000, |_| true), None);
        idx.put(0x1000, 0xA000);
        assert_eq!(idx.get(0x1000, |_| true), Some(0xA000));
        assert_eq!(idx.get(0x2000, |_| true), None);
        assert_eq!(idx.get(0, |_| true), None);
    }

    #[test]
    fn an_answer_the_entry_does_not_confirm_is_no_answer() {
        let idx = CbIndex::new();
        idx.put(0x1000, 0xA000);
        assert_eq!(idx.get(0x1000, |at| at != 0xA000), None);
    }

    #[test]
    fn a_new_entry_for_a_key_replaces_the_old_one() {
        let idx = CbIndex::new();
        idx.put(0x1000, 0xA000);
        idx.put(0x1000, 0xB000);
        assert_eq!(idx.get(0x1000, |_| true), Some(0xB000));
    }

    #[test]
    fn two_keys_of_one_pair_both_stay_and_a_third_drops_the_oldest() {
        let idx = CbIndex::new();
        let base = CbIndex::places(0x1000).0;
        let same: Vec<u64> = (1u64..1_000_000)
            .map(|k| k * 0x10)
            .filter(|&k| CbIndex::places(k).0 == base)
            .take(3)
            .collect();
        assert_eq!(same.len(), 3);
        idx.put(same[0], 0xA000);
        idx.put(same[1], 0xB000);
        assert_eq!(idx.get(same[0], |_| true), Some(0xA000));
        assert_eq!(idx.get(same[1], |_| true), Some(0xB000));
        idx.put(same[2], 0xC000);
        assert_eq!(idx.get(same[0], |_| true), None);
        assert_eq!(idx.get(same[1], |_| true), Some(0xB000));
        assert_eq!(idx.get(same[2], |_| true), Some(0xC000));
    }
}
