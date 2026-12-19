//! SystemData archives: `nn::fs::MountSystemData(name, data_id)` mounts a built-in system data RomFS archive
//! (e.g. `MiiResource:` = `0x0100000000000809`) through libnx `romfsMountFromDataArchive` onto a private devoptab
//! name (`ksd0:`..`ksd7:`) and exposes it inside Kanso's VFS so `shim_fs_OpenFile` / `shim_fs_GetEntryType` /
//! `shim_fs_OpenDirectory` can read it.

use core::ffi::CStr;
use core::fmt::Write as _;

use crate::ffi_switch::{
    r_succeeded, romfsMountFromDataArchive, romfsUnmount, RES_FS_INVALID_ARG, RES_FS_NOT_FOUND, RES_OK,
};
use crate::prof::{SpinLock, StackBuf};
use crate::shims::core::log_rust_locked;

/// `NcmStorageId_BuiltInSystem` from libnx `ncm_types.h`.
pub const NCM_STORAGE_ID_BUILT_IN_SYSTEM: u32 = 3;

/// Maximum number of simultaneously mounted SystemData archives.
pub const MAX_MOUNTS: usize = 8;
const NAME_CAP: usize = 32;

const DEV_NAMES: [&CStr; MAX_MOUNTS] = [c"ksd0", c"ksd1", c"ksd2", c"ksd3", c"ksd4", c"ksd5", c"ksd6", c"ksd7"];

#[derive(Clone, Copy)]
struct SysDataMount {
    name: [u8; NAME_CAP],
    name_len: usize,
    data_id: u64,
}

impl SysDataMount {
    fn named(&self, name: &[u8]) -> bool {
        name.eq_ignore_ascii_case(&self.name[..self.name_len])
    }
}

static MOUNTS: SpinLock<[Option<SysDataMount>; MAX_MOUNTS]> =
    SpinLock::new_ranked([const { None }; MAX_MOUNTS], "SYSDATA_MOUNTS", 35);

fn mount_name(name: &[u8]) -> &[u8] {
    let end = name.iter().position(|&b| b == b':' || b == 0).unwrap_or(name.len());
    &name[..end]
}

fn fmt_name(name: &[u8]) -> &str {
    core::str::from_utf8(name).unwrap_or("?")
}

/// Mounts SystemData archive `data_id` as `name`.
///
/// # Safety
/// Caller must hold `KansoTlsGuard` (libnx `romfsMountFromDataArchive` / `romfsUnmount` and log line).
pub unsafe fn mount_locked(name: &[u8], data_id: u64) -> u32 {
    let name = mount_name(name);
    if name.is_empty() || name.len() > NAME_CAP {
        return RES_FS_INVALID_ARG;
    }
    let (slot_idx, replacing) = {
        let mut m = MOUNTS.lock();
        if let Some(i) = m.iter().position(|s| s.as_ref().is_some_and(|s| s.named(name))) {
            m[i] = None;
            (Some(i), true)
        } else {
            (m.iter().position(Option::is_none), false)
        }
    };
    let Some(i) = slot_idx else {
        log_rust_locked(format_args!(
            "nn::fs::MountSystemData({}, 0x{data_id:016x}): all {MAX_MOUNTS} slots used",
            fmt_name(name)
        ));
        return RES_FS_NOT_FOUND;
    };
    if replacing {
        let _ = romfsUnmount(DEV_NAMES[i].as_ptr());
    }
    let rc = romfsMountFromDataArchive(data_id, NCM_STORAGE_ID_BUILT_IN_SYSTEM, DEV_NAMES[i].as_ptr());
    if r_succeeded(rc) {
        let mut entry = SysDataMount { name: [0u8; NAME_CAP], name_len: name.len(), data_id };
        entry.name[..name.len()].copy_from_slice(name);
        MOUNTS.lock()[i] = Some(entry);
        log_rust_locked(format_args!("nn::fs::MountSystemData({}, 0x{data_id:016x}) -> ksd{i}:", fmt_name(name)));
        RES_OK
    } else {
        log_rust_locked(format_args!(
            "nn::fs::MountSystemData({}, 0x{data_id:016x}) failed rc=0x{rc:x}",
            fmt_name(name)
        ));
        rc
    }
}

/// Unmounts `name` if it is a mounted SystemData archive.
///
/// # Safety
/// Caller must hold `KansoTlsGuard` (libnx `romfsUnmount`).
pub unsafe fn unmount_locked(name: &[u8]) -> bool {
    let name = mount_name(name);
    let idx = {
        let mut m = MOUNTS.lock();
        let found = m.iter().position(|s| s.as_ref().is_some_and(|s| s.named(name)));
        if let Some(i) = found {
            m[i] = None;
        }
        found
    };
    if let Some(i) = idx {
        let _ = romfsUnmount(DEV_NAMES[i].as_ptr());
        true
    } else {
        false
    }
}

/// Unmounts all SystemData archives.
///
/// # Safety
/// Caller must hold `KansoTlsGuard` (libnx `romfsUnmount`).
pub unsafe fn unmount_all_locked() {
    let mut active = [false; MAX_MOUNTS];
    {
        let mut m = MOUNTS.lock();
        for (i, slot) in m.iter_mut().enumerate() {
            if slot.take().is_some() {
                active[i] = true;
            }
        }
    }
    for (i, was_active) in active.into_iter().enumerate() {
        if was_active {
            let _ = romfsUnmount(DEV_NAMES[i].as_ptr());
        }
    }
}

/// Whether `mount` is a mounted SystemData archive.
pub fn is_mount(mount: &[u8]) -> bool {
    let name = mount_name(mount);
    MOUNTS.lock().iter().flatten().any(|s| s.named(name))
}

/// Formats `ksd{slot}:/{rel}\0` into `out`, stripping leading slashes/backslashes from `rel`.
/// Returns the byte length without the NUL terminator.
pub fn format_dev_path(slot: usize, rel: &[u8], out: &mut [u8]) -> Option<usize> {
    if slot >= MAX_MOUNTS {
        return None;
    }
    let mut r = rel;
    while let Some(&b'/' | &b'\\') = r.first() {
        r = &r[1..];
    }
    let rel_s = core::str::from_utf8(r).ok()?;
    let mut sb = StackBuf::<768>::new();
    write!(sb, "ksd{slot}:/{rel_s}").ok()?;
    let n = sb.len;
    if n + 1 > out.len() {
        return None;
    }
    out[..n].copy_from_slice(&sb.buf[..n]);
    out[n] = 0;
    Some(n)
}

/// Resolves a VFS `(mount, rel)` pair to a NUL-terminated devoptab path `ksd{slot}:/{rel}\0`.
pub fn resolve_path(mount: &[u8], rel: &[u8], out: &mut [u8]) -> Option<usize> {
    let name = mount_name(mount);
    let slot = MOUNTS.lock().iter().position(|s| s.as_ref().is_some_and(|s| s.named(name)))?;
    format_dev_path(slot, rel, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_dev_path_handles_root_slashes_subdirs_and_small_buffers() {
        let mut buf = [0u8; 64];

        let n = format_dev_path(0, b"", &mut buf).unwrap();
        assert_eq!(&buf[..n], b"ksd0:/");
        assert_eq!(buf[n], 0);

        let n = format_dev_path(2, b"///\\ShapeMid.dat", &mut buf).unwrap();
        assert_eq!(&buf[..n], b"ksd2:/ShapeMid.dat");
        assert_eq!(buf[n], 0);

        let n = format_dev_path(7, b"/a/b/c.bin", &mut buf).unwrap();
        assert_eq!(&buf[..n], b"ksd7:/a/b/c.bin");
        assert_eq!(buf[n], 0);

        assert!(format_dev_path(MAX_MOUNTS, b"x", &mut buf).is_none());

        let mut tiny = [0u8; 6];
        assert!(format_dev_path(0, b"", &mut tiny).is_none());
    }

    #[test]
    fn host_mount_unmount_and_lookup_are_safe() {
        unsafe {
            assert_eq!(mount_locked(b"", 0x0100_0000_0000_0809), RES_FS_INVALID_ARG);
            assert_eq!(mount_locked(b"MiiResource:", 0x0100_0000_0000_0809), RES_FS_NOT_FOUND);
            assert!(!is_mount(b"MiiResource"));
            assert!(!unmount_locked(b"MiiResource"));
            unmount_all_locked();

            // Simulate a mounted slot to exercise case-insensitive lookup, resolution, and unmount.
            let mut entry = SysDataMount { name: [0u8; NAME_CAP], name_len: 11, data_id: 0x0100_0000_0000_0809 };
            entry.name[..11].copy_from_slice(b"MiiResource");
            MOUNTS.lock()[0] = Some(entry);
            assert!(is_mount(b"miiresource"));
            let mut out = [0u8; 64];
            let n = resolve_path(b"MiiResource:", b"/ShapeMid.dat", &mut out).unwrap();
            assert_eq!(&out[..n], b"ksd0:/ShapeMid.dat");
            assert!(unmount_locked(b"MIIRESOURCE:"));
            assert!(!is_mount(b"MiiResource"));
        }
    }
}
