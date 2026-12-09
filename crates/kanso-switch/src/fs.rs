//! Switch 2 `sdmc:/` filesystem backend implementing [`kanso_core::platform::PlatformFs`].

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Normalizes a path to Switch `sdmc:/...` format matching `platform_switch2_fs.c`.
pub fn to_sd_path(path: &str) -> String {
    if path.starts_with("sdmc:") {
        String::from(path)
    } else if path.starts_with('/') {
        format!("sdmc:{path}")
    } else {
        format!("sdmc:/{path}")
    }
}

pub fn to_cstr(s: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity(s.len() + 1);
    b.extend_from_slice(s.as_bytes());
    b.push(0);
    b
}

pub fn cstr_from_bytes(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("")
}

/// Total and free bytes from `statvfs` block counts. libnx reports 1-byte blocks for `sdmc:`.
pub fn space_from_blocks(frsize: u64, bsize: u64, blocks: u64, bavail: u64) -> kanso_core::platform::DiskSpace {
    let unit = if frsize != 0 { frsize } else { bsize.max(1) };
    kanso_core::platform::DiskSpace { total: blocks.saturating_mul(unit), free: bavail.saturating_mul(unit) }
}

/// User text for a failed `unlink` / `rmdir`. These errno values are the same in newlib and Linux.
pub fn errno_reason(code: i32) -> String {
    match code {
        1 | 13 => String::from("access denied"),
        2 => String::from("not found"),
        5 => String::from("SD card read/write error"),
        16 => String::from("in use by another program"),
        30 => String::from("SD card is read-only"),
        _ => format!("error {code}"),
    }
}

#[cfg(target_os = "none")]
mod imp {
    use super::*;
    use crate::ffi::{
        close, closedir, errno, fstat, lseek, mkdir, open, opendir, read, readdir, rename, rmdir, stat, statvfs,
        unlink, write, CStat, CStatVfs, DT_DIR, DT_LNK, DT_REG, EEXIST, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY, SEEK_END,
        SEEK_SET, S_IFDIR, S_IFMT,
    };
    use alloc::vec;
    use core::ffi::{c_char, c_void, CStr};
    use kanso_core::platform::DirEntry;

    unsafe fn stat_sd(sd_path_cstr: &[u8]) -> Option<CStat> {
        let mut st = CStat::default();
        if stat(sd_path_cstr.as_ptr() as *const c_char, &mut st) == 0 {
            Some(st)
        } else {
            None
        }
    }

    pub fn sd_exists(path: &str) -> bool {
        let sd = to_cstr(&to_sd_path(path));
        unsafe { stat_sd(&sd).is_some() }
    }

    pub fn sd_is_dir(path: &str) -> bool {
        let sd = to_cstr(&to_sd_path(path));
        unsafe { stat_sd(&sd).is_some_and(|st| (st.st_mode & S_IFMT) == S_IFDIR) }
    }

    pub fn sd_disk_space(path: &str) -> Option<kanso_core::platform::DiskSpace> {
        let sd = to_cstr(&to_sd_path(path));
        let mut sv = CStatVfs::default();
        if unsafe { statvfs(sd.as_ptr() as *const c_char, &mut sv) } != 0 {
            return None;
        }
        Some(space_from_blocks(sv.f_frsize, sv.f_bsize, sv.f_blocks, sv.f_bavail))
    }

    pub fn sd_read_dir(path: &str) -> Vec<DirEntry> {
        read_dir_impl(path, false)
    }

    /// Like `sd_read_dir`, but calls `stat` for each file to fill `size`.
    pub fn sd_read_dir_sized(path: &str) -> Vec<DirEntry> {
        read_dir_impl(path, true)
    }

    fn read_dir_impl(path: &str, with_sizes: bool) -> Vec<DirEntry> {
        let sd = to_sd_path(path);
        let sd_c = to_cstr(&sd);
        let mut out = Vec::new();
        unsafe {
            let d = opendir(sd_c.as_ptr() as *const c_char);
            if d.is_null() {
                return out;
            }
            loop {
                let ent = readdir(d);
                if ent.is_null() {
                    break;
                }
                let name_bytes = &(*ent).d_name;
                let Ok(name) = CStr::from_ptr(name_bytes.as_ptr() as *const c_char).to_str() else {
                    continue;
                };
                if name == "." || name == ".." {
                    continue;
                }
                let d_type = (*ent).d_type;
                if d_type == DT_DIR {
                    out.push(DirEntry { name: String::from(name), is_dir: true, size: 0 });
                } else if d_type == DT_REG || d_type == DT_LNK {
                    let size = if with_sizes {
                        let full_c = to_cstr(&format!("{sd}/{name}"));
                        stat_sd(&full_c).map_or(0, |st| st.st_size.max(0) as u64)
                    } else {
                        0
                    };
                    out.push(DirEntry { name: String::from(name), is_dir: false, size });
                } else {
                    let full = format!("{sd}/{name}");
                    let full_c = to_cstr(&full);
                    if let Some(st) = stat_sd(&full_c) {
                        out.push(DirEntry {
                            name: String::from(name),
                            is_dir: (st.st_mode & S_IFMT) == S_IFDIR,
                            size: st.st_size.max(0) as u64,
                        });
                    }
                }
            }
            closedir(d);
        }
        out
    }

    pub fn sd_read_file(path: &str) -> Option<Vec<u8>> {
        let sd = to_cstr(&to_sd_path(path));
        unsafe {
            let fd = open(sd.as_ptr() as *const c_char, O_RDONLY);
            if fd < 0 {
                return None;
            }
            let mut st = CStat::default();
            let sz = if fstat(fd, &mut st) == 0 && st.st_size >= 0 {
                st.st_size as usize
            } else {
                let end = lseek(fd, 0, SEEK_END);
                if end < 0 {
                    close(fd);
                    return None;
                }
                if lseek(fd, 0, SEEK_SET) < 0 {
                    close(fd);
                    return None;
                }
                end as usize
            };
            let mut buf = vec![0u8; sz];
            let mut got = 0usize;
            while got < sz {
                let n = read(fd, buf[got..].as_mut_ptr() as *mut c_void, sz - got);
                if n <= 0 {
                    break;
                }
                got += n as usize;
            }
            close(fd);
            buf.truncate(got);
            Some(buf)
        }
    }

    pub fn sd_read_range(path: &str, offset: u64, len: usize) -> Option<Vec<u8>> {
        if len == 0 {
            return None;
        }
        let sd = to_cstr(&to_sd_path(path));
        unsafe {
            let fd = open(sd.as_ptr() as *const c_char, O_RDONLY);
            if fd < 0 {
                return None;
            }
            if lseek(fd, offset as i64, SEEK_SET) < 0 {
                close(fd);
                return None;
            }
            let mut buf = vec![0u8; len];
            let mut got = 0usize;
            while got < len {
                let n = read(fd, buf[got..].as_mut_ptr() as *mut c_void, len - got);
                if n <= 0 {
                    break;
                }
                got += n as usize;
            }
            close(fd);
            if got == 0 {
                return None;
            }
            buf.truncate(got);
            Some(buf)
        }
    }

    pub fn sd_write_file(path: &str, data: &[u8]) -> bool {
        let sd = to_cstr(&to_sd_path(path));
        unsafe {
            let fd = open(sd.as_ptr() as *const c_char, O_WRONLY | O_CREAT | O_TRUNC, 0o666u32);
            if fd < 0 {
                return false;
            }
            let mut wrote = 0usize;
            while wrote < data.len() {
                let n = write(fd, data[wrote..].as_ptr() as *const c_void, data.len() - wrote);
                if n <= 0 {
                    break;
                }
                wrote += n as usize;
            }
            let ok = close(fd) == 0;
            wrote == data.len() && ok
        }
    }

    pub fn sd_create_dir_all(path: &str) -> bool {
        let sd = to_sd_path(path);
        if sd.is_empty() {
            return false;
        }
        let mut buf = to_cstr(&sd);
        if buf.len() <= 7 {
            let rc = unsafe { mkdir(buf.as_ptr() as *const c_char, 0o777) };
            return rc == 0 || unsafe { errno() } == EEXIST || sd_is_dir(path);
        }
        // Skip "sdmc:/" (6 bytes)
        for idx in 6..(buf.len() - 1) {
            if buf[idx] == b'/' {
                buf[idx] = 0;
                unsafe {
                    let _ = mkdir(buf.as_ptr() as *const c_char, 0o777);
                }
                buf[idx] = b'/';
            }
        }
        let rc = unsafe { mkdir(buf.as_ptr() as *const c_char, 0o777) };
        rc == 0 || unsafe { errno() } == EEXIST || sd_is_dir(path)
    }

    pub fn sd_remove_file(path: &str) -> bool {
        let sd = to_cstr(&to_sd_path(path));
        unsafe { unlink(sd.as_ptr() as *const c_char) == 0 }
    }

    unsafe fn remove_dir_recursive_sd(sd_path: &str) -> bool {
        let sd_c = to_cstr(sd_path);
        let d = opendir(sd_c.as_ptr() as *const c_char);
        if d.is_null() {
            return unlink(sd_c.as_ptr() as *const c_char) == 0;
        }
        loop {
            let ent = readdir(d);
            if ent.is_null() {
                break;
            }
            let Ok(name) = CStr::from_ptr((*ent).d_name.as_ptr() as *const c_char).to_str() else {
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            let child = format!("{sd_path}/{name}");
            let child_c = to_cstr(&child);
            if stat_sd(&child_c).is_some_and(|st| (st.st_mode & S_IFMT) == S_IFDIR) {
                let _ = remove_dir_recursive_sd(&child);
            } else {
                let _ = unlink(child_c.as_ptr() as *const c_char);
            }
        }
        closedir(d);
        rmdir(sd_c.as_ptr() as *const c_char) == 0
    }

    pub fn sd_remove_dir_all(path: &str) -> bool {
        let sd = to_sd_path(path);
        unsafe { remove_dir_recursive_sd(&sd) }
    }

    /// Removes one file and returns the reason when it fails.
    pub fn sd_delete_file(path: &str) -> Result<(), String> {
        let sd = to_cstr(&to_sd_path(path));
        unsafe {
            if unlink(sd.as_ptr() as *const c_char) == 0 {
                Ok(())
            } else {
                Err(errno_reason(errno()))
            }
        }
    }

    /// Removes one empty folder and returns the reason when it fails.
    pub fn sd_delete_empty_dir(path: &str) -> Result<(), String> {
        if !sd_read_dir(path).is_empty() {
            return Err(String::from("folder is not empty"));
        }
        let sd = to_cstr(&to_sd_path(path));
        unsafe {
            if rmdir(sd.as_ptr() as *const c_char) == 0 {
                Ok(())
            } else {
                Err(errno_reason(errno()))
            }
        }
    }

    pub fn sd_rename(from: &str, to: &str) -> bool {
        let f = to_cstr(&to_sd_path(from));
        let t = to_cstr(&to_sd_path(to));
        unsafe { rename(f.as_ptr() as *const c_char, t.as_ptr() as *const c_char) == 0 }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;

#[cfg(target_os = "none")]
pub struct SwitchFs;

#[cfg(target_os = "none")]
impl kanso_core::platform::PlatformFs for SwitchFs {
    fn exists(&self, path: &str) -> bool {
        sd_exists(path)
    }

    fn is_dir(&self, path: &str) -> bool {
        sd_is_dir(path)
    }

    fn read_dir(&self, path: &str) -> Vec<kanso_core::platform::DirEntry> {
        sd_read_dir(path)
    }

    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        sd_read_file(path)
    }

    fn read_range(&self, path: &str, offset: u64, len: usize) -> Option<Vec<u8>> {
        sd_read_range(path, offset, len)
    }

    fn write_file(&self, path: &str, data: &[u8]) -> bool {
        sd_write_file(path, data)
    }

    fn create_dir_all(&self, path: &str) -> bool {
        sd_create_dir_all(path)
    }

    fn remove_file(&self, path: &str) -> bool {
        sd_remove_file(path)
    }

    fn remove_dir_all(&self, path: &str) -> bool {
        sd_remove_dir_all(path)
    }

    fn rename(&self, from: &str, to: &str) -> bool {
        sd_rename(from, to)
    }

    fn read_dir_sized(&self, path: &str) -> Vec<kanso_core::platform::DirEntry> {
        sd_read_dir_sized(path)
    }

    fn delete_file(&self, path: &str) -> Result<(), String> {
        sd_delete_file(path)
    }

    fn disk_space(&self, path: &str) -> Option<kanso_core::platform::DiskSpace> {
        sd_disk_space(path)
    }

    fn delete_empty_dir(&self, path: &str) -> Result<(), String> {
        sd_delete_empty_dir(path)
    }
}

#[cfg(test)]
mod tests {
    use super::{errno_reason, space_from_blocks};
    use kanso_core::platform::DiskSpace;

    #[test]
    fn space_from_blocks_uses_the_fragment_size_then_the_block_size() {
        // libnx: 1-byte blocks, counts are bytes.
        assert_eq!(space_from_blocks(1, 1, 1000, 400), DiskSpace { total: 1000, free: 400 });
        // f_frsize 0 falls back to f_bsize.
        assert_eq!(space_from_blocks(0, 4096, 10, 3), DiskSpace { total: 40960, free: 12288 });
        // Both 0 does not zero the result.
        assert_eq!(space_from_blocks(0, 0, 10, 3), DiskSpace { total: 10, free: 3 });
        // No overflow.
        assert_eq!(space_from_blocks(u64::MAX, 1, 2, 1).total, u64::MAX);
    }

    #[test]
    fn errno_reason_names_common_failures() {
        assert_eq!(errno_reason(16), "in use by another program");
        assert_eq!(errno_reason(13), "access denied");
        assert_eq!(errno_reason(2), "not found");
        assert_eq!(errno_reason(99), "error 99");
    }
}
