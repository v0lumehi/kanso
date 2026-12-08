//! Surface layouts of the Tegra X1: pitch (linear rows) and block-linear (GOBs), and whole-plane read/write.
//!
//! A GOB ("group of bytes") is 64 bytes wide and 8 rows high, 512 bytes. A block is `block_height` GOBs one
//! above the other (one GOB wide on the Tegra X1). Blocks run along the row first, then down. Inside a GOB
//! the bytes are swizzled in pieces of 16 bytes (the "16Bx2" sector layout of Maxwell). The formulas follow
//! the public description of the Maxwell layout (nouveau, envytools) and `BlockLinearLayout` and
//! `LayoutConverter` of Ryujinx (MIT license, `Ryujinx.Graphics.Texture`).
//!
//! All sizes come from registers and memory of the game, so every size is capped and nothing here panics.

use alloc::vec;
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

/// What one block row of a block-linear plane covers: the offset of its first byte, the bytes to read or
/// write (the last block row is cut after the last GOB that has image rows), and its first row.
struct BlockRow {
    start: usize,
    len: usize,
    y0: usize,
    y1: usize,
}

fn block_row(br: usize, width_bytes: usize, height: usize, bh: usize) -> BlockRow {
    let wg = gobs_across(width_bytes);
    let y0 = br * GOB_HEIGHT * bh;
    let y1 = (y0 + GOB_HEIGHT * bh).min(height);
    let gobs = (y1 - y0 + GOB_HEIGHT - 1) / GOB_HEIGHT;
    BlockRow { start: br * wg * bh * GOB_SIZE, len: (wg - 1) * bh * GOB_SIZE + gobs * GOB_SIZE, y0, y1 }
}

/// Checks the geometry of a plane. Returns `(width_bytes, height, block_height)` as `usize`.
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
            Some((bh, size))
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
    let Some((bh, size)) = check(width_bytes, height, layout) else { return false };
    out.clear();
    out.resize(width_bytes * height, 0);
    match layout {
        Layout::Pitch { pitch } => {
            let mut tmp = vec![0u8; size];
            if !host.read(iova, &mut tmp) {
                return false;
            }
            for y in 0..height {
                let s = y * pitch as usize;
                let (Some(src), Some(dst)) = (tmp.get(s..s + width_bytes), out.get_mut(y * width_bytes..(y + 1) * width_bytes))
                else {
                    return false;
                };
                dst.copy_from_slice(src);
            }
            true
        }
        Layout::BlockLinear { .. } => {
            let rows = (height + GOB_HEIGHT * bh - 1) / (GOB_HEIGHT * bh);
            let mut tmp: Vec<u8> = Vec::new();
            for br in 0..rows {
                let b = block_row(br, width_bytes, height, bh);
                tmp.clear();
                tmp.resize(b.len, 0);
                if !host.read(iova + b.start as u64, &mut tmp) {
                    return false;
                }
                for y in b.y0..b.y1 {
                    // `y` is the row of the plane; the GOB position inside the block uses `y - y0`.
                    if !copy_row_bl(&mut tmp, out, y, width_bytes, bh, b.y0, true) {
                        return false;
                    }
                }
            }
            true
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
    let Some((bh, size)) = check(width_bytes, height, layout) else { return false };
    if data.len() < width_bytes * height {
        return false;
    }
    match layout {
        Layout::Pitch { pitch } => {
            let mut tmp = vec![0u8; size];
            for y in 0..height {
                let s = y * pitch as usize;
                let (Some(dst), Some(src)) = (tmp.get_mut(s..s + width_bytes), data.get(y * width_bytes..(y + 1) * width_bytes))
                else {
                    return false;
                };
                dst.copy_from_slice(src);
            }
            host.write(iova, &tmp)
        }
        Layout::BlockLinear { .. } => {
            let rows = (height + GOB_HEIGHT * bh - 1) / (GOB_HEIGHT * bh);
            let mut plane = data[..width_bytes * height].to_vec();
            let mut tmp: Vec<u8> = Vec::new();
            for br in 0..rows {
                let b = block_row(br, width_bytes, height, bh);
                tmp.clear();
                tmp.resize(b.len, 0);
                for y in b.y0..b.y1 {
                    if !copy_row_bl(&mut tmp, &mut plane, y, width_bytes, bh, b.y0, false) {
                        return false;
                    }
                }
                if !host.write(iova + b.start as u64, &tmp) {
                    return false;
                }
            }
            true
        }
    }
}

/// Like [`copy_row`], with the row `y` of the plane and the first row `y0` of the block row.
fn copy_row_bl(span: &mut [u8], plane: &mut [u8], y: usize, wb: usize, bh: usize, y0: usize, to_plane: bool) -> bool {
    let local = y - y0;
    let gob_in_block = (local / GOB_HEIGHT) % bh;
    let mut x = 0;
    while x < wb {
        let n = (wb - x).min(16);
        let off = (x / GOB_WIDTH) * bh * GOB_SIZE + gob_in_block * GOB_SIZE + gob_offset(x, local);
        let (Some(s), Some(p)) = (span.get_mut(off..off + n), plane.get_mut(y * wb + x..y * wb + x + n)) else {
            return false;
        };
        if to_plane {
            p.copy_from_slice(s);
        } else {
            s.copy_from_slice(p);
        }
        x += n;
    }
    true
}
