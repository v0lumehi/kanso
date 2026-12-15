//! Native Switch 2 hardware video decoder under the emulated NVDEC (`libounce` `viddec` / `videoDecoder*`).
//!
//! Submits complete compressed frames (H.264 Annex B, VP8, VP9) from `kanso-nvdrv::nvdec` to the
//! Switch 2 NVDEC service through GSV1, retrieves pitch-linear NV12 frames, and forwards NV12
//! [`DecodedFrame`]s (with buffer recycling) to `FrameStore` / VIC.
//!
//! `viddecInitialize()` is called once and kept open for the lifetime of [`Viddec`] so closing and
//! recreating a decoder session (for example on resolution or codec changes) keeps libounce's internal
//! creator refcount above zero and avoids re-opening `gsvOpenVideoDecoderCreator`.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;

use kanso_nvdrv::video::{Codec, DecodeError, DecodedFrame};

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, makeresult, svcSleepThread, viddecExit, viddecInitialize,
    videoDecoderClose, videoDecoderCreate, videoDecoderGetFrame, videoDecoderReleaseFrame, videoDecoderSubmit,
    VideoDecoder, VideoDecoderConfig, VideoFrame,
};

const VIDDEC_CODEC_H264: u32 = 0;
const VIDDEC_CODEC_VP9: u32 = 1;
const VIDDEC_CODEC_VP8: u32 = 4;
const VIDDEC_TILING_PITCH_LINEAR: u32 = 1;

const KERNEL_TIMED_OUT: u32 = 0xEA01;
const VIDDEC_RESULT_SUBMIT_BUSY: u32 = makeresult(111, 3603);
const VIDDEC_RESULT_NO_IMAGE: u32 = makeresult(111, 3604);

const SUBMIT_TIMEOUT_NS: u64 = 100_000_000;
const FRAME_TIMEOUT_NS: u64 = 50_000_000;
const POLL_SLEEP_NS: i64 = 100_000;

fn now_ns() -> u64 {
    let freq = arm_get_system_tick_freq().max(1);
    ((arm_get_system_tick() as u128) * 1_000_000_000 / freq as u128) as u64
}

struct ActiveDecoder {
    codec: Codec,
    width: u32,
    height: u32,
    last_h264_config: Vec<u8>,
    dec: Box<VideoDecoder>,
}

/// Hardware video decoder state (one active `VideoDecoder` session, recreated on codec/size change).
pub(crate) struct Viddec {
    service_open: bool,
    service_failed: bool,
    active: Option<ActiveDecoder>,
    next_ts_ns: i64,
    /// FIFO of in-flight `(timestamp_ns, surface_tag)` submitted to hardware NVDEC.
    pending: Vec<(i64, u64)>,
    /// Frames harvested while retrying a busy submit, awaiting pickup by `poll_decoded`.
    ready: Vec<(u64, DecodedFrame)>,
    /// Recycled `DecodedFrame` buffers to avoid 3 MiB allocations on every 1080p frame.
    recycle: Vec<DecodedFrame>,
    /// Pictures ready at the same time as a newer one (dropped so the newest is kept).
    pub(crate) dropped: u64,
    timeout_logs: u8,
    unexpected_ts_logs: u8,
    last_get_rc: u32,
}

// SAFETY: only accessed under the global `NVDRV` service lock, by one thread at a time.
unsafe impl Send for Viddec {}

pub(crate) fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "h264",
        Codec::Vp8 => "vp8",
        Codec::Vp9 => "vp9",
    }
}

fn viddec_codec_id(codec: Codec) -> u32 {
    match codec {
        Codec::H264 => VIDDEC_CODEC_H264,
        Codec::Vp8 => VIDDEC_CODEC_VP8,
        Codec::Vp9 => VIDDEC_CODEC_VP9,
    }
}

struct H264Headers {
    width: u32,
    height: u32,
    codec_config: Vec<u8>,
}

/// Minimal bit reader over an H.264 NAL payload (skips emulation prevention `0x03` bytes).
struct RbspReader<'a> {
    data: &'a [u8],
    byte: usize,
    bit: u32,
    zeros: u32,
}

impl<'a> RbspReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, byte: 0, bit: 0, zeros: 0 }
    }

    fn bit(&mut self) -> Option<bool> {
        if self.bit == 0 && self.zeros >= 2 && self.data.get(self.byte) == Some(&3) {
            self.byte += 1;
            self.zeros = 0;
        }
        let val = *self.data.get(self.byte)?;
        let b = (val >> (7 - self.bit)) & 1 != 0;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
            self.zeros = if val == 0 { self.zeros + 1 } else { 0 };
        }
        Some(b)
    }

    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | u32::from(self.bit()?);
        }
        Some(v)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while !self.bit()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let mut v = 1u32;
        for _ in 0..zeros {
            v = (v << 1) | u32::from(self.bit()?);
        }
        Some(v - 1)
    }

    fn se(&mut self) -> Option<i32> {
        let code = self.ue()?;
        let mag = ((code + 1) / 2) as i32;
        Some(if code & 1 != 0 { mag } else { -mag })
    }
}

fn skip_scaling_list(r: &mut RbspReader<'_>, size: usize) -> Option<()> {
    let mut last_scale = 8i32;
    let mut next_scale = 8i32;
    for _ in 0..size {
        if next_scale != 0 {
            let delta = r.se()?;
            next_scale = (last_scale + delta + 256) & 255;
        }
        last_scale = if next_scale == 0 { last_scale } else { next_scale };
    }
    Some(())
}

/// Parses coded `(width, height)` in pixels from an H.264 SPS NAL payload (without the 1-byte NAL header).
fn parse_sps_dims(payload: &[u8]) -> Option<(u32, u32)> {
    let mut r = RbspReader::new(payload);
    let profile_idc = r.bits(8)?;
    let _constraints = r.bits(8)?;
    let _level_idc = r.bits(8)?;
    let _sps_id = r.ue()?;
    if matches!(profile_idc, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        let chroma_format_idc = r.ue()?;
        if chroma_format_idc == 3 {
            r.bit()?;
        }
        r.ue()?; // bit_depth_luma_minus8
        r.ue()?; // bit_depth_chroma_minus8
        r.bit()?; // qpprime_y_zero_transform_bypass_flag
        if r.bit()? {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                if r.bit()? {
                    skip_scaling_list(&mut r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    r.ue()?; // log2_max_frame_num_minus4
    let poc_type = r.ue()?;
    if poc_type == 0 {
        r.ue()?;
    } else if poc_type == 1 {
        r.bit()?;
        r.se()?;
        r.se()?;
        let n = r.ue()?.min(256);
        for _ in 0..n {
            r.se()?;
        }
    }
    r.ue()?; // max_num_ref_frames
    r.bit()?; // gaps_in_frame_num_value_allowed_flag
    let width_mbs = r.ue()?.checked_add(1)?;
    let height_units = r.ue()?.checked_add(1)?;
    let frame_mbs_only = r.bit()?;
    let w = width_mbs.checked_mul(16)?;
    let h = height_units.checked_mul(16)?.checked_mul(if frame_mbs_only { 1 } else { 2 })?;
    ((16..=8192).contains(&w) && (16..=8192).contains(&h)).then_some((w, h))
}

/// Extracts SPS+PPS Annex B bytes and coded dimensions from an H.264 Annex B access unit.
fn parse_h264_headers(data: &[u8]) -> Option<H264Headers> {
    let mut codec_config = Vec::new();
    let mut dims = None;
    let mut pos = data.windows(3).position(|w| w == [0, 0, 1]).map(|p| p + 3);
    while let Some(start) = pos {
        let next = data.get(start..).and_then(|t| t.windows(3).position(|w| w == [0, 0, 1]).map(|p| start + p + 3));
        pos = next;
        let mut end = next.map_or(data.len(), |n| n - 3);
        if next.is_some() && end > start && data[end - 1] == 0 {
            end -= 1;
        }
        let Some(nal) = data.get(start..end) else { continue };
        let Some((&hdr, payload)) = nal.split_first() else { continue };
        match hdr & 0x1F {
            7 => {
                if dims.is_none() {
                    dims = parse_sps_dims(payload);
                }
                codec_config.extend_from_slice(&[0, 0, 0, 1]);
                codec_config.extend_from_slice(nal);
            }
            8 => {
                codec_config.extend_from_slice(&[0, 0, 0, 1]);
                codec_config.extend_from_slice(nal);
            }
            _ => {}
        }
    }
    let (width, height) = dims?;
    Some(H264Headers { width, height, codec_config })
}

/// Returns the subslice of an Annex B access unit starting at the first non-SPS/non-PPS NAL unit's
/// start code, or `data` unchanged if no non-parameter-set NAL unit follows.
fn strip_h264_param_sets(data: &[u8]) -> &[u8] {
    let mut scan = 0usize;
    while let Some(rel) = data.get(scan..).and_then(|t| t.windows(3).position(|w| w == [0, 0, 1])) {
        let three_pos = scan + rel;
        let sc_start = if three_pos > scan && data[three_pos - 1] == 0 { three_pos - 1 } else { three_pos };
        let hdr_pos = three_pos + 3;
        let Some(&hdr) = data.get(hdr_pos) else {
            return data;
        };
        if matches!(hdr & 0x1F, 7 | 8) {
            scan = hdr_pos + 1;
            continue;
        }
        return &data[sc_start..];
    }
    data
}

/// Parses `(width, height)` from a VP8 keyframe header.
fn parse_vp8_dims(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 10 || (data[0] & 1) != 0 || data[3..6] != [0x9D, 0x01, 0x2A] {
        return None;
    }
    let w = u32::from(u16::from_le_bytes([data[6], data[7]]) & 0x3FFF);
    let h = u32::from(u16::from_le_bytes([data[8], data[9]]) & 0x3FFF);
    (w > 0 && h > 0).then_some((w, h))
}

/// `true` when a VP9 frame is marked not-shown (`show_existing_frame == 0 && show_frame == 0`).
fn vp9_is_hidden(data: &[u8]) -> bool {
    data.first().is_some_and(|&b| (b & 0x08) == 0 && (b & 0x02) == 0)
}

/// Parses `(width, height)` from a VP9 uncompressed keyframe header (profile 0).
fn parse_vp9_dims(data: &[u8]) -> Option<(u32, u32)> {
    let first = *data.first()?;
    if (first & 0xFC) != 0x80 || data.len() < 9 || data[1..4] != [0x49, 0x83, 0x42] {
        return None;
    }
    // Sync code [1..4], color config + frame size in [4..9] (matching `nvdec::vp9::is_complete_frame`).
    let bits = u64::from_be_bytes([0, 0, 0, data[4], data[5], data[6], data[7], data[8]]);
    let w = (((bits >> 20) & 0xFFFF) + 1) as u32;
    let h = (((bits >> 4) & 0xFFFF) + 1) as u32;
    (w > 0 && h > 0).then_some((w, h))
}

/// Copies pitch-linear NV12 planes into a semi-planar NV12 [`DecodedFrame`], reusing `reuse` buffers.
unsafe fn nv12_to_decoded_frame(
    width: u32,
    height: u32,
    y_ptr: *const u8,
    uv_ptr: *const u8,
    y_pitch: usize,
    uv_pitch: usize,
    reuse: Option<DecodedFrame>,
) -> Option<DecodedFrame> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || y_ptr.is_null() || uv_ptr.is_null() || y_pitch < w {
        return None;
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let uv_bytes = cw * 2;
    if uv_pitch < uv_bytes {
        return None;
    }

    let (mut luma, mut uv, cb, cr) = match reuse {
        Some(mut f) => {
            f.luma.clear();
            f.uv.clear();
            f.cb.clear();
            f.cr.clear();
            (f.luma, f.uv, f.cb, f.cr)
        }
        None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
    };

    luma.reserve(w * h);
    let luma_dst = luma.as_mut_ptr();
    if y_pitch == w {
        core::ptr::copy_nonoverlapping(y_ptr, luma_dst, w * h);
    } else {
        for y in 0..h {
            core::ptr::copy_nonoverlapping(y_ptr.add(y * y_pitch), luma_dst.add(y * w), w);
        }
    }
    luma.set_len(w * h);

    uv.reserve(uv_bytes * ch);
    let uv_dst = uv.as_mut_ptr();
    if uv_pitch == uv_bytes {
        core::ptr::copy_nonoverlapping(uv_ptr, uv_dst, uv_bytes * ch);
    } else {
        for cy in 0..ch {
            core::ptr::copy_nonoverlapping(uv_ptr.add(cy * uv_pitch), uv_dst.add(cy * uv_bytes), uv_bytes);
        }
    }
    uv.set_len(uv_bytes * ch);

    Some(DecodedFrame { width, height, luma, luma_stride: w as u32, cb, cr, uv, chroma_stride: uv_bytes as u32 })
}

impl Viddec {
    pub(crate) const fn new() -> Self {
        Self {
            service_open: false,
            service_failed: false,
            active: None,
            next_ts_ns: 1_000_000,
            pending: Vec::new(),
            ready: Vec::new(),
            recycle: Vec::new(),
            dropped: 0,
            timeout_logs: 0,
            unexpected_ts_logs: 0,
            last_get_rc: 0,
        }
    }

    /// Closes any active decoder session and clears stale per-stream queues when a video ends.
    ///
    /// # Safety
    /// Caller holds the shim lock and NVDRV service lock.
    pub(crate) unsafe fn reset(&mut self) {
        if let Some(mut old) = self.active.take() {
            videoDecoderClose(&mut *old.dec);
        }
        self.pending.clear();
        let ready = core::mem::take(&mut self.ready);
        for (_, frame) in ready {
            self.recycle_frame(frame);
        }
        self.timeout_logs = 0;
        self.unexpected_ts_logs = 0;
        self.last_get_rc = 0;
    }

    pub(crate) fn recycle_frame(&mut self, mut frame: DecodedFrame) {
        if self.recycle.len() < 4 && (frame.luma.capacity() > 0 || frame.uv.capacity() > 0) {
            frame.luma.clear();
            frame.uv.clear();
            frame.cb.clear();
            frame.cr.clear();
            self.recycle.push(frame);
        }
    }

    /// Tries to dequeue one ready NV12 frame without blocking (`timeout_ns = 0`).
    ///
    /// # Safety
    /// Caller holds the shim lock and NVDRV service lock, and `self.active` is valid.
    unsafe fn receive_one_nv12(&mut self) -> Result<Option<(u64, DecodedFrame)>, u32> {
        loop {
            let Some(act) = self.active.as_mut() else {
                return Ok(None);
            };
            let mut frame = VideoFrame::default();
            // Always pass timeout_ns = 0: libounce's eventWait path arms GSV sync without
            // re-checking whether hardware already signaled, causing full-timeout stalls.
            let rc = videoDecoderGetFrame(&mut *act.dec, &mut frame, 0);
            self.last_get_rc = rc;
            if rc == KERNEL_TIMED_OUT || rc == VIDDEC_RESULT_NO_IMAGE {
                return Ok(None);
            }
            if rc != 0 {
                if self.unexpected_ts_logs < 8 {
                    self.unexpected_ts_logs += 1;
                    crate::shims::core::log_rust_locked(format_args!(
                        "[nvdrv] viddec: get_frame error rc={rc:#x} pending={}",
                        self.pending.len()
                    ));
                }
                return Err(rc);
            }
            let tag = match self.pending.iter().position(|&(t, _)| t == frame.timestamp_ns) {
                Some(idx) => {
                    let (ts, tag) = self.pending.remove(idx);
                    self.pending.retain(|&(t, tg)| !(tg == tag && t < ts));
                    tag
                }
                None => {
                    if self.unexpected_ts_logs < 8 {
                        self.unexpected_ts_logs += 1;
                        crate::shims::core::log_rust_locked(format_args!(
                            "[nvdrv] viddec: unexpected frame ts={} pending={}",
                            frame.timestamp_ns,
                            self.pending.len()
                        ));
                    }
                    videoDecoderReleaseFrame(&mut *act.dec, &mut frame);
                    continue;
                }
            };
            let reuse = self.recycle.pop();
            let pic = nv12_to_decoded_frame(
                frame.width,
                frame.height,
                frame.planes[0],
                frame.planes[1],
                frame.pitches[0] as usize,
                frame.pitches[1] as usize,
                reuse,
            );
            videoDecoderReleaseFrame(&mut *act.dec, &mut frame);
            return pic.map(|p| Some((tag, p))).ok_or(1);
        }
    }

    /// Submits one compressed frame for pipelined hardware decode without waiting for it to finish.
    ///
    /// # Safety
    /// Shim lock and the lock of the service held.
    pub(crate) unsafe fn submit_decode(
        &mut self,
        codec: Codec,
        data: &[u8],
        tag: u64,
    ) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        if data.is_empty() || data.len() > (i32::MAX as usize) {
            return Err(DecodeError::Failed(-1));
        }
        if self.service_failed {
            return Err(DecodeError::Unsupported);
        }
        if !self.service_open {
            let rc = viddecInitialize();
            if rc != 0 {
                self.service_failed = true;
                crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] viddec: viddecInitialize failed ({rc:#x}); hardware decoding unavailable"
                ));
                return Err(DecodeError::Unsupported);
            }
            self.service_open = true;
        }

        let mut h264_headers = None;
        let parsed_dims = match codec {
            Codec::H264 => {
                h264_headers = parse_h264_headers(data);
                h264_headers.as_ref().map(|h| (h.width, h.height))
            }
            Codec::Vp8 => parse_vp8_dims(data),
            Codec::Vp9 => parse_vp9_dims(data),
        };

        let same_codec = self.active.as_ref().is_some_and(|a| a.codec == codec);
        let (w, h) = match (parsed_dims, &self.active) {
            (Some(d), _) => d,
            (None, Some(a)) if same_codec => (a.width, a.height),
            _ => return Err(DecodeError::Failed(-1)),
        };

        let need_create = match &self.active {
            Some(a) => a.codec != codec || a.width != w || a.height != h,
            None => true,
        };
        if need_create {
            if let Some(mut old) = self.active.take() {
                videoDecoderClose(&mut *old.dec);
            }
            self.pending.clear();
            let ready = core::mem::take(&mut self.ready);
            for (_, frame) in ready {
                self.recycle_frame(frame);
            }
            self.timeout_logs = 0;
            self.unexpected_ts_logs = 0;
            self.last_get_rc = 0;
            let (cfg_ptr, cfg_size) = match &h264_headers {
                Some(hdr) if !hdr.codec_config.is_empty() => {
                    (hdr.codec_config.as_ptr().cast::<c_void>(), hdr.codec_config.len())
                }
                _ => (core::ptr::null(), 0),
            };
            let max_sample_size = (u64::from(w) * u64::from(h) * 3 / 2).max(1 << 20).max(data.len() as u64);
            let cfg = VideoDecoderConfig {
                codec: viddec_codec_id(codec),
                width: w,
                height: h,
                image_count: 8,
                frame_rate: 0,
                tiling: VIDDEC_TILING_PITCH_LINEAR,
                color_policy: 0,
                _pad: 0,
                max_sample_size,
                codec_config: cfg_ptr,
                codec_config_size: cfg_size,
            };
            let mut dec = Box::new(VideoDecoder::default());
            let rc = videoDecoderCreate(&mut *dec, &cfg);
            if rc != 0 {
                crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] viddec {}: videoDecoderCreate({w}x{h}) failed ({rc:#x})",
                    codec_name(codec)
                ));
                return Err(DecodeError::Failed(rc as i32));
            }
            let last_h264_config = h264_headers.as_ref().map(|h| h.codec_config.clone()).unwrap_or_default();
            crate::shims::core::log_rust_locked(format_args!(
                "[nvdrv] viddec {}: hardware decoder made ({w}x{h}, images=8, pitch-linear, cfg={cfg_size}B)",
                codec_name(codec)
            ));
            self.active = Some(ActiveDecoder { codec, width: w, height: h, last_h264_config, dec });
        }

        let submit_data = if codec == Codec::H264 {
            match (&h264_headers, self.active.as_mut()) {
                (Some(hdr), Some(act)) if act.last_h264_config == hdr.codec_config => strip_h264_param_sets(data),
                (Some(hdr), Some(act)) => {
                    act.last_h264_config = hdr.codec_config.clone();
                    data
                }
                _ => data,
            }
        } else {
            data
        };

        let ts = self.next_ts_ns;
        self.next_ts_ns += 1_000_000;

        let submit_once = |active: &mut Option<ActiveDecoder>| -> u32 {
            let Some(act) = active.as_mut() else {
                return 1;
            };
            videoDecoderSubmit(&mut *act.dec, submit_data.as_ptr().cast(), submit_data.len(), ts, false, 0)
        };
        let mut rc = submit_once(&mut self.active);
        if rc == KERNEL_TIMED_OUT || rc == VIDDEC_RESULT_SUBMIT_BUSY {
            let submit_start = now_ns();
            loop {
                while let Ok(Some(item)) = self.receive_one_nv12() {
                    self.ready.push(item);
                }
                rc = submit_once(&mut self.active);
                if (rc != KERNEL_TIMED_OUT && rc != VIDDEC_RESULT_SUBMIT_BUSY)
                    || now_ns().saturating_sub(submit_start) >= SUBMIT_TIMEOUT_NS
                {
                    break;
                }
                svcSleepThread(POLL_SLEEP_NS);
            }
        }
        if rc != 0 {
            return Err(DecodeError::Failed(rc as i32));
        }

        let hidden = codec == Codec::Vp9 && vp9_is_hidden(data);
        if tag != 0 && !hidden {
            if self.pending.len() >= 64 {
                self.pending.remove(0);
            }
            self.pending.push((ts, tag));
        }
        Ok(if self.ready.is_empty() { None } else { Some(self.ready.remove(0)) })
    }

    /// Polls one completed NV12 frame. When `wait` is `true`, polls up to [`FRAME_TIMEOUT_NS`].
    ///
    /// # Safety
    /// Shim lock and the lock of the service held.
    pub(crate) unsafe fn poll_decoded(&mut self, wait: bool) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        if !self.ready.is_empty() {
            return Ok(Some(self.ready.remove(0)));
        }
        if self.pending.is_empty() || self.active.is_none() {
            return Ok(None);
        }
        match self.receive_one_nv12() {
            Ok(Some(item)) => return Ok(Some(item)),
            Ok(None) if !wait => return Ok(None),
            Ok(None) => {}
            Err(e) => return Err(DecodeError::Failed(e as i32)),
        }
        let start = now_ns();
        loop {
            svcSleepThread(POLL_SLEEP_NS);
            match self.receive_one_nv12() {
                Ok(Some(item)) => return Ok(Some(item)),
                Ok(None) => {
                    if now_ns().saturating_sub(start) >= FRAME_TIMEOUT_NS {
                        if self.timeout_logs < 8 {
                            self.timeout_logs += 1;
                            let head = self.pending.first().map_or(0, |&(t, _)| t);
                            crate::shims::core::log_rust_locked(format_args!(
                                "[nvdrv] viddec: poll timed out after {} us (pending={}, head={head}, next={}, rc={:#x})",
                                FRAME_TIMEOUT_NS / 1000,
                                self.pending.len(),
                                self.next_ts_ns,
                                self.last_get_rc
                            ));
                        }
                        return Ok(None);
                    }
                }
                Err(e) => return Err(DecodeError::Failed(e as i32)),
            }
        }
    }

    /// Synchronous helper: submits one compressed frame and waits for one output picture if any.
    ///
    /// # Safety
    /// Shim lock and the lock of the service held.
    pub(crate) unsafe fn decode(&mut self, codec: Codec, data: &[u8]) -> Result<Option<DecodedFrame>, DecodeError> {
        let mut out = self.submit_decode(codec, data, 1)?.map(|(_, f)| f);
        let hidden = codec == Codec::Vp9 && vp9_is_hidden(data);
        if hidden {
            return Ok(out);
        }
        if out.is_none() {
            out = self.poll_decoded(true)?.map(|(_, f)| f);
        }
        while let Ok(Some((_, newer))) = self.poll_decoded(false) {
            self.dropped += 1;
            if let Some(old) = out.replace(newer) {
                self.recycle_frame(old);
            }
        }
        Ok(out)
    }
}

impl Drop for Viddec {
    fn drop(&mut self) {
        unsafe {
            if let Some(mut act) = self.active.take() {
                videoDecoderClose(&mut *act.dec);
            }
            if self.service_open {
                viddecExit();
                self.service_open = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanso_nvdrv::nvdec::h264::write_sps;
    use kanso_nvdrv::nvdec::picinfo::H264PicInfo;

    #[test]
    fn h264_sps_parser_reads_write_sps_and_baseline() {
        // High-profile 1920x1088 SPS emitted by `kanso-nvdrv::nvdec::h264::write_sps`.
        let mut info = H264PicInfo::default();
        info.width_mbs = 120;
        info.height_mbs = 68;
        info.chroma_format_idc = 1;
        info.frame_mbs_only = true;
        let mut unit = Vec::new();
        write_sps(&info, &mut unit).unwrap();
        unit.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xCE, 0x0F, 0x2C, 0x80]);
        unit.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x84]);
        let h = parse_h264_headers(&unit).expect("parse High-profile SPS");
        assert_eq!((h.width, h.height), (1920, 1088));
        assert!(h.codec_config.windows(4).any(|w| w == [0, 0, 0, 1]));
        assert!(!h.codec_config.contains(&0x65));

        // 64x64 Baseline SPS with emulation-prevention bytes.
        let baseline = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xC0, 0x0A, 0xDA, 0x10, 0x9B, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10,
            0x00, 0x00, 0x03, 0x03, 0x20, 0xF1, 0x22, 0x6A, 0x00, 0x00, 0x00, 0x01, 0x68, 0xCE, 0x0F, 0x2C, 0x80,
        ];
        let h2 = parse_h264_headers(&baseline).expect("parse Baseline SPS");
        assert_eq!((h2.width, h2.height), (64, 64));
        assert_eq!(h2.codec_config, baseline);
    }

    #[test]
    fn strip_h264_param_sets_keeps_slices_only() {
        let sps_pps = [0, 0, 0, 1, 0x67, 0x64, 0x00, 0x33, 0, 0, 0, 1, 0x68, 0xCA, 0x8F, 0x0C];
        let slice = [0, 0, 0, 1, 0x65, 0x88, 0x84];
        let full = [&sps_pps[..], &slice].concat();
        assert_eq!(strip_h264_param_sets(&full), &slice);

        // Multiple PPS NALs before a P slice.
        let p_slice = [0, 0, 1, 0x61, 0x9A, 0x03];
        let multi = [&sps_pps[..], &[0, 0, 0, 1, 0x68, 0xEB, 0xE3], &p_slice].concat();
        assert_eq!(strip_h264_param_sets(&multi), &p_slice);

        // Slice without SPS/PPS or header-only buffer are kept intact.
        assert_eq!(strip_h264_param_sets(&slice), &slice);
        assert_eq!(strip_h264_param_sets(&sps_pps), &sps_pps);
    }

    #[test]
    fn vp8_and_vp9_header_parsers() {
        let mut vp8 = [0u8; 12];
        vp8[0] = 0x10; // keyframe, show_frame
        vp8[3..6].copy_from_slice(&[0x9D, 0x01, 0x2A]);
        vp8[6..8].copy_from_slice(&1280u16.to_le_bytes());
        vp8[8..10].copy_from_slice(&720u16.to_le_bytes());
        assert_eq!(parse_vp8_dims(&vp8), Some((1280, 720)));
        vp8[0] |= 1; // inter frame
        assert_eq!(parse_vp8_dims(&vp8), None);

        // VP9 keyframe 1920x1080: width-1 = 1919, height-1 = 1079
        let bits: u64 = (1919u64 << 20) | (1079u64 << 4);
        let b = bits.to_be_bytes();
        let vp9_key = [0x82, 0x49, 0x83, 0x42, b[3], b[4], b[5], b[6], b[7]];
        assert_eq!(parse_vp9_dims(&vp9_key), Some((1920, 1080)));
        assert!(!vp9_is_hidden(&vp9_key));
        assert!(vp9_is_hidden(&[0x80]));
        assert!(!vp9_is_hidden(&[0x8A])); // show_existing_frame
    }

    #[test]
    fn nv12_planes_convert_to_decoded_frame() {
        // 3x3 NV12 with y_pitch = 8, uv_pitch = 8.
        let y = [10, 11, 12, 99, 99, 99, 99, 99, 20, 21, 22, 99, 99, 99, 99, 99, 30, 31, 32, 99, 99, 99, 99, 99];
        let uv = [100, 200, 101, 201, 99, 99, 99, 99, 110, 210, 111, 211, 99, 99, 99, 99];
        let f = unsafe { nv12_to_decoded_frame(3, 3, y.as_ptr(), uv.as_ptr(), 8, 8, None) }.unwrap();
        assert_eq!((f.width, f.height, f.luma_stride, f.chroma_stride), (3, 3, 3, 4));
        assert_eq!(f.luma, [10, 11, 12, 20, 21, 22, 30, 31, 32]);
        assert!(f.cb.is_empty());
        assert!(f.cr.is_empty());
        assert_eq!(f.uv, [100, 200, 101, 201, 110, 210, 111, 211]);

        // Tight pitch + buffer recycling.
        let mut vd = Viddec::new();
        let cap_y = f.luma.capacity();
        let cap_uv = f.uv.capacity();
        vd.recycle_frame(f);
        assert_eq!(vd.recycle.len(), 1);
        let reuse = vd.recycle.pop();
        let (w, h) = (4usize, 2usize);
        let y2: Vec<u8> = (0..(w * h)).map(|i| i as u8).collect();
        let uv2 = [1u8, 2, 3, 4];
        let f2 = unsafe { nv12_to_decoded_frame(w as u32, h as u32, y2.as_ptr(), uv2.as_ptr(), w, w, reuse) }.unwrap();
        assert!(f2.luma.capacity() >= cap_y);
        assert!(f2.uv.capacity() >= cap_uv);
        assert_eq!(f2.luma, y2);
        assert_eq!(f2.uv, uv2);
    }

    #[test]
    fn host_stubs_return_unsupported() {
        let mut vd = Viddec::new();
        assert_eq!(unsafe { vd.decode(Codec::Vp9, &[0x82, 0x49, 0x83, 0x42]) }, Err(DecodeError::Unsupported));
        assert!(vd.service_failed);
    }
}
