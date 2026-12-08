//! Scaling.

mod vic_common;

use kanso_nvdrv::engine::FrameStore;
use kanso_nvdrv::vic::config::fmt;
use kanso_nvdrv::vic::Vic;
use vic_common::*;

const CFG: u64 = 0x1000;
const IN_Y: u64 = 0x10000;
const OUT: u64 = 0x40000;

/// Input: RGBA 4x4 with red = 0, 85, 170, 255 along x; green = 0, 85, 170, 255 along y.
fn setup(mem: &mut Mem, dw: u32, dh: u32) {
    for y in 0..4usize {
        for x in 0..4usize {
            let o = IN_Y as usize + y * 256 + x * 4;
            mem.bytes[o..o + 4].copy_from_slice(&[(x * 85) as u8, (y * 85) as u8, 0, 255]);
        }
    }
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, dw, dh, 0, 0);
    c.slot(fmt::A8B8G8R8, 4, 4, 4, 0, 0, dw, dh);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    run(&mut Vic::default(), mem, &mut FrameStore::new(), CFG, [IN_Y, 0, 0], [OUT, 0, 0]);
}

fn at(mem: &Mem, x: usize, y: usize) -> [u8; 4] {
    let o = OUT as usize + y * 256 + x * 4;
    [mem.bytes[o], mem.bytes[o + 1], mem.bytes[o + 2], mem.bytes[o + 3]]
}

#[test]
fn one_to_one_is_a_copy() {
    let mut mem = Mem::new(1 << 20);
    setup(&mut mem, 4, 4);
    for y in 0..4 {
        for x in 0..4 {
            assert_eq!(at(&mem, x, y), [(x * 85) as u8, (y * 85) as u8, 0, 255]);
        }
    }
}

#[test]
fn four_by_four_to_eight_by_eight() {
    let mut mem = Mem::new(1 << 20);
    setup(&mut mem, 8, 8);
    // Corners stay exact.
    assert_eq!(at(&mem, 0, 0), [0, 0, 0, 255]);
    assert_eq!(at(&mem, 7, 0), [255, 0, 0, 255]);
    assert_eq!(at(&mem, 0, 7), [0, 255, 0, 255]);
    assert_eq!(at(&mem, 7, 7), [255, 255, 0, 255]);
    // The red channel grows evenly along x (255 / 7 per pixel), the green channel along y.
    for x in 0..8usize {
        let want = x as i32 * 255 / 7;
        let got = at(&mem, x, 3)[0] as i32;
        assert!((got - want).abs() <= 2, "x {x}: {got} vs {want}");
        let got = at(&mem, 3, x)[1] as i32;
        assert!((got - want).abs() <= 2, "y {x}: {got} vs {want}");
    }
}

#[test]
fn downscale_hits_the_corners() {
    let mut mem = Mem::new(1 << 20);
    setup(&mut mem, 2, 2);
    assert_eq!(at(&mem, 0, 0), [0, 0, 0, 255]);
    assert_eq!(at(&mem, 1, 1), [255, 255, 0, 255]);
}
