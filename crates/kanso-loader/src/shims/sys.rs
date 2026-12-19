#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use crate::elf_link::{ElfModule, Linker};
use crate::ffi_switch::{
    aligned_alloc, armDCacheFlush, armICacheInvalidate, arm_get_system_tick, arm_get_system_tick_freq, free, ldrRoExit,
    ldrRoInitialize, ldrRoLoadNro, ldrRoUnloadNro, r_failed, r_succeeded, AccountUid, NroHeader, NROHEADER_MAGIC,
    RES_OK,
};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_locked};
use crate::shims::fs::cstr_bytes;
use crate::shims::{
    active_linker_with_mut, cached_aruid, cached_lang_code, cached_op_mode, cached_uid, is_switch2_mode,
    runtime_cfg_copy, set_op_mode,
};
use crate::svc::kanso_svc_register_module;

#[derive(Clone, Copy)]
struct RoEntry {
    module_struct: usize,
    nro_host: *mut u8,
    bss_host: *mut u8,
    loaded_addr: u64,
    total_span: usize,
}

unsafe impl Send for RoEntry {}

static RO_LIST: SpinLock<Vec<RoEntry>> = SpinLock::new_ranked(Vec::new(), "RO_LIST", 35);
static RO_INITED: AtomicBool = AtomicBool::new(false);
static TICK_LOGGED: AtomicBool = AtomicBool::new(false);

static OE_NOTIF_EVENT: SpinLock<Option<Box<[u8; 64]>>> = SpinLock::new_ranked(None, "OE_NOTIF_EVENT", 35);
static OE_NOTIF_ADDR: AtomicU64 = AtomicU64::new(0);
static OP_MODE_NOTIF_EN: AtomicBool = AtomicBool::new(false);
static PERF_MODE_NOTIF_EN: AtomicBool = AtomicBool::new(false);
static PENDING_OE_NOTIFS: AtomicU32 = AtomicU32::new(0);

/// Queues `OperationModeChanged` (`30`) and `PerformanceModeChanged` (`31`) notifications when enabled.
pub(crate) fn notify_op_mode_changed() {
    let mut bits = 0u32;
    if OP_MODE_NOTIF_EN.load(Ordering::Acquire) {
        bits |= 1 << 0;
    }
    if PERF_MODE_NOTIF_EN.load(Ordering::Acquire) {
        bits |= 1 << 1;
    }
    if bits != 0 {
        PENDING_OE_NOTIFS.fetch_or(bits, Ordering::Release);
    }
}
static AOC_CHANGED_EVENT: SpinLock<Option<Box<[u8; 64]>>> = SpinLock::new_ranked(None, "AOC_CHANGED_EVENT", 35);
static AOC_CHANGED_ADDR: AtomicU64 = AtomicU64::new(0);

const RES_ACCOUNT_NOT_AVAILABLE: u32 = 0x00027C;
const RES_OE_NO_LAUNCH_PARAM: u32 = 0x0002B8;
const RES_RO_INVALID_ARG: u32 = 0x000216;
const RES_RO_LOAD_FAILED: u32 = 0x000416;

/// # Safety
/// Must be called under `KansoTlsGuard` during shutdown when no dynamic RO modules are in use.
pub unsafe fn sys_shutdown_locked() {
    let entries: Vec<RoEntry> = {
        let mut list = RO_LIST.lock();
        list.drain(..).collect()
    };
    for e in entries {
        if e.loaded_addr != 0 {
            let _ = active_linker_with_mut(|linker| linker.remove_module_by_base(e.loaded_addr as usize, e.total_span));
            let _ = ldrRoUnloadNro(e.loaded_addr);
        }
        if !e.nro_host.is_null() {
            free(e.nro_host as *mut c_void);
        }
        if !e.bss_host.is_null() {
            free(e.bss_host as *mut c_void);
        }
    }
    if RO_INITED.swap(false, Ordering::AcqRel) {
        ldrRoExit();
    }
}

// ---------------------------------------------------------------------------
// nn::diag / nn::lm / nn::aoc / nn::err / nn::pctl / nn::fs stubs
// ---------------------------------------------------------------------------

unsafe extern "C" fn shim_diag_InitializeApplicationAbortObserver() {}
unsafe extern "C" fn shim_diag_Startup() {}
unsafe extern "C" fn shim_aoc_Initialize() {}
/// The add-on indices whose images the game folder has (see `aoc_mount`).
unsafe fn aoc_installed() -> alloc::vec::Vec<u32> {
    let guard = kanso_shims_tls_enter();
    let list = crate::shims::aoc_mount::installed();
    kanso_shims_tls_exit(guard);
    list
}
unsafe extern "C" fn shim_aoc_CountAddOnContent() -> c_int {
    aoc_installed().len() as c_int
}
unsafe extern "C" fn shim_aoc_CountAddOnContentByApplicationId(_app_id: u64) -> c_int {
    shim_aoc_CountAddOnContent()
}
/// Writes at most `cnt` indices, starting at the `off`-th, to `out`; returns how many.
unsafe extern "C" fn shim_aoc_ListAddOnContent(out: *mut c_int, off: c_int, cnt: c_int) -> c_int {
    if out.is_null() || off < 0 || cnt <= 0 {
        return 0;
    }
    let list = aoc_installed();
    let mut n = 0usize;
    for (k, &index) in list.iter().skip(off as usize).take(cnt as usize).enumerate() {
        *out.add(k) = index as c_int;
        n = k + 1;
    }
    n as c_int
}
unsafe extern "C" fn shim_aoc_ListAddOnContentByApplicationId(
    out: *mut c_int,
    off: c_int,
    cnt: c_int,
    _app_id: u64,
) -> c_int {
    shim_aoc_ListAddOnContent(out, off, cnt)
}
unsafe extern "C" fn shim_aoc_CheckAddOnContentMountStatusChange() -> bool {
    false
}
unsafe extern "C" fn shim_aoc_GetAddOnContentListChangedEvent() -> *mut c_void {
    init_lazy_system_event(&AOC_CHANGED_EVENT, &AOC_CHANGED_ADDR)
}
unsafe extern "C" fn shim_offline_ok() -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_oe_IsDevelopmentParameterEnabled() -> bool {
    false
}
unsafe extern "C" fn shim_err_InitializeContextWriterApi() {}
unsafe extern "C" fn shim_err_ShowError(res: u32) {
    log_rust(format_args!("nn::err::ShowError(0x{:08x})", res));
}
unsafe extern "C" fn shim_pctl_Initialize() {}
unsafe extern "C" fn shim_fs_InitializeForApplication() {}
unsafe extern "C" fn shim_fs_SetLocalApplicationAccessLog(_en: bool) {}
unsafe extern "C" fn shim_fs_SetResultHandledByApplication(_en: bool) {}
unsafe extern "C" fn shim_fs_EnableDefaultGlobalFileDataCache(_buf: *mut c_void, _sz: usize) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_fs_DisableGlobalFileDataCache() {}
unsafe extern "C" fn shim_fs_EnableIndividualFileDataCache(_path: *const c_char, _buf: *mut c_void, _sz: usize) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_fs_DisableIndividualFileDataCache(_path: *const c_char) {}
#[allow(non_snake_case)]
unsafe extern "C" fn shim_pdm_QueryApplicationPlayStatistics_3(
    out: *mut u8,
    _app_ids: *const u64,
    count: c_int,
) -> c_int {
    if !out.is_null() && count > 0 {
        let n = (count as usize).min(256);
        core::ptr::write_bytes(out, 0, n * 24);
    }
    0
}
#[allow(non_snake_case)]
unsafe extern "C" fn shim_pdm_QueryApplicationPlayStatistics_4(
    out: *mut u8,
    _uid: *const c_void,
    app_ids: *const u64,
    count: c_int,
) -> c_int {
    shim_pdm_QueryApplicationPlayStatistics_3(out, app_ids, count)
}

unsafe extern "C" fn shim_os_NotifyDebugger_noop(_a: u64, _b: u64, _c: u64) {}

// ---------------------------------------------------------------------------
// nn::os SystemTick (fast path without SHIM_LOCK)
// ---------------------------------------------------------------------------

pub fn scale_tick_to_19_2mhz(tick: u64, freq: u64) -> u64 {
    if freq == 0 || freq == 19_200_000 {
        return tick;
    }
    (((tick as u128) * 19_200_000u128) / (freq as u128)) as u64
}

pub fn tick_to_timespan_ns(tick: i64) -> i64 {
    (((tick as i128) * 1_000_000_000i128) / 19_200_000i128) as i64
}

pub fn timespan_ns_to_tick(ns: i64) -> i64 {
    (((ns as i128) * 19_200_000i128) / 1_000_000_000i128) as i64
}

unsafe extern "C" fn shim_os_GetSystemTick() -> u64 {
    let t = arm_get_system_tick();
    let f = arm_get_system_tick_freq();
    if !TICK_LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!("nn::os::GetSystemTick -> scaled {}Hz -> 19200000Hz", f));
    }
    scale_tick_to_19_2mhz(t, f)
}

unsafe extern "C" fn shim_os_GetSystemTickFrequency() -> u64 {
    19_200_000
}

unsafe extern "C" fn shim_os_FlushDataCache(addr: *const c_void, size: usize) {
    crate::ovk_nvn::device::flush_cpu_range(addr, size);
}

unsafe extern "C" fn shim_os_ConvertToTimeSpan(tick: i64) -> i64 {
    tick_to_timespan_ns(tick)
}

unsafe extern "C" fn shim_os_Tick_ToTimeSpan(self_ptr: *const i64) -> i64 {
    if self_ptr.is_null() {
        0
    } else {
        tick_to_timespan_ns(*self_ptr)
    }
}

unsafe extern "C" fn shim_os_ConvertToTick(ns: i64) -> i64 {
    timespan_ns_to_tick(ns)
}

// ---------------------------------------------------------------------------
// nn::oe / nn::album / nn::prepo / nn::am / nn::nifm
// ---------------------------------------------------------------------------

unsafe extern "C" fn shim_oe_RequestToRelaunchApplication() -> ! {
    log_rust(format_args!("nn::oe::RequestToRelaunchApplication() -> exit"));
    crate::ffi_switch::svcExitProcess()
}

unsafe extern "C" fn shim_oe_Initialize() {}
unsafe extern "C" fn shim_oe_GetOperationMode() -> c_int {
    cached_op_mode() as c_int
}
unsafe extern "C" fn shim_oe_GetPerformanceMode() -> c_int {
    if cached_op_mode() == 1 {
        1
    } else {
        0
    }
}
unsafe extern "C" fn shim_oe_GetDefaultDisplayResolution(out_w: *mut c_int, out_h: *mut c_int) {
    let docked = cached_op_mode() == 1;
    if !out_w.is_null() {
        *out_w = if docked { 1920 } else { 1280 };
    }
    if !out_h.is_null() {
        *out_h = if docked { 1080 } else { 720 };
    }
}
unsafe extern "C" fn shim_oe_FinishStartupLogo() {}
unsafe extern "C" fn shim_oe_GetDesiredLanguage() -> u64 {
    cached_lang_code()
}
unsafe extern "C" fn shim_oe_TryPopNotificationMessage(out_msg: *mut u32) -> bool {
    let mut cur = PENDING_OE_NOTIFS.load(Ordering::Acquire);
    while cur != 0 {
        let bit = 1u32 << cur.trailing_zeros();
        match PENDING_OE_NOTIFS.compare_exchange_weak(cur, cur & !bit, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                let msg = if bit == (1 << 0) { 30 } else { 31 };
                if !out_msg.is_null() {
                    *out_msg = msg;
                }
                return true;
            }
            Err(next) => cur = next,
        }
    }
    false
}
unsafe extern "C" fn shim_oe_PopNotificationMessage() -> u32 {
    let mut msg = 0u32;
    loop {
        if shim_oe_TryPopNotificationMessage(&mut msg) {
            return msg;
        }
        crate::ffi_switch::svcSleepThread(50_000_000);
    }
}
unsafe extern "C" fn shim_oe_SetOperationModeChangedNotificationEnabled(en: bool) {
    OP_MODE_NOTIF_EN.store(en, Ordering::Release);
}
unsafe extern "C" fn shim_oe_SetResumeNotificationEnabled(_en: bool) {}
unsafe extern "C" fn shim_oe_SetPerformanceModeChangedNotificationEnabled(en: bool) {
    PERF_MODE_NOTIF_EN.store(en, Ordering::Release);
}
unsafe extern "C" fn shim_oe_GetCurrentFocusState() -> c_int {
    1 // FocusState_InFocus
}
unsafe extern "C" fn shim_oe_SetFocusHandlingMode(_mode: c_int) {}
static OE_PERF_CFG_NORMAL: AtomicI32 = AtomicI32::new(0x0002_0003);
static OE_PERF_CFG_BOOST: AtomicI32 = AtomicI32::new(0x0002_0002);

unsafe extern "C" fn shim_oe_SetPerformanceConfiguration(mode: c_int, cfg: c_int) {
    if mode == 1 {
        OE_PERF_CFG_BOOST.store(cfg, Ordering::Relaxed);
    } else {
        OE_PERF_CFG_NORMAL.store(cfg, Ordering::Relaxed);
    }
}

unsafe extern "C" fn shim_oe_GetPerformanceConfiguration(mode: c_int) -> c_int {
    if mode == 1 {
        OE_PERF_CFG_BOOST.load(Ordering::Relaxed)
    } else {
        OE_PERF_CFG_NORMAL.load(Ordering::Relaxed)
    }
}
unsafe extern "C" fn shim_oe_SetCpuBoostMode(_mode: c_int) {}
unsafe extern "C" fn shim_oe_Noop() {}
unsafe extern "C" fn shim_oe_NoopBool(_v: bool) {}
unsafe extern "C" fn shim_oe_NoopU32(_v: u32) {}
unsafe extern "C" fn shim_oe_CopyrightOk() -> u32 {
    RES_OK
}

static OE_INACTIVITY_EXTENSION_MODE: AtomicI32 = AtomicI32::new(0);

unsafe extern "C" fn shim_oe_SetUserInactivityDetectionTimeExtended(extended: bool) {
    OE_INACTIVITY_EXTENSION_MODE.store(i32::from(extended), Ordering::Relaxed);
}

unsafe extern "C" fn shim_oe_SetUserInactivityDetectionTimeExtendedUnsafe(extended: bool) {
    OE_INACTIVITY_EXTENSION_MODE.store(if extended { 2 } else { 0 }, Ordering::Relaxed);
}

unsafe extern "C" fn shim_oe_IsUserInactivityDetectionTimeExtended() -> bool {
    OE_INACTIVITY_EXTENSION_MODE.load(Ordering::Relaxed) != 0
}

unsafe extern "C" fn shim_oe_GetUserInactivityDetectionTimeExtensionMode() -> c_int {
    OE_INACTIVITY_EXTENSION_MODE.load(Ordering::Relaxed)
}

fn region_code_from_lang(lang: u64) -> c_int {
    let bytes = lang.to_le_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = &bytes[..end];
    if s == b"ja" {
        0 // RegionCode_Japan
    } else if s == b"en-US" || s == b"fr-CA" || s == b"es-419" || s == b"pt-BR" {
        1 // RegionCode_America
    } else if s == b"ko" || s.starts_with(b"zh-") {
        4 // RegionCode_HongKongTaiwanKorea
    } else {
        2 // RegionCode_Europe
    }
}

unsafe extern "C" fn shim_oe_GetRegionCode() -> c_int {
    region_code_from_lang(cached_lang_code())
}
/// `nn::pl::GetCurrentIlluminance()`: lux, as float.
unsafe extern "C" fn shim_pl_GetCurrentIlluminance() -> f32 {
    0.0
}
/// `nn::pl::GetCurrentIlluminance(bool* over_limit)`.
unsafe extern "C" fn shim_pl_GetCurrentIlluminanceOverLimit(over_limit: *mut bool) -> f32 {
    if !over_limit.is_null() {
        *over_limit = false;
    }
    0.0
}
unsafe extern "C" fn shim_oe_TryPopLaunchParameter(out_sz: *mut usize, _buf: *mut c_void, _cap: usize) -> bool {
    if !out_sz.is_null() {
        *out_sz = 0;
    }
    false
}
unsafe extern "C" fn shim_oe_GetPreviousProgramIndex() -> c_int {
    -1
}
unsafe extern "C" fn shim_oe_ExecuteProgram(_idx: c_int, _arg: *const c_void, _sz: usize) {
    let _ = RES_OE_NO_LAUNCH_PARAM;
}

/// Tick at the first `GetProgramTotalActiveTime` query: the start of the program's active time.
static ACTIVE_TIME_START: AtomicU64 = AtomicU64::new(0);

/// `nn::oe::GetPseudoDeviceId(nn::util::Uuid*)`: a stable per-user id (the SDK one is per device and
/// title). Derived from the local account Uid, so it does not change between runs.
unsafe extern "C" fn shim_oe_GetPseudoDeviceId(out: *mut u8) {
    if out.is_null() {
        return;
    }
    let u = cached_uid().uid;
    let id = [u[0] ^ 0x6b61_6e73_6f2d_6465, u[1] ^ 0x7669_6365_2d69_6400];
    core::ptr::copy_nonoverlapping(id.as_ptr().cast::<u8>(), out, 16);
}

/// `nn::oe::GetProgramTotalActiveTime()` returns a `nn::TimeSpan` (nanoseconds): the time since the
/// first query, so it starts near 0 and grows like the SDK value.
unsafe extern "C" fn shim_oe_GetProgramTotalActiveTime() -> i64 {
    let now = arm_get_system_tick();
    let start = match ACTIVE_TIME_START.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => now,
        Err(s) => s,
    };
    let f = u128::from(arm_get_system_tick_freq().max(1));
    (u128::from(now.saturating_sub(start)) * 1_000_000_000 / f) as i64
}

unsafe extern "C" fn shim_oe_GetDisplayVersion(out_ver: *mut u8) {
    if out_ver.is_null() {
        return;
    }
    let cfg = runtime_cfg_copy();
    core::ptr::copy_nonoverlapping(cfg.display_version.as_ptr(), out_ver, 16);
}

pub(crate) unsafe fn init_lazy_system_event(
    event_lock: &SpinLock<Option<Box<[u8; 64]>>>,
    addr_cache: &AtomicU64,
) -> *mut c_void {
    init_lazy_system_event_ex(event_lock, addr_cache, false)
}

/// Like `init_lazy_system_event`; with `signalled` the event is manual-clear and signalled once at
/// creation, so every wait on it returns at once (for "this already happened" events).
pub(crate) unsafe fn init_lazy_system_event_ex(
    event_lock: &SpinLock<Option<Box<[u8; 64]>>>,
    addr_cache: &AtomicU64,
    signalled: bool,
) -> *mut c_void {
    let addr = addr_cache.load(Ordering::Acquire);
    if addr != 0 {
        return addr as *mut c_void;
    }
    let guard = kanso_shims_tls_enter();
    let create_fn = active_linker_with_mut(|l| {
        l.resolve_symbol("_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb").0
    })
    .flatten();
    let signal_fn = if signalled {
        active_linker_with_mut(|l| l.resolve_symbol("_ZN2nn2os17SignalSystemEventEPNS0_15SystemEventTypeE").0).flatten()
    } else {
        None
    };
    let fresh = Box::new([0u8; 64]);
    let mut discarded: Option<Box<[u8; 64]>> = None;
    {
        let mut g = event_lock.lock();
        if g.is_none() {
            let mut buf = fresh;
            let ptr = buf.as_mut_ptr() as *mut c_void;
            if let Some(fn_addr) = create_fn {
                let f: unsafe extern "C" fn(*mut c_void, c_int, bool) = core::mem::transmute(fn_addr);
                f(ptr, if signalled { 0 } else { 1 }, false);
                if let Some(sig) = signal_fn {
                    let s: unsafe extern "C" fn(*mut c_void) = core::mem::transmute(sig);
                    s(ptr);
                }
            }
            addr_cache.store(ptr as u64, Ordering::Release);
            *g = Some(buf);
        } else {
            discarded = Some(fresh);
        }
    }
    drop(discarded);
    kanso_shims_tls_exit(guard);
    addr_cache.load(Ordering::Acquire) as *mut c_void
}

/// Creates a never-signalled system event in caller memory (`nn::os::SystemEvent` starts with
/// its `SystemEventType`, so the object's address is the type's address).
pub(crate) unsafe fn create_system_event_at(out: *mut c_void) {
    if out.is_null() {
        return;
    }
    let guard = kanso_shims_tls_enter();
    let create_fn = active_linker_with_mut(|l| {
        l.resolve_symbol("_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb").0
    })
    .flatten();
    kanso_shims_tls_exit(guard);
    if let Some(fn_addr) = create_fn {
        let f: unsafe extern "C" fn(*mut c_void, c_int, bool) = core::mem::transmute(fn_addr);
        f(out, 1, false);
    }
}

/// `nn::aoc::GetAddOnContentListChangedEvent(nn::os::SystemEvent*)` (newer SDKs): the caller
/// passes an unattached `SystemEvent`. Unshimmed, the call runs the SDK's aoc client, whose
/// service was never set up (`Initialize` is a no-op) and the DLC thread faults (Octopath II).
unsafe extern "C" fn shim_aoc_GetAddOnContentListChangedEventOut(out: *mut c_void) {
    create_system_event_at(out);
}

/// `nn::oe::GetDefaultDisplayResolutionChangeEvent(nn::os::SystemEvent*)`: the caller passes
/// an unattached `SystemEvent`. Unshimmed, the SDK's `oe` client faults when `oe::Initialize`
/// was shimmed as a no-op (Balatro, `balatro-01`).
unsafe extern "C" fn shim_oe_GetDefaultDisplayResolutionChangeEvent(out: *mut c_void) {
    create_system_event_at(out);
}

unsafe extern "C" fn shim_oe_GetNotificationMessageEvent() -> *mut c_void {
    init_lazy_system_event(&OE_NOTIF_EVENT, &OE_NOTIF_ADDR)
}

unsafe extern "C" fn shim_album_SaveScreenshot(_buf: *const c_void, _sz: usize, _a: c_int, _b: c_int) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_album_SaveCurrentScreenshot(_report_option: c_int) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_album_SaveAndShareScreenshot(
    _out_id: *mut c_void,
    _buf: *const c_void,
    _sz: usize,
    _img_sz: c_int,
    _opt: c_int,
    _uid: *const c_void,
    _text: *const c_char,
) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_album_GetSharePostedLastUrl(
    out_url: *mut c_char,
    out_size: usize,
    _share_id: *const c_void,
) -> u32 {
    if !out_url.is_null() && out_size > 0 {
        *out_url = 0;
    }
    RES_OK
}
unsafe extern "C" fn shim_prepo_SaveOk() -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_am_GetAppletResourceUserId() -> u64 {
    cached_aruid()
}
unsafe extern "C" fn shim_nifm_Initialize() -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_nifm_False() -> bool {
    false
}
unsafe extern "C" fn shim_nifm_Noop() {}

/// Offline: no IP configuration, the result nxkit and nxnative use for cut features.
const RES_NIFM_OFFLINE: u32 = 0x2A2;

/// `GetCurrentIpConfigInfo(addr, mask, gateway, dns1, dns2)` (both overloads, 4-byte addresses):
/// zeroes the non-null outputs and fails, as without a network.
unsafe extern "C" fn shim_nifm_GetCurrentIpConfigInfo(
    a: *mut u32,
    b: *mut u32,
    c: *mut u32,
    d: *mut u32,
    e: *mut u32,
) -> u32 {
    for p in [a, b, c, d, e] {
        if !p.is_null() {
            *p = 0;
        }
    }
    RES_NIFM_OFFLINE
}

/// `GetCurrentPrimaryIpAddress(in_addr*)`: no address, fails as offline.
unsafe extern "C" fn shim_nifm_GetCurrentPrimaryIpAddress(out: *mut u32) -> u32 {
    if !out.is_null() {
        *out = 0;
    }
    RES_NIFM_OFFLINE
}

/// `nn::oe::GetExpectedVolumeBalance(float*, float*)`: system and application at full volume (1:1).
unsafe extern "C" fn shim_oe_GetExpectedVolumeBalance(sys: *mut f32, app: *mut f32) {
    if !sys.is_null() {
        *sys = 1.0;
    }
    if !app.is_null() {
        *app = 1.0;
    }
}

/// `nn::oe::RestartProgram(const void*, size_t)`: Kanso cannot relaunch, so it exits like
/// `RequestToRelaunchApplication`.
unsafe extern "C" fn shim_oe_RestartProgram(_param: *const c_void, _size: usize) -> ! {
    log_rust(format_args!("nn::oe::RestartProgram() -> exit"));
    crate::ffi_switch::svcExitProcess()
}

static OE_HEALTH_EVENT: SpinLock<Option<Box<[u8; 64]>>> = SpinLock::new_ranked(None, "OE_HEALTH_EVENT", 35);
static OE_HEALTH_ADDR: AtomicU64 = AtomicU64::new(0);

/// `nn::oe::GetHealthWarningDisappearedSystemEvent()`: Kanso shows no health warning, so the event
/// is already signalled and stays so (a game that waits for it continues at once).
unsafe extern "C" fn shim_oe_GetHealthWarningDisappearedSystemEvent() -> *mut c_void {
    init_lazy_system_event_ex(&OE_HEALTH_EVENT, &OE_HEALTH_ADDR, true)
}
unsafe extern "C" fn shim_nifm_GetCurrentProxySetting(_out: *mut c_void) -> u32 {
    RES_OK
}

// ---------------------------------------------------------------------------
// nn::account
// ---------------------------------------------------------------------------

/// `nn::account::UserHandle` (24 bytes: `Uid` + 8-byte internal data).
#[repr(C)]
#[derive(Clone, Copy)]
struct UserHandle {
    id: AccountUid,
    _data: u64,
}

static OPEN_USERS_PUSHED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn shim_account_Initialize() {}

unsafe extern "C" fn shim_account_OpenPreselectedUser(out_handle: *mut UserHandle) -> u32 {
    if out_handle.is_null() {
        return RES_ACCOUNT_NOT_AVAILABLE;
    }
    *out_handle = UserHandle { id: cached_uid(), _data: 0 };
    RES_OK
}

unsafe extern "C" fn shim_account_TryOpenPreselectedUser(out_handle: *mut UserHandle) -> bool {
    if out_handle.is_null() {
        return false;
    }
    let u = cached_uid();
    *out_handle = UserHandle { id: u, _data: 0 };
    u.uid[0] != 0 || u.uid[1] != 0
}

unsafe extern "C" fn shim_account_OpenUser(out_handle: *mut UserHandle, uid: *const AccountUid) -> u32 {
    if out_handle.is_null() || uid.is_null() {
        return RES_ACCOUNT_NOT_AVAILABLE;
    }
    *out_handle = UserHandle { id: *uid, _data: 0 };
    RES_OK
}

unsafe extern "C" fn shim_account_GetUserId(out_uid: *mut AccountUid, handle: *const UserHandle) -> u32 {
    if out_uid.is_null() {
        return RES_ACCOUNT_NOT_AVAILABLE;
    }
    *out_uid = if handle.is_null() { cached_uid() } else { (*handle).id };
    RES_OK
}

unsafe extern "C" fn shim_account_CloseUser(_handle: *const UserHandle) {}

unsafe extern "C" fn shim_account_GetLastOpenedUser(out_uid: *mut AccountUid) -> u32 {
    if out_uid.is_null() {
        return RES_ACCOUNT_NOT_AVAILABLE;
    }
    *out_uid = cached_uid();
    RES_OK
}

unsafe extern "C" fn shim_account_ListAllUsers(out_cnt: *mut c_int, out_uids: *mut AccountUid, max_cnt: c_int) -> u32 {
    if out_cnt.is_null() {
        return RES_ACCOUNT_NOT_AVAILABLE;
    }
    if !out_uids.is_null() && max_cnt > 0 {
        *out_uids = cached_uid();
        *out_cnt = 1;
    } else {
        *out_cnt = 0;
    }
    RES_OK
}

unsafe extern "C" fn shim_account_GetUserCount(out_cnt: *mut c_int) -> u32 {
    if !out_cnt.is_null() {
        *out_cnt = 1;
    }
    RES_OK
}

unsafe extern "C" fn shim_account_IsNetworkServiceAccountAvailable(
    out_avail: *mut bool,
    _handle: *const UserHandle,
) -> u32 {
    if !out_avail.is_null() {
        *out_avail = false;
    }
    RES_OK
}

unsafe extern "C" fn shim_account_NsaUnavailable() -> u32 {
    RES_ACCOUNT_NOT_AVAILABLE
}

unsafe extern "C" fn shim_account_GetNickname(out_nick: *mut u8, _uid: *const AccountUid) -> u32 {
    if out_nick.is_null() {
        return RES_ACCOUNT_NOT_AVAILABLE;
    }
    core::ptr::write_bytes(out_nick, 0, 33);
    core::ptr::copy_nonoverlapping(b"Kanso".as_ptr(), out_nick, 5);
    RES_OK
}

unsafe extern "C" fn shim_account_PushOpenUsers() -> u32 {
    OPEN_USERS_PUSHED.store(true, Ordering::Release);
    RES_OK
}

unsafe extern "C" fn shim_account_PopOpenUsers(
    out_cnt: *mut c_int,
    out_handles: *mut UserHandle,
    max_cnt: c_int,
) -> u32 {
    if out_cnt.is_null() {
        return RES_ACCOUNT_NOT_AVAILABLE;
    }
    if OPEN_USERS_PUSHED.swap(false, Ordering::AcqRel) && !out_handles.is_null() && max_cnt > 0 {
        *out_handles = UserHandle { id: cached_uid(), _data: 0 };
        *out_cnt = 1;
    } else {
        *out_cnt = 0;
    }
    RES_OK
}

// ---------------------------------------------------------------------------
// nn::ro dynamic NRO loader
// ---------------------------------------------------------------------------

unsafe extern "C" fn shim_ro_Initialize() -> u32 {
    if RO_INITED.swap(true, Ordering::AcqRel) {
        return RES_OK;
    }
    let guard = kanso_shims_tls_enter();
    let rc = ldrRoInitialize();
    log_rust_locked(format_args!("nn::ro::Initialize -> ldrRoInitialize rc=0x{rc:x}"));
    kanso_shims_tls_exit(guard);
    if r_failed(rc) {
        RO_INITED.store(false, Ordering::Release);
    }
    rc
}

unsafe extern "C" fn shim_ro_Finalize() -> u32 {
    let guard = kanso_shims_tls_enter();
    sys_shutdown_locked();
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_ro_LoadNrr(_reg: *mut c_void, _nrr: *const c_void) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_ro_RegisterModuleInfo(_reg: *mut c_void, _nrr: *const c_void) -> u32 {
    log_rust(format_args!("nn::ro::RegisterModuleInfo (accepted, not checked)"));
    RES_OK
}
unsafe extern "C" fn shim_ro_UnloadNrr(_reg: *mut c_void) {}

unsafe extern "C" fn shim_ro_GetBufferSize(out_sz: *mut usize, nro_image: *const c_void) -> u32 {
    if out_sz.is_null() || nro_image.is_null() {
        return RES_RO_INVALID_ARG;
    }
    let hdr = &*(nro_image as *const u8).add(0x10).cast::<NroHeader>();
    if hdr.magic != NROHEADER_MAGIC {
        log_rust(format_args!("nn::ro::GetBufferSize: no NRO header at 0x{:x}", nro_image as usize));
        return RES_RO_INVALID_ARG;
    }
    *out_sz = ((hdr.bss_size as usize) + 0xFFF) & !0xFFF;
    log_rust(format_args!("nn::ro::GetBufferSize -> 0x{:x}", *out_sz));
    RES_OK
}

unsafe extern "C" fn shim_ro_LoadModuleEx(
    out_mod: *mut c_void,
    nro_image: *const c_void,
    bss_buf: *mut c_void,
    bss_sz: usize,
    _bind_flag: c_int,
    _is_debug: bool,
) -> u32 {
    if out_mod.is_null() || nro_image.is_null() {
        return RES_RO_INVALID_ARG;
    }
    let hdr = &*(nro_image as *const u8).add(0x10).cast::<NroHeader>();
    log_rust(format_args!(
        "nn::ro::LoadModule: image=0x{:x} magic=0x{:x} size=0x{:x} bss=0x{:x} buf=0x{:x}+0x{:x}",
        nro_image as usize, hdr.magic, hdr.size, hdr.bss_size, bss_buf as usize, bss_sz
    ));
    if hdr.magic != NROHEADER_MAGIC || hdr.size < 0x80 {
        return RES_RO_INVALID_ARG;
    }

    let nro_size = ((hdr.size as usize) + 0xFFF) & !0xFFF;
    let need_bss = ((hdr.bss_size as usize) + 0xFFF) & !0xFFF;
    if !bss_buf.is_null() && bss_sz < need_bss {
        log_rust(format_args!("nn::ro::LoadModule: the bss buffer is too small"));
        return RES_RO_INVALID_ARG;
    }

    let guard = kanso_shims_tls_enter();
    if !RO_INITED.load(Ordering::Acquire) {
        let rc = ldrRoInitialize();
        if r_succeeded(rc) {
            RO_INITED.store(true, Ordering::Release);
        }
    }

    let nro_host = aligned_alloc(0x1000, nro_size) as *mut u8;
    if nro_host.is_null() {
        log_rust_locked(format_args!("nn::ro::LoadModule: no host memory for 0x{nro_size:x} bytes"));
        kanso_shims_tls_exit(guard);
        return RES_RO_LOAD_FAILED;
    }
    core::ptr::write_bytes(nro_host, 0, nro_size);
    core::ptr::copy_nonoverlapping(nro_image as *const u8, nro_host, hdr.size as usize);
    armDCacheFlush(nro_host as *mut c_void, nro_size);

    let own_bss = if need_bss > 0 {
        let p = aligned_alloc(0x1000, need_bss) as *mut u8;
        if p.is_null() {
            free(nro_host as *mut c_void);
            kanso_shims_tls_exit(guard);
            return RES_RO_LOAD_FAILED;
        }
        core::ptr::write_bytes(p, 0, need_bss);
        armDCacheFlush(p as *mut c_void, need_bss);
        p
    } else {
        null_mut()
    };

    let mut mapped_addr = 0u64;
    log_rust_locked(format_args!("nn::ro::LoadModule: ldrRoLoadNro: calling"));
    let rc = ldrRoLoadNro(&mut mapped_addr, nro_host as u64, nro_size as u64, own_bss as u64, need_bss as u64);
    log_rust_locked(format_args!("nn::ro::LoadModule: ldrRoLoadNro rc=0x{rc:x} at 0x{mapped_addr:x}"));
    if r_failed(rc) || mapped_addr == 0 {
        if !own_bss.is_null() {
            free(own_bss as *mut c_void);
        }
        free(nro_host as *mut c_void);
        kanso_shims_tls_exit(guard);
        return RES_RO_LOAD_FAILED;
    }

    let span = nro_size + need_bss;
    let (sym_ok, init_fns, init_fn, init_arraysz) = active_linker_with_mut(|linker| {
        if let Ok(m) = ElfModule::parse("nn_ro", mapped_addr as usize, span) {
            let idx = linker.modules().len();
            linker.add_module(m);
            let r = linker.link_added_module(idx);
            let added = &linker.modules()[idx];
            let init_fns = added.collect_init_fns();
            let init_fn = added.init_fn;
            let init_arraysz = added.init_arraysz;
            log_rust(format_args!(
                "nn::ro::LoadModule: linked: relocs={} shims={} unresolved={} sample={:?}",
                r.relocs_applied, r.shims_bound, r.unresolved_count, r.unresolved_sample
            ));
            (true, init_fns, init_fn, init_arraysz)
        } else {
            log_rust(format_args!("nn::ro::LoadModule: no MOD0/dynamic section at 0x{mapped_addr:x}"));
            (false, alloc::vec::Vec::new(), 0, 0)
        }
    })
    .unwrap_or((false, alloc::vec::Vec::new(), 0, 0));

    if sym_ok {
        armDCacheFlush(mapped_addr as *mut c_void, span);
        armICacheInvalidate(mapped_addr as *mut c_void, span);
        kanso_svc_register_module(c"nn_ro".as_ptr().cast::<c_char>(), mapped_addr, span);
    }

    // Populate first word of nn::ro::Module if expected non-zero handle
    *(out_mod as *mut u64) = mapped_addr;

    RO_LIST.lock().push(RoEntry {
        module_struct: out_mod as usize,
        nro_host,
        bss_host: own_bss,
        loaded_addr: mapped_addr,
        total_span: span,
    });
    log_rust_locked(format_args!(
        "nn::ro::LoadModule -> 0x{:x} (nro=0x{:x}, bss=0x{:x}, inits={} init=0x{:x} arr_sz=0x{:x})",
        mapped_addr,
        nro_size,
        need_bss,
        init_fns.len(),
        init_fn,
        init_arraysz
    ));
    kanso_shims_tls_exit(guard);
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        for addr in init_fns {
            if addr != 0 {
                let f: unsafe extern "C" fn() = core::mem::transmute(addr);
                f();
            }
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let _ = init_fns;
    RES_OK
}

unsafe extern "C" fn shim_ro_LoadModule(
    out_mod: *mut c_void,
    nro_image: *const c_void,
    bss_buf: *mut c_void,
    bss_sz: usize,
    bind_flag: c_int,
) -> u32 {
    shim_ro_LoadModuleEx(out_mod, nro_image, bss_buf, bss_sz, bind_flag, false)
}

unsafe extern "C" fn shim_ro_UnloadModule(mod_ptr: *mut c_void) -> u32 {
    if mod_ptr.is_null() {
        return RES_RO_INVALID_ARG;
    }
    let key = mod_ptr as usize;
    let removed = {
        let mut list = RO_LIST.lock();
        list.iter().position(|e| e.module_struct == key).map(|pos| list.swap_remove(pos))
    };
    if let Some(e) = removed {
        let fini_fns = active_linker_with_mut(|linker| {
            linker
                .modules()
                .iter()
                .find(|m| m.game_base >= e.loaded_addr as usize && m.game_base < e.loaded_addr as usize + e.total_span)
                .map(|m| m.collect_fini_fns())
                .unwrap_or_default()
        })
        .unwrap_or_default();
        let fini_count = fini_fns.len();
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        for addr in fini_fns {
            if addr != 0 {
                let f: unsafe extern "C" fn() = core::mem::transmute(addr);
                f();
            }
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        let _ = fini_fns;
        let guard = kanso_shims_tls_enter();
        let removed_mods =
            active_linker_with_mut(|linker| linker.remove_module_by_base(e.loaded_addr as usize, e.total_span))
                .unwrap_or(0);
        let rc = ldrRoUnloadNro(e.loaded_addr);
        if !e.nro_host.is_null() {
            free(e.nro_host as *mut c_void);
        }
        if !e.bss_host.is_null() {
            free(e.bss_host as *mut c_void);
        }
        log_rust_locked(format_args!(
            "nn::ro::UnloadModule -> 0x{:x} rc=0x{:x} (removed_from_linker={}, fini={})",
            e.loaded_addr, rc, removed_mods, fini_count
        ));
        kanso_shims_tls_exit(guard);
    }
    RES_OK
}

unsafe extern "C" fn shim_ro_LookupSymbol(out_addr: *mut u64, name: *const c_char) -> u32 {
    if out_addr.is_null() || name.is_null() {
        return RES_RO_INVALID_ARG;
    }
    let sym_b = cstr_bytes(name, 256);
    let Ok(sym_s) = core::str::from_utf8(sym_b) else {
        *out_addr = 0;
        return RES_RO_INVALID_ARG;
    };
    if let Some(addr) = active_linker_with_mut(|l| l.resolve_symbol(sym_s).0).flatten() {
        *out_addr = addr as u64;
        RES_OK
    } else {
        *out_addr = 0;
        RES_RO_INVALID_ARG
    }
}

/// `LookupModuleSymbol(unsigned long*, Module const*, char const*)`: the address of `name` in the module that
/// [`shim_ro_LoadModuleEx`] loaded into `module`. The SDK's own reads the hash tables through the fields of its own
/// `Module` struct, which Kanso's `LoadModule` does not fill (only the first word holds the load address). It read
/// a bloom filter word from an unmapped address and the process died: Minecraft for Nintendo Switch looks up the
/// entry points of `MediaDecoders.NN.nro` right after loading it (run 2026-12-10-minecraft14).
unsafe extern "C" fn shim_ro_LookupModuleSymbol(out_addr: *mut u64, module: *const c_void, name: *const c_char) -> u32 {
    if out_addr.is_null() || module.is_null() || name.is_null() {
        return RES_RO_INVALID_ARG;
    }
    *out_addr = 0;
    let Ok(sym) = core::str::from_utf8(cstr_bytes(name, 256)) else {
        return RES_RO_INVALID_ARG;
    };
    let span = RO_LIST
        .lock()
        .iter()
        .find(|e| e.module_struct == module as usize)
        .map(|e| (e.loaded_addr as usize, e.total_span));
    let Some((base, len)) = span else {
        log_rust(format_args!("nn::ro::LookupModuleSymbol({sym}): a module Kanso did not load"));
        return RES_RO_INVALID_ARG;
    };
    let found = active_linker_with_mut(|l| {
        l.modules()
            .iter()
            .find(|m| m.game_base >= base && m.game_base < base + len)
            .and_then(|m| m.find_defined_symbol(sym))
            .map(|(addr, _)| addr)
    })
    .flatten();
    log_rust(format_args!("nn::ro::LookupModuleSymbol({sym}) -> 0x{:x}", found.unwrap_or(0)));
    match found {
        Some(addr) => {
            *out_addr = addr as u64;
            RES_OK
        }
        None => RES_RO_INVALID_ARG,
    }
}

unsafe extern "C" fn shim_ro_ProtectRelro(
    _a: *const c_void,
    _b: *const c_void,
    _c: *const c_void,
    _d: *const c_void,
    _e: *const c_void,
) {
    let _ = set_op_mode;
}

pub fn register_sys(linker: &mut Linker, is_switch2: bool) {
    let mut reg = |sym: &str, addr: usize| {
        linker.register_shim(sym, addr);
    };

    reg(
        "_ZN2nn4diag34InitializeApplicationAbortObserverEv",
        shim_diag_InitializeApplicationAbortObserver as *const () as usize,
    );
    reg(
        "_ZN2nn2os6detail18NotifyDebuggerImplE22nnosNotificationReasonmm",
        shim_os_NotifyDebugger_noop as *const () as usize,
    );
    reg("nnosNotifyDebugger", shim_os_NotifyDebugger_noop as *const () as usize);
    reg("nndiagStartup", shim_diag_Startup as *const () as usize);
    reg("_ZN2nn2lm10InitializeEv", shim_diag_Startup as *const () as usize);
    reg("_ZN2nn3aoc10InitializeEv", shim_aoc_Initialize as *const () as usize);
    reg("_ZN2nn3aoc8FinalizeEv", shim_aoc_Initialize as *const () as usize);
    reg("_ZN2nn3err26InitializeContextWriterApiEv", shim_err_InitializeContextWriterApi as *const () as usize);
    reg("_ZN2nn3err9ShowErrorENS_6ResultE", shim_err_ShowError as *const () as usize);
    reg("_ZN2nn4pctl10InitializeEv", shim_pctl_Initialize as *const () as usize);
    reg("_ZN2nn4bcat10InitializeEv", shim_offline_ok as *const () as usize);
    reg("_ZN2nn7friends10InitializeEv", shim_offline_ok as *const () as usize);
    reg("_ZN2nn3ssl10InitializeEv", shim_offline_ok as *const () as usize);
    reg("_ZN2nn3ssl8FinalizeEv", shim_offline_ok as *const () as usize);
    reg("_ZN2nn2oe29IsDevelopmentParameterEnabledEv", shim_oe_IsDevelopmentParameterEnabled as *const () as usize);
    reg("_ZN2nn2fs24InitializeForApplicationEv", shim_fs_InitializeForApplication as *const () as usize);
    reg("_ZN2nn2fs28SetLocalApplicationAccessLogEb", shim_fs_SetLocalApplicationAccessLog as *const () as usize);
    reg("_ZN2nn2fs29SetResultHandledByApplicationEb", shim_fs_SetResultHandledByApplication as *const () as usize);
    reg(
        "_ZN2nn2fs32EnableDefaultGlobalFileDataCacheEPvm",
        shim_fs_EnableDefaultGlobalFileDataCache as *const () as usize,
    );
    reg("_ZN2nn2fs25EnableGlobalFileDataCacheEPvm", shim_fs_EnableDefaultGlobalFileDataCache as *const () as usize);
    reg("_ZN2nn2fs26DisableGlobalFileDataCacheEv", shim_fs_DisableGlobalFileDataCache as *const () as usize);
    reg("_ZN2nn2fs29EnableIndividualFileDataCacheEPKcPvm", shim_fs_EnableIndividualFileDataCache as *const () as usize);
    reg("_ZN2nn2fs30DisableIndividualFileDataCacheEPKc", shim_fs_DisableIndividualFileDataCache as *const () as usize);
    reg(
        "_ZN2nn3pdm30QueryApplicationPlayStatisticsEPNS0_25ApplicationPlayStatisticsEPKNS_13ApplicationIdEi",
        shim_pdm_QueryApplicationPlayStatistics_3 as *const () as usize,
    );
    reg(
        "_ZN2nn3pdm30QueryApplicationPlayStatisticsEPNS0_25ApplicationPlayStatisticsERKNS_7account3UidEPKNS_13ApplicationIdEi",
        shim_pdm_QueryApplicationPlayStatistics_4 as *const () as usize,
    );

    reg("_ZN2nn2oe28RequestToRelaunchApplicationEv", shim_oe_RequestToRelaunchApplication as *const () as usize);
    if !is_switch2 && !is_switch2_mode() {
        reg("_ZN2nn2oe10InitializeEv", shim_oe_Initialize as *const () as usize);
        reg("_ZN2nn2oe16GetOperationModeEv", shim_oe_GetOperationMode as *const () as usize);
        reg("_ZN2nn2oe18GetPerformanceModeEv", shim_oe_GetPerformanceMode as *const () as usize);
        reg("_ZN2nn2oe27GetDefaultDisplayResolutionEPiS1_", shim_oe_GetDefaultDisplayResolution as *const () as usize);
        reg(
            "_ZN2nn2oe38GetDefaultDisplayResolutionChangeEventEPNS_2os11SystemEventE",
            shim_oe_GetDefaultDisplayResolutionChangeEvent as *const () as usize,
        );
        reg("_ZN2nn2oe17FinishStartupLogoEv", shim_oe_FinishStartupLogo as *const () as usize);
        reg("_ZN2nn2oe18GetDesiredLanguageEv", shim_oe_GetDesiredLanguage as *const () as usize);
        reg("_ZN2nn2oe25TryPopNotificationMessageEPj", shim_oe_TryPopNotificationMessage as *const () as usize);
        reg("_ZN2nn2oe22PopNotificationMessageEv", shim_oe_PopNotificationMessage as *const () as usize);
        reg(
            "_ZN2nn2oe42SetOperationModeChangedNotificationEnabledEb",
            shim_oe_SetOperationModeChangedNotificationEnabled as *const () as usize,
        );
        reg("_ZN2nn2oe28SetResumeNotificationEnabledEb", shim_oe_SetResumeNotificationEnabled as *const () as usize);
        reg(
            "_ZN2nn2oe44SetPerformanceModeChangedNotificationEnabledEb",
            shim_oe_SetPerformanceModeChangedNotificationEnabled as *const () as usize,
        );
        reg("_ZN2nn2oe20GetCurrentFocusStateEv", shim_oe_GetCurrentFocusState as *const () as usize);
        reg(
            "_ZN2nn2oe20SetFocusHandlingModeENS0_17FocusHandlingModeE",
            shim_oe_SetFocusHandlingMode as *const () as usize,
        );
        reg(
            "_ZN2nn2oe27SetPerformanceConfigurationENS0_15PerformanceModeEi",
            shim_oe_SetPerformanceConfiguration as *const () as usize,
        );
        reg(
            "_ZN2nn2oe27GetPerformanceConfigurationENS0_15PerformanceModeE",
            shim_oe_GetPerformanceConfiguration as *const () as usize,
        );
        reg(
            "_ZN2nn3apm27GetPerformanceConfigurationENS0_15PerformanceModeE",
            shim_oe_GetPerformanceConfiguration as *const () as usize,
        );
        reg("_ZN2nn2oe15SetCpuBoostModeENS0_12CpuBoostModeE", shim_oe_SetCpuBoostMode as *const () as usize);
        reg("_ZN2nn2oe27GetNotificationMessageEventEv", shim_oe_GetNotificationMessageEvent as *const () as usize);
        reg("_ZN2nn2oe17GetPseudoDeviceIdEPNS_4util4UuidE", shim_oe_GetPseudoDeviceId as *const () as usize);
        reg("_ZN2nn2oe25GetProgramTotalActiveTimeEv", shim_oe_GetProgramTotalActiveTime as *const () as usize);
        reg("_ZN2nn2oe17GetDisplayVersionEPNS0_14DisplayVersionE", shim_oe_GetDisplayVersion as *const () as usize);
        reg("_ZN2nn2oe16DisableRecordingEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe15EnableRecordingEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe13MuteRecordingEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe15UnmuteRecordingEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe16EnableScreenShotEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe17DisableScreenShotEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe33EnableAlbumImageTakenNotificationEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe34DisableAlbumImageTakenNotificationEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe31EnterExitRequestHandlingSectionEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe31LeaveExitRequestHandlingSectionEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe29BeginAutoSleepDisabledSectionEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe27EndAutoSleepDisabledSectionEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe23BeginBlockingHomeButtonEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe21EndBlockingHomeButtonEv", shim_oe_Noop as *const () as usize);
        reg(
            "_ZN2nn2oe38SetUserInactivityDetectionTimeExtendedEb",
            shim_oe_SetUserInactivityDetectionTimeExtended as *const () as usize,
        );
        reg(
            "_ZN2nn2oe44SetUserInactivityDetectionTimeExtendedUnsafeEb",
            shim_oe_SetUserInactivityDetectionTimeExtendedUnsafe as *const () as usize,
        );
        reg(
            "_ZN2nn2oe37IsUserInactivityDetectionTimeExtendedEv",
            shim_oe_IsUserInactivityDetectionTimeExtended as *const () as usize,
        );
        reg(
            "_ZN2nn2oe43GetUserInactivityDetectionTimeExtensionModeEv",
            shim_oe_GetUserInactivityDetectionTimeExtensionMode as *const () as usize,
        );
        reg("_ZN2nn2oe13GetRegionCodeEv", shim_oe_GetRegionCode as *const () as usize);
        reg("_ZN2nn2oe21TryPopLaunchParameterEPmPvm", shim_oe_TryPopLaunchParameter as *const () as usize);
        reg("_ZN2nn2oe23GetPreviousProgramIndexEv", shim_oe_GetPreviousProgramIndex as *const () as usize);
        reg("_ZN2nn2oe14ExecuteProgramEiPKvm", shim_oe_ExecuteProgram as *const () as usize);
        reg("_ZN2nn2oe30InitializeCopyrightFrameBufferEPvm", shim_oe_CopyrightOk as *const () as usize);
        reg("_ZN2nn2oe17SetCopyrightImageEPKvmiiiiNS0_16WindowOriginModeE", shim_oe_CopyrightOk as *const () as usize);
        reg("_ZN2nn2oe22SetCopyrightVisibilityEb", shim_oe_NoopBool as *const () as usize);
        reg("_ZN2nn5album10InitializeEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn5album8FinalizeEv", shim_oe_Noop as *const () as usize);
        reg(
            "_ZN2nn5album21SaveCurrentScreenshotENS0_17AlbumReportOptionE",
            shim_album_SaveCurrentScreenshot as *const () as usize,
        );
        reg(
            "_ZN2nn5album14SaveScreenshotEPKvmNS0_9ImageSizeENS0_17AlbumReportOptionE",
            shim_album_SaveScreenshot as *const () as usize,
        );
        reg(
            "_ZN2nn5album14SaveScreenshotEPKvmNS0_9ImageSizeENS0_16ImageOrientationENS0_17AlbumReportOptionE",
            shim_album_SaveScreenshot as *const () as usize,
        );
        reg(
            "_ZN2nn5album22SaveAndShareScreenshotEPNS0_7ShareIdEPKvmNS0_9ImageSizeENS0_17AlbumReportOptionERKNS_7account3UidEPKc",
            shim_album_SaveAndShareScreenshot as *const () as usize,
        );
        reg(
            "_ZN2nn5album21GetSharePostedLastUrlEPcmRKNS0_7ShareIdE",
            shim_album_GetSharePostedLastUrl as *const () as usize,
        );
        reg("_ZN2nn5prepo10PlayReport4SaveERKNS_7account3UidE", shim_prepo_SaveOk as *const () as usize);
        reg("_ZN2nn5prepo10PlayReport4SaveEv", shim_prepo_SaveOk as *const () as usize);
        reg("_ZN2nn2am23GetAppletResourceUserIdEv", shim_am_GetAppletResourceUserId as *const () as usize);
        reg("_ZN2nn6applet23GetAppletResourceUserIdEv", shim_am_GetAppletResourceUserId as *const () as usize);
        reg("_ZN2nn3hid7utility23GetAppletResourceUserIdEv", shim_am_GetAppletResourceUserId as *const () as usize);
        reg("_ZN2nn6hidbus6detail23GetAppletResourceUserIdEv", shim_am_GetAppletResourceUserId as *const () as usize);
        reg("_ZN2nn8irsensor6detail23GetAppletResourceUserIdEv", shim_am_GetAppletResourceUserId as *const () as usize);
        reg("_ZN2nn2os13GetSystemTickEv", shim_os_GetSystemTick as *const () as usize);
        reg("_ZN2nn2os20GetSystemTickOrderedEv", shim_os_GetSystemTick as *const () as usize);
        reg("_ZN2nn2os22GetSystemTickFrequencyEv", shim_os_GetSystemTickFrequency as *const () as usize);
        reg("_ZN2nn2os14FlushDataCacheEPKvm", shim_os_FlushDataCache as *const () as usize);
        reg("_ZN2nn2os14FlushDataCacheEPvm", shim_os_FlushDataCache as *const () as usize);
        reg("_ZN2nn2os17ConvertToTimeSpanENS0_4TickE", shim_os_ConvertToTimeSpan as *const () as usize);
        reg("_ZNK2nn2os4Tick10ToTimeSpanEv", shim_os_Tick_ToTimeSpan as *const () as usize);
        reg("_ZN2nn2os13ConvertToTickENS_8TimeSpanE", shim_os_ConvertToTick as *const () as usize);
        reg("nnosGetSystemTick", shim_os_GetSystemTick as *const () as usize);
        reg("nnosGetSystemTickFrequency", shim_os_GetSystemTickFrequency as *const () as usize);
        reg("_ZN2nn4nifm10InitializeEv", shim_nifm_Initialize as *const () as usize);
        reg("_ZN2nn4nifm18IsNetworkAvailableEv", shim_nifm_False as *const () as usize);
        reg("_ZN2nn4nifm20CancelNetworkRequestEv", shim_nifm_Noop as *const () as usize);
        reg("_ZN2nn4nifm20SubmitNetworkRequestEv", shim_nifm_Noop as *const () as usize);
        reg(
            "_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE",
            shim_nifm_GetCurrentProxySetting as *const () as usize,
        );
        reg("_ZN2nn4nifm22IsNetworkRequestOnHoldEv", shim_nifm_False as *const () as usize);
        reg("_ZN2nn4nifm27SubmitNetworkRequestAndWaitEv", shim_nifm_Noop as *const () as usize);
        reg("_ZN2nn4nifm31HandleNetworkRequestErrorResultEv", shim_nifm_False as *const () as usize);
        reg("_ZN2nn4nifm26HandleNetworkRequestResultEv", shim_nifm_False as *const () as usize);
        reg("_ZN2nn4nifm19SetLocalNetworkModeEb", shim_nifm_Noop as *const () as usize);
        reg(
            "_ZN2nn4nifm22GetCurrentIpConfigInfoEP7in_addrS2_S2_S2_S2_",
            shim_nifm_GetCurrentIpConfigInfo as *const () as usize,
        );
        reg(
            "_ZN2nn4nifm22GetCurrentIpConfigInfoEPNS_6socket6InAddrES3_S3_S3_S3_",
            shim_nifm_GetCurrentIpConfigInfo as *const () as usize,
        );
        reg(
            "_ZN2nn4nifm26GetCurrentPrimaryIpAddressEP7in_addr",
            shim_nifm_GetCurrentPrimaryIpAddress as *const () as usize,
        );
        reg("_ZN2nn2oe17EnableCrashReportEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe18DisableCrashReportEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe24GetExpectedVolumeBalanceEPfS1_", shim_oe_GetExpectedVolumeBalance as *const () as usize);
        reg("_ZN2nn2oe24SetExpectedVolumeBalanceEff", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe27SetPerformanceConfigurationEi", shim_oe_SetCpuBoostMode as *const () as usize);
        reg("_ZN2nn2oe14RestartProgramEPKvm", shim_oe_RestartProgram as *const () as usize);
        reg(
            "_ZN2nn2oe38GetHealthWarningDisappearedSystemEventEv",
            shim_oe_GetHealthWarningDisappearedSystemEvent as *const () as usize,
        );
        // These go through the applet proxy that the SDK makes in `nn::oe::Initialize`, which Kanso takes over:
        // the SDK's getters give null and the call faults (Super Smash Bros. Ultimate: `nn::pl::IsVrMode` after
        // its first frame, run 2026-12-09-ssbu09). The console has no VR mode, no illuminance sensor that the
        // game may read, and keeps its own screen and TV power state.
        reg("_ZN2nn2pl8IsVrModeEv", shim_nifm_False as *const () as usize);
        reg("_ZN2nn2pl11BeginVrModeEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2pl9EndVrModeEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2pl22IsIlluminanceAvailableEv", shim_nifm_False as *const () as usize);
        reg("_ZN2nn2pl21GetCurrentIlluminanceEv", shim_pl_GetCurrentIlluminance as *const () as usize);
        reg("_ZN2nn2pl21GetCurrentIlluminanceEPb", shim_pl_GetCurrentIlluminanceOverLimit as *const () as usize);
        reg("_ZN2nn2oe20SwitchLcdBacklightOnEv", shim_oe_Noop as *const () as usize);
        reg("_ZN2nn2oe21SwitchLcdBacklightOffEv", shim_oe_Noop as *const () as usize);
        reg(
            "_ZN2nn2oe27SetTvPowerStateMatchingModeENS0_24TvPowerStateMatchingModeE",
            shim_oe_NoopU32 as *const () as usize,
        );
    }

    reg("_ZN2nn7account10InitializeEv", shim_account_Initialize as *const () as usize);
    reg(
        "_ZN2nn7account19OpenPreselectedUserEPNS0_10UserHandleE",
        shim_account_OpenPreselectedUser as *const () as usize,
    );
    reg(
        "_ZN2nn7account22TryOpenPreselectedUserEPNS0_10UserHandleE",
        shim_account_TryOpenPreselectedUser as *const () as usize,
    );
    reg("_ZN2nn7account8OpenUserEPNS0_10UserHandleERKNS0_3UidE", shim_account_OpenUser as *const () as usize);
    reg("_ZN2nn7account9GetUserIdEPNS0_3UidERKNS0_10UserHandleE", shim_account_GetUserId as *const () as usize);
    reg("_ZN2nn7account9CloseUserERKNS0_10UserHandleE", shim_account_CloseUser as *const () as usize);
    reg("_ZN2nn7account10CloseUserERKNS0_10UserHandleE", shim_account_CloseUser as *const () as usize);
    reg("_ZN2nn7account17GetLastOpenedUserEPNS0_3UidE", shim_account_GetLastOpenedUser as *const () as usize);
    reg("_ZN2nn7account12ListAllUsersEPiPNS0_3UidEi", shim_account_ListAllUsers as *const () as usize);
    reg("_ZN2nn7account12GetUserCountEPi", shim_account_GetUserCount as *const () as usize);
    reg(
        "_ZN2nn7account32IsNetworkServiceAccountAvailableEPbRKNS0_10UserHandleE",
        shim_account_IsNetworkServiceAccountAvailable as *const () as usize,
    );
    reg(
        "_ZN2nn7account36EnsureNetworkServiceAccountAvailableERKNS0_10UserHandleE",
        shim_account_NsaUnavailable as *const () as usize,
    );
    reg(
        "_ZN2nn7account37LoadNetworkServiceAccountIdTokenCacheEPmPcmRKNS0_10UserHandleE",
        shim_account_NsaUnavailable as *const () as usize,
    );
    reg(
        "_ZN2nn7account44EnsureNetworkServiceAccountIdTokenCacheAsyncEPNS0_12AsyncContextERKNS0_10UserHandleE",
        shim_account_NsaUnavailable as *const () as usize,
    );
    reg("_ZN2nn7account11GetNicknameEPNS0_8NicknameERKNS0_3UidE", shim_account_GetNickname as *const () as usize);
    reg("_ZN2nn7account13PushOpenUsersEv", shim_account_PushOpenUsers as *const () as usize);
    reg("_ZN2nn7account12PopOpenUsersEPiPNS0_10UserHandleEi", shim_account_PopOpenUsers as *const () as usize);
    reg("_ZN2nn3aoc17CountAddOnContentEv", shim_aoc_CountAddOnContent as *const () as usize);
    reg(
        "_ZN2nn3aoc32CountAddOnContentByApplicationIdENS_13ApplicationIdE",
        shim_aoc_CountAddOnContentByApplicationId as *const () as usize,
    );
    reg(
        "_ZN2nn3aoc32CountAddOnContentByApplicationIdENS_3ncm13ApplicationIdE",
        shim_aoc_CountAddOnContentByApplicationId as *const () as usize,
    );
    reg("_ZN2nn3aoc16ListAddOnContentEPiii", shim_aoc_ListAddOnContent as *const () as usize);
    reg(
        "_ZN2nn3aoc31ListAddOnContentByApplicationIdEPiiiNS_13ApplicationIdE",
        shim_aoc_ListAddOnContentByApplicationId as *const () as usize,
    );
    reg(
        "_ZN2nn3aoc31ListAddOnContentByApplicationIdEPiiiNS_3ncm13ApplicationIdE",
        shim_aoc_ListAddOnContentByApplicationId as *const () as usize,
    );
    reg(
        "_ZN2nn3aoc34CheckAddOnContentMountStatusChangeEv",
        shim_aoc_CheckAddOnContentMountStatusChange as *const () as usize,
    );
    reg(
        "_ZN2nn3aoc31GetAddOnContentListChangedEventEv",
        shim_aoc_GetAddOnContentListChangedEvent as *const () as usize,
    );
    reg(
        "_ZN2nn3aoc30GetAddOnContentListChangedEventEv",
        shim_aoc_GetAddOnContentListChangedEvent as *const () as usize,
    );
    reg(
        "_ZN2nn3aoc31GetAddOnContentListChangedEventEPNS_2os11SystemEventE",
        shim_aoc_GetAddOnContentListChangedEventOut as *const () as usize,
    );

    reg("_ZN2nn2ro10InitializeEv", shim_ro_Initialize as *const () as usize);
    reg("_ZN2nn2ro8FinalizeEv", shim_ro_Finalize as *const () as usize);
    reg("_ZN2nn2ro7LoadNrrEPNS0_16RegistrationInfoEPKv", shim_ro_LoadNrr as *const () as usize);
    reg("_ZN2nn2ro9UnloadNrrEPNS0_16RegistrationInfoE", shim_ro_UnloadNrr as *const () as usize);
    reg("_ZN2nn2ro18RegisterModuleInfoEPNS0_16RegistrationInfoEPKv", shim_ro_RegisterModuleInfo as *const () as usize);
    reg("_ZN2nn2ro20UnregisterModuleInfoEPNS0_16RegistrationInfoE", shim_ro_UnloadNrr as *const () as usize);
    reg("_ZN2nn2ro13GetBufferSizeEPmPKv", shim_ro_GetBufferSize as *const () as usize);
    reg("_ZN2nn2ro10LoadModuleEPNS0_6ModuleEPKvPvmNS0_8BindFlagE", shim_ro_LoadModule as *const () as usize);
    reg("_ZN2nn2ro10LoadModuleEPNS0_6ModuleEPKvPvmi", shim_ro_LoadModule as *const () as usize);
    reg("_ZN2nn2ro10LoadModuleEPNS0_6ModuleEPKvPvmib", shim_ro_LoadModuleEx as *const () as usize);
    reg("_ZN2nn2ro12UnloadModuleEPNS0_6ModuleE", shim_ro_UnloadModule as *const () as usize);
    reg("_ZN2nn2ro12LookupSymbolEPmPKc", shim_ro_LookupSymbol as *const () as usize);
    reg("_ZN2nn2ro18LookupModuleSymbolEPmPKNS0_6ModuleEPKc", shim_ro_LookupModuleSymbol as *const () as usize);
    reg("_ZN2nn2ro12ProtectRelroEPKvS2_S2_S2_S2_", shim_ro_ProtectRelro as *const () as usize);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_tick_scaling_to_19_2mhz() {
        assert_eq!(scale_tick_to_19_2mhz(19_200_000, 19_200_000), 19_200_000);
        assert_eq!(scale_tick_to_19_2mhz(38_400_000, 38_400_000), 19_200_000);
        assert_eq!(scale_tick_to_19_2mhz(0, 0), 0);
        assert_eq!(tick_to_timespan_ns(19_200_000), 1_000_000_000);
        assert_eq!(timespan_ns_to_tick(1_000_000_000), 19_200_000);
    }

    /// The SDK's own `LookupModuleSymbol` reads a `Module` struct that Kanso's `LoadModule` does not fill and dies
    /// (Minecraft for Nintendo Switch, run 2026-12-10-minecraft14). Kanso must answer it.
    #[test]
    fn module_symbols_are_looked_up_by_kanso() {
        let mut linker = Linker::new();
        register_sys(&mut linker, false);
        assert!(linker.resolve_symbol("_ZN2nn2ro18LookupModuleSymbolEPmPKNS0_6ModuleEPKc").1);
        unsafe {
            let mut out = 7u64;
            let module = [0u64; 8];
            let rc = shim_ro_LookupModuleSymbol(&mut out, module.as_ptr().cast(), c"nnMain".as_ptr());
            assert_eq!(rc, RES_RO_INVALID_ARG, "a module Kanso did not load has no symbols");
            assert_eq!(out, 0);
            let rc = shim_ro_LookupModuleSymbol(core::ptr::null_mut(), module.as_ptr().cast(), c"nnMain".as_ptr());
            assert_eq!(rc, RES_RO_INVALID_ARG);
        }
    }

    #[test]
    fn oe_notification_event_initializes_without_lock_order_violation() {
        unsafe {
            let p1 = shim_oe_GetNotificationMessageEvent();
            let p2 = shim_oe_GetNotificationMessageEvent();
            assert!(!p1.is_null());
            assert_eq!(p1, p2);
            assert!(!OE_NOTIF_EVENT.is_locked());
        }
    }

    #[test]
    fn aoc_and_offline_stubs_register_and_return_expected_defaults() {
        unsafe {
            assert_eq!(shim_aoc_CountAddOnContent(), 0);
            assert_eq!(shim_aoc_CountAddOnContentByApplicationId(0x0100), 0);
            let mut buf = [7i32; 4];
            assert_eq!(shim_aoc_ListAddOnContent(buf.as_mut_ptr(), 0, 4), 0);
            assert_eq!(shim_aoc_ListAddOnContentByApplicationId(buf.as_mut_ptr(), 0, 4, 0x0100), 0);
            assert!(!shim_aoc_CheckAddOnContentMountStatusChange());
            assert!(!shim_oe_IsDevelopmentParameterEnabled());
            assert_eq!(shim_offline_ok(), RES_OK);

            let e1 = shim_aoc_GetAddOnContentListChangedEvent();
            let e2 = shim_aoc_GetAddOnContentListChangedEvent();
            assert!(!e1.is_null());
            assert_eq!(e1, e2);
            assert!(!AOC_CHANGED_EVENT.is_locked());
        }

        let mut linker = Linker::new();
        register_sys(&mut linker, false);
        for sym in [
            "_ZN2nn3aoc10InitializeEv",
            "_ZN2nn3aoc16ListAddOnContentEPiii",
            "_ZN2nn3aoc34CheckAddOnContentMountStatusChangeEv",
            "_ZN2nn3aoc30GetAddOnContentListChangedEventEv",
            "_ZN2nn3aoc31GetAddOnContentListChangedEventEv",
            "_ZN2nn3aoc31GetAddOnContentListChangedEventEPNS_2os11SystemEventE",
            "_ZN2nn4bcat10InitializeEv",
            "_ZN2nn7friends10InitializeEv",
            "_ZN2nn2oe29IsDevelopmentParameterEnabledEv",
            "_ZN2nn3ssl10InitializeEv",
            "_ZN2nn3ssl8FinalizeEv",
        ] {
            assert!(linker.resolve_symbol(sym).1, "missing shim {sym}");
        }
    }

    #[test]
    fn oe_inactivity_region_and_album_shims_work() {
        let lang_u64 = |s: &[u8]| -> u64 {
            let mut b = [0u8; 8];
            b[..s.len()].copy_from_slice(s);
            u64::from_le_bytes(b)
        };
        assert_eq!(region_code_from_lang(lang_u64(b"ja")), 0);
        assert_eq!(region_code_from_lang(lang_u64(b"en-US")), 1);
        assert_eq!(region_code_from_lang(lang_u64(b"de")), 2);
        assert_eq!(region_code_from_lang(lang_u64(b"zh-Hans")), 4);

        unsafe {
            shim_oe_SetUserInactivityDetectionTimeExtended(true);
            assert!(shim_oe_IsUserInactivityDetectionTimeExtended());
            assert_eq!(shim_oe_GetUserInactivityDetectionTimeExtensionMode(), 1);
            shim_oe_SetUserInactivityDetectionTimeExtendedUnsafe(true);
            assert!(shim_oe_IsUserInactivityDetectionTimeExtended());
            assert_eq!(shim_oe_GetUserInactivityDetectionTimeExtensionMode(), 2);
            shim_oe_SetUserInactivityDetectionTimeExtended(false);
            assert!(!shim_oe_IsUserInactivityDetectionTimeExtended());
            assert_eq!(shim_oe_GetUserInactivityDetectionTimeExtensionMode(), 0);
            assert_eq!(shim_album_SaveCurrentScreenshot(0), RES_OK);
        }

        let mut linker = Linker::new();
        register_sys(&mut linker, false);
        for sym in [
            "_ZN2nn2oe37IsUserInactivityDetectionTimeExtendedEv",
            "_ZN2nn2oe43GetUserInactivityDetectionTimeExtensionModeEv",
            "_ZN2nn2oe33EnableAlbumImageTakenNotificationEv",
            "_ZN2nn2oe34DisableAlbumImageTakenNotificationEv",
            "_ZN2nn5album21SaveCurrentScreenshotENS0_17AlbumReportOptionE",
            "_ZN2nn2oe13GetRegionCodeEv",
            "_ZN2nn2oe22PopNotificationMessageEv",
            "_ZN2nn2oe27GetPerformanceConfigurationENS0_15PerformanceModeE",
            "_ZN2nn3apm27GetPerformanceConfigurationENS0_15PerformanceModeE",
            "_ZN2nn2oe38GetDefaultDisplayResolutionChangeEventEPNS_2os11SystemEventE",
            "_ZN2nn2fs29EnableIndividualFileDataCacheEPKcPvm",
            "_ZN2nn2fs30DisableIndividualFileDataCacheEPKc",
            "_ZN2nn3pdm30QueryApplicationPlayStatisticsEPNS0_25ApplicationPlayStatisticsEPKNS_13ApplicationIdEi",
            "_ZN2nn3pdm30QueryApplicationPlayStatisticsEPNS0_25ApplicationPlayStatisticsERKNS_7account3UidEPKNS_13ApplicationIdEi",
            "_ZN2nn5album22SaveAndShareScreenshotEPNS0_7ShareIdEPKvmNS0_9ImageSizeENS0_17AlbumReportOptionERKNS_7account3UidEPKc",
            "_ZN2nn5album21GetSharePostedLastUrlEPcmRKNS0_7ShareIdE",
        ] {
            assert!(linker.resolve_symbol(sym).1, "missing shim {sym}");
        }

        unsafe {
            assert_eq!(shim_oe_GetPerformanceConfiguration(0), 0x0002_0003);
            assert_eq!(shim_oe_GetPerformanceConfiguration(1), 0x0002_0002);
            shim_oe_SetPerformanceConfiguration(0, 0x0002_0004);
            shim_oe_SetPerformanceConfiguration(1, 0x9222_0008u32 as c_int);
            assert_eq!(shim_oe_GetPerformanceConfiguration(0), 0x0002_0004);
            assert_eq!(shim_oe_GetPerformanceConfiguration(1), 0x9222_0008u32 as c_int);
            shim_oe_SetPerformanceConfiguration(0, 0x0002_0003);
            shim_oe_SetPerformanceConfiguration(1, 0x0002_0002);
            let mut ev_buf = [0u64; 8];
            shim_oe_GetDefaultDisplayResolutionChangeEvent(core::ptr::null_mut());
            shim_oe_GetDefaultDisplayResolutionChangeEvent(ev_buf.as_mut_ptr().cast());
            assert_eq!(shim_oe_CopyrightOk(), RES_OK);
            assert_eq!(shim_fs_EnableIndividualFileDataCache(core::ptr::null(), core::ptr::null_mut(), 0), RES_OK);
            shim_fs_DisableIndividualFileDataCache(core::ptr::null());
            let mut stats = [0xFFu8; 24];
            let n =
                shim_pdm_QueryApplicationPlayStatistics_4(stats.as_mut_ptr(), core::ptr::null(), core::ptr::null(), 1);
            assert_eq!(n, 0);
            assert!(stats.iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn account_user_handle_and_pop_open_users_match_hos_semantics() {
        assert_eq!(core::mem::size_of::<UserHandle>(), 24);
        unsafe {
            OPEN_USERS_PUSHED.store(false, Ordering::Release);

            // Cold boot: PopOpenUsers reports 0 pushed users so games fall back to TryOpenPreselectedUser.
            let mut cnt = -1;
            let mut handles = [UserHandle { id: AccountUid { uid: [9, 9] }, _data: 0xdead_beef }];
            assert_eq!(shim_account_PopOpenUsers(&mut cnt, handles.as_mut_ptr(), 1), RES_OK);
            assert_eq!(cnt, 0);

            // After PushOpenUsers, PopOpenUsers pops once with zeroed _data, then resets to 0.
            assert_eq!(shim_account_PushOpenUsers(), RES_OK);
            assert_eq!(shim_account_PopOpenUsers(&mut cnt, handles.as_mut_ptr(), 1), RES_OK);
            assert_eq!(cnt, 1);
            assert_eq!(handles[0]._data, 0);
            assert_eq!(shim_account_PopOpenUsers(&mut cnt, handles.as_mut_ptr(), 1), RES_OK);
            assert_eq!(cnt, 0);

            // OpenPreselectedUser / TryOpenPreselectedUser / OpenUser zero _data and round-trip GetUserId.
            let sentinel = UserHandle { id: AccountUid { uid: [0, 0] }, _data: 0x1234_5678 };
            let mut h = sentinel;
            assert_eq!(shim_account_OpenPreselectedUser(&mut h), RES_OK);
            assert_eq!(h._data, 0);

            h = sentinel;
            let custom = AccountUid { uid: [0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff00] };
            assert_eq!(shim_account_OpenUser(&mut h, &custom), RES_OK);
            assert_eq!(h._data, 0);
            let mut uid_out = AccountUid::default();
            assert_eq!(shim_account_GetUserId(&mut uid_out, &h), RES_OK);
            assert_eq!(uid_out.uid, custom.uid);

            h = sentinel;
            assert!(!shim_account_TryOpenPreselectedUser(core::ptr::null_mut()));
            let _ = shim_account_TryOpenPreselectedUser(&mut h);
            assert_eq!(h._data, 0);
        }
    }

    #[test]
    fn oe_notifications_queue_and_pop_in_order() {
        unsafe {
            PENDING_OE_NOTIFS.store(0, Ordering::Release);
            OP_MODE_NOTIF_EN.store(false, Ordering::Release);
            PERF_MODE_NOTIF_EN.store(false, Ordering::Release);

            notify_op_mode_changed();
            let mut msg = 0u32;
            assert!(!shim_oe_TryPopNotificationMessage(&mut msg));

            shim_oe_SetOperationModeChangedNotificationEnabled(true);
            shim_oe_SetPerformanceModeChangedNotificationEnabled(true);
            notify_op_mode_changed();

            assert!(shim_oe_TryPopNotificationMessage(&mut msg));
            assert_eq!(msg, 30);
            assert!(shim_oe_TryPopNotificationMessage(&mut msg));
            assert_eq!(msg, 31);
            assert!(!shim_oe_TryPopNotificationMessage(&mut msg));

            notify_op_mode_changed();
            assert_eq!(shim_oe_PopNotificationMessage(), 30);
            assert_eq!(shim_oe_PopNotificationMessage(), 31);
            assert!(!shim_oe_TryPopNotificationMessage(&mut msg));

            OP_MODE_NOTIF_EN.store(false, Ordering::Release);
            PERF_MODE_NOTIF_EN.store(false, Ordering::Release);
            PENDING_OE_NOTIFS.store(0, Ordering::Release);
        }
    }
}
