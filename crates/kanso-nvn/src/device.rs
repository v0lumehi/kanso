//! Switch 1 `NVNdeviceInfo` query table (`nvnDeviceGetInteger`).

use core::sync::atomic::{AtomicU32, Ordering};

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

static API_MAJOR: AtomicU32 = AtomicU32::new(NVN1_DEV_INFO[0]);
static API_MINOR: AtomicU32 = AtomicU32::new(NVN1_DEV_INFO[1]);

/// Overrides the NVN API `(major, minor)` version returned by `nvnDeviceGetInteger(0 / 1)`.
pub fn set_api_version(major: u32, minor: u32) {
    API_MAJOR.store(major, Ordering::Release);
    API_MINOR.store(minor, Ordering::Release);
}

/// Resets the NVN API `(major, minor)` version to the default Switch 1 table values (`55.15`).
pub fn reset_api_version() {
    set_api_version(NVN1_DEV_INFO[0], NVN1_DEV_INFO[1]);
}

/// Returns the Switch 1 `NVNdeviceInfo` integer value for `pname` with explicit `(api_major, api_minor)`.
pub fn device_get_integer_for(pname: i32, api_major: u32, api_minor: u32) -> i32 {
    match pname {
        0 => api_major as i32,
        1 => api_minor as i32,
        p if p >= 0 && (p as usize) < NVN1_INFO_TABLE_LEN => NVN1_DEV_INFO[p as usize] as i32,
        NVN1_INFO_EXTRA_PNAME => NVN1_INFO_EXTRA_VAL,
        _ => 0,
    }
}

/// Returns the Switch 1 `NVNdeviceInfo` integer value for `pname`, or `0` if unknown.
pub fn device_get_integer(pname: i32) -> i32 {
    device_get_integer_for(pname, API_MAJOR.load(Ordering::Acquire), API_MINOR.load(Ordering::Acquire))
}

/// C-ABI entry point for `nvnDeviceGetInteger`.
///
/// # Safety
/// If `out` is non-null, it must be valid for a single `i32` write.
#[no_mangle]
pub unsafe extern "C" fn kanso_nvn_device_get_integer(_dev: *const core::ffi::c_void, pname: i32, out: *mut i32) {
    if !out.is_null() {
        core::ptr::write_unaligned(out, device_get_integer(pname));
    }
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off.checked_add(4)?)?;
    let a = *s.first()?;
    let b = *s.get(1)?;
    let c = *s.get(2)?;
    let d = *s.get(3)?;
    Some(u32::from_le_bytes([a, b, c, d]))
}

fn read_i32_le(bytes: &[u8], off: usize) -> Option<i32> {
    Some(read_u32_le(bytes, off)? as i32)
}

/// Signed 21-bit immediate of AArch64 `adr` / `adrp`.
fn adr_imm(w: u32) -> i64 {
    let v = i64::from(((w >> 3) & 0x1F_FFFC) | ((w >> 29) & 3));
    if v & 0x10_0000 != 0 {
        v - 0x20_0000
    } else {
        v
    }
}

/// Decodes `movz w0, #imm16` or 32-bit `orr w0, wzr, #bitmask` into its constant value.
fn decode_imm_w0(w: u32) -> Option<u32> {
    if (w & 0xFFE0_001F) == 0x5280_0000 {
        return Some((w >> 5) & 0xFFFF);
    }
    if (w & 0xFFC0_03FF) == 0x3200_03E0 {
        let immr = (w >> 16) & 0x3F;
        let imms = (w >> 10) & 0x3F;
        let not_imms = (!imms) & 0x3F;
        if not_imms == 0 {
            return None;
        }
        let len = 31u32.checked_sub(not_imms.leading_zeros())?;
        if !(1..=5).contains(&len) {
            return None;
        }
        let esize = 1u32 << len;
        let levels = esize - 1;
        let s = imms & levels;
        let r = immr & levels;
        let mut welem = if s == 31 { u32::MAX } else { (1u32 << (s + 1)) - 1 };
        if r != 0 {
            welem = (welem >> r) | (welem << (esize - r));
        }
        if esize < 32 {
            welem &= levels;
        }
        let mut res = 0u32;
        let mut shift = 0u32;
        while shift < 32 {
            res |= welem << shift;
            shift += esize;
        }
        return Some(res);
    }
    None
}

/// Scans a Switch 1 `sdk` module's `.text` and `.rodata` for NVN's `nvnDeviceGetInteger`
/// jump table and returns the `(major, minor)` API version it answers for items 0 and 1.
pub fn detect_sdk_nvn_api(text: &[u8], ro: &[u8], ro_off: usize) -> Option<(u32, u32)> {
    let words_len = text.len() / 4;
    if words_len < 18 {
        return None;
    }
    let ro_end = ro_off.checked_add(ro.len())?;
    let mut p = 8usize;
    let limit = words_len - 9;
    while p < limit {
        let Some(w) = read_u32_le(text, p * 4) else {
            break;
        };
        if (w & 0xFFE0_001F) != 0x5280_0000 {
            p += 1;
            continue;
        }
        let major = (w >> 5) & 0xFFFF;
        if !(50..=59).contains(&major) {
            p += 1;
            continue;
        }

        let mut table: Option<usize> = None;
        let mut cases: Option<usize> = None;
        let mut lim = 0u32;
        let mut is_ldrb = false;
        let mut is_ldrsw = false;
        let mut has_br = false;

        for q in (p - 8)..=(p + 8) {
            let Some(x) = read_u32_le(text, q * 4) else {
                continue;
            };
            if (x & 0xFFC0_001F) == 0x7100_001F {
                lim = (x >> 10) & 0xFFF;
            } else if (x & 0x9F00_0000) == 0x9000_0000 {
                let rd = x & 0x1F;
                let k_end = (q + 5).min(words_len);
                for k in (q + 1)..k_end {
                    let Some(y) = read_u32_le(text, k * 4) else {
                        break;
                    };
                    if (y & 0xFFC0_0000) == 0x9100_0000 && (y & 0x1F) == rd && ((y >> 5) & 0x1F) == rd {
                        let page = ((q as u64 * 4) & !0xFFF).wrapping_add_signed(adr_imm(x).wrapping_mul(4096));
                        let cand = page.wrapping_add(u64::from((y >> 10) & 0xFFF));
                        if cand >= ro_off as u64 && cand < ro_end as u64 {
                            table = usize::try_from(cand).ok();
                        }
                        break;
                    }
                }
            } else if (x & 0x9F00_0000) == 0x1000_0000 {
                if let Some(c) = (q as i64 * 4).checked_add(adr_imm(x)) {
                    cases = usize::try_from(c).ok();
                }
            } else if (x & 0xFFE0_FC00) == 0x3860_6800 {
                is_ldrb = true;
            } else if (x & 0xFFE0_FC00) == 0xB8A0_7800 {
                is_ldrsw = true;
            } else if (x & 0xFFFF_FC1F) == 0xD61F_0000 {
                has_br = true;
            }
        }

        p += 1;
        if !has_br || !(60..=200).contains(&lim) {
            continue;
        }
        let Some(table_addr) = table else {
            continue;
        };
        let Some(toff) = table_addr.checked_sub(ro_off) else {
            continue;
        };
        let case1_off = if is_ldrb {
            let Some(cases_addr) = cases else {
                continue;
            };
            if toff.checked_add(lim as usize).is_none_or(|end| end >= ro.len()) {
                continue;
            }
            let Some(entry) = ro.get(toff + 1) else {
                continue;
            };
            let Some(off) = cases_addr.checked_add(usize::from(*entry) * 4) else {
                continue;
            };
            off
        } else if is_ldrsw {
            let Some(need) = (lim as usize).checked_add(1).and_then(|v| v.checked_mul(4)) else {
                continue;
            };
            if toff.checked_add(need).is_none_or(|end| end > ro.len()) {
                continue;
            }
            let Some(rel) = read_i32_le(ro, toff + 4) else {
                continue;
            };
            let Some(off) = (table_addr as i64).checked_add(i64::from(rel)).and_then(|v| usize::try_from(v).ok())
            else {
                continue;
            };
            off
        } else {
            continue;
        };

        if case1_off % 4 != 0 || case1_off.checked_add(8).is_none_or(|end| end > words_len * 4) {
            continue;
        }
        let (Some(c0), Some(c1)) = (read_u32_le(text, case1_off), read_u32_le(text, case1_off + 4)) else {
            continue;
        };
        if (c1 & 0xFC00_0000) != 0x1400_0000 {
            continue;
        }
        if let Some(minor) = decode_imm_w0(c0) {
            if minor <= 500 {
                return Some((major, minor));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static API_LOCK: Mutex<()> = Mutex::new(());

    fn encode_adrp(rd: u32, pc: usize, target_page: usize) -> u32 {
        let imm = ((target_page as i64) - ((pc as i64) & !0xFFF)) >> 12;
        let immlo = (imm as u32) & 0x3;
        let immhi = ((imm as u32) >> 2) & 0x7FFFF;
        0x9000_0000 | (immlo << 29) | (immhi << 5) | (rd & 0x1F)
    }

    fn encode_adr(rd: u32, pc: usize, target: usize) -> u32 {
        let imm = (target as i64) - (pc as i64);
        let immlo = (imm as u32) & 0x3;
        let immhi = ((imm as u32) >> 2) & 0x7FFFF;
        0x1000_0000 | (immlo << 29) | (immhi << 5) | (rd & 0x1F)
    }

    fn encode_add_imm12(rd: u32, rn: u32, imm12: u32) -> u32 {
        0x9100_0000 | ((imm12 & 0xFFF) << 10) | ((rn & 0x1F) << 5) | (rd & 0x1F)
    }

    fn encode_movz_w0(imm16: u32) -> u32 {
        0x5280_0000 | ((imm16 & 0xFFFF) << 5)
    }

    fn write_word(buf: &mut [u8], off: usize, word: u32) {
        buf[off..off + 4].copy_from_slice(&word.to_le_bytes());
    }

    #[test]
    fn table_length_and_spot_checks() {
        assert_eq!(NVN1_DEV_INFO.len(), 0x60);
        assert_eq!(device_get_integer_for(0, 55, 15), 55);
        assert_eq!(device_get_integer_for(1, 55, 15), 15);
        assert_eq!(device_get_integer_for(0, 53, 105), 53);
        assert_eq!(device_get_integer_for(1, 53, 105), 105);
        assert_eq!(device_get_integer_for(2, 53, 105), 14);
        assert_eq!(device_get_integer_for(3, 53, 105), 65536);
        assert_eq!(device_get_integer_for(0x1A, 55, 15), 131072);
        assert_eq!(device_get_integer_for(0x24, 55, 15), 1_048_576);
        assert_eq!(device_get_integer_for(0x2E, 55, 15), 1);
        assert_eq!(device_get_integer_for(0x30, 55, 15), 14);
        assert_eq!(device_get_integer_for(0x3E, 55, 15), 134_217_728);
        assert_eq!(device_get_integer_for(0x5A, 55, 15), 0);
        assert_eq!(device_get_integer_for(0x5F, 55, 15), 4096);
    }

    #[test]
    fn set_and_reset_api_version_updates_queries() {
        let _g = API_LOCK.lock().unwrap();
        reset_api_version();
        assert_eq!(device_get_integer(0), 55);
        assert_eq!(device_get_integer(1), 15);
        set_api_version(53, 105);
        assert_eq!(device_get_integer(0), 53);
        assert_eq!(device_get_integer(1), 105);
        assert_eq!(device_get_integer(2), 14);
        reset_api_version();
        assert_eq!(device_get_integer(0), 55);
        assert_eq!(device_get_integer(1), 15);
    }

    #[test]
    fn extra_and_out_of_range_pnames() {
        let _g = API_LOCK.lock().unwrap();
        reset_api_version();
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
        let _g = API_LOCK.lock().unwrap();
        reset_api_version();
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

    #[test]
    fn detects_ldrsw_switch_with_interleaved_mov_mk8d() {
        // Mirrors MK8D's sdk+0x2e00c8..0x2e0104: cmp w20, #97; adrp x9; mov w8, w20; add x9, x9, #472; ldrsw; add; mov w0, #53; br x8
        let mut text = vec![0u8; 0x100];
        let ro_off = 0x2000usize;
        let table_off = 0x1d8usize;
        let table_addr = ro_off + table_off;
        let mut ro = vec![0u8; 0x400];
        let case1 = 0x80usize;
        let rel = (case1 as i32) - (table_addr as i32);
        ro[table_off + 4..table_off + 8].copy_from_slice(&rel.to_le_bytes());

        write_word(&mut text, 0x28, 0x7101_869F); // cmp w20, #97
        write_word(&mut text, 0x30, encode_adrp(9, 0x30, ro_off));
        write_word(&mut text, 0x34, 0x2A14_03E8); // mov w8, w20
        write_word(&mut text, 0x38, encode_add_imm12(9, 9, table_off as u32));
        write_word(&mut text, 0x3C, 0xB8A8_7928); // ldrsw x8, [x9, x8, lsl #2]
        write_word(&mut text, 0x40, 0x8B09_0108); // add x8, x8, x9
        write_word(&mut text, 0x44, encode_movz_w0(53)); // mov w0, #53
        write_word(&mut text, 0x48, 0xD61F_0100); // br x8
        write_word(&mut text, case1, encode_movz_w0(105)); // mov w0, #105
        write_word(&mut text, case1 + 4, 0x17FF_FFFF); // b epilogue

        assert_eq!(detect_sdk_nvn_api(&text, &ro, ro_off), Some((53, 105)));
    }

    #[test]
    fn detects_ldrb_adr_switch_acnh() {
        // Mirrors ACNH's sdk+0x4c61f4..0x4c6234: cmp w20, #98; adrp x9; add x9; adr x10, cases; ldrb; add; mov w0, #55; br x10
        let mut text = vec![0u8; 0x100];
        let ro_off = 0x2000usize;
        let table_off = 0x100usize;
        let mut ro = vec![0u8; 0x200];
        let cases_addr = 0x54usize;
        ro[table_off + 1] = 5; // case1 at cases_addr + 5 * 4 = 0x68

        write_word(&mut text, 0x28, 0x7101_8A9F); // cmp w20, #98
        write_word(&mut text, 0x30, encode_adrp(9, 0x30, ro_off));
        write_word(&mut text, 0x34, encode_add_imm12(9, 9, table_off as u32));
        write_word(&mut text, 0x38, encode_adr(10, 0x38, cases_addr));
        write_word(&mut text, 0x3C, 0x3868_692B); // ldrb w11, [x9, x8]
        write_word(&mut text, 0x40, 0x8B0B_094A); // add x10, x10, x11, lsl #2
        write_word(&mut text, 0x44, encode_movz_w0(55)); // mov w0, #55
        write_word(&mut text, 0x48, 0xD61F_0140); // br x10
        write_word(&mut text, 0x68, encode_movz_w0(15)); // mov w0, #15
        write_word(&mut text, 0x6C, 0x17FF_FFFB); // b epilogue

        assert_eq!(detect_sdk_nvn_api(&text, &ro, ro_off), Some((55, 15)));
    }

    #[test]
    fn returns_none_when_no_switch_present() {
        let text = vec![0u8; 0x100];
        let ro = vec![0u8; 0x100];
        assert_eq!(detect_sdk_nvn_api(&text, &ro, 0x1000), None);
    }

    #[test]
    fn decode_imm_w0_handles_orr_bitmask() {
        assert_eq!(decode_imm_w0(0x3200_03E0), Some(1)); // orr w0, wzr, #1
        assert_eq!(decode_imm_w0(0x3200_07E0), Some(3)); // orr w0, wzr, #3
        assert_eq!(decode_imm_w0(encode_movz_w0(13)), Some(13));
    }
}
