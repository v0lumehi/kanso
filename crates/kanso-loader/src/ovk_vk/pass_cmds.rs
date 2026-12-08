#![allow(dead_code, non_snake_case)]

use core::ffi::{c_char, c_void};
use core::ptr::null;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use kanso_vk::pass::{
    augment_surface_formats, patch_reported_surface_caps, pick_nonchunked_type, pick_swap_format,
    Extent2D, MemoryTypeInfo, SurfaceCaps, SurfaceFormat, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
};

use crate::ffi_switch::{arm_get_system_tick, heapGetFreeSize, heapGetTotalSize};
use crate::ovk_vk::trace::{
    trace_alloc_mem, trace_bind_buf, trace_cmd_barrier, trace_cmd_bind_ds, trace_cmd_bind_ib,
    trace_cmd_bind_pipe, trace_cmd_bind_vb, trace_cmd_draw, trace_cmd_draw_indexed,
    trace_cmd_push_const, trace_copy_ds, trace_create_buf, trace_create_shader, trace_create_tpl,
    trace_destroy_buf, trace_flush_mem, trace_free_mem, trace_map_mem, trace_unmap_mem,
    trace_update_ds, trace_update_ds_tpl,
};
use crate::prof::{SpinLock, PROF_IN_VK, PROF_VK_SUB_TICKS};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_locked};
use crate::svc::kanso_call_on_big_stack;
use crate::vk_ffi::{
    vkAllocateCommandBuffers, vkAllocateDescriptorSets, vkAllocateMemory, vkBeginCommandBuffer,
    vkBindBufferMemory, vkBindBufferMemory2, vkBindImageMemory, vkBindImageMemory2,
    vkCmdBeginQuery, vkCmdBeginRenderPass, vkCmdBindDescriptorSets, vkCmdBindIndexBuffer,
    vkCmdBindPipeline, vkCmdBindVertexBuffers, vkCmdBlitImage, vkCmdClearAttachments,
    vkCmdClearColorImage, vkCmdClearDepthStencilImage, vkCmdCopyBuffer, vkCmdCopyBufferToImage,
    vkCmdCopyImage, vkCmdCopyImageToBuffer, vkCmdDispatch, vkCmdDraw, vkCmdDrawIndexed,
    vkCmdEndQuery, vkCmdEndRenderPass, vkCmdPipelineBarrier, vkCmdPushConstants,
    vkCmdResetQueryPool, vkCmdSetBlendConstants, vkCmdSetDepthBias, vkCmdSetLineWidth,
    vkCmdSetScissor, vkCmdSetStencilReference, vkCmdSetViewport, vkCmdWriteTimestamp,
    vkCreateBuffer, vkCreateBufferView, vkCreateCommandPool, vkCreateDescriptorPool,
    vkCreateDescriptorSetLayout, vkCreateDescriptorUpdateTemplate, vkCreateFence,
    vkCreateFramebuffer, vkCreateImage, vkCreateImageView, vkCreatePipelineCache,
    vkCreatePipelineLayout, vkCreateQueryPool, vkCreateRenderPass, vkCreateSampler,
    vkCreateSemaphore, vkCreateShaderModule, vkDestroyBuffer, vkDestroyBufferView,
    vkDestroyCommandPool, vkDestroyDescriptorPool, vkDestroyDescriptorSetLayout,
    vkDestroyDescriptorUpdateTemplate, vkDestroyFence, vkDestroyFramebuffer, vkDestroyImage,
    vkDestroyImageView, vkDestroyPipeline, vkDestroyPipelineCache, vkDestroyPipelineLayout,
    vkDestroyQueryPool, vkDestroyRenderPass, vkDestroySampler, vkDestroySemaphore,
    vkDestroyShaderModule, vkDestroySurfaceKHR, vkDeviceWaitIdle, vkEndCommandBuffer,
    vkEnumerateDeviceExtensionProperties, vkEnumerateDeviceLayerProperties,
    vkEnumerateInstanceExtensionProperties, vkEnumerateInstanceLayerProperties,
    vkEnumeratePhysicalDeviceGroups, vkEnumeratePhysicalDevices, vkFlushMappedMemoryRanges,
    vkFreeCommandBuffers, vkFreeDescriptorSets, vkFreeMemory, vkGetBufferMemoryRequirements,
    vkGetBufferMemoryRequirements2, vkGetDeviceQueue, vkGetFenceStatus,
    vkGetImageMemoryRequirements, vkGetImageMemoryRequirements2,
    vkGetImageSparseMemoryRequirements, vkGetImageSubresourceLayout, vkGetPhysicalDeviceFeatures,
    vkGetPhysicalDeviceFeatures2, vkGetPhysicalDeviceFormatProperties,
    vkGetPhysicalDeviceImageFormatProperties, vkGetPhysicalDeviceMemoryProperties,
    vkGetPhysicalDeviceMemoryProperties2, vkGetPhysicalDeviceProperties,
    vkGetPhysicalDeviceProperties2, vkGetPhysicalDeviceQueueFamilyProperties,
    vkGetPhysicalDeviceSurfaceCapabilitiesKHR, vkGetPhysicalDeviceSurfaceFormatsKHR,
    vkGetPhysicalDeviceSurfacePresentModesKHR, vkGetPhysicalDeviceSurfaceSupportKHR,
    vkGetPipelineCacheData, vkGetQueryPoolResults, vkInvalidateMappedMemoryRanges, vkMapMemory,
    vkMergePipelineCaches, vkQueueBindSparse, vkQueueSubmit, vkQueueWaitIdle, vkResetCommandBuffer,
    vkResetCommandPool, vkResetDescriptorPool, vkResetFences, vkUnmapMemory,
    vkUpdateDescriptorSetWithTemplate, vkUpdateDescriptorSets, vk_make_api_version,
    VkAllocationCallbacks, VkBool32, VkBuffer, VkBufferCopy, VkBufferCreateInfo, VkBufferImageCopy,
    VkClearAttachment, VkClearColorValue, VkClearDepthStencilValue, VkClearRect, VkCommandBuffer,
    VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkCommandBufferResetFlags,
    VkCommandPool, VkCommandPoolCreateInfo, VkDescriptorPool, VkDescriptorPoolCreateInfo,
    VkDescriptorPoolResetFlags, VkDescriptorSet, VkDescriptorSetAllocateInfo,
    VkDescriptorSetLayout, VkDescriptorSetLayoutCreateInfo, VkDevice, VkDeviceMemory, VkDeviceSize,
    VkExtensionProperties, VkFence, VkFenceCreateInfo, VkFilter, VkFormat, VkFormatProperties,
    VkFramebuffer, VkFramebufferCreateInfo, VkImage, VkImageBlit, VkImageCopy, VkImageCreateInfo,
    VkImageLayout, VkImageMemoryBarrier, VkImageSubresourceRange, VkImageView,
    VkImageViewCreateInfo, VkInstance, VkMappedMemoryRange, VkMemoryAllocateInfo, VkMemoryBarrier,
    VkMemoryMapFlags, VkMemoryRequirements, VkPhysicalDevice, VkPhysicalDeviceFeatures,
    VkPhysicalDeviceFeatures2, VkPhysicalDeviceMemoryProperties, VkPhysicalDeviceProperties,
    VkPipeline, VkPipelineBindPoint, VkPipelineCache, VkPipelineCacheCreateInfo, VkPipelineLayout,
    VkPipelineLayoutCreateInfo, VkPipelineStageFlags, VkPresentModeKHR, VkQueryPool,
    VkQueryPoolCreateInfo, VkQueryResultFlags, VkQueue, VkQueueFamilyProperties, VkRect2D,
    VkRenderPass, VkRenderPassBeginInfo, VkRenderPassCreateInfo, VkResult, VkSampler,
    VkSamplerCreateInfo, VkSemaphore, VkSemaphoreCreateInfo, VkShaderModule,
    VkShaderModuleCreateInfo, VkSubmitInfo, VkSurfaceCapabilitiesKHR, VkSurfaceFormatKHR,
    VkSurfaceKHR, VkViewport, VkWriteDescriptorSet, VK_ERROR_INITIALIZATION_FAILED,
    VK_ERROR_OUT_OF_DEVICE_MEMORY, VK_INCOMPLETE, VK_MAX_MEMORY_TYPES, VK_SUCCESS,
};

static ST_FLUSH: AtomicU32 = AtomicU32::new(0);
static ST_INVAL: AtomicU32 = AtomicU32::new(0);
static ST_BAR: AtomicU32 = AtomicU32::new(0);
static ST_DYN_DS: AtomicU32 = AtomicU32::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static MEM_PROPS: SpinLock<Option<VkPhysicalDeviceMemoryProperties>> =
    SpinLock::new_ranked(None, "MEM_PROPS", 35);
static LOGGED_MP: AtomicU32 = AtomicU32::new(0);
/// Lines that [`surface_step`] wrote.
static SURFACE_STEPS: AtomicU32 = AtomicU32::new(0);

/// Writes one line for a step of the game's swapchain set-up (the surface queries and the swapchain call), for
/// the first 32 steps. A game that ends in this part then leaves the last call that it made in the log.
/// `locked` says that the caller holds the shim lock.
pub(crate) fn surface_step(locked: bool, args: core::fmt::Arguments<'_>) {
    if SURFACE_STEPS.fetch_add(1, Ordering::Relaxed) < 32 {
        if locked {
            log_rust_locked(args);
        } else {
            log_rust(args);
        }
    }
}

static LOGGED_CAPS: AtomicU32 = AtomicU32::new(0);
static LOGGED_FMTS: AtomicU32 = AtomicU32::new(0);
static LOGGED_PMS: AtomicU32 = AtomicU32::new(0);
static ALLOC_ERRS: AtomicU32 = AtomicU32::new(0);
static PCACHE_CALLS: AtomicU32 = AtomicU32::new(0);

pub fn get_stats() -> (u32, u32, u32, u32) {
    (
        ST_FLUSH.load(Ordering::Relaxed),
        ST_INVAL.load(Ordering::Relaxed),
        ST_BAR.load(Ordering::Relaxed),
        ST_DYN_DS.load(Ordering::Relaxed),
    )
}

pub(crate) unsafe fn set_mem_props_locked(mp: &VkPhysicalDeviceMemoryProperties) {
    *MEM_PROPS.lock() = Some(*mp);
    if LOGGED_MP.swap(1, Ordering::Relaxed) == 0 {
        for (i, mt) in mp.memoryTypes[..(mp.memoryTypeCount as usize).min(VK_MAX_MEMORY_TYPES)]
            .iter()
            .enumerate()
        {
            log_rust_locked(format_args!(
                "[vk-pass] memType[{}]: heap={} flags=0x{:x}",
                i, mt.heapIndex, mt.propertyFlags
            ));
        }
    }
}

pub(crate) unsafe fn pick_swap_format_locked(
    phys: VkPhysicalDevice,
    surf: VkSurfaceKHR,
    req: VkFormat,
) -> VkFormat {
    let mut real_n = 16u32;
    let mut real_fmts = [VkSurfaceFormatKHR::default(); 16];
    let r = vkGetPhysicalDeviceSurfaceFormatsKHR(phys, surf, &mut real_n, real_fmts.as_mut_ptr());
    if (r != VK_SUCCESS && r != VK_INCOMPLETE) || real_n == 0 {
        return req;
    }
    let slice: alloc::vec::Vec<SurfaceFormat> = real_fmts[..real_n as usize]
        .iter()
        .map(|f| SurfaceFormat {
            format: f.format,
            color_space: f.colorSpace,
        })
        .collect();
    pick_swap_format(&slice, req)
}

unsafe extern "C" fn pass_vkEnumerateInstanceVersion(ver: *mut u32) -> VkResult {
    if !ver.is_null() {
        *ver = vk_make_api_version(0, 1, 2, 0);
    }
    VK_SUCCESS
}

unsafe extern "C" fn pass_vkEnumerateInstanceExtensionProperties(
    ln: *const c_char,
    cnt: *mut u32,
    props: *mut VkExtensionProperties,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkEnumerateInstanceExtensionProperties(ln, cnt, props);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkEnumerateInstanceLayerProperties(
    cnt: *mut u32,
    props: *mut c_void,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkEnumerateInstanceLayerProperties(cnt, props);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkEnumeratePhysicalDevices(
    inst: VkInstance,
    cnt: *mut u32,
    devs: *mut VkPhysicalDevice,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkEnumeratePhysicalDevices(inst, cnt, devs);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkEnumeratePhysicalDeviceGroups(
    inst: VkInstance,
    cnt: *mut u32,
    props: *mut c_void,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkEnumeratePhysicalDeviceGroups(inst, cnt, props);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkEnumerateDeviceExtensionProperties(
    p: VkPhysicalDevice,
    ln: *const c_char,
    cnt: *mut u32,
    props: *mut VkExtensionProperties,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkEnumerateDeviceExtensionProperties(p, ln, cnt, props);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkEnumerateDeviceLayerProperties(
    p: VkPhysicalDevice,
    cnt: *mut u32,
    props: *mut c_void,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkEnumerateDeviceLayerProperties(p, cnt, props);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceFeatures(
    p: VkPhysicalDevice,
    f: *mut VkPhysicalDeviceFeatures,
) {
    let g = kanso_shims_tls_enter();
    vkGetPhysicalDeviceFeatures(p, f);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceFeatures2(
    p: VkPhysicalDevice,
    f: *mut VkPhysicalDeviceFeatures2,
) {
    let g = kanso_shims_tls_enter();
    vkGetPhysicalDeviceFeatures2(p, f);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceProperties(
    p: VkPhysicalDevice,
    pr: *mut VkPhysicalDeviceProperties,
) {
    let g = kanso_shims_tls_enter();
    vkGetPhysicalDeviceProperties(p, pr);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceProperties2(p: VkPhysicalDevice, pr: *mut c_void) {
    let g = kanso_shims_tls_enter();
    vkGetPhysicalDeviceProperties2(p, pr);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceMemoryProperties(
    p: VkPhysicalDevice,
    mp: *mut VkPhysicalDeviceMemoryProperties,
) {
    let g = kanso_shims_tls_enter();
    vkGetPhysicalDeviceMemoryProperties(p, mp);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceMemoryProperties2(
    p: VkPhysicalDevice,
    mp: *mut c_void,
) {
    let g = kanso_shims_tls_enter();
    vkGetPhysicalDeviceMemoryProperties2(p, mp);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceFormatProperties(
    p: VkPhysicalDevice,
    fmt: VkFormat,
    fp: *mut VkFormatProperties,
) {
    let g = kanso_shims_tls_enter();
    vkGetPhysicalDeviceFormatProperties(p, fmt, fp);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceQueueFamilyProperties(
    p: VkPhysicalDevice,
    cnt: *mut u32,
    qp: *mut VkQueueFamilyProperties,
) {
    let g = kanso_shims_tls_enter();
    vkGetPhysicalDeviceQueueFamilyProperties(p, cnt, qp);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceImageFormatProperties(
    p: VkPhysicalDevice,
    fmt: VkFormat,
    t: u32,
    til: u32,
    usg: u32,
    flg: u32,
    ifp: *mut c_void,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkGetPhysicalDeviceImageFormatProperties(p, fmt, t, til, usg, flg, ifp);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroySurfaceKHR(
    i: VkInstance,
    s: VkSurfaceKHR,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroySurfaceKHR(i, s, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceSurfaceSupportKHR(
    p: VkPhysicalDevice,
    qf: u32,
    s: VkSurfaceKHR,
    sup: *mut VkBool32,
) -> VkResult {
    surface_step(
        false,
        format_args!("[vk-pass] surfaceSupport: call qf={}", qf),
    );
    let g = kanso_shims_tls_enter();
    let r = vkGetPhysicalDeviceSurfaceSupportKHR(p, qf, s, sup);
    kanso_shims_tls_exit(g);
    surface_step(
        false,
        format_args!("[vk-pass] surfaceSupport: qf={} rc={}", qf, r),
    );
    r
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceSurfaceCapabilitiesKHR(
    p: VkPhysicalDevice,
    s: VkSurfaceKHR,
    c: *mut VkSurfaceCapabilitiesKHR,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkGetPhysicalDeviceSurfaceCapabilitiesKHR(p, s, c);
    if r == VK_SUCCESS && !c.is_null() {
        let raw = &mut *c;
        if LOGGED_CAPS.swap(1, Ordering::Relaxed) == 0 {
            log_rust_locked(format_args!(
                "[vk-pass] surfaceCaps raw: min={} max={} cur={}x{}",
                raw.minImageCount,
                raw.maxImageCount,
                raw.currentExtent.width,
                raw.currentExtent.height
            ));
        }
        let mut sc = SurfaceCaps {
            min_image_count: raw.minImageCount,
            max_image_count: raw.maxImageCount,
            current_extent: Extent2D {
                width: raw.currentExtent.width,
                height: raw.currentExtent.height,
            },
            min_image_extent: Extent2D {
                width: raw.minImageExtent.width,
                height: raw.minImageExtent.height,
            },
            max_image_extent: Extent2D {
                width: raw.maxImageExtent.width,
                height: raw.maxImageExtent.height,
            },
            supported_transforms: raw.supportedTransforms,
            current_transform: raw.currentTransform,
            supported_composite_alpha: raw.supportedCompositeAlpha,
        };
        patch_reported_surface_caps(&mut sc);
        if !crate::shims::is_switch2_mode() {
            kanso_vk::pass::report_switch1_surface_extent(
                &mut sc,
                crate::shims::cached_op_mode() == 1,
            );
            raw.currentExtent.width = sc.current_extent.width;
            raw.currentExtent.height = sc.current_extent.height;
            raw.minImageExtent.width = sc.min_image_extent.width;
            raw.minImageExtent.height = sc.min_image_extent.height;
            raw.maxImageExtent.width = sc.max_image_extent.width;
            raw.maxImageExtent.height = sc.max_image_extent.height;
        }
        raw.minImageCount = sc.min_image_count;
        raw.maxImageCount = sc.max_image_count;
        raw.supportedTransforms = sc.supported_transforms;
        raw.supportedCompositeAlpha = sc.supported_composite_alpha;
    }
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceSurfaceFormatsKHR(
    p: VkPhysicalDevice,
    s: VkSurfaceKHR,
    n: *mut u32,
    f: *mut VkSurfaceFormatKHR,
) -> VkResult {
    if n.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    surface_step(
        false,
        format_args!("[vk-pass] surfaceFmts: call n={} list={:p}", *n, f),
    );
    let g = kanso_shims_tls_enter();
    let mut real_n = 16u32;
    let mut real_fmts = [VkSurfaceFormatKHR::default(); 16];
    let r = vkGetPhysicalDeviceSurfaceFormatsKHR(p, s, &mut real_n, real_fmts.as_mut_ptr());
    kanso_shims_tls_exit(g);
    if r != VK_SUCCESS && r != VK_INCOMPLETE {
        return r;
    }
    if LOGGED_FMTS.swap(1, Ordering::Relaxed) == 0 {
        log_rust(format_args!("[vk-pass] surfaceFmts raw: n={}", real_n));
    }
    let raw: alloc::vec::Vec<SurfaceFormat> = real_fmts[..(real_n as usize).min(16)]
        .iter()
        .map(|sf| SurfaceFormat {
            format: sf.format,
            color_space: sf.colorSpace,
        })
        .collect();
    let aug = augment_surface_formats(&raw);
    if f.is_null() {
        *n = aug.len() as u32;
        surface_step(
            false,
            format_args!("[vk-pass] surfaceFmts: count={}", aug.len()),
        );
        return VK_SUCCESS;
    }
    let copy_n = (*n as usize).min(aug.len());
    for (i, fmt) in aug.iter().take(copy_n).enumerate() {
        *f.add(i) = VkSurfaceFormatKHR {
            format: fmt.format,
            colorSpace: fmt.color_space,
        };
    }
    let ret = if (*n as usize) < aug.len() {
        VK_INCOMPLETE
    } else {
        VK_SUCCESS
    };
    *n = copy_n as u32;
    surface_step(
        false,
        format_args!(
            "[vk-pass] surfaceFmts: gave {} of {} (first=0x{:x}) rc={}",
            copy_n,
            aug.len(),
            aug.first().map_or(0, |a| a.format as u32),
            ret
        ),
    );
    ret
}

unsafe extern "C" fn pass_vkGetPhysicalDeviceSurfacePresentModesKHR(
    p: VkPhysicalDevice,
    s: VkSurfaceKHR,
    n: *mut u32,
    pm: *mut VkPresentModeKHR,
) -> VkResult {
    surface_step(
        false,
        format_args!(
            "[vk-pass] surfacePMs: call n={} list={:p}",
            if n.is_null() { 0 } else { *n },
            pm
        ),
    );
    let g = kanso_shims_tls_enter();
    let r = vkGetPhysicalDeviceSurfacePresentModesKHR(p, s, n, pm);
    surface_step(
        true,
        format_args!(
            "[vk-pass] surfacePMs: n={} rc={}",
            if n.is_null() { 0 } else { *n },
            r
        ),
    );
    if (r == VK_SUCCESS || r == VK_INCOMPLETE)
        && !pm.is_null()
        && !n.is_null()
        && LOGGED_PMS.swap(1, Ordering::Relaxed) == 0
    {
        log_rust_locked(format_args!("[vk-pass] surfacePMs raw: n={}", *n));
    }
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkGetDeviceQueue(d: VkDevice, qf: u32, qi: u32, q: *mut VkQueue) {
    let g = kanso_shims_tls_enter();
    vkGetDeviceQueue(d, qf, qi, q);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkDeviceWaitIdle(d: VkDevice) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkDeviceWaitIdle(d);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkQueueWaitIdle(q: VkQueue) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkQueueWaitIdle(q);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkQueueSubmit(
    q: VkQueue,
    cnt: u32,
    si: *const VkSubmitInfo,
    f: VkFence,
) -> VkResult {
    PROF_IN_VK.store(2, Ordering::Relaxed);
    let pt0 = arm_get_system_tick();
    let g = kanso_shims_tls_enter();
    let r = vkQueueSubmit(q, cnt, si, f);
    kanso_shims_tls_exit(g);
    PROF_IN_VK.store(0, Ordering::Relaxed);
    PROF_VK_SUB_TICKS.fetch_add(arm_get_system_tick().saturating_sub(pt0), Ordering::Relaxed);
    r
}

unsafe extern "C" fn pass_vkQueueBindSparse(
    q: VkQueue,
    cnt: u32,
    bi: *const c_void,
    f: VkFence,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkQueueBindSparse(q, cnt, bi, f);
    kanso_shims_tls_exit(g);
    r
}

fn pick_wc_type(orig_mt: u32) -> u32 {
    let guard = MEM_PROPS.lock();
    let Some(ref mp) = *guard else {
        return orig_mt;
    };
    let n = (mp.memoryTypeCount as usize).min(VK_MAX_MEMORY_TYPES);
    let mut infos = [MemoryTypeInfo::default(); VK_MAX_MEMORY_TYPES];
    for i in 0..n {
        infos[i] = MemoryTypeInfo {
            property_flags: mp.memoryTypes[i].propertyFlags,
            heap_index: mp.memoryTypes[i].heapIndex,
        };
    }
    pick_nonchunked_type(&infos[..n], orig_mt)
}

unsafe extern "C" fn pass_vkAllocateMemory(
    d: VkDevice,
    ai: *const VkMemoryAllocateInfo,
    _a: *const VkAllocationCallbacks,
    out: *mut VkDeviceMemory,
) -> VkResult {
    let _ = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
    let g = kanso_shims_tls_enter();
    let orig_mt = if !ai.is_null() {
        (*ai).memoryTypeIndex
    } else {
        0
    };
    let mut use_mt = orig_mt;
    let mut lai;
    let mut use_ai = ai;
    if !ai.is_null() && (*ai).allocationSize > (8 << 20) && (*ai).pNext.is_null() {
        let alt_mt = pick_wc_type(orig_mt);
        if alt_mt != orig_mt {
            lai = *ai;
            lai.memoryTypeIndex = alt_mt;
            use_ai = &lai;
            use_mt = alt_mt;
        }
    }
    let mut r = vkAllocateMemory(d, use_ai, null(), out);
    if r != VK_SUCCESS && use_mt != orig_mt {
        r = vkAllocateMemory(d, ai, null(), out);
        use_mt = orig_mt;
    } else if r == VK_ERROR_OUT_OF_DEVICE_MEMORY && !ai.is_null() {
        let alt_mt = pick_wc_type(orig_mt);
        if alt_mt != use_mt {
            lai = *ai;
            lai.memoryTypeIndex = alt_mt;
            r = vkAllocateMemory(d, &lai, null(), out);
            if r == VK_SUCCESS {
                use_mt = alt_mt;
            }
        }
    }
    let sz = if !ai.is_null() {
        (*ai).allocationSize
    } else {
        0
    };
    if r == VK_SUCCESS {
        let tot = ALLOC_BYTES
            .fetch_add(sz, Ordering::Relaxed)
            .saturating_add(sz);
        if sz >= (16 << 20) {
            log_rust_locked(format_args!(
                "[vk-pass] vkAllocateMemory {} MiB type={}->{} -> total={} MiB heap_free={} MiB",
                sz >> 20,
                orig_mt,
                use_mt,
                tot >> 20,
                heapGetFreeSize() >> 20
            ));
        }
    } else if ALLOC_ERRS.fetch_add(1, Ordering::Relaxed) < 20 {
        log_rust_locked(format_args!(
            "[vk-pass] vkAllocateMemory FAILED rc={} size={} MiB type={}->{} heap_free={}/{} MiB",
            r,
            sz >> 20,
            orig_mt,
            use_mt,
            heapGetFreeSize() >> 20,
            heapGetTotalSize() >> 20
        ));
    }
    kanso_shims_tls_exit(g);
    if r == VK_SUCCESS && !out.is_null() {
        trace_alloc_mem(*out, sz, use_mt);
    }
    r
}

unsafe extern "C" fn pass_vkFreeMemory(
    d: VkDevice,
    m: VkDeviceMemory,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkFreeMemory(d, m, null());
    kanso_shims_tls_exit(g);
    trace_free_mem(m);
}

unsafe extern "C" fn pass_vkMapMemory(
    d: VkDevice,
    m: VkDeviceMemory,
    o: VkDeviceSize,
    sz: VkDeviceSize,
    f: VkMemoryMapFlags,
    p: *mut *mut c_void,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkMapMemory(d, m, o, sz, f, p);
    kanso_shims_tls_exit(g);
    if r == VK_SUCCESS && !p.is_null() {
        trace_map_mem(m, o, sz, *p);
    }
    r
}

unsafe extern "C" fn pass_vkUnmapMemory(d: VkDevice, m: VkDeviceMemory) {
    let g = kanso_shims_tls_enter();
    vkUnmapMemory(d, m);
    kanso_shims_tls_exit(g);
    trace_unmap_mem(m);
}

unsafe extern "C" fn pass_vkFlushMappedMemoryRanges(
    d: VkDevice,
    n: u32,
    r: *const VkMappedMemoryRange,
) -> VkResult {
    ST_FLUSH.fetch_add(1, Ordering::Relaxed);
    let g = kanso_shims_tls_enter();
    let rc = vkFlushMappedMemoryRanges(d, n, r);
    kanso_shims_tls_exit(g);
    if !r.is_null() && n > 0 {
        let ranges = core::slice::from_raw_parts(r, n as usize);
        for rg in ranges {
            trace_flush_mem(rg.memory, rg.offset, rg.size);
        }
    }
    rc
}

unsafe extern "C" fn pass_vkInvalidateMappedMemoryRanges(
    d: VkDevice,
    n: u32,
    r: *const VkMappedMemoryRange,
) -> VkResult {
    ST_INVAL.fetch_add(1, Ordering::Relaxed);
    let g = kanso_shims_tls_enter();
    let rc = vkInvalidateMappedMemoryRanges(d, n, r);
    kanso_shims_tls_exit(g);
    rc
}

unsafe extern "C" fn pass_vkCreateBuffer(
    d: VkDevice,
    ci: *const VkBufferCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkBuffer,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateBuffer(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    if r == VK_SUCCESS && !ci.is_null() && !o.is_null() {
        trace_create_buf(*o, (*ci).size, (*ci).usage);
    }
    r
}

unsafe extern "C" fn pass_vkDestroyBuffer(
    d: VkDevice,
    b: VkBuffer,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyBuffer(d, b, null());
    kanso_shims_tls_exit(g);
    trace_destroy_buf(b);
}

unsafe extern "C" fn pass_vkCreateBufferView(
    d: VkDevice,
    ci: *const c_void,
    _a: *const VkAllocationCallbacks,
    o: *mut u64,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateBufferView(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyBufferView(
    d: VkDevice,
    v: u64,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyBufferView(d, v, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateImage(
    d: VkDevice,
    ci: *const VkImageCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkImage,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateImage(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyImage(
    d: VkDevice,
    im: VkImage,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyImage(d, im, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateImageView(
    d: VkDevice,
    ci: *const VkImageViewCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkImageView,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateImageView(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyImageView(
    d: VkDevice,
    v: VkImageView,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyImageView(d, v, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateSampler(
    d: VkDevice,
    ci: *const VkSamplerCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkSampler,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateSampler(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroySampler(
    d: VkDevice,
    s: VkSampler,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroySampler(d, s, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkBindBufferMemory(
    d: VkDevice,
    b: VkBuffer,
    m: VkDeviceMemory,
    off: VkDeviceSize,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkBindBufferMemory(d, b, m, off);
    kanso_shims_tls_exit(g);
    if r == VK_SUCCESS {
        trace_bind_buf(b, m, off);
    }
    r
}

unsafe extern "C" fn pass_vkBindBufferMemory2(d: VkDevice, n: u32, bi: *const c_void) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkBindBufferMemory2(d, n, bi);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkBindImageMemory(
    d: VkDevice,
    im: VkImage,
    m: VkDeviceMemory,
    off: VkDeviceSize,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkBindImageMemory(d, im, m, off);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkBindImageMemory2(d: VkDevice, n: u32, bi: *const c_void) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkBindImageMemory2(d, n, bi);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkGetBufferMemoryRequirements(
    d: VkDevice,
    b: VkBuffer,
    r: *mut VkMemoryRequirements,
) {
    let g = kanso_shims_tls_enter();
    vkGetBufferMemoryRequirements(d, b, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetBufferMemoryRequirements2(
    d: VkDevice,
    i: *const c_void,
    r: *mut c_void,
) {
    let g = kanso_shims_tls_enter();
    vkGetBufferMemoryRequirements2(d, i, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetImageMemoryRequirements(
    d: VkDevice,
    im: VkImage,
    r: *mut VkMemoryRequirements,
) {
    let g = kanso_shims_tls_enter();
    vkGetImageMemoryRequirements(d, im, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetImageMemoryRequirements2(
    d: VkDevice,
    i: *const c_void,
    r: *mut c_void,
) {
    let g = kanso_shims_tls_enter();
    vkGetImageMemoryRequirements2(d, i, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetImageSparseMemoryRequirements(
    d: VkDevice,
    im: VkImage,
    n: *mut u32,
    r: *mut c_void,
) {
    let g = kanso_shims_tls_enter();
    vkGetImageSparseMemoryRequirements(d, im, n, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetImageSubresourceLayout(
    d: VkDevice,
    im: VkImage,
    sub: *const c_void,
    lay: *mut c_void,
) {
    let g = kanso_shims_tls_enter();
    vkGetImageSubresourceLayout(d, im, sub, lay);
    kanso_shims_tls_exit(g);
}

#[repr(C)]
struct PassBigCreateCtx {
    d: VkDevice,
    ci: *const c_void,
    out: *mut c_void,
    is_pcache: bool,
    r: VkResult,
}

unsafe extern "C" fn pass_big_create_trampoline(arg: *mut c_void) {
    let c = &mut *(arg as *mut PassBigCreateCtx);
    c.r = if c.is_pcache {
        vkCreatePipelineCache(
            c.d,
            c.ci as *const VkPipelineCacheCreateInfo,
            null(),
            c.out as *mut VkPipelineCache,
        )
    } else {
        vkCreateShaderModule(
            c.d,
            c.ci as *const VkShaderModuleCreateInfo,
            null(),
            c.out as *mut VkShaderModule,
        )
    };
}

unsafe fn pass_create_big(
    d: VkDevice,
    ci: *const c_void,
    out: *mut c_void,
    is_pcache: bool,
) -> VkResult {
    let mut ctx = PassBigCreateCtx {
        d,
        ci,
        out,
        is_pcache,
        r: VK_SUCCESS,
    };
    let g = kanso_shims_tls_enter();
    kanso_call_on_big_stack(
        pass_big_create_trampoline,
        &mut ctx as *mut _ as *mut c_void,
    );
    if is_pcache {
        let n = PCACHE_CALLS.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= 4 || ctx.r != VK_SUCCESS {
            let init_sz = if !ci.is_null() {
                (*(ci as *const VkPipelineCacheCreateInfo)).initialDataSize
            } else {
                0
            };
            log_rust_locked(format_args!(
                "[vk-pass] vkCreatePipelineCache #{} (init={}) -> rc={}",
                n, init_sz, ctx.r
            ));
        }
    }
    kanso_shims_tls_exit(g);
    ctx.r
}

/// The shader modules that got the `NonUniform` decoration, and the access chains in them.
static NONUNIFORM_MODULES: AtomicU32 = AtomicU32::new(0);
static NONUNIFORM_CHAINS: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" fn pass_vkCreateShaderModule(
    d: VkDevice,
    ci: *const VkShaderModuleCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkShaderModule,
) -> VkResult {
    if ci.is_null() || o.is_null() || (*ci).pCode.is_null() || (*ci).codeSize < 4 {
        return pass_create_big(d, ci as *const c_void, o as *mut c_void, false);
    }
    // The shim lock is held from here: the decorated copy of the module is heap memory.
    let g = kanso_shims_tls_enter();
    let game_words = core::slice::from_raw_parts((*ci).pCode, (*ci).codeSize / 4);
    // A game can select a buffer block of an array with an index of the vertex and leave out the
    // decoration that the host's driver needs for that. See `kanso_vk::spv_nonuniform`.
    let patch = kanso_vk::spv_nonuniform::decorate_non_uniform_block_arrays(game_words);
    let r = match &patch {
        Some(p) => {
            let mut lci = *ci;
            lci.pCode = p.words.as_ptr();
            lci.codeSize = p.words.len() * 4;
            let r = pass_create_big(d, &lci as *const _ as *const c_void, o as *mut c_void, false);
            let n = NONUNIFORM_MODULES.fetch_add(1, Ordering::Relaxed) + 1;
            let chains = NONUNIFORM_CHAINS.fetch_add(p.chains, Ordering::Relaxed) + p.chains;
            if n <= 4 || n.is_power_of_two() || r != VK_SUCCESS {
                log_rust_locked(format_args!(
                    "[vk-pass] shader module #{n} with the NonUniform decoration: {} access chains into an array of buffer blocks ({chains} in all) rc={r}",
                    p.chains
                ));
            }
            r
        }
        None => pass_create_big(d, ci as *const c_void, o as *mut c_void, false),
    };
    if r == VK_SUCCESS {
        trace_create_shader(*o, patch.as_ref().map_or(game_words, |p| &p.words));
    }
    drop(patch);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyShaderModule(
    d: VkDevice,
    m: VkShaderModule,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyShaderModule(d, m, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreatePipelineCache(
    d: VkDevice,
    ci: *const VkPipelineCacheCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkPipelineCache,
) -> VkResult {
    pass_create_big(d, ci as *const c_void, o as *mut c_void, true)
}

unsafe extern "C" fn pass_vkDestroyPipelineCache(
    d: VkDevice,
    pc: VkPipelineCache,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyPipelineCache(d, pc, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetPipelineCacheData(
    d: VkDevice,
    pc: VkPipelineCache,
    sz: *mut usize,
    data: *mut c_void,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkGetPipelineCacheData(d, pc, sz, data);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkMergePipelineCaches(
    d: VkDevice,
    dst: VkPipelineCache,
    n: u32,
    srcs: *const VkPipelineCache,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkMergePipelineCaches(d, dst, n, srcs);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkCreatePipelineLayout(
    d: VkDevice,
    ci: *const VkPipelineLayoutCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkPipelineLayout,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreatePipelineLayout(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyPipelineLayout(
    d: VkDevice,
    l: VkPipelineLayout,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyPipelineLayout(d, l, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateRenderPass(
    d: VkDevice,
    ci: *const VkRenderPassCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkRenderPass,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateRenderPass(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyRenderPass(
    d: VkDevice,
    rp: VkRenderPass,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyRenderPass(d, rp, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateFramebuffer(
    d: VkDevice,
    ci: *const VkFramebufferCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkFramebuffer,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateFramebuffer(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyFramebuffer(
    d: VkDevice,
    fb: VkFramebuffer,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyFramebuffer(d, fb, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateDescriptorSetLayout(
    d: VkDevice,
    ci: *const VkDescriptorSetLayoutCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkDescriptorSetLayout,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateDescriptorSetLayout(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyDescriptorSetLayout(
    d: VkDevice,
    l: VkDescriptorSetLayout,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyDescriptorSetLayout(d, l, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateDescriptorPool(
    d: VkDevice,
    ci: *const VkDescriptorPoolCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkDescriptorPool,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateDescriptorPool(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyDescriptorPool(
    d: VkDevice,
    p: VkDescriptorPool,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyDescriptorPool(d, p, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkResetDescriptorPool(
    d: VkDevice,
    dp: VkDescriptorPool,
    f: VkDescriptorPoolResetFlags,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkResetDescriptorPool(d, dp, f);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkAllocateDescriptorSets(
    d: VkDevice,
    ai: *const VkDescriptorSetAllocateInfo,
    ds: *mut VkDescriptorSet,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkAllocateDescriptorSets(d, ai, ds);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkFreeDescriptorSets(
    d: VkDevice,
    dp: VkDescriptorPool,
    n: u32,
    ds: *const VkDescriptorSet,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkFreeDescriptorSets(d, dp, n, ds);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkUpdateDescriptorSets(
    d: VkDevice,
    wc: u32,
    w: *const VkWriteDescriptorSet,
    cc: u32,
    c: *const c_void,
) {
    let g = kanso_shims_tls_enter();
    vkUpdateDescriptorSets(d, wc, w, cc, c);
    kanso_shims_tls_exit(g);
    if !w.is_null() && wc > 0 {
        trace_update_ds(core::slice::from_raw_parts(w, wc as usize));
    }
    trace_copy_ds(c, cc);
}

unsafe extern "C" fn pass_vkCreateDescriptorUpdateTemplate(
    d: VkDevice,
    ci: *const c_void,
    _a: *const VkAllocationCallbacks,
    o: *mut u64,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateDescriptorUpdateTemplate(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    if r == 0 && !o.is_null() {
        trace_create_tpl(ci, *o);
    }
    r
}

unsafe extern "C" fn pass_vkDestroyDescriptorUpdateTemplate(
    d: VkDevice,
    t: u64,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyDescriptorUpdateTemplate(d, t, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkUpdateDescriptorSetWithTemplate(
    d: VkDevice,
    ds: VkDescriptorSet,
    tpl: u64,
    p: *const c_void,
) {
    let g = kanso_shims_tls_enter();
    vkUpdateDescriptorSetWithTemplate(d, ds, tpl, p);
    kanso_shims_tls_exit(g);
    trace_update_ds_tpl(ds, tpl, p);
}

unsafe extern "C" fn pass_vkCreateFence(
    d: VkDevice,
    ci: *const VkFenceCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkFence,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateFence(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyFence(
    d: VkDevice,
    f: VkFence,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyFence(d, f, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetFenceStatus(d: VkDevice, f: VkFence) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkGetFenceStatus(d, f);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkResetFences(d: VkDevice, n: u32, f: *const VkFence) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkResetFences(d, n, f);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkCreateSemaphore(
    d: VkDevice,
    ci: *const VkSemaphoreCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkSemaphore,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateSemaphore(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroySemaphore(
    d: VkDevice,
    s: VkSemaphore,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroySemaphore(d, s, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateQueryPool(
    d: VkDevice,
    ci: *const VkQueryPoolCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkQueryPool,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateQueryPool(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyQueryPool(
    d: VkDevice,
    qp: VkQueryPool,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyQueryPool(d, qp, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkGetQueryPoolResults(
    d: VkDevice,
    qp: VkQueryPool,
    f: u32,
    c: u32,
    sz: usize,
    p: *mut c_void,
    st: VkDeviceSize,
    flg: VkQueryResultFlags,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkGetQueryPoolResults(d, qp, f, c, sz, p, st, flg);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyPipeline(
    d: VkDevice,
    p: VkPipeline,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyPipeline(d, p, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateCommandPool(
    d: VkDevice,
    ci: *const VkCommandPoolCreateInfo,
    _a: *const VkAllocationCallbacks,
    o: *mut VkCommandPool,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkCreateCommandPool(d, ci, null(), o);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkDestroyCommandPool(
    d: VkDevice,
    cp: VkCommandPool,
    _a: *const VkAllocationCallbacks,
) {
    let g = kanso_shims_tls_enter();
    vkDestroyCommandPool(d, cp, null());
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkResetCommandPool(d: VkDevice, cp: VkCommandPool, f: u32) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkResetCommandPool(d, cp, f);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkAllocateCommandBuffers(
    d: VkDevice,
    ai: *const VkCommandBufferAllocateInfo,
    cb: *mut VkCommandBuffer,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkAllocateCommandBuffers(d, ai, cb);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkFreeCommandBuffers(
    d: VkDevice,
    cp: VkCommandPool,
    n: u32,
    cb: *const VkCommandBuffer,
) {
    let g = kanso_shims_tls_enter();
    vkFreeCommandBuffers(d, cp, n, cb);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkBeginCommandBuffer(
    cb: VkCommandBuffer,
    bi: *const VkCommandBufferBeginInfo,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkBeginCommandBuffer(cb, bi);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkEndCommandBuffer(cb: VkCommandBuffer) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkEndCommandBuffer(cb);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkResetCommandBuffer(
    cb: VkCommandBuffer,
    f: VkCommandBufferResetFlags,
) -> VkResult {
    let g = kanso_shims_tls_enter();
    let r = vkResetCommandBuffer(cb, f);
    kanso_shims_tls_exit(g);
    r
}

unsafe extern "C" fn pass_vkCmdBeginRenderPass(
    cb: VkCommandBuffer,
    bi: *const VkRenderPassBeginInfo,
    c: u32,
) {
    let g = kanso_shims_tls_enter();
    vkCmdBeginRenderPass(cb, bi, c);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdEndRenderPass(cb: VkCommandBuffer) {
    let g = kanso_shims_tls_enter();
    vkCmdEndRenderPass(cb);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdBindPipeline(
    cb: VkCommandBuffer,
    bp: VkPipelineBindPoint,
    p: VkPipeline,
) {
    let g = kanso_shims_tls_enter();
    vkCmdBindPipeline(cb, bp, p);
    kanso_shims_tls_exit(g);
    let _ = bp;
    trace_cmd_bind_pipe(p);
}

unsafe extern "C" fn pass_vkCmdBindDescriptorSets(
    cb: VkCommandBuffer,
    bp: VkPipelineBindPoint,
    pl: VkPipelineLayout,
    fs: u32,
    sc: u32,
    ds: *const VkDescriptorSet,
    dc: u32,
    doff: *const u32,
) {
    if dc > 0 {
        ST_DYN_DS.fetch_add(1, Ordering::Relaxed);
    }
    let g = kanso_shims_tls_enter();
    vkCmdBindDescriptorSets(cb, bp, pl, fs, sc, ds, dc, doff);
    kanso_shims_tls_exit(g);
    let sets = if !ds.is_null() && sc > 0 {
        core::slice::from_raw_parts(ds, sc as usize)
    } else {
        &[]
    };
    let offs = if !doff.is_null() && dc > 0 {
        core::slice::from_raw_parts(doff, dc as usize)
    } else {
        &[]
    };
    trace_cmd_bind_ds(fs, sets, offs);
}

unsafe extern "C" fn pass_vkCmdBindVertexBuffers(
    cb: VkCommandBuffer,
    fb: u32,
    bc: u32,
    b: *const VkBuffer,
    o: *const VkDeviceSize,
) {
    let g = kanso_shims_tls_enter();
    vkCmdBindVertexBuffers(cb, fb, bc, b, o);
    kanso_shims_tls_exit(g);
    let bufs = if !b.is_null() && bc > 0 {
        core::slice::from_raw_parts(b, bc as usize)
    } else {
        &[]
    };
    let offs = if !o.is_null() && bc > 0 {
        core::slice::from_raw_parts(o, bc as usize)
    } else {
        &[]
    };
    trace_cmd_bind_vb(fb, bufs, offs);
}

unsafe extern "C" fn pass_vkCmdBindIndexBuffer(
    cb: VkCommandBuffer,
    b: VkBuffer,
    o: VkDeviceSize,
    it: u32,
) {
    let g = kanso_shims_tls_enter();
    vkCmdBindIndexBuffer(cb, b, o, it);
    kanso_shims_tls_exit(g);
    trace_cmd_bind_ib(b, o, it);
}

unsafe extern "C" fn pass_vkCmdSetViewport(
    cb: VkCommandBuffer,
    f: u32,
    n: u32,
    v: *const VkViewport,
) {
    let g = kanso_shims_tls_enter();
    vkCmdSetViewport(cb, f, n, v);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdSetScissor(cb: VkCommandBuffer, f: u32, n: u32, r: *const VkRect2D) {
    let g = kanso_shims_tls_enter();
    vkCmdSetScissor(cb, f, n, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdSetLineWidth(cb: VkCommandBuffer, w: f32) {
    let g = kanso_shims_tls_enter();
    vkCmdSetLineWidth(cb, w);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdSetDepthBias(cb: VkCommandBuffer, c: f32, cl: f32, s: f32) {
    let g = kanso_shims_tls_enter();
    vkCmdSetDepthBias(cb, c, cl, s);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdSetBlendConstants(cb: VkCommandBuffer, bc: *const f32) {
    let g = kanso_shims_tls_enter();
    vkCmdSetBlendConstants(cb, bc);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdSetStencilReference(cb: VkCommandBuffer, fm: u32, r: u32) {
    let g = kanso_shims_tls_enter();
    vkCmdSetStencilReference(cb, fm, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdPushConstants(
    cb: VkCommandBuffer,
    pl: VkPipelineLayout,
    sf: u32,
    off: u32,
    sz: u32,
    p: *const c_void,
) {
    let g = kanso_shims_tls_enter();
    vkCmdPushConstants(cb, pl, sf, off, sz, p);
    kanso_shims_tls_exit(g);
    let words = if !p.is_null() && sz >= 4 {
        core::slice::from_raw_parts(p as *const u32, (sz as usize) / 4)
    } else {
        &[]
    };
    trace_cmd_push_const(sf, off, words);
}

unsafe extern "C" fn pass_vkCmdDraw(cb: VkCommandBuffer, vc: u32, ic: u32, fv: u32, fi: u32) {
    let g = kanso_shims_tls_enter();
    vkCmdDraw(cb, vc, ic, fv, fi);
    kanso_shims_tls_exit(g);
    trace_cmd_draw(vc, ic, fv, fi);
}

unsafe extern "C" fn pass_vkCmdDrawIndexed(
    cb: VkCommandBuffer,
    idxc: u32,
    ic: u32,
    fi: u32,
    vo: i32,
    finst: u32,
) {
    let g = kanso_shims_tls_enter();
    vkCmdDrawIndexed(cb, idxc, ic, fi, vo, finst);
    kanso_shims_tls_exit(g);
    trace_cmd_draw_indexed(idxc, ic, fi, vo, finst);
}

unsafe extern "C" fn pass_vkCmdDispatch(cb: VkCommandBuffer, x: u32, y: u32, z: u32) {
    let g = kanso_shims_tls_enter();
    vkCmdDispatch(cb, x, y, z);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdCopyBuffer(
    cb: VkCommandBuffer,
    s: VkBuffer,
    d: VkBuffer,
    n: u32,
    r: *const VkBufferCopy,
) {
    let g = kanso_shims_tls_enter();
    vkCmdCopyBuffer(cb, s, d, n, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdCopyBufferToImage(
    cb: VkCommandBuffer,
    s: VkBuffer,
    d: VkImage,
    dl: VkImageLayout,
    n: u32,
    r: *const VkBufferImageCopy,
) {
    let g = kanso_shims_tls_enter();
    vkCmdCopyBufferToImage(cb, s, d, dl, n, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdCopyImageToBuffer(
    cb: VkCommandBuffer,
    src: VkImage,
    sl: VkImageLayout,
    dst: VkBuffer,
    n: u32,
    r: *const VkBufferImageCopy,
) {
    let g = kanso_shims_tls_enter();
    vkCmdCopyImageToBuffer(cb, src, sl, dst, n, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdCopyImage(
    cb: VkCommandBuffer,
    s: VkImage,
    sl: VkImageLayout,
    d: VkImage,
    dl: VkImageLayout,
    n: u32,
    r: *const VkImageCopy,
) {
    let g = kanso_shims_tls_enter();
    vkCmdCopyImage(cb, s, sl, d, dl, n, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdBlitImage(
    cb: VkCommandBuffer,
    s: VkImage,
    sl: VkImageLayout,
    d: VkImage,
    dl: VkImageLayout,
    n: u32,
    r: *const VkImageBlit,
    f: VkFilter,
) {
    let g = kanso_shims_tls_enter();
    vkCmdBlitImage(cb, s, sl, d, dl, n, r, f);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdClearColorImage(
    cb: VkCommandBuffer,
    im: VkImage,
    l: VkImageLayout,
    c: *const VkClearColorValue,
    n: u32,
    r: *const VkImageSubresourceRange,
) {
    let g = kanso_shims_tls_enter();
    vkCmdClearColorImage(cb, im, l, c, n, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdClearDepthStencilImage(
    cb: VkCommandBuffer,
    im: VkImage,
    l: VkImageLayout,
    v: *const VkClearDepthStencilValue,
    n: u32,
    r: *const VkImageSubresourceRange,
) {
    let g = kanso_shims_tls_enter();
    vkCmdClearDepthStencilImage(cb, im, l, v, n, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdClearAttachments(
    cb: VkCommandBuffer,
    ac: u32,
    a: *const VkClearAttachment,
    rc: u32,
    r: *const VkClearRect,
) {
    let g = kanso_shims_tls_enter();
    vkCmdClearAttachments(cb, ac, a, rc, r);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdPipelineBarrier(
    cb: VkCommandBuffer,
    ss: VkPipelineStageFlags,
    ds: VkPipelineStageFlags,
    df: u32,
    mc: u32,
    mb: *const VkMemoryBarrier,
    bmc: u32,
    bmb: *const c_void,
    imc: u32,
    imb: *const VkImageMemoryBarrier,
) {
    ST_BAR.fetch_add(1, Ordering::Relaxed);
    let g = kanso_shims_tls_enter();
    vkCmdPipelineBarrier(cb, ss, ds, df, mc, mb, bmc, bmb, imc, imb);
    kanso_shims_tls_exit(g);
    let mbs = if !mb.is_null() && mc > 0 {
        core::slice::from_raw_parts(mb, mc as usize)
    } else {
        &[]
    };
    let imbs = if !imb.is_null() && imc > 0 {
        core::slice::from_raw_parts(imb, imc as usize)
    } else {
        &[]
    };
    trace_cmd_barrier(ss, ds, mbs, bmc, imbs);
}

unsafe extern "C" fn pass_vkCmdResetQueryPool(
    cb: VkCommandBuffer,
    qp: VkQueryPool,
    f: u32,
    c: u32,
) {
    let g = kanso_shims_tls_enter();
    vkCmdResetQueryPool(cb, qp, f, c);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdBeginQuery(cb: VkCommandBuffer, qp: VkQueryPool, q: u32, flg: u32) {
    let g = kanso_shims_tls_enter();
    vkCmdBeginQuery(cb, qp, q, flg);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdEndQuery(cb: VkCommandBuffer, qp: VkQueryPool, q: u32) {
    let g = kanso_shims_tls_enter();
    vkCmdEndQuery(cb, qp, q);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCmdWriteTimestamp(
    cb: VkCommandBuffer,
    ps: VkPipelineStageFlags,
    qp: VkQueryPool,
    q: u32,
) {
    let g = kanso_shims_tls_enter();
    vkCmdWriteTimestamp(cb, ps, qp, q);
    kanso_shims_tls_exit(g);
}

unsafe extern "C" fn pass_vkCreateDebugStub(
    _a: *mut c_void,
    _b: *const c_void,
    _c: *const c_void,
    out: *mut u64,
) -> VkResult {
    if !out.is_null() {
        *out = 1;
    }
    VK_SUCCESS
}

unsafe extern "C" fn pass_vkDbgOk(_a: *mut c_void, _b: *const c_void) -> VkResult {
    VK_SUCCESS
}

unsafe extern "C" fn pass_vkDbgVoid() {}

pub fn pass_cmd_entries() -> alloc::vec::Vec<(&'static str, usize)> {
    alloc::vec![
        (
            "vkEnumerateInstanceVersion",
            pass_vkEnumerateInstanceVersion as *const () as usize
        ),
        (
            "vkEnumerateInstanceExtensionProperties",
            pass_vkEnumerateInstanceExtensionProperties as *const () as usize
        ),
        (
            "vkEnumerateInstanceLayerProperties",
            pass_vkEnumerateInstanceLayerProperties as *const () as usize
        ),
        (
            "vkEnumeratePhysicalDevices",
            pass_vkEnumeratePhysicalDevices as *const () as usize
        ),
        (
            "vkEnumeratePhysicalDeviceGroups",
            pass_vkEnumeratePhysicalDeviceGroups as *const () as usize
        ),
        (
            "vkEnumeratePhysicalDeviceGroupsKHR",
            pass_vkEnumeratePhysicalDeviceGroups as *const () as usize
        ),
        (
            "vkEnumerateDeviceExtensionProperties",
            pass_vkEnumerateDeviceExtensionProperties as *const () as usize
        ),
        (
            "vkEnumerateDeviceLayerProperties",
            pass_vkEnumerateDeviceLayerProperties as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceFeatures",
            pass_vkGetPhysicalDeviceFeatures as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceFeatures2",
            pass_vkGetPhysicalDeviceFeatures2 as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceFeatures2KHR",
            pass_vkGetPhysicalDeviceFeatures2 as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceProperties",
            pass_vkGetPhysicalDeviceProperties as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceProperties2",
            pass_vkGetPhysicalDeviceProperties2 as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceProperties2KHR",
            pass_vkGetPhysicalDeviceProperties2 as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceMemoryProperties",
            pass_vkGetPhysicalDeviceMemoryProperties as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceMemoryProperties2",
            pass_vkGetPhysicalDeviceMemoryProperties2 as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceMemoryProperties2KHR",
            pass_vkGetPhysicalDeviceMemoryProperties2 as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceFormatProperties",
            pass_vkGetPhysicalDeviceFormatProperties as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceQueueFamilyProperties",
            pass_vkGetPhysicalDeviceQueueFamilyProperties as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceImageFormatProperties",
            pass_vkGetPhysicalDeviceImageFormatProperties as *const () as usize
        ),
        (
            "vkDestroySurfaceKHR",
            pass_vkDestroySurfaceKHR as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceSurfaceSupportKHR",
            pass_vkGetPhysicalDeviceSurfaceSupportKHR as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceSurfaceCapabilitiesKHR",
            pass_vkGetPhysicalDeviceSurfaceCapabilitiesKHR as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceSurfaceFormatsKHR",
            pass_vkGetPhysicalDeviceSurfaceFormatsKHR as *const () as usize
        ),
        (
            "vkGetPhysicalDeviceSurfacePresentModesKHR",
            pass_vkGetPhysicalDeviceSurfacePresentModesKHR as *const () as usize
        ),
        (
            "vkGetDeviceQueue",
            pass_vkGetDeviceQueue as *const () as usize
        ),
        (
            "vkDeviceWaitIdle",
            pass_vkDeviceWaitIdle as *const () as usize
        ),
        (
            "vkQueueWaitIdle",
            pass_vkQueueWaitIdle as *const () as usize
        ),
        ("vkQueueSubmit", pass_vkQueueSubmit as *const () as usize),
        (
            "vkQueueBindSparse",
            pass_vkQueueBindSparse as *const () as usize
        ),
        (
            "vkAllocateMemory",
            pass_vkAllocateMemory as *const () as usize
        ),
        ("vkFreeMemory", pass_vkFreeMemory as *const () as usize),
        ("vkMapMemory", pass_vkMapMemory as *const () as usize),
        ("vkUnmapMemory", pass_vkUnmapMemory as *const () as usize),
        (
            "vkFlushMappedMemoryRanges",
            pass_vkFlushMappedMemoryRanges as *const () as usize
        ),
        (
            "vkInvalidateMappedMemoryRanges",
            pass_vkInvalidateMappedMemoryRanges as *const () as usize
        ),
        ("vkCreateBuffer", pass_vkCreateBuffer as *const () as usize),
        (
            "vkDestroyBuffer",
            pass_vkDestroyBuffer as *const () as usize
        ),
        (
            "vkCreateBufferView",
            pass_vkCreateBufferView as *const () as usize
        ),
        (
            "vkDestroyBufferView",
            pass_vkDestroyBufferView as *const () as usize
        ),
        ("vkCreateImage", pass_vkCreateImage as *const () as usize),
        ("vkDestroyImage", pass_vkDestroyImage as *const () as usize),
        (
            "vkCreateImageView",
            pass_vkCreateImageView as *const () as usize
        ),
        (
            "vkDestroyImageView",
            pass_vkDestroyImageView as *const () as usize
        ),
        (
            "vkCreateSampler",
            pass_vkCreateSampler as *const () as usize
        ),
        (
            "vkDestroySampler",
            pass_vkDestroySampler as *const () as usize
        ),
        (
            "vkBindBufferMemory",
            pass_vkBindBufferMemory as *const () as usize
        ),
        (
            "vkBindBufferMemory2",
            pass_vkBindBufferMemory2 as *const () as usize
        ),
        (
            "vkBindBufferMemory2KHR",
            pass_vkBindBufferMemory2 as *const () as usize
        ),
        (
            "vkBindImageMemory",
            pass_vkBindImageMemory as *const () as usize
        ),
        (
            "vkBindImageMemory2",
            pass_vkBindImageMemory2 as *const () as usize
        ),
        (
            "vkBindImageMemory2KHR",
            pass_vkBindImageMemory2 as *const () as usize
        ),
        (
            "vkGetBufferMemoryRequirements",
            pass_vkGetBufferMemoryRequirements as *const () as usize
        ),
        (
            "vkGetBufferMemoryRequirements2",
            pass_vkGetBufferMemoryRequirements2 as *const () as usize
        ),
        (
            "vkGetBufferMemoryRequirements2KHR",
            pass_vkGetBufferMemoryRequirements2 as *const () as usize
        ),
        (
            "vkGetImageMemoryRequirements",
            pass_vkGetImageMemoryRequirements as *const () as usize
        ),
        (
            "vkGetImageMemoryRequirements2",
            pass_vkGetImageMemoryRequirements2 as *const () as usize
        ),
        (
            "vkGetImageMemoryRequirements2KHR",
            pass_vkGetImageMemoryRequirements2 as *const () as usize
        ),
        (
            "vkGetImageSparseMemoryRequirements",
            pass_vkGetImageSparseMemoryRequirements as *const () as usize
        ),
        (
            "vkGetImageSubresourceLayout",
            pass_vkGetImageSubresourceLayout as *const () as usize
        ),
        (
            "vkCreateShaderModule",
            pass_vkCreateShaderModule as *const () as usize
        ),
        (
            "vkDestroyShaderModule",
            pass_vkDestroyShaderModule as *const () as usize
        ),
        (
            "vkCreatePipelineCache",
            pass_vkCreatePipelineCache as *const () as usize
        ),
        (
            "vkDestroyPipelineCache",
            pass_vkDestroyPipelineCache as *const () as usize
        ),
        (
            "vkGetPipelineCacheData",
            pass_vkGetPipelineCacheData as *const () as usize
        ),
        (
            "vkMergePipelineCaches",
            pass_vkMergePipelineCaches as *const () as usize
        ),
        (
            "vkCreatePipelineLayout",
            pass_vkCreatePipelineLayout as *const () as usize
        ),
        (
            "vkDestroyPipelineLayout",
            pass_vkDestroyPipelineLayout as *const () as usize
        ),
        (
            "vkCreateRenderPass",
            pass_vkCreateRenderPass as *const () as usize
        ),
        (
            "vkDestroyRenderPass",
            pass_vkDestroyRenderPass as *const () as usize
        ),
        (
            "vkCreateFramebuffer",
            pass_vkCreateFramebuffer as *const () as usize
        ),
        (
            "vkDestroyFramebuffer",
            pass_vkDestroyFramebuffer as *const () as usize
        ),
        (
            "vkCreateDescriptorSetLayout",
            pass_vkCreateDescriptorSetLayout as *const () as usize
        ),
        (
            "vkDestroyDescriptorSetLayout",
            pass_vkDestroyDescriptorSetLayout as *const () as usize
        ),
        (
            "vkCreateDescriptorPool",
            pass_vkCreateDescriptorPool as *const () as usize
        ),
        (
            "vkDestroyDescriptorPool",
            pass_vkDestroyDescriptorPool as *const () as usize
        ),
        (
            "vkResetDescriptorPool",
            pass_vkResetDescriptorPool as *const () as usize
        ),
        (
            "vkAllocateDescriptorSets",
            pass_vkAllocateDescriptorSets as *const () as usize
        ),
        (
            "vkFreeDescriptorSets",
            pass_vkFreeDescriptorSets as *const () as usize
        ),
        (
            "vkUpdateDescriptorSets",
            pass_vkUpdateDescriptorSets as *const () as usize
        ),
        (
            "vkCreateDescriptorUpdateTemplate",
            pass_vkCreateDescriptorUpdateTemplate as *const () as usize
        ),
        (
            "vkCreateDescriptorUpdateTemplateKHR",
            pass_vkCreateDescriptorUpdateTemplate as *const () as usize
        ),
        (
            "vkDestroyDescriptorUpdateTemplate",
            pass_vkDestroyDescriptorUpdateTemplate as *const () as usize
        ),
        (
            "vkDestroyDescriptorUpdateTemplateKHR",
            pass_vkDestroyDescriptorUpdateTemplate as *const () as usize
        ),
        (
            "vkUpdateDescriptorSetWithTemplate",
            pass_vkUpdateDescriptorSetWithTemplate as *const () as usize
        ),
        (
            "vkUpdateDescriptorSetWithTemplateKHR",
            pass_vkUpdateDescriptorSetWithTemplate as *const () as usize
        ),
        ("vkCreateFence", pass_vkCreateFence as *const () as usize),
        ("vkDestroyFence", pass_vkDestroyFence as *const () as usize),
        (
            "vkGetFenceStatus",
            pass_vkGetFenceStatus as *const () as usize
        ),
        ("vkResetFences", pass_vkResetFences as *const () as usize),
        (
            "vkCreateSemaphore",
            pass_vkCreateSemaphore as *const () as usize
        ),
        (
            "vkDestroySemaphore",
            pass_vkDestroySemaphore as *const () as usize
        ),
        (
            "vkCreateQueryPool",
            pass_vkCreateQueryPool as *const () as usize
        ),
        (
            "vkDestroyQueryPool",
            pass_vkDestroyQueryPool as *const () as usize
        ),
        (
            "vkGetQueryPoolResults",
            pass_vkGetQueryPoolResults as *const () as usize
        ),
        (
            "vkDestroyPipeline",
            pass_vkDestroyPipeline as *const () as usize
        ),
        (
            "vkCreateCommandPool",
            pass_vkCreateCommandPool as *const () as usize
        ),
        (
            "vkDestroyCommandPool",
            pass_vkDestroyCommandPool as *const () as usize
        ),
        (
            "vkResetCommandPool",
            pass_vkResetCommandPool as *const () as usize
        ),
        (
            "vkAllocateCommandBuffers",
            pass_vkAllocateCommandBuffers as *const () as usize
        ),
        (
            "vkFreeCommandBuffers",
            pass_vkFreeCommandBuffers as *const () as usize
        ),
        (
            "vkBeginCommandBuffer",
            pass_vkBeginCommandBuffer as *const () as usize
        ),
        (
            "vkEndCommandBuffer",
            pass_vkEndCommandBuffer as *const () as usize
        ),
        (
            "vkResetCommandBuffer",
            pass_vkResetCommandBuffer as *const () as usize
        ),
        (
            "vkCmdBeginRenderPass",
            pass_vkCmdBeginRenderPass as *const () as usize
        ),
        (
            "vkCmdEndRenderPass",
            pass_vkCmdEndRenderPass as *const () as usize
        ),
        (
            "vkCmdBindPipeline",
            pass_vkCmdBindPipeline as *const () as usize
        ),
        (
            "vkCmdBindDescriptorSets",
            pass_vkCmdBindDescriptorSets as *const () as usize
        ),
        (
            "vkCmdBindVertexBuffers",
            pass_vkCmdBindVertexBuffers as *const () as usize
        ),
        (
            "vkCmdBindIndexBuffer",
            pass_vkCmdBindIndexBuffer as *const () as usize
        ),
        (
            "vkCmdSetViewport",
            pass_vkCmdSetViewport as *const () as usize
        ),
        (
            "vkCmdSetScissor",
            pass_vkCmdSetScissor as *const () as usize
        ),
        (
            "vkCmdSetLineWidth",
            pass_vkCmdSetLineWidth as *const () as usize
        ),
        (
            "vkCmdSetDepthBias",
            pass_vkCmdSetDepthBias as *const () as usize
        ),
        (
            "vkCmdSetBlendConstants",
            pass_vkCmdSetBlendConstants as *const () as usize
        ),
        (
            "vkCmdSetStencilReference",
            pass_vkCmdSetStencilReference as *const () as usize
        ),
        (
            "vkCmdPushConstants",
            pass_vkCmdPushConstants as *const () as usize
        ),
        ("vkCmdDraw", pass_vkCmdDraw as *const () as usize),
        (
            "vkCmdDrawIndexed",
            pass_vkCmdDrawIndexed as *const () as usize
        ),
        ("vkCmdDispatch", pass_vkCmdDispatch as *const () as usize),
        (
            "vkCmdCopyBuffer",
            pass_vkCmdCopyBuffer as *const () as usize
        ),
        (
            "vkCmdCopyBufferToImage",
            pass_vkCmdCopyBufferToImage as *const () as usize
        ),
        (
            "vkCmdCopyImageToBuffer",
            pass_vkCmdCopyImageToBuffer as *const () as usize
        ),
        ("vkCmdCopyImage", pass_vkCmdCopyImage as *const () as usize),
        ("vkCmdBlitImage", pass_vkCmdBlitImage as *const () as usize),
        (
            "vkCmdClearColorImage",
            pass_vkCmdClearColorImage as *const () as usize
        ),
        (
            "vkCmdClearDepthStencilImage",
            pass_vkCmdClearDepthStencilImage as *const () as usize
        ),
        (
            "vkCmdClearAttachments",
            pass_vkCmdClearAttachments as *const () as usize
        ),
        (
            "vkCmdPipelineBarrier",
            pass_vkCmdPipelineBarrier as *const () as usize
        ),
        (
            "vkCmdResetQueryPool",
            pass_vkCmdResetQueryPool as *const () as usize
        ),
        (
            "vkCmdBeginQuery",
            pass_vkCmdBeginQuery as *const () as usize
        ),
        ("vkCmdEndQuery", pass_vkCmdEndQuery as *const () as usize),
        (
            "vkCmdWriteTimestamp",
            pass_vkCmdWriteTimestamp as *const () as usize
        ),
        (
            "vkCreateDebugReportCallbackEXT",
            pass_vkCreateDebugStub as *const () as usize
        ),
        (
            "vkDestroyDebugReportCallbackEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkCreateDebugUtilsMessengerEXT",
            pass_vkCreateDebugStub as *const () as usize
        ),
        (
            "vkDestroyDebugUtilsMessengerEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkSetDebugUtilsObjectNameEXT",
            pass_vkDbgOk as *const () as usize
        ),
        (
            "vkSetDebugUtilsObjectTagEXT",
            pass_vkDbgOk as *const () as usize
        ),
        (
            "vkSubmitDebugUtilsMessageEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkCmdBeginDebugUtilsLabelEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkCmdEndDebugUtilsLabelEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkCmdInsertDebugUtilsLabelEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkDebugMarkerSetObjectNameEXT",
            pass_vkDbgOk as *const () as usize
        ),
        (
            "vkCmdDebugMarkerBeginEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkCmdDebugMarkerEndEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkQueueBeginDebugUtilsLabelEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkQueueEndDebugUtilsLabelEXT",
            pass_vkDbgVoid as *const () as usize
        ),
        (
            "vkQueueInsertDebugUtilsLabelEXT",
            pass_vkDbgVoid as *const () as usize
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_cmd_entries_covers_core_and_debug_vk_symbols() {
        let entries = pass_cmd_entries();
        assert!(entries
            .iter()
            .any(|&(n, a)| n == "vkCreateShaderModule" && a != 0));
        assert!(entries
            .iter()
            .any(|&(n, a)| n == "vkAllocateMemory" && a != 0));
        assert!(entries.iter().any(|&(n, a)| n == "vkCmdDispatch" && a != 0));
        assert!(entries
            .iter()
            .any(|&(n, a)| n == "vkCmdDebugMarkerBeginEXT" && a != 0));
    }

    #[test]
    fn pick_wc_type_returns_input_when_mem_props_unset() {
        assert_eq!(pick_wc_type(3), 3);
    }
}
