//! Surface layouts of the Tegra X1: pitch (linear rows) and block-linear (GOBs), and whole-plane read/write.
//!
//! A GOB ("group of bytes") is 64 bytes wide and 8 rows high, 512 bytes. A block is `block_height` GOBs one
//! above the other (one GOB wide on the Tegra X1). Blocks run along the row first, then down. Inside a GOB
//! the bytes are swizzled in pieces of 16 bytes (the "16Bx2" sector layout of Maxwell). The formulas follow
//! the public description of the Maxwell layout (nouveau, envytools) and `BlockLinearLayout` and
//! `LayoutConverter` of Ryujinx (MIT license, `Ryujinx.Graphics.Texture`).
//!
//! All sizes come from registers and memory of the game, so every size is capped and nothing here panics.

use alloc::vec::Vec;

use crate::engine::EngineHost;

/// Width of a GOB in bytes.
pub const GOB_WIDTH: usize = 64;
/// Height of a GOB in rows.
pub const GOB_HEIGHT: usize = 8;
/// Size of a GOB in bytes.
pub const GOB_SIZE: usize = GOB_WIDTH * GOB_HEIGHT;
/// The largest plane (in bytes, with padding) that this module reads or writes.
pub const MAX_PLANE_BYTES: usize = 64 << 20;
/// The largest block height in GOBs.
pub const MAX_BLOCK_HEIGHT: usize = 32;

/// How the rows of a plane lie in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Linear rows, `pitch` bytes apart.
    Pitch { pitch: u32 },
    /// Block-linear with blocks of `block_height` GOBs (a power of two up to [`MAX_BLOCK_HEIGHT`]).
    BlockLinear { block_height: u32 },
}

/// Rounds `v` up to a multiple of `a` (a power of two).
pub const fn align_up(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}

/// The row pitch in bytes that VIC uses for a plane of `width_bytes` bytes per row (a multiple of 256).
pub const fn vic_pitch(width_bytes: usize) -> usize {
    align_up(width_bytes, 256)
}

/// Offset of the byte `(x, y)` inside one GOB (`x` in 0..64, `y` in 0..8; higher bits are ignored).
pub const fn gob_offset(x: usize, y: usize) -> usize {
    let x = x & 63;
    let y = y & 7;
    ((x >> 5) << 8) | ((y >> 1) << 6) | (((x >> 4) & 1) << 5) | ((y & 1) << 4) | (x & 15)
}

/// Number of GOBs across a row of `width_bytes` bytes.
pub const fn gobs_across(width_bytes: usize) -> usize {
    (width_bytes + GOB_WIDTH - 1) / GOB_WIDTH
}

/// Byte offset of the byte `(x, y)` of a block-linear plane of `width_bytes` bytes per row (relative to the
/// start of the plane).
pub const fn block_linear_offset(x: usize, y: usize, width_bytes: usize, block_height: usize) -> usize {
    let bh = if block_height == 0 { 1 } else { block_height };
    let block_row = y / (GOB_HEIGHT * bh);
    let gob_in_block = (y / GOB_HEIGHT) % bh;
    let gob_x = x / GOB_WIDTH;
    (block_row * gobs_across(width_bytes) + gob_x) * (GOB_SIZE * bh) + gob_in_block * GOB_SIZE + gob_offset(x, y)
}

/// Size in bytes of a whole block-linear plane (rows padded to whole blocks).
pub const fn block_linear_size(width_bytes: usize, height: usize, block_height: usize) -> usize {
    let bh = if block_height == 0 { 1 } else { block_height };
    let rows = (height + GOB_HEIGHT * bh - 1) / (GOB_HEIGHT * bh);
    rows * gobs_across(width_bytes) * GOB_SIZE * bh
}

/// Exact byte span covered by all active block rows of a block-linear plane (the last block row stops after
/// the last GOB that has image rows).
const fn bl_total_len(width_bytes: usize, height: usize, bh: usize) -> usize {
    let wg = gobs_across(width_bytes);
    let rows = (height + GOB_HEIGHT * bh - 1) / (GOB_HEIGHT * bh);
    let last_br = rows - 1;
    let y0 = last_br * GOB_HEIGHT * bh;
    let gobs = (height - y0 + GOB_HEIGHT - 1) / GOB_HEIGHT;
    last_br * wg * bh * GOB_SIZE + (wg - 1) * bh * GOB_SIZE + gobs * GOB_SIZE
}

/// Checks the geometry of a plane. Returns `(block_height_or_0, host_span_bytes)`.
fn check(width_bytes: usize, height: usize, layout: Layout) -> Option<(usize, usize)> {
    if width_bytes == 0 || height == 0 || width_bytes > MAX_PLANE_BYTES || height > MAX_PLANE_BYTES {
        return None;
    }
    match layout {
        Layout::Pitch { pitch } => {
            let pitch = pitch as usize;
            let size = pitch.checked_mul(height - 1)?.checked_add(width_bytes)?;
            if pitch < width_bytes || size > MAX_PLANE_BYTES {
                return None;
            }
            Some((0, size))
        }
        Layout::BlockLinear { block_height } => {
            let bh = block_height as usize;
            if bh == 0 || bh > MAX_BLOCK_HEIGHT || !bh.is_power_of_two() {
                return None;
            }
            let size = block_linear_size(width_bytes, height, bh);
            if size > MAX_PLANE_BYTES {
                return None;
            }
            Some((bh, bl_total_len(width_bytes, height, bh)))
        }
    }
}

/// Returns the total byte span read from or written to host memory for a validated plane layout.
pub fn plane_layout_size(width_bytes: usize, height: usize, layout: Layout) -> Option<usize> {
    check(width_bytes, height, layout).map(|(_, span)| span)
}

/// `true` when writing all `width_bytes` x `height` bytes does not overwrite every byte of the block-linear
/// span (so the caller must zero the span buffer beforehand).
pub const fn block_linear_needs_zero(width_bytes: usize, height: usize, block_height: usize) -> bool {
    let bh = if block_height == 0 { 1 } else { block_height };
    width_bytes % GOB_WIDTH != 0 || height % (GOB_HEIGHT * bh) != 0
}

const SECTOR_OFFS: [usize; 4] = [0, 32, 256, 288];

/// Zeroes only the padding bytes of a block-linear span that active pixel writes (`0..wb` x `0..h`) do not touch,
/// avoiding a full-surface memset on large aligned textures like 1920x1080.
pub fn zero_bl_padding(span: &mut [u8], wb: usize, h: usize, bh: usize) {
    if wb == 0 || h == 0 || bh == 0 {
        return;
    }
    let wg = gobs_across(wb);
    let block_stride = bh * GOB_SIZE;
    let gob_rows = GOB_HEIGHT * bh;
    let full_gobs = wb / GOB_WIDTH;
    let rem = wb - full_gobs * GOB_WIDTH;

    if rem > 0 {
        for y in 0..h {
            let br = y / gob_rows;
            let local = y - br * gob_rows;
            let gob_in_block = local / GOB_HEIGHT;
            let gy = (((local & 7) >> 1) << 6) | ((local & 1) << 4);
            let gob_off = (br * wg + full_gobs) * block_stride + gob_in_block * GOB_SIZE;
            if let Some(gob) = span.get_mut(gob_off..gob_off + GOB_SIZE) {
                for (k, &sec) in SECTOR_OFFS.iter().enumerate() {
                    let x_start = k * 16;
                    let x_end = x_start + 16;
                    if x_end <= rem {
                        continue;
                    }
                    let skip = rem.saturating_sub(x_start);
                    gob[gy + sec + skip..gy + sec + 16].fill(0);
                }
            }
        }
    }

    let last_br = (h - 1) / gob_rows;
    let y0 = last_br * gob_rows;
    let active_gobs = (h - y0).div_ceil(GOB_HEIGHT);
    let last_gob = active_gobs - 1;
    let used_in_last = h - (y0 + last_gob * GOB_HEIGHT);

    if used_in_last < GOB_HEIGHT {
        for gx in 0..wg {
            let gob_off = (last_br * wg + gx) * block_stride + last_gob * GOB_SIZE;
            if let Some(gob) = span.get_mut(gob_off..gob_off + GOB_SIZE) {
                for local_y in used_in_last..GOB_HEIGHT {
                    let gy = (((local_y & 7) >> 1) << 6) | ((local_y & 1) << 4);
                    for &sec in &SECTOR_OFFS {
                        gob[gy + sec..gy + sec + 16].fill(0);
                    }
                }
            }
        }
    }

    if active_gobs < bh && wg > 1 {
        for gx in 0..(wg - 1) {
            for gob_in_block in active_gobs..bh {
                let gob_off = (last_br * wg + gx) * block_stride + gob_in_block * GOB_SIZE;
                if let Some(gob) = span.get_mut(gob_off..gob_off + GOB_SIZE) {
                    gob.fill(0);
                }
            }
        }
    }
}

/// Writes an 8-row linear strip (`rows[0..8]`, each at least `wb` bytes apart at stride `wb`) into
/// block-linear `span` starting at row `y_base` (`y_base` must be a multiple of 8).
pub fn write_gob_strip_bl(span: &mut [u8], strip: &[u8], y_base: usize, wb: usize, bh: usize) -> bool {
    if wb == 0 || bh == 0 || !y_base.is_multiple_of(GOB_HEIGHT) || strip.len() < wb * GOB_HEIGHT {
        return false;
    }
    let wg = gobs_across(wb);
    let block_stride = bh * GOB_SIZE;
    let br = y_base / (GOB_HEIGHT * bh);
    let gob_in_block = (y_base - br * GOB_HEIGHT * bh) / GOB_HEIGHT;
    let base = br * wg * block_stride + gob_in_block * GOB_SIZE;
    let full_gobs = wb / GOB_WIDTH;

    for gx in 0..full_gobs {
        let gob_off = base + gx * block_stride;
        let Some(gob) = span.get_mut(gob_off..gob_off + GOB_SIZE) else {
            return false;
        };
        let sx = gx * GOB_WIDTH;
        for row_pair in 0..4 {
            let r0 = &strip[(row_pair * 2) * wb + sx..];
            let r1 = &strip[(row_pair * 2 + 1) * wb + sx..];
            let left_off = row_pair * 64;
            let right_off = 256 + row_pair * 64;
            gob[left_off..left_off + 16].copy_from_slice(&r0[0..16]);
            gob[left_off + 16..left_off + 32].copy_from_slice(&r1[0..16]);
            gob[left_off + 32..left_off + 48].copy_from_slice(&r0[16..32]);
            gob[left_off + 48..left_off + 64].copy_from_slice(&r1[16..32]);
            gob[right_off..right_off + 16].copy_from_slice(&r0[32..48]);
            gob[right_off + 16..right_off + 32].copy_from_slice(&r1[32..48]);
            gob[right_off + 32..right_off + 48].copy_from_slice(&r0[48..64]);
            gob[right_off + 48..right_off + 64].copy_from_slice(&r1[48..64]);
        }
    }

    let rem = wb - full_gobs * GOB_WIDTH;
    if rem > 0 {
        let gob_off = base + full_gobs * block_stride;
        let Some(gob) = span.get_mut(gob_off..gob_off + GOB_SIZE) else {
            return false;
        };
        let sx = full_gobs * GOB_WIDTH;
        for local_y in 0..GOB_HEIGHT {
            let gy = (((local_y & 7) >> 1) << 6) | ((local_y & 1) << 4);
            let tail = &strip[local_y * wb + sx..local_y * wb + wb];
            for (k, &sec) in SECTOR_OFFS.iter().enumerate() {
                let x_off = k * 16;
                if x_off >= rem {
                    break;
                }
                let n = (rem - x_off).min(16);
                gob[gy + sec..gy + sec + n].copy_from_slice(&tail[x_off..x_off + n]);
            }
        }
    }
    true
}

/// Writes one linear row `row` (at least `wb` bytes) into block-linear `span` at row `y`.
pub fn write_row_bl(span: &mut [u8], row: &[u8], y: usize, wb: usize, bh: usize) -> bool {
    if row.len() < wb || wb == 0 || bh == 0 {
        return false;
    }
    let wg = gobs_across(wb);
    let block_stride = bh * GOB_SIZE;
    let br = y / (GOB_HEIGHT * bh);
    let local = y - br * GOB_HEIGHT * bh;
    let gob_in_block = local / GOB_HEIGHT;
    let gy = (((local & 7) >> 1) << 6) | ((local & 1) << 4);
    let base = br * wg * block_stride + gob_in_block * GOB_SIZE;
    let full_gobs = wb / GOB_WIDTH;

    for gx in 0..full_gobs {
        let gob_off = base + gx * block_stride;
        let Some(gob) = span.get_mut(gob_off..gob_off + GOB_SIZE) else {
            return false;
        };
        let src_off = gx * GOB_WIDTH;
        let src = &row[src_off..src_off + GOB_WIDTH];
        gob[gy..gy + 16].copy_from_slice(&src[0..16]);
        gob[gy + 32..gy + 48].copy_from_slice(&src[16..32]);
        gob[gy + 256..gy + 272].copy_from_slice(&src[32..48]);
        gob[gy + 288..gy + 304].copy_from_slice(&src[48..64]);
    }

    let rem = wb - full_gobs * GOB_WIDTH;
    if rem > 0 {
        let gob_off = base + full_gobs * block_stride;
        let Some(gob) = span.get_mut(gob_off..gob_off + GOB_SIZE) else {
            return false;
        };
        let tail = &row[full_gobs * GOB_WIDTH..wb];
        for (k, &sec) in SECTOR_OFFS.iter().enumerate() {
            let x_off = k * 16;
            if x_off >= rem {
                break;
            }
            let n = (rem - x_off).min(16);
            gob[gy + sec..gy + sec + n].copy_from_slice(&tail[x_off..x_off + n]);
        }
    }
    true
}

/// Reads one linear row `row` (at least `wb` bytes) from block-linear `span` at row `y`.
pub fn read_row_bl(span: &[u8], row: &mut [u8], y: usize, wb: usize, bh: usize) -> bool {
    if row.len() < wb || wb == 0 || bh == 0 {
        return false;
    }
    let wg = gobs_across(wb);
    let block_stride = bh * GOB_SIZE;
    let br = y / (GOB_HEIGHT * bh);
    let local = y - br * GOB_HEIGHT * bh;
    let gob_in_block = local / GOB_HEIGHT;
    let gy = (((local & 7) >> 1) << 6) | ((local & 1) << 4);
    let base = br * wg * block_stride + gob_in_block * GOB_SIZE;
    let full_gobs = wb / GOB_WIDTH;

    for gx in 0..full_gobs {
        let gob_off = base + gx * block_stride;
        let Some(gob) = span.get(gob_off..gob_off + GOB_SIZE) else {
            return false;
        };
        let dst_off = gx * GOB_WIDTH;
        let dst = &mut row[dst_off..dst_off + GOB_WIDTH];
        dst[0..16].copy_from_slice(&gob[gy..gy + 16]);
        dst[16..32].copy_from_slice(&gob[gy + 32..gy + 48]);
        dst[32..48].copy_from_slice(&gob[gy + 256..gy + 272]);
        dst[48..64].copy_from_slice(&gob[gy + 288..gy + 304]);
    }

    let rem = wb - full_gobs * GOB_WIDTH;
    if rem > 0 {
        let gob_off = base + full_gobs * block_stride;
        let Some(gob) = span.get(gob_off..gob_off + GOB_SIZE) else {
            return false;
        };
        let tail = &mut row[full_gobs * GOB_WIDTH..wb];
        for (k, &sec) in SECTOR_OFFS.iter().enumerate() {
            let x_off = k * 16;
            if x_off >= rem {
                break;
            }
            let n = (rem - x_off).min(16);
            tail[x_off..x_off + n].copy_from_slice(&gob[gy + sec..gy + sec + n]);
        }
    }
    true
}

/// Reads a plane of `width_bytes` x `height` bytes into `out` (packed rows, no padding), reusing `tmp`.
/// `false` when the geometry is refused or the memory is not mapped; `out` is then unspecified.
pub fn read_plane_with(
    host: &mut dyn EngineHost,
    iova: u64,
    width_bytes: usize,
    height: usize,
    layout: Layout,
    out: &mut Vec<u8>,
    tmp: &mut Vec<u8>,
) -> bool {
    let Some((bh, span_len)) = check(width_bytes, height, layout) else { return false };
    out.resize(width_bytes * height, 0);
    tmp.resize(span_len, 0);
    if !host.read(iova, &mut tmp[..span_len]) {
        return false;
    }
    match layout {
        Layout::Pitch { pitch } => {
            let pitch = pitch as usize;
            for (y, dst) in out[..width_bytes * height].chunks_exact_mut(width_bytes).enumerate() {
                let s = y * pitch;
                dst.copy_from_slice(&tmp[s..s + width_bytes]);
            }
            true
        }
        Layout::BlockLinear { .. } => {
            let span = &tmp[..span_len];
            for (y, dst) in out[..width_bytes * height].chunks_exact_mut(width_bytes).enumerate() {
                if !read_row_bl(span, dst, y, width_bytes, bh) {
                    return false;
                }
            }
            true
        }
    }
}

/// Reads a plane of `width_bytes` x `height` bytes into `out` (packed rows, no padding). `false` when the
/// geometry is refused or the memory is not mapped; `out` is then unspecified.
pub fn read_plane(
    host: &mut dyn EngineHost,
    iova: u64,
    width_bytes: usize,
    height: usize,
    layout: Layout,
    out: &mut Vec<u8>,
) -> bool {
    let mut tmp = Vec::new();
    read_plane_with(host, iova, width_bytes, height, layout, out, &mut tmp)
}

/// Writes a packed plane (`width_bytes` x `height`) to memory, reusing `tmp`. Padding bytes are written as zero.
pub fn write_plane_with(
    host: &mut dyn EngineHost,
    iova: u64,
    width_bytes: usize,
    height: usize,
    layout: Layout,
    data: &[u8],
    tmp: &mut Vec<u8>,
) -> bool {
    let Some((bh, span_len)) = check(width_bytes, height, layout) else { return false };
    if data.len() < width_bytes * height {
        return false;
    }
    tmp.resize(span_len, 0);
    match layout {
        Layout::Pitch { pitch } => {
            let pitch = pitch as usize;
            let dst_buf = &mut tmp[..span_len];
            for (y, src) in data[..width_bytes * height].chunks_exact(width_bytes).enumerate() {
                let s = y * pitch;
                dst_buf[s..s + width_bytes].copy_from_slice(src);
                if y + 1 < height && pitch > width_bytes {
                    dst_buf[s + width_bytes..s + pitch].fill(0);
                }
            }
            host.write(iova, dst_buf)
        }
        Layout::BlockLinear { .. } => {
            let span = &mut tmp[..span_len];
            if block_linear_needs_zero(width_bytes, height, bh) {
                span.fill(0);
            }
            for (y, src) in data[..width_bytes * height].chunks_exact(width_bytes).enumerate() {
                if !write_row_bl(span, src, y, width_bytes, bh) {
                    return false;
                }
            }
            host.write(iova, span)
        }
    }
}

/// Writes a packed plane (`width_bytes` x `height`) to memory. Padding bytes are written as zero.
pub fn write_plane(
    host: &mut dyn EngineHost,
    iova: u64,
    width_bytes: usize,
    height: usize,
    layout: Layout,
    data: &[u8],
) -> bool {
    let mut tmp = Vec::new();
    write_plane_with(host, iova, width_bytes, height, layout, data, &mut tmp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gob_strip_and_zero_bl_padding_match_full_fill_and_row_bl() {
        for &(wb, h, bh) in &[
            (64usize, 8usize, 1usize),
            (64, 16, 2),
            (128, 12, 2),
            (192, 10, 4),
            (1920 * 4, 1080, 2),
            (317, 43, 2),
            (77, 19, 8),
        ] {
            let lay = Layout::BlockLinear { block_height: bh as u32 };
            let span_len = plane_layout_size(wb, h, lay).unwrap();
            let mut src = alloc::vec![0u8; wb * h];
            for (i, b) in src.iter_mut().enumerate() {
                *b = ((i * 37 + 13) & 0xFF) as u8;
            }

            let mut expected = alloc::vec![0u8; span_len];
            for y in 0..h {
                assert!(write_row_bl(&mut expected, &src[y * wb..(y + 1) * wb], y, wb, bh));
            }

            let mut actual = alloc::vec![0xD3u8; span_len];
            zero_bl_padding(&mut actual, wb, h, bh);
            let mut y = 0usize;
            while y + 8 <= h {
                assert!(write_gob_strip_bl(&mut actual, &src[y * wb..(y + 8) * wb], y, wb, bh));
                y += 8;
            }
            while y < h {
                assert!(write_row_bl(&mut actual, &src[y * wb..(y + 1) * wb], y, wb, bh));
                y += 1;
            }
            assert_eq!(actual, expected, "mismatch for wb={wb} h={h} bh={bh}");
        }
    }
}
