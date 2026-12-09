//! VP8: the frame tag is written again from the picture info of NVDEC.
//!
//! A VP8 frame begins with a tag of 3 bytes (10 bytes in a key frame: start code and size follow), then the
//! first partition (frame header and macroblock modes) and the token partitions (RFC 6386 section 9.1). The
//! SDK gives NVDEC the frame without the tag; the values of the tag are in the picture info. The hardware
//! reads the frame header in the first partition itself, and so does a bitstream decoder, so nothing else is
//! needed. Method: Ryujinx `Ryujinx.Graphics.Nvdec.FFmpeg/Vp8/Decoder.cs` and
//! `Ryujinx.Graphics.Nvdec/Types/Vp8/PictureInfo.cs` (MIT); struct `nvdec_vp8_pic_s` of NVIDIA open-gpu-doc
//! `nvdec_drv.h` (MIT).
//!
//! The tag always says "show this frame": the decoder then gives every picture, and the SDK decides which
//! one it shows.

use alloc::vec::Vec;

use super::regs::{SET_DRV_PIC_SETUP_OFFSET, SET_IN_BUF_BASE_OFFSET};
use super::{Cx, Fail, MAX_BITSTREAM};
use crate::video::Codec;

/// How many bytes of the picture info the engine reads (`nvdec_vp8_pic_s`).
pub const PIC_INFO_SIZE: usize = 0xC0;

const OFF_WIDTH: usize = 0x38;
const OFF_HEIGHT: usize = 0x3A;
const OFF_KEY_FRAME: usize = 0x3C;
const OFF_VERSION: usize = 0x3D;
const OFF_FIRST_PART_SIZE: usize = 0x40;
const OFF_VLD_BUFFER_SIZE: usize = 0x48;

/// The picture index of the output surface (Ryujinx `Vp8Decoder.cs`; 0 to 2 are the references).
const CURRENT_PICTURE: u32 = 3;

/// The start code of a key frame.
const START_CODE: [u8; 3] = [0x9D, 0x01, 0x2A];

/// The picture info of one VP8 frame (the fields that the engine needs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vp8PicInfo {
    pub width: u16,
    pub height: u16,
    pub key_frame: bool,
    /// `version`: the profile of the stream (0 to 3).
    pub version: u8,
    /// `firstPartSize`: bytes of the first partition.
    pub first_part_size: u32,
    /// `VLDBufferSize`: bytes in the bitstream buffer.
    pub stream_len: u32,
}

impl Vp8PicInfo {
    /// Reads the picture info from the bytes of the struct. `None` when `data` is too short.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let data = data.get(..PIC_INFO_SIZE)?;
        let u16_at = |o: usize| Some(u16::from_le_bytes([*data.get(o)?, *data.get(o + 1)?]));
        let u32_at = |o: usize| Some(u32::from(u16_at(o)?) | u32::from(u16_at(o + 2)?) << 16);
        Some(Self {
            width: u16_at(OFF_WIDTH)?,
            height: u16_at(OFF_HEIGHT)?,
            key_frame: *data.get(OFF_KEY_FRAME)? != 0,
            version: *data.get(OFF_VERSION)?,
            first_part_size: u32_at(OFF_FIRST_PART_SIZE)?,
            stream_len: u32_at(OFF_VLD_BUFFER_SIZE)?,
        })
    }

    /// The bytes of the struct with these values, for tests and for tools that replay a stream.
    pub fn encode(&self) -> Vec<u8> {
        let mut data = alloc::vec![0u8; PIC_INFO_SIZE];
        let mut put = |offset: usize, bytes: &[u8]| {
            if let Some(slot) = data.get_mut(offset..offset + bytes.len()) {
                slot.copy_from_slice(bytes);
            }
        };
        put(OFF_WIDTH, &self.width.to_le_bytes());
        put(OFF_HEIGHT, &self.height.to_le_bytes());
        put(OFF_KEY_FRAME, &[u8::from(self.key_frame), self.version]);
        put(OFF_FIRST_PART_SIZE, &self.first_part_size.to_le_bytes());
        put(OFF_VLD_BUFFER_SIZE, &self.stream_len.to_le_bytes());
        data
    }

    /// The frame tag: 3 bytes, and for a key frame the start code and the size (no scaling).
    pub fn frame_tag(&self) -> Vec<u8> {
        // Bit 0: 0 for a key frame. Bits 1-3: version. Bit 4: show_frame. Bits 5-23: first_part_size.
        let tag = u32::from(!self.key_frame)
            | u32::from(self.version & 7) << 1
            | 1 << 4
            | (self.first_part_size & 0x7_FFFF) << 5;
        let mut out = tag.to_le_bytes().get(..3).map(<[u8]>::to_vec).unwrap_or_default();
        if self.key_frame {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(&(self.width & 0x3FFF).to_le_bytes());
            out.extend_from_slice(&(self.height & 0x3FFF).to_le_bytes());
        }
        out
    }

    /// `true` when `bitstream` already begins with the frame tag of this picture: the key frame bit, the
    /// version and the size of the first partition are those of the info, and a key frame has its start
    /// code.
    pub fn has_frame_tag(&self, bitstream: &[u8]) -> bool {
        let Some(&[b0, b1, b2]) = bitstream.first_chunk::<3>() else {
            return false;
        };
        let tag = u32::from_le_bytes([b0, b1, b2, 0]);
        let same = (tag & 1 == 0) == self.key_frame
            && (tag >> 1) & 7 == u32::from(self.version & 7)
            && tag >> 5 == self.first_part_size & 0x7_FFFF;
        same && (!self.key_frame || bitstream.get(3..6) == Some(&START_CODE[..]))
    }
}

/// What the engine keeps for VP8 between pictures.
#[derive(Default)]
pub struct Vp8State {
    /// The form of the bitstream of the picture before (`true`: complete frames), to log a change once.
    complete: Option<bool>,
}

/// Decodes the VP8 picture that the registers describe.
pub(crate) fn decode(state: &mut Vp8State, cx: &mut Cx<'_>) {
    let Some(raw) = cx.read_buffer(SET_DRV_PIC_SETUP_OFFSET, PIC_INFO_SIZE) else {
        return cx.fail(Fail::PicInfo, format_args!("VP8: cannot read the picture info"));
    };
    cx.dump("picinfo", &raw);
    let Some(info) = Vp8PicInfo::parse(&raw) else {
        return;
    };
    let len = info.stream_len as usize;
    if len == 0 || len > MAX_BITSTREAM {
        return cx.fail(Fail::Bitstream, format_args!("VP8: bitstream size {len}"));
    }
    let Some(bitstream) = cx.read_buffer(SET_IN_BUF_BASE_OFFSET, len) else {
        return cx.fail(Fail::Bitstream, format_args!("VP8: cannot read {len} bytes of bitstream"));
    };
    cx.dump("bitstream", &bitstream);

    let complete = info.has_frame_tag(&bitstream);
    if state.complete != Some(complete) {
        state.complete = Some(complete);
        let form =
            if complete { "complete frames, passed on unchanged" } else { "frames without tag, the tag is rebuilt" };
        cx.host.log(format_args!("NVDEC: VP8 bitstream buffer holds {form}"));
    }
    let frame = if complete {
        bitstream
    } else {
        let mut frame = info.frame_tag();
        frame.extend_from_slice(&bitstream);
        frame
    };
    cx.dump("vp8", &frame);
    let luma = cx.regs.picture_luma(CURRENT_PICTURE);
    let outcome = cx.decode(Codec::Vp8, &frame, luma);
    let (kind, width, height) = (if info.key_frame { "key" } else { "inter" }, info.width, info.height);
    cx.note(format_args!("vp8 {kind} frame {width}x{height}, {} bytes: {outcome}", frame.len()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_tag_of_a_key_frame() {
        let info =
            Vp8PicInfo { width: 640, height: 360, key_frame: true, version: 0, first_part_size: 0x1234, stream_len: 9 };
        // 0x1234 << 5 = 0x24680; | show_frame (0x10) = 0x24690.
        assert_eq!(info.frame_tag(), [0x90, 0x46, 0x02, 0x9D, 0x01, 0x2A, 0x80, 0x02, 0x68, 0x01]);
        assert_eq!(Vp8PicInfo::parse(&info.encode()), Some(info));
        assert!(info.has_frame_tag(&info.frame_tag()));
        assert!(!info.has_frame_tag(&[0x90, 0x46, 0x02, 0, 0, 0]));
    }

    #[test]
    fn frame_tag_of_an_inter_frame() {
        let info = Vp8PicInfo { key_frame: false, version: 1, first_part_size: 3, ..Vp8PicInfo::default() };
        // 1 | 1 << 1 | 1 << 4 | 3 << 5 = 0x73.
        assert_eq!(info.frame_tag(), [0x73, 0, 0]);
        assert!(info.has_frame_tag(&[0x73, 0, 0, 9]));
        assert!(!info.has_frame_tag(&[0x53, 0, 0, 9]));
        assert!(!info.has_frame_tag(&[0x73]));
    }
}
