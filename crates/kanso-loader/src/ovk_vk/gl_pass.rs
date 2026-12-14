//! Switch 2 OpenGL / OpenGL ES / EGL passthrough via Mesa Zink (`libouncevk-gl.so.1`).
//!
//! Switch 1 OpenGL games bundle Switch 1's proprietary Maxwell GL driver (`opengl.nss`)
//! and resolve `egl*` + `gl*` entry points dynamically or through ExeFS relocations.
//! Kanso intercepts `egl*` in the module linker, loads `libouncevk-gl.so.1` lazily on the
//! big driver stack under `SHIM_LOCK`, routes `glGetProcAddress` / `eglGetProcAddress`
//! results through [`crate::ovk_vk::guard_thunk::guard`], and bridges presents/captures
//! to Kanso's watchdog and screenshot hooks.

#![allow(dead_code, non_snake_case)]

use alloc::format;
use alloc::vec;
use core::ffi::{c_char, c_void};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::elf_link::Linker;
use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, dlerror, dlopen, dlsym, nwindowGetDefault,
    nwindowSetModeDimensions, setenv, RTLD_NOW,
};
use crate::ovk_vk::guard_thunk::guard;
use crate::ovk_vk::pass_capture::wanted_locked;
use crate::ovk_vk::pass_present::bump_pass_present_count;
use crate::ovk_vk::present::write_bmp24_locked;
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_locked};
use crate::shims::fs::cstr_bytes;
use crate::shims::run_logs;
use crate::splash::close as splash_close;
use crate::svc::kanso_call_on_big_stack;

const EGL_DEFAULT_DISPLAY: *mut c_void = null_mut();
const EGL_NO_DISPLAY: *mut c_void = null_mut();
const EGL_FALSE: u32 = 0;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_WIDTH: i32 = 0x3057;
const EGL_NONE: i32 = 0x3038;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;

/// `0` = untried, `1` = load failed, `>1` = `dlopen` handle.
static GL_LIB: AtomicUsize = AtomicUsize::new(0);
static FN_GET_DISPLAY: AtomicUsize = AtomicUsize::new(0);
static FN_INITIALIZE: AtomicUsize = AtomicUsize::new(0);
static FN_CHOOSE_CONFIG: AtomicUsize = AtomicUsize::new(0);
static FN_CREATE_WIN_SURF: AtomicUsize = AtomicUsize::new(0);
static FN_CREATE_PLAT_WIN_SURF: AtomicUsize = AtomicUsize::new(0);
static FN_CREATE_CTX: AtomicUsize = AtomicUsize::new(0);
static FN_MAKE_CURRENT: AtomicUsize = AtomicUsize::new(0);
static FN_SWAP_BUFFERS: AtomicUsize = AtomicUsize::new(0);
static FN_GET_PROC_ADDR: AtomicUsize = AtomicUsize::new(0);
static FN_QUERY_SURFACE: AtomicUsize = AtomicUsize::new(0);
static FN_GET_ERROR: AtomicUsize = AtomicUsize::new(0);
static FN_GL_READ_PIXELS: AtomicUsize = AtomicUsize::new(0);

static LOGGED_DISPLAY: AtomicBool = AtomicBool::new(false);
static LOGGED_INIT: AtomicBool = AtomicBool::new(false);
static LOGGED_CFG: AtomicBool = AtomicBool::new(false);
static LOGGED_SURF: AtomicBool = AtomicBool::new(false);
static LOGGED_CTX: AtomicBool = AtomicBool::new(false);
static LOGGED_MC: AtomicBool = AtomicBool::new(false);
static FIRST_PRES_LOGGED: AtomicBool = AtomicBool::new(false);
static MODE_SET_ONCE: AtomicBool = AtomicBool::new(false);

struct GlPerfState {
    w0: u64,
    last_tick: u64,
    max_dt: u64,
    swap_ticks: u64,
    frames: u32,
}

impl GlPerfState {
    const fn new() -> Self {
        Self { w0: 0, last_tick: 0, max_dt: 0, swap_ticks: 0, frames: 0 }
    }
}

static GL_PERF: SpinLock<GlPerfState> = SpinLock::new_ranked(GlPerfState::new(), "GL_PERF", 35);
static GL_FRAMES_TOTAL: AtomicU64 = AtomicU64::new(0);

fn on_big_stack() -> bool {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let sp: usize;
        // SAFETY: reads the stack pointer only.
        unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags)) };
        let base = core::ptr::addr_of!(crate::svc::kanso_nvk_stack) as usize;
        sp >= base && sp <= base + (1 << 20)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        false
    }
}

unsafe fn call_driver_locked(trampoline: unsafe extern "C" fn(*mut c_void), ctx: *mut c_void) {
    if on_big_stack() {
        trampoline(ctx);
    } else {
        kanso_call_on_big_stack(trampoline, ctx);
    }
}

macro_rules! call_fn_locked {
    ($fp:expr, ($($arg:ident : $ty:ty = $val:expr),*), $ret:ty, $def:expr) => {{
        #[repr(C)]
        struct Ctx {
            fp: usize,
            $($arg: $ty,)*
            out: $ret,
        }
        unsafe extern "C" fn tramp(p: *mut c_void) {
            let c = &mut *(p as *mut Ctx);
            let f: unsafe extern "C" fn($($ty),*) -> $ret = core::mem::transmute(c.fp);
            c.out = f($(c.$arg),*);
        }
        let mut ctx = Ctx { fp: $fp, $($arg: $val,)* out: $def };
        call_driver_locked(tramp, &mut ctx as *mut _ as *mut c_void);
        ctx.out
    }};
}

macro_rules! egl_fwd {
    ($fn_name:ident, $sym:literal, ($($arg:ident : $ty:ty),*), $ret:ty, $def:expr) => {
        unsafe extern "C" fn $fn_name($($arg: $ty),*) -> $ret {
            static SLOT: AtomicUsize = AtomicUsize::new(0);
            let g = kanso_shims_tls_enter();
            let fp = resolve_cached_sym_locked(&SLOT, $sym);
            if fp == 0 {
                kanso_shims_tls_exit(g);
                return $def;
            }
            let out = call_fn_locked!(fp, ($($arg : $ty = $arg),*), $ret, $def);
            kanso_shims_tls_exit(g);
            out
        }
    };
}

unsafe fn dlsym_locked(handle: *mut c_void, name: *const c_char) -> usize {
    if handle.is_null() || name.is_null() {
        return 0;
    }
    #[repr(C)]
    struct Ctx {
        handle: *mut c_void,
        name: *const c_char,
        sym: *mut c_void,
    }
    unsafe extern "C" fn tramp(p: *mut c_void) {
        let c = &mut *(p as *mut Ctx);
        c.sym = dlsym(c.handle, c.name);
    }
    let mut ctx = Ctx { handle, name, sym: null_mut() };
    call_driver_locked(tramp, &mut ctx as *mut _ as *mut c_void);
    ctx.sym as usize
}

unsafe fn resolve_cached_sym_locked(slot: &AtomicUsize, name: &'static core::ffi::CStr) -> usize {
    let cur = slot.load(Ordering::Acquire);
    if cur != 0 {
        return cur;
    }
    let handle = ensure_gl_driver_locked();
    if handle.is_null() {
        return 0;
    }
    let addr = dlsym_locked(handle, name.as_ptr());
    if addr != 0 {
        slot.store(addr, Ordering::Release);
    }
    addr
}

unsafe fn dlopen_locked(name: *const c_char) -> *mut c_void {
    #[repr(C)]
    struct Ctx {
        name: *const c_char,
        handle: *mut c_void,
    }
    unsafe extern "C" fn tramp(p: *mut c_void) {
        let c = &mut *(p as *mut Ctx);
        c.handle = dlopen(c.name, RTLD_NOW);
    }
    let mut ctx = Ctx { name, handle: null_mut() };
    call_driver_locked(tramp, &mut ctx as *mut _ as *mut c_void);
    ctx.handle
}

unsafe fn ensure_gl_driver_locked() -> *mut c_void {
    let st = GL_LIB.load(Ordering::Acquire);
    if st > 1 {
        return st as *mut c_void;
    }
    if st == 1 {
        return null_mut();
    }
    splash_close();
    setenv(c"MESA_LOG".as_ptr(), c"file".as_ptr(), 1);
    let mesa_log = run_logs::path(run_logs::MESA_LOG);
    setenv(c"MESA_LOG_FILE".as_ptr(), mesa_log.as_ptr(), 1);
    setenv(c"MESA_LOG_LEVEL".as_ptr(), c"info".as_ptr(), 1);
    crate::ovk_vk::init::apply_shader_cache_size_locked();

    let mut handle = dlopen_locked(c"libouncevk-gl.so.1".as_ptr());
    if handle.is_null() {
        handle = dlopen_locked(c"sdmc:/switch/kanso/libouncevk-gl.so.1".as_ptr());
    }
    if handle.is_null() {
        GL_LIB.store(1, Ordering::Release);
        let err_p = dlerror();
        let err_s = if err_p.is_null() {
            "unknown dlerror"
        } else {
            core::str::from_utf8(cstr_bytes(err_p, 256)).unwrap_or("non-utf8 dlerror")
        };
        log_rust_locked(format_args!("[gl-pass] dlopen(libouncevk-gl.so.1) failed: {err_s}"));
        return null_mut();
    }
    GL_LIB.store(handle as usize, Ordering::Release);
    FN_GET_DISPLAY.store(dlsym_locked(handle, c"eglGetDisplay".as_ptr()), Ordering::Release);
    FN_INITIALIZE.store(dlsym_locked(handle, c"eglInitialize".as_ptr()), Ordering::Release);
    FN_CHOOSE_CONFIG.store(dlsym_locked(handle, c"eglChooseConfig".as_ptr()), Ordering::Release);
    FN_CREATE_WIN_SURF.store(dlsym_locked(handle, c"eglCreateWindowSurface".as_ptr()), Ordering::Release);
    FN_CREATE_PLAT_WIN_SURF.store(dlsym_locked(handle, c"eglCreatePlatformWindowSurface".as_ptr()), Ordering::Release);
    FN_CREATE_CTX.store(dlsym_locked(handle, c"eglCreateContext".as_ptr()), Ordering::Release);
    FN_MAKE_CURRENT.store(dlsym_locked(handle, c"eglMakeCurrent".as_ptr()), Ordering::Release);
    FN_SWAP_BUFFERS.store(dlsym_locked(handle, c"eglSwapBuffers".as_ptr()), Ordering::Release);
    FN_GET_PROC_ADDR.store(dlsym_locked(handle, c"eglGetProcAddress".as_ptr()), Ordering::Release);
    FN_QUERY_SURFACE.store(dlsym_locked(handle, c"eglQuerySurface".as_ptr()), Ordering::Release);
    FN_GET_ERROR.store(dlsym_locked(handle, c"eglGetError".as_ptr()), Ordering::Release);
    FN_GL_READ_PIXELS.store(dlsym_locked(handle, c"glReadPixels".as_ptr()), Ordering::Release);
    log_rust_locked(format_args!("[gl-pass] loaded libouncevk-gl.so.1 handle=0x{:x}", handle as usize));
    handle
}

unsafe fn call_egl_get_error_locked() -> i32 {
    let fp = FN_GET_ERROR.load(Ordering::Acquire);
    if fp == 0 {
        0
    } else {
        call_fn_locked!(fp, (), i32, 0)
    }
}

unsafe fn call_egl_query_surface_locked(dpy: *mut c_void, surf: *mut c_void, attr: i32, val: *mut i32) -> u32 {
    let fp = FN_QUERY_SURFACE.load(Ordering::Acquire);
    if fp == 0 {
        EGL_FALSE
    } else {
        call_fn_locked!(
            fp,
            (dpy: *mut c_void = dpy, surf: *mut c_void = surf, attr: i32 = attr, val: *mut i32 = val),
            u32,
            EGL_FALSE
        )
    }
}

unsafe extern "C" fn pass_eglGetDisplay(display_id: *mut c_void) -> *mut c_void {
    let g = kanso_shims_tls_enter();
    if ensure_gl_driver_locked().is_null() {
        kanso_shims_tls_exit(g);
        return EGL_NO_DISPLAY;
    }
    let fp = FN_GET_DISPLAY.load(Ordering::Acquire);
    let dpy = if fp == 0 {
        EGL_NO_DISPLAY
    } else {
        call_fn_locked!(fp, (id: *mut c_void = EGL_DEFAULT_DISPLAY), *mut c_void, EGL_NO_DISPLAY)
    };
    kanso_shims_tls_exit(g);
    if !LOGGED_DISPLAY.swap(true, Ordering::Relaxed) {
        log_rust(format_args!("[gl-pass] eglGetDisplay(0x{:x}) -> 0x{:x}", display_id as usize, dpy as usize));
    }
    dpy
}

unsafe extern "C" fn pass_eglGetPlatformDisplay(
    platform: u32,
    native_display: *mut c_void,
    _attrib_list: *const isize,
) -> *mut c_void {
    let dpy = pass_eglGetDisplay(EGL_DEFAULT_DISPLAY);
    log_rust(format_args!(
        "[gl-pass] eglGetPlatformDisplay(plat=0x{:x}, disp=0x{:x}) -> 0x{:x}",
        platform,
        native_display as usize,
        dpy as usize
    ));
    dpy
}

unsafe extern "C" fn pass_eglInitialize(dpy: *mut c_void, major: *mut i32, minor: *mut i32) -> u32 {
    let g = kanso_shims_tls_enter();
    if ensure_gl_driver_locked().is_null() {
        kanso_shims_tls_exit(g);
        return EGL_FALSE;
    }
    let fp = FN_INITIALIZE.load(Ordering::Acquire);
    if fp == 0 {
        kanso_shims_tls_exit(g);
        return EGL_FALSE;
    }
    let (mut mj, mut mn) = (0i32, 0i32);
    let mj_p = if major.is_null() { &mut mj } else { major };
    let mn_p = if minor.is_null() { &mut mn } else { minor };
    let ok = call_fn_locked!(fp, (dpy: *mut c_void = dpy, mj: *mut i32 = mj_p, mn: *mut i32 = mn_p), u32, EGL_FALSE);
    let err = if ok == EGL_FALSE { call_egl_get_error_locked() } else { 0x3000 };
    let (rmj, rmn) = (*mj_p, *mn_p);
    kanso_shims_tls_exit(g);
    if !LOGGED_INIT.swap(true, Ordering::Relaxed) {
        log_rust(format_args!("[gl-pass] eglInitialize -> ok={} ver={}.{} err=0x{:x}", ok, rmj, rmn, err));
    }
    ok
}

unsafe extern "C" fn pass_eglChooseConfig(
    dpy: *mut c_void,
    attrib_list: *const i32,
    configs: *mut *mut c_void,
    config_size: i32,
    num_config: *mut i32,
) -> u32 {
    let g = kanso_shims_tls_enter();
    let fp = FN_CHOOSE_CONFIG.load(Ordering::Acquire);
    if fp == 0 {
        kanso_shims_tls_exit(g);
        return EGL_FALSE;
    }
    let mut dummy_n = 0i32;
    let out_n = if num_config.is_null() { &mut dummy_n } else { num_config };
    let ok = call_fn_locked!(
        fp,
        (dpy: *mut c_void = dpy, att: *const i32 = attrib_list, cfgs: *mut *mut c_void = configs, sz: i32 = config_size, n: *mut i32 = out_n),
        u32,
        EGL_FALSE
    );
    let ncfg_val = *out_n;
    let err = if ok == EGL_FALSE || ncfg_val == 0 { call_egl_get_error_locked() } else { 0x3000 };
    kanso_shims_tls_exit(g);
    if !LOGGED_CFG.swap(true, Ordering::Relaxed) || ok == EGL_FALSE || ncfg_val == 0 {
        log_rust(format_args!(
            "[gl-pass] eglChooseConfig -> ok={} ncfg={} req_sz={} err=0x{:x}",
            ok, ncfg_val, config_size, err
        ));
        if (ok == EGL_FALSE || ncfg_val == 0) && !attrib_list.is_null() {
            for i in 0..12 {
                let k = *attrib_list.add(i * 2);
                if k == EGL_NONE {
                    break;
                }
                log_rust(format_args!("[gl-pass]   attr[{}]: 0x{:x} = 0x{:x}", i, k, *attrib_list.add(i * 2 + 1)));
            }
        }
    }
    ok
}

unsafe fn normalize_native_win_locked(win: *mut c_void) -> *mut c_void {
    let nw = if win.is_null() { nwindowGetDefault() as *mut c_void } else { win };
    if !nw.is_null() && !MODE_SET_ONCE.swap(true, Ordering::Relaxed) {
        let _ = nwindowSetModeDimensions(nw as *mut _, 1280, 720, 1920, 1080);
    }
    nw
}

unsafe extern "C" fn pass_eglCreateWindowSurface(
    dpy: *mut c_void,
    cfg: *mut c_void,
    win: *mut c_void,
    attrib_list: *const i32,
) -> *mut c_void {
    let g = kanso_shims_tls_enter();
    let fp = FN_CREATE_WIN_SURF.load(Ordering::Acquire);
    if fp == 0 {
        kanso_shims_tls_exit(g);
        return null_mut();
    }
    let nw = normalize_native_win_locked(win);
    let mut surf = call_fn_locked!(
        fp,
        (dpy: *mut c_void = dpy, cfg: *mut c_void = cfg, nw: *mut c_void = nw, att: *const i32 = attrib_list),
        *mut c_void,
        null_mut()
    );
    let mut retried = false;
    if surf.is_null() && !attrib_list.is_null() {
        retried = true;
        surf = call_fn_locked!(
            fp,
            (dpy: *mut c_void = dpy, cfg: *mut c_void = cfg, nw: *mut c_void = nw, att: *const i32 = null()),
            *mut c_void,
            null_mut()
        );
    }
    let (mut sw, mut sh) = (0i32, 0i32);
    if !surf.is_null() {
        let _ = call_egl_query_surface_locked(dpy, surf, EGL_WIDTH, &mut sw);
        let _ = call_egl_query_surface_locked(dpy, surf, EGL_HEIGHT, &mut sh);
    }
    let err = if surf.is_null() { call_egl_get_error_locked() } else { 0x3000 };
    kanso_shims_tls_exit(g);
    if !LOGGED_SURF.swap(true, Ordering::Relaxed) || surf.is_null() {
        log_rust(format_args!(
            "[gl-pass] eglCreateWindowSurface(nw=0x{:x}, retried={}) -> surf=0x{:x} {}x{} err=0x{:x}",
            nw as usize, retried as u8, surf as usize, sw, sh, err
        ));
    }
    surf
}

unsafe extern "C" fn pass_eglCreatePlatformWindowSurface(
    dpy: *mut c_void,
    cfg: *mut c_void,
    win: *mut c_void,
    attrib_list: *const isize,
) -> *mut c_void {
    let g = kanso_shims_tls_enter();
    let fp = FN_CREATE_PLAT_WIN_SURF.load(Ordering::Acquire);
    if fp == 0 {
        kanso_shims_tls_exit(g);
        return pass_eglCreateWindowSurface(dpy, cfg, win, null());
    }
    let nw = normalize_native_win_locked(win);
    let mut surf = call_fn_locked!(
        fp,
        (dpy: *mut c_void = dpy, cfg: *mut c_void = cfg, nw: *mut c_void = nw, att: *const isize = attrib_list),
        *mut c_void,
        null_mut()
    );
    if surf.is_null() && !attrib_list.is_null() {
        surf = call_fn_locked!(
            fp,
            (dpy: *mut c_void = dpy, cfg: *mut c_void = cfg, nw: *mut c_void = nw, att: *const isize = null()),
            *mut c_void,
            null_mut()
        );
    }
    kanso_shims_tls_exit(g);
    surf
}

unsafe extern "C" fn pass_eglCreateContext(
    dpy: *mut c_void,
    cfg: *mut c_void,
    share_ctx: *mut c_void,
    attrib_list: *const i32,
) -> *mut c_void {
    let g = kanso_shims_tls_enter();
    let fp = FN_CREATE_CTX.load(Ordering::Acquire);
    if fp == 0 {
        kanso_shims_tls_exit(g);
        return null_mut();
    }
    let ctx = call_fn_locked!(
        fp,
        (dpy: *mut c_void = dpy, cfg: *mut c_void = cfg, sh: *mut c_void = share_ctx, att: *const i32 = attrib_list),
        *mut c_void,
        null_mut()
    );
    let err = if ctx.is_null() { call_egl_get_error_locked() } else { 0x3000 };
    kanso_shims_tls_exit(g);
    if !LOGGED_CTX.swap(true, Ordering::Relaxed) || ctx.is_null() {
        log_rust(format_args!("[gl-pass] eglCreateContext -> ctx=0x{:x} err=0x{:x}", ctx as usize, err));
    }
    ctx
}

unsafe extern "C" fn pass_eglMakeCurrent(
    dpy: *mut c_void,
    draw: *mut c_void,
    read: *mut c_void,
    ctx_arg: *mut c_void,
) -> u32 {
    let g = kanso_shims_tls_enter();
    let fp = FN_MAKE_CURRENT.load(Ordering::Acquire);
    if fp == 0 {
        kanso_shims_tls_exit(g);
        return EGL_FALSE;
    }
    let ok = call_fn_locked!(
        fp,
        (dpy: *mut c_void = dpy, dr: *mut c_void = draw, rd: *mut c_void = read, c: *mut c_void = ctx_arg),
        u32,
        EGL_FALSE
    );
    let err = if ok == EGL_FALSE { call_egl_get_error_locked() } else { 0x3000 };
    kanso_shims_tls_exit(g);
    if !LOGGED_MC.swap(true, Ordering::Relaxed) || ok == EGL_FALSE {
        log_rust(format_args!("[gl-pass] eglMakeCurrent -> ok={} err=0x{:x}", ok, err));
    }
    ok
}

/// Flips bottom-up `glReadPixels` rows to top-down order so `write_bmp24_locked` emits upright images.
fn flip_rgba_rows_in_place(pixels: &mut [u8], w: usize, h: usize) {
    let stride = w.saturating_mul(4);
    if stride == 0 || h < 2 || pixels.len() < stride.saturating_mul(h) {
        return;
    }
    for y in 0..(h / 2) {
        let top_off = y * stride;
        let bot_off = (h - 1 - y) * stride;
        let (head, tail) = pixels.split_at_mut(bot_off);
        head[top_off..top_off + stride].swap_with_slice(&mut tail[..stride]);
    }
}

unsafe fn capture_gl_frame_locked(dpy: *mut c_void, surf: *mut c_void, present: u32, series: u32) {
    let rp_fp = FN_GL_READ_PIXELS.load(Ordering::Acquire);
    if rp_fp == 0 {
        return;
    }
    let (mut w, mut h) = (0i32, 0i32);
    let _ = call_egl_query_surface_locked(dpy, surf, EGL_WIDTH, &mut w);
    let _ = call_egl_query_surface_locked(dpy, surf, EGL_HEIGHT, &mut h);
    if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
        return;
    }
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    let _ = call_fn_locked!(
        rp_fp,
        (x: i32 = 0, y: i32 = 0, w: i32 = w, h: i32 = h, fmt: u32 = GL_RGBA, ty: u32 = GL_UNSIGNED_BYTE, buf: *mut c_void = pixels.as_mut_ptr() as *mut c_void),
        u8,
        0
    );
    flip_rgba_rows_in_place(&mut pixels, w as usize, h as usize);
    let name = if series == 0 {
        format!("{}\0", run_logs::path(run_logs::FRAME).as_str())
    } else {
        format!("{}\0", run_logs::path(&format!("frame_{}.bmp", series)).as_str())
    };
    let saved = write_bmp24_locked(
        run_logs::path("frame.tmp").as_bytes_with_nul(),
        name.as_bytes(),
        pixels.as_ptr(),
        w,
        h,
        false,
    );
    log_rust_locked(format_args!(
        "[gl-pass] frame picture of present #{} -> {} ({}x{}) saved={}",
        present,
        name.trim_end_matches('\0'),
        w,
        h,
        saved as u8
    ));
}

unsafe extern "C" fn pass_eglSwapBuffers(dpy: *mut c_void, surf: *mut c_void) -> u32 {
    let t0 = arm_get_system_tick();
    let g = kanso_shims_tls_enter();
    let next_present = bump_pass_present_count();
    if next_present == 1 && !FIRST_PRES_LOGGED.swap(true, Ordering::Relaxed) {
        log_rust_locked(format_args!("[gl-pass] present #1 enter"));
    }
    if let Some(series) = wanted_locked(next_present) {
        capture_gl_frame_locked(dpy, surf, next_present, series);
    }
    let fp = FN_SWAP_BUFFERS.load(Ordering::Acquire);
    let ok = if fp == 0 {
        EGL_FALSE
    } else {
        call_fn_locked!(fp, (dpy: *mut c_void = dpy, surf: *mut c_void = surf), u32, EGL_FALSE)
    };
    kanso_shims_tls_exit(g);

    let now = arm_get_system_tick();
    let freq = arm_get_system_tick_freq().max(1);
    let swap_dt = now.saturating_sub(t0);
    let total = GL_FRAMES_TOTAL.fetch_add(1, Ordering::Relaxed) + 1;
    let sample = {
        let mut p = GL_PERF.lock();
        if p.w0 == 0 {
            p.w0 = now;
            p.last_tick = now;
            None
        } else {
            p.max_dt = p.max_dt.max(now.saturating_sub(p.last_tick));
            p.last_tick = now;
            p.swap_ticks += swap_dt;
            p.frames += 1;
            let win = now.saturating_sub(p.w0);
            if win >= freq * 5 {
                let n = f64::from(p.frames);
                let fps = n * (freq as f64) / (win as f64);
                let max_ms = (p.max_dt as f64) * 1000.0 / (freq as f64);
                let swap_ms = (p.swap_ticks as f64) * 1000.0 / (n * freq as f64);
                let fr = p.frames;
                p.w0 = now;
                p.frames = 0;
                p.max_dt = 0;
                p.swap_ticks = 0;
                Some((fps, fr, max_ms, swap_ms))
            } else {
                None
            }
        }
    };
    if let Some((fps, frames, max_ms, swap_ms)) = sample {
        log_rust(format_args!(
            "[gl-pass] perf: fps={:.1} frames={} dt_max={:.1}ms swap={:.2}ms total={}",
            fps, frames, max_ms, swap_ms, total
        ));
    }
    ok
}

unsafe extern "C" fn pass_eglGetProcAddress(name: *const c_char) -> *mut c_void {
    if name.is_null() {
        return null_mut();
    }
    let nb = cstr_bytes(name, 128);
    let Ok(ns) = core::str::from_utf8(nb) else {
        return null_mut();
    };
    if let Some(addr) = egl_shim_addr(ns) {
        return addr as *mut c_void;
    }
    if ns == "eglGetPlatformDisplayEXT" {
        return pass_eglGetPlatformDisplay as *const () as *mut c_void;
    }
    let g = kanso_shims_tls_enter();
    let handle = ensure_gl_driver_locked();
    if handle.is_null() {
        kanso_shims_tls_exit(g);
        return null_mut();
    }
    let gp = FN_GET_PROC_ADDR.load(Ordering::Acquire);
    let mut raw_addr = if gp != 0 {
        call_fn_locked!(gp, (name: *const c_char = name), *mut c_void, null_mut()) as usize
    } else {
        0
    };
    if raw_addr == 0 {
        raw_addr = dlsym_locked(handle, name);
    }
    let guarded_addr = if raw_addr != 0 { guard(nb, raw_addr) } else { 0 };
    kanso_shims_tls_exit(g);
    guarded_addr as *mut c_void
}

egl_fwd!(pass_eglBindAPI, c"eglBindAPI", (api: u32), u32, EGL_FALSE);
egl_fwd!(pass_eglQueryAPI, c"eglQueryAPI", (), u32, 0x30A0);
egl_fwd!(pass_eglGetError, c"eglGetError", (), i32, 0x3001);
egl_fwd!(pass_eglGetConfigs, c"eglGetConfigs", (dpy: *mut c_void, cfgs: *mut *mut c_void, sz: i32, n: *mut i32), u32, EGL_FALSE);
egl_fwd!(pass_eglGetConfigAttrib, c"eglGetConfigAttrib", (dpy: *mut c_void, cfg: *mut c_void, attr: i32, val: *mut i32), u32, EGL_FALSE);
egl_fwd!(pass_eglQueryString, c"eglQueryString", (dpy: *mut c_void, name: i32), *const c_char, null());
egl_fwd!(pass_eglQuerySurface, c"eglQuerySurface", (dpy: *mut c_void, s: *mut c_void, a: i32, v: *mut i32), u32, EGL_FALSE);
egl_fwd!(pass_eglQueryContext, c"eglQueryContext", (dpy: *mut c_void, c: *mut c_void, a: i32, v: *mut i32), u32, EGL_FALSE);
egl_fwd!(pass_eglSurfaceAttrib, c"eglSurfaceAttrib", (dpy: *mut c_void, s: *mut c_void, a: i32, v: i32), u32, EGL_FALSE);
egl_fwd!(pass_eglCreatePbufferSurface, c"eglCreatePbufferSurface", (dpy: *mut c_void, cfg: *mut c_void, att: *const i32), *mut c_void, null_mut());
egl_fwd!(pass_eglCreatePixmapSurface, c"eglCreatePixmapSurface", (dpy: *mut c_void, cfg: *mut c_void, px: *mut c_void, att: *const i32), *mut c_void, null_mut());
egl_fwd!(pass_eglCreatePlatformPixmapSurface, c"eglCreatePlatformPixmapSurface", (dpy: *mut c_void, cfg: *mut c_void, px: *mut c_void, att: *const isize), *mut c_void, null_mut());
egl_fwd!(pass_eglCreatePbufferFromClientBuffer, c"eglCreatePbufferFromClientBuffer", (dpy: *mut c_void, bt: u32, buf: *mut c_void, cfg: *mut c_void, att: *const i32), *mut c_void, null_mut());
egl_fwd!(pass_eglCopyBuffers, c"eglCopyBuffers", (dpy: *mut c_void, s: *mut c_void, t: *mut c_void), u32, EGL_FALSE);
egl_fwd!(pass_eglDestroySurface, c"eglDestroySurface", (dpy: *mut c_void, s: *mut c_void), u32, EGL_FALSE);
egl_fwd!(pass_eglDestroyContext, c"eglDestroyContext", (dpy: *mut c_void, c: *mut c_void), u32, EGL_FALSE);
egl_fwd!(pass_eglTerminate, c"eglTerminate", (dpy: *mut c_void), u32, EGL_FALSE);
egl_fwd!(pass_eglReleaseThread, c"eglReleaseThread", (), u32, EGL_FALSE);
egl_fwd!(pass_eglSwapInterval, c"eglSwapInterval", (dpy: *mut c_void, i: i32), u32, EGL_FALSE);
egl_fwd!(pass_eglWaitGL, c"eglWaitGL", (), u32, EGL_FALSE);
egl_fwd!(pass_eglWaitClient, c"eglWaitClient", (), u32, EGL_FALSE);
egl_fwd!(pass_eglWaitNative, c"eglWaitNative", (e: i32), u32, EGL_FALSE);
egl_fwd!(pass_eglGetCurrentContext, c"eglGetCurrentContext", (), *mut c_void, null_mut());
egl_fwd!(pass_eglGetCurrentDisplay, c"eglGetCurrentDisplay", (), *mut c_void, null_mut());
egl_fwd!(pass_eglGetCurrentSurface, c"eglGetCurrentSurface", (rd: i32), *mut c_void, null_mut());
egl_fwd!(pass_eglBindTexImage, c"eglBindTexImage", (dpy: *mut c_void, s: *mut c_void, b: i32), u32, EGL_FALSE);
egl_fwd!(pass_eglReleaseTexImage, c"eglReleaseTexImage", (dpy: *mut c_void, s: *mut c_void, b: i32), u32, EGL_FALSE);
egl_fwd!(pass_eglCreateSync, c"eglCreateSync", (dpy: *mut c_void, t: u32, att: *const isize), *mut c_void, null_mut());
egl_fwd!(pass_eglDestroySync, c"eglDestroySync", (dpy: *mut c_void, s: *mut c_void), u32, EGL_FALSE);
egl_fwd!(pass_eglClientWaitSync, c"eglClientWaitSync", (dpy: *mut c_void, s: *mut c_void, fl: i32, to: u64), i32, 0);
egl_fwd!(pass_eglGetSyncAttrib, c"eglGetSyncAttrib", (dpy: *mut c_void, s: *mut c_void, a: i32, v: *mut isize), u32, EGL_FALSE);
egl_fwd!(pass_eglWaitSync, c"eglWaitSync", (dpy: *mut c_void, s: *mut c_void, fl: i32), u32, EGL_FALSE);
egl_fwd!(pass_eglCreateImage, c"eglCreateImage", (dpy: *mut c_void, ctx: *mut c_void, tgt: u32, buf: *mut c_void, att: *const isize), *mut c_void, null_mut());
egl_fwd!(pass_eglDestroyImage, c"eglDestroyImage", (dpy: *mut c_void, img: *mut c_void), u32, EGL_FALSE);

fn egl_shims() -> [(&'static str, usize); 44] {
    [
        ("eglGetDisplay", pass_eglGetDisplay as *const () as usize),
        ("eglGetPlatformDisplay", pass_eglGetPlatformDisplay as *const () as usize),
        ("eglInitialize", pass_eglInitialize as *const () as usize),
        ("eglChooseConfig", pass_eglChooseConfig as *const () as usize),
        ("eglCreateWindowSurface", pass_eglCreateWindowSurface as *const () as usize),
        ("eglCreatePlatformWindowSurface", pass_eglCreatePlatformWindowSurface as *const () as usize),
        ("eglCreateContext", pass_eglCreateContext as *const () as usize),
        ("eglMakeCurrent", pass_eglMakeCurrent as *const () as usize),
        ("eglSwapBuffers", pass_eglSwapBuffers as *const () as usize),
        ("eglGetProcAddress", pass_eglGetProcAddress as *const () as usize),
        ("eglBindAPI", pass_eglBindAPI as *const () as usize),
        ("eglQueryAPI", pass_eglQueryAPI as *const () as usize),
        ("eglGetError", pass_eglGetError as *const () as usize),
        ("eglGetConfigs", pass_eglGetConfigs as *const () as usize),
        ("eglGetConfigAttrib", pass_eglGetConfigAttrib as *const () as usize),
        ("eglQueryString", pass_eglQueryString as *const () as usize),
        ("eglQuerySurface", pass_eglQuerySurface as *const () as usize),
        ("eglQueryContext", pass_eglQueryContext as *const () as usize),
        ("eglSurfaceAttrib", pass_eglSurfaceAttrib as *const () as usize),
        ("eglCreatePbufferSurface", pass_eglCreatePbufferSurface as *const () as usize),
        ("eglCreatePixmapSurface", pass_eglCreatePixmapSurface as *const () as usize),
        ("eglCreatePlatformPixmapSurface", pass_eglCreatePlatformPixmapSurface as *const () as usize),
        ("eglCreatePbufferFromClientBuffer", pass_eglCreatePbufferFromClientBuffer as *const () as usize),
        ("eglCopyBuffers", pass_eglCopyBuffers as *const () as usize),
        ("eglDestroySurface", pass_eglDestroySurface as *const () as usize),
        ("eglDestroyContext", pass_eglDestroyContext as *const () as usize),
        ("eglTerminate", pass_eglTerminate as *const () as usize),
        ("eglReleaseThread", pass_eglReleaseThread as *const () as usize),
        ("eglSwapInterval", pass_eglSwapInterval as *const () as usize),
        ("eglWaitGL", pass_eglWaitGL as *const () as usize),
        ("eglWaitClient", pass_eglWaitClient as *const () as usize),
        ("eglWaitNative", pass_eglWaitNative as *const () as usize),
        ("eglGetCurrentContext", pass_eglGetCurrentContext as *const () as usize),
        ("eglGetCurrentDisplay", pass_eglGetCurrentDisplay as *const () as usize),
        ("eglGetCurrentSurface", pass_eglGetCurrentSurface as *const () as usize),
        ("eglBindTexImage", pass_eglBindTexImage as *const () as usize),
        ("eglReleaseTexImage", pass_eglReleaseTexImage as *const () as usize),
        ("eglCreateSync", pass_eglCreateSync as *const () as usize),
        ("eglDestroySync", pass_eglDestroySync as *const () as usize),
        ("eglClientWaitSync", pass_eglClientWaitSync as *const () as usize),
        ("eglGetSyncAttrib", pass_eglGetSyncAttrib as *const () as usize),
        ("eglWaitSync", pass_eglWaitSync as *const () as usize),
        ("eglCreateImage", pass_eglCreateImage as *const () as usize),
        ("eglDestroyImage", pass_eglDestroyImage as *const () as usize),
    ]
}

fn egl_shim_addr(name: &str) -> Option<usize> {
    egl_shims().into_iter().find(|&(k, _)| k == name).map(|(_, v)| v)
}

/// Registers Switch 2 Mesa Zink EGL shims for OpenGL / OpenGL ES Switch 1 titles.
pub fn register_shims(linker: &mut Linker) {
    for (name, addr) in egl_shims() {
        linker.register_shim(name, addr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_all_balatro_egl_imports() {
        let mut linker = Linker::new();
        register_shims(&mut linker);
        let required = [
            "eglBindAPI",
            "eglChooseConfig",
            "eglCreateContext",
            "eglCreatePbufferSurface",
            "eglCreateWindowSurface",
            "eglDestroyContext",
            "eglDestroySurface",
            "eglGetConfigAttrib",
            "eglGetDisplay",
            "eglGetError",
            "eglGetProcAddress",
            "eglInitialize",
            "eglMakeCurrent",
            "eglQueryAPI",
            "eglQueryString",
            "eglReleaseThread",
            "eglSwapBuffers",
            "eglSwapInterval",
            "eglTerminate",
            "eglWaitGL",
            "eglWaitNative",
            "eglGetPlatformDisplay",
            "eglCreatePlatformWindowSurface",
        ];
        for sym in required {
            assert!(linker.resolve_symbol(sym).1, "missing EGL shim {sym}");
        }
    }

    #[test]
    fn flip_rgba_rows_handles_even_odd_and_small_heights() {
        let mut odd = [
            1, 2, 3, 4, 5, 6, 7, 8, // row 0
            9, 10, 11, 12, 13, 14, 15, 16, // row 1
            17, 18, 19, 20, 21, 22, 23, 24, // row 2
        ];
        flip_rgba_rows_in_place(&mut odd, 2, 3);
        assert_eq!(
            odd,
            [
                17, 18, 19, 20, 21, 22, 23, 24, //
                9, 10, 11, 12, 13, 14, 15, 16, //
                1, 2, 3, 4, 5, 6, 7, 8,
            ]
        );

        let mut even = [1, 2, 3, 4, 5, 6, 7, 8];
        flip_rgba_rows_in_place(&mut even, 1, 2);
        assert_eq!(even, [5, 6, 7, 8, 1, 2, 3, 4]);

        let mut one = [10, 20, 30, 40];
        flip_rgba_rows_in_place(&mut one, 1, 1);
        assert_eq!(one, [10, 20, 30, 40]);
    }
}
