#![allow(dead_code, non_snake_case)]

use alloc::format;
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use kanso_vk::cmd_ir::OVK_FIF;
use kanso_vk::config::fnv1a64;
use kanso_vk::pass::{clamp_swapchain_create, Extent2D, SurfaceCaps, SwapchainClampInput};
use kanso_vk::upscale::pass_select_upscaler;

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, fsync, open, rename, svcSleepThread, unlink, write, O_CREAT,
    O_TRUNC, O_WRONLY,
};
use crate::nso_loader::read_file_bytes;
use crate::ovk_nvn::OVK_VK;
use crate::ovk_types::OVK_MAX_SW_IMAGES;
use crate::ovk_vk::core::{cmd_barrier_image, DEVICE_LOST};
use crate::ovk_vk::init::{
    log_vi2_state, mark_pipe_cache_stopping, maybe_save_pipeline_cache, pipe_cache_bg_in_flight,
    save_pipeline_cache_if_dirty_locked,
};
use crate::ovk_vk::mem::find_mem_type;
use crate::ovk_vk::pass_cmds::pick_swap_format_locked;
use crate::ovk_vk::toast::{hud_update, render_overlays_before_present, toast_push};
use crate::ovk_vk::trace::{trace_create_gfx_pipe, trace_init_locked, trace_on_present};
use crate::ovk_vk::upscale::{upscale_init_locked, upscale_record_locked, upscale_shutdown_locked};
use crate::prof::{SpinLock, BOOT_DONE, PROF_IN_VK, PROF_VK_PRES_TICKS};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_locked};
use crate::svc::kanso_call_on_big_stack;
use crate::vk_ffi::{
    vkAcquireNextImageKHR, vkAllocateCommandBuffers, vkAllocateMemory, vkBeginCommandBuffer, vkBindImageMemory,
    vkCmdBlitImage, vkCreateCommandPool, vkCreateComputePipelines, vkCreateFence, vkCreateGraphicsPipelines,
    vkCreateImage, vkCreateImageView, vkCreatePipelineCache, vkCreateSemaphore, vkCreateSwapchainKHR,
    vkDestroyCommandPool, vkDestroyFence, vkDestroyImage, vkDestroyImageView, vkDestroyPipelineCache,
    vkDestroySemaphore, vkDestroySwapchainKHR, vkDeviceWaitIdle, vkEndCommandBuffer, vkFreeMemory, vkGetDeviceQueue,
    vkGetFenceStatus, vkGetImageMemoryRequirements, vkGetPhysicalDeviceMemoryProperties,
    vkGetPhysicalDeviceSurfaceCapabilitiesKHR, vkGetSwapchainImagesKHR, vkQueuePresentKHR, vkQueueSubmit,
    vkResetCommandBuffer, vkResetFences, vkWaitForFences, VkAllocationCallbacks, VkBool32, VkCommandBuffer,
    VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkCommandPool, VkCommandPoolCreateInfo, VkComponentMapping,
    VkComputePipelineCreateInfo, VkDevice, VkDeviceMemory, VkExtent2D, VkExtent3D, VkFence, VkFenceCreateInfo,
    VkFormat, VkGraphicsPipelineCreateInfo, VkImage, VkImageBlit, VkImageCreateInfo, VkImageSubresourceLayers,
    VkImageSubresourceRange, VkImageUsageFlags, VkImageView, VkImageViewCreateInfo, VkMemoryAllocateInfo,
    VkMemoryRequirements, VkOffset3D, VkPhysicalDevice, VkPipeline, VkPipelineCache, VkPipelineCacheCreateInfo,
    VkPresentInfoKHR, VkQueue, VkResult, VkSemaphore, VkSemaphoreCreateInfo, VkSubmitInfo, VkSurfaceCapabilitiesKHR,
    VkSurfaceKHR, VkSwapchainCreateInfoKHR, VkSwapchainKHR, VK_COMMAND_BUFFER_LEVEL_PRIMARY,
    VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT, VK_ERROR_DEVICE_LOST, VK_ERROR_INITIALIZATION_FAILED,
    VK_ERROR_OUT_OF_DATE_KHR, VK_FENCE_CREATE_SIGNALED_BIT, VK_FILTER_LINEAR, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_TYPE_2D,
    VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, VK_IMAGE_USAGE_SAMPLED_BIT, VK_IMAGE_USAGE_TRANSFER_DST_BIT,
    VK_IMAGE_USAGE_TRANSFER_SRC_BIT, VK_IMAGE_VIEW_TYPE_2D, VK_INCOMPLETE, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
    VK_NOT_READY, VK_NULL_HANDLE, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PRESENT_MODE_FIFO_KHR, VK_SAMPLE_COUNT_1_BIT, VK_SHARING_MODE_EXCLUSIVE,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
    VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
    VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
    VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO, VK_SUBOPTIMAL_KHR, VK_SUCCESS, VK_TIMEOUT,
    VK_TRUE,
};

struct PassPresState {
    queue: VkQueue,
    swap: VkSwapchainKHR,
    real_swap: VkSwapchainKHR,
    swap_destroyed: bool,
    orphan_game_swap: VkSwapchainKHR,
    orphan_real_swap: VkSwapchainKHR,
    orphan_swap_destroyed: bool,
    surface: VkSurfaceKHR,
    real_ci: Option<VkSwapchainCreateInfoKHR>,
    game_w: u32,
    game_h: u32,
    /// The format of the game's own images (`virt_imgs`).
    game_fmt: VkFormat,
    virtual_mode: bool,
    virt_count: u32,
    virt_cursor: u32,
    virt_imgs: [VkImage; OVK_MAX_SW_IMAGES],
    virt_mems: [VkDeviceMemory; OVK_MAX_SW_IMAGES],
    virt_views: [VkImageView; OVK_MAX_SW_IMAGES],
    virt_slot: [i8; OVK_MAX_SW_IMAGES],
    cmd_pool: VkCommandPool,
    cmds: [VkCommandBuffer; OVK_FIF],
    sem_acq: [VkSemaphore; OVK_FIF],
    sem_done: [VkSemaphore; OVK_FIF],
    fences: [VkFence; OVK_FIF],
    sync_ready: bool,
    pcache: VkPipelineCache,
    pcache_loaded_bytes: usize,
    sub_slot: u32,
    active_up_mode: u32,
    fps_w0: u64,
    hud_h0: u64,
    last_tick: u64,
    max_dt: u64,
    present_ticks: u64,
    wf: u32,
    hf: u32,
}

unsafe impl Send for PassPresState {}

impl PassPresState {
    const fn new() -> Self {
        Self {
            queue: null_mut(),
            swap: VK_NULL_HANDLE,
            real_swap: VK_NULL_HANDLE,
            swap_destroyed: false,
            orphan_game_swap: VK_NULL_HANDLE,
            orphan_real_swap: VK_NULL_HANDLE,
            orphan_swap_destroyed: false,
            surface: VK_NULL_HANDLE,
            real_ci: None,
            game_w: 0,
            game_h: 0,
            game_fmt: 0,
            virtual_mode: false,
            virt_count: 0,
            virt_cursor: 0,
            virt_imgs: [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES],
            virt_mems: [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES],
            virt_views: [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES],
            virt_slot: [-1; OVK_MAX_SW_IMAGES],
            cmd_pool: VK_NULL_HANDLE,
            cmds: [null_mut(); OVK_FIF],
            sem_acq: [VK_NULL_HANDLE; OVK_FIF],
            sem_done: [VK_NULL_HANDLE; OVK_FIF],
            fences: [VK_NULL_HANDLE; OVK_FIF],
            sync_ready: false,
            pcache: VK_NULL_HANDLE,
            pcache_loaded_bytes: 0,
            sub_slot: 0,
            active_up_mode: 0,
            fps_w0: 0,
            hud_h0: 0,
            last_tick: 0,
            max_dt: 0,
            present_ticks: 0,
            wf: 0,
            hf: 0,
        }
    }
}

#[derive(Debug, PartialEq)]
struct PassPerf {
    frames: u32,
    fps: f64,
    max_ms: f64,
    present_ms: f64,
}

impl PassPresState {
    /// Count intervals, not the first frame. A long stall belongs to the window
    /// that ends with the first frame after the stall, just as in the NVN path.
    fn record_present(&mut self, now: u64, freq: u64, present_ticks: u64) -> Option<PassPerf> {
        if self.fps_w0 == 0 {
            self.fps_w0 = now;
            self.last_tick = now;
            return None;
        }
        self.max_dt = self.max_dt.max(now.saturating_sub(self.last_tick));
        self.last_tick = now;
        self.present_ticks = self.present_ticks.saturating_add(present_ticks);
        self.wf += 1;
        let elapsed = now.saturating_sub(self.fps_w0);
        if elapsed < freq.saturating_mul(5) {
            return None;
        }
        let ms_per_tick = 1000.0 / freq as f64;
        let sample = PassPerf {
            frames: self.wf,
            fps: self.wf as f64 * freq as f64 / elapsed as f64,
            max_ms: self.max_dt as f64 * ms_per_tick,
            present_ms: self.present_ticks as f64 * ms_per_tick / self.wf as f64,
        };
        self.fps_w0 = now;
        self.wf = 0;
        self.max_dt = 0;
        self.present_ticks = 0;
        Some(sample)
    }
}

static PP: SpinLock<PassPresState> = SpinLock::new_ranked(PassPresState::new(), "PP", 30);
static PASS_PRES_COUNT: AtomicU32 = AtomicU32::new(0);
static PASS_PIPES_CREATED: AtomicU32 = AtomicU32::new(0);
static PASS_OWN_PIPES: AtomicU32 = AtomicU32::new(0);
static FIRST_ACQ_LOGGED: AtomicBool = AtomicBool::new(false);

pub fn pass_present_count() -> u32 {
    PASS_PRES_COUNT.load(Ordering::Relaxed)
}

/// Increments the passthrough present counter (used by EGL/OpenGL passthrough too) and marks boot done.
pub(crate) fn bump_pass_present_count() -> u32 {
    let cnt = PASS_PRES_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if cnt == 1 {
        BOOT_DONE.store(true, Ordering::Release);
    }
    cnt
}

pub(crate) unsafe fn on_device_created_locked(
    phys: VkPhysicalDevice,
    dev: VkDevice,
    qf: u32,
    fp16_ok: bool,
    coop_ok: bool,
) {
    let mut mp = Default::default();
    vkGetPhysicalDeviceMemoryProperties(phys, &mut mp);
    let mut q = null_mut();
    vkGetDeviceQueue(dev, qf, 0, &mut q);

    let tid_s: alloc::string::String = {
        let vk = OVK_VK.lock();
        alloc::string::String::from(core::str::from_utf8(&vk.tid_hex[..vk.tid_hex_len]).unwrap_or("0"))
    };
    let path = format!("sdmc:/kanso/{}/vk_pipeline.cache", tid_s);
    let init_data = read_file_bytes(&path).filter(|b| b.len() >= 32 && b.len() <= (128 << 20));
    let loaded_sz = init_data.as_ref().map(|b| b.len()).unwrap_or(0);
    let pcci = VkPipelineCacheCreateInfo {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        initialDataSize: loaded_sz,
        pInitialData: init_data.as_ref().map(|b| b.as_ptr() as *const c_void).unwrap_or(null()),
    };
    let mut pcache = VK_NULL_HANDLE;
    let mut final_loaded = loaded_sz;
    if vkCreatePipelineCache(dev, &pcci, null(), &mut pcache) != VK_SUCCESS && loaded_sz > 0 {
        let pcci0 = VkPipelineCacheCreateInfo {
            sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            initialDataSize: 0,
            pInitialData: null(),
        };
        final_loaded = 0;
        let _ = vkCreatePipelineCache(dev, &pcci0, null(), &mut pcache);
    }

    {
        let mut vk = OVK_VK.lock();
        vk.phys = phys;
        vk.dev = dev;
        vk.q = q;
        vk.q_fam = qf;
        vk.mem_props = mp;
        vk.fp16_enabled = fp16_ok;
        vk.coop_matrix_enabled = coop_ok;
        vk.pipe_cache = pcache;
    }
    {
        let mut pp = PP.lock();
        pp.queue = q;
        pp.pcache = pcache;
        pp.pcache_loaded_bytes = final_loaded;
    }
    trace_init_locked();
    log_rust_locked(format_args!("[vk-pass] pcache={}B fp16={} coop={}", final_loaded, fp16_ok as u8, coop_ok as u8));
}

unsafe fn destroy_pass_swap_resources_locked(dev: VkDevice) {
    if !dev.is_null() {
        let _ = vkDeviceWaitIdle(dev);
    }
    upscale_shutdown_locked();
    let mut pp = PP.lock();
    if !dev.is_null() {
        for i in 0..OVK_MAX_SW_IMAGES {
            if pp.virt_views[i] != VK_NULL_HANDLE {
                vkDestroyImageView(dev, pp.virt_views[i], null());
            }
            if pp.virt_imgs[i] != VK_NULL_HANDLE {
                vkDestroyImage(dev, pp.virt_imgs[i], null());
            }
            if pp.virt_mems[i] != VK_NULL_HANDLE {
                vkFreeMemory(dev, pp.virt_mems[i], null());
            }
            pp.virt_views[i] = VK_NULL_HANDLE;
            pp.virt_imgs[i] = VK_NULL_HANDLE;
            pp.virt_mems[i] = VK_NULL_HANDLE;
            pp.virt_slot[i] = -1;
        }
        for i in 0..OVK_FIF {
            if pp.fences[i] != VK_NULL_HANDLE {
                vkDestroyFence(dev, pp.fences[i], null());
            }
            if pp.sem_acq[i] != VK_NULL_HANDLE {
                vkDestroySemaphore(dev, pp.sem_acq[i], null());
            }
            if pp.sem_done[i] != VK_NULL_HANDLE {
                vkDestroySemaphore(dev, pp.sem_done[i], null());
            }
            pp.fences[i] = VK_NULL_HANDLE;
            pp.sem_acq[i] = VK_NULL_HANDLE;
            pp.sem_done[i] = VK_NULL_HANDLE;
        }
        if pp.cmd_pool != VK_NULL_HANDLE {
            vkDestroyCommandPool(dev, pp.cmd_pool, null());
        }
        pp.cmd_pool = VK_NULL_HANDLE;
    }
    pp.virtual_mode = false;
    pp.virt_count = 0;
    pp.virt_cursor = 0;
    pp.sync_ready = false;
}

pub(crate) unsafe fn on_device_destroy_locked(dev: VkDevice) {
    let cur_dev = OVK_VK.lock().dev;
    if dev.is_null() || dev != cur_dev {
        return;
    }
    let pc = PP.lock().pcache;
    if pc != VK_NULL_HANDLE {
        mark_pipe_cache_stopping();
        if !pipe_cache_bg_in_flight() {
            let _ = save_pipeline_cache_if_dirty_locked(true);
        }
        PP.lock().pcache = VK_NULL_HANDLE;
        OVK_VK.lock().pipe_cache = VK_NULL_HANDLE;
        vkDestroyPipelineCache(dev, pc, null());
    }
    destroy_pass_swap_resources_locked(dev);
    crate::ovk_vk::toast::toast_shutdown();
    PP.lock().swap = VK_NULL_HANDLE;
    PP.lock().real_swap = VK_NULL_HANDLE;
    PP.lock().swap_destroyed = false;
    PP.lock().orphan_game_swap = VK_NULL_HANDLE;
    PP.lock().orphan_real_swap = VK_NULL_HANDLE;
    PP.lock().orphan_swap_destroyed = false;
    PP.lock().surface = VK_NULL_HANDLE;
    PP.lock().real_ci = None;
    PP.lock().queue = null_mut();
    OVK_VK.lock().dev = null_mut();
    let _ = (open, write, close, fsync, unlink, rename, fnv1a64, O_WRONLY, O_CREAT, O_TRUNC);
}

#[repr(C)]
struct PassPipeCallCtx {
    d: VkDevice,
    use_pc: VkPipelineCache,
    n: u32,
    ci: *const c_void,
    p: *mut VkPipeline,
    is_compute: bool,
    r: VkResult,
}

unsafe extern "C" fn pass_pipe_create_trampoline(arg: *mut c_void) {
    let c = &mut *(arg as *mut PassPipeCallCtx);
    c.r = if c.is_compute {
        vkCreateComputePipelines(c.d, c.use_pc, c.n, c.ci as *const VkComputePipelineCreateInfo, null(), c.p)
    } else {
        vkCreateGraphicsPipelines(c.d, c.use_pc, c.n, c.ci as *const VkGraphicsPipelineCreateInfo, null(), c.p)
    };
}

unsafe fn pass_create_pipelines_common(
    d: VkDevice,
    pc: VkPipelineCache,
    n: u32,
    ci: *const c_void,
    p: *mut VkPipeline,
    is_compute: bool,
) -> VkResult {
    let fallback_pc = PP.lock().pcache;
    let use_pc = if pc != VK_NULL_HANDLE { pc } else { fallback_pc };
    let mut ctx = PassPipeCallCtx { d, use_pc, n, ci, p, is_compute, r: VK_SUCCESS };
    PROF_IN_VK.store(5, Ordering::Relaxed);
    let g = kanso_shims_tls_enter();
    kanso_call_on_big_stack(pass_pipe_create_trampoline, &mut ctx as *mut _ as *mut c_void);
    PROF_IN_VK.store(0, Ordering::Relaxed);
    if ctx.r == VK_SUCCESS {
        let tot = PASS_PIPES_CREATED.fetch_add(n, Ordering::Relaxed) + n;
        if pc == VK_NULL_HANDLE {
            PASS_OWN_PIPES.fetch_add(n, Ordering::Relaxed);
        }
        if !is_compute && !ci.is_null() && !p.is_null() {
            let cis = core::slice::from_raw_parts(ci as *const VkGraphicsPipelineCreateInfo, n as usize);
            let pipes = core::slice::from_raw_parts(p, n as usize);
            for (c, &ph) in cis.iter().zip(pipes.iter()) {
                trace_create_gfx_pipe(c, ph);
            }
        }
        if (tot % 100) < n {
            log_rust_locked(format_args!("[vk-pass] pipelines={}", tot));
        }
    }
    kanso_shims_tls_exit(g);
    ctx.r
}

pub(crate) unsafe extern "C" fn pass_create_graphics_pipelines(
    d: VkDevice,
    pc: VkPipelineCache,
    n: u32,
    ci: *const VkGraphicsPipelineCreateInfo,
    _a: *const VkAllocationCallbacks,
    p: *mut VkPipeline,
) -> VkResult {
    pass_create_pipelines_common(d, pc, n, ci as *const c_void, p, false)
}

pub(crate) unsafe extern "C" fn pass_create_compute_pipelines(
    d: VkDevice,
    pc: VkPipelineCache,
    n: u32,
    ci: *const VkComputePipelineCreateInfo,
    _a: *const VkAllocationCallbacks,
    p: *mut VkPipeline,
) -> VkResult {
    pass_create_pipelines_common(d, pc, n, ci as *const c_void, p, true)
}

unsafe fn create_virtual_images_locked(
    dev: VkDevice,
    ext: VkExtent2D,
    fmt: VkFormat,
    usage: VkImageUsageFlags,
    count: u32,
) -> bool {
    let u = usage
        | VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
        | VK_IMAGE_USAGE_SAMPLED_BIT
        | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
        | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    let mut pp = PP.lock();
    pp.virt_slot = [-1; OVK_MAX_SW_IMAGES];
    pp.game_fmt = fmt;
    for i in 0..(count as usize).min(OVK_MAX_SW_IMAGES) {
        let ici = VkImageCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            imageType: VK_IMAGE_TYPE_2D,
            format: fmt,
            extent: VkExtent3D { width: ext.width, height: ext.height, depth: 1 },
            mipLevels: 1,
            arrayLayers: 1,
            samples: VK_SAMPLE_COUNT_1_BIT,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage: u,
            sharingMode: VK_SHARING_MODE_EXCLUSIVE,
            queueFamilyIndexCount: 0,
            pQueueFamilyIndices: null(),
            initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
        };
        if vkCreateImage(dev, &ici, null(), &mut pp.virt_imgs[i]) != VK_SUCCESS {
            return false;
        }
        let mut req = VkMemoryRequirements::default();
        vkGetImageMemoryRequirements(dev, pp.virt_imgs[i], &mut req);
        let mt = find_mem_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
        if mt < 0 {
            return false;
        }
        let mai = VkMemoryAllocateInfo {
            sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
            pNext: null(),
            allocationSize: req.size,
            memoryTypeIndex: mt as u32,
        };
        if vkAllocateMemory(dev, &mai, null(), &mut pp.virt_mems[i]) != VK_SUCCESS
            || vkBindImageMemory(dev, pp.virt_imgs[i], pp.virt_mems[i], 0) != VK_SUCCESS
        {
            return false;
        }
        let ivci = VkImageViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            pNext: null(),
            flags: 0,
            image: pp.virt_imgs[i],
            viewType: VK_IMAGE_VIEW_TYPE_2D,
            format: fmt,
            components: VkComponentMapping::default(),
            subresourceRange: VkImageSubresourceRange {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                baseMipLevel: 0,
                levelCount: 1,
                baseArrayLayer: 0,
                layerCount: 1,
            },
        };
        if vkCreateImageView(dev, &ivci, null(), &mut pp.virt_views[i]) != VK_SUCCESS {
            return false;
        }
    }
    true
}

pub(crate) unsafe extern "C" fn pass_create_swapchain(
    dev: VkDevice,
    ci: *const VkSwapchainCreateInfoKHR,
    _alloc: *const VkAllocationCallbacks,
    out: *mut VkSwapchainKHR,
) -> VkResult {
    if ci.is_null() || out.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci_ref = &*ci;
    let mut lci = *ci_ref;
    crate::ovk_vk::pass_cmds::surface_step(
        false,
        format_args!(
            "[vk-pass] swapchain: call {}x{} fmt=0x{:x} cs=0x{:x} images={} pm={}",
            ci_ref.imageExtent.width,
            ci_ref.imageExtent.height,
            ci_ref.imageFormat as u32,
            ci_ref.imageColorSpace as u32,
            ci_ref.minImageCount,
            ci_ref.presentMode as u32
        ),
    );
    let g = kanso_shims_tls_enter();
    let (prev_game_swap, prev_real_swap, prev_swap_destroyed) = {
        let pp = PP.lock();
        (pp.swap, pp.real_swap, pp.swap_destroyed)
    };
    if lci.oldSwapchain != VK_NULL_HANDLE && lci.oldSwapchain == prev_game_swap {
        lci.oldSwapchain = if prev_real_swap != VK_NULL_HANDLE { prev_real_swap } else { VK_NULL_HANDLE };
    }
    destroy_pass_swap_resources_locked(dev);

    let phys = OVK_VK.lock().phys;
    let mut real_ext = ci_ref.imageExtent;
    if !phys.is_null() {
        let mut caps = VkSurfaceCapabilitiesKHR::default();
        if vkGetPhysicalDeviceSurfaceCapabilitiesKHR(phys, ci_ref.surface, &mut caps) == VK_SUCCESS {
            let sc = SurfaceCaps {
                min_image_count: caps.minImageCount,
                max_image_count: caps.maxImageCount,
                current_extent: Extent2D { width: caps.currentExtent.width, height: caps.currentExtent.height },
                min_image_extent: Extent2D { width: caps.minImageExtent.width, height: caps.minImageExtent.height },
                max_image_extent: Extent2D { width: caps.maxImageExtent.width, height: caps.maxImageExtent.height },
                supported_transforms: caps.supportedTransforms,
                current_transform: caps.currentTransform,
                supported_composite_alpha: caps.supportedCompositeAlpha,
            };
            let clamped = clamp_swapchain_create(
                &sc,
                &SwapchainClampInput {
                    req_extent: Extent2D { width: ci_ref.imageExtent.width, height: ci_ref.imageExtent.height },
                    req_min_images: ci_ref.minImageCount,
                    req_composite_alpha: ci_ref.compositeAlpha,
                    req_pre_transform: ci_ref.preTransform,
                },
            );
            real_ext = VkExtent2D { width: clamped.extent.width, height: clamped.extent.height };
            lci.minImageCount = clamped.min_images;
            lci.compositeAlpha = clamped.composite_alpha;
            lci.preTransform = clamped.pre_transform;
        }
        lci.imageFormat = pick_swap_format_locked(phys, ci_ref.surface, ci_ref.imageFormat);
    }
    lci.imageExtent = real_ext;
    lci.imageUsage |= VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    lci.presentMode = VK_PRESENT_MODE_FIFO_KHR;

    let rc = vkCreateSwapchainKHR(dev, &lci, null(), out);
    crate::ovk_vk::pass_cmds::surface_step(true, format_args!("[vk-pass] swapchain: driver rc={}", rc));
    if rc == VK_SUCCESS {
        let sc = *out;
        let mut imgs = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
        let mut n_imgs = OVK_MAX_SW_IMAGES as u32;
        let _ = vkGetSwapchainImagesKHR(dev, sc, &mut n_imgs, imgs.as_mut_ptr());
        let n_imgs = n_imgs.min(OVK_MAX_SW_IMAGES as u32);
        let qf = OVK_VK.lock().q_fam;
        {
            let mut vk = OVK_VK.lock();
            vk.swapchain = sc;
            vk.sw_w = real_ext.width;
            vk.sw_h = real_ext.height;
            vk.sw_fmt = lci.imageFormat;
            vk.sw_img_cnt = n_imgs;
            vk.sw_imgs = imgs;
        }
        let cpci = VkCommandPoolCreateInfo {
            sType: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            pNext: null(),
            flags: crate::vk_ffi::VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            queueFamilyIndex: qf,
        };
        let smci = VkSemaphoreCreateInfo { sType: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, pNext: null(), flags: 0 };
        let fci = VkFenceCreateInfo {
            sType: VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
            pNext: null(),
            flags: VK_FENCE_CREATE_SIGNALED_BIT,
        };
        let mut cp = VK_NULL_HANDLE;
        let mut cmds = [null_mut(); OVK_FIF];
        let mut s_acq = [VK_NULL_HANDLE; OVK_FIF];
        let mut s_done = [VK_NULL_HANDLE; OVK_FIF];
        let mut fences = [VK_NULL_HANDLE; OVK_FIF];
        let mut sync_ok = false;
        if vkCreateCommandPool(dev, &cpci, null(), &mut cp) == VK_SUCCESS {
            let cbai = VkCommandBufferAllocateInfo {
                sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
                pNext: null(),
                commandPool: cp,
                level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
                commandBufferCount: OVK_FIF as u32,
            };
            if vkAllocateCommandBuffers(dev, &cbai, cmds.as_mut_ptr()) == VK_SUCCESS {
                sync_ok = true;
                for i in 0..OVK_FIF {
                    if vkCreateSemaphore(dev, &smci, null(), &mut s_acq[i]) != VK_SUCCESS
                        || vkCreateSemaphore(dev, &smci, null(), &mut s_done[i]) != VK_SUCCESS
                        || vkCreateFence(dev, &fci, null(), &mut fences[i]) != VK_SUCCESS
                    {
                        sync_ok = false;
                        break;
                    }
                }
            }
        }
        {
            let mut saved_lci = lci;
            saved_lci.pNext = null();
            saved_lci.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE;
            saved_lci.queueFamilyIndexCount = 0;
            saved_lci.pQueueFamilyIndices = null();
            saved_lci.oldSwapchain = VK_NULL_HANDLE;
            let mut pp = PP.lock();
            if prev_game_swap != VK_NULL_HANDLE && prev_game_swap != sc {
                pp.orphan_game_swap = prev_game_swap;
                pp.orphan_real_swap = prev_real_swap;
                pp.orphan_swap_destroyed = prev_swap_destroyed;
            }
            pp.swap = sc;
            pp.real_swap = sc;
            pp.swap_destroyed = false;
            pp.surface = ci_ref.surface;
            pp.real_ci = Some(saved_lci);
            pp.game_w = ci_ref.imageExtent.width;
            pp.game_h = ci_ref.imageExtent.height;
            pp.cmd_pool = cp;
            pp.cmds = cmds;
            pp.sem_acq = s_acq;
            pp.sem_done = s_done;
            pp.fences = fences;
            pp.sync_ready = sync_ok;
        }
        let need_upscale = ci_ref.imageExtent.width != real_ext.width || ci_ref.imageExtent.height != real_ext.height;
        let want_virt = sync_ok
            && ci_ref.imageExtent.width > 0
            && ci_ref.imageExtent.height > 0
            && (need_upscale
                || lci.imageFormat != ci_ref.imageFormat
                || (ci_ref.minImageCount > 0 && ci_ref.minImageCount != n_imgs));
        let virt_n = if ci_ref.minImageCount > 0 && ci_ref.minImageCount <= OVK_MAX_SW_IMAGES as u32 {
            ci_ref.minImageCount
        } else {
            n_imgs
        };
        if want_virt
            && create_virtual_images_locked(dev, ci_ref.imageExtent, ci_ref.imageFormat, ci_ref.imageUsage, virt_n)
        {
            let (cfg, fp16) = {
                let vk = OVK_VK.lock();
                (vk.cfg, vk.fp16_enabled)
            };
            if need_upscale {
                upscale_init_locked();
            }
            let up_mode = if need_upscale {
                pass_select_upscaler(&cfg, crate::ovk_vk::tensor::tensor_ready(), fp16) as u32
            } else {
                0
            };
            let mut pp = PP.lock();
            pp.virtual_mode = true;
            pp.virt_count = virt_n;
            pp.active_up_mode = up_mode;
        } else {
            PP.lock().active_up_mode = 0;
        }
        let (virt, up) = {
            let pp = PP.lock();
            (pp.virtual_mode, pp.active_up_mode)
        };
        log_rust_locked(format_args!(
            "[vk-pass] swapchain: the game asked for {}x{}, the screen has {}x{}; own images for the game={} upscaler mode={}",
            ci_ref.imageExtent.width, ci_ref.imageExtent.height, real_ext.width, real_ext.height, virt as u8, up
        ));
    }
    if rc == VK_SUCCESS {
        crate::ovk_vk::init::probe_nv_devices_locked();
    }
    kanso_shims_tls_exit(g);
    if rc == VK_SUCCESS {
        log_vi2_state("vk-swap");
    }
    rc
}

pub(crate) unsafe extern "C" fn pass_destroy_swapchain(
    dev: VkDevice,
    sc: VkSwapchainKHR,
    _alloc: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    let (cur_game, cur_real, cur_destroyed, orph_game, orph_real, orph_destroyed) = {
        let mut pp = PP.lock();
        if sc != VK_NULL_HANDLE && sc == pp.swap {
            let info = (pp.swap, pp.real_swap, pp.swap_destroyed, VK_NULL_HANDLE, VK_NULL_HANDLE, false);
            pp.swap = VK_NULL_HANDLE;
            pp.real_swap = VK_NULL_HANDLE;
            pp.swap_destroyed = false;
            pp.surface = VK_NULL_HANDLE;
            pp.real_ci = None;
            info
        } else if sc != VK_NULL_HANDLE && sc == pp.orphan_game_swap {
            let info = (
                VK_NULL_HANDLE,
                VK_NULL_HANDLE,
                false,
                pp.orphan_game_swap,
                pp.orphan_real_swap,
                pp.orphan_swap_destroyed,
            );
            pp.orphan_game_swap = VK_NULL_HANDLE;
            pp.orphan_real_swap = VK_NULL_HANDLE;
            pp.orphan_swap_destroyed = false;
            info
        } else {
            (VK_NULL_HANDLE, VK_NULL_HANDLE, false, VK_NULL_HANDLE, VK_NULL_HANDLE, false)
        }
    };
    if sc != VK_NULL_HANDLE && sc == cur_game {
        destroy_pass_swap_resources_locked(dev);
        let to_destroy = if cur_real != VK_NULL_HANDLE {
            cur_real
        } else if !cur_destroyed {
            sc
        } else {
            VK_NULL_HANDLE
        };
        if to_destroy != VK_NULL_HANDLE {
            vkDestroySwapchainKHR(dev, to_destroy, null());
        }
    } else if sc != VK_NULL_HANDLE && sc == orph_game {
        let to_destroy = if orph_real != VK_NULL_HANDLE {
            orph_real
        } else if !orph_destroyed {
            sc
        } else {
            VK_NULL_HANDLE
        };
        if to_destroy != VK_NULL_HANDLE {
            vkDestroySwapchainKHR(dev, to_destroy, null());
        }
    } else {
        vkDestroySwapchainKHR(dev, sc, null());
    }
    kanso_shims_tls_exit(g);
}

pub(crate) unsafe extern "C" fn pass_get_swapchain_images(
    dev: VkDevice,
    sc: VkSwapchainKHR,
    cnt: *mut u32,
    imgs: *mut VkImage,
) -> VkResult {
    let (real_sc, is_virt, vcnt, vimgs) = {
        let pp = PP.lock();
        let real = if sc == pp.swap && pp.real_swap != VK_NULL_HANDLE { pp.real_swap } else { sc };
        (real, pp.virtual_mode && sc == pp.swap && pp.virt_count > 0, pp.virt_count, pp.virt_imgs)
    };
    if is_virt {
        if cnt.is_null() {
            return VK_ERROR_INITIALIZATION_FAILED;
        }
        if imgs.is_null() {
            *cnt = vcnt;
            return VK_SUCCESS;
        }
        let copy_n = (*cnt).min(vcnt);
        for (i, &img) in vimgs.iter().take(copy_n as usize).enumerate() {
            *imgs.add(i) = img;
        }
        let r = if *cnt < vcnt { VK_INCOMPLETE } else { VK_SUCCESS };
        *cnt = copy_n;
        return r;
    }
    let g = kanso_shims_tls_enter();
    let r = vkGetSwapchainImagesKHR(dev, real_sc, cnt, imgs);
    kanso_shims_tls_exit(g);
    r
}

unsafe fn wait_pass_fence_with_ops(
    dev: VkDevice,
    fence: VkFence,
    poll_iters: u32,
    wait_fences: unsafe fn(VkDevice, u32, *const VkFence, VkBool32, u64) -> VkResult,
    dev_wait_idle: unsafe fn(VkDevice) -> VkResult,
    get_status: unsafe fn(VkDevice, VkFence) -> VkResult,
    sleep_fn: unsafe fn(i64),
) -> bool {
    for t in 0..poll_iters {
        let fg = kanso_shims_tls_enter();
        let wr = wait_fences(dev, 1, &fence, VK_TRUE, 0);
        kanso_shims_tls_exit(fg);
        if wr == VK_SUCCESS {
            return true;
        }
        if wr == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
            return false;
        }
        if wr != VK_TIMEOUT && wr != VK_NOT_READY {
            return false;
        }
        sleep_fn(if t < 16 { 0 } else { 50_000 });
    }
    let fg = kanso_shims_tls_enter();
    let mut w_rc = wait_fences(dev, 1, &fence, VK_TRUE, 2_000_000_000);
    if w_rc == VK_ERROR_DEVICE_LOST {
        DEVICE_LOST.store(true, Ordering::Release);
        kanso_shims_tls_exit(fg);
        return false;
    }
    if w_rc != VK_SUCCESS {
        let idle_rc = dev_wait_idle(dev);
        if idle_rc == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
            kanso_shims_tls_exit(fg);
            return false;
        }
        w_rc = get_status(dev, fence);
        if w_rc == VK_ERROR_DEVICE_LOST {
            DEVICE_LOST.store(true, Ordering::Release);
        }
    }
    kanso_shims_tls_exit(fg);
    w_rc == VK_SUCCESS
}

unsafe fn wait_pass_fence_unlocked(dev: VkDevice, fence: VkFence) -> bool {
    unsafe fn live_wait(d: VkDevice, n: u32, f: *const VkFence, a: VkBool32, t: u64) -> VkResult {
        vkWaitForFences(d, n, f, a, t)
    }
    unsafe fn live_idle(d: VkDevice) -> VkResult {
        vkDeviceWaitIdle(d)
    }
    unsafe fn live_status(d: VkDevice, f: VkFence) -> VkResult {
        vkGetFenceStatus(d, f)
    }
    unsafe fn live_sleep(ns: i64) {
        svcSleepThread(ns)
    }
    wait_pass_fence_with_ops(dev, fence, 60_000, live_wait, live_idle, live_status, live_sleep)
}

pub(crate) unsafe extern "C" fn pass_acquire_next_image(
    dev: VkDevice,
    sc: VkSwapchainKHR,
    timeout: u64,
    sem: VkSemaphore,
    fence: VkFence,
    idx: *mut u32,
) -> VkResult {
    if !FIRST_ACQ_LOGGED.swap(true, Ordering::Relaxed) {
        let is_virt = PP.lock().virtual_mode as u8;
        log_rust(format_args!("[vk-pass] first acquire virt={}", is_virt));
    }
    PROF_IN_VK.store(1, Ordering::Relaxed);
    let virt_info = {
        let mut pp = PP.lock();
        if pp.virtual_mode && sc == pp.swap && pp.virt_count > 0 && !idx.is_null() {
            let v = pp.virt_cursor % pp.virt_count;
            pp.virt_cursor = pp.virt_cursor.wrapping_add(1);
            let slot = pp.virt_slot[v as usize];
            let f = if slot >= 0 && pp.sync_ready {
                pp.virt_slot[v as usize] = -1;
                Some(pp.fences[slot as usize])
            } else {
                None
            };
            Some((v, f, pp.queue))
        } else {
            None
        }
    };
    if let Some((v, fence_opt, q)) = virt_info {
        if let Some(pf) = fence_opt {
            if !wait_pass_fence_unlocked(dev, pf) {
                PROF_IN_VK.store(0, Ordering::Relaxed);
                return if DEVICE_LOST.load(Ordering::Acquire) { VK_ERROR_DEVICE_LOST } else { VK_TIMEOUT };
            }
        }
        *idx = v;
        if (sem != VK_NULL_HANDLE || fence != VK_NULL_HANDLE) && !q.is_null() {
            let si = VkSubmitInfo {
                sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                pNext: null(),
                waitSemaphoreCount: 0,
                pWaitSemaphores: null(),
                pWaitDstStageMask: null(),
                commandBufferCount: 0,
                pCommandBuffers: null(),
                signalSemaphoreCount: if sem != VK_NULL_HANDLE { 1 } else { 0 },
                pSignalSemaphores: if sem != VK_NULL_HANDLE { &sem } else { null() },
            };
            let g = kanso_shims_tls_enter();
            let _ = vkQueueSubmit(q, 1, &si, fence);
            kanso_shims_tls_exit(g);
        }
        PROF_IN_VK.store(0, Ordering::Relaxed);
        return VK_SUCCESS;
    }

    let real_sc = {
        let pp = PP.lock();
        if sc == pp.swap && pp.real_swap != VK_NULL_HANDLE {
            pp.real_swap
        } else {
            sc
        }
    };
    let freq = arm_get_system_tick_freq();
    let start = arm_get_system_tick();
    for tries in 0u32.. {
        let g = kanso_shims_tls_enter();
        let rc = vkAcquireNextImageKHR(dev, real_sc, 0, sem, fence, idx);
        kanso_shims_tls_exit(g);
        if rc != VK_TIMEOUT && rc != VK_NOT_READY {
            PROF_IN_VK.store(0, Ordering::Relaxed);
            return rc;
        }
        if timeout == 0 {
            PROF_IN_VK.store(0, Ordering::Relaxed);
            return rc;
        }
        if timeout != u64::MAX && freq > 0 {
            let el_ns = (arm_get_system_tick().saturating_sub(start).saturating_mul(1_000_000_000)) / freq;
            if el_ns >= timeout {
                PROF_IN_VK.store(0, Ordering::Relaxed);
                return VK_TIMEOUT;
            }
        }
        svcSleepThread(if tries < 16 { 0 } else { 50_000 });
    }
    VK_TIMEOUT
}

/// Returns `(rebuilt_virt, tell_game_ood)` for live hot-dock (`1080p <-> 4K`) transitions.
/// Must be called OUTSIDE `kanso_shims_tls_enter()` with no locks held.
unsafe fn maybe_hot_dock_rebuild_pass(dev: VkDevice, cur_sw_w: u32, cur_sw_h: u32, force: bool) -> (bool, bool) {
    let g = kanso_shims_tls_enter();
    let mode_changed = crate::shims::pump_applet_messages_locked();
    let (phys, cfg, fp16) = {
        let vk = OVK_VK.lock();
        (vk.phys, vk.cfg, vk.fp16_enabled)
    };
    let (is_virt, surface, old_real_swap, saved_ci, gw, gh) = {
        let pp = PP.lock();
        (pp.virtual_mode, pp.surface, pp.real_swap, pp.real_ci, pp.game_w, pp.game_h)
    };
    if phys.is_null() || dev.is_null() || surface == VK_NULL_HANDLE || old_real_swap == VK_NULL_HANDLE {
        kanso_shims_tls_exit(g);
        return (false, false);
    }
    let mut caps = VkSurfaceCapabilitiesKHR::default();
    if vkGetPhysicalDeviceSurfaceCapabilitiesKHR(phys, surface, &mut caps) != VK_SUCCESS {
        kanso_shims_tls_exit(g);
        return (false, false);
    }
    let sc = SurfaceCaps {
        min_image_count: caps.minImageCount,
        max_image_count: caps.maxImageCount,
        current_extent: Extent2D { width: caps.currentExtent.width, height: caps.currentExtent.height },
        min_image_extent: Extent2D { width: caps.minImageExtent.width, height: caps.minImageExtent.height },
        max_image_extent: Extent2D { width: caps.maxImageExtent.width, height: caps.maxImageExtent.height },
        supported_transforms: caps.supportedTransforms,
        current_transform: caps.currentTransform,
        supported_composite_alpha: caps.supportedCompositeAlpha,
    };
    let fallback_ci = saved_ci;
    let req_min_images = fallback_ci.as_ref().map(|c| c.minImageCount).unwrap_or(caps.minImageCount);
    let req_alpha = fallback_ci.as_ref().map(|c| c.compositeAlpha).unwrap_or(caps.supportedCompositeAlpha);
    let req_xform = fallback_ci.as_ref().map(|c| c.preTransform).unwrap_or(caps.currentTransform);
    let clamped = clamp_swapchain_create(
        &sc,
        &SwapchainClampInput {
            req_extent: Extent2D { width: gw.max(1), height: gh.max(1) },
            req_min_images,
            req_composite_alpha: req_alpha,
            req_pre_transform: req_xform,
        },
    );
    let new_ext = VkExtent2D { width: clamped.extent.width, height: clamped.extent.height };
    let dim_changed =
        new_ext.width > 0 && new_ext.height > 0 && (new_ext.width != cur_sw_w || new_ext.height != cur_sw_h);
    if !dim_changed && !force {
        kanso_shims_tls_exit(g);
        return (false, false);
    }
    if !is_virt {
        log_rust_locked(format_args!(
            "[vk-pass] hot-dock detected ({}x{} -> {}x{}), requesting game swapchain recreate",
            cur_sw_w, cur_sw_h, new_ext.width, new_ext.height
        ));
        kanso_shims_tls_exit(g);
        return (false, true);
    }
    let Some(mut lci) = saved_ci else {
        kanso_shims_tls_exit(g);
        return (false, false);
    };
    let _ = vkDeviceWaitIdle(dev);
    upscale_shutdown_locked();
    lci.imageExtent = new_ext;
    lci.minImageCount = clamped.min_images;
    lci.compositeAlpha = clamped.composite_alpha;
    lci.preTransform = clamped.pre_transform;
    lci.oldSwapchain = old_real_swap;
    lci.pNext = null();
    lci.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE;
    lci.queueFamilyIndexCount = 0;
    lci.pQueueFamilyIndices = null();

    let mut new_real = VK_NULL_HANDLE;
    let rc = vkCreateSwapchainKHR(dev, &lci, null(), &mut new_real);
    if rc != VK_SUCCESS {
        log_rust_locked(format_args!("[vk-pass] hot-dock vkCreateSwapchainKHR failed rc={rc}"));
        if gw != cur_sw_w || gh != cur_sw_h {
            upscale_init_locked();
        }
        kanso_shims_tls_exit(g);
        return (false, false);
    }
    vkDestroySwapchainKHR(dev, old_real_swap, null());
    let mut imgs = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
    let mut n_imgs = OVK_MAX_SW_IMAGES as u32;
    let _ = vkGetSwapchainImagesKHR(dev, new_real, &mut n_imgs, imgs.as_mut_ptr());
    let n_imgs = n_imgs.min(OVK_MAX_SW_IMAGES as u32);
    {
        let mut vk = OVK_VK.lock();
        vk.swapchain = new_real;
        vk.sw_w = new_ext.width;
        vk.sw_h = new_ext.height;
        vk.sw_img_cnt = n_imgs;
        vk.sw_imgs = imgs;
    }
    let need_upscale = gw != new_ext.width || gh != new_ext.height;
    if need_upscale {
        upscale_init_locked();
    }
    let up_mode =
        if need_upscale { pass_select_upscaler(&cfg, crate::ovk_vk::tensor::tensor_ready(), fp16) as u32 } else { 0 };
    lci.oldSwapchain = VK_NULL_HANDLE;
    {
        let mut pp = PP.lock();
        if old_real_swap == pp.swap {
            pp.swap_destroyed = true;
        }
        pp.real_swap = new_real;
        pp.real_ci = Some(lci);
        pp.active_up_mode = up_mode;
        pp.virt_slot = [-1; OVK_MAX_SW_IMAGES];
    }
    log_rust_locked(format_args!(
        "[vk-pass] hot-dock swapchain rebuilt: {}x{} -> {}x{} (game={}x{} up_mode={} console_op={} mode_changed={})",
        cur_sw_w,
        cur_sw_h,
        new_ext.width,
        new_ext.height,
        gw,
        gh,
        up_mode,
        crate::shims::cached_console_op_mode(),
        mode_changed as u8
    ));
    kanso_shims_tls_exit(g);
    toast_push(&format!("{}x{} -> {}x{}", gw, gh, new_ext.width, new_ext.height), 0, 210);
    (true, false)
}

pub(crate) unsafe extern "C" fn pass_queue_present(q: VkQueue, pi: *const VkPresentInfoKHR) -> VkResult {
    let cnt = PASS_PRES_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if cnt == 1 {
        BOOT_DONE.store(true, Ordering::Release);
        log_rust(format_args!("[vk-pass] present #1 enter"));
        let (loaded, is_virt, gw, gh) = {
            let pp = PP.lock();
            (pp.pcache_loaded_bytes, pp.virtual_mode, pp.game_w, pp.game_h)
        };
        if loaded > 0 {
            toast_push(&format!("Pipeline cache loaded ({} KB)", (loaded + 512) / 1024), 1, 180);
        }
        if is_virt {
            let (sw_w, sw_h) = {
                let vk = OVK_VK.lock();
                (vk.sw_w, vk.sw_h)
            };
            toast_push(&format!("{}x{} -> {}x{}", gw, gh, sw_w, sw_h), 0, 210);
        }
    }

    let pt0 = arm_get_system_tick();
    PROF_IN_VK.store(3, Ordering::Relaxed);
    let mut rc = VK_SUCCESS;
    let mut handled = false;

    let (dev, sw_w, sw_h, sw_cnt, sw_imgs, show_perf, show_log) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.sw_w, vk.sw_h, vk.sw_img_cnt, vk.sw_imgs, vk.settings.show_perf_hud, vk.settings.show_debug_log)
    };
    let (sync_ready, pswap, real_swap, is_virt, gw, gh, vcnt, vimgs, vviews, up_mode, slot, pcmd, pfence, sacq, sdone) = {
        let mut pp = PP.lock();
        let sl = (pp.sub_slot as usize) % OVK_FIF;
        pp.sub_slot = pp.sub_slot.wrapping_add(1);
        let rswap = if pp.real_swap != VK_NULL_HANDLE { pp.real_swap } else { pp.swap };
        (
            pp.sync_ready,
            pp.swap,
            rswap,
            pp.virtual_mode,
            pp.game_w,
            pp.game_h,
            pp.virt_count,
            pp.virt_imgs,
            pp.virt_views,
            pp.active_up_mode,
            sl,
            pp.cmds[sl],
            pp.fences[sl],
            pp.sem_acq[sl],
            pp.sem_done[sl],
        )
    };

    let mut acq_suboptimal = false;
    let mut acq_ood = false;
    if sync_ready
        && !pi.is_null()
        && (*pi).swapchainCount >= 1
        && *(*pi).pSwapchains == pswap
        && !dev.is_null()
        && (is_virt || show_perf || show_log || cnt <= 240)
    {
        let fence_ready = wait_pass_fence_unlocked(dev, pfence);
        if fence_ready {
            let virt_idx = *(*pi).pImageIndices;
            let mut real_idx = virt_idx;
            let mut acq_ok = !is_virt;
            if is_virt {
                for tries in 0..20_000u32 {
                    let g = kanso_shims_tls_enter();
                    let arc = vkAcquireNextImageKHR(dev, real_swap, 0, sacq, VK_NULL_HANDLE, &mut real_idx);
                    kanso_shims_tls_exit(g);
                    if arc == VK_SUCCESS || arc == VK_SUBOPTIMAL_KHR {
                        acq_ok = true;
                        acq_suboptimal = arc == VK_SUBOPTIMAL_KHR;
                        break;
                    }
                    if arc != VK_TIMEOUT && arc != VK_NOT_READY {
                        if arc == VK_ERROR_DEVICE_LOST {
                            DEVICE_LOST.store(true, Ordering::Release);
                        } else if arc == VK_ERROR_OUT_OF_DATE_KHR {
                            acq_ood = true;
                        }
                        break;
                    }
                    svcSleepThread(if tries < 16 { 0 } else { 50_000 });
                }
            }
            let g = kanso_shims_tls_enter();
            if acq_ok && real_idx < sw_cnt {
                vkResetFences(dev, 1, &pfence);
                vkResetCommandBuffer(pcmd, 0);
                let bi = VkCommandBufferBeginInfo {
                    sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                    pNext: null(),
                    flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                    pInheritanceInfo: null(),
                };
                vkBeginCommandBuffer(pcmd, &bi);
                let real_img = sw_imgs[real_idx as usize];
                let mut cur_lay = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;
                let game_fmt = PP.lock().game_fmt;
                let cap = crate::ovk_vk::pass_capture::begin_locked(cnt, is_virt && virt_idx < vcnt, gw, gh, game_fmt);
                if is_virt && virt_idx < vcnt {
                    let virt_img = vimgs[virt_idx as usize];
                    if let Some(c) = &cap {
                        crate::ovk_vk::pass_capture::record(pcmd, virt_img, gw, gh, c);
                    }
                    let mut up_ok = false;
                    if up_mode > 0 {
                        cmd_barrier_image(
                            pcmd,
                            virt_img,
                            VK_IMAGE_ASPECT_COLOR_BIT,
                            1,
                            1,
                            VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
                            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
                        );
                        let um = match up_mode {
                            1 => kanso_vk::upscale::UpscaleMode::Fsr1,
                            2 => kanso_vk::upscale::UpscaleMode::PixelSharp,
                            3 => kanso_vk::upscale::UpscaleMode::Tensor3D,
                            4 => kanso_vk::upscale::UpscaleMode::Tensor2D,
                            _ => kanso_vk::upscale::UpscaleMode::Off,
                        };
                        up_ok = upscale_record_locked(
                            pcmd,
                            slot,
                            real_idx as usize,
                            vviews[virt_idx as usize],
                            gw as i32,
                            gh as i32,
                            0,
                            0,
                            gw as i32,
                            gh as i32,
                            um,
                        );
                        if up_ok {
                            cur_lay = crate::vk_ffi::VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
                        }
                    }
                    if !up_ok {
                        cmd_barrier_image(
                            pcmd,
                            virt_img,
                            VK_IMAGE_ASPECT_COLOR_BIT,
                            1,
                            1,
                            if up_mode > 0 {
                                VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
                            } else {
                                VK_IMAGE_LAYOUT_PRESENT_SRC_KHR
                            },
                            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                        );
                        cmd_barrier_image(
                            pcmd,
                            real_img,
                            VK_IMAGE_ASPECT_COLOR_BIT,
                            1,
                            1,
                            VK_IMAGE_LAYOUT_UNDEFINED,
                            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                        );
                        cur_lay = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
                        let bl = VkImageBlit {
                            srcSubresource: VkImageSubresourceLayers {
                                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                                mipLevel: 0,
                                baseArrayLayer: 0,
                                layerCount: 1,
                            },
                            srcOffsets: [
                                VkOffset3D { x: 0, y: 0, z: 0 },
                                VkOffset3D { x: gw as i32, y: gh as i32, z: 1 },
                            ],
                            dstSubresource: VkImageSubresourceLayers {
                                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                                mipLevel: 0,
                                baseArrayLayer: 0,
                                layerCount: 1,
                            },
                            dstOffsets: [
                                VkOffset3D { x: 0, y: 0, z: 0 },
                                VkOffset3D { x: sw_w as i32, y: sw_h as i32, z: 1 },
                            ],
                        };
                        vkCmdBlitImage(
                            pcmd,
                            virt_img,
                            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                            real_img,
                            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                            1,
                            &bl,
                            VK_FILTER_LINEAR,
                        );
                        cmd_barrier_image(
                            pcmd,
                            virt_img,
                            VK_IMAGE_ASPECT_COLOR_BIT,
                            1,
                            1,
                            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                            VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
                        );
                    } else {
                        cmd_barrier_image(
                            pcmd,
                            virt_img,
                            VK_IMAGE_ASPECT_COLOR_BIT,
                            1,
                            1,
                            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
                            VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
                        );
                    }
                }
                render_overlays_before_present(pcmd, real_img, sw_w, sw_h, &mut cur_lay, show_perf, show_log);
                cmd_barrier_image(
                    pcmd,
                    real_img,
                    VK_IMAGE_ASPECT_COLOR_BIT,
                    1,
                    1,
                    cur_lay,
                    VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
                );
                vkEndCommandBuffer(pcmd);

                let mut waits = [VK_NULL_HANDLE; 9];
                let mut stages = [0u32; 9];
                let mut wc = 0usize;
                for i in 0..((*pi).waitSemaphoreCount as usize).min(8) {
                    waits[wc] = *(*pi).pWaitSemaphores.add(i);
                    stages[wc] = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
                    wc += 1;
                }
                if is_virt {
                    waits[wc] = sacq;
                    stages[wc] = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_TRANSFER_BIT;
                    wc += 1;
                }
                let si = VkSubmitInfo {
                    sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                    pNext: null(),
                    waitSemaphoreCount: wc as u32,
                    pWaitSemaphores: if wc > 0 { waits.as_ptr() } else { null() },
                    pWaitDstStageMask: if wc > 0 { stages.as_ptr() } else { null() },
                    commandBufferCount: 1,
                    pCommandBuffers: &pcmd,
                    signalSemaphoreCount: 1,
                    pSignalSemaphores: &sdone,
                };
                if vkQueueSubmit(q, 1, &si, pfence) == VK_SUCCESS {
                    if is_virt && (virt_idx as usize) < OVK_MAX_SW_IMAGES {
                        PP.lock().virt_slot[virt_idx as usize] = slot as i8;
                    }
                    let rpi = VkPresentInfoKHR {
                        sType: VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
                        pNext: null(),
                        waitSemaphoreCount: 1,
                        pWaitSemaphores: &sdone,
                        swapchainCount: 1,
                        pSwapchains: &real_swap,
                        pImageIndices: &real_idx,
                        pResults: null_mut(),
                    };
                    rc = vkQueuePresentKHR(q, &rpi);
                    handled = true;
                    if let Some(c) = &cap {
                        crate::ovk_vk::pass_capture::finish_locked(dev, pfence, c, gw, gh, cnt);
                    }
                }
            }
            kanso_shims_tls_exit(g);
        }
    }

    if !handled {
        if DEVICE_LOST.load(Ordering::Acquire) {
            rc = VK_ERROR_DEVICE_LOST;
        } else if is_virt && acq_ood {
            rc = VK_ERROR_OUT_OF_DATE_KHR;
        } else if !pi.is_null() {
            let g = kanso_shims_tls_enter();
            rc = vkQueuePresentKHR(q, pi);
            kanso_shims_tls_exit(g);
        }
    }

    PROF_IN_VK.store(0, Ordering::Relaxed);
    let now = arm_get_system_tick();
    let present_ticks = now.saturating_sub(pt0);
    PROF_VK_PRES_TICKS.fetch_add(present_ticks, Ordering::Relaxed);
    let freq = arm_get_system_tick_freq();
    if freq > 0 {
        let mut hud_vals = None;
        let perf = {
            let mut pp = PP.lock();
            if !show_perf || pp.hud_h0 == 0 {
                pp.hud_h0 = now;
                pp.hf = 0;
            } else {
                pp.hf += 1;
                if now.saturating_sub(pp.hud_h0) >= freq / 2 {
                    let hsec = (now - pp.hud_h0) as f64 / (freq as f64);
                    let hfps = if hsec > 0.0 { (pp.hf as f64) / hsec } else { 0.0 };
                    let dt = if hfps > 0.0 { 1000.0 / hfps } else { 0.0 };
                    hud_vals = Some((hfps, dt));
                    pp.hud_h0 = now;
                    pp.hf = 0;
                }
            }
            pp.record_present(now, freq, present_ticks)
        };
        if let Some((hfps, dt)) = hud_vals {
            hud_update(hfps, dt, gw as i32, gh as i32, sw_w, sw_h);
        }
        if let Some(p) = perf {
            log_rust(format_args!(
                "[vk-pass] perf: fps={:.1} frames={} dt_max={:.1}ms pres={:.2}ms total={}",
                p.fps, p.frames, p.max_ms, p.present_ms, cnt
            ));
        }
    }

    trace_on_present(cnt);
    maybe_save_pipeline_cache(cnt);

    let need_hot_check = acq_ood || acq_suboptimal || rc == VK_ERROR_OUT_OF_DATE_KHR || rc == VK_SUBOPTIMAL_KHR;
    if need_hot_check || (cnt % 15 == 0) {
        let (rebuilt_virt, tell_game_ood) = maybe_hot_dock_rebuild_pass(dev, sw_w, sw_h, need_hot_check);
        if rebuilt_virt && (rc == VK_SUBOPTIMAL_KHR || rc == VK_ERROR_OUT_OF_DATE_KHR) {
            rc = VK_SUCCESS;
        }
        if tell_game_ood {
            rc = VK_ERROR_OUT_OF_DATE_KHR;
        }
    }
    if cnt % 30 == 0 {
        crate::shims::hid_applet::poll_controller_mode();
    }
    rc
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    std::thread_local! {
        static MOCK_POLL_RC: Cell<VkResult> = const { Cell::new(VK_TIMEOUT) };
        static MOCK_BLOCK_RC: Cell<VkResult> = const { Cell::new(VK_SUCCESS) };
        static MOCK_IDLE_RC: Cell<VkResult> = const { Cell::new(VK_SUCCESS) };
        static MOCK_STATUS_RC: Cell<VkResult> = const { Cell::new(VK_NOT_READY) };
        static MOCK_WAIT_CALLS: Cell<u32> = const { Cell::new(0) };
        static MOCK_IDLE_CALLS: Cell<u32> = const { Cell::new(0) };
    }

    unsafe fn mock_wait(_: VkDevice, _: u32, _: *const VkFence, _: VkBool32, timeout: u64) -> VkResult {
        MOCK_WAIT_CALLS.with(|c| c.set(c.get() + 1));
        if timeout == 0 {
            MOCK_POLL_RC.with(|c| c.get())
        } else {
            MOCK_BLOCK_RC.with(|c| c.get())
        }
    }
    unsafe fn mock_idle(_: VkDevice) -> VkResult {
        MOCK_IDLE_CALLS.with(|c| c.set(c.get() + 1));
        MOCK_IDLE_RC.with(|c| c.get())
    }
    unsafe fn mock_status(_: VkDevice, _: VkFence) -> VkResult {
        MOCK_STATUS_RC.with(|c| c.get())
    }
    unsafe fn mock_sleep(_: i64) {}

    fn reset_fence_mocks(poll: VkResult, block: VkResult, idle: VkResult, status: VkResult) {
        MOCK_POLL_RC.with(|c| c.set(poll));
        MOCK_BLOCK_RC.with(|c| c.set(block));
        MOCK_IDLE_RC.with(|c| c.set(idle));
        MOCK_STATUS_RC.with(|c| c.set(status));
        MOCK_WAIT_CALLS.with(|c| c.set(0));
        MOCK_IDLE_CALLS.with(|c| c.set(0));
        DEVICE_LOST.store(false, Ordering::Release);
    }

    #[test]
    fn passthrough_timing_keeps_stalls_in_one_window_and_excludes_initialization() {
        let mut pp = PassPresState::new();
        assert_eq!(pp.record_present(1000, 1000, 900), None);
        assert_eq!(pp.record_present(1020, 1000, 2), None);
        assert_eq!(
            pp.record_present(6000, 1000, 4),
            Some(PassPerf { frames: 2, fps: 0.4, max_ms: 4980.0, present_ms: 3.0 })
        );
        for i in 1..250 {
            assert_eq!(pp.record_present(6000 + i * 20, 1000, 1), None);
        }
        assert_eq!(
            pp.record_present(11000, 1000, 1),
            Some(PassPerf { frames: 250, fps: 50.0, max_ms: 20.0, present_ms: 1.0 })
        );
    }

    #[test]
    fn pass_queue_present_frame1_and_first_acquire_obey_lock_rank() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            {
                let mut pp = PP.lock();
                pp.virtual_mode = true;
                pp.pcache_loaded_bytes = 2048;
                pp.game_w = 1280;
                pp.game_h = 720;
                pp.sync_ready = false;
                pp.virt_count = 1;
                pp.virt_cursor = 0;
                pp.virt_slot = [-1; OVK_MAX_SW_IMAGES];
                pp.swap = 0x1234;
                pp.queue = null_mut();
            }
            {
                let mut vk = OVK_VK.lock();
                vk.dev = null_mut();
                vk.sw_w = 1920;
                vk.sw_h = 1080;
            }

            FIRST_ACQ_LOGGED.store(false, Ordering::Relaxed);
            let mut acq_idx = u32::MAX;
            let rc_acq = pass_acquire_next_image(null_mut(), 0x1234, 0, VK_NULL_HANDLE, VK_NULL_HANDLE, &mut acq_idx);
            assert_eq!(rc_acq, VK_SUCCESS);
            assert_eq!(acq_idx, 0);

            PASS_PRES_COUNT.store(0, Ordering::Relaxed);
            let before = crate::ovk_vk::total_presents();
            let rc_pres = pass_queue_present(null_mut(), null());
            assert_eq!(rc_pres, VK_SUCCESS);
            assert_eq!(crate::ovk_vk::total_presents(), before + 1);
        }
    }

    #[test]
    fn wait_pass_fence_timeout_uses_blocking_wait_and_blocks_reset_on_not_ready_or_device_lost() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // 1. Poll cap hit with VK_TIMEOUT -> blocking vkWaitForFences succeeds.
            reset_fence_mocks(VK_TIMEOUT, VK_SUCCESS, VK_SUCCESS, VK_NOT_READY);
            assert!(wait_pass_fence_with_ops(null_mut(), 1, 3, mock_wait, mock_idle, mock_status, mock_sleep));
            assert_eq!(MOCK_WAIT_CALLS.with(|c| c.get()), 4);
            assert_eq!(MOCK_IDLE_CALLS.with(|c| c.get()), 0);

            // 2. Blocking wait times out -> vkDeviceWaitIdle + vkGetFenceStatus recovers VK_SUCCESS.
            reset_fence_mocks(VK_TIMEOUT, VK_TIMEOUT, VK_SUCCESS, VK_SUCCESS);
            assert!(wait_pass_fence_with_ops(null_mut(), 1, 3, mock_wait, mock_idle, mock_status, mock_sleep));
            assert_eq!(MOCK_IDLE_CALLS.with(|c| c.get()), 1);

            // 3. Still VK_NOT_READY after idle -> returns false so caller NEVER calls vkResetFences/vkResetCommandBuffer.
            reset_fence_mocks(VK_TIMEOUT, VK_TIMEOUT, VK_SUCCESS, VK_NOT_READY);
            assert!(!wait_pass_fence_with_ops(null_mut(), 1, 3, mock_wait, mock_idle, mock_status, mock_sleep));
            assert!(!DEVICE_LOST.load(Ordering::Acquire));

            // 4. VK_ERROR_DEVICE_LOST sets DEVICE_LOST and returns false.
            reset_fence_mocks(VK_TIMEOUT, VK_ERROR_DEVICE_LOST, VK_SUCCESS, VK_SUCCESS);
            assert!(!wait_pass_fence_with_ops(null_mut(), 1, 3, mock_wait, mock_idle, mock_status, mock_sleep));
            assert!(DEVICE_LOST.load(Ordering::Acquire));
            DEVICE_LOST.store(false, Ordering::Release);
        }
    }
}
