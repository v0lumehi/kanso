//! The ranges of pool memory that a shader of the current batch may write (writable storage buffers bound from the
//! pool's Vulkan buffer).
//!
//! A shader writes the pool's Vulkan buffer, not the game's memory. A draw normally copies its vertices from the
//! game's memory into the upload ring when the batch is recorded, before any shader of the batch ran, so it would
//! read the bytes from before the write. Unity's GPU skinning writes the vertices of its characters in a compute
//! shader and draws them in the same batch (Pokémon Brilliant Diamond, capture of run 2026-12-09-bdsp23): such a
//! vertex buffer must come from the pool's buffer.
//!
//! The list lives for one batch only. A range that a shader wrote in an earlier batch may since have been written
//! again by the game, which only the game's memory has, so later batches copy from the game's memory as before.
//! The ranges are `(address, length)` in GPU addresses.

use alloc::vec::Vec;

/// The most ranges one batch keeps. Ranges that touch are kept as one.
pub(crate) const SHADER_WRITES_CAP: usize = 64;

fn end(addr: u64, len: u64) -> u64 {
    addr.saturating_add(len)
}

/// Adds `addr..addr + len`, joined with the ranges it overlaps or touches. `false` when the list is full and the
/// range touches none of its ranges.
pub(crate) fn record(list: &mut Vec<(u64, u64)>, addr: u64, len: u64) -> bool {
    if len == 0 {
        return true;
    }
    let (mut a, mut e) = (addr, end(addr, len));
    while let Some(i) = list.iter().position(|&(wa, wl)| wa <= e && a <= end(wa, wl)) {
        let (wa, wl) = list.swap_remove(i);
        a = a.min(wa);
        e = e.max(end(wa, wl));
    }
    if list.len() >= SHADER_WRITES_CAP {
        return false;
    }
    list.push((a, e - a));
    true
}

/// Where a draw takes the vertices at `addr..addr + len` from: `None` when no shader of the batch may write any of
/// them (the game's memory), otherwise the pool's buffer, with the parts no shader writes (in address order), which
/// must first be copied from the game's memory into the pool's buffer.
pub(crate) fn pool_gaps(list: &[(u64, u64)], addr: u64, len: u64) -> Option<Vec<(u64, u64)>> {
    let e = end(addr, len.max(1));
    let mut hits: Vec<(u64, u64)> = list
        .iter()
        .filter(|&&(wa, wl)| wa < e && end(wa, wl) > addr)
        .map(|&(wa, wl)| (wa.max(addr), end(wa, wl).min(e)))
        .collect();
    if hits.is_empty() {
        return None;
    }
    hits.sort_unstable();
    let e = end(addr, len);
    let mut gaps = Vec::new();
    let mut at = addr;
    for (ha, he) in hits {
        if ha > at {
            gaps.push((at, ha - at));
        }
        at = at.max(he);
    }
    if at < e {
        gaps.push((at, e - at));
    }
    Some(gaps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Run 2026-12-09-bdsp23, frame 2341: the skinning dispatch binds its output at 0x11e8f4000 (slot 0, 416320
    /// bytes) and the next draw of the batch binds the same range as vertex buffer 0.
    #[test]
    fn a_vertex_buffer_a_dispatch_of_the_batch_wrote_comes_from_the_pool_buffer() {
        let mut list = Vec::new();
        assert!(record(&mut list, 4_807_790_592, 416_320));
        assert_eq!(pool_gaps(&list, 4_807_790_592, 416_320), Some(vec![]));
        // Vertex buffer 1 of the same draw (83264 bytes at 4697528832) was not written by a shader.
        assert_eq!(pool_gaps(&list, 4_697_528_832, 83_264), None);
        // In the next batch the list starts empty: the game's memory again.
        assert_eq!(pool_gaps(&[], 4_807_790_592, 416_320), None);
    }

    #[test]
    fn the_parts_no_shader_writes_are_named_in_address_order() {
        let mut list = Vec::new();
        assert!(record(&mut list, 0x2000, 0x100));
        assert!(record(&mut list, 0x2200, 0x100));
        assert_eq!(pool_gaps(&list, 0x1f00, 0x500), Some(vec![(0x1f00, 0x100), (0x2100, 0x100), (0x2300, 0x100)]));
        assert_eq!(pool_gaps(&list, 0x2080, 0x10), Some(vec![]));
        assert_eq!(pool_gaps(&list, 0x2100, 0x100), None);
    }

    #[test]
    fn ranges_that_touch_are_one_and_a_full_list_takes_no_new_range() {
        let mut list = Vec::new();
        assert!(record(&mut list, 0x1000, 0x100));
        assert!(record(&mut list, 0x1100, 0x100));
        assert!(record(&mut list, 0x1080, 0x10));
        assert_eq!(list, vec![(0x1000, 0x200)]);
        let mut full: Vec<(u64, u64)> = (0..SHADER_WRITES_CAP as u64).map(|i| (i * 0x1000, 0x10)).collect();
        assert!(!record(&mut full, 0x100_0000, 0x10));
        assert!(record(&mut full, 0x8, 0x10));
        assert_eq!(full.len(), SHADER_WRITES_CAP);
    }
}
