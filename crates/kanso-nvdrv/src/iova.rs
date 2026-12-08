//! The device address space (IOVA) of the host1x engines, and the [`EngineHost`] over it.
//!
//! `MAP_CMD_BUFFER` answers a 32-bit device address per nvmap handle, and the engine registers hold
//! `IOVA >> 8`. The CPU addresses of the process are wider than 32 bits, so the service keeps its own space:
//! from [`IOVA_BASE`] up, page aligned, one range per nvmap handle. A handle keeps its range until the handle
//! is freed (like Ryujinx `NvHostChannelDeviceFile.MapCommandBuffer`, which keeps `DmaMapAddress` for the
//! life of the handle), so the frames that NVDEC keeps under a device address stay valid for VIC.

use alloc::vec::Vec;
use core::fmt;

use crate::engine::EngineHost;
use crate::platform::NvPlatform;
use crate::video::{Codec, DecodeError, DecodedFrame};

/// First device address that the service hands out.
pub const IOVA_BASE: u64 = 0x1000_0000;
/// End (exclusive) of the device address space: device addresses are 32 bits.
pub const IOVA_END: u64 = 0x1_0000_0000;
/// Alignment of each range (a page; more than the 256 bytes that `IOVA >> 8` needs).
pub const IOVA_ALIGN: u64 = 0x1000;

/// One mapped range: device address, size, CPU address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IovaRange {
    pub iova: u64,
    pub size: u64,
    pub cpu: u64,
}

/// The ranges of the device address space, sorted by device address.
#[derive(Default)]
pub struct IovaSpace {
    ranges: Vec<IovaRange>,
}

impl IovaSpace {
    /// An empty space.
    pub const fn new() -> Self {
        Self { ranges: Vec::new() }
    }

    /// Maps `size` bytes at the CPU address `cpu` to a free device range (first fit). `None` when `size` is 0
    /// or the space is full.
    pub fn map(&mut self, cpu: u64, size: u64) -> Option<u64> {
        if size == 0 {
            return None;
        }
        let len = size.checked_add(IOVA_ALIGN - 1)? & !(IOVA_ALIGN - 1);
        let mut start = IOVA_BASE;
        let mut at = self.ranges.len();
        for (i, r) in self.ranges.iter().enumerate() {
            if start.checked_add(len)? <= r.iova {
                at = i;
                break;
            }
            start = align_up(r.iova.checked_add(r.size)?)?;
        }
        if start.checked_add(len)? > IOVA_END {
            return None;
        }
        self.ranges.insert(
            at,
            IovaRange {
                iova: start,
                size,
                cpu,
            },
        );
        Some(start)
    }

    /// Removes the range that starts at `iova`. `false` when there is none.
    pub fn unmap(&mut self, iova: u64) -> bool {
        match self.ranges.iter().position(|r| r.iova == iova) {
            Some(i) => {
                self.ranges.remove(i);
                true
            }
            None => false,
        }
    }

    /// The CPU address of `len` bytes at the device address `iova`. `None` when the bytes are not all inside
    /// one mapped range.
    pub fn translate(&self, iova: u64, len: u64) -> Option<u64> {
        let r = self.find(iova)?;
        let off = iova - r.iova;
        if off.checked_add(len)? > r.size {
            return None;
        }
        r.cpu.checked_add(off)
    }

    /// The range that holds the device address `iova`.
    pub fn find(&self, iova: u64) -> Option<&IovaRange> {
        let i = self.ranges.partition_point(|r| r.iova <= iova);
        let r = self.ranges.get(i.checked_sub(1)?)?;
        (iova < r.iova.checked_add(r.size)?).then_some(r)
    }

    /// Number of mapped ranges.
    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    /// `true` when nothing is mapped.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }
}

fn align_up(v: u64) -> Option<u64> {
    Some(v.checked_add(IOVA_ALIGN - 1)? & !(IOVA_ALIGN - 1))
}

/// What an engine reaches: the device address space over the memory of the platform.
pub struct IovaHost<'a> {
    pub space: &'a IovaSpace,
    pub plat: &'a mut dyn NvPlatform,
}

impl EngineHost for IovaHost<'_> {
    fn read(&mut self, iova: u64, out: &mut [u8]) -> bool {
        match self.space.translate(iova, out.len() as u64) {
            Some(cpu) => self.plat.read(cpu, out),
            None => false,
        }
    }

    fn write(&mut self, iova: u64, data: &[u8]) -> bool {
        match self.space.translate(iova, data.len() as u64) {
            Some(cpu) => self.plat.write(cpu, data),
            None => false,
        }
    }

    fn write_in_place(&mut self, iova: u64, len: usize, fill: &mut dyn FnMut(&mut [u8])) -> Option<bool> {
        match self.space.translate(iova, len as u64) {
            Some(cpu) => self.plat.write_in_place(cpu, len, fill),
            None => Some(false),
        }
    }

    fn decode(&mut self, codec: Codec, data: &[u8]) -> Result<Option<DecodedFrame>, DecodeError> {
        self.plat.decode(codec, data)
    }

    fn submit_decode(&mut self, codec: Codec, data: &[u8], tag: u64) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        self.plat.submit_decode(codec, data, tag)
    }

    fn poll_decoded(&mut self, wait: bool) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        self.plat.poll_decoded(wait)
    }

    fn recycle_frame(&mut self, frame: DecodedFrame) {
        self.plat.recycle_frame(frame);
    }

    fn log(&mut self, args: fmt::Arguments<'_>) {
        self.plat.log(args);
    }

    fn trace(&self) -> bool {
        self.plat.trace()
    }

    fn dump(&mut self, name: &str, data: &[u8]) {
        if self.plat.trace() {
            self.plat.dump(name, data);
        }
    }
}
