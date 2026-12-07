//! MTP session, device/storage info, object enumeration, and property operation handlers.

use alloc::format;
use alloc::string::String;

use crate::dataset::{
    DataType, DatasetReader, DeviceInfo, ObjectProp, ObjectPropDesc, SUPPORTED_PROPS, StorageInfo,
};
use crate::fs_ops::{
    list_children, put_object_info, put_prop_list_entries, put_prop_value, resolve_child_path,
    resolve_obj_path, view_object,
};
use crate::objdb::{OBJ_ROOT, sanitize_name};
use crate::packet::{
    ALL_HANDLES, CommandRequest, DATASET_CAP, DEVPROP_FRIENDLY_NAME, ResponseCode,
    ResponseContainer, STORAGE_ID,
};
use crate::responder::MtpState;
use crate::status::{AppState, MtpStatus};
use crate::stream::{drain_data, recv_dataset, send_dataset};
use crate::traits::{MtpFs, MtpTransport, TransportError};

pub fn op_get_device_info<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    state.dbuf.clear();
    let info = DeviceInfo::with_identity(
        &state.cfg.manufacturer,
        &state.cfg.model,
        &state.cfg.version,
        &state.cfg.serial,
    );
    info.encode(&mut state.dbuf);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_open_session(
    state: &mut MtpState,
    status: &MtpStatus,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    if rq.param_count < 1 || rq.param(0) == 0 {
        rs.code = ResponseCode::InvalidParameter as u16;
        return Ok(());
    }
    state.close_session();
    state.session_open = true;
    state.session_id = rq.param(0);
    status.set_state(AppState::Session);
    status.log("Session opened by PC");
    rs.code = ResponseCode::Ok as u16;
    Ok(())
}

pub fn op_close_session(
    state: &mut MtpState,
    status: &MtpStatus,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    state.close_session();
    status.set_state(AppState::Connected);
    status.log("Session closed");
    rs.code = ResponseCode::Ok as u16;
    Ok(())
}

pub fn op_get_storage_ids<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    state.dbuf.clear();
    state.dbuf.write_arr32(&[STORAGE_ID]);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_get_storage_info<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    if rq.param(0) != STORAGE_ID {
        rs.code = ResponseCode::InvalidStorageId as u16;
        return Ok(());
    }
    let (total, avail) = state
        .db
        .path(OBJ_ROOT)
        .and_then(|root| fs.statvfs(&root).ok())
        .map_or((0, 0), |v| (v.total_bytes, v.free_bytes));

    state.dbuf.clear();
    StorageInfo::removable_ram(total, avail, &state.cfg.storage_desc).encode(&mut state.dbuf);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_get_object_handles<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let parent = if rq.param_count >= 3 { rq.param(2) } else { 0 };
    let handles = match list_children(fs, &mut state.db, rq.param(0), rq.param(1), parent) {
        Ok(hs) => hs,
        Err(err) => {
            rs.code = err as u16;
            return Ok(());
        }
    };
    if 4usize.saturating_add(handles.len().saturating_mul(4)) > DATASET_CAP {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    }
    state.dbuf.clear();
    state.dbuf.write_arr32(&handles);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_get_num_objects<F: MtpFs>(
    state: &mut MtpState,
    fs: &mut F,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let parent = if rq.param_count >= 3 { rq.param(2) } else { 0 };
    match list_children(fs, &mut state.db, rq.param(0), rq.param(1), parent) {
        Ok(handles) => {
            rs.code = ResponseCode::Ok as u16;
            rs.params[0] = handles.len() as u32;
            rs.param_count = 1;
        }
        Err(err) => {
            rs.code = err as u16;
        }
    }
    Ok(())
}

pub fn op_get_object_info<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let Some(v) = view_object(fs, &state.db, rq.param(0)) else {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };
    state.dbuf.clear();
    put_object_info(fs, &mut state.dbuf, &v);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_get_object_props_supported<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    state.dbuf.clear();
    state.dbuf.write_arr16(SUPPORTED_PROPS);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_get_object_prop_desc<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let Some(prop) = ObjectProp::from_u16(rq.param(0) as u16) else {
        rs.code = ResponseCode::InvalidObjectPropCode as u16;
        return Ok(());
    };
    state.dbuf.clear();
    ObjectPropDesc::for_prop(prop).encode(&mut state.dbuf);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_get_object_prop_value<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let Some(v) = view_object(fs, &state.db, rq.param(0)) else {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };
    let Some(prop) = ObjectProp::from_u16(rq.param(1) as u16) else {
        rs.code = ResponseCode::InvalidObjectPropCode as u16;
        return Ok(());
    };
    state.dbuf.clear();
    put_prop_value(fs, &mut state.dbuf, &v, prop);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_set_object_prop_value<F: MtpFs, T: MtpTransport>(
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
    let h = rq.param(0);
    let Some(o) = state.db.get(h).filter(|_| h != OBJ_ROOT) else {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    };
    let old_name = String::from(o.name().unwrap_or(""));
    let parent = o.parent();

    let Some(prop) = ObjectProp::from_u16(rq.param(1) as u16) else {
        rs.code = ResponseCode::InvalidObjectPropCode as u16;
        return Ok(());
    };
    if prop != ObjectProp::ObjectFileName {
        rs.code = ResponseCode::AccessDenied as u16;
        return Ok(());
    }
    if !ok {
        rs.code = ResponseCode::InvalidObjectPropValue as u16;
        return Ok(());
    }

    let mut rdr = DatasetReader::new(state.dbuf.as_slice());
    let Ok(raw_name) = rdr.read_str() else {
        rs.code = ResponseCode::InvalidObjectPropValue as u16;
        return Ok(());
    };
    let Some(name) = sanitize_name(&raw_name) else {
        rs.code = ResponseCode::InvalidObjectPropValue as u16;
        return Ok(());
    };

    let (Some(from), Some(to)) = (
        resolve_obj_path(fs, &state.db, h),
        resolve_child_path(fs, &state.db, parent, &name),
    ) else {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    };
    if from != to {
        if fs.stat(&to).is_ok() {
            rs.code = ResponseCode::GeneralError as u16;
            return Ok(());
        }
        if fs.rename(&from, &to).is_err() {
            rs.code = ResponseCode::AccessDenied as u16;
            return Ok(());
        }
        status.log(&format!("Renamed {old_name} -> {name}"));
        state.db.rename(h, &name);
    }
    rs.code = ResponseCode::Ok as u16;
    Ok(())
}

pub fn op_get_object_prop_list<F: MtpFs, T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    fs: &mut F,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let h = rq.param(0);
    let format = rq.param(1);
    let prop = rq.param(2);
    let group = if rq.param_count >= 4 { rq.param(3) } else { 0 };
    let depth = if rq.param_count >= 5 { rq.param(4) } else { 0 };

    if prop == 0 {
        rs.code = if group != 0 {
            ResponseCode::SpecByGroupUnsupported as u16
        } else {
            ResponseCode::InvalidObjectPropCode as u16
        };
        return Ok(());
    }
    if prop != ALL_HANDLES && ObjectProp::from_u16(prop as u16).is_none() {
        rs.code = ResponseCode::ObjectPropNotSupported as u16;
        return Ok(());
    }
    if depth > 1 {
        rs.code = ResponseCode::SpecByDepthUnsupported as u16;
        return Ok(());
    }

    state.dbuf.clear();
    let mut count = 0u32;
    state.dbuf.write_u32(0);

    if depth == 0 {
        if h != 0 && h != ALL_HANDLES {
            let Some(v) = view_object(fs, &state.db, h) else {
                rs.code = ResponseCode::InvalidObjectHandle as u16;
                return Ok(());
            };
            if !put_prop_list_entries(fs, &mut state.dbuf, &v, prop, &mut count) {
                rs.code = ResponseCode::GeneralError as u16;
                return Ok(());
            }
        }
    } else if h != 0
        && h != ALL_HANDLES
        && state.db.get(h).is_some_and(|o| !o.is_dir())
    {
        // depth 1 below a file: empty list
    } else {
        let query_parent = if h == 0 || h == ALL_HANDLES {
            ALL_HANDLES
        } else {
            h
        };
        let handles = match list_children(fs, &mut state.db, STORAGE_ID, format, query_parent) {
            Ok(hs) => hs,
            Err(err) => {
                rs.code = if err == ResponseCode::InvalidParentObject {
                    ResponseCode::InvalidObjectHandle as u16
                } else {
                    err as u16
                };
                return Ok(());
            }
        };
        for child_h in handles {
            if let Some(v) = view_object(fs, &state.db, child_h) {
                if !put_prop_list_entries(fs, &mut state.dbuf, &v, prop, &mut count) {
                    rs.code = ResponseCode::GeneralError as u16;
                    return Ok(());
                }
            }
        }
    }

    if !state.dbuf.patch_u32(0, count) {
        rs.code = ResponseCode::GeneralError as u16;
        return Ok(());
    }
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_get_object_references<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    let h = rq.param(0);
    if h == OBJ_ROOT || !state.db.is_valid(h) {
        rs.code = ResponseCode::InvalidObjectHandle as u16;
        return Ok(());
    }
    state.dbuf.clear();
    state.dbuf.write_arr32(&[]);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_set_object_references<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    drain_data(tp, status, &mut state.buf0, &mut state.buf1)?;
    rs.code = ResponseCode::Ok as u16;
    Ok(())
}

pub fn op_get_device_prop_desc<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    if rq.param(0) != DEVPROP_FRIENDLY_NAME as u32 {
        rs.code = ResponseCode::DevicePropNotSupported as u16;
        return Ok(());
    }
    state.dbuf.clear();
    state.dbuf.write_u16(DEVPROP_FRIENDLY_NAME);
    state.dbuf.write_u16(DataType::Str as u16);
    state.dbuf.write_u8(0);
    state.dbuf.write_str(&state.cfg.friendly_name);
    state.dbuf.write_str(&state.cfg.friendly_name);
    state.dbuf.write_u8(0);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_get_device_prop_value<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    if rq.param(0) != DEVPROP_FRIENDLY_NAME as u32 {
        rs.code = ResponseCode::DevicePropNotSupported as u16;
        return Ok(());
    }
    state.dbuf.clear();
    state.dbuf.write_str(&state.cfg.friendly_name);
    rs.code = ResponseCode::Ok as u16;
    send_dataset(
        tp,
        status,
        &mut state.buf0,
        &mut state.buf1,
        rq,
        state.dbuf.as_slice(),
    )
}

pub fn op_set_device_prop_value<T: MtpTransport>(
    state: &mut MtpState,
    status: &MtpStatus,
    tp: &mut T,
    rq: &CommandRequest,
    rs: &mut ResponseContainer,
) -> Result<(), TransportError> {
    drain_data(tp, status, &mut state.buf0, &mut state.buf1)?;
    rs.code = if rq.param(0) == DEVPROP_FRIENDLY_NAME as u32 {
        ResponseCode::AccessDenied as u16
    } else {
        ResponseCode::DevicePropNotSupported as u16
    };
    Ok(())
}
