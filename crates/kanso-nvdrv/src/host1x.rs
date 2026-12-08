//! The host1x command stream: opcodes, method writes, and the THI methods in front of an engine.
//!
//! A command buffer of a submit is a list of 32-bit words. Each opcode word (bits 31..28 the opcode) sets
//! up method writes to the current class; the data words that follow are the values. Sources (facts):
//! Linux `drivers/gpu/host1x/hw/host1x0{1,6}_hardware.h` (`host1x_opcode_*`), and Ryujinx
//! `Ryujinx.Graphics.Host1x/Host1xDevice.cs`, `OpCode.cs` (MIT):
//! - 0 SETCLASS: class bits 15..6, offset 27..16, mask 5..0 (data words for the set bits of the mask)
//! - 1 INCR / 2 NONINCR: offset 27..16, count 15..0 (count data words; INCR moves the offset)
//! - 3 MASK: offset 27..16, mask 15..0
//! - 4 IMM: offset 27..16, the value in 15..0 (no data word)
//! - 5 RESTART: the fetch jumps to another address (not followed: the rest of the buffer is dropped)
//! - 6 GATHER: offset 27..16, insert 15, incr 14, count 13..0, then one address word. With insert the words
//!   at the address are data for the method; without, they are run as commands
//! - 7 SETSTRMID, 8 SETAPPID, 14 EXTEND (module locks): no effect here
//! - 9 SETPYLD: the count of the next INCR_W / NONINCR_W (10 / 11, offset 21..0)
//! - 12 GATHER_W, 13 RESTART_W: 64-bit forms of newer host1x (not on the Tegra X1): logged, buffer dropped
//!
//! For an engine class (NVDEC, VIC) the methods are the THI registers (Ryujinx `ThiRegisters.cs`): method
//! 0x00 INCR_SYNCPT (bits 7..0 the syncpoint, 15..8 the condition), 0x10 METHOD0 (an engine register number)
//! and 0x11 METHOD1 (its value). The SDK writes them with `INCR 0x10, 2` (`NvRmStreamPushFalconMethod`).

use alloc::vec::Vec;

/// THI method: increment a syncpoint (after the methods before it).
pub const THI_INCR_SYNCPT: u32 = 0x00;
/// THI method: the engine register number for the next METHOD1.
pub const THI_METHOD0: u32 = 0x10;
/// THI method: the value of the engine register named by METHOD0.
pub const THI_METHOD1: u32 = 0x11;

/// Host class method: increment a syncpoint (Ryujinx `Host1xClassRegisters.IncrSyncpt`).
pub const HOST_INCR_SYNCPT: u32 = 0x00;
/// Host class method: wait, syncpoint in bits 31..24, threshold in 23..0 (`WaitSyncpt`).
pub const HOST_WAIT_SYNCPT: u32 = 0x08;
/// Host class method: the threshold for the next WAIT_SYNCPT_32 (`LoadSyncptPayload32`).
pub const HOST_LOAD_SYNCPT_PAYLOAD_32: u32 = 0x4E;
/// Host class method: wait for the loaded threshold, syncpoint in bits 7..0 (`WaitSyncpt32`). The SDK
/// pushes `MASK 0x4E, 0b101` + threshold + id (`NvRmStreamPushWaits`).
pub const HOST_WAIT_SYNCPT_32: u32 = 0x50;

/// Something in the stream that the parser does not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unknown {
    /// An opcode without meaning here (the value is the opcode).
    Opcode(u32),
    /// RESTART / RESTART_W: the rest of the buffer is dropped.
    Restart,
    /// GATHER_W: the rest of the buffer is dropped.
    WideGather,
    /// A GATHER whose words could not be read (the value is the device address).
    GatherFault(u32),
    /// A GATHER inside the words of a GATHER (not run).
    NestedGather,
    /// The stream ended inside an opcode (missing data words).
    Truncated,
}

/// Where the parsed stream goes.
pub trait StreamSink {
    /// One method write to `class`.
    fn write(&mut self, class: u32, method: u32, value: u32);
    /// The `count` words at the device address `iova` (for GATHER). `None` when they are not mapped.
    fn fetch(&mut self, iova: u64, count: usize) -> Option<Vec<u32>>;
    /// Reports what the parser skipped (the sink logs it once).
    fn unknown(&mut self, what: Unknown, word: u32);
}

/// The state of the parser between words (and between the buffers of one submit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parser {
    class: u32,
    offset: u32,
    count: u32,
    mask: u32,
    incr: bool,
    payload: u32,
}

enum Flow {
    Go,
    Stop,
}

impl Parser {
    /// A parser whose current class is `class` (the class of the channel until the stream sets one).
    pub const fn new(class: u32) -> Self {
        Self {
            class,
            offset: 0,
            count: 0,
            mask: 0,
            incr: false,
            payload: 0,
        }
    }

    /// The current class.
    pub fn class(&self) -> u32 {
        self.class
    }

    /// Runs one command buffer.
    pub fn run(&mut self, words: &[u32], sink: &mut dyn StreamSink) {
        self.run_at(words, sink, 0);
        if self.count != 0 || self.mask != 0 {
            sink.unknown(Unknown::Truncated, self.count | self.mask);
            self.count = 0;
            self.mask = 0;
        }
    }

    fn run_at(&mut self, words: &[u32], sink: &mut dyn StreamSink, depth: u32) {
        let mut it = words.iter().copied();
        while let Some(w) = it.next() {
            if let Flow::Stop = self.step(w, &mut it, sink, depth) {
                return;
            }
        }
    }

    fn step(
        &mut self,
        w: u32,
        rest: &mut dyn Iterator<Item = u32>,
        sink: &mut dyn StreamSink,
        depth: u32,
    ) -> Flow {
        if self.mask != 0 {
            let bit = self.mask.trailing_zeros();
            self.mask &= !(1 << bit);
            sink.write(self.class, self.offset.wrapping_add(bit), w);
            return Flow::Go;
        }
        if self.count != 0 {
            self.count -= 1;
            sink.write(self.class, self.offset, w);
            if self.incr {
                self.offset = self.offset.wrapping_add(1);
            }
            return Flow::Go;
        }
        let offset = (w >> 16) & 0xFFF;
        match w >> 28 {
            0 => {
                self.class = (w >> 6) & 0x3FF;
                self.offset = offset;
                self.mask = w & 0x3F;
            }
            1 | 2 => {
                self.offset = offset;
                self.count = w & 0xFFFF;
                self.incr = w >> 28 == 1;
            }
            3 => {
                self.offset = offset;
                self.mask = w & 0xFFFF;
            }
            4 => sink.write(self.class, offset, w & 0xFFFF),
            5 | 13 => {
                sink.unknown(Unknown::Restart, w);
                return Flow::Stop;
            }
            6 => return self.gather(w, rest, sink, depth),
            7 | 8 | 14 => {}
            9 => self.payload = w & 0x0FFF_FFFF,
            10 | 11 => {
                self.offset = w & 0x3F_FFFF;
                self.count = self.payload;
                self.incr = w >> 28 == 10;
            }
            12 => {
                sink.unknown(Unknown::WideGather, w);
                return Flow::Stop;
            }
            op => sink.unknown(Unknown::Opcode(op), w),
        }
        Flow::Go
    }

    fn gather(
        &mut self,
        w: u32,
        rest: &mut dyn Iterator<Item = u32>,
        sink: &mut dyn StreamSink,
        depth: u32,
    ) -> Flow {
        let Some(addr) = rest.next() else {
            sink.unknown(Unknown::Truncated, w);
            return Flow::Stop;
        };
        let count = (w & 0x3FFF) as usize;
        let Some(data) = sink.fetch(u64::from(addr), count) else {
            sink.unknown(Unknown::GatherFault(addr), w);
            return Flow::Go;
        };
        if w & (1 << 15) != 0 {
            let mut method = (w >> 16) & 0xFFF;
            for v in data {
                sink.write(self.class, method, v);
                if w & (1 << 14) != 0 {
                    method = method.wrapping_add(1);
                }
            }
        } else if depth > 0 {
            sink.unknown(Unknown::NestedGather, w);
        } else {
            self.run_at(&data, sink, depth + 1);
        }
        Flow::Go
    }
}
