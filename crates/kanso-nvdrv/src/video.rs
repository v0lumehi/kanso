//! The platform video decoder under NVDEC: the input is a complete compressed frame, the output a planar picture.

use alloc::vec::Vec;

/// The codecs of NVDEC. Values are the codec ids of the NVDEC register `SetCodecID` are NOT implied: the
/// NVDEC engine maps its register value to this enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// H.264. The data is Annex B: start codes, then SPS, PPS and the slices of one frame.
    H264,
    /// VP8. The data is one complete VP8 frame (frame header and partitions).
    Vp8,
    /// VP9. The data is one complete VP9 frame (uncompressed header, compressed header, tiles).
    Vp9,
}

/// A decoded picture, planar YUV 4:2:0 or semi-planar NV12 with 8 bits per sample.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecodedFrame {
    /// Width of the picture in pixels (the luma plane).
    pub width: u32,
    /// Height of the picture in pixels (the luma plane).
    pub height: u32,
    /// Luma, `luma_stride` bytes per row, `height` rows.
    pub luma: Vec<u8>,
    pub luma_stride: u32,
    /// Cb and Cr, `chroma_stride` bytes per row, `(height + 1) / 2` rows each (empty when [`Self::uv`] is used).
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
    /// Optional interleaved NV12 chroma plane (`U, V` pairs; `chroma_stride` bytes per row, `(height + 1) / 2`
    /// rows). When non-empty, `cb` and `cr` are unused.
    pub uv: Vec<u8>,
    pub chroma_stride: u32,
}

/// Why a frame was not decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The platform has no decoder for this codec.
    Unsupported,
    /// The decoder refused the data. The value is the error of the decoder (for Switch 2 viddec a Horizon result code).
    Failed(i32),
}
