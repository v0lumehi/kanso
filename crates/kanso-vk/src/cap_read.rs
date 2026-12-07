//! Reads a whole batch capture file into typed values.
//!
//! [`CapBatch::read`] is the counterpart of what the loader writes with
//! [`crate::cap_format::CapWriter`]. It needs the replay state section; every
//! other section may be missing and then gives an empty list. Sections of a
//! kind this reader does not know are ignored.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::cap_format::{section, CapError, CapFile, CapHeader, MEM_VIEW_GUEST};
use crate::cap_tables::{
    decode_list, CapDeferred, CapGlobal, CapGpuRange, CapNote, CapPool, CapProgram, CapRecord,
    CapSampSlot, CapShader, CapTexSlot, CapTexture,
};
use crate::cmd_codec::{decode_stream, ByteReader, Wire};
use crate::cmd_codec_state::decode_replay_state;
use crate::cmd_ir::{OvkCmd, OvkReplayState};

/// One command buffer of the batch.
#[derive(Clone, Debug, PartialEq)]
pub struct CapCmdBuf {
    /// The handle that the game gave to `nvnQueueSubmitCommands`.
    pub handle: u64,
    pub cmds: Vec<OvkCmd>,
}

/// One snapshot of guest memory.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CapMem<'a> {
    /// `MEM_VIEW_GUEST` or `MEM_VIEW_MAPPED`.
    pub view: u32,
    /// GPU address of the first byte.
    pub addr: u64,
    pub bytes: &'a [u8],
}

/// The SPIR-V of one shader.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CapSpirv<'a> {
    pub hash: [u8; 8],
    pub code: &'a [u8],
}

/// A decoded capture file. The memory snapshots and the SPIR-V borrow from
/// the file's bytes.
#[derive(Clone, Debug)]
pub struct CapBatch<'a> {
    pub header: CapHeader,
    /// The replay state at the start of the batch.
    pub state: Box<OvkReplayState>,
    /// The command buffers in submit order.
    pub cmdbufs: Vec<CapCmdBuf>,
    pub deferred: Vec<CapDeferred>,
    /// The memory snapshots, sorted by view and address.
    pub mem: Vec<CapMem<'a>>,
    pub textures: Vec<CapTexture>,
    pub programs: Vec<CapProgram>,
    pub shaders: Vec<CapShader>,
    pub spirv: Vec<CapSpirv<'a>>,
    pub tex_slots: Vec<CapTexSlot>,
    pub samp_slots: Vec<CapSampSlot>,
    pub pools: Vec<CapPool>,
    pub globals: Vec<CapGlobal>,
    pub gpu_written: Vec<CapGpuRange>,
    pub notes: Vec<CapNote>,
}

fn table<T: CapRecord>(file: &CapFile<'_>, kind: u32) -> Result<Vec<T>, CapError> {
    let mut out = Vec::new();
    for s in file.of_kind(kind) {
        out.append(&mut decode_list(file.payload(s))?);
    }
    Ok(out)
}

impl<'a> CapBatch<'a> {
    /// Decodes a complete capture file.
    pub fn read(bytes: &'a [u8]) -> Result<Self, CapError> {
        Self::from_file(&CapFile::parse(bytes)?)
    }

    /// Decodes the sections of a file that [`CapFile::parse`] or
    /// [`CapFile::scan`] opened.
    pub fn from_file(file: &CapFile<'a>) -> Result<Self, CapError> {
        let state = Box::new(decode_replay_state(file.first(section::STATE)?)?);

        let mut bufs: Vec<(u32, CapCmdBuf)> = Vec::new();
        for s in file.of_kind(section::CMDS) {
            let mut r = ByteReader::new(file.payload(s));
            let handle = u64::read(&mut r)?;
            let cmds = decode_stream(r.take(r.remaining())?)?;
            bufs.push((s.param, CapCmdBuf { handle, cmds }));
        }
        bufs.sort_by_key(|&(position, _)| position);

        let mut mem = Vec::new();
        for s in file.of_kind(section::MEM) {
            let mut r = ByteReader::new(file.payload(s));
            let addr = u64::read(&mut r)?;
            let bytes = r.take(r.remaining())?;
            mem.push(CapMem {
                view: s.param,
                addr,
                bytes,
            });
        }
        mem.sort_by_key(|m| (m.view, m.addr));

        let mut spirv = Vec::new();
        for s in file.of_kind(section::SPIRV) {
            let mut r = ByteReader::new(file.payload(s));
            let hash: [u8; 8] = r.take_array()?;
            let code = r.take(r.remaining())?;
            spirv.push(CapSpirv { hash, code });
        }

        Ok(Self {
            header: file.header,
            state,
            cmdbufs: bufs.into_iter().map(|(_, b)| b).collect(),
            deferred: table(file, section::DEFERRED)?,
            mem,
            textures: table(file, section::TEXTURES)?,
            programs: table(file, section::PROGRAMS)?,
            shaders: table(file, section::SHADERS)?,
            spirv,
            tex_slots: table(file, section::TEX_SLOTS)?,
            samp_slots: table(file, section::SAMP_SLOTS)?,
            pools: table(file, section::POOLS)?,
            globals: table(file, section::GLOBALS)?,
            gpu_written: table(file, section::GPU_WRITTEN)?,
            notes: table(file, section::NOTES)?,
        })
    }

    /// The captured bytes of `addr..addr + len` in one memory view, or
    /// `None` if one snapshot does not cover the whole range. (The writer
    /// merges ranges that touch, so one range is never split over two.)
    pub fn mem_at(&self, view: u32, addr: u64, len: usize) -> Option<&'a [u8]> {
        let after = self
            .mem
            .partition_point(|m| (m.view, m.addr) <= (view, addr));
        let m = self.mem.get(after.checked_sub(1)?)?;
        if m.view != view {
            return None;
        }
        let off = usize::try_from(addr.checked_sub(m.addr)?).ok()?;
        m.bytes.get(off..off.checked_add(len)?)
    }

    /// The guest-view bytes of `addr..addr + len`. See [`Self::mem_at`].
    pub fn guest_mem(&self, addr: u64, len: usize) -> Option<&'a [u8]> {
        self.mem_at(MEM_VIEW_GUEST, addr, len)
    }

    /// The live-pointer bytes of the deferred bind at command `cmd` of
    /// command buffer `cmdbuf`.
    pub fn deferred_for(&self, cmdbuf: u32, cmd: u32) -> Option<&CapDeferred> {
        self.deferred
            .iter()
            .find(|d| d.cmdbuf == cmdbuf && d.cmd == cmd)
    }

    /// The SPIR-V of the shader with key `hash`.
    pub fn spirv_for(&self, hash: [u8; 8]) -> Option<&'a [u8]> {
        self.spirv.iter().find(|s| s.hash == hash).map(|s| s.code)
    }

    /// The value of a loader setting, see [`crate::cap_tables::global`].
    pub fn global(&self, key: u32) -> Option<u64> {
        self.globals.iter().find(|g| g.key == key).map(|g| g.value)
    }
}
