use core::ptr;

use kanso_abi::{
    OvkFormatInfo, OvkLevelGeom, OvkProcEntry, OvkSparseTileLayout, OvkTexDesc, OvkTexLayout,
};
use kanso_nvn::device::kanso_nvn_device_get_integer;
use kanso_nvn::format::{nvn_format_info, nvn_swizzle_to_vk, nvn_to_vk_vertex_format};
use kanso_nvn::layout::{tex_calc_layout, tex_level_geom_layer};
use kanso_nvn::sparse::{tex_sparse_tile_layout, tex_view_offset};
use kanso_nvn::state::fill_state_procs;
use kanso_nvn::swizzle::{deswizzle_level_tegra, swizzle_level_tegra};
use kanso_nvn::vspace::with_global_vspace;

#[used]
static _KEEP_NVN_DEV_INT: unsafe extern "C" fn(*const core::ffi::c_void, i32, *mut i32) =
    kanso_nvn_device_get_integer;

#[no_mangle]
pub extern "C" fn ovk_nvn_format_info(nvn_fmt: i32) -> OvkFormatInfo {
    nvn_format_info(nvn_fmt)
}

/// # Safety
/// Pointer outputs (`out_fmt`, `out_bpp`, `out_depth`, `out_stencil`, `out_compressed`) must be null or valid aligned/writable pointers.
#[no_mangle]
pub unsafe extern "C" fn ovk_nvn_to_vk_format(
    nvn_fmt: i32,
    out_fmt: *mut u32,
    out_bpp: *mut u32,
    out_depth: *mut bool,
    out_stencil: *mut bool,
    out_compressed: *mut bool,
) -> bool {
    let info = nvn_format_info(nvn_fmt);
    if !out_fmt.is_null() {
        ptr::write_unaligned(out_fmt, info.vk_fmt);
    }
    if !out_bpp.is_null() {
        ptr::write_unaligned(out_bpp, u32::from(info.bytes_per_block));
    }
    if !out_depth.is_null() {
        ptr::write_unaligned(out_depth, info.is_depth);
    }
    if !out_stencil.is_null() {
        ptr::write_unaligned(out_stencil, info.is_stencil);
    }
    if !out_compressed.is_null() {
        ptr::write_unaligned(out_compressed, info.is_compressed);
    }
    info.valid
}

#[no_mangle]
pub extern "C" fn ovk_nvn_to_vk_vertex_format(nvn_fmt: u32) -> u32 {
    nvn_to_vk_vertex_format(nvn_fmt)
}

#[no_mangle]
pub extern "C" fn ovk_nvn_swizzle_to_vk(s: u8) -> u32 {
    nvn_swizzle_to_vk(s)
}

/// # Safety
/// `desc` and `out` must be null or valid pointers to `OvkTexDesc` / `OvkTexLayout`.
#[no_mangle]
pub unsafe extern "C" fn kanso_nvn_tex_calc_layout(
    desc: *const OvkTexDesc,
    out: *mut OvkTexLayout,
) {
    if out.is_null() {
        return;
    }
    if desc.is_null() {
        ptr::write_unaligned(out, OvkTexLayout::default());
        return;
    }
    ptr::write_unaligned(out, tex_calc_layout(&*desc));
}

/// # Safety
/// `desc` and `out` must be null or valid pointers to `OvkTexDesc` / `OvkLevelGeom`.
#[no_mangle]
pub unsafe extern "C" fn kanso_nvn_tex_level_geometry(
    desc: *const OvkTexDesc,
    level: u32,
    layer: u32,
    out: *mut OvkLevelGeom,
) -> bool {
    if desc.is_null() || out.is_null() {
        return false;
    }
    match tex_level_geom_layer(&*desc, level, layer) {
        Some(geom) => {
            ptr::write_unaligned(out, geom);
            true
        }
        None => false,
    }
}

/// # Safety
/// `desc` and `out` must be null or valid pointers to `OvkTexDesc` / `OvkSparseTileLayout`.
#[no_mangle]
pub unsafe extern "C" fn kanso_nvn_tex_sparse_tile_layout(
    desc: *const OvkTexDesc,
    out: *mut OvkSparseTileLayout,
) {
    if out.is_null() {
        return;
    }
    if desc.is_null() {
        ptr::write_unaligned(out, OvkSparseTileLayout::default());
        return;
    }
    ptr::write_unaligned(out, tex_sparse_tile_layout(&*desc));
}

/// # Safety
/// `desc` must be null or point to a valid `OvkTexDesc`.
#[no_mangle]
pub unsafe extern "C" fn kanso_nvn_tex_view_offset(
    desc: *const OvkTexDesc,
    has_levels: bool,
    min_level: u32,
    has_layers: bool,
    min_layer: u32,
) -> i64 {
    if desc.is_null() {
        return 0;
    }
    tex_view_offset(&*desc, has_levels, min_level, has_layers, min_layer)
}

/// # Safety
/// `g`, `storage` (`storage_len` bytes), and `linear` (`linear_len` bytes) must be valid non-null buffers.
#[no_mangle]
pub unsafe extern "C" fn ovk_deswizzle_level_tegra(
    g: *const OvkLevelGeom,
    storage: *const u8,
    storage_len: usize,
    linear: *mut u8,
    pitch: usize,
    linear_len: usize,
) -> bool {
    if g.is_null() || storage.is_null() || linear.is_null() || storage_len == 0 || linear_len == 0 {
        return false;
    }
    let st = core::slice::from_raw_parts(storage, storage_len);
    let lin = core::slice::from_raw_parts_mut(linear, linear_len);
    deswizzle_level_tegra(&*g, st, lin, pitch)
}

/// # Safety
/// `g`, `linear` (`linear_len` bytes), and `storage` (`storage_len` bytes) must be valid non-null buffers.
#[no_mangle]
pub unsafe extern "C" fn ovk_swizzle_level_tegra(
    g: *const OvkLevelGeom,
    linear: *const u8,
    pitch: usize,
    linear_len: usize,
    storage: *mut u8,
    storage_len: usize,
) -> bool {
    if g.is_null() || linear.is_null() || storage.is_null() || linear_len == 0 || storage_len == 0 {
        return false;
    }
    let lin = core::slice::from_raw_parts(linear, linear_len);
    let st = core::slice::from_raw_parts_mut(storage, storage_len);
    swizzle_level_tegra(&*g, lin, pitch, st)
}

/// # Safety
/// `out` must be null or point to at least `cap` writable `OvkProcEntry` elements.
#[no_mangle]
pub unsafe extern "C" fn ovk_nvn_state_procs(out: *mut OvkProcEntry, cap: usize) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    fill_state_procs(core::slice::from_raw_parts_mut(out, cap))
}

#[no_mangle]
pub extern "C" fn kanso_nvn_vspace_alloc_pool(size: u64) -> u64 {
    with_global_vspace(|vs| vs.alloc_pool_va(size).unwrap_or(0))
}

#[no_mangle]
pub extern "C" fn kanso_nvn_vspace_free_pool(pool_va: u64) -> bool {
    with_global_vspace(|vs| vs.unmap_pool(pool_va))
}

#[no_mangle]
pub extern "C" fn kanso_nvn_vspace_map_range(
    gpu_start: u64,
    size: u64,
    cpu_base: *const u8,
) -> bool {
    with_global_vspace(|vs| vs.map_range(gpu_start, size, cpu_base))
}

#[no_mangle]
pub extern "C" fn kanso_nvn_vspace_unmap_range(gpu_start: u64, size: u64) -> bool {
    with_global_vspace(|vs| vs.unmap_range(gpu_start, size))
}

/// # Safety
/// `out_avail` must be null or point to writable `usize` storage.
#[no_mangle]
pub unsafe extern "C" fn kanso_nvn_vspace_resolve_cpu(
    gpu_addr: u64,
    out_avail: *mut usize,
) -> *const u8 {
    with_global_vspace(|vs| match vs.resolve_cpu_ptr(gpu_addr) {
        Some((ptr, avail)) => {
            if !out_avail.is_null() {
                ptr::write_unaligned(out_avail, avail);
            }
            ptr
        }
        None => ptr::null(),
    })
}
