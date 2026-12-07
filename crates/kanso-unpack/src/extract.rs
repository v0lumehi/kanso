//! ExeFS, direct solid-NCZ, and Control NCA metadata extractors.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CancelToken, ProgressSink, UnpackError, UnpackProgress};
use crate::keystore::{join_path, KeyStore};
use crate::nca::{ivfc_data_span, NcaFile};
use crate::ncz::sections_are_contiguous_from_0x4000;
use crate::pfs0::{is_safe_filename, parse_pfs0_slice, read_u32_le, read_u64_le, subslice};
use crate::traits::{write_all, OpenMode, UnpackFile, UnpackFs, ZstdCodec, ZstdDStream};

const DIRECT_IN_BUF: usize = 256 * 1024;
const DIRECT_OUT_BUF: usize = 1024 * 1024;

pub(crate) fn write_exefs_from_pfs0<F: UnpackFs>(
    pfs: &[u8],
    out_dir: &str,
    fs: &F,
) -> Result<(), UnpackError> {
    let entries = parse_pfs0_slice(pfs)?;
    let exefs_dir = join_path(out_dir, "exefs");
    fs.create_dir_all(&exefs_dir)?;

    for entry in entries {
        if !is_safe_filename(&entry.name) {
            continue;
        }
        let off =
            usize::try_from(entry.offset).map_err(|_| UnpackError::Overflow("ExeFS offset"))?;
        let sz = usize::try_from(entry.size).map_err(|_| UnpackError::Overflow("ExeFS size"))?;
        let payload = subslice(pfs, off, sz)?;
        let dst_path = join_path(&exefs_dir, &entry.name);
        let mut wf = fs.open(&dst_path, OpenMode::WriteTruncate)?;
        if !payload.is_empty() {
            write_all(&mut wf, payload)?;
        }
        wf.flush()?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn extract_exefs_from_nca<F: UnpackFs, Z: ZstdCodec, P: ProgressSink>(
    nca: &mut NcaFile<'_, F>,
    ks: &KeyStore,
    out_dir: &str,
    fs: &F,
    zstd: &Z,
    cancel: &CancelToken,
    progress: &mut P,
    prog_state: &mut UnpackProgress,
) -> Result<(), UnpackError> {
    let (valid, hash_type, doff, dsize) = {
        let s = &nca.sections[0];
        let doff = read_u64_le(&s.raw, 0x40).unwrap_or(0);
        let dsize = read_u64_le(&s.raw, 0x48).unwrap_or(0);
        (s.valid, s.hash_type, doff, dsize)
    };
    if !valid {
        return Err(UnpackError::InvalidFormat(String::from(
            "Program NCA has no ExeFS section",
        )));
    }
    if hash_type != 2 {
        return Err(UnpackError::InvalidFormat(String::from(
            "ExeFS section missing hierarchical SHA-256 header",
        )));
    }
    if !(16..=512 * 1024 * 1024).contains(&dsize) {
        return Err(UnpackError::InvalidFormat(String::from(
            "Invalid ExeFS size",
        )));
    }

    let len = usize::try_from(dsize).map_err(|_| UnpackError::Overflow("ExeFS alloc"))?;
    let mut pfs = Vec::new();
    pfs.try_reserve_exact(len)
        .map_err(|_| UnpackError::Io(String::from("Out of memory allocating ExeFS buffer")))?;
    pfs.resize(len, 0);

    nca.read_section_plain(0, ks, doff, &mut pfs, zstd, cancel, progress, prog_state)?;
    write_exefs_from_pfs0(&pfs, out_dir, fs)
}

pub(crate) fn try_solid_ncz_direct_extract<F: UnpackFs, Z: ZstdCodec, P: ProgressSink>(
    nca: &mut NcaFile<'_, F>,
    out_dir: &str,
    fs: &F,
    zstd: &Z,
    cancel: &CancelToken,
    progress: &mut P,
    prog_state: &mut UnpackProgress,
) -> Result<bool, UnpackError> {
    if !nca.src.is_ncz || nca.src.is_block {
        return Ok(false);
    }
    let Some(span) = nca.src.virtual_size.checked_sub(0x4000) else {
        return Ok(false);
    };
    if nca.src.solid_stream_sum != span
        || !sections_are_contiguous_from_0x4000(&nca.src.secs, nca.src.virtual_size)
    {
        return Ok(false);
    }
    let s0 = &nca.sections[0];
    let s1 = &nca.sections[1];
    if !s0.valid || !s1.valid || s0.hash_type != 2 {
        return Ok(false);
    }
    let (Ok(ex_doff), Ok(ex_dsize)) = (read_u64_le(&s0.raw, 0x40), read_u64_le(&s0.raw, 0x48))
    else {
        return Ok(false);
    };
    let Some((ivfc_off, ivfc_size)) = ivfc_data_span(s1, true) else {
        return Ok(false);
    };
    if !(16..=128 * 1024 * 1024).contains(&ex_dsize) {
        return Ok(false);
    }

    let s0_span = s0.end.saturating_sub(s0.start);
    if !ex_doff.checked_add(ex_dsize).is_some_and(|e| e <= s0_span) {
        return Err(UnpackError::InvalidFormat(String::from(
            "Direct NSZ ExeFS span exceeds section bounds",
        )));
    }
    let ex_abs_start = s0
        .start
        .checked_add(ex_doff)
        .ok_or(UnpackError::Overflow("Direct ExeFS start"))?;
    let ex_abs_end = ex_abs_start
        .checked_add(ex_dsize)
        .ok_or(UnpackError::Overflow("Direct ExeFS end"))?;
    let rom_abs_start = s1
        .start
        .checked_add(ivfc_off)
        .ok_or(UnpackError::Overflow("Direct RomFS start"))?;
    let rom_abs_end = rom_abs_start
        .checked_add(ivfc_size)
        .ok_or(UnpackError::Overflow("Direct RomFS end"))?;
    let stream_stop = ex_abs_end.max(rom_abs_end);
    let bytes_total = ivfc_size
        .checked_add(ex_dsize)
        .ok_or(UnpackError::Overflow("Direct NSZ total bytes"))?;

    let ex_len = usize::try_from(ex_dsize).map_err(|_| UnpackError::Overflow("Direct ExeFS"))?;
    let mut exefs_buf = Vec::new();
    if exefs_buf.try_reserve_exact(ex_len).is_err() {
        return Ok(false);
    }
    exefs_buf.resize(ex_len, 0);

    let rom_path = join_path(out_dir, "romfs.bin");
    let mut rom_f = fs.open(&rom_path, OpenMode::WriteTruncate)?;

    let mut zs = zstd.create_dstream()?;
    let mut in_buf = vec![0u8; DIRECT_IN_BUF];
    let mut out_buf = vec![0u8; DIRECT_OUT_BUF];

    prog_state.bytes_total = bytes_total;
    prog_state.bytes_done = 0;
    prog_state.phase = String::from("Streaming NSZ (ExeFS + RomFS)");
    progress.on_progress(prog_state);

    let mut in_pos = nca.src.solid_at;
    let in_end = nca.src.entry_size;
    let mut abs_cur = 0x4000u64;
    let mut finished = false;

    while in_pos < in_end && !finished {
        if cancel.is_cancelled() {
            return Err(UnpackError::Cancelled);
        }
        let to_read = usize::try_from((in_end - in_pos).min(DIRECT_IN_BUF as u64))
            .map_err(|_| UnpackError::Overflow("Direct NSZ read"))?;
        let in_slice = in_buf
            .get_mut(..to_read)
            .ok_or(UnpackError::Overflow("Direct in_buf"))?;
        nca.src.read_pkg_exact(in_pos, in_slice)?;
        in_pos += to_read as u64;

        let mut zi_pos = 0usize;
        while zi_pos < to_read {
            if cancel.is_cancelled() {
                return Err(UnpackError::Cancelled);
            }
            let mut zo_pos = 0usize;
            let done = zs.decompress_step(in_slice, &mut zi_pos, &mut out_buf, &mut zo_pos)?;
            if zo_pos > 0 {
                let chunk_start = abs_cur;
                let chunk_end = abs_cur
                    .checked_add(zo_pos as u64)
                    .ok_or(UnpackError::Overflow("Direct NSZ chunk end"))?;

                if chunk_start < ex_abs_end && chunk_end > ex_abs_start {
                    let a = chunk_start.max(ex_abs_start);
                    let b = chunk_end.min(ex_abs_end);
                    let dst_off = usize::try_from(a - ex_abs_start)
                        .map_err(|_| UnpackError::Overflow("Direct ExeFS dst"))?;
                    let src_off = usize::try_from(a - chunk_start)
                        .map_err(|_| UnpackError::Overflow("Direct ExeFS src"))?;
                    let n = usize::try_from(b - a)
                        .map_err(|_| UnpackError::Overflow("Direct ExeFS len"))?;
                    let src = subslice(&out_buf, src_off, n)?;
                    if let Some(dst) = exefs_buf.get_mut(dst_off..dst_off + n) {
                        dst.copy_from_slice(src);
                    }
                    prog_state.bytes_done += b - a;
                }
                if chunk_start < rom_abs_end && chunk_end > rom_abs_start {
                    let a = chunk_start.max(rom_abs_start);
                    let b = chunk_end.min(rom_abs_end);
                    let src_off = usize::try_from(a - chunk_start)
                        .map_err(|_| UnpackError::Overflow("Direct RomFS src"))?;
                    let n = usize::try_from(b - a)
                        .map_err(|_| UnpackError::Overflow("Direct RomFS len"))?;
                    let src = subslice(&out_buf, src_off, n)?;
                    write_all(&mut rom_f, src)?;
                    prog_state.bytes_done += b - a;
                }
                progress.on_progress(prog_state);
                abs_cur = chunk_end;
            }
            if done || abs_cur >= stream_stop {
                finished = true;
                break;
            }
        }
    }

    if !finished {
        loop {
        if cancel.is_cancelled() {
            return Err(UnpackError::Cancelled);
        }
        let mut zi_pos = 0usize;
        let mut zo_pos = 0usize;
        let done = zs.decompress_step(&[], &mut zi_pos, &mut out_buf, &mut zo_pos)?;
        if zo_pos > 0 {
            let chunk_start = abs_cur;
            let chunk_end = abs_cur
                .checked_add(zo_pos as u64)
                .ok_or(UnpackError::Overflow("Direct NSZ chunk end"))?;
            if chunk_start < ex_abs_end && chunk_end > ex_abs_start {
                let a = chunk_start.max(ex_abs_start);
                let b = chunk_end.min(ex_abs_end);
                let dst_off = usize::try_from(a - ex_abs_start)
                    .map_err(|_| UnpackError::Overflow("Direct ExeFS dst"))?;
                let src_off = usize::try_from(a - chunk_start)
                    .map_err(|_| UnpackError::Overflow("Direct ExeFS src"))?;
                let n = usize::try_from(b - a)
                    .map_err(|_| UnpackError::Overflow("Direct ExeFS len"))?;
                let src = subslice(&out_buf, src_off, n)?;
                if let Some(dst) = exefs_buf.get_mut(dst_off..dst_off + n) {
                    dst.copy_from_slice(src);
                }
                prog_state.bytes_done += b - a;
            }
            if chunk_start < rom_abs_end && chunk_end > rom_abs_start {
                let a = chunk_start.max(rom_abs_start);
                let b = chunk_end.min(rom_abs_end);
                let src_off = usize::try_from(a - chunk_start)
                    .map_err(|_| UnpackError::Overflow("Direct RomFS src"))?;
                let n = usize::try_from(b - a)
                    .map_err(|_| UnpackError::Overflow("Direct RomFS len"))?;
                let src = subslice(&out_buf, src_off, n)?;
                write_all(&mut rom_f, src)?;
                prog_state.bytes_done += b - a;
            }
            progress.on_progress(prog_state);
            abs_cur = chunk_end;
        }
        if done || abs_cur >= stream_stop || zo_pos == 0 {
            break;
        }
        }
    }

    if abs_cur < stream_stop {
        return Err(UnpackError::Zstd(alloc::format!(
            "Truncated solid NSZ stream: decoded up to {abs_cur:#x}, expected {stream_stop:#x}"
        )));
    }
    rom_f.flush()?;
    drop(rom_f);
    write_exefs_from_pfs0(&exefs_buf, out_dir, fs)?;
    Ok(true)
}

fn cstr_prefix(bytes: &[u8], max_len: usize) -> String {
    let capped = bytes.get(..bytes.len().min(max_len)).unwrap_or(bytes);
    let end = capped
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(capped.len());
    String::from_utf8_lossy(capped.get(..end).unwrap_or(capped)).into_owned()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn try_extract_control_nacp<F: UnpackFs, Z: ZstdCodec, P: ProgressSink>(
    ctrl: &mut NcaFile<'_, F>,
    ks: &KeyStore,
    out_dir: &str,
    fs: &F,
    zstd: &Z,
    cancel: &CancelToken,
    progress: &mut P,
    prog_state: &mut UnpackProgress,
) -> Result<(Option<String>, Option<String>), UnpackError> {
    if !ctrl.sections[0].valid {
        return Ok((None, None));
    }
    let Some((ivfc_off, ivfc_size)) = ivfc_data_span(&ctrl.sections[0], true) else {
        return Ok((None, None));
    };
    if !(0x50..=64 * 1024 * 1024).contains(&ivfc_size) {
        return Ok((None, None));
    }

    let rom_len = usize::try_from(ivfc_size).map_err(|_| UnpackError::Overflow("Control RomFS"))?;
    let mut rom = Vec::new();
    if rom.try_reserve_exact(rom_len).is_err() {
        return Ok((None, None));
    }
    rom.resize(rom_len, 0);
    ctrl.read_section_plain(0, ks, ivfc_off, &mut rom, zstd, cancel, progress, prog_state)?;

    if read_u64_le(&rom, 0)? != 0x50 {
        return Ok((None, None));
    }
    let dm_off =
        usize::try_from(read_u64_le(&rom, 0x18)?).map_err(|_| UnpackError::Overflow("dm"))?;
    let dm_size =
        usize::try_from(read_u64_le(&rom, 0x20)?).map_err(|_| UnpackError::Overflow("dm_sz"))?;
    let fm_off =
        usize::try_from(read_u64_le(&rom, 0x38)?).map_err(|_| UnpackError::Overflow("fm"))?;
    let fm_size =
        usize::try_from(read_u64_le(&rom, 0x40)?).map_err(|_| UnpackError::Overflow("fm_sz"))?;
    let data_off =
        usize::try_from(read_u64_le(&rom, 0x48)?).map_err(|_| UnpackError::Overflow("data"))?;

    let dirs = subslice(&rom, dm_off, dm_size)?;
    let files = subslice(&rom, fm_off, fm_size)?;
    if data_off > rom.len() || dirs.len() < 0x18 {
        return Ok((None, None));
    }

    let mut out_title = None;
    let mut out_ver = None;
    let mut f = read_u32_le(dirs, 12)?;
    let max_steps = (fm_size / 0x20) + 1;
    let mut steps = 0usize;

    while f != u32::MAX && steps < max_steps {
        steps += 1;
        let f_usize = f as usize;
        if f_usize.checked_add(0x20).is_none_or(|end| end > files.len()) {
            break;
        }
        let nlen = read_u32_le(files, f_usize + 0x1C)? as usize;
        let name_start = f_usize + 0x20;
        let name_opt = name_start
            .checked_add(nlen)
            .and_then(|end| files.get(name_start..end));
        if let Some(name_bytes) = name_opt {
            let foff = read_u64_le(files, f_usize + 8)?;
            let fsz = read_u64_le(files, f_usize + 16)?;
            if let (Ok(foff_u), Ok(fsz_u)) = (usize::try_from(foff), usize::try_from(fsz)) {
                let abs_start = data_off.checked_add(foff_u);
                if let Some(payload) = abs_start.and_then(|s| subslice(&rom, s, fsz_u).ok()) {
                    if name_bytes == b"control.nacp" {
                        let nacp_path = join_path(out_dir, "control.nacp");
                        if let Ok(mut wf) = fs.open(&nacp_path, OpenMode::WriteTruncate) {
                            let _ = write_all(&mut wf, payload);
                            let _ = wf.flush();
                        }
                        if payload.len() >= 0x3070 {
                            if payload.get(0x3215).copied().unwrap_or(1) == 0 {
                                for l in 0..16 {
                                    let off = l * 0x300;
                                    if payload.get(off).copied().unwrap_or(0) != 0 {
                                        if let Some(title_slice) = payload.get(off..off + 0x200) {
                                            let t = cstr_prefix(title_slice, 255);
                                            if !t.is_empty() {
                                                out_title = Some(t);
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            if payload.get(0x3060).copied().unwrap_or(0) != 0 {
                                if let Some(ver_slice) = payload.get(0x3060..0x3070) {
                                    let v = cstr_prefix(ver_slice, 15);
                                    if !v.is_empty() {
                                        out_ver = Some(v);
                                    }
                                }
                            }
                        }
                    } else if name_bytes.starts_with(b"icon_") {
                        let icon_path = join_path(out_dir, "icon.jpg");
                        if !fs.exists(&icon_path) {
                            if let Ok(mut wf) = fs.open(&icon_path, OpenMode::WriteTruncate) {
                                let _ = write_all(&mut wf, payload);
                                let _ = wf.flush();
                            }
                        }
                    }
                }
            }
        }
        f = read_u32_le(files, f_usize + 4)?;
    }

    Ok((out_title, out_ver))
}
