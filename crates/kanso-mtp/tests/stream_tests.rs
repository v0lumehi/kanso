mod common;

use common::MockTransport;
use kanso_mtp::{
    AlignedBuf, CommandRequest, ContainerHeader, ContainerType, DATASET_CAP, DMA_ALIGN,
    DataContainer, DatasetBuf, LEN_UNKNOWN_32, LEN_UNKNOWN_64, MtpConfig, MtpError, MtpResponder,
    MtpStatus, Opcode, TransportError, fmt_date_with_offset, fmt_size, recv_dataset, rx_stream,
    tx_stream,
};
use std::sync::atomic::Ordering;

#[test]
fn aligned_buf_and_responder_config_validation() {
    assert!(AlignedBuf::try_new_zeroed(0).is_none());
    let buf = AlignedBuf::try_new_zeroed(8192).expect("alloc");
    assert_eq!(buf.len(), 8192);
    assert!(!buf.is_empty());
    assert_eq!(buf.as_ptr() as usize % DMA_ALIGN, 0);
    assert!(buf.iter().all(|&b| b == 0));

    let status = MtpStatus::new();
    let bad_small = MtpConfig { buf_size: 1024, ..MtpConfig::default() };
    assert!(matches!(MtpResponder::try_new(bad_small, &status), Err(MtpError::InvalidConfig)));

    let bad_align = MtpConfig { buf_size: 4097, ..MtpConfig::default() };
    assert!(matches!(MtpResponder::try_new(bad_align, &status), Err(MtpError::InvalidConfig)));

    let bad_root = MtpConfig { root_path: String::new(), buf_size: 4096, ..MtpConfig::default() };
    assert!(matches!(MtpResponder::try_new(bad_root, &status), Err(MtpError::InvalidConfig)));
}

#[test]
fn tx_stream_zlp_and_non_zlp() {
    let status = MtpStatus::new();
    let mut b0 = AlignedBuf::try_new_zeroed(4096).expect("b0");
    let mut b1 = AlignedBuf::try_new_zeroed(4096).expect("b1");
    let rq = CommandRequest::new(Opcode::GetObject as u16, 10, &[1]).expect("rq");

    // 500 bytes payload + 12 header = 512 bytes (exact mps multiple) -> trailing ZLP.
    let mut tp = MockTransport { mps: 512, ..MockTransport::default() };
    let payload = vec![0xABu8; 500];
    let mut off = 0usize;
    let res = tx_stream(
        &mut tp,
        &status,
        &mut b0,
        &mut b1,
        &rq,
        payload.len() as u64,
        |dst| {
            dst.copy_from_slice(&payload[off..off + dst.len()]);
            off += dst.len();
            true
        },
        true,
    )
    .expect("tx");
    assert!(!res.src_failed);
    assert_eq!(tp.tx_writes.len(), 2);
    assert_eq!(tp.tx_writes[0].len(), 512);
    assert_eq!(tp.tx_writes[1].len(), 0); // ZLP
    assert_eq!(status.snapshot().done, 500);

    // 501 bytes payload + 12 header = 513 bytes -> no ZLP.
    let mut tp2 = MockTransport { mps: 512, ..MockTransport::default() };
    let payload2 = vec![0xCDu8; 501];
    let mut off2 = 0usize;
    let res2 = tx_stream(
        &mut tp2,
        &status,
        &mut b0,
        &mut b1,
        &rq,
        payload2.len() as u64,
        |dst| {
            dst.copy_from_slice(&payload2[off2..off2 + dst.len()]);
            off2 += dst.len();
            true
        },
        false,
    )
    .expect("tx2");
    assert!(!res2.src_failed);
    assert_eq!(tp2.tx_writes.len(), 1);
    assert_eq!(tp2.tx_writes[0].len(), 513);
}

#[test]
fn tx_stream_ping_pong_zero_pad_and_4gb_sentinel() {
    let status = MtpStatus::new();
    let mut b0 = AlignedBuf::try_new_zeroed(4096).expect("b0");
    let mut b1 = AlignedBuf::try_new_zeroed(4096).expect("b1");
    let rq = CommandRequest::new(Opcode::GetObject as u16, 77, &[1]).expect("rq");

    // 10,000 bytes across 3 ping-pong buffers; source fails on 2nd call -> zero-pads rest.
    let mut tp = MockTransport::default();
    let mut call = 0usize;
    let res = tx_stream(
        &mut tp,
        &status,
        &mut b0,
        &mut b1,
        &rq,
        10_000,
        |dst| {
            call += 1;
            if call >= 2 {
                return false;
            }
            dst.fill(0x5A);
            true
        },
        false,
    )
    .expect("tx");
    assert!(res.src_failed);
    let combined: Vec<u8> = tp.tx_writes.iter().flatten().copied().collect();
    assert_eq!(combined.len(), 12 + 10_000);
    let hdr = ContainerHeader::parse(&combined).expect("hdr");
    assert_eq!(hdr.length, 10_012);
    assert!(combined[12..4096].iter().all(|&b| b == 0x5A));
    assert!(combined[4096..].iter().all(|&b| b == 0));

    // >= 4 GiB payload writes 0xFFFFFFFF length sentinel and honors stop_requested mid-stream.
    let mut tp_4g = MockTransport {
        stop_after_writes: Some(1),
        ..MockTransport::default()
    };
    let err = tx_stream(
        &mut tp_4g,
        &status,
        &mut b0,
        &mut b1,
        &rq,
        0x1_0000_0000,
        |dst| {
            dst.fill(1);
            true
        },
        false,
    )
    .expect_err("should stop");
    assert_eq!(err, TransportError::Stopped);
    assert_eq!(tp_4g.reset_halt_calls, 1);
    let hdr_4g = ContainerHeader::parse(&tp_4g.tx_writes[0]).expect("hdr 4g");
    assert_eq!(hdr_4g.length, LEN_UNKNOWN_32);
    assert_eq!(hdr_4g.payload_len(), None);
}

#[test]
fn rx_stream_zlp_split_header_and_len_unknown() {
    let status = MtpStatus::new();
    let mut b0 = AlignedBuf::try_new_zeroed(4096).expect("b0");
    let mut b1 = AlignedBuf::try_new_zeroed(4096).expect("b1");

    // 1. Stray leading ZLP + split header (8 bytes on mps=8 + 4-byte header tail) with LEN_UNKNOWN terminated by short pkt.
    let mut tp = MockTransport { mps: 8, ..MockTransport::default() };
    let mut hdr = [0u8; 12];
    DataContainer::header(Opcode::SendObject as u16, 2, None)
        .encode(&mut hdr)
        .expect("hdr");
    tp.push_rx(vec![]); // stray ZLP
    tp.push_rx(hdr[..8].to_vec()); // full mps packet -> continues
    tp.push_rx(hdr[8..12].to_vec()); // header_only == true (4 == 4), short_pkt == true -> must NOT terminate!
    tp.push_rx(vec![0x11; 512]); // short vs buf_sz 4096 -> terminates
    let mut received = Vec::new();
    let mut sink = |chunk: &[u8]| -> bool {
        received.extend_from_slice(chunk);
        true
    };
    let res = rx_stream(&mut tp, &status, &mut b0, &mut b1, LEN_UNKNOWN_64, Some(&mut sink), true)
        .expect("rx");
    assert!(res.complete);
    assert!(!res.sink_failed);
    assert_eq!(res.got, 512);
    assert_eq!(received, vec![0x11; 512]);

    // 1b. Premature short packet (< 12 bytes on mps=512) terminates with complete = false.
    let mut tp_short = MockTransport { mps: 512, ..MockTransport::default() };
    tp_short.push_rx(hdr[..5].to_vec());
    let res_short = rx_stream(&mut tp_short, &status, &mut b0, &mut b1, LEN_UNKNOWN_64, None, false)
        .expect("rx short");
    assert!(!res_short.complete);

    // 2. Header-only packet of exact mps=512 (wait: 12 bytes < 512) followed by ZLP -> 0-byte payload!
    let mut tp2 = MockTransport { mps: 512, ..MockTransport::default() };
    tp2.push_rx(hdr.to_vec());
    tp2.push_rx(vec![]); // terminating ZLP after header_only
    let mut empty = Vec::new();
    let mut sink2 = |c: &[u8]| {
        empty.extend_from_slice(c);
        true
    };
    let res2 = rx_stream(&mut tp2, &status, &mut b0, &mut b1, LEN_UNKNOWN_64, Some(&mut sink2), false)
        .expect("rx2");
    assert!(res2.complete);
    assert_eq!(res2.got, 0);
    assert!(empty.is_empty());
}

#[test]
fn rx_stream_validation_excess_clamp_disk_full_drain_and_cap() {
    let status = MtpStatus::new();
    let mut b0 = AlignedBuf::try_new_zeroed(4096).expect("b0");
    let mut b1 = AlignedBuf::try_new_zeroed(4096).expect("b1");

    // Non-CT_DATA container -> TransportError::Io
    let mut tp_bad = MockTransport::default();
    let cmd = CommandRequest::new(Opcode::OpenSession as u16, 1, &[1]).expect("cmd");
    tp_bad.push_rx(cmd.to_vec());
    assert!(matches!(
        rx_stream(&mut tp_bad, &status, &mut b0, &mut b1, LEN_UNKNOWN_64, None, false),
        Err(TransportError::Io(_))
    ));

    // len < 12 -> TransportError::Io
    let mut tp_small = MockTransport::default();
    let mut bad_hdr = [0u8; 12];
    bad_hdr[0..4].copy_from_slice(&8u32.to_le_bytes());
    bad_hdr[4..6].copy_from_slice(&(ContainerType::Data as u16).to_le_bytes());
    tp_small.push_rx(bad_hdr.to_vec());
    assert!(matches!(
        rx_stream(&mut tp_small, &status, &mut b0, &mut b1, LEN_UNKNOWN_64, None, false),
        Err(TransportError::Io(_))
    ));

    // Excess payload bytes clamped to expected, AND sink failure still drains all remaining chunks.
    let mut tp_drain = MockTransport::default();
    let mut hdr = [0u8; 12];
    DataContainer::header(Opcode::SendObject as u16, 3, Some(5000))
        .encode(&mut hdr)
        .expect("hdr");
    let mut first = hdr.to_vec();
    first.extend_from_slice(&vec![1u8; 4084]); // 4096 total
    tp_drain.push_rx(first);
    tp_drain.push_rx(vec![2u8; 1500]); // 4084 + 1500 = 5584 > 5000 -> clamped to 916
    let mut calls = 0usize;
    let mut sink_fail = |_: &[u8]| -> bool {
        calls += 1;
        false // fail immediately on first chunk
    };
    let res = rx_stream(&mut tp_drain, &status, &mut b0, &mut b1, 5000, Some(&mut sink_fail), false)
        .expect("drain");
    assert!(res.complete);
    assert!(res.sink_failed);
    assert_eq!(res.got, 5000);
    assert_eq!(calls, 1);
    assert!(tp_drain.rx_queue.is_empty(), "host payload must be completely drained");

    // recv_dataset caps at DATASET_CAP while draining.
    let mut tp_cap = MockTransport::default();
    let mut hdr_big = [0u8; 12];
    let over = (DATASET_CAP as u64) + 16;
    DataContainer::header(Opcode::SendObjectInfo as u16, 4, Some(over))
        .encode(&mut hdr_big)
        .expect("hdr");
    let mut pkt0 = hdr_big.to_vec();
    pkt0.extend(std::iter::repeat_n(0xAA, 4084));
    tp_cap.push_rx(pkt0);
    let mut rem = (over as usize) - 4084;
    while rem > 0 {
        let take = rem.min(4096);
        tp_cap.push_rx(vec![0xBB; take]);
        rem -= take;
    }
    let mut db = DatasetBuf::new();
    let ok = recv_dataset(&mut tp_cap, &status, &mut b0, &mut b1, &mut db).expect("recv");
    assert!(!ok);
    assert!(tp_cap.rx_queue.is_empty());

    // Stop flag during multi-chunk rx_stream.
    let mut tp_stop = MockTransport::default();
    let stop_handle = tp_stop.stopped.clone();
    tp_stop.push_rx(first_chunk_for_stop());
    tp_stop.push_rx(vec![0u8; 4096]);
    let mut set_stop = |_: &[u8]| -> bool {
        stop_handle.store(true, Ordering::Relaxed);
        true
    };
    let err = rx_stream(
        &mut tp_stop,
        &status,
        &mut b0,
        &mut b1,
        8000,
        Some(&mut set_stop),
        false,
    )
    .expect_err("stop");
    assert_eq!(err, TransportError::Stopped);
    assert_eq!(tp_stop.reset_halt_calls, 1);
}

fn first_chunk_for_stop() -> Vec<u8> {
    let mut hdr = [0u8; 12];
    DataContainer::header(Opcode::SendObject as u16, 9, Some(8000))
        .encode(&mut hdr)
        .expect("hdr");
    let mut v = hdr.to_vec();
    v.extend(std::iter::repeat_n(7, 4084));
    v
}

#[test]
fn formatting_date_and_size() {
    assert_eq!(fmt_date_with_offset(0, 0), "");
    assert_eq!(fmt_date_with_offset(-5, 0), "");
    assert_eq!(fmt_date_with_offset(1, 0), "19700101T000001");
    // 2000-02-29T12:34:56Z (leap year divisible by 400) = 951827696
    assert_eq!(fmt_date_with_offset(951_827_696, 0), "20000229T123456");
    // +2 hours offset
    assert_eq!(fmt_date_with_offset(951_827_696, 7200), "20000229T143456");
    // 2026-12-06T23:00:00Z = 1796598000
    assert_eq!(fmt_date_with_offset(1_796_598_000, 0), "20261206T230000");

    assert_eq!(fmt_size(512), "512 B");
    assert_eq!(fmt_size(1536), "1.5 KiB");
    assert_eq!(fmt_size(5 * (1 << 20)), "5.0 MiB");
    assert_eq!(fmt_size(3 * (1 << 30) + (1 << 29)), "3.50 GiB");
}
