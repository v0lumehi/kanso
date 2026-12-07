//! Pure-Rust ZBIC-to-Zstandard frame transcoder for Nintendo Switch 2 (SDK 22+) NSO segments.
//!
//! Derived from the ZBIC format specification and MIT-licensed reference design in
//! `Olmectron/nx2-relink` (`tools/zbic.py`): ZBIC replaces Zstandard's 4-byte frame magic and
//! rewrites FSE probability count tables via mixed-radix binary interpolative coding while leaving
//! all compressed bitstreams intact.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const ZBIC_MAGIC: &[u8; 4] = b"ZBIC";
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const BLOCK_MOST: usize = 128 << 10;

struct Digits<'a> {
    data: &'a [u8],
    left: usize,
    value: u64,
}

impl<'a> Digits<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut d = Self {
            data,
            left: data.len(),
            value: 0,
        };
        d.fill();
        d
    }

    fn fill(&mut self) {
        while self.left > 0 && self.value < (1u64 << 40) {
            self.left -= 1;
            self.value = (self.value << 8) | (self.data[self.left] as u64);
        }
    }

    fn digit(&mut self, radix: u64) -> u64 {
        let d = self.value % radix;
        self.value /= radix;
        self.fill();
        d
    }
}

fn collect_middles(low: usize, high: usize, out: &mut Vec<(usize, usize, usize)>) {
    if high - low >= 2 {
        let mid = (low + high) / 2;
        out.push((low, mid, high));
        collect_middles(mid, high, out);
        collect_middles(low, mid, out);
    }
}

fn parse_zbic_table(data: &[u8], max_sym: usize) -> Result<(Vec<i32>, u32, usize), String> {
    if data.is_empty() {
        return Err(String::from("ZBIC FSE table truncated"));
    }
    let more = (data[0] & 0x7F) as usize;
    let shifted = if (data[0] >> 7) != 0 { 1i32 } else { 0i32 };
    if 1 + more > data.len() {
        return Err(String::from("ZBIC FSE table exceeds input bounds"));
    }

    let mut d = Digits::new(&data[1..1 + more]);
    let last_symbol = (d.digit(52) + 1) as usize;
    if last_symbol > max_sym {
        return Err(format!(
            "ZBIC table has too many symbols ({last_symbol} > {max_sym})"
        ));
    }
    let log = (d.digit(8) + 5) as u32;
    let whole = 1u64 << log;
    let total = d.digit(whole)
        + 1
        + if shifted != 0 {
            (last_symbol + 1) as u64
        } else {
            0
        };

    let mut span = 2usize;
    while span <= last_symbol {
        span *= 2;
    }

    let mut order = Vec::with_capacity(span);
    collect_middles(0, span, &mut order);

    let mut sums = vec![0u64; span + 1];
    sums[span] = total;
    for (low, mid, high) in order {
        let a = sums[low];
        let b = sums[high];
        sums[mid] = if a != b { a + d.digit(b - a + 1) } else { a };
    }
    if sums[1] != 0 {
        let _ = d.digit(sums[1] + 1);
    }

    let mut counts = Vec::with_capacity(last_symbol + 1);
    let mut abs_sum = 0u64;
    let mut min_cnt = i32::MAX;
    for k in 0..=last_symbol {
        let diff = (sums[k + 1] as i64) - (sums[k] as i64) - (shifted as i64);
        let c = diff as i32;
        abs_sum += c.unsigned_abs() as u64;
        if c < min_cnt {
            min_cnt = c;
        }
        counts.push(c);
    }

    if d.left != 0 || abs_sum != whole || min_cnt < -1 {
        return Err(String::from("ZBIC FSE table counts failed validation"));
    }

    Ok((counts, log, 1 + more))
}

/// Encodes an FSE probability table using the standard RFC 8878 §4.1.1 bitstream layout.
pub fn write_standard_fse_table(counts: &[i32], log: u32) -> Result<Vec<u8>, String> {
    if !(5..=15).contains(&log) {
        return Err(String::from("ZBIC FSE table log out of range"));
    }
    struct BitWriter {
        buf: u64,
        used: u32,
        out: Vec<u8>,
    }
    impl BitWriter {
        fn put(&mut self, value: u32, n: u32) {
            self.buf |= (value as u64) << self.used;
            self.used += n;
            while self.used >= 8 {
                self.out.push((self.buf & 0xFF) as u8);
                self.buf >>= 8;
                self.used -= 8;
            }
        }
        fn finish(mut self) -> Vec<u8> {
            if self.used > 0 {
                self.out.push((self.buf & 0xFF) as u8);
            }
            self.out
        }
    }

    let mut bw = BitWriter {
        buf: (log - 5) as u64,
        used: 4,
        out: Vec::with_capacity(32),
    };

    let mut remaining = (1i32 << log) + 1;
    let mut threshold = 1i32 << log;
    let mut width = log + 1;
    let mut k = 0usize;

    while remaining > 1 {
        let Some(&count) = counts.get(k) else {
            return Err(String::from(
                "ZBIC FSE counts exhausted before remaining probability reached 1",
            ));
        };
        k += 1;
        let value = count + 1;
        let limit = 2 * threshold - 1 - remaining;
        if value < limit {
            bw.put(value as u32, width.saturating_sub(1));
        } else if value < threshold {
            bw.put(value as u32, width);
        } else {
            bw.put((value + limit) as u32, width);
        }
        remaining -= count.abs();
        if remaining < 1 {
            return Err(String::from("ZBIC FSE counts exceed probability total"));
        }
        while remaining < threshold && width > 1 {
            width -= 1;
            threshold >>= 1;
        }
        if count == 0 {
            let mut run = 0usize;
            while k + run < counts.len() && counts[k + run] == 0 {
                run += 1;
            }
            k += run;
            while run >= 3 {
                bw.put(3, 2);
                run -= 3;
            }
            bw.put(run as u32, 2);
        }
    }

    Ok(bw.finish())
}

const LIT_SIZES: [(usize, u32); 4] = [(3, 10), (3, 10), (4, 14), (5, 18)];

fn read_le_u64(data: &[u8], len: usize) -> u64 {
    let mut v = 0u64;
    for (i, &b) in data.iter().take(len).enumerate() {
        v |= (b as u64) << (i * 8);
    }
    v
}

fn transcode_literals(data: &[u8], out: &mut Vec<u8>) -> Result<usize, String> {
    if data.is_empty() {
        return Err(String::from("ZBIC literals header missing"));
    }
    let kind = (data[0] & 3) as usize;
    let mut form = ((data[0] >> 2) & 3) as usize;

    if kind < 2 {
        let head = if form == 0 || form == 2 {
            1usize
        } else if form == 1 {
            2usize
        } else {
            3usize
        };
        if head > data.len() {
            return Err(String::from("ZBIC uncompressed literals header truncated"));
        }
        let val = read_le_u64(data, head);
        let size = (val >> if head == 1 { 3 } else { 4 }) as usize;
        let stop = head + if kind == 0 { size } else { 1 };
        if stop > data.len() {
            return Err(String::from("ZBIC uncompressed literals payload truncated"));
        }
        out.extend_from_slice(&data[..stop]);
        return Ok(stop);
    }

    let (head, bits) = LIT_SIZES[form];
    if head > data.len() {
        return Err(String::from("ZBIC compressed literals header truncated"));
    }
    let v = read_le_u64(data, head);
    let mask = (1u64 << bits) - 1;
    let unpacked = ((v >> 4) & mask) as usize;
    let packed = ((v >> (4 + bits)) & mask) as usize;
    let stop = head + packed;
    if stop > data.len() {
        return Err(String::from("ZBIC compressed literals exceed block bounds"));
    }

    let mut body = data[head..stop].to_vec();
    if kind == 2 && !body.is_empty() && body[0] < 128 {
        let n = body[0] as usize;
        if 1 + n > body.len() {
            return Err(String::from("ZBIC Huffman weights truncated"));
        }
        let (counts, log, took) = parse_zbic_table(&body[1..1 + n], 255)?;
        let std_table = write_standard_fse_table(&counts, log)?;
        let weights_len = std_table.len() + (n - took);
        if weights_len > 127 {
            return Err(String::from("Standard Huffman weights exceed 127 bytes"));
        }
        let mut rebuilt = Vec::with_capacity(1 + weights_len + (body.len() - (1 + n)));
        rebuilt.push(weights_len as u8);
        rebuilt.extend_from_slice(&std_table);
        rebuilt.extend_from_slice(&body[1 + took..]);
        body = rebuilt;
    }

    while form > 0 && form < 3 && (unpacked.max(body.len()) >> LIT_SIZES[form].1) != 0 {
        form += 1;
    }
    let (out_head, out_bits) = LIT_SIZES[form];
    if (unpacked.max(body.len()) >> out_bits) != 0 {
        return Err(String::from("ZBIC literals exceed Zstd header capacity"));
    }

    let hdr_val = (kind as u64)
        | ((form as u64) << 2)
        | ((unpacked as u64) << 4)
        | ((body.len() as u64) << (4 + out_bits));
    for i in 0..out_head {
        out.push(((hdr_val >> (i * 8)) & 0xFF) as u8);
    }
    out.extend_from_slice(&body);
    Ok(stop)
}

fn transcode_block(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len() + 32);
    let mut at = transcode_literals(data, &mut out)?;
    if at >= data.len() {
        return Err(String::from("ZBIC block sequences header missing"));
    }

    let b0 = data[at];
    let n = if b0 < 128 {
        1usize
    } else if b0 < 255 {
        2usize
    } else {
        3usize
    };
    if at + n > data.len() {
        return Err(String::from("ZBIC sequences count truncated"));
    }
    out.extend_from_slice(&data[at..at + n]);
    at += n;

    if b0 != 0 {
        if at >= data.len() {
            return Err(String::from("ZBIC sequence compression modes missing"));
        }
        let modes = data[at];
        out.push(modes);
        at += 1;

        for (shift, max_sym) in [(6u32, 35usize), (4, 31), (2, 52)] {
            let mode = (modes >> shift) & 3;
            if mode == 1 {
                if at >= data.len() {
                    return Err(String::from("ZBIC RLE sequence symbol missing"));
                }
                out.push(data[at]);
                at += 1;
            } else if mode == 2 {
                let (counts, log, took) = parse_zbic_table(&data[at..], max_sym)?;
                out.extend_from_slice(&write_standard_fse_table(&counts, log)?);
                at += took;
            }
        }
    }

    if at > data.len() {
        return Err(String::from("ZBIC block sequences exceed block bounds"));
    }
    out.extend_from_slice(&data[at..]);
    Ok(out)
}

/// Converts a sequence of `ZBIC` frames (from a Nintendo Switch 2 NSO segment) into
/// standard `ZSTD` frames decodable by any RFC 8878 decompressor.
pub fn zbic_to_zstd(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len() + 64);
    let mut at = 0usize;

    while at < data.len() {
        if at + 5 > data.len() || &data[at..at + 4] != ZBIC_MAGIC {
            return Err(format!("Missing ZBIC frame header at offset {at:#x}"));
        }
        let flags = data[at + 4];
        let one_segment = ((flags >> 5) & 1) as usize;
        let dict_id = [0usize, 1, 2, 4][(flags & 3) as usize];
        let fcs = [if one_segment != 0 { 1usize } else { 0 }, 2, 4, 8][(flags >> 6) as usize];
        let head = 1 + (1 - one_segment) + dict_id + fcs;
        if at + 4 + head > data.len() {
            return Err(String::from("ZBIC frame descriptor truncated"));
        }

        out.extend_from_slice(&ZSTD_MAGIC);
        out.extend_from_slice(&data[at + 4..at + 4 + head]);
        at += 4 + head;

        loop {
            if at + 3 > data.len() {
                return Err(String::from("ZBIC block header truncated"));
            }
            let h = u32::from_le_bytes([data[at], data[at + 1], data[at + 2], 0]);
            let last = h & 1;
            let kind = (h >> 1) & 3;
            let size = (h >> 3) as usize;
            let n = if kind == 1 { 1 } else { size };
            if kind == 3 || at + 3 + n > data.len() {
                return Err(String::from("ZBIC block exceeds input bounds"));
            }
            if kind == 2 {
                let body = transcode_block(&data[at + 3..at + 3 + size])?;
                if body.len() > BLOCK_MOST {
                    return Err(String::from("Transcoded Zstd block exceeds 128 KiB limit"));
                }
                let bh = ((body.len() as u32) << 3) | (2 << 1) | last;
                out.extend_from_slice(&bh.to_le_bytes()[..3]);
                out.extend_from_slice(&body);
            } else {
                out.extend_from_slice(&data[at..at + 3 + n]);
            }
            at += 3 + n;
            if last != 0 {
                break;
            }
        }

        if (flags & 4) != 0 {
            if at + 4 > data.len() {
                return Err(String::from("ZBIC frame checksum truncated"));
            }
            out.extend_from_slice(&data[at..at + 4]);
            at += 4;
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_magic() {
        let err = zbic_to_zstd(b"NOPE1234").unwrap_err();
        assert!(err.contains("Missing ZBIC"));
    }

    #[test]
    fn transcodes_raw_block_frame_preserving_payload_and_checksum() {
        // ZBIC frame: flags=0x24 (single-segment 1B FCS + 4B content checksum), fcs=5
        // raw block: last=1, kind=0, size=5 -> (5 << 3) | 1 = 0x29 -> [0x29, 0x00, 0x00]
        let mut src = Vec::new();
        src.extend_from_slice(b"ZBIC");
        src.push(0x24);
        src.push(5);
        src.extend_from_slice(&[0x29, 0x00, 0x00]);
        src.extend_from_slice(b"HELLO");
        src.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);

        let out = zbic_to_zstd(&src).unwrap();
        assert_eq!(&out[0..4], &ZSTD_MAGIC);
        assert_eq!(&out[4..], &src[4..]);
    }

    #[test]
    fn writes_standard_fse_table_for_uniform_counts() {
        let counts = [4i32; 8]; // log=5 -> whole=32
        let bytes = write_standard_fse_table(&counts, 5).unwrap();
        assert!(!bytes.is_empty());

        // Malformed empty or short counts must return Err instead of panicking OOB
        assert!(write_standard_fse_table(&[], 5).is_err());
        assert!(write_standard_fse_table(&[4i32; 4], 5).is_err());
        assert!(write_standard_fse_table(&[40i32], 5).is_err());
    }
}
