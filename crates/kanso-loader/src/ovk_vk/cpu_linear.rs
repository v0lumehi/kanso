//! Linear textures that the CPU writes while the GPU reads them.
//!
//! The glyph cache of `nn::font` is a linear R8 texture. The game draws each new glyph into it with the CPU and
//! tells NVN nothing: the pool is CPU-uncached, so there is no `FlushMappedRange` and no `FlushTexels` that would
//! mark the texture for a new upload. Super Smash Bros. Ultimate showed the text of its first screen but not the
//! umlauts it drew later (run 2026-12-09-ssbu21: "Geistertafelk mpfe", "k nnen").
//!
//! So once per frame, when such a texture is used, one of [`PARTS`] parts of its storage is summed
//! ([`storage_sum`]); a sum that differs from the one at its last upload marks it for a new upload. The whole
//! storage each frame would cost too much: the pool memory is uncached, and the 8 MiB glyph cache took about
//! 4.5 ms (921600 bytes took 489 us, run 2026-12-09-ssbu23). A part of it takes about 0.3 ms, and a new glyph
//! shows at most [`PARTS`] frames late.
//!
//! The check runs where a draw binds the texture ([`crate::ovk_vk::draw`]), not only in the upload: a texture
//! that is uploaded and already in its shader layout never reaches the upload, so the glyph cache was checked
//! once and never again (run 2026-12-09-ssbu23: first upload at frame 93, no check after it).

use core::sync::atomic::{AtomicU32, Ordering};

use kanso_nvn::layout::{is_cpu_written_linear, linear_level_geom_layer, storage_sum, tex_calc_layout};

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq};
use crate::ovk_types::OunceTexture;
use crate::shims::core::log_rust_locked;

/// The parts the storage of a texture is checked in, one per frame.
pub(crate) const PARTS: usize = 8;

/// Experiment switch (`sdmc:/kanso/no_cpu_linear`): no check and no new upload of CPU-written linear textures.
/// New glyphs then do not show. Super Smash Bros. Ultimate ends 1.5 to 3.5 s after the glyph cache changed at the
/// start of each fight (runs 2026-12-10-ssbu32 to ssbu37); a fight with the switch tells whether this path is
/// part of the crash.
pub(crate) static OFF: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

static TIMED: AtomicU32 = AtomicU32::new(0);
static CHANGES_LOGGED: AtomicU32 = AtomicU32::new(0);
static FIRST_UPLOADS_LOGGED: AtomicU32 = AtomicU32::new(0);

const ROW_FOLD_K: u64 = 0x9e37_79b9_7f4a_7c15;

fn fold_row_sum(acc: u64, row_hash: u64) -> u64 {
    (acc ^ row_hash).wrapping_mul(ROW_FOLD_K).rotate_left(29)
}

/// The storage of `t` as the CPU sees it plus its laid-out row pitch (`0` if unavailable), when it is a
/// CPU-written linear texture in a pool with CPU memory.
unsafe fn cpu_storage_with_row_bytes<'a>(t: &OunceTexture) -> Option<(&'a [u8], usize)> {
    if !is_cpu_written_linear(t.flags) || t.pool.is_null() {
        return None;
    }
    let pool = &*t.pool;
    if !pool.in_use || pool.is_virtual || pool.cpu.is_null() || t.pool_offset < 0 {
        return None;
    }
    let off = t.pool_offset as usize;
    let desc = t.to_desc();
    let size = tex_calc_layout(&desc).size.min(pool.size.saturating_sub(off));
    if size == 0 {
        return None;
    }
    let row_bytes = linear_level_geom_layer(&desc, 0, 0).map(|g| g.laid_out_row_bytes as usize).unwrap_or(0);
    Some((core::slice::from_raw_parts(pool.cpu.add(off), size), row_bytes))
}

/// The bytes of part `i` of `bytes`, split into [`PARTS`] parts (fallback when there are fewer than [`PARTS`] rows).
fn part(bytes: &[u8], i: usize) -> &[u8] {
    let n = bytes.len();
    &bytes[n * i / PARTS..n * (i + 1) / PARTS]
}

/// Hashes row-interleaved `phase` (`r % PARTS == phase`) across the full height of `bytes` so any change spanning
/// at least [`PARTS`] rows is caught immediately on the next frame; falls back to contiguous [`part`] slices when
/// `row_bytes` is 0 or the texture has fewer than [`PARTS`] rows.
fn phase_sum(bytes: &[u8], row_bytes: usize, phase: usize) -> (u64, usize) {
    if row_bytes > 0 && bytes.len() / row_bytes >= PARTS {
        let rows = bytes.len() / row_bytes;
        let mut acc = 0u64;
        let mut checked_bytes = 0usize;
        for r in (phase..rows).step_by(PARTS) {
            acc = fold_row_sum(acc, storage_sum(&bytes[r * row_bytes..(r + 1) * row_bytes]));
            checked_bytes = checked_bytes.saturating_add(row_bytes);
        }
        if phase == 0 {
            let tail = &bytes[rows * row_bytes..];
            if !tail.is_empty() {
                acc = fold_row_sum(acc, storage_sum(tail));
                checked_bytes = checked_bytes.saturating_add(tail.len());
            }
        }
        (acc, checked_bytes)
    } else {
        let p = part(bytes, phase);
        (storage_sum(p), p.len())
    }
}

/// Marks `t` for a new upload when it is a CPU-written linear texture whose storage changed since its last
/// upload. Checks one interleaved row phase at most once per `frame`. Returns whether it marked the texture. The
/// shim lock is held.
///
/// # Safety
/// `t` must point at a live texture whose pool, when not null, is live.
pub(crate) unsafe fn mark_if_cpu_changed_locked(t: *mut OunceTexture, frame: u32) -> bool {
    let tex = &mut *t;
    if OFF.load(Ordering::Relaxed) || tex.is_content_dirty() || tex.cpu_sum_frame == Some(frame) {
        return false;
    }
    let Some((bytes, row_bytes)) = cpu_storage_with_row_bytes(tex) else {
        return false;
    };
    tex.cpu_sum_frame = Some(frame);
    let Some(sums) = tex.cpu_sums else {
        return false;
    };
    let i = usize::from(tex.cpu_sum_next) % PARTS;
    tex.cpu_sum_next = ((i + 1) % PARTS) as u8;
    let freq = arm_get_system_tick_freq().max(1);
    let t0 = arm_get_system_tick();
    let (sum, checked_bytes) = phase_sum(bytes, row_bytes, i);
    let us = (arm_get_system_tick() - t0) * 1_000_000 / freq;
    if TIMED.fetch_add(1, Ordering::Relaxed) < 8 {
        log_rust_locked(format_args!(
            "[ouncevk] cpu-written linear texture key=0x{:x}: sum of part {i} ({checked_bytes} bytes) took {us} us",
            tex.key_obj,
        ));
    }
    if sums[i] == sum {
        return false;
    }
    tex.set_content_dirty(true);
    tex.dirty_by = crate::ovk_vk::upload_stats::Reason::CpuLinear as u8;
    if CHANGES_LOGGED.fetch_add(1, Ordering::Relaxed) < 32 {
        log_rust_locked(format_args!(
            "[ouncevk] cpu-written linear texture key=0x{:x} changed in part {i} at frame {frame}: upload again",
            tex.key_obj
        ));
    }
    true
}

/// Notes the sum of the storage of `t` as it is uploaded now, when it is a CPU-written linear texture.
///
/// # Safety
/// As [`mark_if_cpu_changed_locked`].
pub(crate) unsafe fn note_upload_locked(t: *mut OunceTexture, frame: u32) {
    if OFF.load(Ordering::Relaxed) {
        return;
    }
    let tex = &mut *t;
    if let Some((bytes, row_bytes)) = cpu_storage_with_row_bytes(tex) {
        if tex.cpu_sums.is_none() && FIRST_UPLOADS_LOGGED.fetch_add(1, Ordering::Relaxed) < 16 {
            log_rust_locked(format_args!(
                "[ouncevk] cpu-written linear texture key=0x{:x} fmt=0x{:x} {}x{}: first upload at frame {frame}, \
                 checked once per frame from now",
                tex.key_obj, tex.format, tex.width, tex.height
            ));
        }
        let mut sums = [0u64; PARTS];
        if row_bytes > 0 && bytes.len() / row_bytes >= PARTS {
            let rows = bytes.len() / row_bytes;
            for r in 0..rows {
                let p = r % PARTS;
                sums[p] = fold_row_sum(sums[p], storage_sum(&bytes[r * row_bytes..(r + 1) * row_bytes]));
            }
            let tail = &bytes[rows * row_bytes..];
            if !tail.is_empty() {
                sums[0] = fold_row_sum(sums[0], storage_sum(tail));
            }
        } else {
            for (i, s) in sums.iter_mut().enumerate() {
                *s = storage_sum(part(bytes, i));
            }
        }
        tex.cpu_sums = Some(sums);
        tex.cpu_sum_frame = Some(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ovk_types::OuncePool;

    fn glyph_cache(storage: &mut [u8], pool: &mut OuncePool) -> OunceTexture {
        *pool = OuncePool { in_use: true, cpu: storage.as_mut_ptr(), size: storage.len(), ..OuncePool::default() };
        OunceTexture {
            in_use: true,
            pool,
            width: 2048,
            height: (storage.len() / 2048) as i32,
            format: 1,
            flags: 0x14,
            content_dirty: true,
            ..OunceTexture::default()
        }
    }

    #[test]
    fn a_glyph_drawn_after_the_upload_brings_a_new_upload_within_one_round_of_parts() {
        let mut storage = alloc::vec![0u8; 2048 * 64];
        let mut pool = OuncePool::default();
        let mut tex = glyph_cache(&mut storage, &mut pool);
        let t: *mut OunceTexture = &mut tex;
        unsafe {
            // The first upload clears the mark and notes the sums.
            (*t).content_dirty = false;
            note_upload_locked(t, 1);
            for frame in 2..2 + PARTS as u32 {
                assert!(!mark_if_cpu_changed_locked(t, frame));
            }
            // The game draws a glyph near the end of the storage with the CPU and says nothing.
            *pool.cpu.add(2048 * 60 + 3) = 0xff;
            assert!(!mark_if_cpu_changed_locked(t, 1000));
            assert!(!mark_if_cpu_changed_locked(t, 1000), "one check per frame");
            let found = (1001..1001 + PARTS as u32).find(|&f| mark_if_cpu_changed_locked(t, f));
            assert!(found.is_some(), "the change is found within one round of parts");
            assert!((*t).content_dirty);
        }
    }

    #[test]
    fn a_changed_glyph_cache_already_in_its_shader_layout_is_synced_at_the_bind() {
        // Run 2026-12-09-ssbu23: the draw path only reached the upload when the texture was dirty, so the check
        // in the upload never ran again. The bind decision has to see the mark set by the check.
        use crate::ovk_vk::draw::tex_sync_target_layout;
        use crate::vk_ffi::VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
        let mut storage = alloc::vec![0u8; 2048 * 64];
        let mut pool = OuncePool::default();
        let mut tex = glyph_cache(&mut storage, &mut pool);
        let t: *mut OunceTexture = &mut tex;
        unsafe {
            (*t).content_dirty = false;
            (*t).vk_created = true;
            (*t).vk_layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
            note_upload_locked(t, 1);
            assert_eq!(tex_sync_target_layout((*t).content_dirty, true, (*t).vk_layout, 2), None);
            *pool.cpu.add(5) = 0xff;
            let mut frame = 2;
            while !mark_if_cpu_changed_locked(t, frame) {
                frame += 1;
                assert!(frame < 2 + PARTS as u32);
            }
            assert!(tex_sync_target_layout((*t).content_dirty, true, (*t).vk_layout, 2).is_some());
        }
    }

    #[test]
    fn a_block_linear_texture_is_not_summed() {
        let mut storage = alloc::vec![0u8; 4096];
        let mut pool =
            OuncePool { in_use: true, cpu: storage.as_mut_ptr(), size: storage.len(), ..OuncePool::default() };
        let mut tex = OunceTexture { in_use: true, pool: &mut pool, width: 32, height: 32, ..OunceTexture::default() };
        unsafe {
            *pool.cpu = 1;
            assert!(!mark_if_cpu_changed_locked(&mut tex, 1));
        }
    }

    #[test]
    fn glyph_change_after_long_idle_is_still_detected_within_one_round_of_parts() {
        let mut storage = alloc::vec![0u8; 2048 * 64];
        let mut pool = OuncePool::default();
        let mut tex = glyph_cache(&mut storage, &mut pool);
        let t: *mut OunceTexture = &mut tex;
        unsafe {
            (*t).content_dirty = false;
            note_upload_locked(t, 1);
            for frame in 2..102u32 {
                assert!(!mark_if_cpu_changed_locked(t, frame));
            }
            let before_next = (*t).cpu_sum_next;
            let mut ran = 0u32;
            for frame in 200..208u32 {
                let prev = (*t).cpu_sum_next;
                assert!(!mark_if_cpu_changed_locked(t, frame));
                if (*t).cpu_sum_next != prev {
                    ran += 1;
                }
            }
            assert_eq!(ran, 8);
            assert_eq!((*t).cpu_sum_next, before_next);

            *pool.cpu.add(5) = 0xff;
            let found = (1000..1000 + PARTS as u32).find(|&f| mark_if_cpu_changed_locked(t, f));
            assert!(found.is_some());
            assert!((*t).content_dirty);
        }
    }

    #[test]
    fn glyph_spanning_parts_rows_is_detected_on_same_frame() {
        let mut storage = alloc::vec![0u8; 2048 * 64];
        let mut pool = OuncePool::default();
        let mut tex = glyph_cache(&mut storage, &mut pool);
        let t: *mut OunceTexture = &mut tex;
        unsafe {
            for start_phase in 0..PARTS as u8 {
                (*t).content_dirty = false;
                note_upload_locked(t, 1);
                (*t).cpu_sum_next = start_phase;
                let val = start_phase + 1;
                for r in 40..48usize {
                    *pool.cpu.add(r * 2048 + 123) = val;
                }
                assert!(
                    mark_if_cpu_changed_locked(t, 2),
                    "8-row glyph must be detected with 0-frame delay at phase {start_phase}"
                );
                assert!((*t).content_dirty);
            }
        }
    }
}
