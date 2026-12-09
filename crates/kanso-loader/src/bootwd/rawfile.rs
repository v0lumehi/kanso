//! A file on the SD card that the dense watchdog writes without any lock of the host runtime.
//!
//! The host's `write` goes through its file system device and then through a pool of fs sessions that a mutex
//! guards. A game thread that is stopped inside the host runtime can hold that mutex, or a session of the pool,
//! so the dense watchdog had to let such threads run while it wrote (Pokémon Brilliant Diamond, 2026-12-09:
//! the render thread ran free for the last milliseconds before the end, in every run).
//!
//! This file is opened once through the host (`fsFsOpenFile`, an object of the fs domain) and then gets a
//! session of its own: a copy of the domain session (CMIF control command 2, CloneCurrentObject) that only this
//! file uses. `fsFileWrite` on a `Service` with that session sends the request straight to the kernel: no
//! session pool, no mutex, nothing a stopped thread can hold.

use core::ffi::{c_char, c_void, CStr};

use kanso_svc::hipc::{first_answer_handle, read_u32_le};

use crate::ffi_switch::{arm_get_tls, svcCloseHandle, svcSendSyncRequest, Service};

const SFCI: u32 = 0x4943_4653;
const SFCO: u32 = 0x4F43_4653;
/// CMIF control command: a new session to the object of the session the request is sent on.
const CLONE_CURRENT_OBJECT: u32 = 2;
const OPEN_WRITE_APPEND: u32 = 2 | 4;
const WRITE_FLUSH: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FsHandle {
    s: Service,
}

#[cfg(target_os = "none")]
unsafe extern "C" {
    fn fsdevGetDeviceFileSystem(name: *const c_char) -> *mut FsHandle;
    fn fsFsDeleteFile(fs: *mut FsHandle, path: *const c_char) -> u32;
    fn fsFsCreateFile(fs: *mut FsHandle, path: *const c_char, size: i64, option: u32) -> u32;
    fn fsFsOpenFile(fs: *mut FsHandle, path: *const c_char, mode: u32, out: *mut FsHandle) -> u32;
    fn fsFileWrite(f: *mut FsHandle, off: i64, buf: *const c_void, size: u64, option: u32) -> u32;
    fn fsFileClose(f: *mut FsHandle);
}

#[cfg(not(target_os = "none"))]
#[allow(non_snake_case)]
mod host {
    use super::*;
    pub unsafe fn fsdevGetDeviceFileSystem(_name: *const c_char) -> *mut FsHandle {
        core::ptr::null_mut()
    }
    pub unsafe fn fsFsDeleteFile(_fs: *mut FsHandle, _path: *const c_char) -> u32 {
        1
    }
    pub unsafe fn fsFsCreateFile(_fs: *mut FsHandle, _path: *const c_char, _size: i64, _option: u32) -> u32 {
        1
    }
    pub unsafe fn fsFsOpenFile(_fs: *mut FsHandle, _path: *const c_char, _mode: u32, _out: *mut FsHandle) -> u32 {
        1
    }
    pub unsafe fn fsFileWrite(_f: *mut FsHandle, _off: i64, _buf: *const c_void, _size: u64, _option: u32) -> u32 {
        1
    }
    pub unsafe fn fsFileClose(_f: *mut FsHandle) {}
}
#[cfg(not(target_os = "none"))]
use host::*;

/// Writes the CMIF control request CloneCurrentObject into `msg` (the IPC message area), as the host's
/// `cmifMakeControlRequest(base, 2, 0)` does: type 5, eight data words, the `SFCI` header at the first
/// 16-byte boundary of the data.
pub(crate) fn clone_request(msg: &mut [u8; 0x40]) {
    msg.fill(0);
    let words: [(usize, u32); 6] = [(0, 5), (4, 8), (16, SFCI), (20, 0), (24, CLONE_CURRENT_OBJECT), (28, 0)];
    for (at, w) in words {
        msg[at..at + 4].copy_from_slice(&w.to_le_bytes());
    }
}

/// The handle of a CloneCurrentObject answer, when the answer says success.
pub(crate) fn cloned_handle(answer: &[u8]) -> Option<u32> {
    let h = first_answer_handle(answer);
    if h == 0 {
        return None;
    }
    let sfco = (0..answer.len().saturating_sub(12)).step_by(4).find(|&o| read_u32_le(answer, o) == Some(SFCO))?;
    (read_u32_le(answer, sfco + 8) == Some(0)).then_some(h)
}

/// The open file and its own session.
pub struct RawFile {
    /// The object of the fs domain, as the host opened it: closed through the host at the end.
    opened: FsHandle,
    /// The same object on a session of its own.
    own: FsHandle,
    off: u64,
}

impl RawFile {
    /// Makes `path` (from the root of the SD card, e.g. `/kanso/wd_dense.log`) an empty file and opens it.
    ///
    /// # Safety
    /// On a thread with the host runtime's thread variables in place, with nothing of the host stopped.
    pub unsafe fn create(path: &CStr) -> Result<RawFile, &'static str> {
        let fs = fsdevGetDeviceFileSystem(c"sdmc".as_ptr());
        if fs.is_null() {
            return Err("no sdmc device");
        }
        let _ = fsFsDeleteFile(fs, path.as_ptr());
        if fsFsCreateFile(fs, path.as_ptr(), 0, 0) != 0 {
            return Err("create failed");
        }
        let mut opened = FsHandle::default();
        if fsFsOpenFile(fs, path.as_ptr(), OPEN_WRITE_APPEND, &mut opened) != 0 {
            return Err("open failed");
        }
        let tls = arm_get_tls();
        if tls.is_null() {
            fsFileClose(&mut opened);
            return Err("no TLS");
        }
        let msg = &mut *(tls as *mut [u8; 0x40]);
        clone_request(msg);
        if svcSendSyncRequest(opened.s.session) != 0 {
            fsFileClose(&mut opened);
            return Err("clone request failed");
        }
        let answer = core::slice::from_raw_parts(tls as *const u8, 0x100);
        let Some(session) = cloned_handle(answer) else {
            fsFileClose(&mut opened);
            return Err("clone refused");
        };
        let own = FsHandle { s: Service { session, own_handle: 1, ..opened.s } };
        Ok(RawFile { opened, own, off: 0 })
    }

    /// Appends `bytes` and has the file system write them through to the card.
    ///
    /// # Safety
    /// One thread at a time.
    pub unsafe fn write(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let rc = fsFileWrite(&mut self.own, self.off as i64, bytes.as_ptr().cast(), bytes.len() as u64, WRITE_FLUSH);
        if rc == 0 {
            self.off += bytes.len() as u64;
        }
        rc == 0
    }

    /// Closes the own session, then the file.
    ///
    /// # Safety
    /// On a thread with the host runtime's thread variables in place, with nothing of the host stopped.
    pub unsafe fn close(mut self) {
        let _ = svcCloseHandle(self.own.s.session);
        fsFileClose(&mut self.opened);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clone_request_is_the_control_command_of_the_host_runtime() {
        let mut msg = [0xAAu8; 0x40];
        clone_request(&mut msg);
        let w = |o: usize| u32::from_le_bytes(msg[o..o + 4].try_into().unwrap());
        // HIPC header: type 5 (control), no buffers, eight data words, no special header.
        assert_eq!(w(0), 5);
        assert_eq!(w(4), 8);
        // Data: padding to 16, then SFCI, version 0, command 2, token 0.
        assert_eq!((w(8), w(12)), (0, 0));
        assert_eq!((w(16), w(20), w(24), w(28)), (SFCI, 0, 2, 0));
        assert!(msg[32..].iter().all(|&b| b == 0));
    }

    #[test]
    fn the_answer_gives_the_moved_handle_only_on_success() {
        // Header with a special header (bit 31 of word 1), one moved handle, then the data with SFCO.
        let mut a = [0u8; 0x40];
        a[0..4].copy_from_slice(&0u32.to_le_bytes());
        a[4..8].copy_from_slice(&((1u32 << 31) | 8).to_le_bytes());
        a[8..12].copy_from_slice(&(1u32 << 5).to_le_bytes());
        a[12..16].copy_from_slice(&0x0012_34a5u32.to_le_bytes());
        a[16..20].copy_from_slice(&SFCO.to_le_bytes());
        assert_eq!(cloned_handle(&a), Some(0x0012_34a5));
        a[24..28].copy_from_slice(&0xF601u32.to_le_bytes());
        assert_eq!(cloned_handle(&a), None);
        let mut none = a;
        none[8..12].copy_from_slice(&0u32.to_le_bytes());
        none[24..28].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(cloned_handle(&none), None);
    }
}
