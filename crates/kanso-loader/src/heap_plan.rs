//! How much memory a Switch 1 title's process takes for the host heap, and how much of it the game is told.
//!
//! The game, the loader and the Vulkan driver allocate from one heap (libounce's malloc). The game asks how
//! much memory is free and sizes its own pools with the answer, so the answer stays below 4 GiB, as on a
//! Switch 1. The driver takes its GPU memory from the same heap in blocks of 16 MiB and a little more. The
//! allocator places a block inside one of its 32 MiB chunks, so one chunk holds one such block and the
//! other half of the chunk is of no use to the driver. Measured on Octopath Traveler II with a heap of
//! 3584 MiB: the driver could not get its 75th block while 1050 MiB of the heap were free.
//!
//! The heap is thus larger than what the game is told. The part above [`S1_GAME_VIEW`] is the host's own:
//! the game never hears of it. Nothing here is per title.

const MIB: u64 = 1 << 20;
const ALIGN_2M: u64 = 0x1F_FFFF;

/// The heap the game is told about: the size of the whole heap before it grew.
pub const S1_GAME_VIEW: u64 = 3584 * MIB;
/// The largest host heap.
pub const S1_HOST_HEAP_MAX: u64 = 6144 * MIB;
/// Memory of the process that stays outside the heap (thread stacks, kernel objects, mapped services).
pub const S1_OUTSIDE_HEAP: u64 = 1024 * MIB;

/// Bytes to ask the kernel for: the game's modules (`nso_res`) and the host heap. `avail` is what the
/// process can still take. Never less than the rule before the host got its own part.
pub fn s1_total_size(avail: u64, nso_res: u64) -> u64 {
    let before = avail.min(nso_res.saturating_add(S1_GAME_VIEW));
    let grown = avail.saturating_sub(S1_OUTSIDE_HEAP).min(nso_res.saturating_add(S1_HOST_HEAP_MAX));
    before.max(grown) & !ALIGN_2M
}

/// The free heap the game is told, for a heap of `total` bytes with `free` bytes free: as if the heap had
/// [`S1_GAME_VIEW`] bytes. The host's part counts as in use.
pub fn game_view_free(free: u64, total: u64) -> u64 {
    free.saturating_sub(total.saturating_sub(S1_GAME_VIEW))
}

/// The kernel heap size for a Switch 2 game heap of `req` bytes. The kernel heap starts at the heap region
/// (`region`); the host's live heap starts at `live_base`, which hbloader places above the start of the
/// region, and is `live_host` bytes long; the game's heap follows it. So the kernel heap must also hold the
/// part below `live_base`. Without that part the top of the game's heap is not mapped, and the first write
/// there ends the process with no report (Tears of the Kingdom, 85 MiB short, run 2026-12-09-totk12).
/// The kernel takes only multiples of 2 MiB (else `InvalidSize`, 0xCA01, run 2026-12-09-totk14), and the part
/// below `live_base` is not one, so the size is rounded up.
pub fn s2_kernel_heap_size(region: u64, live_base: u64, live_host: u64, req: u64) -> u64 {
    (live_base.saturating_sub(region) + live_host + req + ALIGN_2M) & !ALIGN_2M
}

/// The largest Switch 2 game heap: what is left of the kernel's heap region (`region`, `region_size` bytes)
/// above the host's live heap (`live_base`, `live_host` bytes). A larger `SetHeapSize` fails with
/// `InvalidSize` (0xCA01): Tears of the Kingdom was told 8864 MiB, asked for 7786 MiB, and the region had
/// room for 7772 MiB (run 2026-12-09-totk13). The game is never told more than this.
pub fn s2_game_heap_ceiling(region: u64, region_size: u64, live_base: u64, live_host: u64) -> u64 {
    (region + region_size).saturating_sub(live_base + live_host) & !ALIGN_2M
}

/// What a Switch 2 game hears as used memory (`GetInfo` 7 and 22) next to a total of `base + told`: what it
/// holds (`base`, its heap and the physical memory it mapped) and the part of `told` that is not there
/// (`told` above `game_max`). Fire Emblem Fortune's Weave maps all memory it hears is free in one call:
/// told 8864 MiB with 8632 MiB there, the kernel refused it (run 2026-12-09-few02).
pub fn s2_game_used(base: u64, heap_now: u64, phys: u64, told: u64, game_max: u64) -> u64 {
    base + heap_now + phys + told.saturating_sub(game_max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_heap_ends_at_the_heap_region() {
        // Run 2026-12-09-totk13: an 8 GiB region, the live heap 85 MiB above its start, 334 MiB host.
        let (region, live_base, live_host) = (0x59_3b00_0000u64, 0x59_404a_f000u64, 334 * MIB);
        let ceiling = s2_game_heap_ceiling(region, 8192 * MIB, live_base, live_host);
        assert!(ceiling < 7786 * MIB, "Tears of the Kingdom's request does not fit");
        assert!(ceiling > 7700 * MIB);
        assert_eq!(ceiling & ALIGN_2M, 0);
        let kernel = s2_kernel_heap_size(region, live_base, live_host, ceiling);
        assert!(kernel <= 8192 * MIB);
        // A host heap past the end of the region leaves nothing for the game.
        assert_eq!(s2_game_heap_ceiling(region, 64 * MIB, live_base, live_host), 0);
    }

    #[test]
    fn the_kernel_heap_holds_the_part_below_the_live_heap() {
        // Run 2026-12-09-totk12: region 0x593b000000, live heap at 0x59404af000, 334 MiB host, 7786 MiB game.
        let (region, live_base, live_host, req) = (0x59_3b00_0000u64, 0x59_404a_f000u64, 334 * MIB, 7786 * MIB);
        let size = s2_kernel_heap_size(region, live_base, live_host, req);
        let game_end = live_base + live_host + req;
        assert!(region + size >= game_end);
        assert!(region + size < game_end + 2 * MIB);
        assert_eq!(size & ALIGN_2M, 0, "the kernel takes only multiples of 2 MiB");
        assert!(size > live_host + req);
        // Without a part below the live heap, nothing is added.
        assert_eq!(s2_kernel_heap_size(region, region, live_host, req), live_host + req);
    }

    #[test]
    fn the_host_heap_grows_when_the_process_has_the_memory() {
        // Octopath Traveler II: 248 MiB of modules, 8896 MiB to take.
        let total = s1_total_size(8896 * MIB, 248 * MIB);
        assert_eq!(total, (248 + 6144) * MIB);
        // Super Mario Galaxy: 3176 MiB of modules. 1024 MiB stay outside the heap.
        let total = s1_total_size(8896 * MIB, 3176 * MIB);
        assert_eq!(total, (8896 - 1024) * MIB);
        assert!(total - 3176 * MIB > S1_GAME_VIEW);
    }

    #[test]
    fn a_process_with_little_memory_gets_what_it_got_before() {
        // Less than the reserve can give: the rule from before the change.
        assert_eq!(s1_total_size(4000 * MIB, 248 * MIB), (248 + 3584) * MIB);
        assert_eq!(s1_total_size(1000 * MIB, 248 * MIB), 1000 * MIB);
        // The result is a whole number of 2 MiB pages.
        assert_eq!(s1_total_size(1001 * MIB, 248 * MIB) & ALIGN_2M, 0);
    }

    #[test]
    fn the_game_is_told_the_same_as_with_the_heap_before() {
        // A heap of 6144 MiB with 1034 MiB in use (the shader pack and the driver's first blocks): the game
        // hears 2550 MiB, as with a heap of 3584 MiB, not 5110 MiB.
        let total = 6144 * MIB;
        assert_eq!(game_view_free(total - 1034 * MIB, total), 2550 * MIB);
        // A heap that did not grow: the free size as it is.
        assert_eq!(game_view_free(2550 * MIB, S1_GAME_VIEW), 2550 * MIB);
        assert_eq!(game_view_free(100 * MIB, 3000 * MIB), 100 * MIB);
        // More in use than the game's part: nothing is free for the game, and the count does not wrap.
        assert_eq!(game_view_free(2000 * MIB, total), 0);
    }

    #[test]
    fn a_switch2_game_hears_only_the_memory_that_is_there_as_free() {
        // Run 2026-12-09-few02: told 8864 MiB, 8632 MiB there, nothing in use yet; the game mapped all it heard
        // was free (8862 MiB) and the kernel refused it.
        let (base, told, max) = (128 * MIB, 8864 * MIB, 8632 * MIB);
        let used = s2_game_used(base, 0, 4096, told, max);
        assert_eq!(base + told - used, max - 4096);
        // Heap and mapped memory count as used too.
        assert_eq!(base + told - s2_game_used(base, 1000 * MIB, 32 * MIB, told, max), max - 1032 * MIB);
        // Told no more than is there: as before.
        assert_eq!(s2_game_used(base, 5 * MIB, 0, 7000 * MIB, 7772 * MIB), base + 5 * MIB);
    }
}
