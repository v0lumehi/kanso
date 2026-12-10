#![allow(dead_code, non_snake_case)]

use alloc::vec;
use alloc::vec::Vec;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use kanso_vk::cmd_ir::{make_counter_report, OVK_FIF, OVK_UPLOAD_CAP};

use crate::ffi_switch::{arm_get_system_tick, svcSleepThread};
use crate::ovk_nvn::{ovk_cpu_ptr_range, NVN_TABLES, OVK_VK};
use crate::ovk_types::{OuncePool, OvkSubmitCtx, PendingCounterReport, OVK_MAX_SW_IMAGES};
use crate::ovk_vk::mem::{find_mem_type, find_mem_type_from_props};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked};
use crate::shims::diag::{clear_ovk_abort_ctx, set_ovk_abort_ctx};
use crate::vk_ffi::{
    vkAllocateCommandBuffers, vkAllocateMemory, vkBeginCommandBuffer, vkBindBufferMemory, vkBindImageMemory,
    vkCmdCopyBufferToImage, vkCmdPipelineBarrier, vkCreateBuffer, vkCreateBufferView, vkCreateDescriptorPool,
    vkCreateDescriptorSetLayout, vkCreateFence, vkCreateImage, vkCreateImageView, vkCreateSampler, vkDestroyBuffer,
    vkDestroyBufferView, vkDestroyDescriptorPool, vkDestroyDescriptorSetLayout, vkDestroyFence, vkDestroyImage,
    vkDestroyImageView, vkDestroySampler, vkDeviceWaitIdle, vkEndCommandBuffer, vkFreeMemory,
    vkGetBufferMemoryRequirements, vkGetFenceStatus, vkGetImageMemoryRequirements, vkGetPhysicalDeviceMemoryProperties,
    vkMapMemory, vkQueueSubmit, vkResetCommandBuffer, vkResetDescriptorPool, vkResetFences, vkUnmapMemory,
    vkWaitForFences, VkBuffer, VkBufferCreateInfo, VkBufferImageCopy, VkBufferView, VkBufferViewCreateInfo,
    VkCommandBuffer, VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkComponentMapping,
    VkDescriptorPoolCreateInfo, VkDescriptorPoolSize, VkDescriptorSetLayoutCreateInfo, VkDevice, VkDeviceMemory,
    VkDeviceSize, VkExtent3D, VkFenceCreateInfo, VkImage, VkImageAspectFlags, VkImageCreateInfo, VkImageLayout,
    VkImageMemoryBarrier, VkImageSubresourceLayers, VkImageSubresourceRange, VkImageViewCreateInfo,
    VkMemoryAllocateInfo, VkMemoryRequirements, VkOffset3D, VkPhysicalDeviceMemoryProperties, VkSamplerCreateInfo,
    VkSubmitInfo, VK_ACCESS_COLOR_ATTACHMENT_READ_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT, VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_MEMORY_READ_BIT, VK_ACCESS_MEMORY_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_SHADER_WRITE_BIT,
    VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFER_WRITE_BIT, VK_BUFFER_USAGE_INDEX_BUFFER_BIT,
    VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT, VK_BUFFER_USAGE_TRANSFER_DST_BIT,
    VK_BUFFER_USAGE_TRANSFER_SRC_BIT, VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT, VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT,
    VK_BUFFER_USAGE_VERTEX_BUFFER_BIT, VK_COMMAND_BUFFER_LEVEL_PRIMARY, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, VK_DESCRIPTOR_TYPE_SAMPLER,
    VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER,
    VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, VK_ERROR_DEVICE_LOST, VK_FILTER_LINEAR,
    VK_FORMAT_R32_UINT, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_ASPECT_DEPTH_BIT,
    VK_IMAGE_ASPECT_STENCIL_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_TYPE_2D,
    VK_IMAGE_USAGE_SAMPLED_BIT, VK_IMAGE_USAGE_STORAGE_BIT, VK_IMAGE_USAGE_TRANSFER_DST_BIT, VK_IMAGE_VIEW_TYPE_2D,
    VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT,
    VK_NULL_HANDLE, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT,
    VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
    VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_QUEUE_FAMILY_IGNORED,
    VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE, VK_SAMPLER_MIPMAP_MODE_LINEAR, VK_SAMPLE_COUNT_1_BIT,
    VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
    VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO, VK_SUCCESS, VK_TRUE,
};

static WORK_LOCK: AtomicBool = AtomicBool::new(false);
static WORK_ERR_LOGS: AtomicU32 = AtomicU32::new(0);

/// Debug mode (`sdmc:/kanso/gpu_sync`): wait for every work submit and log it, so the last line
/// before a GPU fault that takes the whole system down names the submit that caused it.
pub(crate) static GPU_SYNC: AtomicBool = AtomicBool::new(false);
/// `GPU_SYNC` with `draw` in the file: each draw is given to the GPU and awaited on its own, so that the log names
/// the draw that the GPU does not finish (`hang_batch`). Much slower; for one measurement.
pub(crate) static GPU_SYNC_EACH_DRAW: AtomicBool = AtomicBool::new(false);
/// `quiet` in `sdmc:/kanso/gpu_sync`: each submit is still awaited, but only a failed or slow wait (over
/// [`GPU_SYNC_QUIET_SLOW_US`]) is logged. Two log lines with fsync for each submit slowed Super Smash Bros.
/// Ultimate so much that the run measured the logging, not the game.
pub(crate) static GPU_SYNC_QUIET: AtomicBool = AtomicBool::new(false);
const GPU_SYNC_QUIET_SLOW_US: u64 = 50_000;
/// With `keyboard` in the file as well: each draw on its own only after the game showed the console keyboard
/// (`shims::swkbd`), so the scenes before it run at normal speed.
pub(crate) static GPU_SYNC_AFTER_KEYBOARD: AtomicBool = AtomicBool::new(false);
/// Set by `shims::swkbd` when the keyboard closed.
pub(crate) static KEYBOARD_SHOWN: AtomicBool = AtomicBool::new(false);

/// Whether each draw goes to the GPU on its own now.
pub(crate) fn gpu_sync_each_draw() -> bool {
    GPU_SYNC_EACH_DRAW.load(Ordering::Relaxed)
        && (!GPU_SYNC_AFTER_KEYBOARD.load(Ordering::Relaxed) || KEYBOARD_SHOWN.load(Ordering::Relaxed))
}
static GPU_SYNC_SEQ: AtomicU32 = AtomicU32::new(0);

/// In `GPU_SYNC` mode: waits for `fence` (at most 2 s) and logs the result, synced to the SD card.
pub(crate) unsafe fn gpu_sync_wait_log(dev: VkDevice, fence: crate::vk_ffi::VkFence, kind: &str) {
    if !GPU_SYNC.load(Ordering::Relaxed) {
        return;
    }
    let n = GPU_SYNC_SEQ.fetch_add(1, Ordering::Relaxed);
    let quiet = GPU_SYNC_QUIET.load(Ordering::Relaxed);
    if !quiet {
        log_rust_locked(format_args!("[gpu-sync] submit #{n} {kind} queued"));
    }
    let t0 = arm_get_system_tick();
    let rc = vkWaitForFences(dev, 1, &fence, VK_TRUE, 2_000_000_000);
    let f = crate::ffi_switch::arm_get_system_tick_freq().max(1);
    let us = (arm_get_system_tick() - t0) * 1_000_000 / f;
    if !quiet || rc != VK_SUCCESS || us > GPU_SYNC_QUIET_SLOW_US {
        log_rust_locked(format_args!("[gpu-sync] submit #{n} {kind} done rc={rc} ~{us}us"));
    }
    if rc == VK_SUCCESS {
        crate::ovk_vk::hang_batch::clear();
    } else {
        crate::ovk_vk::hang_batch::dump_locked(n, kind);
    }
}
pub static DEVICE_LOST: AtomicBool = AtomicBool::new(false);
static RES_READY: AtomicBool = AtomicBool::new(false);

pub(crate) const OVK_SUPPORT_BUF_SIZE: usize = 4096;
const SUPPORT_RENDER_SCALE_OFF: usize = 192;
const SUPPORT_RENDER_SCALE_COUNT: usize = 73;

/// Fills an `nxb-xlate` `support_buffer` with zeros except `render_scale[0..73] = vec4(1.0)` (at +192, stride 16).
pub(crate) fn fill_default_support_buffer(buf: &mut [u8]) {
    buf.fill(0);
    let one = 1.0f32.to_le_bytes();
    for i in 0..SUPPORT_RENDER_SCALE_COUNT {
        let base = SUPPORT_RENDER_SCALE_OFF + i * 16;
        if base + 16 <= buf.len() {
            for lane in 0..4 {
                buf[base + lane * 4..base + lane * 4 + 4].copy_from_slice(&one);
            }
        }
    }
}

const SLICE_CACHE_CAP: usize = 2048;
const SLICE_BUCKETS: usize = 4096;
const SLICE_EMPTY: u32 = u32::MAX;
const SLICE_DEAD: u32 = u32::MAX;

struct SliceCache {
    keys: Vec<u64>,
    ranges: Vec<(u64, u64)>,
    offsets: Vec<u32>,
    buckets: Vec<u32>,
    live_count: usize,
    min_addr: u64,
    max_end: u64,
}

impl SliceCache {
    const fn new() -> Self {
        Self {
            keys: Vec::new(),
            ranges: Vec::new(),
            offsets: Vec::new(),
            buckets: Vec::new(),
            live_count: 0,
            min_addr: u64::MAX,
            max_end: 0,
        }
    }

    fn new_preallocated() -> Self {
        Self {
            keys: Vec::with_capacity(SLICE_CACHE_CAP),
            ranges: Vec::with_capacity(SLICE_CACHE_CAP),
            offsets: Vec::with_capacity(SLICE_CACHE_CAP),
            buckets: vec![SLICE_EMPTY; SLICE_BUCKETS],
            live_count: 0,
            min_addr: u64::MAX,
            max_end: 0,
        }
    }

    fn ensure_allocated(&mut self) {
        if self.buckets.is_empty() {
            self.keys.reserve(SLICE_CACHE_CAP);
            self.ranges.reserve(SLICE_CACHE_CAP);
            self.offsets.reserve(SLICE_CACHE_CAP);
            self.buckets = vec![SLICE_EMPTY; SLICE_BUCKETS];
        }
    }

    #[inline(always)]
    fn hash_addr(addr: u64) -> usize {
        ((addr.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52) as usize) & (SLICE_BUCKETS - 1)
    }

    fn get(&self, addr: u64, size: usize, align: usize) -> Option<usize> {
        if self.live_count == 0 || self.buckets.is_empty() {
            return None;
        }
        let mut pos = Self::hash_addr(addr);
        loop {
            let slot = self.buckets[pos];
            if slot == SLICE_EMPTY {
                return None;
            }
            let idx = slot as usize;
            if self.keys[idx] == addr {
                let off = self.offsets[idx];
                if off == SLICE_DEAD {
                    return None;
                }
                let (start, end) = self.ranges[idx];
                if end.saturating_sub(start) >= size as u64 && (align <= 1 || (off as usize).is_multiple_of(align)) {
                    return Some(off as usize);
                }
                return None;
            }
            pos = (pos + 1) & (SLICE_BUCKETS - 1);
        }
    }

    fn insert(&mut self, addr: u64, size: usize, offset: usize) {
        if size == 0 || offset >= SLICE_DEAD as usize {
            return;
        }
        self.ensure_allocated();
        let end = addr.saturating_add(size as u64);
        let mut pos = Self::hash_addr(addr);
        loop {
            let slot = self.buckets[pos];
            if slot == SLICE_EMPTY {
                if self.keys.len() >= SLICE_CACHE_CAP {
                    return;
                }
                let idx = self.keys.len() as u32;
                self.keys.push(addr);
                self.ranges.push((addr, end));
                self.offsets.push(offset as u32);
                self.buckets[pos] = idx;
                self.live_count += 1;
                self.min_addr = self.min_addr.min(addr);
                self.max_end = self.max_end.max(end);
                return;
            }
            let idx = slot as usize;
            if self.keys[idx] == addr {
                if self.offsets[idx] == SLICE_DEAD {
                    self.live_count += 1;
                }
                self.ranges[idx] = (addr, end);
                self.offsets[idx] = offset as u32;
                self.min_addr = self.min_addr.min(addr);
                self.max_end = self.max_end.max(end);
                return;
            }
            pos = (pos + 1) & (SLICE_BUCKETS - 1);
        }
    }

    fn invalidate_range(&mut self, addr: u64, size: usize) {
        if size == 0 || self.live_count == 0 {
            return;
        }
        let end = addr.saturating_add(size as u64);
        if end <= self.min_addr || addr >= self.max_end {
            return;
        }
        for (i, r) in self.ranges.iter_mut().enumerate() {
            if r.0 < end && addr < r.1 {
                *r = (0, 0);
                self.offsets[i] = SLICE_DEAD;
                self.live_count -= 1;
            }
        }
        if self.live_count == 0 {
            self.min_addr = u64::MAX;
            self.max_end = 0;
        }
    }

    fn clear(&mut self) {
        self.keys.clear();
        self.ranges.clear();
        self.offsets.clear();
        if !self.buckets.is_empty() {
            self.buckets.fill(SLICE_EMPTY);
        }
        self.live_count = 0;
        self.min_addr = u64::MAX;
        self.max_end = 0;
    }
}

struct WorkBufState {
    cmd_pool: u64,
    upload_buf: VkBuffer,
    upload_mem: VkDeviceMemory,
    upload_ptr: *mut u8,
    upload_base: usize,
    upload_limit: usize,
    upload_off: usize,
    cap_buf: VkBuffer,
    cap_mem: VkDeviceMemory,
    cap_ptr: *mut u8,
    cap_size: usize,
    slices: SliceCache,
}

unsafe impl Send for WorkBufState {}

impl WorkBufState {
    const fn new() -> Self {
        Self {
            cmd_pool: VK_NULL_HANDLE,
            upload_buf: VK_NULL_HANDLE,
            upload_mem: VK_NULL_HANDLE,
            upload_ptr: null_mut(),
            upload_base: 0,
            upload_limit: OVK_UPLOAD_CAP,
            upload_off: 0,
            cap_buf: VK_NULL_HANDLE,
            cap_mem: VK_NULL_HANDLE,
            cap_ptr: null_mut(),
            cap_size: 0,
            slices: SliceCache::new(),
        }
    }
}

static WORK_STATE: SpinLock<WorkBufState> = SpinLock::new_ranked(WorkBufState::new(), "WORK_STATE", 33);

pub fn set_cmd_pool(pool: u64) {
    WORK_STATE.lock().cmd_pool = pool;
}

pub fn get_cmd_pool() -> u64 {
    WORK_STATE.lock().cmd_pool
}

pub fn is_res_ready() -> bool {
    RES_READY.load(Ordering::Acquire)
}

pub fn work_lock() {
    #[cfg(test)]
    crate::prof::rank_push("WORK_LOCK", 10);
    while WORK_LOCK.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        unsafe {
            svcSleepThread(10_000);
        }
    }
}

pub fn work_unlock() {
    WORK_LOCK.store(false, Ordering::Release);
    #[cfg(test)]
    crate::prof::rank_pop("WORK_LOCK", 10);
}

pub fn invalidate_slice_cache() {
    WORK_STATE.lock().slices.clear();
}

pub fn invalidate_slice_cache_range(addr: u64, size: usize) {
    WORK_STATE.lock().slices.invalidate_range(addr, size);
}

#[inline(always)]
pub const fn align_up_usize(v: usize, a: usize) -> usize {
    if a <= 1 {
        v
    } else {
        (v + a - 1) & !(a - 1)
    }
}

pub(crate) unsafe fn create_buffer_with_device(
    dev: VkDevice,
    mp: &VkPhysicalDeviceMemoryProperties,
    size: VkDeviceSize,
    usage: u32,
    props: u32,
) -> Option<(VkBuffer, VkDeviceMemory)> {
    if dev.is_null() {
        return None;
    }
    let bci = VkBufferCreateInfo {
        sType: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        pNext: null(),
        flags: 0,
        size,
        usage,
        sharingMode: VK_SHARING_MODE_EXCLUSIVE,
        queueFamilyIndexCount: 0,
        pQueueFamilyIndices: null(),
    };
    let mut buf = VK_NULL_HANDLE;
    if vkCreateBuffer(dev, &bci, null(), &mut buf) != VK_SUCCESS {
        return None;
    }
    let mut req = VkMemoryRequirements::default();
    vkGetBufferMemoryRequirements(dev, buf, &mut req);
    let mt = find_mem_type_from_props(mp, req.memoryTypeBits, props);
    if mt < 0 {
        vkDestroyBuffer(dev, buf, null());
        return None;
    }
    let mai = VkMemoryAllocateInfo {
        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        pNext: null(),
        allocationSize: req.size,
        memoryTypeIndex: mt as u32,
    };
    let mut mem = VK_NULL_HANDLE;
    if vkAllocateMemory(dev, &mai, null(), &mut mem) != VK_SUCCESS || vkBindBufferMemory(dev, buf, mem, 0) != VK_SUCCESS
    {
        if mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, mem, null());
        }
        vkDestroyBuffer(dev, buf, null());
        return None;
    }
    Some((buf, mem))
}

pub(crate) unsafe fn create_buffer(size: VkDeviceSize, usage: u32, props: u32) -> Option<(VkBuffer, VkDeviceMemory)> {
    let (dev, mp) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.mem_props)
    };
    create_buffer_with_device(dev, &mp, size, usage, props)
}

static LAST_GPU_POOL_IDX: AtomicUsize = AtomicUsize::new(0);

pub(crate) unsafe fn find_pool_range_for_gpu(gpu_addr: u64) -> Option<(*mut OuncePool, usize, usize)> {
    if gpu_addr == 0 {
        return None;
    }
    let mut tbl = NVN_TABLES.lock();
    let hint = LAST_GPU_POOL_IDX.load(Ordering::Relaxed);
    if let Some(p) = tbl.pools.get_mut(hint) {
        if p.in_use && !p.is_virtual && p.gpu_base != 0 && p.size != 0 {
            let end = p.gpu_base.saturating_add(p.size as u64);
            if gpu_addr >= p.gpu_base && gpu_addr < end {
                let off = (gpu_addr - p.gpu_base) as usize;
                let avail = p.size.saturating_sub(off);
                return Some((&mut **p as *mut OuncePool, off, avail));
            }
        }
    }
    for (i, p) in tbl.pools.iter_mut().enumerate() {
        if !p.in_use || p.is_virtual || p.gpu_base == 0 || p.size == 0 {
            continue;
        }
        let end = p.gpu_base.saturating_add(p.size as u64);
        if gpu_addr >= p.gpu_base && gpu_addr < end {
            LAST_GPU_POOL_IDX.store(i, Ordering::Relaxed);
            let off = (gpu_addr - p.gpu_base) as usize;
            let avail = p.size.saturating_sub(off);
            return Some((&mut **p as *mut OuncePool, off, avail));
        }
    }
    None
}

pub(crate) unsafe fn ensure_pool_vk_buffer(pool: *mut OuncePool) {
    if pool.is_null() || (*pool).vk_buf != VK_NULL_HANDLE {
        return;
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() || (*pool).size == 0 {
        return;
    }
    let usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT
        | VK_BUFFER_USAGE_TRANSFER_DST_BIT
        | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDEX_BUFFER_BIT
        | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;
    if let Some((buf, mem)) = create_buffer(
        (*pool).size as u64,
        usage,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    ) {
        let mut mapped = null_mut();
        if vkMapMemory(dev, mem, 0, (*pool).size as u64, 0, &mut mapped) == VK_SUCCESS {
            (*pool).vk_buf = buf;
            (*pool).vk_mem = mem;
            (*pool).vk_sz = (*pool).size;
            POOL_VK_BYTES.fetch_add((*pool).size as u64, Ordering::Relaxed);
            (*pool).mapped = mapped;
            (*pool).host_visible = true;
        } else {
            vkDestroyBuffer(dev, buf, null());
            vkFreeMemory(dev, mem, null());
        }
    }
}

/// Bytes of the Vulkan buffers that mirror the game's memory pools (for the boot watchdog line).
pub(crate) static POOL_VK_BYTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Hands the Vulkan buffer and memory of `pool` to the frame slot submitted last, when a frame is in flight
/// (see [`crate::ovk_vk::pool_retire`]). `true`: they are handed over and will be destroyed with that slot.
/// Vulkan unmaps the memory when it is freed.
unsafe fn defer_pool_vk_buffer(pool: *mut OuncePool) -> bool {
    let (buf, mem) = ((*pool).vk_buf, (*pool).vk_mem);
    if buf == VK_NULL_HANDLE && mem == VK_NULL_HANDLE {
        return false;
    }
    let mut vk = OVK_VK.lock();
    let Some(slot) = crate::ovk_vk::pool_retire::wait_slot(vk.slots.iter().map(|s| (s.submitted, s.seq))) else {
        return false;
    };
    let (seq, last_completed) = (vk.slots[slot].seq, vk.last_completed_seq);
    if buf != VK_NULL_HANDLE {
        vk.slots[slot].cleanup_bufs.push(buf);
    }
    if mem != VK_NULL_HANDLE {
        vk.slots[slot].cleanup_mems.push(mem);
    }
    drop(vk);
    crate::ovk_vk::pool_retire::note_deferred((*pool).vk_sz, (*pool).gpu_base, slot, seq, last_completed);
    true
}

pub(crate) unsafe fn destroy_pool_vk_buffer(pool: *mut OuncePool) {
    if pool.is_null() {
        return;
    }
    let dev = OVK_VK.lock().dev;
    if !dev.is_null() && defer_pool_vk_buffer(pool) {
        POOL_VK_BYTES.fetch_sub(((*pool).vk_sz as u64).min(POOL_VK_BYTES.load(Ordering::Relaxed)), Ordering::Relaxed);
    } else if !dev.is_null() {
        if (*pool).vk_mem != VK_NULL_HANDLE && !(*pool).mapped.is_null() {
            vkUnmapMemory(dev, (*pool).vk_mem);
        }
        if (*pool).vk_buf != VK_NULL_HANDLE {
            vkDestroyBuffer(dev, (*pool).vk_buf, null());
        }
        if (*pool).vk_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, (*pool).vk_mem, null());
            POOL_VK_BYTES
                .fetch_sub(((*pool).vk_sz as u64).min(POOL_VK_BYTES.load(Ordering::Relaxed)), Ordering::Relaxed);
        }
    }
    (*pool).vk_buf = VK_NULL_HANDLE;
    (*pool).vk_mem = VK_NULL_HANDLE;
    (*pool).mapped = null_mut();
    (*pool).vk_sz = 0;
}

pub(crate) unsafe fn cmd_barrier_image(
    cmd: VkCommandBuffer,
    image: VkImage,
    aspect: VkImageAspectFlags,
    levels: u32,
    layers: u32,
    old_layout: VkImageLayout,
    new_layout: VkImageLayout,
) {
    if old_layout == new_layout || image == VK_NULL_HANDLE {
        return;
    }
    let (mut src_access, mut src_stage) = match old_layout {
        VK_IMAGE_LAYOUT_UNDEFINED | VK_IMAGE_LAYOUT_PRESENT_SRC_KHR => (0, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT),
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL => (VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT),
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL => (VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT),
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL => {
            (VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT)
        }
        VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL => {
            (VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT, VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT)
        }
        VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL => {
            (VK_ACCESS_SHADER_READ_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT)
        }
        VK_IMAGE_LAYOUT_GENERAL => {
            (VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT)
        }
        _ => (VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT),
    };

    let (mut dst_access, mut dst_stage) = match new_layout {
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL => (VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT),
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL => (VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT),
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL => (
            VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        ),
        VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL => (
            VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
            VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
        ),
        VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL => {
            (VK_ACCESS_SHADER_READ_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT)
        }
        VK_IMAGE_LAYOUT_GENERAL => {
            (VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT)
        }
        VK_IMAGE_LAYOUT_PRESENT_SRC_KHR => (0, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT),
        _ => (VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT),
    };
    if (aspect & (VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT)) != 0 {
        if old_layout == VK_IMAGE_LAYOUT_GENERAL {
            src_stage |= VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
            src_access |= VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
        }
        if new_layout == VK_IMAGE_LAYOUT_GENERAL {
            dst_stage |= VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
            dst_access |= VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
        }
    }

    let b = VkImageMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: src_access,
        dstAccessMask: dst_access,
        oldLayout: old_layout,
        newLayout: new_layout,
        srcQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
        dstQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
        image,
        subresourceRange: VkImageSubresourceRange {
            aspectMask: aspect,
            baseMipLevel: 0,
            levelCount: levels.max(1),
            baseArrayLayer: 0,
            layerCount: layers.max(1),
        },
    };
    vkCmdPipelineBarrier(cmd, src_stage, dst_stage, 0, 0, null(), 0, null(), 1, &b);
    let _ = (VK_IMAGE_ASPECT_DEPTH_BIT, VK_IMAGE_ASPECT_STENCIL_BIT);
}

unsafe fn land_pending_reports(reports: &[PendingCounterReport]) {
    if let Some(first) = reports.first() {
        static LOG_REP: AtomicBool = AtomicBool::new(false);
        if !LOG_REP.swap(true, Ordering::Relaxed) {
            log_rust_locked(format_args!(
                "[ouncevk] first land_pending_reports n={} kind={:?} addr=0x{:x}",
                reports.len(),
                first.kind,
                first.addr
            ));
        }
    }
    let tick = arm_get_system_tick();
    for r in reports {
        if r.addr == 0 {
            continue;
        }
        let mut avail = 0usize;
        let cpu = ovk_cpu_ptr_range(r.addr, &mut avail) as *mut u8;
        if cpu.is_null() {
            continue;
        }
        match r.kind {
            None => {
                if avail >= 4 {
                    core::ptr::write_volatile(cpu as *mut u32, r.val);
                }
            }
            Some(_) => {
                if avail >= 16 {
                    let rep = make_counter_report(tick);
                    let dst = cpu as *mut u64;
                    core::ptr::write_volatile(dst, rep[0]);
                    core::ptr::write_volatile(dst.add(1), rep[1]);
                }
            }
        }
    }
}

pub(crate) unsafe fn finish_completed_slot_locked(slot_idx: usize) {
    let (dev, seq, reports, bufs, mems) = {
        let mut vk = OVK_VK.lock();
        let dev = vk.dev;
        let seq = vk.slots[slot_idx].seq;
        if seq > vk.last_completed_seq {
            vk.last_completed_seq = seq;
        }
        vk.slots[slot_idx].submitted = false;
        let reports = core::mem::take(&mut vk.slots[slot_idx].pending_reports);
        let bufs = core::mem::take(&mut vk.slots[slot_idx].cleanup_bufs);
        let mems = core::mem::take(&mut vk.slots[slot_idx].cleanup_mems);
        (dev, seq, reports, bufs, mems)
    };
    let _ = seq;
    if !reports.is_empty() {
        land_pending_reports(&reports);
    }
    if !dev.is_null() {
        for b in bufs {
            if b != VK_NULL_HANDLE {
                vkDestroyBuffer(dev, b, null());
            }
        }
        for m in mems {
            if m != VK_NULL_HANDLE {
                vkFreeMemory(dev, m, null());
            }
        }
    }
    crate::ovk_vk::tex::retired_buf_views_slot_done_locked(slot_idx);
}

pub(crate) unsafe fn wait_fence_fast_unlocked(slot_idx: usize) {
    let (dev, fence, submitted) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.slots[slot_idx].fence, vk.slots[slot_idx].submitted)
    };
    if !submitted || dev.is_null() || fence == VK_NULL_HANDLE {
        return;
    }

    for tries in 0..60_000u32 {
        let guard = kanso_shims_tls_enter();
        let fst = vkGetFenceStatus(dev, fence);
        if fst == VK_SUCCESS {
            vkResetFences(dev, 1, &fence);
            finish_completed_slot_locked(slot_idx);
            kanso_shims_tls_exit(guard);
            return;
        }
        if fst != 1 {
            // != VK_NOT_READY
            if fst == VK_ERROR_DEVICE_LOST {
                DEVICE_LOST.store(true, Ordering::Release);
            }
            if WORK_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
                log_rust_locked(format_args!("[ouncevk] work fence ERROR st={}", fst));
            }
            finish_completed_slot_locked(slot_idx);
            kanso_shims_tls_exit(guard);
            return;
        }
        kanso_shims_tls_exit(guard);
        svcSleepThread(if tries < 16 { 0 } else { 50_000 });
    }
    if WORK_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
        crate::shims::core::log_rust(format_args!("[ouncevk] work fence TIMEOUT"));
    }
    let guard = kanso_shims_tls_enter();
    let mut w_rc = vkWaitForFences(dev, 1, &fence, VK_TRUE, 2_000_000_000);
    if w_rc != VK_SUCCESS {
        if w_rc == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
        }
        let idle_rc = vkDeviceWaitIdle(dev);
        if idle_rc == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
        }
        w_rc = vkGetFenceStatus(dev, fence);
    }
    if w_rc == VK_SUCCESS || !DEVICE_LOST.load(Ordering::Acquire) {
        let _ = vkResetFences(dev, 1, &fence);
    }
    finish_completed_slot_locked(slot_idx);
    kanso_shims_tls_exit(guard);
}

pub(crate) unsafe fn work_acquire_slot_unlocked() -> usize {
    let s = OVK_VK.lock().cur_slot;
    wait_fence_fast_unlocked(s);
    let half = OVK_UPLOAD_CAP / OVK_FIF;
    let mut ws = WORK_STATE.lock();
    ws.upload_base = s * half;
    ws.upload_limit = ws.upload_base + half;
    ws.upload_off = ws.upload_base;
    ws.slices.clear();
    s
}

pub(crate) unsafe fn work_drain_unlocked() {
    for i in 0..OVK_FIF {
        wait_fence_fast_unlocked(i);
    }
    {
        let guard = kanso_shims_tls_enter();
        crate::ovk_vk::tex::retired_buf_views_all_done_locked();
        kanso_shims_tls_exit(guard);
    }
    OVK_VK.lock().cur_slot = 0;
    let mut ws = WORK_STATE.lock();
    ws.upload_base = 0;
    ws.upload_limit = OVK_UPLOAD_CAP;
    ws.upload_off = 0;
    ws.slices.clear();
}

pub(crate) unsafe fn drain_work_all() {
    if DEVICE_LOST.load(Ordering::Acquire) || !OVK_VK.lock().active {
        return;
    }
    static LOG_FIN: AtomicBool = AtomicBool::new(false);
    if !LOG_FIN.swap(true, Ordering::Relaxed) {
        crate::shims::core::log_rust(format_args!("[ouncevk] first nvnQueueFinish drain"));
    }
    work_lock();
    work_drain_unlocked();
    work_unlock();
}

pub(crate) unsafe fn flush_pending_reports() {
    if DEVICE_LOST.load(Ordering::Acquire) {
        return;
    }
    let has_pending = {
        let vk = OVK_VK.lock();
        vk.active && vk.slots.iter().any(|s| s.submitted && !s.pending_reports.is_empty())
    };
    if !has_pending {
        return;
    }
    static LOG_FL: AtomicBool = AtomicBool::new(false);
    if !LOG_FL.swap(true, Ordering::Relaxed) {
        crate::shims::core::log_rust(format_args!("[ouncevk] first nvnQueueFlush report drain"));
    }
    work_lock();
    for i in 0..OVK_FIF {
        let need = {
            let vk = OVK_VK.lock();
            vk.slots[i].submitted && !vk.slots[i].pending_reports.is_empty()
        };
        if need {
            wait_fence_fast_unlocked(i);
        }
    }
    work_unlock();
}

pub(crate) unsafe fn wait_for_seq_and_drain(target_seq: u64) {
    if target_seq == 0 {
        return;
    }
    work_lock();
    for i in 0..OVK_FIF {
        let need = {
            let vk = OVK_VK.lock();
            vk.slots[i].submitted && vk.slots[i].seq <= target_seq
        };
        if need {
            wait_fence_fast_unlocked(i);
        }
    }
    work_unlock();
}

/// Non-blocking poll for `nvnSyncWait(sync, 0)`. Returns `true` if `target_seq` is satisfied.
pub(crate) unsafe fn poll_seq_nonblocking(target_seq: u64) -> bool {
    if target_seq == 0 {
        return true;
    }
    work_lock();
    for i in 0..OVK_FIF {
        let (need, dev, fence) = {
            let vk = OVK_VK.lock();
            (vk.slots[i].submitted && vk.slots[i].seq <= target_seq, vk.dev, vk.slots[i].fence)
        };
        if need && !dev.is_null() && fence != VK_NULL_HANDLE {
            let guard = kanso_shims_tls_enter();
            let fst = vkGetFenceStatus(dev, fence);
            if fst == VK_SUCCESS {
                vkResetFences(dev, 1, &fence);
                finish_completed_slot_locked(i);
            } else if fst != 1 {
                if fst == VK_ERROR_DEVICE_LOST {
                    DEVICE_LOST.store(true, Ordering::Release);
                }
                finish_completed_slot_locked(i);
            }
            kanso_shims_tls_exit(guard);
        }
    }
    let satisfied = {
        let vk = OVK_VK.lock();
        vk.last_completed_seq >= target_seq || !vk.slots.iter().any(|s| s.submitted && s.seq <= target_seq)
    };
    work_unlock();
    satisfied
}

pub(crate) unsafe fn begin_work_cmd_locked(slot: usize) -> VkCommandBuffer {
    let cmd = OVK_VK.lock().slots[slot].cmd;
    let bi = VkCommandBufferBeginInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        pNext: null(),
        flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
        pInheritanceInfo: null(),
    };
    vkResetCommandBuffer(cmd, 0);
    vkBeginCommandBuffer(cmd, &bi);
    cmd
}

pub(crate) unsafe fn submit_work_cmd_sync_locked(slot: usize) {
    let (dev, q, cmd, fence) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.q, vk.slots[slot].cmd, vk.slots[slot].fence)
    };
    vkEndCommandBuffer(cmd);
    let si = VkSubmitInfo {
        sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
        pNext: null(),
        waitSemaphoreCount: 0,
        pWaitSemaphores: null(),
        pWaitDstStageMask: null(),
        commandBufferCount: 1,
        pCommandBuffers: &cmd,
        signalSemaphoreCount: 0,
        pSignalSemaphores: null(),
    };
    set_ovk_abort_ctx("vkQueueSubmit(sync)");
    let sub_rc = vkQueueSubmit(q, 1, &si, fence);
    clear_ovk_abort_ctx();
    if sub_rc == VK_SUCCESS {
        gpu_sync_wait_log(dev, fence, "sync");
    }
    let w_rc = if sub_rc == VK_SUCCESS {
        vkWaitForFences(dev, 1, &fence, VK_TRUE, 3_000_000_000)
    } else {
        VK_ERROR_DEVICE_LOST
    };
    if sub_rc == VK_ERROR_DEVICE_LOST || w_rc == VK_ERROR_DEVICE_LOST {
        DEVICE_LOST.store(true, Ordering::Release);
    }
    if w_rc == VK_SUCCESS {
        vkResetFences(dev, 1, &fence);
    } else if WORK_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
        log_rust_locked(format_args!("[ouncevk] work submit/fence ERROR sub={} wait={}", sub_rc, w_rc));
    }
    finish_completed_slot_locked(slot);
    let mut ws = WORK_STATE.lock();
    ws.upload_off = ws.upload_base;
    ws.slices.clear();
}

pub(crate) unsafe fn submit_work_slot_async_locked(sc: &mut OvkSubmitCtx) -> i32 {
    let (q, cmd, fence, seq) = {
        let mut vk = OVK_VK.lock();
        let next_seq = vk.submit_seq.wrapping_add(1).max(1);
        vk.submit_seq = next_seq;
        let s = sc.slot;
        vk.slots[s].seq = next_seq;
        vk.slots[s].pending_reports = core::mem::take(&mut sc.pending_reports);
        vk.slots[s].cleanup_bufs = core::mem::take(&mut sc.cleanup_bufs);
        vk.slots[s].cleanup_mems = core::mem::take(&mut sc.cleanup_mems);
        (vk.q, vk.slots[s].cmd, vk.slots[s].fence, next_seq)
    };
    let _ = seq;
    vkEndCommandBuffer(cmd);
    let si = VkSubmitInfo {
        sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
        pNext: null(),
        waitSemaphoreCount: 0,
        pWaitSemaphores: null(),
        pWaitDstStageMask: null(),
        commandBufferCount: 1,
        pCommandBuffers: &cmd,
        signalSemaphoreCount: 0,
        pSignalSemaphores: null(),
    };
    set_ovk_abort_ctx("vkQueueSubmit(sync)");
    let sub_rc = vkQueueSubmit(q, 1, &si, fence);
    clear_ovk_abort_ctx();
    if sub_rc == VK_ERROR_DEVICE_LOST {
        DEVICE_LOST.store(true, Ordering::Release);
    }
    if sub_rc == VK_SUCCESS && GPU_SYNC.load(Ordering::Relaxed) {
        let dev = OVK_VK.lock().dev;
        gpu_sync_wait_log(dev, fence, "async");
    }
    if sub_rc == VK_SUCCESS {
        let mut vk = OVK_VK.lock();
        vk.slots[sc.slot].submitted = true;
        vk.cur_slot = (sc.slot + 1) % OVK_FIF;
    } else {
        if WORK_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
            log_rust_locked(format_args!("[ouncevk] work async submit ERROR sub={}", sub_rc));
        }
        finish_completed_slot_locked(sc.slot);
    }
    let mut ws = WORK_STATE.lock();
    ws.upload_off = ws.upload_base;
    ws.slices.clear();
    sub_rc
}

pub(crate) unsafe fn flush_work_cmd_locked(sc: &mut OvkSubmitCtx, reset_desc_pool: bool) {
    let _phase = crate::ovk_vk::progress::enter(crate::ovk_vk::progress::Phase::SyncWait);
    crate::ovk_vk::cmd_capture::watch_flush(sc);
    crate::ovk_vk::draw::end_rp_locked(sc);
    submit_work_cmd_sync_locked(sc.slot);
    crate::ovk_vk::cmd_capture::watch_flushed();
    if reset_desc_pool {
        let (dev, dp) = {
            let vk = OVK_VK.lock();
            (vk.dev, vk.slots[sc.slot].desc_pool)
        };
        if dp != VK_NULL_HANDLE {
            vkResetDescriptorPool(dev, dp, 0);
        }
    }
    sc.flush_count += 1;
    sc.cmd = begin_work_cmd_locked(sc.slot);
    sc.upload_off = WORK_STATE.lock().upload_off;
    // A draw can be in progress during this flush: give the new command buffer the depth bounds state it had.
    crate::ovk_vk::depth_bounds::reapply_after_begin(sc);
}

pub fn upload_ptr_base() -> *mut u8 {
    WORK_STATE.lock().upload_ptr
}

pub fn upload_buf_handle() -> VkBuffer {
    WORK_STATE.lock().upload_buf
}

/// The bytes of the staging buffer that one frame slot has in all (not what is free now).
pub fn upload_share() -> usize {
    let ws = WORK_STATE.lock();
    ws.upload_limit.saturating_sub(ws.upload_base)
}

pub fn current_upload_remaining() -> usize {
    let ws = WORK_STATE.lock();
    ws.upload_limit.saturating_sub(ws.upload_off)
}

pub(crate) unsafe fn alloc_upload_locked(bytes: usize, align: usize, init_data: *const u8) -> Option<usize> {
    let a = if align > 0 { align } else { 256 };
    let aligned = align_up_usize(if bytes > 0 { bytes } else { 256 }, a);
    let mut ws = WORK_STATE.lock();
    if aligned > ws.upload_limit.saturating_sub(ws.upload_base) || ws.upload_off + aligned > ws.upload_limit {
        return None;
    }
    crate::ovk_vk::progress::uploaded(aligned);
    let off = ws.upload_off;
    ws.upload_off += aligned;
    if !ws.upload_ptr.is_null() {
        if !init_data.is_null() && bytes > 0 {
            core::ptr::copy_nonoverlapping(init_data, ws.upload_ptr.add(off), bytes);
            crate::ovk_vk::upload_stats::STATS.copied(bytes as u64);
        }
        if aligned > bytes {
            core::ptr::write_bytes(ws.upload_ptr.add(off + bytes), 0, aligned - bytes);
            crate::ovk_vk::upload_stats::STATS.copied((aligned - bytes) as u64);
        }
    }
    Some(off)
}

pub(crate) unsafe fn alloc_upload_sc_locked(
    sc: Option<&mut OvkSubmitCtx>,
    size: usize,
    min_alloc: usize,
    init_data: *const u8,
) -> Option<usize> {
    let real_sz = size.max(min_alloc);
    let aligned = align_up_usize(if real_sz > 0 { real_sz } else { 256 }, 256);
    let need_flush = {
        let ws = WORK_STATE.lock();
        if aligned > ws.upload_limit.saturating_sub(ws.upload_base) {
            return None;
        }
        ws.upload_off + aligned > ws.upload_limit
    };
    if need_flush {
        let sc_ref = sc?;
        crate::ovk_vk::upload_stats::STATS.ring_flush();
        flush_work_cmd_locked(sc_ref, false);
    }
    crate::ovk_vk::progress::uploaded(aligned);
    let mut ws = WORK_STATE.lock();
    let off = ws.upload_off;
    ws.upload_off += aligned;
    if !ws.upload_ptr.is_null() {
        if !init_data.is_null() && size > 0 {
            core::ptr::copy_nonoverlapping(init_data, ws.upload_ptr.add(off), size);
            crate::ovk_vk::upload_stats::STATS.copied(size as u64);
        }
        if real_sz > size {
            let zlen = (real_sz - size).min(crate::ovk_vk::uniform_space::ZERO_TAIL);
            core::ptr::write_bytes(ws.upload_ptr.add(off + size), 0, zlen);
            crate::ovk_vk::upload_stats::STATS.copied(zlen as u64);
        }
    }
    Some(off)
}

/// Copies `size` bytes at `gpu_addr` into the upload buffer, taking at least `min_alloc` bytes, or gives the offset
/// of the copy made earlier in this slot. `cache_align` is the alignment a copy made earlier must have to be used.
/// `site` names what the draw reads the slice as (`upload_stats`).
pub(crate) unsafe fn upload_slice_cached_locked(
    sc: Option<&mut OvkSubmitCtx>,
    gpu_addr: u64,
    size: usize,
    min_alloc: usize,
    cache_align: usize,
    site: crate::ovk_vk::upload_stats::Source,
) -> Option<usize> {
    let mut avail = 0usize;
    let src = ovk_cpu_ptr_range(gpu_addr, &mut avail);
    if src.is_null() || avail == 0 {
        return None;
    }
    let mut copy_sz = if size == 0 || size > avail { avail } else { size };
    if copy_sz > (8 * 1024 * 1024) {
        copy_sz = 8 * 1024 * 1024;
    }
    if let Some(off) = WORK_STATE.lock().slices.get(gpu_addr, copy_sz, cache_align) {
        return Some(off);
    }
    let off = crate::ovk_vk::upload_stats::with_source(site, 0, gpu_addr, || {
        alloc_upload_sc_locked(sc, copy_sz, min_alloc, src)
    })?;
    WORK_STATE.lock().slices.insert(gpu_addr, copy_sz, off);
    Some(off)
}

pub(crate) unsafe fn ensure_cap_buffer_locked(needed: usize) -> Option<(*mut u8, VkBuffer)> {
    if needed == 0 {
        return None;
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return None;
    }
    let mut ws = WORK_STATE.lock();
    if ws.cap_buf != VK_NULL_HANDLE && ws.cap_size >= needed && !ws.cap_ptr.is_null() {
        return Some((ws.cap_ptr, ws.cap_buf));
    }
    if ws.cap_buf != VK_NULL_HANDLE {
        vkDestroyBuffer(dev, ws.cap_buf, null());
        ws.cap_buf = VK_NULL_HANDLE;
    }
    if ws.cap_mem != VK_NULL_HANDLE {
        if !ws.cap_ptr.is_null() {
            vkUnmapMemory(dev, ws.cap_mem);
            ws.cap_ptr = null_mut();
        }
        vkFreeMemory(dev, ws.cap_mem, null());
        ws.cap_mem = VK_NULL_HANDLE;
    }
    ws.cap_size = 0;
    drop(ws);

    let (buf, mem) = create_buffer(
        needed as u64,
        VK_BUFFER_USAGE_TRANSFER_DST_BIT,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    )?;
    let mut mapped = null_mut();
    if vkMapMemory(dev, mem, 0, needed as u64, 0, &mut mapped) != VK_SUCCESS || mapped.is_null() {
        vkDestroyBuffer(dev, buf, null());
        vkFreeMemory(dev, mem, null());
        return None;
    }
    let mut ws = WORK_STATE.lock();
    ws.cap_buf = buf;
    ws.cap_mem = mem;
    ws.cap_ptr = mapped as *mut u8;
    ws.cap_size = needed;
    Some((ws.cap_ptr, buf))
}

pub(crate) unsafe fn init_resources() -> bool {
    if RES_READY.load(Ordering::Acquire) {
        return true;
    }
    let (dev, phys) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.phys)
    };
    let cmd_pool = WORK_STATE.lock().cmd_pool;
    if dev.is_null() || phys.is_null() || cmd_pool == VK_NULL_HANDLE {
        return false;
    }

    let guard = kanso_shims_tls_enter();
    if RES_READY.load(Ordering::Acquire) {
        kanso_shims_tls_exit(guard);
        return true;
    }

    {
        let mut vk = OVK_VK.lock();
        vkGetPhysicalDeviceMemoryProperties(phys, &mut vk.mem_props);
    }

    let mut work_cmds = [null_mut(); OVK_FIF];
    let cbai = VkCommandBufferAllocateInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        pNext: null(),
        commandPool: cmd_pool,
        level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        commandBufferCount: OVK_FIF as u32,
    };
    if vkAllocateCommandBuffers(dev, &cbai, work_cmds.as_mut_ptr()) != VK_SUCCESS {
        kanso_shims_tls_exit(guard);
        return false;
    }

    let fci = VkFenceCreateInfo { sType: VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, pNext: null(), flags: 0 };
    for i in 0..OVK_FIF {
        let mut f = VK_NULL_HANDLE;
        if vkCreateFence(dev, &fci, null(), &mut f) != VK_SUCCESS {
            kanso_shims_tls_exit(guard);
            return false;
        }
        let mut vk = OVK_VK.lock();
        vk.slots[i].cmd = work_cmds[i];
        vk.slots[i].fence = f;
        vk.slots[i].submitted = false;
    }

    let up_usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT
        | VK_BUFFER_USAGE_TRANSFER_DST_BIT
        | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDEX_BUFFER_BIT
        | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;
    let Some((up_buf, up_mem)) = create_buffer(
        OVK_UPLOAD_CAP as u64,
        up_usage,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    ) else {
        kanso_shims_tls_exit(guard);
        return false;
    };
    let mut up_ptr = null_mut();
    if vkMapMemory(dev, up_mem, 0, OVK_UPLOAD_CAP as u64, 0, &mut up_ptr) != VK_SUCCESS || up_ptr.is_null() {
        vkDestroyBuffer(dev, up_buf, null());
        vkFreeMemory(dev, up_mem, null());
        kanso_shims_tls_exit(guard);
        return false;
    }
    core::ptr::write_bytes(up_ptr as *mut u8, 0, OVK_UPLOAD_CAP);
    let prealloc_slices = SliceCache::new_preallocated();
    let old_slices = {
        let mut ws = WORK_STATE.lock();
        ws.upload_buf = up_buf;
        ws.upload_mem = up_mem;
        ws.upload_ptr = up_ptr as *mut u8;
        ws.upload_base = 0;
        ws.upload_limit = OVK_UPLOAD_CAP;
        ws.upload_off = 0;
        if ws.slices.buckets.is_empty() {
            Some(core::mem::replace(&mut ws.slices, prealloc_slices))
        } else {
            None
        }
    };
    drop(old_slices);

    let Some((dummy_buf, dummy_mem)) = create_buffer(
        65536,
        VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
            | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT
            | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT
            | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT
            | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    ) else {
        kanso_shims_tls_exit(guard);
        return false;
    };
    let mut dptr = null_mut();
    if vkMapMemory(dev, dummy_mem, 0, 65536, 0, &mut dptr) == VK_SUCCESS && !dptr.is_null() {
        core::ptr::write_bytes(dptr as *mut u8, 0, 65536);
        vkUnmapMemory(dev, dummy_mem);
    }

    let Some((support_buf, support_mem)) = create_buffer(
        OVK_SUPPORT_BUF_SIZE as u64,
        VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    ) else {
        vkDestroyBuffer(dev, dummy_buf, null());
        vkFreeMemory(dev, dummy_mem, null());
        kanso_shims_tls_exit(guard);
        return false;
    };
    let mut sptr = null_mut();
    if vkMapMemory(dev, support_mem, 0, OVK_SUPPORT_BUF_SIZE as u64, 0, &mut sptr) == VK_SUCCESS && !sptr.is_null() {
        fill_default_support_buffer(core::slice::from_raw_parts_mut(sptr as *mut u8, OVK_SUPPORT_BUF_SIZE));
        vkUnmapMemory(dev, support_mem);
    }
    let mut dummy_texel_view: VkBufferView = VK_NULL_HANDLE;
    let bvci = VkBufferViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO,
        pNext: null(),
        flags: 0,
        buffer: dummy_buf,
        format: VK_FORMAT_R32_UINT,
        offset: 0,
        range: 65536,
    };
    let _ = vkCreateBufferView(dev, &bvci as *const _ as *const core::ffi::c_void, null(), &mut dummy_texel_view);

    let pool_sizes = [
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, descriptorCount: 16384 },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptorCount: 4096 },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, descriptorCount: 16384 },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, descriptorCount: 8192 },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_SAMPLER, descriptorCount: 8192 },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, descriptorCount: 1024 },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, descriptorCount: 4096 },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, descriptorCount: 2048 },
    ];
    let dpci = VkDescriptorPoolCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        pNext: null(),
        flags: 0,
        maxSets: 16384,
        poolSizeCount: pool_sizes.len() as u32,
        pPoolSizes: pool_sizes.as_ptr(),
    };
    for i in 0..OVK_FIF {
        let mut dp = VK_NULL_HANDLE;
        if vkCreateDescriptorPool(dev, &dpci, null(), &mut dp) != VK_SUCCESS {
            kanso_shims_tls_exit(guard);
            return false;
        }
        OVK_VK.lock().slots[i].desc_pool = dp;
    }

    let dslci = VkDescriptorSetLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        bindingCount: 0,
        pBindings: null(),
    };
    let mut empty_dsl = VK_NULL_HANDLE;
    if vkCreateDescriptorSetLayout(dev, &dslci, null(), &mut empty_dsl) != VK_SUCCESS {
        kanso_shims_tls_exit(guard);
        return false;
    }

    let ici = VkImageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        imageType: VK_IMAGE_TYPE_2D,
        format: VK_FORMAT_R8G8B8A8_UNORM,
        extent: VkExtent3D { width: 1, height: 1, depth: 1 },
        mipLevels: 1,
        arrayLayers: 1,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage: VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_STORAGE_BIT,
        sharingMode: VK_SHARING_MODE_EXCLUSIVE,
        queueFamilyIndexCount: 0,
        pQueueFamilyIndices: null(),
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
    };
    let mut dummy_img = VK_NULL_HANDLE;
    let mut dummy_img_mem = VK_NULL_HANDLE;
    let mut dummy_view = VK_NULL_HANDLE;
    if vkCreateImage(dev, &ici, null(), &mut dummy_img) == VK_SUCCESS {
        let mut req = VkMemoryRequirements::default();
        vkGetImageMemoryRequirements(dev, dummy_img, &mut req);
        let mt = find_mem_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
        if mt >= 0 {
            let mai = VkMemoryAllocateInfo {
                sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                pNext: null(),
                allocationSize: req.size,
                memoryTypeIndex: mt as u32,
            };
            if vkAllocateMemory(dev, &mai, null(), &mut dummy_img_mem) == VK_SUCCESS
                && vkBindImageMemory(dev, dummy_img, dummy_img_mem, 0) == VK_SUCCESS
            {
                let ivci = VkImageViewCreateInfo {
                    sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
                    pNext: null(),
                    flags: 0,
                    image: dummy_img,
                    viewType: VK_IMAGE_VIEW_TYPE_2D,
                    format: VK_FORMAT_R8G8B8A8_UNORM,
                    components: VkComponentMapping::default(),
                    subresourceRange: VkImageSubresourceRange {
                        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                        baseMipLevel: 0,
                        levelCount: 1,
                        baseArrayLayer: 0,
                        layerCount: 1,
                    },
                };
                let _ = vkCreateImageView(dev, &ivci, null(), &mut dummy_view);

                let white: u32 = 0xFFFF_FFFF;
                core::ptr::copy_nonoverlapping(&white as *const u32 as *const u8, up_ptr as *mut u8, 4);
                let cmd = begin_work_cmd_locked(0);
                cmd_barrier_image(
                    cmd,
                    dummy_img,
                    VK_IMAGE_ASPECT_COLOR_BIT,
                    1,
                    1,
                    VK_IMAGE_LAYOUT_UNDEFINED,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                );
                let bic = VkBufferImageCopy {
                    bufferOffset: 0,
                    bufferRowLength: 0,
                    bufferImageHeight: 0,
                    imageSubresource: VkImageSubresourceLayers {
                        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                        mipLevel: 0,
                        baseArrayLayer: 0,
                        layerCount: 1,
                    },
                    imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                    imageExtent: VkExtent3D { width: 1, height: 1, depth: 1 },
                };
                vkCmdCopyBufferToImage(cmd, up_buf, dummy_img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &bic);
                cmd_barrier_image(
                    cmd,
                    dummy_img,
                    VK_IMAGE_ASPECT_COLOR_BIT,
                    1,
                    1,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
                );
                submit_work_cmd_sync_locked(0);
            }
        }
    }

    let sci = VkSamplerCreateInfo {
        sType: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
        pNext: null(),
        flags: 0,
        magFilter: VK_FILTER_LINEAR,
        minFilter: VK_FILTER_LINEAR,
        mipmapMode: VK_SAMPLER_MIPMAP_MODE_LINEAR,
        addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        mipLodBias: 0.0,
        anisotropyEnable: 0,
        maxAnisotropy: 1.0,
        compareEnable: 0,
        compareOp: 0,
        minLod: 0.0,
        maxLod: 16.0,
        borderColor: 0,
        unnormalizedCoordinates: 0,
    };
    let mut dummy_sampler = VK_NULL_HANDLE;
    let _ = vkCreateSampler(dev, &sci, null(), &mut dummy_sampler);

    {
        let mut vk = OVK_VK.lock();
        vk.empty_dsl = empty_dsl;
        vk.dummy_buf = dummy_buf;
        vk.dummy_buf_mem = dummy_mem;
        vk.support_buf = support_buf;
        vk.support_buf_mem = support_mem;
        vk.dummy_img = dummy_img;
        vk.dummy_img_mem = dummy_img_mem;
        vk.dummy_view = dummy_view;
        vk.dummy_storage_img = dummy_img;
        vk.dummy_storage_mem = dummy_img_mem;
        vk.dummy_storage_view = dummy_view;
        vk.dummy_texel_view = dummy_texel_view;
        vk.dummy_sampler = dummy_sampler;
        vk.cur_slot = 0;
        if let Some(r) = vk.replay.as_mut() {
            r.reset();
        } else {
            vk.replay = Some(crate::ovk_vk::replay::new_boxed_replay_state());
        }
    }

    crate::ovk_vk::upscale::upscale_init_locked();
    DEVICE_LOST.store(false, Ordering::Release);
    // What the driver does at the near plane: one measurement for each start, in the log.
    crate::ovk_vk::clip_probe::run_locked();
    RES_READY.store(true, Ordering::Release);
    kanso_shims_tls_exit(guard);
    let _ = OVK_MAX_SW_IMAGES;
    true
}

pub(crate) unsafe fn shutdown_resources() {
    if !RES_READY.load(Ordering::Acquire) {
        return;
    }
    work_lock();
    let guard = kanso_shims_tls_enter();
    if !RES_READY.load(Ordering::Acquire) {
        kanso_shims_tls_exit(guard);
        work_unlock();
        return;
    }
    let dev = OVK_VK.lock().dev;
    if !dev.is_null() {
        let _ = vkDeviceWaitIdle(dev);
        crate::ovk_vk::pipe::destroy_pipe_caches_locked();
        crate::ovk_vk::upscale::upscale_shutdown_locked();
        crate::ovk_vk::toast::toast_shutdown();
        crate::ovk_vk::tensor::tensor_shutdown_locked();

        let slot_cnt = NVN_TABLES.lock().tex_slots.len();
        for i in 0..slot_cnt {
            crate::ovk_vk::tex::destroy_slot_view_locked(i);
        }
        let tex_ptrs: Vec<*mut crate::ovk_types::OunceTexture> = {
            let mut tbl = NVN_TABLES.lock();
            tbl.textures
                .iter_mut()
                .filter(|t| t.in_use)
                .map(|t| &mut **t as *mut crate::ovk_types::OunceTexture)
                .collect()
        };
        for tp in tex_ptrs {
            crate::ovk_vk::tex::destroy_texture_work_locked(tp);
        }
        crate::ovk_vk::mem::mem_shutdown_locked();
        crate::ovk_vk::shader::destroy_shader_cache_locked();

        let mut vk = OVK_VK.lock();
        if vk.dummy_sampler != VK_NULL_HANDLE {
            vkDestroySampler(dev, vk.dummy_sampler, null());
        }
        if vk.dummy_view != VK_NULL_HANDLE {
            vkDestroyImageView(dev, vk.dummy_view, null());
        }
        if vk.dummy_img != VK_NULL_HANDLE {
            vkDestroyImage(dev, vk.dummy_img, null());
        }
        if vk.dummy_img_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, vk.dummy_img_mem, null());
        }
        if vk.empty_dsl != VK_NULL_HANDLE {
            vkDestroyDescriptorSetLayout(dev, vk.empty_dsl, null());
        }
        for slot in vk.slots.iter_mut() {
            if slot.desc_pool != VK_NULL_HANDLE {
                vkDestroyDescriptorPool(dev, slot.desc_pool, null());
            }
            if slot.fence != VK_NULL_HANDLE {
                vkDestroyFence(dev, slot.fence, null());
            }
            *slot = crate::ovk_types::OvkWorkSlot::default();
        }
        if vk.dummy_buf != VK_NULL_HANDLE {
            if vk.dummy_texel_view != VK_NULL_HANDLE {
                vkDestroyBufferView(dev, vk.dummy_texel_view, null());
            }
            vkDestroyBuffer(dev, vk.dummy_buf, null());
        }
        if vk.dummy_buf_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, vk.dummy_buf_mem, null());
        }
        if vk.support_buf != VK_NULL_HANDLE {
            vkDestroyBuffer(dev, vk.support_buf, null());
        }
        if vk.support_buf_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, vk.support_buf_mem, null());
        }
        vk.dummy_sampler = VK_NULL_HANDLE;
        vk.dummy_view = VK_NULL_HANDLE;
        vk.dummy_texel_view = VK_NULL_HANDLE;
        vk.gpu_written_ssbos.clear();
        crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.store(0, Ordering::Relaxed);
        vk.dummy_img = VK_NULL_HANDLE;
        vk.dummy_img_mem = VK_NULL_HANDLE;
        vk.empty_dsl = VK_NULL_HANDLE;
        vk.dummy_buf = VK_NULL_HANDLE;
        vk.dummy_buf_mem = VK_NULL_HANDLE;
        vk.support_buf = VK_NULL_HANDLE;
        vk.support_buf_mem = VK_NULL_HANDLE;
    }

    {
        let mut ws = WORK_STATE.lock();
        if !dev.is_null() {
            if ws.upload_buf != VK_NULL_HANDLE {
                vkDestroyBuffer(dev, ws.upload_buf, null());
            }
            if ws.upload_mem != VK_NULL_HANDLE {
                if !ws.upload_ptr.is_null() {
                    vkUnmapMemory(dev, ws.upload_mem);
                }
                vkFreeMemory(dev, ws.upload_mem, null());
            }
            if ws.cap_buf != VK_NULL_HANDLE {
                vkDestroyBuffer(dev, ws.cap_buf, null());
            }
            if ws.cap_mem != VK_NULL_HANDLE {
                if !ws.cap_ptr.is_null() {
                    vkUnmapMemory(dev, ws.cap_mem);
                }
                vkFreeMemory(dev, ws.cap_mem, null());
            }
        }
        *ws = WorkBufState::new();
    }
    RES_READY.store(false, Ordering::Release);
    DEVICE_LOST.store(false, Ordering::Release);
    kanso_shims_tls_exit(guard);
    work_unlock();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_support_buffer_sets_unit_render_scales_and_zero_frag_count() {
        let mut buf = [0xAAu8; OVK_SUPPORT_BUF_SIZE];
        fill_default_support_buffer(&mut buf);

        let frag_cnt = i32::from_le_bytes(buf[176..180].try_into().unwrap());
        assert_eq!(frag_cnt, 0);

        let scale0 = f32::from_le_bytes(buf[192..196].try_into().unwrap());
        assert_eq!(scale0, 1.0);

        let last_off = 192 + 72 * 16;
        for lane in 0..4 {
            let v = f32::from_le_bytes(buf[last_off + lane * 4..last_off + lane * 4 + 4].try_into().unwrap());
            assert_eq!(v, 1.0);
        }

        assert!(buf[1360..1380].iter().all(|&b| b == 0));
    }

    #[test]
    fn slice_cache_range_invalidation_keeps_unrelated_slices_and_updates_in_place() {
        // Measured in build/runs/2026-12-09-bdsp40/loader.log: BDSP updates small UBOs ~500-1000x
        // per frame and uploads >128 distinct slices per frame. Full cache invalidation forced
        // 117 MiB/frame of redundant vertex/SSBO re-uploads and 3.1 synchronous ring flushes.
        let mut cache = SliceCache::new();
        for i in 0..500u64 {
            let addr = 0x1_0000_0000 + i * 0x10000;
            cache.insert(addr, 4096, (i as usize) * 256);
        }
        for i in 0..500u64 {
            let addr = 0x1_0000_0000 + i * 0x10000;
            assert_eq!(cache.get(addr, 4096, 256), Some((i as usize) * 256));
        }

        // Alignment mismatch rejects hit, smaller align hits.
        cache.insert(0x2_0000_0000, 1024, 128);
        assert_eq!(cache.get(0x2_0000_0000, 1024, 256), None);
        assert_eq!(cache.get(0x2_0000_0000, 1024, 128), Some(128));

        // UpdateUbo touching [0x1_000a_0800 .. +256) invalidates only entry 10.
        let ubo_addr = 0x1_0000_0000 + 10 * 0x10000 + 0x800;
        cache.invalidate_range(ubo_addr, 256);
        assert_eq!(cache.get(0x1_0000_0000 + 10 * 0x10000, 4096, 256), None);
        assert_eq!(cache.get(0x1_0000_0000 + 9 * 0x10000, 4096, 256), Some(9 * 256));
        assert_eq!(cache.get(0x1_0000_0000 + 11 * 0x10000, 4096, 256), Some(11 * 256));

        // Re-inserting an invalidated address reuses its slot in-place.
        let keys_before = cache.keys.len();
        cache.insert(0x1_0000_0000 + 10 * 0x10000, 4096, 0xABC00);
        assert_eq!(cache.keys.len(), keys_before);
        assert_eq!(cache.get(0x1_0000_0000 + 10 * 0x10000, 4096, 256), Some(0xABC00));
    }
}
