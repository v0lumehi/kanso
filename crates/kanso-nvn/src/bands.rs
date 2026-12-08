//! Bands of rows of one texture level, for a staging buffer that is smaller than the level.
//!
//! A band is a [`LevelRegion`] with all bytes of its rows and one slice. The bands of a level cover each
//! row of each slice one time, in the order of the level's linear layout.

use core::ops::Range;

use kanso_abi::OvkLevelGeom;

use crate::swizzle::{tegra_block_linear_off, LevelRegion};

/// The most bytes one band gets. Small against the share of one frame, so a large level does not make the
/// staging buffer send its commands after each band.
pub const BAND_BYTES: usize = 8 * 1024 * 1024;

/// `true` when a level of `level_bytes` does not go into a staging share of `share` bytes in one piece.
pub const fn needs_bands(level_bytes: usize, share: usize) -> bool {
    level_bytes > share
}

/// The bytes one band gets from a staging share of `share` bytes: a multiple of the staging alignment of
/// 256 bytes, not more than the share and not more than [`BAND_BYTES`].
pub const fn band_budget(share: usize) -> usize {
    let cap = if share < BAND_BYTES { share } else { BAND_BYTES };
    cap & !255
}

/// The number of rows in one band: as many rows of `pitch` bytes as `budget` bytes hold, at most the rows
/// of the level. `None` when the level has no rows or when not one row goes into `budget`.
pub fn band_rows(geom: &OvkLevelGeom, pitch: usize, budget: usize) -> Option<u32> {
    if pitch == 0 || geom.rows == 0 || geom.row_bytes == 0 || pitch < geom.row_bytes as usize {
        return None;
    }
    let fit = budget / pitch;
    if fit == 0 {
        return None;
    }
    Some(u32::try_from(fit).unwrap_or(u32::MAX).min(geom.rows))
}

/// The bands of one level, each with at most `step` rows.
#[derive(Clone, Debug)]
pub struct LevelBands {
    row_bytes: u32,
    rows: u32,
    slices: u32,
    step: u32,
    y: u32,
    z: u32,
}

impl Iterator for LevelBands {
    type Item = LevelRegion;

    fn next(&mut self) -> Option<LevelRegion> {
        if self.z >= self.slices || self.step == 0 {
            return None;
        }
        let rows = self.step.min(self.rows - self.y);
        let band = LevelRegion {
            x: 0,
            y: self.y,
            z: self.z,
            bytes: self.row_bytes,
            rows,
            slices: 1,
        };
        self.y += rows;
        if self.y >= self.rows {
            self.y = 0;
            self.z += 1;
        }
        Some(band)
    }
}

/// The bands of the level for a buffer that gives `budget` bytes to one band (rows of `pitch` bytes).
/// `None` when not one row goes into `budget`.
pub fn level_bands(geom: &OvkLevelGeom, pitch: usize, budget: usize) -> Option<LevelBands> {
    let step = band_rows(geom, pitch, budget)?;
    Some(LevelBands {
        row_bytes: geom.row_bytes,
        rows: geom.rows,
        slices: geom.slices.max(1),
        step,
        y: 0,
        z: 0,
    })
}

/// The bytes that the rows of `band` need in a buffer with rows of `pitch` bytes.
pub fn band_len(band: &LevelRegion, pitch: usize) -> Option<usize> {
    (band.rows as usize)
        .checked_mul(band.slices as usize)?
        .checked_mul(pitch)
}

/// The texel rows of `band` in a level with `level_height` texel rows and blocks of `block_h` texel rows:
/// the first row and the number of rows. The last band of a compressed level can end in a part of a block.
pub fn band_texel_rows(band: &LevelRegion, block_h: u32, level_height: u32) -> (u32, u32) {
    let bh = block_h.max(1);
    let first = band.y.saturating_mul(bh);
    let rows = band
        .rows
        .saturating_mul(bh)
        .min(level_height.saturating_sub(first));
    (first, rows)
}

/// Where the rows of `band` are in a level with a linear layout (rows of `pitch` bytes).
pub fn linear_band_range(geom: &OvkLevelGeom, band: &LevelRegion, pitch: usize) -> Option<Range<usize>> {
    let start = (band.z as usize)
        .checked_mul(geom.rows as usize)?
        .checked_add(band.y as usize)?
        .checked_mul(pitch)?
        .checked_add(geom.base_offset)?;
    let end = start.checked_add(band_len(band, pitch)?)?;
    Some(start..end)
}

/// Copies the rows of `band` from Tegra X1 block-linear `storage` into `linear`: rows of `pitch` bytes,
/// the first row of the band at offset 0.
///
/// Returns `false`, with nothing or only a part written, when the band does not hold all bytes of its rows,
/// when it is not inside the level, or when a buffer is too short.
pub fn deswizzle_band_tegra(
    geom: &OvkLevelGeom,
    band: &LevelRegion,
    storage: &[u8],
    linear: &mut [u8],
    pitch: usize,
) -> bool {
    let inside = |start: u32, len: u32, limit: u32| start.checked_add(len).is_some_and(|e| e <= limit);
    if band.x != 0
        || band.bytes != geom.row_bytes
        || band.bytes == 0
        || band.rows == 0
        || band.slices == 0
        || !inside(band.y, band.rows, geom.rows)
        || !inside(band.z, band.slices, geom.slices.max(1))
        || pitch < geom.row_bytes as usize
        || band_len(band, pitch).is_none_or(|need| linear.len() < need)
    {
        return false;
    }
    for z in 0..band.slices {
        for y in 0..band.rows {
            let row = (z as usize * band.rows as usize + y as usize) * pitch;
            let mut x = 0u32;
            while x < geom.row_bytes {
                // A run of 16 bytes is one piece in the block-linear layout.
                let n = if geom.row_bytes - x >= 16 { 16 } else { 1 };
                let Some(off) = tegra_block_linear_off(geom, x, band.y + y, band.z + z)
                    .and_then(|o| geom.base_offset.checked_add(o))
                else {
                    return false;
                };
                let at = row + x as usize;
                let (Some(src), Some(dst)) = (
                    off.checked_add(n).and_then(|end| storage.get(off..end)),
                    linear.get_mut(at..at + n),
                ) else {
                    return false;
                };
                dst.copy_from_slice(src);
                x += n as u32;
            }
        }
    }
    true
}
