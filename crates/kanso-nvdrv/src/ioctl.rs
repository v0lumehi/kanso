//! Ioctl codes, the argument buffer of an ioctl, and a "log each kind once" filter.
//!
//! An ioctl code of `nvdrv` has the layout of a Linux ioctl number: bits 31..30 the direction, bits 29..16
//! the size of the argument struct in bytes, bits 15..8 the type ("magic") and bits 7..0 the number. The
//! direction bits are seen from the caller: bit 30 (`_IOC_WRITE`) means the caller sends the struct (input),
//! bit 31 (`_IOC_READ`) means the driver writes it back (output). Source: Linux `include/uapi/asm-generic/
//! ioctl.h` (facts only) and Ryujinx `NvIoctl.cs` / `INvDrvServices.GetIoctlArgument` (MIT).

use alloc::vec::Vec;

/// Type byte of the nvhost "custom" ioctls of the Switch (nvhost-ctrl, the submit of the channels).
pub const TYPE_NVHOST_CUSTOM: u8 = 0x00;
/// Type byte of the nvmap ioctls.
pub const TYPE_NVMAP: u8 = 0x01;
/// Type byte of the Linux nvhost ioctls (`'H'`).
pub const TYPE_NVHOST: u8 = 0x48;

/// One decoded ioctl code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoctlCode(pub u32);

impl IoctlCode {
    /// The caller sends the struct (Linux `_IOC_WRITE`).
    pub fn is_input(self) -> bool {
        self.0 & (1 << 30) != 0
    }
    /// The driver writes the struct back (Linux `_IOC_READ`).
    pub fn is_output(self) -> bool {
        self.0 & (1 << 31) != 0
    }
    /// Size of the argument struct in bytes.
    pub fn size(self) -> usize {
        ((self.0 >> 16) & 0x3FFF) as usize
    }
    /// The type ("magic") byte.
    pub fn kind(self) -> u8 {
        (self.0 >> 8) as u8
    }
    /// The number of the ioctl within its type.
    pub fn nr(self) -> u8 {
        self.0 as u8
    }
}

/// Reads the little-endian `u32` at byte `off`. `None` when it is outside of `buf`.
pub fn get_u32(buf: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let b: [u8; 4] = buf.get(off..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

/// Reads the little-endian `u64` at byte `off`. `None` when it is outside of `buf`.
pub fn get_u64(buf: &[u8], off: usize) -> Option<u64> {
    let lo = get_u32(buf, off)?;
    let hi = get_u32(buf, off.checked_add(4)?)?;
    Some(u64::from(lo) | (u64::from(hi) << 32))
}

/// Writes `v` little endian at byte `off`. `false` when it is outside of `buf`.
pub fn put_u32(buf: &mut [u8], off: usize, v: u32) -> bool {
    let Some(end) = off.checked_add(4) else {
        return false;
    };
    match buf.get_mut(off..end) {
        Some(b) => {
            b.copy_from_slice(&v.to_le_bytes());
            true
        }
        None => false,
    }
}

/// Writes `v` little endian at byte `off`. `false` when it is outside of `buf`.
pub fn put_u64(buf: &mut [u8], off: usize, v: u64) -> bool {
    let Some(end) = off.checked_add(8) else {
        return false;
    };
    match buf.get_mut(off..end) {
        Some(b) => {
            b.copy_from_slice(&v.to_le_bytes());
            true
        }
        None => false,
    }
}

/// Kinds of things that are logged only once (with trace off). The kind goes into the high bits of the key
/// of [`LogOnce`].
pub mod once {
    pub const UNKNOWN_IOCTL: u64 = 1;
    pub const FAILED_IOCTL: u64 = 2;
    pub const UNKNOWN_CMD: u64 = 3;
    pub const OPEN_FAILED: u64 = 4;
    pub const UNKNOWN_OPCODE: u64 = 5;
    pub const UNKNOWN_METHOD: u64 = 6;
    pub const NO_ENGINE: u64 = 7;
    pub const WAIT_TIMEOUT: u64 = 8;
    pub const SUBMIT_FIXUP: u64 = 9;
    pub const SUBMIT_FAILED: u64 = 10;
    pub const STREAM_WAIT: u64 = 11;
    pub const RELOC: u64 = 12;
    pub const MISC: u64 = 13;
}

/// How many distinct keys [`LogOnce`] keeps. Past this, nothing more is logged (bounded memory).
const LOG_ONCE_CAP: usize = 1024;

/// Remembers which kinds of messages were logged already.
#[derive(Default)]
pub struct LogOnce {
    seen: Vec<u64>,
}

impl LogOnce {
    /// An empty filter.
    pub const fn new() -> Self {
        Self { seen: Vec::new() }
    }

    /// `true` the first time a `(kind, value)` pair is seen (then the caller logs it).
    pub fn first(&mut self, kind: u64, value: u64) -> bool {
        let key = (kind << 56) ^ value;
        if self.seen.contains(&key) || self.seen.len() >= LOG_ONCE_CAP {
            return false;
        }
        self.seen.push(key);
        true
    }
}

/// A small stable hash of bytes (FNV-1a), for keys of [`LogOnce`] that come from strings.
pub fn hash_bytes(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h & 0x00FF_FFFF_FFFF_FFFF
}
