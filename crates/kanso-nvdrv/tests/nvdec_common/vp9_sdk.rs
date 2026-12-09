//! The part of the SDK above NVDEC, for the tests: it reads the headers of real VP9 frames (VP9
//! specification sections 6.2 and 6.3), keeps the probability contexts, the reference slots and the
//! values that stay from frame to frame, and makes of each frame what the SDK gives the hardware: a
//! picture info, the probability buffer, the tile data and the surfaces.
//!
//! It reads profile 0 streams that do not adapt their probabilities (`frame_parallel_decoding_mode` 1 or
//! `error_resilient_mode` 1): adaptation needs the symbol counts of a decoder.

use kanso_nvdrv::nvdec::vp9::boolcoder::BoolDecoder;
use kanso_nvdrv::nvdec::vp9::defaults::DEFAULT_PROBS;
use kanso_nvdrv::nvdec::vp9::header::tile_cols_log2_range;
use kanso_nvdrv::nvdec::vp9::picinfo::{FrameSize, Vp9PicInfo};
use kanso_nvdrv::nvdec::vp9::probs::Vp9Probs;

/// The frames of one packet: a packet can be a "superframe" of several frames with an index at its end
/// (specification annex B).
pub fn split_superframe(packet: &[u8]) -> Vec<&[u8]> {
    let Some(&marker) = packet.last() else { return Vec::new() };
    if marker & 0xE0 == 0xC0 {
        let count = usize::from(marker & 7) + 1;
        let size_bytes = usize::from((marker >> 3) & 3) + 1;
        let index_size = 2 + count * size_bytes;
        if packet.len() >= index_size && packet[packet.len() - index_size] == marker {
            let mut sizes = &packet[packet.len() - index_size + 1..packet.len() - 1];
            let mut rest = &packet[..packet.len() - index_size];
            let mut frames = Vec::new();
            for _ in 0..count {
                let size = sizes[..size_bytes].iter().rev().fold(0usize, |v, &b| v << 8 | usize::from(b));
                sizes = &sizes[size_bytes..];
                frames.push(&rest[..size]);
                rest = &rest[size..];
            }
            return frames;
        }
    }
    vec![packet]
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn get(&mut self, count: u32) -> u32 {
        let mut value = 0;
        for _ in 0..count {
            value = value << 1 | u32::from(self.data[self.at / 8] >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        value
    }

    fn flag(&mut self) -> bool {
        self.get(1) != 0
    }

    fn signed(&mut self, bits: u32) -> i32 {
        let value = self.get(bits) as i32;
        if self.flag() {
            -value
        } else {
            value
        }
    }
}

/// What the SDK gives NVDEC for one frame.
pub struct Submission {
    pub info: Vp9PicInfo,
    pub probs: Vp9Probs,
    pub tiles: Vec<u8>,
    /// Surfaces of the last, golden and alt-ref references.
    pub refs: [u64; 3],
    /// Surface of the new picture.
    pub current: u64,
    /// The stream shows the frame.
    pub shown: bool,
}

/// What a frame of the stream asks for.
pub enum Step {
    /// Decode a frame.
    Decode(Box<Submission>),
    /// Show the picture of this surface again (`show_existing_frame`).
    Show(u64),
}

pub struct Vp9Sdk {
    contexts: [Vp9Probs; 4],
    /// Surface and size of the picture in each reference slot.
    slots: [(u64, FrameSize); 8],
    surfaces: Vec<u64>,
    lf_ref_deltas: [i8; 4],
    lf_mode_deltas: [i8; 2],
    seg_abs_delta: bool,
    seg_enabled_features: [[bool; 4]; 8],
    seg_data: [[i16; 4]; 8],
    last_size: FrameSize,
    last_show_frame: bool,
    last_was_key_frame: bool,
    /// Counts of what the stream used, so a test can say what it covered.
    pub seen_hidden: u32,
    pub seen_intra_only: u32,
    pub seen_compound: u32,
    pub seen_segmentation: u32,
    pub seen_show_existing: u32,
}

impl Vp9Sdk {
    /// `surfaces`: the device addresses of the output surfaces (more than 8).
    pub fn new(surfaces: Vec<u64>) -> Self {
        assert!(surfaces.len() > 8);
        Self {
            contexts: [DEFAULT_PROBS, DEFAULT_PROBS, DEFAULT_PROBS, DEFAULT_PROBS],
            slots: [(0, FrameSize::default()); 8],
            surfaces,
            lf_ref_deltas: [1, 0, -1, -1],
            lf_mode_deltas: [0, 0],
            seg_abs_delta: false,
            seg_enabled_features: [[false; 4]; 8],
            seg_data: [[0; 4]; 8],
            last_size: FrameSize::default(),
            last_show_frame: false,
            last_was_key_frame: false,
            seen_hidden: 0,
            seen_intra_only: 0,
            seen_compound: 0,
            seen_segmentation: 0,
            seen_show_existing: 0,
        }
    }

    fn past_independence(&mut self) {
        self.lf_ref_deltas = [1, 0, -1, -1];
        self.lf_mode_deltas = [0, 0];
        self.seg_abs_delta = false;
        self.seg_enabled_features = [[false; 4]; 8];
        self.seg_data = [[0; 4]; 8];
    }

    pub fn frame(&mut self, data: &[u8]) -> Step {
        let mut b = Bits { data, at: 0 };
        assert_eq!(b.get(2), 2, "frame marker");
        assert_eq!(b.get(2), 0, "only profile 0");
        if b.flag() {
            self.seen_show_existing += 1;
            return Step::Show(self.slots[b.get(3) as usize].0);
        }
        let mut info = Vp9PicInfo {
            key_frame: !b.flag(),
            last_show_frame: self.last_show_frame,
            last_was_key_frame: self.last_was_key_frame,
            ..Vp9PicInfo::default()
        };
        let shown = b.flag();
        info.error_resilient = b.flag();
        let mut refresh_mask = 0xFF;
        let mut ref_slots = [0usize; 3];
        let mut reset_context = 0;
        let read_size = |b: &mut Bits| {
            let size = FrameSize { width: b.get(16) as u16 + 1, height: b.get(16) as u16 + 1 };
            if b.flag() {
                b.get(32); // render size
            }
            size
        };
        if info.key_frame {
            assert_eq!(b.get(24), 0x49_83_42);
            assert_ne!(b.get(3), 7, "RGB is not profile 0");
            b.get(1);
            info.size = read_size(&mut b);
        } else {
            info.intra_only = !shown && b.flag();
            if !info.error_resilient {
                reset_context = b.get(2);
            }
            if info.intra_only {
                assert_eq!(b.get(24), 0x49_83_42);
                refresh_mask = b.get(8);
                info.size = read_size(&mut b);
            } else {
                refresh_mask = b.get(8);
                for (i, slot) in ref_slots.iter_mut().enumerate() {
                    *slot = b.get(3) as usize;
                    info.sign_bias[i + 1] = b.flag();
                }
                let from_ref = (0..3).find(|_| b.flag());
                info.size = match from_ref {
                    Some(i) => {
                        if b.flag() {
                            b.get(32);
                        }
                        self.slots[ref_slots[i]].1
                    }
                    None => read_size(&mut b),
                };
                info.allow_high_precision_mv = b.flag();
                info.interp_filter = if b.flag() { 4 } else { b.get(2) as u8 };
            }
        }
        let (refresh_context, parallel) = if info.error_resilient { (false, true) } else { (b.flag(), b.flag()) };
        let mut context_index = b.get(2) as usize;
        let intra = info.key_frame || info.intra_only;
        if intra || info.error_resilient {
            self.past_independence();
            if info.key_frame || info.error_resilient || reset_context == 3 {
                self.contexts = [DEFAULT_PROBS, DEFAULT_PROBS, DEFAULT_PROBS, DEFAULT_PROBS];
            } else if reset_context == 2 {
                self.contexts[context_index] = DEFAULT_PROBS;
            }
            context_index = 0;
        }

        // Loop filter.
        info.lf_level = b.get(6) as u8;
        info.lf_sharpness = b.get(3) as u8;
        info.lf_delta_enabled = b.flag();
        if info.lf_delta_enabled && b.flag() {
            for delta in self.lf_ref_deltas.iter_mut().chain(&mut self.lf_mode_deltas) {
                if b.flag() {
                    *delta = b.signed(6) as i8;
                }
            }
        }
        info.lf_ref_deltas = self.lf_ref_deltas;
        info.lf_mode_deltas = self.lf_mode_deltas;

        // Quantizer.
        info.base_q_idx = b.get(8) as u8;
        let delta_q = |b: &mut Bits| if b.flag() { b.signed(4) as i8 } else { 0 };
        info.y_dc_delta_q = delta_q(&mut b);
        info.uv_dc_delta_q = delta_q(&mut b);
        info.uv_ac_delta_q = delta_q(&mut b);
        info.lossless =
            info.base_q_idx == 0 && info.y_dc_delta_q == 0 && info.uv_dc_delta_q == 0 && info.uv_ac_delta_q == 0;

        // Segmentation.
        let mut seg_tree = [255u8; 7];
        let mut seg_pred = [255u8; 3];
        info.seg_enabled = b.flag();
        if info.seg_enabled {
            self.seen_segmentation += 1;
            let prob = |b: &mut Bits| if b.flag() { b.get(8) as u8 } else { 255 };
            info.seg_update_map = b.flag();
            if info.seg_update_map {
                seg_tree.iter_mut().for_each(|p| *p = prob(&mut b));
                info.seg_temporal_update = b.flag();
                if info.seg_temporal_update {
                    seg_pred.iter_mut().for_each(|p| *p = prob(&mut b));
                }
            }
            if b.flag() {
                self.seg_abs_delta = b.flag();
                self.seg_enabled_features = [[false; 4]; 8];
                self.seg_data = [[0; 4]; 8];
                for segment in 0..8 {
                    for (feature, (bits, signed)) in
                        [(8, true), (6, true), (2, false), (0, false)].into_iter().enumerate()
                    {
                        if b.flag() {
                            self.seg_enabled_features[segment][feature] = true;
                            let value = b.get(bits) as i16;
                            self.seg_data[segment][feature] = if signed && b.flag() { -value } else { value };
                        }
                    }
                }
            }
            info.seg_abs_delta = self.seg_abs_delta;
            info.seg_feature_enabled = self.seg_enabled_features;
            info.seg_feature_data = self.seg_data;
        }

        // Tiles.
        let (min, max) = tile_cols_log2_range(info.size.width);
        let mut cols = min;
        while cols < max && b.flag() {
            cols += 1;
        }
        info.log2_tile_cols = cols as u8;
        info.log2_tile_rows = if b.flag() { 1 + b.get(1) as u8 } else { 0 };
        let compressed_size = b.get(16) as usize;
        let header_size = b.at.div_ceil(8);

        // Compressed header.
        let mut probs = self.contexts[context_index].clone();
        probs.seg_tree = seg_tree;
        probs.seg_pred = seg_pred;
        let mut d = BoolDecoder::new(&data[header_size..header_size + compressed_size]).expect("marker bit");
        info.tx_mode = if info.lossless {
            0
        } else {
            let mode = d.literal(2);
            (if mode == 3 { mode + d.literal(1) } else { mode }) as u8
        };
        if info.tx_mode == 4 {
            probs.tx_8x8.as_flattened_mut().iter_mut().for_each(|p| d.diff_update(p));
            probs.tx_16x16.as_flattened_mut().iter_mut().for_each(|p| d.diff_update(p));
            probs.tx_32x32.as_flattened_mut().iter_mut().for_each(|p| d.diff_update(p));
        }
        for tx in probs.coef.iter_mut().take(usize::from(info.tx_mode.min(3)) + 1) {
            if d.literal(1) != 0 {
                for (i, band) in tx.iter_mut().flatten().flatten().enumerate() {
                    for node in band.iter_mut().take(if i % 6 == 0 { 3 } else { 6 }).flatten() {
                        d.diff_update(node);
                    }
                }
            }
        }
        probs.skip.iter_mut().for_each(|p| d.diff_update(p));
        if !intra {
            probs.inter_mode.as_flattened_mut().iter_mut().for_each(|p| d.diff_update(p));
            if info.interp_filter == 4 {
                probs.interp_filter.as_flattened_mut().iter_mut().for_each(|p| d.diff_update(p));
            }
            probs.is_inter.iter_mut().for_each(|p| d.diff_update(p));
            let [_, last, golden, alt] = info.sign_bias;
            if golden != last || alt != last {
                if d.literal(1) != 0 {
                    info.reference_mode = 1 + d.literal(1) as u8;
                    self.seen_compound += 1;
                }
            }
            if info.reference_mode == 2 {
                probs.comp_mode.iter_mut().for_each(|p| d.diff_update(p));
            }
            if info.reference_mode != 1 {
                probs.single_ref.as_flattened_mut().iter_mut().for_each(|p| d.diff_update(p));
            }
            if info.reference_mode != 0 {
                probs.comp_ref.iter_mut().for_each(|p| d.diff_update(p));
            }
            probs.y_mode.as_flattened_mut().iter_mut().for_each(|p| d.diff_update(p));
            probs.partition.as_flattened_mut().iter_mut().for_each(|p| d.diff_update(p));
            probs.mv_joints.iter_mut().for_each(|p| d.mv_update(p));
            for mv in &mut probs.mv {
                d.mv_update(&mut mv.sign);
                mv.classes.iter_mut().for_each(|p| d.mv_update(p));
                d.mv_update(&mut mv.class0);
                mv.bits.iter_mut().for_each(|p| d.mv_update(p));
            }
            for mv in &mut probs.mv {
                mv.class0_fr.as_flattened_mut().iter_mut().for_each(|p| d.mv_update(p));
                mv.fr.iter_mut().for_each(|p| d.mv_update(p));
            }
            if info.allow_high_precision_mv {
                for mv in &mut probs.mv {
                    d.mv_update(&mut mv.class0_hp);
                    d.mv_update(&mut mv.hp);
                }
            }
        }
        if refresh_context {
            assert!(parallel, "the stream adapts its probabilities; this reader cannot follow that");
            self.contexts[context_index] = probs.clone();
        }

        // References and the surface of the new picture: one that no slot holds.
        let refs = ref_slots.map(|slot| self.slots[slot].0);
        info.ref_sizes = ref_slots.map(|slot| self.slots[slot].1);
        let current = *self.surfaces.iter().find(|s| self.slots.iter().all(|slot| slot.0 != **s)).unwrap();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if refresh_mask >> i & 1 != 0 {
                *slot = (current, info.size);
            }
        }
        info.size_changed = info.size != self.last_size;
        self.last_size = info.size;
        self.last_show_frame = shown;
        self.last_was_key_frame = info.key_frame;
        self.seen_hidden += u32::from(!shown);
        self.seen_intra_only += u32::from(info.intra_only);

        let tiles = data[header_size + compressed_size..].to_vec();
        info.stream_len = tiles.len() as u32;
        Step::Decode(Box::new(Submission { info, probs, tiles, refs, current, shown }))
    }
}
