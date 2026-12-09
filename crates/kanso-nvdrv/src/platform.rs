//! What the driver service needs from the platform. The loader implements [`NvPlatform`]; tests use a fake.

use core::fmt;

use crate::video::{Codec, DecodeError, DecodedFrame};

/// A kernel event: the end that signals and the end that the game waits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventPair {
    pub writable: u32,
    pub readable: u32,
}

/// The platform under the driver service.
///
/// Addresses are CPU addresses of the process (the game runs in the same process as the loader, so an address
/// that the game passes is an address that the loader can read). The loader calls the service with the shim
/// lock held, so the methods may allocate.
pub trait NvPlatform {
    /// Reads `out.len()` bytes at `addr`. `false` when the range is not readable memory.
    fn read(&self, addr: u64, out: &mut [u8]) -> bool;
    /// Writes `data` at `addr`. `false` when the range is not writable memory.
    fn write(&mut self, addr: u64, data: &[u8]) -> bool;
    /// Optional zero-copy write into verified writable process memory at `addr` for `len` bytes.
    /// Returns `None` if unsupported (callers fall back to [`NvPlatform::write`]).
    fn write_in_place(&mut self, _addr: u64, _len: usize, _fill: &mut dyn FnMut(&mut [u8])) -> Option<bool> {
        None
    }
    /// Memory of the platform for a buffer that the game allocated without its own memory (nvmap alloc with
    /// address 0). Zeroed. `None` when there is no memory.
    fn alloc(&mut self, size: u64, align: u64) -> Option<u64>;
    /// Frees memory from [`NvPlatform::alloc`].
    fn free(&mut self, addr: u64, size: u64, align: u64);
    /// Creates a kernel event. `None` when the kernel refuses.
    fn create_event(&mut self) -> Option<EventPair>;
    /// Signals an event from [`NvPlatform::create_event`] (its writable end).
    fn signal_event(&mut self, writable: u32);
    /// Clears an event from [`NvPlatform::create_event`] (its writable end).
    fn clear_event(&mut self, writable: u32);
    /// Closes a kernel handle of the service itself (for example an event it made).
    ///
    /// Never for a handle that the game sent in a message: the game runs in the same process, so such a
    /// handle is the game's own handle and not a copy for the service, and the game closes it itself.
    fn close_handle(&mut self, handle: u32);
    /// Decodes one frame of compressed video. See [`crate::video`].
    fn decode(&mut self, codec: Codec, data: &[u8]) -> Result<Option<DecodedFrame>, DecodeError>;
    /// Submits one compressed frame with an associated surface `tag` for optional pipelined decoding.
    /// Returns an immediately finished `(tag, frame)` pair if available; defaults to synchronous [`Self::decode`].
    fn submit_decode(
        &mut self,
        codec: Codec,
        data: &[u8],
        tag: u64,
    ) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        self.decode(codec, data).map(|opt| opt.map(|f| (tag, f)))
    }
    /// Retrieves one finished `(tag, frame)` from pipelined decoding. When `wait` is `true`, blocks until
    /// one frame is ready or times out.
    fn poll_decoded(&mut self, _wait: bool) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        Ok(None)
    }
    /// Returns an evicted or replaced [`DecodedFrame`] so the decoder can reuse its backing buffers.
    fn recycle_frame(&mut self, _frame: DecodedFrame) {}
    /// Resets any active hardware decoder session when the NVDEC channel closes.
    fn reset_decoder(&mut self) {}
    /// Writes one line to the log of the loader.
    fn log(&mut self, args: fmt::Arguments<'_>);
    /// `true` when the trace of the service is on (flag file of the loader): then the service logs each
    /// command and each ioctl, and [`NvPlatform::dump`] keeps the inputs of the engines.
    fn trace(&self) -> bool;
    /// Keeps a file with the inputs of a command for a replay on the host (only called when
    /// [`NvPlatform::trace`] is on). `name` is a plain file name without folders, for example
    /// `nvdec_0003_h264.bin`.
    fn dump(&mut self, name: &str, data: &[u8]);
    /// Monotonic time in nanoseconds.
    fn now_ns(&self) -> u64;
}
