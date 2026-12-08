//! The register file of NVDEC.
//!
//! The numbers are the method numbers that the command stream writes into THI `METHOD0`; the byte offset of
//! a register is the number times 4. Sources: NVIDIA open-gpu-doc `classes/video/clc5b0.h` (MIT; the
//! `NVC5B0_*` byte offsets, the layout is the same for the older NVDEC of the Tegra X1) and Ryujinx
//! `Ryujinx.Graphics.Nvdec/NvdecRegisters.cs` and `ApplicationId.cs` (MIT). The two sources agree.
//!
//! A register that holds an address holds the device address (IOVA) shifted right by 8 bits.

use crate::video::Codec;

/// Number of registers that the engine keeps (byte offsets 0 to 0x5FF).
pub const REG_COUNT: usize = 0x180;

/// `NOP` (byte offset 0x100).
pub const NOP: u32 = 0x40;
/// `SET_APPLICATION_ID` (0x200): the codec, see [`CodecId`].
pub const SET_APPLICATION_ID: u32 = 0x80;
/// `SET_WATCHDOG_TIMER` (0x204).
pub const SET_WATCHDOG_TIMER: u32 = 0x81;
/// `EXECUTE` (0x300): a write runs the decode of one picture.
pub const EXECUTE: u32 = 0xC0;
/// `SET_CONTROL_PARAMS` (0x400): codec type, error concealment and other flags.
pub const SET_CONTROL_PARAMS: u32 = 0x100;
/// `SET_DRV_PIC_SETUP_OFFSET` (0x404): the picture info struct of the codec.
pub const SET_DRV_PIC_SETUP_OFFSET: u32 = 0x101;
/// `SET_IN_BUF_BASE_OFFSET` (0x408): the bitstream buffer.
pub const SET_IN_BUF_BASE_OFFSET: u32 = 0x102;
/// `SET_PICTURE_INDEX` (0x40C).
pub const SET_PICTURE_INDEX: u32 = 0x103;
/// `SET_SLICE_OFFSETS_BUF_OFFSET` (0x410).
pub const SET_SLICE_OFFSETS_BUF_OFFSET: u32 = 0x104;
/// `SET_COLOC_DATA_OFFSET` (0x414): co-located motion data, work memory of the hardware.
pub const SET_COLOC_DATA_OFFSET: u32 = 0x105;
/// `SET_HISTORY_OFFSET` (0x418).
pub const SET_HISTORY_OFFSET: u32 = 0x106;
/// `SET_DISPLAY_BUF_SIZE` (0x41C).
pub const SET_DISPLAY_BUF_SIZE: u32 = 0x107;
/// `SET_HISTOGRAM_OFFSET` (0x420).
pub const SET_HISTOGRAM_OFFSET: u32 = 0x108;
/// `SET_NVDEC_STATUS_OFFSET` (0x424): where the hardware writes its status struct.
pub const SET_NVDEC_STATUS_OFFSET: u32 = 0x109;
/// `SET_DISPLAY_BUF_LUMA_OFFSET` (0x428).
pub const SET_DISPLAY_BUF_LUMA_OFFSET: u32 = 0x10A;
/// `SET_DISPLAY_BUF_CHROMA_OFFSET` (0x42C).
pub const SET_DISPLAY_BUF_CHROMA_OFFSET: u32 = 0x10B;
/// `SET_PICTURE_LUMA_OFFSET0` (0x430): the luma plane of picture index 0; [`PICTURE_COUNT`] registers.
pub const SET_PICTURE_LUMA_OFFSET0: u32 = 0x10C;
/// `SET_PICTURE_CHROMA_OFFSET0` (0x474): the chroma plane of picture index 0; [`PICTURE_COUNT`] registers.
pub const SET_PICTURE_CHROMA_OFFSET0: u32 = 0x11D;
/// `SET_PIC_SCRATCH_BUF_OFFSET` (0x4B8).
pub const SET_PIC_SCRATCH_BUF_OFFSET: u32 = 0x12E;
/// `SET_EXTERNAL_MVBUFFER_OFFSET` (0x4BC).
pub const SET_EXTERNAL_MV_BUFFER_OFFSET: u32 = 0x12F;
/// `H264_SET_MBHIST_BUF_OFFSET` (0x500).
pub const H264_SET_MBHIST_BUF_OFFSET: u32 = 0x140;
/// `VP8_SET_PROB_DATA_OFFSET` (0x540).
pub const VP8_SET_PROB_DATA_OFFSET: u32 = 0x150;
/// `VP8_SET_HEADER_PARTITION_BUF_BASE_OFFSET` (0x544).
pub const VP8_SET_HEADER_PARTITION_BUF_BASE_OFFSET: u32 = 0x151;
/// `HEVC_SET_SCALING_LIST_OFFSET` (0x580); tile sizes, filter buffer, SAO buffer, slice info buffer and
/// slice group index follow (0x584 to 0x594).
pub const HEVC_SET_SCALING_LIST_OFFSET: u32 = 0x160;
/// `VP9_SET_PROB_TAB_BUF_OFFSET` (0x5C0).
pub const VP9_SET_PROB_TAB_BUF_OFFSET: u32 = 0x170;
/// `VP9_SET_CTX_COUNTER_BUF_OFFSET` (0x5C4).
pub const VP9_SET_CTX_COUNTER_BUF_OFFSET: u32 = 0x171;
/// `VP9_SET_SEGMENT_READ_BUF_OFFSET` (0x5C8).
pub const VP9_SET_SEGMENT_READ_BUF_OFFSET: u32 = 0x172;
/// `VP9_SET_SEGMENT_WRITE_BUF_OFFSET` (0x5CC).
pub const VP9_SET_SEGMENT_WRITE_BUF_OFFSET: u32 = 0x173;
/// `VP9_SET_TILE_SIZE_BUF_OFFSET` (0x5D0).
pub const VP9_SET_TILE_SIZE_BUF_OFFSET: u32 = 0x174;
/// `VP9_SET_COL_MVWRITE_BUF_OFFSET` (0x5D4).
pub const VP9_SET_COL_MV_WRITE_BUF_OFFSET: u32 = 0x175;
/// `VP9_SET_COL_MVREAD_BUF_OFFSET` (0x5D8).
pub const VP9_SET_COL_MV_READ_BUF_OFFSET: u32 = 0x176;
/// `VP9_SET_FILTER_BUFFER_OFFSET` (0x5DC).
pub const VP9_SET_FILTER_BUFFER_OFFSET: u32 = 0x177;

/// Number of output pictures that have a luma and a chroma register.
pub const PICTURE_COUNT: u32 = 17;

/// The codec in `SET_APPLICATION_ID` (`NVC5B0_SET_APPLICATION_ID_ID_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecId {
    /// MPEG-1 and MPEG-2 (1).
    Mpeg12,
    /// VC-1 (2).
    Vc1,
    /// H.264 (3).
    H264,
    /// MPEG-4 part 2 (4).
    Mpeg4,
    /// VP8 (5).
    Vp8,
    /// H.265 (7).
    Hevc,
    /// VP9 (9).
    Vp9,
    /// The H.265 parser (12).
    HevcParser,
    /// A value that the headers do not name.
    Unknown(u32),
}

impl CodecId {
    /// The codec of a register value.
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::Mpeg12,
            2 => Self::Vc1,
            3 => Self::H264,
            4 => Self::Mpeg4,
            5 => Self::Vp8,
            7 => Self::Hevc,
            9 => Self::Vp9,
            12 => Self::HevcParser,
            other => Self::Unknown(other),
        }
    }

    /// A short name for the log and for file names.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mpeg12 => "mpeg12",
            Self::Vc1 => "vc1",
            Self::H264 => "h264",
            Self::Mpeg4 => "mpeg4",
            Self::Vp8 => "vp8",
            Self::Hevc => "hevc",
            Self::Vp9 => "vp9",
            Self::HevcParser => "hevc_parser",
            Self::Unknown(_) => "unknown",
        }
    }

    /// The codec for the platform video decoder, when the decoder interface has it.
    pub fn codec(self) -> Option<Codec> {
        match self {
            Self::H264 => Some(Codec::H264),
            Self::Vp8 => Some(Codec::Vp8),
            Self::Vp9 => Some(Codec::Vp9),
            _ => None,
        }
    }
}

/// The device address in an address register.
pub fn iova(register: u32) -> u64 {
    u64::from(register) << 8
}

/// The values of the registers. A register that was not written is 0.
pub struct Registers {
    values: [u32; REG_COUNT],
}

impl Default for Registers {
    fn default() -> Self {
        Self { values: [0; REG_COUNT] }
    }
}

impl Registers {
    /// Keeps `value` in the register `method`. `false` when the engine has no such register.
    pub fn set(&mut self, method: u32, value: u32) -> bool {
        match self.values.get_mut(method as usize) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    /// The value of the register `method` (0 when the engine has no such register).
    pub fn get(&self, method: u32) -> u32 {
        self.values.get(method as usize).copied().unwrap_or(0)
    }

    /// The device address in the address register `method`.
    pub fn address(&self, method: u32) -> u64 {
        iova(self.get(method))
    }

    /// The codec that `SET_APPLICATION_ID` selects.
    pub fn codec_id(&self) -> CodecId {
        CodecId::from_raw(self.get(SET_APPLICATION_ID))
    }

    /// The device address of the luma plane of the picture `index`. `None` when the index has no register
    /// or the register was not set.
    pub fn picture_luma(&self, index: u32) -> Option<u64> {
        let address = (index < PICTURE_COUNT).then(|| self.address(SET_PICTURE_LUMA_OFFSET0 + index))?;
        (address != 0).then_some(address)
    }

    /// The device address of the chroma plane of the picture `index`. `None` when the index has no register.
    pub fn picture_chroma(&self, index: u32) -> Option<u64> {
        (index < PICTURE_COUNT).then(|| self.address(SET_PICTURE_CHROMA_OFFSET0 + index))
    }
}
