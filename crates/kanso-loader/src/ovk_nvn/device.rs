#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use kanso_abi::OvkProcEntry;
use kanso_nvn::device::kanso_nvn_device_get_integer;
use kanso_nvn::layout::tex_calc_layout;
use kanso_nvn::vspace::with_global_vspace;
use kanso_vk::cmd_ir::{decode_rec_handle, OvkCmd};
use kanso_vk::nvn_shadow::{NvnBufBuilderShadow, NvnBufferInline, OVK_BUF_MAGIC};

use crate::ffi_switch::{armDCacheFlush, arm_get_system_tick, arm_get_system_tick_freq};
use crate::ovk_nvn::{
    kanso_ouncevk_get_proc_address, ovk_cpu_ptr_range, ovk_find_pool, ovk_find_samp_pool, ovk_find_tex_pool,
    ovk_find_texture, ovk_find_window, register_table, NVN_TABLES, OVK_VK,
};
use crate::ovk_types::{OuncePool, OunceWindow};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::vk_ffi::VK_NULL_HANDLE;

/// `NVN_MEMORY_POOL_FLAGS_VIRTUAL_BIT`. 0x10 is `GPU_UNCACHED`: a pool with storage of its own.
const NVN_MEMORY_POOL_FLAGS_VIRTUAL: i32 = 0x200;
/// `NVN_MEMORY_POOL_FLAGS_CPU_CACHED_BIT | NVN_MEMORY_POOL_FLAGS_GPU_UNCACHED_BIT`.
#[cfg(test)]
const NVN_MEMORY_POOL_FLAGS_CPU_CACHED_GPU_UNCACHED: i32 = 0x4 | 0x10;
pub(crate) const NVN_SYNC_MAGIC: u32 = 0x5359_4E43; // "SYNC"

static POOL_CPU_MIN: AtomicU64 = AtomicU64::new(u64::MAX);
static POOL_CPU_MAX: AtomicU64 = AtomicU64::new(0);

fn sync_pool_cpu_bounds(tbl: &crate::ovk_types::OvkNvnTables) {
    if let Some(&(min_start, _, _)) = tbl.pool_cpu_ranges.first() {
        let max_end = tbl.pool_cpu_ranges.iter().map(|&(_, end, _)| end).max().unwrap_or(0);
        POOL_CPU_MIN.store(min_start, Ordering::Release);
        POOL_CPU_MAX.store(max_end, Ordering::Release);
    } else {
        POOL_CPU_MIN.store(u64::MAX, Ordering::Release);
        POOL_CPU_MAX.store(0, Ordering::Release);
    }
}

const VWATCH_QUIET_STEPS: u32 = 60;
const VWATCH_ZERO_QUIET_STEPS: u32 = 120;
const VWATCH_MAX_STEPS: u32 = 600;
const VWATCH_MAX_ENTRIES: usize = 2048;

#[derive(Clone, Copy)]
struct VWatchEntry {
    virt_pool: usize,
    virt_start: u64,
    size: u64,
    phys_cpu: usize,
    hash: Option<u64>,
    quiet: u32,
    age: u32,
}

static VWATCH: SpinLock<Vec<VWatchEntry>> = SpinLock::new_ranked(Vec::new(), "VWATCH", 34);
static VWATCH_LEN: AtomicUsize = AtomicUsize::new(0);
static VWATCH_LAST_TICK: AtomicU64 = AtomicU64::new(0);

unsafe fn vwatch_hash_bytes(cpu: *const u8, len: usize) -> Option<u64> {
    if cpu.is_null() || len == 0 {
        return None;
    }
    let mut h: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut any = 0u64;
    let mut hash_span = |off: usize, sub_len: usize| {
        let ptr = cpu.add(off);
        let mut i = 0usize;
        while i + 8 <= sub_len {
            let w = core::ptr::read_unaligned(ptr.add(i) as *const u64).to_le();
            any |= w;
            h = (h ^ w).wrapping_mul(0x0100_0000_01B3).rotate_left(29);
            i += 8;
        }
        while i < sub_len {
            let b = u64::from(core::ptr::read(ptr.add(i)));
            any |= b;
            h = (h ^ b).wrapping_mul(0x0100_0000_01B3).rotate_left(29);
            i += 1;
        }
    };
    if len <= 4096 {
        hash_span(0, len);
    } else {
        const SAMPLES: usize = 17;
        const SAMPLE_BYTES: usize = 32;
        let max_off = len - SAMPLE_BYTES;
        for i in 0..SAMPLES {
            let off = if i + 1 == SAMPLES { max_off } else { (i * max_off) / (SAMPLES - 1) };
            hash_span(off, SAMPLE_BYTES);
        }
    }
    (any != 0).then_some(h)
}

unsafe fn vwatch_record_map(virt_pool: *mut OuncePool, vaddr: u64, size: u64, phys_cpu: Option<*const u8>) {
    if virt_pool.is_null() || size == 0 {
        return;
    }
    let vp_key = virt_pool as usize;
    let vend = vaddr.saturating_add(size);
    let init_hash = phys_cpu.and_then(|p| vwatch_hash_bytes(p, size as usize));
    let mut watch = VWATCH.lock();
    watch.retain(|w| {
        if w.virt_pool != vp_key {
            return true;
        }
        let wend = w.virt_start.saturating_add(w.size);
        wend <= vaddr || vend <= w.virt_start
    });
    if let Some(pcpu) = phys_cpu {
        if watch.len() < VWATCH_MAX_ENTRIES {
            watch.push(VWatchEntry {
                virt_pool: vp_key,
                virt_start: vaddr,
                size,
                phys_cpu: pcpu as usize,
                hash: init_hash,
                quiet: 0,
                age: 0,
            });
        }
    }
    VWATCH_LEN.store(watch.len(), Ordering::Relaxed);
}

fn vwatch_release_pool(virt_pool: *mut OuncePool) {
    if virt_pool.is_null() {
        return;
    }
    let vp_key = virt_pool as usize;
    let mut watch = VWATCH.lock();
    watch.retain(|w| w.virt_pool != vp_key);
    VWATCH_LEN.store(watch.len(), Ordering::Relaxed);
}

/// Drops watched physical mappings whose backing CPU range overlaps `[cpu_start, cpu_start + size)`.
pub(crate) fn vwatch_release_phys_range(cpu_start: usize, size: usize) {
    if cpu_start == 0 || size == 0 || VWATCH_LEN.load(Ordering::Relaxed) == 0 {
        return;
    }
    let cpu_end = cpu_start.saturating_add(size);
    let mut watch = VWATCH.lock();
    watch.retain(|w| {
        let wend = w.phys_cpu.saturating_add(w.size as usize);
        wend <= cpu_start || cpu_end <= w.phys_cpu
    });
    VWATCH_LEN.store(watch.len(), Ordering::Relaxed);
}

/// Checks watched sparse mappings for unflushed CPU writes and marks overlapping textures dirty.
pub(crate) unsafe fn vwatch_step_now() -> usize {
    let watch_cap = VWATCH_LEN.load(Ordering::Relaxed);
    if watch_cap == 0 {
        return 0;
    }
    // Collect clean virtual-pool texture bounds without allocating while holding NVN_TABLES,
    // because Kanso's global allocator acquires SHIM_LOCK and other threads lock SHIM_LOCK -> NVN_TABLES.
    let mut clean_vtex: Vec<(usize, u64, u64)> = Vec::new();
    loop {
        let mut needed = 0usize;
        {
            let tbl = NVN_TABLES.lock();
            clean_vtex.clear();
            for t in tbl.textures.iter() {
                if !t.in_use || t.pool.is_null() || !(*t.pool).is_virtual || t.is_content_dirty() {
                    continue;
                }
                needed += 1;
                if clean_vtex.len() < clean_vtex.capacity() {
                    let t_vstart = (*t.pool).gpu_base.wrapping_add(t.pool_offset.max(0) as u64);
                    let t_sz = tex_calc_layout(&t.to_desc()).size.max(1) as u64;
                    clean_vtex.push((t.pool as usize, t_vstart, t_vstart.saturating_add(t_sz)));
                }
            }
        }
        if needed <= clean_vtex.capacity() {
            break;
        }
        clean_vtex.reserve(needed - clean_vtex.len());
    }
    let mut changed: Vec<(usize, u64, u64)> = Vec::with_capacity(watch_cap.saturating_add(64).min(VWATCH_MAX_ENTRIES));
    {
        let mut watch = VWATCH.lock();
        if watch.is_empty() {
            VWATCH_LEN.store(0, Ordering::Relaxed);
            return 0;
        }
        watch.retain_mut(|w| {
            w.age += 1;
            let wend = w.virt_start.saturating_add(w.size);
            let overlaps = !clean_vtex.is_empty()
                && clean_vtex.iter().any(|&(vp, ts, te)| vp == w.virt_pool && w.virt_start < te && wend > ts);
            if overlaps {
                let now = vwatch_hash_bytes(w.phys_cpu as *const u8, w.size as usize);
                if now == w.hash {
                    w.quiet += 1;
                } else {
                    w.hash = now;
                    w.quiet = 0;
                    if changed.len() < changed.capacity() {
                        changed.push((w.virt_pool, w.virt_start, wend));
                    }
                }
            }
            let settled = (w.hash.is_some() && w.quiet >= VWATCH_QUIET_STEPS)
                || (w.hash.is_none() && w.quiet >= VWATCH_ZERO_QUIET_STEPS);
            !settled && w.age < VWATCH_MAX_STEPS
        });
        VWATCH_LEN.store(watch.len(), Ordering::Relaxed);
    }
    if changed.is_empty() {
        return 0;
    }
    let mut dirtied = 0usize;
    let mut tbl = NVN_TABLES.lock();
    for t in tbl.textures.iter_mut() {
        if !t.in_use || t.pool.is_null() {
            continue;
        }
        let tp = t.pool as usize;
        if !(*t.pool).is_virtual {
            continue;
        }
        let t_vstart = (*t.pool).gpu_base.wrapping_add(t.pool_offset.max(0) as u64);
        let t_sz = tex_calc_layout(&t.to_desc()).size.max(1) as u64;
        let t_vend = t_vstart.saturating_add(t_sz);
        if changed.iter().any(|&(vp, cs, ce)| vp == tp && cs < t_vend && ce > t_vstart) {
            t.set_content_dirty(true);
            t.dirty_by = crate::ovk_vk::upload_stats::Reason::Watch as u8;
            dirtied += 1;
        }
    }
    dirtied
}

pub(crate) unsafe fn vwatch_step(force: bool) {
    if !force {
        let freq = arm_get_system_tick_freq();
        if freq > 0 {
            let now = arm_get_system_tick();
            let interval = (freq / 30).max(1);
            let prev = VWATCH_LAST_TICK.load(Ordering::Relaxed);
            if now.saturating_sub(prev) < interval {
                return;
            }
            VWATCH_LAST_TICK.store(now, Ordering::Relaxed);
        }
    }
    let _ = vwatch_step_now();
}

pub(crate) const NVN_SYNC_SEQ_PENDING: u64 = u64::MAX;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NvnSyncInline {
    pub(crate) magic: u32,
    pub(crate) _pad: u32,
    pub(crate) seq: u64,
}

pub(crate) unsafe fn sync_mark_pending(sync: *mut NvnSyncInline) {
    if sync.is_null() {
        return;
    }
    core::ptr::write_volatile(core::ptr::addr_of_mut!((*sync).magic), NVN_SYNC_MAGIC);
    core::sync::atomic::fence(Ordering::Release);
    core::ptr::write_volatile(core::ptr::addr_of_mut!((*sync).seq), NVN_SYNC_SEQ_PENDING);
}

pub(crate) unsafe fn sync_bind_seq(sync_addr: u64, seq: u64) {
    if sync_addr == 0 {
        return;
    }
    let sync = sync_addr as usize as *mut NvnSyncInline;
    if core::ptr::read_volatile(core::ptr::addr_of!((*sync).magic)) == NVN_SYNC_MAGIC {
        core::sync::atomic::fence(Ordering::Release);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*sync).seq), seq);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvnWinBuilderShadow {
    device: u64,
    native_window: *mut c_void,
    textures: [u64; 4],
    num_textures: i32,
    num_active_textures: i32,
    present_interval: i32,
}

const _: () = assert!(core::mem::size_of::<NvnWinBuilderShadow>() <= 64);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvnPoolBuilderShadow {
    device: u64,
    memory: *mut u8,
    size: usize,
    flags: i32,
}

const _: () = assert!(core::mem::size_of::<NvnPoolBuilderShadow>() <= 64);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvnQueueBuilderShadow {
    device: u64,
    queue_mem: *mut c_void,
    queue_mem_sz: usize,
    cmd_mem_sz: usize,
    ctrl_mem_sz: usize,
    comp_mem_sz: usize,
}

const _: () = assert!(core::mem::size_of::<NvnQueueBuilderShadow>() <= 64);

/// What the loader keeps in the game's `NVNevent` (0x40 bytes) and, the first two fields, in its builder.
///
/// An event is a 32-bit counter in a memory pool that the CPU and the GPU can write. The game reads it with
/// `nvnEventGetValue` or from the pool memory itself, so the counter lives in the pool memory (`cpu`), not here.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct NvnEventShadow {
    pool: u64,
    off: i64,
    /// The counter of an event without storage.
    val: u32,
    /// The counter's value after all signals recorded so far (`nvnCommandBufferSignalEvent` records, the value
    /// reaches the counter when the GPU finished the work before it).
    next: u32,
    /// The counter's host address, 0 without storage.
    cpu: u64,
    /// The counter's GPU address, 0 without storage.
    gpu: u64,
}

/// `NVN_EVENT_SIGNAL_MODE_ADD`. Any other mode writes the value.
const EVENT_MODE_ADD: i32 = 1;

fn event_signalled(mode: i32, old: u32, value: u32) -> u32 {
    if mode == EVENT_MODE_ADD {
        old.wrapping_add(value)
    } else {
        value
    }
}

unsafe fn event_value(e: *const NvnEventShadow) -> u32 {
    if (*e).cpu != 0 {
        core::ptr::read_volatile((*e).cpu as *const u32)
    } else {
        (*e).val
    }
}

/// `nvnCommandBufferSignalEvent`, the part that knows the event: what to write and where, when the GPU reaches
/// the signal. `None`: the event has no storage, and the value is in place already.
///
/// # Safety
/// `e` must be null or a game `NVNevent` that `nvnEventInitialize` filled.
pub(crate) unsafe fn event_record_gpu_signal(e: *mut NvnEventShadow, mode: i32, value: u32) -> Option<(u32, u64)> {
    if e.is_null() {
        return None;
    }
    let next = event_signalled(mode, (*e).next, value);
    (*e).next = next;
    if (*e).gpu == 0 {
        (*e).val = next;
        return None;
    }
    Some((next, (*e).gpu))
}

static NEXT_POOL_GPU: AtomicU64 = AtomicU64::new(0x1_0000_0000);

unsafe extern "C" fn ovk_nvnDeviceBuilderSetDefaults(b: *mut c_void) {
    if !b.is_null() {
        *(b as *mut i32) = 0;
    }
}
unsafe extern "C" fn ovk_nvnDeviceBuilderSetFlags(b: *mut c_void, flags: i32) {
    if !b.is_null() {
        *(b as *mut i32) = flags;
    }
}
unsafe extern "C" fn ovk_nvnDeviceBuilderGetFlags(b: *const c_void) -> i32 {
    if b.is_null() {
        0
    } else {
        *(b as *const i32)
    }
}

unsafe extern "C" fn ovk_nvnDeviceInitialize(dev: *mut c_void, _b: *const c_void) -> i32 {
    if !dev.is_null() {
        core::ptr::write_bytes(dev, 0, 16);
    }
    crate::ovk_vk::ovk_vk_ensure_nvn_device();
    1
}

unsafe extern "C" fn ovk_nvnDeviceFinalize(_dev: *mut c_void) {}

pub(crate) unsafe extern "C" fn ovk_nvnDeviceFinalizeCommandHandle(_dev: *mut c_void, handle: u64) {
    if let Some(slot) = decode_rec_handle(handle) {
        if slot == crate::ovk_nvn::cmdbuf::EMPTY_REC_SLOT {
            return;
        }
        {
            let guard = kanso_shims_tls_enter();
            let mut tbl = NVN_TABLES.lock();
            if let Some(removed) = tbl.remove_recorded_batch(slot) {
                let chunks = removed.chunks.clone();
                crate::ovk_nvn::cmdbuf::record_removed_batches(1, removed.approx_bytes);
                crate::ovk_nvn::cmdbuf::RECORDED_FINALIZED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                crate::ovk_types::record_freed_batch_diag(
                    &mut tbl.recent_freed_batches,
                    slot,
                    3,
                    crate::ovk_types::CmdMemChunk { space: 0, start: handle, len: 0 },
                    chunks,
                );
                crate::ovk_types::recycle_cmd_vec(&mut tbl.recycled_cmd_vecs, removed.cmds);
            }
            kanso_shims_tls_exit(guard);
        }
    }
}

unsafe extern "C" fn ovk_nvnDeviceGetTimestamp(_dev: *const c_void) -> u64 {
    let t = arm_get_system_tick();
    let f = arm_get_system_tick_freq();
    if f == 0 {
        return 0;
    }
    (((t as u128) * 1_000_000_000u128) / (f as u128)) as u64
}

unsafe extern "C" fn ovk_nvnDeviceGetTexHandle(_dev: *const c_void, tid: i32, sid: i32) -> u64 {
    ((tid as u32 & 0xF_FFFF) as u64) | (((sid as u32 & 0xFFF) as u64) << 20)
}

unsafe extern "C" fn ovk_nvnDeviceGetSepTexHandle(_dev: *const c_void, tid: i32) -> u64 {
    (tid as u32 & 0xF_FFFF) as u64
}

unsafe extern "C" fn ovk_nvnDeviceGetSepSampHandle(_dev: *const c_void, sid: i32) -> u64 {
    ((sid as u32 & 0xFFF) as u64) << 20
}

unsafe extern "C" fn ovk_nvnDeviceSetWindowOriginMode(_dev: *mut c_void, mode: i32) {
    static LINES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let old = core::mem::replace(&mut OVK_VK.lock().window_origin_mode, mode);
    if LINES.fetch_add(1, Ordering::Relaxed) < 4 {
        log_rust(format_args!(
            "[ouncevk] nvnDeviceSetWindowOriginMode({mode}) (0 = lower-left, 1 = upper-left), was {old}"
        ));
    }
}

unsafe extern "C" fn ovk_nvnDeviceGetWindowOriginMode(_dev: *const c_void) -> i32 {
    OVK_VK.lock().window_origin_mode
}

unsafe extern "C" fn ovk_nvnDeviceSetDepthMode(_dev: *mut c_void, mode: i32) {
    OVK_VK.lock().depth_mode = mode;
}

unsafe extern "C" fn ovk_nvnDeviceGetDepthMode(_dev: *const c_void) -> i32 {
    OVK_VK.lock().depth_mode
}

unsafe extern "C" fn ovk_nvnDeviceRegisterFastClearColor(_dev: *mut c_void, _color: *const f32, _fmt: i32) -> i32 {
    if kanso_vk::nvn_shadow::register_fast_clear_color_supported() {
        1
    } else {
        0
    }
}

unsafe extern "C" fn ovk_nvnDeviceRegisterFastClearColori(_dev: *mut c_void, _color: *const i32, _fmt: i32) -> i32 {
    if kanso_vk::nvn_shadow::register_fast_clear_color_supported() {
        1
    } else {
        0
    }
}

unsafe extern "C" fn ovk_nvnDeviceRegisterFastClearColorui(_dev: *mut c_void, _color: *const u32, _fmt: i32) -> i32 {
    if kanso_vk::nvn_shadow::register_fast_clear_color_supported() {
        1
    } else {
        0
    }
}

unsafe extern "C" fn ovk_nvnDeviceRegisterFastClearDepth(_dev: *mut c_void, _depth: f32) -> i32 {
    if kanso_vk::nvn_shadow::register_fast_clear_depth_supported() {
        1
    } else {
        0
    }
}

unsafe extern "C" fn ovk_nvnDeviceNoop() {}

// ---- MemoryPool ------------------------------------------------------------

unsafe extern "C" fn ovk_nvnPoolBuilderSetDefaults(b: *mut NvnPoolBuilderShadow) {
    if !b.is_null() {
        let dev = (*b).device;
        *b = NvnPoolBuilderShadow::default();
        (*b).device = dev;
    }
}
unsafe extern "C" fn ovk_nvnPoolBuilderSetDevice(b: *mut NvnPoolBuilderShadow, d: u64) {
    if !b.is_null() {
        (*b).device = d;
    }
}
unsafe extern "C" fn ovk_nvnPoolBuilderSetStorage(b: *mut NvnPoolBuilderShadow, mem: *mut u8, sz: usize) {
    if !b.is_null() {
        (*b).memory = mem;
        (*b).size = sz;
    }
}
unsafe extern "C" fn ovk_nvnPoolBuilderSetFlags(b: *mut NvnPoolBuilderShadow, f: i32) {
    if !b.is_null() {
        (*b).flags = f;
    }
}
unsafe extern "C" fn ovk_nvnPoolBuilderGetDevice(b: *const NvnPoolBuilderShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).device
    }
}
unsafe extern "C" fn ovk_nvnPoolBuilderGetMemory(b: *const NvnPoolBuilderShadow) -> *mut u8 {
    if b.is_null() {
        null_mut()
    } else {
        (*b).memory
    }
}
unsafe extern "C" fn ovk_nvnPoolBuilderGetSize(b: *const NvnPoolBuilderShadow) -> usize {
    if b.is_null() {
        0
    } else {
        (*b).size
    }
}
unsafe extern "C" fn ovk_nvnPoolBuilderGetFlags(b: *const NvnPoolBuilderShadow) -> i32 {
    if b.is_null() {
        0
    } else {
        (*b).flags
    }
}

unsafe extern "C" fn ovk_nvnPoolInitialize(pool_obj: *mut c_void, b: *const NvnPoolBuilderShadow) -> i32 {
    if pool_obj.is_null() || b.is_null() {
        return 0;
    }
    let key = pool_obj as usize as u64;
    let is_virt = ((*b).flags & NVN_MEMORY_POOL_FLAGS_VIRTUAL) != 0 || (*b).memory.is_null();
    let sz = (*b).size;

    let existing_ptr: *mut OuncePool = {
        let mut tbl = NVN_TABLES.lock();
        tbl.pools
            .iter_mut()
            .find(|p| p.in_use && p.key_obj == key)
            .map(|p| &mut **p as *mut OuncePool)
            .unwrap_or(null_mut())
    };
    if !existing_ptr.is_null() {
        let (old_base, old_sz) = ((*existing_ptr).gpu_base, (*existing_ptr).size as u64);
        let old_virt_va = if (*existing_ptr).is_virtual && (*existing_ptr).gpu_base != 0 {
            let va = (*existing_ptr).gpu_base;
            (*existing_ptr).gpu_base = 0;
            (*existing_ptr).is_virtual = false;
            va
        } else {
            0
        };
        if old_virt_va != 0 {
            let guard = kanso_shims_tls_enter();
            with_global_vspace(|vs| {
                let _ = vs.unmap_pool(old_virt_va);
            });
            kanso_shims_tls_exit(guard);
        }
        if (*existing_ptr).vk_buf != VK_NULL_HANDLE || (*existing_ptr).vk_mem != VK_NULL_HANDLE {
            let guard = kanso_shims_tls_enter();
            crate::ovk_vk::core::destroy_pool_vk_buffer(existing_ptr);
            kanso_shims_tls_exit(guard);
        }
        invalidate_gpu_written_range(old_base, old_sz);
        crate::ovk_vk::core::invalidate_static_buf_range(old_base, old_sz as usize);
    }

    let gpu_base = if is_virt {
        let guard = kanso_shims_tls_enter();
        let va = with_global_vspace(|vs| vs.alloc_pool_va(sz as u64)).unwrap_or(0);
        kanso_shims_tls_exit(guard);
        va
    } else {
        let aligned_sz = (((sz as u64).saturating_add(0xFFF)) & !0xFFF).max(0x1000);
        NEXT_POOL_GPU.fetch_add(aligned_sz, Ordering::Relaxed)
    };

    let _p_ptr: *mut OuncePool = {
        let guard = kanso_shims_tls_enter();
        let ptr = {
            let mut tbl = NVN_TABLES.lock();
            let (idx, ptr) = if let Some(at) = tbl.pools.iter().position(|p| p.in_use && p.key_obj == key) {
                let existing = &mut tbl.pools[at];
                existing.cpu = (*b).memory;
                existing.size = sz;
                existing.gpu_base = gpu_base;
                existing.flags = (*b).flags;
                existing.is_virtual = is_virt;
                existing.synced_pages.clear();
                existing.synced_pages_len.store(0, Ordering::Release);
                existing.alias_color_texs.clear();
                existing.alias_color_tex_count.store(0, Ordering::Release);
                existing.flushable_texs.clear();
                existing.flushable_tex_count.store(0, Ordering::Release);
                existing.img_by_offset.clear();
                (at, &mut **existing as *mut OuncePool)
            } else if let Some(at) = tbl.pools.iter().position(|p| !p.in_use) {
                let free_slot = &mut tbl.pools[at];
                *free_slot.as_mut() = OuncePool {
                    in_use: true,
                    key_obj: key,
                    cpu: (*b).memory,
                    size: sz,
                    gpu_base,
                    flags: (*b).flags,
                    is_virtual: is_virt,
                    ..OuncePool::default()
                };
                (at, &mut **free_slot as *mut OuncePool)
            } else {
                let at = tbl.pools.len();
                let mut boxed = Box::new(OuncePool {
                    in_use: true,
                    key_obj: key,
                    cpu: (*b).memory,
                    size: sz,
                    gpu_base,
                    flags: (*b).flags,
                    is_virtual: is_virt,
                    ..OuncePool::default()
                });
                let ptr = &mut *boxed as *mut OuncePool;
                tbl.pools.push(boxed);
                (at, ptr)
            };
            update_pool_ranges(&mut tbl, idx, is_virt, (*b).memory, gpu_base, sz);
            ptr
        };
        kanso_shims_tls_exit(guard);
        ptr
    };

    core::ptr::write_bytes(pool_obj, 0, 16);
    1
}

fn update_pool_ranges(
    tbl: &mut crate::ovk_types::OvkNvnTables,
    idx: usize,
    is_virt: bool,
    cpu: *mut u8,
    gpu_base: u64,
    size: usize,
) {
    tbl.pool_gpu_ranges.retain(|&(_, _, i)| i != idx);
    if !is_virt && gpu_base != 0 && size > 0 {
        let end = gpu_base.saturating_add(size as u64);
        let pos = tbl.pool_gpu_ranges.partition_point(|&(b, _, _)| b < gpu_base);
        tbl.pool_gpu_ranges.insert(pos, (gpu_base, end, idx));
    }
    tbl.pool_cpu_ranges.retain(|&(_, _, i)| i != idx);
    if !is_virt && !cpu.is_null() && size > 0 {
        let c_start = cpu as usize as u64;
        let c_end = c_start.saturating_add(size as u64);
        let pos = tbl.pool_cpu_ranges.partition_point(|&(b, _, _)| b < c_start);
        tbl.pool_cpu_ranges.insert(pos, (c_start, c_end, idx));
    }
    sync_pool_cpu_bounds(tbl);
    crate::ovk_nvn::bump_cpu_pool_epoch();
}

fn invalidate_gpu_written_range(addr: u64, len: u64) {
    if addr == 0 || len == 0 || crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) == 0 {
        return;
    }
    let end = addr.saturating_add(len);
    if end <= crate::ovk_vk::draw::GPU_WRITTEN_MIN.load(Ordering::Acquire)
        || addr >= crate::ovk_vk::draw::GPU_WRITTEN_MAX.load(Ordering::Acquire)
    {
        return;
    }
    loop {
        let mut evicted: [Option<crate::ovk_vk::shader_writes::GpuWrittenRange>; 16] = [const { None }; 16];
        let mut n_ev = 0usize;
        let mut more = false;
        {
            let mut vk = OVK_VK.lock();
            if vk.gpu_written_ssbos.is_empty() {
                crate::ovk_vk::draw::sync_gpu_written_meta(&vk.gpu_written_ssbos);
                return;
            }
            if !vk.gpu_written_ssbos.iter().any(|r| r.overlaps_live(addr, len)) {
                return;
            }
            let mut i = 0usize;
            while i < vk.gpu_written_ssbos.len() {
                let (keep, _) = vk.gpu_written_ssbos[i].invalidate_overlap(addr, len);
                if keep {
                    i += 1;
                } else if n_ev < evicted.len() {
                    evicted[n_ev] = Some(vk.gpu_written_ssbos.swap_remove(i));
                    n_ev += 1;
                } else {
                    more = true;
                    i += 1;
                }
            }
            crate::ovk_vk::draw::sync_gpu_written_meta(&vk.gpu_written_ssbos);
        }
        // Drop evicted entries outside `OVK_VK` so heap deallocations never run under `OVK_VK.lock()`.
        drop(evicted);
        if !more {
            return;
        }
    }
}

unsafe extern "C" fn ovk_nvnPoolFinalize(pool_obj: *mut c_void) {
    crate::ovk_vk::async_queue::drain();
    let p = ovk_find_pool(pool_obj);
    if p.is_null() {
        return;
    }
    let (old_base, old_sz) = ((*p).gpu_base, (*p).size as u64);
    if (*p).is_virtual && (*p).gpu_base != 0 {
        let gpu_va = (*p).gpu_base;
        let guard = kanso_shims_tls_enter();
        with_global_vspace(|vs| {
            let _ = vs.unmap_pool(gpu_va);
        });
        kanso_shims_tls_exit(guard);
        vwatch_release_pool(p);
    } else if !(*p).is_virtual && !(*p).cpu.is_null() && (*p).size > 0 {
        vwatch_release_phys_range((*p).cpu as usize, (*p).size);
    }
    if (*p).vk_buf != VK_NULL_HANDLE || (*p).vk_mem != VK_NULL_HANDLE {
        let guard = kanso_shims_tls_enter();
        crate::ovk_vk::core::destroy_pool_vk_buffer(p);
        kanso_shims_tls_exit(guard);
    }
    invalidate_gpu_written_range(old_base, old_sz);
    crate::ovk_vk::core::invalidate_static_buf_range(old_base, old_sz as usize);
    crate::ovk_nvn::tex::reclaim_finalized_textures_for_pool(p);
    let key = pool_obj as usize as u64;
    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        crate::ovk_nvn::cmdbuf::free_recorded_batches_for_pool_locked(&mut tbl, key);
        if let Some(slot_idx) = tbl.pools.iter().position(|slot| slot.in_use && slot.key_obj == key) {
            tbl.pools[slot_idx].in_use = false;
            tbl.pools[slot_idx].synced_pages.clear();
            tbl.pools[slot_idx].synced_pages_len.store(0, Ordering::Release);
            tbl.pools[slot_idx].alias_color_texs.clear();
            tbl.pools[slot_idx].alias_color_tex_count.store(0, Ordering::Release);
            tbl.pools[slot_idx].flushable_texs.clear();
            tbl.pools[slot_idx].flushable_tex_count.store(0, Ordering::Release);
            tbl.pools[slot_idx].img_by_offset.clear();
            tbl.pool_gpu_ranges.retain(|&(_, _, i)| i != slot_idx);
            tbl.pool_cpu_ranges.retain(|&(_, _, i)| i != slot_idx);
            sync_pool_cpu_bounds(&tbl);
            crate::ovk_nvn::bump_cpu_pool_epoch();
        }
    }
    kanso_shims_tls_exit(guard);
}

unsafe extern "C" fn ovk_nvnPoolMap(pool_obj: *const c_void) -> *mut c_void {
    let p = ovk_find_pool(pool_obj);
    let cpu = if p.is_null() { null_mut() } else { (*p).cpu as *mut c_void };
    if cpu.is_null() {
        note_null_map(format_args!("nvnMemoryPoolMap pool={pool_obj:p} known={}", !p.is_null()));
    }
    cpu
}

/// Null maps logged so far (at most [`NULL_MAPS_LOGGED`]).
static NULL_MAPS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
const NULL_MAPS_LOGGED: u32 = 32;

/// Measurement (run 2026-12-09-ssbu07): Super Smash Bros. Ultimate ends with a data abort and no report while its
/// main thread writes camera values into mapped buffers, right after its first frame. A map that gives the game
/// null puts that write at a small address.
#[cold]
#[inline(never)]
fn note_null_map(what: core::fmt::Arguments<'_>) {
    if NULL_MAPS.fetch_add(1, Ordering::Relaxed) < NULL_MAPS_LOGGED {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        let fp: u64 = unsafe {
            let out: u64;
            core::arch::asm!("mov {}, x29", out(reg) out, options(nostack, nomem, preserves_flags));
            out
        };
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        let fp: u64 = 0;
        let mut bt = crate::prof::StackBuf::<512>::new();
        unsafe {
            crate::shims::diag::walk_fp_backtrace(fp, 0, 10, &mut bt);
        }
        log_rust(format_args!(
            "[ouncevk] map gives null: {what} bt=[{}]",
            core::str::from_utf8(bt.as_bytes()).unwrap_or("")
        ));
    }
}

unsafe extern "C" fn ovk_nvnPoolInvalidate(pool_obj: *const c_void, off: i64, sz: isize) {
    let p = ovk_find_pool(pool_obj);
    if p.is_null() || (*p).cpu.is_null() || off < 0 || sz <= 0 {
        return;
    }
    if (off as usize) < (*p).size {
        let n = (sz as usize).min((*p).size - off as usize);
        crate::ovk_vk::core::sync_gpu_written_to_cpu_range((*p).gpu_base.saturating_add(off as u64), n);
        armDCacheFlush((*p).cpu.add(off as usize) as *mut c_void, n);
    }
}

pub(crate) unsafe fn flush_cpu_range(addr: *const c_void, size: usize) {
    if addr.is_null() || size == 0 {
        return;
    }
    let start = addr as usize as u64;
    let end = start.saturating_add(size as u64);
    armDCacheFlush(addr as *mut c_void, size);
    if end <= POOL_CPU_MIN.load(Ordering::Acquire) || start >= POOL_CPU_MAX.load(Ordering::Acquire) {
        return;
    }
    let mut hits: [(usize, u64); 16] = [(0, 0); 16];
    let mut n_hits = 0usize;
    let mut cleared_any = false;
    {
        let mut tbl = NVN_TABLES.lock();
        let crate::ovk_types::OvkNvnTables { pools, pool_cpu_ranges, textures, .. } = &mut *tbl;
        let first_range = pool_cpu_ranges.partition_point(|&(_, pe, _)| pe <= start);
        for &(ps, _pe, idx) in &pool_cpu_ranges[first_range..] {
            if ps >= end {
                break;
            }
            let Some(p) = pools.get_mut(idx) else {
                continue;
            };
            if !p.in_use || p.is_virtual || p.cpu.is_null() || p.size == 0 {
                continue;
            }
            let p_start = p.cpu as usize as u64;
            let p_end = p_start.saturating_add(p.size as u64);
            if start >= p_end || end <= p_start {
                continue;
            }
            let ov_start = start.max(p_start);
            let ov_end = end.min(p_end);
            let poff = (ov_start - p_start) as usize;
            let len = (ov_end - ov_start) as usize;
            if len == 0 {
                continue;
            }
            let gpu_addr = p.gpu_base.saturating_add(poff as u64);
            if n_hits < hits.len() {
                hits[n_hits] = (len, gpu_addr);
                n_hits += 1;
            }
            let f_start = poff as u64;
            let f_end = f_start.saturating_add(len as u64);
            for &(t_start, t_end, tex_idx) in &p.flushable_texs {
                if f_start < t_end && f_end > t_start {
                    if let Some(t) = textures.get_mut(tex_idx as usize) {
                        if t.in_use && !t.is_depth && !t.has_stencil {
                            t.set_content_dirty(true);
                            t.dirty_by = crate::ovk_vk::upload_stats::Reason::PoolFlush as u8;
                        }
                    }
                }
            }
            if !p.synced_pages.is_empty() {
                let first_pg = poff >> 12;
                let last_pg = poff.saturating_add(len - 1) >> 12;
                let max_pages = p.synced_pages.len() * 64;
                if first_pg < max_pages {
                    let end_pg = last_pg.min(max_pages - 1);
                    for pg in first_pg..=end_pg {
                        let w = pg >> 6;
                        let bit = 1u64 << (pg & 63);
                        if (p.synced_pages[w] & bit) != 0 {
                            p.synced_pages[w] &= !bit;
                            cleared_any = true;
                        }
                    }
                }
            }
        }
    }
    if cleared_any {
        crate::ovk_vk::core::bump_persistent_buf_epoch();
    }
    for &(len, gpu_addr) in &hits[..n_hits] {
        invalidate_gpu_written_range(gpu_addr, len as u64);
        crate::ovk_vk::core::invalidate_static_buf_range(gpu_addr, len);
    }
}

unsafe extern "C" fn ovk_nvnPoolFlush(pool_obj: *const c_void, off: i64, sz: isize) {
    let p = ovk_find_pool(pool_obj);
    if p.is_null() || (*p).cpu.is_null() || off < 0 || sz <= 0 {
        return;
    }
    if (off as usize) < (*p).size {
        let n = (sz as usize).min((*p).size - off as usize);
        let gpu_base = (*p).gpu_base;
        armDCacheFlush((*p).cpu.add(off as usize) as *mut c_void, n);
        let f_start = off as u64;
        let f_end = f_start.saturating_add(n as u64);
        let mut dirtied = 0u32;
        let mut first_key = 0u64;
        {
            let mut tbl = NVN_TABLES.lock();
            let crate::ovk_types::OvkNvnTables { pools, textures, .. } = &mut *tbl;
            if let Some(pool_slot) = pools.iter().find(|slot| core::ptr::eq(&***slot, p)) {
                for &(t_start, t_end, tex_idx) in &pool_slot.flushable_texs {
                    if f_start < t_end && f_end > t_start {
                        if let Some(t) = textures.get_mut(tex_idx as usize) {
                            if t.in_use && !t.is_depth && !t.has_stencil {
                                t.set_content_dirty(true);
                                t.dirty_by = crate::ovk_vk::upload_stats::Reason::PoolFlush as u8;
                                if dirtied == 0 {
                                    first_key = t.key_obj;
                                }
                                dirtied += 1;
                            }
                        }
                    }
                }
            }
        }
        crate::ovk_vk::core::pool_mark_dirty_pages(p, off as usize, n);
        invalidate_gpu_written_range(gpu_base.saturating_add(f_start), n as u64);
        crate::ovk_vk::core::invalidate_static_buf_range(gpu_base.saturating_add(f_start), n);
        if dirtied > 0 {
            crate::trace!(
                kanso_vk::trace_chan::Channel::Texture,
                "pool flush pool=0x{:x} off=0x{:x} size=0x{:x}: {} textures to upload again, first key=0x{:x}",
                pool_obj as usize,
                off,
                n,
                dirtied,
                first_key
            );
        }
    }
}

unsafe extern "C" fn ovk_nvnPoolGetBufferAddr(pool_obj: *const c_void) -> u64 {
    let p = ovk_find_pool(pool_obj);
    if p.is_null() {
        0
    } else {
        (*p).gpu_base
    }
}

unsafe extern "C" fn ovk_nvnPoolGetSize(pool_obj: *const c_void) -> usize {
    let p = ovk_find_pool(pool_obj);
    if p.is_null() {
        0
    } else {
        (*p).size
    }
}

unsafe extern "C" fn ovk_nvnPoolGetFlags(pool_obj: *const c_void) -> i32 {
    let p = ovk_find_pool(pool_obj);
    if p.is_null() {
        0
    } else {
        (*p).flags
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NvnMappingReq {
    phys_pool: *const c_void,
    phys_off: i64,
    virt_off: i64,
    size: usize,
    storage_class: i32,
    _pad: i32,
}

unsafe extern "C" fn ovk_nvnPoolMapVirtual(virt_pool: *mut c_void, n_reqs: i32, reqs: *const NvnMappingReq) -> i32 {
    let vp = ovk_find_pool(virt_pool);
    if vp.is_null() || reqs.is_null() || n_reqs <= 0 {
        return 0;
    }
    let vbase = (*vp).gpu_base;
    for i in 0..(n_reqs as usize) {
        let r = &*reqs.add(i);
        if r.virt_off < 0 || r.size == 0 {
            continue;
        }
        let vaddr = vbase.wrapping_add(r.virt_off as u64);
        if r.phys_pool.is_null() {
            with_global_vspace(|vs| {
                let _ = vs.unmap_range(vaddr, r.size as u64);
            });
            vwatch_record_map(vp, vaddr, r.size as u64, None);
        } else {
            let pp = ovk_find_pool(r.phys_pool);
            if !pp.is_null() && !(*pp).cpu.is_null() && r.phys_off >= 0 {
                let pcpu = (*pp).cpu.add(r.phys_off as usize) as *const u8;
                with_global_vspace(|vs| {
                    let _ = vs.map_range(vaddr, r.size as u64, pcpu);
                });
                vwatch_record_map(vp, vaddr, r.size as u64, Some(pcpu));
            }
        }
    }
    let mut tbl = NVN_TABLES.lock();
    for t in tbl.textures.iter_mut() {
        if t.in_use && core::ptr::eq(t.pool, vp) {
            t.set_content_dirty(true);
            t.dirty_by = crate::ovk_vk::upload_stats::Reason::MapVirtual as u8;
        }
    }
    1
}

// ---- Inline 48-byte NVNbuffer ----------------------------------------------

unsafe extern "C" fn ovk_nvnBufBuilderSetDefaults(b: *mut NvnBufBuilderShadow) {
    if !b.is_null() {
        (*b).set_defaults();
    }
}
unsafe extern "C" fn ovk_nvnBufBuilderSetDevice(b: *mut NvnBufBuilderShadow, d: u64) {
    if !b.is_null() {
        (*b).device = d;
    }
}
unsafe extern "C" fn ovk_nvnBufBuilderSetStorage(b: *mut NvnBufBuilderShadow, pool: u64, off: i64, sz: usize) {
    if !b.is_null() {
        (*b).set_storage(pool, off, sz as u64);
    }
}
unsafe extern "C" fn ovk_nvnBufBuilderGetDevice(b: *const NvnBufBuilderShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).device
    }
}
unsafe extern "C" fn ovk_nvnBufBuilderGetPool(b: *const NvnBufBuilderShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).pool
    }
}
unsafe extern "C" fn ovk_nvnBufBuilderGetOff(b: *const NvnBufBuilderShadow) -> i64 {
    if b.is_null() {
        0
    } else {
        (*b).offset
    }
}
unsafe extern "C" fn ovk_nvnBufBuilderGetSize(b: *const NvnBufBuilderShadow) -> usize {
    if b.is_null() {
        0
    } else {
        (*b).size as usize
    }
}

unsafe extern "C" fn ovk_nvnBufInitialize(buf: *mut NvnBufferInline, b: *const NvnBufBuilderShadow) -> i32 {
    if buf.is_null() || b.is_null() {
        return 0;
    }
    let pool_ptr = ovk_find_pool((*b).pool as usize as *const c_void);
    if pool_ptr.is_null() {
        note_null_map(format_args!(
            "nvnBufferInitialize buf={buf:p} pool=0x{:x} off=0x{:x} size=0x{:x}",
            (*b).pool,
            (*b).offset,
            (*b).size
        ));
    }
    let pool_gpu = if pool_ptr.is_null() { 0 } else { (*pool_ptr).gpu_base };
    (*buf).init((*b).pool, pool_gpu, (*b).offset, (*b).size);
    1
}

unsafe extern "C" fn ovk_nvnBufFinalize(buf: *mut NvnBufferInline) {
    if !buf.is_null() {
        (*buf).finalize();
    }
}

unsafe extern "C" fn ovk_nvnBufMap(buf: *const NvnBufferInline) -> *mut c_void {
    if buf.is_null() || (*buf).magic != OVK_BUF_MAGIC {
        note_null_map(format_args!(
            "nvnBufferMap buf={buf:p} magic=0x{:x}",
            if buf.is_null() { 0 } else { (*buf).magic as u64 }
        ));
        return null_mut();
    }
    let addr = (*buf).gpu_address();
    let mut avail = 0usize;
    let p = ovk_cpu_ptr_range(addr, &mut avail);
    if p.is_null() {
        note_null_map(format_args!(
            "nvnBufferMap buf={buf:p} pool=0x{:x} off=0x{:x} gpu=0x{addr:x} size=0x{:x}",
            (*buf).pool(),
            (*buf).offset(),
            (*buf).size()
        ));
    }
    p as *mut c_void
}

unsafe extern "C" fn ovk_nvnBufGetAddr(buf: *const NvnBufferInline) -> u64 {
    if buf.is_null() {
        0
    } else {
        (*buf).gpu_address()
    }
}

unsafe extern "C" fn ovk_nvnBufGetSize(buf: *const NvnBufferInline) -> usize {
    if buf.is_null() {
        0
    } else {
        (*buf).size() as usize
    }
}

unsafe extern "C" fn ovk_nvnBufGetPool(buf: *const NvnBufferInline) -> u64 {
    if buf.is_null() {
        0
    } else {
        (*buf).pool()
    }
}

unsafe extern "C" fn ovk_nvnBufGetOff(buf: *const NvnBufferInline) -> i64 {
    if buf.is_null() {
        0
    } else {
        (*buf).offset()
    }
}

unsafe extern "C" fn ovk_nvnBufFlush(buf: *const NvnBufferInline, off: i64, sz: isize) {
    if buf.is_null() || (*buf).magic != OVK_BUF_MAGIC || off < 0 || sz <= 0 {
        return;
    }
    let addr = (*buf).gpu_address().wrapping_add(off as u64);
    let mut avail = 0usize;
    let p = ovk_cpu_ptr_range(addr, &mut avail);
    if !p.is_null() && avail > 0 {
        let n = (sz as usize).min(avail);
        armDCacheFlush(p as *mut c_void, n);
        if let Some((pool, poff, _)) = crate::ovk_vk::core::find_pool_range_for_gpu(addr) {
            crate::ovk_vk::core::pool_mark_dirty_pages(pool, poff, n);
            let f_start = poff as u64;
            let f_end = f_start.saturating_add(n as u64);
            let mut tbl = NVN_TABLES.lock();
            for t in tbl.textures.iter_mut() {
                if !t.in_use || t.target != 10 || !core::ptr::eq(t.pool, pool) {
                    continue;
                }
                let t_start = t.pool_offset.max(0) as u64;
                let t_sz = tex_calc_layout(&t.to_desc()).size.max(1) as u64;
                let t_end = t_start.saturating_add(t_sz);
                if f_start < t_end && f_end > t_start {
                    t.set_content_dirty(true);
                }
            }
        }
        invalidate_gpu_written_range(addr, n as u64);
        crate::ovk_vk::core::invalidate_static_buf_range(addr, n);
    }
}

unsafe extern "C" fn ovk_nvnBufInvalidate(buf: *const NvnBufferInline, off: i64, sz: isize) {
    if buf.is_null() || (*buf).magic != OVK_BUF_MAGIC || off < 0 || sz <= 0 {
        return;
    }
    let addr = (*buf).gpu_address().wrapping_add(off as u64);
    let mut avail = 0usize;
    let p = ovk_cpu_ptr_range(addr, &mut avail);
    if !p.is_null() && avail > 0 {
        let n = (sz as usize).min(avail);
        crate::ovk_vk::core::sync_gpu_written_to_cpu_range(addr, n);
        armDCacheFlush(p as *mut c_void, n);
    }
}

// ---- Window ----------------------------------------------------------------

unsafe extern "C" fn ovk_nvnWinBuilderSetDefaults(b: *mut NvnWinBuilderShadow) {
    if !b.is_null() {
        let dev = (*b).device;
        *b = NvnWinBuilderShadow::default();
        (*b).device = dev;
        (*b).present_interval = 1;
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderSetDevice(b: *mut NvnWinBuilderShadow, d: u64) {
    if !b.is_null() {
        (*b).device = d;
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderSetNativeWindow(b: *mut NvnWinBuilderShadow, nw: *mut c_void) {
    if !b.is_null() {
        (*b).native_window = nw;
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderSetTextures(b: *mut NvnWinBuilderShadow, n: i32, texs: *const u64) {
    if b.is_null() || texs.is_null() || n <= 0 {
        return;
    }
    let cnt = (n as usize).min(4);
    (*b).num_textures = cnt as i32;
    for i in 0..cnt {
        (*b).textures[i] = *texs.add(i);
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderSetNumActiveTextures(b: *mut NvnWinBuilderShadow, n: i32) {
    if !b.is_null() {
        (*b).num_active_textures = n.max(0);
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderSetInterval(b: *mut NvnWinBuilderShadow, iv: i32) {
    if !b.is_null() {
        (*b).present_interval = iv;
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderGetDevice(b: *const NvnWinBuilderShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).device
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderGetNativeWindow(b: *const NvnWinBuilderShadow) -> *mut c_void {
    if b.is_null() {
        null_mut()
    } else {
        (*b).native_window
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderGetNumTextures(b: *const NvnWinBuilderShadow) -> i32 {
    if b.is_null() {
        0
    } else {
        (*b).num_textures
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderGetNumActiveTextures(b: *const NvnWinBuilderShadow) -> i32 {
    if b.is_null() {
        0
    } else if (*b).num_active_textures > 0 {
        if (*b).num_textures > 0 {
            (*b).num_active_textures.min((*b).num_textures)
        } else {
            (*b).num_active_textures
        }
    } else {
        (*b).num_textures
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderGetTexture(b: *const NvnWinBuilderShadow, idx: i32) -> *const c_void {
    if b.is_null() || idx < 0 || idx >= (*b).num_textures || (idx as usize) >= (*b).textures.len() {
        core::ptr::null()
    } else {
        (*b).textures[idx as usize] as usize as *const c_void
    }
}
unsafe extern "C" fn ovk_nvnWinBuilderGetInterval(b: *const NvnWinBuilderShadow) -> i32 {
    if b.is_null() {
        1
    } else {
        (*b).present_interval
    }
}

unsafe extern "C" fn ovk_nvnWinInitialize(win_obj: *mut c_void, b: *const NvnWinBuilderShadow) -> i32 {
    if win_obj.is_null() || b.is_null() {
        return 0;
    }
    let key = win_obj as usize as u64;
    let w_ptr: *mut OunceWindow = {
        let guard = kanso_shims_tls_enter();
        let entry = {
            let mut tbl = NVN_TABLES.lock();
            let entry = if let Some(w) = tbl.windows.iter_mut().find(|w| w.in_use && w.key_obj == key) {
                &mut **w as *mut OunceWindow
            } else if let Some(w) = tbl.windows.iter_mut().find(|w| !w.in_use) {
                *w.as_mut() = OunceWindow::default();
                &mut **w as *mut OunceWindow
            } else {
                let mut boxed = Box::new(OunceWindow::default());
                let p = &mut *boxed as *mut OunceWindow;
                tbl.windows.push(boxed);
                p
            };
            let w = &mut *entry;
            w.in_use = true;
            w.key_obj = key;
            let b_ref = &*b;
            w.native_window = b_ref.native_window;
            let cnt = b_ref.num_textures.clamp(0, 4) as usize;
            w.textures = [0; 8];
            w.textures[..cnt].copy_from_slice(&b_ref.textures[..cnt]);
            w.num_textures = cnt as i32;
            w.num_active_textures = if b_ref.num_active_textures > 0 {
                b_ref.num_active_textures.min(w.num_textures)
            } else {
                w.num_textures
            };
            w.present_interval = b_ref.present_interval;
            w.next_idx = 0;
            entry
        };
        kanso_shims_tls_exit(guard);
        entry
    };

    for i in 0..((*w_ptr).num_textures.max(0) as usize).min(4) {
        let t = ovk_find_texture((*w_ptr).textures[i] as usize as *const c_void);
        if !t.is_null() {
            (*t).is_swapchain_target = true;
        }
    }
    let t0_addr = (*w_ptr).textures[0];
    let t0 = ovk_find_texture(t0_addr as usize as *const c_void);
    let (t0_found, t0_w, t0_h, t0_fmt) =
        if !t0.is_null() { (1u8, (*t0).width, (*t0).height, (*t0).vk_format) } else { (0u8, 0, 0, 0) };
    let _ = crate::ovk_vk::init::ensure_surface_for_window((*w_ptr).native_window);
    log_rust(format_args!(
        "[ouncevk] nvnWindowInitialize n={} interval={} t0=0x{:x} found={} ({}x{} fmt={:#x})",
        (*w_ptr).num_textures,
        (*w_ptr).present_interval,
        t0_addr,
        t0_found,
        t0_w,
        t0_h,
        t0_fmt,
    ));
    1
}

unsafe extern "C" fn ovk_nvnWinFinalize(win_obj: *mut c_void) {
    crate::ovk_vk::async_queue::drain();
    let w = ovk_find_window(win_obj);
    if !w.is_null() {
        let cnt = ((*w).num_textures.max(0) as usize).min((*w).textures.len());
        for i in 0..cnt {
            let tex_key = (*w).textures[i];
            if tex_key != 0 {
                let t = ovk_find_texture(tex_key as usize as *const c_void);
                if !t.is_null() {
                    (*t).is_swapchain_target = false;
                }
            }
            (*w).textures[i] = 0;
        }
        (*w).num_textures = 0;
        (*w).num_active_textures = 0;
        (*w).in_use = false;
    }
    if !win_obj.is_null() {
        core::ptr::write_bytes(win_obj, 0, 16);
    }
}

unsafe extern "C" fn ovk_nvnWinAcquireTexture(win_obj: *mut c_void, _sync: *mut c_void, out_idx: *mut i32) -> i32 {
    let w = ovk_find_window(win_obj);
    if w.is_null() || out_idx.is_null() || (*w).num_textures <= 0 {
        return 2;
    }
    let active =
        if (*w).num_active_textures > 0 { (*w).num_active_textures.min((*w).num_textures) } else { (*w).num_textures };
    if active <= 0 {
        return 2;
    }
    let idx = (*w).next_idx % (active as u32);
    (*w).next_idx = (*w).next_idx.wrapping_add(1);
    *out_idx = idx as i32;
    0 // NVN_WINDOW_ACQUIRE_TEXTURE_RESULT_SUCCESS
}

unsafe extern "C" fn ovk_nvnWinGetNativeWindow(win_obj: *const c_void) -> *mut c_void {
    let w = ovk_find_window(win_obj);
    if w.is_null() {
        null_mut()
    } else {
        (*w).native_window
    }
}
unsafe extern "C" fn ovk_nvnWinGetNumTextures(win_obj: *const c_void) -> i32 {
    let w = ovk_find_window(win_obj);
    if w.is_null() {
        0
    } else {
        (*w).num_textures
    }
}
unsafe extern "C" fn ovk_nvnWinSetNumActiveTextures(win_obj: *mut c_void, n: i32) {
    let w = ovk_find_window(win_obj);
    if !w.is_null() {
        (*w).num_active_textures = if n <= 0 { (*w).num_textures } else { n.min((*w).num_textures) };
    }
}
unsafe extern "C" fn ovk_nvnWinGetNumActiveTextures(win_obj: *const c_void) -> i32 {
    let w = ovk_find_window(win_obj);
    if w.is_null() {
        0
    } else if (*w).num_active_textures > 0 {
        (*w).num_active_textures.min((*w).num_textures)
    } else {
        (*w).num_textures
    }
}
unsafe extern "C" fn ovk_nvnWinSetInterval(win_obj: *mut c_void, iv: i32) {
    let w = ovk_find_window(win_obj);
    if !w.is_null() {
        (*w).present_interval = iv;
    }
}
unsafe extern "C" fn ovk_nvnWinGetInterval(win_obj: *const c_void) -> i32 {
    let w = ovk_find_window(win_obj);
    if w.is_null() {
        1
    } else {
        (*w).present_interval
    }
}
unsafe extern "C" fn ovk_nvnWinSetCrop(win_obj: *mut c_void, x: i32, y: i32, w_px: i32, h_px: i32) {
    let w = ovk_find_window(win_obj);
    if !w.is_null() {
        let changed = [(*w).crop_x, (*w).crop_y, (*w).crop_w, (*w).crop_h] != [x, y, w_px, h_px];
        (*w).crop_x = x;
        (*w).crop_y = y;
        (*w).crop_w = w_px;
        (*w).crop_h = h_px;
        // The first changes only: a game with a dynamic resolution sets a new crop often.
        if changed && CROP_CHANGES_LOGGED.fetch_add(1, Ordering::Relaxed) < 8 {
            log_rust(format_args!("[ouncevk] window crop set to {x},{y} {w_px}x{h_px}"));
        }
    }
}
static CROP_CHANGES_LOGGED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
unsafe extern "C" fn ovk_nvnWinGetCrop(win_obj: *const c_void, out: *mut [i32; 4]) {
    if out.is_null() {
        return;
    }
    let w = ovk_find_window(win_obj);
    if w.is_null() {
        *out = [0; 4];
    } else {
        *out = [(*w).crop_x, (*w).crop_y, (*w).crop_w, (*w).crop_h];
    }
}

// ---- Queue & Sync & Event --------------------------------------------------

unsafe extern "C" fn ovk_nvnQueueBuilderSetDefaults(b: *mut NvnQueueBuilderShadow) {
    if !b.is_null() {
        let dev = (*b).device;
        *b = NvnQueueBuilderShadow::default();
        (*b).device = dev;
        (*b).cmd_mem_sz = 0x10000;
        (*b).ctrl_mem_sz = 0x10000;
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderSetDevice(b: *mut NvnQueueBuilderShadow, d: u64) {
    if !b.is_null() {
        (*b).device = d;
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderSetQueueMemory(b: *mut NvnQueueBuilderShadow, mem: *mut c_void, sz: usize) {
    if !b.is_null() {
        (*b).queue_mem = mem;
        (*b).queue_mem_sz = sz;
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderSetCmdMem(b: *mut NvnQueueBuilderShadow, sz: usize) {
    if !b.is_null() {
        (*b).cmd_mem_sz = sz;
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderSetCtrlMem(b: *mut NvnQueueBuilderShadow, sz: usize) {
    if !b.is_null() {
        (*b).ctrl_mem_sz = sz;
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderSetCompMem(b: *mut NvnQueueBuilderShadow, sz: usize) {
    if !b.is_null() {
        (*b).comp_mem_sz = sz;
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderGetDevice(b: *const NvnQueueBuilderShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).device
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderGetMemory(b: *const NvnQueueBuilderShadow) -> *mut c_void {
    if b.is_null() {
        null_mut()
    } else {
        (*b).queue_mem
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderGetQueueMemorySize(b: *const NvnQueueBuilderShadow) -> usize {
    if b.is_null() {
        0x10000
    } else {
        (*b).queue_mem_sz.max(0x10000)
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderGetCommandMemorySize(b: *const NvnQueueBuilderShadow) -> usize {
    if b.is_null() {
        0x10000
    } else {
        (*b).cmd_mem_sz
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderGetControlMemorySize(b: *const NvnQueueBuilderShadow) -> usize {
    if b.is_null() {
        0x10000
    } else {
        (*b).ctrl_mem_sz
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderGetComputeMemorySize(b: *const NvnQueueBuilderShadow) -> usize {
    if b.is_null() {
        0
    } else {
        (*b).comp_mem_sz
    }
}
unsafe extern "C" fn ovk_nvnQueueBuilderNoopI(_b: *mut c_void, _v: i32) {}
unsafe extern "C" fn ovk_nvnQueueBuilderNoopZ(_b: *mut c_void, _v: usize) {}

unsafe extern "C" fn ovk_nvnQueueInit(q: *mut c_void, _b: *const NvnQueueBuilderShadow) -> i32 {
    if !q.is_null() {
        core::ptr::write_bytes(q, 0, 16);
    }
    crate::ovk_vk::ovk_vk_ensure_nvn_device();
    1
}
unsafe extern "C" fn ovk_nvnQueueNoop() {}
unsafe extern "C" fn ovk_nvnQueueFlush(_q: *mut c_void) {
    vwatch_step(false);
    // `nvnQueueFlush` is non-blocking per the NVN spec: do not stall the game thread behind `work_lock()`
    // while the async queue worker replays the previous batch.
    crate::ovk_vk::core::try_poll_completed_reports();
}
unsafe extern "C" fn ovk_nvnQueueFinish(_q: *mut c_void) {
    crate::ovk_vk::async_queue::drain();
    crate::ovk_vk::core::drain_work_all();
}
unsafe extern "C" fn ovk_nvnQueueGetMemUsed() -> usize {
    0
}
unsafe extern "C" fn ovk_nvnQueueAcquireTexture(_q: *mut c_void, win_obj: *mut c_void, out_idx: *mut i32) -> i32 {
    ovk_nvnWinAcquireTexture(win_obj, null_mut(), out_idx)
}

unsafe extern "C" fn ovk_nvnQueueSubmitCommands(_q: *mut c_void, n: i32, handles: *const u64) {
    if n <= 0 || handles.is_null() {
        return;
    }
    let trace = crate::svc::svc_trace_on();
    if trace {
        crate::shims::core::log_rust(format_args!("[trace] nvnSubmit> n={n}"));
    }
    let hslice = core::slice::from_raw_parts(handles, n as usize);
    crate::ovk_vk::replay::execute_cmdbufs(hslice);
    if trace {
        crate::shims::core::log_rust(format_args!("[trace] nvnSubmit< n={n}"));
    }
}

unsafe extern "C" fn ovk_nvnQueuePresentTexture(_q: *mut c_void, win_obj: *mut c_void, idx: i32) {
    let trace = crate::svc::svc_trace_on();
    if trace {
        crate::shims::core::log_rust(format_args!("[trace] nvnPresent> idx={idx}"));
    }
    let w = ovk_find_window(win_obj);
    let multi_tex =
        !w.is_null() && if (*w).num_active_textures > 0 { (*w).num_active_textures > 1 } else { (*w).num_textures > 1 };
    let can_async_present = multi_tex
        && crate::ovk_vk::async_queue::is_running()
        && !crate::ovk_vk::async_queue::on_async_queue_thread()
        && !crate::ovk_vk::core::GPU_SYNC.load(Ordering::Relaxed)
        && !crate::ovk_vk::cmd_capture::is_armed()
        && !crate::ovk_vk::cmd_capture::pass_dump_active()
        && !crate::ovk_vk::cmd_capture::watch_active()
        && !crate::ovk_vk::diag_frame::is_capturing();
    if can_async_present {
        crate::ovk_vk::async_queue::enqueue_present(w as usize, idx);
    } else {
        crate::ovk_vk::async_queue::drain();
        crate::ovk_vk::present::present_frame(w, idx);
    }
    if trace {
        crate::shims::core::log_rust(format_args!("[trace] nvnPresent< idx={idx}"));
    }
}

unsafe extern "C" fn ovk_nvnQueueFenceSync(_q: *mut c_void, sync: *mut NvnSyncInline, _cond: i32, _flags: i32) {
    if sync.is_null() {
        return;
    }
    let qseq = crate::ovk_vk::async_queue::current_enqueue_seq();
    let seq = if crate::ovk_vk::async_queue::is_dispatched(qseq) {
        OVK_VK.lock().submit_seq
    } else {
        crate::ovk_vk::async_queue::PENDING_QSEQ_FLAG | qseq
    };
    core::ptr::write_volatile(core::ptr::addr_of_mut!((*sync).magic), NVN_SYNC_MAGIC);
    core::sync::atomic::fence(Ordering::Release);
    core::ptr::write_volatile(core::ptr::addr_of_mut!((*sync).seq), seq);
}

// `nvnQueueWaitSync` is a GPU-side queue sync ("does not block the CPU"), and Kanso submits all
// NVN commands in order onto a single `VkQueue`, so blocking the CPU here serializes CPU/GPU and
// risks deadlocking if the command buffer recording the sync has not been submitted yet.
unsafe extern "C" fn ovk_nvnQueueWaitSync(_q: *mut c_void, _sync: *const NvnSyncInline) -> i32 {
    1
}

unsafe extern "C" fn ovk_nvnQueueGetError(_q: *mut c_void, _info: *mut c_void) -> i32 {
    0
}

unsafe extern "C" fn ovk_nvnSyncInit(sync: *mut NvnSyncInline, _dev: *mut c_void) -> i32 {
    if !sync.is_null() {
        *sync = NvnSyncInline { magic: NVN_SYNC_MAGIC, _pad: 0, seq: 0 };
    }
    1
}

unsafe extern "C" fn ovk_nvnSyncFinalize(sync: *mut NvnSyncInline) {
    if !sync.is_null() {
        (*sync).magic = 0;
    }
}

const NVN_SYNC_WAIT_ALREADY_SIGNALED: i32 = 0;
const NVN_SYNC_WAIT_CONDITION_SATISFIED: i32 = 1;
const NVN_SYNC_WAIT_TIMEOUT_EXPIRED: i32 = 2;

unsafe extern "C" fn ovk_nvnSyncWait(sync: *const NvnSyncInline, timeout_ns: u64) -> i32 {
    if sync.is_null() {
        return NVN_SYNC_WAIT_ALREADY_SIGNALED;
    }
    let magic = core::ptr::read_volatile(core::ptr::addr_of!((*sync).magic));
    core::sync::atomic::fence(Ordering::Acquire);
    if magic != NVN_SYNC_MAGIC {
        return NVN_SYNC_WAIT_ALREADY_SIGNALED;
    }
    let mut remaining_timeout_ns = timeout_ns;
    let mut target = core::ptr::read_volatile(core::ptr::addr_of!((*sync).seq));
    if target == NVN_SYNC_SEQ_PENDING {
        if timeout_ns == 0 {
            return NVN_SYNC_WAIT_TIMEOUT_EXPIRED;
        }
        let freq = arm_get_system_tick_freq().max(1);
        let start = arm_get_system_tick();
        let max_iters = (timeout_ns.min(2_000_000_000) / 100_000).max(1);
        for i in 0..max_iters {
            let sleep_ns = if i < 4 { 100_000 } else { 250_000 };
            crate::ffi_switch::svcSleepThread(sleep_ns);
            if core::ptr::read_volatile(core::ptr::addr_of!((*sync).magic)) != NVN_SYNC_MAGIC {
                return NVN_SYNC_WAIT_ALREADY_SIGNALED;
            }
            core::sync::atomic::fence(Ordering::Acquire);
            target = core::ptr::read_volatile(core::ptr::addr_of!((*sync).seq));
            if target != NVN_SYNC_SEQ_PENDING {
                break;
            }
            if timeout_ns < 2_000_000_000 {
                let now = arm_get_system_tick();
                if now > start {
                    let elapsed_ns = ((now - start) as u128 * 1_000_000_000 / freq as u128) as u64;
                    if elapsed_ns >= timeout_ns {
                        return NVN_SYNC_WAIT_TIMEOUT_EXPIRED;
                    }
                }
            }
        }
        if target == NVN_SYNC_SEQ_PENDING {
            return NVN_SYNC_WAIT_TIMEOUT_EXPIRED;
        }
        if timeout_ns < 2_000_000_000 {
            let now = arm_get_system_tick();
            if now > start {
                let elapsed_ns = ((now - start) as u128 * 1_000_000_000 / freq as u128) as u64;
                remaining_timeout_ns = timeout_ns.saturating_sub(elapsed_ns);
            }
        }
    }
    if (target & crate::ovk_vk::async_queue::PENDING_QSEQ_FLAG) != 0 {
        let target_qseq = target & !crate::ovk_vk::async_queue::PENDING_QSEQ_FLAG;
        if timeout_ns == 0 {
            let Some(vk_seq) = crate::ovk_vk::async_queue::lookup_dispatched_vk_seq(target_qseq) else {
                return NVN_SYNC_WAIT_TIMEOUT_EXPIRED;
            };
            target = vk_seq;
        } else if remaining_timeout_ns == 0 {
            let Some(vk_seq) = crate::ovk_vk::async_queue::lookup_dispatched_vk_seq(target_qseq) else {
                return NVN_SYNC_WAIT_TIMEOUT_EXPIRED;
            };
            target = vk_seq;
        } else {
            let qstart = arm_get_system_tick();
            let Some(vk_seq) = crate::ovk_vk::async_queue::wait_dispatched(target_qseq, remaining_timeout_ns) else {
                return NVN_SYNC_WAIT_TIMEOUT_EXPIRED;
            };
            target = vk_seq;
            if timeout_ns < 2_000_000_000 {
                let freq = arm_get_system_tick_freq().max(1);
                let now = arm_get_system_tick();
                if now > qstart {
                    let elapsed_ns = ((now - qstart) as u128 * 1_000_000_000 / freq as u128) as u64;
                    remaining_timeout_ns = remaining_timeout_ns.saturating_sub(elapsed_ns);
                }
            }
        }
    }
    if timeout_ns == 0 {
        return if crate::ovk_vk::core::poll_seq_nonblocking(target) {
            NVN_SYNC_WAIT_ALREADY_SIGNALED
        } else {
            NVN_SYNC_WAIT_TIMEOUT_EXPIRED
        };
    }
    if remaining_timeout_ns == 0 {
        return if crate::ovk_vk::core::poll_seq_nonblocking(target) {
            NVN_SYNC_WAIT_CONDITION_SATISFIED
        } else {
            NVN_SYNC_WAIT_TIMEOUT_EXPIRED
        };
    }
    crate::ovk_vk::core::wait_for_seq_with_timeout(target, remaining_timeout_ns)
}

unsafe extern "C" fn ovk_nvnEventBuilderSetDefaults(b: *mut c_void) {
    if !b.is_null() {
        core::ptr::write_bytes(b, 0, 16);
    }
}
unsafe extern "C" fn ovk_nvnEventBuilderSetStorage(b: *mut NvnEventShadow, pool: u64, off: i64) {
    if !b.is_null() {
        (*b).pool = pool;
        (*b).off = off;
    }
}
unsafe extern "C" fn ovk_nvnEventBuilderGetStorage(b: *const NvnEventShadow, out_pool: *mut u64, out_off: *mut i64) {
    if !b.is_null() {
        if !out_pool.is_null() {
            *out_pool = (*b).pool;
        }
        if !out_off.is_null() {
            *out_off = (*b).off;
        }
    }
}
unsafe extern "C" fn ovk_nvnEventBuilderGetMemoryPool(b: *const NvnEventShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).pool
    }
}
unsafe extern "C" fn ovk_nvnEventBuilderGetMemoryOffset(b: *const NvnEventShadow) -> i64 {
    if b.is_null() {
        0
    } else {
        (*b).off
    }
}
unsafe extern "C" fn ovk_nvnEventInit(e: *mut NvnEventShadow, b: *const NvnEventShadow) -> i32 {
    if e.is_null() || b.is_null() {
        return 0;
    }
    // The builder is smaller than the event: take its two fields, not the whole struct.
    let (pool, off) = ((*b).pool, (*b).off);
    let mut ev = NvnEventShadow { pool, off, ..NvnEventShadow::default() };
    let p = ovk_find_pool(pool as usize as *const c_void);
    if !p.is_null() && !(*p).cpu.is_null() && off >= 0 && (off as usize).saturating_add(4) <= (*p).size {
        ev.cpu = (*p).cpu.add(off as usize) as u64;
        ev.gpu = (*p).gpu_base.wrapping_add(off as u64);
        ev.next = core::ptr::read_volatile(ev.cpu as *const u32);
    }
    *e = ev;
    1
}
unsafe extern "C" fn ovk_nvnEventFinalize(_e: *mut c_void) {}
unsafe extern "C" fn ovk_nvnEventGetValue(e: *const NvnEventShadow) -> u32 {
    if e.is_null() {
        0
    } else {
        // Polling an event must stay non-blocking so the game thread does not serialize on `work_lock()`
        // held by the async queue worker.
        crate::ovk_vk::core::try_poll_completed_reports();
        event_value(e)
    }
}
unsafe extern "C" fn ovk_nvnEventSignal(e: *mut NvnEventShadow, mode: i32, val: u32) {
    if e.is_null() {
        return;
    }
    let new = event_signalled(mode, event_value(e), val);
    if (*e).cpu != 0 {
        core::ptr::write_volatile((*e).cpu as *mut u32, new);
    } else {
        (*e).val = new;
    }
    (*e).next = new;
}
unsafe extern "C" fn ovk_nvnEventGetMemoryPool(e: *const NvnEventShadow) -> u64 {
    if e.is_null() {
        0
    } else {
        (*e).pool
    }
}
unsafe extern "C" fn ovk_nvnEventGetMemoryOffset(e: *const NvnEventShadow) -> i64 {
    if e.is_null() {
        0
    } else {
        (*e).off
    }
}

pub fn register_device_procs(table: &mut alloc::collections::BTreeMap<&'static str, usize>) {
    let entries: &[(&'static str, usize)] = &[
        ("nvnDeviceGetProcAddress", kanso_ouncevk_get_proc_address as *const () as usize),
        ("nvnDeviceBuilderSetDefaults", ovk_nvnDeviceBuilderSetDefaults as *const () as usize),
        ("nvnDeviceBuilderSetFlags", ovk_nvnDeviceBuilderSetFlags as *const () as usize),
        ("nvnDeviceBuilderGetFlags", ovk_nvnDeviceBuilderGetFlags as *const () as usize),
        ("nvnDeviceInitialize", ovk_nvnDeviceInitialize as *const () as usize),
        ("nvnDeviceFinalize", ovk_nvnDeviceFinalize as *const () as usize),
        ("nvnDeviceFinalizeCommandHandle", ovk_nvnDeviceFinalizeCommandHandle as *const () as usize),
        ("nvnDeviceGetInteger", kanso_nvn_device_get_integer as *const () as usize),
        ("nvnDeviceGetCurrentTimestampInNanoseconds", ovk_nvnDeviceGetTimestamp as *const () as usize),
        ("nvnDeviceGetTimestampInNanoseconds", ovk_nvnDeviceGetTimestamp as *const () as usize),
        ("nvnDeviceGetTextureHandle", ovk_nvnDeviceGetTexHandle as *const () as usize),
        ("nvnDeviceGetTexelFetchHandle", ovk_nvnDeviceGetTexHandle as *const () as usize),
        ("nvnDeviceGetImageHandle", ovk_nvnDeviceGetTexHandle as *const () as usize),
        ("nvnDeviceGetSeparateTextureHandle", ovk_nvnDeviceGetSepTexHandle as *const () as usize),
        ("nvnDeviceGetSeparateSamplerHandle", ovk_nvnDeviceGetSepSampHandle as *const () as usize),
        ("nvnDeviceSetWindowOriginMode", ovk_nvnDeviceSetWindowOriginMode as *const () as usize),
        ("nvnDeviceGetWindowOriginMode", ovk_nvnDeviceGetWindowOriginMode as *const () as usize),
        ("nvnDeviceSetDepthMode", ovk_nvnDeviceSetDepthMode as *const () as usize),
        ("nvnDeviceGetDepthMode", ovk_nvnDeviceGetDepthMode as *const () as usize),
        ("nvnDeviceRegisterFastClearColor", ovk_nvnDeviceRegisterFastClearColor as *const () as usize),
        ("nvnDeviceRegisterFastClearColori", ovk_nvnDeviceRegisterFastClearColori as *const () as usize),
        ("nvnDeviceRegisterFastClearColorui", ovk_nvnDeviceRegisterFastClearColorui as *const () as usize),
        ("nvnDeviceRegisterFastClearDepth", ovk_nvnDeviceRegisterFastClearDepth as *const () as usize),
        ("nvnDeviceInstallDebugCallback", ovk_nvnDeviceNoop as *const () as usize),
        ("nvnMemoryPoolBuilderSetDefaults", ovk_nvnPoolBuilderSetDefaults as *const () as usize),
        ("nvnMemoryPoolBuilderSetDevice", ovk_nvnPoolBuilderSetDevice as *const () as usize),
        ("nvnMemoryPoolBuilderSetStorage", ovk_nvnPoolBuilderSetStorage as *const () as usize),
        ("nvnMemoryPoolBuilderSetFlags", ovk_nvnPoolBuilderSetFlags as *const () as usize),
        ("nvnMemoryPoolBuilderGetDevice", ovk_nvnPoolBuilderGetDevice as *const () as usize),
        ("nvnMemoryPoolBuilderGetMemory", ovk_nvnPoolBuilderGetMemory as *const () as usize),
        ("nvnMemoryPoolBuilderGetSize", ovk_nvnPoolBuilderGetSize as *const () as usize),
        ("nvnMemoryPoolBuilderGetFlags", ovk_nvnPoolBuilderGetFlags as *const () as usize),
        ("nvnMemoryPoolInitialize", ovk_nvnPoolInitialize as *const () as usize),
        ("nvnMemoryPoolFinalize", ovk_nvnPoolFinalize as *const () as usize),
        ("nvnMemoryPoolMap", ovk_nvnPoolMap as *const () as usize),
        ("nvnMemoryPoolFlushMappedRange", ovk_nvnPoolFlush as *const () as usize),
        ("nvnMemoryPoolInvalidateMappedRange", ovk_nvnPoolInvalidate as *const () as usize),
        ("nvnMemoryPoolGetBufferAddress", ovk_nvnPoolGetBufferAddr as *const () as usize),
        ("nvnMemoryPoolMapVirtual", ovk_nvnPoolMapVirtual as *const () as usize),
        ("nvnMemoryPoolGetSize", ovk_nvnPoolGetSize as *const () as usize),
        ("nvnMemoryPoolGetFlags", ovk_nvnPoolGetFlags as *const () as usize),
        ("nvnBufferBuilderSetDefaults", ovk_nvnBufBuilderSetDefaults as *const () as usize),
        ("nvnBufferBuilderSetDevice", ovk_nvnBufBuilderSetDevice as *const () as usize),
        ("nvnBufferBuilderSetStorage", ovk_nvnBufBuilderSetStorage as *const () as usize),
        ("nvnBufferBuilderGetDevice", ovk_nvnBufBuilderGetDevice as *const () as usize),
        ("nvnBufferBuilderGetMemoryPool", ovk_nvnBufBuilderGetPool as *const () as usize),
        ("nvnBufferBuilderGetMemoryOffset", ovk_nvnBufBuilderGetOff as *const () as usize),
        ("nvnBufferBuilderGetSize", ovk_nvnBufBuilderGetSize as *const () as usize),
        ("nvnBufferInitialize", ovk_nvnBufInitialize as *const () as usize),
        ("nvnBufferFinalize", ovk_nvnBufFinalize as *const () as usize),
        ("nvnBufferMap", ovk_nvnBufMap as *const () as usize),
        ("nvnBufferGetAddress", ovk_nvnBufGetAddr as *const () as usize),
        ("nvnBufferGetSize", ovk_nvnBufGetSize as *const () as usize),
        ("nvnBufferGetMemoryPool", ovk_nvnBufGetPool as *const () as usize),
        ("nvnBufferGetMemoryOffset", ovk_nvnBufGetOff as *const () as usize),
        ("nvnBufferFlushMappedRange", ovk_nvnBufFlush as *const () as usize),
        ("nvnBufferInvalidateMappedRange", ovk_nvnBufInvalidate as *const () as usize),
        ("nvnWindowBuilderSetDefaults", ovk_nvnWinBuilderSetDefaults as *const () as usize),
        ("nvnWindowBuilderSetDevice", ovk_nvnWinBuilderSetDevice as *const () as usize),
        ("nvnWindowBuilderSetNativeWindow", ovk_nvnWinBuilderSetNativeWindow as *const () as usize),
        ("nvnWindowBuilderSetTextures", ovk_nvnWinBuilderSetTextures as *const () as usize),
        ("nvnWindowBuilderSetNumActiveTextures", ovk_nvnWinBuilderSetNumActiveTextures as *const () as usize),
        ("nvnWindowBuilderSetPresentInterval", ovk_nvnWinBuilderSetInterval as *const () as usize),
        ("nvnWindowBuilderGetDevice", ovk_nvnWinBuilderGetDevice as *const () as usize),
        ("nvnWindowBuilderGetNativeWindow", ovk_nvnWinBuilderGetNativeWindow as *const () as usize),
        ("nvnWindowBuilderGetNumTextures", ovk_nvnWinBuilderGetNumTextures as *const () as usize),
        ("nvnWindowBuilderGetNumActiveTextures", ovk_nvnWinBuilderGetNumActiveTextures as *const () as usize),
        ("nvnWindowBuilderGetTexture", ovk_nvnWinBuilderGetTexture as *const () as usize),
        ("nvnWindowBuilderGetPresentInterval", ovk_nvnWinBuilderGetInterval as *const () as usize),
        ("nvnWindowInitialize", ovk_nvnWinInitialize as *const () as usize),
        ("nvnWindowFinalize", ovk_nvnWinFinalize as *const () as usize),
        ("nvnWindowAcquireTexture", ovk_nvnWinAcquireTexture as *const () as usize),
        ("nvnWindowGetNativeWindow", ovk_nvnWinGetNativeWindow as *const () as usize),
        ("nvnWindowGetNumTextures", ovk_nvnWinGetNumTextures as *const () as usize),
        ("nvnWindowSetNumActiveTextures", ovk_nvnWinSetNumActiveTextures as *const () as usize),
        ("nvnWindowGetNumActiveTextures", ovk_nvnWinGetNumActiveTextures as *const () as usize),
        ("nvnWindowSetPresentInterval", ovk_nvnWinSetInterval as *const () as usize),
        ("nvnWindowGetPresentInterval", ovk_nvnWinGetInterval as *const () as usize),
        ("nvnWindowSetCrop", ovk_nvnWinSetCrop as *const () as usize),
        ("nvnWindowGetCrop", ovk_nvnWinGetCrop as *const () as usize),
        ("nvnQueueBuilderSetDefaults", ovk_nvnQueueBuilderSetDefaults as *const () as usize),
        ("nvnQueueBuilderSetDevice", ovk_nvnQueueBuilderSetDevice as *const () as usize),
        ("nvnQueueBuilderSetQueueMemory", ovk_nvnQueueBuilderSetQueueMemory as *const () as usize),
        ("nvnQueueBuilderSetCommandMemorySize", ovk_nvnQueueBuilderSetCmdMem as *const () as usize),
        ("nvnQueueBuilderSetControlMemorySize", ovk_nvnQueueBuilderSetCtrlMem as *const () as usize),
        ("nvnQueueBuilderSetComputeMemorySize", ovk_nvnQueueBuilderSetCompMem as *const () as usize),
        ("nvnQueueBuilderGetDevice", ovk_nvnQueueBuilderGetDevice as *const () as usize),
        ("nvnQueueBuilderGetMemory", ovk_nvnQueueBuilderGetMemory as *const () as usize),
        ("nvnQueueBuilderGetQueueMemorySize", ovk_nvnQueueBuilderGetQueueMemorySize as *const () as usize),
        ("nvnQueueBuilderGetMemorySize", ovk_nvnQueueBuilderGetQueueMemorySize as *const () as usize),
        ("nvnQueueBuilderGetCommandMemorySize", ovk_nvnQueueBuilderGetCommandMemorySize as *const () as usize),
        ("nvnQueueBuilderGetControlMemorySize", ovk_nvnQueueBuilderGetControlMemorySize as *const () as usize),
        ("nvnQueueBuilderGetComputeMemorySize", ovk_nvnQueueBuilderGetComputeMemorySize as *const () as usize),
        ("nvnQueueInitialize", ovk_nvnQueueInit as *const () as usize),
        ("nvnQueueBuilderSetFlags", ovk_nvnQueueBuilderNoopI as *const () as usize),
        ("nvnQueueBuilderSetQueuePriority", ovk_nvnQueueBuilderNoopI as *const () as usize),
        ("nvnQueueBuilderSetCommandFlushThreshold", ovk_nvnQueueBuilderNoopZ as *const () as usize),
        ("nvnQueueAcquireTexture", ovk_nvnQueueAcquireTexture as *const () as usize),
        ("nvnQueueGetTotalCommandMemoryUsed", ovk_nvnQueueGetMemUsed as *const () as usize),
        ("nvnQueueGetTotalControlMemoryUsed", ovk_nvnQueueGetMemUsed as *const () as usize),
        ("nvnQueueGetTotalComputeMemoryUsed", ovk_nvnQueueGetMemUsed as *const () as usize),
        ("nvnQueueResetMemoryUsageCounts", ovk_nvnQueueNoop as *const () as usize),
        ("nvnQueueFinalize", ovk_nvnQueueNoop as *const () as usize),
        ("nvnQueueSubmitCommands", ovk_nvnQueueSubmitCommands as *const () as usize),
        ("nvnQueueFlush", ovk_nvnQueueFlush as *const () as usize),
        ("nvnQueueFinish", ovk_nvnQueueFinish as *const () as usize),
        ("nvnQueuePresentTexture", ovk_nvnQueuePresentTexture as *const () as usize),
        ("nvnQueueFenceSync", ovk_nvnQueueFenceSync as *const () as usize),
        ("nvnQueueWaitSync", ovk_nvnQueueWaitSync as *const () as usize),
        ("nvnQueueGetError", ovk_nvnQueueGetError as *const () as usize),
        ("nvnSyncInitialize", ovk_nvnSyncInit as *const () as usize),
        ("nvnSyncFinalize", ovk_nvnSyncFinalize as *const () as usize),
        ("nvnSyncWait", ovk_nvnSyncWait as *const () as usize),
        ("nvnEventBuilderSetDefaults", ovk_nvnEventBuilderSetDefaults as *const () as usize),
        ("nvnEventBuilderSetStorage", ovk_nvnEventBuilderSetStorage as *const () as usize),
        ("nvnEventBuilderGetStorage", ovk_nvnEventBuilderGetStorage as *const () as usize),
        ("nvnEventBuilderGetMemoryPool", ovk_nvnEventBuilderGetMemoryPool as *const () as usize),
        ("nvnEventBuilderGetMemoryOffset", ovk_nvnEventBuilderGetMemoryOffset as *const () as usize),
        ("nvnEventInitialize", ovk_nvnEventInit as *const () as usize),
        ("nvnEventFinalize", ovk_nvnEventFinalize as *const () as usize),
        ("nvnEventGetMemoryPool", ovk_nvnEventGetMemoryPool as *const () as usize),
        ("nvnEventGetMemoryOffset", ovk_nvnEventGetMemoryOffset as *const () as usize),
        ("nvnEventGetValue", ovk_nvnEventGetValue as *const () as usize),
        ("nvnEventSignal", ovk_nvnEventSignal as *const () as usize),
    ];
    for &(name, addr) in entries {
        table.insert(name, addr);
    }
    let _ = (
        ovk_find_tex_pool as *const () as usize,
        ovk_find_samp_pool as *const () as usize,
        register_table as *const () as usize,
        OvkCmd::DispatchCompute { gx: 0, gy: 0, gz: 0 },
        OvkProcEntry { name: core::ptr::null(), fn_ptr: null_mut() },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_fast_clear_helpers_return_true() {
        let rgba = [0.0f32; 4];
        let irgba = [0i32; 4];
        let urgba = [0u32; 4];
        unsafe {
            assert_eq!(ovk_nvnDeviceRegisterFastClearColor(null_mut(), rgba.as_ptr(), 0x25), 1);
            assert_eq!(ovk_nvnDeviceRegisterFastClearColori(null_mut(), irgba.as_ptr(), 0x25), 1);
            assert_eq!(ovk_nvnDeviceRegisterFastClearColorui(null_mut(), urgba.as_ptr(), 0x25), 1);
            assert_eq!(ovk_nvnDeviceRegisterFastClearDepth(null_mut(), 1.0), 1);
        }
    }

    #[test]
    fn inline_nvn_buffer_is_48_bytes_and_preserves_builder_device() {
        assert_eq!(core::mem::size_of::<NvnBufferInline>(), 48);
        let mut builder = NvnBufBuilderShadow::default();
        let mut pool_obj = [0u8; 64];
        let mut pool_mem = [0u8; 4096];
        let mut pb = NvnPoolBuilderShadow::default();
        unsafe {
            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetDevice(&mut pb, 0x1122);
            ovk_nvnPoolBuilderSetStorage(&mut pb, pool_mem.as_mut_ptr(), pool_mem.len());
            assert_eq!(ovk_nvnPoolInitialize(pool_obj.as_mut_ptr() as *mut c_void, &pb), 1);
            let pool_gpu = ovk_nvnPoolGetBufferAddr(pool_obj.as_ptr() as *const c_void);
            assert_ne!(pool_gpu, 0);

            ovk_nvnBufBuilderSetDevice(&mut builder, 0x9988);
            ovk_nvnBufBuilderSetStorage(&mut builder, pool_obj.as_ptr() as u64, 0x400, 0x200);
            ovk_nvnBufBuilderSetDefaults(&mut builder);
            // SetDefaults must preserve builder.device
            assert_eq!(ovk_nvnBufBuilderGetDevice(&builder), 0x9988);
            assert_eq!(ovk_nvnBufBuilderGetPool(&builder), 0);
            assert_eq!(ovk_nvnBufBuilderGetSize(&builder), 0);

            ovk_nvnBufBuilderSetStorage(&mut builder, pool_obj.as_ptr() as u64, 0x180, 0x100);
            let mut inline_buf = NvnBufferInline::default();
            assert_eq!(ovk_nvnBufInitialize(&mut inline_buf, &builder), 1);
            assert_eq!(ovk_nvnBufGetAddr(&inline_buf), pool_gpu + 0x180);
            assert_eq!(ovk_nvnBufGetOff(&inline_buf), 0x180);
            assert_eq!(ovk_nvnBufGetSize(&inline_buf), 0x100);
            assert_eq!(ovk_nvnBufGetPool(&inline_buf), pool_obj.as_ptr() as u64);

            ovk_nvnBufFinalize(&mut inline_buf);
            ovk_nvnPoolFinalize(pool_obj.as_mut_ptr() as *mut c_void);
            assert!(ovk_find_pool(pool_obj.as_ptr() as *const c_void).is_null());
        }
    }

    #[test]
    fn pool_initialize_advances_atomic_gpu_base_and_sep_samp_handle_roundtrips() {
        let mut p1_obj = [0u8; 64];
        let mut p2_obj = [0u8; 64];
        let mut mem1 = [0u8; 4096];
        let mut mem2 = [0u8; 8192];
        let mut pb = NvnPoolBuilderShadow::default();
        unsafe {
            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetStorage(&mut pb, mem1.as_mut_ptr(), mem1.len());
            assert_eq!(ovk_nvnPoolInitialize(p1_obj.as_mut_ptr() as *mut c_void, &pb), 1);
            let a1 = ovk_nvnPoolGetBufferAddr(p1_obj.as_ptr() as *const c_void);

            ovk_nvnPoolBuilderSetStorage(&mut pb, mem2.as_mut_ptr(), mem2.len());
            assert_eq!(ovk_nvnPoolInitialize(p2_obj.as_mut_ptr() as *mut c_void, &pb), 1);
            let a2 = ovk_nvnPoolGetBufferAddr(p2_obj.as_ptr() as *const c_void);
            assert!(a2 >= a1 + 0x1000);

            ovk_nvnPoolFinalize(p1_obj.as_mut_ptr() as *mut c_void);
            ovk_nvnPoolFinalize(p2_obj.as_mut_ptr() as *mut c_void);

            assert_eq!(ovk_nvnDeviceGetSepSampHandle(null_mut(), 3), 3u64 << 20);
            assert_eq!(ovk_nvnDeviceGetSepSampHandle(null_mut(), 0xFFF), 0xFFFu64 << 20);
        }
    }

    #[test]
    fn window_builder_fits_64b_abi_and_roundtrips_textures() {
        assert!(core::mem::size_of::<NvnWinBuilderShadow>() <= 64);
        assert!(core::mem::size_of::<NvnPoolBuilderShadow>() <= 64);
        assert!(core::mem::size_of::<NvnQueueBuilderShadow>() <= 64);
        let mut b = NvnWinBuilderShadow::default();
        let texs = [0x1111u64, 0x2222, 0x3333];
        unsafe {
            ovk_nvnWinBuilderSetDevice(&mut b, 0xDEAD);
            ovk_nvnWinBuilderSetDefaults(&mut b);
            assert_eq!(ovk_nvnWinBuilderGetDevice(&b), 0xDEAD);
            ovk_nvnWinBuilderSetTextures(&mut b, 3, texs.as_ptr());
            assert_eq!(ovk_nvnWinBuilderGetNumTextures(&b), 3);
            assert_eq!(ovk_nvnWinBuilderGetNumActiveTextures(&b), 3);
            assert_eq!(b.textures[..3], texs);
            assert_eq!(ovk_nvnWinBuilderGetTexture(&b, 1) as usize, 0x2222);
            assert!(ovk_nvnWinBuilderGetTexture(&b, 3).is_null());
            assert!(ovk_nvnWinBuilderGetTexture(&b, -1).is_null());

            ovk_nvnWinBuilderSetNumActiveTextures(&mut b, 2);
            assert_eq!(ovk_nvnWinBuilderGetNumActiveTextures(&b), 2);
            ovk_nvnWinBuilderSetNumActiveTextures(&mut b, 8);
            assert_eq!(ovk_nvnWinBuilderGetNumActiveTextures(&b), 3);
        }
    }

    #[test]
    fn device_builder_flags_and_event_getters_roundtrip() {
        let mut db = [0u8; 64];
        unsafe {
            ovk_nvnDeviceBuilderSetDefaults(db.as_mut_ptr().cast());
            assert_eq!(ovk_nvnDeviceBuilderGetFlags(db.as_ptr().cast()), 0);
            ovk_nvnDeviceBuilderSetFlags(db.as_mut_ptr().cast(), 0x15);
            assert_eq!(ovk_nvnDeviceBuilderGetFlags(db.as_ptr().cast()), 0x15);
            ovk_nvnDeviceBuilderSetDefaults(db.as_mut_ptr().cast());
            assert_eq!(ovk_nvnDeviceBuilderGetFlags(db.as_ptr().cast()), 0);
        }

        let mut eb = NvnEventShadow::default();
        let mut ev = NvnEventShadow::default();
        unsafe {
            ovk_nvnEventBuilderSetStorage(&mut eb, 0xCAFE_BABE, 0x40);
            let mut out_pool = 0u64;
            let mut out_off = 0i64;
            ovk_nvnEventBuilderGetStorage(&eb, &mut out_pool, &mut out_off);
            assert_eq!((out_pool, out_off), (0xCAFE_BABE, 0x40));
            assert_eq!(ovk_nvnEventBuilderGetMemoryPool(&eb), 0xCAFE_BABE);
            assert_eq!(ovk_nvnEventBuilderGetMemoryOffset(&eb), 0x40);
            assert_eq!(ovk_nvnEventInit(&mut ev, &eb), 1);
            assert_eq!(ovk_nvnEventGetMemoryPool(&ev), 0xCAFE_BABE);
            assert_eq!(ovk_nvnEventGetMemoryOffset(&ev), 0x40);
        }

        let mut table = alloc::collections::BTreeMap::new();
        register_device_procs(&mut table);
        for name in [
            "nvnDeviceBuilderGetFlags",
            "nvnWindowBuilderSetNumActiveTextures",
            "nvnWindowBuilderGetNumActiveTextures",
            "nvnWindowBuilderGetTexture",
            "nvnWindowSetNumActiveTextures",
            "nvnWindowGetNumActiveTextures",
            "nvnEventBuilderGetStorage",
            "nvnEventBuilderGetMemoryPool",
            "nvnEventBuilderGetMemoryOffset",
            "nvnEventGetMemoryPool",
            "nvnEventGetMemoryOffset",
        ] {
            assert_ne!(table.get(name).copied().unwrap_or(0), 0, "missing proc {name}");
        }
    }

    #[test]
    fn sync_wait_abi_and_queue_flush_finish_registration() {
        let mut sync = NvnSyncInline { magic: 0, _pad: 0, seq: 0 };
        unsafe {
            assert_eq!(ovk_nvnSyncWait(null_mut(), 0), NVN_SYNC_WAIT_ALREADY_SIGNALED);
            assert_eq!(ovk_nvnSyncInit(&mut sync, null_mut()), 1);
            assert_eq!(ovk_nvnSyncWait(&sync, 0), NVN_SYNC_WAIT_ALREADY_SIGNALED);
            assert_eq!(ovk_nvnSyncWait(&sync, 1_000_000), NVN_SYNC_WAIT_CONDITION_SATISFIED);

            sync_mark_pending(&mut sync);
            assert_eq!(ovk_nvnSyncWait(&sync, 0), NVN_SYNC_WAIT_TIMEOUT_EXPIRED);
            sync_bind_seq((&mut sync as *mut NvnSyncInline) as usize as u64, 0);
            assert_eq!(ovk_nvnSyncWait(&sync, 0), NVN_SYNC_WAIT_ALREADY_SIGNALED);
        }

        let mut table = alloc::collections::BTreeMap::new();
        register_device_procs(&mut table);
        let noop_addr = ovk_nvnQueueNoop as *const () as usize;
        assert_ne!(table.get("nvnQueueFlush").copied().unwrap_or(0), 0);
        assert_ne!(table.get("nvnQueueFlush").copied().unwrap_or(0), noop_addr);
        assert_ne!(table.get("nvnQueueFinish").copied().unwrap_or(0), 0);
        assert_ne!(table.get("nvnQueueFinish").copied().unwrap_or(0), noop_addr);
    }

    #[test]
    fn a_gpu_uncached_pool_with_storage_is_not_virtual() {
        // Pokémon Brilliant Diamond makes a 16 MiB pool with CPU_CACHED | GPU_UNCACHED (flags 0x14) and ends
        // right after it (run 2026-12-09-bdsp10). 0x10 was taken for the virtual bit, so that pool had no
        // storage for the GPU side.
        let mut obj = [0u8; 64];
        let mut virt_obj = [0u8; 64];
        let mut mem = [0u8; 4096];
        let mut pb = NvnPoolBuilderShadow::default();
        unsafe {
            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetFlags(&mut pb, NVN_MEMORY_POOL_FLAGS_CPU_CACHED_GPU_UNCACHED);
            ovk_nvnPoolBuilderSetStorage(&mut pb, mem.as_mut_ptr(), mem.len());
            assert_eq!(ovk_nvnPoolInitialize(obj.as_mut_ptr() as *mut c_void, &pb), 1);
            let p = ovk_find_pool(obj.as_ptr() as *const c_void);
            assert!(!p.is_null());
            assert!(!(*p).is_virtual);
            assert_eq!((*p).cpu, mem.as_mut_ptr());

            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetFlags(&mut pb, NVN_MEMORY_POOL_FLAGS_VIRTUAL | 0x10);
            ovk_nvnPoolBuilderSetStorage(&mut pb, null_mut(), 0x1_0000);
            assert_eq!(ovk_nvnPoolInitialize(virt_obj.as_mut_ptr() as *mut c_void, &pb), 1);
            let vp = ovk_find_pool(virt_obj.as_ptr() as *const c_void);
            assert!(!vp.is_null());
            assert!((*vp).is_virtual);
            ovk_nvnPoolFinalize(obj.as_mut_ptr() as *mut c_void);
            ovk_nvnPoolFinalize(virt_obj.as_mut_ptr() as *mut c_void);
        }
    }

    #[test]
    fn vwatch_detects_cpu_write_after_virtual_map_without_flush() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut phys_obj = [0u8; 64];
        let mut virt_obj = [0u8; 64];
        let mut phys_mem = [0u8; 4096];
        let mut pb = NvnPoolBuilderShadow::default();
        unsafe {
            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetStorage(&mut pb, phys_mem.as_mut_ptr(), phys_mem.len());
            assert_eq!(ovk_nvnPoolInitialize(phys_obj.as_mut_ptr() as *mut c_void, &pb), 1);

            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetFlags(&mut pb, NVN_MEMORY_POOL_FLAGS_VIRTUAL);
            ovk_nvnPoolBuilderSetStorage(&mut pb, null_mut(), 0x1_0000);
            assert_eq!(ovk_nvnPoolInitialize(virt_obj.as_mut_ptr() as *mut c_void, &pb), 1);

            let vp = ovk_find_pool(virt_obj.as_ptr() as *const c_void);
            assert!(!vp.is_null());

            let tex_key = 0xDEAD_BEEF_1234u64;
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.textures.push(Box::new(crate::ovk_types::OunceTexture {
                    in_use: true,
                    key_obj: tex_key,
                    pool: vp,
                    pool_offset: 0,
                    target: 1,
                    width: 32,
                    height: 32,
                    depth: 1,
                    levels: 1,
                    format: 0x25,
                    content_dirty: false,
                    ..crate::ovk_types::OunceTexture::default()
                }));
            }

            let req = NvnMappingReq {
                phys_pool: phys_obj.as_ptr() as *const c_void,
                phys_off: 0,
                virt_off: 0,
                size: 0x1000,
                storage_class: 0,
                _pad: 0,
            };
            assert_eq!(ovk_nvnPoolMapVirtual(virt_obj.as_mut_ptr() as *mut c_void, 1, &req), 1);

            // Simulate host initial upload (zeros) clearing content_dirty.
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.textures.iter_mut().find(|t| t.key_obj == tex_key).unwrap().content_dirty = false;
            }

            // CPU fills newly mapped sparse page without calling FlushMappedRange.
            phys_mem.fill(0x5A);
            assert!(vwatch_step_now() >= 1);
            {
                let tbl = NVN_TABLES.lock();
                assert!(tbl.textures.iter().find(|t| t.key_obj == tex_key).unwrap().content_dirty);
            }

            // Second step with unchanged memory does not re-dirty.
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.textures.iter_mut().find(|t| t.key_obj == tex_key).unwrap().content_dirty = false;
            }
            let _ = vwatch_step_now();
            {
                let mut tbl = NVN_TABLES.lock();
                let t = tbl.textures.iter().find(|t| t.key_obj == tex_key).unwrap();
                assert!(!t.content_dirty);
                tbl.textures.retain(|t| t.key_obj != tex_key);
            }

            ovk_nvnPoolFinalize(virt_obj.as_mut_ptr() as *mut c_void);
            ovk_nvnPoolFinalize(phys_obj.as_mut_ptr() as *mut c_void);
        }
    }

    #[test]
    fn window_finalize_clears_swapchain_target_zeros_win_obj_and_resets_window() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut win_obj = [0xAAu8; 64];
        let win = win_obj.as_mut_ptr() as *mut c_void;
        let tex0_obj = [0u64; 2];
        let tex1_obj = [0u64; 2];
        let tex0_key = tex0_obj.as_ptr() as usize as u64;
        let tex1_key = tex1_obj.as_ptr() as usize as u64;
        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.textures.push(Box::new(crate::ovk_types::OunceTexture {
                    in_use: true,
                    key_obj: tex0_key,
                    width: 1280,
                    height: 720,
                    ..crate::ovk_types::OunceTexture::default()
                }));
                tbl.textures.push(Box::new(crate::ovk_types::OunceTexture {
                    in_use: true,
                    key_obj: tex1_key,
                    width: 1280,
                    height: 720,
                    ..crate::ovk_types::OunceTexture::default()
                }));
            }

            let mut wb = NvnWinBuilderShadow::default();
            ovk_nvnWinBuilderSetDefaults(&mut wb);
            let texs = [tex0_key, tex1_key];
            ovk_nvnWinBuilderSetTextures(&mut wb, 2, texs.as_ptr());
            assert_eq!(ovk_nvnWinInitialize(win, &wb), 1);

            let t0 = ovk_find_texture(tex0_key as usize as *const c_void);
            let t1 = ovk_find_texture(tex1_key as usize as *const c_void);
            assert!((*t0).is_swapchain_target);
            assert!((*t1).is_swapchain_target);
            assert_eq!(ovk_nvnWinGetNumTextures(win), 2);
            assert_eq!(ovk_nvnWinGetNumActiveTextures(win), 2);

            ovk_nvnWinSetNumActiveTextures(win, 1);
            assert_eq!(ovk_nvnWinGetNumActiveTextures(win), 1);
            let mut acq_idx = -1;
            assert_eq!(ovk_nvnWinAcquireTexture(win, null_mut(), &mut acq_idx), 0);
            assert_eq!(acq_idx, 0);
            assert_eq!(ovk_nvnWinAcquireTexture(win, null_mut(), &mut acq_idx), 0);
            assert_eq!(acq_idx, 0);

            ovk_nvnWinFinalize(win);

            assert_eq!(&win_obj[..16], &[0u8; 16]);
            assert!(!(*t0).is_swapchain_target);
            assert!(!(*t1).is_swapchain_target);
            assert!(ovk_find_window(win).is_null());
            assert_eq!(ovk_nvnWinGetNumTextures(win), 0);

            NVN_TABLES.lock().textures.retain(|t| t.key_obj != tex0_key && t.key_obj != tex1_key);
        }
    }

    #[test]
    fn pool_and_buffer_flushes_invalidate_gpu_written_ssbos_but_buffer_invalidate_does_not() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut pool_mem = [0u8; 8192];
        let mut pool_obj = [0u8; 64];
        let mut buf_obj = NvnBufferInline::default();
        let mut pb = NvnPoolBuilderShadow::default();
        let mut bb = NvnBufBuilderShadow::default();
        unsafe {
            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetStorage(&mut pb, pool_mem.as_mut_ptr(), pool_mem.len());
            assert_eq!(ovk_nvnPoolInitialize(pool_obj.as_mut_ptr() as *mut c_void, &pb), 1);
            let gpu_base = ovk_nvnPoolGetBufferAddr(pool_obj.as_ptr() as *const c_void);
            assert_ne!(gpu_base, 0);

            ovk_nvnBufBuilderSetDefaults(&mut bb);
            ovk_nvnBufBuilderSetStorage(&mut bb, pool_obj.as_ptr() as u64, 0, pool_mem.len());
            assert_eq!(ovk_nvnBufInitialize(&mut buf_obj, &bb), 1);

            let record = |addr: u64, len: u64| {
                let mut vk = OVK_VK.lock();
                crate::ovk_vk::shader_writes::record_gpu_written(
                    &mut vk.gpu_written_ssbos,
                    crate::ovk_vk::shader_writes::GpuWrittenRange::without_cpu(addr, len),
                );
                crate::ovk_vk::draw::sync_gpu_written_meta(&vk.gpu_written_ssbos);
            };
            let is_live =
                |addr: u64, len: u64| OVK_VK.lock().gpu_written_ssbos.iter().any(|r| r.overlaps_live(addr, len));

            // Buffer invalidate (readback prep) must keep GPU-written tracking intact.
            record(gpu_base, 4096);
            ovk_nvnBufInvalidate(&buf_obj, 0, 4096);
            assert!(is_live(gpu_base, 4096));

            // Mapped->CPU sync must land GPU-written bytes on PendingBufferReadback and BufInvalidate without evicting tracking.
            let mut mapped_mem = [0u8; 8192];
            mapped_mem[0..8].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
            mapped_mem[4096..4104].copy_from_slice(&0xAABB_CCDD_EEFF_0011u64.to_le_bytes());
            let pool_ptr = crate::ovk_nvn::ovk_find_pool(pool_obj.as_ptr() as *const c_void);
            (*pool_ptr).mapped = mapped_mem.as_mut_ptr() as *mut c_void;
            crate::ovk_vk::core::land_pending_readbacks(&[crate::ovk_types::PendingBufferReadback {
                addr: gpu_base,
                size: 8,
            }]);
            assert_eq!(&pool_mem[0..8], &0x1122_3344_5566_7788u64.to_le_bytes());
            record(gpu_base + 4096, 8);
            ovk_nvnBufInvalidate(&buf_obj, 4096, 8);
            assert!(is_live(gpu_base + 4096, 8));
            assert_eq!(&pool_mem[4096..4104], &0xAABB_CCDD_EEFF_0011u64.to_le_bytes());
            (*pool_ptr).mapped = core::ptr::null_mut();

            // Buffer flush (CPU write) must invalidate the flushed range.
            ovk_nvnBufFlush(&buf_obj, 0, 4096);
            assert!(!is_live(gpu_base, 4096));

            // Pool flush must invalidate the flushed range.
            record(gpu_base + 4096, 4096);
            ovk_nvnPoolFlush(pool_obj.as_ptr() as *const c_void, 4096, 4096);
            assert!(!is_live(gpu_base + 4096, 4096));

            // Pool finalize must invalidate any remaining GPU-written range in the pool.
            record(gpu_base, 8192);
            ovk_nvnPoolFinalize(pool_obj.as_mut_ptr() as *mut c_void);
            assert!(!is_live(gpu_base, 8192));
        }
    }

    #[test]
    fn vwatch_hash_bytes_large_buffer_detects_start_mid_end_and_zeros() {
        let mut buf = alloc::vec![0u8; 256 * 1024];
        unsafe {
            assert_eq!(vwatch_hash_bytes(buf.as_ptr(), buf.len()), None);
            for offset in [0usize, buf.len() / 2, buf.len() - 1] {
                buf[offset] = 0xAB;
                assert!(
                    vwatch_hash_bytes(buf.as_ptr(), buf.len()).is_some(),
                    "write at offset {offset} should be detected"
                );
                buf[offset] = 0;
            }
        }
    }

    #[test]
    fn vwatch_zero_entries_settle_after_zero_quiet_steps() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut phys_obj = [0u8; 64];
        let mut virt_obj = [0u8; 64];
        let mut phys_mem = [0u8; 4096];
        let mut pb = NvnPoolBuilderShadow::default();
        unsafe {
            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetStorage(&mut pb, phys_mem.as_mut_ptr(), phys_mem.len());
            assert_eq!(ovk_nvnPoolInitialize(phys_obj.as_mut_ptr() as *mut c_void, &pb), 1);

            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetFlags(&mut pb, NVN_MEMORY_POOL_FLAGS_VIRTUAL);
            ovk_nvnPoolBuilderSetStorage(&mut pb, null_mut(), 0x1_0000);
            assert_eq!(ovk_nvnPoolInitialize(virt_obj.as_mut_ptr() as *mut c_void, &pb), 1);

            let vp = ovk_find_pool(virt_obj.as_ptr() as *const c_void);
            assert!(!vp.is_null());

            let tex_key = 0xDEAD_BEEF_5678u64;
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.textures.push(Box::new(crate::ovk_types::OunceTexture {
                    in_use: true,
                    key_obj: tex_key,
                    pool: vp,
                    pool_offset: 0,
                    target: 1,
                    width: 32,
                    height: 32,
                    depth: 1,
                    levels: 1,
                    format: 0x25,
                    content_dirty: false,
                    ..crate::ovk_types::OunceTexture::default()
                }));
            }

            let req = NvnMappingReq {
                phys_pool: phys_obj.as_ptr() as *const c_void,
                phys_off: 0,
                virt_off: 0,
                size: 0x1000,
                storage_class: 0,
                _pad: 0,
            };
            assert_eq!(ovk_nvnPoolMapVirtual(virt_obj.as_mut_ptr() as *mut c_void, 1, &req), 1);
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.textures.iter_mut().find(|t| t.key_obj == tex_key).unwrap().content_dirty = false;
            }

            let vp_key = vp as usize;
            assert!(VWATCH.lock().iter().any(|w| w.virt_pool == vp_key));
            for _ in 0..(VWATCH_ZERO_QUIET_STEPS - 1) {
                let _ = vwatch_step_now();
                assert!(VWATCH.lock().iter().any(|w| w.virt_pool == vp_key));
            }
            let _ = vwatch_step_now();
            assert!(!VWATCH.lock().iter().any(|w| w.virt_pool == vp_key));

            NVN_TABLES.lock().textures.retain(|t| t.key_obj != tex_key);
            ovk_nvnPoolFinalize(virt_obj.as_mut_ptr() as *mut c_void);
            ovk_nvnPoolFinalize(phys_obj.as_mut_ptr() as *mut c_void);
        }
    }

    #[test]
    fn vwatch_release_phys_range_drops_overlapping_and_keeps_disjoint() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut watch = VWATCH.lock();
            watch.clear();
            watch.push(VWatchEntry {
                virt_pool: 0x100,
                virt_start: 0x1_0000,
                size: 0x1000,
                phys_cpu: 0x2000_0000,
                hash: None,
                quiet: 0,
                age: 0,
            });
            watch.push(VWatchEntry {
                virt_pool: 0x100,
                virt_start: 0x2_0000,
                size: 0x1000,
                phys_cpu: 0x3000_0000,
                hash: None,
                quiet: 0,
                age: 0,
            });
            VWATCH_LEN.store(watch.len(), Ordering::Relaxed);
        }
        vwatch_release_phys_range(0x1FFF_F800, 0x1000);
        {
            let mut watch = VWATCH.lock();
            assert_eq!(watch.len(), 1);
            assert_eq!(watch[0].phys_cpu, 0x3000_0000);
            assert_eq!(VWATCH_LEN.load(Ordering::Relaxed), 1);
            watch.clear();
            VWATCH_LEN.store(0, Ordering::Relaxed);
        }
    }

    #[test]
    fn flush_cpu_range_marks_overlapping_pool_pages_and_textures_dirty() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut pool_obj_a = [0u8; 64];
        let mut pool_obj_b = [0u8; 64];
        let mut mem_a = [0u8; 8192];
        let mut mem_b = [0u8; 4096];
        let mut pb = NvnPoolBuilderShadow::default();
        unsafe {
            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetStorage(&mut pb, mem_a.as_mut_ptr(), mem_a.len());
            assert_eq!(ovk_nvnPoolInitialize(pool_obj_a.as_mut_ptr() as *mut c_void, &pb), 1);

            ovk_nvnPoolBuilderSetDefaults(&mut pb);
            ovk_nvnPoolBuilderSetStorage(&mut pb, mem_b.as_mut_ptr(), mem_b.len());
            assert_eq!(ovk_nvnPoolInitialize(pool_obj_b.as_mut_ptr() as *mut c_void, &pb), 1);

            let pa = ovk_find_pool(pool_obj_a.as_ptr() as *const c_void);
            let pb_ptr = ovk_find_pool(pool_obj_b.as_ptr() as *const c_void);
            assert!(!pa.is_null() && !pb_ptr.is_null());

            let tex_a_key = 0xDEAD_F100_0001u64;
            let tex_b_key = 0xDEAD_F100_0002u64;
            {
                let mut tbl = NVN_TABLES.lock();
                (*pa).synced_pages = alloc::vec![0b11u64];
                (*pa).synced_pages_len.store(1, Ordering::Release);
                let tex_a_idx = tbl.textures.len() as u32;
                tbl.textures.push(Box::new(crate::ovk_types::OunceTexture {
                    in_use: true,
                    table_idx: tex_a_idx,
                    key_obj: tex_a_key,
                    pool: pa,
                    pool_offset: 0x1000,
                    target: 1,
                    width: 16,
                    height: 16,
                    depth: 1,
                    levels: 1,
                    format: 0x25,
                    content_dirty: false,
                    ..crate::ovk_types::OunceTexture::default()
                }));
                let tex_b_idx = tbl.textures.len() as u32;
                tbl.textures.push(Box::new(crate::ovk_types::OunceTexture {
                    in_use: true,
                    table_idx: tex_b_idx,
                    key_obj: tex_b_key,
                    pool: pb_ptr,
                    pool_offset: 0,
                    target: 1,
                    width: 16,
                    height: 16,
                    depth: 1,
                    levels: 1,
                    format: 0x25,
                    content_dirty: false,
                    ..crate::ovk_types::OunceTexture::default()
                }));
                crate::ovk_nvn::tex::pool_register_flushable_tex(&tbl.textures[tex_a_idx as usize]);
                crate::ovk_nvn::tex::pool_register_flushable_tex(&tbl.textures[tex_b_idx as usize]);
            }

            // Flush outside any pool CPU bounds must be a no-op with zero dirtying.
            let outside_cpu = [0u8; 64];
            flush_cpu_range(outside_cpu.as_ptr().cast(), outside_cpu.len());
            {
                let tbl = NVN_TABLES.lock();
                assert!(!tbl.textures.iter().find(|t| t.key_obj == tex_a_key).unwrap().content_dirty);
                assert!(!tbl.textures.iter().find(|t| t.key_obj == tex_b_key).unwrap().content_dirty);
            }

            // Flush only page 1 of mem_a; page 0 stays synced and mem_b stays clean.
            flush_cpu_range(mem_a.as_ptr().add(0x1000).cast(), 0x800);
            {
                let tbl = NVN_TABLES.lock();
                let pa_key = pool_obj_a.as_ptr() as usize as u64;
                let pa_slot = tbl.pools.iter().find(|p| p.in_use && p.key_obj == pa_key).unwrap();
                assert_eq!(pa_slot.synced_pages[0], 0b01u64);
                let ta = tbl.textures.iter().find(|t| t.key_obj == tex_a_key).unwrap();
                let tb = tbl.textures.iter().find(|t| t.key_obj == tex_b_key).unwrap();
                assert!(ta.content_dirty);
                assert!(!tb.content_dirty);
            }

            NVN_TABLES.lock().textures.retain(|t| t.key_obj != tex_a_key && t.key_obj != tex_b_key);
            ovk_nvnPoolFinalize(pool_obj_a.as_mut_ptr() as *mut c_void);
            ovk_nvnPoolFinalize(pool_obj_b.as_mut_ptr() as *mut c_void);
        }
    }

    #[test]
    fn invalidate_gpu_written_range_clears_entries_without_shim_lock() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let cpu = [0x42u8; 8192];
        {
            let mut vk = OVK_VK.lock();
            vk.gpu_written_ssbos.clear();
            crate::ovk_vk::shader_writes::record_gpu_written(
                &mut vk.gpu_written_ssbos,
                crate::ovk_vk::shader_writes::GpuWrittenRange::from_cpu_slice(0x9000_0000, &cpu),
            );
            crate::ovk_vk::draw::sync_gpu_written_meta(&vk.gpu_written_ssbos);
        }
        // Outside GPU_WRITTEN_MIN/MAX fast-reject preserves entry.
        invalidate_gpu_written_range(0x8000_0000, 4096);
        assert_eq!(crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire), 1);
        // Full invalidation drops entry and clears bounds/length without touching SHIM_LOCK.
        invalidate_gpu_written_range(0x9000_0000, 8192);
        assert_eq!(crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire), 0);
        assert_eq!(crate::ovk_vk::draw::GPU_WRITTEN_MIN.load(Ordering::Acquire), u64::MAX);
        assert_eq!(crate::ovk_vk::draw::GPU_WRITTEN_MAX.load(Ordering::Acquire), 0);
    }

    #[test]
    fn queue_flush_and_event_get_value_do_not_block_while_work_lock_held() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        struct WorkLockGuard;
        impl Drop for WorkLockGuard {
            fn drop(&mut self) {
                crate::ovk_vk::core::work_unlock();
            }
        }
        let mut word: u32 = 0x55AA_1234;
        let ev = NvnEventShadow { cpu: &mut word as *mut u32 as u64, ..NvnEventShadow::default() };
        crate::ovk_vk::core::work_lock();
        let val = {
            let _wl = WorkLockGuard;
            unsafe {
                ovk_nvnQueueFlush(null_mut());
                ovk_nvnEventGetValue(&ev)
            }
        };
        assert_eq!(val, 0x55AA_1234);
    }
}
