//! Pure-Rust HIPC and TIPC message framing parser and encoder.
//!
//! Matches Horizon OS IPC layout, `kanso_svc_ipc.c`, and `nxkit-ipc`.

pub use crate::cmif::{
    decode_service_name_8, find_magic, parse_cmif_domain, parse_cmif_session, parse_hipc_cmif_raw,
    CmifCall, CmifError, CONTROL_CLONE, CONTROL_CLONE_EX, CONTROL_CONVERT_TO_DOMAIN,
    CONTROL_COPY_FROM_DOMAIN, CONTROL_QUERY_POINTER_BUFFER_SIZE, DOMAIN_CLOSE, DOMAIN_SEND,
    SFCI_MAGIC, SFCO_MAGIC,
};

use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// Standard Horizon TLS IPC buffer size (256 bytes).
pub const TLS_MSG_SIZE: usize = 0x100;

/// HIPC message type: invalid.
pub const TYPE_INVALID: u16 = 0;
/// HIPC message type: legacy request.
pub const TYPE_LEGACY_REQUEST: u16 = 1;
/// HIPC message type: close session.
pub const TYPE_CLOSE: u16 = 2;
/// HIPC message type: legacy control.
pub const TYPE_LEGACY_CONTROL: u16 = 3;
/// HIPC message type: request.
pub const TYPE_REQUEST: u16 = 4;
/// HIPC message type: control.
pub const TYPE_CONTROL: u16 = 5;
/// HIPC message type: request with context.
pub const TYPE_REQUEST_CONTEXT: u16 = 6;
/// HIPC message type: control with context.
pub const TYPE_CONTROL_CONTEXT: u16 = 7;
/// First TIPC message type (command ID = `msg_type - 16`).
pub const TIPC_CMD_BASE: u16 = 16;

/// Kind of HIPC buffer descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    Pointer,
    Send,
    Receive,
    Exchange,
    ReceiveList,
}

/// Decoded HIPC buffer descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HipcBuffer {
    pub addr: u64,
    pub size: u64,
    pub kind: BufferKind,
    pub index: u32,
}

/// Errors returned by HIPC parsing and encoding helpers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HipcError {
    Truncated,
    Unsupported(&'static str),
    BufferTooSmall,
    TooManyHandles,
    TooManyObjects,
}

impl fmt::Display for HipcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HipcError::Truncated => f.write_str("HIPC message is shorter than its header declares"),
            HipcError::Unsupported(msg) => write!(f, "unsupported HIPC form: {msg}"),
            HipcError::BufferTooSmall => {
                f.write_str("destination buffer is too small for HIPC reply")
            }
            HipcError::TooManyHandles => {
                f.write_str("too many handles for 4-bit special header field")
            }
            HipcError::TooManyObjects => f.write_str("too many domain objects in reply"),
        }
    }
}

/// Parsed HIPC header, descriptors, and raw data slice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedHipc<'a> {
    pub msg_type: u16,
    pub pid: Option<u64>,
    pub copy_handles: Vec<u32>,
    pub move_handles: Vec<u32>,
    pub buffers: Vec<HipcBuffer>,
    pub raw: &'a [u8],
    pub raw_offset: usize,
    pub data_words_offset: usize,
    pub recv_list_mode: u32,
    pub c_buf: Option<(u64, u64)>,
}

/// CMIF reply parameters for [`encode_cmif_reply`] and [`encode_cmif_reply_into`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HipcReply<'a> {
    pub result: u32,
    pub data: &'a [u8],
    pub copy_handles: &'a [u32],
    pub move_handles: &'a [u32],
    pub domain_objects: Option<&'a [u32]>,
}

/// TIPC reply parameters for [`encode_tipc_reply_into`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TipcReply<'a> {
    pub result: u32,
    pub data: &'a [u8],
    pub copy_handles: &'a [u32],
    pub move_handles: &'a [u32],
}

#[inline]
pub fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let s = buf.get(offset..end)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
pub fn read_u64_le(buf: &[u8], offset: usize) -> Option<u64> {
    let lo = read_u32_le(buf, offset)?;
    let hi = read_u32_le(buf, offset.checked_add(4)?)?;
    Some(u64::from(lo) | (u64::from(hi) << 32))
}

#[inline]
pub fn write_u32_le(buf: &mut [u8], offset: usize, val: u32) -> bool {
    let Some(end) = offset.checked_add(4) else {
        return false;
    };
    let Some(dst) = buf.get_mut(offset..end) else {
        return false;
    };
    dst.copy_from_slice(&val.to_le_bytes());
    true
}

#[inline]
pub fn write_u64_le(buf: &mut [u8], offset: usize, val: u64) -> bool {
    write_u32_le(buf, offset, val as u32)
        && offset
            .checked_add(4)
            .is_some_and(|next| write_u32_le(buf, next, (val >> 32) as u32))
}

#[inline]
pub const fn align16(n: usize) -> usize {
    (n + 15) & !15
}

#[inline]
fn word(msg: &[u8], at: usize) -> Result<u32, HipcError> {
    read_u32_le(msg, at).ok_or(HipcError::Truncated)
}

/// Parses an HIPC message buffer (typically the 256-byte TLS IPC area).
pub fn parse_hipc(msg: &[u8]) -> Result<ParsedHipc<'_>, HipcError> {
    let w0 = word(msg, 0)?;
    let w1 = word(msg, 4)?;
    let msg_type = (w0 & 0xFFFF) as u16;
    let counts = [
        (w0 >> 16) & 0xF,
        (w0 >> 20) & 0xF,
        (w0 >> 24) & 0xF,
        (w0 >> 28) & 0xF,
    ];
    let data_words = (w1 & 0x3FF) as usize;
    let recv_list_mode = (w1 >> 10) & 0xF;

    let mut at = 8usize;
    let mut pid = None;
    let mut copy_handles = Vec::new();
    let mut move_handles = Vec::new();

    if (w1 >> 31) != 0 {
        let special = word(msg, at)?;
        at += 4;
        if (special & 1) != 0 {
            pid = Some(u64::from(word(msg, at)?) | (u64::from(word(msg, at + 4)?) << 32));
            at += 8;
        }
        for _ in 0..((special >> 1) & 0xF) {
            copy_handles.push(word(msg, at)?);
            at += 4;
        }
        for _ in 0..((special >> 5) & 0xF) {
            move_handles.push(word(msg, at)?);
            at += 4;
        }
    }

    let mut buffers = Vec::new();
    for i in 0..counts[0] {
        let a = word(msg, at)?;
        let b = word(msg, at + 4)?;
        at += 8;
        let addr =
            u64::from(b) | (u64::from((a >> 12) & 0xF) << 32) | (u64::from((a >> 6) & 0x3F) << 36);
        buffers.push(HipcBuffer {
            addr,
            size: u64::from(a >> 16),
            kind: BufferKind::Pointer,
            index: i,
        });
    }

    for (kind, count) in [
        (BufferKind::Send, counts[1]),
        (BufferKind::Receive, counts[2]),
        (BufferKind::Exchange, counts[3]),
    ] {
        for i in 0..count {
            let size_lo = word(msg, at)?;
            let addr_lo = word(msg, at + 4)?;
            let hi = word(msg, at + 8)?;
            at += 12;
            let addr = u64::from(addr_lo)
                | (u64::from((hi >> 28) & 0xF) << 32)
                | (u64::from((hi >> 2) & 0x3F_FFFF) << 36);
            let size = u64::from(size_lo) | (u64::from((hi >> 24) & 0xF) << 32);
            buffers.push(HipcBuffer {
                addr,
                size,
                kind,
                index: i,
            });
        }
    }

    let data_words_offset = at;
    let raw_offset = align16(at);
    let data_bytes = data_words.checked_mul(4).ok_or(HipcError::Truncated)?;
    let raw_end = at.checked_add(data_bytes).ok_or(HipcError::Truncated)?;
    if raw_end > msg.len() || raw_offset > msg.len() {
        return Err(HipcError::Truncated);
    }

    let raw = if raw_end > raw_offset {
        &msg[raw_offset..raw_end]
    } else {
        &[]
    };

    let mut c_buf = None;
    match recv_list_mode {
        0 => {}
        1 => return Err(HipcError::Unsupported("receive list at explicit offset")),
        2 => {
            if let (Some(c_lo), Some(c_hi)) =
                (read_u32_le(msg, raw_end), read_u32_le(msg, raw_end + 4))
            {
                let c_addr = u64::from(c_lo) | (u64::from(c_hi & 0xFFFF) << 32);
                let c_size = u64::from(c_hi >> 16);
                if c_addr != 0 || c_size != 0 {
                    c_buf = Some((c_addr, c_size));
                }
            }
        }
        mode => {
            let mut c_at = raw_end;
            for i in 0..(mode - 2) {
                let lo = word(msg, c_at)?;
                let hi = word(msg, c_at + 4)?;
                c_at += 8;
                let addr = u64::from(lo) | (u64::from(hi & 0xFFFF) << 32);
                let size = u64::from(hi >> 16);
                if i == 0 && (addr != 0 || size != 0) {
                    c_buf = Some((addr, size));
                }
                buffers.push(HipcBuffer {
                    addr,
                    size,
                    kind: BufferKind::ReceiveList,
                    index: i,
                });
            }
        }
    }

    Ok(ParsedHipc {
        msg_type,
        pid,
        copy_handles,
        move_handles,
        buffers,
        raw,
        raw_offset,
        data_words_offset,
        recv_list_mode,
        c_buf,
    })
}

/// Resolves the primary receive buffer `(addr, size)` matching `ipc_parse_cmif` in `kanso_svc_ipc.c`.
pub fn primary_receive_buffer(parsed: &ParsedHipc<'_>) -> (u64, u64) {
    if let Some(b) = parsed
        .buffers
        .iter()
        .find(|buf| buf.kind == BufferKind::Receive)
    {
        if b.addr != 0 || b.size != 0 {
            return (b.addr, b.size);
        }
    }
    parsed.c_buf.unwrap_or((0, 0))
}

/// Returns the first copy or move handle from an HIPC reply header, or `0` if none.
pub fn first_answer_handle(msg: &[u8]) -> u32 {
    let Some(w1) = read_u32_le(msg, 4) else {
        return 0;
    };
    if (w1 >> 31) == 0 {
        return 0;
    }
    let Some(special) = read_u32_le(msg, 8) else {
        return 0;
    };
    let count = ((special >> 1) & 0xF) + ((special >> 5) & 0xF);
    if count == 0 {
        return 0;
    }
    let off = 12usize + if (special & 1) != 0 { 8 } else { 0 };
    read_u32_le(msg, off).unwrap_or(0)
}

/// Extracts the result word from a short/TIPC reply without an `SFCO` header.
pub fn short_result(msg: &[u8]) -> u32 {
    let Some(w1) = read_u32_le(msg, 4) else {
        return 0;
    };
    let mut at = 8usize;
    if (w1 >> 31) != 0 {
        let Some(special) = read_u32_le(msg, 8) else {
            return 0;
        };
        let n_handles = (((special >> 1) & 0xF) + ((special >> 5) & 0xF)) as usize;
        at = 12 + if (special & 1) != 0 { 8 } else { 0 } + 4 * n_handles;
    }
    read_u32_le(msg, at).unwrap_or(0)
}

fn write_special_header(dst: &mut [u8], copy: &[u32], mv: &[u32]) -> usize {
    if copy.is_empty() && mv.is_empty() {
        return 8;
    }
    let special = ((copy.len() as u32) << 1) | ((mv.len() as u32) << 5);
    write_u32_le(dst, 8, special);
    let mut off = 12usize;
    for &h in copy.iter().chain(mv.iter()) {
        write_u32_le(dst, off, h);
        off += 4;
    }
    off
}

/// Encodes a CMIF HIPC reply into a newly allocated buffer (16-byte aligned).
pub fn encode_cmif_reply(reply: &HipcReply<'_>) -> Result<Vec<u8>, HipcError> {
    let mut out = vec![0u8; TLS_MSG_SIZE];
    let written = encode_cmif_reply_into(&mut out, reply)?;
    out.truncate(written);
    Ok(out)
}

/// Encodes a CMIF HIPC reply directly into `dst`, returning the aligned byte length written.
pub fn encode_cmif_reply_into(dst: &mut [u8], reply: &HipcReply<'_>) -> Result<usize, HipcError> {
    if reply.copy_handles.len() > 15 || reply.move_handles.len() > 15 {
        return Err(HipcError::TooManyHandles);
    }
    if reply.domain_objects.is_some_and(|ids| ids.len() > 255) {
        return Err(HipcError::TooManyObjects);
    }

    let has_special = !reply.copy_handles.is_empty() || !reply.move_handles.is_empty();
    let at = 8 + if has_special {
        4 + 4 * (reply.copy_handles.len() + reply.move_handles.len())
    } else {
        0
    };
    let body_start = align16(at);
    let pad = body_start - at;
    let domain_hdr = if reply.domain_objects.is_some() {
        16
    } else {
        0
    };
    let domain_tail = reply.domain_objects.map_or(0, |ids| ids.len() * 4);
    let raw_end = body_start
        .checked_add(domain_hdr + 16)
        .and_then(|v| v.checked_add(reply.data.len()))
        .and_then(|v| v.checked_add(domain_tail))
        .ok_or(HipcError::BufferTooSmall)?;
    let total_len = align16(raw_end);
    if total_len > dst.len() {
        return Err(HipcError::BufferTooSmall);
    }

    dst[..total_len].fill(0);
    write_special_header(dst, reply.copy_handles, reply.move_handles);

    let mut cur = body_start;
    if let Some(ids) = reply.domain_objects {
        write_u32_le(dst, cur, ids.len() as u32);
        cur += 16;
    }
    write_u32_le(dst, cur, SFCO_MAGIC);
    write_u32_le(dst, cur + 8, reply.result);
    cur += 16;
    dst[cur..cur + reply.data.len()].copy_from_slice(reply.data);
    cur += reply.data.len();
    if let Some(ids) = reply.domain_objects {
        for &id in ids {
            write_u32_le(dst, cur, id);
            cur += 4;
        }
    }

    let words = ((total_len - body_start + pad) / 4) as u32;
    write_u32_le(dst, 4, words | (u32::from(has_special) << 31));
    Ok(total_len)
}

/// Encodes a domain answer matching `kanso_svc_ipc_answer_domain` into a 256-byte TLS buffer.
pub fn encode_domain_answer_into(
    dst: &mut [u8],
    result: u32,
    raw: &[u8],
    object: Option<u32>,
) -> Result<usize, HipcError> {
    let min_len = 0x30usize
        .checked_add(raw.len())
        .and_then(|v| v.checked_add(if object.is_some() { 4 } else { 0 }))
        .ok_or(HipcError::BufferTooSmall)?;
    if dst.len() < TLS_MSG_SIZE.max(min_len) {
        return Err(HipcError::BufferTooSmall);
    }
    dst[..TLS_MSG_SIZE].fill(0);
    let mut off = 0x10usize;
    write_u32_le(dst, off, u32::from(object.is_some()));
    off += 16;
    write_u32_le(dst, off, SFCO_MAGIC);
    write_u32_le(dst, off + 8, result);
    off += 16;
    dst[off..off + raw.len()].copy_from_slice(raw);
    off += raw.len();
    if let Some(obj) = object {
        write_u32_le(dst, off, obj);
        off += 4;
    }
    write_u32_le(dst, 4, (off - 8 + 8).div_ceil(4) as u32);
    Ok(off)
}

/// Encodes a TIPC reply directly into `dst` (matching `kanso_svc_stood.c` and SM clone layout).
pub fn encode_tipc_reply_into(dst: &mut [u8], reply: &TipcReply<'_>) -> Result<usize, HipcError> {
    if reply.copy_handles.len() > 15 || reply.move_handles.len() > 15 {
        return Err(HipcError::TooManyHandles);
    }
    let has_special = !reply.copy_handles.is_empty() || !reply.move_handles.is_empty();
    let off = 8 + if has_special {
        4 + 4 * (reply.copy_handles.len() + reply.move_handles.len())
    } else {
        0
    };
    let needed = off
        .checked_add(4)
        .and_then(|v| v.checked_add(reply.data.len()))
        .ok_or(HipcError::BufferTooSmall)?;
    if needed > dst.len() {
        return Err(HipcError::BufferTooSmall);
    }
    dst[..needed].fill(0);
    write_special_header(dst, reply.copy_handles, reply.move_handles);
    write_u32_le(dst, off, reply.result);
    dst[off + 4..off + 4 + reply.data.len()].copy_from_slice(reply.data);
    let data_words = (4 + reply.data.len()).div_ceil(4);
    write_u32_le(dst, 4, (data_words as u32) | (u32::from(has_special) << 31));
    Ok(needed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_w(buf: &mut Vec<u8>, w: u32) {
        buf.extend_from_slice(&w.to_le_bytes());
    }

    #[test]
    fn parses_plain_cmif_request_and_c_buffer() {
        let mut m = Vec::new();
        push_w(&mut m, u32::from(TYPE_REQUEST));
        push_w(&mut m, 10 | (2 << 10));
        m.resize(16, 0);
        for w in [SFCI_MAGIC, 0, 23, 0, 1, 2, 0, 0] {
            push_w(&mut m, w);
        }
        push_w(&mut m, 0xABCD_0000);
        push_w(&mut m, (0x80u32 << 16) | 0x0001);

        let parsed = parse_hipc(&m).unwrap();
        assert_eq!(parsed.msg_type, TYPE_REQUEST);
        assert_eq!(parsed.raw.len(), 32);
        assert_eq!(primary_receive_buffer(&parsed), (0x1_ABCD_0000, 0x80));
        assert_eq!(parse_cmif_session(parsed.raw).unwrap().command, 23);
    }

    #[test]
    fn parses_special_header_x_and_b_descriptors() {
        let mut m = Vec::new();
        push_w(&mut m, u32::from(TYPE_REQUEST) | (1 << 16) | (1 << 24));
        push_w(&mut m, 1 << 31);
        push_w(&mut m, 1 | (1 << 1) | (1 << 5));
        push_w(&mut m, 0x42);
        push_w(&mut m, 0);
        push_w(&mut m, 0x1111);
        push_w(&mut m, 0x2222);
        push_w(&mut m, (1 << 12) | (0x30 << 16));
        push_w(&mut m, 0x2000_0000);
        push_w(&mut m, 0x1000);
        push_w(&mut m, 0x3000_0000);
        push_w(&mut m, 0);

        let p = parse_hipc(&m).unwrap();
        assert_eq!(p.pid, Some(0x42));
        assert_eq!(p.copy_handles, [0x1111]);
        assert_eq!(p.move_handles, [0x2222]);
        assert_eq!(p.buffers[0].addr, 0x1_2000_0000);
        assert_eq!(primary_receive_buffer(&p), (0x3000_0000, 0x1000));
        assert_eq!(first_answer_handle(&m), 0x1111);
    }

    #[test]
    fn encodes_and_roundtrips_cmif_domain_and_tipc_replies() {
        let encoded = encode_cmif_reply(&HipcReply {
            result: 0x202,
            data: &[1, 2, 3, 4],
            copy_handles: &[],
            move_handles: &[0x77],
            domain_objects: Some(&[0x10]),
        })
        .unwrap();
        assert_eq!(encoded.len() % 16, 0);
        assert_eq!(first_answer_handle(&encoded), 0x77);
        let sfco_off = find_magic(&encoded, *b"SFCO").unwrap();
        assert_eq!(read_u32_le(&encoded, sfco_off + 8), Some(0x202));

        let mut tls = [0u8; TLS_MSG_SIZE];
        encode_domain_answer_into(&mut tls, 0, &[0xAA, 0xBB, 0xCC, 0xDD], Some(0x200)).unwrap();
        assert_eq!(find_magic(&tls, *b"SFCO"), Some(0x20));
        assert_eq!(read_u32_le(&tls, 0x34), Some(0x200));

        let mut tipc = [0u8; TLS_MSG_SIZE];
        encode_tipc_reply_into(
            &mut tipc,
            &TipcReply {
                result: 0,
                data: &100u32.to_le_bytes(),
                copy_handles: &[],
                move_handles: &[0x4000_0001],
            },
        )
        .unwrap();
        assert_eq!(first_answer_handle(&tipc), 0x4000_0001);
        assert_eq!(short_result(&tipc), 0);
    }

    #[test]
    fn rejects_truncated_and_small_buffers() {
        assert_eq!(parse_hipc(&[0; 4]).unwrap_err(), HipcError::Truncated);
        let mut tiny = [0u8; 8];
        assert_eq!(
            encode_domain_answer_into(&mut tiny, 0, &[], None).unwrap_err(),
            HipcError::BufferTooSmall
        );
    }
}
