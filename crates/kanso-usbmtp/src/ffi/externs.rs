use core::ffi::{c_char, c_int, c_void};

use super::*;

extern "C" {
        // libounce setsys
        pub fn setsysInitialize() -> ResultCode;
        pub fn setsysExit();
        pub fn setsysGetSerialNumber(out: *mut SetSysSerialNumber) -> ResultCode;

        // libounce kernel / threading / svc / events
        pub fn svcSendSyncRequest(session: Handle) -> ResultCode;
        pub fn svcCloseHandle(handle: Handle) -> ResultCode;

        pub fn threadCreate(
            t: *mut Thread,
            entry: extern "C" fn(*mut c_void),
            arg: *mut c_void,
            stack_mem: *mut c_void,
            stack_sz: usize,
            prio: i32,
            cpuid: i32,
        ) -> ResultCode;
        pub fn threadStart(t: *mut Thread) -> ResultCode;
        pub fn threadWaitForExit(t: *mut Thread) -> ResultCode;
        pub fn threadClose(t: *mut Thread) -> ResultCode;

        pub fn eventLoadRemote(ev: *mut Event, handle: Handle, autoclear: bool);
        pub fn eventWait(ev: *mut Event, timeout: u64) -> ResultCode;
        pub fn eventClear(ev: *mut Event) -> ResultCode;
        pub fn eventClose(ev: *mut Event);

        // libounce usb:ds
        pub fn usbDsInitialize() -> ResultCode;
        pub fn usbDsExit();
        pub fn usbDsGetServiceSession() -> *mut Service;
        pub fn usbDsGetStateChangeEvent() -> *mut Event;
        pub fn usbDsGetState(out: *mut UsbState) -> ResultCode;
        pub fn usbDsGetSpeed(out: *mut UsbDeviceSpeed) -> ResultCode;
        pub fn usbDsAddUsbStringDescriptor(out_index: *mut u8, string: *const c_char) -> ResultCode;
        pub fn usbDsAddUsbLanguageStringDescriptor(
            out_index: *mut u8,
            lang_ids: *const u16,
            num_langs: u16,
        ) -> ResultCode;
        pub fn usbDsSetUsbDeviceDescriptor(
            speed: UsbDeviceSpeed,
            descriptor: *mut UsbDeviceDescriptor,
        ) -> ResultCode;
        pub fn usbDsSetBinaryObjectStore(bos: *const c_void, bos_size: usize) -> ResultCode;
        pub fn usbDsEnable() -> ResultCode;
        pub fn usbDsEndpoint_Cancel(endpoint: *mut UsbDsEndpoint) -> ResultCode;
        pub fn usbDsEndpoint_PostBufferAsync(
            endpoint: *mut UsbDsEndpoint,
            buffer: *mut c_void,
            size: usize,
            urb_id: *mut u32,
        ) -> ResultCode;
        pub fn usbDsEndpoint_GetReportData(
            endpoint: *mut UsbDsEndpoint,
            out: *mut UsbDsReportData,
        ) -> ResultCode;
        pub fn usbDsParseReportData(
            reportdata: *mut UsbDsReportData,
            urb_id: u32,
            requested_size: *mut u32,
            transferred_size: *mut u32,
        ) -> ResultCode;

        // newlib / libsysbase POSIX & time
        pub fn __errno() -> *mut c_int;
        pub fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
        pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        pub fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
        pub fn close(fd: c_int) -> c_int;
        pub fn ftruncate(fd: c_int, length: i64) -> c_int;
        pub fn fsync(fd: c_int) -> c_int;
        pub fn stat(path: *const c_char, buf: *mut CStat) -> c_int;
        pub fn lstat(path: *const c_char, buf: *mut CStat) -> c_int;
        pub fn fstat(fd: c_int, buf: *mut CStat) -> c_int;
        pub fn statvfs(path: *const c_char, buf: *mut CStatVfs) -> c_int;
        pub fn opendir(name: *const c_char) -> *mut c_void;
        pub fn readdir(dirp: *mut c_void) -> *mut CDirent;
        pub fn closedir(dirp: *mut c_void) -> c_int;
        pub fn mkdir(path: *const c_char, mode: u32) -> c_int;
        pub fn rmdir(path: *const c_char) -> c_int;
        pub fn unlink(path: *const c_char) -> c_int;
        pub fn rename(old: *const c_char, new: *const c_char) -> c_int;
        pub fn localtime_r(timep: *const i64, result: *mut CTm) -> *mut CTm;
        pub fn gmtime_r(timep: *const i64, result: *mut CTm) -> *mut CTm;
    }
