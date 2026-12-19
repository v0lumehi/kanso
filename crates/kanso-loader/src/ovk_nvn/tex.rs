#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::null_mut;

use kanso_abi::{OvkSparseTileLayout, OvkTexDesc};
use kanso_nvn::format::nvn_format_info;
use kanso_nvn::layout::{tex_calc_layout, tex_level_geom_layer};
use kanso_nvn::sparse::{tex_sparse_tile_layout, tex_view_offset};
use kanso_nvn::swizzle::{deswizzle_level_tegra, swizzle_region_tegra, LevelRegion};
use kanso_vk::nvn_shadow::{
    texture_raw_storage_class, texture_storage_class, zcull_storage_size_for_desc, NvnSamplerParams,
    NvnTexBuilderShadow, NvnTexViewShadow, OVK_SAMPLER_MAGIC, OVK_VIEW_HAS_LAYERS, OVK_VIEW_HAS_LEVELS,
};
use kanso_vk::trace_chan::Channel;

use crate::ovk_nvn::{
    ovk_cpu_ptr_range, ovk_find_pool, ovk_find_samp_pool, ovk_find_tex_pool, ovk_find_texture, NVN_TABLES,
};
use crate::ovk_types::{OunceDescPool, OuncePool, OunceProgram, OunceSampSlot, OunceTexSlot, OunceTexture};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::spvpack::compute_nvn_stage_key;
use crate::vk_ffi::{VkImageView, VK_NULL_HANDLE};

#[repr(C)]
#[derive(Clone, Copy)]
struct NvnSamplerBuilderShadow {
    device: u64,
    p: NvnSamplerParams,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NvnSamplerShadow {
    magic: u32,
    p: NvnSamplerParams,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvnCopyRegion {
    xoffset: i32,
    yoffset: i32,
    zoffset: i32,
    width: i32,
    height: i32,
    depth: i32,
}

fn builder_to_desc(b: &NvnTexBuilderShadow) -> OvkTexDesc {
    b.to_ovk_tex_desc()
}

unsafe extern "C" fn ovk_nvnTexBuilderSetDefaults(b: *mut NvnTexBuilderShadow) {
    if !b.is_null() {
        (*b).set_defaults();
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetDevice(b: *mut NvnTexBuilderShadow, d: u64) {
    if !b.is_null() {
        (*b).device = d;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetFlags(b: *mut NvnTexBuilderShadow, f: i32) {
    if !b.is_null() {
        (*b).flags = f;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetTarget(b: *mut NvnTexBuilderShadow, t: i32) {
    if !b.is_null() {
        (*b).target = t as u8;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetWidth(b: *mut NvnTexBuilderShadow, w: i32) {
    if !b.is_null() {
        (*b).width = w;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetHeight(b: *mut NvnTexBuilderShadow, h: i32) {
    if !b.is_null() {
        (*b).height = h;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetDepth(b: *mut NvnTexBuilderShadow, d: i32) {
    if !b.is_null() {
        (*b).depth = d;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetSize1D(b: *mut NvnTexBuilderShadow, w: i32) {
    if !b.is_null() {
        (*b).width = w;
        (*b).height = 1;
        (*b).depth = 1;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetSize2D(b: *mut NvnTexBuilderShadow, w: i32, h: i32) {
    if !b.is_null() {
        (*b).width = w;
        (*b).height = h;
        (*b).depth = 1;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetSize3D(b: *mut NvnTexBuilderShadow, w: i32, h: i32, d: i32) {
    if !b.is_null() {
        (*b).width = w;
        (*b).height = h;
        (*b).depth = d;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetLevels(b: *mut NvnTexBuilderShadow, l: i32) {
    if !b.is_null() {
        (*b).levels = l;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetFormat(b: *mut NvnTexBuilderShadow, f: i32) {
    if !b.is_null() {
        (*b).format = f;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetSamples(b: *mut NvnTexBuilderShadow, s: i32) {
    if !b.is_null() {
        (*b).samples = s as u8;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetStride(b: *mut NvnTexBuilderShadow, s: i64) {
    if !b.is_null() {
        (*b).stride = if s > 0 { s as u32 } else { 0 };
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetSwizzle(b: *mut NvnTexBuilderShadow, r: i32, g: i32, bl: i32, a: i32) {
    if !b.is_null() {
        (*b).swizzle = [r as u8, g as u8, bl as u8, a as u8];
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetDepthStencil(b: *mut NvnTexBuilderShadow, m: i32) {
    if !b.is_null() {
        (*b).depth_stencil_mode = m as u8;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetPackagedLayout(b: *mut NvnTexBuilderShadow, lay: *const u8) {
    if !b.is_null() {
        (*b).set_packaged_layout(if lay.is_null() { None } else { Some(*lay) });
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetPackagedData(b: *mut NvnTexBuilderShadow, data: *const c_void) {
    if !b.is_null() {
        (*b).packaged_data = data as usize as u64;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetStorage(b: *mut NvnTexBuilderShadow, pool: u64, off: i64) {
    if !b.is_null() {
        (*b).pool = pool;
        (*b).offset = off;
    }
}

unsafe extern "C" fn ovk_nvnTexBuilderGetDevice(b: *const NvnTexBuilderShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).device
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetFlags(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        0
    } else {
        (*b).flags
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetTarget(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        1
    } else {
        (*b).target as i32
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetWidth(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        0
    } else {
        (*b).width
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetHeight(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        0
    } else {
        (*b).height
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetDepth(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        1
    } else {
        (*b).depth
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetLevels(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        1
    } else {
        (*b).levels
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetFormat(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        0x25
    } else {
        (*b).format
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetSamples(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        0
    } else {
        (*b).samples as i32
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetStride(b: *const NvnTexBuilderShadow) -> i64 {
    if b.is_null() {
        0
    } else {
        (*b).stride as i64
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetPool(b: *const NvnTexBuilderShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).pool
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetOff(b: *const NvnTexBuilderShadow) -> i64 {
    if b.is_null() {
        0
    } else {
        (*b).offset
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetSize(b: *const NvnTexBuilderShadow) -> usize {
    if b.is_null() {
        return 0;
    }
    let desc = builder_to_desc(&*b);
    tex_calc_layout(&desc).size as usize
}
unsafe extern "C" fn ovk_nvnTexBuilderGetAlign(b: *const NvnTexBuilderShadow) -> usize {
    if b.is_null() {
        return 0x1000;
    }
    let desc = builder_to_desc(&*b);
    let align = tex_calc_layout(&desc).align as usize;
    if desc.target == 10 {
        align.max(crate::ovk_vk::init::min_texel_buf_align())
    } else {
        align
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetPackagedData(b: *const NvnTexBuilderShadow) -> *const c_void {
    if b.is_null() {
        core::ptr::null()
    } else {
        (*b).packaged_data as usize as *const c_void
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetStorageClass(_b: *const c_void) -> i32 {
    texture_storage_class()
}
unsafe extern "C" fn ovk_nvnTexBuilderGetRawStorageClass(_b: *const c_void) -> i32 {
    texture_raw_storage_class()
}
unsafe extern "C" fn ovk_nvnTexBuilderGetZCull(b: *const NvnTexBuilderShadow) -> u64 {
    if b.is_null() {
        return 0x100;
    }
    let desc = builder_to_desc(&*b);
    zcull_storage_size_for_desc(&desc)
}
unsafe extern "C" fn ovk_nvnTexBuilderGetSwizzle(
    b: *const NvnTexBuilderShadow,
    r: *mut i32,
    g: *mut i32,
    bl: *mut i32,
    a: *mut i32,
) {
    let sw = if b.is_null() { [2u8, 3, 4, 5] } else { (*b).swizzle };
    if !r.is_null() {
        *r = sw[0] as i32;
    }
    if !g.is_null() {
        *g = sw[1] as i32;
    }
    if !bl.is_null() {
        *bl = sw[2] as i32;
    }
    if !a.is_null() {
        *a = sw[3] as i32;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetDepthStencil(b: *const NvnTexBuilderShadow) -> i32 {
    if b.is_null() {
        0
    } else {
        (*b).depth_stencil_mode as i32
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetSparseTile(b: *const NvnTexBuilderShadow, out: *mut OvkSparseTileLayout) {
    if out.is_null() {
        return;
    }
    // Zero all 32 bytes of NVNtextureSparseTileLayout before populating
    core::ptr::write_bytes(out as *mut u8, 0, 32);
    if !b.is_null() {
        let desc = builder_to_desc(&*b);
        *out = tex_sparse_tile_layout(&desc);
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderGetViewOffset(b: *const NvnTexBuilderShadow, v: *const NvnTexViewShadow) -> i64 {
    if b.is_null() || v.is_null() {
        return 0;
    }
    let desc = builder_to_desc(&*b);
    let view = &*v;
    tex_view_offset(
        &desc,
        (view.flags & OVK_VIEW_HAS_LEVELS) != 0,
        view.min_level as u32,
        (view.flags & OVK_VIEW_HAS_LAYERS) != 0,
        view.min_layer as u32,
    )
}

// ---- Texture ---------------------------------------------------------------

fn take_nvx_handle(t: &mut OunceTexture) -> u32 {
    t.nvx_cpu_addr = 0;
    t.nvx_cpu_size = 0;
    t.nvx_linear_pitch = 0;
    let h = core::mem::replace(&mut t.nvx_nvmap_handle, 0);
    if h != 0 {
        crate::ovk_nvn::nvx::dec_nvx_exported_count();
    }
    h
}

fn is_flushable_tex(t: &OunceTexture) -> bool {
    t.in_use && !t.is_depth && !t.has_stencil && !t.pool.is_null() && t.pool_offset >= 0
}

pub(crate) unsafe fn pool_register_flushable_tex(t: &OunceTexture) {
    if !is_flushable_tex(t) || t.table_idx == u32::MAX {
        return;
    }
    let pool = &mut *t.pool;
    if !pool.in_use {
        return;
    }
    if !pool.flushable_texs.iter().any(|&(_, _, idx)| idx == t.table_idx) {
        let t_start = t.pool_offset as u64;
        let t_sz = tex_calc_layout(&t.to_desc()).size.max(1) as u64;
        let t_end = t_start.saturating_add(t_sz);
        pool.flushable_texs.push((t_start, t_end, t.table_idx));
        pool.flushable_tex_count.store(pool.flushable_texs.len() as u32, core::sync::atomic::Ordering::Release);
    }
}

pub(crate) unsafe fn pool_unregister_flushable_tex(t: &OunceTexture) {
    if t.pool.is_null() || t.table_idx == u32::MAX {
        return;
    }
    let pool = &mut *t.pool;
    if let Some(pos) = pool.flushable_texs.iter().position(|&(_, _, idx)| idx == t.table_idx) {
        pool.flushable_texs.swap_remove(pos);
        pool.flushable_tex_count.store(pool.flushable_texs.len() as u32, core::sync::atomic::Ordering::Release);
    }
}

pub(crate) unsafe fn pool_register_img_alias(t: &OunceTexture) {
    if t.pool.is_null() || t.pool_offset < 0 || t.table_idx == u32::MAX {
        return;
    }
    let pool = &mut *t.pool;
    if !pool.in_use {
        return;
    }
    let entry = (t.pool_offset, t.table_idx);
    if !pool.img_by_offset.contains(&entry) {
        let pos = pool.img_by_offset.partition_point(|&(off, _)| off < t.pool_offset);
        pool.img_by_offset.insert(pos, entry);
    }
}

pub(crate) unsafe fn pool_unregister_img_alias(t: &OunceTexture) {
    if t.pool.is_null() || t.table_idx == u32::MAX {
        return;
    }
    let pool = &mut *t.pool;
    pool.img_by_offset.retain(|&(_, idx)| idx != t.table_idx);
}

fn is_buf_alias_target(t: &OunceTexture) -> bool {
    t.in_use
        && !t.pool.is_null()
        && t.pool_offset >= 0
        && t.target != 10
        && !t.is_depth
        && !t.has_stencil
        && !t.is_compressed
}

unsafe fn pool_register_alias_tex(t: &OunceTexture) {
    if !is_buf_alias_target(t) || t.table_idx == u32::MAX {
        return;
    }
    let pool = &mut *t.pool;
    if !pool.in_use {
        return;
    }
    if !pool.alias_color_texs.contains(&t.table_idx) {
        pool.alias_color_texs.push(t.table_idx);
        pool.alias_color_tex_count.store(pool.alias_color_texs.len() as u32, core::sync::atomic::Ordering::Release);
    }
}

unsafe fn pool_unregister_alias_tex(t: &OunceTexture) {
    if t.pool.is_null() || t.table_idx == u32::MAX {
        return;
    }
    let pool = &mut *t.pool;
    if let Some(pos) = pool.alias_color_texs.iter().position(|&idx| idx == t.table_idx) {
        pool.alias_color_texs.swap_remove(pos);
        pool.alias_color_tex_count.store(pool.alias_color_texs.len() as u32, core::sync::atomic::Ordering::Release);
    }
}

/// Reclaims all `in_use && finalized` textures matching `pred`, detaches any `tex_slots` referencing them,
/// retires or destroys their Vulkan resources outside `SHIM_LOCK` and `NVN_TABLES`, and returns their slots.
unsafe fn reclaim_finalized_textures_where(mut pred: impl FnMut(&OunceTexture) -> bool) {
    let guard = kanso_shims_tls_enter();
    let mut doomed_tex: Vec<*mut OunceTexture> = Vec::new();
    let mut doomed_indices: Vec<usize> = Vec::new();
    let doomed_views: Vec<VkImageView> = Vec::new();
    let mut doomed_nvx: Vec<u32> = Vec::new();
    {
        let mut tbl = NVN_TABLES.lock();
        let tbl_ref = &mut *tbl;
        if tbl_ref.tex_index.is_synced(tbl_ref.textures.len()) {
            let mut p = 0usize;
            while p < tbl_ref.tex_index.finalized_slots().len() {
                let idx = tbl_ref.tex_index.finalized_slots()[p] as usize;
                let t = &mut tbl_ref.textures[idx];
                if t.in_use && t.finalized && pred(t) {
                    let is_non_buf = t.target != 10;
                    pool_unregister_alias_tex(t);
                    pool_unregister_flushable_tex(t);
                    pool_unregister_img_alias(t);
                    t.pool = null_mut();
                    t.key_obj = 0;
                    let h = take_nvx_handle(t);
                    if h != 0 {
                        doomed_nvx.push(h);
                    }
                    doomed_indices.push(idx);
                    doomed_tex.push(&mut **t as *mut OunceTexture);
                    tbl_ref.tex_index.remove_finalized_at(p, is_non_buf);
                } else {
                    p += 1;
                }
            }
        } else {
            for (idx, t) in tbl_ref.textures.iter_mut().enumerate() {
                if t.in_use && t.finalized && pred(t) {
                    pool_unregister_alias_tex(t);
                    pool_unregister_flushable_tex(t);
                    pool_unregister_img_alias(t);
                    t.pool = null_mut();
                    t.key_obj = 0;
                    let h = take_nvx_handle(t);
                    if h != 0 {
                        doomed_nvx.push(h);
                    }
                    doomed_indices.push(idx);
                    doomed_tex.push(&mut **t as *mut OunceTexture);
                }
            }
        }
        if !doomed_tex.is_empty() {
            for slot in tbl_ref.tex_slots.iter_mut() {
                if !slot.tex.is_null() && doomed_tex.contains(&slot.tex) {
                    slot.vk_view = VK_NULL_HANDLE;
                    slot.tex = null_mut();
                    slot.has_view = false;
                    slot.vk_storage_ok = false;
                }
            }
            for &tp in &doomed_tex {
                (*tp).slot_refcount = 0;
            }
            crate::ovk_nvn::bump_tex_slot_epoch();
        }
    }
    if doomed_tex.is_empty() && doomed_views.is_empty() && doomed_nvx.is_empty() {
        drop(doomed_indices);
        drop(doomed_tex);
        drop(doomed_views);
        drop(doomed_nvx);
        kanso_shims_tls_exit(guard);
        return;
    }
    kanso_shims_tls_exit(guard);

    for &h in &doomed_nvx {
        crate::nvdrv::release_external_mem(h);
    }
    crate::ovk_vk::tex::retire_or_destroy_textures(&doomed_tex, &doomed_views);

    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        let synced = tbl.tex_index.is_synced(tbl.textures.len());
        for (&idx, &tp) in doomed_indices.iter().zip(doomed_tex.iter()) {
            let t = &mut tbl.textures[idx];
            if core::ptr::eq(&**t, tp) && t.in_use {
                t.in_use = false;
                if synced {
                    tbl.tex_index.push_free(idx);
                }
            }
        }
    }
    drop(doomed_indices);
    drop(doomed_tex);
    drop(doomed_views);
    drop(doomed_nvx);
    kanso_shims_tls_exit(guard);
}

const OVERLAP_RECLAIM_IDLE_FRAMES: u32 = 32;

#[inline]
pub(crate) fn should_reclaim_overlapping_finalized(slot_refcount: u32, last_active: u32, cur_frame: u32) -> bool {
    slot_refcount == 0 || cur_frame.saturating_sub(last_active) >= OVERLAP_RECLAIM_IDLE_FRAMES
}

#[inline]
fn finalized_texture_matches_builder(t: &OunceTexture, pool_ptr: *mut OuncePool, b: &NvnTexBuilderShadow) -> bool {
    t.in_use
        && t.finalized
        && t.key_obj != 0
        && core::ptr::eq(t.pool, pool_ptr)
        && t.pool_offset == b.offset
        && t.packaged_data.is_null()
        && t.target == b.target as i32
        && t.width == b.width.max(1)
        && t.height == b.height.max(1)
        && t.depth == b.depth.max(1)
        && t.levels == b.levels.max(1)
        && t.format == b.format
        && t.samples == b.samples as i32
        && t.flags == b.flags
        && t.stride == b.stride
        && t.swizzle == b.swizzle
        && t.depth_stencil_mode == b.depth_stencil_mode
}

unsafe fn try_revive_finalized_exact_texture(
    pool_ptr: *mut OuncePool,
    b: &NvnTexBuilderShadow,
    cur_frame: u32,
) -> Option<u64> {
    let guard = kanso_shims_tls_enter();
    let revived = {
        let mut tbl = NVN_TABLES.lock();
        let tbl_ref = &mut *tbl;
        let synced = tbl_ref.tex_index.is_synced(tbl_ref.textures.len());
        let found: Option<(usize, Option<usize>)> = if synced {
            tbl_ref.tex_index.finalized_slots().iter().enumerate().find_map(|(pos, &slot)| {
                let idx = slot as usize;
                tbl_ref
                    .textures
                    .get(idx)
                    .is_some_and(|t| finalized_texture_matches_builder(t, pool_ptr, b))
                    .then_some((idx, Some(pos)))
            })
        } else {
            tbl_ref
                .textures
                .iter()
                .enumerate()
                .find_map(|(idx, t)| finalized_texture_matches_builder(t, pool_ptr, b).then_some((idx, None)))
        };
        if let Some((idx, fin_pos)) = found {
            let t = tbl_ref.textures[idx].as_mut();
            let key = t.key_obj;
            let is_non_buf = t.target != 10;
            t.finalized = false;
            t.touch_active_frame(cur_frame);
            if !t.gpu_written.load(core::sync::atomic::Ordering::Relaxed) && !(*pool_ptr).cpu.is_null() {
                t.set_content_dirty(true);
            }
            if let Some(p) = fin_pos {
                tbl_ref.tex_index.remove_finalized_at(p, is_non_buf);
                tbl_ref.tex_index.insert_live(key, idx);
            }
            Some(key)
        } else {
            None
        }
    };
    kanso_shims_tls_exit(guard);
    revived
}

unsafe fn reclaim_finalized_overlapping_textures(
    pool_ptr: *mut OuncePool,
    new_start: u64,
    new_end: u64,
    cur_frame: u32,
) {
    {
        let tbl = NVN_TABLES.lock();
        if tbl.tex_index.is_synced(tbl.textures.len()) && !tbl.tex_index.has_finalized_non_buf() {
            return;
        }
    }
    reclaim_finalized_textures_where(|t| {
        if t.target == 10 || !core::ptr::eq(t.pool, pool_ptr) || t.pool_offset < 0 {
            return false;
        }
        if !should_reclaim_overlapping_finalized(
            t.slot_refcount,
            t.last_active_frame.load(core::sync::atomic::Ordering::Relaxed),
            cur_frame,
        ) {
            return false;
        }
        let old_start = t.pool_offset as u64;
        let old_sz = tex_calc_layout(&t.to_desc()).size.max(1) as u64;
        let old_end = old_start.saturating_add(old_sz);
        old_start < new_end && new_start < old_end
    });
}

pub(crate) unsafe fn reclaim_finalized_textures_for_pool(pool_ptr: *mut OuncePool) {
    if pool_ptr.is_null() {
        return;
    }
    reclaim_finalized_textures_where(|t| core::ptr::eq(t.pool, pool_ptr));
}

unsafe extern "C" fn ovk_nvnTexInitialize(tex_obj: *mut c_void, b: *const NvnTexBuilderShadow) -> i32 {
    if tex_obj.is_null() || b.is_null() {
        return 0;
    }
    // Assign a unique monotonic key per initialization rather than keying on `tex_obj`'s address.
    // Games like MK8D initialize an `NVNtexture` on a stack temporary, `memcpy` the 0xC0-byte struct
    // (including `[TEXTURE_MARK, key]`) into its persistent destination, and later reuse the same stack
    // address for a different texture (calling `nvnTextureFinalize` on the replaced destination or on
    // the discarded temporary). Keying by stack address would clobber the live copied record.
    let pool_ptr = ovk_find_pool((*b).pool as usize as *const c_void);
    let cur_frame = crate::ovk_vk::present::present_count();
    if !pool_ptr.is_null() && (*b).offset >= 0 && (*b).target != 10 && (*b).packaged_data == 0 {
        if let Some(revived_key) = try_revive_finalized_exact_texture(pool_ptr, &*b, cur_frame) {
            core::ptr::write_unaligned(tex_obj as *mut [u64; 2], super::texture_mark(revived_key));
            return 1;
        }
    }
    let key = super::next_tex_key();
    let fmt_info = nvn_format_info((*b).format);

    if !pool_ptr.is_null() && (*b).offset >= 0 && (*b).target != 10 {
        let new_start = (*b).offset as u64;
        let new_sz = tex_calc_layout(&builder_to_desc(&*b)).size.max(1) as u64;
        let new_end = new_start.saturating_add(new_sz);
        reclaim_finalized_overlapping_textures(pool_ptr, new_start, new_end, cur_frame);
    }

    let t_ptr: *mut OunceTexture = {
        let guard = kanso_shims_tls_enter();
        let entry = {
            let mut tbl = NVN_TABLES.lock();
            let synced = tbl.tex_index.is_synced(tbl.textures.len());
            let reused_idx = if synced {
                let mut candidate = None;
                while let Some(idx) = tbl.tex_index.pop_free() {
                    if tbl.textures.get(idx).is_some_and(|t| !t.in_use && t.slot_refcount == 0) {
                        candidate = Some(idx);
                        break;
                    }
                }
                candidate
            } else {
                tbl.textures.iter().position(|t| !t.in_use && t.slot_refcount == 0)
            };
            let idx = if let Some(at) = reused_idx {
                pool_unregister_alias_tex(&tbl.textures[at]);
                pool_unregister_flushable_tex(&tbl.textures[at]);
                pool_unregister_img_alias(&tbl.textures[at]);
                *tbl.textures[at].as_mut() = OunceTexture::default();
                at
            } else {
                let boxed = Box::new(OunceTexture::default());
                tbl.textures.push(boxed);
                let new_len = tbl.textures.len();
                let at = new_len - 1;
                if tbl.tex_index.is_synced(at) {
                    tbl.tex_index.on_texture_pushed(new_len);
                }
                at
            };
            let new_len = tbl.textures.len();
            if tbl.tex_index.is_synced(new_len) {
                tbl.tex_index.insert_live(key, idx);
            }
            let entry = &mut *tbl.textures[idx] as *mut OunceTexture;
            let t = &mut *entry;
            t.in_use = true;
            t.finalized = false;
            t.table_idx = idx as u32;
            t.slot_refcount = 0;
            t.key_obj = key;
            t.pool = pool_ptr;
            t.pool_offset = (*b).offset;
            t.packaged_data = (*b).packaged_data as usize as *const u8;
            t.target = (*b).target as i32;
            t.width = (*b).width.max(1);
            t.height = (*b).height.max(1);
            t.depth = (*b).depth.max(1);
            t.levels = (*b).levels.max(1);
            t.format = (*b).format;
            t.samples = (*b).samples as i32;
            t.flags = (*b).flags;
            t.stride = (*b).stride;
            t.has_packaged_layout = (*b).has_packaged_layout;
            t.packaged_block = (*b).packaged_block;
            t.swizzle = (*b).swizzle;
            t.depth_stencil_mode = (*b).depth_stencil_mode;
            t.vk_format = fmt_info.vk_fmt;
            t.bpp = u32::from(fmt_info.bytes_per_block).max(1);
            t.is_depth = fmt_info.is_depth;
            t.has_stencil = fmt_info.is_stencil;
            t.is_compressed = fmt_info.is_compressed;
            t.content_dirty = !t.pool.is_null() || !t.packaged_data.is_null();
            t.last_active_frame.store(cur_frame, core::sync::atomic::Ordering::Relaxed);
            t.gpu_written.store(false, core::sync::atomic::Ordering::Relaxed);
            pool_register_alias_tex(t);
            pool_register_flushable_tex(t);
            entry
        };
        kanso_shims_tls_exit(guard);
        entry
    };

    // The object holds the state of the texture, and a game may copy it: the mark leads a copy to this record.
    core::ptr::write_unaligned(tex_obj as *mut [u64; 2], super::texture_mark(key));
    crate::trace!(
        Channel::Texture,
        "init key=0x{:x} fmt=0x{:x} {}x{}x{} lv={} tgt={} flags=0x{:x} stride={} pool=0x{:x} off=0x{:x} packaged={}",
        key,
        (*b).format,
        (*b).width,
        (*b).height,
        (*b).depth,
        (*b).levels,
        (*b).target,
        (*b).flags,
        (*b).stride,
        (*b).pool,
        (*b).offset,
        !(*t_ptr).packaged_data.is_null()
    );
    if !(*t_ptr).packaged_data.is_null() {
        crate::ovk_vk::tex::upload_packaged_locked(t_ptr);
    }
    1
}

unsafe extern "C" fn ovk_nvnTexFinalize(tex_obj: *mut c_void) {
    if tex_obj.is_null() {
        return;
    }
    crate::ovk_vk::async_queue::drain();
    let key = tex_obj as usize as u64;
    let (at, t_ptr, should_destroy, old_nvx_handle) = {
        let mut tbl = NVN_TABLES.lock();
        let Some(at) = super::resolve_texture_record_in_tables(&tbl, key, || super::read_tex_mark(tex_obj)) else {
            return;
        };
        let synced = tbl.tex_index.is_synced(tbl.textures.len());
        let was_finalized = tbl.textures[at].finalized;
        let is_non_buf = tbl.textures[at].target != 10;
        let rec_key = tbl.textures[at].key_obj;
        let destroy = {
            let t = &mut tbl.textures[at];
            t.finalized = true;
            t.slot_refcount == 0
        };
        if synced && !was_finalized {
            tbl.tex_index.remove_live(rec_key);
            if !destroy {
                tbl.tex_index.push_finalized(at, is_non_buf);
            }
        }
        let h = if destroy { take_nvx_handle(&mut tbl.textures[at]) } else { 0 };
        (at, &mut *tbl.textures[at] as *mut OunceTexture, destroy, h)
    };
    if should_destroy {
        crate::nvdrv::release_external_mem(old_nvx_handle);
        crate::ovk_vk::tex::destroy_texture(t_ptr);
        let mut tbl = NVN_TABLES.lock();
        let synced = tbl.tex_index.is_synced(tbl.textures.len());
        if let Some(t) = tbl.textures.get_mut(at) {
            if core::ptr::eq(&**t, t_ptr) && t.finalized && t.slot_refcount == 0 && t.in_use {
                pool_unregister_alias_tex(t);
                pool_unregister_flushable_tex(t);
                pool_unregister_img_alias(t);
                t.in_use = false;
                if synced {
                    tbl.tex_index.push_free(at);
                }
            }
        }
    }
}

unsafe extern "C" fn ovk_nvnTexCompare(a: *const c_void, b: *const c_void) -> i32 {
    if a.is_null() || b.is_null() {
        return 0;
    }
    if a == b {
        return 1;
    }
    let ta = ovk_find_texture(a);
    let tb = ovk_find_texture(b);
    if ta.is_null() || tb.is_null() {
        return 0;
    }
    if core::ptr::eq(ta, tb) {
        return 1;
    }
    let ta = &*ta;
    let tb = &*tb;
    let eq = core::ptr::eq(ta.pool, tb.pool)
        && ta.pool_offset == tb.pool_offset
        && ta.packaged_data == tb.packaged_data
        && ta.target == tb.target
        && ta.width == tb.width
        && ta.height == tb.height
        && ta.depth == tb.depth
        && ta.levels == tb.levels
        && ta.format == tb.format
        && ta.samples == tb.samples
        && ta.flags == tb.flags
        && ta.stride == tb.stride
        && ta.has_packaged_layout == tb.has_packaged_layout
        && ta.packaged_block == tb.packaged_block
        && ta.swizzle == tb.swizzle
        && ta.depth_stencil_mode == tb.depth_stencil_mode;
    if eq {
        1
    } else {
        0
    }
}

unsafe extern "C" fn ovk_nvnTexGetFlags(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0
    } else {
        (*t).flags
    }
}
unsafe extern "C" fn ovk_nvnTexGetTarget(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        1
    } else {
        (*t).target
    }
}
unsafe extern "C" fn ovk_nvnTexGetWidth(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0
    } else {
        (*t).width
    }
}
unsafe extern "C" fn ovk_nvnTexGetHeight(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0
    } else {
        (*t).height
    }
}
unsafe extern "C" fn ovk_nvnTexGetDepth(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        1
    } else {
        (*t).depth
    }
}
unsafe extern "C" fn ovk_nvnTexGetLevels(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        1
    } else {
        (*t).levels
    }
}
unsafe extern "C" fn ovk_nvnTexGetFormat(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0x25
    } else {
        (*t).format
    }
}
unsafe extern "C" fn ovk_nvnTexGetSamples(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0
    } else {
        (*t).samples
    }
}
unsafe extern "C" fn ovk_nvnTexGetPool(o: *const c_void) -> *mut c_void {
    let t = ovk_find_texture(o);
    if t.is_null() || (*t).pool.is_null() || !(*(*t).pool).in_use {
        null_mut()
    } else {
        (*(*t).pool).key_obj as usize as *mut c_void
    }
}
unsafe extern "C" fn ovk_nvnTexGetOff(o: *const c_void) -> i64 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0
    } else {
        (*t).pool_offset
    }
}
unsafe extern "C" fn ovk_nvnTexGetSize(o: *const c_void) -> usize {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0
    } else {
        tex_calc_layout(&(*t).to_desc()).size as usize
    }
}
unsafe extern "C" fn ovk_nvnTexGetAlign(o: *const c_void) -> usize {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0x1000
    } else {
        let desc = (*t).to_desc();
        let align = tex_calc_layout(&desc).align as usize;
        if desc.target == 10 {
            align.max(crate::ovk_vk::init::min_texel_buf_align())
        } else {
            align
        }
    }
}
unsafe extern "C" fn ovk_nvnTexGetStride(o: *const c_void) -> i64 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0
    } else {
        (*t).stride as i64
    }
}
unsafe extern "C" fn ovk_nvnTexGetStorageClass(_o: *const c_void) -> i32 {
    texture_storage_class()
}
unsafe extern "C" fn ovk_nvnTexGetRawStorageClass(_o: *const c_void) -> i32 {
    texture_raw_storage_class()
}
unsafe extern "C" fn ovk_nvnTexGetZCull(o: *const c_void) -> u64 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0x100
    } else {
        zcull_storage_size_for_desc(&(*t).to_desc())
    }
}
unsafe extern "C" fn ovk_nvnTexGetSwizzle(o: *const c_void, r: *mut i32, g: *mut i32, bl: *mut i32, a: *mut i32) {
    let t = ovk_find_texture(o);
    let sw = if t.is_null() { [2u8, 3, 4, 5] } else { (*t).swizzle };
    if !r.is_null() {
        *r = sw[0] as i32;
    }
    if !g.is_null() {
        *g = sw[1] as i32;
    }
    if !bl.is_null() {
        *bl = sw[2] as i32;
    }
    if !a.is_null() {
        *a = sw[3] as i32;
    }
}
unsafe extern "C" fn ovk_nvnTexGetDepthStencil(o: *const c_void) -> i32 {
    let t = ovk_find_texture(o);
    if t.is_null() {
        0
    } else {
        (*t).depth_stencil_mode as i32
    }
}
unsafe extern "C" fn ovk_nvnTexGetSparseTile(o: *const c_void, out: *mut OvkSparseTileLayout) {
    if out.is_null() {
        return;
    }
    core::ptr::write_bytes(out as *mut u8, 0, 32);
    let t = ovk_find_texture(o);
    if !t.is_null() {
        *out = tex_sparse_tile_layout(&(*t).to_desc());
    }
}
unsafe extern "C" fn ovk_nvnTexGetViewOffset(o: *const c_void, v: *const NvnTexViewShadow) -> i64 {
    let t = ovk_find_texture(o);
    if t.is_null() || v.is_null() {
        return 0;
    }
    let view = &*v;
    tex_view_offset(
        &(*t).to_desc(),
        (view.flags & OVK_VIEW_HAS_LEVELS) != 0,
        view.min_level as u32,
        (view.flags & OVK_VIEW_HAS_LAYERS) != 0,
        view.min_layer as u32,
    )
}
unsafe extern "C" fn ovk_nvnTexGetTexAddr(o: *const c_void) -> u64 {
    let t = ovk_find_texture(o);
    if t.is_null() || (*t).pool.is_null() || !(*(*t).pool).in_use {
        0
    } else {
        (*(*t).pool).gpu_base.wrapping_add((*t).pool_offset as u64)
    }
}

/// Writes the texels of `region` of one level into the guest storage of a texture in a pool. The game can
/// read them there, and a later upload from the pool takes them from there. `data` has the texels of the
/// region only: rows of `row_stride` bytes and slices of `img_stride` bytes, tightly packed when a stride is 0.
///
/// # Safety
/// `t` is a live texture; `data` is readable for the bytes that the region and the strides give.
unsafe fn store_texels_in_pool(
    t: *mut OunceTexture,
    geom: &kanso_abi::OvkLevelGeom,
    region: &LevelRegion,
    data: *const u8,
    row_stride: isize,
    img_stride: isize,
) {
    if (*t).pool.is_null() || !(*(*t).pool).in_use {
        return;
    }
    let pitch = if row_stride > 0 { row_stride as usize } else { region.bytes as usize };
    let slice_pitch = if img_stride > 0 { img_stride as usize } else { pitch.saturating_mul(region.rows as usize) };
    let Some(len) = region.linear_len(pitch, slice_pitch) else {
        return;
    };
    let addr = (*(*t).pool).gpu_base.wrapping_add((*t).pool_offset as u64).wrapping_add(geom.base_offset as u64);
    let mut avail = 0usize;
    let dst_ptr = ovk_cpu_ptr_range(addr, &mut avail) as *mut u8;
    if dst_ptr.is_null() || avail == 0 {
        return;
    }
    let src = core::slice::from_raw_parts(data, len);
    let dst = core::slice::from_raw_parts_mut(dst_ptr, avail);
    // `dst` begins at the level, so the offset of the level is not added a second time.
    let level = kanso_abi::OvkLevelGeom { base_offset: 0, ..*geom };
    let _ = swizzle_region_tegra(&level, region, src, pitch, slice_pitch, dst);
}

fn layered_texel_op_span(
    desc: &kanso_abi::OvkTexDesc,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
) -> (u32, u32, Option<NvnCopyRegion>) {
    let view_layer = if !view.is_null() && unsafe { ((*view).flags & OVK_VIEW_HAS_LAYERS) != 0 } {
        unsafe { (*view).min_layer as u32 }
    } else {
        0
    };
    let view_num_layers =
        if !view.is_null() && unsafe { ((*view).flags & OVK_VIEW_HAS_LAYERS) != 0 && (*view).num_layers > 0 } {
            unsafe { (*view).num_layers as u32 }
        } else {
            0
        };
    let is_layered = matches!(desc.target, 3 | 4 | 6 | 8 | 9);
    if !is_layered {
        let layer_reg = if reg.is_null() { None } else { Some(unsafe { *reg }) };
        return (view_layer, 1, layer_reg);
    }
    let total_layers = match desc.target {
        3 => desc.height.max(1) as u32,
        4 | 6 => desc.depth.max(1) as u32,
        8 => 6,
        9 => (desc.depth.max(1) as u32).max(6),
        _ => 1,
    };
    if reg.is_null() {
        let avail = total_layers.saturating_sub(view_layer).max(1);
        let count = if view_num_layers > 0 { view_num_layers.min(avail).max(1) } else { avail };
        return (view_layer, count, None);
    }
    let r = unsafe { *reg };
    let reg_off = if desc.target == 3 && r.zoffset <= 0 { r.yoffset.max(0) as u32 } else { r.zoffset.max(0) as u32 };
    let reg_cnt = if desc.target == 3 { r.height } else { r.depth };
    let first_layer = view_layer.saturating_add(reg_off);
    if first_layer >= total_layers {
        return (first_layer, 0, Some(r));
    }
    let avail = total_layers - first_layer;
    let count = if reg_cnt > 0 {
        (reg_cnt as u32).min(avail).max(1)
    } else if view_num_layers > 0 {
        view_num_layers.min(avail).max(1)
    } else {
        1
    };
    let per_layer = NvnCopyRegion {
        xoffset: r.xoffset,
        yoffset: if desc.target == 3 { 0 } else { r.yoffset },
        zoffset: 0,
        width: r.width,
        height: if desc.target == 3 { 1 } else { r.height },
        depth: 1,
    };
    (first_layer, count, Some(per_layer))
}

unsafe extern "C" fn ovk_nvnTexWriteTexelsStrided(
    tex_obj: *mut c_void,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
    data: *const c_void,
    row_stride: isize,
    img_stride: isize,
) {
    let t = ovk_find_texture(tex_obj);
    if t.is_null() || data.is_null() {
        return;
    }
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 { (*view).min_level as u32 } else { 0 };
    let desc = (*t).to_desc();
    let fi = nvn_format_info(desc.format);
    let (first_layer, layer_count, per_layer_reg) = layered_texel_op_span(&desc, view, reg);
    if layer_count == 0 {
        return;
    }

    for l in 0..layer_count {
        let layer = first_layer + l;
        let Some(geom) = tex_level_geom_layer(&desc, mip, layer) else {
            return;
        };
        // `data` has the texels of the region only (the whole level when there is no region): rows of
        // `row_stride` bytes and slices of `img_stride` bytes, or tightly packed when a stride is 0.
        let region = match per_layer_reg {
            None => Some(LevelRegion::whole(&geom)),
            Some(r) => {
                LevelRegion::from_texels(&geom, &fi, [r.xoffset, r.yoffset, r.zoffset], [r.width, r.height, r.depth])
            }
        };
        if l == 0 {
            if reg.is_null() {
                crate::trace!(
                    Channel::Texture,
                    "write key=0x{:x} whole level mip={} layer={}..{} stride={}",
                    tex_obj as usize,
                    mip,
                    first_layer,
                    first_layer + layer_count,
                    row_stride
                );
            } else {
                crate::trace!(
                    Channel::Texture,
                    "write key=0x{:x} reg=({},{},{} {}x{}x{}) mip={} layer={}..{} stride={}",
                    tex_obj as usize,
                    (*reg).xoffset,
                    (*reg).yoffset,
                    (*reg).zoffset,
                    (*reg).width,
                    (*reg).height,
                    (*reg).depth,
                    mip,
                    first_layer,
                    first_layer + layer_count,
                    row_stride
                );
            }
        }

        let Some(region) = region else {
            return;
        };
        let pitch = if row_stride > 0 { row_stride as usize } else { region.bytes as usize };
        let slice_stride =
            if img_stride > 0 { img_stride as usize } else { pitch.saturating_mul(region.rows as usize) };
        let layer_ptr = (data as *const u8).add((l as usize).saturating_mul(slice_stride));
        store_texels_in_pool(t, &geom, &region, layer_ptr, row_stride, img_stride);

        let r = per_layer_reg.unwrap_or(NvnCopyRegion {
            xoffset: 0,
            yoffset: 0,
            zoffset: 0,
            width: geom.width as i32,
            height: geom.height as i32,
            depth: geom.depth as i32,
        });
        crate::ovk_vk::tex::upload_immediate_locked(
            t,
            mip as i32,
            layer as i32,
            r.xoffset,
            r.yoffset,
            r.zoffset,
            r.width,
            r.height,
            r.depth,
            &region,
            layer_ptr,
            row_stride,
            img_stride,
        );
    }
}

unsafe extern "C" fn ovk_nvnTexWriteTexels(
    tex_obj: *mut c_void,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
    data: *const c_void,
) {
    ovk_nvnTexWriteTexelsStrided(tex_obj, view, reg, data, 0, 0);
}

unsafe extern "C" fn ovk_nvnTexReadTexelsStrided(
    tex_obj: *const c_void,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
    data: *mut c_void,
    row_stride: isize,
    img_stride: isize,
) {
    let t = ovk_find_texture(tex_obj);
    if t.is_null() || data.is_null() {
        return;
    }
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 { (*view).min_level as u32 } else { 0 };
    let desc = (*t).to_desc();
    let fi = nvn_format_info(desc.format);
    let (first_layer, layer_count, per_layer_reg) = layered_texel_op_span(&desc, view, reg);
    if layer_count == 0 {
        return;
    }

    for l in 0..layer_count {
        let layer = first_layer + l;
        let Some(geom) = tex_level_geom_layer(&desc, mip, layer) else {
            return;
        };
        let r = per_layer_reg.unwrap_or(NvnCopyRegion {
            xoffset: 0,
            yoffset: 0,
            zoffset: 0,
            width: geom.width as i32,
            height: geom.height as i32,
            depth: geom.depth as i32,
        });
        let Some(region) =
            LevelRegion::from_texels(&geom, &fi, [r.xoffset, r.yoffset, r.zoffset], [r.width, r.height, r.depth])
        else {
            return;
        };
        let pitch = if row_stride > 0 { row_stride as usize } else { region.bytes as usize };
        let slice_stride =
            if img_stride > 0 { img_stride as usize } else { pitch.saturating_mul(region.rows as usize) };
        let layer_out = (data as *mut u8).add((l as usize).saturating_mul(slice_stride));

        if (*t).vk_created && !(*t).is_content_dirty() && (*t).vk_img != VK_NULL_HANDLE {
            crate::ovk_vk::tex::readback_immediate_locked(
                t,
                mip as i32,
                layer as i32,
                r.xoffset,
                r.yoffset,
                r.zoffset,
                r.width,
                r.height,
                r.depth,
                layer_out,
                row_stride.max(0) as usize,
            );
            continue;
        }

        if !(*t).pool.is_null() && (*(*t).pool).in_use {
            let rows = geom.rows.max(1) as usize;
            let read_pitch = if row_stride > 0 { row_stride as usize } else { geom.row_bytes.max(1) as usize };
            let addr =
                (*(*t).pool).gpu_base.wrapping_add((*t).pool_offset as u64).wrapping_add(geom.base_offset as u64);
            let mut avail = 0usize;
            let src_ptr = ovk_cpu_ptr_range(addr, &mut avail);
            if !src_ptr.is_null() && avail > 0 {
                let st = core::slice::from_raw_parts(src_ptr, avail);
                let lin = core::slice::from_raw_parts_mut(layer_out, read_pitch * rows);
                let geom_rel = kanso_abi::OvkLevelGeom { base_offset: 0, ..geom };
                let _ = deswizzle_level_tegra(&geom_rel, st, lin, read_pitch);
            }
        }
    }
}

unsafe extern "C" fn ovk_nvnTexReadTexels(
    tex_obj: *const c_void,
    view: *const NvnTexViewShadow,
    reg: *const NvnCopyRegion,
    data: *mut c_void,
) {
    ovk_nvnTexReadTexelsStrided(tex_obj, view, reg, data, 0, 0);
}

unsafe extern "C" fn ovk_nvnTexFlushTexels(
    tex_obj: *const c_void,
    _view: *const NvnTexViewShadow,
    _reg: *const NvnCopyRegion,
) {
    let t = ovk_find_texture(tex_obj);
    crate::trace!(Channel::Texture, "flush key=0x{:x} known={}", tex_obj as usize, !t.is_null());
    if !t.is_null() {
        (*t).set_content_dirty(true);
        (*t).dirty_by = crate::ovk_vk::upload_stats::Reason::FlushTexels as u8;
    }
}

unsafe extern "C" fn ovk_nvnTexInvalidateTexels(
    _tex_obj: *const c_void,
    _view: *const NvnTexViewShadow,
    _reg: *const NvnCopyRegion,
) {
}

// ---- TextureView -----------------------------------------------------------

unsafe extern "C" fn ovk_nvnTexViewSetDefaults(v: *mut NvnTexViewShadow) {
    if !v.is_null() {
        *v = NvnTexViewShadow::default();
    }
}
unsafe extern "C" fn ovk_nvnTexViewSetLevels(v: *mut NvnTexViewShadow, min: i32, num: i32) {
    if !v.is_null() {
        (*v).set_levels(min as u8, num as u8);
    }
}
unsafe extern "C" fn ovk_nvnTexViewSetLayers(v: *mut NvnTexViewShadow, min: i32, num: i32) {
    if !v.is_null() {
        (*v).set_layers(min as u16, num as u16);
    }
}
unsafe extern "C" fn ovk_nvnTexViewSetFormat(v: *mut NvnTexViewShadow, fmt: i32) {
    if !v.is_null() {
        (*v).set_format(fmt as u16);
    }
}
unsafe extern "C" fn ovk_nvnTexViewSetSwizzle(v: *mut NvnTexViewShadow, r: i32, g: i32, b: i32, a: i32) {
    if !v.is_null() {
        (*v).set_swizzle([r as u8, g as u8, b as u8, a as u8]);
    }
}
unsafe extern "C" fn ovk_nvnTexViewSetDepthStencil(v: *mut NvnTexViewShadow, m: i32) {
    if !v.is_null() {
        (*v).set_depth_stencil_mode(m as u8);
    }
}
unsafe extern "C" fn ovk_nvnTexViewSetTarget(v: *mut NvnTexViewShadow, t: i32) {
    if !v.is_null() {
        (*v).set_target(t as u8);
    }
}
unsafe extern "C" fn ovk_nvnTexViewGetLevels(v: *const NvnTexViewShadow, min: *mut i32, num: *mut i32) -> i32 {
    if v.is_null() {
        return 0;
    }
    if !min.is_null() {
        *min = (*v).min_level as i32;
    }
    if !num.is_null() {
        *num = (*v).num_levels as i32;
    }
    if ((*v).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        1
    } else {
        0
    }
}
unsafe extern "C" fn ovk_nvnTexViewGetLayers(v: *const NvnTexViewShadow, min: *mut i32, num: *mut i32) -> i32 {
    if v.is_null() {
        return 0;
    }
    if !min.is_null() {
        *min = (*v).min_layer as i32;
    }
    if !num.is_null() {
        *num = (*v).num_layers as i32;
    }
    if ((*v).flags & OVK_VIEW_HAS_LAYERS) != 0 {
        1
    } else {
        0
    }
}
unsafe extern "C" fn ovk_nvnTexViewGetFormat(v: *const NvnTexViewShadow, out: *mut i32) -> i32 {
    if v.is_null() {
        return 0;
    }
    if !out.is_null() {
        *out = (*v).format as i32;
    }
    if ((*v).flags & kanso_vk::nvn_shadow::OVK_VIEW_HAS_FORMAT) != 0 {
        1
    } else {
        0
    }
}
unsafe extern "C" fn ovk_nvnTexViewGetTarget(v: *const NvnTexViewShadow, out: *mut i32) -> i32 {
    if v.is_null() {
        return 0;
    }
    if !out.is_null() {
        *out = (*v).target as i32;
    }
    if ((*v).flags & kanso_vk::nvn_shadow::OVK_VIEW_HAS_TARGET) != 0 {
        1
    } else {
        0
    }
}
unsafe extern "C" fn ovk_nvnTexViewGetDepthStencil(v: *const NvnTexViewShadow, out: *mut i32) -> i32 {
    if v.is_null() {
        return 0;
    }
    if !out.is_null() {
        *out = (*v).depth_stencil as i32;
    }
    if ((*v).flags & kanso_vk::nvn_shadow::OVK_VIEW_HAS_DS_MODE) != 0 {
        1
    } else {
        0
    }
}
unsafe extern "C" fn ovk_nvnTexViewGetSwizzle(
    v: *const NvnTexViewShadow,
    r: *mut i32,
    g: *mut i32,
    b: *mut i32,
    a: *mut i32,
) -> i32 {
    if v.is_null() {
        return 0;
    }
    if !r.is_null() {
        *r = (*v).swizzle[0] as i32;
    }
    if !g.is_null() {
        *g = (*v).swizzle[1] as i32;
    }
    if !b.is_null() {
        *b = (*v).swizzle[2] as i32;
    }
    if !a.is_null() {
        *a = (*v).swizzle[3] as i32;
    }
    if ((*v).flags & kanso_vk::nvn_shadow::OVK_VIEW_HAS_SWIZZLE) != 0 {
        1
    } else {
        0
    }
}
unsafe extern "C" fn ovk_nvnTexViewCompare(a: *const NvnTexViewShadow, b: *const NvnTexViewShadow) -> i32 {
    if !a.is_null() && !b.is_null() && *a == *b {
        1
    } else {
        0
    }
}

// ---- TexturePool & SamplerPool & Sampler ----------------------------------

unsafe fn drop_slot_tex_ref(slot_idx: usize) {
    let (destroy_tex, destroy_idx, old_nvx_handle): (*mut OunceTexture, u32, u32) = {
        let mut tbl = NVN_TABLES.lock();
        let tbl_ref = &mut *tbl;
        let Some(slot) = tbl_ref.tex_slots.get_mut(slot_idx) else {
            return;
        };
        slot.vk_view = VK_NULL_HANDLE;
        let prev = slot.tex;
        slot.tex = null_mut();
        slot.has_view = false;
        slot.vk_storage_ok = false;
        crate::ovk_nvn::bump_tex_slot_epoch();
        if !prev.is_null() && (*prev).slot_refcount > 0 {
            (*prev).slot_refcount -= 1;
            if (*prev).slot_refcount == 0 && (*prev).finalized {
                let tidx = (*prev).table_idx;
                let is_non_buf = (*prev).target != 10;
                if tidx != u32::MAX && tbl_ref.tex_index.is_synced(tbl_ref.textures.len()) {
                    tbl_ref.tex_index.remove_finalized(tidx as usize, is_non_buf);
                }
                let h = take_nvx_handle(&mut *prev);
                (prev, tidx, h)
            } else {
                (null_mut(), u32::MAX, 0)
            }
        } else {
            (null_mut(), u32::MAX, 0)
        }
    };
    if old_nvx_handle != 0 {
        crate::nvdrv::release_external_mem(old_nvx_handle);
    }
    if !destroy_tex.is_null() {
        crate::ovk_vk::core::work_lock();
        let retired_buf_only = !(*destroy_tex).vk_created && crate::ovk_vk::tex::retire_buf_view(destroy_tex);
        crate::ovk_vk::core::work_unlock();
        if !retired_buf_only {
            crate::ovk_vk::tex::retire_or_destroy_textures(&[destroy_tex], &[]);
        }
        let mut tbl = NVN_TABLES.lock();
        let synced = tbl.tex_index.is_synced(tbl.textures.len());
        let found_idx = if destroy_idx != u32::MAX
            && tbl.textures.get(destroy_idx as usize).is_some_and(|t| core::ptr::eq(&**t, destroy_tex))
        {
            Some(destroy_idx as usize)
        } else {
            tbl.textures.iter().position(|t| core::ptr::eq(&**t, destroy_tex))
        };
        if let Some(at) = found_idx {
            let t = &mut tbl.textures[at];
            if t.finalized && t.slot_refcount == 0 && t.in_use {
                pool_unregister_alias_tex(t);
                pool_unregister_flushable_tex(t);
                pool_unregister_img_alias(t);
                t.in_use = false;
                if synced {
                    tbl.tex_index.push_free(at);
                }
            }
        }
    }
}

unsafe extern "C" fn ovk_nvnTexPoolInit(tp_obj: *mut c_void, mem_pool: *const c_void, off: i64, n: i32) -> i32 {
    if tp_obj.is_null() || n <= 0 {
        return 0;
    }
    let key = tp_obj as usize as u64;
    let pool_ptr = ovk_find_pool(mem_pool);
    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        let base = tbl.next_tex_slot_base;
        let new_end = (base as usize) + (n as usize);
        tbl.next_tex_slot_base = new_end as u32;
        if tbl.tex_slots.len() < new_end {
            tbl.tex_slots.resize_with(new_end, OunceTexSlot::default);
        }
        if let Some(p) = tbl.tex_pools.iter_mut().find(|p| !p.in_use) {
            p.in_use = true;
            p.key_obj = key;
            p.pool = pool_ptr;
            p.offset = off;
            p.num_descriptors = n;
            p.base_slot = base;
        } else {
            tbl.tex_pools.push(Box::new(OunceDescPool {
                in_use: true,
                key_obj: key,
                pool: pool_ptr,
                offset: off,
                num_descriptors: n,
                base_slot: base,
            }));
        }
    }
    kanso_shims_tls_exit(guard);
    1
}

unsafe extern "C" fn ovk_nvnTexPoolFinalize(tp_obj: *mut c_void) {
    let p = ovk_find_tex_pool(tp_obj);
    if p.is_null() {
        return;
    }
    let base = (*p).base_slot as usize;
    let count = (*p).num_descriptors.max(0) as usize;
    for i in 0..count {
        drop_slot_tex_ref(base + i);
    }
    let key = tp_obj as usize as u64;
    let mut tbl = NVN_TABLES.lock();
    if let Some(slot) = tbl.tex_pools.iter_mut().find(|slot| slot.in_use && slot.key_obj == key) {
        slot.in_use = false;
    }
}

unsafe extern "C" fn ovk_nvnTexPoolRegTex(
    tp_obj: *mut c_void,
    id: i32,
    tex_obj: *const c_void,
    view: *const NvnTexViewShadow,
) {
    if id < 0 {
        return;
    }
    let p = ovk_find_tex_pool(tp_obj);
    let base = if p.is_null() { 0 } else { (*p).base_slot as usize };
    let slot_idx = base + (id as usize);
    let ot = ovk_find_texture(tex_obj);
    if !ot.is_null() {
        (*ot).touch_active_frame(crate::ovk_vk::present::present_count());
    }
    let (unchanged, old_tex_differs) = {
        let guard = kanso_shims_tls_enter();
        let res = {
            let mut tbl = NVN_TABLES.lock();
            if tbl.tex_slots.len() <= slot_idx {
                tbl.tex_slots.resize_with(slot_idx + 1, OunceTexSlot::default);
            }
            match tbl.tex_slots.get(slot_idx) {
                Some(slot) => {
                    let has_v = !view.is_null();
                    let same = slot.tex == ot && slot.has_view == has_v && (!has_v || slot.view == *view);
                    let differs = !slot.tex.is_null() && slot.tex != ot;
                    (same, differs)
                }
                None => (false, false),
            }
        };
        kanso_shims_tls_exit(guard);
        res
    };
    if unchanged {
        return;
    }
    if old_tex_differs {
        crate::ovk_vk::async_queue::drain();
    }
    drop_slot_tex_ref(slot_idx);

    let mut tbl = NVN_TABLES.lock();
    if let Some(slot) = tbl.tex_slots.get_mut(slot_idx) {
        slot.tex = ot;
        if !view.is_null() {
            slot.has_view = true;
            slot.view = *view;
        }
        if !ot.is_null() {
            (*ot).slot_refcount += 1;
        }
        crate::ovk_nvn::bump_tex_slot_epoch();
    }
}

unsafe extern "C" fn ovk_nvnTexPoolGetMemPool(tp_obj: *const c_void) -> *mut c_void {
    let p = ovk_find_tex_pool(tp_obj);
    if p.is_null() || (*p).pool.is_null() || !(*(*p).pool).in_use {
        null_mut()
    } else {
        (*(*p).pool).key_obj as usize as *mut c_void
    }
}
unsafe extern "C" fn ovk_nvnTexPoolGetMemOff(tp_obj: *const c_void) -> i64 {
    let p = ovk_find_tex_pool(tp_obj);
    if p.is_null() {
        0
    } else {
        (*p).offset
    }
}
unsafe extern "C" fn ovk_nvnTexPoolGetSize(tp_obj: *const c_void) -> i32 {
    let p = ovk_find_tex_pool(tp_obj);
    if p.is_null() {
        0
    } else {
        (*p).num_descriptors
    }
}

unsafe extern "C" fn ovk_nvnSampBuilderSetDefaults(b: *mut NvnSamplerBuilderShadow) {
    if !b.is_null() {
        let dev = (*b).device;
        core::ptr::write_bytes(b, 0, 1);
        (*b).device = dev;
        (*b).p.min_filter = 4;
        (*b).p.mag_filter = 1;
        (*b).p.wrap_s = 1;
        (*b).p.wrap_t = 1;
        (*b).p.wrap_r = 1;
        (*b).p.compare_func = 2;
        (*b).p.lod_max = 1000.0;
        (*b).p.max_anisotropy = 1.0;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetDevice(b: *mut NvnSamplerBuilderShadow, d: u64) {
    if !b.is_null() {
        (*b).device = d;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetMinMag(b: *mut NvnSamplerBuilderShadow, mn: i32, mg: i32) {
    if !b.is_null() {
        (*b).p.min_filter = mn as u8;
        (*b).p.mag_filter = mg as u8;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetWrap(b: *mut NvnSamplerBuilderShadow, ws: i32, wt: i32, wr: i32) {
    if !b.is_null() {
        (*b).p.wrap_s = ws as u8;
        (*b).p.wrap_t = wt as u8;
        (*b).p.wrap_r = wr as u8;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetLodClamp(b: *mut NvnSamplerBuilderShadow, lmin: f32, lmax: f32) {
    if !b.is_null() {
        (*b).p.lod_min = lmin;
        (*b).p.lod_max = lmax;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetLodBias(b: *mut NvnSamplerBuilderShadow, bias: f32) {
    if !b.is_null() {
        (*b).p.lod_bias = bias;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetLodSnap(_b: *mut NvnSamplerBuilderShadow, _snap: f32) {}
unsafe extern "C" fn ovk_nvnSampBuilderSetCompare(b: *mut NvnSamplerBuilderShadow, m: i32, f: i32) {
    if !b.is_null() {
        (*b).p.compare_mode = m as u8;
        (*b).p.compare_func = f as u8;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetBorderColor(b: *mut NvnSamplerBuilderShadow, rgba: *const [f32; 4]) {
    if !b.is_null() && !rgba.is_null() {
        (*b).p.border = *rgba;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetMaxAniso(b: *mut NvnSamplerBuilderShadow, a: f32) {
    if !b.is_null() {
        (*b).p.max_anisotropy = a;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetReduction(b: *mut NvnSamplerBuilderShadow, r: i32) {
    if !b.is_null() {
        (*b).p.reduction = r as u8;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderGetDevice(b: *const NvnSamplerBuilderShadow) -> u64 {
    if b.is_null() {
        0
    } else {
        (*b).device
    }
}
unsafe extern "C" fn ovk_nvnSampInit(s: *mut NvnSamplerShadow, b: *const NvnSamplerBuilderShadow) -> i32 {
    if s.is_null() || b.is_null() {
        return 0;
    }
    (*s).magic = OVK_SAMPLER_MAGIC;
    (*s).p = (*b).p;
    1
}
unsafe extern "C" fn ovk_nvnSampFinalize(s: *mut NvnSamplerShadow) {
    if !s.is_null() {
        (*s).magic = 0;
    }
}

unsafe extern "C" fn ovk_nvnSampGetMinMag(s: *const NvnSamplerShadow, mn: *mut i32, mg: *mut i32) {
    if !s.is_null() {
        if !mn.is_null() {
            *mn = (*s).p.min_filter as i32;
        }
        if !mg.is_null() {
            *mg = (*s).p.mag_filter as i32;
        }
    }
}
unsafe extern "C" fn ovk_nvnSampGetWrap(s: *const NvnSamplerShadow, ws: *mut i32, wt: *mut i32, wr: *mut i32) {
    if !s.is_null() {
        if !ws.is_null() {
            *ws = (*s).p.wrap_s as i32;
        }
        if !wt.is_null() {
            *wt = (*s).p.wrap_t as i32;
        }
        if !wr.is_null() {
            *wr = (*s).p.wrap_r as i32;
        }
    }
}
unsafe extern "C" fn ovk_nvnSampGetLodClamp(s: *const NvnSamplerShadow, lmin: *mut f32, lmax: *mut f32) {
    if !s.is_null() {
        if !lmin.is_null() {
            *lmin = (*s).p.lod_min;
        }
        if !lmax.is_null() {
            *lmax = (*s).p.lod_max;
        }
    }
}
unsafe extern "C" fn ovk_nvnSampGetLodBias(s: *const NvnSamplerShadow) -> f32 {
    if s.is_null() {
        0.0
    } else {
        (*s).p.lod_bias
    }
}
unsafe extern "C" fn ovk_nvnSampGetCompare(s: *const NvnSamplerShadow, m: *mut i32, f: *mut i32) {
    if !s.is_null() {
        if !m.is_null() {
            *m = (*s).p.compare_mode as i32;
        }
        if !f.is_null() {
            *f = (*s).p.compare_func as i32;
        }
    }
}
unsafe extern "C" fn ovk_nvnSampGetBorderColor(s: *const NvnSamplerShadow, rgba: *mut [f32; 4]) {
    if !s.is_null() && !rgba.is_null() {
        *rgba = (*s).p.border;
    }
}
unsafe extern "C" fn ovk_nvnSampGetMaxAniso(s: *const NvnSamplerShadow) -> f32 {
    if s.is_null() {
        1.0
    } else {
        (*s).p.max_anisotropy
    }
}
unsafe extern "C" fn ovk_nvnSampGetReduction(s: *const NvnSamplerShadow) -> i32 {
    if s.is_null() {
        0
    } else {
        (*s).p.reduction as i32
    }
}
unsafe extern "C" fn ovk_nvnSampCompare(s1: *const NvnSamplerShadow, s2: *const NvnSamplerShadow) -> i32 {
    if s1.is_null() || s2.is_null() {
        return i32::from(s1 == s2);
    }
    let a = &(*s1).p;
    let b = &(*s2).p;
    let eq = a.min_filter == b.min_filter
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
        && a.border.iter().zip(b.border.iter()).all(|(x, y)| x.to_bits() == y.to_bits());
    i32::from(eq)
}

unsafe extern "C" fn ovk_nvnSampPoolInit(sp_obj: *mut c_void, mem_pool: *const c_void, off: i64, n: i32) -> i32 {
    if sp_obj.is_null() || n <= 0 {
        return 0;
    }
    let key = sp_obj as usize as u64;
    let pool_ptr = ovk_find_pool(mem_pool);
    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        let base = tbl.next_samp_slot_base;
        let new_end = (base as usize) + (n as usize);
        tbl.next_samp_slot_base = new_end as u32;
        if tbl.samp_slots.len() < new_end {
            tbl.samp_slots.resize_with(new_end, OunceSampSlot::default);
        }
        if let Some(p) = tbl.samp_pools.iter_mut().find(|p| !p.in_use) {
            p.in_use = true;
            p.key_obj = key;
            p.pool = pool_ptr;
            p.offset = off;
            p.num_descriptors = n;
            p.base_slot = base;
        } else {
            tbl.samp_pools.push(Box::new(OunceDescPool {
                in_use: true,
                key_obj: key,
                pool: pool_ptr,
                offset: off,
                num_descriptors: n,
                base_slot: base,
            }));
        }
    }
    kanso_shims_tls_exit(guard);
    1
}

unsafe extern "C" fn ovk_nvnSampPoolFinalize(sp_obj: *mut c_void) {
    let p = ovk_find_samp_pool(sp_obj);
    if !p.is_null() {
        (*p).in_use = false;
    }
}

unsafe extern "C" fn ovk_nvnSampPoolRegSampler(sp_obj: *mut c_void, id: i32, s: *const NvnSamplerShadow) {
    if s.is_null() || id < 0 {
        return;
    }
    let p = ovk_find_samp_pool(sp_obj);
    let base = if p.is_null() { 0 } else { (*p).base_slot as usize };
    let slot_idx = base + (id as usize);
    let params = (*s).p;
    let (sampler, depth_sampler) = crate::ovk_vk::pipe::samplers_for_slot(&params);

    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        if tbl.samp_slots.len() <= slot_idx {
            tbl.samp_slots.resize_with(slot_idx + 1, OunceSampSlot::default);
        }
        if let Some(slot) = tbl.samp_slots.get_mut(slot_idx) {
            slot.params = params;
            slot.sampler = sampler;
            slot.depth_sampler = depth_sampler;
            slot.has_sampler = true;
            crate::ovk_nvn::bump_tex_slot_epoch();
        }
    }
    kanso_shims_tls_exit(guard);
}

unsafe extern "C" fn ovk_nvnSampPoolRegBuilder(sp_obj: *mut c_void, id: i32, b: *const NvnSamplerBuilderShadow) {
    if b.is_null() {
        return;
    }
    let tmp = NvnSamplerShadow { magic: OVK_SAMPLER_MAGIC, p: (*b).p };
    ovk_nvnSampPoolRegSampler(sp_obj, id, &tmp);
}

unsafe extern "C" fn ovk_nvnSampPoolGetMemPool(sp_obj: *const c_void) -> *mut c_void {
    let p = ovk_find_samp_pool(sp_obj);
    if p.is_null() || (*p).pool.is_null() || !(*(*p).pool).in_use {
        null_mut()
    } else {
        (*(*p).pool).key_obj as usize as *mut c_void
    }
}
unsafe extern "C" fn ovk_nvnSampPoolGetMemOff(sp_obj: *const c_void) -> i64 {
    let p = ovk_find_samp_pool(sp_obj);
    if p.is_null() {
        0
    } else {
        (*p).offset
    }
}
unsafe extern "C" fn ovk_nvnSampPoolGetSize(sp_obj: *const c_void) -> i32 {
    let p = ovk_find_samp_pool(sp_obj);
    if p.is_null() {
        0
    } else {
        (*p).num_descriptors
    }
}

// ---- Program ---------------------------------------------------------------

unsafe extern "C" fn ovk_nvnProgInitialize(prog: *mut c_void, _dev: *mut c_void) -> i32 {
    if prog.is_null() {
        return 0;
    }
    let key = prog as usize as u64;
    // Kanso's mark: a copy of this object leads back to the record (see `copied_program_key`).
    core::ptr::write_unaligned(prog.cast::<[u64; 2]>(), [crate::ovk_nvn::PROGRAM_MAGIC, key]);
    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        if !tbl.programs.iter().any(|p| p.in_use && p.key_obj == key) {
            if let Some(free_slot) = tbl.programs.iter_mut().find(|p| !p.in_use) {
                *free_slot.as_mut() = OunceProgram::default();
                free_slot.in_use = true;
                free_slot.key_obj = key;
            } else {
                let mut boxed = Box::new(OunceProgram::default());
                boxed.in_use = true;
                boxed.key_obj = key;
                tbl.programs.push(boxed);
            }
            crate::ovk_nvn::bump_prog_table_epoch();
        }
    }
    kanso_shims_tls_exit(guard);
    1
}

unsafe extern "C" fn ovk_nvnProgFinalize(prog: *mut c_void) {
    if prog.is_null() {
        return;
    }
    crate::ovk_vk::async_queue::drain();
    let key = prog as usize as u64;
    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        if let Some(rec) = tbl.programs.iter_mut().find(|p| p.in_use && p.key_obj == key) {
            for s in 0..6 {
                rec.c1_data[s].clear();
                rec.hashes[s] = [0u8; 8];
                rec.shaders[s] = null_mut();
                rec.modules[s] = VK_NULL_HANDLE;
                rec.c1_buf[s] = VK_NULL_HANDLE;
                rec.c1_off[s] = 0;
                rec.c1_range[s] = 0;
                rec.c1_alloc_len[s] = 0;
            }
            rec.shaders_resolved = true;
            rec.in_use = false;
            crate::ovk_nvn::bump_prog_table_epoch();
        }
    }
    kanso_shims_tls_exit(guard);
    core::ptr::write_bytes(prog, 0, 16);
}

unsafe fn set_shaders_common(prog: *mut c_void, count: i32, raw: *const u8, stride: usize) -> i32 {
    if prog.is_null() || count <= 0 || count > 6 || raw.is_null() {
        return 0;
    }

    let mut stage_hashes: [Option<[u8; 8]>; 6] = [None; 6];
    let mut stage_c1: [Vec<u8>; 6] = Default::default();
    let mut stage_tf: Option<kanso_vk::spv_xfb::TfLayout> = None;

    for i in 0..(count as usize) {
        let entry = raw.add(i * stride);
        let data = core::ptr::read_unaligned(entry.cast::<u64>());
        let control = core::ptr::read_unaligned(entry.add(8).cast::<usize>()) as *const u8;
        let mut code_avail = 0usize;
        let code_cpu = ovk_cpu_ptr_range(data, &mut code_avail);

        if i == 0 {
            static FIRST_LOG: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
            if !FIRST_LOG.swap(true, core::sync::atomic::Ordering::Relaxed) {
                log_rust(format_args!(
                    "[ouncevk] first nvnProgramSetShaders count={} data=0x{:x} cpu={:p}",
                    count, data, code_cpu
                ));
            }
        }

        stage_hashes[i] = if !control.is_null() {
            let mut head = [0u8; 0x48];
            core::ptr::copy_nonoverlapping(control, head.as_mut_ptr(), 0x48);
            compute_nvn_stage_key(
                &head,
                |sz| Some(core::slice::from_raw_parts(control, sz).to_vec()),
                data,
                |clen| {
                    if code_cpu.is_null() {
                        None
                    } else {
                        Some(core::slice::from_raw_parts(code_cpu, clen.min(code_avail)))
                    }
                },
            )
        } else {
            None
        };

        if i == 0 && !control.is_null() {
            let m0 = core::ptr::read_unaligned(control.cast::<u32>());
            let m1 = core::ptr::read_unaligned(control.add(4).cast::<u32>());
            if !(m0 == 0x9876_1234 && m1 == 0xC9) {
                let ctl_slice = core::slice::from_raw_parts(control, 0x700);
                stage_tf = kanso_vk::spv_xfb::parse_nvn1_tf_layout(ctl_slice);
            }
        }

        if !control.is_null() && !code_cpu.is_null() && code_avail > 0 {
            let m0 = core::ptr::read_unaligned(control.cast::<u32>());
            let m1 = core::ptr::read_unaligned(control.add(4).cast::<u32>());
            let (c1o, c1t) = if m0 == 0x9876_1234 && m1 == 0xC9 {
                (
                    core::ptr::read_unaligned(control.add(0x40).cast::<u32>()),
                    core::ptr::read_unaligned(control.add(0x44).cast::<u32>()),
                )
            } else {
                (
                    core::ptr::read_unaligned(control.add(0x700).cast::<u32>()),
                    core::ptr::read_unaligned(control.add(0x704).cast::<u32>()),
                )
            };
            if c1t > c1o && (c1t as usize) <= code_avail && (c1t - c1o) <= 65536 {
                let len = (c1t - c1o) as usize;
                let src = core::slice::from_raw_parts(code_cpu.add(c1o as usize), len);
                stage_c1[i] = Vec::from(src);
            }
        }
    }

    let key = prog as usize as u64;
    let mut write_mark = false;
    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        let rec = if let Some(at) = tbl.programs.iter().position(|p| p.in_use && p.key_obj == key) {
            &mut tbl.programs[at]
        } else {
            write_mark = true;
            if let Some(at) = tbl.programs.iter().position(|p| !p.in_use) {
                let free_slot = &mut tbl.programs[at];
                *free_slot.as_mut() = OunceProgram::default();
                free_slot.in_use = true;
                free_slot.key_obj = key;
                free_slot
            } else {
                let mut boxed = Box::new(OunceProgram::default());
                boxed.in_use = true;
                boxed.key_obj = key;
                tbl.programs.push(boxed);
                tbl.programs.last_mut().unwrap()
            }
        };
        for s in 0..6 {
            rec.c1_data[s].clear();
            rec.hashes[s] = [0u8; 8];
            rec.shaders[s] = null_mut();
            rec.modules[s] = VK_NULL_HANDLE;
            rec.c1_buf[s] = VK_NULL_HANDLE;
            rec.c1_off[s] = 0;
            rec.c1_range[s] = 0;
            rec.c1_alloc_len[s] = 0;
        }
        rec.stage_count = count;
        rec.shaders_resolved = true;
        rec.tf_layout = stage_tf;
        for (i, hash_opt) in stage_hashes.iter().enumerate().take(count as usize) {
            if !stage_c1[i].is_empty() {
                rec.c1_data[i] = core::mem::take(&mut stage_c1[i]);
            }
            if let Some(hash) = hash_opt {
                rec.hashes[i] = *hash;
                rec.stage_types[i] = i as u8;
                rec.shaders_resolved = false;
            }
        }
        crate::ovk_vk::progress::programs(tbl.programs.len());
        crate::ovk_nvn::bump_prog_table_epoch();
    }
    kanso_shims_tls_exit(guard);
    if write_mark {
        core::ptr::write_unaligned(prog.cast::<[u64; 2]>(), [crate::ovk_nvn::PROGRAM_MAGIC, key]);
    }
    1
}

unsafe extern "C" fn ovk_nvnProgSetShaders(p: *mut c_void, n: i32, s: *const c_void) -> i32 {
    set_shaders_common(p, n, s as *const u8, 16)
}

unsafe extern "C" fn ovk_nvnProgSetShadersExt(p: *mut c_void, n: i32, s: *const c_void) -> i32 {
    set_shaders_common(p, n, s as *const u8, 24)
}

pub fn register_tex_procs(table: &mut alloc::collections::BTreeMap<&'static str, usize>) {
    let entries: &[(&'static str, usize)] = &[
        ("nvnTextureBuilderSetDefaults", ovk_nvnTexBuilderSetDefaults as *const () as usize),
        ("nvnTextureBuilderSetDevice", ovk_nvnTexBuilderSetDevice as *const () as usize),
        ("nvnTextureBuilderSetFlags", ovk_nvnTexBuilderSetFlags as *const () as usize),
        ("nvnTextureBuilderSetTarget", ovk_nvnTexBuilderSetTarget as *const () as usize),
        ("nvnTextureBuilderSetWidth", ovk_nvnTexBuilderSetWidth as *const () as usize),
        ("nvnTextureBuilderSetHeight", ovk_nvnTexBuilderSetHeight as *const () as usize),
        ("nvnTextureBuilderSetDepth", ovk_nvnTexBuilderSetDepth as *const () as usize),
        ("nvnTextureBuilderSetSize1D", ovk_nvnTexBuilderSetSize1D as *const () as usize),
        ("nvnTextureBuilderSetSize2D", ovk_nvnTexBuilderSetSize2D as *const () as usize),
        ("nvnTextureBuilderSetSize3D", ovk_nvnTexBuilderSetSize3D as *const () as usize),
        ("nvnTextureBuilderSetLevels", ovk_nvnTexBuilderSetLevels as *const () as usize),
        ("nvnTextureBuilderSetFormat", ovk_nvnTexBuilderSetFormat as *const () as usize),
        ("nvnTextureBuilderSetSamples", ovk_nvnTexBuilderSetSamples as *const () as usize),
        ("nvnTextureBuilderSetStride", ovk_nvnTexBuilderSetStride as *const () as usize),
        ("nvnTextureBuilderSetSwizzle", ovk_nvnTexBuilderSetSwizzle as *const () as usize),
        ("nvnTextureBuilderSetDepthStencilMode", ovk_nvnTexBuilderSetDepthStencil as *const () as usize),
        ("nvnTextureBuilderSetPackagedTextureLayout", ovk_nvnTexBuilderSetPackagedLayout as *const () as usize),
        ("nvnTextureBuilderSetPackagedTextureData", ovk_nvnTexBuilderSetPackagedData as *const () as usize),
        ("nvnTextureBuilderSetStorage", ovk_nvnTexBuilderSetStorage as *const () as usize),
        ("nvnTextureBuilderGetDevice", ovk_nvnTexBuilderGetDevice as *const () as usize),
        ("nvnTextureBuilderGetFlags", ovk_nvnTexBuilderGetFlags as *const () as usize),
        ("nvnTextureBuilderGetTarget", ovk_nvnTexBuilderGetTarget as *const () as usize),
        ("nvnTextureBuilderGetWidth", ovk_nvnTexBuilderGetWidth as *const () as usize),
        ("nvnTextureBuilderGetHeight", ovk_nvnTexBuilderGetHeight as *const () as usize),
        ("nvnTextureBuilderGetDepth", ovk_nvnTexBuilderGetDepth as *const () as usize),
        ("nvnTextureBuilderGetLevels", ovk_nvnTexBuilderGetLevels as *const () as usize),
        ("nvnTextureBuilderGetFormat", ovk_nvnTexBuilderGetFormat as *const () as usize),
        ("nvnTextureBuilderGetSamples", ovk_nvnTexBuilderGetSamples as *const () as usize),
        ("nvnTextureBuilderGetStride", ovk_nvnTexBuilderGetStride as *const () as usize),
        ("nvnTextureBuilderGetMemoryPool", ovk_nvnTexBuilderGetPool as *const () as usize),
        ("nvnTextureBuilderGetMemoryOffset", ovk_nvnTexBuilderGetOff as *const () as usize),
        ("nvnTextureBuilderGetStorageSize", ovk_nvnTexBuilderGetSize as *const () as usize),
        ("nvnTextureBuilderGetStorageAlignment", ovk_nvnTexBuilderGetAlign as *const () as usize),
        ("nvnTextureBuilderGetPackagedTextureData", ovk_nvnTexBuilderGetPackagedData as *const () as usize),
        ("nvnTextureBuilderGetStorageClass", ovk_nvnTexBuilderGetStorageClass as *const () as usize),
        ("nvnTextureBuilderGetRawStorageClass", ovk_nvnTexBuilderGetRawStorageClass as *const () as usize),
        ("nvnTextureBuilderGetZCullStorageSize", ovk_nvnTexBuilderGetZCull as *const () as usize),
        ("nvnTextureBuilderGetSwizzle", ovk_nvnTexBuilderGetSwizzle as *const () as usize),
        ("nvnTextureBuilderGetDepthStencilMode", ovk_nvnTexBuilderGetDepthStencil as *const () as usize),
        ("nvnTextureBuilderGetSparseTileLayout", ovk_nvnTexBuilderGetSparseTile as *const () as usize),
        ("nvnTextureBuilderGetViewOffset", ovk_nvnTexBuilderGetViewOffset as *const () as usize),
        ("nvnTextureInitialize", ovk_nvnTexInitialize as *const () as usize),
        ("nvnTextureFinalize", ovk_nvnTexFinalize as *const () as usize),
        ("nvnTextureCompare", ovk_nvnTexCompare as *const () as usize),
        ("nvnTextureGetFlags", ovk_nvnTexGetFlags as *const () as usize),
        ("nvnTextureGetTarget", ovk_nvnTexGetTarget as *const () as usize),
        ("nvnTextureGetWidth", ovk_nvnTexGetWidth as *const () as usize),
        ("nvnTextureGetHeight", ovk_nvnTexGetHeight as *const () as usize),
        ("nvnTextureGetDepth", ovk_nvnTexGetDepth as *const () as usize),
        ("nvnTextureGetLevels", ovk_nvnTexGetLevels as *const () as usize),
        ("nvnTextureGetFormat", ovk_nvnTexGetFormat as *const () as usize),
        ("nvnTextureGetSamples", ovk_nvnTexGetSamples as *const () as usize),
        ("nvnTextureGetMemoryPool", ovk_nvnTexGetPool as *const () as usize),
        ("nvnTextureGetMemoryOffset", ovk_nvnTexGetOff as *const () as usize),
        ("nvnTextureGetStorageSize", ovk_nvnTexGetSize as *const () as usize),
        ("nvnTextureGetStorageAlignment", ovk_nvnTexGetAlign as *const () as usize),
        ("nvnTextureGetStride", ovk_nvnTexGetStride as *const () as usize),
        ("nvnTextureGetStorageClass", ovk_nvnTexGetStorageClass as *const () as usize),
        ("nvnTextureGetRawStorageClass", ovk_nvnTexGetRawStorageClass as *const () as usize),
        ("nvnTextureGetZCullStorageSize", ovk_nvnTexGetZCull as *const () as usize),
        ("nvnTextureGetSwizzle", ovk_nvnTexGetSwizzle as *const () as usize),
        ("nvnTextureGetDepthStencilMode", ovk_nvnTexGetDepthStencil as *const () as usize),
        ("nvnTextureGetSparseTileLayout", ovk_nvnTexGetSparseTile as *const () as usize),
        ("nvnTextureGetViewOffset", ovk_nvnTexGetViewOffset as *const () as usize),
        ("nvnTextureGetTextureAddress", ovk_nvnTexGetTexAddr as *const () as usize),
        ("nvnTextureWriteTexels", ovk_nvnTexWriteTexels as *const () as usize),
        ("nvnTextureWriteTexelsStrided", ovk_nvnTexWriteTexelsStrided as *const () as usize),
        ("nvnTextureReadTexels", ovk_nvnTexReadTexels as *const () as usize),
        ("nvnTextureReadTexelsStrided", ovk_nvnTexReadTexelsStrided as *const () as usize),
        ("nvnTextureFlushTexels", ovk_nvnTexFlushTexels as *const () as usize),
        ("nvnTextureInvalidateTexels", ovk_nvnTexInvalidateTexels as *const () as usize),
        ("nvnTextureViewSetDefaults", ovk_nvnTexViewSetDefaults as *const () as usize),
        ("nvnTextureViewSetLevels", ovk_nvnTexViewSetLevels as *const () as usize),
        ("nvnTextureViewSetLayers", ovk_nvnTexViewSetLayers as *const () as usize),
        ("nvnTextureViewSetFormat", ovk_nvnTexViewSetFormat as *const () as usize),
        ("nvnTextureViewSetSwizzle", ovk_nvnTexViewSetSwizzle as *const () as usize),
        ("nvnTextureViewSetDepthStencilMode", ovk_nvnTexViewSetDepthStencil as *const () as usize),
        ("nvnTextureViewSetTarget", ovk_nvnTexViewSetTarget as *const () as usize),
        ("nvnTextureViewGetLevels", ovk_nvnTexViewGetLevels as *const () as usize),
        ("nvnTextureViewGetLayers", ovk_nvnTexViewGetLayers as *const () as usize),
        ("nvnTextureViewGetFormat", ovk_nvnTexViewGetFormat as *const () as usize),
        ("nvnTextureViewGetTarget", ovk_nvnTexViewGetTarget as *const () as usize),
        ("nvnTextureViewGetDepthStencilMode", ovk_nvnTexViewGetDepthStencil as *const () as usize),
        ("nvnTextureViewGetSwizzle", ovk_nvnTexViewGetSwizzle as *const () as usize),
        ("nvnTextureViewCompare", ovk_nvnTexViewCompare as *const () as usize),
        ("nvnTexturePoolInitialize", ovk_nvnTexPoolInit as *const () as usize),
        ("nvnTexturePoolFinalize", ovk_nvnTexPoolFinalize as *const () as usize),
        ("nvnTexturePoolRegisterTexture", ovk_nvnTexPoolRegTex as *const () as usize),
        ("nvnTexturePoolRegisterImage", ovk_nvnTexPoolRegTex as *const () as usize),
        ("nvnTexturePoolGetMemoryPool", ovk_nvnTexPoolGetMemPool as *const () as usize),
        ("nvnTexturePoolGetMemoryOffset", ovk_nvnTexPoolGetMemOff as *const () as usize),
        ("nvnTexturePoolGetSize", ovk_nvnTexPoolGetSize as *const () as usize),
        ("nvnSamplerBuilderSetDefaults", ovk_nvnSampBuilderSetDefaults as *const () as usize),
        ("nvnSamplerBuilderSetDevice", ovk_nvnSampBuilderSetDevice as *const () as usize),
        ("nvnSamplerBuilderSetMinMagFilter", ovk_nvnSampBuilderSetMinMag as *const () as usize),
        ("nvnSamplerBuilderSetWrapMode", ovk_nvnSampBuilderSetWrap as *const () as usize),
        ("nvnSamplerBuilderSetLodClamp", ovk_nvnSampBuilderSetLodClamp as *const () as usize),
        ("nvnSamplerBuilderSetLodBias", ovk_nvnSampBuilderSetLodBias as *const () as usize),
        ("nvnSamplerBuilderSetLodSnap", ovk_nvnSampBuilderSetLodSnap as *const () as usize),
        ("nvnSamplerBuilderSetCompare", ovk_nvnSampBuilderSetCompare as *const () as usize),
        ("nvnSamplerBuilderSetBorderColor", ovk_nvnSampBuilderSetBorderColor as *const () as usize),
        ("nvnSamplerBuilderSetMaxAnisotropy", ovk_nvnSampBuilderSetMaxAniso as *const () as usize),
        ("nvnSamplerBuilderSetReductionFilter", ovk_nvnSampBuilderSetReduction as *const () as usize),
        ("nvnSamplerBuilderGetDevice", ovk_nvnSampBuilderGetDevice as *const () as usize),
        ("nvnSamplerInitialize", ovk_nvnSampInit as *const () as usize),
        ("nvnSamplerFinalize", ovk_nvnSampFinalize as *const () as usize),
        ("nvnSamplerGetMinMagFilter", ovk_nvnSampGetMinMag as *const () as usize),
        ("nvnSamplerGetWrapMode", ovk_nvnSampGetWrap as *const () as usize),
        ("nvnSamplerGetLodClamp", ovk_nvnSampGetLodClamp as *const () as usize),
        ("nvnSamplerGetLodBias", ovk_nvnSampGetLodBias as *const () as usize),
        ("nvnSamplerGetCompare", ovk_nvnSampGetCompare as *const () as usize),
        ("nvnSamplerGetBorderColor", ovk_nvnSampGetBorderColor as *const () as usize),
        ("nvnSamplerGetMaxAnisotropy", ovk_nvnSampGetMaxAniso as *const () as usize),
        ("nvnSamplerGetReductionFilter", ovk_nvnSampGetReduction as *const () as usize),
        ("nvnSamplerCompare", ovk_nvnSampCompare as *const () as usize),
        ("nvnSamplerPoolInitialize", ovk_nvnSampPoolInit as *const () as usize),
        ("nvnSamplerPoolFinalize", ovk_nvnSampPoolFinalize as *const () as usize),
        ("nvnSamplerPoolRegisterSampler", ovk_nvnSampPoolRegSampler as *const () as usize),
        ("nvnSamplerPoolRegisterSamplerBuilder", ovk_nvnSampPoolRegBuilder as *const () as usize),
        ("nvnSamplerPoolGetMemoryPool", ovk_nvnSampPoolGetMemPool as *const () as usize),
        ("nvnSamplerPoolGetMemoryOffset", ovk_nvnSampPoolGetMemOff as *const () as usize),
        ("nvnSamplerPoolGetSize", ovk_nvnSampPoolGetSize as *const () as usize),
        ("nvnProgramInitialize", ovk_nvnProgInitialize as *const () as usize),
        ("nvnProgramFinalize", ovk_nvnProgFinalize as *const () as usize),
        ("nvnProgramSetShaders", ovk_nvnProgSetShaders as *const () as usize),
        ("nvnProgramSetShadersExt", ovk_nvnProgSetShadersExt as *const () as usize),
    ];
    for &(name, addr) in entries {
        table.insert(name, addr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kanso_nvn::swizzle::swizzle_level_tegra;

    #[test]
    fn a_pool_slot_keeps_its_texture_when_the_game_makes_a_new_one_in_the_same_object() {
        // Slots no other test registers.
        const SLOT_A: i32 = 3001;
        const SLOT_B: i32 = 3002;
        let mut tex_obj = [0u8; 128];
        let tex = tex_obj.as_mut_ptr() as *mut c_void;
        let mut tb = NvnTexBuilderShadow::default();
        unsafe {
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            // As a game does it for a texture buffer per draw: make, register, finalize, and the same again
            // in the same object.
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 1);
            assert_eq!(ovk_nvnTexInitialize(tex, &tb), 1);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT_A, tex, core::ptr::null());
            ovk_nvnTexFinalize(tex);

            ovk_nvnTexBuilderSetSize2D(&mut tb, 32, 1);
            assert_eq!(ovk_nvnTexInitialize(tex, &tb), 1);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT_B, tex, core::ptr::null());
            ovk_nvnTexFinalize(tex);

            let (a, b) = {
                let tbl = NVN_TABLES.lock();
                (tbl.tex_slots[SLOT_A as usize].tex, tbl.tex_slots[SLOT_B as usize].tex)
            };
            assert!(!a.is_null() && !b.is_null());
            assert!(!core::ptr::eq(a, b), "each slot has a record of its own");
            assert_eq!((*a).width, 64, "the first slot keeps the first texture");
            assert_eq!((*b).width, 32);

            // A third texture in the object is the record of the object, not one of the finalized ones.
            ovk_nvnTexBuilderSetSize2D(&mut tb, 16, 1);
            assert_eq!(ovk_nvnTexInitialize(tex, &tb), 1);
            let live = ovk_find_texture(tex);
            assert_eq!((*live).width, 16);
            assert!(!core::ptr::eq(live, a) && !core::ptr::eq(live, b));
            ovk_nvnTexFinalize(tex);
            assert_eq!((*a).width, 64);
            assert_eq!((*b).width, 32);

            // A slot that gets another texture gives its finalized record back.
            ovk_nvnTexPoolRegTex(null_mut(), SLOT_A, core::ptr::null(), core::ptr::null());
            ovk_nvnTexPoolRegTex(null_mut(), SLOT_B, core::ptr::null(), core::ptr::null());
            assert!(ovk_find_texture(tex).is_null());
        }
    }

    #[test]
    fn texture_builder_octopath_invariants_hold() {
        let mut b = NvnTexBuilderShadow::default();
        unsafe {
            ovk_nvnTexBuilderSetDevice(&mut b, 0xCAFE);
            ovk_nvnTexBuilderSetPackagedLayout(&mut b, &1u8);
            assert_eq!(b.has_packaged_layout, 1);
            ovk_nvnTexBuilderSetPackagedLayout(&mut b, core::ptr::null());
            assert_eq!(b.has_packaged_layout, 0);

            // SetDefaults must preserve builder.device
            ovk_nvnTexBuilderSetSize2D(&mut b, 256, 256);
            ovk_nvnTexBuilderSetDefaults(&mut b);
            assert_eq!(ovk_nvnTexBuilderGetDevice(&b), 0xCAFE);

            // Storage class queries
            assert_eq!(ovk_nvnTexBuilderGetStorageClass(&b as *const _ as *const c_void), 0);
            assert_eq!(ovk_nvnTexBuilderGetRawStorageClass(&b as *const _ as *const c_void), 1);

            // ZCull storage size via kanso_vk::nvn_shadow
            ovk_nvnTexBuilderSetSize2D(&mut b, 1280, 720);
            ovk_nvnTexBuilderSetFormat(&mut b, 0x45); // DEPTH32F
            let zsz = ovk_nvnTexBuilderGetZCull(&b);
            assert!(zsz >= 0x100 && (zsz & 0xff) == 0);

            // Sparse tile layout must zero all 32 bytes of NVNtextureSparseTileLayout before populating
            assert_eq!(core::mem::size_of::<OvkSparseTileLayout>(), 16);
            let mut tile_buf = [0x7Fu8; 32];
            ovk_nvnTexBuilderGetSparseTile(&b, tile_buf.as_mut_ptr() as *mut OvkSparseTileLayout);
            assert_eq!(&tile_buf[16..32], &[0u8; 16]);
        }
    }

    #[test]
    fn texture_view_offset_uses_min_level_when_view_sets_levels() {
        let mut b = NvnTexBuilderShadow::default();
        let mut v = NvnTexViewShadow::default();
        unsafe {
            ovk_nvnTexBuilderSetDefaults(&mut b);
            ovk_nvnTexBuilderSetTarget(&mut b, 1); // 2D
            ovk_nvnTexBuilderSetSize2D(&mut b, 256, 256);
            ovk_nvnTexBuilderSetLevels(&mut b, 4);
            ovk_nvnTexBuilderSetFormat(&mut b, 0x25); // RGBA8

            ovk_nvnTexViewSetDefaults(&mut v);
            assert_eq!(ovk_nvnTexBuilderGetViewOffset(&b, &v), 0);

            ovk_nvnTexViewSetLevels(&mut v, 2, 1);
            let off_lvl2 = ovk_nvnTexBuilderGetViewOffset(&b, &v);
            assert!(off_lvl2 > 0);
        }
    }

    #[test]
    fn tex_finalize_respects_slot_refcount_under_lock() {
        let mut tex_obj = [0u8; 128];
        let tex = tex_obj.as_mut_ptr() as *mut c_void;
        let mut tb = NvnTexBuilderShadow::default();
        unsafe {
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            assert_eq!(ovk_nvnTexInitialize(tex, &tb), 1);

            let t_ptr = ovk_find_texture(tex);
            assert!(!t_ptr.is_null());
            {
                let _tbl = NVN_TABLES.lock();
                (*t_ptr).slot_refcount = 1;
            }
            ovk_nvnTexFinalize(tex);
            assert!(!ovk_find_texture(tex).is_null(), "must remain live while slot_refcount > 0");
            {
                let _tbl = NVN_TABLES.lock();
                (*t_ptr).slot_refcount = 0;
            }
            ovk_nvnTexFinalize(tex);
            assert!(ovk_find_texture(tex).is_null(), "must clear in_use when refcount reaches 0");
        }
    }

    #[test]
    fn read_texels_strided_mip1_avoids_double_base_offset_when_dirty() {
        let mut pool_mem = alloc::vec![0u8; 64 * 1024];
        let pool_obj = [0u8; 64];
        let mut tex_obj = [0u8; 128];
        let tex = tex_obj.as_mut_ptr() as *mut c_void;
        let pool_key = pool_obj.as_ptr() as u64;
        let gpu_base = 0x9_0000_0000u64;

        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(crate::ovk_types::OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    cpu: pool_mem.as_mut_ptr(),
                    size: pool_mem.len(),
                    gpu_base,
                    ..crate::ovk_types::OuncePool::default()
                }));
            }
            let pool_ptr = ovk_find_pool(pool_obj.as_ptr() as *const c_void);
            assert!(!pool_ptr.is_null());

            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 32, 32);
            ovk_nvnTexBuilderSetLevels(&mut tb, 2);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0);
            assert_eq!(ovk_nvnTexInitialize(tex, &tb), 1);

            let t_ptr = ovk_find_texture(tex);
            assert!(!t_ptr.is_null());
            // Simulate vk_created=true with dirty CPU pool content and null vk_img
            (*t_ptr).vk_created = true;
            (*t_ptr).content_dirty = true;
            (*t_ptr).vk_img = VK_NULL_HANDLE;

            let desc = (*t_ptr).to_desc();
            let geom1 = tex_level_geom_layer(&desc, 1, 0).expect("mip1 geom");
            assert!(geom1.base_offset > 0);
            let pitch = geom1.row_bytes as usize;
            let expected = alloc::vec![0x3Cu8; pitch * (geom1.rows as usize)];
            assert!(swizzle_level_tegra(&geom1, &expected, pitch, &mut pool_mem));

            let mut view = NvnTexViewShadow::default();
            ovk_nvnTexViewSetDefaults(&mut view);
            ovk_nvnTexViewSetLevels(&mut view, 1, 1);
            let mut out = alloc::vec![0u8; expected.len()];
            ovk_nvnTexReadTexelsStrided(
                tex,
                &view,
                core::ptr::null(),
                out.as_mut_ptr() as *mut c_void,
                pitch as isize,
                0,
            );
            assert_eq!(out, expected);

            ovk_nvnTexFinalize(tex);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn a_region_write_on_mip1_changes_only_that_region_of_the_storage() {
        let mut pool_mem = alloc::vec![0x11u8; 64 * 1024];
        let pool_obj = [0u8; 64];
        let mut tex_obj = [0u8; 128];
        let tex = tex_obj.as_mut_ptr() as *mut c_void;
        let pool_key = pool_obj.as_ptr() as u64;
        let gpu_base = 0xA_0000_0000u64;

        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(crate::ovk_types::OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    cpu: pool_mem.as_mut_ptr(),
                    size: pool_mem.len(),
                    gpu_base,
                    ..crate::ovk_types::OuncePool::default()
                }));
            }
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 32, 32);
            ovk_nvnTexBuilderSetLevels(&mut tb, 2);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0);
            assert_eq!(ovk_nvnTexInitialize(tex, &tb), 1);
            let t_ptr = ovk_find_texture(tex);
            assert!(!t_ptr.is_null());

            let desc = (*t_ptr).to_desc();
            let geom1 = tex_level_geom_layer(&desc, 1, 0).expect("mip1 geom");
            assert!(geom1.base_offset > 0);
            let fi = nvn_format_info(desc.format);
            let row = geom1.row_bytes as usize;
            let mut expected = alloc::vec![0u8; geom1.linear_bytes];
            assert!(deswizzle_level_tegra(&geom1, &pool_mem, &mut expected, row));

            // Texels (4, 2) to (4 + 6, 2 + 5) of the 16x16 level, from rows of 32 bytes (8 bytes of padding).
            let region = LevelRegion::from_texels(&geom1, &fi, [4, 2, 0], [6, 5, 1]).expect("region");
            let stride = 32usize;
            let data: Vec<u8> = (0..4 * stride + 24).map(|i| 0x80 | (i as u8 & 0x7f)).collect();
            store_texels_in_pool(t_ptr, &geom1, &region, data.as_ptr(), stride as isize, 0);

            for y in 0..5usize {
                let at = (2 + y) * row + 16;
                expected[at..at + 24].copy_from_slice(&data[y * stride..y * stride + 24]);
            }
            let mut now = alloc::vec![0u8; geom1.linear_bytes];
            assert!(deswizzle_level_tegra(&geom1, &pool_mem, &mut now, row));
            assert_eq!(now, expected);
            // Level 0 and the bytes after level 1 are as they were.
            let geom0 = tex_level_geom_layer(&desc, 0, 0).expect("mip0 geom");
            let mut level0 = alloc::vec![0u8; geom0.linear_bytes];
            assert!(deswizzle_level_tegra(&geom0, &pool_mem, &mut level0, geom0.row_bytes as usize));
            assert!(level0.iter().all(|&b| b == 0x11));

            ovk_nvnTexFinalize(tex);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn write_texels_to_cubemap_face_2_updates_only_layer_2_storage() {
        let mut pool_mem = alloc::vec![0x22u8; 64 * 1024];
        let pool_obj = [0u8; 64];
        let mut tex_obj = [0u8; 128];
        let tex = tex_obj.as_mut_ptr() as *mut c_void;
        let pool_key = pool_obj.as_ptr() as u64;
        let gpu_base = 0xB_0000_0000u64;

        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(crate::ovk_types::OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    cpu: pool_mem.as_mut_ptr(),
                    size: pool_mem.len(),
                    gpu_base,
                    ..crate::ovk_types::OuncePool::default()
                }));
            }
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 8);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 8, 8);
            ovk_nvnTexBuilderSetLevels(&mut tb, 1);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0);
            assert_eq!(ovk_nvnTexInitialize(tex, &tb), 1);
            let t_ptr = ovk_find_texture(tex);
            assert!(!t_ptr.is_null());

            let desc = (*t_ptr).to_desc();
            let reg = NvnCopyRegion { xoffset: 0, yoffset: 0, zoffset: 2, width: 8, height: 8, depth: 1 };
            let face_data = alloc::vec![0x7Au8; 8 * 8 * 4];
            ovk_nvnTexWriteTexels(tex, core::ptr::null(), &reg, face_data.as_ptr() as *const c_void);

            let geom2 = tex_level_geom_layer(&desc, 0, 2).expect("face 2 geom");
            let mut out2 = alloc::vec![0u8; geom2.linear_bytes];
            assert!(deswizzle_level_tegra(&geom2, &pool_mem, &mut out2, geom2.row_bytes as usize));
            assert_eq!(out2, face_data);

            for other in [0u32, 1, 3, 4, 5] {
                let geom_other = tex_level_geom_layer(&desc, 0, other).expect("other face geom");
                let mut out_other = alloc::vec![0u8; geom_other.linear_bytes];
                assert!(deswizzle_level_tegra(&geom_other, &pool_mem, &mut out_other, geom_other.row_bytes as usize));
                assert!(out_other.iter().all(|&b| b == 0x22), "face {other} should remain untouched");
            }

            ovk_nvnTexFinalize(tex);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn sampler_getters_and_compare_round_trip_builder_state() {
        unsafe {
            let mut sb = NvnSamplerBuilderShadow { device: 0, p: NvnSamplerParams::default() };
            ovk_nvnSampBuilderSetDefaults(&mut sb);
            ovk_nvnSampBuilderSetMinMag(&mut sb, 2, 1);
            ovk_nvnSampBuilderSetWrap(&mut sb, 3, 4, 5);
            ovk_nvnSampBuilderSetLodClamp(&mut sb, 0.25, 8.5);
            ovk_nvnSampBuilderSetLodBias(&mut sb, -0.5);
            ovk_nvnSampBuilderSetCompare(&mut sb, 1, 6);
            let border = [0.1f32, 0.2, 0.3, 1.0];
            ovk_nvnSampBuilderSetBorderColor(&mut sb, &border);
            ovk_nvnSampBuilderSetMaxAniso(&mut sb, 16.0);
            ovk_nvnSampBuilderSetReduction(&mut sb, 2);

            let mut s1 = NvnSamplerShadow { magic: 0, p: NvnSamplerParams::default() };
            let mut s2 = NvnSamplerShadow { magic: 0, p: NvnSamplerParams::default() };
            assert_eq!(ovk_nvnSampInit(&mut s1, &sb), 1);
            assert_eq!(ovk_nvnSampInit(&mut s2, &sb), 1);
            assert_eq!(ovk_nvnSampCompare(&s1, &s2), 1);

            let (mut mn, mut mg) = (0, 0);
            ovk_nvnSampGetMinMag(&s1, &mut mn, &mut mg);
            assert_eq!((mn, mg), (2, 1));

            let (mut ws, mut wt, mut wr) = (0, 0, 0);
            ovk_nvnSampGetWrap(&s1, &mut ws, &mut wt, &mut wr);
            assert_eq!((ws, wt, wr), (3, 4, 5));

            let (mut lmin, mut lmax) = (0.0f32, 0.0f32);
            ovk_nvnSampGetLodClamp(&s1, &mut lmin, &mut lmax);
            assert_eq!((lmin, lmax), (0.25, 8.5));
            assert_eq!(ovk_nvnSampGetLodBias(&s1), -0.5);

            let (mut cm, mut cf) = (0, 0);
            ovk_nvnSampGetCompare(&s1, &mut cm, &mut cf);
            assert_eq!((cm, cf), (1, 6));

            let mut got_border = [0.0f32; 4];
            ovk_nvnSampGetBorderColor(&s1, &mut got_border);
            assert_eq!(got_border, border);
            assert_eq!(ovk_nvnSampGetMaxAniso(&s1), 16.0);
            assert_eq!(ovk_nvnSampGetReduction(&s1), 2);

            ovk_nvnSampBuilderSetLodBias(&mut sb, 1.0);
            assert_eq!(ovk_nvnSampInit(&mut s2, &sb), 1);
            assert_eq!(ovk_nvnSampCompare(&s1, &s2), 0);

            ovk_nvnSampFinalize(&mut s1);
            ovk_nvnSampFinalize(&mut s2);
        }
    }

    #[test]
    fn reclaims_finalized_overlapping_texture_in_same_pool_and_detaches_slot() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        const SLOT: i32 = 3101;
        let pool_obj = [0u8; 64];
        let mut tex_a_obj = [0u8; 128];
        let mut tex_b_obj = [0u8; 128];
        let pool_key = pool_obj.as_ptr() as u64;
        let tex_a = tex_a_obj.as_mut_ptr() as *mut c_void;
        let tex_b = tex_b_obj.as_mut_ptr() as *mut c_void;

        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    size: 1024 * 1024,
                    ..OuncePool::default()
                }));
            }
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0);

            assert_eq!(ovk_nvnTexInitialize(tex_a, &tb), 1);
            let rec_a = ovk_find_texture(tex_a);
            assert!(!rec_a.is_null());
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, tex_a, core::ptr::null());
            ovk_nvnTexFinalize(tex_a);
            assert!((*rec_a).in_use && (*rec_a).finalized && (*rec_a).slot_refcount == 1);

            // New texture B has a DIFFERENT descriptor overlapping pool offset 0, and finalized A is idle/stale:
            // must reclaim finalized A (leaving it unused or immediately recycled for B) and detach SLOT.
            assert!(!should_reclaim_overlapping_finalized(1, 100, 100 + OVERLAP_RECLAIM_IDLE_FRAMES - 1));
            assert!(should_reclaim_overlapping_finalized(1, 100, 100 + OVERLAP_RECLAIM_IDLE_FRAMES));
            assert!(should_reclaim_overlapping_finalized(0, 100, 100));
            (*rec_a).last_active_frame.store(0, core::sync::atomic::Ordering::Relaxed);
            let mut tb_diff = tb;
            ovk_nvnTexBuilderSetSize2D(&mut tb_diff, 128, 128);
            let pool_ptr = ovk_find_pool(pool_key as usize as *const c_void);
            reclaim_finalized_overlapping_textures(pool_ptr, 0, 128 * 128 * 4, OVERLAP_RECLAIM_IDLE_FRAMES);
            assert_eq!(ovk_nvnTexInitialize(tex_b, &tb_diff), 1);
            let rec_b = ovk_find_texture(tex_b);
            {
                let tbl = NVN_TABLES.lock();
                assert!(tbl.tex_slots[SLOT as usize].tex.is_null(), "slot must detach reclaimed texture");
            }
            assert!(
                !(*rec_a).in_use || core::ptr::eq(rec_a, rec_b),
                "reclaimed texture record must be freed or recycled by the new texture"
            );
            assert_eq!((*rec_b).slot_refcount, 0);

            ovk_nvnTexFinalize(tex_b);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn revives_finalized_exact_matching_texture_and_preserves_slot() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        const SLOT: i32 = 3108;
        let pool_obj = [0u8; 64];
        let mut pool_cpu = [0u8; 64 * 64 * 4];
        let mut tex_a_obj = [0u8; 128];
        let mut tex_b_obj = [0u8; 128];
        let pool_key = pool_obj.as_ptr() as u64;
        let tex_a = tex_a_obj.as_mut_ptr() as *mut c_void;
        let tex_b = tex_b_obj.as_mut_ptr() as *mut c_void;

        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    cpu: pool_cpu.as_mut_ptr(),
                    size: pool_cpu.len(),
                    ..OuncePool::default()
                }));
            }
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0);

            assert_eq!(ovk_nvnTexInitialize(tex_a, &tb), 1);
            let rec_a = ovk_find_texture(tex_a);
            let key_a = (*rec_a).key_obj;
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, tex_a, core::ptr::null());
            (*rec_a).set_content_dirty(false);
            (*rec_a).mark_gpu_written();
            ovk_nvnTexFinalize(tex_a);
            assert!((*rec_a).in_use && (*rec_a).finalized && (*rec_a).slot_refcount == 1);

            // Exact match with gpu_written == true revives rec_a in-place and keeps content_dirty == false.
            assert_eq!(ovk_nvnTexInitialize(tex_b, &tb), 1);
            let rec_b = ovk_find_texture(tex_b);
            assert!(core::ptr::eq(rec_a, rec_b));
            assert_eq!((*rec_b).key_obj, key_a);
            assert!(!(*rec_b).finalized);
            assert_eq!((*rec_b).slot_refcount, 1);
            assert!(!(*rec_b).is_content_dirty());
            {
                let tbl = NVN_TABLES.lock();
                assert!(core::ptr::eq(tbl.tex_slots[SLOT as usize].tex, rec_a));
            }

            // When gpu_written == false and pool has CPU backing, reviving marks content_dirty == true.
            (*rec_b).gpu_written.store(false, core::sync::atomic::Ordering::Relaxed);
            (*rec_b).set_content_dirty(false);
            ovk_nvnTexFinalize(tex_b);
            assert_eq!(ovk_nvnTexInitialize(tex_b, &tb), 1);
            let rec_c = ovk_find_texture(tex_b);
            assert!(core::ptr::eq(rec_a, rec_c));
            assert!((*rec_c).is_content_dirty());

            ovk_nvnTexPoolRegTex(null_mut(), SLOT, core::ptr::null(), core::ptr::null());
            ovk_nvnTexFinalize(tex_b);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn preserves_recently_active_finalized_overlapping_diff_desc_texture() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        const SLOT: i32 = 3109;
        let pool_obj = [0u8; 64];
        let mut tex_a_obj = [0u8; 128];
        let mut tex_b_obj = [0u8; 128];
        let pool_key = pool_obj.as_ptr() as u64;
        let tex_a = tex_a_obj.as_mut_ptr() as *mut c_void;
        let tex_b = tex_b_obj.as_mut_ptr() as *mut c_void;

        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    size: 1024 * 1024,
                    ..OuncePool::default()
                }));
            }
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0);

            assert_eq!(ovk_nvnTexInitialize(tex_a, &tb), 1);
            let rec_a = ovk_find_texture(tex_a);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, tex_a, core::ptr::null());
            let cur = crate::ovk_vk::present::present_count();
            (*rec_a).touch_active_frame(cur);
            ovk_nvnTexFinalize(tex_a);

            let mut tb_diff = tb;
            ovk_nvnTexBuilderSetSize2D(&mut tb_diff, 128, 128);
            assert_eq!(ovk_nvnTexInitialize(tex_b, &tb_diff), 1);
            {
                let tbl = NVN_TABLES.lock();
                assert!(core::ptr::eq(tbl.tex_slots[SLOT as usize].tex, rec_a), "active slot must not be detached");
            }
            assert!((*rec_a).in_use && (*rec_a).finalized && (*rec_a).slot_refcount == 1);

            ovk_nvnTexPoolRegTex(null_mut(), SLOT, core::ptr::null(), core::ptr::null());
            ovk_nvnTexFinalize(tex_b);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn preserves_finalized_non_overlapping_texture_in_same_pool() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        const SLOT: i32 = 3102;
        let pool_obj = [0u8; 64];
        let mut tex_a_obj = [0u8; 128];
        let mut tex_b_obj = [0u8; 128];
        let pool_key = pool_obj.as_ptr() as u64;
        let tex_a = tex_a_obj.as_mut_ptr() as *mut c_void;
        let tex_b = tex_b_obj.as_mut_ptr() as *mut c_void;

        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    size: 1024 * 1024,
                    ..OuncePool::default()
                }));
            }
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0);

            assert_eq!(ovk_nvnTexInitialize(tex_a, &tb), 1);
            let rec_a = ovk_find_texture(tex_a);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, tex_a, core::ptr::null());
            ovk_nvnTexFinalize(tex_a);

            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0x10_0000);
            assert_eq!(ovk_nvnTexInitialize(tex_b, &tb), 1);
            {
                let tbl = NVN_TABLES.lock();
                assert!(core::ptr::eq(tbl.tex_slots[SLOT as usize].tex, rec_a));
            }
            assert!((*rec_a).in_use);

            ovk_nvnTexPoolRegTex(null_mut(), SLOT, core::ptr::null(), core::ptr::null());
            ovk_nvnTexFinalize(tex_b);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn preserves_live_overlapping_texture_in_same_pool() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        const SLOT: i32 = 3103;
        let pool_obj = [0u8; 64];
        let mut tex_a_obj = [0u8; 128];
        let mut tex_b_obj = [0u8; 128];
        let pool_key = pool_obj.as_ptr() as u64;
        let tex_a = tex_a_obj.as_mut_ptr() as *mut c_void;
        let tex_b = tex_b_obj.as_mut_ptr() as *mut c_void;

        unsafe {
            {
                let mut tbl = NVN_TABLES.lock();
                tbl.pools.push(Box::new(OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    size: 1024 * 1024,
                    ..OuncePool::default()
                }));
            }
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0);

            assert_eq!(ovk_nvnTexInitialize(tex_a, &tb), 1);
            let rec_a = ovk_find_texture(tex_a);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, tex_a, core::ptr::null());

            // Live (unfinalized) overlapping texture B must NOT evict live A.
            assert_eq!(ovk_nvnTexInitialize(tex_b, &tb), 1);
            {
                let tbl = NVN_TABLES.lock();
                assert!(core::ptr::eq(tbl.tex_slots[SLOT as usize].tex, rec_a));
            }
            assert!((*rec_a).in_use && !(*rec_a).finalized);

            ovk_nvnTexPoolRegTex(null_mut(), SLOT, core::ptr::null(), core::ptr::null());
            ovk_nvnTexFinalize(tex_a);
            ovk_nvnTexFinalize(tex_b);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn reclaim_finalized_textures_for_pool_detaches_matching_pool_only() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        const SLOT_P: i32 = 3104;
        const SLOT_Q: i32 = 3105;
        let pool_p_obj = [0u8; 64];
        let pool_q_obj = [0u8; 64];
        let mut tex_p_obj = [0u8; 128];
        let mut tex_q_obj = [0u8; 128];
        let key_p = pool_p_obj.as_ptr() as u64;
        let key_q = pool_q_obj.as_ptr() as u64;
        let tex_p = tex_p_obj.as_mut_ptr() as *mut c_void;
        let tex_q = tex_q_obj.as_mut_ptr() as *mut c_void;

        unsafe {
            let ptr_p = {
                let mut tbl = NVN_TABLES.lock();
                let mut bp =
                    Box::new(OuncePool { in_use: true, key_obj: key_p, size: 1024 * 1024, ..OuncePool::default() });
                let ptr_p = &mut *bp as *mut OuncePool;
                tbl.pools.push(bp);
                tbl.pools.push(Box::new(OuncePool {
                    in_use: true,
                    key_obj: key_q,
                    size: 1024 * 1024,
                    ..OuncePool::default()
                }));
                ptr_p
            };
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);

            ovk_nvnTexBuilderSetStorage(&mut tb, key_p, 0);
            assert_eq!(ovk_nvnTexInitialize(tex_p, &tb), 1);
            let rec_p = ovk_find_texture(tex_p);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT_P, tex_p, core::ptr::null());
            ovk_nvnTexFinalize(tex_p);

            ovk_nvnTexBuilderSetStorage(&mut tb, key_q, 0);
            assert_eq!(ovk_nvnTexInitialize(tex_q, &tb), 1);
            let rec_q = ovk_find_texture(tex_q);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT_Q, tex_q, core::ptr::null());
            ovk_nvnTexFinalize(tex_q);

            reclaim_finalized_textures_for_pool(ptr_p);

            {
                let tbl = NVN_TABLES.lock();
                assert!(tbl.tex_slots[SLOT_P as usize].tex.is_null(), "pool P slot must be detached");
                assert!(core::ptr::eq(tbl.tex_slots[SLOT_Q as usize].tex, rec_q), "pool Q slot must remain");
            }
            assert!(!(*rec_p).in_use);
            assert!((*rec_q).in_use);

            ovk_nvnTexPoolRegTex(null_mut(), SLOT_Q, core::ptr::null(), core::ptr::null());
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != key_p && p.key_obj != key_q);
        }
    }

    #[test]
    fn pool_alias_color_texs_tracks_eligible_textures_and_clears_on_finalize() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let pool_obj = [0u8; 64];
        let mut tex_color_obj = [0u8; 128];
        let mut tex_buf_obj = [0u8; 128];
        let mut tex_depth_obj = [0u8; 128];
        let key_pool = pool_obj.as_ptr() as u64;
        let tex_color = tex_color_obj.as_mut_ptr() as *mut c_void;
        let tex_buf = tex_buf_obj.as_mut_ptr() as *mut c_void;
        let tex_depth = tex_depth_obj.as_mut_ptr() as *mut c_void;

        unsafe {
            let ptr_pool = {
                let mut tbl = NVN_TABLES.lock();
                let mut bp =
                    Box::new(OuncePool { in_use: true, key_obj: key_pool, size: 1024 * 1024, ..OuncePool::default() });
                let ptr = &mut *bp as *mut OuncePool;
                tbl.pools.push(bp);
                ptr
            };

            let mut tb = NvnTexBuilderShadow::default();
            // 1. Buffer texture (target=10) must NOT be registered as an alias target.
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 10);
            ovk_nvnTexBuilderSetSize1D(&mut tb, 256);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, key_pool, 0);
            assert_eq!(ovk_nvnTexInitialize(tex_buf, &tb), 1);
            assert_eq!((*ptr_pool).alias_color_tex_count.load(core::sync::atomic::Ordering::Acquire), 0);

            // 2. Depth texture (format=0x33 / D24S8) must NOT be registered.
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x33);
            ovk_nvnTexBuilderSetStorage(&mut tb, key_pool, 0x1000);
            assert_eq!(ovk_nvnTexInitialize(tex_depth, &tb), 1);
            assert_eq!((*ptr_pool).alias_color_tex_count.load(core::sync::atomic::Ordering::Acquire), 0);

            // 3. Uncompressed 2D color texture MUST be registered and then unregistered upon finalize.
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 64, 64);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            ovk_nvnTexBuilderSetStorage(&mut tb, key_pool, 0x2000);
            assert_eq!(ovk_nvnTexInitialize(tex_color, &tb), 1);
            assert_eq!((*ptr_pool).alias_color_tex_count.load(core::sync::atomic::Ordering::Acquire), 1);

            ovk_nvnTexFinalize(tex_color);
            assert_eq!((*ptr_pool).alias_color_tex_count.load(core::sync::atomic::Ordering::Acquire), 0);

            ovk_nvnTexFinalize(tex_depth);
            ovk_nvnTexFinalize(tex_buf);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != key_pool);
        }
    }

    #[test]
    fn tex_pool_reg_tex_skips_identical_reregistration_without_bumping_epoch() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut tex_obj = [0u8; 128];
        let tex = tex_obj.as_mut_ptr() as *mut c_void;
        const SLOT: i32 = 17_100;

        unsafe {
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 32, 32);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            assert_eq!(ovk_nvnTexInitialize(tex, &tb), 1);

            let mut v1 = NvnTexViewShadow::default();
            v1.set_levels(0, 1);

            ovk_nvnTexPoolRegTex(null_mut(), SLOT, tex, &v1);
            let ep1 = crate::ovk_nvn::current_tex_slot_epoch();

            // Exact same texture + view does not drop/rebind or bump TEX_SLOT_EPOCH.
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, tex, &v1);
            assert_eq!(crate::ovk_nvn::current_tex_slot_epoch(), ep1);

            // Different view DOES update and bump TEX_SLOT_EPOCH.
            let mut v2 = NvnTexViewShadow::default();
            v2.set_levels(1, 1);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, tex, &v2);
            assert!(crate::ovk_nvn::current_tex_slot_epoch() > ep1);

            ovk_nvnTexPoolRegTex(null_mut(), SLOT, core::ptr::null(), core::ptr::null());
            ovk_nvnTexFinalize(tex);
        }
    }

    #[test]
    fn reinitializing_stack_temp_texture_does_not_clobber_copied_texture() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut tmp = [0u8; 192];
        let mut dst_big = [0u8; 192];
        let mut dst_small = [0u8; 192];
        const SLOT: i32 = 17_101;

        unsafe {
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 1);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x3d);

            ovk_nvnTexBuilderSetSize2D(&mut tb, 1920, 1080);
            assert_eq!(ovk_nvnTexInitialize(tmp.as_mut_ptr() as *mut c_void, &tb), 1);
            dst_big.copy_from_slice(&tmp);
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, dst_big.as_ptr() as *const c_void, core::ptr::null());

            // Reuse the exact same stack temporary address for an 854x480 texture.
            ovk_nvnTexBuilderSetSize2D(&mut tb, 854, 480);
            assert_eq!(ovk_nvnTexInitialize(tmp.as_mut_ptr() as *mut c_void, &tb), 1);
            dst_small.copy_from_slice(&tmp);

            let big_ptr = ovk_find_texture(dst_big.as_ptr() as *const c_void);
            let small_ptr = ovk_find_texture(dst_small.as_ptr() as *const c_void);
            assert!(!big_ptr.is_null());
            assert!(!small_ptr.is_null());
            assert!(!core::ptr::eq(big_ptr, small_ptr));
            assert_eq!(((*big_ptr).width, (*big_ptr).height), (1920, 1080));
            assert_eq!(((*small_ptr).width, (*small_ptr).height), (854, 480));

            // Finalizing the copied small texture removes only the small record.
            ovk_nvnTexFinalize(dst_small.as_mut_ptr() as *mut c_void);
            assert!(ovk_find_texture(dst_small.as_ptr() as *const c_void).is_null());
            let big_after = ovk_find_texture(dst_big.as_ptr() as *const c_void);
            assert!(!big_after.is_null());
            assert_eq!(((*big_after).width, (*big_after).height), (1920, 1080));

            // Finalizing the copied big texture keeps it alive while in SLOT, then frees on detach.
            ovk_nvnTexFinalize(dst_big.as_mut_ptr() as *mut c_void);
            assert!(!ovk_find_texture(dst_big.as_ptr() as *const c_void).is_null());
            ovk_nvnTexPoolRegTex(null_mut(), SLOT, core::ptr::null(), core::ptr::null());
            assert!(ovk_find_texture(dst_big.as_ptr() as *const c_void).is_null());
        }
    }

    #[test]
    fn tex_compare_matches_distinct_objects_with_identical_params() {
        let _guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut tex_a = [0u8; 192];
        let mut tex_b = [0u8; 192];
        let mut tex_c = [0u8; 192];
        let a = tex_a.as_mut_ptr() as *mut c_void;
        let b = tex_b.as_mut_ptr() as *mut c_void;
        let c = tex_c.as_mut_ptr() as *mut c_void;

        let mut pool_obj = [0u8; 64];
        let pool_key = pool_obj.as_mut_ptr() as usize as u64;
        {
            let mut tbl = NVN_TABLES.lock();
            tbl.pools.push(Box::new(OuncePool {
                in_use: true,
                key_obj: pool_key,
                size: 0x10000,
                ..OuncePool::default()
            }));
        }

        unsafe {
            let mut tb = NvnTexBuilderShadow::default();
            ovk_nvnTexBuilderSetDefaults(&mut tb);
            ovk_nvnTexBuilderSetTarget(&mut tb, 8);
            ovk_nvnTexBuilderSetSize2D(&mut tb, 32, 32);
            ovk_nvnTexBuilderSetLevels(&mut tb, 5);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x3f);
            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0xc000);
            assert_eq!(ovk_nvnTexInitialize(a, &tb), 1);
            assert_eq!(ovk_nvnTexInitialize(b, &tb), 1);

            assert_eq!(ovk_nvnTexCompare(a, a), 1);
            assert_eq!(ovk_nvnTexCompare(a, b), 1);
            assert_eq!(ovk_nvnTexCompare(core::ptr::null(), b), 0);
            assert_eq!(ovk_nvnTexCompare(a, core::ptr::null()), 0);

            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0x10000);
            assert_eq!(ovk_nvnTexInitialize(c, &tb), 1);
            assert_eq!(ovk_nvnTexCompare(a, c), 0);
            ovk_nvnTexFinalize(c);

            ovk_nvnTexBuilderSetStorage(&mut tb, pool_key, 0xc000);
            ovk_nvnTexBuilderSetWidth(&mut tb, 64);
            assert_eq!(ovk_nvnTexInitialize(c, &tb), 1);
            assert_eq!(ovk_nvnTexCompare(a, c), 0);
            ovk_nvnTexFinalize(c);

            ovk_nvnTexBuilderSetWidth(&mut tb, 32);
            ovk_nvnTexBuilderSetFormat(&mut tb, 0x25);
            assert_eq!(ovk_nvnTexInitialize(c, &tb), 1);
            assert_eq!(ovk_nvnTexCompare(a, c), 0);
            ovk_nvnTexFinalize(c);

            ovk_nvnTexBuilderSetFormat(&mut tb, 0x3f);
            ovk_nvnTexBuilderSetSwizzle(&mut tb, 5, 4, 3, 2);
            assert_eq!(ovk_nvnTexInitialize(c, &tb), 1);
            assert_eq!(ovk_nvnTexCompare(a, c), 0);
            ovk_nvnTexFinalize(c);

            ovk_nvnTexFinalize(a);
            ovk_nvnTexFinalize(b);
            NVN_TABLES.lock().pools.retain(|p| p.key_obj != pool_key);
        }
    }
}
