//! Measurement: does the game end memory that a live NVN memory pool still has?
//!
//! Super Smash Bros. Ultimate ends 1.5 to 3.5 s after a fight loads with a data abort (console report
//! 2168-0002, runs 2026-12-10-ssbu29 to menu3), and no line of `loader.log` comes before it. The loader reads
//! and writes the CPU memory of each live pool long after the game made it: uploads of textures, uniform and
//! vertex data, the glyph cache check and the GPU reports that land when a fence completes. When the game
//! unmaps memory (`svcUnmapPhysicalMemory`) under a pool it has not finalized, the next of these accesses is a
//! data abort in the loader. Each unmap is checked against the pools before it goes to the kernel, and a hit
//! is logged.

use crate::ovk_types::OuncePool;

/// A live pool with CPU memory in an unmapped range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PoolHit {
    pub key: u64,
    pub cpu: u64,
    pub size: u64,
    pub gpu: u64,
    pub flags: i32,
}

/// The number of live pools whose CPU memory overlaps `addr..addr + size`, and the first of them.
pub(crate) fn live_pools_in<'a>(
    pools: impl IntoIterator<Item = &'a OuncePool>,
    addr: u64,
    size: u64,
) -> (usize, Option<PoolHit>) {
    let end = addr.saturating_add(size);
    let mut count = 0;
    let mut first = None;
    for p in pools {
        if !p.in_use || p.cpu.is_null() || p.size == 0 {
            continue;
        }
        let lo = p.cpu as u64;
        let hi = lo.saturating_add(p.size as u64);
        if lo < end && addr < hi {
            count += 1;
            first.get_or_insert(PoolHit { key: p.key_obj, cpu: lo, size: p.size as u64, gpu: p.gpu_base, flags: p.flags });
        }
    }
    (count, first)
}

/// [`live_pools_in`] over the pools of the NVN tables. Takes `NVN_TABLES`: call it where no lock of the
/// loader is held (the SVC dispatch of a game thread).
pub(crate) fn live_pools_in_tables(addr: u64, size: u64) -> (usize, Option<PoolHit>) {
    let tbl = super::NVN_TABLES.lock();
    live_pools_in(tbl.pools.iter().map(|p| &**p), addr, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(cpu: usize, size: usize, in_use: bool) -> OuncePool {
        OuncePool { in_use, key_obj: cpu as u64 + 1, cpu: cpu as *mut u8, size, gpu_base: 0x1_0000_0000, ..OuncePool::default() }
    }

    #[test]
    fn an_unmap_under_a_live_pool_is_a_hit() {
        let pools = [pool(0x10_0000, 0x4_0000, true), pool(0x20_0000, 0x1000, true)];
        let (n, first) = live_pools_in(pools.iter(), 0x13_0000, 0x2_0000);
        assert_eq!(n, 1);
        assert_eq!(first.map(|h| h.cpu), Some(0x10_0000));
    }

    #[test]
    fn a_finalized_pool_and_memory_next_to_a_pool_are_no_hit() {
        let pools = [pool(0x10_0000, 0x4_0000, false), pool(0x20_0000, 0x1000, true)];
        assert_eq!(live_pools_in(pools.iter(), 0x10_0000, 0x4_0000).0, 0);
        assert_eq!(live_pools_in(pools.iter(), 0x1f_0000, 0x1_0000).0, 0);
        assert_eq!(live_pools_in(pools.iter(), 0x20_1000, 0x1000).0, 0);
    }

    #[test]
    fn an_unmap_over_several_pools_counts_each() {
        let pools = [pool(0x10_0000, 0x1000, true), pool(0x10_2000, 0x1000, true), pool(0x50_0000, 0x1000, true)];
        let (n, first) = live_pools_in(pools.iter(), 0x10_0000, 0x10_0000);
        assert_eq!(n, 2);
        assert_eq!(first.map(|h| h.cpu), Some(0x10_0000));
    }
}
