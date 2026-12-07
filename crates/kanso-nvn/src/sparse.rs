//! Sparse texture tile layout and texture view byte offset calculation.

use kanso_abi::{OvkSparseTileLayout, OvkTexDesc};

use crate::format::nvn_format_info;
use crate::layout::{
    TEX_FLAG_LINEAR, TEX_FLAG_LINEAR_RT, TEX_FLAG_SPARSE, tex_calc_layout, tex_level_offset,
};

fn mip_dim(v: u32, level: u32) -> u32 {
    v.checked_shr(level).unwrap_or(0).max(1)
}

fn tile_h_2d(bpb: u32) -> Option<u32> {
    match bpb {
        1 => Some(5),
        2 | 4 => Some(4),
        8 | 16 => Some(3),
        _ => None,
    }
}

fn tex_dims(target: i32) -> u32 {
    match target {
        0 | 3 | 10 => 1,
        2 => 3,
        _ => 2,
    }
}

fn tex_shape_dims(d: &OvkTexDesc) -> (u32, u32, u32, u32, u32, u32) {
    let raw_w = if d.width > 0 { d.width as u32 } else { 1 };
    let raw_h = if d.height > 0 { d.height as u32 } else { 1 };
    let raw_z = if d.depth > 0 { d.depth as u32 } else { 1 };
    let dims = tex_dims(d.target);
    let (h, z) = match d.target {
        0 | 10 => (1, 1),
        3 => (1, raw_h),
        8 => (raw_h, 6),
        4 | 6 | 9 | 2 => (raw_h, raw_z),
        _ => (raw_h, 1),
    };
    let (sx, sy) = match d.samples {
        2 => (2, 1),
        4 => (2, 2),
        8 => (4, 2),
        _ => (1, 1),
    };
    let levels = if d.levels > 0 { (d.levels as u32).min(32) } else { 1 };
    (dims, raw_w, h, z, (sx << 16) | sy, levels)
}

/// Computes `NVNtextureSparseTileLayout` for a sparse block-linear texture.
///
/// Non-sparse, linear, or buffer textures return all zeroes.
pub fn tex_sparse_tile_layout(d: &OvkTexDesc) -> OvkSparseTileLayout {
    if (d.flags & TEX_FLAG_SPARSE) == 0
        || (d.flags & (TEX_FLAG_LINEAR | TEX_FLAG_LINEAR_RT)) != 0
        || d.target == 10
    {
        return OvkSparseTileLayout::default();
    }
    let fi = nvn_format_info(d.format);
    let lay = tex_calc_layout(d);
    let (dims, w, h, z, samples_packed, levels) = tex_shape_dims(d);
    let sx = (samples_packed >> 16).max(1);
    let sy = (samples_packed & 0xFFFF).max(1);
    let bpb = u32::from(fi.bytes_per_block.max(1));
    let bw = u32::from(fi.block_w.max(1));
    let bh = u32::from(fi.block_h.max(1));

    let sh = if dims == 2 && d.has_packaged_layout == 0 {
        tile_h_2d(bpb).unwrap_or(lay.tile_h)
    } else {
        lay.tile_h
    };
    let td = lay.tile_d;
    let gw = (128u32 >> (sh + td).min(7)).max(1);
    let tile_w = ((gw * 64) / bpb) * bw / sx;
    let tile_h = if dims >= 2 { (8u32 << sh.min(5)) * bh / sy } else { 1 };
    let tile_d = if dims >= 3 { 1u32 << td.min(5) } else { 1 };

    let mut num_tile_levels = 0i32;
    for lvl in 0..levels {
        let lwb = mip_dim(w.saturating_mul(sx), lvl).div_ceil(bw).saturating_mul(bpb);
        let lh = if dims >= 2 {
            mip_dim(h.saturating_mul(sy), lvl).div_ceil(bh)
        } else {
            1
        };
        let ld = if dims >= 3 { mip_dim(z, lvl) } else { 1 };
        if lwb < gw * 64 || lh < (8u32 << sh.min(5)) || ld < (1u32 << td.min(5)) {
            break;
        }
        num_tile_levels += 1;
    }

    OvkSparseTileLayout {
        num_tile_levels,
        width: tile_w as i32,
        height: tile_h as i32,
        depth: tile_d as i32,
    }
}

/// Computes the byte offset of the first level and layer selected by a texture view.
pub fn tex_view_offset(
    d: &OvkTexDesc,
    has_levels: bool,
    min_level: u32,
    has_layers: bool,
    min_layer: u32,
) -> i64 {
    let mut off = 0u64;
    if has_levels {
        off = off.saturating_add(tex_level_offset(d, min_level));
    }
    if has_layers {
        let layout = tex_calc_layout(d);
        off = off.saturating_add(u64::from(min_layer).saturating_mul(layout.layer_size as u64));
    }
    i64::try_from(off).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tex_level_geom_layer;

    fn desc_sparse(w: i32, h: i32, levels: i32) -> OvkTexDesc {
        OvkTexDesc {
            target: 1,
            width: w,
            height: h,
            depth: 1,
            levels,
            format: 0x25,
            flags: TEX_FLAG_SPARSE,
            ..OvkTexDesc::default()
        }
    }

    #[test]
    fn sparse_tile_layout_matches_tegra_64k_tiles() {
        let l512 = tex_sparse_tile_layout(&desc_sparse(512, 512, 10));
        assert_eq!(
            l512,
            OvkSparseTileLayout {
                num_tile_levels: 3,
                width: 128,
                height: 128,
                depth: 1,
            }
        );

        let l64 = tex_sparse_tile_layout(&desc_sparse(64, 64, 1));
        assert_eq!(
            l64,
            OvkSparseTileLayout {
                num_tile_levels: 0,
                width: 128,
                height: 128,
                depth: 1,
            }
        );

        let mut non_sparse = desc_sparse(512, 512, 10);
        non_sparse.flags = 0;
        assert_eq!(tex_sparse_tile_layout(&non_sparse), OvkSparseTileLayout::default());
    }

    #[test]
    fn view_offset_tracks_mip_levels_and_array_layers() {
        let mut d = OvkTexDesc {
            target: 4, // 2D array
            width: 64,
            height: 64,
            depth: 3,
            levels: 4,
            format: 0x25,
            ..OvkTexDesc::default()
        };
        let lay = tex_calc_layout(&d);
        assert_eq!(tex_view_offset(&d, false, 1, false, 2), 0);
        let mip1 = tex_level_geom_layer(&d, 1, 0).expect("mip1");
        assert_eq!(tex_view_offset(&d, true, 1, false, 0), mip1.base_offset as i64);
        assert_eq!(
            tex_view_offset(&d, true, 1, true, 2),
            (2 * lay.layer_size + mip1.base_offset) as i64
        );
        d.flags = TEX_FLAG_LINEAR;
        let lay_lin = tex_calc_layout(&d);
        assert_eq!(tex_view_offset(&d, false, 0, true, 1), lay_lin.layer_size as i64);
    }

    #[test]
    fn view_offset_supports_end_sentinel_level_for_ue4_sparse_mips() {
        for fmt in [0x45, 0x9C] {
            let mut d = desc_sparse(32, 32, 6);
            d.format = fmt;
            for i in 0..6u32 {
                let start = tex_view_offset(&d, true, i, false, 0);
                let end = tex_view_offset(&d, true, i + 1, false, 0);
                assert!(
                    end > start,
                    "fmt=0x{fmt:x} lvl={i}: expected end ({end:#x}) > start ({start:#x})"
                );
            }
            let last_start = tex_view_offset(&d, true, 5, false, 0);
            let last_end = tex_view_offset(&d, true, 6, false, 0);
            assert_eq!(
                last_end - last_start,
                0x200,
                "fmt=0x{fmt:x}: expected 1-GOB (0x200) tail mip size"
            );
        }
    }
}
