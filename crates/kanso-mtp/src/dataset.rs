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
            0xDC01 => Self::StorageId, 0xDC02 => Self::ObjectFormat, 0xDC03 => Self::ProtectionStatus,
            0xDC04 => Self::ObjectSize, 0xDC07 => Self::ObjectFileName, 0xDC08 => Self::DateCreated,
            0xDC09 => Self::DateModified, 0xDC0B => Self::ParentObject, 0xDC41 => Self::PersistentUid,
            0xDC44 => Self::Name, _ => return None,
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
            0x0004 => Self::Uint16, 0x0006 => Self::Uint32, 0x0008 => Self::Uint64,
            0x000A => Self::Uint128, 0xFFFF => Self::Str, _ => return None,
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
            DataType::Uint16 => Self::Uint16(0), DataType::Uint32 => Self::Uint32(0),
            DataType::Uint64 => Self::Uint64(0), DataType::Uint128 => Self::Uint128(0),
            DataType::Str => Self::Str(String::new()),
        }
    }
    pub const fn data_type(&self) -> DataType {
        match self {
            Self::Uint16(_) => DataType::Uint16, Self::Uint32(_) => DataType::Uint32,
            Self::Uint64(_) => DataType::Uint64, Self::Uint128(_) => DataType::Uint128,
            Self::Str(_) => DataType::Str,
        }
    }
    pub fn encode(&self, buf: &mut DatasetBuf) {
        match self {
            Self::Uint16(v) => buf.write_u16(*v), Self::Uint32(v) => buf.write_u32(*v),
            Self::Uint64(v) => buf.write_u64(*v), Self::Uint128(v) => buf.write_u128(*v),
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
        let Some(&cont) = bytes.get(*idx) else { return Some(0xFFFD); };
        if (cont & 0xC0) != 0x80 {
            return Some(0xFFFD);
        }
        *idx += 1;
        cp = (cp << 6) | (cont & 0x3F) as u32;
    }
    if cp < min || cp > 0x10_FFFF || (0xD800..=0xDFFF).contains(&cp) { Some(0xFFFD) } else { Some(cp) }
}

/// Converts UTF-8 bytes into UTF-16 code units (no NUL terminator), replacing invalid bytes with `U+FFFD`.
pub fn utf8_bytes_to_utf16(input: &[u8], out: &mut [u16]) -> usize {
    let (mut idx, mut n) = (0usize, 0usize);
    while let Some(cp) = next_utf8_codepoint(input, &mut idx) {
        if cp >= 0x10000 {
            if n + 2 > out.len() { break; }
            let adj = cp - 0x10000;
            out[n] = (0xD800 | (adj >> 10)) as u16;
            out[n + 1] = (0xDC00 | (adj & 0x3FF)) as u16;
            n += 2;
        } else {
            if n + 1 > out.len() { break; }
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
        if u == 0 { break; }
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
    pub const fn new() -> Self { Self { data: Vec::new() } }
    pub fn with_capacity(cap: usize) -> Self { Self { data: Vec::with_capacity(cap) } }
    pub fn clear(&mut self) { self.data.clear(); }
    pub fn len(&self) -> usize { self.data.len() }
    pub fn is_empty(&self) -> bool { self.data.is_empty() }
    pub fn as_slice(&self) -> &[u8] { &self.data }
    pub fn into_vec(self) -> Vec<u8> { self.data }
    pub fn write_bytes(&mut self, bytes: &[u8]) { self.data.extend_from_slice(bytes); }
    pub fn write_u8(&mut self, v: u8) { self.data.push(v); }
    pub fn write_u16(&mut self, v: u16) { self.data.extend_from_slice(&v.to_le_bytes()); }
    pub fn write_u32(&mut self, v: u32) { self.data.extend_from_slice(&v.to_le_bytes()); }
    pub fn write_u64(&mut self, v: u64) { self.data.extend_from_slice(&v.to_le_bytes()); }
    pub fn write_u128(&mut self, v: u128) { self.data.extend_from_slice(&v.to_le_bytes()); }

    /// Encodes a UTF-8 string as an MTP length-prefixed UTF-16LE string (`0x00` if empty).
    pub fn write_str(&mut self, utf8: &str) {
        let mut units = [0u16; MTP_STR_MAX_UNITS];
        let n = utf8_bytes_to_utf16(utf8.as_bytes(), &mut units);
        if n == 0 { self.write_u8(0); return; }
        self.write_u8((n + 1) as u8);
        for &u in &units[..n] { self.write_u16(u); }
        self.write_u16(0);
    }

    pub fn write_arr16(&mut self, arr: &[u16]) {
        self.write_u32(arr.len() as u32);
        for &v in arr { self.write_u16(v); }
    }

    pub fn write_arr32(&mut self, arr: &[u32]) {
        self.write_u32(arr.len() as u32);
        for &v in arr { self.write_u32(v); }
    }

    /// Overwrites a `u32` at byte offset `off`; returns `false` if out of bounds.
    pub fn patch_u32(&mut self, off: usize, v: u32) -> bool {
        let Some(dst) = self.data.get_mut(off..off + 4) else { return false; };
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
    pub const fn new(data: &'a [u8]) -> Self { Self { data, pos: 0 } }
    pub const fn pos(&self) -> usize { self.pos }
    pub const fn remaining(&self) -> usize { self.data.len().saturating_sub(self.pos) }
    pub const fn is_eof(&self) -> bool { self.pos >= self.data.len() }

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

    pub fn read_u8(&mut self) -> Result<u8, DatasetError> { Ok(self.take(1)?[0]) }
    pub fn read_u16(&mut self) -> Result<u16, DatasetError> { Ok(u16::from_le_bytes(self.read_arr()?)) }
    pub fn read_u32(&mut self) -> Result<u32, DatasetError> { Ok(u32::from_le_bytes(self.read_arr()?)) }
    pub fn read_u64(&mut self) -> Result<u64, DatasetError> { Ok(u64::from_le_bytes(self.read_arr()?)) }
    pub fn read_u128(&mut self) -> Result<u128, DatasetError> { Ok(u128::from_le_bytes(self.read_arr()?)) }
    pub fn skip(&mut self, n: usize) -> Result<(), DatasetError> { let _ = self.take(n)?; Ok(()) }

    /// Reads an MTP length-prefixed UTF-16LE string into UTF-8.
    pub fn read_str(&mut self) -> Result<String, DatasetError> {
        let count = self.read_u8()? as usize;
        if count == 0 { return Ok(String::new()); }
        let mut units = [0u16; 255];
        for slot in units.iter_mut().take(count) { *slot = self.read_u16()?; }
        Ok(utf16_to_utf8(&units[..count]))
    }

    fn read_vec<T>(&mut self, elem_sz: usize, mut read_elem: impl FnMut(&mut Self) -> Result<T, DatasetError>) -> Result<Vec<T>, DatasetError> {
        let count = self.read_u32()? as usize;
        if count.checked_mul(elem_sz).is_none_or(|n| n > self.remaining()) {
            return Err(DatasetError::UnexpectedEof);
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count { out.push(read_elem(self)?); }
        Ok(out)
    }

    pub fn read_arr16(&mut self) -> Result<Vec<u16>, DatasetError> { self.read_vec(2, Self::read_u16) }
    pub fn read_arr32(&mut self) -> Result<Vec<u32>, DatasetError> { self.read_vec(4, Self::read_u32) }
}

/// MTP `DeviceInfo` dataset (`GetDeviceInfo`, `0x1001`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub standard_version: u16,
    pub vendor_extension_id: u32,
    pub vendor_extension_version: u16,
    pub vendor_extension_desc: String,
    pub functional_mode: u16,
    pub operations_supported: Vec<u16>,
    pub events_supported: Vec<u16>,
    pub device_properties_supported: Vec<u16>,
    pub capture_formats: Vec<u16>,
    pub playback_formats: Vec<u16>,
    pub manufacturer: String,
    pub model: String,
    pub device_version: String,
    pub serial_number: String,
}

impl DeviceInfo {
    pub fn with_identity(manufacturer: &str, model: &str, version: &str, serial: &str) -> Self {
        Self {
            standard_version: 100, vendor_extension_id: 6, vendor_extension_version: 100,
            vendor_extension_desc: String::from("microsoft.com: 1.0; android.com: 1.0;"),
            functional_mode: 0,
            operations_supported: SUPPORTED_OPS.to_vec(),
            events_supported: Vec::new(),
            device_properties_supported: SUPPORTED_DEVICE_PROPS.to_vec(),
            capture_formats: Vec::new(),
            playback_formats: SUPPORTED_FORMATS.to_vec(),
            manufacturer: String::from(manufacturer), model: String::from(model),
            device_version: String::from(version), serial_number: String::from(serial),
        }
    }
    pub fn encode(&self, b: &mut DatasetBuf) {
        b.write_u16(self.standard_version); b.write_u32(self.vendor_extension_id);
        b.write_u16(self.vendor_extension_version); b.write_str(&self.vendor_extension_desc);
        b.write_u16(self.functional_mode);
        for arr in [&self.operations_supported, &self.events_supported, &self.device_properties_supported, &self.capture_formats, &self.playback_formats] {
            b.write_arr16(arr);
        }
        for s in [&self.manufacturer, &self.model, &self.device_version, &self.serial_number] { b.write_str(s); }
    }
    pub fn to_vec(&self) -> Vec<u8> { let mut b = DatasetBuf::with_capacity(256); self.encode(&mut b); b.into_vec() }
    pub fn parse(data: &[u8]) -> Result<Self, DatasetError> {
        let mut r = DatasetReader::new(data);
        Ok(Self {
            standard_version: r.read_u16()?, vendor_extension_id: r.read_u32()?,
            vendor_extension_version: r.read_u16()?, vendor_extension_desc: r.read_str()?,
            functional_mode: r.read_u16()?, operations_supported: r.read_arr16()?,
            events_supported: r.read_arr16()?, device_properties_supported: r.read_arr16()?,
            capture_formats: r.read_arr16()?, playback_formats: r.read_arr16()?,
            manufacturer: r.read_str()?, model: r.read_str()?,
            device_version: r.read_str()?, serial_number: r.read_str()?,
        })
    }
}

/// MTP `StorageInfo` dataset (`GetStorageInfo`, `0x1005`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageInfo {
    pub storage_type: u16,
    pub filesystem_type: u16,
    pub access_capability: u16,
    pub max_capacity: u64,
    pub free_space_bytes: u64,
    pub free_space_objects: u32,
    pub storage_description: String,
    pub volume_identifier: String,
}

impl StorageInfo {
    pub fn removable_ram(max_capacity: u64, free_space_bytes: u64, desc: &str) -> Self {
        Self {
            storage_type: 0x0004, filesystem_type: 0x0002, access_capability: 0x0000,
            max_capacity, free_space_bytes, free_space_objects: 0xFFFF_FFFF,
            storage_description: String::from(desc), volume_identifier: String::new(),
        }
    }
    pub fn encode(&self, b: &mut DatasetBuf) {
        b.write_u16(self.storage_type); b.write_u16(self.filesystem_type);
        b.write_u16(self.access_capability); b.write_u64(self.max_capacity);
        b.write_u64(self.free_space_bytes); b.write_u32(self.free_space_objects);
        b.write_str(&self.storage_description); b.write_str(&self.volume_identifier);
    }
    pub fn to_vec(&self) -> Vec<u8> { let mut b = DatasetBuf::with_capacity(64); self.encode(&mut b); b.into_vec() }
    pub fn parse(data: &[u8]) -> Result<Self, DatasetError> {
        let mut r = DatasetReader::new(data);
        Ok(Self {
            storage_type: r.read_u16()?, filesystem_type: r.read_u16()?,
            access_capability: r.read_u16()?, max_capacity: r.read_u64()?,
            free_space_bytes: r.read_u64()?, free_space_objects: r.read_u32()?,
            storage_description: r.read_str()?, volume_identifier: r.read_str()?,
        })
    }
}

/// MTP `ObjectInfo` dataset (`GetObjectInfo` / `SendObjectInfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectInfo {
    pub storage_id: u32,
    pub object_format: u16,
    pub protection_status: u16,
    pub object_compressed_size: u32,
    pub thumb_format: u16,
    pub thumb_compressed_size: u32,
    pub thumb_pix_width: u32,
    pub thumb_pix_height: u32,
    pub image_pix_width: u32,
    pub image_pix_height: u32,
    pub image_bit_depth: u32,
    pub parent_object: u32,
    pub association_type: u16,
    pub association_desc: u32,
    pub sequence_number: u32,
    pub filename: String,
    pub capture_date: String,
    pub modification_date: String,
    pub keywords: String,
}

impl ObjectInfo {
    pub fn new_entry(
        storage_id: u32,
        parent_mtp: u32,
        filename: &str,
        size: u64,
        is_dir: bool,
        date: &str,
    ) -> Self {
        Self {
            storage_id,
            object_format: if is_dir { 0x3001 } else { 0x3000 },
            object_compressed_size: if is_dir { 0 } else if size >= 0xFFFF_FFFF { 0xFFFF_FFFF } else { size as u32 },
            parent_object: parent_mtp,
            association_type: if is_dir { 0x0001 } else { 0x0000 },
            filename: String::from(filename),
            capture_date: String::from(date),
            modification_date: String::from(date),
            ..Self::default()
        }
    }

    pub fn encode(&self, b: &mut DatasetBuf) {
        b.write_u32(self.storage_id);
        b.write_u16(self.object_format);
        b.write_u16(self.protection_status);
        b.write_u32(self.object_compressed_size);
        b.write_u16(self.thumb_format);
        for v in [
            self.thumb_compressed_size, self.thumb_pix_width, self.thumb_pix_height,
            self.image_pix_width, self.image_pix_height, self.image_bit_depth,
            self.parent_object,
        ] {
            b.write_u32(v);
        }
        b.write_u16(self.association_type);
        b.write_u32(self.association_desc);
        b.write_u32(self.sequence_number);
        for s in [&self.filename, &self.capture_date, &self.modification_date, &self.keywords] {
            b.write_str(s);
        }
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut b = DatasetBuf::with_capacity(128);
        self.encode(&mut b);
        b.into_vec()
    }

    pub fn parse(data: &[u8]) -> Result<Self, DatasetError> {
        let mut r = DatasetReader::new(data);
        Ok(Self {
            storage_id: r.read_u32()?,
            object_format: r.read_u16()?,
            protection_status: r.read_u16()?,
            object_compressed_size: r.read_u32()?,
            thumb_format: r.read_u16()?,
            thumb_compressed_size: r.read_u32()?,
            thumb_pix_width: r.read_u32()?,
            thumb_pix_height: r.read_u32()?,
            image_pix_width: r.read_u32()?,
            image_pix_height: r.read_u32()?,
            image_bit_depth: r.read_u32()?,
            parent_object: r.read_u32()?,
            association_type: r.read_u16()?,
            association_desc: r.read_u32()?,
            sequence_number: r.read_u32()?,
            filename: r.read_str()?,
            capture_date: r.read_str()?,
            modification_date: r.read_str()?,
            keywords: r.read_str()?,
        })
    }
}

/// MTP `ObjectPropDesc` dataset (`GetObjectPropDesc`, `0x9802`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectPropDesc {
    pub prop_code: u16,
    pub data_type: DataType,
    pub get_set: u8,
    pub default_value: PropValue,
    pub group_code: u32,
    pub form_flag: u8,
}

impl ObjectPropDesc {
    pub fn for_prop(prop: ObjectProp) -> Self {
        let data_type = prop.data_type();
        Self {
            prop_code: prop as u16,
            data_type,
            get_set: u8::from(prop == ObjectProp::ObjectFileName),
            default_value: PropValue::default_for(data_type),
            group_code: 0,
            form_flag: if matches!(prop, ObjectProp::DateCreated | ObjectProp::DateModified) { 0x03 } else { 0x00 },
        }
    }

    pub fn encode(&self, b: &mut DatasetBuf) {
        b.write_u16(self.prop_code);
        b.write_u16(self.data_type as u16);
        b.write_u8(self.get_set);
        self.default_value.encode(b);
        b.write_u32(self.group_code);
        b.write_u8(self.form_flag);
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut b = DatasetBuf::with_capacity(32);
        self.encode(&mut b);
        b.into_vec()
    }

    pub fn parse(data: &[u8]) -> Result<Self, DatasetError> {
        let mut r = DatasetReader::new(data);
        let prop_code = r.read_u16()?;
        let raw_dt = r.read_u16()?;
        let data_type = DataType::from_u16(raw_dt).ok_or(DatasetError::InvalidDataType(raw_dt))?;
        Ok(Self {
            prop_code,
            data_type,
            get_set: r.read_u8()?,
            default_value: PropValue::parse(data_type, &mut r)?,
            group_code: r.read_u32()?,
            form_flag: r.read_u8()?,
        })
    }
}
