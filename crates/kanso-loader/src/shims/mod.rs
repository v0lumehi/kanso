#![allow(dead_code, non_snake_case)]

pub mod account;
pub mod aoc_mount;
pub mod core;
pub mod diag;
pub mod err;
pub mod fs;
pub mod fs_dir;
pub mod hid_applet;
pub mod mii_applet;
pub mod online;
pub mod pl;
pub mod run_logs;
pub mod shop;
pub mod swkbd;
pub mod sys;
pub mod sysdata_mount;
pub mod thread_tags;
pub mod web;

use ::core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use alloc::alloc::{alloc, dealloc, Layout};
use alloc::string::String;
use alloc::vec::Vec;

use crate::elf_link::Linker;
use crate::ffi_switch::{
    accountExit, accountInitialize, accountListAllUsers, appletGetAppletResourceUserId, appletGetMessage,
    appletGetOperationMode, appletProcessMessage, envGetUserIdStorage, heapGetFreeSize, heapGetTotalSize, r_succeeded,
    setExit, setGetLanguageCode, setInitialize, svcGetInfo, svcSetHeapSize, AccountUid, KansoGameRuntimeConfig,
    NnOsMemoryInfo, ACCOUNT_SERVICE_TYPE_APPLICATION, ACC_USER_LIST_SIZE, RES_OK, RES_OS_OUT_OF_MEMORY,
};
use crate::heap_plan::{game_view_free, query_memory_free};
use crate::prof::SpinLock;
use crate::shims::core::{
    close_log_fd_locked, init_libounce_tls_tail, kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked,
    set_log_enabled,
};
use crate::shims::fs::fixed_cstr_bytes;

static SHIM_CFG: SpinLock<KansoGameRuntimeConfig> = SpinLock::new_ranked(
    KansoGameRuntimeConfig {
        game_dir: [0; 512],
        mod_romfs_dir: [0; 512],
        save_dir: [0; 512],
        menu_path: [0; 512],
        display_version: [0; 16],
        title_id: 0,
        requested_memory_mb: 0,
        log_enabled: false,
        _pad: [0; 3],
    },
    "SHIM_CFG",
    35,
);

static CACHED_UID: SpinLock<AccountUid> = SpinLock::new_ranked(AccountUid { uid: [0; 2] }, "CACHED_UID", 35);
static CACHED_ARUID: AtomicU64 = AtomicU64::new(0);
static CACHED_OP_MODE: AtomicU32 = AtomicU32::new(0);
static CACHED_CONSOLE_OP_MODE: AtomicU32 = AtomicU32::new(0);
static TITLE_DISPLAY_MODE: AtomicU8 = AtomicU8::new(0);
static CACHED_LANG_CODE: AtomicU64 = AtomicU64::new(0x0000_0053_552D_6E65); // "en-US\0\0\0"
static IS_SWITCH2_MODE: AtomicBool = AtomicBool::new(false);
static SHIMS_INITED: AtomicBool = AtomicBool::new(false);

static ACTIVE_LINKER_PTR: AtomicUsize = AtomicUsize::new(0);
static LINKER_LOCK: SpinLock<()> = SpinLock::new_ranked((), "LINKER_LOCK", 35);

pub fn set_active_linker(ptr: Option<*mut Linker>) {
    ACTIVE_LINKER_PTR.store(ptr.map(|p| p as usize).unwrap_or(0), Ordering::Release);
}

pub fn active_linker_with_mut<R>(f: impl FnOnce(&mut Linker) -> R) -> Option<R> {
    let _g = LINKER_LOCK.lock();
    let p = ACTIVE_LINKER_PTR.load(Ordering::Acquire) as *mut Linker;
    if p.is_null() {
        None
    } else {
        Some(unsafe { f(&mut *p) })
    }
}

pub fn runtime_cfg_copy() -> KansoGameRuntimeConfig {
    *SHIM_CFG.lock()
}

pub fn runtime_cfg_mod_romfs_dir() -> Option<Vec<u8>> {
    let cfg = *SHIM_CFG.lock();
    let b = fixed_cstr_bytes(&cfg.mod_romfs_dir);
    if b.is_empty() {
        None
    } else {
        Some(b.to_vec())
    }
}

struct ModRomfsOverrides {
    extra_dirs: Vec<Vec<u8>>,
    disabled_files: Vec<String>,
}

static MOD_ROMFS_OVERRIDES: SpinLock<ModRomfsOverrides> =
    SpinLock::new_ranked(ModRomfsOverrides { extra_dirs: Vec::new(), disabled_files: Vec::new() }, "MOD_ROMFS", 35);

pub fn set_mod_romfs_overrides(extra_dirs: Vec<Vec<u8>>, disabled_files: Vec<String>) {
    let mut g = MOD_ROMFS_OVERRIDES.lock();
    g.extra_dirs = extra_dirs;
    g.disabled_files = disabled_files;
}

pub fn runtime_mod_romfs_dirs() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(primary) = runtime_cfg_mod_romfs_dir() {
        out.push(primary);
    }
    let g = MOD_ROMFS_OVERRIDES.lock();
    for d in &g.extra_dirs {
        if !d.is_empty() {
            out.push(d.clone());
        }
    }
    out
}

pub fn is_mod_romfs_file_disabled(rel: &[u8]) -> bool {
    let trimmed = {
        let mut s = rel;
        while let Some(&b'/' | &b'\\') = s.first() {
            s = &s[1..];
        }
        s
    };
    let Ok(rel_s) = ::core::str::from_utf8(trimmed) else {
        return false;
    };
    let g = MOD_ROMFS_OVERRIDES.lock();
    g.disabled_files.iter().any(|d| d.eq_ignore_ascii_case(rel_s))
}

pub fn runtime_cfg_save_dir() -> Option<Vec<u8>> {
    let cfg = *SHIM_CFG.lock();
    let b = fixed_cstr_bytes(&cfg.save_dir);
    if b.is_empty() {
        None
    } else {
        Some(b.to_vec())
    }
}

pub fn cached_uid() -> AccountUid {
    *CACHED_UID.lock()
}

pub fn cached_aruid() -> u64 {
    CACHED_ARUID.load(Ordering::Acquire)
}

pub fn cached_op_mode() -> u32 {
    CACHED_OP_MODE.load(Ordering::Acquire)
}

pub fn cached_console_op_mode() -> u32 {
    CACHED_CONSOLE_OP_MODE.load(Ordering::Acquire)
}

pub fn cached_lang_code() -> u64 {
    CACHED_LANG_CODE.load(Ordering::Acquire)
}

pub fn is_switch2_mode() -> bool {
    IS_SWITCH2_MODE.load(Ordering::Acquire)
}

pub fn set_op_mode(op_mode: i32) {
    CACHED_OP_MODE.store(if op_mode != 0 { 1 } else { 0 }, Ordering::Release);
}

/// Syncs `CACHED_CONSOLE_OP_MODE` with live HOS state; in `DisplayMode::Auto`, also updates `CACHED_OP_MODE`
/// and queues `nn::oe` mode-changed notifications. Returns `true` when the console mode changed.
pub(crate) fn sync_live_console_op_mode(console_mode: u32) -> bool {
    let live = u32::from(console_mode != 0);
    let prev = CACHED_CONSOLE_OP_MODE.swap(live, Ordering::AcqRel);
    if live == prev {
        return false;
    }
    if TITLE_DISPLAY_MODE.load(Ordering::Acquire) == 1 {
        CACHED_OP_MODE.store(live, Ordering::Release);
        sys::notify_op_mode_changed();
    }
    true
}

/// Pumps pending HOS applet messages under libounce TLS (`kanso_shims_tls_enter`) so `appletGetOperationMode()`
/// and `nwindowSetModeDimensions` stay current on live dock/undock.
///
/// # Safety
/// Must be called while holding `kanso_shims_tls_enter()` so libounce's `applet` TLS/service session is active.
pub(crate) unsafe fn pump_applet_messages_locked() -> bool {
    if is_switch2_mode() {
        return false;
    }
    let mut mode_msg = false;
    for _ in 0..8 {
        let mut msg = 0u32;
        if !r_succeeded(appletGetMessage(&mut msg)) {
            break;
        }
        let _ = appletProcessMessage(msg);
        if msg == 30 || msg == 31 {
            mode_msg = true;
        }
        if matches!(msg, 4 | 15 | 16 | 30 | 31) {
            log_rust_locked(format_args!("[applet] msg={msg}"));
        }
    }
    let live = u32::from(appletGetOperationMode() != 0);
    let changed = sync_live_console_op_mode(live);
    if changed {
        log_rust_locked(format_args!("[applet] console op_mode changed -> {live} (game op_mode={})", cached_op_mode()));
    }
    changed || mode_msg
}

// ---------------------------------------------------------------------------
// Game Heap State (dynamic Vec of allocated blocks)
// ---------------------------------------------------------------------------

struct GameHeapBlock {
    in_use: bool,
    addr: usize,
    size: usize,
    dyn_alloc: bool,
}

struct GameHeapState {
    pool_base: usize,
    pool_size: usize,
    pool_used: usize,
    heap_limit: usize,
    via_svc_heap: bool,
    svc_host_size: u64,
    dynamic_mode: bool,
    qmem_logs: u32,
    blocks: Vec<GameHeapBlock>,
}

impl GameHeapState {
    const fn new() -> Self {
        Self {
            pool_base: 0,
            pool_size: 0,
            pool_used: 0,
            heap_limit: 0,
            via_svc_heap: false,
            svc_host_size: 0,
            dynamic_mode: false,
            qmem_logs: 0,
            blocks: Vec::new(),
        }
    }
}

static GAME_HEAP: SpinLock<GameHeapState> = SpinLock::new_ranked(GameHeapState::new(), "GAME_HEAP", 35);
static GAME_HEAP_USED_BYTES: AtomicUsize = AtomicUsize::new(0);

/// Bytes currently allocated to the game via `AllocateMemoryBlock` / `SetMemoryHeapSize` pool.
pub(crate) fn game_heap_used_bytes() -> usize {
    GAME_HEAP_USED_BYTES.load(Ordering::Relaxed)
}

unsafe fn release_game_pool_locked(st: &mut GameHeapState) {
    for blk in st.blocks.drain(..) {
        if blk.dyn_alloc && blk.addr != 0 && blk.size > 0 {
            if let Ok(layout) = Layout::from_size_align(blk.size, 0x20_0000) {
                dealloc(blk.addr as *mut u8, layout);
            }
        }
    }
    if st.via_svc_heap && st.svc_host_size > 0 {
        let mut at = ::core::ptr::null_mut();
        let _ = svcSetHeapSize(&mut at, st.svc_host_size);
    }
    st.pool_base = 0;
    st.pool_size = 0;
    st.pool_used = 0;
    GAME_HEAP_USED_BYTES.store(0, Ordering::Relaxed);
    st.heap_limit = 0;
    st.via_svc_heap = false;
    st.svc_host_size = 0;
    st.dynamic_mode = false;
}

/// The operation mode the game is told: the console's, or handheld when the menu set the title to handheld.
/// Read here, before the game runs: a game asks for the mode before it makes its first graphics object.
unsafe fn title_operation_mode(title_id: u64, console_mode: u32) -> u32 {
    let tid_hex = alloc::format!("{title_id:016x}");
    let mut rt = kanso_vk::config::RuntimeConfig::default();
    for path in kanso_vk::config::title_file_paths(&tid_hex, "runtime.ini") {
        if let Some(raw) = crate::nso_loader::read_file_bytes(&path) {
            if let Ok(text) = ::core::str::from_utf8(&raw) {
                kanso_vk::config::parse_runtime_text(&mut rt, text);
            }
            break;
        }
    }
    let dm_code = match rt.display_mode {
        kanso_vk::config::DisplayMode::Docked => 0u8,
        kanso_vk::config::DisplayMode::Auto => 1,
        kanso_vk::config::DisplayMode::Handheld => 2,
    };
    TITLE_DISPLAY_MODE.store(dm_code, Ordering::Release);
    let mode = kanso_vk::config::operation_mode_for_game(&rt, console_mode);
    log_rust_locked(format_args!(
        "operation mode: console={console_mode} game is told {mode} (0 handheld, 1 docked; display_mode={:?})",
        rt.display_mode
    ));
    mode
}

/// # Safety
/// Must be called once at loader startup before game threads call shims.
pub unsafe fn kanso_shims_init(cfg: &KansoGameRuntimeConfig) -> bool {
    init_libounce_tls_tail();
    {
        let mut g = SHIM_CFG.lock();
        *g = *cfg;
    }
    set_log_enabled(cfg.log_enabled);
    IS_SWITCH2_MODE.store((cfg.title_id >> 56) == 0x04, Ordering::Release);

    let guard = kanso_shims_tls_enter();
    fs::fs_init();
    fs_dir::fs_dir_init();

    let mut uid = AccountUid::default();
    let storage = envGetUserIdStorage();
    if !storage.is_null() {
        uid = *storage;
    }
    if uid.uid[0] == 0 && uid.uid[1] == 0 && r_succeeded(accountInitialize(ACCOUNT_SERVICE_TYPE_APPLICATION)) {
        let mut users = [AccountUid::default(); ACC_USER_LIST_SIZE];
        let mut cnt = 0i32;
        if r_succeeded(accountListAllUsers(users.as_mut_ptr(), ACC_USER_LIST_SIZE as i32, &mut cnt)) && cnt > 0 {
            uid = users[0];
        }
        accountExit();
    }
    if uid.uid[0] == 0 && uid.uid[1] == 0 {
        uid.uid[0] = 0x4B41_4E53_4F30_3031; // fallback UID
        uid.uid[1] = 1;
    }
    *CACHED_UID.lock() = uid;

    let aruid = appletGetAppletResourceUserId();
    CACHED_ARUID.store(aruid, Ordering::Release);
    let console_mode = appletGetOperationMode();
    CACHED_CONSOLE_OP_MODE.store(u32::from(console_mode != 0), Ordering::Release);
    let op_mode = title_operation_mode(cfg.title_id, console_mode);
    CACHED_OP_MODE.store(op_mode, Ordering::Release);

    let mut lang: u64 = 0x0000_0053_552D_6E65; // "en-US"
    if r_succeeded(setInitialize()) {
        let mut q = 0u64;
        if r_succeeded(setGetLanguageCode(&mut q)) && q != 0 {
            lang = q;
        }
        setExit();
    }
    CACHED_LANG_CODE.store(lang, Ordering::Release);

    SHIMS_INITED.store(true, Ordering::Release);
    log_rust_locked(format_args!(
        "kanso_shims_init: tid={:016x} uid={:016x}:{:016x} op_mode={} switch2={}",
        cfg.title_id,
        uid.uid[0],
        uid.uid[1],
        op_mode,
        is_switch2_mode()
    ));
    thread_tags::init_mode_locked();
    core::init_lock_mode_locked();
    kanso_shims_tls_exit(guard);
    true
}

/// # Safety
/// Must be called once during loader shutdown after game execution finishes.
pub unsafe fn kanso_shims_shutdown() {
    if !SHIMS_INITED.swap(false, Ordering::AcqRel) {
        return;
    }
    let guard = kanso_shims_tls_enter();
    sys::sys_shutdown_locked();
    fs_dir::fs_dir_shutdown_locked();
    fs::fs_shutdown_locked();
    {
        let mut st = GAME_HEAP.lock();
        release_game_pool_locked(&mut st);
    }
    close_log_fd_locked();
    kanso_shims_tls_exit(guard);
}

/// # Safety
/// Must be called once at loader startup before game threads call shims or game execution begins;
/// `live_base..live_base + live_host` must be valid mapped heap memory when non-zero.
pub unsafe fn kanso_shims_init_game_heap(
    live_base: u64,
    live_host: u64,
    game_heap_max: u64,
    from_override: bool,
    requested_mb: u32,
    out_allocated_bytes: Option<&mut usize>,
) -> bool {
    let guard = kanso_shims_tls_enter();
    let mut st = GAME_HEAP.lock();
    release_game_pool_locked(&mut st);
    st.qmem_logs = 0;

    let is_sw2 = is_switch2_mode();
    if live_base != 0 && game_heap_max >= (64u64 << 20) {
        let raw_base = (live_base + live_host) as usize;
        let aligned_base = (raw_base + 0x1F_FFFF) & !0x1F_FFFFusize;
        let pad = aligned_base - raw_base;
        let avail_native =
            if game_heap_max > pad as u64 { ((game_heap_max - pad as u64) & !0x1F_FFFFu64) as usize } else { 0 };
        if avail_native >= (64usize << 20) {
            let mut target = if is_sw2 { avail_native } else { avail_native.min(2048usize << 20) };
            if requested_mb > 0 {
                let req = ((requested_mb as usize) << 20) & !0x1F_FFFFusize;
                if req > 0 {
                    target = req.min(avail_native);
                }
            }
            target &= !0x1F_FFFFusize;

            if !from_override {
                while target >= (64usize << 20) {
                    let mut at = ::core::ptr::null_mut();
                    let rc = svcSetHeapSize(&mut at, live_host + pad as u64 + target as u64);
                    if r_succeeded(rc) {
                        st.via_svc_heap = true;
                        st.svc_host_size = live_host;
                        break;
                    }
                    let mut next = (target / 2) & !0x1F_FFFFusize;
                    if next < (64usize << 20) && target > (64usize << 20) {
                        next = 64usize << 20;
                    }
                    target = next;
                }
            }

            if (from_override || st.via_svc_heap) && target >= (64usize << 20) {
                st.pool_base = aligned_base;
                st.pool_size = target;
                st.pool_used = 0;
                GAME_HEAP_USED_BYTES.store(0, Ordering::Relaxed);
                st.heap_limit = target;
                if let Some(out) = out_allocated_bytes {
                    *out = target;
                }
                log_rust_locked(format_args!(
                    "game heap pool: {} MiB at 0x{:x}..0x{:x} (native MemType_Heap, host={} MiB max={} MiB override={})",
                    target >> 20,
                    st.pool_base,
                    st.pool_base + st.pool_size,
                    live_host >> 20,
                    game_heap_max >> 20,
                    from_override as u8
                ));
                drop(st);
                kanso_shims_tls_exit(guard);
                return true;
            }
        }
    }

    st.dynamic_mode = true;
    st.pool_base = 0;
    st.pool_size = 0;
    st.pool_used = 0;
    GAME_HEAP_USED_BYTES.store(0, Ordering::Relaxed);
    st.heap_limit = if requested_mb > 0 { (requested_mb as usize) << 20 } else { 0 };
    let live_free = game_view_free(heapGetFreeSize(), heapGetTotalSize()) as usize;
    if let Some(out) = out_allocated_bytes {
        *out = live_free;
    }
    log_rust_locked(format_args!(
        "game heap pool: unified dynamic (the game is told free={} MiB; heap free={} MiB total={} MiB; req_limit={} MiB)",
        live_free >> 20,
        heapGetFreeSize() >> 20,
        heapGetTotalSize() >> 20,
        st.heap_limit >> 20
    ));
    drop(st);
    kanso_shims_tls_exit(guard);
    true
}

unsafe extern "C" fn shim_os_SetMemoryHeapSize(size: usize) -> u32 {
    let guard = kanso_shims_tls_enter();
    let mut st = GAME_HEAP.lock();
    if st.dynamic_mode {
        st.heap_limit = size;
        log_rust_locked(format_args!(
            "nn::os::SetMemoryHeapSize({} MiB) -> unified dynamic (free={} MiB)",
            size >> 20,
            heapGetFreeSize() >> 20
        ));
        drop(st);
        kanso_shims_tls_exit(guard);
        return RES_OK;
    }
    st.heap_limit = if size > 0 && size <= st.pool_size { size } else { st.pool_size };
    let res = if st.pool_size > 0 { RES_OK } else { RES_OS_OUT_OF_MEMORY };
    log_rust_locked(format_args!(
        "nn::os::SetMemoryHeapSize({} MiB) -> limit={} MiB (pool={} MiB)",
        size >> 20,
        st.heap_limit >> 20,
        st.pool_size >> 20
    ));
    drop(st);
    kanso_shims_tls_exit(guard);
    res
}

unsafe extern "C" fn shim_os_AllocateMemoryBlock(out_addr: *mut usize, size: usize) -> u32 {
    if out_addr.is_null() || size == 0 {
        return RES_OS_OUT_OF_MEMORY;
    }
    let guard = kanso_shims_tls_enter();
    let aligned = (size + 0x1F_FFFF) & !0x1F_FFFFusize;
    let mut st = GAME_HEAP.lock();
    if !st.dynamic_mode && st.pool_base == 0 {
        drop(st);
        kanso_shims_tls_exit(guard);
        return RES_OS_OUT_OF_MEMORY;
    }

    if !st.dynamic_mode {
        for blk in st.blocks.iter_mut() {
            if !blk.in_use && blk.addr != 0 && blk.size == aligned {
                blk.in_use = true;
                *out_addr = blk.addr;
                drop(st);
                kanso_shims_tls_exit(guard);
                return RES_OK;
            }
        }
        if st.pool_used + aligned > st.pool_size {
            log_rust_locked(format_args!(
                "AllocateMemoryBlock({} MiB) OOM (used={}/{} MiB)",
                aligned >> 20,
                st.pool_used >> 20,
                st.pool_size >> 20
            ));
            drop(st);
            kanso_shims_tls_exit(guard);
            return RES_OS_OUT_OF_MEMORY;
        }
        let ptr = st.pool_base + st.pool_used;
        st.pool_used += aligned;
        GAME_HEAP_USED_BYTES.store(st.pool_used, Ordering::Relaxed);
        st.blocks.push(GameHeapBlock { in_use: true, addr: ptr, size: aligned, dyn_alloc: false });
        *out_addr = ptr;
        drop(st);
        kanso_shims_tls_exit(guard);
        return RES_OK;
    }

    let Ok(layout) = Layout::from_size_align(aligned, 0x20_0000) else {
        drop(st);
        kanso_shims_tls_exit(guard);
        return RES_OS_OUT_OF_MEMORY;
    };
    let raw = alloc(layout);
    if raw.is_null() {
        log_rust_locked(format_args!(
            "AllocateMemoryBlock({} MiB) OOM (free={} MiB)",
            aligned >> 20,
            heapGetFreeSize() >> 20
        ));
        drop(st);
        kanso_shims_tls_exit(guard);
        return RES_OS_OUT_OF_MEMORY;
    }
    let ptr = raw as usize;
    st.pool_used += aligned;
    GAME_HEAP_USED_BYTES.store(st.pool_used, Ordering::Relaxed);
    st.blocks.push(GameHeapBlock { in_use: true, addr: ptr, size: aligned, dyn_alloc: true });
    *out_addr = ptr;
    drop(st);
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_os_FreeMemoryBlock(addr: usize, _size: usize) {
    if addr == 0 {
        return;
    }
    let guard = kanso_shims_tls_enter();
    let mut st = GAME_HEAP.lock();
    if let Some(pos) = st.blocks.iter().position(|b| b.in_use && b.addr == addr) {
        if st.blocks[pos].dyn_alloc {
            let blk = st.blocks.swap_remove(pos);
            st.pool_used = st.pool_used.saturating_sub(blk.size);
            GAME_HEAP_USED_BYTES.store(st.pool_used, Ordering::Relaxed);
            if let Ok(layout) = Layout::from_size_align(blk.size, 0x20_0000) {
                dealloc(blk.addr as *mut u8, layout);
            }
        } else {
            st.blocks[pos].in_use = false;
        }
    }
    drop(st);
    kanso_shims_tls_exit(guard);
}

unsafe extern "C" fn shim_os_QueryMemoryInfo(out: *mut NnOsMemoryInfo) {
    if out.is_null() {
        return;
    }
    let guard = kanso_shims_tls_enter();
    let mut st = GAME_HEAP.lock();
    let rem = if st.dynamic_mode {
        let mut proc_total = 0u64;
        let mut proc_used = 0u64;
        let proc_free = if svcGetInfo(&mut proc_total, 6, 0xFFFF_8001, 0) == 0
            && svcGetInfo(&mut proc_used, 7, 0xFFFF_8001, 0) == 0
        {
            Some(proc_total.saturating_sub(proc_used))
        } else {
            None
        };
        query_memory_free(game_view_free(heapGetFreeSize(), heapGetTotalSize()), proc_free)
    } else {
        (st.pool_size.saturating_sub(st.pool_used)) as u64
    };
    let heap_total = if st.heap_limit > 0 {
        st.heap_limit as u64
    } else if st.dynamic_mode {
        (st.pool_used as u64).saturating_add(rem)
    } else {
        st.pool_size as u64
    };
    let prog_sz = 64u64 << 20;

    let mut info = NnOsMemoryInfo::default();
    info.total_memory_heap_size = heap_total;
    info.allocated_memory_heap_size = st.pool_used as u64;
    info.program_size = prog_sz;
    info.total_thread_stack_size = 1u64 << 20;
    info.thread_count = 1;
    info.total_used_memory_size = info.allocated_memory_heap_size + info.program_size + info.total_thread_stack_size;
    info.total_available_memory_size = info.total_used_memory_size + rem;
    *out = info;

    if st.qmem_logs < 5 {
        st.qmem_logs += 1;
        log_rust_locked(format_args!(
            "QueryMemoryInfo() -> avail={} MiB used={} MiB heap={} MiB",
            info.total_available_memory_size >> 20,
            info.total_used_memory_size >> 20,
            info.total_memory_heap_size >> 20
        ));
    }
    drop(st);
    kanso_shims_tls_exit(guard);
}

pub fn register_all(linker: &mut Linker, is_switch2: bool) {
    diag::register_diag(linker);
    fs::register_fs(linker);
    sys::register_sys(linker, is_switch2);
    online::register_online(linker);
    shop::register_shop(linker);
    account::register_account(linker);
    err::register_err(linker);
    if !is_switch2 && !is_switch2_mode() {
        swkbd::register_swkbd(linker);
        pl::register_pl(linker);
        web::register_web(linker);
        hid_applet::register_hid_applet(linker);
        mii_applet::register_mii_applet(linker);
    }

    if !is_switch2 {
        linker.register_shim("_ZN2nn2os17SetMemoryHeapSizeEm", shim_os_SetMemoryHeapSize as *const () as usize);
        linker.register_shim("_ZN2nn2os19AllocateMemoryBlockEPmm", shim_os_AllocateMemoryBlock as *const () as usize);
        linker.register_shim("_ZN2nn2os15FreeMemoryBlockEmm", shim_os_FreeMemoryBlock as *const () as usize);
        linker.register_shim(
            "_ZN2nn2os15QueryMemoryInfoEPNS0_10MemoryInfoE",
            shim_os_QueryMemoryInfo as *const () as usize,
        );
    }
}
