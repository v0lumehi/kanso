//! Geometry of a level of a linear texture (`NVN_TEXTURE_FLAGS_LINEAR`, `..._LINEAR_RENDER_TARGET`).
//!
//! A linear texture keeps its texels row by row, each row `stride` bytes apart. The game writes such a texture
//! with the CPU: the glyph cache of `nn::font` is a linear R8 texture of 2048x4096 texels (Super Smash Bros.
//! Ultimate, run 2026-12-09-ssbu20). [`super::tex_level_geom_layer`] gives the block-linear geometry only, so
//! without this the upload had no geometry for such a texture and the game drew no text.

use kanso_abi::{OvkLevelGeom, OvkTexDesc};

use super::{div_ceil_u32, is_linear_flags, tex_calc_layout, tex_shape, MAX_STORAGE_BYTES};
use crate::format::nvn_format_info;

/// The geometry of `level` at `layer` of a linear texture: `row_bytes` are the bytes of the texels of one row,
/// `laid_out_row_bytes` the stride between two rows in the storage, `linear_bytes` all rows with that stride.
///
/// Returns `None` when the texture is not linear, is a buffer texture or multisampled, or `level` or `layer`
/// is out of range. A linear texture has one level.
pub fn linear_level_geom_layer(d: &OvkTexDesc, level: u32, layer: u32) -> Option<OvkLevelGeom> {
    if !is_linear_flags(d.flags) || d.target == 10 || d.samples > 1 || level != 0 {
        return None;
    }
    let layout = tex_calc_layout(d);
    if !layout.linear || layout.size == 0 || layer >= layout.layers.max(1) {
        return None;
    }
    let fi = nvn_format_info(d.format);
    let s = tex_shape(d);
    let bw = u32::from(fi.block_w.max(1));
    let bh = u32::from(fi.block_h.max(1));
    let bpb = u32::from(fi.bytes_per_block.max(1));
    let width = s.w;
    let height = if s.dims >= 2 { s.h } else { 1 };
    let row_bytes = div_ceil_u32(width, bw).checked_mul(bpb)?;
    let rows = div_ceil_u32(height, bh);
    let stride = if rows > 0 { u32::try_from(layout.layer_size / rows as usize).ok()? } else { row_bytes };
    if stride < row_bytes {
        return None;
    }
    let base = u64::from(layer).checked_mul(layout.layer_size as u64)?;
    let lin = u64::from(stride).checked_mul(u64::from(rows))?;
    if base > MAX_STORAGE_BYTES as u64 || lin > MAX_STORAGE_BYTES as u64 {
        return None;
    }
    Some(OvkLevelGeom {
        width,
        height,
        depth: 1,
        row_bytes,
        rows,
        slices: 1,
        laid_out_row_bytes: stride,
        gobs_x: 0,
        tile_h: 0,
        tile_d: 0,
        base_offset: usize::try_from(base).ok()?,
        linear_bytes: usize::try_from(lin).ok()?,
    })
}

/// The `bufferRowLength` of a Vulkan copy of a level with rows `geom.laid_out_row_bytes` apart: 0 when the rows
/// are packed, else the stride in texels. `None` when the stride is no whole number of blocks.
pub fn linear_row_texels(d: &OvkTexDesc, geom: &OvkLevelGeom) -> Option<u32> {
    if geom.laid_out_row_bytes <= geom.row_bytes {
        return Some(0);
    }
    let fi = nvn_format_info(d.format);
    let bpb = u32::from(fi.bytes_per_block.max(1));
    if geom.laid_out_row_bytes % bpb != 0 {
        return None;
    }
    (geom.laid_out_row_bytes / bpb).checked_mul(u32::from(fi.block_w.max(1)))
}

/// Whether the CPU writes a texture with these flags while the GPU reads it: a linear texture that is no
/// render target. Kanso then compares its storage once per frame ([`storage_sum`]).
pub fn is_cpu_written_linear(flags: i32) -> bool {
    (flags & super::TEX_FLAG_LINEAR) != 0 && (flags & super::TEX_FLAG_LINEAR_RT) == 0
}

/// A sum of `bytes` that changes when any of them changes (four lanes of 64-bit words, then the tail).
pub fn storage_sum(bytes: &[u8]) -> u64 {
    const K: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut lanes = [0x243f_6a88_85a3_08d3u64, 0x1319_8a2e_0370_7344, 0xa409_3822_299f_31d0, 0x082e_fa98_ec4e_6c89];
    let mut chunks = bytes.chunks_exact(32);
    for c in &mut chunks {
        for (i, lane) in lanes.iter_mut().enumerate() {
            let mut w = [0u8; 8];
            w.copy_from_slice(&c[i * 8..i * 8 + 8]);
            *lane = (*lane ^ u64::from_le_bytes(w)).wrapping_mul(K).rotate_left(29);
        }
    }
    let mut h = bytes.len() as u64;
    for b in chunks.remainder() {
        h = (h ^ u64::from(*b)).wrapping_mul(K);
    }
    for lane in lanes {
        h = (h ^ lane).wrapping_mul(K).rotate_left(31);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::super::{TEX_FLAG_LINEAR, TEX_FLAG_LINEAR_RT};
    use super::*;

    fn linear(w: i32, h: i32, format: i32, flags: i32, stride: u32) -> OvkTexDesc {
        OvkTexDesc {
            target: 1,
            width: w,
            height: h,
            depth: 1,
            levels: 1,
            format,
            flags,
            stride,
            ..OvkTexDesc::default()
        }
    }

    #[test]
    fn the_glyph_cache_of_smash_ultimate_has_a_geometry() {
        // R8 (format 1), 2048x4096, flags IMAGE | LINEAR, 8 MiB in its pool.
        let g = linear_level_geom_layer(&linear(2048, 4096, 1, 0x14, 0), 0, 0).expect("geometry");
        assert_eq!((g.width, g.height, g.row_bytes, g.rows, g.laid_out_row_bytes), (2048, 4096, 2048, 4096, 2048));
        assert_eq!((g.base_offset, g.linear_bytes), (0, 0x80_0000));
    }

    #[test]
    fn the_stride_is_the_aligned_row_or_the_one_the_game_set() {
        // 10 RGBA8 texels are 40 bytes; rows are 32-byte aligned, 128 for a linear render target.
        let g = linear_level_geom_layer(&linear(10, 4, 0x25, TEX_FLAG_LINEAR, 0), 0, 0).expect("geometry");
        assert_eq!((g.row_bytes, g.laid_out_row_bytes, g.linear_bytes), (40, 64, 256));
        let rt = linear_level_geom_layer(&linear(10, 4, 0x25, TEX_FLAG_LINEAR_RT, 0), 0, 0).expect("geometry");
        assert_eq!(rt.laid_out_row_bytes, 128);
        let set = linear_level_geom_layer(&linear(10, 4, 0x25, TEX_FLAG_LINEAR, 256), 0, 0).expect("geometry");
        assert_eq!((set.laid_out_row_bytes, set.linear_bytes), (256, 1024));
    }

    #[test]
    fn a_copy_reads_rows_with_the_stride_of_the_texture() {
        let packed = linear(2048, 4096, 1, 0x14, 0);
        let g = linear_level_geom_layer(&packed, 0, 0).expect("geometry");
        assert_eq!(linear_row_texels(&packed, &g), Some(0));
        let wide = linear(10, 4, 0x25, TEX_FLAG_LINEAR, 0);
        let g = linear_level_geom_layer(&wide, 0, 0).expect("geometry");
        assert_eq!(linear_row_texels(&wide, &g), Some(16));
        let odd = linear(10, 4, 0x25, TEX_FLAG_LINEAR, 66);
        let g = linear_level_geom_layer(&odd, 0, 0).expect("geometry");
        assert_eq!(linear_row_texels(&odd, &g), None);
    }

    #[test]
    fn one_new_glyph_changes_the_sum_of_the_glyph_cache() {
        let mut cache = [0u8; 4096 + 5];
        let before = storage_sum(&cache);
        assert_eq!(storage_sum(&cache), before);
        cache[2048 + 7] = 0x80;
        assert_ne!(storage_sum(&cache), before);
        let mid = storage_sum(&cache);
        cache[4096 + 4] = 1;
        assert_ne!(storage_sum(&cache), mid);
        assert!(is_cpu_written_linear(0x14));
        assert!(!is_cpu_written_linear(TEX_FLAG_LINEAR | TEX_FLAG_LINEAR_RT));
        assert!(!is_cpu_written_linear(0x4));
    }

    #[test]
    fn a_block_linear_texture_or_a_second_level_has_none() {
        assert!(linear_level_geom_layer(&linear(64, 64, 0x25, 0, 0), 0, 0).is_none());
        assert!(linear_level_geom_layer(&linear(64, 64, 0x25, TEX_FLAG_LINEAR, 0), 1, 0).is_none());
    }
}
