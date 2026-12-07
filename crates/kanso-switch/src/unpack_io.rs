//! Switch 2 `UnpackFs` (newlib POSIX `sdmc:/`) and `ZstdCodec` (`libzstd` C FFI)
//! implementations for [`kanso_unpack`].

#[cfg(target_os = "none")]
mod imp {
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::ffi::{c_char, c_int, c_void, CStr};

    use kanso_unpack::{
        DirEntry, OpenMode, UnpackError, UnpackFile, UnpackFs, ZstdCodec, ZstdDStream,
    };

    use crate::ffi::{
        close, errno, fstat, fsync, lseek, open, read, stat, unlink, write, CStat, ZstdInBuffer,
        ZstdOutBuffer, ZSTD_createDStream, ZSTD_decompress, ZSTD_decompressStream,
        ZSTD_freeDStream, ZSTD_getErrorName, ZSTD_initDStream, ZSTD_isError, ENOENT, O_CREAT,
        O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY, SEEK_CUR, SEEK_END, SEEK_SET,
    };
    use crate::fs::{
        sd_create_dir_all, sd_exists, sd_read_dir, sd_remove_dir_all, to_cstr, to_sd_path,
    };

    pub struct SwitchUnpackFile {
        fd: c_int,
    }

    impl Drop for SwitchUnpackFile {
        fn drop(&mut self) {
            if self.fd >= 0 {
                unsafe {
                    let _ = close(self.fd);
                }
                self.fd = -1;
            }
        }
    }

    impl UnpackFile for SwitchUnpackFile {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize, UnpackError> {
            if self.fd < 0 {
                return Err(UnpackError::Io(String::from("File closed")));
            }
            if buf.is_empty() {
                return Ok(0);
            }
            let n = unsafe { read(self.fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
            if n < 0 {
                let err = unsafe { errno() };
                Err(UnpackError::Io(format!("read failed (errno={err})")))
            } else {
                Ok(n as usize)
            }
        }

        fn write(&mut self, buf: &[u8]) -> Result<usize, UnpackError> {
            if self.fd < 0 {
                return Err(UnpackError::Io(String::from("File closed")));
            }
            if buf.is_empty() {
                return Ok(0);
            }
            let n = unsafe { write(self.fd, buf.as_ptr() as *const c_void, buf.len()) };
            if n < 0 {
                let err = unsafe { errno() };
                Err(UnpackError::Io(format!("write failed (errno={err})")))
            } else {
                Ok(n as usize)
            }
        }

        fn seek(&mut self, pos: u64) -> Result<(), UnpackError> {
            if self.fd < 0 {
                return Err(UnpackError::Io(String::from("File closed")));
            }
            let off = i64::try_from(pos).map_err(|_| UnpackError::Overflow("seek offset"))?;
            let rc = unsafe { lseek(self.fd, off, SEEK_SET) };
            if rc < 0 {
                let err = unsafe { errno() };
                Err(UnpackError::Io(format!("lseek failed (errno={err})")))
            } else {
                Ok(())
            }
        }

        fn size(&mut self) -> Result<u64, UnpackError> {
            if self.fd < 0 {
                return Err(UnpackError::Io(String::from("File closed")));
            }
            unsafe {
                let mut st = CStat::default();
                if fstat(self.fd, &mut st) == 0 && st.st_size >= 0 {
                    return Ok(st.st_size as u64);
                }
                let cur = lseek(self.fd, 0, SEEK_CUR);
                if cur < 0 {
                    return Err(UnpackError::Io(format!(
                        "lseek(SEEK_CUR) failed (errno={})",
                        errno()
                    )));
                }
                let end = lseek(self.fd, 0, SEEK_END);
                let _ = lseek(self.fd, cur, SEEK_SET);
                if end < 0 {
                    return Err(UnpackError::Io(format!(
                        "lseek(SEEK_END) failed (errno={})",
                        errno()
                    )));
                }
                Ok(end as u64)
            }
        }

        fn flush(&mut self) -> Result<(), UnpackError> {
            if self.fd < 0 {
                return Err(UnpackError::Io(String::from("File closed")));
            }
            let _ = unsafe { fsync(self.fd) };
            Ok(())
        }
    }

    pub struct SwitchUnpackFs;

    impl UnpackFs for SwitchUnpackFs {
        type File = SwitchUnpackFile;

        fn open(&self, path: &str, mode: OpenMode) -> Result<Self::File, UnpackError> {
            let sd = to_cstr(&to_sd_path(path));
            let flags = match mode {
                OpenMode::Read => O_RDONLY,
                OpenMode::WriteTruncate => O_WRONLY | O_CREAT | O_TRUNC,
                OpenMode::ReadWriteCreate => O_RDWR | O_CREAT,
            };
            let fd = unsafe { open(sd.as_ptr() as *const c_char, flags, 0o666u32) };
            if fd < 0 {
                let err = unsafe { errno() };
                Err(UnpackError::Io(format!(
                    "Failed to open {}: errno={err}",
                    to_sd_path(path)
                )))
            } else {
                Ok(SwitchUnpackFile { fd })
            }
        }

        fn exists(&self, path: &str) -> bool {
            let sd = to_cstr(&to_sd_path(path));
            let mut st = CStat::default();
            unsafe { stat(sd.as_ptr() as *const c_char, &mut st) == 0 || sd_exists(path) }
        }

        fn create_dir_all(&self, path: &str) -> Result<(), UnpackError> {
            if sd_create_dir_all(path) {
                Ok(())
            } else {
                Err(UnpackError::Io(format!(
                    "Failed to create directory {}",
                    to_sd_path(path)
                )))
            }
        }

        fn remove_file(&self, path: &str) -> Result<(), UnpackError> {
            let sd = to_cstr(&to_sd_path(path));
            let rc = unsafe { unlink(sd.as_ptr() as *const c_char) };
            if rc == 0 || unsafe { errno() } == ENOENT {
                Ok(())
            } else {
                Err(UnpackError::Io(format!(
                    "unlink {} failed (errno={})",
                    to_sd_path(path),
                    unsafe { errno() }
                )))
            }
        }

        fn remove_dir_all(&self, path: &str) -> Result<(), UnpackError> {
            let _ = sd_remove_dir_all(path);
            Ok(())
        }

        fn read_dir(&self, path: &str) -> Result<Vec<DirEntry>, UnpackError> {
            let entries = sd_read_dir(path)
                .into_iter()
                .map(|e| DirEntry {
                    name: e.name,
                    is_dir: e.is_dir,
                    size: e.size,
                })
                .collect();
            Ok(entries)
        }
    }

    unsafe fn zstd_error_str(code: usize) -> String {
        let ptr = ZSTD_getErrorName(code);
        if ptr.is_null() {
            return format!("Zstd error {code}");
        }
        String::from(CStr::from_ptr(ptr).to_str().unwrap_or("Zstd error"))
    }

    pub struct SwitchZstdDStream {
        ptr: *mut c_void,
    }

    impl Drop for SwitchZstdDStream {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe {
                    let _ = ZSTD_freeDStream(self.ptr);
                }
                self.ptr = core::ptr::null_mut();
            }
        }
    }

    impl ZstdDStream for SwitchZstdDStream {
        fn reset(&mut self) -> Result<(), UnpackError> {
            if self.ptr.is_null() {
                return Err(UnpackError::Zstd(String::from("Null ZSTD_DStream")));
            }
            let rc = unsafe { ZSTD_initDStream(self.ptr) };
            if unsafe { ZSTD_isError(rc) } != 0 {
                return Err(UnpackError::Zstd(unsafe { zstd_error_str(rc) }));
            }
            Ok(())
        }

        fn decompress_step(
            &mut self,
            input: &[u8],
            in_pos: &mut usize,
            output: &mut [u8],
            out_pos: &mut usize,
        ) -> Result<bool, UnpackError> {
            if self.ptr.is_null() {
                return Err(UnpackError::Zstd(String::from("Null ZSTD_DStream")));
            }
            let mut in_buf = ZstdInBuffer {
                src: input.as_ptr() as *const c_void,
                size: input.len(),
                pos: *in_pos,
            };
            let mut out_buf = ZstdOutBuffer {
                dst: output.as_mut_ptr() as *mut c_void,
                size: output.len(),
                pos: *out_pos,
            };
            let rc = unsafe { ZSTD_decompressStream(self.ptr, &mut out_buf, &mut in_buf) };
            *in_pos = in_buf.pos;
            *out_pos = out_buf.pos;
            if unsafe { ZSTD_isError(rc) } != 0 {
                return Err(UnpackError::Zstd(unsafe { zstd_error_str(rc) }));
            }
            Ok(rc == 0)
        }
    }

    pub struct SwitchZstdCodec;

    impl ZstdCodec for SwitchZstdCodec {
        type Stream = SwitchZstdDStream;

        fn decompress_into(&self, src: &[u8], dst: &mut [u8]) -> Result<usize, UnpackError> {
            let rc = unsafe {
                ZSTD_decompress(
                    dst.as_mut_ptr() as *mut c_void,
                    dst.len(),
                    src.as_ptr() as *const c_void,
                    src.len(),
                )
            };
            if unsafe { ZSTD_isError(rc) } != 0 {
                return Err(UnpackError::Zstd(unsafe { zstd_error_str(rc) }));
            }
            Ok(rc)
        }

        fn create_dstream(&self) -> Result<Self::Stream, UnpackError> {
            let ptr = unsafe { ZSTD_createDStream() };
            if ptr.is_null() {
                return Err(UnpackError::Zstd(String::from(
                    "ZSTD_createDStream returned null",
                )));
            }
            let rc = unsafe { ZSTD_initDStream(ptr) };
            if unsafe { ZSTD_isError(rc) } != 0 {
                let err = unsafe { zstd_error_str(rc) };
                unsafe {
                    let _ = ZSTD_freeDStream(ptr);
                }
                return Err(UnpackError::Zstd(err));
            }
            Ok(SwitchZstdDStream { ptr })
        }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;
