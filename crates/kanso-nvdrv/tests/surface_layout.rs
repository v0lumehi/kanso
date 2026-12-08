//! Block-linear addressing and plane round trips, checked against hand-computed offsets.

mod vic_common;

use kanso_nvdrv::surface::*;
use vic_common::Mem;

#[test]
fn gob_offsets_by_hand() {
    assert_eq!(gob_offset(0, 0), 0);
    assert_eq!(gob_offset(15, 0), 15);
    assert_eq!(gob_offset(16, 0), 32);
    assert_eq!(gob_offset(32, 0), 256);
    assert_eq!(gob_offset(0, 1), 16);
    assert_eq!(gob_offset(0, 2), 64);
    assert_eq!(gob_offset(17, 3), 64 + 32 + 16 + 1);
    assert_eq!(gob_offset(33, 1), 256 + 16 + 1);
    assert_eq!(gob_offset(63, 7), 256 + 192 + 32 + 16 + 15);
}

#[test]
fn gob_offsets_are_a_permutation() {
    let mut seen = [false; GOB_SIZE];
    for y in 0..8 {
        for x in 0..64 {
            let o = gob_offset(x, y);
            assert!(!seen[o]);
            seen[o] = true;
        }
    }
}

#[test]
fn block_linear_offsets_by_hand() {
    // 128 bytes per row: two GOBs across; blocks of two GOBs (1024 bytes).
    assert_eq!(block_linear_offset(0, 0, 128, 2), 0);
    assert_eq!(block_linear_offset(64, 0, 128, 2), 1024);
    assert_eq!(block_linear_offset(0, 8, 128, 2), 512);
    assert_eq!(block_linear_offset(0, 16, 128, 2), 2048);
    assert_eq!(block_linear_offset(17, 3, 128, 2), 113);
    assert_eq!(block_linear_offset(70, 9, 128, 2), 1024 + 512 + gob_offset(6, 1));
    assert_eq!(block_linear_size(128, 17, 2), 2 * 2 * 1024);
    assert_eq!(block_linear_size(65, 8, 1), 2 * 512);
}

fn pattern(w: usize, h: usize) -> Vec<u8> {
    (0..w * h).map(|i| (i * 7 + i / 13) as u8).collect()
}

#[test]
fn block_linear_round_trip() {
    for &(w, h, bh) in &[(64usize, 8usize, 1u32), (100, 21, 2), (200, 70, 4), (16, 3, 16), (4, 1, 1)] {
        let mut mem = Mem::new(1 << 20);
        let data = pattern(w, h);
        let lay = Layout::BlockLinear { block_height: bh };
        assert!(write_plane(&mut mem, 0x1000, w, h, lay, &data));
        let mut back = Vec::new();
        assert!(read_plane(&mut mem, 0x1000, w, h, lay, &mut back));
        assert_eq!(back, data, "{w}x{h} bh {bh}");
        // The byte (x, y) lies where the formula says.
        let (x, y) = (w - 1, h - 1);
        assert_eq!(mem.bytes[0x1000 + block_linear_offset(x, y, w, bh as usize)], data[y * w + x]);
    }
}

#[test]
fn pitch_round_trip() {
    let mut mem = Mem::new(1 << 16);
    let data = pattern(10, 5);
    let lay = Layout::Pitch { pitch: 256 };
    assert!(write_plane(&mut mem, 0x100, 10, 5, lay, &data));
    assert_eq!(mem.bytes[0x100 + 256 + 3], data[13]);
    let mut back = Vec::new();
    assert!(read_plane(&mut mem, 0x100, 10, 5, lay, &mut back));
    assert_eq!(back, data);
}

#[test]
fn bad_geometry_is_refused() {
    let mut mem = Mem::new(4096);
    let mut out = Vec::new();
    assert!(!read_plane(&mut mem, 0, 0, 4, Layout::Pitch { pitch: 256 }, &mut out));
    assert!(!read_plane(&mut mem, 0, 100, 4, Layout::Pitch { pitch: 64 }, &mut out));
    assert!(!read_plane(&mut mem, 0, 64, 4, Layout::BlockLinear { block_height: 3 }, &mut out));
    assert!(!read_plane(&mut mem, 0, 64, 4, Layout::BlockLinear { block_height: 1 << 20 }, &mut out));
    assert!(!read_plane(&mut mem, 0, 1 << 20, 1 << 20, Layout::Pitch { pitch: 1 << 20 }, &mut out));
    // Not mapped.
    assert!(!read_plane(&mut mem, 1 << 30, 64, 8, Layout::BlockLinear { block_height: 1 }, &mut out));
    assert!(!write_plane(&mut mem, 1 << 30, 64, 8, Layout::Pitch { pitch: 256 }, &[0; 512]));
    // Data too short.
    assert!(!write_plane(&mut mem, 0, 64, 8, Layout::Pitch { pitch: 256 }, &[0; 10]));
}
