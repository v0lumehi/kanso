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
use alloc::vec::Vec;

use crate::engine::{Engine, EngineHost, FrameStore};

pub mod config;
pub mod convert;
mod fast;
pub mod io;
pub mod regs;
mod shade;

use config::{Config, CONFIG_SIZE};
use convert::{ColorSpace, Draw};
use io::{InputScratch, Source, WorkScratch};
use regs::*;

/// The VIC engine.
pub struct Vic {
    regs: [u32; REG_COUNT],
    executes: u32,
    /// Messages that were logged already (each is logged once).
    logged: Vec<&'static str>,
    input: InputScratch,
    work: WorkScratch,
    last_output_iova: u64,
    last_output_linear_pitch: u32,
}

impl Default for Vic {
    fn default() -> Self {
        Self {
            regs: [0; REG_COUNT],
            executes: 0,
            logged: Vec::new(),
            input: InputScratch::default(),
            work: WorkScratch::default(),
            last_output_iova: 0,
            last_output_linear_pitch: 0,
        }
    }
}

fn log_once(logged: &mut Vec<&'static str>, host: &mut dyn EngineHost, msg: &'static str) {
    if !logged.contains(&msg) {
        logged.push(msg);
        host.log(format_args!("vic: {msg}"));
    }
}

fn ensure_frame_ready(host: &mut dyn EngineHost, frames: &mut FrameStore, luma_iova: u64) {
    while let Ok(Some((tag, frame))) = host.poll_decoded(false) {
        if tag != 0 {
            if let Some(old) = frames.insert(tag, frame) {
                host.recycle_frame(old);
            }
        }
    }
    while frames.get(luma_iova).is_none() {
        match host.poll_decoded(true) {
            Ok(Some((tag, frame))) => {
                if tag != 0 {
                    if let Some(old) = frames.insert(tag, frame) {
                        host.recycle_frame(old);
                    }
                }
            }
            _ => break,
        }
    }
}

impl Vic {
    /// Returns and clears `(output_iova, linear_pitch)` of the last successful VIC execute, if any.
    /// `linear_pitch` is non-zero when VIC wrote a Pitch-linear RGBA output surface directly.
    pub fn take_last_output(&mut self) -> Option<(u64, u32)> {
        let v = self.last_output_iova;
        let pitch = self.last_output_linear_pitch;
        if v != 0 {
            self.last_output_iova = 0;
            self.last_output_linear_pitch = 0;
            Some((v, pitch))
        } else {
            None
        }
    }

    fn reg(&self, method: u32) -> u32 {
        self.regs.get(method as usize).copied().unwrap_or(0)
    }

    fn offsets(&self, base: u32) -> [u32; 3] {
        [self.reg(base), self.reg(base + 1), self.reg(base + 2)]
    }

    fn execute(&mut self, host: &mut dyn EngineHost, frames: &mut FrameStore) {
        self.executes += 1;
        let n = self.executes;
        let mut raw = [0u8; CONFIG_SIZE];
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
        if result.is_ok() {
            self.last_output_iova = (self.reg(SET_OUTPUT_SURFACE) as u64) << 8;
            let o = &cfg.out;
            self.last_output_linear_pitch = if o.block_kind == 0
                && matches!(
                    o.format,
                    config::fmt::A8B8G8R8 | config::fmt::X8B8G8R8 | config::fmt::A8R8G8B8 | config::fmt::X8R8G8B8
                ) {
                crate::surface::vic_pitch((o.width as usize + 1) * 4) as u32
            } else {
                0
            };
        }
        if host.trace() {
            let slots: Vec<usize> = (0..SLOTS).filter(|&i| cfg.slots[i].enable).collect();
            let s0 = &cfg.slots[slots.first().copied().unwrap_or(0)];
            host.log(format_args!(
                "vic {n}: slots {slots:?} in fmt {} {}x{} blk {}/{} -> out fmt {} {}x{} blk {}/{}: {}",
                s0.format,
                s0.width + 1,
                s0.height + 1,
                s0.block_kind,
                s0.block_height,
                cfg.out.format,
                cfg.out.width + 1,
                cfg.out.height + 1,
                cfg.out.block_kind,
                cfg.out.block_height,
                match result {
                    Ok(()) => "ok",
                    Err(e) => e,
                }
            ));
        } else if let Err(e) = result {
            host.log(format_args!("vic {n}: {e}"));
        }
    }

    fn run(&mut self, cfg: &Config, host: &mut dyn EngineHost, frames: &mut FrameStore) -> Result<(), &'static str> {
        let o = &cfg.out;
        let (w, h) = (o.width as usize + 1, o.height as usize + 1);
        if w > io::MAX_SIDE || h > io::MAX_SIDE || w * h > io::MAX_PIXELS {
            return Err("output surface too large");
        }
        if !io::output_supported(o.format) {
            log_once(&mut self.logged, host, "output pixel format is not supported, nothing written");
            return Err("unsupported output pixel format");
        }
        let out_offsets = self.offsets(SET_OUTPUT_SURFACE);
        let enabled_count = cfg.slots.iter().filter(|s| s.enable).count();
        let bg = o.background;
        let bg_px = [(bg[1] >> 2) as u8, (bg[2] >> 2) as u8, (bg[3] >> 2) as u8, (bg[0] >> 2) as u8];
        let yuv_out = io::output_is_yuv(o.format);

        if enabled_count == 1 {
            let idx = cfg.slots.iter().position(|s| s.enable).unwrap_or(0);
            let s = &cfg.slots[idx];
            let offsets = self.offsets(surface_reg(idx, 0, 0));
            let luma_iova = (offsets[0] as u64) << 8;
            ensure_frame_ready(host, frames, luma_iova);
            if let Some(f) = frames.get(luma_iova) {
                if let Some(nv12_res) = io::validate_nv12_frame(f) {
                    let nv12 = nv12_res?;
                    if let Some(res) = fast::try_run_nv12(host, cfg, idx, &nv12, out_offsets, &mut self.work) {
                        return res;
                    }
                }
            }
            match io::read_source(host, frames, s, offsets, &mut self.input) {
                Ok(src) => {
                    if let Source::Yuv(ref yuv) = src {
                        if let Some(res) = fast::try_run_yuv(host, cfg, idx, yuv, out_offsets, &mut self.work) {
                            return res;
                        }
                    }
                    self.work.canvas.clear();
                    self.work.canvas.resize(w * h, bg_px);
                    let d = Draw {
                        slot: s,
                        default_convert: src.is_yuv() && !yuv_out,
                        color_space: convert::pick_color_space(src.width(), src.height()),
                    };
                    let drawn = convert::draw_source(&mut self.work.canvas, w, h, &src, &d, &mut self.work.xs);
                    if host.trace() {
                        let how = if s.matrix.enable {
                            "slot matrix"
                        } else if d.default_convert {
                            if d.color_space == ColorSpace::Bt709 {
                                "BT.709"
                            } else {
                                "BT.601"
                            }
                        } else {
                            "none"
                        };
                        host.log(format_args!(
                            "vic: slot {idx} picture {}x{} yuv {} colour {how}, {drawn} pixels",
                            src.width(),
                            src.height(),
                            src.is_yuv()
                        ));
                    }
                }
                Err(e) => {
                    log_once(&mut self.logged, host, e);
                    self.work.canvas.clear();
                    self.work.canvas.resize(w * h, bg_px);
                }
            }
            return io::write_work_canvas(host, w, h, o, out_offsets, &mut self.work);
        }

        self.work.canvas.clear();
        self.work.canvas.resize(w * h, bg_px);
        let mut enabled = 0;
        for (i, s) in cfg.slots.iter().enumerate() {
            if !s.enable {
                continue;
            }
            enabled += 1;
            if enabled == 2 {
                log_once(&mut self.logged, host, "more than one slot is enabled, drawn in order without blending");
            }
            let offsets = self.offsets(surface_reg(i, 0, 0));
            ensure_frame_ready(host, frames, (offsets[0] as u64) << 8);
            let src = match io::read_source(host, frames, s, offsets, &mut self.input) {
                Ok(p) => p,
                Err(e) => {
                    log_once(&mut self.logged, host, e);
                    continue;
                }
            };
            let d = Draw {
                slot: s,
                default_convert: src.is_yuv() && !yuv_out,
                color_space: convert::pick_color_space(src.width(), src.height()),
            };
            let drawn = convert::draw_source(&mut self.work.canvas, w, h, &src, &d, &mut self.work.xs);
            if host.trace() {
                let how = if s.matrix.enable {
                    "slot matrix"
                } else if d.default_convert {
                    if d.color_space == ColorSpace::Bt709 {
                        "BT.709"
                    } else {
                        "BT.601"
                    }
                } else {
                    "none"
                };
                host.log(format_args!(
                    "vic: slot {i} picture {}x{} yuv {} colour {how}, {drawn} pixels",
                    src.width(),
                    src.height(),
                    src.is_yuv()
                ));
            }
        }
        if enabled == 0 {
            log_once(&mut self.logged, host, "execute without an enabled slot writes the background");
        }
        io::write_work_canvas(host, w, h, o, out_offsets, &mut self.work)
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
