#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;

use kanso_abi::OvkTexDesc;
use kanso_vk::cmd_ir::{OvkCmd, OvkReplayState, OVK_FIF, OVK_MAX_COLOR_TARGETS};
use kanso_vk::config::{CapsInfo, RuntimeConfig, SettingsConfig};
use kanso_vk::nvn_shadow::{NvnSamplerParams, NvnTexViewShadow};
use kanso_vk::origin::ClearKeeps;
use kanso_vk::spv::ShaderBindingRecord;

use crate::vk_ffi::{
    VkBuffer, VkBufferView, VkCommandBuffer, VkCommandPool, VkDescriptorPool, VkDescriptorSetLayout, VkDevice,
    VkDeviceMemory, VkFence, VkFormat, VkFramebuffer, VkImage, VkImageLayout, VkImageView, VkInstance,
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
    pub bindings: Vec<ShaderBindingRecord>,
    pub binding_is_texel_buf: Vec<bool>,
    pub binding_texel_storage: Vec<bool>,
    pub push_const_size: u32,
    pub uses_c1: bool,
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
            bindings: Vec::new(),
            binding_is_texel_buf: Vec::new(),
            binding_texel_storage: Vec::new(),
            push_const_size: 0,
            uses_c1: false,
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
        }
    }
}

pub struct OunceWindow {
    pub in_use: bool,
    pub key_obj: u64,
    pub native_window: *mut c_void,
    pub textures: [u64; 8],
    pub num_textures: i32,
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
    pub ctrl_mem_size: usize,
    pub mem_cb: usize,
    pub mem_cb_data: usize,
    pub copy_row_stride: u32,
    pub copy_image_stride: u32,
    pub has_clear: bool,
    pub clear_rgba: [f32; 4],
    /// The last command and control memory blocks the game gave, which later recordings write to.
    pub cur_cmd_chunk: Option<CmdMemChunk>,
    pub cur_ctrl_chunk: Option<CmdMemChunk>,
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
            ctrl_mem_size: 0,
            mem_cb: 0,
            mem_cb_data: 0,
            copy_row_stride: 0,
            copy_image_stride: 0,
            has_clear: false,
            clear_rgba: [0.0; 4],
            cur_cmd_chunk: None,
            cur_ctrl_chunk: None,
            rec_chunks: Vec::new(),
        }
    }
}

pub struct RecordedCmdBatch {
    pub owner_cb: u64,
    pub cmds: Vec<OvkCmd>,
    /// The command and control memory the game gave the command buffer while this was recorded. NVN commands
    /// live there: when the game gives one of these blocks to a command buffer again, the handle is no longer valid.
    pub chunks: Vec<CmdMemChunk>,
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

/// Removes the recorded batches whose memory overlaps `chunk`, which the game gives to a command buffer again.
/// Batches without known memory stay. Returns how many were removed.
pub fn free_batches_in_chunk(batches: &mut BTreeMap<u32, RecordedCmdBatch>, chunk: &CmdMemChunk) -> usize {
    let before = batches.len();
    batches.retain(|_, b| !b.chunks.iter().any(|c| c.overlaps(chunk)));
    before - batches.len()
}

#[derive(Clone, Copy, Debug)]
pub struct PendingCounterReport {
    pub kind: Option<i32>,
    pub val: u32,
    pub addr: u64,
}

#[derive(Clone)]
pub struct OvkRpKey {
    pub color_fmts: [VkFormat; OVK_MAX_COLOR_TARGETS],
    pub color_load: [u32; OVK_MAX_COLOR_TARGETS],
    pub color_layers: [u32; OVK_MAX_COLOR_TARGETS],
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

#[derive(Clone, PartialEq, Eq, Hash, Default)]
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

pub struct OvkSubmitCtx {
    pub slot: usize,
    pub cmd: VkCommandBuffer,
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
    pub cur_rt_depth: *mut OunceTexture,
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
    pub draw_count: u32,
    pub dispatch_count: u32,
    pub pending_reports: Vec<PendingCounterReport>,
    pub cleanup_bufs: Vec<VkBuffer>,
    pub cleanup_mems: Vec<VkDeviceMemory>,
    pub flush_count: u32,
    /// The depth bounds state that replay last recorded into `cmd` (test on, min, max), so that
    /// `flush_work_cmd_locked` can record it again into the next command buffer. `None` until the
    /// first draw of the submit records it.
    pub depth_bounds: Option<crate::ovk_vk::depth_bounds::DepthBounds>,
    /// The pool ranges bound as writable storage buffers in this submit (see `ovk_vk::shader_writes`).
    pub shader_writes: Vec<(u64, u64)>,
}

unsafe impl Send for OvkSubmitCtx {}

impl Default for OvkSubmitCtx {
    fn default() -> Self {
        Self {
            slot: 0,
            cmd: core::ptr::null_mut(),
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
            cur_rt_depth: core::ptr::null_mut(),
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
            draw_count: 0,
            dispatch_count: 0,
            pending_reports: Vec::new(),
            cleanup_bufs: Vec::new(),
            cleanup_mems: Vec::new(),
            flush_count: 0,
            depth_bounds: None,
            shader_writes: Vec::new(),
        }
    }
}

pub struct OvkWorkSlot {
    pub cmd_pool: VkCommandPool,
    pub cmd: VkCommandBuffer,
    pub fence: VkFence,
    pub desc_pool: VkDescriptorPool,
    pub upload_buf: VkBuffer,
    pub upload_mem: VkDeviceMemory,
    pub upload_ptr: *mut u8,
    pub upload_cap: usize,
    pub submitted: bool,
    pub seq: u64,
    pub pending_reports: Vec<PendingCounterReport>,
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
            upload_buf: VK_NULL_HANDLE,
            upload_mem: VK_NULL_HANDLE,
            upload_ptr: core::ptr::null_mut(),
            upload_cap: 0,
            submitted: false,
            seq: 0,
            pending_reports: Vec::new(),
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
            query_pool: VK_NULL_HANDLE,
            has_timestamps: false,
            timestamp_period: 1.0,
        }
    }
}

/// Global pointer-stable NVN object tables (dynamic `Vec<Box<T>>` / `BTreeMap`, zero fixed caps!).
pub struct OvkNvnTables {
    pub pools: Vec<Box<OuncePool>>,
    pub textures: Vec<Box<OunceTexture>>,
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
            textures: Vec::new(),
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
            next_rec_id: 1,
            unimpl_procs: Vec::new(),
        }
    }
}
