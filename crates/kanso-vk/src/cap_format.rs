//! Container format of a batch capture file (`cmds.ovkcap`).
//!
//! One file holds one submitted batch of NVN command buffers and the guest
//! state that replay reads for it, so that the batch can be replayed on
//! another machine without the game. The loader writes the file on the
//! device ([`CapWriter`]); a host tool reads it ([`CapFile`]).
//!
//! # Layout (version 1)
//!
//! All numbers are little-endian.
//!
//! | part     | size | content                                              |
//! |----------|------|------------------------------------------------------|
//! | header   | 32   | see below                                            |
//! | sections | ...  | any number of sections, each with a 16-byte header   |
//! | index    | ...  | a section of kind [`section::INDEX`]                 |
//! | trailer  | 16   | index offset `u64`, section count `u32`, `OVKE`      |
//!
//! ## Header
//!
//! | offset | size | field                                                |
//! |--------|------|------------------------------------------------------|
//! | 0      | 4    | magic, the ASCII bytes `OVKP`                        |
//! | 4      | 2    | format version (`u16`, currently 1)                  |
//! | 6      | 2    | reserved flags (`u16`, must be 0)                    |
//! | 8      | 8    | title id (`u64`)                                     |
//! | 16     | 8    | frame number at capture time (`u64`)                 |
//! | 24     | 4    | batch number: the loader's submit sequence (`u32`)   |
//! | 28     | 4    | number of command buffers in the batch (`u32`)       |
//!
//! ## Section
//!
//! | size | field                                                         |
//! |------|---------------------------------------------------------------|
//! | 4    | kind (`u32`), see [`section`]                                 |
//! | 4    | parameter (`u32`), its meaning depends on the kind            |
//! | 8    | payload length in bytes (`u64`)                               |
//! | n    | payload                                                       |
//!
//! ## Index
//!
//! The payload of the index section is one 24-byte entry per section before
//! it, in file order: kind `u32`, parameter `u32`, offset of the section
//! header from the start of the file `u64`, payload length `u64`. The
//! trailer points at the header of the index section, so a reader finds
//! every section without reading the payloads, and skips kinds that it does
//! not know.
//!
//! A file whose writer stopped early has no trailer. [`CapFile::scan`] reads
//! such a file section by section and gives the complete sections.
//!
//! ## Rules for later versions
//!
//! * A section kind is never reused and the layout of its payload never
//!   changes. A changed layout gets a new kind.
//! * A reader ignores kinds that it does not know.
//! * The format version changes only when the header, the section framing,
//!   the index or the trailer changes.
//!
//! The payload layouts are in [`crate::cap_tables`].

use alloc::vec::Vec;
use core::fmt;

use crate::cmd_codec::{ByteReader, ByteSink, DecodeError, Wire};

/// Magic bytes at the start of a capture file.
pub const CAP_MAGIC: [u8; 4] = *b"OVKP";
/// Magic bytes at the end of a complete capture file.
pub const CAP_END_MAGIC: [u8; 4] = *b"OVKE";
/// Current capture format version.
pub const CAP_VERSION: u16 = 1;
/// Size of the file header in bytes.
pub const CAP_HEADER_LEN: usize = 32;
/// Size of a section header in bytes.
pub const SECTION_HEADER_LEN: usize = 16;
/// Size of one index entry in bytes.
pub const INDEX_ENTRY_LEN: usize = 24;
/// Size of the trailer in bytes.
pub const CAP_TRAILER_LEN: usize = 16;

/// Section kinds. A number is never reused or changed.
pub mod section {
    /// The replay state at the start of the batch (`cmd_codec_state`).
    pub const STATE: u32 = 1;
    /// One command buffer: its submit handle (`u64`), then a command stream
    /// (`cmd_codec`). The parameter is its position in the batch.
    pub const CMDS: u32 = 2;
    /// What replay reads through the live pointers of the deferred binds.
    pub const DEFERRED: u32 = 3;
    /// A snapshot of guest memory: GPU address (`u64`), then the bytes. The
    /// parameter is the memory view, see [`super::MEM_VIEW_GUEST`].
    pub const MEM: u32 = 4;
    /// The textures that the batch refers to.
    pub const TEXTURES: u32 = 5;
    /// The programs that the batch refers to.
    pub const PROGRAMS: u32 = 6;
    /// The shaders of those programs.
    pub const SHADERS: u32 = 7;
    /// The SPIR-V of one shader: shader key (8 bytes), then the code.
    pub const SPIRV: u32 = 8;
    /// The texture pool slots that the batch refers to.
    pub const TEX_SLOTS: u32 = 9;
    /// The sampler pool slots that the batch refers to.
    pub const SAMP_SLOTS: u32 = 10;
    /// The memory pools of the game (the GPU address map).
    pub const POOLS: u32 = 11;
    /// Loader settings that change how replay draws, as key/value pairs.
    pub const GLOBALS: u32 = 12;
    /// The GPU ranges that a shader wrote in an earlier batch.
    pub const GPU_WRITTEN: u32 = 13;
    /// Text lines: what the capture could not save.
    pub const NOTES: u32 = 14;
    /// The index of all sections before it.
    pub const INDEX: u32 = 0x4944_5800;
}

/// Memory view of a [`section::MEM`] snapshot: the guest's own bytes, as
/// replay reads them through `ovk_cpu_ptr_range`.
pub const MEM_VIEW_GUEST: u32 = 0;
/// Memory view of a [`section::MEM`] snapshot: the bytes of the Vulkan
/// buffer that backs the memory pool. Replay reads this view where a shader
/// wrote the range (`gpu_written_ssbos`) and for texel buffers.
pub const MEM_VIEW_MAPPED: u32 = 1;

/// The fixed header of a capture file.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CapHeader {
    pub title_id: u64,
    pub frame: u64,
    pub batch_seq: u32,
    pub cmdbuf_count: u32,
}

/// Why reading a capture file failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapError {
    /// A read of the header, a section header, the index or a payload
    /// failed. The offset inside is relative to the part that was read.
    Decode(DecodeError),
    /// The file does not end with the trailer: the writer did not finish.
    NoTrailer,
    /// The trailer points outside the file or not at an index section.
    BadIndex { offset: u64 },
    /// The index does not have the number of entries the trailer gives.
    IndexLength { entries: u32, payload_len: u64 },
    /// An index entry points at bytes outside the section area.
    SectionOutOfRange { kind: u32, offset: u64, len: u64 },
    /// The section header at an index entry's offset does not match it.
    IndexMismatch { kind: u32, offset: u64 },
    /// A section that the reader needs is not in the file.
    MissingSection(u32),
}

impl From<DecodeError> for CapError {
    fn from(e: DecodeError) -> Self {
        CapError::Decode(e)
    }
}

impl fmt::Display for CapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CapError::Decode(e) => write!(f, "{e}"),
            CapError::NoTrailer => write!(f, "no trailer: the capture is not complete"),
            CapError::BadIndex { offset } => write!(f, "no index section at offset {offset}"),
            CapError::IndexLength {
                entries,
                payload_len,
            } => write!(f, "index holds {payload_len} bytes, not {entries} entries"),
            CapError::SectionOutOfRange { kind, offset, len } => write!(
                f,
                "section kind {kind} at offset {offset} with {len} bytes is outside the file"
            ),
            CapError::IndexMismatch { kind, offset } => write!(
                f,
                "index entry of kind {kind} does not match the section at offset {offset}"
            ),
            CapError::MissingSection(kind) => write!(f, "section kind {kind} is missing"),
        }
    }
}

/// Where one section is in a capture file.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SectionRef {
    pub kind: u32,
    pub param: u32,
    /// Offset of the section header from the start of the file.
    pub offset: u64,
    /// Payload length in bytes.
    pub len: u64,
}

/// Writes a capture file to a [`ByteSink`], front to back, with no seek.
///
/// The writer keeps only the index in memory. A payload goes to the sink as
/// it comes, so a sink that writes to a file in chunks never holds more than
/// one chunk.
pub struct CapWriter<'a, S: ByteSink + ?Sized> {
    out: &'a mut S,
    pos: u64,
    index: Vec<SectionRef>,
    /// Payload bytes that the open section still needs.
    open_left: u64,
    /// Sections whose payload was shorter or longer than declared.
    bad_sections: u32,
}

impl<'a, S: ByteSink + ?Sized> CapWriter<'a, S> {
    /// Writes the file header and returns the writer.
    pub fn begin(out: &'a mut S, header: &CapHeader) -> Self {
        let mut w = Self {
            out,
            pos: 0,
            index: Vec::new(),
            open_left: 0,
            bad_sections: 0,
        };
        w.raw(&CAP_MAGIC);
        w.raw(&CAP_VERSION.to_le_bytes());
        w.raw(&0u16.to_le_bytes());
        w.raw(&header.title_id.to_le_bytes());
        w.raw(&header.frame.to_le_bytes());
        w.raw(&header.batch_seq.to_le_bytes());
        w.raw(&header.cmdbuf_count.to_le_bytes());
        w
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.out.put_bytes(bytes);
        self.pos += bytes.len() as u64;
    }

    /// The number of bytes written so far.
    pub const fn position(&self) -> u64 {
        self.pos
    }

    /// The number of sections written so far.
    pub fn section_count(&self) -> usize {
        self.index.len()
    }

    /// Reserves room for `more` index entries, so that later sections do not
    /// allocate.
    pub fn reserve_sections(&mut self, more: usize) {
        self.index.reserve(more);
    }

    /// Writes one section whose payload is in memory.
    pub fn section(&mut self, kind: u32, param: u32, payload: &[u8]) {
        self.begin_section(kind, param, payload.len() as u64);
        self.put(payload);
        self.end_section();
    }

    /// Starts a section with a payload of exactly `len` bytes. Give the
    /// payload with [`Self::put`], then call [`Self::end_section`].
    pub fn begin_section(&mut self, kind: u32, param: u32, len: u64) {
        self.end_section();
        self.index.push(SectionRef {
            kind,
            param,
            offset: self.pos,
            len,
        });
        self.raw(&kind.to_le_bytes());
        self.raw(&param.to_le_bytes());
        self.raw(&len.to_le_bytes());
        self.open_left = len;
    }

    /// Appends payload bytes to the open section. Bytes past the declared
    /// length are dropped, so the framing stays valid.
    pub fn put(&mut self, bytes: &[u8]) {
        let take = (bytes.len() as u64).min(self.open_left) as usize;
        if take < bytes.len() {
            self.bad_sections = self.bad_sections.saturating_add(1);
        }
        if let Some(part) = bytes.get(..take) {
            self.raw(part);
            self.open_left -= take as u64;
        }
    }

    /// The payload bytes that the open section still needs.
    pub const fn section_left(&self) -> u64 {
        self.open_left
    }

    /// Ends the open section. A payload shorter than declared is filled
    /// with zero bytes, so the framing stays valid.
    pub fn end_section(&mut self) {
        if self.open_left > 0 {
            self.bad_sections = self.bad_sections.saturating_add(1);
            const ZEROS: [u8; 256] = [0; 256];
            while self.open_left > 0 {
                let n = self.open_left.min(ZEROS.len() as u64) as usize;
                self.raw(&ZEROS[..n]);
                self.open_left -= n as u64;
            }
        }
    }

    /// Writes the index and the trailer. Returns the size of the file and
    /// the number of sections whose payload did not have the declared
    /// length (0 for a correct writer).
    pub fn finish(mut self) -> (u64, u32) {
        self.end_section();
        let index_offset = self.pos;
        let count = u32::try_from(self.index.len()).unwrap_or(u32::MAX);
        let len = (self.index.len() as u64) * INDEX_ENTRY_LEN as u64;
        self.raw(&section::INDEX.to_le_bytes());
        self.raw(&0u32.to_le_bytes());
        self.raw(&len.to_le_bytes());
        for i in 0..self.index.len() {
            let Some(&e) = self.index.get(i) else { break };
            self.raw(&e.kind.to_le_bytes());
            self.raw(&e.param.to_le_bytes());
            self.raw(&e.offset.to_le_bytes());
            self.raw(&e.len.to_le_bytes());
        }
        self.raw(&index_offset.to_le_bytes());
        self.raw(&count.to_le_bytes());
        self.raw(&CAP_END_MAGIC);
        (self.pos, self.bad_sections)
    }
}

/// A capture file in memory: its header and where its sections are.
#[derive(Clone, Debug)]
pub struct CapFile<'a> {
    bytes: &'a [u8],
    pub header: CapHeader,
    sections: Vec<SectionRef>,
}

fn read_header(r: &mut ByteReader<'_>) -> Result<CapHeader, CapError> {
    let found: [u8; 4] = r.take_array()?;
    if found != CAP_MAGIC {
        return Err(DecodeError::BadMagic { found }.into());
    }
    let version = u16::read(r)?;
    if version != CAP_VERSION {
        return Err(DecodeError::UnsupportedVersion(version).into());
    }
    let flags = u16::read(r)?;
    if flags != 0 {
        return Err(DecodeError::BadFlags(flags).into());
    }
    Ok(CapHeader {
        title_id: u64::read(r)?,
        frame: u64::read(r)?,
        batch_seq: u32::read(r)?,
        cmdbuf_count: u32::read(r)?,
    })
}

/// Reads the 16-byte section header at `offset`.
fn section_at(bytes: &[u8], offset: u64) -> Result<SectionRef, CapError> {
    let start = usize::try_from(offset).map_err(|_| DecodeError::UsizeOverflow(offset))?;
    let eof = DecodeError::UnexpectedEof {
        offset: start,
        needed: SECTION_HEADER_LEN,
    };
    let mut r = ByteReader::new(bytes.get(start..).ok_or(eof)?);
    Ok(SectionRef {
        kind: u32::read(&mut r)?,
        param: u32::read(&mut r)?,
        offset,
        len: u64::read(&mut r)?,
    })
}

/// The end offset of a section's payload, if it lies inside `limit`.
fn section_end(s: &SectionRef, limit: u64) -> Option<u64> {
    let end = s
        .offset
        .checked_add(SECTION_HEADER_LEN as u64)?
        .checked_add(s.len)?;
    (end <= limit).then_some(end)
}

impl<'a> CapFile<'a> {
    /// Reads a complete capture file through its index.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, CapError> {
        let header = read_header(&mut ByteReader::new(bytes))?;
        let trailer_at = bytes
            .len()
            .checked_sub(CAP_TRAILER_LEN)
            .filter(|&at| at >= CAP_HEADER_LEN)
            .ok_or(CapError::NoTrailer)?;
        let mut t = ByteReader::new(bytes.get(trailer_at..).ok_or(CapError::NoTrailer)?);
        let index_offset = u64::read(&mut t)?;
        let count = u32::read(&mut t)?;
        let end_magic: [u8; 4] = t.take_array()?;
        if end_magic != CAP_END_MAGIC {
            return Err(CapError::NoTrailer);
        }
        let bad_index = CapError::BadIndex {
            offset: index_offset,
        };
        if index_offset < CAP_HEADER_LEN as u64 {
            return Err(bad_index);
        }
        let Ok(index) = section_at(bytes, index_offset) else {
            return Err(bad_index);
        };
        if index.kind != section::INDEX || section_end(&index, trailer_at as u64).is_none() {
            return Err(bad_index);
        }
        if index.len != u64::from(count) * INDEX_ENTRY_LEN as u64 {
            return Err(CapError::IndexLength {
                entries: count,
                payload_len: index.len,
            });
        }
        let file = Self {
            bytes,
            header,
            sections: Vec::new(),
        };
        let mut r = ByteReader::new(file.payload(&index));
        let mut sections = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let s = SectionRef {
                kind: u32::read(&mut r)?,
                param: u32::read(&mut r)?,
                offset: u64::read(&mut r)?,
                len: u64::read(&mut r)?,
            };
            if s.offset < CAP_HEADER_LEN as u64 || section_end(&s, index_offset).is_none() {
                return Err(CapError::SectionOutOfRange {
                    kind: s.kind,
                    offset: s.offset,
                    len: s.len,
                });
            }
            if section_at(bytes, s.offset)? != s {
                return Err(CapError::IndexMismatch {
                    kind: s.kind,
                    offset: s.offset,
                });
            }
            sections.push(s);
        }
        Ok(Self { sections, ..file })
    }

    /// Reads a capture file section by section, without the index. Returns
    /// the file and `true` if the walk reached the index section, `false`
    /// if the file ends before it (the complete sections are still given).
    pub fn scan(bytes: &'a [u8]) -> Result<(Self, bool), CapError> {
        let header = read_header(&mut ByteReader::new(bytes))?;
        let mut sections = Vec::new();
        let mut at = CAP_HEADER_LEN as u64;
        let mut complete = false;
        while let Ok(s) = section_at(bytes, at) {
            let Some(end) = section_end(&s, bytes.len() as u64) else {
                break;
            };
            if s.kind == section::INDEX {
                complete = true;
                break;
            }
            sections.push(s);
            at = end;
        }
        let file = Self {
            bytes,
            header,
            sections,
        };
        Ok((file, complete))
    }

    /// All sections in file order, without the index section.
    pub fn sections(&self) -> &[SectionRef] {
        &self.sections
    }

    /// The payload of a section of this file. A section that is not from
    /// this file gives an empty slice.
    pub fn payload(&self, s: &SectionRef) -> &'a [u8] {
        let start = s.offset.saturating_add(SECTION_HEADER_LEN as u64);
        let end = start.saturating_add(s.len);
        match (usize::try_from(start), usize::try_from(end)) {
            (Ok(a), Ok(b)) => self.bytes.get(a..b).unwrap_or(&[]),
            _ => &[],
        }
    }

    /// The sections of one kind, in file order.
    pub fn of_kind(&self, kind: u32) -> impl Iterator<Item = &SectionRef> + '_ {
        self.sections.iter().filter(move |s| s.kind == kind)
    }

    /// The payload of the first section of `kind`.
    pub fn first(&self, kind: u32) -> Result<&'a [u8], CapError> {
        self.of_kind(kind)
            .next()
            .map(|s| self.payload(s))
            .ok_or(CapError::MissingSection(kind))
    }
}
