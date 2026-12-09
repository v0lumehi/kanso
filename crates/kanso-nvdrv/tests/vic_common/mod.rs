//! Shared helpers of the VIC tests: a fake host with byte-array memory and a builder for the config struct.
#![allow(clippy::too_many_arguments)]
#![allow(dead_code)]

use core::fmt;

use kanso_nvdrv::engine::{Engine, EngineHost, FrameStore};
use kanso_nvdrv::vic::config::CONFIG_SIZE;
use kanso_nvdrv::vic::regs;
use kanso_nvdrv::vic::Vic;
use kanso_nvdrv::video::{Codec, DecodeError, DecodedFrame};

pub struct Mem {
    pub bytes: Vec<u8>,
    pub logs: Vec<String>,
    pub dumps: Vec<(String, Vec<u8>)>,
    pub trace: bool,
}

impl Mem {
    pub fn new(size: usize) -> Self {
        Self { bytes: vec![0; size], logs: Vec::new(), dumps: Vec::new(), trace: false }
    }
}

impl EngineHost for Mem {
    fn read(&mut self, iova: u64, out: &mut [u8]) -> bool {
        let s = iova as usize;
        match self.bytes.get(s..s.saturating_add(out.len())) {
            Some(src) => {
                out.copy_from_slice(src);
                true
            }
            None => false,
        }
    }
    fn write(&mut self, iova: u64, data: &[u8]) -> bool {
        let s = iova as usize;
        match self.bytes.get_mut(s..s.saturating_add(data.len())) {
            Some(dst) => {
                dst.copy_from_slice(data);
                true
            }
            None => false,
        }
    }
    fn decode(&mut self, _: Codec, _: &[u8]) -> Result<Option<DecodedFrame>, DecodeError> {
        Err(DecodeError::Unsupported)
    }
    fn log(&mut self, args: fmt::Arguments<'_>) {
        self.logs.push(args.to_string());
    }
    fn trace(&self) -> bool {
        self.trace
    }
    fn dump(&mut self, name: &str, data: &[u8]) {
        self.dumps.push((name.to_string(), data.to_vec()));
    }
}

/// Sets `n` bits at bit `lo` of the sub-struct at byte `base`.
pub fn put(buf: &mut [u8], base: usize, lo: u32, n: u32, value: u64) {
    for i in 0..n {
        let bit = lo + i;
        let idx = base + (bit / 8) as usize;
        let mask = 1u8 << (bit % 8);
        if (value >> i) & 1 != 0 {
            buf[idx] |= mask;
        } else {
            buf[idx] &= !mask;
        }
    }
}

pub const OUT_BASE: usize = 144 - 112; // output surface config at byte 32
pub fn slot_base(i: usize) -> usize {
    144 + i * 176
}

/// A config with slot 0 enabled, a full-picture source rectangle and the given sizes.
pub struct Cfg(pub Vec<u8>);

impl Cfg {
    pub fn new() -> Self {
        Cfg(vec![0; CONFIG_SIZE])
    }
    pub fn out(&mut self, format: u32, w: u32, h: u32, kind: u32, bh: u32) {
        put(&mut self.0, 32, 0, 7, format as u64);
        put(&mut self.0, 32, 11, 4, kind as u64);
        put(&mut self.0, 32, 15, 4, bh as u64);
        put(&mut self.0, 32, 32, 14, (w - 1) as u64);
        put(&mut self.0, 32, 46, 14, (h - 1) as u64);
        put(&mut self.0, 32, 64, 14, (w - 1) as u64);
        put(&mut self.0, 32, 78, 14, (h - 1) as u64);
        put(&mut self.0, 32, 96, 14, 16383);
        put(&mut self.0, 32, 110, 14, 16383);
        for (lo, v) in [(64, 0), (80, w - 1), (96, 0), (112, h - 1)] {
            put(&mut self.0, 16, lo, 14, v as u64);
        }
    }
    /// Slot 0: input of `pw` x `ph` pixels, memory planes `lw` pixels wide, scaled into `dw` x `dh`.
    pub fn slot(&mut self, format: u32, pw: u32, ph: u32, lw: u32, kind: u32, bh: u32, dw: u32, dh: u32) {
        let b = slot_base(0);
        put(&mut self.0, b, 0, 1, 1);
        put(&mut self.0, b, 138, 10, 1023);
        put(&mut self.0, b, 160, 10, 1023);
        put(&mut self.0, b, 170, 1, 1);
        put(&mut self.0, b, 256, 30, 0);
        put(&mut self.0, b, 288, 30, ((pw - 1) as u64) << 16);
        put(&mut self.0, b, 320, 30, 0);
        put(&mut self.0, b, 352, 30, ((ph - 1) as u64) << 16);
        put(&mut self.0, b, 384, 14, 0);
        put(&mut self.0, b, 400, 14, (dw - 1) as u64);
        put(&mut self.0, b, 416, 14, 0);
        put(&mut self.0, b, 432, 14, (dh - 1) as u64);
        let s = b + 64;
        put(&mut self.0, s, 0, 7, format as u64);
        put(&mut self.0, s, 11, 4, kind as u64);
        put(&mut self.0, s, 15, 4, bh as u64);
        put(&mut self.0, s, 32, 14, (pw - 1) as u64);
        put(&mut self.0, s, 46, 14, (ph - 1) as u64);
        put(&mut self.0, s, 64, 14, (lw - 1) as u64);
        put(&mut self.0, s, 78, 14, (ph - 1) as u64);
        put(&mut self.0, s, 96, 14, 16383);
        put(&mut self.0, s, 110, 14, 16383);
    }
}

/// Writes the registers and executes. Addresses are device addresses (multiples of 256).
pub fn run(
    vic: &mut Vic,
    host: &mut Mem,
    frames: &mut FrameStore,
    config_iova: u64,
    slot_planes: [u64; 3],
    out_planes: [u64; 3],
) {
    vic.write_method(regs::SET_APPLICATION_ID, 1, host, frames);
    vic.write_method(regs::SET_CONFIG_STRUCT_OFFSET, (config_iova >> 8) as u32, host, frames);
    for (p, a) in slot_planes.iter().enumerate() {
        vic.write_method(regs::surface_reg(0, 0, p), (*a >> 8) as u32, host, frames);
    }
    for (p, a) in out_planes.iter().enumerate() {
        vic.write_method(regs::SET_OUTPUT_SURFACE + p as u32, (*a >> 8) as u32, host, frames);
    }
    vic.write_method(regs::EXECUTE, 0, host, frames);
}
