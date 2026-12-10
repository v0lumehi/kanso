//! The Vulkan buffer of a memory pool lives until no frame in flight can use it.
//!
//! Each memory pool of the game has a host-visible Vulkan buffer that draws bind as vertex, index, uniform and
//! storage data ([`super::core::ensure_pool_vk_buffer`]). `nvnMemoryPoolFinalize` destroyed that buffer and
//! freed its memory at once, while a submitted frame could still read it. Textures wait for the GPU before
//! they go ([`super::tex::destroy_texture`]), and the buffer views of texture buffers wait in a retire list;
//! pools did neither. Freed memory in use by the GPU is undefined behaviour in Vulkan: the GPU reads or writes
//! memory that has another owner by then.
//!
//! Super Smash Bros. Ultimate finalizes many pools when a fight loads and ends with a data abort 1.5 to 3.5 s
//! later (console report 2168-0002, runs 2026-12-10-ssbu29 to ssbu36). Whether this is the cause is not proven:
//! [`note_deferred`] logs each pool buffer that had to wait.
//!
//! The buffer and its memory now go to the cleanup lists of the frame slot that was submitted last. Slots
//! complete in submission order on one queue, so that slot's fence comes after every other frame that can use
//! the buffer; [`super::core::finish_completed_slot_locked`] then destroys them.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::shims::core::log_rust_locked;

/// Pool buffers that had to wait for a frame in flight.
static DEFERRED: AtomicU32 = AtomicU32::new(0);

/// The slot whose completion frees a pool buffer that is freed now: the submitted slot with the highest
/// sequence number. `None`: no frame is in flight, and the buffer can go at once.
pub(crate) fn wait_slot(slots: impl IntoIterator<Item = (bool, u64)>) -> Option<usize> {
    slots
        .into_iter()
        .enumerate()
        .filter(|(_, (submitted, _))| *submitted)
        .max_by_key(|(_, (_, seq))| *seq)
        .map(|(i, _)| i)
}

/// Measurement: logs a pool buffer that waits for slot `slot` (sequence `seq`) instead of being freed at once.
pub(crate) fn note_deferred(size: usize, gpu: u64, slot: usize, seq: u64, last_completed: u64) {
    let n = DEFERRED.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 16 || n.is_power_of_two() {
        log_rust_locked(format_args!(
            "[ouncevk] pool buffer freed while frames are in flight (#{n}): size=0x{size:x} gpu=0x{gpu:x}; \
             waits for slot {slot} seq {seq} (completed up to {last_completed})"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_frame_in_flight_frees_at_once() {
        assert_eq!(wait_slot([(false, 7), (false, 8)]), None);
    }

    #[test]
    fn the_buffer_waits_for_the_frame_submitted_last() {
        assert_eq!(wait_slot([(true, 12), (true, 11)]), Some(0));
        assert_eq!(wait_slot([(true, 11), (false, 13), (true, 12)]), Some(2));
    }
}
