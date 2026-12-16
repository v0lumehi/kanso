#![allow(dead_code)]

use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::ptr::null;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use kanso_vk::cmd_ir::OVK_FIF;

use crate::ffi_switch::{close, open, read, O_RDONLY};
use crate::ovk_nvn::OVK_VK;
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_locked};
use crate::vk_ffi::{
    vkCmdResetQueryPool, vkCmdWriteTimestamp, vkCreateQueryPool, vkGetPhysicalDeviceProperties, vkGetQueryPoolResults,
    VkCommandBuffer, VkDevice, VkPhysicalDeviceProperties, VkQueryPool, VkQueryPoolCreateInfo, VK_NULL_HANDLE,
    VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_QUERY_RESULT_64_BIT,
    VK_QUERY_TYPE_TIMESTAMP, VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, VK_SUCCESS,
};

const QUERIES_PER_SLOT: u32 = 256;
const MAX_SPANS_PER_SLOT: usize = 120;
const MAX_BATCHES: u32 = 4;
const DEFAULT_TARGET_FRAME: u32 = 1500;

static CHECKED: AtomicBool = AtomicBool::new(false);
static ARMED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static ANY_SLOT_PENDING: AtomicBool = AtomicBool::new(false);

#[inline(always)]
pub(crate) fn is_any_slot_pending() -> bool {
    ANY_SLOT_PENDING.load(Ordering::Relaxed)
}
static TARGET_FRAME: AtomicU32 = AtomicU32::new(DEFAULT_TARGET_FRAME);

#[derive(Clone, Copy, Debug, Default)]
struct GpuSpan {
    is_compute: bool,
    q_start: u32,
    q_end: u32,
    w: u32,
    h: u32,
    cols: u8,
    has_depth: bool,
    dlay: u32,
    draws: u32,
    shader_hash: u64,
    vs_hash: u64,
    any_dw: bool,
    any_sw: bool,
    verts: u64,
    gx: u32,
    gy: u32,
    gz: u32,
}

struct GpuProfState {
    init_tried: bool,
    qp: VkQueryPool,
    ts_ns: f32,
    batches_left: u32,
    slot_active: [bool; OVK_FIF],
    slot_ended: [bool; OVK_FIF],
    slot_seq: [u64; OVK_FIF],
    slot_q_used: [u32; OVK_FIF],
    slot_open_span: [Option<usize>; OVK_FIF],
    slot_spans: [Vec<GpuSpan>; OVK_FIF],
}

impl GpuProfState {
    const fn new() -> Self {
        Self {
            init_tried: false,
            qp: VK_NULL_HANDLE,
            ts_ns: 0.0,
            batches_left: MAX_BATCHES,
            slot_active: [false; OVK_FIF],
            slot_ended: [false; OVK_FIF],
            slot_seq: [0; OVK_FIF],
            slot_q_used: [0; OVK_FIF],
            slot_open_span: [None; OVK_FIF],
            slot_spans: [const { Vec::new() }; OVK_FIF],
        }
    }
}

unsafe impl Send for GpuProfState {}

static PROF: SpinLock<GpuProfState> = SpinLock::new_ranked(GpuProfState::new(), "GPU_PROF", 37);

fn parse_target_frame(buf: &[u8]) -> u32 {
    let s = core::str::from_utf8(buf).unwrap_or("").trim();
    s.parse::<u32>().ok().filter(|&v| v > 0).unwrap_or(DEFAULT_TARGET_FRAME)
}

#[inline(always)]
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub(crate) unsafe fn on_present(frame: u32) {
    if !CHECKED.swap(true, Ordering::AcqRel) {
        let guard = kanso_shims_tls_enter();
        let fd = open(c"sdmc:/kanso/gpu_prof".as_ptr() as *const c_char, O_RDONLY, 0);
        let target_opt = if fd >= 0 {
            let mut buf = [0u8; 32];
            let n = read(fd, buf.as_mut_ptr() as *mut c_void, buf.len());
            close(fd);
            Some(if n > 0 { parse_target_frame(&buf[..n as usize]) } else { DEFAULT_TARGET_FRAME })
        } else {
            None
        };
        kanso_shims_tls_exit(guard);
        if let Some(target) = target_opt {
            TARGET_FRAME.store(target, Ordering::Relaxed);
            ARMED.store(true, Ordering::Release);
            log_rust(format_args!("[gpu-prof] armed for frame {target}"));
        }
    }
    if ARMED.load(Ordering::Relaxed) && frame >= TARGET_FRAME.load(Ordering::Relaxed) {
        ARMED.store(false, Ordering::Release);
        ACTIVE.store(true, Ordering::Release);
        log_rust(format_args!("[gpu-prof] activated at frame {frame}"));
    }
}

pub(crate) unsafe fn on_batch_begin(slot: usize, cmd: VkCommandBuffer) {
    if !is_active() || cmd.is_null() || slot >= OVK_FIF {
        return;
    }
    let need_init = !PROF.lock().init_tried;
    if need_init {
        let (dev, phys) = {
            let vk = OVK_VK.lock();
            (vk.dev, vk.phys)
        };
        if !dev.is_null() && !phys.is_null() {
            let mut props = VkPhysicalDeviceProperties::default();
            vkGetPhysicalDeviceProperties(phys, &mut props);
            let ts_ns = props.limits.timestampPeriod;
            let mut qp = VK_NULL_HANDLE;
            if ts_ns > 0.0 {
                let qpci = VkQueryPoolCreateInfo {
                    sType: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                    pNext: null(),
                    flags: 0,
                    queryType: VK_QUERY_TYPE_TIMESTAMP,
                    queryCount: (OVK_FIF as u32) * QUERIES_PER_SLOT,
                    pipelineStatistics: 0,
                };
                if vkCreateQueryPool(dev, &qpci, null(), &mut qp) != VK_SUCCESS {
                    qp = VK_NULL_HANDLE;
                }
            }
            let mut st = PROF.lock();
            st.init_tried = true;
            st.ts_ns = ts_ns;
            st.qp = qp;
        }
    }

    let qp = {
        let mut st = PROF.lock();
        if st.batches_left == 0 || st.qp == VK_NULL_HANDLE || st.ts_ns <= 0.0 {
            ACTIVE.store(false, Ordering::Release);
            return;
        }
        st.batches_left -= 1;
        if st.batches_left == 0 {
            ACTIVE.store(false, Ordering::Release);
        }
        st.slot_spans[slot].clear();
        st.slot_open_span[slot] = None;
        st.slot_active[slot] = true;
        st.slot_ended[slot] = false;
        st.slot_seq[slot] = 0;
        st.slot_q_used[slot] = 1;
        ANY_SLOT_PENDING.store(true, Ordering::Release);
        st.qp
    };
    let qbase = (slot as u32) * QUERIES_PER_SLOT;
    vkCmdResetQueryPool(cmd, qp, qbase, QUERIES_PER_SLOT);
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, qp, qbase);
}

pub(crate) unsafe fn on_rp_begin(
    slot: usize,
    cmd: VkCommandBuffer,
    w: u32,
    h: u32,
    cols: u8,
    has_depth: bool,
    dlay: u32,
) {
    if !is_active() && !ANY_SLOT_PENDING.load(Ordering::Relaxed) {
        return;
    }
    if cmd.is_null() || slot >= OVK_FIF {
        return;
    }
    let query = {
        let mut st = PROF.lock();
        if !st.slot_active[slot] || st.qp == VK_NULL_HANDLE {
            return;
        }
        if st.slot_q_used[slot] + 3 > QUERIES_PER_SLOT || st.slot_spans[slot].len() >= MAX_SPANS_PER_SLOT {
            return;
        }
        let q = st.slot_q_used[slot];
        st.slot_q_used[slot] += 1;
        let idx = st.slot_spans[slot].len();
        st.slot_spans[slot].push(GpuSpan {
            is_compute: false,
            q_start: q,
            q_end: q,
            w,
            h,
            cols,
            has_depth,
            dlay,
            draws: 0,
            shader_hash: 0,
            vs_hash: 0,
            any_dw: false,
            any_sw: false,
            verts: 0,
            gx: 0,
            gy: 0,
            gz: 0,
        });
        st.slot_open_span[slot] = Some(idx);
        (st.qp, (slot as u32) * QUERIES_PER_SLOT + q)
    };
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, query.0, query.1);
}

pub(crate) fn on_draw(slot: usize, vs_hash: u64, fs_hash: u64, dw: bool, sw: bool, verts: u64) {
    if !ANY_SLOT_PENDING.load(Ordering::Relaxed) || slot >= OVK_FIF {
        return;
    }
    let mut st = PROF.lock();
    if !st.slot_active[slot] {
        return;
    }
    if let Some(idx) = st.slot_open_span[slot] {
        if let Some(sp) = st.slot_spans[slot].get_mut(idx) {
            sp.draws = sp.draws.saturating_add(1);
            sp.any_dw |= dw;
            sp.any_sw |= sw;
            sp.verts = sp.verts.saturating_add(verts);
            if sp.vs_hash == 0 && vs_hash != 0 {
                sp.vs_hash = vs_hash;
            }
            if sp.shader_hash == 0 && fs_hash != 0 {
                sp.shader_hash = fs_hash;
            }
        }
    }
}

pub(crate) unsafe fn on_rp_end(slot: usize, cmd: VkCommandBuffer) {
    if !ANY_SLOT_PENDING.load(Ordering::Relaxed) || cmd.is_null() || slot >= OVK_FIF {
        return;
    }
    let query = {
        let mut st = PROF.lock();
        if !st.slot_active[slot] || st.qp == VK_NULL_HANDLE {
            return;
        }
        let Some(idx) = st.slot_open_span[slot].take() else {
            return;
        };
        if st.slot_q_used[slot] + 1 >= QUERIES_PER_SLOT {
            return;
        }
        let q = st.slot_q_used[slot];
        st.slot_q_used[slot] += 1;
        if let Some(sp) = st.slot_spans[slot].get_mut(idx) {
            sp.q_end = q;
        }
        (st.qp, (slot as u32) * QUERIES_PER_SLOT + q)
    };
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, query.0, query.1);
}

pub(crate) unsafe fn on_dispatch_begin(
    slot: usize,
    cmd: VkCommandBuffer,
    gx: u32,
    gy: u32,
    gz: u32,
    cs_hash: u64,
) -> Option<usize> {
    if !ANY_SLOT_PENDING.load(Ordering::Relaxed) || cmd.is_null() || slot >= OVK_FIF {
        return None;
    }
    let (qp, abs_q, idx) = {
        let mut st = PROF.lock();
        if !st.slot_active[slot] || st.qp == VK_NULL_HANDLE {
            return None;
        }
        if st.slot_q_used[slot] + 3 > QUERIES_PER_SLOT || st.slot_spans[slot].len() >= MAX_SPANS_PER_SLOT {
            return None;
        }
        let q = st.slot_q_used[slot];
        st.slot_q_used[slot] += 1;
        let idx = st.slot_spans[slot].len();
        st.slot_spans[slot].push(GpuSpan {
            is_compute: true,
            q_start: q,
            q_end: q,
            w: 0,
            h: 0,
            cols: 0,
            has_depth: false,
            dlay: 0,
            draws: 1,
            shader_hash: cs_hash,
            vs_hash: 0,
            any_dw: false,
            any_sw: false,
            verts: 0,
            gx,
            gy,
            gz,
        });
        (st.qp, (slot as u32) * QUERIES_PER_SLOT + q, idx)
    };
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, qp, abs_q);
    Some(idx)
}

pub(crate) unsafe fn on_dispatch_end(slot: usize, cmd: VkCommandBuffer, idx: Option<usize>) {
    let Some(idx) = idx else {
        return;
    };
    if !ANY_SLOT_PENDING.load(Ordering::Relaxed) || cmd.is_null() || slot >= OVK_FIF {
        return;
    }
    let query = {
        let mut st = PROF.lock();
        if !st.slot_active[slot] || st.qp == VK_NULL_HANDLE || st.slot_q_used[slot] + 1 >= QUERIES_PER_SLOT {
            return;
        }
        let q = st.slot_q_used[slot];
        st.slot_q_used[slot] += 1;
        if let Some(sp) = st.slot_spans[slot].get_mut(idx) {
            sp.q_end = q;
        }
        (st.qp, (slot as u32) * QUERIES_PER_SLOT + q)
    };
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, query.0, query.1);
}

pub(crate) unsafe fn on_batch_end(slot: usize, cmd: VkCommandBuffer, seq: u64) {
    if !ANY_SLOT_PENDING.load(Ordering::Relaxed) || cmd.is_null() || slot >= OVK_FIF {
        return;
    }
    let query = {
        let mut st = PROF.lock();
        if !st.slot_active[slot] || st.qp == VK_NULL_HANDLE {
            return;
        }
        let q = st.slot_q_used[slot].min(QUERIES_PER_SLOT - 1);
        st.slot_q_used[slot] = q + 1;
        st.slot_seq[slot] = seq;
        st.slot_ended[slot] = true;
        (st.qp, (slot as u32) * QUERIES_PER_SLOT + q)
    };
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, query.0, query.1);
}

fn summarize_spans(timestamps: &[u64], ts_ns: f32, spans: &[GpuSpan]) -> (f64, f64, f64, Vec<(f64, GpuSpan)>) {
    if timestamps.len() < 2 || ts_ns <= 0.0 {
        return (0.0, 0.0, 0.0, Vec::new());
    }
    let scale = (ts_ns as f64) / 1_000_000.0;
    let total_ms = timestamps[timestamps.len() - 1].saturating_sub(timestamps[0]) as f64 * scale;
    let mut rp_ms = 0.0;
    let mut cs_ms = 0.0;
    let mut timed = Vec::with_capacity(spans.len());
    for &sp in spans {
        let s = sp.q_start as usize;
        let e = sp.q_end as usize;
        if e > s && e < timestamps.len() {
            let ms = timestamps[e].saturating_sub(timestamps[s]) as f64 * scale;
            if sp.is_compute {
                cs_ms += ms;
            } else {
                rp_ms += ms;
            }
            timed.push((ms, sp));
        }
    }
    timed.sort_by(|a, b| b.0.total_cmp(&a.0));
    (total_ms, rp_ms, cs_ms, timed)
}

pub(crate) unsafe fn on_slot_completed(slot: usize, dev: VkDevice) {
    if !ANY_SLOT_PENDING.load(Ordering::Relaxed) || dev.is_null() || slot >= OVK_FIF {
        return;
    }
    let taken = {
        let mut st = PROF.lock();
        if !st.slot_active[slot] {
            return;
        }
        st.slot_active[slot] = false;
        let ended = st.slot_ended[slot];
        st.slot_ended[slot] = false;
        let q_used = st.slot_q_used[slot];
        let seq = st.slot_seq[slot];
        let qp = st.qp;
        let ts_ns = st.ts_ns;
        let spans = core::mem::take(&mut st.slot_spans[slot]);
        let any_left = st.slot_active.iter().any(|&a| a) || (st.batches_left > 0 && is_active());
        if !any_left {
            ANY_SLOT_PENDING.store(false, Ordering::Release);
        }
        if !ended || qp == VK_NULL_HANDLE || q_used < 2 {
            return;
        }
        (qp, ts_ns, q_used, seq, spans)
    };
    let (qp, ts_ns, q_used, seq, spans) = taken;
    let qbase = (slot as u32) * QUERIES_PER_SLOT;
    let mut ts = [0u64; QUERIES_PER_SLOT as usize];
    let rc = vkGetQueryPoolResults(
        dev,
        qp,
        qbase,
        q_used,
        (q_used as usize) * core::mem::size_of::<u64>(),
        ts.as_mut_ptr() as *mut c_void,
        8,
        VK_QUERY_RESULT_64_BIT,
    );
    if rc != VK_SUCCESS {
        log_rust_locked(format_args!("[gpu-prof] batch #{seq} vkGetQueryPoolResults rc={rc}"));
        return;
    }
    let (total_ms, rp_ms, cs_ms, timed) = summarize_spans(&ts[..q_used as usize], ts_ns, &spans);
    let gap_ms = (total_ms - (rp_ms + cs_ms)).max(0.0);
    log_rust_locked(format_args!(
        "[gpu-prof] batch #{seq} total={total_ms:.2}ms rp={rp_ms:.2}ms cs={cs_ms:.2}ms gap={gap_ms:.2}ms spans={} q={q_used}/{QUERIES_PER_SLOT}",
        spans.len()
    ));
    for (i, (ms, sp)) in timed.iter().take(20).enumerate() {
        if *ms < 0.05 && i >= 5 {
            break;
        }
        if sp.is_compute {
            log_rust_locked(format_args!(
                "[gpu-prof]   #{i:02} {ms:6.2}ms CS {}x{}x{} cs={:016x}",
                sp.gx, sp.gy, sp.gz, sp.shader_hash
            ));
        } else {
            log_rust_locked(format_args!(
                "[gpu-prof]   #{i:02} {ms:6.2}ms RP {}x{} cols={} d={} dlay={} draws={} fs0={:016x} vs0={:016x} dw={} sw={} verts={}",
                sp.w,
                sp.h,
                sp.cols,
                u8::from(sp.has_depth),
                sp.dlay,
                sp.draws,
                sp.shader_hash,
                sp.vs_hash,
                u8::from(sp.any_dw),
                u8::from(sp.any_sw),
                sp.verts,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_target_frame_parses_positive_integers_or_defaults() {
        assert_eq!(parse_target_frame(b"1550\n"), 1550);
        assert_eq!(parse_target_frame(b"  42  "), 42);
        assert_eq!(parse_target_frame(b"0\n"), DEFAULT_TARGET_FRAME);
        assert_eq!(parse_target_frame(b"abc"), DEFAULT_TARGET_FRAME);
        assert_eq!(parse_target_frame(b""), DEFAULT_TARGET_FRAME);
    }

    #[test]
    fn summarize_spans_sorts_descending_and_accounts_for_rp_cs_and_gap() {
        let ts = [1000u64, 1500, 4000, 5000, 12_000, 13_000];
        let spans = [
            GpuSpan {
                is_compute: false,
                q_start: 1,
                q_end: 2,
                w: 1280,
                h: 720,
                cols: 1,
                draws: 12,
                ..Default::default()
            },
            GpuSpan { is_compute: true, q_start: 3, q_end: 4, gx: 80, gy: 45, gz: 1, draws: 1, ..Default::default() },
        ];
        // 1000 ticks/ms when ts_ns = 1000.0
        let (total_ms, rp_ms, cs_ms, timed) = summarize_spans(&ts, 1000.0, &spans);
        assert!((total_ms - 12.0).abs() < 1e-6);
        assert!((rp_ms - 2.5).abs() < 1e-6);
        assert!((cs_ms - 7.0).abs() < 1e-6);
        assert_eq!(timed.len(), 2);
        assert!(timed[0].1.is_compute);
        assert!((timed[0].0 - 7.0).abs() < 1e-6);
        assert!(!timed[1].1.is_compute);
        assert!((timed[1].0 - 2.5).abs() < 1e-6);
    }
}
