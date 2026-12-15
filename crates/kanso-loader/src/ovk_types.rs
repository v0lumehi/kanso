#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::hash::{Hash, Hasher};
use core::ops::Bound;
use core::sync::atomic::AtomicU32;

use kanso_abi::OvkTexDesc;
use kanso_vk::cmd_ir::{OvkCmd, OvkReplayState, OVK_FIF, OVK_MAX_COLOR_TARGETS, OVK_MAX_VTX_STREAMS};
use kanso_vk::config::{CapsInfo, RuntimeConfig, SettingsConfig};
use kanso_vk::nvn_shadow::{NvnSamplerParams, NvnTexViewShadow};
use kanso_vk::origin::ClearKeeps;
use kanso_vk::spv::{ShaderBindingRecord, MAX_SHADER_BINDINGS};

use crate::vk_ffi::{
    VkBuffer, VkBufferView, VkCommandBuffer, VkCommandPool, VkDescriptorPool, VkDescriptorSet, VkDescriptorSetLayout,
    VkDevice, VkDeviceMemory, VkFence, VkFormat, VkFramebuffer, VkImage, VkImageLayout, VkImageView, VkInstance,
    VkPhysicalDevice, VkPhysicalDeviceMemoryProperties, VkPhysicalDeviceProperties, VkPipeline, VkPipelineCache,
    VkPipelineLayout, VkQueryPool, VkQueue, VkRenderPass, VkSampler, VkSemaphore, VkShaderModule, VkSurfaceKHR,
    VkSwapchainKHR, VK_IMAGE_LAYOUT_UNDEFINED, VK_NULL_HANDLE,
};

pub const OVK_MAX_SW_IMAGES: usize = 8;
pub const OVK_MAX_SCRATCH_POOLS: usize = 4;

pub struct OuncePool {
    pub in_use: bool,
    pub key_obj: u64,
    pub cpu: *mut u8,
    pub size: usize,
    pub gpu_base: u64,
    pub flags: i32,
    pub vk_buf: VkBuffer,
    pub vk_mem: VkDeviceMemory,
    pub vk_sz: usize,
    pub mapped: *mut c_void,
    pub host_visible: bool,
    pub is_virtual: bool,
    pub synced_pages: Vec<u64>,
    pub synced_pages_len: core::sync::atomic::AtomicUsize,
    pub alias_color_texs: Vec<u32>,
    pub alias_color_tex_count: AtomicU32,
}

unsafe impl Send for OuncePool {}

impl Default for OuncePool {
    fn default() -> Self {
        Self {
            in_use: false,
            key_obj: 0,
            cpu: core::ptr::null_mut(),
            size: 0,
            gpu_base: 0,
            flags: 0,
            vk_buf: VK_NULL_HANDLE,
            vk_mem: VK_NULL_HANDLE,
            vk_sz: 0,
            mapped: core::ptr::null_mut(),
            host_visible: false,
            is_virtual: false,
            synced_pages: Vec::new(),
            synced_pages_len: core::sync::atomic::AtomicUsize::new(0),
            alias_color_texs: Vec::new(),
            alias_color_tex_count: AtomicU32::new(0),
        }
    }
}

pub struct OunceTexture {
    pub in_use: bool,
    pub finalized: bool,
    pub slot_refcount: u32,
    pub key_obj: u64,
    pub pool: *mut OuncePool,
    pub pool_offset: i64,
    pub packaged_data: *const u8,
    pub target: i32,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    pub levels: i32,
    pub format: i32,
    pub samples: i32,
    pub flags: i32,
    pub stride: u32,
    pub has_packaged_layout: u8,
    pub packaged_block: u8,
    pub swizzle: [u8; 4],
    pub depth_stencil_mode: u8,
    pub vk_format: VkFormat,
    pub vk_aspect: u32,
    pub is_depth: bool,
    pub has_stencil: bool,
    pub is_compressed: bool,
    pub bpp: u32,
    pub vk_img: VkImage,
    pub vk_mem: VkDeviceMemory,
    pub vk_slab_idx: i32,
    pub vk_slab_off: u64,
    pub vk_slab_size: u64,
    pub vk_sample_view: VkImageView,
    pub vk_view: VkImageView,
    pub vk_rt_view: VkImageView,
    pub vk_buf_view: VkBufferView,
    pub vk_buf_view_fmt: VkFormat,
    pub vk_layout: VkImageLayout,
    pub vk_created: bool,
    pub vk_storage_ok: bool,
    pub content_dirty: bool,
    /// Why `content_dirty` was set last (`ovk_vk::upload_stats::Reason`), for the upload measurement.
    pub dirty_by: u8,
    /// For a linear texture that the CPU writes: the sums of the parts of its storage at its last upload, the
    /// part checked next and the frame of the last check (`ovk_vk::cpu_linear`).
    pub cpu_sums: Option<[u64; crate::ovk_vk::cpu_linear::PARTS]>,
    pub cpu_sum_next: u8,
    pub cpu_sum_frame: Option<u32>,
    pub is_swapchain_target: bool,
    /// Dynamic 3D slice views keyed by `(mip, z)` for per-slice 3D LUT rendering.
    pub slice_views: Vec<(u32, u32, VkImageView)>,
    /// External `nvmap` handle handed out via `nvnTextureGetNvRmSurfaceNVX` (0 if none).
    pub nvx_nvmap_handle: u32,
    pub nvx_cpu_addr: u64,
    pub nvx_cpu_size: u64,
    /// Pitch in bytes written by VIC when exporting/writing a Pitch-linear NVX surface directly (0 = BlockLinear).
    pub nvx_linear_pitch: u32,
    /// Cached index in `OvkNvnTables::textures` (`u32::MAX` when unindexed).
    pub table_idx: u32,
}

unsafe impl Send for OunceTexture {}

impl OunceTexture {
    pub fn to_desc(&self) -> OvkTexDesc {
        OvkTexDesc {
            target: self.target,
            width: self.width.max(1),
            height: self.height.max(1),
            depth: self.depth.max(1),
            levels: self.levels.max(1),
            format: self.format,
            flags: self.flags,
            stride: self.stride,
            samples: self.samples,
            has_packaged_layout: self.has_packaged_layout,
            packaged_block: self.packaged_block,
        }
    }
}

impl Default for OunceTexture {
    fn default() -> Self {
        Self {
            in_use: false,
            finalized: false,
            slot_refcount: 0,
            key_obj: 0,
            pool: core::ptr::null_mut(),
            pool_offset: 0,
            packaged_data: core::ptr::null(),
            target: 1,
            width: 1,
            height: 1,
            depth: 1,
            levels: 1,
            format: 0x25,
            samples: 0,
            flags: 0,
            stride: 0,
            has_packaged_layout: 0,
            packaged_block: 0,
            swizzle: [2, 3, 4, 5],
            depth_stencil_mode: 0,
            vk_format: 0,
            vk_aspect: 0,
            is_depth: false,
            has_stencil: false,
            is_compressed: false,
            bpp: 4,
            vk_img: VK_NULL_HANDLE,
            vk_mem: VK_NULL_HANDLE,
            vk_slab_idx: -1,
            vk_slab_off: 0,
            vk_slab_size: 0,
            vk_sample_view: VK_NULL_HANDLE,
            vk_view: VK_NULL_HANDLE,
            vk_rt_view: VK_NULL_HANDLE,
            vk_buf_view: VK_NULL_HANDLE,
            vk_buf_view_fmt: 0,
            vk_layout: VK_IMAGE_LAYOUT_UNDEFINED,
            vk_created: false,
            vk_storage_ok: false,
            content_dirty: false,
            dirty_by: 0,
            cpu_sums: None,
            cpu_sum_next: 0,
            cpu_sum_frame: None,
            is_swapchain_target: false,
            slice_views: Vec::new(),
            nvx_nvmap_handle: 0,
            nvx_cpu_addr: 0,
            nvx_cpu_size: 0,
            nvx_linear_pitch: 0,
            table_idx: u32::MAX,
        }
    }
}

pub struct OunceTexSlot {
    pub tex: *mut OunceTexture,
    pub has_view: bool,
    pub view: NvnTexViewShadow,
    pub vk_view: VkImageView,
    pub vk_view_layout: VkImageLayout,
    pub vk_view_hash: u64,
    pub vk_storage_ok: bool,
}

unsafe impl Send for OunceTexSlot {}

impl Default for OunceTexSlot {
    fn default() -> Self {
        Self {
            tex: core::ptr::null_mut(),
            has_view: false,
            view: NvnTexViewShadow::default(),
            vk_view: VK_NULL_HANDLE,
            vk_view_layout: VK_IMAGE_LAYOUT_UNDEFINED,
            vk_view_hash: 0,
            vk_storage_ok: false,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct OunceSampSlot {
    pub has_sampler: bool,
    pub params: NvnSamplerParams,
    pub sampler: VkSampler,
    /// Optional alternate border for a single-channel depth fetch. Owned by the sampler cache.
    pub depth_sampler: VkSampler,
}

pub struct OunceDescPool {
    pub in_use: bool,
    pub key_obj: u64,
    pub pool: *mut OuncePool,
    pub offset: i64,
    pub num_descriptors: i32,
    pub base_slot: u32,
}

unsafe impl Send for OunceDescPool {}

pub struct CachedShader {
    pub in_use: bool,
    pub hash: [u8; 8],
    pub stage: u8,
    pub vk_stage: u32,
    pub module: VkShaderModule,
    pub dsl: VkDescriptorSetLayout,
    pub dyn_ubo_mask: u64,
    pub bindings: Vec<ShaderBindingRecord>,
    pub binding_is_texel_buf: Vec<bool>,
    pub binding_texel_storage: Vec<bool>,
    pub binding_max_ubo_read: Vec<u32>,
    pub push_const_size: u32,
    pub uses_c1: bool,
    pub has_xfb: bool,
}

impl Default for CachedShader {
    fn default() -> Self {
        Self {
            in_use: false,
            hash: [0; 8],
            stage: 0,
            vk_stage: 0,
            module: VK_NULL_HANDLE,
            dsl: VK_NULL_HANDLE,
            dyn_ubo_mask: 0,
            bindings: Vec::new(),
            binding_is_texel_buf: Vec::new(),
            binding_texel_storage: Vec::new(),
            binding_max_ubo_read: Vec::new(),
            push_const_size: 0,
            uses_c1: false,
            has_xfb: false,
        }
    }
}

pub struct OunceProgram {
    pub in_use: bool,
    pub key_obj: u64,
    pub stage_count: i32,
    pub stage_types: [u8; 6],
    pub hashes: [[u8; 8]; 6],
    pub modules: [VkShaderModule; 6],
    pub shaders: [*mut CachedShader; 6],
    pub c1_data: [Vec<u8>; 6],
    pub shaders_resolved: bool,
    pub c1_buf: [VkBuffer; 6],
    pub c1_off: [u64; 6],
    pub c1_range: [u64; 6],
    pub c1_alloc_len: [usize; 6],
    pub tf_layout: Option<kanso_vk::spv_xfb::TfLayout>,
}

unsafe impl Send for OunceProgram {}

impl Default for OunceProgram {
    fn default() -> Self {
        Self {
            in_use: false,
            key_obj: 0,
            stage_count: 0,
            stage_types: [0; 6],
            hashes: [[0; 8]; 6],
            modules: [VK_NULL_HANDLE; 6],
            shaders: [core::ptr::null_mut(); 6],
            c1_data: [Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            shaders_resolved: true,
            c1_buf: [VK_NULL_HANDLE; 6],
            c1_off: [0; 6],
            c1_range: [0; 6],
            c1_alloc_len: [0; 6],
            tf_layout: None,
        }
    }
}

pub struct OunceWindow {
    pub in_use: bool,
    pub key_obj: u64,
    pub native_window: *mut c_void,
    pub textures: [u64; 8],
    pub num_textures: i32,
    pub num_active_textures: i32,
    pub present_interval: i32,
    pub crop_x: i32,
    pub crop_y: i32,
    pub crop_w: i32,
    pub crop_h: i32,
    pub next_idx: u32,
}

unsafe impl Send for OunceWindow {}

impl Default for OunceWindow {
    fn default() -> Self {
        Self {
            in_use: false,
            key_obj: 0,
            native_window: core::ptr::null_mut(),
            textures: [0; 8],
            num_textures: 0,
            num_active_textures: 0,
            present_interval: 1,
            crop_x: 0,
            crop_y: 0,
            crop_w: 0,
            crop_h: 0,
            next_idx: 0,
        }
    }
}

pub struct OunceCmdBuf {
    pub in_use: bool,
    pub key_obj: u64,
    pub recording: bool,
    pub cmds: Vec<OvkCmd>,
    pub tex_pool_base: u32,
    pub samp_pool_base: u32,
    pub cmd_mem_size: usize,
    pub cmd_mem_used: usize,
    pub cmd_mem_free: usize,
    pub ctrl_mem_size: usize,
    pub ctrl_mem_used: usize,
    pub ctrl_mem_free: usize,
    pub mem_cb: usize,
    pub mem_cb_data: usize,
    pub copy_row_stride: u32,
    pub copy_image_stride: u32,
    pub has_clear: bool,
    pub clear_rgba: [f32; 4],
    /// The last command and control memory blocks the game gave, which later recordings write to.
    pub cur_cmd_chunk: Option<CmdMemChunk>,
    pub cur_ctrl_chunk: Option<CmdMemChunk>,
    pub cmd_chunk_cursor: usize,
    pub ctrl_chunk_cursor: usize,
    pub cmd_used_in_cur_chunk: usize,
    pub ctrl_used_in_cur_chunk: usize,
    /// The memory blocks of the recording in progress.
    pub rec_chunks: Vec<CmdMemChunk>,
}

impl Default for OunceCmdBuf {
    fn default() -> Self {
        Self {
            in_use: false,
            key_obj: 0,
            recording: false,
            cmds: Vec::new(),
            tex_pool_base: 0,
            samp_pool_base: 0,
            cmd_mem_size: 0,
            cmd_mem_used: 0,
            cmd_mem_free: 0,
            ctrl_mem_size: 0,
            ctrl_mem_used: 0,
            ctrl_mem_free: 0,
            mem_cb: 0,
            mem_cb_data: 0,
            copy_row_stride: 0,
            copy_image_stride: 0,
            has_clear: false,
            clear_rgba: [0.0; 4],
            cur_cmd_chunk: None,
            cur_ctrl_chunk: None,
            cmd_chunk_cursor: 0,
            ctrl_chunk_cursor: 0,
            cmd_used_in_cur_chunk: 0,
            ctrl_used_in_cur_chunk: 0,
            rec_chunks: Vec::new(),
        }
    }
}

pub struct RecordedCmdBatch {
    pub owner_cb: u64,
    /// Replay keeps the immutable snapshot alive even if its handle is retired mid-submit.
    pub cmds: alloc::sync::Arc<Vec<OvkCmd>>,
    /// The command and control memory the game gave the command buffer while this was recorded. NVN commands
    /// live there: when the game gives one of these blocks to a command buffer again, the handle is no longer valid.
    pub chunks: Vec<CmdMemChunk>,
    /// Frame number (`present_count`) when this batch was recorded or last resolved for replay.
    pub last_used_present: core::sync::atomic::AtomicU32,
    /// Estimated heap footprint in bytes for `cmds`.
    pub approx_bytes: usize,
}

/// Returns an uniquely owned large `Vec<OvkCmd>` capacity to the free pool for zero-alloc reuse.
pub fn recycle_cmd_vec(pool: &mut Vec<Vec<OvkCmd>>, cmds: alloc::sync::Arc<Vec<OvkCmd>>) {
    if pool.len() < 4 {
        if let Ok(mut v) = alloc::sync::Arc::try_unwrap(cmds) {
            if v.capacity() >= 1024 {
                v.clear();
                pool.push(v);
            }
        }
    }
}

/// A block of NVN command memory (`space` = the memory pool) or control memory (`space` = 0) given to a command
/// buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CmdMemChunk {
    pub space: u64,
    pub start: u64,
    pub len: u64,
}

impl CmdMemChunk {
    pub fn overlaps(&self, other: &CmdMemChunk) -> bool {
        self.space == other.space
            && self.start < other.start.saturating_add(other.len)
            && other.start < self.start.saturating_add(self.len)
    }
}

pub const FREED_BATCH_DIAG_CAP: usize = 1024;
pub type FreedBatchDiagEntry = (u32, u8, CmdMemChunk, Vec<CmdMemChunk>);

/// Appends a freed batch record into the bounded diagnostic ring (`reason`: 1=chunk_recycle, 2=pool_finalize,
/// 3=handle_finalize, 4=evict).
pub fn record_freed_batch_diag(
    ring: &mut VecDeque<FreedBatchDiagEntry>,
    id: u32,
    reason: u8,
    trigger: CmdMemChunk,
    chunks: Vec<CmdMemChunk>,
) {
    if ring.len() >= FREED_BATCH_DIAG_CAP {
        ring.pop_front();
    }
    ring.push_back((id, reason, trigger, chunks));
}

/// Removes the recorded batches whose memory overlaps `chunk` and returns freed command vectors to `recycle`.
/// Batches without known memory stay. Returns `(freed_count, freed_bytes)`.
pub fn free_batches_in_chunk_recycle(
    batches: &mut BTreeMap<u32, RecordedCmdBatch>,
    chunk: &CmdMemChunk,
    recycle: &mut Vec<Vec<OvkCmd>>,
) -> (usize, usize) {
    let mut keys = Vec::new();
    for (&id, b) in batches.iter() {
        if b.chunks.iter().any(|c| c.overlaps(chunk)) {
            keys.push(id);
        }
    }
    let mut freed_count = 0usize;
    let mut freed_bytes = 0usize;
    for id in keys {
        if let Some(removed) = batches.remove(&id) {
            freed_count += 1;
            freed_bytes = freed_bytes.saturating_add(removed.approx_bytes);
            recycle_cmd_vec(recycle, removed.cmds);
        }
    }
    (freed_count, freed_bytes)
}

/// Removes the recorded batches whose memory overlaps `chunk`, which the game gives to a command buffer again.
/// Batches without known memory stay. Returns `(freed_count, freed_bytes)`.
pub fn free_batches_in_chunk(batches: &mut BTreeMap<u32, RecordedCmdBatch>, chunk: &CmdMemChunk) -> (usize, usize) {
    let before = batches.len();
    let mut freed_bytes = 0usize;
    batches.retain(|_, b| {
        if b.chunks.iter().any(|c| c.overlaps(chunk)) {
            freed_bytes = freed_bytes.saturating_add(b.approx_bytes);
            false
        } else {
            true
        }
    });
    (before - batches.len(), freed_bytes)
}

/// Evicts the least-recently-used recorded command batches once `live_bytes > max_bytes` or
/// `batches.len() > max_count`, keeping batches used within the last `min_age_frames` frames intact.
/// Returns `(evicted_count, evicted_bytes)`.
pub fn evict_stale_recorded_batches(
    batches: &mut BTreeMap<u32, RecordedCmdBatch>,
    cur_present: u32,
    live_bytes: usize,
    max_bytes: usize,
    target_bytes: usize,
    max_count: usize,
    min_age_frames: u32,
) -> (usize, usize) {
    if live_bytes <= max_bytes && batches.len() <= max_count {
        return (0, 0);
    }
    let mut candidates: Vec<(u32, u32, usize)> = batches
        .iter()
        .filter_map(|(&id, b)| {
            let last = b.last_used_present.load(core::sync::atomic::Ordering::Relaxed);
            let age = cur_present.wrapping_sub(last);
            (age >= min_age_frames).then_some((age, id, b.approx_bytes))
        })
        .collect();
    if candidates.is_empty() {
        return (0, 0);
    }
    candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let target_count = max_count / 2;
    let mut remaining_bytes = live_bytes;
    let mut evicted_count = 0usize;
    let mut evicted_bytes = 0usize;
    for (_, id, approx) in candidates {
        if remaining_bytes <= target_bytes && batches.len() <= target_count {
            break;
        }
        if batches.remove(&id).is_some() {
            remaining_bytes = remaining_bytes.saturating_sub(approx);
            evicted_count += 1;
            evicted_bytes = evicted_bytes.saturating_add(approx);
        }
    }
    (evicted_count, evicted_bytes)
}

#[derive(Clone, Copy, Debug)]
pub struct PendingCounterReport {
    pub kind: Option<i32>,
    pub val: u32,
    pub counter: u64,
    pub addr: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct PendingBufferReadback {
    pub addr: u64,
    pub size: usize,
}

#[derive(Clone)]
pub struct OvkRpKey {
    pub color_fmts: [VkFormat; OVK_MAX_COLOR_TARGETS],
    pub color_load: [u32; OVK_MAX_COLOR_TARGETS],
    pub color_layers: [u32; OVK_MAX_COLOR_TARGETS],
    pub color_sampled_mask: u8,
    pub num_colors: u32,
    pub depth_fmt: VkFormat,
    pub has_depth: bool,
    pub has_stencil: bool,
    pub depth_load: u32,
    pub stencil_load: u32,
    pub depth_layout: VkImageLayout,
}

#[derive(Clone)]
pub struct CachedRenderPass {
    pub key: OvkRpKey,
    pub rp: VkRenderPass,
}

#[derive(Clone, PartialEq, Eq)]
pub struct OvkFbKey {
    pub rp: VkRenderPass,
    pub views: [VkImageView; OVK_MAX_COLOR_TARGETS + 1],
    pub num_views: u32,
    pub w: u32,
    pub h: u32,
    pub layers: u32,
}

#[derive(Clone)]
pub struct CachedFramebuffer {
    pub key: OvkFbKey,
    pub fb: VkFramebuffer,
}

#[derive(Clone, Eq, Default)]
pub struct OvkPipeKey {
    pub rp: VkRenderPass,
    pub vs_hash: [u8; 8],
    pub gs_hash: [u8; 8],
    pub fs_hash: [u8; 8],
    pub has_gs: bool,
    pub has_fs: bool,
    pub num_colors: u32,
    pub topo: u32,
    pub blend_val: u64,
    pub color_val: u32,
    pub chmask_val: u32,
    pub poly_val: u32,
    pub depth_val: u64,
    pub vtx_attrib_count: u32,
    pub vtx_attribs: [u32; 16],
    pub vtx_stream_count: u32,
    pub vtx_streams: [u64; 8],
    pub flip_wind: bool,
    pub depth_mode: i32,
    pub c1_hash: u64,
    pub extra_flags: u32,
    pub depth_bias_bits: [u32; 3],
}

impl PartialEq for OvkPipeKey {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        let na = (self.vtx_attrib_count as usize).min(16);
        let ns = (self.vtx_stream_count as usize).min(8);
        self.rp == other.rp
            && self.vs_hash == other.vs_hash
            && self.gs_hash == other.gs_hash
            && self.fs_hash == other.fs_hash
            && self.has_gs == other.has_gs
            && self.has_fs == other.has_fs
            && self.num_colors == other.num_colors
            && self.topo == other.topo
            && self.blend_val == other.blend_val
            && self.color_val == other.color_val
            && self.chmask_val == other.chmask_val
            && self.poly_val == other.poly_val
            && self.depth_val == other.depth_val
            && self.vtx_attrib_count == other.vtx_attrib_count
            && self.vtx_stream_count == other.vtx_stream_count
            && self.flip_wind == other.flip_wind
            && self.depth_mode == other.depth_mode
            && self.c1_hash == other.c1_hash
            && self.extra_flags == other.extra_flags
            && self.depth_bias_bits == other.depth_bias_bits
            && self.vtx_attribs[..na] == other.vtx_attribs[..na]
            && self.vtx_streams[..ns] == other.vtx_streams[..ns]
    }
}

impl Hash for OvkPipeKey {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let na = (self.vtx_attrib_count as usize).min(16);
        let ns = (self.vtx_stream_count as usize).min(8);
        self.rp.hash(state);
        self.vs_hash.hash(state);
        self.gs_hash.hash(state);
        self.fs_hash.hash(state);
        self.has_gs.hash(state);
        self.has_fs.hash(state);
        self.num_colors.hash(state);
        self.topo.hash(state);
        self.blend_val.hash(state);
        self.color_val.hash(state);
        self.chmask_val.hash(state);
        self.poly_val.hash(state);
        self.depth_val.hash(state);
        self.vtx_attrib_count.hash(state);
        self.vtx_attribs[..na].hash(state);
        self.vtx_stream_count.hash(state);
        self.vtx_streams[..ns].hash(state);
        self.flip_wind.hash(state);
        self.depth_mode.hash(state);
        self.c1_hash.hash(state);
        self.extra_flags.hash(state);
        self.depth_bias_bits.hash(state);
    }
}

#[derive(Clone)]
pub struct CachedPipeline {
    pub key: OvkPipeKey,
    pub key_hash: u64,
    pub layout: VkPipelineLayout,
    pub pipe: VkPipeline,
}

#[derive(Clone)]
pub struct CachedComputePipeline {
    pub cs_hash: [u8; 8],
    pub layout: VkPipelineLayout,
    pub pipe: VkPipeline,
}

#[derive(Clone)]
pub struct CachedSampler {
    pub params: NvnSamplerParams,
    pub sampler: VkSampler,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct BoundDescEntry {
    pub binding: u32,
    pub desc_type: u32,
    pub a: u64,
    pub b: u64,
    pub c: u64,
}

pub const DESC_CACHE_BUCKETS: usize = 2048;
pub const DESC_CACHE_SLOTS: usize = DESC_CACHE_BUCKETS * 2;
pub const DESC_CACHE_POOL_CAP: usize = 65536;

#[derive(Clone, Copy)]
pub struct DescCacheSlot {
    pub gen: u32,
    pub hash: u64,
    pub dsl: VkDescriptorSetLayout,
    pub dset: VkDescriptorSet,
    pub start: u32,
    pub len: u8,
}

impl Default for DescCacheSlot {
    fn default() -> Self {
        Self { gen: 0, hash: 0, dsl: VK_NULL_HANDLE, dset: VK_NULL_HANDLE, start: 0, len: 0 }
    }
}

pub struct DescSetCache {
    pub gen: u32,
    pub evict_toggle: u8,
    pub slots: Vec<DescCacheSlot>,
    pub pool: Vec<BoundDescEntry>,
}

impl DescSetCache {
    pub fn new() -> Self {
        Self {
            gen: 1,
            evict_toggle: 0,
            slots: alloc::vec![DescCacheSlot::default(); DESC_CACHE_SLOTS],
            pool: Vec::with_capacity(512),
        }
    }

    pub fn reset(&mut self) {
        self.gen = self.gen.wrapping_add(1);
        if self.gen == 0 {
            self.gen = 1;
            for s in &mut self.slots {
                s.gen = 0;
            }
        }
        self.pool.clear();
    }

    #[inline]
    pub fn lookup(&self, hash: u64, dsl: VkDescriptorSetLayout, entries: &[BoundDescEntry]) -> Option<VkDescriptorSet> {
        let base = ((hash as usize) & (DESC_CACHE_BUCKETS - 1)) * 2;
        for way in 0..2 {
            let s = &self.slots[base + way];
            if s.gen == self.gen && s.hash == hash && s.dsl == dsl && s.len as usize == entries.len() {
                let start = s.start as usize;
                let end = start + entries.len();
                if end <= self.pool.len() && &self.pool[start..end] == entries {
                    return Some(s.dset);
                }
            }
        }
        None
    }

    pub fn insert(&mut self, hash: u64, dsl: VkDescriptorSetLayout, dset: VkDescriptorSet, entries: &[BoundDescEntry]) {
        if entries.is_empty()
            || entries.len() > MAX_SHADER_BINDINGS
            || dset == VK_NULL_HANDLE
            || self.pool.len() + entries.len() > DESC_CACHE_POOL_CAP
        {
            return;
        }
        let base = ((hash as usize) & (DESC_CACHE_BUCKETS - 1)) * 2;
        let slot_idx = if self.slots[base].gen != self.gen {
            base
        } else if self.slots[base + 1].gen != self.gen {
            base + 1
        } else {
            let way = (self.evict_toggle & 1) as usize;
            self.evict_toggle = self.evict_toggle.wrapping_add(1);
            base + way
        };
        let start = self.pool.len() as u32;
        self.pool.extend_from_slice(entries);
        self.slots[slot_idx] = DescCacheSlot { gen: self.gen, hash, dsl, dset, start, len: entries.len() as u8 };
    }
}

impl Default for DescSetCache {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
pub struct BoundDescCache {
    pub valid: bool,
    pub bound_on_cmd: bool,
    pub pipe_layout: VkPipelineLayout,
    pub dsl: VkDescriptorSetLayout,
    pub dset: VkDescriptorSet,
    pub count: u8,
    pub n_dyn: u8,
    pub dyn_offsets: [u32; 16],
    pub entries: [BoundDescEntry; MAX_SHADER_BINDINGS],
}

impl Default for BoundDescCache {
    fn default() -> Self {
        Self {
            valid: false,
            bound_on_cmd: false,
            pipe_layout: VK_NULL_HANDLE,
            dsl: VK_NULL_HANDLE,
            dset: VK_NULL_HANDLE,
            count: 0,
            n_dyn: 0,
            dyn_offsets: [0; 16],
            entries: [BoundDescEntry::default(); MAX_SHADER_BINDINGS],
        }
    }
}

#[inline(always)]
fn bump_gen(gen: &mut u32) -> bool {
    *gen = gen.wrapping_add(1);
    if *gen == 0 {
        *gen = 1;
        true
    } else {
        false
    }
}

#[derive(Clone, Copy)]
pub struct TexHandleCacheEntry {
    pub gen: u32,
    pub need_sampler: bool,
    pub has_view: bool,
    pub handle: u64,
    pub tex: *mut OunceTexture,
    pub slot_idx: Option<usize>,
    pub slot_view: VkImageView,
    pub smp: VkSampler,
}

impl Default for TexHandleCacheEntry {
    fn default() -> Self {
        Self {
            gen: 0,
            need_sampler: false,
            has_view: false,
            handle: 0,
            tex: core::ptr::null_mut(),
            slot_idx: None,
            slot_view: VK_NULL_HANDLE,
            smp: VK_NULL_HANDLE,
        }
    }
}

#[derive(Clone, Copy)]
pub struct TidTexCacheEntry {
    pub gen: u32,
    pub tid: usize,
    pub tex: *mut OunceTexture,
}

impl Default for TidTexCacheEntry {
    fn default() -> Self {
        Self { gen: 0, tid: 0, tex: core::ptr::null_mut() }
    }
}

#[derive(Clone, Copy)]
pub struct ProgCacheEntry {
    pub gen: u32,
    pub key: u64,
    pub prog: *mut OunceProgram,
}

impl Default for ProgCacheEntry {
    fn default() -> Self {
        Self { gen: 0, key: 0, prog: core::ptr::null_mut() }
    }
}

#[derive(Clone, Copy)]
pub struct PersistentBufCacheEntry {
    pub gen: u32,
    pub gpu_addr: u64,
    pub size: usize,
    pub align: usize,
    pub buf: VkBuffer,
    pub off: u64,
}

impl Default for PersistentBufCacheEntry {
    fn default() -> Self {
        Self { gen: 0, gpu_addr: 0, size: 0, align: 0, buf: VK_NULL_HANDLE, off: 0 }
    }
}

pub const PBUF_EPOCH_SLOTS: usize = 1024;
pub const PBUF_BATCH_SLOTS: usize = 512;
pub const PIPE_L1_SLOTS: usize = 64;

#[derive(Clone, Default)]
pub struct PipeL1Entry {
    pub key_hash: u64,
    pub key: OvkPipeKey,
    pub pipe: VkPipeline,
    pub layout: VkPipelineLayout,
}

pub struct BatchLookups {
    pub tex_handle_gen: u32,
    pub tex_handles: Vec<TexHandleCacheEntry>,
    pub tid_tex_gen: u32,
    pub tid_texs: Vec<TidTexCacheEntry>,
    pub prog_gen: u32,
    pub progs: Vec<ProgCacheEntry>,
    pub pbuf_epoch_gen: u32,
    pub pbuf_epoch: u32,
    pub pbufs_epoch: Vec<PersistentBufCacheEntry>,
    pub pbuf_batch_gen: u32,
    pub pbufs_batch: Vec<PersistentBufCacheEntry>,
    pub pipe_l1: Vec<PipeL1Entry>,
    pub cpu_pool_epoch: u32,
    pub cpu_pool_count: u8,
    pub cpu_pools: alloc::boxed::Box<[(u64, u64, *const u8); 8]>,
}

unsafe impl Send for BatchLookups {}

impl BatchLookups {
    pub fn new() -> Self {
        Self {
            tex_handle_gen: 1,
            tex_handles: alloc::vec![TexHandleCacheEntry::default(); 256],
            tid_tex_gen: 1,
            tid_texs: alloc::vec![TidTexCacheEntry::default(); 256],
            prog_gen: 1,
            progs: alloc::vec![ProgCacheEntry::default(); 64],
            pbuf_epoch_gen: 1,
            pbuf_epoch: 0,
            pbufs_epoch: alloc::vec![PersistentBufCacheEntry::default(); PBUF_EPOCH_SLOTS],
            pbuf_batch_gen: 1,
            pbufs_batch: alloc::vec![PersistentBufCacheEntry::default(); PBUF_BATCH_SLOTS],
            pipe_l1: alloc::vec![PipeL1Entry::default(); PIPE_L1_SLOTS],
            cpu_pool_epoch: 0,
            cpu_pool_count: 0,
            cpu_pools: alloc::boxed::Box::new([(0, 0, core::ptr::null()); 8]),
        }
    }

    pub fn reset_batch(&mut self, cur_pbuf_epoch: u32) {
        if bump_gen(&mut self.tex_handle_gen) {
            for e in &mut self.tex_handles {
                e.gen = 0;
            }
        }
        if bump_gen(&mut self.tid_tex_gen) {
            for e in &mut self.tid_texs {
                e.gen = 0;
            }
        }
        if bump_gen(&mut self.prog_gen) {
            for e in &mut self.progs {
                e.gen = 0;
            }
        }
        if bump_gen(&mut self.pbuf_batch_gen) {
            for e in &mut self.pbufs_batch {
                e.gen = 0;
            }
        }
        if self.pbuf_epoch != cur_pbuf_epoch {
            self.reset_pbufs_epoch(cur_pbuf_epoch);
        }
        for e in &mut self.pipe_l1 {
            e.pipe = VK_NULL_HANDLE;
        }
        self.cpu_pool_count = 0;
    }

    pub fn reset_pbufs(&mut self, new_epoch: u32) {
        if bump_gen(&mut self.pbuf_batch_gen) {
            for e in &mut self.pbufs_batch {
                e.gen = 0;
            }
        }
        self.reset_pbufs_epoch(new_epoch);
    }

    fn reset_pbufs_epoch(&mut self, new_epoch: u32) {
        if bump_gen(&mut self.pbuf_epoch_gen) {
            for e in &mut self.pbufs_epoch {
                e.gen = 0;
            }
        }
        self.pbuf_epoch = new_epoch;
    }

    #[inline(always)]
    fn tex_handle_slot(handle: u64, need_sampler: bool) -> usize {
        let k = handle ^ (handle >> 32) ^ if need_sampler { 0x9E37_79B9 } else { 0 };
        ((k.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize) & 255
    }

    #[inline(always)]
    pub fn lookup_tex_handle(
        &self,
        handle: u64,
        need_sampler: bool,
    ) -> Option<(*mut OunceTexture, Option<usize>, bool, VkImageView, VkSampler)> {
        let e = &self.tex_handles[Self::tex_handle_slot(handle, need_sampler)];
        if e.gen == self.tex_handle_gen && e.handle == handle && e.need_sampler == need_sampler {
            Some((e.tex, e.slot_idx, e.has_view, e.slot_view, e.smp))
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    pub fn insert_tex_handle(
        &mut self,
        handle: u64,
        need_sampler: bool,
        tex: *mut OunceTexture,
        slot_idx: Option<usize>,
        has_view: bool,
        slot_view: VkImageView,
        smp: VkSampler,
    ) {
        let slot = Self::tex_handle_slot(handle, need_sampler);
        self.tex_handles[slot] = TexHandleCacheEntry {
            gen: self.tex_handle_gen,
            need_sampler,
            has_view,
            handle,
            tex,
            slot_idx,
            slot_view,
            smp,
        };
    }

    #[inline(always)]
    fn tid_slot(tid: usize) -> usize {
        ((tid as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize & 255
    }

    #[inline(always)]
    pub fn lookup_tid_tex(&self, tid: usize) -> Option<*mut OunceTexture> {
        let e = &self.tid_texs[Self::tid_slot(tid)];
        (e.gen == self.tid_tex_gen && e.tid == tid).then_some(e.tex)
    }

    #[inline(always)]
    pub fn insert_tid_tex(&mut self, tid: usize, tex: *mut OunceTexture) {
        let slot = Self::tid_slot(tid);
        self.tid_texs[slot] = TidTexCacheEntry { gen: self.tid_tex_gen, tid, tex };
    }

    #[inline(always)]
    fn prog_slot(key: u64) -> usize {
        ((key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize) & 63
    }

    #[inline(always)]
    pub fn lookup_prog(&self, key: u64) -> Option<*mut OunceProgram> {
        let e = &self.progs[Self::prog_slot(key)];
        (e.gen == self.prog_gen && e.key == key).then_some(e.prog)
    }

    #[inline(always)]
    pub fn insert_prog(&mut self, key: u64, prog: *mut OunceProgram) {
        let slot = Self::prog_slot(key);
        self.progs[slot] = ProgCacheEntry { gen: self.prog_gen, key, prog };
    }

    #[inline(always)]
    fn pbuf_epoch_slot(gpu_addr: u64) -> usize {
        ((gpu_addr.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 54) as usize) & (PBUF_EPOCH_SLOTS - 1)
    }

    #[inline(always)]
    fn pbuf_batch_slot(gpu_addr: u64) -> usize {
        ((gpu_addr.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 55) as usize) & (PBUF_BATCH_SLOTS - 1)
    }

    #[inline(always)]
    pub fn lookup_pbuf(&self, gpu_addr: u64, size: usize, align: usize) -> Option<(VkBuffer, u64)> {
        let e = &self.pbufs_epoch[Self::pbuf_epoch_slot(gpu_addr)];
        if e.gen == self.pbuf_epoch_gen && e.gpu_addr == gpu_addr && e.size >= size && e.align >= align {
            return Some((e.buf, e.off));
        }
        let b = &self.pbufs_batch[Self::pbuf_batch_slot(gpu_addr)];
        if b.gen == self.pbuf_batch_gen && b.gpu_addr == gpu_addr && b.size >= size && b.align >= align {
            return Some((b.buf, b.off));
        }
        None
    }

    #[inline(always)]
    pub fn insert_pbuf(
        &mut self,
        gpu_addr: u64,
        size: usize,
        align: usize,
        buf: VkBuffer,
        off: u64,
        cross_batch: bool,
    ) {
        if cross_batch {
            let slot = Self::pbuf_epoch_slot(gpu_addr);
            self.pbufs_epoch[slot] =
                PersistentBufCacheEntry { gen: self.pbuf_epoch_gen, gpu_addr, size, align, buf, off };
        } else {
            let slot = Self::pbuf_batch_slot(gpu_addr);
            self.pbufs_batch[slot] =
                PersistentBufCacheEntry { gen: self.pbuf_batch_gen, gpu_addr, size, align, buf, off };
        }
    }

    #[inline(always)]
    pub fn lookup_pipe(&self, key_hash: u64, key: &OvkPipeKey) -> Option<(VkPipeline, VkPipelineLayout)> {
        let e = &self.pipe_l1[(key_hash as usize) & (PIPE_L1_SLOTS - 1)];
        if e.pipe != VK_NULL_HANDLE && e.key_hash == key_hash && e.key == *key {
            Some((e.pipe, e.layout))
        } else {
            None
        }
    }

    #[inline(always)]
    pub fn insert_pipe(&mut self, key_hash: u64, key: OvkPipeKey, pipe: VkPipeline, layout: VkPipelineLayout) {
        let slot = (key_hash as usize) & (PIPE_L1_SLOTS - 1);
        self.pipe_l1[slot] = PipeL1Entry { key_hash, key, pipe, layout };
    }

    #[inline(always)]
    pub fn lookup_cpu_pool(&mut self, gpu_addr: u64, cur_epoch: u32) -> Option<(*const u8, usize)> {
        if self.cpu_pool_epoch != cur_epoch {
            self.cpu_pool_epoch = cur_epoch;
            self.cpu_pool_count = 0;
            return None;
        }
        let n = (self.cpu_pool_count as usize).min(self.cpu_pools.len());
        for i in 0..n {
            let (base, end, cpu) = self.cpu_pools[i];
            if gpu_addr >= base && gpu_addr < end {
                if i > 0 {
                    self.cpu_pools.swap(0, i);
                }
                return Some((unsafe { cpu.add((gpu_addr - base) as usize) }, (end - gpu_addr) as usize));
            }
        }
        None
    }

    #[inline(always)]
    pub fn insert_cpu_pool(&mut self, cur_epoch: u32, base: u64, end: u64, cpu: *const u8) {
        if base == 0 || end <= base || cpu.is_null() {
            return;
        }
        if self.cpu_pool_epoch != cur_epoch {
            self.cpu_pool_epoch = cur_epoch;
            self.cpu_pool_count = 0;
        }
        let n = (self.cpu_pool_count as usize).min(self.cpu_pools.len());
        for i in 0..n {
            if self.cpu_pools[i].0 == base {
                self.cpu_pools[i] = (base, end, cpu);
                if i > 0 {
                    self.cpu_pools.swap(0, i);
                }
                return;
            }
        }
        let new_n = (n + 1).min(self.cpu_pools.len());
        for i in (1..new_n).rev() {
            self.cpu_pools[i] = self.cpu_pools[i - 1];
        }
        self.cpu_pools[0] = (base, end, cpu);
        self.cpu_pool_count = new_n as u8;
    }
}

impl Default for BatchLookups {
    fn default() -> Self {
        Self::new()
    }
}

pub struct OvkSubmitCtx {
    pub slot: usize,
    pub cmd: VkCommandBuffer,
    pub dev: VkDevice,
    pub desc_pool: VkDescriptorPool,
    pub empty_dsl: VkDescriptorSetLayout,
    pub dummy_buf: VkBuffer,
    pub support_buf: VkBuffer,
    pub dummy_view: VkImageView,
    pub dummy_sampler: VkSampler,
    pub dummy_storage_view: VkImageView,
    pub dummy_texel_view: VkBufferView,
    pub min_ssbo_align: u64,
    pub depth_mode: i32,
    pub window_origin_mode: i32,
    pub flip_y: bool,
    pub has_robust_buffer_access2: bool,
    pub upload_buf: VkBuffer,
    pub upload_off: usize,
    pub upload_cap: usize,
    pub upload_ptr: *mut u8,
    pub rp_active: bool,
    pub cur_rp: VkRenderPass,
    pub cur_fb: VkFramebuffer,
    pub cur_pipe: VkPipeline,
    pub cur_pipe_layout: VkPipelineLayout,
    pub cur_rt_w: u32,
    pub cur_rt_h: u32,
    pub cur_rt_layers: u32,
    pub cur_rt_colors: [*mut OunceTexture; OVK_MAX_COLOR_TARGETS],
    pub cur_rt_color_handles: [u64; OVK_MAX_COLOR_TARGETS],
    pub cur_color_sampled_mask: u8,
    pub cur_rt_depth: *mut OunceTexture,
    pub cur_rt_depth_handle: u64,
    pub cur_depth_layout: VkImageLayout,
    pub cur_num_colors: usize,
    pub cur_has_depth: bool,
    pub cur_has_stencil: bool,
    pub pending_color_clear_mask: u32,
    pub pending_color_clear_vals: [[f32; 4]; OVK_MAX_COLOR_TARGETS],
    pub pending_color_clear_u32: [[u32; 4]; OVK_MAX_COLOR_TARGETS],
    pub pending_color_clear_int: [bool; OVK_MAX_COLOR_TARGETS],
    pub pending_depth_clear: bool,
    pub pending_stencil_clear: bool,
    pub pending_depth_val: f32,
    pub pending_stencil_val: u32,
    pub pending_depth_keeps: ClearKeeps,
    pub dyn_vp_set: bool,
    pub dyn_sc_set: bool,
    pub dyn_blend_set: bool,
    pub dyn_stencil_set: bool,
    pub cur_vp: [u32; 6],
    pub cur_sc: [i32; 4],
    pub cur_blend_const: [u32; 4],
    pub cur_stencil_val_mask: [u32; 2],
    pub cur_stencil_write_mask: [u32; 2],
    pub cur_stencil_ref: [i32; 2],
    pub draw_count: u32,
    pub dispatch_count: u32,
    pub pending_reports: Vec<PendingCounterReport>,
    pub pending_readbacks: Vec<PendingBufferReadback>,
    pub pending_syncs: Vec<u64>,
    pub cleanup_bufs: Vec<VkBuffer>,
    pub cleanup_mems: Vec<VkDeviceMemory>,
    pub flush_count: u32,
    /// The depth bounds state that replay last recorded into `cmd` (test on, min, max), so that
    /// `flush_work_cmd_locked` can record it again into the next command buffer. `None` until the
    /// first draw of the submit records it.
    pub depth_bounds: Option<crate::ovk_vk::depth_bounds::DepthBounds>,
    pub tf_vk_active: bool,
    /// The pool ranges bound as writable storage buffers in this submit (see `ovk_vk::shader_writes`).
    pub shader_writes: Vec<(u64, u64)>,
    /// Per-submit aligned copies in `upload_buf` for read-only unaligned buffer textures (`target == 10`).
    pub unaligned_tb_views: Vec<(*mut OunceTexture, VkBufferView)>,
    pub bound_desc: [BoundDescCache; 3],
    pub cur_dsls: [VkDescriptorSetLayout; 3],
    pub desc_cache: Option<Box<DescSetCache>>,
    pub desc_epoch: u32,
    pub desc_alloc_count: u32,
    pub lookups: Option<Box<BatchLookups>>,
    pub cur_vb: [(VkBuffer, u64); OVK_MAX_VTX_STREAMS],
    pub cur_vb_guest: [(u64, u64, u32, u32, u16); OVK_MAX_VTX_STREAMS],
    pub cur_ib: (VkBuffer, u64, u32),
    pub cur_ib_guest: (u64, usize, usize, u32, u32, u16),
    pub last_ubo_pool: *mut OuncePool,
    pub last_ubo_base: u64,
    pub last_ubo_end: u64,
    pub last_ubo_cpu: *mut u8,
    pub prof_sample: bool,
    pub prof_wait: u64,
    pub prof_ubo_upd: u64,
    pub prof_tex_sync: u64,
    pub prof_pipe: u64,
    pub prof_dyn_state: u64,
    pub prof_desc_res: u64,
    pub prof_desc_vk: u64,
    pub prof_vtx_draw: u64,
    pub prof_submit: u64,
    pub stat_dset_l1_skip: u32,
    pub stat_dset_l1_dyn: u32,
    pub stat_dset_l2_hit: u32,
    pub stat_dset_alloc: u32,
    pub stat_ubo_sh_hit: u32,
    pub stat_ubo_sh_miss: u32,
    pub vtx_layout_ver: u64,
    pub last_stream_mask_ver: u64,
    pub cached_stream_used_mask: u32,
    pub cached_stream_attrib_end: [u32; OVK_MAX_VTX_STREAMS],
    pub vp_sc_ver: u64,
    pub last_vp_sc_ver: u64,
    pub ubo_upload_acc: [(u64, u64, u64, u32); 8],
    pub pipe_state_ver: u64,
    pub last_pipe_ver: u64,
    pub last_pipe_rp: VkRenderPass,
    pub last_pipe_vs: *const CachedShader,
    pub last_pipe_fs: *const CachedShader,
    pub last_pipe_gs: *const CachedShader,
    pub last_pipe_mode: i32,
    pub last_pipe_rows: bool,
    pub last_pipe_num_colors: usize,
    pub last_pipe: VkPipeline,
    pub last_pipe_layout: VkPipelineLayout,
}

unsafe impl Send for OvkSubmitCtx {}

impl Default for OvkSubmitCtx {
    fn default() -> Self {
        Self {
            slot: 0,
            cmd: core::ptr::null_mut(),
            dev: core::ptr::null_mut(),
            desc_pool: VK_NULL_HANDLE,
            empty_dsl: VK_NULL_HANDLE,
            dummy_buf: VK_NULL_HANDLE,
            support_buf: VK_NULL_HANDLE,
            dummy_view: VK_NULL_HANDLE,
            dummy_sampler: VK_NULL_HANDLE,
            dummy_storage_view: VK_NULL_HANDLE,
            dummy_texel_view: VK_NULL_HANDLE,
            min_ssbo_align: 16,
            depth_mode: 0,
            window_origin_mode: 0,
            flip_y: false,
            has_robust_buffer_access2: false,
            upload_buf: VK_NULL_HANDLE,
            upload_off: 0,
            upload_cap: 0,
            upload_ptr: core::ptr::null_mut(),
            rp_active: false,
            cur_rp: VK_NULL_HANDLE,
            cur_fb: VK_NULL_HANDLE,
            cur_pipe: VK_NULL_HANDLE,
            cur_pipe_layout: VK_NULL_HANDLE,
            cur_rt_w: 0,
            cur_rt_h: 0,
            cur_rt_layers: 1,
            cur_rt_colors: [core::ptr::null_mut(); OVK_MAX_COLOR_TARGETS],
            cur_rt_color_handles: [0; OVK_MAX_COLOR_TARGETS],
            cur_color_sampled_mask: 0,
            cur_rt_depth: core::ptr::null_mut(),
            cur_rt_depth_handle: 0,
            cur_depth_layout: VK_IMAGE_LAYOUT_UNDEFINED,
            cur_num_colors: 0,
            cur_has_depth: false,
            cur_has_stencil: false,
            pending_color_clear_mask: 0,
            pending_color_clear_vals: [[0.0; 4]; OVK_MAX_COLOR_TARGETS],
            pending_color_clear_u32: [[0; 4]; OVK_MAX_COLOR_TARGETS],
            pending_color_clear_int: [false; OVK_MAX_COLOR_TARGETS],
            pending_depth_clear: false,
            pending_stencil_clear: false,
            pending_depth_val: 1.0,
            pending_stencil_val: 0,
            pending_depth_keeps: ClearKeeps::Nothing,
            dyn_vp_set: false,
            dyn_sc_set: false,
            dyn_blend_set: false,
            dyn_stencil_set: false,
            cur_vp: [0; 6],
            cur_sc: [0; 4],
            cur_blend_const: [0; 4],
            cur_stencil_val_mask: [0; 2],
            cur_stencil_write_mask: [0; 2],
            cur_stencil_ref: [0; 2],
            draw_count: 0,
            dispatch_count: 0,
            pending_reports: Vec::new(),
            pending_readbacks: Vec::new(),
            pending_syncs: Vec::new(),
            cleanup_bufs: Vec::new(),
            cleanup_mems: Vec::new(),
            flush_count: 0,
            depth_bounds: None,
            tf_vk_active: false,
            shader_writes: Vec::new(),
            unaligned_tb_views: Vec::new(),
            bound_desc: [BoundDescCache::default(); 3],
            cur_dsls: [VK_NULL_HANDLE; 3],
            desc_cache: None,
            desc_epoch: 0,
            desc_alloc_count: 0,
            lookups: None,
            cur_vb: [(VK_NULL_HANDLE, 0); OVK_MAX_VTX_STREAMS],
            cur_vb_guest: [(0, 0, 0, 0, 0); OVK_MAX_VTX_STREAMS],
            cur_ib: (VK_NULL_HANDLE, 0, u32::MAX),
            cur_ib_guest: (0, 0, 0, 0, 0, 0),
            last_ubo_pool: core::ptr::null_mut(),
            last_ubo_base: 0,
            last_ubo_end: 0,
            last_ubo_cpu: core::ptr::null_mut(),
            prof_sample: false,
            prof_wait: 0,
            prof_ubo_upd: 0,
            prof_tex_sync: 0,
            prof_pipe: 0,
            prof_dyn_state: 0,
            prof_desc_res: 0,
            prof_desc_vk: 0,
            prof_vtx_draw: 0,
            prof_submit: 0,
            stat_dset_l1_skip: 0,
            stat_dset_l1_dyn: 0,
            stat_dset_l2_hit: 0,
            stat_dset_alloc: 0,
            stat_ubo_sh_hit: 0,
            stat_ubo_sh_miss: 0,
            vtx_layout_ver: 1,
            last_stream_mask_ver: 0,
            cached_stream_used_mask: 0,
            cached_stream_attrib_end: [0; OVK_MAX_VTX_STREAMS],
            vp_sc_ver: 1,
            last_vp_sc_ver: 0,
            ubo_upload_acc: [(0, 0, 0, 0); 8],
            pipe_state_ver: 1,
            last_pipe_ver: 0,
            last_pipe_rp: VK_NULL_HANDLE,
            last_pipe_vs: core::ptr::null(),
            last_pipe_fs: core::ptr::null(),
            last_pipe_gs: core::ptr::null(),
            last_pipe_mode: 0,
            last_pipe_rows: false,
            last_pipe_num_colors: 0,
            last_pipe: VK_NULL_HANDLE,
            last_pipe_layout: VK_NULL_HANDLE,
        }
    }
}

pub struct OvkWorkSlot {
    pub cmd_pool: VkCommandPool,
    pub cmd: VkCommandBuffer,
    pub fence: VkFence,
    pub desc_pool: VkDescriptorPool,
    pub desc_cache: Option<Box<DescSetCache>>,
    pub desc_epoch: u32,
    pub desc_alloc_count: u32,
    pub upload_buf: VkBuffer,
    pub upload_mem: VkDeviceMemory,
    pub upload_ptr: *mut u8,
    pub upload_cap: usize,
    pub submitted: bool,
    pub submit_tick: u64,
    pub seq: u64,
    pub pending_reports: Vec<PendingCounterReport>,
    pub pending_readbacks: Vec<PendingBufferReadback>,
    pub pending_syncs: Vec<u64>,
    pub cleanup_bufs: Vec<VkBuffer>,
    pub cleanup_mems: Vec<VkDeviceMemory>,
}

unsafe impl Send for OvkWorkSlot {}

impl Default for OvkWorkSlot {
    fn default() -> Self {
        Self {
            cmd_pool: VK_NULL_HANDLE,
            cmd: core::ptr::null_mut(),
            fence: VK_NULL_HANDLE,
            desc_pool: VK_NULL_HANDLE,
            desc_cache: None,
            desc_epoch: 0,
            desc_alloc_count: 0,
            upload_buf: VK_NULL_HANDLE,
            upload_mem: VK_NULL_HANDLE,
            upload_ptr: core::ptr::null_mut(),
            upload_cap: 0,
            submitted: false,
            submit_tick: 0,
            seq: 0,
            pending_reports: Vec::new(),
            pending_readbacks: Vec::new(),
            pending_syncs: Vec::new(),
            cleanup_bufs: Vec::new(),
            cleanup_mems: Vec::new(),
        }
    }
}

pub struct OvkVkCore {
    pub active: bool,
    pub tid_hex: [u8; 24],
    pub tid_hex_len: usize,
    pub instance: VkInstance,
    pub phys: VkPhysicalDevice,
    pub dev: VkDevice,
    pub q: VkQueue,
    pub q_fam: u32,
    pub phys_props: VkPhysicalDeviceProperties,
    pub mem_props: VkPhysicalDeviceMemoryProperties,
    pub has_depth_clip_control: bool,
    pub has_robust_buffer_access2: bool,
    pub fp16_enabled: bool,
    pub coop_matrix_enabled: bool,
    pub native_window: *mut c_void,
    pub surface: VkSurfaceKHR,
    pub swapchain: VkSwapchainKHR,
    pub sw_fmt: VkFormat,
    pub sw_w: u32,
    pub sw_h: u32,
    pub sw_img_cnt: u32,
    pub sw_imgs: [VkImage; OVK_MAX_SW_IMAGES],
    pub sw_views: [VkImageView; OVK_MAX_SW_IMAGES],
    pub sw_layouts: [VkImageLayout; OVK_MAX_SW_IMAGES],
    pub sw_acq_sems: [VkSemaphore; OVK_FIF],
    pub sw_pres_sems: [VkSemaphore; OVK_FIF],
    pub sw_present_mode: u32,
    pub sw_fifo: bool,
    pub pipe_cache: VkPipelineCache,
    pub empty_dsl: VkDescriptorSetLayout,
    pub dummy_buf: VkBuffer,
    pub dummy_buf_mem: VkDeviceMemory,
    pub support_buf: VkBuffer,
    pub support_buf_mem: VkDeviceMemory,
    pub dummy_img: VkImage,
    pub dummy_img_mem: VkDeviceMemory,
    pub dummy_view: VkImageView,
    pub dummy_sampler: VkSampler,
    pub dummy_storage_img: VkImage,
    pub dummy_storage_mem: VkDeviceMemory,
    pub dummy_storage_view: VkImageView,
    pub dummy_texel_view: VkBufferView,
    pub gpu_written_ssbos: Vec<crate::ovk_vk::shader_writes::GpuWrittenRange>,
    pub slots: [OvkWorkSlot; OVK_FIF],
    pub cur_slot: usize,
    pub submit_seq: u64,
    pub last_completed_seq: u64,
    pub frame_count: u32,
    pub replay: Option<Box<OvkReplayState>>,
    pub cfg: RuntimeConfig,
    pub caps: CapsInfo,
    pub settings: SettingsConfig,
    pub window_origin_mode: i32,
    pub depth_mode: i32,
    pub spv_pack: Option<crate::spvpack::SpvPack>,
    pub missing_keys: Vec<[u8; 8]>,
    pub render_passes: Vec<CachedRenderPass>,
    pub framebuffers: Vec<CachedFramebuffer>,
    pub pipelines: Vec<CachedPipeline>,
    pub pipeline_buckets: Vec<u32>,
    pub compute_pipelines: Vec<CachedComputePipeline>,
    pub samplers: Vec<CachedSampler>,
    pub batch_lookups: Option<Box<BatchLookups>>,
    pub query_pool: VkQueryPool,
    pub has_timestamps: bool,
    pub timestamp_period: f32,
}

unsafe impl Send for OvkVkCore {}

impl Default for OvkVkCore {
    fn default() -> Self {
        Self {
            active: false,
            tid_hex: [0; 24],
            tid_hex_len: 0,
            instance: core::ptr::null_mut(),
            phys: core::ptr::null_mut(),
            dev: core::ptr::null_mut(),
            q: core::ptr::null_mut(),
            q_fam: 0,
            phys_props: VkPhysicalDeviceProperties::default(),
            mem_props: VkPhysicalDeviceMemoryProperties::default(),
            has_depth_clip_control: false,
            has_robust_buffer_access2: false,
            fp16_enabled: false,
            coop_matrix_enabled: false,
            native_window: core::ptr::null_mut(),
            surface: VK_NULL_HANDLE,
            swapchain: VK_NULL_HANDLE,
            sw_fmt: 0,
            sw_w: 1280,
            sw_h: 720,
            sw_img_cnt: 0,
            sw_imgs: [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES],
            sw_views: [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES],
            sw_layouts: [VK_IMAGE_LAYOUT_UNDEFINED; OVK_MAX_SW_IMAGES],
            sw_acq_sems: [VK_NULL_HANDLE; OVK_FIF],
            sw_pres_sems: [VK_NULL_HANDLE; OVK_FIF],
            sw_present_mode: 2,
            sw_fifo: true,
            pipe_cache: VK_NULL_HANDLE,
            empty_dsl: VK_NULL_HANDLE,
            dummy_buf: VK_NULL_HANDLE,
            dummy_buf_mem: VK_NULL_HANDLE,
            support_buf: VK_NULL_HANDLE,
            support_buf_mem: VK_NULL_HANDLE,
            dummy_img: VK_NULL_HANDLE,
            dummy_img_mem: VK_NULL_HANDLE,
            dummy_view: VK_NULL_HANDLE,
            dummy_sampler: VK_NULL_HANDLE,
            dummy_storage_img: VK_NULL_HANDLE,
            dummy_storage_mem: VK_NULL_HANDLE,
            dummy_storage_view: VK_NULL_HANDLE,
            dummy_texel_view: VK_NULL_HANDLE,
            gpu_written_ssbos: Vec::new(),
            slots: [OvkWorkSlot::default(), OvkWorkSlot::default()],
            cur_slot: 0,
            submit_seq: 0,
            last_completed_seq: 0,
            frame_count: 0,
            replay: None,
            cfg: RuntimeConfig::default(),
            caps: CapsInfo::default(),
            settings: SettingsConfig::default(),
            window_origin_mode: 0,
            depth_mode: 0,
            spv_pack: None,
            missing_keys: Vec::new(),
            render_passes: Vec::new(),
            framebuffers: Vec::new(),
            pipelines: Vec::new(),
            pipeline_buckets: Vec::new(),
            compute_pipelines: Vec::new(),
            samplers: Vec::new(),
            batch_lookups: None,
            query_pool: VK_NULL_HANDLE,
            has_timestamps: false,
            timestamp_period: 1.0,
        }
    }
}

/// Global pointer-stable NVN object tables (dynamic `Vec<Box<T>>` / `BTreeMap`, zero fixed caps!).
pub struct OvkNvnTables {
    pub pools: Vec<Box<OuncePool>>,
    pub pool_gpu_ranges: Vec<(u64, u64, usize)>,
    pub textures: Vec<Box<OunceTexture>>,
    pub tex_index: crate::ovk_nvn::tex_index::TextureTableIndex,
    pub shaders: Vec<Box<CachedShader>>,
    pub programs: Vec<Box<OunceProgram>>,
    pub windows: Vec<Box<OunceWindow>>,
    pub tex_pools: Vec<Box<OunceDescPool>>,
    pub samp_pools: Vec<Box<OunceDescPool>>,
    pub tex_slots: Vec<OunceTexSlot>,
    pub samp_slots: Vec<OunceSampSlot>,
    pub next_tex_slot_base: u32,
    pub next_samp_slot_base: u32,
    pub cmdbufs: Vec<Box<OunceCmdBuf>>,
    pub recorded_batches: BTreeMap<u32, RecordedCmdBatch>,
    pub chunk_index: BTreeMap<(u64, u64, u32), u64>,
    pub chunk_max_len: BTreeMap<u64, u64>,
    pub recycled_cmd_vecs: Vec<Vec<OvkCmd>>,
    pub recent_freed_batches: VecDeque<FreedBatchDiagEntry>,
    pub next_rec_id: u32,
    pub unimpl_procs: Vec<String>,
}

impl Default for OvkNvnTables {
    fn default() -> Self {
        Self::new()
    }
}

impl OvkNvnTables {
    pub const fn new() -> Self {
        Self {
            pools: Vec::new(),
            pool_gpu_ranges: Vec::new(),
            textures: Vec::new(),
            tex_index: crate::ovk_nvn::tex_index::TextureTableIndex::new(),
            shaders: Vec::new(),
            programs: Vec::new(),
            windows: Vec::new(),
            tex_pools: Vec::new(),
            samp_pools: Vec::new(),
            tex_slots: Vec::new(),
            samp_slots: Vec::new(),
            next_tex_slot_base: 0,
            next_samp_slot_base: 0,
            cmdbufs: Vec::new(),
            recorded_batches: BTreeMap::new(),
            chunk_index: BTreeMap::new(),
            chunk_max_len: BTreeMap::new(),
            recycled_cmd_vecs: Vec::new(),
            recent_freed_batches: VecDeque::new(),
            next_rec_id: 1,
            unimpl_procs: Vec::new(),
        }
    }

    pub fn insert_recorded_batch(&mut self, id: u32, batch: RecordedCmdBatch) {
        for ch in &batch.chunks {
            if ch.len > 0 {
                self.chunk_index.insert((ch.space, ch.start, id), ch.start.saturating_add(ch.len));
                let m = self.chunk_max_len.entry(ch.space).or_insert(0);
                if ch.len > *m {
                    *m = ch.len;
                }
            }
        }
        self.recorded_batches.insert(id, batch);
    }

    pub fn remove_recorded_batch(&mut self, id: u32) -> Option<RecordedCmdBatch> {
        let removed = self.recorded_batches.remove(&id)?;
        for ch in &removed.chunks {
            if ch.len > 0 {
                self.chunk_index.remove(&(ch.space, ch.start, id));
            }
        }
        if self.recorded_batches.is_empty() {
            self.chunk_max_len.clear();
        }
        Some(removed)
    }

    pub fn free_batches_overlapping_chunks(&mut self, written_chunks: &[CmdMemChunk]) -> (usize, usize) {
        let mut matches: BTreeMap<u32, CmdMemChunk> = BTreeMap::new();
        for q in written_chunks {
            if q.len == 0 {
                continue;
            }
            let Some(&max_len) = self.chunk_max_len.get(&q.space) else {
                continue;
            };
            let lo = q.start.saturating_sub(max_len);
            let start_bound = Bound::Included((q.space, lo, 0));
            let end_bound = if let Some(hi) = q.start.checked_add(q.len) {
                Bound::Excluded((q.space, hi, 0))
            } else {
                Bound::Included((q.space, u64::MAX, u32::MAX))
            };
            for (&(_, _, id), &end) in self.chunk_index.range((start_bound, end_bound)) {
                if end > q.start {
                    matches.entry(id).or_insert(*q);
                }
            }
        }
        let mut freed_count = 0usize;
        let mut freed_bytes = 0usize;
        for (id, trigger) in matches {
            if let Some(removed) = self.remove_recorded_batch(id) {
                freed_count += 1;
                freed_bytes = freed_bytes.saturating_add(removed.approx_bytes);
                record_freed_batch_diag(&mut self.recent_freed_batches, id, 1, trigger, removed.chunks);
                recycle_cmd_vec(&mut self.recycled_cmd_vecs, removed.cmds);
            }
        }
        (freed_count, freed_bytes)
    }

    pub fn free_batches_for_pool(&mut self, pool_key: u64) -> (usize, usize) {
        if pool_key == 0 {
            return (0, 0);
        }
        let mut ids = Vec::new();
        for &(_, _, id) in self.chunk_index.range((pool_key, 0, 0)..=(pool_key, u64::MAX, u32::MAX)).map(|(k, _)| k) {
            ids.push(id);
        }
        ids.sort_unstable();
        ids.dedup();
        let trigger = CmdMemChunk { space: pool_key, start: 0, len: 0 };
        let mut freed_count = 0usize;
        let mut freed_bytes = 0usize;
        for id in ids {
            if let Some(removed) = self.remove_recorded_batch(id) {
                freed_count += 1;
                freed_bytes = freed_bytes.saturating_add(removed.approx_bytes);
                record_freed_batch_diag(&mut self.recent_freed_batches, id, 2, trigger, removed.chunks);
                recycle_cmd_vec(&mut self.recycled_cmd_vecs, removed.cmds);
            }
        }
        (freed_count, freed_bytes)
    }

    pub fn evict_stale_recorded_batches_indexed(
        &mut self,
        cur_present: u32,
        live_bytes: usize,
        max_bytes: usize,
        target_bytes: usize,
        max_count: usize,
        min_age_frames: u32,
    ) -> (usize, usize) {
        if live_bytes <= max_bytes && self.recorded_batches.len() <= max_count {
            return (0, 0);
        }
        let mut candidates: Vec<(u32, u32, usize)> = self
            .recorded_batches
            .iter()
            .filter_map(|(&id, b)| {
                let last = b.last_used_present.load(core::sync::atomic::Ordering::Relaxed);
                let age = cur_present.wrapping_sub(last);
                (age >= min_age_frames).then_some((age, id, b.approx_bytes))
            })
            .collect();
        if candidates.is_empty() {
            return (0, 0);
        }
        candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let target_count = max_count / 2;
        let mut remaining_bytes = live_bytes;
        let mut evicted_count = 0usize;
        let mut evicted_bytes = 0usize;
        let trigger = CmdMemChunk { space: 0, start: cur_present as u64, len: 0 };
        for (_, id, approx) in candidates {
            if remaining_bytes <= target_bytes && self.recorded_batches.len() <= target_count {
                break;
            }
            if let Some(removed) = self.remove_recorded_batch(id) {
                remaining_bytes = remaining_bytes.saturating_sub(approx);
                evicted_count += 1;
                evicted_bytes = evicted_bytes.saturating_add(approx);
                record_freed_batch_diag(&mut self.recent_freed_batches, id, 4, trigger, removed.chunks);
                recycle_cmd_vec(&mut self.recycled_cmd_vecs, removed.cmds);
            }
        }
        (evicted_count, evicted_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desc_set_cache_hits_evicts_and_resets_cleanly() {
        let mut cache = DescSetCache::new();
        let entries_a = [BoundDescEntry { binding: 0, desc_type: 6, a: 10, b: 0, c: 256 }];
        let entries_b = [BoundDescEntry { binding: 0, desc_type: 6, a: 20, b: 0, c: 512 }];
        let entries_c = [BoundDescEntry { binding: 0, desc_type: 6, a: 30, b: 0, c: 1024 }];

        // Same bucket hash to test 2-way associativity & eviction.
        let h0 = 0x0042u64;
        let h1 = 0x1042u64;
        let h2 = 0x2042u64;
        let dsl = 0xABCDu64;

        assert_eq!(cache.lookup(h0, dsl, &entries_a), None);
        cache.insert(h0, dsl, 0x1111, &entries_a);
        cache.insert(h1, dsl, 0x2222, &entries_b);
        assert_eq!(cache.lookup(h0, dsl, &entries_a), Some(0x1111));
        assert_eq!(cache.lookup(h1, dsl, &entries_b), Some(0x2222));

        // 3rd entry in same bucket evicts way 0 (toggle starts at 0) while preserving way 1.
        cache.insert(h2, dsl, 0x3333, &entries_c);
        assert_eq!(cache.lookup(h0, dsl, &entries_a), None);
        assert_eq!(cache.lookup(h1, dsl, &entries_b), Some(0x2222));
        assert_eq!(cache.lookup(h2, dsl, &entries_c), Some(0x3333));

        // Different DSL misses even on identical hash and entries.
        assert_eq!(cache.lookup(h2, dsl + 1, &entries_c), None);

        // Reset invalidates previous generation entries without reallocating pool.
        cache.reset();
        assert_eq!(cache.lookup(h1, dsl, &entries_b), None);
        assert_eq!(cache.lookup(h2, dsl, &entries_c), None);
        assert!(cache.pool.is_empty());
    }

    #[test]
    fn batch_lookups_caches_and_resets_cleanly() {
        assert!(core::mem::size_of::<DescSetCache>() <= 128);
        assert!(core::mem::size_of::<BatchLookups>() <= 256);
        let mut lk = BatchLookups::new();
        let tex_ptr = 0x1000usize as *mut OunceTexture;
        let prog_ptr = 0x2000usize as *mut OunceProgram;

        lk.insert_tex_handle(0x1234_0001, true, tex_ptr, Some(1), true, 0x33, 0x44);
        assert_eq!(lk.lookup_tex_handle(0x1234_0001, true), Some((tex_ptr, Some(1), true, 0x33, 0x44)));
        assert_eq!(lk.lookup_tex_handle(0x1234_0001, false), None);

        lk.insert_tid_tex(7, tex_ptr);
        assert_eq!(lk.lookup_tid_tex(7), Some(tex_ptr));

        lk.insert_prog(0xABCD, prog_ptr);
        assert_eq!(lk.lookup_prog(0xABCD), Some(prog_ptr));

        lk.reset_batch(10);
        assert_eq!(lk.pbuf_epoch, 10);
        assert_eq!(lk.lookup_tex_handle(0x1234_0001, true), None);
        assert_eq!(lk.lookup_tid_tex(7), None);
        assert_eq!(lk.lookup_prog(0xABCD), None);

        lk.insert_pbuf(0x8000_0000, 1024, 16, 0x555, 128, true);
        lk.insert_pbuf(0x9000_0000, 2048, 32, 0x666, 256, false);
        assert_eq!(lk.lookup_pbuf(0x8000_0000, 512, 16), Some((0x555, 128)));
        assert_eq!(lk.lookup_pbuf(0x8000_0000, 2048, 16), None);
        assert_eq!(lk.lookup_pbuf(0x8000_0000, 512, 32), None);
        assert_eq!(lk.lookup_pbuf(0x9000_0000, 1024, 32), Some((0x666, 256)));

        // Unchanged epoch keeps pbufs_epoch across reset_batch while clearing pbufs_batch.
        lk.reset_batch(10);
        assert_eq!(lk.lookup_pbuf(0x8000_0000, 512, 16), Some((0x555, 128)));
        assert_eq!(lk.lookup_pbuf(0x9000_0000, 1024, 32), None);

        // Changed epoch clears both.
        lk.reset_batch(11);
        assert_eq!(lk.pbuf_epoch, 11);
        assert_eq!(lk.lookup_pbuf(0x8000_0000, 512, 16), None);

        lk.insert_pbuf(0x8000_0000, 1024, 16, 0x555, 128, true);
        lk.reset_pbufs(12);
        assert_eq!(lk.pbuf_epoch, 12);
        assert_eq!(lk.lookup_pbuf(0x8000_0000, 512, 16), None);
    }

    #[test]
    fn batch_lookups_cpu_pool_cache_hits_and_invalidates_on_epoch() {
        let mut lk = BatchLookups::new();
        let buf_a = [0x11u8; 64];
        let buf_b = [0x22u8; 64];

        assert_eq!(lk.lookup_cpu_pool(0x1000_0010, 1), None);
        lk.insert_cpu_pool(1, 0x1000_0000, 0x1000_0040, buf_a.as_ptr());
        lk.insert_cpu_pool(1, 0x2000_0000, 0x2000_0040, buf_b.as_ptr());

        let (ptr_a, avail_a) = lk.lookup_cpu_pool(0x1000_0010, 1).unwrap();
        assert_eq!(ptr_a, unsafe { buf_a.as_ptr().add(0x10) });
        assert_eq!(avail_a, 0x30);
        // Promoted to MRU slot 0 on hit.
        assert_eq!(lk.cpu_pools[0].0, 0x1000_0000);

        // Unchanged epoch keeps entries; epoch change invalidates cleanly.
        assert!(lk.lookup_cpu_pool(0x2000_0008, 1).is_some());
        assert_eq!(lk.lookup_cpu_pool(0x1000_0010, 2), None);
        assert_eq!(lk.cpu_pool_count, 0);

        lk.insert_cpu_pool(2, 0x1000_0000, 0x1000_0040, buf_a.as_ptr());
        assert!(lk.lookup_cpu_pool(0x1000_0000, 2).is_some());
        lk.reset_batch(10);
        assert_eq!(lk.lookup_cpu_pool(0x1000_0000, 2), None);
    }

    #[test]
    fn evict_stale_recorded_batches_respects_budget_age_and_lru_order() {
        use core::sync::atomic::AtomicU32;
        let make = |last_used: u32, bytes: usize| RecordedCmdBatch {
            owner_cb: 1,
            cmds: alloc::sync::Arc::new(Vec::new()),
            chunks: Vec::new(),
            last_used_present: AtomicU32::new(last_used),
            approx_bytes: bytes,
        };

        let mut batches = BTreeMap::new();
        batches.insert(1, make(10, 100));
        batches.insert(2, make(20, 100));
        batches.insert(3, make(30, 100));

        // Under budget fast-path evicts nothing.
        assert_eq!(evict_stale_recorded_batches(&mut batches, 50, 300, 300, 150, 10, 8), (0, 0));
        assert_eq!(batches.len(), 3);

        // Over budget, but if all batches are younger than min_age_frames, nothing is evicted.
        assert_eq!(evict_stale_recorded_batches(&mut batches, 35, 300, 200, 150, 10, 30), (0, 0));
        assert_eq!(batches.len(), 3);

        // Keep batch 1 alive by bumping its last_used_present near current frame; batches 2 and 3 are oldest.
        batches.get(&1).unwrap().last_used_present.store(98, core::sync::atomic::Ordering::Relaxed);
        // cur=100, min_age=8: eligible are 2 (age 80) and 3 (age 70); 1 (age 2) is protected.
        let (cnt, bytes) = evict_stale_recorded_batches(&mut batches, 100, 300, 250, 100, 10, 8);
        assert_eq!((cnt, bytes), (2, 200));
        assert!(batches.contains_key(&1));
        assert!(!batches.contains_key(&2));
        assert!(!batches.contains_key(&3));
    }
}
