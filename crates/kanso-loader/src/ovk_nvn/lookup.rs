//! From a guest object's address to its place in a table, without reading the whole table.
//!
//! The tables of [`crate::ovk_types::OvkNvnTables`] are plain vectors, and an entry is found by the address of the
//! game's NVN object (`key_obj`). A replay looks a program up two or three times per draw and a render target per
//! pass, so a search over all entries costs time in proportion to the number of objects the game has made.
//!
//! [`KeyIndex`] remembers where a key was found last. It is a memory of earlier searches and not a second source of
//! truth: every answer is checked against the table, and a wrong or missing answer falls back to the search that
//! was there before. Code that changes a table (reuses a slot, removes an entry) needs no change.
//!
//! The index never asks the allocator for memory. A lookup runs with the table's lock held, also on a game thread
//! that does not hold the shim lock, and on such a thread the loader's allocator waits for the shim lock: an
//! allocation there would wait for the replay thread while the replay thread waits for the table.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Places for keys, in pairs. Two keys that share a pair can both stay; a third pushes the older one out.
const SLOTS: usize = 8192;

/// The last known index of each key: a fixed table of `SLOTS` places, two per key.
///
/// The fields are atomics so that a `static` of this type needs no lock of its own. Callers hold the lock of the
/// table they search. Without it the answer is still safe, because it is checked against the table.
pub struct KeyIndex {
    /// 0 is an empty place: no caller looks the null address up.
    keys: [AtomicU64; SLOTS],
    at: [AtomicU32; SLOTS],
}

impl Default for KeyIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyIndex {
    pub const fn new() -> Self {
        Self { keys: [const { AtomicU64::new(0) }; SLOTS], at: [const { AtomicU32::new(0) }; SLOTS] }
    }

    /// The two places of `key`.
    fn places(key: u64) -> (usize, usize) {
        // Object addresses differ in their middle bits; the multiplication spreads them over the top bits.
        let place = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 51) as usize % SLOTS;
        // Every key of a pair names the same place first. The newest key is in the first place and the one
        // before it in the second, so a third key drops the key that was entered longest ago.
        (place & !1, place | 1)
    }

    /// Probes only the two cached slots for `key` without falling back to a linear scan.
    pub fn peek<T>(&self, table: &[T], key: u64, is_live: impl Fn(&T) -> bool) -> Option<usize> {
        if key == 0 {
            return None;
        }
        let (first, second) = Self::places(key);
        for place in [first, second] {
            if self.keys[place].load(Ordering::Relaxed) == key {
                let at = self.at[place].load(Ordering::Relaxed) as usize;
                if table.get(at).is_some_and(&is_live) {
                    return Some(at);
                }
            }
        }
        None
    }

    /// The index of the entry of `key` in `table`. `is_live(entry)` says whether an entry is in use and has that
    /// key.
    ///
    /// The result is the result of `table.iter().position(is_live)` as long as at most one entry is live for a key,
    /// which the tables keep: an object is entered once, under the table's lock.
    pub fn find<T>(&self, table: &[T], key: u64, is_live: impl Fn(&T) -> bool) -> Option<usize> {
        if key == 0 {
            return table.iter().position(is_live);
        }
        let (first, second) = Self::places(key);
        for place in [first, second] {
            if self.keys[place].load(Ordering::Relaxed) == key {
                let at = self.at[place].load(Ordering::Relaxed) as usize;
                if table.get(at).is_some_and(&is_live) {
                    return Some(at);
                }
            }
        }
        let found = table.iter().position(is_live);
        match found {
            Some(at) if at <= u32::MAX as usize => {
                // Keep the key that was in the first place, in the second one.
                let old_key = self.keys[first].load(Ordering::Relaxed);
                if old_key != key && old_key != 0 {
                    self.keys[second].store(old_key, Ordering::Relaxed);
                    self.at[second].store(self.at[first].load(Ordering::Relaxed), Ordering::Relaxed);
                }
                self.at[first].store(at as u32, Ordering::Relaxed);
                self.keys[first].store(key, Ordering::Relaxed);
            }
            _ => {
                for place in [first, second] {
                    if self.keys[place].load(Ordering::Relaxed) == key {
                        self.keys[place].store(0, Ordering::Relaxed);
                    }
                }
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Obj {
        in_use: bool,
        key: u64,
    }

    fn obj(key: u64) -> Obj {
        Obj { in_use: true, key }
    }

    fn find(ix: &KeyIndex, table: &[Obj], key: u64) -> Option<usize> {
        ix.find(table, key, |o| o.in_use && o.key == key)
    }

    fn scan(table: &[Obj], key: u64) -> Option<usize> {
        table.iter().position(|o| o.in_use && o.key == key)
    }

    /// How many entries a lookup of `key` reads.
    fn looked_at(ix: &KeyIndex, table: &[Obj], key: u64) -> usize {
        let n = core::cell::Cell::new(0usize);
        let at = ix.find(table, key, |o| {
            n.set(n.get() + 1);
            o.in_use && o.key == key
        });
        assert_eq!(at, scan(table, key));
        n.get()
    }

    fn new_index() -> alloc::boxed::Box<KeyIndex> {
        alloc::boxed::Box::new(KeyIndex::new())
    }

    #[test]
    fn the_answer_is_the_answer_of_the_search_through_every_change_of_the_table() {
        let ix = new_index();
        let mut table: Vec<Obj> = (1..=8).map(|k| obj(k * 0x100)).collect();
        for k in 1..=8 {
            assert_eq!(find(&ix, &table, k * 0x100), Some(k as usize - 1));
        }
        assert_eq!(find(&ix, &table, 0x999), None);

        // The game frees an object: the slot stays, not in use.
        table[2].in_use = false;
        assert_eq!(find(&ix, &table, 0x300), None);
        // The slot is used again for another object, and the old key appears in a new slot.
        table[2] = obj(0xAAA);
        table.push(obj(0x300));
        assert_eq!(find(&ix, &table, 0xAAA), Some(2));
        assert_eq!(find(&ix, &table, 0x300), Some(8));
        // An entry is removed: every later index moves.
        table.remove(0);
        for o in table.clone() {
            assert_eq!(find(&ix, &table, o.key), scan(&table, o.key), "{o:?}");
        }
        // The table is emptied.
        table.clear();
        assert_eq!(find(&ix, &table, 0x300), None);
    }

    #[test]
    fn a_known_key_is_found_without_a_search() {
        let ix = new_index();
        let table: Vec<Obj> = (0..1000).map(|k| obj(0x1000 + k)).collect();
        assert_eq!(find(&ix, &table, 0x1000 + 999), Some(999));
        assert_eq!(looked_at(&ix, &table, 0x1000 + 999), 1);
    }

    #[test]
    fn more_objects_than_places_still_give_the_answer_of_the_search() {
        let ix = new_index();
        // Addresses as a game's heap gives them: 0x130 bytes apart.
        let table: Vec<Obj> = (0..3 * SLOTS as u64).map(|k| obj(0x21_0000_0000 + k * 0x130)).collect();
        for round in 0..2 {
            for o in table.iter().step_by(7) {
                assert_eq!(find(&ix, &table, o.key), scan(&table, o.key), "round {round}");
            }
        }
        assert_eq!(find(&ix, &table, 0x21_0000_0001), None);
        assert_eq!(find(&ix, &table, 0), None);
    }

    #[test]
    fn the_objects_of_a_frame_stay_remembered_next_to_each_other() {
        let ix = new_index();
        // 2000 programs, the count the lookup was written for.
        let table: Vec<Obj> = (0..2000u64).map(|k| obj(0x21_4000_0000 + k * 0x1a8)).collect();
        for o in &table {
            find(&ix, &table, o.key);
        }
        let searched = table.iter().filter(|o| looked_at(&ix, &table, o.key) > 2).count();
        assert!(searched * 50 <= table.len(), "{searched} of {} keys were searched again", table.len());
    }

    /// `count` keys that share one pair of places.
    fn keys_of_one_pair(count: usize) -> Vec<u64> {
        let pair = KeyIndex::places(0x21_0000_0000).0;
        (0..).map(|k| 0x21_0000_0000 + k * 0x10).filter(|&key| KeyIndex::places(key).0 == pair).take(count).collect()
    }

    #[test]
    fn a_full_pair_gives_the_answer_of_the_search_through_every_change() {
        let ix = new_index();
        let keys = keys_of_one_pair(6);
        let mut table: Vec<Obj> = keys.iter().map(|&k| obj(k)).collect();
        let check = |table: &[Obj]| {
            for _ in 0..3 {
                for &k in &keys {
                    assert_eq!(find(&ix, table, k), scan(table, k));
                }
            }
        };
        check(&table);
        // Free one and leave it, then use its slot for another key of the same pair.
        table[1].in_use = false;
        check(&table);
        table[1] = obj(keys[4]);
        table[4].in_use = false;
        check(&table);
        table.remove(0);
        check(&table);
        table.swap(0, 3);
        check(&table);
    }

    #[test]
    fn two_live_keys_of_a_pair_stay_remembered_after_a_third_was_looked_up() {
        let ix = new_index();
        let keys = keys_of_one_pair(3);
        let mut table: Vec<Obj> = (0..500).map(|k| obj(0x9000 + k)).collect();
        table.extend(keys.iter().map(|&k| obj(k)));
        // The third key is looked up once and then freed: its place is not cleared.
        find(&ix, &table, keys[2]);
        table[502].in_use = false;
        find(&ix, &table, keys[0]);
        find(&ix, &table, keys[1]);
        for _ in 0..10 {
            assert_eq!(looked_at(&ix, &table, keys[0]), 1);
            assert_eq!(looked_at(&ix, &table, keys[1]), 1);
        }
    }

    #[test]
    fn the_index_needs_no_memory_from_the_allocator() {
        // A `const` value in a `static`: the two tables are all there is.
        static IX: KeyIndex = KeyIndex::new();
        let table = [obj(5)];
        assert_eq!(find(&IX, &table, 5), Some(0));
        assert_eq!(core::mem::size_of::<KeyIndex>(), SLOTS * 12);
    }
}
