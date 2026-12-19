#![allow(dead_code, non_snake_case)]

use alloc::vec::Vec;
use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::ovk_vk::shader_writes;

use kanso_vk::bitpack::{ovk_unpack32, ovk_unpack64};
use kanso_vk::cmd_ir::{
    map_nvn_stage_slot, OvkCmd, OvkReplayState, OVK_MAX_COLOR_TARGETS, OVK_MAX_IMG_BINDS, OVK_MAX_SEP_SAMP,
    OVK_MAX_SSBOS, OVK_MAX_TEX_BINDS, OVK_MAX_UBOS, OVK_MAX_VTX_ATTRIBS, OVK_MAX_VTX_STREAMS, OVK_UPLOAD_CAP,
};
use kanso_vk::nvn_shadow::OVK_VIEW_HAS_TARGET;
use kanso_vk::origin::{
    compute_scissor, compute_viewport, console_rows, plan_3d_slice_draws, scissor_origin, select_3d_rt_view_type,
    ViewType3D, ViewportInput, WindowOriginMode,
};
use kanso_vk::pass::{select_storage_image_view, StorageImageViewChoice};
#[cfg(test)]
use kanso_vk::pipe::{
    expand_quad_indices_non_indexed, expand_quad_indices_u16, expand_quad_indices_u32, expand_quad_indices_u8,
};
use kanso_vk::spv::{
    desc_type_for_kind, ShaderBindingRecord, TexSlot, UboSamplerSource, UboTexRef, EXPECTED_VIEW_ANY,
    EXPECTED_VIEW_CUBE, MAX_SHADER_BINDINGS, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
    VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, VK_DESCRIPTOR_TYPE_SAMPLER, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
    VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
    VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC, VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER,
};

use crate::ovk_nvn::{ovk_cpu_ptr_range, ovk_find_program, ovk_find_texture, NVN_TABLES, OVK_VK};
use crate::ovk_types::{
    BoundDescEntry, CachedShader, OuncePool, OunceProgram, OunceTexture, OvkFbKey, OvkRpKey, OvkSubmitCtx, PbufLookup,
    PendingCompressedRtCopy,
};
use crate::ovk_vk::core::{
    alloc_const_buf_locked, alloc_upload_sc_locked, bump_persistent_buf_epoch, cmd_barrier_image_general_sync,
    current_persistent_buf_epoch, current_slice_epoch, current_upload_remaining, ensure_pool_vk_buffer,
    find_pool_range_for_gpu, find_pool_range_for_gpu_cached, flush_ubo_shadow_range, flush_work_cmd_locked,
    invalidate_static_buf_range, try_bind_persistent_buf_locked, upload_buf_handle, upload_ptr_base,
    upload_slice_cached_locked, PersistentBufResult,
};
use crate::ovk_vk::pipe::{
    get_or_create_compute_pipe_locked, get_or_create_fb_locked, get_or_create_gfx_pipe_locked,
    get_or_create_gfx_pipe_with_key_locked, get_or_create_render_pass_locked, samplers_for_slot,
};
use crate::ovk_vk::pipe_record::{note_rp_drop, note_stage_missing, note_unresolved_in};
use crate::ovk_vk::tex::{
    cmd_transition_tex, cmd_transition_tex_batch, ensure_texture_locked, get_or_create_3d_layered_rt_view_locked,
    get_or_create_3d_slice_view_locked, get_or_create_compressed_rt_proxy_locked, get_or_create_cube_view_locked,
    get_or_create_layered_rt_view_fmt_locked, get_or_create_layered_rt_view_locked, get_or_create_rt_view_fmt_locked,
    get_or_create_rt_view_locked, get_slot_view_locked, nvn_target_to_vk_view_type, plan_compressed_rt_proxy,
    resolve_uncompressed_rt_vk_format, set_compressed_rt_proxy_layout_locked, sync_buffer_tex_aliases_locked,
    tex_layer_count, texel_buffer_view_for_submit_locked, upload_from_pool_locked, vk_tex_dims,
};
use crate::shims::core::log_rust_locked;
use crate::shims::diag::{clear_ovk_abort_ctx, set_ovk_abort_ctx, set_ovk_abort_ctx_fmt};
use crate::vk_ffi::{
    vkAllocateDescriptorSets, vkCmdBeginRenderPass, vkCmdBindDescriptorSets, vkCmdBindIndexBuffer, vkCmdBindPipeline,
    vkCmdBindVertexBuffers, vkCmdBlitImage, vkCmdCopyImage, vkCmdDispatch, vkCmdDispatchIndirect, vkCmdDraw,
    vkCmdDrawIndexed, vkCmdDrawIndexedIndirect, vkCmdDrawIndirect, vkCmdEndRenderPass, vkCmdPipelineBarrier,
    vkCmdSetBlendConstants, vkCmdSetDepthBias, vkCmdSetScissor, vkCmdSetStencilCompareMask, vkCmdSetStencilReference,
    vkCmdSetStencilWriteMask, vkCmdSetViewport, vkUpdateDescriptorSets, VkBuffer, VkBufferView, VkClearValue,
    VkDescriptorBufferInfo, VkDescriptorImageInfo, VkDescriptorSet, VkDescriptorSetAllocateInfo, VkExtent2D,
    VkExtent3D, VkImageBlit, VkImageCopy, VkImageLayout, VkImageSubresourceLayers, VkMemoryBarrier, VkOffset2D,
    VkOffset3D, VkPipeline, VkPipelineLayout, VkRect2D, VkRenderPassBeginInfo, VkSampler, VkViewport,
    VkWriteDescriptorSet, VK_ACCESS_HOST_READ_BIT, VK_ACCESS_INDEX_READ_BIT, VK_ACCESS_INDIRECT_COMMAND_READ_BIT,
    VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
    VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT, VK_ATTACHMENT_LOAD_OP_LOAD, VK_FILTER_LINEAR, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_VIEW_TYPE_CUBE,
    VK_IMAGE_VIEW_TYPE_CUBE_ARRAY, VK_INDEX_TYPE_UINT16, VK_INDEX_TYPE_UINT32, VK_NULL_HANDLE,
    VK_PIPELINE_BIND_POINT_COMPUTE, VK_PIPELINE_BIND_POINT_GRAPHICS, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
    VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT,
    VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, VK_PIPELINE_STAGE_GEOMETRY_SHADER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
    VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_VERTEX_INPUT_BIT, VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
    VK_STENCIL_FACE_BACK_BIT, VK_STENCIL_FACE_FRONT_BIT, VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_MEMORY_BARRIER, VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
    VK_SUBPASS_CONTENTS_INLINE, VK_SUCCESS,
};
use kanso_vk::pipe_gaps::{GapEvent, STAGE_COMPUTE, STAGE_FRAGMENT, STAGE_GEOMETRY, STAGE_VERTEX};
use kanso_vk::target_layers::{bound_layers, pass_layers, single_layer};
use kanso_vk::trace_chan::Channel;

static TEXEL_BUF_DRAWS: AtomicU32 = AtomicU32::new(0);
static RO_DEPTH_SAMPLE_DRAWS: AtomicU32 = AtomicU32::new(0);
static SUPPORT_BUF_BINDS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub(crate) fn texel_buf_draws_seen() -> u32 {
    TEXEL_BUF_DRAWS.load(Ordering::Relaxed)
}

pub(crate) fn ro_depth_sample_draws_seen() -> u32 {
    RO_DEPTH_SAMPLE_DRAWS.load(Ordering::Relaxed)
}

pub(crate) fn support_buf_binds_seen() -> u64 {
    SUPPORT_BUF_BINDS.load(Ordering::Relaxed)
}

#[inline(always)]
fn effective_ubo_upload_size(usz: usize, max_read: usize) -> usize {
    let capped = usz.min(65536);
    if max_read > 0 && max_read < capped {
        crate::ovk_vk::core::align_up_usize(max_read, 256).min(capped)
    } else {
        capped
    }
}

#[inline]
fn align_u32(v: u32, a: u32) -> u32 {
    (v + a - 1) & !(a - 1)
}

pub(crate) unsafe fn resolve_tex_handle(
    handle: u64,
    out_slot_idx: Option<&mut Option<usize>>,
    out_sampler: Option<&mut VkSampler>,
) -> *mut OunceTexture {
    let tid = (handle & 0xFFFF_FFFF) as usize;
    let tbl = NVN_TABLES.lock();
    let slot = tbl.tex_slots.get(tid);
    if let Some(osi) = out_slot_idx {
        *osi = slot.map(|_| tid);
    }
    let tex = slot.map_or(null_mut(), |s| s.tex);
    if let Some(os) = out_sampler {
        // Registered combined handles normally have both objects ready. Resolve them under
        // one table lock; the fallback can create a Vulkan sampler, so it must run unlocked.
        let sid = handle >> 32;
        if let Some(s) = tbl.samp_slots.get(sid as usize).filter(|s| s.has_sampler && s.sampler != VK_NULL_HANDLE) {
            *os = if s.depth_sampler != VK_NULL_HANDLE && uses_depth_aspect(tex) { s.depth_sampler } else { s.sampler };
        } else {
            let depth = uses_depth_aspect(tex);
            drop(tbl);
            *os = resolve_sampler(sid, depth);
        }
    }
    tex
}

pub(crate) unsafe fn resolve_sep_tex_handle(
    handle: u64,
    out_slot_idx: Option<&mut Option<usize>>,
) -> *mut OunceTexture {
    let tid = (handle & 0xFFFF_FFFF) as usize;
    let tbl = NVN_TABLES.lock();
    let Some(slot) = tbl.tex_slots.get(tid) else {
        if let Some(osi) = out_slot_idx {
            *osi = None;
        }
        return null_mut();
    };
    if let Some(osi) = out_slot_idx {
        *osi = Some(tid);
    }
    slot.tex
}

unsafe fn read_ubo_u32(st: &OvkReplayState, ns: usize, ubo_slot: usize, byte_off: u32) -> Option<u32> {
    if ubo_slot >= OVK_MAX_UBOS {
        return None;
    }
    let base = st.ubo_addr[ns][ubo_slot];
    if base == 0 {
        return None;
    }
    let size = st.ubo_size[ns][ubo_slot];
    if size != 0 && u64::from(byte_off).saturating_add(4) > size {
        return None;
    }
    let addr = base.wrapping_add(u64::from(byte_off));
    if let Some(val) = crate::ovk_vk::core::read_ubo_shadow_u32(addr) {
        return Some(val);
    }
    let mut avail = 0usize;
    let ptr = ovk_cpu_ptr_range(addr, &mut avail);
    if !ptr.is_null() && avail >= 4 {
        Some(core::ptr::read_unaligned(ptr as *const u32))
    } else {
        None
    }
}

unsafe fn resolve_ubo_tex_handle(
    st: &OvkReplayState,
    ns: usize,
    u: UboTexRef,
    need_sampler: bool,
) -> Option<(u64, bool)> {
    let raw_tex = read_ubo_u32(st, ns, u.ubo_slot as usize, u.byte_off)?;
    let tid = u64::from((raw_tex & 0xF_FFFF).wrapping_add(st.tex_pool_base));
    if !need_sampler {
        return Some((tid, false));
    }
    match u.sampler {
        UboSamplerSource::Combined => {
            let sid = u64::from(((raw_tex >> 20) & 0xFFF).wrapping_add(st.samp_pool_base));
            Some((tid | (sid << 32), true))
        }
        UboSamplerSource::ConstId(id) => {
            let sid = u64::from(u32::from(id).wrapping_add(st.samp_pool_base));
            Some((tid | (sid << 32), true))
        }
        UboSamplerSource::C2SepSlot(sl) => {
            let sl = sl as usize;
            if sl < OVK_MAX_SEP_SAMP && st.sep_samp_bound[ns][sl] {
                Some((tid | (st.sep_samp_handle[ns][sl] << 32), true))
            } else {
                Some((tid, false))
            }
        }
        UboSamplerSource::Ubo { slot, byte_off } => {
            if let Some(raw_s) = read_ubo_u32(st, ns, slot as usize, byte_off) {
                let sid = u64::from(((raw_s >> 20) & 0xFFF).wrapping_add(st.samp_pool_base));
                Some((tid | (sid << 32), true))
            } else {
                Some((tid, false))
            }
        }
    }
}

unsafe fn resolve_ubo_sampler_handle(st: &OvkReplayState, ns: usize, u: UboTexRef) -> Option<u64> {
    match u.sampler {
        UboSamplerSource::Combined => read_ubo_u32(st, ns, u.ubo_slot as usize, u.byte_off)
            .map(|raw| u64::from(((raw >> 20) & 0xFFF).wrapping_add(st.samp_pool_base))),
        UboSamplerSource::Ubo { slot, byte_off } => read_ubo_u32(st, ns, slot as usize, byte_off)
            .map(|raw| u64::from(((raw >> 20) & 0xFFF).wrapping_add(st.samp_pool_base))),
        UboSamplerSource::ConstId(id) => Some(u64::from(u32::from(id).wrapping_add(st.samp_pool_base))),
        UboSamplerSource::C2SepSlot(sl) => {
            let sl = sl as usize;
            (sl < OVK_MAX_SEP_SAMP && st.sep_samp_bound[ns][sl]).then(|| st.sep_samp_handle[ns][sl])
        }
    }
}

/// Assemble the two pool indices before touching the tables. Separate bindings (Octopath II),
/// combined handles (Smash), and UBO-bindless handles (Jamboree) can then use the same single-lock lookup.
unsafe fn sampled_handle(st: &OvkReplayState, ns: usize, b: &ShaderBindingRecord) -> Option<(u64, bool)> {
    let (handle, combined) = match b.tex_slot() {
        TexSlot::Separate(i) if st.sep_tex_bound[ns][i] => (st.sep_tex_handle[ns][i] & 0xffff_ffff, false),
        TexSlot::Combined(i) if st.tex_bound[ns][i] => (st.tex_handle[ns][i], true),
        TexSlot::None => {
            if let Some(u) = b.ubo_tex {
                return resolve_ubo_tex_handle(st, ns, u, b.kind != 2);
            }
            return None;
        }
        _ => return None,
    };
    if b.kind == 2 {
        return Some((handle, false));
    }
    if let Some(i) = b.sep_sampler_index().filter(|&i| st.sep_samp_bound[ns][i]) {
        return Some(((handle & 0xffff_ffff) | (st.sep_samp_handle[ns][i] << 32), true));
    }
    Some((handle, combined))
}

/// The texture that binding `b` of the shader in stage slot `ns` reads, or null when no texture is bound
/// to the slot the record names. With `with_image` the storage images come first (the slot of the record
/// is then an image slot). `out_sampler` gets the sampler of a texture that is bound together with one.
pub(crate) unsafe fn bound_texture(
    st: &OvkReplayState,
    ns: usize,
    b: &ShaderBindingRecord,
    with_image: bool,
    mut out_slot_idx: Option<&mut Option<usize>>,
    out_sampler: Option<&mut VkSampler>,
) -> *mut OunceTexture {
    if with_image && b.nvn_slot >= 0 {
        let slot = b.nvn_slot as usize;
        if slot < OVK_MAX_IMG_BINDS && st.img_bound[ns][slot] {
            let t = resolve_sep_tex_handle(st.img_handle[ns][slot], out_slot_idx.as_deref_mut());
            if !t.is_null() {
                return t;
            }
        }
    }
    match b.tex_slot() {
        TexSlot::Separate(i) if st.sep_tex_bound[ns][i] => {
            resolve_sep_tex_handle(st.sep_tex_handle[ns][i], out_slot_idx)
        }
        TexSlot::Combined(i) if st.tex_bound[ns][i] => {
            resolve_tex_handle(st.tex_handle[ns][i], out_slot_idx, out_sampler)
        }
        TexSlot::None => {
            if let Some(u) = b.ubo_tex {
                if let Some((handle, has_sampler)) =
                    resolve_ubo_tex_handle(st, ns, u, !with_image && out_sampler.is_some())
                {
                    return if has_sampler {
                        resolve_tex_handle(handle, out_slot_idx, out_sampler)
                    } else {
                        resolve_sep_tex_handle(handle, out_slot_idx)
                    };
                }
            }
            null_mut()
        }
        _ => null_mut(),
    }
}

unsafe fn uses_depth_aspect(tex: *const OunceTexture) -> bool {
    !tex.is_null() && (*tex).is_depth && !((*tex).has_stencil && (*tex).depth_stencil_mode == 1)
}

unsafe fn resolve_sampled_tex_single_lock(
    handle: u64,
    need_sampler: bool,
    default_sampler: VkSampler,
) -> (*mut OunceTexture, Option<usize>, bool, crate::vk_ffi::VkImageView, VkSampler) {
    let tid = (handle & 0xFFFF_FFFF) as usize;
    let sid = handle >> 32;
    let (tex, slot_idx, has_view, slot_view, cached_smp) = {
        let tbl = NVN_TABLES.lock();
        let slot = tbl.tex_slots.get(tid);
        let tex = slot.map_or(null_mut(), |s| s.tex);
        let has_view = slot.is_some_and(|s| s.has_view);
        let slot_view = slot.map_or(VK_NULL_HANDLE, |s| s.vk_view);
        let cached_smp = if need_sampler {
            let depth = uses_depth_aspect(tex);
            tbl.samp_slots.get(sid as usize).filter(|s| s.has_sampler && s.sampler != VK_NULL_HANDLE).map(|s| {
                if depth && s.depth_sampler != VK_NULL_HANDLE {
                    s.depth_sampler
                } else {
                    s.sampler
                }
            })
        } else {
            Some(default_sampler)
        };
        (tex, slot.map(|_| tid), has_view, slot_view, cached_smp)
    };
    let smp = match cached_smp {
        Some(s) => s,
        None => resolve_sampler(sid, uses_depth_aspect(tex)),
    };
    (tex, slot_idx, has_view, slot_view, smp)
}

pub(crate) unsafe fn resolve_sep_samp_handle(handle: u64) -> VkSampler {
    resolve_sampler(handle, false)
}

unsafe fn resolve_sampler(handle: u64, depth: bool) -> VkSampler {
    let sid = (handle & 0xFFFF_FFFF) as usize;
    let (has_sampler, params, cached) = {
        let tbl = NVN_TABLES.lock();
        match tbl.samp_slots.get(sid) {
            Some(s) => (
                s.has_sampler,
                s.params,
                if depth && s.depth_sampler != VK_NULL_HANDLE { s.depth_sampler } else { s.sampler },
            ),
            None => (false, Default::default(), VK_NULL_HANDLE),
        }
    };
    if !has_sampler {
        return OVK_VK.lock().dummy_sampler;
    }
    if cached != VK_NULL_HANDLE {
        return cached;
    }
    let (smp, depth_smp) = samplers_for_slot(&params);
    let mut tbl = NVN_TABLES.lock();
    if let Some(s) = tbl.samp_slots.get_mut(sid).filter(|s| s.params == params && s.has_sampler) {
        s.sampler = smp;
        s.depth_sampler = depth_smp;
    }
    if depth && depth_smp != VK_NULL_HANDLE {
        depth_smp
    } else {
        smp
    }
}

#[inline]
fn ranges_push<const N: usize>(buf: &mut [(u64, u64); N], len: &mut u8, overflow: &mut bool, start: u64, end: u64) {
    if end <= start {
        return;
    }
    let n = (*len as usize).min(N);
    for r in &mut buf[..n] {
        if r.0 <= end && start <= r.1 {
            r.0 = r.0.min(start);
            r.1 = r.1.max(end);
            return;
        }
    }
    if n < N {
        buf[n] = (start, end);
        *len = (n + 1) as u8;
    } else {
        *overflow = true;
    }
}

#[inline]
fn ranges_overlap(a: &[(u64, u64)], a_ov: bool, b: &[(u64, u64)], b_ov: bool) -> bool {
    if a_ov || b_ov {
        return (!a.is_empty() || a_ov) && (!b.is_empty() || b_ov);
    }
    a.iter().any(|&(s1, e1)| b.iter().any(|&(s2, e2)| s1 < e2 && s2 < e1))
}

#[inline]
fn gfx_storage_barrier_action(
    pending_write_stages: u32,
    pending_read_stages: u32,
    draw_write_stages: u32,
    raw_or_rmw_overlap: bool,
    war_overlap: bool,
) -> Option<bool> {
    let need_raw_or_rmw = pending_write_stages != 0 && raw_or_rmw_overlap;
    let need_war = draw_write_stages != 0 && pending_read_stages != 0 && war_overlap;
    if !need_raw_or_rmw && !need_war {
        return None;
    }
    let vs_only = (pending_write_stages & !VK_PIPELINE_STAGE_VERTEX_SHADER_BIT) == 0
        && (draw_write_stages & !VK_PIPELINE_STAGE_VERTEX_SHADER_BIT) == 0
        && (!need_war || (pending_read_stages & !VK_PIPELINE_STAGE_VERTEX_SHADER_BIT) == 0);
    Some(vs_only)
}

unsafe fn emit_in_rp_vs_storage_barrier_locked(sc: &mut OvkSubmitCtx) {
    if sc.cmd.is_null() {
        return;
    }
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
        dstAccessMask: VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
    };
    vkCmdPipelineBarrier(
        sc.cmd,
        VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
        VK_PIPELINE_STAGE_VERTEX_SHADER_BIT | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
        0,
        1,
        &mb,
        0,
        null(),
        0,
        null(),
    );
    sc.gfx_ssbo_write_stages = 0;
    sc.gfx_ssbo_read_stages = 0;
    sc.gfx_ssbo_written_len = 0;
    sc.gfx_ssbo_written_overflow = false;
    sc.gfx_ssbo_read_len = 0;
    sc.gfx_ssbo_read_overflow = false;
}

pub(crate) unsafe fn emit_full_gfx_storage_barrier_locked(sc: &mut OvkSubmitCtx) {
    if sc.rp_active || sc.cmd.is_null() {
        return;
    }
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
        dstAccessMask: VK_ACCESS_SHADER_READ_BIT
            | VK_ACCESS_SHADER_WRITE_BIT
            | VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT
            | VK_ACCESS_INDEX_READ_BIT
            | VK_ACCESS_INDIRECT_COMMAND_READ_BIT
            | VK_ACCESS_TRANSFER_READ_BIT,
    };
    vkCmdPipelineBarrier(
        sc.cmd,
        VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_ALL_GRAPHICS_BIT
            | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT
            | VK_PIPELINE_STAGE_VERTEX_INPUT_BIT
            | VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT
            | VK_PIPELINE_STAGE_TRANSFER_BIT,
        0,
        1,
        &mb,
        0,
        null(),
        0,
        null(),
    );
    sc.gfx_ssbo_write_stages = 0;
    sc.gfx_ssbo_read_stages = 0;
    sc.gfx_ssbo_written_len = 0;
    sc.gfx_ssbo_written_overflow = false;
    sc.gfx_ssbo_read_len = 0;
    sc.gfx_ssbo_read_overflow = false;
}

#[inline]
unsafe fn emit_pre_draw_storage_barrier_locked(
    sc: &mut OvkSubmitCtx,
    draw_write_stages: u32,
    raw_or_rmw_overlap: bool,
    war_overlap: bool,
) {
    if let Some(vs_only) = gfx_storage_barrier_action(
        sc.gfx_ssbo_write_stages,
        sc.gfx_ssbo_read_stages,
        draw_write_stages,
        raw_or_rmw_overlap,
        war_overlap,
    ) {
        if vs_only && sc.rp_active {
            emit_in_rp_vs_storage_barrier_locked(sc);
        } else if !sc.rp_active {
            emit_full_gfx_storage_barrier_locked(sc);
        }
    }
}

#[inline]
unsafe fn shader_write_stage_bit(s: *const CachedShader, stage_bit: u32) -> u32 {
    if !s.is_null() && (*s).has_writable_storage {
        stage_bit
    } else {
        0
    }
}

pub(crate) unsafe fn end_rp_locked(sc: &mut OvkSubmitCtx) {
    if sc.rp_active {
        let sample_rts = sc.cur_rt_colors;
        let sample_rt_fmts = sc.cur_rt_color_fmts;
        let sample_n = sc.cur_num_colors.min(OVK_MAX_COLOR_TARGETS);
        let sample_slot = sc.slot as u8;
        let was_tf = sc.tf_vk_active;
        if sc.tf_vk_active {
            if !sc.cmd.is_null() {
                let counter = (sc.tf_counter_buf != VK_NULL_HANDLE).then_some((sc.tf_counter_buf, sc.tf_counter_off));
                crate::ovk_vk::xfb::cmd_end_tf(sc.cmd, counter);
            }
            sc.tf_vk_active = false;
            sc.tf_counter_buf = VK_NULL_HANDLE;
            sc.tf_counter_off = 0;
        }
        if !sc.cmd.is_null() {
            vkCmdEndRenderPass(sc.cmd);
            crate::ovk_vk::gpu_prof::on_rp_end(sc.slot, sc.cmd);
        }
        let comp_copies = core::mem::replace(&mut sc.pending_compressed_rt_copies, [None; OVK_MAX_COLOR_TARGETS]);
        if !sc.cmd.is_null() {
            for cp in comp_copies.into_iter().flatten() {
                if cp.dst_tex.is_null() || !(*cp.dst_tex).vk_created || (*cp.dst_tex).vk_img == VK_NULL_HANDLE {
                    continue;
                }
                crate::ovk_vk::core::cmd_barrier_image(
                    sc.cmd,
                    cp.proxy_img,
                    VK_IMAGE_ASPECT_COLOR_BIT,
                    1,
                    cp.layer_count,
                    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                );
                cmd_transition_tex(sc.cmd, cp.dst_tex, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
                let region = VkImageCopy {
                    srcSubresource: VkImageSubresourceLayers {
                        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                        mipLevel: 0,
                        baseArrayLayer: 0,
                        layerCount: cp.layer_count,
                    },
                    srcOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                    dstSubresource: VkImageSubresourceLayers {
                        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                        mipLevel: cp.dst_mip,
                        baseArrayLayer: cp.dst_base_layer,
                        layerCount: cp.layer_count,
                    },
                    dstOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                    extent: VkExtent3D { width: cp.blk_w, height: cp.blk_h, depth: 1 },
                };
                set_ovk_abort_ctx("vkCmdCopyImage(comp_rt_proxy)");
                vkCmdCopyImage(
                    sc.cmd,
                    cp.proxy_img,
                    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                    (*cp.dst_tex).vk_img,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                    1,
                    &region,
                );
                clear_ovk_abort_ctx();
                cmd_transition_tex(sc.cmd, cp.dst_tex, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
                set_compressed_rt_proxy_layout_locked(cp.proxy_idx, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
            }
        }
        sc.rp_active = false;
        sc.rp_count = sc.rp_count.saturating_add(1);
        sc.cur_rp = VK_NULL_HANDLE;
        sc.cur_fb = VK_NULL_HANDLE;
        sc.cur_pipe = VK_NULL_HANDLE;
        sc.cur_pipe_layout = VK_NULL_HANDLE;
        sc.last_pipe = VK_NULL_HANDLE;
        for d in &mut sc.bound_desc {
            d.valid = false;
            d.bound_on_cmd = false;
        }
        sc.cur_dsls = [VK_NULL_HANDLE; 3];
        sc.cur_num_colors = 0;
        sc.cur_rt_colors = [null_mut(); OVK_MAX_COLOR_TARGETS];
        sc.cur_rt_color_handles = [0; OVK_MAX_COLOR_TARGETS];
        sc.cur_rt_color_fmts = [0; OVK_MAX_COLOR_TARGETS];
        sc.cur_color_sampled_mask = 0;
        sc.cur_rt_depth = null_mut();
        sc.cur_rt_depth_handle = 0;
        sc.cur_depth_layout = VK_IMAGE_LAYOUT_UNDEFINED;
        sc.cur_has_depth = false;
        sc.cur_has_stencil = false;
        sc.dyn_vp_set = false;
        sc.dyn_sc_set = false;
        sc.dyn_blend_set = false;
        sc.dyn_stencil_set = false;
        sc.dyn_depth_bias_set = false;
        sc.dyn_eds_set = false;
        sc.last_vp_sc_ver = 0;
        if sc.gfx_ssbo_write_stages != 0 {
            emit_full_gfx_storage_barrier_locked(sc);
        }
        if crate::ovk_vk::diag_frame::is_capturing() && !was_tf {
            for c in 0..sample_n {
                if !sample_rts[c].is_null() {
                    crate::ovk_vk::diag_frame::sample_color_target_locked(
                        sc,
                        sample_rts[c],
                        sample_rt_fmts[c],
                        sample_slot,
                        c,
                    );
                }
            }
        }
    }
}

pub(crate) unsafe fn find_stage_in_prog(prog: *mut OunceProgram, stage: u8) -> Option<(usize, *const CachedShader)> {
    if prog.is_null() {
        return None;
    }
    crate::ovk_vk::shader::resolve_program_shaders_locked(prog);
    let p = &*prog;
    let cnt = (p.stage_count as usize).min(6);
    for s in 0..cnt {
        if p.stage_types[s] == stage && !p.shaders[s].is_null() && (*p.shaders[s]).module != VK_NULL_HANDLE {
            return Some((s, p.shaders[s] as *const CachedShader));
        }
    }
    None
}

pub(crate) unsafe fn find_prog_cached(sc: &mut OvkSubmitCtx, prog_u64: u64) -> *mut OunceProgram {
    if prog_u64 == 0 {
        return null_mut();
    }
    let cur_epoch = crate::ovk_nvn::current_prog_table_epoch();
    if let Some(p) = sc.lookups.as_deref_mut().and_then(|lk| lk.lookup_prog(prog_u64, cur_epoch)) {
        return p;
    }
    let p = ovk_find_program(prog_u64 as usize as *const c_void);
    if !p.is_null() && crate::ovk_nvn::current_prog_table_epoch() == cur_epoch {
        if let Some(lk) = sc.lookups.as_deref_mut() {
            lk.insert_prog(prog_u64, p, cur_epoch);
        }
    }
    p
}

pub(crate) unsafe fn find_prog_stage_cached(
    sc: &mut OvkSubmitCtx,
    prog_u64: u64,
    stage: u8,
) -> Option<(*mut OunceProgram, usize, *const CachedShader)> {
    let prog = find_prog_cached(sc, prog_u64);
    find_stage_in_prog(prog, stage).map(|(s, cs)| (prog, s, cs))
}
pub(crate) unsafe fn find_prog_stage(
    prog_u64: u64,
    stage: u8,
) -> Option<(*mut OunceProgram, usize, *const CachedShader)> {
    if prog_u64 == 0 {
        return None;
    }
    let prog = ovk_find_program(prog_u64 as usize as *const c_void);
    find_stage_in_prog(prog, stage).map(|(s, cs)| (prog, s, cs))
}

unsafe fn prog_ptr_declares_stage(prog: *mut OunceProgram, stage: u8) -> bool {
    if prog.is_null() {
        return false;
    }
    crate::ovk_vk::shader::resolve_program_shaders_locked(prog);
    let p = &*prog;
    let cnt = (p.stage_count as usize).min(6);
    p.stage_types[..cnt].contains(&stage)
}

/// Whether the program `prog_u64` has a stage of type `stage`, with or without a shader for it. `false` for
/// no program.
unsafe fn prog_declares_stage(prog_u64: u64, stage: u8) -> bool {
    if prog_u64 == 0 {
        return false;
    }
    let prog = ovk_find_program(prog_u64 as usize as *const c_void);
    prog_ptr_declares_stage(prog, stage)
}

#[inline]
unsafe fn same_vk_tex(a: *const OunceTexture, b: *const OunceTexture) -> bool {
    core::ptr::eq(a, b) || (!a.is_null() && !b.is_null() && (*a).vk_img != VK_NULL_HANDLE && (*a).vk_img == (*b).vk_img)
}

unsafe fn is_active_color_rt_locked(sc: &OvkSubmitCtx, t: *const OunceTexture) -> bool {
    if !sc.rp_active || t.is_null() {
        return false;
    }
    sc.cur_rt_colors.iter().take(sc.cur_num_colors).any(|&rt| same_vk_tex(rt, t))
}

unsafe fn is_active_depth_rt_locked(sc: &OvkSubmitCtx, t: *const OunceTexture) -> bool {
    sc.rp_active && !t.is_null() && same_vk_tex(sc.cur_rt_depth, t)
}

unsafe fn is_active_rt_locked(sc: &OvkSubmitCtx, t: *const OunceTexture) -> bool {
    is_active_color_rt_locked(sc, t) || is_active_depth_rt_locked(sc, t)
}

unsafe fn bound_tex_slot_ids(
    st: &OvkReplayState,
    ns: usize,
    b: &ShaderBindingRecord,
) -> (Option<usize>, Option<usize>) {
    if b.nvn_slot < 0 {
        if let Some(u) = b.ubo_tex {
            let tid = resolve_ubo_tex_handle(st, ns, u, false).map(|(h, _)| (h & 0xFFFF_FFFF) as usize);
            return if b.kind == 5 { (tid, None) } else { (None, tid) };
        }
        return (None, None);
    }
    let img_tid = if b.kind == 5 {
        let slot = b.nvn_slot as usize;
        (slot < OVK_MAX_IMG_BINDS && st.img_bound[ns][slot]).then(|| (st.img_handle[ns][slot] & 0xFFFF_FFFF) as usize)
    } else {
        None
    };
    let tex_tid = match b.tex_slot() {
        TexSlot::Separate(i) if st.sep_tex_bound[ns][i] => Some((st.sep_tex_handle[ns][i] & 0xFFFF_FFFF) as usize),
        TexSlot::Combined(i) if st.tex_bound[ns][i] => Some((st.tex_handle[ns][i] & 0xFFFF_FFFF) as usize),
        _ => None,
    };
    (img_tid, tex_tid)
}

unsafe fn sync_pool_textures_and_detect_depth_sample_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    shaders: &[Option<*const CachedShader>],
    color_targets: &[*mut OunceTexture],
    depth_target: *const OunceTexture,
) -> (bool, u8) {
    let mut depth_sampled = false;
    let mut color_sampled_mask = 0u8;
    const STACK_CAP: usize = 32;
    let mut items: [MaybeUninit<(Option<usize>, Option<usize>, u8)>; STACK_CAP] =
        [const { MaybeUninit::uninit() }; STACK_CAP];
    let mut n_items = 0usize;
    let mut resolved: [MaybeUninit<(*mut OunceTexture, u8)>; STACK_CAP] = [const { MaybeUninit::uninit() }; STACK_CAP];
    let mut n_resolved = 0usize;
    let mut resolved_tids: [MaybeUninit<(usize, *mut OunceTexture)>; STACK_CAP] =
        [const { MaybeUninit::uninit() }; STACK_CAP];
    let mut n_tid_cache_add = 0usize;
    let mut overflow: Vec<(*mut OunceTexture, u8)> = Vec::new();
    let tex_epoch_snap = crate::ovk_nvn::current_tex_slot_epoch();

    for cs_opt in shaders.iter().flatten() {
        let cs = &**cs_opt;
        if cs.tex_sync_mask == 0 && !cs.has_tex_sync_overflow {
            continue;
        }
        let Some(ns) = map_nvn_stage_slot(cs.stage as i32) else {
            continue;
        };
        let mut process_tex_binding = |bidx: usize| {
            let b = &cs.bindings[bidx];
            let (img_tid, tex_tid) = bound_tex_slot_ids(st, ns, b);
            if img_tid.is_none() && tex_tid.is_none() {
                return;
            }
            let cached_tex = sc.lookups.as_deref_mut().and_then(|lk| {
                img_tid.and_then(|id| lk.lookup_tid_tex(id, tex_epoch_snap)).or_else(|| {
                    if img_tid.is_none() {
                        tex_tid.and_then(|id| lk.lookup_tid_tex(id, tex_epoch_snap))
                    } else {
                        None
                    }
                })
            });
            if let Some(stex) = cached_tex {
                if n_resolved < STACK_CAP {
                    resolved[n_resolved].write((stex, b.kind));
                    n_resolved += 1;
                } else {
                    overflow.push((stex, b.kind));
                }
            } else if n_items < STACK_CAP {
                items[n_items].write((img_tid, tex_tid, b.kind));
                n_items += 1;
            } else {
                let stex = bound_texture(st, ns, b, b.kind == 5, None, None);
                if !stex.is_null() {
                    overflow.push((stex, b.kind));
                }
            }
        };
        let mut m = cs.tex_sync_mask;
        while m != 0 {
            let bidx = m.trailing_zeros() as usize;
            m &= m - 1;
            process_tex_binding(bidx);
        }
        if cs.has_tex_sync_overflow {
            for (bidx, b) in cs.bindings.iter().take(MAX_SHADER_BINDINGS).enumerate().skip(64) {
                let is_tb = cs.binding_is_texel_buf.get(bidx).copied().unwrap_or(false);
                if !is_tb && matches!(b.kind, 2 | 4 | 5) && b.has_tex_source() {
                    process_tex_binding(bidx);
                }
            }
        }
    }
    if n_items > 0 {
        {
            let tbl = NVN_TABLES.lock();
            for i in 0..n_items {
                let (img_tid, tex_tid, kind) = items[i].assume_init();
                let mut used_tid = None;
                let mut stex = img_tid.and_then(|id| tbl.tex_slots.get(id)).map_or(null_mut(), |s| s.tex);
                if !stex.is_null() {
                    used_tid = img_tid;
                } else {
                    stex = tex_tid.and_then(|id| tbl.tex_slots.get(id)).map_or(null_mut(), |s| s.tex);
                    if !stex.is_null() {
                        used_tid = tex_tid;
                    }
                }
                if n_resolved < STACK_CAP {
                    resolved[n_resolved].write((stex, kind));
                    n_resolved += 1;
                } else if !stex.is_null() {
                    overflow.push((stex, kind));
                }
                if let (Some(id), true) = (used_tid, n_tid_cache_add < STACK_CAP) {
                    resolved_tids[n_tid_cache_add].write((id, stex));
                    n_tid_cache_add += 1;
                }
            }
        }
        if n_tid_cache_add > 0 && crate::ovk_nvn::current_tex_slot_epoch() == tex_epoch_snap {
            if let Some(lk) = sc.lookups.as_deref_mut() {
                for r in &resolved_tids[..n_tid_cache_add] {
                    let (id, stex) = r.assume_init();
                    lk.insert_tid_tex(id, stex, tex_epoch_snap);
                }
            }
        }
    }

    let cur_frame = crate::ovk_vk::present::present_count();
    let mut sync_one = |stex: *mut OunceTexture, kind: u8| {
        if stex.is_null() {
            return;
        }
        (*stex).touch_active_frame(cur_frame);
        if !depth_target.is_null() && same_vk_tex(stex, depth_target) {
            if matches!(kind, 2 | 4) {
                depth_sampled = true;
            }
            return;
        }
        let mut matched_color = false;
        for (c, &ct) in color_targets.iter().enumerate() {
            if !ct.is_null() && same_vk_tex(stex, ct) {
                if matches!(kind, 2 | 4) {
                    color_sampled_mask |= 1u8 << c;
                }
                matched_color = true;
            }
        }
        if matched_color {
            if (*stex).is_content_dirty() {
                end_rp_locked(sc);
                upload_from_pool_locked(sc, stex);
            }
            return;
        }
        if is_active_color_rt_locked(sc, stex) {
            return;
        }
        if kanso_nvn::layout::is_cpu_written_linear((*stex).flags) && !(*stex).is_content_dirty() {
            crate::ovk_vk::cpu_linear::mark_if_cpu_changed_locked(stex, crate::ovk_vk::present::present_count());
        }
        if let Some(target_lay) =
            tex_sync_target_layout((*stex).is_content_dirty(), (*stex).vk_created, (*stex).current_layout(), kind)
        {
            end_rp_locked(sc);
            upload_from_pool_locked(sc, stex);
            if ensure_texture_locked(stex) && (*stex).current_layout() != target_lay {
                cmd_transition_tex(sc.cmd, stex, target_lay);
            }
        }
    };
    for r in &resolved[..n_resolved] {
        let (stex, kind) = r.assume_init();
        sync_one(stex, kind);
    }
    for (stex, kind) in overflow {
        sync_one(stex, kind);
    }
    prewarm_texel_bufs_for_shaders_locked(sc, st, shaders);
    (depth_sampled, color_sampled_mask)
}

unsafe fn prewarm_texel_bufs_for_shaders_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    shaders: &[Option<*const CachedShader>],
) {
    for cs_opt in shaders.iter().flatten() {
        let cs = &**cs_opt;
        if !cs.has_texel_bufs {
            continue;
        }
        let Some(ns) = map_nvn_stage_slot(cs.stage as i32) else {
            continue;
        };
        for (bidx, b) in cs.bindings.iter().take(MAX_SHADER_BINDINGS).enumerate() {
            let is_tb = cs.binding_is_texel_buf.get(bidx).copied().unwrap_or(false);
            if !is_tb || !matches!(b.kind, 2 | 4 | 5) || !b.has_tex_source() {
                continue;
            }
            let is_tb_stor = cs.binding_texel_storage.get(bidx).copied().unwrap_or(false);
            let stex = bound_texture(st, ns, b, b.kind == 5 || is_tb_stor, None, None);
            if !stex.is_null() {
                let _ = texel_buffer_view_for_submit_locked(sc, stex, is_tb_stor || b.kind == 5);
            }
        }
    }
}

/// Writes a log line for the first passes that have more than one layer. The shim lock is held.
unsafe fn note_layered_pass_locked(
    st: &OvkReplayState,
    bound: bool,
    layers: u32,
    n_cols: usize,
    w: u32,
    h: u32,
    gs_active: bool,
) {
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    static LINES: AtomicU32 = AtomicU32::new(0);
    static LAST_TARGETS: AtomicU64 = AtomicU64::new(0);
    // One line for a run of passes with the same targets.
    let targets = st.colors[0].rotate_left(17) ^ st.depth;
    if LAST_TARGETS.swap(targets, Ordering::Relaxed) == targets || LINES.fetch_add(1, Ordering::Relaxed) >= 24 {
        return;
    }
    log_rust_locked(format_args!(
        "[ouncevk] pass with layers: all layers bound={} layers={layers} colours={n_cols} colour0={:#x} depth={:#x} {w}x{h} geometry shader={}",
        bound as u8, st.colors[0], st.depth, gs_active as u8
    ));
}

/// Writes a log line for the first passes that bind one layer of a texture with more layers. The shim lock
/// is held.
unsafe fn note_one_layer_pass_locked(
    st: &OvkReplayState,
    depth_tex_layers: u32,
    colour_tex_layers: u32,
    w: u32,
    h: u32,
    gs_active: bool,
) {
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    // The passes on one layer of a depth texture have their own lines: a game that draws the faces of a
    // colour cube map one after the other (with each mip level) must not use them up.
    static LINES: AtomicU32 = AtomicU32::new(0);
    static COLOUR_LINES: AtomicU32 = AtomicU32::new(0);
    static PASSES: AtomicU32 = AtomicU32::new(0);
    static LAST: AtomicU64 = AtomicU64::new(0);
    let n = PASSES.fetch_add(1, Ordering::Relaxed);
    // One line for a run of passes with the same targets and layers, and a count each 4096 passes.
    let what = st.colors[0].rotate_left(17)
        ^ st.depth
        ^ (u64::from(st.depth_layer) << 48)
        ^ (u64::from(st.color_layers[0]) << 32);
    let same = LAST.swap(what, Ordering::Relaxed) == what;
    if n % 4096 == 4095 {
        log_rust_locked(format_args!("[ouncevk] passes on one layer of a texture with layers: {}", n + 1));
    }
    let (lines, most) = if depth_tex_layers > 1 { (&LINES, 48) } else { (&COLOUR_LINES, 8) };
    if same || lines.fetch_add(1, Ordering::Relaxed) >= most {
        return;
    }
    log_rust_locked(format_args!(
        "[ouncevk] pass on one layer: colours={} colour0={:#x} layer={} of {colour_tex_layers} depth={:#x} layer={} of {depth_tex_layers} {w}x{h} geometry shader={} depth clamp={}",
        st.num_colors, st.colors[0], st.color_layers[0], st.depth, st.depth_layer, gs_active as u8,
        st.depth_clamp as u8
    ));
}

pub(crate) unsafe fn ensure_rp_active_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    depth_sampled: bool,
    color_sampled_mask: u8,
) -> bool {
    ensure_pass_locked(sc, st, depth_sampled, color_sampled_mask, &mut None)
}

/// The load operation covers the entire render area, unlike a scissored clear. Only
/// fold a full depth-only clear; stencil and colour attachments keep their load ops.
fn full_depth_clear(st: &OvkReplayState, w: u32, h: u32) -> bool {
    st.num_colors == 0
        && (!st.has_scissor
            || (st.sc_x <= 0
                && st.sc_y <= 0
                && st.sc_x.saturating_add(st.sc_w) >= w as i32
                && st.sc_y.saturating_add(st.sc_h) >= h as i32))
}

/// Consume `pending_depth` only when the new pass itself performs the clear. In an
/// existing pass the caller must still record the clear at its original position.
pub(crate) unsafe fn ensure_pass_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    depth_sampled: bool,
    color_sampled_mask: u8,
    pending_depth: &mut Option<f32>,
) -> bool {
    if sc.rp_active {
        let need_color_general = color_sampled_mask != 0
            && (0..sc.cur_num_colors).any(|i| {
                !sc.cur_rt_colors[i].is_null()
                    && (sc.cur_color_sampled_mask & (1u8 << i)) == 0
                    && (0..st.num_colors.min(OVK_MAX_COLOR_TARGETS)).any(|c| {
                        (color_sampled_mask & (1u8 << c)) != 0
                            && (sc.cur_rt_color_handles[i] == st.colors[c]
                                || (*sc.cur_rt_colors[i]).key_obj == st.colors[c])
                    })
            });
        let want_zero_att_tf = st.tf_active && crate::ovk_vk::xfb::enabled() && st.num_colors == 0 && st.depth == 0;
        let cur_zero_att = sc.cur_num_colors == 0 && !sc.cur_has_depth;
        if (depth_sampled && sc.cur_depth_layout != VK_IMAGE_LAYOUT_GENERAL)
            || need_color_general
            || (want_zero_att_tf && !cur_zero_att)
            || (!want_zero_att_tf && cur_zero_att)
        {
            end_rp_locked(sc);
        } else {
            return true;
        }
    }
    if sc.cmd.is_null() {
        return false;
    }

    let gs_active = find_prog_stage_cached(sc, st.prog_gs, 2).is_some();
    if crate::ovk_vk::cmd_capture::watch_active() {
        crate::ovk_vk::cmd_capture::watch_probe(sc, ovk_find_texture(st.depth as usize as *const c_void));
    }

    let mut n_cols = 0usize;
    let mut active_cols = 0usize;
    let mut cols: [*mut OunceTexture; OVK_MAX_COLOR_TARGETS] = [null_mut(); OVK_MAX_COLOR_TARGETS];
    let mut col_handles = [0u64; OVK_MAX_COLOR_TARGETS];
    let mut col_fmts = [0u32; OVK_MAX_COLOR_TARGETS];
    let mut col_views = [VK_NULL_HANDLE; OVK_MAX_COLOR_TARGETS];
    let mut mapped_color_sampled_mask = 0u8;
    let mut min_w = u32::MAX;
    let mut min_h = u32::MAX;
    // The mip level and the number of layers that each target binds (see `kanso_vk::target_layers`).
    let mut col_mips = [0u32; OVK_MAX_COLOR_TARGETS];
    let mut col_layer_counts = [0u32; OVK_MAX_COLOR_TARGETS];
    let mut pending_proxies: [Option<PendingCompressedRtCopy>; OVK_MAX_COLOR_TARGETS] = [None; OVK_MAX_COLOR_TARGETS];
    let mut proxy_prev_lays = [VK_IMAGE_LAYOUT_UNDEFINED; OVK_MAX_COLOR_TARGETS];

    let want_cols = st.num_colors.min(OVK_MAX_COLOR_TARGETS);
    for (c, &col_handle) in st.colors.iter().take(want_cols).enumerate() {
        let ct = ovk_find_texture(col_handle as usize as *const c_void);
        if ct.is_null() || !ensure_texture_locked(ct) {
            continue;
        }
        let ctex = &mut *ct;
        if ctex.is_depth || ctex.has_stencil {
            continue;
        }
        let mip = st.color_mips[c] as u32;
        if ctex.is_compressed {
            let Some(plan) = plan_compressed_rt_proxy(ctex.format, st.color_formats[c], ctex.width, ctex.height, mip)
            else {
                continue;
            };
            let bl = bound_layers(st.color_layers[c], tex_layer_count(ctex));
            let layer_count = bl.count.max(1);
            let Some((proxy_idx, proxy_img, proxy_view, prev_lay)) = get_or_create_compressed_rt_proxy_locked(
                plan.proxy_vk_fmt,
                plan.blk_w,
                plan.blk_h,
                layer_count,
                &pending_proxies[..c],
            ) else {
                continue;
            };
            cols[c] = ct;
            col_handles[c] = col_handle;
            col_fmts[c] = plan.proxy_vk_fmt;
            col_views[c] = proxy_view;
            col_mips[c] = mip;
            col_layer_counts[c] = layer_count;
            pending_proxies[c] = Some(PendingCompressedRtCopy {
                proxy_idx,
                proxy_img,
                dst_tex: ct,
                dst_mip: mip,
                dst_base_layer: bl.base,
                layer_count,
                blk_w: plan.blk_w,
                blk_h: plan.blk_h,
            });
            proxy_prev_lays[c] = prev_lay;
            if plan.blk_w < min_w {
                min_w = plan.blk_w;
            }
            if plan.blk_h < min_h {
                min_h = plan.blk_h;
            }
            n_cols = c + 1;
            active_cols += 1;
            continue;
        }
        let eff_vk_fmt = resolve_uncompressed_rt_vk_format(ctex.format, ctex.vk_format, st.color_formats[c]);
        cols[c] = ct;
        col_handles[c] = col_handle;
        col_fmts[c] = eff_vk_fmt;
        if (color_sampled_mask & (1u8 << c)) != 0 {
            mapped_color_sampled_mask |= 1u8 << c;
        }

        let layer = single_layer(st.color_layers[c]);
        col_mips[c] = mip;
        if c == 0 && ctex.target == 2 && ctex.depth > 1 && mip == 0 && layer == 0 && gs_active {
            let (vt, layers) = select_3d_rt_view_type(gs_active, ctex.depth as u32);
            if vt == ViewType3D::D2Array && layers > 1 {
                col_views[c] = get_or_create_3d_layered_rt_view_locked(ct, 0);
                col_layer_counts[c] = layers;
            } else {
                col_views[c] = get_or_create_rt_view_fmt_locked(ct, mip, layer, eff_vk_fmt);
                col_layer_counts[c] = 1;
            }
        } else {
            col_views[c] = get_or_create_rt_view_fmt_locked(ct, mip, layer, eff_vk_fmt);
            col_layer_counts[c] = bound_layers(st.color_layers[c], tex_layer_count(ctex)).count;
        }

        let tw = ((ctex.width.max(1) as u32) >> mip).max(1);
        let th = ((ctex.height.max(1) as u32) >> mip).max(1);
        if tw < min_w {
            min_w = tw;
        }
        if th < min_h {
            min_h = th;
        }
        n_cols = c + 1;
        active_cols += 1;
    }

    let mut dt = ovk_find_texture(st.depth as usize as *const c_void);
    let mut depth_fmt = 0u32;
    let mut depth_view = VK_NULL_HANDLE;
    let mut has_depth = false;
    let mut has_stencil = false;
    let mut depth_layer_count = None;
    if !dt.is_null() && ensure_texture_locked(dt) && ((*dt).is_depth || (*dt).has_stencil) {
        let dmip = st.depth_mip as u32;
        let dlay = single_layer(st.depth_layer);
        depth_view = get_or_create_rt_view_locked(dt, dmip, dlay);
        let dtex = &*dt;
        depth_layer_count = Some(bound_layers(st.depth_layer, tex_layer_count(dtex)).count);
        depth_fmt = dtex.vk_format;
        has_depth = dtex.is_depth;
        has_stencil = dtex.has_stencil;
        let tw = ((dtex.width.max(1) as u32) >> dmip).max(1);
        let th = ((dtex.height.max(1) as u32) >> dmip).max(1);
        if tw < min_w {
            min_w = tw;
        }
        if th < min_h {
            min_h = th;
        }
    } else {
        dt = null_mut();
    }

    if active_cols == 0 && dt.is_null() {
        if st.tf_active && crate::ovk_vk::xfb::enabled() {
            min_w = 1;
            min_h = 1;
        } else {
            return false;
        }
    }
    if min_w == u32::MAX || min_w == 0 {
        min_w = 1280;
    }
    if min_h == u32::MAX || min_h == 0 {
        min_h = 720;
    }

    // A pass whose targets all have more than one layer draws to all these layers: each target then gets
    // the view of all its layers. When one such view cannot be made, the pass binds one layer of each target.
    let mut rt_layers =
        pass_layers(col_layer_counts.iter().take(n_cols).copied().filter(|&n| n > 0).chain(depth_layer_count));
    if rt_layers > 1 {
        let mut all_views = col_views;
        let mut all_depth = depth_view;
        let mut ok = true;
        for (i, &col) in cols.iter().take(n_cols).enumerate() {
            if !col.is_null() && (*col).target != 2 && pending_proxies[i].is_none() {
                all_views[i] = get_or_create_layered_rt_view_fmt_locked(col, col_mips[i], col_fmts[i]);
                ok &= all_views[i] != VK_NULL_HANDLE;
            }
        }
        if !dt.is_null() {
            all_depth = get_or_create_layered_rt_view_locked(dt, st.depth_mip as u32);
            ok &= all_depth != VK_NULL_HANDLE;
        }
        if ok {
            col_views = all_views;
            depth_view = all_depth;
        } else {
            rt_layers = 1;
        }
        note_layered_pass_locked(st, ok, rt_layers, active_cols, min_w, min_h, gs_active);
    } else {
        // A pass that binds one layer of a texture with more layers (one face of a cube map through a view).
        let depth_tex_layers = if dt.is_null() { 1 } else { tex_layer_count(&*dt) };
        let colour_tex_layers =
            cols.iter().take(n_cols).copied().filter(|c| !c.is_null()).map(|c| tex_layer_count(&*c)).max().unwrap_or(1);
        if depth_tex_layers > 1 || colour_tex_layers > 1 {
            note_one_layer_pass_locked(st, depth_tex_layers, colour_tex_layers, min_w, min_h, gs_active);
        }
    }

    let cur_frame = crate::ovk_vk::present::present_count();
    let mut layout_batch = [(null_mut(), 0 as VkImageLayout); OVK_MAX_COLOR_TARGETS + 1];
    let mut n_layout = 0usize;
    for (i, &col) in cols.iter().take(n_cols).enumerate() {
        if col.is_null() {
            continue;
        }
        if let Some(cp) = pending_proxies[i] {
            crate::ovk_vk::core::cmd_barrier_image(
                sc.cmd,
                cp.proxy_img,
                VK_IMAGE_ASPECT_COLOR_BIT,
                1,
                cp.layer_count,
                proxy_prev_lays[i],
                VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            );
            set_compressed_rt_proxy_layout_locked(cp.proxy_idx, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
            (*col).set_content_dirty(false);
            (*col).mark_gpu_written();
            (*col).touch_active_frame(cur_frame);
            crate::ovk_vk::cmd_capture::watch_write(col, "a pass, as a colour target,");
            continue;
        }
        if (mapped_color_sampled_mask & (1u8 << i)) != 0 {
            if (*col).is_content_dirty() {
                upload_from_pool_locked(sc, col);
            }
            if (*col).current_layout() == VK_IMAGE_LAYOUT_GENERAL {
                let (_, _, _, layers, mips) = vk_tex_dims(&*col);
                cmd_barrier_image_general_sync(sc.cmd, (*col).vk_img, (*col).vk_aspect, mips, layers);
            } else {
                layout_batch[n_layout] = (col, VK_IMAGE_LAYOUT_GENERAL);
                n_layout += 1;
            }
        } else {
            layout_batch[n_layout] = (col, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
            n_layout += 1;
        }
        (*col).set_content_dirty(false);
        (*col).mark_gpu_written();
        (*col).touch_active_frame(cur_frame);
        crate::ovk_vk::cmd_capture::watch_write(col, "a pass, as a colour target,");
    }
    let dlay = if !dt.is_null() {
        let target_dlay =
            if depth_sampled { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL };
        layout_batch[n_layout] = (dt, target_dlay);
        n_layout += 1;
        (*dt).set_content_dirty(false);
        (*dt).mark_gpu_written();
        (*dt).touch_active_frame(cur_frame);
        let first_layer = if rt_layers > 1 { 0 } else { single_layer(st.depth_layer) };
        crate::ovk_vk::cmd_capture::watch_pass(sc, dt, first_layer, rt_layers, min_w, min_h, gs_active);
        target_dlay
    } else {
        VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL
    };
    if n_layout > 0 {
        cmd_transition_tex_batch(sc.cmd, &layout_batch[..n_layout]);
    }

    let mut clear_value = VkClearValue::default();
    let clear = pending_depth.filter(|_| has_depth && !has_stencil && full_depth_clear(st, min_w, min_h));
    let mut rp_key = OvkRpKey {
        color_fmts: col_fmts,
        color_load: [VK_ATTACHMENT_LOAD_OP_LOAD; OVK_MAX_COLOR_TARGETS],
        color_layers: [1; OVK_MAX_COLOR_TARGETS],
        color_sampled_mask: mapped_color_sampled_mask,
        num_colors: n_cols as u32,
        depth_fmt,
        has_depth,
        has_stencil,
        depth_load: VK_ATTACHMENT_LOAD_OP_LOAD,
        stencil_load: VK_ATTACHMENT_LOAD_OP_LOAD,
        depth_layout: dlay,
    };
    rp_key.color_layers[0] = rt_layers;
    if let Some(depth) = clear {
        rp_key.depth_load = crate::vk_ffi::VK_ATTACHMENT_LOAD_OP_CLEAR;
        clear_value.depthStencil.depth = depth;
    }
    let rp = get_or_create_render_pass_locked(&rp_key);
    if rp == VK_NULL_HANDLE {
        return false;
    }

    let mut fb_views = [VK_NULL_HANDLE; OVK_MAX_COLOR_TARGETS + 1];
    let mut num_fb_views = 0u32;
    for &cv in col_views.iter().take(n_cols) {
        if cv != VK_NULL_HANDLE {
            fb_views[num_fb_views as usize] = cv;
            num_fb_views += 1;
        }
    }
    if !dt.is_null() && depth_view != VK_NULL_HANDLE {
        fb_views[num_fb_views as usize] = depth_view;
        num_fb_views += 1;
    }
    let fb_key = OvkFbKey { rp, views: fb_views, num_views: num_fb_views, w: min_w, h: min_h, layers: rt_layers };
    let fb = get_or_create_fb_locked(&fb_key);
    if fb == VK_NULL_HANDLE {
        return false;
    }

    let rpbi = VkRenderPassBeginInfo {
        sType: VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        pNext: null(),
        renderPass: rp,
        framebuffer: fb,
        renderArea: VkRect2D { offset: VkOffset2D { x: 0, y: 0 }, extent: VkExtent2D { width: min_w, height: min_h } },
        clearValueCount: u32::from(clear.is_some()),
        pClearValues: if clear.is_some() { &clear_value } else { null() },
    };
    crate::ovk_vk::gpu_prof::on_rp_begin(sc.slot, sc.cmd, min_w, min_h, active_cols as u8, has_depth, dlay);
    vkCmdBeginRenderPass(sc.cmd, &rpbi, VK_SUBPASS_CONTENTS_INLINE);
    sc.pending_compressed_rt_copies = pending_proxies;
    if clear.is_some() {
        *pending_depth = None;
    }

    sc.rp_active = true;
    sc.cur_rp = rp;
    sc.cur_fb = fb;
    sc.cur_rt_w = min_w;
    sc.cur_rt_h = min_h;
    sc.cur_rt_layers = rt_layers;
    sc.cur_num_colors = n_cols;
    sc.cur_rt_colors = cols;
    sc.cur_rt_color_handles = col_handles;
    sc.cur_rt_color_fmts = col_fmts;
    sc.cur_color_sampled_mask = mapped_color_sampled_mask;
    sc.cur_rt_depth = dt;
    sc.cur_rt_depth_handle = if !dt.is_null() { st.depth } else { 0 };
    sc.cur_depth_layout = dlay;
    sc.cur_has_depth = has_depth;
    sc.cur_has_stencil = has_stencil;
    true
}

#[inline]
pub(crate) fn target_layout_for_binding(kind: u8) -> crate::vk_ffi::VkImageLayout {
    if kind == 5 {
        VK_IMAGE_LAYOUT_GENERAL
    } else {
        VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
    }
}

#[inline]
pub(crate) fn tex_sync_target_layout(
    content_dirty: bool,
    vk_created: bool,
    cur_layout: crate::vk_ffi::VkImageLayout,
    binding_kind: u8,
) -> Option<crate::vk_ffi::VkImageLayout> {
    let target_lay = target_layout_for_binding(binding_kind);
    if content_dirty || !vk_created || cur_layout != target_lay {
        Some(target_lay)
    } else {
        None
    }
}

static SHADER_WRITES_FULL: AtomicBool = AtomicBool::new(false);
/// Measurement (run 2026-12-09-bdsp33, flickering characters): vertex binds that read the game's memory although a
/// shader of an earlier batch wrote that range on the GPU. Read and reset by the boot watchdog line.
pub(crate) static VTX_OLD_GPU_DATA: AtomicU32 = AtomicU32::new(0);
/// Current length of `vk.gpu_written_ssbos`. Read by the boot watchdog line.
pub(crate) static GPU_WRITTEN_SSBOS_LEN: AtomicU32 = AtomicU32::new(0);
/// Monotonic generation bumped whenever `vk.gpu_written_ssbos` changes.
pub(crate) static GPU_WRITTEN_GEN: AtomicU32 = AtomicU32::new(1);
/// Minimum start address across active `vk.gpu_written_ssbos` entries (`u64::MAX` when empty).
pub(crate) static GPU_WRITTEN_MIN: AtomicU64 = AtomicU64::new(u64::MAX);
/// Maximum end address across active `vk.gpu_written_ssbos` entries (`0` when empty).
pub(crate) static GPU_WRITTEN_MAX: AtomicU64 = AtomicU64::new(0);
/// Read-only storage buffer binds routed to the pool buffer because `gpu_written_ssbos` revalidated as live.
pub(crate) static RO_SSBO_GPU_HIT: AtomicU32 = AtomicU32::new(0);
/// Read-only storage buffer binds whose overlapping `gpu_written_ssbos` chunks were evicted because CPU bytes changed.
pub(crate) static RO_SSBO_CPU_EVICT: AtomicU32 = AtomicU32::new(0);

pub(crate) fn sync_gpu_written_meta(list: &[shader_writes::GpuWrittenRange]) {
    let (min_a, max_e) = if list.is_empty() {
        (u64::MAX, 0)
    } else {
        list.iter().fold((u64::MAX, 0u64), |(mn, mx), r| (mn.min(r.addr), mx.max(r.addr.saturating_add(r.len))))
    };
    GPU_WRITTEN_MIN.store(min_a, Ordering::Release);
    GPU_WRITTEN_MAX.store(max_e, Ordering::Release);
    GPU_WRITTEN_SSBOS_LEN.store(list.len() as u32, Ordering::Release);
    GPU_WRITTEN_GEN.fetch_add(1, Ordering::Release);
}

#[inline(always)]
fn gpu_wr_bloom_bit(block: u64) -> (usize, u64) {
    let h = (block.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize;
    (h >> 6, 1u64 << (h & 63))
}

#[inline(always)]
fn gpu_wr_bloom_may_overlap(sc: &OvkSubmitCtx, addr: u64, end: u64) -> bool {
    if sc.gpu_wr_bloom_overflow || end <= addr {
        return true;
    }
    let b0 = addr >> 16;
    let b1 = (end - 1) >> 16;
    if b1.saturating_sub(b0) >= 8 {
        return true;
    }
    for b in b0..=b1 {
        let (w, bit) = gpu_wr_bloom_bit(b);
        if (sc.gpu_wr_bloom[w] & bit) != 0 {
            return true;
        }
    }
    false
}

unsafe fn refresh_gpu_wr_cache(sc: &mut OvkSubmitCtx) {
    sc.validated_gpu_reads.clear();
    sc.gpu_wr_bloom = [0; 4];
    sc.gpu_wr_bloom_overflow = false;
    let len = GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire);
    if len == 0 {
        sc.gpu_wr_cache.clear();
        sc.gpu_wr_cache_gen = GPU_WRITTEN_GEN.load(Ordering::Acquire);
        return;
    }
    let vk = OVK_VK.lock();
    sc.gpu_wr_cache.clear();
    for r in &vk.gpu_written_ssbos {
        let s = r.addr;
        let e = r.addr.saturating_add(r.len);
        sc.gpu_wr_cache.push((s, e));
        if e > s && !sc.gpu_wr_bloom_overflow {
            let b0 = s >> 16;
            let b1 = (e - 1) >> 16;
            if b1.saturating_sub(b0) >= 64 {
                sc.gpu_wr_bloom_overflow = true;
            } else {
                for b in b0..=b1 {
                    let (w, bit) = gpu_wr_bloom_bit(b);
                    sc.gpu_wr_bloom[w] |= bit;
                }
            }
        }
    }
    sc.gpu_wr_cache_gen = GPU_WRITTEN_GEN.load(Ordering::Acquire);
}

#[inline]
pub(crate) unsafe fn range_overlaps_gpu_writes_cached(sc: &mut OvkSubmitCtx, addr: u64, len: u64) -> bool {
    if len == 0 {
        return false;
    }
    if shader_writes::overlaps_any(&sc.shader_writes, addr, len) {
        return true;
    }
    if GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) == 0 {
        return false;
    }
    let end = addr.saturating_add(len);
    if end <= GPU_WRITTEN_MIN.load(Ordering::Acquire) || addr >= GPU_WRITTEN_MAX.load(Ordering::Acquire) {
        return false;
    }
    let cur_gen = GPU_WRITTEN_GEN.load(Ordering::Acquire);
    if sc.gpu_wr_cache_gen != cur_gen {
        refresh_gpu_wr_cache(sc);
    }
    if !gpu_wr_bloom_may_overlap(sc, addr, end) {
        return false;
    }
    sc.gpu_wr_cache.iter().any(|&(s, e)| s < end && addr < e)
}

#[inline]
pub(crate) unsafe fn invalidate_gpu_written_if_overlaps(sc: &mut OvkSubmitCtx, addr: u64, len: u64) {
    if len == 0 || GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) == 0 {
        return;
    }
    let end = addr.saturating_add(len);
    if end <= GPU_WRITTEN_MIN.load(Ordering::Acquire) || addr >= GPU_WRITTEN_MAX.load(Ordering::Acquire) {
        return;
    }
    let cur_gen = GPU_WRITTEN_GEN.load(Ordering::Acquire);
    if sc.gpu_wr_cache_gen != cur_gen {
        refresh_gpu_wr_cache(sc);
    }
    if !gpu_wr_bloom_may_overlap(sc, addr, end) || !sc.gpu_wr_cache.iter().any(|&(s, e)| s < end && addr < e) {
        return;
    }
    let mut vk = OVK_VK.lock();
    if shader_writes::invalidate_gpu_written(&mut vk.gpu_written_ssbos, addr, len) {
        sync_gpu_written_meta(&vk.gpu_written_ssbos);
    }
}

/// Revalidates overlapping persistent `gpu_written_ssbos` for `addr..addr+len` against `pool`'s CPU backing and
/// copies surviving `(addr, len)` spans into `out` without allocating while `OVK_VK` is locked. Returns
/// `(count, truncated, had_overlap, all_live)`.
pub(crate) unsafe fn collect_live_persistent_for_pool(
    addr: u64,
    len: u64,
    pool: *mut OuncePool,
    batch_gen: u32,
    out: &mut [(u64, u64); 128],
) -> (usize, bool, bool, bool) {
    if pool.is_null() || len == 0 || GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) == 0 {
        return (0, false, false, false);
    }
    let end = addr.saturating_add(len);
    if end <= GPU_WRITTEN_MIN.load(Ordering::Acquire) || addr >= GPU_WRITTEN_MAX.load(Ordering::Acquire) {
        return (0, false, false, false);
    }
    let mut vk = OVK_VK.lock();
    if !vk.gpu_written_ssbos.iter().any(|r| r.overlaps_live(addr, len)) {
        return (0, false, false, false);
    }
    let prev_len = vk.gpu_written_ssbos.len();
    let all_live = shader_writes::revalidate_gpu_written(
        &mut vk.gpu_written_ssbos,
        addr,
        len,
        (*pool).gpu_base,
        (*pool).cpu,
        (*pool).size,
        batch_gen,
    );
    if vk.gpu_written_ssbos.len() != prev_len {
        sync_gpu_written_meta(&vk.gpu_written_ssbos);
    }
    let (cnt, trunc) = shader_writes::copy_live_ranges_into(&vk.gpu_written_ssbos, addr, len, out);
    (cnt, trunc, true, all_live)
}

/// Copies uncovered CPU gaps (outside both `batch_writes` and `extra_live`) from `(*pool).cpu` into `(*pool).mapped`.
/// Returns `true` if either `batch_writes` or `extra_live` covered at least part of `addr..addr+len` (or `truncated`).
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn sync_pool_cpu_gaps(
    batch_writes: &[(u64, u64)],
    extra_live: &[(u64, u64)],
    truncated: bool,
    pool: *mut OuncePool,
    poff: usize,
    addr: u64,
    len: u64,
    copy_if_none: bool,
    mut synced_gaps: Option<&mut alloc::vec::Vec<(u64, u64)>>,
) -> bool {
    if truncated {
        return true;
    }
    let gaps_opt = shader_writes::pool_gaps_from_covered(batch_writes, extra_live, addr, len);
    let covered_any = gaps_opt.is_some();
    if !(*pool).cpu.is_null() && !(*pool).mapped.is_null() {
        let mut copy_gap = |ga: u64, gl: u64| {
            if gl == 0 {
                return;
            }
            if synced_gaps.as_deref().is_some_and(|sg| shader_writes::is_fully_covered(sg, ga, gl)) {
                return;
            }
            let uncopied =
                synced_gaps.as_deref().filter(|sg| !sg.is_empty()).and_then(|sg| shader_writes::pool_gaps(sg, ga, gl));
            match uncopied {
                None => {
                    let at = poff + (ga - addr) as usize;
                    core::ptr::copy_nonoverlapping(
                        (*pool).cpu.add(at),
                        ((*pool).mapped as *mut u8).add(at),
                        gl as usize,
                    );
                    if let Some(sg) = synced_gaps.as_deref_mut() {
                        shader_writes::record(sg, ga, gl);
                    }
                }
                Some(pieces) => {
                    for (pa, pl) in pieces {
                        let at = poff + (pa - addr) as usize;
                        core::ptr::copy_nonoverlapping(
                            (*pool).cpu.add(at),
                            ((*pool).mapped as *mut u8).add(at),
                            pl as usize,
                        );
                        if let Some(sg) = synced_gaps.as_deref_mut() {
                            shader_writes::record(sg, pa, pl);
                        }
                    }
                }
            }
        };
        match gaps_opt {
            None => {
                if copy_if_none {
                    copy_gap(addr, len);
                }
            }
            Some(gaps) => {
                for (ga, gl) in gaps {
                    copy_gap(ga, gl);
                }
            }
        }
    }
    covered_any
}

/// The pool buffer and offset to read GPU-written data at `addr` from (vertices, indices, or indirect args) when a
/// shader of this batch writes them or a persistent `gpu_written_ssbos` chunk is still live. The parts of the range
/// that no shader writes are copied from the game's memory into the pool's buffer first.
pub(crate) unsafe fn shader_written_pool_buffer(
    sc: &mut OvkSubmitCtx,
    addr: u64,
    size: u64,
) -> Option<(VkBuffer, u64)> {
    if !range_overlaps_gpu_writes_cached(sc, addr, size.max(1)) {
        return None;
    }
    let (pool, poff, pavail) = find_pool_range_for_gpu_cached(sc, addr)?;
    if (*pool).vk_buf == VK_NULL_HANDLE || (*pool).mapped.is_null() {
        return None;
    }
    if size > 0 && (pavail as u64) < size {
        return None;
    }
    let len = if size == 0 { pavail as u64 } else { size.min(pavail as u64) };
    if shader_writes::is_fully_covered(&sc.shader_writes, addr, len) {
        return Some(((*pool).vk_buf, poff as u64));
    }
    if sc.gpu_wr_cache_gen == GPU_WRITTEN_GEN.load(Ordering::Acquire)
        && shader_writes::is_fully_covered(&sc.validated_gpu_reads, addr, len)
    {
        return Some(((*pool).vk_buf, poff as u64));
    }
    let mut live_buf = [(0u64, 0u64); 128];
    let (cnt, trunc, _, all_live) = collect_live_persistent_for_pool(addr, len, pool, sc.batch_gen, &mut live_buf);
    let batch_hit = shader_writes::overlaps_any(&sc.shader_writes, addr, len);
    if batch_hit || all_live || trunc || cnt > 0 {
        if !all_live {
            sync_pool_cpu_gaps(&sc.shader_writes, &live_buf[..cnt], trunc, pool, poff, addr, len, false, None);
        } else if sc.gpu_wr_cache_gen == GPU_WRITTEN_GEN.load(Ordering::Acquire) {
            shader_writes::record(&mut sc.validated_gpu_reads, addr, len);
        }
        return Some(((*pool).vk_buf, poff as u64));
    }
    None
}

/// Computes `(pool_offset, byte_len)` for a bound buffer texture/image view, clamped to `pool_size`.
pub(crate) fn texel_buffer_byte_range(
    target: i32,
    width: i32,
    height: i32,
    depth: i32,
    bpp: u32,
    pool_offset: i64,
    pool_size: usize,
) -> Option<(usize, usize)> {
    if pool_offset < 0 || (pool_offset as usize) >= pool_size {
        return None;
    }
    let off = pool_offset as usize;
    let bpp_u = bpp.max(1) as u64;
    let elem_bytes = if target == 10 {
        (width.max(1) as u64).saturating_mul(bpp_u)
    } else {
        (width.max(1) as u64)
            .saturating_mul(height.max(1) as u64)
            .saturating_mul(depth.max(1) as u64)
            .saturating_mul(bpp_u)
    };
    let avail_pool = pool_size.saturating_sub(off) as u64;
    let range = (elem_bytes.min(avail_pool) / bpp_u) * bpp_u;
    if range < bpp_u {
        return None;
    }
    Some((off, range as usize))
}

/// Checks that direct compute dispatch dimensions fit within `[1..=limit]` per axis (using 65535 if a limit entry is 0).
#[inline]
pub(crate) fn compute_dims_within_limit(gx: u32, gy: u32, gz: u32, max_wg: [u32; 3]) -> bool {
    if gx == 0 || gy == 0 || gz == 0 {
        return false;
    }
    let lx = if max_wg[0] == 0 { 65535 } else { max_wg[0] };
    let ly = if max_wg[1] == 0 { 65535 } else { max_wg[1] };
    let lz = if max_wg[2] == 0 { 65535 } else { max_wg[2] };
    gx <= lx && gy <= ly && gz <= lz
}

unsafe fn prune_unaligned_tb_views(sc: &mut OvkSubmitCtx, addr: u64, w_end: u64) {
    if sc.unaligned_tb_views.is_empty() {
        return;
    }
    sc.unaligned_tb_views.retain(|&(tex, _)| {
        if tex.is_null() || (*tex).pool.is_null() {
            return true;
        }
        let t_pool = (*tex).pool;
        let t_off = (*tex).pool_offset.max(0) as u64;
        let t_addr = (*t_pool).gpu_base.wrapping_add(t_off);
        let t_len = ((*tex).width.max(1) as u64).saturating_mul(u64::from((*tex).bpp.max(1)));
        let t_end = t_addr.saturating_add(t_len);
        !(t_addr < w_end && addr < t_end)
    });
}

/// Syncs any un-written CPU gaps into the pool's mapped Vulkan buffer (unless `already_synced`) and records the
/// GPU-written range in both persistent `gpu_written_ssbos` and per-batch `sc.shader_writes`.
pub(crate) unsafe fn record_pool_shader_write_locked(
    sc: &mut OvkSubmitCtx,
    pool: *mut OuncePool,
    poff: usize,
    range_bytes: usize,
    already_synced: bool,
) {
    if pool.is_null() || range_bytes == 0 || poff.saturating_add(range_bytes) > (*pool).size {
        return;
    }
    let addr = (*pool).gpu_base.saturating_add(poff as u64);
    let w_end = addr.saturating_add(range_bytes as u64);
    if sc.gpu_wr_cache_gen == GPU_WRITTEN_GEN.load(Ordering::Acquire)
        && shader_writes::is_fully_covered(&sc.shader_writes, addr, range_bytes as u64)
    {
        prune_unaligned_tb_views(sc, addr, w_end);
        return;
    }
    let exact_live = {
        let vk = OVK_VK.lock();
        vk.gpu_written_ssbos.iter().any(|r| r.is_covering_all_live(addr, range_bytes as u64))
    };
    if !exact_live {
        if !already_synced && !(*pool).cpu.is_null() && !(*pool).mapped.is_null() {
            let mut live_buf = [(0u64, 0u64); 128];
            let (cnt, trunc, _, _) =
                collect_live_persistent_for_pool(addr, range_bytes as u64, pool, sc.batch_gen, &mut live_buf);
            sync_pool_cpu_gaps(
                &sc.shader_writes,
                &live_buf[..cnt],
                trunc,
                pool,
                poff,
                addr,
                range_bytes as u64,
                true,
                Some(&mut sc.synced_cpu_gaps),
            );
        }
        let new_range = if !(*pool).cpu.is_null() {
            shader_writes::GpuWrittenRange::from_cpu_slice(
                addr,
                core::slice::from_raw_parts((*pool).cpu.add(poff), range_bytes),
            )
        } else {
            shader_writes::GpuWrittenRange::without_cpu(addr, range_bytes as u64)
        };
        {
            let mut vk = OVK_VK.lock();
            shader_writes::record_gpu_written(&mut vk.gpu_written_ssbos, new_range);
            sync_gpu_written_meta(&vk.gpu_written_ssbos);
            sc.gpu_wr_cache.clear();
            for r in &vk.gpu_written_ssbos {
                sc.gpu_wr_cache.push((r.addr, r.addr.saturating_add(r.len)));
            }
            sc.gpu_wr_cache_gen = GPU_WRITTEN_GEN.load(Ordering::Acquire);
            sc.validated_gpu_reads.clear();
        }
        bump_persistent_buf_epoch();
        crate::ovk_vk::core::bump_cached_pool_epoch();
        invalidate_static_buf_range(addr, range_bytes);
    }
    prune_unaligned_tb_views(sc, addr, w_end);
    if !shader_writes::record(&mut sc.shader_writes, addr, range_bytes as u64)
        && !SHADER_WRITES_FULL.swap(true, Ordering::Relaxed)
    {
        log_rust_locked(format_args!(
            "[ouncevk] more than {} shader-written ranges in one batch: a draw can read vertices from before the write",
            shader_writes::SHADER_WRITES_CAP
        ));
    }
}

unsafe fn ensure_tf_active_for_draw_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    vs: *const CachedShader,
    dummy_buf: VkBuffer,
) {
    if !st.tf_active
        || !crate::ovk_vk::xfb::enabled()
        || vs.is_null()
        || !(*vs).has_xfb
        || sc.tf_vk_active
        || sc.cmd.is_null()
    {
        return;
    }
    let Some(last) = (0..4).rev().find(|&b| st.tf_addr[b] != 0) else {
        return;
    };
    let n_tf = last + 1;
    let mut bufs = [dummy_buf; 4];
    let mut offs = [0u64; 4];
    let mut sizes = [4u64; 4];
    for b in 0..n_tf {
        let addr = st.tf_addr[b];
        if addr == 0 {
            continue;
        }
        let Some((pool, poff, pavail)) = find_pool_range_for_gpu(addr) else {
            continue;
        };
        if (*pool).vk_buf == VK_NULL_HANDLE {
            ensure_pool_vk_buffer(pool);
        }
        if (*pool).vk_buf != VK_NULL_HANDLE && (poff & 3) == 0 && pavail >= 4 {
            let range_bytes = if st.tf_size[b] > 0 { (st.tf_size[b] as usize).min(pavail) } else { pavail };
            if range_bytes >= 4 {
                bufs[b] = (*pool).vk_buf;
                offs[b] = poff as u64;
                sizes[b] = range_bytes as u64;
                record_pool_shader_write_locked(sc, pool, poff, range_bytes, range_bytes > 16 * 1024 * 1024);
            }
        }
    }
    crate::ovk_vk::xfb::cmd_bind_tf_buffers(sc.cmd, 0, n_tf as u32, bufs.as_ptr(), offs.as_ptr(), sizes.as_ptr());
    sc.tf_counter_buf = VK_NULL_HANDLE;
    sc.tf_counter_off = 0;
    if st.tf_control != 0 {
        if let Some((ctrl_pool, ctrl_poff, ctrl_avail)) = find_pool_range_for_gpu(st.tf_control) {
            if (*ctrl_pool).vk_buf == VK_NULL_HANDLE {
                ensure_pool_vk_buffer(ctrl_pool);
            }
            if (*ctrl_pool).vk_buf != VK_NULL_HANDLE && (ctrl_poff & 3) == 0 && ctrl_avail >= 4 {
                let rec_sz = 32usize.min(ctrl_avail);
                record_pool_shader_write_locked(sc, ctrl_pool, ctrl_poff, rec_sz, false);
                sc.tf_counter_buf = (*ctrl_pool).vk_buf;
                sc.tf_counter_off = ctrl_poff as u64;
            }
        }
    }
    crate::ovk_vk::xfb::cmd_begin_tf(sc.cmd);
    sc.tf_vk_active = true;
    static TF_DRAW_LOG: AtomicU32 = AtomicU32::new(0);
    if TF_DRAW_LOG.fetch_add(1, Ordering::Relaxed) < 6 {
        log_rust_locked(format_args!(
            "[ouncevk] tf draw vs={:016x} n_tf={} sizes={:?}",
            u64::from_be_bytes((*vs).hash),
            n_tf,
            &sizes[..n_tf]
        ));
    }
}

#[inline]
pub(crate) fn choose_storage_image_descriptor_view(
    stex: &OunceTexture,
    slot_has_view: bool,
    slot_view: crate::vk_ffi::VkImageView,
    slot_storage_ok: bool,
    active_rt: bool,
    dummy_storage_view: crate::vk_ffi::VkImageView,
) -> crate::vk_ffi::VkImageView {
    let dec = select_storage_image_view(
        true,
        stex.vk_storage_ok,
        active_rt,
        slot_has_view,
        slot_view != VK_NULL_HANDLE,
        slot_storage_ok,
    );
    match dec {
        StorageImageViewChoice::SlotView => slot_view,
        StorageImageViewChoice::BaseTexView => {
            if stex.vk_view != VK_NULL_HANDLE {
                stex.vk_view
            } else if stex.vk_sample_view != VK_NULL_HANDLE && stex.swizzle == [2, 3, 4, 5] {
                stex.vk_sample_view
            } else {
                dummy_storage_view
            }
        }
        StorageImageViewChoice::Dummy => dummy_storage_view,
    }
}

#[inline]
fn sort_dyn_offsets(pairs: &mut [(u32, u32)]) {
    for i in 1..pairs.len() {
        let cur = pairs[i];
        let mut j = i;
        while j > 0 && pairs[j - 1].0 > cur.0 {
            pairs[j] = pairs[j - 1];
            j -= 1;
        }
        pairs[j] = cur;
    }
}

#[inline]
fn hash_desc_entries(dsl: u64, entries: &[BoundDescEntry]) -> u64 {
    let mut h = dsl.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (entries.len() as u64);
    for e in entries {
        let w0 = (u64::from(e.binding) << 32) | u64::from(e.desc_type);
        h = (h ^ w0).rotate_left(19).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = (h ^ e.a).rotate_left(23).wrapping_mul(0x94D0_49BB_1331_11EB);
        h = (h ^ e.b).rotate_left(29).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = (h ^ e.c).rotate_left(31).wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    h ^ (h >> 33)
}

const MAX_DYN_UBO_PER_STAGE: usize = 16;

#[derive(Copy, Clone, Default)]
struct ResolvedDescSet {
    dset: VkDescriptorSet,
    n_dyn: u8,
    dyn_offsets: [u32; MAX_DYN_UBO_PER_STAGE],
    needs_bind: bool,
    cache_slot: Option<usize>,
    dummy_buf_hits: u32,
    dummy_tex_hits: u32,
    wrote_storage: bool,
    read_gpu_storage: bool,
    write_ranges: [(u64, u64); 4],
    write_len: u8,
    write_overflow: bool,
    read_ranges: [(u64, u64); 4],
    read_len: u8,
    read_overflow: bool,
}

fn coalesce_bind_runs(needs_bind: [bool; 3]) -> [(u8, u8); 3] {
    let mut runs = [(0u8, 0u8); 3];
    let mut n_runs = 0usize;
    let mut i = 0usize;
    while i < 3 {
        if needs_bind[i] {
            let start = i;
            let mut j = i + 1;
            while j < 3 && needs_bind[j] {
                j += 1;
            }
            runs[n_runs] = (start as u8, (j - start) as u8);
            n_runs += 1;
            i = j;
        } else {
            i += 1;
        }
    }
    runs
}

#[allow(clippy::too_many_arguments)]
unsafe fn bind_shader_descriptor_set_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    prog: *mut OunceProgram,
    prog_idx: usize,
    cs: *const CachedShader,
    pipe_layout: VkPipelineLayout,
    set_idx: u32,
    bind_point: u32,
) -> Option<(u32, u32)> {
    let r = resolve_shader_descriptor_set_locked(sc, st, prog, prog_idx, cs, pipe_layout, set_idx, bind_point)?;
    if r.needs_bind && r.dset != VK_NULL_HANDLE {
        let vk_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };
        let n_dyn = r.n_dyn as usize;
        let dyn_ptr = if n_dyn > 0 { r.dyn_offsets.as_ptr() } else { null() };
        vkCmdBindDescriptorSets(sc.cmd, bind_point, pipe_layout, set_idx, 1, &r.dset, n_dyn as u32, dyn_ptr);
        if let Some(cs_slot) = r.cache_slot {
            sc.bound_desc[cs_slot].bound_on_cmd = true;
        }
        if sc.prof_sample {
            sc.prof_desc_vk += crate::ffi_switch::arm_get_system_tick().saturating_sub(vk_t0);
        }
    }
    Some((r.dummy_buf_hits, r.dummy_tex_hits))
}

#[allow(clippy::too_many_arguments)]
unsafe fn resolve_shader_descriptor_set_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    prog: *mut OunceProgram,
    prog_idx: usize,
    cs: *const CachedShader,
    pipe_layout: VkPipelineLayout,
    set_idx: u32,
    bind_point: u32,
) -> Option<ResolvedDescSet> {
    if cs.is_null() || pipe_layout == VK_NULL_HANDLE {
        return Some(ResolvedDescSet::default());
    }
    let cs_ref = &*cs;
    let (
        dev,
        desc_pool,
        empty_dsl,
        dummy_buf,
        support_buf,
        dummy_view,
        dummy_sampler,
        dummy_storage_view,
        dummy_texel_view,
        min_ssbo_align,
        has_r2,
    ) = if !sc.dev.is_null() {
        (
            sc.dev,
            sc.desc_pool,
            sc.empty_dsl,
            sc.dummy_buf,
            sc.support_buf,
            sc.dummy_view,
            sc.dummy_sampler,
            sc.dummy_storage_view,
            sc.dummy_texel_view,
            sc.min_ssbo_align,
            sc.has_robust_buffer_access2,
        )
    } else {
        let vk = OVK_VK.lock();
        (
            vk.dev,
            vk.slots[sc.slot].desc_pool,
            vk.empty_dsl,
            vk.dummy_buf,
            vk.support_buf,
            vk.dummy_view,
            vk.dummy_sampler,
            vk.dummy_storage_view,
            vk.dummy_texel_view,
            vk.phys_props.limits.minStorageBufferOffsetAlignment.max(16),
            vk.has_robust_buffer_access2,
        )
    };
    if cs_ref.bindings.is_empty() || cs_ref.dsl == VK_NULL_HANDLE || cs_ref.dsl == empty_dsl {
        return Some(ResolvedDescSet::default());
    }

    let _cap = cs_ref.bindings.len().min(MAX_SHADER_BINDINGS);
    let mut entries: [MaybeUninit<BoundDescEntry>; MAX_SHADER_BINDINGS] =
        [const { MaybeUninit::uninit() }; MAX_SHADER_BINDINGS];
    let mut n_writes = 0usize;
    let mut dummy_buf_hits = 0u32;
    let mut dummy_tex_hits = 0u32;
    let mut wrote_storage = false;
    let mut read_gpu_storage = false;
    let mut write_ranges = [(0u64, 0u64); 4];
    let mut write_len = 0u8;
    let mut write_overflow = false;
    let mut read_ranges = [(0u64, 0u64); 4];
    let mut read_len = 0u8;
    let mut read_overflow = false;
    let mut dyn_pairs: [(u32, u32); 16] = [(0, 0); 16];
    let mut n_dyn = 0usize;

    let ns = map_nvn_stage_slot(cs_ref.stage as i32)?;
    let initial_flushes = sc.flush_count;
    let up_buf = if sc.upload_buf != VK_NULL_HANDLE { sc.upload_buf } else { upload_buf_handle() };
    let tex_epoch_snap = crate::ovk_nvn::current_tex_slot_epoch();
    let hang_on = crate::ovk_vk::hang_batch::enabled();
    let pass_dump_on = crate::ovk_vk::cmd_capture::pass_dump_active();
    let diag_cap_on = crate::ovk_vk::diag_frame::is_capturing();
    let watch_on = crate::ovk_vk::cmd_capture::watch_active();
    let res_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };

    for (bidx, b) in cs_ref.bindings.iter().take(MAX_SHADER_BINDINGS).enumerate() {
        let b_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };
        let is_tb = cs_ref.binding_is_texel_buf.get(bidx).copied().unwrap_or(false);
        let is_tb_stor = cs_ref.binding_texel_storage.get(bidx).copied().unwrap_or(false);

        if b.kind == 0 || b.kind == 1 {
            let is_dyn_ubo = b.kind == 0 && bidx < 64 && (cs_ref.dyn_ubo_mask & (1u64 << bidx)) != 0;
            let desc_type = if b.kind == 1 {
                VK_DESCRIPTOR_TYPE_STORAGE_BUFFER
            } else if is_dyn_ubo {
                VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC
            } else {
                VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER
            };
            let mut binfo = VkDescriptorBufferInfo { buffer: dummy_buf, offset: 0, range: 65536 };

            if b.kind == 0 && b.nvn_slot == 1 && !prog.is_null() && !(*prog).c1_data[prog_idx].is_empty() {
                let c1 = &(*prog).c1_data[prog_idx];
                let declared = b.size_bytes as usize;
                let reserve = crate::ovk_vk::uniform_space::reserve(c1.len(), declared);
                if (*prog).c1_buf[prog_idx] != VK_NULL_HANDLE && (*prog).c1_alloc_len[prog_idx] >= reserve {
                    binfo.buffer = (*prog).c1_buf[prog_idx];
                    binfo.offset = (*prog).c1_off[prog_idx];
                    binfo.range = (*prog).c1_range[prog_idx];
                } else if let Some((buf, off, range)) = alloc_const_buf_locked(c1, reserve, declared) {
                    (*prog).c1_buf[prog_idx] = buf;
                    (*prog).c1_off[prog_idx] = off;
                    (*prog).c1_range[prog_idx] = range;
                    (*prog).c1_alloc_len[prog_idx] = reserve;
                    binfo.buffer = buf;
                    binfo.offset = off;
                    binfo.range = range;
                } else if let Some(off) =
                    crate::ovk_vk::upload_stats::with_source(crate::ovk_vk::upload_stats::Source::Const, 0, 0, || {
                        alloc_upload_sc_locked(Some(sc), c1.len(), reserve, c1.as_ptr())
                    })
                {
                    binfo.buffer = up_buf;
                    binfo.offset = off as u64;
                    binfo.range = crate::ovk_vk::uniform_space::range(c1.len(), declared, off, OVK_UPLOAD_CAP);
                }
            } else if b.kind == 0 && b.nvn_slot == 0 && cs_ref.stage as u8 == STAGE_COMPUTE {
                let driver = compute_driver_constants(&st.ssbo_addr[ns], &st.ssbo_size[ns]);
                let bytes = core::mem::size_of_val(&driver);
                let off = alloc_upload_sc_locked(Some(sc), bytes, bytes, driver.as_ptr().cast())?;
                binfo = VkDescriptorBufferInfo { buffer: up_buf, offset: off as u64, range: bytes as u64 };
            } else if b.kind == 0 && b.nvn_slot < 0 && b.binding == 0 && support_buf != VK_NULL_HANDLE {
                binfo.buffer = support_buf;
                binfo.offset = 0;
                binfo.range = crate::ovk_vk::core::OVK_SUPPORT_BUF_SIZE as u64;
                SUPPORT_BUF_BINDS.fetch_add(1, Ordering::Relaxed);
            } else {
                let (addr, usz_u64) = if b.kind == 1 && b.nvn_slot >= 0 && (b.nvn_slot as usize) < OVK_MAX_SSBOS {
                    let sl = b.nvn_slot as usize;
                    (st.ssbo_addr[ns][sl], st.ssbo_size[ns][sl])
                } else if b.kind == 0 && b.nvn_slot >= 3 && ((b.nvn_slot - 3) as usize) < OVK_MAX_UBOS {
                    let sl = (b.nvn_slot - 3) as usize;
                    (st.ubo_addr[ns][sl], st.ubo_size[ns][sl])
                } else {
                    (0, 0)
                };
                if addr != 0 {
                    let usz = if usz_u64 > 0 {
                        usz_u64 as usize
                    } else if b.size_bytes > 0 {
                        b.size_bytes as usize
                    } else {
                        4096
                    };
                    let mut bound_persistent_ssbo = false;
                    if b.kind == 1 && (b.writable != 0 || range_overlaps_gpu_writes_cached(sc, addr, usz as u64)) {
                        if let Some((pool, poff, pavail)) = find_pool_range_for_gpu_cached(sc, addr) {
                            if b.writable != 0 && (*pool).vk_buf == VK_NULL_HANDLE {
                                ensure_pool_vk_buffer(pool);
                            }
                            if (*pool).vk_buf != VK_NULL_HANDLE
                                && !(*pool).mapped.is_null()
                                && (poff as u64 % min_ssbo_align) == 0
                            {
                                let range_bytes = usz.min(pavail);
                                if range_bytes > 0 {
                                    if b.writable != 0 {
                                        record_pool_shader_write_locked(sc, pool, poff, range_bytes, false);
                                        binfo.buffer = (*pool).vk_buf;
                                        binfo.offset = poff as u64;
                                        binfo.range = range_bytes as u64;
                                        bound_persistent_ssbo = true;
                                        wrote_storage = true;
                                        ranges_push(
                                            &mut write_ranges,
                                            &mut write_len,
                                            &mut write_overflow,
                                            addr,
                                            addr.saturating_add(range_bytes as u64),
                                        );
                                    } else if !sc.shader_writes.is_empty()
                                        && shader_writes::is_fully_covered(&sc.shader_writes, addr, range_bytes as u64)
                                    {
                                        binfo.buffer = (*pool).vk_buf;
                                        binfo.offset = poff as u64;
                                        binfo.range = range_bytes as u64;
                                        bound_persistent_ssbo = true;
                                        read_gpu_storage = true;
                                        ranges_push(
                                            &mut read_ranges,
                                            &mut read_len,
                                            &mut read_overflow,
                                            addr,
                                            addr.saturating_add(range_bytes as u64),
                                        );
                                    } else if sc.gpu_wr_cache_gen == GPU_WRITTEN_GEN.load(Ordering::Acquire)
                                        && shader_writes::is_fully_covered(
                                            &sc.validated_gpu_reads,
                                            addr,
                                            range_bytes as u64,
                                        )
                                    {
                                        RO_SSBO_GPU_HIT.fetch_add(1, Ordering::Relaxed);
                                        binfo.buffer = (*pool).vk_buf;
                                        binfo.offset = poff as u64;
                                        binfo.range = range_bytes as u64;
                                        bound_persistent_ssbo = true;
                                        read_gpu_storage = true;
                                        ranges_push(
                                            &mut read_ranges,
                                            &mut read_len,
                                            &mut read_overflow,
                                            addr,
                                            addr.saturating_add(range_bytes as u64),
                                        );
                                    } else {
                                        let mut live_buf = [(0u64, 0u64); 128];
                                        let (cnt, trunc, had_overlap, all_live) = collect_live_persistent_for_pool(
                                            addr,
                                            range_bytes as u64,
                                            pool,
                                            sc.batch_gen,
                                            &mut live_buf,
                                        );
                                        let batch_hit =
                                            shader_writes::overlaps_any(&sc.shader_writes, addr, range_bytes as u64);
                                        if had_overlap && !all_live {
                                            RO_SSBO_CPU_EVICT.fetch_add(1, Ordering::Relaxed);
                                        }
                                        if batch_hit || all_live || trunc || cnt > 0 {
                                            if !batch_hit && all_live {
                                                RO_SSBO_GPU_HIT.fetch_add(1, Ordering::Relaxed);
                                                if sc.gpu_wr_cache_gen == GPU_WRITTEN_GEN.load(Ordering::Acquire) {
                                                    shader_writes::record(
                                                        &mut sc.validated_gpu_reads,
                                                        addr,
                                                        range_bytes as u64,
                                                    );
                                                }
                                            }
                                            if !all_live {
                                                sync_pool_cpu_gaps(
                                                    &sc.shader_writes,
                                                    &live_buf[..cnt],
                                                    trunc,
                                                    pool,
                                                    poff,
                                                    addr,
                                                    range_bytes as u64,
                                                    false,
                                                    Some(&mut sc.synced_cpu_gaps),
                                                );
                                            }
                                            binfo.buffer = (*pool).vk_buf;
                                            binfo.offset = poff as u64;
                                            binfo.range = range_bytes as u64;
                                            bound_persistent_ssbo = true;
                                            read_gpu_storage = true;
                                            ranges_push(
                                                &mut read_ranges,
                                                &mut read_len,
                                                &mut read_overflow,
                                                addr,
                                                addr.saturating_add(range_bytes as u64),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let max_read = cs_ref.binding_max_ubo_read.get(bidx).copied().unwrap_or(0) as usize;
                    let eff_usz = if b.kind == 0 { effective_ubo_upload_size(usz, max_read) } else { usz };
                    let eff_declared = if b.kind == 0 {
                        let decl = if max_read > 0 {
                            if b.size_bytes > 0 {
                                max_read.min(b.size_bytes as usize)
                            } else {
                                max_read
                            }
                        } else {
                            b.size_bytes as usize
                        };
                        decl.min(65536)
                    } else {
                        b.size_bytes as usize
                    };
                    let ubo_reserve = if b.kind == 0 {
                        crate::ovk_vk::uniform_space::reserve_for(eff_usz, eff_declared, has_r2)
                    } else {
                        0
                    };
                    if !bound_persistent_ssbo && b.kind == 1 {
                        let min_sz = (b.size_bytes as usize).max(256);
                        let ssbo_range = align_u32(usz.max(min_sz) as u32, 256) as usize;
                        let cur_pe = current_persistent_buf_epoch();
                        let pbuf_hit = match lookup_pbuf_fast(sc, addr, ssbo_range, min_ssbo_align as usize, cur_pe) {
                            PbufLookup::Hit(buf, off, _) => Some((buf, off)),
                            PbufLookup::Dynamic => None,
                            PbufLookup::Miss => {
                                try_bind_persistent_buf_after_miss(sc, addr, ssbo_range, min_ssbo_align as usize)
                                    .filter(|&(_, _, len, _)| len >= ssbo_range)
                                    .map(|(buf, off, _, _)| (buf, off))
                            }
                        };
                        if let Some((buf, off)) = pbuf_hit {
                            binfo.buffer = buf;
                            binfo.offset = off;
                            binfo.range = ssbo_range as u64;
                            bound_persistent_ssbo = true;
                        }
                    }
                    if !bound_persistent_ssbo {
                        let min_sz = (b.size_bytes as usize).max(256);
                        // A uniform buffer takes its data and the zeros behind it (uniform_space); a storage buffer
                        // keeps its whole declared size, since a shader can write it.
                        let (site, reserve, cache_align) = if b.kind == 1 {
                            (crate::ovk_vk::upload_stats::Source::Ssbo, min_sz, min_sz)
                        } else {
                            (crate::ovk_vk::upload_stats::Source::Ubo, ubo_reserve, 256)
                        };
                        if let Some(off) =
                            upload_slice_cached_locked(Some(sc), addr, eff_usz, reserve, cache_align, site)
                        {
                            binfo.buffer = up_buf;
                            binfo.offset = off as u64;
                            binfo.range = if b.kind == 1 {
                                align_u32(usz.max(min_sz) as u32, 256) as u64
                            } else {
                                crate::ovk_vk::uniform_space::range_for(
                                    eff_usz,
                                    eff_declared,
                                    off,
                                    OVK_UPLOAD_CAP,
                                    has_r2,
                                )
                            };
                            if watch_on {
                                let mut avail = 0usize;
                                let guest = ovk_cpu_ptr_range(addr, &mut avail);
                                crate::ovk_vk::cmd_capture::watch_input(
                                    sc,
                                    if b.kind == 1 { "ssbo" } else { "ubo" },
                                    cs_ref.stage as u8,
                                    b.nvn_slot as u8,
                                    addr,
                                    eff_usz.min(avail),
                                    guest,
                                    upload_ptr_base().add(off),
                                );
                            }
                        }
                    }
                }
            }
            if binfo.buffer == dummy_buf {
                dummy_buf_hits += 1;
            }
            if hang_on {
                crate::ovk_vk::hang_batch::note_detail(format_args!(
                    "stage {} binding {} kind={} slot={} dyn={} buf=0x{:x} off={} range={} dummy={}",
                    cs_ref.stage,
                    b.binding,
                    b.kind,
                    b.nvn_slot,
                    is_dyn_ubo,
                    binfo.buffer,
                    binfo.offset,
                    binfo.range,
                    binfo.buffer == dummy_buf
                ));
            }
            if is_dyn_ubo {
                let dyn_off = u32::try_from(binfo.offset).unwrap_or(0);
                binfo.offset = 0;
                if n_dyn < dyn_pairs.len() {
                    dyn_pairs[n_dyn] = (b.binding, dyn_off);
                    n_dyn += 1;
                }
            }
            entries[n_writes].write(BoundDescEntry {
                binding: b.binding,
                desc_type,
                a: binfo.buffer,
                b: binfo.offset,
                c: binfo.range,
            });
            n_writes += 1;
            if sc.prof_sample {
                let dt = crate::ffi_switch::arm_get_system_tick().saturating_sub(b_t0);
                if b.kind == 1 {
                    sc.prof_desc_ssbo += dt;
                } else {
                    sc.prof_desc_ubo += dt;
                }
            }
        } else if is_tb && matches!(b.kind, 2 | 4 | 5) {
            let desc_type = if is_tb_stor || b.kind == 5 {
                VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER
            } else {
                VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER
            };
            let mut bv = dummy_texel_view;
            if b.has_tex_source() {
                let stex = bound_texture(st, ns, b, b.kind == 5 || is_tb_stor, None, None);
                let mut why = "no texture is bound to the slot";
                if !stex.is_null() {
                    let was_dirty = (*stex).is_content_dirty();
                    match texel_buffer_view_for_submit_locked(sc, stex, is_tb_stor || b.kind == 5) {
                        Ok(real_bv) if real_bv != VK_NULL_HANDLE => {
                            bv = real_bv;
                            TEXEL_BUF_DRAWS.fetch_add(1, Ordering::Relaxed);
                            let pool = (*stex).pool;
                            if !pool.is_null() {
                                if let Some((poff, range_bytes)) = texel_buffer_byte_range(
                                    (*stex).target,
                                    (*stex).width,
                                    (*stex).height,
                                    (*stex).depth,
                                    (*stex).bpp,
                                    (*stex).pool_offset,
                                    (*pool).size,
                                ) {
                                    let tb_addr = (*pool).gpu_base.saturating_add(poff as u64);
                                    if (is_tb_stor || b.kind == 5) && (b.writable != 0 || b.kind == 5) {
                                        record_pool_shader_write_locked(sc, pool, poff, range_bytes, was_dirty);
                                        wrote_storage = true;
                                        ranges_push(
                                            &mut write_ranges,
                                            &mut write_len,
                                            &mut write_overflow,
                                            tb_addr,
                                            tb_addr.saturating_add(range_bytes as u64),
                                        );
                                    } else if range_overlaps_gpu_writes_cached(sc, tb_addr, range_bytes as u64) {
                                        read_gpu_storage = true;
                                        ranges_push(
                                            &mut read_ranges,
                                            &mut read_len,
                                            &mut read_overflow,
                                            tb_addr,
                                            tb_addr.saturating_add(range_bytes as u64),
                                        );
                                    }
                                }
                            }
                            crate::ovk_vk::cmd_capture::watch_input_texel(
                                sc,
                                cs_ref.stage as u8,
                                b.nvn_slot.max(0) as u8,
                                stex,
                            );
                            why = if was_dirty {
                                "its own view, content copied from the pool now"
                            } else {
                                "its own view, content not copied (not marked as changed)"
                            };
                        }
                        Ok(_) => why = "the view is null",
                        Err(reason) => {
                            why = reason;
                            static TEXEL_ERR_LOGS: AtomicU32 = AtomicU32::new(0);
                            let err_idx = TEXEL_ERR_LOGS.fetch_add(1, Ordering::Relaxed);
                            if err_idx < 8 {
                                log_rust_locked(format_args!(
                                    "[ouncevk] texel-buf err #{}: stage={} slot={} key=0x{:x} fmt={} w={} off={} align={}: {}",
                                    err_idx + 1,
                                    cs_ref.stage,
                                    b.nvn_slot,
                                    (*stex).key_obj,
                                    (*stex).vk_format,
                                    (*stex).width,
                                    (*stex).pool_offset,
                                    crate::ovk_vk::init::min_texel_buf_align(),
                                    reason
                                ));
                            }
                        }
                    }
                }
                // In a batch that is captured, each texture buffer of each draw gets a trace line.
                if pass_dump_on {
                    let (key, format, width, offset) = if stex.is_null() {
                        (0, 0, 0, 0)
                    } else {
                        ((*stex).key_obj, (*stex).vk_format, (*stex).width, (*stex).pool_offset)
                    };
                    crate::trace_locked!(
                        Channel::Texture,
                        "texture buffer at draw {}: stage={} binding={} slot={} key=0x{:x} format={} width={} pool_offset={}: {}",
                        sc.draw_count,
                        cs_ref.stage,
                        b.binding,
                        b.nvn_slot,
                        key,
                        format,
                        width,
                        offset,
                        why
                    );
                }
            }
            if bv == dummy_texel_view {
                dummy_tex_hits += 1;
            }
            entries[n_writes].write(BoundDescEntry { binding: b.binding, desc_type, a: bv, b: 0, c: 0 });
            n_writes += 1;
        } else if b.kind == 5 {
            let desc_type = VK_DESCRIPTOR_TYPE_STORAGE_IMAGE;
            let mut chosen_view = dummy_storage_view;
            if b.has_tex_source() {
                let mut slot_idx: Option<usize> = None;
                let stex = bound_texture(st, ns, b, true, Some(&mut slot_idx), None);
                if !stex.is_null() {
                    let slot_has_view = if let Some(idx) = slot_idx {
                        NVN_TABLES.lock().tex_slots.get(idx).map(|s| s.has_view).unwrap_or(false)
                    } else {
                        false
                    };
                    let (sv, slot_ok) = if let (Some(idx), true) = (slot_idx, slot_has_view) {
                        get_slot_view_locked(idx)
                    } else {
                        let _ = ensure_texture_locked(stex);
                        (VK_NULL_HANDLE, false)
                    };
                    let active_rt = is_active_rt_locked(sc, stex);
                    chosen_view = choose_storage_image_descriptor_view(
                        &*stex,
                        slot_has_view,
                        sv,
                        slot_ok,
                        active_rt,
                        dummy_storage_view,
                    );
                }
            }
            if chosen_view == dummy_storage_view {
                dummy_tex_hits += 1;
            } else if b.writable != 0 {
                wrote_storage = true;
                write_overflow = true;
            } else {
                read_gpu_storage = true;
                read_overflow = true;
            }
            entries[n_writes].write(BoundDescEntry {
                binding: b.binding,
                desc_type,
                a: VK_NULL_HANDLE,
                b: chosen_view,
                c: u64::from(VK_IMAGE_LAYOUT_GENERAL),
            });
            n_writes += 1;
        } else if b.kind == 4 || b.kind == 2 || b.kind == 3 {
            let desc_type = match desc_type_for_kind(b.kind) {
                x if x == VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE => VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                x if x == VK_DESCRIPTOR_TYPE_SAMPLER => VK_DESCRIPTOR_TYPE_SAMPLER,
                _ => VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            };
            let mut iinfo = VkDescriptorImageInfo {
                sampler: dummy_sampler,
                imageView: dummy_view,
                imageLayout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            };
            if b.has_tex_source() {
                let mut slot_idx: Option<usize> = None;
                let mut stex = null_mut();
                let mut smp = dummy_sampler;
                if b.kind != 3 {
                    // Why the binding keeps the stand-in view, for the trace below.
                    let mut why = "no texture is bound to the slot";
                    let mut has_slot_view = false;
                    let mut cached_slot_view = VK_NULL_HANDLE;
                    let mut dbg_handle = 0u64;
                    if let Some((handle, has_sampler)) = sampled_handle(st, ns, b) {
                        dbg_handle = handle;
                        let (tex, sidx, hv, sv, rsmp) = if let Some(hit) = sc
                            .lookups
                            .as_deref_mut()
                            .and_then(|lk| lk.lookup_tex_handle(handle, has_sampler, tex_epoch_snap))
                        {
                            hit
                        } else {
                            let res = resolve_sampled_tex_single_lock(handle, has_sampler, dummy_sampler);
                            if !res.0.is_null()
                                && (!res.2 || res.3 != VK_NULL_HANDLE)
                                && (!has_sampler || res.4 != VK_NULL_HANDLE)
                                && crate::ovk_nvn::current_tex_slot_epoch() == tex_epoch_snap
                            {
                                if let Some(lk) = sc.lookups.as_deref_mut() {
                                    lk.insert_tex_handle(
                                        handle,
                                        has_sampler,
                                        res.0,
                                        res.1,
                                        res.2,
                                        res.3,
                                        res.4,
                                        tex_epoch_snap,
                                    );
                                }
                            }
                            res
                        };
                        stex = tex;
                        slot_idx = sidx;
                        has_slot_view = hv;
                        cached_slot_view = sv;
                        if has_sampler {
                            smp = rsmp;
                        }
                        why = "the handle of the slot gives no texture";
                    }
                    if !stex.is_null() {
                        why = if is_active_color_rt_locked(sc, stex)
                            && (*stex).current_layout() != VK_IMAGE_LAYOUT_GENERAL
                        {
                            "the texture is a colour target of this pass"
                        } else if !matches!(
                            (*stex).current_layout(),
                            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL | VK_IMAGE_LAYOUT_GENERAL
                        ) {
                            "the layout of the image is not one for sampling"
                        } else {
                            "the texture has no view"
                        };
                    }
                    let mut view_kind = "dummy";
                    if !stex.is_null()
                        && (!is_active_color_rt_locked(sc, stex) || (*stex).current_layout() == VK_IMAGE_LAYOUT_GENERAL)
                        && matches!(
                            (*stex).current_layout(),
                            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL | VK_IMAGE_LAYOUT_GENERAL
                        )
                    {
                        let (mut sv, mut vk_k) = if (*stex).vk_created {
                            if !has_slot_view {
                                ((*stex).vk_sample_view, "sample")
                            } else if cached_slot_view != VK_NULL_HANDLE {
                                (cached_slot_view, "slot")
                            } else if let Some(idx) = slot_idx {
                                (get_slot_view_locked(idx).0, "slot")
                            } else {
                                ((*stex).vk_sample_view, "sample")
                            }
                        } else if let Some(idx) = slot_idx {
                            (get_slot_view_locked(idx).0, "slot")
                        } else {
                            ((*stex).vk_sample_view, "sample")
                        };
                        if sv != VK_NULL_HANDLE && b.expected_view != EXPECTED_VIEW_ANY {
                            let desired_vt = if b.expected_view == EXPECTED_VIEW_CUBE {
                                VK_IMAGE_VIEW_TYPE_CUBE
                            } else {
                                VK_IMAGE_VIEW_TYPE_CUBE_ARRAY
                            };
                            let actual_vt = if has_slot_view {
                                if let Some(idx) = slot_idx {
                                    let tbl = NVN_TABLES.lock();
                                    if let Some(s) = tbl.tex_slots.get(idx) {
                                        if s.vk_view != VK_NULL_HANDLE && sv == s.vk_view {
                                            let eff_target = if (s.view.flags & OVK_VIEW_HAS_TARGET) != 0 {
                                                s.view.target as i32
                                            } else {
                                                (*stex).target
                                            };
                                            nvn_target_to_vk_view_type(eff_target)
                                        } else {
                                            nvn_target_to_vk_view_type((*stex).target)
                                        }
                                    } else {
                                        nvn_target_to_vk_view_type((*stex).target)
                                    }
                                } else {
                                    nvn_target_to_vk_view_type((*stex).target)
                                }
                            } else {
                                nvn_target_to_vk_view_type((*stex).target)
                            };
                            if actual_vt != desired_vt {
                                let cv = get_or_create_cube_view_locked(stex, desired_vt);
                                if cv != VK_NULL_HANDLE {
                                    sv = cv;
                                    vk_k = "cube";
                                }
                            }
                        }
                        if sv != VK_NULL_HANDLE {
                            why = "";
                            view_kind = vk_k;
                            iinfo.imageView = sv;
                            if (*stex).current_layout() == VK_IMAGE_LAYOUT_GENERAL {
                                iinfo.imageLayout = VK_IMAGE_LAYOUT_GENERAL;
                            }
                            if is_active_depth_rt_locked(sc, stex) {
                                RO_DEPTH_SAMPLE_DRAWS.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    if hang_on {
                        crate::ovk_vk::hang_batch::note_detail(format_args!(
                            "stage {} binding {} slot {} exp={} has_v={} vk_kind={} samples {} ({}): {}",
                            cs_ref.stage,
                            b.binding,
                            b.nvn_slot,
                            b.expected_view,
                            has_slot_view,
                            view_kind,
                            crate::ovk_vk::hang_batch::texture_text(stex),
                            if why.is_empty() { "its own view" } else { why },
                            if iinfo.imageView == dummy_view { "stand-in view" } else { "real view" }
                        ));
                        let (view_copy, smp_copy) = {
                            let tbl = NVN_TABLES.lock();
                            let v = if has_slot_view {
                                slot_idx.and_then(|idx| tbl.tex_slots.get(idx)).map(|s| s.view)
                            } else {
                                None
                            };
                            let sp = sampled_handle(st, ns, b)
                                .filter(|&(_, hs)| hs)
                                .and_then(|(h, _)| tbl.samp_slots.get((h >> 32) as usize))
                                .filter(|s| s.has_sampler)
                                .map(|s| s.params);
                            (v, sp)
                        };
                        if let Some(v) = view_copy {
                            crate::ovk_vk::hang_batch::note_detail(format_args!(
                                "  view=(fl=0x{:x} tgt={} fmt={} lv={}+{} ly={}+{} sw={:?} ds={})",
                                v.flags,
                                v.target,
                                v.format,
                                v.min_level,
                                v.num_levels,
                                v.min_layer,
                                v.num_layers,
                                v.swizzle,
                                v.depth_stencil
                            ));
                        }
                        if let Some(sp) = smp_copy {
                            crate::ovk_vk::hang_batch::note_detail(format_args!(
                                "  smp=(min={} mag={} w={}/{}/{} cmp={}/{} lod={:.2}..{:.2} bias={:.2} aniso={:.1})",
                                sp.min_filter,
                                sp.mag_filter,
                                sp.wrap_s,
                                sp.wrap_t,
                                sp.wrap_r,
                                sp.compare_mode,
                                sp.compare_func,
                                sp.lod_min,
                                sp.lod_max,
                                sp.lod_bias,
                                sp.max_anisotropy
                            ));
                        }
                    }
                    // In a batch that is captured, each sampled binding of each draw gets a trace line.
                    if pass_dump_on {
                        let (key, layout, created) = if stex.is_null() {
                            (0, 0, false)
                        } else {
                            ((*stex).key_obj, (*stex).current_layout(), (*stex).vk_created)
                        };
                        crate::trace_locked!(
                            Channel::Texture,
                            "sampled at draw {}: stage={} binding={} slot={} key=0x{:x} layout={} created={} pool_slot={:?}: {}",
                            sc.draw_count,
                            cs_ref.stage,
                            b.binding,
                            b.nvn_slot,
                            key,
                            layout,
                            created,
                            slot_idx,
                            if why.is_empty() { "its own view" } else { why }
                        );
                    }
                    if iinfo.imageView == dummy_view && diag_cap_on {
                        let (tex_key, vk_img, layout, vk_fmt, w, h, active_rt) = if stex.is_null() {
                            (0, 0, 0, 0, 0, 0, false)
                        } else {
                            (
                                (*stex).key_obj,
                                (*stex).vk_img,
                                (*stex).current_layout(),
                                (*stex).vk_format,
                                (*stex).width,
                                (*stex).height,
                                is_active_color_rt_locked(sc, stex),
                            )
                        };
                        let (rt0_key, rt0_img) = if sc.cur_num_colors > 0 && !sc.cur_rt_colors[0].is_null() {
                            ((*sc.cur_rt_colors[0]).key_obj, (*sc.cur_rt_colors[0]).vk_img)
                        } else {
                            (0, 0)
                        };
                        crate::ovk_vk::diag_frame::note_dummy_tex(
                            cs_ref.stage as u8,
                            b.binding,
                            b.nvn_slot,
                            b.kind,
                            dbg_handle,
                            tex_key,
                            vk_img,
                            layout,
                            vk_fmt,
                            w,
                            h,
                            rt0_key,
                            rt0_img,
                            active_rt,
                            has_slot_view,
                            why,
                        );
                    }
                }
                if b.kind == 3 {
                    // A binding that is a sampler alone: the slot of the record is the sampler's slot, or UBO-bindless.
                    if b.nvn_slot >= 0 {
                        let ts = b.nvn_slot as usize;
                        if ts < OVK_MAX_SEP_SAMP && st.sep_samp_bound[ns][ts] {
                            smp = resolve_sep_samp_handle(st.sep_samp_handle[ns][ts]);
                        } else if ts < OVK_MAX_TEX_BINDS && st.tex_bound[ns][ts] {
                            smp = resolve_sep_samp_handle(st.tex_handle[ns][ts] >> 32);
                        }
                    } else if let Some(u) = b.ubo_tex {
                        if let Some(sh) = resolve_ubo_sampler_handle(st, ns, u) {
                            smp = resolve_sep_samp_handle(sh);
                        }
                    }
                }
                if b.kind != 2 && smp != VK_NULL_HANDLE {
                    iinfo.sampler = smp;
                }
            }
            if b.kind != 3 && iinfo.imageView == dummy_view {
                dummy_tex_hits += 1;
            }
            entries[n_writes].write(BoundDescEntry {
                binding: b.binding,
                desc_type,
                a: iinfo.sampler,
                b: iinfo.imageView,
                c: iinfo.imageLayout as u64,
            });
            n_writes += 1;
        }
        if sc.prof_sample && !(b.kind == 0 || b.kind == 1) {
            sc.prof_desc_tex += crate::ffi_switch::arm_get_system_tick().saturating_sub(b_t0);
        }
    }

    if sc.prof_sample {
        sc.prof_desc_res += crate::ffi_switch::arm_get_system_tick().saturating_sub(res_t0);
    }
    if sc.flush_count != initial_flushes {
        return None;
    }
    if n_writes == 0 {
        return Some(ResolvedDescSet { dummy_buf_hits, dummy_tex_hits, ..ResolvedDescSet::default() });
    }
    if n_dyn > 1 {
        sort_dyn_offsets(&mut dyn_pairs[..n_dyn]);
    }
    let mut dyn_offsets = [0u32; MAX_DYN_UBO_PER_STAGE];
    for i in 0..n_dyn {
        dyn_offsets[i] = dyn_pairs[i].1;
    }
    let entry_slice = core::slice::from_raw_parts(entries.as_ptr() as *const BoundDescEntry, n_writes);
    let vk_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };

    let gfx_cache_slot = if bind_point == VK_PIPELINE_BIND_POINT_GRAPHICS && (set_idx as usize) < 3 {
        Some(set_idx as usize)
    } else {
        None
    };
    if let Some(cs_slot) = gfx_cache_slot {
        let cache = &mut sc.bound_desc[cs_slot];
        if cache.valid
            && cache.dsl == cs_ref.dsl
            && cache.count as usize == n_writes
            && &cache.entries[..n_writes] == entry_slice
        {
            if cache.bound_on_cmd && cache.n_dyn as usize == n_dyn && cache.dyn_offsets[..n_dyn] == dyn_offsets[..n_dyn]
            {
                sc.stat_dset_l1_skip += 1;
                if sc.prof_sample {
                    sc.prof_desc_vk += crate::ffi_switch::arm_get_system_tick().saturating_sub(vk_t0);
                }
                return Some(ResolvedDescSet {
                    dset: cache.dset,
                    n_dyn: cache.n_dyn,
                    dyn_offsets: cache.dyn_offsets,
                    needs_bind: false,
                    cache_slot: Some(cs_slot),
                    dummy_buf_hits,
                    dummy_tex_hits,
                    wrote_storage,
                    read_gpu_storage,
                    write_ranges,
                    write_len,
                    write_overflow,
                    read_ranges,
                    read_len,
                    read_overflow,
                });
            }
            if cache.dset != VK_NULL_HANDLE {
                sc.stat_dset_l1_dyn += 1;
                cache.pipe_layout = pipe_layout;
                cache.n_dyn = n_dyn as u8;
                cache.dyn_offsets[..n_dyn].copy_from_slice(&dyn_offsets[..n_dyn]);
                if sc.prof_sample {
                    sc.prof_desc_vk += crate::ffi_switch::arm_get_system_tick().saturating_sub(vk_t0);
                }
                return Some(ResolvedDescSet {
                    dset: cache.dset,
                    n_dyn: n_dyn as u8,
                    dyn_offsets,
                    needs_bind: true,
                    cache_slot: Some(cs_slot),
                    dummy_buf_hits,
                    dummy_tex_hits,
                    wrote_storage,
                    read_gpu_storage,
                    write_ranges,
                    write_len,
                    write_overflow,
                    read_ranges,
                    read_len,
                    read_overflow,
                });
            }
        }
    }

    let desc_hash = hash_desc_entries(cs_ref.dsl, entry_slice);
    if let Some(cached_dset) = sc.desc_cache.as_deref().and_then(|dc| dc.lookup(desc_hash, cs_ref.dsl, entry_slice)) {
        sc.stat_dset_l2_hit += 1;
        if let Some(cs_slot) = gfx_cache_slot {
            let cache = &mut sc.bound_desc[cs_slot];
            cache.valid = true;
            cache.bound_on_cmd = false;
            cache.pipe_layout = pipe_layout;
            cache.dsl = cs_ref.dsl;
            cache.dset = cached_dset;
            cache.count = n_writes as u8;
            cache.n_dyn = n_dyn as u8;
            cache.dyn_offsets[..n_dyn].copy_from_slice(&dyn_offsets[..n_dyn]);
            cache.entries[..n_writes].copy_from_slice(entry_slice);
        }
        if sc.prof_sample {
            sc.prof_desc_vk += crate::ffi_switch::arm_get_system_tick().saturating_sub(vk_t0);
        }
        return Some(ResolvedDescSet {
            dset: cached_dset,
            n_dyn: n_dyn as u8,
            dyn_offsets,
            needs_bind: true,
            cache_slot: gfx_cache_slot,
            dummy_buf_hits,
            dummy_tex_hits,
            wrote_storage,
            read_gpu_storage,
            write_ranges,
            write_len,
            write_overflow,
            read_ranges,
            read_len,
            read_overflow,
        });
    }

    sc.stat_dset_alloc += 1;
    let dset = allocate_and_update_desc_set_locked(sc, dev, desc_pool, cs_ref.dsl, entry_slice)?;
    if !entry_slice.iter().any(|e| e.a == up_buf && e.desc_type != VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC) {
        if let Some(dc) = sc.desc_cache.as_deref_mut() {
            dc.insert(desc_hash, cs_ref.dsl, dset, entry_slice);
        }
    }
    if let Some(cs_slot) = gfx_cache_slot {
        let cache = &mut sc.bound_desc[cs_slot];
        cache.valid = true;
        cache.bound_on_cmd = false;
        cache.pipe_layout = pipe_layout;
        cache.dsl = cs_ref.dsl;
        cache.dset = dset;
        cache.count = n_writes as u8;
        cache.n_dyn = n_dyn as u8;
        cache.dyn_offsets[..n_dyn].copy_from_slice(&dyn_offsets[..n_dyn]);
        cache.entries[..n_writes].copy_from_slice(entry_slice);
    }
    if sc.prof_sample {
        sc.prof_desc_vk += crate::ffi_switch::arm_get_system_tick().saturating_sub(vk_t0);
    }
    Some(ResolvedDescSet {
        dset,
        n_dyn: n_dyn as u8,
        dyn_offsets,
        needs_bind: true,
        cache_slot: gfx_cache_slot,
        dummy_buf_hits,
        dummy_tex_hits,
        wrote_storage,
        read_gpu_storage,
        write_ranges,
        write_len,
        write_overflow,
        read_ranges,
        read_len,
        read_overflow,
    })
}

#[inline(never)]
unsafe fn allocate_and_update_desc_set_locked(
    sc: &mut OvkSubmitCtx,
    dev: crate::vk_ffi::VkDevice,
    desc_pool: crate::vk_ffi::VkDescriptorPool,
    dsl: crate::vk_ffi::VkDescriptorSetLayout,
    entry_slice: &[BoundDescEntry],
) -> Option<VkDescriptorSet> {
    let dsai = VkDescriptorSetAllocateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        pNext: null(),
        descriptorPool: desc_pool,
        descriptorSetCount: 1,
        pSetLayouts: &dsl,
    };
    let mut dset: VkDescriptorSet = VK_NULL_HANDLE;
    if vkAllocateDescriptorSets(dev, &dsai, &mut dset) != VK_SUCCESS {
        flush_work_cmd_locked(sc, true);
        // The new command buffer has neither the pipeline nor the previous stages' sets.
        return None;
    }
    sc.desc_alloc_count += 1;

    let n_writes = entry_slice.len().min(MAX_SHADER_BINDINGS);
    let mut writes: [MaybeUninit<VkWriteDescriptorSet>; MAX_SHADER_BINDINGS] =
        [const { MaybeUninit::uninit() }; MAX_SHADER_BINDINGS];
    let mut binfos: [MaybeUninit<VkDescriptorBufferInfo>; MAX_SHADER_BINDINGS] =
        [const { MaybeUninit::uninit() }; MAX_SHADER_BINDINGS];
    let mut iinfos: [MaybeUninit<VkDescriptorImageInfo>; MAX_SHADER_BINDINGS] =
        [const { MaybeUninit::uninit() }; MAX_SHADER_BINDINGS];
    let mut bvinfos: [MaybeUninit<VkBufferView>; MAX_SHADER_BINDINGS] =
        [const { MaybeUninit::uninit() }; MAX_SHADER_BINDINGS];

    for (i, e) in entry_slice.iter().take(n_writes).enumerate() {
        let mut p_buf = null();
        let mut p_img = null();
        let mut p_bv = null();
        if e.desc_type == VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER
            || e.desc_type == VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC
            || e.desc_type == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER
        {
            p_buf = binfos[i].write(VkDescriptorBufferInfo { buffer: e.a, offset: e.b, range: e.c });
        } else if e.desc_type == VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER
            || e.desc_type == VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER
        {
            p_bv = bvinfos[i].write(e.a);
        } else {
            p_img = iinfos[i].write(VkDescriptorImageInfo { sampler: e.a, imageView: e.b, imageLayout: e.c as u32 });
        }
        writes[i].write(VkWriteDescriptorSet {
            sType: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
            pNext: null(),
            dstSet: dset,
            dstBinding: e.binding,
            dstArrayElement: 0,
            descriptorCount: 1,
            descriptorType: e.desc_type,
            pImageInfo: p_img,
            pBufferInfo: p_buf,
            pTexelBufferView: p_bv,
        });
    }
    set_ovk_abort_ctx("vkUpdateDescriptorSets");
    vkUpdateDescriptorSets(dev, n_writes as u32, writes.as_ptr() as *const VkWriteDescriptorSet, 0, null());
    clear_ovk_abort_ctx();
    Some(dset)
}

/// The device's window origin, as the game set it.
pub(crate) fn device_origin() -> WindowOriginMode {
    if OVK_VK.lock().window_origin_mode == 1 {
        WindowOriginMode::UpperLeft
    } else {
        WindowOriginMode::LowerLeft
    }
}

/// `true` when a colour target that is bound now is a window texture. A pass with depth only has none.
pub(crate) unsafe fn bound_targets_have_window(sc: &OvkSubmitCtx) -> bool {
    sc.cur_rt_colors[..sc.cur_num_colors.min(OVK_MAX_COLOR_TARGETS)]
        .iter()
        .any(|&t| !t.is_null() && (*t).is_swapchain_target)
}

/// `kanso_vk::origin::console_rows` for the targets that are bound now: `true` for a lower-left origin when no
/// colour target is a window texture (a pass with depth only is such a pass too).
pub(crate) unsafe fn target_console_rows(sc: &OvkSubmitCtx) -> bool {
    let origin = if !sc.dev.is_null() {
        if sc.window_origin_mode == 1 {
            WindowOriginMode::UpperLeft
        } else {
            WindowOriginMode::LowerLeft
        }
    } else {
        device_origin()
    };
    let rows = console_rows(origin, bound_targets_have_window(sc));
    if rows {
        static FIRST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        if !FIRST.swap(true, core::sync::atomic::Ordering::Relaxed) {
            log_rust_locked(format_args!(
                "[ouncevk] lower-left origin: first draw to a target that is not the window ({}x{}); it keeps the console's rows",
                sc.cur_rt_w, sc.cur_rt_h
            ));
        }
    }
    rows
}

pub(crate) unsafe fn current_scissor_rect(st: &OvkReplayState, w: u32, h: u32, console_rows: bool) -> VkRect2D {
    let origin = scissor_origin(device_origin(), console_rows);
    let r = compute_scissor(st.has_scissor, st.sc_x, st.sc_y, st.sc_w, st.sc_h, w, h, 1.0, 1.0, origin);
    VkRect2D { offset: VkOffset2D { x: r.x, y: r.y }, extent: VkExtent2D { width: r.width, height: r.height } }
}

/// A flush during binding discards the command buffer state. Restart only an unfinished
/// command, once: a command larger than an entire upload slot cannot succeed by retrying.
fn record_with_flush_retry(sc: &mut OvkSubmitCtx, mut record: impl FnMut(&mut OvkSubmitCtx) -> bool) -> bool {
    let initial = sc.flush_count;
    record(sc) || (sc.flush_count != initial && record(sc))
}

#[inline(always)]
unsafe fn stage_vb_dedup(
    sc: &mut OvkSubmitCtx,
    slot: usize,
    buf: VkBuffer,
    off: u64,
    dirty_mask: &mut u32,
    bufs: &mut [VkBuffer; OVK_MAX_VTX_STREAMS],
    offs: &mut [u64; OVK_MAX_VTX_STREAMS],
) {
    if slot < sc.cur_vb.len() {
        if sc.cur_vb[slot] == (buf, off) {
            return;
        }
        sc.cur_vb[slot] = (buf, off);
        *dirty_mask |= 1u32 << slot;
        bufs[slot] = buf;
        offs[slot] = off;
    } else {
        vkCmdBindVertexBuffers(sc.cmd, slot as u32, 1, &buf, &off);
    }
}

#[inline(always)]
unsafe fn bind_ib_dedup(sc: &mut OvkSubmitCtx, buf: VkBuffer, off: u64, idx_type: u32) {
    if sc.cur_ib == (buf, off, idx_type) {
        return;
    }
    sc.cur_ib = (buf, off, idx_type);
    vkCmdBindIndexBuffer(sc.cmd, buf, off, idx_type);
}

#[inline]
fn page_aligned_overlaps(writes: &[(u64, u64)], gpu_addr: u64, size: usize) -> bool {
    if writes.is_empty() || size == 0 {
        return false;
    }
    let pg_addr = gpu_addr & !0xFFFu64;
    let pg_end = gpu_addr.saturating_add(size as u64).saturating_add(0xFFFu64) & !0xFFFu64;
    shader_writes::overlaps_any(writes, pg_addr, pg_end.saturating_sub(pg_addr))
}

#[inline]
unsafe fn lookup_pbuf_fast(sc: &mut OvkSubmitCtx, gpu_addr: u64, size: usize, align: usize, cur_ep: u32) -> PbufLookup {
    if size == 0 || gpu_addr == 0 || page_aligned_overlaps(&sc.shader_writes, gpu_addr, size) {
        return PbufLookup::Miss;
    }
    let Some(lk) = sc.lookups.as_deref_mut() else {
        return PbufLookup::Miss;
    };
    lk.sync_cached_pool_epoch(crate::ovk_vk::core::current_cached_pool_epoch());
    if lk.pbuf_epoch != cur_ep {
        lk.reset_pbufs(cur_ep);
        return PbufLookup::Miss;
    }
    lk.lookup_pbuf(gpu_addr, size, align, sc.batch_gen)
}

unsafe fn try_bind_persistent_buf_after_miss(
    sc: &mut OvkSubmitCtx,
    gpu_addr: u64,
    size: usize,
    align: usize,
) -> Option<(VkBuffer, u64, usize, bool)> {
    match try_bind_persistent_buf_locked(sc, gpu_addr, size, align) {
        PersistentBufResult::Hit(buf, off, len, valid_until_batch, is_cached_pool) => {
            if size > 0 && len >= size && !page_aligned_overlaps(&sc.shader_writes, gpu_addr, size) {
                if let Some(lk) = sc.lookups.as_deref_mut() {
                    lk.insert_pbuf(gpu_addr, len, align, buf, off, valid_until_batch, is_cached_pool);
                }
            }
            Some((buf, off, len, is_cached_pool))
        }
        PersistentBufResult::Dynamic => {
            if let Some(lk) = sc.lookups.as_deref_mut() {
                lk.insert_pbuf_dynamic(gpu_addr);
            }
            None
        }
        PersistentBufResult::Miss => None,
    }
}

unsafe fn prog_declares_stage_cached(sc: &mut OvkSubmitCtx, prog_u64: u64, stage: u8) -> bool {
    let prog = find_prog_cached(sc, prog_u64);
    prog_ptr_declares_stage(prog, stage)
}

#[derive(Clone, Copy)]
enum IndirectKind {
    Standard(VkBuffer, u64),
    TransformFeedback { counter_buf: VkBuffer, counter_off: u64, stride: u32 },
}

#[inline]
unsafe fn write_expanded_quad_indices(
    dst: *mut u32,
    quads: usize,
    is_indexed: bool,
    first_or_idxtype: i32,
    src: *const u8,
) {
    for q in 0..quads {
        let (i0, i1, i2, i3) = if !is_indexed {
            let b = (first_or_idxtype as u32).wrapping_add((q as u32).wrapping_mul(4));
            (b, b.wrapping_add(1), b.wrapping_add(2), b.wrapping_add(3))
        } else {
            let b = q * 4;
            match first_or_idxtype {
                0 => (
                    u32::from(*src.add(b)),
                    u32::from(*src.add(b + 1)),
                    u32::from(*src.add(b + 2)),
                    u32::from(*src.add(b + 3)),
                ),
                2 => {
                    let p = src as *const u32;
                    (
                        core::ptr::read_unaligned(p.add(b)),
                        core::ptr::read_unaligned(p.add(b + 1)),
                        core::ptr::read_unaligned(p.add(b + 2)),
                        core::ptr::read_unaligned(p.add(b + 3)),
                    )
                }
                _ => {
                    let p = src as *const u16;
                    (
                        u32::from(core::ptr::read_unaligned(p.add(b))),
                        u32::from(core::ptr::read_unaligned(p.add(b + 1))),
                        u32::from(core::ptr::read_unaligned(p.add(b + 2))),
                        u32::from(core::ptr::read_unaligned(p.add(b + 3))),
                    )
                }
            }
        };
        let out = dst.add(q * 6);
        *out = i0;
        *out.add(1) = i1;
        *out.add(2) = i2;
        *out.add(3) = i0;
        *out.add(4) = i2;
        *out.add(5) = i3;
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn bind_and_draw_one_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    prog_vs: *mut OunceProgram,
    vs_idx: usize,
    vs: *const CachedShader,
    prog_fs: *mut OunceProgram,
    fs_idx: usize,
    fs: *const CachedShader,
    prog_gs: *mut OunceProgram,
    gs_idx: usize,
    gs: *const CachedShader,
    pipe: VkPipeline,
    pipe_layout: VkPipelineLayout,
    is_indexed: bool,
    mode: i32,
    first_or_idxtype: i32,
    count: i32,
    index_addr: u64,
    base_vertex: i32,
    first_inst: u32,
    inst_cnt: u32,
    indirect: Option<IndirectKind>,
) -> bool {
    if !sc.rp_active || sc.cmd.is_null() {
        return false;
    }

    let dyn_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };
    if sc.cur_pipe != pipe {
        vkCmdBindPipeline(sc.cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);
        if sc.cur_pipe_layout != pipe_layout {
            let empty_dsl = if !sc.dev.is_null() { sc.empty_dsl } else { OVK_VK.lock().empty_dsl };
            let vs_dsl = if !vs.is_null() && (*vs).dsl != VK_NULL_HANDLE { (*vs).dsl } else { empty_dsl };
            let fs_dsl = if !fs.is_null() && (*fs).dsl != VK_NULL_HANDLE { (*fs).dsl } else { empty_dsl };
            let gs_dsl = if !gs.is_null() && (*gs).dsl != VK_NULL_HANDLE { (*gs).dsl } else { empty_dsl };
            let new_dsls = [vs_dsl, fs_dsl, gs_dsl];
            let compat0 = sc.cur_dsls[0] != VK_NULL_HANDLE && sc.cur_dsls[0] == new_dsls[0];
            let compat1 = compat0 && sc.cur_dsls[1] == new_dsls[1];
            let compat2 = compat1 && sc.cur_dsls[2] == new_dsls[2];
            if !compat0 {
                sc.bound_desc[0].bound_on_cmd = false;
            }
            if !compat1 {
                sc.bound_desc[1].bound_on_cmd = false;
            }
            if !compat2 {
                sc.bound_desc[2].bound_on_cmd = false;
            }
            sc.cur_dsls = new_dsls;
        }
        sc.cur_pipe = pipe;
        sc.cur_pipe_layout = pipe_layout;
    }

    let dummy_buf = if !sc.dev.is_null() { sc.dummy_buf } else { OVK_VK.lock().dummy_buf };
    if !sc.dyn_vp_set || !sc.dyn_sc_set || sc.last_vp_sc_ver != sc.vp_sc_ver {
        let (origin_mode, flip_y) = if !sc.dev.is_null() {
            let om = if sc.window_origin_mode == 1 { WindowOriginMode::UpperLeft } else { WindowOriginMode::LowerLeft };
            (om, sc.flip_y)
        } else {
            let vk = OVK_VK.lock();
            let om = if vk.window_origin_mode == 1 { WindowOriginMode::UpperLeft } else { WindowOriginMode::LowerLeft };
            (om, vk.cfg.pack.flip_y)
        };
        let rows = console_rows(origin_mode, bound_targets_have_window(sc));
        let k_vp = compute_viewport(&ViewportInput {
            has_vp: st.has_vp,
            vp_x: st.vp_x,
            vp_y: st.vp_y,
            vp_w: st.vp_w,
            vp_h: st.vp_h,
            has_depth_range: st.has_depth_range,
            depth_near: st.depth_near,
            depth_far: st.depth_far,
            active_w: sc.cur_rt_w,
            active_h: sc.cur_rt_h,
            sx: 1.0,
            sy: 1.0,
            origin_mode,
            flip_y,
            swizzle: st.vp_swizzle,
            console_rows: rows,
        });
        let vp_bits = [
            k_vp.x.to_bits(),
            k_vp.y.to_bits(),
            k_vp.width.to_bits(),
            k_vp.height.to_bits(),
            k_vp.min_depth.to_bits(),
            k_vp.max_depth.to_bits(),
        ];
        if !sc.dyn_vp_set || sc.cur_vp != vp_bits {
            let vp = VkViewport {
                x: k_vp.x,
                y: k_vp.y,
                width: k_vp.width,
                height: k_vp.height,
                minDepth: k_vp.min_depth,
                maxDepth: k_vp.max_depth,
            };
            vkCmdSetViewport(sc.cmd, 0, 1, &vp);
            sc.dyn_vp_set = true;
            sc.cur_vp = vp_bits;
        }
        let sc_origin = scissor_origin(origin_mode, rows);
        let sr = compute_scissor(
            st.has_scissor,
            st.sc_x,
            st.sc_y,
            st.sc_w,
            st.sc_h,
            sc.cur_rt_w,
            sc.cur_rt_h,
            1.0,
            1.0,
            sc_origin,
        );
        let sc_vals = [sr.x, sr.y, sr.width as i32, sr.height as i32];
        if !sc.dyn_sc_set || sc.cur_sc != sc_vals {
            let rect = VkRect2D {
                offset: VkOffset2D { x: sr.x, y: sr.y },
                extent: VkExtent2D { width: sr.width, height: sr.height },
            };
            vkCmdSetScissor(sc.cmd, 0, 1, &rect);
            sc.dyn_sc_set = true;
            sc.cur_sc = sc_vals;
        }
        sc.last_vp_sc_ver = sc.vp_sc_ver;
    }
    let bc_bits = [
        st.blend_color[0].to_bits(),
        st.blend_color[1].to_bits(),
        st.blend_color[2].to_bits(),
        st.blend_color[3].to_bits(),
    ];
    if !sc.dyn_blend_set || sc.cur_blend_const != bc_bits {
        vkCmdSetBlendConstants(sc.cmd, st.blend_color.as_ptr());
        sc.dyn_blend_set = true;
        sc.cur_blend_const = bc_bits;
    }
    if !sc.dyn_stencil_set {
        vkCmdSetStencilCompareMask(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_val_mask[0]);
        vkCmdSetStencilCompareMask(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_val_mask[1]);
        vkCmdSetStencilWriteMask(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_write_mask[0]);
        vkCmdSetStencilWriteMask(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_write_mask[1]);
        vkCmdSetStencilReference(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_ref[0] as u32);
        vkCmdSetStencilReference(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_ref[1] as u32);
        sc.cur_stencil_val_mask = st.stencil_val_mask;
        sc.cur_stencil_write_mask = st.stencil_write_mask;
        sc.cur_stencil_ref = st.stencil_ref;
        sc.dyn_stencil_set = true;
    } else {
        if sc.cur_stencil_val_mask != st.stencil_val_mask {
            if sc.cur_stencil_val_mask[0] != st.stencil_val_mask[0] {
                vkCmdSetStencilCompareMask(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_val_mask[0]);
            }
            if sc.cur_stencil_val_mask[1] != st.stencil_val_mask[1] {
                vkCmdSetStencilCompareMask(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_val_mask[1]);
            }
            sc.cur_stencil_val_mask = st.stencil_val_mask;
        }
        if sc.cur_stencil_write_mask != st.stencil_write_mask {
            if sc.cur_stencil_write_mask[0] != st.stencil_write_mask[0] {
                vkCmdSetStencilWriteMask(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_write_mask[0]);
            }
            if sc.cur_stencil_write_mask[1] != st.stencil_write_mask[1] {
                vkCmdSetStencilWriteMask(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_write_mask[1]);
            }
            sc.cur_stencil_write_mask = st.stencil_write_mask;
        }
        if sc.cur_stencil_ref != st.stencil_ref {
            if sc.cur_stencil_ref[0] != st.stencil_ref[0] {
                vkCmdSetStencilReference(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_ref[0] as u32);
            }
            if sc.cur_stencil_ref[1] != st.stencil_ref[1] {
                vkCmdSetStencilReference(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_ref[1] as u32);
            }
            sc.cur_stencil_ref = st.stencil_ref;
        }
    }
    let db_bits = [st.depth_bias_units.to_bits(), st.depth_bias_clamp.to_bits(), st.depth_bias_factor.to_bits()];
    if !sc.dyn_depth_bias_set || sc.cur_depth_bias != db_bits {
        vkCmdSetDepthBias(sc.cmd, st.depth_bias_units, st.depth_bias_clamp, st.depth_bias_factor);
        sc.dyn_depth_bias_set = true;
        sc.cur_depth_bias = db_bits;
    }
    let flip_wind = sc.flip_y ^ target_console_rows(sc);
    crate::ovk_vk::eds_state::apply_for_draw(sc, st, flip_wind);

    if sc.prof_sample {
        sc.prof_dyn_state += crate::ffi_switch::arm_get_system_tick().saturating_sub(dyn_t0);
    }

    let mut dummy_buffers = 0;
    let mut dummy_textures = 0;
    let mut resolved = [ResolvedDescSet::default(); 3];
    for (set, prog, idx, shader) in [(0usize, prog_vs, vs_idx, vs), (1, prog_fs, fs_idx, fs), (2, prog_gs, gs_idx, gs)]
    {
        if shader.is_null() {
            continue;
        }
        let Some(r) = resolve_shader_descriptor_set_locked(
            sc,
            st,
            prog,
            idx,
            shader,
            pipe_layout,
            set as u32,
            VK_PIPELINE_BIND_POINT_GRAPHICS,
        ) else {
            return false;
        };
        if !sc.rp_active {
            return false;
        }
        dummy_buffers += r.dummy_buf_hits;
        dummy_textures += r.dummy_tex_hits;
        resolved[set] = r;
    }
    let needs_bind = [
        resolved[0].needs_bind && resolved[0].dset != VK_NULL_HANDLE,
        resolved[1].needs_bind && resolved[1].dset != VK_NULL_HANDLE,
        resolved[2].needs_bind && resolved[2].dset != VK_NULL_HANDLE,
    ];
    let draw_write_stages = (if resolved[0].wrote_storage { VK_PIPELINE_STAGE_VERTEX_SHADER_BIT } else { 0 })
        | (if resolved[1].wrote_storage { VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT } else { 0 })
        | (if resolved[2].wrote_storage { VK_PIPELINE_STAGE_GEOMETRY_SHADER_BIT } else { 0 });
    let draw_read_stages = (if resolved[0].read_gpu_storage { VK_PIPELINE_STAGE_VERTEX_SHADER_BIT } else { 0 })
        | (if resolved[1].read_gpu_storage { VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT } else { 0 })
        | (if resolved[2].read_gpu_storage { VK_PIPELINE_STAGE_GEOMETRY_SHADER_BIT } else { 0 });
    let mut cur_w = [(0u64, 0u64); 8];
    let mut cur_w_len = 0u8;
    let mut cur_w_ov = false;
    let mut cur_r = [(0u64, 0u64); 8];
    let mut cur_r_len = 0u8;
    let mut cur_r_ov = false;
    let (raw_or_rmw_overlap, war_overlap) = if draw_write_stages != 0
        || draw_read_stages != 0
        || sc.gfx_ssbo_write_stages != 0
    {
        for r in &resolved {
            if r.write_len == 0 && !r.write_overflow && r.read_len == 0 && !r.read_overflow {
                continue;
            }
            let wn = (r.write_len as usize).min(r.write_ranges.len());
            for &(s, e) in &r.write_ranges[..wn] {
                ranges_push(&mut cur_w, &mut cur_w_len, &mut cur_w_ov, s, e);
            }
            cur_w_ov |= r.write_overflow;
            let rn = (r.read_len as usize).min(r.read_ranges.len());
            for &(s, e) in &r.read_ranges[..rn] {
                ranges_push(&mut cur_r, &mut cur_r_len, &mut cur_r_ov, s, e);
            }
            cur_r_ov |= r.read_overflow;
        }
        let pend_w = &sc.gfx_ssbo_written_ranges[..(sc.gfx_ssbo_written_len as usize).min(8)];
        let pend_r = &sc.gfx_ssbo_read_ranges[..(sc.gfx_ssbo_read_len as usize).min(8)];
        let raw = sc.gfx_ssbo_write_stages != 0
            && (ranges_overlap(pend_w, sc.gfx_ssbo_written_overflow, &cur_r[..(cur_r_len as usize).min(8)], cur_r_ov)
                || ranges_overlap(
                    pend_w,
                    sc.gfx_ssbo_written_overflow,
                    &cur_w[..(cur_w_len as usize).min(8)],
                    cur_w_ov,
                ));
        let war = draw_write_stages != 0
            && sc.gfx_ssbo_read_stages != 0
            && ranges_overlap(pend_r, sc.gfx_ssbo_read_overflow, &cur_w[..(cur_w_len as usize).min(8)], cur_w_ov);
        (raw, war)
    } else {
        (false, false)
    };
    let runs = coalesce_bind_runs(needs_bind);
    if runs[0].1 > 0 {
        let vk_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };
        for (start, count) in runs {
            if count == 0 {
                break;
            }
            let first = start as usize;
            let cnt = count as usize;
            let mut dsets = [VK_NULL_HANDLE; 3];
            let mut dyn_offs = [0u32; 3 * MAX_DYN_UBO_PER_STAGE];
            let mut n_dyn_tot = 0usize;
            for k in 0..cnt {
                let r = &resolved[first + k];
                dsets[k] = r.dset;
                let nd = r.n_dyn as usize;
                dyn_offs[n_dyn_tot..n_dyn_tot + nd].copy_from_slice(&r.dyn_offsets[..nd]);
                n_dyn_tot += nd;
                if let Some(cs_slot) = r.cache_slot {
                    sc.bound_desc[cs_slot].bound_on_cmd = true;
                }
            }
            vkCmdBindDescriptorSets(
                sc.cmd,
                VK_PIPELINE_BIND_POINT_GRAPHICS,
                pipe_layout,
                start as u32,
                count as u32,
                dsets.as_ptr(),
                n_dyn_tot as u32,
                if n_dyn_tot > 0 { dyn_offs.as_ptr() } else { null() },
            );
        }
        if sc.prof_sample {
            sc.prof_desc_vk += crate::ffi_switch::arm_get_system_tick().saturating_sub(vk_t0);
        }
    }
    if crate::ovk_vk::hang_batch::enabled() {
        for (i, &c) in sc.cur_rt_colors.iter().take(sc.cur_num_colors).enumerate() {
            crate::ovk_vk::hang_batch::note_detail(format_args!(
                "colour target {i}: {}",
                crate::ovk_vk::hang_batch::texture_text(c)
            ));
        }
        if sc.cur_has_depth {
            crate::ovk_vk::hang_batch::note_detail(format_args!(
                "depth target: {} pass layout={}",
                crate::ovk_vk::hang_batch::texture_text(sc.cur_rt_depth),
                sc.cur_depth_layout
            ));
        }
    }
    if crate::ovk_vk::diag_frame::is_capturing() {
        let c0_fmt = if sc.cur_rt_color_fmts[0] != 0 {
            sc.cur_rt_color_fmts[0]
        } else if !sc.cur_rt_colors[0].is_null() {
            (*sc.cur_rt_colors[0]).vk_format
        } else {
            0
        };
        let gs_hash = if !gs.is_null() { (*gs).hash } else { [0; 8] };
        crate::ovk_vk::diag_frame::record_draw(
            (*vs).hash,
            if fs.is_null() { [0; 8] } else { (*fs).hash },
            gs_hash,
            sc.cur_rt_w,
            sc.cur_rt_h,
            sc.cur_num_colors,
            c0_fmt,
            sc.cur_has_depth,
            sc.cur_depth_layout,
            dummy_buffers,
            dummy_textures,
        );
    }
    if !sc.rp_active {
        return false;
    }

    let vtx_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };
    if sc.last_stream_mask_ver != sc.vtx_layout_ver {
        let mut mask = 0u32;
        let mut attrib_end = [0u32; OVK_MAX_VTX_STREAMS];
        let n_att = (st.num_attribs as usize).min(OVK_MAX_VTX_ATTRIBS);
        let n_str = (st.num_streams as usize).min(OVK_MAX_VTX_STREAMS);
        for &w in st.attribs.iter().take(n_att) {
            let fmt = ovk_unpack32(w, 0, 8);
            let off = ovk_unpack32(w, 8, 19);
            let s = ovk_unpack32(w, 27, 5) as usize;
            if fmt != 0 && s < n_str {
                mask |= 1u32 << s;
                attrib_end[s] = attrib_end[s].max(off.saturating_add(16));
            }
        }
        sc.cached_stream_used_mask = mask;
        sc.cached_stream_attrib_end = attrib_end;
        sc.last_stream_mask_ver = sc.vtx_layout_ver;
    }
    let up_buf = if sc.upload_buf != VK_NULL_HANDLE { sc.upload_buf } else { upload_buf_handle() };
    let watch = crate::ovk_vk::cmd_capture::watch_active();
    let mut cur_se = current_slice_epoch();
    let mut cur_pe = current_persistent_buf_epoch();
    let sw_len = sc.shader_writes.len() as u16;
    let mut vb_dirty_mask = 0u32;
    let mut vb_bufs = [VK_NULL_HANDLE; OVK_MAX_VTX_STREAMS];
    let mut vb_offs = [0u64; OVK_MAX_VTX_STREAMS];
    let mut mask = sc.cached_stream_used_mask;
    while mask != 0 {
        let s = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        let sw = st.streams[s];
        let stride = (sw & 0xFFFF_FFFF) as usize;
        let divisor = (sw >> 32) as usize;
        let mut eff_vb_size = st.vb_size[s] as usize;
        if indirect.is_none() {
            if let Some(span) = compute_draw_vertex_span(
                is_indexed,
                first_or_idxtype,
                count,
                first_inst,
                inst_cnt,
                stride,
                divisor,
                sc.cached_stream_attrib_end[s] as usize,
            ) {
                if eff_vb_size == 0 || span < eff_vb_size {
                    eff_vb_size = span;
                }
            }
        }
        let eff_vb_size_u64 = eff_vb_size as u64;
        let guest_key = (st.vb_addr[s], eff_vb_size_u64, cur_se, cur_pe, sw_len);
        if !watch
            && st.vb_addr[s] != 0
            && s < sc.cur_vb.len()
            && sc.cur_vb[s].0 != VK_NULL_HANDLE
            && sc.cur_vb_guest[s] == guest_key
        {
            continue;
        }
        let mut vbuf = dummy_buf;
        let mut voff = 0u64;
        if st.vb_addr[s] != 0 {
            if let Some((buf, off)) = shader_written_pool_buffer(sc, st.vb_addr[s], eff_vb_size_u64) {
                stage_vb_dedup(sc, s, buf, off, &mut vb_dirty_mask, &mut vb_bufs, &mut vb_offs);
                if s < sc.cur_vb_guest.len() {
                    sc.cur_vb_guest[s] = guest_key;
                }
                continue;
            }
            let mut skip_pbuf_miss = false;
            if eff_vb_size != 0 {
                let check_slice = match lookup_pbuf_fast(sc, st.vb_addr[s], eff_vb_size, 1, cur_pe) {
                    PbufLookup::Hit(buf, off, is_cached_pool) => {
                        stage_vb_dedup(sc, s, buf, off, &mut vb_dirty_mask, &mut vb_bufs, &mut vb_offs);
                        if s < sc.cur_vb_guest.len() {
                            sc.cur_vb_guest[s] = if is_cached_pool { (0, 0, 0, 0, 0) } else { guest_key };
                        }
                        continue;
                    }
                    PbufLookup::Dynamic => {
                        skip_pbuf_miss = true;
                        true
                    }
                    PbufLookup::Miss => true,
                };
                if check_slice && !skip_pbuf_miss {
                    if let Some(off) = crate::ovk_vk::core::try_get_cached_slice(st.vb_addr[s], eff_vb_size, 1, 1) {
                        if watch {
                            let mut avail = 0usize;
                            let guest = ovk_cpu_ptr_range(st.vb_addr[s], &mut avail);
                            let len = eff_vb_size.min(avail);
                            crate::ovk_vk::cmd_capture::watch_input(
                                sc,
                                "vertex",
                                0,
                                s as u8,
                                st.vb_addr[s],
                                len,
                                guest,
                                upload_ptr_base().add(off),
                            );
                        }
                        stage_vb_dedup(sc, s, up_buf, off as u64, &mut vb_dirty_mask, &mut vb_bufs, &mut vb_offs);
                        if s < sc.cur_vb_guest.len() {
                            sc.cur_vb_guest[s] = guest_key;
                        }
                        continue;
                    }
                }
            }
            if !skip_pbuf_miss {
                if let Some((buf, off, _, is_cached_pool)) =
                    try_bind_persistent_buf_after_miss(sc, st.vb_addr[s], eff_vb_size, 1)
                {
                    cur_pe = current_persistent_buf_epoch();
                    stage_vb_dedup(sc, s, buf, off, &mut vb_dirty_mask, &mut vb_bufs, &mut vb_offs);
                    if s < sc.cur_vb_guest.len() {
                        sc.cur_vb_guest[s] = if is_cached_pool {
                            (0, 0, 0, 0, 0)
                        } else {
                            (st.vb_addr[s], eff_vb_size_u64, cur_se, cur_pe, sw_len)
                        };
                    }
                    continue;
                }
            }
            if range_overlaps_gpu_writes_cached(sc, st.vb_addr[s], eff_vb_size_u64.max(1)) {
                VTX_OLD_GPU_DATA.fetch_add(1, Ordering::Relaxed);
            }
            let uoff = upload_slice_cached_locked(
                Some(sc),
                st.vb_addr[s],
                eff_vb_size,
                1,
                1,
                crate::ovk_vk::upload_stats::Source::Vertex,
            );
            cur_se = current_slice_epoch();
            cur_pe = current_persistent_buf_epoch();
            if !sc.rp_active {
                return false;
            }
            if let Some(off) = uoff {
                vbuf = up_buf;
                voff = off as u64;
                if watch {
                    let mut avail = 0usize;
                    let guest = ovk_cpu_ptr_range(st.vb_addr[s], &mut avail);
                    let len = match eff_vb_size {
                        0 => avail,
                        n => n.min(avail),
                    };
                    crate::ovk_vk::cmd_capture::watch_input(
                        sc,
                        "vertex",
                        0,
                        s as u8,
                        st.vb_addr[s],
                        len,
                        guest,
                        upload_ptr_base().add(off),
                    );
                }
            }
        }
        stage_vb_dedup(sc, s, vbuf, voff, &mut vb_dirty_mask, &mut vb_bufs, &mut vb_offs);
        if s < sc.cur_vb_guest.len() {
            sc.cur_vb_guest[s] = if st.vb_addr[s] != 0 && vbuf != dummy_buf {
                (st.vb_addr[s], eff_vb_size_u64, cur_se, cur_pe, sc.shader_writes.len() as u16)
            } else {
                (0, 0, 0, 0, 0)
            };
        }
    }
    if !sc.rp_active {
        return false;
    }
    while vb_dirty_mask != 0 {
        let first = vb_dirty_mask.trailing_zeros() as usize;
        let run = (vb_dirty_mask >> first).trailing_ones() as usize;
        vkCmdBindVertexBuffers(
            sc.cmd,
            first as u32,
            run as u32,
            vb_bufs.as_ptr().add(first),
            vb_offs.as_ptr().add(first),
        );
        let clear_mask = if run >= 32 { u32::MAX } else { ((1u32 << run) - 1) << first };
        vb_dirty_mask &= !clear_mask;
    }

    if mode == 7 && indirect.is_none() {
        let quads = (count as u32) / 4;
        let out_cnt = quads * 6;
        if quads == 0 {
            return true;
        }
        let mut chosen_off = None;
        if is_indexed {
            let elem_sz = match first_or_idxtype {
                0 => 1usize,
                2 => 4usize,
                _ => 2usize,
            };
            let idx_bytes = (count as usize).saturating_mul(elem_sz);
            let live_se = current_slice_epoch();
            let cacheable = !range_overlaps_gpu_writes_cached(sc, index_addr, idx_bytes as u64);
            if cacheable {
                chosen_off = sc.quad_ib_cache.iter().find_map(|&(ca, cc, ce, cse, cf, coff)| {
                    (ca == index_addr
                        && cc == count as u32
                        && ce == elem_sz as u8
                        && cse == live_se
                        && cf == sc.flush_count)
                        .then_some(coff as usize)
                });
            }
            if chosen_off.is_none() {
                flush_ubo_shadow_range(index_addr, idx_bytes);
                let mut avail = 0usize;
                let src = ovk_cpu_ptr_range(index_addr, &mut avail);
                if src.is_null() || avail < idx_bytes {
                    return false;
                }
                let Some(out_off) = crate::ovk_vk::upload_stats::with_source(
                    crate::ovk_vk::upload_stats::Source::QuadIndex,
                    0,
                    0,
                    || alloc_upload_sc_locked(Some(sc), (out_cnt as usize) * 4, 256, null()),
                ) else {
                    return false;
                };
                if !sc.rp_active {
                    return false;
                }
                let dst = upload_ptr_base().add(out_off) as *mut u32;
                write_expanded_quad_indices(dst, quads as usize, true, first_or_idxtype, src);
                if cacheable {
                    let slot = (sc.quad_ib_cache_next as usize) & 7;
                    sc.quad_ib_cache[slot] = (
                        index_addr,
                        count as u32,
                        elem_sz as u8,
                        current_slice_epoch(),
                        sc.flush_count,
                        out_off as u64,
                    );
                    sc.quad_ib_cache_next = sc.quad_ib_cache_next.wrapping_add(1);
                }
                chosen_off = Some(out_off);
            }
        } else {
            let Some(out_off) =
                crate::ovk_vk::upload_stats::with_source(crate::ovk_vk::upload_stats::Source::QuadIndex, 0, 0, || {
                    alloc_upload_sc_locked(Some(sc), (out_cnt as usize) * 4, 256, null())
                })
            else {
                return false;
            };
            if !sc.rp_active {
                return false;
            }
            let dst = upload_ptr_base().add(out_off) as *mut u32;
            write_expanded_quad_indices(dst, quads as usize, false, first_or_idxtype, null());
            chosen_off = Some(out_off);
        }
        let Some(out_off) = chosen_off else {
            return false;
        };
        bind_ib_dedup(sc, up_buf, out_off as u64, VK_INDEX_TYPE_UINT32);
        sc.cur_ib_guest = (0, 0, 0, 0, 0, 0);
        emit_pre_draw_storage_barrier_locked(sc, draw_write_stages, raw_or_rmw_overlap, war_overlap);
        ensure_tf_active_for_draw_locked(sc, st, vs, dummy_buf);
        vkCmdDrawIndexed(sc.cmd, out_cnt, inst_cnt, 0, if is_indexed { base_vertex } else { 0 }, first_inst);
    } else if !is_indexed {
        emit_pre_draw_storage_barrier_locked(sc, draw_write_stages, raw_or_rmw_overlap, war_overlap);
        ensure_tf_active_for_draw_locked(sc, st, vs, dummy_buf);
        match indirect {
            Some(IndirectKind::Standard(ind_buf, ind_off)) => {
                set_ovk_abort_ctx_fmt(format_args!("vkCmdDrawIndirect buf=0x{:x}+{}", ind_buf, ind_off));
                vkCmdDrawIndirect(sc.cmd, ind_buf, ind_off, 1, 16);
                clear_ovk_abort_ctx();
            }
            Some(IndirectKind::TransformFeedback { counter_buf, counter_off, stride }) => {
                set_ovk_abort_ctx_fmt(format_args!(
                    "vkCmdDrawIndirectByteCountEXT buf=0x{:x}+{} stride={}",
                    counter_buf, counter_off, stride
                ));
                crate::ovk_vk::xfb::cmd_draw_indirect_byte_count(
                    sc.cmd,
                    inst_cnt,
                    first_inst,
                    counter_buf,
                    counter_off,
                    0,
                    stride,
                );
                clear_ovk_abort_ctx();
            }
            None => {
                vkCmdDraw(sc.cmd, count as u32, inst_cnt, first_or_idxtype as u32, first_inst);
            }
        }
    } else {
        let elem_sz = match first_or_idxtype {
            0 => 1usize,
            2 => 4usize,
            _ => 2usize,
        };
        if indirect.is_some() && elem_sz == 1 {
            return false;
        }
        let idx_bytes = if indirect.is_some() { 0 } else { (count as usize) * elem_sz };
        let idx_type = if elem_sz == 4 { VK_INDEX_TYPE_UINT32 } else { VK_INDEX_TYPE_UINT16 };
        let ib_key = (index_addr, idx_bytes, elem_sz, cur_se, cur_pe, sw_len);
        if !watch
            && elem_sz >= 2
            && idx_bytes > 0
            && index_addr != 0
            && sc.cur_ib.0 != VK_NULL_HANDLE
            && sc.cur_ib_guest == ib_key
        {
            // Fast path: index buffer already bound for this exact guest slice with no intervening invalidation.
        } else {
            let pbuf_lu = if elem_sz >= 2 && idx_bytes > 0 {
                lookup_pbuf_fast(sc, index_addr, idx_bytes, elem_sz, cur_pe)
            } else {
                PbufLookup::Miss
            };
            if let Some((buf, off)) = if elem_sz >= 2 {
                shader_written_pool_buffer(sc, index_addr, idx_bytes as u64)
                    .filter(|&(_, o)| o.is_multiple_of(elem_sz as u64))
            } else {
                None
            } {
                bind_ib_dedup(sc, buf, off, idx_type);
                sc.cur_ib_guest = if idx_bytes > 0 { ib_key } else { (0, 0, 0, 0, 0, 0) };
            } else if let PbufLookup::Hit(buf, off, is_cached_pool) = pbuf_lu {
                bind_ib_dedup(sc, buf, off, idx_type);
                sc.cur_ib_guest = if is_cached_pool { (0, 0, 0, 0, 0, 0) } else { ib_key };
            } else {
                let cached_idx_off = if elem_sz >= 2 && idx_bytes > 0 {
                    crate::ovk_vk::core::try_get_cached_slice(index_addr, idx_bytes, elem_sz, 1)
                } else {
                    None
                };
                if let Some(out_off) = cached_idx_off {
                    if watch {
                        let mut avail = 0usize;
                        let src = ovk_cpu_ptr_range(index_addr, &mut avail);
                        crate::ovk_vk::cmd_capture::watch_input(
                            sc,
                            "index",
                            0,
                            0,
                            index_addr,
                            idx_bytes.min(avail),
                            src,
                            upload_ptr_base().add(out_off),
                        );
                    }
                    bind_ib_dedup(sc, up_buf, out_off as u64, idx_type);
                    sc.cur_ib_guest = ib_key;
                } else {
                    let persistent = if elem_sz >= 2 && pbuf_lu != PbufLookup::Dynamic {
                        try_bind_persistent_buf_after_miss(sc, index_addr, idx_bytes, elem_sz)
                            .filter(|&(_, _, len, _)| len >= idx_bytes)
                    } else {
                        None
                    };
                    if let Some((buf, off, _, is_cached_pool)) = persistent {
                        bind_ib_dedup(sc, buf, off, idx_type);
                        sc.cur_ib_guest = if is_cached_pool {
                            (0, 0, 0, 0, 0, 0)
                        } else {
                            (index_addr, idx_bytes, elem_sz, cur_se, current_persistent_buf_epoch(), sw_len)
                        };
                    } else if elem_sz == 1 {
                        flush_ubo_shadow_range(index_addr, idx_bytes);
                        let mut avail = 0usize;
                        let src = ovk_cpu_ptr_range(index_addr, &mut avail);
                        if src.is_null() || avail < idx_bytes {
                            return false;
                        }
                        let Some(out_off) = crate::ovk_vk::upload_stats::with_source(
                            crate::ovk_vk::upload_stats::Source::ByteIndex,
                            0,
                            0,
                            || alloc_upload_sc_locked(Some(sc), (count as usize) * 2, 256, null()),
                        ) else {
                            return false;
                        };
                        if !sc.rp_active {
                            return false;
                        }
                        let up_base = upload_ptr_base();
                        if !up_base.is_null() {
                            let dst = up_base.add(out_off) as *mut u16;
                            for k in 0..(count as usize) {
                                *dst.add(k) = *src.add(k) as u16;
                            }
                        }
                        bind_ib_dedup(sc, up_buf, out_off as u64, VK_INDEX_TYPE_UINT16);
                        sc.cur_ib_guest = (0, 0, 0, 0, 0, 0);
                    } else {
                        let Some(out_off) = upload_slice_cached_locked(
                            Some(sc),
                            index_addr,
                            idx_bytes,
                            1,
                            elem_sz,
                            crate::ovk_vk::upload_stats::Source::Index,
                        ) else {
                            return false;
                        };
                        if !sc.rp_active {
                            return false;
                        }
                        if watch {
                            let mut avail = 0usize;
                            let src = ovk_cpu_ptr_range(index_addr, &mut avail);
                            crate::ovk_vk::cmd_capture::watch_input(
                                sc,
                                "index",
                                0,
                                0,
                                index_addr,
                                idx_bytes.min(avail),
                                src,
                                upload_ptr_base().add(out_off),
                            );
                        }
                        bind_ib_dedup(sc, up_buf, out_off as u64, idx_type);
                        sc.cur_ib_guest = if idx_bytes > 0 {
                            (
                                index_addr,
                                idx_bytes,
                                elem_sz,
                                current_slice_epoch(),
                                current_persistent_buf_epoch(),
                                sc.shader_writes.len() as u16,
                            )
                        } else {
                            (0, 0, 0, 0, 0, 0)
                        };
                    }
                }
            }
        }
        emit_pre_draw_storage_barrier_locked(sc, draw_write_stages, raw_or_rmw_overlap, war_overlap);
        ensure_tf_active_for_draw_locked(sc, st, vs, dummy_buf);
        if let Some(IndirectKind::Standard(ind_buf, ind_off)) = indirect {
            set_ovk_abort_ctx_fmt(format_args!("vkCmdDrawIndexedIndirect buf=0x{:x}+{}", ind_buf, ind_off));
            vkCmdDrawIndexedIndirect(sc.cmd, ind_buf, ind_off, 1, 20);
            clear_ovk_abort_ctx();
        } else {
            vkCmdDrawIndexed(sc.cmd, count as u32, inst_cnt, 0, base_vertex, first_inst);
        }
    }
    if draw_write_stages != 0 {
        let wn = (cur_w_len as usize).min(cur_w.len());
        for &(s, e) in &cur_w[..wn] {
            ranges_push(
                &mut sc.gfx_ssbo_written_ranges,
                &mut sc.gfx_ssbo_written_len,
                &mut sc.gfx_ssbo_written_overflow,
                s,
                e,
            );
        }
        sc.gfx_ssbo_written_overflow |= cur_w_ov;
        sc.gfx_ssbo_write_stages |= draw_write_stages;
    }
    if draw_read_stages != 0 {
        let rn = (cur_r_len as usize).min(cur_r.len());
        for &(s, e) in &cur_r[..rn] {
            ranges_push(&mut sc.gfx_ssbo_read_ranges, &mut sc.gfx_ssbo_read_len, &mut sc.gfx_ssbo_read_overflow, s, e);
        }
        sc.gfx_ssbo_read_overflow |= cur_r_ov;
        sc.gfx_ssbo_read_stages |= draw_read_stages;
    }
    if crate::ovk_vk::hang_batch::enabled() {
        if is_indexed {
            crate::ovk_vk::hang_batch::note_detail(format_args!(
                "ib=0x{:x} off={} idx_type={} count={} base_v={} inst={} first_inst={}",
                sc.cur_ib.0, sc.cur_ib.1, sc.cur_ib.2, count, base_vertex, inst_cnt, first_inst
            ));
        } else {
            crate::ovk_vk::hang_batch::note_detail(format_args!(
                "non-indexed count={} first={} inst={} first_inst={}",
                count, first_or_idxtype, inst_cnt, first_inst
            ));
        }
        for i in 0..OVK_MAX_VTX_STREAMS {
            if (sc.cached_stream_used_mask & (1u32 << i)) != 0 {
                let (buf, off) = sc.cur_vb.get(i).copied().unwrap_or((VK_NULL_HANDLE, 0));
                crate::ovk_vk::hang_batch::note_detail(format_args!(
                    "vb[{i}] guest=0x{:x} size={} buf=0x{:x} off={}",
                    st.vb_addr[i], st.vb_size[i], buf, off
                ));
            }
        }
        crate::ovk_vk::hang_batch::note_detail(format_args!(
            "state poly=0x{:x} dbias=({:.2},{:.2},{:.2}) dclamp={} discard={} dstate=0x{:x} db=({},{:.3}..{:.3}) cstate=0x{:x} chm=0x{:x} blend0=0x{:x} vp=({:.1},{:.1},{:.1},{:.1},{:.2}..{:.2}) sc=({},{},{},{})",
            st.poly,
            st.depth_bias_factor,
            st.depth_bias_units,
            st.depth_bias_clamp,
            st.depth_clamp,
            st.rasterizer_discard,
            st.depth_state,
            st.depth_bounds_enable,
            st.depth_bounds_min,
            st.depth_bounds_max,
            st.color_state,
            st.chmask,
            st.blend[0],
            st.vp_x,
            st.vp_y,
            st.vp_w,
            st.vp_h,
            st.depth_near,
            st.depth_far,
            st.sc_x,
            st.sc_y,
            st.sc_w,
            st.sc_h
        ));
        {
            use core::fmt::Write;
            let mut vtx_line = alloc::string::String::new();
            let na = (st.num_attribs as usize).min(OVK_MAX_VTX_ATTRIBS);
            let ns_v = (st.num_streams as usize).min(OVK_MAX_VTX_STREAMS);
            let _ = write!(vtx_line, "vtx na={na} ns={ns_v}");
            for (loc, &w) in st.attribs.iter().take(na).enumerate() {
                let fmt = ovk_unpack32(w, 0, 8);
                let off = ovk_unpack32(w, 8, 19);
                let s = ovk_unpack32(w, 27, 5);
                if fmt != 0 {
                    let _ = write!(vtx_line, " a{loc}=(s{s},f{fmt:#x},+{off})");
                }
            }
            for (si, &sw) in st.streams.iter().take(ns_v).enumerate() {
                let stride = (sw & 0xFFFF_FFFF) as u32;
                let div = (sw >> 32) as u32;
                if stride != 0 || div != 0 || (sc.cached_stream_used_mask & (1u32 << si)) != 0 {
                    let _ = write!(vtx_line, " s{si}=(st={stride},div={div})");
                }
            }
            crate::ovk_vk::hang_batch::note_detail(format_args!("{vtx_line}"));
        }
        crate::ovk_vk::hang_batch::note_draw(crate::ovk_vk::hang_batch::HangDraw {
            vs: (*vs).hash,
            fs: if fs.is_null() { [0; 8] } else { (*fs).hash },
            gs: if gs.is_null() { [0; 8] } else { (*gs).hash },
            mode,
            indexed: is_indexed,
            count,
            instances: inst_cnt,
            rt_w: sc.cur_rt_w,
            rt_h: sc.cur_rt_h,
            colors: sc.cur_num_colors as u32,
            depth: sc.cur_has_depth,
        });
    }

    sc.draw_count += 1;
    if crate::ovk_vk::gpu_prof::is_any_slot_pending() {
        let vs_hash = if vs.is_null() { 0 } else { u64::from_be_bytes((*vs).hash) };
        let fs_hash = if fs.is_null() { 0 } else { u64::from_be_bytes((*fs).hash) };
        let dw = ovk_unpack64(st.depth_state, 1, 1) != 0;
        let sw = ovk_unpack64(st.depth_state, 6, 1) != 0;
        let verts = if indirect.is_some() { 0 } else { (count.max(0) as u64).saturating_mul(inst_cnt.max(1) as u64) };
        crate::ovk_vk::gpu_prof::on_draw(sc.slot, vs_hash, fs_hash, dw, sw, verts);
    }
    if sc.prof_sample {
        sc.prof_vtx_draw += crate::ffi_switch::arm_get_system_tick().saturating_sub(vtx_t0);
    }
    if crate::ovk_vk::core::gpu_sync_each_draw() {
        flush_work_cmd_locked(sc, false);
    }
    true
}

#[inline]
fn is_noop_unqueried_draw(
    st: &OvkReplayState,
    vs_has_writable_bindings: bool,
    has_fs: bool,
    has_gs: bool,
    has_pending_clear: bool,
) -> bool {
    if has_pending_clear || has_fs || has_gs || vs_has_writable_bindings {
        return false;
    }
    let depth_write = ovk_unpack64(st.depth_state, 1, 1) != 0;
    let stencil_test = ovk_unpack64(st.depth_state, 6, 1) != 0;
    if depth_write || stencil_test {
        return false;
    }
    let n_cols = st.num_colors.min(OVK_MAX_COLOR_TARGETS);
    (0..n_cols).all(|c| ((st.chmask >> (c * 4)) & 0xF) == 0)
}

#[inline]
pub(crate) fn compute_draw_vertex_span(
    is_indexed: bool,
    first_or_idxtype: i32,
    count: i32,
    first_inst: u32,
    inst_cnt: u32,
    stride: usize,
    divisor: usize,
    attrib_end: usize,
) -> Option<usize> {
    if divisor > 0 {
        let last_inst = (first_inst as usize).saturating_add((inst_cnt as usize).saturating_sub(1));
        let span = last_inst.saturating_mul(stride).saturating_add(attrib_end.max(stride));
        (span > 0).then_some(span)
    } else if !is_indexed {
        if first_or_idxtype < 0 || count <= 0 {
            return None;
        }
        let last_vtx = (first_or_idxtype as usize).saturating_add((count as usize).saturating_sub(1));
        let span = last_vtx.saturating_mul(stride).saturating_add(attrib_end.max(stride));
        (span > 0).then_some(span)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_arrays_or_elements_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    is_indexed: bool,
    mode: i32,
    first_or_idxtype: i32,
    count: i32,
    index_addr: u64,
    base_vertex: i32,
    base_inst: i32,
    inst_count: i32,
) {
    draw_arrays_or_elements_inner_locked(
        sc,
        st,
        is_indexed,
        mode,
        first_or_idxtype,
        count,
        index_addr,
        base_vertex,
        base_inst,
        inst_count,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn draw_arrays_or_elements_indirect_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    is_indexed: bool,
    mode: i32,
    first_or_idxtype: i32,
    index_addr: u64,
    ind_buf: VkBuffer,
    ind_off: u64,
) {
    draw_arrays_or_elements_inner_locked(
        sc,
        st,
        is_indexed,
        mode,
        first_or_idxtype,
        0,
        index_addr,
        0,
        0,
        1,
        Some(IndirectKind::Standard(ind_buf, ind_off)),
    );
}

pub(crate) unsafe fn draw_transform_feedback_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    mode: i32,
    counter_buf: VkBuffer,
    counter_off: u64,
    stride: u32,
) {
    if counter_buf == VK_NULL_HANDLE || stride == 0 {
        return;
    }
    draw_arrays_or_elements_inner_locked(
        sc,
        st,
        false,
        mode,
        0,
        0,
        0,
        0,
        0,
        1,
        Some(IndirectKind::TransformFeedback { counter_buf, counter_off, stride }),
    );
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_arrays_or_elements_inner_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    is_indexed: bool,
    mode: i32,
    first_or_idxtype: i32,
    count: i32,
    index_addr: u64,
    base_vertex: i32,
    base_inst: i32,
    inst_count: i32,
    indirect: Option<IndirectKind>,
) {
    if indirect.is_none() && (count <= 0 || inst_count <= 0) {
        return;
    }
    let Some((prog_vs, vs_idx, vs)) = find_prog_stage_cached(sc, st.prog_vs, 0) else {
        note_stage_missing(st.prog_vs, STAGE_VERTEX, GapEvent::Dropped);
        return;
    };
    let (prog_fs, fs_idx, fs): (*mut OunceProgram, usize, *const CachedShader) = if st.prog_fs == st.prog_vs {
        match find_stage_in_prog(prog_vs, 1) {
            Some((i, s)) => (prog_vs, i, s),
            None if !prog_ptr_declares_stage(prog_vs, 1) => {
                crate::log_once!("[ouncevk] first draw without a fragment shader (depth and stencil only)");
                (null_mut(), 0, null())
            }
            None => {
                note_stage_missing(st.prog_fs, STAGE_FRAGMENT, GapEvent::Dropped);
                return;
            }
        }
    } else {
        match find_prog_stage_cached(sc, st.prog_fs, 1) {
            Some((p, i, s)) => (p, i, s),
            // The program has no fragment stage (a depth-only pass): draw with depth and stencil only.
            None if !prog_declares_stage_cached(sc, st.prog_fs, 1) => {
                crate::log_once!("[ouncevk] first draw without a fragment shader (depth and stencil only)");
                (null_mut(), 0, null())
            }
            // The program has a fragment stage, and its shader is not there.
            None => {
                note_stage_missing(st.prog_fs, STAGE_FRAGMENT, GapEvent::Dropped);
                return;
            }
        }
    };
    let gs_info = if st.prog_gs == st.prog_vs {
        find_stage_in_prog(prog_vs, 2).map(|(i, s)| (prog_vs, i, s))
    } else {
        find_prog_stage_cached(sc, st.prog_gs, 2)
    };
    if gs_info.is_none() && st.prog_gs != 0 {
        // Usual case: one program bound to all stages; scan it without a second lookup.
        if st.prog_gs == st.prog_vs {
            note_unresolved_in(prog_vs, STAGE_GEOMETRY, GapEvent::Degraded);
        } else {
            note_stage_missing(st.prog_gs, STAGE_GEOMETRY, GapEvent::Degraded);
        }
    }
    let (prog_gs, gs_idx, gs) = match gs_info {
        Some((p, i, s)) => (p, i, s),
        None => (null_mut(), 0, null()),
    };
    if crate::ovk_vk::cmd_capture::watch_skip_draw(sc, !fs.is_null()) {
        return;
    }
    if fs.is_null()
        && gs.is_null()
        && !(st.tf_active && crate::ovk_vk::xfb::enabled() && (*vs).has_xfb)
        && !crate::ovk_vk::cmd_capture::watch_active()
        && !crate::ovk_vk::diag_frame::is_capturing()
        && !crate::ovk_vk::hang_batch::enabled()
    {
        let vs_writes = (*vs).bindings.iter().any(|b| matches!(b.kind, 1 | 5 | 6));
        if is_noop_unqueried_draw(st, vs_writes, false, false, sc.pending_depth_clear || sc.pending_stencil_clear) {
            return;
        }
    }

    if current_upload_remaining() < 8 * 1024 * 1024 {
        crate::ovk_vk::upload_stats::STATS.ring_flush();
        flush_work_cmd_locked(sc, false);
    }
    let dt_ptr = if st.depth == 0 {
        null_mut()
    } else if sc.rp_active
        && !sc.cur_rt_depth.is_null()
        && (sc.cur_rt_depth_handle == st.depth || (*sc.cur_rt_depth).key_obj == st.depth)
    {
        sc.cur_rt_depth
    } else {
        ovk_find_texture(st.depth as usize as *const c_void)
    };
    let mut upcoming_colors = [null_mut(); OVK_MAX_COLOR_TARGETS];
    let n_upcoming = st.num_colors.min(OVK_MAX_COLOR_TARGETS);
    for (c, &col_handle) in st.colors.iter().take(n_upcoming).enumerate() {
        if col_handle != 0 {
            upcoming_colors[c] = if sc.rp_active
                && c < sc.cur_num_colors
                && !sc.cur_rt_colors[c].is_null()
                && (sc.cur_rt_color_handles[c] == col_handle || (*sc.cur_rt_colors[c]).key_obj == col_handle)
            {
                sc.cur_rt_colors[c]
            } else {
                ovk_find_texture(col_handle as usize as *const c_void)
            };
        }
    }
    let shaders_arr = [Some(vs), (!fs.is_null()).then_some(fs), gs_info.map(|g| g.2)];
    let tex_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };
    let (depth_sampled, color_sampled_mask) =
        sync_pool_textures_and_detect_depth_sample_locked(sc, st, &shaders_arr, &upcoming_colors[..n_upcoming], dt_ptr);
    if sc.prof_sample {
        sc.prof_tex_sync += crate::ffi_switch::arm_get_system_tick().saturating_sub(tex_t0);
    }

    let ct0 = if st.num_colors > 0 && st.depth == 0 { upcoming_colors[0] } else { null_mut() };
    if indirect.is_none() && gs.is_null() && !ct0.is_null() {
        let ctex = &mut *ct0;
        if let Some(passes) = plan_3d_slice_draws(
            st.num_colors,
            st.depth != 0,
            ctex.target,
            ctex.depth,
            ctex.is_depth,
            ctex.is_compressed,
            st.color_state,
            base_inst,
            inst_count,
        ) {
            if ensure_texture_locked(ct0) {
                end_rp_locked(sc);
                cmd_transition_tex(sc.cmd, ct0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
                let w = (*ct0).width.max(1) as u32;
                let h = (*ct0).height.max(1) as u32;
                let mut rp_key = OvkRpKey {
                    color_fmts: [0; OVK_MAX_COLOR_TARGETS],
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
                rp_key.color_fmts[0] = (*ct0).vk_format;
                rp_key.num_colors = 1;
                let rp = get_or_create_render_pass_locked(&rp_key);
                let layered_rows = console_rows(device_origin(), (*ct0).is_swapchain_target);
                if rp != VK_NULL_HANDLE {
                    if let Some((pipe, pl)) =
                        get_or_create_gfx_pipe_locked(vs, fs, null(), rp, st, mode, 1, layered_rows)
                    {
                        {
                            static FIRST_3D: core::sync::atomic::AtomicBool =
                                core::sync::atomic::AtomicBool::new(false);
                            if !FIRST_3D.swap(true, core::sync::atomic::Ordering::Relaxed) {
                                log_rust_locked(format_args!(
                                    "[ouncevk] first 3D layered draw {}x{}x{} slices={}",
                                    w,
                                    h,
                                    (*ct0).depth,
                                    passes.len()
                                ));
                            }
                        }
                        for pass in passes {
                            let sv = get_or_create_3d_slice_view_locked(ct0, 0, pass.z);
                            let mut fb_views = [VK_NULL_HANDLE; OVK_MAX_COLOR_TARGETS + 1];
                            fb_views[0] = sv;
                            let fb = get_or_create_fb_locked(&OvkFbKey {
                                rp,
                                views: fb_views,
                                num_views: 1,
                                w,
                                h,
                                layers: 1,
                            });
                            if fb == VK_NULL_HANDLE {
                                continue;
                            }
                            let rpbi = VkRenderPassBeginInfo {
                                sType: VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
                                pNext: null(),
                                renderPass: rp,
                                framebuffer: fb,
                                renderArea: VkRect2D {
                                    offset: VkOffset2D { x: 0, y: 0 },
                                    extent: VkExtent2D { width: w, height: h },
                                },
                                clearValueCount: 0,
                                pClearValues: null::<VkClearValue>(),
                            };
                            record_with_flush_retry(sc, |sc| {
                                if sc.cmd.is_null() {
                                    return false;
                                }
                                crate::ovk_vk::gpu_prof::on_rp_begin(sc.slot, sc.cmd, w, h, 1, false, 0);
                                vkCmdBeginRenderPass(sc.cmd, &rpbi, VK_SUBPASS_CONTENTS_INLINE);
                                sc.rp_active = true;
                                sc.cur_rp = rp;
                                sc.cur_fb = fb;
                                sc.cur_rt_w = w;
                                sc.cur_rt_h = h;
                                sc.cur_rt_layers = 1;
                                sc.cur_num_colors = 1;
                                sc.cur_rt_colors[0] = ct0;
                                sc.cur_rt_color_handles[0] = st.colors[0];
                                sc.cur_rt_depth = null_mut();
                                sc.cur_rt_depth_handle = 0;
                                bind_and_draw_one_locked(
                                    sc,
                                    st,
                                    prog_vs,
                                    vs_idx,
                                    vs,
                                    prog_fs,
                                    fs_idx,
                                    fs,
                                    null_mut(),
                                    0,
                                    null(),
                                    pipe,
                                    pl,
                                    is_indexed,
                                    mode,
                                    first_or_idxtype,
                                    count,
                                    index_addr,
                                    base_vertex,
                                    pass.first_instance,
                                    pass.instance_count,
                                    None,
                                )
                            });
                            end_rp_locked(sc);
                        }
                        (*ct0).set_content_dirty(false);
                        crate::ovk_vk::cmd_capture::watch_write(ct0, "a draw that binds its colour target late");
                    }
                }
                return;
            }
        }
    }

    if st.tf_active && crate::ovk_vk::xfb::enabled() && (*vs).has_xfb {
        for b in 0..4 {
            if st.tf_addr[b] != 0 {
                if let Some((pool, _, _)) = find_pool_range_for_gpu(st.tf_addr[b]) {
                    if (*pool).vk_buf == VK_NULL_HANDLE {
                        ensure_pool_vk_buffer(pool);
                    }
                }
            }
        }
    }

    let pred_write_stages = shader_write_stage_bit(vs, VK_PIPELINE_STAGE_VERTEX_SHADER_BIT)
        | shader_write_stage_bit(fs, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT)
        | shader_write_stage_bit(gs, VK_PIPELINE_STAGE_GEOMETRY_SHADER_BIT);
    if pred_write_stages != 0 && !sc.gfx_cross_batch_war_synced {
        if GPU_WRITTEN_SSBOS_LEN.load(Ordering::Acquire) > 0 {
            if sc.rp_active {
                end_rp_locked(sc);
            }
            emit_full_gfx_storage_barrier_locked(sc);
        }
        sc.gfx_cross_batch_war_synced = true;
    }
    if sc.gfx_ssbo_write_stages != 0 {
        let non_vs_write = (sc.gfx_ssbo_write_stages & !VK_PIPELINE_STAGE_VERTEX_SHADER_BIT) != 0
            || (pred_write_stages & !VK_PIPELINE_STAGE_VERTEX_SHADER_BIT) != 0
            || !gs.is_null()
            || indirect.is_some();
        let ib_gpu =
            !non_vs_write && is_indexed && index_addr != 0 && range_overlaps_gpu_writes_cached(sc, index_addr, 4);
        let vb_gpu = !non_vs_write
            && !sc.shader_writes.is_empty()
            && (0..(st.num_streams as usize).min(OVK_MAX_VTX_STREAMS)).any(|s| {
                st.vb_addr[s] != 0
                    && shader_writes::overlaps_any(&sc.shader_writes, st.vb_addr[s], st.vb_size[s].max(1))
            });
        if non_vs_write || ib_gpu || vb_gpu {
            if sc.rp_active {
                end_rp_locked(sc);
            }
            emit_full_gfx_storage_barrier_locked(sc);
        }
    } else if pred_write_stages != 0 && (sc.gfx_ssbo_read_stages & !VK_PIPELINE_STAGE_VERTEX_SHADER_BIT) != 0 {
        if sc.rp_active {
            end_rp_locked(sc);
        }
        emit_full_gfx_storage_barrier_locked(sc);
    }

    let mut prewarmed_at_flush = sc.flush_count;
    record_with_flush_retry(sc, |sc| {
        if sc.flush_count != prewarmed_at_flush {
            prewarm_texel_bufs_for_shaders_locked(sc, st, &shaders_arr);
            prewarmed_at_flush = sc.flush_count;
        }
        let pipe_t0 = if sc.prof_sample { crate::ffi_switch::arm_get_system_tick() } else { 0 };
        if !ensure_rp_active_locked(sc, st, depth_sampled, color_sampled_mask) {
            note_rp_drop();
            return false;
        }
        let rows = target_console_rows(sc);
        let (pipe, pipe_layout) = if sc.last_pipe != VK_NULL_HANDLE
            && sc.last_pipe_ver == sc.pipe_state_ver
            && sc.last_pipe_rp == sc.cur_rp
            && core::ptr::eq(sc.last_pipe_vs, vs)
            && core::ptr::eq(sc.last_pipe_fs, fs)
            && core::ptr::eq(sc.last_pipe_gs, gs)
            && sc.last_pipe_mode == mode
            && sc.last_pipe_rows == rows
            && sc.last_pipe_num_colors == sc.cur_num_colors
        {
            (sc.last_pipe, sc.last_pipe_layout)
        } else {
            let l1_hit = if !sc.dev.is_null() && !vs.is_null() {
                let vs_ref = &*vs;
                let fs_ref = if fs.is_null() { None } else { Some(&*fs) };
                let gs_ref = if !gs.is_null() && (*gs).module != VK_NULL_HANDLE { Some(&*gs) } else { None };
                if vs_ref.module != VK_NULL_HANDLE && fs_ref.is_none_or(|f| f.module != VK_NULL_HANDLE) {
                    let (key, key_hash) = crate::ovk_vk::pipe::build_gfx_pipe_key(
                        vs_ref,
                        fs_ref,
                        gs_ref,
                        sc.cur_rp,
                        st,
                        mode,
                        sc.cur_num_colors,
                        sc.flip_y ^ rows,
                        sc.depth_mode,
                    );
                    if let Some(hit) = sc.lookups.as_deref().and_then(|lk| lk.lookup_pipe(key_hash, &key)) {
                        Some(hit)
                    } else {
                        let res = get_or_create_gfx_pipe_with_key_locked(
                            vs,
                            fs,
                            gs,
                            sc.cur_rp,
                            st,
                            mode,
                            sc.cur_num_colors,
                            rows,
                            &key,
                            key_hash,
                        );
                        if let (Some((p, pl)), Some(lk)) = (res, sc.lookups.as_deref_mut()) {
                            lk.insert_pipe(key_hash, key, p, pl);
                        }
                        res
                    }
                } else {
                    None
                }
            } else {
                get_or_create_gfx_pipe_locked(vs, fs, gs, sc.cur_rp, st, mode, sc.cur_num_colors, rows)
            };
            let Some((p, pl)) = l1_hit else {
                return false;
            };
            sc.last_pipe_ver = sc.pipe_state_ver;
            sc.last_pipe_rp = sc.cur_rp;
            sc.last_pipe_vs = vs;
            sc.last_pipe_fs = fs;
            sc.last_pipe_gs = gs;
            sc.last_pipe_mode = mode;
            sc.last_pipe_rows = rows;
            sc.last_pipe_num_colors = sc.cur_num_colors;
            sc.last_pipe = p;
            sc.last_pipe_layout = pl;
            (p, pl)
        };
        if sc.prof_sample {
            sc.prof_pipe += crate::ffi_switch::arm_get_system_tick().saturating_sub(pipe_t0);
        }
        bind_and_draw_one_locked(
            sc,
            st,
            prog_vs,
            vs_idx,
            vs,
            prog_fs,
            fs_idx,
            fs,
            prog_gs,
            gs_idx,
            gs,
            pipe,
            pipe_layout,
            is_indexed,
            mode,
            first_or_idxtype,
            count,
            index_addr,
            base_vertex,
            base_inst.max(0) as u32,
            inst_count as u32,
            indirect,
        )
    });
}

// NVN compute C0 holds 16-byte storage descriptors at byte 0x310. Translated
// indirect reads still compare guest addresses against these bounds, even
// though the actual load uses a Vulkan storage buffer. Graphics C0 differs.
const COMPUTE_SSBO_BASE: usize = 0x310 / 16;

fn compute_driver_constants(
    addr: &[u64; OVK_MAX_SSBOS],
    size: &[u64; OVK_MAX_SSBOS],
) -> [[u32; 4]; COMPUTE_SSBO_BASE + OVK_MAX_SSBOS] {
    let mut table = [[0; 4]; COMPUTE_SSBO_BASE + OVK_MAX_SSBOS];
    for i in 0..OVK_MAX_SSBOS {
        if addr[i] != 0 && size[i] != 0 {
            table[COMPUTE_SSBO_BASE + i] =
                [addr[i] as u32, (addr[i] >> 32) as u32, size[i].min(u32::MAX as u64) as u32, 0];
        }
    }
    table
}

#[derive(Clone, Copy)]
enum ComputeDispatchKind {
    Direct(u32, u32, u32),
    Indirect { buf: VkBuffer, off: u64 },
}

pub(crate) unsafe fn dispatch_compute_locked(sc: &mut OvkSubmitCtx, st: &OvkReplayState, gx: u32, gy: u32, gz: u32) {
    if gx == 0 || gy == 0 || gz == 0 || sc.cmd.is_null() {
        return;
    }
    let max_wg = OVK_VK.lock().phys_props.limits.maxComputeWorkGroupCount;
    if !compute_dims_within_limit(gx, gy, gz, max_wg) {
        static OOR_LOGS: AtomicU32 = AtomicU32::new(0);
        if OOR_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
            log_rust_locked(format_args!(
                "[ouncevk] DispatchCompute out-of-range {}x{}x{} > max {:?}; skipping",
                gx, gy, gz, max_wg
            ));
        }
        return;
    }
    dispatch_compute_common_locked(sc, st, ComputeDispatchKind::Direct(gx, gy, gz));
}

pub(crate) unsafe fn dispatch_compute_indirect_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    indirect_addr: u64,
) -> bool {
    if indirect_addr == 0 || sc.cmd.is_null() {
        return true;
    }
    flush_ubo_shadow_range(indirect_addr, 12);
    let Some((buf, off)) = shader_written_pool_buffer(sc, indirect_addr, 12) else {
        return false;
    };
    if (off & 3) != 0 {
        return false;
    }
    dispatch_compute_common_locked(sc, st, ComputeDispatchKind::Indirect { buf, off });
    true
}

unsafe fn dispatch_compute_common_locked(sc: &mut OvkSubmitCtx, st: &OvkReplayState, kind: ComputeDispatchKind) {
    let Some((prog_cs, cs_idx, cs)) = find_prog_stage_cached(sc, st.prog_cs, 5) else {
        note_stage_missing(st.prog_cs, STAGE_COMPUTE, GapEvent::Dropped);
        return;
    };
    if sc.cmd.is_null() {
        return;
    }
    if current_upload_remaining() < 4 * 1024 * 1024 {
        crate::ovk_vk::upload_stats::STATS.ring_flush();
        flush_work_cmd_locked(sc, false);
    }
    end_rp_locked(sc);

    let cs_ref = &*cs;
    let mut written_buf_texs: Vec<*mut OunceTexture> = Vec::new();
    for (bidx, b) in cs_ref.bindings.iter().take(MAX_SHADER_BINDINGS).enumerate() {
        if !b.has_tex_source() || !matches!(b.kind, 2 | 4 | 5) {
            continue;
        }
        let is_tb = cs_ref.binding_is_texel_buf.get(bidx).copied().unwrap_or(false);
        let is_tb_stor = cs_ref.binding_texel_storage.get(bidx).copied().unwrap_or(false);
        let t = bound_texture(st, 2, b, b.kind == 5 || is_tb_stor, None, None);
        if t.is_null() {
            continue;
        }
        if is_tb {
            if texel_buffer_view_for_submit_locked(sc, t, is_tb_stor || b.kind == 5)
                .is_ok_and(|bv| bv != VK_NULL_HANDLE)
                && (is_tb_stor || b.kind == 5)
                && (b.writable != 0 || b.kind == 5)
                && !written_buf_texs.iter().any(|&p| core::ptr::eq(p, t))
            {
                written_buf_texs.push(t);
            }
            continue;
        }
        upload_from_pool_locked(sc, t);
        if !ensure_texture_locked(t) {
            continue;
        }
        let target_lay = if b.kind == 5 { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
        cmd_transition_tex(sc.cmd, t, target_lay);
        if b.kind == 5 && b.writable != 0 {
            (*t).set_content_dirty(false);
            crate::ovk_vk::cmd_capture::watch_write(t, "a compute dispatch with an image to write");
        }
    }

    let (prof_gx, prof_gy, prof_gz) = match kind {
        ComputeDispatchKind::Direct(gx, gy, gz) => (gx, gy, gz),
        ComputeDispatchKind::Indirect { .. } => (0, 0, 0),
    };
    {
        static COMP_LOGS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if COMP_LOGS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4
            || crate::ovk_vk::core::GPU_SYNC.load(core::sync::atomic::Ordering::Relaxed)
        {
            match kind {
                ComputeDispatchKind::Direct(gx, gy, gz) => {
                    log_rust_locked(format_args!(
                        "[ouncevk] DispatchCompute {}x{}x{} hash={:02x}{:02x}{:02x}{:02x} binds={}",
                        gx,
                        gy,
                        gz,
                        cs_ref.hash[0],
                        cs_ref.hash[1],
                        cs_ref.hash[2],
                        cs_ref.hash[3],
                        cs_ref.bindings.len()
                    ));
                }
                ComputeDispatchKind::Indirect { buf, off } => {
                    log_rust_locked(format_args!(
                        "[ouncevk] DispatchComputeIndirect buf=0x{:x}+{} hash={:02x}{:02x}{:02x}{:02x} binds={}",
                        buf,
                        off,
                        cs_ref.hash[0],
                        cs_ref.hash[1],
                        cs_ref.hash[2],
                        cs_ref.hash[3],
                        cs_ref.bindings.len()
                    ));
                }
            }
        }
    }
    let Some((cp, pl)) = get_or_create_compute_pipe_locked(cs) else {
        return;
    };
    if !record_with_flush_retry(sc, |sc| {
        if sc.cmd.is_null() {
            return false;
        }
        vkCmdBindPipeline(sc.cmd, VK_PIPELINE_BIND_POINT_COMPUTE, cp);
        let Some((cdb, cdt)) =
            bind_shader_descriptor_set_locked(sc, st, prog_cs, cs_idx, cs, pl, 0, VK_PIPELINE_BIND_POINT_COMPUTE)
        else {
            return false;
        };
        if crate::ovk_vk::diag_frame::is_capturing() {
            crate::ovk_vk::diag_frame::record_dispatch(cs_ref.hash, prof_gx, prof_gy, prof_gz, cdb, cdt);
        }
        true
    }) {
        return;
    }
    let cs_hash = u64::from_be_bytes(cs_ref.hash);
    let prof_idx = crate::ovk_vk::gpu_prof::on_dispatch_begin(sc.slot, sc.cmd, prof_gx, prof_gy, prof_gz, cs_hash);
    if sc.gfx_ssbo_write_stages != 0 || sc.gfx_ssbo_read_stages != 0 {
        emit_full_gfx_storage_barrier_locked(sc);
    }
    match kind {
        ComputeDispatchKind::Direct(gx, gy, gz) => {
            set_ovk_abort_ctx_fmt(format_args!("vkCmdDispatch {}x{}x{}", gx, gy, gz));
            vkCmdDispatch(sc.cmd, gx, gy, gz);
        }
        ComputeDispatchKind::Indirect { buf, off } => {
            set_ovk_abort_ctx_fmt(format_args!("vkCmdDispatchIndirect buf=0x{:x}+{}", buf, off));
            vkCmdDispatchIndirect(sc.cmd, buf, off);
        }
    }
    clear_ovk_abort_ctx();
    crate::ovk_vk::gpu_prof::on_dispatch_end(sc.slot, sc.cmd, prof_idx);
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_SHADER_WRITE_BIT,
        // A draw, indirect dispatch, transfer, or host read can consume what this dispatch wrote (`shader_writes`).
        dstAccessMask: VK_ACCESS_INDIRECT_COMMAND_READ_BIT
            | VK_ACCESS_SHADER_READ_BIT
            | VK_ACCESS_SHADER_WRITE_BIT
            | VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT
            | VK_ACCESS_INDEX_READ_BIT
            | VK_ACCESS_TRANSFER_READ_BIT
            | VK_ACCESS_TRANSFER_WRITE_BIT
            | VK_ACCESS_HOST_READ_BIT,
    };
    vkCmdPipelineBarrier(
        sc.cmd,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_ALL_COMMANDS_BIT | VK_PIPELINE_STAGE_HOST_BIT,
        0,
        1,
        &mb,
        0,
        null(),
        0,
        null(),
    );
    for t in written_buf_texs {
        sync_buffer_tex_aliases_locked(sc, t);
    }
    sc.gfx_ssbo_write_stages = 0;
    sc.gfx_ssbo_read_stages = 0;
    sc.dispatch_count += 1;
}

pub(crate) unsafe fn draw_texture_locked(sc: &mut OvkSubmitCtx, st: &OvkReplayState, cmd: &OvkCmd) {
    let OvkCmd::DrawTex { handle, dst, src } = *cmd else {
        return;
    };
    let stex = resolve_tex_handle(handle, None, None);
    let dtex = if st.num_colors > 0 { ovk_find_texture(st.colors[0] as usize as *const c_void) } else { null_mut() };
    if stex.is_null() || dtex.is_null() || !ensure_texture_locked(stex) || !ensure_texture_locked(dtex) {
        return;
    }
    if (*stex).is_depth || (*dtex).is_depth || sc.cmd.is_null() {
        return;
    }
    end_rp_locked(sc);
    upload_from_pool_locked(sc, stex);
    cmd_transition_tex(sc.cmd, stex, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    cmd_transition_tex(sc.cmd, dtex, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);

    let mut sx0 = src[0] as i32;
    let mut sy0 = src[1] as i32;
    let mut sx1 = src[2] as i32;
    let mut sy1 = src[3] as i32;
    let mut dx0 = dst[0] as i32;
    let mut dy0 = dst[1] as i32;
    let mut dx1 = dst[2] as i32;
    let mut dy1 = dst[3] as i32;
    if sx0 == sx1 {
        sx0 = 0;
        sx1 = (*stex).width.max(1);
    }
    if sy0 == sy1 {
        sy0 = 0;
        sy1 = (*stex).height.max(1);
    }
    if dx0 == dx1 {
        dx0 = 0;
        dx1 = (*dtex).width.max(1);
    }
    if dy0 == dy1 {
        dy0 = 0;
        dy1 = (*dtex).height.max(1);
    }

    let ib = VkImageBlit {
        srcSubresource: VkImageSubresourceLayers {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            mipLevel: 0,
            baseArrayLayer: 0,
            layerCount: 1,
        },
        srcOffsets: [VkOffset3D { x: sx0, y: sy0, z: 0 }, VkOffset3D { x: sx1, y: sy1, z: 1 }],
        dstSubresource: VkImageSubresourceLayers {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            mipLevel: 0,
            baseArrayLayer: 0,
            layerCount: 1,
        },
        dstOffsets: [VkOffset3D { x: dx0, y: dy0, z: 0 }, VkOffset3D { x: dx1, y: dy1, z: 1 }],
    };
    set_ovk_abort_ctx("vkCmdBlitImage(draw_tex)");
    vkCmdBlitImage(
        sc.cmd,
        (*stex).vk_img,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        (*dtex).vk_img,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        1,
        &ib,
        VK_FILTER_LINEAR,
    );
    clear_ovk_abort_ctx();
    cmd_transition_tex(sc.cmd, dtex, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    (*dtex).set_content_dirty(false);
    crate::ovk_vk::cmd_capture::watch_write(dtex, "DrawTexture");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Celeste (lower-left origin) draws its picture to a target of 1922x1082 and then to the window. Only
    /// the draw to the window is turned; the other one keeps the rows of the console.
    #[test]
    fn only_a_bound_window_texture_makes_the_pass_a_window_pass() {
        let mut offscreen = crate::ovk_types::OunceTexture::default();
        let mut window = crate::ovk_types::OunceTexture { is_swapchain_target: true, ..Default::default() };
        let mut sc = OvkSubmitCtx::default();
        unsafe {
            // A pass with depth only.
            assert!(!bound_targets_have_window(&sc));
            sc.cur_num_colors = 1;
            sc.cur_rt_colors[0] = &mut offscreen;
            assert!(!bound_targets_have_window(&sc));
            assert!(console_rows(WindowOriginMode::LowerLeft, bound_targets_have_window(&sc)));
            sc.cur_rt_colors[0] = &mut window;
            assert!(bound_targets_have_window(&sc));
            assert!(!console_rows(WindowOriginMode::LowerLeft, bound_targets_have_window(&sc)));
            // An upper-left origin has the rows of Vulkan for each target.
            assert!(!console_rows(WindowOriginMode::UpperLeft, false));
            // A window texture in an entry that is not in use does not count.
            sc.cur_rt_colors[0] = &mut offscreen;
            sc.cur_rt_colors[1] = &mut window;
            assert!(!bound_targets_have_window(&sc));
            sc.cur_num_colors = 2;
            assert!(bound_targets_have_window(&sc));
            sc.cur_rt_colors[1] = core::ptr::null_mut();
            assert!(!bound_targets_have_window(&sc));
        }
    }

    #[test]
    fn compute_driver_bounds_include_the_fourth_skin_weight() {
        let mut addr = [0; OVK_MAX_SSBOS];
        let mut size = [0; OVK_MAX_SSBOS];
        addr[1] = 0x1_0040_0000;
        size[1] = 482304;
        let table = compute_driver_constants(&addr, &size);
        // The translated shader checks the fourth weight against c0[50].xyz.
        // A missing size rejected 460 vertices in each of two captured poses.
        let descriptor = table[50];
        let base = u64::from(descriptor[0]) | (u64::from(descriptor[1]) << 32);
        let fourth = addr[1] + 272 * 24 + 20;
        assert!(fourth.wrapping_sub(base) < u64::from(descriptor[2]));
        assert_eq!(descriptor[2], 482304);
        assert_eq!(table[49], [0; 4]);
    }

    fn sampled_binding(nvn_slot: i32) -> ShaderBindingRecord {
        ShaderBindingRecord {
            set: 1,
            binding: 1,
            kind: 4,
            writable: 0,
            nvn_slot,
            sampler_slot: -1,
            size_bytes: 0,
            expected_view: 0,
            ubo_tex: None,
        }
    }

    #[test]
    fn a_split_during_binding_restarts_only_the_unrecorded_draw() {
        let mut sc = OvkSubmitCtx::default();
        let mut pending = Some(1.0);
        let mut ops = Vec::new();
        let done = record_with_flush_retry(&mut sc, |sc| {
            ops.push(if pending.take().is_some() { "clear" } else { "load" });
            if sc.flush_count == 0 {
                sc.flush_count += 1;
                return false;
            }
            ops.push("draw");
            sc.flush_count += 1; // GPU sync after a successful draw must not repeat it.
            true
        });
        assert!(done);
        assert_eq!(ops, ["clear", "load", "draw"]);
        let mut attempts = 0;
        assert!(!record_with_flush_retry(&mut sc, |sc| {
            attempts += 1;
            sc.flush_count += 1;
            false
        }));
        assert_eq!(attempts, 2, "a draw too large for a fresh buffer cannot loop forever");
    }

    #[test]
    fn a_shadow_clear_must_cover_the_entire_depth_only_pass() {
        let mut st = OvkReplayState::new();
        st.num_colors = 0;
        st.has_scissor = true;
        st.sc_x = 0;
        st.sc_y = 0;
        st.sc_w = 200;
        st.sc_h = 200;
        assert!(full_depth_clear(&st, 200, 200));
        assert!(!full_depth_clear(&st, 200, 201));
        st.sc_w = i32::MAX;
        st.sc_h = i32::MAX;
        assert!(full_depth_clear(&st, 200, 200));
        st.sc_w = 199;
        assert!(!full_depth_clear(&st, 200, 200));
        st.sc_w = 200;
        st.sc_x = 1;
        assert!(!full_depth_clear(&st, 200, 200));
        st.has_scissor = false;
        assert!(full_depth_clear(&st, 200, 200));
        st.num_colors = 1;
        assert!(!full_depth_clear(&st, 200, 200));
    }

    #[test]
    fn a_binding_finds_its_texture_in_the_table_its_slot_names() {
        let mut st = OvkReplayState::new();
        // The game binds separate texture 3 of the fragment stage (slot 128 + 3 in a binding record).
        st.sep_tex_bound[1][3] = true;
        st.sep_tex_handle[1][3] = 42;
        let mut separate = sampled_binding(131);
        separate.sampler_slot = 4;
        unsafe {
            assert_eq!(sampled_handle(&st, 1, &separate), Some((42, false)));
            st.sep_samp_bound[1][4] = true;
            assert_eq!(sampled_handle(&st, 1, &separate), Some((42, true)));
            st.sep_samp_handle[1][4] = 9;
            assert_eq!(sampled_handle(&st, 1, &separate), Some(((9 << 32) | 42, true)));
            // Index 3 of the textures that are bound with a sampler is another slot, and it is empty.
            assert_eq!(sampled_handle(&st, 1, &sampled_binding(3)), None);
            assert_eq!(sampled_handle(&st, 0, &separate), None);

            st.tex_bound[1][3] = true;
            st.sep_tex_bound[1][3] = false;
            st.tex_handle[1][3] = (7 << 32) | 17;
            let mut combined = sampled_binding(3);
            assert_eq!(sampled_handle(&st, 1, &combined), Some(((7 << 32) | 17, true)));
            combined.sampler_slot = 4;
            assert_eq!(sampled_handle(&st, 1, &combined), Some(((9 << 32) | 17, true)));
            assert_eq!(sampled_handle(&st, 1, &separate), None);
            assert_eq!(sampled_handle(&st, 1, &sampled_binding(-1)), None);
        }
        // Nothing is bound: the lookup gives no texture and does not read past a table.
        unsafe {
            assert!(bound_texture(&st, 1, &sampled_binding(131), true, None, None).is_null());
            assert!(bound_texture(&st, 1, &sampled_binding(255), false, None, None).is_null());
            assert!(bound_texture(&st, 1, &sampled_binding(100_000), true, None, None).is_null());
        }
    }

    #[test]
    fn storage_image_in_general_layout_does_not_retransition_or_break_rp() {
        assert_eq!(target_layout_for_binding(5), VK_IMAGE_LAYOUT_GENERAL);
        assert_eq!(target_layout_for_binding(2), VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
        assert_eq!(target_layout_for_binding(4), VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);

        // Storage image (kind == 5) already clean & created in GENERAL must NOT trigger sync/end_rp
        assert_eq!(tex_sync_target_layout(false, true, VK_IMAGE_LAYOUT_GENERAL, 5), None);
        // Storage image in SHADER_READ_ONLY_OPTIMAL must transition to GENERAL
        assert_eq!(
            tex_sync_target_layout(false, true, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, 5),
            Some(VK_IMAGE_LAYOUT_GENERAL)
        );
        // Sampled image (kind == 2/4) in GENERAL must transition to SHADER_READ_ONLY_OPTIMAL
        assert_eq!(
            tex_sync_target_layout(false, true, VK_IMAGE_LAYOUT_GENERAL, 2),
            Some(VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL)
        );
    }

    #[test]
    fn choose_storage_image_view_avoids_sample_view_on_custom_swizzle_and_oom() {
        let dummy = 0xDEAD;
        let mut tex = OunceTexture {
            vk_storage_ok: true,
            swizzle: [2, 3, 4, 2],
            vk_view: 0x100,
            vk_sample_view: 0x200,
            ..OunceTexture::default()
        };

        // 1. Non-identity swizzle registered without view (!has_view): must choose tex.vk_view, NEVER vk_sample_view
        assert_eq!(choose_storage_image_descriptor_view(&tex, false, 0x200, false, false, dummy), 0x100);
        assert_eq!(choose_storage_image_descriptor_view(&tex, false, 0x200, true, false, dummy), 0x100);

        // 2. Slot with has_view == true but slot_storage_ok == false (e.g., sRGB or custom-swizzle slot view): falls back to tex.vk_view
        assert_eq!(choose_storage_image_descriptor_view(&tex, true, 0x300, false, false, dummy), 0x100);

        // 3. Valid storage slot view (has_view == true, slot_storage_ok == true): chooses slot_view
        assert_eq!(choose_storage_image_descriptor_view(&tex, true, 0x300, true, false, dummy), 0x300);

        // 4. OOM fallback: ensure_texture_locked clears vk_storage_ok and leaves vk_view = VK_NULL_HANDLE -> must choose dummy
        tex.vk_storage_ok = false;
        tex.vk_view = VK_NULL_HANDLE;
        assert_eq!(choose_storage_image_descriptor_view(&tex, false, VK_NULL_HANDLE, false, false, dummy), dummy);
        assert_eq!(choose_storage_image_descriptor_view(&tex, true, 0x200, false, false, dummy), dummy);
    }

    #[test]
    fn geometry_stage_maps_to_dedicated_slot_3_without_aliasing_vs() {
        assert_eq!(map_nvn_stage_slot(0), Some(0));
        assert_eq!(map_nvn_stage_slot(1), Some(1));
        assert_eq!(map_nvn_stage_slot(5), Some(2));
        assert_eq!(map_nvn_stage_slot(2), Some(3));
        assert_eq!(map_nvn_stage_slot(3), None);
    }

    #[test]
    fn dyn_ubo_offsets_sort_by_binding_order() {
        let mut pairs = [(5, 500), (0, 100), (3, 300), (1, 200)];
        sort_dyn_offsets(&mut pairs);
        assert_eq!(pairs, [(0, 100), (1, 200), (3, 300), (5, 500)]);

        let mut single = [(2, 256)];
        sort_dyn_offsets(&mut single);
        assert_eq!(single, [(2, 256)]);

        let mut empty: [(u32, u32); 0] = [];
        sort_dyn_offsets(&mut empty);
    }

    #[test]
    fn coalesce_bind_runs_batches_contiguous_sets() {
        assert_eq!(coalesce_bind_runs([true, true, false]), [(0, 2), (0, 0), (0, 0)]);
        assert_eq!(coalesce_bind_runs([true, false, true]), [(0, 1), (2, 1), (0, 0)]);
        assert_eq!(coalesce_bind_runs([true, true, true]), [(0, 3), (0, 0), (0, 0)]);
        assert_eq!(coalesce_bind_runs([false, false, false]), [(0, 0), (0, 0), (0, 0)]);
        assert_eq!(coalesce_bind_runs([false, true, true]), [(1, 2), (0, 0), (0, 0)]);
    }

    #[test]
    fn compute_draw_vertex_span_clamps_non_indexed_and_instanced_draws() {
        // Instanced stream (divisor > 0): 1 instance at first_inst=0, stride=48, attrib_end=48 -> 48 bytes.
        assert_eq!(compute_draw_vertex_span(true, 1, 300, 0, 1, 48, 1, 48), Some(48));
        // Instanced stream with first_inst=2, inst_cnt=3, stride=32, attrib_end=28 -> last_inst=4 -> 4*32 + 32 = 160.
        assert_eq!(compute_draw_vertex_span(true, 1, 300, 2, 3, 32, 1, 28), Some(160));
        // Non-indexed per-vertex stream (divisor == 0): first=10, count=4, stride=24, attrib_end=32 -> 13*24 + 32 = 344.
        assert_eq!(compute_draw_vertex_span(false, 10, 4, 0, 1, 24, 0, 32), Some(344));
        // Non-indexed with negative first vertex or non-positive count -> None.
        assert_eq!(compute_draw_vertex_span(false, -1, 4, 0, 1, 24, 0, 32), None);
        assert_eq!(compute_draw_vertex_span(false, 0, 0, 0, 1, 24, 0, 32), None);
        // Indexed per-vertex stream -> None (uses full vb_size).
        assert_eq!(compute_draw_vertex_span(true, 1, 300, 0, 1, 24, 0, 32), None);
    }

    #[test]
    fn effective_ubo_upload_size_rounds_max_read_to_256_within_bound_size() {
        // Different shader stages reading 1808 vs 1936 bytes of the same 4096-byte UBO both round up to 2048.
        assert_eq!(effective_ubo_upload_size(4096, 1808), 2048);
        assert_eq!(effective_ubo_upload_size(4096, 1936), 2048);
        // Never reads past the bound size usz.
        assert_eq!(effective_ubo_upload_size(192, 128), 192);
        // 0 or >= usz preserves usz.
        assert_eq!(effective_ubo_upload_size(4096, 0), 4096);
        assert_eq!(effective_ubo_upload_size(1024, 2048), 1024);
        // Bounds above 65536 bytes cap to Maxwell's 64 KiB constant buffer limit.
        assert_eq!(effective_ubo_upload_size(131072, 0), 65536);
    }

    #[test]
    fn is_noop_unqueried_draw_only_elides_side_effect_free_draws() {
        let mut st = OvkReplayState::new();
        st.num_colors = 0;
        st.depth_state = 1; // depthTestEnable=1, depthWrite=0, stencilTest=0
        st.chmask = 0xFFFF_FFFF;
        assert!(is_noop_unqueried_draw(&st, false, false, false, false));

        // Color target bound with channel mask == 0 is still a no-op.
        st.num_colors = 1;
        st.chmask = 0;
        assert!(is_noop_unqueried_draw(&st, false, false, false, false));

        // Any active color channel write keeps the draw.
        st.chmask = 0xF;
        assert!(!is_noop_unqueried_draw(&st, false, false, false, false));
        st.num_colors = 0;

        // Depth write, stencil test, FS, GS, VS writable bindings, or pending clear keep the draw.
        st.depth_state = 1 | (1 << 1);
        assert!(!is_noop_unqueried_draw(&st, false, false, false, false));
        st.depth_state = 1 | (1 << 6);
        assert!(!is_noop_unqueried_draw(&st, false, false, false, false));
        st.depth_state = 1;
        assert!(!is_noop_unqueried_draw(&st, false, true, false, false));
        assert!(!is_noop_unqueried_draw(&st, false, false, true, false));
        assert!(!is_noop_unqueried_draw(&st, true, false, false, false));
        assert!(!is_noop_unqueried_draw(&st, false, false, false, true));
    }

    #[test]
    fn ubo_bindless_handles_resolve_from_guest_ubo_and_dirty_shadow() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        crate::ovk_vk::core::invalidate_slice_cache();

        let mut ubo_a = [0u8; 256];
        let mut ubo_b = [0u8; 64];
        // Combined handle at ubo_a + 0x10: tid=0x13c (316), sid=0x1d9 (473) -> 0x1d90_013c
        ubo_a[0x10..0x14].copy_from_slice(&0x1d90_013c_u32.to_le_bytes());
        // Separate sampler word in ubo_b + 0x08: sid=0x1ad (429) -> 0x1ad0_0000
        ubo_b[0x08..0x0C].copy_from_slice(&0x1ad0_0000_u32.to_le_bytes());

        const GPU_A: u64 = 0x7000_1000_0000;
        const GPU_B: u64 = 0x7000_2000_0000;
        {
            let mut tbl = NVN_TABLES.lock();
            tbl.pools.push(Box::new(crate::ovk_types::OuncePool {
                in_use: true,
                key_obj: GPU_A,
                cpu: ubo_a.as_mut_ptr(),
                gpu_base: GPU_A,
                size: ubo_a.len(),
                ..Default::default()
            }));
            tbl.pools.push(Box::new(crate::ovk_types::OuncePool {
                in_use: true,
                key_obj: GPU_B,
                cpu: ubo_b.as_mut_ptr(),
                gpu_base: GPU_B,
                size: ubo_b.len(),
                ..Default::default()
            }));
        }

        let mut st = OvkReplayState::new();
        st.ubo_addr[1][8] = GPU_A;
        st.ubo_size[1][8] = ubo_a.len() as u64;
        st.ubo_addr[1][1] = GPU_B;
        st.ubo_size[1][1] = ubo_b.len() as u64;
        st.tex_pool_base = 100;
        st.samp_pool_base = 20;
        st.sep_samp_bound[1][3] = true;
        st.sep_samp_handle[1][3] = 555;

        let mut b = sampled_binding(-1);
        b.ubo_tex = Some(UboTexRef { ubo_slot: 8, byte_off: 0x10, sampler: UboSamplerSource::Combined });
        unsafe {
            assert_eq!(sampled_handle(&st, 1, &b), Some((((473 + 20) << 32) | (316 + 100), true)));
            assert_eq!(bound_tex_slot_ids(&st, 1, &b), (None, Some(316 + 100)));

            // Sampled-only image (kind == 2) omits sampler.
            b.kind = 2;
            assert_eq!(sampled_handle(&st, 1, &b), Some((316 + 100, false)));

            // Storage image (kind == 5) places tid in img_tid.
            b.kind = 5;
            assert_eq!(bound_tex_slot_ids(&st, 1, &b), (Some(316 + 100), None));

            // Separate sampler sources: UBO, C2SepSlot, ConstId.
            b.kind = 4;
            b.ubo_tex = Some(UboTexRef {
                ubo_slot: 8,
                byte_off: 0x10,
                sampler: UboSamplerSource::Ubo { slot: 1, byte_off: 8 },
            });
            assert_eq!(sampled_handle(&st, 1, &b), Some((((429 + 20) << 32) | (316 + 100), true)));

            b.ubo_tex = Some(UboTexRef { ubo_slot: 8, byte_off: 0x10, sampler: UboSamplerSource::C2SepSlot(3) });
            assert_eq!(sampled_handle(&st, 1, &b), Some(((555 << 32) | (316 + 100), true)));

            b.ubo_tex = Some(UboTexRef { ubo_slot: 8, byte_off: 0x10, sampler: UboSamplerSource::ConstId(9) });
            assert_eq!(sampled_handle(&st, 1, &b), Some((((9 + 20) << 32) | (316 + 100), true)));
            assert_eq!(resolve_ubo_sampler_handle(&st, 1, b.ubo_tex.unwrap()), Some(9 + 20));

            // Out-of-bounds offset fails cleanly.
            b.ubo_tex = Some(UboTexRef { ubo_slot: 8, byte_off: 256, sampler: UboSamplerSource::Combined });
            assert_eq!(sampled_handle(&st, 1, &b), None);

            // Deferred UBO shadow override must take precedence over stale guest RAM.
            let mut shadow_chunk = [0u8; 64];
            shadow_chunk[0x10..0x14].copy_from_slice(&0x0050_0042_u32.to_le_bytes()); // tid=0x42 (66), sid=5
            let mut rest = [0u8; 64];
            let dirty_cmds: [OvkCmd; 4] = core::array::from_fn(|k| {
                let data = if k == 0 { shadow_chunk } else { rest };
                OvkCmd::UpdateUbo { dst_addr: GPU_A + (k as u64) * 64, size: 64, data }
            });
            let _ = &mut rest;
            // Seed shadow via UpdateUbo (>=256B covering GPU_A) and keep dirty before flush.
            let mut tmp_guest = ubo_a;
            let _ = crate::ovk_vk::core::test_seed_dirty_ubo_shadow(GPU_A, tmp_guest.as_mut_ptr(), &dirty_cmds);
            b.ubo_tex = Some(UboTexRef { ubo_slot: 8, byte_off: 0x10, sampler: UboSamplerSource::Combined });
            assert_eq!(sampled_handle(&st, 1, &b), Some((((5 + 20) << 32) | (0x42 + 100), true)));

            crate::ovk_vk::core::invalidate_slice_cache();
        }
        NVN_TABLES.lock().pools.retain(|p| p.key_obj != GPU_A && p.key_obj != GPU_B);
    }

    #[test]
    fn compute_dims_within_limit_checks_bounds_and_zero_fallback() {
        assert!(compute_dims_within_limit(1, 1, 1, [65535, 65535, 65535]));
        assert!(compute_dims_within_limit(65535, 64, 64, [65535, 65535, 65535]));
        assert!(!compute_dims_within_limit(0, 1, 1, [65535, 65535, 65535]));
        // Dimensions observed in Final Fantasy Resonance ffr-04 abort must be rejected.
        assert!(!compute_dims_within_limit(606282568, 1006642508, 606741332, [65535, 65535, 65535]));
        // Zero limit (uninitialized physical device props in host tests) falls back to 65535.
        assert!(compute_dims_within_limit(65535, 1, 1, [0, 0, 0]));
        assert!(!compute_dims_within_limit(65536, 1, 1, [0, 0, 0]));
    }

    #[test]
    fn texel_buffer_byte_range_handles_buffer_and_clamps_to_pool() {
        assert_eq!(texel_buffer_byte_range(10, 1024, 1, 1, 4, 256, 8192), Some((256, 4096)));
        assert_eq!(texel_buffer_byte_range(10, 1024, 1, 1, 4, 4096, 5000), Some((4096, 904)));
        assert_eq!(texel_buffer_byte_range(10, 1024, 1, 1, 4, -1, 8192), None);
        assert_eq!(texel_buffer_byte_range(10, 1024, 1, 1, 4, 8190, 8192), None);
    }

    #[test]
    fn gfx_storage_barrier_action_classifies_raw_war_and_non_vs_stages() {
        // Disjoint writes/reads require no barrier.
        assert_eq!(
            gfx_storage_barrier_action(
                VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
                0,
                VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
                false,
                false
            ),
            None
        );
        // Read-only draw following another read-only draw requires no barrier.
        assert_eq!(gfx_storage_barrier_action(0, VK_PIPELINE_STAGE_VERTEX_SHADER_BIT, 0, true, false), None);
        // Overlapping VS write -> VS read (RAW): in-RP VS barrier.
        assert_eq!(gfx_storage_barrier_action(VK_PIPELINE_STAGE_VERTEX_SHADER_BIT, 0, 0, true, false), Some(true));
        // Overlapping VS read -> VS write (WAR): in-RP VS barrier.
        assert_eq!(
            gfx_storage_barrier_action(
                0,
                VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
                VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
                false,
                true
            ),
            Some(true)
        );
        // Overlapping VS write -> VS write (RMW): in-RP VS barrier.
        assert_eq!(
            gfx_storage_barrier_action(
                VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
                0,
                VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
                true,
                false
            ),
            Some(true)
        );
        // FS write or FS read before write requires full barrier outside RP.
        assert_eq!(gfx_storage_barrier_action(VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, 0, 0, true, false), Some(false));
        assert_eq!(
            gfx_storage_barrier_action(
                0,
                VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
                VK_PIPELINE_STAGE_VERTEX_SHADER_BIT,
                false,
                true
            ),
            Some(false)
        );
    }

    #[test]
    fn disjoint_storage_ranges_merge_and_detect_overlap() {
        let mut buf = [(0u64, 0u64); 2];
        let mut len = 0u8;
        let mut ov = false;
        ranges_push(&mut buf, &mut len, &mut ov, 0x1000, 0x2000);
        // Adjacent merges in place.
        ranges_push(&mut buf, &mut len, &mut ov, 0x2000, 0x3000);
        assert_eq!((len, ov, buf[0]), (1, false, (0x1000, 0x3000)));
        // Second disjoint range fits without overflow.
        ranges_push(&mut buf, &mut len, &mut ov, 0x5000, 0x6000);
        assert_eq!((len, ov), (2, false));

        // Disjoint query does not overlap.
        assert!(!ranges_overlap(&buf[..2], false, &[(0x3000, 0x5000)], false));
        // Overlapping query hits.
        assert!(ranges_overlap(&buf[..2], false, &[(0x5800, 0x7000)], false));
        // Third disjoint range sets overflow -> conservative overlap against any non-empty query.
        ranges_push(&mut buf, &mut len, &mut ov, 0x8000, 0x9000);
        assert!(ov);
        assert!(ranges_overlap(&buf[..2], ov, &[(0x9999_0000, 0x9999_1000)], false));
        assert!(!ranges_overlap(&buf[..2], ov, &[], false));
    }

    #[test]
    fn validated_gpu_reads_invalidation_clears_or_trims_overlapping_spans() {
        let mut sc = OvkSubmitCtx::default();
        GPU_WRITTEN_GEN.store(42, Ordering::Release);
        sc.gpu_wr_cache_gen = 42;
        shader_writes::record(&mut sc.validated_gpu_reads, 0x1000, 0x400);
        assert!(shader_writes::is_fully_covered(&sc.validated_gpu_reads, 0x1000, 0x400));

        // Overlapping transfer write trims/invalidates cached range.
        shader_writes::invalidate_interval(&mut sc.validated_gpu_reads, 0x1100, 0x100);
        assert!(!shader_writes::is_fully_covered(&sc.validated_gpu_reads, 0x1000, 0x400));
        assert!(shader_writes::is_fully_covered(&sc.validated_gpu_reads, 0x1000, 0x100));

        // Refreshing cache snapshot clears stale validated reads.
        unsafe { refresh_gpu_wr_cache(&mut sc) };
        assert!(sc.validated_gpu_reads.is_empty());
    }

    #[test]
    fn write_expanded_quad_indices_matches_vec_helpers() {
        let mut out = [0u32; 12];
        unsafe {
            write_expanded_quad_indices(out.as_mut_ptr(), 2, false, 10, null());
            assert_eq!(out.as_slice(), expand_quad_indices_non_indexed(10, 8).as_slice());

            let u8_src = [1u8, 2, 3, 4, 9, 8, 7, 6];
            write_expanded_quad_indices(out.as_mut_ptr(), 2, true, 0, u8_src.as_ptr());
            assert_eq!(out.as_slice(), expand_quad_indices_u8(&u8_src, 8).as_slice());

            let u16_src = [10u16, 11, 12, 13, 20, 21, 22, 23];
            write_expanded_quad_indices(out.as_mut_ptr(), 2, true, 1, u16_src.as_ptr().cast());
            assert_eq!(out.as_slice(), expand_quad_indices_u16(&u16_src, 8).as_slice());

            let u32_src = [100u32, 101, 102, 103, 200, 201, 202, 203];
            write_expanded_quad_indices(out.as_mut_ptr(), 2, true, 2, u32_src.as_ptr().cast());
            assert_eq!(out.as_slice(), expand_quad_indices_u32(&u32_src, 8).as_slice());
        }
    }
}
