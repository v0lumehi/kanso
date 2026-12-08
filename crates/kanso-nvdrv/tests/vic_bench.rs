//! Host benchmarks for VIC (ignored by default; run with `--release --test vic_bench -- --ignored --nocapture`).

mod vic_common;

use std::hint::black_box;
use std::time::Instant;

use kanso_nvdrv::engine::FrameStore;
use kanso_nvdrv::video::DecodedFrame;
use kanso_nvdrv::vic::config::fmt;
use kanso_nvdrv::vic::Vic;
use vic_common::*;

const CFG: u64 = 0x1000;
const IN_Y: u64 = 0x10_0000;
const IN_UV: u64 = 0x40_0000;
const OUT_Y: u64 = 0x80_0000;
const OUT_UV: u64 = 0x120_0000;
const MEM_SIZE: usize = 32 << 20;

fn make_frame_1080p() -> FrameStore {
    let (w, h) = (1920usize, 1080usize);
    let mut luma = vec![0u8; w * h];
    for y in 0..h {
        let row = &mut luma[y * w..(y + 1) * w];
        for (x, p) in row.iter_mut().enumerate() {
            *p = 16 + ((x.wrapping_mul(7).wrapping_add(y.wrapping_mul(13))) % 220) as u8;
        }
    }
    let (cw, ch) = (w / 2, h / 2);
    let mut cb = vec![0u8; cw * ch];
    let mut cr = vec![0u8; cw * ch];
    for y in 0..ch {
        for x in 0..cw {
            let idx = y * cw + x;
            cb[idx] = 16 + ((x.wrapping_mul(11).wrapping_add(y.wrapping_mul(5))) % 225) as u8;
            cr[idx] = 16 + ((x.wrapping_mul(3).wrapping_add(y.wrapping_mul(17))) % 225) as u8;
        }
    }
    let mut frames = FrameStore::new();
    frames.insert(
        IN_Y,
        DecodedFrame {
            width: w as u32,
            height: h as u32,
            luma,
            luma_stride: w as u32,
            cb,
            cr,
            uv: Vec::new(),
            chroma_stride: cw as u32,
        },
    );
    frames
}

fn fnv1a_sample(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn run_bench(name: &str, cfg_bytes: &[u8], out_planes: [u64; 3], check_range: std::ops::Range<usize>) {
    let mut mem = Mem::new(MEM_SIZE);
    mem.bytes[CFG as usize..CFG as usize + cfg_bytes.len()].copy_from_slice(cfg_bytes);
    let mut frames = make_frame_1080p();
    let mut vic = Vic::default();

    for _ in 0..5 {
        run(&mut vic, &mut mem, &mut frames, CFG, [IN_Y, IN_UV, 0], out_planes);
    }

    let iters = 50usize;
    let mut min_ns = u128::MAX;
    let start_all = Instant::now();
    for _ in 0..iters {
        let t0 = Instant::now();
        run(&mut vic, &mut mem, &mut frames, CFG, [IN_Y, IN_UV, 0], out_planes);
        min_ns = min_ns.min(t0.elapsed().as_nanos());
    }
    let total_ns = start_all.elapsed().as_nanos();
    let avg_ms = (total_ns as f64 / iters as f64) / 1_000_000.0;
    let min_ms = min_ns as f64 / 1_000_000.0;
    let hash = black_box(fnv1a_sample(&mem.bytes[check_range]));
    println!("{name}: avg = {avg_ms:.3} ms/frame, min = {min_ms:.3} ms/frame (iters={iters}, hash={hash:#018x})");
}

#[test]
#[ignore]
fn bench_nv12_1080_to_1088_pitch() {
    let mut c = Cfg::new();
    c.out(fmt::Y8_V8U8_N420, 1920, 1088, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 1920, 1088, 1920, 1, 1, 1920, 1088);
    run_bench(
        "nv12_1080_to_1088_pitch",
        &c.0,
        [OUT_Y, OUT_UV, 0],
        OUT_Y as usize..(OUT_UV as usize + 2048 * 544),
    );
}

#[test]
#[ignore]
fn bench_nv12_1080_to_1080_pitch() {
    let mut c = Cfg::new();
    c.out(fmt::Y8_V8U8_N420, 1920, 1080, 0, 0);
    c.slot(fmt::Y8_V8U8_N420, 1920, 1080, 1920, 1, 1, 1920, 1080);
    run_bench(
        "nv12_1080_to_1080_pitch",
        &c.0,
        [OUT_Y, OUT_UV, 0],
        OUT_Y as usize..(OUT_UV as usize + 2048 * 540),
    );
}

#[test]
#[ignore]
fn bench_rgba_1080_to_1088_bl_matrix() {
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 1920, 1088, 1, 1);
    c.slot(fmt::Y8_V8U8_N420, 1920, 1088, 1920, 1, 1, 1920, 1088);
    let m = slot_base(0) + 96;
    let mask20 = |v: i32| (v as u32 as u64) & 0xF_FFFF;
    put(&mut c.0, m, 60, 4, 0);
    put(&mut c.0, m, 0, 20, mask20(298));
    put(&mut c.0, m, 64, 20, mask20(0));
    put(&mut c.0, m, 128, 20, mask20(459));
    put(&mut c.0, m, 192, 20, mask20(-254_000));
    put(&mut c.0, m, 20, 20, mask20(298));
    put(&mut c.0, m, 84, 20, mask20(-55));
    put(&mut c.0, m, 148, 20, mask20(-136));
    put(&mut c.0, m, 212, 20, mask20(78_640));
    put(&mut c.0, m, 40, 20, mask20(298));
    put(&mut c.0, m, 104, 20, mask20(541));
    put(&mut c.0, m, 168, 20, mask20(0));
    put(&mut c.0, m, 232, 20, mask20(-284_000));
    put(&mut c.0, m, 127, 1, 1);
    run_bench(
        "rgba_1080_to_1088_bl_matrix",
        &c.0,
        [OUT_Y, 0, 0],
        OUT_Y as usize..(OUT_Y as usize + 1920 * 4 * 1088),
    );
}
