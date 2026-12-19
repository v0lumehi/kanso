#![allow(dead_code)]

use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::ffi_switch::{close, fsync, open, read, stat, unlink, write, CStat, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY};
use crate::ovk_types::{OunceTexture, OvkSubmitCtx};
use crate::ovk_vk::core::{
    begin_work_cmd_locked, ensure_cap_buffer_locked, flush_work_cmd_locked, is_res_ready, submit_work_cmd_sync_locked,
    work_acquire_slot_unlocked, work_lock, work_unlock, DEVICE_LOST,
};
use crate::ovk_vk::tex::cmd_transition_tex;
use crate::prof::SpinLock;
use crate::shims::core::{ensure_dir_tree, kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::vk_ffi::{
    vkCmdCopyImageToBuffer, VkBufferImageCopy, VkCommandBuffer, VkExtent3D, VkImageSubresourceLayers, VkOffset3D,
    VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    VK_IMAGE_LAYOUT_UNDEFINED, VK_NULL_HANDLE,
};

const DEFAULT_TARGET_FRAME: u32 = 300;
const MAX_EVENTS: usize = 1536;
const MAX_SAMPLES: usize = 256;
const MAX_FRAME_COUNT: u32 = 4;
const SAMPLE_BOX_MAX: u32 = 16;
const VK_FORMAT_B10G11R11_UFLOAT_PACK32: u32 = 122;
const RT_TAGS: [&str; 8] =
    ["end_rp_c0", "end_rp_c1", "end_rp_c2", "end_rp_c3", "end_rp_c4", "end_rp_c5", "end_rp_c6", "end_rp_c7"];

static DIAG_CHECKED_ARM: AtomicBool = AtomicBool::new(false);
static DIAG_ARMED: AtomicBool = AtomicBool::new(false);
static DIAG_CAPTURING: AtomicBool = AtomicBool::new(false);
static IN_SAMPLE: AtomicBool = AtomicBool::new(false);
static DIAG_STATE: SpinLock<Option<DiagFrameState>> = SpinLock::new_ranked(None, "DIAG_FRAME", 36);

struct InSampleGuard;
impl Drop for InSampleGuard {
    fn drop(&mut self) {
        IN_SAMPLE.store(false, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PixelStats {
    pub pixels: u32,
    pub nan_cnt: u32,
    pub inf_cnt: u32,
    pub nonzero_cnt: u32,
    pub min_lum: f32,
    pub max_lum: f32,
    pub avg_r: f32,
    pub avg_g: f32,
    pub avg_b: f32,
}

enum DiagEvent {
    Draw {
        idx: u32,
        vs: [u8; 8],
        fs: [u8; 8],
        gs: [u8; 8],
        rt_w: u32,
        rt_h: u32,
        cols: usize,
        c0_fmt: u32,
        has_depth: bool,
        depth_lay: u32,
        dummy_buf: u32,
        dummy_tex: u32,
    },
    Dispatch {
        idx: u32,
        cs: [u8; 8],
        gx: u32,
        gy: u32,
        gz: u32,
        dummy_buf: u32,
        dummy_tex: u32,
    },
}

struct DiagSample {
    ev_idx: u32,
    tag: String,
    tex_key: u64,
    vk_format: u32,
    eff_fmt: u32,
    slot: u8,
    tex_w: u32,
    tex_h: u32,
    sw: u32,
    sh: u32,
    stats: PixelStats,
}

struct DiagFrameState {
    target_frame: u32,
    cur_frame: u32,
    frame_count: u32,
    frames_captured: u32,
    combined_report: String,
    active: bool,
    done: bool,
    total_draws: u32,
    total_dispatches: u32,
    events: Vec<DiagEvent>,
    samples: Vec<DiagSample>,
    dummy_notes: Vec<String>,
}

impl DiagFrameState {
    fn new(target_frame: u32, frame_count: u32) -> Self {
        Self {
            target_frame,
            cur_frame: target_frame,
            frame_count: frame_count.clamp(1, MAX_FRAME_COUNT),
            frames_captured: 0,
            combined_report: String::new(),
            active: false,
            done: false,
            total_draws: 0,
            total_dispatches: 0,
            events: Vec::new(),
            samples: Vec::new(),
            dummy_notes: Vec::new(),
        }
    }

    fn next_idx(&self) -> u32 {
        self.total_draws.saturating_add(self.total_dispatches)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_sample(
        &mut self,
        tag: &str,
        tex_key: u64,
        vk_format: u32,
        eff_fmt: u32,
        slot: u8,
        tex_w: u32,
        tex_h: u32,
        sw: u32,
        sh: u32,
        stats: PixelStats,
    ) {
        if self.samples.len() < MAX_SAMPLES {
            self.samples.push(DiagSample {
                ev_idx: self.next_idx(),
                tag: String::from(tag),
                tex_key,
                vk_format,
                eff_fmt,
                slot,
                tex_w,
                tex_h,
                sw,
                sh,
                stats,
            });
        }
    }

    fn format_report(&self) -> String {
        let mut out = String::new();
        let total = self.total_draws.saturating_add(self.total_dispatches);
        let _ = writeln!(
            out,
            "diag_frame frame={} target={} events={}/{} (draws={} disp={}) samples={}/{}",
            self.cur_frame,
            self.target_frame,
            self.events.len(),
            total,
            self.total_draws,
            self.total_dispatches,
            self.samples.len(),
            MAX_SAMPLES
        );
        let _ = writeln!(out, "\n[samples]");
        for (i, s) in self.samples.iter().enumerate() {
            let st = &s.stats;
            let _ = writeln!(
                out,
                "#{i} ev={} tag={} key=0x{:x} fmt={}/{} slot={} tex={}x{} box={}x{} px={} nz={} nan={} inf={} lum=[{:.4}..{:.4}] avg=({:.4},{:.4},{:.4})",
                s.ev_idx,
                s.tag,
                s.tex_key,
                s.vk_format,
                s.eff_fmt,
                s.slot,
                s.tex_w,
                s.tex_h,
                s.sw,
                s.sh,
                st.pixels,
                st.nonzero_cnt,
                st.nan_cnt,
                st.inf_cnt,
                st.min_lum,
                st.max_lum,
                st.avg_r,
                st.avg_g,
                st.avg_b
            );
        }
        let _ = writeln!(out, "\n[events]");
        for ev in &self.events {
            match ev {
                DiagEvent::Draw {
                    idx,
                    vs,
                    fs,
                    gs,
                    rt_w,
                    rt_h,
                    cols,
                    c0_fmt,
                    has_depth,
                    depth_lay,
                    dummy_buf,
                    dummy_tex,
                } => {
                    let _ = write!(out, "#{idx} DRAW vs=");
                    fmt_hash(&mut out, vs);
                    let _ = write!(out, " fs=");
                    fmt_hash(&mut out, fs);
                    let _ = write!(out, " gs=");
                    fmt_hash(&mut out, gs);
                    let _ = writeln!(
                        out,
                        " rt={}x{} cols={} c0_fmt={} depth={}(lay={}) dummy=(buf={},tex={})",
                        rt_w, rt_h, cols, c0_fmt, *has_depth as u8, depth_lay, dummy_buf, dummy_tex
                    );
                }
                DiagEvent::Dispatch { idx, cs, gx, gy, gz, dummy_buf, dummy_tex } => {
                    let _ = write!(out, "#{idx} DISP cs=");
                    fmt_hash(&mut out, cs);
                    let _ = writeln!(out, " groups={}x{}x{} dummy=(buf={},tex={})", gx, gy, gz, dummy_buf, dummy_tex);
                }
            }
        }
        if !self.dummy_notes.is_empty() {
            let _ = writeln!(out, "\n[dummy_tex]");
            for note in &self.dummy_notes {
                let _ = writeln!(out, "{note}");
            }
        }
        out
    }
}

fn fmt_hash(out: &mut String, h: &[u8; 8]) {
    if h.iter().all(|&b| b == 0) {
        out.push('-');
        return;
    }
    for &b in h {
        let _ = write!(out, "{:02x}", b);
    }
}

/// Returns `true` while a diagnostic frame capture is actively recording.
#[inline]
pub(crate) fn is_capturing() -> bool {
    DIAG_CAPTURING.load(Ordering::Relaxed)
}

fn parse_pos_u32(slice: &[u8]) -> Option<u32> {
    if slice.is_empty() || !slice.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut val = 0u32;
    for &b in slice {
        val = val.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    (val >= 1).then_some(val)
}

/// Parses `"<target_frame>"` or `"<target_frame> <count>"` (ASCII decimal, `>= 1`; count clamped to `1..=4`).
/// Returns `(DEFAULT_TARGET_FRAME, 1)` on invalid or empty input.
pub(crate) fn parse_arm_spec(bytes: &[u8]) -> (u32, u32) {
    let mut s = 0;
    while s < bytes.len() && (bytes[s].is_ascii_whitespace() || bytes[s] == 0) {
        s += 1;
    }
    let mut e = bytes.len();
    while e > s && (bytes[e - 1].is_ascii_whitespace() || bytes[e - 1] == 0) {
        e -= 1;
    }
    let mut parts = bytes[s..e].split(|b| b.is_ascii_whitespace()).filter(|p| !p.is_empty());
    let Some(first) = parts.next() else {
        return (DEFAULT_TARGET_FRAME, 1);
    };
    let Some(target) = parse_pos_u32(first) else {
        return (DEFAULT_TARGET_FRAME, 1);
    };
    let count = match parts.next() {
        None => 1,
        Some(second) => {
            if parts.next().is_some() {
                return (DEFAULT_TARGET_FRAME, 1);
            }
            let Some(c) = parse_pos_u32(second) else {
                return (DEFAULT_TARGET_FRAME, 1);
            };
            c.clamp(1, MAX_FRAME_COUNT)
        }
    };
    (target, count)
}

/// Parses an optional trimmed ASCII decimal target frame `>= 1` from `.arm` contents, defaulting to `300`.
pub(crate) fn parse_arm_target_frame(bytes: &[u8]) -> u32 {
    parse_arm_spec(bytes).0
}

unsafe fn check_and_consume_arm_file() -> Option<(u32, u32)> {
    let guard = kanso_shims_tls_enter();
    let mut st = CStat::default();
    let path = c"sdmc:/kanso/diag_frame.arm".as_ptr().cast::<c_char>();
    let target = if stat(path, &mut st) == 0 {
        let (mut buf, mut len) = ([0u8; 32], 0usize);
        let fd = open(path, O_RDONLY, 0);
        if fd >= 0 {
            while len < buf.len() {
                let r = read(fd, buf[len..].as_mut_ptr().cast::<c_void>(), buf.len() - len);
                if r <= 0 {
                    break;
                }
                len += r as usize;
            }
            let _ = close(fd);
        }
        let _ = unlink(path);
        Some(parse_arm_spec(&buf[..len]))
    } else {
        None
    };
    kanso_shims_tls_exit(guard);
    target
}

unsafe fn write_report_file(report: &str) {
    let guard = kanso_shims_tls_enter();
    ensure_dir_tree(b"sdmc:/kanso");
    let fd = open(c"sdmc:/kanso/diag_frame.txt".as_ptr().cast::<c_char>(), O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
    if fd >= 0 {
        let bytes = report.as_bytes();
        let mut off = 0usize;
        while off < bytes.len() {
            let w = write(fd, bytes[off..].as_ptr().cast::<c_void>(), bytes.len() - off);
            if w <= 0 {
                break;
            }
            off += w as usize;
        }
        let _ = fsync(fd);
        let _ = close(fd);
    }
    kanso_shims_tls_exit(guard);
}

unsafe fn sample_present_tex(present_tex: *mut OunceTexture) {
    if present_tex.is_null() || !is_res_ready() || DEVICE_LOST.load(Ordering::Acquire) {
        return;
    }
    let tex = &*present_tex;
    if tex.is_depth || tex.vk_img == VK_NULL_HANDLE || tex.width <= 0 || tex.height <= 0 {
        return;
    }
    let Some(bpp) = format_bpp(tex.vk_format) else {
        return;
    };

    work_lock();
    let slot = work_acquire_slot_unlocked();
    let guard = kanso_shims_tls_enter();
    let cmd = begin_work_cmd_locked(slot);
    let cap = record_sample_copy_locked(cmd, present_tex, bpp);
    submit_work_cmd_sync_locked(slot);
    let stats = cap.and_then(|(ptr, total, sw, sh)| {
        compute_pixel_stats(tex.vk_format, core::slice::from_raw_parts(ptr, total)).map(|st| (sw, sh, st))
    });
    kanso_shims_tls_exit(guard);
    work_unlock();

    if let Some((sw, sh, st)) = stats {
        let mut g = DIAG_STATE.lock();
        if let Some(ref mut ds) = *g {
            ds.push_sample(
                "present",
                tex.key_obj,
                tex.vk_format,
                tex.vk_format,
                255,
                tex.width as u32,
                tex.height as u32,
                sw,
                sh,
                st,
            );
        }
    }
}

/// Advances diagnostic capture state on each present: checks arming once, starts on `target_frame`,
/// and samples `present_tex` + saves `sdmc:/kanso/diag_frame.txt` after `frame_count` frames.
///
/// # Safety
/// Must be called outside `OVK_VK`, `WORK_LOCK`, `SHIM_LOCK`, and `DIAG_STATE`; `present_tex` must
/// be null or a valid `OunceTexture`.
pub(crate) unsafe fn on_present(frame_num: u32, present_tex: *mut OunceTexture) {
    if !DIAG_CHECKED_ARM.swap(true, Ordering::AcqRel) {
        if let Some((target, count)) = check_and_consume_arm_file() {
            *DIAG_STATE.lock() = Some(DiagFrameState::new(target, count));
            DIAG_ARMED.store(true, Ordering::Release);
            log_rust(format_args!("[diag_frame] ARMED target_frame={} count={}", target, count));
        }
    }
    if !DIAG_ARMED.load(Ordering::Acquire) && !is_capturing() {
        return;
    }

    let action = {
        let mut g = DIAG_STATE.lock();
        match g.as_mut() {
            Some(ds) if !ds.done && !ds.active && frame_num == ds.target_frame => {
                ds.events.clear();
                ds.samples.clear();
                ds.dummy_notes.clear();
                ds.total_draws = 0;
                ds.total_dispatches = 0;
                ds.cur_frame = frame_num;
                ds.active = true;
                DIAG_CAPTURING.store(true, Ordering::Release);
                1u8
            }
            Some(ds) if ds.active && frame_num > ds.cur_frame => 2u8,
            _ => 0u8,
        }
    };

    if action == 1 {
        log_rust(format_args!("[diag_frame] CAPTURE START frame={}", frame_num));
    } else if action == 2 {
        sample_present_tex(present_tex);
        enum Finish {
            NextFrame(u32),
            Done(String, u32),
        }
        let outcome = {
            let mut g = DIAG_STATE.lock();
            g.as_mut().map(|ds| {
                let _ = writeln!(ds.combined_report, "\n=== FRAME {} ===", ds.cur_frame);
                ds.combined_report.push_str(&ds.format_report());
                ds.frames_captured = ds.frames_captured.saturating_add(1);
                if ds.frames_captured < ds.frame_count {
                    ds.events.clear();
                    ds.samples.clear();
                    ds.dummy_notes.clear();
                    ds.total_draws = 0;
                    ds.total_dispatches = 0;
                    ds.cur_frame = frame_num;
                    Finish::NextFrame(frame_num)
                } else {
                    ds.active = false;
                    ds.done = true;
                    let report = core::mem::take(&mut ds.combined_report);
                    ds.events = Vec::new();
                    ds.samples = Vec::new();
                    ds.dummy_notes = Vec::new();
                    Finish::Done(report, ds.frames_captured)
                }
            })
        };
        match outcome {
            Some(Finish::NextFrame(next)) => {
                log_rust(format_args!("[diag_frame] CAPTURE NEXT frame={}", next));
            }
            Some(Finish::Done(report, frames)) => {
                DIAG_CAPTURING.store(false, Ordering::Release);
                DIAG_ARMED.store(false, Ordering::Release);
                write_report_file(&report);
                log_rust(format_args!(
                    "[diag_frame] SAVED sdmc:/kanso/diag_frame.txt (frames={}, bytes={})",
                    frames,
                    report.len()
                ));
            }
            None => {}
        }
    }
}

const MAX_DUMMY_NOTES: usize = 24;

/// Records why a sampled texture binding fell back to `dummy_view` during active diagnostic capture.
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_dummy_tex(
    stage: u8,
    binding: u32,
    nvn_slot: i32,
    kind: u8,
    handle: u64,
    tex_key: u64,
    vk_img: u64,
    layout: u32,
    vk_fmt: u32,
    w: i32,
    h: i32,
    rt0_key: u64,
    rt0_img: u64,
    active_rt: bool,
    has_view: bool,
    why: &str,
) {
    if !is_capturing() {
        return;
    }
    let mut g = DIAG_STATE.lock();
    let Some(ref mut ds) = *g else {
        return;
    };
    if !ds.active || ds.dummy_notes.len() >= MAX_DUMMY_NOTES {
        return;
    }
    let ev_idx = ds.next_idx();
    let mut line = String::new();
    let _ = write!(
        line,
        "ev={ev_idx} st={stage} b={binding} slot={nvn_slot} k={kind} h=0x{handle:x} tex=0x{tex_key:x} img=0x{vk_img:x} lay={layout} fmt={vk_fmt} {w}x{h} rt0=0x{rt0_key:x}/0x{rt0_img:x} act_rt={} hv={} why=\"{why}\"",
        active_rt as u8, has_view as u8
    );
    ds.dummy_notes.push(line);
}

fn push_event(is_draw: bool, build: impl FnOnce(u32) -> DiagEvent) {
    if !is_capturing() {
        return;
    }
    let mut g = DIAG_STATE.lock();
    let Some(ref mut ds) = *g else {
        return;
    };
    if !ds.active {
        return;
    }
    let idx = ds.next_idx();
    if is_draw {
        ds.total_draws = ds.total_draws.saturating_add(1);
    } else {
        ds.total_dispatches = ds.total_dispatches.saturating_add(1);
    }
    if ds.events.len() < MAX_EVENTS {
        ds.events.push(build(idx));
    }
}

/// Records a graphics draw call into the active diagnostic frame capture (capped at 512 events).
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_draw(
    vs_hash: [u8; 8],
    fs_hash: [u8; 8],
    gs_hash: [u8; 8],
    rt_w: u32,
    rt_h: u32,
    num_colors: usize,
    c0_fmt: u32,
    has_depth: bool,
    depth_layout: u32,
    dummy_buf_hits: u32,
    dummy_tex_hits: u32,
) {
    push_event(true, |idx| DiagEvent::Draw {
        idx,
        vs: vs_hash,
        fs: fs_hash,
        gs: gs_hash,
        rt_w,
        rt_h,
        cols: num_colors,
        c0_fmt,
        has_depth,
        depth_lay: depth_layout,
        dummy_buf: dummy_buf_hits,
        dummy_tex: dummy_tex_hits,
    });
}

/// Records a compute dispatch into the active diagnostic frame capture (capped at 512 events).
pub(crate) fn record_dispatch(cs_hash: [u8; 8], gx: u32, gy: u32, gz: u32, dummy_buf_hits: u32, dummy_tex_hits: u32) {
    push_event(false, |idx| DiagEvent::Dispatch {
        idx,
        cs: cs_hash,
        gx,
        gy,
        gz,
        dummy_buf: dummy_buf_hits,
        dummy_tex: dummy_tex_hits,
    });
}

unsafe fn record_sample_copy_locked(
    cmd: VkCommandBuffer,
    tex: *mut OunceTexture,
    bpp: usize,
) -> Option<(*mut u8, usize, u32, u32)> {
    let t = &*tex;
    let (w, h) = (t.width.max(1) as u32, t.height.max(1) as u32);
    let (sw, sh) = (w.min(SAMPLE_BOX_MAX), h.min(SAMPLE_BOX_MAX));
    let sx = (w / 2).saturating_sub(sw / 2).min(w - sw) as i32;
    let sy = (h / 2).saturating_sub(sh / 2).min(h - sh) as i32;
    let total = (sw as usize) * (sh as usize) * bpp;
    let (cap_ptr, cap_buf) = ensure_cap_buffer_locked(total)?;

    let prev = t.current_layout();
    cmd_transition_tex(cmd, tex, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    let bic = VkBufferImageCopy {
        bufferOffset: 0,
        bufferRowLength: 0,
        bufferImageHeight: 0,
        imageSubresource: VkImageSubresourceLayers {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            mipLevel: 0,
            baseArrayLayer: 0,
            layerCount: 1,
        },
        imageOffset: VkOffset3D { x: sx, y: sy, z: 0 },
        imageExtent: VkExtent3D { width: sw, height: sh, depth: 1 },
    };
    vkCmdCopyImageToBuffer(cmd, t.vk_img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, cap_buf, 1, &bic);
    let dst_lay = if prev == VK_IMAGE_LAYOUT_UNDEFINED { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL } else { prev };
    cmd_transition_tex(cmd, tex, dst_lay);
    Some((cap_ptr, total, sw, sh))
}

/// Synchronously reads back a centered up-to-16x16 region of `tex` during active capture and records
/// its `PixelStats` under `end_rp_c<color_idx>`.
///
/// # Safety
/// Caller must hold `WORK_LOCK` and `SHIM_LOCK`, with no `DIAG_FRAME` or `OVK_VK`/`WORK_STATE` locks
/// held. `tex` must be null or a valid `OunceTexture`.
pub(crate) unsafe fn sample_color_target_locked(
    sc: &mut OvkSubmitCtx,
    tex: *mut OunceTexture,
    eff_fmt: u32,
    slot: u8,
    color_idx: usize,
) {
    if !is_capturing() || tex.is_null() || sc.cmd.is_null() || DEVICE_LOST.load(Ordering::Acquire) {
        return;
    }
    if IN_SAMPLE.swap(true, Ordering::AcqRel) {
        return;
    }
    let _in_sample = InSampleGuard;

    let t = &*tex;
    if t.is_depth || t.vk_img == VK_NULL_HANDLE || t.width <= 0 || t.height <= 0 {
        return;
    }
    let Some(bpp) = format_bpp(t.vk_format) else {
        return;
    };
    let (tex_key, tex_w, tex_h, vk_format) = (t.key_obj, t.width as u32, t.height as u32, t.vk_format);
    let tag = RT_TAGS.get(color_idx).copied().unwrap_or("end_rp_c?");
    {
        let g = DIAG_STATE.lock();
        let Some(ref ds) = *g else {
            return;
        };
        if !ds.active || ds.samples.len() >= MAX_SAMPLES {
            return;
        }
    }

    flush_work_cmd_locked(sc, true);
    let Some((cap_ptr, total, sw, sh)) = record_sample_copy_locked(sc.cmd, tex, bpp) else {
        return;
    };
    flush_work_cmd_locked(sc, true);

    if let Some(stats) = compute_pixel_stats(vk_format, core::slice::from_raw_parts(cap_ptr, total)) {
        let mut g = DIAG_STATE.lock();
        if let Some(ref mut ds) = *g {
            if ds.active {
                ds.push_sample(tag, tex_key, vk_format, eff_fmt, slot, tex_w, tex_h, sw, sh, stats);
            }
        }
    }
}

fn format_bpp(vk_format: u32) -> Option<usize> {
    match vk_format {
        9 => Some(1),
        16 | 76 => Some(2),
        37 | 43 | 44 | 50 | 64 | 83 | VK_FORMAT_B10G11R11_UFLOAT_PACK32 => Some(4),
        97 => Some(8),
        _ => None,
    }
}

/// Converts an IEEE 754 binary16 bit pattern to `f32`.
pub(crate) fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let mant = (bits & 0x03FF) as u32;
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let val = (mant as f32) * f32::from_bits((127 - 24) << 23);
        return if sign != 0 { -val } else { val };
    }
    if exp == 31 {
        return f32::from_bits(sign | if mant == 0 { 0x7F80_0000 } else { 0x7FC0_0000 | (mant << 13) });
    }
    f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13))
}

fn ufloat_to_f32(raw: u32, mant_bits: u32) -> f32 {
    let exp = (raw >> mant_bits) & 0x1F;
    let mant = raw & ((1u32 << mant_bits) - 1);
    if exp == 0 {
        return if mant == 0 { 0.0 } else { (mant as f32) * f32::from_bits((127 - 14 - mant_bits) << 23) };
    }
    if exp == 31 {
        return if mant == 0 { f32::INFINITY } else { f32::from_bits(0x7FC0_0000 | (mant << (23 - mant_bits))) };
    }
    f32::from_bits(((exp + 112) << 23) | (mant << (23 - mant_bits)))
}

/// Decodes a packed `VK_FORMAT_B10G11R11_UFLOAT_PACK32` word into `(r, g, b)`.
pub(crate) fn r11g11b10f_to_rgb(packed: u32) -> (f32, f32, f32) {
    (
        ufloat_to_f32(packed & 0x7FF, 6),
        ufloat_to_f32((packed >> 11) & 0x7FF, 6),
        ufloat_to_f32((packed >> 22) & 0x3FF, 5),
    )
}

/// Computes pixel statistics for supported color formats (`9`, `16`, `37`, `43`, `44`, `50`, `64`, `76`, `83`, `97`, `122`).
pub(crate) fn compute_pixel_stats(vk_format: u32, bytes: &[u8]) -> Option<PixelStats> {
    let bpp = format_bpp(vk_format)?;
    let count = bytes.len() / bpp;
    if count == 0 {
        return None;
    }
    let (mut nan_cnt, mut inf_cnt, mut nonzero_cnt, mut finite_cnt) = (0u32, 0u32, 0u32, 0u32);
    let (mut min_lum, mut max_lum) = (0.0f32, 0.0f32);
    let (mut sum_r, mut sum_g, mut sum_b) = (0.0f64, 0.0f64, 0.0f64);

    for px in bytes.chunks_exact(bpp) {
        let (r, g, b, has_nan, has_inf) = match vk_format {
            9 => {
                let r = px[0] as f32 / 255.0;
                (r, r, r, false, false)
            }
            16 => (px[0] as f32 / 255.0, px[1] as f32 / 255.0, 0.0, false, false),
            37 | 43 => (px[0] as f32 / 255.0, px[1] as f32 / 255.0, px[2] as f32 / 255.0, false, false),
            44 | 50 => (px[2] as f32 / 255.0, px[1] as f32 / 255.0, px[0] as f32 / 255.0, false, false),
            64 => {
                let w = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                (
                    (w & 0x3FF) as f32 / 1023.0,
                    ((w >> 10) & 0x3FF) as f32 / 1023.0,
                    ((w >> 20) & 0x3FF) as f32 / 1023.0,
                    false,
                    false,
                )
            }
            76 => {
                let r = f16_to_f32(u16::from_le_bytes([px[0], px[1]]));
                let nan = r.is_nan();
                (r, 0.0, 0.0, nan, !nan && r.is_infinite())
            }
            83 => {
                let r = f16_to_f32(u16::from_le_bytes([px[0], px[1]]));
                let g = f16_to_f32(u16::from_le_bytes([px[2], px[3]]));
                let nan = r.is_nan() || g.is_nan();
                (r, g, 0.0, nan, !nan && (r.is_infinite() || g.is_infinite()))
            }
            97 => {
                let (r, g, b, a) = (
                    f16_to_f32(u16::from_le_bytes([px[0], px[1]])),
                    f16_to_f32(u16::from_le_bytes([px[2], px[3]])),
                    f16_to_f32(u16::from_le_bytes([px[4], px[5]])),
                    f16_to_f32(u16::from_le_bytes([px[6], px[7]])),
                );
                let nan = r.is_nan() || g.is_nan() || b.is_nan() || a.is_nan();
                (r, g, b, nan, !nan && (r.is_infinite() || g.is_infinite() || b.is_infinite() || a.is_infinite()))
            }
            VK_FORMAT_B10G11R11_UFLOAT_PACK32 => {
                let (r, g, b) = r11g11b10f_to_rgb(u32::from_le_bytes([px[0], px[1], px[2], px[3]]));
                let nan = r.is_nan() || g.is_nan() || b.is_nan();
                (r, g, b, nan, !nan && (r.is_infinite() || g.is_infinite() || b.is_infinite()))
            }
            _ => return None,
        };
        if has_nan {
            nan_cnt += 1;
            continue;
        }
        if has_inf {
            inf_cnt += 1;
            continue;
        }
        if r != 0.0 || g != 0.0 || b != 0.0 {
            nonzero_cnt += 1;
        }
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        if finite_cnt == 0 {
            min_lum = lum;
            max_lum = lum;
        } else {
            min_lum = min_lum.min(lum);
            max_lum = max_lum.max(lum);
        }
        sum_r += r as f64;
        sum_g += g as f64;
        sum_b += b as f64;
        finite_cnt += 1;
    }

    let (avg_r, avg_g, avg_b) = if finite_cnt > 0 {
        let n = finite_cnt as f64;
        ((sum_r / n) as f32, (sum_g / n) as f32, (sum_b / n) as f32)
    } else {
        (0.0, 0.0, 0.0)
    };
    Some(PixelStats { pixels: count as u32, nan_cnt, inf_cnt, nonzero_cnt, min_lum, max_lum, avg_r, avg_g, avg_b })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_arm_target_frame_handles_defaults_and_valid_values() {
        assert_eq!(parse_arm_target_frame(b""), 300);
        assert_eq!(parse_arm_target_frame(b"   \r\n\0"), 300);
        assert_eq!(parse_arm_target_frame(b"0"), 300);
        assert_eq!(parse_arm_target_frame(b"abc"), 300);
        assert_eq!(parse_arm_target_frame(b"120 abc"), 300);
        assert_eq!(parse_arm_target_frame(b"999999999999999"), 300);
        assert_eq!(parse_arm_target_frame(b"1"), 1);
        assert_eq!(parse_arm_target_frame(b"  42\n\0"), 42);
    }

    #[test]
    fn compute_pixel_stats_rgba8_and_bgra8() {
        let rgba = [0u8, 0, 0, 255, 255, 0, 0, 255, 0, 255, 0, 255, 255, 255, 255, 255];
        let st = compute_pixel_stats(37, &rgba).unwrap();
        assert_eq!((st.pixels, st.nonzero_cnt, st.nan_cnt, st.inf_cnt), (4, 3, 0, 0));
        assert!((st.min_lum - 0.0).abs() < 1e-6 && (st.max_lum - 1.0).abs() < 1e-5);
        assert!((st.avg_r - 0.5).abs() < 1e-5 && (st.avg_g - 0.5).abs() < 1e-5 && (st.avg_b - 0.25).abs() < 1e-5);
        assert_eq!(compute_pixel_stats(43, &rgba), Some(st));

        let bgra = [0u8, 0, 255, 255, 255, 0, 0, 255];
        let st_b = compute_pixel_stats(44, &bgra).unwrap();
        assert_eq!((st_b.pixels, st_b.nonzero_cnt), (2, 2));
        assert!((st_b.avg_r - 0.5).abs() < 1e-5 && st_b.avg_g.abs() < 1e-5 && (st_b.avg_b - 0.5).abs() < 1e-5);
        assert_eq!(compute_pixel_stats(50, &bgra), Some(st_b));
    }

    #[test]
    fn compute_pixel_stats_rgba16f_normal_nan_and_inf() {
        assert_eq!((f16_to_f32(0x3C00), f16_to_f32(0xBC00), f16_to_f32(0x3800)), (1.0, -1.0, 0.5));
        assert!(f16_to_f32(0x7E00).is_nan());
        assert_eq!((f16_to_f32(0x7C00), f16_to_f32(0xFC00)), (f32::INFINITY, f32::NEG_INFINITY));

        let mut bytes = Vec::new();
        for px in [
            [0x3C00u16, 0x3800, 0x3400, 0x3C00],
            [0x0000, 0x0000, 0x0000, 0x3C00],
            [0x3C00, 0x7E00, 0x0000, 0x3C00],
            [0x3C00, 0x0000, 0x7C00, 0x3C00],
        ] {
            for w in px {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
        }
        let st = compute_pixel_stats(97, &bytes).unwrap();
        assert_eq!((st.pixels, st.nan_cnt, st.inf_cnt, st.nonzero_cnt), (4, 1, 1, 1));
        assert!((st.avg_r - 0.5).abs() < 1e-5 && (st.avg_g - 0.25).abs() < 1e-5 && (st.avg_b - 0.125).abs() < 1e-5);
        assert!(st.min_lum.abs() < 1e-6);
        assert!((st.max_lum - (0.2126 + 0.7152 * 0.5 + 0.0722 * 0.25)).abs() < 1e-5);
    }

    #[test]
    fn parse_arm_spec_handles_single_multi_and_invalid() {
        assert_eq!(parse_arm_spec(b""), (300, 1));
        assert_eq!(parse_arm_spec(b"42"), (42, 1));
        assert_eq!(parse_arm_spec(b"  3400 2 \n\0"), (3400, 2));
        assert_eq!(parse_arm_spec(b"3400 9"), (3400, 4));
        assert_eq!(parse_arm_spec(b"3400 0"), (300, 1));
        assert_eq!(parse_arm_spec(b"120 abc"), (300, 1));
        assert_eq!(parse_arm_spec(b"3400 2 3"), (300, 1));
    }

    #[test]
    fn compute_pixel_stats_extended_formats() {
        // Format 9: R8_UNORM
        let r8 = [0u8, 255u8];
        let st9 = compute_pixel_stats(9, &r8).unwrap();
        assert_eq!((st9.pixels, st9.nonzero_cnt), (2, 1));
        assert!((st9.avg_r - 0.5).abs() < 1e-5 && (st9.avg_g - 0.5).abs() < 1e-5 && (st9.avg_b - 0.5).abs() < 1e-5);

        // Format 16: R8G8_UNORM
        let rg8 = [255u8, 0, 0, 255];
        let st16 = compute_pixel_stats(16, &rg8).unwrap();
        assert_eq!((st16.pixels, st16.nonzero_cnt), (2, 2));
        assert!((st16.avg_r - 0.5).abs() < 1e-5 && (st16.avg_g - 0.5).abs() < 1e-5 && st16.avg_b.abs() < 1e-5);

        // Format 64: A2B10G10R10_UNORM_PACK32
        let p0: u32 = 1023 | (512 << 20); // R=1.0, G=0, B=512/1023
        let p1: u32 = 1023 << 10; // R=0, G=1.0, B=0
        let mut b64 = Vec::new();
        b64.extend_from_slice(&p0.to_le_bytes());
        b64.extend_from_slice(&p1.to_le_bytes());
        let st64 = compute_pixel_stats(64, &b64).unwrap();
        assert_eq!((st64.pixels, st64.nonzero_cnt), (2, 2));
        assert!((st64.avg_r - 0.5).abs() < 1e-4 && (st64.avg_g - 0.5).abs() < 1e-4);
        assert!((st64.avg_b - (512.0 / 1023.0 / 2.0)).abs() < 1e-4);

        // Format 76: R16_SFLOAT
        let mut b76 = Vec::new();
        for w in [0x3C00u16, 0x0000, 0x7E00, 0x7C00] {
            b76.extend_from_slice(&w.to_le_bytes());
        }
        let st76 = compute_pixel_stats(76, &b76).unwrap();
        assert_eq!((st76.pixels, st76.nan_cnt, st76.inf_cnt, st76.nonzero_cnt), (4, 1, 1, 1));
        assert!((st76.avg_r - 0.5).abs() < 1e-5 && st76.avg_g.abs() < 1e-5 && st76.avg_b.abs() < 1e-5);

        // Format 83: R16G16_SFLOAT
        let mut b83 = Vec::new();
        for w in [0x3C00u16, 0x3800, 0x0000, 0x7C00] {
            b83.extend_from_slice(&w.to_le_bytes());
        }
        let st83 = compute_pixel_stats(83, &b83).unwrap();
        assert_eq!((st83.pixels, st83.nan_cnt, st83.inf_cnt, st83.nonzero_cnt), (2, 0, 1, 1));
        assert!((st83.avg_r - 1.0).abs() < 1e-5 && (st83.avg_g - 0.5).abs() < 1e-5 && st83.avg_b.abs() < 1e-5);
    }

    #[test]
    fn compute_pixel_stats_r11g11b10f_and_unsupported() {
        let p0: u32 = 0x3C0 | (0x380 << 11) | (0x1A0 << 22);
        assert_eq!(r11g11b10f_to_rgb(p0), (1.0, 0.5, 0.25));
        assert_eq!(r11g11b10f_to_rgb(31 << 6).0, f32::INFINITY);
        assert!(r11g11b10f_to_rgb((31 << 6) | 1).0.is_nan());

        let mut bytes = Vec::new();
        bytes.extend_from_slice(&p0.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let st = compute_pixel_stats(122, &bytes).unwrap();
        assert_eq!((st.pixels, st.nonzero_cnt, st.nan_cnt, st.inf_cnt), (2, 1, 0, 0));
        assert!((st.avg_r - 0.5).abs() < 1e-5 && (st.avg_g - 0.25).abs() < 1e-5 && (st.avg_b - 0.125).abs() < 1e-5);
        assert_eq!(compute_pixel_stats(126, &bytes), None);
        assert_eq!(compute_pixel_stats(37, &[]), None);
    }
}
