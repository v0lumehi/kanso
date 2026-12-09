//! Little-endian MTP dataset encoder/parser and UTF-8 <-> UTF-16LE codec.

use alloc::string::String;
use alloc::vec::Vec;

use crate::packet::{SUPPORTED_DEVICE_PROPS, SUPPORTED_FORMATS, SUPPORTED_OPS};

/// Maximum non-NUL UTF-16 code units in an MTP string (`u8` count <= 255 incl. NUL).
pub const MTP_STR_MAX_UNITS: usize = 254;
/// High 64 bits of `PersistentUID` matching OunceMTP (`"OUNCEMTP"`).
pub const PERSISTENT_UID_HI: u64 = 0x4F55_4E43_454D_5450;

/// MTP object property codes supported by the responder.
#[repr(u16)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ObjectProp {
    StorageId = 0xDC01,
    ObjectFormat = 0xDC02,
    ProtectionStatus = 0xDC03,
    ObjectSize = 0xDC04,
    ObjectFileName = 0xDC07,
    DateCreated = 0xDC08,
    DateModified = 0xDC09,
    ParentObject = 0xDC0B,
    PersistentUid = 0xDC41,
    Name = 0xDC44,
}

impl ObjectProp {
    pub const fn from_u16(v: u16) -> Option<Self> {
        Some(match v {
            0xDC01 => Self::StorageId,
            0xDC02 => Self::ObjectFormat,
            0xDC03 => Self::ProtectionStatus,
            0xDC04 => Self::ObjectSize,
            0xDC07 => Self::ObjectFileName,
            0xDC08 => Self::DateCreated,
            0xDC09 => Self::DateModified,
            0xDC0B => Self::ParentObject,
            0xDC41 => Self::PersistentUid,
            0xDC44 => Self::Name,
            _ => return None,
        })
    }

    pub const fn data_type(self) -> DataType {
        match self {
            Self::StorageId | Self::ParentObject => DataType::Uint32,
            Self::ObjectFormat | Self::ProtectionStatus => DataType::Uint16,
            Self::ObjectSize => DataType::Uint64,
            Self::PersistentUid => DataType::Uint128,
            Self::ObjectFileName | Self::DateCreated | Self::DateModified | Self::Name => DataType::Str,
        }
    }
}

/// Property codes advertised by `GetObjectPropsSupported`.
pub const SUPPORTED_PROPS: &[u16] = &[
    ObjectProp::StorageId as u16,
    ObjectProp::ObjectFormat as u16,
    ObjectProp::ProtectionStatus as u16,
    ObjectProp::ObjectSize as u16,
    ObjectProp::ObjectFileName as u16,
    ObjectProp::DateCreated as u16,
    ObjectProp::DateModified as u16,
    ObjectProp::ParentObject as u16,
    ObjectProp::PersistentUid as u16,
    ObjectProp::Name as u16,
];

/// MTP property data type codes.
#[repr(u16)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DataType {
    Uint16 = 0x0004,
    Uint32 = 0x0006,
    Uint64 = 0x0008,
    Uint128 = 0x000A,
    Str = 0xFFFF,
}

impl DataType {
    pub const fn from_u16(v: u16) -> Option<Self> {
        Some(match v {
            0x0004 => Self::Uint16,
            0x0006 => Self::Uint32,
            0x0008 => Self::Uint64,
            0x000A => Self::Uint128,
            0xFFFF => Self::Str,
            _ => return None,
        })
    }
}

/// Typed property value carried in `ObjectPropDesc` or `Get/SetObjectPropValue`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropValue {
    Uint16(u16),
    Uint32(u32),
    Uint64(u64),
    Uint128(u128),
    Str(String),
}

impl PropValue {
    pub fn default_for(dt: DataType) -> Self {
        match dt {
            DataType::Uint16 => Self::Uint16(0),
            DataType::Uint32 => Self::Uint32(0),
            DataType::Uint64 => Self::Uint64(0),
            DataType::Uint128 => Self::Uint128(0),
            DataType::Str => Self::Str(String::new()),
        }
    }
    pub const fn data_type(&self) -> DataType {
        match self {
            Self::Uint16(_) => DataType::Uint16,
            Self::Uint32(_) => DataType::Uint32,
            Self::Uint64(_) => DataType::Uint64,
            Self::Uint128(_) => DataType::Uint128,
            Self::Str(_) => DataType::Str,
        }
    }
    pub fn encode(&self, buf: &mut DatasetBuf) {
        match self {
            Self::Uint16(v) => buf.write_u16(*v),
            Self::Uint32(v) => buf.write_u32(*v),
            Self::Uint64(v) => buf.write_u64(*v),
            Self::Uint128(v) => buf.write_u128(*v),
            Self::Str(s) => buf.write_str(s),
        }
    }
    pub fn parse(dt: DataType, reader: &mut DatasetReader<'_>) -> Result<Self, DatasetError> {
        Ok(match dt {
            DataType::Uint16 => Self::Uint16(reader.read_u16()?),
            DataType::Uint32 => Self::Uint32(reader.read_u32()?),
            DataType::Uint64 => Self::Uint64(reader.read_u64()?),
            DataType::Uint128 => Self::Uint128(reader.read_u128()?),
            DataType::Str => Self::Str(reader.read_str()?),
        })
    }
}

/// Errors produced when parsing MTP wire datasets.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DatasetError {
    UnexpectedEof,
    InvalidDataType(u16),
}

fn next_utf8_codepoint(bytes: &[u8], idx: &mut usize) -> Option<u32> {
    let b0 = *bytes.get(*idx)?;
    *idx += 1;
    if b0 < 0x80 {
        return Some(b0 as u32);
    }
    let (mut cp, extra, min) = if (b0 & 0xE0) == 0xC0 {
        ((b0 & 0x1F) as u32, 1usize, 0x80u32)
    } else if (b0 & 0xF0) == 0xE0 {
        ((b0 & 0x0F) as u32, 2usize, 0x800u32)
    } else if (b0 & 0xF8) == 0xF0 {
        ((b0 & 0x07) as u32, 3usize, 0x10000u32)
    } else {
        return Some(0xFFFD);
    };
    for _ in 0..extra {
        let Some(&cont) = bytes.get(*idx) else {
            return Some(0xFFFD);
        };
        if (cont & 0xC0) != 0x80 {
            return Some(0xFFFD);
        }
        *idx += 1;
        cp = (cp << 6) | (cont & 0x3F) as u32;
    }
    if cp < min || cp > 0x10_FFFF || (0xD800..=0xDFFF).contains(&cp) {
        Some(0xFFFD)
    } else {
        Some(cp)
    }
}

/// Converts UTF-8 bytes into UTF-16 code units (no NUL terminator), replacing invalid bytes with `U+FFFD`.
pub fn utf8_bytes_to_utf16(input: &[u8], out: &mut [u16]) -> usize {
    let (mut idx, mut n) = (0usize, 0usize);
    while let Some(cp) = next_utf8_codepoint(input, &mut idx) {
        if cp >= 0x10000 {
            if n + 2 > out.len() {
                break;
            }
            let adj = cp - 0x10000;
            out[n] = (0xD800 | (adj >> 10)) as u16;
            out[n + 1] = (0xDC00 | (adj & 0x3FF)) as u16;
            n += 2;
        } else {
            if n + 1 > out.len() {
                break;
            }
            out[n] = cp as u16;
            n += 1;
        }
    }
    n
}

/// Converts a UTF-8 string into at most `max_units` UTF-16 code units.
pub fn utf8_to_utf16(input: &str, max_units: usize) -> Vec<u16> {
    let mut out = alloc::vec![0u16; max_units.min(input.len())];
    let n = utf8_bytes_to_utf16(input.as_bytes(), &mut out);
    out.truncate(n);
    out
}

/// Decodes UTF-16 code units up to the first NUL (`0`) into UTF-8 (`U+FFFD` for lone surrogates).
pub fn utf16_to_utf8(units: &[u16]) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    while let Some(&u) = units.get(i) {
        if u == 0 {
            break;
        }
        i += 1;
        let cp = if (0xD800..=0xDBFF).contains(&u) {
            match units.get(i).copied() {
                Some(lo) if (0xDC00..=0xDFFF).contains(&lo) => {
                    i += 1;
                    0x10000 + (((u as u32 - 0xD800) << 10) | (lo as u32 - 0xDC00))
                }
                _ => 0xFFFD,
            }
        } else if (0xDC00..=0xDFFF).contains(&u) {
            0xFFFD
        } else {
            u as u32
        };
        out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
    }
    out
}

/// Growable little-endian MTP dataset builder.
#[derive(Clone, Debug, Default)]
pub struct DatasetBuf {
    data: Vec<u8>,
}

impl DatasetBuf {
    pub const fn new() -> Self {
        Self { data: Vec::new() }
    }
    pub fn with_capacity(cap: usize) -> Self {
        Self { data: Vec::with_capacity(cap) }
    }
    pub fn clear(&mut self) {
        self.data.clear();
    }
    pub fn len(&self) -> usize {
        self.data.len()
    }
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }
    pub fn into_vec(self) -> Vec<u8> {
        self.data
    }
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }
    pub fn write_u8(&mut self, v: u8) {
        self.data.push(v);
    }
    pub fn write_u16(&mut self, v: u16) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }
    pub fn write_u32(&mut self, v: u32) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }
    pub fn write_u64(&mut self, v: u64) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }
    pub fn write_u128(&mut self, v: u128) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    /// Encodes a UTF-8 string as an MTP length-prefixed UTF-16LE string (`0x00` if empty).
    pub fn write_str(&mut self, utf8: &str) {
        let mut units = [0u16; MTP_STR_MAX_UNITS];
        let n = utf8_bytes_to_utf16(utf8.as_bytes(), &mut units);
        if n == 0 {
            self.write_u8(0);
            return;
        }
        self.write_u8((n + 1) as u8);
        for &u in &units[..n] {
            self.write_u16(u);
        }
        self.write_u16(0);
    }

    pub fn write_arr16(&mut self, arr: &[u16]) {
        self.write_u32(arr.len() as u32);
        for &v in arr {
            self.write_u16(v);
        }
    }

    pub fn write_arr32(&mut self, arr: &[u32]) {
        self.write_u32(arr.len() as u32);
        for &v in arr {
            self.write_u32(v);
        }
    }

    /// Overwrites a `u32` at byte offset `off`; returns `false` if out of bounds.
    pub fn patch_u32(&mut self, off: usize, v: u32) -> bool {
        let Some(dst) = self.data.get_mut(off..off + 4) else {
            return false;
        };
        dst.copy_from_slice(&v.to_le_bytes());
        true
    }
}

/// Cursor-based little-endian MTP dataset parser.
#[derive(Copy, Clone, Debug)]
pub struct DatasetReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> DatasetReader<'a> {
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    pub const fn pos(&self) -> usize {
        self.pos
    }
    pub const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }
    pub const fn is_eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], DatasetError> {
        let end = self.pos.checked_add(n).ok_or(DatasetError::UnexpectedEof)?;
        let slice = self.data.get(self.pos..end).ok_or(DatasetError::UnexpectedEof)?;
        self.pos = end;
        Ok(slice)
    }

    fn read_arr<const N: usize>(&mut self) -> Result<[u8; N], DatasetError> {
        let slice = self.take(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    pub fn read_u8(&mut self) -> Result<u8, DatasetError> {
        Ok(self.take(1)?[0])
    }
    pub fn read_u16(&mut self) -> Result<u16, DatasetError> {
        Ok(u16::from_le_bytes(self.read_arr()?))
    }
    pub fn read_u32(&mut self) -> Result<u32, DatasetError> {
        Ok(u32::from_le_bytes(self.read_arr()?))
    }
    pub fn read_u64(&mut self) -> Result<u64, DatasetError> {
        Ok(u64::from_le_bytes(self.read_arr()?))
    }
    pub fn read_u128(&mut self) -> Result<u128, DatasetError> {
        Ok(u128::from_le_bytes(self.read_arr()?))
    }
    pub fn skip(&mut self, n: usize) -> Result<(), DatasetError> {
        let _ = self.take(n)?;
        Ok(())
    }

    /// Reads an MTP length-prefixed UTF-16LE string into UTF-8.
    pub fn read_str(&mut self) -> Result<String, DatasetError> {
        let count = self.read_u8()? as usize;
        if count == 0 {
            return Ok(String::new());
        }
        let mut units = [0u16; 255];
        for slot in units.iter_mut().take(count) {
            *slot = self.read_u16()?;
        }
        Ok(utf16_to_utf8(&units[..count]))
    }

    fn read_vec<T>(
        &mut self,
        elem_sz: usize,
        mut read_elem: impl FnMut(&mut Self) -> Result<T, DatasetError>,
    ) -> Result<Vec<T>, DatasetError> {
        let count = self.read_u32()? as usize;
        if count.checked_mul(elem_sz).is_none_or(|n| n > self.remaining()) {
            return Err(DatasetError::UnexpectedEof);
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(read_elem(self)?);
        }
        Ok(out)
    }

    pub fn read_arr16(&mut self) -> Result<Vec<u16>, DatasetError> {
        self.read_vec(2, Self::read_u16)
    }
    pub fn read_arr32(&mut self) -> Result<Vec<u32>, DatasetError> {
        self.read_vec(4, Self::read_u32)
    }
}

mod info;
pub use info::*;
