//! The engines behind host1x channels (NVDEC, VIC) and what they get from the channel.
//!
//! The channel (module `channel`/`host1x`) reads the command stream of a submit. Each engine sits behind the
//! THI interface of host1x: the stream writes the THI method `METHOD0` with the number of an engine register
//! and the THI method `METHOD1` with its value. The channel turns this pair into one call of
//! [`Engine::write_method`]. Syncpoint increments (THI method 0) are done by the channel, after the methods
//! before them; the engines run each command at once (synchronously), so an increment means "done".

use alloc::vec::Vec;
use core::fmt;

use crate::video::{Codec, DecodeError, DecodedFrame};

/// Host1x class of the host itself.
pub const CLASS_HOST1X: u32 = 0x01;
/// Host1x class of NVDEC.
pub const CLASS_NVDEC: u32 = 0xF0;
/// Host1x class of VIC.
pub const CLASS_VIC: u32 = 0x5D;

/// What an engine can reach. Addresses are device addresses (IOVA) as the game put them into the registers
/// of the engine; the channel translates them to memory of the process.
pub trait EngineHost {
    /// Reads `out.len()` bytes at the device address `iova`. `false` when it is not mapped.
    fn read(&mut self, iova: u64, out: &mut [u8]) -> bool;
    /// Writes `data` at the device address `iova`. `false` when it is not mapped.
    fn write(&mut self, iova: u64, data: &[u8]) -> bool;
    /// Optional zero-copy write into mapped guest memory at `iova` for `len` bytes.
    fn write_in_place(&mut self, _iova: u64, _len: usize, _fill: &mut dyn FnMut(&mut [u8])) -> Option<bool> {
        None
    }
    /// Decodes one frame (see [`crate::video`]).
    fn decode(&mut self, codec: Codec, data: &[u8]) -> Result<Option<DecodedFrame>, DecodeError>;
    /// Submits one frame with an associated `tag` for optional pipelined decoding.
    fn submit_decode(
        &mut self,
        codec: Codec,
        data: &[u8],
        tag: u64,
    ) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        self.decode(codec, data).map(|opt| opt.map(|f| (tag, f)))
    }
    /// Polls one completed `(tag, frame)` from pipelined decoding.
    fn poll_decoded(&mut self, _wait: bool) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        Ok(None)
    }
    /// Returns an evicted or replaced [`DecodedFrame`] so its allocations can be reused.
    fn recycle_frame(&mut self, _frame: DecodedFrame) {}
    /// Writes one line to the log.
    fn log(&mut self, args: fmt::Arguments<'_>);
    /// `true` when the trace of the service is on.
    fn trace(&self) -> bool;
    /// Keeps a file for a replay on the host (only when [`EngineHost::trace`] is on).
    fn dump(&mut self, name: &str, data: &[u8]);
}

/// An engine behind a host1x channel.
pub trait Engine {
    /// Writes `value` into the engine register number `method` (the value that the stream wrote into THI
    /// `METHOD0`; the byte offset of the register is `method * 4`). A write to an "execute" register runs the
    /// command at once.
    fn write_method(&mut self, method: u32, value: u32, host: &mut dyn EngineHost, frames: &mut FrameStore);
}

/// How many decoded frames [`FrameStore`] keeps. A 1920x1080 frame in YUV 4:2:0 is about 3 MiB, so 32 frames
/// are about 100 MiB of heap at most (the store holds one frame per output surface, so it only fills up when
/// the game has that many surfaces).
///
/// The store holds the frames between their decode and their conversion by VIC. Measured with Super Mario
/// Galaxy (run mario20, 2026-12-08): the player decodes about 9 frames ahead of the conversion (VIC of submit 13
/// read the surface that NVDEC wrote in submit 3), and each frame has a surface of its own. With 8 frames the
/// store had lost the frame before VIC asked for it; VIC then read the empty surface and the video was green
/// (252 of 256 conversions).
pub const FRAME_STORE_CAP: usize = 32;

/// Frames that NVDEC decoded, keyed by the device address of the luma plane of their output surface.
///
/// NVDEC puts a frame here; VIC looks for the surface address of its input here before it reads memory. The
/// two engines meet without one knowing the memory layout of the other. The oldest frame goes when the
/// store is full.
#[derive(Default)]
pub struct FrameStore {
    frames: Vec<(u64, u64, DecodedFrame)>,
    clock: u64,
}

impl FrameStore {
    /// An empty store.
    pub const fn new() -> Self {
        Self { frames: Vec::new(), clock: 0 }
    }

    /// Keeps `frame` as the content of the surface whose luma plane is at `luma_iova`, returning any
    /// replaced or evicted frame so its backing buffers can be recycled.
    pub fn insert(&mut self, luma_iova: u64, frame: DecodedFrame) -> Option<DecodedFrame> {
        self.clock += 1;
        if let Some(slot) = self.frames.iter_mut().find(|f| f.0 == luma_iova) {
            slot.1 = self.clock;
            return Some(core::mem::replace(&mut slot.2, frame));
        }
        let oldest = (self.frames.len() >= FRAME_STORE_CAP)
            .then(|| self.frames.iter().enumerate().min_by_key(|(_, f)| f.1).map(|(i, _)| i))
            .flatten();
        let evicted = oldest.map(|i| self.frames.swap_remove(i).2);
        self.frames.push((luma_iova, self.clock, frame));
        evicted
    }

    /// Removes and returns any frame cached at `luma_iova`.
    pub fn remove(&mut self, luma_iova: u64) -> Option<DecodedFrame> {
        let idx = self.frames.iter().position(|f| f.0 == luma_iova)?;
        Some(self.frames.swap_remove(idx).2)
    }

    /// Removes every cached frame from the store, passing each to `on_frame` for buffer recycling.
    pub fn drain_all(&mut self, mut on_frame: impl FnMut(DecodedFrame)) {
        for (_, _, frame) in self.frames.drain(..) {
            on_frame(frame);
        }
    }

    /// The frame of the surface whose luma plane is at `luma_iova`.
    pub fn get(&self, luma_iova: u64) -> Option<&DecodedFrame> {
        self.frames.iter().find(|f| f.0 == luma_iova).map(|f| &f.2)
    }

    /// Number of frames in the store.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// `true` when the store has no frame.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

/// Times of a kind of work, summed over a window of [`Timing::WINDOW`] runs (a measurement for the log).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    runs: u32,
    total_ns: u64,
    max_ns: u64,
}

/// What [`Timing::add`] gives at the end of a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub runs: u32,
    pub avg_us: u64,
    pub max_us: u64,
}

impl Timing {
    /// Runs per window.
    pub const WINDOW: u32 = 64;

    /// No runs yet.
    pub const fn new() -> Self {
        Self { runs: 0, total_ns: 0, max_ns: 0 }
    }

    /// Adds one run of `ns` nanoseconds. At the end of a window gives its average and its maximum and starts a
    /// new window.
    pub fn add(&mut self, ns: u64) -> Option<Window> {
        self.runs += 1;
        self.total_ns = self.total_ns.saturating_add(ns);
        self.max_ns = self.max_ns.max(ns);
        if self.runs < Self::WINDOW {
            return None;
        }
        let w =
            Window { runs: self.runs, avg_us: self.total_ns / u64::from(self.runs) / 1000, max_us: self.max_ns / 1000 };
        *self = Self::default();
        Some(w)
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn a_window_gives_average_and_maximum_and_starts_again() {
        let mut t = Timing::default();
        for i in 0..Timing::WINDOW - 1 {
            assert_eq!(t.add(if i == 5 { 9_000_000 } else { 1_000_000 }), None);
        }
        let w = t.add(1_000_000).unwrap();
        assert_eq!(w.runs, Timing::WINDOW);
        assert_eq!(w.max_us, 9000);
        assert_eq!(w.avg_us, (63 * 1000 + 9000) / 64);
        assert_eq!(t, Timing::default());
    }

    #[test]
    fn frame_store_remove_and_drain_all() {
        let mut store = FrameStore::default();
        assert!(store.insert(0x1000, DecodedFrame { width: 16, height: 16, ..DecodedFrame::default() }).is_none());
        assert!(store.insert(0x2000, DecodedFrame { width: 32, height: 32, ..DecodedFrame::default() }).is_none());

        assert_eq!(store.remove(0x1000).map(|f| f.width), Some(16));
        assert!(store.remove(0x1000).is_none());
        assert_eq!(store.len(), 1);
        assert_eq!(store.get(0x2000).map(|f| f.width), Some(32));

        let mut drained = Vec::new();
        store.drain_all(|f| drained.push(f.width));
        assert!(store.is_empty());
        assert_eq!(drained, [32]);
    }
}
