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
    let grown = avail
        .saturating_sub(S1_OUTSIDE_HEAP)
        .min(nso_res.saturating_add(S1_HOST_HEAP_MAX));
    before.max(grown) & !ALIGN_2M
}

/// The free heap the game is told, for a heap of `total` bytes with `free` bytes free: as if the heap had
/// [`S1_GAME_VIEW`] bytes. The host's part counts as in use.
pub fn game_view_free(free: u64, total: u64) -> u64 {
    free.saturating_sub(total.saturating_sub(S1_GAME_VIEW))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
