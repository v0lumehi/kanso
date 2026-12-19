#![allow(dead_code, non_snake_case)]

mod cb_index;
pub mod cmdbuf;
pub mod coverage;
#[cfg(test)]
mod coverage_report;
pub mod device;
pub mod dispatch;
pub mod fin_trace;
pub(crate) mod lookup;
pub(crate) mod nvx;
pub(crate) mod pool_unmap;
pub(crate) mod read_guard;
pub mod tex;
pub(crate) mod tex_index;

use alloc::collections::BTreeMap;
use alloc::string::String;
use core::ffi::{c_char, c_void};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use kanso_abi::OvkProcEntry;
use kanso_nvn::state::fill_state_procs;
use kanso_nvn::vspace::with_global_vspace;

use crate::elf_link::Linker;
use crate::ovk_types::{
    OunceCmdBuf, OunceDescPool, OuncePool, OunceProgram, OunceTexture, OunceWindow, OvkNvnTables, OvkVkCore,
};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::shims::fs::cstr_bytes;

pub static NVN_TABLES: SpinLock<OvkNvnTables> = SpinLock::new_ranked(OvkNvnTables::new(), "NVN_TABLES", 35);
/// Where a texture and a program were found last. Read and written with `NVN_TABLES` held.
static TEXTURE_INDEX: lookup::KeyIndex = lookup::KeyIndex::new();
static PROGRAM_INDEX: lookup::KeyIndex = lookup::KeyIndex::new();
static POOL_INDEX: lookup::KeyIndex = lookup::KeyIndex::new();
/// Where a command buffer was found last. Read without a lock, written with `NVN_TABLES` held.
static CB_INDEX: cb_index::CbIndex = cb_index::CbIndex::new();

/// The command buffer of `key` from [`CB_INDEX`], without a lock. Null if the index has no confirmed answer.
///
/// The entries are boxes in `OvkNvnTables::cmdbufs` that are reused but never freed, so the address is always
/// readable. `in_use` and `key_obj` are read without the lock; an entry that changes at the same moment is a
/// command buffer the game ends while it records into it.
pub(crate) fn cb_from_index(key: u64) -> *mut OunceCmdBuf {
    CB_INDEX
        .get(key, |at| unsafe {
            let c = at as *const OunceCmdBuf;
            let in_use = core::ptr::read_volatile(core::ptr::addr_of!((*c).in_use));
            core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
            in_use && core::ptr::read_volatile(core::ptr::addr_of!((*c).key_obj)) == key
        })
        .map_or(null_mut(), |at| at as *mut OunceCmdBuf)
}

/// Enters command buffer `c` for `key` in [`CB_INDEX`]. Call it with `NVN_TABLES` held.
pub(crate) fn cb_to_index(key: u64, c: *mut OunceCmdBuf) {
    CB_INDEX.put(key, c as usize);
}
static PROC_TABLE: SpinLock<Option<BTreeMap<&'static str, usize>>> = SpinLock::new_ranked(None, "PROC_TABLE", 35);
static UNIMPL_PROCS: SpinLock<alloc::vec::Vec<String>> =
    SpinLock::new_ranked(alloc::vec::Vec::new(), "UNIMPL_PROCS", 35);

// Initialized lazily because VkCore contains non-const fields if needed, though Default is cheap
static OVK_VK_OPT: SpinLock<Option<OvkVkCore>> = SpinLock::new_ranked(None, "OVK_VK_OPT", 32);

pub struct OvkVkHandle<'a>(crate::prof::SpinGuard<'a, Option<OvkVkCore>>);

impl core::ops::Deref for OvkVkHandle<'_> {
    type Target = OvkVkCore;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().unwrap()
    }
}

impl core::ops::DerefMut for OvkVkHandle<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().unwrap()
    }
}

pub struct OvkVkLock;
pub static OVK_VK: OvkVkLock = OvkVkLock;

#[cfg(test)]
pub(crate) static TEST_OVK_VK_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl OvkVkLock {
    pub fn lock(&self) -> OvkVkHandle<'_> {
        let mut g = OVK_VK_OPT.lock();
        if g.is_none() {
            *g = Some(OvkVkCore::default());
        }
        OvkVkHandle(g)
    }
}

unsafe extern "C" fn shim_nvn_unimpl_zero() -> u64 {
    0
}
unsafe extern "C" fn shim_nvn_unimpl_true() -> u64 {
    1
}

pub fn register_table(_tbl: &mut BTreeMap<&'static str, usize>) {}

fn ensure_proc_table() {
    {
        let g = PROC_TABLE.lock();
        if g.is_some() {
            return;
        }
    }
    let guard = unsafe { kanso_shims_tls_enter() };
    {
        let mut g = PROC_TABLE.lock();
        if g.is_none() {
            let mut map = BTreeMap::new();
            device::register_device_procs(&mut map);
            tex::register_tex_procs(&mut map);
            cmdbuf::register_cmdbuf_procs(&mut map);
            nvx::register_nvx_procs(&mut map);

            let mut state_buf = [OvkProcEntry { name: core::ptr::null(), fn_ptr: null_mut() }; 128];
            let n_state = unsafe { fill_state_procs(&mut state_buf) };
            for entry in state_buf.iter().take(n_state) {
                if !entry.name.is_null() && !entry.fn_ptr.is_null() {
                    let s = unsafe { core::str::from_utf8_unchecked(cstr_bytes(entry.name, 128)) };
                    map.insert(s, entry.fn_ptr as usize);
                }
            }
            *g = Some(map);
        }
    }
    unsafe { kanso_shims_tls_exit(guard) };
}

/// # Safety
/// `dev` and `name` must follow the `nvnDeviceGetProcAddress` ABI (`name` is a valid NUL-terminated C string).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_ouncevk_get_proc_address(_device: *mut c_void, name: *const c_char) -> *mut c_void {
    if name.is_null() {
        return null_mut();
    }
    ensure_proc_table();
    let nb = cstr_bytes(name, 128);
    let Ok(ns) = core::str::from_utf8(nb) else {
        return shim_nvn_unimpl_zero as *mut c_void;
    };
    {
        let g = PROC_TABLE.lock();
        if let Some(ref map) = *g {
            if let Some(&addr) = map.get(ns) {
                return fin_trace::proc_for(ns, addr) as *mut c_void;
            }
        }
    }
    {
        let guard = kanso_shims_tls_enter();
        let added = {
            let mut unimpl = UNIMPL_PROCS.lock();
            if !unimpl.iter().any(|s| s == ns) {
                unimpl.push(String::from(ns));
                true
            } else {
                false
            }
        };
        if added {
            crate::shims::core::log_rust_locked(format_args!("[ouncevk] nvnGetProc fallback stub: {}", ns));
        }
        kanso_shims_tls_exit(guard);
    }
    // A name of the NVN list gets its own stub, which logs the name at the first real call. A name that is
    // not in the list shares one of two fallbacks.
    if let Some(addr) = coverage::stub_address(ns) {
        return addr as *mut c_void;
    }
    if ns.contains("Initialize") {
        shim_nvn_unimpl_true as *mut c_void
    } else {
        shim_nvn_unimpl_zero as *mut c_void
    }
}

/// # Safety
/// `name` must be null or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_ouncevk_bootstrap_loader(name: *const c_char) -> *mut c_void {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, core::sync::atomic::Ordering::Relaxed) {
        let s =
            if name.is_null() { "<null>" } else { core::str::from_utf8(cstr_bytes(name, 128)).unwrap_or("<non-utf8>") };
        log_rust(format_args!("[ouncevk] nvnBootstrapLoader({})", s));
    }
    crate::ovk_vk::ovk_vk_ensure_nvn_device();
    if name.is_null() {
        return null_mut();
    }
    let nb = cstr_bytes(name, 128);
    if nb == b"nvnDeviceGetProcAddress" {
        return kanso_ouncevk_get_proc_address as *mut c_void;
    }
    kanso_ouncevk_get_proc_address(null_mut(), name)
}

/// # Safety
/// Must be called from the NVN bootstrap loader before/with valid `NVNdevice` initialization.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_ouncevk_init(tid_hex: *const c_char) -> bool {
    let tid_s = if tid_hex.is_null() { "" } else { core::str::from_utf8(cstr_bytes(tid_hex, 24)).unwrap_or("") };
    let guard = kanso_shims_tls_enter();
    let ok = crate::ovk_vk::init::init(tid_s);
    kanso_shims_tls_exit(guard);
    ok
}

/// # Safety
/// Must be called at most once during teardown when no concurrent NVN/Vulkan calls are running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_ouncevk_shutdown() {
    dispatch::vi_vsync_stop();
    crate::ovk_vk::init::shutdown();
}

pub fn register_shims(linker: &mut Linker) {
    dispatch::register_dispatch_shims(linker);
}

pub(crate) unsafe fn ovk_find_pool(key: *const c_void) -> *mut OuncePool {
    if key.is_null() {
        return null_mut();
    }
    let k = key as usize as u64;
    let mut tbl = NVN_TABLES.lock();
    POOL_INDEX
        .find(&tbl.pools, k, |p| p.in_use && p.key_obj == k)
        .map(|at| &mut *tbl.pools[at] as *mut OuncePool)
        .unwrap_or(null_mut())
}

/// Base for unique monotonic texture record keys assigned by `nvnTextureInitialize`.
/// Well above Switch 1/2 39-bit and host 48-bit user virtual addresses, so synthetic keys
/// never collide with live pointers or get dereferenced as memory.
pub(crate) const SYNTHETIC_TEX_KEY_BASE: u64 = 0x0001_0000_0000_0000;

static NEXT_TEX_KEY: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(SYNTHETIC_TEX_KEY_BASE + 1);

#[inline]
pub(crate) fn is_synthetic_tex_key(k: u64) -> bool {
    k >= SYNTHETIC_TEX_KEY_BASE
}

#[inline]
pub(crate) fn next_tex_key() -> u64 {
    NEXT_TEX_KEY.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

#[inline]
pub(crate) unsafe fn read_tex_mark(key: *const c_void) -> [u64; 2] {
    if key.is_null() || is_synthetic_tex_key(key as usize as u64) {
        [0; 2]
    } else {
        core::ptr::read_unaligned(key as *const [u64; 2])
    }
}

/// Resolves a texture record in already-locked `NVN_TABLES` using both direct key and `TEXTURE_MARK`.
pub(crate) fn resolve_texture_record_in_tables(
    tbl: &OvkNvnTables,
    k: u64,
    mark: impl FnOnce() -> [u64; 2],
) -> Option<usize> {
    if tbl.tex_index.is_synced(tbl.textures.len()) {
        resolve_texture_record_indexed(tbl, k, mark)
    } else {
        resolve_texture_record(&tbl.textures, k, mark)
    }
}

pub(crate) unsafe fn ovk_resolve_texture_key_with_mark(
    key: *const c_void,
    mark: impl FnOnce() -> [u64; 2],
) -> Option<u64> {
    if key.is_null() {
        return None;
    }
    let k = key as usize as u64;
    let tbl = NVN_TABLES.lock();
    resolve_texture_record_in_tables(&tbl, k, mark).map(|at| tbl.textures[at].key_obj)
}

pub(crate) unsafe fn ovk_resolve_texture_key(key: *const c_void) -> u64 {
    if key.is_null() {
        return 0;
    }
    ovk_resolve_texture_key_with_mark(key, || read_tex_mark(key)).unwrap_or(key as usize as u64)
}

pub(crate) unsafe fn ovk_resolve_texture_key_and_target(key: *const c_void) -> (u64, i32) {
    if key.is_null() {
        return (0, 1);
    }
    let k = key as usize as u64;
    let tbl = NVN_TABLES.lock();
    match resolve_texture_record_in_tables(&tbl, k, || read_tex_mark(key)) {
        Some(at) => (tbl.textures[at].key_obj, tbl.textures[at].target),
        None => (k, 1),
    }
}

pub(crate) unsafe fn ovk_find_texture(key: *const c_void) -> *mut OunceTexture {
    if key.is_null() {
        return null_mut();
    }
    let k = key as usize as u64;
    let mut tbl = NVN_TABLES.lock();
    crate::ovk_vk::progress::textures(tbl.textures.len());
    match resolve_texture_record_in_tables(&tbl, k, || read_tex_mark(key)) {
        Some(at) => &mut *tbl.textures[at] as *mut OunceTexture,
        None => null_mut(),
    }
}

#[inline]
fn find_in_finalized_slots(tbl: &OvkNvnTables, k: u64) -> Option<usize> {
    for &idx in tbl.tex_index.finalized_slots() {
        let at = idx as usize;
        if tbl.textures.get(at).is_some_and(|t| t.in_use && t.finalized && t.key_obj == k) {
            return Some(at);
        }
    }
    None
}

#[inline]
fn find_live_indexed(tbl: &OvkNvnTables, k: u64) -> Option<usize> {
    tbl.tex_index
        .get_live(k)
        .filter(|&at| tbl.textures.get(at).is_some_and(|t| t.in_use && !t.finalized && t.key_obj == k))
}

fn resolve_texture_record_indexed(tbl: &OvkNvnTables, k: u64, mark: impl FnOnce() -> [u64; 2]) -> Option<usize> {
    if let Some(at) = find_live_indexed(tbl, k) {
        return Some(at);
    }
    let orig = match mark() {
        [TEXTURE_MARK, o] if o != k => Some(o),
        _ => None,
    };
    if let Some(o) = orig {
        if let Some(at) = find_live_indexed(tbl, o) {
            return Some(at);
        }
    }
    find_in_finalized_slots(tbl, k).or_else(|| orig.and_then(|o| find_in_finalized_slots(tbl, o)))
}

/// O(1) live lookup + finalized-list lookup when `tex_index` is synced, falling back to `texture_record_at`.
pub(crate) fn find_texture_record_in_tables(tbl: &OvkNvnTables, k: u64) -> Option<usize> {
    if tbl.tex_index.is_synced(tbl.textures.len()) {
        find_live_indexed(tbl, k).or_else(|| find_in_finalized_slots(tbl, k))
    } else {
        texture_record_at(&tbl.textures, k)
    }
}

#[inline]
fn live_texture_record_at(textures: &[alloc::boxed::Box<OunceTexture>], k: u64) -> Option<usize> {
    TEXTURE_INDEX.find(textures, k, |t| t.in_use && !t.finalized && t.key_obj == k)
}

#[inline]
fn finalized_texture_record_at(textures: &[alloc::boxed::Box<OunceTexture>], k: u64) -> Option<usize> {
    textures.iter().position(|t| t.in_use && t.finalized && t.key_obj == k)
}

/// The place in `textures` of the record for the game's texture object at address `k`.
///
/// The texture pool keeps what a texture was when the game registered it, also after the game has finalized the
/// texture object. A game uses that: it makes a texture buffer in one object, registers it, finalizes the object
/// and makes the next texture buffer in the same object. So a finalized record belongs to the pool slots that
/// refer to it, and a new texture at the same address gets a record of its own. The record of the object is the
/// one that is not finalized; only when there is none, a finalized record with that address is the answer (the
/// object the game finalized last is still found, as before).
///
/// The caller holds `NVN_TABLES`.
pub(crate) fn texture_record_at(textures: &[alloc::boxed::Box<OunceTexture>], k: u64) -> Option<usize> {
    live_texture_record_at(textures, k).or_else(|| finalized_texture_record_at(textures, k))
}

/// What `nvnTextureInitialize` writes into the first 16 bytes of the game's texture object ("KANSOTEX").
const TEXTURE_MARK: u64 = 0x5845_544f_534e_414b;

/// The mark of the texture object at `key`.
pub(crate) fn texture_mark(key: u64) -> [u64; 2] {
    [TEXTURE_MARK, key]
}

/// Fast path for `ovk_find_texture`: probes `TEXTURE_INDEX` for `k` without scanning on miss, checks `mark()` so
/// copied texture objects resolve their original record in O(1), and only falls back to full table scans when
/// neither is cached live.
pub(crate) fn resolve_texture_record(
    textures: &[alloc::boxed::Box<OunceTexture>],
    k: u64,
    mark: impl FnOnce() -> [u64; 2],
) -> Option<usize> {
    if let Some(at) = TEXTURE_INDEX.peek(textures, k, |t| t.in_use && !t.finalized && t.key_obj == k) {
        return Some(at);
    }
    let orig = match mark() {
        [TEXTURE_MARK, o] if o != k => Some(o),
        _ => None,
    };
    if let Some(o) = orig {
        if let Some(at) = live_texture_record_at(textures, o) {
            return Some(at);
        }
    }
    live_texture_record_at(textures, k)
        .or_else(|| finalized_texture_record_at(textures, k))
        .or_else(|| orig.and_then(|o| finalized_texture_record_at(textures, o)))
}

/// The place in `textures` of the record for the texture object at `k`, also when the object is a copy.
///
/// On the console a texture object holds the state of the texture, so a byte copy of it is the same texture.
/// Pokémon Brilliant Diamond (Unity) copies the window texture it acquires into an object of its own and renders
/// to the copy (runs 2026-12-09-bdsp16/17): that object was never initialized, and nothing came to the screen.
/// `mark` reads the first 16 bytes of the object; it is only read when no record has the address `k`.
///
/// The caller holds `NVN_TABLES`.
pub(crate) fn texture_record_for(
    textures: &[alloc::boxed::Box<OunceTexture>],
    k: u64,
    mark: impl FnOnce() -> [u64; 2],
) -> Option<usize> {
    texture_record_at(textures, k).or_else(|| match mark() {
        [TEXTURE_MARK, original] if original != k => texture_record_at(textures, original),
        _ => None,
    })
}

pub(crate) unsafe fn ovk_find_window(key: *const c_void) -> *mut OunceWindow {
    if key.is_null() {
        return null_mut();
    }
    let k = key as usize as u64;
    let mut tbl = NVN_TABLES.lock();
    tbl.windows
        .iter_mut()
        .find(|w| w.in_use && w.key_obj == k)
        .map(|w| &mut **w as *mut OunceWindow)
        .unwrap_or(null_mut())
}

pub(crate) unsafe fn ovk_find_tex_pool(key: *const c_void) -> *mut OunceDescPool {
    if key.is_null() {
        return null_mut();
    }
    let k = key as usize as u64;
    let mut tbl = NVN_TABLES.lock();
    tbl.tex_pools
        .iter_mut()
        .find(|p| p.in_use && p.key_obj == k)
        .map(|p| &mut **p as *mut OunceDescPool)
        .unwrap_or(null_mut())
}

pub(crate) unsafe fn ovk_find_samp_pool(key: *const c_void) -> *mut OunceDescPool {
    if key.is_null() {
        return null_mut();
    }
    let k = key as usize as u64;
    let mut tbl = NVN_TABLES.lock();
    tbl.samp_pools
        .iter_mut()
        .find(|p| p.in_use && p.key_obj == k)
        .map(|p| &mut **p as *mut OunceDescPool)
        .unwrap_or(null_mut())
}

/// Marks an `NVNprogram` that Kanso initialized: its first word is this magic, its second the address it was
/// initialized at. Kanso keys its program records by that address.
pub(crate) const PROGRAM_MAGIC: u64 = u64::from_le_bytes(*b"KnsoPrg\0");

/// The address a program object was initialized at, when `head` (its first two words) holds Kanso's mark and that
/// address is not `key`: the game copied the object. NVN allows a copy; Unity copies its programs (Ori and the Will
/// of the Wisps bound 27132 draws to programs Kanso had never seen, run 2026-12-11-ori1).
pub(crate) fn copied_program_key(head: [u64; 2], key: u64) -> Option<u64> {
    (head[0] == PROGRAM_MAGIC && head[1] != 0 && head[1] != key).then_some(head[1])
}

pub(crate) unsafe fn ovk_find_program(key: *const c_void) -> *mut OunceProgram {
    if key.is_null() {
        return null_mut();
    }
    let k = key as usize as u64;
    let mut tbl = NVN_TABLES.lock();
    crate::ovk_vk::progress::programs(tbl.programs.len());
    match PROGRAM_INDEX.find(&tbl.programs, k, |p| p.in_use && p.key_obj == k) {
        Some(at) => &mut *tbl.programs[at] as *mut OunceProgram,
        None => null_mut(),
    }
}

pub(crate) unsafe fn ovk_find_cb(key: *const c_void) -> *mut OunceCmdBuf {
    if key.is_null() {
        return null_mut();
    }
    let k = key as usize as u64;
    let hit = cb_from_index(k);
    if !hit.is_null() {
        return hit;
    }
    let mut tbl = NVN_TABLES.lock();
    let found = tbl
        .cmdbufs
        .iter_mut()
        .find(|c| c.in_use && c.key_obj == k)
        .map_or(null_mut(), |c| &mut **c as *mut OunceCmdBuf);
    if !found.is_null() {
        cb_to_index(k, found);
    }
    found
}

static LAST_CPU_POOL_IDX: AtomicUsize = AtomicUsize::new(0);
static CPU_POOL_EPOCH: AtomicU32 = AtomicU32::new(1);
static TEX_SLOT_EPOCH: AtomicU32 = AtomicU32::new(1);
static PROG_TABLE_EPOCH: AtomicU32 = AtomicU32::new(1);

/// Returns the current CPU physical pool mapping epoch.
#[inline]
pub(crate) fn current_cpu_pool_epoch() -> u32 {
    CPU_POOL_EPOCH.load(Ordering::Acquire)
}

/// Bumps the CPU physical pool mapping epoch whenever pool GPU ranges change.
#[inline]
pub(crate) fn bump_cpu_pool_epoch() {
    CPU_POOL_EPOCH.fetch_add(1, Ordering::Release);
}

/// Returns the current texture/sampler slot table epoch.
#[inline]
pub(crate) fn current_tex_slot_epoch() -> u32 {
    TEX_SLOT_EPOCH.load(Ordering::Acquire)
}

/// Bumps the texture/sampler slot table epoch whenever a slot binding changes.
#[inline]
pub(crate) fn bump_tex_slot_epoch() {
    TEX_SLOT_EPOCH.fetch_add(1, Ordering::Release);
}

/// Returns the current NVN program table epoch.
#[inline]
pub(crate) fn current_prog_table_epoch() -> u32 {
    PROG_TABLE_EPOCH.load(Ordering::Acquire)
}

/// Bumps the NVN program table epoch whenever a program is initialized, finalized, or rebound.
#[inline]
pub(crate) fn bump_prog_table_epoch() {
    PROG_TABLE_EPOCH.fetch_add(1, Ordering::Release);
}

#[inline(always)]
unsafe fn resolve_in_pool(p: &OuncePool, gpu_addr: u64) -> Option<(*const u8, usize, (u64, u64, *const u8))> {
    if p.in_use && !p.is_virtual && !p.cpu.is_null() && p.gpu_base != 0 && p.size != 0 {
        let end = p.gpu_base.saturating_add(p.size as u64);
        if gpu_addr >= p.gpu_base && gpu_addr < end {
            let off = (gpu_addr - p.gpu_base) as usize;
            let (ptr, avail) = read_guard::check(gpu_addr, p.cpu.add(off), p.size - off, read_guard::Source::Pool);
            return Some((ptr, avail, (p.gpu_base, end, p.cpu as *const u8)));
        }
    }
    None
}

/// Resolve a simulated NVN GPU VA into a host CPU pointer + remaining byte span,
/// also returning `(gpu_base, gpu_end, cpu_base)` when backed by a non-virtual physical pool
/// and `read_guard` is disabled.
pub(crate) unsafe fn ovk_cpu_ptr_range_with_pool(
    gpu_addr: u64,
    out_avail: *mut usize,
) -> (*const u8, Option<(u64, u64, *const u8)>) {
    if gpu_addr == 0 {
        if !out_avail.is_null() {
            *out_avail = 0;
        }
        return (core::ptr::null(), None);
    }
    let rg_on = read_guard::ON.load(Ordering::Relaxed);
    {
        let tbl = NVN_TABLES.lock();
        let hint = LAST_CPU_POOL_IDX.load(Ordering::Relaxed);
        if let Some(p) = tbl.pools.get(hint) {
            if let Some((ptr, avail, pool_range)) = resolve_in_pool(p, gpu_addr) {
                if !out_avail.is_null() {
                    *out_avail = avail;
                }
                return (ptr, (!rg_on).then_some(pool_range));
            }
        }
        if let Some((base, _, i)) = crate::ovk_vk::core::lookup_sorted_pool_range(&tbl.pool_gpu_ranges, gpu_addr) {
            if let Some(p) = tbl.pools.get(i) {
                if p.gpu_base == base {
                    if let Some((ptr, avail, pool_range)) = resolve_in_pool(p, gpu_addr) {
                        LAST_CPU_POOL_IDX.store(i, Ordering::Relaxed);
                        if !out_avail.is_null() {
                            *out_avail = avail;
                        }
                        return (ptr, (!rg_on).then_some(pool_range));
                    }
                }
            }
        }
        #[cfg(test)]
        for (i, p) in tbl.pools.iter().enumerate() {
            if let Some((ptr, avail, pool_range)) = resolve_in_pool(p, gpu_addr) {
                LAST_CPU_POOL_IDX.store(i, Ordering::Relaxed);
                if !out_avail.is_null() {
                    *out_avail = avail;
                }
                return (ptr, (!rg_on).then_some(pool_range));
            }
        }
    }
    if let Some((ptr, avail)) = with_global_vspace(|vs| vs.resolve_cpu_ptr(gpu_addr)) {
        let (ptr, avail) = read_guard::check(gpu_addr, ptr, avail, read_guard::Source::Vspace);
        if !out_avail.is_null() {
            *out_avail = avail;
        }
        return (ptr, None);
    }
    if !out_avail.is_null() {
        *out_avail = 0;
    }
    (core::ptr::null(), None)
}

/// Resolve a simulated NVN GPU VA into a host CPU pointer + remaining byte span,
/// checking physical memory pools first and then `kanso_nvn::vspace::with_global_vspace`.
pub(crate) unsafe fn ovk_cpu_ptr_range(gpu_addr: u64, out_avail: *mut usize) -> *const u8 {
    ovk_cpu_ptr_range_with_pool(gpu_addr, out_avail).0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unity copies its `NVNprogram` objects: a copy must lead to the record of the original (Ori and the Will of
    /// the Wisps, run 2026-12-11-ori1).
    #[test]
    fn a_copied_program_object_names_its_original() {
        assert_eq!(copied_program_key([PROGRAM_MAGIC, 0x1000], 0x2000), Some(0x1000));
        assert_eq!(copied_program_key([PROGRAM_MAGIC, 0x1000], 0x1000), None, "the original itself");
        assert_eq!(copied_program_key([0, 0], 0x2000), None, "not initialized by Kanso");
        assert_eq!(copied_program_key([PROGRAM_MAGIC, 0], 0x2000), None);
    }
    use core::ffi::CStr;

    #[test]
    fn a_copy_of_a_texture_object_is_the_same_texture() {
        let window = 0xec5_9968u64;
        let record = OunceTexture { in_use: true, key_obj: window, width: 1920, ..OunceTexture::default() };
        let textures = alloc::vec![alloc::boxed::Box::new(OunceTexture::default()), alloc::boxed::Box::new(record)];
        let copy = 0x45_00c5_6bc8u64;

        assert_eq!(texture_record_for(&textures, window, || unreachable!()), Some(1));
        assert_eq!(texture_record_for(&textures, copy, || texture_mark(window)), Some(1));
        // An object with no mark, a mark of itself, and a mark of an object that has no record.
        assert_eq!(texture_record_for(&textures, copy, || [0, 0]), None);
        assert_eq!(texture_record_for(&textures, copy, || texture_mark(copy)), None);
        assert_eq!(texture_record_for(&textures, copy, || texture_mark(0x1234)), None);
    }

    #[test]
    fn resolve_texture_record_resolves_copies_and_finalized_fallback() {
        let orig = 0xfa00_1111u64;
        let copy = 0xfa00_2222u64;
        let fin_orig = 0xfa00_3333u64;
        let fin_copy = 0xfa00_4444u64;
        let textures = alloc::vec![
            alloc::boxed::Box::new(OunceTexture { in_use: true, key_obj: orig, ..OunceTexture::default() }),
            alloc::boxed::Box::new(OunceTexture {
                in_use: true,
                finalized: true,
                key_obj: fin_orig,
                ..OunceTexture::default()
            }),
        ];
        // Live original + copy resolution, including cached index hit on repeat.
        assert_eq!(resolve_texture_record(&textures, copy, || texture_mark(orig)), Some(0));
        assert_eq!(resolve_texture_record(&textures, orig, || unreachable!()), Some(0));
        // Finalized fallback still works for direct and copied handles.
        assert_eq!(resolve_texture_record(&textures, fin_orig, || [0, 0]), Some(1));
        assert_eq!(resolve_texture_record(&textures, fin_copy, || texture_mark(fin_orig)), Some(1));
        assert_eq!(resolve_texture_record(&textures, copy, || [0, 0]), None);
    }

    #[test]
    fn nvn_proc_table_contains_octopath_and_compute_procs() {
        let must_have = [
            "nvnDeviceGetProcAddress",
            "nvnDeviceRegisterFastClearColor",
            "nvnDeviceRegisterFastClearColori",
            "nvnDeviceRegisterFastClearColorui",
            "nvnDeviceRegisterFastClearDepth",
            "nvnTextureBuilderGetRawStorageClass",
            "nvnTextureGetRawStorageClass",
            "nvnTextureBuilderGetZCullStorageSize",
            "nvnTextureGetZCullStorageSize",
            "nvnTextureBuilderSetPackagedTextureLayout",
            "nvnBufferInitialize",
            "nvnBufferGetAddress",
            "nvnCommandBufferSetViewportSwizzles",
            "nvnCommandBufferBindImage",
            "nvnCommandBufferBindImages",
            "nvnCommandBufferDispatchCompute",
            "nvnCommandBufferAddCommandMemory",
            "nvnCommandBufferReportCounter",
            "nvnCommandBufferReportValue",
            "nvnBlendStateSetDefaults",
            "nvnDepthStencilStateSetDefaults",
        ];
        for name in must_have {
            let mut z = alloc::vec::Vec::from(name.as_bytes());
            z.push(0);
            let p =
                unsafe { kanso_ouncevk_get_proc_address(null_mut(), CStr::from_bytes_with_nul(&z).unwrap().as_ptr()) };
            assert!(!p.is_null(), "missing proc {}", name);
            assert_ne!(p as usize, shim_nvn_unimpl_zero as *const () as usize, "stubbed proc {}", name);
            assert_ne!(p as usize, shim_nvn_unimpl_true as *const () as usize, "stubbed proc {}", name);
            assert_ne!(Some(p as usize), coverage::stub_address(name), "proc {} gets a coverage stub", name);
        }
    }
}
