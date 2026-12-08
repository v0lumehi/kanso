//! The near clip probe on the device: see [`kanso_vk::clip_probe`].
//!
//! [`run_locked`] draws the triangle of the probe one time, when the Vulkan resources of the loader are
//! ready, and writes one line to the log for each case:
//!
//! ```text
//! [ouncevk] near clip probe: D32F geometry shader=0: in front of the near plane written=0/120 in range written=136/136 min=0 max=0.9375 -> cut
//! ```
//!
//! The cases are the depth formats of 32-bit float and of 16 bits, each without and with a geometry shader.
//! A case that the driver does not cut at the near plane ends in `-> NOT cut`.

use alloc::vec::Vec;
use core::ptr::null;

use kanso_vk::clip_probe::{judge, CLEAR_DEPTH, SIZE};
use kanso_vk::shaders::{k_ovk_clip_probe_gs_spv, k_ovk_clip_probe_vs_spv};

use crate::ovk_nvn::OVK_VK;
use crate::ovk_vk::core::{
    begin_work_cmd_locked, ensure_cap_buffer_locked, submit_work_cmd_sync_locked,
};
use crate::ovk_vk::mem::find_mem_type;
use crate::shims::core::log_rust_locked;
use crate::vk_ffi::*;

/// The Vulkan objects of one case. Each handle is `VK_NULL_HANDLE` until it is made.
struct Case {
    dev: VkDevice,
    img: VkImage,
    mem: VkDeviceMemory,
    view: VkImageView,
    rp: VkRenderPass,
    fb: VkFramebuffer,
    layout: VkPipelineLayout,
    pipe: VkPipeline,
}

impl Case {
    unsafe fn destroy(&self) {
        if self.pipe != VK_NULL_HANDLE {
            vkDestroyPipeline(self.dev, self.pipe, null());
        }
        if self.layout != VK_NULL_HANDLE {
            vkDestroyPipelineLayout(self.dev, self.layout, null());
        }
        if self.fb != VK_NULL_HANDLE {
            vkDestroyFramebuffer(self.dev, self.fb, null());
        }
        if self.rp != VK_NULL_HANDLE {
            vkDestroyRenderPass(self.dev, self.rp, null());
        }
        if self.view != VK_NULL_HANDLE {
            vkDestroyImageView(self.dev, self.view, null());
        }
        if self.img != VK_NULL_HANDLE {
            vkDestroyImage(self.dev, self.img, null());
        }
        if self.mem != VK_NULL_HANDLE {
            vkFreeMemory(self.dev, self.mem, null());
        }
    }
}

unsafe fn shader_module(dev: VkDevice, words: &[u32]) -> VkShaderModule {
    let ci = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        codeSize: core::mem::size_of_val(words),
        pCode: words.as_ptr(),
    };
    let mut module = VK_NULL_HANDLE;
    if vkCreateShaderModule(dev, &ci, null(), &mut module) != VK_SUCCESS {
        return VK_NULL_HANDLE;
    }
    module
}

/// Makes the target, the render pass and the pipeline of one case. `None` (with the name of the step that
/// failed) when the driver refuses one of them.
unsafe fn make_case(
    c: &mut Case,
    format: VkFormat,
    vs: VkShaderModule,
    gs: VkShaderModule,
) -> Result<(), &'static str> {
    let dev = c.dev;
    let ici = VkImageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        imageType: VK_IMAGE_TYPE_2D,
        format,
        extent: VkExtent3D {
            width: SIZE,
            height: SIZE,
            depth: 1,
        },
        mipLevels: 1,
        arrayLayers: 1,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage: VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        sharingMode: VK_SHARING_MODE_EXCLUSIVE,
        queueFamilyIndexCount: 0,
        pQueueFamilyIndices: null(),
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
    };
    if vkCreateImage(dev, &ici, null(), &mut c.img) != VK_SUCCESS {
        return Err("image");
    }
    let mut req = VkMemoryRequirements::default();
    vkGetImageMemoryRequirements(dev, c.img, &mut req);
    let mt = find_mem_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if mt < 0 {
        return Err("memory type");
    }
    let mai = VkMemoryAllocateInfo {
        sType: VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        pNext: null(),
        allocationSize: req.size,
        memoryTypeIndex: mt as u32,
    };
    if vkAllocateMemory(dev, &mai, null(), &mut c.mem) != VK_SUCCESS
        || vkBindImageMemory(dev, c.img, c.mem, 0) != VK_SUCCESS
    {
        return Err("memory");
    }
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: null(),
        flags: 0,
        image: c.img,
        viewType: VK_IMAGE_VIEW_TYPE_2D,
        format,
        components: VkComponentMapping::default(),
        subresourceRange: VkImageSubresourceRange {
            aspectMask: VK_IMAGE_ASPECT_DEPTH_BIT,
            baseMipLevel: 0,
            levelCount: 1,
            baseArrayLayer: 0,
            layerCount: 1,
        },
    };
    if vkCreateImageView(dev, &ivci, null(), &mut c.view) != VK_SUCCESS {
        return Err("image view");
    }

    // The pass clears the target and leaves it ready for the copy to the buffer.
    let att = VkAttachmentDescription {
        flags: 0,
        format,
        samples: VK_SAMPLE_COUNT_1_BIT,
        loadOp: VK_ATTACHMENT_LOAD_OP_CLEAR,
        storeOp: VK_ATTACHMENT_STORE_OP_STORE,
        stencilLoadOp: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
        stencilStoreOp: VK_ATTACHMENT_STORE_OP_DONT_CARE,
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
        finalLayout: VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    };
    let depth_ref = VkAttachmentReference {
        attachment: 0,
        layout: VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    };
    let sub = VkSubpassDescription {
        flags: 0,
        pipelineBindPoint: VK_PIPELINE_BIND_POINT_GRAPHICS,
        inputAttachmentCount: 0,
        pInputAttachments: null(),
        colorAttachmentCount: 0,
        pColorAttachments: null(),
        pResolveAttachments: null(),
        pDepthStencilAttachment: &depth_ref,
        preserveAttachmentCount: 0,
        pPreserveAttachments: null(),
    };
    let rpci = VkRenderPassCreateInfo {
        sType: VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        pNext: null(),
        flags: 0,
        attachmentCount: 1,
        pAttachments: &att,
        subpassCount: 1,
        pSubpasses: &sub,
        dependencyCount: 0,
        pDependencies: null(),
    };
    if vkCreateRenderPass(dev, &rpci, null(), &mut c.rp) != VK_SUCCESS {
        return Err("render pass");
    }
    let fbci = VkFramebufferCreateInfo {
        sType: VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
        pNext: null(),
        flags: 0,
        renderPass: c.rp,
        attachmentCount: 1,
        pAttachments: &c.view,
        width: SIZE,
        height: SIZE,
        layers: 1,
    };
    if vkCreateFramebuffer(dev, &fbci, null(), &mut c.fb) != VK_SUCCESS {
        return Err("framebuffer");
    }

    let plci = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        setLayoutCount: 0,
        pSetLayouts: null(),
        pushConstantRangeCount: 0,
        pPushConstantRanges: null(),
    };
    if vkCreatePipelineLayout(dev, &plci, null(), &mut c.layout) != VK_SUCCESS {
        return Err("pipeline layout");
    }
    let stage = |stage, module| VkPipelineShaderStageCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        stage,
        module,
        pName: c"main".as_ptr(),
        pSpecializationInfo: null(),
    };
    let stages = [
        stage(VK_SHADER_STAGE_VERTEX_BIT, vs),
        stage(VK_SHADER_STAGE_GEOMETRY_BIT, gs),
    ];
    let vis = VkPipelineVertexInputStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        vertexBindingDescriptionCount: 0,
        pVertexBindingDescriptions: null(),
        vertexAttributeDescriptionCount: 0,
        pVertexAttributeDescriptions: null(),
    };
    let ias = VkPipelineInputAssemblyStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        topology: VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
        primitiveRestartEnable: VK_FALSE,
    };
    // The viewport and the scissor are dynamic, as in the pipelines of a game.
    let vps = VkPipelineViewportStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        viewportCount: 1,
        pViewports: null(),
        scissorCount: 1,
        pScissors: null(),
    };
    // The state of a draw of a game with the depth clamp off.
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
    let dss = VkPipelineDepthStencilStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        depthTestEnable: VK_TRUE,
        depthWriteEnable: VK_TRUE,
        depthCompareOp: VK_COMPARE_OP_ALWAYS,
        depthBoundsTestEnable: VK_FALSE,
        stencilTestEnable: VK_FALSE,
        front: VkStencilOpState::default(),
        back: VkStencilOpState::default(),
        minDepthBounds: 0.0,
        maxDepthBounds: 1.0,
    };
    let dyn_states = [VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR];
    let dys = VkPipelineDynamicStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        dynamicStateCount: dyn_states.len() as u32,
        pDynamicStates: dyn_states.as_ptr(),
    };
    let gpci = VkGraphicsPipelineCreateInfo {
        sType: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        stageCount: if gs == VK_NULL_HANDLE { 1 } else { 2 },
        pStages: stages.as_ptr(),
        pVertexInputState: &vis,
        pInputAssemblyState: &ias,
        pTessellationState: null(),
        pViewportState: &vps,
        pRasterizationState: &rs,
        pMultisampleState: &ms,
        pDepthStencilState: &dss,
        pColorBlendState: null(),
        pDynamicState: &dys,
        layout: c.layout,
        renderPass: c.rp,
        subpass: 0,
        basePipelineHandle: VK_NULL_HANDLE,
        basePipelineIndex: -1,
    };
    if vkCreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &gpci, null(), &mut c.pipe) != VK_SUCCESS {
        return Err("pipeline");
    }
    Ok(())
}

/// Draws the triangle to the target of `c` and copies the target to `buf`. Waits for the GPU.
unsafe fn draw_and_read(c: &Case, buf: VkBuffer) {
    let cmd = begin_work_cmd_locked(0);
    let clear = VkClearValue {
        depthStencil: VkClearDepthStencilValue {
            depth: CLEAR_DEPTH,
            stencil: 0,
        },
    };
    let area = VkRect2D {
        offset: VkOffset2D { x: 0, y: 0 },
        extent: VkExtent2D {
            width: SIZE,
            height: SIZE,
        },
    };
    let rpbi = VkRenderPassBeginInfo {
        sType: VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        pNext: null(),
        renderPass: c.rp,
        framebuffer: c.fb,
        renderArea: area,
        clearValueCount: 1,
        pClearValues: &clear,
    };
    vkCmdBeginRenderPass(cmd, &rpbi, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, c.pipe);
    let vp = VkViewport {
        x: 0.0,
        y: 0.0,
        width: SIZE as f32,
        height: SIZE as f32,
        minDepth: 0.0,
        maxDepth: 1.0,
    };
    vkCmdSetViewport(cmd, 0, 1, &vp);
    vkCmdSetScissor(cmd, 0, 1, &area);
    vkCmdDraw(cmd, 3, 1, 0, 0);
    vkCmdEndRenderPass(cmd);
    let bic = VkBufferImageCopy {
        bufferOffset: 0,
        bufferRowLength: 0,
        bufferImageHeight: 0,
        imageSubresource: VkImageSubresourceLayers {
            aspectMask: VK_IMAGE_ASPECT_DEPTH_BIT,
            mipLevel: 0,
            baseArrayLayer: 0,
            layerCount: 1,
        },
        imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
        imageExtent: VkExtent3D {
            width: SIZE,
            height: SIZE,
            depth: 1,
        },
    };
    vkCmdCopyImageToBuffer(
        cmd,
        c.img,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        buf,
        1,
        &bic,
    );
    submit_work_cmd_sync_locked(0);
}

/// The depths of the target from the bytes that the copy wrote: 32-bit floats, or 16-bit values of 0..1.
unsafe fn read_depths(ptr: *const u8, format: VkFormat) -> Vec<f32> {
    let n = (SIZE * SIZE) as usize;
    if format == VK_FORMAT_D16_UNORM {
        core::slice::from_raw_parts(ptr, n * 2)
            .chunks_exact(2)
            .map(|b| f32::from(u16::from_le_bytes([b[0], b[1]])) / 65535.0)
            .collect()
    } else {
        core::slice::from_raw_parts(ptr, n * 4)
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    }
}

/// Runs the cases of the probe and writes their lines to the log.
///
/// # Safety
/// The caller holds the shim lock; the Vulkan device and work slot 0 are ready, and no work is recorded in
/// slot 0.
pub(crate) unsafe fn run_locked() {
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return;
    }
    let Some((ptr, buf)) = ensure_cap_buffer_locked((SIZE * SIZE * 4) as usize) else {
        log_rust_locked(format_args!("[ouncevk] near clip probe: no buffer"));
        return;
    };
    let vs = shader_module(dev, k_ovk_clip_probe_vs_spv);
    let gs = shader_module(dev, k_ovk_clip_probe_gs_spv);
    let formats = [(VK_FORMAT_D32_SFLOAT, "D32F"), (VK_FORMAT_D16_UNORM, "D16")];
    for (format, name) in formats {
        for with_gs in [false, true] {
            let mut c = Case {
                dev,
                img: VK_NULL_HANDLE,
                mem: VK_NULL_HANDLE,
                view: VK_NULL_HANDLE,
                rp: VK_NULL_HANDLE,
                fb: VK_NULL_HANDLE,
                layout: VK_NULL_HANDLE,
                pipe: VK_NULL_HANDLE,
            };
            let made = if vs == VK_NULL_HANDLE || (with_gs && gs == VK_NULL_HANDLE) {
                Err("shader")
            } else {
                make_case(
                    &mut c,
                    format,
                    vs,
                    if with_gs { gs } else { VK_NULL_HANDLE },
                )
            };
            match made {
                Ok(()) => {
                    core::ptr::write_bytes(ptr, 0, (SIZE * SIZE * 4) as usize);
                    draw_and_read(&c, buf);
                    let depths = read_depths(ptr, format);
                    if let Some(r) = judge(&depths) {
                        log_rust_locked(format_args!(
                            "[ouncevk] near clip probe: {name} geometry shader={}: in front of the near plane written={}/{} in range written={}/{} min={} max={} -> {}",
                            with_gs as u8,
                            r.behind_near_written,
                            r.behind_near,
                            r.in_range_written,
                            r.in_range,
                            r.min,
                            r.max,
                            if r.cut_at_near_plane() { "cut" } else { "NOT cut" }
                        ));
                    }
                }
                Err(step) => log_rust_locked(format_args!(
                    "[ouncevk] near clip probe: {name} geometry shader={}: not run ({step})",
                    with_gs as u8
                )),
            }
            c.destroy();
        }
    }
    if vs != VK_NULL_HANDLE {
        vkDestroyShaderModule(dev, vs, null());
    }
    if gs != VK_NULL_HANDLE {
        vkDestroyShaderModule(dev, gs, null());
    }
}
