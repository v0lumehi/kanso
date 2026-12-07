//! Switch 1 `NVNdeviceInfo` query table (`nvnDeviceGetInteger`).

/// Number of contiguous `NVNdeviceInfo` entries in the Switch 1 table (`0x00..0x60`).
pub const NVN1_INFO_TABLE_LEN: usize = 0x60;

/// Extra `NVNdeviceInfo` parameter answered outside the contiguous table (`NVN_DEVICE_INFO_SUPPORTS_MIN_MAX_FILTERING` / max shader stage bindings).
pub const NVN1_INFO_EXTRA_PNAME: i32 = 0x67;

/// Value returned for [`NVN1_INFO_EXTRA_PNAME`].
pub const NVN1_INFO_EXTRA_VAL: i32 = 256;

/// Switch 1 `NVNdeviceInfo` table (`0x00..=0x5F`) for NVN API 55.15, GPU code 1.14.
///
/// Verified element-for-element identical between `nxkit-rt/src/nvn/device.rs` (`INFO`)
/// and `platform/switch2/loader/ovk_nvn_device.c` (`k_nvn1_dev_info`).
#[rustfmt::skip]
pub const NVN1_DEV_INFO: [u32; NVN1_INFO_TABLE_LEN] = [
    55, 15, 14, 65536, 256, 8, 16, 4, 16, 32, 16, 4, 4, 4, 16, 32,
    32, 256, 256, 4, 8, 512, 256, 2, 256, 4096, 131072, 16, 1536, 1024, 64, 1536,
    65535, 65535, 65535, 8, 1048576, 4096, 16, 4096, 1, 1, 1, 262144, 15, 2048, 1, 1,
    14, 5, 1, 8, 8, 4, 32, 128, 32, 128, 65536, 1, 4, 16384, 134217728, 2048,
    16384, 16384, 1, 1, 1, 1, 5, 1, 1, 1, 1, 1, 1, 16, 1024, 32,
    4096, 65536, 65536, 256, 16384, 262144, 4096, 1, 4, 2, 0, 4096, 16384, 4096, 128, 4096,
];

/// Returns the Switch 1 `NVNdeviceInfo` integer value for `pname`, or `0` if unknown.
pub fn device_get_integer(pname: i32) -> i32 {
    if pname >= 0 && (pname as usize) < NVN1_INFO_TABLE_LEN {
        NVN1_DEV_INFO[pname as usize] as i32
    } else if pname == NVN1_INFO_EXTRA_PNAME {
        NVN1_INFO_EXTRA_VAL
    } else {
        0
    }
}

/// C-ABI entry point for `nvnDeviceGetInteger`.
///
/// # Safety
/// If `out` is non-null, it must be valid for a single `i32` write.
#[no_mangle]
pub unsafe extern "C" fn kanso_nvn_device_get_integer(
    _dev: *const core::ffi::c_void,
    pname: i32,
    out: *mut i32,
) {
    if !out.is_null() {
        core::ptr::write_unaligned(out, device_get_integer(pname));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_length_and_spot_checks() {
        assert_eq!(NVN1_DEV_INFO.len(), 0x60);
        assert_eq!(device_get_integer(0), 55);
        assert_eq!(device_get_integer(1), 15);
        assert_eq!(device_get_integer(2), 14);
        assert_eq!(device_get_integer(3), 65536);
        assert_eq!(device_get_integer(0x1A), 131072);
        assert_eq!(device_get_integer(0x24), 1_048_576);
        assert_eq!(device_get_integer(0x2E), 1);
        assert_eq!(device_get_integer(0x30), 14);
        assert_eq!(device_get_integer(0x3E), 134_217_728);
        assert_eq!(device_get_integer(0x5A), 0);
        assert_eq!(device_get_integer(0x5F), 4096);
    }

    #[test]
    fn extra_and_out_of_range_pnames() {
        assert_eq!(device_get_integer(0x67), 256);
        assert_eq!(device_get_integer(0x60), 0);
        assert_eq!(device_get_integer(0x66), 0);
        assert_eq!(device_get_integer(0x68), 0);
        assert_eq!(device_get_integer(-1), 0);
        assert_eq!(device_get_integer(i32::MIN), 0);
        assert_eq!(device_get_integer(i32::MAX), 0);
    }

    #[test]
    fn c_abi_wrapper_handles_null_and_valid_pointer() {
        let mut out = -1i32;
        unsafe {
            kanso_nvn_device_get_integer(core::ptr::null(), 0x00, core::ptr::null_mut());
            kanso_nvn_device_get_integer(core::ptr::null(), 0x00, &mut out);
            assert_eq!(out, 55);
            kanso_nvn_device_get_integer(core::ptr::null(), 0x67, &mut out);
            assert_eq!(out, 256);
            kanso_nvn_device_get_integer(core::ptr::null(), -5, &mut out);
            assert_eq!(out, 0);
        }
    }
}
