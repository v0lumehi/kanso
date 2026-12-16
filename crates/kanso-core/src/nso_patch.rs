//! Pure `#![no_std]` Nintendo Switch NSO0 decompressor and IPS/IPS32 patcher.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const NSO_HEADER_SIZE: usize = 0x100;

#[inline]
fn rd32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn wr32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn read_be(b: &[u8]) -> usize {
    let mut v = 0usize;
    for &byte in b {
        v = (v << 8) | byte as usize;
    }
    v
}

#[inline]
fn align16(v: usize) -> Option<usize> {
    v.checked_add(15).map(|x| x & !15usize)
}

/// Reads the 32-byte GNU Build ID from an NSO0 header (`>= 0x60` bytes).
pub fn read_nso_build_id(header: &[u8]) -> Option<[u8; 32]> {
    if header.len() < 0x60 || &header[0..4] != b"NSO0" {
        return None;
    }
    let mut id = [0u8; 32];
    id.copy_from_slice(&header[0x40..0x60]);
    Some(id)
}

/// Formats an NSO Build ID as uppercase hex, trimming trailing zero bytes (min 16 chars).
pub fn format_build_id_short(build_id: &[u8; 32]) -> String {
    let mut len = build_id.iter().rposition(|&b| b != 0).map_or(8, |idx| idx + 1);
    len = len.max(8);
    let mut out = String::with_capacity(len * 2);
    for &b in &build_id[..len] {
        out.push_str(&format!("{b:02X}"));
    }
    out
}

/// Matches an `.ips` or `.ips32` patch filename (or path) against an NSO Build ID,
/// mirroring Atmosphère and kaiHEN `nsoIpsNameMatchesBuildId`.
pub fn ips_name_matches_build_id(filename: &str, build_id: &[u8; 32]) -> bool {
    let name = filename.rsplit('/').next().unwrap_or(filename);
    let lower = name.to_ascii_lowercase();
    let stem = if let Some(s) = lower.strip_suffix(".ips32") {
        s
    } else if let Some(s) = lower.strip_suffix(".ips") {
        s
    } else {
        return false;
    };
    let bytes = stem.as_bytes();
    if bytes.len() < 2 || bytes.len() > 64 || (bytes.len() & 1) != 0 {
        return false;
    }
    let prefix_bytes = bytes.len() / 2;
    for i in 0..prefix_bytes {
        let Some(hi) = hex_val(bytes[i * 2]) else {
            return false;
        };
        let Some(lo) = hex_val(bytes[i * 2 + 1]) else {
            return false;
        };
        if ((hi << 4) | lo) != build_id[i] {
            return false;
        }
    }
    build_id[prefix_bytes..].iter().all(|&b| b == 0)
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct IpsRecord {
    address: usize, // offset relative to start of segments (NSO file offset - 0x100)
    data: Vec<u8>,
    repeat: Option<(usize, u8)>, // if Some((len, byte)), RLE fill
}

impl IpsRecord {
    fn len(&self) -> usize {
        match self.repeat {
            Some((len, _)) => len,
            None => self.data.len(),
        }
    }

    fn byte_at(&self, idx: usize) -> u8 {
        match self.repeat {
            Some((_, val)) => val,
            None => self.data[idx],
        }
    }
}

fn parse_ips_records(bytes: &[u8]) -> Option<Vec<IpsRecord>> {
    if bytes.len() < 8 {
        return None;
    }
    let ips32 = bytes.starts_with(b"IPS32");
    if !ips32 && !bytes.starts_with(b"PATCH") {
        return None;
    }
    let width = if ips32 { 4 } else { 3 };
    let term: &[u8] = if ips32 { b"EEOF" } else { b"EOF" };
    let mut cursor = 5usize;
    let mut out = Vec::new();

    while cursor + width <= bytes.len() {
        if &bytes[cursor..cursor + width] == term {
            cursor += width;
            if cursor == bytes.len() || bytes.len() - cursor == width {
                return Some(out);
            }
            return None;
        }
        let mut offset = read_be(&bytes[cursor..cursor + width]);
        cursor += width;
        if bytes.len() - cursor < 2 {
            return None;
        }
        let mut length = read_be(&bytes[cursor..cursor + 2]);
        cursor += 2;

        let mut rle_val: Option<u8> = None;
        let mut slice_start = cursor;
        if length == 0 {
            if bytes.len() - cursor < 3 {
                return None;
            }
            length = read_be(&bytes[cursor..cursor + 2]);
            rle_val = Some(bytes[cursor + 2]);
            cursor += 3;
        } else {
            if bytes.len() - cursor < length {
                return None;
            }
            cursor += length;
        }

        if length == 0 || offset.saturating_add(length) <= NSO_HEADER_SIZE {
            continue;
        }
        if offset < NSO_HEADER_SIZE {
            let skip = NSO_HEADER_SIZE - offset;
            offset += skip;
            length -= skip;
            if rle_val.is_none() {
                slice_start += skip;
            }
        }
        let address = offset - NSO_HEADER_SIZE;
        match rle_val {
            Some(val) => out.push(IpsRecord { address, data: Vec::new(), repeat: Some((length, val)) }),
            None => {
                out.push(IpsRecord { address, data: bytes[slice_start..slice_start + length].to_vec(), repeat: None })
            }
        }
    }
    None
}

/// Returns `(start, end)` flat byte ranges (relative to `.text` / `game_base`) touched by `patches`.
pub fn ips_patched_ranges(patches: &[&[u8]]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    for blob in patches {
        if let Some(records) = parse_ips_records(blob) {
            for rec in records {
                let len = rec.len();
                if len > 0 {
                    ranges.push((rec.address, rec.address.saturating_add(len)));
                }
            }
        }
    }
    ranges
}

/// Decompresses a raw LZ4 block (`src`) directly into `out`, returning `true` iff `out` was filled exactly.
pub fn lz4_decompress_block_into(src: &[u8], out: &mut [u8]) -> bool {
    if out.is_empty() {
        return true;
    }
    let mut pos = 0usize;
    let mut out_pos = 0usize;

    while pos < src.len() {
        let token = src[pos];
        pos += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                let Some(&extra) = src.get(pos) else {
                    return false;
                };
                pos += 1;
                let Some(next) = lit_len.checked_add(extra as usize) else {
                    return false;
                };
                lit_len = next;
                if extra != 255 {
                    break;
                }
            }
        }

        let (Some(src_end), Some(lit_end)) = (pos.checked_add(lit_len), out_pos.checked_add(lit_len)) else {
            return false;
        };
        if src_end > src.len() || lit_end > out.len() {
            return false;
        }
        out[out_pos..lit_end].copy_from_slice(&src[pos..src_end]);
        out_pos = lit_end;
        pos = src_end;

        if out_pos == out.len() || pos >= src.len() {
            break;
        }

        let (Some(&lo), Some(&hi)) = (src.get(pos), src.get(pos + 1)) else {
            return false;
        };
        pos += 2;
        let distance = (lo as usize) | ((hi as usize) << 8);
        if distance == 0 || distance > out_pos {
            return false;
        }

        let mut match_len = (token & 0x0F) as usize + 4;
        if (token & 0x0F) == 15 {
            loop {
                let Some(&extra) = src.get(pos) else {
                    return false;
                };
                pos += 1;
                let Some(next) = match_len.checked_add(extra as usize) else {
                    return false;
                };
                match_len = next;
                if extra != 255 {
                    break;
                }
            }
        }
        if out_pos.checked_add(match_len).is_none_or(|end| end > out.len()) {
            return false;
        }
        for _ in 0..match_len {
            out[out_pos] = out[out_pos - distance];
            out_pos += 1;
        }
    }

    out_pos == out.len()
}

/// Decompresses a raw LZ4 block (`src`) whose exact uncompressed length is `expected_len`.
pub fn lz4_decompress_block(src: &[u8], expected_len: usize) -> Option<Vec<u8>> {
    if expected_len == 0 {
        return Some(Vec::new());
    }
    let mut out = vec![0u8; expected_len];
    lz4_decompress_block_into(src, &mut out).then_some(out)
}

/// Applies one or more IPS / IPS32 patches directly to a Switch NSO0 binary, decompressing
/// only the segment(s) actually modified by the patches and dropping `nso` early to keep peak RAM low.
pub fn patch_nso_bytes(nso: Vec<u8>, patch_blobs: &[&[u8]]) -> Result<Vec<u8>, String> {
    if nso.len() < NSO_HEADER_SIZE || &nso[0..4] != b"NSO0" {
        return Err(String::from("Invalid NSO0 header"));
    }

    let original_flags = rd32(&nso, 0x0C);
    if (original_flags & 0x80) != 0 && (original_flags & 0x07) != 0 {
        return Err(String::from("ZBIC-compressed NSO is not supported"));
    }

    let mut records = Vec::new();
    for blob in patch_blobs {
        let mut parsed = parse_ips_records(blob).ok_or_else(|| String::from("Malformed IPS/IPS32 patch"))?;
        records.append(&mut parsed);
    }

    let name_offset = rd32(&nso, 0x1C) as usize;
    let name_size = rd32(&nso, 0x2C) as usize;
    let module_name = if name_size > 0 {
        if name_offset < NSO_HEADER_SIZE || name_offset > nso.len() || name_size > nso.len() - name_offset {
            return Err(String::from("Invalid NSO module name bounds"));
        }
        nso[name_offset..name_offset + name_size].to_vec()
    } else {
        Vec::new()
    };

    struct SegMeta {
        file_off: usize,
        mem_off: usize,
        orig_size: usize,
        packed_size: usize,
        compressed: bool,
    }

    let mut meta: Vec<SegMeta> = Vec::with_capacity(3);
    for i in 0..3 {
        let hdr_off = 0x10 + i * 0x10;
        let file_off = rd32(&nso, hdr_off) as usize;
        let mem_off = rd32(&nso, hdr_off + 4) as usize;
        let decomp_size = rd32(&nso, hdr_off + 8) as usize;
        let compressed = (original_flags & (1u32 << i)) != 0;
        let packed_size = if compressed { rd32(&nso, 0x60 + i * 4) as usize } else { decomp_size };

        if file_off > nso.len() || packed_size > nso.len() - file_off || (decomp_size > 0 && file_off < NSO_HEADER_SIZE)
        {
            return Err(String::from("Invalid NSO segment bounds"));
        }

        meta.push(SegMeta { file_off, mem_off, orig_size: decomp_size, packed_size, compressed });
    }

    let bss_size = rd32(&nso, 0x3C) as usize;
    for i in 1..3 {
        if meta[i - 1].mem_off.saturating_add(meta[i - 1].orig_size) > meta[i].mem_off {
            return Err(String::from("Overlapping NSO segments"));
        }
    }

    let mut touched = [false; 3];
    for rec in &records {
        let mut cursor = rec.address;
        let end = cursor.checked_add(rec.len()).ok_or_else(|| String::from("IPS patch offset overflow"))?;
        while cursor < end {
            let mut matched = false;
            for i in 0..3 {
                let limit = if i < 2 {
                    meta[i + 1].mem_off
                } else {
                    meta[2].mem_off.saturating_add(meta[2].orig_size).saturating_add(bss_size)
                };
                if cursor < meta[i].mem_off || cursor >= limit {
                    continue;
                }
                touched[i] = true;
                cursor = end.min(limit);
                matched = true;
                break;
            }
            if !matched {
                return Err(String::from("IPS patch record outside NSO segment range"));
            }
        }
    }

    struct Seg {
        mem_off: usize,
        orig_size: usize,
        touched: bool,
        bytes: Vec<u8>,
    }

    let mut header = nso[..NSO_HEADER_SIZE].to_vec();
    let mut segs: Vec<Seg> = Vec::with_capacity(3);
    for (i, m) in meta.iter().enumerate() {
        let raw_slice = &nso[m.file_off..m.file_off + m.packed_size];
        let bytes = if touched[i] && m.compressed {
            lz4_decompress_block(raw_slice, m.orig_size)
                .ok_or_else(|| String::from("Failed LZ4 decompression of NSO segment"))?
        } else {
            raw_slice.to_vec()
        };
        segs.push(Seg { mem_off: m.mem_off, orig_size: m.orig_size, touched: touched[i], bytes });
    }
    // Drop the raw input NSO buffer before allocating the output image to halve peak RAM.
    drop(nso);

    for rec in &records {
        let mut cursor = rec.address;
        let end = cursor.checked_add(rec.len()).unwrap();
        let mut src_idx = 0usize;

        while cursor < end {
            for i in 0..3 {
                let limit = if i < 2 {
                    segs[i + 1].mem_off
                } else {
                    segs[2].mem_off.saturating_add(segs[2].orig_size).saturating_add(bss_size)
                };
                if cursor < segs[i].mem_off || cursor >= limit {
                    continue;
                }
                let stop = end.min(limit);
                let needed_len = stop - segs[i].mem_off;
                if needed_len > segs[i].bytes.len() {
                    segs[i].bytes.resize(needed_len, 0);
                }
                let seg_start = cursor - segs[i].mem_off;
                let span = stop - cursor;
                for j in 0..span {
                    segs[i].bytes[seg_start + j] = rec.byte_at(src_idx + j);
                }
                cursor = stop;
                src_idx += span;
                break;
            }
        }
    }

    let data_growth = if segs[2].touched { segs[2].bytes.len().saturating_sub(segs[2].orig_size) } else { 0 };
    if data_growth > bss_size {
        return Err(String::from("IPS patch exceeds NSO .bss size"));
    }

    let mut next_offset = NSO_HEADER_SIZE;
    if !module_name.is_empty() {
        wr32(&mut header, 0x1C, NSO_HEADER_SIZE as u32);
        next_offset =
            next_offset.checked_add(module_name.len()).ok_or_else(|| String::from("NSO module name overflow"))?;
    } else {
        wr32(&mut header, 0x1C, 0);
    }

    let mut seg_file_offsets = [0usize; 3];
    let mut new_flags = original_flags & !0x80u32;

    for i in 0..3 {
        let aligned = align16(next_offset).ok_or_else(|| String::from("NSO offset overflow"))?;
        seg_file_offsets[i] = aligned;
        let packed_sz = segs[i].bytes.len() as u32;
        let decomp_sz = if segs[i].touched {
            new_flags &= !((1u32 << i) | (1u32 << (i + 3)));
            packed_sz
        } else {
            segs[i].orig_size as u32
        };
        let hdr_off = 0x10 + i * 0x10;
        wr32(&mut header, hdr_off, aligned as u32);
        wr32(&mut header, hdr_off + 8, decomp_sz);
        wr32(&mut header, 0x60 + i * 4, packed_sz);
        next_offset =
            aligned.checked_add(segs[i].bytes.len()).ok_or_else(|| String::from("NSO total size overflow"))?;
    }

    wr32(&mut header, 0x3C, (bss_size - data_growth) as u32);
    wr32(&mut header, 0x0C, new_flags);

    let mut out = vec![0u8; next_offset];
    out[..NSO_HEADER_SIZE].copy_from_slice(&header);
    if !module_name.is_empty() {
        out[NSO_HEADER_SIZE..NSO_HEADER_SIZE + module_name.len()].copy_from_slice(&module_name);
    }
    for (i, seg) in segs.iter_mut().enumerate() {
        let start = seg_file_offsets[i];
        out[start..start + seg.bytes.len()].copy_from_slice(&seg.bytes);
        seg.bytes = Vec::new();
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lz4_compress_literals_only(raw: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let len = raw.len();
        if len < 15 {
            out.push((len as u8) << 4);
        } else {
            out.push(0xF0);
            let mut rem = len - 15;
            while rem >= 255 {
                out.push(255);
                rem -= 255;
            }
            out.push(rem as u8);
        }
        out.extend_from_slice(raw);
        out
    }

    fn build_synthetic_nso(
        build_id: [u8; 32],
        text: &[u8],
        rodata: &[u8],
        data: &[u8],
        bss_size: u32,
        compress_text_lz4: bool,
        compress_rodata_lz4: bool,
    ) -> Vec<u8> {
        let packed_text = if compress_text_lz4 { lz4_compress_literals_only(text) } else { text.to_vec() };
        let packed_rodata = if compress_rodata_lz4 { lz4_compress_literals_only(rodata) } else { rodata.to_vec() };
        let mut flags = 0x38u32; // segment hash check bits set
        if compress_text_lz4 {
            flags |= 1;
        }
        if compress_rodata_lz4 {
            flags |= 2;
        }

        let off0 = NSO_HEADER_SIZE;
        let off1 = off0 + packed_text.len();
        let off2 = off1 + packed_rodata.len();
        let mod_name = b"main\0";
        let name_off = off2 + data.len();
        let total = name_off + mod_name.len();

        let mut buf = vec![0u8; total];
        buf[0..4].copy_from_slice(b"NSO0");
        wr32(&mut buf, 0x0C, flags);

        // text
        wr32(&mut buf, 0x10, off0 as u32);
        wr32(&mut buf, 0x14, 0);
        wr32(&mut buf, 0x18, text.len() as u32);
        wr32(&mut buf, 0x1C, name_off as u32);
        // rodata
        wr32(&mut buf, 0x20, off1 as u32);
        wr32(&mut buf, 0x24, 0x1000);
        wr32(&mut buf, 0x28, rodata.len() as u32);
        wr32(&mut buf, 0x2C, mod_name.len() as u32);
        // data
        wr32(&mut buf, 0x30, off2 as u32);
        wr32(&mut buf, 0x34, 0x2000);
        wr32(&mut buf, 0x38, data.len() as u32);
        wr32(&mut buf, 0x3C, bss_size);

        buf[0x40..0x60].copy_from_slice(&build_id);
        wr32(&mut buf, 0x60, packed_text.len() as u32);
        wr32(&mut buf, 0x64, packed_rodata.len() as u32);
        wr32(&mut buf, 0x68, data.len() as u32);

        buf[off0..off1].copy_from_slice(&packed_text);
        buf[off1..off2].copy_from_slice(&packed_rodata);
        buf[off2..name_off].copy_from_slice(data);
        buf[name_off..total].copy_from_slice(mod_name);
        buf
    }

    #[test]
    fn ips_filename_matches_build_id_with_and_without_trailing_zeros() {
        let mut bid = [0u8; 32];
        bid[0..4].copy_from_slice(&[0x67, 0xDA, 0xCC, 0x04]);
        assert!(ips_name_matches_build_id("67DACC04.ips", &bid));
        assert!(ips_name_matches_build_id("67dacc040000.ips32", &bid));
        assert!(!ips_name_matches_build_id("67DACC05.ips", &bid));
        assert!(!ips_name_matches_build_id("67DA.ips", &bid));
        assert!(!ips_name_matches_build_id("67DACC04.txt", &bid));
    }

    #[test]
    fn lz4_decompress_handles_literals_and_backreferences() {
        // 5 literals "abcde", match dist=5 len=4 ("abcd") -> "abcdeabcd"
        let compressed = [0x50, b'a', b'b', b'c', b'd', b'e', 0x05, 0x00];
        let decomp = lz4_decompress_block(&compressed, 9).unwrap();
        assert_eq!(decomp, b"abcdeabcd");
    }

    #[test]
    fn lz4_decompress_into_handles_rle_and_errors() {
        // 1 literal 'X', match dist=1 len=5 -> "XXXXXX"
        let rle = [0x11, b'X', 0x01, 0x00];
        let mut out = [0u8; 6];
        assert!(lz4_decompress_block_into(&rle, &mut out));
        assert_eq!(&out, b"XXXXXX");

        let mut short = [0u8; 5];
        assert!(!lz4_decompress_block_into(&rle, &mut short));
        let mut long = [0u8; 7];
        assert!(!lz4_decompress_block_into(&rle, &mut long));
        let bad_dist = [0x10, b'X', 0x05, 0x00];
        assert!(!lz4_decompress_block_into(&bad_dist, &mut out));
    }

    #[test]
    fn patches_lz4_compressed_nso_with_ips32_and_ips_rle() {
        let mut bid = [0u8; 32];
        bid[0..8].copy_from_slice(&[0x67, 0xDA, 0xCC, 0x04, 0x9C, 0xEE, 0xE8, 0x58]);
        let text = [0xAAu8; 0x30];
        let rodata = [0xBBu8; 0x20];
        let data = [0xCCu8; 0x10];
        let nso = build_synthetic_nso(bid, &text, &rodata, &data, 0x40, true, true);

        // IPS32 patching .text +0x04 (offset 0x104) with [0xC0, 0x03, 0x5F, 0xD6]
        let mut ips32 = Vec::new();
        ips32.extend_from_slice(b"IPS32");
        ips32.extend_from_slice(&(0x104u32).to_be_bytes());
        ips32.extend_from_slice(&(4u16).to_be_bytes());
        ips32.extend_from_slice(&[0xC0, 0x03, 0x5F, 0xD6]);
        ips32.extend_from_slice(b"EEOF");

        // IPS v1 RLE patching into .data + .bss extension at memory_offset 0x2008 (file offset 0x2108)
        let mut ips = Vec::new();
        ips.extend_from_slice(b"PATCH");
        ips.extend_from_slice(&0x002108u32.to_be_bytes()[1..4]);
        ips.extend_from_slice(&0u16.to_be_bytes());
        ips.extend_from_slice(&12u16.to_be_bytes());
        ips.push(0x42);
        ips.extend_from_slice(b"EOF");

        let patched = patch_nso_bytes(nso, &[&ips32, &ips]).expect("patch_nso_bytes");
        assert_eq!(&patched[0..4], b"NSO0");
        // .text (bits 0,3) & .data (bits 2,5) cleared; untouched .rodata (bits 1,4 = 0x12) preserved!
        assert_eq!(rd32(&patched, 0x0C), 0x12);
        assert_eq!(read_nso_build_id(&patched).unwrap(), bid);

        let text_off = rd32(&patched, 0x10) as usize;
        assert_eq!(&patched[text_off + 4..text_off + 8], &[0xC0, 0x03, 0x5F, 0xD6]);

        let ro_decomp = rd32(&patched, 0x28) as usize;
        let ro_packed = rd32(&patched, 0x64) as usize;
        assert_eq!(ro_decomp, rodata.len());
        assert!(ro_packed > rodata.len() || ro_packed == lz4_compress_literals_only(&rodata).len());

        let data_off = rd32(&patched, 0x30) as usize;
        let data_len = rd32(&patched, 0x38) as usize;
        assert_eq!(data_len, 20);
        assert_eq!(&patched[data_off + 8..data_off + 20], &[0x42u8; 12]);
        assert_eq!(rd32(&patched, 0x3C), 0x40 - 4); // bss shrunk by 4 bytes of growth
    }

    #[test]
    fn ips_patched_ranges_parses_normal_and_rle_records() {
        let mut ips32 = Vec::new();
        ips32.extend_from_slice(b"IPS32");
        ips32.extend_from_slice(&(0x104u32).to_be_bytes());
        ips32.extend_from_slice(&(4u16).to_be_bytes());
        ips32.extend_from_slice(&[0x01, 0x02, 0x03, 0x04]);
        ips32.extend_from_slice(&(0x2100u32).to_be_bytes());
        ips32.extend_from_slice(&0u16.to_be_bytes());
        ips32.extend_from_slice(&12u16.to_be_bytes());
        ips32.push(0x99);
        ips32.extend_from_slice(b"EEOF");

        assert_eq!(ips_patched_ranges(&[&ips32]), vec![(0x04, 0x08), (0x2000, 0x200C)]);
    }
}
