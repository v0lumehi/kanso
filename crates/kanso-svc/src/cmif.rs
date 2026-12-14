//! CMIF payload parser for Horizon IPC (`SFCI` / `SFCO` and domain headers).
//!
//! Matches `kanso_svc_ipc.c` and `nxkit-ipc/src/cmif.rs`.

use crate::hipc::{read_u32_le, TLS_MSG_SIZE};
use alloc::vec::Vec;
use core::fmt;

/// `SFCI` magic in little-endian word form.
pub const SFCI_MAGIC: u32 = 0x4943_4653;
/// `SFCO` magic in little-endian word form.
pub const SFCO_MAGIC: u32 = 0x4F43_4653;

/// Domain header command kind: send request to object.
pub const DOMAIN_SEND: u8 = 1;
/// Domain header command kind: close domain object.
pub const DOMAIN_CLOSE: u8 = 2;

/// Control command: convert current session object to domain.
pub const CONTROL_CONVERT_TO_DOMAIN: u32 = 0;
/// Control command: copy an object from current domain into a new session.
pub const CONTROL_COPY_FROM_DOMAIN: u32 = 1;
/// Control command: clone current session.
pub const CONTROL_CLONE: u32 = 2;
/// Control command: query pointer buffer size.
pub const CONTROL_QUERY_POINTER_BUFFER_SIZE: u32 = 3;
/// Control command: clone current session (extended).
pub const CONTROL_CLONE_EX: u32 = 4;

/// Errors returned by CMIF payload parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmifError {
    Truncated,
    BadMagic(u32),
    BadDomainType(u8),
}

impl fmt::Display for CmifError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CmifError::Truncated => f.write_str("CMIF payload is shorter than its headers declare"),
            CmifError::BadMagic(magic) => write!(f, "unexpected CMIF magic {magic:#010x}"),
            CmifError::BadDomainType(kind) => write!(f, "unknown CMIF domain message kind {kind}"),
        }
    }
}

/// Parsed CMIF request inside the HIPC raw section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CmifCall<'a> {
    pub command: u32,
    pub data: &'a [u8],
    pub object_id: u32,
    pub in_objects: Vec<u32>,
    pub close: bool,
    pub in_bytes_hint: u32,
}

/// Parses a non-domain CMIF or control request from `raw`.
pub fn parse_cmif_session(raw: &[u8]) -> Result<CmifCall<'_>, CmifError> {
    let magic = read_u32_le(raw, 0).ok_or(CmifError::Truncated)?;
    if magic != SFCI_MAGIC {
        return Err(CmifError::BadMagic(magic));
    }
    let command = read_u32_le(raw, 8).ok_or(CmifError::Truncated)?;
    let data = raw.get(16..).ok_or(CmifError::Truncated)?;
    Ok(CmifCall { command, data, object_id: 0, in_objects: Vec::new(), close: false, in_bytes_hint: data.len() as u32 })
}

/// Parses a domain CMIF request from `raw` (starting at the 16-byte domain header).
pub fn parse_cmif_domain(raw: &[u8]) -> Result<CmifCall<'_>, CmifError> {
    let kind = *raw.first().ok_or(CmifError::Truncated)?;
    let n_objects = usize::from(*raw.get(1).ok_or(CmifError::Truncated)?);
    let data_size_lo = *raw.get(2).ok_or(CmifError::Truncated)?;
    let data_size_hi = *raw.get(3).ok_or(CmifError::Truncated)?;
    let data_size = usize::from(u16::from_le_bytes([data_size_lo, data_size_hi]));
    let object_id = read_u32_le(raw, 4).ok_or(CmifError::Truncated)?;

    match kind {
        DOMAIN_CLOSE => {
            Ok(CmifCall { command: 0, data: &[], object_id, in_objects: Vec::new(), close: true, in_bytes_hint: 0 })
        }
        DOMAIN_SEND => {
            let body = raw.get(16..).ok_or(CmifError::Truncated)?;
            let magic = read_u32_le(body, 0).ok_or(CmifError::Truncated)?;
            if magic != SFCI_MAGIC {
                return Err(CmifError::BadMagic(magic));
            }
            let command = read_u32_le(body, 8).ok_or(CmifError::Truncated)?;
            if data_size < 16 || body.len() < data_size {
                return Err(CmifError::Truncated);
            }
            let mut in_objects = Vec::with_capacity(n_objects);
            for i in 0..n_objects {
                let obj_off = data_size.checked_add(i.saturating_mul(4)).ok_or(CmifError::Truncated)?;
                in_objects.push(read_u32_le(body, obj_off).ok_or(CmifError::Truncated)?);
            }
            Ok(CmifCall {
                command,
                data: &body[16..data_size],
                object_id,
                in_objects,
                close: false,
                in_bytes_hint: data_size as u32,
            })
        }
        other => Err(CmifError::BadDomainType(other)),
    }
}

/// Finds a CMIF `SFCI`/`SFCO` magic at the current message's session (`aligned`) or domain
/// (`aligned + 16`) payload header within its declared `data_words` bounds, ignoring stale TLS bytes.
pub fn find_magic(msg: &[u8], magic: [u8; 4]) -> Option<usize> {
    let limit = msg.len().min(TLS_MSG_SIZE);
    let m = &msg[..limit];
    let w0 = read_u32_le(m, 0)?;
    let w1 = read_u32_le(m, 4)?;
    let msg_type = w0 & 0xFFFF;
    if magic == *b"SFCI" && !matches!(msg_type, 1 | 3 | 4 | 5 | 6 | 7) {
        return None;
    }

    let mut o = 8usize;
    if (w1 >> 31) != 0 {
        let d = read_u32_le(m, o)?;
        let pid_bytes = if (d & 1) != 0 { 8usize } else { 0usize };
        let n_handles = (((d >> 1) & 15) + ((d >> 5) & 15)) as usize;
        o = o.checked_add(4 + pid_bytes + n_handles * 4)?;
    }
    let n_send_s = ((w0 >> 16) & 15) as usize;
    let n_send_b = ((w0 >> 20) & 15) as usize;
    let n_recv_b = ((w0 >> 24) & 15) as usize;
    let n_exch_b = ((w0 >> 28) & 15) as usize;
    o = o.checked_add(n_send_s * 8 + (n_send_b + n_recv_b + n_exch_b) * 12)?;

    let n_words = (w1 & 0x3FF) as usize;
    let raw_end = o.checked_add(n_words.checked_mul(4)?)?.min(limit);
    let aligned = (o + 15) & !15;
    if aligned.checked_add(16).is_some_and(|end| end <= raw_end) && m[aligned..aligned + 4] == magic {
        return Some(aligned);
    }
    if aligned.checked_add(32).is_some_and(|end| end <= raw_end) && m[aligned + 16..aligned + 20] == magic {
        return Some(aligned + 16);
    }
    None
}

/// Zero-allocation HIPC + CMIF/domain offset and primary receive-buffer resolver.
///
/// Matches `ipc_parse_cmif` in `kanso_svc_ipc.c`: returns
/// `Some((aligned_raw_offset, recv_buf_addr, recv_buf_size))` if valid within `TLS_MSG_SIZE`.
pub fn parse_hipc_cmif_raw(msg: &[u8]) -> Option<(usize, u64, u64)> {
    let limit = msg.len().min(TLS_MSG_SIZE);
    let m = &msg[..limit];
    let w0 = read_u32_le(m, 0)?;
    let w1 = read_u32_le(m, 4)?;
    let mut o = 8usize;
    if (w1 >> 31) != 0 {
        let d = read_u32_le(m, o)?;
        let pid_bytes = if (d & 1) != 0 { 8usize } else { 0usize };
        let n_handles = (((d >> 1) & 15) + ((d >> 5) & 15)) as usize;
        o = o.checked_add(4 + pid_bytes + n_handles * 4)?;
    }
    let n_send_s = ((w0 >> 16) & 15) as usize;
    let n_send_b = ((w0 >> 20) & 15) as usize;
    let n_recv_b = ((w0 >> 24) & 15) as usize;
    let n_exch_b = ((w0 >> 28) & 15) as usize;
    o = o.checked_add(n_send_s * 8 + n_send_b * 12)?;

    let mut b_addr = 0u64;
    let mut b_size = 0u64;
    if n_recv_b != 0 && o.checked_add(12).is_some_and(|end| end <= limit) {
        let size_lo = read_u32_le(m, o)?;
        let addr_lo = read_u32_le(m, o + 4)?;
        let hi = read_u32_le(m, o + 8)?;
        b_addr = u64::from(addr_lo) | (u64::from((hi >> 28) & 15) << 32) | (u64::from((hi >> 2) & 0x3F_FFFF) << 36);
        b_size = u64::from(size_lo) | (u64::from((hi >> 24) & 15) << 32);
    }
    o = o.checked_add((n_recv_b + n_exch_b) * 12)?;

    let data_words_off = o;
    let aligned = (o + 15) & !15;
    if aligned >= limit {
        return None;
    }

    if b_addr == 0 && b_size == 0 {
        let recv_mode = (w1 >> 10) & 15;
        let n_words = (w1 & 0x3FF) as usize;
        if let Some(c_off) = data_words_off.checked_add(n_words * 4) {
            if recv_mode >= 2 && c_off.checked_add(8).is_some_and(|end| end <= limit) {
                let c_lo = read_u32_le(m, c_off)?;
                let c_hi = read_u32_le(m, c_off + 4)?;
                let c_addr = u64::from(c_lo) | (u64::from(c_hi & 0xFFFF) << 32);
                let c_size = u64::from(c_hi >> 16);
                if c_addr != 0 || c_size != 0 {
                    b_addr = c_addr;
                    b_size = c_size;
                }
            }
        }
    }
    Some((aligned, b_addr, b_size))
}

/// Decodes up to 8 printable ASCII bytes (stopping at NUL or non-printable byte) into a fixed buffer.
pub fn decode_service_name_8(bytes: &[u8]) -> ([u8; 9], usize) {
    let mut out = [0u8; 9];
    let mut len = 0usize;
    for &b in bytes.iter().take(8) {
        if !(0x20..0x7F).contains(&b) {
            break;
        }
        out[len] = b;
        len += 1;
    }
    (out, len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn push_w(buf: &mut Vec<u8>, w: u32) {
        buf.extend_from_slice(&w.to_le_bytes());
    }

    #[test]
    fn parses_session_and_domain_calls() {
        let mut raw = Vec::new();
        for w in [SFCI_MAGIC, 0, 18, 0] {
            push_w(&mut raw, w);
        }
        raw.extend_from_slice(&[9, 8, 7, 6]);
        let s = parse_cmif_session(&raw).unwrap();
        assert_eq!(s.command, 18);
        assert_eq!(s.data, [9, 8, 7, 6]);

        let mut dom = vec![DOMAIN_SEND, 1, 20, 0];
        push_w(&mut dom, 5);
        dom.extend_from_slice(&[0; 8]);
        for w in [SFCI_MAGIC, 0, 3, 0] {
            push_w(&mut dom, w);
        }
        dom.extend_from_slice(&[1, 2, 3, 4]);
        push_w(&mut dom, 9);
        let d = parse_cmif_domain(&dom).unwrap();
        assert!(!d.close);
        assert_eq!(d.object_id, 5);
        assert_eq!(d.command, 3);
        assert_eq!(d.data, [1, 2, 3, 4]);
        assert_eq!(d.in_objects, [9]);

        let mut close_raw = vec![DOMAIN_CLOSE, 0, 0, 0];
        push_w(&mut close_raw, 7);
        close_raw.extend_from_slice(&[0; 8]);
        let c = parse_cmif_domain(&close_raw).unwrap();
        assert!(c.close);
        assert_eq!(c.object_id, 7);
    }

    #[test]
    fn rejects_invalid_magic_and_domain_types() {
        let mut bad = [0u8; 16];
        bad[0..4].copy_from_slice(b"NOPE");
        assert!(matches!(parse_cmif_session(&bad), Err(CmifError::BadMagic(_))));
        assert_eq!(parse_cmif_domain(&[9, 0, 0, 0, 1, 0, 0, 0]).unwrap_err(), CmifError::BadDomainType(9));
        let (buf, len) = decode_service_name_8(b"nifm:u\0\0extra");
        assert_eq!(&buf[..len], b"nifm:u");
    }

    #[test]
    fn parses_hipc_cmif_raw_with_recv_b_and_c_buffers() {
        let mut msg = [0u8; TLS_MSG_SIZE];
        // Type 4 + 1 receive buffer
        msg[0..4].copy_from_slice(&(4u32 | (1u32 << 24)).to_le_bytes());
        msg[4..8].copy_from_slice(&8u32.to_le_bytes());
        // Receive descriptor: size_lo=0x88, addr_lo=0x2000_0000, hi=(1<<28)
        msg[8..12].copy_from_slice(&0x88u32.to_le_bytes());
        msg[12..16].copy_from_slice(&0x2000_0000u32.to_le_bytes());
        msg[16..20].copy_from_slice(&(1u32 << 28).to_le_bytes());
        // data_words_off = 20 -> aligned = 32
        assert_eq!(parse_hipc_cmif_raw(&msg), Some((32, 0x1_2000_0000, 0x88)));

        // Fallback to C receive descriptor when B descriptor is absent
        let mut cmsg = [0u8; TLS_MSG_SIZE];
        cmsg[0..4].copy_from_slice(&4u32.to_le_bytes());
        cmsg[4..8].copy_from_slice(&(4u32 | (2u32 << 10)).to_le_bytes());
        // data_words_off = 8, n_words = 4 -> c_off = 24
        cmsg[24..28].copy_from_slice(&0xABCD_0000u32.to_le_bytes());
        cmsg[28..32].copy_from_slice(&((0x40u32 << 16) | 2u32).to_le_bytes());
        assert_eq!(parse_hipc_cmif_raw(&cmsg), Some((16, 0x2_ABCD_0000, 0x40)));

        // Descriptor block filling to aligned == 256 leaves 0 payload bytes and must return None
        let mut full_desc = [0u8; TLS_MSG_SIZE];
        full_desc[0..4].copy_from_slice(&(4u32 | (8u32 << 16) | (15u32 << 20)).to_le_bytes());
        assert_eq!(parse_hipc_cmif_raw(&full_desc), None);
    }

    #[test]
    fn find_magic_ignores_stale_tls_bytes_and_non_cmif_messages() {
        // 1. TIPC sm:GetService (msg_type = 17, w1 = 2) with stale SFCI + cmd=4 in TLS tail
        let mut tipc = [0u8; TLS_MSG_SIZE];
        tipc[0..4].copy_from_slice(&17u32.to_le_bytes());
        tipc[4..8].copy_from_slice(&2u32.to_le_bytes());
        tipc[8..16].copy_from_slice(b"audren:u");
        for stale_off in [0x20usize, 0x30] {
            tipc[stale_off..stale_off + 4].copy_from_slice(b"SFCI");
            tipc[stale_off + 8..stale_off + 12].copy_from_slice(&4u32.to_le_bytes());
        }
        assert_eq!(find_magic(&tipc, *b"SFCI"), None);

        // 2. CloseSession (msg_type = 2, w1 = 0) with stale SFCI at 0x10
        let mut close_msg = [0u8; TLS_MSG_SIZE];
        close_msg[0..4].copy_from_slice(&2u32.to_le_bytes());
        close_msg[4..8].copy_from_slice(&0u32.to_le_bytes());
        close_msg[0x10..0x14].copy_from_slice(b"SFCI");
        assert_eq!(find_magic(&close_msg, *b"SFCI"), None);

        // 3. Valid CMIF session request (msg_type = 4, aligned = 16) and domain request (aligned + 16 = 32)
        let mut cmif_sess = [0u8; TLS_MSG_SIZE];
        cmif_sess[0..4].copy_from_slice(&4u32.to_le_bytes());
        cmif_sess[4..8].copy_from_slice(&6u32.to_le_bytes());
        cmif_sess[16..20].copy_from_slice(b"SFCI");
        assert_eq!(find_magic(&cmif_sess, *b"SFCI"), Some(16));

        let mut cmif_dom = [0u8; TLS_MSG_SIZE];
        cmif_dom[0..4].copy_from_slice(&4u32.to_le_bytes());
        cmif_dom[4..8].copy_from_slice(&10u32.to_le_bytes());
        cmif_dom[16] = 1;
        cmif_dom[32..36].copy_from_slice(b"SFCI");
        assert_eq!(find_magic(&cmif_dom, *b"SFCI"), Some(32));

        // 4. Valid CMIF reply (msg_type = 0) finds SFCO at aligned/aligned+16, ignores stale SFCO past raw_end
        let mut reply_sess = [0u8; TLS_MSG_SIZE];
        reply_sess[4..8].copy_from_slice(&6u32.to_le_bytes());
        reply_sess[16..20].copy_from_slice(b"SFCO");
        assert_eq!(find_magic(&reply_sess, *b"SFCO"), Some(16));

        let mut reply_dom = [0u8; TLS_MSG_SIZE];
        reply_dom[4..8].copy_from_slice(&10u32.to_le_bytes());
        reply_dom[32..36].copy_from_slice(b"SFCO");
        assert_eq!(find_magic(&reply_dom, *b"SFCO"), Some(32));

        let mut short_reply = [0u8; TLS_MSG_SIZE];
        short_reply[4..8].copy_from_slice(&1u32.to_le_bytes());
        short_reply[8..12].copy_from_slice(&0x1015u32.to_le_bytes());
        short_reply[0x20..0x24].copy_from_slice(b"SFCO");
        assert_eq!(find_magic(&short_reply, *b"SFCO"), None);
    }
}
