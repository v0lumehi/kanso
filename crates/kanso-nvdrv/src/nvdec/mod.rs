//! NVDEC (host1x class 0xF0): the video decoder of the Switch 1, backed by the platform video decoder.
//!
//! The video library of the SDK does the work above the slices itself: it reads the container and the
//! headers of the stream, keeps the reference pictures, and gives the hardware one picture at a time: a
//! "picture info" struct with the values of the headers, the compressed data of the picture, and the
//! surfaces to decode into. The engine keeps the registers ([`regs`]) and, on a write to `EXECUTE`, makes a
//! complete compressed frame again that the platform decoder (`EngineHost::decode`, Switch 2 hardware `viddec` on the device)
//! understands:
//! - H.264 ([`h264`]): SPS and PPS are written from the picture info and put before the slices.
//! - VP9 ([`vp9`]): the two frame headers are written from the picture info and the probability buffer and
//!   put before the tile data.
//! - VP8 ([`vp8`]): the frame tag is written from the picture info and put before the first partition.
//! - H.265, MPEG-2, MPEG-4 and VC-1 are not decoded; the engine says so once per codec.
//!
//! The decoded picture goes into the [`FrameStore`] under the device address of the luma plane of its
//! output surface; VIC takes it from there.
//!
//! The decoder must give the picture of the data of each call at once: no frame threads and no reordering
//! delay. The engine writes the headers so that the decoder needs none (see [`h264::write_sps`]).
//!
//! With the trace on, the engine keeps per `EXECUTE` number `n`: `nvdec_<n>_picinfo.bin` (the picture
//! info), `nvdec_<n>_bitstream.bin` (the bitstream buffer of the game), `nvdec_<n>_<codec>.bin` (what the
//! decoder got) and for VP9 `nvdec_<n>_probs.bin` (the probability buffer).

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::engine::{Engine, EngineHost, FrameStore};
use crate::video::Codec;

pub mod annexb;
pub mod bitwriter;
pub mod h264;
pub mod picinfo;
pub mod regs;
pub mod vp8;
pub mod vp9;

use regs::{CodecId, Registers};

/// The largest bitstream of one picture that the engine reads.
pub const MAX_BITSTREAM: usize = 32 << 20;

/// How often the engine logs a failure of one kind when the trace is off.
const FAIL_LOG_LIMIT: u8 = 4;

/// The kinds of failures, for the limit of the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fail {
    /// The picture info cannot be read.
    PicInfo,
    /// The bitstream has a bad size or cannot be read.
    Bitstream,
    /// A buffer of the codec (probabilities) cannot be read.
    CodecBuffer,
    /// The headers cannot be written from the picture info.
    Headers,
    /// The output picture has no surface register.
    Surface,
    /// The decoder refused the frame.
    Decode,
    /// A reference picture is not known, or a value cannot be said in the new headers.
    Inexact,
}

const FAIL_KINDS: usize = 7;

/// What the decoder gave for one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// A picture of this size, kept in the frame store.
    Picture(u32, u32),
    /// The decoder took the data and gave no picture.
    NoPicture,
    /// The decoder refused the data, or the picture has no surface.
    Failed,
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Picture(width, height) => write!(f, "picture {width}x{height}"),
            Self::NoPicture => f.write_str("no picture"),
            Self::Failed => f.write_str("failed"),
        }
    }
}

/// What the decode of one picture works with.
pub(crate) struct Cx<'a> {
    pub regs: &'a Registers,
    pub host: &'a mut dyn EngineHost,
    pub frames: &'a mut FrameStore,
    fails: &'a mut [u8; FAIL_KINDS],
    /// The number of this `EXECUTE` (from 0), for the log and the names of the dumps.
    pub number: u64,
}

impl Cx<'_> {
    pub fn trace(&self) -> bool {
        self.host.trace()
    }

    /// Reads `len` bytes of the buffer that the address register `method` names.
    pub fn read_buffer(&mut self, method: u32, len: usize) -> Option<Vec<u8>> {
        let iova = self.regs.address(method);
        if iova == 0 || len > MAX_BITSTREAM {
            return None;
        }
        let mut data = vec![0u8; len];
        self.host.read(iova, &mut data).then_some(data)
    }

    /// Logs a failure: always with the trace on, else only the first few of each kind.
    pub fn fail(&mut self, kind: Fail, args: fmt::Arguments<'_>) {
        let count = self.fails.get_mut(kind as usize);
        let seen = count.as_deref().copied().unwrap_or(FAIL_LOG_LIMIT);
        if let Some(count) = count {
            *count = seen.saturating_add(1);
        }
        if seen < FAIL_LOG_LIMIT || self.host.trace() {
            let number = self.number;
            self.host.log(format_args!("NVDEC: frame {number}: {args}"));
        }
    }

    /// Logs a line when the trace is on.
    pub fn note(&mut self, args: fmt::Arguments<'_>) {
        if self.host.trace() {
            let number = self.number;
            self.host.log(format_args!("NVDEC: frame {number}: {args}"));
        }
    }

    /// Keeps `data` as the file `nvdec_<n>_<what>.bin` when the trace is on.
    pub fn dump(&mut self, what: &str, data: &[u8]) {
        if self.host.trace() {
            self.host.dump(&format!("nvdec_{}_{what}.bin", self.number), data);
        }
    }

    fn drain_ready(&mut self) {
        while let Ok(Some((tag, frame))) = self.host.poll_decoded(false) {
            if tag != 0 {
                if let Some(old) = self.frames.insert(tag, frame) {
                    self.host.recycle_frame(old);
                }
            } else {
                self.host.recycle_frame(frame);
            }
        }
    }

    /// Submits a hidden synthetic frame (for example a VP9 hidden-frame marker) without assigning a
    /// target surface, while still storing any previously finished frame harvested during `submit_decode`.
    pub fn submit_hidden(&mut self, codec: Codec, data: &[u8]) -> Result<(), crate::video::DecodeError> {
        if let Some((tag, frame)) = self.host.submit_decode(codec, data, 0)? {
            if tag != 0 {
                if let Some(old) = self.frames.insert(tag, frame) {
                    self.host.recycle_frame(old);
                }
            } else {
                self.host.recycle_frame(frame);
            }
        }
        Ok(())
    }

    /// Gives `data` to the decoder. A picture goes into the frame store as the content of the surface
    /// whose luma plane is at `luma` (`None`: the output picture has no register).
    pub fn decode(&mut self, codec: Codec, data: &[u8], luma: Option<u64>) -> Outcome {
        self.drain_ready();
        // Evict any stale frame cached at `luma` before submitting an async decode so VIC does
        // not treat a previous video frame at the reused surface address as ready.
        if let Some(addr) = luma {
            if let Some(old) = self.frames.remove(addr) {
                self.host.recycle_frame(old);
            }
        }
        match self.host.submit_decode(codec, data, luma.unwrap_or(0)) {
            Ok(Some((tag, frame))) => {
                let target = if tag != 0 { Some(tag) } else { luma };
                let Some(luma) = target else {
                    self.host.recycle_frame(frame);
                    self.fail(Fail::Surface, format_args!("the output picture has no surface register"));
                    return Outcome::Failed;
                };
                let outcome = Outcome::Picture(frame.width, frame.height);
                // The hardware writes the picture into the memory of the surface (NV12: the luma plane at
                // `luma`, the plane of interleaved chroma at the chroma register of the same index, with
                // the pitches of the picture info). Nothing reads that memory but VIC, and VIC of this
                // crate takes the picture from the frame store. If a game reads the surface itself, the
                // write of the planes (`EngineHost::write`) belongs here.
                if let Some(old) = self.frames.insert(luma, frame) {
                    self.host.recycle_frame(old);
                }
                self.drain_ready();
                outcome
            }
            Ok(None) => {
                self.drain_ready();
                Outcome::NoPicture
            }
            Err(error) => {
                self.drain_ready();
                self.fail(
                    Fail::Decode,
                    format_args!("the decoder refused {} bytes of {codec:?}: {error:?}", data.len()),
                );
                Outcome::Failed
            }
        }
    }
}

/// The NVDEC engine.
#[derive(Default)]
pub struct Nvdec {
    regs: Registers,
    /// Number of `EXECUTE` writes so far.
    executes: u64,
    fails: [u8; FAIL_KINDS],
    /// One bit per codec id (0 to 31) that the engine has said it does not decode.
    unsupported_said: u32,
    vp9: vp9::Vp9State,
    vp8: vp8::Vp8State,
}

impl Nvdec {
    /// Resets per-stream codec state (for example when `/dev/nvhost-nvdec` closes between videos).
    pub fn reset_stream(&mut self) {
        self.vp9 = vp9::Vp9State::default();
        self.vp8 = vp8::Vp8State::default();
    }

    /// The registers of the engine.
    pub fn registers(&self) -> &Registers {
        &self.regs
    }

    fn execute(&mut self, host: &mut dyn EngineHost, frames: &mut FrameStore) {
        let codec = self.regs.codec_id();
        let number = self.executes;
        self.executes += 1;
        let mut cx = Cx { regs: &self.regs, host, frames, fails: &mut self.fails, number };
        match codec {
            CodecId::H264 => h264::decode(&mut cx),
            CodecId::Vp9 => vp9::decode(&mut self.vp9, &mut cx),
            CodecId::Vp8 => vp8::decode(&mut self.vp8, &mut cx),
            other => {
                let raw = self.regs.get(regs::SET_APPLICATION_ID);
                let bit = 1u32 << (raw & 31);
                if self.unsupported_said & bit == 0 {
                    self.unsupported_said |= bit;
                    cx.host.log(format_args!("NVDEC: codec {} (id {raw}) not supported yet", other.name()));
                }
                dump_unknown(&mut cx);
            }
        }
    }
}

/// Keeps what can be read of the picture info and the bitstream of a codec that the engine does not know.
/// The sizes are not known, so the dumps have a fixed size, or less when less memory is mapped.
fn dump_unknown(cx: &mut Cx<'_>) {
    if !cx.trace() {
        return;
    }
    for (what, method, mut len) in [
        ("picinfo", regs::SET_DRV_PIC_SETUP_OFFSET, 0x1000usize),
        ("bitstream", regs::SET_IN_BUF_BASE_OFFSET, 0x4_0000),
    ] {
        while len >= 0x100 {
            if let Some(data) = cx.read_buffer(method, len) {
                cx.dump(what, &data);
                break;
            }
            len /= 2;
        }
    }
}

impl Engine for Nvdec {
    fn write_method(&mut self, method: u32, value: u32, host: &mut dyn EngineHost, frames: &mut FrameStore) {
        self.regs.set(method, value);
        if method == regs::EXECUTE {
            self.execute(host, frames);
        }
    }
}
