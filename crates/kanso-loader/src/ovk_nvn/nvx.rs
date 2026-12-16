#![allow(dead_code, non_snake_case)]

use core::ffi::{c_char, c_void, CStr};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use kanso_nvn::layout::tex_calc_layout;

use super::device::{NvnSyncInline, NVN_SYNC_MAGIC};
use crate::ovk_nvn::{ovk_cpu_ptr_range, ovk_find_texture, NVN_TABLES};
use crate::shims::core::log_rust;

const NV_COLOR_FORMAT_R8_V1: u64 = 0x0000_000E_0920_0408;
const NV_COLOR_FORMAT_RG8_V1: u64 = 0x0000_000E_0844_0710;
const NV_COLOR_FORMAT_RGBA8_V1: u64 = 0x0000_0001_0053_2120;
const NV_COLOR_FORMAT_BGRA8_V1: u64 = 0x0000_0001_0A53_2120;
const NV_COLOR_FORMAT_RGB565_V1: u64 = 0x0000_0001_0A88_1210;
const NV_COLOR_FORMAT_RGBX8_V1: u64 = 0x0000_0001_00D1_2120;

const NV_COLOR_FORMAT_R8_V2: u64 = 0x0000_000F_1240_0408;
const NV_COLOR_FORMAT_RG8_V2: u64 = 0x0000_000F_1088_0710;
const NV_COLOR_FORMAT_RGBA8_V2: u64 = 0x0000_0002_00A6_2120;
const NV_COLOR_FORMAT_BGRA8_V2: u64 = 0x0000_0002_14A6_2120;
const NV_COLOR_FORMAT_RGB565_V2: u64 = 0x0000_0002_1510_1210;
const NV_COLOR_FORMAT_RGBX8_V2: u64 = 0x0000_0002_01A2_2120;

const NVRMSURFACE_LAYOUT_PITCH: u32 = 1;
const NVRMSURFACE_LAYOUT_BLOCKLINEAR: u32 = 3;
const NV_KIND_BLOCKLINEAR: u32 = 0xfe;

static NVX_SURFACE_LOGS: AtomicU32 = AtomicU32::new(0);
const MAX_NVX_SURFACE_LOGS: u32 = 8;
static NV_COLOR_FORMAT_ABI: AtomicU8 = AtomicU8::new(0);
static VIC_DIRTY_LOGGED: AtomicBool = AtomicBool::new(false);
static NVX_EXPORTED_TEX_COUNT: AtomicU32 = AtomicU32::new(0);

pub(crate) fn dec_nvx_exported_count() {
    let mut cur = NVX_EXPORTED_TEX_COUNT.load(Ordering::Acquire);
    while cur > 0 {
        match NVX_EXPORTED_TEX_COUNT.compare_exchange_weak(cur, cur - 1, Ordering::Release, Ordering::Acquire) {
            Ok(_) => break,
            Err(next) => cur = next,
        }
    }
}

/// Retail 88-byte `NvRmSurface` layout returned by `nvnTextureGetNvRmSurfaceNVX`
/// (verified from Pikmin 4 `sdk` at `0x46c670`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NvRmSurface {
    pub width: u32,
    pub height: u32,
    pub color_format: u64,
    pub layout: u32,
    pub pitch: u32,
    pub h_mem: u32,
    pub offset: u32,
    pub kind: u32,
    pub block_height_log2: u32,
    pub _pad0: [u32; 4],
    pub size: u64,
    pub _pad1: [u64; 3],
}

const _: () = assert!(core::mem::size_of::<NvRmSurface>() == 88);

unsafe fn probe_nv_color_format_v2(to_string: unsafe extern "C" fn(u64) -> *const c_char) -> bool {
    let p = to_string(NV_COLOR_FORMAT_RGBA8_V2);
    !p.is_null() && CStr::from_ptr(p).to_str() == Ok("A8B8G8R8")
}

unsafe fn is_nv_color_format_v2() -> bool {
    match NV_COLOR_FORMAT_ABI.load(Ordering::Acquire) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    let sym =
        crate::shims::active_linker_with_mut(|l| l.find_module_symbol("NvColorFormatToString")).flatten().unwrap_or(0);
    let v2 = if sym != 0 {
        let to_string: unsafe extern "C" fn(u64) -> *const c_char = core::mem::transmute(sym);
        probe_nv_color_format_v2(to_string)
    } else {
        false
    };
    NV_COLOR_FORMAT_ABI.store(if v2 { 2 } else { 1 }, Ordering::Release);
    log_rust(format_args!("[ouncevk] NvColorFormat ABI: {}", if v2 { "v2 (SDK 18+)" } else { "v1" }));
    v2
}

fn nvn_format_to_nv_color_format_with_abi(format: i32, bpp: u32, v2: bool) -> u64 {
    let (r8, rg8, rgba8, bgra8, rgb565, rgbx8) = if v2 {
        (
            NV_COLOR_FORMAT_R8_V2,
            NV_COLOR_FORMAT_RG8_V2,
            NV_COLOR_FORMAT_RGBA8_V2,
            NV_COLOR_FORMAT_BGRA8_V2,
            NV_COLOR_FORMAT_RGB565_V2,
            NV_COLOR_FORMAT_RGBX8_V2,
        )
    } else {
        (
            NV_COLOR_FORMAT_R8_V1,
            NV_COLOR_FORMAT_RG8_V1,
            NV_COLOR_FORMAT_RGBA8_V1,
            NV_COLOR_FORMAT_BGRA8_V1,
            NV_COLOR_FORMAT_RGB565_V1,
            NV_COLOR_FORMAT_RGBX8_V1,
        )
    };
    match format {
        0x01 => r8,
        0x0d => rg8,
        0x25 | 0x38 => rgba8,
        0x37 | 0x6d => bgra8,
        0x3c => rgb565,
        0x9a | 0x9c => rgbx8,
        _ => {
            if bpp == 4 {
                rgba8
            } else {
                0
            }
        }
    }
}

unsafe fn resolve_tex_cpu_base(pool: *const crate::ovk_types::OuncePool, pool_offset: i64) -> u64 {
    if pool.is_null() || pool_offset < 0 {
        return 0;
    }
    let (in_use, is_virt, pool_cpu, pool_size, pool_gpu) = {
        let _tbl = NVN_TABLES.lock();
        let p = &*pool;
        (p.in_use, p.is_virtual, p.cpu, p.size, p.gpu_base)
    };
    if !in_use {
        return 0;
    }
    if !is_virt && !pool_cpu.is_null() {
        let off = pool_offset as usize;
        if off < pool_size {
            return pool_cpu.add(off) as u64;
        }
        return 0;
    }
    let mut avail = 0usize;
    ovk_cpu_ptr_range(pool_gpu.wrapping_add(pool_offset as u64), &mut avail) as u64
}

pub(crate) unsafe extern "C" fn ovk_nvnTextureGetNvRmSurfaceNVX(
    tex_obj: *const c_void,
    _view: *const c_void,
    out: *mut NvRmSurface,
) {
    if out.is_null() {
        return;
    }
    *out = NvRmSurface::default();
    let t = ovk_find_texture(tex_obj);
    if t.is_null() {
        return;
    }

    let (
        desc,
        width,
        height,
        format,
        stride,
        bpp,
        pool,
        pool_offset,
        existing_handle,
        existing_cpu_addr,
        existing_cpu_size,
    ) = {
        let _tbl = NVN_TABLES.lock();
        let tr = &*t;
        (
            tr.to_desc(),
            tr.width,
            tr.height,
            tr.format,
            tr.stride,
            tr.bpp,
            tr.pool,
            tr.pool_offset,
            tr.nvx_nvmap_handle,
            tr.nvx_cpu_addr,
            tr.nvx_cpu_size,
        )
    };

    let w = width.max(1) as u32;
    let h = height.max(1) as u32;
    let bpp = bpp.max(1);
    let tex_layout = tex_calc_layout(&desc);
    let tex_cpu_base = resolve_tex_cpu_base(pool, pool_offset);
    let mut page_off = 0u32;
    let mut h_mem = 0u32;

    let vic_p = ((w.saturating_mul(bpp)) + 255) & !255;
    let vic_lin_sz = (vic_p as usize).saturating_mul(h as usize);
    let page_off_preview = (tex_cpu_base & 0xFFF) as u32;
    let prefer_vic_pitch = !tex_layout.linear
        && desc.target == 1
        && desc.levels <= 1
        && desc.depth <= 1
        && bpp == 4
        && matches!(format, 0x25 | 0x38 | 0x37 | 0x6d | 0x9a | 0x9c)
        && vic_p > 0
        && vic_lin_sz > 0
        && vic_lin_sz <= tex_layout.size
        && (page_off_preview % 256) == 0;

    let kind_u8 = if tex_layout.linear || prefer_vic_pitch { 0u8 } else { NV_KIND_BLOCKLINEAR as u8 };

    if tex_cpu_base != 0 {
        let page_base = tex_cpu_base & !0xFFF;
        page_off = page_off_preview;
        let slice_size = (page_off as usize).saturating_add(tex_layout.size.max(0x1000));
        let aligned_size = ((slice_size.saturating_add(0xFFF)) & !0xFFF).min(u32::MAX as usize) as u32;

        if existing_handle != 0 && existing_cpu_addr == page_base && existing_cpu_size >= u64::from(aligned_size) {
            h_mem = existing_handle;
        } else if let Some(new_handle) = crate::nvdrv::register_external_mem(page_base, aligned_size, 0x1000, kind_u8) {
            if existing_handle != 0 {
                crate::nvdrv::release_external_mem(existing_handle);
            }
            {
                let _tbl = NVN_TABLES.lock();
                if (*t).in_use {
                    if (*t).nvx_nvmap_handle == 0 && new_handle != 0 {
                        NVX_EXPORTED_TEX_COUNT.fetch_add(1, Ordering::Release);
                    }
                    (*t).nvx_nvmap_handle = new_handle;
                    (*t).nvx_cpu_addr = page_base;
                    (*t).nvx_cpu_size = u64::from(aligned_size);
                }
            }
            h_mem = new_handle;
        }
    }

    let (layout, kind, block_height_log2, pitch, surf_size) = if tex_layout.linear {
        let align = tex_layout.align.max(1);
        let p = if stride != 0 { stride } else { ((w.saturating_mul(bpp)) + align - 1) & !(align - 1) };
        (NVRMSURFACE_LAYOUT_PITCH, 0u32, 0u32, p, tex_layout.size as u64)
    } else if prefer_vic_pitch {
        (NVRMSURFACE_LAYOUT_PITCH, 0u32, 0u32, vic_p, vic_lin_sz as u64)
    } else {
        let p = (w.saturating_mul(bpp) + 63) & !63;
        (NVRMSURFACE_LAYOUT_BLOCKLINEAR, NV_KIND_BLOCKLINEAR, tex_layout.tile_h, p, tex_layout.size as u64)
    };

    *out = NvRmSurface {
        width: w,
        height: h,
        color_format: nvn_format_to_nv_color_format_with_abi(format, bpp, is_nv_color_format_v2()),
        layout,
        pitch,
        h_mem,
        offset: page_off,
        kind,
        block_height_log2,
        _pad0: [0; 4],
        size: surf_size,
        _pad1: [0; 3],
    };

    if NVX_SURFACE_LOGS.fetch_add(1, Ordering::Relaxed) < MAX_NVX_SURFACE_LOGS {
        log_rust(format_args!(
            "[ouncevk] nvnTextureGetNvRmSurfaceNVX: {}x{} fmt=0x{:x} nvfmt=0x{:x} layout={} pitch={} h_mem={} off=0x{:x} size=0x{:x}",
            (*out).width,
            (*out).height,
            format,
            (*out).color_format,
            (*out).layout,
            (*out).pitch,
            (*out).h_mem,
            (*out).offset,
            (*out).size,
        ));
    }
}

pub(crate) unsafe extern "C" fn ovk_nvnSyncGetNvRmSyncNVX(sync: *const NvnSyncInline, out_rm_sync: *mut u8) -> i32 {
    if !sync.is_null() && (*sync).magic == NVN_SYNC_MAGIC && (*sync).seq != 0 {
        crate::ovk_vk::core::wait_for_seq_and_drain((*sync).seq);
    }
    if !out_rm_sync.is_null() {
        // An empty NvRmSync (vtable == 0) keeps kind == 1 at +8 so NvRmSyncGetFd returns -1 and NvRmSyncClose no-ops.
        if core::ptr::read_unaligned(out_rm_sync.cast::<u64>()) == 0 {
            core::ptr::write_unaligned(out_rm_sync.add(8).cast::<u32>(), 1);
        }
    }
    1
}

pub(crate) unsafe extern "C" fn ovk_nvnSyncInitializeFromNvRmSyncNVX(
    sync: *mut NvnSyncInline,
    _dev: *mut c_void,
    _rm_sync: *const c_void,
) -> i32 {
    if !sync.is_null() {
        *sync = NvnSyncInline { magic: NVN_SYNC_MAGIC, _pad: 0, seq: 0 };
    }
    1
}

/// Marks any live `nvx`-exported or pool-backed textures whose CPU backing overlaps `[cpu, cpu + size)`
/// as dirty so the next Vulkan submission uploads frames written by VIC. Caller must hold no spinlocks.
pub(crate) fn mark_textures_dirty_for_cpu_range(cpu: u64, size: u64, linear_pitch: u32) {
    if cpu == 0 || size == 0 {
        return;
    }
    let end = cpu.saturating_add(size);
    let mut nvx_hits = 0u32;
    let mut pool_hits = 0u32;
    let mut tex_hits = 0u32;
    let nvx_count = NVX_EXPORTED_TEX_COUNT.load(Ordering::Acquire);
    {
        let mut tbl = NVN_TABLES.lock();
        let crate::ovk_types::OvkNvnTables { pools, pool_cpu_ranges, textures, .. } = &mut *tbl;

        // Collect indices of non-virtual pools whose CPU backing overlaps the VIC output range.
        let mut hit_pool_idxs: [usize; 16] = [0; 16];
        let mut n_pools = 0usize;
        let first_range = pool_cpu_ranges.partition_point(|&(_, pe, _)| pe <= cpu);
        for &(ps, _pe, idx) in &pool_cpu_ranges[first_range..] {
            if ps >= end {
                break;
            }
            if pools.get(idx).is_some_and(|p| p.in_use && !p.is_virtual && !p.cpu.is_null() && p.size > 0) {
                pool_hits = pool_hits.saturating_add(1);
                if n_pools < hit_pool_idxs.len() {
                    hit_pool_idxs[n_pools] = idx;
                    n_pools += 1;
                }
            }
        }

        if nvx_count > 0 {
            for t in textures.iter_mut() {
                if !t.in_use {
                    continue;
                }
                if t.nvx_nvmap_handle != 0 && t.nvx_cpu_addr != 0 && t.nvx_cpu_size != 0 {
                    let t_start = t.nvx_cpu_addr;
                    let t_end = t_start.saturating_add(t.nvx_cpu_size);
                    if cpu < t_end && t_start < end {
                        t.set_content_dirty(true);
                        t.dirty_by = crate::ovk_vk::upload_stats::Reason::Immediate as u8;
                        t.nvx_linear_pitch = linear_pitch;
                        nvx_hits = nvx_hits.saturating_add(1);
                    }
                }
            }
        }

        for &pool_idx in &hit_pool_idxs[..n_pools] {
            let p = &pools[pool_idx];
            if p.flushable_texs.is_empty() {
                continue;
            }
            let p_cpu = p.cpu as usize as u64;
            let p_size = p.size as u64;
            for &(t_off_start, t_off_end, tex_idx) in &p.flushable_texs {
                if t_off_start >= p_size {
                    continue;
                }
                let t_start = p_cpu.saturating_add(t_off_start);
                let t_end = p_cpu.saturating_add(t_off_end.min(p_size));
                if cpu < t_end && t_start < end {
                    if let Some(t) = textures.get_mut(tex_idx as usize) {
                        if t.in_use && t.nvx_nvmap_handle == 0 {
                            t.set_content_dirty(true);
                            t.dirty_by = crate::ovk_vk::upload_stats::Reason::Immediate as u8;
                            if linear_pitch != 0 && (t.flags & kanso_vk::nvn_shadow::OVK_TEX_FLAG_LINEAR) == 0 {
                                t.nvx_linear_pitch = linear_pitch;
                            }
                            tex_hits = tex_hits.saturating_add(1);
                        }
                    }
                }
            }
        }
    }
    if !VIC_DIRTY_LOGGED.swap(true, Ordering::Relaxed) {
        log_rust(format_args!(
            "[ouncevk] first VIC dirty check: cpu=0x{cpu:x} size=0x{size:x} linear_pitch={linear_pitch} nvx_hits={nvx_hits} pool_hits={pool_hits} tex_hits={tex_hits}"
        ));
    }
}

pub fn register_nvx_procs(table: &mut alloc::collections::BTreeMap<&'static str, usize>) {
    table.insert("nvnTextureGetNvRmSurfaceNVX", ovk_nvnTextureGetNvRmSurfaceNVX as *const () as usize);
    table.insert("nvnSyncGetNvRmSyncNVX", ovk_nvnSyncGetNvRmSyncNVX as *const () as usize);
    table.insert("nvnSyncInitializeFromNvRmSyncNVX", ovk_nvnSyncInitializeFromNvRmSyncNVX as *const () as usize);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use core::ptr::null_mut;

    use crate::ovk_nvn::kanso_ouncevk_get_proc_address;
    use crate::ovk_types::OuncePool;
    use crate::ovk_types::OunceTexture;

    #[test]
    fn nv_rm_surface_matches_retail_offsets() {
        assert_eq!(core::mem::size_of::<NvRmSurface>(), 88);
        assert_eq!(core::mem::offset_of!(NvRmSurface, width), 0x00);
        assert_eq!(core::mem::offset_of!(NvRmSurface, height), 0x04);
        assert_eq!(core::mem::offset_of!(NvRmSurface, color_format), 0x08);
        assert_eq!(core::mem::offset_of!(NvRmSurface, layout), 0x10);
        assert_eq!(core::mem::offset_of!(NvRmSurface, pitch), 0x14);
        assert_eq!(core::mem::offset_of!(NvRmSurface, h_mem), 0x18);
        assert_eq!(core::mem::offset_of!(NvRmSurface, offset), 0x1c);
        assert_eq!(core::mem::offset_of!(NvRmSurface, kind), 0x20);
        assert_eq!(core::mem::offset_of!(NvRmSurface, block_height_log2), 0x24);
        assert_eq!(core::mem::offset_of!(NvRmSurface, size), 0x38);
    }

    #[test]
    fn get_nvrm_surface_populates_blocklinear_and_linear_and_dirty_range() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut pool_mem = alloc::vec![0u8; 64 * 1024];
        let pool_obj = [0u8; 64];
        let tex_bl_obj = [0u8; 128];
        let tex_mipped_obj = [0u8; 128];
        let tex_lin_obj = [0u8; 128];
        let pool_key = pool_obj.as_ptr() as u64;
        let tex_bl_key = tex_bl_obj.as_ptr() as u64;
        let tex_mipped_key = tex_mipped_obj.as_ptr() as u64;
        let tex_lin_key = tex_lin_obj.as_ptr() as u64;

        unsafe {
            let pool_ptr = {
                let mut tbl = NVN_TABLES.lock();
                let mut b = Box::new(OuncePool {
                    in_use: true,
                    key_obj: pool_key,
                    cpu: pool_mem.as_mut_ptr(),
                    size: pool_mem.len(),
                    gpu_base: 0x3_0000_0000,
                    ..OuncePool::default()
                });
                let p = &mut *b as *mut OuncePool;
                tbl.pools.push(b);
                tbl.textures.push(Box::new(OunceTexture {
                    in_use: true,
                    key_obj: tex_bl_key,
                    pool: p,
                    pool_offset: 0x1000,
                    target: 1,
                    width: 128,
                    height: 64,
                    depth: 1,
                    levels: 1,
                    format: 0x25,
                    bpp: 4,
                    ..OunceTexture::default()
                }));
                tbl.textures.push(Box::new(OunceTexture {
                    in_use: true,
                    key_obj: tex_mipped_key,
                    pool: p,
                    pool_offset: 0x1000,
                    target: 1,
                    width: 128,
                    height: 64,
                    depth: 1,
                    levels: 2,
                    format: 0x25,
                    bpp: 4,
                    ..OunceTexture::default()
                }));
                tbl.textures.push(Box::new(OunceTexture {
                    in_use: true,
                    key_obj: tex_lin_key,
                    pool: p,
                    pool_offset: 0x9000,
                    target: 1,
                    width: 64,
                    height: 32,
                    depth: 1,
                    levels: 1,
                    format: 0x37,
                    flags: 0x10,
                    stride: 256,
                    bpp: 4,
                    ..OunceTexture::default()
                }));
                p
            };
            let _ = pool_ptr;

            // Single-level 2D RGBA texture prefers Pitch layout to avoid BlockLinear swizzle/deswizzle round-trip.
            let mut surf_bl = NvRmSurface::default();
            ovk_nvnTextureGetNvRmSurfaceNVX(tex_bl_obj.as_ptr().cast(), core::ptr::null(), &mut surf_bl);
            assert_eq!(surf_bl.width, 128);
            assert_eq!(surf_bl.height, 64);
            assert_eq!(surf_bl.color_format, NV_COLOR_FORMAT_RGBA8_V1);
            assert_eq!(surf_bl.layout, NVRMSURFACE_LAYOUT_PITCH);
            assert_eq!(surf_bl.kind, 0);
            assert_eq!(surf_bl.pitch, 512);
            assert_ne!(surf_bl.h_mem, 0);

            // Multi-level texture keeps BlockLinear fallback.
            let mut surf_mipped = NvRmSurface::default();
            ovk_nvnTextureGetNvRmSurfaceNVX(tex_mipped_obj.as_ptr().cast(), core::ptr::null(), &mut surf_mipped);
            assert_eq!(surf_mipped.layout, NVRMSURFACE_LAYOUT_BLOCKLINEAR);
            assert_eq!(surf_mipped.kind, NV_KIND_BLOCKLINEAR);
            assert_ne!(surf_mipped.h_mem, 0);

            // Second call reuses the same handle without leaking a new one.
            let mut surf_bl2 = NvRmSurface::default();
            ovk_nvnTextureGetNvRmSurfaceNVX(tex_bl_obj.as_ptr().cast(), core::ptr::null(), &mut surf_bl2);
            assert_eq!(surf_bl2.h_mem, surf_bl.h_mem);

            let mut surf_lin = NvRmSurface::default();
            ovk_nvnTextureGetNvRmSurfaceNVX(tex_lin_obj.as_ptr().cast(), core::ptr::null(), &mut surf_lin);
            assert_eq!(surf_lin.color_format, NV_COLOR_FORMAT_BGRA8_V1);
            assert_eq!(surf_lin.layout, NVRMSURFACE_LAYOUT_PITCH);
            assert_eq!(surf_lin.kind, 0);
            assert_eq!(surf_lin.pitch, 256);
            assert_ne!(surf_lin.h_mem, 0);
            assert_ne!(surf_lin.h_mem, surf_bl.h_mem);

            // Clearing dirty on both, then simulating VIC write overlapping only tex_bl.
            let (bl_cpu, bl_sz) = {
                let mut tbl = NVN_TABLES.lock();
                for t in tbl.textures.iter_mut() {
                    if t.key_obj == tex_bl_key || t.key_obj == tex_lin_key {
                        t.content_dirty = false;
                        t.nvx_linear_pitch = 0;
                    }
                }
                let bl = tbl.textures.iter().find(|t| t.key_obj == tex_bl_key).unwrap();
                (bl.nvx_cpu_addr, bl.nvx_cpu_size)
            };
            mark_textures_dirty_for_cpu_range(bl_cpu, bl_sz, 512);
            {
                let tbl = NVN_TABLES.lock();
                let bl = tbl.textures.iter().find(|t| t.key_obj == tex_bl_key).unwrap();
                let lin = tbl.textures.iter().find(|t| t.key_obj == tex_lin_key).unwrap();
                assert!(bl.content_dirty);
                assert_eq!(bl.dirty_by, crate::ovk_vk::upload_stats::Reason::Immediate as u8);
                assert_eq!(bl.nvx_linear_pitch, 512);
                assert!(!lin.content_dirty);
                assert_eq!(lin.nvx_linear_pitch, 0);
            }

            crate::nvdrv::release_external_mem(surf_bl.h_mem);
            crate::nvdrv::release_external_mem(surf_mipped.h_mem);
            crate::nvdrv::release_external_mem(surf_lin.h_mem);
            let mut tbl = NVN_TABLES.lock();
            for t in tbl.textures.iter() {
                if (t.key_obj == tex_bl_key || t.key_obj == tex_mipped_key || t.key_obj == tex_lin_key)
                    && t.nvx_nvmap_handle != 0
                {
                    dec_nvx_exported_count();
                }
            }
            tbl.textures.retain(|t| t.key_obj != tex_bl_key && t.key_obj != tex_mipped_key && t.key_obj != tex_lin_key);
            tbl.pools.retain(|p| p.key_obj != pool_key);
        }
    }

    #[test]
    fn sync_nvx_helpers_and_proc_table_lookup_work() {
        let mut rm = [0u8; 40];
        let sync = NvnSyncInline { magic: NVN_SYNC_MAGIC, _pad: 0, seq: 0 };
        unsafe {
            assert_eq!(ovk_nvnSyncGetNvRmSyncNVX(&sync, rm.as_mut_ptr()), 1);
            assert_eq!(u32::from_le_bytes(rm[8..12].try_into().unwrap()), 1);

            let mut sync2 = NvnSyncInline::default();
            assert_eq!(ovk_nvnSyncInitializeFromNvRmSyncNVX(&mut sync2, null_mut(), rm.as_ptr().cast()), 1);
            assert_eq!(sync2.magic, NVN_SYNC_MAGIC);
            assert_eq!(sync2.seq, 0);

            for (name, expected_fn) in [
                (c"nvnTextureGetNvRmSurfaceNVX", ovk_nvnTextureGetNvRmSurfaceNVX as *const () as usize),
                (c"nvnSyncGetNvRmSyncNVX", ovk_nvnSyncGetNvRmSyncNVX as *const () as usize),
                (c"nvnSyncInitializeFromNvRmSyncNVX", ovk_nvnSyncInitializeFromNvRmSyncNVX as *const () as usize),
            ] {
                let p = kanso_ouncevk_get_proc_address(null_mut(), name.as_ptr());
                assert!(!p.is_null(), "missing {:?}", name);
                assert_ne!(p as usize, 0);
                let _ = expected_fn;
            }
        }
        let mut tbl = alloc::collections::BTreeMap::new();
        register_nvx_procs(&mut tbl);
        assert_eq!(tbl.len(), 3);
    }

    #[test]
    fn nv_color_format_v1_and_v2_mappings_and_probe_work() {
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x01, 1, false), NV_COLOR_FORMAT_R8_V1);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x0d, 2, false), NV_COLOR_FORMAT_RG8_V1);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x25, 4, false), NV_COLOR_FORMAT_RGBA8_V1);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x38, 4, false), NV_COLOR_FORMAT_RGBA8_V1);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x37, 4, false), NV_COLOR_FORMAT_BGRA8_V1);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x6d, 4, false), NV_COLOR_FORMAT_BGRA8_V1);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x3c, 2, false), NV_COLOR_FORMAT_RGB565_V1);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x9a, 4, false), NV_COLOR_FORMAT_RGBX8_V1);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x9c, 4, false), NV_COLOR_FORMAT_RGBX8_V1);

        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x01, 1, true), NV_COLOR_FORMAT_R8_V2);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x0d, 2, true), NV_COLOR_FORMAT_RG8_V2);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x25, 4, true), NV_COLOR_FORMAT_RGBA8_V2);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x38, 4, true), NV_COLOR_FORMAT_RGBA8_V2);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x37, 4, true), NV_COLOR_FORMAT_BGRA8_V2);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x6d, 4, true), NV_COLOR_FORMAT_BGRA8_V2);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x3c, 2, true), NV_COLOR_FORMAT_RGB565_V2);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x9a, 4, true), NV_COLOR_FORMAT_RGBX8_V2);
        assert_eq!(nvn_format_to_nv_color_format_with_abi(0x9c, 4, true), NV_COLOR_FORMAT_RGBX8_V2);

        unsafe extern "C" fn mock_sdk18_to_string(fmt: u64) -> *const c_char {
            if fmt == NV_COLOR_FORMAT_RGBA8_V2 {
                c"A8B8G8R8".as_ptr()
            } else {
                c"Unspecified".as_ptr()
            }
        }
        unsafe extern "C" fn mock_sdk16_to_string(fmt: u64) -> *const c_char {
            if fmt == NV_COLOR_FORMAT_RGBA8_V1 {
                c"A8B8G8R8".as_ptr()
            } else {
                c"Unspecified".as_ptr()
            }
        }
        unsafe {
            assert!(probe_nv_color_format_v2(mock_sdk18_to_string));
            assert!(!probe_nv_color_format_v2(mock_sdk16_to_string));
        }
    }

    #[test]
    fn vic_write_dirties_pool_backed_texture_without_nvx_export() {
        let _vk_guard = crate::ovk_nvn::TEST_OVK_VK_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut backing = alloc::vec![0u8; 64 * 1024];
        let cpu_base = backing.as_mut_ptr();
        let pool_key = 0xCAFE_B000_0001u64;
        let hit_tex_key = 0xCAFE_B000_0002u64;
        let miss_tex_key = 0xCAFE_B000_0003u64;

        {
            let mut tbl = NVN_TABLES.lock();
            let pool_idx = tbl.pools.len();
            tbl.pools.push(Box::new(crate::ovk_types::OuncePool {
                in_use: true,
                key_obj: pool_key,
                cpu: cpu_base,
                size: backing.len(),
                gpu_base: 0x10_0000_0000,
                is_virtual: false,
                ..Default::default()
            }));
            let c_start = cpu_base as usize as u64;
            let c_end = c_start.saturating_add(backing.len() as u64);
            let pos = tbl.pool_cpu_ranges.partition_point(|&(b, _, _)| b < c_start);
            tbl.pool_cpu_ranges.insert(pos, (c_start, c_end, pool_idx));
            let pool_ptr: *mut crate::ovk_types::OuncePool = &mut **tbl.pools.last_mut().unwrap();
            let hit_idx = tbl.textures.len() as u32;
            tbl.textures.push(Box::new(OunceTexture {
                in_use: true,
                table_idx: hit_idx,
                key_obj: hit_tex_key,
                pool: pool_ptr,
                pool_offset: 0x1000,
                target: 1,
                width: 32,
                height: 32,
                depth: 1,
                levels: 1,
                format: 0x25,
                bpp: 4,
                nvx_nvmap_handle: 0,
                content_dirty: false,
                ..OunceTexture::default()
            }));
            let miss_idx = tbl.textures.len() as u32;
            tbl.textures.push(Box::new(OunceTexture {
                in_use: true,
                table_idx: miss_idx,
                key_obj: miss_tex_key,
                pool: pool_ptr,
                pool_offset: 0x8000,
                target: 1,
                width: 32,
                height: 32,
                depth: 1,
                levels: 1,
                format: 0x25,
                bpp: 4,
                nvx_nvmap_handle: 0,
                content_dirty: false,
                ..OunceTexture::default()
            }));
            // SAFETY: both textures belong to `tbl.textures` locked above and point to `pool_ptr`.
            unsafe {
                crate::ovk_nvn::tex::pool_register_flushable_tex(&tbl.textures[hit_idx as usize]);
                crate::ovk_nvn::tex::pool_register_flushable_tex(&tbl.textures[miss_idx as usize]);
            }
        }

        let vic_cpu = (cpu_base as usize as u64) + 0x1000;
        mark_textures_dirty_for_cpu_range(vic_cpu, 4096, 256);

        {
            let mut tbl = NVN_TABLES.lock();
            let hit = tbl.textures.iter().find(|t| t.key_obj == hit_tex_key).unwrap();
            let miss = tbl.textures.iter().find(|t| t.key_obj == miss_tex_key).unwrap();
            assert!(hit.content_dirty);
            assert_eq!(hit.dirty_by, crate::ovk_vk::upload_stats::Reason::Immediate as u8);
            assert_eq!(hit.nvx_linear_pitch, 256);
            assert!(!miss.content_dirty);
            assert_eq!(miss.nvx_linear_pitch, 0);

            tbl.textures.retain(|t| t.key_obj != hit_tex_key && t.key_obj != miss_tex_key);
            let crate::ovk_types::OvkNvnTables { pools, pool_cpu_ranges, .. } = &mut *tbl;
            pool_cpu_ranges.retain(|&(_, _, i)| pools.get(i).is_none_or(|p| p.key_obj != pool_key));
            pools.retain(|p| p.key_obj != pool_key);
        }
    }
}
