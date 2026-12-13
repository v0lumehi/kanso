#![allow(dead_code, non_snake_case)]

use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, Ordering};

use kanso_vk::cmd_ir::OVK_FIF;
use kanso_vk::shaders::{
    k_ovk_tensor_comp_fs_spv, k_ovk_tensor_conv0_spv, k_ovk_tensor_conv56x12_spv, k_ovk_tensor_conv8x4_spv,
    k_ovk_upscale_vs_spv, k_websr_m_3d_fp16, k_websr_m_an_fp16, WEBSR_M_B0_OFF, WEBSR_M_BLAST_OFF,
    WEBSR_M_MID_BASE_OFF, WEBSR_M_MID_BIAS_OFF, WEBSR_M_MID_STRIDE, WEBSR_M_MODEL_BYTES, WEBSR_M_MODEL_STRIDE,
    WEBSR_M_W0_OFF, WEBSR_M_WLAST_OFF,
};

use crate::ovk_nvn::OVK_VK;
use crate::ovk_vk::core::{cmd_barrier_image, create_buffer_with_device};
use crate::ovk_vk::mem::find_mem_type_from_props;
use crate::prof::SpinLock;
use crate::shims::core::log_rust_locked;
use crate::shims::fs::cstr_bytes;
use crate::vk_ffi::{
    vkAllocateCommandBuffers, vkAllocateDescriptorSets, vkAllocateMemory, vkBeginCommandBuffer, vkBindImageMemory,
    vkCmdBeginRenderPass, vkCmdBindDescriptorSets, vkCmdBindPipeline, vkCmdCopyBuffer, vkCmdDispatch, vkCmdDraw,
    vkCmdEndRenderPass, vkCmdPipelineBarrier, vkCmdPushConstants, vkCmdResetQueryPool, vkCmdWriteTimestamp,
    vkCreateCommandPool, vkCreateComputePipelines, vkCreateDescriptorPool, vkCreateDescriptorSetLayout, vkCreateDevice,
    vkCreateGraphicsPipelines, vkCreateImage, vkCreateImageView, vkCreatePipelineLayout, vkCreateQueryPool,
    vkCreateShaderModule, vkDestroyBuffer, vkDestroyCommandPool, vkDestroyDescriptorPool, vkDestroyDescriptorSetLayout,
    vkDestroyImage, vkDestroyImageView, vkDestroyPipeline, vkDestroyPipelineLayout, vkDestroyQueryPool,
    vkDestroyShaderModule, vkDeviceWaitIdle, vkEndCommandBuffer, vkEnumerateDeviceExtensionProperties, vkFreeMemory,
    vkGetDeviceQueue, vkGetImageMemoryRequirements, vkGetPhysicalDeviceFeatures2, vkGetPhysicalDeviceProperties,
    vkGetQueryPoolResults, vkMapMemory, vkQueueSubmit, vkQueueWaitIdle, vkUnmapMemory, vkUpdateDescriptorSets,
    VkBaseInStructure, VkBuffer, VkBufferCopy, VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkCommandPool,
    VkCommandPoolCreateInfo, VkComponentMapping, VkComputePipelineCreateInfo, VkDescriptorBufferInfo,
    VkDescriptorImageInfo, VkDescriptorPool, VkDescriptorPoolCreateInfo, VkDescriptorPoolSize, VkDescriptorSet,
    VkDescriptorSetAllocateInfo, VkDescriptorSetLayout, VkDescriptorSetLayoutBinding, VkDescriptorSetLayoutCreateInfo,
    VkDevice, VkDeviceCreateInfo, VkDeviceMemory, VkDeviceSize, VkExtensionProperties, VkExtent2D, VkExtent3D,
    VkFramebuffer, VkGraphicsPipelineCreateInfo, VkImage, VkImageCreateInfo, VkImageSubresourceRange, VkImageView,
    VkImageViewCreateInfo, VkMemoryAllocateInfo, VkMemoryBarrier, VkMemoryRequirements, VkOffset2D, VkPhysicalDevice,
    VkPhysicalDevice16BitStorageFeatures, VkPhysicalDeviceCooperativeMatrixFeaturesKHR, VkPhysicalDeviceFeatures2,
    VkPhysicalDeviceMemoryProperties, VkPhysicalDeviceProperties, VkPhysicalDeviceShaderFloat16Int8Features,
    VkPhysicalDeviceVulkan11Features, VkPhysicalDeviceVulkan12Features, VkPhysicalDeviceVulkanMemoryModelFeatures,
    VkPipeline, VkPipelineColorBlendAttachmentState, VkPipelineColorBlendStateCreateInfo,
    VkPipelineInputAssemblyStateCreateInfo, VkPipelineLayout, VkPipelineLayoutCreateInfo,
    VkPipelineMultisampleStateCreateInfo, VkPipelineRasterizationStateCreateInfo, VkPipelineShaderStageCreateInfo,
    VkPipelineVertexInputStateCreateInfo, VkPipelineViewportStateCreateInfo, VkPushConstantRange, VkQueryPool,
    VkQueryPoolCreateInfo, VkRect2D, VkRenderPass, VkRenderPassBeginInfo, VkResult, VkSampler, VkShaderModule,
    VkShaderModuleCreateInfo, VkSubmitInfo, VkViewport, VkWriteDescriptorSet, VK_ACCESS_SHADER_READ_BIT,
    VK_ACCESS_SHADER_WRITE_BIT, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, VK_BUFFER_USAGE_TRANSFER_DST_BIT,
    VK_BUFFER_USAGE_TRANSFER_SRC_BIT, VK_COMMAND_BUFFER_LEVEL_PRIMARY, VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    VK_COMMAND_POOL_CREATE_TRANSIENT_BIT, VK_CULL_MODE_NONE, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
    VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, VK_ERROR_INITIALIZATION_FAILED, VK_FALSE,
    VK_FORMAT_R8G8B8A8_UNORM, VK_FRONT_FACE_COUNTER_CLOCKWISE, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_GENERAL,
    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_TYPE_2D,
    VK_IMAGE_USAGE_SAMPLED_BIT, VK_IMAGE_USAGE_STORAGE_BIT, VK_IMAGE_VIEW_TYPE_2D, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
    VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT, VK_NULL_HANDLE,
    VK_PIPELINE_BIND_POINT_COMPUTE, VK_PIPELINE_BIND_POINT_GRAPHICS, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,
    VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
    VK_POLYGON_MODE_FILL, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, VK_QUERY_RESULT_64_BIT, VK_QUERY_TYPE_TIMESTAMP,
    VK_SAMPLE_COUNT_1_BIT, VK_SHADER_STAGE_COMPUTE_BIT, VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_VERTEX_BIT,
    VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
    VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, VK_STRUCTURE_TYPE_MEMORY_BARRIER,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_COOPERATIVE_MATRIX_FEATURES_KHR, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_FLOAT16_INT8_FEATURES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_MEMORY_MODEL_FEATURES,
    VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO, VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO, VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
    VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO, VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
    VK_SUBPASS_CONTENTS_INLINE, VK_SUCCESS, VK_TRUE,
};

#[repr(C)]
#[derive(Clone, Copy)]
struct TenCompPush {
    cw: u32,
    ch: u32,
    pad_w: u32,
    pad_h: u32,
    cx: u32,
    cy: u32,
    src_off: u32,
    dst_off: u32,
    w_off: u32,
    b_off: u32,
}

struct TensorState {
    ready: bool,
    logged_active: bool,
    comp_dsl: VkDescriptorSetLayout,
    disp_dsl: VkDescriptorSetLayout,
    comp_pl: VkPipelineLayout,
    disp_pl: VkPipelineLayout,
    pool: VkDescriptorPool,
    comp_ds: [VkDescriptorSet; OVK_FIF],
    disp_ds: [VkDescriptorSet; OVK_FIF],
    pipe_c0: VkPipeline,
    pipe_c8: VkPipeline,
    pipe_c56: VkPipeline,
    pipe_disp: VkPipeline,
    w_buf: VkBuffer,
    w_mem: VkDeviceMemory,
    f_buf: VkBuffer,
    f_mem: VkDeviceMemory,
    hi_img: VkImage,
    hi_mem: VkDeviceMemory,
    hi_view: VkImageView,
    f_bytes: VkDeviceSize,
    pad_w: u32,
    pad_h: u32,
    hi_w: u32,
    hi_h: u32,
    sampler: VkSampler,
    qp: VkQueryPool,
    ts_ns: f32,
    qp_valid: [bool; OVK_FIF],
    ts_sum: [u64; 5],
    ts_frames: u32,
    ts_logged: bool,
}

unsafe impl Send for TensorState {}

impl TensorState {
    const fn empty() -> Self {
        Self {
            ready: false,
            logged_active: false,
            comp_dsl: VK_NULL_HANDLE,
            disp_dsl: VK_NULL_HANDLE,
            comp_pl: VK_NULL_HANDLE,
            disp_pl: VK_NULL_HANDLE,
            pool: VK_NULL_HANDLE,
            comp_ds: [VK_NULL_HANDLE; OVK_FIF],
            disp_ds: [VK_NULL_HANDLE; OVK_FIF],
            pipe_c0: VK_NULL_HANDLE,
            pipe_c8: VK_NULL_HANDLE,
            pipe_c56: VK_NULL_HANDLE,
            pipe_disp: VK_NULL_HANDLE,
            w_buf: VK_NULL_HANDLE,
            w_mem: VK_NULL_HANDLE,
            f_buf: VK_NULL_HANDLE,
            f_mem: VK_NULL_HANDLE,
            hi_img: VK_NULL_HANDLE,
            hi_mem: VK_NULL_HANDLE,
            hi_view: VK_NULL_HANDLE,
            f_bytes: 0,
            pad_w: 0,
            pad_h: 0,
            hi_w: 0,
            hi_h: 0,
            sampler: VK_NULL_HANDLE,
            qp: VK_NULL_HANDLE,
            ts_ns: 0.0,
            qp_valid: [false; OVK_FIF],
            ts_sum: [0; 5],
            ts_frames: 0,
            ts_logged: false,
        }
    }
}

static TEN: SpinLock<TensorState> = SpinLock::new_ranked(TensorState::empty(), "TEN", 35);
static TEN_READY: AtomicBool = AtomicBool::new(false);

pub fn tensor_ready() -> bool {
    TEN_READY.load(Ordering::Acquire)
}

const EXT_COOP_MAT: &[u8] = b"VK_KHR_cooperative_matrix";
const EXT_F16_I8: &[u8] = b"VK_KHR_shader_float16_int8";
const EXT_16BIT: &[u8] = b"VK_KHR_16bit_storage";
const EXT_VMM: &[u8] = b"VK_KHR_vulkan_memory_model";

unsafe fn ext_ptr_in_list(list: &[*const c_char], target: &[u8]) -> bool {
    for &p in list {
        if !p.is_null() && cstr_bytes(p, 256) == target {
            return true;
        }
    }
    false
}

unsafe fn dev_has_ext(exts: &[VkExtensionProperties], target: &[u8]) -> bool {
    for e in exts {
        if cstr_bytes(e.extensionName.as_ptr() as *const c_char, e.extensionName.len()) == target {
            return true;
        }
    }
    false
}

pub(crate) unsafe fn query_coop_mat_locked(phys: VkPhysicalDevice) -> bool {
    if phys.is_null() {
        return false;
    }
    let mut ecnt = 0u32;
    vkEnumerateDeviceExtensionProperties(phys, null(), &mut ecnt, null_mut());
    if ecnt == 0 {
        return false;
    }
    let mut exts = vec![VkExtensionProperties::default(); ecnt as usize];
    if vkEnumerateDeviceExtensionProperties(phys, null(), &mut ecnt, exts.as_mut_ptr()) != VK_SUCCESS {
        return false;
    }
    let slice = &exts[..ecnt as usize];
    if !(dev_has_ext(slice, EXT_COOP_MAT)
        && dev_has_ext(slice, EXT_F16_I8)
        && dev_has_ext(slice, EXT_16BIT)
        && dev_has_ext(slice, EXT_VMM))
    {
        return false;
    }
    let mut cm = VkPhysicalDeviceCooperativeMatrixFeaturesKHR {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_COOPERATIVE_MATRIX_FEATURES_KHR,
        pNext: null_mut(),
        cooperativeMatrix: VK_FALSE,
        cooperativeMatrixRobustBufferAccess: VK_FALSE,
    };
    let mut f16 = VkPhysicalDeviceShaderFloat16Int8Features {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_FLOAT16_INT8_FEATURES,
        pNext: &mut cm as *mut _ as *mut c_void,
        shaderFloat16: VK_FALSE,
        shaderInt8: VK_FALSE,
    };
    let mut s16 = VkPhysicalDevice16BitStorageFeatures {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES,
        pNext: &mut f16 as *mut _ as *mut c_void,
        storageBuffer16BitAccess: VK_FALSE,
        uniformAndStorageBuffer16BitAccess: VK_FALSE,
        storagePushConstant16: VK_FALSE,
        storageInputOutput16: VK_FALSE,
    };
    let mut vmm = VkPhysicalDeviceVulkanMemoryModelFeatures {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_MEMORY_MODEL_FEATURES,
        pNext: &mut s16 as *mut _ as *mut c_void,
        vulkanMemoryModel: VK_FALSE,
        vulkanMemoryModelDeviceScope: VK_FALSE,
        vulkanMemoryModelAvailabilityVisibilityChains: VK_FALSE,
    };
    let mut f2 = VkPhysicalDeviceFeatures2 {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        pNext: &mut vmm as *mut _ as *mut c_void,
        features: Default::default(),
    };
    vkGetPhysicalDeviceFeatures2(phys, &mut f2);
    cm.cooperativeMatrix == VK_TRUE
        && f16.shaderFloat16 == VK_TRUE
        && s16.storageBuffer16BitAccess == VK_TRUE
        && vmm.vulkanMemoryModel == VK_TRUE
        && vmm.vulkanMemoryModelDeviceScope == VK_TRUE
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn create_device_with_coop_locked(
    phys: VkPhysicalDevice,
    base_ci: *const VkDeviceCreateInfo,
    base_exts: &[*const c_char],
    allow_coop: bool,
    allow_fp16: bool,
    out_dev: *mut VkDevice,
    out_fp16: *mut bool,
    out_coop: *mut bool,
) -> VkResult {
    if !out_fp16.is_null() {
        *out_fp16 = false;
    }
    if !out_coop.is_null() {
        *out_coop = false;
    }
    if phys.is_null() || base_ci.is_null() || out_dev.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }

    let bci = &*base_ci;
    let mut has_vk11 = false;
    let mut has_vk12 = false;
    let mut has_f16 = false;
    let mut has_s16 = false;
    let mut has_vmm = false;
    let mut has_cm = false;
    let mut vk11_ready = false;
    let mut vk12_ready = false;

    let mut p = bci.pNext as *const VkBaseInStructure;
    while !p.is_null() {
        match (*p).sType {
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES => {
                let v11 = &*(p as *const VkPhysicalDeviceVulkan11Features);
                has_vk11 = true;
                vk11_ready = v11.storageBuffer16BitAccess != 0;
            }
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES => {
                let v12 = &*(p as *const VkPhysicalDeviceVulkan12Features);
                has_vk12 = true;
                vk12_ready =
                    v12.shaderFloat16 != 0 && v12.vulkanMemoryModel != 0 && v12.vulkanMemoryModelDeviceScope != 0;
            }
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_FLOAT16_INT8_FEATURES => has_f16 = true,
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES => has_s16 = true,
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_MEMORY_MODEL_FEATURES => has_vmm = true,
            VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_COOPERATIVE_MATRIX_FEATURES_KHR => has_cm = true,
            _ => {}
        }
        p = (*p).pNext;
    }

    let mut ext_vec: Vec<*const c_char> = Vec::from(base_exts);
    let mut lci = *bci;

    if allow_coop && query_coop_mat_locked(phys) && !has_cm {
        let mut coop_exts = ext_vec.clone();
        let need: [(&[u8], *const c_char); 4] = [
            (EXT_COOP_MAT, c"VK_KHR_cooperative_matrix".as_ptr()),
            (EXT_F16_I8, c"VK_KHR_shader_float16_int8".as_ptr()),
            (EXT_16BIT, c"VK_KHR_16bit_storage".as_ptr()),
            (EXT_VMM, c"VK_KHR_vulkan_memory_model".as_ptr()),
        ];
        for (name_b, name_p) in need {
            if !ext_ptr_in_list(&coop_exts, name_b) {
                coop_exts.push(name_p);
            }
        }
        let mut cm_f = VkPhysicalDeviceCooperativeMatrixFeaturesKHR {
            sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_COOPERATIVE_MATRIX_FEATURES_KHR,
            pNext: bci.pNext as *mut c_void,
            cooperativeMatrix: VK_TRUE,
            cooperativeMatrixRobustBufferAccess: VK_FALSE,
        };
        let mut rc = VK_ERROR_INITIALIZATION_FAILED;
        if !has_vk11 && !has_vk12 && !has_f16 && !has_s16 && !has_vmm {
            let mut f16_f = VkPhysicalDeviceShaderFloat16Int8Features {
                sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_FLOAT16_INT8_FEATURES,
                pNext: &mut cm_f as *mut _ as *mut c_void,
                shaderFloat16: VK_TRUE,
                shaderInt8: VK_FALSE,
            };
            let mut s16_f = VkPhysicalDevice16BitStorageFeatures {
                sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES,
                pNext: &mut f16_f as *mut _ as *mut c_void,
                storageBuffer16BitAccess: VK_TRUE,
                uniformAndStorageBuffer16BitAccess: VK_FALSE,
                storagePushConstant16: VK_FALSE,
                storageInputOutput16: VK_FALSE,
            };
            let mut vmm_f = VkPhysicalDeviceVulkanMemoryModelFeatures {
                sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_MEMORY_MODEL_FEATURES,
                pNext: &mut s16_f as *mut _ as *mut c_void,
                vulkanMemoryModel: VK_TRUE,
                vulkanMemoryModelDeviceScope: VK_TRUE,
                vulkanMemoryModelAvailabilityVisibilityChains: VK_FALSE,
            };
            lci.pNext = &mut vmm_f as *mut _ as *const c_void;
            lci.enabledExtensionCount = coop_exts.len() as u32;
            lci.ppEnabledExtensionNames = coop_exts.as_ptr();
            rc = vkCreateDevice(phys, &lci, null(), out_dev);
        } else if has_vk12 && vk12_ready && (vk11_ready || (!has_vk11 && !has_s16)) {
            let mut s16_f = VkPhysicalDevice16BitStorageFeatures {
                sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_16BIT_STORAGE_FEATURES,
                pNext: &mut cm_f as *mut _ as *mut c_void,
                storageBuffer16BitAccess: VK_TRUE,
                uniformAndStorageBuffer16BitAccess: VK_FALSE,
                storagePushConstant16: VK_FALSE,
                storageInputOutput16: VK_FALSE,
            };
            lci.pNext = if !has_vk11 && !has_s16 {
                &mut s16_f as *mut _ as *const c_void
            } else {
                &mut cm_f as *mut _ as *const c_void
            };
            lci.enabledExtensionCount = coop_exts.len() as u32;
            lci.ppEnabledExtensionNames = coop_exts.as_ptr();
            rc = vkCreateDevice(phys, &lci, null(), out_dev);
        }
        if rc == VK_SUCCESS {
            if !out_fp16.is_null() {
                *out_fp16 = true;
            }
            if !out_coop.is_null() {
                *out_coop = true;
            }
            return rc;
        }
    }

    if allow_fp16 && !has_vk12 && !has_f16 {
        let mut ecnt = 0u32;
        vkEnumerateDeviceExtensionProperties(phys, null(), &mut ecnt, null_mut());
        let mut phys_f16 = false;
        if ecnt > 0 {
            let mut exts = vec![VkExtensionProperties::default(); ecnt as usize];
            if vkEnumerateDeviceExtensionProperties(phys, null(), &mut ecnt, exts.as_mut_ptr()) == VK_SUCCESS {
                phys_f16 = dev_has_ext(&exts[..ecnt as usize], EXT_F16_I8);
            }
        }
        let mut f16_s = VkPhysicalDeviceShaderFloat16Int8Features {
            sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_FLOAT16_INT8_FEATURES,
            pNext: null_mut(),
            shaderFloat16: VK_FALSE,
            shaderInt8: VK_FALSE,
        };
        let mut f2 = VkPhysicalDeviceFeatures2 {
            sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
            pNext: &mut f16_s as *mut _ as *mut c_void,
            features: Default::default(),
        };
        vkGetPhysicalDeviceFeatures2(phys, &mut f2);
        if f16_s.shaderFloat16 == VK_TRUE {
            if phys_f16 && !ext_ptr_in_list(&ext_vec, EXT_F16_I8) {
                ext_vec.push(c"VK_KHR_shader_float16_int8".as_ptr());
            }
            let mut f16_f = VkPhysicalDeviceShaderFloat16Int8Features {
                sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SHADER_FLOAT16_INT8_FEATURES,
                pNext: bci.pNext as *mut c_void,
                shaderFloat16: VK_TRUE,
                shaderInt8: VK_FALSE,
            };
            lci.pNext = &mut f16_f as *mut _ as *const c_void;
            lci.enabledExtensionCount = ext_vec.len() as u32;
            lci.ppEnabledExtensionNames = if ext_vec.is_empty() { null() } else { ext_vec.as_ptr() };
            let rc = vkCreateDevice(phys, &lci, null(), out_dev);
            if rc == VK_SUCCESS {
                if !out_fp16.is_null() {
                    *out_fp16 = true;
                }
                return rc;
            }
        }
    }

    lci = *bci;
    lci.enabledExtensionCount = base_exts.len() as u32;
    lci.ppEnabledExtensionNames = if base_exts.is_empty() { null() } else { base_exts.as_ptr() };
    let rc = vkCreateDevice(phys, &lci, null(), out_dev);
    if rc == VK_SUCCESS && !out_fp16.is_null() {
        *out_fp16 = allow_fp16 && (has_f16 || vk12_ready);
    }
    rc
}

unsafe fn create_mod_locked(dev: VkDevice, words: &[u32]) -> VkShaderModule {
    let ci = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        codeSize: core::mem::size_of_val(words),
        pCode: words.as_ptr(),
    };
    let mut m = VK_NULL_HANDLE;
    if vkCreateShaderModule(dev, &ci, null(), &mut m) == VK_SUCCESS {
        m
    } else {
        VK_NULL_HANDLE
    }
}

unsafe fn create_comp_pipe_locked(
    dev: VkDevice,
    pcache: crate::vk_ffi::VkPipelineCache,
    layout: VkPipelineLayout,
    words: &[u32],
) -> VkPipeline {
    let m = create_mod_locked(dev, words);
    if m == VK_NULL_HANDLE {
        return VK_NULL_HANDLE;
    }
    let ci = VkComputePipelineCreateInfo {
        sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        stage: VkPipelineShaderStageCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            stage: VK_SHADER_STAGE_COMPUTE_BIT,
            module: m,
            pName: c"main".as_ptr(),
            pSpecializationInfo: null(),
        },
        layout,
        basePipelineHandle: VK_NULL_HANDLE,
        basePipelineIndex: -1,
    };
    let mut p = VK_NULL_HANDLE;
    if vkCreateComputePipelines(dev, pcache, 1, &ci, null(), &mut p) != VK_SUCCESS {
        p = VK_NULL_HANDLE;
    }
    vkDestroyShaderModule(dev, m, null());
    p
}

unsafe fn create_disp_pipe_locked(
    dev: VkDevice,
    pcache: crate::vk_ffi::VkPipelineCache,
    layout: VkPipelineLayout,
    rp: VkRenderPass,
    sw_w: u32,
    sw_h: u32,
) -> VkPipeline {
    let vs = create_mod_locked(dev, k_ovk_upscale_vs_spv);
    let fs = create_mod_locked(dev, k_ovk_tensor_comp_fs_spv);
    if vs == VK_NULL_HANDLE || fs == VK_NULL_HANDLE {
        if fs != VK_NULL_HANDLE {
            vkDestroyShaderModule(dev, fs, null());
        }
        if vs != VK_NULL_HANDLE {
            vkDestroyShaderModule(dev, vs, null());
        }
        return VK_NULL_HANDLE;
    }
    let stages = [
        VkPipelineShaderStageCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            stage: VK_SHADER_STAGE_VERTEX_BIT,
            module: vs,
            pName: c"main".as_ptr(),
            pSpecializationInfo: null(),
        },
        VkPipelineShaderStageCreateInfo {
            sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            pNext: null(),
            flags: 0,
            stage: VK_SHADER_STAGE_FRAGMENT_BIT,
            module: fs,
            pName: c"main".as_ptr(),
            pSpecializationInfo: null(),
        },
    ];
    let vis = VkPipelineVertexInputStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        ..Default::default()
    };
    let ias = VkPipelineInputAssemblyStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        topology: VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
        primitiveRestartEnable: VK_FALSE,
    };
    let vp = VkViewport { x: 0.0, y: 0.0, width: sw_w as f32, height: sw_h as f32, minDepth: 0.0, maxDepth: 1.0 };
    let sc = VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: sw_w, height: sw_h } };
    let vps = VkPipelineViewportStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        viewportCount: 1,
        pViewports: &vp,
        scissorCount: 1,
        pScissors: &sc,
    };
    let rs = VkPipelineRasterizationStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        depthClampEnable: VK_FALSE,
        rasterizerDiscardEnable: VK_FALSE,
        polygonMode: VK_POLYGON_MODE_FILL,
        cullMode: VK_CULL_MODE_NONE,
        frontFace: VK_FRONT_FACE_COUNTER_CLOCKWISE,
        depthBiasEnable: VK_FALSE,
        depthBiasConstantFactor: 0.0,
        depthBiasClamp: 0.0,
        depthBiasSlopeFactor: 0.0,
        lineWidth: 1.0,
    };
    let ms = VkPipelineMultisampleStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        rasterizationSamples: VK_SAMPLE_COUNT_1_BIT,
        sampleShadingEnable: VK_FALSE,
        minSampleShading: 1.0,
        pSampleMask: null(),
        alphaToCoverageEnable: VK_FALSE,
        alphaToOneEnable: VK_FALSE,
    };
    let cba = VkPipelineColorBlendAttachmentState { colorWriteMask: 0xF, ..Default::default() };
    let cbs = VkPipelineColorBlendStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        logicOpEnable: VK_FALSE,
        logicOp: 0,
        attachmentCount: 1,
        pAttachments: &cba,
        blendConstants: [0.0; 4],
    };
    let gpci = VkGraphicsPipelineCreateInfo {
        sType: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        stageCount: 2,
        pStages: stages.as_ptr(),
        pVertexInputState: &vis,
        pInputAssemblyState: &ias,
        pTessellationState: null(),
        pViewportState: &vps,
        pRasterizationState: &rs,
        pMultisampleState: &ms,
        pDepthStencilState: null(),
        pColorBlendState: &cbs,
        pDynamicState: null(),
        layout,
        renderPass: rp,
        subpass: 0,
        basePipelineHandle: VK_NULL_HANDLE,
        basePipelineIndex: -1,
    };
    let mut p = VK_NULL_HANDLE;
    if vkCreateGraphicsPipelines(dev, pcache, 1, &gpci, null(), &mut p) != VK_SUCCESS {
        p = VK_NULL_HANDLE;
    }
    vkDestroyShaderModule(dev, fs, null());
    vkDestroyShaderModule(dev, vs, null());
    p
}

unsafe fn upload_weights_unlocked(
    dev: VkDevice,
    mp: &VkPhysicalDeviceMemoryProperties,
    q_fam: u32,
) -> Option<(VkBuffer, VkDeviceMemory)> {
    let total = (WEBSR_M_MODEL_BYTES as u64) * 2;
    let (wb, wm) = create_buffer_with_device(
        dev,
        mp,
        total,
        VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
        VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
    )?;
    let Some((sb, sm)) = create_buffer_with_device(
        dev,
        mp,
        total,
        VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    ) else {
        vkDestroyBuffer(dev, wb, null());
        vkFreeMemory(dev, wm, null());
        return None;
    };
    let mut mp = null_mut();
    if vkMapMemory(dev, sm, 0, total, 0, &mut mp) != VK_SUCCESS || mp.is_null() {
        vkDestroyBuffer(dev, sb, null());
        vkFreeMemory(dev, sm, null());
        vkDestroyBuffer(dev, wb, null());
        vkFreeMemory(dev, wm, null());
        return None;
    }
    let dst = mp as *mut u8;
    core::ptr::copy_nonoverlapping(k_websr_m_3d_fp16.as_ptr() as *const u8, dst, WEBSR_M_MODEL_BYTES);
    core::ptr::copy_nonoverlapping(
        k_websr_m_an_fp16.as_ptr() as *const u8,
        dst.add(WEBSR_M_MODEL_BYTES),
        WEBSR_M_MODEL_BYTES,
    );
    vkUnmapMemory(dev, sm);

    let mut q = null_mut();
    vkGetDeviceQueue(dev, q_fam, 0, &mut q);
    let mut cp: VkCommandPool = VK_NULL_HANDLE;
    let cpci = VkCommandPoolCreateInfo {
        sType: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        pNext: null(),
        flags: VK_COMMAND_POOL_CREATE_TRANSIENT_BIT,
        queueFamilyIndex: q_fam,
    };
    let mut ok = false;
    if !q.is_null() && vkCreateCommandPool(dev, &cpci, null(), &mut cp) == VK_SUCCESS {
        let mut cb = null_mut();
        let cbai = VkCommandBufferAllocateInfo {
            sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            pNext: null(),
            commandPool: cp,
            level: VK_COMMAND_BUFFER_LEVEL_PRIMARY,
            commandBufferCount: 1,
        };
        if vkAllocateCommandBuffers(dev, &cbai, &mut cb) == VK_SUCCESS {
            let cbbi = VkCommandBufferBeginInfo {
                sType: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
                pNext: null(),
                flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
                pInheritanceInfo: null(),
            };
            let bc = VkBufferCopy { srcOffset: 0, dstOffset: 0, size: total };
            vkBeginCommandBuffer(cb, &cbbi);
            vkCmdCopyBuffer(cb, sb, wb, 1, &bc);
            vkEndCommandBuffer(cb);
            let si = VkSubmitInfo {
                sType: VK_STRUCTURE_TYPE_SUBMIT_INFO,
                pNext: null(),
                waitSemaphoreCount: 0,
                pWaitSemaphores: null(),
                pWaitDstStageMask: null(),
                commandBufferCount: 1,
                pCommandBuffers: &cb,
                signalSemaphoreCount: 0,
                pSignalSemaphores: null(),
            };
            if vkQueueSubmit(q, 1, &si, VK_NULL_HANDLE) == VK_SUCCESS {
                vkQueueWaitIdle(q);
                ok = true;
            }
        }
        vkDestroyCommandPool(dev, cp, null());
    }
    vkDestroyBuffer(dev, sb, null());
    vkFreeMemory(dev, sm, null());
    if ok {
        Some((wb, wm))
    } else {
        vkDestroyBuffer(dev, wb, null());
        vkFreeMemory(dev, wm, null());
        None
    }
}

unsafe fn destroy_hi_img_locked(dev: VkDevice, st: &mut TensorState) {
    if !dev.is_null() {
        if st.hi_view != VK_NULL_HANDLE {
            vkDestroyImageView(dev, st.hi_view, null());
        }
        if st.hi_img != VK_NULL_HANDLE {
            vkDestroyImage(dev, st.hi_img, null());
        }
        if st.hi_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, st.hi_mem, null());
        }
    }
    st.hi_view = VK_NULL_HANDLE;
    st.hi_img = VK_NULL_HANDLE;
    st.hi_mem = VK_NULL_HANDLE;
    st.hi_w = 0;
    st.hi_h = 0;
}

unsafe fn destroy_tensor_state_resources(dev: VkDevice, st: &mut TensorState) {
    if !dev.is_null() {
        if st.pipe_c0 != VK_NULL_HANDLE {
            vkDestroyPipeline(dev, st.pipe_c0, null());
        }
        if st.pipe_c8 != VK_NULL_HANDLE {
            vkDestroyPipeline(dev, st.pipe_c8, null());
        }
        if st.pipe_c56 != VK_NULL_HANDLE {
            vkDestroyPipeline(dev, st.pipe_c56, null());
        }
        if st.pipe_disp != VK_NULL_HANDLE {
            vkDestroyPipeline(dev, st.pipe_disp, null());
        }
        if st.qp != VK_NULL_HANDLE {
            vkDestroyQueryPool(dev, st.qp, null());
        }
        if st.pool != VK_NULL_HANDLE {
            vkDestroyDescriptorPool(dev, st.pool, null());
        }
        if st.comp_pl != VK_NULL_HANDLE {
            vkDestroyPipelineLayout(dev, st.comp_pl, null());
        }
        if st.disp_pl != VK_NULL_HANDLE {
            vkDestroyPipelineLayout(dev, st.disp_pl, null());
        }
        if st.comp_dsl != VK_NULL_HANDLE {
            vkDestroyDescriptorSetLayout(dev, st.comp_dsl, null());
        }
        if st.disp_dsl != VK_NULL_HANDLE {
            vkDestroyDescriptorSetLayout(dev, st.disp_dsl, null());
        }
        if st.f_buf != VK_NULL_HANDLE {
            vkDestroyBuffer(dev, st.f_buf, null());
        }
        if st.f_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, st.f_mem, null());
        }
        if st.w_buf != VK_NULL_HANDLE {
            vkDestroyBuffer(dev, st.w_buf, null());
        }
        if st.w_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, st.w_mem, null());
        }
    }
    destroy_hi_img_locked(dev, st);
    *st = TensorState::empty();
}

pub(crate) unsafe fn tensor_shutdown_locked() {
    let dev = OVK_VK.lock().dev;
    let mut st = TEN.lock();
    destroy_tensor_state_resources(dev, &mut st);
    TEN_READY.store(false, Ordering::Release);
}

pub(crate) unsafe fn tensor_init_locked(swap_rp: VkRenderPass, sampler: VkSampler) {
    if tensor_ready() {
        return;
    }
    let (dev, phys, pcache, q_fam, coop_ok, sw_w, sw_h, mem_props) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.phys, vk.pipe_cache, vk.q_fam, vk.coop_matrix_enabled, vk.sw_w, vk.sw_h, vk.mem_props)
    };
    if !coop_ok || dev.is_null() || swap_rp == VK_NULL_HANDLE || sampler == VK_NULL_HANDLE {
        return;
    }

    let mut st = TensorState::empty();
    st.sampler = sampler;

    let comp_b = [
        VkDescriptorSetLayoutBinding {
            binding: 0,
            descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            descriptorCount: 1,
            stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
            pImmutableSamplers: null(),
        },
        VkDescriptorSetLayoutBinding {
            binding: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            descriptorCount: 1,
            stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
            pImmutableSamplers: null(),
        },
        VkDescriptorSetLayoutBinding {
            binding: 2,
            descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            descriptorCount: 1,
            stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
            pImmutableSamplers: null(),
        },
        VkDescriptorSetLayoutBinding {
            binding: 3,
            descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
            descriptorCount: 1,
            stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
            pImmutableSamplers: null(),
        },
    ];
    let dsl_c = VkDescriptorSetLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        bindingCount: 4,
        pBindings: comp_b.as_ptr(),
    };
    if vkCreateDescriptorSetLayout(dev, &dsl_c, null(), &mut st.comp_dsl) != VK_SUCCESS {
        destroy_tensor_state_resources(dev, &mut st);
        return;
    }

    let disp_b = VkDescriptorSetLayoutBinding {
        binding: 0,
        descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
        descriptorCount: 1,
        stageFlags: VK_SHADER_STAGE_FRAGMENT_BIT,
        pImmutableSamplers: null(),
    };
    let dsl_d = VkDescriptorSetLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        bindingCount: 1,
        pBindings: &disp_b,
    };
    if vkCreateDescriptorSetLayout(dev, &dsl_d, null(), &mut st.disp_dsl) != VK_SUCCESS {
        destroy_tensor_state_resources(dev, &mut st);
        return;
    }

    let pcr_c = VkPushConstantRange {
        stageFlags: VK_SHADER_STAGE_COMPUTE_BIT,
        offset: 0,
        size: core::mem::size_of::<TenCompPush>() as u32,
    };
    let pl_c = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        setLayoutCount: 1,
        pSetLayouts: &st.comp_dsl,
        pushConstantRangeCount: 1,
        pPushConstantRanges: &pcr_c,
    };
    if vkCreatePipelineLayout(dev, &pl_c, null(), &mut st.comp_pl) != VK_SUCCESS {
        destroy_tensor_state_resources(dev, &mut st);
        return;
    }

    let pl_d = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        setLayoutCount: 1,
        pSetLayouts: &st.disp_dsl,
        pushConstantRangeCount: 0,
        pPushConstantRanges: null(),
    };
    if vkCreatePipelineLayout(dev, &pl_d, null(), &mut st.disp_pl) != VK_SUCCESS {
        destroy_tensor_state_resources(dev, &mut st);
        return;
    }

    let psizes = [
        VkDescriptorPoolSize {
            type_: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            descriptorCount: 2 * (OVK_FIF as u32),
        },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, descriptorCount: 2 * (OVK_FIF as u32) },
        VkDescriptorPoolSize { type_: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, descriptorCount: OVK_FIF as u32 },
    ];
    let dpci = VkDescriptorPoolCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        pNext: null(),
        flags: 0,
        maxSets: 2 * (OVK_FIF as u32),
        poolSizeCount: 3,
        pPoolSizes: psizes.as_ptr(),
    };
    if vkCreateDescriptorPool(dev, &dpci, null(), &mut st.pool) != VK_SUCCESS {
        destroy_tensor_state_resources(dev, &mut st);
        return;
    }

    let dsls = [st.comp_dsl, st.comp_dsl, st.disp_dsl, st.disp_dsl];
    let mut sets = [VK_NULL_HANDLE; OVK_FIF * 2];
    let dsai = VkDescriptorSetAllocateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        pNext: null(),
        descriptorPool: st.pool,
        descriptorSetCount: (OVK_FIF * 2) as u32,
        pSetLayouts: dsls.as_ptr(),
    };
    if vkAllocateDescriptorSets(dev, &dsai, sets.as_mut_ptr()) != VK_SUCCESS {
        destroy_tensor_state_resources(dev, &mut st);
        return;
    }
    st.comp_ds.copy_from_slice(&sets[..OVK_FIF]);
    st.disp_ds.copy_from_slice(&sets[OVK_FIF..]);

    st.pipe_c0 = create_comp_pipe_locked(dev, pcache, st.comp_pl, k_ovk_tensor_conv0_spv);
    st.pipe_c8 = create_comp_pipe_locked(dev, pcache, st.comp_pl, k_ovk_tensor_conv8x4_spv);
    st.pipe_c56 = create_comp_pipe_locked(dev, pcache, st.comp_pl, k_ovk_tensor_conv56x12_spv);
    st.pipe_disp = create_disp_pipe_locked(dev, pcache, st.disp_pl, swap_rp, sw_w, sw_h);
    if st.pipe_c0 == VK_NULL_HANDLE
        || st.pipe_c8 == VK_NULL_HANDLE
        || st.pipe_c56 == VK_NULL_HANDLE
        || st.pipe_disp == VK_NULL_HANDLE
    {
        destroy_tensor_state_resources(dev, &mut st);
        return;
    }
    let Some((wb, wm)) = upload_weights_unlocked(dev, &mem_props, q_fam) else {
        destroy_tensor_state_resources(dev, &mut st);
        return;
    };
    st.w_buf = wb;
    st.w_mem = wm;

    if !phys.is_null() {
        let mut props = VkPhysicalDeviceProperties::default();
        vkGetPhysicalDeviceProperties(phys, &mut props);
        st.ts_ns = props.limits.timestampPeriod;
        if st.ts_ns > 0.0 {
            let qpci = VkQueryPoolCreateInfo {
                sType: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
                pNext: null(),
                flags: 0,
                queryType: VK_QUERY_TYPE_TIMESTAMP,
                queryCount: (OVK_FIF as u32) * 5,
                pipelineStatistics: 0,
            };
            if vkCreateQueryPool(dev, &qpci, null(), &mut st.qp) != VK_SUCCESS {
                st.qp = VK_NULL_HANDLE;
            }
        }
    }

    st.ready = true;
    {
        let mut g = TEN.lock();
        if g.ready {
            drop(g);
            destroy_tensor_state_resources(dev, &mut st);
            return;
        }
        *g = st;
        TEN_READY.store(true, Ordering::Release);
    }
    log_rust_locked(format_args!("[ouncevk] tensor upscaler ready (WebSR cnn-2x-m 3D+2D HMMA)"));
}

struct WorkBufAlloc {
    f_buf: VkBuffer,
    f_mem: VkDeviceMemory,
    hi_img: VkImage,
    hi_mem: VkDeviceMemory,
    hi_view: VkImageView,
    pad_w: u32,
    pad_h: u32,
    f_bytes: VkDeviceSize,
    hi_w: u32,
    hi_h: u32,
}

unsafe fn destroy_work_buf_alloc(dev: VkDevice, alloc: &mut WorkBufAlloc) {
    if !dev.is_null() {
        if alloc.hi_view != VK_NULL_HANDLE {
            vkDestroyImageView(dev, alloc.hi_view, null());
        }
        if alloc.hi_img != VK_NULL_HANDLE {
            vkDestroyImage(dev, alloc.hi_img, null());
        }
        if alloc.hi_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, alloc.hi_mem, null());
        }
        if alloc.f_buf != VK_NULL_HANDLE {
            vkDestroyBuffer(dev, alloc.f_buf, null());
        }
        if alloc.f_mem != VK_NULL_HANDLE {
            vkFreeMemory(dev, alloc.f_mem, null());
        }
    }
    alloc.hi_view = VK_NULL_HANDLE;
    alloc.hi_img = VK_NULL_HANDLE;
    alloc.hi_mem = VK_NULL_HANDLE;
    alloc.f_buf = VK_NULL_HANDLE;
    alloc.f_mem = VK_NULL_HANDLE;
}

unsafe fn alloc_work_buffers_unlocked(
    dev: VkDevice,
    mp: &VkPhysicalDeviceMemoryProperties,
    pad_w: u32,
    pad_h: u32,
    cw: u32,
    ch: u32,
) -> Option<WorkBufAlloc> {
    let hi_w = cw * 2;
    let hi_h = ch * 2;
    let fb = 7u64 * (pad_w as u64) * (pad_h as u64) * 8;
    let (f_buf, f_mem) = create_buffer_with_device(
        dev,
        mp,
        fb,
        VK_BUFFER_USAGE_STORAGE_BUFFER_BIT,
        VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
    )?;

    let mut alloc = WorkBufAlloc {
        f_buf,
        f_mem,
        hi_img: VK_NULL_HANDLE,
        hi_mem: VK_NULL_HANDLE,
        hi_view: VK_NULL_HANDLE,
        pad_w,
        pad_h,
        f_bytes: fb,
        hi_w,
        hi_h,
    };

    let ici = VkImageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        imageType: VK_IMAGE_TYPE_2D,
        format: VK_FORMAT_R8G8B8A8_UNORM,
        extent: VkExtent3D { width: hi_w, height: hi_h, depth: 1 },
        mipLevels: 1,
        arrayLayers: 1,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage: VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
        sharingMode: VK_SHARING_MODE_EXCLUSIVE,
        queueFamilyIndexCount: 0,
        pQueueFamilyIndices: null(),
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
    };
    if vkCreateImage(dev, &ici, null(), &mut alloc.hi_img) != VK_SUCCESS {
        destroy_work_buf_alloc(dev, &mut alloc);
        return None;
    }
    let mut req = VkMemoryRequirements::default();
    vkGetImageMemoryRequirements(dev, alloc.hi_img, &mut req);
    let mt = find_mem_type_from_props(mp, req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if mt < 0 {
        destroy_work_buf_alloc(dev, &mut alloc);
        return None;
    }
    let mai = VkMemoryAllocateInfo {
        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        pNext: null(),
        allocationSize: req.size,
        memoryTypeIndex: mt as u32,
    };
    if vkAllocateMemory(dev, &mai, null(), &mut alloc.hi_mem) != VK_SUCCESS
        || vkBindImageMemory(dev, alloc.hi_img, alloc.hi_mem, 0) != VK_SUCCESS
    {
        destroy_work_buf_alloc(dev, &mut alloc);
        return None;
    }
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: null(),
        flags: 0,
        image: alloc.hi_img,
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
    if vkCreateImageView(dev, &ivci, null(), &mut alloc.hi_view) != VK_SUCCESS {
        destroy_work_buf_alloc(dev, &mut alloc);
        return None;
    }
    Some(alloc)
}

unsafe fn take_work_buffers_from_state(st: &mut TensorState) -> WorkBufAlloc {
    let old = WorkBufAlloc {
        f_buf: st.f_buf,
        f_mem: st.f_mem,
        hi_img: st.hi_img,
        hi_mem: st.hi_mem,
        hi_view: st.hi_view,
        pad_w: st.pad_w,
        pad_h: st.pad_h,
        f_bytes: st.f_bytes,
        hi_w: st.hi_w,
        hi_h: st.hi_h,
    };
    st.f_buf = VK_NULL_HANDLE;
    st.f_mem = VK_NULL_HANDLE;
    st.hi_img = VK_NULL_HANDLE;
    st.hi_mem = VK_NULL_HANDLE;
    st.hi_view = VK_NULL_HANDLE;
    st.pad_w = 0;
    st.pad_h = 0;
    st.f_bytes = 0;
    st.hi_w = 0;
    st.hi_h = 0;
    old
}

fn work_buffers_match(st: &TensorState, pad_w: u32, pad_h: u32, hi_w: u32, hi_h: u32) -> bool {
    pad_w == st.pad_w
        && pad_h == st.pad_h
        && hi_w == st.hi_w
        && hi_h == st.hi_h
        && st.f_buf != VK_NULL_HANDLE
        && st.hi_img != VK_NULL_HANDLE
        && st.hi_view != VK_NULL_HANDLE
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn tensor_record_locked(
    cmd: crate::vk_ffi::VkCommandBuffer,
    pres_slot: usize,
    swap_rp: VkRenderPass,
    swap_fb: VkFramebuffer,
    src_view: VkImageView,
    phys_w: i32,
    phys_h: i32,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    use_2d_model: bool,
) -> bool {
    if !tensor_ready()
        || swap_rp == VK_NULL_HANDLE
        || swap_fb == VK_NULL_HANDLE
        || src_view == VK_NULL_HANDLE
        || cw <= 0
        || ch <= 0
        || phys_w <= 0
        || phys_h <= 0
    {
        return false;
    }
    let (dev, sw_w, sw_h, mem_props) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.sw_w, vk.sw_h, vk.mem_props)
    };
    if dev.is_null() {
        return false;
    }
    let pad_w = ((cw as u32) + 15) & !15;
    let pad_h = ((ch as u32) + 15) & !15;
    let hi_w = (cw as u32) * 2;
    let hi_h = (ch as u32) * 2;

    let mut st = TEN.lock();
    if !st.ready {
        return false;
    }
    if !work_buffers_match(&st, pad_w, pad_h, hi_w, hi_h) {
        let mut old = take_work_buffers_from_state(&mut st);
        drop(st);

        vkDeviceWaitIdle(dev);
        destroy_work_buf_alloc(dev, &mut old);

        let Some(mut new_alloc) = alloc_work_buffers_unlocked(dev, &mem_props, pad_w, pad_h, cw as u32, ch as u32)
        else {
            return false;
        };

        st = TEN.lock();
        if !st.ready {
            drop(st);
            destroy_work_buf_alloc(dev, &mut new_alloc);
            return false;
        }
        if !work_buffers_match(&st, pad_w, pad_h, hi_w, hi_h) {
            let mut stale = take_work_buffers_from_state(&mut st);
            st.f_buf = new_alloc.f_buf;
            st.f_mem = new_alloc.f_mem;
            st.hi_img = new_alloc.hi_img;
            st.hi_mem = new_alloc.hi_mem;
            st.hi_view = new_alloc.hi_view;
            st.pad_w = new_alloc.pad_w;
            st.pad_h = new_alloc.pad_h;
            st.f_bytes = new_alloc.f_bytes;
            st.hi_w = new_alloc.hi_w;
            st.hi_h = new_alloc.hi_h;
            if stale.f_buf != VK_NULL_HANDLE
                || stale.f_mem != VK_NULL_HANDLE
                || stale.hi_img != VK_NULL_HANDLE
                || stale.hi_mem != VK_NULL_HANDLE
                || stale.hi_view != VK_NULL_HANDLE
            {
                drop(st);
                destroy_work_buf_alloc(dev, &mut stale);
                st = TEN.lock();
                if !st.ready || !work_buffers_match(&st, pad_w, pad_h, hi_w, hi_h) {
                    return false;
                }
            }
        } else {
            drop(st);
            destroy_work_buf_alloc(dev, &mut new_alloc);
            st = TEN.lock();
            if !st.ready || !work_buffers_match(&st, pad_w, pad_h, hi_w, hi_h) {
                return false;
            }
        }
    }

    let slot = pres_slot % OVK_FIF;
    let qbase = (slot as u32) * 5;
    if st.qp != VK_NULL_HANDLE && st.qp_valid[slot] {
        let mut ts = [0u64; 5];
        if vkGetQueryPoolResults(
            dev,
            st.qp,
            qbase,
            5,
            core::mem::size_of_val(&ts),
            ts.as_mut_ptr() as *mut c_void,
            8,
            VK_QUERY_RESULT_64_BIT,
        ) == VK_SUCCESS
            && st.ts_ns > 0.0
            && ts[1] >= ts[0]
            && ts[2] >= ts[1]
            && ts[3] >= ts[2]
            && ts[4] >= ts[3]
        {
            st.ts_sum[0] += ts[4] - ts[0];
            st.ts_sum[1] += ts[1] - ts[0];
            st.ts_sum[2] += ts[2] - ts[1];
            st.ts_sum[3] += ts[3] - ts[2];
            st.ts_sum[4] += ts[4] - ts[3];
            st.ts_frames += 1;
            if (!st.ts_logged && st.ts_frames >= 60) || st.ts_frames >= 300 {
                let scale = (st.ts_ns as f64) / (1_000_000.0 * (st.ts_frames as f64));
                log_rust_locked(format_args!(
                    "[ouncevk] tensor gpu: total={:.2}ms (c0={:.2} mid={:.2} last={:.2} disp={:.2}) n={}",
                    (st.ts_sum[0] as f64) * scale,
                    (st.ts_sum[1] as f64) * scale,
                    (st.ts_sum[2] as f64) * scale,
                    (st.ts_sum[3] as f64) * scale,
                    (st.ts_sum[4] as f64) * scale,
                    st.ts_frames,
                ));
                st.ts_sum = [0; 5];
                st.ts_frames = 0;
                st.ts_logged = true;
            }
        }
    }
    if st.qp != VK_NULL_HANDLE {
        vkCmdResetQueryPool(cmd, st.qp, qbase, 5);
    }

    let dii = VkDescriptorImageInfo {
        sampler: st.sampler,
        imageView: src_view,
        imageLayout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    };
    let db_w = VkDescriptorBufferInfo { buffer: st.w_buf, offset: 0, range: (WEBSR_M_MODEL_BYTES as u64) * 2 };
    let db_f = VkDescriptorBufferInfo { buffer: st.f_buf, offset: 0, range: st.f_bytes };
    let di_hi_w =
        VkDescriptorImageInfo { sampler: VK_NULL_HANDLE, imageView: st.hi_view, imageLayout: VK_IMAGE_LAYOUT_GENERAL };
    let di_hi_r = VkDescriptorImageInfo {
        sampler: st.sampler,
        imageView: st.hi_view,
        imageLayout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    };
    let writes = [
        VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: st.comp_ds[slot],
            dstBinding: 0,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            pImageInfo: &dii,
            ..Default::default()
        },
        VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: st.comp_ds[slot],
            dstBinding: 1,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            pBufferInfo: &db_w,
            ..Default::default()
        },
        VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: st.comp_ds[slot],
            dstBinding: 2,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
            pBufferInfo: &db_f,
            ..Default::default()
        },
        VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: st.comp_ds[slot],
            dstBinding: 3,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
            pImageInfo: &di_hi_w,
            ..Default::default()
        },
        VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            dstSet: st.disp_ds[slot],
            dstBinding: 0,
            descriptorCount: 1,
            descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            pImageInfo: &di_hi_r,
            ..Default::default()
        },
    ];
    vkUpdateDescriptorSets(dev, 5, writes.as_ptr(), 0, null());

    let war = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_SHADER_READ_BIT,
        dstAccessMask: VK_ACCESS_SHADER_WRITE_BIT,
    };
    vkCmdPipelineBarrier(
        cmd,
        VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        0,
        1,
        &war,
        0,
        null(),
        0,
        null(),
    );
    if st.qp != VK_NULL_HANDLE {
        vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, st.qp, qbase);
    }

    let mbase = if use_2d_model { WEBSR_M_MODEL_STRIDE as u32 } else { 0 };
    let layer_stride = pad_w * pad_h;
    let gx16 = pad_w / 16;
    let gy16 = pad_h / 16;
    let gy4 = pad_h / 4;

    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, st.comp_pl, 0, 1, &st.comp_ds[slot], 0, null());
    let mut pc = TenCompPush {
        cw: cw as u32,
        ch: ch as u32,
        pad_w,
        pad_h,
        cx: cx.max(0) as u32,
        cy: cy.max(0) as u32,
        src_off: 0,
        dst_off: 0,
        w_off: mbase + (WEBSR_M_W0_OFF as u32),
        b_off: mbase + (WEBSR_M_B0_OFF as u32),
    };
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, st.pipe_c0);
    vkCmdPushConstants(
        cmd,
        st.comp_pl,
        VK_SHADER_STAGE_COMPUTE_BIT,
        0,
        core::mem::size_of::<TenCompPush>() as u32,
        &pc as *const _ as *const c_void,
    );
    vkCmdDispatch(cmd, gx16, gy16, 1);
    if st.qp != VK_NULL_HANDLE {
        vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, st.qp, qbase + 1);
    }

    let c2c = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_SHADER_WRITE_BIT,
        dstAccessMask: VK_ACCESS_SHADER_READ_BIT,
    };
    vkCmdPipelineBarrier(
        cmd,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        0,
        1,
        &c2c,
        0,
        null(),
        0,
        null(),
    );

    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, st.pipe_c8);
    for l in 1u32..=6u32 {
        let wb = mbase + (WEBSR_M_MID_BASE_OFF as u32) + (l - 1) * (WEBSR_M_MID_STRIDE as u32);
        pc.src_off = (l - 1) * layer_stride;
        pc.dst_off = l * layer_stride;
        pc.w_off = wb;
        pc.b_off = wb + (WEBSR_M_MID_BIAS_OFF as u32);
        vkCmdPushConstants(
            cmd,
            st.comp_pl,
            VK_SHADER_STAGE_COMPUTE_BIT,
            0,
            core::mem::size_of::<TenCompPush>() as u32,
            &pc as *const _ as *const c_void,
        );
        vkCmdDispatch(cmd, gx16, gy16, 1);
        vkCmdPipelineBarrier(
            cmd,
            VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
            VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
            0,
            1,
            &c2c,
            0,
            null(),
            0,
            null(),
        );
    }
    if st.qp != VK_NULL_HANDLE {
        vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, st.qp, qbase + 2);
    }

    cmd_barrier_image(
        cmd,
        st.hi_img,
        VK_IMAGE_ASPECT_COLOR_BIT,
        1,
        1,
        VK_IMAGE_LAYOUT_UNDEFINED,
        VK_IMAGE_LAYOUT_GENERAL,
    );
    pc.src_off = 0;
    pc.dst_off = 0;
    pc.w_off = mbase + (WEBSR_M_WLAST_OFF as u32);
    pc.b_off = mbase + (WEBSR_M_BLAST_OFF as u32);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, st.pipe_c56);
    vkCmdPushConstants(
        cmd,
        st.comp_pl,
        VK_SHADER_STAGE_COMPUTE_BIT,
        0,
        core::mem::size_of::<TenCompPush>() as u32,
        &pc as *const _ as *const c_void,
    );
    vkCmdDispatch(cmd, gx16, gy4, 1);
    if st.qp != VK_NULL_HANDLE {
        vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, st.qp, qbase + 3);
    }

    cmd_barrier_image(
        cmd,
        st.hi_img,
        VK_IMAGE_ASPECT_COLOR_BIT,
        1,
        1,
        VK_IMAGE_LAYOUT_GENERAL,
        VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    );

    let rpbi = VkRenderPassBeginInfo {
        sType: VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        pNext: null(),
        renderPass: swap_rp,
        framebuffer: swap_fb,
        renderArea: VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: sw_w, height: sw_h } },
        clearValueCount: 0,
        pClearValues: null(),
    };
    vkCmdBeginRenderPass(cmd, &rpbi, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, st.pipe_disp);
    vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, st.disp_pl, 0, 1, &st.disp_ds[slot], 0, null());
    vkCmdDraw(cmd, 3, 1, 0, 0);
    vkCmdEndRenderPass(cmd);
    if st.qp != VK_NULL_HANDLE {
        vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, st.qp, qbase + 4);
        st.qp_valid[slot] = true;
    }

    if !st.logged_active {
        st.logged_active = true;
        log_rust_locked(format_args!(
            "[ouncevk] tensor upscaler active ({}, {}x{} -> {}x{}, pad={}x{})",
            if use_2d_model { "WebSR 2D" } else { "WebSR 3D" },
            cw,
            ch,
            sw_w,
            sw_h,
            pad_w,
            pad_h
        ));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tensor_init_and_record_obey_spinlock_rank_ordering() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            tensor_shutdown_locked();
            let mut mp = VkPhysicalDeviceMemoryProperties::default();
            mp.memoryTypeCount = 1;
            mp.memoryTypes[0].propertyFlags = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT;
            {
                let mut vk = OVK_VK.lock();
                vk.dev = 0x1000usize as VkDevice;
                vk.phys = 0x2000usize as VkPhysicalDevice;
                vk.coop_matrix_enabled = true;
                vk.sw_w = 1920;
                vk.sw_h = 1080;
                vk.mem_props = mp;
            }

            // 1. tensor_init_locked + upload_weights_unlocked must never hold TEN while locking OVK_VK.
            tensor_init_locked(0x111, 0x222);
            assert!(upload_weights_unlocked(0x1000usize as VkDevice, &mp, 0).is_none());

            // 2. tensor_record_locked resize/allocation path drops TEN before buffer/image allocation.
            {
                let mut st = TEN.lock();
                *st = TensorState::empty();
                st.ready = true;
                st.sampler = 0x222;
                st.w_buf = 0x333;
                TEN_READY.store(true, Ordering::Release);
            }
            let fake_cmd = 0x3000usize as crate::vk_ffi::VkCommandBuffer;
            assert!(!tensor_record_locked(fake_cmd, 0, 0x111, 0x444, 0x555, 1280, 720, 0, 0, 1280, 720, false,));

            // 3. tensor_record_locked fast path with matching buffers records commands under TEN (35) -> LOG_RING (40).
            {
                let mut st = TEN.lock();
                st.ready = true;
                st.logged_active = false;
                st.pad_w = 1280;
                st.pad_h = 720;
                st.hi_w = 2560;
                st.hi_h = 1440;
                st.f_bytes = 7 * 1280 * 720 * 8;
                st.f_buf = 0x666;
                st.hi_img = 0x777;
                st.hi_view = 0x888;
                st.w_buf = 0x333;
                TEN_READY.store(true, Ordering::Release);
            }
            assert!(tensor_record_locked(fake_cmd, 0, 0x111, 0x444, 0x555, 1280, 720, 0, 0, 1280, 720, true,));

            tensor_shutdown_locked();
            {
                let mut vk = OVK_VK.lock();
                vk.dev = null_mut();
                vk.phys = null_mut();
                vk.coop_matrix_enabled = false;
            }
        }
    }
}
