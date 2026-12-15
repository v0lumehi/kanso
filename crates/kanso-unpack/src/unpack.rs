//! High-level NSP/NSZ + BKTR unpacker entrypoint, RomFS extractor, and rollback.

use alloc::format;
use alloc::string::String;
use alloc::vec;

use crate::bktr::BktrView;
use crate::compress::extract_compressed_romfs;
use crate::error::{CancelToken, ProgressSink, UnpackError, UnpackProgress, UnpackState};
use crate::extract::{extract_exefs_from_nca, try_extract_control_nacp, try_solid_ncz_direct_extract};
use crate::keystore::{join_path, make_sd_path, KeyStore};
use crate::nca::{ivfc_data_span, NcaFile, Package};
use crate::pfs0::read_u64_le;
use crate::traits::{read_exact_at, write_all, OpenMode, UnpackFile, UnpackFs, ZstdCodec};

const ROMFS_CHUNK: usize = 1024 * 1024;

/// Verifies that the extracted `romfs.bin` has at least `expected_size` bytes and, when it starts
/// with a Nintendo `0x50`-byte RomFS header, that its four metadata tables and data offset fit inside the file.
pub fn validate_romfs_file<F: UnpackFs>(rom_path: &str, expected_size: u64, fs: &F) -> Result<(), UnpackError> {
    let mut f = fs.open(rom_path, OpenMode::Read)?;
    let actual = f.size()?;
    if actual < expected_size {
        return Err(UnpackError::InvalidFormat(format!(
            "Truncated romfs.bin: wrote {actual} bytes, expected {expected_size}"
        )));
    }
    if actual >= 0x50 {
        let mut hdr = [0u8; 0x50];
        read_exact_at(&mut f, 0, 0, &mut hdr)?;
        if read_u64_le(&hdr, 0) == Ok(0x50) {
            let mut required = 0x50u64;
            for base in [0x08usize, 0x18, 0x28, 0x38] {
                let off = read_u64_le(&hdr, base)?;
                let sz = read_u64_le(&hdr, base + 8)?;
                let end = off.checked_add(sz).ok_or(UnpackError::Overflow("RomFS metadata table"))?;
                required = required.max(end);
            }
            let file_data_off = read_u64_le(&hdr, 0x48)?;
            required = required.max(file_data_off);
            if required > actual {
                return Err(UnpackError::InvalidFormat(format!(
                    "Truncated romfs.bin: file is {actual} bytes, RomFS metadata requires {required} bytes"
                )));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn extract_romfs_to_file<'a, F: UnpackFs, Z: ZstdCodec, P: ProgressSink>(
    base_prog: &mut NcaFile<'a, F>,
    mut upd_prog: Option<&mut NcaFile<'a, F>>,
    ks: &KeyStore,
    out_dir: &str,
    fs: &F,
    zstd: &Z,
    cancel: &CancelToken,
    progress: &mut P,
    prog_state: &mut UnpackProgress,
) -> Result<(), UnpackError> {
    let rom_path = join_path(out_dir, "romfs.bin");

    if let Some(ref mut upd) = upd_prog {
        if upd.sections[1].valid && upd.sections[1].encryption == 4 {
            let (ivfc_off, ivfc_size) = ivfc_data_span(&upd.sections[1], false)
                .ok_or_else(|| UnpackError::InvalidFormat(String::from("Update RomFS missing IVFC tree")))?;
            let comp = upd.sections[1].compression;
            prog_state.phase = String::from("Preparing Base + Update merge");
            progress.on_progress(prog_state);

            let mut bktr = BktrView::open(base_prog, 1, upd, 1, ks, zstd, cancel, progress, prog_state)?;
            if ivfc_off.checked_add(ivfc_size).is_none_or(|end| end > bktr.reloc_end) {
                return Err(UnpackError::InvalidFormat(String::from("Update IVFC range exceeds BKTR size")));
            }

            let mut wf = fs.open(&rom_path, OpenMode::WriteTruncate)?;
            if let Some(comp) = comp {
                let written = extract_compressed_romfs(
                    comp,
                    ivfc_size,
                    &mut |off, slice, p, ps| bktr.read(ivfc_off + off, slice, zstd, cancel, p, ps),
                    &mut wf,
                    cancel,
                    progress,
                    prog_state,
                )?;
                drop(wf);
                validate_romfs_file(&rom_path, written, fs)?;
                return Ok(());
            }

            let mut buf = vec![0u8; ROMFS_CHUNK];
            prog_state.bytes_total = ivfc_size;
            prog_state.bytes_done = 0;
            prog_state.phase = String::from("Extracting RomFS + Update (BKTR)");
            progress.on_progress(prog_state);

            let mut off = 0u64;
            while off < ivfc_size {
                if cancel.is_cancelled() {
                    return Err(UnpackError::Cancelled);
                }
                let n = usize::try_from((ivfc_size - off).min(ROMFS_CHUNK as u64))
                    .map_err(|_| UnpackError::Overflow("BKTR chunk"))?;
                let slice = buf.get_mut(..n).ok_or(UnpackError::Overflow("BKTR chunk slice"))?;
                bktr.read(ivfc_off + off, slice, zstd, cancel, progress, prog_state)?;
                write_all(&mut wf, slice)?;
                off += n as u64;
                prog_state.bytes_done = off;
                progress.on_progress(prog_state);
            }
            wf.flush()?;
            drop(wf);
            validate_romfs_file(&rom_path, ivfc_size, fs)?;
            return Ok(());
        }
    }

    if !base_prog.sections[1].valid {
        return Ok(());
    }
    let (ivfc_off, ivfc_size) = ivfc_data_span(&base_prog.sections[1], true)
        .ok_or_else(|| UnpackError::InvalidFormat(String::from("Base RomFS missing IVFC tree")))?;
    let comp = base_prog.sections[1].compression;

    let mut wf = fs.open(&rom_path, OpenMode::WriteTruncate)?;
    if let Some(comp) = comp {
        let written = extract_compressed_romfs(
            comp,
            ivfc_size,
            &mut |off, slice, p, ps| base_prog.read_section_plain(1, ks, ivfc_off + off, slice, zstd, cancel, p, ps),
            &mut wf,
            cancel,
            progress,
            prog_state,
        )?;
        drop(wf);
        validate_romfs_file(&rom_path, written, fs)?;
        return Ok(());
    }

    let mut buf = vec![0u8; ROMFS_CHUNK];
    prog_state.bytes_total = ivfc_size;
    prog_state.bytes_done = 0;
    prog_state.phase = String::from("Extracting RomFS");
    progress.on_progress(prog_state);

    let mut off = 0u64;
    while off < ivfc_size {
        if cancel.is_cancelled() {
            return Err(UnpackError::Cancelled);
        }
        let n = usize::try_from((ivfc_size - off).min(ROMFS_CHUNK as u64))
            .map_err(|_| UnpackError::Overflow("RomFS chunk"))?;
        let slice = buf.get_mut(..n).ok_or(UnpackError::Overflow("RomFS chunk slice"))?;
        base_prog.read_section_plain(1, ks, ivfc_off + off, slice, zstd, cancel, progress, prog_state)?;
        write_all(&mut wf, slice)?;
        off += n as u64;
        prog_state.bytes_done = off;
        progress.on_progress(prog_state);
    }
    wf.flush()?;
    drop(wf);
    validate_romfs_file(&rom_path, ivfc_size, fs)?;
    Ok(())
}

fn rollback_output<F: UnpackFs>(real_out: &str, fs: &F) {
    let _ = fs.remove_file(&join_path(real_out, "info.txt"));
    let _ = fs.remove_file(&join_path(real_out, "romfs.bin"));
    let _ = fs.remove_file(&join_path(real_out, "control.nacp"));
    let _ = fs.remove_file(&join_path(real_out, "icon.jpg"));
    let _ = fs.remove_dir_all(&join_path(real_out, "exefs"));
}

/// Unpacks a base `.nsp`/`.nsz` (and optional BKTR update `.nsp`/`.nsz`) into `out_dir`.
#[allow(clippy::too_many_arguments)]
pub fn run_unpack<F: UnpackFs, Z: ZstdCodec, P: ProgressSink>(
    base_path: &str,
    update_path: Option<&str>,
    out_dir: &str,
    keys_override: Option<&str>,
    sd_prefix: &str,
    fs: &F,
    zstd: &Z,
    progress: &mut P,
    cancel: &CancelToken,
) -> Result<(), UnpackError> {
    let mut prog_state = UnpackProgress {
        state: UnpackState::Running,
        bytes_done: 0,
        bytes_total: 0,
        phase: String::from("Loading prod.keys"),
        error: String::new(),
        out_dir: String::from(out_dir),
    };

    if base_path.is_empty() || out_dir.is_empty() {
        let err = UnpackError::InvalidInput("Missing package or output directory");
        prog_state.state = UnpackState::Failed;
        prog_state.error = format!("{err}");
        progress.on_progress(&prog_state);
        return Err(err);
    }

    progress.on_progress(&prog_state);
    let real_out = make_sd_path(sd_prefix, out_dir);

    if cancel.is_cancelled() {
        rollback_output(&real_out, fs);
        prog_state.state = UnpackState::Cancelled;
        prog_state.phase = String::from("Cancelled");
        progress.on_progress(&prog_state);
        return Err(UnpackError::Cancelled);
    }

    let result = run_unpack_inner(
        base_path,
        update_path.filter(|s| !s.is_empty()),
        &real_out,
        keys_override,
        sd_prefix,
        fs,
        zstd,
        progress,
        &mut prog_state,
        cancel,
    );

    match result {
        Ok(()) => {
            prog_state.state = UnpackState::Done;
            prog_state.phase = String::from("Complete");
            progress.on_progress(&prog_state);
            Ok(())
        }
        Err(UnpackError::Cancelled) => {
            rollback_output(&real_out, fs);
            prog_state.state = UnpackState::Cancelled;
            prog_state.phase = String::from("Cancelled");
            progress.on_progress(&prog_state);
            Err(UnpackError::Cancelled)
        }
        Err(err) if cancel.is_cancelled() => {
            let _ = err;
            rollback_output(&real_out, fs);
            prog_state.state = UnpackState::Cancelled;
            prog_state.phase = String::from("Cancelled");
            progress.on_progress(&prog_state);
            Err(UnpackError::Cancelled)
        }
        Err(err) => {
            rollback_output(&real_out, fs);
            prog_state.state = UnpackState::Failed;
            prog_state.error = format!("{err}");
            progress.on_progress(&prog_state);
            Err(err)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_unpack_inner<F: UnpackFs, Z: ZstdCodec, P: ProgressSink>(
    base_path: &str,
    update_path: Option<&str>,
    real_out: &str,
    keys_override: Option<&str>,
    sd_prefix: &str,
    fs: &F,
    zstd: &Z,
    progress: &mut P,
    prog_state: &mut UnpackProgress,
    cancel: &CancelToken,
) -> Result<(), UnpackError> {
    let mut ks = KeyStore::load_prod_keys(keys_override, sd_prefix, fs)?;
    fs.create_dir_all(real_out)?;

    prog_state.phase = String::from("Opening base package");
    progress.on_progress(prog_state);
    let mut base_pkg = Package::open(base_path, sd_prefix, &mut ks, real_out, "base", fs)?;

    let mut upd_pkg = if let Some(upd_p) = update_path {
        prog_state.phase = String::from("Opening update package");
        progress.on_progress(prog_state);
        Some(Package::open(upd_p, sd_prefix, &mut ks, real_out, "upd", fs)?)
    } else {
        None
    };

    let base_idx = base_pkg
        .pick_index(0)
        .ok_or_else(|| UnpackError::InvalidFormat(String::from("No Program NCA found inside package")))?;
    let upd_idx = upd_pkg.as_ref().and_then(|u| u.pick_index(0));

    let base_title_id = base_pkg.ncas.get(base_idx).map(|n| n.title_id).unwrap_or(0);
    if upd_pkg.is_none() && base_pkg.ncas.get(base_idx).is_some_and(NcaFile::is_sparse) {
        // A sparse base keeps only the data its patch still reads; alone it has no usable ExeFS or RomFS.
        return Err(UnpackError::InvalidInput("Sparse base package: unpack it together with its update"));
    }

    let mut streamed_direct = false;
    if upd_pkg.is_none() {
        if let Some(base_prog) = base_pkg.ncas.get_mut(base_idx) {
            if base_prog.src.is_ncz && !base_prog.src.is_block {
                streamed_direct =
                    try_solid_ncz_direct_extract(base_prog, real_out, fs, zstd, cancel, progress, prog_state)?;
            }
        }
    }

    if !streamed_direct {
        if cancel.is_cancelled() {
            return Err(UnpackError::Cancelled);
        }
        prog_state.phase = String::from("Extracting ExeFS");
        progress.on_progress(prog_state);

        let upd_has_exefs =
            upd_pkg.as_ref().and_then(|u| upd_idx.and_then(|idx| u.ncas.get(idx))).is_some_and(|n| n.sections[0].valid);

        if upd_has_exefs {
            if let Some(upd_nca) = upd_pkg.as_mut().and_then(|u| upd_idx.and_then(|i| u.ncas.get_mut(i))) {
                extract_exefs_from_nca(upd_nca, &ks, real_out, fs, zstd, cancel, progress, prog_state)?;
            }
        } else if let Some(base_nca) = base_pkg.ncas.get_mut(base_idx) {
            extract_exefs_from_nca(base_nca, &ks, real_out, fs, zstd, cancel, progress, prog_state)?;
        }

        if cancel.is_cancelled() {
            return Err(UnpackError::Cancelled);
        }

        let base_nca =
            base_pkg.ncas.get_mut(base_idx).ok_or_else(|| UnpackError::Io(String::from("Missing base Program NCA")))?;
        let upd_nca = upd_pkg.as_mut().and_then(|u| upd_idx.and_then(|i| u.ncas.get_mut(i)));
        extract_romfs_to_file(base_nca, upd_nca, &ks, real_out, fs, zstd, cancel, progress, prog_state)?;
    }

    if cancel.is_cancelled() {
        return Err(UnpackError::Cancelled);
    }

    prog_state.phase = String::from("Extracting metadata");
    progress.on_progress(prog_state);

    let (title_opt, ver_opt) = {
        let upd_ctrl_idx = upd_pkg.as_ref().and_then(|u| u.pick_index(2));
        if let Some((u_pkg, c_idx)) = upd_pkg.as_mut().zip(upd_ctrl_idx) {
            if let Some(ctrl) = u_pkg.ncas.get_mut(c_idx) {
                try_extract_control_nacp(ctrl, &ks, real_out, fs, zstd, cancel, progress, prog_state)
                    .unwrap_or((None, None))
            } else {
                (None, None)
            }
        } else if let Some(c_idx) = base_pkg.pick_index(2) {
            if let Some(ctrl) = base_pkg.ncas.get_mut(c_idx) {
                try_extract_control_nacp(ctrl, &ks, real_out, fs, zstd, cancel, progress, prog_state)
                    .unwrap_or((None, None))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        }
    };

    if cancel.is_cancelled() {
        return Err(UnpackError::Cancelled);
    }

    let mut info = format!("title_id={base_title_id:016x}\n");
    if let Some(t) = title_opt {
        info.push_str(&format!("title={t}\n"));
    }
    if let Some(v) = ver_opt {
        info.push_str(&format!("version={v}\n"));
    }
    info.push_str("kind=1\n");

    let mut inf = fs.open(&join_path(real_out, "info.txt"), OpenMode::WriteTruncate)?;
    write_all(&mut inf, info.as_bytes())?;
    inf.flush()?;

    Ok(())
}
