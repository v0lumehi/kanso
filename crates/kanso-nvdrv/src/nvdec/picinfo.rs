//! The picture info of H.264 that the SDK writes for NVDEC (`SET_DRV_PIC_SETUP_OFFSET`).
//!
//! Layout: NVIDIA open-gpu-doc `classes/video/nvdec_drv.h`, struct `nvdec_h264_pic_s` (MIT; field names
//! and bit fields), and Ryujinx `Ryujinx.Graphics.Nvdec/Types/H264/PictureInfo.cs` (MIT; the byte offsets of
//! the struct of the Tegra X1). All values are little endian. Only the fields that the engine needs are
//! kept; the list of reference pictures (`dpb`, offset 0xC0) is not needed, the software decoder keeps its
//! own references.

use alloc::vec;
use alloc::vec::Vec;

/// How many bytes of the picture info the engine reads (the struct of the Tegra X1 is 0x2FC bytes).
pub const PIC_INFO_SIZE: usize = 0x300;

const OFF_STREAM_LEN: usize = 0x48;
const OFF_SLICE_COUNT: usize = 0x4C;
const OFF_LOG2_MAX_POC_LSB: usize = 0x58;
const OFF_DELTA_POC_ALWAYS_ZERO: usize = 0x5C;
const OFF_FRAME_MBS_ONLY: usize = 0x60;
const OFF_WIDTH_MBS: usize = 0x64;
const OFF_HEIGHT_MBS: usize = 0x68;
const OFF_ENTROPY_CODING_MODE: usize = 0x70;
const OFF_PIC_ORDER_PRESENT: usize = 0x74;
const OFF_NUM_REF_IDX_L0: usize = 0x78;
const OFF_NUM_REF_IDX_L1: usize = 0x7C;
const OFF_DEBLOCKING_CONTROL: usize = 0x80;
const OFF_REDUNDANT_PIC_CNT: usize = 0x84;
const OFF_TRANSFORM_8X8: usize = 0x88;
const OFF_LUMA_FRAME_OFFSET: usize = 0x9C;
const OFF_CHROMA_FRAME_OFFSET: usize = 0xA8;
const OFF_FLAGS: usize = 0xB0;
const OFF_SCALING_4X4: usize = 0x1C0;
const OFF_SCALING_8X8: usize = 0x220;
const OFF_FLAGS2: usize = 0x2D0;

/// The picture info of one H.264 picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H264PicInfo {
    /// `stream_len`: bytes of slice data in the bitstream buffer.
    pub stream_len: u32,
    /// `slice_count`: slices of this picture in the bitstream buffer.
    pub slice_count: u32,
    pub log2_max_pic_order_cnt_lsb_minus4: u32,
    pub delta_pic_order_always_zero: bool,
    pub frame_mbs_only: bool,
    /// `PicWidthInMbs`.
    pub width_mbs: u32,
    /// `FrameHeightInMbs`: the height of a frame, also when the stream has fields.
    pub height_mbs: u32,
    pub entropy_coding_mode: bool,
    pub pic_order_present: bool,
    pub num_ref_idx_l0_active_minus1: u32,
    pub num_ref_idx_l1_active_minus1: u32,
    pub deblocking_filter_control_present: bool,
    pub redundant_pic_cnt_present: bool,
    pub transform_8x8_mode: bool,
    /// `luma_frame_offset`: offset of the luma frame in its surface (the hardware adds it to the register).
    pub luma_frame_offset: u32,
    /// `chroma_frame_offset`: the same for the chroma plane.
    pub chroma_frame_offset: u32,
    /// `MbaffFrameFlag`.
    pub mbaff: bool,
    pub direct_8x8_inference: bool,
    pub weighted_pred: bool,
    pub constrained_intra_pred: bool,
    /// `ref_pic_flag`: other pictures use this one as a reference.
    pub is_reference: bool,
    pub field_pic: bool,
    pub bottom_field: bool,
    pub second_field: bool,
    pub log2_max_frame_num_minus4: u32,
    pub chroma_format_idc: u32,
    pub pic_order_cnt_type: u32,
    pub pic_init_qp_minus26: i32,
    pub chroma_qp_index_offset: i32,
    pub second_chroma_qp_index_offset: i32,
    pub weighted_bipred_idc: u32,
    /// `CurrPicIdx`: the index of the output picture (which luma/chroma register pair gets the picture).
    pub output_index: u32,
    pub frame_num: u32,
    /// `WeightScale`: the six 4x4 scaling lists, each in raster order.
    pub scaling_4x4: [[u8; 16]; 6],
    /// `WeightScale8x8`: the two 8x8 scaling lists, each in raster order.
    pub scaling_8x8: [[u8; 64]; 2],
    pub qpprime_y_zero_transform_bypass: bool,
}

impl Default for H264PicInfo {
    /// A progressive 16x16 picture with flat scaling lists.
    fn default() -> Self {
        Self {
            stream_len: 0,
            slice_count: 1,
            log2_max_pic_order_cnt_lsb_minus4: 0,
            delta_pic_order_always_zero: false,
            frame_mbs_only: true,
            width_mbs: 1,
            height_mbs: 1,
            entropy_coding_mode: false,
            pic_order_present: false,
            num_ref_idx_l0_active_minus1: 0,
            num_ref_idx_l1_active_minus1: 0,
            deblocking_filter_control_present: false,
            redundant_pic_cnt_present: false,
            transform_8x8_mode: false,
            luma_frame_offset: 0,
            chroma_frame_offset: 0,
            mbaff: false,
            direct_8x8_inference: false,
            weighted_pred: false,
            constrained_intra_pred: false,
            is_reference: false,
            field_pic: false,
            bottom_field: false,
            second_field: false,
            log2_max_frame_num_minus4: 0,
            chroma_format_idc: 1,
            pic_order_cnt_type: 0,
            pic_init_qp_minus26: 0,
            chroma_qp_index_offset: 0,
            second_chroma_qp_index_offset: 0,
            weighted_bipred_idc: 0,
            output_index: 0,
            frame_num: 0,
            scaling_4x4: [[16; 16]; 6],
            scaling_8x8: [[16; 64]; 2],
            qpprime_y_zero_transform_bypass: false,
        }
    }
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// The bit field of `length` bits at bit `lsb`.
fn field(flags: u64, lsb: u32, length: u32) -> u32 {
    ((flags >> lsb) & ((1u64 << length) - 1)) as u32
}

/// The bit field as a signed number (two's complement of `length` bits).
fn signed_field(flags: u64, lsb: u32, length: u32) -> i32 {
    let raw = field(flags, lsb, length) as i32;
    if raw >> (length - 1) != 0 {
        raw - (1 << length)
    } else {
        raw
    }
}

impl H264PicInfo {
    /// Reads the picture info from the bytes of the struct. `None` when `data` is too short.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let word = |offset| u32_at(data, offset);
        let flag = |offset| u32_at(data, offset).map(|v| v != 0);
        let flags = u64::from(word(OFF_FLAGS)?) | u64::from(word(OFF_FLAGS + 4)?) << 32;
        let bit = |n: u32| (flags >> n) & 1 != 0;

        let mut scaling_4x4 = [[0u8; 16]; 6];
        for (i, list) in scaling_4x4.iter_mut().enumerate() {
            let start = OFF_SCALING_4X4 + i * 16;
            list.copy_from_slice(data.get(start..start + 16)?);
        }
        let mut scaling_8x8 = [[0u8; 64]; 2];
        for (i, list) in scaling_8x8.iter_mut().enumerate() {
            let start = OFF_SCALING_8X8 + i * 64;
            list.copy_from_slice(data.get(start..start + 64)?);
        }

        Some(Self {
            stream_len: word(OFF_STREAM_LEN)?,
            slice_count: word(OFF_SLICE_COUNT)?,
            log2_max_pic_order_cnt_lsb_minus4: word(OFF_LOG2_MAX_POC_LSB)?,
            delta_pic_order_always_zero: flag(OFF_DELTA_POC_ALWAYS_ZERO)?,
            frame_mbs_only: flag(OFF_FRAME_MBS_ONLY)?,
            width_mbs: word(OFF_WIDTH_MBS)?,
            height_mbs: word(OFF_HEIGHT_MBS)?,
            entropy_coding_mode: flag(OFF_ENTROPY_CODING_MODE)?,
            pic_order_present: flag(OFF_PIC_ORDER_PRESENT)?,
            num_ref_idx_l0_active_minus1: word(OFF_NUM_REF_IDX_L0)?,
            num_ref_idx_l1_active_minus1: word(OFF_NUM_REF_IDX_L1)?,
            deblocking_filter_control_present: flag(OFF_DEBLOCKING_CONTROL)?,
            redundant_pic_cnt_present: flag(OFF_REDUNDANT_PIC_CNT)?,
            transform_8x8_mode: flag(OFF_TRANSFORM_8X8)?,
            luma_frame_offset: word(OFF_LUMA_FRAME_OFFSET)?,
            chroma_frame_offset: word(OFF_CHROMA_FRAME_OFFSET)?,
            mbaff: bit(0),
            direct_8x8_inference: bit(1),
            weighted_pred: bit(2),
            constrained_intra_pred: bit(3),
            is_reference: bit(4),
            field_pic: bit(5),
            bottom_field: bit(6),
            second_field: bit(7),
            log2_max_frame_num_minus4: field(flags, 8, 4),
            chroma_format_idc: field(flags, 12, 2),
            pic_order_cnt_type: field(flags, 14, 2),
            pic_init_qp_minus26: signed_field(flags, 16, 6),
            chroma_qp_index_offset: signed_field(flags, 22, 5),
            second_chroma_qp_index_offset: signed_field(flags, 27, 5),
            weighted_bipred_idc: field(flags, 32, 2),
            output_index: field(flags, 34, 7),
            frame_num: field(flags, 46, 16),
            scaling_4x4,
            scaling_8x8,
            qpprime_y_zero_transform_bypass: word(OFF_FLAGS2)? & 2 != 0,
        })
    }

    /// The bytes of the struct with these values ([`PIC_INFO_SIZE`] bytes; fields that are not kept are 0).
    /// The reverse of [`H264PicInfo::parse`], for tests and for tools that replay a stream.
    pub fn encode(&self) -> Vec<u8> {
        let mut data = vec![0u8; PIC_INFO_SIZE];
        let mut put = |offset: usize, value: u32| {
            if let Some(slot) = data.get_mut(offset..offset + 4) {
                slot.copy_from_slice(&value.to_le_bytes());
            }
        };
        put(OFF_STREAM_LEN, self.stream_len);
        put(OFF_SLICE_COUNT, self.slice_count);
        put(OFF_LOG2_MAX_POC_LSB, self.log2_max_pic_order_cnt_lsb_minus4);
        put(OFF_DELTA_POC_ALWAYS_ZERO, u32::from(self.delta_pic_order_always_zero));
        put(OFF_FRAME_MBS_ONLY, u32::from(self.frame_mbs_only));
        put(OFF_WIDTH_MBS, self.width_mbs);
        put(OFF_HEIGHT_MBS, self.height_mbs);
        put(OFF_ENTROPY_CODING_MODE, u32::from(self.entropy_coding_mode));
        put(OFF_PIC_ORDER_PRESENT, u32::from(self.pic_order_present));
        put(OFF_NUM_REF_IDX_L0, self.num_ref_idx_l0_active_minus1);
        put(OFF_NUM_REF_IDX_L1, self.num_ref_idx_l1_active_minus1);
        put(OFF_DEBLOCKING_CONTROL, u32::from(self.deblocking_filter_control_present));
        put(OFF_REDUNDANT_PIC_CNT, u32::from(self.redundant_pic_cnt_present));
        put(OFF_TRANSFORM_8X8, u32::from(self.transform_8x8_mode));
        put(OFF_LUMA_FRAME_OFFSET, self.luma_frame_offset);
        put(OFF_CHROMA_FRAME_OFFSET, self.chroma_frame_offset);

        let bits = |value: u32, lsb: u32, length: u32| (u64::from(value) & ((1u64 << length) - 1)) << lsb;
        let flags = u64::from(self.mbaff)
            | u64::from(self.direct_8x8_inference) << 1
            | u64::from(self.weighted_pred) << 2
            | u64::from(self.constrained_intra_pred) << 3
            | u64::from(self.is_reference) << 4
            | u64::from(self.field_pic) << 5
            | u64::from(self.bottom_field) << 6
            | u64::from(self.second_field) << 7
            | bits(self.log2_max_frame_num_minus4, 8, 4)
            | bits(self.chroma_format_idc, 12, 2)
            | bits(self.pic_order_cnt_type, 14, 2)
            | bits(self.pic_init_qp_minus26 as u32, 16, 6)
            | bits(self.chroma_qp_index_offset as u32, 22, 5)
            | bits(self.second_chroma_qp_index_offset as u32, 27, 5)
            | bits(self.weighted_bipred_idc, 32, 2)
            | bits(self.output_index, 34, 7)
            | bits(self.frame_num, 46, 16);
        put(OFF_FLAGS, flags as u32);
        put(OFF_FLAGS + 4, (flags >> 32) as u32);
        put(OFF_FLAGS2, u32::from(self.qpprime_y_zero_transform_bypass) << 1);

        for (i, list) in self.scaling_4x4.iter().enumerate() {
            let start = OFF_SCALING_4X4 + i * 16;
            if let Some(slot) = data.get_mut(start..start + 16) {
                slot.copy_from_slice(list);
            }
        }
        for (i, list) in self.scaling_8x8.iter().enumerate() {
            let start = OFF_SCALING_8X8 + i * 64;
            if let Some(slot) = data.get_mut(start..start + 64) {
                slot.copy_from_slice(list);
            }
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reads_the_documented_offsets() {
        let mut data = vec![0u8; PIC_INFO_SIZE];
        data[0x48..0x4C].copy_from_slice(&0x1234u32.to_le_bytes());
        data[0x4C] = 2;
        data[0x58] = 3;
        data[0x60] = 1;
        data[0x64] = 80;
        data[0x68] = 45;
        data[0x70] = 1;
        data[0x78] = 2;
        data[0x88] = 1;
        // Bits: direct_8x8 (1), ref_pic (4), log2_max_frame_num_minus4 = 5 (8..11), chroma_format_idc = 1
        // (12..13), pic_order_cnt_type = 2 (14..15), pic_init_qp_minus26 = -3 (16..21, 0x3D),
        // chroma_qp_index_offset = -2 (22..26, 0x1E), second_chroma_qp_index_offset = 4 (27..31).
        let low: u32 = 0x12 | 5 << 8 | 1 << 12 | 2 << 14 | 0x3D << 16 | 0x1E << 22 | 4 << 27;
        // Bits: weighted_bipred_idc = 2 (32..33), CurrPicIdx = 9 (34..40), frame_num = 0x1234 (46..61).
        let high: u32 = 2 | 9 << 2 | 0x1234 << 14;
        data[0xB0..0xB4].copy_from_slice(&low.to_le_bytes());
        data[0xB4..0xB8].copy_from_slice(&high.to_le_bytes());
        data[0x1C0 + 16 + 3] = 77;
        data[0x220 + 64 + 5] = 99;
        data[0x2D0] = 2;

        let info = H264PicInfo::parse(&data).unwrap();
        assert_eq!(info.stream_len, 0x1234);
        assert_eq!(info.slice_count, 2);
        assert_eq!(info.log2_max_pic_order_cnt_lsb_minus4, 3);
        assert!(info.frame_mbs_only && info.entropy_coding_mode && info.transform_8x8_mode);
        assert_eq!((info.width_mbs, info.height_mbs), (80, 45));
        assert_eq!(info.num_ref_idx_l0_active_minus1, 2);
        assert!(info.direct_8x8_inference && info.is_reference && !info.mbaff && !info.field_pic);
        assert_eq!(info.log2_max_frame_num_minus4, 5);
        assert_eq!(info.chroma_format_idc, 1);
        assert_eq!(info.pic_order_cnt_type, 2);
        assert_eq!(info.pic_init_qp_minus26, -3);
        assert_eq!(info.chroma_qp_index_offset, -2);
        assert_eq!(info.second_chroma_qp_index_offset, 4);
        assert_eq!(info.weighted_bipred_idc, 2);
        assert_eq!(info.output_index, 9);
        assert_eq!(info.frame_num, 0x1234);
        assert_eq!(info.scaling_4x4[1][3], 77);
        assert_eq!(info.scaling_8x8[1][5], 99);
        assert!(info.qpprime_y_zero_transform_bypass);
    }

    #[test]
    fn encode_is_the_reverse_of_parse() {
        let mut info = H264PicInfo {
            stream_len: 999,
            width_mbs: 120,
            height_mbs: 68,
            pic_init_qp_minus26: -26,
            chroma_qp_index_offset: -12,
            second_chroma_qp_index_offset: 12,
            output_index: 16,
            frame_num: 0xFFFF,
            weighted_bipred_idc: 2,
            mbaff: true,
            second_field: true,
            ..H264PicInfo::default()
        };
        info.scaling_4x4[5][15] = 1;
        info.scaling_8x8[0][0] = 255;
        assert_eq!(H264PicInfo::parse(&info.encode()), Some(info));
    }

    #[test]
    fn short_data_is_refused() {
        assert_eq!(H264PicInfo::parse(&[0u8; 0x2D3]), None);
        assert!(H264PicInfo::parse(&[0u8; 0x2D4]).is_some());
    }
}
