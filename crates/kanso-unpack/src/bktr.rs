//! BKTR (`Indirect` + `AesCtrEx`) bucket tree parser and Base+Update merge reader.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::crypto::aes128_ctr_apply;
use crate::error::{CancelToken, ProgressSink, UnpackError, UnpackProgress};
use crate::keystore::KeyStore;
use crate::nca::NcaFile;
use crate::pfs0::{read_u32_le, read_u64_le, subslice};
use crate::traits::{UnpackFs, ZstdCodec};

const BKTR_MAX_TABLE_SIZE: u64 = 256 * 1024 * 1024;
const BKTR_MAX_SETS: u32 = (0x4000 - 16) / 8;

/// Indirect relocation entry mapping virtual RomFS offsets to base or update physical offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BktrReloc {
    pub virt: u64,
    pub phys: u64,
    pub source: u32,
}

/// AesCtrEx range entry specifying per-range encryption mode and CTR generation upper bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BktrCtrRange {
    pub off: u64,
    pub plain: bool,
    pub upper: [u8; 8],
}

/// Merged Base + Update BKTR RomFS view.
pub struct BktrView<'a, 'b, F: UnpackFs> {
    base: &'b mut NcaFile<'a, F>,
    upd: &'b mut NcaFile<'a, F>,
    base_sec: usize,
    upd_sec: usize,
    ks: &'b KeyStore,
    relocs: Vec<BktrReloc>,
    pub reloc_end: u64,
    ranges: Vec<BktrCtrRange>,
    pub range_end: u64,
}

impl<'a, 'b, F: UnpackFs> BktrView<'a, 'b, F> {
    /// Parses BKTR relocation and CTR-Ex tables from `upd` section `upd_sec`.
    #[allow(clippy::too_many_arguments)]
    pub fn open<Z: ZstdCodec, P: ProgressSink>(
        base: &'b mut NcaFile<'a, F>,
        base_sec: usize,
        upd: &'b mut NcaFile<'a, F>,
        upd_sec: usize,
        ks: &'b KeyStore,
        zstd: &Z,
        cancel: &CancelToken,
        progress: &mut P,
        prog_state: &mut UnpackProgress,
    ) -> Result<Self, UnpackError> {
        let bs = base
            .sections
            .get(base_sec)
            .ok_or_else(|| UnpackError::InvalidFormat(String::from("Invalid base section")))?;
        let us = upd
            .sections
            .get(upd_sec)
            .ok_or_else(|| UnpackError::InvalidFormat(String::from("Invalid update section")))?;
        if !bs.valid || !us.valid {
            return Err(UnpackError::InvalidFormat(String::from(
                "Missing RomFS section for BKTR update",
            )));
        }

        let h = &us.raw;
        if h.get(0x110..0x114) != Some(b"BKTR".as_slice())
            || h.get(0x130..0x134) != Some(b"BKTR".as_slice())
        {
            return Err(UnpackError::InvalidFormat(String::from(
                "Update section missing BKTR headers",
            )));
        }
        let ind_off = read_u64_le(h, 0x100)?;
        let ind_size = read_u64_le(h, 0x108)?;
        let ind_cnt = read_u32_le(h, 0x118)?;
        let ex_off = read_u64_le(h, 0x120)?;
        let ex_size = read_u64_le(h, 0x128)?;
        let ex_cnt = read_u32_le(h, 0x138)?;
        let upd_upper = us.upper;
        let us_len = us.end.checked_sub(us.start).ok_or_else(|| {
            UnpackError::InvalidFormat(String::from("Invalid BKTR update section bounds"))
        })?;
        let default_end = bs.end - bs.start;

        if ind_size > BKTR_MAX_TABLE_SIZE || ex_size > BKTR_MAX_TABLE_SIZE {
            return Err(UnpackError::InvalidFormat(String::from(
                "BKTR tables exceed 256 MiB limit",
            )));
        }

        let (relocs, reloc_end) = if ind_cnt > 0 && ind_size > 0 {
            let tbl_len = usize::try_from(ind_size)
                .map_err(|_| UnpackError::Overflow("BKTR reloc table size"))?;
            let mut tbl = vec![0u8; tbl_len];
            upd.read_section_plain(
                upd_sec, ks, ind_off, &mut tbl, zstd, cancel, progress, prog_state,
            )?;
            bucket_parse_relocs(&tbl, ind_cnt, default_end)?
        } else {
            bucket_parse_relocs(&[], 0, default_end)?
        };

        let (ranges, range_end) = if ex_cnt > 0 && ex_size > 0 && !upd.src.is_ncz {
            let tbl_len = usize::try_from(ex_size)
                .map_err(|_| UnpackError::Overflow("BKTR CTR-Ex table size"))?;
            let mut tbl = vec![0u8; tbl_len];
            upd.read_section_plain(
                upd_sec, ks, ex_off, &mut tbl, zstd, cancel, progress, prog_state,
            )?;
            let (ranges, range_end) = bucket_parse_ranges(&tbl, ex_cnt, &upd_upper)?;
            if range_end > us_len || ranges.iter().any(|r| r.off > us_len) {
                return Err(UnpackError::InvalidFormat(String::from(
                    "BKTR CTR-Ex range exceeds update section bounds",
                )));
            }
            (ranges, range_end)
        } else {
            (Vec::new(), 0)
        };

        Ok(Self {
            base,
            upd,
            base_sec,
            upd_sec,
            ks,
            relocs,
            reloc_end,
            ranges,
            range_end,
        })
    }

    fn read_patch_range<Z: ZstdCodec, P: ProgressSink>(
        &mut self,
        rel_off: u64,
        dst: &mut [u8],
        zstd: &Z,
        cancel: &CancelToken,
        progress: &mut P,
        prog_state: &mut UnpackProgress,
    ) -> Result<(), UnpackError> {
        if self.upd.src.is_ncz || self.ranges.is_empty() {
            return self.upd.read_section_plain(
                self.upd_sec,
                self.ks,
                rel_off,
                dst,
                zstd,
                cancel,
                progress,
                prog_state,
            );
        }

        let (us_start, us_len, us_enc) = {
            let us = self.upd.sections.get(self.upd_sec).ok_or_else(|| {
                UnpackError::InvalidFormat(String::from("Invalid update section"))
            })?;
            let len = us.end.checked_sub(us.start).ok_or_else(|| {
                UnpackError::InvalidFormat(String::from("Invalid update section bounds"))
            })?;
            (us.start, len, us.encryption)
        };
        let _ = self.upd.derive_ctr_key(self.ks)?;

        let mut pos = 0usize;
        while pos < dst.len() {
            let cur = rel_off
                .checked_add(pos as u64)
                .ok_or(UnpackError::Overflow("BKTR patch offset"))?;
            if cur >= us_len {
                return Err(UnpackError::InvalidFormat(String::from(
                    "BKTR patch read past update section end",
                )));
            }
            if cur >= self.range_end {
                return Err(UnpackError::InvalidFormat(String::from(
                    "BKTR patch read past range end",
                )));
            }
            let lo = self
                .ranges
                .partition_point(|r| r.off <= cur)
                .saturating_sub(1);
            if lo + 1 >= self.ranges.len() {
                return Err(UnpackError::InvalidFormat(String::from(
                    "BKTR patch read past range end",
                )));
            }
            let range = self.ranges.get(lo).ok_or_else(|| {
                UnpackError::InvalidFormat(String::from("Missing BKTR CTR-Ex range"))
            })?;
            let _ = cur.checked_sub(range.off).ok_or_else(|| {
                UnpackError::InvalidFormat(String::from("BKTR patch offset before range start"))
            })?;
            let bound = self.range_end.min(us_len);
            let next_off = self
                .ranges
                .get(lo + 1)
                .map(|r| r.off.min(bound))
                .unwrap_or(bound);
            if cur >= next_off {
                return Err(UnpackError::InvalidFormat(String::from(
                    "BKTR patch read past range end",
                )));
            }
            let mut n = dst.len() - pos;
            let span = next_off - cur;
            if span < n as u64 {
                n = span as usize;
            }

            let abs_off = us_start
                .checked_add(cur)
                .ok_or(UnpackError::Overflow("BKTR patch abs_off"))?;
            let slice = dst
                .get_mut(pos..pos + n)
                .ok_or(UnpackError::Overflow("BKTR patch slice"))?;
            self.upd.src.read_pkg_exact(abs_off, slice)?;
            if !range.plain && us_enc != 1 {
                let ctx = self
                    .upd
                    .ctr_ctx
                    .as_ref()
                    .ok_or_else(|| UnpackError::Io(String::from("Update CTR key missing")))?;
                aes128_ctr_apply(ctx, &range.upper, abs_off, slice);
            }
            pos += n;
        }
        Ok(())
    }

    /// Reads merged virtual RomFS bytes `[virt_off .. virt_off + dst.len())`.
    pub fn read<Z: ZstdCodec, P: ProgressSink>(
        &mut self,
        virt_off: u64,
        dst: &mut [u8],
        zstd: &Z,
        cancel: &CancelToken,
        progress: &mut P,
        prog_state: &mut UnpackProgress,
    ) -> Result<(), UnpackError> {
        let mut pos = 0usize;
        while pos < dst.len() {
            let v = virt_off
                .checked_add(pos as u64)
                .ok_or(UnpackError::Overflow("BKTR virtual offset"))?;
            let lo = self
                .relocs
                .partition_point(|r| r.virt <= v)
                .saturating_sub(1);
            let r = self
                .relocs
                .get(lo)
                .ok_or_else(|| UnpackError::InvalidFormat(String::from("Missing BKTR reloc")))?
                .clone();
            let delta = v.checked_sub(r.virt).ok_or_else(|| {
                UnpackError::InvalidFormat(String::from("BKTR virtual offset before relocation"))
            })?;
            let seg_end = self
                .relocs
                .get(lo + 1)
                .map(|next| next.virt)
                .unwrap_or(self.reloc_end);
            if v >= seg_end || seg_end <= r.virt {
                return Err(UnpackError::InvalidFormat(String::from(
                    "BKTR read past relocation end",
                )));
            }
            let mut n = dst.len() - pos;
            let seg_rem = seg_end - v;
            if seg_rem < n as u64 {
                n = seg_rem as usize;
            }
            let phys = r
                .phys
                .checked_add(delta)
                .ok_or(UnpackError::Overflow("BKTR physical offset"))?;
            let slice = dst
                .get_mut(pos..pos + n)
                .ok_or(UnpackError::Overflow("BKTR dst slice"))?;
            if r.source == 0 {
                self.base.read_section_plain(
                    self.base_sec,
                    self.ks,
                    phys,
                    slice,
                    zstd,
                    cancel,
                    progress,
                    prog_state,
                )?;
            } else {
                self.read_patch_range(phys, slice, zstd, cancel, progress, prog_state)?;
            }
            pos += n;
        }
        Ok(())
    }
}

pub fn bucket_parse_relocs(
    tbl: &[u8],
    expected: u32,
    default_end: u64,
) -> Result<(Vec<BktrReloc>, u64), UnpackError> {
    if expected == 0 || tbl.is_empty() {
        return Ok((
            vec![BktrReloc {
                virt: 0,
                phys: 0,
                source: 0,
            }],
            default_end,
        ));
    }
    if tbl.len() < 16 {
        return Err(UnpackError::InvalidFormat(String::from(
            "Corrupt BKTR relocation table",
        )));
    }
    let sets = read_u32_le(tbl, 4)?;
    let end = read_u64_le(tbl, 8)?;
    if sets > BKTR_MAX_SETS {
        return Err(UnpackError::InvalidFormat(String::from(
            "Corrupt BKTR relocation bucket count",
        )));
    }
    let expected_usize =
        usize::try_from(expected).map_err(|_| UnpackError::Overflow("BKTR reloc count"))?;
    let mut arr = Vec::with_capacity(expected_usize);

    for s in 0..sets {
        let start = 0x4000usize
            .checked_mul(1 + s as usize)
            .ok_or(UnpackError::Overflow("BKTR bucket offset"))?;
        if start + 16 > tbl.len() {
            return Err(UnpackError::InvalidFormat(String::from(
                "Truncated BKTR relocation bucket",
            )));
        }
        let node_len = (tbl.len() - start).min(0x4000);
        let node = subslice(tbl, start, node_len)?;
        let cnt = usize::try_from(read_u32_le(node, 4)?)
            .map_err(|_| UnpackError::Overflow("BKTR leaf count"))?;
        let entries_bytes = cnt
            .checked_mul(0x14)
            .and_then(|v| v.checked_add(16))
            .ok_or(UnpackError::Overflow("BKTR leaf size"))?;
        if entries_bytes > node_len || arr.len() + cnt > expected_usize {
            return Err(UnpackError::InvalidFormat(String::from(
                "Corrupt BKTR relocation leaf",
            )));
        }
        for i in 0..cnt {
            let e = 16 + i * 0x14;
            arr.push(BktrReloc {
                virt: read_u64_le(node, e)?,
                phys: read_u64_le(node, e + 8)?,
                source: read_u32_le(node, e + 16)?,
            });
        }
    }
    if arr.len() != expected_usize {
        return Err(UnpackError::InvalidFormat(String::from(
            "BKTR relocation count mismatch",
        )));
    }
    if arr.is_empty() || arr[0].virt > 0 {
        return Err(UnpackError::InvalidFormat(String::from(
            "BKTR relocation table must start at offset 0",
        )));
    }
    for w in arr.windows(2) {
        if w[1].virt <= w[0].virt {
            return Err(UnpackError::InvalidFormat(String::from(
                "Unsorted or duplicate BKTR relocation entries",
            )));
        }
    }
    Ok((arr, end))
}

pub fn bucket_parse_ranges(
    tbl: &[u8],
    expected: u32,
    base_upper: &[u8; 8],
) -> Result<(Vec<BktrCtrRange>, u64), UnpackError> {
    if expected == 0 || tbl.is_empty() {
        return Ok((Vec::new(), 0));
    }
    if tbl.len() < 16 {
        return Err(UnpackError::InvalidFormat(String::from(
            "Corrupt BKTR CTR-Ex table",
        )));
    }
    let sets = read_u32_le(tbl, 4)?;
    let end = read_u64_le(tbl, 8)?;
    if sets > BKTR_MAX_SETS {
        return Err(UnpackError::InvalidFormat(String::from(
            "Corrupt BKTR CTR-Ex bucket count",
        )));
    }
    let expected_usize =
        usize::try_from(expected).map_err(|_| UnpackError::Overflow("BKTR range count"))?;
    let mut arr = Vec::with_capacity(expected_usize + 1);

    for s in 0..sets {
        let start = 0x4000usize
            .checked_mul(1 + s as usize)
            .ok_or(UnpackError::Overflow("BKTR CTR-Ex bucket offset"))?;
        if start + 16 > tbl.len() {
            return Err(UnpackError::InvalidFormat(String::from(
                "Truncated BKTR CTR-Ex bucket",
            )));
        }
        let node_len = (tbl.len() - start).min(0x4000);
        let node = subslice(tbl, start, node_len)?;
        let cnt = usize::try_from(read_u32_le(node, 4)?)
            .map_err(|_| UnpackError::Overflow("BKTR CTR-Ex leaf count"))?;
        let entries_bytes = cnt
            .checked_mul(0x10)
            .and_then(|v| v.checked_add(16))
            .ok_or(UnpackError::Overflow("BKTR CTR-Ex leaf size"))?;
        if entries_bytes > node_len || arr.len() + cnt > expected_usize {
            return Err(UnpackError::InvalidFormat(String::from(
                "Corrupt BKTR CTR-Ex leaf",
            )));
        }
        for i in 0..cnt {
            let e = 16 + i * 0x10;
            let mut upper = *base_upper;
            upper[4..8].copy_from_slice(&read_u32_le(node, e + 12)?.to_be_bytes());
            arr.push(BktrCtrRange {
                off: read_u64_le(node, e)?,
                plain: node[e + 8] == 1,
                upper,
            });
        }
    }
    if arr.len() != expected_usize {
        return Err(UnpackError::InvalidFormat(String::from(
            "BKTR CTR-Ex count mismatch",
        )));
    }
    if arr.is_empty() || arr[0].off > 0 {
        return Err(UnpackError::InvalidFormat(String::from(
            "BKTR CTR-Ex table must start at offset 0",
        )));
    }
    arr.push(BktrCtrRange {
        off: end,
        plain: false,
        upper: *base_upper,
    });
    for w in arr.windows(2) {
        if w[1].off <= w[0].off {
            return Err(UnpackError::InvalidFormat(String::from(
                "Unsorted or duplicate BKTR CTR-Ex ranges",
            )));
        }
    }
    Ok((arr, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::rc::Rc;
    use core::cell::RefCell;
    use crate::crypto::Aes128Ctx;
    use crate::nca::{NcaFile, NcaSectionInfo};
    use crate::ncz::NcaDataSource;
    use crate::traits::{DirEntry, OpenMode, UnpackFile, ZstdDStream};

    struct MemFile(Vec<u8>, usize);
    impl UnpackFile for MemFile {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, UnpackError> {
            let n = buf.len().min(self.0.len().saturating_sub(self.1));
            buf[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
            self.1 += n;
            Ok(n)
        }
        fn write(&mut self, _: &[u8]) -> Result<usize, UnpackError> { Ok(0) }
        fn seek(&mut self, pos: u64) -> Result<(), UnpackError> { self.1 = pos as usize; Ok(()) }
        fn size(&mut self) -> Result<u64, UnpackError> { Ok(self.0.len() as u64) }
        fn flush(&mut self) -> Result<(), UnpackError> { Ok(()) }
    }
    struct MemFs(Vec<u8>);
    impl UnpackFs for MemFs {
        type File = MemFile;
        fn open(&self, _: &str, _: OpenMode) -> Result<Self::File, UnpackError> { Ok(MemFile(self.0.clone(), 0)) }
        fn exists(&self, _: &str) -> bool { false }
        fn create_dir_all(&self, _: &str) -> Result<(), UnpackError> { Ok(()) }
        fn remove_file(&self, _: &str) -> Result<(), UnpackError> { Ok(()) }
        fn remove_dir_all(&self, _: &str) -> Result<(), UnpackError> { Ok(()) }
        fn read_dir(&self, _: &str) -> Result<Vec<DirEntry>, UnpackError> { Ok(Vec::new()) }
    }
    struct NoopZstd;
    impl ZstdDStream for NoopZstd {
        fn reset(&mut self) -> Result<(), UnpackError> { Ok(()) }
        fn decompress_step(&mut self, _: &[u8], _: &mut usize, _: &mut [u8], _: &mut usize) -> Result<bool, UnpackError> { Ok(true) }
    }
    impl ZstdCodec for NoopZstd {
        type Stream = Self;
        fn decompress_into(&self, _: &[u8], _: &mut [u8]) -> Result<usize, UnpackError> { Ok(0) }
        fn create_dstream(&self) -> Result<Self::Stream, UnpackError> { Ok(NoopZstd) }
    }

    #[test]
    fn bktr_read_rejects_reloc_past_range_end_when_range_end_lt_us_len() {
        let us_start = 0x1000u64;
        let us_len = 0x1c000u64;
        let range_end = 0x9000u64;
        let ind_off = 0x1000u64;
        let ex_off = 0x9000u64;
        let tbl_size = 0x8000usize;
        let mut img = vec![0xAAu8; (us_start + us_len) as usize];

        let mut ind_tbl = vec![0u8; tbl_size];
        ind_tbl[4..8].copy_from_slice(&1u32.to_le_bytes());
        ind_tbl[8..16].copy_from_slice(&0x1000u64.to_le_bytes());
        ind_tbl[0x4004..0x4008].copy_from_slice(&2u32.to_le_bytes());
        // Entry 0: virt=0 -> valid phys=0x100 (src=1); Entry 1: virt=0x100 -> out-of-range phys=0x10000 (src=1)
        ind_tbl[0x4010..0x4018].copy_from_slice(&0u64.to_le_bytes());
        ind_tbl[0x4018..0x4020].copy_from_slice(&0x100u64.to_le_bytes());
        ind_tbl[0x4020..0x4024].copy_from_slice(&1u32.to_le_bytes());
        ind_tbl[0x4024..0x402c].copy_from_slice(&0x100u64.to_le_bytes());
        ind_tbl[0x402c..0x4034].copy_from_slice(&0x10000u64.to_le_bytes());
        ind_tbl[0x4034..0x4038].copy_from_slice(&1u32.to_le_bytes());

        let mut ex_tbl = vec![0u8; tbl_size];
        ex_tbl[4..8].copy_from_slice(&1u32.to_le_bytes());
        ex_tbl[8..16].copy_from_slice(&range_end.to_le_bytes());
        ex_tbl[0x4004..0x4008].copy_from_slice(&1u32.to_le_bytes());
        ex_tbl[0x4010..0x4018].copy_from_slice(&0u64.to_le_bytes());
        ex_tbl[0x4018] = 1; // plain = true for [0..0x9000)

        let ctx = Aes128Ctx::new(&[0x11u8; 16]);
        let upper = [0x22u8; 8];
        aes128_ctr_apply(&ctx, &upper, us_start + ind_off, &mut ind_tbl);
        aes128_ctr_apply(&ctx, &upper, us_start + ex_off, &mut ex_tbl);
        img[(us_start + ind_off) as usize..(us_start + ind_off) as usize + tbl_size].copy_from_slice(&ind_tbl);
        img[(us_start + ex_off) as usize..(us_start + ex_off) as usize + tbl_size].copy_from_slice(&ex_tbl);

        let fs = MemFs(img);
        let mk_nca = |end: u64, enc: u8, raw_hdr: [u8; 0x200]| -> NcaFile<'_, MemFs> {
            let f = Rc::new(RefCell::new(fs.open("", OpenMode::Read).unwrap()));
            let src = NcaDataSource::open_plain_nca(&fs, f, 0, us_start + us_len).unwrap();
            let mut sections: [NcaSectionInfo; 4] = Default::default();
            sections[0] = NcaSectionInfo { valid: true, start: us_start, end, fs_type: 1, hash_type: 0, encryption: enc, upper, raw: raw_hdr };
            NcaFile { src, content_type: 0, title_id: 1, key_generation: 1, key_area: 0, rights_id: [0; 16], enc_key_area: [[0; 16]; 4], sections, ctr_ctx: Some(Aes128Ctx::new(&[0x11u8; 16])) }
        };
        let mut raw = [0u8; 0x200];
        raw[0x100..0x108].copy_from_slice(&ind_off.to_le_bytes());
        raw[0x108..0x110].copy_from_slice(&(tbl_size as u64).to_le_bytes());
        raw[0x110..0x114].copy_from_slice(b"BKTR");
        raw[0x118..0x11c].copy_from_slice(&2u32.to_le_bytes());
        raw[0x120..0x128].copy_from_slice(&ex_off.to_le_bytes());
        raw[0x128..0x130].copy_from_slice(&(tbl_size as u64).to_le_bytes());
        raw[0x130..0x134].copy_from_slice(b"BKTR");
        raw[0x138..0x13c].copy_from_slice(&1u32.to_le_bytes());

        let mut base = mk_nca(us_start + 0x1000, 1, [0; 0x200]);
        let mut upd = mk_nca(us_start + us_len, 4, raw);
        let ks = KeyStore::default();
        let mut prog = UnpackProgress::default();
        let cancel = CancelToken::new();
        let mut view = BktrView::open(&mut base, 0, &mut upd, 0, &ks, &NoopZstd, &cancel, &mut prog, &mut UnpackProgress::default()).unwrap();

        let mut ok_buf = [0u8; 16];
        view.read(0, &mut ok_buf, &NoopZstd, &cancel, &mut prog, &mut UnpackProgress::default()).unwrap();
        assert_eq!(ok_buf, [0xAAu8; 16]);

        let mut bad_buf = [0u8; 32];
        let err = view.read(0x100, &mut bad_buf, &NoopZstd, &cancel, &mut prog, &mut UnpackProgress::default()).unwrap_err();
        assert!(matches!(err, UnpackError::InvalidFormat(ref m) if m.contains("BKTR patch read past range end")), "got {err:?}");

        view.relocs.push(BktrReloc { virt: 0x200, phys: range_end - 8, source: 1 });
        let err_cross = view.read(0x200, &mut bad_buf, &NoopZstd, &cancel, &mut prog, &mut UnpackProgress::default()).unwrap_err();
        assert!(matches!(err_cross, UnpackError::InvalidFormat(ref m) if m.contains("BKTR patch read past range end")), "got {err_cross:?}");
    }
}
