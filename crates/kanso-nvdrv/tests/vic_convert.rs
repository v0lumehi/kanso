//! Register writes to output pixels.

mod vic_common;

use kanso_nvdrv::engine::FrameStore;
use kanso_nvdrv::surface::{block_linear_offset, write_plane, Layout};
use kanso_nvdrv::video::DecodedFrame;
use kanso_nvdrv::vic::config::fmt;
use kanso_nvdrv::vic::convert::{yuv_to_rgb, ColorSpace};
use kanso_nvdrv::vic::Vic;
use vic_common::*;

const CFG: u64 = 0x1000;
const IN_Y: u64 = 0x10000;
const IN_UV: u64 = 0x20000;
const OUT: u64 = 0x40000;

/// 2x2 picture: white, black / red, (Y 128, U 128, V 128 = grey). One chroma sample per 2x2 would mix them,
/// so use a 4x2 picture with two chroma samples.
fn nv12_input(mem: &mut Mem) {
    // Y: white white | red red  (row 0), black black | red red (row 1)
    mem.bytes[IN_Y as usize..IN_Y as usize + 4].copy_from_slice(&[235, 235, 81, 81]);
    mem.bytes[IN_Y as usize + 256..IN_Y as usize + 260].copy_from_slice(&[16, 16, 81, 81]);
    // Chroma: pair 0 neutral, pair 1 red (U 90, V 240).
    mem.bytes[IN_UV as usize..IN_UV as usize + 4].copy_from_slice(&[128, 128, 90, 240]);
}

fn px(mem: &Mem, off: usize) -> [u8; 4] {
    [mem.bytes[off], mem.bytes[off + 1], mem.bytes[off + 2], mem.bytes[off + 3]]
}

#[test]
fn nv12_pitch_to_a8b8g8r8() {
    let mut mem = Mem::new(1 << 20);
    nv12_input(&mut mem);
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 4, 2, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 4, 2, 4, 0, 0, 4, 2);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    let mut vic = Vic::default();
    run(&mut vic, &mut mem, &mut FrameStore::new(), CFG, [IN_Y, IN_UV, 0], [OUT, 0, 0]);
    let o = OUT as usize;
    assert_eq!(px(&mem, o), [255, 255, 255, 255]);
    assert_eq!(px(&mem, o + 4), [255, 255, 255, 255]);
    assert_eq!(px(&mem, o + 8), [255, 0, 0, 255]);
    assert_eq!(px(&mem, o + 12), [255, 0, 0, 255]);
    assert_eq!(px(&mem, o + 256), [0, 0, 0, 255]);
    assert_eq!(px(&mem, o + 256 + 8), [255, 0, 0, 255]);
}

#[test]
fn a8r8g8b8_swaps_red_and_blue() {
    let mut mem = Mem::new(1 << 20);
    nv12_input(&mut mem);
    let mut c = Cfg::new();
    c.out(fmt::A8R8G8B8, 4, 2, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 4, 2, 4, 0, 0, 4, 2);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    run(&mut Vic::default(), &mut mem, &mut FrameStore::new(), CFG, [IN_Y, IN_UV, 0], [OUT, 0, 0]);
    assert_eq!(px(&mem, OUT as usize + 8), [0, 0, 255, 255]);
}

#[test]
fn frame_store_input_and_block_linear_output() {
    let mut mem = Mem::new(1 << 20);
    let mut frames = FrameStore::new();
    // 4x2 frame, same content as above.
    frames.insert(
        IN_Y,
        DecodedFrame {
            width: 4,
            height: 2,
            luma: vec![235, 235, 81, 81, 16, 16, 81, 81],
            luma_stride: 4,
            cb: vec![128, 90],
            cr: vec![128, 240],
            uv: Vec::new(),
            chroma_stride: 2,
        },
    );
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 4, 2, 1, 1);
    c.slot(fmt::Y8_V8U8_N420, 4, 2, 4, 0, 0, 4, 2);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    run(&mut Vic::default(), &mut mem, &mut frames, CFG, [IN_Y, IN_UV, 0], [OUT, 0, 0]);
    // Pixel (2, 0) is red; in block-linear memory (16 bytes wide row, block height 2).
    let off = OUT as usize + block_linear_offset(2 * 4, 0, 16, 2);
    assert_eq!(px(&mem, off), [255, 0, 0, 255]);
    let off = OUT as usize + block_linear_offset(0, 1, 16, 2);
    assert_eq!(px(&mem, off), [0, 0, 0, 255]);
}

#[test]
fn block_linear_input_nv12() {
    let mut mem = Mem::new(1 << 20);
    let luma: Vec<u8> = (0..16 * 8).map(|i| 16 + (i % 200) as u8).collect();
    let chroma = vec![128u8; 16 * 4];
    assert!(write_plane(&mut mem, IN_Y, 16, 8, Layout::BlockLinear { block_height: 2 }, &luma));
    assert!(write_plane(&mut mem, IN_UV, 16, 4, Layout::BlockLinear { block_height: 2 }, &chroma));
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 16, 8, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 16, 8, 16, 1, 1, 16, 8);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    run(&mut Vic::default(), &mut mem, &mut FrameStore::new(), CFG, [IN_Y, IN_UV, 0], [OUT, 0, 0]);
    for (x, y) in [(0usize, 0usize), (5, 3), (15, 7)] {
        let g = yuv_to_rgb(luma[y * 16 + x], 128, 128, ColorSpace::Bt601);
        assert_eq!(px(&mem, OUT as usize + y * 256 + x * 4), [g[0], g[1], g[2], 255], "{x},{y}");
    }
}

#[test]
fn hd_pictures_use_bt709() {
    // Red-ish sample: BT.709 and BT.601 differ.
    let a = yuv_to_rgb(100, 90, 200, ColorSpace::Bt601);
    let b = yuv_to_rgb(100, 90, 200, ColorSpace::Bt709);
    assert_ne!(a, b);
    // 709: Y 63, U 102, V 240 -> about (255, 0, 0)
    let r = yuv_to_rgb(63, 102, 240, ColorSpace::Bt709);
    assert_eq!(r, [255, 1, 0]);
    // A 1280x720 frame from the store goes through BT.709.
    let mut mem = Mem::new(1 << 20);
    let mut frames = FrameStore::new();
    let (w, h) = (1280usize, 720usize);
    frames.insert(
        IN_Y,
        DecodedFrame {
            width: w as u32,
            height: h as u32,
            luma: vec![63; w * h],
            luma_stride: w as u32,
            cb: vec![102; w / 2 * h / 2],
            cr: vec![240; w / 2 * h / 2],
            uv: Vec::new(),
            chroma_stride: (w / 2) as u32,
        },
    );
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 2, 2, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 1280, 720, 1280, 0, 0, 2, 2);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    run(&mut Vic::default(), &mut mem, &mut frames, CFG, [IN_Y, IN_UV, 0], [OUT, 0, 0]);
    assert_eq!(px(&mem, OUT as usize), [255, 1, 0, 255]);
}

#[test]
fn slot_matrix_is_honoured() {
    let mut mem = Mem::new(1 << 20);
    nv12_input(&mut mem);
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 4, 2, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 4, 2, 4, 0, 0, 4, 2);
    // Matrix: R = G = B = Y (coefficient 1.0 = 1 << (shift + 8) with shift 0 -> 256), enabled.
    let m = slot_base(0) + 96;
    put(&mut c.0, m, 60, 4, 0);
    put(&mut c.0, m, 0, 20, 256); // coeff00
    put(&mut c.0, m, 20, 20, 256); // coeff10
    put(&mut c.0, m, 40, 20, 256); // coeff20
    put(&mut c.0, m, 127, 1, 1);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    run(&mut Vic::default(), &mut mem, &mut FrameStore::new(), CFG, [IN_Y, IN_UV, 0], [OUT, 0, 0]);
    assert_eq!(px(&mem, OUT as usize), [235, 235, 235, 255]);
    assert_eq!(px(&mem, OUT as usize + 256), [16, 16, 16, 255]);
}

#[test]
fn trace_dumps_config_and_logs() {
    let mut mem = Mem::new(1 << 20);
    mem.trace = true;
    nv12_input(&mut mem);
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 4, 2, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 4, 2, 4, 0, 0, 4, 2);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    run(&mut Vic::default(), &mut mem, &mut FrameStore::new(), CFG, [IN_Y, IN_UV, 0], [OUT, 0, 0]);
    assert_eq!(mem.dumps.len(), 1);
    assert_eq!(mem.dumps[0].0, "vic_0001_config.bin");
    assert_eq!(mem.dumps[0].1, c.0);
    assert!(mem.logs.iter().any(|l| l.contains("BT.601")), "{:?}", mem.logs);
}

#[test]
fn nv12_output() {
    let mut mem = Mem::new(1 << 20);
    nv12_input(&mut mem);
    let mut c = Cfg::new();
    c.out(fmt::Y8_V8U8_N420, 4, 2, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 4, 2, 4, 0, 0, 4, 2);
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    run(&mut Vic::default(), &mut mem, &mut FrameStore::new(), CFG, [IN_Y, IN_UV, 0], [OUT, OUT + 0x1000, 0]);
    assert_eq!(&mem.bytes[OUT as usize..OUT as usize + 4], &[235, 235, 81, 81]);
    assert_eq!(&mem.bytes[OUT as usize + 0x1000..OUT as usize + 0x1004], &[128, 128, 90, 240]);
}

/// Super Mario Galaxy decodes about 9 frames ahead of the conversion by VIC, each into a surface of its own
/// (run mario20, 2026-12-08). The frame of the first surface must still be in the store when VIC asks for it;
/// with a store of 8 frames it was gone, VIC read the empty surface and the video was green.
#[test]
fn a_frame_stays_in_the_store_while_the_player_decodes_ahead() {
    use kanso_nvdrv::engine::FrameStore;
    use kanso_nvdrv::video::DecodedFrame;
    let frame = |v: u8| DecodedFrame {
        width: 2,
        height: 2,
        luma: vec![v; 4],
        luma_stride: 2,
        cb: vec![v],
        cr: vec![v],
        uv: Vec::new(),
        chroma_stride: 1,
    };
    let mut store = FrameStore::new();
    // Surface addresses as in the run: 0x104180 first, then one new surface per frame.
    assert!(store.insert(0x104180 << 8, frame(1)).is_none());
    for k in 0..12u64 {
        store.insert((0x107260 + k * 0x30e0) << 8, frame(2));
    }
    let f = store.get(0x104180 << 8).expect("the first frame is still in the store");
    assert_eq!(f.luma[0], 1);
    let old = store.insert(0x104180 << 8, frame(9)).expect("replacing surface returns old frame");
    assert_eq!(old.luma[0], 1);
}
