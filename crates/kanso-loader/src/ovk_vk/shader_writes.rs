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
pub(crate) const SHADER_WRITES_CAP: usize = 1024;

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
    pool_gaps_from_covered(list, &[], addr, len)
}

/// Same as [`pool_gaps`], merging `batch_writes` and `extra_live` (e.g. persistent `gpu_written_ssbos` spans).
pub(crate) fn pool_gaps_from_covered(
    batch_writes: &[(u64, u64)],
    extra_live: &[(u64, u64)],
    addr: u64,
    len: u64,
) -> Option<Vec<(u64, u64)>> {
    let e = end(addr, len.max(1));
    let mut hits: Vec<(u64, u64)> = batch_writes
        .iter()
        .chain(extra_live.iter())
        .filter(|&&(wa, wl)| wl > 0 && wa < e && end(wa, wl) > addr)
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

/// Returns `true` when `[addr, addr + len)` overlaps any non-empty span in `list` without allocating.
#[inline]
pub(crate) fn overlaps_any(list: &[(u64, u64)], addr: u64, len: u64) -> bool {
    if len == 0 || list.is_empty() {
        return false;
    }
    let e = end(addr, len);
    list.iter().any(|&(wa, wl)| wl > 0 && wa < e && end(wa, wl) > addr)
}

/// Returns `true` when `[addr, addr + len)` is completely covered by a single or merged span in `list`
/// without allocating.
pub(crate) fn is_fully_covered(list: &[(u64, u64)], addr: u64, len: u64) -> bool {
    if len == 0 || list.is_empty() {
        return false;
    }
    let e = end(addr, len);
    if list.iter().any(|&(wa, wl)| wl > 0 && wa <= addr && end(wa, wl) >= e) {
        return true;
    }
    let mut cur = addr;
    loop {
        let Some(next_end) = list
            .iter()
            .filter(|&&(wa, wl)| wl > 0 && wa <= cur && end(wa, wl) > cur)
            .map(|&(wa, wl)| end(wa, wl))
            .max()
        else {
            return false;
        };
        if next_end >= e {
            return true;
        }
        cur = next_end;
    }
}

/// Removes `[addr, addr + len)` from the merged interval list `list`, splitting any covering interval in two.
pub(crate) fn invalidate_interval(list: &mut Vec<(u64, u64)>, addr: u64, len: u64) {
    if len == 0 || list.is_empty() {
        return;
    }
    let e = end(addr, len);
    let mut i = 0;
    while i < list.len() {
        let (wa, wl) = list[i];
        let we = end(wa, wl);
        if we <= addr || wa >= e {
            i += 1;
            continue;
        }
        if wa >= addr && we <= e {
            list.swap_remove(i);
            continue;
        }
        if wa < addr && we > e {
            list[i] = (wa, addr - wa);
            if list.len() < SHADER_WRITES_CAP {
                list.push((e, we - e));
            }
            i += 1;
            continue;
        }
        if wa < addr {
            list[i] = (wa, addr - wa);
        } else {
            list[i] = (e, we - e);
        }
        i += 1;
    }
}

/// Chunk size for CPU-overwritten detection on GPU-written SSBO ranges.
pub(crate) const GPU_WRITTEN_CHUNK: u64 = 4096;
/// Maximum number of persistent GPU-written SSBO ranges tracked at once.
pub(crate) const GPU_WRITTEN_CAP: usize = 2048;

fn hash_chunk(bytes: &[u8]) -> u64 {
    // Reserve 0 as the sentinel for an invalidated chunk.
    crate::ovk_vk::core::fast_hash_bytes(bytes) | 1
}

/// A pool memory range written by a shader, with per-chunk hashes of the CPU backing memory at write time so CPU
/// reuse (e.g., Unity reallocating freed skinning output memory for bone matrices after a scene change) can be
/// detected and invalidated without explicit CPU flushes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuWrittenRange {
    pub addr: u64,
    pub len: u64,
    /// Non-zero hash per `GPU_WRITTEN_CHUNK` bytes; `0` marks an invalidated chunk. Empty when the range has
    /// no CPU backing, in which case it stays live until explicitly invalidated.
    pub chunk_hashes: Vec<u64>,
    /// Batch generation (`WorkBufState::batch_gen`) in which `reval_bits` was recorded (`0` = unvalidated).
    reval_batch: u32,
    /// Per-chunk bitmask of chunks already revalidated in `reval_batch` without CPU mutation.
    reval_bits: Vec<u64>,
}

impl GpuWrittenRange {
    pub fn without_cpu(addr: u64, len: u64) -> Self {
        Self { addr, len, chunk_hashes: Vec::new(), reval_batch: 0, reval_bits: Vec::new() }
    }

    pub fn from_cpu_slice(addr: u64, cpu: &[u8]) -> Self {
        let len = cpu.len() as u64;
        if len == 0 {
            return Self::without_cpu(addr, 0);
        }
        let chunk_hashes: Vec<u64> = cpu.chunks(GPU_WRITTEN_CHUNK as usize).map(hash_chunk).collect();
        let reval_bits = alloc::vec![0u64; chunk_hashes.len().div_ceil(64)];
        Self { addr, len, chunk_hashes, reval_batch: 0, reval_bits }
    }

    fn chunk_span(&self, query_addr: u64, query_len: u64) -> Option<(usize, usize)> {
        if self.len == 0 {
            return None;
        }
        let q_end = end(query_addr, query_len.max(1));
        let s_end = end(self.addr, self.len);
        if query_addr >= s_end || q_end <= self.addr {
            return None;
        }
        if self.chunk_hashes.is_empty() {
            return Some((0, 0));
        }
        let ov_start = query_addr.max(self.addr) - self.addr;
        let ov_end = q_end.min(s_end) - self.addr;
        let first = (ov_start / GPU_WRITTEN_CHUNK) as usize;
        let last_excl = (ov_end.div_ceil(GPU_WRITTEN_CHUNK) as usize).min(self.chunk_hashes.len());
        if first >= last_excl {
            None
        } else {
            Some((first, last_excl))
        }
    }

    pub fn overlaps_live(&self, query_addr: u64, query_len: u64) -> bool {
        let Some((first, last_excl)) = self.chunk_span(query_addr, query_len) else {
            return false;
        };
        if self.chunk_hashes.is_empty() {
            return true;
        }
        self.chunk_hashes[first..last_excl].iter().any(|&h| h != 0)
    }

    pub fn is_exact_all_live(&self, addr: u64, len: u64) -> bool {
        self.addr == addr && self.len == len && self.len > 0 && self.chunk_hashes.iter().all(|&h| h != 0)
    }

    pub fn is_covering_all_live(&self, addr: u64, len: u64) -> bool {
        if self.len == 0 || len == 0 || self.addr > addr || end(self.addr, self.len) < end(addr, len) {
            return false;
        }
        let Some((first, last_excl)) = self.chunk_span(addr, len) else {
            return false;
        };
        if self.chunk_hashes.is_empty() {
            return true;
        }
        self.chunk_hashes[first..last_excl].iter().all(|&h| h != 0)
    }

    /// Invalidates all chunks overlapping `[clear_addr, clear_addr + clear_len)` in-place without allocation.
    /// Returns `(keep, changed)` where `keep` is `true` if any live chunk remains and `changed` is `true`
    /// if a live chunk hash was cleared (or an unhashed range was dropped).
    pub fn invalidate_overlap(&mut self, clear_addr: u64, clear_len: u64) -> (bool, bool) {
        let Some((first, last_excl)) = self.chunk_span(clear_addr, clear_len) else {
            let keep = self.chunk_hashes.is_empty() || self.chunk_hashes.iter().any(|&h| h != 0);
            return (keep, false);
        };
        if self.chunk_hashes.is_empty() {
            return (false, true);
        }
        let mut changed = false;
        for h in &mut self.chunk_hashes[first..last_excl] {
            if *h != 0 {
                *h = 0;
                changed = true;
            }
        }
        if changed {
            self.reval_batch = 0;
        }
        (self.chunk_hashes.iter().any(|&h| h != 0), changed)
    }

    /// Revalidates live chunks overlapping `[query_addr, query_addr + query_len)` against current `pool_cpu` bytes
    /// without allocation. Any chunk whose CPU bytes changed since the GPU write is invalidated. When
    /// `batch_gen != 0`, chunks already verified in the same `batch_gen` reuse the memoized check without
    /// re-hashing. Returns `(all_overlapping_chunks_live, entry_has_any_live_chunk)`.
    ///
    /// # Safety
    /// If `pool_cpu` is non-null, it must point to at least `pool_size` readable bytes.
    pub unsafe fn revalidate_against_cpu(
        &mut self,
        query_addr: u64,
        query_len: u64,
        pool_gpu_base: u64,
        pool_cpu: *const u8,
        pool_size: usize,
        batch_gen: u32,
    ) -> (bool, bool) {
        let Some((first, last_excl)) = self.chunk_span(query_addr, query_len) else {
            let keep = self.chunk_hashes.is_empty() || self.chunk_hashes.iter().any(|&h| h != 0);
            return (true, keep);
        };
        if self.chunk_hashes.is_empty() {
            return (true, true);
        }
        if batch_gen != 0 && self.reval_batch != batch_gen {
            self.reval_bits.fill(0);
            self.reval_batch = batch_gen;
        }
        let mut all_live_overlap = true;
        if !pool_cpu.is_null() && pool_gpu_base != 0 {
            for idx in first..last_excl {
                if self.chunk_hashes[idx] == 0 {
                    all_live_overlap = false;
                    continue;
                }
                let w = idx >> 6;
                let bit = 1u64 << (idx & 63);
                if batch_gen != 0 && self.reval_bits.get(w).is_some_and(|&mask| (mask & bit) != 0) {
                    continue;
                }
                let rel = (idx as u64) * GPU_WRITTEN_CHUNK;
                let chunk_addr = self.addr.saturating_add(rel);
                let chunk_len = self.len.saturating_sub(rel).min(GPU_WRITTEN_CHUNK) as usize;
                let Some(off_u64) = chunk_addr.checked_sub(pool_gpu_base) else {
                    self.chunk_hashes[idx] = 0;
                    all_live_overlap = false;
                    continue;
                };
                let Ok(off) = usize::try_from(off_u64) else {
                    self.chunk_hashes[idx] = 0;
                    all_live_overlap = false;
                    continue;
                };
                if off.saturating_add(chunk_len) > pool_size {
                    self.chunk_hashes[idx] = 0;
                    all_live_overlap = false;
                    continue;
                }
                let cur = core::slice::from_raw_parts(pool_cpu.add(off), chunk_len);
                if hash_chunk(cur) != self.chunk_hashes[idx] {
                    self.chunk_hashes[idx] = 0;
                    all_live_overlap = false;
                } else if batch_gen != 0 {
                    if let Some(slot) = self.reval_bits.get_mut(w) {
                        *slot |= bit;
                    }
                }
            }
        } else {
            all_live_overlap = self.chunk_hashes[first..last_excl].iter().all(|&h| h != 0);
        }
        let keep = self.chunk_hashes.iter().any(|&h| h != 0);
        (all_live_overlap, keep)
    }
}

/// Invalidates overlapping GPU-written chunks across `list` without allocating.
/// Returns `true` iff any range was modified or removed.
pub(crate) fn invalidate_gpu_written(list: &mut Vec<GpuWrittenRange>, addr: u64, len: u64) -> bool {
    if len == 0 {
        return false;
    }
    let mut any_changed = false;
    list.retain_mut(|r| {
        let (keep, changed) = r.invalidate_overlap(addr, len);
        if changed || !keep {
            any_changed = true;
        }
        keep
    });
    any_changed
}

/// Records a newly GPU-written range, replacing any invalidated overlap and evicting the oldest entry at capacity.
pub(crate) fn record_gpu_written(list: &mut Vec<GpuWrittenRange>, range: GpuWrittenRange) {
    if range.len == 0 {
        return;
    }
    invalidate_gpu_written(list, range.addr, range.len);
    if list.len() >= GPU_WRITTEN_CAP {
        list.remove(0);
    }
    list.push(range);
}

/// Revalidates all entries overlapping `[query_addr, query_addr + query_len)` against `pool_cpu` without allocating
/// and returns `true` iff `[query_addr, query_addr + query_len)` overlaps tracked GPU-written data and every
/// overlapping chunk is still live.
///
/// # Safety
/// If `pool_cpu` is non-null, it must point to at least `pool_size` readable bytes.
pub(crate) unsafe fn revalidate_gpu_written(
    list: &mut Vec<GpuWrittenRange>,
    query_addr: u64,
    query_len: u64,
    pool_gpu_base: u64,
    pool_cpu: *const u8,
    pool_size: usize,
    batch_gen: u32,
) -> bool {
    let mut any_overlap = false;
    let mut all_live = true;
    list.retain_mut(|r| {
        if r.chunk_span(query_addr, query_len).is_some() {
            any_overlap = true;
        }
        let (ov_all_live, keep) =
            r.revalidate_against_cpu(query_addr, query_len, pool_gpu_base, pool_cpu, pool_size, batch_gen);
        all_live &= ov_all_live;
        keep
    });
    any_overlap && all_live
}

/// Copies live GPU-written `(addr, len)` spans overlapping `[query_addr, query_addr + query_len)` into `out`
/// without allocation, making it safe to call while holding `OVK_VK`. Returns `(count, truncated)`.
pub(crate) fn copy_live_ranges_into(
    list: &[GpuWrittenRange],
    query_addr: u64,
    query_len: u64,
    out: &mut [(u64, u64)],
) -> (usize, bool) {
    let mut count = 0usize;
    for r in list {
        let Some((first, last_excl)) = r.chunk_span(query_addr, query_len) else {
            continue;
        };
        if r.chunk_hashes.is_empty() {
            if count == out.len() {
                return (count, true);
            }
            out[count] = (r.addr, r.len);
            count += 1;
            continue;
        }
        let mut run_start: Option<u64> = None;
        let mut run_end: u64 = 0;
        for idx in first..last_excl {
            if r.chunk_hashes[idx] == 0 {
                if let Some(s) = run_start.take() {
                    if count == out.len() {
                        return (count, true);
                    }
                    out[count] = (s, run_end - s);
                    count += 1;
                }
                continue;
            }
            let rel = (idx as u64) * GPU_WRITTEN_CHUNK;
            let c_addr = r.addr.saturating_add(rel);
            let c_end = c_addr.saturating_add(r.len.saturating_sub(rel).min(GPU_WRITTEN_CHUNK));
            match run_start {
                None => {
                    run_start = Some(c_addr);
                    run_end = c_end;
                }
                Some(_) if c_addr == run_end => {
                    run_end = c_end;
                }
                Some(s) => {
                    if count == out.len() {
                        return (count, true);
                    }
                    out[count] = (s, run_end - s);
                    count += 1;
                    run_start = Some(c_addr);
                    run_end = c_end;
                }
            }
        }
        if let Some(s) = run_start {
            if count == out.len() {
                return (count, true);
            }
            out[count] = (s, run_end - s);
            count += 1;
        }
    }
    (count, false)
}

/// Refreshes per-chunk CPU baseline hashes in-place after a GPU->CPU buffer readback copied `mapped -> cpu` so
/// subsequent revalidation treats those chunks as live GPU-written data rather than CPU-overwritten.
///
/// # Safety
/// If `pool_cpu` is non-null, it must point to at least `pool_size` readable bytes.
pub(crate) unsafe fn refresh_gpu_written_hashes(
    list: &mut [GpuWrittenRange],
    addr: u64,
    len: u64,
    pool_gpu_base: u64,
    pool_cpu: *const u8,
    pool_size: usize,
) {
    if len == 0 || pool_cpu.is_null() || pool_gpu_base == 0 {
        return;
    }
    for r in list {
        r.reval_batch = 0;
        if r.chunk_hashes.is_empty() {
            continue;
        }
        let Some((first, last_excl)) = r.chunk_span(addr, len) else {
            continue;
        };
        for idx in first..last_excl {
            if r.chunk_hashes[idx] == 0 {
                continue;
            }
            let rel = (idx as u64) * GPU_WRITTEN_CHUNK;
            let chunk_addr = r.addr.saturating_add(rel);
            let chunk_len = r.len.saturating_sub(rel).min(GPU_WRITTEN_CHUNK) as usize;
            let Some(off_u64) = chunk_addr.checked_sub(pool_gpu_base) else {
                continue;
            };
            let Ok(off) = usize::try_from(off_u64) else {
                continue;
            };
            if off.saturating_add(chunk_len) <= pool_size {
                r.chunk_hashes[idx] = hash_chunk(core::slice::from_raw_parts(pool_cpu.add(off), chunk_len));
            }
        }
    }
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

    /// Run 2026-12-09-bdsp40 (`build/runs/2026-12-09-bdsp40/loader.log`): after leaving a house and returning to the
    /// field, Unity reuses pool memory that previously held skinning output (`0x135550000..`) for read-only bone
    /// matrices (`0x13556a400`, len 4032). Without CPU revalidation, `ro_ssbo_gpu` bound the stale GPU skinning
    /// buffer (`diff=1`, 175-192/2s) instead of reading the new bone matrices from guest memory.
    #[test]
    fn reused_pool_range_overwritten_by_cpu_is_invalidated_for_read_only_ssbo() {
        let pool_base = 0x1_3555_0000u64;
        let skin_len = 416_320usize;
        let mut pool_cpu = vec![0xAAu8; skin_len];
        let mut list = Vec::new();
        record_gpu_written(&mut list, GpuWrittenRange::from_cpu_slice(pool_base, &pool_cpu));
        assert_eq!(list.len(), 1);

        // Untouched sub-range stays live.
        let bone_off = (0x1_3556_a400u64 - pool_base) as usize;
        let bone_len = 4032usize;
        unsafe {
            assert!(revalidate_gpu_written(
                &mut list,
                0x1_3556_a400,
                bone_len as u64,
                pool_base,
                pool_cpu.as_ptr(),
                pool_cpu.len(),
                1,
            ));
        }

        // CPU writes new bone matrices into the reused sub-range (0x3b6cb347, 0x3f7ecca0...).
        pool_cpu[bone_off..bone_off + 4].copy_from_slice(&0x3b6c_b347u32.to_le_bytes());
        pool_cpu[bone_off + 4..bone_off + 8].copy_from_slice(&0x3f7e_cca0u32.to_le_bytes());
        unsafe {
            // Same batch_gen=1 reuses memoized revalidation; advancing to batch_gen=2 detects CPU overwrite.
            assert!(revalidate_gpu_written(
                &mut list,
                0x1_3556_a400,
                bone_len as u64,
                pool_base,
                pool_cpu.as_ptr(),
                pool_cpu.len(),
                1,
            ));
            assert!(!revalidate_gpu_written(
                &mut list,
                0x1_3556_a400,
                bone_len as u64,
                pool_base,
                pool_cpu.as_ptr(),
                pool_cpu.len(),
                2,
            ));
        }
        // Unrelated chunks in the original skinning buffer remain live until overwritten.
        assert!(list[0].overlaps_live(pool_base, 4096));
        assert!(!list[0].is_exact_all_live(pool_base, skin_len as u64));

        // Once the whole range is overwritten on the CPU, revalidating prunes the entry completely.
        pool_cpu.fill(0x55);
        unsafe {
            assert!(!revalidate_gpu_written(
                &mut list,
                pool_base,
                skin_len as u64,
                pool_base,
                pool_cpu.as_ptr(),
                pool_cpu.len(),
                3,
            ));
        }
        assert!(list.is_empty());
    }

    #[test]
    fn invalidate_and_cap_eviction_keep_recent_ranges_and_drop_cleared_ones() {
        let mut list = Vec::new();
        let cpu = [0x11u8; 8192];
        record_gpu_written(&mut list, GpuWrittenRange::from_cpu_slice(0x1000_0000, &cpu));
        // Disjoint invalidation leaves the list untouched and reports no change.
        assert!(!invalidate_gpu_written(&mut list, 0x2000_0000, 4096));
        // Partial invalidation clears only the first chunk, leaving the second chunk live.
        assert!(invalidate_gpu_written(&mut list, 0x1000_0000, 4096));
        // Repeating the same cleared invalidation reports no further change.
        assert!(!invalidate_gpu_written(&mut list, 0x1000_0000, 4096));
        assert_eq!(list.len(), 1);
        assert!(!list[0].overlaps_live(0x1000_0000, 4096));
        assert!(list[0].overlaps_live(0x1000_1000, 4096));

        // Full invalidation removes the entry.
        assert!(invalidate_gpu_written(&mut list, 0x1000_1000, 4096));
        assert!(list.is_empty());

        // Reaching GPU_WRITTEN_CAP evicts the oldest entry when a new range is recorded.
        for i in 0..GPU_WRITTEN_CAP as u64 {
            record_gpu_written(&mut list, GpuWrittenRange::without_cpu((i + 1) * 0x10_0000, 0x1000));
        }
        assert_eq!(list.len(), GPU_WRITTEN_CAP);
        record_gpu_written(&mut list, GpuWrittenRange::without_cpu(0x9000_0000, 0x1000));
        assert_eq!(list.len(), GPU_WRITTEN_CAP);
        assert_eq!(list[0].addr, 0x20_0000);
        assert_eq!(list.last().unwrap().addr, 0x9000_0000);
    }

    #[test]
    fn copy_live_ranges_gaps_and_refresh_hashes_preserve_live_gpu_chunks() {
        let pool_base = 0x2000_0000u64;
        let mut pool_cpu = vec![0xAAu8; 16384];
        let mut list = Vec::new();
        // Record two 4 KiB chunks at offset 4096..12288, then invalidate the first chunk only.
        record_gpu_written(&mut list, GpuWrittenRange::from_cpu_slice(pool_base + 4096, &pool_cpu[4096..12288]));
        invalidate_gpu_written(&mut list, pool_base + 4096, 4096);

        let mut live_buf = [(0u64, 0u64); 16];
        let (cnt, trunc) = copy_live_ranges_into(&list, pool_base, 16384, &mut live_buf);
        assert!(!trunc);
        assert_eq!(&live_buf[..cnt], &[(pool_base + 8192, 4096)]);

        // Merging a batch write at 0..4096 with live persistent 8192..12288 yields only the uncovered middle/tail.
        let gaps = pool_gaps_from_covered(&[(pool_base, 4096)], &live_buf[..cnt], pool_base, 16384).unwrap();
        assert_eq!(gaps, vec![(pool_base + 4096, 4096), (pool_base + 12288, 4096)]);

        // Simulate a GPU->CPU readback updating CPU bytes at 8192..12288 and refreshing baseline hashes.
        pool_cpu[8192..12288].fill(0x5A);
        unsafe {
            refresh_gpu_written_hashes(&mut list, pool_base + 8192, 4096, pool_base, pool_cpu.as_ptr(), pool_cpu.len());
            assert!(revalidate_gpu_written(
                &mut list,
                pool_base + 8192,
                4096,
                pool_base,
                pool_cpu.as_ptr(),
                pool_cpu.len(),
                1,
            ));
        }
    }

    #[test]
    fn is_fully_covered_and_invalidate_interval_handle_splits() {
        let mut list = vec![(0x1000, 0x4000)];
        assert!(is_fully_covered(&list, 0x1000, 0x4000));
        assert!(is_fully_covered(&list, 0x2000, 0x1000));
        assert!(!is_fully_covered(&list, 0x1000, 0x5000));

        invalidate_interval(&mut list, 0x2000, 0x1000);
        assert!(!is_fully_covered(&list, 0x1000, 0x4000));
        assert!(is_fully_covered(&list, 0x1000, 0x1000));
        assert!(is_fully_covered(&list, 0x3000, 0x2000));
    }

    #[test]
    fn overlaps_any_and_is_covering_all_live_check_subranges() {
        let list = vec![(0x1000, 0x2000), (0x5000, 0x1000)];
        assert!(!overlaps_any(&list, 0x3000, 0x2000));
        assert!(overlaps_any(&list, 0x2800, 0x1000));
        assert!(!overlaps_any(&list, 0x1000, 0));

        let cpu = [0x33u8; 8192];
        let mut r = GpuWrittenRange::from_cpu_slice(0x10_0000, &cpu);
        assert!(r.is_covering_all_live(0x10_0000, 8192));
        assert!(r.is_covering_all_live(0x10_0200, 2048));
        assert!(r.is_covering_all_live(0x10_1400, 1024));
        assert!(!r.is_covering_all_live(0x0F_F000, 8192));
        assert!(!r.is_covering_all_live(0x10_1000, 8192));

        // Invalidating only chunk 0 preserves coverage of chunk 1.
        assert_eq!(r.invalidate_overlap(0x10_0000, 4096), (true, true));
        assert!(!r.is_covering_all_live(0x10_0000, 4096));
        assert!(r.is_covering_all_live(0x10_1000, 4096));
        assert!(!r.is_covering_all_live(0x10_0800, 4096));

        let unc = GpuWrittenRange::without_cpu(0x20_0000, 4096);
        assert!(unc.is_covering_all_live(0x20_0400, 512));
    }
}
