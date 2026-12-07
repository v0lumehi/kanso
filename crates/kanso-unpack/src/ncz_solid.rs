//! Solid Zstd stream decompression and `NCZBLOCK` header parsing helpers.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::error::{CancelToken, ProgressSink, UnpackError, UnpackProgress, UnpackState};
use crate::ncz::{sections_are_contiguous_from_0x4000, NcaDataSource};
use crate::pfs0::{read_u32_le, read_u64_le, subslice};
use crate::traits::{read_exact_at, write_all, OpenMode, UnpackFile, UnpackFs, ZstdCodec, ZstdDStream};

const SOLID_MEM_LIMIT: u64 = 8 * 1024 * 1024;
const SOLID_IN_BUF: usize = 512 * 1024;
const SOLID_OUT_BUF: usize = 1024 * 1024;

pub(crate) struct NczBlockHeader {
    pub packed: bool,
    pub block_shift: u32,
    pub block_total: u64,
    pub block_offsets: Vec<u64>,
}

pub(crate) fn parse_nczblock_header<F: UnpackFile>(
    pkg_file: &RefCell<F>,
    entry_off: u64,
    entry_size: u64,
    pos: u64,
    span_len: u64,
    stream_sum: u64,
    contiguous: bool,
) -> Result<NczBlockHeader, UnpackError> {
    let mut bh = [0u8; 24];
    if pos + 24 > entry_size {
        return Err(UnpackError::InvalidFormat(String::from(
            "Truncated NCZBLOCK header",
        )));
    }
    {
        let mut f = pkg_file.try_borrow_mut().map_err(|_| {
            UnpackError::Io(String::from("Package file handle already borrowed"))
        })?;
        read_exact_at(&mut *f, entry_off, pos, &mut bh)?;
    }

    let ver = bh[8];
    let btype = bh[9];
    let exp = bh[11];
    let nblocks = u64::from(read_u32_le(&bh, 12)?);
    let total = read_u64_le(&bh, 16)?;

    if (ver != 1 && ver != 2) || btype != 1 || !(12..=30).contains(&exp) {
        return Err(UnpackError::UnsupportedVersion(String::from(
            "Unsupported NCZBLOCK version or block size",
        )));
    }
    let packed = if contiguous && total == span_len {
        false
    } else if total == stream_sum {
        true
    } else if total == span_len {
        false
    } else {
        return Err(UnpackError::InvalidFormat(String::from(
            "NCZBLOCK total size mismatch",
        )));
    };
    if total > 0 && nblocks == 0 {
        return Err(UnpackError::InvalidFormat(String::from(
            "NCZBLOCK has zero blocks for non-empty payload",
        )));
    }

    let sizes_bytes = nblocks
        .checked_mul(4)
        .ok_or(UnpackError::Overflow("NCZBLOCK size table"))?;
    let data_start = pos
        .checked_add(24)
        .and_then(|v| v.checked_add(sizes_bytes))
        .ok_or(UnpackError::Overflow("NCZBLOCK data start"))?;
    if data_start > entry_size {
        return Err(UnpackError::InvalidFormat(String::from(
            "NCZBLOCK sizes past EOF",
        )));
    }

    let sizes_usize = usize::try_from(sizes_bytes)
        .map_err(|_| UnpackError::Overflow("NCZBLOCK size table alloc"))?;
    let mut sz_raw = vec![0u8; sizes_usize];
    {
        let mut f = pkg_file.try_borrow_mut().map_err(|_| {
            UnpackError::Io(String::from("Package file handle already borrowed"))
        })?;
        read_exact_at(&mut *f, entry_off, pos + 24, &mut sz_raw)?;
    }

    let nblocks_usize =
        usize::try_from(nblocks).map_err(|_| UnpackError::Overflow("NCZBLOCK count"))?;
    let mut block_offsets = Vec::with_capacity(nblocks_usize + 1);
    let mut cur = data_start;
    block_offsets.push(cur);
    for i in 0..nblocks_usize {
        let cs = u64::from(read_u32_le(&sz_raw, i * 4)?);
        cur = cur
            .checked_add(cs)
            .ok_or(UnpackError::Overflow("NCZBLOCK offset"))?;
        block_offsets.push(cur);
    }
    if cur > entry_size {
        return Err(UnpackError::InvalidFormat(String::from(
            "NCZBLOCK compressed data truncated",
        )));
    }

    Ok(NczBlockHeader {
        packed,
        block_shift: u32::from(exp),
        block_total: total,
        block_offsets,
    })
}

impl<F: UnpackFs> NcaDataSource<'_, F> {
    pub(crate) fn ensure_solid_decoded<Z: ZstdCodec, P: ProgressSink>(
        &mut self,
        zstd: &Z,
        cancel: &CancelToken,
        progress: &mut P,
        prog_state: &mut UnpackProgress,
    ) -> Result<(), UnpackError> {
        if self.solid_ready {
            return Ok(());
        }
        let span_len = self
            .virtual_size
            .checked_sub(0x4000)
            .ok_or(UnpackError::Overflow("NCZ span_len"))?;
        let contiguous = sections_are_contiguous_from_0x4000(&self.secs, self.virtual_size);
        let max_allowed = span_len.max(self.solid_stream_sum);
        let mut to_mem = self.solid_stream_sum <= SOLID_MEM_LIMIT && span_len <= SOLID_MEM_LIMIT;
        let mut mem_cap = 0usize;
        let mut mem = Vec::new();
        if to_mem {
            match usize::try_from(max_allowed) {
                Ok(cap) => {
                    mem_cap = cap;
                    if mem.try_reserve_exact(mem_cap).is_err() {
                        to_mem = false;
                    }
                }
                Err(_) => {
                    to_mem = false;
                }
            }
        }

        let mut tf = if !to_mem {
            let path = self.solid_tmp_path.as_deref().ok_or_else(|| {
                UnpackError::Io(String::from("Missing solid temp file path"))
            })?;
            let _ = self.fs.remove_file(path);
            Some(self.fs.open(path, OpenMode::ReadWriteCreate)?)
        } else {
            None
        };

        if !to_mem {
            prog_state.state = UnpackState::Running;
            prog_state.bytes_total = if self.solid_stream_sum > 0 {
                self.solid_stream_sum
            } else {
                span_len
            };
            prog_state.bytes_done = 0;
            prog_state.phase = String::from("Decompressing NSZ");
            progress.on_progress(prog_state);
        }

        let mut zs = zstd.create_dstream()?;
        let mut in_buf = vec![0u8; SOLID_IN_BUF];
        let mut out_buf = vec![0u8; SOLID_OUT_BUF];

        let mut in_pos = self.solid_at;
        let in_end = self.entry_size;
        let mut written = 0u64;
        let mut frame_done = false;

        while in_pos < in_end && !frame_done {
            if cancel.is_cancelled() {
                return Err(UnpackError::Cancelled);
            }
            let to_read = usize::try_from((in_end - in_pos).min(SOLID_IN_BUF as u64))
                .map_err(|_| UnpackError::Overflow("Solid NCZ read chunk"))?;
            let in_slice = in_buf
                .get_mut(..to_read)
                .ok_or(UnpackError::Overflow("Solid NCZ in_buf"))?;
            self.read_pkg_exact(in_pos, in_slice)?;
            in_pos += to_read as u64;

            let mut zi_pos = 0usize;
            while zi_pos < to_read {
                if cancel.is_cancelled() {
                    return Err(UnpackError::Cancelled);
                }
                let mut zo_pos = 0usize;
                let done = zs.decompress_step(in_slice, &mut zi_pos, &mut out_buf, &mut zo_pos)?;
                if zo_pos > 0 {
                    let chunk = out_buf
                        .get(..zo_pos)
                        .ok_or(UnpackError::Overflow("Solid NCZ out_buf"))?;
                    let next_written = written
                        .checked_add(zo_pos as u64)
                        .ok_or(UnpackError::Overflow("Solid NCZ written"))?;
                    if to_mem {
                        if next_written > (mem_cap as u64) {
                            return Err(UnpackError::InvalidFormat(String::from(
                                "Solid NSZ memory buffer overflow",
                            )));
                        }
                        mem.extend_from_slice(chunk);
                    } else {
                        if next_written > max_allowed {
                            return Err(UnpackError::Zstd(String::from(
                                "Solid NSZ decompressed stream exceeds expected size",
                            )));
                        }
                        if let Some(ref mut f) = tf {
                            write_all(f, chunk)?;
                            prog_state.bytes_done = next_written;
                            progress.on_progress(prog_state);
                        }
                    }
                    written = next_written;
                }
                if done {
                    frame_done = true;
                    break;
                }
            }
        }

        if !frame_done {
            loop {
                if cancel.is_cancelled() {
                    return Err(UnpackError::Cancelled);
                }
                let mut zi_pos = 0usize;
                let mut zo_pos = 0usize;
                let done = zs.decompress_step(&[], &mut zi_pos, &mut out_buf, &mut zo_pos)?;
                if zo_pos > 0 {
                    let chunk = out_buf
                        .get(..zo_pos)
                        .ok_or(UnpackError::Overflow("Solid NCZ drain out_buf"))?;
                    let next_written = written
                        .checked_add(zo_pos as u64)
                        .ok_or(UnpackError::Overflow("Solid NCZ written"))?;
                    if to_mem {
                        if next_written > (mem_cap as u64) {
                            return Err(UnpackError::InvalidFormat(String::from(
                                "Solid NSZ memory buffer overflow",
                            )));
                        }
                        mem.extend_from_slice(chunk);
                    } else {
                        if next_written > max_allowed {
                            return Err(UnpackError::Zstd(String::from(
                                "Solid NSZ decompressed stream exceeds expected size",
                            )));
                        }
                        if let Some(ref mut f) = tf {
                            write_all(f, chunk)?;
                            prog_state.bytes_done = next_written;
                            progress.on_progress(prog_state);
                        }
                    }
                    written = next_written;
                }
                if done {
                    frame_done = true;
                    break;
                }
                if zo_pos == 0 {
                    break;
                }
            }
        }

        if !frame_done || (written != span_len && written != self.solid_stream_sum) {
            return Err(UnpackError::Zstd(String::from(
                "Truncated solid NSZ stream",
            )));
        }
        if let Some(mut f) = tf {
            f.flush()?;
            self.solid_tmp_file = Some(f);
        }
        self.solid_use_mem = to_mem;
        self.solid_mem = mem;
        self.packed = (written == self.solid_stream_sum) && (!contiguous || written != span_len);
        self.solid_ready = true;
        Ok(())
    }

    pub(crate) fn read_solid_range(&mut self, soff: u64, dst: &mut [u8]) -> Result<(), UnpackError> {
        if self.solid_use_mem {
            let start =
                usize::try_from(soff).map_err(|_| UnpackError::Overflow("Solid mem offset"))?;
            let s = subslice(&self.solid_mem, start, dst.len())?;
            dst.copy_from_slice(s);
            return Ok(());
        }
        let tf = self.solid_tmp_file.as_mut().ok_or_else(|| {
            UnpackError::Io(format!(
                "Solid NSZ temp file is not open ({:?})",
                self.solid_tmp_path
            ))
        })?;
        read_exact_at(tf, 0, soff, dst)
    }
}
