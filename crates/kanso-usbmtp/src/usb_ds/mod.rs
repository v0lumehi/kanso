//! Pure-Rust Switch 2 `usb:ds` MTP bulk transport preserving `usb_transport.c`'s
//! `k_switch2_plan` (`cmd 6`, `BUF_MAP`, `full=true`, `super=true`) and 5-phase `probe()`.

pub mod descs;
#[cfg(target_os = "none")]
mod probe;

pub use descs::*;

#[cfg(target_os = "none")]
mod imp {
    use alloc::format;
    use alloc::string::String;
    use core::ffi::{c_char, c_void};
    use core::sync::atomic::AtomicBool;

    use kanso_mtp::{MtpStatus, MtpTransport};

    use crate::ffi::{
        cmif_domain_dispatch, eventClose, eventLoadRemote, r_failed, r_succeeded, service_close,
        usbDsAddUsbLanguageStringDescriptor, usbDsAddUsbStringDescriptor, usbDsEnable,
        usbDsEndpoint_Cancel, usbDsExit, usbDsGetServiceSession, usbDsInitialize,
        usbDsSetBinaryObjectStore, usbDsSetUsbDeviceDescriptor, CmifBufKind, Handle, ResultCode,
        UsbDeviceSpeed, UsbDsEndpoint, UsbDsInterface, INVALID_HANDLE, USB_DEVICE_SPEED_FULL,
        USB_DEVICE_SPEED_HIGH, USB_DEVICE_SPEED_SUPER,
    };
    use crate::paths::to_cstr;

    use super::descs::*;
    pub struct UsbSetupError;

    pub struct UsbDsTransport {
        pub(super) intf_obj: UsbDsInterface,
        pub(super) ep_obj: [UsbDsEndpoint; 3],
        pub(super) rd_posted: bool,
        pub(super) wr_posted: bool,
        pub(super) rd_urb: u32,
        pub(super) wr_urb: u32,
        pub(super) mps: u32,
        pub(super) last_rc: ResultCode,
        pub(super) fail_step: &'static str,
        pub(super) stop: &'static AtomicBool,
        pub(super) status: &'static MtpStatus,
        pub(super) serial: String,
    }

    impl UsbDsTransport {
        pub fn new(stop: &'static AtomicBool, status: &'static MtpStatus, serial: &str) -> Self {
            Self {
                intf_obj: UsbDsInterface::default(),
                ep_obj: [UsbDsEndpoint::default(); 3],
                rd_posted: false,
                wr_posted: false,
                rd_urb: 0,
                wr_urb: 0,
                mps: 512,
                last_rc: 0,
                fail_step: "",
                stop,
                status,
                serial: String::from(serial),
            }
        }

        pub const fn last_result(&self) -> ResultCode {
            self.last_rc
        }

        pub const fn last_step(&self) -> &'static str {
            self.fail_step
        }

        pub(super) fn register_interface(&mut self) -> ResultCode {
            let ds = unsafe { usbDsGetServiceSession() };
            if ds.is_null() {
                return 0xFFFF_FFFF;
            }
            let mut last_rc = 0u32;
            for slot in 0..MAX_INTERFACE_SLOTS {
                self.intf_obj = UsbDsInterface::default();
                let res = unsafe {
                    cmif_domain_dispatch(
                        &*ds,
                        1,
                        &[slot],
                        None,
                        Some(&mut self.intf_obj.s),
                        None,
                    )
                };
                match res {
                    Ok(()) => {
                        self.intf_obj.initialized = true;
                        self.intf_obj.interface_index = slot;
                        return 0;
                    }
                    Err(rc) => last_rc = rc,
                }
            }
            last_rc
        }

        pub(super) fn register_endpoint(
            &mut self,
            idx: usize,
            address: u8,
            event_step: &mut bool,
        ) -> ResultCode {
            *event_step = false;
            self.ep_obj[idx] = UsbDsEndpoint::default();
            let res = unsafe {
                cmif_domain_dispatch(
                    &self.intf_obj.s,
                    0,
                    &[address],
                    None,
                    Some(&mut self.ep_obj[idx].s),
                    None,
                )
            };
            if let Err(rc) = res {
                return rc;
            }
            self.ep_obj[idx].initialized = true;

            *event_step = true;
            let mut h: Handle = INVALID_HANDLE;
            let res2 = unsafe {
                cmif_domain_dispatch(
                    &self.ep_obj[idx].s,
                    2,
                    &[],
                    None,
                    None,
                    Some(&mut h),
                )
            };
            match res2 {
                Ok(()) => {
                    unsafe {
                        eventLoadRemote(&mut self.ep_obj[idx].completion_event, h, false);
                    }
                    0
                }
                Err(rc) => rc,
            }
        }

        pub(super) fn release_objects(&mut self) {
            for ep in &mut self.ep_obj {
                if !ep.initialized {
                    continue;
                }
                unsafe {
                    let _ = usbDsEndpoint_Cancel(ep);
                    eventClose(&mut ep.completion_event);
                    service_close(&mut ep.s);
                }
                ep.initialized = false;
            }
            if self.intf_obj.initialized {
                unsafe {
                    service_close(&mut self.intf_obj.s);
                }
                self.intf_obj.initialized = false;
            }
            self.rd_posted = false;
            self.wr_posted = false;
        }

        pub(super) fn append_raw(
            &self,
            p: &UsbPlan,
            speed: UsbDeviceSpeed,
            buf: &[u8],
        ) -> ResultCode {
            let kind = match p.buf {
                BufKind::Auto => CmifBufKind::Auto,
                BufKind::Ptr => CmifBufKind::Ptr,
                BufKind::Map => CmifBufKind::Map,
            };
            let res = if p.pre11 {
                let mut in_bytes = [0u8; 8];
                in_bytes[0] = self.intf_obj.interface_index;
                in_bytes[4..8].copy_from_slice(&speed.to_le_bytes());
                unsafe {
                    cmif_domain_dispatch(
                        &self.intf_obj.s,
                        p.cmd,
                        &in_bytes,
                        Some((buf.as_ptr(), buf.len(), kind)),
                        None,
                        None,
                    )
                }
            } else {
                let in_bytes = speed.to_le_bytes();
                unsafe {
                    cmif_domain_dispatch(
                        &self.intf_obj.s,
                        p.cmd,
                        &in_bytes,
                        Some((buf.as_ptr(), buf.len(), kind)),
                        None,
                        None,
                    )
                }
            };
            match res {
                Ok(()) => 0,
                Err(rc) => rc,
            }
        }

        pub(super) fn append_config(
            &self,
            p: &UsbPlan,
            speed: UsbDeviceSpeed,
            descs: &mut MtpDescs,
            bulk_mps: u16,
        ) -> ResultCode {
            descs.in_ep.w_max_packet_size = bulk_mps;
            descs.out_ep.w_max_packet_size = bulk_mps;

            if p.blob {
                let (all, n) = build_config_blob(descs, speed);
                return self.append_raw(p, speed, &all[..n]);
            }

            let ss = speed == USB_DEVICE_SPEED_SUPER;
            let parts: [(&[u8], bool); 7] = [
                (struct_as_bytes(&descs.intf), false),
                (struct_as_bytes(&descs.in_ep), false),
                (struct_as_bytes(&K_COMP_BULK), true),
                (struct_as_bytes(&descs.out_ep), false),
                (struct_as_bytes(&K_COMP_BULK), true),
                (struct_as_bytes(&descs.irq_ep), false),
                (struct_as_bytes(&K_COMP_IRQ), true),
            ];
            for (bytes, ss_only) in parts {
                if ss_only && !ss {
                    continue;
                }
                let rc = self.append_raw(p, speed, bytes);
                if r_failed(rc) {
                    return rc;
                }
            }
            0
        }

        fn try_step(&mut self, step: &'static str, rc: ResultCode) -> Result<(), UsbSetupError> {
            if r_failed(rc) {
                self.last_rc = rc;
                self.fail_step = step;
                Err(UsbSetupError)
            } else {
                Ok(())
            }
        }

        fn setup_device(&mut self, p: &mut UsbPlan, quiet: bool) -> Result<(), UsbSetupError> {
            let langs: [u16; 1] = [0x0409];
            let mut i_manufacturer = 0u8;
            let mut i_product = 0u8;
            let mut i_serial = 0u8;
            let mut i_interface = 0u8;

            let rc = unsafe {
                usbDsAddUsbLanguageStringDescriptor(core::ptr::null_mut(), langs.as_ptr(), 1)
            };
            self.try_step("language string", rc)?;

            let mfg = to_cstr("Nintendo");
            let rc = unsafe {
                usbDsAddUsbStringDescriptor(&mut i_manufacturer, mfg.as_ptr() as *const c_char)
            };
            self.try_step("string descriptors", rc)?;

            let prod = to_cstr("Nintendo Switch 2");
            let rc = unsafe {
                usbDsAddUsbStringDescriptor(&mut i_product, prod.as_ptr() as *const c_char)
            };
            self.try_step("string descriptors", rc)?;

            let ser = to_cstr(&self.serial);
            let rc = unsafe {
                usbDsAddUsbStringDescriptor(&mut i_serial, ser.as_ptr() as *const c_char)
            };
            self.try_step("string descriptors", rc)?;

            let mut dev = fill_device_descriptor(i_manufacturer, i_product, i_serial);
            let rc = unsafe { usbDsSetUsbDeviceDescriptor(USB_DEVICE_SPEED_HIGH, &mut dev) };
            self.try_step("USB 2 device descriptor", rc)?;

            if p.full {
                dev.bcd_usb = 0x0110;
                let rc = unsafe { usbDsSetUsbDeviceDescriptor(USB_DEVICE_SPEED_FULL, &mut dev) };
                if r_failed(rc) {
                    p.full = false;
                    if !quiet {
                        self.status.log(&format!(
                            "USB: USB 1 descriptor refused ({}), skipped",
                            rc_short(rc)
                        ));
                    }
                }
            }

            if p.super_ {
                let mut rc =
                    unsafe { usbDsSetBinaryObjectStore(K_BOS.as_ptr() as *const c_void, K_BOS.len()) };
                if r_succeeded(rc) {
                    dev.bcd_usb = 0x0300;
                    dev.b_max_packet_size0 = 0x09;
                    rc = unsafe { usbDsSetUsbDeviceDescriptor(USB_DEVICE_SPEED_SUPER, &mut dev) };
                }
                if r_failed(rc) {
                    p.super_ = false;
                    if !quiet {
                        self.status.log(&format!(
                            "USB: USB 3 descriptor refused ({}), skipped",
                            rc_short(rc)
                        ));
                    }
                }
            }

            let rc = self.register_interface();
            self.try_step("register interface", rc)?;

            let mtp_s = to_cstr("MTP");
            let rc = unsafe {
                usbDsAddUsbStringDescriptor(&mut i_interface, mtp_s.as_ptr() as *const c_char)
            };
            self.try_step("string descriptors", rc)?;

            let mut descs = fill_descs(self.intf_obj.interface_index, i_interface);
            if p.full {
                let rc = self.append_config(p, USB_DEVICE_SPEED_FULL, &mut descs, 0x40);
                self.try_step("USB 1 configuration", rc)?;
            }
            let rc = self.append_config(p, USB_DEVICE_SPEED_HIGH, &mut descs, 0x200);
            self.try_step("USB 2 configuration", rc)?;
            if p.super_ {
                let rc = self.append_config(p, USB_DEVICE_SPEED_SUPER, &mut descs, 0x400);
                self.try_step("USB 3 configuration", rc)?;
            }

            let mut ev = false;
            let rc = self.register_endpoint(0, descs.in_ep.b_endpoint_address, &mut ev);
            self.try_step(
                if ev { "bulk IN endpoint event" } else { "register bulk IN endpoint" },
                rc,
            )?;

            let rc = self.register_endpoint(1, descs.out_ep.b_endpoint_address, &mut ev);
            self.try_step(
                if ev { "bulk OUT endpoint event" } else { "register bulk OUT endpoint" },
                rc,
            )?;

            let rc = self.register_endpoint(2, descs.irq_ep.b_endpoint_address, &mut ev);
            self.try_step(
                if ev { "interrupt endpoint event" } else { "register interrupt endpoint" },
                rc,
            )?;

            let rc = unsafe { usbDsEnable() };
            self.try_step("enable device", rc)?;
            Ok(())
        }

        pub fn init(&mut self) -> Result<(), UsbSetupError> {
            self.fail_step = "";

            let mut plan = K_SWITCH2_PLAN;
            let rc = unsafe { usbDsInitialize() };
            self.try_step("open usb:ds", rc)?;
            if self.setup_device(&mut plan, false).is_ok() {
                return Ok(());
            }
            self.release_objects();
            unsafe {
                usbDsExit();
            }
            if !self.fail_step.contains("configuration") {
                return Err(UsbSetupError);
            }

            self.status.log(&format!(
                "!! USB, Switch 2 form: {} {}",
                self.fail_step,
                rc_short(self.last_rc)
            ));

            let Some(mut found) = self.probe() else {
                self.status
                    .log("!! USB: no configuration form worked (log above)");
                return Err(UsbSetupError);
            };
            self.status.log(&format!(
                "USB: retry with cmd {} {}{}{}, usb1 {}, usb3 {}",
                found.cmd,
                found.buf.name(),
                if found.pre11 { "+pre11" } else { "" },
                if found.blob { " one-call" } else { "" },
                if found.full { "on" } else { "off" },
                if found.super_ { "on" } else { "off" }
            ));

            let rc = unsafe { usbDsInitialize() };
            self.try_step("open usb:ds", rc)?;
            if self.setup_device(&mut found, true).is_ok() {
                self.status.log("USB: setup OK");
                return Ok(());
            }
            self.release_objects();
            unsafe {
                usbDsExit();
            }
            Err(UsbSetupError)
        }

        pub fn exit(&mut self) {
            self.reset_halt();
            self.release_objects();
            unsafe {
                usbDsExit();
            }
        }
    }
}

#[cfg(target_os = "none")]
mod io;

#[cfg(target_os = "none")]
pub use imp::*;
