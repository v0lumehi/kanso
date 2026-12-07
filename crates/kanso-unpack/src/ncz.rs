//! NCZ (`NCZSECTN`, `NCZBLOCK` v1/v2 with 4-slot cache, and solid Zstd stream) reader.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::crypto::zeroize_bytes;
use crate::error::{CancelToken, ProgressSink, UnpackError, UnpackProgress};
use crate::keystore::join_path;
use crate::ncz_solid::parse_nczblock_header;
use crate::pfs0::{read_u64_le, subslice};
use crate::traits::{read_exact_at, UnpackFs, ZstdCodec};

/// Section entry parsed from an `NCZSECTN` table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NczSection {
    pub start: u64,
    pub end: u64,
    pub stream_off: u64,
    pub ctr: bool,
}

pub(crate) fn sections_are_contiguous_from_0x4000(
    sections: &[NczSection],
    virtual_size: u64,
) -> bool {
    if sections.is_empty() {
        return false;
    }
    let mut cur = 0x4000u64;
    for s in sections {
        if s.start != cur || s.end < s.start {
            return false;
        }
        cur = s.end;
    }
    cur == virtual_size
}

pub(crate) struct CachedBlock {
    idx: u64,
    data: Vec<u8>,
}

/// Backing data source for an NCA or NCZ entry inside a package.
pub struct NcaDataSource<'a, F: UnpackFs> {
    pub(crate) fs: &'a F,
    pkg_file: Rc<RefCell<F::File>>,
    pub is_ncz: bool,
    pub is_block: bool,
    pub packed: bool,
    pub entry_off: u64,
    pub entry_size: u64,
    pub virtual_size: u64,
    pub secs: Vec<NczSection>,
    block_shift: u32,
    block_total: u64,
    block_offsets: Vec<u64>,
    block_cache: [Option<CachedBlock>; 4],
    block_cache_next: usize,
    pub(crate) solid_ready: bool,
    pub solid_at: u64,
    pub solid_stream_sum: u64,
    pub(crate) solid_mem: Vec<u8>,
    pub(crate) solid_use_mem: bool,
    pub(crate) solid_tmp_file: Option<F::File>,
    pub(crate) solid_tmp_path: Option<String>,
    pub header_4000: Vec<u8>,
}

impl<F: UnpackFs> Drop for NcaDataSource<'_, F> {
    fn drop(&mut self) {
        self.solid_tmp_file = None;
        if let Some(path) = self.solid_tmp_path.take() {
            let _ = self.fs.remove_file(&path);
        }
        zeroize_bytes(&mut self.solid_mem);
        zeroize_bytes(&mut self.header_4000);
    }
}

impl<'a, F: UnpackFs> NcaDataSource<'a, F> {
    /// Opens a plain (non-NCZ) NCA data source, reading its `0xC00`-byte header.
    pub fn open_plain_nca(
        fs: &'a F,
        pkg_file: Rc<RefCell<F::File>>,
        entry_off: u64,
        entry_size: u64,
    ) -> Result<Self, UnpackError> {
        if entry_size < 0xC00 {
            return Err(UnpackError::InvalidFormat(String::from(
                "Truncated NCA header",
            )));
        }
        let mut header_4000 = vec![0u8; 0xC00];
        {
            let mut f = pkg_file.try_borrow_mut().map_err(|_| {
                UnpackError::Io(String::from("Package file handle already borrowed"))
            })?;
            read_exact_at(&mut *f, entry_off, 0, &mut header_4000)?;
        }
        Ok(Self {
            fs,
            pkg_file,
            is_ncz: false,
            is_block: false,
            packed: false,
            entry_off,
            entry_size,
            virtual_size: entry_size,
            secs: Vec::new(),
            block_shift: 0,
            block_total: 0,
            block_offsets: Vec::new(),
            block_cache: [None, None, None, None],
            block_cache_next: 0,
            solid_ready: false,
            solid_at: 0,
            solid_stream_sum: 0,
            solid_mem: Vec::new(),
            solid_use_mem: false,
            solid_tmp_file: None,
            solid_tmp_path: None,
            header_4000,
        })
    }

    /// Opens an NCZ source, parsing `NCZSECTN` and optional `NCZBLOCK` headers.
    pub fn open_ncz(
        fs: &'a F,
        pkg_file: Rc<RefCell<F::File>>,
        entry_off: u64,
        entry_size: u64,
        tmp_dir: &str,
        tmp_id: &str,
    ) -> Result<Self, UnpackError> {
        if entry_size < 0x4010 {
            return Err(UnpackError::InvalidFormat(String::from(
                "Truncated NCZ header",
            )));
        }
        let mut header_4000 = vec![0u8; 0x4000];
        let mut sec_hdr = [0u8; 16];
        {
            let mut f = pkg_file.try_borrow_mut().map_err(|_| {
                UnpackError::Io(String::from("Package file handle already borrowed"))
            })?;
            read_exact_at(&mut *f, entry_off, 0, &mut header_4000)?;
            read_exact_at(&mut *f, entry_off, 0x4000, &mut sec_hdr)?;
        }
        if sec_hdr.get(..8) != Some(b"NCZSECTN".as_slice()) {
            return Err(UnpackError::InvalidFormat(String::from(
                "Missing NCZSECTN header",
            )));
        }
        let count = read_u64_le(&sec_hdr, 8)?;
        if count == 0 || count > (1u64 << 16) {
            return Err(UnpackError::InvalidFormat(String::from(
                "Invalid NCZ section count",
            )));
        }
        let tbl_bytes = count
            .checked_mul(0x40)
            .ok_or(UnpackError::Overflow("NCZSECTN table"))?;
        let pos = 0x4010u64
            .checked_add(tbl_bytes)
            .ok_or(UnpackError::Overflow("NCZSECTN end"))?;
        if pos > entry_size {
            return Err(UnpackError::InvalidFormat(String::from(
                "NCZ section table truncated",
            )));
        }

        let tbl_usize =
            usize::try_from(tbl_bytes).map_err(|_| UnpackError::Overflow("NCZSECTN alloc"))?;
        let mut tbl = vec![0u8; tbl_usize];
        {
            let mut f = pkg_file.try_borrow_mut().map_err(|_| {
                UnpackError::Io(String::from("Package file handle already borrowed"))
            })?;
            read_exact_at(&mut *f, entry_off, 0x4010, &mut tbl)?;
        }

        let count_usize =
            usize::try_from(count).map_err(|_| UnpackError::Overflow("NCZ section count"))?;
        let mut secs = Vec::with_capacity(count_usize);
        let mut stream_sum = 0u64;
        let mut max_end = 0x4000u64;
        for i in 0..count_usize {
            let off = i * 0x40;
            let s_off = read_u64_le(&tbl, off)?;
            let s_size = read_u64_le(&tbl, off + 8)?;
            let s_kind = read_u64_le(&tbl, off + 16)?;
            let s_end = s_off
                .checked_add(s_size)
                .ok_or(UnpackError::Overflow("NCZ section end"))?;
            secs.push(NczSection {
                start: s_off,
                end: s_end,
                stream_off: stream_sum,
                ctr: s_kind == 3 || s_kind == 4,
            });
            stream_sum = stream_sum
                .checked_add(s_size)
                .ok_or(UnpackError::Overflow("NCZ stream sum"))?;
            if s_end > max_end {
                max_end = s_end;
            }
        }

        let virtual_size = max_end;
        let span_len = max_end - 0x4000;
        let contiguous = sections_are_contiguous_from_0x4000(&secs, virtual_size);

        let mut magic8 = [0u8; 8];
        if pos + 8 <= entry_size {
            let mut f = pkg_file.try_borrow_mut().map_err(|_| {
                UnpackError::Io(String::from("Package file handle already borrowed"))
            })?;
            read_exact_at(&mut *f, entry_off, pos, &mut magic8)?;
        }

        if magic8.as_slice() == b"NCZBLOCK" {
            let bh = parse_nczblock_header(
                &pkg_file,
                entry_off,
                entry_size,
                pos,
                span_len,
                stream_sum,
                contiguous,
            )?;
            Ok(Self {
                fs,
                pkg_file,
                is_ncz: true,
                is_block: true,
                packed: bh.packed,
                entry_off,
                entry_size,
                virtual_size,
                secs,
                block_shift: bh.block_shift,
                block_total: bh.block_total,
                block_offsets: bh.block_offsets,
                block_cache: [None, None, None, None],
                block_cache_next: 0,
                solid_ready: false,
                solid_at: 0,
                solid_stream_sum: 0,
                solid_mem: Vec::new(),
                solid_use_mem: false,
                solid_tmp_file: None,
                solid_tmp_path: None,
                header_4000,
            })
        } else {
            let tmp_name = format!(".kanso_ncz_tmp_{tmp_id}.bin");
            let solid_tmp_path = Some(join_path(tmp_dir, &tmp_name));
            Ok(Self {
                fs,
                pkg_file,
                is_ncz: true,
                is_block: false,
                packed: !contiguous,
                entry_off,
                entry_size,
                virtual_size,
                secs,
                block_shift: 0,
                block_total: 0,
                block_offsets: Vec::new(),
                block_cache: [None, None, None, None],
                block_cache_next: 0,
                solid_ready: false,
                solid_at: pos,
                solid_stream_sum: stream_sum,
                solid_mem: Vec::new(),
                solid_use_mem: false,
                solid_tmp_file: None,
                solid_tmp_path,
                header_4000,
            })
        }
    }

    /// Reads exact bytes from the underlying package file relative to this NCA/NCZ entry.
    pub(crate) fn read_pkg_exact(&self, rel_off: u64, dst: &mut [u8]) -> Result<(), UnpackError> {
        let mut f = self.pkg_file.try_borrow_mut().map_err(|_| {
            UnpackError::Io(String::from("Package file handle already borrowed"))
        })?;
        read_exact_at(&mut *f, self.entry_off, rel_off, dst)
    }

    fn decode_block_slot<Z: ZstdCodec>(
        &mut self,
        idx: u64,
        zstd: &Z,
    ) -> Result<usize, UnpackError> {
        for (slot, entry) in self.block_cache.iter().enumerate() {
            if let Some(b) = entry {
                if b.idx == idx {
                    return Ok(slot);
                }
            }
        }

        let bs = 1u64 << self.block_shift;
        let blk_start = idx
            .checked_mul(bs)
            .ok_or(UnpackError::Overflow("NCZ block start"))?;
        if blk_start >= self.block_total {
            return Err(UnpackError::InvalidFormat(String::from(
                "NCZBLOCK index out of range",
            )));
        }
        let rem = self.block_total - blk_start;
        let want = usize::try_from(rem.min(bs))
            .map_err(|_| UnpackError::Overflow("NCZBLOCK block size"))?;

        let idx_usize =
            usize::try_from(idx).map_err(|_| UnpackError::Overflow("NCZBLOCK block index"))?;
        let c_start = *self
            .block_offsets
            .get(idx_usize)
            .ok_or_else(|| UnpackError::InvalidFormat(String::from("Missing block start")))?;
        let c_end = *self
            .block_offsets
            .get(idx_usize + 1)
            .ok_or_else(|| UnpackError::InvalidFormat(String::from("Missing block end")))?;
        let c_len = usize::try_from(
            c_end
                .checked_sub(c_start)
                .ok_or(UnpackError::Overflow("NCZBLOCK compressed len"))?,
        )
        .map_err(|_| UnpackError::Overflow("NCZBLOCK compressed alloc"))?;

        let mut raw = vec![0u8; c_len];
        if c_len > 0 {
            self.read_pkg_exact(c_start, &mut raw)?;
        }

        let mut out = vec![0u8; want];
        if c_len == want {
            out.copy_from_slice(&raw);
        } else {
            let dec = zstd.decompress_into(&raw, &mut out)?;
            if dec != want {
                return Err(UnpackError::Zstd(format!(
                    "NCZBLOCK {idx} decompressed {dec} bytes, expected {want}"
                )));
            }
        }

        let slot = self.block_cache_next & 3;
        self.block_cache_next = self.block_cache_next.wrapping_add(1);
        if let Some(slot_ref) = self.block_cache.get_mut(slot) {
            *slot_ref = Some(CachedBlock { idx, data: out });
        }
        Ok(slot)
    }

    fn read_block_stream_range<Z: ZstdCodec>(
        &mut self,
        stream_off: u64,
        dst: &mut [u8],
        zstd: &Z,
    ) -> Result<(), UnpackError> {
        let bs = 1u64 << self.block_shift;
        let mask = bs - 1;
        let mut pos = 0usize;
        while pos < dst.len() {
            let s = stream_off
                .checked_add(pos as u64)
                .ok_or(UnpackError::Overflow("NCZBLOCK stream offset"))?;
            let blk = s >> self.block_shift;
            let within = (s & mask) as usize;
            let slot = self.decode_block_slot(blk, zstd)?;
            let blen = self
                .block_cache
                .get(slot)
                .and_then(|o| o.as_ref())
                .map(|b| b.data.len())
                .unwrap_or(0);
            if within >= blen {
                return Err(UnpackError::InvalidFormat(String::from(
                    "NCZBLOCK offset past decoded block",
                )));
            }
            let n = (blen - within).min(dst.len() - pos);
            let src_slice = self
                .block_cache
                .get(slot)
                .and_then(|o| o.as_ref())
                .and_then(|b| b.data.get(within..within + n))
                .ok_or_else(|| UnpackError::InvalidFormat(String::from("Bad block cache slice")))?;
            let dst_slice = dst
                .get_mut(pos..pos + n)
                .ok_or(UnpackError::Overflow("NCZBLOCK dst slice"))?;
            dst_slice.copy_from_slice(src_slice);
            pos += n;
        }
        Ok(())
    }

    /// Reads decrypted plain bytes from an NCZ at virtual NCA offset `abs_off`.
    pub fn read_ncz_plain<Z: ZstdCodec, P: ProgressSink>(
        &mut self,
        abs_off: u64,
        dst: &mut [u8],
        zstd: &Z,
        cancel: &CancelToken,
        progress: &mut P,
        prog_state: &mut UnpackProgress,
    ) -> Result<(), UnpackError> {
        let len_u64 = u64::try_from(dst.len()).map_err(|_| UnpackError::Overflow("NCZ read len"))?;
        let end_off = abs_off
            .checked_add(len_u64)
            .ok_or(UnpackError::Overflow("NCZ read end"))?;
        if end_off > self.virtual_size {
            return Err(UnpackError::InvalidFormat(String::from(
                "NCZ read past virtual size",
            )));
        }

        let mut head = 0usize;
        if abs_off < 0x4000 {
            let avail = (0x4000 - abs_off) as usize;
            head = avail.min(dst.len());
            let src = subslice(&self.header_4000, abs_off as usize, head)?;
            if let Some(d) = dst.get_mut(..head) {
                d.copy_from_slice(src);
            }
        }
        if head == dst.len() {
            return Ok(());
        }

        let rem_off = abs_off + head as u64;
        let rem_dst = dst
            .get_mut(head..)
            .ok_or(UnpackError::Overflow("NCZ remainder slice"))?;
        let rem_len = rem_dst.len();

        if !self.is_block {
            self.ensure_solid_decoded(zstd, cancel, progress, prog_state)?;
        }

        if !self.packed {
            let soff = rem_off - 0x4000;
            if self.is_block {
                return self.read_block_stream_range(soff, rem_dst, zstd);
            }
            return self.read_solid_range(soff, rem_dst);
        }

        rem_dst.fill(0);
        let end = rem_off + rem_len as u64;
        let secs = self.secs.clone();
        for s in secs {
            if s.end <= rem_off || s.start >= end {
                continue;
            }
            let a = s.start.max(rem_off);
            let b = s.end.min(end);
            let soff = s.stream_off + (a - s.start);
            let n = usize::try_from(b - a).map_err(|_| UnpackError::Overflow("NCZ span"))?;
            let out_off = usize::try_from(a - rem_off)
                .map_err(|_| UnpackError::Overflow("NCZ out offset"))?;
            let outp = rem_dst
                .get_mut(out_off..out_off + n)
                .ok_or(UnpackError::Overflow("NCZ out slice"))?;
            if self.is_block {
                self.read_block_stream_range(soff, outp, zstd)?;
            } else {
                self.read_solid_range(soff, outp)?;
            }
        }
        Ok(())
    }
}
