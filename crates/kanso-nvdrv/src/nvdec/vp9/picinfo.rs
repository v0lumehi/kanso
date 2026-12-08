//! The picture info of VP9 that the SDK writes for NVDEC (`SET_DRV_PIC_SETUP_OFFSET`).
//!
//! Layout: NVIDIA open-gpu-doc `classes/video/nvdec_drv.h`, struct `nvdec_vp9_pic_s` (MIT; names, types and
//! order of the members), and Ryujinx `Ryujinx.Graphics.Nvdec/Types/Vp9/PictureInfo.cs` (MIT; the byte
//! offsets on the Tegra X1). All values are little endian.
//!
//! The info has the values that the hardware needs to decode the tiles. It does NOT have what only the
//! reference handling of the stream needs (`show_frame`, `refresh_frame_flags`, the slot numbers of the
//! references, `frame_context_idx`, `refresh_frame_context`): the SDK does that work itself and gives the
//! hardware surfaces and complete probabilities.

use alloc::vec;
use alloc::vec::Vec;

/// How many bytes of the picture info the engine reads.
pub const PIC_INFO_SIZE: usize = 0x100;

const OFF_STREAM_LEN: usize = 0x30;
const OFF_ENCRYPTION: usize = 0x38;
const OFF_LAST_SIZE: usize = 0x48;
const OFF_GOLDEN_SIZE: usize = 0x50;
const OFF_ALT_SIZE: usize = 0x58;
const OFF_CURRENT_SIZE: usize = 0x60;
const OFF_FLAGS: usize = 0x68;
const OFF_SIGN_BIAS: usize = 0x6C;
const OFF_LF_LEVEL: usize = 0x70;
const OFF_LF_SHARPNESS: usize = 0x71;
const OFF_BASE_Q: usize = 0x72;
const OFF_Y_DC_DELTA_Q: usize = 0x73;
const OFF_UV_AC_DELTA_Q: usize = 0x74;
const OFF_UV_DC_DELTA_Q: usize = 0x75;
const OFF_LOSSLESS: usize = 0x76;
const OFF_TX_MODE: usize = 0x77;
const OFF_ALLOW_HP_MV: usize = 0x78;
const OFF_INTERP_FILTER: usize = 0x79;
const OFF_REFERENCE_MODE: usize = 0x7A;
const OFF_LOG2_TILE_COLS: usize = 0x7E;
const OFF_LOG2_TILE_ROWS: usize = 0x7F;
const OFF_SEG_ENABLED: usize = 0x80;
const OFF_SEG_UPDATE_MAP: usize = 0x81;
const OFF_SEG_TEMPORAL_UPDATE: usize = 0x82;
const OFF_SEG_ABS_DELTA: usize = 0x83;
const OFF_SEG_FEATURE_ENABLE: usize = 0x84;
const OFF_SEG_FEATURE_DATA: usize = 0xA4;
const OFF_LF_DELTA_ENABLED: usize = 0xE4;
const OFF_LF_REF_DELTAS: usize = 0xE5;
const OFF_LF_MODE_DELTAS: usize = 0xE9;

/// The value of [`Vp9PicInfo::interp_filter`] that means "each block names its filter".
pub const INTERP_FILTER_SWITCHABLE: u8 = 4;
/// The value of [`Vp9PicInfo::tx_mode`] that means "each block names its transform size".
pub const TX_MODE_SELECT: u8 = 4;

/// Size of a frame (`ref0_width` ... `framestride` of the struct). The pitches are not kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameSize {
    pub width: u16,
    pub height: u16,
}

/// The picture info of one VP9 frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vp9PicInfo {
    /// `stream_len`: bytes in the bitstream buffer.
    pub stream_len: u32,
    /// `sw_hdr_skip_length`: bytes at the start of the bitstream buffer that the hardware must skip.
    pub header_skip: u32,
    /// Sizes of the last, golden and alt-ref reference frames.
    pub ref_sizes: [FrameSize; 3],
    /// Size of the frame to decode.
    pub size: FrameSize,
    pub key_frame: bool,
    pub last_was_key_frame: bool,
    /// `resolutionChange`: the size is not the size of the frame before.
    pub size_changed: bool,
    pub error_resilient: bool,
    /// `prevShowFrame`: the frame before was shown.
    pub last_show_frame: bool,
    pub intra_only: bool,
    /// `refFrameSignBias`: index 1 is the last, 2 the golden, 3 the alt-ref reference.
    pub sign_bias: [bool; 4],
    pub lf_level: u8,
    pub lf_sharpness: u8,
    /// `qpYAc`: `base_q_idx`.
    pub base_q_idx: u8,
    pub y_dc_delta_q: i8,
    pub uv_ac_delta_q: i8,
    pub uv_dc_delta_q: i8,
    pub lossless: bool,
    /// `transform_mode`: 0 only 4x4, 1 up to 8x8, 2 up to 16x16, 3 up to 32x32, 4 select.
    pub tx_mode: u8,
    pub allow_high_precision_mv: bool,
    /// `mcomp_filter_type`: the 2 bit value of the frame header (0 smooth, 1 regular, 2 sharp, 3
    /// bilinear), or 4 for switchable (Ryujinx reads it so).
    pub interp_filter: u8,
    /// `comp_pred_mode`: 0 single reference, 1 compound reference, 2 select.
    pub reference_mode: u8,
    pub log2_tile_cols: u8,
    pub log2_tile_rows: u8,
    pub seg_enabled: bool,
    pub seg_update_map: bool,
    pub seg_temporal_update: bool,
    /// `segmentFeatureMode`: the feature values are absolute, not differences.
    pub seg_abs_delta: bool,
    /// Per segment: which of the 4 features (quantizer, loop filter, reference, skip) are on.
    pub seg_feature_enabled: [[bool; 4]; 8],
    pub seg_feature_data: [[i16; 4]; 8],
    /// `modeRefLfEnabled`.
    pub lf_delta_enabled: bool,
    pub lf_ref_deltas: [i8; 4],
    pub lf_mode_deltas: [i8; 2],
}

fn u16_at(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*data.get(offset)?, *data.get(offset + 1)?]))
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from(u16_at(data, offset)?) | u32::from(u16_at(data, offset + 2)?) << 16)
}

fn size_at(data: &[u8], offset: usize) -> Option<FrameSize> {
    Some(FrameSize { width: u16_at(data, offset)?, height: u16_at(data, offset + 2)? })
}

/// The features of one segment. NVIDIA's header has one byte per feature. Ryujinx reads the same 4 bytes
/// as a 32 bit mask with one bit per feature. Both are read: bytes 1 to 3 are 0 and byte 0 is above 1 only
/// in the form with the mask.
fn features_of(bytes: [u8; 4]) -> [bool; 4] {
    let [first, rest @ ..] = bytes;
    if first > 1 && rest == [0, 0, 0] {
        [first & 1 != 0, first & 2 != 0, first & 4 != 0, first & 8 != 0]
    } else {
        bytes.map(|b| b != 0)
    }
}

impl Vp9PicInfo {
    /// Reads the picture info from the bytes of the struct. `None` when `data` is too short.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let data = data.get(..PIC_INFO_SIZE)?;
        let byte = |offset: usize| data.get(offset).copied();
        let flag = |offset: usize| byte(offset).map(|b| b != 0);
        let signed = |offset: usize| byte(offset).map(|b| b as i8);
        let flags = byte(OFF_FLAGS)?;

        let mut info = Self {
            stream_len: u32_at(data, OFF_STREAM_LEN)?,
            header_skip: (u32_at(data, OFF_ENCRYPTION)? >> 10) & 0x3FFF,
            ref_sizes: [
                size_at(data, OFF_LAST_SIZE)?,
                size_at(data, OFF_GOLDEN_SIZE)?,
                size_at(data, OFF_ALT_SIZE)?,
            ],
            size: size_at(data, OFF_CURRENT_SIZE)?,
            key_frame: flags & 1 != 0,
            last_was_key_frame: flags & 2 != 0,
            size_changed: flags & 4 != 0,
            error_resilient: flags & 8 != 0,
            last_show_frame: flags & 0x10 != 0,
            intra_only: flags & 0x20 != 0,
            sign_bias: [false; 4],
            lf_level: byte(OFF_LF_LEVEL)?,
            lf_sharpness: byte(OFF_LF_SHARPNESS)?,
            base_q_idx: byte(OFF_BASE_Q)?,
            y_dc_delta_q: signed(OFF_Y_DC_DELTA_Q)?,
            uv_ac_delta_q: signed(OFF_UV_AC_DELTA_Q)?,
            uv_dc_delta_q: signed(OFF_UV_DC_DELTA_Q)?,
            lossless: flag(OFF_LOSSLESS)?,
            tx_mode: byte(OFF_TX_MODE)?,
            allow_high_precision_mv: flag(OFF_ALLOW_HP_MV)?,
            interp_filter: byte(OFF_INTERP_FILTER)?,
            reference_mode: byte(OFF_REFERENCE_MODE)?,
            log2_tile_cols: byte(OFF_LOG2_TILE_COLS)?,
            log2_tile_rows: byte(OFF_LOG2_TILE_ROWS)?,
            seg_enabled: flag(OFF_SEG_ENABLED)?,
            seg_update_map: flag(OFF_SEG_UPDATE_MAP)?,
            seg_temporal_update: flag(OFF_SEG_TEMPORAL_UPDATE)?,
            seg_abs_delta: flag(OFF_SEG_ABS_DELTA)?,
            seg_feature_enabled: [[false; 4]; 8],
            seg_feature_data: [[0; 4]; 8],
            lf_delta_enabled: flag(OFF_LF_DELTA_ENABLED)?,
            lf_ref_deltas: [0; 4],
            lf_mode_deltas: [0; 2],
        };
        for (i, bias) in info.sign_bias.iter_mut().enumerate() {
            *bias = flag(OFF_SIGN_BIAS + i)?;
        }
        for (segment, enabled) in info.seg_feature_enabled.iter_mut().enumerate() {
            let at = OFF_SEG_FEATURE_ENABLE + segment * 4;
            *enabled = features_of([byte(at)?, byte(at + 1)?, byte(at + 2)?, byte(at + 3)?]);
        }
        for (i, value) in info.seg_feature_data.iter_mut().flatten().enumerate() {
            *value = u16_at(data, OFF_SEG_FEATURE_DATA + i * 2)? as i16;
        }
        for (i, delta) in info.lf_ref_deltas.iter_mut().enumerate() {
            *delta = signed(OFF_LF_REF_DELTAS + i)?;
        }
        for (i, delta) in info.lf_mode_deltas.iter_mut().enumerate() {
            *delta = signed(OFF_LF_MODE_DELTAS + i)?;
        }
        Some(info)
    }

    /// The bytes of the struct with these values ([`PIC_INFO_SIZE`] bytes; what is not kept is 0; the
    /// segment features are written as one byte per feature). The reverse of [`Vp9PicInfo::parse`], for
    /// tests and for tools that replay a stream.
    pub fn encode(&self) -> Vec<u8> {
        let mut data = vec![0u8; PIC_INFO_SIZE];
        let mut put = |offset: usize, bytes: &[u8]| {
            if let Some(slot) = data.get_mut(offset..offset + bytes.len()) {
                slot.copy_from_slice(bytes);
            }
        };
        put(OFF_STREAM_LEN, &self.stream_len.to_le_bytes());
        put(OFF_ENCRYPTION, &((self.header_skip & 0x3FFF) << 10).to_le_bytes());
        let sizes = [OFF_LAST_SIZE, OFF_GOLDEN_SIZE, OFF_ALT_SIZE, OFF_CURRENT_SIZE];
        for (offset, size) in sizes.into_iter().zip(self.ref_sizes.iter().chain([&self.size])) {
            put(offset, &size.width.to_le_bytes());
            put(offset + 2, &size.height.to_le_bytes());
        }
        let flags = u8::from(self.key_frame)
            | u8::from(self.last_was_key_frame) << 1
            | u8::from(self.size_changed) << 2
            | u8::from(self.error_resilient) << 3
            | u8::from(self.last_show_frame) << 4
            | u8::from(self.intra_only) << 5;
        put(OFF_FLAGS, &[flags]);
        put(OFF_SIGN_BIAS, &self.sign_bias.map(u8::from));
        put(OFF_LF_LEVEL, &[self.lf_level, self.lf_sharpness, self.base_q_idx]);
        put(OFF_Y_DC_DELTA_Q, &[self.y_dc_delta_q as u8, self.uv_ac_delta_q as u8, self.uv_dc_delta_q as u8]);
        put(OFF_LOSSLESS, &[u8::from(self.lossless), self.tx_mode, u8::from(self.allow_high_precision_mv)]);
        put(OFF_INTERP_FILTER, &[self.interp_filter, self.reference_mode]);
        put(OFF_LOG2_TILE_COLS, &[self.log2_tile_cols, self.log2_tile_rows]);
        put(OFF_SEG_ENABLED, &[self.seg_enabled, self.seg_update_map, self.seg_temporal_update].map(u8::from));
        put(OFF_SEG_ABS_DELTA, &[u8::from(self.seg_abs_delta)]);
        for (segment, enabled) in self.seg_feature_enabled.iter().enumerate() {
            put(OFF_SEG_FEATURE_ENABLE + segment * 4, &enabled.map(u8::from));
        }
        for (i, value) in self.seg_feature_data.iter().flatten().enumerate() {
            put(OFF_SEG_FEATURE_DATA + i * 2, &value.to_le_bytes());
        }
        put(OFF_LF_DELTA_ENABLED, &[u8::from(self.lf_delta_enabled)]);
        put(OFF_LF_REF_DELTAS, &self.lf_ref_deltas.map(|d| d as u8));
        put(OFF_LF_MODE_DELTAS, &self.lf_mode_deltas.map(|d| d as u8));
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reads_the_documented_offsets() {
        let mut data = vec![0u8; PIC_INFO_SIZE];
        data[0x30..0x34].copy_from_slice(&70_000u32.to_le_bytes());
        data[0x60..0x64].copy_from_slice(&[0x80, 0x07, 0x38, 0x04]); // 1920 x 1080
        data[0x48..0x4C].copy_from_slice(&[0x00, 0x05, 0xD0, 0x02]); // 1280 x 720
        data[0x68] = 0x11; // key frame, the frame before was shown
        data[0x6F] = 1; // sign bias of the alt-ref reference
        data[0x70] = 12;
        data[0x71] = 3;
        data[0x72] = 60;
        data[0x73] = 0xFE; // -2
        data[0x75] = 5;
        data[0x77] = 4;
        data[0x79] = 4;
        data[0x7A] = 2;
        data[0x7E] = 2;
        data[0x80] = 1;
        data[0x84 + 4] = 1; // segment 1, feature 0 (byte form)
        data[0x84 + 4 + 3] = 1; // segment 1, feature 3
        data[0x84 + 8] = 6; // segment 2, features 1 and 2 (mask form)
        data[0xA4 + 8..0xA4 + 10].copy_from_slice(&(-20i16).to_le_bytes()); // segment 1, feature 0
        data[0xE4] = 1;
        data[0xE5] = 1;
        data[0xE8] = 0xFF; // -1
        data[0xEA] = 0xFD; // -3

        let info = Vp9PicInfo::parse(&data).unwrap();
        assert_eq!(info.stream_len, 70_000);
        assert_eq!(info.size, FrameSize { width: 1920, height: 1080 });
        assert_eq!(info.ref_sizes[0], FrameSize { width: 1280, height: 720 });
        assert!(info.key_frame && info.last_show_frame && !info.intra_only && !info.error_resilient);
        assert_eq!(info.sign_bias, [false, false, false, true]);
        assert_eq!((info.lf_level, info.lf_sharpness, info.base_q_idx), (12, 3, 60));
        assert_eq!((info.y_dc_delta_q, info.uv_ac_delta_q, info.uv_dc_delta_q), (-2, 0, 5));
        assert_eq!((info.tx_mode, info.interp_filter, info.reference_mode), (4, 4, 2));
        assert_eq!((info.log2_tile_cols, info.log2_tile_rows), (2, 0));
        assert!(info.seg_enabled && !info.seg_update_map);
        assert_eq!(info.seg_feature_enabled[1], [true, false, false, true]);
        assert_eq!(info.seg_feature_enabled[2], [false, true, true, false]);
        assert_eq!(info.seg_feature_data[1][0], -20);
        assert!(info.lf_delta_enabled);
        assert_eq!(info.lf_ref_deltas, [1, 0, 0, -1]);
        assert_eq!(info.lf_mode_deltas, [0, -3]);
    }

    #[test]
    fn encode_is_the_reverse_of_parse() {
        let info = Vp9PicInfo {
            stream_len: 5,
            header_skip: 18,
            ref_sizes: [FrameSize { width: 64, height: 48 }; 3],
            size: FrameSize { width: 640, height: 360 },
            intra_only: true,
            size_changed: true,
            sign_bias: [false, false, true, true],
            uv_ac_delta_q: -15,
            seg_feature_enabled: [[true, true, false, true]; 8],
            seg_feature_data: [[-255, 63, 3, 0]; 8],
            lf_ref_deltas: [1, 0, -1, -1],
            lf_mode_deltas: [-63, 63],
            ..Vp9PicInfo::default()
        };
        assert_eq!(Vp9PicInfo::parse(&info.encode()), Some(info));
        assert_eq!(Vp9PicInfo::parse(&[0u8; PIC_INFO_SIZE - 1]), None);
    }
}
