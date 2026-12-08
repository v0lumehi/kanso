//! VIC (host1x class 0x5D): the video image compositor, in software.
//!
//! The channel writes registers ([`regs`]); a write to `Execute` reads the config struct ([`config`]) from
//! memory, takes the picture of each enabled input slot (a frame of NVDEC from the [`FrameStore`], or the
//! surface in memory), converts and scales it ([`convert`]) and writes the output surface ([`io`]).
//!
//! Limits: slots are drawn in order into their destination rectangles without alpha blending; clear
//! rectangles, deinterlacing, noise filters, flips and the output colour matrix are not implemented. The
//! behaviour follows the VIC emulation of Ryujinx (MIT license), extended with scaling.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::engine::{Engine, EngineHost, FrameStore};

pub mod config;
pub mod convert;
pub mod io;
pub mod regs;

use config::{Config, CONFIG_SIZE};
use convert::{ColorSpace, Draw};
use regs::*;

/// The VIC engine.
pub struct Vic {
    regs: [u32; REG_COUNT],
    executes: u32,
    /// Messages that were logged already (each is logged once).
    logged: Vec<&'static str>,
}

impl Default for Vic {
    fn default() -> Self {
        Self { regs: [0; REG_COUNT], executes: 0, logged: Vec::new() }
    }
}

impl Vic {
    fn reg(&self, method: u32) -> u32 {
        self.regs.get(method as usize).copied().unwrap_or(0)
    }

    fn offsets(&self, base: u32) -> [u32; 3] {
        [self.reg(base), self.reg(base + 1), self.reg(base + 2)]
    }

    fn log_once(&mut self, host: &mut dyn EngineHost, msg: &'static str) {
        if !self.logged.contains(&msg) {
            self.logged.push(msg);
            host.log(format_args!("vic: {msg}"));
        }
    }

    fn execute(&mut self, host: &mut dyn EngineHost, frames: &mut FrameStore) {
        self.executes += 1;
        let n = self.executes;
        let mut raw = vec![0u8; CONFIG_SIZE];
        let iova = (self.reg(SET_CONFIG_STRUCT_OFFSET) as u64) << 8;
        if !host.read(iova, &mut raw) {
            host.log(format_args!("vic {n}: config at {iova:#x} is not readable"));
            return;
        }
        if host.trace() {
            host.dump(&format!("vic_{n:04}_config.bin"), &raw);
        }
        let cfg = Config::parse(&raw);
        let result = self.run(&cfg, host, frames);
        if host.trace() {
            let slots: Vec<usize> = (0..SLOTS).filter(|&i| cfg.slots[i].enable).collect();
            let s0 = &cfg.slots[slots.first().copied().unwrap_or(0)];
            host.log(format_args!(
                "vic {n}: slots {slots:?} in fmt {} {}x{} blk {}/{} -> out fmt {} {}x{} blk {}/{}: {}",
                s0.format, s0.width + 1, s0.height + 1, s0.block_kind, s0.block_height,
                cfg.out.format, cfg.out.width + 1, cfg.out.height + 1, cfg.out.block_kind, cfg.out.block_height,
                match result { Ok(()) => "ok", Err(e) => e }
            ));
        } else if let Err(e) = result {
            host.log(format_args!("vic {n}: {e}"));
        }
    }

    fn run(&mut self, cfg: &Config, host: &mut dyn EngineHost, frames: &FrameStore) -> Result<(), &'static str> {
        let o = &cfg.out;
        let (w, h) = (o.width as usize + 1, o.height as usize + 1);
        if w > io::MAX_SIDE || h > io::MAX_SIDE || w * h > io::MAX_PIXELS {
            return Err("output surface too large");
        }
        if !io::output_supported(o.format) {
            self.log_once(host, "output pixel format is not supported, nothing written");
            return Err("unsupported output pixel format");
        }
        let bg = o.background;
        let mut canvas = vec![[(bg[1] >> 2) as u8, (bg[2] >> 2) as u8, (bg[3] >> 2) as u8, (bg[0] >> 2) as u8]; w * h];
        let yuv_out = io::output_is_yuv(o.format);
        let mut enabled = 0;
        for (i, s) in cfg.slots.iter().enumerate() {
            if !s.enable {
                continue;
            }
            enabled += 1;
            if enabled == 2 {
                self.log_once(host, "more than one slot is enabled, drawn in order without blending");
            }
            let offsets = self.offsets(surface_reg(i, 0, 0));
            let pic = match io::read_picture(host, frames, s, offsets) {
                Ok(p) => p,
                Err(e) => {
                    self.log_once(host, e);
                    continue;
                }
            };
            let d = Draw { slot: s, default_convert: pic.yuv && !yuv_out, color_space: convert::pick_color_space(pic.width, pic.height) };
            let drawn = convert::draw(&mut canvas, w, h, &pic, &d);
            if host.trace() {
                let how = if s.matrix.enable { "slot matrix" } else if d.default_convert { if d.color_space == ColorSpace::Bt709 { "BT.709" } else { "BT.601" } } else { "none" };
                host.log(format_args!("vic: slot {i} picture {}x{} yuv {} colour {how}, {drawn} pixels", pic.width, pic.height, pic.yuv));
            }
        }
        if enabled == 0 {
            self.log_once(host, "execute without an enabled slot writes the background");
        }
        io::write_output(host, &canvas, w, h, o, self.offsets(SET_OUTPUT_SURFACE))
    }
}

impl Engine for Vic {
    fn write_method(&mut self, method: u32, value: u32, host: &mut dyn EngineHost, frames: &mut FrameStore) {
        if let Some(r) = self.regs.get_mut(method as usize) {
            *r = value;
        }
        if method == EXECUTE {
            self.execute(host, frames);
        }
    }
}
