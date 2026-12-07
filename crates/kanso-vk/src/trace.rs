//! Vulkan 1-frame capture tracer & text serializer (`ovk_vk_trace.c`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::spv::detect_spv_stage;
use crate::trace_ds::{is_dynamic_buffer, u32x3_span};

pub const TR_MAX_MEM: usize = 256;
pub const TR_MAX_BUF: usize = 2048;
pub const TR_MAX_SHD: usize = 512;
pub const TR_MAX_PIPE: usize = 8192;
pub use crate::trace_ds::{DsTable, TrDs, TrDsSlot, TrTplEntry, DS_SLOTS, TR_MAX_DS};
pub const TR_MAX_SHD_BYTES: usize = 65536;
pub use crate::trace_schedule::{parse_trace_arm, DETAIL_DRAWS, TRIGGER_FRAMES};

pub const VK_WHOLE_SIZE: u64 = u64::MAX;
pub const VK_INDEX_TYPE_UINT16: u32 = 0;
pub const VK_INDEX_TYPE_UINT32: u32 = 1;

pub trait TraceCpuView {
    fn read_mapped(&self, map_ptr: u64, rel_off: u64, out_len: usize) -> Option<&[u8]>;
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrMem {
    pub mem: u64,
    pub size: u64,
    pub map_off: u64,
    pub map_sz: u64,
    pub mt: u32,
    pub ptr: u64,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrBuf {
    pub buf: u64,
    pub size: u64,
    pub mem_off: u64,
    pub usage: u32,
    pub mem: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrShd {
    pub mod_h: u64,
    pub stage: u8,
    pub used: bool,
    pub dumped: bool,
    pub code: Vec<u32>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TrPipe {
    pub pipe: u64,
    pub topo: u8,
    pub restart: u8,
    pub discard: u8,
    pub has_gs: u8,
    pub vb_cnt: u8,
    pub va_cnt: u8,
    pub vs_idx: i16,
    pub gs_idx: i16,
    pub vb_stride: [u16; 8],
    pub va_loc: [u8; 16],
    pub va_bind: [u8; 16],
    pub va_fmt: [u8; 16],
    pub va_off: [u16; 16],
}

impl Default for TrPipe {
    fn default() -> Self {
        Self {
            pipe: 0,
            topo: 0,
            restart: 0,
            discard: 0,
            has_gs: 0,
            vb_cnt: 0,
            va_cnt: 0,
            vs_idx: -1,
            gs_idx: -1,
            vb_stride: [0; 8],
            va_loc: [0; 16],
            va_bind: [0; 16],
            va_fmt: [0; 16],
            va_off: [0; 16],
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrBoundState {
    pub pipe: u64,
    pub vb: [u64; 8],
    pub vb_off: [u64; 8],
    pub ib: u64,
    pub ib_off: u64,
    pub ib_ty: u32,
    pub ds: [u64; 4],
    pub ds_doff: [[u32; DS_SLOTS]; 4],
    pub ds_dcnt: [u8; 4],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TracePresentAction {
    None,
    Started { cap_idx: u32, frame_num: u32 },
    Finished { cap_idx: u32, frame_num: u32, draws: u32, flushes: u32, text: String },
}

#[derive(Clone, Debug, Default)]
pub struct TraceCollector {
    pub armed: bool,
    pub active: bool,
    pub cap_idx: u32,
    pub draws: u32,
    pub flushes: u32,
    pub log: String,
    pub mems: Vec<TrMem>,
    pub bufs: Vec<TrBuf>,
    pub shds: Vec<TrShd>,
    pub pipes: Vec<TrPipe>,
    pub dss: DsTable,
    pub bound: TrBoundState,
    /// Frames between two traces; 0: the frames in [`TRIGGER_FRAMES`].
    pub every: u32,
    /// How many traces `every` gives.
    pub count: u32,
}

pub fn f32_is_bad(v: f32) -> bool {
    !v.is_finite() || f32::from_bits(v.to_bits() & 0x7FFF_FFFF) > 1e6
}

pub fn dump_shader_name(idx: usize, stage: u8) -> String {
    let tag = if stage == 2 { "gs" } else { "vs" };
    format!("spv_{idx:03}_{tag}.spv")
}

impl TraceCollector {
    pub fn new(armed: bool) -> Self {
        Self { armed, ..Self::default() }
    }

    /// As [`TraceCollector::new`], with the schedule from [`parse_trace_arm`].
    pub fn with_schedule(armed: bool, every: u32, count: u32) -> Self {
        Self { armed, every, count, ..Self::default() }
    }

    pub fn on_present(&mut self, frame_num: u32) -> TracePresentAction {
        if !self.armed {
            return TracePresentAction::None;
        }
        if self.active {
            self.active = false;
            let _ = writeln!(
                self.log,
                "# END draws={} flushes={} ds_writes={} by_template={} copies={} sets_replaced={} no_slot={}",
                self.draws, self.flushes, self.dss.writes, self.dss.tpl_writes, self.dss.copies, self.dss.replaced, self.dss.no_slot
            );
            let text = core::mem::take(&mut self.log);
            return TracePresentAction::Finished {
                cap_idx: self.cap_idx,
                frame_num,
                draws: self.draws,
                flushes: self.flushes,
                text,
            };
        }
        if crate::trace_schedule::is_trigger_frame(self.every, self.count, frame_num) {
            self.cap_idx += 1;
            self.draws = 0;
            self.flushes = 0;
            self.bound = TrBoundState::default();
            self.log.clear();
            let _ = writeln!(
                self.log,
                "# Kanso Vulkan 1-Frame Trace #{} after_present={}",
                self.cap_idx, frame_num
            );
            self.active = true;
            return TracePresentAction::Started {
                cap_idx: self.cap_idx,
                frame_num,
            };
        }
        TracePresentAction::None
    }

    pub fn alloc_mem(&mut self, mem: u64, size: u64, mt: u32) {
        if !self.armed || mem == 0 {
            return;
        }
        if let Some(m) = self.mems.iter_mut().find(|m| m.mem == mem) {
            *m = TrMem { mem, size, mt, ..TrMem::default() };
        } else if self.mems.len() < TR_MAX_MEM {
            self.mems.push(TrMem { mem, size, mt, ..TrMem::default() });
        }
    }

    pub fn free_mem(&mut self, mem: u64) {
        if self.armed && mem != 0 {
            self.mems.retain(|m| m.mem != mem);
        }
    }

    pub fn map_mem(&mut self, mem: u64, off: u64, sz: u64, ptr: u64) {
        if !self.armed || mem == 0 || ptr == 0 {
            return;
        }
        if let Some(m) = self.mems.iter_mut().find(|m| m.mem == mem) {
            m.map_off = off;
            m.map_sz = if sz == VK_WHOLE_SIZE && m.size > off { m.size - off } else { sz };
            m.ptr = ptr;
        }
    }

    pub fn unmap_mem(&mut self, mem: u64) {
        if !self.armed || mem == 0 {
            return;
        }
        if let Some(m) = self.mems.iter_mut().find(|m| m.mem == mem) {
            m.ptr = 0;
            m.map_off = 0;
            m.map_sz = 0;
        }
    }

    pub fn create_buf(&mut self, buf: u64, size: u64, usage: u32) {
        if !self.armed || buf == 0 {
            return;
        }
        if let Some(b) = self.bufs.iter_mut().find(|b| b.buf == buf) {
            *b = TrBuf { buf, size, usage, ..TrBuf::default() };
        } else if self.bufs.len() < TR_MAX_BUF {
            self.bufs.push(TrBuf { buf, size, usage, ..TrBuf::default() });
        }
    }

    pub fn bind_buf(&mut self, buf: u64, mem: u64, mem_off: u64) {
        if !self.armed || buf == 0 {
            return;
        }
        if let Some(b) = self.bufs.iter_mut().find(|b| b.buf == buf) {
            b.mem = mem;
            b.mem_off = mem_off;
        }
    }

    pub fn destroy_buf(&mut self, buf: u64) {
        if self.armed && buf != 0 {
            self.bufs.retain(|b| b.buf != buf);
        }
    }

    pub fn create_shader(&mut self, mod_h: u64, words: &[u32]) {
        if !self.armed || mod_h == 0 || self.shds.len() >= TR_MAX_SHD {
            return;
        }
        let stage = detect_spv_stage(words);
        if stage == 0 {
            return;
        }
        let byte_len = words.len() * 4;
        let code = if byte_len <= TR_MAX_SHD_BYTES { words.to_vec() } else { Vec::new() };
        self.shds.push(TrShd { mod_h, stage, used: false, dumped: false, code });
    }

    pub fn create_gfx_pipe(&mut self, pipe: TrPipe) {
        if self.armed && pipe.pipe != 0 && self.pipes.len() < TR_MAX_PIPE {
            self.pipes.push(pipe);
        }
    }

    pub fn find_shd_idx(&self, mod_h: u64) -> i16 {
        self.shds.iter().position(|s| s.mod_h == mod_h).map_or(-1, |i| i as i16)
    }

    pub fn update_ds(&mut self, ds: u64, bind: u8, dtype: u8, buf: u64, off: u64, rng: u64) {
        self.update_ds_elem(ds, bind, 0, dtype, buf, off, rng);
    }

    /// As [`TraceCollector::update_ds`], for array element `elem` of the binding.
    #[allow(clippy::too_many_arguments)]
    pub fn update_ds_elem(&mut self, ds: u64, bind: u8, elem: u8, dtype: u8, buf: u64, off: u64, rng: u64) {
        if !self.armed || !(6..=9).contains(&dtype) {
            return;
        }
        self.dss.write(ds, bind, elem, dtype, buf, off, rng);
    }

    pub fn flush_mem(&mut self, mem: u64, off: u64, sz: u64) {
        if !self.active {
            return;
        }
        let mt = self.mems.iter().find(|m| m.mem == mem).map_or(99, |m| m.mt);
        self.flushes += 1;
        let _ = writeln!(self.log, "FLUSH #{} mem=0x{mem:x} mt={mt} off=0x{off:x} sz=0x{sz:x}", self.flushes);
    }

    pub fn cmd_bind_pipe(&mut self, p: u64) {
        if self.active { self.bound.pipe = p; }
    }

    pub fn cmd_bind_vb(&mut self, first: u32, bufs: &[u64], offs: &[u64]) {
        if !self.active { return; }
        for (i, &b) in bufs.iter().enumerate() {
            let slot = (first as usize).saturating_add(i);
            if slot < 8 {
                self.bound.vb[slot] = b;
                self.bound.vb_off[slot] = offs.get(i).copied().unwrap_or(0);
            }
        }
    }

    pub fn cmd_bind_ib(&mut self, b: u64, off: u64, ty: u32) {
        if self.active {
            self.bound.ib = b;
            self.bound.ib_off = off;
            self.bound.ib_ty = ty;
        }
    }

    pub fn cmd_bind_ds(&mut self, first_set: u32, sets: &[u64], dyn_offs: &[u32]) {
        if !self.active { return; }
        let mut di = 0usize;
        for (i, &ds_h) in sets.iter().enumerate() {
            let s = (first_set as usize).saturating_add(i);
            let Some(d) = self.dss.find(ds_h).copied() else {
                if s < 4 {
                    self.bound.ds[s] = ds_h;
                    self.bound.ds_dcnt[s] = 0;
                }
                continue;
            };
            let (slots, n) = d.ordered();
            let mut c = 0usize;
            for sl in &slots[..n] {
                if !is_dynamic_buffer(sl.dtype) { continue; }
                if di >= dyn_offs.len() { break; }
                if s < 4 && c < DS_SLOTS {
                    self.bound.ds_doff[s][c] = dyn_offs[di];
                    c += 1;
                }
                di += 1;
            }
            if s < 4 {
                self.bound.ds[s] = ds_h;
                self.bound.ds_dcnt[s] = c as u8;
            }
        }
    }

    pub fn cmd_push_const(&mut self, stages: u32, off: u32, words: &[u32]) {
        if !self.active { return; }
        let sz = words.len() * 4;
        let _ = write!(self.log, "  PUSH stages=0x{stages:x} off={off} sz={sz} data=");
        for &w in words.iter().take(16) {
            let _ = write!(self.log, "{w:08x} ");
        }
        self.log.push('\n');
    }

    pub fn cmd_barrier(&mut self, ss: u32, ds: u32, mb: u32, bmb: u32, imb: u32) {
        if self.active && self.draws < DETAIL_DRAWS {
            let _ = writeln!(self.log, "  BARRIER src=0x{ss:x} dst=0x{ds:x} mb={mb} bmb={bmb} imb={imb}");
        }
    }

    pub fn cmd_draw(&mut self, vc: u32, ic: u32, fv: u32, fi: u32) {
        if !self.active { return; }
        self.draws += 1;
        if self.draws <= DETAIL_DRAWS {
            let _ = writeln!(
                self.log,
                "DRAW #{} vc={vc} ic={ic} fv={fv} fi={fi} pipe=0x{:x}",
                self.draws, self.bound.pipe
            );
        }
    }

    pub fn cmd_draw_indexed<V: TraceCpuView>(
        &mut self,
        view: &V,
        idxc: u32,
        ic: u32,
        fi: u32,
        vo: i32,
        finst: u32,
    ) {
        if !self.active { return; }
        self.draws += 1;
        let dr = self.draws;
        let tp = self.pipes.iter().rfind(|p| p.pipe == self.bound.pipe).copied();
        if let Some(p) = tp {
            if p.vs_idx >= 0 && (p.vs_idx as usize) < self.shds.len() { self.shds[p.vs_idx as usize].used = true; }
            if p.gs_idx >= 0 && (p.gs_idx as usize) < self.shds.len() { self.shds[p.gs_idx as usize].used = true; }
        }
        let _ = writeln!(
            self.log,
            "DRAW_IDX #{dr} idxc={idxc} ic={ic} fi={fi} vo={vo} finst={finst} topo={} gs={} vs={} gs_s={}",
            tp.map_or(99, |p| p.topo), tp.map_or(0, |p| p.has_gs),
            tp.map_or(-1, |p| p.vs_idx), tp.map_or(-1, |p| p.gs_idx)
        );
        if dr > DETAIL_DRAWS || idxc < 3 { return; }
        if let Some(p) = tp {
            let _ = write!(self.log, "  VA cnt={}:", p.va_cnt);
            for a in 0..(p.va_cnt as usize).min(16) {
                let st = if (p.va_bind[a] as usize) < 8 { p.vb_stride[p.va_bind[a] as usize] } else { 0 };
                let _ = write!(self.log, " l{}(b{}:f{}:+{}/s{st})", p.va_loc[a], p.va_bind[a], p.va_fmt[a], p.va_off[a]);
            }
            self.log.push('\n');
        }
        let (min_v, max_v) = self.log_index_buffer(view, idxc, fi);
        if let Some(p) = tp {
            self.log_vertex_buffers(view, &p, min_v, max_v, vo);
        }
        self.log_descriptor_sets(view, dr);
    }

    fn read_buf<'a, V: TraceCpuView>(&self, view: &'a V, buf: u64, off: u64, max_len: usize) -> Option<&'a [u8]> {
        let tb = self.bufs.iter().find(|b| b.buf == buf)?;
        let tm = self.mems.iter().find(|m| m.mem == tb.mem)?;
        if tm.ptr == 0 { return None; }
        let addr = tb.mem_off.checked_add(off)?;
        if addr < tm.map_off { return None; }
        let rel = addr - tm.map_off;
        if rel >= tm.map_sz { return None; }
        let avail = (tm.map_sz - rel).min(max_len as u64) as usize;
        view.read_mapped(tm.ptr, rel, avail)
    }

    fn log_index_buffer<V: TraceCpuView>(&mut self, view: &V, idxc: u32, fi: u32) -> (u32, u32) {
        let esz = if self.bound.ib_ty == VK_INDEX_TYPE_UINT32 { 4usize } else { 2usize };
        let start = (fi as u64) * (esz as u64);
        let max_bytes = (idxc.min(65536) as usize) * esz;
        let Some(ib_off) = self.bound.ib_off.checked_add(start) else {
            return (0, 0);
        };
        let Some(ib) = self.read_buf(view, self.bound.ib, ib_off, max_bytes) else {
            return (0, 0);
        };
        let scan_n = (ib.len() / esz).min(idxc as usize).min(65536);
        if scan_n == 0 { return (0, 0); }
        let mut min_v = u32::MAX;
        let mut max_v = 0u32;
        let _ = write!(self.log, "  IB(ty={}):", self.bound.ib_ty);
        for k in 0..scan_n {
            let p = k * esz;
            let ix = if esz == 4 {
                u32::from_le_bytes([ib[p], ib[p + 1], ib[p + 2], ib[p + 3]])
            } else {
                u32::from(u16::from_le_bytes([ib[p], ib[p + 1]]))
            };
            if k < 18 { let _ = write!(self.log, " {ix}"); }
            min_v = min_v.min(ix);
            max_v = max_v.max(ix);
        }
        let _ = writeln!(self.log, " [min={min_v} max={max_v}]");
        (min_v, max_v)
    }

    fn log_vertex_buffers<V: TraceCpuView>(&mut self, view: &V, tp: &TrPipe, min_v: u32, max_v: u32, vo: i32) {
        for b in 0..8usize {
            if self.bound.vb[b] == 0 { continue; }
            let (mut used, mut is_f3, mut is_f2, mut foff) = (false, false, false, 0usize);
            let mut u3_off = None; // an R32G32B32_UINT attribute: a game's matrix indexes
            for a in 0..(tp.va_cnt as usize).min(16) {
                if tp.va_bind[a] as usize == b {
                    used = true;
                    if tp.va_fmt[a] == 104 { u3_off = Some(tp.va_off[a] as usize); }
                    if tp.va_fmt[a] == 106 { is_f3 = true; foff = tp.va_off[a] as usize; }
                    else if tp.va_fmt[a] == 103 && !is_f3 { is_f2 = true; foff = tp.va_off[a] as usize; }
                }
            }
            if !used { continue; }
            let str_b = tp.vb_stride[b] as usize;
            let base_v = ((min_v as i64) + (vo as i64)).max(0) as u64;
            let vcnt = if max_v >= min_v {
                (max_v - min_v).saturating_add(1).min(4096) as usize
            } else {
                1
            };
            let read_len = (vcnt * str_b.max(24)).min(1024 * 1024);
            let Some(vb_off) = base_v
                .checked_mul(str_b as u64)
                .and_then(|d| self.bound.vb_off[b].checked_add(d))
            else {
                continue;
            };
            let Some(vb) = self.read_buf(view, self.bound.vb[b], vb_off, read_len) else {
                continue;
            };
            let ncomp = if is_f3 { 3 } else if is_f2 { 2 } else { 0 };
            let mut bad = 0u32;
            if ncomp > 0 && str_b > 0 {
                for v in 0..vcnt {
                    let base = v * str_b + foff;
                    if base + ncomp * 4 > vb.len() { break; }
                    for c in 0..ncomp {
                        let p = base + c * 4;
                        let fv = f32::from_le_bytes([vb[p], vb[p + 1], vb[p + 2], vb[p + 3]]);
                        if f32_is_bad(fv) { bad += 1; }
                    }
                }
            }
            // Bytes of the buffer after the last vertex the draw uses: 0 when that vertex ends at the buffer's end.
            let buf_size = self.bufs.iter().find(|x| x.buf == self.bound.vb[b]).map_or(0, |x| x.size);
            let end = vb_off + (u64::from(max_v.saturating_sub(min_v)) + 1) * str_b as u64;
            let _ = write!(self.log, "  VB[{b}] str={str_b} vb_bad={bad} size={buf_size} end={end} room={}:", buf_size as i64 - end as i64);
            if let Some((lo, hi)) = u3_off.and_then(|o| u32x3_span(vb, str_b, o, vcnt)) {
                let _ = write!(self.log, " u3={lo}..{hi}/{vcnt}v");
            }
            let show_v = if str_b > 0 { 6 } else { 1 };
            let bpr = if str_b > 0 && str_b < 24 { str_b } else { 24 };
            for v in 0..show_v {
                let base = v * str_b;
                if base + bpr > vb.len() { break; }
                self.log.push_str(" [");
                for &byte in &vb[base..base + bpr] { let _ = write!(self.log, "{byte:02x}"); }
                self.log.push(']');
            }
            self.log.push('\n');
        }
    }

    fn log_descriptor_sets<V: TraceCpuView>(&mut self, view: &V, dr: u32) {
        for s in 0..4usize {
            let ds_h = self.bound.ds[s];
            if ds_h == 0 { continue; }
            let Some(d) = self.dss.find(ds_h).copied() else {
                let _ = writeln!(self.log, "  DS[{s}] set={ds_h:x} not in the table");
                continue;
            };
            let (slots, n) = d.ordered();
            let _ = writeln!(self.log, "  DS[{s}] set={ds_h:x} bufs={n}");
            let show_values = dr <= 160 || d.has_array();
            let mut di = 0usize;
            for sl in &slots[..n] {
                let mut dyn_off = 0u64;
                if is_dynamic_buffer(sl.dtype) && di < (self.bound.ds_dcnt[s] as usize) {
                    dyn_off = self.bound.ds_doff[s][di] as u64;
                    di += 1;
                }
                let Some(doff) = sl.off.checked_add(dyn_off) else { continue; };
                let mut lim = sl.rng;
                if lim == VK_WHOLE_SIZE {
                    lim = self.bufs.iter().find(|b| b.buf == sl.buf)
                        .map_or(0, |ub| ub.size.saturating_sub(doff));
                }
                let _ = write!(
                    self.log,
                    "  DS[{s}].b{}[{}] ty={} buf={:x} off={} dyn={dyn_off} rng={} mod64={}",
                    sl.bind, sl.elem, sl.dtype, sl.buf, sl.off, sl.rng as i64, doff % 64
                );
                let max_read = (lim.min(8192)) as usize;
                let Some(up) = self.read_buf(view, sl.buf, doff, max_read) else {
                    self.log.push_str(" (not readable)\n");
                    continue;
                };
                let nf = up.len() / 4;
                let (mut bad, mut bad_i, mut bad_v) = (0u32, 0usize, 0.0f32);
                for f in 0..nf {
                    let p = f * 4;
                    let fv = f32::from_le_bytes([up[p], up[p + 1], up[p + 2], up[p + 3]]);
                    if f32_is_bad(fv) {
                        if bad == 0 { bad_i = f; bad_v = fv; }
                        bad += 1;
                    }
                }
                let _ = write!(self.log, " sz={} ubo_bad={bad}", up.len());
                if bad > 0 { let _ = write!(self.log, "(f{bad_i}={bad_v})"); }
                if show_values {
                    self.log.push_str(" v4=");
                    let mut f = 0usize;
                    while f + 3 < nf && f < 64 {
                        let p = f * 4;
                        let rd = |o: usize| f32::from_le_bytes([up[p + o], up[p + o + 1], up[p + o + 2], up[p + o + 3]]);
                        let _ = write!(self.log, "({:.3},{:.3},{:.3},{:.3})", rd(0), rd(4), rd(8), rd(12));
                        f += 4;
                    }
                }
                self.log.push('\n');
            }
        }
    }
}
