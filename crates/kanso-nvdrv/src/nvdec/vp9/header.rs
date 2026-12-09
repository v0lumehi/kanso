//! The headers of a VP9 frame, written again from the picture info and the probabilities of NVDEC.
//!
//! The SDK gives the hardware only the tile data of a frame. A bitstream decoder wants the complete frame:
//! uncompressed header, compressed header, tiles (VP9 specification sections 6.2 and 6.3). The original
//! headers cannot be written again bit for bit, because the picture info does not have all their fields
//! (see [`super::picinfo`]). The engine writes headers that make the decoder do the same work:
//!
//! - The compressed header sets every probability that the frame uses, as a change from the default value.
//!   For that the decoder must hold the defaults when it reads the header: the frames never save their
//!   probabilities (`refresh_frame_context` 0), so the saved contexts keep the defaults of the last key
//!   frame, and the frames do not adapt them (`frame_parallel_decoding_mode` 1).
//! - The reference slots are numbered by the engine ([`super::slots`]), which tracks the surfaces.
//! - Every frame that can be shown is shown (`show_frame` 1), so the decoder gives its picture at once.
//!
//! The picture is exact for streams that do not adapt their probabilities after a frame
//! (`frame_parallel_decoding_mode` 1 or `error_resilient_mode` 1 in the original; measured in the videos
//! of Super Mario Galaxy). A stream with adaptation needs the symbol counts of the decoder (the hardware
//! writes them to `VP9_SET_CTX_COUNTER_BUF_OFFSET`, the SDK adapts with them); a decoder behind
//! `EngineHost::decode` does not give them, so such a stream decodes with wrong probabilities.
//!
//! The idea to write the headers again for a bitstream decoder is known from other emulators; this code is written
//! from the specification.

use alloc::{vec, vec::Vec};

use super::super::bitwriter::BitWriter;
use super::boolcoder::{put_diff_update, put_mv_update, BoolEncoder};
use super::defaults::DEFAULT_PROBS;
use super::picinfo::{Vp9PicInfo, INTERP_FILTER_SWITCHABLE, TX_MODE_SELECT};
use super::probs::Vp9Probs;

/// `frame_marker`, profile 0, as the first 4 bits of a frame.
const FRAME_MARKER_PROFILE_0: u32 = 0b1000;
/// `frame_sync_code`.
const SYNC_CODE: u32 = 0x49_83_42;
/// `color_space` BT.601 in key frames. The picture info has no colour space, and the value does not change
/// the decoded samples (VIC has its own colour settings). BT.601 is what an intra-only frame of profile 0
/// implies (it has no such field), so all frames of the engine carry the same value; a decoder that saw the
/// value change in the middle of a stream could set up its output again.
const COLOR_SPACE_BT601: u32 = 1;

/// What the engine chose for the fields that the picture info does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameChoices {
    /// `error_resilient_mode` of the new header.
    pub error_resilient: bool,
    /// `refresh_frame_flags` (a key frame refreshes all slots; then this is not written).
    pub refresh_mask: u8,
    /// The slots of the last, golden and alt-ref references.
    pub ref_slots: [u8; 3],
}

/// Why the engine cannot write headers for a picture info.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderError {
    /// The width or the height is 0.
    BadSize,
}

/// A complete frame, and how many probabilities could not be written (see [`write_compressed_header`]).
pub struct Frame {
    pub data: Vec<u8>,
    pub lost_probs: u32,
}

/// The one byte frame that shows the picture in `slot` (`show_existing_frame`).
pub fn show_existing_frame(slot: u8) -> [u8; 1] {
    [0x88 | (slot & 7)]
}

/// Key / intra-only frame partition probabilities (VP9 specification section 10.4.2).
const KF_PARTITION_PROBS: [[u8; 3]; 16] = [
    [158, 97, 94],
    [93, 24, 99],
    [85, 119, 44],
    [62, 59, 67],
    [149, 53, 53],
    [94, 20, 48],
    [83, 53, 24],
    [52, 18, 18],
    [150, 40, 39],
    [78, 12, 26],
    [67, 33, 11],
    [24, 7, 5],
    [174, 35, 49],
    [68, 11, 27],
    [57, 15, 9],
    [12, 3, 3],
];

struct MarkerTileCtx<'a> {
    tile: &'a mut BoolEncoder,
    mi_cols: usize,
    mi_rows: usize,
    above_w: &'a mut [u8],
    above_skip: &'a mut [u8],
    left_w: [u8; 8],
    left_skip: [u8; 8],
}

impl MarkerTileCtx<'_> {
    fn encode_block(&mut self, r: usize, c: usize, bw: usize, bh: usize) {
        let a_sk = if r > 0 { usize::from(self.above_skip[c]) } else { 0 };
        let l_sk = if c > 0 { usize::from(self.left_skip[r & 7]) } else { 0 };
        self.tile.put(DEFAULT_PROBS.skip[a_sk + l_sk], true);
        self.tile.put(137, false); // luma mode DC (above DC, left DC)
        self.tile.put(144, false); // chroma mode DC (luma DC)
        let x_end = (c + bw).min(self.mi_cols);
        for x in c..x_end {
            self.above_w[x] = bw as u8;
            self.above_skip[x] = 1;
        }
        let y_end = (r + bh).min(self.mi_rows);
        for y in r..y_end {
            self.left_w[y & 7] = bh as u8;
            self.left_skip[y & 7] = 1;
        }
    }

    fn encode_part(&mut self, r: usize, c: usize, bsl: usize) {
        if r >= self.mi_rows || c >= self.mi_cols {
            return;
        }
        let size = 1usize << bsl;
        let a_ctx = usize::from(r > 0 && self.above_w[c] < size as u8);
        let l_ctx = usize::from(c > 0 && self.left_w[r & 7] < size as u8);
        let probs = KF_PARTITION_PROBS[bsl * 4 + l_ctx * 2 + a_ctx];
        if bsl == 0 {
            self.tile.put(probs[0], false);
            self.encode_block(r, c, 1, 1);
            return;
        }
        let half = size >> 1;
        let has_rows = r + half < self.mi_rows;
        let has_cols = c + half < self.mi_cols;
        if has_rows && has_cols {
            self.tile.put(probs[0], false); // PARTITION_NONE
            self.encode_block(r, c, size, size);
        } else if has_cols {
            self.tile.put(probs[1], false); // PARTITION_HORZ
            self.encode_block(r, c, size, half);
        } else if has_rows {
            self.tile.put(probs[2], false); // PARTITION_VERT
            self.encode_block(r, c, half, size);
        } else {
            self.encode_part(r, c, bsl - 1);
        }
    }
}

/// A small frame that the decoder does not show and does not keep: an intra-only frame at `width`x`height`
/// that refreshes no slot. Its only effect is that the decoder has seen a frame that was not shown.
///
/// Using the stream's own dimensions avoids mid-stream resolution changes that stall hardware decoders.
/// A VP9 decoder predicts the motion vectors of a frame from those of the frame before, but not when the
/// frame before was not shown. The engine shows every frame (it does not know which ones the stream
/// hides until the next frame comes: the picture info of that one says `prevShowFrame` 0). This frame,
/// sent between the two, puts the decoder into the same state. (`error_resilient_mode` would also turn the
/// prediction off, but decoders then ignore the sign biases, which breaks compound prediction.)
pub fn hidden_marker_frame(width: u16, height: u16) -> Vec<u8> {
    let width = width.clamp(8, 4096);
    let height = height.clamp(8, 4096);

    // Compressed header: only 4x4 transforms, no change of a probability.
    let mut compressed = BoolEncoder::new();
    compressed.put_literal(0, 2); // tx_mode
    compressed.put_literal(0, 1); // no update of the 4x4 coefficient probabilities
    for _ in 0..3 {
        compressed.put(252, false); // skip probabilities
    }
    let compressed = compressed.finish();

    let mi_cols = (usize::from(width) + 7) / 8;
    let mi_rows = (usize::from(height) + 7) / 8;
    let sb_cols = (usize::from(width) + 63) / 64;
    let sb_rows = (usize::from(height) + 63) / 64;

    // Single tile of all-skip DC blocks covering `width`x`height`.
    let mut tile = BoolEncoder::new();
    let mut above_w = vec![8u8; sb_cols * 8];
    let mut above_skip = vec![0u8; sb_cols * 8];
    let mut ctx = MarkerTileCtx {
        tile: &mut tile,
        mi_cols,
        mi_rows,
        above_w: &mut above_w,
        above_skip: &mut above_skip,
        left_w: [8; 8],
        left_skip: [0; 8],
    };
    for sbr in 0..sb_rows {
        ctx.left_w = [8; 8];
        ctx.left_skip = [0; 8];
        for sbc in 0..sb_cols {
            ctx.encode_part(sbr * 8, sbc * 8, 3);
        }
    }
    let tile = tile.finish();

    let mut w = BitWriter::new();
    w.put_bits(FRAME_MARKER_PROFILE_0, 4);
    w.put_bit(false); // show_existing_frame
    w.put_bit(true); // frame_type: not a key frame
    w.put_bit(false); // show_frame
    w.put_bit(false); // error_resilient_mode
    w.put_bit(true); // intra_only
    w.put_bits(0, 2); // reset_frame_context
    w.put_bits(SYNC_CODE, 24);
    w.put_bits(0, 8); // refresh_frame_flags: no slot
    w.put_bits(u32::from(width) - 1, 16);
    w.put_bits(u32::from(height) - 1, 16);
    w.put_bit(false); // render_and_frame_size_different
    w.put_bit(false); // refresh_frame_context
    w.put_bit(true); // frame_parallel_decoding_mode
    w.put_bits(0, 2); // frame_context_idx
    w.put_bits(0, 6 + 3 + 1); // loop filter: level 0, sharpness 0, no deltas
    w.put_bits(64, 8); // base_q_idx
    w.put_bits(0, 3); // no quantizer deltas
    w.put_bit(false); // segmentation
    let (min_tc, max_tc) = tile_cols_log2_range(width);
    if min_tc < max_tc {
        w.put_bit(false); // tile_cols_log2 = min_tc (= 0 for width <= 4096)
    }
    w.put_bit(false); // tile_rows_log2 = 0
    w.put_bits(compressed.len() as u32, 16);
    let mut frame = w.finish_aligned();
    frame.extend_from_slice(&compressed);
    frame.extend_from_slice(&tile);
    frame
}

/// `true` when the frame has no inter prediction.
fn is_intra(info: &Vp9PicInfo) -> bool {
    info.key_frame || info.intra_only
}

/// `true` when the decoder takes the frame as lossless (it derives this from the quantizer values).
fn is_lossless(info: &Vp9PicInfo) -> bool {
    info.base_q_idx == 0 && info.y_dc_delta_q == 0 && info.uv_dc_delta_q == 0 && info.uv_ac_delta_q == 0
}

/// `true` when the sign biases allow compound prediction.
fn compound_allowed(info: &Vp9PicInfo) -> bool {
    let [_, last, golden, alt] = info.sign_bias;
    golden != last || alt != last
}

/// The reference mode that the compressed header can say (0 single, 1 compound, 2 select).
fn reference_mode(info: &Vp9PicInfo) -> u8 {
    if compound_allowed(info) {
        info.reference_mode.min(2)
    } else {
        0
    }
}

/// Writes a signed value as `bits` bits of magnitude and a sign bit (`su(n)`).
fn put_su(w: &mut BitWriter, value: i32, bits: u32) {
    let max = (1u32 << bits) - 1;
    w.put_bits(value.unsigned_abs().min(max), bits);
    w.put_bit(value < 0);
}

/// `read_delta_q` in reverse.
fn put_delta_q(w: &mut BitWriter, delta: i8) {
    w.put_bit(delta != 0);
    if delta != 0 {
        put_su(w, i32::from(delta), 4);
    }
}

fn put_frame_size(w: &mut BitWriter, info: &Vp9PicInfo) {
    w.put_bits(u32::from(info.size.width) - 1, 16);
    w.put_bits(u32::from(info.size.height) - 1, 16);
    w.put_bit(false); // render_and_frame_size_different
}

fn put_loop_filter(w: &mut BitWriter, info: &Vp9PicInfo) {
    w.put_bits(u32::from(info.lf_level.min(63)), 6);
    w.put_bits(u32::from(info.lf_sharpness.min(7)), 3);
    w.put_bit(info.lf_delta_enabled);
    if info.lf_delta_enabled {
        // The decoder keeps the deltas from frame to frame; the engine sets all of them in each frame.
        w.put_bit(true); // loop_filter_delta_update
        for &delta in info.lf_ref_deltas.iter().chain(&info.lf_mode_deltas) {
            w.put_bit(true);
            put_su(w, i32::from(delta), 6);
        }
    }
}

/// Bits of the value of each segment feature, and whether it has a sign (specification section 7.2.9).
const SEG_FEATURES: [(u32, bool); 4] = [(8, true), (6, true), (2, false), (0, false)];

fn put_segmentation(w: &mut BitWriter, info: &Vp9PicInfo, probs: &Vp9Probs) {
    w.put_bit(info.seg_enabled);
    if !info.seg_enabled {
        return;
    }
    // A probability of 255 is "not coded".
    let put_prob = |w: &mut BitWriter, prob: u8| {
        w.put_bit(prob != 255);
        if prob != 255 {
            w.put_bits(u32::from(prob), 8);
        }
    };
    w.put_bit(info.seg_update_map);
    if info.seg_update_map {
        for &prob in &probs.seg_tree {
            put_prob(w, prob);
        }
        w.put_bit(info.seg_temporal_update);
        if info.seg_temporal_update {
            for &prob in &probs.seg_pred {
                put_prob(w, prob);
            }
        }
    }
    // The decoder keeps the features from frame to frame; the engine sets all of them in each frame.
    w.put_bit(true); // segmentation_update_data
    w.put_bit(info.seg_abs_delta);
    for (enabled, data) in info.seg_feature_enabled.iter().zip(&info.seg_feature_data) {
        for ((&on, &value), (bits, signed)) in enabled.iter().zip(data).zip(SEG_FEATURES) {
            w.put_bit(on);
            if on {
                let max = (1u32 << bits) - 1;
                w.put_bits(u32::from(value.unsigned_abs()).min(max), bits);
                if signed {
                    w.put_bit(value < 0);
                }
            }
        }
    }
}

/// The least and the largest `tile_cols_log2` of a frame of this width (specification section 7.2.11).
pub fn tile_cols_log2_range(width: u16) -> (u32, u32) {
    let sb64_cols = (u32::from(width) + 63) / 64;
    let mut min = 0;
    while (64u32 << min) < sb64_cols {
        min += 1;
    }
    let mut max = 1;
    while (sb64_cols >> max) >= 4 {
        max += 1;
    }
    (min, max - 1)
}

fn put_tile_info(w: &mut BitWriter, info: &Vp9PicInfo) {
    let (min, max) = tile_cols_log2_range(info.size.width);
    let cols = u32::from(info.log2_tile_cols).clamp(min, max.max(min));
    for _ in min..cols {
        w.put_bit(true); // increment_tile_cols_log2
    }
    if cols < max {
        w.put_bit(false);
    }
    let rows = info.log2_tile_rows.min(2);
    w.put_bit(rows != 0);
    if rows != 0 {
        w.put_bit(rows == 2);
    }
}

/// Writes the uncompressed header; `compressed_size` is the size of the compressed header after it.
pub fn write_uncompressed_header(
    info: &Vp9PicInfo,
    probs: &Vp9Probs,
    choices: &FrameChoices,
    compressed_size: u16,
) -> Result<Vec<u8>, HeaderError> {
    if info.size.width == 0 || info.size.height == 0 {
        return Err(HeaderError::BadSize);
    }
    let mut w = BitWriter::new();
    w.put_bits(FRAME_MARKER_PROFILE_0, 4);
    w.put_bit(false); // show_existing_frame
    w.put_bit(!info.key_frame); // frame_type
                                // An intra-only frame cannot be shown (the flag `intra_only` is only in frames that are not shown).
    let show_frame = info.key_frame || !info.intra_only;
    w.put_bit(show_frame);
    w.put_bit(choices.error_resilient);
    if info.key_frame {
        w.put_bits(SYNC_CODE, 24);
        w.put_bits(COLOR_SPACE_BT601, 3);
        w.put_bit(false); // color_range: studio swing
        put_frame_size(&mut w, info);
    } else {
        if !show_frame {
            w.put_bit(info.intra_only);
        }
        if !choices.error_resilient {
            w.put_bits(0, 2); // reset_frame_context: the saved contexts hold the defaults already
        }
        if info.intra_only {
            w.put_bits(SYNC_CODE, 24);
            w.put_bits(u32::from(choices.refresh_mask), 8);
            put_frame_size(&mut w, info);
        } else {
            w.put_bits(u32::from(choices.refresh_mask), 8);
            for (&slot, &bias) in choices.ref_slots.iter().zip(info.sign_bias.iter().skip(1)) {
                w.put_bits(u32::from(slot & 7), 3);
                w.put_bit(bias);
            }
            w.put_bits(0, 3); // found_ref: the size is not taken from a reference
            put_frame_size(&mut w, info);
            w.put_bit(info.allow_high_precision_mv);
            let switchable = info.interp_filter >= INTERP_FILTER_SWITCHABLE;
            w.put_bit(switchable);
            if !switchable {
                w.put_bits(u32::from(info.interp_filter), 2);
            }
        }
    }
    if !choices.error_resilient {
        w.put_bit(false); // refresh_frame_context
        w.put_bit(true); // frame_parallel_decoding_mode
    }
    w.put_bits(0, 2); // frame_context_idx
    put_loop_filter(&mut w, info);
    w.put_bits(u32::from(info.base_q_idx), 8);
    put_delta_q(&mut w, info.y_dc_delta_q);
    put_delta_q(&mut w, info.uv_dc_delta_q);
    put_delta_q(&mut w, info.uv_ac_delta_q);
    put_segmentation(&mut w, info, probs);
    put_tile_info(&mut w, info);
    w.put_bits(u32::from(compressed_size), 16);
    Ok(w.finish_aligned())
}

/// Counts the probabilities that could not be written.
struct Updates {
    encoder: BoolEncoder,
    lost: u32,
}

impl Updates {
    fn diff(&mut self, old: &[u8], new: &[u8]) {
        for (&old, &new) in old.iter().zip(new) {
            self.lost += u32::from(!put_diff_update(&mut self.encoder, old, new));
        }
    }

    fn mv(&mut self, old: &[u8], new: &[u8]) {
        for (&old, &new) in old.iter().zip(new) {
            self.lost += u32::from(!put_mv_update(&mut self.encoder, old, new));
        }
    }
}

/// Writes the compressed header: the transform mode, the reference mode, and every probability of `probs`
/// that the frame uses and that is not the default. Gives the header and the number of probabilities that
/// could not be written: a value of 0, or a motion vector probability that is even and not the default (a
/// frame header cannot set such a value; only adaptation makes it).
pub fn write_compressed_header(info: &Vp9PicInfo, probs: &Vp9Probs) -> (Vec<u8>, u32) {
    let base = &DEFAULT_PROBS;
    let mut u = Updates { encoder: BoolEncoder::new(), lost: 0 };

    let tx_mode = if is_lossless(info) { 0 } else { info.tx_mode.min(TX_MODE_SELECT) };
    if !is_lossless(info) {
        u.encoder.put_literal(u32::from(tx_mode.min(3)), 2);
        if tx_mode >= 3 {
            u.encoder.put_literal(u32::from(tx_mode == TX_MODE_SELECT), 1);
        }
        if tx_mode == TX_MODE_SELECT {
            u.diff(base.tx_8x8.as_flattened(), probs.tx_8x8.as_flattened());
            u.diff(base.tx_16x16.as_flattened(), probs.tx_16x16.as_flattened());
            u.diff(base.tx_32x32.as_flattened(), probs.tx_32x32.as_flattened());
        }
    }

    // Coefficients, for each transform size that the frame can use.
    let largest_tx = usize::from(tx_mode.min(3));
    for (old_tx, new_tx) in base.coef.iter().zip(&probs.coef).take(largest_tx + 1) {
        // Only the contexts that exist count: band 0 has 3, the other bands 6.
        let nodes = |tx: &'_ super::probs::CoefTx| -> Vec<u8> {
            let bands = tx.iter().flatten().flatten();
            let contexts = bands.enumerate().flat_map(|(i, band)| band.iter().take(if i % 6 == 0 { 3 } else { 6 }));
            contexts.flatten().copied().collect()
        };
        let (old, new) = (nodes(old_tx), nodes(new_tx));
        let update = old.iter().zip(&new).any(|(&o, &n)| n != o && n != 0);
        u.encoder.put_literal(u32::from(update), 1);
        if update {
            u.diff(&old, &new);
        }
    }

    u.diff(&base.skip, &probs.skip);
    if !is_intra(info) {
        u.diff(base.inter_mode.as_flattened(), probs.inter_mode.as_flattened());
        if info.interp_filter >= INTERP_FILTER_SWITCHABLE {
            u.diff(base.interp_filter.as_flattened(), probs.interp_filter.as_flattened());
        }
        u.diff(&base.is_inter, &probs.is_inter);
        let mode = reference_mode(info);
        if compound_allowed(info) {
            u.encoder.put_literal(u32::from(mode != 0), 1);
            if mode != 0 {
                u.encoder.put_literal(u32::from(mode == 2), 1);
            }
        }
        if mode == 2 {
            u.diff(&base.comp_mode, &probs.comp_mode);
        }
        if mode != 1 {
            u.diff(base.single_ref.as_flattened(), probs.single_ref.as_flattened());
        }
        if mode != 0 {
            u.diff(&base.comp_ref, &probs.comp_ref);
        }
        u.diff(base.y_mode.as_flattened(), probs.y_mode.as_flattened());
        u.diff(base.partition.as_flattened(), probs.partition.as_flattened());

        u.mv(&base.mv_joints, &probs.mv_joints);
        for (old, new) in base.mv.iter().zip(&probs.mv) {
            u.mv(&[old.sign], &[new.sign]);
            u.mv(&old.classes, &new.classes);
            u.mv(&[old.class0], &[new.class0]);
            u.mv(&old.bits, &new.bits);
        }
        for (old, new) in base.mv.iter().zip(&probs.mv) {
            u.mv(old.class0_fr.as_flattened(), new.class0_fr.as_flattened());
            u.mv(&old.fr, &new.fr);
        }
        if info.allow_high_precision_mv {
            for (old, new) in base.mv.iter().zip(&probs.mv) {
                u.mv(&[old.class0_hp], &[new.class0_hp]);
                u.mv(&[old.hp], &[new.hp]);
            }
        }
    }
    (u.encoder.finish(), u.lost)
}

/// Writes the complete frame: the two headers, then the tile data of the game.
pub fn write_frame(
    info: &Vp9PicInfo,
    probs: &Vp9Probs,
    choices: &FrameChoices,
    tiles: &[u8],
) -> Result<Frame, HeaderError> {
    let (compressed, lost_probs) = write_compressed_header(info, probs);
    // The size field has 16 bits. The header is far smaller: about 1900 probabilities of 2 to 3 bytes at
    // most.
    let compressed_size = u16::try_from(compressed.len()).unwrap_or(u16::MAX);
    let mut data = write_uncompressed_header(info, probs, choices, compressed_size)?;
    data.reserve(compressed.len() + tiles.len());
    data.extend_from_slice(&compressed);
    data.extend_from_slice(tiles);
    Ok(Frame { data, lost_probs })
}
