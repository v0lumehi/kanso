//! MTP protocol responder state machine and command dispatcher.

use crate::dataset::DatasetBuf;
use crate::objdb::ObjectDb;
use crate::ops_session::{
    op_close_session, op_get_device_info, op_get_device_prop_desc, op_get_device_prop_value,
    op_get_num_objects, op_get_object_handles, op_get_object_info, op_get_object_prop_desc,
    op_get_object_prop_list, op_get_object_prop_value, op_get_object_props_supported,
    op_get_object_references, op_get_storage_ids, op_get_storage_info, op_open_session,
    op_set_device_prop_value, op_set_object_prop_value, op_set_object_references,
};
use crate::ops_upload::{op_send_object, op_send_object_info, op_write_unsupported};
use crate::ops_xfer::{
    op_copy_object, op_delete_object, op_get_object, op_get_partial_object,
    op_get_partial_object64, op_move_object,
};
use crate::packet::{
    CMD_BUF_SZ, CONTAINER_HEADER_SIZE, CommandRequest, Opcode, ResponseCode, ResponseContainer,
    XFER_TIMEOUT_MS,
};
use crate::status::{AppState, MtpStatus};
use crate::stream::drain_data;
use crate::traits::{AlignedBuf, MtpConfig, MtpFs, MtpTransport, TransportError};

const WAIT_CONFIGURED_MS: u32 = 250;
const TP_NO_TIMEOUT: u32 = 0;

/// Errors returned while constructing [`MtpResponder`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MtpError {
    OutOfMemory,
    InvalidConfig,
}

/// Outcome of a single [`MtpResponder::step`] iteration.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    Continue,
    Disconnected,
    Stopped,
    Resynced,
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct PendingUpload {
    pub handle: u32,
    pub size_hint: u64,
}

pub(crate) struct MtpState {
    pub cfg: MtpConfig,
    pub db: ObjectDb,
    pub dbuf: DatasetBuf,
    pub buf0: AlignedBuf,
    pub buf1: AlignedBuf,
    pub cmd_buf: AlignedBuf,
    pub resp_buf: AlignedBuf,
    pub connected: bool,
    pub session_open: bool,
    pub session_id: u32,
    pub pending: Option<PendingUpload>,
}

impl MtpState {
    pub fn close_session(&mut self) {
        self.session_open = false;
        self.pending = None;
        self.db.reset();
    }
}

/// Pure-domain MTP bulk-only protocol responder.
pub struct MtpResponder<'a> {
    state: MtpState,
    status: &'a MtpStatus,
}

impl<'a> MtpResponder<'a> {
    /// Allocates 4 KiB-aligned ping-pong and command/response buffers and initializes state.
    pub fn try_new(cfg: MtpConfig, status: &'a MtpStatus) -> Result<Self, MtpError> {
        if !AlignedBuf::is_valid_xfer_size(cfg.buf_size) || cfg.root_path.is_empty() {
            return Err(MtpError::InvalidConfig);
        }
        let buf0 = AlignedBuf::try_new_zeroed(cfg.buf_size).ok_or(MtpError::OutOfMemory)?;
        let buf1 = AlignedBuf::try_new_zeroed(cfg.buf_size).ok_or(MtpError::OutOfMemory)?;
        let cmd_buf = AlignedBuf::try_new_zeroed(CMD_BUF_SZ).ok_or(MtpError::OutOfMemory)?;
        let resp_buf = AlignedBuf::try_new_zeroed(CMD_BUF_SZ).ok_or(MtpError::OutOfMemory)?;
        let db = ObjectDb::new(&cfg.root_path);
        status.set_state(AppState::WaitingCable);

        Ok(Self {
            state: MtpState {
                cfg,
                db,
                dbuf: DatasetBuf::new(),
                buf0,
                buf1,
                cmd_buf,
                resp_buf,
                connected: false,
                session_open: false,
                session_id: 0,
                pending: None,
            },
            status,
        })
    }

    pub fn config(&self) -> &MtpConfig {
        &self.state.cfg
    }

    pub fn db(&self) -> &ObjectDb {
        &self.state.db
    }

    pub const fn is_connected(&self) -> bool {
        self.state.connected
    }

    pub const fn is_session_open(&self) -> bool {
        self.state.session_open
    }

    pub const fn session_id(&self) -> u32 {
        self.state.session_id
    }

    /// Resets session handles and pending upload state.
    pub fn close_session(&mut self) {
        self.state.close_session();
    }

    /// Resets session and connection status when USB is unplugged or deconfigured.
    pub fn on_disconnect(&mut self) {
        self.state.connected = false;
        if self.state.session_open {
            self.state.close_session();
        }
        self.status.set_speed(0);
        self.status.set_state(AppState::WaitingCable);
        self.status.log("PC disconnected");
    }

    /// Serves commands until `tp.is_stopped()` is signaled or `step` returns `Stopped`.
    pub fn run<F: MtpFs, T: MtpTransport>(&mut self, fs: &mut F, tp: &mut T) {
        self.status.set_state(AppState::WaitingCable);
        while !tp.is_stopped() {
            if self.step(fs, tp) == StepOutcome::Stopped {
                break;
            }
        }
        if self.state.session_open {
            self.close_session();
        }
    }

    /// Executes one wait/command/response cycle of the responder loop.
    pub fn step<F: MtpFs, T: MtpTransport>(&mut self, fs: &mut F, tp: &mut T) -> StepOutcome {
        if tp.is_stopped() {
            return StepOutcome::Stopped;
        }
        match tp.wait_configured(WAIT_CONFIGURED_MS) {
            Ok(()) => {}
            Err(TransportError::Stopped) => return StepOutcome::Stopped,
            Err(_) => {
                if self.state.connected {
                    self.on_disconnect();
                    return StepOutcome::Disconnected;
                }
                return StepOutcome::Continue;
            }
        }

        if !self.state.connected {
            self.state.connected = true;
            let mps = tp.max_packet_size();
            self.status.set_speed(mps);
            self.status.set_state(AppState::Connected);
            if mps >= 1024 {
                self.status.log("PC connected (USB 3 SuperSpeed)");
            } else {
                self.status.log("PC connected (USB 2 High-Speed)");
            }
        }

        let n = match tp.read(&mut self.state.cmd_buf, TP_NO_TIMEOUT) {
            Ok(n) => n.min(self.state.cmd_buf.len()),
            Err(TransportError::Stopped) => return StepOutcome::Stopped,
            Err(TransportError::Disconnected) => {
                self.on_disconnect();
                return StepOutcome::Disconnected;
            }
            Err(_) => {
                tp.reset_halt();
                return StepOutcome::Resynced;
            }
        };
        if n < CONTAINER_HEADER_SIZE {
            return StepOutcome::Continue;
        }

        let Ok(rq) = CommandRequest::parse(&self.state.cmd_buf[..n]) else {
            return StepOutcome::Continue;
        };

        let mut rs = ResponseContainer::status(ResponseCode::GeneralError, rq.transaction_id);
        let mut res = self.dispatch(fs, tp, &rq, &mut rs);
        if res.is_ok() {
            res = self.send_response(tp, &rs);
        }

        match res {
            Ok(()) => StepOutcome::Continue,
            Err(TransportError::Stopped) => StepOutcome::Stopped,
            Err(TransportError::Disconnected) => {
                self.on_disconnect();
                StepOutcome::Disconnected
            }
            Err(_) => {
                tp.reset_halt();
                self.status.log("Transfer aborted by host (resync)");
                if self.state.session_open {
                    self.status.set_state(AppState::Session);
                }
                StepOutcome::Resynced
            }
        }
    }

    fn dispatch<F: MtpFs, T: MtpTransport>(
        &mut self,
        fs: &mut F,
        tp: &mut T,
        rq: &CommandRequest,
        rs: &mut ResponseContainer,
    ) -> Result<(), TransportError> {
        let Some(op) = Opcode::from_u16(rq.code).filter(|&op| is_dispatched_op(op)) else {
            if Opcode::has_data_out(rq.code) {
                drain_data(
                    tp,
                    self.status,
                    &mut self.state.buf0,
                    &mut self.state.buf1,
                )?;
            }
            rs.code = ResponseCode::OperationNotSupported as u16;
            return Ok(());
        };

        if !self.state.session_open
            && op != Opcode::GetDeviceInfo
            && op != Opcode::OpenSession
        {
            if Opcode::has_data_out(rq.code) {
                drain_data(
                    tp,
                    self.status,
                    &mut self.state.buf0,
                    &mut self.state.buf1,
                )?;
            }
            rs.code = ResponseCode::SessionNotOpen as u16;
            return Ok(());
        }

        let state = &mut self.state;
        let status = self.status;
        match op {
            Opcode::GetDeviceInfo => op_get_device_info(state, status, tp, rq, rs),
            Opcode::OpenSession => op_open_session(state, status, rq, rs),
            Opcode::CloseSession => op_close_session(state, status, rs),
            Opcode::GetStorageIds => op_get_storage_ids(state, status, tp, rq, rs),
            Opcode::GetStorageInfo => op_get_storage_info(state, status, fs, tp, rq, rs),
            Opcode::GetNumObjects => op_get_num_objects(state, fs, rq, rs),
            Opcode::GetObjectHandles => op_get_object_handles(state, status, fs, tp, rq, rs),
            Opcode::GetObjectInfo => op_get_object_info(state, status, fs, tp, rq, rs),
            Opcode::GetObject => op_get_object(state, status, fs, tp, rq, rs),
            Opcode::GetPartialObject => op_get_partial_object(state, status, fs, tp, rq, rs),
            Opcode::AndroidGetPartialObject64 => {
                op_get_partial_object64(state, status, fs, tp, rq, rs)
            }
            Opcode::DeleteObject => op_delete_object(state, status, fs, tp, rq, rs),
            Opcode::SendObjectInfo => op_send_object_info(state, status, fs, tp, rq, rs),
            Opcode::SendObject => op_send_object(state, status, fs, tp, rs),
            Opcode::MoveObject => op_move_object(state, status, fs, rq, rs),
            Opcode::CopyObject => op_copy_object(state, status, fs, tp, rq, rs),
            Opcode::GetObjectPropsSupported => {
                op_get_object_props_supported(state, status, tp, rq, rs)
            }
            Opcode::GetObjectPropDesc => op_get_object_prop_desc(state, status, tp, rq, rs),
            Opcode::GetObjectPropValue => {
                op_get_object_prop_value(state, status, fs, tp, rq, rs)
            }
            Opcode::SetObjectPropValue => {
                op_set_object_prop_value(state, status, fs, tp, rq, rs)
            }
            Opcode::GetObjectPropList => {
                op_get_object_prop_list(state, status, fs, tp, rq, rs)
            }
            Opcode::GetObjectReferences => op_get_object_references(state, status, tp, rq, rs),
            Opcode::SetObjectReferences => op_set_object_references(state, status, tp, rs),
            Opcode::GetDevicePropDesc => op_get_device_prop_desc(state, status, tp, rq, rs),
            Opcode::GetDevicePropValue => op_get_device_prop_value(state, status, tp, rq, rs),
            Opcode::SetDevicePropValue => op_set_device_prop_value(state, status, tp, rq, rs),
            Opcode::AndroidSendPartialObject => op_write_unsupported(state, status, tp, rs),
            Opcode::SendObjectPropList => unreachable_unsupported(rs),
        }
    }

    fn send_response<T: MtpTransport>(
        &mut self,
        tp: &mut T,
        rs: &ResponseContainer,
    ) -> Result<(), TransportError> {
        let len = rs
            .encode(&mut self.state.resp_buf)
            .map_err(|_| TransportError::Io(0))?;
        tp.write(&self.state.resp_buf[..len], XFER_TIMEOUT_MS)?;
        Ok(())
    }
}

const fn is_dispatched_op(op: Opcode) -> bool {
    !matches!(op, Opcode::SendObjectPropList)
}

fn unreachable_unsupported(rs: &mut ResponseContainer) -> Result<(), TransportError> {
    rs.code = ResponseCode::OperationNotSupported as u16;
    Ok(())
}
