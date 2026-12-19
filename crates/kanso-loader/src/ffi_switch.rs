#![allow(dead_code, non_camel_case_types, non_snake_case, non_upper_case_globals)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{align_of, offset_of, size_of};

pub type ResultCode = u32;
pub type Handle = u32;

// ---------------------------------------------------------------------------
// Kernel / libounce / newlib constants
// ---------------------------------------------------------------------------

pub const INVALID_HANDLE: Handle = 0;
pub const CUR_THREAD_HANDLE: Handle = 0xFFFF_8000;
pub const CUR_PROCESS_HANDLE: Handle = 0xFFFF_8001;
pub const RTLD_NOW: c_int = 0x002;

pub const ACC_USER_LIST_SIZE: usize = 8;
pub const ACCOUNT_SERVICE_TYPE_APPLICATION: u32 = 0;

pub const NROHEADER_MAGIC: u32 = 0x304F_524E; // "NRO0" LE
pub const PIXEL_FORMAT_RGBA_8888: u32 = 1;

pub const HID_NPAD_STYLE_SET_STANDARD: u32 = 31;
pub const HID_NPAD_ID_NO1: u32 = 0;
pub const HID_NPAD_ID_HANDHELD: u32 = 0x20;
pub const HID_NPAD_BUTTON_A: u64 = 1 << 0;
pub const HID_NPAD_BUTTON_B: u64 = 1 << 1;
pub const HID_NPAD_BUTTON_PLUS: u64 = 1 << 10;

pub const INFO_TYPE_CORE_MASK: u32 = 0;
pub const INFO_TYPE_HEAP_REGION_ADDRESS: u32 = 4;
pub const INFO_TYPE_HEAP_REGION_SIZE: u32 = 5;
pub const INFO_TYPE_TOTAL_MEMORY_SIZE: u32 = 6;
pub const INFO_TYPE_USED_MEMORY_SIZE: u32 = 7;
pub const INFO_TYPE_SYSTEM_RESOURCE_SIZE_TOTAL: u32 = 16;

pub const MODULE_LIBNX: u32 = 345;
pub const LIBNX_ERROR_NOT_FOUND: u32 = 9;
pub const LIBNX_ERROR_HEAP_ALLOC_FAILED: u32 = 15;

// Newlib fcntl.h / errno.h / unistd.h / sys/stat.h
pub const O_RDONLY: c_int = 0;
pub const O_WRONLY: c_int = 1;
pub const O_RDWR: c_int = 2;
pub const O_APPEND: c_int = 8;
pub const O_CREAT: c_int = 0x200;
pub const O_TRUNC: c_int = 0x400;
pub const O_EXCL: c_int = 0x800;

pub const SEEK_SET: c_int = 0;
pub const SEEK_CUR: c_int = 1;
pub const SEEK_END: c_int = 2;

pub const ENOENT: c_int = 2;
pub const EINTR: c_int = 4;
pub const EACCES: c_int = 13;
pub const EEXIST: c_int = 17;

pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const DT_DIR: u8 = 4;

// nn::fs / nn::os result codes used by shims
pub const RES_OK: u32 = 0;
pub const RES_FS_NOT_FOUND: u32 = 0x000202;
pub const RES_FS_ALREADY_EXISTS: u32 = 0x000402;
pub const RES_FS_ACCESS_DENIED: u32 = 0x000E02;
pub const RES_FS_INVALID_ARG: u32 = 0x001202;
pub const RES_OS_OUT_OF_MEMORY: u32 = 0x000803;

pub const APPLET_OP_MODE_HANDHELD: u32 = 0;
pub const APPLET_OP_MODE_CONSOLE: u32 = 1;

#[inline(always)]
pub const fn makeresult(module: u32, description: u32) -> ResultCode {
    (module & 0x1FF) | ((description & 0x1FFF) << 9)
}

#[inline(always)]
pub const fn r_succeeded(res: ResultCode) -> bool {
    res == 0
}

#[inline(always)]
pub const fn r_failed(res: ResultCode) -> bool {
    res != 0
}

#[inline(always)]
pub const fn r_module(res: ResultCode) -> u32 {
    res & 0x1FF
}

#[inline(always)]
pub const fn r_description(res: ResultCode) -> u32 {
    (res >> 9) & 0x1FFF
}

#[inline(always)]
pub const fn rgba8_maxalpha(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16) | (0xFFu32 << 24)
}

#[inline(always)]
pub const fn s_isdir(mode: u32) -> bool {
    (mode & S_IFMT) == S_IFDIR
}

// ---------------------------------------------------------------------------
// #[repr(C)] ABI Structs (aarch64-none-elf libounce / newlib)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct AccountUid {
    pub uid: [u64; 2],
}

/// libounce `PlFontData`: one shared font in the font shared memory.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PlFontData {
    pub font_type: u32,
    pub offset: u32,
    pub size: u32,
    pub address: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Service {
    pub session: Handle,
    pub own_handle: u32,
    pub object_id: u32,
    pub pointer_buffer_size: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct MemoryInfo {
    pub addr: u64,
    pub size: u64,
    pub type_: u32,
    pub attr: u32,
    pub perm: u32,
    pub ipc_refcount: u32,
    pub device_refcount: u32,
    pub padding: u32,
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct ThreadExceptionDump {
    pub error_desc: u32,
    pub pad: [u32; 3],
    pub cpu_gprs: [u64; 29],
    pub fp: u64,
    pub lr: u64,
    pub sp: u64,
    pub pc: u64,
    pub padding: u64,
    pub fpu_gprs: [u128; 32],
    pub pstate: u32,
    pub afsr0: u32,
    pub afsr1: u32,
    pub esr: u32,
    pub far: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Thread {
    pub raw: [u64; 7],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Event {
    pub revent: Handle,
    pub wevent: Handle,
    pub autoclear: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NvMap {
    pub handle: u32,
    pub id: u32,
    pub size: u32,
    pub cpu_addr: *mut c_void,
    pub kind: u32,
    pub has_init: bool,
    pub is_cpu_cacheable: bool,
}

impl Default for NvMap {
    fn default() -> Self {
        Self {
            handle: 0,
            id: 0,
            size: 0,
            cpu_addr: core::ptr::null_mut(),
            kind: 0,
            has_init: false,
            is_cpu_cacheable: false,
        }
    }
}

#[repr(C)]
pub struct NWindow {
    pub _opaque: [u64; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub win: *mut NWindow,
    pub map: NvMap,
    pub buf: *mut c_void,
    pub buf_linear: *mut c_void,
    pub stride: u32,
    pub width_aligned: u32,
    pub height_aligned: u32,
    pub num_fbs: u32,
    pub fb_size: u32,
    pub has_init: bool,
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self {
            win: core::ptr::null_mut(),
            map: NvMap::default(),
            buf: core::ptr::null_mut(),
            buf_linear: core::ptr::null_mut(),
            stride: 0,
            width_aligned: 0,
            height_aligned: 0,
            num_fbs: 0,
            fb_size: 0,
            has_init: false,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct HidAnalogStickState {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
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
#[derive(Clone, Copy, Default)]
pub struct NroSegment {
    pub file_off: u32,
    pub size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NroHeader {
    pub magic: u32,
    pub unk1: u32,
    pub size: u32,
    pub unk2: u32,
    pub segments: [NroSegment; 3],
    pub bss_size: u32,
    pub unk3: u32,
    pub build_id: [u8; 0x20],
    pub padding: [u8; 0x20],
}

impl Default for NroHeader {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VideoDecoderConfig {
    pub codec: u32,
    pub width: u32,
    pub height: u32,
    pub image_count: u32,
    pub frame_rate: u32,
    pub tiling: u32,
    pub color_policy: u32,
    pub _pad: u32,
    pub max_sample_size: u64,
    pub codec_config: *const c_void,
    pub codec_config_size: usize,
}

impl Default for VideoDecoderConfig {
    fn default() -> Self {
        Self {
            codec: 0,
            width: 0,
            height: 0,
            image_count: 0,
            frame_rate: 0,
            tiling: 0,
            color_policy: 0,
            _pad: 0,
            max_sample_size: 0,
            codec_config: core::ptr::null(),
            codec_config_size: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub timestamp_ns: i64,
    pub end_of_stream: bool,
    pub _pad0: [u8; 3],
    pub tiling: u32,
    pub planes: [*const u8; 2],
    pub pitches: [u32; 2],
    pub slot: u32,
    pub _pad1: u32,
}

impl Default for VideoFrame {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            timestamp_ns: 0,
            end_of_stream: false,
            _pad0: [0; 3],
            tiling: 0,
            planes: [core::ptr::null(); 2],
            pitches: [0; 2],
            slot: 0,
            _pad1: 0,
        }
    }
}

/// Opaque libounce `VideoDecoder` (2272 bytes, 8-byte aligned on aarch64).
#[repr(C)]
pub struct VideoDecoder {
    pub _opaque: [u64; 284],
}

impl Default for VideoDecoder {
    fn default() -> Self {
        Self { _opaque: [0; 284] }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CStat {
    pub st_dev: i16,
    pub st_ino: u16,
    pub st_mode: u32,
    pub st_nlink: u16,
    pub st_uid: u16,
    pub st_gid: u16,
    pub st_rdev: i16,
    pub st_size: i64,
    pub st_atim: [i64; 2],
    pub st_mtim: [i64; 2],
    pub st_ctim: [i64; 2],
    pub st_blksize: i64,
    pub st_blocks: i64,
    pub st_spare4: [i64; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CDirent {
    pub d_ino: u16,
    pub d_type: u8,
    pub d_name: [u8; 256],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Vi2Display {
    pub name: u64,
    pub notification_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Vi2Layer {
    pub token: u64,
    pub destroy_notification: u32,
    pub availability_notification: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Vi2DisplayModeCapability {
    pub refresh_rates: u64,
    pub hdr_output_formats: u64,
    pub refresh_rates_secondary: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NnOsMemoryInfo {
    pub total_available_memory_size: u64,
    pub total_used_memory_size: u64,
    pub total_memory_heap_size: u64,
    pub allocated_memory_heap_size: u64,
    pub program_size: u64,
    pub total_thread_stack_size: u64,
    pub thread_count: i32,
    pub pad: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KansoGameRuntimeConfig {
    pub game_dir: [u8; 512],
    pub mod_romfs_dir: [u8; 512],
    pub save_dir: [u8; 512],
    pub menu_path: [u8; 512],
    pub display_version: [u8; 16],
    pub title_id: u64,
    pub requested_memory_mb: u32,
    pub log_enabled: bool,
    pub _pad: [u8; 3],
}

impl Default for KansoGameRuntimeConfig {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct KansoTlsGuard {
    pub saved_ipc: [u8; 0x100],
    pub saved_tail: [u64; 4],
}

impl Default for KansoTlsGuard {
    fn default() -> Self {
        Self { saved_ipc: [0u8; 0x100], saved_tail: [0u64; 4] }
    }
}

// Compile-time ABI assertions verified against aarch64-none-elf-gcc
const _: () = {
    assert!(size_of::<AccountUid>() == 16);
    assert!(align_of::<AccountUid>() == 8);
    assert!(size_of::<Service>() == 16);
    assert!(align_of::<Service>() == 4);
    assert!(size_of::<MemoryInfo>() == 40);
    assert!(align_of::<MemoryInfo>() == 8);
    assert!(size_of::<ThreadExceptionDump>() == 832);
    assert!(align_of::<ThreadExceptionDump>() == 16);
    assert!(offset_of!(ThreadExceptionDump, cpu_gprs) == 16);
    assert!(offset_of!(ThreadExceptionDump, fp) == 248);
    assert!(offset_of!(ThreadExceptionDump, lr) == 256);
    assert!(offset_of!(ThreadExceptionDump, sp) == 264);
    assert!(offset_of!(ThreadExceptionDump, pc) == 272);
    assert!(offset_of!(ThreadExceptionDump, esr) == 812);
    assert!(offset_of!(ThreadExceptionDump, far) == 816);
    assert!(size_of::<Thread>() == 56);
    assert!(align_of::<Thread>() == 8);
    assert!(size_of::<Event>() == 12);
    assert!(align_of::<Event>() == 4);
    assert!(size_of::<NvMap>() == 32);
    assert!(size_of::<NWindow>() == 128);
    assert!(align_of::<NWindow>() == 8);
    assert!(size_of::<Framebuffer>() == 80);
    assert!(align_of::<Framebuffer>() == 8);
    assert!(offset_of!(Framebuffer, win) == 0);
    assert!(offset_of!(Framebuffer, buf) == 40);
    assert!(offset_of!(Framebuffer, buf_linear) == 48);
    assert!(offset_of!(Framebuffer, stride) == 56);
    assert!(offset_of!(Framebuffer, fb_size) == 72);
    assert!(offset_of!(Framebuffer, has_init) == 76);
    assert!(size_of::<PadState>() == 56);
    assert!(align_of::<PadState>() == 8);
    assert!(offset_of!(PadState, buttons_cur) == 16);
    assert!(offset_of!(PadState, buttons_old) == 24);
    assert!(size_of::<NroHeader>() == 112);
    assert!(align_of::<NroHeader>() == 4);
    assert!(offset_of!(NroHeader, size) == 8);
    assert!(offset_of!(NroHeader, bss_size) == 40);
    assert!(size_of::<CStat>() == 104);
    assert!(align_of::<CStat>() == 8);
    assert!(offset_of!(CStat, st_mode) == 4);
    assert!(offset_of!(CStat, st_size) == 16);
    assert!(size_of::<CDirent>() == 260);
    assert!(align_of::<CDirent>() == 2);
    assert!(offset_of!(CDirent, d_name) == 3);
    assert!(size_of::<Vi2Display>() == 16);
    assert!(size_of::<Vi2Layer>() == 16);
    assert!(size_of::<Vi2DisplayModeCapability>() == 24);
    assert!(size_of::<NnOsMemoryInfo>() == 56);
    assert!(size_of::<KansoGameRuntimeConfig>() == 2080);
    assert!(size_of::<KansoTlsGuard>() == 0x120);
};

// ---------------------------------------------------------------------------
// Inline helpers mirroring libounce static inline functions
// ---------------------------------------------------------------------------

#[inline(always)]
/// # Safety
/// Returns the current thread's `tpidrro_el0` TLS pointer on AArch64.
pub unsafe fn arm_get_tls() -> *mut u8 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let tls: usize;
        core::arch::asm!("mrs {}, tpidrro_el0", out(reg) tls, options(nostack, readonly, preserves_flags));
        tls as *mut u8
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        static mut DUMMY_TLS: [u64; 64] = [0; 64];
        core::ptr::addr_of_mut!(DUMMY_TLS) as *mut u8
    }
}

#[inline(always)]
pub fn arm_get_system_tick() -> u64 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        let tick: u64;
        core::arch::asm!("mrs {}, cntpct_el0", out(reg) tick, options(nostack, readonly, preserves_flags));
        tick
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        0
    }
}

#[inline(always)]
pub fn arm_get_system_tick_freq() -> u64 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        let freq: u64;
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nostack, readonly, preserves_flags));
        freq
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        19_200_000
    }
}

/// # Safety
/// `pad` must be a valid writable pointer to `PadState`.
#[inline(always)]
pub unsafe fn pad_initialize_with_mask(pad: *mut PadState, mask: u64) {
    core::ptr::write_bytes(pad, 0, 1);
    (*pad).id_mask = (mask & 0xFF) as u8;
    (*pad).read_handheld = (mask & (1u64 << HID_NPAD_ID_HANDHELD)) != 0;
}

/// # Safety
/// `pad` must be a valid writable pointer to `PadState`.
#[inline(always)]
pub unsafe fn pad_initialize_default(pad: *mut PadState) {
    pad_initialize_with_mask(pad, (1u64 << HID_NPAD_ID_NO1) | (1u64 << HID_NPAD_ID_HANDHELD));
}

/// # Safety
/// `pad` must be a valid readable pointer to `PadState`.
#[inline(always)]
pub unsafe fn pad_get_buttons_down(pad: *const PadState) -> u64 {
    !(*pad).buttons_old & (*pad).buttons_cur
}

/// Ends the process. Every exit of the loader goes through here, so that test mode (`autotest`) can write its
/// result and restart the program first. In normal mode the hook is one atomic load.
///
/// # Safety
/// Never returns; ends the whole process.
#[inline(always)]
pub unsafe fn svcExitProcess() -> ! {
    crate::autotest::exit_hook();
    svc_exit_process_raw()
}

// ---------------------------------------------------------------------------
// External C FFI declarations (libounce, newlib, zstd)
// ---------------------------------------------------------------------------

#[cfg(target_os = "none")]
unsafe extern "C" {
    // libounce kernel / runtime / services
    pub fn svcConnectToNamedPort(session: *mut Handle, name: *const c_char) -> ResultCode;
    pub fn svcSendSyncRequest(session: Handle) -> ResultCode;
    pub fn svcCloseHandle(handle: Handle) -> ResultCode;
    pub fn svcWaitSynchronization(
        index: *mut i32,
        handles: *const Handle,
        handle_count: i32,
        timeout: u64,
    ) -> ResultCode;
    pub fn svcMapPhysicalMemory(address: *mut c_void, size: u64) -> ResultCode;
    pub fn svcUnmapPhysicalMemory(address: *mut c_void, size: u64) -> ResultCode;
    pub fn svcSetMemoryPermission(addr: *mut c_void, size: u64, perm: u32) -> ResultCode;
    pub fn svcSetMemoryAttribute(addr: *mut c_void, size: u64, val0: u32, val1: u32) -> ResultCode;
    pub fn svcMapMemory(dst_addr: *mut c_void, src_addr: *mut c_void, size: u64) -> ResultCode;
    pub fn svcUnmapMemory(dst_addr: *mut c_void, src_addr: *mut c_void, size: u64) -> ResultCode;
    pub fn svcMapSharedMemory(handle: Handle, addr: *mut c_void, size: usize, perm: u32) -> ResultCode;
    pub fn svcCreateTransferMemory(out: *mut Handle, addr: *mut c_void, size: usize, perm: u32) -> ResultCode;
    pub fn svcCreateEvent(server_handle: *mut Handle, client_handle: *mut Handle) -> ResultCode;
    /// libounce: the limit of one resource (`which`: 0 memory, 1 threads, 2 events, 3 transfer memories,
    /// 4 sessions) of a resource limit.
    pub fn svcGetResourceLimitLimitValue(out: *mut i64, reslimit: Handle, which: u32) -> ResultCode;
    /// libounce: the current use of one resource of a resource limit.
    pub fn svcGetResourceLimitCurrentValue(out: *mut i64, reslimit: Handle, which: u32) -> ResultCode;
    pub fn svcSignalEvent(handle: Handle) -> ResultCode;
    pub fn svcClearEvent(handle: Handle) -> ResultCode;
    pub fn svcCreateThread(
        out: *mut Handle,
        entry: *mut c_void,
        arg: *mut c_void,
        stack_top: *mut c_void,
        prio: c_int,
        cpuid: c_int,
    ) -> ResultCode;
    pub fn appletGetServiceSession_Proxy() -> *mut Service;
    pub fn swkbdCreate(c: *mut c_void, max_dictwords: i32) -> ResultCode;
    pub fn swkbdClose(c: *mut c_void);
    pub fn swkbdConfigMakePresetDefault(c: *mut c_void);
    pub fn swkbdConfigSetOkText(c: *mut c_void, s: *const c_char);
    pub fn swkbdConfigSetHeaderText(c: *mut c_void, s: *const c_char);
    pub fn swkbdConfigSetSubText(c: *mut c_void, s: *const c_char);
    pub fn swkbdConfigSetGuideText(c: *mut c_void, s: *const c_char);
    pub fn swkbdConfigSetInitialText(c: *mut c_void, s: *const c_char);
    pub fn swkbdShow(c: *mut c_void, out_string: *mut c_char, out_string_size: usize) -> ResultCode;
    pub fn plInitialize(service_type: u32) -> ResultCode;
    pub fn plGetSharedFontByType(font: *mut PlFontData, font_type: u32) -> ResultCode;
    pub fn plGetSharedFont(
        language_code: u64,
        fonts: *mut PlFontData,
        max_fonts: i32,
        total_fonts: *mut i32,
    ) -> ResultCode;

    pub fn svcQueryMemory(meminfo_ptr: *mut MemoryInfo, pageinfo: *mut u32, addr: u64) -> ResultCode;
    pub fn svcSetHeapSize(out_addr: *mut *mut c_void, size: u64) -> ResultCode;
    pub fn svcSetThreadCoreMask(handle: Handle, preferred_core: i32, affinity_mask: u32) -> ResultCode;
    pub fn svcArbitrateLock(wait_tag: u32, tag_location: *mut u32, self_tag: u32) -> ResultCode;
    pub fn svcArbitrateUnlock(tag_location: *mut u32) -> ResultCode;
    pub fn svcGetThreadPriority(priority: *mut i32, handle: Handle) -> ResultCode;
    pub fn svcSetThreadPriority(handle: Handle, priority: u32) -> ResultCode;
    pub fn svcGetThreadCoreMask(preferred_core: *mut i32, affinity_mask: *mut u64, handle: Handle) -> ResultCode;
    pub fn heapGetFreeSize() -> u64;
    pub fn heapGetTotalSize() -> u64;
    pub fn svcSleepThread(nano: i64);
    /// libounce: opens a device of the NVIDIA driver service on the connection of this process.
    pub fn nvOpen(fd: *mut u32, devicepath: *const c_char) -> ResultCode;
    /// libounce: closes a device that [`nvOpen`] opened.
    pub fn nvClose(fd: u32) -> ResultCode;
    /// libounce: initializes GSV1 root service.
    pub fn gsvInitialize() -> ResultCode;
    /// libounce: closes GSV1 root service reference.
    pub fn gsvExit();
    /// libounce: checks whether the GSV1 root permits video decoding.
    pub fn gsvCheckVideoDecoderAccess() -> ResultCode;
    /// libounce: initializes the native video decoder service (keeps creator open while referenced).
    pub fn viddecInitialize() -> ResultCode;
    /// libounce: releases a reference to the native video decoder service.
    pub fn viddecExit();
    /// libounce: creates a native Switch 2 hardware video decoder.
    pub fn videoDecoderCreate(d: *mut VideoDecoder, config: *const VideoDecoderConfig) -> ResultCode;
    /// libounce: submits an encoded video sample to the hardware decoder.
    pub fn videoDecoderSubmit(
        d: *mut VideoDecoder,
        sample: *const c_void,
        size: usize,
        timestamp_ns: i64,
        end_of_stream: bool,
        timeout_ns: u64,
    ) -> ResultCode;
    /// libounce: gets the next decoded frame from the hardware decoder.
    pub fn videoDecoderGetFrame(d: *mut VideoDecoder, out: *mut VideoFrame, timeout_ns: u64) -> ResultCode;
    /// libounce: releases a decoded frame back to the hardware decoder.
    pub fn videoDecoderReleaseFrame(d: *mut VideoDecoder, frame: *mut VideoFrame);
    /// libounce: flushes the hardware decoder.
    pub fn videoDecoderFlush(d: *mut VideoDecoder) -> ResultCode;
    /// libounce: stops and closes the hardware decoder.
    pub fn videoDecoderClose(d: *mut VideoDecoder);
    /// The raw `svcExitProcess`. Call [`svcExitProcess`] instead: it lets test mode end the run first.
    #[link_name = "svcExitProcess"]
    pub fn svc_exit_process_raw() -> !;
    pub fn appletRestartProgram(buf: *const c_void, size: usize) -> ResultCode;
    pub fn svcGetInfo(out: *mut u64, id0: u32, handle: Handle, id1: u64) -> ResultCode;
    pub fn svcOutputDebugString(s: *const c_char, size: u64) -> ResultCode;

    pub fn armDCacheFlush(addr: *mut c_void, size: usize);
    pub fn armICacheInvalidate(addr: *mut c_void, size: usize);

    pub fn envGetUserIdStorage() -> *mut AccountUid;
    pub fn envGetOwnProcessHandle() -> Handle;
    pub fn envGetMainThreadHandle() -> Handle;
    pub fn envHasArgv() -> bool;
    pub fn envGetArgv() -> *const c_void;
    pub fn envHasHeapOverride() -> bool;
    pub fn envGetHeapOverrideAddr() -> *mut c_void;
    pub fn envGetHeapOverrideSize() -> u64;
    pub fn envHasNextLoad() -> bool;
    pub fn envSetNextLoad(path: *const c_char, argv: *const c_char) -> ResultCode;
    pub fn hidExit();
    pub fn timeExit();

    pub static mut fake_heap_start: *mut c_char;
    pub static mut fake_heap_end: *mut c_char;

    pub fn accountInitialize(service_type: u32) -> ResultCode;
    pub fn accountExit();
    pub fn accountGetPreselectedUser(uid: *mut AccountUid) -> ResultCode;
    pub fn accountListAllUsers(uids: *mut AccountUid, max_uids: i32, actual_total: *mut i32) -> ResultCode;

    pub fn appletGetAppletResourceUserId() -> u64;
    pub fn appletGetOperationMode() -> u32;
    pub fn appletGetMessage(out_msg: *mut u32) -> ResultCode;
    pub fn appletProcessMessage(msg: u32) -> bool;
    pub fn appletMainLoop() -> bool;

    pub fn setInitialize() -> ResultCode;
    pub fn setExit();
    pub fn setGetLanguageCode(out: *mut u64) -> ResultCode;

    pub fn auduOpenAudioInManager(out: *mut Service) -> ResultCode;
    pub fn auduOpenAudioOutManager(out: *mut Service) -> ResultCode;
    pub fn auduOpenAudioRendererManager(out: *mut Service) -> ResultCode;

    pub fn ldrRoInitialize() -> ResultCode;
    pub fn ldrRoExit();
    pub fn ldrRoLoadNro(
        out_address: *mut u64,
        nro_address: u64,
        nro_size: u64,
        bss_address: u64,
        bss_size: u64,
    ) -> ResultCode;
    pub fn ldrRoUnloadNro(nro_address: u64) -> ResultCode;

    pub fn romfsMountSelf(name: *const c_char) -> ResultCode;
    pub fn romfsMountFromDataArchive(data_id: u64, storage_id: u32, name: *const c_char) -> ResultCode;
    pub fn romfsUnmount(name: *const c_char) -> ResultCode;

    pub fn fsdevMountSdmc() -> ResultCode;
    pub fn fsdevUnmountAll() -> ResultCode;

    pub fn vi2Initialize() -> ResultCode;
    pub fn vi2Exit();
    pub fn vi2OpenDefaultDisplay(out: *mut Vi2Display) -> ResultCode;
    pub fn vi2CloseDisplay(display: *mut Vi2Display) -> ResultCode;
    pub fn vi2CreateLayer(out: *mut Vi2Layer) -> ResultCode;
    pub fn vi2CloseLayer(layer: *mut Vi2Layer) -> ResultCode;
    pub fn vi2QueryDisplayModeCapability(display: *mut Vi2Display, out: *mut Vi2DisplayModeCapability) -> ResultCode;
    pub fn vi2QueryDisplayRefreshRate(display: *mut Vi2Display, out_hz: *mut u32, out_vrr: *mut bool) -> ResultCode;

    pub fn nwindowGetDefault() -> *mut NWindow;
    pub fn nwindowReleaseVi2Layer(nw: *mut NWindow) -> ResultCode;
    pub fn nwindowGetVi2Display(nw: *mut NWindow, out_display: *mut *mut Vi2Display) -> ResultCode;
    pub fn nwindowGetDimensions(nw: *mut NWindow, out_w: *mut u32, out_h: *mut u32) -> ResultCode;
    pub fn nwindowSetModeDimensions(nw: *mut NWindow, hh_w: u32, hh_h: u32, dk_w: u32, dk_h: u32) -> ResultCode;
    pub fn nwindowSetFrameRates(nw: *mut NWindow, fps_120: u32, fps_60: u32, vrr: bool) -> ResultCode;

    pub fn framebufferCreate(
        fb: *mut Framebuffer,
        win: *mut NWindow,
        width: u32,
        height: u32,
        format: u32,
        num_fbs: u32,
    ) -> ResultCode;
    pub fn framebufferMakeLinear(fb: *mut Framebuffer) -> ResultCode;
    pub fn framebufferBegin(fb: *mut Framebuffer, out_stride: *mut u32) -> *mut c_void;
    pub fn framebufferEnd(fb: *mut Framebuffer);
    pub fn framebufferClose(fb: *mut Framebuffer);

    pub fn threadCreate(
        t: *mut Thread,
        entry: unsafe extern "C" fn(*mut c_void),
        arg: *mut c_void,
        stack_mem: *mut c_void,
        stack_sz: usize,
        prio: c_int,
        cpuid: c_int,
    ) -> ResultCode;
    pub fn threadStart(t: *mut Thread) -> ResultCode;
    pub fn threadWaitForExit(t: *mut Thread) -> ResultCode;
    pub fn threadClose(t: *mut Thread) -> ResultCode;

    pub fn eventCreate(t: *mut Event, autoclear: bool) -> ResultCode;
    pub fn eventFire(t: *mut Event) -> ResultCode;
    pub fn eventWait(t: *mut Event, timeout: u64) -> ResultCode;
    pub fn eventClose(t: *mut Event);
    pub fn eventClear(t: *mut Event) -> ResultCode;

    pub fn consoleInit(console: *mut c_void) -> *mut c_void;
    pub fn consoleUpdate(console: *mut c_void);
    pub fn consoleExit(console: *mut c_void);

    pub fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    pub fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    pub fn dlerror() -> *const c_char;

    pub fn padConfigureInput(max_players: u32, style_set: u32);
    pub fn padUpdate(pad: *mut PadState);

    // libzstd
    pub fn ZSTD_decompress(dst: *mut c_void, dst_cap: usize, src: *const c_void, src_len: usize) -> usize;
    pub fn ZSTD_isError(code: usize) -> u32;

    // newlib POSIX I/O & allocator
    pub fn __errno() -> *mut c_int;
    pub fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    pub fn close(fd: c_int) -> c_int;
    pub fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    pub fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
    pub fn fsync(fd: c_int) -> c_int;
    pub fn ftruncate(fd: c_int, length: i64) -> c_int;
    pub fn stat(path: *const c_char, buf: *mut CStat) -> c_int;
    pub fn fstat(fd: c_int, buf: *mut CStat) -> c_int;
    pub fn mkdir(path: *const c_char, mode: u32) -> c_int;
    pub fn unlink(path: *const c_char) -> c_int;
    pub fn rmdir(path: *const c_char) -> c_int;
    pub fn rename(oldpath: *const c_char, newpath: *const c_char) -> c_int;
    pub fn opendir(name: *const c_char) -> *mut c_void;
    pub fn readdir(dirp: *mut c_void) -> *mut CDirent;
    pub fn closedir(dirp: *mut c_void) -> c_int;

    pub fn malloc(size: usize) -> *mut c_void;
    pub fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    pub fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void;
    pub fn aligned_alloc(alignment: usize, size: usize) -> *mut c_void;
    pub fn free(ptr: *mut c_void);
    pub fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int;
    pub fn printf(fmt: *const c_char, ...) -> c_int;
}

// Host test stubs (never used on target_os = "none")
#[cfg(not(target_os = "none"))]
mod host_stubs {
    use super::*;

    static mut HOST_ERRNO: c_int = 0;
    static mut HOST_UID: AccountUid = AccountUid { uid: [0; 2] };
    static mut HOST_NWIN: NWindow = NWindow { _opaque: [0; 16] };

    pub unsafe fn svcConnectToNamedPort(_session: *mut Handle, _name: *const c_char) -> ResultCode {
        1
    }
    pub unsafe fn svcSendSyncRequest(_session: Handle) -> ResultCode {
        1
    }
    pub unsafe fn svcCloseHandle(_handle: Handle) -> ResultCode {
        0
    }
    pub unsafe fn svcWaitSynchronization(
        _index: *mut i32,
        _handles: *const Handle,
        _handle_count: i32,
        _timeout: u64,
    ) -> ResultCode {
        1
    }
    pub unsafe fn svcMapPhysicalMemory(_address: *mut c_void, _size: u64) -> ResultCode {
        1
    }
    pub unsafe fn svcUnmapPhysicalMemory(_address: *mut c_void, _size: u64) -> ResultCode {
        1
    }
    pub unsafe fn svcSetMemoryPermission(_addr: *mut c_void, _size: u64, _perm: u32) -> ResultCode {
        1
    }
    pub unsafe fn svcSetMemoryAttribute(_addr: *mut c_void, _size: u64, _v0: u32, _v1: u32) -> ResultCode {
        1
    }
    pub unsafe fn svcMapMemory(_dst: *mut c_void, _src: *mut c_void, _size: u64) -> ResultCode {
        1
    }
    pub unsafe fn svcUnmapMemory(_dst_addr: *mut c_void, _src_addr: *mut c_void, _size: u64) -> ResultCode {
        0
    }
    pub unsafe fn svcMapSharedMemory(_h: Handle, _addr: *mut c_void, _size: usize, _perm: u32) -> ResultCode {
        1
    }
    pub unsafe fn svcCreateTransferMemory(
        _out: *mut Handle,
        _addr: *mut c_void,
        _size: usize,
        _perm: u32,
    ) -> ResultCode {
        1
    }
    pub unsafe fn svcGetResourceLimitLimitValue(_out: *mut i64, _reslimit: Handle, _which: u32) -> ResultCode {
        0
    }
    pub unsafe fn svcGetResourceLimitCurrentValue(_out: *mut i64, _reslimit: Handle, _which: u32) -> ResultCode {
        0
    }
    pub unsafe fn svcCreateEvent(_server: *mut Handle, _client: *mut Handle) -> ResultCode {
        1
    }
    pub unsafe fn svcSignalEvent(_handle: Handle) -> ResultCode {
        1
    }
    pub unsafe fn svcClearEvent(_handle: Handle) -> ResultCode {
        1
    }
    pub unsafe fn svcCreateThread(
        _out: *mut Handle,
        _entry: *mut c_void,
        _arg: *mut c_void,
        _stack_top: *mut c_void,
        _prio: c_int,
        _cpuid: c_int,
    ) -> ResultCode {
        1
    }
    pub unsafe fn appletGetServiceSession_Proxy() -> *mut Service {
        core::ptr::null_mut()
    }
    pub unsafe fn swkbdCreate(_c: *mut c_void, _max_dictwords: i32) -> ResultCode {
        1
    }
    pub unsafe fn swkbdClose(_c: *mut c_void) {}
    pub unsafe fn swkbdConfigMakePresetDefault(_c: *mut c_void) {}
    pub unsafe fn swkbdConfigSetOkText(_c: *mut c_void, _s: *const c_char) {}
    pub unsafe fn swkbdConfigSetHeaderText(_c: *mut c_void, _s: *const c_char) {}
    pub unsafe fn swkbdConfigSetSubText(_c: *mut c_void, _s: *const c_char) {}
    pub unsafe fn swkbdConfigSetGuideText(_c: *mut c_void, _s: *const c_char) {}
    pub unsafe fn swkbdConfigSetInitialText(_c: *mut c_void, _s: *const c_char) {}
    pub unsafe fn swkbdShow(_c: *mut c_void, _out_string: *mut c_char, _out_string_size: usize) -> ResultCode {
        1
    }
    pub unsafe fn plInitialize(_service_type: u32) -> ResultCode {
        1
    }
    pub unsafe fn plGetSharedFontByType(_font: *mut PlFontData, _font_type: u32) -> ResultCode {
        1
    }
    pub unsafe fn plGetSharedFont(
        _language_code: u64,
        _fonts: *mut PlFontData,
        _max_fonts: i32,
        total_fonts: *mut i32,
    ) -> ResultCode {
        if !total_fonts.is_null() {
            *total_fonts = 0;
        }
        1
    }

    pub unsafe fn svcQueryMemory(_meminfo_ptr: *mut MemoryInfo, _pageinfo: *mut u32, _addr: u64) -> ResultCode {
        1
    }
    pub unsafe fn svcSetHeapSize(_out_addr: *mut *mut c_void, _size: u64) -> ResultCode {
        1
    }
    pub unsafe fn svcSetThreadCoreMask(_handle: Handle, _preferred_core: i32, _affinity_mask: u32) -> ResultCode {
        0
    }
    /// Off the device no kernel arbitrates: the call fails, and the caller looks at the lock again.
    pub unsafe fn svcArbitrateLock(_wait_tag: u32, _tag_location: *mut u32, _self_tag: u32) -> ResultCode {
        1
    }
    /// Off the device no thread waits in a kernel: the lock is free after the call.
    pub unsafe fn svcArbitrateUnlock(tag_location: *mut u32) -> ResultCode {
        if !tag_location.is_null() {
            *tag_location = 0;
        }
        0
    }
    pub unsafe fn svcGetThreadPriority(_priority: *mut i32, _handle: Handle) -> ResultCode {
        1
    }
    pub unsafe fn svcSetThreadPriority(_handle: Handle, _priority: u32) -> ResultCode {
        1
    }
    pub unsafe fn svcGetThreadCoreMask(
        _preferred_core: *mut i32,
        _affinity_mask: *mut u64,
        _handle: Handle,
    ) -> ResultCode {
        1
    }
    pub unsafe fn heapGetFreeSize() -> u64 {
        0
    }
    pub unsafe fn heapGetTotalSize() -> u64 {
        0
    }
    pub unsafe fn svcSleepThread(_nano: i64) {}
    pub unsafe fn nvOpen(_fd: *mut u32, _devicepath: *const c_char) -> ResultCode {
        0
    }
    pub unsafe fn nvClose(_fd: u32) -> ResultCode {
        0
    }
    pub unsafe fn gsvInitialize() -> ResultCode {
        1
    }
    pub unsafe fn gsvExit() {}
    pub unsafe fn gsvCheckVideoDecoderAccess() -> ResultCode {
        1
    }
    pub unsafe fn viddecInitialize() -> ResultCode {
        1
    }
    pub unsafe fn viddecExit() {}
    pub unsafe fn videoDecoderCreate(_d: *mut VideoDecoder, _config: *const VideoDecoderConfig) -> ResultCode {
        1
    }
    pub unsafe fn videoDecoderSubmit(
        _d: *mut VideoDecoder,
        _sample: *const c_void,
        _size: usize,
        _timestamp_ns: i64,
        _end_of_stream: bool,
        _timeout_ns: u64,
    ) -> ResultCode {
        1
    }
    pub unsafe fn videoDecoderGetFrame(_d: *mut VideoDecoder, _out: *mut VideoFrame, _timeout_ns: u64) -> ResultCode {
        1
    }
    pub unsafe fn videoDecoderReleaseFrame(_d: *mut VideoDecoder, _frame: *mut VideoFrame) {}
    pub unsafe fn videoDecoderFlush(_d: *mut VideoDecoder) -> ResultCode {
        1
    }
    pub unsafe fn videoDecoderClose(_d: *mut VideoDecoder) {}
    pub unsafe fn svc_exit_process_raw() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
    pub unsafe fn appletRestartProgram(_buf: *const c_void, _size: usize) -> ResultCode {
        1
    }
    pub unsafe fn svcGetInfo(out: *mut u64, _id0: u32, _handle: Handle, _id1: u64) -> ResultCode {
        if !out.is_null() {
            *out = 0;
        }
        1
    }
    pub unsafe fn svcOutputDebugString(_s: *const c_char, _size: u64) -> ResultCode {
        0
    }

    pub unsafe fn armDCacheFlush(_addr: *mut c_void, _size: usize) {}
    pub unsafe fn armICacheInvalidate(_addr: *mut c_void, _size: usize) {}

    pub unsafe fn envGetUserIdStorage() -> *mut AccountUid {
        core::ptr::addr_of_mut!(HOST_UID)
    }
    pub unsafe fn envGetOwnProcessHandle() -> Handle {
        CUR_PROCESS_HANDLE
    }
    pub unsafe fn envGetMainThreadHandle() -> Handle {
        CUR_THREAD_HANDLE
    }
    pub unsafe fn envHasArgv() -> bool {
        false
    }
    pub unsafe fn envGetArgv() -> *const c_void {
        core::ptr::null()
    }
    pub unsafe fn envHasHeapOverride() -> bool {
        false
    }
    pub unsafe fn envGetHeapOverrideAddr() -> *mut c_void {
        core::ptr::null_mut()
    }
    pub unsafe fn envGetHeapOverrideSize() -> u64 {
        0
    }
    pub unsafe fn envHasNextLoad() -> bool {
        false
    }
    pub unsafe fn envSetNextLoad(_path: *const c_char, _argv: *const c_char) -> ResultCode {
        0
    }
    pub unsafe fn hidExit() {}
    pub unsafe fn timeExit() {}
    pub static mut fake_heap_start: *mut c_char = core::ptr::null_mut();
    pub static mut fake_heap_end: *mut c_char = core::ptr::null_mut();
    pub unsafe fn accountInitialize(_service_type: u32) -> ResultCode {
        1
    }
    pub unsafe fn accountExit() {}
    pub unsafe fn accountGetPreselectedUser(_uid: *mut AccountUid) -> ResultCode {
        1
    }
    pub unsafe fn accountListAllUsers(_uids: *mut AccountUid, _max_uids: i32, _actual_total: *mut i32) -> ResultCode {
        1
    }
    pub unsafe fn appletGetAppletResourceUserId() -> u64 {
        0
    }
    pub unsafe fn appletGetOperationMode() -> u32 {
        0
    }
    pub unsafe fn appletGetMessage(_out_msg: *mut u32) -> ResultCode {
        1
    }
    pub unsafe fn appletProcessMessage(_msg: u32) -> bool {
        true
    }
    pub unsafe fn appletMainLoop() -> bool {
        false
    }
    pub unsafe fn setInitialize() -> ResultCode {
        1
    }
    pub unsafe fn setExit() {}
    pub unsafe fn setGetLanguageCode(_out: *mut u64) -> ResultCode {
        1
    }
    pub unsafe fn auduOpenAudioInManager(_out: *mut Service) -> ResultCode {
        1
    }
    pub unsafe fn auduOpenAudioOutManager(_out: *mut Service) -> ResultCode {
        1
    }
    pub unsafe fn auduOpenAudioRendererManager(_out: *mut Service) -> ResultCode {
        1
    }
    pub unsafe fn ldrRoInitialize() -> ResultCode {
        1
    }
    pub unsafe fn ldrRoExit() {}
    pub unsafe fn ldrRoLoadNro(_out: *mut u64, _na: u64, _ns: u64, _ba: u64, _bs: u64) -> ResultCode {
        1
    }
    pub unsafe fn ldrRoUnloadNro(_na: u64) -> ResultCode {
        1
    }
    pub unsafe fn romfsMountSelf(_name: *const c_char) -> ResultCode {
        1
    }
    pub unsafe fn romfsMountFromDataArchive(_data_id: u64, _storage_id: u32, _name: *const c_char) -> ResultCode {
        RES_FS_NOT_FOUND
    }
    pub unsafe fn romfsUnmount(_name: *const c_char) -> ResultCode {
        0
    }
    pub unsafe fn fsdevMountSdmc() -> ResultCode {
        1
    }
    pub unsafe fn fsdevUnmountAll() -> ResultCode {
        0
    }

    pub unsafe fn vi2Initialize() -> ResultCode {
        1
    }
    pub unsafe fn vi2Exit() {}
    pub unsafe fn vi2OpenDefaultDisplay(_out: *mut Vi2Display) -> ResultCode {
        1
    }
    pub unsafe fn vi2CloseDisplay(_display: *mut Vi2Display) -> ResultCode {
        0
    }
    pub unsafe fn vi2CreateLayer(_out: *mut Vi2Layer) -> ResultCode {
        1
    }
    pub unsafe fn vi2CloseLayer(_layer: *mut Vi2Layer) -> ResultCode {
        0
    }
    pub unsafe fn vi2QueryDisplayModeCapability(
        _d: *mut Vi2Display,
        _out: *mut Vi2DisplayModeCapability,
    ) -> ResultCode {
        1
    }
    pub unsafe fn vi2QueryDisplayRefreshRate(_d: *mut Vi2Display, _hz: *mut u32, _vrr: *mut bool) -> ResultCode {
        1
    }

    pub unsafe fn nwindowGetDefault() -> *mut NWindow {
        core::ptr::addr_of_mut!(HOST_NWIN)
    }
    pub unsafe fn nwindowReleaseVi2Layer(_nw: *mut NWindow) -> ResultCode {
        0
    }
    pub unsafe fn nwindowGetVi2Display(_nw: *mut NWindow, out_display: *mut *mut Vi2Display) -> ResultCode {
        if !out_display.is_null() {
            *out_display = core::ptr::null_mut();
        }
        1
    }
    pub unsafe fn nwindowGetDimensions(_nw: *mut NWindow, out_w: *mut u32, out_h: *mut u32) -> ResultCode {
        if !out_w.is_null() {
            *out_w = 1920;
        }
        if !out_h.is_null() {
            *out_h = 1080;
        }
        0
    }
    pub unsafe fn nwindowSetModeDimensions(
        _nw: *mut NWindow,
        _hh_w: u32,
        _hh_h: u32,
        _dk_w: u32,
        _dk_h: u32,
    ) -> ResultCode {
        0
    }
    pub unsafe fn nwindowSetFrameRates(_nw: *mut NWindow, _fps_120: u32, _fps_60: u32, _vrr: bool) -> ResultCode {
        0
    }

    pub unsafe fn framebufferCreate(
        _fb: *mut Framebuffer,
        _win: *mut NWindow,
        _w: u32,
        _h: u32,
        _f: u32,
        _n: u32,
    ) -> ResultCode {
        1
    }
    pub unsafe fn framebufferMakeLinear(_fb: *mut Framebuffer) -> ResultCode {
        1
    }
    pub unsafe fn framebufferBegin(_fb: *mut Framebuffer, _out_stride: *mut u32) -> *mut c_void {
        core::ptr::null_mut()
    }
    pub unsafe fn framebufferEnd(_fb: *mut Framebuffer) {}
    pub unsafe fn framebufferClose(_fb: *mut Framebuffer) {}

    pub unsafe fn dlopen(_name: *const c_char, _flags: c_int) -> *mut c_void {
        core::ptr::null_mut()
    }
    pub unsafe fn dlsym(_handle: *mut c_void, _name: *const c_char) -> *mut c_void {
        core::ptr::null_mut()
    }
    pub unsafe fn dlerror() -> *const c_char {
        core::ptr::null()
    }

    pub unsafe fn threadCreate(
        _t: *mut Thread,
        _e: unsafe extern "C" fn(*mut c_void),
        _a: *mut c_void,
        _s: *mut c_void,
        _ss: usize,
        _p: c_int,
        _c: c_int,
    ) -> ResultCode {
        1
    }
    pub unsafe fn threadStart(_t: *mut Thread) -> ResultCode {
        1
    }
    pub unsafe fn threadWaitForExit(_t: *mut Thread) -> ResultCode {
        0
    }
    pub unsafe fn threadClose(_t: *mut Thread) -> ResultCode {
        0
    }

    pub unsafe fn eventCreate(_t: *mut Event, _ac: bool) -> ResultCode {
        1
    }
    pub unsafe fn eventFire(_t: *mut Event) -> ResultCode {
        0
    }
    pub unsafe fn eventWait(_t: *mut Event, _to: u64) -> ResultCode {
        1
    }
    pub unsafe fn eventClose(_t: *mut Event) {}
    pub unsafe fn eventClear(_t: *mut Event) -> ResultCode {
        0
    }

    pub unsafe fn consoleInit(_c: *mut c_void) -> *mut c_void {
        core::ptr::null_mut()
    }
    pub unsafe fn consoleUpdate(_c: *mut c_void) {}
    pub unsafe fn consoleExit(_c: *mut c_void) {}
    pub unsafe fn padConfigureInput(_m: u32, _s: u32) {}
    pub unsafe fn padUpdate(_p: *mut PadState) {}

    pub unsafe fn ZSTD_decompress(_d: *mut c_void, _dc: usize, _s: *const c_void, _sl: usize) -> usize {
        usize::MAX
    }
    pub unsafe fn ZSTD_isError(code: usize) -> u32 {
        if code == usize::MAX {
            1
        } else {
            0
        }
    }

    pub unsafe fn __errno() -> *mut c_int {
        core::ptr::addr_of_mut!(HOST_ERRNO)
    }
    pub unsafe fn open(_p: *const c_char, _f: c_int, _m: u32) -> c_int {
        -1
    }
    pub unsafe fn close(_fd: c_int) -> c_int {
        -1
    }
    pub unsafe fn read(_fd: c_int, _b: *mut c_void, _c: usize) -> isize {
        -1
    }
    pub unsafe fn write(_fd: c_int, _b: *const c_void, _c: usize) -> isize {
        -1
    }
    pub unsafe fn lseek(_fd: c_int, _o: i64, _w: c_int) -> i64 {
        -1
    }
    pub unsafe fn fsync(_fd: c_int) -> c_int {
        0
    }
    pub unsafe fn ftruncate(_fd: c_int, _l: i64) -> c_int {
        -1
    }
    pub unsafe fn stat(_p: *const c_char, _b: *mut CStat) -> c_int {
        -1
    }
    pub unsafe fn fstat(_fd: c_int, _b: *mut CStat) -> c_int {
        -1
    }
    pub unsafe fn mkdir(_p: *const c_char, _m: u32) -> c_int {
        -1
    }
    pub unsafe fn unlink(_p: *const c_char) -> c_int {
        -1
    }
    pub unsafe fn rmdir(_p: *const c_char) -> c_int {
        -1
    }
    pub unsafe fn rename(_o: *const c_char, _n: *const c_char) -> c_int {
        -1
    }
    pub unsafe fn opendir(_n: *const c_char) -> *mut c_void {
        core::ptr::null_mut()
    }
    pub unsafe fn readdir(_d: *mut c_void) -> *mut CDirent {
        core::ptr::null_mut()
    }
    pub unsafe fn closedir(_d: *mut c_void) -> c_int {
        -1
    }
    pub unsafe fn aligned_alloc(align: usize, size: usize) -> *mut c_void {
        let layout = core::alloc::Layout::from_size_align(size.max(1), align.max(8)).unwrap();
        alloc::alloc::alloc(layout) as *mut c_void
    }
    pub unsafe fn free(ptr: *mut c_void) {
        let _ = ptr;
    }
    pub unsafe fn setenv(_name: *const c_char, _value: *const c_char, _overwrite: c_int) -> c_int {
        0
    }
    pub unsafe fn printf(_fmt: *const c_char) -> c_int {
        0
    }
    pub unsafe fn dup2(_oldfd: c_int, _newfd: c_int) -> c_int {
        -1
    }
}

#[cfg(not(target_os = "none"))]
pub use host_stubs::*;

#[cfg(test)]
mod viddec_layout_tests {
    use super::*;

    #[test]
    fn libounce_video_decoder_layouts_match_aarch64() {
        assert_eq!(size_of::<VideoDecoderConfig>(), 56);
        assert_eq!(offset_of!(VideoDecoderConfig, codec), 0);
        assert_eq!(offset_of!(VideoDecoderConfig, width), 4);
        assert_eq!(offset_of!(VideoDecoderConfig, height), 8);
        assert_eq!(offset_of!(VideoDecoderConfig, image_count), 12);
        assert_eq!(offset_of!(VideoDecoderConfig, frame_rate), 16);
        assert_eq!(offset_of!(VideoDecoderConfig, tiling), 20);
        assert_eq!(offset_of!(VideoDecoderConfig, color_policy), 24);
        assert_eq!(offset_of!(VideoDecoderConfig, max_sample_size), 32);
        assert_eq!(offset_of!(VideoDecoderConfig, codec_config), 40);
        assert_eq!(offset_of!(VideoDecoderConfig, codec_config_size), 48);

        assert_eq!(size_of::<VideoFrame>(), 56);
        assert_eq!(offset_of!(VideoFrame, width), 0);
        assert_eq!(offset_of!(VideoFrame, height), 4);
        assert_eq!(offset_of!(VideoFrame, timestamp_ns), 8);
        assert_eq!(offset_of!(VideoFrame, end_of_stream), 16);
        assert_eq!(offset_of!(VideoFrame, tiling), 20);
        assert_eq!(offset_of!(VideoFrame, planes), 24);
        assert_eq!(offset_of!(VideoFrame, pitches), 40);
        assert_eq!(offset_of!(VideoFrame, slot), 48);

        assert_eq!(size_of::<VideoDecoder>(), 2272);
        assert_eq!(align_of::<VideoDecoder>(), 8);
    }
}
