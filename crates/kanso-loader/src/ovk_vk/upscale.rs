#![allow(dead_code, non_snake_case)]

use core::ffi::c_void;
use core::ptr::null;

use kanso_vk::cmd_ir::OVK_FIF;
use kanso_vk::shaders::{
    k_ovk_fsr1_easu_spv, k_ovk_fsr1_rcas_spv, k_ovk_pixel_sharp_spv, k_ovk_upscale_vs_spv,
};
use kanso_vk::upscale::{pass_select_upscaler, rcas_attenuation, upscale_select_mode, UpscaleMode};

use crate::ovk_nvn::OVK_VK;
use crate::ovk_types::OVK_MAX_SW_IMAGES;
use crate::ovk_vk::mem::find_mem_type_from_props;
use crate::ovk_vk::tensor::{
    tensor_init_locked, tensor_ready, tensor_record_locked, tensor_shutdown_locked,
};
use crate::prof::SpinLock;
use crate::shims::core::log_rust_locked;
use crate::vk_ffi::{
    vkAllocateDescriptorSets, vkAllocateMemory, vkBindImageMemory, vkCmdBeginRenderPass,
    vkCmdBindDescriptorSets, vkCmdBindPipeline, vkCmdDraw, vkCmdEndRenderPass, vkCmdPushConstants,
    vkCreateDescriptorPool, vkCreateDescriptorSetLayout, vkCreateFramebuffer,
    vkCreateGraphicsPipelines, vkCreateImage, vkCreateImageView, vkCreatePipelineLayout,
    vkCreateRenderPass, vkCreateSampler, vkCreateShaderModule, vkDestroyDescriptorPool,
    vkDestroyDescriptorSetLayout, vkDestroyFramebuffer, vkDestroyImage, vkDestroyImageView,
    vkDestroyPipeline, vkDestroyPipelineLayout, vkDestroyRenderPass, vkDestroySampler,
    vkDestroyShaderModule, vkFreeMemory, vkGetImageMemoryRequirements, vkUpdateDescriptorSets,
    VkAllocationCallbacks, VkAttachmentDescription, VkAttachmentReference, VkCommandBuffer,
    VkComponentMapping, VkDescriptorImageInfo, VkDescriptorPool, VkDescriptorPoolCreateInfo,
    VkDescriptorPoolSize, VkDescriptorSet, VkDescriptorSetAllocateInfo, VkDescriptorSetLayout,
    VkDescriptorSetLayoutBinding, VkDescriptorSetLayoutCreateInfo, VkDevice, VkDeviceMemory,
    VkDeviceSize, VkExtent2D, VkExtent3D, VkFormat, VkFramebuffer, VkFramebufferCreateInfo,
    VkGraphicsPipelineCreateInfo, VkImage, VkImageCreateInfo, VkImageLayout,
    VkImageSubresourceRange, VkImageView, VkImageViewCreateInfo, VkMemoryAllocateInfo,
    VkMemoryRequirements, VkOffset2D, VkPipeline, VkPipelineCache,
    VkPipelineColorBlendAttachmentState, VkPipelineColorBlendStateCreateInfo,
    VkPipelineInputAssemblyStateCreateInfo, VkPipelineLayout, VkPipelineLayoutCreateInfo,
    VkPipelineMultisampleStateCreateInfo, VkPipelineRasterizationStateCreateInfo,
    VkPipelineShaderStageCreateInfo, VkPipelineVertexInputStateCreateInfo,
    VkPipelineViewportStateCreateInfo, VkPushConstantRange, VkRect2D, VkRenderPass,
    VkRenderPassBeginInfo, VkRenderPassCreateInfo, VkResult, VkSampler, VkSamplerCreateInfo,
    VkShaderModule, VkShaderModuleCreateInfo, VkSubpassDependency, VkSubpassDescription,
    VkViewport, VkWriteDescriptorSet, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
    VK_ATTACHMENT_LOAD_OP_DONT_CARE, VK_ATTACHMENT_STORE_OP_DONT_CARE,
    VK_ATTACHMENT_STORE_OP_STORE, VK_CULL_MODE_NONE, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
    VK_FALSE, VK_FILTER_LINEAR, VK_FORMAT_R8G8B8A8_UNORM, VK_FRONT_FACE_COUNTER_CLOCKWISE,
    VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TILING_OPTIMAL,
    VK_IMAGE_TYPE_2D, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, VK_IMAGE_USAGE_SAMPLED_BIT,
    VK_IMAGE_VIEW_TYPE_2D, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, VK_NULL_HANDLE,
    VK_PIPELINE_BIND_POINT_GRAPHICS, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_POLYGON_MODE_FILL,
    VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
    VK_SAMPLER_MIPMAP_MODE_NEAREST, VK_SAMPLE_COUNT_1_BIT, VK_SHADER_STAGE_FRAGMENT_BIT,
    VK_SHADER_STAGE_VERTEX_BIT, VK_SHARING_MODE_EXCLUSIVE,
    VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
    VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
    VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
    VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, VK_SUBPASS_CONTENTS_INLINE, VK_SUBPASS_EXTERNAL,
    VK_SUCCESS,
};

struct UpscaleState {
    init_tried: bool,
    ready: bool,
    fsr_ready: bool,
    sampler: VkSampler,
    desc_pool: VkDescriptorPool,
    ds_layout: VkDescriptorSetLayout,
    pipe_layout: VkPipelineLayout,
    ds_src: [VkDescriptorSet; OVK_FIF],
    ds_inter: VkDescriptorSet,
    rp_inter: VkRenderPass,
    rp_swap: VkRenderPass,
    inter_img: VkImage,
    inter_mem: VkDeviceMemory,
    inter_view: VkImageView,
    inter_fb: VkFramebuffer,
    swap_views: [VkImageView; OVK_MAX_SW_IMAGES],
    swap_fbs: [VkFramebuffer; OVK_MAX_SW_IMAGES],
    pipe_easu: VkPipeline,
    pipe_rcas: VkPipeline,
    pipe_sharp: VkPipeline,
}

unsafe impl Send for UpscaleState {}

impl UpscaleState {
    const fn empty() -> Self {
        Self {
            init_tried: false,
            ready: false,
            fsr_ready: false,
            sampler: VK_NULL_HANDLE,
            desc_pool: VK_NULL_HANDLE,
            ds_layout: VK_NULL_HANDLE,
            pipe_layout: VK_NULL_HANDLE,
            ds_src: [VK_NULL_HANDLE; OVK_FIF],
            ds_inter: VK_NULL_HANDLE,
            rp_inter: VK_NULL_HANDLE,
            rp_swap: VK_NULL_HANDLE,
            inter_img: VK_NULL_HANDLE,
            inter_mem: VK_NULL_HANDLE,
            inter_view: VK_NULL_HANDLE,
            inter_fb: VK_NULL_HANDLE,
            swap_views: [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES],
            swap_fbs: [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES],
            pipe_easu: VK_NULL_HANDLE,
            pipe_rcas: VK_NULL_HANDLE,
            pipe_sharp: VK_NULL_HANDLE,
        }
    }
}

static UP: SpinLock<UpscaleState> = SpinLock::new_ranked(UpscaleState::empty(), "UP", 35);

struct UpscaleVkOps {
    create_sampler: unsafe fn(
        VkDevice,
        *const VkSamplerCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkSampler,
    ) -> VkResult,
    destroy_sampler: unsafe fn(VkDevice, VkSampler, *const VkAllocationCallbacks),
    create_desc_pool: unsafe fn(
        VkDevice,
        *const VkDescriptorPoolCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkDescriptorPool,
    ) -> VkResult,
    destroy_desc_pool: unsafe fn(VkDevice, VkDescriptorPool, *const VkAllocationCallbacks),
    create_dsl: unsafe fn(
        VkDevice,
        *const VkDescriptorSetLayoutCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkDescriptorSetLayout,
    ) -> VkResult,
    destroy_dsl: unsafe fn(VkDevice, VkDescriptorSetLayout, *const VkAllocationCallbacks),
    create_pipe_layout: unsafe fn(
        VkDevice,
        *const VkPipelineLayoutCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkPipelineLayout,
    ) -> VkResult,
    destroy_pipe_layout: unsafe fn(VkDevice, VkPipelineLayout, *const VkAllocationCallbacks),
    alloc_desc_sets:
        unsafe fn(VkDevice, *const VkDescriptorSetAllocateInfo, *mut VkDescriptorSet) -> VkResult,
    create_rp: unsafe fn(
        VkDevice,
        *const VkRenderPassCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkRenderPass,
    ) -> VkResult,
    destroy_rp: unsafe fn(VkDevice, VkRenderPass, *const VkAllocationCallbacks),
    create_image: unsafe fn(
        VkDevice,
        *const VkImageCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkImage,
    ) -> VkResult,
    destroy_image: unsafe fn(VkDevice, VkImage, *const VkAllocationCallbacks),
    get_image_mem_req: unsafe fn(VkDevice, VkImage, *mut VkMemoryRequirements),
    alloc_mem: unsafe fn(
        VkDevice,
        *const VkMemoryAllocateInfo,
        *const VkAllocationCallbacks,
        *mut VkDeviceMemory,
    ) -> VkResult,
    free_mem: unsafe fn(VkDevice, VkDeviceMemory, *const VkAllocationCallbacks),
    bind_image_mem: unsafe fn(VkDevice, VkImage, VkDeviceMemory, VkDeviceSize) -> VkResult,
    create_image_view: unsafe fn(
        VkDevice,
        *const VkImageViewCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkImageView,
    ) -> VkResult,
    destroy_image_view: unsafe fn(VkDevice, VkImageView, *const VkAllocationCallbacks),
    create_fb: unsafe fn(
        VkDevice,
        *const VkFramebufferCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkFramebuffer,
    ) -> VkResult,
    destroy_fb: unsafe fn(VkDevice, VkFramebuffer, *const VkAllocationCallbacks),
    update_desc_sets: unsafe fn(VkDevice, u32, *const VkWriteDescriptorSet, u32, *const c_void),
    create_shader_mod: unsafe fn(
        VkDevice,
        *const VkShaderModuleCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkShaderModule,
    ) -> VkResult,
    destroy_shader_mod: unsafe fn(VkDevice, VkShaderModule, *const VkAllocationCallbacks),
    create_gfx_pipes: unsafe fn(
        VkDevice,
        VkPipelineCache,
        u32,
        *const VkGraphicsPipelineCreateInfo,
        *const VkAllocationCallbacks,
        *mut VkPipeline,
    ) -> VkResult,
    destroy_pipe: unsafe fn(VkDevice, VkPipeline, *const VkAllocationCallbacks),
    tensor_init: unsafe fn(VkRenderPass, VkSampler),
    tensor_shutdown: unsafe fn(),
}

impl UpscaleVkOps {
    const fn live() -> Self {
        unsafe fn w_cs(
            d: VkDevice,
            c: *const VkSamplerCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkSampler,
        ) -> VkResult {
            vkCreateSampler(d, c, a, o)
        }
        unsafe fn w_ds(d: VkDevice, h: VkSampler, a: *const VkAllocationCallbacks) {
            vkDestroySampler(d, h, a)
        }
        unsafe fn w_cdp(
            d: VkDevice,
            c: *const VkDescriptorPoolCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkDescriptorPool,
        ) -> VkResult {
            vkCreateDescriptorPool(d, c, a, o)
        }
        unsafe fn w_ddp(d: VkDevice, h: VkDescriptorPool, a: *const VkAllocationCallbacks) {
            vkDestroyDescriptorPool(d, h, a)
        }
        unsafe fn w_cdsl(
            d: VkDevice,
            c: *const VkDescriptorSetLayoutCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkDescriptorSetLayout,
        ) -> VkResult {
            vkCreateDescriptorSetLayout(d, c, a, o)
        }
        unsafe fn w_ddsl(d: VkDevice, h: VkDescriptorSetLayout, a: *const VkAllocationCallbacks) {
            vkDestroyDescriptorSetLayout(d, h, a)
        }
        unsafe fn w_cpl(
            d: VkDevice,
            c: *const VkPipelineLayoutCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkPipelineLayout,
        ) -> VkResult {
            vkCreatePipelineLayout(d, c, a, o)
        }
        unsafe fn w_dpl(d: VkDevice, h: VkPipelineLayout, a: *const VkAllocationCallbacks) {
            vkDestroyPipelineLayout(d, h, a)
        }
        unsafe fn w_ads(
            d: VkDevice,
            c: *const VkDescriptorSetAllocateInfo,
            o: *mut VkDescriptorSet,
        ) -> VkResult {
            vkAllocateDescriptorSets(d, c, o)
        }
        unsafe fn w_crp(
            d: VkDevice,
            c: *const VkRenderPassCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkRenderPass,
        ) -> VkResult {
            vkCreateRenderPass(d, c, a, o)
        }
        unsafe fn w_drp(d: VkDevice, h: VkRenderPass, a: *const VkAllocationCallbacks) {
            vkDestroyRenderPass(d, h, a)
        }
        unsafe fn w_ci(
            d: VkDevice,
            c: *const VkImageCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkImage,
        ) -> VkResult {
            vkCreateImage(d, c, a, o)
        }
        unsafe fn w_di(d: VkDevice, h: VkImage, a: *const VkAllocationCallbacks) {
            vkDestroyImage(d, h, a)
        }
        unsafe fn w_gimr(d: VkDevice, i: VkImage, r: *mut VkMemoryRequirements) {
            vkGetImageMemoryRequirements(d, i, r)
        }
        unsafe fn w_am(
            d: VkDevice,
            c: *const VkMemoryAllocateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkDeviceMemory,
        ) -> VkResult {
            vkAllocateMemory(d, c, a, o)
        }
        unsafe fn w_fm(d: VkDevice, h: VkDeviceMemory, a: *const VkAllocationCallbacks) {
            vkFreeMemory(d, h, a)
        }
        unsafe fn w_bim(d: VkDevice, i: VkImage, m: VkDeviceMemory, o: VkDeviceSize) -> VkResult {
            vkBindImageMemory(d, i, m, o)
        }
        unsafe fn w_civ(
            d: VkDevice,
            c: *const VkImageViewCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkImageView,
        ) -> VkResult {
            vkCreateImageView(d, c, a, o)
        }
        unsafe fn w_div(d: VkDevice, h: VkImageView, a: *const VkAllocationCallbacks) {
            vkDestroyImageView(d, h, a)
        }
        unsafe fn w_cfb(
            d: VkDevice,
            c: *const VkFramebufferCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkFramebuffer,
        ) -> VkResult {
            vkCreateFramebuffer(d, c, a, o)
        }
        unsafe fn w_dfb(d: VkDevice, h: VkFramebuffer, a: *const VkAllocationCallbacks) {
            vkDestroyFramebuffer(d, h, a)
        }
        unsafe fn w_uds(
            d: VkDevice,
            wc: u32,
            w: *const VkWriteDescriptorSet,
            cc: u32,
            cp: *const c_void,
        ) {
            vkUpdateDescriptorSets(d, wc, w, cc, cp)
        }
        unsafe fn w_csm(
            d: VkDevice,
            c: *const VkShaderModuleCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkShaderModule,
        ) -> VkResult {
            vkCreateShaderModule(d, c, a, o)
        }
        unsafe fn w_dsm(d: VkDevice, h: VkShaderModule, a: *const VkAllocationCallbacks) {
            vkDestroyShaderModule(d, h, a)
        }
        unsafe fn w_cgp(
            d: VkDevice,
            pc: VkPipelineCache,
            cnt: u32,
            c: *const VkGraphicsPipelineCreateInfo,
            a: *const VkAllocationCallbacks,
            o: *mut VkPipeline,
        ) -> VkResult {
            vkCreateGraphicsPipelines(d, pc, cnt, c, a, o)
        }
        unsafe fn w_dp(d: VkDevice, h: VkPipeline, a: *const VkAllocationCallbacks) {
            vkDestroyPipeline(d, h, a)
        }
        unsafe fn w_ti(rp: VkRenderPass, s: VkSampler) {
            tensor_init_locked(rp, s)
        }
        unsafe fn w_ts() {
            tensor_shutdown_locked()
        }
        Self {
            create_sampler: w_cs,
            destroy_sampler: w_ds,
            create_desc_pool: w_cdp,
            destroy_desc_pool: w_ddp,
            create_dsl: w_cdsl,
            destroy_dsl: w_ddsl,
            create_pipe_layout: w_cpl,
            destroy_pipe_layout: w_dpl,
            alloc_desc_sets: w_ads,
            create_rp: w_crp,
            destroy_rp: w_drp,
            create_image: w_ci,
            destroy_image: w_di,
            get_image_mem_req: w_gimr,
            alloc_mem: w_am,
            free_mem: w_fm,
            bind_image_mem: w_bim,
            create_image_view: w_civ,
            destroy_image_view: w_div,
            create_fb: w_cfb,
            destroy_fb: w_dfb,
            update_desc_sets: w_uds,
            create_shader_mod: w_csm,
            destroy_shader_mod: w_dsm,
            create_gfx_pipes: w_cgp,
            destroy_pipe: w_dp,
            tensor_init: w_ti,
            tensor_shutdown: w_ts,
        }
    }
}

unsafe fn create_spv_mod(ops: &UpscaleVkOps, dev: VkDevice, words: &[u32]) -> VkShaderModule {
    let ci = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        codeSize: core::mem::size_of_val(words),
        pCode: words.as_ptr(),
    };
    let mut mod_h = VK_NULL_HANDLE;
    if (ops.create_shader_mod)(dev, &ci, null(), &mut mod_h) == VK_SUCCESS {
        mod_h
    } else {
        VK_NULL_HANDLE
    }
}

unsafe fn create_up_rp(
    ops: &UpscaleVkOps,
    dev: VkDevice,
    fmt: VkFormat,
    final_layout: VkImageLayout,
    to_shader_read: bool,
) -> VkRenderPass {
    let att = VkAttachmentDescription {
        flags: 0,
        format: fmt,
        samples: VK_SAMPLE_COUNT_1_BIT,
        loadOp: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
        storeOp: VK_ATTACHMENT_STORE_OP_STORE,
        stencilLoadOp: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
        stencilStoreOp: VK_ATTACHMENT_STORE_OP_DONT_CARE,
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
        finalLayout: final_layout,
    };
    let aref = VkAttachmentReference {
        attachment: 0,
        layout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    };
    let sub = VkSubpassDescription {
        flags: 0,
        pipelineBindPoint: VK_PIPELINE_BIND_POINT_GRAPHICS,
        inputAttachmentCount: 0,
        pInputAttachments: null(),
        colorAttachmentCount: 1,
        pColorAttachments: &aref,
        pResolveAttachments: null(),
        pDepthStencilAttachment: null(),
        preserveAttachmentCount: 0,
        pPreserveAttachments: null(),
    };
    let deps = [
        VkSubpassDependency {
            srcSubpass: VK_SUBPASS_EXTERNAL,
            dstSubpass: 0,
            srcStageMask: VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT | VK_PIPELINE_STAGE_TRANSFER_BIT,
            dstStageMask: VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
            srcAccessMask: 0,
            dstAccessMask: VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            dependencyFlags: 0,
        },
        VkSubpassDependency {
            srcSubpass: 0,
            dstSubpass: VK_SUBPASS_EXTERNAL,
            srcStageMask: VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
            dstStageMask: if to_shader_read {
                VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT
            } else {
                VK_PIPELINE_STAGE_TRANSFER_BIT
            },
            srcAccessMask: VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            dstAccessMask: if to_shader_read {
                VK_ACCESS_SHADER_READ_BIT
            } else {
                VK_ACCESS_TRANSFER_READ_BIT | VK_ACCESS_TRANSFER_WRITE_BIT
            },
            dependencyFlags: 0,
        },
    ];
    let rpci = VkRenderPassCreateInfo {
        sType: VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        pNext: null(),
        flags: 0,
        attachmentCount: 1,
        pAttachments: &att,
        subpassCount: 1,
        pSubpasses: &sub,
        dependencyCount: 2,
        pDependencies: deps.as_ptr(),
    };
    let mut rp = VK_NULL_HANDLE;
    if (ops.create_rp)(dev, &rpci, null(), &mut rp) == VK_SUCCESS {
        rp
    } else {
        VK_NULL_HANDLE
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn create_up_pipe(
    ops: &UpscaleVkOps,
    dev: VkDevice,
    pcache: VkPipelineCache,
    layout: VkPipelineLayout,
    vs: VkShaderModule,
    fs: VkShaderModule,
    rp: VkRenderPass,
    sw_w: u32,
    sw_h: u32,
) -> VkPipeline {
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
    let vp = VkViewport {
        x: 0.0,
        y: 0.0,
        width: sw_w as f32,
        height: sw_h as f32,
        minDepth: 0.0,
        maxDepth: 1.0,
    };
    let sc = VkRect2D {
        offset: VkOffset2D { x: 0, y: 0 },
        extent: VkExtent2D {
            width: sw_w,
            height: sw_h,
        },
    };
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
        minSampleShading: 0.0,
        pSampleMask: null(),
        alphaToCoverageEnable: VK_FALSE,
        alphaToOneEnable: VK_FALSE,
    };
    let cba = VkPipelineColorBlendAttachmentState {
        colorWriteMask: 0xF,
        ..Default::default()
    };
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
    let mut pipe = VK_NULL_HANDLE;
    if (ops.create_gfx_pipes)(dev, pcache, 1, &gpci, null(), &mut pipe) == VK_SUCCESS {
        pipe
    } else {
        VK_NULL_HANDLE
    }
}

unsafe fn destroy_upscale_inter_handles(
    ops: &UpscaleVkOps,
    dev: VkDevice,
    inter_fb: &mut VkFramebuffer,
    inter_view: &mut VkImageView,
    inter_img: &mut VkImage,
    inter_mem: &mut VkDeviceMemory,
    rp_inter: &mut VkRenderPass,
) {
    if !dev.is_null() {
        if *inter_fb != VK_NULL_HANDLE {
            (ops.destroy_fb)(dev, *inter_fb, null());
        }
        if *inter_view != VK_NULL_HANDLE {
            (ops.destroy_image_view)(dev, *inter_view, null());
        }
        if *inter_img != VK_NULL_HANDLE {
            (ops.destroy_image)(dev, *inter_img, null());
        }
        if *inter_mem != VK_NULL_HANDLE {
            (ops.free_mem)(dev, *inter_mem, null());
        }
        if *rp_inter != VK_NULL_HANDLE {
            (ops.destroy_rp)(dev, *rp_inter, null());
        }
    }
    *inter_fb = VK_NULL_HANDLE;
    *inter_view = VK_NULL_HANDLE;
    *inter_img = VK_NULL_HANDLE;
    *inter_mem = VK_NULL_HANDLE;
    *rp_inter = VK_NULL_HANDLE;
}

#[allow(clippy::too_many_arguments)]
unsafe fn cleanup_partial_and_shutdown(
    ops: &UpscaleVkOps,
    dev: VkDevice,
    inter_fb: &mut VkFramebuffer,
    inter_view: &mut VkImageView,
    inter_img: &mut VkImage,
    inter_mem: &mut VkDeviceMemory,
    rp_inter: &mut VkRenderPass,
    swap_views: &mut [VkImageView; OVK_MAX_SW_IMAGES],
    swap_fbs: &mut [VkFramebuffer; OVK_MAX_SW_IMAGES],
    pipe_easu: &mut VkPipeline,
    pipe_rcas: &mut VkPipeline,
    pipe_sharp: &mut VkPipeline,
) {
    if !dev.is_null() {
        if *pipe_easu != VK_NULL_HANDLE {
            (ops.destroy_pipe)(dev, *pipe_easu, null());
        }
        if *pipe_rcas != VK_NULL_HANDLE {
            (ops.destroy_pipe)(dev, *pipe_rcas, null());
        }
        if *pipe_sharp != VK_NULL_HANDLE {
            (ops.destroy_pipe)(dev, *pipe_sharp, null());
        }
        for i in 0..OVK_MAX_SW_IMAGES {
            if swap_fbs[i] != VK_NULL_HANDLE {
                (ops.destroy_fb)(dev, swap_fbs[i], null());
            }
            if swap_views[i] != VK_NULL_HANDLE {
                (ops.destroy_image_view)(dev, swap_views[i], null());
            }
        }
    }
    *pipe_easu = VK_NULL_HANDLE;
    *pipe_rcas = VK_NULL_HANDLE;
    *pipe_sharp = VK_NULL_HANDLE;
    *swap_views = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
    *swap_fbs = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
    destroy_upscale_inter_handles(
        ops, dev, inter_fb, inter_view, inter_img, inter_mem, rp_inter,
    );
    upscale_shutdown_with_ops(ops);
    UP.lock().init_tried = true;
}

unsafe fn upscale_shutdown_with_ops(ops: &UpscaleVkOps) {
    (ops.tensor_shutdown)();
    let dev = OVK_VK.lock().dev;
    let mut st = UP.lock();
    if !dev.is_null() {
        if st.pipe_easu != VK_NULL_HANDLE {
            (ops.destroy_pipe)(dev, st.pipe_easu, null());
        }
        if st.pipe_rcas != VK_NULL_HANDLE {
            (ops.destroy_pipe)(dev, st.pipe_rcas, null());
        }
        if st.pipe_sharp != VK_NULL_HANDLE {
            (ops.destroy_pipe)(dev, st.pipe_sharp, null());
        }
        for i in 0..OVK_MAX_SW_IMAGES {
            if st.swap_fbs[i] != VK_NULL_HANDLE {
                (ops.destroy_fb)(dev, st.swap_fbs[i], null());
            }
            if st.swap_views[i] != VK_NULL_HANDLE {
                (ops.destroy_image_view)(dev, st.swap_views[i], null());
            }
        }
        if st.inter_fb != VK_NULL_HANDLE {
            (ops.destroy_fb)(dev, st.inter_fb, null());
        }
        if st.inter_view != VK_NULL_HANDLE {
            (ops.destroy_image_view)(dev, st.inter_view, null());
        }
        if st.inter_img != VK_NULL_HANDLE {
            (ops.destroy_image)(dev, st.inter_img, null());
        }
        if st.inter_mem != VK_NULL_HANDLE {
            (ops.free_mem)(dev, st.inter_mem, null());
        }
        if st.rp_inter != VK_NULL_HANDLE {
            (ops.destroy_rp)(dev, st.rp_inter, null());
        }
        if st.rp_swap != VK_NULL_HANDLE {
            (ops.destroy_rp)(dev, st.rp_swap, null());
        }
        if st.pipe_layout != VK_NULL_HANDLE {
            (ops.destroy_pipe_layout)(dev, st.pipe_layout, null());
        }
        if st.ds_layout != VK_NULL_HANDLE {
            (ops.destroy_dsl)(dev, st.ds_layout, null());
        }
        if st.desc_pool != VK_NULL_HANDLE {
            (ops.destroy_desc_pool)(dev, st.desc_pool, null());
        }
        if st.sampler != VK_NULL_HANDLE {
            (ops.destroy_sampler)(dev, st.sampler, null());
        }
    }
    *st = UpscaleState::empty();
}

pub(crate) unsafe fn upscale_shutdown_locked() {
    upscale_shutdown_with_ops(&UpscaleVkOps::live());
}

unsafe fn upscale_init_with_ops(ops: &UpscaleVkOps) {
    if UP.lock().init_tried {
        return;
    }
    let (dev, pcache, fp16, sw_w, sw_h, sw_fmt, sw_cnt, sw_imgs, mem_props) = {
        let vk = OVK_VK.lock();
        (
            vk.dev,
            vk.pipe_cache,
            vk.fp16_enabled,
            vk.sw_w,
            vk.sw_h,
            vk.sw_fmt,
            vk.sw_img_cnt,
            vk.sw_imgs,
            vk.mem_props,
        )
    };
    if dev.is_null() || sw_w == 0 || sw_h == 0 || sw_cnt == 0 {
        return;
    }

    {
        let mut st = UP.lock();
        st.init_tried = true;
    }

    let sci = VkSamplerCreateInfo {
        sType: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
        pNext: null(),
        flags: 0,
        magFilter: VK_FILTER_LINEAR,
        minFilter: VK_FILTER_LINEAR,
        mipmapMode: VK_SAMPLER_MIPMAP_MODE_NEAREST,
        addressModeU: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        addressModeV: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        addressModeW: VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        mipLodBias: 0.0,
        anisotropyEnable: VK_FALSE,
        maxAnisotropy: 1.0,
        compareEnable: VK_FALSE,
        compareOp: 0,
        minLod: 0.0,
        maxLod: 0.0,
        borderColor: 0,
        unnormalizedCoordinates: VK_FALSE,
    };
    let mut sampler = VK_NULL_HANDLE;
    if (ops.create_sampler)(dev, &sci, null(), &mut sampler) != VK_SUCCESS {
        upscale_shutdown_with_ops(ops);
        UP.lock().init_tried = true;
        return;
    }

    let psz = VkDescriptorPoolSize {
        type_: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
        descriptorCount: 8,
    };
    let dpci = VkDescriptorPoolCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
        pNext: null(),
        flags: 0,
        maxSets: 8,
        poolSizeCount: 1,
        pPoolSizes: &psz,
    };
    let mut desc_pool = VK_NULL_HANDLE;
    if (ops.create_desc_pool)(dev, &dpci, null(), &mut desc_pool) != VK_SUCCESS {
        (ops.destroy_sampler)(dev, sampler, null());
        return;
    }

    let bnd = VkDescriptorSetLayoutBinding {
        binding: 0,
        descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
        descriptorCount: 1,
        stageFlags: VK_SHADER_STAGE_FRAGMENT_BIT,
        pImmutableSamplers: null(),
    };
    let dslci = VkDescriptorSetLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        bindingCount: 1,
        pBindings: &bnd,
    };
    let mut ds_layout = VK_NULL_HANDLE;
    if (ops.create_dsl)(dev, &dslci, null(), &mut ds_layout) != VK_SUCCESS {
        (ops.destroy_desc_pool)(dev, desc_pool, null());
        (ops.destroy_sampler)(dev, sampler, null());
        return;
    }

    let pcr = VkPushConstantRange {
        stageFlags: VK_SHADER_STAGE_FRAGMENT_BIT,
        offset: 0,
        size: 32,
    };
    let plci = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        setLayoutCount: 1,
        pSetLayouts: &ds_layout,
        pushConstantRangeCount: 1,
        pPushConstantRanges: &pcr,
    };
    let mut pipe_layout = VK_NULL_HANDLE;
    if (ops.create_pipe_layout)(dev, &plci, null(), &mut pipe_layout) != VK_SUCCESS {
        (ops.destroy_dsl)(dev, ds_layout, null());
        (ops.destroy_desc_pool)(dev, desc_pool, null());
        (ops.destroy_sampler)(dev, sampler, null());
        return;
    }

    let dsls = [ds_layout, ds_layout, ds_layout];
    let mut sets = [VK_NULL_HANDLE; 3];
    let dsai = VkDescriptorSetAllocateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        pNext: null(),
        descriptorPool: desc_pool,
        descriptorSetCount: 3,
        pSetLayouts: dsls.as_ptr(),
    };
    if (ops.alloc_desc_sets)(dev, &dsai, sets.as_mut_ptr()) != VK_SUCCESS {
        (ops.destroy_pipe_layout)(dev, pipe_layout, null());
        (ops.destroy_dsl)(dev, ds_layout, null());
        (ops.destroy_desc_pool)(dev, desc_pool, null());
        (ops.destroy_sampler)(dev, sampler, null());
        return;
    }

    let rp_swap = create_up_rp(
        ops,
        dev,
        sw_fmt,
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        false,
    );
    if rp_swap == VK_NULL_HANDLE {
        (ops.destroy_pipe_layout)(dev, pipe_layout, null());
        (ops.destroy_dsl)(dev, ds_layout, null());
        (ops.destroy_desc_pool)(dev, desc_pool, null());
        (ops.destroy_sampler)(dev, sampler, null());
        return;
    }

    {
        let mut st = UP.lock();
        st.sampler = sampler;
        st.desc_pool = desc_pool;
        st.ds_layout = ds_layout;
        st.pipe_layout = pipe_layout;
        st.ds_src = [sets[0], sets[1]];
        st.ds_inter = sets[2];
        st.rp_swap = rp_swap;
    }

    let mut inter_ok = false;
    let mut rp_inter = VK_NULL_HANDLE;
    let mut inter_img = VK_NULL_HANDLE;
    let mut inter_mem = VK_NULL_HANDLE;
    let mut inter_view = VK_NULL_HANDLE;
    let mut inter_fb = VK_NULL_HANDLE;

    if fp16 {
        rp_inter = create_up_rp(
            ops,
            dev,
            VK_FORMAT_R8G8B8A8_UNORM,
            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            true,
        );
        if rp_inter != VK_NULL_HANDLE {
            let ici = VkImageCreateInfo {
                sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
                pNext: null(),
                flags: 0,
                imageType: VK_IMAGE_TYPE_2D,
                format: VK_FORMAT_R8G8B8A8_UNORM,
                extent: VkExtent3D {
                    width: sw_w,
                    height: sw_h,
                    depth: 1,
                },
                mipLevels: 1,
                arrayLayers: 1,
                samples: VK_SAMPLE_COUNT_1_BIT,
                tiling: VK_IMAGE_TILING_OPTIMAL,
                usage: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT,
                sharingMode: VK_SHARING_MODE_EXCLUSIVE,
                queueFamilyIndexCount: 0,
                pQueueFamilyIndices: null(),
                initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
            };
            if (ops.create_image)(dev, &ici, null(), &mut inter_img) == VK_SUCCESS {
                let mut req = VkMemoryRequirements::default();
                (ops.get_image_mem_req)(dev, inter_img, &mut req);
                let mt = find_mem_type_from_props(
                    &mem_props,
                    req.memoryTypeBits,
                    VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
                );
                if mt >= 0 {
                    let mai = VkMemoryAllocateInfo {
                        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                        pNext: null(),
                        allocationSize: req.size,
                        memoryTypeIndex: mt as u32,
                    };
                    if (ops.alloc_mem)(dev, &mai, null(), &mut inter_mem) == VK_SUCCESS
                        && (ops.bind_image_mem)(dev, inter_img, inter_mem, 0) == VK_SUCCESS
                    {
                        let ivci = VkImageViewCreateInfo {
                            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
                            pNext: null(),
                            flags: 0,
                            image: inter_img,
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
                        if (ops.create_image_view)(dev, &ivci, null(), &mut inter_view)
                            == VK_SUCCESS
                        {
                            let fbci = VkFramebufferCreateInfo {
                                sType: VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
                                pNext: null(),
                                flags: 0,
                                renderPass: rp_inter,
                                attachmentCount: 1,
                                pAttachments: &inter_view,
                                width: sw_w,
                                height: sw_h,
                                layers: 1,
                            };
                            if (ops.create_fb)(dev, &fbci, null(), &mut inter_fb) == VK_SUCCESS {
                                let dii = VkDescriptorImageInfo {
                                    sampler,
                                    imageView: inter_view,
                                    imageLayout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
                                };
                                let wds = VkWriteDescriptorSet {
                                    sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                                    dstSet: sets[2],
                                    dstBinding: 0,
                                    descriptorCount: 1,
                                    descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
                                    pImageInfo: &dii,
                                    ..Default::default()
                                };
                                (ops.update_desc_sets)(dev, 1, &wds, 0, null());
                                inter_ok = true;
                            }
                        }
                    }
                }
            }
        }
        if !inter_ok {
            destroy_upscale_inter_handles(
                ops,
                dev,
                &mut inter_fb,
                &mut inter_view,
                &mut inter_img,
                &mut inter_mem,
                &mut rp_inter,
            );
        }
    }

    let mut swap_views = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
    let mut swap_fbs = [VK_NULL_HANDLE; OVK_MAX_SW_IMAGES];
    let mut pipe_easu = VK_NULL_HANDLE;
    let mut pipe_rcas = VK_NULL_HANDLE;
    let mut pipe_sharp = VK_NULL_HANDLE;

    for i in 0..(sw_cnt as usize).min(OVK_MAX_SW_IMAGES) {
        let ivci = VkImageViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            pNext: null(),
            flags: 0,
            image: sw_imgs[i],
            viewType: VK_IMAGE_VIEW_TYPE_2D,
            format: sw_fmt,
            components: VkComponentMapping::default(),
            subresourceRange: VkImageSubresourceRange {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                baseMipLevel: 0,
                levelCount: 1,
                baseArrayLayer: 0,
                layerCount: 1,
            },
        };
        if (ops.create_image_view)(dev, &ivci, null(), &mut swap_views[i]) != VK_SUCCESS {
            cleanup_partial_and_shutdown(
                ops,
                dev,
                &mut inter_fb,
                &mut inter_view,
                &mut inter_img,
                &mut inter_mem,
                &mut rp_inter,
                &mut swap_views,
                &mut swap_fbs,
                &mut pipe_easu,
                &mut pipe_rcas,
                &mut pipe_sharp,
            );
            return;
        }
        let fbci = VkFramebufferCreateInfo {
            sType: VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
            pNext: null(),
            flags: 0,
            renderPass: rp_swap,
            attachmentCount: 1,
            pAttachments: &swap_views[i],
            width: sw_w,
            height: sw_h,
            layers: 1,
        };
        if (ops.create_fb)(dev, &fbci, null(), &mut swap_fbs[i]) != VK_SUCCESS {
            cleanup_partial_and_shutdown(
                ops,
                dev,
                &mut inter_fb,
                &mut inter_view,
                &mut inter_img,
                &mut inter_mem,
                &mut rp_inter,
                &mut swap_views,
                &mut swap_fbs,
                &mut pipe_easu,
                &mut pipe_rcas,
                &mut pipe_sharp,
            );
            return;
        }
    }

    let vs = create_spv_mod(ops, dev, k_ovk_upscale_vs_spv);
    let fs_s = create_spv_mod(ops, dev, k_ovk_pixel_sharp_spv);
    pipe_sharp = if vs != VK_NULL_HANDLE && fs_s != VK_NULL_HANDLE {
        create_up_pipe(ops, dev, pcache, pipe_layout, vs, fs_s, rp_swap, sw_w, sw_h)
    } else {
        VK_NULL_HANDLE
    };
    if inter_ok && vs != VK_NULL_HANDLE {
        let fs_e = create_spv_mod(ops, dev, k_ovk_fsr1_easu_spv);
        let fs_r = create_spv_mod(ops, dev, k_ovk_fsr1_rcas_spv);
        if fs_e != VK_NULL_HANDLE && fs_r != VK_NULL_HANDLE {
            pipe_easu = create_up_pipe(
                ops,
                dev,
                pcache,
                pipe_layout,
                vs,
                fs_e,
                rp_inter,
                sw_w,
                sw_h,
            );
            pipe_rcas =
                create_up_pipe(ops, dev, pcache, pipe_layout, vs, fs_r, rp_swap, sw_w, sw_h);
        }
        if fs_r != VK_NULL_HANDLE {
            (ops.destroy_shader_mod)(dev, fs_r, null());
        }
        if fs_e != VK_NULL_HANDLE {
            (ops.destroy_shader_mod)(dev, fs_e, null());
        }
    }
    if fs_s != VK_NULL_HANDLE {
        (ops.destroy_shader_mod)(dev, fs_s, null());
    }
    if vs != VK_NULL_HANDLE {
        (ops.destroy_shader_mod)(dev, vs, null());
    }

    if pipe_sharp == VK_NULL_HANDLE {
        cleanup_partial_and_shutdown(
            ops,
            dev,
            &mut inter_fb,
            &mut inter_view,
            &mut inter_img,
            &mut inter_mem,
            &mut rp_inter,
            &mut swap_views,
            &mut swap_fbs,
            &mut pipe_easu,
            &mut pipe_rcas,
            &mut pipe_sharp,
        );
        return;
    }

    let fsr_ready = pipe_easu != VK_NULL_HANDLE && pipe_rcas != VK_NULL_HANDLE;
    if !fsr_ready {
        if pipe_easu != VK_NULL_HANDLE {
            (ops.destroy_pipe)(dev, pipe_easu, null());
            pipe_easu = VK_NULL_HANDLE;
        }
        if pipe_rcas != VK_NULL_HANDLE {
            (ops.destroy_pipe)(dev, pipe_rcas, null());
            pipe_rcas = VK_NULL_HANDLE;
        }
        destroy_upscale_inter_handles(
            ops,
            dev,
            &mut inter_fb,
            &mut inter_view,
            &mut inter_img,
            &mut inter_mem,
            &mut rp_inter,
        );
    }
    {
        let mut st = UP.lock();
        st.rp_inter = rp_inter;
        st.inter_img = inter_img;
        st.inter_mem = inter_mem;
        st.inter_view = inter_view;
        st.inter_fb = inter_fb;
        st.swap_views = swap_views;
        st.swap_fbs = swap_fbs;
        st.pipe_easu = pipe_easu;
        st.pipe_rcas = pipe_rcas;
        st.pipe_sharp = pipe_sharp;
        st.fsr_ready = fsr_ready;
        st.ready = true;
    }

    (ops.tensor_init)(rp_swap, sampler);
    log_rust_locked(format_args!(
        "[ouncevk] upscaler ready (fsr={} tensor={} {}x{})",
        fsr_ready as u8,
        tensor_ready() as u8,
        sw_w,
        sw_h
    ));
}

pub(crate) unsafe fn upscale_init_locked() {
    upscale_init_with_ops(&UpscaleVkOps::live());
}

pub fn select_mode_for_frame(crop_w: i32, crop_h: i32) -> UpscaleMode {
    let (cfg, sw_w, sw_h) = {
        let vk = OVK_VK.lock();
        (vk.cfg, vk.sw_w, vk.sw_h)
    };
    let (up_ready, fsr_ready) = {
        let st = UP.lock();
        (st.ready, st.fsr_ready)
    };
    let _ = pass_select_upscaler;
    upscale_select_mode(
        &cfg,
        up_ready,
        fsr_ready,
        tensor_ready(),
        crop_w,
        crop_h,
        sw_w,
        sw_h,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn upscale_record_locked(
    cmd: VkCommandBuffer,
    pres_slot: usize,
    swap_idx: usize,
    src_view: VkImageView,
    phys_w: i32,
    phys_h: i32,
    cx: i32,
    cy: i32,
    cw: i32,
    ch: i32,
    mode: UpscaleMode,
) -> bool {
    let (dev, cfg, sw_w, sw_h, sw_cnt) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.cfg, vk.sw_w, vk.sw_h, vk.sw_img_cnt as usize)
    };
    if swap_idx >= sw_cnt || swap_idx >= OVK_MAX_SW_IMAGES || src_view == VK_NULL_HANDLE {
        return false;
    }
    let (
        ready,
        fsr_ready,
        sampler,
        pipe_layout,
        ds_src,
        ds_inter,
        rp_inter,
        inter_fb,
        rp_swap,
        swap_fb,
        pipe_easu,
        pipe_rcas,
        pipe_sharp,
    ) = {
        let st = UP.lock();
        (
            st.ready,
            st.fsr_ready,
            st.sampler,
            st.pipe_layout,
            st.ds_src[pres_slot % OVK_FIF],
            st.ds_inter,
            st.rp_inter,
            st.inter_fb,
            st.rp_swap,
            st.swap_fbs[swap_idx],
            st.pipe_easu,
            st.pipe_rcas,
            st.pipe_sharp,
        )
    };
    if !ready || swap_fb == VK_NULL_HANDLE {
        return false;
    }

    match mode {
        UpscaleMode::Off => return false,
        UpscaleMode::Tensor3D | UpscaleMode::Tensor2D => {
            return tensor_record_locked(
                cmd,
                pres_slot,
                rp_swap,
                swap_fb,
                src_view,
                phys_w,
                phys_h,
                cx,
                cy,
                cw,
                ch,
                mode == UpscaleMode::Tensor2D,
            );
        }
        UpscaleMode::Fsr1 if !fsr_ready => return false,
        _ => {}
    }

    let dii = VkDescriptorImageInfo {
        sampler,
        imageView: src_view,
        imageLayout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    };
    let wds = VkWriteDescriptorSet {
        sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
        dstSet: ds_src,
        dstBinding: 0,
        descriptorCount: 1,
        descriptorType: VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
        pImageInfo: &dii,
        ..Default::default()
    };
    vkUpdateDescriptorSets(dev, 1, &wds, 0, null());

    let mut pc = [
        cx as f32,
        cy as f32,
        cw as f32,
        ch as f32,
        phys_w as f32,
        phys_h as f32,
        0.0f32,
        0.0f32,
    ];

    if mode == UpscaleMode::Fsr1 {
        pc[6] = 1.0 / (phys_w.max(1) as f32);
        pc[7] = 1.0 / (phys_h.max(1) as f32);
        let rpbi1 = VkRenderPassBeginInfo {
            sType: VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
            pNext: null(),
            renderPass: rp_inter,
            framebuffer: inter_fb,
            renderArea: VkRect2D {
                offset: VkOffset2D { x: 0, y: 0 },
                extent: VkExtent2D {
                    width: sw_w,
                    height: sw_h,
                },
            },
            clearValueCount: 0,
            pClearValues: null(),
        };
        vkCmdBeginRenderPass(cmd, &rpbi1, VK_SUBPASS_CONTENTS_INLINE);
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe_easu);
        vkCmdBindDescriptorSets(
            cmd,
            VK_PIPELINE_BIND_POINT_GRAPHICS,
            pipe_layout,
            0,
            1,
            &ds_src,
            0,
            null(),
        );
        vkCmdPushConstants(
            cmd,
            pipe_layout,
            VK_SHADER_STAGE_FRAGMENT_BIT,
            0,
            32,
            pc.as_ptr() as *const c_void,
        );
        vkCmdDraw(cmd, 3, 1, 0, 0);
        vkCmdEndRenderPass(cmd);

        let rcas_att = rcas_attenuation(&cfg);
        let rcas_pc = [rcas_att, sw_w as f32, sw_h as f32, 0.0, 0.0, 0.0, 0.0, 0.0];
        let rpbi2 = VkRenderPassBeginInfo {
            sType: VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
            pNext: null(),
            renderPass: rp_swap,
            framebuffer: swap_fb,
            renderArea: VkRect2D {
                offset: VkOffset2D { x: 0, y: 0 },
                extent: VkExtent2D {
                    width: sw_w,
                    height: sw_h,
                },
            },
            clearValueCount: 0,
            pClearValues: null(),
        };
        vkCmdBeginRenderPass(cmd, &rpbi2, VK_SUBPASS_CONTENTS_INLINE);
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe_rcas);
        vkCmdBindDescriptorSets(
            cmd,
            VK_PIPELINE_BIND_POINT_GRAPHICS,
            pipe_layout,
            0,
            1,
            &ds_inter,
            0,
            null(),
        );
        vkCmdPushConstants(
            cmd,
            pipe_layout,
            VK_SHADER_STAGE_FRAGMENT_BIT,
            0,
            32,
            rcas_pc.as_ptr() as *const c_void,
        );
        vkCmdDraw(cmd, 3, 1, 0, 0);
        vkCmdEndRenderPass(cmd);
        return true;
    }

    pc[6] = sw_w as f32;
    pc[7] = sw_h as f32;
    let rpbi = VkRenderPassBeginInfo {
        sType: VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        pNext: null(),
        renderPass: rp_swap,
        framebuffer: swap_fb,
        renderArea: VkRect2D {
            offset: VkOffset2D { x: 0, y: 0 },
            extent: VkExtent2D {
                width: sw_w,
                height: sw_h,
            },
        },
        clearValueCount: 0,
        pClearValues: null(),
    };
    vkCmdBeginRenderPass(cmd, &rpbi, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe_sharp);
    vkCmdBindDescriptorSets(
        cmd,
        VK_PIPELINE_BIND_POINT_GRAPHICS,
        pipe_layout,
        0,
        1,
        &ds_src,
        0,
        null(),
    );
    vkCmdPushConstants(
        cmd,
        pipe_layout,
        VK_SHADER_STAGE_FRAGMENT_BIT,
        0,
        32,
        pc.as_ptr() as *const c_void,
    );
    vkCmdDraw(cmd, 3, 1, 0, 0);
    vkCmdEndRenderPass(cmd);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vk_ffi::{VkPhysicalDeviceMemoryProperties, VK_ERROR_INITIALIZATION_FAILED};
    use core::cell::RefCell;
    use core::ptr::null_mut;

    #[derive(Default)]
    struct MockTracker {
        next_h: u64,
        live: alloc::collections::BTreeSet<u64>,
        fail_inter_fb: bool,
        fail_swap_view_idx: Option<usize>,
        view_calls: usize,
        fb_calls: usize,
        pipe_calls: usize,
        fail_sharp_pipe: bool,
    }

    std::thread_local! {
        static MOCK: RefCell<MockTracker> = RefCell::new(MockTracker::default());
    }

    fn alloc_h(kind: u64) -> u64 {
        MOCK.with(|m| {
            let mut m = m.borrow_mut();
            m.next_h += 1;
            let h = (kind << 48) | m.next_h;
            assert!(m.live.insert(h));
            h
        })
    }

    fn free_h(h: u64) {
        if h != VK_NULL_HANDLE {
            MOCK.with(|m| {
                assert!(
                    m.borrow_mut().live.remove(&h),
                    "double free or unknown handle {:#x}",
                    h
                );
            });
        }
    }

    unsafe fn m_cs(
        _: VkDevice,
        _: *const VkSamplerCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkSampler,
    ) -> VkResult {
        *o = alloc_h(1);
        VK_SUCCESS
    }
    unsafe fn m_ds(_: VkDevice, h: VkSampler, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_cdp(
        _: VkDevice,
        _: *const VkDescriptorPoolCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkDescriptorPool,
    ) -> VkResult {
        *o = alloc_h(2);
        VK_SUCCESS
    }
    unsafe fn m_ddp(_: VkDevice, h: VkDescriptorPool, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_cdsl(
        _: VkDevice,
        _: *const VkDescriptorSetLayoutCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkDescriptorSetLayout,
    ) -> VkResult {
        *o = alloc_h(3);
        VK_SUCCESS
    }
    unsafe fn m_ddsl(_: VkDevice, h: VkDescriptorSetLayout, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_cpl(
        _: VkDevice,
        _: *const VkPipelineLayoutCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkPipelineLayout,
    ) -> VkResult {
        *o = alloc_h(4);
        VK_SUCCESS
    }
    unsafe fn m_dpl(_: VkDevice, h: VkPipelineLayout, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_ads(
        _: VkDevice,
        c: *const VkDescriptorSetAllocateInfo,
        o: *mut VkDescriptorSet,
    ) -> VkResult {
        for i in 0..(*c).descriptorSetCount as usize {
            *o.add(i) = 0x5000 + i as u64;
        }
        VK_SUCCESS
    }
    unsafe fn m_crp(
        _: VkDevice,
        _: *const VkRenderPassCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkRenderPass,
    ) -> VkResult {
        *o = alloc_h(5);
        VK_SUCCESS
    }
    unsafe fn m_drp(_: VkDevice, h: VkRenderPass, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_ci(
        _: VkDevice,
        _: *const VkImageCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkImage,
    ) -> VkResult {
        *o = alloc_h(6);
        VK_SUCCESS
    }
    unsafe fn m_di(_: VkDevice, h: VkImage, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_gimr(_: VkDevice, _: VkImage, r: *mut VkMemoryRequirements) {
        (*r).size = 4096;
        (*r).memoryTypeBits = 1;
    }
    unsafe fn m_am(
        _: VkDevice,
        _: *const VkMemoryAllocateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkDeviceMemory,
    ) -> VkResult {
        *o = alloc_h(7);
        VK_SUCCESS
    }
    unsafe fn m_fm(_: VkDevice, h: VkDeviceMemory, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_bim(_: VkDevice, _: VkImage, _: VkDeviceMemory, _: VkDeviceSize) -> VkResult {
        VK_SUCCESS
    }
    unsafe fn m_civ(
        _: VkDevice,
        _: *const VkImageViewCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkImageView,
    ) -> VkResult {
        let fail = MOCK.with(|m| {
            let mut m = m.borrow_mut();
            let idx = m.view_calls;
            m.view_calls += 1;
            m.fail_swap_view_idx == Some(idx)
        });
        if fail {
            VK_ERROR_INITIALIZATION_FAILED
        } else {
            *o = alloc_h(8);
            VK_SUCCESS
        }
    }
    unsafe fn m_div(_: VkDevice, h: VkImageView, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_cfb(
        _: VkDevice,
        _: *const VkFramebufferCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkFramebuffer,
    ) -> VkResult {
        let fail = MOCK.with(|m| {
            let mut m = m.borrow_mut();
            let call = m.fb_calls;
            m.fb_calls += 1;
            m.fail_inter_fb && call == 0
        });
        if fail {
            VK_ERROR_INITIALIZATION_FAILED
        } else {
            *o = alloc_h(9);
            VK_SUCCESS
        }
    }
    unsafe fn m_dfb(_: VkDevice, h: VkFramebuffer, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_uds(_: VkDevice, _: u32, _: *const VkWriteDescriptorSet, _: u32, _: *const c_void) {
    }
    unsafe fn m_csm(
        _: VkDevice,
        _: *const VkShaderModuleCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkShaderModule,
    ) -> VkResult {
        *o = alloc_h(10);
        VK_SUCCESS
    }
    unsafe fn m_dsm(_: VkDevice, h: VkShaderModule, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_cgp(
        _: VkDevice,
        _: VkPipelineCache,
        _: u32,
        _: *const VkGraphicsPipelineCreateInfo,
        _: *const VkAllocationCallbacks,
        o: *mut VkPipeline,
    ) -> VkResult {
        let fail = MOCK.with(|m| {
            let mut m = m.borrow_mut();
            let call = m.pipe_calls;
            m.pipe_calls += 1;
            m.fail_sharp_pipe && call == 0
        });
        if fail {
            VK_ERROR_INITIALIZATION_FAILED
        } else {
            *o = alloc_h(11);
            VK_SUCCESS
        }
    }
    unsafe fn m_dp(_: VkDevice, h: VkPipeline, _: *const VkAllocationCallbacks) {
        free_h(h);
    }
    unsafe fn m_ti(_: VkRenderPass, _: VkSampler) {}
    unsafe fn m_ts() {}

    fn mock_ops() -> UpscaleVkOps {
        UpscaleVkOps {
            create_sampler: m_cs,
            destroy_sampler: m_ds,
            create_desc_pool: m_cdp,
            destroy_desc_pool: m_ddp,
            create_dsl: m_cdsl,
            destroy_dsl: m_ddsl,
            create_pipe_layout: m_cpl,
            destroy_pipe_layout: m_dpl,
            alloc_desc_sets: m_ads,
            create_rp: m_crp,
            destroy_rp: m_drp,
            create_image: m_ci,
            destroy_image: m_di,
            get_image_mem_req: m_gimr,
            alloc_mem: m_am,
            free_mem: m_fm,
            bind_image_mem: m_bim,
            create_image_view: m_civ,
            destroy_image_view: m_div,
            create_fb: m_cfb,
            destroy_fb: m_dfb,
            update_desc_sets: m_uds,
            create_shader_mod: m_csm,
            destroy_shader_mod: m_dsm,
            create_gfx_pipes: m_cgp,
            destroy_pipe: m_dp,
            tensor_init: m_ti,
            tensor_shutdown: m_ts,
        }
    }

    unsafe fn setup_ovk_for_upscale_test() {
        let mut mp = VkPhysicalDeviceMemoryProperties::default();
        mp.memoryTypeCount = 1;
        mp.memoryTypes[0].propertyFlags = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
        let mut vk = OVK_VK.lock();
        vk.dev = 0x1000usize as VkDevice;
        vk.fp16_enabled = true;
        vk.sw_w = 1920;
        vk.sw_h = 1080;
        vk.sw_fmt = VK_FORMAT_R8G8B8A8_UNORM;
        vk.sw_img_cnt = 2;
        vk.sw_imgs = [0; OVK_MAX_SW_IMAGES];
        vk.sw_imgs[0] = 0x9001;
        vk.sw_imgs[1] = 0x9002;
        vk.mem_props = mp;
    }

    fn assert_up_clean(expected_init_tried: bool) {
        let st = UP.lock();
        assert_eq!(st.init_tried, expected_init_tried);
        assert!(!st.ready);
        assert!(!st.fsr_ready);
        assert_eq!(st.rp_inter, VK_NULL_HANDLE);
        assert_eq!(st.inter_img, VK_NULL_HANDLE);
        assert_eq!(st.inter_mem, VK_NULL_HANDLE);
        assert_eq!(st.inter_view, VK_NULL_HANDLE);
        assert_eq!(st.inter_fb, VK_NULL_HANDLE);
        assert_eq!(st.pipe_easu, VK_NULL_HANDLE);
        assert_eq!(st.pipe_rcas, VK_NULL_HANDLE);
        assert_eq!(st.pipe_sharp, VK_NULL_HANDLE);
    }

    #[test]
    fn upscale_init_partial_failures_never_leak_handles_or_leave_partial_up_state() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ops = mock_ops();
        unsafe {
            setup_ovk_for_upscale_test();

            // Case 1: inter_fb fails (line 608), then swap_views[1] fails (line 652) -> zero leaks!
            *UP.lock() = UpscaleState::empty();
            MOCK.with(|m| {
                let mut m = m.borrow_mut();
                *m = MockTracker::default();
                m.fail_inter_fb = true;
                m.fail_swap_view_idx = Some(2); // 0=inter_view, 1=swap_views[0], 2=swap_views[1]
            });
            upscale_init_with_ops(&ops);
            assert!(
                MOCK.with(|m| m.borrow().live.is_empty()),
                "leaked handles on inter_fb+swap_view failure"
            );
            assert_up_clean(true);

            // Case 2: inter_fb + swap_views/fbs + pipe_easu + pipe_rcas succeed, pipe_sharp fails -> zero leaks!
            *UP.lock() = UpscaleState::empty();
            MOCK.with(|m| {
                let mut m = m.borrow_mut();
                *m = MockTracker::default();
                m.fail_sharp_pipe = true;
            });
            upscale_init_with_ops(&ops);
            assert!(
                MOCK.with(|m| m.borrow().live.is_empty()),
                "leaked handles on pipe_sharp failure"
            );
            assert_up_clean(true);

            // Case 3: inter_fb fails (line 608) while PixelSharp succeeds -> inter_* destroyed immediately, UP ready!
            *UP.lock() = UpscaleState::empty();
            MOCK.with(|m| {
                let mut m = m.borrow_mut();
                *m = MockTracker::default();
                m.fail_inter_fb = true;
            });
            upscale_init_with_ops(&ops);
            {
                let st = UP.lock();
                assert!(st.ready);
                assert!(!st.fsr_ready);
                assert_eq!(st.rp_inter, VK_NULL_HANDLE);
                assert_eq!(st.inter_img, VK_NULL_HANDLE);
                assert_eq!(st.inter_mem, VK_NULL_HANDLE);
                assert_eq!(st.inter_view, VK_NULL_HANDLE);
                assert_eq!(st.inter_fb, VK_NULL_HANDLE);
            }
            upscale_shutdown_with_ops(&ops);
            assert!(
                MOCK.with(|m| m.borrow().live.is_empty()),
                "leaked handles after shutdown"
            );
            assert_up_clean(false);

            // Case 4: Live upscale_init_locked + shutdown with host_vk_stubs cleanly resets UP.
            upscale_init_locked();
            assert_up_clean(true);
            upscale_shutdown_locked();
            OVK_VK.lock().dev = null_mut();
        }
    }
}
