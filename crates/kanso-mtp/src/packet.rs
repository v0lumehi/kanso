//! MTP USB bulk container header parser and serializer (PIMA 15740 / MTP 1.1).

use alloc::vec::Vec;

/// Size of the fixed little-endian MTP container header in bytes.
pub const CONTAINER_HEADER_SIZE: usize = 12;
/// Maximum number of 32-bit parameters in a Command or Response container.
pub const MAX_PARAMS: usize = 5;
/// Maximum number of 32-bit parameters in an Event container.
pub const MAX_EVENT_PARAMS: usize = 3;
/// Maximum byte length of a Command or Response container (`12 + 5 * 4`).
pub const MAX_PARAM_CONTAINER_SIZE: usize = CONTAINER_HEADER_SIZE + MAX_PARAMS * 4;
/// Sentinel 32-bit length indicating an unknown or >= 4 GiB data container.
pub const LEN_UNKNOWN_32: u32 = 0xFFFF_FFFF;
/// Sentinel 64-bit length indicating an unknown transfer size.
pub const LEN_UNKNOWN_64: u64 = u64::MAX;

/// Single exposed storage ID for the Switch SD card root.
pub const STORAGE_ID: u32 = 0x0001_0001;
/// Wildcard handle/storage/format selector used in MTP queries.
pub const ALL_HANDLES: u32 = 0xFFFF_FFFF;
/// Default command/response transfer buffer size (4 KiB).
pub const CMD_BUF_SZ: usize = 0x1000;
/// Default USB bulk transfer timeout in milliseconds.
pub const XFER_TIMEOUT_MS: u32 = 20_000;
/// Maximum buffered dataset size (16 MiB).
pub const DATASET_CAP: usize = 16 << 20;
/// MTP device property code for the device friendly name.
pub const DEVPROP_FRIENDLY_NAME: u16 = 0xD402;

macro_rules! u16_enum {
    ($(#[$meta:meta])* pub enum $name:ident { $($variant:ident = $val:expr),+ $(,)? }) => {
        $(#[$meta])*
        #[repr(u16)]
        #[derive(Copy, Clone, Debug, PartialEq, Eq)]
        pub enum $name { $($variant = $val),+ }
        impl $name {
            /// Converts a raw 16-bit wire code into this enum, if recognized.
            pub const fn from_u16(v: u16) -> Option<Self> {
                match v { $($val => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

u16_enum! {
    /// MTP USB bulk container type field.
    pub enum ContainerType { Command = 1, Data = 2, Response = 3, Event = 4 }
}

u16_enum! {
    /// MTP / PTP operation codes supported or recognized by the responder.
    pub enum Opcode {
        GetDeviceInfo = 0x1001,
        OpenSession = 0x1002,
        CloseSession = 0x1003,
        GetStorageIds = 0x1004,
        GetStorageInfo = 0x1005,
        GetNumObjects = 0x1006,
        GetObjectHandles = 0x1007,
        GetObjectInfo = 0x1008,
        GetObject = 0x1009,
        DeleteObject = 0x100B,
        SendObjectInfo = 0x100C,
        SendObject = 0x100D,
        GetDevicePropDesc = 0x1014,
        GetDevicePropValue = 0x1015,
        SetDevicePropValue = 0x1016,
        MoveObject = 0x1019,
        CopyObject = 0x101A,
        GetPartialObject = 0x101B,
        GetObjectPropsSupported = 0x9801,
        GetObjectPropDesc = 0x9802,
        GetObjectPropValue = 0x9803,
        SetObjectPropValue = 0x9804,
        GetObjectPropList = 0x9805,
        SendObjectPropList = 0x9808,
        GetObjectReferences = 0x9810,
        SetObjectReferences = 0x9811,
        AndroidGetPartialObject64 = 0x95C1,
        AndroidSendPartialObject = 0x95C2,
    }
}

impl Opcode {
    /// Returns `true` if the operation carries a host-to-device data phase
    /// that must be drained even when rejecting the command.
    pub const fn has_data_out(code: u16) -> bool {
        matches!(
            Self::from_u16(code),
            Some(
                Self::SendObjectInfo
                    | Self::SendObject
                    | Self::SetObjectPropValue
                    | Self::SetObjectReferences
                    | Self::SetDevicePropValue
                    | Self::SendObjectPropList
                    | Self::AndroidSendPartialObject
            )
        )
    }
}

/// Operations advertised in `DeviceInfo.operations_supported`.
pub const SUPPORTED_OPS: &[u16] = &[
    Opcode::GetDeviceInfo as u16,
    Opcode::OpenSession as u16,
    Opcode::CloseSession as u16,
    Opcode::GetStorageIds as u16,
    Opcode::GetStorageInfo as u16,
    Opcode::GetNumObjects as u16,
    Opcode::GetObjectHandles as u16,
    Opcode::GetObjectInfo as u16,
    Opcode::GetObject as u16,
    Opcode::DeleteObject as u16,
    Opcode::SendObjectInfo as u16,
    Opcode::SendObject as u16,
    Opcode::GetDevicePropDesc as u16,
    Opcode::GetDevicePropValue as u16,
    Opcode::SetDevicePropValue as u16,
    Opcode::MoveObject as u16,
    Opcode::CopyObject as u16,
    Opcode::GetPartialObject as u16,
    Opcode::GetObjectPropsSupported as u16,
    Opcode::GetObjectPropDesc as u16,
    Opcode::GetObjectPropValue as u16,
    Opcode::SetObjectPropValue as u16,
    Opcode::GetObjectPropList as u16,
    Opcode::GetObjectReferences as u16,
    Opcode::SetObjectReferences as u16,
    Opcode::AndroidGetPartialObject64 as u16,
];

u16_enum! {
    /// MTP / PTP response codes.
    pub enum ResponseCode {
        Ok = 0x2001,
        GeneralError = 0x2002,
        SessionNotOpen = 0x2003,
        OperationNotSupported = 0x2005,
        IncompleteTransfer = 0x2007,
        InvalidStorageId = 0x2008,
        InvalidObjectHandle = 0x2009,
        DevicePropNotSupported = 0x200A,
        InvalidObjectFormatCode = 0x200B,
        StoreFull = 0x200C,
        ObjectWriteProtected = 0x200D,
        AccessDenied = 0x200F,
        PartialDeletion = 0x2012,
        NoValidObjectInfo = 0x2015,
        InvalidParentObject = 0x201A,
        InvalidParameter = 0x201D,
        InvalidObjectPropCode = 0xA801,
        InvalidObjectPropValue = 0xA803,
        SpecByGroupUnsupported = 0xA807,
        SpecByDepthUnsupported = 0xA808,
        ObjectTooLarge = 0xA809,
        ObjectPropNotSupported = 0xA80A,
    }
}

u16_enum! {
    /// Standard PIMA 15740 / MTP event codes.
    pub enum EventCode {
        CancelTransaction = 0x4001,
        ObjectAdded = 0x4002,
        ObjectRemoved = 0x4003,
        StoreAdded = 0x4004,
        StoreRemoved = 0x4005,
        DevicePropChanged = 0x4006,
        ObjectInfoChanged = 0x4007,
        DeviceInfoChanged = 0x4008,
        RequestObjectTransfer = 0x4009,
        StoreFull = 0x400A,
        DeviceReset = 0x400B,
        StorageInfoChanged = 0x400C,
        CaptureComplete = 0x400D,
        UnreportedStatus = 0x400E,
    }
}

u16_enum! {
    /// MTP object format codes exposed by this responder.
    pub enum ObjectFormat { Undefined = 0x3000, Association = 0x3001 }
}

/// Formats advertised in `DeviceInfo.playback_formats`.
pub const SUPPORTED_FORMATS: &[u16] = &[ObjectFormat::Undefined as u16, ObjectFormat::Association as u16];
/// Device properties advertised in `DeviceInfo.device_properties_supported`.
pub const SUPPORTED_DEVICE_PROPS: &[u16] = &[DEVPROP_FRIENDLY_NAME];

/// Errors returned while parsing or encoding MTP bulk containers.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PacketError {
    BufferTooSmall,
    InvalidLength(u32),
    InvalidContainerType(u16),
    TooManyParams(usize),
}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let b = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let b = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[inline]
fn write_u16_le(buf: &mut [u8], off: usize, v: u16) -> bool {
    let Some(dst) = buf.get_mut(off..off + 2) else {
        return false;
    };
    dst.copy_from_slice(&v.to_le_bytes());
    true
}

#[inline]
fn write_u32_le(buf: &mut [u8], off: usize, v: u32) -> bool {
    let Some(dst) = buf.get_mut(off..off + 4) else {
        return false;
    };
    dst.copy_from_slice(&v.to_le_bytes());
    true
}

/// Decoded 12-byte MTP USB bulk container header.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ContainerHeader {
    pub length: u32,
    pub container_type: ContainerType,
    pub code: u16,
    pub transaction_id: u32,
}

impl ContainerHeader {
    /// Parses a 12-byte MTP container header from `buf`.
    pub fn parse(buf: &[u8]) -> Result<Self, PacketError> {
        let length = read_u32_le(buf, 0).ok_or(PacketError::BufferTooSmall)?;
        let raw_type = read_u16_le(buf, 4).ok_or(PacketError::BufferTooSmall)?;
        let code = read_u16_le(buf, 6).ok_or(PacketError::BufferTooSmall)?;
        let transaction_id = read_u32_le(buf, 8).ok_or(PacketError::BufferTooSmall)?;
        let container_type = ContainerType::from_u16(raw_type).ok_or(PacketError::InvalidContainerType(raw_type))?;
        if length < CONTAINER_HEADER_SIZE as u32 {
            return Err(PacketError::InvalidLength(length));
        }
        Ok(Self { length, container_type, code, transaction_id })
    }

    /// Writes the 12-byte header into `out`, returning `12` on success.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, PacketError> {
        if self.length < CONTAINER_HEADER_SIZE as u32 {
            return Err(PacketError::InvalidLength(self.length));
        }
        if !write_u32_le(out, 0, self.length)
            || !write_u16_le(out, 4, self.container_type as u16)
            || !write_u16_le(out, 6, self.code)
            || !write_u32_le(out, 8, self.transaction_id)
        {
            return Err(PacketError::BufferTooSmall);
        }
        Ok(CONTAINER_HEADER_SIZE)
    }

    /// Returns the payload byte count if `length` is known (not `0xFFFFFFFF`).
    pub const fn payload_len(&self) -> Option<u32> {
        if self.length == LEN_UNKNOWN_32 {
            None
        } else {
            Some(self.length - CONTAINER_HEADER_SIZE as u32)
        }
    }
}

fn parse_params<const N: usize>(
    buf: &[u8],
    expected_type: ContainerType,
) -> Result<(u16, u32, [u32; N], u8), PacketError> {
    let hdr = ContainerHeader::parse(buf)?;
    if hdr.container_type != expected_type {
        return Err(PacketError::InvalidContainerType(hdr.container_type as u16));
    }
    let clen = hdr.length as usize;
    if clen > buf.len() {
        return Err(PacketError::InvalidLength(hdr.length));
    }
    let np = ((clen - CONTAINER_HEADER_SIZE) / 4).min(N);
    let mut params = [0u32; N];
    for (i, slot) in params.iter_mut().take(np).enumerate() {
        *slot = read_u32_le(buf, CONTAINER_HEADER_SIZE + 4 * i).unwrap_or(0);
    }
    Ok((hdr.code, hdr.transaction_id, params, np as u8))
}

fn encode_params(
    container_type: ContainerType,
    code: u16,
    transaction_id: u32,
    params: &[u32],
    max_params: usize,
    out: &mut [u8],
) -> Result<usize, PacketError> {
    if params.len() > max_params {
        return Err(PacketError::TooManyParams(params.len()));
    }
    let total_len = CONTAINER_HEADER_SIZE + params.len() * 4;
    if out.len() < total_len {
        return Err(PacketError::BufferTooSmall);
    }
    ContainerHeader { length: total_len as u32, container_type, code, transaction_id }.encode(out)?;
    for (i, &p) in params.iter().enumerate() {
        if !write_u32_le(out, CONTAINER_HEADER_SIZE + 4 * i, p) {
            return Err(PacketError::BufferTooSmall);
        }
    }
    Ok(total_len)
}

fn pack_params<const N: usize>(params: &[u32]) -> Result<([u32; N], u8), PacketError> {
    if params.len() > N {
        return Err(PacketError::TooManyParams(params.len()));
    }
    let mut arr = [0u32; N];
    arr[..params.len()].copy_from_slice(params);
    Ok((arr, params.len() as u8))
}

/// MTP Command container (`type = 1`, up to 5 parameters).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CommandRequest {
    pub code: u16,
    pub transaction_id: u32,
    pub params: [u32; MAX_PARAMS],
    pub param_count: u8,
}

impl CommandRequest {
    pub fn new(code: u16, transaction_id: u32, params: &[u32]) -> Result<Self, PacketError> {
        let (params, param_count) = pack_params(params)?;
        Ok(Self { code, transaction_id, params, param_count })
    }
    pub fn parse(buf: &[u8]) -> Result<Self, PacketError> {
        let (code, transaction_id, params, param_count) = parse_params(buf, ContainerType::Command)?;
        Ok(Self { code, transaction_id, params, param_count })
    }
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, PacketError> {
        let n = (self.param_count as usize).min(MAX_PARAMS);
        encode_params(ContainerType::Command, self.code, self.transaction_id, &self.params[..n], MAX_PARAMS, out)
    }
    pub fn to_vec(&self) -> Vec<u8> {
        let n = (self.param_count as usize).min(MAX_PARAMS);
        let mut buf = alloc::vec![0u8; CONTAINER_HEADER_SIZE + n * 4];
        let _ = self.encode(&mut buf);
        buf
    }
    pub const fn opcode(&self) -> Option<Opcode> {
        Opcode::from_u16(self.code)
    }
    pub const fn param(&self, idx: usize) -> u32 {
        if idx < self.param_count as usize && idx < MAX_PARAMS {
            self.params[idx]
        } else {
            0
        }
    }
}

/// MTP Response container (`type = 3`, up to 5 parameters).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ResponseContainer {
    pub code: u16,
    pub transaction_id: u32,
    pub params: [u32; MAX_PARAMS],
    pub param_count: u8,
}

impl ResponseContainer {
    pub fn new(code: u16, transaction_id: u32, params: &[u32]) -> Result<Self, PacketError> {
        let (params, param_count) = pack_params(params)?;
        Ok(Self { code, transaction_id, params, param_count })
    }
    pub const fn ok(transaction_id: u32) -> Self {
        Self::status(ResponseCode::Ok, transaction_id)
    }
    pub const fn status(code: ResponseCode, transaction_id: u32) -> Self {
        Self { code: code as u16, transaction_id, params: [0u32; MAX_PARAMS], param_count: 0 }
    }
    pub fn parse(buf: &[u8]) -> Result<Self, PacketError> {
        let (code, transaction_id, params, param_count) = parse_params(buf, ContainerType::Response)?;
        Ok(Self { code, transaction_id, params, param_count })
    }
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, PacketError> {
        let n = (self.param_count as usize).min(MAX_PARAMS);
        encode_params(ContainerType::Response, self.code, self.transaction_id, &self.params[..n], MAX_PARAMS, out)
    }
    pub fn to_vec(&self) -> Vec<u8> {
        let n = (self.param_count as usize).min(MAX_PARAMS);
        let mut buf = alloc::vec![0u8; CONTAINER_HEADER_SIZE + n * 4];
        let _ = self.encode(&mut buf);
        buf
    }
    pub const fn response_code(&self) -> Option<ResponseCode> {
        ResponseCode::from_u16(self.code)
    }
    pub const fn param(&self, idx: usize) -> u32 {
        if idx < self.param_count as usize && idx < MAX_PARAMS {
            self.params[idx]
        } else {
            0
        }
    }
}

/// MTP Event container (`type = 4`, up to 3 parameters).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EventContainer {
    pub code: u16,
    pub transaction_id: u32,
    pub params: [u32; MAX_EVENT_PARAMS],
    pub param_count: u8,
}

impl EventContainer {
    pub fn new(code: u16, transaction_id: u32, params: &[u32]) -> Result<Self, PacketError> {
        let (params, param_count) = pack_params(params)?;
        Ok(Self { code, transaction_id, params, param_count })
    }
    pub fn parse(buf: &[u8]) -> Result<Self, PacketError> {
        let (code, transaction_id, params, param_count) = parse_params(buf, ContainerType::Event)?;
        Ok(Self { code, transaction_id, params, param_count })
    }
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, PacketError> {
        let n = (self.param_count as usize).min(MAX_EVENT_PARAMS);
        encode_params(ContainerType::Event, self.code, self.transaction_id, &self.params[..n], MAX_EVENT_PARAMS, out)
    }
    pub fn to_vec(&self) -> Vec<u8> {
        let n = (self.param_count as usize).min(MAX_EVENT_PARAMS);
        let mut buf = alloc::vec![0u8; CONTAINER_HEADER_SIZE + n * 4];
        let _ = self.encode(&mut buf);
        buf
    }
    pub const fn event_code(&self) -> Option<EventCode> {
        EventCode::from_u16(self.code)
    }
    pub const fn param(&self, idx: usize) -> u32 {
        if idx < self.param_count as usize && idx < MAX_EVENT_PARAMS {
            self.params[idx]
        } else {
            0
        }
    }
}

/// Helpers for MTP Data containers (`type = 2`).
pub struct DataContainer;

impl DataContainer {
    /// Constructs a Data container header (`0xFFFFFFFF` when length is unknown or >= 4 GiB).
    pub const fn header(code: u16, transaction_id: u32, payload_len: Option<u64>) -> ContainerHeader {
        let length = match payload_len {
            Some(p) => match p.checked_add(CONTAINER_HEADER_SIZE as u64) {
                Some(total) if total < LEN_UNKNOWN_32 as u64 => total as u32,
                _ => LEN_UNKNOWN_32,
            },
            None => LEN_UNKNOWN_32,
        };
        ContainerHeader { length, container_type: ContainerType::Data, code, transaction_id }
    }

    pub fn encode_header(
        code: u16,
        transaction_id: u32,
        payload_len: Option<u64>,
        out: &mut [u8],
    ) -> Result<usize, PacketError> {
        Self::header(code, transaction_id, payload_len).encode(out)
    }

    pub fn encode(code: u16, transaction_id: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = alloc::vec![0u8; CONTAINER_HEADER_SIZE + payload.len()];
        let _ = Self::header(code, transaction_id, Some(payload.len() as u64)).encode(&mut out);
        if let Some(dst) = out.get_mut(CONTAINER_HEADER_SIZE..) {
            dst.copy_from_slice(payload);
        }
        out
    }

    pub fn parse(buf: &[u8]) -> Result<(ContainerHeader, &[u8]), PacketError> {
        let hdr = ContainerHeader::parse(buf)?;
        if hdr.container_type != ContainerType::Data {
            return Err(PacketError::InvalidContainerType(hdr.container_type as u16));
        }
        let rest = buf.get(CONTAINER_HEADER_SIZE..).unwrap_or(&[]);
        match hdr.payload_len() {
            Some(plen) => {
                let payload = rest.get(..plen as usize).ok_or(PacketError::InvalidLength(hdr.length))?;
                Ok((hdr, payload))
            }
            None => Ok((hdr, rest)),
        }
    }
}
