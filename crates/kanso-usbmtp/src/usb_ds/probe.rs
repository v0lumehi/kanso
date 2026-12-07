use alloc::format;
use alloc::string::String;
use core::ffi::c_void;

use crate::ffi::{
    cmif_domain_dispatch, r_failed, r_succeeded, svcCloseHandle, usbDsExit, usbDsInitialize,
    usbDsSetBinaryObjectStore, usbDsSetUsbDeviceDescriptor, Handle, ResultCode, UsbDeviceSpeed,
    INVALID_HANDLE, USB_DEVICE_SPEED_FULL, USB_DEVICE_SPEED_HIGH, USB_DEVICE_SPEED_SUPER,
};

use super::descs::*;
use super::imp::UsbDsTransport;

impl UsbDsTransport {
    fn probe_open(&mut self) -> ResultCode {
        let rc = unsafe { usbDsInitialize() };
        if r_failed(rc) {
            return rc;
        }
        let mut dev = fill_device_descriptor(0, 0, 0);
        unsafe {
            let _ = usbDsSetUsbDeviceDescriptor(USB_DEVICE_SPEED_HIGH, &mut dev);
            dev.bcd_usb = 0x0110;
            let _ = usbDsSetUsbDeviceDescriptor(USB_DEVICE_SPEED_FULL, &mut dev);
            let _ = usbDsSetBinaryObjectStore(K_BOS.as_ptr() as *const c_void, K_BOS.len());
            dev.bcd_usb = 0x0300;
            dev.b_max_packet_size0 = 0x09;
            let _ = usbDsSetUsbDeviceDescriptor(USB_DEVICE_SPEED_SUPER, &mut dev);
        }
        let rc = self.register_interface();
        if r_failed(rc) {
            unsafe {
                usbDsExit();
            }
        }
        rc
    }

    fn probe_close(&mut self) {
        self.release_objects();
        unsafe {
            usbDsExit();
        }
    }

    fn probe_append(&mut self, p: &UsbPlan, speed: UsbDeviceSpeed) -> ResultCode {
        let rc = self.probe_open();
        if r_failed(rc) {
            return rc;
        }
        let mut descs = fill_descs(self.intf_obj.interface_index, 0);
        let mps = match speed {
            USB_DEVICE_SPEED_SUPER => 0x400,
            USB_DEVICE_SPEED_FULL => 0x40,
            _ => 0x200,
        };
        let res = if p.blob {
            self.append_config(p, speed, &mut descs, mps)
        } else {
            descs.in_ep.w_max_packet_size = mps;
            descs.out_ep.w_max_packet_size = mps;
            self.append_raw(p, speed, struct_as_bytes(&descs.intf))
        };
        self.probe_close();
        res
    }

    fn probe_event_shape(&mut self, cmd: u32) -> ResultCode {
        let rc = self.probe_open();
        if r_failed(rc) {
            return rc;
        }
        let mut h: Handle = INVALID_HANDLE;
        let res = unsafe {
            cmif_domain_dispatch(&self.intf_obj.s, cmd, &[], None, None, Some(&mut h))
        };
        let out_rc = match res {
            Ok(()) => {
                if h != INVALID_HANDLE {
                    unsafe {
                        let _ = svcCloseHandle(h);
                    }
                }
                0
            }
            Err(e) => e,
        };
        self.probe_close();
        out_rc
    }

    fn probe_endpoint(&mut self, p: &UsbPlan) {
        let rc = self.probe_open();
        if r_failed(rc) {
            return;
        }
        let mut descs = fill_descs(self.intf_obj.interface_index, 0);
        let rc = self.append_config(p, USB_DEVICE_SPEED_HIGH, &mut descs, 0x200);
        if r_failed(rc) {
            self.status.log(&format!(
                "probe: full USB 2 set with that form: {}",
                rc_short(rc)
            ));
        } else {
            let mut ev = false;
            let rc = self.register_endpoint(0, descs.in_ep.b_endpoint_address, &mut ev);
            let a = rc_short(if ev { 0 } else { rc });
            let b = if ev { rc_short(rc) } else { String::from("-") };
            self.status
                .log(&format!("probe endpoint: register {a}, completion event {b}"));
        }
        self.probe_close();
    }

    pub(super) fn probe(&mut self) -> Option<UsbPlan> {
        let forms = [
            (BufKind::Map, false),
            (BufKind::Auto, false),
            (BufKind::Ptr, false),
            (BufKind::Map, true),
        ];
        let mut found: Option<UsbPlan> = None;

        // 1. cmd 10 in each form, at each speed.
        for (buf, pre11) in forms {
            let p = UsbPlan {
                cmd: 10,
                buf,
                pre11,
                blob: false,
                full: false,
                super_: false,
            };
            let rh = self.probe_append(&p, USB_DEVICE_SPEED_HIGH);
            let rf = self.probe_append(&p, USB_DEVICE_SPEED_FULL);
            let rs = self.probe_append(&p, USB_DEVICE_SPEED_SUPER);
            self.status.log(&format!(
                "probe c10 {}{}: usb2 {}, usb1 {}, usb3 {}",
                p.buf.name(),
                if p.pre11 { "+pre11" } else { "" },
                rc_short(rh),
                rc_short(rf),
                rc_short(rs)
            ));
            if found.is_none() && r_succeeded(rh) {
                found = Some(UsbPlan {
                    full: r_succeeded(rf),
                    super_: r_succeeded(rs),
                    ..p
                });
            }
        }

        // 2. The whole USB 2 set in one call.
        {
            let mut p = K_LIBNX_PLAN;
            p.blob = true;
            p.full = false;
            p.super_ = false;
            let rb = self.probe_append(&p, USB_DEVICE_SPEED_HIGH);
            self.status.log(&format!(
                "probe c10 map, whole USB 2 set in one call: {}",
                rc_short(rb)
            ));
            if found.is_none() && r_succeeded(rb) {
                p.full = r_succeeded(self.probe_append(&p, USB_DEVICE_SPEED_FULL));
                p.super_ = r_succeeded(self.probe_append(&p, USB_DEVICE_SPEED_SUPER));
                found = Some(p);
            }
        }

        // 3. Every command 0-15 in libnx's AppendConfigurationData shape.
        {
            let mut map = String::with_capacity(16);
            let mut first: Option<u32> = None;
            for cmd in 0..16u32 {
                let mut p = K_LIBNX_PLAN;
                p.cmd = cmd;
                let rc = self.probe_append(&p, USB_DEVICE_SPEED_HIGH);
                map.push(rc_char(rc));
                if first.is_none() && cmd > 1 && cmd != 10 && r_succeeded(rc) {
                    first = Some(cmd);
                }
            }
            self.status
                .log(&format!("probe config shape, cmd 0-15: {map}"));
            if found.is_none() {
                if let Some(cmd) = first {
                    let mut p = K_LIBNX_PLAN;
                    p.cmd = cmd;
                    p.full = r_succeeded(self.probe_append(&p, USB_DEVICE_SPEED_FULL));
                    p.super_ = r_succeeded(self.probe_append(&p, USB_DEVICE_SPEED_SUPER));
                    found = Some(p);
                }
            }
        }

        // 4. Every command 0-15 as an event getter.
        {
            let mut map = String::with_capacity(16);
            for cmd in 0..16u32 {
                map.push(rc_char(self.probe_event_shape(cmd)));
            }
            self.status
                .log(&format!("probe event shape,  cmd 0-15: {map}"));
        }

        // 5. Endpoints, with the form that works.
        if let Some(ref p) = found {
            self.probe_endpoint(p);
        }
        found
    }
}
