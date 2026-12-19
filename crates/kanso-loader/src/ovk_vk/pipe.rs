#![allow(dead_code, non_snake_case)]

use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::hash::{Hash, Hasher};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering};

use kanso_nvn::format::nvn_to_vk_vertex_format;
use kanso_vk::bitpack::{ovk_unpack32, ovk_unpack64};
use kanso_vk::cmd_ir::{OvkReplayState, OVK_MAX_COLOR_TARGETS, OVK_MAX_VTX_ATTRIBS, OVK_MAX_VTX_STREAMS};
use kanso_vk::nvn_shadow::NvnSamplerParams;
use kanso_vk::origin::{compute_front_face, compute_neg_one_to_one, DepthMode};
use kanso_vk::pipe::{
    nvn_blend_factor_to_vk, nvn_blend_op_to_vk, nvn_compare_func_to_vk, nvn_cull_mode_to_vk, nvn_mode_to_vk_topo,
    nvn_stencil_op_to_vk, nvn_wrap_to_vk,
};

use crate::ovk_nvn::OVK_VK;
use crate::ovk_types::{
    CachedComputePipeline, CachedFramebuffer, CachedPipeline, CachedRenderPass, CachedSampler, CachedShader, OvkFbKey,
    OvkPipeKey, OvkRpKey, OvkVkCore,
};
use crate::prof::StackBuf;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked};
use crate::shims::diag::{clear_ovk_abort_ctx, set_ovk_abort_ctx};
use crate::shims::fs::cstr_bytes;
use crate::svc::kanso_call_on_big_stack;
use crate::vk_ffi::{
    vkCreateComputePipelines, vkCreateFramebuffer, vkCreatePipelineLayout, vkCreateRenderPass, vkCreateSampler,
    vkDestroyFramebuffer, vkDestroyPipeline, vkDestroyPipelineLayout, vkDestroyRenderPass, vkDestroySampler,
    vkDestroyShaderModule, vkEnumerateDeviceExtensionProperties, vkGetPhysicalDeviceFeatures2, VkAttachmentDescription,
    VkAttachmentReference, VkComputePipelineCreateInfo, VkDynamicState, VkExtensionProperties, VkFramebuffer,
    VkFramebufferCreateInfo, VkPhysicalDevice, VkPhysicalDeviceDepthClipControlFeaturesEXT, VkPhysicalDeviceFeatures2,
    VkPipeline, VkPipelineCache, VkPipelineColorBlendAttachmentState, VkPipelineDepthStencilStateCreateInfo,
    VkPipelineLayout, VkPipelineLayoutCreateInfo, VkPipelineShaderStageCreateInfo, VkRenderPass,
    VkRenderPassCreateInfo, VkResult, VkSampler, VkSamplerCreateInfo, VkStencilOpState, VkSubpassDependency,
    VkSubpassDescription, VkVertexInputAttributeDescription, VkVertexInputBindingDescription,
    VK_ACCESS_COLOR_ATTACHMENT_READ_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT, VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_SHADER_WRITE_BIT, VK_ATTACHMENT_LOAD_OP_DONT_CARE, VK_ATTACHMENT_LOAD_OP_LOAD,
    VK_ATTACHMENT_STORE_OP_DONT_CARE, VK_ATTACHMENT_STORE_OP_STORE, VK_ATTACHMENT_UNUSED,
    VK_DYNAMIC_STATE_BLEND_CONSTANTS, VK_DYNAMIC_STATE_DEPTH_BIAS, VK_DYNAMIC_STATE_SCISSOR,
    VK_DYNAMIC_STATE_STENCIL_COMPARE_MASK, VK_DYNAMIC_STATE_STENCIL_REFERENCE, VK_DYNAMIC_STATE_STENCIL_WRITE_MASK,
    VK_DYNAMIC_STATE_VIEWPORT, VK_FALSE, VK_FILTER_LINEAR, VK_FILTER_NEAREST, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_UNDEFINED,
    VK_NULL_HANDLE, VK_PIPELINE_BIND_POINT_GRAPHICS, VK_PIPELINE_COMPILE_REQUIRED,
    VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
    VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT, VK_PIPELINE_STAGE_VERTEX_SHADER_BIT, VK_PRIMITIVE_TOPOLOGY_LINE_STRIP,
    VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN,
    VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY,
    VK_SAMPLER_MIPMAP_MODE_LINEAR, VK_SAMPLER_MIPMAP_MODE_NEAREST, VK_SAMPLE_COUNT_1_BIT, VK_SHADER_STAGE_COMPUTE_BIT,
    VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_GEOMETRY_BIT, VK_SHADER_STAGE_VERTEX_BIT,
    VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_CONTROL_FEATURES_EXT, VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
    VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO, VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
    VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO, VK_SUBPASS_EXTERNAL, VK_SUCCESS, VK_TRUE, VK_VERTEX_INPUT_RATE_INSTANCE,
    VK_VERTEX_INPUT_RATE_VERTEX,
};

pub const VK_EXT_DEPTH_CLIP_CONTROL_EXTENSION_NAME: &[u8] = b"VK_EXT_depth_clip_control";

pub(crate) unsafe fn query_depth_clip_control_locked(phys: VkPhysicalDevice) -> bool {
    if phys.is_null() {
        return false;
    }
    let mut ecnt = 0u32;
    vkEnumerateDeviceExtensionProperties(phys, null(), &mut ecnt, null_mut());
    if ecnt == 0 {
        return false;
    }
    let mut exts = vec![VkExtensionProperties::default(); ecnt as usize];
    let mut has_ext = false;
    if vkEnumerateDeviceExtensionProperties(phys, null(), &mut ecnt, exts.as_mut_ptr()) == VK_SUCCESS {
        for ext in exts.iter().take(ecnt as usize) {
            if cstr_bytes(ext.extensionName.as_ptr() as *const c_char, ext.extensionName.len())
                == VK_EXT_DEPTH_CLIP_CONTROL_EXTENSION_NAME
            {
                has_ext = true;
                break;
            }
        }
    }
    if !has_ext {
        return false;
    }
    let mut dcc = VkPhysicalDeviceDepthClipControlFeaturesEXT {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_CLIP_CONTROL_FEATURES_EXT,
        pNext: null_mut(),
        depthClipControl: VK_FALSE,
    };
    let mut f2 = VkPhysicalDeviceFeatures2 {
        sType: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2,
        pNext: &mut dcc as *mut _ as *mut c_void,
        features: Default::default(),
    };
    vkGetPhysicalDeviceFeatures2(phys, &mut f2);
    dcc.depthClipControl == VK_TRUE
}

/// The most dynamic states a guest graphics pipeline lists.
const MAX_GFX_DYNAMIC_STATES: usize = 16;

/// The dynamic states of every guest graphics pipeline, and how many of the array are used. Replay sets all
/// of them before each draw.
fn gfx_dynamic_states() -> ([VkDynamicState; MAX_GFX_DYNAMIC_STATES], usize) {
    let base = [
        VK_DYNAMIC_STATE_VIEWPORT,
        VK_DYNAMIC_STATE_SCISSOR,
        VK_DYNAMIC_STATE_DEPTH_BIAS,
        VK_DYNAMIC_STATE_BLEND_CONSTANTS,
        VK_DYNAMIC_STATE_STENCIL_COMPARE_MASK,
        VK_DYNAMIC_STATE_STENCIL_WRITE_MASK,
        VK_DYNAMIC_STATE_STENCIL_REFERENCE,
    ];
    let extra_db = crate::ovk_vk::depth_bounds::pipeline_dynamic_states();
    let extra_eds = crate::ovk_vk::eds_state::pipeline_dynamic_states();
    let mut out = [0; MAX_GFX_DYNAMIC_STATES];
    let mut n = 0;
    for &s in base.iter().chain(extra_db.iter()).chain(extra_eds.iter()) {
        if n < MAX_GFX_DYNAMIC_STATES {
            out[n] = s;
            n += 1;
        }
    }
    (out, n)
}

static GFX_PIPE_ERRS: AtomicU32 = AtomicU32::new(0);
static COMP_PIPE_ERRS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn gfx_pipe_err_count() -> u32 {
    GFX_PIPE_ERRS.load(Ordering::Relaxed)
}

pub(crate) fn comp_pipe_err_count() -> u32 {
    COMP_PIPE_ERRS.load(Ordering::Relaxed)
}

fn rp_key_eq(a: &OvkRpKey, b: &OvkRpKey) -> bool {
    a.num_colors == b.num_colors
        && a.color_sampled_mask == b.color_sampled_mask
        && a.has_depth == b.has_depth
        && a.has_stencil == b.has_stencil
        && a.depth_fmt == b.depth_fmt
        && a.depth_load == b.depth_load
        && a.stencil_load == b.stencil_load
        && a.depth_layout == b.depth_layout
        && a.color_fmts[..a.num_colors as usize] == b.color_fmts[..b.num_colors as usize]
        && a.color_load[..a.num_colors as usize] == b.color_load[..b.num_colors as usize]
}

fn build_color_attachments(
    key: &OvkRpKey,
    atts: &mut [VkAttachmentDescription; OVK_MAX_COLOR_TARGETS + 1],
    col_refs: &mut [VkAttachmentReference; OVK_MAX_COLOR_TARGETS],
) -> u32 {
    let n_cols = (key.num_colors as usize).min(OVK_MAX_COLOR_TARGETS);
    let mut att_cnt = 0u32;
    for c in 0..n_cols {
        if key.color_fmts[c] == 0 {
            col_refs[c].attachment = VK_ATTACHMENT_UNUSED;
            col_refs[c].layout = VK_IMAGE_LAYOUT_UNDEFINED;
            continue;
        }
        let idx = att_cnt as usize;
        let clay = if (key.color_sampled_mask & (1u8 << c)) != 0 {
            VK_IMAGE_LAYOUT_GENERAL
        } else {
            VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL
        };
        atts[idx].format = key.color_fmts[c];
        atts[idx].samples = VK_SAMPLE_COUNT_1_BIT;
        atts[idx].loadOp = if key.color_load[c] != 0 { key.color_load[c] } else { VK_ATTACHMENT_LOAD_OP_LOAD };
        atts[idx].storeOp = VK_ATTACHMENT_STORE_OP_STORE;
        atts[idx].stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
        atts[idx].stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
        atts[idx].initialLayout = clay;
        atts[idx].finalLayout = clay;
        col_refs[c].attachment = att_cnt;
        col_refs[c].layout = clay;
        att_cnt += 1;
    }
    att_cnt
}

const FB_BUCKET_COUNT: usize = 512;
const RP_BUCKET_COUNT: usize = 256;
const BUCKET_EMPTY: u32 = u32::MAX;

#[inline]
fn fnv_mix(mut h: u64, v: u64) -> u64 {
    h ^= v;
    h.wrapping_mul(0x100_0000_01b3)
}

fn hash_rp_key(k: &OvkRpKey) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let n = (k.num_colors as usize).min(OVK_MAX_COLOR_TARGETS);
    h = fnv_mix(h, n as u64);
    h = fnv_mix(h, k.color_sampled_mask as u64);
    h = fnv_mix(h, k.has_depth as u64);
    h = fnv_mix(h, k.has_stencil as u64);
    h = fnv_mix(h, k.depth_fmt as u64);
    h = fnv_mix(h, k.depth_load as u64);
    h = fnv_mix(h, k.stencil_load as u64);
    h = fnv_mix(h, k.depth_layout as u64);
    for c in 0..n {
        h = fnv_mix(h, k.color_fmts[c] as u64);
        h = fnv_mix(h, k.color_load[c] as u64);
    }
    h
}

fn hash_fb_key(k: &OvkFbKey) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let n = (k.num_views as usize).min(OVK_MAX_COLOR_TARGETS + 1);
    h = fnv_mix(h, k.rp);
    h = fnv_mix(h, n as u64);
    h = fnv_mix(h, ((k.w as u64) << 32) | (k.h as u64));
    h = fnv_mix(h, k.layers as u64);
    for v in &k.views[..n] {
        h = fnv_mix(h, *v);
    }
    h
}

#[inline]
fn lookup_rp(rps: &[CachedRenderPass], buckets: &[u32], key: &OvkRpKey, kh: u64) -> Option<VkRenderPass> {
    if buckets.is_empty() {
        return None;
    }
    let mut cur = buckets[(kh as usize) & (RP_BUCKET_COUNT - 1)];
    while cur != BUCKET_EMPTY {
        let e = &rps[cur as usize];
        if e.key_hash == kh && rp_key_eq(&e.key, key) {
            return Some(e.rp);
        }
        cur = e.next;
    }
    None
}

fn insert_rp(rps: &mut Vec<CachedRenderPass>, buckets: &mut Vec<u32>, key: OvkRpKey, kh: u64, rp: VkRenderPass) {
    if buckets.is_empty() {
        buckets.resize(RP_BUCKET_COUNT, BUCKET_EMPTY);
    }
    let b = (kh as usize) & (RP_BUCKET_COUNT - 1);
    let idx = rps.len() as u32;
    let next = buckets[b];
    rps.push(CachedRenderPass { key, key_hash: kh, rp, next });
    buckets[b] = idx;
}

#[inline]
fn lookup_fb(fbs: &[CachedFramebuffer], buckets: &[u32], key: &OvkFbKey, kh: u64) -> Option<VkFramebuffer> {
    if buckets.is_empty() {
        return None;
    }
    let mut cur = buckets[(kh as usize) & (FB_BUCKET_COUNT - 1)];
    while cur != BUCKET_EMPTY {
        let e = &fbs[cur as usize];
        if e.key_hash == kh && e.key == *key {
            return Some(e.fb);
        }
        cur = e.next;
    }
    None
}

fn insert_fb(fbs: &mut Vec<CachedFramebuffer>, buckets: &mut Vec<u32>, key: OvkFbKey, kh: u64, fb: VkFramebuffer) {
    if buckets.is_empty() {
        buckets.resize(FB_BUCKET_COUNT, BUCKET_EMPTY);
    }
    let b = (kh as usize) & (FB_BUCKET_COUNT - 1);
    let idx = fbs.len() as u32;
    let next = buckets[b];
    fbs.push(CachedFramebuffer { key, key_hash: kh, fb, next });
    buckets[b] = idx;
}

fn rebuild_fb_buckets(fbs: &mut [CachedFramebuffer], buckets: &mut Vec<u32>) {
    if fbs.is_empty() {
        buckets.clear();
        return;
    }
    buckets.clear();
    buckets.resize(FB_BUCKET_COUNT, BUCKET_EMPTY);
    for (idx, e) in fbs.iter_mut().enumerate() {
        let b = (e.key_hash as usize) & (FB_BUCKET_COUNT - 1);
        e.next = buckets[b];
        buckets[b] = idx as u32;
    }
}

pub(crate) unsafe fn get_or_create_render_pass_locked(key: &OvkRpKey) -> VkRenderPass {
    let kh = hash_rp_key(key);
    let dev = {
        let vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return VK_NULL_HANDLE;
        }
        if let Some(rp) = lookup_rp(&vk.render_passes, &vk.rp_buckets, key, kh) {
            return rp;
        }
        vk.dev
    };

    let n_cols = (key.num_colors as usize).min(OVK_MAX_COLOR_TARGETS);
    let mut atts = [VkAttachmentDescription::default(); OVK_MAX_COLOR_TARGETS + 1];
    let mut col_refs = [VkAttachmentReference::default(); OVK_MAX_COLOR_TARGETS];
    let mut depth_ref = VkAttachmentReference::default();
    let mut att_cnt = build_color_attachments(key, &mut atts, &mut col_refs);

    let has_depth = key.depth_fmt != 0 && (key.has_depth || key.has_stencil);
    if has_depth {
        let idx = att_cnt as usize;
        atts[idx].format = key.depth_fmt;
        atts[idx].samples = VK_SAMPLE_COUNT_1_BIT;
        atts[idx].loadOp = if key.has_depth {
            if key.depth_load != 0 {
                key.depth_load
            } else {
                VK_ATTACHMENT_LOAD_OP_LOAD
            }
        } else {
            VK_ATTACHMENT_LOAD_OP_DONT_CARE
        };
        atts[idx].storeOp = VK_ATTACHMENT_STORE_OP_STORE;
        atts[idx].stencilLoadOp = if key.has_stencil {
            if key.stencil_load != 0 {
                key.stencil_load
            } else {
                VK_ATTACHMENT_LOAD_OP_LOAD
            }
        } else {
            VK_ATTACHMENT_LOAD_OP_DONT_CARE
        };
        atts[idx].stencilStoreOp =
            if key.has_stencil { VK_ATTACHMENT_STORE_OP_STORE } else { VK_ATTACHMENT_STORE_OP_DONT_CARE };
        let dlay =
            if key.depth_layout != 0 { key.depth_layout } else { VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL };
        atts[idx].initialLayout = dlay;
        atts[idx].finalLayout = dlay;
        depth_ref.attachment = att_cnt;
        depth_ref.layout = dlay;
        att_cnt += 1;
    }

    let sub = VkSubpassDescription {
        flags: 0,
        pipelineBindPoint: VK_PIPELINE_BIND_POINT_GRAPHICS,
        inputAttachmentCount: 0,
        pInputAttachments: null(),
        colorAttachmentCount: n_cols as u32,
        pColorAttachments: if n_cols > 0 { col_refs.as_ptr() } else { null() },
        pResolveAttachments: null(),
        pDepthStencilAttachment: if has_depth { &depth_ref } else { null() },
        preserveAttachmentCount: 0,
        pPreserveAttachments: null(),
    };
    let has_general_sampling =
        key.color_sampled_mask != 0 || (has_depth && key.depth_layout == VK_IMAGE_LAYOUT_GENERAL);
    let mut dep = VkSubpassDependency {
        srcSubpass: VK_SUBPASS_EXTERNAL,
        dstSubpass: 0,
        srcStageMask: VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
        dstStageMask: VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT,
        srcAccessMask: 0,
        dstAccessMask: VK_ACCESS_COLOR_ATTACHMENT_READ_BIT
            | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT
            | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT
            | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
        dependencyFlags: 0,
    };
    if has_general_sampling {
        dep.srcAccessMask |= VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
        dep.dstStageMask |= VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT;
        dep.dstAccessMask |= VK_ACCESS_SHADER_READ_BIT;
    }
    let self_dep = VkSubpassDependency {
        srcSubpass: 0,
        dstSubpass: 0,
        srcStageMask: VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
        dstStageMask: VK_PIPELINE_STAGE_VERTEX_SHADER_BIT | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
        srcAccessMask: VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
        dstAccessMask: VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
        dependencyFlags: 0,
    };
    let deps = [dep, self_dep];
    let rpci = VkRenderPassCreateInfo {
        sType: VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        pNext: null(),
        flags: 0,
        attachmentCount: att_cnt,
        pAttachments: if att_cnt > 0 { atts.as_ptr() } else { null() },
        subpassCount: 1,
        pSubpasses: &sub,
        dependencyCount: if att_cnt > 0 { 2 } else { 1 },
        pDependencies: if att_cnt > 0 { deps.as_ptr() } else { &self_dep },
    };
    let mut rp = VK_NULL_HANDLE;
    if vkCreateRenderPass(dev, &rpci, null(), &mut rp) != VK_SUCCESS || rp == VK_NULL_HANDLE {
        return VK_NULL_HANDLE;
    }
    let mut vk = OVK_VK.lock();
    let OvkVkCore { ref mut render_passes, ref mut rp_buckets, .. } = *vk;
    insert_rp(render_passes, rp_buckets, key.clone(), kh, rp);
    rp
}

pub(crate) unsafe fn invalidate_fbs_for_view_locked(view: crate::vk_ffi::VkImageView) {
    if view == VK_NULL_HANDLE {
        return;
    }
    let (dev, doomed): (_, alloc::vec::Vec<VkFramebuffer>) = {
        let mut vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return;
        }
        let mut rem = alloc::vec::Vec::new();
        let mut i = 0;
        while i < vk.framebuffers.len() {
            let nv = (vk.framebuffers[i].key.num_views as usize).min(OVK_MAX_COLOR_TARGETS + 1);
            if vk.framebuffers[i].key.views[..nv].contains(&view) {
                rem.push(vk.framebuffers.swap_remove(i).fb);
            } else {
                i += 1;
            }
        }
        if !rem.is_empty() {
            let OvkVkCore { ref mut framebuffers, ref mut fb_buckets, .. } = *vk;
            rebuild_fb_buckets(framebuffers, fb_buckets);
        }
        (vk.dev, rem)
    };
    for fb in doomed {
        if fb != VK_NULL_HANDLE {
            vkDestroyFramebuffer(dev, fb, null());
        }
    }
}

pub(crate) unsafe fn get_or_create_fb_locked(key: &OvkFbKey) -> VkFramebuffer {
    let kh = hash_fb_key(key);
    let dev = {
        let vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return VK_NULL_HANDLE;
        }
        if let Some(fb) = lookup_fb(&vk.framebuffers, &vk.fb_buckets, key, kh) {
            return fb;
        }
        vk.dev
    };

    let n_views = (key.num_views as usize).min(OVK_MAX_COLOR_TARGETS + 1);
    let fbci = VkFramebufferCreateInfo {
        sType: VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
        pNext: null(),
        flags: 0,
        renderPass: key.rp,
        attachmentCount: n_views as u32,
        pAttachments: if n_views > 0 { key.views.as_ptr() } else { null() },
        width: key.w.max(1),
        height: key.h.max(1),
        layers: key.layers.max(1),
    };
    let mut fb = VK_NULL_HANDLE;
    if vkCreateFramebuffer(dev, &fbci, null(), &mut fb) != VK_SUCCESS || fb == VK_NULL_HANDLE {
        return VK_NULL_HANDLE;
    }
    let mut vk = OVK_VK.lock();
    let OvkVkCore { ref mut framebuffers, ref mut fb_buckets, .. } = *vk;
    insert_fb(framebuffers, fb_buckets, key.clone(), kh, fb);
    fb
}

#[repr(C)]
struct CompPipeBuildCtx {
    dev: crate::vk_ffi::VkDevice,
    cache: VkPipelineCache,
    ci: *const VkComputePipelineCreateInfo,
    pipe: VkPipeline,
    rc: VkResult,
}

unsafe extern "C" fn ovk_comp_pipe_trampoline(arg: *mut c_void) {
    let c = &mut *(arg as *mut CompPipeBuildCtx);
    c.rc = vkCreateComputePipelines(c.dev, c.cache, 1, c.ci, null(), &mut c.pipe);
}

pub(crate) unsafe fn get_or_create_compute_pipe_locked(
    cs: *const CachedShader,
) -> Option<(VkPipeline, VkPipelineLayout)> {
    if cs.is_null() {
        return None;
    }
    let cs_ref = &*cs;
    if cs_ref.module == VK_NULL_HANDLE {
        return None;
    }
    let (dev, pipe_cache, empty_dsl) = {
        let vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return None;
        }
        for entry in vk.compute_pipelines.iter() {
            if entry.cs_hash == cs_ref.hash && entry.pipe != VK_NULL_HANDLE {
                return Some((entry.pipe, entry.layout));
            }
        }
        (vk.dev, vk.pipe_cache, vk.empty_dsl)
    };

    let dsl = if cs_ref.dsl != VK_NULL_HANDLE { cs_ref.dsl } else { empty_dsl };
    let plci = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        setLayoutCount: 1,
        pSetLayouts: &dsl,
        pushConstantRangeCount: 0,
        pPushConstantRanges: null(),
    };
    let mut layout = VK_NULL_HANDLE;
    if vkCreatePipelineLayout(dev, &plci, null(), &mut layout) != VK_SUCCESS {
        return None;
    }

    let st = VkPipelineShaderStageCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        stage: VK_SHADER_STAGE_COMPUTE_BIT,
        module: cs_ref.module,
        pName: c"main".as_ptr(),
        pSpecializationInfo: null(),
    };
    let cpci = VkComputePipelineCreateInfo {
        sType: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        stage: st,
        layout,
        basePipelineHandle: VK_NULL_HANDLE,
        basePipelineIndex: -1,
    };
    let mut cctx = CompPipeBuildCtx { dev, cache: pipe_cache, ci: &cpci, pipe: VK_NULL_HANDLE, rc: -13 };
    let mut abuf = StackBuf::<96>::new();
    let _ = core::fmt::write(
        &mut abuf,
        format_args!(
            "cs {:02x}{:02x}{:02x}{:02x} binds={}",
            cs_ref.hash[0],
            cs_ref.hash[1],
            cs_ref.hash[2],
            cs_ref.hash[3],
            cs_ref.bindings.len()
        ),
    );
    set_ovk_abort_ctx(core::str::from_utf8(abuf.as_bytes()).unwrap_or(""));
    let t_pipe = crate::ffi_switch::arm_get_system_tick();
    {
        let _phase = crate::ovk_vk::progress::enter(crate::ovk_vk::progress::Phase::ComputePipeline);
        if crate::ovk_vk::async_queue::on_async_queue_thread() {
            ovk_comp_pipe_trampoline(&mut cctx as *mut _ as *mut c_void);
        } else {
            kanso_call_on_big_stack(ovk_comp_pipe_trampoline, &mut cctx as *mut _ as *mut c_void);
        }
    }
    clear_ovk_abort_ctx();
    if cctx.rc == VK_SUCCESS && cctx.pipe != VK_NULL_HANDLE {
        note_pipe_created("compute", t_pipe);
    }

    if cctx.rc != VK_SUCCESS || cctx.pipe == VK_NULL_HANDLE {
        crate::ovk_vk::pipe_record::note_pipe_failed(true);
        let err_n = COMP_PIPE_ERRS.fetch_add(1, Ordering::Relaxed);
        if err_n < 12 {
            log_rust_locked(format_args!(
                "[ouncevk] compute pipe FAIL rc={} cs={:02x}{:02x}{:02x}{:02x} binds={}",
                cctx.rc,
                cs_ref.hash[0],
                cs_ref.hash[1],
                cs_ref.hash[2],
                cs_ref.hash[3],
                cs_ref.bindings.len()
            ));
        }
        vkDestroyPipelineLayout(dev, layout, null());
        return None;
    }
    OVK_VK.lock().compute_pipelines.push(CachedComputePipeline { cs_hash: cs_ref.hash, layout, pipe: cctx.pipe });
    Some((cctx.pipe, layout))
}

pub(crate) unsafe fn insert_compiled_gfx_pipe(
    key: OvkPipeKey,
    key_hash: u64,
    layout: VkPipelineLayout,
    pipe: VkPipeline,
) {
    let mut vk = OVK_VK.lock();
    if vk.dev.is_null() || lookup_gfx_pipe(&vk.pipelines, &vk.pipeline_buckets, &key, key_hash).is_some() {
        let dev = vk.dev;
        drop(vk);
        if !dev.is_null() {
            if pipe != VK_NULL_HANDLE {
                vkDestroyPipeline(dev, pipe, null());
            }
            if layout != VK_NULL_HANDLE {
                vkDestroyPipelineLayout(dev, layout, null());
            }
        }
        return;
    }
    let entry = CachedPipeline { key, key_hash, layout, pipe };
    let OvkVkCore { ref mut pipelines, ref mut pipeline_buckets, .. } = *vk;
    insert_gfx_pipe(pipelines, pipeline_buckets, entry);
}

pub(crate) fn compute_pipe_extra_state(topo: u32, st: &OvkReplayState) -> (bool, bool, u32, [u32; 3]) {
    let prim_restart_effective = st.prim_restart
        && matches!(
            topo,
            VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP
                | VK_PRIMITIVE_TOPOLOGY_LINE_STRIP
                | VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN
                | VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY
                | VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY
        );
    let poly_mode = ovk_unpack32(st.poly, 3, 2);
    let poly_offset_enables = ovk_unpack32(st.poly, 5, 3);
    let poly_offset_bit = match poly_mode {
        0 => 1u32,
        1 => 2u32,
        _ => 4u32,
    };
    let poly_offset_enabled = (poly_offset_enables & poly_offset_bit) != 0;
    let depth_bias_enable = poly_offset_enabled
        && (st.depth_bias_factor != 0.0 || st.depth_bias_units != 0.0 || st.depth_bias_clamp != 0.0);
    let extra_flags = (st.rasterizer_discard as u32)
        | ((st.depth_clamp as u32) << 1)
        | ((prim_restart_effective as u32) << 2)
        | ((depth_bias_enable as u32) << 3);
    let depth_bias_bits = if depth_bias_enable {
        [st.depth_bias_factor.to_bits(), st.depth_bias_units.to_bits(), st.depth_bias_clamp.to_bits()]
    } else {
        [0; 3]
    };
    (prim_restart_effective, depth_bias_enable, extra_flags, depth_bias_bits)
}

const PIPE_BUCKET_EMPTY: u32 = u32::MAX;
const PIPE_BUCKET_INIT: usize = 256;

struct PipeFnvHasher(u64);

impl Hasher for PipeFnvHasher {
    #[inline(always)]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline(always)]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            let w = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
            h = (h ^ w).wrapping_mul(0x1000_0000_01B3);
        }
        for &b in chunks.remainder() {
            h = (h ^ (b as u64)).wrapping_mul(0x1000_0000_01B3);
        }
        self.0 = h;
    }

    #[inline(always)]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0 ^ (i as u64)).wrapping_mul(0x1000_0000_01B3);
    }

    #[inline(always)]
    fn write_i32(&mut self, i: i32) {
        self.0 = (self.0 ^ (i as u32 as u64)).wrapping_mul(0x1000_0000_01B3);
    }

    #[inline(always)]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x1000_0000_01B3);
    }

    #[inline(always)]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0 ^ (i as u64)).wrapping_mul(0x1000_0000_01B3);
    }
}

fn hash_pipe_key(key: &OvkPipeKey) -> u64 {
    let mut h = PipeFnvHasher(0xCBF2_9CE4_8422_2325);
    key.hash(&mut h);
    let out = h.finish();
    // Mix high/low bits so low bits have good entropy for power-of-2 masking.
    out ^ (out >> 32)
}

fn rehash_pipe_buckets(pipelines: &[CachedPipeline], buckets: &mut Vec<u32>, cap: usize) {
    buckets.clear();
    buckets.resize(cap, PIPE_BUCKET_EMPTY);
    let mask = cap - 1;
    for (idx, p) in pipelines.iter().enumerate() {
        let mut pos = (p.key_hash as usize) & mask;
        while buckets[pos] != PIPE_BUCKET_EMPTY {
            pos = (pos + 1) & mask;
        }
        buckets[pos] = idx as u32;
    }
}

fn lookup_gfx_pipe(
    pipelines: &[CachedPipeline],
    buckets: &[u32],
    key: &OvkPipeKey,
    key_hash: u64,
) -> Option<(VkPipeline, VkPipelineLayout)> {
    if buckets.is_empty() {
        return None;
    }
    let mask = buckets.len() - 1;
    let mut pos = (key_hash as usize) & mask;
    loop {
        let slot = buckets[pos];
        if slot == PIPE_BUCKET_EMPTY {
            return None;
        }
        let entry = &pipelines[slot as usize];
        if entry.key_hash == key_hash && entry.key == *key && entry.pipe != VK_NULL_HANDLE {
            return Some((entry.pipe, entry.layout));
        }
        pos = (pos + 1) & mask;
    }
}

fn insert_gfx_pipe(pipelines: &mut Vec<CachedPipeline>, buckets: &mut Vec<u32>, entry: CachedPipeline) {
    let idx = pipelines.len();
    let key_hash = entry.key_hash;
    pipelines.push(entry);
    if buckets.is_empty() {
        rehash_pipe_buckets(pipelines, buckets, PIPE_BUCKET_INIT);
        return;
    }
    if pipelines.len() * 2 > buckets.len() {
        rehash_pipe_buckets(pipelines, buckets, buckets.len() * 2);
        return;
    }
    let mask = buckets.len() - 1;
    let mut pos = (key_hash as usize) & mask;
    while buckets[pos] != PIPE_BUCKET_EMPTY {
        pos = (pos + 1) & mask;
    }
    buckets[pos] = idx as u32;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_gfx_pipe_key(
    vs: &CachedShader,
    fs: Option<&CachedShader>,
    gs: Option<&CachedShader>,
    rp: VkRenderPass,
    st: &OvkReplayState,
    mode: i32,
    num_colors: usize,
    flip_wind: bool,
    depth_mode: i32,
) -> (OvkPipeKey, u64) {
    let fs_hash = fs.map_or([0u8; 8], |f| f.hash);
    let topo = nvn_mode_to_vk_topo(mode);
    let (_, _, extra_flags, _) = compute_pipe_extra_state(topo, st);
    let eff_raster_discard =
        st.rasterizer_discard || (st.tf_active && fs.is_none() && num_colors == 0 && st.depth == 0);
    let extra_flags = extra_flags | (eff_raster_discard as u32);
    let eds_dyn = crate::ovk_vk::eds_state::available();
    let mut c1_hash = 0u64;
    for c in 1..OVK_MAX_COLOR_TARGETS {
        c1_hash ^= st.blend[c].rotate_left(((c * 17) & 63) as u32);
    }
    let key = OvkPipeKey {
        rp,
        vs_hash: vs.hash,
        gs_hash: gs.map_or([0; 8], |g| g.hash),
        fs_hash,
        has_gs: gs.is_some(),
        has_fs: fs.is_some(),
        num_colors: num_colors as u32,
        topo,
        blend_val: st.blend[0],
        color_val: st.color_state,
        chmask_val: st.chmask,
        poly_val: if eds_dyn { 0 } else { st.poly },
        depth_val: if eds_dyn { 0 } else { st.depth_state },
        vtx_attrib_count: st.num_attribs,
        vtx_attribs: st.attribs,
        vtx_stream_count: st.num_streams,
        vtx_streams: st.streams,
        flip_wind: if eds_dyn { false } else { flip_wind },
        depth_mode,
        c1_hash,
        extra_flags,
        depth_bias_bits: [0; 3],
    };
    let key_hash = hash_pipe_key(&key);
    (key, key_hash)
}

pub(crate) unsafe fn get_or_create_gfx_pipe_locked(
    vs: *const CachedShader,
    fs: *const CachedShader,
    gs: *const CachedShader,
    rp: VkRenderPass,
    st: &OvkReplayState,
    mode: i32,
    num_colors: usize,
    console_rows: bool,
) -> Option<(VkPipeline, VkPipelineLayout)> {
    get_or_create_gfx_pipe_inner_locked(vs, fs, gs, rp, st, mode, num_colors, console_rows, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn get_or_create_gfx_pipe_with_key_locked(
    vs: *const CachedShader,
    fs: *const CachedShader,
    gs: *const CachedShader,
    rp: VkRenderPass,
    st: &OvkReplayState,
    mode: i32,
    num_colors: usize,
    console_rows: bool,
    key: &OvkPipeKey,
    key_hash: u64,
) -> Option<(VkPipeline, VkPipelineLayout)> {
    get_or_create_gfx_pipe_inner_locked(vs, fs, gs, rp, st, mode, num_colors, console_rows, Some((key, key_hash)))
}

#[allow(clippy::too_many_arguments)]
unsafe fn get_or_create_gfx_pipe_inner_locked(
    vs: *const CachedShader,
    fs: *const CachedShader,
    gs: *const CachedShader,
    rp: VkRenderPass,
    st: &OvkReplayState,
    mode: i32,
    num_colors: usize,
    console_rows: bool,
    precomputed: Option<(&OvkPipeKey, u64)>,
) -> Option<(VkPipeline, VkPipelineLayout)> {
    if vs.is_null() || rp == VK_NULL_HANDLE {
        return None;
    }
    let vs_ref = &*vs;
    // No fragment shader (`fs` is null): a pipeline that writes only depth and stencil, as the game's
    // program without a fragment stage does.
    let fs_ref = if fs.is_null() { None } else { Some(&*fs) };
    if vs_ref.module == VK_NULL_HANDLE || fs_ref.is_some_and(|f| f.module == VK_NULL_HANDLE) {
        return None;
    }
    let gs_ref = if !gs.is_null() && (*gs).module != VK_NULL_HANDLE { Some(&*gs) } else { None };

    let topo = nvn_mode_to_vk_topo(mode);
    let (prim_restart_effective, depth_bias_enable, _, _) = compute_pipe_extra_state(topo, st);

    let (
        dev,
        pipe_cache,
        empty_dsl,
        dcc_enabled,
        pcc_enabled,
        depth_mode,
        flip_y,
        remap_ndc_z,
        flip_wind,
        rp_color_fmts,
        key,
    ) = {
        let vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return None;
        }
        let flip_wind = vk.cfg.pack.flip_y ^ console_rows;
        let (key, key_hash) = if let Some((pk, kh)) = precomputed {
            if let Some(hit) = lookup_gfx_pipe(&vk.pipelines, &vk.pipeline_buckets, pk, kh) {
                return Some(hit);
            }
            (pk.clone(), kh)
        } else {
            let (k, kh) =
                build_gfx_pipe_key(vs_ref, fs_ref, gs_ref, rp, st, mode, num_colors, flip_wind, vk.depth_mode);
            if let Some(hit) = lookup_gfx_pipe(&vk.pipelines, &vk.pipeline_buckets, &k, kh) {
                return Some(hit);
            }
            (k, kh)
        };
        let rp_color_fmts = vk
            .render_passes
            .iter()
            .find(|r| r.rp == rp)
            .map(|r| r.key.color_fmts)
            .unwrap_or([0; OVK_MAX_COLOR_TARGETS]);
        (
            vk.dev,
            vk.pipe_cache,
            vk.empty_dsl,
            vk.has_depth_clip_control,
            vk.has_pipeline_cache_control,
            vk.depth_mode,
            vk.cfg.pack.flip_y,
            vk.cfg.pack.remap_ndc_z,
            flip_wind,
            rp_color_fmts,
            (key, key_hash),
        )
    };
    let _ = flip_y;
    let (key, key_hash) = key;
    let fs_hash = key.fs_hash;

    let (frag_out_key, frag_out_kinds) = kanso_vk::spv_frag_out::frag_out_key_for_formats(&rp_color_fmts, num_colors);
    let use_async = frag_out_key == 0
        && crate::ovk_vk::async_pipe::is_active()
        && !st.tf_active
        && crate::ovk_vk::present::present_count() >= 15;
    if use_async && crate::ovk_vk::async_pipe::is_in_flight_or_failed(key_hash, &key) {
        crate::ovk_vk::async_pipe::note_skipped_draw();
        return None;
    }

    let dm = if depth_mode == 1 { DepthMode::NearIsZero } else { DepthMode::MinusOneToOne };
    let neg_one_to_one = compute_neg_one_to_one(dcc_enabled, dm, remap_ndc_z);

    let vs_dsl = if vs_ref.dsl != VK_NULL_HANDLE { vs_ref.dsl } else { empty_dsl };
    // Without a fragment shader set 1 stays in the layout (empty), so that the geometry stage keeps set 2.
    let fs_dsl = fs_ref.map_or(empty_dsl, |f| if f.dsl != VK_NULL_HANDLE { f.dsl } else { empty_dsl });
    let gs_dsl = gs_ref.map_or(empty_dsl, |g| if g.dsl != VK_NULL_HANDLE { g.dsl } else { empty_dsl });
    let dsls = [vs_dsl, fs_dsl, gs_dsl];
    let dsl_cnt = if gs_ref.is_some() { 3u32 } else { 2u32 };

    let plci = VkPipelineLayoutCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        pNext: null(),
        flags: 0,
        setLayoutCount: dsl_cnt,
        pSetLayouts: dsls.as_ptr(),
        pushConstantRangeCount: 0,
        pPushConstantRanges: null(),
    };
    let mut layout = VK_NULL_HANDLE;
    if vkCreatePipelineLayout(dev, &plci, null(), &mut layout) != VK_SUCCESS {
        return None;
    }

    let mut stage_flags = [0u32; 3];
    let mut stage_modules = [VK_NULL_HANDLE; 3];
    stage_flags[0] = VK_SHADER_STAGE_VERTEX_BIT;
    stage_modules[0] = vs_ref.module;
    let mut stage_cnt = 1u32;
    if let Some(f) = fs_ref {
        let fs_mod = if frag_out_key != 0 {
            crate::ovk_vk::shader::get_or_create_int_fs_module(dev, f.hash, f.module, frag_out_key, &frag_out_kinds)
        } else {
            f.module
        };
        stage_flags[stage_cnt as usize] = VK_SHADER_STAGE_FRAGMENT_BIT;
        stage_modules[stage_cnt as usize] = fs_mod;
        stage_cnt += 1;
    }
    if let Some(g) = gs_ref {
        stage_flags[stage_cnt as usize] = VK_SHADER_STAGE_GEOMETRY_BIT;
        stage_modules[stage_cnt as usize] = g.module;
        stage_cnt += 1;
    }

    let mut vk_attrs = [VkVertexInputAttributeDescription::default(); OVK_MAX_VTX_ATTRIBS];
    let mut vk_binds = [VkVertexInputBindingDescription::default(); OVK_MAX_VTX_STREAMS];
    let mut attr_cnt = 0u32;
    let mut stream_used_mask = 0u32;
    let mut bind_cnt = 0u32;

    let n_att = (st.num_attribs as usize).min(OVK_MAX_VTX_ATTRIBS);
    let n_str = (st.num_streams as usize).min(OVK_MAX_VTX_STREAMS);
    for (a, &w) in st.attribs.iter().take(n_att).enumerate() {
        let nvn_fmt = ovk_unpack32(w, 0, 8);
        let off = ovk_unpack32(w, 8, 19);
        let stream = ovk_unpack32(w, 27, 5);
        if nvn_fmt == 0 || (stream as usize) >= n_str {
            continue;
        }
        let vfmt = nvn_to_vk_vertex_format(nvn_fmt);
        if vfmt == 0 {
            continue;
        }
        vk_attrs[attr_cnt as usize] =
            VkVertexInputAttributeDescription { location: a as u32, binding: stream, format: vfmt, offset: off };
        attr_cnt += 1;
        stream_used_mask |= 1u32 << stream;
    }
    for (s, &sw) in st.streams.iter().take(n_str).enumerate() {
        if (stream_used_mask & (1u32 << s)) == 0 {
            continue;
        }
        vk_binds[bind_cnt as usize] = VkVertexInputBindingDescription {
            binding: s as u32,
            stride: (sw & 0xFFFF_FFFF) as u32,
            inputRate: if (sw >> 32) != 0 { VK_VERTEX_INPUT_RATE_INSTANCE } else { VK_VERTEX_INPUT_RATE_VERTEX },
        };
        bind_cnt += 1;
    }

    let cull_mode = ovk_unpack32(st.poly, 0, 2);
    let front_face_bit = ovk_unpack32(st.poly, 2, 1);
    let eff_raster_discard =
        st.rasterizer_discard || (st.tf_active && fs_ref.is_none() && num_colors == 0 && st.depth == 0);
    let ds = VkPipelineDepthStencilStateCreateInfo {
        sType: VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        depthTestEnable: if ovk_unpack64(st.depth_state, 0, 1) != 0 { VK_TRUE } else { VK_FALSE },
        depthWriteEnable: if ovk_unpack64(st.depth_state, 1, 1) != 0 { VK_TRUE } else { VK_FALSE },
        depthCompareOp: nvn_compare_func_to_vk(ovk_unpack64(st.depth_state, 2, 4) as u32),
        depthBoundsTestEnable: VK_FALSE,
        stencilTestEnable: if ovk_unpack64(st.depth_state, 6, 1) != 0 { VK_TRUE } else { VK_FALSE },
        front: VkStencilOpState {
            failOp: nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 15, 4) as u32),
            passOp: nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 23, 4) as u32),
            depthFailOp: nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 19, 4) as u32),
            compareOp: nvn_compare_func_to_vk(ovk_unpack64(st.depth_state, 7, 4) as u32),
            compareMask: 0xFF,
            writeMask: 0xFF,
            reference: 0,
        },
        back: VkStencilOpState {
            failOp: nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 27, 4) as u32),
            passOp: nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 35, 4) as u32),
            depthFailOp: nvn_stencil_op_to_vk(ovk_unpack64(st.depth_state, 31, 4) as u32),
            compareOp: nvn_compare_func_to_vk(ovk_unpack64(st.depth_state, 11, 4) as u32),
            compareMask: 0xFF,
            writeMask: 0xFF,
            reference: 0,
        },
        minDepthBounds: 0.0,
        maxDepthBounds: 1.0,
    };

    let blend_mask = ovk_unpack32(st.color_state, 0, 8) as u8;
    let mut cba = [VkPipelineColorBlendAttachmentState::default(); OVK_MAX_COLOR_TARGETS];
    let n_cols = num_colors.min(OVK_MAX_COLOR_TARGETS);
    for c in 0..n_cols {
        cba[c].colorWriteMask = (st.chmask >> (c * 4)) & 0xF;
        if (blend_mask & (1u8 << c)) != 0 && !crate::ovk_vk::replay::vk_format_is_integer(rp_color_fmts[c]) {
            let bw = st.blend[c];
            cba[c].blendEnable = VK_TRUE;
            cba[c].srcColorBlendFactor = nvn_blend_factor_to_vk(ovk_unpack64(bw, 3, 7) as u32);
            cba[c].dstColorBlendFactor = nvn_blend_factor_to_vk(ovk_unpack64(bw, 10, 7) as u32);
            cba[c].colorBlendOp = nvn_blend_op_to_vk(ovk_unpack64(bw, 31, 3) as u32);
            cba[c].srcAlphaBlendFactor = nvn_blend_factor_to_vk(ovk_unpack64(bw, 17, 7) as u32);
            cba[c].dstAlphaBlendFactor = nvn_blend_factor_to_vk(ovk_unpack64(bw, 24, 7) as u32);
            cba[c].alphaBlendOp = nvn_blend_op_to_vk(ovk_unpack64(bw, 34, 3) as u32);
        }
    }
    let (dyn_states, dyn_count) = gfx_dynamic_states();
    let job = crate::ovk_vk::async_pipe::AsyncGfxPipeJob {
        key: key.clone(),
        key_hash,
        dev,
        pipe_cache,
        layout,
        rp,
        stage_cnt,
        stage_flags,
        stage_modules,
        vk_attrs,
        attr_cnt,
        vk_binds,
        bind_cnt,
        topo,
        prim_restart_effective,
        neg_one_to_one,
        depth_clamp: st.depth_clamp,
        eff_raster_discard,
        cull_mode: nvn_cull_mode_to_vk(cull_mode),
        front_face: compute_front_face(front_face_bit, flip_wind) as u32,
        depth_bias_enable,
        depth_bias_units: st.depth_bias_units,
        depth_bias_clamp: st.depth_bias_clamp,
        depth_bias_factor: st.depth_bias_factor,
        ds,
        cba,
        n_cols: n_cols as u32,
        dyn_states,
        dyn_count: dyn_count as u32,
    };

    if use_async {
        if pcc_enabled {
            let t_pipe = crate::ffi_switch::arm_get_system_tick();
            let (probe_rc, probe_pipe) = crate::ovk_vk::async_pipe::create_pipeline_on_big_stack(
                &job,
                VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT,
            );
            if probe_rc == VK_SUCCESS && probe_pipe != VK_NULL_HANDLE {
                crate::ovk_vk::async_pipe::note_cache_hit();
                note_pipe_created("gfx", t_pipe);
                insert_compiled_gfx_pipe(key, key_hash, layout, probe_pipe);
                return Some((probe_pipe, layout));
            }
            if probe_rc == VK_PIPELINE_COMPILE_REQUIRED {
                let _ = crate::ovk_vk::async_pipe::enqueue(job);
                crate::ovk_vk::async_pipe::note_skipped_draw();
                return None;
            }
            crate::ovk_vk::pipe_record::note_pipe_failed(false);
            vkDestroyPipelineLayout(dev, layout, null());
            return None;
        }
        let _ = crate::ovk_vk::async_pipe::enqueue(job);
        crate::ovk_vk::async_pipe::note_skipped_draw();
        return None;
    }

    let mut abuf = StackBuf::<96>::new();
    let _ = core::fmt::write(
        &mut abuf,
        format_args!("gfx vs={:02x}{:02x} fs={:02x}{:02x}", vs_ref.hash[0], vs_ref.hash[1], fs_hash[0], fs_hash[1]),
    );
    set_ovk_abort_ctx(core::str::from_utf8(abuf.as_bytes()).unwrap_or(""));
    let t_pipe = crate::ffi_switch::arm_get_system_tick();
    let (p_rc, p_handle) = {
        let _phase = crate::ovk_vk::progress::enter(crate::ovk_vk::progress::Phase::GraphicsPipeline);
        crate::ovk_vk::async_pipe::create_pipeline_on_big_stack(&job, 0)
    };
    clear_ovk_abort_ctx();
    if p_rc == VK_SUCCESS && p_handle != VK_NULL_HANDLE {
        note_pipe_created("gfx", t_pipe);
    }

    if p_rc != VK_SUCCESS || p_handle == VK_NULL_HANDLE {
        crate::ovk_vk::pipe_record::note_pipe_failed(false);
        let err_n = GFX_PIPE_ERRS.fetch_add(1, Ordering::Relaxed);
        if err_n < 12 {
            log_rust_locked(format_args!(
                "[ouncevk] gfx pipe FAIL rc={} vs={:02x}{:02x} fs={:02x}{:02x} gs={} cols={} binds={}/{}/{}",
                p_rc,
                vs_ref.hash[0],
                vs_ref.hash[1],
                fs_hash[0],
                fs_hash[1],
                gs_ref.is_some() as u8,
                num_colors,
                vs_ref.bindings.len(),
                fs_ref.map_or(0, |f| f.bindings.len()),
                gs_ref.map_or(0, |g| g.bindings.len())
            ));
        }
        vkDestroyPipelineLayout(dev, layout, null());
        return None;
    }

    insert_compiled_gfx_pipe(key, key_hash, layout, p_handle);
    Some((p_handle, layout))
}

fn sampler_params_eq(a: &NvnSamplerParams, b: &NvnSamplerParams) -> bool {
    a.min_filter == b.min_filter
        && a.mag_filter == b.mag_filter
        && a.wrap_s == b.wrap_s
        && a.wrap_t == b.wrap_t
        && a.wrap_r == b.wrap_r
        && a.compare_mode == b.compare_mode
        && a.compare_func == b.compare_func
        && a.reduction == b.reduction
        && a.lod_min.to_bits() == b.lod_min.to_bits()
        && a.lod_max.to_bits() == b.lod_max.to_bits()
        && a.lod_bias.to_bits() == b.lod_bias.to_bits()
        && a.max_anisotropy.to_bits() == b.max_anisotropy.to_bits()
        && a.border.map(f32::to_bits) == b.border.map(f32::to_bits)
}

pub(crate) unsafe fn get_or_create_sampler(p: &NvnSamplerParams) -> VkSampler {
    let (dev, dummy_sampler) = {
        let vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return vk.dummy_sampler;
        }
        for s in vk.samplers.iter() {
            if sampler_params_eq(&s.params, p) {
                return s.sampler;
            }
        }
        (vk.dev, vk.dummy_sampler)
    };
    if !crate::ovk_vk::core::init_resources() {
        return dummy_sampler;
    }

    let sci = sampler_create_info(p);
    let guard = kanso_shims_tls_enter();
    let mut smp = VK_NULL_HANDLE;
    let rc = vkCreateSampler(dev, &sci, null(), &mut smp);
    if rc != VK_SUCCESS || smp == VK_NULL_HANDLE {
        kanso_shims_tls_exit(guard);
        return dummy_sampler;
    }
    OVK_VK.lock().samplers.push(CachedSampler { params: *p, sampler: smp });
    kanso_shims_tls_exit(guard);
    smp
}

/// A depth fetch reads the red component. NVN can specify [1, 0, 0, 0] for the far
/// plane; Vulkan's standard palette represents it with white for a depth-only view.
fn depth_border_variant(p: &NvnSamplerParams) -> Option<NvnSamplerParams> {
    let clamps = [p.wrap_s, p.wrap_t, p.wrap_r]
        .into_iter()
        .any(|w| nvn_wrap_to_vk(w) == crate::vk_ffi::VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER);
    (clamps && p.border[0] == 1.0 && p.border != [1.0; 4]).then_some(NvnSamplerParams { border: [1.0; 4], ..*p })
}

pub(crate) unsafe fn samplers_for_slot(p: &NvnSamplerParams) -> (VkSampler, VkSampler) {
    let sampler = get_or_create_sampler(p);
    let depth = depth_border_variant(p).map_or(VK_NULL_HANDLE, |d| get_or_create_sampler(&d));
    (sampler, depth)
}

fn sampler_create_info(p: &NvnSamplerParams) -> VkSamplerCreateInfo {
    let (min_lod, max_lod) = if matches!(p.min_filter, 0 | 1) {
        // Non-mipmapped NVN min filter (NEAREST / LINEAR): always sample base mip 0 while
        // still allowing magnification vs minification filtering around lod == 0.
        (0.0, 0.25)
    } else {
        let min_l = if p.lod_min.is_finite() { p.lod_min } else { 0.0 };
        let max_l = if p.lod_max.is_finite() { p.lod_max.max(min_l) } else { 1000.0f32.max(min_l) };
        (min_l, max_l)
    };
    VkSamplerCreateInfo {
        sType: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
        pNext: null(),
        flags: 0,
        magFilter: if p.mag_filter == 0 { VK_FILTER_NEAREST } else { VK_FILTER_LINEAR },
        minFilter: if matches!(p.min_filter, 0 | 2 | 4) { VK_FILTER_NEAREST } else { VK_FILTER_LINEAR },
        mipmapMode: if matches!(p.min_filter, 4 | 5) {
            VK_SAMPLER_MIPMAP_MODE_LINEAR
        } else {
            VK_SAMPLER_MIPMAP_MODE_NEAREST
        },
        addressModeU: nvn_wrap_to_vk(p.wrap_s),
        addressModeV: nvn_wrap_to_vk(p.wrap_t),
        addressModeW: nvn_wrap_to_vk(p.wrap_r),
        mipLodBias: p.lod_bias,
        anisotropyEnable: if p.max_anisotropy > 1.0 { VK_TRUE } else { VK_FALSE },
        maxAnisotropy: if p.max_anisotropy > 1.0 { p.max_anisotropy } else { 1.0 },
        compareEnable: if p.compare_mode != 0 { VK_TRUE } else { VK_FALSE },
        compareOp: nvn_compare_func_to_vk(p.compare_func as u32),
        minLod: min_lod,
        maxLod: max_lod,
        borderColor: match p.border {
            [1.0, 1.0, 1.0, 1.0] => crate::vk_ffi::VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE,
            [0.0, 0.0, 0.0, 1.0] => crate::vk_ffi::VK_BORDER_COLOR_FLOAT_OPAQUE_BLACK,
            _ => crate::vk_ffi::VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK,
        },
        unnormalizedCoordinates: VK_FALSE,
    }
}

static PIPE_CACHE_EPOCH: AtomicU32 = AtomicU32::new(1);

#[inline]
pub(crate) fn current_pipe_cache_epoch() -> u32 {
    PIPE_CACHE_EPOCH.load(Ordering::Acquire)
}

pub(crate) unsafe fn destroy_pipe_caches_locked() {
    let mut vk = OVK_VK.lock();
    let dev = vk.dev;
    if dev.is_null() {
        return;
    }
    PIPE_CACHE_EPOCH.fetch_add(1, Ordering::Release);
    vk.pipeline_buckets.clear();
    vk.fb_buckets.clear();
    vk.rp_buckets.clear();
    for p in vk.pipelines.drain(..) {
        if p.pipe != VK_NULL_HANDLE {
            vkDestroyPipeline(dev, p.pipe, null());
        }
        if p.layout != VK_NULL_HANDLE {
            vkDestroyPipelineLayout(dev, p.layout, null());
        }
    }
    for cp in vk.compute_pipelines.drain(..) {
        if cp.pipe != VK_NULL_HANDLE {
            vkDestroyPipeline(dev, cp.pipe, null());
        }
        if cp.layout != VK_NULL_HANDLE {
            vkDestroyPipelineLayout(dev, cp.layout, null());
        }
    }
    for fb in vk.framebuffers.drain(..) {
        if fb.fb != VK_NULL_HANDLE {
            vkDestroyFramebuffer(dev, fb.fb, null());
        }
    }
    for rp in vk.render_passes.drain(..) {
        if rp.rp != VK_NULL_HANDLE {
            vkDestroyRenderPass(dev, rp.rp, null());
        }
    }
    let proxies: Vec<_> = vk.compressed_rt_proxies.drain(..).collect();
    let int_fs: Vec<_> = vk.int_fs_modules.drain(..).collect();
    for smp in vk.samplers.drain(..) {
        if smp.sampler != VK_NULL_HANDLE {
            vkDestroySampler(dev, smp.sampler, null());
            crate::ovk_vk::core::bump_desc_epoch();
        }
    }
    drop(vk);
    crate::ovk_vk::tex::destroy_compressed_rt_proxies(proxies);
    for (_, _, mod_opt) in int_fs {
        if let Some(m) = mod_opt {
            if !dev.is_null() && m != VK_NULL_HANDLE {
                vkDestroyShaderModule(dev, m, null());
            }
        }
    }
}

static PIPE_COMPILE_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static SLOW_PIPE_LOGS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Counts a newly created pipeline, so `maybe_save_pipeline_cache` writes the Vulkan pipeline
/// cache to the SD card (it saves only once pipelines were created), and logs slow compiles.
/// The caller holds the shim lock, so compile time here stalls every other game thread.
fn note_pipe_created(kind: &str, t0: u64) {
    use core::sync::atomic::Ordering;
    let us = crate::ovk_vk::pipe_record::note_compile(kind == "compute", t0);
    let n = crate::ovk_vk::init::PIPES_CREATED_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    crate::ovk_vk::init::LAST_PIPE_CREATE_FRAME.store(crate::ovk_vk::present::present_count(), Ordering::Relaxed);
    let total = PIPE_COMPILE_US.fetch_add(us, Ordering::Relaxed) + us;
    if (us >= 50_000 && SLOW_PIPE_LOGS.fetch_add(1, Ordering::Relaxed) < 16) || n.is_multiple_of(100) {
        log_rust_locked(format_args!(
            "[ouncevk] pipe #{n} {kind} compiled in {} ms (total {} ms)",
            us / 1000,
            total / 1000
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vk_ffi::{
        VK_PRIMITIVE_TOPOLOGY_LINE_LIST, VK_PRIMITIVE_TOPOLOGY_POINT_LIST, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
    };

    #[test]
    fn smash_shadow_moments_keep_the_requested_white_border() {
        let p = NvnSamplerParams {
            min_filter: 5,
            mag_filter: 1,
            wrap_s: 5,
            wrap_t: 5,
            wrap_r: 5,
            border: [1.0; 4],
            ..Default::default()
        };
        let info = sampler_create_info(&p);
        assert_eq!(info.addressModeU, crate::vk_ffi::VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER);
        assert_eq!(info.borderColor, crate::vk_ffi::VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE);
        assert!(depth_border_variant(&p).is_none());
        let depth = NvnSamplerParams { min_filter: 2, mag_filter: 0, border: [1.0, 0.0, 0.0, 0.0], ..p };
        let far = depth_border_variant(&depth).unwrap();
        assert_eq!(sampler_create_info(&far).borderColor, crate::vk_ffi::VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE);
        assert_eq!(sampler_create_info(&depth).borderColor, crate::vk_ffi::VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK);
        let black = NvnSamplerParams { border: [0.0, 0.0, 0.0, 1.0], ..p };
        assert_eq!(sampler_create_info(&black).borderColor, crate::vk_ffi::VK_BORDER_COLOR_FLOAT_OPAQUE_BLACK);
    }

    #[test]
    fn sampler_lod_clamp_preserves_single_mip_ranges_and_non_mipmapped_filters() {
        let base = NvnSamplerParams { min_filter: 5, mag_filter: 1, ..Default::default() };

        let single_zero = NvnSamplerParams { lod_min: 0.0, lod_max: 0.0, ..base };
        let info0 = sampler_create_info(&single_zero);
        assert_eq!((info0.minLod, info0.maxLod), (0.0, 0.0));

        let single_mip2 = NvnSamplerParams { lod_min: 2.0, lod_max: 2.0, ..base };
        let info2 = sampler_create_info(&single_mip2);
        assert_eq!((info2.minLod, info2.maxLod), (2.0, 2.0));

        let inverted = NvnSamplerParams { lod_min: 3.0, lod_max: 1.0, ..base };
        let info_inv = sampler_create_info(&inverted);
        assert_eq!((info_inv.minLod, info_inv.maxLod), (3.0, 3.0));

        let mip_range = NvnSamplerParams { lod_min: 0.0, lod_max: 15.0, ..base };
        let info_range = sampler_create_info(&mip_range);
        assert_eq!((info_range.minLod, info_range.maxLod), (0.0, 15.0));

        for min_filter in [0u8, 1u8] {
            let non_mip = NvnSamplerParams { min_filter, lod_min: 0.0, lod_max: 15.0, ..base };
            let info_nm = sampler_create_info(&non_mip);
            assert_eq!((info_nm.minLod, info_nm.maxLod), (0.0, 0.25));
        }
    }

    #[test]
    fn gfx_dynamic_states_leave_out_depth_bounds_without_the_feature() {
        // The host has no device, so depth bounds & extended dynamic state are not available.
        let (states, n) = gfx_dynamic_states();
        assert_eq!(
            &states[..n],
            &[
                VK_DYNAMIC_STATE_VIEWPORT,
                VK_DYNAMIC_STATE_SCISSOR,
                VK_DYNAMIC_STATE_DEPTH_BIAS,
                VK_DYNAMIC_STATE_BLEND_CONSTANTS,
                VK_DYNAMIC_STATE_STENCIL_COMPARE_MASK,
                VK_DYNAMIC_STATE_STENCIL_WRITE_MASK,
                VK_DYNAMIC_STATE_STENCIL_REFERENCE,
            ]
        );
        assert!(n + 2 + 7 <= MAX_GFX_DYNAMIC_STATES, "room for depth bounds and extended dynamic states");
    }

    #[test]
    fn build_gfx_pipe_key_ignores_dynamic_depth_bias_values() {
        let mut vs = CachedShader::default();
        vs.hash = [1, 2, 3, 4, 5, 6, 7, 8];
        let mut st = OvkReplayState::new();
        st.poly = 0xf6;
        st.depth_bias_units = 1.0;
        st.depth_bias_factor = 0.5;
        st.depth_bias_clamp = 0.1;
        let (k1, h1) = build_gfx_pipe_key(&vs, None, None, 1 as VkRenderPass, &st, 4, 1, false, 0);

        st.depth_bias_units = 3.5;
        st.depth_bias_factor = 1.25;
        st.depth_bias_clamp = 0.25;
        let (k2, h2) = build_gfx_pipe_key(&vs, None, None, 1 as VkRenderPass, &st, 4, 1, false, 0);
        assert!(k1 == k2);
        assert_eq!(h1, h2);
        assert_eq!(k1.depth_bias_bits, [0; 3]);
    }

    #[test]
    fn pipe_extra_state_primitive_restart_only_for_strips_and_fans() {
        let mut st = OvkReplayState::new();
        st.prim_restart = true;
        st.rasterizer_discard = true;
        st.depth_clamp = true;
        st.poly |= 4 << 5;
        st.depth_bias_factor = 1.5;
        st.depth_bias_units = 2.0;
        st.depth_bias_clamp = 0.25;

        for strip_topo in [
            VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP,
            VK_PRIMITIVE_TOPOLOGY_LINE_STRIP,
            VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN,
            VK_PRIMITIVE_TOPOLOGY_LINE_STRIP_WITH_ADJACENCY,
            VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP_WITH_ADJACENCY,
        ] {
            let (pr, db, flags, bits) = compute_pipe_extra_state(strip_topo, &st);
            assert!(pr);
            assert!(db);
            assert_eq!(flags, 0b1111);
            assert_eq!(bits, [1.5f32.to_bits(), 2.0f32.to_bits(), 0.25f32.to_bits()]);
        }

        for list_topo in
            [VK_PRIMITIVE_TOPOLOGY_POINT_LIST, VK_PRIMITIVE_TOPOLOGY_LINE_LIST, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST]
        {
            let (pr, db, flags, _) = compute_pipe_extra_state(list_topo, &st);
            assert!(!pr, "primitive restart must be disabled for list topology {}", list_topo);
            assert!(db);
            assert_eq!(flags, 0b1011);
        }
    }

    #[test]
    fn pipe_extra_state_depth_bias_requires_polygon_offset_enable() {
        let mut st = OvkReplayState::new();
        st.depth_bias_units = 999999.0;

        // Default poly (0x14 = FILL, offset_enables=0) and 0x16 (FILL, offset_enables=0) disable bias.
        for poly in [st.poly, 0x16u32] {
            st.poly = poly;
            let (_, db, flags, bits) = compute_pipe_extra_state(VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, &st);
            assert!(!db);
            assert_eq!(flags & 0b1000, 0);
            assert_eq!(bits, [0; 3]);
        }

        // Enabling polygon offset (0xf6 = FILL, offset_enables=7) activates bias.
        st.poly = 0xf6;
        let (_, db, flags, bits) = compute_pipe_extra_state(VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, &st);
        assert!(db);
        assert_ne!(flags & 0b1000, 0);
        assert_eq!(bits, [0, 999999.0f32.to_bits(), 0]);

        // Mode-specific gating: POINT (0)->bit 0 (1), LINE (1)->bit 1 (2), FILL (2)->bit 2 (4).
        for (mode, req_bit) in [(0u32, 1u32), (1, 2), (2, 4)] {
            for enables in 0..8u32 {
                st.poly = (mode << 3) | (enables << 5);
                let (_, db, _, _) = compute_pipe_extra_state(VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, &st);
                assert_eq!(db, (enables & req_bit) != 0, "mode={mode} enables={enables}");
            }
        }

        // Zero factor/units/clamp with offset_enables=7 keeps depth_bias disabled.
        st.poly = 0xf6;
        st.depth_bias_factor = 0.0;
        st.depth_bias_units = 0.0;
        st.depth_bias_clamp = 0.0;
        let (_, db, flags, bits) = compute_pipe_extra_state(VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, &st);
        assert!(!db);
        assert_eq!(flags & 0b1000, 0);
        assert_eq!(bits, [0; 3]);
    }

    #[test]
    fn gfx_pipeline_hash_table_finds_all_entries_across_rehashes_and_collisions() {
        let mut pipelines = Vec::new();
        let mut buckets = Vec::new();
        for i in 0..3200u32 {
            let mut key = OvkPipeKey::default();
            key.rp = (i + 1) as VkRenderPass;
            key.vs_hash = [i as u8, (i >> 8) as u8, 1, 2, 3, 4, 5, 6];
            key.topo = i % 7;
            // Force periodic hash collisions while keeping keys distinct.
            let key_hash = if i % 16 == 0 { 0xCAFE_BABE_1234_5678 } else { hash_pipe_key(&key) };
            let pipe = (0x1000_0000usize + i as usize) as VkPipeline;
            let layout = (0x2000_0000usize + i as usize) as VkPipelineLayout;
            insert_gfx_pipe(&mut pipelines, &mut buckets, CachedPipeline { key, key_hash, layout, pipe });
        }
        assert!(buckets.len().is_power_of_two() && buckets.len() >= 8192);
        for i in 0..3200u32 {
            let mut key = OvkPipeKey::default();
            key.rp = (i + 1) as VkRenderPass;
            key.vs_hash = [i as u8, (i >> 8) as u8, 1, 2, 3, 4, 5, 6];
            key.topo = i % 7;
            let key_hash = if i % 16 == 0 { 0xCAFE_BABE_1234_5678 } else { hash_pipe_key(&key) };
            let expected_pipe = (0x1000_0000usize + i as usize) as VkPipeline;
            let expected_layout = (0x2000_0000usize + i as usize) as VkPipelineLayout;
            assert_eq!(lookup_gfx_pipe(&pipelines, &buckets, &key, key_hash), Some((expected_pipe, expected_layout)));
        }
        let mut miss = OvkPipeKey::default();
        miss.rp = 99999 as VkRenderPass;
        assert_eq!(lookup_gfx_pipe(&pipelines, &buckets, &miss, hash_pipe_key(&miss)), None);
        assert_eq!(lookup_gfx_pipe(&pipelines, &buckets, &miss, 0xCAFE_BABE_1234_5678), None);
    }

    #[test]
    fn pipe_key_ignores_unused_attrib_and_stream_tail() {
        let mut a = OvkPipeKey::default();
        a.rp = 7 as VkRenderPass;
        a.vs_hash = [1, 2, 3, 4, 5, 6, 7, 8];
        a.vtx_attrib_count = 2;
        a.vtx_attribs[0] = 0x1111;
        a.vtx_attribs[1] = 0x2222;
        a.vtx_attribs[5] = 0xAAAA_BBBB;
        a.vtx_stream_count = 1;
        a.vtx_streams[0] = 0x3333;
        a.vtx_streams[4] = 0xCCCC_DDDD;

        let mut b = a.clone();
        b.vtx_attribs[5] = 0x9999_8888;
        b.vtx_streams[4] = 0x7777_6666;
        assert!(a == b);
        assert_eq!(hash_pipe_key(&a), hash_pipe_key(&b));

        b.vtx_attribs[1] = 0x9999;
        assert!(a != b);
    }

    #[test]
    fn rp_key_eq_distinguishes_color_sampled_mask() {
        let a = OvkRpKey {
            color_fmts: [44, 0, 0, 0, 0, 0, 0, 0],
            color_load: [VK_ATTACHMENT_LOAD_OP_LOAD; OVK_MAX_COLOR_TARGETS],
            color_layers: [1; OVK_MAX_COLOR_TARGETS],
            color_sampled_mask: 0,
            num_colors: 1,
            depth_fmt: 0,
            has_depth: false,
            has_stencil: false,
            depth_load: VK_ATTACHMENT_LOAD_OP_LOAD,
            stencil_load: VK_ATTACHMENT_LOAD_OP_LOAD,
            depth_layout: 0,
        };
        let mut b = a.clone();
        assert!(rp_key_eq(&a, &b));
        b.color_sampled_mask = 1;
        assert!(!rp_key_eq(&a, &b));
    }

    #[test]
    fn sparse_color_attachments_preserve_slots_with_unused() {
        let sparse = OvkRpKey {
            color_fmts: [0, 13, 0, 0, 0, 0, 0, 0],
            color_load: [VK_ATTACHMENT_LOAD_OP_LOAD; OVK_MAX_COLOR_TARGETS],
            color_layers: [1; OVK_MAX_COLOR_TARGETS],
            color_sampled_mask: 0,
            num_colors: 2,
            depth_fmt: 0,
            has_depth: false,
            has_stencil: false,
            depth_load: VK_ATTACHMENT_LOAD_OP_LOAD,
            stencil_load: VK_ATTACHMENT_LOAD_OP_LOAD,
            depth_layout: 0,
        };
        let mut atts = [VkAttachmentDescription::default(); OVK_MAX_COLOR_TARGETS + 1];
        let mut refs = [VkAttachmentReference::default(); OVK_MAX_COLOR_TARGETS];
        let cnt = build_color_attachments(&sparse, &mut atts, &mut refs);
        assert_eq!(cnt, 1);
        assert_eq!(refs[0].attachment, VK_ATTACHMENT_UNUSED);
        assert_eq!(refs[0].layout, VK_IMAGE_LAYOUT_UNDEFINED);
        assert_eq!(refs[1].attachment, 0);
        assert_eq!(refs[1].layout, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        assert_eq!(atts[0].format, 13);

        let dense = OvkRpKey { color_fmts: [13, 0, 0, 0, 0, 0, 0, 0], num_colors: 1, ..sparse.clone() };
        assert!(!rp_key_eq(&sparse, &dense));
    }

    #[test]
    fn fb_and_rp_bucket_lookup_and_rebuild() {
        let rp_a = OvkRpKey {
            color_fmts: [37, 0, 0, 0, 0, 0, 0, 0],
            color_load: [VK_ATTACHMENT_LOAD_OP_LOAD; OVK_MAX_COLOR_TARGETS],
            color_layers: [1; OVK_MAX_COLOR_TARGETS],
            color_sampled_mask: 0,
            num_colors: 1,
            depth_fmt: 0,
            has_depth: false,
            has_stencil: false,
            depth_load: VK_ATTACHMENT_LOAD_OP_LOAD,
            stencil_load: VK_ATTACHMENT_LOAD_OP_LOAD,
            depth_layout: 0,
        };
        let rp_b = OvkRpKey { color_fmts: [44, 0, 0, 0, 0, 0, 0, 0], ..rp_a.clone() };
        let mut rps = Vec::new();
        let mut rp_buckets = Vec::new();
        insert_rp(&mut rps, &mut rp_buckets, rp_a.clone(), hash_rp_key(&rp_a), 101);
        insert_rp(&mut rps, &mut rp_buckets, rp_b.clone(), hash_rp_key(&rp_b), 202);
        assert_eq!(lookup_rp(&rps, &rp_buckets, &rp_a, hash_rp_key(&rp_a)), Some(101));
        assert_eq!(lookup_rp(&rps, &rp_buckets, &rp_b, hash_rp_key(&rp_b)), Some(202));

        let fb_a =
            OvkFbKey { rp: 101, views: [0x11, 0, 0, 0, 0, 0, 0, 0, 0], num_views: 1, w: 1280, h: 720, layers: 1 };
        let fb_b = OvkFbKey { views: [0x22, 0, 0, 0, 0, 0, 0, 0, 0], ..fb_a.clone() };
        let fb_c = OvkFbKey { views: [0x33, 0, 0, 0, 0, 0, 0, 0, 0], ..fb_a.clone() };
        let mut fbs = Vec::new();
        let mut fb_buckets = Vec::new();
        insert_fb(&mut fbs, &mut fb_buckets, fb_a.clone(), hash_fb_key(&fb_a), 1);
        insert_fb(&mut fbs, &mut fb_buckets, fb_b.clone(), hash_fb_key(&fb_b), 2);
        insert_fb(&mut fbs, &mut fb_buckets, fb_c.clone(), hash_fb_key(&fb_c), 3);
        assert_eq!(lookup_fb(&fbs, &fb_buckets, &fb_b, hash_fb_key(&fb_b)), Some(2));
        // Simulate swap_remove invalidation of index 0 and bucket rebuild.
        fbs.swap_remove(0);
        rebuild_fb_buckets(&mut fbs, &mut fb_buckets);
        assert_eq!(lookup_fb(&fbs, &fb_buckets, &fb_a, hash_fb_key(&fb_a)), None);
        assert_eq!(lookup_fb(&fbs, &fb_buckets, &fb_b, hash_fb_key(&fb_b)), Some(2));
        assert_eq!(lookup_fb(&fbs, &fb_buckets, &fb_c, hash_fb_key(&fb_c)), Some(3));
    }
}
