//! The host1x channel devices (`/dev/nvhost-nvdec`, `/dev/nvhost-vic`, `/dev/nvhost-nvjpg`): their ioctls,
//! and the submit that runs a command stream on the engines.
//!
//! Ioctls, numbers and layouts from Ryujinx `NvHostChannelDeviceFile.cs` and its `Types/*.cs` (MIT), checked
//! against the SDK of Super Mario Galaxy (`NvRmChannelOpen`, `NvRmChannelSubmit`, `NvRmChannelMapCmdBuf`,
//! the reloc helper behind them, `NvRmChannelGetModuleSyncPoint`, `NvRmChannelSetSubmitTimeout`,
//! `NvRmChannelGet/SetModuleClockRate`):
//! - type 0x00: 0x01 SUBMIT (size = the whole struct), 0x02 GET_SYNCPOINT `{u32 param; u32 value (out)}`,
//!   0x03 GET_WAITBASE (same), 0x07 SET_SUBMIT_TIMEOUT `{u32}`, 0x08 SET_CLK_RATE `{u32 rate; u32 module}`,
//!   0x09 MAP_CMD_BUFFER, 0x0A UNMAP_CMD_BUFFER, 0x23 GET_CLK_RATE `{u32 rate (out); u32 module}`. The SDK
//!   uses 0x24 / 0x25 / 0x26 instead of 0x01 / 0x09 / 0x0A when the channel is in its "high priority" mode
//!   (`NvRmChannelSetModuleHighPriority` sets the flag; on a TIMEOUT of 0x25 it retries 0x09), so these are
//!   the same commands here.
//! - type 0x48 ('H'): 0x01 SET_NVMAP_FD `{u32 fd}`, 0x03 SET_TIMEOUT `{u32}`, 0x0D SET_PRIORITY `{u32}`.
//!
//! SUBMIT: `{u32 num_cmdbufs; u32 num_relocs; u32 num_syncpt_incrs; u32 num_fences}`, then
//! `num_cmdbufs * {u32 mem; u32 offset; u32 words}`, `num_relocs * {u32 cmdbuf_mem; u32 cmdbuf_offset;
//! u32 target; u32 target_offset}`, `num_relocs * u32 shift`, `num_syncpt_incrs * {u32 id; u32 incrs;
//! u32 reserved[3]}`, `num_fences * u32 threshold (out)`.
//!
//! Relocations: the SDK patches them into the command buffer itself before the submit (it maps the targets
//! with MAP_CMD_BUFFER and writes `(iova + target_offset) >> shift` with `NvRmMemWrite`), and sends them
//! along. Ryujinx ignores them. Here they are applied again with the same formula (the same value, so it does
//! no harm, and it covers a client that leaves the patching to the driver).

use alloc::format;
use alloc::vec::Vec;

use crate::ctrl::{reached, Outcome, Syncpoints};
use crate::engine::{Engine, FrameStore, Timing, CLASS_HOST1X, CLASS_NVDEC, CLASS_VIC};
use crate::host1x::{self, Parser, StreamSink, Unknown};
use crate::ioctl::{get_u32, once, put_u32, IoctlCode, LogOnce, TYPE_NVHOST, TYPE_NVHOST_CUSTOM};
use crate::iova::{IovaHost, IovaSpace};
use crate::nvdec::Nvdec;
use crate::nvmap::NvMap;
use crate::platform::NvPlatform;
use crate::result;
use crate::vic::Vic;

/// Syncpoints per channel device (Ryujinx `MaxModuleSyncpoint`).
pub const MAX_MODULE_SYNCPOINTS: usize = 16;
/// Host1x class of NVJPG (Ryujinx `ClassId.Nvjpg`); Kanso has no engine for it.
pub const CLASS_NVJPG: u32 = 0xC0;
/// Most words of one command buffer (16 MiB).
const MAX_CMDBUF_WORDS: u32 = 1 << 22;
/// The clock rate that GET_CLK_RATE answers before the game set one (the top rate of NVDEC on the Tegra X1).
const DEFAULT_CLK_RATE: u32 = 716_800_000;

/// Which channel device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelKind {
    Nvdec,
    Vic,
    Nvjpg,
}

impl ChannelKind {
    /// The host1x class of the engine of the channel.
    pub fn class(self) -> u32 {
        match self {
            Self::Nvdec => CLASS_NVDEC,
            Self::Vic => CLASS_VIC,
            Self::Nvjpg => CLASS_NVJPG,
        }
    }

    /// Short name for logs and dump files.
    pub fn name(self) -> &'static str {
        match self {
            Self::Nvdec => "nvdec",
            Self::Vic => "vic",
            Self::Nvjpg => "nvjpg",
        }
    }

    /// Index into the per-device tables.
    pub fn index(self) -> usize {
        match self {
            Self::Nvdec => 0,
            Self::Vic => 1,
            Self::Nvjpg => 2,
        }
    }
}

/// The state of one open channel fd.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelState {
    pub kind: ChannelKind,
    pub nvmap_fd: u32,
    pub submit_timeout: u32,
    pub timeout: u32,
    pub priority: u32,
    pub clk_rate: u32,
}

impl ChannelState {
    /// A fresh channel of `kind`.
    pub fn new(kind: ChannelKind) -> Self {
        Self {
            kind,
            nvmap_fd: 0,
            submit_timeout: 0,
            timeout: 3000,
            priority: 0,
            clk_rate: DEFAULT_CLK_RATE,
        }
    }
}

/// The engines and what they share: one set for all channels of the service.
#[derive(Default)]
pub struct Engines {
    pub nvdec: Nvdec,
    pub vic: Vic,
    pub frames: FrameStore,
    /// The last THI METHOD0 of NVDEC and VIC.
    pub thi_method0: [u32; 2],
    /// Submits so far (numbers the dump files).
    pub submits: u32,
    /// Time of the submits, by [`ChannelKind::index`] (logged at the end of each window).
    pub submit_time: [Timing; 3],
}

/// What a channel ioctl reaches of the service.
pub struct ChannelCtx<'a> {
    pub nvmap: &'a mut NvMap,
    pub space: &'a mut IovaSpace,
    pub syncpts: &'a mut Syncpoints,
    pub engines: &'a mut Engines,
    /// The syncpoints of this channel device, by parameter of GET_SYNCPOINT (0: none yet).
    pub dev_syncpts: &'a mut [u32; MAX_MODULE_SYNCPOINTS],
    pub plat: &'a mut dyn NvPlatform,
    pub log: &'a mut LogOnce,
}

fn done(result: u32) -> Outcome {
    Outcome {
        result,
        incremented: false,
    }
}

/// Runs one ioctl of a channel fd.
pub fn ioctl(
    ch: &mut ChannelState,
    code: IoctlCode,
    args: &mut [u8],
    cx: &mut ChannelCtx<'_>,
) -> Outcome {
    let u32_arg = |args: &[u8]| get_u32(args, 0);
    match (code.kind(), code.nr()) {
        (TYPE_NVHOST_CUSTOM, 0x01 | 0x24) => submit(ch, args, cx),
        (TYPE_NVHOST_CUSTOM, 0x02) => done(get_syncpoint(args, cx)),
        (TYPE_NVHOST_CUSTOM, 0x03) => done(match get_u32(args, 0) {
            Some(_) if put_u32(args, 4, 0) => result::SUCCESS,
            _ => result::INVALID_SIZE,
        }),
        (TYPE_NVHOST_CUSTOM, 0x07) => done(set(&mut ch.submit_timeout, u32_arg(args))),
        (TYPE_NVHOST_CUSTOM, 0x08) => done(set(&mut ch.clk_rate, u32_arg(args))),
        (TYPE_NVHOST_CUSTOM, 0x09 | 0x25) => done(map_buffers(args, cx, true)),
        (TYPE_NVHOST_CUSTOM, 0x0A | 0x26) => done(map_buffers(args, cx, false)),
        (TYPE_NVHOST_CUSTOM, 0x23) => done(if put_u32(args, 0, ch.clk_rate) {
            result::SUCCESS
        } else {
            result::INVALID_SIZE
        }),
        (TYPE_NVHOST, 0x01) => done(set(&mut ch.nvmap_fd, u32_arg(args))),
        (TYPE_NVHOST, 0x03) => done(set(&mut ch.timeout, u32_arg(args))),
        (TYPE_NVHOST, 0x0D) => done(set(&mut ch.priority, u32_arg(args))),
        _ => done(result::NOT_IMPLEMENTED),
    }
}

fn set(field: &mut u32, value: Option<u32>) -> u32 {
    match value {
        Some(v) => {
            *field = v;
            result::SUCCESS
        }
        None => result::INVALID_SIZE,
    }
}

fn get_syncpoint(args: &mut [u8], cx: &mut ChannelCtx<'_>) -> u32 {
    let Some(param) = get_u32(args, 0) else {
        return result::INVALID_SIZE;
    };
    let Some(slot) = cx.dev_syncpts.get_mut(param as usize) else {
        return result::BAD_VALUE;
    };
    if *slot == 0 {
        match cx.syncpts.alloc() {
            Some(id) => *slot = id,
            // Ryujinx answers TryAgain (TIMEOUT) when no syncpoint is free.
            None => return result::TIMEOUT,
        }
    }
    if !put_u32(args, 4, *slot) {
        return result::INVALID_SIZE;
    }
    result::SUCCESS
}

/// MAP_CMD_BUFFER / UNMAP_CMD_BUFFER: `{u32 num_entries; u32 data_address; u8 attach_host_ch_das;
/// u8 pad[3]}` then `num_entries * {u32 handle; u32 iova (out)}`. A handle keeps its device address until it
/// is freed, so UNMAP only checks the handles (like Ryujinx).
fn map_buffers(args: &mut [u8], cx: &mut ChannelCtx<'_>, map: bool) -> u32 {
    let Some(n) = get_u32(args, 0) else {
        return result::INVALID_SIZE;
    };
    let fits = (n as usize)
        .checked_mul(8)
        .and_then(|b| b.checked_add(12))
        .is_some_and(|end| end <= args.len());
    if !fits {
        return result::INVALID_SIZE;
    }
    for i in 0..n as usize {
        let at = 12 + i * 8;
        let Some(handle) = get_u32(args, at) else {
            return result::INVALID_SIZE;
        };
        if cx.nvmap.get(handle).is_none() {
            return result::BAD_VALUE;
        }
        if map {
            let Some(iova) = cx.nvmap.iova_of(handle, cx.space) else {
                return result::INSUFFICIENT_MEMORY;
            };
            put_u32(args, at + 4, iova as u32);
        }
    }
    result::SUCCESS
}

/// The parts of a SUBMIT struct, as byte offsets into it.
struct SubmitLayout {
    cmdbufs: (usize, usize),
    relocs: (usize, usize),
    shifts: usize,
    incrs: (usize, usize),
    fences: (usize, usize),
}

fn layout(args: &[u8]) -> Option<SubmitLayout> {
    let count = |off| get_u32(args, off).map(|v| v as usize);
    let (nc, nr, ni, nf) = (count(0)?, count(4)?, count(8)?, count(12)?);
    let cmdbufs = 16usize;
    let relocs = cmdbufs.checked_add(nc.checked_mul(12)?)?;
    let shifts = relocs.checked_add(nr.checked_mul(16)?)?;
    let incrs = shifts.checked_add(nr.checked_mul(4)?)?;
    let fences = incrs.checked_add(ni.checked_mul(20)?)?;
    let end = fences.checked_add(nf.checked_mul(4)?)?;
    (end <= args.len()).then_some(SubmitLayout {
        cmdbufs: (cmdbufs, nc),
        relocs: (relocs, nr),
        shifts,
        incrs: (incrs, ni),
        fences: (fences, nf),
    })
}

fn submit(ch: &ChannelState, args: &mut [u8], cx: &mut ChannelCtx<'_>) -> Outcome {
    let t0 = cx.plat.now_ns();
    let out = submit_inner(ch, args, cx);
    let ns = cx.plat.now_ns().saturating_sub(t0);
    if let Some(w) = cx.engines.submit_time.get_mut(ch.kind.index()).and_then(|t| t.add(ns)) {
        cx.plat.log(format_args!(
            "nvdrv: time of the last {} {} submits: average {} us, longest {} us",
            w.runs,
            ch.kind.name(),
            w.avg_us,
            w.max_us
        ));
    }
    out
}

fn submit_inner(ch: &ChannelState, args: &mut [u8], cx: &mut ChannelCtx<'_>) -> Outcome {
    let Some(lay) = layout(args) else {
        return done(result::INVALID_SIZE);
    };
    // Check everything before any change.
    let mut bufs = Vec::new();
    for i in 0..lay.cmdbufs.1 {
        let at = lay.cmdbufs.0 + i * 12;
        let (Some(mem), Some(off), Some(words)) = (
            get_u32(args, at),
            get_u32(args, at + 4),
            get_u32(args, at + 8),
        ) else {
            return done(result::INVALID_SIZE);
        };
        let Some(h) = cx.nvmap.get(mem).filter(|h| h.allocated) else {
            return submit_failed(ch, cx, "cmdbuf handle", mem);
        };
        let len = u64::from(words) * 4;
        if words > MAX_CMDBUF_WORDS || u64::from(off) + len > u64::from(h.size) {
            return submit_failed(ch, cx, "cmdbuf range", mem);
        }
        bufs.push((h.addr.wrapping_add(u64::from(off)), words as usize));
    }
    let mut incrs = Vec::new();
    for i in 0..lay.incrs.1 {
        let at = lay.incrs.0 + i * 20;
        let (Some(id), Some(n)) = (get_u32(args, at), get_u32(args, at + 4)) else {
            return done(result::INVALID_SIZE);
        };
        if cx.syncpts.read(id).is_none() {
            return submit_failed(ch, cx, "syncpoint id", id);
        }
        incrs.push((id, n));
    }
    let fences: Vec<(u32, u32)> = incrs
        .iter()
        .filter_map(|&(id, n)| Some((id, cx.syncpts.add_max(id, n)?)))
        .collect();
    apply_relocs(args, &lay, cx);

    cx.engines.submits = cx.engines.submits.wrapping_add(1);
    let number = cx.engines.submits;
    let trace = cx.plat.trace();
    let mut dump = Vec::new();
    let mut parser = Parser::new(ch.kind.class());
    let mut total_words = 0usize;
    for (addr, words) in bufs {
        let mut bytes = alloc::vec![0u8; words * 4];
        if !cx.plat.read(addr, &mut bytes) {
            submit_failed(ch, cx, "cmdbuf read", (addr >> 12) as u32);
            continue;
        }
        let stream: Vec<u32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        total_words += stream.len();
        if trace {
            dump.extend_from_slice(&bytes);
        }
        let mut sink = SubmitSink {
            kind: ch.kind,
            engines: &mut *cx.engines,
            syncpts: &mut *cx.syncpts,
            space: &*cx.space,
            plat: &mut *cx.plat,
            log: &mut *cx.log,
            payload32: 0,
        };
        parser.run(&stream, &mut sink);
    }
    // The engines ran everything: each promised increment is done. A stream with fewer increments than the
    // submit announced would leave the game waiting forever, so the counters catch up (and that is logged).
    for &(id, fence) in &fences {
        if cx.syncpts.catch_up(id, fence)
            && (trace || cx.log.first(once::SUBMIT_FIXUP, u64::from(id)))
        {
            cx.plat.log(format_args!("nvdrv: submit {number} {}: syncpoint {id} moved up to its fence {fence} after the stream", ch.kind.name()));
        }
    }
    for (i, &(_, fence)) in fences.iter().enumerate().take(lay.fences.1) {
        put_u32(args, lay.fences.0 + i * 4, fence);
    }
    if trace {
        cx.plat.log(format_args!(
            "nvdrv: submit {number:04} {}: {} cmdbufs, {total_words} words, {} relocs, fences {:?}",
            ch.kind.name(),
            lay.cmdbufs.1,
            lay.relocs.1,
            fences.as_slice()
        ));
        cx.plat
            .dump(&format!("submit_{number:04}_{}.bin", ch.kind.name()), &dump);
    }
    Outcome {
        result: result::SUCCESS,
        incremented: true,
    }
}

fn submit_failed(ch: &ChannelState, cx: &mut ChannelCtx<'_>, what: &str, value: u32) -> Outcome {
    if cx.plat.trace()
        || cx.log.first(
            once::SUBMIT_FAILED,
            crate::ioctl::hash_bytes(what.as_bytes()),
        )
    {
        cx.plat.log(format_args!(
            "nvdrv: submit on {}: bad {what} {value:#x}",
            ch.kind.name()
        ));
    }
    done(result::BAD_VALUE)
}

fn apply_relocs(args: &[u8], lay: &SubmitLayout, cx: &mut ChannelCtx<'_>) {
    for i in 0..lay.relocs.1 {
        let at = lay.relocs.0 + i * 16;
        let fields = (
            get_u32(args, at),
            get_u32(args, at + 4),
            get_u32(args, at + 8),
            get_u32(args, at + 12),
        );
        let (Some(mem), Some(off), Some(target), Some(target_off)) = fields else {
            return;
        };
        let shift = get_u32(args, lay.shifts + i * 4).unwrap_or(0);
        let place = cx
            .nvmap
            .get(mem)
            .filter(|h| h.allocated && u64::from(off) + 4 <= u64::from(h.size))
            .map(|h| h.addr.wrapping_add(u64::from(off)));
        let iova = cx.nvmap.iova_of(target, cx.space);
        match (place, iova) {
            (Some(place), Some(iova)) if shift < 32 => {
                let value = (iova.wrapping_add(u64::from(target_off)) >> shift) as u32;
                cx.plat.write(place, &value.to_le_bytes());
            }
            _ => {
                if cx.plat.trace() || cx.log.first(once::RELOC, u64::from(target)) {
                    cx.plat.log(format_args!("nvdrv: reloc {i} (cmdbuf {mem:#x}+{off:#x} -> {target:#x}+{target_off:#x} >> {shift}) not applied"));
                }
            }
        }
    }
}

/// Runs the parsed stream of a submit: THI methods to the engines, host methods to the syncpoints.
struct SubmitSink<'a> {
    kind: ChannelKind,
    engines: &'a mut Engines,
    syncpts: &'a mut Syncpoints,
    space: &'a IovaSpace,
    plat: &'a mut dyn NvPlatform,
    log: &'a mut LogOnce,
    payload32: u32,
}

impl SubmitSink<'_> {
    fn note(&mut self, kind: u64, key: u64, args: core::fmt::Arguments<'_>) {
        if self.plat.trace() || self.log.first(kind, key) {
            self.plat.log(args);
        }
    }

    fn incr(&mut self, value: u32) {
        let id = value & 0xFF;
        if !self.syncpts.incr(id) {
            self.note(
                once::UNKNOWN_METHOD,
                0xFFFF_0000 | u64::from(id),
                format_args!("nvdrv: stream increments syncpoint {id}, out of range"),
            );
        }
    }

    fn thi(&mut self, class: u32, method: u32, value: u32) {
        let index = usize::from(class == CLASS_VIC);
        match method {
            host1x::THI_INCR_SYNCPT => self.incr(value),
            host1x::THI_METHOD0 => {
                if let Some(m) = self.engines.thi_method0.get_mut(index) {
                    *m = value;
                }
            }
            host1x::THI_METHOD1 => {
                let method0 = self.engines.thi_method0.get(index).copied().unwrap_or(0);
                let e = &mut *self.engines;
                let mut host = IovaHost {
                    space: self.space,
                    plat: &mut *self.plat,
                };
                if class == CLASS_VIC {
                    e.vic.write_method(method0, value, &mut host, &mut e.frames);
                } else {
                    e.nvdec
                        .write_method(method0, value, &mut host, &mut e.frames);
                }
            }
            _ => self.note(
                once::UNKNOWN_METHOD,
                u64::from(class) << 32 | u64::from(method),
                format_args!(
                    "nvdrv: THI method {method:#x} = {value:#x} of class {class:#x} ignored"
                ),
            ),
        }
    }

    fn host(&mut self, method: u32, value: u32) {
        match method {
            host1x::HOST_INCR_SYNCPT => self.incr(value),
            host1x::HOST_LOAD_SYNCPT_PAYLOAD_32 => self.payload32 = value,
            host1x::HOST_WAIT_SYNCPT_32 => self.wait(value & 0xFF, self.payload32, false),
            host1x::HOST_WAIT_SYNCPT => self.wait(value >> 24, value & 0xFF_FFFF, true),
            _ => self.note(
                once::UNKNOWN_METHOD,
                u64::from(CLASS_HOST1X) << 32 | u64::from(method),
                format_args!("nvdrv: host1x method {method:#x} = {value:#x} ignored"),
            ),
        }
    }

    /// A wait inside the stream: everything before it ran already, so an unreached value is a gap of this
    /// model. The stream goes on (the hardware would stall).
    fn wait(&mut self, id: u32, thresh: u32, bits24: bool) {
        let ok = match self.syncpts.read(id) {
            Some(v) if bits24 => reached(v << 8, thresh << 8),
            Some(v) => reached(v, thresh),
            None => false,
        };
        if !ok {
            let now = self.syncpts.read(id).unwrap_or(0);
            self.note(
                once::STREAM_WAIT,
                u64::from(id),
                format_args!(
                    "nvdrv: stream waits for syncpoint {id} >= {thresh} (now {now}); going on"
                ),
            );
        }
    }
}

impl StreamSink for SubmitSink<'_> {
    fn write(&mut self, class: u32, method: u32, value: u32) {
        match class {
            CLASS_HOST1X => self.host(method, value),
            CLASS_NVDEC | CLASS_VIC => self.thi(class, method, value),
            _ => {
                let name = self.kind.name();
                self.note(
                    once::NO_ENGINE,
                    u64::from(class) << 32 | u64::from(method),
                    format_args!("nvdrv: {name} stream writes method {method:#x} = {value:#x} of class {class:#x} (no engine)"),
                );
            }
        }
    }

    fn fetch(&mut self, iova: u64, count: usize) -> Option<Vec<u32>> {
        let len = count.checked_mul(4)?;
        let cpu = self.space.translate(iova, len as u64)?;
        let mut bytes = alloc::vec![0u8; len];
        if !self.plat.read(cpu, &mut bytes) {
            return None;
        }
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect(),
        )
    }

    fn unknown(&mut self, what: Unknown, word: u32) {
        let key = match what {
            Unknown::Opcode(op) => u64::from(op),
            Unknown::Restart => 0x100,
            Unknown::WideGather => 0x101,
            Unknown::GatherFault(_) => 0x102,
            Unknown::NestedGather => 0x103,
            Unknown::Truncated => 0x104,
        };
        let name = self.kind.name();
        self.note(
            once::UNKNOWN_OPCODE,
            key,
            format_args!("nvdrv: {name} stream: {what:?} at word {word:#010x}; skipped"),
        );
    }
}
