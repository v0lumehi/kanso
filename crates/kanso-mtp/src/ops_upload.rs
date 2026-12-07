//! MTP upload staging (`SendObjectInfo`, `SendObject`) and unsupported write drain handlers.

use alloc::format;
use alloc::string::String;

use crate::dataset::DatasetReader;
use crate::fs_ops::{fmt_size, resolve_child_path, resolve_obj_path, truncate_utf8};
use crate::objdb::{OBJ_PATH_MAX, OBJ_ROOT, parent_from_mtp, sanitize_name};
use crate::packet::{
    CommandRequest, LEN_UNKNOWN_32, LEN_UNKNOWN_64, ObjectFormat, ResponseCode,
    ResponseContainer, STORAGE_ID,
};
use crate::responder::{MtpState, PendingUpload};
use crate::status::{MtpStatus, STATUS_LINE_LEN, XferDir};
use crate::stream::{drain_data, recv_dataset, rx_stream};
use crate::traits::{FsError, MtpFs, MtpTransport, OpenFlags, TransportError};

const STAGE_MAX_ATTEMPTS: u32 = 128;

pub fn op_send_object_info<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let ok = recv_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        &mut state.dbuf,
    )?;
    if let Some(pend) = state.pending.take() {
        state.db.remove(pend.handle);
    }
    if !ok {
        rs.code = ResponseCode::InvalidParameter as u16;
        return Ok(());
    }

    if rq.param_count >= 1 && rq.param(0) != STORAGE_ID && rq.param(0) != 0 {
        rs.code = ResponseCode::InvalidStorageId as u16;
        return Ok(());
    }
    let parent = parent_from_mtp(if rq.param_count >= 2 { rq.param(1) } else { 0 });
    if !state.db.get(parent).is_some_and(|po| po.is_dir()) {
        rs.code = ResponseCode::InvalidParentObject as u16;
        return Ok(());
    }

    // Parse ObjectInfo stopping immediately after `filename` so hosts that omit
    // trailing capture_date/modification_date/keywords are accepted.
    let mut rdr = DatasetReader::new(state.dbuf.as_slice());
    let Ok((format, csize, raw_name)) = (|| -> Result<(u16, u32, String), crate::dataset::DatasetError> {
        let _storage = rdr.read_u32()?;
        let format = rdr.read_u16()?;
        let _protection = rdr.read_u16()?;
        let csize = rdr.read_u32()?;
        rdr.skip(2 + 4 * 6)?;
        let _parent = rdr.read_u32()?;
        let _assoc_type = rdr.read_u16()?;
        rdr.skip(4 + 4)?;
        let raw_name = rdr.read_str()?;
        Ok((format, csize, raw_name))
    })() else {
        rs.code = ResponseCode::InvalidParameter as u16;
        return Ok(());
    };
    let Some(name) = sanitize_name(&raw_name) else {
        rs.code = ResponseCode::InvalidParameter as u16;
        return Ok(());
    };
    let Some(path) = resolve_child_path(fs, &state.db, parent, &name) else {
        rs.code = ResponseCode::InvalidParameter as u16;
        return Ok(());
    };

    let is_dir = format == ObjectFormat::Association as u16;
    let existing = fs.stat(&path);
    if is_dir {
        if let Ok(st) = existing {
            if !st.is_dir {
                rs.code = ResponseCode::GeneralError as u16;
                return Ok(());
            }
        } else if fs.mkdir(&path).is_err() {
            rs.code = ResponseCode::AccessDenied as u16;
            return Ok(());
        }
        status.log(&format!("New folder {name}"));
    } else {
        if existing.is_ok() {
            rs.code = ResponseCode::AccessDenied as u16;
            return Ok(());
        }
        if csize != LEN_UNKNOWN_32 {
            if let Some(root) = state.db.path(OBJ_ROOT) {
                if let Ok(vfs) = fs.statvfs(&root) {
                    if vfs.free_bytes < csize as u64 {
                        rs.code = ResponseCode::StoreFull as u16;
                        return Ok(());
                    }
                }
            }
        }
    }

    let Some(h) = state.db.add(parent, &name, is_dir) else {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    };
    if !is_dir {
        state.pending = Some(PendingUpload {
            handle: h,
            size_hint: if csize == LEN_UNKNOWN_32 {
                LEN_UNKNOWN_64
            } else {
                csize as u64
            },
        });
    }
    rs.code = ResponseCode::Ok as u16;
    rs.params[0] = STORAGE_ID;
    rs.params[1] = if rq.param_count >= 2 { rq.param(1) } else { 0 };
    rs.params[2] = h;
    rs.param_count = 3;
    Ok(())
}

pub fn op_send_object<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let Some(pend) = state.pending.take() else {
        drain_data(tp, status, &mut state.buf0, &mut state.buf1)?;
        rs.code = ResponseCode::NoValidObjectInfo as u16;
        return Ok(());
    };
    let h = pend.handle;
    let hint = pend.size_hint;
    let Some(path) = state
        .db
        .is_valid(h)
        .then(|| resolve_obj_path(fs, &state.db, h))
        .flatten()
    else {
        state.db.remove(h);
        drain_data(tp, status, &mut state.buf0, &mut state.buf1)?;
        rs.code = ResponseCode::NoValidObjectInfo as u16;
        return Ok(());
    };
    let name = truncate_utf8(
        state.db.get(h).and_then(|o| o.name()).unwrap_or(""),
        STATUS_LINE_LEN - 1,
    );

    let (mut file, mut stage, mut f_err) = open_stage_file(fs, &path, h);
    let owned = file.is_some();
    if let Some(ref mut f) = file {
        if hint != LEN_UNKNOWN_64 && hint > 0 {
            if let Err(e) = fs.ftruncate(f, hint) {
                f_err = Some(if e == FsError::FileTooLarge {
                    FsError::FileTooLarge
                } else {
                    FsError::NoSpace
                });
            }
            let _ = fs.seek(f, 0);
        }
    }

    status.xfer_begin(XferDir::ToSwitch, &name, hint, fs.now_ms());
    let rx_res = {
        let mut sink_err: Option<FsError> = None;
        let res = if let Some(ref mut f) = file.as_mut().filter(|_| f_err.is_none()) {
            let mut sink = |mut chunk: &[u8]| -> bool {
                while !chunk.is_empty() {
                    match fs.write(f, chunk) {
                        Ok(0) => {
                            sink_err = Some(FsError::NoSpace);
                            return false;
                        }
                        Ok(w) => chunk = &chunk[w..],
                        Err(e) => {
                            sink_err = Some(e);
                            return false;
                        }
                    }
                }
                true
            };
            rx_stream(
                tp,
                status,
                &mut state.buf0,
                &mut state.buf1,
                hint,
                Some(&mut sink),
                true,
            )
        } else {
            rx_stream(
                tp,
                status,
                &mut state.buf0,
                &mut state.buf1,
                hint,
                None,
                true,
            )
        };
        if f_err.is_none() {
            f_err = sink_err;
        }
        res
    };

    let mut ok = rx_res.as_ref().is_ok_and(|r| !r.sink_failed && r.complete)
        && file.is_some()
        && f_err.is_none();
    if let Some(mut f) = file.take() {
        if let Ok(ref res) = rx_res {
            if !res.sink_failed
                && hint != LEN_UNKNOWN_64
                && res.got != hint
                && fs.ftruncate(&mut f, res.got).is_err()
            {
                ok = false;
            }
        }
        if ok && fs.fsync(&mut f).is_err() {
            ok = false;
        }
        if fs.close(f).is_err() {
            ok = false;
        }
    }
    if ok && hint != LEN_UNKNOWN_64 && rx_res.as_ref().is_ok_and(|r| r.got != hint) {
        ok = false;
    }
    if ok {
        let not_found = matches!(fs.stat(&path), Err(FsError::NotFound));
        if !not_found || fs.rename(&stage, &path).is_err() {
            ok = false;
        }
    }
    status.xfer_end(ok);

    if !ok {
        if owned {
            let _ = fs.unlink(&stage);
        }
        state.db.remove(h);
        if !owned || f_err.is_some() {
            let reason = match f_err {
                Some(FsError::FileTooLarge) => "file > 4 GiB on FAT32?",
                Some(FsError::NoSpace) => "SD full",
                _ => "I/O error",
            };
            status.log(&format!("!! SD   {name}: write failed ({reason})"));
            rs.code = match f_err {
                Some(FsError::NoSpace) => ResponseCode::StoreFull as u16,
                Some(FsError::FileTooLarge) => ResponseCode::ObjectTooLarge as u16,
                _ => ResponseCode::GeneralError as u16,
            };
        } else {
            status.log(&format!("!! SD   {name}: transfer incomplete"));
            rs.code = ResponseCode::IncompleteTransfer as u16;
        }
        stage.clear();
        return rx_res.map(|_| ());
    }

    let got = rx_res.as_ref().map_or(0, |r| r.got);
    let sz = fmt_size(got);
    status.log(&format!("<- PC   {name} ({sz})"));
    rs.code = ResponseCode::Ok as u16;
    Ok(())
}

fn open_stage_file<F: MtpFs>(
    fs: &mut F,
    path: &str,
    h: u32,
) -> (Option<F::File>, String, Option<FsError>) {
    let Some((parent_dir, _)) = path.rsplit_once('/') else {
        return (None, String::new(), Some(FsError::InvalidInput));
    };
    for attempt in 0..STAGE_MAX_ATTEMPTS {
        let stage = format!("{parent_dir}/.ns2usb-{h:08x}-{attempt:03}.part");
        if stage.len() + 1 > OBJ_PATH_MAX {
            return (None, String::new(), Some(FsError::InvalidInput));
        }
        match fs.open(&stage, OpenFlags::WriteCreateExcl) {
            Ok(f) => return (Some(f), stage, None),
            Err(FsError::AlreadyExists) => continue,
            Err(e) => return (None, String::new(), Some(e)),
        }
    }
    (None, String::new(), Some(FsError::AlreadyExists))
}

pub fn op_write_unsupported<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    drain_data(tp, status, &mut state.buf0, &mut state.buf1)?;
    rs.code = ResponseCode::OperationNotSupported as u16;
    Ok(())
}
