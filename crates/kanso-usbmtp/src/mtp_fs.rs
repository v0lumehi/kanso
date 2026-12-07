//! Switch 2 `MtpFs` implementation over newlib/libsysbase POSIX `sdmc:/`.

use core::ffi::c_int;

use kanso_mtp::FsError;

use crate::ffi::{
    CTm, EACCES, EEXIST, EFBIG, EINVAL, EISDIR, ENAMETOOLONG, ENOENT, ENOSPC, ENOTDIR, ENOTEMPTY,
    EPERM, EROFS,
};

pub fn errno_to_fs_error(err: c_int) -> FsError {
    match err {
        EPERM | EACCES | EROFS => FsError::AccessDenied,
        ENOENT | ENOTDIR => FsError::NotFound,
        EEXIST => FsError::AlreadyExists,
        ENOSPC => FsError::NoSpace,
        EFBIG => FsError::FileTooLarge,
        ENOTEMPTY => FsError::NotEmpty,
        EINVAL | EISDIR | ENAMETOOLONG => FsError::InvalidInput,
        other => FsError::Io(other),
    }
}

pub fn utc_offset_from_tms(local: &CTm, utc: &CTm) -> i32 {
    let day_diff = if local.tm_year == utc.tm_year {
        local.tm_yday - utc.tm_yday
    } else if local.tm_year > utc.tm_year {
        1
    } else {
        -1
    };
    day_diff * 86_400
        + (local.tm_hour - utc.tm_hour) * 3_600
        + (local.tm_min - utc.tm_min) * 60
        + (local.tm_sec - utc.tm_sec)
}

#[cfg(target_os = "none")]
mod imp {
    use super::*;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::ffi::{c_char, c_void, CStr};

    use kanso_mtp::{DirEntry, MtpFs, OpenFlags, StatInfo, StatVfsInfo};

    use crate::ffi::{
        arm_get_system_tick, arm_ticks_to_ms, close, closedir, errno, fstat, fsync, ftruncate,
        gmtime_r, localtime_r, lseek, lstat, mkdir, open, opendir, read, readdir, rename, rmdir,
        stat, statvfs, unlink, write, CStat, CStatVfs, DT_DIR, DT_REG, O_CREAT, O_EXCL, O_RDONLY,
        O_WRONLY, SEEK_SET, S_IFDIR, S_IFMT, S_IFREG,
    };
    use crate::paths::{to_cstr, to_sd_path};

    pub struct SwitchMtpFile {
        fd: c_int,
    }

    impl Drop for SwitchMtpFile {
        fn drop(&mut self) {
            if self.fd >= 0 {
                unsafe {
                    let _ = close(self.fd);
                }
                self.fd = -1;
            }
        }
    }

    fn stat_to_info(st: &CStat) -> StatInfo {
        let fmt = st.st_mode & S_IFMT;
        let is_dir = fmt == S_IFDIR;
        let is_file = fmt == S_IFREG;
        StatInfo {
            is_dir,
            is_file,
            size: if is_file { st.st_size.max(0) as u64 } else { 0 },
            mtime_secs: st.st_mtim.tv_sec,
        }
    }

    pub struct SwitchMtpFs;

    impl MtpFs for SwitchMtpFs {
        type File = SwitchMtpFile;

        fn now_ms(&self) -> u64 {
            unsafe { arm_ticks_to_ms(arm_get_system_tick()) }
        }

        fn utc_offset_secs(&self, unix_secs: i64) -> i32 {
            let mut local_tm = CTm::default();
            let mut utc_tm = CTm::default();
            unsafe {
                if localtime_r(&unix_secs, &mut local_tm).is_null() {
                    return 0;
                }
                if gmtime_r(&unix_secs, &mut utc_tm).is_null() {
                    return 0;
                }
            }
            utc_offset_from_tms(&local_tm, &utc_tm)
        }

        fn statvfs(&self, path: &str) -> Result<StatVfsInfo, FsError> {
            let sd = to_cstr(&to_sd_path(path));
            let mut sv = CStatVfs::default();
            if unsafe { statvfs(sd.as_ptr() as *const c_char, &mut sv) } != 0 {
                return Err(errno_to_fs_error(unsafe { errno() }));
            }
            let frsize = if sv.f_frsize != 0 {
                sv.f_frsize
            } else {
                sv.f_bsize
            };
            Ok(StatVfsInfo {
                total_bytes: sv.f_blocks.saturating_mul(frsize),
                free_bytes: sv.f_bavail.saturating_mul(frsize),
            })
        }

        fn lstat(&self, path: &str) -> Result<StatInfo, FsError> {
            let sd = to_cstr(&to_sd_path(path));
            let mut st = CStat::default();
            if unsafe { lstat(sd.as_ptr() as *const c_char, &mut st) } != 0 {
                return Err(errno_to_fs_error(unsafe { errno() }));
            }
            Ok(stat_to_info(&st))
        }

        fn stat(&self, path: &str) -> Result<StatInfo, FsError> {
            let sd = to_cstr(&to_sd_path(path));
            let mut st = CStat::default();
            if unsafe { stat(sd.as_ptr() as *const c_char, &mut st) } != 0 {
                return Err(errno_to_fs_error(unsafe { errno() }));
            }
            Ok(stat_to_info(&st))
        }

        fn read_dir(&mut self, path: &str) -> Result<Vec<DirEntry>, FsError> {
            let sd = to_cstr(&to_sd_path(path));
            let d = unsafe { opendir(sd.as_ptr() as *const c_char) };
            if d.is_null() {
                return Err(errno_to_fs_error(unsafe { errno() }));
            }
            let mut out = Vec::new();
            unsafe {
                loop {
                    let ent = readdir(d);
                    if ent.is_null() {
                        break;
                    }
                    let Ok(name) = CStr::from_ptr((*ent).d_name.as_ptr() as *const c_char).to_str()
                    else {
                        continue;
                    };
                    if name == "." || name == ".." {
                        continue;
                    }
                    let (is_dir, is_file) = match (*ent).d_type {
                        DT_DIR => (true, false),
                        DT_REG => (false, true),
                        _ => (false, false),
                    };
                    out.push(DirEntry {
                        name: String::from(name),
                        is_dir,
                        is_file,
                    });
                }
                let _ = closedir(d);
            }
            Ok(out)
        }

        fn open(&mut self, path: &str, flags: OpenFlags) -> Result<Self::File, FsError> {
            let sd = to_cstr(&to_sd_path(path));
            let oflag = match flags {
                OpenFlags::ReadOnly => O_RDONLY,
                OpenFlags::WriteCreateExcl => O_WRONLY | O_CREAT | O_EXCL,
            };
            let fd = unsafe { open(sd.as_ptr() as *const c_char, oflag, 0o666u32) };
            if fd < 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(SwitchMtpFile { fd })
            }
        }

        fn read(&mut self, file: &mut Self::File, buf: &mut [u8]) -> Result<usize, FsError> {
            if buf.is_empty() {
                return Ok(0);
            }
            let n = unsafe { read(file.fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
            if n < 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(n as usize)
            }
        }

        fn write(&mut self, file: &mut Self::File, buf: &[u8]) -> Result<usize, FsError> {
            if buf.is_empty() {
                return Ok(0);
            }
            let n = unsafe { write(file.fd, buf.as_ptr() as *const c_void, buf.len()) };
            if n < 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(n as usize)
            }
        }

        fn seek(&mut self, file: &mut Self::File, offset: u64) -> Result<u64, FsError> {
            let off = i64::try_from(offset).map_err(|_| FsError::InvalidInput)?;
            let pos = unsafe { lseek(file.fd, off, SEEK_SET) };
            if pos < 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(pos as u64)
            }
        }

        fn file_size(&mut self, file: &mut Self::File) -> Result<u64, FsError> {
            let mut st = CStat::default();
            if unsafe { fstat(file.fd, &mut st) } != 0 {
                return Err(errno_to_fs_error(unsafe { errno() }));
            }
            Ok(st.st_size.max(0) as u64)
        }

        fn ftruncate(&mut self, file: &mut Self::File, len: u64) -> Result<(), FsError> {
            let l = i64::try_from(len).map_err(|_| FsError::InvalidInput)?;
            if unsafe { ftruncate(file.fd, l) } != 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(())
            }
        }

        fn fsync(&mut self, file: &mut Self::File) -> Result<(), FsError> {
            if unsafe { fsync(file.fd) } != 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(())
            }
        }

        fn close(&mut self, mut file: Self::File) -> Result<(), FsError> {
            let fd = file.fd;
            file.fd = -1;
            if fd < 0 {
                return Ok(());
            }
            if unsafe { close(fd) } != 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(())
            }
        }

        fn mkdir(&mut self, path: &str) -> Result<(), FsError> {
            let sd = to_cstr(&to_sd_path(path));
            if unsafe { mkdir(sd.as_ptr() as *const c_char, 0o777) } != 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(())
            }
        }

        fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
            let sd = to_cstr(&to_sd_path(path));
            if unsafe { rmdir(sd.as_ptr() as *const c_char) } != 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(())
            }
        }

        fn unlink(&mut self, path: &str) -> Result<(), FsError> {
            let sd = to_cstr(&to_sd_path(path));
            if unsafe { unlink(sd.as_ptr() as *const c_char) } != 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(())
            }
        }

        fn rename(&mut self, from: &str, to: &str) -> Result<(), FsError> {
            let f = to_cstr(&to_sd_path(from));
            let t = to_cstr(&to_sd_path(to));
            if unsafe { rename(f.as_ptr() as *const c_char, t.as_ptr() as *const c_char) } != 0 {
                Err(errno_to_fs_error(unsafe { errno() }))
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;
