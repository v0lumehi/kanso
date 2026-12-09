//! FFI types, compiler-verified ABI assertions, constants, and `static inline`
//! `libounce` / newlib replacements for Switch 2 (`aarch64-none-elf`).

#![allow(dead_code, non_camel_case_types, non_upper_case_globals)]

use core::ffi::{c_int, c_void};

pub type ResultCode = u32;
pub type Handle = u32;
pub type Mutex = u32;
pub type CondVar = u32;
pub type NcmStorageId = u8;
pub type FsContentAttributes = u32;
pub type PsmChargerType = u32;
pub type AppletOperationMode = u32;
pub type EGLDisplay = *mut c_void;
pub type EGLConfig = *mut c_void;
pub type EGLSurface = *mut c_void;
pub type EGLContext = *mut c_void;
pub type EGLNativeWindowType = *mut c_void;
pub type EGLint = i32;
pub type EGLBoolean = u32;
pub type NWindow = c_void;

pub const INVALID_HANDLE: Handle = 0;

pub const MODULE_LIBNX: u32 = 345;
pub const LIBNX_ERROR_NOT_FOUND: u32 = 9;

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

// --- libounce constants ---

pub const HID_NPAD_STYLE_SET_NPAD_STANDARD: u32 = 31;
pub const HID_NPAD_BUTTON_A: u64 = 1 << 0;
pub const HID_NPAD_BUTTON_B: u64 = 1 << 1;
pub const HID_NPAD_BUTTON_X: u64 = 1 << 2;
pub const HID_NPAD_BUTTON_Y: u64 = 1 << 3;
pub const HID_NPAD_BUTTON_L: u64 = 1 << 6;
pub const HID_NPAD_BUTTON_R: u64 = 1 << 7;
pub const HID_NPAD_BUTTON_ZL: u64 = 1 << 8;
pub const HID_NPAD_BUTTON_ZR: u64 = 1 << 9;
pub const HID_NPAD_BUTTON_PLUS: u64 = 1 << 10;
pub const HID_NPAD_BUTTON_MINUS: u64 = 1 << 11;
pub const HID_NPAD_BUTTON_LEFT: u64 = 1 << 12;
pub const HID_NPAD_BUTTON_UP: u64 = 1 << 13;
pub const HID_NPAD_BUTTON_RIGHT: u64 = 1 << 14;
pub const HID_NPAD_BUTTON_DOWN: u64 = 1 << 15;

pub const APPLET_OPERATION_MODE_HANDHELD: AppletOperationMode = 0;
pub const APPLET_OPERATION_MODE_CONSOLE: AppletOperationMode = 1;
pub const PSM_CHARGER_TYPE_UNCONNECTED: PsmChargerType = 0;

pub const INFO_TYPE_PROGRAM_ID: u32 = 18;
pub const CUR_PROCESS_HANDLE: Handle = 0xFFFF_8001;

pub const NCM_CONTENT_META_TYPE_APPLICATION: u8 = 128;
pub const NCM_STORAGE_ID_GAME_CARD: NcmStorageId = 2;
pub const NCM_STORAGE_ID_BUILT_IN_USER: NcmStorageId = 4;
pub const NCM_STORAGE_ID_SD_CARD: NcmStorageId = 5;

pub const FS_MAX_PATH: usize = 769;
pub const FS_CONTENT_ATTRIBUTES_NONE: FsContentAttributes = 0;
pub const FS_OPEN_MODE_READ: u32 = 1;
pub const FS_READ_OPTION_NONE: u32 = 0;

// --- EGL constants ---

pub const EGL_FALSE: EGLBoolean = 0;
pub const EGL_TRUE: EGLBoolean = 1;
pub const EGL_NO_DISPLAY: EGLDisplay = core::ptr::null_mut();
pub const EGL_DEFAULT_DISPLAY: EGLDisplay = core::ptr::null_mut();
pub const EGL_NO_SURFACE: EGLSurface = core::ptr::null_mut();
pub const EGL_NO_CONTEXT: EGLContext = core::ptr::null_mut();
pub const EGL_OPENGL_ES_API: u32 = 0x30A0;
pub const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
pub const EGL_OPENGL_ES2_BIT: EGLint = 4;
pub const EGL_SURFACE_TYPE: EGLint = 0x3033;
pub const EGL_WINDOW_BIT: EGLint = 4;
pub const EGL_RED_SIZE: EGLint = 0x3024;
pub const EGL_GREEN_SIZE: EGLint = 0x3023;
pub const EGL_BLUE_SIZE: EGLint = 0x3022;
pub const EGL_ALPHA_SIZE: EGLint = 0x3021;
pub const EGL_NONE: EGLint = 0x3038;
pub const EGL_WIDTH: EGLint = 0x3057;
pub const EGL_HEIGHT: EGLint = 0x3056;
pub const EGL_CONTEXT_CLIENT_VERSION: EGLint = 0x3098;

// --- newlib aarch64-none-elf constants ---

pub const O_RDONLY: c_int = 0;
pub const O_WRONLY: c_int = 1;
pub const O_RDWR: c_int = 2;
pub const O_APPEND: c_int = 8;
pub const O_CREAT: c_int = 0x200;
pub const O_TRUNC: c_int = 0x400;

pub const SEEK_SET: c_int = 0;
pub const SEEK_CUR: c_int = 1;
pub const SEEK_END: c_int = 2;

pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFLNK: u32 = 0o120000;

pub const DT_UNKNOWN: u8 = 0;
pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;
pub const DT_LNK: u8 = 10;

pub const ENOENT: c_int = 2;
pub const EEXIST: c_int = 17;

// --- libounce structs ---

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct HidAnalogStickState {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct PadState {
    pub id_mask: u8,
    pub active_id_mask: u8,
    pub read_handheld: bool,
    pub active_handheld: bool,
    pub style_set: u32,
    pub attributes: u32,
    pub buttons_cur: u64,
    pub buttons_old: u64,
    pub sticks: [HidAnalogStickState; 2],
    pub gc_triggers: [u32; 2],
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct HidTouchState {
    pub delta_time: u64,
    pub attributes: u32,
    pub finger_id: u32,
    pub x: u32,
    pub y: u32,
    pub diameter_x: u32,
    pub diameter_y: u32,
    pub rotation_angle: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct HidTouchScreenState {
    pub sampling_number: u64,
    pub count: i32,
    pub reserved: u32,
    pub touches: [HidTouchState; 16],
}

impl Default for HidTouchScreenState {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for HidTouchScreenState.
        unsafe { core::mem::zeroed() }
    }
}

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
pub struct Service {
    pub session: Handle,
    pub own_handle: u32,
    pub object_id: u32,
    pub pointer_buffer_size: u16,
    pub _pad: u16,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct NsApplicationRecord {
    pub application_id: u64,
    pub last_event: u8,
    pub attributes: u8,
    pub _pad: [u8; 6],
    pub last_updated: u64,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
pub struct NsApplicationContentMetaStatus {
    pub meta_type: u8,
    pub storage_id: u8,
    pub _pad: [u8; 2],
    pub version: u32,
    pub application_id: u64,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct FsCodeInfo {
    pub signature: [u8; 0x180],
    pub hash: [u8; 32],
    pub is_signed: bool,
    pub reserved: [u8; 3],
}

impl Default for FsCodeInfo {
    fn default() -> Self {
        // SAFETY: All-zero representation is valid for FsCodeInfo.
        unsafe { core::mem::zeroed() }
    }
}

// --- libzstd structs ---

#[repr(C)]
pub struct ZstdInBuffer {
    pub src: *const c_void,
    pub size: usize,
    pub pos: usize,
}

#[repr(C)]
pub struct ZstdOutBuffer {
    pub dst: *mut c_void,
    pub size: usize,
    pub pos: usize,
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

/// newlib `struct statvfs`. libnx fills it for `sdmc:` from `fsFsGetTotalSpace` / `fsFsGetFreeSpace`.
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

pub const fn arm_ticks_to_ns(tick: u64) -> u64 {
    tick.wrapping_mul(32)
}

pub const fn arm_ticks_to_ms(tick: u64) -> u64 {
    ((tick as u128).wrapping_mul(32) / 1_000_000) as u64
}

pub const fn pad_get_buttons(pad: &PadState) -> u64 {
    pad.buttons_cur
}

pub const fn pad_get_buttons_down(pad: &PadState) -> u64 {
    !pad.buttons_old & pad.buttons_cur
}

pub const fn pad_get_stick_pos(pad: &PadState, i: usize) -> HidAnalogStickState {
    pad.sticks[i]
}

pub fn mutex_init(m: &mut Mutex) {
    *m = 0;
}

pub fn condvar_init(c: &mut CondVar) {
    *c = 0;
}

#[cfg(target_os = "none")]
mod cmif;
#[cfg(target_os = "none")]
mod externs;

#[cfg(target_os = "none")]
pub use cmif::*;
#[cfg(target_os = "none")]
pub use externs::*;
mod asserts;
