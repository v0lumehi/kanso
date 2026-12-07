use kanso_abi::{OvkFormatInfo, OvkLevelGeom, OvkTexDesc, OvkTexLayout};

use crate::format::nvn_format_info;

pub const TEX_FLAG_LINEAR: i32 = 0x10;
pub const TEX_FLAG_SPARSE: i32 = 0x20;
pub const TEX_FLAG_LINEAR_RT: i32 = 0x40;
pub const TEX_FLAG_MINIMAL: i32 = 0x200;

pub const SPARSE_TILE: usize = 0x1_0000;

const MAX_BUFFER_TEXELS: u32 = 1 << 27;
const MAX_TEX_DIM: u32 = 16_384;
const MAX_TEX_DEPTH: u32 = 2_048;
const MAX_LEVELS: u32 = 32;
const MAX_TILE_SHIFT: u32 = 5;
const MAX_STORAGE_BYTES: usize = 512 * 1024 * 1024;

#[derive(Copy, Clone)]
struct TexShape {
    dims: u32,
    layered: bool,
    w: u32,
    h: u32,
    z: u32,
    sx: u32,
    sy: u32,
}

fn mip_dim(v: u32, level: u32) -> u32 {
    v.checked_shr(level).unwrap_or(0).max(1)
}

fn div_ceil_u32(a: u32, b: u32) -> u32 {
    if b == 0 {
        return a;
    }
    a.div_ceil(b)
}

fn align_up_u64(v: u64, a: u64) -> u64 {
    if a <= 1 {
        return v;
    }
    let rem = v % a;
    if rem == 0 {
        v
    } else {
        v.saturating_add(a - rem)
    }
}

fn pick_tile(gobs: u32) -> u32 {
    match gobs {
        16.. => 4,
        8.. => 3,
        4.. => 2,
        2.. => 1,
        _ => 0,
    }
}

fn adjust_tile(mut shift: u32, unit: u32, dim: u32) -> u32 {
    shift = shift.min(MAX_TILE_SHIFT);
    if shift == 0 {
        return 0;
    }
    let mut x = unit.checked_shl(shift - 1).unwrap_or(u32::MAX);
    if x >= dim {
        while shift > 0 {
            shift -= 1;
            if shift == 0 {
                break;
            }
            x >>= 1;
            if x < dim {
                break;
            }
        }
    }
    shift
}

fn clamped_levels(d: &OvkTexDesc) -> u32 {
    if d.levels > 0 {
        (d.levels as u32).min(MAX_LEVELS)
    } else {
        1
    }
}

fn is_linear_flags(flags: i32) -> bool {
    (flags & (TEX_FLAG_LINEAR | TEX_FLAG_LINEAR_RT)) != 0
}

fn is_sparse_block_linear(d: &OvkTexDesc) -> bool {
    (d.flags & TEX_FLAG_SPARSE) != 0 && !is_linear_flags(d.flags) && d.target != 10
}

fn tex_shape(d: &OvkTexDesc) -> TexShape {
    let raw_w = if d.width > 0 { d.width as u32 } else { 1 };
    let raw_h = if d.height > 0 { d.height as u32 } else { 1 };
    let raw_z = if d.depth > 0 { d.depth as u32 } else { 1 };
    let w = raw_w.min(if d.target == 10 { MAX_BUFFER_TEXELS } else { MAX_TEX_DIM });
    let mut h = raw_h.min(MAX_TEX_DIM);
    let mut z = raw_z.min(MAX_TEX_DEPTH);
    let (dims, layered) = match d.target {
        0 | 10 => { h = 1; z = 1; (1, false) }
        3 => { z = raw_h.min(MAX_TEX_DEPTH); h = 1; (1, true) }
        2 => (3, false),
        4 | 6 | 9 => (2, true),
        8 => { z = 6; (2, true) }
        _ => { z = 1; (2, false) }
    };
    let (sx, sy) = match d.samples {
        2 => (2, 1),
        4 => (2, 2),
        8 => (4, 2),
        _ => (1, 1),
    };
    TexShape { dims, layered, w, h, z, sx, sy }
}

fn sparse_tile_h_2d(bpb: u32) -> Option<u32> {
    match bpb { 1 => Some(5), 2 | 4 => Some(4), 8 | 16 => Some(3), _ => None }
}

fn sparse_tile_hd_3d(bpb: u32) -> Option<(u32, u32)> {
    match bpb { 1 | 2 => Some((2, 5)), 4 => Some((2, 4)), 8 | 16 => Some((1, 4)), _ => None }
}

fn sparse_tile_of(d: &OvkTexDesc, s: &TexShape, fi: OvkFormatInfo) -> Option<(u32, u32)> {
    if !is_sparse_block_linear(d) || d.has_packaged_layout != 0 {
        return None;
    }
    let bpb = u32::from(fi.bytes_per_block.max(1));
    let bw = u32::from(fi.block_w.max(1));
    let bh = u32::from(fi.block_h.max(1));
    let wb = div_ceil_u32(s.w.saturating_mul(s.sx), bw).saturating_mul(bpb);
    let hb = div_ceil_u32(s.h.saturating_mul(s.sy), bh);
    match s.dims {
        2 => sparse_tile_h_2d(bpb)
            .filter(|&h| wb >= (128u32 >> h).saturating_mul(64) && hb >= (8u32 << h))
            .map(|h| (h, 0)),
        3 => sparse_tile_hd_3d(bpb)
            .filter(|&(h, dd)| {
                wb >= (128u32 >> (h + dd)).saturating_mul(64)
                    && hb >= (8u32 << h)
                    && s.z >= (1u32 << dd)
            }),
        _ => None,
    }
}

fn tex_level_walk(
    d: &OvkTexDesc,
    s: &TexShape,
    fi: OvkFormatInfo,
    tile_h: u32,
    tile_d: u32,
    target_level: u32,
) -> (u64, u32) {
    let bpb = u32::from(fi.bytes_per_block.max(1));
    let bw = u32::from(fi.block_w.max(1));
    let bh = u32::from(fi.block_h.max(1));
    let sparse = is_sparse_block_linear(d);
    let sh = if s.dims == 2 && d.has_packaged_layout == 0 && sparse {
        sparse_tile_h_2d(bpb).unwrap_or(tile_h)
    } else {
        tile_h
    };
    let pad_cols = 128u32.checked_shr(sh.saturating_add(tile_d)).unwrap_or(0).max(1);
    let mut tiled = sparse;
    let mut off = 0u64;
    let limit = target_level.min(MAX_LEVELS);

    for i in 0..=limit {
        let lw = div_ceil_u32(mip_dim(s.w.saturating_mul(s.sx), i), bw);
        let lh = if s.dims >= 2 {
            div_ceil_u32(mip_dim(s.h.saturating_mul(s.sy), i), bh)
        } else {
            1
        };
        let ld = if s.dims >= 3 { mip_dim(s.z, i) } else { 1 };
        let th = adjust_tile(tile_h, 8, lh);
        let td = adjust_tile(tile_d, 1, ld);
        let row_bytes = lw.saturating_mul(bpb);
        let mut wg = div_ceil_u32(row_bytes, 64);
        let tile_h_rows = 8u32.checked_shl(sh).unwrap_or(u32::MAX);
        let tile_d_slices = 1u32.checked_shl(tile_d).unwrap_or(u32::MAX);
        tiled = tiled
            && row_bytes >= pad_cols.saturating_mul(64)
            && lh >= tile_h_rows
            && ld >= tile_d_slices;
        if tiled {
            wg = div_ceil_u32(wg, pad_cols).saturating_mul(pad_cols);
        }
        if i == limit {
            return (off, wg);
        }
        let ht = div_ceil_u32(div_ceil_u32(lh, 8), 1u32 << th);
        let dt = div_ceil_u32(ld, 1u32 << td);
        let gobs = u64::from(wg).saturating_mul(u64::from(ht)).saturating_mul(u64::from(dt));
        let level_bytes = gobs.checked_shl(9 + th + td).unwrap_or(u64::MAX);
        off = off.saturating_add(level_bytes);
    }
    (off, 1)
}

fn tex_layer_bytes(
    d: &OvkTexDesc,
    s: &TexShape,
    fi: OvkFormatInfo,
    tile_h: u32,
    tile_d: u32,
) -> u64 {
    let levels = clamped_levels(d);
    let mut ls = tex_level_walk(d, s, fi, tile_h, tile_d, levels).0;
    if is_sparse_block_linear(d) {
        ls = align_up_u64(ls, SPARSE_TILE as u64);
    }
    if s.layered {
        let hh = div_ceil_u32(s.h, u32::from(fi.block_h.max(1)));
        let mut th = tile_h.min(MAX_TILE_SHIFT);
        let mut td = tile_d.min(MAX_TILE_SHIFT);
        while th != 0 && hh <= (8u32 << (th - 1)) {
            th -= 1;
        }
        while td != 0 && s.z <= (1u32 << (td - 1)) {
            td -= 1;
        }
        let shift = th + td + 9;
        let g = ls >> shift;
        if ls != (g << shift) {
            ls = g.saturating_add(1).checked_shl(shift).unwrap_or(u64::MAX);
        }
    }
    ls
}

fn linear_layout(size: usize, align: u32, layers: u32) -> OvkTexLayout {
    OvkTexLayout {
        size,
        layer_size: size,
        align,
        layers,
        tile_h: 0,
        tile_d: 0,
        linear: true,
    }
}

/// Computes the Tegra X1 storage layout (size, layer stride, alignment, block shape) for `d`.
///
/// Negative/zero dimensions clamp to 1, and absurdly large untrusted inputs are bounded
/// with checked/saturating arithmetic so storage sizes never overflow or exceed 512 MiB.
pub fn tex_calc_layout(d: &OvkTexDesc) -> OvkTexLayout {
    let fi = nvn_format_info(d.format);
    let s = tex_shape(d);
    let bpb = u32::from(fi.bytes_per_block.max(1));
    let bw = u32::from(fi.block_w.max(1));
    let bh = u32::from(fi.block_h.max(1));
    let layers = if s.layered { s.z } else { 1 };

    if d.target == 10 {
        let size = u64::from(bpb).saturating_mul(u64::from(s.w)).min(MAX_STORAGE_BYTES as u64) as usize;
        return linear_layout(size, if bpb == 12 { 4 } else { bpb }, layers);
    }

    if is_linear_flags(d.flags) {
        let align = if (d.flags & TEX_FLAG_LINEAR_RT) != 0 { 128 } else { 32 };
        let row_bytes = u64::from(bpb).saturating_mul(u64::from(div_ceil_u32(s.w, bw)));
        let stride = if d.stride != 0 {
            u64::from(d.stride)
        } else {
            align_up_u64(row_bytes, u64::from(align))
        };
        let size = stride.saturating_mul(u64::from(s.h)).min(MAX_STORAGE_BYTES as u64) as usize;
        return linear_layout(size, align, layers);
    }

    let mut th = 0u32;
    let mut td = 0u32;
    if d.has_packaged_layout != 0 {
        if s.dims >= 2 {
            th = u32::from(d.packaged_block & 0xF).min(MAX_TILE_SHIFT);
        }
        if s.dims == 3 {
            td = u32::from((d.packaged_block >> 4) & 0xF).min(MAX_TILE_SHIFT);
        }
    } else if let Some((st_h, st_d)) = sparse_tile_of(d, &s, fi) {
        th = st_h;
        td = st_d;
    } else if s.dims == 2 {
        let rows = div_ceil_u32(s.h.saturating_mul(s.sy), bh);
        th = pick_tile(rows.saturating_mul(3) / 16);
    } else if s.dims == 3 {
        td = pick_tile(s.z.saturating_add(s.z / 2));
    }

    let mut ls = tex_layer_bytes(d, &s, fi, th, td);
    let sparse = is_sparse_block_linear(d);
    if (d.flags & TEX_FLAG_MINIMAL) != 0 && d.has_packaged_layout == 0 && !sparse && (th != 0 || td != 0) {
        let one = tex_layer_bytes(d, &s, fi, 0, 0);
        if one != ls {
            th = 0;
            td = 0;
            ls = one;
        }
    }

    let cap = MAX_STORAGE_BYTES as u64;
    let layer_size = ls.min(cap) as usize;
    let total = if s.layered {
        ls.saturating_mul(u64::from(s.z))
    } else {
        ls
    };
    let size = total.min(cap) as usize;

    OvkTexLayout {
        size,
        layer_size,
        align: if sparse { SPARSE_TILE as u32 } else { 512 },
        layers,
        tile_h: th,
        tile_d: td,
        linear: false,
    }
}

/// Computes the block-linear byte offset of mip `level` within a single layer.
///
/// Supports `level == d.levels` (the exclusive end offset of the last mip level),
/// which engines such as Unreal Engine 4 query via `nvnTextureGetViewOffset` to
/// compute the byte size of the final mip level.
pub fn tex_level_offset(d: &OvkTexDesc, level: u32) -> u64 {
    if d.target == 10 || is_linear_flags(d.flags) {
        return 0;
    }
    let layout = tex_calc_layout(d);
    if layout.linear || layout.size == 0 {
        return 0;
    }
    let fi = nvn_format_info(d.format);
    let s = tex_shape(d);
    tex_level_walk(d, &s, fi, layout.tile_h, layout.tile_d, level).0
}

/// Computes the Tegra X1 block-linear geometry of mip `level` at `layer`.
///
/// Returns `None` for linear, buffer, multisampled, or out-of-range inputs.
pub fn tex_level_geom_layer(d: &OvkTexDesc, level: u32, layer: u32) -> Option<OvkLevelGeom> {
    if d.target == 10 || d.target == 5 || d.target == 6 || d.samples > 1 || is_linear_flags(d.flags) {
        return None;
    }
    let levels = clamped_levels(d);
    let layout = tex_calc_layout(d);
    if layout.linear || layout.size == 0 || level >= levels || layer >= layout.layers.max(1) {
        return None;
    }

    let fi = nvn_format_info(d.format);
    let s = tex_shape(d);
    let bw = u32::from(fi.block_w.max(1));
    let bh = u32::from(fi.block_h.max(1));
    let bpb = u32::from(fi.bytes_per_block.max(1));

    let width = mip_dim(s.w, level);
    let height = if s.dims >= 2 { mip_dim(s.h, level) } else { 1 };
    let depth = if s.dims >= 3 { mip_dim(s.z, level) } else { 1 };

    let (level_off, gobs_x) = tex_level_walk(d, &s, fi, layout.tile_h, layout.tile_d, level);
    let row_bytes = div_ceil_u32(width, bw).checked_mul(bpb)?;
    let rows = div_ceil_u32(height, bh);
    let slices = if d.target == 2 { depth } else { 1 };
    let laid_out_row_bytes = gobs_x.saturating_mul(64).max(row_bytes);
    let tile_h = adjust_tile(layout.tile_h, 8, rows);
    let tile_d = adjust_tile(layout.tile_d, 1, slices);

    let base_u64 = u64::from(layer)
        .checked_mul(layout.layer_size as u64)?
        .checked_add(level_off)?;
    let lin_u64 = u64::from(row_bytes)
        .checked_mul(u64::from(rows))?
        .checked_mul(u64::from(slices))?;
    if base_u64 > MAX_STORAGE_BYTES as u64 || lin_u64 > MAX_STORAGE_BYTES as u64 {
        return None;
    }

    Some(OvkLevelGeom {
        width,
        height,
        depth,
        row_bytes,
        rows,
        slices,
        laid_out_row_bytes,
        gobs_x,
        tile_h,
        tile_d,
        base_offset: usize::try_from(base_u64).ok()?,
        linear_bytes: usize::try_from(lin_u64).ok()?,
    })
}

/// Computes the Tegra X1 block-linear geometry of mip `level` (layer 0), returning
/// `OvkLevelGeom::default()` for linear, buffer, multisampled, or out-of-range inputs.
pub fn tex_level_geom(d: &OvkTexDesc, level: u32) -> OvkLevelGeom {
    tex_level_geom_layer(d, level, 0).unwrap_or_default()
}

/// Exact Tegra X1 block-linear byte span occupied by a single level described by `geom`.
pub fn level_swizzled_bytes(geom: &OvkLevelGeom) -> usize {
    let ht = div_ceil_u32(
        div_ceil_u32(geom.rows.max(1), 8),
        1u32 << geom.tile_h.min(MAX_TILE_SHIFT),
    );
    let dt = div_ceil_u32(geom.slices.max(1), 1u32 << geom.tile_d.min(MAX_TILE_SHIFT));
    let gobs = u64::from(geom.gobs_x.max(1))
        .saturating_mul(u64::from(ht))
        .saturating_mul(u64::from(dt));
    let shift = 9u32 + geom.tile_h.min(MAX_TILE_SHIFT) + geom.tile_d.min(MAX_TILE_SHIFT);
    gobs.checked_shl(shift)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc2d(w: i32, h: i32, format: i32) -> OvkTexDesc {
        OvkTexDesc {
            target: 1,
            width: w,
            height: h,
            depth: 1,
            levels: 1,
            format,
            ..OvkTexDesc::default()
        }
    }

    #[test]
    fn reference_block_linear_2d_and_mipmaps() {
        let l1 = tex_calc_layout(&desc2d(64, 16, 0x25));
        assert_eq!((l1.tile_h, l1.size, l1.align, l1.linear), (1, 4096, 512, false));

        let l2 = tex_calc_layout(&desc2d(256, 256, 0x25));
        assert_eq!((l2.tile_h, l2.size), (4, 262_144));

        let mut d = desc2d(64, 64, 0x25);
        d.levels = 7;
        assert_eq!(tex_calc_layout(&d).size, 23_552);
        let expected_offsets = [0, 16384, 20480, 21504, 22016, 22528, 23040];
        for (lvl, &off) in expected_offsets.iter().enumerate() {
            let g = tex_level_geom(&d, lvl as u32);
            assert_eq!(g.base_offset, off, "mip {lvl}");
        }
        assert_eq!((tex_level_geom(&d, 0).gobs_x, tex_level_geom(&d, 1).gobs_x), (4, 2));
        assert_eq!(tex_level_geom(&d, 7), OvkLevelGeom::default());

        let mut bc1 = desc2d(700, 300, 0x41);
        bc1.levels = 10;
        assert_eq!(tex_calc_layout(&bc1).size, 244_224);
        let g0 = tex_level_geom(&bc1, 0);
        let g3 = tex_level_geom(&bc1, 3);
        assert_eq!((g0.gobs_x, g3.base_offset), (22, 237_568));
    }

    #[test]
    fn reference_other_targets_linear_buffer_minimal_sparse() {
        let mut d3 = desc2d(32, 32, 0x25);
        d3.target = 2;
        d3.depth = 32;
        d3.levels = 3;
        let l3 = tex_calc_layout(&d3);
        assert_eq!((l3.tile_d, l3.size), (4, 151_552));
        assert_eq!(tex_level_geom(&d3, 1).base_offset, 131_072);

        let mut cube = desc2d(128, 128, 0x25);
        cube.target = 8;
        cube.levels = 8;
        let lc = tex_calc_layout(&cube);
        assert_eq!((lc.layers, lc.layer_size, lc.size), (6, 90_112, 540_672));

        let mut ms = desc2d(100, 50, 0x25);
        ms.target = 5;
        ms.samples = 4;
        assert_eq!(tex_calc_layout(&ms).size, 106_496);
        assert_eq!(tex_level_geom(&ms, 0), OvkLevelGeom::default());

        let mut d1 = desc2d(1000, 1, 0x25);
        d1.target = 0;
        d1.levels = 5;
        assert_eq!(tex_calc_layout(&d1).size, 62_976);

        let mut lin = desc2d(10, 4, 0x25);
        lin.flags = TEX_FLAG_LINEAR;
        let ll = tex_calc_layout(&lin);
        assert_eq!((ll.size, ll.align, ll.linear), (64 * 4, 32, true));
        assert_eq!(tex_level_geom(&lin, 0), OvkLevelGeom::default());

        let mut buf = desc2d(1920 * 1088, 1, 0x25);
        buf.target = 10;
        let lb = tex_calc_layout(&buf);
        assert_eq!((lb.size, lb.align, lb.linear), (1920 * 1088 * 4, 4, true));

        let mut min = desc2d(320, 320, 0x0D);
        min.flags = TEX_FLAG_MINIMAL;
        assert_eq!(tex_calc_layout(&min).size, 204_800);

        let mut sp = desc2d(64, 64, 0x25);
        sp.flags = TEX_FLAG_SPARSE;
        let ls = tex_calc_layout(&sp);
        assert_eq!((ls.size, ls.align), (SPARSE_TILE, SPARSE_TILE as u32));

        let mut pkg = desc2d(256, 256, 0x25);
        pkg.has_packaged_layout = 1;
        pkg.packaged_block = 0x01;
        assert_eq!(tex_calc_layout(&pkg).tile_h, 1);

        let mut arr2 = desc2d(64, 64, 0x25);
        arr2.target = 4;
        arr2.depth = 3;
        let la2 = tex_calc_layout(&arr2);
        assert_eq!((la2.layers, la2.layer_size, la2.size), (3, 16_384, 49_152));

        let mut astc = desc2d(64, 64, 0x87); // ASTC 4x4 sRGB -> 16x16 blocks of 16 bytes
        astc.levels = 1;
        let ga = tex_level_geom(&astc, 0);
        assert_eq!((ga.row_bytes, ga.rows, ga.linear_bytes), (16 * 16, 16, 4096));
    }

    #[test]
    fn untrusted_zero_negative_and_huge_inputs_are_bounded() {
        let zero = tex_calc_layout(&desc2d(0, 0, 0x25));
        assert_eq!(zero.size, 512);

        let neg = tex_calc_layout(&OvkTexDesc {
            target: 1,
            width: -128,
            height: -64,
            depth: -4,
            levels: -2,
            format: 0x25,
            samples: -1,
            ..OvkTexDesc::default()
        });
        assert_eq!(neg.size, 512);
        let neg_g = tex_level_geom(
            &OvkTexDesc {
                target: 1,
                width: -1,
                height: 0,
                depth: 0,
                levels: 0,
                format: 0x25,
                ..OvkTexDesc::default()
            },
            0,
        );
        assert_eq!((neg_g.width, neg_g.height, neg_g.linear_bytes), (1, 1, 4));

        let huge = tex_calc_layout(&OvkTexDesc {
            target: 1,
            width: i32::MAX,
            height: i32::MAX,
            depth: i32::MAX,
            levels: i32::MAX,
            format: 0x2E,
            samples: 8,
            has_packaged_layout: 1,
            packaged_block: 0xFF,
            ..OvkTexDesc::default()
        });
        assert!(huge.size <= MAX_STORAGE_BYTES);
        assert!(huge.size < 1024 * 1024 * 1024);

        let huge_lin = tex_calc_layout(&OvkTexDesc {
            target: 1,
            width: i32::MAX,
            height: i32::MAX,
            flags: TEX_FLAG_LINEAR,
            stride: u32::MAX,
            format: 0x25,
            ..OvkTexDesc::default()
        });
        assert!(huge_lin.size <= MAX_STORAGE_BYTES);
    }
}
