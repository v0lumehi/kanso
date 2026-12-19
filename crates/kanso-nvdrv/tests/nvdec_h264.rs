//! H.264 through the engine: the registers and buffers that a game sets, what the decoder gets for them,
//! and where the picture goes.

mod nvdec_common;

use kanso_nvdrv::nvdec::h264::{access_unit, write_pps, write_sps};
use kanso_nvdrv::nvdec::picinfo::H264PicInfo;
use kanso_nvdrv::nvdec::regs;
use kanso_nvdrv::video::{Codec, DecodeError, DecodedFrame};
use nvdec_common::Rig;

const PIC_INFO_AT: u64 = 0x10_0000;
const BITSTREAM_AT: u64 = 0x20_0000;
const OFFSETS_AT: u64 = 0x30_0000;

/// SPS of a 1280x720 stream. The bits, by hand (ITU-T H.264 7.3.2.1):
/// profile 100, no constraint flags, level 41: `64 00 29`; then
/// `1` sps id 0, `010` chroma 4:2:0, `1` `1` bit depths 8, `0` no bypass, `0` no scaling matrix,
/// `1` log2_max_frame_num 4, `1` poc type 0, `011` log2_max_poc_lsb 6, `00101` 4 reference frames,
/// `0` no gaps, `0000001010000` 80 macroblocks wide, `00000101101` 45 high, `1` frames only, `1` direct
/// 8x8, `0` no cropping, `1` VUI; VUI: 8 flags `0`, `1` restriction, `1` vectors over the edge, `1` `1`
/// no limits, `000010000` `0001100` (mv lengths 15, 11), `00101` reorder up to 4 frames (CABAC / direct 8x8),
/// `00101` 4 frames kept; `1` stop.
const SPS_720P: [u8; 19] =
    [0, 0, 0, 1, 0x67, 0x64, 0x00, 0x29, 0xAC, 0xD9, 0x40, 0x50, 0x05, 0xBA, 0x01, 0xE1, 0x01, 0x85, 0x2C];

/// PPS for it (7.3.2.2): `1` pps id 0, `1` sps id 0, `1` CABAC, `0` no poc in slices, `1` one slice group,
/// `1` `1` one reference per list, `0` `00` no weights, `1` `1` `1` qp 26, qs 26, chroma offset 0, `1`
/// deblocking control, `0` `0`, then `1` 8x8 transform, `0` no scaling matrix, `1` second chroma offset 0,
/// `1` stop.
const PPS_CABAC_8X8: [u8; 8] = [0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0xB0];

/// An IDR slice that begins with `first_mb_in_slice` 0, `slice_type` 7 and `pic_parameter_set_id` 0.
const SLICE: [u8; 5] = [0x65, 0x88, 0x80, 0x12, 0x34];

fn info_720p() -> H264PicInfo {
    H264PicInfo {
        width_mbs: 80,
        height_mbs: 45,
        log2_max_pic_order_cnt_lsb_minus4: 2,
        direct_8x8_inference: true,
        entropy_coding_mode: true,
        deblocking_filter_control_present: true,
        transform_8x8_mode: true,
        ..H264PicInfo::default()
    }
}

#[test]
fn sps_and_pps_have_the_hand_checked_bytes() {
    let mut sps = Vec::new();
    write_sps(&info_720p(), &mut sps).unwrap();
    assert_eq!(sps, SPS_720P);
    let mut pps = Vec::new();
    write_pps(&info_720p(), 0, &mut pps);
    assert_eq!(pps, PPS_CABAC_8X8);
}

#[test]
fn sizes_out_of_range_are_refused() {
    for (width_mbs, height_mbs) in [(0, 45), (80, 0), (100_000, 45)] {
        let info = H264PicInfo { width_mbs, height_mbs, ..info_720p() };
        assert!(write_sps(&info, &mut Vec::new()).is_err());
        assert!(access_unit(&info, &SLICE, &[]).is_err());
    }
}

/// The access unit is SPS, PPS and the slices, each with a start code, whichever form the game used.
#[test]
fn access_unit_is_annex_b_for_each_form_of_the_bitstream() {
    let info = info_720p();
    let expected: Vec<u8> = [&SPS_720P[..], &PPS_CABAC_8X8, &[0, 0, 0, 1], &SLICE, &[0, 0, 0, 1], &SLICE].concat();

    // Two slices without start codes, split by the offsets.
    let plain = [SLICE, SLICE].concat();
    assert_eq!(access_unit(&info, &plain, &[0, 5]).unwrap(), expected);
    // Four byte and three byte start codes.
    let long = [&[0, 0, 0, 1][..], &SLICE, &[0, 0, 0, 1], &SLICE].concat();
    assert_eq!(access_unit(&info, &long, &[]).unwrap(), expected);
    let short = [&[0, 0, 1][..], &SLICE, &[0, 0, 1], &SLICE].concat();
    let got = access_unit(&info, &short, &[]).unwrap();
    assert_eq!(got, expected);
    // 3-byte start code with Switch 1 NvMM trailing End-of-Stream / End-of-Sequence terminators (types 10 & 11).
    let nvmm = [&[0, 0, 1][..], &SLICE, &[0, 0, 0, 1, 0x0b, 0, 0, 0, 0, 0, 0, 1, 0x0a, 0, 0, 0, 0]].concat();
    assert_eq!(
        access_unit(&info, &nvmm, &[]).unwrap(),
        [&SPS_720P[..], &PPS_CABAC_8X8, &[0, 0, 0, 1], &SLICE].concat()
    );
    // Length prefixes of four bytes.
    let avcc = [&[0, 0, 0, 5][..], &SLICE, &[0, 0, 0, 5], &SLICE].concat();
    assert_eq!(access_unit(&info, &avcc, &[]).unwrap(), expected);
}

fn rig_with_picture(info: &H264PicInfo, bitstream: &[u8]) -> Rig {
    let mut rig = Rig::default();
    rig.write(regs::SET_APPLICATION_ID, 3);
    for index in 0..17 {
        rig.luma(index, 0x1000_0000 + u64::from(index) * 0x10_0000);
    }
    let info = H264PicInfo { stream_len: bitstream.len() as u32, ..info.clone() };
    rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, info.encode());
    rig.buffer(regs::SET_IN_BUF_BASE_OFFSET, BITSTREAM_AT, bitstream.to_vec());
    rig
}

#[test]
fn execute_gives_the_decoder_the_access_unit_and_stores_the_picture() {
    let info = H264PicInfo { output_index: 5, slice_count: 2, ..info_720p() };
    let mut rig = rig_with_picture(&info, &[SLICE, SLICE].concat());
    rig.host.buffers.insert(OFFSETS_AT, [0u32, 5].iter().flat_map(|o| o.to_le_bytes()).collect());
    rig.write(regs::SET_SLICE_OFFSETS_BUF_OFFSET, (OFFSETS_AT >> 8) as u32);
    rig.host.decoder = Box::new(|_, _| Ok(Some(DecodedFrame { width: 1280, height: 720, ..DecodedFrame::default() })));
    assert!(rig.host.decoded.is_empty(), "nothing is decoded before Execute");
    rig.execute();

    let expected: Vec<u8> = [&SPS_720P[..], &PPS_CABAC_8X8, &[0, 0, 0, 1], &SLICE, &[0, 0, 0, 1], &SLICE].concat();
    assert_eq!(rig.host.decoded, [(Codec::H264, expected)]);
    // The picture is the content of the surface whose luma register has the index of the picture info.
    assert_eq!(rig.frames.len(), 1);
    assert_eq!(rig.frames.get(0x1050_0000).map(|f| (f.width, f.height)), Some((1280, 720)));
    assert!(rig.host.logs.is_empty() && rig.host.dumps.is_empty(), "silent without the trace");
}

#[test]
fn trace_dumps_the_frame_and_logs_one_line() {
    let info = H264PicInfo { output_index: 2, frame_num: 9, ..info_720p() };
    let bitstream = [&[0, 0, 0, 1][..], &SLICE].concat();
    let mut rig = rig_with_picture(&info, &bitstream);
    rig.host.trace = true;
    rig.execute();
    rig.execute();

    let unit = [&SPS_720P[..], &PPS_CABAC_8X8, &bitstream].concat();
    assert_eq!(rig.host.dump("nvdec_0_h264.bin"), Some(&unit[..]));
    assert_eq!(rig.host.dump("nvdec_0_picinfo.bin").map(<[u8]>::len), Some(0x300));
    assert!(rig.host.dump("nvdec_1_h264.bin").is_some());
    assert_eq!(rig.host.logs.len(), 2, "{:?}", rig.host.logs);
    let line = &rig.host.logs[0];
    for part in ["frame 0", "h264 1280x720", &format!("{} bytes", unit.len()), "frame_num 9", "picture 2", "16x16"] {
        assert!(line.contains(part), "{part:?} is not in {line:?}");
    }
}

#[test]
fn failures_are_logged_a_few_times_only() {
    // No picture info buffer.
    let mut rig = Rig::default();
    rig.write(regs::SET_APPLICATION_ID, 3);
    for _ in 0..20 {
        rig.execute();
    }
    assert_eq!(rig.host.logs.len(), 4, "{:?}", rig.host.logs);
    assert!(rig.host.logs[0].contains("picture info"));
    assert!(rig.host.decoded.is_empty());

    // A decoder that refuses: another kind of failure, with its own count.
    let mut rig = rig_with_picture(&info_720p(), &SLICE);
    rig.host.decoder = Box::new(|_, _| Err(DecodeError::Failed(-22)));
    for _ in 0..20 {
        rig.execute();
    }
    assert_eq!(rig.host.logs.len(), 4, "{:?}", rig.host.logs);
    assert!(rig.frames.is_empty());

    // A decoder that has no picture yet is not a failure.
    let mut rig = rig_with_picture(&info_720p(), &SLICE);
    rig.host.decoder = Box::new(|_, _| Ok(None));
    rig.execute();
    assert!(rig.host.logs.is_empty() && rig.frames.is_empty());
}

/// Values that a broken game could set must not stop the engine.
#[test]
fn bad_values_do_not_panic() {
    // A stream length beyond the buffer, an output picture without register, a register out of range.
    let mut rig = rig_with_picture(&H264PicInfo { output_index: 127, ..info_720p() }, &SLICE);
    rig.execute();
    assert!(rig.frames.is_empty());
    let mut info = info_720p().encode();
    info[0x48..0x4C].copy_from_slice(&u32::MAX.to_le_bytes());
    rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, info);
    rig.execute();
    rig.buffer(regs::SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_AT, vec![0xFF; 0x300]);
    rig.execute();
    rig.write(0xFFFF_FFFF, 1);
    rig.write(regs::SET_DRV_PIC_SETUP_OFFSET, 0xFFFF_FFFF);
    rig.execute();
    assert!(rig.frames.is_empty());
}

#[test]
fn sps_and_pps_clamp_high_ref_counts_to_four() {
    let info = H264PicInfo {
        width_mbs: 80,
        height_mbs: 45,
        pic_order_cnt_type: 2,
        direct_8x8_inference: true,
        num_ref_idx_l0_active_minus1: 8,
        deblocking_filter_control_present: true,
        pic_init_qp_minus26: -8,
        chroma_qp_index_offset: -2,
        second_chroma_qp_index_offset: -2,
        ..H264PicInfo::default()
    };
    let mut sps = Vec::new();
    write_sps(&info, &mut sps).unwrap();
    assert_eq!(
        sps,
        [0, 0, 0, 1, 0x67, 0x64, 0x00, 0x29, 0xAC, 0xB2, 0x80, 0xA0, 0x0B, 0x74, 0x03, 0xC2, 0x03, 0x25, 0x80]
    );

    let mut pps = Vec::new();
    write_pps(&info, 0, &mut pps);
    assert_eq!(pps, [0, 0, 0, 1, 0x68, 0xC9, 0x20, 0x23, 0x2C, 0x0B]);
}
