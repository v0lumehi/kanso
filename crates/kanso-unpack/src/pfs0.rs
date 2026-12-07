//! PFS0 container parser and panic-free binary slice helpers.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::UnpackError;
use crate::traits::{read_exact_at, UnpackFile};

/// Parsed entry inside a PFS0 archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PfsEntry {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

/// Returns `true` if `name` is non-empty and free of path traversal or separators.
pub fn is_safe_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

/// Case-insensitive suffix check for ASCII extensions such as `.tik`, `.nca`, `.ncz`.
pub(crate) fn ends_with_ci(s: &str, suffix: &str) -> bool {
    if s.len() < suffix.len() {
        return false;
    }
    let Some(tail) = s.get(s.len() - suffix.len()..) else {
        return false;
    };
    tail.eq_ignore_ascii_case(suffix)
}

/// Returns a bounded subslice `buf[off..off + len]` without panicking.
pub(crate) fn subslice(buf: &[u8], off: usize, len: usize) -> Result<&[u8], UnpackError> {
    let end = off
        .checked_add(len)
        .ok_or(UnpackError::Overflow("subslice end"))?;
    buf.get(off..end)
        .ok_or_else(|| UnpackError::InvalidFormat(format!("Truncated slice at {off}+{len}")))
}

/// Reads a little-endian `u32` at `off`.
pub(crate) fn read_u32_le(buf: &[u8], off: usize) -> Result<u32, UnpackError> {
    let s = subslice(buf, off, 4)?;
    let arr: [u8; 4] = s
        .try_into()
        .map_err(|_| UnpackError::InvalidFormat(String::from("Invalid u32 slice")))?;
    Ok(u32::from_le_bytes(arr))
}

/// Reads a little-endian `u64` at `off`.
pub(crate) fn read_u64_le(buf: &[u8], off: usize) -> Result<u64, UnpackError> {
    let s = subslice(buf, off, 8)?;
    let arr: [u8; 8] = s
        .try_into()
        .map_err(|_| UnpackError::InvalidFormat(String::from("Invalid u64 slice")))?;
    Ok(u64::from_le_bytes(arr))
}

/// Parses a PFS0 header directly from a file at `pfs_base..pfs_base + pfs_size`.
pub fn read_pfs0_entries<F: UnpackFile>(
    file: &mut F,
    pfs_base: u64,
    pfs_size: u64,
) -> Result<Vec<PfsEntry>, UnpackError> {
    if pfs_size < 16 {
        return Err(UnpackError::InvalidFormat(String::from(
            "Invalid PFS0 container in package",
        )));
    }
    let mut h16 = [0u8; 16];
    read_exact_at(file, pfs_base, 0, &mut h16)?;
    if h16.get(..4) != Some(b"PFS0".as_slice()) {
        return Err(UnpackError::InvalidFormat(String::from(
            "Invalid PFS0 container in package",
        )));
    }
    let count = u64::from(read_u32_le(&h16, 4)?);
    let str_len = u64::from(read_u32_le(&h16, 8)?);
    let table_bytes = count
        .checked_mul(24)
        .ok_or(UnpackError::Overflow("PFS0 entry table"))?;
    let hdr_size = 16u64
        .checked_add(table_bytes)
        .and_then(|v| v.checked_add(str_len))
        .ok_or(UnpackError::Overflow("PFS0 header size"))?;

    if count > 65536 || hdr_size > pfs_size || hdr_size > (16u64 << 20) {
        return Err(UnpackError::InvalidFormat(String::from(
            "Invalid PFS0 container in package",
        )));
    }

    let hdr_usize = usize::try_from(hdr_size).map_err(|_| UnpackError::Overflow("PFS0 header"))?;
    let mut hdr = vec![0u8; hdr_usize];
    read_exact_at(file, pfs_base, 0, &mut hdr)?;
    parse_pfs0_header(&hdr, pfs_size)
}

/// Parses a complete in-memory PFS0 slice (header + payload).
pub fn parse_pfs0_slice(buf: &[u8]) -> Result<Vec<PfsEntry>, UnpackError> {
    let total_size = u64::try_from(buf.len()).map_err(|_| UnpackError::Overflow("PFS0 length"))?;
    parse_pfs0_header(buf, total_size)
}

fn parse_pfs0_header(buf: &[u8], total_size: u64) -> Result<Vec<PfsEntry>, UnpackError> {
    if buf.len() < 16 || buf.get(..4) != Some(b"PFS0".as_slice()) {
        return Err(UnpackError::InvalidFormat(String::from(
            "Buffer does not contain PFS0",
        )));
    }
    let count = usize::try_from(read_u32_le(buf, 4)?)
        .map_err(|_| UnpackError::Overflow("PFS0 entry count"))?;
    let str_len = usize::try_from(read_u32_le(buf, 8)?)
        .map_err(|_| UnpackError::Overflow("PFS0 string table"))?;
    if count > 65536 {
        return Err(UnpackError::InvalidFormat(String::from(
            "PFS0 entry count exceeds limit",
        )));
    }
    let table_bytes = count
        .checked_mul(24)
        .ok_or(UnpackError::Overflow("PFS0 table bytes"))?;
    let str_off = 16usize
        .checked_add(table_bytes)
        .ok_or(UnpackError::Overflow("PFS0 string offset"))?;
    let hdr_size = str_off
        .checked_add(str_len)
        .ok_or(UnpackError::Overflow("PFS0 header size"))?;
    if hdr_size > buf.len() || (hdr_size as u64) > total_size {
        return Err(UnpackError::InvalidFormat(String::from(
            "Corrupt PFS0 table",
        )));
    }

    let str_table = subslice(buf, str_off, str_len)?;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let e = 16 + 24 * i;
        let rel_off = read_u64_le(buf, e)?;
        let sz = read_u64_le(buf, e + 8)?;
        let noff = usize::try_from(read_u32_le(buf, e + 16)?)
            .map_err(|_| UnpackError::Overflow("PFS0 name offset"))?;
        let off = (hdr_size as u64)
            .checked_add(rel_off)
            .ok_or(UnpackError::Overflow("PFS0 entry offset"))?;
        if noff >= str_len || off > total_size || sz > total_size - off {
            return Err(UnpackError::InvalidFormat(String::from(
                "Corrupt PFS0 file entry",
            )));
        }
        let raw_name = str_table
            .get(noff..)
            .ok_or_else(|| UnpackError::InvalidFormat(String::from("Bad PFS0 name offset")))?;
        let nul_pos = raw_name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(raw_name.len());
        let name_bytes = raw_name.get(..nul_pos.min(127)).unwrap_or(raw_name);
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        entries.push(PfsEntry {
            name,
            offset: off,
            size: sz,
        });
    }
    Ok(entries)
}
