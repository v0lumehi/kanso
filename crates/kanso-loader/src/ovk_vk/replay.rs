#![allow(dead_code, non_snake_case)]

use core::ffi::c_void;
use core::ptr::null;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

static TOTAL_DRAWS: AtomicU64 = AtomicU64::new(0);
static TOTAL_DISPATCHES: AtomicU64 = AtomicU64::new(0);
static TOTAL_COPIES: AtomicU64 = AtomicU64::new(0);
static TOTAL_CLEARS: AtomicU64 = AtomicU64::new(0);
static NEXT_QUERY_COUNTER: AtomicU64 = AtomicU64::new(1);
static TOTAL_RTS: AtomicU64 = AtomicU64::new(0);
static MAX_RT_COLORS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

static PROF_BATCHES: AtomicU32 = AtomicU32::new(0);
static PROF_SAMPLES: AtomicU32 = AtomicU32::new(0);
static PROF_WAIT: AtomicU64 = AtomicU64::new(0);
static PROF_UBO_UPD: AtomicU64 = AtomicU64::new(0);
static PROF_TEX_SYNC: AtomicU64 = AtomicU64::new(0);
static PROF_PIPE: AtomicU64 = AtomicU64::new(0);
static PROF_DYN_STATE: AtomicU64 = AtomicU64::new(0);
static PROF_DESC_RES: AtomicU64 = AtomicU64::new(0);
static PROF_DESC_UBO: AtomicU64 = AtomicU64::new(0);
static PROF_DESC_SSBO: AtomicU64 = AtomicU64::new(0);
static PROF_DESC_TEX: AtomicU64 = AtomicU64::new(0);
static PROF_DESC_VK: AtomicU64 = AtomicU64::new(0);
static PROF_VTX_DRAW: AtomicU64 = AtomicU64::new(0);
static PROF_SUBMIT: AtomicU64 = AtomicU64::new(0);
static PROF_DSET_L1_SKIP: AtomicU32 = AtomicU32::new(0);
static PROF_DSET_L1_DYN: AtomicU32 = AtomicU32::new(0);
static PROF_DSET_L2_HIT: AtomicU32 = AtomicU32::new(0);
static PROF_DSET_ALLOC: AtomicU32 = AtomicU32::new(0);
static PROF_DSET_FULL_RESETS: AtomicU32 = AtomicU32::new(0);
static PROF_DSET_INVAL_SETS: AtomicU32 = AtomicU32::new(0);

use kanso_nvn::format::nvn_format_info;
use kanso_nvn::layout::tex_level_geom_layer;
use kanso_vk::bitpack::ovk_unpack64;
use kanso_vk::cmd_ir::{
    OvkCmd, OvkReplayState, NVN_COUNTER_TYPE_TIMESTAMP, NVN_COUNTER_TYPE_TIMESTAMP_TOP, NVN_STAGE_BIT_COMPUTE,
    NVN_STAGE_BIT_FRAGMENT, NVN_STAGE_BIT_GEOMETRY, NVN_STAGE_BIT_VERTEX, OVK_MAX_COLOR_TARGETS, OVK_MAX_IMG_BINDS,
    OVK_MAX_SEP_SAMP, OVK_MAX_SEP_TEX, OVK_MAX_SSBOS, OVK_MAX_TEX_BINDS, OVK_MAX_UBOS, OVK_MAX_VTX_STREAMS,
    OVK_STAGE_COUNT,
};
use kanso_vk::origin::{aspect_mask_for_clear, console_rows};
use kanso_vk::target_layers::bound_layers;

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq};
use crate::ovk_nvn::cmdbuf::resolve_recorded_cmds;
use crate::ovk_nvn::{ovk_cpu_ptr_range, ovk_find_texture, OVK_VK};
use crate::ovk_types::{
    BatchLookups, DescSetCache, OunceTexture, OvkSubmitCtx, PendingBufferReadback, PendingCounterReport,
    DESC_CACHE_POOL_CAP,
};
use crate::ovk_vk::core::{
    alloc_upload_sc_locked, apply_pool_ubo_updates_locked, apply_ubo_updates_locked, begin_work_cmd_locked,
    collect_destroyed_desc_handles, current_batch_gen, current_desc_epoch, current_desc_handle_seq,
    current_persistent_buf_epoch, ensure_cap_buffer_locked, ensure_pool_vk_buffer, find_pool_range_for_gpu,
    flush_ubo_shadow_range, flush_ubo_shadows, flush_ubo_upload_acc, flush_work_cmd_locked, init_resources,
    invalidate_buffer_range, invalidate_slice_cache, invalidate_static_buf_range, is_res_ready,
    kick_work_cmd_async_locked, pool_mark_dirty_pages, range_overlaps_gpu_writes, submit_work_cmd_sync_locked,
    submit_work_slot_async_locked, take_gpu_report_stats, take_ubo_shadow_stats, upload_buf_handle, upload_ptr_base,
    work_acquire_slot_unlocked, work_lock, work_unlock, DEVICE_LOST, KICK_DRAW_THRESHOLD, KICK_RP_THRESHOLD,
};
use crate::ovk_vk::draw::{
    collect_live_persistent_for_pool, current_scissor_rect, device_origin, dispatch_compute_indirect_locked,
    dispatch_compute_locked, draw_arrays_or_elements_indirect_locked, draw_arrays_or_elements_locked,
    draw_texture_locked, draw_transform_feedback_locked, end_rp_locked, ensure_rp_active_locked,
    record_pool_shader_write_locked, ro_depth_sample_draws_seen, shader_written_pool_buffer, support_buf_binds_seen,
    sync_pool_cpu_gaps, target_console_rows, texel_buf_draws_seen, GPU_WRITTEN_SSBOS_LEN,
};
use crate::ovk_vk::pipe::{comp_pipe_err_count, gfx_pipe_err_count};
use crate::ovk_vk::progress;
use crate::ovk_vk::shader::max_shader_binds_seen;
use crate::ovk_vk::tex::{
    cmd_copy_tex_to_tex_locked, cmd_transition_tex, cmd_transition_tex_batch, ensure_texture_locked,
    image_aspect_for_tex, nvn_target_to_vk_image_type, tex_layer_count, upload_from_pool_locked, vk_tex_dims,
};
use crate::ovk_vk::toast::toast_record_exec_us;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked, log_rust_nosync};
use crate::shims::diag::{clear_ovk_abort_ctx, set_ovk_abort_ctx};
use crate::vk_ffi::{
    vkCmdBlitImage, vkCmdClearAttachments, vkCmdClearColorImage, vkCmdClearDepthStencilImage, vkCmdCopyBuffer,
    vkCmdCopyBufferToImage, vkCmdCopyImageToBuffer, vkCmdFillBuffer, vkCmdPipelineBarrier, vkResetDescriptorPool,
    VkBufferCopy, VkBufferImageCopy, VkClearAttachment, VkClearColorValue, VkClearDepthStencilValue, VkClearRect,
    VkClearValue, VkExtent3D, VkImageBlit, VkImageSubresourceLayers, VkImageSubresourceRange, VkMemoryBarrier,
    VkOffset3D, VK_ACCESS_HOST_READ_BIT, VK_ACCESS_INDEX_READ_BIT, VK_ACCESS_INDIRECT_COMMAND_READ_BIT,
    VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_SHADER_WRITE_BIT, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
    VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT, VK_FILTER_LINEAR, VK_FILTER_NEAREST, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_ASPECT_DEPTH_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL,
    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TYPE_3D, VK_NULL_HANDLE,
    VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_HOST_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
    VK_STRUCTURE_TYPE_MEMORY_BARRIER,
};

/// `NVN_COPY_FLAGS_LINEAR_FILTER_BIT`: a copy that scales mixes the four nearest source texels.
pub(crate) const NVN_COPY_LINEAR_FILTER: i32 = 1;
/// `NVN_COPY_FLAGS_MIRROR_X_BIT` and `..._MIRROR_Y_BIT`: the source is read backwards along that axis.
pub(crate) const NVN_COPY_MIRROR_X: i32 = 4;
pub(crate) const NVN_COPY_MIRROR_Y: i32 = 8;

/// How a copy between two textures reaches the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyTexToTexMode {
    /// `vkCmdCopyImage` of `extent` texels: both regions have that size.
    Copy,
    /// `vkCmdBlitImage` from `extent` texels to `dst_extent` texels: the NVN copy scales, converts the format or
    /// mirrors.
    Blit { linear: bool, mirror_x: bool, mirror_y: bool },
    /// Nothing to copy: a region starts outside its mip level, or the mip level does not exist.
    Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CopyTexToTexPlan {
    pub src_offset: [i32; 3],
    pub dst_offset: [i32; 3],
    pub src_base_layer: u32,
    pub dst_base_layer: u32,
    pub layer_count: u32,
    /// Texels read from the source, inside its mip level.
    pub extent: [u32; 3],
    /// Texels written to the destination, inside its mip level. Equal to `extent` unless `mode` is a blit.
    pub dst_extent: [u32; 3],
    pub mode: CopyTexToTexMode,
}

/// Vulkan formats with integer texels (`UINT`, `SINT`): a blit cannot mix them with other formats or filter them.
pub(crate) fn vk_format_is_integer(f: u32) -> bool {
    matches!(
        f,
        13 | 14
            | 20
            | 21
            | 27
            | 28
            | 34
            | 35
            | 41
            | 42
            | 48
            | 49
            | 55
            | 56
            | 62
            | 63
            | 68
            | 69
            | 74
            | 75
            | 81
            | 82
            | 88
            | 89
            | 95
            | 96
            | 98
            | 99
            | 101
            | 102
            | 104
            | 105
            | 107
            | 108
            | 110
            | 111
            | 113
            | 114
            | 116
            | 117
            | 119
            | 120
            | 127
    )
}

/// The size of a mip level of an image of `size` texels.
fn mip_size(size: u32, mip: u32) -> u32 {
    size.checked_shr(mip).unwrap_or(0).max(1)
}

/// The texels of a region from `offset` that fit in `size`, at most `want`; 0 when the offset is outside.
fn fit(want: u32, offset: i32, size: u32) -> u32 {
    size.saturating_sub(offset.max(0) as u32).min(want)
}

/// The plan of NVN `CopyTextureToTexture`: the regions in Vulkan terms, each kept inside its mip level, and a blit
/// where the NVN copy scales (regions of different sizes), converts the format or mirrors, as the 2D engine does.
pub(crate) fn plan_copy_tex_to_tex(
    st: &OunceTexture,
    dt: &OunceTexture,
    src_reg: &kanso_vk::nvn_shadow::NvnCopyRegion,
    dst_reg: &kanso_vk::nvn_shadow::NvnCopyRegion,
    src_mip: u32,
    dst_mip: u32,
    flags: i32,
) -> CopyTexToTexPlan {
    let mut plan = plan_copy_regions(st, dt, src_reg, dst_reg);
    let (sw, sh, sd, _, slevels) = vk_tex_dims(st);
    let (dw, dh, dd, _, dlevels) = vk_tex_dims(dt);
    if src_mip >= slevels || dst_mip >= dlevels {
        plan.mode = CopyTexToTexMode::Skip;
        return plan;
    }
    let src_size = [mip_size(sw, src_mip), mip_size(sh, src_mip), mip_size(sd, src_mip)];
    let dst_size = [mip_size(dw, dst_mip), mip_size(dh, dst_mip), mip_size(dd, dst_mip)];
    for a in 0..3 {
        plan.extent[a] = fit(plan.extent[a], plan.src_offset[a], src_size[a]);
        plan.dst_extent[a] = fit(plan.dst_extent[a], plan.dst_offset[a], dst_size[a]);
    }
    if plan.extent.contains(&0) || plan.dst_extent.contains(&0) {
        plan.mode = CopyTexToTexMode::Skip;
        return plan;
    }
    let mirror_x = flags & NVN_COPY_MIRROR_X != 0;
    let mirror_y = flags & NVN_COPY_MIRROR_Y != 0;
    let depth_like = st.is_depth || st.has_stencil || dt.is_depth || dt.has_stencil;
    let converts = st.vk_format != dt.vk_format && !depth_like;
    let wants_blit = plan.extent != plan.dst_extent || mirror_x || mirror_y || converts;
    let src_int = vk_format_is_integer(st.vk_format);
    let can_blit =
        !depth_like && !st.is_compressed && !dt.is_compressed && src_int == vk_format_is_integer(dt.vk_format);
    if wants_blit && can_blit {
        plan.mode =
            CopyTexToTexMode::Blit { linear: flags & NVN_COPY_LINEAR_FILTER != 0 && !src_int, mirror_x, mirror_y };
    } else {
        // A plain copy: only the texels that fit in both regions.
        for a in 0..3 {
            let n = plan.extent[a].min(plan.dst_extent[a]);
            plan.extent[a] = n;
            plan.dst_extent[a] = n;
        }
    }
    plan
}

/// Offsets, layers and the region sizes as NVN gives them, before they are fitted to the mip levels.
fn plan_copy_regions(
    st: &OunceTexture,
    dt: &OunceTexture,
    src_reg: &kanso_vk::nvn_shadow::NvnCopyRegion,
    dst_reg: &kanso_vk::nvn_shadow::NvnCopyRegion,
) -> CopyTexToTexPlan {
    let st_1d = st.target == 0 || st.target == 3;
    let dt_1d = dt.target == 0 || dt.target == 3;
    let st_3d = st.target == 2;
    let dt_3d = dt.target == 2;

    let cw = if src_reg.width > 0 { src_reg.width as u32 } else { st.width.max(1) as u32 };
    let ch = if st_1d || dt_1d {
        1
    } else if src_reg.height > 0 {
        src_reg.height as u32
    } else {
        st.height.max(1) as u32
    };
    let cd = if st_3d && dt_3d {
        if src_reg.depth > 0 {
            src_reg.depth as u32
        } else {
            st.depth.max(1) as u32
        }
    } else {
        1
    };

    let src_base_layer = if st_3d {
        0
    } else if st.target == 3 {
        if src_reg.zoffset > 0 {
            src_reg.zoffset as u32
        } else {
            src_reg.yoffset.max(0) as u32
        }
    } else {
        src_reg.zoffset.max(0) as u32
    };
    let dst_base_layer = if dt_3d {
        0
    } else if dt.target == 3 {
        if dst_reg.zoffset > 0 {
            dst_reg.zoffset as u32
        } else {
            dst_reg.yoffset.max(0) as u32
        }
    } else {
        dst_reg.zoffset.max(0) as u32
    };

    let mut layer_count = if st_3d && dt_3d {
        1
    } else if st.target == 3 {
        if src_reg.height > 0 {
            src_reg.height as u32
        } else {
            tex_layer_count(st)
        }
    } else if matches!(st.target, 4 | 6 | 8 | 9) {
        if src_reg.depth > 0 {
            src_reg.depth as u32
        } else {
            tex_layer_count(st)
        }
    } else {
        1
    };

    if st_3d || dt_3d {
        layer_count = 1;
    } else {
        let src_avail = tex_layer_count(st).saturating_sub(src_base_layer).max(1);
        let dst_avail = tex_layer_count(dt).saturating_sub(dst_base_layer).max(1);
        layer_count = layer_count.min(src_avail).min(dst_avail).max(1);
    }

    // The destination region has its own size: NVN scales when it differs. A region without a size takes the
    // size of the source region.
    let dw = if dst_reg.width > 0 { dst_reg.width as u32 } else { cw };
    let dh = if st_1d || dt_1d {
        1
    } else if dst_reg.height > 0 {
        dst_reg.height as u32
    } else {
        ch
    };
    let dd = if st_3d && dt_3d && dst_reg.depth > 0 { dst_reg.depth as u32 } else { cd };

    CopyTexToTexPlan {
        src_offset: [
            src_reg.xoffset.max(0),
            if st_1d { 0 } else { src_reg.yoffset.max(0) },
            if st_3d { src_reg.zoffset.max(0) } else { 0 },
        ],
        dst_offset: [
            dst_reg.xoffset.max(0),
            if dt_1d { 0 } else { dst_reg.yoffset.max(0) },
            if dt_3d { dst_reg.zoffset.max(0) } else { 0 },
        ],
        src_base_layer,
        dst_base_layer,
        layer_count,
        extent: [cw.max(1), ch.max(1), cd.max(1)],
        dst_extent: [dw.max(1), dh.max(1), dd.max(1)],
        mode: CopyTexToTexMode::Copy,
    }
}

#[inline(never)]
pub(crate) fn new_boxed_replay_state() -> alloc::boxed::Box<OvkReplayState> {
    alloc::boxed::Box::new(OvkReplayState::new())
}

pub fn replay_reset() {
    let mut vk = OVK_VK.lock();
    if let Some(r) = vk.replay.as_mut() {
        r.reset();
    } else {
        vk.replay = Some(new_boxed_replay_state());
    }
    vk.submit_seq = 0;
    vk.last_completed_seq = 0;
    for s in &mut vk.slots {
        s.desc_epoch = 0;
        s.desc_handle_seq = 0;
    }
    crate::ovk_vk::core::reset_last_completed_seq();
}

pub(crate) fn copy_tex_region_layout(
    cw: u32,
    ch: u32,
    slice_count: u32,
    block_w: u32,
    block_h: u32,
    bytes_per_block: usize,
) -> (usize, usize, usize, usize) {
    let blocks_w = cw.div_ceil(block_w.max(1)) as usize;
    let blocks_h = ch.div_ceil(block_h.max(1)) as usize;
    let row_bytes = blocks_w.saturating_mul(bytes_per_block.max(1));
    let total = row_bytes.saturating_mul(blocks_h).saturating_mul(slice_count as usize);
    (blocks_w, blocks_h, row_bytes, total)
}

unsafe fn copy_buf_to_tex_locked(
    sc: &mut OvkSubmitCtx,
    src_addr: u64,
    dst_tex_u64: u64,
    reg: &kanso_vk::nvn_shadow::NvnCopyRegion,
    mip_level: i32,
    row_stride: u32,
    img_stride: u32,
) {
    let dt = ovk_find_texture(dst_tex_u64 as usize as *const c_void);
    crate::trace_locked!(
        kanso_vk::trace_chan::Channel::Texture,
        "copybuf key=0x{:x} known={} src=0x{:x} reg=({},{},{} {}x{}x{}) mip={} row={} img={}",
        dst_tex_u64,
        !dt.is_null(),
        src_addr,
        reg.xoffset,
        reg.yoffset,
        reg.zoffset,
        reg.width,
        reg.height,
        reg.depth,
        mip_level,
        row_stride,
        img_stride
    );
    if dt.is_null() || !ensure_texture_locked(dt) {
        return;
    }
    flush_ubo_shadow_range(src_addr, usize::MAX);
    let mut avail = 0usize;
    let src = ovk_cpu_ptr_range(src_addr, &mut avail);
    if src.is_null() || avail == 0 {
        return;
    }

    let tex = &mut *dt;
    let target = tex.target;
    let is_1d = target == 0 || target == 3;
    let is_3d = target == 2;
    let mip = mip_level.max(0) as u32;
    let (vk_w, vk_h, vk_d, vk_layers, vk_mips) = vk_tex_dims(tex);
    if mip >= vk_mips {
        return;
    }
    let mip_w = (vk_w >> mip).max(1);
    let mip_h = if is_1d { 1 } else { (vk_h >> mip).max(1) };
    let mip_d = if is_3d { (vk_d >> mip).max(1) } else { 1 };
    let raw_w = if reg.width > 0 { reg.width as u32 } else { mip_w };
    let raw_h = if is_1d {
        1
    } else if reg.height > 0 {
        reg.height as u32
    } else {
        mip_h
    };
    let raw_d = if is_3d {
        if reg.depth > 0 {
            reg.depth as u32
        } else {
            1
        }
    } else {
        1
    };
    let fi = nvn_format_info(tex.format);
    let bw = u32::from(fi.block_w).max(1);
    let bh = u32::from(fi.block_h).max(1);
    let bpb = usize::from(fi.bytes_per_block.max(1));
    let is_buf_fold = target == 10 && reg.xoffset == 0 && reg.yoffset == 0 && reg.height <= 1 && raw_w > vk_w;
    let base_layer =
        if is_3d || target == 10 { 0 } else { region_base_layer(target, reg).min(vk_layers.saturating_sub(1)) };
    let layer_count = region_layer_count(target, vk_layers, base_layer, reg, false);

    let (ox, oy, oz, cw, ch, cd, slice_count, blocks_h, row_bytes, total) = if is_buf_fold {
        let copy_h = raw_w.div_ceil(vk_w).min(vk_h);
        if copy_h == 0 {
            return;
        }
        let (_, blocks_h, row_bytes, total) = copy_tex_region_layout(vk_w, copy_h, 1, bw, bh, bpb);
        (0u32, 0u32, 0u32, vk_w, copy_h, 1u32, 1u32, blocks_h, row_bytes, total)
    } else {
        let ox = reg.xoffset.max(0) as u32;
        let oy = if is_1d { 0 } else { reg.yoffset.max(0) as u32 };
        let oz = if is_3d { reg.zoffset.max(0) as u32 } else { 0 };
        if ox >= mip_w || oy >= mip_h || oz >= mip_d {
            return;
        }
        let cw = raw_w.min(mip_w - ox);
        let ch = raw_h.min(mip_h - oy);
        let cd = raw_d.min(mip_d - oz);
        if cw == 0 || ch == 0 || cd == 0 {
            return;
        }
        let scnt = if is_3d { cd } else { layer_count };
        let (_, blocks_h, row_bytes, total) = copy_tex_region_layout(cw, ch, scnt, bw, bh, bpb);
        (ox, oy, oz, cw, ch, cd, scnt, blocks_h, row_bytes, total)
    };
    if total == 0 {
        return;
    }

    let Some(off) = crate::ovk_vk::upload_stats::with_source(crate::ovk_vk::upload_stats::Source::Replay, 0, 0, || {
        alloc_upload_sc_locked(Some(sc), total, 256, null())
    }) else {
        return;
    };
    let up = upload_ptr_base();
    if up.is_null() {
        return;
    }
    if is_buf_fold {
        let elem_bytes = (raw_w as usize).saturating_mul(bpb).min(total);
        let n = avail.min(elem_bytes);
        if n > 0 {
            core::ptr::copy_nonoverlapping(src, up.add(off), n);
        }
        if n < total {
            core::ptr::write_bytes(up.add(off + n), 0, total - n);
        }
    } else {
        let src_row_stride = if row_stride > 0 { row_stride as usize } else { row_bytes };
        let src_img_stride = if img_stride > 0 { img_stride as usize } else { src_row_stride * blocks_h };
        for z in 0..(slice_count as usize) {
            for y in 0..blocks_h {
                let s_off = z * src_img_stride + y * src_row_stride;
                let d_off = off + (z * blocks_h + y) * row_bytes;
                if s_off + row_bytes <= avail {
                    core::ptr::copy_nonoverlapping(src.add(s_off), up.add(d_off), row_bytes);
                } else if s_off < avail {
                    let fit = avail - s_off;
                    core::ptr::copy_nonoverlapping(src.add(s_off), up.add(d_off), fit);
                    core::ptr::write_bytes(up.add(d_off + fit), 0, row_bytes - fit);
                } else {
                    core::ptr::write_bytes(up.add(d_off), 0, row_bytes);
                }
            }
        }
    }

    end_rp_locked(sc);
    cmd_transition_tex(sc.cmd, dt, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
    let bic = VkBufferImageCopy {
        bufferOffset: off as u64,
        bufferRowLength: 0,
        bufferImageHeight: 0,
        imageSubresource: VkImageSubresourceLayers {
            aspectMask: if (*dt).is_depth { VK_IMAGE_ASPECT_DEPTH_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT },
            mipLevel: mip,
            baseArrayLayer: base_layer,
            layerCount: layer_count,
        },
        imageOffset: VkOffset3D { x: ox as i32, y: oy as i32, z: oz as i32 },
        imageExtent: VkExtent3D { width: cw, height: ch, depth: cd },
    };
    set_ovk_abort_ctx("vkCmdCopyBufferToImage(replay)");
    vkCmdCopyBufferToImage(sc.cmd, upload_buf_handle(), (*dt).vk_img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &bic);
    clear_ovk_abort_ctx();
    let dst_lay = if (*dt).vk_storage_ok { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
    cmd_transition_tex(sc.cmd, dt, dst_lay);
    (*dt).set_content_dirty(false);
    crate::ovk_vk::cmd_capture::watch_write(dt, "CopyBufferToTexture");
    let _ = tex_level_geom_layer;
}

unsafe fn copy_tex_to_buf_locked(
    sc: &mut OvkSubmitCtx,
    src_tex_u64: u64,
    dst_addr: u64,
    reg: &kanso_vk::nvn_shadow::NvnCopyRegion,
    mip_level: i32,
    row_stride: u32,
    img_stride: u32,
) {
    let st = ovk_find_texture(src_tex_u64 as usize as *const c_void);
    if st.is_null() || !ensure_texture_locked(st) {
        return;
    }
    flush_ubo_shadow_range(dst_addr, usize::MAX);
    let mut avail = 0usize;
    let dst = ovk_cpu_ptr_range(dst_addr, &mut avail) as *mut u8;
    if dst.is_null() || avail == 0 {
        return;
    }

    let tex = &mut *st;
    let target = tex.target;
    let is_1d = target == 0 || target == 3;
    let is_3d = target == 2;
    let mip = mip_level.max(0) as u32;
    let (vk_w, vk_h, vk_d, vk_layers, vk_mips) = vk_tex_dims(tex);
    if mip >= vk_mips {
        return;
    }
    let mip_w = (vk_w >> mip).max(1);
    let mip_h = if is_1d { 1 } else { (vk_h >> mip).max(1) };
    let mip_d = if is_3d { (vk_d >> mip).max(1) } else { 1 };
    let raw_w = if reg.width > 0 { reg.width as u32 } else { mip_w };
    let raw_h = if is_1d {
        1
    } else if reg.height > 0 {
        reg.height as u32
    } else {
        mip_h
    };
    let raw_d = if is_3d {
        if reg.depth > 0 {
            reg.depth as u32
        } else {
            1
        }
    } else {
        1
    };
    let fi = nvn_format_info(tex.format);
    let bw = u32::from(fi.block_w).max(1);
    let bh = u32::from(fi.block_h).max(1);
    let bpb = usize::from(fi.bytes_per_block.max(1));
    let is_buf_fold = target == 10 && reg.xoffset == 0 && reg.yoffset == 0 && reg.height <= 1 && raw_w > vk_w;
    let base_layer =
        if is_3d || target == 10 { 0 } else { region_base_layer(target, reg).min(vk_layers.saturating_sub(1)) };
    let layer_count = region_layer_count(target, vk_layers, base_layer, reg, false);

    let (ox, oy, oz, cw, ch, cd, slice_count, blocks_h, row_bytes, total) = if is_buf_fold {
        let copy_h = raw_w.div_ceil(vk_w).min(vk_h);
        if copy_h == 0 {
            return;
        }
        let (_, blocks_h, row_bytes, total) = copy_tex_region_layout(vk_w, copy_h, 1, bw, bh, bpb);
        (0u32, 0u32, 0u32, vk_w, copy_h, 1u32, 1u32, blocks_h, row_bytes, total)
    } else {
        let ox = reg.xoffset.max(0) as u32;
        let oy = if is_1d { 0 } else { reg.yoffset.max(0) as u32 };
        let oz = if is_3d { reg.zoffset.max(0) as u32 } else { 0 };
        if ox >= mip_w || oy >= mip_h || oz >= mip_d {
            return;
        }
        let cw = raw_w.min(mip_w - ox);
        let ch = raw_h.min(mip_h - oy);
        let cd = raw_d.min(mip_d - oz);
        if cw == 0 || ch == 0 || cd == 0 {
            return;
        }
        let scnt = if is_3d { cd } else { layer_count };
        let (_, blocks_h, row_bytes, total) = copy_tex_region_layout(cw, ch, scnt, bw, bh, bpb);
        (ox, oy, oz, cw, ch, cd, scnt, blocks_h, row_bytes, total)
    };
    if total == 0 {
        return;
    }

    let Some((cap_ptr, cap_buf)) = ensure_cap_buffer_locked(total) else {
        return;
    };
    end_rp_locked(sc);
    let prev = tex.current_layout();
    cmd_transition_tex(sc.cmd, st, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    let bic = VkBufferImageCopy {
        bufferOffset: 0,
        bufferRowLength: 0,
        bufferImageHeight: 0,
        imageSubresource: VkImageSubresourceLayers {
            aspectMask: if tex.is_depth { VK_IMAGE_ASPECT_DEPTH_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT },
            mipLevel: mip,
            baseArrayLayer: base_layer,
            layerCount: layer_count,
        },
        imageOffset: VkOffset3D { x: ox as i32, y: oy as i32, z: oz as i32 },
        imageExtent: VkExtent3D { width: cw, height: ch, depth: cd },
    };
    set_ovk_abort_ctx("vkCmdCopyImageToBuffer(replay)");
    vkCmdCopyImageToBuffer(sc.cmd, tex.vk_img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, cap_buf, 1, &bic);
    clear_ovk_abort_ctx();
    let back = if prev == 0 { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL } else { prev };
    cmd_transition_tex(sc.cmd, st, back);
    submit_work_cmd_sync_locked(sc.slot);
    sc.cmd = begin_work_cmd_locked(sc.slot);
    sc.draws_at_last_kick = sc.draw_count;
    sc.rps_at_last_kick = sc.rp_count;

    if is_buf_fold {
        let n = ((raw_w as usize).saturating_mul(bpb)).min(total).min(avail);
        if n > 0 {
            core::ptr::copy_nonoverlapping(cap_ptr, dst, n);
        }
    } else {
        let dst_row_stride = if row_stride > 0 { row_stride as usize } else { row_bytes };
        let dst_img_stride = if img_stride > 0 { img_stride as usize } else { dst_row_stride * blocks_h };
        for z in 0..(slice_count as usize) {
            for y in 0..blocks_h {
                let d_off = z * dst_img_stride + y * dst_row_stride;
                if d_off + row_bytes <= avail {
                    let s_off = (z * blocks_h + y) * row_bytes;
                    core::ptr::copy_nonoverlapping(cap_ptr.add(s_off), dst.add(d_off), row_bytes);
                }
            }
        }
    }
    if let Some((dpool, doff, davail)) = find_pool_range_for_gpu(dst_addr) {
        let span = total.min(davail);
        pool_mark_dirty_pages(dpool, doff, span);
        invalidate_static_buf_range(dst_addr, span);
    }
    invalidate_slice_cache();
}

pub(crate) fn region_base_layer(target: i32, reg: &kanso_vk::nvn_shadow::NvnCopyRegion) -> u32 {
    if target == 2 || target == 10 {
        0
    } else if target == 3 && reg.zoffset <= 0 {
        reg.yoffset.max(0) as u32
    } else {
        reg.zoffset.max(0) as u32
    }
}

pub(crate) fn region_layer_count(
    target: i32,
    total_layers: u32,
    base_layer: u32,
    reg: &kanso_vk::nvn_shadow::NvnCopyRegion,
    default_all: bool,
) -> u32 {
    if target == 2 || target == 10 || !matches!(target, 3 | 4 | 6 | 8 | 9) {
        return 1;
    }
    let raw = if target == 3 { reg.height } else { reg.depth };
    let avail = total_layers.saturating_sub(base_layer).max(1);
    if raw > 0 {
        (raw as u32).min(avail).max(1)
    } else if default_all {
        avail
    } else {
        1
    }
}

unsafe fn read_gpu_words<const N: usize>(addr: u64) -> Option<[u32; N]> {
    if addr == 0 {
        return None;
    }
    let need = N * 4;
    flush_ubo_shadow_range(addr, need);
    let mut src = core::ptr::null();
    let mut avail = 0usize;
    if let Some((pool, poff, pavail)) = find_pool_range_for_gpu(addr) {
        let is_gpu_written = {
            let mut vk = OVK_VK.lock();
            let len = vk.gpu_written_ssbos.len();
            let live = crate::ovk_vk::shader_writes::revalidate_gpu_written(
                &mut vk.gpu_written_ssbos,
                addr,
                need as u64,
                (*pool).gpu_base,
                (*pool).cpu,
                (*pool).size,
                0,
            );
            if vk.gpu_written_ssbos.len() != len {
                crate::ovk_vk::draw::sync_gpu_written_meta(&vk.gpu_written_ssbos);
            }
            live
        };
        if is_gpu_written && !(*pool).mapped.is_null() && pavail >= need {
            src = ((*pool).mapped as *const u8).add(poff);
            avail = pavail;
        }
    }
    if src.is_null() {
        src = ovk_cpu_ptr_range(addr, &mut avail);
    }
    if src.is_null() || avail < need {
        return None;
    }
    let mut out = [0u32; N];
    for (i, word) in out.iter_mut().enumerate() {
        *word = core::ptr::read_unaligned((src as *const u32).add(i));
    }
    Some(out)
}

/// Resolve the 64-bit NVN conditional-render counter/report value at `addr`,
/// checking unlanded in-batch `pending_reports` before guest RAM.
unsafe fn read_conditional_counter_u64(sc: &OvkSubmitCtx, addr: u64) -> Option<u64> {
    if let Some(r) = sc.pending_reports.iter().rev().find(|r| r.addr == addr) {
        if r.kind.is_some() {
            return Some(r.counter);
        }
        let hi = read_gpu_words::<2>(addr).map_or(0, |w| w[1]);
        return Some(u64::from(r.val) | (u64::from(hi) << 32));
    }
    read_gpu_words::<2>(addr).map(|[lo, hi]| u64::from(lo) | (u64::from(hi) << 32))
}

/// Drop pending GPU counter/value reports whose address range was overwritten by a buffer clear/copy.
fn prune_pending_reports(sc: &mut OvkSubmitCtx, start: u64, size: u64) {
    if size == 0 || sc.pending_reports.is_empty() {
        return;
    }
    let end = start.saturating_add(size);
    sc.pending_reports.retain(|r| {
        let r_end = r.addr.saturating_add(if r.kind.is_some() { 16 } else { 4 });
        !(r.addr < end && r_end > start)
    });
}

unsafe fn emit_transfer_write_barrier(cmd: crate::vk_ffi::VkCommandBuffer) {
    let mb = VkMemoryBarrier {
        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        pNext: null(),
        srcAccessMask: VK_ACCESS_TRANSFER_WRITE_BIT,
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
        cmd,
        VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_ALL_COMMANDS_BIT | VK_PIPELINE_STAGE_HOST_BIT,
        0,
        1,
        &mb,
        0,
        null(),
        0,
        null(),
    );
}

unsafe fn downsample_locked(sc: &mut OvkSubmitCtx, src_u64: u64, dst_u64: u64) {
    TOTAL_COPIES.fetch_add(1, Ordering::Relaxed);
    let stex = ovk_find_texture(src_u64 as usize as *const c_void);
    let dtex = ovk_find_texture(dst_u64 as usize as *const c_void);
    if stex.is_null() || dtex.is_null() || core::ptr::eq(stex, dtex) || sc.cmd.is_null() {
        return;
    }
    end_rp_locked(sc);
    if !ensure_texture_locked(stex) || !ensure_texture_locked(dtex) {
        return;
    }
    if (*stex).is_content_dirty() {
        upload_from_pool_locked(sc, stex);
    }
    let src_prev = (*stex).current_layout();
    let dst_prev = (*dtex).current_layout();
    cmd_transition_tex(sc.cmd, stex, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    cmd_transition_tex(sc.cmd, dtex, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);

    let src_aspect = image_aspect_for_tex(&*stex);
    let dst_aspect = image_aspect_for_tex(&*dtex);
    let sw = (*stex).width.max(1);
    let sh = (*stex).height.max(1);
    let dw = (*dtex).width.max(1);
    let dh = (*dtex).height.max(1);
    let ib = VkImageBlit {
        srcSubresource: VkImageSubresourceLayers {
            aspectMask: src_aspect,
            mipLevel: 0,
            baseArrayLayer: 0,
            layerCount: 1,
        },
        srcOffsets: [VkOffset3D { x: 0, y: 0, z: 0 }, VkOffset3D { x: sw, y: sh, z: 1 }],
        dstSubresource: VkImageSubresourceLayers {
            aspectMask: dst_aspect,
            mipLevel: 0,
            baseArrayLayer: 0,
            layerCount: 1,
        },
        dstOffsets: [VkOffset3D { x: 0, y: 0, z: 0 }, VkOffset3D { x: dw, y: dh, z: 1 }],
    };
    let filter = if (*stex).is_depth || (*stex).has_stencil || (*dtex).is_depth || (*dtex).has_stencil {
        VK_FILTER_NEAREST
    } else {
        VK_FILTER_LINEAR
    };
    set_ovk_abort_ctx("vkCmdBlitImage(downsample)");
    vkCmdBlitImage(
        sc.cmd,
        (*stex).vk_img,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        (*dtex).vk_img,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        1,
        &ib,
        filter,
    );
    clear_ovk_abort_ctx();

    let fallback_layout = |t: *const OunceTexture| {
        if (*t).vk_storage_ok {
            VK_IMAGE_LAYOUT_GENERAL
        } else {
            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
        }
    };
    let src_back = if src_prev == VK_IMAGE_LAYOUT_UNDEFINED { fallback_layout(stex) } else { src_prev };
    let dst_back = if dst_prev == VK_IMAGE_LAYOUT_UNDEFINED { fallback_layout(dtex) } else { dst_prev };
    cmd_transition_tex(sc.cmd, stex, src_back);
    cmd_transition_tex(sc.cmd, dtex, dst_back);
    (*dtex).set_content_dirty(false);
    crate::ovk_vk::cmd_capture::watch_write(dtex, "Downsample");
}

#[inline]
fn can_clear_image_outside_rp(
    rp_active: bool,
    is_3d_or_buf: bool,
    samples: i32,
    rect_x: i32,
    rect_y: i32,
    rect_w: u32,
    rect_h: u32,
    mip_w: u32,
    mip_h: u32,
) -> bool {
    !rp_active && !is_3d_or_buf && samples <= 1 && rect_x == 0 && rect_y == 0 && rect_w >= mip_w && rect_h >= mip_h
}

unsafe fn replay_one_cmd_locked(sc: &mut OvkSubmitCtx, st: &mut OvkReplayState, cmd: &OvkCmd) {
    match cmd {
        OvkCmd::SetRenderTargets { colors, color_mips, color_layers, depth, depth_mip, depth_layer, num_colors } => {
            TOTAL_RTS.fetch_add(1, Ordering::Relaxed);
            let new_n = (*num_colors).min(OVK_MAX_COLOR_TARGETS);
            if new_n == st.num_colors
                && st.depth == *depth
                && st.depth_mip == *depth_mip
                && st.depth_layer == *depth_layer
                && st.color_formats == [0; OVK_MAX_COLOR_TARGETS]
                && (0..new_n).all(|c| {
                    st.colors[c] == colors[c]
                        && st.color_mips[c] == color_mips[c]
                        && st.color_layers[c] == color_layers[c]
                })
            {
                return;
            }
            let was_rp = sc.rp_active;
            let prev_n = sc.cur_num_colors;
            let prev_cols = sc.cur_rt_colors;
            let prev_depth = sc.cur_rt_depth;
            end_rp_locked(sc);
            st.num_colors = new_n;
            let prev_max = MAX_RT_COLORS.load(Ordering::Relaxed);
            if st.num_colors > prev_max {
                MAX_RT_COLORS.store(st.num_colors, Ordering::Relaxed);
            }
            for c in 0..OVK_MAX_COLOR_TARGETS {
                if c < st.num_colors {
                    st.colors[c] = colors[c];
                    st.color_mips[c] = color_mips[c];
                    st.color_layers[c] = color_layers[c];
                } else {
                    st.colors[c] = 0;
                    st.color_mips[c] = 0;
                    st.color_layers[c] = 0;
                }
                st.color_formats[c] = 0;
            }
            st.depth = *depth;
            st.depth_mip = *depth_mip;
            st.depth_layer = *depth_layer;
            sc.vp_sc_ver = sc.vp_sc_ver.wrapping_add(1).max(1);
            if was_rp && !sc.cmd.is_null() {
                let still_bound = |t: *mut OunceTexture| -> bool {
                    (*t).key_obj == st.depth || st.colors[..st.num_colors].contains(&(*t).key_obj)
                };
                let mut batch =
                    [(core::ptr::null_mut(), VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL); OVK_MAX_COLOR_TARGETS + 1];
                let mut n = 0usize;
                for old in prev_cols[..prev_n].iter().copied().chain(core::iter::once(prev_depth)) {
                    if !old.is_null()
                        && !(*old).is_swapchain_target
                        && !still_bound(old)
                        && matches!(
                            (*old).current_layout(),
                            VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL | VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL
                        )
                    {
                        batch[n] = (old, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
                        n += 1;
                    }
                }
                if n > 0 {
                    cmd_transition_tex_batch(sc.cmd, &batch[..n]);
                }
                let draws_since = sc.draw_count.saturating_sub(sc.draws_at_last_kick);
                let rps_since = sc.rp_count.saturating_sub(sc.rps_at_last_kick);
                if draws_since >= KICK_DRAW_THRESHOLD || (rps_since >= KICK_RP_THRESHOLD && draws_since > 0) {
                    kick_work_cmd_async_locked(sc);
                }
            }
        }
        OvkCmd::SetRenderTargetFormats { color_formats } => {
            if st.color_formats != *color_formats {
                end_rp_locked(sc);
                st.color_formats = *color_formats;
            }
        }
        OvkCmd::SetViewport { x, y, w, h } => {
            let changed = !st.has_vp
                || st.vp_x.to_bits() != x.to_bits()
                || st.vp_y.to_bits() != y.to_bits()
                || st.vp_w.to_bits() != w.to_bits()
                || st.vp_h.to_bits() != h.to_bits();
            if changed {
                st.has_vp = true;
                st.vp_x = *x;
                st.vp_y = *y;
                st.vp_w = *w;
                st.vp_h = *h;
                sc.vp_sc_ver = sc.vp_sc_ver.wrapping_add(1).max(1);
            }
        }
        OvkCmd::SetViewportSwizzles { first, swizzle } => {
            if *first == 0 && st.vp_swizzle != *swizzle {
                st.vp_swizzle = *swizzle;
                sc.vp_sc_ver = sc.vp_sc_ver.wrapping_add(1).max(1);
            }
        }
        OvkCmd::SetDepthRange { near_val, far_val } => {
            let changed = !st.has_depth_range
                || st.depth_near.to_bits() != near_val.to_bits()
                || st.depth_far.to_bits() != far_val.to_bits();
            if changed {
                st.has_depth_range = true;
                st.depth_near = *near_val;
                st.depth_far = *far_val;
                sc.vp_sc_ver = sc.vp_sc_ver.wrapping_add(1).max(1);
            }
        }
        OvkCmd::SetScissor { x, y, w, h } => {
            let changed = !st.has_scissor || st.sc_x != *x || st.sc_y != *y || st.sc_w != *w || st.sc_h != *h;
            if changed {
                st.has_scissor = true;
                st.sc_x = *x;
                st.sc_y = *y;
                st.sc_w = *w;
                st.sc_h = *h;
                sc.vp_sc_ver = sc.vp_sc_ver.wrapping_add(1).max(1);
            }
        }
        OvkCmd::SetBlendColor { rgba } => {
            st.blend_color = *rgba;
        }
        OvkCmd::SetStencilValueMask { face, mask } => {
            if (face & 1) != 0 {
                st.stencil_val_mask[0] = *mask;
            }
            if (face & 2) != 0 {
                st.stencil_val_mask[1] = *mask;
            }
        }
        OvkCmd::SetStencilMask { face, mask } => {
            if (face & 1) != 0 {
                st.stencil_write_mask[0] = *mask;
            }
            if (face & 2) != 0 {
                st.stencil_write_mask[1] = *mask;
            }
        }
        OvkCmd::SetStencilRef { face, stencil_ref } => {
            if (face & 1) != 0 {
                st.stencil_ref[0] = *stencil_ref;
            }
            if (face & 2) != 0 {
                st.stencil_ref[1] = *stencil_ref;
            }
        }
        OvkCmd::ClearColor { idx, mask, is_int, rgba, u32_val } => {
            if st.render_enable {
                TOTAL_CLEARS.fetch_add(1, Ordering::Relaxed);
                let mut cleared_outside_rp = false;
                if !sc.rp_active && !sc.cmd.is_null() && (*mask & 0xF) == 0xF && *idx >= 0 {
                    let ci = *idx as usize;
                    if ci < st.num_colors && st.colors[ci] != 0 {
                        let ct = ovk_find_texture(st.colors[ci] as usize as *const c_void);
                        if !ct.is_null() && !(*ct).is_depth && !(*ct).has_stencil {
                            let is_3d_or_buf =
                                (*ct).target == 10 || nvn_target_to_vk_image_type((*ct).target).0 == VK_IMAGE_TYPE_3D;
                            let mip = st.color_mips[ci] as u32;
                            if mip < (*ct).levels.max(1) as u32 {
                                let mip_w = ((*ct).width.max(1) as u32 >> mip).max(1);
                                let mip_h = ((*ct).height.max(1) as u32 >> mip).max(1);
                                let rect = current_scissor_rect(
                                    st,
                                    mip_w,
                                    mip_h,
                                    console_rows(device_origin(), (*ct).is_swapchain_target),
                                );
                                if can_clear_image_outside_rp(
                                    sc.rp_active,
                                    is_3d_or_buf,
                                    (*ct).samples,
                                    rect.offset.x,
                                    rect.offset.y,
                                    rect.extent.width,
                                    rect.extent.height,
                                    mip_w,
                                    mip_h,
                                ) && ensure_texture_locked(ct)
                                {
                                    let layers = bound_layers(st.color_layers[ci], tex_layer_count(&*ct));
                                    cmd_transition_tex(sc.cmd, ct, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
                                    let rng = VkImageSubresourceRange {
                                        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                                        baseMipLevel: mip,
                                        levelCount: 1,
                                        baseArrayLayer: layers.base,
                                        layerCount: layers.count.max(1),
                                    };
                                    let mut cv = VkClearColorValue::default();
                                    if *is_int {
                                        cv.uint32 = *u32_val;
                                    } else {
                                        cv.float32 = *rgba;
                                    }
                                    vkCmdClearColorImage(
                                        sc.cmd,
                                        (*ct).vk_img,
                                        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                                        &cv,
                                        1,
                                        &rng,
                                    );
                                    (*ct).set_content_dirty(false);
                                    (*ct).mark_gpu_written();
                                    crate::ovk_vk::cmd_capture::watch_write(ct, "ClearColor outside pass");
                                    cleared_outside_rp = true;
                                }
                            }
                        }
                    }
                }
                if !cleared_outside_rp
                    && ensure_rp_active_locked(sc, st, false, 0)
                    && *idx >= 0
                    && (*idx as usize) < sc.cur_num_colors
                    && !sc.cur_rt_colors[*idx as usize].is_null()
                {
                    let mut cv = VkClearValue::default();
                    if *is_int {
                        cv.color.uint32 = *u32_val;
                    } else {
                        cv.color.float32 = *rgba;
                    }
                    let ca = VkClearAttachment {
                        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                        colorAttachment: *idx as u32,
                        clearValue: cv,
                    };
                    let rect = current_scissor_rect(st, sc.cur_rt_w, sc.cur_rt_h, target_console_rows(sc));
                    if rect.extent.width > 0 && rect.extent.height > 0 {
                        let cr = VkClearRect { rect, baseArrayLayer: 0, layerCount: sc.cur_rt_layers.max(1) };
                        set_ovk_abort_ctx("vkCmdClearAttachments(color)");
                        vkCmdClearAttachments(sc.cmd, 1, &ca, 1, &cr);
                        clear_ovk_abort_ctx();
                    }
                }
            }
        }
        OvkCmd::ClearDepth { depth, depth_mask, stencil, stencil_mask } => {
            if st.render_enable {
                let mut cleared_outside_rp = false;
                if !sc.rp_active && !sc.cmd.is_null() && st.depth != 0 {
                    let dt = ovk_find_texture(st.depth as usize as *const c_void);
                    if !dt.is_null() && ((*dt).is_depth || (*dt).has_stencil) {
                        let stencil_full_or_off =
                            !(*dt).has_stencil || (*stencil_mask & 0xFF) == 0 || (*stencil_mask & 0xFF) == 0xFF;
                        let aspect =
                            aspect_mask_for_clear(*depth_mask, *stencil_mask, (*dt).is_depth, (*dt).has_stencil);
                        let is_3d_or_buf =
                            (*dt).target == 10 || nvn_target_to_vk_image_type((*dt).target).0 == VK_IMAGE_TYPE_3D;
                        let mip = st.depth_mip as u32;
                        if stencil_full_or_off && aspect != 0 && mip < (*dt).levels.max(1) as u32 {
                            let mip_w = ((*dt).width.max(1) as u32 >> mip).max(1);
                            let mip_h = ((*dt).height.max(1) as u32 >> mip).max(1);
                            let rect = current_scissor_rect(
                                st,
                                mip_w,
                                mip_h,
                                console_rows(device_origin(), (*dt).is_swapchain_target),
                            );
                            if can_clear_image_outside_rp(
                                sc.rp_active,
                                is_3d_or_buf,
                                (*dt).samples,
                                rect.offset.x,
                                rect.offset.y,
                                rect.extent.width,
                                rect.extent.height,
                                mip_w,
                                mip_h,
                            ) && ensure_texture_locked(dt)
                            {
                                let layers = bound_layers(st.depth_layer, tex_layer_count(&*dt));
                                cmd_transition_tex(sc.cmd, dt, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
                                let rng = VkImageSubresourceRange {
                                    aspectMask: aspect,
                                    baseMipLevel: mip,
                                    levelCount: 1,
                                    baseArrayLayer: layers.base,
                                    layerCount: layers.count.max(1),
                                };
                                let dsv = VkClearDepthStencilValue { depth: *depth, stencil: (*stencil as u32) & 0xFF };
                                vkCmdClearDepthStencilImage(
                                    sc.cmd,
                                    (*dt).vk_img,
                                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                                    &dsv,
                                    1,
                                    &rng,
                                );
                                (*dt).set_content_dirty(false);
                                (*dt).mark_gpu_written();
                                crate::ovk_vk::cmd_capture::watch_write(dt, "ClearDepth outside pass");
                                cleared_outside_rp = true;
                            }
                        }
                    }
                }
                if !cleared_outside_rp && ensure_rp_active_locked(sc, st, false, 0) && !sc.cur_rt_depth.is_null() {
                    let aspect =
                        aspect_mask_for_clear(*depth_mask, *stencil_mask, sc.cur_has_depth, sc.cur_has_stencil);
                    if aspect != 0 {
                        let mut cv = VkClearValue::default();
                        cv.depthStencil.depth = *depth;
                        cv.depthStencil.stencil = *stencil as u32;
                        let ca = VkClearAttachment { aspectMask: aspect, colorAttachment: 0, clearValue: cv };
                        let rect = current_scissor_rect(st, sc.cur_rt_w, sc.cur_rt_h, target_console_rows(sc));
                        if rect.extent.width > 0 && rect.extent.height > 0 {
                            let cr = VkClearRect { rect, baseArrayLayer: 0, layerCount: sc.cur_rt_layers.max(1) };
                            set_ovk_abort_ctx("vkCmdClearAttachments(color)");
                            vkCmdClearAttachments(sc.cmd, 1, &ca, 1, &cr);
                            clear_ovk_abort_ctx();
                        }
                    }
                }
            }
        }
        OvkCmd::BindProgram { prog, stages } => {
            if *stages == 0 || (*stages & NVN_STAGE_BIT_VERTEX) != 0 {
                st.prog_vs = *prog;
            }
            if *stages == 0 || (*stages & NVN_STAGE_BIT_FRAGMENT) != 0 {
                st.prog_fs = *prog;
            }
            if *stages == 0 || (*stages & NVN_STAGE_BIT_GEOMETRY) != 0 {
                st.prog_gs = *prog;
            }
            if *stages == 0 || (*stages & NVN_STAGE_BIT_COMPUTE) != 0 {
                st.prog_cs = *prog;
            }
        }
        OvkCmd::BindBlend { val } => {
            let tid = ovk_unpack64(*val, 0, 3) as usize;
            if tid < OVK_MAX_COLOR_TARGETS && st.blend[tid] != *val {
                st.blend[tid] = *val;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::BindColor { val } => {
            if st.color_state != *val {
                st.color_state = *val;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::BindChMask { val } => {
            if st.chmask != *val {
                st.chmask = *val;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::BindPoly { val } => {
            if st.poly != *val {
                st.poly = *val;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::BindDepth { val } => {
            if st.depth_state != *val {
                st.depth_state = *val;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::BindVtxAttribs { count, packed } => {
            let n = (*count as usize).min(packed.len());
            if st.num_attribs != *count || st.attribs[..n] != packed[..n] {
                st.num_attribs = *count;
                st.attribs = *packed;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
                sc.vtx_layout_ver = sc.vtx_layout_ver.wrapping_add(1).max(1);
            }
        }
        OvkCmd::BindVtxStreams { count, packed } => {
            let n = (*count as usize).min(OVK_MAX_VTX_STREAMS);
            if st.num_streams != *count || st.streams[..n] != packed[..n] {
                st.num_streams = *count;
                st.streams = *packed;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
                sc.vtx_layout_ver = sc.vtx_layout_ver.wrapping_add(1).max(1);
            }
        }
        OvkCmd::BindVtxBuf { idx, addr, size } => {
            if *idx < OVK_MAX_VTX_STREAMS {
                st.vb_addr[*idx] = *addr;
                st.vb_size[*idx] = *size;
            }
        }
        OvkCmd::BindUbo { stage, slot, addr, size } => {
            if *stage < OVK_STAGE_COUNT && *slot < OVK_MAX_UBOS {
                st.ubo_addr[*stage][*slot] = *addr;
                st.ubo_size[*stage][*slot] = *size;
            }
        }
        OvkCmd::BindUboDeferred { stage, first, count, ranges_ptr } => {
            if *stage < OVK_STAGE_COUNT && *ranges_ptr != 0 {
                let r = *ranges_ptr as usize as *const u64;
                for k in 0..(*count).max(0) as usize {
                    let sl = *first + k as i32;
                    if sl >= 0 && (sl as usize) < OVK_MAX_UBOS {
                        st.ubo_addr[*stage][sl as usize] = *r.add(k * 2);
                        st.ubo_size[*stage][sl as usize] = *r.add(k * 2 + 1);
                    }
                }
            }
        }
        OvkCmd::BindSsbo { stage, slot, addr, size } => {
            if *stage < OVK_STAGE_COUNT && *slot < OVK_MAX_SSBOS {
                st.ssbo_addr[*stage][*slot] = *addr;
                st.ssbo_size[*stage][*slot] = *size;
            }
        }
        OvkCmd::BindSsboDeferred { stage, first, count, ranges_ptr } => {
            if *stage < OVK_STAGE_COUNT && *ranges_ptr != 0 {
                let r = *ranges_ptr as usize as *const u64;
                for k in 0..(*count).max(0) as usize {
                    let sl = *first + k as i32;
                    if sl >= 0 && (sl as usize) < OVK_MAX_SSBOS {
                        st.ssbo_addr[*stage][sl as usize] = *r.add(k * 2);
                        st.ssbo_size[*stage][sl as usize] = *r.add(k * 2 + 1);
                    }
                }
            }
        }
        OvkCmd::BindTex { stage, slot, handle } => {
            if *stage < OVK_STAGE_COUNT && *slot < OVK_MAX_TEX_BINDS {
                st.tex_handle[*stage][*slot] = *handle;
                st.tex_bound[*stage][*slot] = true;
            }
        }
        OvkCmd::BindTexDeferred { stage, first, count, handles_ptr, tex_base, samp_base } => {
            if *stage < OVK_STAGE_COUNT && *handles_ptr != 0 {
                let hp = *handles_ptr as usize as *const u64;
                for k in 0..(*count).max(0) as usize {
                    let sl = *first + k as i32;
                    if sl >= 0 && (sl as usize) < OVK_MAX_TEX_BINDS {
                        let h = *hp.add(k);
                        let tid = ((h & 0xF_FFFF) as u32).wrapping_add(*tex_base);
                        let sid = (((h >> 20) & 0xFFF) as u32).wrapping_add(*samp_base);
                        st.tex_handle[*stage][sl as usize] = (tid as u64) | ((sid as u64) << 32);
                        st.tex_bound[*stage][sl as usize] = true;
                    }
                }
            }
        }
        OvkCmd::BindSepTex { stage, slot, handle } => {
            if *stage < OVK_STAGE_COUNT && *slot < OVK_MAX_SEP_TEX {
                st.sep_tex_handle[*stage][*slot] = *handle;
                st.sep_tex_bound[*stage][*slot] = true;
            }
        }
        OvkCmd::BindSepSamp { stage, slot, handle } => {
            if *stage < OVK_STAGE_COUNT && *slot < OVK_MAX_SEP_SAMP {
                st.sep_samp_handle[*stage][*slot] = *handle;
                st.sep_samp_bound[*stage][*slot] = true;
            }
        }
        OvkCmd::BindImg { stage, slot, handle } => {
            if *stage < OVK_STAGE_COUNT && *slot < OVK_MAX_IMG_BINDS {
                st.img_handle[*stage][*slot] = *handle;
                st.img_bound[*stage][*slot] = true;
            }
        }
        OvkCmd::DispatchCompute { gx, gy, gz } => {
            dispatch_compute_locked(sc, st, *gx, *gy, *gz);
        }
        OvkCmd::CopyBufToTex { src_addr, dst_tex, reg, mip_level, row_stride, img_stride, .. } => {
            copy_buf_to_tex_locked(sc, *src_addr, *dst_tex, reg, *mip_level, *row_stride, *img_stride);
        }
        OvkCmd::CopyTexToTex { src_tex, dst_tex, src_reg, dst_reg, src_mip, dst_mip, flags } => {
            TOTAL_COPIES.fetch_add(1, Ordering::Relaxed);
            let stex = ovk_find_texture(*src_tex as usize as *const c_void);
            let dtex = ovk_find_texture(*dst_tex as usize as *const c_void);
            if !stex.is_null() && !dtex.is_null() {
                end_rp_locked(sc);
                let plan = plan_copy_tex_to_tex(
                    &*stex,
                    &*dtex,
                    src_reg,
                    dst_reg,
                    (*src_mip).max(0) as u32,
                    (*dst_mip).max(0) as u32,
                    *flags,
                );
                if crate::ovk_vk::hang_batch::enabled() {
                    crate::ovk_vk::hang_batch::note_detail(format_args!(
                        "copy mip {} -> mip {}: {:?} | from {} | to {}",
                        src_mip,
                        dst_mip,
                        plan,
                        crate::ovk_vk::hang_batch::texture_text(stex),
                        crate::ovk_vk::hang_batch::texture_text(dtex)
                    ));
                }
                cmd_copy_tex_to_tex_locked(sc, stex, dtex, (*src_mip).max(0) as u32, (*dst_mip).max(0) as u32, &plan);
            }
        }
        OvkCmd::CopyTexToBuf { src_tex, dst_addr, reg, mip_level, row_stride, img_stride, .. } => {
            copy_tex_to_buf_locked(sc, *src_tex, *dst_addr, reg, *mip_level, *row_stride, *img_stride);
        }
        OvkCmd::CopyBufToBuf { src_addr, dst_addr, size, .. } => {
            let sz = *size as usize;
            if sz > 0 {
                sc.unaligned_tb_views.clear();
                flush_ubo_shadow_range(*src_addr, sz);
                flush_ubo_shadow_range(*dst_addr, sz);
                let dst_in_batch = {
                    let end = dst_addr.saturating_add(*size);
                    sc.shader_writes.iter().any(|&(wa, wl)| wa < end && *dst_addr < wa.saturating_add(wl))
                };
                let dst_has_vk = find_pool_range_for_gpu(*dst_addr)
                    .is_some_and(|(dpool, _, davail)| sz <= davail && (*dpool).vk_buf != VK_NULL_HANDLE);
                let gpu_ordered = !sc.cmd.is_null()
                    && (dst_in_batch || dst_has_vk || range_overlaps_gpu_writes(sc, *src_addr, *size));
                let mut done_on_gpu = false;
                if gpu_ordered {
                    if let (Some((spool, soff, savail)), Some((dpool, doff, davail))) =
                        (find_pool_range_for_gpu(*src_addr), find_pool_range_for_gpu(*dst_addr))
                    {
                        let non_overlapping = !core::ptr::eq(spool, dpool) || soff + sz <= doff || doff + sz <= soff;
                        if non_overlapping && sz <= savail && sz <= davail {
                            if (*spool).vk_buf == VK_NULL_HANDLE {
                                ensure_pool_vk_buffer(spool);
                            }
                            if (*dpool).vk_buf == VK_NULL_HANDLE {
                                ensure_pool_vk_buffer(dpool);
                            }
                            if (*spool).vk_buf != VK_NULL_HANDLE
                                && (*dpool).vk_buf != VK_NULL_HANDLE
                                && !(*spool).mapped.is_null()
                                && !(*dpool).mapped.is_null()
                            {
                                if !(*spool).cpu.is_null() {
                                    let mut live_buf = [(0u64, 0u64); 128];
                                    let (cnt, trunc, _, _) = collect_live_persistent_for_pool(
                                        *src_addr,
                                        *size,
                                        spool,
                                        sc.batch_gen,
                                        &mut live_buf,
                                    );
                                    sync_pool_cpu_gaps(
                                        &sc.shader_writes,
                                        &live_buf[..cnt],
                                        trunc,
                                        spool,
                                        soff,
                                        *src_addr,
                                        *size,
                                        true,
                                        Some(&mut sc.synced_cpu_gaps),
                                    );
                                }
                                end_rp_locked(sc);
                                if range_overlaps_gpu_writes(sc, *src_addr, *size) {
                                    let mb = VkMemoryBarrier {
                                        sType: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
                                        pNext: null(),
                                        srcAccessMask: VK_ACCESS_SHADER_WRITE_BIT | VK_ACCESS_TRANSFER_WRITE_BIT,
                                        dstAccessMask: VK_ACCESS_TRANSFER_READ_BIT,
                                    };
                                    vkCmdPipelineBarrier(
                                        sc.cmd,
                                        VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                                        VK_PIPELINE_STAGE_TRANSFER_BIT,
                                        0,
                                        1,
                                        &mb,
                                        0,
                                        null(),
                                        0,
                                        null(),
                                    );
                                }
                                let bc = VkBufferCopy { srcOffset: soff as u64, dstOffset: doff as u64, size: *size };
                                vkCmdCopyBuffer(sc.cmd, (*spool).vk_buf, (*dpool).vk_buf, 1, &bc);
                                emit_transfer_write_barrier(sc.cmd);
                                record_pool_shader_write_locked(sc, dpool, doff, sz, true);
                                if !(*dpool).cpu.is_null() {
                                    sc.pending_readbacks.push(PendingBufferReadback { addr: *dst_addr, size: sz });
                                }
                                invalidate_buffer_range(*dst_addr, sz);
                                prune_pending_reports(sc, *dst_addr, sz as u64);
                                done_on_gpu = true;
                            }
                        }
                    }
                }
                if !done_on_gpu {
                    let mut sa = 0usize;
                    let mut sp = ovk_cpu_ptr_range(*src_addr, &mut sa);
                    let mut src_gpu_written = false;
                    if let Some((pool, poff, pavail)) = find_pool_range_for_gpu(*src_addr) {
                        src_gpu_written = {
                            let mut vk = OVK_VK.lock();
                            let len = vk.gpu_written_ssbos.len();
                            let live = crate::ovk_vk::shader_writes::revalidate_gpu_written(
                                &mut vk.gpu_written_ssbos,
                                *src_addr,
                                *size,
                                (*pool).gpu_base,
                                (*pool).cpu,
                                (*pool).size,
                                sc.batch_gen,
                            );
                            if vk.gpu_written_ssbos.len() != len {
                                crate::ovk_vk::draw::sync_gpu_written_meta(&vk.gpu_written_ssbos);
                            }
                            live
                        };
                        if src_gpu_written && !(*pool).mapped.is_null() && pavail >= sz {
                            sp = ((*pool).mapped as *const u8).add(poff);
                            sa = pavail;
                        }
                    }
                    let mut da = 0usize;
                    let dp = ovk_cpu_ptr_range(*dst_addr, &mut da) as *mut u8;
                    if !sp.is_null() && !dp.is_null() && sz <= sa && sz <= da {
                        core::ptr::copy(sp, dp, sz);
                        if let Some((dpool, doff, davail)) = find_pool_range_for_gpu(*dst_addr) {
                            if !(*dpool).mapped.is_null() && sz <= davail {
                                core::ptr::copy(sp, ((*dpool).mapped as *mut u8).add(doff), sz);
                            }
                        }
                        if !src_gpu_written {
                            crate::ovk_vk::draw::invalidate_gpu_written_if_overlaps(sc, *dst_addr, *size);
                        }
                        invalidate_buffer_range(*dst_addr, sz);
                        crate::ovk_vk::shader_writes::invalidate_interval(&mut sc.synced_cpu_gaps, *dst_addr, *size);
                        crate::ovk_vk::shader_writes::invalidate_interval(
                            &mut sc.validated_gpu_reads,
                            *dst_addr,
                            *size,
                        );
                        prune_pending_reports(sc, *dst_addr, sz as u64);
                    }
                }
            }
        }
        OvkCmd::ClearBuf { addr, size, val } => {
            let sz = *size as usize;
            if sz > 0 {
                sc.unaligned_tb_views.clear();
                flush_ubo_shadow_range(*addr, sz);
                let mut done_on_gpu = false;
                let dst_pool_has_vk = find_pool_range_for_gpu(*addr).is_some_and(|(pool, poff, pavail)| {
                    (*pool).vk_buf != VK_NULL_HANDLE && sz <= pavail && (poff & 3) == 0 && (sz & 3) == 0
                });
                if !sc.cmd.is_null() && (dst_pool_has_vk || range_overlaps_gpu_writes(sc, *addr, *size)) {
                    if let Some((pool, poff, pavail)) = find_pool_range_for_gpu(*addr) {
                        if sz <= pavail && (poff & 3) == 0 && (sz & 3) == 0 {
                            if (*pool).vk_buf == VK_NULL_HANDLE {
                                ensure_pool_vk_buffer(pool);
                            }
                            if (*pool).vk_buf != VK_NULL_HANDLE {
                                end_rp_locked(sc);
                                vkCmdFillBuffer(sc.cmd, (*pool).vk_buf, poff as u64, sz as u64, *val);
                                emit_transfer_write_barrier(sc.cmd);
                                record_pool_shader_write_locked(sc, pool, poff, sz, true);
                                if !(*pool).cpu.is_null() {
                                    sc.pending_readbacks.push(PendingBufferReadback { addr: *addr, size: sz });
                                }
                                invalidate_buffer_range(*addr, sz);
                                prune_pending_reports(sc, *addr, sz as u64);
                                done_on_gpu = true;
                            }
                        }
                    }
                }
                if !done_on_gpu {
                    let pat = val.to_le_bytes();
                    let fill_slice = |dst: *mut u8, n: usize| {
                        let words = n / 4;
                        for i in 0..words {
                            core::ptr::copy_nonoverlapping(pat.as_ptr(), dst.add(i * 4), 4);
                        }
                        let rem = n & 3;
                        if rem > 0 {
                            core::ptr::copy_nonoverlapping(pat.as_ptr(), dst.add(words * 4), rem);
                        }
                    };
                    let mut avail = 0usize;
                    let dp = ovk_cpu_ptr_range(*addr, &mut avail) as *mut u8;
                    let n_cpu = sz.min(avail);
                    if !dp.is_null() && n_cpu > 0 {
                        fill_slice(dp, n_cpu);
                    }
                    if let Some((pool, poff, pavail)) = find_pool_range_for_gpu(*addr) {
                        if !(*pool).mapped.is_null() {
                            let n_map = sz.min(pavail);
                            if n_map > 0 {
                                fill_slice(((*pool).mapped as *mut u8).add(poff), n_map);
                            }
                        }
                    }
                    crate::ovk_vk::draw::invalidate_gpu_written_if_overlaps(sc, *addr, *size);
                    invalidate_buffer_range(*addr, sz);
                    crate::ovk_vk::shader_writes::invalidate_interval(&mut sc.synced_cpu_gaps, *addr, *size);
                    crate::ovk_vk::shader_writes::invalidate_interval(&mut sc.validated_gpu_reads, *addr, *size);
                    prune_pending_reports(sc, *addr, sz as u64);
                }
            }
        }
        OvkCmd::UpdateUbo { dst_addr, .. } => {
            let _ = replay_ubo_updates(sc, core::slice::from_ref(cmd), *dst_addr);
        }
        OvkCmd::ClearTex { tex, reg, mip_level, is_int, rgba, u32_val } => {
            TOTAL_CLEARS.fetch_add(1, Ordering::Relaxed);
            let ct = ovk_find_texture(*tex as usize as *const c_void);
            if !ct.is_null() && ensure_texture_locked(ct) {
                end_rp_locked(sc);
                cmd_transition_tex(sc.cmd, ct, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
                let (_, _, _, vk_layers, _) = vk_tex_dims(&*ct);
                let base_layer = region_base_layer((*ct).target, reg).min(vk_layers.saturating_sub(1));
                let layer_count = region_layer_count((*ct).target, vk_layers, base_layer, reg, true);
                let rng = VkImageSubresourceRange {
                    aspectMask: image_aspect_for_tex(&*ct),
                    baseMipLevel: (*mip_level).max(0) as u32,
                    levelCount: 1,
                    baseArrayLayer: base_layer,
                    layerCount: layer_count,
                };
                if (*ct).is_depth || (*ct).has_stencil {
                    let dsv = VkClearDepthStencilValue { depth: rgba[0], stencil: u32_val[1] };
                    vkCmdClearDepthStencilImage(
                        sc.cmd,
                        (*ct).vk_img,
                        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                        &dsv,
                        1,
                        &rng,
                    );
                } else {
                    let mut cv = VkClearColorValue::default();
                    if *is_int {
                        cv.uint32 = *u32_val;
                    } else {
                        cv.float32 = *rgba;
                    }
                    vkCmdClearColorImage(sc.cmd, (*ct).vk_img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &cv, 1, &rng);
                }
                let back = if (*ct).vk_storage_ok {
                    VK_IMAGE_LAYOUT_GENERAL
                } else {
                    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
                };
                cmd_transition_tex(sc.cmd, ct, back);
                (*ct).set_content_dirty(false);
                crate::ovk_vk::cmd_capture::watch_write(ct, "a clear outside a pass");
            }
        }
        OvkCmd::DrawTex { .. } => {
            if st.render_enable {
                draw_texture_locked(sc, st, cmd);
            }
        }
        OvkCmd::DrawArrays { mode, first, count, base_inst, inst_count } => {
            if st.render_enable {
                // The depth bounds test is dynamic state: record it before the draw (here and in the
                // other draw commands below); the pipeline that the draw binds lists it as dynamic.
                crate::ovk_vk::depth_bounds::apply_for_draw(sc, st);
                draw_arrays_or_elements_locked(sc, st, false, *mode, *first, *count, 0, 0, *base_inst, *inst_count);
            }
        }
        OvkCmd::DrawElements { mode, index_type, count, index_addr, base_vertex, base_inst, inst_count } => {
            if st.render_enable {
                crate::ovk_vk::depth_bounds::apply_for_draw(sc, st);
                draw_arrays_or_elements_locked(
                    sc,
                    st,
                    true,
                    *mode,
                    *index_type,
                    *count,
                    *index_addr,
                    *base_vertex,
                    *base_inst,
                    *inst_count,
                );
            }
        }
        OvkCmd::DrawArraysIndirect { mode, indirect_addr } => {
            if st.render_enable {
                flush_ubo_shadow_range(*indirect_addr, 16);
                if let Some((ind_buf, ind_off)) =
                    shader_written_pool_buffer(sc, *indirect_addr, 16).filter(|&(_, o)| (o & 3) == 0 && *mode != 7)
                {
                    crate::ovk_vk::depth_bounds::apply_for_draw(sc, st);
                    draw_arrays_or_elements_indirect_locked(sc, st, false, *mode, 0, 0, ind_buf, ind_off);
                } else if let Some([count, inst_count, first, base_inst]) = read_gpu_words::<4>(*indirect_addr) {
                    crate::ovk_vk::depth_bounds::apply_for_draw(sc, st);
                    draw_arrays_or_elements_locked(
                        sc,
                        st,
                        false,
                        *mode,
                        first as i32,
                        count as i32,
                        0,
                        0,
                        base_inst as i32,
                        inst_count as i32,
                    );
                }
            }
        }
        OvkCmd::DrawElementsIndirect { mode, index_type, index_addr, indirect_addr } => {
            if st.render_enable {
                flush_ubo_shadow_range(*indirect_addr, 20);
                if let Some((ind_buf, ind_off)) = shader_written_pool_buffer(sc, *indirect_addr, 20)
                    .filter(|&(_, o)| (o & 3) == 0 && *mode != 7 && *index_type != 0)
                {
                    crate::ovk_vk::depth_bounds::apply_for_draw(sc, st);
                    draw_arrays_or_elements_indirect_locked(
                        sc,
                        st,
                        true,
                        *mode,
                        *index_type,
                        *index_addr,
                        ind_buf,
                        ind_off,
                    );
                } else if let Some([count, inst_count, first_index, base_vertex, base_inst]) =
                    read_gpu_words::<5>(*indirect_addr)
                {
                    let elem_sz: u64 = match *index_type {
                        0 => 1,
                        2 => 4,
                        _ => 2,
                    };
                    let adj_index_addr = if *index_addr != 0 {
                        index_addr.wrapping_add((first_index as u64).wrapping_mul(elem_sz))
                    } else {
                        0
                    };
                    crate::ovk_vk::depth_bounds::apply_for_draw(sc, st);
                    draw_arrays_or_elements_locked(
                        sc,
                        st,
                        true,
                        *mode,
                        *index_type,
                        count as i32,
                        adj_index_addr,
                        base_vertex as i32,
                        base_inst as i32,
                        inst_count as i32,
                    );
                }
            }
        }
        OvkCmd::DispatchComputeIndirect { indirect_addr } => {
            if !dispatch_compute_indirect_locked(sc, st, *indirect_addr) {
                if let Some([gx, gy, gz]) = read_gpu_words::<3>(*indirect_addr) {
                    dispatch_compute_locked(sc, st, gx, gy, gz);
                }
            }
        }
        OvkCmd::SetRenderEnable { enable } => {
            st.render_enable = *enable;
        }
        OvkCmd::SetRenderEnableConditional { mode, addr } => {
            let c0 = read_conditional_counter_u64(sc, *addr);
            let c1 = read_conditional_counter_u64(sc, addr.wrapping_add(16));
            st.render_enable = match (c0, c1) {
                (Some(v0), Some(v1)) => match *mode {
                    0 => v0 == v1, // NVN_CONDITIONAL_RENDER_MODE_RENDER_IF_EQUAL
                    1 => v0 != v1, // NVN_CONDITIONAL_RENDER_MODE_RENDER_IF_NOT_EQUAL
                    _ => true,
                },
                _ => true,
            };
        }
        OvkCmd::ResetCounter { .. } => {}
        OvkCmd::SetRasterizerDiscard { discard } => {
            if st.rasterizer_discard != *discard {
                st.rasterizer_discard = *discard;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::SetDepthClamp { enable } => {
            if st.depth_clamp != *enable {
                st.depth_clamp = *enable;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::SetPolygonOffsetClamp { factor, units, clamp } => {
            if st.depth_bias_factor.to_bits() != factor.to_bits()
                || st.depth_bias_units.to_bits() != units.to_bits()
                || st.depth_bias_clamp.to_bits() != clamp.to_bits()
            {
                st.depth_bias_factor = *factor;
                st.depth_bias_units = *units;
                st.depth_bias_clamp = *clamp;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::SetPrimitiveRestart { enable, .. } => {
            if st.prim_restart != *enable {
                st.prim_restart = *enable;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::SetDepthBounds { enable, min, max } => {
            // Only the state changes here; it is recorded into the command buffer before the next draw.
            if st.depth_bounds_enable != *enable
                || st.depth_bounds_min.to_bits() != min.to_bits()
                || st.depth_bounds_max.to_bits() != max.to_bits()
            {
                st.depth_bounds_enable = *enable;
                st.depth_bounds_min = *min;
                st.depth_bounds_max = *max;
                sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
            }
        }
        OvkCmd::BindTransformFeedbackBuffer { index, addr, size } => {
            if sc.tf_vk_active {
                end_rp_locked(sc);
            }
            let idx = *index as usize;
            if idx < 4 {
                st.tf_addr[idx] = *addr;
                st.tf_size[idx] = *size;
            }
        }
        OvkCmd::BeginTransformFeedback { control } => {
            if sc.tf_vk_active {
                end_rp_locked(sc);
            }
            st.tf_active = true;
            st.tf_control = *control;
            sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
        }
        OvkCmd::EndTransformFeedback { control } => {
            let was_active = st.tf_active || sc.tf_vk_active;
            if sc.tf_vk_active && sc.tf_counter_buf == VK_NULL_HANDLE && *control != 0 {
                if let Some((ctrl_pool, ctrl_poff, ctrl_avail)) = find_pool_range_for_gpu(*control) {
                    if (*ctrl_pool).vk_buf == VK_NULL_HANDLE {
                        ensure_pool_vk_buffer(ctrl_pool);
                    }
                    if (*ctrl_pool).vk_buf != VK_NULL_HANDLE && (ctrl_poff & 3) == 0 && ctrl_avail >= 4 {
                        record_pool_shader_write_locked(sc, ctrl_pool, ctrl_poff, 32usize.min(ctrl_avail), false);
                        sc.tf_counter_buf = (*ctrl_pool).vk_buf;
                        sc.tf_counter_off = ctrl_poff as u64;
                    }
                }
            }
            if sc.tf_vk_active || (sc.rp_active && sc.cur_num_colors == 0 && !sc.cur_has_depth) {
                end_rp_locked(sc);
            }
            if was_active && crate::ovk_vk::xfb::enabled() && !sc.cmd.is_null() {
                crate::ovk_vk::xfb::cmd_barrier_tf_write(sc.cmd);
            }
            st.tf_active = false;
            st.tf_control = 0;
            sc.pipe_state_ver = sc.pipe_state_ver.wrapping_add(1);
        }
        OvkCmd::DrawTransformFeedback { mode, control_addr } => {
            if st.render_enable && crate::ovk_vk::xfb::draw_indirect_byte_count_enabled() {
                let stride = (st.streams[0] & 0xFFFF_FFFF) as u32;
                if stride > 0 {
                    flush_ubo_shadow_range(*control_addr, 4);
                    let resolved = if let Some((b, o)) =
                        shader_written_pool_buffer(sc, *control_addr, 4).filter(|&(_, o)| (o & 3) == 0)
                    {
                        Some((b, o))
                    } else if let Some((pool, poff, pavail)) = find_pool_range_for_gpu(*control_addr) {
                        if (*pool).vk_buf == VK_NULL_HANDLE {
                            ensure_pool_vk_buffer(pool);
                        }
                        if (*pool).vk_buf != VK_NULL_HANDLE && (poff & 3) == 0 && pavail >= 4 {
                            if !(*pool).cpu.is_null() && !(*pool).mapped.is_null() {
                                core::ptr::copy_nonoverlapping(
                                    (*pool).cpu.add(poff),
                                    ((*pool).mapped as *mut u8).add(poff),
                                    4,
                                );
                            }
                            Some(((*pool).vk_buf, poff as u64))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some((ctrl_buf, ctrl_off)) = resolved {
                        crate::ovk_vk::depth_bounds::apply_for_draw(sc, st);
                        draw_transform_feedback_locked(sc, st, *mode, ctrl_buf, ctrl_off, stride);
                    }
                }
            }
        }
        OvkCmd::SetTexPoolBase { base } => st.tex_pool_base = *base,
        OvkCmd::SetSampPoolBase { base } => st.samp_pool_base = *base,
        OvkCmd::Downsample { src, dst } => {
            downsample_locked(sc, *src, *dst);
        }
        OvkCmd::ReportValue { val, addr } => {
            sc.pending_reports.push(PendingCounterReport { kind: None, val: *val, counter: 0, addr: *addr });
        }
        OvkCmd::ReportCounter { kind, addr } => {
            let counter = if *kind == NVN_COUNTER_TYPE_TIMESTAMP || *kind == NVN_COUNTER_TYPE_TIMESTAMP_TOP {
                0
            } else {
                NEXT_QUERY_COUNTER.fetch_add(1, Ordering::Relaxed).max(1)
            };
            sc.pending_reports.push(PendingCounterReport { kind: Some(*kind), val: 0, counter, addr: *addr });
        }
        OvkCmd::FenceSync { sync_addr } => {
            if *sync_addr != 0 {
                sc.pending_syncs.push(*sync_addr);
            }
        }
    }
}

unsafe fn replay_ubo_updates(sc: &mut OvkSubmitCtx, cmds: &[OvkCmd], start_addr: u64) -> usize {
    let pool_hit = if !sc.last_ubo_pool.is_null() && start_addr >= sc.last_ubo_base && start_addr < sc.last_ubo_end {
        Some((sc.last_ubo_pool, sc.last_ubo_base, sc.last_ubo_end, sc.last_ubo_cpu))
    } else if let Some((pool, _poff, pavail)) = find_pool_range_for_gpu(start_addr) {
        if !(*pool).cpu.is_null() && pavail > 0 {
            let pbase = (*pool).gpu_base;
            let pend = pbase.saturating_add((*pool).size as u64);
            let pcpu = (*pool).cpu;
            sc.last_ubo_pool = pool;
            sc.last_ubo_base = pbase;
            sc.last_ubo_end = pend;
            sc.last_ubo_cpu = pcpu;
            Some((pool, pbase, pend, pcpu))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((pool, pbase, pend, pcpu)) = pool_hit {
        let (consumed, dirty) = apply_pool_ubo_updates_locked(pbase, pend, pcpu, cmds);
        if let Some((dirty_addr, dirty_sz)) = dirty {
            crate::ovk_vk::draw::invalidate_gpu_written_if_overlaps(sc, dirty_addr, dirty_sz as u64);
            pool_mark_dirty_pages(pool, (dirty_addr - pbase) as usize, dirty_sz);
            crate::ovk_vk::shader_writes::invalidate_interval(&mut sc.synced_cpu_gaps, dirty_addr, dirty_sz as u64);
            crate::ovk_vk::shader_writes::invalidate_interval(&mut sc.validated_gpu_reads, dirty_addr, dirty_sz as u64);
        }
        return consumed;
    }
    let mut avail = 0usize;
    let dp = ovk_cpu_ptr_range(start_addr, &mut avail) as *mut u8;
    if dp.is_null() || avail == 0 {
        return 1;
    }
    let (consumed, dirty) = apply_ubo_updates_locked(start_addr, dp, avail, cmds);
    if let Some((dirty_addr, dirty_sz)) = dirty {
        crate::ovk_vk::draw::invalidate_gpu_written_if_overlaps(sc, dirty_addr, dirty_sz as u64);
        crate::ovk_vk::shader_writes::invalidate_interval(&mut sc.synced_cpu_gaps, dirty_addr, dirty_sz as u64);
        crate::ovk_vk::shader_writes::invalidate_interval(&mut sc.validated_gpu_reads, dirty_addr, dirty_sz as u64);
    }
    consumed
}

#[inline]
fn is_report_only_cmd(cmd: &OvkCmd) -> bool {
    matches!(
        cmd,
        OvkCmd::ReportValue { .. }
            | OvkCmd::ReportCounter { .. }
            | OvkCmd::ResetCounter { .. }
            | OvkCmd::FenceSync { .. }
    )
}

pub(crate) unsafe fn execute_cmdbufs(handles: &[u64]) {
    let active = OVK_VK.lock().active;
    if !active || DEVICE_LOST.load(core::sync::atomic::Ordering::Acquire) || handles.is_empty() {
        return;
    }
    if !is_res_ready() && !init_resources() {
        return;
    }
    crate::ovk_nvn::device::vwatch_step(false);

    let mut resolved = alloc::vec::Vec::with_capacity(handles.len());
    for &h in handles {
        if let Some(cmds) = resolve_recorded_cmds(h) {
            resolved.push(cmds);
        }
    }
    let can_bypass_slot = !crate::ovk_vk::cmd_capture::is_armed()
        && !crate::ovk_vk::cmd_capture::pass_dump_active()
        && !crate::ovk_vk::cmd_capture::watch_active()
        && !crate::ovk_vk::hang_batch::enabled()
        && resolved.iter().all(|cmds| cmds.iter().all(is_report_only_cmd));
    let use_async = crate::ovk_vk::async_queue::is_running()
        && !crate::ovk_vk::async_queue::on_async_queue_thread()
        && !crate::ovk_vk::core::GPU_SYNC.load(Ordering::Relaxed)
        && !crate::ovk_vk::cmd_capture::is_armed()
        && !crate::ovk_vk::cmd_capture::pass_dump_active()
        && !crate::ovk_vk::cmd_capture::watch_active()
        && !crate::ovk_vk::hang_batch::enabled()
        && !crate::ovk_vk::gpu_prof::is_active()
        && !crate::ovk_vk::diag_frame::is_capturing();
    if use_async {
        let _ = crate::ovk_vk::async_queue::enqueue_submit(handles.to_vec(), resolved, can_bypass_slot);
        return;
    }
    crate::ovk_vk::async_queue::drain();
    if can_bypass_slot {
        submit_report_only_resolved(&resolved, true);
        return;
    }

    let t0 = arm_get_system_tick();
    let batch_idx = PROF_BATCHES.fetch_add(1, Ordering::Relaxed);
    let prof_sample = batch_idx.is_multiple_of(17);
    work_lock();
    let wait_t0 = if prof_sample { arm_get_system_tick() } else { 0 };
    let slot = work_acquire_slot_unlocked();
    let prof_wait = if prof_sample { arm_get_system_tick().saturating_sub(wait_t0) } else { 0 };
    let guard = kanso_shims_tls_enter();
    let mut ctx = ExecCmdbufsCtx {
        handles_ptr: handles.as_ptr(),
        handles_len: handles.len(),
        resolved_ptr: resolved.as_ptr(),
        resolved_len: resolved.len(),
        slot,
        batch_idx,
        prof_sample,
        prof_wait,
    };
    crate::svc::kanso_call_on_big_stack(execute_cmdbufs_big_stack_trampoline, &mut ctx as *mut _ as *mut c_void);
    kanso_shims_tls_exit(guard);
    work_unlock();
    let freq = arm_get_system_tick_freq().max(1);
    if let Some(us) = arm_get_system_tick().saturating_sub(t0).saturating_mul(1_000_000).checked_div(freq) {
        toast_record_exec_us(us);
    }
}

unsafe fn submit_report_only_resolved(resolved: &[alloc::sync::Arc<alloc::vec::Vec<OvkCmd>>], need_tls: bool) {
    let mut reports = alloc::vec::Vec::new();
    let mut syncs = alloc::vec::Vec::new();
    for cmds in resolved {
        for c in cmds.iter() {
            match *c {
                OvkCmd::ReportValue { val, addr } => {
                    reports.push(PendingCounterReport { kind: None, val, counter: 0, addr });
                }
                OvkCmd::ReportCounter { kind, addr } => {
                    let counter = if kind == NVN_COUNTER_TYPE_TIMESTAMP || kind == NVN_COUNTER_TYPE_TIMESTAMP_TOP {
                        0
                    } else {
                        NEXT_QUERY_COUNTER.fetch_add(1, Ordering::Relaxed).max(1)
                    };
                    reports.push(PendingCounterReport { kind: Some(kind), val: 0, counter, addr });
                }
                OvkCmd::FenceSync { sync_addr } => {
                    if sync_addr != 0 {
                        syncs.push(sync_addr);
                    }
                }
                _ => {}
            }
        }
    }
    work_lock();
    if need_tls {
        let guard = kanso_shims_tls_enter();
        crate::ovk_vk::core::submit_reports_without_slot_unlocked(reports);
        crate::ovk_vk::core::bind_syncs_without_slot_unlocked(&syncs);
        kanso_shims_tls_exit(guard);
    } else {
        crate::ovk_vk::core::submit_reports_without_slot_unlocked(reports);
        crate::ovk_vk::core::bind_syncs_without_slot_unlocked(&syncs);
    }
    work_unlock();
}

/// Runs a previously resolved command-buffer batch on the dedicated async queue worker thread
/// (native host TLS and 1 MiB stack — skips `SHIM_LOCK` and `kanso_call_on_big_stack`).
pub(crate) unsafe fn execute_cmdbufs_on_worker(
    handles: &[u64],
    resolved: &[alloc::sync::Arc<alloc::vec::Vec<OvkCmd>>],
    is_report_only: bool,
) {
    if is_report_only {
        submit_report_only_resolved(resolved, false);
        return;
    }
    let t0 = arm_get_system_tick();
    let batch_idx = PROF_BATCHES.fetch_add(1, Ordering::Relaxed);
    let prof_sample = batch_idx.is_multiple_of(17);
    work_lock();
    let wait_t0 = if prof_sample { arm_get_system_tick() } else { 0 };
    let slot = work_acquire_slot_unlocked();
    let prof_wait = if prof_sample { arm_get_system_tick().saturating_sub(wait_t0) } else { 0 };
    execute_cmdbufs_locked(handles, resolved, slot, batch_idx, prof_sample, prof_wait);
    work_unlock();
    let freq = arm_get_system_tick_freq().max(1);
    if let Some(us) = arm_get_system_tick().saturating_sub(t0).saturating_mul(1_000_000).checked_div(freq) {
        toast_record_exec_us(us);
    }
}

#[repr(C)]
struct ExecCmdbufsCtx {
    handles_ptr: *const u64,
    handles_len: usize,
    resolved_ptr: *const alloc::sync::Arc<alloc::vec::Vec<OvkCmd>>,
    resolved_len: usize,
    slot: usize,
    batch_idx: u32,
    prof_sample: bool,
    prof_wait: u64,
}

unsafe extern "C" fn execute_cmdbufs_big_stack_trampoline(p: *mut c_void) {
    let ctx = &*(p as *const ExecCmdbufsCtx);
    let handles = core::slice::from_raw_parts(ctx.handles_ptr, ctx.handles_len);
    let resolved = core::slice::from_raw_parts(ctx.resolved_ptr, ctx.resolved_len);
    execute_cmdbufs_locked(handles, resolved, ctx.slot, ctx.batch_idx, ctx.prof_sample, ctx.prof_wait);
}

#[inline(never)]
unsafe fn execute_cmdbufs_locked(
    handles: &[u64],
    resolved: &[alloc::sync::Arc<alloc::vec::Vec<OvkCmd>>],
    slot: usize,
    batch_idx: u32,
    prof_sample: bool,
    prof_wait: u64,
) {
    {
        static FIRST_EXEC: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
        if !FIRST_EXEC.swap(true, core::sync::atomic::Ordering::Relaxed) {
            log_rust_locked(format_args!("[ouncevk] first execute_cmdbufs n={}", handles.len()));
        }
    }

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
        depth_mode,
        window_origin_mode,
        flip_y,
        has_robust_buffer_access2,
        mut desc_cache,
        mut slot_desc_epoch,
        mut slot_desc_handle_seq,
        mut slot_desc_alloc_count,
        mut lookups,
        mut replay_state,
    ) = {
        let mut vk = OVK_VK.lock();
        let st = vk.replay.take().unwrap_or_else(new_boxed_replay_state);
        let dc = vk.slots[slot].desc_cache.take().unwrap_or_else(|| alloc::boxed::Box::new(DescSetCache::new()));
        let lk = vk.batch_lookups.take().unwrap_or_else(|| alloc::boxed::Box::new(BatchLookups::new()));
        (
            vk.dev,
            vk.slots[slot].desc_pool,
            vk.empty_dsl,
            vk.dummy_buf,
            vk.support_buf,
            vk.dummy_view,
            vk.dummy_sampler,
            vk.dummy_storage_view,
            vk.dummy_texel_view,
            vk.phys_props.limits.minStorageBufferOffsetAlignment.max(16),
            vk.depth_mode,
            vk.window_origin_mode,
            vk.cfg.pack.flip_y,
            vk.has_robust_buffer_access2,
            dc,
            vk.slots[slot].desc_epoch,
            vk.slots[slot].desc_handle_seq,
            vk.slots[slot].desc_alloc_count,
            lk,
            st,
        )
    };
    let cur_epoch = current_desc_epoch();
    let cur_hseq = current_desc_handle_seq();
    let mut need_full_reset = slot_desc_epoch != cur_epoch
        || slot_desc_alloc_count > 12_000
        || desc_cache.pool.len() + 1024 > DESC_CACHE_POOL_CAP;
    if !need_full_reset && slot_desc_handle_seq != cur_hseq {
        let mut dead = [0u64; 512];
        if let Some((n, new_hseq)) = collect_destroyed_desc_handles(slot_desc_handle_seq, &mut dead) {
            if n > 0 {
                let removed = desc_cache.invalidate_handles(&dead[..n]);
                PROF_DSET_INVAL_SETS.fetch_add(removed as u32, Ordering::Relaxed);
            }
            slot_desc_handle_seq = new_hseq;
        } else {
            need_full_reset = true;
        }
    }
    if desc_pool != VK_NULL_HANDLE && need_full_reset {
        vkResetDescriptorPool(dev, desc_pool, 0);
        desc_cache.reset();
        slot_desc_epoch = cur_epoch;
        slot_desc_handle_seq = cur_hseq;
        slot_desc_alloc_count = 0;
        PROF_DSET_FULL_RESETS.fetch_add(1, Ordering::Relaxed);
    }
    lookups.reset_batch(
        current_persistent_buf_epoch(),
        crate::ovk_vk::pipe::current_pipe_cache_epoch(),
        crate::ovk_nvn::current_tex_slot_epoch(),
        crate::ovk_nvn::current_prog_table_epoch(),
    );
    lookups.sync_cached_pool_epoch(crate::ovk_vk::core::current_cached_pool_epoch());
    let cmd = begin_work_cmd_locked(slot);

    let mut sc = OvkSubmitCtx {
        slot,
        cmd,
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
        depth_mode,
        window_origin_mode,
        flip_y,
        has_robust_buffer_access2,
        upload_buf: upload_buf_handle(),
        upload_ptr: upload_ptr_base(),
        desc_cache: Some(desc_cache),
        desc_epoch: slot_desc_epoch,
        desc_handle_seq: slot_desc_handle_seq,
        desc_alloc_count: slot_desc_alloc_count,
        lookups: Some(lookups),
        batch_gen: current_batch_gen(),
        prof_sample,
        prof_wait,
        ..OvkSubmitCtx::default()
    };

    // Batch capture (`cmd_capture`): one relaxed atomic load unless `sdmc:/kanso/capture_cmds` armed it.
    let cap_ctl = crate::ovk_vk::cmd_capture::before_replay_locked(handles, &replay_state);
    // A batch that was just captured also writes the render targets of each pass (a diagnosis mode).
    let dump_passes = crate::ovk_vk::cmd_capture::pass_dump_active();
    let trace = crate::ovk_vk::hang_batch::enabled();

    progress::batch_begin(resolved.len());
    let mut cmd_done: u32 = 0;
    for cmds in resolved {
        {
            progress::buffer(cmds.len());
            let mut remaining = cmds.as_slice();
            while let Some(c) = remaining.first() {
                if (cmd_done & 255) == 0 {
                    progress::command(c.name(), sc.draw_count);
                    progress::set_commands_done(cmd_done);
                }
                if trace {
                    crate::ovk_vk::hang_batch::note_detail(format_args!("command {}", c.name()));
                }
                if dump_passes {
                    crate::ovk_vk::cmd_capture::pass_dump_cmd_locked(&mut sc, &replay_state, c);
                }
                let consumed = match c {
                    OvkCmd::UpdateUbo { dst_addr, .. } if !dump_passes && !trace => {
                        let ubo_t0 = if sc.prof_sample { arm_get_system_tick() } else { 0 };
                        let n = replay_ubo_updates(&mut sc, remaining, *dst_addr);
                        if sc.prof_sample {
                            sc.prof_ubo_upd += arm_get_system_tick().saturating_sub(ubo_t0);
                        }
                        n
                    }
                    _ => {
                        replay_one_cmd_locked(&mut sc, &mut *replay_state, c);
                        1
                    }
                };
                remaining = &remaining[consumed..];
                cmd_done = cmd_done.saturating_add(consumed as u32);
            }
            progress::set_commands_done(cmd_done);
        }
    }
    end_rp_locked(&mut sc);
    if dump_passes {
        crate::ovk_vk::cmd_capture::pass_dump_end_locked(&mut sc, &replay_state);
        // After the batch: the textures it sampled, as the GPU has them now.
        crate::ovk_vk::cmd_capture::readback_asked_locked(&mut sc);
    }
    if crate::ovk_vk::cmd_capture::watch_active() {
        crate::ovk_vk::cmd_capture::watch_locked(&mut sc);
    }
    flush_ubo_upload_acc(&mut sc);
    flush_ubo_shadows();
    let sub_t0 = if sc.prof_sample { arm_get_system_tick() } else { 0 };
    let _ = submit_work_slot_async_locked(&mut sc);
    if sc.prof_sample {
        sc.prof_submit = arm_get_system_tick().saturating_sub(sub_t0);
    }
    let batch_ms = progress::batch_end();
    if batch_ms >= 1000 {
        log_rust_locked(format_args!(
            "[ouncevk] slow batch: {batch_ms}ms draws={} flushes={} | {}",
            sc.draw_count,
            sc.flush_count,
            progress::snapshot()
        ));
    }
    let draws_tot = TOTAL_DRAWS.fetch_add(sc.draw_count as u64, Ordering::Relaxed) + sc.draw_count as u64;
    let disps_tot = TOTAL_DISPATCHES.fetch_add(sc.dispatch_count as u64, Ordering::Relaxed) + sc.dispatch_count as u64;

    let returned_desc_cache = sc.desc_cache.take();
    let returned_lookups = sc.lookups.take();
    let (subs, pres, dm, org) = {
        let mut vk = OVK_VK.lock();
        vk.replay = Some(replay_state);
        vk.batch_lookups = returned_lookups;
        vk.slots[slot].desc_cache = returned_desc_cache;
        vk.slots[slot].desc_epoch = sc.desc_epoch;
        vk.slots[slot].desc_handle_seq = sc.desc_handle_seq;
        vk.slots[slot].desc_alloc_count = sc.desc_alloc_count;
        vk.submit_seq = vk.submit_seq.max(1);
        (vk.submit_seq, vk.frame_count, vk.depth_mode, vk.window_origin_mode)
    };
    crate::ovk_vk::cmd_capture::after_replay_locked(cap_ctl, pres);

    PROF_DSET_L1_SKIP.fetch_add(sc.stat_dset_l1_skip, Ordering::Relaxed);
    PROF_DSET_L1_DYN.fetch_add(sc.stat_dset_l1_dyn, Ordering::Relaxed);
    PROF_DSET_L2_HIT.fetch_add(sc.stat_dset_l2_hit, Ordering::Relaxed);
    PROF_DSET_ALLOC.fetch_add(sc.stat_dset_alloc, Ordering::Relaxed);
    crate::ovk_vk::core::add_ubo_shadow_hits(sc.stat_ubo_sh_hit);
    crate::ovk_vk::core::add_ubo_shadow_misses(sc.stat_ubo_sh_miss);
    if sc.prof_sample {
        PROF_SAMPLES.fetch_add(1, Ordering::Relaxed);
        PROF_WAIT.fetch_add(sc.prof_wait, Ordering::Relaxed);
        PROF_UBO_UPD.fetch_add(sc.prof_ubo_upd, Ordering::Relaxed);
        PROF_TEX_SYNC.fetch_add(sc.prof_tex_sync, Ordering::Relaxed);
        PROF_PIPE.fetch_add(sc.prof_pipe, Ordering::Relaxed);
        PROF_DYN_STATE.fetch_add(sc.prof_dyn_state, Ordering::Relaxed);
        PROF_DESC_RES.fetch_add(sc.prof_desc_res, Ordering::Relaxed);
        PROF_DESC_UBO.fetch_add(sc.prof_desc_ubo, Ordering::Relaxed);
        PROF_DESC_SSBO.fetch_add(sc.prof_desc_ssbo, Ordering::Relaxed);
        PROF_DESC_TEX.fetch_add(sc.prof_desc_tex, Ordering::Relaxed);
        PROF_DESC_VK.fetch_add(sc.prof_desc_vk, Ordering::Relaxed);
        PROF_VTX_DRAW.fetch_add(sc.prof_vtx_draw, Ordering::Relaxed);
        PROF_SUBMIT.fetch_add(sc.prof_submit, Ordering::Relaxed);
    }

    let freq = arm_get_system_tick_freq().max(1);
    if (batch_idx + 1).is_multiple_of(320) {
        let n_samp = PROF_SAMPLES.swap(0, Ordering::Relaxed).max(1);
        let t_wait = PROF_WAIT.swap(0, Ordering::Relaxed);
        let t_ubo = PROF_UBO_UPD.swap(0, Ordering::Relaxed);
        let t_tex = PROF_TEX_SYNC.swap(0, Ordering::Relaxed);
        let t_pipe = PROF_PIPE.swap(0, Ordering::Relaxed);
        let t_dyn = PROF_DYN_STATE.swap(0, Ordering::Relaxed);
        let t_dres = PROF_DESC_RES.swap(0, Ordering::Relaxed);
        let t_dubo = PROF_DESC_UBO.swap(0, Ordering::Relaxed);
        let t_dssbo = PROF_DESC_SSBO.swap(0, Ordering::Relaxed);
        let t_dtex = PROF_DESC_TEX.swap(0, Ordering::Relaxed);
        let t_dvk = PROF_DESC_VK.swap(0, Ordering::Relaxed);
        let t_draw = PROF_VTX_DRAW.swap(0, Ordering::Relaxed);
        let t_sub = PROF_SUBMIT.swap(0, Ordering::Relaxed);
        let l1_skip = PROF_DSET_L1_SKIP.swap(0, Ordering::Relaxed) / 320;
        let l1_dyn = PROF_DSET_L1_DYN.swap(0, Ordering::Relaxed) / 320;
        let l2_hit = PROF_DSET_L2_HIT.swap(0, Ordering::Relaxed) / 320;
        let d_alloc = PROF_DSET_ALLOC.swap(0, Ordering::Relaxed) / 320;
        let d_resets = PROF_DSET_FULL_RESETS.swap(0, Ordering::Relaxed);
        let d_invals = PROF_DSET_INVAL_SETS.swap(0, Ordering::Relaxed);
        let (sh_hit, sh_miss) = take_ubo_shadow_stats();
        let (gpu_ticks, gpu_n, rep_v, rep_ts, rep_imm) = take_gpu_report_stats();
        let gpu_us = if gpu_n > 0 { gpu_ticks.saturating_mul(1_000_000) / (u64::from(gpu_n) * freq) } else { 0 };
        let us_per = |ticks: u64| ticks.saturating_mul(1_000_000) / (u64::from(n_samp) * freq);
        let (w_ms, u_ms, tx_ms, p_ms, dy_ms, dr_ms, du_ms, ds_ms, dt_ms, dv_ms, v_ms, s_ms) = (
            us_per(t_wait),
            us_per(t_ubo),
            us_per(t_tex),
            us_per(t_pipe),
            us_per(t_dyn),
            us_per(t_dres),
            us_per(t_dubo),
            us_per(t_dssbo),
            us_per(t_dtex),
            us_per(t_dvk),
            us_per(t_draw),
            us_per(t_sub),
        );
        let gpu_wr = GPU_WRITTEN_SSBOS_LEN.load(Ordering::Relaxed);
        log_rust_nosync(format_args!(
            "[ouncevk] exec profile (n={}): wait={}.{:02}ms ubo_upd={}.{:02}ms tex_sync={}.{:02}ms pipe={}.{:02}ms dyn={}.{:02}ms desc_res={}.{:02}ms(u={}.{:02} s={}.{:02} t={}.{:02}) desc_vk={}.{:02}ms vtx_draw={}.{:02}ms sub={}.{:02}ms | dset l1_skip={} l1_dyn={} l2_hit={} alloc={} rst={}/{} | ubo_sh hit={} miss={} | gpu={}.{:02}ms gpu_wr={} rep={}/{}/{}",
            n_samp,
            w_ms / 1000, (w_ms % 1000) / 10,
            u_ms / 1000, (u_ms % 1000) / 10,
            tx_ms / 1000, (tx_ms % 1000) / 10,
            p_ms / 1000, (p_ms % 1000) / 10,
            dy_ms / 1000, (dy_ms % 1000) / 10,
            dr_ms / 1000, (dr_ms % 1000) / 10,
            du_ms / 1000, (du_ms % 1000) / 10,
            ds_ms / 1000, (ds_ms % 1000) / 10,
            dt_ms / 1000, (dt_ms % 1000) / 10,
            dv_ms / 1000, (dv_ms % 1000) / 10,
            v_ms / 1000, (v_ms % 1000) / 10,
            s_ms / 1000, (s_ms % 1000) / 10,
            l1_skip, l1_dyn, l2_hit, d_alloc, d_resets, d_invals,
            sh_hit / 320, sh_miss / 320,
            gpu_us / 1000, (gpu_us % 1000) / 10,
            gpu_wr,
            rep_v, rep_ts, rep_imm
        ));
    }
    if matches!(subs, 50 | 150 | 400 | 1500 | 4000) {
        log_rust_locked(format_args!(
            "[ouncevk] submit heartbeat seq={} presents={} draws={} disp={} copy={} clr={} rt={} max_binds={} max_rt={} texel_b={} ro_depth={} sup_b={} gpipe_err={} cpipe_err={} dm={} org={}",
            subs,
            pres,
            draws_tot,
            disps_tot,
            TOTAL_COPIES.load(Ordering::Relaxed),
            TOTAL_CLEARS.load(Ordering::Relaxed),
            TOTAL_RTS.load(Ordering::Relaxed),
            max_shader_binds_seen(),
            MAX_RT_COLORS.load(Ordering::Relaxed),
            texel_buf_draws_seen(),
            ro_depth_sample_draws_seen(),
            support_buf_binds_seen(),
            gfx_pipe_err_count(),
            comp_pipe_err_count(),
            dm,
            org,
        ));
    }
    let _ = flush_work_cmd_locked;
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanso_vk::nvn_shadow::NvnCopyRegion;

    fn zero_reg() -> NvnCopyRegion {
        NvnCopyRegion { xoffset: 0, yoffset: 0, zoffset: 0, width: 0, height: 0, depth: 0 }
    }

    #[test]
    fn plan_copy_tex_to_tex_handles_1d_array_cube_and_3d_targets() {
        // 1D (target 0) with 0-dim fallback
        let t1d = OunceTexture { target: 0, width: 128, height: 1, depth: 1, ..OunceTexture::default() };
        let p1d = plan_copy_tex_to_tex(&t1d, &t1d, &zero_reg(), &zero_reg(), 0, 0, 0);
        assert_eq!(p1d.extent, [128, 1, 1]);
        assert_eq!(p1d.src_offset, [0, 0, 0]);
        assert_eq!(p1d.src_base_layer, 0);
        assert_eq!(p1d.layer_count, 1);

        // 1D_ARRAY (target 3): height holds layer count, Vulkan extent.height MUST be 1
        let t1da = OunceTexture { target: 3, width: 64, height: 8, depth: 1, ..OunceTexture::default() };
        let mut sreg = zero_reg();
        sreg.yoffset = 2;
        let mut dreg = zero_reg();
        dreg.yoffset = 3;
        let p1da = plan_copy_tex_to_tex(&t1da, &t1da, &sreg, &dreg, 0, 0, 0);
        assert_eq!(p1da.extent, [64, 1, 1]);
        assert_eq!(p1da.src_offset, [0, 0, 0]);
        assert_eq!(p1da.dst_offset, [0, 0, 0]);
        assert_eq!(p1da.src_base_layer, 2);
        assert_eq!(p1da.dst_base_layer, 3);
        assert_eq!(p1da.layer_count, 5); // clamped by dst_avail = 8 - 3

        // 2D_ARRAY (target 4) with 0-dim fallback copies all layers with depth=1
        let t2da = OunceTexture { target: 4, width: 32, height: 16, depth: 6, ..OunceTexture::default() };
        let mut reg2da = zero_reg();
        reg2da.zoffset = 1;
        let p2da = plan_copy_tex_to_tex(&t2da, &t2da, &reg2da, &zero_reg(), 0, 0, 0);
        assert_eq!(p2da.extent, [32, 16, 1]);
        assert_eq!(p2da.src_offset, [0, 0, 0]);
        assert_eq!(p2da.src_base_layer, 1);
        assert_eq!(p2da.dst_base_layer, 0);
        assert_eq!(p2da.layer_count, 5);

        // CUBE (target 8) with 0-dim fallback copies 6 faces with depth=1
        let tcube = OunceTexture { target: 8, width: 64, height: 64, depth: 1, ..OunceTexture::default() };
        let pcube = plan_copy_tex_to_tex(&tcube, &tcube, &zero_reg(), &zero_reg(), 0, 0, 0);
        assert_eq!(pcube.extent, [64, 64, 1]);
        assert_eq!(pcube.layer_count, 6);

        // CUBE_ARRAY (target 9) with 0-dim fallback copies all cube-faces with depth=1
        let tcubea = OunceTexture { target: 9, width: 64, height: 64, depth: 12, ..OunceTexture::default() };
        let pcubea = plan_copy_tex_to_tex(&tcubea, &tcubea, &zero_reg(), &zero_reg(), 0, 0, 0);
        assert_eq!(pcubea.extent, [64, 64, 1]);
        assert_eq!(pcubea.layer_count, 12);

        // 3D (target 2) with 0-dim fallback copies full depth with layerCount=1 and baseArrayLayer=0
        let t3d = OunceTexture { target: 2, width: 32, height: 32, depth: 32, ..OunceTexture::default() };
        let mut reg3d = zero_reg();
        reg3d.zoffset = 4;
        let p3d = plan_copy_tex_to_tex(&t3d, &t3d, &reg3d, &zero_reg(), 0, 0, 0);
        // From z 4 only 28 slices are inside the source.
        assert_eq!(p3d.extent, [32, 32, 28]);
        assert_eq!(p3d.src_offset, [0, 0, 4]);
        assert_eq!(p3d.src_base_layer, 0);
        assert_eq!(p3d.dst_base_layer, 0);
        assert_eq!(p3d.layer_count, 1);
    }

    #[test]
    fn clear_tex_region_base_layer_handles_1d_array_fallback() {
        let mut r1d_y = kanso_vk::nvn_shadow::NvnCopyRegion::default();
        r1d_y.yoffset = 2;
        r1d_y.zoffset = 0;
        assert_eq!(region_base_layer(3, &r1d_y), 2);

        let mut r1d_z = kanso_vk::nvn_shadow::NvnCopyRegion::default();
        r1d_z.yoffset = 2;
        r1d_z.zoffset = 4;
        assert_eq!(region_base_layer(3, &r1d_z), 4);

        assert_eq!(region_base_layer(2, &r1d_z), 0);

        let mut r2da = kanso_vk::nvn_shadow::NvnCopyRegion::default();
        r2da.yoffset = 5;
        r2da.zoffset = 3;
        assert_eq!(region_base_layer(4, &r2da), 3);
    }

    #[test]
    fn uniform_chunks_stop_at_commands_and_mapping_boundaries_and_coalesce_within_pool() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let base = 0x12_3456_0000;
        let mut cpu = [0u8; 260];
        let mut cmds = kanso_vk::cmd_ir::chunk_ubo_updates(base, 0, &[1; 144]);
        cmds.push(OvkCmd::SetRenderEnable { enable: true });
        cmds.extend(kanso_vk::cmd_ir::iter_ubo_updates(base, 144, &[2; 12]));
        cmds.extend(kanso_vk::cmd_ir::iter_ubo_updates(base, 192, &[3; 68]));
        let tables = &crate::ovk_nvn::NVN_TABLES;
        tables.lock().pools.push(alloc::boxed::Box::new(crate::ovk_types::OuncePool {
            in_use: true,
            cpu: cpu.as_mut_ptr(),
            size: 256,
            gpu_base: base,
            ..crate::ovk_types::OuncePool::default()
        }));
        let mut sc = OvkSubmitCtx::default();
        let consumed = unsafe {
            [
                replay_ubo_updates(&mut sc, &cmds, base),
                replay_ubo_updates(&mut sc, &cmds[4..], base + 144),
                replay_ubo_updates(&mut sc, &cmds[6..], base + 256),
            ]
        };
        tables.lock().pools.retain(|p| p.gpu_base != base);
        assert_eq!(consumed, [3, 2, 1]);
        assert_eq!(cpu[..144], [1; 144]);
        assert_eq!(cpu[144..156], [2; 12]);
        assert_eq!(cpu[156..192], [0; 36]);
        assert_eq!(cpu[192..256], [3; 64]);
        assert_eq!(cpu[256..], [0; 4]);
    }

    #[test]
    fn replay_render_enable_conditional_and_pipeline_state_cmds() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut sc = OvkSubmitCtx::default();
        let mut st = OvkReplayState::new();
        assert!(st.render_enable);

        let mut pool_cpu = [0u8; 256];
        let mut pool_mapped = [0u8; 256];
        // offset 0..8: zero u64; offset 8..16: nonzero u64 (42); offset 16..32: [10, 2, 4, 1] u32
        pool_cpu[8..16].copy_from_slice(&42u64.to_le_bytes());
        for (i, w) in [10u32, 2, 4, 1].iter().enumerate() {
            pool_cpu[16 + i * 4..20 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        // In mapped GPU buffer, put [99, 3, 8, 2] at offset 32..48
        for (i, w) in [99u32, 3, 8, 2].iter().enumerate() {
            pool_mapped[32 + i * 4..36 + i * 4].copy_from_slice(&w.to_le_bytes());
        }

        let pool_key = 0x7777_8888u64;
        let gpu_base = 0xA_0000_0000u64;
        unsafe {
            {
                let mut tbl = crate::ovk_nvn::NVN_TABLES.lock();
                tbl.pools.push(alloc::boxed::Box::new(crate::ovk_types::OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    cpu: pool_cpu.as_mut_ptr(),
                    size: pool_cpu.len(),
                    gpu_base,
                    mapped: pool_mapped.as_mut_ptr() as *mut c_void,
                    ..crate::ovk_types::OuncePool::default()
                }));
            }
            {
                let mut vk = OVK_VK.lock();
                vk.gpu_written_ssbos
                    .push(crate::ovk_vk::shader_writes::GpuWrittenRange::without_cpu(gpu_base + 32, 16));
            }

            // SetRenderEnable(false) disables rendering and skips draws
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnable { enable: false });
            assert!(!st.render_enable);
            replay_one_cmd_locked(
                &mut sc,
                &mut st,
                &OvkCmd::DrawArrays { mode: 4, first: 0, count: 3, base_inst: 0, inst_count: 1 },
            );
            assert_eq!(sc.draw_count, 0);

            // Pair layout for NVN_CONDITIONAL_RENDER_MODE (32 bytes = two NVNcounterData structs):
            // eq_addr (+64): counter[0].counter == 42, counter[1].counter == 42 (timestamps differ)
            // neq_addr (+96): counter[0].counter == 1, counter[1].counter == 0
            // lazy_addr (+128): counter[0].counter == 1, counter[1].counter == 0
            let eq_addr = gpu_base + 64;
            let neq_addr = gpu_base + 96;
            let lazy_addr = gpu_base + 128;
            let occ_addr = gpu_base + 160;
            pool_cpu[64..72].copy_from_slice(&42u64.to_le_bytes());
            pool_cpu[72..80].copy_from_slice(&111u64.to_le_bytes());
            pool_cpu[80..88].copy_from_slice(&42u64.to_le_bytes());
            pool_cpu[88..96].copy_from_slice(&222u64.to_le_bytes());
            pool_cpu[96..104].copy_from_slice(&1u64.to_le_bytes());
            pool_cpu[128..136].copy_from_slice(&1u64.to_le_bytes());

            // Unmapped / zero address falls back to render_enable = true
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 0, addr: 0 });
            assert!(st.render_enable);

            // mode == 0 (RENDER_IF_EQUAL): renders iff counters[0].counter == counters[1].counter
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 0, addr: eq_addr });
            assert!(st.render_enable);
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 0, addr: neq_addr });
            assert!(!st.render_enable);

            // mode == 1 (RENDER_IF_NOT_EQUAL): renders iff counters[0].counter != counters[1].counter
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: neq_addr });
            assert!(st.render_enable);
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: eq_addr });
            assert!(!st.render_enable);

            // ResetCounter and rasterizer/IA state cmds
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::ResetCounter { kind: 1 });
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRasterizerDiscard { discard: true });
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetDepthClamp { enable: true });
            replay_one_cmd_locked(
                &mut sc,
                &mut st,
                &OvkCmd::SetPolygonOffsetClamp { factor: 2.0, units: -1.0, clamp: 0.5 },
            );
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetPrimitiveRestart { enable: true, index: 0xFFFF });
            assert!(st.rasterizer_discard);
            assert!(st.depth_clamp);
            assert_eq!(st.depth_bias_factor, 2.0);
            assert_eq!(st.depth_bias_units, -1.0);
            assert_eq!(st.depth_bias_clamp, 0.5);
            assert!(st.prim_restart);

            // read_gpu_words reads CPU pool when not GPU-written, and mapped pool when in gpu_written_ssbos
            assert_eq!(read_gpu_words::<4>(gpu_base + 16), Some([10, 2, 4, 1]));
            assert_eq!(read_gpu_words::<4>(gpu_base + 32), Some([99, 3, 8, 2]));
            assert_eq!(read_gpu_words::<4>(0), None);

            // In-batch conditional-clear-on-first-use sequence (agl / ACNH pattern):
            // 1) Before first use counters[0]=1 != counters[1]=0 -> mode 1 enables clear; ReportCounter(TIMESTAMP_TOP) writes c0=0.
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: lazy_addr });
            assert!(st.render_enable);
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::ReportCounter { kind: 16, addr: lazy_addr });
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnable { enable: true });
            assert!(st.render_enable);

            // 2) Second pass in same batch sees pending ReportCounter (c0=0 == c1=0) without waiting for fence.
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: lazy_addr });
            assert!(!st.render_enable);

            // 3) ClearColor & ClearDepth are skipped when render_enable is false.
            let clears_before = TOTAL_CLEARS.load(Ordering::Relaxed);
            replay_one_cmd_locked(
                &mut sc,
                &mut st,
                &OvkCmd::ClearColor { idx: 0, mask: 0xF, is_int: false, rgba: [0.0; 4], u32_val: [0; 4] },
            );
            replay_one_cmd_locked(
                &mut sc,
                &mut st,
                &OvkCmd::ClearDepth { depth: 1.0, depth_mask: true, stencil: 0, stencil_mask: 0xFF },
            );
            assert_eq!(TOTAL_CLEARS.load(Ordering::Relaxed), clears_before);

            // 4) mode 0 sees c0=0 == c1=0 -> enabled.
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 0, addr: lazy_addr });
            assert!(st.render_enable);

            // 5) Occlusion query pair (SAMPLES_PASSED=1) produces distinct counters so c0 != c1.
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::ReportCounter { kind: 1, addr: occ_addr });
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::ReportCounter { kind: 1, addr: occ_addr + 16 });
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: occ_addr });
            assert!(st.render_enable);
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 0, addr: occ_addr });
            assert!(!st.render_enable);

            // 6) ReportValue overrides pending report; ClearBuf prunes it and resets guest RAM to equal zeros.
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::ReportValue { val: 7, addr: lazy_addr });
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: lazy_addr });
            assert!(st.render_enable);
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::ClearBuf { addr: lazy_addr, size: 32, val: 0 });
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: lazy_addr });
            assert!(!st.render_enable);

            // 7) CopyBufToBuf also prunes overwritten pending reports and restores unequal [1, 0] from neq_addr.
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::ReportCounter { kind: 16, addr: lazy_addr });
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: lazy_addr });
            assert!(!st.render_enable);
            replay_one_cmd_locked(
                &mut sc,
                &mut st,
                &OvkCmd::CopyBufToBuf { src_addr: neq_addr, dst_addr: lazy_addr, size: 32, flags: 0 },
            );
            replay_one_cmd_locked(&mut sc, &mut st, &OvkCmd::SetRenderEnableConditional { mode: 1, addr: lazy_addr });
            assert!(st.render_enable);

            OVK_VK.lock().gpu_written_ssbos.retain(|r| r.addr != gpu_base + 32);
            crate::ovk_nvn::NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn region_layer_count_handles_cube_single_all_and_2d_3d() {
        let one_face = kanso_vk::nvn_shadow::NvnCopyRegion { zoffset: 2, depth: 1, ..Default::default() };
        assert_eq!(region_layer_count(8, 6, 2, &one_face, true), 1);
        assert_eq!(region_layer_count(8, 6, 2, &one_face, false), 1);

        let unset = kanso_vk::nvn_shadow::NvnCopyRegion { zoffset: 1, depth: 0, ..Default::default() };
        assert_eq!(region_layer_count(8, 6, 1, &unset, true), 5);
        assert_eq!(region_layer_count(8, 6, 1, &unset, false), 1);

        let clamped = kanso_vk::nvn_shadow::NvnCopyRegion { zoffset: 4, depth: 6, ..Default::default() };
        assert_eq!(region_layer_count(8, 6, 4, &clamped, true), 2);

        // 2D and 3D always resolve to layer_count = 1.
        assert_eq!(region_layer_count(1, 1, 0, &clamped, true), 1);
        assert_eq!(region_layer_count(2, 1, 0, &clamped, true), 1);
    }

    #[test]
    fn can_clear_image_outside_rp_checks_rp_type_samples_and_full_mip_rect() {
        assert!(can_clear_image_outside_rp(false, false, 1, 0, 0, 1152, 648, 1152, 648));
        assert!(can_clear_image_outside_rp(false, false, 0, 0, 0, 2000, 2000, 256, 256));
        assert!(!can_clear_image_outside_rp(true, false, 1, 0, 0, 1152, 648, 1152, 648));
        assert!(!can_clear_image_outside_rp(false, true, 1, 0, 0, 1152, 648, 1152, 648));
        assert!(!can_clear_image_outside_rp(false, false, 4, 0, 0, 1152, 648, 1152, 648));
        assert!(!can_clear_image_outside_rp(false, false, 1, 1, 0, 1151, 648, 1152, 648));
        assert!(!can_clear_image_outside_rp(false, false, 1, 0, 0, 1151, 648, 1152, 648));
    }

    #[test]
    fn is_report_only_cmd_matches_only_counter_and_reset_commands() {
        assert!(is_report_only_cmd(&OvkCmd::ReportCounter { kind: 16, addr: 0x1000 }));
        assert!(is_report_only_cmd(&OvkCmd::ReportValue { val: 42, addr: 0x1000 }));
        assert!(is_report_only_cmd(&OvkCmd::ResetCounter { kind: 1 }));
        assert!(is_report_only_cmd(&OvkCmd::FenceSync { sync_addr: 0x1000 }));
        assert!(!is_report_only_cmd(&OvkCmd::DrawArrays { mode: 4, first: 0, count: 3, base_inst: 0, inst_count: 1 }));
        assert!(!is_report_only_cmd(&OvkCmd::BindColor { val: 0 }));
    }

    #[test]
    fn copy_tex_region_layout_handles_uncompressed_and_block_compressed_formats() {
        // Uncompressed RGBA8 1280x720.
        assert_eq!(copy_tex_region_layout(1280, 720, 1, 1, 1, 4), (1280, 720, 5120, 3_686_400));
        // Block-compressed BC7 1920x1080 (4x4 blocks, 16 bytes/block).
        assert_eq!(copy_tex_region_layout(1920, 1080, 1, 4, 4, 16), (480, 270, 7680, 2_073_600));
        // Non-multiple-of-4 mip 10x6 BC7 -> 3x2 blocks, 48 B/row, 96 B total.
        assert_eq!(copy_tex_region_layout(10, 6, 1, 4, 4, 16), (3, 2, 48, 96));
    }
}
