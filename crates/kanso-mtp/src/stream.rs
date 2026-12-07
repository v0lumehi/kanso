//! Double-buffered MTP USB bulk Data-phase streaming (`tx_stream` / `rx_stream`).

use crate::dataset::DatasetBuf;
use crate::packet::{
    CONTAINER_HEADER_SIZE, CommandRequest, ContainerType, DATASET_CAP, DataContainer,
    LEN_UNKNOWN_32, LEN_UNKNOWN_64, XFER_TIMEOUT_MS,
};
use crate::status::MtpStatus;
use crate::traits::{MtpTransport, TransportError};

/// Outcome of [`tx_stream`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TxResult {
    /// `true` if the source read failed mid-stream and remaining bytes were zero-padded.
    pub src_failed: bool,
}

/// Outcome of [`rx_stream`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RxResult {
    /// Total payload bytes received (excluding the 12-byte Data container header).
    pub got: u64,
    /// `true` if the full expected payload (or short-packet end for `LEN_UNKNOWN`) arrived.
    pub complete: bool,
    /// `true` if the sink returned an error (the rest of the payload was still drained).
    pub sink_failed: bool,
}

#[inline]
const fn round_up(v: usize, align: usize) -> usize {
    if align <= 1 {
        return v;
    }
    let rem = v % align;
    if rem == 0 {
        v
    } else {
        v.saturating_add(align - rem)
    }
}

/// Streams a device-to-host Data container of `payload` bytes using `buf0`/`buf1` ping-ponging.
///
/// If `src` fails midway, remaining payload bytes are zero-padded so the USB pipe stays
/// synchronized and `TxResult::src_failed` is set. Emits a trailing zero-length packet
/// whenever `(12 + payload) % max_packet_size == 0`.
#[allow(clippy::too_many_arguments)]
pub fn tx_stream<T: MtpTransport>(
    tp: &mut T,
    status: &MtpStatus,
    buf0: &mut [u8],
    buf1: &mut [u8],
    rq: &CommandRequest,
    payload: u64,
    mut src: impl FnMut(&mut [u8]) -> bool,
    track: bool,
) -> Result<TxResult, TransportError> {
    let buf_sz = buf0.len().min(buf1.len());
    if buf_sz < CONTAINER_HEADER_SIZE {
        return Err(TransportError::Io(0));
    }

    let total = (CONTAINER_HEADER_SIZE as u64).saturating_add(payload);
    let mut remaining = payload;
    let mut sent = 0u64;
    let mut first = true;
    let mut inflight = false;
    let mut cur = 0usize;
    let mut src_failed = false;

    while first || remaining > 0 {
        let b: &mut [u8] = if cur == 0 { buf0 } else { buf1 };
        let mut off = 0usize;
        if first {
            let hdr = DataContainer::header(rq.code, rq.transaction_id, Some(payload));
            if hdr.encode(&mut b[..CONTAINER_HEADER_SIZE]).is_err() {
                return Err(TransportError::Io(0));
            }
            off = CONTAINER_HEADER_SIZE;
            first = false;
        }

        let want = remaining.min((buf_sz - off) as u64) as usize;
        if want > 0 && (src_failed || !src(&mut b[off..off + want])) {
            src_failed = true;
            b[off..off + want].fill(0);
        }
        remaining -= want as u64;
        off += want;

        if inflight {
            tp.write_end(XFER_TIMEOUT_MS)?;
        }
        tp.write_begin(&b[..off])?;
        inflight = true;
        sent += want as u64;
        if track {
            status.xfer_progress(sent);
        }
        cur ^= 1;

        if tp.is_stopped() && remaining > 0 {
            tp.reset_halt();
            return Err(TransportError::Stopped);
        }
    }

    if inflight {
        tp.write_end(XFER_TIMEOUT_MS)?;
    }

    let mps = tp.max_packet_size().max(1) as u64;
    if total.is_multiple_of(mps) {
        tp.write(&buf0[..0], XFER_TIMEOUT_MS)?;
    }

    Ok(TxResult { src_failed })
}

/// Sink callback invoked with received payload chunks during [`rx_stream`].
pub type RxSink<'a> = &'a mut dyn FnMut(&[u8]) -> bool;

/// Receives one host-to-device Data container using `buf0`/`buf1` ping-ponging.
///
/// Handles stray leading ZLPs, split 12-byte headers, `0xFFFFFFFF` (`LEN_UNKNOWN`)
/// short-packet termination (excluding header-only packets), excess-byte clamping,
/// and keeps draining the entire host payload even if `sink` fails.
pub fn rx_stream<T: MtpTransport>(
    tp: &mut T,
    status: &MtpStatus,
    buf0: &mut [u8],
    buf1: &mut [u8],
    hint: u64,
    mut sink: Option<RxSink<'_>>,
    track: bool,
) -> Result<RxResult, TransportError> {
    let buf_sz = buf0.len().min(buf1.len());
    let mps = tp.max_packet_size().max(1) as usize;
    if buf_sz < CONTAINER_HEADER_SIZE {
        return Err(TransportError::Io(0));
    }

    let mut hdr = [0u8; CONTAINER_HEADER_SIZE];
    let mut hdr_have = 0usize;
    let mut expected = LEN_UNKNOWN_64;
    let mut cur = 0usize;
    let mut res = RxResult::default();

    let mut post = if hint != LEN_UNKNOWN_64 && hint.saturating_add(12) < buf_sz as u64 {
        round_up((hint as usize) + CONTAINER_HEADER_SIZE, mps).clamp(1, buf_sz)
    } else if hint != LEN_UNKNOWN_64 {
        buf_sz
    } else {
        mps.clamp(1, buf_sz)
    };

    tp.read_begin(&mut buf0[..post])?;

    loop {
        let n = tp.read_end(XFER_TIMEOUT_MS)?.min(post);
        let short_pkt = n < post;
        let mut pos = 0usize;
        let mut header_only = false;

        if hdr_have < CONTAINER_HEADER_SIZE {
            if n == 0 && hdr_have == 0 {
                let b = if cur == 0 {
                    &mut buf0[..post]
                } else {
                    &mut buf1[..post]
                };
                tp.read_begin(b)?;
                continue;
            }
            let take = (CONTAINER_HEADER_SIZE - hdr_have).min(n);
            {
                let b = if cur == 0 { &buf0[..n] } else { &buf1[..n] };
                hdr[hdr_have..hdr_have + take].copy_from_slice(&b[..take]);
            }
            hdr_have += take;
            pos = take;

            if hdr_have == CONTAINER_HEADER_SIZE {
                let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
                let ctype = u16::from_le_bytes([hdr[4], hdr[5]]);
                if ctype != ContainerType::Data as u16 {
                    return Err(TransportError::Io(0));
                }
                if len != LEN_UNKNOWN_32 {
                    if len < CONTAINER_HEADER_SIZE as u32 {
                        return Err(TransportError::Io(0));
                    }
                    expected = (len - CONTAINER_HEADER_SIZE as u32) as u64;
                }
                header_only = pos == n;
            }
        }

        let mut pay = n - pos;
        if expected != LEN_UNKNOWN_64 && res.got.saturating_add(pay as u64) > expected {
            pay = (expected - res.got) as usize;
        }

        let done = if hdr_have < CONTAINER_HEADER_SIZE {
            short_pkt
        } else if expected != LEN_UNKNOWN_64 && res.got.saturating_add(pay as u64) >= expected {
            true
        } else {
            short_pkt && !header_only
        };

        if !done {
            let mut next = buf_sz;
            if expected != LEN_UNKNOWN_64 {
                let rem = expected - (res.got + pay as u64);
                if rem < next as u64 {
                    next = round_up(rem as usize, mps).clamp(1, buf_sz);
                }
            }
            let next_buf = if cur == 0 {
                &mut buf1[..next]
            } else {
                &mut buf0[..next]
            };
            tp.read_begin(next_buf)?;
            post = next;
        }

        if pay > 0 && !res.sink_failed {
            if let Some(ref mut sink_fn) = sink {
                let b = if cur == 0 {
                    &buf0[pos..pos + pay]
                } else {
                    &buf1[pos..pos + pay]
                };
                if !sink_fn(b) {
                    res.sink_failed = true;
                }
            }
        }
        res.got += pay as u64;
        if track {
            status.xfer_progress(res.got);
        }

        if done {
            res.complete =
                hdr_have == CONTAINER_HEADER_SIZE && (expected == LEN_UNKNOWN_64 || res.got == expected);
            return Ok(res);
        }

        cur ^= 1;
        if tp.is_stopped() {
            tp.reset_halt();
            return Err(TransportError::Stopped);
        }
    }
}

/// Streams `data` to the host as a Data container.
pub fn send_dataset<T: MtpTransport>(
    tp: &mut T,
    status: &MtpStatus,
    buf0: &mut [u8],
    buf1: &mut [u8],
    rq: &CommandRequest,
    data: &[u8],
) -> Result<(), TransportError> {
    let mut off = 0usize;
    let _ = tx_stream(
        tp,
        status,
        buf0,
        buf1,
        rq,
        data.len() as u64,
        |dst| {
            let end = off + dst.len();
            if end > data.len() {
                return false;
            }
            dst.copy_from_slice(&data[off..end]);
            off = end;
            true
        },
        false,
    )?;
    Ok(())
}

/// Receives a host dataset into `db` (capped at [`DATASET_CAP`]).
///
/// Returns `Ok(true)` if the transfer completed within [`DATASET_CAP`], or `Ok(false)`
/// if truncated or oversized.
pub fn recv_dataset<T: MtpTransport>(
    tp: &mut T,
    status: &MtpStatus,
    buf0: &mut [u8],
    buf1: &mut [u8],
    db: &mut DatasetBuf,
) -> Result<bool, TransportError> {
    db.clear();
    let mut sink = |chunk: &[u8]| -> bool {
        if db.len().saturating_add(chunk.len()) > DATASET_CAP {
            return false;
        }
        db.write_bytes(chunk);
        true
    };
    let res = rx_stream(tp, status, buf0, buf1, LEN_UNKNOWN_64, Some(&mut sink), false)?;
    Ok(res.complete && !res.sink_failed)
}

/// Drains and discards a host-to-device Data phase without touching storage.
pub fn drain_data<T: MtpTransport>(
    tp: &mut T,
    status: &MtpStatus,
    buf0: &mut [u8],
    buf1: &mut [u8],
) -> Result<(), TransportError> {
    let _ = rx_stream(tp, status, buf0, buf1, LEN_UNKNOWN_64, None, false)?;
    Ok(())
}
