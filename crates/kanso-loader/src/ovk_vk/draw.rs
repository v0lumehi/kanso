#![allow(dead_code, non_snake_case)]

use alloc::vec;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::ovk_vk::shader_writes;

use kanso_vk::bitpack::ovk_unpack32;
use kanso_vk::cmd_ir::{
    map_nvn_stage_slot, OvkCmd, OvkReplayState, OVK_MAX_COLOR_TARGETS, OVK_MAX_IMG_BINDS, OVK_MAX_SEP_SAMP,
    OVK_MAX_SSBOS, OVK_MAX_TEX_BINDS, OVK_MAX_UBOS, OVK_MAX_VTX_ATTRIBS, OVK_MAX_VTX_STREAMS, OVK_UPLOAD_CAP,
};
use kanso_vk::origin::{
    compute_scissor, compute_viewport, console_rows, plan_3d_slice_draws, scissor_origin, select_3d_rt_view_type,
    ViewType3D, ViewportInput, WindowOriginMode,
};
use kanso_vk::pass::{select_storage_image_view, StorageImageViewChoice};
use kanso_vk::pipe::{
    expand_quad_indices_non_indexed, expand_quad_indices_u16, expand_quad_indices_u32, expand_quad_indices_u8,
};
use kanso_vk::spv::{
    desc_type_for_kind, ShaderBindingRecord, TexSlot, MAX_SHADER_BINDINGS, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
    VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, VK_DESCRIPTOR_TYPE_SAMPLER, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
    VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
    VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER,
};

use crate::ovk_nvn::{ovk_cpu_ptr_range, ovk_find_program, ovk_find_texture, NVN_TABLES, OVK_VK};
use crate::ovk_types::{CachedShader, OunceProgram, OunceTexture, OvkFbKey, OvkRpKey, OvkSubmitCtx};
use crate::ovk_vk::core::{
    alloc_upload_sc_locked, current_upload_remaining, find_pool_range_for_gpu, flush_work_cmd_locked,
    upload_buf_handle, upload_ptr_base, upload_slice_cached_locked,
};
use crate::ovk_vk::pipe::{
    get_or_create_compute_pipe_locked, get_or_create_fb_locked, get_or_create_gfx_pipe_locked,
    get_or_create_render_pass_locked, get_or_create_sampler,
};
use crate::ovk_vk::pipe_record::{note_rp_drop, note_stage_missing, note_unresolved_in};
use crate::ovk_vk::tex::{
    cmd_transition_tex, ensure_texel_buffer_view_locked, ensure_texture_locked,
    get_or_create_3d_layered_rt_view_locked, get_or_create_3d_slice_view_locked, get_or_create_layered_rt_view_locked,
    get_or_create_rt_view_locked, get_slot_view_locked, sync_buffer_tex_aliases_locked, tex_layer_count,
    upload_from_pool_locked,
};
use crate::shims::core::log_rust_locked;
use crate::shims::diag::{clear_ovk_abort_ctx, set_ovk_abort_ctx, set_ovk_abort_ctx_fmt};
use crate::vk_ffi::{
    vkAllocateDescriptorSets, vkCmdBeginRenderPass, vkCmdBindDescriptorSets, vkCmdBindIndexBuffer, vkCmdBindPipeline,
    vkCmdBindVertexBuffers, vkCmdBlitImage, vkCmdDispatch, vkCmdDraw, vkCmdDrawIndexed, vkCmdEndRenderPass,
    vkCmdPipelineBarrier, vkCmdSetBlendConstants, vkCmdSetScissor, vkCmdSetStencilCompareMask,
    vkCmdSetStencilReference, vkCmdSetStencilWriteMask, vkCmdSetViewport, vkUpdateDescriptorSets, VkBuffer,
    VkBufferView, VkClearValue, VkDescriptorBufferInfo, VkDescriptorImageInfo, VkDescriptorSet,
    VkDescriptorSetAllocateInfo, VkExtent2D, VkImageBlit, VkImageSubresourceLayers, VkMemoryBarrier, VkOffset2D,
    VkOffset3D, VkPipeline, VkPipelineLayout, VkRect2D, VkRenderPassBeginInfo, VkSampler, VkViewport,
    VkWriteDescriptorSet, VK_ACCESS_INDEX_READ_BIT, VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_SHADER_WRITE_BIT,
    VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT, VK_ATTACHMENT_LOAD_OP_LOAD, VK_FILTER_LINEAR, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_INDEX_TYPE_UINT16, VK_INDEX_TYPE_UINT32,
    VK_NULL_HANDLE, VK_PIPELINE_BIND_POINT_COMPUTE, VK_PIPELINE_BIND_POINT_GRAPHICS,
    VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_STENCIL_FACE_BACK_BIT,
    VK_STENCIL_FACE_FRONT_BIT, VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, VK_STRUCTURE_TYPE_MEMORY_BARRIER,
    VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, VK_SUBPASS_CONTENTS_INLINE,
    VK_SUCCESS,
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
    let sid = ((handle >> 32) & 0xFFFF_FFFF) as usize;
    if let Some(os) = out_sampler {
        *os = resolve_sep_samp_handle(sid as u64);
    }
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

/// Whether the game has bound a texture to the slot that binding `b` of stage slot `ns` reads.
pub(crate) fn tex_slot_is_bound(st: &OvkReplayState, ns: usize, b: &ShaderBindingRecord) -> bool {
    match b.tex_slot() {
        TexSlot::Separate(i) => st.sep_tex_bound[ns][i],
        TexSlot::Combined(i) => st.tex_bound[ns][i],
        TexSlot::None => false,
    }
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
        _ => null_mut(),
    }
}

pub(crate) unsafe fn resolve_sep_samp_handle(handle: u64) -> VkSampler {
    let sid = (handle & 0xFFFF_FFFF) as usize;
    let (has_sampler, params, cached) = {
        let tbl = NVN_TABLES.lock();
        match tbl.samp_slots.get(sid) {
            Some(s) => (s.has_sampler, s.params, s.sampler),
            None => (false, Default::default(), VK_NULL_HANDLE),
        }
    };
    if !has_sampler {
        return OVK_VK.lock().dummy_sampler;
    }
    if cached != VK_NULL_HANDLE {
        return cached;
    }
    let smp = get_or_create_sampler(&params);
    let mut tbl = NVN_TABLES.lock();
    if let Some(s) = tbl.samp_slots.get_mut(sid) {
        s.sampler = smp;
    }
    smp
}

pub(crate) unsafe fn end_rp_locked(sc: &mut OvkSubmitCtx) {
    if sc.rp_active {
        let sample_rt0 = sc.cur_rt_colors[0];
        if !sc.cmd.is_null() {
            vkCmdEndRenderPass(sc.cmd);
        }
        sc.rp_active = false;
        sc.cur_rp = VK_NULL_HANDLE;
        sc.cur_fb = VK_NULL_HANDLE;
        sc.cur_num_colors = 0;
        sc.cur_rt_colors = [null_mut(); OVK_MAX_COLOR_TARGETS];
        sc.cur_rt_depth = null_mut();
        sc.cur_depth_layout = VK_IMAGE_LAYOUT_UNDEFINED;
        sc.cur_has_depth = false;
        sc.cur_has_stencil = false;
        sc.dyn_vp_set = false;
        sc.dyn_sc_set = false;
        if crate::ovk_vk::diag_frame::is_capturing() && !sample_rt0.is_null() {
            crate::ovk_vk::diag_frame::sample_color_target_locked(sc, sample_rt0, "end_rp");
        }
    }
}

pub(crate) unsafe fn find_prog_stage(
    prog_u64: u64,
    stage: u8,
) -> Option<(*mut OunceProgram, usize, *const CachedShader)> {
    if prog_u64 == 0 {
        return None;
    }
    let prog = ovk_find_program(prog_u64 as usize as *const c_void);
    if prog.is_null() {
        return None;
    }
    let p = &*prog;
    let cnt = (p.stage_count as usize).min(6);
    for s in 0..cnt {
        if p.stage_types[s] == stage && !p.shaders[s].is_null() && (*p.shaders[s]).module != VK_NULL_HANDLE {
            return Some((prog, s, p.shaders[s] as *const CachedShader));
        }
    }
    None
}

/// Whether the program `prog_u64` has a stage of type `stage`, with or without a shader for it. `false` for
/// no program.
unsafe fn prog_declares_stage(prog_u64: u64, stage: u8) -> bool {
    if prog_u64 == 0 {
        return false;
    }
    let prog = ovk_find_program(prog_u64 as usize as *const c_void);
    if prog.is_null() {
        return false;
    }
    let p = &*prog;
    let cnt = (p.stage_count as usize).min(6);
    p.stage_types[..cnt].contains(&stage)
}

unsafe fn is_active_color_rt_locked(sc: &OvkSubmitCtx, t: *const OunceTexture) -> bool {
    if !sc.rp_active || t.is_null() {
        return false;
    }
    sc.cur_rt_colors.iter().take(sc.cur_num_colors).any(|&rt| core::ptr::eq(rt, t))
}

unsafe fn is_active_depth_rt_locked(sc: &OvkSubmitCtx, t: *const OunceTexture) -> bool {
    sc.rp_active && !t.is_null() && core::ptr::eq(sc.cur_rt_depth, t)
}

unsafe fn is_active_rt_locked(sc: &OvkSubmitCtx, t: *const OunceTexture) -> bool {
    is_active_color_rt_locked(sc, t) || is_active_depth_rt_locked(sc, t)
}

unsafe fn is_depth_sampled_by_shaders(
    st: &OvkReplayState,
    shaders: &[Option<*const CachedShader>],
    depth_target: *const OunceTexture,
) -> bool {
    if depth_target.is_null() {
        return false;
    }
    for cs_opt in shaders.iter().flatten() {
        let cs = &**cs_opt;
        let Some(ns) = map_nvn_stage_slot(cs.stage as i32) else {
            continue;
        };
        for (bidx, b) in cs.bindings.iter().take(MAX_SHADER_BINDINGS).enumerate() {
            let is_tb = cs.binding_is_texel_buf.get(bidx).copied().unwrap_or(false);
            if is_tb || !matches!(b.kind, 2 | 4) || b.nvn_slot < 0 {
                continue;
            }
            let stex = bound_texture(st, ns, b, false, None, None);
            if !stex.is_null() && core::ptr::eq(stex, depth_target) {
                return true;
            }
        }
    }
    false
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

pub(crate) unsafe fn ensure_rp_active_locked(sc: &mut OvkSubmitCtx, st: &OvkReplayState, depth_sampled: bool) -> bool {
    if sc.rp_active {
        if depth_sampled && sc.cur_depth_layout != VK_IMAGE_LAYOUT_GENERAL {
            end_rp_locked(sc);
        } else {
            return true;
        }
    }
    if sc.cmd.is_null() {
        return false;
    }

    let gs_active = find_prog_stage(st.prog_gs, 2).is_some();
    crate::ovk_vk::cmd_capture::watch_probe(sc, ovk_find_texture(st.depth as usize as *const c_void));

    let mut n_cols = 0usize;
    let mut cols: [*mut OunceTexture; OVK_MAX_COLOR_TARGETS] = [null_mut(); OVK_MAX_COLOR_TARGETS];
    let mut col_fmts = [0u32; OVK_MAX_COLOR_TARGETS];
    let mut col_views = [VK_NULL_HANDLE; OVK_MAX_COLOR_TARGETS];
    let mut min_w = u32::MAX;
    let mut min_h = u32::MAX;
    // The mip level and the number of layers that each target binds (see `kanso_vk::target_layers`).
    let mut col_mips = [0u32; OVK_MAX_COLOR_TARGETS];
    let mut col_layer_counts = [1u32; OVK_MAX_COLOR_TARGETS];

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
        cols[n_cols] = ct;
        col_fmts[n_cols] = ctex.vk_format;

        let mip = st.color_mips[c] as u32;
        let layer = single_layer(st.color_layers[c]);
        col_mips[n_cols] = mip;
        if c == 0 && ctex.target == 2 && ctex.depth > 1 && mip == 0 && layer == 0 && gs_active {
            let (vt, layers) = select_3d_rt_view_type(gs_active, ctex.depth as u32);
            if vt == ViewType3D::D2Array && layers > 1 {
                col_views[n_cols] = get_or_create_3d_layered_rt_view_locked(ct, 0);
                col_layer_counts[n_cols] = layers;
            } else {
                col_views[n_cols] = get_or_create_rt_view_locked(ct, mip, layer);
            }
        } else {
            col_views[n_cols] = get_or_create_rt_view_locked(ct, mip, layer);
            col_layer_counts[n_cols] = bound_layers(st.color_layers[c], tex_layer_count(ctex)).count;
        }

        let tw = ((ctex.width.max(1) as u32) >> mip).max(1);
        let th = ((ctex.height.max(1) as u32) >> mip).max(1);
        if tw < min_w {
            min_w = tw;
        }
        if th < min_h {
            min_h = th;
        }
        n_cols += 1;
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

    if n_cols == 0 && dt.is_null() {
        return false;
    }
    if min_w == u32::MAX || min_w == 0 {
        min_w = 1280;
    }
    if min_h == u32::MAX || min_h == 0 {
        min_h = 720;
    }

    // A pass whose targets all have more than one layer draws to all these layers: each target then gets
    // the view of all its layers. When one such view cannot be made, the pass binds one layer of each target.
    let mut rt_layers = pass_layers(col_layer_counts.iter().take(n_cols).copied().chain(depth_layer_count));
    if rt_layers > 1 {
        let mut all_views = col_views;
        let mut all_depth = depth_view;
        let mut ok = true;
        for (i, &col) in cols.iter().take(n_cols).enumerate() {
            if (*col).target != 2 {
                all_views[i] = get_or_create_layered_rt_view_locked(col, col_mips[i]);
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
        note_layered_pass_locked(st, ok, rt_layers, n_cols, min_w, min_h, gs_active);
    } else {
        // A pass that binds one layer of a texture with more layers (one face of a cube map through a view).
        let depth_tex_layers = if dt.is_null() { 1 } else { tex_layer_count(&*dt) };
        let colour_tex_layers = cols.iter().take(n_cols).map(|&c| tex_layer_count(&*c)).max().unwrap_or(1);
        if depth_tex_layers > 1 || colour_tex_layers > 1 {
            note_one_layer_pass_locked(st, depth_tex_layers, colour_tex_layers, min_w, min_h, gs_active);
        }
    }

    for &col in cols.iter().take(n_cols) {
        cmd_transition_tex(sc.cmd, col, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        (*col).content_dirty = false;
        crate::ovk_vk::cmd_capture::watch_write(col, "a pass, as a colour target,");
    }
    let dlay = if !dt.is_null() {
        let target_dlay =
            if depth_sampled { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL };
        cmd_transition_tex(sc.cmd, dt, target_dlay);
        (*dt).content_dirty = false;
        let first_layer = if rt_layers > 1 { 0 } else { single_layer(st.depth_layer) };
        crate::ovk_vk::cmd_capture::watch_pass(sc, dt, first_layer, rt_layers, min_w, min_h, gs_active);
        target_dlay
    } else {
        VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL
    };

    let mut rp_key = OvkRpKey {
        color_fmts: col_fmts,
        color_load: [VK_ATTACHMENT_LOAD_OP_LOAD; OVK_MAX_COLOR_TARGETS],
        color_layers: [1; OVK_MAX_COLOR_TARGETS],
        num_colors: n_cols as u32,
        depth_fmt,
        has_depth,
        has_stencil,
        depth_load: VK_ATTACHMENT_LOAD_OP_LOAD,
        stencil_load: VK_ATTACHMENT_LOAD_OP_LOAD,
        depth_layout: dlay,
    };
    rp_key.color_layers[0] = rt_layers;
    let rp = get_or_create_render_pass_locked(&rp_key);
    if rp == VK_NULL_HANDLE {
        return false;
    }

    let mut fb_views = [VK_NULL_HANDLE; OVK_MAX_COLOR_TARGETS + 1];
    let mut num_fb_views = 0u32;
    for &cv in col_views.iter().take(n_cols) {
        fb_views[num_fb_views as usize] = cv;
        num_fb_views += 1;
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
        clearValueCount: 0,
        pClearValues: null::<VkClearValue>(),
    };
    vkCmdBeginRenderPass(sc.cmd, &rpbi, VK_SUBPASS_CONTENTS_INLINE);

    sc.rp_active = true;
    sc.cur_rp = rp;
    sc.cur_fb = fb;
    sc.cur_rt_w = min_w;
    sc.cur_rt_h = min_h;
    sc.cur_rt_layers = rt_layers;
    sc.cur_num_colors = n_cols;
    sc.cur_rt_colors = cols;
    sc.cur_rt_depth = dt;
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
/// Read-only storage buffer binds routed to the pool buffer because `gpu_written_ssbos` revalidated as live.
pub(crate) static RO_SSBO_GPU_HIT: AtomicU32 = AtomicU32::new(0);
/// Read-only storage buffer binds whose overlapping `gpu_written_ssbos` chunks were evicted because CPU bytes changed.
pub(crate) static RO_SSBO_CPU_EVICT: AtomicU32 = AtomicU32::new(0);

/// The pool buffer and offset to draw the vertices at `addr` from when a shader of this batch writes them (see
/// `shader_writes`). The parts of the range that no shader writes are copied from the game's memory into the pool's
/// buffer first. `None`: the draw copies the vertices from the game's memory.
unsafe fn shader_written_vertex_buffer(sc: &OvkSubmitCtx, addr: u64, size: u64) -> Option<(VkBuffer, u64)> {
    if sc.shader_writes.is_empty() {
        return None;
    }
    let (pool, poff, pavail) = find_pool_range_for_gpu(addr)?;
    if (*pool).vk_buf == VK_NULL_HANDLE || (*pool).mapped.is_null() {
        return None;
    }
    let len = if size == 0 { pavail as u64 } else { size.min(pavail as u64) };
    let gaps = shader_writes::pool_gaps(&sc.shader_writes, addr, len)?;
    if !(*pool).cpu.is_null() {
        for (ga, gl) in gaps {
            let at = poff + (ga - addr) as usize;
            core::ptr::copy_nonoverlapping((*pool).cpu.add(at), ((*pool).mapped as *mut u8).add(at), gl as usize);
        }
    }
    Some(((*pool).vk_buf, poff as u64))
}

unsafe fn sync_pool_textures_for_draw_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    shaders: &[Option<*const CachedShader>],
    depth_target: *const OunceTexture,
) {
    for cs_opt in shaders.iter().flatten() {
        let cs = &**cs_opt;
        let Some(ns) = map_nvn_stage_slot(cs.stage as i32) else {
            continue;
        };
        for (bidx, b) in cs.bindings.iter().take(MAX_SHADER_BINDINGS).enumerate() {
            let is_tb = cs.binding_is_texel_buf.get(bidx).copied().unwrap_or(false);
            if is_tb || !matches!(b.kind, 2 | 4 | 5) || b.nvn_slot < 0 {
                continue;
            }
            let stex = bound_texture(st, ns, b, b.kind == 5, None, None);
            if stex.is_null()
                || is_active_color_rt_locked(sc, stex)
                || (!depth_target.is_null() && core::ptr::eq(stex, depth_target))
            {
                continue;
            }
            crate::ovk_vk::cpu_linear::mark_if_cpu_changed_locked(stex, crate::ovk_vk::present::present_count());
            if let Some(target_lay) =
                tex_sync_target_layout((*stex).content_dirty, (*stex).vk_created, (*stex).vk_layout, b.kind)
            {
                end_rp_locked(sc);
                upload_from_pool_locked(sc, stex);
                if ensure_texture_locked(stex) && (*stex).vk_layout != target_lay {
                    cmd_transition_tex(sc.cmd, stex, target_lay);
                }
            }
        }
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

#[allow(clippy::too_many_arguments)]
unsafe fn bind_shader_descriptor_set_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    prog: *const OunceProgram,
    prog_idx: usize,
    cs: *const CachedShader,
    pipe_layout: VkPipelineLayout,
    set_idx: u32,
    bind_point: u32,
) -> (u32, u32) {
    if cs.is_null() || pipe_layout == VK_NULL_HANDLE {
        return (0, 0);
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
    ) = {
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
        )
    };
    if cs_ref.bindings.is_empty() || cs_ref.dsl == VK_NULL_HANDLE || cs_ref.dsl == empty_dsl {
        return (0, 0);
    }

    let dsai = VkDescriptorSetAllocateInfo {
        sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        pNext: null(),
        descriptorPool: desc_pool,
        descriptorSetCount: 1,
        pSetLayouts: &cs_ref.dsl,
    };
    let mut dset: VkDescriptorSet = VK_NULL_HANDLE;
    if vkAllocateDescriptorSets(dev, &dsai, &mut dset) != VK_SUCCESS {
        flush_work_cmd_locked(sc, true);
        let desc_pool2 = OVK_VK.lock().slots[sc.slot].desc_pool;
        let dsai2 = VkDescriptorSetAllocateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            pNext: null(),
            descriptorPool: desc_pool2,
            descriptorSetCount: 1,
            pSetLayouts: &cs_ref.dsl,
        };
        if vkAllocateDescriptorSets(dev, &dsai2, &mut dset) != VK_SUCCESS {
            return (0, 0);
        }
    }

    let _cap = cs_ref.bindings.len().min(MAX_SHADER_BINDINGS);
    let mut writes = [VkWriteDescriptorSet::default(); MAX_SHADER_BINDINGS];
    let mut binfos = [VkDescriptorBufferInfo::default(); MAX_SHADER_BINDINGS];
    let mut iinfos = [VkDescriptorImageInfo::default(); MAX_SHADER_BINDINGS];
    let mut bvinfos: [VkBufferView; MAX_SHADER_BINDINGS] = [VK_NULL_HANDLE; MAX_SHADER_BINDINGS];
    let mut n_writes = 0usize;
    let mut dummy_buf_hits = 0u32;
    let mut dummy_tex_hits = 0u32;

    let Some(ns) = map_nvn_stage_slot(cs_ref.stage as i32) else {
        return (0, 0);
    };
    let up_buf = upload_buf_handle();

    for (bidx, b) in cs_ref.bindings.iter().take(MAX_SHADER_BINDINGS).enumerate() {
        let is_tb = cs_ref.binding_is_texel_buf.get(bidx).copied().unwrap_or(false);
        let is_tb_stor = cs_ref.binding_texel_storage.get(bidx).copied().unwrap_or(false);
        writes[n_writes].sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET;
        writes[n_writes].dstSet = dset;
        writes[n_writes].dstBinding = b.binding;
        writes[n_writes].descriptorCount = 1;

        if b.kind == 0 || b.kind == 1 {
            writes[n_writes].descriptorType =
                if b.kind == 1 { VK_DESCRIPTOR_TYPE_STORAGE_BUFFER } else { VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER };
            binfos[n_writes] = VkDescriptorBufferInfo { buffer: dummy_buf, offset: 0, range: 65536 };

            if b.kind == 0 && b.nvn_slot == 1 && !prog.is_null() && !(*prog).c1_data[prog_idx].is_empty() {
                let c1 = &(*prog).c1_data[prog_idx];
                let declared = b.size_bytes as usize;
                let reserve = crate::ovk_vk::uniform_space::reserve(c1.len(), declared);
                if let Some(off) =
                    crate::ovk_vk::upload_stats::with_source(crate::ovk_vk::upload_stats::Source::Const, 0, 0, || {
                        alloc_upload_sc_locked(Some(sc), c1.len(), reserve, c1.as_ptr())
                    })
                {
                    binfos[n_writes].buffer = up_buf;
                    binfos[n_writes].offset = off as u64;
                    binfos[n_writes].range =
                        crate::ovk_vk::uniform_space::range(c1.len(), declared, off, OVK_UPLOAD_CAP);
                }
            } else if b.kind == 0 && b.nvn_slot < 0 && b.binding == 0 && support_buf != VK_NULL_HANDLE {
                binfos[n_writes].buffer = support_buf;
                binfos[n_writes].offset = 0;
                binfos[n_writes].range = crate::ovk_vk::core::OVK_SUPPORT_BUF_SIZE as u64;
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
                    if b.kind == 1 {
                        if let Some((pool, poff, pavail)) = find_pool_range_for_gpu(addr) {
                            if (*pool).vk_buf != VK_NULL_HANDLE
                                && !(*pool).mapped.is_null()
                                && (poff as u64 % min_ssbo_align) == 0
                            {
                                let range_bytes = usz.min(pavail);
                                if range_bytes > 0 {
                                    if b.writable != 0 {
                                        let exact_live = {
                                            let vk = OVK_VK.lock();
                                            vk.gpu_written_ssbos
                                                .iter()
                                                .any(|r| r.is_exact_all_live(addr, range_bytes as u64))
                                        };
                                        if !exact_live {
                                            if !(*pool).cpu.is_null() {
                                                match shader_writes::pool_gaps(
                                                    &sc.shader_writes,
                                                    addr,
                                                    range_bytes as u64,
                                                ) {
                                                    None => {
                                                        core::ptr::copy_nonoverlapping(
                                                            (*pool).cpu.add(poff),
                                                            ((*pool).mapped as *mut u8).add(poff),
                                                            range_bytes,
                                                        );
                                                    }
                                                    Some(gaps) => {
                                                        for (ga, gl) in gaps {
                                                            let at = poff + (ga - addr) as usize;
                                                            core::ptr::copy_nonoverlapping(
                                                                (*pool).cpu.add(at),
                                                                ((*pool).mapped as *mut u8).add(at),
                                                                gl as usize,
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                            let new_range = if !(*pool).cpu.is_null() {
                                                shader_writes::GpuWrittenRange::from_cpu_slice(
                                                    addr,
                                                    core::slice::from_raw_parts((*pool).cpu.add(poff), range_bytes),
                                                )
                                            } else {
                                                shader_writes::GpuWrittenRange::without_cpu(addr, range_bytes as u64)
                                            };
                                            let mut vk = OVK_VK.lock();
                                            shader_writes::record_gpu_written(&mut vk.gpu_written_ssbos, new_range);
                                            GPU_WRITTEN_SSBOS_LEN
                                                .store(vk.gpu_written_ssbos.len() as u32, Ordering::Relaxed);
                                        }
                                        if !shader_writes::record(&mut sc.shader_writes, addr, range_bytes as u64)
                                            && !SHADER_WRITES_FULL.swap(true, Ordering::Relaxed)
                                        {
                                            log_rust_locked(format_args!(
                                                "[ouncevk] more than {} shader-written ranges in one batch: a draw can read vertices from before the write",
                                                shader_writes::SHADER_WRITES_CAP
                                            ));
                                        }
                                        binfos[n_writes].buffer = (*pool).vk_buf;
                                        binfos[n_writes].offset = poff as u64;
                                        binfos[n_writes].range = range_bytes as u64;
                                        bound_persistent_ssbo = true;
                                    } else if let Some(gaps) =
                                        shader_writes::pool_gaps(&sc.shader_writes, addr, range_bytes as u64)
                                    {
                                        if !(*pool).cpu.is_null() {
                                            for (ga, gl) in gaps {
                                                let at = poff + (ga - addr) as usize;
                                                core::ptr::copy_nonoverlapping(
                                                    (*pool).cpu.add(at),
                                                    ((*pool).mapped as *mut u8).add(at),
                                                    gl as usize,
                                                );
                                            }
                                        }
                                        binfos[n_writes].buffer = (*pool).vk_buf;
                                        binfos[n_writes].offset = poff as u64;
                                        binfos[n_writes].range = range_bytes as u64;
                                        bound_persistent_ssbo = true;
                                    } else {
                                        let still_live = {
                                            let mut vk = OVK_VK.lock();
                                            if vk
                                                .gpu_written_ssbos
                                                .iter()
                                                .any(|r| r.overlaps_live(addr, range_bytes as u64))
                                            {
                                                let live = shader_writes::revalidate_gpu_written(
                                                    &mut vk.gpu_written_ssbos,
                                                    addr,
                                                    range_bytes as u64,
                                                    (*pool).gpu_base,
                                                    (*pool).cpu,
                                                    (*pool).size,
                                                );
                                                GPU_WRITTEN_SSBOS_LEN
                                                    .store(vk.gpu_written_ssbos.len() as u32, Ordering::Relaxed);
                                                if !live {
                                                    RO_SSBO_CPU_EVICT.fetch_add(1, Ordering::Relaxed);
                                                }
                                                live
                                            } else {
                                                false
                                            }
                                        };
                                        if still_live {
                                            RO_SSBO_GPU_HIT.fetch_add(1, Ordering::Relaxed);
                                            binfos[n_writes].buffer = (*pool).vk_buf;
                                            binfos[n_writes].offset = poff as u64;
                                            binfos[n_writes].range = range_bytes as u64;
                                            bound_persistent_ssbo = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !bound_persistent_ssbo {
                        let min_sz = (b.size_bytes as usize).max(256);
                        // A uniform buffer takes its data and the zeros behind it (uniform_space); a storage buffer
                        // keeps its whole declared size, since a shader can write it.
                        let (site, reserve, cache_align) = if b.kind == 1 {
                            (crate::ovk_vk::upload_stats::Source::Ssbo, min_sz, min_sz)
                        } else {
                            (
                                crate::ovk_vk::upload_stats::Source::Ubo,
                                crate::ovk_vk::uniform_space::reserve(usz, b.size_bytes as usize),
                                256,
                            )
                        };
                        if let Some(off) = upload_slice_cached_locked(Some(sc), addr, usz, reserve, cache_align, site) {
                            binfos[n_writes].buffer = up_buf;
                            binfos[n_writes].offset = off as u64;
                            binfos[n_writes].range = if b.kind == 1 {
                                align_u32(usz.max(min_sz) as u32, 256) as u64
                            } else {
                                crate::ovk_vk::uniform_space::range(usz, b.size_bytes as usize, off, OVK_UPLOAD_CAP)
                            };
                            let mut avail = 0usize;
                            let guest = ovk_cpu_ptr_range(addr, &mut avail);
                            crate::ovk_vk::cmd_capture::watch_input(
                                sc,
                                if b.kind == 1 { "ssbo" } else { "ubo" },
                                cs_ref.stage as u8,
                                b.nvn_slot as u8,
                                addr,
                                usz.min(avail),
                                guest,
                                upload_ptr_base().add(off),
                            );
                        }
                    }
                }
            }
            if binfos[n_writes].buffer == dummy_buf {
                dummy_buf_hits += 1;
            }
            writes[n_writes].pBufferInfo = &binfos[n_writes];
            n_writes += 1;
        } else if is_tb && matches!(b.kind, 2 | 4 | 5) {
            writes[n_writes].descriptorType = if is_tb_stor || b.kind == 5 {
                VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER
            } else {
                VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER
            };
            let mut bv = dummy_texel_view;
            if b.nvn_slot >= 0 {
                let stex = bound_texture(st, ns, b, b.kind == 5 || is_tb_stor, None, None);
                let mut why = "no texture is bound to the slot";
                if !stex.is_null() {
                    let was_dirty = (*stex).content_dirty;
                    match crate::ovk_vk::tex::texel_buffer_view_locked(stex) {
                        Ok(real_bv) if real_bv != VK_NULL_HANDLE => {
                            bv = real_bv;
                            TEXEL_BUF_DRAWS.fetch_add(1, Ordering::Relaxed);
                            crate::ovk_vk::cmd_capture::watch_input_texel(
                                sc,
                                cs_ref.stage as u8,
                                b.nvn_slot as u8,
                                stex,
                            );
                            why = if was_dirty {
                                "its own view, content copied from the pool now"
                            } else {
                                "its own view, content not copied (not marked as changed)"
                            };
                        }
                        Ok(_) => why = "the view is null",
                        Err(reason) => why = reason,
                    }
                }
                // In a batch that is captured, each texture buffer of each draw gets a trace line.
                if crate::ovk_vk::cmd_capture::pass_dump_active() {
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
            bvinfos[n_writes] = bv;
            writes[n_writes].pTexelBufferView = &bvinfos[n_writes];
            n_writes += 1;
        } else if b.kind == 5 {
            writes[n_writes].descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_IMAGE;
            let mut chosen_view = dummy_storage_view;
            if b.nvn_slot >= 0 {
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
            }
            iinfos[n_writes] = VkDescriptorImageInfo {
                sampler: VK_NULL_HANDLE,
                imageView: chosen_view,
                imageLayout: VK_IMAGE_LAYOUT_GENERAL,
            };
            writes[n_writes].pImageInfo = &iinfos[n_writes];
            n_writes += 1;
        } else if b.kind == 4 || b.kind == 2 || b.kind == 3 {
            writes[n_writes].descriptorType = match desc_type_for_kind(b.kind) {
                x if x == VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE => VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
                x if x == VK_DESCRIPTOR_TYPE_SAMPLER => VK_DESCRIPTOR_TYPE_SAMPLER,
                _ => VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
            };
            iinfos[n_writes] = VkDescriptorImageInfo {
                sampler: dummy_sampler,
                imageView: dummy_view,
                imageLayout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            };
            if b.nvn_slot >= 0 {
                let ts = b.nvn_slot as usize;
                let mut slot_idx: Option<usize> = None;
                let mut stex = null_mut();
                let mut smp = dummy_sampler;
                if b.kind != 3 {
                    // Why the binding keeps the stand-in view, for the trace below.
                    let mut why = "no texture is bound to the slot";
                    if tex_slot_is_bound(st, ns, b) {
                        stex = bound_texture(st, ns, b, false, Some(&mut slot_idx), Some(&mut smp));
                        why = "the handle of the slot gives no texture";
                    }
                    if !stex.is_null() {
                        why = if is_active_color_rt_locked(sc, stex) {
                            "the texture is a colour target of this pass"
                        } else if !matches!(
                            (*stex).vk_layout,
                            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL | VK_IMAGE_LAYOUT_GENERAL
                        ) {
                            "the layout of the image is not one for sampling"
                        } else {
                            "the texture has no view"
                        };
                    }
                    if !stex.is_null()
                        && !is_active_color_rt_locked(sc, stex)
                        && matches!(
                            (*stex).vk_layout,
                            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL | VK_IMAGE_LAYOUT_GENERAL
                        )
                    {
                        let (sv, _) = if let Some(idx) = slot_idx {
                            get_slot_view_locked(idx)
                        } else {
                            ((*stex).vk_sample_view, (*stex).vk_storage_ok)
                        };
                        if sv != VK_NULL_HANDLE {
                            why = "";
                            iinfos[n_writes].imageView = sv;
                            if (*stex).vk_layout == VK_IMAGE_LAYOUT_GENERAL {
                                iinfos[n_writes].imageLayout = VK_IMAGE_LAYOUT_GENERAL;
                            }
                            if is_active_depth_rt_locked(sc, stex) {
                                RO_DEPTH_SAMPLE_DRAWS.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    if crate::ovk_vk::hang_batch::enabled() {
                        crate::ovk_vk::hang_batch::note_detail(format_args!(
                            "stage {} binding {} slot {} samples {} ({}): {}",
                            cs_ref.stage,
                            b.binding,
                            b.nvn_slot,
                            crate::ovk_vk::hang_batch::texture_text(stex),
                            if why.is_empty() { "its own view" } else { why },
                            if iinfos[n_writes].imageView == dummy_view { "stand-in view" } else { "real view" }
                        ));
                    }
                    // In a batch that is captured, each sampled binding of each draw gets a trace line.
                    if crate::ovk_vk::cmd_capture::pass_dump_active() {
                        let (key, layout, created) = if stex.is_null() {
                            (0, 0, false)
                        } else {
                            ((*stex).key_obj, (*stex).vk_layout, (*stex).vk_created)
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
                }
                if b.kind == 3 {
                    // A binding that is a sampler alone: the slot of the record is the sampler's slot.
                    if ts < OVK_MAX_SEP_SAMP && st.sep_samp_bound[ns][ts] {
                        smp = resolve_sep_samp_handle(st.sep_samp_handle[ns][ts]);
                    } else if ts < OVK_MAX_TEX_BINDS && st.tex_bound[ns][ts] {
                        let _ = resolve_tex_handle(st.tex_handle[ns][ts], None, Some(&mut smp));
                    }
                } else if let Some(i) = b.sep_sampler_index() {
                    // The record names a separate sampler; without one, `smp` is the sampler that is bound
                    // together with the texture, or the default one.
                    if st.sep_samp_bound[ns][i] {
                        smp = resolve_sep_samp_handle(st.sep_samp_handle[ns][i]);
                    }
                }
                if b.kind != 2 {
                    if smp != VK_NULL_HANDLE {
                        iinfos[n_writes].sampler = smp;
                    }
                }
            }
            if b.kind != 3 && iinfos[n_writes].imageView == dummy_view {
                dummy_tex_hits += 1;
            }
            writes[n_writes].pImageInfo = &iinfos[n_writes];
            n_writes += 1;
        }
    }

    if n_writes > 0 {
        set_ovk_abort_ctx_fmt(format_args!("vkUpdateDescriptorSets n={} bp={} set={}", n_writes, bind_point, set_idx));
        vkUpdateDescriptorSets(dev, n_writes as u32, writes.as_ptr(), 0, null());
        clear_ovk_abort_ctx();
        vkCmdBindDescriptorSets(sc.cmd, bind_point, pipe_layout, set_idx, 1, &dset, 0, null());
    }
    (dummy_buf_hits, dummy_tex_hits)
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
    let rows = console_rows(device_origin(), bound_targets_have_window(sc));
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

#[allow(clippy::too_many_arguments)]
unsafe fn bind_and_draw_one_locked(
    sc: &mut OvkSubmitCtx,
    st: &OvkReplayState,
    prog_vs: *const OunceProgram,
    vs_idx: usize,
    vs: *const CachedShader,
    prog_fs: *const OunceProgram,
    fs_idx: usize,
    fs: *const CachedShader,
    prog_gs: *const OunceProgram,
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
) -> bool {
    if !sc.rp_active || sc.cmd.is_null() {
        return false;
    }

    vkCmdBindPipeline(sc.cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, pipe);

    let (origin_mode, flip_y) = (device_origin(), OVK_VK.lock().cfg.pack.flip_y);
    let rows = target_console_rows(sc);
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
    let vp = VkViewport {
        x: k_vp.x,
        y: k_vp.y,
        width: k_vp.width,
        height: k_vp.height,
        minDepth: k_vp.min_depth,
        maxDepth: k_vp.max_depth,
    };
    vkCmdSetViewport(sc.cmd, 0, 1, &vp);
    let rect = current_scissor_rect(st, sc.cur_rt_w, sc.cur_rt_h, rows);
    vkCmdSetScissor(sc.cmd, 0, 1, &rect);
    vkCmdSetBlendConstants(sc.cmd, st.blend_color.as_ptr());
    vkCmdSetStencilCompareMask(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_val_mask[0]);
    vkCmdSetStencilCompareMask(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_val_mask[1]);
    vkCmdSetStencilWriteMask(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_write_mask[0]);
    vkCmdSetStencilWriteMask(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_write_mask[1]);
    vkCmdSetStencilReference(sc.cmd, VK_STENCIL_FACE_FRONT_BIT, st.stencil_ref[0] as u32);
    vkCmdSetStencilReference(sc.cmd, VK_STENCIL_FACE_BACK_BIT, st.stencil_ref[1] as u32);

    let (db0, dt0) =
        bind_shader_descriptor_set_locked(sc, st, prog_vs, vs_idx, vs, pipe_layout, 0, VK_PIPELINE_BIND_POINT_GRAPHICS);
    let (db1, dt1) =
        bind_shader_descriptor_set_locked(sc, st, prog_fs, fs_idx, fs, pipe_layout, 1, VK_PIPELINE_BIND_POINT_GRAPHICS);
    let (db2, dt2) = if !gs.is_null() {
        bind_shader_descriptor_set_locked(sc, st, prog_gs, gs_idx, gs, pipe_layout, 2, VK_PIPELINE_BIND_POINT_GRAPHICS)
    } else {
        (0, 0)
    };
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
    if crate::ovk_vk::diag_frame::is_capturing() {
        let c0_fmt = if !sc.cur_rt_colors[0].is_null() { (*sc.cur_rt_colors[0]).vk_format } else { 0 };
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
            db0 + db1 + db2,
            dt0 + dt1 + dt2,
        );
    }
    if !sc.rp_active {
        return false;
    }

    let mut stream_used_mask = 0u32;
    let n_att = (st.num_attribs as usize).min(OVK_MAX_VTX_ATTRIBS);
    let n_str = (st.num_streams as usize).min(OVK_MAX_VTX_STREAMS);
    for &w in st.attribs.iter().take(n_att) {
        let fmt = ovk_unpack32(w, 0, 8);
        let s = ovk_unpack32(w, 27, 5) as usize;
        if fmt != 0 && s < n_str {
            stream_used_mask |= 1u32 << s;
        }
    }
    let dummy_buf = OVK_VK.lock().dummy_buf;
    let up_buf = upload_buf_handle();
    for s in 0..n_str {
        if (stream_used_mask & (1u32 << s)) == 0 {
            continue;
        }
        let mut vbuf = dummy_buf;
        let mut voff = 0u64;
        if st.vb_addr[s] != 0 {
            if let Some((buf, off)) = shader_written_vertex_buffer(sc, st.vb_addr[s], st.vb_size[s]) {
                vkCmdBindVertexBuffers(sc.cmd, s as u32, 1, &buf, &off);
                continue;
            }
            {
                let (a, n) = (st.vb_addr[s], st.vb_size[s].max(1));
                let vk = OVK_VK.lock();
                if vk.gpu_written_ssbos.iter().any(|r| r.overlaps_live(a, n)) {
                    VTX_OLD_GPU_DATA.fetch_add(1, Ordering::Relaxed);
                }
            }
            let uoff = upload_slice_cached_locked(
                Some(sc),
                st.vb_addr[s],
                st.vb_size[s] as usize,
                256,
                256,
                crate::ovk_vk::upload_stats::Source::Vertex,
            );
            if !sc.rp_active {
                return false;
            }
            if let Some(off) = uoff {
                vbuf = up_buf;
                voff = off as u64;
                let mut avail = 0usize;
                let guest = ovk_cpu_ptr_range(st.vb_addr[s], &mut avail);
                let len = match st.vb_size[s] as usize {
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
        vkCmdBindVertexBuffers(sc.cmd, s as u32, 1, &vbuf, &voff);
    }
    if !sc.rp_active {
        return false;
    }

    if mode == 7 {
        let quads = (count as u32) / 4;
        let out_cnt = quads * 6;
        if quads == 0 {
            return true;
        }
        let expanded = if !is_indexed {
            expand_quad_indices_non_indexed(first_or_idxtype as u32, count as u32)
        } else {
            let mut avail = 0usize;
            let src = ovk_cpu_ptr_range(index_addr, &mut avail);
            let elem_sz = match first_or_idxtype {
                0 => 1usize,
                2 => 4usize,
                _ => 2usize,
            };
            if src.is_null() || avail < (count as usize) * elem_sz {
                return false;
            }
            match elem_sz {
                1 => {
                    let sl = core::slice::from_raw_parts(src, count as usize);
                    expand_quad_indices_u8(sl, count as usize)
                }
                2 => {
                    let mut tmp = vec![0u16; count as usize];
                    core::ptr::copy_nonoverlapping(src, tmp.as_mut_ptr() as *mut u8, (count as usize) * 2);
                    expand_quad_indices_u16(&tmp, count as usize)
                }
                _ => {
                    let mut tmp = vec![0u32; count as usize];
                    core::ptr::copy_nonoverlapping(src, tmp.as_mut_ptr() as *mut u8, (count as usize) * 4);
                    expand_quad_indices_u32(&tmp, count as usize)
                }
            }
        };
        let Some(out_off) =
            crate::ovk_vk::upload_stats::with_source(crate::ovk_vk::upload_stats::Source::QuadIndex, 0, 0, || {
                alloc_upload_sc_locked(Some(sc), expanded.len() * 4, 256, expanded.as_ptr() as *const u8)
            })
        else {
            return false;
        };
        if !sc.rp_active {
            return false;
        }
        vkCmdBindIndexBuffer(sc.cmd, up_buf, out_off as u64, VK_INDEX_TYPE_UINT32);
        vkCmdDrawIndexed(sc.cmd, out_cnt, inst_cnt, 0, if is_indexed { base_vertex } else { 0 }, first_inst);
    } else if !is_indexed {
        vkCmdDraw(sc.cmd, count as u32, inst_cnt, first_or_idxtype as u32, first_inst);
    } else {
        let mut avail = 0usize;
        let src = ovk_cpu_ptr_range(index_addr, &mut avail);
        let elem_sz = match first_or_idxtype {
            0 => 1usize,
            2 => 4usize,
            _ => 2usize,
        };
        if src.is_null() || avail < (count as usize) * elem_sz {
            return false;
        }
        if elem_sz == 1 {
            let Some(out_off) =
                crate::ovk_vk::upload_stats::with_source(crate::ovk_vk::upload_stats::Source::ByteIndex, 0, 0, || {
                    alloc_upload_sc_locked(Some(sc), (count as usize) * 2, 256, null())
                })
            else {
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
            vkCmdBindIndexBuffer(sc.cmd, up_buf, out_off as u64, VK_INDEX_TYPE_UINT16);
        } else {
            let Some(out_off) = upload_slice_cached_locked(
                Some(sc),
                index_addr,
                (count as usize) * elem_sz,
                256,
                256,
                crate::ovk_vk::upload_stats::Source::Index,
            ) else {
                return false;
            };
            if !sc.rp_active {
                return false;
            }
            crate::ovk_vk::cmd_capture::watch_input(
                sc,
                "index",
                0,
                0,
                index_addr,
                (count as usize) * elem_sz,
                src,
                upload_ptr_base().add(out_off),
            );
            vkCmdBindIndexBuffer(
                sc.cmd,
                up_buf,
                out_off as u64,
                if elem_sz == 4 { VK_INDEX_TYPE_UINT32 } else { VK_INDEX_TYPE_UINT16 },
            );
        }
        vkCmdDrawIndexed(sc.cmd, count as u32, inst_cnt, 0, base_vertex, first_inst);
    }

    sc.draw_count += 1;
    if crate::ovk_vk::core::gpu_sync_each_draw() {
        flush_work_cmd_locked(sc, false);
    }
    true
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
    if count <= 0 || inst_count <= 0 {
        return;
    }
    let Some((prog_vs, vs_idx, vs)) = find_prog_stage(st.prog_vs, 0) else {
        note_stage_missing(st.prog_vs, STAGE_VERTEX, GapEvent::Dropped);
        return;
    };
    let (prog_fs, fs_idx, fs): (*const OunceProgram, usize, *const CachedShader) = match find_prog_stage(st.prog_fs, 1)
    {
        Some((p, i, s)) => (p as *const OunceProgram, i, s),
        // The program has no fragment stage (a depth-only pass): draw with depth and stencil only.
        None if !prog_declares_stage(st.prog_fs, 1) => {
            crate::log_once!("[ouncevk] first draw without a fragment shader (depth and stencil only)");
            (null(), 0, null())
        }
        // The program has a fragment stage, and its shader is not there.
        None => {
            note_stage_missing(st.prog_fs, STAGE_FRAGMENT, GapEvent::Dropped);
            return;
        }
    };
    let gs_info = find_prog_stage(st.prog_gs, 2);
    if gs_info.is_none() && st.prog_gs != 0 {
        // Usual case: one program bound to all stages; scan it without a second lookup.
        if st.prog_gs == st.prog_vs {
            note_unresolved_in(prog_vs, STAGE_GEOMETRY, GapEvent::Degraded);
        } else {
            note_stage_missing(st.prog_gs, STAGE_GEOMETRY, GapEvent::Degraded);
        }
    }
    let (prog_gs, gs_idx, gs) = match gs_info {
        Some((p, i, s)) => (p as *const OunceProgram, i, s),
        None => (null(), 0, null()),
    };
    if crate::ovk_vk::cmd_capture::watch_skip_draw(sc, !fs.is_null()) {
        return;
    }

    if current_upload_remaining() < 8 * 1024 * 1024 {
        crate::ovk_vk::upload_stats::STATS.ring_flush();
        flush_work_cmd_locked(sc, false);
    }
    let dt_ptr = ovk_find_texture(st.depth as usize as *const c_void);
    let shaders_arr = [Some(vs), (!fs.is_null()).then_some(fs), gs_info.map(|g| g.2)];
    let depth_sampled = is_depth_sampled_by_shaders(st, &shaders_arr, dt_ptr);
    sync_pool_textures_for_draw_locked(sc, st, &shaders_arr, if depth_sampled { dt_ptr } else { null() });

    let ct0 = if st.num_colors > 0 && st.depth == 0 {
        ovk_find_texture(st.colors[0] as usize as *const c_void)
    } else {
        null_mut()
    };
    if gs.is_null() && !ct0.is_null() {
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
                            vkCmdBeginRenderPass(sc.cmd, &rpbi, VK_SUBPASS_CONTENTS_INLINE);
                            sc.rp_active = true;
                            sc.cur_rp = rp;
                            sc.cur_fb = fb;
                            sc.cur_rt_w = w;
                            sc.cur_rt_h = h;
                            sc.cur_rt_layers = 1;
                            sc.cur_num_colors = 1;
                            sc.cur_rt_colors[0] = ct0;
                            sc.cur_rt_depth = null_mut();
                            let _ = bind_and_draw_one_locked(
                                sc,
                                st,
                                prog_vs,
                                vs_idx,
                                vs,
                                prog_fs,
                                fs_idx,
                                fs,
                                null(),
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
                            );
                            end_rp_locked(sc);
                        }
                        (*ct0).content_dirty = false;
                        crate::ovk_vk::cmd_capture::watch_write(ct0, "a draw that binds its colour target late");
                    }
                }
                return;
            }
        }
    }

    if !ensure_rp_active_locked(sc, st, depth_sampled) {
        note_rp_drop();
        return;
    }
    let rows = target_console_rows(sc);
    let Some((pipe, pipe_layout)) =
        get_or_create_gfx_pipe_locked(vs, fs, gs, sc.cur_rp, st, mode, sc.cur_num_colors, rows)
    else {
        return;
    };
    let _ = bind_and_draw_one_locked(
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
    );
}

pub(crate) unsafe fn dispatch_compute_locked(sc: &mut OvkSubmitCtx, st: &OvkReplayState, gx: u32, gy: u32, gz: u32) {
    let Some((prog_cs, cs_idx, cs)) = find_prog_stage(st.prog_cs, 5) else {
        note_stage_missing(st.prog_cs, STAGE_COMPUTE, GapEvent::Dropped);
        return;
    };
    if gx == 0 || gy == 0 || gz == 0 || sc.cmd.is_null() {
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
        if b.nvn_slot < 0 || !matches!(b.kind, 2 | 4 | 5) {
            continue;
        }
        let is_tb = cs_ref.binding_is_texel_buf.get(bidx).copied().unwrap_or(false);
        let is_tb_stor = cs_ref.binding_texel_storage.get(bidx).copied().unwrap_or(false);
        let t = bound_texture(st, 2, b, b.kind == 5 || is_tb_stor, None, None);
        if t.is_null() {
            continue;
        }
        if is_tb {
            if ensure_texel_buffer_view_locked(t) != VK_NULL_HANDLE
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
            (*t).content_dirty = false;
            crate::ovk_vk::cmd_capture::watch_write(t, "a compute dispatch with an image to write");
        }
    }

    {
        static COMP_LOGS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if COMP_LOGS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4
            || crate::ovk_vk::core::GPU_SYNC.load(core::sync::atomic::Ordering::Relaxed)
        {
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
    }
    let Some((cp, pl)) = get_or_create_compute_pipe_locked(cs) else {
        return;
    };
    vkCmdBindPipeline(sc.cmd, VK_PIPELINE_BIND_POINT_COMPUTE, cp);
    let (cdb, cdt) =
        bind_shader_descriptor_set_locked(sc, st, prog_cs, cs_idx, cs, pl, 0, VK_PIPELINE_BIND_POINT_COMPUTE);
    if crate::ovk_vk::diag_frame::is_capturing() {
        crate::ovk_vk::diag_frame::record_dispatch(cs_ref.hash, gx, gy, gz, cdb, cdt);
    }
    set_ovk_abort_ctx_fmt(format_args!("vkCmdDispatch {}x{}x{}", gx, gy, gz));
    vkCmdDispatch(sc.cmd, gx, gy, gz);
    clear_ovk_abort_ctx();
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_SHADER_WRITE_BIT,
        // A draw of the batch can read what the dispatch wrote as its vertices or indexes (`shader_writes`).
        dstAccessMask: VK_ACCESS_SHADER_READ_BIT
            | VK_ACCESS_SHADER_WRITE_BIT
            | VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT
            | VK_ACCESS_INDEX_READ_BIT,
    };
    vkCmdPipelineBarrier(
        sc.cmd,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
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
    (*dtex).content_dirty = false;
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

    fn sampled_binding(nvn_slot: i32) -> ShaderBindingRecord {
        ShaderBindingRecord { set: 1, binding: 1, kind: 4, writable: 0, nvn_slot, sampler_slot: -1, size_bytes: 0 }
    }

    #[test]
    fn a_binding_finds_its_texture_in_the_table_its_slot_names() {
        let mut st = OvkReplayState::new();
        // The game binds separate texture 3 of the fragment stage (slot 128 + 3 in a binding record).
        st.sep_tex_bound[1][3] = true;
        assert!(tex_slot_is_bound(&st, 1, &sampled_binding(131)));
        // Index 3 of the textures that are bound with a sampler is another slot, and it is empty.
        assert!(!tex_slot_is_bound(&st, 1, &sampled_binding(3)));
        assert!(!tex_slot_is_bound(&st, 0, &sampled_binding(131)));

        st.tex_bound[1][3] = true;
        st.sep_tex_bound[1][3] = false;
        assert!(tex_slot_is_bound(&st, 1, &sampled_binding(3)));
        assert!(!tex_slot_is_bound(&st, 1, &sampled_binding(131)));
        assert!(!tex_slot_is_bound(&st, 1, &sampled_binding(-1)));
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
}
