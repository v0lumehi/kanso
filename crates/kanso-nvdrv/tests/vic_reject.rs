//! Wrong or oversized values: no panic, nothing written outside.

mod vic_common;

use kanso_nvdrv::engine::{Engine, FrameStore};
use kanso_nvdrv::vic::config::{fmt, CONFIG_SIZE};
use kanso_nvdrv::vic::{regs, Vic};
use vic_common::*;

const CFG: u64 = 0x1000;

fn exec(mem: &mut Mem, cfg: &[u8]) {
    mem.bytes[CFG as usize..CFG as usize + cfg.len()].copy_from_slice(cfg);
    run(&mut Vic::default(), mem, &mut FrameStore::new(), CFG, [0x10000, 0x20000, 0], [0x40000, 0x50000, 0]);
}

#[test]
fn oversized_output_is_refused() {
    let mut mem = Mem::new(1 << 20);
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 16384, 16384, 0, 0);
    c.slot(fmt::A8B8G8R8, 4, 4, 4, 0, 0, 4, 4);
    exec(&mut mem, &c.0);
    assert!(mem.bytes[0x40000..].iter().all(|&b| b == 0));
    assert!(!mem.logs.is_empty());
}

#[test]
fn unknown_formats_write_nothing_and_log_once() {
    let mut mem = Mem::new(1 << 20);
    let mut c = Cfg::new();
    c.out(99, 4, 4, 0, 0);
    c.slot(fmt::A8B8G8R8, 4, 4, 4, 0, 0, 4, 4);
    let mut vic = Vic::default();
    mem.bytes[CFG as usize..CFG as usize + c.0.len()].copy_from_slice(&c.0);
    let mut frames = FrameStore::new();
    for _ in 0..3 {
        run(&mut vic, &mut mem, &mut frames, CFG, [0x10000, 0, 0], [0x40000, 0, 0]);
    }
    assert!(mem.bytes[0x40000..].iter().all(|&b| b == 0));
    let once = mem.logs.iter().filter(|l| l.contains("nothing written")).count();
    assert_eq!(once, 1);

    // Unknown input format: the slot is skipped, the background is written.
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 4, 4, 0, 0);
    c.slot(99, 4, 4, 4, 0, 0, 4, 4);
    exec(&mut mem, &c.0);
}

#[test]
fn garbage_config_does_not_panic() {
    let mut seed = 0x1234_5678u32;
    for _ in 0..200 {
        let mut mem = Mem::new(1 << 18);
        let mut raw = vec![0u8; CONFIG_SIZE];
        for b in raw.iter_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (seed >> 24) as u8;
        }
        // Keep the sizes plausible half of the time so that the readers run.
        if seed & 1 == 0 {
            put(&mut raw, 32, 32, 14, 31);
            put(&mut raw, 32, 46, 14, 15);
        }
        let mut vic = Vic::default();
        let mut frames = FrameStore::new();
        mem.bytes[CFG as usize..CFG as usize + raw.len()].copy_from_slice(&raw);
        vic.write_method(regs::SET_CONFIG_STRUCT_OFFSET, (CFG >> 8) as u32, &mut mem, &mut frames);
        vic.write_method(regs::SET_OUTPUT_SURFACE, 0x400, &mut mem, &mut frames);
        vic.write_method(regs::surface_reg(0, 0, 0), 0x100, &mut mem, &mut frames);
        vic.write_method(regs::EXECUTE, 0, &mut mem, &mut frames);
    }
}

#[test]
fn unmapped_addresses_and_odd_methods() {
    let mut mem = Mem::new(1 << 16);
    let mut vic = Vic::default();
    let mut frames = FrameStore::new();
    vic.write_method(u32::MAX, 1, &mut mem, &mut frames);
    vic.write_method(regs::SET_CONFIG_STRUCT_OFFSET, u32::MAX, &mut mem, &mut frames);
    vic.write_method(regs::EXECUTE, 0, &mut mem, &mut frames);
    assert!(!mem.logs.is_empty());

    // Output surface outside memory.
    let mut c = Cfg::new();
    c.out(fmt::A8B8G8R8, 4, 4, 0, 0);
    c.slot(fmt::A8B8G8R8, 4, 4, 4, 0, 0, 4, 4);
    mem.bytes[0x1000..0x1000 + c.0.len()].copy_from_slice(&c.0);
    vic.write_method(regs::SET_CONFIG_STRUCT_OFFSET, 0x10, &mut mem, &mut frames);
    vic.write_method(regs::SET_OUTPUT_SURFACE, 0x00FF_FFFF, &mut mem, &mut frames);
    vic.write_method(regs::EXECUTE, 0, &mut mem, &mut frames);
}
