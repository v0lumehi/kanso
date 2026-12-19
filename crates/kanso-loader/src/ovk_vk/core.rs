#![allow(dead_code, non_snake_case)]

use alloc::vec;
use alloc::vec::Vec;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use kanso_vk::cmd_ir::{make_counter_report_for_kind, OVK_FIF, OVK_MAX_VTX_STREAMS, OVK_UPLOAD_CAP};

use crate::ffi_switch::{arm_get_system_tick, svcSleepThread};
use crate::ovk_nvn::{ovk_cpu_ptr_range, NVN_TABLES, OVK_VK};
use crate::ovk_types::{
    OuncePool, OvkSubmitCtx, PendingBufferReadback, PendingCounterReport, OVK_MAX_KICK_CMDS, OVK_MAX_SW_IMAGES,
};
use crate::ovk_vk::mem::{find_mem_type, find_mem_type_from_props};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked};
use crate::shims::diag::{clear_ovk_abort_ctx, set_ovk_abort_ctx};
use crate::vk_ffi::{
    vkAllocateCommandBuffers, vkAllocateMemory, vkBeginCommandBuffer, vkBindBufferMemory, vkBindImageMemory,
    vkCmdCopyBuffer, vkCmdCopyBufferToImage, vkCmdPipelineBarrier, vkCreateBuffer, vkCreateBufferView,
    vkCreateDescriptorPool, vkCreateDescriptorSetLayout, vkCreateFence, vkCreateImage, vkCreateImageView,
    vkCreateSampler, vkDestroyBuffer, vkDestroyBufferView, vkDestroyDescriptorPool, vkDestroyDescriptorSetLayout,
    vkDestroyFence, vkDestroyImage, vkDestroyImageView, vkDestroySampler, vkDeviceWaitIdle, vkEndCommandBuffer,
    vkFreeMemory, vkGetBufferMemoryRequirements, vkGetFenceStatus, vkGetImageMemoryRequirements,
    vkGetPhysicalDeviceMemoryProperties, vkMapMemory, vkQueueSubmit, vkResetCommandBuffer, vkResetDescriptorPool,
    vkResetFences, vkUnmapMemory, vkWaitForFences, VkBuffer, VkBufferCopy, VkBufferCreateInfo, VkBufferImageCopy,
    VkBufferView, VkBufferViewCreateInfo, VkCommandBuffer, VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo,
    VkComponentMapping, VkDescriptorPoolCreateInfo, VkDescriptorPoolSize, VkDescriptorSetLayoutCreateInfo, VkDevice,
    VkDeviceMemory, VkDeviceSize, VkExtent3D, VkFence, VkFenceCreateInfo, VkImage, VkImageAspectFlags,
    VkImageCreateInfo, VkImageLayout, VkImageMemoryBarrier, VkImageSubresourceLayers, VkImageSubresourceRange,
    VkImageViewCreateInfo, VkMemoryAllocateInfo, VkMemoryBarrier, VkMemoryRequirements, VkOffset3D,
    VkPhysicalDeviceMemoryProperties, VkSamplerCreateInfo, VkSubmitInfo, VK_ACCESS_COLOR_ATTACHMENT_READ_BIT,
    VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT,
    VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT, VK_ACCESS_MEMORY_READ_BIT, VK_ACCESS_MEMORY_WRITE_BIT,
    VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
    VK_BUFFER_USAGE_INDEX_BUFFER_BIT, VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT,
    VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT, VK_BUFFER_USAGE_TRANSFER_DST_BIT, VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
    VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT, VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT,
    VK_COMMAND_BUFFER_LEVEL_PRIMARY, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, VK_DESCRIPTOR_TYPE_SAMPLER,
    VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER,
    VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC,
    VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER, VK_ERROR_DEVICE_LOST, VK_FILTER_LINEAR, VK_FORMAT_R32_UINT,
    VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_ASPECT_DEPTH_BIT, VK_IMAGE_ASPECT_STENCIL_BIT,
    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED,
    VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_TYPE_2D, VK_IMAGE_USAGE_SAMPLED_BIT, VK_IMAGE_USAGE_STORAGE_BIT,
    VK_IMAGE_USAGE_TRANSFER_DST_BIT, VK_IMAGE_VIEW_TYPE_2D, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
    VK_MEMORY_PROPERTY_HOST_CACHED_BIT, VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT,
    VK_NULL_HANDLE, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT,
    VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
    VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
    VK_QUEUE_FAMILY_IGNORED, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE, VK_SAMPLER_MIPMAP_MODE_LINEAR,
    VK_SAMPLE_COUNT_1_BIT, VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
    VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
    VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, VK_STRUCTURE_TYPE_MEMORY_BARRIER,
    VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO, VK_SUCCESS, VK_TRUE,
};

static WORK_LOCK: AtomicBool = AtomicBool::new(false);
static SUBMITTED_REPORT_SLOTS: AtomicU32 = AtomicU32::new(0);
static LAST_COMPLETED_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_SLEEP_REPORT_POLL_TICK: AtomicU64 = AtomicU64::new(0);
const SLEEP_REPORT_POLL_HZ: u64 = 2000;
static UPLOAD_REMAINING: AtomicUsize = AtomicUsize::new(0);
static WORK_ERR_LOGS: AtomicU32 = AtomicU32::new(0);
static UBO_SHADOW_HITS: AtomicU32 = AtomicU32::new(0);
static UBO_SHADOW_MISSES: AtomicU32 = AtomicU32::new(0);
static GPU_DONE_TICKS: AtomicU64 = AtomicU64::new(0);
static GPU_DONE_COUNT: AtomicU32 = AtomicU32::new(0);
static REP_VAL_COUNT: AtomicU32 = AtomicU32::new(0);
static REP_TS_COUNT: AtomicU32 = AtomicU32::new(0);
static REP_IMM_COUNT: AtomicU32 = AtomicU32::new(0);
static UBO_SHADOW_HAS_DIRTY: AtomicBool = AtomicBool::new(false);
static DESC_EPOCH: AtomicU32 = AtomicU32::new(1);
static PERSISTENT_BUF_EPOCH: AtomicU32 = AtomicU32::new(1);
static CACHED_POOL_EPOCH: AtomicU32 = AtomicU32::new(1);
static SLICE_EPOCH: AtomicU32 = AtomicU32::new(1);
static SLICE_CACHE_LIVE: AtomicU32 = AtomicU32::new(0);
static BATCH_GEN: AtomicU32 = AtomicU32::new(1);

#[inline]
pub(crate) fn current_batch_gen() -> u32 {
    BATCH_GEN.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn current_desc_epoch() -> u32 {
    DESC_EPOCH.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn bump_desc_epoch() {
    DESC_EPOCH.fetch_add(1, Ordering::Release);
}

pub(crate) const DESC_HANDLE_LOG_CAP: usize = 1024;

struct DescHandleLog {
    ring: [u64; DESC_HANDLE_LOG_CAP],
    seq: u32,
}

impl DescHandleLog {
    const fn new() -> Self {
        Self { ring: [0u64; DESC_HANDLE_LOG_CAP], seq: 0 }
    }
}

static DESC_HANDLE_SEQ: AtomicU32 = AtomicU32::new(0);
static DESC_HANDLE_LOG: SpinLock<DescHandleLog> = SpinLock::new_ranked(DescHandleLog::new(), "DESC_HANDLE_LOG", 38);

#[inline]
pub(crate) fn current_desc_handle_seq() -> u32 {
    DESC_HANDLE_SEQ.load(Ordering::Acquire)
}

pub(crate) fn note_destroyed_desc_handle(handle: u64) {
    if handle == VK_NULL_HANDLE {
        return;
    }
    let mut log = DESC_HANDLE_LOG.lock();
    let idx = (log.seq as usize) & (DESC_HANDLE_LOG_CAP - 1);
    log.ring[idx] = handle;
    log.seq = log.seq.wrapping_add(1);
    DESC_HANDLE_SEQ.store(log.seq, Ordering::Release);
}

pub(crate) fn collect_destroyed_desc_handles(since_seq: u32, out: &mut [u64]) -> Option<(usize, u32)> {
    let log = DESC_HANDLE_LOG.lock();
    let cur = log.seq;
    let delta = cur.wrapping_sub(since_seq) as usize;
    if delta == 0 {
        return Some((0, cur));
    }
    if delta > DESC_HANDLE_LOG_CAP || delta > out.len() {
        return None;
    }
    for (i, dst) in out.iter_mut().take(delta).enumerate() {
        let idx = (since_seq.wrapping_add(i as u32) as usize) & (DESC_HANDLE_LOG_CAP - 1);
        *dst = log.ring[idx];
    }
    Some((delta, cur))
}

#[inline]
pub(crate) fn current_persistent_buf_epoch() -> u32 {
    PERSISTENT_BUF_EPOCH.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn bump_persistent_buf_epoch() {
    PERSISTENT_BUF_EPOCH.fetch_add(1, Ordering::Release);
}

#[inline]
pub(crate) fn current_cached_pool_epoch() -> u32 {
    CACHED_POOL_EPOCH.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn bump_cached_pool_epoch() {
    CACHED_POOL_EPOCH.fetch_add(1, Ordering::Release);
}

#[inline]
pub(crate) fn current_slice_epoch() -> u32 {
    SLICE_EPOCH.load(Ordering::Acquire)
}

#[inline]
fn bump_slice_epoch() {
    SLICE_EPOCH.fetch_add(1, Ordering::Release);
}

pub(crate) fn take_ubo_shadow_stats() -> (u32, u32) {
    (UBO_SHADOW_HITS.swap(0, Ordering::Relaxed), UBO_SHADOW_MISSES.swap(0, Ordering::Relaxed))
}

pub(crate) fn add_ubo_shadow_hits(hits: u32) {
    if hits > 0 {
        UBO_SHADOW_HITS.fetch_add(hits, Ordering::Relaxed);
    }
}

pub(crate) fn add_ubo_shadow_misses(misses: u32) {
    if misses > 0 {
        UBO_SHADOW_MISSES.fetch_add(misses, Ordering::Relaxed);
    }
}

pub(crate) fn take_gpu_report_stats() -> (u64, u32, u32, u32, u32) {
    (
        GPU_DONE_TICKS.swap(0, Ordering::Relaxed),
        GPU_DONE_COUNT.swap(0, Ordering::Relaxed),
        REP_VAL_COUNT.swap(0, Ordering::Relaxed),
        REP_TS_COUNT.swap(0, Ordering::Relaxed),
        REP_IMM_COUNT.swap(0, Ordering::Relaxed),
    )
}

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
/// Optional `from=<frame>` threshold in `sdmc:/kanso/gpu_sync`: per-draw waits start at `present_count >= from`.
pub(crate) static GPU_SYNC_FROM_FRAME: AtomicU32 = AtomicU32::new(0);

/// Parses `from=<frame>` from `sdmc:/kanso/gpu_sync` whitespace-separated tokens, defaulting to `0`.
pub(crate) fn parse_gpu_sync_from_frame(bytes: &[u8]) -> u32 {
    let Ok(text) = core::str::from_utf8(bytes) else {
        return 0;
    };
    text.split_ascii_whitespace().find_map(|tok| tok.strip_prefix("from=").and_then(|n| n.parse().ok())).unwrap_or(0)
}

/// Whether each draw goes to the GPU on its own now.
pub(crate) fn gpu_sync_each_draw() -> bool {
    GPU_SYNC_EACH_DRAW.load(Ordering::Relaxed)
        && (!GPU_SYNC_AFTER_KEYBOARD.load(Ordering::Relaxed) || KEYBOARD_SHOWN.load(Ordering::Relaxed))
        && crate::ovk_vk::present::present_count() >= GPU_SYNC_FROM_FRAME.load(Ordering::Relaxed)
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

const SLICE_CACHE_CAP: usize = 8192;
const SLICE_BUCKETS: usize = 16384;
const SLICE_EMPTY: u32 = u32::MAX;
const SLICE_DEAD: u32 = u32::MAX;
const SLICE_LARGE_MIN_BYTES: usize = 4096;
const SLICE_READAHEAD_MIN_SZ: usize = 4096;
const SLICE_READAHEAD_MAX_SRC_SZ: usize = 128 * 1024;
const SLICE_READAHEAD_EXTRA: usize = 256 * 1024;
const SLICE_READAHEAD_MAX_TOTAL: usize = 384 * 1024;
const SLICE_BLOCK_BUCKETS: usize = 256;
const SLICE_LINK_BLOCK: u8 = 1;
const SLICE_LINK_CROSS: u8 = 2;
const SLICE_NON_UBO: u8 = 4;

struct SliceCache {
    keys: Vec<u64>,
    ranges: Vec<(u64, u64)>,
    // Upload offset and bytes reserved, including any zero tail (not guest memory).
    allocations: Vec<(u32, u32)>,
    buckets: Vec<u32>,
    used_buckets: Vec<u16>,
    block_heads: Vec<u32>,
    used_blocks: Vec<u8>,
    next_in_block: Vec<u32>,
    link_state: Vec<u8>,
    cross_block_slices: Vec<u32>,
    large_slices: Vec<u32>,
    large_min_addr: u64,
    large_max_end: u64,
    live_count: usize,
    min_addr: u64,
    max_end: u64,
}

impl SliceCache {
    const fn new() -> Self {
        Self {
            keys: Vec::new(),
            ranges: Vec::new(),
            allocations: Vec::new(),
            buckets: Vec::new(),
            used_buckets: Vec::new(),
            block_heads: Vec::new(),
            used_blocks: Vec::new(),
            next_in_block: Vec::new(),
            link_state: Vec::new(),
            cross_block_slices: Vec::new(),
            large_slices: Vec::new(),
            large_min_addr: u64::MAX,
            large_max_end: 0,
            live_count: 0,
            min_addr: u64::MAX,
            max_end: 0,
        }
    }

    fn new_preallocated() -> Self {
        Self {
            keys: Vec::with_capacity(SLICE_CACHE_CAP),
            ranges: Vec::with_capacity(SLICE_CACHE_CAP),
            allocations: Vec::with_capacity(SLICE_CACHE_CAP),
            buckets: vec![SLICE_EMPTY; SLICE_BUCKETS],
            used_buckets: Vec::with_capacity(SLICE_CACHE_CAP),
            block_heads: vec![SLICE_EMPTY; SLICE_BLOCK_BUCKETS],
            used_blocks: Vec::with_capacity(SLICE_BLOCK_BUCKETS),
            next_in_block: Vec::with_capacity(SLICE_CACHE_CAP),
            link_state: Vec::with_capacity(SLICE_CACHE_CAP),
            cross_block_slices: Vec::new(),
            large_slices: Vec::new(),
            large_min_addr: u64::MAX,
            large_max_end: 0,
            live_count: 0,
            min_addr: u64::MAX,
            max_end: 0,
        }
    }

    fn ensure_allocated(&mut self) {
        if self.buckets.is_empty() {
            self.keys.reserve(SLICE_CACHE_CAP);
            self.ranges.reserve(SLICE_CACHE_CAP);
            self.allocations.reserve(SLICE_CACHE_CAP);
            self.next_in_block.reserve(SLICE_CACHE_CAP);
            self.link_state.reserve(SLICE_CACHE_CAP);
            self.used_buckets.reserve(SLICE_CACHE_CAP);
            self.used_blocks.reserve(SLICE_BLOCK_BUCKETS);
            self.buckets = vec![SLICE_EMPTY; SLICE_BUCKETS];
            self.block_heads = vec![SLICE_EMPTY; SLICE_BLOCK_BUCKETS];
        }
    }

    #[inline(always)]
    fn hash_addr(addr: u64) -> usize {
        ((addr.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 50) as usize) & (SLICE_BUCKETS - 1)
    }

    #[inline(always)]
    fn hash_block(blk: u64) -> usize {
        ((blk.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize) & (SLICE_BLOCK_BUCKETS - 1)
    }

    fn link_entry(&mut self, idx: usize, addr: u64, end: u64) {
        if end > addr && (addr >> 16) == ((end - 1) >> 16) {
            if (self.link_state[idx] & SLICE_LINK_BLOCK) == 0 {
                let b = Self::hash_block(addr >> 16);
                if self.block_heads[b] == SLICE_EMPTY {
                    self.used_blocks.push(b as u8);
                }
                self.next_in_block[idx] = self.block_heads[b];
                self.block_heads[b] = idx as u32;
                self.link_state[idx] |= SLICE_LINK_BLOCK;
            }
        } else if (self.link_state[idx] & SLICE_LINK_CROSS) == 0 {
            self.cross_block_slices.push(idx as u32);
            self.link_state[idx] |= SLICE_LINK_CROSS;
        }
    }

    #[cfg(test)]
    fn get(&mut self, addr: u64, size: usize, align: usize, reserve: usize) -> Option<usize> {
        self.get_mut_mark(addr, size, align, reserve, false)
    }

    fn get_mut_mark(
        &mut self,
        addr: u64,
        size: usize,
        align: usize,
        reserve: usize,
        mark_non_ubo: bool,
    ) -> Option<usize> {
        if self.live_count == 0 || self.buckets.is_empty() {
            return None;
        }
        let mut pos = Self::hash_addr(addr);
        loop {
            let slot = self.buckets[pos];
            if slot == SLICE_EMPTY {
                break;
            }
            let idx = slot as usize;
            if self.keys[idx] == addr {
                let (off, allocated) = self.allocations[idx];
                if off == SLICE_DEAD || (allocated as usize) < reserve {
                    return None;
                }
                let (start, end) = self.ranges[idx];
                let copied = end.saturating_sub(start);
                // A larger payload is not a valid substitute for a shorter, zero-padded uniform.
                if reserve > size && copied != size as u64 {
                    return None;
                }
                if copied >= size as u64 && (align <= 1 || (off as usize).is_multiple_of(align)) {
                    if mark_non_ubo && (self.link_state[idx] & SLICE_NON_UBO) == 0 {
                        self.link_state[idx] |= SLICE_NON_UBO;
                    }
                    return Some(off as usize);
                }
                return None;
            }
            pos = (pos + 1) & (SLICE_BUCKETS - 1);
        }
        // Sub-range containment hit for large uploaded ring buffers bound at advancing sub-offsets.
        if size > 0 && reserve <= size && !self.large_slices.is_empty() && addr >= self.large_min_addr {
            let req_end = addr.saturating_add(size as u64);
            if req_end <= self.large_max_end {
                let req_align = if align > 1 { align } else { 1usize << (addr.trailing_zeros().min(4)) };
                for &idx in &self.large_slices {
                    let i = idx as usize;
                    let (off, _) = self.allocations[i];
                    if off == SLICE_DEAD {
                        continue;
                    }
                    let (start, end) = self.ranges[i];
                    if start <= addr && req_end <= end {
                        let cand_off = (off as usize) + (addr - start) as usize;
                        if req_align <= 1 || cand_off.is_multiple_of(req_align) {
                            if mark_non_ubo && (self.link_state[i] & SLICE_NON_UBO) == 0 {
                                self.link_state[i] |= SLICE_NON_UBO;
                            }
                            return Some(cand_off);
                        }
                    }
                }
            }
        }
        None
    }

    fn insert(&mut self, addr: u64, size: usize, offset: usize, reserve: usize, is_non_ubo: bool) {
        if size == 0 || offset >= SLICE_DEAD as usize {
            return;
        }
        self.ensure_allocated();
        let allocation = (offset as u32, size.max(reserve) as u32);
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
                self.allocations.push(allocation);
                self.next_in_block.push(SLICE_EMPTY);
                self.link_state.push(if is_non_ubo { SLICE_NON_UBO } else { 0 });
                self.buckets[pos] = idx;
                self.used_buckets.push(pos as u16);
                self.live_count += 1;
                SLICE_CACHE_LIVE.store(self.live_count as u32, Ordering::Relaxed);
                self.min_addr = self.min_addr.min(addr);
                self.max_end = self.max_end.max(end);
                if size >= SLICE_LARGE_MIN_BYTES {
                    self.large_slices.push(idx);
                    self.large_min_addr = self.large_min_addr.min(addr);
                    self.large_max_end = self.large_max_end.max(end);
                }
                self.link_entry(idx as usize, addr, end);
                return;
            }
            let idx = slot as usize;
            if self.keys[idx] == addr {
                let was_live = self.allocations[idx].0 != SLICE_DEAD;
                if !was_live {
                    self.live_count += 1;
                    SLICE_CACHE_LIVE.store(self.live_count as u32, Ordering::Relaxed);
                } else {
                    if (self.link_state[idx] & SLICE_NON_UBO) != 0 {
                        bump_slice_epoch();
                    }
                }
                if is_non_ubo {
                    self.link_state[idx] |= SLICE_NON_UBO;
                } else {
                    self.link_state[idx] &= !SLICE_NON_UBO;
                }
                self.ranges[idx] = (addr, end);
                self.allocations[idx] = allocation;
                self.min_addr = self.min_addr.min(addr);
                self.max_end = self.max_end.max(end);
                if size >= SLICE_LARGE_MIN_BYTES {
                    self.large_min_addr = self.large_min_addr.min(addr);
                    self.large_max_end = self.large_max_end.max(end);
                    if !self.large_slices.contains(&slot) {
                        self.large_slices.push(slot);
                    }
                }
                self.link_entry(idx, addr, end);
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
        let prev_live = self.live_count;
        let _ = prev_live;
        let mut hit_non_ubo = false;
        let b0 = addr >> 16;
        let b1 = end.saturating_sub(1) >> 16;
        if (b1 - b0) < SLICE_BLOCK_BUCKETS as u64 && !self.block_heads.is_empty() {
            for b in b0..=b1 {
                let hb = Self::hash_block(b);
                let mut prev = SLICE_EMPTY;
                let mut cur = self.block_heads[hb];
                while cur != SLICE_EMPTY {
                    let i = cur as usize;
                    let next = self.next_in_block[i];
                    let dead = self.allocations[i].0 == SLICE_DEAD;
                    let hit = !dead && self.ranges[i].0 < end && addr < self.ranges[i].1;
                    if hit {
                        if (self.link_state[i] & SLICE_NON_UBO) != 0 {
                            hit_non_ubo = true;
                        }
                        self.ranges[i] = (0, 0);
                        self.allocations[i].0 = SLICE_DEAD;
                        self.live_count -= 1;
                    }
                    if dead || hit {
                        if prev == SLICE_EMPTY {
                            self.block_heads[hb] = next;
                        } else {
                            self.next_in_block[prev as usize] = next;
                        }
                        self.next_in_block[i] = SLICE_EMPTY;
                        self.link_state[i] &= !(SLICE_LINK_BLOCK | SLICE_NON_UBO);
                    } else {
                        prev = cur;
                    }
                    cur = next;
                }
            }
            let mut k = 0usize;
            while k < self.cross_block_slices.len() {
                let i = self.cross_block_slices[k] as usize;
                let dead = self.allocations[i].0 == SLICE_DEAD;
                let hit = !dead && self.ranges[i].0 < end && addr < self.ranges[i].1;
                if hit {
                    if (self.link_state[i] & SLICE_NON_UBO) != 0 {
                        hit_non_ubo = true;
                    }
                    self.ranges[i] = (0, 0);
                    self.allocations[i].0 = SLICE_DEAD;
                    self.live_count -= 1;
                }
                if dead || hit {
                    self.link_state[i] &= !(SLICE_LINK_CROSS | SLICE_NON_UBO);
                    self.cross_block_slices.swap_remove(k);
                } else {
                    k += 1;
                }
            }
        } else {
            for (i, r) in self.ranges.iter_mut().enumerate() {
                if self.allocations[i].0 != SLICE_DEAD && r.0 < end && addr < r.1 {
                    if (self.link_state[i] & SLICE_NON_UBO) != 0 {
                        hit_non_ubo = true;
                    }
                    *r = (0, 0);
                    self.allocations[i].0 = SLICE_DEAD;
                    self.link_state[i] &= !SLICE_NON_UBO;
                    self.live_count -= 1;
                }
            }
        }
        if self.live_count == 0 {
            self.min_addr = u64::MAX;
            self.max_end = 0;
        }
        SLICE_CACHE_LIVE.store(self.live_count as u32, Ordering::Relaxed);
        if hit_non_ubo {
            bump_slice_epoch();
        }
    }

    fn clear(&mut self) {
        if self.keys.is_empty() && self.live_count == 0 {
            return;
        }
        self.keys.clear();
        self.ranges.clear();
        self.allocations.clear();
        self.next_in_block.clear();
        self.link_state.clear();
        self.cross_block_slices.clear();
        self.large_slices.clear();
        self.large_min_addr = u64::MAX;
        self.large_max_end = 0;
        if !self.buckets.is_empty() {
            if self.used_buckets.len() < SLICE_BUCKETS / 4 {
                for &pos in &self.used_buckets {
                    self.buckets[pos as usize] = SLICE_EMPTY;
                }
            } else {
                self.buckets.fill(SLICE_EMPTY);
            }
        }
        self.used_buckets.clear();
        if !self.block_heads.is_empty() {
            if self.used_blocks.len() < SLICE_BLOCK_BUCKETS / 2 {
                for &b in &self.used_blocks {
                    self.block_heads[b as usize] = SLICE_EMPTY;
                }
            } else {
                self.block_heads.fill(SLICE_EMPTY);
            }
        }
        self.used_blocks.clear();
        self.live_count = 0;
        SLICE_CACHE_LIVE.store(0, Ordering::Relaxed);
        self.min_addr = u64::MAX;
        self.max_end = 0;
        bump_slice_epoch();
    }
}

const POOL_FLAG_CPU_UNCACHED: i32 = 0x2;
pub(crate) const STATIC_BUF_MIN_BYTES: usize = 64;
const STATIC_BUF_CAP: usize = 32768;
const STATIC_PROBE_THRESHOLD: u32 = 8;
const STATIC_PROBE_STRIDE_THRESHOLD: u32 = 32;
const STATIC_PROBE_STRIDE: u32 = 64;
const STATIC_FULL_RECHECK_PERIOD: u32 = 256;
const STATIC_DYNAMIC_CHURN_LIMIT: u8 = 2;
const STATIC_BUCKETS: usize = 65536;
const STATIC_EMPTY: u32 = u32::MAX;
const CONST_SLAB_MIN_BYTES: usize = 4 * 1024 * 1024;

struct ConstSlab {
    buf: VkBuffer,
    mem: VkDeviceMemory,
    ptr: *mut u8,
    cap: usize,
    off: usize,
}

unsafe impl Send for ConstSlab {}

#[derive(Copy, Clone, Default)]
struct StaticBufEntry {
    gpu_addr: u64,
    end: u64,
    len: usize,
    hash: u64,
    probe_hash: u64,
    stable_hits: u32,
    last_batch: u32,
    churn_count: u8,
    dynamic: bool,
    synced: bool,
    live: bool,
    vk_buf: VkBuffer,
    poff: u64,
}

struct StaticBufCache {
    entries: Vec<StaticBufEntry>,
    buckets: Vec<u32>,
    batch_synced_gen: u32,
    batch_synced_large: Vec<u32>,
    live_count: usize,
    min_addr: u64,
    max_end: u64,
    block_bloom: [u64; 64],
    bloom_overflow: bool,
}

unsafe impl Send for StaticBufCache {}

impl StaticBufCache {
    #[inline(always)]
    fn block_bit(blk: u64) -> (usize, u64) {
        let h = (blk.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52) as usize;
        ((h >> 6) & 63, 1u64 << (h & 63))
    }

    fn track_range(&mut self, addr: u64, end: u64) {
        self.min_addr = self.min_addr.min(addr);
        self.max_end = self.max_end.max(end);
        if self.bloom_overflow || end <= addr {
            return;
        }
        let first = addr >> 16;
        let last = end.saturating_sub(1) >> 16;
        if last.saturating_sub(first) > 128 {
            self.bloom_overflow = true;
            return;
        }
        for blk in first..=last {
            let (word, bit) = Self::block_bit(blk);
            self.block_bloom[word] |= bit;
        }
    }

    fn may_overlap_blocks(&self, addr: u64, end: u64) -> bool {
        if self.bloom_overflow || end <= addr {
            return true;
        }
        let first = addr >> 16;
        let last = end.saturating_sub(1) >> 16;
        if last.saturating_sub(first) > 64 {
            return true;
        }
        for blk in first..=last {
            let (word, bit) = Self::block_bit(blk);
            if (self.block_bloom[word] & bit) != 0 {
                return true;
            }
        }
        false
    }

    /// A matching guest hash does not prove the mirror still holds the data:
    /// another buffer can have reused part of the same pool since the copy.
    fn note_mirror_write(&mut self, addr: u64, size: usize) {
        if size == 0 || self.live_count == 0 {
            return;
        }
        let end = addr.saturating_add(size as u64);
        if end <= self.min_addr || addr >= self.max_end {
            return;
        }
        for e in &mut self.entries {
            if e.synced && e.gpu_addr != addr && e.gpu_addr < end && addr < e.end {
                e.synced = false;
            }
        }
    }

    const fn new() -> Self {
        Self {
            entries: Vec::new(),
            buckets: Vec::new(),
            batch_synced_gen: 0,
            batch_synced_large: Vec::new(),
            live_count: 0,
            min_addr: u64::MAX,
            max_end: 0,
            block_bloom: [0; 64],
            bloom_overflow: false,
        }
    }

    fn ensure_allocated(&mut self) {
        if self.buckets.is_empty() {
            self.entries.reserve(STATIC_BUF_CAP);
            self.buckets = vec![STATIC_EMPTY; STATIC_BUCKETS];
        }
    }

    #[inline(always)]
    fn hash_key(addr: u64) -> usize {
        ((addr.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as usize) & (STATIC_BUCKETS - 1)
    }

    fn find_slot(&self, addr: u64) -> Option<usize> {
        if self.live_count == 0 || self.buckets.is_empty() {
            return None;
        }
        let mut pos = Self::hash_key(addr);
        loop {
            let slot = self.buckets[pos];
            if slot == STATIC_EMPTY {
                return None;
            }
            let idx = slot as usize;
            if self.entries[idx].gpu_addr == addr {
                return if self.entries[idx].live { Some(idx) } else { None };
            }
            pos = (pos + 1) & (STATIC_BUCKETS - 1);
        }
    }

    fn get_mut_live(&mut self, addr: u64) -> Option<&mut StaticBufEntry> {
        let idx = self.find_slot(addr)?;
        Some(&mut self.entries[idx])
    }

    fn compact_evict(&mut self, cur_batch: u32) -> bool {
        let mut evicted_synced = false;
        self.entries.retain(|e| {
            let keep = e.live
                && ((e.synced && e.vk_buf != VK_NULL_HANDLE)
                    || cur_batch.wrapping_sub(e.last_batch) <= 1
                    || (e.dynamic && cur_batch.wrapping_sub(e.last_batch) <= 8));
            if !keep && e.synced {
                evicted_synced = true;
            }
            keep
        });
        if self.entries.len() >= (STATIC_BUF_CAP * 3) / 4 {
            let mut ages: Vec<u32> = self.entries.iter().map(|e| cur_batch.wrapping_sub(e.last_batch)).collect();
            ages.sort_unstable();
            let cutoff = ages[ages.len() / 2];
            if ages[0] < cutoff {
                self.entries.retain(|e| {
                    let keep = cur_batch.wrapping_sub(e.last_batch) < cutoff;
                    if !keep && e.synced {
                        evicted_synced = true;
                    }
                    keep
                });
            }
            if self.entries.len() >= (STATIC_BUF_CAP * 3) / 4 {
                let target = STATIC_BUF_CAP / 2;
                let synced_total = self.entries.iter().filter(|e| e.synced && e.vk_buf != VK_NULL_HANDLE).count();
                let other_total = self.entries.len().saturating_sub(synced_total);
                let other_budget = target.saturating_sub(synced_total);
                let skip_other = other_total.saturating_sub(other_budget);
                let mut kept_synced = 0usize;
                let mut seen_other = 0usize;
                self.entries.retain(|e| {
                    let is_s = e.synced && e.vk_buf != VK_NULL_HANDLE;
                    let keep = if is_s {
                        if kept_synced < target {
                            kept_synced += 1;
                            true
                        } else {
                            false
                        }
                    } else {
                        let k = seen_other >= skip_other;
                        seen_other += 1;
                        k
                    };
                    if !keep && e.synced {
                        evicted_synced = true;
                    }
                    keep
                });
            }
        }
        self.ensure_allocated();
        self.buckets.fill(STATIC_EMPTY);
        self.live_count = 0;
        self.min_addr = u64::MAX;
        self.max_end = 0;
        self.block_bloom = [0; 64];
        self.bloom_overflow = false;
        self.batch_synced_large.clear();
        self.batch_synced_gen = 0;
        for idx in 0..self.entries.len() {
            let addr = self.entries[idx].gpu_addr;
            let end = self.entries[idx].end;
            let mut pos = Self::hash_key(addr);
            while self.buckets[pos] != STATIC_EMPTY {
                pos = (pos + 1) & (STATIC_BUCKETS - 1);
            }
            self.buckets[pos] = idx as u32;
            self.live_count += 1;
            self.track_range(addr, end);
        }
        evicted_synced
    }

    fn upsert(&mut self, entry: StaticBufEntry) {
        if self.entries.len() >= STATIC_BUF_CAP && self.find_slot(entry.gpu_addr).is_none() {
            // Compact stale transient entries before capacity starves promoted buffers.
            if self.compact_evict(entry.last_batch) {
                bump_persistent_buf_epoch();
            }
        }
        let (addr, end) = (entry.gpu_addr, entry.end);
        self.ensure_allocated();
        let mut pos = Self::hash_key(addr);
        loop {
            let slot = self.buckets[pos];
            if slot == STATIC_EMPTY {
                if self.entries.len() >= STATIC_BUF_CAP {
                    return;
                }
                let idx = self.entries.len() as u32;
                self.entries.push(entry);
                self.buckets[pos] = idx;
                self.live_count += 1;
                self.track_range(addr, end);
                return;
            }
            let idx = slot as usize;
            if self.entries[idx].gpu_addr == addr {
                if !self.entries[idx].live {
                    self.live_count += 1;
                }
                self.entries[idx] = entry;
                self.track_range(addr, end);
                return;
            }
            pos = (pos + 1) & (STATIC_BUCKETS - 1);
        }
    }

    fn invalidate_range(&mut self, addr: u64, size: usize) {
        if size == 0 || self.live_count == 0 {
            return;
        }
        let end = addr.saturating_add(size as u64);
        if end <= self.min_addr || addr >= self.max_end || !self.may_overlap_blocks(addr, end) {
            return;
        }
        let before = self.live_count;
        for e in self.entries.iter_mut() {
            if e.live && e.gpu_addr < end && addr < e.end {
                e.live = false;
                e.synced = false;
                e.stable_hits = 0;
                e.churn_count = 0;
                e.dynamic = false;
                e.vk_buf = VK_NULL_HANDLE;
                self.live_count -= 1;
            }
        }
        if self.live_count < before {
            bump_persistent_buf_epoch();
        }
        if self.live_count == 0 {
            self.min_addr = u64::MAX;
            self.max_end = 0;
            self.block_bloom = [0; 64];
            self.bloom_overflow = false;
        }
    }

    fn note_batch_synced(&mut self, batch: u32, idx: u32) {
        if self.entries.get(idx as usize).is_none_or(|e| e.len < SLICE_LARGE_MIN_BYTES) {
            return;
        }
        if self.batch_synced_gen != batch {
            self.batch_synced_large.clear();
            self.batch_synced_gen = batch;
        }
        if !self.batch_synced_large.contains(&idx) {
            self.batch_synced_large.push(idx);
        }
    }

    fn find_containing_in_batch(
        &self,
        batch: u32,
        gpu_addr: u64,
        len: usize,
        align: usize,
    ) -> Option<(VkBuffer, u64, usize, Option<u32>)> {
        if self.batch_synced_gen != batch || self.batch_synced_large.is_empty() || len == 0 {
            return None;
        }
        let req_end = gpu_addr.saturating_add(len as u64);
        for &idx in &self.batch_synced_large {
            let e = &self.entries[idx as usize];
            if e.live
                && e.synced
                && e.last_batch == batch
                && e.vk_buf != VK_NULL_HANDLE
                && e.gpu_addr <= gpu_addr
                && req_end <= e.end
            {
                let cand_off = e.poff + (gpu_addr - e.gpu_addr);
                if align <= 1 || (cand_off as usize).is_multiple_of(align) {
                    let rem_len = (e.end - gpu_addr) as usize;
                    return Some((e.vk_buf, cand_off, rem_len, static_valid_until(batch, idx as usize, e.stable_hits)));
                }
            }
        }
        None
    }

    fn clear(&mut self) {
        self.entries.clear();
        if !self.buckets.is_empty() {
            self.buckets.fill(STATIC_EMPTY);
        }
        self.batch_synced_large.clear();
        self.batch_synced_gen = 0;
        self.live_count = 0;
        self.min_addr = u64::MAX;
        self.max_end = 0;
        self.block_bloom = [0; 64];
        self.bloom_overflow = false;
    }
}

const UBO_SHADOW_CAP: usize = 32;
const UBO_SHADOW_MAX_BYTES: usize = 65536;
const UBO_UPD_PAGE_CAP: usize = 32;

struct UboShadowEntry {
    addr: u64,
    end: u64,
    data: Vec<u8>,
    dp_base: *mut u8,
    dirty_start: usize,
    dirty_end: usize,
    valid: bool,
    last_use: u32,
    last_upload_off: usize,
    last_upload_rel: usize,
    last_upload_len: usize,
    last_upload_reserve: usize,
}

impl UboShadowEntry {
    unsafe fn flush_dp(&mut self) {
        if self.valid && !self.dp_base.is_null() && self.dirty_end > self.dirty_start {
            let end = self.dirty_end.min(self.data.len());
            if end > self.dirty_start {
                core::ptr::copy_nonoverlapping(
                    self.data.as_ptr().add(self.dirty_start),
                    self.dp_base.add(self.dirty_start),
                    end - self.dirty_start,
                );
            }
        }
        self.dirty_start = usize::MAX;
        self.dirty_end = 0;
    }
}

struct UboShadowCache {
    entries: Vec<UboShadowEntry>,
    valid_count: usize,
    use_seq: u32,
    last_hits: [usize; 2],
    upd_pages: [u64; UBO_UPD_PAGE_CAP],
    upd_page_len: usize,
    upd_page_next: usize,
    upd_page_bloom: u64,
    shadow_page_bloom: u64,
}

impl UboShadowCache {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
            valid_count: 0,
            use_seq: 0,
            last_hits: [usize::MAX; 2],
            upd_pages: [0; UBO_UPD_PAGE_CAP],
            upd_page_len: 0,
            upd_page_next: 0,
            upd_page_bloom: 0,
            shadow_page_bloom: 0,
        }
    }

    #[inline(always)]
    fn page_bit(addr: u64) -> u64 {
        1u64 << (((addr >> 16).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) & 63)
    }

    /// Record the 64 KiB page of an address updated via `UpdateUbo` so transient CPU-ring UBOs do not thrash the shadow cache.
    fn note_ubo_upd_addr(&mut self, addr: u64) {
        if addr == 0 {
            return;
        }
        let page = addr >> 16;
        self.upd_page_bloom |= Self::page_bit(addr);
        if self.upd_pages[..self.upd_page_len].contains(&page) {
            return;
        }
        if self.upd_page_len < UBO_UPD_PAGE_CAP {
            self.upd_pages[self.upd_page_len] = page;
            self.upd_page_len += 1;
        } else {
            self.upd_pages[self.upd_page_next] = page;
            self.upd_page_next = (self.upd_page_next + 1) % UBO_UPD_PAGE_CAP;
        }
    }

    #[inline]
    fn is_ubo_upd_addr(&self, addr: u64) -> bool {
        addr != 0
            && (self.upd_page_bloom & Self::page_bit(addr)) != 0
            && self.upd_pages[..self.upd_page_len].contains(&(addr >> 16))
    }

    unsafe fn flush_all(&mut self) {
        if !UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed) {
            return;
        }
        for e in &mut self.entries {
            e.flush_dp();
        }
        UBO_SHADOW_HAS_DIRTY.store(false, Ordering::Relaxed);
    }

    unsafe fn flush_overlapping(&mut self, addr: u64, size: usize) {
        if !UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed) || self.valid_count == 0 || size == 0 {
            return;
        }
        let end = addr.saturating_add(size as u64);
        let mut still_dirty = false;
        for e in &mut self.entries {
            if e.valid && e.dirty_end > e.dirty_start {
                if e.addr < end && addr < e.end {
                    e.flush_dp();
                } else {
                    still_dirty = true;
                }
            }
        }
        if !still_dirty {
            UBO_SHADOW_HAS_DIRTY.store(false, Ordering::Relaxed);
        }
    }

    unsafe fn clear(&mut self) {
        self.flush_all();
        for e in &mut self.entries {
            e.valid = false;
            e.dp_base = null_mut();
            e.last_upload_off = usize::MAX;
        }
        self.valid_count = 0;
        self.last_hits = [usize::MAX; 2];
        self.shadow_page_bloom = 0;
    }

    unsafe fn invalidate_range(&mut self, addr: u64, size: usize) {
        if self.valid_count == 0 || size == 0 {
            return;
        }
        let end = addr.saturating_add(size as u64);
        for e in &mut self.entries {
            if e.valid && e.addr < end && addr < e.end {
                e.flush_dp();
                e.valid = false;
                e.dp_base = null_mut();
                e.last_upload_off = usize::MAX;
                self.valid_count -= 1;
            }
        }
    }

    fn find_covering_mut(&mut self, addr: u64, size: usize) -> Option<&mut UboShadowEntry> {
        if self.valid_count == 0 || addr == 0 || size == 0 || (self.shadow_page_bloom & Self::page_bit(addr)) == 0 {
            return None;
        }
        let end = addr.checked_add(size as u64)?;
        let covers = |e: &UboShadowEntry| -> bool {
            e.valid && e.addr <= addr && end <= e.end && e.data.len() == (e.end - e.addr) as usize
        };
        let mut hit = None;
        for &cand in &self.last_hits {
            if let Some(e) = self.entries.get(cand) {
                if covers(e) {
                    hit = Some(cand);
                    break;
                }
            }
        }
        let idx = match hit {
            Some(i) => i,
            None => self.entries.iter().position(covers)?,
        };
        if idx != self.last_hits[0] {
            self.last_hits[1] = self.last_hits[0];
            self.last_hits[0] = idx;
        }
        self.use_seq = self.use_seq.wrapping_add(1);
        self.entries[idx].last_use = self.use_seq;
        Some(&mut self.entries[idx])
    }

    fn has_overlap(&self, addr: u64, size: usize) -> bool {
        if self.valid_count == 0 || size == 0 {
            return false;
        }
        let end = addr.saturating_add(size as u64);
        self.entries.iter().any(|e| e.valid && e.addr < end && addr < e.end)
    }

    fn get(&mut self, addr: u64, size: usize) -> Option<&[u8]> {
        let e = self.find_covering_mut(addr, size)?;
        let off = (addr - e.addr) as usize;
        Some(&e.data[off..off + size])
    }

    unsafe fn alloc_slot(&mut self, addr: u64, end: u64, size: usize) -> &mut UboShadowEntry {
        for e in &mut self.entries {
            if e.valid && e.addr != addr && e.addr < end && addr < e.end {
                e.flush_dp();
                e.valid = false;
                e.dp_base = null_mut();
                e.last_upload_off = usize::MAX;
                self.valid_count -= 1;
            }
        }
        let idx = if let Some(i) = self.entries.iter().position(|e| e.addr == addr) {
            i
        } else if let Some(i) = self.entries.iter().position(|e| !e.valid) {
            i
        } else if self.entries.len() < UBO_SHADOW_CAP {
            self.entries.push(UboShadowEntry {
                addr,
                end,
                data: Vec::new(),
                dp_base: null_mut(),
                dirty_start: usize::MAX,
                dirty_end: 0,
                valid: false,
                last_use: 0,
                last_upload_off: usize::MAX,
                last_upload_rel: 0,
                last_upload_len: 0,
                last_upload_reserve: 0,
            });
            self.entries.len() - 1
        } else {
            self.entries.iter().enumerate().min_by_key(|(_, e)| e.last_use).map(|(i, _)| i).unwrap_or(0)
        };
        self.entries[idx].flush_dp();
        self.use_seq = self.use_seq.wrapping_add(1);
        let seq = self.use_seq;
        let e = &mut self.entries[idx];
        e.addr = addr;
        e.end = end;
        e.dp_base = null_mut();
        e.dirty_start = usize::MAX;
        e.dirty_end = 0;
        e.last_use = seq;
        e.last_upload_off = usize::MAX;
        if !e.valid {
            e.valid = true;
            self.valid_count += 1;
        }
        self.shadow_page_bloom |= Self::page_bit(addr) | Self::page_bit(end.saturating_sub(1));
        e.data.clear();
        e.data.reserve(size);
        e
    }

    unsafe fn insert_from_raw(&mut self, addr: u64, size: usize, src: *const u8) -> Option<&[u8]> {
        if addr == 0 || size == 0 || size > UBO_SHADOW_MAX_BYTES || src.is_null() {
            return None;
        }
        let end = addr.checked_add(size as u64)?;
        let e = self.alloc_slot(addr, end, size);
        core::ptr::copy_nonoverlapping(src, e.data.as_mut_ptr(), size);
        e.data.set_len(size);
        Some(&e.data[..size])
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
    ubo_shadows: UboShadowCache,
    batch_gen: u32,
    const_slabs: Vec<ConstSlab>,
    static_bufs: StaticBufCache,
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
            ubo_shadows: UboShadowCache::new(),
            batch_gen: 1,
            const_slabs: Vec::new(),
            static_bufs: StaticBufCache::new(),
        }
    }
}

#[inline(always)]
fn sync_upload_remaining(ws: &WorkBufState) {
    UPLOAD_REMAINING.store(ws.upload_limit.saturating_sub(ws.upload_off), Ordering::Relaxed);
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

fn try_work_lock() -> bool {
    let locked = WORK_LOCK.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok();
    #[cfg(test)]
    if locked {
        crate::prof::rank_push("WORK_LOCK", 10);
    }
    locked
}

pub fn work_unlock() {
    WORK_LOCK.store(false, Ordering::Release);
    #[cfg(test)]
    crate::prof::rank_pop("WORK_LOCK", 10);
}

pub fn invalidate_slice_cache() {
    let mut ws = WORK_STATE.lock();
    ws.slices.clear();
    // SAFETY: `dp_base` pointers inside UboShadowCache come from live pool/guest RAM ranges.
    unsafe { ws.ubo_shadows.clear() };
}

pub(crate) unsafe fn flush_ubo_shadows() {
    if !UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed) {
        return;
    }
    WORK_STATE.lock().ubo_shadows.flush_all();
}

pub(crate) unsafe fn flush_ubo_shadow_range(addr: u64, size: usize) {
    if !UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed) || addr == 0 || size == 0 {
        return;
    }
    WORK_STATE.lock().ubo_shadows.flush_overlapping(addr, size);
}

pub(crate) fn read_ubo_shadow_u32(addr: u64) -> Option<u32> {
    if !UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed) || addr == 0 {
        return None;
    }
    WORK_STATE.lock().ubo_shadows.get(addr, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[cfg(test)]
pub(crate) unsafe fn test_seed_dirty_ubo_shadow(
    start_addr: u64,
    dp: *mut u8,
    cmds: &[kanso_vk::cmd_ir::OvkCmd],
) -> Option<(u64, usize)> {
    let mut ws = WORK_STATE.lock();
    let total_sz: usize = cmds
        .iter()
        .filter_map(|c| match c {
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { size, .. } => Some(*size as usize),
            _ => None,
        })
        .sum();
    apply_sub_run_locked(&mut ws, start_addr, dp, total_sz, cmds)
}

pub(crate) fn invalidate_buffer_range(addr: u64, size: usize) {
    let mut ws = WORK_STATE.lock();
    ws.slices.invalidate_range(addr, size);
    ws.static_bufs.invalidate_range(addr, size);
    // SAFETY: `dp_base` pointers inside UboShadowCache come from live pool/guest RAM ranges.
    unsafe { ws.ubo_shadows.invalidate_range(addr, size) };
}

unsafe fn apply_sub_run_locked(
    ws: &mut WorkBufState,
    start_addr: u64,
    dp: *mut u8,
    total_sz: usize,
    cmds: &[kanso_vk::cmd_ir::OvkCmd],
) -> Option<(u64, usize)> {
    ws.ubo_shadows.note_ubo_upd_addr(start_addr);
    let mut dirty_start = usize::MAX;
    let mut dirty_end = 0usize;
    if let Some(sh) = ws.ubo_shadows.find_covering_mut(start_addr, total_sz) {
        let rel = (start_addr - sh.addr) as usize;
        if sh.dp_base.is_null() && rel == 0 {
            sh.dp_base = dp;
        }
        let mut set_dirty_flag = false;
        let mut off = 0usize;
        for c in cmds {
            let kanso_vk::cmd_ir::OvkCmd::UpdateUbo { size, data, .. } = c else {
                break;
            };
            let sz = (*size as usize).min(data.len());
            let src_slice = &data[..sz];
            let sh_slice = &mut sh.data[rel + off..rel + off + sz];
            if sh_slice != src_slice {
                sh_slice.copy_from_slice(src_slice);
                if sh.dp_base.is_null() {
                    core::ptr::copy_nonoverlapping(src_slice.as_ptr(), dp.add(off), sz);
                } else {
                    sh.dirty_start = sh.dirty_start.min(rel + off);
                    sh.dirty_end = sh.dirty_end.max(rel + off + sz);
                    set_dirty_flag = true;
                }
                dirty_start = dirty_start.min(off);
                dirty_end = off + sz;
            }
            off += sz;
        }
        if set_dirty_flag {
            UBO_SHADOW_HAS_DIRTY.store(true, Ordering::Relaxed);
        }
        if dirty_end > dirty_start && sh.last_upload_off != usize::MAX {
            let mod_start = rel + dirty_start;
            let mod_end = rel + dirty_end;
            if mod_start < sh.last_upload_rel.saturating_add(sh.last_upload_len) && sh.last_upload_rel < mod_end {
                sh.last_upload_off = usize::MAX;
            }
        }
    } else {
        ws.ubo_shadows.invalidate_range(start_addr, total_sz);
        if total_sz >= 256 && total_sz <= UBO_SHADOW_MAX_BYTES {
            if let Some(end) = start_addr.checked_add(total_sz as u64) {
                let sh = ws.ubo_shadows.alloc_slot(start_addr, end, total_sz);
                let sh_ptr = sh.data.as_mut_ptr();
                let mut off = 0usize;
                for c in cmds {
                    let kanso_vk::cmd_ir::OvkCmd::UpdateUbo { size, data, .. } = c else {
                        break;
                    };
                    let sz = (*size as usize).min(data.len());
                    core::ptr::copy_nonoverlapping(data.as_ptr(), sh_ptr.add(off), sz);
                    off += sz;
                }
                sh.data.set_len(total_sz);
                sh.dp_base = dp;
                sh.dirty_start = 0;
                sh.dirty_end = total_sz;
                UBO_SHADOW_HAS_DIRTY.store(true, Ordering::Relaxed);
            }
        } else {
            let mut off = 0usize;
            for c in cmds {
                let kanso_vk::cmd_ir::OvkCmd::UpdateUbo { size, data, .. } = c else {
                    break;
                };
                let sz = (*size as usize).min(data.len());
                core::ptr::copy_nonoverlapping(data.as_ptr(), dp.add(off), sz);
                off += sz;
            }
        }
        dirty_start = 0;
        dirty_end = total_sz;
    }

    if dirty_end > dirty_start {
        let dirty_addr = start_addr.wrapping_add(dirty_start as u64);
        let dirty_sz = dirty_end - dirty_start;
        ws.slices.invalidate_range(dirty_addr, dirty_sz);
        ws.static_bufs.invalidate_range(dirty_addr, dirty_sz);
        Some((dirty_addr, dirty_sz))
    } else {
        None
    }
}

pub(crate) unsafe fn apply_ubo_updates_locked(
    start_addr: u64,
    dp: *mut u8,
    avail: usize,
    cmds: &[kanso_vk::cmd_ir::OvkCmd],
) -> (usize, Option<(u64, usize)>) {
    if dp.is_null() || avail == 0 {
        return (1, None);
    }
    let mut total_sz = 0usize;
    let mut consumed = 0usize;
    for c in cmds {
        let kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr, size, data } = c else {
            break;
        };
        let sz = (*size as usize).min(data.len());
        if *dst_addr != start_addr.wrapping_add(total_sz as u64) || sz == 0 || total_sz + sz > avail {
            break;
        }
        total_sz += sz;
        consumed += 1;
    }
    if consumed == 0 || total_sz == 0 {
        return (1, None);
    }

    let mut ws = WORK_STATE.lock();
    let dirty = apply_sub_run_locked(&mut ws, start_addr, dp, total_sz, &cmds[..consumed]);
    (consumed, dirty)
}

pub(crate) unsafe fn apply_pool_ubo_updates_locked(
    pool_base: u64,
    pool_end: u64,
    pool_cpu: *mut u8,
    cmds: &[kanso_vk::cmd_ir::OvkCmd],
) -> (usize, Option<(u64, usize)>) {
    if pool_cpu.is_null() || pool_end <= pool_base {
        return (1, None);
    }
    let mut ws = WORK_STATE.lock();
    let mut consumed = 0usize;
    let mut dirty_min = u64::MAX;
    let mut dirty_max = 0u64;
    while consumed < cmds.len() {
        let kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr, size, data } = &cmds[consumed] else {
            break;
        };
        let first_sz = (*size as usize).min(data.len());
        let sub_start = *dst_addr;
        if sub_start < pool_base || first_sz == 0 || sub_start.checked_add(first_sz as u64).is_none_or(|e| e > pool_end)
        {
            break;
        }
        let mut sub_sz = first_sz;
        let mut sub_cnt = 1usize;
        for c in &cmds[consumed + 1..] {
            let kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: a, size: s, data: d } = c else {
                break;
            };
            let sz = (*s as usize).min(d.len());
            if *a != sub_start.wrapping_add(sub_sz as u64)
                || sz == 0
                || a.checked_add(sz as u64).is_none_or(|e| e > pool_end)
            {
                break;
            }
            sub_sz += sz;
            sub_cnt += 1;
        }
        let dp = pool_cpu.add((sub_start - pool_base) as usize);
        if let Some((da, dsz)) =
            apply_sub_run_locked(&mut ws, sub_start, dp, sub_sz, &cmds[consumed..consumed + sub_cnt])
        {
            dirty_min = dirty_min.min(da);
            dirty_max = dirty_max.max(da.saturating_add(dsz as u64));
        }
        consumed += sub_cnt;
    }
    if consumed == 0 {
        return (1, None);
    }
    let dirty = (dirty_max > dirty_min).then(|| (dirty_min, (dirty_max - dirty_min) as usize));
    (consumed, dirty)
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

pub(crate) unsafe fn create_host_buffer(size: VkDeviceSize, usage: u32) -> Option<(VkBuffer, VkDeviceMemory, u32)> {
    let (dev, mp) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.mem_props)
    };
    let cached =
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT | VK_MEMORY_PROPERTY_HOST_CACHED_BIT;
    if let Some((buf, mem)) = create_buffer_with_device(dev, &mp, size, usage, cached) {
        return Some((buf, mem, cached));
    }
    let coherent = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    create_buffer_with_device(dev, &mp, size, usage, coherent).map(|(buf, mem)| (buf, mem, coherent))
}

static LAST_GPU_POOL_IDX: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub(crate) fn lookup_sorted_pool_range(ranges: &[(u64, u64, usize)], gpu_addr: u64) -> Option<(u64, u64, usize)> {
    let pos = ranges.partition_point(|&(base, _, _)| base <= gpu_addr);
    if pos > 0 {
        let entry = ranges[pos - 1];
        if gpu_addr >= entry.0 && gpu_addr < entry.1 {
            return Some(entry);
        }
    }
    None
}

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
    if let Some((base, _, i)) = lookup_sorted_pool_range(&tbl.pool_gpu_ranges, gpu_addr) {
        if let Some(p) = tbl.pools.get_mut(i) {
            if p.in_use && !p.is_virtual && p.gpu_base == base && p.size != 0 {
                LAST_GPU_POOL_IDX.store(i, Ordering::Relaxed);
                let off = (gpu_addr - p.gpu_base) as usize;
                let avail = p.size.saturating_sub(off);
                return Some((&mut **p as *mut OuncePool, off, avail));
            }
        }
    }
    #[cfg(test)]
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

pub(crate) unsafe fn find_pool_range_for_gpu_cached(
    sc: &mut OvkSubmitCtx,
    gpu_addr: u64,
) -> Option<(*mut OuncePool, usize, usize)> {
    if gpu_addr == 0 {
        return None;
    }
    let cur_epoch = crate::ovk_nvn::current_cpu_pool_epoch();
    if let Some(hit) = sc.lookups.as_deref_mut().and_then(|lk| lk.lookup_gpu_pool(gpu_addr, cur_epoch)) {
        return Some(hit);
    }
    let (pool, poff, pavail) = find_pool_range_for_gpu(gpu_addr)?;
    if !(*pool).is_virtual && (*pool).gpu_base != 0 && (*pool).size != 0 {
        if let Some(lk) = sc.lookups.as_deref_mut() {
            lk.insert_gpu_pool(cur_epoch, (*pool).gpu_base, (*pool).gpu_base.saturating_add((*pool).size as u64), pool);
        }
    }
    Some((pool, poff, pavail))
}

pub(crate) unsafe fn ensure_pool_vk_buffer(pool: *mut OuncePool) {
    if pool.is_null() || (*pool).vk_buf != VK_NULL_HANDLE {
        return;
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() || (*pool).size == 0 {
        return;
    }
    let mut usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT
        | VK_BUFFER_USAGE_TRANSFER_DST_BIT
        | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT
        | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;
    if crate::ovk_vk::xfb::enabled() {
        usage |= crate::vk_ffi::VK_BUFFER_USAGE_TRANSFORM_FEEDBACK_BUFFER_BIT_EXT
            | crate::vk_ffi::VK_BUFFER_USAGE_TRANSFORM_FEEDBACK_COUNTER_BUFFER_BIT_EXT;
    }
    if let Some((buf, mem, _)) = create_host_buffer((*pool).size as u64, usage) {
        let mut mapped = null_mut();
        if vkMapMemory(dev, mem, 0, (*pool).size as u64, 0, &mut mapped) == VK_SUCCESS {
            let words = (*pool).size.div_ceil(4096).div_ceil(64);
            let new_words = alloc::vec![0u64; words];
            let old_words = {
                let _tbl = NVN_TABLES.lock();
                let old = core::mem::replace(&mut (*pool).synced_pages, new_words);
                (*pool).synced_pages_len.store(words, Ordering::Release);
                old
            };
            drop(old_words);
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

pub(crate) unsafe fn pool_mark_dirty_pages(pool: *mut OuncePool, off: usize, len: usize) {
    if pool.is_null() || len == 0 || (*pool).synced_pages_len.load(Ordering::Acquire) == 0 {
        return;
    }
    let cleared_any = {
        let _tbl = NVN_TABLES.lock();
        let words = &mut (*pool).synced_pages;
        if words.is_empty() {
            return;
        }
        let first = off >> 12;
        let last = off.saturating_add(len - 1) >> 12;
        let max_pages = words.len() * 64;
        if first >= max_pages {
            return;
        }
        let end = last.min(max_pages - 1);
        let mut cleared = false;
        for p in first..=end {
            let w = p >> 6;
            let bit = 1u64 << (p & 63);
            if (words[w] & bit) != 0 {
                words[w] &= !bit;
                cleared = true;
            }
        }
        cleared
    };
    if cleared_any {
        bump_cached_pool_epoch();
    }
}

pub(crate) unsafe fn pool_sync_pages_locked(pool: *mut OuncePool, poff: usize, len: usize) -> Option<(VkBuffer, u64)> {
    if pool.is_null() || len == 0 || (*pool).cpu.is_null() || poff.saturating_add(len) > (*pool).size {
        return None;
    }
    if (*pool).vk_buf == VK_NULL_HANDLE {
        ensure_pool_vk_buffer(pool);
    }
    if (*pool).vk_buf == VK_NULL_HANDLE || (*pool).mapped.is_null() {
        return None;
    }
    let pool_sz = (*pool).size;
    let first_page = poff >> 12;
    let last_page = (poff + len - 1) >> 12;
    let mut p = first_page;
    while p <= last_page {
        let mut runs = [(0usize, 0usize); 32];
        let mut n_runs = 0usize;
        {
            let _tbl = NVN_TABLES.lock();
            let words = &mut (*pool).synced_pages;
            if words.is_empty() {
                break;
            }
            while p <= last_page && n_runs < runs.len() {
                let w = p >> 6;
                let b = p & 63;
                if w < words.len() && (words[w] & (1u64 << b)) != 0 {
                    p += 1;
                    continue;
                }
                let run_start = p;
                while p <= last_page {
                    let cw = p >> 6;
                    let cb = p & 63;
                    if cw < words.len() {
                        if (words[cw] & (1u64 << cb)) != 0 {
                            break;
                        }
                        words[cw] |= 1u64 << cb;
                    }
                    p += 1;
                }
                let byte_start = run_start << 12;
                let byte_end = (p << 12).min(pool_sz);
                if byte_end > byte_start {
                    runs[n_runs] = (byte_start, byte_end);
                    n_runs += 1;
                }
            }
        }
        for &(byte_start, byte_end) in &runs[..n_runs] {
            core::ptr::copy_nonoverlapping(
                (*pool).cpu.add(byte_start),
                ((*pool).mapped as *mut u8).add(byte_start),
                byte_end - byte_start,
            );
        }
    }
    Some(((*pool).vk_buf, poff as u64))
}

#[inline]
#[cfg(all(target_arch = "aarch64", target_feature = "crc"))]
unsafe fn fast_hash_bytes_crc(data: &[u8]) -> u64 {
    use core::arch::aarch64::{__crc32cb, __crc32cd};
    let (mut c0, mut c1, mut c2, mut c3) = (0x9E37_79B9u32, 0x7F4A_7C15u32, 0x517C_C1B7u32, 0x2722_0A95u32);
    let mut chunks32 = data.chunks_exact(32);
    for c in &mut chunks32 {
        c0 = __crc32cd(c0, u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]));
        c1 = __crc32cd(c1, u64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]));
        c2 = __crc32cd(c2, u64::from_le_bytes([c[16], c[17], c[18], c[19], c[20], c[21], c[22], c[23]]));
        c3 = __crc32cd(c3, u64::from_le_bytes([c[24], c[25], c[26], c[27], c[28], c[29], c[30], c[31]]));
    }
    let mut chunks8 = chunks32.remainder().chunks_exact(8);
    for c in &mut chunks8 {
        c0 = __crc32cd(c0, u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]));
    }
    for &b in chunks8.remainder() {
        c1 = __crc32cb(c1, b);
    }
    let lo = (u64::from(c0) << 32) | u64::from(c1);
    let hi = (u64::from(c2) << 32) | u64::from(c3);
    let x = (lo ^ hi.rotate_left(17) ^ (data.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^ (x >> 33)
}

#[inline]
pub(crate) fn fast_hash_bytes(data: &[u8]) -> u64 {
    #[cfg(all(target_arch = "aarch64", target_feature = "crc"))]
    unsafe {
        fast_hash_bytes_crc(data)
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "crc")))]
    {
        const MUL0: u64 = 0x9E37_79B9_7F4A_7C15;
        const MUL1: u64 = 0xBF58_476D_1CE4_E5B9;
        let (mut h0, mut h1, mut h2, mut h3) = (
            (data.len() as u64).wrapping_mul(MUL0),
            0x94D0_49BB_1331_11EBu64,
            0xD6E8_FEB8_6659_FD93u64,
            0xA5A3_564E_27F8_865Bu64,
        );
        let mut chunks32 = data.chunks_exact(32);
        for c in &mut chunks32 {
            let w0 = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
            let w1 = u64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]);
            let w2 = u64::from_le_bytes([c[16], c[17], c[18], c[19], c[20], c[21], c[22], c[23]]);
            let w3 = u64::from_le_bytes([c[24], c[25], c[26], c[27], c[28], c[29], c[30], c[31]]);
            h0 = (h0 ^ w0).rotate_left(27).wrapping_mul(MUL0);
            h1 = (h1 ^ w1).rotate_left(29).wrapping_mul(MUL1);
            h2 = (h2 ^ w2).rotate_left(31).wrapping_mul(MUL0);
            h3 = (h3 ^ w3).rotate_left(33).wrapping_mul(MUL1);
        }
        let mut chunks8 = chunks32.remainder().chunks_exact(8);
        for c in &mut chunks8 {
            let w = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
            h0 = (h0 ^ w).rotate_left(27).wrapping_mul(MUL0);
        }
        let rem = chunks8.remainder();
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &b) in rem.iter().enumerate() {
                tail |= u64::from(b) << (i * 8);
            }
            h1 = (h1 ^ tail).rotate_left(27).wrapping_mul(MUL1);
        }
        let h = (h0 ^ h1.rotate_left(13) ^ h2.rotate_left(29) ^ h3.rotate_left(47)).wrapping_mul(MUL0);
        h ^ (h >> 33)
    }
}

/// Fast multi-region sample hash for mature and dynamic ring entries in uncached pool memory.
#[inline]
pub(crate) fn probe_hash_bytes(data: &[u8]) -> u64 {
    let len = data.len();
    if len <= 256 {
        return fast_hash_bytes(data);
    }
    let end_off = len - 64;
    let fixed = [0usize, 256, 1024, 4096, 16384, 65536];
    let prop = [len / 4, len / 2, (len * 3) / 4, end_off];
    let mut mixed = (len as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for &off in fixed.iter().chain(prop.iter()) {
        if off + 64 <= len {
            let h = fast_hash_bytes(&data[off..off + 64]);
            mixed = (mixed ^ h).rotate_left(13);
        }
    }
    let x = mixed.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^ (x >> 33)
}

pub(crate) fn invalidate_static_buf_range(addr: u64, size: usize) {
    if addr == 0 || size == 0 {
        return;
    }
    let mut ws = WORK_STATE.lock();
    ws.static_bufs.invalidate_range(addr, size);
    // SAFETY: `dp_base` pointers inside UboShadowCache come from live pool/guest RAM ranges.
    unsafe { ws.ubo_shadows.invalidate_range(addr, size) };
}

pub(crate) unsafe fn alloc_const_buf_locked(
    data: &[u8],
    reserve: usize,
    declared: usize,
) -> Option<(VkBuffer, u64, u64)> {
    let need = align_up_usize(reserve.max(data.len()).max(256), 256);
    {
        let mut ws = WORK_STATE.lock();
        if let Some(slab) = ws.const_slabs.last_mut() {
            if slab.off + need <= slab.cap && !slab.ptr.is_null() {
                let off = slab.off;
                if !data.is_empty() {
                    core::ptr::copy_nonoverlapping(data.as_ptr(), slab.ptr.add(off), data.len());
                }
                slab.off += need;
                let range = crate::ovk_vk::uniform_space::range(data.len(), declared, off, slab.cap);
                return Some((slab.buf, off as u64, range));
            }
        }
    }
    let cap = CONST_SLAB_MIN_BYTES.max(need);
    let dev = OVK_VK.lock().dev;
    let (buf, mem, _) = create_host_buffer(cap as u64, VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT)?;
    let mut mapped = null_mut();
    if vkMapMemory(dev, mem, 0, cap as u64, 0, &mut mapped) != VK_SUCCESS || mapped.is_null() {
        vkDestroyBuffer(dev, buf, null());
        vkFreeMemory(dev, mem, null());
        return None;
    }
    let ptr = mapped as *mut u8;
    core::ptr::write_bytes(ptr, 0, cap);
    if !data.is_empty() {
        core::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    }
    WORK_STATE.lock().const_slabs.push(ConstSlab { buf, mem, ptr, cap, off: need });
    let range = crate::ovk_vk::uniform_space::range(data.len(), declared, 0, cap);
    Some((buf, 0, range))
}

pub(crate) unsafe fn range_overlaps_gpu_writes(sc: &OvkSubmitCtx, addr: u64, len: u64) -> bool {
    if len == 0 {
        return false;
    }
    let end = addr.saturating_add(len);
    if sc.shader_writes.iter().any(|&(wa, wl)| wa < end && addr < wa.saturating_add(wl)) {
        return true;
    }
    if crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) > 0 {
        if end <= crate::ovk_vk::draw::GPU_WRITTEN_MIN.load(Ordering::Acquire)
            || addr >= crate::ovk_vk::draw::GPU_WRITTEN_MAX.load(Ordering::Acquire)
        {
            return false;
        }
        let vk = OVK_VK.lock();
        if vk.gpu_written_ssbos.iter().any(|r| r.overlaps_live(addr, len)) {
            return true;
        }
    }
    false
}

pub(crate) enum PersistentBufResult {
    Hit(VkBuffer, u64, usize, Option<u32>, bool),
    Dynamic,
    Miss,
}

#[inline]
fn static_valid_until(batch: u32, idx: usize, stable_hits: u32) -> Option<u32> {
    if stable_hits < STATIC_PROBE_STRIDE_THRESHOLD {
        return None;
    }
    let rem = (STATIC_PROBE_STRIDE - 1) - (batch.wrapping_add(idx as u32) & (STATIC_PROBE_STRIDE - 1));
    if rem > 0 {
        Some(batch.wrapping_add(rem))
    } else {
        None
    }
}

pub(crate) unsafe fn try_bind_persistent_buf_locked(
    sc: &mut OvkSubmitCtx,
    gpu_addr: u64,
    size: usize,
    align: usize,
) -> PersistentBufResult {
    let Some((pool, poff, pavail)) = find_pool_range_for_gpu_cached(sc, gpu_addr) else {
        return PersistentBufResult::Miss;
    };
    let len = if size == 0 || size > pavail { pavail } else { size };
    if len == 0 || (*pool).cpu.is_null() || (align > 1 && !poff.is_multiple_of(align)) {
        return PersistentBufResult::Miss;
    }
    if ((*pool).flags & POOL_FLAG_CPU_UNCACHED) == 0 {
        // Case A: page-synced sync covers whole 4 KiB pages, so reject if any shader write shares those pages.
        let p_start = poff & !0xFFF;
        let p_end = align_up_usize(poff.saturating_add(len), 4096).min((*pool).size);
        let pg_addr = (*pool).gpu_base.saturating_add(p_start as u64);
        let pg_len = p_end.saturating_sub(p_start) as u64;
        if crate::ovk_vk::draw::range_overlaps_gpu_writes_cached(sc, pg_addr, pg_len) {
            return PersistentBufResult::Miss;
        }
        flush_ubo_shadow_range(pg_addr, pg_len as usize);
        let Some((buf, off)) = pool_sync_pages_locked(pool, poff, len) else {
            return PersistentBufResult::Miss;
        };
        return PersistentBufResult::Hit(buf, off, len, Some(u32::MAX), true);
    }

    if len < STATIC_BUF_MIN_BYTES {
        return PersistentBufResult::Miss;
    }
    if crate::ovk_vk::draw::range_overlaps_gpu_writes_cached(sc, gpu_addr, len as u64) {
        return PersistentBufResult::Miss;
    }
    let (batch, probe_candidate, known_probe, entry_len) = {
        let mut ws = WORK_STATE.lock();
        if UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed) {
            ws.ubo_shadows.flush_overlapping(gpu_addr, len);
        }
        let batch = ws.batch_gen;
        let mut cand = None;
        let mut known_ph = None;
        let mut elen = None;
        if let Some(idx) = ws.static_bufs.find_slot(gpu_addr) {
            let e = &mut ws.static_bufs.entries[idx];
            if e.dynamic {
                return PersistentBufResult::Dynamic;
            }
            if e.last_batch == batch && e.len >= len {
                if e.synced && e.vk_buf != VK_NULL_HANDLE {
                    let valid_until = static_valid_until(batch, idx, e.stable_hits);
                    let synced_len = e.len;
                    return PersistentBufResult::Hit(e.vk_buf, e.poff, synced_len, valid_until, false);
                }
                return PersistentBufResult::Miss;
            }
            if e.len >= len && e.len <= pavail {
                elen = Some(e.len);
                known_ph = Some(e.probe_hash);
                if e.synced && e.vk_buf != VK_NULL_HANDLE {
                    if e.stable_hits >= STATIC_PROBE_STRIDE_THRESHOLD
                        && (batch.wrapping_add(idx as u32) & (STATIC_PROBE_STRIDE - 1)) != 0
                    {
                        e.last_batch = batch;
                        e.stable_hits = e.stable_hits.saturating_add(1);
                        let hit_buf = e.vk_buf;
                        let hit_off = e.poff;
                        let synced_len = e.len;
                        let valid_until = static_valid_until(batch, idx, e.stable_hits);
                        ws.static_bufs.note_batch_synced(batch, idx as u32);
                        return PersistentBufResult::Hit(hit_buf, hit_off, synced_len, valid_until, false);
                    }
                    if e.stable_hits >= STATIC_PROBE_THRESHOLD
                        && (batch.wrapping_add(idx as u32) & (STATIC_FULL_RECHECK_PERIOD - 1)) != 0
                    {
                        cand = Some((e.probe_hash, e.vk_buf, e.poff));
                    }
                }
            }
        }
        if let Some((buf, off, rem_len, valid_until)) =
            ws.static_bufs.find_containing_in_batch(batch, gpu_addr, len, align)
        {
            return PersistentBufResult::Hit(buf, off, rem_len, valid_until, false);
        }
        (batch, cand, known_ph, elen)
    };

    let check_len = entry_len.unwrap_or(len);
    let slice = core::slice::from_raw_parts((*pool).cpu.add(poff), check_len);
    let ph = probe_hash_bytes(slice);
    if let Some((expected_probe, hit_buf, hit_off)) = probe_candidate {
        if ph == expected_probe {
            let mut ws = WORK_STATE.lock();
            if let Some(idx) = ws.static_bufs.find_slot(gpu_addr) {
                let matched = {
                    let e = &mut ws.static_bufs.entries[idx];
                    if e.synced && e.vk_buf == hit_buf && e.len == check_len && e.probe_hash == expected_probe {
                        e.last_batch = batch;
                        e.stable_hits = e.stable_hits.saturating_add(1);
                        Some(static_valid_until(batch, idx, e.stable_hits))
                    } else {
                        None
                    }
                };
                if let Some(valid_until) = matched {
                    ws.static_bufs.note_batch_synced(batch, idx as u32);
                    return PersistentBufResult::Hit(hit_buf, hit_off, check_len, valid_until, false);
                }
            }
        }
    }
    if let Some(prev_ph) = known_probe {
        if prev_ph != ph {
            let mut ws = WORK_STATE.lock();
            let mut is_dyn = false;
            if let Some(e) = ws.static_bufs.get_mut_live(gpu_addr) {
                let new_end = gpu_addr.saturating_add(check_len as u64);
                e.end = new_end;
                e.len = check_len;
                e.probe_hash = ph;
                e.churn_count = e.churn_count.saturating_add(1);
                e.dynamic = e.churn_count >= STATIC_DYNAMIC_CHURN_LIMIT;
                is_dyn = e.dynamic;
                e.stable_hits = 0;
                e.last_batch = batch;
                e.synced = false;
                e.vk_buf = VK_NULL_HANDLE;
                e.poff = poff as u64;
                ws.static_bufs.track_range(gpu_addr, new_end);
            }
            if is_dyn {
                return PersistentBufResult::Dynamic;
            }
            return PersistentBufResult::Miss;
        }
    }

    let h = fast_hash_bytes(slice);
    let (need_sync, hit_buf, hit_off, hit_valid_until) = {
        let mut ws = WORK_STATE.lock();
        if let Some(idx) = ws.static_bufs.find_slot(gpu_addr) {
            let e = &mut ws.static_bufs.entries[idx];
            if e.dynamic {
                return PersistentBufResult::Dynamic;
            }
            if e.stable_hits >= 1 && e.len == check_len && e.hash == h {
                e.probe_hash = ph;
                e.last_batch = batch;
                e.stable_hits = e.stable_hits.saturating_add(1);
                if e.stable_hits >= 2 {
                    if e.synced && e.vk_buf != VK_NULL_HANDLE {
                        let res = (false, e.vk_buf, e.poff, static_valid_until(batch, idx, e.stable_hits));
                        ws.static_bufs.note_batch_synced(batch, idx as u32);
                        res
                    } else {
                        (true, VK_NULL_HANDLE, 0, None)
                    }
                } else {
                    return PersistentBufResult::Miss;
                }
            } else if len > e.len
                && e.stable_hits >= 1
                && e.len > 0
                && e.len <= slice.len()
                && fast_hash_bytes(&slice[..e.len]) == e.hash
            {
                let new_end = gpu_addr.saturating_add(len as u64);
                e.end = new_end;
                e.len = len;
                e.hash = h;
                e.probe_hash = ph;
                e.stable_hits = e.stable_hits.saturating_add(1).max(2);
                e.last_batch = batch;
                e.synced = false;
                e.vk_buf = VK_NULL_HANDLE;
                e.poff = poff as u64;
                ws.static_bufs.track_range(gpu_addr, new_end);
                (true, VK_NULL_HANDLE, 0, None)
            } else {
                let mutated = e.stable_hits >= 1;
                if mutated {
                    e.churn_count = e.churn_count.saturating_add(1);
                    if e.churn_count >= STATIC_DYNAMIC_CHURN_LIMIT {
                        e.dynamic = true;
                    }
                }
                let is_dyn = e.dynamic;
                let new_end = gpu_addr.saturating_add(check_len as u64);
                e.end = new_end;
                e.len = check_len;
                e.hash = h;
                e.probe_hash = ph;
                e.stable_hits = if is_dyn { 0 } else { 1 };
                e.last_batch = batch;
                e.synced = false;
                e.vk_buf = VK_NULL_HANDLE;
                e.poff = poff as u64;
                ws.static_bufs.track_range(gpu_addr, new_end);
                return if is_dyn { PersistentBufResult::Dynamic } else { PersistentBufResult::Miss };
            }
        } else {
            ws.static_bufs.upsert(StaticBufEntry {
                gpu_addr,
                end: gpu_addr.saturating_add(check_len as u64),
                len: check_len,
                hash: h,
                probe_hash: ph,
                stable_hits: 1,
                last_batch: batch,
                churn_count: 0,
                dynamic: false,
                synced: false,
                live: true,
                vk_buf: VK_NULL_HANDLE,
                poff: poff as u64,
            });
            return PersistentBufResult::Miss;
        }
    };
    if !need_sync {
        return PersistentBufResult::Hit(hit_buf, hit_off, check_len, hit_valid_until, false);
    }

    ensure_pool_vk_buffer(pool);
    let vk_buf = (*pool).vk_buf;
    if vk_buf == VK_NULL_HANDLE || (*pool).mapped.is_null() {
        return PersistentBufResult::Miss;
    }
    core::ptr::copy_nonoverlapping((*pool).cpu.add(poff), ((*pool).mapped as *mut u8).add(poff), check_len);

    let mut ws = WORK_STATE.lock();
    ws.static_bufs.note_mirror_write(gpu_addr, check_len);
    if let Some(idx) = ws.static_bufs.find_slot(gpu_addr) {
        let updated = {
            let e = &mut ws.static_bufs.entries[idx];
            if e.len == check_len && e.hash == h && e.last_batch == batch {
                e.vk_buf = vk_buf;
                e.poff = poff as u64;
                e.synced = true;
                true
            } else {
                false
            }
        };
        if updated {
            ws.static_bufs.note_batch_synced(batch, idx as u32);
            return PersistentBufResult::Hit(vk_buf, poff as u64, check_len, None, false);
        }
    }
    PersistentBufResult::Miss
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
    let old_buf = (*pool).vk_buf;
    let had_buf = old_buf != VK_NULL_HANDLE;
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
    if had_buf {
        note_destroyed_desc_handle(old_buf);
        bump_persistent_buf_epoch();
        bump_cached_pool_epoch();
    }
    (*pool).vk_buf = VK_NULL_HANDLE;
    (*pool).vk_mem = VK_NULL_HANDLE;
    (*pool).mapped = null_mut();
    (*pool).vk_sz = 0;
}

pub(crate) fn image_layout_barrier_params(
    old_layout: VkImageLayout,
    new_layout: VkImageLayout,
    aspect: VkImageAspectFlags,
) -> (u32, u32, u32, u32) {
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
    if (aspect & crate::vk_ffi::VK_IMAGE_ASPECT_COLOR_BIT) != 0 {
        if old_layout == VK_IMAGE_LAYOUT_GENERAL {
            src_stage |= VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
            src_access |= crate::vk_ffi::VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
        }
        if new_layout == VK_IMAGE_LAYOUT_GENERAL {
            dst_stage |= VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
            dst_access |= crate::vk_ffi::VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
        }
    }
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
    (src_access, src_stage, dst_access, dst_stage)
}

pub(crate) unsafe fn cmd_barrier_image_batch(
    cmd: VkCommandBuffer,
    barriers: &[VkImageMemoryBarrier],
    src_stage: u32,
    dst_stage: u32,
) {
    if !barriers.is_empty() && !cmd.is_null() {
        vkCmdPipelineBarrier(
            cmd,
            src_stage,
            dst_stage,
            0,
            0,
            null(),
            0,
            null(),
            barriers.len() as u32,
            barriers.as_ptr(),
        );
    }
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
    let (src_access, src_stage, dst_access, dst_stage) = image_layout_barrier_params(old_layout, new_layout, aspect);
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

/// Synchronizes prior attachment or shader writes with subsequent sampling and attachment use on an image
/// staying in `VK_IMAGE_LAYOUT_GENERAL` (e.g. a mip chain sampling mip `m-1` while rendering mip `m`).
pub(crate) unsafe fn cmd_barrier_image_general_sync(
    cmd: VkCommandBuffer,
    image: VkImage,
    aspect: VkImageAspectFlags,
    levels: u32,
    layers: u32,
) {
    if image == VK_NULL_HANDLE {
        return;
    }
    let mut src_stage = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    let mut dst_stage = VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT | VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    let mut src_access = VK_ACCESS_SHADER_WRITE_BIT;
    let mut dst_access = VK_ACCESS_SHADER_READ_BIT;
    if (aspect & crate::vk_ffi::VK_IMAGE_ASPECT_COLOR_BIT) != 0 {
        src_stage |= VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
        dst_stage |= VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
        src_access |= VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
        dst_access |= crate::vk_ffi::VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
    }
    if (aspect & (VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT)) != 0 {
        src_stage |= VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
        dst_stage |= VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
        src_access |= VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
        dst_access |= VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
    }
    let b = VkImageMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: src_access,
        dstAccessMask: dst_access,
        oldLayout: VK_IMAGE_LAYOUT_GENERAL,
        newLayout: VK_IMAGE_LAYOUT_GENERAL,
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
            Some(kind) => {
                if avail >= 16 {
                    let rep = make_counter_report_for_kind(kind, r.counter, tick);
                    let dst = cpu as *mut u64;
                    core::ptr::write_volatile(dst, rep[0]);
                    core::ptr::write_volatile(dst.add(1), rep[1]);
                }
            }
        }
    }
}

pub(crate) unsafe fn land_pending_readbacks(readbacks: &[PendingBufferReadback]) {
    if let Some(first) = readbacks.iter().find(|r| r.addr != 0 && r.size > 0) {
        static LOG_RB: AtomicBool = AtomicBool::new(false);
        if !LOG_RB.swap(true, Ordering::Relaxed) {
            log_rust_locked(format_args!(
                "[ouncevk] first land_pending_readbacks n={} addr=0x{:x} size={}",
                readbacks.len(),
                first.addr,
                first.size
            ));
        }
    }
    for rb in readbacks {
        if rb.addr == 0 || rb.size == 0 {
            continue;
        }
        let Some((pool, poff, pavail)) = find_pool_range_for_gpu(rb.addr) else {
            continue;
        };
        if !(*pool).cpu.is_null() && !(*pool).mapped.is_null() && rb.size <= pavail {
            core::ptr::copy_nonoverlapping(((*pool).mapped as *const u8).add(poff), (*pool).cpu.add(poff), rb.size);
            invalidate_buffer_range(rb.addr, rb.size);
            if crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) > 0 {
                let guard = kanso_shims_tls_enter();
                {
                    let mut vk = OVK_VK.lock();
                    crate::ovk_vk::shader_writes::refresh_gpu_written_hashes(
                        &mut vk.gpu_written_ssbos,
                        rb.addr,
                        rb.size as u64,
                        (*pool).gpu_base,
                        (*pool).cpu,
                        (*pool).size,
                    );
                }
                kanso_shims_tls_exit(guard);
            }
        }
    }
}

pub(crate) unsafe fn sync_gpu_written_to_cpu_range(addr: u64, size: usize) {
    if addr == 0 || size == 0 || crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) == 0 {
        return;
    }
    let guard = kanso_shims_tls_enter();
    let seq_opt = {
        let vk = OVK_VK.lock();
        if vk.gpu_written_ssbos.iter().any(|r| r.overlaps_live(addr, size as u64)) {
            Some(vk.submit_seq)
        } else {
            None
        }
    };
    kanso_shims_tls_exit(guard);
    let Some(seq) = seq_opt else {
        return;
    };
    wait_for_seq_and_drain(seq);
    if let Some((pool, poff, pavail)) = find_pool_range_for_gpu(addr) {
        if !(*pool).cpu.is_null() && !(*pool).mapped.is_null() && pavail > 0 {
            let n = size.min(pavail);
            core::ptr::copy_nonoverlapping(((*pool).mapped as *const u8).add(poff), (*pool).cpu.add(poff), n);
            invalidate_buffer_range(addr, n);
            if crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) > 0 {
                let guard = kanso_shims_tls_enter();
                {
                    let mut vk = OVK_VK.lock();
                    crate::ovk_vk::shader_writes::refresh_gpu_written_hashes(
                        &mut vk.gpu_written_ssbos,
                        addr,
                        n as u64,
                        (*pool).gpu_base,
                        (*pool).cpu,
                        (*pool).size,
                    );
                }
                kanso_shims_tls_exit(guard);
            }
        }
    }
}

fn is_immediate_query_report(r: &PendingCounterReport) -> bool {
    matches!(
        r.kind,
        Some(k)
            if k != kanso_vk::cmd_ir::NVN_COUNTER_TYPE_TIMESTAMP
                && k != kanso_vk::cmd_ir::NVN_COUNTER_TYPE_TIMESTAMP_TOP
    )
}

fn update_submitted_report_slots(slots: &[crate::ovk_types::OvkWorkSlot]) {
    let n = slots
        .iter()
        .filter(|s| s.submitted && (!s.pending_reports.is_empty() || !s.pending_readbacks.is_empty()))
        .count() as u32;
    if n == 0 {
        LAST_SLEEP_REPORT_POLL_TICK.store(0, Ordering::Relaxed);
    }
    SUBMITTED_REPORT_SLOTS.store(n, Ordering::Release);
}

fn submitted_slots_by_seq(slots: &[crate::ovk_types::OvkWorkSlot]) -> ([usize; OVK_FIF], usize) {
    let mut order = [0usize; OVK_FIF];
    let mut len = 0usize;
    for (i, s) in slots.iter().enumerate() {
        if s.submitted {
            order[len] = i;
            len += 1;
        }
    }
    for i in 1..len {
        let idx = order[i];
        let seq = slots[idx].seq;
        let mut j = i;
        while j > 0 && slots[order[j - 1]].seq > seq {
            order[j] = order[j - 1];
            j -= 1;
        }
        order[j] = idx;
    }
    (order, len)
}

pub(crate) unsafe fn finish_completed_slot_locked(slot_idx: usize) {
    let (dev, seq, submit_tick, reports, readbacks, bufs, mems) = {
        let mut vk = OVK_VK.lock();
        let dev = vk.dev;
        let seq = vk.slots[slot_idx].seq;
        let submit_tick = core::mem::take(&mut vk.slots[slot_idx].submit_tick);
        let reports = core::mem::take(&mut vk.slots[slot_idx].pending_reports);
        let readbacks = core::mem::take(&mut vk.slots[slot_idx].pending_readbacks);
        let bufs = core::mem::take(&mut vk.slots[slot_idx].cleanup_bufs);
        let mems = core::mem::take(&mut vk.slots[slot_idx].cleanup_mems);
        (dev, seq, submit_tick, reports, readbacks, bufs, mems)
    };
    if submit_tick != 0 {
        GPU_DONE_TICKS.fetch_add(arm_get_system_tick().saturating_sub(submit_tick), Ordering::Relaxed);
        GPU_DONE_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    if !readbacks.is_empty() {
        land_pending_readbacks(&readbacks);
        core::sync::atomic::fence(Ordering::Release);
    }
    if !reports.is_empty() {
        land_pending_reports(&reports);
    }
    {
        let mut vk = OVK_VK.lock();
        if seq > vk.last_completed_seq {
            vk.last_completed_seq = seq;
        }
        vk.slots[slot_idx].submitted = false;
        update_submitted_report_slots(&vk.slots);
        LAST_COMPLETED_SEQ.store(vk.last_completed_seq, Ordering::Release);
    }
    if !dev.is_null() {
        crate::ovk_vk::gpu_prof::on_slot_completed(slot_idx, dev);
        if !bufs.is_empty() {
            for b in bufs {
                if b != VK_NULL_HANDLE {
                    vkDestroyBuffer(dev, b, null());
                    note_destroyed_desc_handle(b);
                }
            }
            bump_persistent_buf_epoch();
            bump_cached_pool_epoch();
        }
        for m in mems {
            if m != VK_NULL_HANDLE {
                vkFreeMemory(dev, m, null());
            }
        }
    }
    crate::ovk_vk::tex::retired_buf_views_slot_done_locked(slot_idx);
    crate::ovk_vk::tex::retired_images_slot_done_locked(slot_idx);
}

pub(crate) unsafe fn wait_fence_fast_unlocked(slot_idx: usize) {
    let (dev, fence, submitted) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.slots[slot_idx].fence, vk.slots[slot_idx].submitted)
    };
    if !submitted || dev.is_null() || fence == VK_NULL_HANDLE {
        return;
    }

    let on_worker = crate::ovk_vk::async_queue::on_async_queue_thread();
    for tries in 0..10_000u32 {
        let guard = if on_worker { None } else { Some(kanso_shims_tls_enter()) };
        let fst = vkGetFenceStatus(dev, fence);
        if fst == VK_SUCCESS {
            vkResetFences(dev, 1, &fence);
            finish_completed_slot_locked(slot_idx);
            if let Some(g) = guard {
                kanso_shims_tls_exit(g);
            }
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
            if let Some(g) = guard {
                kanso_shims_tls_exit(g);
            }
            return;
        }
        if let Some(g) = guard {
            kanso_shims_tls_exit(g);
        }
        let sleep_ns = if tries < 2 {
            0
        } else if tries < 10 {
            100_000
        } else {
            250_000
        };
        svcSleepThread(sleep_ns as i64);
    }
    if WORK_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
        crate::shims::core::log_rust(format_args!("[ouncevk] work fence TIMEOUT"));
    }
    let guard = if on_worker { None } else { Some(kanso_shims_tls_enter()) };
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
    if let Some(g) = guard {
        kanso_shims_tls_exit(g);
    }
}

pub(crate) unsafe fn work_acquire_slot_unlocked() -> usize {
    let s = OVK_VK.lock().cur_slot;
    wait_fence_fast_unlocked(s);
    let half = OVK_UPLOAD_CAP / OVK_FIF;
    let mut ws = WORK_STATE.lock();
    ws.upload_base = s * half;
    ws.upload_limit = ws.upload_base + half;
    ws.upload_off = ws.upload_base;
    sync_upload_remaining(&ws);
    ws.slices.clear();
    ws.ubo_shadows.clear();
    let next_gen = ws.batch_gen.wrapping_add(1).max(1);
    ws.batch_gen = next_gen;
    BATCH_GEN.store(next_gen, Ordering::Release);
    s
}

pub(crate) unsafe fn work_drain_unlocked() {
    let (order, len) = {
        let vk = OVK_VK.lock();
        submitted_slots_by_seq(&vk.slots)
    };
    for &i in &order[..len] {
        wait_fence_fast_unlocked(i);
    }
    {
        let guard = kanso_shims_tls_enter();
        crate::ovk_vk::tex::retired_buf_views_all_done_locked();
        crate::ovk_vk::tex::retired_images_all_done_locked();
        kanso_shims_tls_exit(guard);
    }
    OVK_VK.lock().cur_slot = 0;
    let mut ws = WORK_STATE.lock();
    ws.upload_base = 0;
    ws.upload_limit = OVK_UPLOAD_CAP;
    ws.upload_off = 0;
    sync_upload_remaining(&ws);
    ws.slices.clear();
    ws.ubo_shadows.clear();
    let next_gen = ws.batch_gen.wrapping_add(1).max(1);
    ws.batch_gen = next_gen;
    BATCH_GEN.store(next_gen, Ordering::Release);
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

unsafe fn poll_slot_fence_try_unlocked(slot_idx: usize, dev: VkDevice, fence: VkFence) -> Option<bool> {
    let guard = if crate::ovk_vk::async_queue::on_async_queue_thread() {
        None
    } else {
        Some(crate::shims::core::kanso_shims_tls_try_enter()?)
    };
    let fst = vkGetFenceStatus(dev, fence);
    let done = if fst == VK_SUCCESS {
        vkResetFences(dev, 1, &fence);
        finish_completed_slot_locked(slot_idx);
        true
    } else if fst != 1 {
        if fst == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
        }
        finish_completed_slot_locked(slot_idx);
        true
    } else {
        false
    };
    if let Some(g) = guard {
        kanso_shims_tls_exit(g);
    }
    Some(done)
}

unsafe fn poll_slot_fence_unlocked(slot_idx: usize, dev: VkDevice, fence: VkFence) -> bool {
    let guard = if crate::ovk_vk::async_queue::on_async_queue_thread() { None } else { Some(kanso_shims_tls_enter()) };
    let fst = vkGetFenceStatus(dev, fence);
    let done = if fst == VK_SUCCESS {
        vkResetFences(dev, 1, &fence);
        finish_completed_slot_locked(slot_idx);
        true
    } else if fst != 1 {
        if fst == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
        }
        finish_completed_slot_locked(slot_idx);
        true
    } else {
        false
    };
    if let Some(g) = guard {
        kanso_shims_tls_exit(g);
    }
    done
}

unsafe fn poll_completed_report_slots_unlocked(try_only: bool) {
    let (order, len, max_pos, dev, fences) = {
        let vk = OVK_VK.lock();
        let (order, len) = submitted_slots_by_seq(&vk.slots);
        let mut max_pos = None;
        let mut fences = [VK_NULL_HANDLE; OVK_FIF];
        for pos in 0..len {
            let idx = order[pos];
            fences[idx] = vk.slots[idx].fence;
            if !vk.slots[idx].pending_reports.is_empty() || !vk.slots[idx].pending_readbacks.is_empty() {
                max_pos = Some(pos);
            }
        }
        (order, len, max_pos, vk.dev, fences)
    };
    let Some(end_pos) = max_pos else {
        return;
    };
    if dev.is_null() {
        return;
    }
    for &idx in &order[..=end_pos.min(len.saturating_sub(1))] {
        let fence = fences[idx];
        if fence != VK_NULL_HANDLE {
            let done = if try_only {
                matches!(poll_slot_fence_try_unlocked(idx, dev, fence), Some(true))
            } else {
                poll_slot_fence_unlocked(idx, dev, fence)
            };
            if !done {
                break;
            }
        }
    }
}

pub(crate) unsafe fn poll_completed_reports() {
    if DEVICE_LOST.load(Ordering::Acquire) || SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire) == 0 {
        return;
    }
    work_lock();
    poll_completed_report_slots_unlocked(false);
    work_unlock();
}

fn should_poll_reports_now(now: u64, min_ticks: u64, last: &AtomicU64) -> bool {
    let prev = last.load(Ordering::Relaxed);
    if prev != 0 && now.wrapping_sub(prev) < min_ticks {
        return false;
    }
    last.compare_exchange(prev, now, Ordering::AcqRel, Ordering::Relaxed).is_ok()
}

pub(crate) unsafe fn try_poll_completed_reports() {
    if DEVICE_LOST.load(Ordering::Acquire) || SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire) == 0 {
        return;
    }
    if !try_work_lock() {
        return;
    }
    poll_completed_report_slots_unlocked(true);
    work_unlock();
}

pub(crate) unsafe fn try_poll_completed_reports_throttled() {
    if DEVICE_LOST.load(Ordering::Acquire) || SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire) == 0 {
        return;
    }
    let min_ticks = (crate::ffi_switch::arm_get_system_tick_freq() / SLEEP_REPORT_POLL_HZ).max(1);
    if !should_poll_reports_now(arm_get_system_tick(), min_ticks, &LAST_SLEEP_REPORT_POLL_TICK) {
        return;
    }
    try_poll_completed_reports();
}

pub(crate) fn reset_last_completed_seq() {
    LAST_COMPLETED_SEQ.store(0, Ordering::Release);
}

pub(crate) unsafe fn wait_for_seq_and_drain(target_seq: u64) {
    if target_seq == 0 || target_seq <= LAST_COMPLETED_SEQ.load(Ordering::Acquire) {
        return;
    }
    work_lock();
    let (order, len) = {
        let vk = OVK_VK.lock();
        submitted_slots_by_seq(&vk.slots)
    };
    for &i in &order[..len] {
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

/// Waits for `target_seq` up to `timeout_ns` without holding `work_lock()` or `SHIM_LOCK` across sleeps.
/// Returns `0` (`NVN_SYNC_WAIT_ALREADY_SIGNALED`), `1` (`NVN_SYNC_WAIT_CONDITION_SATISFIED`), or
/// `2` (`NVN_SYNC_WAIT_TIMEOUT_EXPIRED`).
pub(crate) unsafe fn wait_for_seq_with_timeout(target_seq: u64, timeout_ns: u64) -> i32 {
    if target_seq == 0
        || target_seq <= LAST_COMPLETED_SEQ.load(Ordering::Acquire)
        || DEVICE_LOST.load(Ordering::Acquire)
    {
        return if timeout_ns == 0 { 0 } else { 1 };
    }
    if poll_seq_nonblocking(target_seq) {
        return if timeout_ns == 0 { 0 } else { 1 };
    }
    if timeout_ns == 0 {
        return 2;
    }

    let freq = crate::ffi_switch::arm_get_system_tick_freq().max(1);
    let is_finite = timeout_ns < 2_000_000_000;
    let cap_ns = timeout_ns.min(2_000_000_000);
    let start = arm_get_system_tick();
    let budget_ticks = ((cap_ns as u128).saturating_mul(freq as u128) / 1_000_000_000) as u64;
    let deadline = start.saturating_add(budget_ticks.max(1));

    for tries in 0..4_000u32 {
        let now = arm_get_system_tick();
        let rem_ns = if is_finite && now > start {
            if now >= deadline {
                return 2;
            }
            ((deadline - now) as u128 * 1_000_000_000 / freq as u128) as u64
        } else {
            cap_ns
        };
        let base_sleep_ns = if tries < 2 {
            100_000
        } else if tries < 8 {
            250_000
        } else {
            500_000
        };
        let sleep_ns = if is_finite { rem_ns.max(50_000).min(base_sleep_ns) } else { base_sleep_ns };
        svcSleepThread(sleep_ns as i64);
        if target_seq <= LAST_COMPLETED_SEQ.load(Ordering::Acquire) || DEVICE_LOST.load(Ordering::Acquire) {
            return 1;
        }
        if poll_seq_nonblocking(target_seq) {
            return 1;
        }
        let after = arm_get_system_tick();
        if after > start && after >= deadline {
            if is_finite {
                return 2;
            }
            break;
        }
    }
    if is_finite {
        return 2;
    }
    wait_for_seq_and_drain(target_seq);
    1
}

/// Non-blocking poll for `nvnSyncWait(sync, 0)`. Returns `true` if `target_seq` is satisfied.
pub(crate) unsafe fn poll_seq_nonblocking(target_seq: u64) -> bool {
    if target_seq == 0 || target_seq <= LAST_COMPLETED_SEQ.load(Ordering::Acquire) {
        return true;
    }
    if !try_work_lock() {
        return false;
    }
    let (order, len, dev, fences) = {
        let vk = OVK_VK.lock();
        let (order, len) = submitted_slots_by_seq(&vk.slots);
        let mut fences = [VK_NULL_HANDLE; OVK_FIF];
        for pos in 0..len {
            let idx = order[pos];
            fences[idx] = vk.slots[idx].fence;
        }
        (order, len, vk.dev, fences)
    };
    if !dev.is_null() {
        for &i in &order[..len] {
            let seq_ok = {
                let vk = OVK_VK.lock();
                vk.slots[i].submitted && vk.slots[i].seq <= target_seq
            };
            if !seq_ok {
                break;
            }
            let fence = fences[i];
            if fence != VK_NULL_HANDLE && !matches!(poll_slot_fence_try_unlocked(i, dev, fence), Some(true)) {
                break;
            }
        }
    }
    let satisfied = {
        let vk = OVK_VK.lock();
        vk.last_completed_seq >= target_seq || !vk.slots.iter().any(|s| s.submitted && s.seq <= target_seq)
    };
    work_unlock();
    satisfied
}

pub(crate) const KICK_DRAW_THRESHOLD: u32 = 150;
pub(crate) const KICK_RP_THRESHOLD: u32 = 20;

pub(crate) unsafe fn begin_work_cmd_locked(slot: usize) -> VkCommandBuffer {
    let cmd = {
        let mut vk = OVK_VK.lock();
        vk.slots[slot].active_cmd_idx = 0;
        vk.slots[slot].cmd
    };
    let bi = VkCommandBufferBeginInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        pNext: null(),
        flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
        pInheritanceInfo: null(),
    };
    vkResetCommandBuffer(cmd, 0);
    vkBeginCommandBuffer(cmd, &bi);
    crate::ovk_vk::gpu_prof::on_batch_begin(slot, cmd);
    cmd
}

pub(crate) unsafe fn submit_work_cmd_sync_locked(slot: usize) {
    let (dev, q, cmd, fence) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.q, vk.slots[slot].active_cmd(), vk.slots[slot].fence)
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
        if GPU_SYNC.load(Ordering::Relaxed) {
            crate::ovk_vk::hang_batch::dump_locked(GPU_SYNC_SEQ.load(Ordering::Relaxed), "sync-sub-err");
        }
    }
    finish_completed_slot_locked(slot);
    let mut ws = WORK_STATE.lock();
    ws.upload_off = ws.upload_base;
    sync_upload_remaining(&ws);
    ws.slices.clear();
    ws.ubo_shadows.clear();
}

pub(crate) unsafe fn submit_work_slot_async_locked(sc: &mut OvkSubmitCtx) -> i32 {
    let all_reports = core::mem::take(&mut sc.pending_reports);
    let pending_syncs = core::mem::take(&mut sc.pending_syncs);
    let mut immediate_reports = Vec::new();
    let mut deferred_reports = Vec::new();
    let mut ts_cnt = 0u32;
    let mut val_cnt = 0u32;
    for r in all_reports {
        if is_immediate_query_report(&r) {
            immediate_reports.push(r);
        } else {
            if r.kind.is_none() {
                val_cnt += 1;
            } else {
                ts_cnt += 1;
            }
            deferred_reports.push(r);
        }
    }
    if val_cnt > 0 {
        REP_VAL_COUNT.fetch_add(val_cnt, Ordering::Relaxed);
    }
    if ts_cnt > 0 {
        REP_TS_COUNT.fetch_add(ts_cnt, Ordering::Relaxed);
    }
    if !immediate_reports.is_empty() {
        REP_IMM_COUNT.fetch_add(immediate_reports.len() as u32, Ordering::Relaxed);
    }
    let (q, cmd, fence, seq) = {
        let mut vk = OVK_VK.lock();
        let next_seq = vk.submit_seq.wrapping_add(1).max(1);
        vk.submit_seq = next_seq;
        let s = sc.slot;
        vk.slots[s].seq = next_seq;
        vk.slots[s].pending_reports = deferred_reports;
        vk.slots[s].pending_readbacks = core::mem::take(&mut sc.pending_readbacks);
        vk.slots[s].cleanup_bufs = core::mem::take(&mut sc.cleanup_bufs);
        vk.slots[s].cleanup_mems = core::mem::take(&mut sc.cleanup_mems);
        (vk.q, vk.slots[s].active_cmd(), vk.slots[s].fence, next_seq)
    };
    let _ = seq;
    crate::ovk_vk::gpu_prof::on_batch_end(sc.slot, cmd, seq);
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
        let submit_tick = arm_get_system_tick();
        let mut vk = OVK_VK.lock();
        vk.slots[sc.slot].submit_tick = submit_tick;
        vk.slots[sc.slot].submitted = true;
        vk.cur_slot = (sc.slot + 1) % OVK_FIF;
        update_submitted_report_slots(&vk.slots);
        drop(vk);
        for sync_addr in pending_syncs {
            crate::ovk_nvn::device::sync_bind_seq(sync_addr, seq);
        }
        if !immediate_reports.is_empty() {
            land_pending_reports(&immediate_reports);
        }
    } else {
        if WORK_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
            log_rust_locked(format_args!(
                "[ouncevk] work async submit ERROR sub={} draws={} flushes={}",
                sub_rc, sc.draw_count, sc.flush_count
            ));
            if GPU_SYNC.load(Ordering::Relaxed) {
                crate::ovk_vk::hang_batch::dump_locked(GPU_SYNC_SEQ.load(Ordering::Relaxed), "async-sub-err");
            }
        }
        if !immediate_reports.is_empty() {
            land_pending_reports(&immediate_reports);
        }
        finish_completed_slot_locked(sc.slot);
        for sync_addr in pending_syncs {
            crate::ovk_nvn::device::sync_bind_seq(sync_addr, seq);
        }
    }
    let mut ws = WORK_STATE.lock();
    ws.upload_off = ws.upload_base;
    sync_upload_remaining(&ws);
    ws.slices.clear();
    ws.ubo_shadows.clear();
    sub_rc
}

pub(crate) unsafe fn submit_reports_without_slot_unlocked(reports: Vec<PendingCounterReport>) {
    if reports.is_empty() {
        return;
    }
    let mut immediate_reports = Vec::new();
    let mut deferred_reports = Vec::new();
    let (mut val_cnt, mut ts_cnt) = (0u32, 0u32);
    for r in reports {
        if is_immediate_query_report(&r) {
            immediate_reports.push(r);
        } else {
            if r.kind.is_none() {
                val_cnt += 1;
            } else {
                ts_cnt += 1;
            }
            deferred_reports.push(r);
        }
    }
    if val_cnt > 0 {
        REP_VAL_COUNT.fetch_add(val_cnt, Ordering::Relaxed);
    }
    if ts_cnt > 0 {
        REP_TS_COUNT.fetch_add(ts_cnt, Ordering::Relaxed);
    }
    if !immediate_reports.is_empty() {
        REP_IMM_COUNT.fetch_add(immediate_reports.len() as u32, Ordering::Relaxed);
    }

    let unattached_deferred = {
        let mut vk = OVK_VK.lock();
        if let Some(last_slot) =
            vk.slots.iter().enumerate().filter(|(_, s)| s.submitted).max_by_key(|(_, s)| s.seq).map(|(i, _)| i)
        {
            if !deferred_reports.is_empty() {
                vk.slots[last_slot].pending_reports.extend(deferred_reports);
                update_submitted_report_slots(&vk.slots);
            }
            Vec::new()
        } else {
            deferred_reports
        }
    };
    if !unattached_deferred.is_empty() {
        land_pending_reports(&unattached_deferred);
    }
    if !immediate_reports.is_empty() {
        land_pending_reports(&immediate_reports);
    }
}

pub(crate) unsafe fn bind_syncs_without_slot_unlocked(syncs: &[u64]) {
    if syncs.is_empty() {
        return;
    }
    let target_seq = {
        let vk = OVK_VK.lock();
        vk.slots.iter().filter(|s| s.submitted).map(|s| s.seq).max().unwrap_or(vk.last_completed_seq)
    };
    for &sync_addr in syncs {
        crate::ovk_nvn::device::sync_bind_seq(sync_addr, target_seq);
    }
}

pub(crate) fn reset_cmd_local_state(sc: &mut OvkSubmitCtx) {
    sc.cur_pipe = VK_NULL_HANDLE;
    sc.cur_pipe_layout = VK_NULL_HANDLE;
    sc.last_pipe = VK_NULL_HANDLE;
    sc.cur_vb = [(VK_NULL_HANDLE, 0); OVK_MAX_VTX_STREAMS];
    sc.cur_vb_guest = [(0, 0, 0, 0, 0); OVK_MAX_VTX_STREAMS];
    sc.cur_ib = (VK_NULL_HANDLE, 0, u32::MAX);
    sc.cur_ib_guest = (0, 0, 0, 0, 0, 0);
    for d in &mut sc.bound_desc {
        d.valid = false;
        d.bound_on_cmd = false;
    }
    sc.cur_dsls = [VK_NULL_HANDLE; 3];
    sc.dyn_vp_set = false;
    sc.dyn_sc_set = false;
    sc.last_vp_sc_ver = 0;
    sc.dyn_blend_set = false;
    sc.dyn_stencil_set = false;
    sc.dyn_depth_bias_set = false;
    sc.dyn_eds_set = false;
}

/// Ends and submits the slot's active command buffer asynchronously (no fence, no wait) and begins the
/// next pre-allocated command buffer in the same slot. Only CB-local Vulkan state caches are reset;
/// upload buffer, descriptor pool/cache, UBO shadows, slice cache, and shader-write tracking stay intact.
pub(crate) unsafe fn kick_work_cmd_async_locked(sc: &mut OvkSubmitCtx) -> bool {
    if sc.rp_active
        || sc.tf_vk_active
        || sc.cmd.is_null()
        || DEVICE_LOST.load(Ordering::Acquire)
        || GPU_SYNC.load(Ordering::Relaxed)
        || crate::ovk_vk::gpu_prof::is_active()
        || crate::ovk_vk::cmd_capture::pass_dump_active()
        || crate::ovk_vk::cmd_capture::watch_active()
    {
        return false;
    }
    let (q, cur_cmd, next_cmd) = {
        let vk = OVK_VK.lock();
        let slot = &vk.slots[sc.slot];
        let next_idx = slot.active_cmd_idx as usize + 1;
        if next_idx > OVK_MAX_KICK_CMDS {
            return false;
        }
        let next_cmd = slot.kick_cmds[next_idx - 1];
        if next_cmd.is_null() {
            return false;
        }
        (vk.q, slot.active_cmd(), next_cmd)
    };
    let sub_t0 = if sc.prof_sample { arm_get_system_tick() } else { 0 };
    vkEndCommandBuffer(cur_cmd);
    let si = VkSubmitInfo {
        sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
        pNext: null(),
        waitSemaphoreCount: 0,
        pWaitSemaphores: null(),
        pWaitDstStageMask: null(),
        commandBufferCount: 1,
        pCommandBuffers: &cur_cmd,
        signalSemaphoreCount: 0,
        pSignalSemaphores: null(),
    };
    set_ovk_abort_ctx("vkQueueSubmit(kick)");
    let sub_rc = vkQueueSubmit(q, 1, &si, VK_NULL_HANDLE);
    clear_ovk_abort_ctx();
    if sub_rc != VK_SUCCESS {
        if sub_rc == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
        }
        if WORK_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
            log_rust_locked(format_args!(
                "[ouncevk] work kick submit ERROR sub={} draws={} kicks={}",
                sub_rc, sc.draw_count, sc.kick_count
            ));
        }
    }
    if sc.prof_sample {
        sc.prof_submit += arm_get_system_tick().saturating_sub(sub_t0);
    }
    {
        let mut vk = OVK_VK.lock();
        vk.slots[sc.slot].active_cmd_idx += 1;
    }
    let bi = VkCommandBufferBeginInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        pNext: null(),
        flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
        pInheritanceInfo: null(),
    };
    vkResetCommandBuffer(next_cmd, 0);
    vkBeginCommandBuffer(next_cmd, &bi);
    sc.cmd = next_cmd;
    sc.draws_at_last_kick = sc.draw_count;
    sc.rps_at_last_kick = sc.rp_count;
    sc.kick_count += 1;
    reset_cmd_local_state(sc);
    crate::ovk_vk::depth_bounds::reapply_after_begin(sc);
    true
}

pub(crate) unsafe fn flush_work_cmd_locked(sc: &mut OvkSubmitCtx, reset_desc_pool: bool) {
    let _phase = crate::ovk_vk::progress::enter(crate::ovk_vk::progress::Phase::SyncWait);
    flush_ubo_upload_acc(sc);
    flush_ubo_shadows();
    crate::ovk_vk::cmd_capture::watch_flush(sc);
    crate::ovk_vk::draw::end_rp_locked(sc);
    submit_work_cmd_sync_locked(sc.slot);
    let readbacks = core::mem::take(&mut sc.pending_readbacks);
    if !readbacks.is_empty() {
        land_pending_readbacks(&readbacks);
        core::sync::atomic::fence(Ordering::Release);
    }
    let pending_syncs = core::mem::take(&mut sc.pending_syncs);
    if !pending_syncs.is_empty() {
        let done_seq = OVK_VK.lock().last_completed_seq;
        for sync_addr in pending_syncs {
            crate::ovk_nvn::device::sync_bind_seq(sync_addr, done_seq);
        }
    }
    crate::ovk_vk::cmd_capture::watch_flushed();
    if reset_desc_pool {
        let (dev, dp) = {
            let vk = OVK_VK.lock();
            (vk.dev, vk.slots[sc.slot].desc_pool)
        };
        if dp != VK_NULL_HANDLE {
            vkResetDescriptorPool(dev, dp, 0);
        }
        if let Some(dc) = sc.desc_cache.as_deref_mut() {
            dc.reset();
        }
        sc.desc_alloc_count = 0;
        sc.desc_epoch = current_desc_epoch();
        sc.desc_handle_seq = current_desc_handle_seq();
    }
    reset_cmd_local_state(sc);
    let cur_pbuf_ep = current_persistent_buf_epoch();
    if let Some(lk) = sc.lookups.as_deref_mut() {
        if lk.pbuf_epoch != cur_pbuf_ep {
            lk.reset_pbufs(cur_pbuf_ep);
        }
    }
    sc.flush_count += 1;
    sc.unaligned_tb_views.clear();
    sc.synced_cpu_gaps.clear();
    sc.validated_gpu_reads.clear();
    sc.gfx_ssbo_write_stages = 0;
    sc.gfx_ssbo_read_stages = 0;
    sc.gfx_ssbo_written_ranges = [(0, 0); 8];
    sc.gfx_ssbo_written_len = 0;
    sc.gfx_ssbo_written_overflow = false;
    sc.gfx_ssbo_read_ranges = [(0, 0); 8];
    sc.gfx_ssbo_read_len = 0;
    sc.gfx_ssbo_read_overflow = false;
    sc.gfx_cross_batch_war_synced = false;
    sc.cmd = begin_work_cmd_locked(sc.slot);
    sc.draws_at_last_kick = sc.draw_count;
    sc.rps_at_last_kick = sc.rp_count;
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
    UPLOAD_REMAINING.load(Ordering::Relaxed)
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
    sync_upload_remaining(&ws);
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
    alloc_upload_aligned_sc_locked(sc, size, min_alloc, 256, init_data)
}

pub(crate) unsafe fn alloc_upload_aligned_sc_locked(
    sc: Option<&mut OvkSubmitCtx>,
    size: usize,
    min_alloc: usize,
    align: usize,
    init_data: *const u8,
) -> Option<usize> {
    let real_sz = size.max(min_alloc);
    let a = align.max(256);
    let aligned = align_up_usize(if real_sz > 0 { real_sz } else { a }, a);
    let need_flush = {
        let ws = WORK_STATE.lock();
        let aligned_off = align_up_usize(ws.upload_off, a);
        if aligned > ws.upload_limit.saturating_sub(ws.upload_base) {
            return None;
        }
        aligned_off + aligned > ws.upload_limit
    };
    if need_flush {
        let sc_ref = sc?;
        crate::ovk_vk::upload_stats::STATS.ring_flush();
        flush_work_cmd_locked(sc_ref, false);
    }
    crate::ovk_vk::progress::uploaded(aligned);
    let mut ws = WORK_STATE.lock();
    let off = align_up_usize(ws.upload_off, a);
    if off + aligned > ws.upload_limit {
        return None;
    }
    ws.upload_off = off + aligned;
    sync_upload_remaining(&ws);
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

pub(crate) unsafe fn cmd_copy_buffer_to_shader_read(
    cmd: VkCommandBuffer,
    src_buf: VkBuffer,
    src_off: u64,
    dst_buf: VkBuffer,
    dst_off: u64,
    size: u64,
) {
    if cmd.is_null() || src_buf == VK_NULL_HANDLE || dst_buf == VK_NULL_HANDLE || size == 0 {
        return;
    }
    let region = VkBufferCopy { srcOffset: src_off, dstOffset: dst_off, size };
    vkCmdCopyBuffer(cmd, src_buf, dst_buf, 1, &region);
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT,
        dstAccessMask: VK_ACCESS_SHADER_READ_BIT,
    };
    vkCmdPipelineBarrier(
        cmd,
        VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_VERTEX_SHADER_BIT
            | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT
            | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        0,
        1,
        &mb,
        0,
        null(),
        0,
        null(),
    );
}

/// Fast batch upload-slice lookup (exact or sub-range) without guest reads or hashing.
pub(crate) fn try_get_cached_slice(gpu_addr: u64, size: usize, cache_align: usize, min_alloc: usize) -> Option<usize> {
    let requested = size.min(8 * 1024 * 1024);
    if requested == 0 || SLICE_CACHE_LIVE.load(Ordering::Relaxed) == 0 {
        return None;
    }
    WORK_STATE.lock().slices.get_mut_mark(gpu_addr, requested, cache_align, min_alloc, true)
}

pub(crate) fn flush_ubo_upload_acc(sc: &mut OvkSubmitCtx) {
    for entry in &mut sc.ubo_upload_acc {
        if entry.3 > 0 {
            crate::ovk_vk::progress::uploaded_batch(
                crate::ovk_vk::upload_stats::Source::Ubo,
                entry.0,
                entry.1,
                entry.2,
                entry.3,
            );
            *entry = (0, 0, 0, 0);
        }
    }
}

pub(crate) fn record_ubo_upload_acc(sc: &mut OvkSubmitCtx, key: u64, alloc_bytes: usize, copied_bytes: usize) {
    for entry in &mut sc.ubo_upload_acc {
        if entry.0 == key {
            entry.1 = entry.1.saturating_add(alloc_bytes as u64);
            entry.2 = entry.2.saturating_add(copied_bytes as u64);
            entry.3 = entry.3.saturating_add(1);
            return;
        }
        if entry.3 == 0 {
            *entry = (key, alloc_bytes as u64, copied_bytes as u64, 1);
            return;
        }
    }
    flush_ubo_upload_acc(sc);
    sc.ubo_upload_acc[0] = (key, alloc_bytes as u64, copied_bytes as u64, 1);
}

unsafe fn commit_slice_upload_locked(
    ws: &mut WorkBufState,
    addr: u64,
    src: *const u8,
    copy_sz: usize,
    zero_pad_to: usize,
    aligned: usize,
    min_alloc: usize,
    is_non_ubo: bool,
    site: crate::ovk_vk::upload_stats::Source,
) -> (usize, usize) {
    let off = ws.upload_off;
    ws.upload_off += aligned;
    sync_upload_remaining(ws);
    let src_cached = if site == crate::ovk_vk::upload_stats::Source::Ubo
        && copy_sz > 0
        && copy_sz <= UBO_SHADOW_MAX_BYTES
        && ws.ubo_shadows.is_ubo_upd_addr(addr)
    {
        ws.ubo_shadows.insert_from_raw(addr, copy_sz, src).map(|s| s.as_ptr())
    } else {
        None
    };
    let mut copied_bytes = 0usize;
    if !ws.upload_ptr.is_null() {
        if copy_sz > 0 {
            core::ptr::copy_nonoverlapping(src_cached.unwrap_or(src), ws.upload_ptr.add(off), copy_sz);
            copied_bytes += copy_sz;
        }
        if zero_pad_to > copy_sz {
            let zlen = (zero_pad_to - copy_sz).min(crate::ovk_vk::uniform_space::ZERO_TAIL);
            core::ptr::write_bytes(ws.upload_ptr.add(off + copy_sz), 0, zlen);
            copied_bytes += zlen;
        }
    }
    ws.slices.insert(addr, copy_sz, off, min_alloc, is_non_ubo);
    (off, copied_bytes)
}

#[inline]
fn finish_slice_upload_stats(
    sc: &mut Option<&mut OvkSubmitCtx>,
    site: crate::ovk_vk::upload_stats::Source,
    gpu_addr: u64,
    aligned: usize,
    copied_bytes: usize,
) {
    if site == crate::ovk_vk::upload_stats::Source::Ubo {
        if let Some(sc_ref) = sc.as_deref_mut() {
            sc_ref.stat_ubo_sh_miss = sc_ref.stat_ubo_sh_miss.saturating_add(1);
            record_ubo_upload_acc(sc_ref, gpu_addr & !0xFFFF, aligned, copied_bytes);
            return;
        }
        UBO_SHADOW_MISSES.fetch_add(1, Ordering::Relaxed);
    }
    crate::ovk_vk::progress::uploaded_batch(site, gpu_addr, aligned as u64, copied_bytes as u64, 1);
}

/// Returns `true` if a slice readahead covering `[addr, addr + len)` could overlap GPU-written SSBOs.
#[inline]
pub(crate) unsafe fn readahead_blocked_by_gpu_writes(sc: Option<&mut OvkSubmitCtx>, addr: u64, len: usize) -> bool {
    match sc {
        Some(s) => crate::ovk_vk::draw::range_overlaps_gpu_writes_cached(s, addr, len as u64),
        None => crate::ovk_vk::draw::GPU_WRITTEN_SSBOS_LEN.load(Ordering::Relaxed) != 0,
    }
}

/// Copies `size` bytes at `gpu_addr` into the upload buffer, taking at least `min_alloc` bytes, or gives the offset
/// of the copy made earlier in this slot. `cache_align` is the alignment a copy made earlier must have to be used.
/// `site` names what the draw reads the slice as (`upload_stats`).
pub(crate) unsafe fn upload_slice_cached_locked(
    mut sc: Option<&mut OvkSubmitCtx>,
    gpu_addr: u64,
    size: usize,
    min_alloc: usize,
    cache_align: usize,
    site: crate::ovk_vk::upload_stats::Source,
) -> Option<usize> {
    // An explicit range already copied into this batch needs no pool lookup or guest read.
    // A zero size means the rest of the pool, which must be resolved first.
    let is_non_ubo = site != crate::ovk_vk::upload_stats::Source::Ubo;
    let requested = size.min(8 * 1024 * 1024);
    let mut fast_cpu: Option<(*const u8, usize)> = None;
    let is_readahead_site =
        matches!(site, crate::ovk_vk::upload_stats::Source::Vertex | crate::ovk_vk::upload_stats::Source::Index);
    let mut shadow_real_sz = 0usize;
    let mut shadow_aligned = 0usize;
    if requested != 0 {
        shadow_real_sz = requested.max(min_alloc);
        shadow_aligned = align_up_usize(if shadow_real_sz > 0 { shadow_real_sz } else { 256 }, 256);
        let mut ws = WORK_STATE.lock();
        if site == crate::ovk_vk::upload_stats::Source::Ubo && requested <= UBO_SHADOW_MAX_BYTES {
            let ws_ref = &mut *ws;
            if let Some(sh) = ws_ref.ubo_shadows.find_covering_mut(gpu_addr, requested) {
                let rel = (gpu_addr - sh.addr) as usize;
                if sh.last_upload_off != usize::MAX
                    && sh.last_upload_rel == rel
                    && sh.last_upload_len >= requested
                    && sh.last_upload_reserve >= min_alloc
                    && !(min_alloc > requested && sh.last_upload_len != requested)
                    && (cache_align <= 1 || sh.last_upload_off.is_multiple_of(cache_align))
                {
                    return Some(sh.last_upload_off);
                }
                if shadow_aligned <= ws_ref.upload_limit.saturating_sub(ws_ref.upload_base)
                    && ws_ref.upload_off + shadow_aligned <= ws_ref.upload_limit
                {
                    let off = ws_ref.upload_off;
                    let mut copied_bytes = requested;
                    if !ws_ref.upload_ptr.is_null() {
                        core::ptr::copy_nonoverlapping(
                            sh.data.as_ptr().add(rel),
                            ws_ref.upload_ptr.add(off),
                            requested,
                        );
                        if shadow_real_sz > requested {
                            let zlen = (shadow_real_sz - requested).min(crate::ovk_vk::uniform_space::ZERO_TAIL);
                            core::ptr::write_bytes(ws_ref.upload_ptr.add(off + requested), 0, zlen);
                            copied_bytes += zlen;
                        }
                    } else {
                        copied_bytes = 0;
                    }
                    sh.last_upload_off = off;
                    sh.last_upload_rel = rel;
                    sh.last_upload_len = requested;
                    sh.last_upload_reserve = shadow_real_sz;
                    ws_ref.upload_off += shadow_aligned;
                    sync_upload_remaining(ws_ref);
                    drop(ws);
                    if let Some(sc_ref) = sc.as_deref_mut() {
                        sc_ref.stat_ubo_sh_hit = sc_ref.stat_ubo_sh_hit.saturating_add(1);
                        record_ubo_upload_acc(sc_ref, gpu_addr & !0xFFFF, shadow_aligned, copied_bytes);
                    } else {
                        UBO_SHADOW_HITS.fetch_add(1, Ordering::Relaxed);
                        crate::ovk_vk::progress::uploaded_batch(
                            site,
                            gpu_addr,
                            shadow_aligned as u64,
                            copied_bytes as u64,
                            1,
                        );
                    }
                    return Some(off);
                }
            }
        }
        if let Some(off) = ws.slices.get_mut_mark(gpu_addr, requested, cache_align, min_alloc, is_non_ubo) {
            return Some(off);
        }
        if UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed) {
            ws.ubo_shadows.flush_overlapping(gpu_addr, requested);
        }
        let cur_cpu_epoch = crate::ovk_nvn::current_cpu_pool_epoch();
        let rg_on = crate::ovk_nvn::read_guard::ON.load(Ordering::Relaxed);
        fast_cpu = if !rg_on {
            sc.as_deref_mut()
                .and_then(|s| s.lookups.as_deref_mut())
                .and_then(|lk| lk.lookup_cpu_pool(gpu_addr, cur_cpu_epoch))
        } else {
            None
        };
        if let Some((src, avail)) = fast_cpu {
            let max_ra = (requested + SLICE_READAHEAD_EXTRA).min(SLICE_READAHEAD_MAX_TOTAL).min(avail);
            let wants_readahead = is_readahead_site
                && requested >= SLICE_READAHEAD_MIN_SZ
                && requested <= SLICE_READAHEAD_MAX_SRC_SZ
                && min_alloc <= requested
                && avail > requested
                && !UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed)
                && !readahead_blocked_by_gpu_writes(sc.as_deref_mut(), gpu_addr, max_ra);
            if !wants_readahead
                && avail >= requested
                && shadow_aligned <= ws.upload_limit.saturating_sub(ws.upload_base)
                && ws.upload_off + shadow_aligned <= ws.upload_limit
            {
                let (off, copied_bytes) = commit_slice_upload_locked(
                    &mut ws,
                    gpu_addr,
                    src,
                    requested,
                    shadow_real_sz,
                    shadow_aligned,
                    min_alloc,
                    is_non_ubo,
                    site,
                );
                drop(ws);
                finish_slice_upload_stats(&mut sc, site, gpu_addr, shadow_aligned, copied_bytes);
                return Some(off);
            }
        }
    } else if UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed) {
        flush_ubo_shadow_range(gpu_addr, usize::MAX);
    }
    let mut avail = 0usize;
    let (src, pool_range) = if let Some((f_src, f_avail)) = fast_cpu {
        avail = f_avail;
        (f_src, None)
    } else {
        crate::ovk_nvn::ovk_cpu_ptr_range_with_pool(gpu_addr, &mut avail)
    };
    if let (Some((base, end, cpu)), Some(sc_ref)) = (pool_range, sc.as_deref_mut()) {
        if let Some(lk) = sc_ref.lookups.as_deref_mut() {
            lk.insert_cpu_pool(crate::ovk_nvn::current_cpu_pool_epoch(), base, end, cpu);
        }
    }
    if src.is_null() || avail == 0 {
        return None;
    }
    let mut copy_sz = if size == 0 || size > avail { avail } else { size };
    if copy_sz > (8 * 1024 * 1024) {
        copy_sz = 8 * 1024 * 1024;
    }
    if copy_sz != requested {
        if let Some(off) = WORK_STATE.lock().slices.get_mut_mark(gpu_addr, copy_sz, cache_align, min_alloc, is_non_ubo)
        {
            return Some(off);
        }
    }

    // Coalesce medium-large transient Vertex/Index ring-buffer reads so advancing sub-slices
    // hit SliceCache's sub-range path instead of re-copying overlapping windows.
    let mut cand_addr = gpu_addr;
    let mut cand_src = src;
    let mut cand_copy_sz = copy_sz;
    let mut cand_lead = 0usize;
    if is_readahead_site
        && copy_sz >= SLICE_READAHEAD_MIN_SZ
        && copy_sz <= SLICE_READAHEAD_MAX_SRC_SZ
        && min_alloc <= copy_sz
        && avail > copy_sz
        && !UBO_SHADOW_HAS_DIRTY.load(Ordering::Relaxed)
    {
        let mut ra_addr = gpu_addr;
        let mut ra_src = src;
        let mut ra_avail = avail;
        let mut ra_lead = 0usize;
        let lead = (gpu_addr & 15) as usize;
        if lead != 0 && (cache_align <= 1 || lead.is_multiple_of(cache_align)) {
            let mut a_avail = 0usize;
            let aligned_addr = gpu_addr - lead as u64;
            let a_src = ovk_cpu_ptr_range(aligned_addr, &mut a_avail);
            if !a_src.is_null() && a_avail >= lead + copy_sz && a_src.add(lead) == src {
                ra_addr = aligned_addr;
                ra_src = a_src;
                ra_avail = a_avail;
                ra_lead = lead;
            }
        }
        let ra_copy_sz = (ra_lead + copy_sz + SLICE_READAHEAD_EXTRA)
            .min(SLICE_READAHEAD_MAX_TOTAL)
            .max(ra_lead + copy_sz)
            .min(ra_avail);
        if !readahead_blocked_by_gpu_writes(sc.as_deref_mut(), ra_addr, ra_copy_sz) {
            cand_addr = ra_addr;
            cand_src = ra_src;
            cand_copy_sz = ra_copy_sz;
            cand_lead = ra_lead;
        }
    }

    let base_real_sz =
        if copy_sz == requested && shadow_real_sz != 0 { shadow_real_sz } else { copy_sz.max(min_alloc) };
    let base_aligned = if copy_sz == requested && shadow_aligned != 0 {
        shadow_aligned
    } else {
        align_up_usize(if base_real_sz > 0 { base_real_sz } else { 256 }, 256)
    };
    let cand_aligned = align_up_usize(cand_copy_sz.max(min_alloc).max(1), 256);
    let pick_params = |ws: &WorkBufState| {
        let use_cand = cand_copy_sz > copy_sz
            && !ws.ubo_shadows.has_overlap(cand_addr, cand_copy_sz)
            && ws.upload_off + cand_aligned <= ws.upload_limit;
        if use_cand {
            (cand_addr, cand_src, cand_copy_sz, cand_copy_sz, cand_aligned, 1, cand_lead)
        } else {
            (gpu_addr, src, copy_sz, base_real_sz, base_aligned, min_alloc, 0)
        }
    };
    enum FastCommit {
        Done(usize, usize, usize),
        NeedFlush,
        TooBig,
    }
    let res = {
        let mut ws = WORK_STATE.lock();
        if base_aligned > ws.upload_limit.saturating_sub(ws.upload_base) {
            FastCommit::TooBig
        } else if ws.upload_off + base_aligned <= ws.upload_limit {
            let (e_addr, e_src, e_copy, e_zero, e_aligned, e_min, e_lead) = pick_params(&ws);
            let (base_off, copied_bytes) =
                commit_slice_upload_locked(&mut ws, e_addr, e_src, e_copy, e_zero, e_aligned, e_min, is_non_ubo, site);
            FastCommit::Done(base_off + e_lead, e_aligned, copied_bytes)
        } else {
            FastCommit::NeedFlush
        }
    };
    match res {
        FastCommit::TooBig => None,
        FastCommit::Done(off, e_aligned, copied_bytes) => {
            finish_slice_upload_stats(&mut sc, site, gpu_addr, e_aligned, copied_bytes);
            Some(off)
        }
        FastCommit::NeedFlush => {
            let sc_ref = sc.as_deref_mut()?;
            crate::ovk_vk::upload_stats::STATS.ring_flush();
            flush_work_cmd_locked(sc_ref, false);
            let mut ws = WORK_STATE.lock();
            let (e_addr, e_src, e_copy, e_zero, e_aligned, e_min, e_lead) = pick_params(&ws);
            let (base_off, copied_bytes) =
                commit_slice_upload_locked(&mut ws, e_addr, e_src, e_copy, e_zero, e_aligned, e_min, is_non_ubo, site);
            drop(ws);
            finish_slice_upload_stats(&mut sc, site, gpu_addr, e_aligned, copied_bytes);
            Some(base_off + e_lead)
        }
    }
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
    let mut ctx = InitResourcesCtx { dev, phys, cmd_pool, ok: false };
    crate::svc::kanso_call_on_big_stack(init_resources_trampoline, &mut ctx as *mut _ as *mut core::ffi::c_void);
    kanso_shims_tls_exit(guard);
    ctx.ok
}

#[repr(C)]
struct InitResourcesCtx {
    dev: VkDevice,
    phys: crate::vk_ffi::VkPhysicalDevice,
    cmd_pool: crate::vk_ffi::VkCommandPool,
    ok: bool,
}

unsafe extern "C" fn init_resources_trampoline(p: *mut core::ffi::c_void) {
    let ctx = &mut *(p as *mut InitResourcesCtx);
    ctx.ok = init_resources_locked(ctx.dev, ctx.phys, ctx.cmd_pool);
}

#[inline(never)]
unsafe fn init_resources_locked(
    dev: VkDevice,
    phys: crate::vk_ffi::VkPhysicalDevice,
    cmd_pool: crate::vk_ffi::VkCommandPool,
) -> bool {
    if RES_READY.load(Ordering::Acquire) {
        return true;
    }

    let mp = {
        let mut vk = OVK_VK.lock();
        vkGetPhysicalDeviceMemoryProperties(phys, &mut vk.mem_props);
        vk.mem_props
    };

    const CMDS_PER_SLOT: usize = 1 + OVK_MAX_KICK_CMDS;
    let mut work_cmds = [null_mut(); OVK_FIF * CMDS_PER_SLOT];
    let cbai = VkCommandBufferAllocateInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        pNext: null(),
        commandPool: cmd_pool,
        level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        commandBufferCount: (OVK_FIF * CMDS_PER_SLOT) as u32,
    };
    if vkAllocateCommandBuffers(dev, &cbai, work_cmds.as_mut_ptr()) != VK_SUCCESS {
        return false;
    }

    let fci = VkFenceCreateInfo { sType: VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, pNext: null(), flags: 0 };
    for i in 0..OVK_FIF {
        let mut f = VK_NULL_HANDLE;
        if vkCreateFence(dev, &fci, null(), &mut f) != VK_SUCCESS {
            return false;
        }
        let base = i * CMDS_PER_SLOT;
        let mut vk = OVK_VK.lock();
        vk.slots[i].cmd = work_cmds[base];
        for k in 0..OVK_MAX_KICK_CMDS {
            vk.slots[i].kick_cmds[k] = work_cmds[base + 1 + k];
        }
        vk.slots[i].active_cmd_idx = 0;
        vk.slots[i].fence = f;
        vk.slots[i].submitted = false;
        vk.slots[i].desc_handle_seq = current_desc_handle_seq();
    }

    let up_usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT
        | VK_BUFFER_USAGE_TRANSFER_DST_BIT
        | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT
        | VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;
    let Some((up_buf, up_mem, up_flags)) = create_host_buffer(OVK_UPLOAD_CAP as u64, up_usage) else {
        return false;
    };
    let mut mem_types_desc = alloc::string::String::new();
    let mt_cnt = (mp.memoryTypeCount as usize).min(mp.memoryTypes.len());
    for i in 0..mt_cnt {
        use core::fmt::Write;
        if i > 0 {
            mem_types_desc.push(' ');
        }
        let mt = mp.memoryTypes[i];
        let _ = write!(mem_types_desc, "{i}:0x{:x}@h{}", mt.propertyFlags, mt.heapIndex);
    }
    log_rust_locked(format_args!("[ouncevk] upload_buf mem_flags=0x{:x} mem_types=[{}]", up_flags, mem_types_desc));
    let mut up_ptr = null_mut();
    if vkMapMemory(dev, up_mem, 0, OVK_UPLOAD_CAP as u64, 0, &mut up_ptr) != VK_SUCCESS || up_ptr.is_null() {
        vkDestroyBuffer(dev, up_buf, null());
        vkFreeMemory(dev, up_mem, null());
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
        sync_upload_remaining(&ws);
        if ws.slices.buckets.is_empty() {
            Some(core::mem::replace(&mut ws.slices, prealloc_slices))
        } else {
            None
        }
    };
    drop(old_slices);

    let mut dummy_usage = VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT
        | VK_BUFFER_USAGE_UNIFORM_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_STORAGE_TEXEL_BUFFER_BIT
        | VK_BUFFER_USAGE_VERTEX_BUFFER_BIT
        | VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT;
    if crate::ovk_vk::xfb::enabled() {
        dummy_usage |= crate::vk_ffi::VK_BUFFER_USAGE_TRANSFORM_FEEDBACK_BUFFER_BIT_EXT;
    }
    let Some((dummy_buf, dummy_mem)) =
        create_buffer(65536, dummy_usage, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT)
    else {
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
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC, descriptorCount: 16384 },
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

                // Unbound NVN texture slots sample as transparent black (0, 0, 0, 0) on Maxwell hardware.
                let black: u32 = 0x0000_0000;
                core::ptr::copy_nonoverlapping(&black as *const u32 as *const u8, up_ptr as *mut u8, 4);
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
    crate::ovk_vk::upload_stats::STATS.start_window(crate::ovk_vk::progress::now_ms());
    RES_READY.store(true, Ordering::Release);
    let _ = OVK_MAX_SW_IMAGES;
    true
}

pub(crate) unsafe fn shutdown_resources() {
    if !RES_READY.load(Ordering::Acquire) {
        return;
    }
    crate::ovk_vk::async_queue::stop_worker();
    work_lock();
    let guard = kanso_shims_tls_enter();
    if !RES_READY.load(Ordering::Acquire) {
        kanso_shims_tls_exit(guard);
        work_unlock();
        return;
    }
    let dev = OVK_VK.lock().dev;
    crate::ovk_vk::async_pipe::stop_workers();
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
        crate::ovk_vk::tex::retired_buf_views_all_done_locked();
        crate::ovk_vk::tex::retired_images_all_done_locked();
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
        vk.batch_lookups = None;
        crate::ovk_vk::draw::sync_gpu_written_meta(&[]);
        update_submitted_report_slots(&vk.slots);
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
            for slab in ws.const_slabs.drain(..) {
                if slab.buf != VK_NULL_HANDLE {
                    vkDestroyBuffer(dev, slab.buf, null());
                }
                if slab.mem != VK_NULL_HANDLE {
                    if !slab.ptr.is_null() {
                        vkUnmapMemory(dev, slab.mem);
                    }
                    vkFreeMemory(dev, slab.mem, null());
                }
            }
        }
        *ws = WorkBufState::new();
    }
    UPLOAD_REMAINING.store(0, Ordering::Release);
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
    fn uniform_reuse_requires_the_same_data_length_and_enough_zero_padding() {
        let mut cache = SliceCache::new();
        cache.insert(0x4000, 576, 0, 4352, false);
        // A shorter uniform at the same address must not see the old payload in its zero tail.
        assert_eq!(cache.get(0x4000, 144, 256, 4352), None);
        assert_eq!(cache.get(0x4000, 576, 256, 4864), None);
        assert_eq!(cache.get(0x4000, 576, 256, 4352), Some(0));
        assert_eq!(cache.get(0x4000, 512, 256, 256), Some(0));
        cache.invalidate_range(0x4000 + 576, 256);
        assert_eq!(cache.get(0x4000, 576, 256, 4352), Some(0));
    }

    #[test]
    fn slice_cache_range_invalidation_keeps_unrelated_slices_and_updates_in_place() {
        // Measured in build/runs/2026-12-09-bdsp40/loader.log: BDSP updates small UBOs ~500-1000x
        // per frame and uploads >128 distinct slices per frame. Full cache invalidation forced
        // 117 MiB/frame of redundant vertex/SSBO re-uploads and 3.1 synchronous ring flushes.
        let mut cache = SliceCache::new();
        for i in 0..500u64 {
            let addr = 0x1_0000_0000 + i * 0x10000;
            cache.insert(addr, 4096, (i as usize) * 256, 4096, true);
        }
        for i in 0..500u64 {
            let addr = 0x1_0000_0000 + i * 0x10000;
            assert_eq!(cache.get(addr, 4096, 256, 4096), Some((i as usize) * 256));
        }

        // Alignment mismatch rejects hit, smaller align hits.
        cache.insert(0x2_0000_0000, 1024, 128, 1024, true);
        assert_eq!(cache.get(0x2_0000_0000, 1024, 256, 1024), None);
        assert_eq!(cache.get(0x2_0000_0000, 1024, 128, 1024), Some(128));

        // UpdateUbo touching [0x1_000a_0800 .. +256) invalidates only entry 10.
        let ubo_addr = 0x1_0000_0000 + 10 * 0x10000 + 0x800;
        cache.invalidate_range(ubo_addr, 256);
        assert_eq!(cache.get(0x1_0000_0000 + 10 * 0x10000, 4096, 256, 4096), None);
        assert_eq!(cache.get(0x1_0000_0000 + 9 * 0x10000, 4096, 256, 4096), Some(9 * 256));
        assert_eq!(cache.get(0x1_0000_0000 + 11 * 0x10000, 4096, 256, 4096), Some(11 * 256));

        // Re-inserting an invalidated address reuses its slot in-place.
        let keys_before = cache.keys.len();
        cache.insert(0x1_0000_0000 + 10 * 0x10000, 4096, 0xABC00, 4096, true);
        assert_eq!(cache.keys.len(), keys_before);
        assert_eq!(cache.get(0x1_0000_0000 + 10 * 0x10000, 4096, 256, 4096), Some(0xABC00));
    }

    #[test]
    fn fast_hash_bytes_is_deterministic_and_sensitive_to_every_byte() {
        for len in [71usize, 259] {
            let mut data = vec![0u8; len];
            for (i, b) in data.iter_mut().enumerate() {
                *b = (i as u8).wrapping_mul(13).wrapping_add(7);
            }
            let base = fast_hash_bytes(&data);
            assert_eq!(base, fast_hash_bytes(&data));
            assert_ne!(base, fast_hash_bytes(&[]));
            for i in 0..data.len() {
                data[i] ^= 0x01;
                assert_ne!(fast_hash_bytes(&data), base, "bit flip at byte {i} (len {len}) collided");
                data[i] ^= 0x01;
            }
        }
    }

    #[test]
    fn reusing_an_overlapping_slot_invalidates_the_old_mirror_not_the_source_hash() {
        // The character-select instance data moves by 0x400 between frames,
        // but each copy spans 0x600. The CPU can later restore the old bytes.
        let mut cache = StaticBufCache::new();
        for addr in [0xa300, 0xa700, 0xad00] {
            cache.upsert(StaticBufEntry {
                gpu_addr: addr,
                end: addr + 0x600,
                len: 0x600,
                live: true,
                synced: true,
                hash: 42,
                ..Default::default()
            });
        }
        cache.note_mirror_write(0xa700, 0x600);
        assert!(!cache.get_mut_live(0xa300).unwrap().synced);
        assert_eq!(cache.get_mut_live(0xa300).unwrap().hash, 42);
        assert!(cache.get_mut_live(0xa700).unwrap().synced);
        assert!(cache.get_mut_live(0xad00).unwrap().synced);
        cache.note_mirror_write(0xa300, 0x600);
        assert!(!cache.get_mut_live(0xa700).unwrap().synced);
    }

    #[test]
    fn static_buf_cache_tracks_stable_hits_mutations_and_range_invalidation() {
        let mut sc = StaticBufCache::new();
        let entry = StaticBufEntry {
            gpu_addr: 0x3_0000_0000,
            end: 0x3_0000_2000,
            len: 0x2000,
            hash: 0x1122_3344_5566_7788,
            probe_hash: 0x1122_3344,
            stable_hits: 1,
            last_batch: 1,
            synced: false,
            live: true,
            vk_buf: VK_NULL_HANDLE,
            poff: 0x100,
            ..StaticBufEntry::default()
        };
        sc.upsert(entry);
        assert_eq!(sc.live_count, 1);
        let hit = sc.get_mut_live(0x3_0000_0000).expect("live entry");
        hit.stable_hits = 2;
        hit.synced = true;
        assert_eq!(sc.get_mut_live(0x3_0000_0000).map(|e| e.synced), Some(true));

        // Overlapping invalidation drops only affected entry.
        sc.upsert(StaticBufEntry { gpu_addr: 0x3_0001_0000, end: 0x3_0001_1000, len: 0x1000, ..entry });
        assert_eq!(sc.live_count, 2);
        sc.invalidate_range(0x3_0000_1800, 0x100);
        assert!(sc.get_mut_live(0x3_0000_0000).is_none());
        assert!(sc.get_mut_live(0x3_0001_0000).is_some());
        assert_eq!(sc.live_count, 1);
    }

    #[test]
    fn pool_sync_and_dirty_pages_copies_only_dirty_4k_pages() {
        let mut cpu = vec![0xAAu8; 4096 * 3];
        let mut mapped = vec![0x00u8; 4096 * 3];
        let fake_vk_buf = 0x1234usize as VkBuffer;
        let mut pool = OuncePool {
            in_use: true,
            cpu: cpu.as_mut_ptr(),
            mapped: mapped.as_mut_ptr() as *mut core::ffi::c_void,
            size: cpu.len(),
            vk_buf: fake_vk_buf,
            vk_sz: cpu.len(),
            synced_pages: vec![0u64; 1],
            synced_pages_len: core::sync::atomic::AtomicUsize::new(1),
            ..OuncePool::default()
        };
        unsafe {
            // Initial sync on page 0 and page 2 leaves page 1 untouched.
            assert!(pool_sync_pages_locked(&mut pool, 0, 128).is_some());
            assert!(mapped[..4096].iter().all(|&b| b == 0xAA));
            assert!(mapped[4096..8192].iter().all(|&b| b == 0x00));

            // Subsequent sync skips already-synced page 0 even if cpu changed without dirtying.
            cpu[0] = 0xBB;
            assert!(pool_sync_pages_locked(&mut pool, 0, 128).is_some());
            assert_eq!(mapped[0], 0xAA);

            // Marking page 0 dirty causes next sync to copy the updated page.
            pool_mark_dirty_pages(&mut pool, 0, 64);
            assert!(pool_sync_pages_locked(&mut pool, 0, 128).is_some());
            assert_eq!(mapped[0], 0xBB);
        }
    }

    #[test]
    fn find_pool_range_uses_sorted_pool_gpu_ranges() {
        let ranges =
            [(0x9_0000_0000, 0x9_0000_2000, 0), (0x9_1000_0000, 0x9_1000_3000, 3), (0x9_2000_0000, 0x9_2000_1000, 7)];
        assert_eq!(lookup_sorted_pool_range(&ranges, 0x8_FFFF_F000), None);
        assert_eq!(lookup_sorted_pool_range(&ranges, 0x9_0000_0000), Some((0x9_0000_0000, 0x9_0000_2000, 0)));
        assert_eq!(lookup_sorted_pool_range(&ranges, 0x9_0000_1FFF), Some((0x9_0000_0000, 0x9_0000_2000, 0)));
        assert_eq!(lookup_sorted_pool_range(&ranges, 0x9_0000_2000), None);
        assert_eq!(lookup_sorted_pool_range(&ranges, 0x9_0500_0000), None);
        assert_eq!(lookup_sorted_pool_range(&ranges, 0x9_1000_2800), Some((0x9_1000_0000, 0x9_1000_3000, 3)));
        assert_eq!(lookup_sorted_pool_range(&ranges, 0x9_2000_0FFF), Some((0x9_2000_0000, 0x9_2000_1000, 7)));
        assert_eq!(lookup_sorted_pool_range(&ranges, 0x9_2000_1000), None);
    }

    #[test]
    fn probe_hash_detects_start_middle_end_and_length_changes() {
        for &len in &[64usize, 256, 257, 4096, 131072] {
            let data: Vec<u8> = (0..len).map(|i| (i.wrapping_mul(37) ^ (i >> 3)) as u8).collect();
            let base = probe_hash_bytes(&data);
            if len <= 256 {
                assert_eq!(base, fast_hash_bytes(&data));
            }
            assert_ne!(probe_hash_bytes(&data[..len - 1]), base);
            let positions: Vec<usize> =
                [0, 256, 1024, 4096, 16384, 65536, len / 2, len - 1].into_iter().filter(|&p| p < len).collect();
            for pos in positions {
                let mut mutated = data.clone();
                mutated[pos] ^= 0x80;
                assert_ne!(probe_hash_bytes(&mutated), base, "pos={pos} len={len}");
            }
        }
    }

    #[test]
    fn static_buf_marks_churning_buffer_dynamic() {
        let mut sbc = StaticBufCache::new();
        let addr = 0x102ba_0000u64;
        sbc.upsert(StaticBufEntry {
            gpu_addr: addr,
            end: addr + 4096,
            len: 4096,
            hash: 1,
            probe_hash: 2,
            stable_hits: 1,
            last_batch: 1,
            churn_count: 0,
            dynamic: false,
            synced: false,
            live: true,
            vk_buf: VK_NULL_HANDLE,
            poff: 0,
        });
        let e = sbc.get_mut_live(addr).expect("live");
        for _ in 0..STATIC_DYNAMIC_CHURN_LIMIT {
            e.churn_count = e.churn_count.saturating_add(1);
            e.dynamic = e.churn_count >= STATIC_DYNAMIC_CHURN_LIMIT;
        }
        assert!(e.dynamic);

        sbc.invalidate_range(addr, 4096);
        assert!(sbc.get_mut_live(addr).is_none());
        let idx = sbc.find_slot(addr);
        assert!(idx.is_none());
        assert_eq!(sbc.entries[0].churn_count, 0);
        assert!(!sbc.entries[0].dynamic);
    }

    #[test]
    fn slice_cache_subrange_hit_respects_alignment_reserve_and_invalidation() {
        let mut sc = SliceCache::new_preallocated();
        let base = 0x102ba_0000u64;
        let total = 64 * 1024;
        sc.insert(base, total, 0x1000, 1, true);

        // Sub-ranges inside the uploaded 64 KiB slice hit with their relative offset.
        assert_eq!(sc.get(base + 0x8c0, total - 0x8c0, 1, 1), Some(0x1000 + 0x8c0));
        assert_eq!(sc.get(base + 0x960, total - 0x960, 1, 1), Some(0x1000 + 0x960));

        // Zero-padded short UBOs (reserve > size) never reuse a sub-range.
        assert_eq!(sc.get(base + 0x960, 64, 256, 256), None);

        // Strict alignment requirement rejects an unaligned sub-offset, while align=1 accepts natural alignment.
        assert_eq!(sc.get(base + 0x960, 1024, 256, 1), None);
        assert_eq!(sc.get(base + 0x960, 1024, 16, 1), Some(0x1000 + 0x960));

        // Invalidation inside the range drops the containing large slice.
        sc.invalidate_range(base + 0x900, 64);
        assert_eq!(sc.get(base + 0x8c0, total - 0x8c0, 1, 1), None);
        assert_eq!(sc.get(base + 0x960, total - 0x960, 1, 1), None);
    }

    #[test]
    fn static_buf_cache_subrange_hit_in_batch_and_invalidation() {
        let mut sbc = StaticBufCache::new();
        let base = 0x102ba_0000u64;
        let len = 64 * 1024usize;
        let fake_buf = 0x5678usize as VkBuffer;
        sbc.upsert(StaticBufEntry {
            gpu_addr: base,
            end: base + len as u64,
            len,
            hash: 11,
            probe_hash: 22,
            stable_hits: 3,
            last_batch: 7,
            synced: true,
            live: true,
            vk_buf: fake_buf,
            poff: 0x2000,
            ..StaticBufEntry::default()
        });
        let idx = sbc.find_slot(base).expect("inserted") as u32;
        sbc.note_batch_synced(7, idx);

        // Sub-range within same batch hits with relative pool offset.
        assert_eq!(
            sbc.find_containing_in_batch(7, base + 0x8c0, len - 0x8c0, 1),
            Some((fake_buf, 0x28c0, len - 0x8c0, None))
        );
        // Wrong batch misses.
        assert_eq!(sbc.find_containing_in_batch(8, base + 0x8c0, len - 0x8c0, 1), None);
        // Alignment constraints are respected.
        assert_eq!(sbc.find_containing_in_batch(7, base + 0x8c0, len - 0x8c0, 256), None);
        assert_eq!(
            sbc.find_containing_in_batch(7, base + 0x8c0, len - 0x8c0, 16),
            Some((fake_buf, 0x28c0, len - 0x8c0, None))
        );
        // Overlapping invalidation removes eligibility.
        sbc.invalidate_range(base + 0x900, 64);
        assert_eq!(sbc.find_containing_in_batch(7, base + 0x8c0, len - 0x8c0, 1), None);
    }

    #[test]
    fn static_buf_bloom_skips_disjoint_blocks_and_handles_boundaries_overflow_and_clear() {
        let mut sbc = StaticBufCache::new();
        // Spans across 64 KiB boundary: [0x4_0000_ff00 .. 0x4_0001_0200).
        sbc.upsert(StaticBufEntry {
            gpu_addr: 0x4_0000_ff00,
            end: 0x4_0001_0200,
            len: 0x300,
            live: true,
            ..StaticBufEntry::default()
        });
        assert!(!sbc.may_overlap_blocks(0x4_0002_0000, 0x4_0002_1000));
        assert!(sbc.may_overlap_blocks(0x4_0001_0000, 0x4_0001_0040));

        // Disjoint 64 KiB block invalidation keeps the live entry untouched.
        sbc.invalidate_range(0x4_0002_0000, 0x100);
        assert_eq!(sbc.live_count, 1);

        // Cross-boundary block invalidation drops it and resets empty bloom state.
        sbc.invalidate_range(0x4_0001_0000, 0x40);
        assert_eq!(sbc.live_count, 0);
        assert_eq!(sbc.block_bloom, [0; 64]);
        assert!(!sbc.bloom_overflow);

        // Large (> 8 MiB, > 128 x 64 KiB blocks) entry triggers overflow fallback and still invalidates cleanly.
        sbc.upsert(StaticBufEntry {
            gpu_addr: 0x5_0000_0000,
            end: 0x5_0100_0000,
            len: 0x0100_0000,
            live: true,
            ..StaticBufEntry::default()
        });
        assert!(sbc.bloom_overflow);
        sbc.invalidate_range(0x5_0080_0000, 0x100);
        assert_eq!(sbc.live_count, 0);
        assert!(!sbc.bloom_overflow);

        // Clear resets bloom state even from overflow.
        sbc.upsert(StaticBufEntry {
            gpu_addr: 0x6_0000_0000,
            end: 0x6_0100_0000,
            len: 0x0100_0000,
            live: true,
            ..StaticBufEntry::default()
        });
        assert!(sbc.bloom_overflow);
        sbc.clear();
        assert_eq!(sbc.live_count, 0);
        assert_eq!(sbc.block_bloom, [0; 64]);
        assert!(!sbc.bloom_overflow);
    }

    #[test]
    fn static_buf_compact_evict_preserves_promoted_entries_under_transient_flood() {
        let mut sbc = StaticBufCache::new();
        let promoted_count = 64u64;
        for i in 0..promoted_count {
            let addr = 0x1_0000_0000 + i * 0x1000;
            sbc.upsert(StaticBufEntry {
                gpu_addr: addr,
                end: addr + 0x800,
                len: 0x800,
                stable_hits: 10,
                last_batch: 5,
                synced: true,
                live: true,
                vk_buf: 0xABCD,
                ..StaticBufEntry::default()
            });
        }
        for j in 0..(STATIC_BUF_CAP as u64 + 128) {
            let addr = 0x2_0000_0000 + j * 0x1000;
            let batch = if j < STATIC_BUF_CAP as u64 - 64 { 1 } else { 5 };
            sbc.upsert(StaticBufEntry {
                gpu_addr: addr,
                end: addr + 0x400,
                len: 0x400,
                stable_hits: 1,
                last_batch: batch,
                synced: false,
                live: true,
                ..StaticBufEntry::default()
            });
        }
        assert!(sbc.entries.len() < STATIC_BUF_CAP);
        assert_eq!(sbc.live_count, sbc.entries.len());
        for i in 0..promoted_count {
            let addr = 0x1_0000_0000 + i * 0x1000;
            let idx = sbc.find_slot(addr).expect("promoted entry must survive transient flood");
            assert!(sbc.entries[idx].synced);
            assert_eq!(sbc.entries[idx].vk_buf, 0xABCD);
        }
        // Stale transient 1-hit entries from batch 1 were compacted out.
        assert!(sbc.find_slot(0x2_0000_0000).is_none());
        // Most recent transient entry still present.
        let last_addr = 0x2_0000_0000 + (STATIC_BUF_CAP as u64 + 127) * 0x1000;
        assert!(sbc.find_slot(last_addr).is_some());
    }

    #[test]
    fn submitted_report_slots_and_try_work_lock_reflect_state() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        while !try_work_lock() {}
        // Holding WORK_LOCK blocks a concurrent try_work_lock attempt.
        assert!(!try_work_lock());
        work_unlock();
        assert!(try_work_lock());
        work_unlock();

        let mut slots: [crate::ovk_types::OvkWorkSlot; OVK_FIF] = core::array::from_fn(|_| Default::default());
        update_submitted_report_slots(&slots);
        assert_eq!(SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire), 0);

        slots[0].submitted = true;
        update_submitted_report_slots(&slots);
        assert_eq!(SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire), 0);

        slots[0].pending_reports.push(PendingCounterReport { kind: Some(0), val: 0, counter: 0, addr: 0x1000 });
        update_submitted_report_slots(&slots);
        assert_eq!(SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire), 1);

        slots[1].submitted = true;
        slots[1].pending_reports.push(PendingCounterReport { kind: None, val: 7, counter: 0, addr: 0x2000 });
        update_submitted_report_slots(&slots);
        assert_eq!(SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire), 2);

        slots[0].submitted = false;
        slots[0].pending_reports.clear();
        slots[1].submitted = false;
        slots[1].pending_reports.clear();
        update_submitted_report_slots(&slots);
        assert_eq!(SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire), 0);
    }

    #[test]
    fn try_poll_completed_reports_is_noop_when_no_slots_have_reports_even_under_work_lock() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let slots: [crate::ovk_types::OvkWorkSlot; OVK_FIF] = core::array::from_fn(|_| Default::default());
        update_submitted_report_slots(&slots);
        assert_eq!(SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire), 0);

        while !try_work_lock() {}
        unsafe {
            try_poll_completed_reports();
        }
        assert!(!try_work_lock());
        work_unlock();
    }

    #[test]
    fn ubo_shadow_cache_hits_updates_partially_skips_unchanged_and_evicts_lru() {
        let mut cache = UboShadowCache::new();
        let backing = vec![0x11u8; 512];
        unsafe {
            assert!(cache.insert_from_raw(0x1000, 512, backing.as_ptr()).is_some());
            assert_eq!(cache.get(0x1000, 512).unwrap(), backing.as_slice());
            // Subrange hit inside the cached UBO.
            assert_eq!(cache.get(0x1040, 128).unwrap(), &backing[0x40..0xC0]);

            // Partial overlap invalidates prior entry cleanly.
            let small = [0x22u8; 64];
            assert!(cache.insert_from_raw(0x1100, 64, small.as_ptr()).is_some());
            assert!(cache.get(0x1000, 512).is_none());
            assert_eq!(cache.get(0x1100, 64).unwrap(), &small);

            cache.clear();
            assert!(cache.get(0x1100, 64).is_none());
            let prev_cap = cache.entries[0].data.capacity();
            assert!(prev_cap >= 64);

            // LRU eviction when inserting > UBO_SHADOW_CAP distinct UBOs.
            for i in 0..=UBO_SHADOW_CAP {
                let b = [i as u8; 256];
                assert!(cache.insert_from_raw(0x2000 + (i as u64) * 0x1000, 256, b.as_ptr()).is_some());
            }
            assert!(cache.get(0x2000, 256).is_none());
            assert_eq!(cache.get(0x2000 + (UBO_SHADOW_CAP as u64) * 0x1000, 256).unwrap()[0], UBO_SHADOW_CAP as u8);
            cache.invalidate_range(0x2000 + (UBO_SHADOW_CAP as u64) * 0x1000, 16);
            assert!(cache.get(0x2000 + (UBO_SHADOW_CAP as u64) * 0x1000, 256).is_none());
        }

        // Test apply_ubo_updates_locked end-to-end with chunked updates.
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        invalidate_slice_cache();
        let mut guest_mem = [0xAAu8; 256];
        let mut c0 = [0xAAu8; 64];
        c0[0..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let c1 = [0xAAu8; 64];
        let cmds = [
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x3000, size: 64, data: c0 },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x3040, size: 64, data: c1 },
        ];
        unsafe {
            // Miss initially: populates shadow and writes both chunks, marks dirty [0x3000..0x3080).
            let (n, dirty) = apply_ubo_updates_locked(0x3000, guest_mem.as_mut_ptr(), 256, &cmds);
            // Total is 128B (<256B), so populate via insert_from_raw first then verify hit skip!
            assert_eq!(n, 2);
            assert_eq!(dirty, Some((0x3000, 128)));
            assert_eq!(&guest_mem[0..8], &[1, 2, 3, 4, 5, 6, 7, 8]);

            WORK_STATE.lock().ubo_shadows.insert_from_raw(0x3000, 256, guest_mem.as_ptr());
            // Identical update hits shadow and returns dirty=None!
            let (n2, dirty2) = apply_ubo_updates_locked(0x3000, guest_mem.as_mut_ptr(), 256, &cmds);
            assert_eq!(n2, 2);
            assert_eq!(dirty2, None);

            // Second chunk changed only -> returns dirty only for [0x3040..0x3080).
            let mut cmds_partial = cmds.clone();
            cmds_partial[1] = kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x3040, size: 64, data: [0x55u8; 64] };
            let (n3, dirty3) = apply_ubo_updates_locked(0x3000, guest_mem.as_mut_ptr(), 256, &cmds_partial);
            assert_eq!(n3, 2);
            assert_eq!(dirty3, Some((0x3040, 64)));
            // dp writeback is deferred until flush_ubo_shadows / range flush.
            assert_eq!(guest_mem[64], 0xAA);
            flush_ubo_shadows();
            assert_eq!(guest_mem[64], 0x55);
            assert_eq!(WORK_STATE.lock().ubo_shadows.get(0x3040, 64).unwrap(), &[0x55u8; 64]);
        }
        invalidate_slice_cache();
    }

    #[test]
    fn slice_cache_block_invalidation_handles_single_cross_reinsert_and_huge_ranges() {
        let mut sc = SliceCache::new_preallocated();
        // Single-block entries in block 0x10_0000 and block 0x10_0001.
        sc.insert(0x10_0000_0100, 256, 100, 256, true);
        sc.insert(0x10_0000_0400, 256, 200, 256, true);
        sc.insert(0x10_0001_0100, 256, 300, 256, true);
        assert_eq!(sc.live_count, 3);

        // Partial invalidation in block 0x10_0000 evicts only the overlapping slice.
        sc.invalidate_range(0x10_0000_0100, 64);
        assert_eq!(sc.get(0x10_0000_0100, 256, 1, 256), None);
        assert_eq!(sc.get(0x10_0000_0400, 256, 1, 256), Some(200));
        assert_eq!(sc.get(0x10_0001_0100, 256, 1, 256), Some(300));
        assert_eq!(sc.live_count, 2);

        // Cross-block entry crossing 0x10_0002_FF00..0x10_0003_0100.
        sc.insert(0x10_0002_FF00, 512, 400, 512, true);
        assert_eq!(sc.live_count, 3);
        sc.invalidate_range(0x10_0003_0000, 64);
        assert_eq!(sc.get(0x10_0002_FF00, 512, 1, 512), None);
        assert_eq!(sc.live_count, 2);

        // Re-inserting an existing key after upgrading single-block -> cross-block must never double-decrement live_count.
        sc.insert(0x10_0000_0400, 0x2_0000, 500, 0x2_0000, true);
        assert_eq!(sc.live_count, 2);
        sc.invalidate_range(0x10_0000_0400, 64);
        assert_eq!(sc.get(0x10_0000_0400, 0x2_0000, 1, 0x2_0000), None);
        assert_eq!(sc.live_count, 1);

        // Huge (>= 16 MiB) invalidation sweeps everything remaining cleanly.
        sc.invalidate_range(0x10_0000_0000, 0x0200_0000);
        assert_eq!(sc.get(0x10_0001_0100, 256, 1, 256), None);
        assert_eq!(sc.live_count, 0);
        assert_eq!(sc.min_addr, u64::MAX);
        assert_eq!(sc.max_end, 0);
    }

    #[test]
    fn ubo_only_slice_invalidation_preserves_slice_epoch() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut sc = SliceCache::new_preallocated();
        let e0 = current_slice_epoch();

        // UBO-only slice invalidation must not bump SLICE_EPOCH.
        sc.insert(0x20_0000_0000, 256, 100, 256, false);
        sc.invalidate_range(0x20_0000_0000, 256);
        assert_eq!(current_slice_epoch(), e0);

        // Non-UBO slice invalidation must bump SLICE_EPOCH.
        sc.insert(0x20_0000_1000, 256, 200, 256, true);
        sc.invalidate_range(0x20_0000_1000, 256);
        let e1 = current_slice_epoch();
        assert!(e1 > e0);

        // A UBO slice subsequently read via get_mut_mark(..., true) (VB/IB reuse) becomes non-UBO and bumps on invalidation.
        sc.insert(0x20_0000_2000, 256, 300, 256, false);
        assert_eq!(sc.get_mut_mark(0x20_0000_2000, 256, 1, 256, true), Some(300));
        sc.invalidate_range(0x20_0000_2000, 256);
        let e2 = current_slice_epoch();
        assert!(e2 > e1);
    }

    #[test]
    fn apply_pool_ubo_updates_coalesces_non_contiguous_writes_in_same_pool() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        invalidate_slice_cache();

        let pool_base = 0x4_0000_0000u64;
        let mut pool_mem = vec![0u8; 4096];
        let cmds = [
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: pool_base + 0x100, size: 64, data: [0x11u8; 64] },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: pool_base + 0x140, size: 64, data: [0x22u8; 64] },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: pool_base + 0x500, size: 64, data: [0x33u8; 64] },
            // Out-of-pool command stops coalescing.
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: pool_base + 0x2000, size: 64, data: [0x44u8; 64] },
        ];
        unsafe {
            let (n, dirty) = apply_pool_ubo_updates_locked(pool_base, pool_base + 4096, pool_mem.as_mut_ptr(), &cmds);
            assert_eq!(n, 3);
            assert_eq!(dirty, Some((pool_base + 0x100, 0x440)));
            assert_eq!(&pool_mem[0x100..0x140], &[0x11u8; 64]);
            assert_eq!(&pool_mem[0x140..0x180], &[0x22u8; 64]);
            assert_eq!(&pool_mem[0x500..0x540], &[0x33u8; 64]);
        }
        invalidate_slice_cache();
    }

    #[test]
    fn desc_and_persistent_buf_epochs_advance_on_invalidation() {
        let mut sbc = StaticBufCache::new();
        sbc.upsert(StaticBufEntry {
            gpu_addr: 0x7_0000_0000,
            end: 0x7_0000_0800,
            len: 0x800,
            live: true,
            ..StaticBufEntry::default()
        });
        let pb0 = current_persistent_buf_epoch();
        // Disjoint invalidation does not bump persistent buffer epoch.
        sbc.invalidate_range(0x7_0002_0000, 0x100);
        assert_eq!(current_persistent_buf_epoch(), pb0);
        // Overlapping invalidation drops live entry and bumps persistent buffer epoch.
        sbc.invalidate_range(0x7_0000_0000, 0x100);
        let pb1 = current_persistent_buf_epoch();
        assert!(pb1 > pb0);

        let mut words = [u64::MAX; 1];
        let mut pool = OuncePool::default();
        pool.synced_pages.extend_from_slice(&words);
        pool.synced_pages_len.store(pool.synced_pages.len(), Ordering::Release);
        let cp1 = current_cached_pool_epoch();
        unsafe {
            pool_mark_dirty_pages(&mut pool, 0, 4096);
        }
        // Dirtying a cached pool page bumps CACHED_POOL_EPOCH, NOT PERSISTENT_BUF_EPOCH.
        assert_eq!(current_persistent_buf_epoch(), pb1);
        let cp2 = current_cached_pool_epoch();
        assert!(cp2 > cp1);
        // Repeating on already-dirty page must NOT bump cached pool epoch.
        unsafe {
            pool_mark_dirty_pages(&mut pool, 0, 4096);
        }
        assert_eq!(current_cached_pool_epoch(), cp2);
        let _ = &mut words;

        let de0 = current_desc_epoch();
        bump_desc_epoch();
        assert!(current_desc_epoch() > de0);
    }

    #[test]
    fn desc_handle_log_collects_non_null_handles_and_reports_overflow() {
        let mut s0 = current_desc_handle_seq();
        note_destroyed_desc_handle(VK_NULL_HANDLE);
        assert_eq!(current_desc_handle_seq(), s0);

        note_destroyed_desc_handle(0x1111);
        note_destroyed_desc_handle(0x2222);
        let mut out = [0u64; 16];
        let (n, s1) = collect_destroyed_desc_handles(s0, &mut out).expect("within capacity");
        assert!(n >= 2);
        assert!(out[..n].contains(&0x1111));
        assert!(out[..n].contains(&0x2222));
        assert_eq!(collect_destroyed_desc_handles(s1, &mut out), Some((0, s1)));
        s0 = s1;

        for i in 0..200 {
            note_destroyed_desc_handle(0x20_0000 + i as u64);
        }
        let mut mid = [0u64; 512];
        let (n_mid, s2) = collect_destroyed_desc_handles(s0, &mut mid).expect("200 fits in 1024 ring");
        assert_eq!(n_mid, 200);
        s0 = s2;

        for i in 0..(DESC_HANDLE_LOG_CAP + 4) {
            note_destroyed_desc_handle(0x10_0000 + i as u64);
        }
        let mut big = [0u64; DESC_HANDLE_LOG_CAP + 16];
        assert_eq!(collect_destroyed_desc_handles(s0, &mut big), None);
    }

    #[test]
    fn static_buf_subrange_hit_and_prefix_growth_preserve_static_status() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut guest = vec![0u8; 8192];
        for (i, b) in guest.iter_mut().enumerate() {
            *b = (i.wrapping_mul(31) ^ 0x5A) as u8;
        }
        let mut mirror = vec![0u8; 8192];
        let gpu_base = 0x7_0000_0000u64;
        let pool_key = 0x7_9999_0000u64;
        let fake_vk_buf = 0xCAFE_BABEu64;
        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(alloc::boxed::Box::new(OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    cpu: guest.as_mut_ptr(),
                    size: guest.len(),
                    gpu_base,
                    flags: POOL_FLAG_CPU_UNCACHED,
                    vk_buf: fake_vk_buf,
                    vk_sz: mirror.len(),
                    mapped: mirror.as_mut_ptr() as *mut core::ffi::c_void,
                    ..OuncePool::default()
                }));
                let idx = tbl.pools.len() - 1;
                tbl.pool_gpu_ranges.push((gpu_base, gpu_base + guest.len() as u64, idx));
                tbl.pool_gpu_ranges.sort_by_key(|&(b, _, _)| b);
            }
            crate::ovk_nvn::bump_cpu_pool_epoch();
            let mut sc = OvkSubmitCtx::default();
            invalidate_static_buf_range(gpu_base, guest.len());

            // 1) Observe 2048 B twice across batches -> promoted & synced.
            WORK_STATE.lock().batch_gen = 100;
            assert!(matches!(try_bind_persistent_buf_locked(&mut sc, gpu_base, 2048, 16), PersistentBufResult::Miss));
            WORK_STATE.lock().batch_gen = 101;
            assert!(matches!(
                try_bind_persistent_buf_locked(&mut sc, gpu_base, 2048, 16),
                PersistentBufResult::Hit(b, 0, 2048, None, false) if b == fake_vk_buf
            ));

            // 2) Sub-range request (1024 B < 2048 B) returns full synced len (2048 B) without marking dynamic or incrementing churn.
            WORK_STATE.lock().batch_gen = 102;
            assert!(matches!(
                try_bind_persistent_buf_locked(&mut sc, gpu_base, 1024, 16),
                PersistentBufResult::Hit(b, 0, 2048, None, false) if b == fake_vk_buf
            ));
            {
                let ws = WORK_STATE.lock();
                let idx = ws.static_bufs.find_slot(gpu_base).expect("entry");
                assert_eq!(ws.static_bufs.entries[idx].churn_count, 0);
                assert!(!ws.static_bufs.entries[idx].dynamic);
                assert_eq!(ws.static_bufs.entries[idx].len, 2048);
            }

            // 3) Prefix-preserving growth (4096 B > 2048 B with identical first 2048 B) grows and syncs without churn.
            WORK_STATE.lock().batch_gen = 103;
            assert!(matches!(
                try_bind_persistent_buf_locked(&mut sc, gpu_base, 4096, 16),
                PersistentBufResult::Hit(b, 0, 4096, None, false) if b == fake_vk_buf
            ));
            {
                let ws = WORK_STATE.lock();
                let idx = ws.static_bufs.find_slot(gpu_base).expect("entry");
                assert_eq!(ws.static_bufs.entries[idx].churn_count, 0);
                assert!(!ws.static_bufs.entries[idx].dynamic);
                assert_eq!(ws.static_bufs.entries[idx].len, 4096);
            }
            assert_eq!(&mirror[..4096], &guest[..4096]);

            // 4) Mutating prefix bytes still increments churn_count and marks dynamic after limit.
            for step in 0..STATIC_DYNAMIC_CHURN_LIMIT {
                guest[0] ^= 0xFF;
                WORK_STATE.lock().batch_gen = 104 + step as u32;
                let res = try_bind_persistent_buf_locked(&mut sc, gpu_base, 4096, 16);
                if step + 1 == STATIC_DYNAMIC_CHURN_LIMIT {
                    assert!(matches!(res, PersistentBufResult::Dynamic));
                }
            }

            invalidate_static_buf_range(gpu_base, guest.len());
            let mut tbl = NVN_TABLES.lock();
            tbl.pool_gpu_ranges.retain(|&(b, _, _)| b != gpu_base);
            tbl.pools.retain(|p| p.key_obj != pool_key);
            crate::ovk_nvn::bump_cpu_pool_epoch();
        }
    }

    #[test]
    fn ubo_shadow_deferred_dp_writeback_flushes_on_range_and_batch_end() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        invalidate_slice_cache();

        let mut mem_a = [0u8; 512];
        let mut mem_b = [0u8; 512];
        let cmds_a = [
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0000_0000, size: 64, data: [0x11u8; 64] },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0000_0040, size: 64, data: [0x22u8; 64] },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0000_0080, size: 64, data: [0x33u8; 64] },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0000_00C0, size: 64, data: [0x44u8; 64] },
        ];
        let cmds_b = [
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0001_0000, size: 64, data: [0x55u8; 64] },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0001_0040, size: 64, data: [0x66u8; 64] },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0001_0080, size: 64, data: [0x77u8; 64] },
            kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0001_00C0, size: 64, data: [0x88u8; 64] },
        ];
        unsafe {
            assert_eq!(apply_ubo_updates_locked(0x5_0000_0000, mem_a.as_mut_ptr(), 512, &cmds_a).0, 4);
            assert_eq!(apply_ubo_updates_locked(0x5_0001_0000, mem_b.as_mut_ptr(), 512, &cmds_b).0, 4);
            // Both >=256B UBO updates defer dp copy until range or global flush.
            assert_eq!(mem_a[0], 0);
            assert_eq!(mem_b[0], 0);

            flush_ubo_shadow_range(0x5_0000_0000, 256);
            assert_eq!(&mem_a[0..64], &[0x11u8; 64]);
            assert_eq!(&mem_a[192..256], &[0x44u8; 64]);
            assert_eq!(mem_b[0], 0);

            // Modify mem_b via shadow hit and flush all.
            let mut cmds_b2 = cmds_b.clone();
            cmds_b2[1] = kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: 0x5_0001_0040, size: 64, data: [0x99u8; 64] };
            assert_eq!(apply_ubo_updates_locked(0x5_0001_0000, mem_b.as_mut_ptr(), 512, &cmds_b2).0, 4);
            assert_eq!(mem_b[64], 0);
            flush_ubo_shadows();
            assert_eq!(&mem_b[0..64], &[0x55u8; 64]);
            assert_eq!(&mem_b[64..128], &[0x99u8; 64]);
            assert_eq!(&mem_b[192..256], &[0x88u8; 64]);
        }
        invalidate_slice_cache();
    }

    #[test]
    fn ubo_shadow_cache_filters_non_update_ubo_pages() {
        let mut cache = UboShadowCache::new();
        assert!(!cache.is_ubo_upd_addr(0));
        assert!(!cache.is_ubo_upd_addr(0x10_0100));
        cache.note_ubo_upd_addr(0x10_0000);
        assert!(cache.is_ubo_upd_addr(0x10_0000));
        assert!(cache.is_ubo_upd_addr(0x10_FF00));
        assert!(!cache.is_ubo_upd_addr(0x11_0000));

        // Ring eviction after UBO_UPD_PAGE_CAP distinct pages keeps newest pages.
        for i in 0..(UBO_UPD_PAGE_CAP + 4) {
            cache.note_ubo_upd_addr(((i as u64) + 1) << 16);
        }
        assert!(!cache.is_ubo_upd_addr(1 << 16));
        assert!(cache.is_ubo_upd_addr(((UBO_UPD_PAGE_CAP as u64) + 4) << 16));
    }

    #[test]
    fn ubo_shadow_inline_upload_cache_reuses_and_invalidates_cleanly() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        invalidate_slice_cache();

        let base = 0x6_0000_0000u64;
        let mut guest = [0u8; 1024];
        {
            let mut ws = WORK_STATE.lock();
            ws.upload_base = 0;
            ws.upload_limit = 64 * 1024;
            ws.upload_off = 0;
            ws.ubo_shadows.note_ubo_upd_addr(base);
            unsafe {
                ws.ubo_shadows.insert_from_raw(base, 1024, guest.as_ptr());
            }
        }

        unsafe {
            let off1 = upload_slice_cached_locked(None, base, 256, 256, 256, crate::ovk_vk::upload_stats::Source::Ubo)
                .unwrap();
            assert_eq!(off1, 0);

            // Second read without intervening update reuses inline upload offset without advancing upload_off.
            let off2 = upload_slice_cached_locked(None, base, 256, 256, 256, crate::ovk_vk::upload_stats::Source::Ubo)
                .unwrap();
            assert_eq!(off2, off1);
            assert_eq!(WORK_STATE.lock().upload_off, 256);

            // Non-overlapping update past [0..256) keeps inline upload offset valid.
            let tail_cmds =
                [kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: base + 512, size: 64, data: [0x22u8; 64] }];
            let _ = apply_ubo_updates_locked(base + 512, guest[512..].as_mut_ptr(), 512, &tail_cmds);
            let off3 = upload_slice_cached_locked(None, base, 256, 256, 256, crate::ovk_vk::upload_stats::Source::Ubo)
                .unwrap();
            assert_eq!(off3, off1);

            // Overlapping update within [0..256) invalidates inline upload offset, so next upload allocates fresh.
            let head_cmds = [kanso_vk::cmd_ir::OvkCmd::UpdateUbo { dst_addr: base, size: 64, data: [0x33u8; 64] }];
            let _ = apply_ubo_updates_locked(base, guest.as_mut_ptr(), 256, &head_cmds);
            let off4 = upload_slice_cached_locked(None, base, 256, 256, 256, crate::ovk_vk::upload_stats::Source::Ubo)
                .unwrap();
            assert_eq!(off4, 256);
            assert_eq!(WORK_STATE.lock().upload_off, 512);
        }
        invalidate_slice_cache();
    }

    struct ScopedTestPool {
        pool_idx: usize,
        _backing: Vec<u8>,
    }

    impl ScopedTestPool {
        fn new(gpu_base: u64, size: usize) -> Self {
            let mut backing = vec![0x5Au8; size];
            let pool_idx = {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(OuncePool {
                    in_use: true,
                    gpu_base,
                    size,
                    cpu: backing.as_mut_ptr(),
                    ..OuncePool::default()
                }));
                tbl.pools.len() - 1
            };
            Self { pool_idx, _backing: backing }
        }
    }

    impl Drop for ScopedTestPool {
        fn drop(&mut self) {
            let mut tbl = NVN_TABLES.lock();
            if let Some(p) = tbl.pools.get_mut(self.pool_idx) {
                **p = OuncePool::default();
            }
        }
    }

    #[test]
    fn vertex_readahead_coalesces_advancing_ring_slices() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        invalidate_slice_cache();
        let base = 0x10_D000_0000u64;
        let _pool = ScopedTestPool::new(base, 512 * 1024);
        {
            let mut ws = WORK_STATE.lock();
            ws.upload_base = 0;
            ws.upload_limit = 1024 * 1024;
            ws.upload_off = 0;
        }

        unsafe {
            let off0 =
                upload_slice_cached_locked(None, base, 64 * 1024, 1, 1, crate::ovk_vk::upload_stats::Source::Vertex)
                    .unwrap();
            assert_eq!(off0, 0);
            // Coalesced 64 KiB + 256 KiB = 320 KiB read-ahead window.
            assert_eq!(WORK_STATE.lock().upload_off, 320 * 1024);

            // Advancing +0x60, +0xC0, and +0x30000 sub-ranges all hit SliceCache with 0 extra bytes copied.
            assert_eq!(try_get_cached_slice(base + 0x60, 64 * 1024, 1, 1), Some(off0 + 0x60));
            assert_eq!(try_get_cached_slice(base + 0xC0, 64 * 1024, 1, 1), Some(off0 + 0xC0));
            assert_eq!(try_get_cached_slice(base + 0x3_0000, 64 * 1024, 1, 1), Some(off0 + 0x3_0000));
            assert_eq!(WORK_STATE.lock().upload_off, 320 * 1024);
        }
        invalidate_slice_cache();
    }

    #[test]
    fn vertex_readahead_aligns_unaligned_start_for_16b_subhits() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        invalidate_slice_cache();
        let base = 0x10_E000_0000u64;
        let _pool = ScopedTestPool::new(base, 512 * 1024);
        {
            let mut ws = WORK_STATE.lock();
            ws.upload_base = 0;
            ws.upload_limit = 1024 * 1024;
            ws.upload_off = 0;
        }

        unsafe {
            let off_unaligned = upload_slice_cached_locked(
                None,
                base + 4,
                64 * 1024,
                1,
                1,
                crate::ovk_vk::upload_stats::Source::Vertex,
            )
            .unwrap();
            // Coalesced from `base` (lead=4), so returned offset is 4 and subsequent 16B-aligned sub-hit is aligned.
            assert_eq!(off_unaligned, 4);
            let sub = try_get_cached_slice(base + 0x20, 64 * 1024, 1, 1).unwrap();
            assert_eq!(sub, 0x20);
            assert_eq!(sub & 15, 0);
        }
        invalidate_slice_cache();
    }

    #[test]
    fn vertex_readahead_falls_back_when_upload_space_tight_or_ubo_shadow_overlaps() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        invalidate_slice_cache();
        let base = 0x10_F000_0000u64;
        let _pool = ScopedTestPool::new(base, 512 * 1024);

        // 1. Upload space fits 64 KiB but not 320 KiB -> falls back to exact 64 KiB without failing.
        {
            let mut ws = WORK_STATE.lock();
            ws.upload_base = 0;
            ws.upload_limit = 128 * 1024;
            ws.upload_off = 0;
        }
        unsafe {
            let off1 =
                upload_slice_cached_locked(None, base, 64 * 1024, 1, 1, crate::ovk_vk::upload_stats::Source::Vertex)
                    .unwrap();
            assert_eq!(off1, 0);
            assert_eq!(WORK_STATE.lock().upload_off, 64 * 1024);
        }

        // 2. Live UboShadowEntry overlaps the read-ahead tail -> falls back to exact 64 KiB.
        invalidate_slice_cache();
        let ubo_mem = [0u8; 512];
        {
            let mut ws = WORK_STATE.lock();
            ws.upload_base = 0;
            ws.upload_limit = 1024 * 1024;
            ws.upload_off = 0;
            unsafe {
                ws.ubo_shadows.insert_from_raw(base + 128 * 1024, 512, ubo_mem.as_ptr());
            }
        }
        unsafe {
            let off2 =
                upload_slice_cached_locked(None, base, 64 * 1024, 1, 1, crate::ovk_vk::upload_stats::Source::Vertex)
                    .unwrap();
            assert_eq!(off2, 0);
            assert_eq!(WORK_STATE.lock().upload_off, 64 * 1024);
        }
        invalidate_slice_cache();
    }

    #[test]
    fn should_poll_reports_now_throttles_within_window_and_resets_cleanly() {
        let last = AtomicU64::new(0);
        let min_ticks = 9600u64;
        // First call after reset (last == 0) always polls immediately.
        assert!(should_poll_reports_now(100_000, min_ticks, &last));
        assert_eq!(last.load(Ordering::Relaxed), 100_000);

        // Calls within min_ticks are throttled out.
        assert!(!should_poll_reports_now(100_001, min_ticks, &last));
        assert!(!should_poll_reports_now(100_000 + min_ticks - 1, min_ticks, &last));
        assert_eq!(last.load(Ordering::Relaxed), 100_000);

        // Once min_ticks elapse, polling resumes and updates last.
        assert!(should_poll_reports_now(100_000 + min_ticks, min_ticks, &last));
        assert_eq!(last.load(Ordering::Relaxed), 100_000 + min_ticks);

        // Resetting to 0 (as update_submitted_report_slots does on n == 0) allows immediate poll again.
        last.store(0, Ordering::Relaxed);
        assert!(should_poll_reports_now(100_000 + min_ticks + 5, min_ticks, &last));
    }

    #[test]
    fn is_immediate_query_report_defers_values_and_timestamps_only() {
        let mk = |kind| PendingCounterReport { kind, val: 1, counter: 1, addr: 0x1000 };
        assert!(!is_immediate_query_report(&mk(None)));
        assert!(!is_immediate_query_report(&mk(Some(kanso_vk::cmd_ir::NVN_COUNTER_TYPE_TIMESTAMP))));
        assert!(!is_immediate_query_report(&mk(Some(kanso_vk::cmd_ir::NVN_COUNTER_TYPE_TIMESTAMP_TOP))));
        assert!(is_immediate_query_report(&mk(Some(1))));
        assert!(is_immediate_query_report(&mk(Some(2))));
    }

    #[test]
    fn slice_cache_large_bounds_skip_disjoint_range() {
        let mut sc = SliceCache::new_preallocated();
        sc.insert(0x2000_0000, 8192, 0x100, 8192, true);
        assert_eq!(sc.large_min_addr, 0x2000_0000);
        assert_eq!(sc.large_max_end, 0x2000_2000);

        // Inside range hits sub-slice containment.
        assert_eq!(sc.get(0x2000_0400, 256, 16, 256), Some(0x500));
        // Completely below large_min_addr or above large_max_end misses without scanning.
        assert_eq!(sc.get(0x1000_0400, 256, 16, 256), None);
        assert_eq!(sc.get(0x2000_3000, 256, 16, 256), None);

        sc.clear();
        assert_eq!(sc.large_min_addr, u64::MAX);
        assert_eq!(sc.large_max_end, 0);
    }

    #[test]
    fn parses_gpu_sync_from_frame_token() {
        assert_eq!(parse_gpu_sync_from_frame(b""), 0);
        assert_eq!(parse_gpu_sync_from_frame(b"quiet draw"), 0);
        assert_eq!(parse_gpu_sync_from_frame(b"quiet draw from=4200\n"), 4200);
        assert_eq!(parse_gpu_sync_from_frame(b"from=123 quiet"), 123);
        assert_eq!(parse_gpu_sync_from_frame(b"from=abc"), 0);
    }

    #[test]
    fn report_only_batches_attach_to_inflight_slot_without_stealing_cur_slot() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut ram = [0u8; 64];
        const GPU_ADDR: u64 = 0x7100_0000_0000;
        {
            let mut tbl = crate::ovk_nvn::NVN_TABLES.lock();
            tbl.pools.push(Box::new(crate::ovk_types::OuncePool {
                in_use: true,
                key_obj: GPU_ADDR,
                cpu: ram.as_mut_ptr(),
                gpu_base: GPU_ADDR,
                size: ram.len(),
                ..Default::default()
            }));
        }

        let (prev_cur, prev_slots_submitted, prev_reports): (
            usize,
            [bool; OVK_FIF],
            [Vec<PendingCounterReport>; OVK_FIF],
        ) = {
            let mut vk = OVK_VK.lock();
            let cur = vk.cur_slot;
            let subs = [vk.slots[0].submitted, vk.slots[1].submitted];
            let reps =
                [core::mem::take(&mut vk.slots[0].pending_reports), core::mem::take(&mut vk.slots[1].pending_reports)];
            vk.cur_slot = 1;
            vk.slots[0].submitted = true;
            vk.slots[1].submitted = false;
            update_submitted_report_slots(&vk.slots);
            (cur, subs, reps)
        };

        unsafe {
            // In-flight slot 0 receives deferred report; cur_slot stays 1 (slot 1 not stolen).
            submit_reports_without_slot_unlocked(vec![PendingCounterReport {
                kind: Some(kanso_vk::cmd_ir::NVN_COUNTER_TYPE_TIMESTAMP),
                val: 0,
                counter: 0,
                addr: GPU_ADDR,
            }]);
            {
                let vk = OVK_VK.lock();
                assert_eq!(vk.cur_slot, 1);
                assert_eq!(vk.slots[0].pending_reports.len(), 1);
                assert!(vk.slots[1].pending_reports.is_empty());
                assert!(!vk.slots[1].submitted);
                assert_eq!(SUBMITTED_REPORT_SLOTS.load(Ordering::Acquire), 1);
            }

            // When no previous slot is submitted, deferred reports land immediately into guest RAM.
            {
                let mut vk = OVK_VK.lock();
                vk.slots[0].pending_reports.clear();
                vk.slots[0].submitted = false;
                update_submitted_report_slots(&vk.slots);
            }
            submit_reports_without_slot_unlocked(vec![PendingCounterReport {
                kind: None,
                val: 0xDEAD_BEEF,
                counter: 0,
                addr: GPU_ADDR,
            }]);
            assert_eq!(u32::from_le_bytes([ram[0], ram[1], ram[2], ram[3]]), 0xDEAD_BEEF);
        }

        {
            let mut vk = OVK_VK.lock();
            vk.cur_slot = prev_cur;
            vk.slots[0].submitted = prev_slots_submitted[0];
            vk.slots[1].submitted = prev_slots_submitted[1];
            let [r0, r1] = prev_reports;
            vk.slots[0].pending_reports = r0;
            vk.slots[1].pending_reports = r1;
            update_submitted_report_slots(&vk.slots);
        }
        crate::ovk_nvn::NVN_TABLES.lock().pools.retain(|p| p.key_obj != GPU_ADDR);
    }

    #[test]
    fn submitted_slots_by_seq_orders_ascending() {
        let mut slots: [crate::ovk_types::OvkWorkSlot; OVK_FIF] = Default::default();
        slots[0].submitted = true;
        slots[0].seq = 10;
        slots[1].submitted = true;
        slots[1].seq = 9;
        let (order, len) = submitted_slots_by_seq(&slots);
        assert_eq!(len, 2);
        assert_eq!(&order[..len], &[1, 0]);
    }

    #[test]
    fn bind_syncs_without_slot_uses_max_submitted_seq_or_last_completed() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap();
        let (prev_sub, prev_seq, prev_last) = {
            let mut vk = OVK_VK.lock();
            let sub = [vk.slots[0].submitted, vk.slots[1].submitted];
            let seq = [vk.slots[0].seq, vk.slots[1].seq];
            let last = vk.last_completed_seq;
            vk.slots[0].submitted = true;
            vk.slots[0].seq = 42;
            vk.slots[1].submitted = true;
            vk.slots[1].seq = 41;
            vk.last_completed_seq = 17;
            (sub, seq, last)
        };
        let mut sync = crate::ovk_nvn::device::NvnSyncInline::default();
        unsafe {
            crate::ovk_nvn::device::sync_mark_pending(&mut sync);
            bind_syncs_without_slot_unlocked(&[(&mut sync as *mut _) as usize as u64]);
            assert_eq!(sync.seq, 42);

            {
                let mut vk = OVK_VK.lock();
                vk.slots[0].submitted = false;
                vk.slots[1].submitted = false;
            }
            crate::ovk_nvn::device::sync_mark_pending(&mut sync);
            bind_syncs_without_slot_unlocked(&[(&mut sync as *mut _) as usize as u64]);
            assert_eq!(sync.seq, 17);
        }
        {
            let mut vk = OVK_VK.lock();
            vk.slots[0].submitted = prev_sub[0];
            vk.slots[1].submitted = prev_sub[1];
            vk.slots[0].seq = prev_seq[0];
            vk.slots[1].seq = prev_seq[1];
            vk.last_completed_seq = prev_last;
        }
    }

    #[test]
    fn wait_for_seq_with_timeout_fast_paths_completed_seq() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap();
        let prev_atomic = LAST_COMPLETED_SEQ.swap(25, Ordering::AcqRel);
        unsafe {
            assert_eq!(wait_for_seq_with_timeout(0, 0), 0);
            assert_eq!(wait_for_seq_with_timeout(0, 1_000_000), 1);
            assert_eq!(wait_for_seq_with_timeout(20, 0), 0);
            assert_eq!(wait_for_seq_with_timeout(25, 1_000_000), 1);
        }
        LAST_COMPLETED_SEQ.store(prev_atomic, Ordering::Release);
    }

    #[test]
    fn try_poll_completed_reports_nonblocking_when_slots_pending_and_no_dev() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap();
        let (prev_sub, prev_rep, prev_dev) = {
            let mut vk = OVK_VK.lock();
            let sub = vk.slots[0].submitted;
            let rep = core::mem::take(&mut vk.slots[0].pending_reports);
            let dev = vk.dev;
            vk.slots[0].submitted = true;
            vk.slots[0].pending_reports.push(PendingCounterReport { kind: None, val: 1, counter: 0, addr: 0 });
            vk.dev = null_mut();
            update_submitted_report_slots(&vk.slots);
            (sub, rep, dev)
        };
        unsafe {
            try_poll_completed_reports();
            poll_completed_report_slots_unlocked(true);
        }
        {
            let mut vk = OVK_VK.lock();
            vk.slots[0].submitted = prev_sub;
            vk.slots[0].pending_reports = prev_rep;
            vk.dev = prev_dev;
            update_submitted_report_slots(&vk.slots);
        }
    }

    #[test]
    fn readahead_checks_per_range_gpu_write_overlap() {
        let mut sc = OvkSubmitCtx::default();
        sc.shader_writes.push((0x2000_0000, 0x2000_1000));
        unsafe {
            assert!(!readahead_blocked_by_gpu_writes(Some(&mut sc), 0x1000_0000, 0x4_0000));
            assert!(readahead_blocked_by_gpu_writes(Some(&mut sc), 0x2000_0000, 0x1000));
            assert!(readahead_blocked_by_gpu_writes(Some(&mut sc), 0x1fff_f000, 0x2000));
        }
    }

    #[test]
    fn work_slot_active_cmd_tracks_kick_index() {
        use crate::ovk_types::OvkWorkSlot;
        let mut slot = OvkWorkSlot::default();
        slot.cmd = 0x100usize as VkCommandBuffer;
        for k in 0..OVK_MAX_KICK_CMDS {
            slot.kick_cmds[k] = (0x200 + k * 0x100) as VkCommandBuffer;
        }
        slot.active_cmd_idx = 0;
        assert_eq!(slot.active_cmd(), 0x100usize as VkCommandBuffer);
        for k in 0..OVK_MAX_KICK_CMDS {
            slot.active_cmd_idx = (k + 1) as u8;
            assert_eq!(slot.active_cmd(), (0x200 + k * 0x100) as VkCommandBuffer);
        }
        slot.active_cmd_idx = (OVK_MAX_KICK_CMDS + 2) as u8;
        assert_eq!(slot.active_cmd(), (0x200 + (OVK_MAX_KICK_CMDS - 1) * 0x100) as VkCommandBuffer);
    }

    #[test]
    fn reset_cmd_local_state_clears_cb_caches_preserves_batch_state() {
        let mut sc = OvkSubmitCtx::default();
        sc.cur_pipe = 11;
        sc.cur_pipe_layout = 12;
        sc.last_pipe = 13;
        sc.cur_vb[0] = (14, 16);
        sc.cur_vb_guest[0] = (1, 2, 3, 4, 5);
        sc.cur_ib = (15, 32, 1);
        sc.cur_ib_guest = (1, 2, 3, 4, 5, 6);
        sc.bound_desc[0].valid = true;
        sc.bound_desc[0].bound_on_cmd = true;
        sc.cur_dsls = [1, 2, 3];
        sc.dyn_vp_set = true;
        sc.dyn_sc_set = true;
        sc.last_vp_sc_ver = 42;
        sc.dyn_blend_set = true;
        sc.dyn_stencil_set = true;
        sc.dyn_depth_bias_set = true;
        sc.dyn_eds_set = true;
        sc.upload_off = 0x1234;
        sc.desc_alloc_count = 77;
        sc.shader_writes.push((0x3000_0000, 0x100));
        sc.synced_cpu_gaps.push((0x4000_0000, 0x4000_1000));
        sc.validated_gpu_reads.push((0x5000_0000, 0x5000_1000));

        reset_cmd_local_state(&mut sc);

        assert_eq!(sc.cur_pipe, VK_NULL_HANDLE);
        assert_eq!(sc.cur_pipe_layout, VK_NULL_HANDLE);
        assert_eq!(sc.last_pipe, VK_NULL_HANDLE);
        assert_eq!(sc.cur_vb[0], (VK_NULL_HANDLE, 0));
        assert_eq!(sc.cur_vb_guest[0], (0, 0, 0, 0, 0));
        assert_eq!(sc.cur_ib, (VK_NULL_HANDLE, 0, u32::MAX));
        assert_eq!(sc.cur_ib_guest, (0, 0, 0, 0, 0, 0));
        assert!(!sc.bound_desc[0].valid);
        assert!(!sc.bound_desc[0].bound_on_cmd);
        assert_eq!(sc.cur_dsls, [VK_NULL_HANDLE; 3]);
        assert!(!sc.dyn_vp_set);
        assert!(!sc.dyn_sc_set);
        assert_eq!(sc.last_vp_sc_ver, 0);
        assert!(!sc.dyn_blend_set);
        assert!(!sc.dyn_stencil_set);
        assert!(!sc.dyn_depth_bias_set);
        assert!(!sc.dyn_eds_set);

        assert_eq!(sc.upload_off, 0x1234);
        assert_eq!(sc.desc_alloc_count, 77);
        assert_eq!(sc.shader_writes, vec![(0x3000_0000, 0x100)]);
        assert_eq!(sc.synced_cpu_gaps, vec![(0x4000_0000, 0x4000_1000)]);
        assert_eq!(sc.validated_gpu_reads, vec![(0x5000_0000, 0x5000_1000)]);
    }

    #[test]
    fn ubo_shadow_bloom_fast_rejects_and_matches_updates() {
        let mut sh = UboShadowCache::new();
        assert!(!sh.is_ubo_upd_addr(0x1000_0000));
        sh.note_ubo_upd_addr(0x1000_0000);
        assert!(sh.is_ubo_upd_addr(0x1000_0400));
        assert!(!sh.is_ubo_upd_addr(0x2000_0000));

        let data = [0xABu8; 512];
        unsafe {
            assert!(sh.find_covering_mut(0x1000_ff00, 512).is_none());
            // Insert entry crossing a 64 KiB boundary so both start and end pages must be in bloom.
            sh.insert_from_raw(0x1000_ff00, data.len(), data.as_ptr());
            assert!(sh.find_covering_mut(0x1000_ff00, 256).is_some());
            assert!(sh.find_covering_mut(0x1001_0000, 256).is_some());
            assert!(sh.find_covering_mut(0x3000_0000, 256).is_none());
            sh.clear();
            assert_eq!(sh.shadow_page_bloom, 0);
            assert!(sh.find_covering_mut(0x1000_ff00, 256).is_none());
            // `upd_pages` survives `clear()`, so `upd_page_bloom` must stay populated.
            assert!(sh.is_ubo_upd_addr(0x1000_0400));
        }
    }

    #[test]
    fn slice_cache_incremental_clear_resets_all_buckets_and_skips_empty_clear() {
        let mut sc = SliceCache::new_preallocated();
        let e0 = current_slice_epoch();
        sc.clear();
        assert_eq!(current_slice_epoch(), e0);

        // Insert across multiple blocks and overwrite an existing key to confirm no duplicate tracking issues.
        sc.insert(0x1000_0000, 128, 0, 128, false);
        sc.insert(0x1000_0000, 256, 256, 256, false);
        sc.insert(0x1001_0000, 128, 512, 128, true);
        sc.insert(0x2000_0000, 1024, 1024, 1024, true);
        assert_eq!(sc.live_count, 3);
        assert_eq!(sc.used_buckets.len(), 3);
        assert_eq!(sc.used_blocks.len(), 3);

        sc.clear();
        assert_eq!(sc.live_count, 0);
        assert!(sc.used_buckets.is_empty());
        assert!(sc.used_blocks.is_empty());
        assert!(sc.buckets.iter().all(|&b| b == SLICE_EMPTY));
        assert!(sc.block_heads.iter().all(|&b| b == SLICE_EMPTY));
        assert_eq!(sc.get(0x1000_0000, 256, 1, 256), None);
        assert_eq!(sc.get(0x1001_0000, 128, 1, 128), None);
        assert_eq!(sc.get(0x2000_0000, 1024, 1, 1024), None);

        // Subsequent empty clear must stay a no-op.
        let e1 = current_slice_epoch();
        sc.clear();
        assert_eq!(current_slice_epoch(), e1);
    }
}
