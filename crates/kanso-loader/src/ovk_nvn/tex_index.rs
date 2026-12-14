//! O(1) indices and free-lists for [`crate::ovk_types::OvkNvnTables::textures`].
//!
//! `ovk_nvnTexInitialize`, `ovk_nvnTexFinalize`, `drop_slot_tex_ref`, and `ovk_find_texture`
//! run on hot render threads. Scanning all `Box<OunceTexture>` records linearly turns transient
//! per-frame texture creation and slot registration into an O(N^2) pointer chase.
//!
//! Allocation rule: `NVN_TABLES` may be locked WITHOUT holding `SHIM_LOCK` (`kanso_shims_tls_enter`),
//! where allocating or freeing via the loader's allocator can deadlock with replay. Therefore only
//! [`TextureTableIndex::on_texture_pushed`] and [`TextureTableIndex::insert_live`] (called inside
//! `ovk_nvnTexInitialize` under `SHIM_LOCK`) may allocate. All other methods are strictly
//! zero-allocation.

use alloc::vec;
use alloc::vec::Vec;

const LIVE_EMPTY: u64 = 0;
const LIVE_TOMBSTONE: u64 = u64::MAX;

/// Fast lookup tables and slot free-lists tracking `OvkNvnTables::textures`.
pub struct TextureTableIndex {
    live_keys: Vec<u64>,
    live_vals: Vec<u32>,
    live_count: usize,
    live_tombstones: usize,
    free_slots: Vec<u32>,
    finalized_slots: Vec<u32>,
    finalized_non_buf_count: usize,
    synced_len: usize,
}

impl Default for TextureTableIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl TextureTableIndex {
    pub const fn new() -> Self {
        Self {
            live_keys: Vec::new(),
            live_vals: Vec::new(),
            live_count: 0,
            live_tombstones: 0,
            free_slots: Vec::new(),
            finalized_slots: Vec::new(),
            finalized_non_buf_count: 0,
            synced_len: 0,
        }
    }

    #[inline(always)]
    fn hash_slot(key: u64, mask: usize) -> usize {
        let h = key.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        ((h ^ (h >> 32)) as usize) & mask
    }

    /// True when every entry in `OvkNvnTables::textures` was tracked via `on_texture_pushed`.
    /// When false (e.g. a host unit test pushed directly into `textures`), callers fall back to
    /// linear table scans.
    #[inline(always)]
    pub fn is_synced(&self, table_len: usize) -> bool {
        self.synced_len == table_len
    }

    /// Must be called under `SHIM_LOCK` immediately after pushing a new entry to `textures`.
    pub fn on_texture_pushed(&mut self, new_len: usize) {
        let target = new_len.max(64).next_power_of_two();
        if self.free_slots.capacity() < target {
            self.free_slots.reserve(target.saturating_sub(self.free_slots.len()));
        }
        if self.finalized_slots.capacity() < target {
            self.finalized_slots.reserve(target.saturating_sub(self.finalized_slots.len()));
        }
        self.synced_len = new_len;
    }

    /// O(1) lookup for a non-finalized texture index by `key_obj`. Zero-alloc.
    pub fn get_live(&self, key: u64) -> Option<usize> {
        let cap = self.live_keys.len();
        if key == LIVE_EMPTY || key == LIVE_TOMBSTONE || self.live_count == 0 || cap == 0 {
            return None;
        }
        let mask = cap - 1;
        let mut pos = Self::hash_slot(key, mask);
        for _ in 0..cap {
            let k = self.live_keys[pos];
            if k == LIVE_EMPTY {
                return None;
            }
            if k == key {
                return Some(self.live_vals[pos] as usize);
            }
            pos = (pos + 1) & mask;
        }
        None
    }

    fn rehash_live(&mut self) {
        let next_cap = ((self.live_count + 1) * 4).next_power_of_two().max(256);
        let old_keys = core::mem::replace(&mut self.live_keys, vec![LIVE_EMPTY; next_cap]);
        let old_vals = core::mem::replace(&mut self.live_vals, vec![0; next_cap]);
        let mask = next_cap - 1;
        self.live_count = 0;
        self.live_tombstones = 0;
        for (k, v) in old_keys.into_iter().zip(old_vals.into_iter()) {
            if k != LIVE_EMPTY && k != LIVE_TOMBSTONE {
                let mut pos = Self::hash_slot(k, mask);
                while self.live_keys[pos] != LIVE_EMPTY {
                    pos = (pos + 1) & mask;
                }
                self.live_keys[pos] = k;
                self.live_vals[pos] = v;
                self.live_count += 1;
            }
        }
    }

    /// Inserts or updates a live texture mapping `key -> idx`.
    /// Caller MUST hold `SHIM_LOCK` (`kanso_shims_tls_enter`).
    pub fn insert_live(&mut self, key: u64, idx: usize) {
        if key == LIVE_EMPTY || key == LIVE_TOMBSTONE {
            return;
        }
        if self.live_keys.is_empty() || (self.live_count + self.live_tombstones + 1) * 2 >= self.live_keys.len() {
            self.rehash_live();
        }
        let cap = self.live_keys.len();
        let mask = cap - 1;
        let mut pos = Self::hash_slot(key, mask);
        let mut first_tomb: Option<usize> = None;
        for _ in 0..cap {
            let k = self.live_keys[pos];
            if k == key {
                self.live_vals[pos] = idx as u32;
                return;
            }
            if k == LIVE_TOMBSTONE && first_tomb.is_none() {
                first_tomb = Some(pos);
            }
            if k == LIVE_EMPTY {
                let dst = if let Some(t) = first_tomb {
                    self.live_tombstones = self.live_tombstones.saturating_sub(1);
                    t
                } else {
                    pos
                };
                self.live_keys[dst] = key;
                self.live_vals[dst] = idx as u32;
                self.live_count += 1;
                return;
            }
            pos = (pos + 1) & mask;
        }
        if let Some(t) = first_tomb {
            self.live_tombstones = self.live_tombstones.saturating_sub(1);
            self.live_keys[t] = key;
            self.live_vals[t] = idx as u32;
            self.live_count += 1;
        }
    }

    /// Removes `key` from the live map using a tombstone. Zero-alloc.
    pub fn remove_live(&mut self, key: u64) {
        let cap = self.live_keys.len();
        if key == LIVE_EMPTY || key == LIVE_TOMBSTONE || self.live_count == 0 || cap == 0 {
            return;
        }
        let mask = cap - 1;
        let mut pos = Self::hash_slot(key, mask);
        for _ in 0..cap {
            let k = self.live_keys[pos];
            if k == LIVE_EMPTY {
                return;
            }
            if k == key {
                self.live_keys[pos] = LIVE_TOMBSTONE;
                self.live_count = self.live_count.saturating_sub(1);
                self.live_tombstones += 1;
                return;
            }
            pos = (pos + 1) & mask;
        }
    }

    /// Pops a candidate unused texture slot index. Zero-alloc.
    #[inline]
    pub fn pop_free(&mut self) -> Option<usize> {
        self.free_slots.pop().map(|v| v as usize)
    }

    /// Returns a reclaimed slot index to the free list without allocating.
    #[inline]
    pub fn push_free(&mut self, idx: usize) {
        if self.free_slots.len() < self.free_slots.capacity() {
            self.free_slots.push(idx as u32);
        }
    }

    /// True if any currently finalized texture with active slot refs has `target != 10`.
    #[inline]
    pub fn has_finalized_non_buf(&self) -> bool {
        self.finalized_non_buf_count > 0
    }

    /// Indices of textures that are currently `in_use && finalized`.
    #[inline]
    pub fn finalized_slots(&self) -> &[u32] {
        &self.finalized_slots
    }

    /// Records a finalized texture index without allocating.
    #[inline]
    pub fn push_finalized(&mut self, idx: usize, is_non_buf: bool) {
        if self.finalized_slots.len() < self.finalized_slots.capacity() {
            self.finalized_slots.push(idx as u32);
            if is_non_buf {
                self.finalized_non_buf_count += 1;
            }
        }
    }

    /// Removes the entry at position `pos` inside `finalized_slots`. Zero-alloc.
    #[inline]
    pub fn remove_finalized_at(&mut self, pos: usize, is_non_buf: bool) {
        if pos < self.finalized_slots.len() {
            self.finalized_slots.swap_remove(pos);
            if is_non_buf {
                self.finalized_non_buf_count = self.finalized_non_buf_count.saturating_sub(1);
            }
        }
    }

    /// Removes `idx` from `finalized_slots` if present. Zero-alloc.
    pub fn remove_finalized(&mut self, idx: usize, is_non_buf: bool) {
        let target = idx as u32;
        if let Some(pos) = self.finalized_slots.iter().position(|&v| v == target) {
            self.remove_finalized_at(pos, is_non_buf);
        }
    }

    /// Clears all tracking state. Call only under `SHIM_LOCK` on teardown.
    pub fn clear(&mut self) {
        self.live_keys.clear();
        self.live_vals.clear();
        self.live_count = 0;
        self.live_tombstones = 0;
        self.free_slots.clear();
        self.finalized_slots.clear();
        self.finalized_non_buf_count = 0;
        self.synced_len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_insert_update_remove_and_tombstone_rehash() {
        let mut ix = TextureTableIndex::new();
        assert_eq!(ix.get_live(0), None);
        assert_eq!(ix.get_live(u64::MAX), None);
        assert_eq!(ix.get_live(0x1000), None);

        // Insert enough keys to force multiple rehashes and remove many to create tombstones.
        for i in 1..=300u64 {
            let key = 0x1000_0000 + i * 0x100;
            ix.insert_live(key, i as usize);
        }
        assert_eq!(ix.get_live(0x1000_0000 + 42 * 0x100), Some(42));
        // Overwrite existing key in place.
        ix.insert_live(0x1000_0000 + 42 * 0x100, 999);
        assert_eq!(ix.get_live(0x1000_0000 + 42 * 0x100), Some(999));

        // Remove 250 keys and re-insert different keys so tombstones trigger cleanup rehash.
        for i in 1..=250u64 {
            ix.remove_live(0x1000_0000 + i * 0x100);
        }
        assert_eq!(ix.get_live(0x1000_0000 + 42 * 0x100), None);
        for i in 301..=500u64 {
            ix.insert_live(0x1000_0000 + i * 0x100, i as usize);
        }
        assert_eq!(ix.get_live(0x1000_0000 + 275 * 0x100), Some(275));
        assert_eq!(ix.get_live(0x1000_0000 + 499 * 0x100), Some(499));
        assert_eq!(ix.get_live(0x1000_0000 + 10 * 0x100), None);
    }

    #[test]
    fn free_slots_and_finalized_tracking_without_reallocation() {
        let mut ix = TextureTableIndex::new();
        assert!(ix.is_synced(0));
        assert!(!ix.is_synced(1));

        for n in 1..=10 {
            ix.on_texture_pushed(n);
            assert!(ix.is_synced(n));
        }
        let free_cap = ix.free_slots.capacity();
        let fin_cap = ix.finalized_slots.capacity();
        assert!(free_cap >= 10);
        assert!(fin_cap >= 10);

        for idx in 0..10 {
            ix.push_free(idx);
        }
        assert_eq!(ix.free_slots.capacity(), free_cap);
        assert_eq!(ix.pop_free(), Some(9));
        assert_eq!(ix.pop_free(), Some(8));

        ix.push_finalized(1, false);
        assert!(!ix.has_finalized_non_buf());
        ix.push_finalized(2, true);
        assert!(ix.has_finalized_non_buf());
        assert_eq!(ix.finalized_slots(), &[1, 2]);

        ix.remove_finalized(2, true);
        assert!(!ix.has_finalized_non_buf());
        assert_eq!(ix.finalized_slots(), &[1]);
        assert_eq!(ix.finalized_slots.capacity(), fin_cap);

        ix.clear();
        assert!(ix.is_synced(0));
        assert!(!ix.has_finalized_non_buf());
        assert_eq!(ix.pop_free(), None);
    }
}
