//! The parameter sets of H.264 (SPS and PPS), written again from the picture info of NVDEC.
//!
//! The SDK parses the parameter sets of the stream itself and gives the hardware only their values and the
//! slices. The backend decoder wants the NAL units, so the engine writes them again. Syntax: ITU-T H.264
//! clauses 7.3.2.1 (SPS), 7.3.2.2 (PPS) and E.1.1 (VUI). The method and the choice of the values that the
//! picture info does not have follow Ryujinx `Ryujinx.Graphics.Nvdec.FFmpeg/H264/SpsAndPpsReconstruction.cs`
//! (MIT). Differences from Ryujinx:
//! - the payloads get emulation prevention bytes;
//! - the SPS has a VUI that says "no reordering" (see [`write_sps`]);
//! - the PPS has the id that the slices name, and scaling lists only when they are not flat (a list with a
//!   zero in it cannot be written with one delta per entry, so such lists count as flat).

use alloc::vec::Vec;

use super::annexb;
use super::bitwriter::{push_nal, BitWriter};
use super::picinfo::{H264PicInfo, PIC_INFO_SIZE};
use super::regs::{SET_DRV_PIC_SETUP_OFFSET, SET_IN_BUF_BASE_OFFSET, SET_SLICE_OFFSETS_BUF_OFFSET};
use super::{Cx, Fail, MAX_BITSTREAM};
use crate::video::Codec;

/// NAL header of an SPS: `nal_ref_idc` 3, `nal_unit_type` 7.
pub const NAL_HEADER_SPS: u8 = 0x67;
/// NAL header of a PPS: `nal_ref_idc` 3, `nal_unit_type` 8.
pub const NAL_HEADER_PPS: u8 = 0x68;

/// `profile_idc` High. The picture info has no profile. The syntax of the High profile holds all that the
/// info can say (8x8 transform, scaling lists, chroma format), and a decoder of High reads Baseline and Main
/// slices the same way.
const PROFILE_HIGH: u32 = 100;

/// Picks an H.264 `level_idc` matching the picture's macroblock count (4.1 up to 720p, 4.2 up to 1080p,
/// 5.1 above).
fn sps_level_idc(info: &H264PicInfo) -> u32 {
    let mbs = info.width_mbs.saturating_mul(info.height_mbs);
    if mbs <= 3_600 {
        41
    } else if mbs <= 8_160 {
        42
    } else {
        51
    }
}

/// Picks `max_num_ref_frames` / `max_dec_frame_buffering`: covers the active reference counts while staying
/// strictly below Switch 2 GSV1's `VIDDEC_MAX_IMAGES = 8` surface pool so DPB allocation never deadlocks.
fn sps_max_ref_frames(info: &H264PicInfo) -> u32 {
    let active = (info.num_ref_idx_l0_active_minus1 + 1).max(info.num_ref_idx_l1_active_minus1 + 1);
    active.clamp(4, 6)
}

/// The largest picture that the engine accepts, in macroblocks per side (8192 pixels).
pub const MAX_MBS_PER_SIDE: u32 = 512;

/// Why the engine cannot write parameter sets for a picture info.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderError {
    /// The width or the height is 0 or above [`MAX_MBS_PER_SIDE`].
    BadSize,
}

/// The order of the entries of a 4x4 scaling list in the stream (zig-zag scan, H.264 figure 8-8), as
/// indices into the raster order of the picture info.
const ZIGZAG_4X4: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

/// The same for an 8x8 list.
const ZIGZAG_8X8: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];

/// Appends the SPS (id 0) of the picture to `out`, as an Annex B NAL unit.
///
/// Values that the picture info does not have:
/// - profile High, resolution-matched level (4.1 / 4.2 / 5.1) and 4–6 reference frames (see [`sps_level_idc`] and [`sps_max_ref_frames`]);
/// - no cropping: the picture has the size of its macroblocks (1920x1088 for a 1080p stream). The user of
///   the frame (VIC) cuts it with its own source rectangle;
/// - `pic_order_cnt_type` 1: the offsets are 0 and the cycle is empty, like Ryujinx;
/// - a VUI with `bitstream_restriction_flag` and `max_num_reorder_frames` 0. The hardware decodes each
///   picture at once into the surface of that picture, and the SDK puts the pictures into display order. A
///   A bitstream decoder would hold pictures back to put them into display order itself; this value tells it
///   not to, so each decode call gives the picture of its own data.
pub fn write_sps(info: &H264PicInfo, out: &mut Vec<u8>) -> Result<(), HeaderError> {
    let size_ok = |mbs: u32| (1..=MAX_MBS_PER_SIDE).contains(&mbs);
    if !size_ok(info.width_mbs) || !size_ok(info.height_mbs) {
        return Err(HeaderError::BadSize);
    }
    let level_idc = sps_level_idc(info);
    let max_refs = sps_max_ref_frames(info);
    let mut w = BitWriter::new();
    w.put_bits(PROFILE_HIGH, 8);
    w.put_bits(0, 8); // constraint_set flags and reserved bits
    w.put_bits(level_idc, 8);
    w.put_ue(0); // seq_parameter_set_id
    w.put_ue(info.chroma_format_idc);
    if info.chroma_format_idc == 3 {
        w.put_bit(false); // separate_colour_plane_flag
    }
    w.put_ue(0); // bit_depth_luma_minus8
    w.put_ue(0); // bit_depth_chroma_minus8
    w.put_bit(info.qpprime_y_zero_transform_bypass);
    w.put_bit(false); // seq_scaling_matrix_present_flag (the lists are in the PPS)
    w.put_ue(info.log2_max_frame_num_minus4.min(12));
    w.put_ue(info.pic_order_cnt_type);
    match info.pic_order_cnt_type {
        0 => w.put_ue(info.log2_max_pic_order_cnt_lsb_minus4.min(12)),
        1 => {
            w.put_bit(info.delta_pic_order_always_zero);
            w.put_se(0); // offset_for_non_ref_pic
            w.put_se(0); // offset_for_top_to_bottom_field
            w.put_ue(0); // num_ref_frames_in_pic_order_cnt_cycle
        }
        _ => {}
    }
    w.put_ue(max_refs);
    w.put_bit(false); // gaps_in_frame_num_value_allowed_flag
    w.put_ue(info.width_mbs - 1);
    let map_units = if info.frame_mbs_only { info.height_mbs } else { (info.height_mbs / 2).max(1) };
    w.put_ue(map_units - 1);
    w.put_bit(info.frame_mbs_only);
    if !info.frame_mbs_only {
        w.put_bit(info.mbaff);
    }
    w.put_bit(info.direct_8x8_inference);
    w.put_bit(false); // frame_cropping_flag
    w.put_bit(true); // vui_parameters_present_flag
    write_vui(&mut w, max_refs);
    push_nal(out, NAL_HEADER_SPS, &w.finish());
    Ok(())
}

/// The VUI: nothing but the bitstream restriction. `max_num_reorder_frames` 0 makes the decoder give each
/// picture in the call that decodes it, as the hardware does (the game shows the surfaces in its own order).
///
/// KNOWN LIMIT: a decoder that enforces strict POC display order then drops a picture whose picture order
/// count is below that of a picture it gave already, which is so for B-frames (`tests/nvdec_h264_ffmpeg.rs`
/// measures it). Streams
/// without B-frames are exact. To keep B-frames, the decoder behind `EngineHost::decode` must give
/// pictures in decode order itself; the stream cannot tell it to.
fn write_vui(w: &mut BitWriter, max_ref_frames: u32) {
    w.put_bit(false); // aspect_ratio_info_present_flag
    w.put_bit(false); // overscan_info_present_flag
    w.put_bit(false); // video_signal_type_present_flag
    w.put_bit(false); // chroma_loc_info_present_flag
    w.put_bit(false); // timing_info_present_flag
    w.put_bit(false); // nal_hrd_parameters_present_flag
    w.put_bit(false); // vcl_hrd_parameters_present_flag
    w.put_bit(false); // pic_struct_present_flag
    w.put_bit(true); // bitstream_restriction_flag
    w.put_bit(true); // motion_vectors_over_pic_boundaries_flag
    w.put_ue(0); // max_bytes_per_pic_denom (no limit)
    w.put_ue(0); // max_bits_per_mb_denom (no limit)
    w.put_ue(15); // log2_max_mv_length_horizontal
    w.put_ue(11); // log2_max_mv_length_vertical
    w.put_ue(0); // max_num_reorder_frames
    w.put_ue(max_ref_frames); // max_dec_frame_buffering
}

/// `true` when the PPS must carry the scaling lists: one of the lists in use is not flat (all 16), and none
/// has a zero.
fn has_scaling_lists(info: &H264PicInfo) -> bool {
    let lists_4x4 = info.scaling_4x4.iter().flatten();
    let lists_8x8 = info.scaling_8x8.iter().flatten().filter(|_| info.transform_8x8_mode);
    let mut flat = true;
    for &value in lists_4x4.chain(lists_8x8) {
        if value == 0 {
            return false;
        }
        flat &= value == 16;
    }
    !flat
}

/// Writes one scaling list (H.264 clause 7.3.2.1.1.1): the difference of each entry to the entry before
/// it, in zig-zag order; the entry before the first counts as 8.
fn write_scaling_list(w: &mut BitWriter, list: &[u8], scan: &[u8]) {
    let mut last = 8i32;
    for &position in scan {
        let value = i32::from(list.get(usize::from(position)).copied().unwrap_or(16));
        // The decoder adds modulo 256, so a difference outside -128..=127 has an equal inside.
        let delta = (value - last + 128).rem_euclid(256) - 128;
        w.put_se(delta);
        last = value;
    }
}

/// Appends the PPS with the id `pps_id` (for SPS 0) to `out`, as an Annex B NAL unit.
///
/// Values that the picture info does not have: one slice group, `pic_init_qs_minus26` 0 (only SP and SI
/// slices use it).
pub fn write_pps(info: &H264PicInfo, pps_id: u32, out: &mut Vec<u8>) {
    let mut w = BitWriter::new();
    w.put_ue(pps_id.min(255));
    w.put_ue(0); // seq_parameter_set_id
    w.put_bit(info.entropy_coding_mode);
    w.put_bit(info.pic_order_present); // bottom_field_pic_order_in_frame_present_flag
    w.put_ue(0); // num_slice_groups_minus1
    w.put_ue(info.num_ref_idx_l0_active_minus1.min(31));
    w.put_ue(info.num_ref_idx_l1_active_minus1.min(31));
    w.put_bit(info.weighted_pred);
    w.put_bits(info.weighted_bipred_idc, 2);
    w.put_se(info.pic_init_qp_minus26);
    w.put_se(0); // pic_init_qs_minus26
    w.put_se(info.chroma_qp_index_offset);
    w.put_bit(info.deblocking_filter_control_present);
    w.put_bit(info.constrained_intra_pred);
    w.put_bit(info.redundant_pic_cnt_present);
    // The part that only the High profiles have.
    w.put_bit(info.transform_8x8_mode);
    let scaling = has_scaling_lists(info);
    w.put_bit(scaling); // pic_scaling_matrix_present_flag
    if scaling {
        for list in &info.scaling_4x4 {
            w.put_bit(true); // pic_scaling_list_present_flag
            write_scaling_list(&mut w, list, &ZIGZAG_4X4);
        }
        if info.transform_8x8_mode {
            for list in &info.scaling_8x8 {
                w.put_bit(true);
                write_scaling_list(&mut w, list, &ZIGZAG_8X8);
            }
            if info.chroma_format_idc == 3 {
                // 4:4:4 has four more 8x8 lists (Cb and Cr); the picture info has none, so they fall back
                // to the lists before them.
                w.put_bits(0, 4);
            }
        }
    }
    w.put_se(info.second_chroma_qp_index_offset);
    push_nal(out, NAL_HEADER_PPS, &w.finish());
}

/// The complete access unit of one picture: SPS, the PPS that the slices name, then the slices.
///
/// `slice_offsets` are the offsets from the slice offsets buffer (used only when the bitstream has no
/// start codes, see [`annexb::to_annexb`]).
pub fn access_unit(info: &H264PicInfo, bitstream: &[u8], slice_offsets: &[u32]) -> Result<Vec<u8>, HeaderError> {
    let slices = annexb::to_annexb(bitstream, slice_offsets);
    let mut pps_ids = annexb::pps_ids(&slices);
    if pps_ids.is_empty() {
        pps_ids.push(0);
    }
    let mut out = Vec::with_capacity(slices.len() + 512);
    write_sps(info, &mut out)?;
    for id in pps_ids {
        write_pps(info, id, &mut out);
    }
    out.extend_from_slice(&slices);
    Ok(out)
}

/// The most slices of one picture whose offsets the engine reads.
const MAX_SLICES: u32 = 1024;

/// Decodes the H.264 picture that the registers describe.
pub(crate) fn decode(cx: &mut Cx<'_>) {
    let Some(raw) = cx.read_buffer(SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_SIZE) else {
        return cx.fail(Fail::PicInfo, format_args!("H.264: cannot read the picture info"));
    };
    cx.dump("picinfo", &raw);
    let Some(info) = H264PicInfo::parse(&raw) else {
        return;
    };
    let len = info.stream_len as usize;
    if len == 0 || len > MAX_BITSTREAM {
        return cx.fail(Fail::Bitstream, format_args!("H.264: bitstream size {len}"));
    }
    let Some(bitstream) = cx.read_buffer(SET_IN_BUF_BASE_OFFSET, len) else {
        return cx.fail(Fail::Bitstream, format_args!("H.264: cannot read {len} bytes of bitstream"));
    };
    if cx.trace() && !annexb::has_start_code(&bitstream) {
        cx.dump("bitstream", &bitstream);
    }

    // The offsets of the slices are needed only for a bitstream without start codes.
    let mut slice_offsets = Vec::new();
    if !annexb::has_start_code(&bitstream) {
        let count = info.slice_count.min(MAX_SLICES) as usize;
        if let Some(table) = cx.read_buffer(SET_SLICE_OFFSETS_BUF_OFFSET, count * 4) {
            slice_offsets
                .extend(table.chunks_exact(4).map(|c| c.iter().rev().fold(0u32, |v, &b| v << 8 | u32::from(b))));
        }
    }

    let unit = match access_unit(&info, &bitstream, &slice_offsets) {
        Ok(unit) => unit,
        Err(error) => {
            let (width, height) = (info.width_mbs, info.height_mbs);
            return cx.fail(Fail::Headers, format_args!("H.264: {error:?} ({width}x{height} macroblocks)"));
        }
    };
    cx.dump("h264", &unit);
    let luma = cx.regs.picture_luma(info.output_index);
    let outcome = cx.decode(Codec::H264, &unit, luma);
    if cx.trace() {
        let (width, height) = (info.width_mbs * 16, info.height_mbs * 16);
        let (frame_num, index, types) = (info.frame_num, info.output_index, annexb::nal_type_mask(&unit));
        cx.note(format_args!(
            "h264 {width}x{height}, {} bytes, frame_num {frame_num}, picture {index}, NAL types {types:#x}: {outcome}",
            unit.len()
        ));
    }
}
