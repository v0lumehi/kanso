#![allow(dead_code, non_snake_case)]

use core::ffi::{c_char, c_void};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};

use crate::elf_link::Linker;
use crate::ffi_switch::{arm_get_system_tick_freq, nwindowGetDefault, svcSleepThread};
use crate::prof::{
    get_last_open, PROF_FS_BYTES, PROF_FS_CALLS, PROF_FS_TICKS, PROF_IN_FS, PROF_IN_VK,
    PROF_LOCK_TICKS, PROF_LOCK_WAITS, PROF_OPEN_CALLS,
};
use crate::shims::active_linker_with_mut;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_try};
use crate::svc::kanso_svc_get_watchdog_counts;

static NV_POOL_SIZE: AtomicUsize = AtomicUsize::new(0);
static mut VI_DISPLAY_TOKEN: i32 = 1;
static mut VI_LAYER_TOKEN: i32 = 1;

static VI_VSYNC_EV: AtomicUsize = AtomicUsize::new(0);
static VI_SIGNAL_SYS_EV: AtomicUsize = AtomicUsize::new(0);
static VI_VSYNC_STARTED: AtomicBool = AtomicBool::new(false);
static VI_VSYNC_STOP: AtomicBool = AtomicBool::new(false);

#[repr(C, align(16))]
struct AlignedThread([u8; 512]);
#[repr(C, align(4096))]
struct AlignedStack([u8; 0x10000]);

static mut VI_VSYNC_THREAD: AlignedThread = AlignedThread([0u8; 512]);
static mut VI_VSYNC_STACK: AlignedStack = AlignedStack([0u8; 0x10000]);

/// `nv::SetGraphicsAllocator` of the SDK: allocate, free, reallocate and a user pointer.
type NvSetAllocatorFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void);

const NV_SET_GRAPHICS_ALLOCATOR: &str =
    "_ZN2nv20SetGraphicsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_";

/// Gives the graphics allocator of the game to the game's own SDK.
///
/// The loader replaces the graphics start of the SDK (`nv::InitializeGraphics`), because the graphics run on
/// OunceVK. The allocator is not only for graphics: the SDK keeps it in its `nvos` library, and other parts
/// of the SDK allocate through it. Without it the SDK aborts with "SetGraphicsAllocator must be called prior
/// to Alloc" (seen with Super Mario Galaxy at the start of a video).
///
/// The SDK function only stores the four pointers and sets its own allocation functions (read in the SDK of
/// Super Mario Galaxy, 272 bytes at sdk+0x40c450). It aborts when a function pointer is null, when it is
/// called a second time and when the graphics of the SDK are started, as on the console.
unsafe extern "C" fn shim_nv_SetGraphicsAllocator(
    a: *mut c_void,
    b: *mut c_void,
    c: *mut c_void,
    u: *mut c_void,
) {
    let real = active_linker_with_mut(|l| l.find_module_symbol(NV_SET_GRAPHICS_ALLOCATOR))
        .flatten()
        .unwrap_or(0);
    if real == 0 {
        log_rust(format_args!(
            "nv::SetGraphicsAllocator: the SDK of the game has no such function, not passed on"
        ));
        return;
    }
    log_rust(format_args!(
        "nv::SetGraphicsAllocator: passed on to the SDK of the game ({real:#x})"
    ));
    let real: NvSetAllocatorFn = core::mem::transmute(real);
    real(a, b, c, u);
}

/// `nv::SetGraphicsDevtoolsAllocator`: not passed on. No run has shown a part of the SDK that needs it.
unsafe extern "C" fn shim_nv_SetGraphicsDevtoolsAllocator(
    _a: *mut c_void,
    _b: *mut c_void,
    _c: *mut c_void,
    _u: *mut c_void,
) {
}

/// `nv::InitializeGraphics` of the SDK: the memory of the game for the graphics and its size.
type NvInitializeGraphicsFn = unsafe extern "C" fn(*mut c_void, usize);

const NV_INITIALIZE_GRAPHICS: &str = "_ZN2nv18InitializeGraphicsEPvm";

/// The graphics start of the game: the loader's own start, then the start of the game's own SDK.
///
/// The graphics of the game run on OunceVK, so the loader does not need the start of the SDK. But the start
/// also opens the connection of the SDK to the NVIDIA driver service, and other parts of the game use this
/// connection: the video decoder of Super Mario Galaxy opens a channel with `NvRmChannelOpen`, and the SDK
/// aborts in `NvOsDrvOpen` with "Use of nv::InitializeGraphics is required" (the check reads the address that
/// only the start of the SDK stores; read in the SDK of Super Mario Galaxy at sdk+0x40c950). The SDK start
/// makes a transfer memory of the pool and opens `nvdrv`, which the loader answers (`crate::nvdrv`); the
/// service's Initialize closes that transfer memory, so the pool is memory of the game again.
///
/// With the flag file `sdmc:/kanso/nvdrv_off` the SDK start does not run (and `nvdrv` is refused).
unsafe extern "C" fn shim_nv_InitializeGraphics(addr: *mut c_void, sz: usize) {
    NV_POOL_SIZE.store(sz, Ordering::Release);
    log_rust(format_args!(
        "nv::InitializeGraphics(sz=0x{:x}) -> OunceVK active",
        sz
    ));
    if !crate::nvdrv::emulation_on() {
        return;
    }
    let real = active_linker_with_mut(|l| l.find_module_symbol(NV_INITIALIZE_GRAPHICS))
        .flatten()
        .unwrap_or(0);
    if real == 0 {
        log_rust(format_args!(
            "nv::InitializeGraphics: the SDK of the game has no such function"
        ));
        return;
    }
    log_rust(format_args!(
        "nv::InitializeGraphics: the start of the SDK runs too ({real:#x}, memory {:#x}, size {sz:#x})",
        addr as usize
    ));
    let real: NvInitializeGraphicsFn = core::mem::transmute(real);
    real(addr, sz);
    log_rust(format_args!(
        "nv::InitializeGraphics: the start of the SDK returned"
    ));
}

unsafe extern "C" fn shim_nv_FinalizeGraphics() {
    NV_POOL_SIZE.store(0, Ordering::Release);
}

unsafe extern "C" fn shim_nv_InitCheck() -> u32 {
    0
}

unsafe extern "C" fn shim_nv_GetGraphicsMemoryInfo(out: *mut u8) {
    if out.is_null() {
        return;
    }
    let sz = NV_POOL_SIZE.load(Ordering::Acquire) as u64;
    core::ptr::write_bytes(out, 0, 0x20);
    let u = out as *mut u64;
    core::ptr::write_unaligned(u, sz);
    core::ptr::write_unaligned(u.add(2), sz);
}

unsafe extern "C" fn shim_nv_DumpGraphicsMemoryInfo() {
    let sz = NV_POOL_SIZE.load(Ordering::Acquire);
    log_rust(format_args!("nv::DumpGraphicsMemoryInfo(pool=0x{:x})", sz));
}

unsafe extern "C" fn shim_vi_Initialize() {
    log_rust(format_args!("nn::vi::Initialize -> Switch 2 VI2"));
}
unsafe extern "C" fn shim_vi_Finalize() {}

unsafe extern "C" fn shim_vi_OpenDefaultDisplay(out_disp: *mut *mut c_void) -> u32 {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!("[ouncevk] nn::vi::OpenDefaultDisplay -> ok"));
    }
    if !out_disp.is_null() {
        *out_disp = core::ptr::addr_of_mut!(VI_DISPLAY_TOKEN) as *mut c_void;
    }
    0
}

unsafe extern "C" fn shim_vi_OpenDisplay(out_disp: *mut *mut c_void, _name: *const c_char) -> u32 {
    if !out_disp.is_null() {
        *out_disp = core::ptr::addr_of_mut!(VI_DISPLAY_TOKEN) as *mut c_void;
    }
    0
}

unsafe extern "C" fn shim_vi_CloseDisplay(_d: *mut c_void) {}

unsafe extern "C" fn shim_vi_CreateLayer(out_layer: *mut *mut c_void, _d: *mut c_void) -> u32 {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!("[ouncevk] nn::vi::CreateLayer -> ok"));
    }
    if !out_layer.is_null() {
        *out_layer = core::ptr::addr_of_mut!(VI_LAYER_TOKEN) as *mut c_void;
    }
    0
}

unsafe extern "C" fn shim_vi_CreateLayerWH(
    out_layer: *mut *mut c_void,
    _d: *mut c_void,
    w: i32,
    h: i32,
) -> u32 {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!(
            "[ouncevk] nn::vi::CreateLayer({}x{}) -> ok",
            w, h
        ));
    }
    if !out_layer.is_null() {
        *out_layer = core::ptr::addr_of_mut!(VI_LAYER_TOKEN) as *mut c_void;
    }
    0
}

unsafe extern "C" fn shim_vi_DestroyLayer(_l: *mut c_void) {}

unsafe extern "C" fn shim_vi_GetNativeWindow(out_nw: *mut *mut c_void, _layer: *mut c_void) -> u32 {
    let guard = kanso_shims_tls_enter();
    let nw = nwindowGetDefault() as *mut c_void;
    kanso_shims_tls_exit(guard);
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!(
            "[ouncevk] nn::vi::GetNativeWindow -> {:p}",
            nw
        ));
    }
    if !out_nw.is_null() {
        *out_nw = nw;
    }
    if nw.is_null() {
        0x0206
    } else {
        0
    }
}

/// `nn::vi::GetLatestFrameNumber(u64*, const Layer*)`: the number of frames Kanso has presented, so
/// UE4's frame pacing sees it grow. The SDK one asks the vi service about a layer Kanso never made.
unsafe extern "C" fn shim_vi_GetLatestFrameNumber(out: *mut u64, _layer: *const c_void) -> u32 {
    if !out.is_null() {
        *out = u64::from(crate::ovk_vk::pass_present::pass_present_count());
    }
    0
}

/// `nn::vi::ListFrameHistory(FrameInfo*, int, const Layer*)`: no history entries (the count is the result).
unsafe extern "C" fn shim_vi_ListFrameHistory(
    _out: *mut c_void,
    _count: i32,
    _layer: *const c_void,
) -> i32 {
    0
}

unsafe extern "C" fn shim_vi_Noop(_a: *mut c_void, _b: i32) {}
unsafe extern "C" fn shim_vi_SetLayerCrop(_l: *mut c_void, _x: i32, _y: i32, _w: i32, _h: i32) {}

unsafe extern "C" fn vi_vsync_pacer_thread(_arg: *mut c_void) {
    let mut last_pres = 0u32;
    let mut stall_ticks = 0u32;
    let mut wd_logs = 0u32;
    let mut prev_svc = [0u32; 8];
    let mut p_fsc = 0u64;
    let mut p_fsb = 0u64;
    let mut p_fst = 0u64;
    let mut p_opn = 0u64;
    let mut p_lkw = 0u64;
    let mut p_lkt = 0u64;
    let freq = arm_get_system_tick_freq();

    while !VI_VSYNC_STOP.load(Ordering::Acquire) {
        svcSleepThread(16_666_666);
        let ev = VI_VSYNC_EV.load(Ordering::Acquire);
        let sig = VI_SIGNAL_SYS_EV.load(Ordering::Acquire);
        if ev != 0 && sig != 0 {
            let sig_fn: unsafe extern "C" fn(*mut c_void) = core::mem::transmute(sig);
            sig_fn(ev as *mut c_void);
            VSYNC_SIGNALS.fetch_add(1, Ordering::Relaxed);
        }

        let cur_pres = crate::ovk_vk::pass_present::pass_present_count();
        if cur_pres != last_pres {
            last_pres = cur_pres;
            stall_ticks = 0;
            p_fsc = PROF_FS_CALLS.load(Ordering::Relaxed);
            p_fsb = PROF_FS_BYTES.load(Ordering::Relaxed);
            p_fst = PROF_FS_TICKS.load(Ordering::Relaxed);
            p_opn = PROF_OPEN_CALLS.load(Ordering::Relaxed);
            p_lkw = PROF_LOCK_WAITS.load(Ordering::Relaxed);
            p_lkt = PROF_LOCK_TICKS.load(Ordering::Relaxed);
            kanso_svc_get_watchdog_counts(prev_svc.as_mut_ptr());
        } else if wd_logs < 12 {
            stall_ticks += 1;
            if stall_ticks >= 120 {
                let fsc = PROF_FS_CALLS.load(Ordering::Relaxed);
                let fsb = PROF_FS_BYTES.load(Ordering::Relaxed);
                let fst = PROF_FS_TICKS.load(Ordering::Relaxed);
                let opn = PROF_OPEN_CALLS.load(Ordering::Relaxed);
                let lkw = PROF_LOCK_WAITS.load(Ordering::Relaxed);
                let lkt = PROF_LOCK_TICKS.load(Ordering::Relaxed);
                let mut svc = [0u32; 8];
                kanso_svc_get_watchdog_counts(svc.as_mut_ptr());
                let fms = (fst.wrapping_sub(p_fst))
                    .saturating_mul(1000)
                    .checked_div(freq)
                    .unwrap_or(0);
                let lms = (lkt.wrapping_sub(p_lkt))
                    .saturating_mul(1000)
                    .checked_div(freq)
                    .unwrap_or(0);
                let mut lo = [0u8; 96];
                get_last_open(&mut lo);
                let lo_len = lo.iter().position(|&b| b == 0).unwrap_or(0);
                let lo_s = core::str::from_utf8(&lo[..lo_len]).unwrap_or("");
                // Never wait for the shim lock here: this thread signals the vsync event, and a replay can hold
                // the lock for seconds. A line that cannot be written now is tried again at the next tick.
                let logged = log_rust_try(format_args!(
                    "[wd] freeze@f{} +{}ms in_vk={} in_fs={} open=+{}({}) fs=+{}/+{}KB/{}ms lk=+{}/{}ms svc(slp={} pri={} ws={} cs={} al={} au={} ipc={} wk={})",
                    cur_pres,
                    u64::from(stall_ticks) * 1000 / 60,
                    PROF_IN_VK.load(Ordering::Relaxed),
                    PROF_IN_FS.load(Ordering::Relaxed),
                    opn.wrapping_sub(p_opn),
                    lo_s,
                    fsc.wrapping_sub(p_fsc),
                    (fsb.wrapping_sub(p_fsb)) >> 10,
                    fms,
                    lkw.wrapping_sub(p_lkw),
                    lms,
                    svc[0].wrapping_sub(prev_svc[0]),
                    svc[1].wrapping_sub(prev_svc[1]),
                    svc[2].wrapping_sub(prev_svc[2]),
                    svc[3].wrapping_sub(prev_svc[3]),
                    svc[4].wrapping_sub(prev_svc[4]),
                    svc[5].wrapping_sub(prev_svc[5]),
                    svc[6].wrapping_sub(prev_svc[6]),
                    svc[7].wrapping_sub(prev_svc[7]),
                ));
                if !logged {
                    continue;
                }
                stall_ticks = 0;
                wd_logs += 1;
                p_fsc = fsc;
                p_fsb = fsb;
                p_fst = fst;
                p_opn = opn;
                p_lkw = lkw;
                p_lkt = lkt;
                prev_svc = svc;
            }
        }
    }
    let _ = AtomicI32::new(0);
}

/// How often the pacer signalled the vsync event of the game (a measurement for the thread dump).
static VSYNC_SIGNALS: AtomicU32 = AtomicU32::new(0);

pub fn vsync_signals() -> u32 {
    VSYNC_SIGNALS.load(Ordering::Relaxed)
}

pub fn vi_vsync_stop() {
    VI_VSYNC_STOP.store(true, Ordering::Release);
    VI_VSYNC_EV.store(0, Ordering::Release);
}

unsafe extern "C" fn shim_vi_GetVsyncEvent(ev: *mut c_void, _d: *mut c_void) -> u32 {
    if ev.is_null() {
        return 0;
    }

    let (create_ev, sig_ev, create_thr7, create_thr, set_mask, start_thr) =
        active_linker_with_mut(|l| {
            (
                l.resolve_symbol(
                    "_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb",
                )
                .0
                .unwrap_or(0),
                l.resolve_symbol("_ZN2nn2os17SignalSystemEventEPNS0_15SystemEventTypeE")
                    .0
                    .unwrap_or(0),
                l.resolve_symbol("_ZN2nn2os12CreateThreadEPNS0_10ThreadTypeEPFvPvES3_S3_mii")
                    .0
                    .unwrap_or(0),
                l.resolve_symbol("_ZN2nn2os12CreateThreadEPNS0_10ThreadTypeEPFvPvES3_S3_mi")
                    .0
                    .unwrap_or(0),
                l.resolve_symbol("_ZN2nn2os17SetThreadCoreMaskEPNS0_10ThreadTypeEim")
                    .0
                    .unwrap_or(0),
                l.resolve_symbol("_ZN2nn2os11StartThreadEPNS0_10ThreadTypeE")
                    .0
                    .unwrap_or(0),
            )
        })
        .unwrap_or((0, 0, 0, 0, 0, 0));

    if create_ev != 0 {
        let f: unsafe extern "C" fn(*mut c_void, i32, bool) -> u32 =
            core::mem::transmute(create_ev);
        let _ = f(ev, 1, false);
    }
    VI_SIGNAL_SYS_EV.store(sig_ev, Ordering::Release);
    VI_VSYNC_EV.store(ev as usize, Ordering::Release);

    let mut pacer_ok = false;
    if !VI_VSYNC_STARTED.swap(true, Ordering::AcqRel)
        && (create_thr7 != 0 || create_thr != 0)
        && start_thr != 0
        && sig_ev != 0
    {
        VI_VSYNC_STOP.store(false, Ordering::Release);
        let thr_ptr = core::ptr::addr_of_mut!(VI_VSYNC_THREAD) as *mut c_void;
        let stk_ptr = core::ptr::addr_of_mut!(VI_VSYNC_STACK) as *mut c_void;
        let stk_sz = core::mem::size_of::<AlignedStack>();
        let crc = if create_thr7 != 0 {
            let f: unsafe extern "C" fn(
                *mut c_void,
                unsafe extern "C" fn(*mut c_void),
                *mut c_void,
                *mut c_void,
                usize,
                i32,
                i32,
            ) -> u32 = core::mem::transmute(create_thr7);
            f(
                thr_ptr,
                vi_vsync_pacer_thread,
                null_mut(),
                stk_ptr,
                stk_sz,
                2,
                1,
            )
        } else {
            let f: unsafe extern "C" fn(
                *mut c_void,
                unsafe extern "C" fn(*mut c_void),
                *mut c_void,
                *mut c_void,
                usize,
                i32,
            ) -> u32 = core::mem::transmute(create_thr);
            f(
                thr_ptr,
                vi_vsync_pacer_thread,
                null_mut(),
                stk_ptr,
                stk_sz,
                2,
            )
        };
        if crc == 0 {
            if set_mask != 0 {
                let sm: unsafe extern "C" fn(*mut c_void, i32, u64) =
                    core::mem::transmute(set_mask);
                sm(thr_ptr, 1, 0x6);
            }
            let st: unsafe extern "C" fn(*mut c_void) = core::mem::transmute(start_thr);
            st(thr_ptr);
            pacer_ok = true;
        }
    } else if VI_VSYNC_STARTED.load(Ordering::Relaxed) && sig_ev != 0 {
        pacer_ok = true;
    }

    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!(
            "[ouncevk] nn::vi::GetDisplayVsyncEvent -> ok (ev={:p} pacer={} c7={} sm={})",
            ev,
            pacer_ok as u8,
            (create_thr7 != 0) as u8,
            (set_mask != 0) as u8
        ));
    }
    0
}

pub fn register_dispatch_shims(linker: &mut Linker) {
    let mut reg = |sym: &str, addr: usize| {
        linker.register_shim(sym, addr);
    };

    reg(
        "nvnBootstrapLoader",
        crate::ovk_nvn::kanso_ouncevk_bootstrap_loader as *const () as usize,
    );
    reg(
        "nvnDeviceGetProcAddress",
        crate::ovk_nvn::kanso_ouncevk_get_proc_address as *const () as usize,
    );
    reg(
        NV_SET_GRAPHICS_ALLOCATOR,
        shim_nv_SetGraphicsAllocator as *const () as usize,
    );
    reg(
        "_ZN2nv28SetGraphicsDevtoolsAllocatorEPFPvmmS0_EPFvS0_S0_EPFS0_S0_mS0_ES0_",
        shim_nv_SetGraphicsDevtoolsAllocator as *const () as usize,
    );
    reg(
        "_ZN2nv18InitializeGraphicsEPvm",
        shim_nv_InitializeGraphics as *const () as usize,
    );
    reg(
        "_ZN2nv16FinalizeGraphicsEv",
        shim_nv_FinalizeGraphics as *const () as usize,
    );
    reg(
        "_ZN2nv9InitCheckEv",
        shim_nv_InitCheck as *const () as usize,
    );
    reg(
        "_ZN2nv21GetGraphicsMemoryInfoEPNS_10MemoryInfoE",
        shim_nv_GetGraphicsMemoryInfo as *const () as usize,
    );
    reg(
        "_ZN2nv22DumpGraphicsMemoryInfoEv",
        shim_nv_DumpGraphicsMemoryInfo as *const () as usize,
    );
    reg(
        "_ZN2nn2vi10InitializeEv",
        shim_vi_Initialize as *const () as usize,
    );
    reg(
        "_ZN2nn2vi8FinalizeEv",
        shim_vi_Finalize as *const () as usize,
    );
    reg(
        "_ZN2nn2vi18OpenDefaultDisplayEPPNS0_7DisplayE",
        shim_vi_OpenDefaultDisplay as *const () as usize,
    );
    reg(
        "_ZN2nn2vi11OpenDisplayEPPNS0_7DisplayEPKc",
        shim_vi_OpenDisplay as *const () as usize,
    );
    reg(
        "_ZN2nn2vi12CloseDisplayEPNS0_7DisplayE",
        shim_vi_CloseDisplay as *const () as usize,
    );
    reg(
        "_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayE",
        shim_vi_CreateLayer as *const () as usize,
    );
    reg(
        "_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayEii",
        shim_vi_CreateLayerWH as *const () as usize,
    );
    reg(
        "_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayEPKNS0_21LayerCreationSettingsE",
        shim_vi_CreateLayer as *const () as usize,
    );
    reg(
        "_ZN2nn2vi12DestroyLayerEPNS0_5LayerE",
        shim_vi_DestroyLayer as *const () as usize,
    );
    reg(
        "_ZN2nn2vi15GetNativeWindowEPPvPNS0_5LayerE",
        shim_vi_GetNativeWindow as *const () as usize,
    );
    reg(
        "_ZN2nn2vi19SetLayerScalingModeEPNS0_5LayerENS0_11ScalingModeE",
        shim_vi_Noop as *const () as usize,
    );
    reg(
        "_ZN2nn2vi12SetLayerCropEPNS0_5LayerEiiii",
        shim_vi_SetLayerCrop as *const () as usize,
    );
    reg(
        "_ZN2nn2vi20GetDisplayVsyncEventEPNS_2os15SystemEventTypeEPNS0_7DisplayE",
        shim_vi_GetVsyncEvent as *const () as usize,
    );

    reg(
        "_ZN2nn2vi20GetLatestFrameNumberEPmPKNS0_5LayerE",
        shim_vi_GetLatestFrameNumber as *const () as usize,
    );
    reg(
        "_ZN2nn2vi16ListFrameHistoryEPNS0_9FrameInfoEiPKNS0_5LayerE",
        shim_vi_ListFrameHistory as *const () as usize,
    );

    crate::ovk_vk::pass::register_shims(linker);
}
