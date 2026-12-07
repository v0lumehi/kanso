//! Reusable Switch 2 USB MTP server: pure-Rust `usb:ds` bulk transport, `sdmc:/`
//! [`kanso_mtp::MtpFs`] backend over newlib, and the worker-thread lifecycle
//! ([`server`]). Shared by every Kanso NRO that exposes MTP.
//!
//! Exports no `#[no_mangle]` symbols; hosts provide `main`, allocator and libounce.

#![cfg_attr(target_os = "none", no_std)]

extern crate alloc;

pub mod ffi;
pub mod mtp_fs;
pub mod paths;
pub mod server;
pub mod usb_ds;

#[cfg(test)]
mod tests {
    use kanso_mtp::FsError;

    use crate::ffi::*;
    use crate::mtp_fs::{errno_to_fs_error, utc_offset_from_tms};
    use crate::paths::{cstr_from_bytes, to_cstr, to_sd_path};
    use crate::usb_ds::{
        build_config_blob, fill_descs, fill_device_descriptor, rc_char, rc_short, BufKind,
        K_BOS, K_LIBNX_PLAN, K_SWITCH2_PLAN, RC_SESSION_CLOSED,
    };

    #[test]
    fn path_and_cstr_helpers() {
        assert_eq!(to_sd_path("sdmc:/kanso/cfg.txt"), "sdmc:/kanso/cfg.txt");
        assert_eq!(to_sd_path("/kanso/cfg.txt"), "sdmc:/kanso/cfg.txt");
        assert_eq!(to_sd_path("games/zelda"), "sdmc:/games/zelda");
        assert_eq!(to_sd_path(""), "sdmc:/");
        assert_eq!(to_cstr("ab"), b"ab\0");
        assert_eq!(cstr_from_bytes(b"SN123\0\0junk"), "SN123");
        assert_eq!(cstr_from_bytes(b"full"), "full");
    }

    #[test]
    fn usb_descriptors_plans_and_blobs() {
        assert_eq!(K_SWITCH2_PLAN.cmd, 6);
        assert_eq!(K_SWITCH2_PLAN.buf, BufKind::Map);
        assert_eq!(
            (K_SWITCH2_PLAN.full, K_SWITCH2_PLAN.super_, K_SWITCH2_PLAN.pre11),
            (true, true, false)
        );
        assert_eq!(K_LIBNX_PLAN.cmd, 10);
        assert_eq!(K_BOS.len(), 0x16);

        let dev = fill_device_descriptor(1, 2, 3);
        let vid = dev.id_vendor;
        let pid = dev.id_product;
        assert_eq!((vid, pid), (0x057e, 0x201d));

        let mut descs = fill_descs(0, 4);
        descs.in_ep.w_max_packet_size = 0x200;
        descs.out_ep.w_max_packet_size = 0x200;
        let (hs_blob, hs_len) = build_config_blob(&descs, USB_DEVICE_SPEED_HIGH);
        assert_eq!(hs_len, 9 + 7 + 7 + 7);
        assert_eq!(hs_blob[0], 9);

        descs.in_ep.w_max_packet_size = 0x400;
        descs.out_ep.w_max_packet_size = 0x400;
        let (_ss_blob, ss_len) = build_config_blob(&descs, USB_DEVICE_SPEED_SUPER);
        assert_eq!(ss_len, 9 + (7 + 6) * 3);

        assert_eq!(rc_short(0), "ok");
        assert_eq!(rc_short(RC_SESSION_CLOSED), "closed");
        assert_eq!(rc_short(makeresult(293, 605)), "u605");
        assert_eq!(rc_short(makeresult(10, 4)), "2010-0004");
        assert_eq!(rc_char(0), 'o');
        assert_eq!(rc_char(RC_SESSION_CLOSED), 'x');
        assert_eq!(rc_char(makeresult(293, 605)), 'u');
        assert_eq!(rc_char(makeresult(10, 1)), 's');
    }

    #[test]
    fn newlib_errno_and_tz_helpers() {
        assert_eq!(errno_to_fs_error(ENOTEMPTY), FsError::NotEmpty);
        assert_eq!(errno_to_fs_error(ENAMETOOLONG), FsError::InvalidInput);
        assert_eq!(errno_to_fs_error(EEXIST), FsError::AlreadyExists);

        let local = CTm {
            tm_year: 127,
            tm_yday: 0,
            tm_hour: 1,
            tm_min: 0,
            tm_sec: 0,
            ..CTm::default()
        };
        let utc = CTm {
            tm_year: 126,
            tm_yday: 364,
            tm_hour: 23,
            tm_min: 0,
            tm_sec: 0,
            ..CTm::default()
        };
        assert_eq!(utc_offset_from_tms(&local, &utc), 7200);
        assert_eq!(arm_ticks_to_ms(31_250), 1);
    }
}
