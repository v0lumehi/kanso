//! A level that is larger than the staging buffer's share for one frame is uploaded in bands of rows.
//!
//! The case that showed the fault: Celeste's Gui atlas, 4096x4096 RGBA8 (64 MiB in one level), with a
//! share of 40 MiB for one frame. The upload gave up and the texture stayed empty.

use kanso_abi::{OvkLevelGeom, OvkTexDesc};
use kanso_nvn::bands::{
    band_budget, band_len, band_rows, band_texel_rows, deswizzle_band_tegra, level_bands,
    linear_band_range, needs_bands,
};
use kanso_nvn::format::nvn_format_info;
use kanso_nvn::layout::{tex_calc_layout, tex_level_geom_layer};
use kanso_nvn::swizzle::deswizzle_level_tegra;

const RGBA8: i32 = 0x25;
const BC1: i32 = 0x42;
const MIB: usize = 1024 * 1024;

fn desc(target: i32, w: i32, h: i32, d: i32, levels: i32, format: i32) -> OvkTexDesc {
    OvkTexDesc {
        target,
        width: w,
        height: h,
        depth: d,
        levels,
        format,
        ..OvkTexDesc::default()
    }
}

fn geom_of(d: &OvkTexDesc, mip: u32) -> OvkLevelGeom {
    tex_level_geom_layer(d, mip, 0).expect("the level has a geometry")
}

/// Storage with a different byte at each position, so a row in the wrong place shows.
fn storage_of(d: &OvkTexDesc) -> Vec<u8> {
    let size = tex_calc_layout(d).size;
    (0..size).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect()
}

/// The whole level through the bands, with `budget` bytes for one band.
fn level_through_bands(geom: &OvkLevelGeom, storage: &[u8], budget: usize) -> Vec<u8> {
    let pitch = geom.row_bytes as usize;
    let mut out = Vec::new();
    for band in level_bands(geom, pitch, budget).expect("one row goes into the budget") {
        let n = band_len(&band, pitch).expect("length");
        assert!(n <= budget, "a band of {n} bytes is larger than the budget of {budget}");
        let mut part = vec![0u8; n];
        assert!(deswizzle_band_tegra(geom, &band, storage, &mut part, pitch));
        out.extend_from_slice(&part);
    }
    out
}

#[test]
fn the_gui_atlas_of_celeste_goes_through_a_share_that_is_smaller_than_its_level() {
    let d = desc(1, 4096, 4096, 1, 1, RGBA8);
    let geom = geom_of(&d, 0);
    let pitch = geom.row_bytes as usize;
    let level = pitch * geom.rows as usize;
    let share = 80 * MIB / 2;
    assert_eq!(level, 64 * MIB);
    assert!(needs_bands(level, share), "the level does not go into the share in one piece");
    assert!(!needs_bands(share, share));

    // The bands take each row one time, in order, and each band goes into the share.
    let budget = band_budget(share);
    assert_eq!(budget, 8 * MIB);
    assert_eq!(band_budget(3 * MIB + 100), 3 * MIB);
    let mut next_row = 0u32;
    let mut bands = 0usize;
    for band in level_bands(&geom, pitch, budget).expect("bands") {
        assert_eq!((band.x, band.bytes, band.z, band.slices), (0, geom.row_bytes, 0, 1));
        assert_eq!(band.y, next_row);
        assert!(band_len(&band, pitch).expect("length") <= budget);
        next_row += band.rows;
        bands += 1;
    }
    assert_eq!(next_row, geom.rows);
    assert_eq!(bands, 8);
}

#[test]
fn the_bands_give_the_same_bytes_as_the_whole_level() {
    let cases = [
        desc(1, 260, 200, 1, 1, RGBA8),
        desc(1, 1024, 512, 1, 3, RGBA8),
        desc(1, 512, 300, 1, 1, BC1),
        desc(2, 64, 48, 5, 1, RGBA8),
    ];
    for d in cases {
        let storage = storage_of(&d);
        for mip in 0..d.levels as u32 {
            let geom = geom_of(&d, mip);
            let pitch = geom.row_bytes as usize;
            let slices = geom.slices.max(1) as usize;
            let mut whole = vec![0u8; pitch * geom.rows as usize * slices];
            assert!(deswizzle_level_tegra(&geom, &storage, &mut whole, pitch));
            for budget in [pitch, pitch * 7, pitch * 64, whole.len(), whole.len() * 2] {
                assert_eq!(
                    level_through_bands(&geom, &storage, budget),
                    whole,
                    "{}x{}x{} fmt 0x{:x} mip {mip} budget {budget}",
                    d.width,
                    d.height,
                    d.depth,
                    d.format
                );
            }
        }
    }
}

#[test]
fn a_budget_smaller_than_one_row_gives_no_bands() {
    let geom = geom_of(&desc(1, 4096, 4096, 1, 1, RGBA8), 0);
    let pitch = geom.row_bytes as usize;
    assert_eq!(band_rows(&geom, pitch, pitch - 1), None);
    assert!(level_bands(&geom, pitch, 0).is_none());
    assert_eq!(band_rows(&geom, pitch, pitch), Some(1));
    assert_eq!(band_rows(&geom, pitch, usize::MAX), Some(geom.rows));
}

#[test]
fn a_band_of_a_compressed_level_is_given_in_texel_rows() {
    // 300 texel rows of BC1 are 75 rows of blocks; 302 rows are 76, and the last block has 2 rows.
    let fi = nvn_format_info(BC1);
    let block_h = u32::from(fi.block_h);
    for (height, last_rows) in [(300, 4 * 11), (302, 4 * 11 + 2)] {
        let geom = geom_of(&desc(1, 512, height, 1, 1, BC1), 0);
        let pitch = geom.row_bytes as usize;
        let bands: Vec<_> = level_bands(&geom, pitch, pitch * 32).expect("bands").collect();
        let first = band_texel_rows(&bands[0], block_h, geom.height);
        let last = band_texel_rows(&bands[bands.len() - 1], block_h, geom.height);
        assert_eq!(first, (0, 128));
        assert_eq!(last, (256, last_rows));
        assert_eq!(last.0 + last.1, geom.height);
    }
}

#[test]
fn a_band_of_a_linear_level_is_a_run_of_its_rows() {
    let geom = geom_of(&desc(2, 64, 48, 5, 1, RGBA8), 0);
    let pitch = geom.row_bytes as usize;
    let bands: Vec<_> = level_bands(&geom, pitch, pitch * 20).expect("bands").collect();
    // 48 rows in bands of 20, 20 and 8, for each of the 5 slices.
    assert_eq!(bands.len(), 15);
    let rel = OvkLevelGeom { base_offset: 0, ..geom };
    let mut next = 0usize;
    for band in &bands {
        let r = linear_band_range(&rel, band, pitch).expect("range");
        assert_eq!(r.start, next);
        next = r.end;
    }
    assert_eq!(next, pitch * 48 * 5);
}

#[test]
fn a_band_that_is_not_in_the_level_is_refused() {
    let d = desc(1, 260, 200, 1, 1, RGBA8);
    let geom = geom_of(&d, 0);
    let storage = storage_of(&d);
    let pitch = geom.row_bytes as usize;
    let mut band = level_bands(&geom, pitch, pitch * 8).expect("bands").next().expect("one band");
    let mut out = vec![0u8; pitch * 8];
    assert!(!deswizzle_band_tegra(&geom, &band, &storage, &mut out[..pitch * 8 - 1], pitch));
    assert!(!deswizzle_band_tegra(&geom, &band, &storage[..64], &mut out, pitch));
    band.y = geom.rows - 4;
    assert!(!deswizzle_band_tegra(&geom, &band, &storage, &mut out, pitch));
    band.y = 0;
    band.bytes -= 4;
    assert!(!deswizzle_band_tegra(&geom, &band, &storage, &mut out, pitch));
}
