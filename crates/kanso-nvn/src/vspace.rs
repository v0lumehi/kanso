//! Synthetic 40-bit GPU virtual address space and CPU-backing mapping table.
//!
//! Assigns non-colliding synthetic GPU VAs in `[0x80_0000_0000, 0xFC_0000_0000)`
//! and tracks contiguous linear aliases as well as sparse 4 KiB sub-range
//! mappings in a fixed-capacity sorted interval table with automatic splitting
//! and coalescing (strictly zero heap allocation for Switch 2 game threads).

use core::sync::atomic::{AtomicBool, Ordering};

/// Start of the synthetic 40-bit GPU virtual address window (inclusive).
pub const VSPACE_VA_START: u64 = 0x80_0000_0000;

/// End of the synthetic 40-bit GPU virtual address window (exclusive).
pub const VSPACE_VA_END: u64 = 0xFC_0000_0000;

/// Virtual mapping page granularity (4 KiB).
pub const VPAGE_SIZE: u64 = 0x1000;

/// Pool VA allocation alignment (1 MiB, matching Switch 2 OunceVK pool spans).
pub const VPOOL_ALIGN: u64 = 0x10_0000;

/// Maximum concurrent pool reservations tracked by [`VSpace`].
pub const MAX_POOLS: usize = 1024;

/// Maximum coalesced mapping intervals tracked by [`VSpace`].
pub const MAX_VMAPS: usize = 8192;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct PoolRegion {
    base: u64,
    size: u64,
}

impl PoolRegion {
    const EMPTY: Self = Self { base: 0, size: 0 };
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct VMapEntry {
    gpu_start: u64,
    size: u64,
    cpu_base: usize,
}

impl VMapEntry {
    const EMPTY: Self = Self {
        gpu_start: 0,
        size: 0,
        cpu_base: 0,
    };

    #[inline]
    fn gpu_end(&self) -> u64 {
        self.gpu_start + self.size
    }

    #[inline]
    fn cpu_end(&self) -> usize {
        self.cpu_base + self.size as usize
    }
}

/// Synthetic GPU virtual address allocator and GPU->CPU mapping table.
#[derive(Debug)]
pub struct VSpace {
    cursor: u64,
    pools: [PoolRegion; MAX_POOLS],
    pool_len: usize,
    maps: [VMapEntry; MAX_VMAPS],
    map_len: usize,
}

impl Default for VSpace {
    fn default() -> Self {
        Self::new()
    }
}

impl VSpace {
    /// Creates an empty virtual address space covering `[VSPACE_VA_START, VSPACE_VA_END)`.
    pub const fn new() -> Self {
        Self {
            cursor: VSPACE_VA_START,
            pools: [PoolRegion::EMPTY; MAX_POOLS],
            pool_len: 0,
            maps: [VMapEntry::EMPTY; MAX_VMAPS],
            map_len: 0,
        }
    }

    fn insert_pool(&mut self, idx: usize, entry: PoolRegion) -> bool {
        if self.pool_len >= MAX_POOLS || idx > self.pool_len {
            return false;
        }
        self.pools.copy_within(idx..self.pool_len, idx + 1);
        self.pools[idx] = entry;
        self.pool_len += 1;
        true
    }

    fn remove_pool(&mut self, idx: usize) -> PoolRegion {
        let removed = self.pools[idx];
        self.pools.copy_within(idx + 1..self.pool_len, idx);
        self.pool_len -= 1;
        self.pools[self.pool_len] = PoolRegion::EMPTY;
        removed
    }

    fn insert_map(&mut self, idx: usize, entry: VMapEntry) -> bool {
        if self.map_len >= MAX_VMAPS || idx > self.map_len {
            return false;
        }
        self.maps.copy_within(idx..self.map_len, idx + 1);
        self.maps[idx] = entry;
        self.map_len += 1;
        true
    }

    fn remove_map(&mut self, idx: usize) {
        self.maps.copy_within(idx + 1..self.map_len, idx);
        self.map_len -= 1;
        self.maps[self.map_len] = VMapEntry::EMPTY;
    }

    /// Allocates a non-colliding synthetic GPU VA range for a pool of `size` bytes.
    ///
    /// A `size` of 0 reserves a single [`VPOOL_ALIGN`] span. Returns `None` if no
    /// contiguous range of the aligned size fits or [`MAX_POOLS`] is full.
    pub fn alloc_pool_va(&mut self, size: u64) -> Option<u64> {
        if self.pool_len >= MAX_POOLS {
            return None;
        }
        let span = size.max(1).checked_add(VPOOL_ALIGN - 1)? & !(VPOOL_ALIGN - 1);
        if span > VSPACE_VA_END - VSPACE_VA_START {
            return None;
        }
        let base = self
            .free_from(self.cursor, VSPACE_VA_END, span)
            .or_else(|| self.free_from(VSPACE_VA_START, self.cursor, span))?;

        let idx = self.pools[..self.pool_len].partition_point(|p| p.base < base);
        if !self.insert_pool(idx, PoolRegion { base, size: span }) {
            return None;
        }
        let next = base + span;
        self.cursor = if next >= VSPACE_VA_END {
            VSPACE_VA_START
        } else {
            next
        };
        Some(base)
    }

    fn free_from(&self, from: u64, to: u64, want: u64) -> Option<u64> {
        let mut at = from;
        for p in &self.pools[..self.pool_len] {
            let end = p.base + p.size;
            if end <= at {
                continue;
            }
            if let Some(req_end) = at.checked_add(want) {
                if p.base >= req_end {
                    return (req_end <= to).then_some(at);
                }
            } else {
                return None;
            }
            at = end;
        }
        let req_end = at.checked_add(want)?;
        (req_end <= to).then_some(at)
    }

    /// Maps `[gpu_start, gpu_start + size)` to `[cpu_base, cpu_base + size)`.
    ///
    /// Overlapping existing mappings are trimmed or split cleanly, and adjacent
    /// contiguous CPU-backed mappings are coalesced into a single entry.
    pub fn map_range(&mut self, gpu_start: u64, size: u64, cpu_base: *const u8) -> bool {
        if size == 0 || cpu_base.is_null() {
            return false;
        }
        let Some(gpu_end) = gpu_start.checked_add(size) else {
            return false;
        };
        if gpu_start < VSPACE_VA_START || gpu_end > VSPACE_VA_END {
            return false;
        }
        let Ok(size_usize) = usize::try_from(size) else {
            return false;
        };
        let cpu_addr = cpu_base as usize;
        if cpu_addr.checked_add(size_usize).is_none() {
            return false;
        }

        if !self.unmap_range(gpu_start, size) {
            return false;
        }

        let idx = self.maps[..self.map_len].partition_point(|e| e.gpu_start < gpu_start);
        if idx > 0 {
            let prev = &mut self.maps[idx - 1];
            if prev.gpu_end() == gpu_start && prev.cpu_end() == cpu_addr {
                prev.size += size;
                if idx < self.map_len {
                    let next = self.maps[idx];
                    if self.maps[idx - 1].gpu_end() == next.gpu_start
                        && self.maps[idx - 1].cpu_end() == next.cpu_base
                    {
                        self.maps[idx - 1].size += next.size;
                        self.remove_map(idx);
                    }
                }
                return true;
            }
        }
        if idx < self.map_len {
            let next = &mut self.maps[idx];
            if gpu_end == next.gpu_start && cpu_addr + size_usize == next.cpu_base {
                next.gpu_start = gpu_start;
                next.size += size;
                next.cpu_base = cpu_addr;
                return true;
            }
        }

        self.insert_map(
            idx,
            VMapEntry {
                gpu_start,
                size,
                cpu_base: cpu_addr,
            },
        )
    }

    /// Maps a 4 KiB-aligned sparse sub-range `[gpu_start, gpu_start + size)`.
    pub fn map_sparse_4k(&mut self, gpu_start: u64, size: u64, cpu_base: *const u8) -> bool {
        if ((gpu_start | size) & (VPAGE_SIZE - 1)) != 0 {
            return false;
        }
        self.map_range(gpu_start, size, cpu_base)
    }

    /// Unmaps `[gpu_start, gpu_start + size)`, splitting any partially covered entries.
    pub fn unmap_range(&mut self, gpu_start: u64, size: u64) -> bool {
        if size == 0 {
            return true;
        }
        let Some(gpu_end) = gpu_start.checked_add(size) else {
            return false;
        };
        if gpu_start < VSPACE_VA_START || gpu_end > VSPACE_VA_END {
            return false;
        }

        let mut idx = self.maps[..self.map_len].partition_point(|e| e.gpu_end() <= gpu_start);
        while idx < self.map_len {
            let e = self.maps[idx];
            if e.gpu_start >= gpu_end {
                break;
            }
            let e_end = e.gpu_end();
            if e.gpu_start < gpu_start && e_end > gpu_end {
                let right_off = (gpu_end - e.gpu_start) as usize;
                let right = VMapEntry {
                    gpu_start: gpu_end,
                    size: e_end - gpu_end,
                    cpu_base: e.cpu_base + right_off,
                };
                if !self.insert_map(idx + 1, right) {
                    return false;
                }
                self.maps[idx].size = gpu_start - e.gpu_start;
                break;
            } else if e.gpu_start < gpu_start {
                self.maps[idx].size = gpu_start - e.gpu_start;
                idx += 1;
            } else if e_end > gpu_end {
                let delta = (gpu_end - e.gpu_start) as usize;
                self.maps[idx].gpu_start = gpu_end;
                self.maps[idx].size = e_end - gpu_end;
                self.maps[idx].cpu_base += delta;
                break;
            } else {
                self.remove_map(idx);
            }
        }
        true
    }

    /// Releases a previously allocated pool VA range and unmaps all mappings inside it.
    pub fn unmap_pool(&mut self, pool_va: u64) -> bool {
        let Ok(idx) = self.pools[..self.pool_len].binary_search_by_key(&pool_va, |p| p.base) else {
            return false;
        };
        let pool = self.remove_pool(idx);
        self.unmap_range(pool.base, pool.size)
    }

    /// Resolves `gpu_addr` to `(cpu_ptr, available_bytes)` within the mapped range.
    pub fn resolve_cpu_ptr(&self, gpu_addr: u64) -> Option<(*const u8, usize)> {
        if !(VSPACE_VA_START..VSPACE_VA_END).contains(&gpu_addr) {
            return None;
        }
        let idx = self.maps[..self.map_len].partition_point(|e| e.gpu_start <= gpu_addr);
        if idx == 0 {
            return None;
        }
        let e = &self.maps[idx - 1];
        let off = gpu_addr - e.gpu_start;
        if off >= e.size {
            return None;
        }
        let rem = e.size - off;
        let avail = usize::try_from(rem).unwrap_or(usize::MAX);
        let ptr = (e.cpu_base + off as usize) as *const u8;
        Some((ptr, avail))
    }

    /// Gathers `[gpu_addr, gpu_addr + dst.len())` across sparse/non-contiguous `VMapEntry` runs,
    /// zero-filling unmapped holes. Returns `true` if at least one byte overlapped a mapped page.
    ///
    /// # Safety
    /// Caller must ensure every mapped `cpu_base..cpu_base+size` slice overlapping `gpu_addr..`
    /// points to valid readable host/guest memory for the duration of this call.
    pub unsafe fn gather_bytes(&self, gpu_addr: u64, dst: &mut [u8]) -> bool {
        dst.fill(0);
        if dst.is_empty() || !(VSPACE_VA_START..VSPACE_VA_END).contains(&gpu_addr) {
            return false;
        }
        let req_end = gpu_addr.saturating_add(dst.len() as u64);
        let mut idx = self.maps[..self.map_len].partition_point(|e| e.gpu_end() <= gpu_addr);
        let mut any = false;
        while idx < self.map_len {
            let e = &self.maps[idx];
            if e.gpu_start >= req_end {
                break;
            }
            let ov_start = gpu_addr.max(e.gpu_start);
            let ov_end = req_end.min(e.gpu_end());
            if ov_end > ov_start {
                let len = (ov_end - ov_start) as usize;
                let src_off = (ov_start - e.gpu_start) as usize;
                let dst_off = (ov_start - gpu_addr) as usize;
                let src = core::slice::from_raw_parts((e.cpu_base + src_off) as *const u8, len);
                dst[dst_off..dst_off + len].copy_from_slice(src);
                any = true;
            }
            idx += 1;
        }
        any
    }

    /// Number of active pool VA reservations.
    pub fn pool_count(&self) -> usize {
        self.pool_len
    }

    /// Number of active coalesced mapping entries.
    pub fn map_count(&self) -> usize {
        self.map_len
    }
}

// Process-wide anchor: C NVN pool ABI carries no Rust context.
static VSPACE_LOCK: AtomicBool = AtomicBool::new(false);
static mut VSPACE_GLOBAL: VSpace = VSpace::new();

struct VSpaceGuard;

impl Drop for VSpaceGuard {
    fn drop(&mut self) {
        VSPACE_LOCK.store(false, Ordering::Release);
    }
}

/// Acquires the process-wide [`VSpace`] spinlock and runs `f` with exclusive access.
pub fn with_global_vspace<R>(f: impl FnOnce(&mut VSpace) -> R) -> R {
    while VSPACE_LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    let _guard = VSpaceGuard;
    // SAFETY: `VSPACE_LOCK` guarantees mutually exclusive access to `VSPACE_GLOBAL`.
    unsafe { f(&mut *core::ptr::addr_of_mut!(VSPACE_GLOBAL)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_and_unmap_pool_never_collide() {
        let mut vs = VSpace::new();
        let a = vs.alloc_pool_va(0x1000).expect("alloc a");
        let b = vs.alloc_pool_va(0x20_0001).expect("alloc b");
        assert_eq!(a, VSPACE_VA_START);
        assert_eq!(b, VSPACE_VA_START + VPOOL_ALIGN);
        assert_eq!(vs.pool_count(), 2);

        let zero_sz = vs.alloc_pool_va(0).expect("alloc zero");
        assert_eq!(zero_sz, b + 3 * VPOOL_ALIGN);

        assert!(vs.unmap_pool(b));
        assert!(!vs.unmap_pool(b));
        assert_eq!(vs.pool_count(), 2);

        // Force cursor near end and wrap around without colliding with `a`.
        vs.cursor = VSPACE_VA_END - VPOOL_ALIGN;
        let tail = vs.alloc_pool_va(VPOOL_ALIGN).expect("tail");
        assert_eq!(tail, VSPACE_VA_END - VPOOL_ALIGN);
        let wrapped = vs.alloc_pool_va(VPOOL_ALIGN).expect("wrapped");
        assert_eq!(wrapped, a + VPOOL_ALIGN);
    }

    #[test]
    fn linear_alias_and_bounds_resolution() {
        let mut vs = VSpace::new();
        let backing = [0x11u8; 4096];
        let base = vs.alloc_pool_va(4096).expect("pool");
        assert!(vs.map_range(base, 4096, backing.as_ptr()));
        assert_eq!(vs.map_count(), 1);

        let (p0, avail0) = vs.resolve_cpu_ptr(base).expect("start");
        assert_eq!(p0, backing.as_ptr());
        assert_eq!(avail0, 4096);

        let (p_mid, avail_mid) = vs.resolve_cpu_ptr(base + 123).expect("mid");
        assert_eq!(p_mid, unsafe { backing.as_ptr().add(123) });
        assert_eq!(avail_mid, 4096 - 123);

        assert!(vs.resolve_cpu_ptr(base + 4096).is_none());
        assert!(vs.resolve_cpu_ptr(VSPACE_VA_START - 1).is_none());
        assert!(vs.resolve_cpu_ptr(VSPACE_VA_END).is_none());
    }

    #[test]
    fn sparse_4k_subrange_split_overwrite_and_coalesce() {
        let mut vs = VSpace::new();
        let phys_a = [0xAAu8; 0x5000];
        let phys_b = [0xBBu8; 0x1000];
        let pool = vs.alloc_pool_va(0x10_0000).expect("pool");

        // Map 5 contiguous pages linearly, then punch/overwrite middle 4 KiB page.
        assert!(vs.map_sparse_4k(pool, 0x5000, phys_a.as_ptr()));
        assert_eq!(vs.map_count(), 1);

        assert!(vs.map_sparse_4k(pool + 0x2000, 0x1000, phys_b.as_ptr()));
        assert_eq!(vs.map_count(), 3);

        let (p0, a0) = vs.resolve_cpu_ptr(pool + 0x1000).expect("left");
        assert_eq!(p0, unsafe { phys_a.as_ptr().add(0x1000) });
        assert_eq!(a0, 0x1000);

        let (p1, a1) = vs.resolve_cpu_ptr(pool + 0x2000).expect("mid");
        assert_eq!(p1, phys_b.as_ptr());
        assert_eq!(a1, 0x1000);

        let (p2, a2) = vs.resolve_cpu_ptr(pool + 0x3000).expect("right");
        assert_eq!(p2, unsafe { phys_a.as_ptr().add(0x3000) });
        assert_eq!(a2, 0x2000);

        // Restoring the middle page with contiguous phys_a coalesces back into 1 entry.
        assert!(vs.map_sparse_4k(pool + 0x2000, 0x1000, unsafe { phys_a.as_ptr().add(0x2000) }));
        assert_eq!(vs.map_count(), 1);

        // Unmapping middle page splits into 2 entries with a 4 KiB hole.
        assert!(vs.unmap_range(pool + 0x1000, 0x1000));
        assert_eq!(vs.map_count(), 2);
        assert!(vs.resolve_cpu_ptr(pool + 0x1000).is_none());
        assert!(vs.resolve_cpu_ptr(pool + 0x2000).is_some());

        // Finalizing pool clears all mappings in it.
        assert!(vs.unmap_pool(pool));
        assert_eq!(vs.map_count(), 0);
        assert!(vs.resolve_cpu_ptr(pool).is_none());
    }

    #[test]
    fn rejects_invalid_inputs_safely() {
        let mut vs = VSpace::new();
        let buf = [1u8; 4096];
        assert!(!vs.map_range(VSPACE_VA_START, 0, buf.as_ptr()));
        assert!(!vs.map_range(VSPACE_VA_START, 4096, core::ptr::null()));
        assert!(!vs.map_range(VSPACE_VA_START - 4096, 4096, buf.as_ptr()));
        assert!(!vs.map_range(VSPACE_VA_END - 4096, 8192, buf.as_ptr()));
        assert!(!vs.map_sparse_4k(VSPACE_VA_START + 1, 4096, buf.as_ptr()));
        assert!(vs.alloc_pool_va(VSPACE_VA_END - VSPACE_VA_START + 1).is_none());
    }

    #[test]
    fn enforces_fixed_capacity_without_allocating() {
        let mut vs = VSpace::new();
        for _ in 0..MAX_POOLS {
            assert!(vs.alloc_pool_va(VPOOL_ALIGN).is_some());
        }
        assert_eq!(vs.pool_count(), MAX_POOLS);
        assert!(vs.alloc_pool_va(VPOOL_ALIGN).is_none());
        assert!(vs.unmap_pool(VSPACE_VA_START));
        assert_eq!(vs.pool_count(), MAX_POOLS - 1);
    }

    #[test]
    fn global_vspace_spinlock_works() {
        let buf = [0x42u8; 4096];
        let va = with_global_vspace(|vs| {
            let va = vs.alloc_pool_va(4096).expect("global alloc");
            assert!(vs.map_range(va, 4096, buf.as_ptr()));
            va
        });
        let resolved = with_global_vspace(|vs| {
            let res = vs.resolve_cpu_ptr(va + 16);
            assert!(vs.unmap_pool(va));
            res
        });
        assert_eq!(resolved, Some((unsafe { buf.as_ptr().add(16) }, 4096 - 16)));
    }

    #[test]
    fn gather_bytes_stitches_non_contiguous_pages_and_zeroes_holes() {
        let mut vs = VSpace::new();
        let pool = vs.alloc_pool_va(0x4000).expect("alloc");
        let page0 = [0x11u8; 4096];
        let page2 = [0x22u8; 4096];
        assert!(vs.map_sparse_4k(pool, 0x1000, page0.as_ptr()));
        assert!(vs.map_sparse_4k(pool + 0x2000, 0x1000, page2.as_ptr()));

        let mut out = [0xFFu8; 0x3000];
        let any = unsafe { vs.gather_bytes(pool, &mut out) };
        assert!(any);
        assert!(out[..0x1000].iter().all(|&b| b == 0x11));
        assert!(out[0x1000..0x2000].iter().all(|&b| b == 0x00));
        assert!(out[0x2000..0x3000].iter().all(|&b| b == 0x22));

        assert!(!unsafe { vs.gather_bytes(pool + 0x1000, &mut out[..0x1000]) });
        assert!(out[..0x1000].iter().all(|&b| b == 0x00));
    }
}
