//! The commands of the service `nvdrv` and the table of open devices.
//!
//! Commands and the order of the words of each answer, from Ryujinx `INvDrvServices.cs` (MIT) and its
//! comments (which follow switchbrew "NV services"):
//! - 0 Open(buffer path) -> (s32 fd, u32 NvResult)
//! - 1 Ioctl(s32 fd, u32 code, buffer 0x21 in) -> (u32 NvResult, buffer 0x22 out)
//! - 2 Close(s32 fd) -> u32 NvResult
//! - 3 Initialize(u32 transfer_memory_size, copy handles: process, transfer memory) -> u32 NvResult
//! - 4 QueryEvent(s32 fd, u32 event_id) -> (u32 NvResult, copy handle: event)
//! - 5 MapSharedMem(s32 fd, u32 argument, copy handle: shared memory) -> u32 NvResult
//! - 6 GetStatus() -> (0x20 bytes, u32 NvResult)
//! - 7 SetAruidForTest(u64) -> u32 NvResult, 8 SetAruid(u64, pid) -> u32 NvResult
//! - 9 DumpGraphicsMemoryInfo() -> nothing
//! - 10 InitializeDevtools(u32, copy handle) -> u32 NvResult
//! - 11 Ioctl2: Ioctl with a second input buffer (0x21), 12 Ioctl3: Ioctl with a second output buffer
//! - 13 SetGraphicsFirmwareMemoryMarginEnabled(bool) -> nothing
//!
//! The ioctl argument follows Ryujinx `GetIoctlArgument`: the struct has the size of the ioctl code; an
//! input struct is read from the first input buffer, an output struct is written to the first output
//! buffer (also when the ioctl failed). A buffer smaller than the struct answers INVALID_SIZE.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::channel::{self, ChannelCtx, ChannelKind, ChannelState, Engines, MAX_MODULE_SYNCPOINTS};
use crate::ctrl::{CtrlEvents, Outcome, Syncpoints};
use crate::ioctl::{get_u32, hash_bytes, once, IoctlCode, LogOnce, TYPE_NVHOST_CUSTOM, TYPE_NVMAP};
use crate::iova::IovaSpace;
use crate::nvmap::NvMap;
use crate::platform::NvPlatform;
use crate::request::{Reply, Request};
use crate::result;

/// Most open fds at the same time.
pub const MAX_FDS: usize = 256;
/// The pseudo handle of the current process: never closed.
pub const CURRENT_PROCESS_HANDLE: u32 = 0xFFFF_8001;
/// CMIF result for a command id that the service does not have (`sf` module 10, description 221).
pub const RESULT_UNKNOWN_COMMAND: u32 = (221 << 9) | 10;
/// Longest device path that Open reads.
const MAX_PATH: usize = 0x100;

enum Device {
    Nvmap,
    Ctrl(Box<CtrlEvents>),
    Channel(ChannelState),
}

struct OpenFile {
    path: &'static str,
    dev: Device,
}

/// The state of the service: the open devices of all sessions of the game, the nvmap handles, the
/// syncpoints, the device address space and the engines.
pub struct NvDrv {
    fds: Vec<Option<OpenFile>>,
    nvmap: NvMap,
    space: IovaSpace,
    syncpts: Syncpoints,
    /// Made at the first channel ioctl (keeps [`NvDrv::new`] a `const fn`).
    engines: Option<Box<Engines>>,
    dev_syncpts: [[u32; MAX_MODULE_SYNCPOINTS]; 3],
    log: LogOnce,
}

impl Default for NvDrv {
    fn default() -> Self {
        Self::new()
    }
}

fn reply(result: u32, words: &[u32]) -> Reply {
    let mut data = Vec::with_capacity(words.len() * 4);
    for w in words {
        data.extend_from_slice(&w.to_le_bytes());
    }
    Reply {
        result,
        data,
        copy_handles: Vec::new(),
    }
}

impl NvDrv {
    /// A service without open devices.
    pub const fn new() -> Self {
        Self {
            fds: Vec::new(),
            nvmap: NvMap::new(),
            space: IovaSpace::new(),
            syncpts: Syncpoints::new(),
            engines: None,
            dev_syncpts: [[0; MAX_MODULE_SYNCPOINTS]; 3],
            log: LogOnce::new(),
        }
    }

    /// The nvmap handles (for tests and the loader's diagnostics).
    pub fn nvmap(&self) -> &NvMap {
        &self.nvmap
    }

    /// The syncpoints.
    pub fn syncpoints(&self) -> &Syncpoints {
        &self.syncpts
    }

    /// The device address space.
    pub fn iova_space(&self) -> &IovaSpace {
        &self.space
    }

    /// Answers one command.
    pub fn handle(&mut self, req: &Request<'_>, plat: &mut dyn NvPlatform) -> Reply {
        let arg = |off| get_u32(req.data, off);
        let r = match req.cmd {
            0 => return self.open(req, plat),
            1 | 11 | 12 => return reply(0, &[self.ioctl(req, plat)]),
            2 => match arg(0) {
                Some(fd) => self.close(fd, plat),
                None => result::BAD_PARAMETER,
            },
            3 => {
                // The service does not use the transfer memory, and it does not close it either: the game runs
                // in the process of the loader, so the handle in the message is the game's own handle, not a
                // copy for the service as on a console. The SDK closes it itself right after Initialize; a
                // close here made that close fail and the SDK abort with 0xe401 (Super Mario Galaxy, run
                // mario10, 2026-12-08). The SDK's close also frees the memory of the transfer memory again.
                result::SUCCESS
            }
            4 => return self.query_event(req, plat),
            5 | 10 => {
                // Handles in the message are the game's own handles (see command 3): not closed here.
                if req.cmd == 5 && (plat.trace() || self.log.first(once::UNKNOWN_CMD, 5)) {
                    plat.log(format_args!(
                        "nvdrv: MapSharedMem fd {:?} arg {:?}: not used, answered SUCCESS",
                        arg(0),
                        arg(4)
                    ));
                }
                result::SUCCESS
            }
            6 => {
                let mut rep = reply(0, &[0; 8]);
                rep.data.extend_from_slice(&result::SUCCESS.to_le_bytes());
                self.trace_cmd(req.cmd, result::SUCCESS, plat);
                return rep;
            }
            7 | 8 => result::SUCCESS,
            9 | 13 => {
                self.trace_cmd(req.cmd, 0, plat);
                return reply(0, &[]);
            }
            cmd => {
                if plat.trace() || self.log.first(once::UNKNOWN_CMD, u64::from(cmd)) {
                    plat.log(format_args!(
                        "nvdrv: unknown command {cmd} ({} data bytes)",
                        req.data.len()
                    ));
                }
                return reply(RESULT_UNKNOWN_COMMAND, &[]);
            }
        };
        self.trace_cmd(req.cmd, r, plat);
        reply(0, &[r])
    }

    fn trace_cmd(&self, cmd: u32, r: u32, plat: &mut dyn NvPlatform) {
        if plat.trace() {
            let name = match cmd {
                2 => "Close",
                3 => "Initialize",
                5 => "MapSharedMem",
                6 => "GetStatus",
                7 => "SetAruidForTest",
                8 => "SetAruid",
                9 => "DumpGraphicsMemoryInfo",
                10 => "InitializeDevtools",
                13 => "SetGraphicsFirmwareMemoryMarginEnabled",
                _ => "?",
            };
            plat.log(format_args!("nvdrv: {name} -> {r:#x}"));
        }
    }

    fn open(&mut self, req: &Request<'_>, plat: &mut dyn NvPlatform) -> Reply {
        let mut raw = [0u8; MAX_PATH];
        let path_len = match req.in_bufs.first() {
            Some(b) => {
                let n = (b.size as usize).min(MAX_PATH);
                let ok = raw.get_mut(..n).is_some_and(|dst| plat.read(b.addr, dst));
                if ok {
                    n
                } else {
                    0
                }
            }
            None => 0,
        };
        let bytes = raw.get(..path_len).unwrap_or(&[]);
        let bytes = bytes
            .get(..bytes.iter().position(|c| *c == 0).unwrap_or(bytes.len()))
            .unwrap_or(&[]);
        let path = core::str::from_utf8(bytes).unwrap_or("<not utf-8>");
        let known: Option<(&'static str, Device)> = match path {
            "/dev/nvmap" => Some(("/dev/nvmap", Device::Nvmap)),
            "/dev/nvhost-ctrl" => Some(("/dev/nvhost-ctrl", Device::Ctrl(Box::default()))),
            "/dev/nvhost-nvdec" => Some((
                "/dev/nvhost-nvdec",
                Device::Channel(ChannelState::new(ChannelKind::Nvdec)),
            )),
            "/dev/nvhost-vic" => Some((
                "/dev/nvhost-vic",
                Device::Channel(ChannelState::new(ChannelKind::Vic)),
            )),
            "/dev/nvhost-nvjpg" => Some((
                "/dev/nvhost-nvjpg",
                Device::Channel(ChannelState::new(ChannelKind::Nvjpg)),
            )),
            _ => None,
        };
        let (fd, r) = match known {
            Some((name, dev)) => match self.add_fd(OpenFile { path: name, dev }) {
                Some(fd) => {
                    if name == "/dev/nvhost-nvjpg"
                        && (plat.trace() || self.log.first(once::NO_ENGINE, 0xC0))
                    {
                        plat.log(format_args!(
                            "nvdrv: /dev/nvhost-nvjpg opened: a channel without an engine"
                        ));
                    }
                    (fd, result::SUCCESS)
                }
                None => (u32::MAX, result::FILE_OPERATION_FAILED),
            },
            None => {
                if plat.trace() || self.log.first(once::OPEN_FAILED, hash_bytes(bytes)) {
                    plat.log(format_args!("nvdrv: Open {path:?}: no such device here"));
                }
                (u32::MAX, result::FILE_OPERATION_FAILED)
            }
        };
        if plat.trace() {
            plat.log(format_args!(
                "nvdrv: Open {path:?} -> fd {} {r:#x}",
                fd as i32
            ));
        }
        reply(0, &[fd, r])
    }

    fn add_fd(&mut self, file: OpenFile) -> Option<u32> {
        let i = match self.fds.iter().position(|f| f.is_none()) {
            Some(i) => i,
            None if self.fds.len() < MAX_FDS => {
                self.fds.push(None);
                self.fds.len() - 1
            }
            None => return None,
        };
        *self.fds.get_mut(i)? = Some(file);
        Some(i as u32 + 1)
    }

    fn file_index(&self, fd: u32) -> Result<usize, u32> {
        if (fd as i32) < 1 {
            return Err(result::BAD_PARAMETER);
        }
        let i = fd as usize - 1;
        match self.fds.get(i) {
            Some(Some(_)) => Ok(i),
            // Ryujinx answers NotImplemented for an fd that is not open.
            _ => Err(result::NOT_IMPLEMENTED),
        }
    }

    fn has_channel(&self, kind: ChannelKind) -> bool {
        self.fds
            .iter()
            .flatten()
            .any(|f| matches!(f.dev, Device::Channel(c) if c.kind == kind))
    }

    fn on_channel_closed(&mut self, kind: ChannelKind, plat: &mut dyn NvPlatform) {
        if !matches!(kind, ChannelKind::Nvdec | ChannelKind::Vic) {
            return;
        }
        let has_nvdec = self.has_channel(ChannelKind::Nvdec);
        let has_vic = self.has_channel(ChannelKind::Vic);
        if kind == ChannelKind::Nvdec && !has_nvdec {
            if let Some(eng) = self.engines.as_deref_mut() {
                while let Ok(Some((tag, frame))) = plat.poll_decoded(false) {
                    if tag != 0 && has_vic {
                        if let Some(old) = eng.frames.insert(tag, frame) {
                            plat.recycle_frame(old);
                        }
                    } else {
                        plat.recycle_frame(frame);
                    }
                }
                eng.nvdec.reset_stream();
            }
            plat.reset_decoder();
        }
        if !has_nvdec && !has_vic {
            if let Some(eng) = self.engines.as_deref_mut() {
                eng.frames.drain_all(|frame| plat.recycle_frame(frame));
            }
        }
    }

    fn close(&mut self, fd: u32, plat: &mut dyn NvPlatform) -> u32 {
        let i = match self.file_index(fd) {
            Ok(i) => i,
            Err(r) => return r,
        };
        if let Some(Some(closed)) = self.fds.get_mut(i).map(Option::take) {
            match closed.dev {
                Device::Ctrl(mut ev) => ev.close_all(plat),
                Device::Channel(ch) => self.on_channel_closed(ch.kind, plat),
                Device::Nvmap => {}
            }
        }
        result::SUCCESS
    }

    fn query_event(&mut self, req: &Request<'_>, plat: &mut dyn NvPlatform) -> Reply {
        let (Some(fd), Some(event_id)) = (get_u32(req.data, 0), get_u32(req.data, 4)) else {
            return reply(0, &[result::BAD_PARAMETER]);
        };
        let found = match self.file_index(fd) {
            Err(r) => Err(r),
            Ok(i) => match self.fds.get(i) {
                Some(Some(OpenFile {
                    dev: Device::Ctrl(ev),
                    ..
                })) => ev.query_event(event_id).ok_or(result::BAD_VALUE),
                _ => Err(result::NOT_IMPLEMENTED),
            },
        };
        let r = found.err().unwrap_or(result::SUCCESS);
        let failed_first = r != result::SUCCESS
            && self
                .log
                .first(once::FAILED_IOCTL, 0xE000_0000 | u64::from(event_id));
        if plat.trace() || failed_first {
            plat.log(format_args!(
                "nvdrv: QueryEvent fd {fd} event {event_id:#x} -> {r:#x}"
            ));
        }
        let mut rep = reply(0, &[r]);
        if let Ok(h) = found {
            rep.copy_handles.push(h);
        }
        rep
    }

    fn ioctl(&mut self, req: &Request<'_>, plat: &mut dyn NvPlatform) -> u32 {
        let (Some(fd), Some(raw)) = (get_u32(req.data, 0), get_u32(req.data, 4)) else {
            return result::BAD_PARAMETER;
        };
        let code = IoctlCode(raw);
        let size = code.size();
        let inb = req.in_bufs.first().copied().unwrap_or_default();
        let outb = req.out_bufs.first().copied().unwrap_or_default();
        let (r, path) = match self.file_index(fd) {
            Err(r) => (r, "<bad fd>"),
            Ok(i) => {
                let mut args = alloc::vec![0u8; size];
                let r = if (code.is_input() && inb.size < size as u64)
                    || (code.is_output() && outb.size < size as u64)
                {
                    result::INVALID_SIZE
                } else if code.is_input() && !plat.read(inb.addr, &mut args) {
                    result::INVALID_ADDRESS
                } else {
                    let r = self.run_ioctl(i, code, &mut args, plat);
                    if code.is_output() && !plat.write(outb.addr, &args) {
                        result::INVALID_ADDRESS
                    } else {
                        r
                    }
                };
                (
                    r,
                    self.fds
                        .get(i)
                        .and_then(Option::as_ref)
                        .map_or("?", |f| f.path),
                )
            }
        };
        let extra = match req.cmd {
            11 => req.in_bufs.get(1).map_or(0, |b| b.size),
            12 => req.out_bufs.get(1).map_or(0, |b| b.size),
            _ => 0,
        };
        if plat.trace() {
            plat.log(format_args!(
                "nvdrv: ioctl{} fd {fd} {path} {raw:#010x} size {size:#x} in {:#x} out {:#x} extra {extra:#x} -> {r:#x}",
                match req.cmd { 11 => "2", 12 => "3", _ => "" },
                inb.size,
                outb.size
            ));
        } else if r == result::NOT_IMPLEMENTED || r == result::NOT_SUPPORTED {
            if self.log.first(once::UNKNOWN_IOCTL, u64::from(raw)) {
                plat.log(format_args!(
                    "nvdrv: unknown ioctl {raw:#010x} on {path} (fd {fd}) -> {r:#x}"
                ));
            }
        } else if r != result::SUCCESS
            && r != result::TIMEOUT
            && self
                .log
                .first(once::FAILED_IOCTL, u64::from(raw) << 32 | u64::from(r))
        {
            plat.log(format_args!(
                "nvdrv: ioctl {raw:#010x} on {path} (fd {fd}) failed: {r:#x}"
            ));
        }
        r
    }

    fn run_ioctl(
        &mut self,
        i: usize,
        code: IoctlCode,
        args: &mut [u8],
        plat: &mut dyn NvPlatform,
    ) -> u32 {
        let Some(Some(file)) = self.fds.get_mut(i) else {
            return result::NOT_IMPLEMENTED;
        };
        let out: Outcome = match &mut file.dev {
            Device::Nvmap if code.kind() == TYPE_NVMAP => Outcome {
                result: self.nvmap.ioctl(code.nr(), args, plat, &mut self.space),
                incremented: false,
            },
            Device::Ctrl(ev) if code.kind() == TYPE_NVHOST_CUSTOM => {
                ev.ioctl(code.nr(), args, &mut self.syncpts, plat, &mut self.log)
            }
            Device::Channel(ch) => {
                let engines = self.engines.get_or_insert_with(Box::default);
                let Some(dev_syncpts) = self.dev_syncpts.get_mut(ch.kind.index()) else {
                    return result::NOT_IMPLEMENTED;
                };
                let mut cx = ChannelCtx {
                    nvmap: &mut self.nvmap,
                    space: &mut self.space,
                    syncpts: &mut self.syncpts,
                    engines,
                    dev_syncpts,
                    plat: &mut *plat,
                    log: &mut self.log,
                };
                channel::ioctl(ch, code, args, &mut cx)
            }
            _ => Outcome {
                result: result::NOT_IMPLEMENTED,
                incremented: false,
            },
        };
        if out.incremented {
            for f in self.fds.iter_mut().flatten() {
                if let Device::Ctrl(ev) = &mut f.dev {
                    ev.wake(&self.syncpts, plat);
                }
            }
        }
        out.result
    }
}
