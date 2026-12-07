//! MTP download (`GetObject`, `GetPartialObject`, `AndroidGetPartialObject64`), delete, move, and copy handlers.

use alloc::format;
use alloc::string::String;

use crate::fs_ops::{
    copy_tree, fmt_size, resolve_child_path, resolve_obj_path, rm_rf, sync_dir_from_fs,
    truncate_utf8,
};
use crate::objdb::{OBJ_INVALID, OBJ_ROOT, parent_from_mtp};
use crate::packet::{
    ALL_HANDLES, CommandRequest, LEN_UNKNOWN_64, ResponseCode, ResponseContainer, STORAGE_ID,
};
use crate::responder::MtpState;
use crate::status::{MtpStatus, STATUS_LINE_LEN, XferDir};
use crate::stream::tx_stream;
use crate::traits::{MtpFs, MtpTransport, OpenFlags, TransportError};

const PARTIAL_TRACK_THRESHOLD: u64 = 8 << 20;

struct ReadSlice {
    offset: u64,
    max_len: u64,
    partial: bool,
}

fn send_file<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
    slice: ReadSlice,
) -> Result<(), TransportError> {
    let h = rq.param(0);
    let Some(o) = state.db.get(h).filter(|o| h != OBJ_ROOT && !o.is_dir()) else {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };
    let name = truncate_utf8(o.name().unwrap_or(""), STATUS_LINE_LEN - 1);

    let Some(path) = resolve_obj_path(fs, &state.db, h) else {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    };

    let Ok(mut file) = fs.open(&path, OpenFlags::ReadOnly) else {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };
    let Ok(fsize) = fs.file_size(&mut file) else {
        let _ = fs.close(file);
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };

    let off = slice.offset.min(fsize);
    let len = (fsize - off).min(slice.max_len);
    if off > 0 && fs.seek(&mut file, off).is_err() {
        let _ = fs.close(file);
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    }

    let track = !slice.partial || len >= PARTIAL_TRACK_THRESHOLD;
    if track {
        status.xfer_begin(XferDir::ToPc, &name, len, fs.now_ms());
    }

    let tx_res = tx_stream(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        len,
        |mut dst| {
            while !dst.is_empty() {
                match fs.read(&mut file, dst) {
                    Ok(0) | Err(_) => return false,
                    Ok(n) => dst = &mut dst[n..],
                }
            }
            true
        },
        track,
    );
    let _ = fs.close(file);

    let src_failed = tx_res.as_ref().is_ok_and(|r| r.src_failed);
    if track {
        let ok = tx_res.is_ok() && !src_failed;
        status.xfer_end(ok);
        if ok {
            let sz = fmt_size(len);
            status.log(&format!("-> PC   {name} ({sz})"));
        } else {
            status.log(&format!("!! PC   {name}: transfer aborted"));
        }
    }

    rs.code = if src_failed {
        ResponseCode::IncompleteTransfer as u16
    } else {
        ResponseCode::Ok as u16
    };
    if slice.partial {
        rs.params[0] = len as u32;
        rs.param_count = 1;
    }
    tx_res.map(|_| ())
}

pub fn op_get_object<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    send_file(
        state,
        status,
        fs,
        tp,
        rq,
        rs,
        ReadSlice { offset: 0, max_len: u64::MAX, partial: false },
    )
}

pub fn op_get_partial_object<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    if rq.param_count < 3 {
        rs.code = ResponseCode::InvalidParameter as u16;
        return Ok(());
    }
    send_file(
        state,
        status,
        fs,
        tp,
        rq,
        rs,
        ReadSlice {
            offset: rq.param(1) as u64,
            max_len: rq.param(2) as u64,
            partial: true,
        },
    )
}

pub fn op_get_partial_object64<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    if rq.param_count < 4 {
        rs.code = ResponseCode::InvalidParameter as u16;
        return Ok(());
    }
    let offset = (rq.param(1) as u64) | ((rq.param(2) as u64) << 32);
    send_file(
        state,
        status,
        fs,
        tp,
        rq,
        rs,
        ReadSlice {
            offset,
            max_len: rq.param(3) as u64,
            partial: true,
        },
    )
}

pub fn op_delete_object<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let h = rq.param(0);
    if h == ALL_HANDLES || h == OBJ_ROOT {
        rs.code = ResponseCode::ObjectWriteProtected as u16;
        return Ok(());
    }
    let Some(o) = state.db.get(h) else {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };
    let is_dir = o.is_dir();
    let name = truncate_utf8(o.name().unwrap_or(""), STATUS_LINE_LEN - 1);
    let Some(path) = resolve_obj_path(fs, &state.db, h) else {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    };

    let rc = rm_rf(fs, tp, &path);
    let gone = fs.stat(&path).is_err();
    if gone {
        state.db.remove(h);
    } else if is_dir {
        let _ = sync_dir_from_fs(fs, &mut state.db, h);
    }

    if rc && gone {
        status.log(&format!("Deleted {name}"));
        rs.code = ResponseCode::Ok as u16;
    } else {
        status.log(&format!("!! delete {name} failed"));
        rs.code = if gone {
            ResponseCode::Ok as u16
        } else {
            ResponseCode::PartialDeletion as u16
        };
    }
    Ok(())
}

pub fn op_move_object<F: MtpFs>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let h = rq.param(0);
    let Some(o) = state.db.get(h).filter(|_| h != OBJ_ROOT) else {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };
    let name = String::from(o.name().unwrap_or(""));
    if rq.param_count >= 2 && rq.param(1) != STORAGE_ID {
        rs.code = ResponseCode::InvalidStorageId as u16;
        return Ok(());
    }
    let np = parent_from_mtp(if rq.param_count >= 3 { rq.param(2) } else { 0 });
    if !state.db.get(np).is_some_and(|po| po.is_dir()) || state.db.is_within(np, h) {
        rs.code = ResponseCode::InvalidParentObject as u16;
        return Ok(());
    }
    let (Some(from), Some(to)) = (
        resolve_obj_path(fs, &state.db, h),
        resolve_child_path(fs, &state.db, np, &name),
    ) else {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    };
    if from == to {
        rs.code = ResponseCode::Ok as u16;
        return Ok(());
    }
    if fs.stat(&to).is_ok() {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    }
    if fs.rename(&from, &to).is_err() {
        rs.code = ResponseCode::AccessDenied as u16;
        return Ok(());
    }
    state.db.move_obj(h, np);
    status.log(&format!("Moved {name}"));
    rs.code = ResponseCode::Ok as u16;
    Ok(())
}

pub fn op_copy_object<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let h = rq.param(0);
    let Some(o) = state.db.get(h).filter(|_| h != OBJ_ROOT) else {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };
    let name = truncate_utf8(o.name().unwrap_or(""), STATUS_LINE_LEN - 1);
    let full_name = String::from(o.name().unwrap_or(""));
    let is_dir = o.is_dir();

    if rq.param_count >= 2 && rq.param(1) != STORAGE_ID {
        rs.code = ResponseCode::InvalidStorageId as u16;
        return Ok(());
    }
    let np = parent_from_mtp(if rq.param_count >= 3 { rq.param(2) } else { 0 });
    if !state.db.get(np).is_some_and(|po| po.is_dir()) || state.db.is_within(np, h) {
        rs.code = ResponseCode::InvalidParentObject as u16;
        return Ok(());
    }
    let (Some(from), Some(to)) = (
        resolve_obj_path(fs, &state.db, h),
        resolve_child_path(fs, &state.db, np, &full_name),
    ) else {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    };
    if fs.stat(&to).is_ok() {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    }

    let size_hint = if is_dir {
        LEN_UNKNOWN_64
    } else {
        fs.stat(&from).map_or(0, |s| s.size)
    };
    status.xfer_begin(XferDir::Copy, &name, size_hint, fs.now_ms());
    let ok = copy_tree(fs, tp, status, &mut state.buf0, &from, &to);
    status.xfer_end(ok);
    if !ok {
        rs.code = ResponseCode::StoreFull as u16;
        status.log(&format!("!! copy {name} failed"));
        return Ok(());
    }

    let nh = state.db.add(np, &full_name, is_dir).unwrap_or(OBJ_INVALID);
    status.log(&format!("Copied {name}"));
    rs.code = ResponseCode::Ok as u16;
    rs.params[0] = nh;
    rs.param_count = 1;
    Ok(())
}
