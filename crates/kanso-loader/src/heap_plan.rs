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

use core::sync::atomic::{AtomicU64, Ordering};

const MIB: u64 = 1 << 20;
const ALIGN_2M: u64 = 0x1F_FFFF;

/// The heap the game is told about: 3.5 GiB game view, so after ~317 MiB startup overhead games see
/// ~3267 MiB (matching a real Switch 1 application heap and fitting titles like Animal Crossing: New Horizons
/// whose `AppStaticHeap` is 2015 MiB).
pub const S1_GAME_VIEW: u64 = 3584 * MIB;
/// The largest host heap: 3584 MiB game view plus 2048 MiB host headroom for driver/shader chunks.
/// Keeping this at 5632 MiB leaves ~3.2 GiB free outside the heap on a 9120 MiB process for Switch 1 physical
/// maps (Octopath 2 maps 2615 MiB and Smash Ultimate maps 1831 MiB) while preventing greedy managed heaps (e.g.
/// Celeste) from exhausting Vulkan image slab memory.
pub const S1_HOST_HEAP_MAX: u64 = 5632 * MIB;
/// Memory of the process that stays outside the heap (thread stacks, kernel objects, mapped services).
pub const S1_OUTSIDE_HEAP: u64 = 1024 * MIB;

/// Bytes to ask the kernel for: the game's modules (`nso_res`) and the host heap. `avail` is what the
/// process can still take. Never less than the rule before the host got its own part.
pub fn s1_total_size(avail: u64, nso_res: u64) -> u64 {
    let before = avail.min(nso_res.saturating_add(S1_GAME_VIEW));
    let grown = avail.saturating_sub(S1_OUTSIDE_HEAP).min(nso_res.saturating_add(S1_HOST_HEAP_MAX));
    before.max(grown) & !ALIGN_2M
}

/// Process memory that stays free outside the heap for the game's own physical memory (`MapPhysicalMemory`):
/// Super Smash Bros. Ultimate mapped 1831 MiB above what was in use after the heap split (run ssbu39,
/// 6474 -> 8305 of 9120 MiB). With a donor of 6869 MiB the heap took all but 4 MiB, and Smash stopped at its
/// first large map (run ssbu43, 2026-12-10).
pub const S1_GAME_OUTSIDE_RESERVE: u64 = 2560 * MIB;
/// Safety margin kept when capping `QueryMemoryInfo` free memory to process physical memory free
/// outside the kernel heap, so alignment/page-table overhead does not push a full-free map over the limit.
const QUERY_MEM_OUTSIDE_MARGIN: u64 = 4 * MIB;
/// The host's part of the heap (driver, shader pack) that a smaller heap keeps before the game's view shrinks.
/// Not measured yet: the `[mem]` line logs the free host heap for it.
pub const S1_HOST_MIN: u64 = 1024 * MIB;
/// The smallest heap the game is told about before the loader gives up.
pub const S1_GAME_VIEW_MIN: u64 = 2048 * MIB;
/// The kernel heap holds the loader's heap, the game's modules, and this much more.
const S1_HEAP_SLACK: u64 = 64 * MIB;

/// The heap the game is told about now: [`S1_GAME_VIEW`], or less when the process is small ([`s1_fit`]).
static GAME_VIEW: AtomicU64 = AtomicU64::new(S1_GAME_VIEW);

pub fn set_game_view(view: u64) {
    GAME_VIEW.store(view, Ordering::Relaxed);
}

pub fn game_view() -> u64 {
    GAME_VIEW.load(Ordering::Relaxed)
}

/// The free heap the game is told, for a heap of `total` bytes with `free` bytes free: as if the heap had
/// [`game_view`] bytes. The host's part counts as in use.
pub fn game_view_free(free: u64, total: u64) -> u64 {
    game_view_free_for(free, total, game_view())
}

fn game_view_free_for(free: u64, total: u64, view: u64) -> u64 {
    free.saturating_sub(total.saturating_sub(view))
}

/// Caps the reported free memory (`heap_free`) to what the process actually has free outside the
/// kernel heap (`process_free`, when available from `svcGetInfo`), so games that size
/// `MapPhysicalMemory` from `nn::os::QueryMemoryInfo()` never request more than the kernel can map.
pub fn query_memory_free(heap_free: u64, process_free: Option<u64>) -> u64 {
    match process_free {
        Some(pf) => heap_free.min(pf.saturating_sub(QUERY_MEM_OUTSIDE_MARGIN)),
        None => heap_free,
    }
}

/// Only an actual heap shortfall prevents launch. The NPDM SystemResourceSize
/// is a reservation, not a lower bound on the game's live page tables. A small
/// donor can still exhaust them at runtime (MapPhysicalMemory 0xce01, ssbu46).
#[derive(Debug, PartialEq, Eq)]
pub enum DonorFit {
    Proceed,
    SmallerReservation,
    InsufficientHeap { total_mib: u64, short_mib: u64 },
}

pub fn donor_fit(heap_short: Option<(u64, u64)>, donor: Option<u64>, game: u64) -> DonorFit {
    if let Some((total_mib, short_mib)) = heap_short {
        return DonorFit::InsufficientHeap { total_mib, short_mib };
    }
    if donor.is_some_and(|bytes| bytes < game) {
        return DonorFit::SmallerReservation;
    }
    DonorFit::Proceed
}

/// The fit of this run, kept for the log (the heap is set up before the log is open): loader heap planned and
/// fitted, view, kernel heap, missing bytes, process total.
static FIT: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static FIT_SET: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Keeps the fit of this run for [`s1_fit_line`] and [`s1_too_small`].
pub fn note_s1_fit(fit: &S1Fit, planned: u64, process_total: u64) {
    for (slot, v) in FIT.iter().zip([planned, fit.malloc, fit.view, fit.kernel_heap, fit.short, process_total]) {
        slot.store(v, Ordering::Relaxed);
    }
    FIT_SET.store(true, Ordering::Release);
}

/// `(process total, missing)` in MiB when the title does not fit the process.
pub fn s1_too_small() -> Option<(u64, u64)> {
    if !FIT_SET.load(Ordering::Acquire) {
        return None;
    }
    let short = FIT[4].load(Ordering::Relaxed);
    (short > 0).then(|| (FIT[5].load(Ordering::Relaxed) / MIB, short.div_ceil(MIB)))
}

/// The log line of the fit.
pub fn s1_fit_line() -> alloc::string::String {
    if !FIT_SET.load(Ordering::Acquire) {
        return alloc::string::String::from("heap fit: not measured (no heap from hbloader)");
    }
    let m = |i: usize| FIT[i].load(Ordering::Relaxed) / MIB;
    alloc::format!(
        "heap fit: process {} MiB; loader heap {} -> {} MiB, game told {} MiB, kernel heap {} MiB, {} MiB kept free for the game's own maps; missing {} MiB",
        m(5),
        m(0),
        m(1),
        m(2),
        m(3),
        S1_GAME_OUTSIDE_RESERVE / MIB,
        m(4)
    )
}

/// How a Switch 1 title's heap fits the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct S1Fit {
    /// The loader's heap (malloc and driver).
    pub malloc: u64,
    /// The part of it the game is told about.
    pub view: u64,
    /// The kernel heap: the part below the live heap, the loader's heap, the modules and some slack.
    pub kernel_heap: u64,
    /// Process memory missing for [`S1_GAME_VIEW_MIN`]; 0 when the title fits.
    pub short: u64,
}

/// Fits the heap of a Switch 1 title to the process. `malloc` is the loader's heap as planned, `pfx` the part
/// of the heap region below the live heap, `kernel_now` the kernel heap now, `nso_res` the game's modules, and
/// `spare_now` the process memory free now. The loader's heap shrinks until [`S1_GAME_OUTSIDE_RESERVE`] stays
/// free; the game's view keeps [`S1_HOST_MIN`] for the host.
pub fn s1_fit(malloc: u64, pfx: u64, kernel_now: u64, nso_res: u64, spare_now: u64) -> S1Fit {
    let fixed = pfx + nso_res + S1_HEAP_SLACK;
    // Memory free outside the heap with a kernel heap of `fixed + m` (it can only give back what it holds).
    let room = (spare_now + kernel_now).saturating_sub(S1_GAME_OUTSIDE_RESERVE + fixed);
    // The kernel heap is rounded up to 2 MiB: keep that much more back.
    let malloc = malloc.min(room.saturating_sub(ALIGN_2M)) & !ALIGN_2M;
    let kernel_heap = ((fixed + malloc + ALIGN_2M) & !ALIGN_2M).min(kernel_now);
    let view = S1_GAME_VIEW.min(malloc.saturating_sub(S1_HOST_MIN));
    S1Fit { malloc, view, kernel_heap, short: S1_GAME_VIEW_MIN.saturating_sub(view) }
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

/// Host malloc ceiling in Switch 2 native mode: `kanso-loader` only needs malloc for the
/// RomFS index, linker tables, and one compressed NSO buffer — no Vulkan/OVK driver heap.
pub const S2_HOST_MALLOC_CAP: u64 = 128 * MIB;

/// Host malloc budget for Switch 2 native mode (`kanso-loader` only needs RomFS index,
/// linker tables, and one compressed NSO buffer — no Vulkan/OVK driver heap).
pub fn s2_host_malloc_cap(total_size: u64) -> u64 {
    if total_size >= 1024 * MIB {
        S2_HOST_MALLOC_CAP
    } else {
        64 * MIB
    }
}

/// Memory ceiling told to a Switch 2 title alongside `prog_bytes` (`GetInfo` 6/21).
pub fn s2_told_heap_max(game_heap_max: u64, total_mem_bytes: u64, prog_bytes: u64, full_process_total: bool) -> u64 {
    if full_process_total && total_mem_bytes > prog_bytes {
        ((total_mem_bytes - prog_bytes) & !ALIGN_2M).max(game_heap_max)
    } else {
        game_heap_max
    }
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
        assert_eq!(total, (248 + 5632) * MIB);
        // Large NSO arena (e.g. 4000 MiB): 1024 MiB still stay outside the heap.
        let total = s1_total_size(8896 * MIB, 4000 * MIB);
        assert_eq!(total, (8896 - 1024) * MIB);
        assert!(total - 4000 * MIB > S1_GAME_VIEW);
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
        // A heap of 5632 MiB with 1034 MiB in use (the shader pack and the driver's first blocks): the game
        // hears 2550 MiB, as with a heap of 3584 MiB.
        let total = 5632 * MIB;
        assert_eq!(game_view_free(total - 1034 * MIB, total), (3584 - 1034) * MIB);
        // A heap that did not grow: the free size as it is.
        assert_eq!(game_view_free(2550 * MIB, S1_GAME_VIEW), 2550 * MIB);
        assert_eq!(game_view_free(100 * MIB, 3000 * MIB), 100 * MIB);
        // More in use than the game's part: nothing is free for the game, and the count does not wrap.
        assert_eq!(game_view_free(2000 * MIB, total), 0);
    }

    #[test]
    fn a_smaller_system_resource_reservation_is_not_a_measured_heap_shortfall() {
        assert_eq!(donor_fit(None, Some(24 * MIB), 80 * MIB), DonorFit::SmallerReservation);
        assert_eq!(donor_fit(None, Some(2 * MIB), 16 * MIB), DonorFit::SmallerReservation);
        assert_eq!(donor_fit(None, Some(24 * MIB), 16 * MIB), DonorFit::Proceed);
        assert_eq!(donor_fit(None, None, 80 * MIB), DonorFit::Proceed);
        assert_eq!(
            donor_fit(Some((6869, 23)), Some(24 * MIB), 80 * MIB),
            DonorFit::InsufficientHeap { total_mib: 6869, short_mib: 23 }
        );
    }

    #[test]
    fn a_small_donor_leaves_the_game_room_outside_the_heap() {
        // Run ssbu43: 6869 MiB process; hbloader's heap 6111 MiB, 4 MiB free, 155 MiB of modules.
        let f = s1_fit(5956 * MIB, 0, 6111 * MIB, 155 * MIB, 4 * MIB);
        let spare_after = 4 * MIB + (6111 * MIB - f.kernel_heap);
        assert!(spare_after >= S1_GAME_OUTSIDE_RESERVE, "the game's maps fit: {} MiB", spare_after / MIB);
        assert_eq!(f.malloc & ALIGN_2M, 0);
        assert_eq!(f.view, f.malloc - S1_HOST_MIN);
        assert!(f.view < S1_GAME_VIEW && f.view >= S1_GAME_VIEW_MIN);
        assert_eq!(f.short, 0);
    }

    #[test]
    fn a_large_donor_keeps_the_plan() {
        // Run ssbu39: 9120 MiB process; hbloader's heap 9005 MiB, a 5632 MiB loader heap, 219 MiB of modules.
        let f = s1_fit(5632 * MIB, 0, 9005 * MIB, 219 * MIB, 4 * MIB);
        assert_eq!(f.malloc, 5632 * MIB);
        assert_eq!(f.view, S1_GAME_VIEW);
        assert_eq!(f.short, 0);
        assert!(f.kernel_heap < 9005 * MIB);
        assert!(9005 * MIB - f.kernel_heap >= S1_GAME_OUTSIDE_RESERVE);
    }

    #[test]
    fn a_donor_too_small_is_named_with_what_is_missing() {
        let f = s1_fit(3000 * MIB, 0, 3500 * MIB, 155 * MIB, 4 * MIB);
        assert!(f.short > 0);
        assert_eq!(f.view + f.short, S1_GAME_VIEW_MIN);
        // Nothing wraps when the process has less than the reserve.
        let f = s1_fit(3000 * MIB, 0, 1000 * MIB, 155 * MIB, 0);
        assert_eq!((f.malloc, f.view, f.short), (0, 0, S1_GAME_VIEW_MIN));
    }

    #[test]
    fn a_smaller_view_is_what_the_game_hears() {
        assert_eq!(game_view_free_for(4000 * MIB, 4000 * MIB, 2800 * MIB), 2800 * MIB);
        assert_eq!(game_view_free_for(3000 * MIB, 4000 * MIB, 2800 * MIB), 1800 * MIB);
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

    #[test]
    fn query_memory_free_caps_to_actual_process_free_memory() {
        assert_eq!(query_memory_free(3282 * MIB, None), 3282 * MIB);
        assert_eq!(query_memory_free(3282 * MIB, Some(3280 * MIB)), 3276 * MIB);
        assert_eq!(query_memory_free(2680 * MIB, Some(2560 * MIB)), 2556 * MIB);
        assert_eq!(query_memory_free(2680 * MIB, Some(3 * MIB)), 0);
    }

    #[test]
    fn switch2_host_malloc_cap_leaves_more_ram_for_game_heap() {
        let large = s2_host_malloc_cap(9004 * MIB);
        let small = s2_host_malloc_cap(512 * MIB);
        assert_eq!(large, 128 * MIB);
        assert_eq!(small, 64 * MIB);
        assert_eq!(large & ALIGN_2M, 0);
        assert_eq!(small & ALIGN_2M, 0);
    }

    #[test]
    fn s2_told_heap_max_uses_process_total_only_when_opted_in() {
        let opt_in = s2_told_heap_max(8778 * MIB, 9120 * MIB, 96 * MIB, true);
        let default = s2_told_heap_max(8778 * MIB, 9120 * MIB, 96 * MIB, false);
        assert_eq!(opt_in, 9024 * MIB);
        assert_eq!(opt_in & ALIGN_2M, 0);
        assert_eq!(default, 8778 * MIB);
    }
}
