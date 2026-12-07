use core::ffi::c_void;
use core::sync::atomic::Ordering;

use kanso_mtp::{MtpTransport, TransportError};

use crate::ffi::{
    eventClear, eventWait, r_failed, r_succeeded, usbDsEndpoint_Cancel,
    usbDsEndpoint_GetReportData, usbDsEndpoint_PostBufferAsync, usbDsGetSpeed, usbDsGetState,
    usbDsGetStateChangeEvent, usbDsParseReportData, UsbDsEndpoint, UsbDsReportData,
    USB_DEVICE_SPEED_FULL, USB_DEVICE_SPEED_SUPER, USB_STATE_CONFIGURED,
};

use super::descs::WAIT_SLICE_NS;
use super::imp::UsbDsTransport;

impl UsbDsTransport {
    pub(super) fn refresh_speed(&mut self) {
        let mut sp = 0u32;
        let rc = unsafe { usbDsGetSpeed(&mut sp) };
        if r_failed(rc) {
            self.mps = 512;
        } else {
            self.mps = match sp {
                USB_DEVICE_SPEED_SUPER => 1024,
                USB_DEVICE_SPEED_FULL => 64,
                _ => 512,
            };
        }
    }

    fn cancel_ep(ep: &mut UsbDsEndpoint, posted: &mut bool) {
        if !*posted || !ep.initialized {
            return;
        }
        unsafe {
            let _ = usbDsEndpoint_Cancel(ep);
            let _ = eventWait(&mut ep.completion_event, 500_000_000);
            let _ = eventClear(&mut ep.completion_event);
        }
        *posted = false;
    }

    fn post(
        &mut self,
        ep_idx: usize,
        buf_ptr: *const u8,
        buf_len: usize,
        is_read: bool,
    ) -> Result<(), TransportError> {
        if !self.is_configured() {
            return Err(TransportError::Disconnected);
        }
        let urb = if is_read {
            &mut self.rd_urb
        } else {
            &mut self.wr_urb
        };
        let rc = unsafe {
            usbDsEndpoint_PostBufferAsync(
                &mut self.ep_obj[ep_idx],
                buf_ptr as *mut c_void,
                buf_len,
                urb,
            )
        };
        if r_failed(rc) {
            self.last_rc = rc;
            return Err(if self.is_configured() {
                TransportError::Io(rc)
            } else {
                TransportError::Disconnected
            });
        }
        if is_read {
            self.rd_posted = true;
        } else {
            self.wr_posted = true;
        }
        Ok(())
    }

    fn complete(
        &mut self,
        ep_idx: usize,
        urb: u32,
        is_read: bool,
        timeout_ms: u32,
    ) -> Result<usize, TransportError> {
        let mut waited = 0u64;
        let limit = (timeout_ms as u64).saturating_mul(1_000_000);
        loop {
            let signaled = unsafe {
                r_succeeded(eventWait(
                    &mut self.ep_obj[ep_idx].completion_event,
                    WAIT_SLICE_NS,
                ))
            };
            if signaled {
                break;
            }
            waited += WAIT_SLICE_NS;
            let why = if self.is_stopped() {
                Some(TransportError::Stopped)
            } else if !self.is_configured() {
                Some(TransportError::Disconnected)
            } else if timeout_ms != 0 && waited >= limit {
                Some(TransportError::Timeout)
            } else {
                None
            };
            if let Some(err) = why {
                let posted = if is_read {
                    &mut self.rd_posted
                } else {
                    &mut self.wr_posted
                };
                Self::cancel_ep(&mut self.ep_obj[ep_idx], posted);
                return Err(err);
            }
        }

        unsafe {
            let _ = eventClear(&mut self.ep_obj[ep_idx].completion_event);
        }
        if is_read {
            self.rd_posted = false;
        } else {
            self.wr_posted = false;
        }

        let mut rep = UsbDsReportData::default();
        let mut got = 0u32;
        let mut rc = unsafe { usbDsEndpoint_GetReportData(&mut self.ep_obj[ep_idx], &mut rep) };
        if r_succeeded(rc) {
            rc = unsafe {
                usbDsParseReportData(&mut rep, urb, core::ptr::null_mut(), &mut got)
            };
        }
        if r_failed(rc) {
            self.last_rc = rc;
            return Err(if self.is_configured() {
                TransportError::Io(rc)
            } else {
                TransportError::Disconnected
            });
        }
        Ok(got as usize)
    }
}
impl Drop for UsbDsTransport {
    fn drop(&mut self) {
        if self.intf_obj.initialized || self.ep_obj.iter().any(|e| e.initialized) {
            self.exit();
        }
    }
}

impl MtpTransport for UsbDsTransport {
    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn wait_configured(&mut self, timeout_ms: u32) -> Result<(), TransportError> {
        let mut waited = 0u64;
        let limit = (timeout_ms as u64).saturating_mul(1_000_000);
        loop {
            if self.is_stopped() {
                return Err(TransportError::Stopped);
            }
            if self.is_configured() {
                self.refresh_speed();
                return Ok(());
            }
            if timeout_ms != 0 && waited >= limit {
                return Err(TransportError::Timeout);
            }
            unsafe {
                let ev = usbDsGetStateChangeEvent();
                if !ev.is_null() && r_succeeded(eventWait(ev, WAIT_SLICE_NS)) {
                    let _ = eventClear(ev);
                }
            }
            waited += WAIT_SLICE_NS;
        }
    }

    fn is_configured(&self) -> bool {
        let mut s = 0u32;
        unsafe { r_succeeded(usbDsGetState(&mut s)) && s == USB_STATE_CONFIGURED }
    }

    fn max_packet_size(&self) -> u32 {
        self.mps
    }

    fn read_begin(&mut self, buf: &mut [u8]) -> Result<(), TransportError> {
        self.post(1, buf.as_ptr(), buf.len(), true)
    }

    fn read_end(&mut self, timeout_ms: u32) -> Result<usize, TransportError> {
        self.complete(1, self.rd_urb, true, timeout_ms)
    }

    fn write_begin(&mut self, buf: &[u8]) -> Result<(), TransportError> {
        self.post(0, buf.as_ptr(), buf.len(), false)
    }

    fn write_end(&mut self, timeout_ms: u32) -> Result<usize, TransportError> {
        self.complete(0, self.wr_urb, false, timeout_ms)
    }

    fn reset_halt(&mut self) {
        Self::cancel_ep(&mut self.ep_obj[1], &mut self.rd_posted);
        Self::cancel_ep(&mut self.ep_obj[0], &mut self.wr_posted);
    }
}
