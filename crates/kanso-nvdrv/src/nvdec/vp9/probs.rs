//! The probabilities of a VP9 frame, as the SDK gives them to NVDEC (`VP9_SET_PROB_TAB_BUF_OFFSET`).
//!
//! The SDK reads the compressed header of each frame itself and gives the hardware the complete set of
//! probabilities that the tiles of the frame are coded with. Layout of the buffer: Ryujinx
//! `Ryujinx.Graphics.Nvdec/Types/Vp9/EntropyProbs.cs` (MIT); NVIDIA open-gpu-doc `nvdec_drv.h`, struct
//! `nvdec_vp9EntropyProbs_t` (MIT), has the same members. The buffer also holds the fixed probabilities of key
//! frames and the probabilities of the chroma modes; a stream cannot change these in a frame header, so
//! the engine does not read them.

use alloc::vec;
use alloc::vec::Vec;

/// How many bytes of the buffer the engine reads.
pub const PROBS_SIZE: usize = 0xEA0;

const OFF_SEG_TREE: usize = 0x387;
const OFF_SEG_PRED: usize = 0x38E;
const OFF_INTER_MODE: usize = 0x400; // [7][4], 3 used
const OFF_IS_INTER: usize = 0x41C;
const OFF_TX_8X8: usize = 0x470;
const OFF_TX_16X16: usize = 0x472;
const OFF_TX_32X32: usize = 0x476;
const OFF_Y_MODE_8: usize = 0x47C; // [4]: node 8 of each list
const OFF_Y_MODE_0_7: usize = 0x480; // [4][8]: nodes 0 to 7
const OFF_PARTITION: usize = 0x4E0; // [16][4], 3 used
const OFF_INTERP_FILTER: usize = 0x52A;
const OFF_COMP_MODE: usize = 0x532;
const OFF_SKIP: usize = 0x537;
const OFF_MV_JOINTS: usize = 0x53B;
const OFF_MV_SIGN: usize = 0x53E;
const OFF_MV_CLASS0: usize = 0x540;
const OFF_MV_FR: usize = 0x542;
const OFF_MV_CLASS0_HP: usize = 0x548;
const OFF_MV_HP: usize = 0x54A;
const OFF_MV_CLASSES: usize = 0x54C;
const OFF_MV_CLASS0_FR: usize = 0x560;
const OFF_MV_BITS: usize = 0x56C;
const OFF_SINGLE_REF: usize = 0x580;
const OFF_COMP_REF: usize = 0x58A;
const OFF_COEF: usize = 0x5A0; // [4][2][2][6][6][4], 3 of 4 used

/// The coefficient probabilities of one transform size: plane type, reference type, band, context, node.
pub type CoefTx = [[[[[u8; 3]; 6]; 6]; 2]; 2];

/// The probabilities of one component (vertical, horizontal) of a motion vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MvComponent {
    pub sign: u8,
    pub classes: [u8; 10],
    pub class0: u8,
    pub bits: [u8; 10],
    pub class0_fr: [[u8; 3]; 2],
    pub fr: [u8; 3],
    pub class0_hp: u8,
    pub hp: u8,
}

/// The probabilities that the header of a VP9 frame can set. The names are those of the syntax of the
/// compressed header (VP9 specification section 6.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vp9Probs {
    pub tx_8x8: [[u8; 1]; 2],
    pub tx_16x16: [[u8; 2]; 2],
    pub tx_32x32: [[u8; 3]; 2],
    pub coef: [CoefTx; 4],
    pub skip: [u8; 3],
    pub inter_mode: [[u8; 3]; 7],
    pub interp_filter: [[u8; 2]; 4],
    pub is_inter: [u8; 4],
    pub comp_mode: [u8; 5],
    pub single_ref: [[u8; 2]; 5],
    pub comp_ref: [u8; 5],
    pub y_mode: [[u8; 9]; 4],
    pub partition: [[u8; 3]; 16],
    pub mv_joints: [u8; 3],
    pub mv: [MvComponent; 2],
    /// The segmentation tree probabilities (they are part of the uncompressed header).
    pub seg_tree: [u8; 7],
    /// The segmentation prediction probabilities (also of the uncompressed header).
    pub seg_pred: [u8; 3],
}

/// Reads or writes the buffer: one routine walks all fields, so the two directions cannot differ.
struct Walk<'a> {
    data: &'a mut [u8],
    write: bool,
    ok: bool,
}

impl Walk<'_> {
    fn byte(&mut self, offset: usize, value: &mut u8) {
        match self.data.get_mut(offset) {
            Some(slot) if self.write => *slot = *value,
            Some(slot) => *value = *slot,
            None => self.ok = false,
        }
    }

    fn bytes(&mut self, offset: usize, values: &mut [u8]) {
        for (i, value) in values.iter_mut().enumerate() {
            self.byte(offset + i, value);
        }
    }

    /// Rows of `N` used bytes that are `stride` bytes apart.
    fn rows<const N: usize>(&mut self, offset: usize, stride: usize, rows: &mut [[u8; N]]) {
        for (i, row) in rows.iter_mut().enumerate() {
            self.bytes(offset + i * stride, row);
        }
    }

    fn all(&mut self, p: &mut Vp9Probs) {
        self.bytes(OFF_SEG_TREE, &mut p.seg_tree);
        self.bytes(OFF_SEG_PRED, &mut p.seg_pred);
        self.rows(OFF_INTER_MODE, 4, &mut p.inter_mode);
        self.bytes(OFF_IS_INTER, &mut p.is_inter);
        self.rows(OFF_TX_8X8, 1, &mut p.tx_8x8);
        self.rows(OFF_TX_16X16, 2, &mut p.tx_16x16);
        self.rows(OFF_TX_32X32, 3, &mut p.tx_32x32);
        for (i, list) in p.y_mode.iter_mut().enumerate() {
            let (first, last) = list.split_at_mut(8);
            self.bytes(OFF_Y_MODE_0_7 + i * 8, first);
            self.bytes(OFF_Y_MODE_8 + i, last);
        }
        self.rows(OFF_PARTITION, 4, &mut p.partition);
        self.rows(OFF_INTERP_FILTER, 2, &mut p.interp_filter);
        self.bytes(OFF_COMP_MODE, &mut p.comp_mode);
        self.bytes(OFF_SKIP, &mut p.skip);
        self.bytes(OFF_MV_JOINTS, &mut p.mv_joints);
        for (i, mv) in p.mv.iter_mut().enumerate() {
            self.byte(OFF_MV_SIGN + i, &mut mv.sign);
            self.byte(OFF_MV_CLASS0 + i, &mut mv.class0);
            self.bytes(OFF_MV_FR + i * 3, &mut mv.fr);
            self.byte(OFF_MV_CLASS0_HP + i, &mut mv.class0_hp);
            self.byte(OFF_MV_HP + i, &mut mv.hp);
            self.bytes(OFF_MV_CLASSES + i * 10, &mut mv.classes);
            self.rows(OFF_MV_CLASS0_FR + i * 6, 3, &mut mv.class0_fr);
            self.bytes(OFF_MV_BITS + i * 10, &mut mv.bits);
        }
        self.rows(OFF_SINGLE_REF, 2, &mut p.single_ref);
        self.bytes(OFF_COMP_REF, &mut p.comp_ref);
        let mut offset = OFF_COEF;
        for node in p.coef.iter_mut().flatten().flatten().flatten().flatten() {
            self.bytes(offset, node);
            offset += 4;
        }
    }
}

impl Vp9Probs {
    /// Reads the probabilities from the bytes of the buffer. `None` when `data` is too short.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let mut copy = data.get(..PROBS_SIZE)?.to_vec();
        let mut probs = super::defaults::DEFAULT_PROBS;
        let mut walk = Walk { data: &mut copy, write: false, ok: true };
        walk.all(&mut probs);
        walk.ok.then_some(probs)
    }

    /// The bytes of the buffer with these probabilities ([`PROBS_SIZE`] bytes; the parts that are not kept
    /// are 0). The reverse of [`Vp9Probs::parse`], for tests and for tools that replay a stream.
    pub fn encode(&self) -> Vec<u8> {
        let mut data = vec![0u8; PROBS_SIZE];
        let mut probs = self.clone();
        Walk { data: &mut data, write: true, ok: true }.all(&mut probs);
        data
    }
}

#[cfg(test)]
mod tests {
    use super::super::defaults::DEFAULT_PROBS;
    use super::*;

    #[test]
    fn fields_are_at_the_offsets_of_the_buffer() {
        let mut data: Vec<u8> = (0..PROBS_SIZE).map(|i| (i % 251) as u8).collect();
        let at = |offset: usize| (offset % 251) as u8;
        let p = Vp9Probs::parse(&data).unwrap();
        assert_eq!(p.seg_tree[0], at(0x387));
        assert_eq!(p.seg_pred[2], at(0x390));
        assert_eq!(p.inter_mode[1], [at(0x404), at(0x405), at(0x406)]);
        assert_eq!(p.is_inter[3], at(0x41F));
        assert_eq!(p.tx_8x8[1][0], at(0x471));
        assert_eq!(p.tx_16x16[1][1], at(0x475));
        assert_eq!(p.tx_32x32[1][2], at(0x47B));
        assert_eq!(p.y_mode[2][0], at(0x490));
        assert_eq!(p.y_mode[2][8], at(0x47E));
        assert_eq!(p.partition[15], [at(0x51C), at(0x51D), at(0x51E)]);
        assert_eq!(p.interp_filter[3][1], at(0x531));
        assert_eq!(p.comp_mode[4], at(0x536));
        assert_eq!(p.skip, [at(0x537), at(0x538), at(0x539)]);
        assert_eq!(p.mv_joints[2], at(0x53D));
        assert_eq!((p.mv[0].sign, p.mv[1].sign), (at(0x53E), at(0x53F)));
        assert_eq!(p.mv[1].class0, at(0x541));
        assert_eq!(p.mv[1].fr, [at(0x545), at(0x546), at(0x547)]);
        assert_eq!((p.mv[1].class0_hp, p.mv[1].hp), (at(0x549), at(0x54B)));
        assert_eq!(p.mv[1].classes[9], at(0x55F));
        assert_eq!(p.mv[1].class0_fr[1][2], at(0x56B));
        assert_eq!(p.mv[1].bits[9], at(0x57F));
        assert_eq!(p.single_ref[4][1], at(0x589));
        assert_eq!(p.comp_ref[4], at(0x58E));
        assert_eq!(p.coef[0][0][0][0][0], [at(0x5A0), at(0x5A1), at(0x5A2)]);
        // 32x32 (3), UV (1), inter (1), band 5, context 5: the last node, 4 bytes before the end.
        assert_eq!(p.coef[3][1][1][5][5], [at(0xE9C), at(0xE9D), at(0xE9E)]);

        data.truncate(PROBS_SIZE - 1);
        assert!(Vp9Probs::parse(&data).is_none());
    }

    #[test]
    fn encode_is_the_reverse_of_parse() {
        let mut probs = DEFAULT_PROBS;
        probs.coef[2][1][0][3][4] = [1, 2, 3];
        probs.mv[0].class0_fr[1] = [9, 8, 7];
        probs.seg_tree = [1, 2, 3, 4, 5, 6, 7];
        assert_eq!(Vp9Probs::parse(&probs.encode()), Some(probs));
    }
}
