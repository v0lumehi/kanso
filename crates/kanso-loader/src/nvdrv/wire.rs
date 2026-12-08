//! The messages of a session of `nvdrv`: what a HIPC/CMIF request asks, and the encoded answer. Pure: no
//! kernel call, so the host tests run it.

use alloc::vec::Vec;

use kanso_nvdrv::request::{Buf, Reply};
use kanso_svc::hipc::{
    encode_cmif_reply_into, parse_cmif_session, parse_hipc, BufferKind, HipcReply, ParsedHipc,
    TYPE_CLOSE, TYPE_CONTROL, TYPE_CONTROL_CONTEXT, TYPE_REQUEST, TYPE_REQUEST_CONTEXT,
};

/// What one message of the client asks.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Incoming<'a> {
    /// HIPC Close: the session ends.
    Close,
    /// A control command (HIPC type 5 or 7): 0 ConvertToDomain, 1 CopyFromCurrentDomain, 2
    /// CloneCurrentObject, 3 QueryPointerBufferSize, 4 CloneCurrentObjectEx.
    Control { cmd: u32 },
    /// A command of the service.
    Request(Command<'a>),
    /// A message that the loader does not answer; the text says why (for the log).
    Bad(&'static str),
}

/// One command of the service, with its buffers resolved.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Command<'a> {
    pub(crate) cmd: u32,
    pub(crate) data: &'a [u8],
    pub(crate) in_bufs: Vec<Buf>,
    pub(crate) out_bufs: Vec<Buf>,
    pub(crate) copy_handles: Vec<u32>,
    pub(crate) pid: Option<u64>,
    /// The shape of the descriptors (counts of X, A, B, W, C and the receive list mode), for the log.
    pub(crate) shape: Shape,
}

/// Counts of the buffer descriptors of a request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shape {
    pub(crate) x: usize,
    pub(crate) a: usize,
    pub(crate) b: usize,
    pub(crate) w: usize,
    pub(crate) c: usize,
    pub(crate) recv_mode: u32,
    pub(crate) move_handles: usize,
}

impl Shape {
    /// `true` when the A/X and B/C lists do not come in pairs (not what auto-select buffers look like).
    pub(crate) fn unpaired(&self) -> bool {
        self.a != self.x || self.b != self.c || self.w != 0
    }
}

fn buf(b: Option<(u64, u64)>) -> Buf {
    let (addr, size) = b.unwrap_or((0, 0));
    Buf { addr, size }
}

/// Picks one buffer of an auto-select pair: the mapped one (A/B) when it has a size, else the pointer one
/// (X/C) when that has a size, else the (empty) mapped one.
fn pick(mapped: Buf, pointer: Buf) -> Buf {
    if mapped.size != 0 || pointer.size == 0 {
        mapped
    } else {
        pointer
    }
}

/// The receive list (the C buffers) of a request, in order.
fn receive_list(p: &ParsedHipc<'_>) -> Vec<(u64, u64)> {
    let list: Vec<(u64, u64)> = p
        .buffers
        .iter()
        .filter(|b| b.kind == BufferKind::ReceiveList)
        .map(|b| (b.addr, b.size))
        .collect();
    if list.is_empty() {
        // Mode 2: one receive buffer for all pointer outputs. With one output (the commands of nvdrv have one
        // or two) it is that output's buffer.
        if let Some(c) = p.c_buf {
            return alloc::vec![c];
        }
    }
    list
}

/// Resolves the auto-select buffers (types 0x21/0x22) as [`kanso_nvdrv::request::Request`] documents:
/// inputs pair A\[i\] with X\[i\], outputs pair B\[i\] with C\[i\] (C from the receive list).
pub(crate) fn resolve_buffers(p: &ParsedHipc<'_>) -> (Vec<Buf>, Vec<Buf>, Shape) {
    let of = |k: BufferKind| -> Vec<(u64, u64)> {
        p.buffers.iter().filter(|b| b.kind == k).map(|b| (b.addr, b.size)).collect()
    };
    let x = of(BufferKind::Pointer);
    let a = of(BufferKind::Send);
    let b = of(BufferKind::Receive);
    let w = of(BufferKind::Exchange);
    let c = receive_list(p);
    let shape = Shape {
        x: x.len(),
        a: a.len(),
        b: b.len(),
        w: w.len(),
        c: c.len(),
        recv_mode: p.recv_list_mode,
        move_handles: p.move_handles.len(),
    };
    let ins = (0..a.len().max(x.len()))
        .map(|i| pick(buf(a.get(i).copied()), buf(x.get(i).copied())))
        .collect();
    let outs = (0..b.len().max(c.len()))
        .map(|i| pick(buf(b.get(i).copied()), buf(c.get(i).copied())))
        .collect();
    (ins, outs, shape)
}

/// Reads what the message `msg` asks.
pub(crate) fn classify(msg: &[u8]) -> Incoming<'_> {
    let Ok(p) = parse_hipc(msg) else {
        return Incoming::Bad("the HIPC header does not parse");
    };
    match p.msg_type {
        TYPE_CLOSE => Incoming::Close,
        TYPE_CONTROL | TYPE_CONTROL_CONTEXT => match parse_cmif_session(p.raw) {
            Ok(call) => Incoming::Control { cmd: call.command },
            Err(_) => Incoming::Bad("control message without SFCI"),
        },
        TYPE_REQUEST | TYPE_REQUEST_CONTEXT => {
            // Borrow from `msg`, not from `p`: the raw data is a slice of `msg`.
            let raw = &msg[p.raw_offset..p.raw_offset + p.raw.len()];
            let Ok(call) = parse_cmif_session(raw) else {
                return Incoming::Bad("request without SFCI (a domain message?)");
            };
            let (in_bufs, out_bufs, shape) = resolve_buffers(&p);
            Incoming::Request(Command {
                cmd: call.command,
                data: call.data,
                in_bufs,
                out_bufs,
                copy_handles: p.copy_handles.clone(),
                pid: p.pid,
                shape,
            })
        }
        t if t >= 16 => Incoming::Bad("TIPC message (nvdrv is a CMIF service)"),
        _ => Incoming::Bad("unknown HIPC message type"),
    }
}

/// Encodes a CMIF answer into `dst`. `None` when it does not fit (or has too many handles).
pub(crate) fn encode_reply(dst: &mut [u8], reply: &Reply) -> Option<usize> {
    encode_cmif_reply_into(
        dst,
        &HipcReply {
            result: reply.result,
            data: &reply.data,
            copy_handles: &reply.copy_handles,
            move_handles: &[],
            domain_objects: None,
        },
    )
    .ok()
}

/// Encodes a CMIF answer with `result`, `data` and the move handles `mv` into `dst`.
pub(crate) fn encode_plain(dst: &mut [u8], result: u32, data: &[u8], mv: &[u32]) -> Option<usize> {
    encode_cmif_reply_into(
        dst,
        &HipcReply { result, data, copy_handles: &[], move_handles: mv, domain_objects: None },
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanso_svc::hipc::{find_magic, first_answer_handle, read_u32_le, SFCI_MAGIC, TLS_MSG_SIZE};

    fn push(m: &mut Vec<u8>, w: u32) {
        m.extend_from_slice(&w.to_le_bytes());
    }

    /// X descriptor (pointer buffer) for `addr`/`size` with buffer index `idx`.
    fn x_desc(m: &mut Vec<u8>, addr: u64, size: u32, idx: u32) {
        let a = (idx & 0x3F) | (((addr >> 36) as u32 & 0x3F) << 6) | (((addr >> 32) as u32 & 0xF) << 12) | (size << 16);
        push(m, a);
        push(m, addr as u32);
    }

    /// A/B/W descriptor for `addr`/`size`.
    fn abw_desc(m: &mut Vec<u8>, addr: u64, size: u64) {
        push(m, size as u32);
        push(m, addr as u32);
        let hi = (((addr >> 36) as u32 & 0x3F_FFFF) << 2) | (((addr >> 32) as u32 & 0xF) << 28) | (((size >> 32) as u32 & 0xF) << 24);
        push(m, hi);
    }

    /// An Ioctl (cmd 1) like the SDK sends it: one in (X with data, A empty), one out (B empty, C in the
    /// receive list), args `fd` and `request`, type 4 with `recv_mode` 3 (one receive list entry).
    fn ioctl_msg(in_addr: u64, in_size: u32, out_addr: u64, out_size: u32) -> Vec<u8> {
        let mut m = Vec::new();
        // type 4, 1 X, 1 A, 1 B
        push(&mut m, 4 | (1 << 16) | (1 << 20) | (1 << 24));
        let data_words = 4 + 4 + 2 + 2; // padding, SFCI header, args (8 bytes), u16 out size + pad
        push(&mut m, data_words | (3 << 10));
        x_desc(&mut m, in_addr, in_size, 0);
        abw_desc(&mut m, 0, 0); // A
        abw_desc(&mut m, 0, 0); // B
        let data_start = m.len();
        while m.len() % 16 != 0 {
            m.push(0);
        }
        for w in [SFCI_MAGIC, 0, 1, 0, 3, 0xC018_0004] {
            push(&mut m, w);
        }
        push(&mut m, out_size); // u16 size table + pad
        m.resize(data_start + data_words as usize * 4, 0);
        // receive list: one C entry
        push(&mut m, out_addr as u32);
        push(&mut m, ((out_addr >> 32) as u32 & 0xFFFF) | (out_size << 16));
        m.resize(TLS_MSG_SIZE, 0);
        m
    }

    #[test]
    fn ioctl_buffers_resolve_to_x_input_and_c_output() {
        let m = ioctl_msg(0x7_1234_5000, 0x18, 0x7_2000_0000, 0x18);
        let Incoming::Request(c) = classify(&m) else {
            panic!("not a request");
        };
        assert_eq!(c.cmd, 1);
        assert_eq!(&c.data[..8], &[3, 0, 0, 0, 4, 0, 0x18, 0xC0]);
        assert_eq!(c.in_bufs, [Buf { addr: 0x7_1234_5000, size: 0x18 }]);
        assert_eq!(c.out_bufs, [Buf { addr: 0x7_2000_0000, size: 0x18 }]);
        assert!(!c.shape.unpaired());
        assert_eq!(c.pid, None);
    }

    #[test]
    fn mapped_buffers_win_when_they_have_a_size_and_empty_pairs_stay_empty() {
        let mut m = Vec::new();
        push(&mut m, 4 | (1 << 16) | (1 << 20) | (1 << 24));
        push(&mut m, 8 | (3 << 10));
        x_desc(&mut m, 0, 0, 0);
        abw_desc(&mut m, 0x8000_0000, 0x10000); // A with data
        abw_desc(&mut m, 0, 0); // B empty
        while m.len() % 16 != 0 {
            m.push(0);
        }
        for w in [SFCI_MAGIC, 0, 3, 0] {
            push(&mut m, w);
        }
        m.resize(TLS_MSG_SIZE, 0);
        let Incoming::Request(c) = classify(&m) else {
            panic!("not a request");
        };
        assert_eq!(c.in_bufs, [Buf { addr: 0x8000_0000, size: 0x10000 }]);
        // B and the one receive list entry (C) have no size: the output is the empty B buffer.
        assert_eq!(c.out_bufs, [Buf { addr: 0, size: 0 }]);
        assert_eq!((c.shape.c, c.shape.recv_mode), (1, 3));
        assert!(!c.shape.unpaired());
    }

    #[test]
    fn close_control_and_bad_messages_are_told_apart() {
        let mut close = [0u8; TLS_MSG_SIZE];
        close[0] = 2;
        assert_eq!(classify(&close), Incoming::Close);

        let mut ctl = [0u8; TLS_MSG_SIZE];
        ctl[0] = 5;
        ctl[4] = 8;
        ctl[16..20].copy_from_slice(&SFCI_MAGIC.to_le_bytes());
        ctl[24] = 3;
        assert_eq!(classify(&ctl), Incoming::Control { cmd: 3 });

        let mut tipc = [0u8; TLS_MSG_SIZE];
        tipc[0] = 17;
        assert!(matches!(classify(&tipc), Incoming::Bad(_)));
    }

    #[test]
    fn reply_has_copy_handles_result_and_data() {
        let mut out = [0u8; TLS_MSG_SIZE];
        let r = Reply { result: 0, data: alloc::vec![9, 0, 0, 0, 7, 0, 0, 0], copy_handles: alloc::vec![0x1234] };
        let n = encode_reply(&mut out, &r).unwrap();
        assert!(n <= TLS_MSG_SIZE);
        assert_eq!(first_answer_handle(&out), 0x1234);
        let o = find_magic(&out, *b"SFCO").unwrap();
        assert_eq!(read_u32_le(&out, o + 8), Some(0));
        assert_eq!(read_u32_le(&out, o + 16), Some(9));
        assert_eq!(read_u32_le(&out, o + 20), Some(7));

        let big = Reply { result: 0, data: alloc::vec![0; 0x200], copy_handles: alloc::vec![] };
        assert_eq!(encode_reply(&mut out, &big), None);

        encode_plain(&mut out, 0, &[], &[0x4000_0009]).unwrap();
        assert_eq!(first_answer_handle(&out), 0x4000_0009);
    }
}
