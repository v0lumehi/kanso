//! VP9: complete frames are made again from what the SDK gives NVDEC.
//!
//! The SDK gives the hardware the tile data of a frame, a picture info with the values of the frame
//! headers ([`picinfo`]), a buffer with all probabilities of the frame ([`probs`]) and the surfaces of
//! the three references and of the new picture (picture indices 0 to 2 and 3; Ryujinx `Vp9Decoder.cs`).
//! The engine writes the two frame headers again ([`header`]) and numbers the reference slots of the
//! backend decoder itself ([`slots`]).
//!
//! Most pictures are one frame for the decoder. Two cases need a second, small frame (with the trace on they
//! are the dumps `nvdec_<n>_vp9_pre.bin` and `nvdec_<n>_vp9_post.bin`, to be decoded before and after
//! `nvdec_<n>_vp9.bin`): a marker frame after a frame that the stream did not show
//! ([`header::hidden_marker_frame`]), and a frame that shows an intra-only frame
//! ([`header::show_existing_frame`]).
//!
//! If a bitstream buffer begins with a VP9 frame header that fits the picture info, the buffer holds the
//! complete frame and goes to the decoder unchanged. The engine checks this for each picture and logs
//! which of the two forms it found.

use super::regs::{
    SET_DRV_PIC_SETUP_OFFSET, SET_IN_BUF_BASE_OFFSET, VP9_SET_CTX_COUNTER_BUF_OFFSET, VP9_SET_PROB_TAB_BUF_OFFSET,
};
use super::{Cx, Fail, Outcome, MAX_BITSTREAM};
use crate::video::Codec;

pub mod boolcoder;
pub mod defaults;
pub mod header;
pub mod picinfo;
pub mod probs;
pub mod slots;

use header::FrameChoices;
use picinfo::{Vp9PicInfo, PIC_INFO_SIZE};
use probs::{Vp9Probs, PROBS_SIZE};

/// The picture index of the output surface; 0, 1 and 2 are the last, golden and alt-ref references.
const CURRENT_PICTURE: u32 = 3;

/// Size of the buffer of symbol counts that the hardware writes for the SDK (`VP9_SET_CTX_COUNTER_BUF_OFFSET`;
/// Ryujinx `Types/Vp9/BackwardUpdates.cs`: 3316 counters of 32 bits).
pub const COUNTERS_SIZE: usize = 3316 * 4;

/// What the engine keeps for VP9 between pictures.
#[derive(Default)]
pub struct Vp9State {
    slots: slots::RefSlots,
    /// The form of the bitstream of the picture before (`true`: complete frames), to log a change once.
    complete: Option<bool>,
    /// The last frame that the decoder got was one that it does not show.
    last_hidden: bool,
}

/// `true` when `data` begins with the uncompressed header of the frame that `info` describes: frame
/// marker, profile 0, the frame type and `error_resilient_mode` of the info, and for a key frame the sync
/// code and the size. Tile data never looks so: its first byte is below 0x80 (the first byte of a tile size
/// or of a boolean coder partition).
pub fn is_complete_frame(data: &[u8], info: &Vp9PicInfo) -> bool {
    let Some(&first) = data.first() else {
        return false;
    };
    // frame_marker (2 bits) = 2, profile (2 bits) = 0, show_existing_frame = 0.
    if first & 0xF8 != 0x80 {
        return false;
    }
    let key_frame = first & 0x04 == 0;
    let show_frame = first & 0x02 != 0;
    let error_resilient = first & 0x01 != 0;
    if key_frame != info.key_frame || error_resilient != info.error_resilient || (info.intra_only && show_frame) {
        return false;
    }
    if !key_frame {
        return true;
    }
    // Sync code, then color_space (3 bits), color_range (1 bit), width - 1 and height - 1 (16 bits each).
    let Some(&[s0, s1, s2, c, w0, w1, h0, h1]) = data.get(1..9).and_then(|d| d.first_chunk::<8>()) else {
        return false;
    };
    let bits = u64::from_be_bytes([0, 0, 0, c, w0, w1, h0, h1]);
    let width = ((bits >> 20) & 0xFFFF) + 1;
    let height = ((bits >> 4) & 0xFFFF) + 1;
    [s0, s1, s2] == [0x49, 0x83, 0x42]
        && c >> 5 != 7
        && width == u64::from(info.size.width)
        && height == u64::from(info.size.height)
}

/// Decodes the VP9 picture that the registers describe.
pub(crate) fn decode(state: &mut Vp9State, cx: &mut Cx<'_>) {
    let Some(raw) = cx.read_buffer(SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_SIZE) else {
        return cx.fail(Fail::PicInfo, format_args!("VP9: cannot read the picture info"));
    };
    cx.dump("picinfo", &raw);
    let Some(info) = Vp9PicInfo::parse(&raw) else {
        return;
    };
    let len = info.stream_len as usize;
    if len == 0 || len > MAX_BITSTREAM {
        return cx.fail(Fail::Bitstream, format_args!("VP9: bitstream size {len}"));
    }
    let Some(bitstream) = cx.read_buffer(SET_IN_BUF_BASE_OFFSET, len) else {
        return cx.fail(Fail::Bitstream, format_args!("VP9: cannot read {len} bytes of bitstream"));
    };
    cx.dump("bitstream", &bitstream);

    // The SDK adapts the probabilities after a frame with the symbol counts of the hardware. The bitstream
    // decoder interface gives no counts. Counts of zero leave the probabilities as the frame header set them, which
    // is right for streams that do not adapt (see `header`); old counts from another frame would not be.
    if cx.regs.get(VP9_SET_CTX_COUNTER_BUF_OFFSET) != 0 {
        let zeros = alloc::vec![0u8; COUNTERS_SIZE];
        let _ = cx.host.write(cx.regs.address(VP9_SET_CTX_COUNTER_BUF_OFFSET), &zeros);
    }

    let complete = is_complete_frame(&bitstream, &info);
    if state.complete != Some(complete) {
        state.complete = Some(complete);
        let form =
            if complete { "complete frames, passed on unchanged" } else { "tile data, the frame headers are rebuilt" };
        cx.host.log(format_args!("NVDEC: VP9 bitstream buffer holds {form}"));
    }
    let luma = cx.regs.picture_luma(CURRENT_PICTURE);
    let kind = if info.key_frame {
        "key"
    } else if info.intra_only {
        "intra-only"
    } else {
        "inter"
    };
    let (width, height) = (info.size.width, info.size.height);

    if complete {
        // The decoder keeps its own references and probabilities; a frame that the stream does not show
        // gives no picture here.
        state.slots.clear();
        state.last_hidden = false;
        cx.dump("vp9", &bitstream);
        let outcome = cx.decode(Codec::Vp9, &bitstream, luma);
        return cx.note(format_args!("vp9 {kind} frame {width}x{height}, {len} bytes, complete: {outcome}"));
    }

    let Some(probs) = cx.read_buffer(VP9_SET_PROB_TAB_BUF_OFFSET, PROBS_SIZE) else {
        return cx.fail(Fail::CodecBuffer, format_args!("VP9: cannot read the probabilities"));
    };
    cx.dump("probs", &probs);
    let Some(probs) = Vp9Probs::parse(&probs) else {
        return;
    };

    let current = luma.unwrap_or(0);
    let plan = if info.key_frame {
        state.slots.key_frame(current)
    } else {
        let refs = [0, 1, 2].map(|index| cx.regs.picture_luma(index).unwrap_or(0));
        state.slots.frame(refs, current)
    };
    if !info.key_frame && !info.intra_only && plan.unknown_refs != 0 {
        let unknown = plan.unknown_refs;
        cx.fail(Fail::Inexact, format_args!("VP9: {unknown} reference surfaces hold no decoded picture"));
    }

    // The decoder predicts motion vectors from the frame before, but not when that frame was not shown.
    // The frames of the engine are all shown; after one that the stream did not show, a small hidden
    // frame tells the decoder so (see `header::hidden_marker_frame`).
    let inter = !info.key_frame && !info.intra_only;
    if inter && !info.error_resilient && !info.last_show_frame && !state.last_hidden {
        let marker = header::hidden_marker_frame(width, height);
        cx.dump("vp9_pre", &marker);
        // A hidden frame gives no picture; if submitting it harvests an earlier completed frame, keep it.
        if cx.submit_hidden(Codec::Vp9, &marker).is_err() {
            cx.fail(Fail::Inexact, format_args!("VP9: the decoder refused the hidden marker frame"));
        }
        if info.seg_enabled && (!info.seg_update_map || info.seg_temporal_update) {
            // The marker frame has no segments, so the decoder lost the segment map of the frame before.
            cx.fail(Fail::Inexact, format_args!("VP9: the segment map of a hidden frame is lost"));
        }
    }
    state.last_hidden = is_hidden(&info);
    let choices = FrameChoices {
        error_resilient: info.error_resilient,
        refresh_mask: plan.refresh_mask,
        ref_slots: plan.ref_slots,
    };
    let tiles = bitstream.get(info.header_skip as usize..).unwrap_or(&[]);
    let frame = match header::write_frame(&info, &probs, &choices, tiles) {
        Ok(frame) => frame,
        Err(error) => return cx.fail(Fail::Headers, format_args!("VP9: {error:?} ({width}x{height})")),
    };
    if frame.lost_probs != 0 {
        let lost = frame.lost_probs;
        cx.fail(
            Fail::Inexact,
            format_args!("VP9: {lost} probabilities cannot be set by a frame header (the stream adapts them?)"),
        );
    }
    cx.dump("vp9", &frame.data);

    let mut outcome = cx.decode(Codec::Vp9, &frame.data, luma);
    if is_hidden(&info) && outcome == Outcome::NoPicture {
        // An intra-only frame cannot be shown by its own header. A second frame of one byte shows the slot
        // that the picture went into.
        let show = header::show_existing_frame(plan.first_refreshed());
        cx.dump("vp9_post", &show);
        outcome = cx.decode(Codec::Vp9, &show, luma);
    }
    let (size, mask, slots) = (frame.data.len(), plan.refresh_mask, plan.ref_slots);
    cx.note(format_args!(
        "vp9 {kind} frame {width}x{height}, {size} bytes ({len} of tiles), slots {slots:?} -> {mask:#04x}: {outcome}"
    ));
}

/// `true` for a frame that the new header marks as not shown (an intra-only frame).
fn is_hidden(info: &Vp9PicInfo) -> bool {
    !info.key_frame && info.intra_only
}
