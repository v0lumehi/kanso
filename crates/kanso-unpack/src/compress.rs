//! NCA section compression (`NcaCompressionInfo`) bucket tree parser and LZ4 decompressor.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CancelToken, ProgressSink, UnpackError, UnpackProgress};
use crate::pfs0::{read_u32_le, read_u64_le, subslice};
use crate::traits::{write_all, UnpackFile};

const COMP_MAX_TABLE_SIZE: u64 = 256 * 1024 * 1024;
const COMP_MAX_SETS: u32 = (0x4000 - 16) / 8;
const COMP_MAX_LZ4_BLOCK: usize = 16 * 1024 * 1024;
const COMP_WRITE_BUF: usize = 1024 * 1024;

/// Compression bucket tree metadata stored at FS header offset `0x178`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NcaCompressionInfo {
    pub table_offset: u64,
    pub table_size: u64,
    pub entry_count: u32,
}

impl NcaCompressionInfo {
    /// Parses `NcaCompressionInfo` from a decrypted NCA FS header (`0x200` bytes).
    pub fn parse(raw: &[u8; 0x200]) -> Result<Option<Self>, UnpackError> {
        let table_offset = read_u64_le(raw, 0x178)?;
        let table_size = read_u64_le(raw, 0x180)?;
        let has_magic = raw.get(0x188..0x18C) == Some(b"BKTR".as_slice());
        if table_size == 0 && !has_magic {
            return Ok(None);
        }
        if !has_magic {
            return Err(UnpackError::InvalidFormat(String::from("NCA compression info missing BKTR header")));
        }
        let entry_count = read_u32_le(raw, 0x190)?;
        if table_size == 0 || table_size > COMP_MAX_TABLE_SIZE {
            return Err(UnpackError::InvalidFormat(String::from("Invalid NCA compression table size")));
        }
        Ok(Some(Self { table_offset, table_size, entry_count }))
    }
}

/// Single entry from the `NcaCompressionInfo` bucket tree (`0x18` bytes on disk).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompressionEntry {
    pub virt: u64,
    pub phys: u64,
    pub comp_type: u8,
    pub phys_size: u32,
}

/// Parses an NCA compression bucket tree table into sorted [`CompressionEntry`] spans and total virtual end.
pub fn parse_compression_table(tbl: &[u8], expected: u32) -> Result<(Vec<CompressionEntry>, u64), UnpackError> {
    if expected == 0 || tbl.len() < 16 {
        return Err(UnpackError::InvalidFormat(String::from("Corrupt compression bucket table")));
    }
    let sets = read_u32_le(tbl, 4)?;
    let end = read_u64_le(tbl, 8)?;
    if sets > COMP_MAX_SETS {
        return Err(UnpackError::InvalidFormat(String::from("Corrupt compression bucket count")));
    }
    let expected_usize = usize::try_from(expected).map_err(|_| UnpackError::Overflow("Compression entry count"))?;
    let mut arr = Vec::with_capacity(expected_usize);

    for s in 0..sets {
        let start =
            0x4000usize.checked_mul(1 + s as usize).ok_or(UnpackError::Overflow("Compression bucket offset"))?;
        if start + 16 > tbl.len() {
            return Err(UnpackError::InvalidFormat(String::from("Truncated compression bucket")));
        }
        let node_len = (tbl.len() - start).min(0x4000);
        let node = subslice(tbl, start, node_len)?;
        let cnt =
            usize::try_from(read_u32_le(node, 4)?).map_err(|_| UnpackError::Overflow("Compression leaf count"))?;
        let entries_bytes = cnt
            .checked_mul(0x18)
            .and_then(|v| v.checked_add(16))
            .ok_or(UnpackError::Overflow("Compression leaf size"))?;
        if entries_bytes > node_len || arr.len() + cnt > expected_usize {
            return Err(UnpackError::InvalidFormat(String::from("Corrupt compression bucket leaf")));
        }
        for i in 0..cnt {
            let e = 16 + i * 0x18;
            arr.push(CompressionEntry {
                virt: read_u64_le(node, e)?,
                phys: read_u64_le(node, e + 8)?,
                comp_type: node[e + 16],
                phys_size: read_u32_le(node, e + 20)?,
            });
        }
    }

    if arr.len() != expected_usize {
        return Err(UnpackError::InvalidFormat(String::from("Compression entry count mismatch")));
    }
    if arr[0].virt != 0 {
        return Err(UnpackError::InvalidFormat(String::from("Compression table must start at offset 0")));
    }
    for w in arr.windows(2) {
        if w[1].virt <= w[0].virt {
            return Err(UnpackError::InvalidFormat(String::from("Unsorted or duplicate compression entries")));
        }
    }
    if !arr.last().is_some_and(|e| e.virt < end) {
        return Err(UnpackError::InvalidFormat(String::from("Compression table end before last entry")));
    }
    Ok((arr, end))
}

/// Decompresses a raw LZ4 block into an exact-sized output buffer.
pub fn lz4_decompress_into(src: &[u8], dst: &mut [u8]) -> Result<(), UnpackError> {
    let mut pos = 0usize;
    let mut out_pos = 0usize;

    while pos < src.len() {
        let token = src[pos];
        pos += 1;

        let mut lit_len = usize::from(token >> 4);
        if lit_len == 15 {
            loop {
                let extra = *src
                    .get(pos)
                    .ok_or_else(|| UnpackError::InvalidFormat(String::from("Truncated LZ4 literal length")))?;
                pos += 1;
                lit_len = lit_len.checked_add(usize::from(extra)).ok_or(UnpackError::Overflow("LZ4 literal len"))?;
                if extra != 255 {
                    break;
                }
            }
        }

        let src_end = pos.checked_add(lit_len).ok_or(UnpackError::Overflow("LZ4 literal src end"))?;
        let lit_out_end = out_pos.checked_add(lit_len).ok_or(UnpackError::Overflow("LZ4 literal dst end"))?;
        if src_end > src.len() || lit_out_end > dst.len() {
            return Err(UnpackError::InvalidFormat(String::from("LZ4 literal exceeds bounds")));
        }
        dst[out_pos..lit_out_end].copy_from_slice(&src[pos..src_end]);
        pos = src_end;
        out_pos = lit_out_end;

        if out_pos == dst.len() || pos >= src.len() {
            break;
        }

        let lo = *src.get(pos).ok_or_else(|| UnpackError::InvalidFormat(String::from("Truncated LZ4 distance")))?;
        let hi = *src.get(pos + 1).ok_or_else(|| UnpackError::InvalidFormat(String::from("Truncated LZ4 distance")))?;
        pos += 2;
        let distance = usize::from(lo) | (usize::from(hi) << 8);
        if distance == 0 || distance > out_pos {
            return Err(UnpackError::InvalidFormat(String::from("Invalid LZ4 match distance")));
        }

        let mut match_len = usize::from(token & 0x0F) + 4;
        if (token & 0x0F) == 15 {
            loop {
                let extra = *src
                    .get(pos)
                    .ok_or_else(|| UnpackError::InvalidFormat(String::from("Truncated LZ4 match length")))?;
                pos += 1;
                match_len = match_len.checked_add(usize::from(extra)).ok_or(UnpackError::Overflow("LZ4 match len"))?;
                if extra != 255 {
                    break;
                }
            }
        }
        let match_out_end = out_pos.checked_add(match_len).ok_or(UnpackError::Overflow("LZ4 match dst end"))?;
        if match_out_end > dst.len() {
            return Err(UnpackError::InvalidFormat(String::from("LZ4 match exceeds output bounds")));
        }
        for _ in 0..match_len {
            dst[out_pos] = dst[out_pos - distance];
            out_pos += 1;
        }
    }

    if out_pos != dst.len() {
        return Err(UnpackError::InvalidFormat(String::from("LZ4 block size mismatch")));
    }
    Ok(())
}

fn flush_write_buf<W: UnpackFile, P: ProgressSink>(
    wf: &mut W,
    write_buf: &mut Vec<u8>,
    written: &mut u64,
    progress: &mut P,
    prog_state: &mut UnpackProgress,
) -> Result<(), UnpackError> {
    if write_buf.is_empty() {
        return Ok(());
    }
    write_all(wf, write_buf)?;
    *written += write_buf.len() as u64;
    write_buf.clear();
    prog_state.bytes_done = *written;
    progress.on_progress(prog_state);
    Ok(())
}

/// Decompresses an `NcaCompressionInfo` IVFC RomFS section sequentially into `wf`.
pub fn extract_compressed_romfs<W, R, P>(
    comp: NcaCompressionInfo,
    ivfc_size: u64,
    read_ivfc: &mut R,
    wf: &mut W,
    cancel: &CancelToken,
    progress: &mut P,
    prog_state: &mut UnpackProgress,
) -> Result<u64, UnpackError>
where
    W: UnpackFile,
    P: ProgressSink,
    R: FnMut(u64, &mut [u8], &mut P, &mut UnpackProgress) -> Result<(), UnpackError>,
{
    if comp.table_offset.checked_add(comp.table_size).is_none_or(|e| e > ivfc_size) {
        return Err(UnpackError::InvalidFormat(String::from("NCA compression table exceeds IVFC range")));
    }

    let tbl_len = usize::try_from(comp.table_size).map_err(|_| UnpackError::Overflow("Compression table size"))?;
    let mut tbl = vec![0u8; tbl_len];
    read_ivfc(comp.table_offset, &mut tbl, progress, prog_state)?;
    let (entries, virtual_end) = parse_compression_table(&tbl, comp.entry_count)?;

    prog_state.bytes_total = virtual_end;
    prog_state.bytes_done = 0;
    prog_state.phase = String::from("Decompressing RomFS (LZ4)");
    progress.on_progress(prog_state);

    let mut write_buf = Vec::with_capacity(COMP_WRITE_BUF);
    let mut in_buf = Vec::new();
    let mut lz4_out = Vec::new();
    let mut chunk_buf = vec![0u8; COMP_WRITE_BUF];
    let mut written = 0u64;

    for (idx, ent) in entries.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(UnpackError::Cancelled);
        }
        let seg_end = entries.get(idx + 1).map(|n| n.virt).unwrap_or(virtual_end);
        let vlen = seg_end.checked_sub(ent.virt).ok_or(UnpackError::Overflow("Compression span"))?;

        match ent.comp_type {
            0 => {
                if ent.phys.checked_add(vlen).is_none_or(|e| e > ivfc_size) {
                    return Err(UnpackError::InvalidFormat(String::from("Uncompressed span exceeds IVFC range")));
                }
                flush_write_buf(wf, &mut write_buf, &mut written, progress, prog_state)?;
                let mut pos = 0u64;
                while pos < vlen {
                    if cancel.is_cancelled() {
                        return Err(UnpackError::Cancelled);
                    }
                    let n = usize::try_from((vlen - pos).min(COMP_WRITE_BUF as u64))
                        .map_err(|_| UnpackError::Overflow("Uncompressed chunk"))?;
                    let slice = &mut chunk_buf[..n];
                    read_ivfc(ent.phys + pos, slice, progress, prog_state)?;
                    write_all(wf, slice)?;
                    pos += n as u64;
                    written += n as u64;
                    prog_state.bytes_done = written;
                    progress.on_progress(prog_state);
                }
            }
            1 => {
                flush_write_buf(wf, &mut write_buf, &mut written, progress, prog_state)?;
                chunk_buf.fill(0);
                let mut pos = 0u64;
                while pos < vlen {
                    if cancel.is_cancelled() {
                        return Err(UnpackError::Cancelled);
                    }
                    let n = usize::try_from((vlen - pos).min(COMP_WRITE_BUF as u64))
                        .map_err(|_| UnpackError::Overflow("Zero chunk"))?;
                    write_all(wf, &chunk_buf[..n])?;
                    pos += n as u64;
                    written += n as u64;
                    prog_state.bytes_done = written;
                    progress.on_progress(prog_state);
                }
            }
            3 => {
                let vlen_usize = usize::try_from(vlen).map_err(|_| UnpackError::Overflow("LZ4 output size"))?;
                let plen = usize::try_from(ent.phys_size).map_err(|_| UnpackError::Overflow("LZ4 input size"))?;
                if vlen_usize > COMP_MAX_LZ4_BLOCK || plen > COMP_MAX_LZ4_BLOCK {
                    return Err(UnpackError::InvalidFormat(String::from("LZ4 block exceeds 16 MiB limit")));
                }
                if ent.phys.checked_add(plen as u64).is_none_or(|e| e > ivfc_size) {
                    return Err(UnpackError::InvalidFormat(String::from("LZ4 span exceeds IVFC range")));
                }
                in_buf.resize(plen, 0);
                lz4_out.resize(vlen_usize, 0);
                read_ivfc(ent.phys, &mut in_buf, progress, prog_state)?;
                lz4_decompress_into(&in_buf, &mut lz4_out)?;
                write_buf.extend_from_slice(&lz4_out);
                if write_buf.len() >= COMP_WRITE_BUF {
                    flush_write_buf(wf, &mut write_buf, &mut written, progress, prog_state)?;
                }
            }
            other => {
                return Err(UnpackError::UnsupportedVersion(format!("Unsupported RomFS compression type {other}")));
            }
        }
    }

    flush_write_buf(wf, &mut write_buf, &mut written, progress, prog_state)?;
    wf.flush()?;
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_comp_table(entries: &[(u64, u64, u8, u32)], end: u64) -> Vec<u8> {
        let mut tbl = vec![0u8; 0x4000 + 16 + entries.len() * 0x18];
        tbl[4..8].copy_from_slice(&1u32.to_le_bytes());
        tbl[8..16].copy_from_slice(&end.to_le_bytes());
        tbl[0x4004..0x4008].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        tbl[0x4008..0x4010].copy_from_slice(&end.to_le_bytes());
        for (i, &(virt, phys, ct, plen)) in entries.iter().enumerate() {
            let e = 0x4010 + i * 0x18;
            tbl[e..e + 8].copy_from_slice(&virt.to_le_bytes());
            tbl[e + 8..e + 16].copy_from_slice(&phys.to_le_bytes());
            tbl[e + 16] = ct;
            tbl[e + 20..e + 24].copy_from_slice(&plen.to_le_bytes());
        }
        tbl
    }

    #[test]
    fn parse_compression_info_none_when_zeroed() {
        let raw = [0u8; 0x200];
        assert_eq!(NcaCompressionInfo::parse(&raw).unwrap(), None);
    }

    #[test]
    fn parse_compression_info_reads_header() {
        let mut raw = [0u8; 0x200];
        raw[0x178..0x180].copy_from_slice(&0x1000u64.to_le_bytes());
        raw[0x180..0x188].copy_from_slice(&0x8000u64.to_le_bytes());
        raw[0x188..0x18C].copy_from_slice(b"BKTR");
        raw[0x190..0x194].copy_from_slice(&42u32.to_le_bytes());
        assert_eq!(
            NcaCompressionInfo::parse(&raw).unwrap(),
            Some(NcaCompressionInfo { table_offset: 0x1000, table_size: 0x8000, entry_count: 42 })
        );
    }

    #[test]
    fn parse_compression_info_rejects_missing_magic() {
        let mut raw = [0u8; 0x200];
        raw[0x180..0x188].copy_from_slice(&0x4000u64.to_le_bytes());
        assert!(matches!(NcaCompressionInfo::parse(&raw), Err(UnpackError::InvalidFormat(_))));
    }

    #[test]
    fn parse_compression_table_validates_entries() {
        let tbl = build_comp_table(&[(0, 0, 0, 0), (0x1000, 0x1000, 3, 0x80)], 0x2000);
        let (entries, end) = parse_compression_table(&tbl, 2).unwrap();
        assert_eq!(end, 0x2000);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1], CompressionEntry { virt: 0x1000, phys: 0x1000, comp_type: 3, phys_size: 0x80 });

        let bad_non_zero = build_comp_table(&[(0x10, 0, 0, 0)], 0x100);
        assert!(matches!(parse_compression_table(&bad_non_zero, 1), Err(UnpackError::InvalidFormat(_))));

        let bad_unsorted = build_comp_table(&[(0, 0, 0, 0), (0x200, 0, 0, 0), (0x100, 0, 0, 0)], 0x300);
        assert!(matches!(parse_compression_table(&bad_unsorted, 3), Err(UnpackError::InvalidFormat(_))));
    }

    #[test]
    fn lz4_decompress_handles_literals_rle_and_extended_lengths() {
        // 4 literals "abcd", offset=1, match_len=4+2 = 6 -> "abcddddddd" (len 10)
        let src = [0x42, b'a', b'b', b'c', b'd', 1, 0];
        let mut dst = [0u8; 10];
        lz4_decompress_into(&src, &mut dst).unwrap();
        assert_eq!(&dst, b"abcddddddd");

        // Extended literal length (15 + 2 = 17 literal bytes, no match at end)
        let mut ext = vec![0xF0, 2];
        ext.extend(0u8..17);
        let mut ext_dst = [0u8; 17];
        lz4_decompress_into(&ext, &mut ext_dst).unwrap();
        assert_eq!(ext_dst.as_slice(), &(0u8..17).collect::<Vec<u8>>());

        // Size mismatch rejected
        let mut short_dst = [0u8; 11];
        assert!(matches!(lz4_decompress_into(&src, &mut short_dst), Err(UnpackError::InvalidFormat(_))));
    }
}
