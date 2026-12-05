#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::ffi::{c_char, c_void, CStr};
use core::panic::PanicInfo;

use kanso_core::app::KansoApp;
use kanso_core::platform::{
    DirEntry, FrameInput, InputAction, PlatformFs, PlatformSys, UnpackState, UnpackStatus,
    UsbMtpDir, UsbMtpState, UsbMtpStatus,
};
use kanso_gl::gl_api::GlApi;
use kanso_gl::renderer::GlRenderer;

extern "C" {
    fn malloc(size: usize) -> *mut c_void;
    fn realloc(ptr: *mut c_void, new_size: usize) -> *mut c_void;
    fn free(ptr: *mut c_void);
}

struct LibcAllocator;

unsafe impl GlobalAlloc for LibcAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() <= core::mem::align_of::<u128>() {
            malloc(layout.size().max(1)) as *mut u8
        } else {
            // Over-allocate to guarantee alignment for rare high-alignment types
            let extra = layout.align() + core::mem::size_of::<usize>();
            let raw = malloc(layout.size() + extra) as usize;
            if raw == 0 {
                return core::ptr::null_mut();
            }
            let aligned = (raw + extra) & !(layout.align() - 1);
            *((aligned - core::mem::size_of::<usize>()) as *mut usize) = raw;
            aligned as *mut u8
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ptr.is_null() {
            return;
        }
        if layout.align() <= core::mem::align_of::<u128>() {
            free(ptr as *mut c_void);
        } else {
            let raw = *((ptr as usize - core::mem::size_of::<usize>()) as *const usize);
            free(raw as *mut c_void);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if layout.align() <= core::mem::align_of::<u128>() {
            realloc(ptr as *mut c_void, new_size.max(1)) as *mut u8
        } else {
            let new_ptr = self.alloc(Layout::from_size_align_unchecked(new_size, layout.align()));
            if !new_ptr.is_null() {
                core::ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            new_ptr
        }
    }
}

#[global_allocator]
static ALLOCATOR: LibcAllocator = LibcAllocator;

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct CFsVtable {
    pub exists: unsafe extern "C" fn(*const c_char) -> bool,
    pub is_dir: unsafe extern "C" fn(*const c_char) -> bool,
    pub read_dir: unsafe extern "C" fn(
        *const c_char,
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, *const c_char, bool, u64),
    ),
    pub read_file: unsafe extern "C" fn(*const c_char, *mut usize) -> *mut u8,
    pub read_range: unsafe extern "C" fn(*const c_char, u64, usize, *mut usize) -> *mut u8,
    pub free_buf: unsafe extern "C" fn(*mut u8),
    pub write_file: unsafe extern "C" fn(*const c_char, *const u8, usize) -> bool,
    pub create_dir_all: unsafe extern "C" fn(*const c_char) -> bool,
    pub remove_file: unsafe extern "C" fn(*const c_char) -> bool,
    pub remove_dir_all: unsafe extern "C" fn(*const c_char) -> bool,
    pub rename: unsafe extern "C" fn(*const c_char, *const c_char) -> bool,
}

#[repr(C)]
#[derive(Copy, Clone)]
pub struct CSysVtable {
    pub log: unsafe extern "C" fn(*const c_char),
    pub current_program_id: unsafe extern "C" fn() -> u64,
    pub launch_application: unsafe extern "C" fn(u64) -> i32,
    pub launch_homebrew: unsafe extern "C" fn(*const c_char, *const c_char) -> i32,
    pub request_exit: unsafe extern "C" fn(),
    pub start_unpack: unsafe extern "C" fn(*const c_char, *const c_char, *const c_char) -> i32,
    pub poll_unpack: unsafe extern "C" fn(
        *mut i32,
        *mut u64,
        *mut u64,
        *mut c_char,
        usize,
        *mut c_char,
        usize,
        *mut c_char,
        usize,
    ) -> bool,
    pub cancel_unpack: unsafe extern "C" fn(),
    pub pick_donor_tid: unsafe extern "C" fn(u64, bool) -> u64,
    pub submit_cover_decode: unsafe extern "C" fn(u32, usize, *const c_char, *const u8, usize) -> bool,
    pub poll_cover_decode: unsafe extern "C" fn(
        *mut u32,
        *mut usize,
        *mut u32,
        *mut u32,
        *mut usize,
        *mut *mut u8,
    ) -> bool,
    pub set_usb_mtp_enabled: unsafe extern "C" fn(bool),
    pub poll_usb_mtp: unsafe extern "C" fn(
        *mut i32,
        *mut u32,
        *mut i32,
        *mut u64,
        *mut u64,
        *mut u32,
        *mut u32,
        *mut c_char,
        usize,
    ) -> bool,
    pub read_donor_npdm: unsafe extern "C" fn(u64, *mut usize) -> *mut u8,
    pub free_buf: unsafe extern "C" fn(*mut u8),
}

#[repr(C)]
pub struct CFrameInput {
    pub dt: f32,
    pub width: i32,
    pub height: i32,
    pub clock_hour: u8,
    pub clock_minute: u8,
    pub controllers_connected: u8,
    pub battery_percent: i8, // -1 if unknown
    pub charging: bool,
    pub is_handheld: bool,
    pub events: *const u8,
    pub event_count: usize,
    pub has_tap: bool,
    pub tap_x: f32,
    pub tap_y: f32,
    pub touch_down: bool,
    pub touch_x: f32,
    pub touch_y: f32,
}

struct CFsBridge(CFsVtable);
struct CSysBridge(CSysVtable);

fn cstr_buf(s: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity(s.len() + 1);
    b.extend_from_slice(s.as_bytes());
    b.push(0);
    b
}

unsafe extern "C" fn push_dir_entry(
    ctx: *mut c_void,
    name: *const c_char,
    is_dir: bool,
    size: u64,
) {
    if name.is_null() {
        return;
    }
    let out = &mut *(ctx as *mut Vec<DirEntry>);
    if let Ok(s) = CStr::from_ptr(name).to_str() {
        out.push(DirEntry {
            name: String::from(s),
            is_dir,
            size,
        });
    }
}

impl PlatformFs for CFsBridge {
    fn exists(&self, path: &str) -> bool {
        let p = cstr_buf(path);
        unsafe { (self.0.exists)(p.as_ptr() as *const c_char) }
    }
    fn is_dir(&self, path: &str) -> bool {
        let p = cstr_buf(path);
        unsafe { (self.0.is_dir)(p.as_ptr() as *const c_char) }
    }
    fn read_dir(&self, path: &str) -> Vec<DirEntry> {
        let p = cstr_buf(path);
        let mut out = Vec::new();
        unsafe {
            (self.0.read_dir)(
                p.as_ptr() as *const c_char,
                (&mut out as *mut Vec<DirEntry>) as *mut c_void,
                push_dir_entry,
            );
        }
        out
    }
    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        let p = cstr_buf(path);
        let mut len = 0usize;
        unsafe {
            let ptr = (self.0.read_file)(p.as_ptr() as *const c_char, &mut len);
            if ptr.is_null() {
                return None;
            }
            let data = core::slice::from_raw_parts(ptr, len).to_vec();
            (self.0.free_buf)(ptr);
            Some(data)
        }
    }
    fn read_range(&self, path: &str, offset: u64, len: usize) -> Option<Vec<u8>> {
        let p = cstr_buf(path);
        let mut got = 0usize;
        unsafe {
            let ptr = (self.0.read_range)(p.as_ptr() as *const c_char, offset, len, &mut got);
            if ptr.is_null() {
                return None;
            }
            let data = core::slice::from_raw_parts(ptr, got).to_vec();
            (self.0.free_buf)(ptr);
            Some(data)
        }
    }
    fn write_file(&self, path: &str, data: &[u8]) -> bool {
        let p = cstr_buf(path);
        unsafe { (self.0.write_file)(p.as_ptr() as *const c_char, data.as_ptr(), data.len()) }
    }
    fn create_dir_all(&self, path: &str) -> bool {
        let p = cstr_buf(path);
        unsafe { (self.0.create_dir_all)(p.as_ptr() as *const c_char) }
    }
    fn remove_file(&self, path: &str) -> bool {
        let p = cstr_buf(path);
        unsafe { (self.0.remove_file)(p.as_ptr() as *const c_char) }
    }
    fn remove_dir_all(&self, path: &str) -> bool {
        let p = cstr_buf(path);
        unsafe { (self.0.remove_dir_all)(p.as_ptr() as *const c_char) }
    }
    fn rename(&self, from: &str, to: &str) -> bool {
        let f = cstr_buf(from);
        let t = cstr_buf(to);
        unsafe { (self.0.rename)(f.as_ptr() as *const c_char, t.as_ptr() as *const c_char) }
    }
}

impl PlatformSys for CSysBridge {
    fn log(&self, msg: &str) {
        let b = cstr_buf(msg);
        unsafe { (self.0.log)(b.as_ptr() as *const c_char) }
    }
    fn current_program_id(&self) -> u64 {
        unsafe { (self.0.current_program_id)() }
    }
    fn launch_application(&self, title_id: u64) -> Result<(), String> {
        let rc = unsafe { (self.0.launch_application)(title_id) };
        if rc == 0 {
            Ok(())
        } else {
            Err(alloc::format!("appletRequestLaunchApplication failed: {rc:#x}"))
        }
    }
    fn launch_homebrew(&self, path: &str, argv: &str) -> Result<(), String> {
        let p = cstr_buf(path);
        let a = cstr_buf(argv);
        let rc = unsafe { (self.0.launch_homebrew)(p.as_ptr() as *const c_char, a.as_ptr() as *const c_char) };
        if rc == 0 {
            Ok(())
        } else {
            Err(alloc::format!("envSetNextLoad failed: {rc:#x}"))
        }
    }
    fn request_exit(&self) {
        unsafe { (self.0.request_exit)() }
    }
    fn start_unpack(&self, base_path: &str, update_path: Option<&str>, out_dir: &str) -> Result<(), String> {
        let b = cstr_buf(base_path);
        let u = update_path.map(cstr_buf);
        let o = cstr_buf(out_dir);
        let u_ptr = u.as_ref().map_or(core::ptr::null(), |v| v.as_ptr() as *const c_char);
        let rc = unsafe {
            (self.0.start_unpack)(b.as_ptr() as *const c_char, u_ptr, o.as_ptr() as *const c_char)
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(alloc::format!("Failed to start unpacker ({rc})"))
        }
    }
    fn poll_unpack(&self) -> Option<UnpackStatus> {
        let mut st: i32 = 0;
        let mut done: u64 = 0;
        let mut total: u64 = 0;
        let mut phase_buf = [0u8; 64];
        let mut err_buf = [0u8; 256];
        let mut out_buf = [0u8; 512];
        let active = unsafe {
            (self.0.poll_unpack)(
                &mut st,
                &mut done,
                &mut total,
                phase_buf.as_mut_ptr() as *mut c_char,
                phase_buf.len(),
                err_buf.as_mut_ptr() as *mut c_char,
                err_buf.len(),
                out_buf.as_mut_ptr() as *mut c_char,
                out_buf.len(),
            )
        };
        if !active {
            return None;
        }
        let state = match st {
            1 => UnpackState::Running,
            2 => UnpackState::Done,
            3 => UnpackState::Failed,
            4 => UnpackState::Cancelled,
            _ => UnpackState::Idle,
        };
        let to_str = |buf: &[u8]| -> String {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            String::from(core::str::from_utf8(&buf[..end]).unwrap_or(""))
        };
        Some(UnpackStatus {
            state,
            bytes_done: done,
            bytes_total: total,
            phase: to_str(&phase_buf),
            error: to_str(&err_buf),
            out_dir: to_str(&out_buf),
        })
    }
    fn cancel_unpack(&self) {
        unsafe { (self.0.cancel_unpack)() }
    }
    fn pick_donor_tid(&self, game_tid: u64, is_switch2: bool) -> Option<Result<u64, String>> {
        let tid = unsafe { (self.0.pick_donor_tid)(game_tid, is_switch2) };
        if tid != 0 {
            Some(Ok(tid))
        } else if is_switch2 || (game_tid >> 56) == 0x04 {
            Some(Err(String::from(
                "No installed Switch 2 donor title found on console/SD",
            )))
        } else {
            Some(Err(String::from(
                "No installed Switch 1 donor title found (install any Switch 1 title or free demo)",
            )))
        }
    }
    fn supports_async_cover_decode(&self) -> bool {
        true
    }
    fn submit_cover_decode(
        &self,
        gen: u32,
        slot: usize,
        path: Option<&str>,
        embedded: Option<&[u8]>,
    ) -> bool {
        let p = path.map(cstr_buf);
        let p_ptr = p.as_ref().map_or(core::ptr::null(), |v| v.as_ptr() as *const c_char);
        let (e_ptr, e_len) = embedded.map_or((core::ptr::null(), 0), |b| (b.as_ptr(), b.len()));
        unsafe { (self.0.submit_cover_decode)(gen, slot, p_ptr, e_ptr, e_len) }
    }
    fn poll_cover_decode(&self) -> Option<(u32, usize, Option<kanso_core::image::RgbaImage>)> {
        let mut gen = 0u32;
        let mut slot = 0usize;
        let mut w = 0u32;
        let mut h = 0u32;
        let mut len = 0usize;
        let mut ptr: *mut u8 = core::ptr::null_mut();
        let ready = unsafe {
            (self.0.poll_cover_decode)(&mut gen, &mut slot, &mut w, &mut h, &mut len, &mut ptr)
        };
        if !ready {
            return None;
        }
        let img = if !ptr.is_null() && w > 0 && h > 0 && len == (w as usize) * (h as usize) * 4 {
            let pixels = unsafe { core::slice::from_raw_parts(ptr, len).to_vec() };
            unsafe { free(ptr as *mut c_void) };
            Some(kanso_core::image::RgbaImage {
                width: w,
                height: h,
                pixels,
            })
        } else {
            if !ptr.is_null() {
                unsafe { free(ptr as *mut c_void) };
            }
            None
        };
        Some((gen, slot, img))
    }
    fn set_usb_mtp_enabled(&self, enabled: bool) {
        unsafe { (self.0.set_usb_mtp_enabled)(enabled) }
    }
    fn poll_usb_mtp(&self) -> UsbMtpStatus {
        let mut st: i32 = 0;
        let mut speed_mps: u32 = 0;
        let mut dir_i: i32 = 0;
        let mut done: u64 = 0;
        let mut total: u64 = 0;
        let mut speed_kbs: u32 = 0;
        let mut files_received: u32 = 0;
        let mut name_buf = [0u8; 192];
        let active = unsafe {
            (self.0.poll_usb_mtp)(
                &mut st,
                &mut speed_mps,
                &mut dir_i,
                &mut done,
                &mut total,
                &mut speed_kbs,
                &mut files_received,
                name_buf.as_mut_ptr() as *mut c_char,
                name_buf.len(),
            )
        };
        if !active {
            return UsbMtpStatus::default();
        }
        let state = match st {
            1 => UsbMtpState::Starting,
            2 => UsbMtpState::WaitingCable,
            3 => UsbMtpState::Connected,
            4 => UsbMtpState::Session,
            5 => UsbMtpState::Transferring,
            6 => UsbMtpState::Error,
            _ => UsbMtpState::Off,
        };
        let dir = match dir_i {
            1 => UsbMtpDir::ToPc,
            2 => UsbMtpDir::ToSwitch,
            3 => UsbMtpDir::Copy,
            _ => UsbMtpDir::None,
        };
        let end = name_buf.iter().position(|&b| b == 0).unwrap_or(name_buf.len());
        let name = String::from(core::str::from_utf8(&name_buf[..end]).unwrap_or(""));
        UsbMtpStatus {
            state,
            speed_mps,
            dir,
            done,
            total,
            speed_kbs,
            files_received,
            name,
        }
    }
    fn read_donor_npdm(&self, donor_tid: u64) -> Option<Vec<u8>> {
        let mut len = 0usize;
        unsafe {
            let ptr = (self.0.read_donor_npdm)(donor_tid, &mut len);
            if ptr.is_null() {
                return None;
            }
            let data = if len > 0 {
                Some(core::slice::from_raw_parts(ptr, len).to_vec())
            } else {
                None
            };
            (self.0.free_buf)(ptr);
            data
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn kanso_decode_image_rgba(
    bytes: *const u8,
    len: usize,
    out_w: *mut u32,
    out_h: *mut u32,
    out_len: *mut usize,
) -> *mut u8 {
    if bytes.is_null() || len == 0 || out_w.is_null() || out_h.is_null() || out_len.is_null() {
        return core::ptr::null_mut();
    }
    let slice = core::slice::from_raw_parts(bytes, len);
    let Some(img) = kanso_core::image::RgbaImage::decode(slice) else {
        return core::ptr::null_mut();
    };
    let byte_len = img.pixels.len();
    if byte_len == 0 {
        return core::ptr::null_mut();
    }
    let ptr = malloc(byte_len) as *mut u8;
    if ptr.is_null() {
        return core::ptr::null_mut();
    }
    core::ptr::copy_nonoverlapping(img.pixels.as_ptr(), ptr, byte_len);
    *out_w = img.width;
    *out_h = img.height;
    *out_len = byte_len;
    ptr
}

pub struct SwitchContext {
    app: KansoApp,
    renderer: GlRenderer,
    fs: CFsBridge,
    sys: CSysBridge,
}

#[no_mangle]
pub unsafe extern "C" fn kanso_create(
    fs_vt: *const CFsVtable,
    sys_vt: *const CSysVtable,
    gl_api: *const GlApi,
) -> *mut SwitchContext {
    let fs = CFsBridge(*fs_vt);
    let sys = CSysBridge(*sys_vt);
    let renderer = GlRenderer::new(*gl_api);
    let app = KansoApp::new_deferred(&sys, false);
    Box::into_raw(Box::new(SwitchContext {
        app,
        renderer,
        fs,
        sys,
    }))
}

#[no_mangle]
pub unsafe extern "C" fn kanso_frame(ctx: *mut SwitchContext, input: *const CFrameInput) {
    if ctx.is_null() || input.is_null() {
        return;
    }
    let ctx = &mut *ctx;
    let inp = &*input;

    let mut events = Vec::new();
    if !inp.events.is_null() && inp.event_count > 0 {
        for &code in core::slice::from_raw_parts(inp.events, inp.event_count) {
            if let Some(ev) = match code {
                1 => Some(InputAction::Left),
                2 => Some(InputAction::Right),
                3 => Some(InputAction::Up),
                4 => Some(InputAction::Down),
                5 => Some(InputAction::Activate),
                6 => Some(InputAction::Back),
                7 => Some(InputAction::Options),
                8 => Some(InputAction::Play),
                9 => Some(InputAction::PrevTab),
                10 => Some(InputAction::NextTab),
                11 => Some(InputAction::QuickMenu),
                12 => Some(InputAction::Menu),
                _ => None,
            } {
                events.push(ev);
            }
        }
    }

    let frame_input = FrameInput {
        dt: inp.dt,
        width: inp.width as f32,
        height: inp.height as f32,
        clock_hour: inp.clock_hour,
        clock_minute: inp.clock_minute,
        controllers_connected: inp.controllers_connected,
        battery_percent: if inp.battery_percent >= 0 {
            Some(inp.battery_percent as u8)
        } else {
            None
        },
        charging: inp.charging,
        is_handheld: inp.is_handheld,
        events,
        tap: if inp.has_tap {
            Some((inp.tap_x, inp.tap_y))
        } else {
            None
        },
        touch: if inp.touch_down {
            Some((inp.touch_x, inp.touch_y))
        } else {
            None
        },
    };

    ctx.app.update(&frame_input, &ctx.fs, &ctx.sys);
    if let Some(total) = ctx.app.pending_texture_reset.take() {
        ctx.renderer.reserve_texture_slots(total);
    }
    for (slot, img) in ctx.app.pending_texture_uploads.drain(..) {
        ctx.renderer.upload_texture_slot(slot, &img);
    }
    if ctx.app.textures_dirty {
        ctx.renderer.reset_textures();
        let texs = ctx.renderer.sync_textures(&ctx.app.cover_images);
        ctx.app.apply_synced_textures(texs);
    }
    ctx.renderer
        .render(&ctx.app.draw_list, &mut ctx.app.fonts, inp.width, inp.height, 0);
}

#[no_mangle]
pub unsafe extern "C" fn kanso_is_ready(ctx: *const SwitchContext) -> bool {
    if ctx.is_null() {
        return true;
    }
    (&*ctx).app.is_startup_ready()
}

#[no_mangle]
pub unsafe extern "C" fn kanso_destroy(ctx: *mut SwitchContext) {
    if !ctx.is_null() {
        drop(Box::from_raw(ctx));
    }
}
