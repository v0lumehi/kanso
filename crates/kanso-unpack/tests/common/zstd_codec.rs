use kanso_unpack::{UnpackError, ZstdCodec, ZstdDStream};

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const MAX_ZSTD_BLOCK: usize = 128 * 1024;

/// Pure-Rust RFC 8878 encoder emitting Raw and RLE blocks.
///
/// Runs of `>= 8` identical bytes are encoded as `RLE_Block` (4 bytes total for up to 128 KiB),
/// keeping compressed frames strictly smaller than uncompressed inputs for realistic payloads.
pub fn zstd_compress_raw_rle(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&ZSTD_MAGIC);
    // FHD: Frame_Content_Size_Flag = 3 (8B FCS), Single_Segment_Flag = 1 => 0xE0
    out.push(0xE0);
    out.extend_from_slice(&(src.len() as u64).to_le_bytes());

    if src.is_empty() {
        write_block_hdr(&mut out, true, 0, 0);
        return out;
    }

    let mut blocks: Vec<(u8, &[u8])> = Vec::new();
    let mut i = 0usize;
    while i < src.len() {
        let b = src[i];
        let mut run = 1usize;
        while i + run < src.len() && run < MAX_ZSTD_BLOCK && src[i + run] == b {
            run += 1;
        }
        if run >= 8 {
            blocks.push((1, &src[i..i + run]));
            i += run;
            continue;
        }

        let start = i;
        while i < src.len() && (i - start) < MAX_ZSTD_BLOCK {
            let cur = src[i];
            let mut look = 1usize;
            while i + look < src.len() && look < 8 && src[i + look] == cur {
                look += 1;
            }
            if look >= 8 && i > start {
                break;
            }
            i += 1;
        }
        blocks.push((0, &src[start..i]));
    }

    for (idx, (btype, slice)) in blocks.iter().enumerate() {
        let last = idx + 1 == blocks.len();
        write_block_hdr(&mut out, last, *btype, slice.len());
        if *btype == 1 {
            out.push(slice[0]);
        } else {
            out.extend_from_slice(slice);
        }
    }
    out
}

fn write_block_hdr(out: &mut Vec<u8>, last: bool, btype: u8, size: usize) {
    let hdr = ((size as u32) << 3) | ((u32::from(btype) & 3) << 1) | u32::from(last);
    let b = hdr.to_le_bytes();
    out.extend_from_slice(&b[..3]);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum DecState {
    Magic(usize),
    Fhd,
    WindowDesc,
    Fcs { buf: [u8; 8], pos: usize, len: usize },
    BlockHdr { buf: [u8; 3], pos: usize },
    RawPayload { last: bool, rem: usize },
    RleByte { last: bool, rem: usize },
    RleEmit { last: bool, byte: u8, rem: usize },
    Checksum { rem: usize },
    Done,
}

pub struct TestZstdDStream {
    state: DecState,
    has_checksum: bool,
}

impl TestZstdDStream {
    pub fn new() -> Self {
        Self {
            state: DecState::Magic(0),
            has_checksum: false,
        }
    }
}

impl ZstdDStream for TestZstdDStream {
    fn reset(&mut self) -> Result<(), UnpackError> {
        self.state = DecState::Magic(0);
        self.has_checksum = false;
        Ok(())
    }

    fn decompress_step(
        &mut self,
        input: &[u8],
        in_pos: &mut usize,
        output: &mut [u8],
        out_pos: &mut usize,
    ) -> Result<bool, UnpackError> {
        loop {
            match self.state {
                DecState::Magic(pos) => {
                    if *in_pos >= input.len() {
                        return Ok(false);
                    }
                    let b = input[*in_pos];
                    *in_pos += 1;
                    if b != ZSTD_MAGIC[pos] {
                        return Err(UnpackError::Zstd(String::from("Invalid Zstd magic")));
                    }
                    if pos + 1 == 4 {
                        self.state = DecState::Fhd;
                    } else {
                        self.state = DecState::Magic(pos + 1);
                    }
                }
                DecState::Fhd => {
                    if *in_pos >= input.len() {
                        return Ok(false);
                    }
                    let fhd = input[*in_pos];
                    *in_pos += 1;
                    let fcs_flag = (fhd >> 6) & 3;
                    let single_seg = ((fhd >> 5) & 1) != 0;
                    self.has_checksum = ((fhd >> 2) & 1) != 0;
                    let did_flag = fhd & 3;
                    if did_flag != 0 {
                        return Err(UnpackError::Zstd(String::from("Unsupported dictionary ID")));
                    }
                    let fcs_len = match fcs_flag {
                        0 => usize::from(single_seg),
                        1 => 2,
                        2 => 4,
                        _ => 8,
                    };
                    if !single_seg {
                        self.state = DecState::WindowDesc;
                    } else if fcs_len > 0 {
                        self.state = DecState::Fcs {
                            buf: [0; 8],
                            pos: 0,
                            len: fcs_len,
                        };
                    } else {
                        self.state = DecState::BlockHdr { buf: [0; 3], pos: 0 };
                    }
                    // Save fcs_len if WindowDesc needed by re-parsing from fhd? Simpler: store via single_seg check:
                    if !single_seg && fcs_len != 0 {
                        // Only single_seg frames are emitted by our encoder, or fcs_flag==0 without single_seg
                        return Err(UnpackError::Zstd(String::from(
                            "Non-single-segment FCS not supported in test codec",
                        )));
                    }
                }
                DecState::WindowDesc => {
                    if *in_pos >= input.len() {
                        return Ok(false);
                    }
                    *in_pos += 1;
                    self.state = DecState::BlockHdr { buf: [0; 3], pos: 0 };
                }
                DecState::Fcs { mut buf, mut pos, len } => {
                    while pos < len && *in_pos < input.len() {
                        buf[pos] = input[*in_pos];
                        pos += 1;
                        *in_pos += 1;
                    }
                    if pos == len {
                        self.state = DecState::BlockHdr { buf: [0; 3], pos: 0 };
                    } else {
                        self.state = DecState::Fcs { buf, pos, len };
                        return Ok(false);
                    }
                }
                DecState::BlockHdr { mut buf, mut pos } => {
                    while pos < 3 && *in_pos < input.len() {
                        buf[pos] = input[*in_pos];
                        pos += 1;
                        *in_pos += 1;
                    }
                    if pos < 3 {
                        self.state = DecState::BlockHdr { buf, pos };
                        return Ok(false);
                    }
                    let hdr = u32::from_le_bytes([buf[0], buf[1], buf[2], 0]);
                    let last = (hdr & 1) != 0;
                    let btype = (hdr >> 1) & 3;
                    let size = (hdr >> 3) as usize;
                    match btype {
                        0 => self.state = DecState::RawPayload { last, rem: size },
                        1 => self.state = DecState::RleByte { last, rem: size },
                        _ => {
                            return Err(UnpackError::Zstd(format!(
                                "Unsupported test block type {btype}"
                            )))
                        }
                    }
                }
                DecState::RawPayload { last, mut rem } => {
                    if rem == 0 {
                        self.state = next_after_block(last, self.has_checksum);
                        continue;
                    }
                    let avail_in = input.len() - *in_pos;
                    let avail_out = output.len() - *out_pos;
                    if avail_in == 0 || avail_out == 0 {
                        return Ok(false);
                    }
                    let n = rem.min(avail_in).min(avail_out);
                    output[*out_pos..*out_pos + n].copy_from_slice(&input[*in_pos..*in_pos + n]);
                    *in_pos += n;
                    *out_pos += n;
                    rem -= n;
                    if rem == 0 {
                        self.state = next_after_block(last, self.has_checksum);
                    } else {
                        self.state = DecState::RawPayload { last, rem };
                        return Ok(false);
                    }
                }
                DecState::RleByte { last, rem } => {
                    if *in_pos >= input.len() {
                        return Ok(false);
                    }
                    let byte = input[*in_pos];
                    *in_pos += 1;
                    self.state = DecState::RleEmit { last, byte, rem };
                }
                DecState::RleEmit { last, byte, mut rem } => {
                    if rem == 0 {
                        self.state = next_after_block(last, self.has_checksum);
                        continue;
                    }
                    let avail_out = output.len() - *out_pos;
                    if avail_out == 0 {
                        return Ok(false);
                    }
                    let n = rem.min(avail_out);
                    output[*out_pos..*out_pos + n].fill(byte);
                    *out_pos += n;
                    rem -= n;
                    if rem == 0 {
                        self.state = next_after_block(last, self.has_checksum);
                    } else {
                        self.state = DecState::RleEmit { last, byte, rem };
                        return Ok(false);
                    }
                }
                DecState::Checksum { mut rem } => {
                    let avail_in = input.len() - *in_pos;
                    if avail_in == 0 {
                        return Ok(false);
                    }
                    let n = rem.min(avail_in);
                    *in_pos += n;
                    rem -= n;
                    if rem == 0 {
                        self.state = DecState::Done;
                    } else {
                        self.state = DecState::Checksum { rem };
                        return Ok(false);
                    }
                }
                DecState::Done => return Ok(true),
            }
        }
    }
}

fn next_after_block(last: bool, has_checksum: bool) -> DecState {
    if !last {
        DecState::BlockHdr { buf: [0; 3], pos: 0 }
    } else if has_checksum {
        DecState::Checksum { rem: 4 }
    } else {
        DecState::Done
    }
}

/// Pure-Rust test `ZstdCodec`.
#[derive(Copy, Clone, Default)]
pub struct TestZstdCodec;

impl ZstdCodec for TestZstdCodec {
    type Stream = TestZstdDStream;

    fn decompress_into(&self, src: &[u8], dst: &mut [u8]) -> Result<usize, UnpackError> {
        let mut d = TestZstdDStream::new();
        let mut in_pos = 0usize;
        let mut out_pos = 0usize;
        loop {
            let done = d.decompress_step(src, &mut in_pos, dst, &mut out_pos)?;
            if done {
                return Ok(out_pos);
            }
            if in_pos >= src.len() {
                return Err(UnpackError::Zstd(String::from("Truncated Zstd frame")));
            }
            if out_pos >= dst.len() {
                return Err(UnpackError::Zstd(String::from("Zstd output buffer full")));
            }
        }
    }

    fn create_dstream(&self) -> Result<Self::Stream, UnpackError> {
        Ok(TestZstdDStream::new())
    }
}
