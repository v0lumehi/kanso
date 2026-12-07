//! Minimal `libounce` / newlib FFI surface for the `usb:ds` MTP server
//! (`aarch64-none-elf`). Declarations are copied verbatim from
//! `kanso-switch/src/ffi` so duplicate `extern "C"` items keep identical signatures.

#![allow(dead_code, non_camel_case_types, non_upper_case_globals)]

use core::ffi::{c_int, c_void};

pub type ResultCode = u32;
pub type Handle = u32;
pub type UsbDeviceSpeed = u32;
pub type UsbState = u32;

pub const INVALID_HANDLE: Handle = 0;

pub const MODULE_LIBNX: u32 = 345;
pub const LIBNX_ERROR_INVALID_CMIF_OUT_HEADER: u32 = 47;

pub const fn r_succeeded(rc: ResultCode) -> bool {
    rc == 0
}

pub const fn r_failed(rc: ResultCode) -> bool {
    rc != 0
}

pub const fn r_module(rc: ResultCode) -> u32 {
    rc & 0x1FF
}

pub const fn r_description(rc: ResultCode) -> u32 {
    (rc >> 9) & 0x1FFF
}

pub const fn makeresult(module: u32, desc: u32) -> ResultCode {
    (module & 0x1FF) | ((desc & 0x1FFF) << 9)
}

// --- USB / usb:ds constants ---

pub const USB_DT_DEVICE: u8 = 0x01;
pub const USB_DT_INTERFACE: u8 = 0x04;
pub const USB_DT_ENDPOINT: u8 = 0x05;
pub const USB_DT_BOS: u8 = 0x0F;
pub const USB_DT_DEVICE_CAPABILITY: u8 = 0x10;
pub const USB_DT_SS_ENDPOINT_COMPANION: u8 = 0x30;

pub const USB_DT_DEVICE_SIZE: u8 = 18;
pub const USB_DT_INTERFACE_SIZE: u8 = 9;
pub const USB_DT_ENDPOINT_SIZE: u8 = 7;
pub const USB_DT_SS_ENDPOINT_COMPANION_SIZE: u8 = 6;

pub const USB_ENDPOINT_OUT: u8 = 0x00;
pub const USB_ENDPOINT_IN: u8 = 0x80;
pub const USB_TRANSFER_TYPE_BULK: u8 = 0x02;
pub const USB_TRANSFER_TYPE_INTERRUPT: u8 = 0x03;

pub const USB_DEVICE_SPEED_FULL: UsbDeviceSpeed = 2;
pub const USB_DEVICE_SPEED_HIGH: UsbDeviceSpeed = 3;
pub const USB_DEVICE_SPEED_SUPER: UsbDeviceSpeed = 4;

pub const USB_STATE_CONFIGURED: UsbState = 5;

// --- newlib aarch64-none-elf constants ---

pub const O_RDONLY: c_int = 0;
pub const O_WRONLY: c_int = 1;
pub const O_CREAT: c_int = 0x200;
pub const O_EXCL: c_int = 0x800;

pub const SEEK_SET: c_int = 0;

pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;

pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;

pub const EPERM: c_int = 1;
pub const ENOENT: c_int = 2;
pub const EACCES: c_int = 13;
pub const EEXIST: c_int = 17;
pub const ENOTDIR: c_int = 20;
pub const EISDIR: c_int = 21;
pub const EINVAL: c_int = 22;
pub const EFBIG: c_int = 27;
pub const ENOSPC: c_int = 28;
pub const EROFS: c_int = 30;
pub const ENOTEMPTY: c_int = 90;
pub const ENAMETOOLONG: c_int = 91;

// --- libounce structs ---

#[repr(C)]
pub struct Thread {
    pub handle: Handle,
    pub owns_stack_mem: bool,
    pub stack_mem: *mut c_void,
    pub stack_mirror: *mut c_void,
    pub stack_sz: usize,
    pub tls_array: *mut *mut c_void,
    pub next: *mut Thread,
    pub prev_next: *mut *mut Thread,
}

impl Thread {
    pub const fn zeroed() -> Self {
        Self {
            handle: 0,
            owns_stack_mem: false,
            stack_mem: core::ptr::null_mut(),
            stack_mirror: core::ptr::null_mut(),
            stack_sz: 0,
            tls_array: core::ptr::null_mut(),
            next: core::ptr::null_mut(),
            prev_next: core::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct Event {
    pub revent: Handle,
    pub wevent: Handle,
    pub autoclear: bool,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct Service {
    pub session: Handle,
    pub own_handle: u32,
    pub object_id: u32,
    pub pointer_buffer_size: u16,
    pub _pad: u16,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct SetSysSerialNumber {
    pub number: [u8; 0x18],
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct UsbDsInterface {
    pub initialized: bool,
    pub interface_index: u8,
    pub s: Service,
    pub setup_event: Event,
    pub ctrl_in_completion_event: Event,
    pub ctrl_out_completion_event: Event,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct UsbDsEndpoint {
    pub initialized: bool,
    pub s: Service,
    pub completion_event: Event,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct UsbDsReportEntry {
    pub id: u32,
    pub requested_size: u32,
    pub transferred_size: u32,
    pub urb_status: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct UsbDsReportData {
    pub report: [UsbDsReportEntry; 8],
    pub report_count: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct UsbDeviceDescriptor {
    pub b_length: u8,
    pub b_descriptor_type: u8,
    pub bcd_usb: u16,
    pub b_device_class: u8,
    pub b_device_sub_class: u8,
    pub b_device_protocol: u8,
    pub b_max_packet_size0: u8,
    pub id_vendor: u16,
    pub id_product: u16,
    pub bcd_device: u16,
    pub i_manufacturer: u8,
    pub i_product: u8,
    pub i_serial_number: u8,
    pub b_num_configurations: u8,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct UsbInterfaceDescriptor {
    pub b_length: u8,
    pub b_descriptor_type: u8,
    pub b_interface_number: u8,
    pub b_alternate_setting: u8,
    pub b_num_endpoints: u8,
    pub b_interface_class: u8,
    pub b_interface_sub_class: u8,
    pub b_interface_protocol: u8,
    pub i_interface: u8,
}

#[repr(C, packed)]
#[derive(Copy, Clone, Default)]
pub struct UsbEndpointDescriptor {
    pub b_length: u8,
    pub b_descriptor_type: u8,
    pub b_endpoint_address: u8,
    pub bm_attributes: u8,
    pub w_max_packet_size: u16,
    pub b_interval: u8,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct UsbSsEndpointCompanionDescriptor {
    pub b_length: u8,
    pub b_descriptor_type: u8,
    pub b_max_burst: u8,
    pub bm_attributes: u8,
    pub w_bytes_per_interval: u16,
}

// --- newlib aarch64-none-elf structs ---

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct CTimespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct CStat {
    pub st_dev: u16,
    pub st_ino: u16,
    pub st_mode: u32,
    pub st_nlink: u16,
    pub st_uid: u16,
    pub st_gid: u16,
    pub st_rdev: u16,
    pub st_size: i64,
    pub st_atim: CTimespec,
    pub st_mtim: CTimespec,
    pub st_ctim: CTimespec,
    pub st_blksize: i64,
    pub st_blocks: i64,
    pub st_spare4: [i64; 2],
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct CStatVfs {
    pub f_bsize: u64,
    pub f_frsize: u64,
    pub f_blocks: u64,
    pub f_bfree: u64,
    pub f_bavail: u64,
    pub f_files: u32,
    pub f_ffree: u32,
    pub f_favail: u32,
    pub _pad: u32,
    pub f_fsid: u64,
    pub f_flag: u64,
    pub f_namemax: u64,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct CDirent {
    pub d_ino: u16,
    pub d_type: u8,
    pub d_name: [u8; 256],
    pub _pad: u8,
}

impl Default for CDirent {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for CDirent.
        unsafe { core::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct CTm {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
    pub tm_isdst: i32,
}

// --- Pure inline/counter helpers ---

pub const fn arm_ticks_to_ms(tick: u64) -> u64 {
    ((tick as u128).wrapping_mul(32) / 1_000_000) as u64
}

#[cfg(target_os = "none")]
mod externs;
#[cfg(target_os = "none")]
mod cmif;

#[cfg(target_os = "none")]
pub use cmif::*;
#[cfg(target_os = "none")]
pub use externs::*;
mod asserts;
