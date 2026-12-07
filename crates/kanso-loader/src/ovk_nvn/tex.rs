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
use kanso_vk::trace_chan::Channel;
use kanso_vk::nvn_shadow::{
    texture_raw_storage_class, texture_storage_class, zcull_storage_size_for_desc,
    NvnSamplerParams, NvnTexBuilderShadow, NvnTexViewShadow, OVK_SAMPLER_MAGIC,
    OVK_VIEW_HAS_LAYERS, OVK_VIEW_HAS_LEVELS,
};

use crate::ovk_nvn::{
    ovk_cpu_ptr_range, ovk_find_pool, ovk_find_program, ovk_find_samp_pool, ovk_find_tex_pool,
    ovk_find_texture, NVN_TABLES,
};
use crate::ovk_types::{
    CachedShader, OunceDescPool, OunceProgram, OunceSampSlot, OunceTexSlot, OunceTexture,
};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::spvpack::compute_nvn_stage_key;
use crate::vk_ffi::VK_NULL_HANDLE;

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
unsafe extern "C" fn ovk_nvnTexBuilderSetSize3D(
    b: *mut NvnTexBuilderShadow,
    w: i32,
    h: i32,
    d: i32,
) {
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
unsafe extern "C" fn ovk_nvnTexBuilderSetSwizzle(
    b: *mut NvnTexBuilderShadow,
    r: i32,
    g: i32,
    bl: i32,
    a: i32,
) {
    if !b.is_null() {
        (*b).swizzle = [r as u8, g as u8, bl as u8, a as u8];
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetDepthStencil(b: *mut NvnTexBuilderShadow, m: i32) {
    if !b.is_null() {
        (*b).depth_stencil_mode = m as u8;
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetPackagedLayout(
    b: *mut NvnTexBuilderShadow,
    lay: *const u8,
) {
    if !b.is_null() {
        (*b).set_packaged_layout(if lay.is_null() { None } else { Some(*lay) });
    }
}
unsafe extern "C" fn ovk_nvnTexBuilderSetPackagedData(
    b: *mut NvnTexBuilderShadow,
    data: *const c_void,
) {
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
    tex_calc_layout(&desc).align as usize
}
unsafe extern "C" fn ovk_nvnTexBuilderGetPackagedData(
    b: *const NvnTexBuilderShadow,
) -> *const c_void {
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
    let sw = if b.is_null() {
        [2u8, 3, 4, 5]
    } else {
        (*b).swizzle
    };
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
unsafe extern "C" fn ovk_nvnTexBuilderGetSparseTile(
    b: *const NvnTexBuilderShadow,
    out: *mut OvkSparseTileLayout,
) {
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
unsafe extern "C" fn ovk_nvnTexBuilderGetViewOffset(
    b: *const NvnTexBuilderShadow,
    v: *const NvnTexViewShadow,
) -> i64 {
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

unsafe extern "C" fn ovk_nvnTexInitialize(
    tex_obj: *mut c_void,
    b: *const NvnTexBuilderShadow,
) -> i32 {
    if tex_obj.is_null() || b.is_null() {
        return 0;
    }
    let key = tex_obj as usize as u64;
    let pool_ptr = ovk_find_pool((*b).pool as usize as *const c_void);
    let fmt_info = nvn_format_info((*b).format);

    // A record that the game has finalized is not taken again: pool slots refer to it, and they keep the
    // texture as it was (see `texture_record_at`).
    let existing_ptr: *mut OunceTexture = {
        let mut tbl = NVN_TABLES.lock();
        tbl.textures
            .iter_mut()
            .find(|t| t.in_use && !t.finalized && t.key_obj == key)
            .map(|t| &mut **t as *mut OunceTexture)
            .unwrap_or(null_mut())
    };
    let saved_refcount = if !existing_ptr.is_null() {
        let rc = (*existing_ptr).slot_refcount;
        crate::ovk_vk::tex::destroy_texture(existing_ptr);
        rc
    } else {
        0
    };

    let t_ptr: *mut OunceTexture = {
        let guard = kanso_shims_tls_enter();
        let entry = {
            let mut tbl = NVN_TABLES.lock();
            let entry = if !existing_ptr.is_null() {
                *existing_ptr = OunceTexture::default();
                existing_ptr
            } else if let Some(t) = tbl
                .textures
                .iter_mut()
                .find(|t| !t.in_use && t.slot_refcount == 0)
            {
                *t.as_mut() = OunceTexture::default();
                &mut **t as *mut OunceTexture
            } else {
                let mut boxed = Box::new(OunceTexture::default());
                let p = &mut *boxed as *mut OunceTexture;
                tbl.textures.push(boxed);
                p
            };
            let t = &mut *entry;
            t.in_use = true;
            t.finalized = false;
            t.slot_refcount = saved_refcount;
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
            entry
        };
        kanso_shims_tls_exit(guard);
        entry
    };

    core::ptr::write_bytes(tex_obj, 0, 16);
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
    let key = tex_obj as usize as u64;
    let (t_ptr, should_destroy) = {
        let mut tbl = NVN_TABLES.lock();
        let Some(at) = super::texture_record_at(&tbl.textures, key) else {
            return;
        };
        let t = &mut tbl.textures[at];
        t.finalized = true;
        (&mut **t as *mut OunceTexture, t.slot_refcount == 0)
    };
    if should_destroy {
        crate::ovk_vk::tex::destroy_texture(t_ptr);
        let mut tbl = NVN_TABLES.lock();
        if let Some(t) = tbl
            .textures
            .iter_mut()
            .find(|t| core::ptr::eq(&***t, t_ptr))
        {
            if t.finalized && t.slot_refcount == 0 {
                t.in_use = false;
            }
        }
    }
}

unsafe extern "C" fn ovk_nvnTexCompare(a: *const c_void, b: *const c_void) -> i32 {
    if a == b {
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
        tex_calc_layout(&(*t).to_desc()).align as usize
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
unsafe extern "C" fn ovk_nvnTexGetSwizzle(
    o: *const c_void,
    r: *mut i32,
    g: *mut i32,
    bl: *mut i32,
    a: *mut i32,
) {
    let t = ovk_find_texture(o);
    let sw = if t.is_null() {
        [2u8, 3, 4, 5]
    } else {
        (*t).swizzle
    };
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
    let pitch = if row_stride > 0 {
        row_stride as usize
    } else {
        region.bytes as usize
    };
    let slice_pitch = if img_stride > 0 {
        img_stride as usize
    } else {
        pitch.saturating_mul(region.rows as usize)
    };
    let Some(len) = region.linear_len(pitch, slice_pitch) else {
        return;
    };
    let addr = (*(*t).pool)
        .gpu_base
        .wrapping_add((*t).pool_offset as u64)
        .wrapping_add(geom.base_offset as u64);
    let mut avail = 0usize;
    let dst_ptr = ovk_cpu_ptr_range(addr, &mut avail) as *mut u8;
    if dst_ptr.is_null() || avail == 0 {
        return;
    }
    let src = core::slice::from_raw_parts(data, len);
    let dst = core::slice::from_raw_parts_mut(dst_ptr, avail);
    // `dst` begins at the level, so the offset of the level is not added a second time.
    let level = kanso_abi::OvkLevelGeom {
        base_offset: 0,
        ..*geom
    };
    let _ = swizzle_region_tegra(&level, region, src, pitch, slice_pitch, dst);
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
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        (*view).min_level as u32
    } else {
        0
    };
    let layer = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LAYERS) != 0 {
        (*view).min_layer as u32
    } else {
        0
    };
    let desc = (*t).to_desc();
    let Some(geom) = tex_level_geom_layer(&desc, mip, layer) else {
        return;
    };
    // `data` has the texels of the region only (the whole level when there is no region): rows of
    // `row_stride` bytes and slices of `img_stride` bytes, or tightly packed when a stride is 0.
    let fi = nvn_format_info(desc.format);
    let region = if reg.is_null() {
        Some(LevelRegion::whole(&geom))
    } else {
        let r = &*reg;
        LevelRegion::from_texels(
            &geom,
            &fi,
            [r.xoffset, r.yoffset, r.zoffset],
            [r.width, r.height, r.depth],
        )
    };
    if reg.is_null() {
        crate::trace!(
            Channel::Texture,
            "write key=0x{:x} whole level mip={} layer={} stride={}",
            tex_obj as usize,
            mip,
            layer,
            row_stride
        );
    } else {
        crate::trace!(
            Channel::Texture,
            "write key=0x{:x} reg=({},{},{} {}x{}x{}) mip={} layer={} stride={}",
            tex_obj as usize,
            (*reg).xoffset,
            (*reg).yoffset,
            (*reg).zoffset,
            (*reg).width,
            (*reg).height,
            (*reg).depth,
            mip,
            layer,
            row_stride
        );
    }

    if let Some(region) = region {
        store_texels_in_pool(t, &geom, &region, data as *const u8, row_stride, img_stride);
    }

    let r = if reg.is_null() {
        NvnCopyRegion {
            xoffset: 0,
            yoffset: 0,
            zoffset: 0,
            width: geom.width as i32,
            height: geom.height as i32,
            depth: geom.depth as i32,
        }
    } else {
        *reg
    };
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
        data as *const u8,
        row_stride.max(0) as usize,
    );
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
    _img_stride: isize,
) {
    let t = ovk_find_texture(tex_obj);
    if t.is_null() || data.is_null() {
        return;
    }
    let mip = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LEVELS) != 0 {
        (*view).min_level as u32
    } else {
        0
    };
    let layer = if !view.is_null() && ((*view).flags & OVK_VIEW_HAS_LAYERS) != 0 {
        (*view).min_layer as u32
    } else {
        0
    };
    let desc = (*t).to_desc();
    let Some(geom) = tex_level_geom_layer(&desc, mip, layer) else {
        return;
    };
    if (*t).vk_created && !(*t).content_dirty && (*t).vk_img != VK_NULL_HANDLE {
        let r = if reg.is_null() {
            NvnCopyRegion {
                xoffset: 0,
                yoffset: 0,
                zoffset: 0,
                width: (*t).width,
                height: (*t).height,
                depth: (*t).depth,
            }
        } else {
            *reg
        };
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
            data as *mut u8,
            row_stride.max(0) as usize,
        );
        return;
    }

    if !(*t).pool.is_null() && (*(*t).pool).in_use {
        let rows = geom.rows.max(1) as usize;
        let pitch = if row_stride > 0 {
            row_stride as usize
        } else {
            geom.row_bytes.max(1) as usize
        };
        let addr = (*(*t).pool)
            .gpu_base
            .wrapping_add((*t).pool_offset as u64)
            .wrapping_add(geom.base_offset as u64);
        let mut avail = 0usize;
        let src_ptr = ovk_cpu_ptr_range(addr, &mut avail);
        if !src_ptr.is_null() && avail > 0 {
            let st = core::slice::from_raw_parts(src_ptr, avail);
            let lin = core::slice::from_raw_parts_mut(data as *mut u8, pitch * rows);
            let geom_rel = kanso_abi::OvkLevelGeom {
                base_offset: 0,
                ..geom
            };
            let _ = deswizzle_level_tegra(&geom_rel, st, lin, pitch);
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
    crate::trace!(
        Channel::Texture,
        "flush key=0x{:x} known={}",
        tex_obj as usize,
        !t.is_null()
    );
    if !t.is_null() {
        (*t).content_dirty = true;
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
unsafe extern "C" fn ovk_nvnTexViewSetSwizzle(
    v: *mut NvnTexViewShadow,
    r: i32,
    g: i32,
    b: i32,
    a: i32,
) {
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
unsafe extern "C" fn ovk_nvnTexViewGetLevels(
    v: *const NvnTexViewShadow,
    min: *mut i32,
    num: *mut i32,
) -> i32 {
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
unsafe extern "C" fn ovk_nvnTexViewGetLayers(
    v: *const NvnTexViewShadow,
    min: *mut i32,
    num: *mut i32,
) -> i32 {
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
unsafe extern "C" fn ovk_nvnTexViewGetDepthStencil(
    v: *const NvnTexViewShadow,
    out: *mut i32,
) -> i32 {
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
unsafe extern "C" fn ovk_nvnTexViewCompare(
    a: *const NvnTexViewShadow,
    b: *const NvnTexViewShadow,
) -> i32 {
    if !a.is_null() && !b.is_null() && *a == *b {
        1
    } else {
        0
    }
}

// ---- TexturePool & SamplerPool & Sampler ----------------------------------

unsafe fn drop_slot_tex_ref(slot_idx: usize) {
    let has_vk_view = {
        let tbl = NVN_TABLES.lock();
        tbl.tex_slots
            .get(slot_idx)
            .map(|s| s.vk_view != VK_NULL_HANDLE)
            .unwrap_or(false)
    };
    if has_vk_view {
        crate::ovk_vk::core::work_lock();
        crate::ovk_vk::core::work_drain_unlocked();
        let guard = kanso_shims_tls_enter();
        crate::ovk_vk::tex::destroy_slot_view_locked(slot_idx);
        kanso_shims_tls_exit(guard);
        crate::ovk_vk::core::work_unlock();
    }
    let destroy_tex: *mut OunceTexture = {
        let mut tbl = NVN_TABLES.lock();
        let Some(slot) = tbl.tex_slots.get_mut(slot_idx) else {
            return;
        };
        let prev = slot.tex;
        slot.tex = null_mut();
        slot.has_view = false;
        slot.vk_storage_ok = false;
        if !prev.is_null() && (*prev).slot_refcount > 0 {
            (*prev).slot_refcount -= 1;
            if (*prev).slot_refcount == 0 && (*prev).finalized {
                prev
            } else {
                null_mut()
            }
        } else {
            null_mut()
        }
    };
    if !destroy_tex.is_null() {
        crate::ovk_vk::tex::destroy_texture(destroy_tex);
        let mut tbl = NVN_TABLES.lock();
        if let Some(t) = tbl
            .textures
            .iter_mut()
            .find(|t| core::ptr::eq(&***t, destroy_tex))
        {
            if t.finalized && t.slot_refcount == 0 {
                t.in_use = false;
            }
        }
    }
}

unsafe extern "C" fn ovk_nvnTexPoolInit(
    tp_obj: *mut c_void,
    mem_pool: *const c_void,
    off: i64,
    n: i32,
) -> i32 {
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
    if let Some(slot) = tbl
        .tex_pools
        .iter_mut()
        .find(|slot| slot.in_use && slot.key_obj == key)
    {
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
    let base = if p.is_null() {
        0
    } else {
        (*p).base_slot as usize
    };
    let slot_idx = base + (id as usize);
    {
        let guard = kanso_shims_tls_enter();
        {
            let mut tbl = NVN_TABLES.lock();
            if tbl.tex_slots.len() <= slot_idx {
                tbl.tex_slots
                    .resize_with(slot_idx + 1, OunceTexSlot::default);
            }
        }
        kanso_shims_tls_exit(guard);
    }
    drop_slot_tex_ref(slot_idx);

    let ot = ovk_find_texture(tex_obj);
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
unsafe extern "C" fn ovk_nvnSampBuilderSetMinMag(
    b: *mut NvnSamplerBuilderShadow,
    mn: i32,
    mg: i32,
) {
    if !b.is_null() {
        (*b).p.min_filter = mn as u8;
        (*b).p.mag_filter = mg as u8;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetWrap(
    b: *mut NvnSamplerBuilderShadow,
    ws: i32,
    wt: i32,
    wr: i32,
) {
    if !b.is_null() {
        (*b).p.wrap_s = ws as u8;
        (*b).p.wrap_t = wt as u8;
        (*b).p.wrap_r = wr as u8;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetLodClamp(
    b: *mut NvnSamplerBuilderShadow,
    lmin: f32,
    lmax: f32,
) {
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
unsafe extern "C" fn ovk_nvnSampBuilderSetCompare(b: *mut NvnSamplerBuilderShadow, m: i32, f: i32) {
    if !b.is_null() {
        (*b).p.compare_mode = m as u8;
        (*b).p.compare_func = f as u8;
    }
}
unsafe extern "C" fn ovk_nvnSampBuilderSetBorderColor(
    b: *mut NvnSamplerBuilderShadow,
    rgba: *const [f32; 4],
) {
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
unsafe extern "C" fn ovk_nvnSampInit(
    s: *mut NvnSamplerShadow,
    b: *const NvnSamplerBuilderShadow,
) -> i32 {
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

unsafe extern "C" fn ovk_nvnSampPoolInit(
    sp_obj: *mut c_void,
    mem_pool: *const c_void,
    off: i64,
    n: i32,
) -> i32 {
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

unsafe extern "C" fn ovk_nvnSampPoolRegSampler(
    sp_obj: *mut c_void,
    id: i32,
    s: *const NvnSamplerShadow,
) {
    if s.is_null() || id < 0 {
        return;
    }
    let p = ovk_find_samp_pool(sp_obj);
    let base = if p.is_null() {
        0
    } else {
        (*p).base_slot as usize
    };
    let slot_idx = base + (id as usize);
    let params = (*s).p;
    let sampler = crate::ovk_vk::pipe::get_or_create_sampler(&params);

    let guard = kanso_shims_tls_enter();
    {
        let mut tbl = NVN_TABLES.lock();
        if tbl.samp_slots.len() <= slot_idx {
            tbl.samp_slots
                .resize_with(slot_idx + 1, OunceSampSlot::default);
        }
        if let Some(slot) = tbl.samp_slots.get_mut(slot_idx) {
            slot.params = params;
            slot.sampler = sampler;
            slot.has_sampler = true;
        }
    }
    kanso_shims_tls_exit(guard);
}

unsafe extern "C" fn ovk_nvnSampPoolRegBuilder(
    sp_obj: *mut c_void,
    id: i32,
    b: *const NvnSamplerBuilderShadow,
) {
    if b.is_null() {
        return;
    }
    let tmp = NvnSamplerShadow {
        magic: OVK_SAMPLER_MAGIC,
        p: (*b).p,
    };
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
    core::ptr::write_bytes(prog, 0, 16);
    let key = prog as usize as u64;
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
        }
    }
    kanso_shims_tls_exit(guard);
    1
}

unsafe extern "C" fn ovk_nvnProgFinalize(prog: *mut c_void) {
    let rec = ovk_find_program(prog);
    if rec.is_null() {
        return;
    }
    for s in 0..6 {
        (*rec).c1_data[s].clear();
        (*rec).shaders[s] = null_mut();
        (*rec).modules[s] = VK_NULL_HANDLE;
    }
    (*rec).in_use = false;
}

unsafe fn set_shaders_common(prog: *mut c_void, count: i32, raw: *const u8, stride: usize) -> i32 {
    if prog.is_null() || count <= 0 || count > 6 || raw.is_null() {
        return 0;
    }
    let mut rec = ovk_find_program(prog);
    if rec.is_null() {
        ovk_nvnProgInitialize(prog, null_mut());
        rec = ovk_find_program(prog);
    }
    if !rec.is_null() {
        for s in 0..6 {
            (*rec).c1_data[s].clear();
            (*rec).shaders[s] = null_mut();
            (*rec).modules[s] = VK_NULL_HANDLE;
        }
        (*rec).stage_count = count;
    }

    for i in 0..(count as usize) {
        let entry = raw.add(i * stride);
        let data = core::ptr::read_unaligned(entry.cast::<u64>());
        let control = core::ptr::read_unaligned(entry.add(8).cast::<usize>()) as *const u8;
        let mut code_avail = 0usize;
        let code_cpu = ovk_cpu_ptr_range(data, &mut code_avail);

        if i == 0 {
            static FIRST_LOG: core::sync::atomic::AtomicBool =
                core::sync::atomic::AtomicBool::new(false);
            if !FIRST_LOG.swap(true, core::sync::atomic::Ordering::Relaxed) {
                log_rust(format_args!(
                    "[ouncevk] first nvnProgramSetShaders count={} data=0x{:x} cpu={:p}",
                    count, data, code_cpu
                ));
            }
        }

        let hash_opt = if !control.is_null() {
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

        if !control.is_null() && !code_cpu.is_null() && code_avail > 0 && !rec.is_null() {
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
                (*rec).c1_data[i] = Vec::from(src);
            }
        }

        if let Some(hash) = hash_opt {
            let st = i as u8;
            let guard = kanso_shims_tls_enter();
            let cs: *mut CachedShader = crate::ovk_vk::shader::get_or_create_shader(
                if code_cpu.is_null() {
                    &[]
                } else {
                    core::slice::from_raw_parts(code_cpu, code_avail)
                },
                hash,
                st,
            );
            kanso_shims_tls_exit(guard);
            if !rec.is_null() {
                (*rec).hashes[i] = hash;
                (*rec).shaders[i] = cs;
                if !cs.is_null() {
                    (*rec).modules[i] = (*cs).module;
                    (*rec).stage_types[i] = (*cs).stage;
                } else {
                    (*rec).stage_types[i] = st;
                }
            }
        }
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
        (
            "nvnTextureBuilderSetDefaults",
            ovk_nvnTexBuilderSetDefaults as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetDevice",
            ovk_nvnTexBuilderSetDevice as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetFlags",
            ovk_nvnTexBuilderSetFlags as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetTarget",
            ovk_nvnTexBuilderSetTarget as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetWidth",
            ovk_nvnTexBuilderSetWidth as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetHeight",
            ovk_nvnTexBuilderSetHeight as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetDepth",
            ovk_nvnTexBuilderSetDepth as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetSize1D",
            ovk_nvnTexBuilderSetSize1D as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetSize2D",
            ovk_nvnTexBuilderSetSize2D as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetSize3D",
            ovk_nvnTexBuilderSetSize3D as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetLevels",
            ovk_nvnTexBuilderSetLevels as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetFormat",
            ovk_nvnTexBuilderSetFormat as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetSamples",
            ovk_nvnTexBuilderSetSamples as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetStride",
            ovk_nvnTexBuilderSetStride as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetSwizzle",
            ovk_nvnTexBuilderSetSwizzle as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetDepthStencilMode",
            ovk_nvnTexBuilderSetDepthStencil as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetPackagedTextureLayout",
            ovk_nvnTexBuilderSetPackagedLayout as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetPackagedTextureData",
            ovk_nvnTexBuilderSetPackagedData as *const () as usize,
        ),
        (
            "nvnTextureBuilderSetStorage",
            ovk_nvnTexBuilderSetStorage as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetDevice",
            ovk_nvnTexBuilderGetDevice as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetFlags",
            ovk_nvnTexBuilderGetFlags as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetTarget",
            ovk_nvnTexBuilderGetTarget as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetWidth",
            ovk_nvnTexBuilderGetWidth as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetHeight",
            ovk_nvnTexBuilderGetHeight as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetDepth",
            ovk_nvnTexBuilderGetDepth as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetLevels",
            ovk_nvnTexBuilderGetLevels as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetFormat",
            ovk_nvnTexBuilderGetFormat as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetSamples",
            ovk_nvnTexBuilderGetSamples as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetStride",
            ovk_nvnTexBuilderGetStride as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetMemoryPool",
            ovk_nvnTexBuilderGetPool as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetMemoryOffset",
            ovk_nvnTexBuilderGetOff as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetStorageSize",
            ovk_nvnTexBuilderGetSize as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetStorageAlignment",
            ovk_nvnTexBuilderGetAlign as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetPackagedTextureData",
            ovk_nvnTexBuilderGetPackagedData as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetStorageClass",
            ovk_nvnTexBuilderGetStorageClass as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetRawStorageClass",
            ovk_nvnTexBuilderGetRawStorageClass as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetZCullStorageSize",
            ovk_nvnTexBuilderGetZCull as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetSwizzle",
            ovk_nvnTexBuilderGetSwizzle as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetDepthStencilMode",
            ovk_nvnTexBuilderGetDepthStencil as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetSparseTileLayout",
            ovk_nvnTexBuilderGetSparseTile as *const () as usize,
        ),
        (
            "nvnTextureBuilderGetViewOffset",
            ovk_nvnTexBuilderGetViewOffset as *const () as usize,
        ),
        (
            "nvnTextureInitialize",
            ovk_nvnTexInitialize as *const () as usize,
        ),
        (
            "nvnTextureFinalize",
            ovk_nvnTexFinalize as *const () as usize,
        ),
        ("nvnTextureCompare", ovk_nvnTexCompare as *const () as usize),
        (
            "nvnTextureGetFlags",
            ovk_nvnTexGetFlags as *const () as usize,
        ),
        (
            "nvnTextureGetTarget",
            ovk_nvnTexGetTarget as *const () as usize,
        ),
        (
            "nvnTextureGetWidth",
            ovk_nvnTexGetWidth as *const () as usize,
        ),
        (
            "nvnTextureGetHeight",
            ovk_nvnTexGetHeight as *const () as usize,
        ),
        (
            "nvnTextureGetDepth",
            ovk_nvnTexGetDepth as *const () as usize,
        ),
        (
            "nvnTextureGetLevels",
            ovk_nvnTexGetLevels as *const () as usize,
        ),
        (
            "nvnTextureGetFormat",
            ovk_nvnTexGetFormat as *const () as usize,
        ),
        (
            "nvnTextureGetSamples",
            ovk_nvnTexGetSamples as *const () as usize,
        ),
        (
            "nvnTextureGetMemoryPool",
            ovk_nvnTexGetPool as *const () as usize,
        ),
        (
            "nvnTextureGetMemoryOffset",
            ovk_nvnTexGetOff as *const () as usize,
        ),
        (
            "nvnTextureGetStorageSize",
            ovk_nvnTexGetSize as *const () as usize,
        ),
        (
            "nvnTextureGetStorageAlignment",
            ovk_nvnTexGetAlign as *const () as usize,
        ),
        (
            "nvnTextureGetStride",
            ovk_nvnTexGetStride as *const () as usize,
        ),
        (
            "nvnTextureGetStorageClass",
            ovk_nvnTexGetStorageClass as *const () as usize,
        ),
        (
            "nvnTextureGetRawStorageClass",
            ovk_nvnTexGetRawStorageClass as *const () as usize,
        ),
        (
            "nvnTextureGetZCullStorageSize",
            ovk_nvnTexGetZCull as *const () as usize,
        ),
        (
            "nvnTextureGetSwizzle",
            ovk_nvnTexGetSwizzle as *const () as usize,
        ),
        (
            "nvnTextureGetDepthStencilMode",
            ovk_nvnTexGetDepthStencil as *const () as usize,
        ),
        (
            "nvnTextureGetSparseTileLayout",
            ovk_nvnTexGetSparseTile as *const () as usize,
        ),
        (
            "nvnTextureGetViewOffset",
            ovk_nvnTexGetViewOffset as *const () as usize,
        ),
        (
            "nvnTextureGetTextureAddress",
            ovk_nvnTexGetTexAddr as *const () as usize,
        ),
        (
            "nvnTextureWriteTexels",
            ovk_nvnTexWriteTexels as *const () as usize,
        ),
        (
            "nvnTextureWriteTexelsStrided",
            ovk_nvnTexWriteTexelsStrided as *const () as usize,
        ),
        (
            "nvnTextureReadTexels",
            ovk_nvnTexReadTexels as *const () as usize,
        ),
        (
            "nvnTextureReadTexelsStrided",
            ovk_nvnTexReadTexelsStrided as *const () as usize,
        ),
        (
            "nvnTextureFlushTexels",
            ovk_nvnTexFlushTexels as *const () as usize,
        ),
        (
            "nvnTextureInvalidateTexels",
            ovk_nvnTexInvalidateTexels as *const () as usize,
        ),
        (
            "nvnTextureViewSetDefaults",
            ovk_nvnTexViewSetDefaults as *const () as usize,
        ),
        (
            "nvnTextureViewSetLevels",
            ovk_nvnTexViewSetLevels as *const () as usize,
        ),
        (
            "nvnTextureViewSetLayers",
            ovk_nvnTexViewSetLayers as *const () as usize,
        ),
        (
            "nvnTextureViewSetFormat",
            ovk_nvnTexViewSetFormat as *const () as usize,
        ),
        (
            "nvnTextureViewSetSwizzle",
            ovk_nvnTexViewSetSwizzle as *const () as usize,
        ),
        (
            "nvnTextureViewSetDepthStencilMode",
            ovk_nvnTexViewSetDepthStencil as *const () as usize,
        ),
        (
            "nvnTextureViewSetTarget",
            ovk_nvnTexViewSetTarget as *const () as usize,
        ),
        (
            "nvnTextureViewGetLevels",
            ovk_nvnTexViewGetLevels as *const () as usize,
        ),
        (
            "nvnTextureViewGetLayers",
            ovk_nvnTexViewGetLayers as *const () as usize,
        ),
        (
            "nvnTextureViewGetFormat",
            ovk_nvnTexViewGetFormat as *const () as usize,
        ),
        (
            "nvnTextureViewGetTarget",
            ovk_nvnTexViewGetTarget as *const () as usize,
        ),
        (
            "nvnTextureViewGetDepthStencilMode",
            ovk_nvnTexViewGetDepthStencil as *const () as usize,
        ),
        (
            "nvnTextureViewGetSwizzle",
            ovk_nvnTexViewGetSwizzle as *const () as usize,
        ),
        (
            "nvnTextureViewCompare",
            ovk_nvnTexViewCompare as *const () as usize,
        ),
        (
            "nvnTexturePoolInitialize",
            ovk_nvnTexPoolInit as *const () as usize,
        ),
        (
            "nvnTexturePoolFinalize",
            ovk_nvnTexPoolFinalize as *const () as usize,
        ),
        (
            "nvnTexturePoolRegisterTexture",
            ovk_nvnTexPoolRegTex as *const () as usize,
        ),
        (
            "nvnTexturePoolRegisterImage",
            ovk_nvnTexPoolRegTex as *const () as usize,
        ),
        (
            "nvnTexturePoolGetMemoryPool",
            ovk_nvnTexPoolGetMemPool as *const () as usize,
        ),
        (
            "nvnTexturePoolGetMemoryOffset",
            ovk_nvnTexPoolGetMemOff as *const () as usize,
        ),
        (
            "nvnTexturePoolGetSize",
            ovk_nvnTexPoolGetSize as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetDefaults",
            ovk_nvnSampBuilderSetDefaults as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetDevice",
            ovk_nvnSampBuilderSetDevice as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetMinMagFilter",
            ovk_nvnSampBuilderSetMinMag as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetWrapMode",
            ovk_nvnSampBuilderSetWrap as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetLodClamp",
            ovk_nvnSampBuilderSetLodClamp as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetLodBias",
            ovk_nvnSampBuilderSetLodBias as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetCompare",
            ovk_nvnSampBuilderSetCompare as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetBorderColor",
            ovk_nvnSampBuilderSetBorderColor as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetMaxAnisotropy",
            ovk_nvnSampBuilderSetMaxAniso as *const () as usize,
        ),
        (
            "nvnSamplerBuilderSetReductionFilter",
            ovk_nvnSampBuilderSetReduction as *const () as usize,
        ),
        (
            "nvnSamplerBuilderGetDevice",
            ovk_nvnSampBuilderGetDevice as *const () as usize,
        ),
        (
            "nvnSamplerInitialize",
            ovk_nvnSampInit as *const () as usize,
        ),
        (
            "nvnSamplerFinalize",
            ovk_nvnSampFinalize as *const () as usize,
        ),
        (
            "nvnSamplerPoolInitialize",
            ovk_nvnSampPoolInit as *const () as usize,
        ),
        (
            "nvnSamplerPoolFinalize",
            ovk_nvnSampPoolFinalize as *const () as usize,
        ),
        (
            "nvnSamplerPoolRegisterSampler",
            ovk_nvnSampPoolRegSampler as *const () as usize,
        ),
        (
            "nvnSamplerPoolRegisterSamplerBuilder",
            ovk_nvnSampPoolRegBuilder as *const () as usize,
        ),
        (
            "nvnSamplerPoolGetMemoryPool",
            ovk_nvnSampPoolGetMemPool as *const () as usize,
        ),
        (
            "nvnSamplerPoolGetMemoryOffset",
            ovk_nvnSampPoolGetMemOff as *const () as usize,
        ),
        (
            "nvnSamplerPoolGetSize",
            ovk_nvnSampPoolGetSize as *const () as usize,
        ),
        (
            "nvnProgramInitialize",
            ovk_nvnProgInitialize as *const () as usize,
        ),
        (
            "nvnProgramFinalize",
            ovk_nvnProgFinalize as *const () as usize,
        ),
        (
            "nvnProgramSetShaders",
            ovk_nvnProgSetShaders as *const () as usize,
        ),
        (
            "nvnProgramSetShadersExt",
            ovk_nvnProgSetShadersExt as *const () as usize,
        ),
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
                (
                    tbl.tex_slots[SLOT_A as usize].tex,
                    tbl.tex_slots[SLOT_B as usize].tex,
                )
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
            assert_eq!(
                ovk_nvnTexBuilderGetStorageClass(&b as *const _ as *const c_void),
                0
            );
            assert_eq!(
                ovk_nvnTexBuilderGetRawStorageClass(&b as *const _ as *const c_void),
                1
            );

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
            assert!(
                !ovk_find_texture(tex).is_null(),
                "must remain live while slot_refcount > 0"
            );
            {
                let _tbl = NVN_TABLES.lock();
                (*t_ptr).slot_refcount = 0;
            }
            ovk_nvnTexFinalize(tex);
            assert!(
                ovk_find_texture(tex).is_null(),
                "must clear in_use when refcount reaches 0"
            );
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
}
