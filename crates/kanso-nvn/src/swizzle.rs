use kanso_abi::{OvkFormatInfo, OvkLevelGeom};

const MAX_TILE_SHIFT: u32 = 5;

/// Byte offset of `(x, y)` inside a Tegra X1 GOB (64 bytes wide by 8 rows tall, 512 bytes).
pub fn tegra_gob_off(x: u32, y: u32) -> usize {
    let xb = (x % 64) as usize;
    let yb = (y % 8) as usize;
    (xb / 32) * 256 + (yb / 2) * 64 + ((xb % 32) / 16) * 32 + (yb % 2) * 16 + (xb % 16)
}

/// Byte offset of byte `(x, y, z)` within a Tegra X1 block-linear mip level.
///
/// Returns `None` if `geom.tile_h` / `geom.tile_d` exceed hardware limits or arithmetic overflows.
pub fn tegra_block_linear_off(geom: &OvkLevelGeom, x: u32, y: u32, z: u32) -> Option<usize> {
    if geom.tile_h > MAX_TILE_SHIFT || geom.tile_d > MAX_TILE_SHIFT {
        return None;
    }
    let bh = 1usize << geom.tile_h;
    let bd = 1usize << geom.tile_d;
    let gob_rows = 8usize * bh;
    let laid_out = geom.laid_out_row_bytes.max(geom.row_bytes) as usize;
    let gobs_x = laid_out.div_ceil(64);
    let blocks_y = (geom.rows as usize).div_ceil(gob_rows);
    let blk = 512usize.checked_mul(bh)?.checked_mul(bd)?;

    let z_blk = (z as usize / bd).checked_mul(gobs_x)?.checked_mul(blocks_y)?.checked_mul(blk)?;
    let y_blk = (y as usize / gob_rows).checked_mul(gobs_x)?.checked_mul(blk)?;
    let x_blk = (x as usize / 64).checked_mul(blk)?;
    let in_blk = (z as usize % bd).checked_mul(bh)?.checked_add((y as usize % gob_rows) / 8)?.checked_mul(512)?;

    z_blk.checked_add(y_blk)?.checked_add(x_blk)?.checked_add(in_blk)?.checked_add(tegra_gob_off(x, y))
}

#[derive(Copy, Clone)]
enum TransferDir {
    Deswizzle,
    Swizzle,
}

fn transfer_surface(
    block_buf_len: usize,
    lin_buf_len: usize,
    geom: &OvkLevelGeom,
    pitch: usize,
    dir: TransferDir,
    src: &[u8],
    dst: &mut [u8],
) -> bool {
    if geom.row_bytes == 0
        || geom.rows == 0
        || geom.slices == 0
        || geom.tile_h > MAX_TILE_SHIFT
        || geom.tile_d > MAX_TILE_SHIFT
        || pitch < geom.row_bytes as usize
    {
        return false;
    }
    let rows = geom.rows as usize;
    let slices = geom.slices as usize;
    let Some(linear_need) = pitch.checked_mul(rows).and_then(|v| v.checked_mul(slices)) else {
        return false;
    };
    if lin_buf_len < linear_need || block_buf_len <= geom.base_offset {
        return false;
    }

    for z in 0..geom.slices {
        for y in 0..geom.rows {
            let Some(lin_row) = (z as usize)
                .checked_mul(rows)
                .and_then(|v| v.checked_add(y as usize))
                .and_then(|v| v.checked_mul(pitch))
            else {
                return false;
            };
            let mut x = 0u32;
            while x.checked_add(16).is_some_and(|nx| nx <= geom.row_bytes) {
                let Some(blk_off) = tegra_block_linear_off(geom, x, y, z).and_then(|o| geom.base_offset.checked_add(o))
                else {
                    return false;
                };
                let Some(blk_end) = blk_off.checked_add(16) else {
                    return false;
                };
                let Some(lin_off) = lin_row.checked_add(x as usize) else {
                    return false;
                };
                let Some(lin_end) = lin_off.checked_add(16) else {
                    return false;
                };
                let (s_range, d_range) = match dir {
                    TransferDir::Deswizzle => (blk_off..blk_end, lin_off..lin_end),
                    TransferDir::Swizzle => (lin_off..lin_end, blk_off..blk_end),
                };
                let (Some(s_slice), Some(d_slice)) = (src.get(s_range), dst.get_mut(d_range)) else {
                    return false;
                };
                d_slice.copy_from_slice(s_slice);
                x += 16;
            }
            while x < geom.row_bytes {
                let Some(blk_off) = tegra_block_linear_off(geom, x, y, z).and_then(|o| geom.base_offset.checked_add(o))
                else {
                    return false;
                };
                let Some(lin_off) = lin_row.checked_add(x as usize) else {
                    return false;
                };
                let (s_idx, d_idx) = match dir {
                    TransferDir::Deswizzle => (blk_off, lin_off),
                    TransferDir::Swizzle => (lin_off, blk_off),
                };
                let (Some(&b), Some(out)) = (src.get(s_idx), dst.get_mut(d_idx)) else {
                    return false;
                };
                *out = b;
                x += 1;
            }
        }
    }
    true
}

/// Copies one Tegra X1 block-linear surface level from `storage` into strided `linear` output.
///
/// Matches C `ovk_deswizzle_level_tegra`: validates `pitch >= geom.row_bytes` and all buffer bounds,
/// returning `false` cleanly if any parameter or offset is out of bounds.
pub fn deswizzle_level_tegra(geom: &OvkLevelGeom, storage: &[u8], linear: &mut [u8], pitch: usize) -> bool {
    transfer_surface(storage.len(), linear.len(), geom, pitch, TransferDir::Deswizzle, storage, linear)
}

/// Copies one strided `linear` surface level into Tegra X1 block-linear `storage`.
///
/// Matches C `ovk_swizzle_level_tegra`: validates `pitch >= geom.row_bytes` and all buffer bounds,
/// returning `false` cleanly if any parameter or offset is out of bounds.
pub fn swizzle_level_tegra(geom: &OvkLevelGeom, linear: &[u8], pitch: usize, storage: &mut [u8]) -> bool {
    transfer_surface(storage.len(), linear.len(), geom, pitch, TransferDir::Swizzle, linear, storage)
}

/// A part of one level in the units of the level's linear layout: bytes across, rows down, slices deep.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct LevelRegion {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub bytes: u32,
    pub rows: u32,
    pub slices: u32,
}

impl LevelRegion {
    /// The whole level.
    pub fn whole(geom: &OvkLevelGeom) -> Self {
        Self { x: 0, y: 0, z: 0, bytes: geom.row_bytes, rows: geom.rows, slices: geom.slices }
    }

    /// The region that the texels at `origin` with `size` (x, y, z) cover in a level of format `fi`.
    ///
    /// `None` when the texels are not all inside the level, or when they do not start at a block of a
    /// compressed format.
    pub fn from_texels(geom: &OvkLevelGeom, fi: &OvkFormatInfo, origin: [i32; 3], size: [i32; 3]) -> Option<Self> {
        let bw = u32::from(fi.block_w.max(1));
        let bh = u32::from(fi.block_h.max(1));
        let bpb = u32::from(fi.bytes_per_block.max(1));
        let [x, y, z] =
            [u32::try_from(origin[0]).ok()?, u32::try_from(origin[1]).ok()?, u32::try_from(origin[2]).ok()?];
        let [w, h, d] = [u32::try_from(size[0]).ok()?, u32::try_from(size[1]).ok()?, u32::try_from(size[2]).ok()?];
        if w == 0 || h == 0 || d == 0 || !x.is_multiple_of(bw) || !y.is_multiple_of(bh) {
            return None;
        }
        if x.checked_add(w)? > geom.width || y.checked_add(h)? > geom.height || z.checked_add(d)? > geom.slices {
            return None;
        }
        Some(Self {
            x: (x / bw).checked_mul(bpb)?,
            y: y / bh,
            z,
            bytes: w.div_ceil(bw).checked_mul(bpb)?,
            rows: h.div_ceil(bh),
            slices: d,
        })
    }

    /// The number of bytes that rows of `pitch` bytes and slices of `slice_pitch` bytes need for this region
    /// (the last row has only the bytes of the region).
    pub fn linear_len(&self, pitch: usize, slice_pitch: usize) -> Option<usize> {
        if self.bytes == 0 || self.rows == 0 || self.slices == 0 {
            return Some(0);
        }
        (self.slices as usize - 1)
            .checked_mul(slice_pitch)?
            .checked_add((self.rows as usize - 1).checked_mul(pitch)?)?
            .checked_add(self.bytes as usize)
    }

    /// The number of bytes of the region with no gap between rows and slices.
    pub fn packed_len(&self) -> Option<usize> {
        (self.bytes as usize).checked_mul(self.rows as usize)?.checked_mul(self.slices as usize)
    }
}

/// Copies `region` from `src` (rows of `pitch` bytes, slices of `slice_pitch` bytes) to `dst` with no gap between
/// rows and slices, as a buffer-to-image copy with a row length of 0 reads it. Returns `false`, with nothing
/// copied, when a buffer is too short or a pitch is smaller than what it holds.
pub fn pack_region(region: &LevelRegion, src: &[u8], pitch: usize, slice_pitch: usize, dst: &mut [u8]) -> bool {
    let (bytes, rows) = (region.bytes as usize, region.rows as usize);
    let (Some(need), Some(out)) = (region.linear_len(pitch, slice_pitch), region.packed_len()) else {
        return false;
    };
    if pitch < bytes || (region.slices > 1 && slice_pitch < pitch.saturating_mul(rows)) {
        return false;
    }
    if src.len() < need || dst.len() < out {
        return false;
    }
    let mut at = 0;
    for s in 0..region.slices as usize {
        for r in 0..rows {
            let from = s * slice_pitch + r * pitch;
            dst[at..at + bytes].copy_from_slice(&src[from..from + bytes]);
            at += bytes;
        }
    }
    true
}

/// Writes `region` of a level into block-linear `storage`. The bytes come from `src`: rows of `pitch` bytes,
/// slices of `slice_pitch` bytes. The bytes of the level outside the region keep their value.
///
/// Returns `false`, with nothing or only a part written, when the region is not inside the level, when a
/// pitch is smaller than what it holds, or when a buffer is too short.
pub fn swizzle_region_tegra(
    geom: &OvkLevelGeom,
    region: &LevelRegion,
    src: &[u8],
    pitch: usize,
    slice_pitch: usize,
    storage: &mut [u8],
) -> bool {
    let inside = |start: u32, len: u32, limit: u32| start.checked_add(len).is_some_and(|e| e <= limit);
    if region.bytes == 0
        || region.rows == 0
        || region.slices == 0
        || !inside(region.x, region.bytes, geom.row_bytes)
        || !inside(region.y, region.rows, geom.rows)
        || !inside(region.z, region.slices, geom.slices)
        || pitch < region.bytes as usize
        || (region.rows as usize).checked_mul(pitch).is_none_or(|v| slice_pitch < v)
        || region.linear_len(pitch, slice_pitch).is_none_or(|need| src.len() < need)
    {
        return false;
    }
    for z in 0..region.slices {
        for y in 0..region.rows {
            let row = z as usize * slice_pitch + y as usize * pitch;
            for x in 0..region.bytes {
                let Some(off) = tegra_block_linear_off(geom, region.x + x, region.y + y, region.z + z)
                    .and_then(|o| geom.base_offset.checked_add(o))
                else {
                    return false;
                };
                let (Some(&b), Some(out)) = (src.get(row + x as usize), storage.get_mut(off)) else {
                    return false;
                };
                *out = b;
            }
        }
    }
    true
}

/// Copies one Tegra X1 block-linear surface level from `src` into linear `dst`.
///
/// Tightly packed linear pitch (`geom.row_bytes`) is assumed. All accesses are bounds-guarded;
/// if `src` or `dst` is too small or `geom` is invalid, the call returns cleanly without panicking.
pub fn deswizzle_surface(src: &[u8], dst: &mut [u8], geom: &OvkLevelGeom, bpp: u32) {
    if bpp == 0 {
        return;
    }
    let _ = deswizzle_level_tegra(geom, src, dst, geom.row_bytes as usize);
}

/// Copies one tightly packed linear surface level from `src` into Tegra X1 block-linear `dst`.
pub fn swizzle_surface(src: &[u8], dst: &mut [u8], geom: &OvkLevelGeom, bpp: u32) {
    if bpp == 0 {
        return;
    }
    let _ = swizzle_level_tegra(geom, src, geom.row_bytes as usize, dst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{tex_calc_layout, tex_level_geom};
    use kanso_abi::OvkTexDesc;

    fn desc2d(w: i32, h: i32, format: i32) -> OvkTexDesc {
        OvkTexDesc { target: 1, width: w, height: h, depth: 1, levels: 1, format, ..OvkTexDesc::default() }
    }

    #[test]
    fn gob_offset_covers_all_512_bytes_once() {
        assert_eq!(tegra_gob_off(0, 0), 0);
        assert_eq!(tegra_gob_off(15, 0), 15);
        assert_eq!(tegra_gob_off(16, 0), 32);
        assert_eq!(tegra_gob_off(32, 0), 256);
        assert_eq!(tegra_gob_off(0, 1), 16);
        assert_eq!(tegra_gob_off(0, 2), 64);
        assert_eq!(tegra_gob_off(48, 7), 496);

        let mut seen = [false; 512];
        for y in 0..8 {
            for x in 0..64 {
                let off = tegra_gob_off(x, y);
                assert!(!seen[off]);
                seen[off] = true;
            }
        }
    }

    #[test]
    fn deswizzle_known_single_gob() {
        let d = desc2d(64, 8, 0x01);
        let geom = tex_level_geom(&d, 0);
        let mut storage = [0u8; 512];
        for (i, b) in storage.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let mut lin = [0u8; 512];
        deswizzle_surface(&storage, &mut lin, &geom, 1);
        assert_eq!(lin[0], storage[0]);
        assert_eq!(lin[16], storage[32]);
        assert_eq!(lin[32], storage[256]);
        assert_eq!(lin[64], storage[16]);
        assert_eq!(lin[2 * 64], storage[64]);
        assert_eq!(lin[7 * 64 + 63], storage[tegra_gob_off(63, 7)]);
    }

    #[test]
    fn round_trip_rgba8_mipmaps_and_bc1_and_3d() {
        // RGBA8 37x29 with 3 mip levels
        let mut d = desc2d(37, 29, 0x25);
        d.levels = 3;
        let lay = tex_calc_layout(&d);
        assert!(lay.size <= 16384);
        let mut storage = [0u8; 16384];
        for lvl in 0..3u32 {
            let g = tex_level_geom(&d, lvl);
            let mut linear_in = [0u8; 8192];
            for (i, b) in linear_in[..g.linear_bytes].iter_mut().enumerate() {
                *b = ((i * 7 + (lvl as usize) * 31) & 0xFF) as u8;
            }
            swizzle_surface(&linear_in[..g.linear_bytes], &mut storage[..lay.size], &g, 4);
            let mut linear_out = [0u8; 8192];
            deswizzle_surface(&storage[..lay.size], &mut linear_out[..g.linear_bytes], &g, 4);
            assert_eq!(linear_in[..g.linear_bytes], linear_out[..g.linear_bytes], "mip {lvl}");
        }

        // BC1 70x45 (18x12 blocks, 8 bytes/block -> 1728 linear bytes)
        let bc1 = desc2d(70, 45, 0x41);
        let lay_bc1 = tex_calc_layout(&bc1);
        let g_bc1 = tex_level_geom(&bc1, 0);
        assert!(lay_bc1.size <= 8192 && g_bc1.linear_bytes <= 4096);
        let mut bc1_storage = [0u8; 8192];
        let mut bc1_in = [0u8; 4096];
        for (i, b) in bc1_in[..g_bc1.linear_bytes].iter_mut().enumerate() {
            *b = ((i * 11 + 3) & 0xFF) as u8;
        }
        swizzle_surface(&bc1_in[..g_bc1.linear_bytes], &mut bc1_storage[..lay_bc1.size], &g_bc1, 8);
        let mut bc1_out = [0u8; 4096];
        deswizzle_surface(&bc1_storage[..lay_bc1.size], &mut bc1_out[..g_bc1.linear_bytes], &g_bc1, 8);
        assert_eq!(bc1_in[..g_bc1.linear_bytes], bc1_out[..g_bc1.linear_bytes]);

        // 3D R8 16x16x9
        let mut d3 = desc2d(16, 16, 0x01);
        d3.target = 2;
        d3.depth = 9;
        let lay3 = tex_calc_layout(&d3);
        let g3 = tex_level_geom(&d3, 0);
        assert!(lay3.size <= 16384 && g3.linear_bytes == 16 * 16 * 9);
        let mut st3 = [0u8; 16384];
        let mut in3 = [0u8; 16 * 16 * 9];
        for (i, b) in in3.iter_mut().enumerate() {
            *b = ((i * 13 + 5) & 0xFF) as u8;
        }
        swizzle_surface(&in3, &mut st3[..lay3.size], &g3, 1);
        let mut out3 = [0u8; 16 * 16 * 9];
        deswizzle_surface(&st3[..lay3.size], &mut out3, &g3, 1);
        assert_eq!(in3, out3);

        // ASTC 4x4 sRGB (0x87) 20x12 (5x3 blocks * 16B = 240 linear bytes) & BGRA8 (0x9A) 2DArray
        let astc = desc2d(20, 12, 0x87);
        let lay_a = tex_calc_layout(&astc);
        let g_a = tex_level_geom(&astc, 0);
        assert_eq!((g_a.row_bytes, g_a.rows, g_a.linear_bytes), (80, 3, 240));
        let mut st_a = [0u8; 4096];
        let mut in_a = [0u8; 240];
        for (i, b) in in_a.iter_mut().enumerate() {
            *b = ((i * 19 + 1) & 0xFF) as u8;
        }
        swizzle_surface(&in_a, &mut st_a[..lay_a.size], &g_a, 16);
        let mut out_a = [0u8; 240];
        deswizzle_surface(&st_a[..lay_a.size], &mut out_a, &g_a, 16);
        assert_eq!(in_a, out_a);
    }

    #[test]
    fn truncated_buffers_and_bad_geometry_do_not_panic() {
        let d = desc2d(64, 8, 0x01);
        let mut geom = tex_level_geom(&d, 0);
        let src = [0xAAu8; 512];
        let mut small_dst = [0u8; 10];
        deswizzle_surface(&src, &mut small_dst, &geom, 1);
        assert_eq!(small_dst, [0u8; 10]);

        let mut ok_dst = [0u8; 512];
        deswizzle_surface(&src[..100], &mut ok_dst, &geom, 1);
        deswizzle_surface(&src, &mut ok_dst, &geom, 0);

        geom.tile_h = 31;
        deswizzle_surface(&src, &mut ok_dst, &geom, 1);
        geom.tile_h = 0;
        geom.base_offset = usize::MAX - 4;
        deswizzle_surface(&src, &mut ok_dst, &geom, 1);
    }

    #[test]
    fn pitch_aware_level_tegra_round_trip_and_bounds() {
        let d = desc2d(19, 10, 0x25); // RGBA8: row_bytes = 76
        let lay = tex_calc_layout(&d);
        let geom = tex_level_geom(&d, 0);
        assert_eq!(geom.row_bytes, 76);

        let pitch = 128usize; // padded stride > row_bytes
        let lin_len = pitch * (geom.rows as usize) * (geom.slices as usize);
        let mut linear_in = [0xEEu8; 128 * 10];
        for y in 0..geom.rows as usize {
            for x in 0..geom.row_bytes as usize {
                linear_in[y * pitch + x] = ((y * 37 + x * 5) & 0xFF) as u8;
            }
        }
        let mut storage = [0u8; 8192];
        assert!(swizzle_level_tegra(&geom, &linear_in[..lin_len], pitch, &mut storage[..lay.size]));

        let mut linear_out = [0xAAu8; 128 * 10];
        assert!(deswizzle_level_tegra(&geom, &storage[..lay.size], &mut linear_out[..lin_len], pitch));
        for y in 0..geom.rows as usize {
            let row0 = y * pitch;
            let row1 = row0 + geom.row_bytes as usize;
            assert_eq!(linear_out[row0..row1], linear_in[row0..row1]);
            // Padding bytes in dst remain untouched.
            assert!(linear_out[row1..row0 + pitch].iter().all(|&b| b == 0xAA));
        }

        // Reject pitch < row_bytes and truncated buffers cleanly.
        assert!(!swizzle_level_tegra(&geom, &linear_in[..lin_len], (geom.row_bytes - 4) as usize, &mut storage));
        assert!(!deswizzle_level_tegra(&geom, &storage[..lay.size], &mut linear_out[..lin_len - 1], pitch));
        assert!(!deswizzle_level_tegra(&geom, &storage[..100], &mut linear_out[..lin_len], pitch));
    }

    #[test]
    fn a_region_changes_only_its_own_bytes() {
        // RGBA8 37x29: texels (5, 3) to (5 + 9, 3 + 7).
        let d = desc2d(37, 29, 0x25);
        let lay = tex_calc_layout(&d);
        let g = tex_level_geom(&d, 0);
        let fi = crate::format::nvn_format_info(d.format);
        let mut linear = vec![0u8; g.linear_bytes];
        for (i, b) in linear.iter_mut().enumerate() {
            *b = (i * 13 + 5) as u8;
        }
        let mut storage = vec![0u8; lay.size];
        assert!(swizzle_level_tegra(&g, &linear, g.row_bytes as usize, &mut storage));

        let region = LevelRegion::from_texels(&g, &fi, [5, 3, 0], [9, 7, 1]).unwrap();
        assert_eq!(region, LevelRegion { x: 20, y: 3, z: 0, bytes: 36, rows: 7, slices: 1 });
        // The source has rows of 40 bytes (4 bytes of padding) and a short last row.
        let pitch = 40usize;
        let need = region.linear_len(pitch, pitch * 7).unwrap();
        assert_eq!(need, 6 * 40 + 36);
        let src: Vec<u8> = (0..need).map(|i| 0x80 | (i as u8 & 0x7f)).collect();
        assert!(swizzle_region_tegra(&g, &region, &src, pitch, pitch * 7, &mut storage));

        for y in 0..7usize {
            let at = (3 + y) * g.row_bytes as usize + 20;
            linear[at..at + 36].copy_from_slice(&src[y * pitch..y * pitch + 36]);
        }
        let mut back = vec![0u8; g.linear_bytes];
        assert!(deswizzle_level_tegra(&g, &storage, &mut back, g.row_bytes as usize));
        assert_eq!(back, linear);
    }

    #[test]
    fn the_whole_level_as_a_region_gives_the_same_storage() {
        let mut d3 = desc2d(16, 16, 0x01);
        d3.target = 2;
        d3.depth = 9;
        let lay = tex_calc_layout(&d3);
        let g = tex_level_geom(&d3, 0);
        let linear: Vec<u8> = (0..g.linear_bytes).map(|i| (i * 7 + 1) as u8).collect();
        let mut by_level = vec![0u8; lay.size];
        let mut by_region = vec![0u8; lay.size];
        assert!(swizzle_level_tegra(&g, &linear, 16, &mut by_level));
        let whole = LevelRegion::whole(&g);
        assert!(swizzle_region_tegra(&g, &whole, &linear, 16, 16 * 16, &mut by_region));
        assert_eq!(by_level, by_region);
    }

    #[test]
    fn a_region_of_blocks_and_regions_that_do_not_fit() {
        // BC1 70x45: 18x12 blocks of 8 bytes.
        let bc1 = desc2d(70, 45, 0x41);
        let g = tex_level_geom(&bc1, 0);
        let fi = crate::format::nvn_format_info(bc1.format);
        let region = LevelRegion::from_texels(&g, &fi, [8, 4, 0], [10, 6, 1]).unwrap();
        assert_eq!(region, LevelRegion { x: 16, y: 1, z: 0, bytes: 24, rows: 2, slices: 1 });
        // Not at a block, past the right edge, a second slice of a 2D texture, a negative origin.
        assert_eq!(LevelRegion::from_texels(&g, &fi, [2, 4, 0], [4, 4, 1]), None);
        assert_eq!(LevelRegion::from_texels(&g, &fi, [68, 0, 0], [4, 4, 1]), None);
        assert_eq!(LevelRegion::from_texels(&g, &fi, [0, 0, 1], [4, 4, 1]), None);
        assert_eq!(LevelRegion::from_texels(&g, &fi, [-4, 0, 0], [4, 4, 1]), None);

        let lay = tex_calc_layout(&bc1);
        let mut storage = vec![0u8; lay.size];
        let src = vec![1u8; 48];
        // A source that is too short, and a pitch below the bytes of a row.
        assert!(!swizzle_region_tegra(&g, &region, &src[..47], 24, 48, &mut storage));
        assert!(!swizzle_region_tegra(&g, &region, &src, 16, 48, &mut storage));
        assert!(storage.iter().all(|&b| b == 0));
        assert!(swizzle_region_tegra(&g, &region, &src, 24, 48, &mut storage));
        assert_eq!(storage.iter().filter(|&&b| b == 1).count(), 48);
    }

    #[test]
    fn a_block_region_is_packed_from_its_blocks_only() {
        // Pokémon Brilliant Diamond ended inside nvnTextureWriteTexelsStrided (run 2026-12-09-bdsp13): the upload
        // read width x bytes-per-block per row and height rows, 16 times the bytes of a 4x4-block format.
        let bc1 = desc2d(70, 45, 0x41);
        let g = tex_level_geom(&bc1, 0);
        let fi = crate::format::nvn_format_info(bc1.format);
        let region = LevelRegion::from_texels(&g, &fi, [8, 4, 0], [10, 6, 1]).unwrap();
        assert_eq!(region.packed_len(), Some(48));
        // Rows of 40 bytes: the source ends with the last byte of the region.
        let src: [u8; 64] = core::array::from_fn(|i| i as u8);
        assert_eq!(region.linear_len(40, 0), Some(64));
        let mut dst = [0u8; 48];
        assert!(pack_region(&region, &src, 40, 0, &mut dst));
        assert_eq!(&dst[..24], &src[..24]);
        assert_eq!(&dst[24..], &src[40..64]);
        assert!(!pack_region(&region, &src[..63], 40, 0, &mut dst));
        assert!(!pack_region(&region, &src, 16, 0, &mut dst));
        // Two slices with a gap between them.
        let r3 = LevelRegion { x: 0, y: 0, z: 0, bytes: 2, rows: 2, slices: 2 };
        let src3 = [1u8, 2, 0, 3, 4, 0, 0, 0, 5, 6, 0, 7, 8];
        let mut dst3 = [0u8; 8];
        assert!(pack_region(&r3, &src3, 3, 8, &mut dst3));
        assert_eq!(dst3, [1, 2, 3, 4, 5, 6, 7, 8]);
    }
}
