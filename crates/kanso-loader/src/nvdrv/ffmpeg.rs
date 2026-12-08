//! The software video decoder under the emulated NVDEC: FFmpeg 7.1 of devkitPro (`switch-ffmpeg`).
//!
//! One decoder context per codec, made at the first frame of that codec and kept. Each call gets one complete
//! compressed frame and gives the picture that the decoder has ready after it (the newest one when there are
//! more), as planar YUV 4:2:0.
//!
//! The decoders are referenced by their symbols (`ff_vp9_decoder`, ...), not found with
//! `avcodec_find_decoder`: that function walks the list of all codecs of the library, so the link would keep
//! every decoder of `libavcodec.a`. A decoder symbol is an `FFCodec` whose first member is the public
//! `AVCodec`, so its address is the `const AVCodec *` that the API takes.
//!
//! Options are set with `av_opt_set_int`/`av_opt_set`, by name, so the code does not depend on the layout of
//! `AVCodecContext`. Only `AVFrame` and `AVPacket` fields are read at fixed offsets; they are below, checked
//! against the headers of the 7.1 package (`offsetof` compiled in the build image on 2026-12-08).
//!
//! Everything here runs with the shim lock held (FFmpeg allocates with `malloc` of newlib) and with the lock
//! of the service held (the contexts are not shared between threads).

use alloc::vec::Vec;
use core::ffi::{c_int, c_void};

use kanso_nvdrv::video::{Codec, DecodeError, DecodedFrame};

use crate::ffi_switch::{
    av_frame_alloc, av_frame_free, av_frame_unref, av_log_set_level, av_new_packet, av_opt_set,
    av_opt_set_int, av_packet_alloc, av_packet_free, av_packet_unref, avcodec_alloc_context3,
    avcodec_free_context, avcodec_open2, avcodec_receive_frame, avcodec_send_packet, ff_h264_decoder,
    ff_vp8_decoder, ff_vp9_decoder,
};

/// Decoder threads per context. 1 is the safe start: no thread of FFmpeg runs outside the shim lock. Raise
/// it here when one core does not keep up (the trace logs the time of each decode); the threads are slice
/// (tile) threads, see [`open`], so a higher number adds no frame of delay.
pub(crate) const DECODE_THREADS: i64 = 1;

// Offsets in `AVFrame` (libavutil 59, `frame.h`): `uint8_t *data[8]` at 0, `int linesize[8]` at 64,
// `int width` at 104, `int height` at 108, `int format` at 116.
const FRAME_DATA: usize = 0;
const FRAME_LINESIZE: usize = 64;
const FRAME_WIDTH: usize = 104;
const FRAME_HEIGHT: usize = 108;
const FRAME_FORMAT: usize = 116;
// Offset in `AVPacket` (libavcodec 61, `packet.h`): `uint8_t *data` at 24 (`int size` at 32 is set by
// `av_new_packet`).
const PACKET_DATA: usize = 24;

// `enum AVPixelFormat` values of libavutil 59.
const PIX_FMT_YUV420P: i32 = 0;
const PIX_FMT_YUVJ420P: i32 = 12;
const PIX_FMT_NV12: i32 = 23;

/// `AVERROR(EAGAIN)`: newlib's `EAGAIN` is 11.
const AVERROR_EAGAIN: c_int = -11;
/// `AVERROR_EOF`: `FFERRTAG('E','O','F',' ')`.
const AVERROR_EOF: c_int = -0x2046_4F45;
/// `AVERROR_INVALIDDATA`: `FFERRTAG('I','N','D','A')`.
const AVERROR_INVALIDDATA: c_int = -0x4144_4E49;
/// `AVERROR_PATCHWELCOME`: `FFERRTAG('P','A','W','E')`. Given for a pixel format that the loader does not
/// convert.
const AVERROR_PATCHWELCOME: c_int = -0x4557_4150;
/// `AV_LOG_QUIET`: FFmpeg writes nothing to stderr; errors come back as return values.
const AV_LOG_QUIET: c_int = -8;

/// One open decoder.
struct Decoder {
    ctx: *mut c_void,
    pkt: *mut c_void,
    frame: *mut c_void,
}

/// The decoders of the three codecs.
pub(crate) struct Ffmpeg {
    dec: [Option<Decoder>; 3],
    /// The decoder of this codec could not be made: it is not tried again.
    broken: [bool; 3],
    /// Pictures that were ready but not handed out (more than one after one frame).
    pub(crate) dropped: u64,
    /// The pixel format that the last [`DecodeError::Failed`] for an unknown format named, for the log.
    pub(crate) last_bad_format: i32,
}

// SAFETY: the raw pointers are only used under the lock of the service, by one thread at a time.
unsafe impl Send for Ffmpeg {}

fn slot(codec: Codec) -> usize {
    match codec {
        Codec::H264 => 0,
        Codec::Vp8 => 1,
        Codec::Vp9 => 2,
    }
}

pub(crate) fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "h264",
        Codec::Vp8 => "vp8",
        Codec::Vp9 => "vp9",
    }
}

unsafe fn codec_ptr(codec: Codec) -> *const c_void {
    let p: *const u8 = match codec {
        Codec::H264 => core::ptr::addr_of!(ff_h264_decoder),
        Codec::Vp8 => core::ptr::addr_of!(ff_vp8_decoder),
        Codec::Vp9 => core::ptr::addr_of!(ff_vp9_decoder),
    };
    p.cast()
}

/// Why a decoder was not made: the step and the result of FFmpeg.
pub(crate) struct OpenError {
    pub(crate) step: &'static str,
    pub(crate) code: c_int,
}

unsafe fn open(codec: Codec) -> Result<Decoder, OpenError> {
    av_log_set_level(AV_LOG_QUIET);
    let c = codec_ptr(codec);
    let mut ctx = avcodec_alloc_context3(c);
    if ctx.is_null() {
        return Err(OpenError { step: "avcodec_alloc_context3", code: 0 });
    }
    // Options by name. A failure here is not fatal (the decoder runs with its default), but it is reported.
    let mut opt_err: Option<OpenError> = None;
    let rc = av_opt_set_int(ctx, c"threads".as_ptr(), DECODE_THREADS, 0);
    if rc < 0 {
        opt_err = Some(OpenError { step: "threads", code: rc });
    }
    // Slice threads only: frame threads would hold frames back, and NVDEC gives the picture of each frame.
    let rc = av_opt_set(ctx, c"thread_type".as_ptr(), c"slice".as_ptr(), 0);
    if rc < 0 && opt_err.is_none() {
        opt_err = Some(OpenError { step: "thread_type", code: rc });
    }
    let rc = av_opt_set(ctx, c"flags".as_ptr(), c"+low_delay".as_ptr(), 0);
    if rc < 0 && opt_err.is_none() {
        opt_err = Some(OpenError { step: "flags", code: rc });
    }
    let rc = avcodec_open2(ctx, c, core::ptr::null_mut());
    if rc < 0 {
        avcodec_free_context(&mut ctx);
        return Err(OpenError { step: "avcodec_open2", code: rc });
    }
    let mut pkt = av_packet_alloc();
    let frame = av_frame_alloc();
    if pkt.is_null() || frame.is_null() {
        let mut f = frame;
        if !f.is_null() {
            av_frame_free(&mut f);
        }
        if !pkt.is_null() {
            av_packet_free(&mut pkt);
        }
        avcodec_free_context(&mut ctx);
        return Err(OpenError { step: "av_packet_alloc/av_frame_alloc", code: 0 });
    }
    if let Some(e) = opt_err {
        crate::shims::core::log_rust_locked(format_args!(
            "[nvdrv] ffmpeg {}: option '{}' not set ({}), the decoder runs with its default",
            codec_name(codec),
            e.step,
            e.code
        ));
    }
    Ok(Decoder { ctx, pkt, frame })
}

impl Ffmpeg {
    pub(crate) const fn new() -> Self {
        Self { dec: [None, None, None], broken: [false; 3], dropped: 0, last_bad_format: -1 }
    }

    /// Decodes one compressed frame. `Ok(None)` when the decoder has no picture ready yet.
    ///
    /// # Safety
    /// Shim lock and the lock of the service held.
    pub(crate) unsafe fn decode(
        &mut self,
        codec: Codec,
        data: &[u8],
    ) -> Result<Option<DecodedFrame>, DecodeError> {
        let i = slot(codec);
        if self.broken[i] {
            return Err(DecodeError::Unsupported);
        }
        if self.dec[i].is_none() {
            match open(codec) {
                Ok(d) => {
                    crate::shims::core::log_rust_locked(format_args!(
                        "[nvdrv] ffmpeg {}: decoder made ({} thread(s), slice threads, low delay)",
                        codec_name(codec),
                        DECODE_THREADS
                    ));
                    self.dec[i] = Some(d);
                }
                Err(e) => {
                    self.broken[i] = true;
                    crate::shims::core::log_rust_locked(format_args!(
                        "[nvdrv] ffmpeg {}: no decoder ({} failed: {}); frames of this codec are not decoded",
                        codec_name(codec),
                        e.step,
                        e.code
                    ));
                    return Err(DecodeError::Unsupported);
                }
            }
        }
        let Some(d) = self.dec[i].as_ref() else {
            return Err(DecodeError::Unsupported);
        };
        let (ctx, pkt, frame) = (d.ctx, d.pkt, d.frame);

        if data.is_empty() || data.len() > (i32::MAX as usize) {
            return Err(DecodeError::Failed(AVERROR_INVALIDDATA));
        }
        let rc = av_new_packet(pkt, data.len() as c_int);
        if rc < 0 {
            return Err(DecodeError::Failed(rc));
        }
        let dst = *(pkt.cast::<u8>().add(PACKET_DATA) as *const *mut u8);
        if dst.is_null() {
            av_packet_unref(pkt);
            return Err(DecodeError::Failed(AVERROR_INVALIDDATA));
        }
        core::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());

        let mut out: Option<DecodedFrame> = None;
        let mut rc = avcodec_send_packet(ctx, pkt);
        if rc == AVERROR_EAGAIN {
            // The decoder holds a picture that was not taken: take it, then the packet goes in.
            if let Err(e) = self.drain(ctx, frame, &mut out) {
                av_packet_unref(pkt);
                return Err(e);
            }
            rc = avcodec_send_packet(ctx, pkt);
        }
        av_packet_unref(pkt);
        if rc < 0 {
            return Err(DecodeError::Failed(rc));
        }
        self.drain(ctx, frame, &mut out)?;
        Ok(out)
    }

    /// Takes every picture that the decoder has ready; `out` keeps the newest.
    unsafe fn drain(
        &mut self,
        ctx: *mut c_void,
        frame: *mut c_void,
        out: &mut Option<DecodedFrame>,
    ) -> Result<(), DecodeError> {
        loop {
            let rc = avcodec_receive_frame(ctx, frame);
            if rc == AVERROR_EAGAIN || rc == AVERROR_EOF {
                return Ok(());
            }
            if rc < 0 {
                return Err(DecodeError::Failed(rc));
            }
            let pic = picture(frame);
            av_frame_unref(frame);
            match pic {
                Ok(p) => {
                    if out.is_some() {
                        self.dropped += 1;
                    }
                    *out = Some(p);
                }
                Err(format) => {
                    self.last_bad_format = format;
                    return Err(DecodeError::Failed(AVERROR_PATCHWELCOME));
                }
            }
        }
    }
}

impl Drop for Ffmpeg {
    fn drop(&mut self) {
        for d in self.dec.iter_mut() {
            if let Some(mut d) = d.take() {
                unsafe {
                    av_frame_free(&mut d.frame);
                    av_packet_free(&mut d.pkt);
                    avcodec_free_context(&mut d.ctx);
                }
            }
        }
    }
}

unsafe fn read_i32(base: *const u8, off: usize) -> i32 {
    core::ptr::read_unaligned(base.add(off) as *const i32)
}

unsafe fn read_ptr(base: *const u8, off: usize) -> *const u8 {
    core::ptr::read_unaligned(base.add(off) as *const *const u8)
}

/// Copies `rows` rows of `width` bytes from a plane with `stride` bytes per row.
unsafe fn copy_plane(src: *const u8, stride: i32, width: usize, rows: usize) -> Option<Vec<u8>> {
    if src.is_null() || stride <= 0 || (stride as usize) < width {
        return None;
    }
    let mut v = Vec::with_capacity(width * rows);
    for y in 0..rows {
        let row = core::slice::from_raw_parts(src.add(y * stride as usize), width);
        v.extend_from_slice(row);
    }
    Some(v)
}

/// The picture of a decoded `AVFrame` as planar YUV 4:2:0 with tight rows. `Err(format)` for a pixel format
/// that is not converted (or a frame without planes).
unsafe fn picture(frame: *mut c_void) -> Result<DecodedFrame, i32> {
    let f = frame as *const u8;
    let format = read_i32(f, FRAME_FORMAT);
    let w = read_i32(f, FRAME_WIDTH);
    let h = read_i32(f, FRAME_HEIGHT);
    if w <= 0 || h <= 0 {
        return Err(format);
    }
    let (w, h) = (w as usize, h as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let plane = |k: usize| read_ptr(f, FRAME_DATA + 8 * k);
    let stride = |k: usize| read_i32(f, FRAME_LINESIZE + 4 * k);
    let luma = copy_plane(plane(0), stride(0), w, h).ok_or(format)?;
    let (cb, cr) = match format {
        PIX_FMT_YUV420P | PIX_FMT_YUVJ420P => (
            copy_plane(plane(1), stride(1), cw, ch).ok_or(format)?,
            copy_plane(plane(2), stride(2), cw, ch).ok_or(format)?,
        ),
        PIX_FMT_NV12 => {
            let uv = copy_plane(plane(1), stride(1), cw * 2, ch).ok_or(format)?;
            let mut cb = Vec::with_capacity(cw * ch);
            let mut cr = Vec::with_capacity(cw * ch);
            for pair in uv.chunks_exact(2) {
                cb.push(pair[0]);
                cr.push(pair[1]);
            }
            (cb, cr)
        }
        _ => return Err(format),
    };
    Ok(DecodedFrame {
        width: w as u32,
        height: h as u32,
        luma,
        luma_stride: w as u32,
        cb,
        cr,
        chroma_stride: cw as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `AVFrame` image as FFmpeg 7.1 lays it out (only the fields that are read).
    fn fake_frame(format: i32, w: i32, h: i32, planes: [&[u8]; 3], strides: [i32; 3]) -> Vec<u8> {
        let mut f = vec![0u8; 512];
        for k in 0..3 {
            let p = planes[k].as_ptr() as u64;
            f[FRAME_DATA + 8 * k..FRAME_DATA + 8 * k + 8].copy_from_slice(&p.to_le_bytes());
            f[FRAME_LINESIZE + 4 * k..FRAME_LINESIZE + 4 * k + 4].copy_from_slice(&strides[k].to_le_bytes());
        }
        f[FRAME_WIDTH..FRAME_WIDTH + 4].copy_from_slice(&w.to_le_bytes());
        f[FRAME_HEIGHT..FRAME_HEIGHT + 4].copy_from_slice(&h.to_le_bytes());
        f[FRAME_FORMAT..FRAME_FORMAT + 4].copy_from_slice(&format.to_le_bytes());
        f
    }

    #[test]
    fn yuv420p_frame_becomes_tight_planes() {
        // 3x3 picture, rows padded to 8 (luma) and 4 (chroma).
        let y: Vec<u8> = (0..24).collect();
        let u: Vec<u8> = (100..108).collect();
        let v: Vec<u8> = (200..208).collect();
        let mut f = fake_frame(PIX_FMT_YUV420P, 3, 3, [&y, &u, &v], [8, 4, 4]);
        let p = unsafe { picture(f.as_mut_ptr().cast()) }.unwrap();
        assert_eq!((p.width, p.height, p.luma_stride, p.chroma_stride), (3, 3, 3, 2));
        assert_eq!(p.luma, [0, 1, 2, 8, 9, 10, 16, 17, 18]);
        assert_eq!(p.cb, [100, 101, 104, 105]);
        assert_eq!(p.cr, [200, 201, 204, 205]);
    }

    #[test]
    fn nv12_frame_is_split_and_other_formats_are_refused() {
        let y = [7u8; 8];
        let uv = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut f = fake_frame(PIX_FMT_NV12, 4, 2, [&y, &uv, &[]], [4, 4, 0]);
        let p = unsafe { picture(f.as_mut_ptr().cast()) }.unwrap();
        assert_eq!(p.cb, [1, 3]);
        assert_eq!(p.cr, [2, 4]);

        let mut g = fake_frame(64, 4, 2, [&y, &uv, &[]], [4, 4, 0]);
        assert_eq!(unsafe { picture(g.as_mut_ptr().cast()) }, Err(64));
    }

    #[test]
    fn host_has_no_decoder() {
        let mut ff = Ffmpeg::new();
        // The host stubs refuse the context: the codec is marked and not tried again.
        assert_eq!(unsafe { ff.decode(Codec::Vp9, &[1, 2, 3]) }, Err(DecodeError::Unsupported));
        assert!(ff.broken[slot(Codec::Vp9)]);
    }
}
