#![allow(dead_code, non_snake_case)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use kanso_vk::config::{compute_window_dims, fnv1a64, parse_caps_line, parse_runtime_line, parse_settings_line};
use kanso_vk::driver_env::driver_env_value;
use kanso_vk::origin::DepthMode;
use kanso_vk::pipe_gaps::{check_cache_blob, CacheBlobCheck, SaveGate};

use crate::ffi_switch::{
    appletGetOperationMode, arm_get_system_tick, arm_get_system_tick_freq, close, dup2, nwindowGetDefault,
    nwindowGetVi2Display, nwindowSetFrameRates, nwindowSetModeDimensions, open, r_succeeded, setenv, svcSleepThread,
    vi2QueryDisplayModeCapability, vi2QueryDisplayRefreshRate, Vi2Display, Vi2DisplayModeCapability,
    APPLET_OP_MODE_CONSOLE, O_CREAT, O_TRUNC, O_WRONLY,
};
use crate::nso_loader::{file_exists_non_dir, read_file_bytes};
use crate::ovk_nvn::OVK_VK;
use crate::ovk_types::OVK_MAX_SW_IMAGES;
use crate::ovk_vk::core::{get_cmd_pool, set_cmd_pool};
use crate::ovk_vk::pipe_record::{write_file_atomic_chunked, write_file_atomic_locked, LAST_CREATE_TICK, TOTALS};
use crate::prof::SpinLock;
use crate::shims::core::{
    kanso_shims_tls_enter, kanso_shims_tls_exit, kanso_shims_tls_try_enter, log_rust, log_rust_locked,
};
use crate::spvpack::parse_switch2_pack_meta;
use crate::vk_ffi::{
    vkAcquireNextImageKHR, vkAllocateCommandBuffers, vkCreateCommandPool, vkCreateFence, vkCreateImageView,
    vkCreateInstance, vkCreatePipelineCache, vkCreateSemaphore, vkCreateSwapchainKHR, vkCreateViSurfaceNN,
    vkDestroyCommandPool, vkDestroyDevice, vkDestroyFence, vkDestroyImageView, vkDestroyInstance,
    vkDestroyPipelineCache, vkDestroySemaphore, vkDestroySurfaceKHR, vkDestroySwapchainKHR, vkDeviceWaitIdle,
    vkEnumerateDeviceExtensionProperties, vkEnumeratePhysicalDevices, vkGetDeviceQueue, vkGetPhysicalDeviceFeatures,
    vkGetPhysicalDeviceFeatures2, vkGetPhysicalDeviceProperties, vkGetPhysicalDeviceQueueFamilyProperties,
    vkGetPhysicalDeviceSurfaceCapabilitiesKHR, vkGetPhysicalDeviceSurfaceFormatsKHR,
    vkGetPhysicalDeviceSurfacePresentModesKHR, vkGetPhysicalDeviceSurfaceSupportKHR, vkGetPipelineCacheData,
    vkGetSwapchainImagesKHR, vk_make_api_version, VkApplicationInfo, VkCommandPoolCreateInfo, VkComponentMapping,
    VkDeviceCreateInfo, VkDeviceQueueCreateInfo, VkExtensionProperties, VkExtent2D, VkImageSubresourceRange,
    VkImageViewCreateInfo, VkInstanceCreateInfo, VkPhysicalDevice, VkPhysicalDeviceDepthClipControlFeaturesEXT,
    VkPhysicalDeviceFeatures, VkPhysicalDeviceFeatures2, VkPhysicalDeviceShaderDrawParametersFeatures,
    VkPipelineCacheCreateInfo, VkPresentModeKHR, VkQueueFamilyProperties, VkSemaphoreCreateInfo,
    VkSurfaceCapabilitiesKHR, VkSurfaceFormatKHR, VkSwapchainCreateInfoKHR, VkViSurfaceCreateInfoNN,
    VK_COLOR_SPACE_SRGB_NONLINEAR_KHR, VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
    VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR, VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR, VK_FENCE_CREATE_SIGNALED_BIT,
    VK_FORMAT_B8G8R8A8_UNORM, VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
    VK_IMAGE_USAGE_TRANSFER_DST_BIT, VK_IMAGE_VIEW_TYPE_2D, VK_NULL_HANDLE, VK_PRESENT_MODE_FIFO_KHR,
    VK_PRESENT_MODE_IMMEDIATE_KHR, VK_PRESENT_MODE_MAILBOX_KHR, VK_QUEUE_GRAPHICS_BIT, VK_SHARING_MODE_EXCLUSIVE,
    VK_STRUCTURE_TYPE_APPLICATION_INFO, VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
    VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_CONTROL_FEATURES_EXT, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_DRAW_PARAMETERS_FEATURES, VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
    VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
    VK_STRUCTURE_TYPE_VI_SURFACE_CREATE_INFO_NN, VK_SUCCESS, VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR, VK_TRUE,
};
use kanso_vk::cmd_ir::OVK_FIF;

static PIPE_CACHE_PATH: SpinLock<String> = SpinLock::new_ranked(String::new(), "PIPE_CACHE_PATH", 35);
static CAPS_PATH: SpinLock<String> = SpinLock::new_ranked(String::new(), "CAPS_PATH", 35);
static SAVED_CACHE_SIZE: AtomicU32 = AtomicU32::new(0);
static SAVED_CACHE_HASH: AtomicU64 = AtomicU64::new(0);
pub static PIPES_CREATED_COUNT: AtomicU32 = AtomicU32::new(0);
pub static LAST_PIPE_CREATE_FRAME: AtomicU32 = AtomicU32::new(0);
static PIPES_SAVED_COUNT: AtomicU32 = AtomicU32::new(0);
static LAST_PIPE_SAVE_FRAME: AtomicU32 = AtomicU32::new(0);
static LAST_PIPE_SAVE_TICK: AtomicU64 = AtomicU64::new(0);
/// Cache saves that failed in a row (0 after a good one): the next tries back off.
static PIPE_SAVE_FAILS: AtomicU32 = AtomicU32::new(0);
static PIPE_SAVE_REQUESTED: AtomicU32 = AtomicU32::new(0);
static PIPE_SAVE_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static PIPE_SAVE_STOP: AtomicBool = AtomicBool::new(false);
static PIPE_SAVE_THREAD_STARTED: AtomicBool = AtomicBool::new(false);
static INITED_CONFIG: AtomicBool = AtomicBool::new(false);
static MIN_TEXEL_BUF_ALIGN: AtomicUsize = AtomicUsize::new(16);
static MAX_TEXEL_BUF_ELEMS: AtomicU64 = AtomicU64::new(65536);

#[inline]
pub(crate) fn note_pipeline_created_async() {
    PIPES_CREATED_COUNT.fetch_add(1, Ordering::Relaxed);
    LAST_PIPE_CREATE_FRAME.store(crate::ovk_vk::present::present_count(), Ordering::Relaxed);
}

#[inline]
pub(crate) fn min_texel_buf_align() -> usize {
    MIN_TEXEL_BUF_ALIGN.load(Ordering::Relaxed)
}

#[inline]
pub(crate) fn max_texel_buf_elems() -> u64 {
    MAX_TEXEL_BUF_ELEMS.load(Ordering::Relaxed)
}

pub fn caps_path() -> String {
    let guard = unsafe { kanso_shims_tls_enter() };
    let s = CAPS_PATH.lock().clone();
    unsafe { kanso_shims_tls_exit(guard) };
    s
}

pub(crate) unsafe fn init(tid_hex: &str) -> bool {
    {
        let mut vk = OVK_VK.lock();
        let tb = tid_hex.as_bytes();
        let n = tb.len().min(23);
        vk.tid_hex[..n].copy_from_slice(&tb[..n]);
        vk.tid_hex[n] = 0;
        vk.tid_hex_len = n;
    }
    // Where the menu reads it: beside `runtime.ini`.
    let [caps_s, caps_old_s] = kanso_vk::config::title_file_paths(tid_hex, "caps.ini");
    let pcache_s = format!("sdmc:/kanso/{}/vk_pipeline.cache", tid_hex);
    let old_caps = {
        let mut g = CAPS_PATH.lock();
        core::mem::replace(&mut *g, caps_s)
    };
    let old_pcache = {
        let mut g = PIPE_CACHE_PATH.lock();
        core::mem::replace(&mut *g, pcache_s)
    };
    drop((old_caps, old_pcache));

    // 1. switch2_pack.json
    let mut pack_path = format!("sdmc:/kanso/{}/switch2/switch2_pack.json", tid_hex);
    let mut pack_json = read_file_bytes(&pack_path);
    if pack_json.is_none() {
        pack_path = format!("sdmc:/kanso/{}/switch2_pack.json", tid_hex);
        pack_json = read_file_bytes(&pack_path);
    }
    if let Some(raw) = pack_json {
        if let Ok(text) = core::str::from_utf8(&raw) {
            let p = parse_switch2_pack_meta(text);
            let mut vk = OVK_VK.lock();
            vk.cfg.pack = kanso_vk::config::PackConfig {
                resolution_scale: p.resolution_scale,
                present_interval: p.present_interval,
                target_fps: p.target_fps,
                handheld_width: p.handheld_width,
                handheld_height: p.handheld_height,
                docked_width: p.docked_width,
                docked_height: p.docked_height,
                flip_y: p.flip_y,
                remap_ndc_z: p.remap_ndc_z,
            };
            log_rust_locked(format_args!(
                "[ouncevk] pack meta: scale={} interval={} fps={} hh={}x{} dk={}x{} flip_y={} remap_z={}",
                vk.cfg.pack.resolution_scale,
                vk.cfg.pack.present_interval,
                vk.cfg.pack.target_fps,
                vk.cfg.pack.handheld_width,
                vk.cfg.pack.handheld_height,
                vk.cfg.pack.docked_width,
                vk.cfg.pack.docked_height,
                vk.cfg.pack.flip_y as u8,
                vk.cfg.pack.remap_ndc_z as u8
            ));
        }
    }

    if let Ok(tid) = u64::from_str_radix(tid_hex, 16) {
        let is_switch2 = (tid >> 48) == 0x0400;
        let prof = kanso_titles::resolve_profile(tid, is_switch2);
        if prof.stock_fps == 30 {
            let mut vk = OVK_VK.lock();
            vk.cfg.pack.present_interval = -1;
            vk.cfg.pack.target_fps = 30;
            if vk.caps.stock_fps == 0 {
                vk.caps.stock_fps = 30;
            }
            log_rust_locked(format_args!("[ouncevk] title profile stock_fps=30: defaulting to stock present_interval"));
        }
    }

    // 2. runtime.ini: the settings of the title from the menu.
    let rt_found = kanso_vk::config::title_file_paths(&tid_hex, "runtime.ini")
        .into_iter()
        .find_map(|path| read_file_bytes(&path).map(|raw| (path, raw)));
    match rt_found {
        Some((path, raw)) => {
            let mut vk = OVK_VK.lock();
            if let Ok(text) = core::str::from_utf8(&raw) {
                for line in text.lines() {
                    parse_runtime_line(&mut vk.cfg, line.trim());
                }
            }
            log_rust_locked(format_args!(
                "[ouncevk] title settings from {path}: preset={:?} upscaler={:?} display={:?}",
                vk.cfg.gfx_preset, vk.cfg.custom_upscaler, vk.cfg.display_mode
            ));
        }
        None => log_rust_locked(format_args!("[ouncevk] no runtime.ini for this title: default settings")),
    }

    // 3. caps.ini
    // A file from a loader before this path was in use is read one last time; the next write goes to the
    // menu's path.
    let cap_p = caps_path();
    if let Some(raw) = read_file_bytes(&cap_p).or_else(|| read_file_bytes(&caps_old_s)) {
        if let Ok(text) = core::str::from_utf8(&raw) {
            let mut vk = OVK_VK.lock();
            for line in text.lines() {
                parse_caps_line(&mut vk.caps, line.trim());
            }
        }
    }

    // 4. settings.ini
    if let Some(raw) = read_file_bytes("sdmc:/kanso/settings.ini") {
        if let Ok(text) = core::str::from_utf8(&raw) {
            let mut vk = OVK_VK.lock();
            for line in text.lines() {
                parse_settings_line(&mut vk.settings, line.trim());
            }
        }
    }

    // 5. shaders.spvpack
    let freq = arm_get_system_tick_freq().max(1);
    let t_spv0 = arm_get_system_tick();
    let mut spv_path = format!("sdmc:/kanso/{}/switch2/shaders.spvpack", tid_hex);
    let mut spv_open = crate::ovk_vk::pack_file::open_pack(&spv_path);
    if spv_open.is_none() {
        spv_path = format!("sdmc:/kanso/{}/shaders.spvpack", tid_hex);
        spv_open = crate::ovk_vk::pack_file::open_pack(&spv_path);
    }
    if let Some(opened) = spv_open {
        match opened {
            Ok(pack) => {
                let spv_ms = (arm_get_system_tick().wrapping_sub(t_spv0) * 1000) / freq;
                if pack.entry_count() == 0 {
                    log_rust_locked(format_args!(
                        "[ouncevk] ignoring empty 0-shader spvpack {} (native Vulkan passthrough, {} ms)",
                        spv_path, spv_ms
                    ));
                } else {
                    log_rust_locked(format_args!(
                        "[ouncevk] loaded {} ({} shaders, {} bytes, {} MiB in memory, the code read when a shader is made: {}, {} ms)",
                        spv_path,
                        pack.entry_count(),
                        pack.total_size(),
                        pack.resident_size() >> 20,
                        if pack.resident_size() < pack.total_size() { "yes" } else { "no" },
                        spv_ms
                    ));
                    OVK_VK.lock().spv_pack = Some(pack);
                }
            }
            Err(e) => {
                log_rust_locked(format_args!("[ouncevk] failed parsing {}: {}", spv_path, e));
            }
        }
    } else {
        log_rust_locked(format_args!("[ouncevk] no shaders.spvpack found for {}", tid_hex));
    }

    INITED_CONFIG.store(true, Ordering::Release);
    PIPE_SAVE_STOP.store(false, Ordering::Release);
    PIPE_SAVE_REQUESTED.store(0, Ordering::Release);
    let _ = ensure_bg_pipeline_cache_saver_started();
    if OVK_VK.lock().spv_pack.is_some() {
        return ensure_nvn_device();
    }
    true
}

/// Whether the device has the extension `name`.
unsafe fn query_device_extension_locked(phys: VkPhysicalDevice, name: &[u8]) -> bool {
    let mut cnt = 0u32;
    if vkEnumerateDeviceExtensionProperties(phys, null(), &mut cnt, null_mut()) != VK_SUCCESS || cnt == 0 {
        return false;
    }
    let mut exts = alloc::vec![VkExtensionProperties::default(); cnt as usize];
    if vkEnumerateDeviceExtensionProperties(phys, null(), &mut cnt, exts.as_mut_ptr()) != VK_SUCCESS {
        return false;
    }
    exts.iter().any(|e| {
        let len = e.extensionName.iter().position(|&b| b == 0).unwrap_or(0);
        e.extensionName[..len].iter().map(|&c| c as u8).eq(name.iter().copied())
    })
}

unsafe fn query_depth_clip_control_locked(phys: VkPhysicalDevice) -> bool {
    let mut cnt = 0u32;
    if vkEnumerateDeviceExtensionProperties(phys, null(), &mut cnt, null_mut()) != VK_SUCCESS || cnt == 0 {
        return false;
    }
    let mut exts = alloc::vec![VkExtensionProperties::default(); cnt as usize];
    if vkEnumerateDeviceExtensionProperties(phys, null(), &mut cnt, exts.as_mut_ptr()) != VK_SUCCESS {
        return false;
    }
    let has_ext = exts.iter().any(|e| {
        let len = e.extensionName.iter().position(|&b| b == 0).unwrap_or(0);
        &e.extensionName[..len] == b"VK_EXT_depth_clip_control"
    });
    if !has_ext {
        return false;
    }
    let mut dcc = VkPhysicalDeviceDepthClipControlFeaturesEXT {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_CONTROL_FEATURES_EXT,
        pNext: null_mut(),
        depthClipControl: 0,
    };
    let mut f2 = VkPhysicalDeviceFeatures2 {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        pNext: &mut dcc as *mut _ as *mut c_void,
        features: VkPhysicalDeviceFeatures::default(),
    };
    vkGetPhysicalDeviceFeatures2(phys, &mut f2);
    dcc.depthClipControl == VK_TRUE
}

/// Whether the device has VK_EXT_extended_dynamic_state with its feature on. Kanso uses it only for the
/// dynamic on/off switch of the depth bounds test (`depth_bounds`).
unsafe fn query_extended_dynamic_state_locked(phys: VkPhysicalDevice) -> bool {
    let mut cnt = 0u32;
    if vkEnumerateDeviceExtensionProperties(phys, null(), &mut cnt, null_mut()) != VK_SUCCESS || cnt == 0 {
        return false;
    }
    let mut exts = alloc::vec![VkExtensionProperties::default(); cnt as usize];
    if vkEnumerateDeviceExtensionProperties(phys, null(), &mut cnt, exts.as_mut_ptr()) != VK_SUCCESS {
        return false;
    }
    let has_ext = exts.iter().take(cnt as usize).any(|e| {
        let len = e.extensionName.iter().position(|&b| b == 0).unwrap_or(0);
        &e.extensionName[..len] == b"VK_EXT_extended_dynamic_state"
    });
    if !has_ext {
        return false;
    }
    let mut eds = crate::vk_ffi::VkPhysicalDeviceExtendedDynamicStateFeaturesEXT {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_FEATURES_EXT,
        pNext: null_mut(),
        extendedDynamicState: 0,
    };
    let mut f2 = VkPhysicalDeviceFeatures2 {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        pNext: &mut eds as *mut _ as *mut c_void,
        features: VkPhysicalDeviceFeatures::default(),
    };
    vkGetPhysicalDeviceFeatures2(phys, &mut f2);
    eds.extendedDynamicState == VK_TRUE
}

unsafe fn query_robustness2_locked(phys: VkPhysicalDevice) -> bool {
    if !query_device_extension_locked(phys, b"VK_EXT_robustness2") {
        return false;
    }
    let mut r2 = crate::vk_ffi::VkPhysicalDeviceRobustness2FeaturesEXT {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT,
        pNext: null_mut(),
        robustBufferAccess2: 0,
        robustImageAccess2: 0,
        nullDescriptor: 0,
    };
    let mut f2 = VkPhysicalDeviceFeatures2 {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        pNext: &mut r2 as *mut _ as *mut c_void,
        features: VkPhysicalDeviceFeatures::default(),
    };
    vkGetPhysicalDeviceFeatures2(phys, &mut f2);
    r2.robustBufferAccess2 == VK_TRUE
}

unsafe fn query_transform_feedback_locked(phys: VkPhysicalDevice) -> (bool, bool) {
    if !query_device_extension_locked(phys, b"VK_EXT_transform_feedback") {
        return (false, false);
    }
    let mut xfb = crate::vk_ffi::VkPhysicalDeviceTransformFeedbackFeaturesEXT {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TRANSFORM_FEEDBACK_FEATURES_EXT,
        pNext: null_mut(),
        transformFeedback: 0,
        geometryStreams: 0,
    };
    let mut f2 = VkPhysicalDeviceFeatures2 {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        pNext: &mut xfb as *mut _ as *mut c_void,
        features: VkPhysicalDeviceFeatures::default(),
    };
    vkGetPhysicalDeviceFeatures2(phys, &mut f2);
    (xfb.transformFeedback == VK_TRUE, xfb.geometryStreams == VK_TRUE)
}

unsafe fn query_pipeline_cache_control_locked(phys: VkPhysicalDevice) -> bool {
    if !query_device_extension_locked(phys, b"VK_EXT_pipeline_creation_cache_control") {
        return false;
    }
    let mut pcc = crate::vk_ffi::VkPhysicalDevicePipelineCreationCacheControlFeatures {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PIPELINE_CREATION_CACHE_CONTROL_FEATURES,
        pNext: null_mut(),
        pipelineCreationCacheControl: 0,
    };
    let mut f2 = VkPhysicalDeviceFeatures2 {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        pNext: &mut pcc as *mut _ as *mut c_void,
        features: VkPhysicalDeviceFeatures::default(),
    };
    vkGetPhysicalDeviceFeatures2(phys, &mut f2);
    pcc.pipelineCreationCacheControl == VK_TRUE
}

pub(crate) unsafe fn create_swapchain_and_sync(req_w: u32, req_h: u32) -> bool {
    let (phys, dev, surf, q_fam) = {
        let vk = OVK_VK.lock();
        (vk.phys, vk.dev, vk.surface, vk.q_fam)
    };
    let _ = q_fam;
    if phys.is_null() || dev.is_null() || surf == VK_NULL_HANDLE {
        return false;
    }
    let mut caps = VkSurfaceCapabilitiesKHR::default();
    if vkGetPhysicalDeviceSurfaceCapabilitiesKHR(phys, surf, &mut caps) != VK_SUCCESS {
        return false;
    }
    let ext = if caps.currentExtent.width != u32::MAX {
        caps.currentExtent
    } else {
        VkExtent2D {
            width: req_w.clamp(caps.minImageExtent.width, caps.maxImageExtent.width),
            height: req_h.clamp(caps.minImageExtent.height, caps.maxImageExtent.height),
        }
    };

    let mut fmt_cnt = 0u32;
    let _ = vkGetPhysicalDeviceSurfaceFormatsKHR(phys, surf, &mut fmt_cnt, null_mut());
    let mut fmts = alloc::vec![VkSurfaceFormatKHR::default(); fmt_cnt.max(1) as usize];
    if fmt_cnt > 0 {
        let _ = vkGetPhysicalDeviceSurfaceFormatsKHR(phys, surf, &mut fmt_cnt, fmts.as_mut_ptr());
    }
    let mut chosen_fmt = if fmt_cnt > 0 {
        fmts[0]
    } else {
        VkSurfaceFormatKHR { format: VK_FORMAT_B8G8R8A8_UNORM, colorSpace: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR }
    };
    for f in fmts.iter().take(fmt_cnt as usize) {
        if (f.format == VK_FORMAT_R8G8B8A8_UNORM || f.format == VK_FORMAT_B8G8R8A8_UNORM)
            && f.colorSpace == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR
        {
            chosen_fmt = *f;
            break;
        }
    }

    let mut pm_cnt = 0u32;
    let _ = vkGetPhysicalDeviceSurfacePresentModesKHR(phys, surf, &mut pm_cnt, null_mut());
    let mut pms = alloc::vec![VK_PRESENT_MODE_FIFO_KHR; pm_cnt.max(1) as usize];
    if pm_cnt > 0 {
        let _ = vkGetPhysicalDeviceSurfacePresentModesKHR(phys, surf, &mut pm_cnt, pms.as_mut_ptr());
    }
    let sw_fifo = OVK_VK.lock().sw_fifo;
    let mut pres_mode: VkPresentModeKHR = VK_PRESENT_MODE_FIFO_KHR;
    if !sw_fifo {
        for &m in pms.iter().take(pm_cnt as usize) {
            if m == VK_PRESENT_MODE_IMMEDIATE_KHR || m == VK_PRESENT_MODE_MAILBOX_KHR {
                pres_mode = m;
                break;
            }
        }
    }

    let mut img_cnt = caps.minImageCount.max(2);
    if caps.maxImageCount > 0 && img_cnt > caps.maxImageCount {
        img_cnt = caps.maxImageCount;
    }

    let old_sw = OVK_VK.lock().swapchain;
    let comp_alpha = if (caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR) != 0 {
        VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR
    } else {
        VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR
    };
    let swci = VkSwapchainCreateInfoKHR {
        sType: VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
        pNext: null(),
        flags: 0,
        surface: surf,
        minImageCount: img_cnt,
        imageFormat: chosen_fmt.format,
        imageColorSpace: chosen_fmt.colorSpace,
        imageExtent: ext,
        imageArrayLayers: 1,
        imageUsage: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        imageSharingMode: VK_SHARING_MODE_EXCLUSIVE,
        queueFamilyIndexCount: 0,
        pQueueFamilyIndices: null(),
        preTransform: if (caps.supportedTransforms & VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR) != 0 {
            VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR
        } else {
            caps.currentTransform
        },
        compositeAlpha: comp_alpha,
        presentMode: pres_mode,
        clipped: VK_TRUE,
        oldSwapchain: old_sw,
    };
    let mut new_sw = VK_NULL_HANDLE;
    if vkCreateSwapchainKHR(dev, &swci, null(), &mut new_sw) != VK_SUCCESS {
        return false;
    }
    // Destroy old swapchain image views BEFORE destroying the old swapchain.
    let old_views = {
        let mut vk = OVK_VK.lock();
        let prev = vk.sw_views;
        vk.sw_views = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
        prev
    };
    for v in old_views {
        if v != VK_NULL_HANDLE {
            vkDestroyImageView(dev, v, null());
        }
    }
    if old_sw != VK_NULL_HANDLE {
        vkDestroySwapchainKHR(dev, old_sw, null());
    }

    let mut n_imgs = OVK_MAX_SW_IMAGES as u32;
    let mut imgs = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
    if vkGetSwapchainImagesKHR(dev, new_sw, &mut n_imgs, imgs.as_mut_ptr()) != VK_SUCCESS {
        return false;
    }
    let n_imgs = (n_imgs as usize).min(OVK_MAX_SW_IMAGES);
    let mut views = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
    for i in 0..n_imgs {
        let ivci = VkImageViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            pNext: null(),
            flags: 0,
            image: imgs[i],
            viewType: VK_IMAGE_VIEW_TYPE_2D,
            format: chosen_fmt.format,
            components: VkComponentMapping::default(),
            subresourceRange: VkImageSubresourceRange {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                baseMipLevel: 0,
                levelCount: 1,
                baseArrayLayer: 0,
                layerCount: 1,
            },
        };
        if vkCreateImageView(dev, &ivci, null(), &mut views[i]) != VK_SUCCESS {
            return false;
        }
    }

    {
        let mut vk = OVK_VK.lock();
        for i in 0..OVK_MAX_SW_IMAGES {
            vk.sw_imgs[i] = imgs[i];
            vk.sw_views[i] = views[i];
            vk.sw_layouts[i] = 0; // VK_IMAGE_LAYOUT_UNDEFINED
        }
        vk.swapchain = new_sw;
        vk.sw_fmt = chosen_fmt.format;
        vk.sw_w = ext.width;
        vk.sw_h = ext.height;
        vk.sw_img_cnt = n_imgs as u32;
        vk.sw_present_mode = pres_mode;

        let smci = VkSemaphoreCreateInfo { sType: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, pNext: null(), flags: 0 };
        for i in 0..OVK_FIF {
            if vk.sw_acq_sems[i] == VK_NULL_HANDLE {
                let _ = vkCreateSemaphore(dev, &smci, null(), &mut vk.sw_acq_sems[i]);
            }
            if vk.sw_pres_sems[i] == VK_NULL_HANDLE {
                let _ = vkCreateSemaphore(dev, &smci, null(), &mut vk.sw_pres_sems[i]);
            }
        }
    }

    if get_cmd_pool() == VK_NULL_HANDLE {
        let q_fam = OVK_VK.lock().q_fam;
        let cpci = VkCommandPoolCreateInfo {
            sType: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            pNext: null(),
            flags: VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
            queueFamilyIndex: q_fam,
        };
        let mut cp = VK_NULL_HANDLE;
        if vkCreateCommandPool(dev, &cpci, null(), &mut cp) != VK_SUCCESS {
            return false;
        }
        set_cmd_pool(cp);
    }

    if OVK_VK.lock().pipe_cache == VK_NULL_HANDLE {
        let freq = arm_get_system_tick_freq().max(1);
        let t_pc0 = arm_get_system_tick();
        let ppath = PIPE_CACHE_PATH.lock().clone();
        let cache_data = load_pipeline_cache_blob_locked(&ppath);
        let t_pc1 = arm_get_system_tick();
        let pcci = VkPipelineCacheCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            initialDataSize: cache_data.as_ref().map(|d| d.len()).unwrap_or(0),
            pInitialData: cache_data.as_ref().map(|d| d.as_ptr() as *const c_void).unwrap_or(null()),
        };
        let mut pc = VK_NULL_HANDLE;
        if vkCreatePipelineCache(dev, &pcci, null(), &mut pc) == VK_SUCCESS {
            let t_pc2 = arm_get_system_tick();
            log_rust_locked(format_args!(
                "[ouncevk] vk_pipeline.cache timing: read={} ms create={} ms",
                (t_pc1.wrapping_sub(t_pc0) * 1000) / freq,
                (t_pc2.wrapping_sub(t_pc1) * 1000) / freq,
            ));
            if let Some(ref d) = cache_data {
                // The file is already durable. Start the first save interval at
                // load, not at console boot (otherwise max_wait fires at once).
                LAST_PIPE_SAVE_TICK.store(t_pc2.max(1), Ordering::Relaxed);
                SAVED_CACHE_SIZE.store(d.len() as u32, Ordering::Relaxed);
                SAVED_CACHE_HASH.store(fnv1a64(d), Ordering::Relaxed);
            }
            OVK_VK.lock().pipe_cache = pc;
        } else {
            let pcci0 = VkPipelineCacheCreateInfo {
                sType: VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
                pNext: null(),
                flags: 0,
                initialDataSize: 0,
                pInitialData: null(),
            };
            if vkCreatePipelineCache(dev, &pcci0, null(), &mut pc) == VK_SUCCESS {
                OVK_VK.lock().pipe_cache = pc;
            }
        }
    }
    true
}

/// Reads the saved pipeline cache blob: `vk_pipeline.cache`, or the complete `.tmp` left by a save
/// that was ended between removing the old file and the rename (`write_file_atomic_locked` never
/// writes into `.tmp`: it only gets a complete file by rename, so it cannot be cut off). The header
/// is checked against the device; a blob of another device or driver build is not given to the
/// driver (the driver would ignore it too, this only makes it visible in the log).
/// Caller holds the SHIM lock and no table lock.
unsafe fn load_pipeline_cache_blob_locked(ppath: &str) -> Option<Vec<u8>> {
    if ppath.is_empty() {
        return None;
    }
    let mut from_tmp = false;
    let mut data = read_file_bytes(ppath);
    if data.is_none() {
        data = read_file_bytes(&format!("{}.tmp", ppath));
        from_tmp = data.is_some();
    }
    let d = data?;
    let (vendor, device, uuid) = {
        let vk = OVK_VK.lock();
        (vk.phys_props.vendorID, vk.phys_props.deviceID, vk.phys_props.pipelineCacheUUID)
    };
    let chk = check_cache_blob(&d, vendor, device, &uuid);
    log_rust_locked(format_args!(
        "[ouncevk] vk_pipeline.cache load: {} bytes{} header={:?}",
        d.len(),
        if from_tmp { " (from .tmp)" } else { "" },
        chk
    ));
    if chk == CacheBlobCheck::Ok {
        Some(d)
    } else {
        None
    }
}

fn save_gate(freq: u64, saved_size: u32) -> SaveGate {
    // A snapshot rewrites the entire cache under SHIM. Amortize large files
    // at ~256 KiB/s, bounded so even a constantly changing cache gets saved.
    let gap = u64::from(saved_size).div_ceil(256 * 1024).clamp(15, 120);
    SaveGate { quiet: freq * 4, max_wait: freq * 45, burst: 256, min_gap: freq * gap }
}

fn pipe_cache_save_due() -> bool {
    let gate = save_gate(arm_get_system_tick_freq().max(1), SAVED_CACHE_SIZE.load(Ordering::Relaxed));
    let now = arm_get_system_tick();
    // The tick of the last try, good or failed.
    let last_save = LAST_PIPE_SAVE_TICK.load(Ordering::Relaxed);
    gate.should_save(
        PIPES_CREATED_COUNT.load(Ordering::Relaxed),
        PIPES_SAVED_COUNT.load(Ordering::Relaxed),
        now,
        LAST_CREATE_TICK.load(Ordering::Relaxed),
        last_save,
    ) && gate.retry_due(PIPE_SAVE_FAILS.load(Ordering::Relaxed), now, last_save)
}

/// Saves the Vulkan pipeline cache to SD if new pipelines were compiled and the save gate
/// (`kanso_vk::pipe_gaps::SaveGate`, including the size-dependent minimum interval) is open.
/// Caller MUST hold `SHIM_LOCK` (`kanso_shims_tls_enter`).
pub(crate) unsafe fn maybe_save_pipeline_cache_locked(cur_frame: u32) {
    if !pipe_cache_save_due() {
        return;
    }
    save_pipeline_cache_now_locked(cur_frame);
}

pub(crate) fn pipe_cache_bg_in_flight() -> bool {
    PIPE_SAVE_IN_FLIGHT.load(Ordering::Acquire)
}

pub(crate) fn mark_pipe_cache_stopping() {
    PIPE_SAVE_STOP.store(true, Ordering::Release);
}

pub(crate) unsafe fn stop_bg_pipeline_cache_saver() {
    PIPE_SAVE_STOP.store(true, Ordering::Release);
    for _ in 0..200 {
        if !PIPE_SAVE_IN_FLIGHT.load(Ordering::Acquire) {
            break;
        }
        svcSleepThread(10_000_000);
    }
}

struct BgSaveInFlightGuard;

impl Drop for BgSaveInFlightGuard {
    fn drop(&mut self) {
        PIPE_SAVE_IN_FLIGHT.store(false, Ordering::Release);
    }
}

unsafe fn save_pipeline_cache_bg(cur_frame: u32) {
    PIPE_SAVE_IN_FLIGHT.store(true, Ordering::Release);
    let _in_flight = BgSaveInFlightGuard;
    let freq = arm_get_system_tick_freq().max(1);

    let mut init_guard = None;
    for _ in 0..15 {
        if PIPE_SAVE_STOP.load(Ordering::Acquire) {
            return;
        }
        if let Some(g) = kanso_shims_tls_try_enter() {
            init_guard = Some(g);
            break;
        }
        svcSleepThread(2_000_000);
    }
    if PIPE_SAVE_STOP.load(Ordering::Acquire) {
        if let Some(g) = init_guard {
            kanso_shims_tls_exit(g);
        }
        return;
    }

    let (created, ppath, buf, get_ms, stopped) = {
        let guard = init_guard.unwrap_or_else(|| kanso_shims_tls_enter());
        let t0 = arm_get_system_tick();
        let stopped = PIPE_SAVE_STOP.load(Ordering::Acquire);
        let created = PIPES_CREATED_COUNT.load(Ordering::Relaxed);
        let ppath = if stopped { String::new() } else { PIPE_CACHE_PATH.lock().clone() };
        let (dev, pc) = if stopped {
            (null_mut(), VK_NULL_HANDLE)
        } else {
            let vk = OVK_VK.lock();
            (vk.dev, vk.pipe_cache)
        };
        let mut sz = 0usize;
        let mut buf = Vec::new();
        if !stopped && !ppath.is_empty() && !dev.is_null() && pc != VK_NULL_HANDLE {
            if vkGetPipelineCacheData(dev, pc, &mut sz, null_mut()) == VK_SUCCESS && sz >= 32 {
                buf.resize(sz, 0);
                if vkGetPipelineCacheData(dev, pc, &mut sz, buf.as_mut_ptr() as *mut c_void) == VK_SUCCESS && sz >= 32 {
                    buf.truncate(sz);
                } else {
                    buf.clear();
                }
            }
        }
        let get_ms = arm_get_system_tick().saturating_sub(t0).saturating_mul(1000) / freq;
        kanso_shims_tls_exit(guard);
        (created, ppath, buf, get_ms, stopped)
    };

    if stopped || ppath.is_empty() {
        return;
    }

    let sz = buf.len();
    let mut saved_bytes = 0usize;
    let mut unchanged = false;
    let mut ok = false;
    let mut write_ms = 0u64;
    let mut chunk_max_ms = 0u64;
    let mut max_lock_ms = get_ms;

    if sz >= 32 {
        let h = fnv1a64(&buf);
        if sz as u32 == SAVED_CACHE_SIZE.load(Ordering::Relaxed) && h == SAVED_CACHE_HASH.load(Ordering::Relaxed) {
            unchanged = true;
            saved_bytes = sz;
            ok = true;
        } else {
            let tw0 = arm_get_system_tick();
            let (w_ok, cmax) = write_file_atomic_chunked(&ppath, &buf, || PIPE_SAVE_STOP.load(Ordering::Acquire));
            write_ms = arm_get_system_tick().saturating_sub(tw0).saturating_mul(1000) / freq;
            chunk_max_ms = cmax;
            max_lock_ms = max_lock_ms.max(chunk_max_ms);
            if !w_ok && PIPE_SAVE_STOP.load(Ordering::Acquire) {
                return;
            }
            if w_ok {
                SAVED_CACHE_SIZE.store(sz as u32, Ordering::Relaxed);
                SAVED_CACHE_HASH.store(h, Ordering::Relaxed);
                saved_bytes = sz;
                ok = true;
            }
        }
    }

    let t_end = arm_get_system_tick();
    LAST_PIPE_SAVE_FRAME.store(cur_frame, Ordering::Relaxed);
    LAST_PIPE_SAVE_TICK.store(t_end.max(1), Ordering::Relaxed);
    if ok {
        PIPES_SAVED_COUNT.store(created, Ordering::Relaxed);
        PIPE_SAVE_FAILS.store(0, Ordering::Relaxed);
        if !unchanged {
            TOTALS.cache_saves.fetch_add(1, Ordering::Relaxed);
            let kb = (saved_bytes + 512) / 1024;
            let guard = kanso_shims_tls_enter();
            crate::ovk_vk::toast::toast_push_locked(
                &format!("Pipeline cache saved ({} pipes, {} KB)", created, kb),
                1,
                150,
            );
            log_rust_locked(format_args!(
                "[ouncevk] saved vk_pipeline.cache ({} bytes, pipes={}, bg get={}ms write={}ms chunk_max={}ms max_lock={}ms)",
                saved_bytes, created, get_ms, write_ms, chunk_max_ms, max_lock_ms
            ));
            kanso_shims_tls_exit(guard);
        }
    } else if PIPE_SAVE_FAILS.fetch_add(1, Ordering::Relaxed) == 0 {
        let guard = kanso_shims_tls_enter();
        log_rust_locked(format_args!(
            "[ouncevk] vk_pipeline.cache save FAILED ({} bytes, bg get={}ms write={}ms max_lock={}ms); the next tries wait longer",
            sz, get_ms, write_ms, max_lock_ms
        ));
        kanso_shims_tls_exit(guard);
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe extern "C" fn pipe_cache_bg_entry(_arg: *mut c_void) {
    let mut trace_ticks = 0u32;
    while !PIPE_SAVE_STOP.load(Ordering::Acquire) {
        svcSleepThread(250_000_000);
        if PIPE_SAVE_STOP.load(Ordering::Acquire) {
            break;
        }
        trace_ticks = trace_ticks.wrapping_add(1);
        if trace_ticks.is_multiple_of(8) {
            crate::tracechan::load_from_file(crate::tracechan::TRACE_FILE);
        }
        let req_frame = PIPE_SAVE_REQUESTED.swap(0, Ordering::AcqRel);
        if req_frame == 0 {
            continue;
        }
        save_pipeline_cache_bg(req_frame);
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn ensure_bg_pipeline_cache_saver_started() -> bool {
    use crate::ffi_switch::{threadCreate, threadStart, Thread};
    #[repr(C, align(4096))]
    struct BgStack([u8; 0x10000]);
    static mut BG_STACK: BgStack = BgStack([0; 0x10000]);
    static mut BG_THREAD: core::mem::MaybeUninit<Thread> = core::mem::MaybeUninit::zeroed();

    if PIPE_SAVE_THREAD_STARTED.load(Ordering::Acquire) {
        return true;
    }
    if PIPE_SAVE_THREAD_STARTED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return true;
    }
    unsafe {
        let guard = kanso_shims_tls_enter();
        let thr = (&raw mut BG_THREAD).cast::<Thread>();
        let stk = (&raw mut BG_STACK).cast::<c_void>();
        let mut rc = 1;
        for prio in [0x34, 0x3B, 0x2C] {
            rc = threadCreate(thr, pipe_cache_bg_entry, core::ptr::null_mut(), stk, 0x10000, prio, -2);
            if rc == 0 {
                rc = threadStart(thr);
                break;
            }
        }
        let cores_rc = if rc == 0 { crate::bootwd::allow_all_cores(thr) } else { 0 };
        log_rust_locked(format_args!("[ouncevk] pipe-cache bg saver rc=0x{:x} cores_rc=0x{:x}", rc, cores_rc));
        kanso_shims_tls_exit(guard);
        rc == 0
    }
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
fn ensure_bg_pipeline_cache_saver_started() -> bool {
    false
}

/// Snapshot save. Without `force` it schedules the asynchronous background save if due. With
/// `force` (last snapshot of a run or device teardown) it saves synchronously under `SHIM_LOCK`.
/// Returns false only when a needed write failed.
/// Caller MUST hold `SHIM_LOCK` and no table lock.
pub(crate) unsafe fn save_pipeline_cache_if_dirty_locked(force: bool) -> bool {
    let created = PIPES_CREATED_COUNT.load(Ordering::Relaxed);
    if created == PIPES_SAVED_COUNT.load(Ordering::Relaxed) {
        return true;
    }
    if !force {
        if pipe_cache_save_due() && !PIPE_SAVE_IN_FLIGHT.load(Ordering::Acquire) {
            PIPE_SAVE_REQUESTED.store(crate::ovk_vk::present::present_count().max(1), Ordering::Release);
            let _ = ensure_bg_pipeline_cache_saver_started();
        }
        return true;
    }
    if PIPE_SAVE_IN_FLIGHT.load(Ordering::Acquire) {
        return true;
    }
    save_pipeline_cache_now_locked(crate::ovk_vk::present::present_count())
}

unsafe fn save_pipeline_cache_now_locked(cur_frame: u32) -> bool {
    let t0 = arm_get_system_tick();
    let created = PIPES_CREATED_COUNT.load(Ordering::Relaxed);
    let ppath = PIPE_CACHE_PATH.lock().clone();
    if ppath.is_empty() {
        return false;
    }
    let (dev, pc) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.pipe_cache)
    };
    if dev.is_null() || pc == VK_NULL_HANDLE {
        return false;
    }

    let mut sz = 0usize;
    let mut saved_bytes = 0usize;
    let mut unchanged = false;
    let mut ok = false;
    if vkGetPipelineCacheData(dev, pc, &mut sz, null_mut()) == VK_SUCCESS && sz >= 32 {
        let mut buf = alloc::vec![0u8; sz];
        if vkGetPipelineCacheData(dev, pc, &mut sz, buf.as_mut_ptr() as *mut c_void) == VK_SUCCESS && sz >= 32 {
            buf.truncate(sz);
            let h = fnv1a64(&buf);
            if sz as u32 == SAVED_CACHE_SIZE.load(Ordering::Relaxed) && h == SAVED_CACHE_HASH.load(Ordering::Relaxed) {
                unchanged = true;
                saved_bytes = sz;
                ok = true;
            } else if write_file_atomic_locked(&ppath, &buf) {
                SAVED_CACHE_SIZE.store(sz as u32, Ordering::Relaxed);
                SAVED_CACHE_HASH.store(h, Ordering::Relaxed);
                saved_bytes = sz;
                ok = true;
            }
        }
    }
    let t1 = arm_get_system_tick();
    // Every game thread that needs the shim lock waited this long.
    let held_ms = t1.saturating_sub(t0).saturating_mul(1000) / arm_get_system_tick_freq().max(1);
    if ok {
        PIPES_SAVED_COUNT.store(created, Ordering::Relaxed);
        PIPE_SAVE_FAILS.store(0, Ordering::Relaxed);
    } else if PIPE_SAVE_FAILS.fetch_add(1, Ordering::Relaxed) == 0 {
        log_rust_locked(format_args!(
            "[ouncevk] vk_pipeline.cache save FAILED ({} bytes, {} ms); the next tries wait longer",
            sz, held_ms
        ));
    }
    LAST_PIPE_SAVE_FRAME.store(cur_frame, Ordering::Relaxed);
    LAST_PIPE_SAVE_TICK.store(t1.max(1), Ordering::Relaxed);

    if ok && !unchanged {
        TOTALS.cache_saves.fetch_add(1, Ordering::Relaxed);
        let kb = (saved_bytes + 512) / 1024;
        crate::ovk_vk::toast::toast_push_locked(
            &format!("Pipeline cache saved ({} pipes, {} KB)", created, kb),
            1,
            150,
        );
        log_rust_locked(format_args!(
            "[ouncevk] saved vk_pipeline.cache ({} bytes, pipes={}, shim lock held {} ms)",
            saved_bytes, created, held_ms
        ));
    }
    ok
}

pub(crate) unsafe fn maybe_save_pipeline_cache(cur_frame: u32) {
    if PIPE_SAVE_STOP.load(Ordering::Acquire) || PIPE_SAVE_IN_FLIGHT.load(Ordering::Acquire) || !pipe_cache_save_due() {
        return;
    }
    PIPE_SAVE_REQUESTED.store(cur_frame.max(1), Ordering::Release);
    let _ = ensure_bg_pipeline_cache_saver_started();
}

pub(crate) unsafe fn log_vi2_state(tag: &str) {
    let mut hz = 0u32;
    let mut vrr = false;
    let mut cap = Vi2DisplayModeCapability::default();
    let guard = kanso_shims_tls_enter();
    let mut disp: *mut Vi2Display = null_mut();
    let r0 = nwindowGetVi2Display(nwindowGetDefault(), &mut disp);
    let mut r1 = 0u32;
    let mut r2 = 0u32;
    if r_succeeded(r0) && !disp.is_null() {
        r1 = vi2QueryDisplayRefreshRate(disp, &mut hz, &mut vrr);
        r2 = vi2QueryDisplayModeCapability(disp, &mut cap);
    }
    kanso_shims_tls_exit(guard);
    log_rust(format_args!(
        "[ouncevk] vi2({}): disp_rc=0x{:x} hz={} vrr={} r1=0x{:x} rates=0x{:x}/0x{:x} hdr=0x{:x} r2=0x{:x}",
        tag, r0, hz, vrr as u8, r1, cap.refresh_rates, cap.refresh_rates_secondary, cap.hdr_output_formats, r2
    ));
}

pub(crate) unsafe fn ensure_surface_for_window(nw: *mut c_void) -> bool {
    if !nw.is_null() {
        OVK_VK.lock().native_window = nw;
    }
    ensure_nvn_device()
}

/// Sends the driver's own log lines to `mesa.log` in the run folder (`shims::run_logs`), as the path for Switch 2 titles does. The driver
/// writes there why it refused memory; without the file that reason is lost (seen on Octopath Traveler II:
/// `vkAllocateMemory` gave "out of device memory" and no log said which limit was reached).
/// Must run before `vkCreateInstance`. Caller holds the SHIM lock.
unsafe fn apply_mesa_log_locked() {
    setenv(c"MESA_LOG".as_ptr(), c"file".as_ptr(), 1);
    let mesa_log = crate::shims::run_logs::path(crate::shims::run_logs::MESA_LOG);
    setenv(c"MESA_LOG_FILE".as_ptr(), mesa_log.as_ptr(), 1);
    setenv(c"MESA_LOG_LEVEL".as_ptr(), c"info".as_ptr(), 1);
}

/// The size limit of the driver's shader cache on the card (`MESA_SHADER_CACHE_MAX_SIZE`, Mesa's notation).
///
/// The driver build sets 256M (`shader-cache-max-size`). The cache is one file per driver build for all games;
/// once it reaches the limit the driver stores no new shader and says "is full", with free space on the card
/// (Super Smash Bros. Ultimate alone compiles about 7800 programs, run 2026-12-09-ssbu21). A game then compiles
/// its shaders again at each start. 2 GiB stays below the 4 GiB file limit of FAT32 cards.
pub(crate) const SHADER_CACHE_MAX_SIZE: &core::ffi::CStr = c"2G";

/// Sets the size limit of the driver's shader cache ([`SHADER_CACHE_MAX_SIZE`]). Must run before
/// `vkCreateInstance`. Caller holds the SHIM lock.
pub(crate) unsafe fn apply_shader_cache_size_locked() {
    setenv(c"MESA_SHADER_CACHE_MAX_SIZE".as_ptr(), SHADER_CACHE_MAX_SIZE.as_ptr(), 1);
}

/// Flag files for Mesa's own on-disk shader cache (default: untouched, Mesa decides):
/// `sdmc:/kanso/mesa_cache_off` sets `MESA_SHADER_CACHE_DISABLE=true`;
/// `sdmc:/kanso/mesa_cache_title` sets `MESA_SHADER_CACHE_DIR=sdmc:/kanso/<tid>/mesa_cache`.
/// Must run before `vkCreateInstance`: Mesa reads the environment when it sets up the device.
/// Caller holds the SHIM lock and no table lock.
unsafe fn apply_mesa_cache_flags_locked() {
    if file_exists_non_dir("sdmc:/kanso/mesa_cache_off") {
        setenv(c"MESA_SHADER_CACHE_DISABLE".as_ptr(), c"true".as_ptr(), 1);
        log_rust_locked(format_args!("[ouncevk] mesa_cache_off: MESA_SHADER_CACHE_DISABLE=true"));
    } else if file_exists_non_dir("sdmc:/kanso/mesa_cache_title") {
        let (tid, n) = {
            let vk = OVK_VK.lock();
            (vk.tid_hex, vk.tid_hex_len)
        };
        if let Ok(t) = core::str::from_utf8(&tid[..n.min(tid.len())]) {
            if !t.is_empty() {
                let dir = format!("sdmc:/kanso/{}/mesa_cache\0", t);
                setenv(c"MESA_SHADER_CACHE_DIR".as_ptr(), dir.as_ptr() as *const c_char, 1);
                log_rust_locked(format_args!(
                    "[ouncevk] mesa_cache_title: MESA_SHADER_CACHE_DIR={}",
                    dir.trim_end_matches('\0')
                ));
            }
        }
    }
}

/// Flag file `sdmc:/kanso/nvk_debug` for a measurement: its first line goes into the environment variable
/// `NVK_DEBUG` of the driver, for example `no_cbuf` (bind no uniform buffer as a constant buffer of the GPU),
/// `push_sync` (wait for each batch of commands) or `full_cmd_flush`. More than one option: `a,b`.
/// Without the file the variable is untouched. The file stays on the card; remove it after the measurement.
/// Must run before `vkCreateInstance`: the driver reads the variable when the instance is created.
/// Caller holds the SHIM lock.
unsafe fn apply_nvk_debug_flag_locked() {
    let Some(file) = read_file_bytes("sdmc:/kanso/nvk_debug") else {
        return;
    };
    match driver_env_value(&file) {
        Some(value) => {
            let c_value = format!("{value}\0");
            setenv(c"NVK_DEBUG".as_ptr(), c_value.as_ptr() as *const c_char, 1);
            log_rust_locked(format_args!("[ouncevk] nvk_debug: NVK_DEBUG={value}"));
            let p = crate::shims::run_logs::path("stderr.log");
            let fd = open(p.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644);
            if fd >= 0 {
                let r = dup2(fd, 2);
                close(fd);
                log_rust_locked(format_args!("[ouncevk] nvk_debug: stderr -> {} (dup2={})", p.as_str(), r));
            }
        }
        None => log_rust_locked(format_args!(
            "[ouncevk] nvk_debug: the file has no usable value (small letters, digits, _ and , in the first line)"
        )),
    }
}

/// Flag file `sdmc:/kanso/nak_debug` for a measurement: its first line goes into the environment variable
/// `NAK_DEBUG` of the compiler (for example `spill`, `nougpr,serial`, `print`).
/// Redirects `stderr` to `stderr.log` only when `print` is present to avoid FAT32 slowdown.
/// Caller holds the SHIM lock.
unsafe fn apply_nak_debug_flag_locked() {
    let Some(file) = read_file_bytes("sdmc:/kanso/nak_debug") else {
        return;
    };
    match driver_env_value(&file) {
        Some(value) => {
            let c_value = format!("{value}\0");
            setenv(c"NAK_DEBUG".as_ptr(), c_value.as_ptr() as *const c_char, 1);
            log_rust_locked(format_args!("[ouncevk] nak_debug: NAK_DEBUG={value}"));
            if value.split(',').any(|part| part.trim() == "print") {
                let p = crate::shims::run_logs::path("stderr.log");
                let fd = open(p.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644);
                if fd >= 0 {
                    let r = dup2(fd, 2);
                    close(fd);
                    log_rust_locked(format_args!("[ouncevk] nak_debug: stderr -> {} (dup2={})", p.as_str(), r));
                }
            }
        }
        None => log_rust_locked(format_args!(
            "[ouncevk] nak_debug: the file has no usable value (small letters, digits, _ and , in the first line)"
        )),
    }
}

/// The devices that [`probe_nv_devices_locked`] opens: the video decoder, the video converter, the picture
/// decoder and the memory device that the SDK of a Switch 1 game opens for a video, and the control device of
/// the GPU as a device that is known to open (the driver opens and closes it more than one time itself).
///
/// Measured on a Switch 2 with Super Mario Galaxy (2026-12-08): the first four give the result 0x255c (libnx:
/// the file operation failed), so this connection does not have them. In that run the known device was the GPU
/// channel `/dev/nvhost-gpu`: it opened, and the run did not come back to the menu at its end. The GPU channel
/// is not in the list for that reason; no run has shown that the open and close of it was the cause.
const NV_PROBE_DEVICES: [&core::ffi::CStr; 5] =
    [c"/dev/nvhost-nvdec", c"/dev/nvhost-vic", c"/dev/nvhost-nvjpg", c"/dev/nvmap", c"/dev/nvhost-ctrl-gpu"];

/// Flag file `sdmc:/kanso/nv_probe` for a measurement: opens each device of [`NV_PROBE_DEVICES`] on the
/// connection of the loader to the NVIDIA driver service, logs the result and closes it again. The answer
/// says which hardware a game could reach through the loader. The file stays on the card.
/// Must run after the Vulkan device is there: the driver starts the connection. Runs one time in a run, from
/// the start of the NVN device or from the first swapchain of a game that uses Vulkan itself.
/// Caller holds the SHIM lock.
pub(crate) unsafe fn probe_nv_devices_locked() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    probe_svcs_locked();
    if !file_exists_non_dir("sdmc:/kanso/nv_probe") {
        return;
    }
    for path in NV_PROBE_DEVICES {
        let mut fd = 0u32;
        let rc = crate::ffi_switch::nvOpen(&mut fd, path.as_ptr());
        log_rust_locked(format_args!(
            "[ouncevk] nv_probe: open {} -> result {rc:#x} fd {fd}",
            path.to_str().unwrap_or("?")
        ));
        if rc == 0 {
            let rc = crate::ffi_switch::nvClose(fd);
            if rc != 0 {
                log_rust_locked(format_args!("[ouncevk] nv_probe: close -> result {rc:#x}"));
            }
        }
    }
}

/// Flag files for a measurement of kernel calls that no game had made in Kanso before the emulated `nvdrv`
/// service made them: `sdmc:/kanso/svc_probe_event` calls `svcCreateEvent` (and closes both handles),
/// `sdmc:/kanso/svc_probe_limit` reads the event limit of the process (`svcGetInfo` 9, then
/// `svcGetResourceLimitLimitValue` and `svcGetResourceLimitCurrentValue`). Each call is logged before and after
/// it runs. Runs on a game thread with the SHIM lock, on the stack of the thread, at the time of
/// [`probe_nv_devices_locked`].
///
/// Why: Super Mario Galaxy ended without a crash report, the whole screen black, inside the first of these
/// calls that the service made, on its own stack (runs mario14 to mario17, 2026-12-08). This tells whether the
/// call itself ends the process, or the place it is made from.
unsafe fn probe_svcs_locked() {
    use crate::ffi_switch::{
        svcCloseHandle, svcCreateEvent, svcGetInfo, svcGetResourceLimitCurrentValue, svcGetResourceLimitLimitValue,
    };
    if file_exists_non_dir("sdmc:/kanso/svc_probe_event") {
        log_rust_locked(format_args!("[svc_probe] svcCreateEvent: calling"));
        let (mut w, mut r) = (0u32, 0u32);
        let rc = svcCreateEvent(&mut w, &mut r);
        log_rust_locked(format_args!("[svc_probe] svcCreateEvent -> {rc:#x} w {w:#x} r {r:#x}"));
        if rc == 0 {
            let a = svcCloseHandle(w);
            let b = svcCloseHandle(r);
            log_rust_locked(format_args!("[svc_probe] closed the two handles -> {a:#x} {b:#x}"));
        }
    }
    if file_exists_non_dir("sdmc:/kanso/svc_probe_limit") {
        log_rust_locked(format_args!("[svc_probe] svcGetInfo(resource limit): calling"));
        let mut h64 = 0u64;
        let rc = svcGetInfo(&mut h64, 9, 0, 0);
        log_rust_locked(format_args!("[svc_probe] svcGetInfo(resource limit) -> {rc:#x} handle {h64:#x}"));
        if rc == 0 {
            let h = h64 as u32;
            let (mut lim, mut cur) = (-1i64, -1i64);
            log_rust_locked(format_args!("[svc_probe] svcGetResourceLimitLimitValue: calling"));
            let a = svcGetResourceLimitLimitValue(&mut lim, h, 2);
            log_rust_locked(format_args!("[svc_probe] svcGetResourceLimitLimitValue(events) -> {a:#x} {lim}"));
            let b = svcGetResourceLimitCurrentValue(&mut cur, h, 2);
            log_rust_locked(format_args!("[svc_probe] svcGetResourceLimitCurrentValue(events) -> {b:#x} {cur}"));
            if h != 0 {
                let _ = svcCloseHandle(h);
            }
        }
    }
}

pub(crate) unsafe fn ensure_nvn_device() -> bool {
    if OVK_VK.lock().active {
        return true;
    }
    let guard = kanso_shims_tls_enter();
    if OVK_VK.lock().active {
        kanso_shims_tls_exit(guard);
        return true;
    }
    crate::splash::close();
    apply_mesa_log_locked();
    apply_shader_cache_size_locked();
    apply_mesa_cache_flags_locked();
    apply_nvk_debug_flag_locked();
    apply_nak_debug_flag_locked();

    let ext0 = c"VK_KHR_surface".as_ptr();
    let ext1 = c"VK_NN_vi_surface".as_ptr();
    let inst_exts = [ext0, ext1];
    let app = VkApplicationInfo {
        sType: VK_STRUCTURE_TYPE_APPLICATION_INFO,
        pNext: null(),
        pApplicationName: c"Kanso OunceVK".as_ptr(),
        applicationVersion: vk_make_api_version(0, 0, 1, 2),
        pEngineName: c"nxkit-ouncevk".as_ptr(),
        engineVersion: vk_make_api_version(0, 1, 0, 0),
        apiVersion: vk_make_api_version(0, 1, 2, 0),
    };
    let ici = VkInstanceCreateInfo {
        sType: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        pApplicationInfo: &app,
        enabledLayerCount: 0,
        ppEnabledLayerNames: null(),
        enabledExtensionCount: 2,
        ppEnabledExtensionNames: inst_exts.as_ptr(),
    };
    let mut inst: *mut c_void = null_mut();
    let vrc = vkCreateInstance(&ici, null(), &mut inst);
    if vrc != VK_SUCCESS {
        kanso_shims_tls_exit(guard);
        log_rust(format_args!("[ouncevk] vkCreateInstance failed: {}", vrc));
        return false;
    }

    let mut phys_cnt = 4u32;
    let mut phys = [null_mut(); 4];
    let _ = vkEnumeratePhysicalDevices(inst, &mut phys_cnt, phys.as_mut_ptr());
    if phys_cnt == 0 {
        vkDestroyInstance(inst, null());
        kanso_shims_tls_exit(guard);
        log_rust(format_args!("[ouncevk] vkEnumeratePhysicalDevices returned 0"));
        return false;
    }
    let pdev = phys[0];
    let mut props = crate::vk_ffi::VkPhysicalDeviceProperties::default();
    vkGetPhysicalDeviceProperties(pdev, &mut props);

    let dims = {
        let vk = OVK_VK.lock();
        compute_window_dims(&vk.cfg)
    };
    let target_fps = OVK_VK.lock().cfg.pack.target_fps;
    let win = nwindowGetDefault();
    let _ = nwindowSetModeDimensions(win, dims.handheld_w, dims.handheld_h, dims.docked_w, dims.docked_h);
    let req_120 = if target_fps >= 120 { 120 } else { 60 };
    let fr_rc = nwindowSetFrameRates(win, req_120, 60, true);
    log_rust_locked(format_args!("[ouncevk] nwindowSetFrameRates({}, 60, vrr=1) -> 0x{:x}", req_120, fr_rc));

    let vsci = VkViSurfaceCreateInfoNN {
        sType: VK_STRUCTURE_TYPE_VI_SURFACE_CREATE_INFO_NN,
        pNext: null(),
        flags: 0,
        window: win as *mut c_void,
    };
    let mut surface = VK_NULL_HANDLE;
    if vkCreateViSurfaceNN(inst, &vsci, null(), &mut surface) != VK_SUCCESS {
        vkDestroyInstance(inst, null());
        kanso_shims_tls_exit(guard);
        return false;
    }

    let mut qf_cnt = 16u32;
    let mut qprops = [VkQueueFamilyProperties::default(); 16];
    vkGetPhysicalDeviceQueueFamilyProperties(pdev, &mut qf_cnt, qprops.as_mut_ptr());
    let mut q_fam = 0u32;
    for (i, qp) in qprops.iter().take((qf_cnt as usize).min(16)).enumerate() {
        let mut sup = 0u32;
        let _ = vkGetPhysicalDeviceSurfaceSupportKHR(pdev, i as u32, surface, &mut sup);
        if (qp.queueFlags & VK_QUEUE_GRAPHICS_BIT) != 0 && sup != 0 {
            q_fam = i as u32;
            break;
        }
    }

    let qprio = 1.0f32;
    let dqci = VkDeviceQueueCreateInfo {
        sType: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        queueFamilyIndex: q_fam,
        queueCount: 1,
        pQueuePriorities: &qprio,
    };

    let dcc_ok = query_depth_clip_control_locked(pdev);
    let mut dcc_f = VkPhysicalDeviceDepthClipControlFeaturesEXT {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_CONTROL_FEATURES_EXT,
        pNext: null_mut(),
        depthClipControl: VK_TRUE,
    };
    // Every feature the GPU reports is enabled, `depthBounds` (for nvnCommandBufferSetDepthBounds) too.
    let mut dev_feats = VkPhysicalDeviceFeatures::default();
    vkGetPhysicalDeviceFeatures(pdev, &mut dev_feats);
    let depth_bounds_feature = dev_feats.depthBounds == VK_TRUE;
    let eds_ok = query_extended_dynamic_state_locked(pdev);
    let mut eds_f = crate::vk_ffi::VkPhysicalDeviceExtendedDynamicStateFeaturesEXT {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTENDED_DYNAMIC_STATE_FEATURES_EXT,
        pNext: if dcc_ok { &mut dcc_f as *mut _ as *mut c_void } else { null_mut() },
        extendedDynamicState: VK_TRUE,
    };
    let sdp_next: *mut c_void = if eds_ok { &mut eds_f as *mut _ as *mut c_void } else { eds_f.pNext };
    let mut sdp_f = VkPhysicalDeviceShaderDrawParametersFeatures {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_DRAW_PARAMETERS_FEATURES,
        pNext: sdp_next,
        shaderDrawParameters: VK_TRUE,
    };
    // MEASUREMENT (near clip probe): with the flag file `sdmc:/kanso/depth_clamp_zero_one` the device gets
    // the feature of VK_EXT_depth_clamp_zero_one, so that one build shows the probe with and without it.
    let dczo_ok = {
        let mut st = crate::ffi_switch::CStat::default();
        crate::ffi_switch::stat(c"sdmc:/kanso/depth_clamp_zero_one".as_ptr(), &mut st) == 0
            && query_device_extension_locked(pdev, b"VK_EXT_depth_clamp_zero_one")
    };
    let mut dczo_f = crate::vk_ffi::VkPhysicalDeviceDepthClampZeroOneFeaturesEXT {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLAMP_ZERO_ONE_FEATURES_EXT,
        pNext: &mut sdp_f as *mut _ as *mut c_void,
        depthClampZeroOne: VK_TRUE,
    };
    log_rust_locked(format_args!("[ouncevk] depth clamp to 0..1 (VK_EXT_depth_clamp_zero_one): {}", dczo_ok as u8));
    let r2_ok = query_robustness2_locked(pdev);
    log_rust_locked(format_args!("[ouncevk] robustBufferAccess2 (VK_EXT_robustness2): {}", r2_ok as u8));
    let (xfb_ok, xfb_gs) = query_transform_feedback_locked(pdev);
    log_rust_locked(format_args!(
        "[ouncevk] VK_EXT_transform_feedback supported: {} (geom_streams={})",
        xfb_ok as u8, xfb_gs as u8
    ));
    let pcc_ok = query_pipeline_cache_control_locked(pdev);
    log_rust_locked(format_args!(
        "[ouncevk] pipeline cache control (VK_EXT_pipeline_creation_cache_control): {}",
        pcc_ok as u8
    ));
    let r2_next = if dczo_ok { &mut dczo_f as *mut _ as *mut c_void } else { &mut sdp_f as *mut _ as *mut c_void };
    let mut r2_f = crate::vk_ffi::VkPhysicalDeviceRobustness2FeaturesEXT {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ROBUSTNESS_2_FEATURES_EXT,
        pNext: r2_next,
        robustBufferAccess2: VK_TRUE,
        robustImageAccess2: 0,
        nullDescriptor: 0,
    };
    let mut dev_pnext: *mut c_void = if r2_ok { &mut r2_f as *mut _ as *mut c_void } else { r2_next };
    let mut xfb_f = crate::vk_ffi::VkPhysicalDeviceTransformFeedbackFeaturesEXT {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TRANSFORM_FEEDBACK_FEATURES_EXT,
        pNext: dev_pnext,
        transformFeedback: VK_TRUE,
        geometryStreams: if xfb_gs { VK_TRUE } else { crate::vk_ffi::VK_FALSE },
    };
    if xfb_ok {
        dev_pnext = &mut xfb_f as *mut _ as *mut c_void;
    }
    let mut pcc_f = crate::vk_ffi::VkPhysicalDevicePipelineCreationCacheControlFeatures {
        sType: crate::vk_ffi::VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PIPELINE_CREATION_CACHE_CONTROL_FEATURES,
        pNext: dev_pnext,
        pipelineCreationCacheControl: VK_TRUE,
    };
    if pcc_ok {
        dev_pnext = &mut pcc_f as *mut _ as *mut c_void;
    }
    let mut dev_exts: Vec<*const c_char> = Vec::new();
    dev_exts.push(c"VK_KHR_swapchain".as_ptr());
    if dcc_ok {
        dev_exts.push(c"VK_EXT_depth_clip_control".as_ptr());
    }
    if dczo_ok {
        dev_exts.push(c"VK_EXT_depth_clamp_zero_one".as_ptr());
    }
    if eds_ok {
        dev_exts.push(c"VK_EXT_extended_dynamic_state".as_ptr());
    }
    if r2_ok {
        dev_exts.push(c"VK_EXT_robustness2".as_ptr());
    }
    if xfb_ok {
        dev_exts.push(c"VK_EXT_transform_feedback".as_ptr());
    }
    if pcc_ok {
        dev_exts.push(c"VK_EXT_pipeline_creation_cache_control".as_ptr());
    }

    let dci = VkDeviceCreateInfo {
        sType: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        pNext: dev_pnext as *const c_void,
        flags: 0,
        queueCreateInfoCount: 1,
        pQueueCreateInfos: &dqci,
        enabledLayerCount: 0,
        ppEnabledLayerNames: null(),
        enabledExtensionCount: dev_exts.len() as u32,
        ppEnabledExtensionNames: dev_exts.as_ptr(),
        pEnabledFeatures: &dev_feats,
    };

    let mut dev = null_mut();
    let mut fp16_ok = false;
    let mut coop_ok = false;
    let crc = crate::ovk_vk::tensor::create_device_with_coop_locked(
        pdev,
        &dci,
        &dev_exts,
        true,
        true,
        &mut dev,
        &mut fp16_ok,
        &mut coop_ok,
    );
    if crc != VK_SUCCESS || dev.is_null() {
        vkDestroySurfaceKHR(inst, surface, null());
        vkDestroyInstance(inst, null());
        kanso_shims_tls_exit(guard);
        return false;
    }

    let mut q = null_mut();
    vkGetDeviceQueue(dev, q_fam, 0, &mut q);

    {
        let mut vk = OVK_VK.lock();
        vk.instance = inst;
        vk.phys = pdev;
        vk.dev = dev;
        vk.q = q;
        vk.q_fam = q_fam;
        vk.phys_props = props;
        MIN_TEXEL_BUF_ALIGN.store((props.limits.minTexelBufferOffsetAlignment as usize).max(16), Ordering::Relaxed);
        MAX_TEXEL_BUF_ELEMS.store(u64::from(props.limits.maxTexelBufferElements).max(65536), Ordering::Relaxed);
        vk.has_depth_clip_control = dcc_ok;
        vk.has_robust_buffer_access2 = r2_ok;
        vk.has_pipeline_cache_control = pcc_ok;
        vk.fp16_enabled = fp16_ok;
        vk.coop_matrix_enabled = coop_ok;
        vk.surface = surface;
        vk.native_window = win as *mut c_void;
    }
    log_rust_locked(format_args!(
        "[ouncevk] buffer align limits: ubo={} ssbo={} texel={} max_texel_elems={}",
        props.limits.minUniformBufferOffsetAlignment,
        props.limits.minStorageBufferOffsetAlignment,
        props.limits.minTexelBufferOffsetAlignment,
        props.limits.maxTexelBufferElements
    ));
    // One flag for the pipeline and replay code: can the device do the depth bounds test?
    match crate::ovk_vk::depth_bounds::init_for_device(dev, depth_bounds_feature, eds_ok) {
        None => log_rust_locked(format_args!(
            "[ouncevk] depth bounds test: on (dynamic state, VK_EXT_extended_dynamic_state)"
        )),
        Some(missing) => log_rust_locked(format_args!(
            "[ouncevk] depth bounds test not available: {}; nvnCommandBufferSetDepthBounds has no effect",
            missing.reason()
        )),
    }
    let eds_dyn_ok = crate::ovk_vk::eds_state::init_for_device(dev, eds_ok);
    log_rust_locked(format_args!("[ouncevk] extended dynamic state (cull/front/depth/stencil): {}", eds_dyn_ok as u8));
    crate::ovk_vk::xfb::init(dev, xfb_ok);

    let op = appletGetOperationMode();
    let (sw_w, sw_h) = if op == APPLET_OP_MODE_CONSOLE {
        (if dims.docked_w > 0 { dims.docked_w } else { 3840 }, if dims.docked_h > 0 { dims.docked_h } else { 2160 })
    } else {
        (dims.handheld_w, dims.handheld_h)
    };
    let ok = create_swapchain_and_sync(sw_w, sw_h);
    OVK_VK.lock().active = ok;
    if ok {
        probe_nv_devices_locked();
    }
    kanso_shims_tls_exit(guard);

    if ok {
        let _ = crate::ovk_vk::core::init_resources();
        {
            let g = kanso_shims_tls_enter();
            crate::ovk_vk::async_pipe::start_workers_locked();
            crate::ovk_vk::async_queue::start_worker_locked();
            kanso_shims_tls_exit(g);
        }
        log_vi2_state("init");
        let name_len = props.deviceName.iter().position(|&b| b == 0).unwrap_or(0);
        let dname = core::str::from_utf8(&props.deviceName[..name_len]).unwrap_or("GPU");
        let (sw_w, sw_h, sw_img_cnt) = {
            let vk = OVK_VK.lock();
            (vk.sw_w, vk.sw_h, vk.sw_img_cnt)
        };
        log_rust(format_args!(
            "[ouncevk] ready: gpu=\"{}\" swap={}x{} ({} imgs) fp16={} coop={} dcc={} gs={} dyn_ubo_max={}",
            dname,
            sw_w,
            sw_h,
            sw_img_cnt,
            fp16_ok as u8,
            coop_ok as u8,
            dcc_ok as u8,
            dev_feats.geometryShader,
            props.limits.maxDescriptorSetUniformBuffersDynamic
        ));
    }
    let _ = (
        DepthMode::MinusOneToOne,
        vkAcquireNextImageKHR as *const () as usize,
        vkAllocateCommandBuffers as *const () as usize,
        vkCreateFence as *const () as usize,
        vkDestroyFence as *const () as usize,
    );
    ok
}

pub(crate) unsafe fn shutdown() {
    stop_bg_pipeline_cache_saver();
    crate::ovk_vk::core::shutdown_resources();
    let guard = kanso_shims_tls_enter();
    let (inst, dev, surface, swapchain, pipe_cache, acq_sems, pres_sems, views) = {
        let mut vk = OVK_VK.lock();
        let out = (
            vk.instance,
            vk.dev,
            vk.surface,
            vk.swapchain,
            vk.pipe_cache,
            vk.sw_acq_sems,
            vk.sw_pres_sems,
            vk.sw_views,
        );
        vk.active = false;
        vk.instance = null_mut();
        vk.phys = null_mut();
        vk.dev = null_mut();
        vk.q = null_mut();
        vk.surface = VK_NULL_HANDLE;
        vk.swapchain = VK_NULL_HANDLE;
        vk.pipe_cache = VK_NULL_HANDLE;
        vk.sw_acq_sems = [VK_NULL_HANDLE; OVK_FIF];
        vk.sw_pres_sems = [VK_NULL_HANDLE; OVK_FIF];
        vk.sw_views = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
        vk.spv_pack = None;
        out
    };

    if !dev.is_null() {
        let _ = vkDeviceWaitIdle(dev);
        for v in views {
            if v != VK_NULL_HANDLE {
                vkDestroyImageView(dev, v, null());
            }
        }
        for s in acq_sems {
            if s != VK_NULL_HANDLE {
                vkDestroySemaphore(dev, s, null());
            }
        }
        for s in pres_sems {
            if s != VK_NULL_HANDLE {
                vkDestroySemaphore(dev, s, null());
            }
        }
        if pipe_cache != VK_NULL_HANDLE {
            vkDestroyPipelineCache(dev, pipe_cache, null());
        }
        if swapchain != VK_NULL_HANDLE {
            vkDestroySwapchainKHR(dev, swapchain, null());
        }
        let cp = get_cmd_pool();
        if cp != VK_NULL_HANDLE {
            vkDestroyCommandPool(dev, cp, null());
            set_cmd_pool(VK_NULL_HANDLE);
        }
        vkDestroyDevice(dev, null());
    }
    if !inst.is_null() {
        if surface != VK_NULL_HANDLE {
            vkDestroySurfaceKHR(inst, surface, null());
        }
        vkDestroyInstance(inst, null());
    }
    kanso_shims_tls_exit(guard);
    let _ = VK_FENCE_CREATE_SIGNALED_BIT;
}

#[cfg(test)]
mod shader_cache_tests {
    #[test]
    fn a_warm_large_cache_does_not_rewrite_the_whole_file_during_a_burst() {
        // pika13: 177–217 ms with all shim users blocked for each save.
        let gate = super::save_gate(1000, 29_937_014);
        let loaded = 1_000_000;
        assert!(!gate.should_save(323, 0, loaded + 50_000, loaded + 49_000, loaded));
        assert!(!gate.should_save(445, 0, loaded + 75_000, loaded + 70_000, loaded));
        assert!(gate.should_save(445, 0, loaded + 120_000, loaded + 70_000, loaded));
        assert!(super::save_gate(1000, 0).should_save(323, 0, loaded + 50_000, loaded + 49_000, 0));
    }

    /// The bytes Mesa reads from a `MESA_SHADER_CACHE_MAX_SIZE` value: a number with K, M or G (no suffix: G).
    fn mesa_size_bytes(v: &str) -> u64 {
        let digits = v.bytes().take_while(u8::is_ascii_digit).count();
        let n: u64 = v[..digits].parse().unwrap_or(0);
        match v.as_bytes().get(digits) {
            Some(b'K' | b'k') => n << 10,
            Some(b'M' | b'm') => n << 20,
            _ => n << 30,
        }
    }

    #[test]
    fn the_shader_cache_may_grow_past_the_256_mib_of_the_driver_build() {
        let limit = mesa_size_bytes(super::SHADER_CACHE_MAX_SIZE.to_str().unwrap_or(""));
        assert!(limit > mesa_size_bytes("256M"), "Smash Ultimate filled 256 MiB");
        assert!(limit < 4 << 30, "a FAT32 card holds no file of 4 GiB");
    }
}
