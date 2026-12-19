//! The H.264 byte stream (Annex B): NAL units with a start code before each.
//!
//! The engine gets the slices of a picture from the bitstream buffer of the game and makes one complete
//! access unit of them. Three forms of the input are read:
//! - Annex B (start codes) - what the video library of the SDK is known to give NVDEC (passed to the
//!   decoder as it is);
//! - NAL units with a 4 byte big endian length before each (the form in MP4 files);
//! - NAL units with nothing before them; then the slice offsets buffer of NVDEC says where each begins.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use super::bitwriter::START_CODE;

/// `true` when `data` begins with a start code (3 or 4 bytes).
pub fn has_start_code(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 1]) || data.starts_with(&START_CODE)
}

/// The NAL units of an Annex B stream: each item is one unit from its header byte to the byte before the
/// next start code (zero bytes at the end of a unit are kept).
pub fn nal_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut position = find_start_code(data, 0);
    core::iter::from_fn(move || {
        let start = position?;
        let next = find_start_code(data, start);
        position = next;
        let end = next.map_or(data.len(), |n| n - 3);
        data.get(start..end)
    })
}

/// The offset of the first byte after the next start code at or after `from`.
fn find_start_code(data: &[u8], from: usize) -> Option<usize> {
    let tail = data.get(from..)?;
    tail.windows(3).position(|w| w == [0, 0, 1]).map(|p| from + p + 3)
}

/// The id of the PPS that a slice NAL unit names (`pic_parameter_set_id` of the slice header, H.264 clause
/// 7.3.3). `None` when the unit is not a slice or is too short.
pub fn slice_pps_id(nal: &[u8]) -> Option<u32> {
    let (&header, payload) = nal.split_first()?;
    // 1: slice of a non-IDR picture, 2: slice data partition A, 5: slice of an IDR picture.
    if !matches!(header & 0x1F, 1 | 2 | 5) {
        return None;
    }
    let mut reader = BitReader::new(payload);
    reader.ue()?; // first_mb_in_slice
    reader.ue()?; // slice_type
    let id = reader.ue()?;
    (id <= 255).then_some(id)
}

/// `true` when `nal` is a B-slice (`slice_type % 5 == 1`, H.264 table 7-6).
pub fn slice_is_b(nal: &[u8]) -> bool {
    let Some((&header, payload)) = nal.split_first() else {
        return false;
    };
    if !matches!(header & 0x1F, 1 | 2 | 5) {
        return false;
    }
    let mut reader = BitReader::new(payload);
    let Some(_) = reader.ue() else { return false }; // first_mb_in_slice
    let Some(slice_type) = reader.ue() else { return false };
    (slice_type % 5) == 1
}

/// `true` when any slice NAL unit in an Annex B stream is a B-slice.
pub fn has_b_slice(annexb: &[u8]) -> bool {
    nal_units(annexb).any(slice_is_b)
}

/// The ids of the PPS that the slices of an Annex B stream name, each once, at most `MAX_PPS_IDS`.
pub fn pps_ids(annexb: &[u8]) -> Vec<u32> {
    let mut ids = Vec::new();
    for id in nal_units(annexb).filter_map(slice_pps_id) {
        if !ids.contains(&id) && ids.len() < MAX_PPS_IDS {
            ids.push(id);
        }
    }
    ids
}

/// How many different PPS the engine writes for one picture.
pub const MAX_PPS_IDS: usize = 4;

/// A bit mask of the NAL unit types in an Annex B stream (bit `n` for type `n`), for the trace.
pub fn nal_type_mask(annexb: &[u8]) -> u32 {
    nal_units(annexb).filter_map(|nal| nal.first()).fold(0, |mask, header| mask | 1 << (header & 0x1F))
}

/// `true` when `nal` is a stream-terminator NAL unit (10: End of Sequence, 11: End of Stream) appended
/// by Tegra NVDEC / NvMM after a picture.
fn is_stream_terminator(nal: &[u8]) -> bool {
    nal.first().is_some_and(|&hdr| matches!(hdr & 0x1F, 10 | 11))
}

/// Rewrites an Annex B bitstream so every kept NAL unit starts with a 4-byte [`START_CODE`] (`00 00 00 01`)
/// and Tegra stream-terminator NALs (types 10 and 11) are dropped.
fn normalize_annexb(bitstream: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bitstream.len() + 16);
    let mut position = find_start_code(bitstream, 0);
    while let Some(start) = position {
        let next = find_start_code(bitstream, start);
        position = next;
        let mut end = next.map_or(bitstream.len(), |n| n - 3);
        if next.is_some() && end > start && bitstream[end - 1] == 0 {
            end -= 1;
        }
        let Some(nal) = bitstream.get(start..end) else { continue };
        if nal.is_empty() || is_stream_terminator(nal) {
            continue;
        }
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(nal);
    }
    out
}

/// The bitstream of the game as an Annex B stream with 4-byte start codes (`00 00 00 01`) and without
/// trailing End-of-Sequence / End-of-Stream NAL units (types 10 and 11).
///
/// `slice_offsets` are the offsets of the slices in `bitstream` (from the slice offsets buffer); they are
/// used only when the stream has no start codes and no length prefixes.
pub fn to_annexb<'a>(bitstream: &'a [u8], slice_offsets: &[u32]) -> Cow<'a, [u8]> {
    if has_start_code(bitstream) {
        return Cow::Owned(normalize_annexb(bitstream));
    }
    if let Some(stream) = from_length_prefixed(bitstream) {
        return Cow::Owned(stream);
    }
    let mut out = Vec::with_capacity(bitstream.len() + START_CODE.len() * (slice_offsets.len() + 1));
    if offsets_are_usable(bitstream, slice_offsets) {
        let ends = slice_offsets.iter().skip(1).map(|&o| o as usize).chain([bitstream.len()]);
        for (&start, end) in slice_offsets.iter().zip(ends) {
            let nal = bitstream.get(start as usize..end).unwrap_or(&[]);
            if !is_stream_terminator(nal) {
                out.extend_from_slice(&START_CODE);
                out.extend_from_slice(nal);
            }
        }
    } else if !is_stream_terminator(bitstream) {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(bitstream);
    }
    Cow::Owned(out)
}

/// `true` when the offsets begin at 0, rise, and stay inside the stream.
fn offsets_are_usable(bitstream: &[u8], offsets: &[u32]) -> bool {
    offsets.first() == Some(&0)
        && offsets.windows(2).all(|pair| matches!(pair, [a, b] if a < b))
        && offsets.last().is_some_and(|&last| (last as usize) < bitstream.len())
}

/// Reads `data` as NAL units with a 4 byte big endian length before each. `None` when the lengths do not
/// fill the data exactly.
fn from_length_prefixed(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    let mut rest = data;
    let mut parsed_any = false;
    while !rest.is_empty() {
        let (prefix, tail) = rest.split_first_chunk::<4>()?;
        let length = u32::from_be_bytes(*prefix) as usize;
        if length == 0 || length > tail.len() {
            return None;
        }
        let (nal, after) = tail.split_at(length);
        parsed_any = true;
        if !is_stream_terminator(nal) {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(nal);
        }
        rest = after;
    }
    parsed_any.then_some(out)
}

/// Reads bits of a NAL unit payload; emulation prevention bytes are left out.
struct BitReader<'a> {
    data: &'a [u8],
    byte: usize,
    bit: u32,
    zeros: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, byte: 0, bit: 0, zeros: 0 }
    }

    fn bit(&mut self) -> Option<bool> {
        if self.bit == 0 && self.zeros >= 2 && self.data.get(self.byte) == Some(&3) {
            self.byte += 1;
            self.zeros = 0;
        }
        let value = *self.data.get(self.byte)?;
        let bit = (value >> (7 - self.bit)) & 1 != 0;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
            self.zeros = if value == 0 { self.zeros + 1 } else { 0 };
        }
        Some(bit)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let mut value = 1u32;
        for _ in 0..zeros {
            value = (value << 1) | u32::from(self.bit()?);
        }
        Some(value - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_units_are_split_at_start_codes() {
        let stream = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5];
        let units: Vec<&[u8]> = nal_units(&stream).collect();
        assert_eq!(units, [&[0x67, 1, 2][..], &[0x68, 3, 0][..], &[0x65, 4, 5][..]]);
        assert_eq!(nal_type_mask(&stream), 1 << 7 | 1 << 8 | 1 << 5);
        assert_eq!(nal_units(&[1, 2, 3]).count(), 0);
    }

    #[test]
    fn slice_names_its_pps() {
        // Header 0x65 (IDR slice), then ue(0) ue(7) ue(0): 1 0001000 1 -> 1000_1000 1...
        assert_eq!(slice_pps_id(&[0x65, 0x88, 0x80]), Some(0));
        // ue(0) ue(5) ue(3): 1 00110 00100 -> 1001_1000 100...
        assert_eq!(slice_pps_id(&[0x41, 0x98, 0x80]), Some(3));
        // An SPS is not a slice; a slice with no payload has no id.
        assert_eq!(slice_pps_id(&[0x67, 0x88, 0x80]), None);
        assert_eq!(slice_pps_id(&[0x65]), None);
        // first_mb_in_slice = 2^16 - 1 (16 zero bits, then 1 and 16 zero bits) puts two zero bytes into the
        // payload; the unit has an emulation prevention byte after them. Then ue(0) ue(1): 1 010.
        // Bits: 00000000 00000000 | (03) | 10000000 00000000 0 1 010 000
        assert_eq!(slice_pps_id(&[0x41, 0x00, 0x00, 0x03, 0x80, 0x00, 0x50]), Some(1));
    }

    #[test]
    fn stream_with_start_codes_is_normalized() {
        let stream = [0, 0, 1, 0x65, 0x88, 0x80];
        assert_eq!(&*to_annexb(&stream, &[]), [0, 0, 0, 1, 0x65, 0x88, 0x80]);
        assert_eq!(pps_ids(&stream), [0]);
    }

    #[test]
    fn nvmm_terminators_and_three_byte_start_codes_are_cleaned() {
        let stream = [
            0, 0, 1, 0x65, 0x88, 0x80, 0x7d, 0x5b, 0, 0, 0, 1, 0x0b, 0, 0, 0, 0, 0, 0, 1, 0x0b, 0, 0, 0, 0, 0, 0, 0, 1,
            0x0a, 0,
        ];
        assert_eq!(&*to_annexb(&stream, &[]), [0, 0, 0, 1, 0x65, 0x88, 0x80, 0x7d, 0x5b]);
    }

    #[test]
    fn length_prefixes_become_start_codes() {
        let stream = [0, 0, 0, 3, 0x65, 0x88, 0x80, 0, 0, 0, 2, 0x41, 0x9A];
        assert_eq!(&*to_annexb(&stream, &[]), [0, 0, 0, 1, 0x65, 0x88, 0x80, 0, 0, 0, 1, 0x41, 0x9A]);
    }

    #[test]
    fn bare_slices_are_split_with_the_offsets() {
        let stream = [0x65, 0x88, 0x80, 0x41, 0x98, 0x80];
        assert_eq!(&*to_annexb(&stream, &[0, 3]), [0, 0, 0, 1, 0x65, 0x88, 0x80, 0, 0, 0, 1, 0x41, 0x98, 0x80]);
        assert_eq!(pps_ids(&to_annexb(&stream, &[0, 3])), [0, 3]);
        // Offsets that do not fit are not used: one start code before all.
        assert_eq!(&*to_annexb(&stream, &[0, 9]), [0, 0, 0, 1, 0x65, 0x88, 0x80, 0x41, 0x98, 0x80]);
        assert_eq!(&*to_annexb(&stream, &[]), [0, 0, 0, 1, 0x65, 0x88, 0x80, 0x41, 0x98, 0x80]);
    }
}
