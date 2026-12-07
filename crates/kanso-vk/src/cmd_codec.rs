//! Byte codec for recorded NVN command streams (`OvkCmd`).
//!
//! The goal is a stable file format: a game's command stream can be captured
//! on the device, written to a file, and read back later on any machine.
//! The format is written by hand. It does not depend on the order of the
//! `OvkCmd` variants in Rust or on any serialisation crate.
//!
//! # Wire format (version 1)
//!
//! All numbers are little-endian.
//!
//! ## Stream file
//!
//! | offset | size | field                                              |
//! |--------|------|----------------------------------------------------|
//! | 0      | 4    | magic, the ASCII bytes `OVKC`                      |
//! | 4      | 2    | format version (`u16`, currently 1)                |
//! | 6      | 2    | reserved flags (`u16`, must be 0)                  |
//! | 8      | 4    | command count (`u32`)                              |
//! | 12     | ...  | exactly `count` command records, then end of file  |
//!
//! A reader rejects a wrong magic, an unknown version, non-zero flags, fewer
//! records than `count` (a truncated file) and bytes after the last record.
//!
//! ## Command record
//!
//! | size | field                                                     |
//! |------|-----------------------------------------------------------|
//! | 2    | tag (`u16`), one fixed number per variant, see the table  |
//! | 4    | payload length in bytes (`u32`)                           |
//! | n    | payload: the variant's fields in declaration order        |
//!
//! The reader checks that the payload is exactly as long as the fields of
//! the tag need, so a damaged length is found at once.
//!
//! ## Field encoding
//!
//! * `u8`, `u16`, `u32`, `u64`, `i32`: the plain little-endian bytes.
//! * `usize`: 8 bytes as `u64`. A value that does not fit in `usize` on the
//!   reading machine is an error.
//! * `bool`: one byte, 0 or 1. Any other byte is an error.
//! * `f32`: the 4 bytes of `f32::to_bits`, so every bit (also NaN) survives.
//! * Fixed-size arrays `[T; N]`: the N elements one after the other, with no
//!   length prefix, because N is part of the tag's layout.
//! * `NvnCopyRegion`: six `i32` (x, y, z offset, width, height, depth).
//!
//! `OvkCmd` holds no slices or `Vec`s today. If a later variant has one, its
//! layout must write a `u32` element count before the elements.
//!
//! ## Rules for later versions
//!
//! * A tag number is never reused and the layout of a tag never changes.
//! * A new variant gets the next free tag number and a new row in the table.
//!   The format version stays the same: an older reader stops with
//!   [`DecodeError::UnknownTag`], which names the tag.
//! * To change the fields of a variant, give the new layout a new tag and
//!   keep reading the old tag (convert it on read).
//! * The format version changes only when the header or the record framing
//!   changes.
//!
//! The codec writes guest addresses, handles and live guest pointers exactly
//! as they are. It does not resolve them. See [`crate::cmd_guest_refs`] for
//! which fields are guest-relative.

use alloc::vec::Vec;
use core::fmt;

use crate::cmd_ir::OvkCmd;
use crate::nvn_shadow::NvnCopyRegion;

pub use crate::cmd_codec_table::{cmd_tag, decode_cmd_body, encode_cmd_body, tags, ALL_TAGS};

/// Magic bytes at the start of a command stream file.
pub const STREAM_MAGIC: [u8; 4] = *b"OVKC";
/// Current stream format version.
pub const STREAM_VERSION: u16 = 1;
/// Size of the stream header in bytes.
pub const STREAM_HEADER_LEN: usize = 12;
/// Size of the header in front of each command payload (tag + length).
pub const RECORD_HEADER_LEN: usize = 6;

/// A place the encoder writes bytes to.
pub trait ByteSink {
    /// Appends `bytes` at the end of the sink.
    fn put_bytes(&mut self, bytes: &[u8]);
}

impl ByteSink for Vec<u8> {
    fn put_bytes(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

/// Why decoding failed. Every malformed input gives one of these values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The input ended before `needed` more bytes could be read at `offset`.
    UnexpectedEof { offset: usize, needed: usize },
    /// The first bytes are not the expected magic.
    BadMagic { found: [u8; 4] },
    /// The format version is not one this reader knows.
    UnsupportedVersion(u16),
    /// The reserved header flags are not zero.
    BadFlags(u16),
    /// A command record has a tag that this reader does not know.
    UnknownTag(u16),
    /// A `bool` field holds a byte other than 0 or 1.
    BadBool(u8),
    /// A `usize` field holds a value too large for this machine.
    UsizeOverflow(u64),
    /// A record's declared payload length does not match its tag's layout.
    PayloadLength {
        tag: u16,
        declared: usize,
        used: usize,
    },
    /// Bytes are left after the last expected item.
    TrailingBytes(usize),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::UnexpectedEof { offset, needed } => {
                write!(
                    f,
                    "input ends at offset {offset}, {needed} more bytes needed"
                )
            }
            DecodeError::BadMagic { found } => write!(f, "bad magic {found:02x?}"),
            DecodeError::UnsupportedVersion(v) => write!(f, "unsupported format version {v}"),
            DecodeError::BadFlags(v) => write!(f, "reserved flags are not zero: 0x{v:04x}"),
            DecodeError::UnknownTag(t) => write!(f, "unknown command tag {t}"),
            DecodeError::BadBool(b) => write!(f, "bool byte is {b}, not 0 or 1"),
            DecodeError::UsizeOverflow(v) => write!(f, "value {v} does not fit in usize"),
            DecodeError::PayloadLength {
                tag,
                declared,
                used,
            } => write!(
                f,
                "tag {tag}: payload length is {declared} but the fields use {used}"
            ),
            DecodeError::TrailingBytes(n) => write!(f, "{n} unexpected bytes after the end"),
        }
    }
}

/// Reads bytes from a slice. Every read checks the length first.
#[derive(Clone, Debug)]
pub struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    pub const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// The number of bytes read so far.
    pub const fn position(&self) -> usize {
        self.pos
    }

    /// The number of bytes not read yet.
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// Takes the next `n` bytes, or gives an error if fewer are left.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let err = DecodeError::UnexpectedEof {
            offset: self.pos,
            needed: n,
        };
        let end = self.pos.checked_add(n).ok_or(err.clone())?;
        let bytes = self.buf.get(self.pos..end).ok_or(err)?;
        self.pos = end;
        Ok(bytes)
    }

    /// Takes exactly `N` bytes as an array.
    pub fn take_array<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    /// Gives an error if any bytes are left.
    pub fn finish(&self) -> Result<(), DecodeError> {
        match self.remaining() {
            0 => Ok(()),
            n => Err(DecodeError::TrailingBytes(n)),
        }
    }
}

/// One value with a fixed wire layout.
///
/// `ZERO` lets the reader build arrays of any size without `Default`.
pub trait Wire: Copy {
    const ZERO: Self;
    fn put<S: ByteSink + ?Sized>(&self, out: &mut S);
    fn read(r: &mut ByteReader<'_>) -> Result<Self, DecodeError>;
}

macro_rules! wire_le {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            const ZERO: Self = 0;
            fn put<S: ByteSink + ?Sized>(&self, out: &mut S) {
                out.put_bytes(&self.to_le_bytes());
            }
            fn read(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
                Ok(<$t>::from_le_bytes(r.take_array()?))
            }
        }
    )*};
}

wire_le!(u8, u16, u32, u64, i32);

impl Wire for usize {
    const ZERO: Self = 0;
    fn put<S: ByteSink + ?Sized>(&self, out: &mut S) {
        (*self as u64).put(out);
    }
    fn read(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        let v = u64::read(r)?;
        usize::try_from(v).map_err(|_| DecodeError::UsizeOverflow(v))
    }
}

impl Wire for bool {
    const ZERO: Self = false;
    fn put<S: ByteSink + ?Sized>(&self, out: &mut S) {
        out.put_bytes(&[u8::from(*self)]);
    }
    fn read(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        match u8::read(r)? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(DecodeError::BadBool(b)),
        }
    }
}

impl Wire for f32 {
    const ZERO: Self = 0.0;
    fn put<S: ByteSink + ?Sized>(&self, out: &mut S) {
        self.to_bits().put(out);
    }
    fn read(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        Ok(f32::from_bits(u32::read(r)?))
    }
}

impl<T: Wire, const N: usize> Wire for [T; N] {
    const ZERO: Self = [T::ZERO; N];
    fn put<S: ByteSink + ?Sized>(&self, out: &mut S) {
        for v in self {
            v.put(out);
        }
    }
    fn read(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        let mut out = Self::ZERO;
        for v in out.iter_mut() {
            *v = T::read(r)?;
        }
        Ok(out)
    }
}

impl Wire for NvnCopyRegion {
    const ZERO: Self = NvnCopyRegion {
        xoffset: 0,
        yoffset: 0,
        zoffset: 0,
        width: 0,
        height: 0,
        depth: 0,
    };
    fn put<S: ByteSink + ?Sized>(&self, out: &mut S) {
        for v in [
            self.xoffset,
            self.yoffset,
            self.zoffset,
            self.width,
            self.height,
            self.depth,
        ] {
            v.put(out);
        }
    }
    fn read(r: &mut ByteReader<'_>) -> Result<Self, DecodeError> {
        Ok(NvnCopyRegion {
            xoffset: i32::read(r)?,
            yoffset: i32::read(r)?,
            zoffset: i32::read(r)?,
            width: i32::read(r)?,
            height: i32::read(r)?,
            depth: i32::read(r)?,
        })
    }
}

/// Writes one command record (tag, payload length, payload) to `out`.
pub fn encode_cmd<S: ByteSink + ?Sized>(cmd: &OvkCmd, out: &mut S) {
    let mut body = Vec::new();
    encode_cmd_body(cmd, &mut body);
    cmd_tag(cmd).put(out);
    // A payload is at most a few hundred bytes, so it always fits in u32.
    (body.len() as u32).put(out);
    out.put_bytes(&body);
}

/// Reads one command record that [`encode_cmd`] wrote.
pub fn decode_cmd(input: &mut ByteReader<'_>) -> Result<OvkCmd, DecodeError> {
    let tag = u16::read(input)?;
    let declared = u32::read(input)? as usize;
    let mut body = ByteReader::new(input.take(declared)?);
    let cmd = decode_cmd_body(tag, &mut body)?;
    if body.remaining() != 0 {
        return Err(DecodeError::PayloadLength {
            tag,
            declared,
            used: body.position(),
        });
    }
    Ok(cmd)
}

/// Encodes a whole command list as a stream file (header and records).
pub fn encode_stream(cmds: &[OvkCmd]) -> Vec<u8> {
    let mut out = Vec::new();
    out.put_bytes(&STREAM_MAGIC);
    STREAM_VERSION.put(&mut out);
    0u16.put(&mut out);
    // Callers keep command lists far below u32::MAX entries; saturate to be safe.
    (u32::try_from(cmds.len()).unwrap_or(u32::MAX)).put(&mut out);
    for cmd in cmds {
        encode_cmd(cmd, &mut out);
    }
    out
}

/// Decodes a stream file that [`encode_stream`] wrote.
pub fn decode_stream(bytes: &[u8]) -> Result<Vec<OvkCmd>, DecodeError> {
    let mut r = ByteReader::new(bytes);
    let found: [u8; 4] = r.take_array()?;
    if found != STREAM_MAGIC {
        return Err(DecodeError::BadMagic { found });
    }
    let version = u16::read(&mut r)?;
    if version != STREAM_VERSION {
        return Err(DecodeError::UnsupportedVersion(version));
    }
    let flags = u16::read(&mut r)?;
    if flags != 0 {
        return Err(DecodeError::BadFlags(flags));
    }
    let count = u32::read(&mut r)? as usize;
    // Do not trust `count` for the allocation: a damaged file could claim
    // billions of commands. Each record needs at least its 6-byte header, and
    // the reservation is kept to about the bytes left (an `OvkCmd` in memory
    // is far larger than 6 bytes).
    let per_cmd = core::mem::size_of::<OvkCmd>().max(RECORD_HEADER_LEN);
    let mut cmds = Vec::with_capacity(count.min(r.remaining() / per_cmd));
    for _ in 0..count {
        cmds.push(decode_cmd(&mut r)?);
    }
    r.finish()?;
    Ok(cmds)
}
