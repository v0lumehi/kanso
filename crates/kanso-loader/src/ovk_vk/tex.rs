#![allow(dead_code, non_snake_case)]

use alloc::sync::Arc;
use alloc::vec;
use core::ffi::c_void;
use core::ptr::null;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use kanso_vk::cmd_ir::OVK_FIF;
use kanso_vk::nvn_shadow::NvnTexViewShadow;
use kanso_vk::retire::RetireList;

use kanso_abi::OvkLevelGeom;
use kanso_nvn::bands::{
    band_budget, band_len, band_texel_rows, deswizzle_band_tegra, level_bands, linear_band_range, needs_bands,
};
use kanso_nvn::format::{nvn_format_info, nvn_swizzle_to_vk};
use kanso_nvn::layout::{
    level_swizzled_bytes, linear_level_geom_layer, linear_row_texels, tex_calc_layout, tex_level_geom_layer,
};
use kanso_nvn::swizzle::deswizzle_level_tegra;
use kanso_nvn::vspace::with_global_vspace;
use kanso_vk::pass::{plan_tex_slot_view, texture_storage_ok};

use crate::ovk_nvn::{ovk_cpu_ptr_range, NVN_TABLES, OVK_VK};
use crate::ovk_types::{OunceTexture, OvkSubmitCtx, SharedVkImage};
use crate::ovk_vk::core::{
    alloc_upload_aligned_sc_locked, alloc_upload_locked, alloc_upload_sc_locked, begin_work_cmd_locked,
    cmd_barrier_image, cmd_barrier_image_batch, cmd_copy_buffer_to_shader_read, ensure_cap_buffer_locked,
    ensure_pool_vk_buffer, image_layout_barrier_params, submit_work_cmd_sync_locked, upload_buf_handle,
    upload_ptr_base, upload_share, work_acquire_slot_unlocked, work_drain_unlocked, work_lock, work_unlock,
};
use crate::ovk_vk::draw::{collect_live_persistent_for_pool, end_rp_locked, sync_pool_cpu_gaps};
use crate::ovk_vk::mem::{mem_alloc_image_locked, mem_free_image_locked, refusal_is_logged};
use crate::ovk_vk::pipe::invalidate_fbs_for_view_locked;
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked};
use crate::shims::diag::{clear_ovk_abort_ctx, set_ovk_abort_ctx, set_ovk_abort_ctx_fmt};
use crate::vk_ffi::{
    vkBindImageMemory, vkCmdBlitImage, vkCmdCopyBufferToImage, vkCmdCopyImage, vkCmdCopyImageToBuffer,
    vkCreateBufferView, vkCreateImage, vkCreateImageView, vkDestroyBufferView, vkDestroyImage, vkDestroyImageView,
    vkGetImageMemoryRequirements, vkGetPhysicalDeviceFormatProperties, VkBufferImageCopy, VkBufferView,
    VkBufferViewCreateInfo, VkCommandBuffer, VkComponentMapping, VkDeviceMemory, VkExtent3D, VkFilter, VkFormat,
    VkFormatProperties, VkImage, VkImageAspectFlags, VkImageBlit, VkImageCopy, VkImageCreateInfo, VkImageLayout,
    VkImageMemoryBarrier, VkImageSubresourceLayers, VkImageSubresourceRange, VkImageUsageFlags, VkImageView,
    VkImageViewCreateInfo, VkImageViewUsageCreateInfo, VkMemoryRequirements, VkOffset3D, VK_FILTER_LINEAR,
    VK_FILTER_NEAREST, VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT, VK_IMAGE_ASPECT_COLOR_BIT, VK_IMAGE_ASPECT_DEPTH_BIT,
    VK_IMAGE_ASPECT_STENCIL_BIT, VK_IMAGE_CREATE_2D_ARRAY_COMPATIBLE_BIT, VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT,
    VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT, VK_IMAGE_LAYOUT_GENERAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_UNDEFINED,
    VK_IMAGE_TILING_OPTIMAL, VK_IMAGE_TYPE_1D, VK_IMAGE_TYPE_2D, VK_IMAGE_TYPE_3D, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
    VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, VK_IMAGE_USAGE_SAMPLED_BIT, VK_IMAGE_USAGE_STORAGE_BIT,
    VK_IMAGE_USAGE_TRANSFER_DST_BIT, VK_IMAGE_USAGE_TRANSFER_SRC_BIT, VK_IMAGE_VIEW_TYPE_1D,
    VK_IMAGE_VIEW_TYPE_1D_ARRAY, VK_IMAGE_VIEW_TYPE_2D, VK_IMAGE_VIEW_TYPE_2D_ARRAY, VK_IMAGE_VIEW_TYPE_3D,
    VK_IMAGE_VIEW_TYPE_CUBE, VK_IMAGE_VIEW_TYPE_CUBE_ARRAY, VK_NULL_HANDLE, VK_QUEUE_FAMILY_IGNORED,
    VK_SAMPLE_COUNT_1_BIT, VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
    VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO, VK_SUCCESS,
};

#[inline]
pub(crate) fn nvn_target_to_vk_image_type(target: i32) -> (u32, bool) {
    match target {
        0 | 3 => (VK_IMAGE_TYPE_1D, target == 3),
        2 => (VK_IMAGE_TYPE_3D, false),
        4 | 6 | 8 | 9 => (VK_IMAGE_TYPE_2D, true),
        _ => (VK_IMAGE_TYPE_2D, false),
    }
}

#[inline]
pub(crate) fn nvn_target_to_vk_view_type(target: i32) -> u32 {
    match target {
        0 => VK_IMAGE_VIEW_TYPE_1D,
        2 => VK_IMAGE_VIEW_TYPE_3D,
        3 => VK_IMAGE_VIEW_TYPE_1D_ARRAY,
        4 | 6 => VK_IMAGE_VIEW_TYPE_2D_ARRAY,
        8 => VK_IMAGE_VIEW_TYPE_CUBE,
        9 => VK_IMAGE_VIEW_TYPE_CUBE_ARRAY,
        _ => VK_IMAGE_VIEW_TYPE_2D,
    }
}

#[inline]
pub(crate) fn image_cube_compatible(target: i32, img_type: u32, w: u32, h: u32, layers: u32) -> bool {
    target == 8 || target == 9 || (img_type == VK_IMAGE_TYPE_2D && w == h && layers >= 6)
}

pub(crate) const MAX_VK_TEX_2D: u32 = 16_384;
pub(crate) const MAX_VK_TEX_3D: u32 = 2_048;

#[inline]
pub(crate) fn tex_layer_count(tex: &OunceTexture) -> u32 {
    match tex.target {
        3 => tex.height.max(1) as u32,
        4 | 6 => tex.depth.max(1) as u32,
        8 => 6,
        9 => (tex.depth.max(1) as u32).max(6),
        _ => 1,
    }
}

#[inline]
pub(crate) fn vk_tex_dims(tex: &OunceTexture) -> (u32, u32, u32, u32, u32) {
    if tex.target == 10 {
        let elems = tex.width.max(1) as u32;
        let w = elems.min(MAX_VK_TEX_2D);
        let h = elems.div_ceil(MAX_VK_TEX_2D).clamp(1, MAX_VK_TEX_2D);
        return (w, h, 1, 1, 1);
    }
    let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
    let (w, h, d, layers) = match img_type {
        VK_IMAGE_TYPE_1D => ((tex.width.max(1) as u32).clamp(1, MAX_VK_TEX_2D), 1, 1, tex_layer_count(tex)),
        VK_IMAGE_TYPE_3D => (
            (tex.width.max(1) as u32).clamp(1, MAX_VK_TEX_3D),
            (tex.height.max(1) as u32).clamp(1, MAX_VK_TEX_3D),
            (tex.depth.max(1) as u32).clamp(1, MAX_VK_TEX_3D),
            1,
        ),
        _ => (
            (tex.width.max(1) as u32).clamp(1, MAX_VK_TEX_2D),
            (tex.height.max(1) as u32).clamp(1, MAX_VK_TEX_2D),
            1,
            tex_layer_count(tex),
        ),
    };
    let max_dim = w.max(h).max(d);
    let max_mips = (32u32.saturating_sub(max_dim.leading_zeros())).clamp(1, 16);
    let mips = (tex.levels.max(1) as u32).min(max_mips);
    (w, h, d, layers, mips)
}

pub(crate) unsafe fn cmd_transition_tex(cmd: VkCommandBuffer, t: *mut OunceTexture, new_layout: VkImageLayout) {
    if t.is_null() || (*t).vk_img == VK_NULL_HANDLE {
        return;
    }
    let tex = &mut *t;
    let prev = tex.current_layout();
    if prev == new_layout {
        return;
    }
    let (_, _, _, layers, mips) = vk_tex_dims(tex);
    cmd_barrier_image(cmd, tex.vk_img, tex.vk_aspect, mips, layers, prev, new_layout);
    tex.set_current_layout(new_layout);
}

pub(crate) unsafe fn cmd_transition_tex_batch(cmd: VkCommandBuffer, items: &[(*mut OunceTexture, VkImageLayout)]) {
    if items.is_empty() || cmd.is_null() {
        return;
    }
    for chunk in items.chunks(16) {
        let mut barriers = [core::mem::MaybeUninit::<VkImageMemoryBarrier>::uninit(); 16];
        let mut n = 0usize;
        let mut src_stage = 0u32;
        let mut dst_stage = 0u32;
        for &(t, new_layout) in chunk {
            if t.is_null() || (*t).vk_img == VK_NULL_HANDLE {
                continue;
            }
            let tex = &mut *t;
            let prev = tex.current_layout();
            if prev == new_layout {
                continue;
            }
            let (sa, ss, da, ds) = image_layout_barrier_params(prev, new_layout, tex.vk_aspect);
            let (_, _, _, layers, mips) = vk_tex_dims(tex);
            barriers[n].write(VkImageMemoryBarrier {
                sType: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                pNext: null(),
                srcAccessMask: sa,
                dstAccessMask: da,
                oldLayout: prev,
                newLayout: new_layout,
                srcQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
                dstQueueFamilyIndex: VK_QUEUE_FAMILY_IGNORED,
                image: tex.vk_img,
                subresourceRange: VkImageSubresourceRange {
                    aspectMask: tex.vk_aspect,
                    baseMipLevel: 0,
                    levelCount: mips.max(1),
                    baseArrayLayer: 0,
                    layerCount: layers.max(1),
                },
            });
            n += 1;
            src_stage |= ss;
            dst_stage |= ds;
            tex.set_current_layout(new_layout);
        }
        if n > 0 {
            let slice = core::slice::from_raw_parts(barriers.as_ptr() as *const VkImageMemoryBarrier, n);
            cmd_barrier_image_batch(cmd, slice, src_stage, dst_stage);
        }
    }
}

pub(crate) fn image_aspect_for_tex(t: &OunceTexture) -> u32 {
    if t.is_depth && t.has_stencil {
        VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT
    } else if t.is_depth {
        VK_IMAGE_ASPECT_DEPTH_BIT
    } else if t.has_stencil {
        VK_IMAGE_ASPECT_STENCIL_BIT
    } else {
        VK_IMAGE_ASPECT_COLOR_BIT
    }
}

unsafe fn format_supports_storage(fmt: VkFormat) -> bool {
    let phys = OVK_VK.lock().phys;
    if phys.is_null() || fmt == 0 {
        return false;
    }
    let mut fp = VkFormatProperties::default();
    vkGetPhysicalDeviceFormatProperties(phys, fmt, &mut fp);
    (fp.optimalTilingFeatures & VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT) != 0
}

/// How many times a texture got no Vulkan image.
static IMAGE_NOT_CREATED: AtomicU32 = AtomicU32::new(0);

/// Writes why `tex` has no Vulkan image. A texture without an image is drawn as the stand-in, so the reason
/// must be in the log. The caller holds the shim lock.
unsafe fn note_image_not_created(tex: &OunceTexture, what: &str, rc: i32) {
    let n = IMAGE_NOT_CREATED.fetch_add(1, Ordering::Relaxed);
    if !refusal_is_logged(n) {
        return;
    }
    log_rust_locked(format_args!(
        "[ouncevk] texture without image (number {}): {what}, result {rc}; key=0x{:x} nvn format=0x{:x} vk format={} {}x{}x{} levels={} target={}",
        n + 1,
        tex.key_obj,
        tex.format,
        tex.vk_format,
        tex.width,
        tex.height,
        tex.depth,
        tex.levels,
        tex.target
    ));
}

pub(crate) unsafe fn ensure_texture_locked(t: *mut OunceTexture) -> bool {
    if t.is_null() {
        return false;
    }
    let tex = &mut *t;
    if tex.vk_created {
        return true;
    }
    let (dev, phys) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.phys)
    };
    if dev.is_null() || phys.is_null() {
        return false;
    }
    if tex.vk_format == 0 {
        note_image_not_created(tex, "no Vulkan format for the NVN format", 0);
        return false;
    }

    let (img_type, _is_array_or_cube) = nvn_target_to_vk_image_type(tex.target);
    let (w, h, d, layers, mips) = vk_tex_dims(tex);
    static LOG_FOLD_BUF: AtomicBool = AtomicBool::new(false);
    if tex.target == 10 && tex.width > MAX_VK_TEX_2D as i32 && !LOG_FOLD_BUF.swap(true, Ordering::Relaxed) {
        log_rust_locked(format_args!(
            "[ouncevk] fold buffer tex {} -> {}x{} fmt={:#x}",
            tex.width, w, h, tex.vk_format
        ));
    }

    let fmt_storage = format_supports_storage(tex.vk_format);
    let storage_ok =
        texture_storage_ok(tex.is_depth, tex.has_stencil, tex.is_compressed, fmt_storage && tex.samples <= 1);
    tex.vk_storage_ok = storage_ok;

    let can_alias = !tex.pool.is_null()
        && tex.pool_offset >= 0
        && tex.packaged_data.is_null()
        && tex.target != 10
        && !tex.is_swapchain_target;
    let peer_match: Option<(u64, u8, Arc<SharedVkImage>)> = if can_alias {
        let tex_ptr = tex as *const OunceTexture;
        let tbl = NVN_TABLES.lock();
        let pool_ref = &*tex.pool;
        let start = pool_ref.img_by_offset.partition_point(|&(off, _)| off < tex.pool_offset);
        let mut found = None;
        for &(off, idx) in &pool_ref.img_by_offset[start..] {
            if off != tex.pool_offset {
                break;
            }
            let Some(peer) = tbl.textures.get(idx as usize) else {
                continue;
            };
            if !peer.in_use
                || !peer.vk_created
                || peer.vk_img == VK_NULL_HANDLE
                || core::ptr::eq(&**peer, tex_ptr)
                || !peer.packaged_data.is_null()
                || peer.is_swapchain_target
                || nvn_target_to_vk_image_type(peer.target).0 != img_type
                || vk_tex_dims(peer) != (w, h, d, layers, mips)
                || peer.vk_format != tex.vk_format
                || peer.samples != tex.samples
                || peer.is_compressed != tex.is_compressed
            {
                continue;
            }
            if let Some(shared) = &peer.shared_img {
                found = Some((peer.key_obj, peer.depth_stencil_mode, Arc::clone(shared)));
                break;
            }
        }
        found
    } else {
        None
    };

    let (img, mem, slab_idx, mem_off, mem_sz, shared, alias_info) = if let Some((peer_key, peer_dsm, shared)) =
        peer_match
    {
        (shared.img, shared.mem, shared.slab_idx, shared.slab_off, shared.slab_size, shared, Some((peer_key, peer_dsm)))
    } else {
        let mut usage: VkImageUsageFlags =
            VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
        if !tex.is_compressed && tex.samples <= 1 {
            if tex.is_depth || tex.has_stencil {
                usage |= VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
            } else {
                usage |= VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
            }
        }
        if storage_ok {
            usage |= VK_IMAGE_USAGE_STORAGE_BIT;
        }

        let mut flags = 0u32;
        if image_cube_compatible(tex.target, img_type, w, h, layers) {
            flags |= VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT;
        }
        if img_type == VK_IMAGE_TYPE_3D {
            flags |= VK_IMAGE_CREATE_2D_ARRAY_COMPATIBLE_BIT | VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT;
        } else if !tex.is_compressed && !tex.is_depth {
            flags |= VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT;
        }

        let ici = VkImageCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            pNext: null(),
            flags,
            imageType: img_type,
            format: tex.vk_format,
            extent: VkExtent3D { width: w, height: h, depth: d },
            mipLevels: mips,
            arrayLayers: layers,
            samples: VK_SAMPLE_COUNT_1_BIT,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage,
            sharingMode: VK_SHARING_MODE_EXCLUSIVE,
            queueFamilyIndexCount: 0,
            pQueueFamilyIndices: null(),
            initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
        };
        let mut img = VK_NULL_HANDLE;
        set_ovk_abort_ctx_fmt(format_args!(
            "vkCreateImage t={} {}x{}x{} l={} m={} fmt={:#x} u={:#x} fl={:#x}",
            ici.imageType,
            ici.extent.width,
            ici.extent.height,
            ici.extent.depth,
            ici.arrayLayers,
            ici.mipLevels,
            ici.format,
            ici.usage,
            ici.flags
        ));
        let rc_img = vkCreateImage(dev, &ici, null(), &mut img);
        clear_ovk_abort_ctx();
        if rc_img != VK_SUCCESS || img == VK_NULL_HANDLE {
            note_image_not_created(tex, "vkCreateImage failed", rc_img);
            return false;
        }

        let mut req = VkMemoryRequirements::default();
        vkGetImageMemoryRequirements(dev, img, &mut req);
        let mut mem = VK_NULL_HANDLE;
        let mut mem_off = 0u64;
        let mut slab_idx = -1i32;
        let mut mem_sz = 0u64;
        let got_mem = mem_alloc_image_locked(&req, &mut mem, &mut mem_off, &mut slab_idx, &mut mem_sz);
        let rc_bind = if got_mem { vkBindImageMemory(dev, img, mem, mem_off) } else { VK_SUCCESS };
        if !got_mem || rc_bind != VK_SUCCESS {
            if got_mem {
                note_image_not_created(tex, "vkBindImageMemory failed", rc_bind);
            } else {
                note_image_not_created(tex, "no memory for the image", 0);
            }
            if mem != VK_NULL_HANDLE {
                mem_free_image_locked(slab_idx, mem, mem_off, mem_sz);
            }
            vkDestroyImage(dev, img, null());
            return false;
        }
        let shared = Arc::new(SharedVkImage {
            img,
            mem,
            slab_idx,
            slab_off: mem_off,
            slab_size: mem_sz,
            layout: AtomicU32::new(VK_IMAGE_LAYOUT_UNDEFINED),
            content_dirty: AtomicBool::new(tex.content_dirty),
        });
        (img, mem, slab_idx, mem_off, mem_sz, shared, None)
    };
    let reused_peer = alias_info.is_some();

    let mut aspect = VK_IMAGE_ASPECT_COLOR_BIT;
    if tex.is_depth {
        aspect = if tex.depth_stencil_mode == 1 && tex.has_stencil {
            VK_IMAGE_ASPECT_STENCIL_BIT
        } else {
            VK_IMAGE_ASPECT_DEPTH_BIT
        };
    }

    let comp = VkComponentMapping {
        r: nvn_swizzle_to_vk(tex.swizzle[0]),
        g: nvn_swizzle_to_vk(tex.swizzle[1]),
        b: nvn_swizzle_to_vk(tex.swizzle[2]),
        a: nvn_swizzle_to_vk(tex.swizzle[3]),
    };

    // Sample view with VkImageViewUsageCreateInfo (`nil_fill_su_info` fix: STORAGE_BIT only for identity swizzle)
    let sw_id = tex.swizzle == [2, 3, 4, 5];
    let mut sample_usage =
        VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
    if storage_ok && sw_id {
        sample_usage |= VK_IMAGE_USAGE_STORAGE_BIT;
    }
    let sample_vuci = VkImageViewUsageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
        pNext: null(),
        usage: sample_usage,
    };
    let sivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &sample_vuci as *const _ as *const c_void,
        flags: 0,
        image: img,
        viewType: nvn_target_to_vk_view_type(tex.target),
        format: tex.vk_format,
        components: comp,
        subresourceRange: VkImageSubresourceRange {
            aspectMask: aspect,
            baseMipLevel: 0,
            levelCount: mips,
            baseArrayLayer: 0,
            layerCount: layers,
        },
    };
    let mut sample_view = VK_NULL_HANDLE;
    set_ovk_abort_ctx_fmt(format_args!(
        "vkCreateImageView(sample) tgt={} vt={} {}x{}x{} l={} m={} off={:#x} fmt={:#x} sw={:?}",
        tex.target, sivci.viewType, w, h, d, layers, mips, mem_off, sivci.format, tex.swizzle
    ));
    let rc_siv = vkCreateImageView(dev, &sivci, null(), &mut sample_view);
    clear_ovk_abort_ctx();
    if rc_siv != VK_SUCCESS {
        note_image_not_created(tex, "vkCreateImageView failed", rc_siv);
        if !reused_peer {
            mem_free_image_locked(slab_idx, mem, mem_off, mem_sz);
            vkDestroyImage(dev, img, null());
        }
        return false;
    }

    // Dedicated identity-swizzle storage view when `storage_ok && !sw_id`
    let mut storage_view = if storage_ok && !sw_id { VK_NULL_HANDLE } else { sample_view };
    if storage_ok && !sw_id {
        let stor_vuci = VkImageViewUsageCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
            pNext: null(),
            usage: VK_IMAGE_USAGE_TRANSFER_SRC_BIT
                | VK_IMAGE_USAGE_TRANSFER_DST_BIT
                | VK_IMAGE_USAGE_SAMPLED_BIT
                | VK_IMAGE_USAGE_STORAGE_BIT,
        };
        let stor_ivci = VkImageViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            pNext: &stor_vuci as *const _ as *const c_void,
            flags: 0,
            image: img,
            viewType: nvn_target_to_vk_view_type(tex.target),
            format: tex.vk_format,
            components: VkComponentMapping::default(),
            subresourceRange: VkImageSubresourceRange {
                aspectMask: aspect,
                baseMipLevel: 0,
                levelCount: mips,
                baseArrayLayer: 0,
                layerCount: layers,
            },
        };
        let mut sv = VK_NULL_HANDLE;
        set_ovk_abort_ctx_fmt(format_args!(
            "vkCreateImageView(stor) vt={} fmt={:#x}",
            stor_ivci.viewType, stor_ivci.format
        ));
        let rc_sv = vkCreateImageView(dev, &stor_ivci, null(), &mut sv);
        clear_ovk_abort_ctx();
        if rc_sv == VK_SUCCESS && sv != VK_NULL_HANDLE {
            storage_view = sv;
        } else {
            tex.vk_storage_ok = false;
        }
    }

    // Dedicated RT view (1D or 2D, levelCount=1, layerCount=1) when non-compressed
    let mut rt_view = VK_NULL_HANDLE;
    if !tex.is_compressed && tex.samples <= 1 {
        let rt_aspect = image_aspect_for_tex(tex);
        let rt_usage = if tex.is_depth || tex.has_stencil {
            VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT
                | VK_IMAGE_USAGE_TRANSFER_DST_BIT
                | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
        } else {
            VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
        };
        let rt_vuci = VkImageViewUsageCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
            pNext: null(),
            usage: rt_usage,
        };
        let rt_vtype = if img_type == VK_IMAGE_TYPE_1D { VK_IMAGE_VIEW_TYPE_1D } else { VK_IMAGE_VIEW_TYPE_2D };
        let rivci = VkImageViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            pNext: &rt_vuci as *const _ as *const c_void,
            flags: 0,
            image: img,
            viewType: rt_vtype,
            format: tex.vk_format,
            components: VkComponentMapping::default(),
            subresourceRange: VkImageSubresourceRange {
                aspectMask: rt_aspect,
                baseMipLevel: 0,
                levelCount: 1,
                baseArrayLayer: 0,
                layerCount: 1,
            },
        };
        set_ovk_abort_ctx_fmt(format_args!("vkCreateImageView(rt) vt={} fmt={:#x}", rivci.viewType, rivci.format));
        let _ = vkCreateImageView(dev, &rivci, null(), &mut rt_view);
        clear_ovk_abort_ctx();
    }

    tex.vk_img = img;
    tex.vk_mem = mem;
    tex.vk_slab_idx = slab_idx;
    tex.vk_slab_off = mem_off;
    tex.vk_slab_size = mem_sz;
    tex.vk_aspect = image_aspect_for_tex(tex);
    tex.vk_sample_view = sample_view;
    tex.vk_view = storage_view;
    tex.vk_rt_view = if rt_view != VK_NULL_HANDLE { rt_view } else { sample_view };
    tex.vk_layout = shared.layout.load(Ordering::Acquire);
    tex.content_dirty = shared.content_dirty.load(Ordering::Acquire);
    tex.shared_img = Some(shared);
    tex.vk_created = true;
    if can_alias {
        let _tbl = NVN_TABLES.lock();
        crate::ovk_nvn::tex::pool_register_img_alias(tex);
    }
    if let Some((peer_key, peer_dsm)) = alias_info {
        static ALIAS_LOGS: AtomicU32 = AtomicU32::new(0);
        if ALIAS_LOGS.fetch_add(1, Ordering::Relaxed) < 16 {
            log_rust_locked(format_args!(
                "[ouncevk] shared VkImage alias: key=0x{:x} -> peer=0x{:x} pool_off=0x{:x} {}x{} fmt={} dsm={}->{}",
                tex.key_obj, peer_key, tex.pool_offset, w, h, tex.vk_format, peer_dsm, tex.depth_stencil_mode
            ));
        }
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompressedRtProxyPlan {
    pub proxy_vk_fmt: u32,
    pub blk_w: u32,
    pub blk_h: u32,
}

/// Computes an uncompressed block-texel render-target proxy format and block extent when a game
/// renders into a block-compressed texture (e.g. `BC3_UNORM` via an `RGBA32UI` `NVNtextureView`).
pub(crate) fn plan_compressed_rt_proxy(
    dst_nvn_fmt: i32,
    view_nvn_fmt: u16,
    dst_w: i32,
    dst_h: i32,
    mip: u32,
) -> Option<CompressedRtProxyPlan> {
    let dst_fi = nvn_format_info(dst_nvn_fmt);
    if !dst_fi.is_compressed {
        return None;
    }
    let mip_w = ((dst_w.max(1) as u32).checked_shr(mip).unwrap_or(0)).max(1);
    let mip_h = ((dst_h.max(1) as u32).checked_shr(mip).unwrap_or(0)).max(1);
    let blk_w = mip_w.div_ceil(u32::from(dst_fi.block_w).max(1)).max(1);
    let blk_h = mip_h.div_ceil(u32::from(dst_fi.block_h).max(1)).max(1);
    let view_fmt = (view_nvn_fmt != 0).then(|| nvn_format_info(i32::from(view_nvn_fmt))).filter(|vfi| {
        vfi.valid
            && !vfi.is_compressed
            && !vfi.is_depth
            && !vfi.is_stencil
            && vfi.bytes_per_block == dst_fi.bytes_per_block
    });
    let proxy_vk_fmt = if let Some(vfi) = view_fmt {
        vfi.vk_fmt
    } else {
        match dst_fi.bytes_per_block {
            16 => kanso_nvn::format::VK_FORMAT_R32G32B32A32_UINT,
            8 => kanso_nvn::format::VK_FORMAT_R32G32_UINT,
            _ => return None,
        }
    };
    Some(CompressedRtProxyPlan { proxy_vk_fmt, blk_w, blk_h })
}

pub(crate) unsafe fn get_or_create_compressed_rt_proxy_locked(
    vk_fmt: u32,
    w: u32,
    h: u32,
    layers: u32,
    used: &[Option<crate::ovk_types::PendingCompressedRtCopy>],
) -> Option<(usize, VkImage, VkImageView, VkImageLayout)> {
    let layers = layers.max(1);
    let dev = {
        let vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return None;
        }
        if let Some((idx, p)) = vk.compressed_rt_proxies.iter().enumerate().find(|(idx, p)| {
            p.vk_fmt == vk_fmt
                && p.width == w
                && p.height == h
                && p.layers == layers
                && !used.iter().any(|u| u.is_some_and(|x| x.proxy_idx == *idx))
        }) {
            return Some((idx, p.img, p.view, p.layout));
        }
        vk.dev
    };

    let ici = VkImageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        imageType: VK_IMAGE_TYPE_2D,
        format: vk_fmt,
        extent: VkExtent3D { width: w, height: h, depth: 1 },
        mipLevels: 1,
        arrayLayers: layers,
        samples: VK_SAMPLE_COUNT_1_BIT,
        tiling: VK_IMAGE_TILING_OPTIMAL,
        usage: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        sharingMode: VK_SHARING_MODE_EXCLUSIVE,
        queueFamilyIndexCount: 0,
        pQueueFamilyIndices: null(),
        initialLayout: VK_IMAGE_LAYOUT_UNDEFINED,
    };
    let mut img = VK_NULL_HANDLE;
    set_ovk_abort_ctx_fmt(format_args!("vkCreateImage(comp_rt_proxy) {w}x{h}x{layers} fmt={vk_fmt}"));
    let rc = vkCreateImage(dev, &ici, null(), &mut img);
    clear_ovk_abort_ctx();
    if rc != VK_SUCCESS || img == VK_NULL_HANDLE {
        return None;
    }

    let mut mr = VkMemoryRequirements::default();
    vkGetImageMemoryRequirements(dev, img, &mut mr);
    let (mut mem, mut slab_off, mut slab_idx, mut slab_size) = (VK_NULL_HANDLE, 0u64, -1i32, 0u64);
    if !mem_alloc_image_locked(&mr, &mut mem, &mut slab_off, &mut slab_idx, &mut slab_size) {
        vkDestroyImage(dev, img, null());
        return None;
    }
    if vkBindImageMemory(dev, img, mem, slab_off) != VK_SUCCESS {
        mem_free_image_locked(slab_idx, mem, slab_off, slab_size);
        vkDestroyImage(dev, img, null());
        return None;
    }

    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: null(),
        flags: 0,
        image: img,
        viewType: if layers > 1 { VK_IMAGE_VIEW_TYPE_2D_ARRAY } else { VK_IMAGE_VIEW_TYPE_2D },
        format: vk_fmt,
        components: VkComponentMapping::default(),
        subresourceRange: VkImageSubresourceRange {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            baseMipLevel: 0,
            levelCount: 1,
            baseArrayLayer: 0,
            layerCount: layers,
        },
    };
    let mut view = VK_NULL_HANDLE;
    if vkCreateImageView(dev, &ivci, null(), &mut view) != VK_SUCCESS || view == VK_NULL_HANDLE {
        mem_free_image_locked(slab_idx, mem, slab_off, slab_size);
        vkDestroyImage(dev, img, null());
        return None;
    }

    let mut vk = OVK_VK.lock();
    let idx = vk.compressed_rt_proxies.len();
    vk.compressed_rt_proxies.push(crate::ovk_types::CompressedRtProxy {
        vk_fmt,
        width: w,
        height: h,
        layers,
        img,
        mem,
        slab_idx,
        slab_off,
        slab_size,
        view,
        layout: VK_IMAGE_LAYOUT_UNDEFINED,
    });
    Some((idx, img, view, VK_IMAGE_LAYOUT_UNDEFINED))
}

pub(crate) unsafe fn set_compressed_rt_proxy_layout_locked(idx: usize, lay: VkImageLayout) {
    if let Some(p) = OVK_VK.lock().compressed_rt_proxies.get_mut(idx) {
        p.layout = lay;
    }
}

pub(crate) unsafe fn destroy_compressed_rt_proxies(proxies: alloc::vec::Vec<crate::ovk_types::CompressedRtProxy>) {
    let dev = OVK_VK.lock().dev;
    for p in proxies {
        if !dev.is_null() && p.view != VK_NULL_HANDLE {
            vkDestroyImageView(dev, p.view, null());
        }
        if p.img != VK_NULL_HANDLE {
            mem_free_image_locked(p.slab_idx, p.mem, p.slab_off, p.slab_size);
            if !dev.is_null() {
                vkDestroyImage(dev, p.img, null());
            }
        }
    }
}

/// Returns or creates a single-mip, single-layer 1D/2D RT view for `SetRenderTargets` view subsets.
pub(crate) unsafe fn get_or_create_rt_view_locked(t: *mut OunceTexture, mip: u32, layer: u32) -> VkImageView {
    if t.is_null() {
        return VK_NULL_HANDLE;
    }
    let tex = &mut *t;
    let default_rt = if tex.vk_rt_view != VK_NULL_HANDLE { tex.vk_rt_view } else { tex.vk_sample_view };
    if !tex.vk_created || tex.is_compressed || tex.samples > 1 {
        return default_rt;
    }
    let (_, _, vk_d, layers, vk_mips) = vk_tex_dims(tex);
    let m = mip.min(vk_mips.saturating_sub(1));
    let max_ly = if tex.target == 2 { vk_d } else { layers };
    let l = layer.min(max_ly.saturating_sub(1));
    if m == 0 && l == 0 {
        return default_rt;
    }
    for &(cmip, clay, v) in tex.slice_views.iter() {
        if cmip == m && clay == l && v != VK_NULL_HANDLE {
            return v;
        }
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return default_rt;
    }
    let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
    let rt_usage = if tex.is_depth || tex.has_stencil {
        VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
    } else {
        VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
    };
    let vuci = VkImageViewUsageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
        pNext: null(),
        usage: rt_usage,
    };
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &vuci as *const _ as *const c_void,
        flags: 0,
        image: tex.vk_img,
        viewType: if img_type == VK_IMAGE_TYPE_1D { VK_IMAGE_VIEW_TYPE_1D } else { VK_IMAGE_VIEW_TYPE_2D },
        format: tex.vk_format,
        components: VkComponentMapping::default(),
        subresourceRange: VkImageSubresourceRange {
            aspectMask: image_aspect_for_tex(tex),
            baseMipLevel: m,
            levelCount: 1,
            baseArrayLayer: l,
            layerCount: 1,
        },
    };
    let mut view = VK_NULL_HANDLE;
    if vkCreateImageView(dev, &ivci, null(), &mut view) == VK_SUCCESS && view != VK_NULL_HANDLE {
        tex.slice_views.push((m, l, view));
        view
    } else {
        default_rt
    }
}

/// Resolves the effective Vulkan render-target format for an uncompressed color texture
/// when an `NVNtextureView` overrides its format (e.g. `RGBA8_SRGB` over `RGBA8_UNORM`).
pub(crate) fn resolve_uncompressed_rt_vk_format(tex_nvn_fmt: i32, tex_vk_fmt: u32, view_nvn_fmt: u16) -> u32 {
    if view_nvn_fmt == 0 {
        return tex_vk_fmt;
    }
    let tfi = nvn_format_info(tex_nvn_fmt);
    if tfi.is_compressed || tfi.is_depth || tfi.is_stencil {
        return tex_vk_fmt;
    }
    let vfi = nvn_format_info(i32::from(view_nvn_fmt));
    if vfi.valid
        && !vfi.is_compressed
        && !vfi.is_depth
        && !vfi.is_stencil
        && vfi.vk_fmt != 0
        && vfi.bytes_per_block == tfi.bytes_per_block
    {
        vfi.vk_fmt
    } else {
        tex_vk_fmt
    }
}

pub(crate) unsafe fn get_or_create_rt_view_fmt_locked(
    t: *mut OunceTexture,
    mip: u32,
    layer: u32,
    vk_fmt: u32,
) -> VkImageView {
    if t.is_null() {
        return VK_NULL_HANDLE;
    }
    if vk_fmt == 0 || vk_fmt == (*t).vk_format {
        return get_or_create_rt_view_locked(t, mip, layer);
    }
    let tex = &mut *t;
    if !tex.vk_created || tex.is_compressed || tex.samples > 1 {
        return get_or_create_rt_view_locked(t, mip, layer);
    }
    let (_, _, vk_d, layers, vk_mips) = vk_tex_dims(tex);
    let m = mip.min(vk_mips.saturating_sub(1));
    let max_ly = if tex.target == 2 { vk_d } else { layers };
    let l = layer.min(max_ly.saturating_sub(1));
    for &(cmip, clay, cfmt, is_lay, v) in tex.format_rt_views.iter() {
        if cmip == m && clay == l && cfmt == vk_fmt && !is_lay && v != VK_NULL_HANDLE {
            return v;
        }
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return get_or_create_rt_view_locked(t, mip, layer);
    }
    let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
    let rt_usage = if tex.is_depth || tex.has_stencil {
        VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
    } else {
        VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
    };
    let vuci = VkImageViewUsageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
        pNext: null(),
        usage: rt_usage,
    };
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &vuci as *const _ as *const c_void,
        flags: 0,
        image: tex.vk_img,
        viewType: if img_type == VK_IMAGE_TYPE_1D { VK_IMAGE_VIEW_TYPE_1D } else { VK_IMAGE_VIEW_TYPE_2D },
        format: vk_fmt,
        components: VkComponentMapping::default(),
        subresourceRange: VkImageSubresourceRange {
            aspectMask: image_aspect_for_tex(tex),
            baseMipLevel: m,
            levelCount: 1,
            baseArrayLayer: l,
            layerCount: 1,
        },
    };
    let mut view = VK_NULL_HANDLE;
    if vkCreateImageView(dev, &ivci, null(), &mut view) == VK_SUCCESS && view != VK_NULL_HANDLE {
        tex.format_rt_views.push((m, l, vk_fmt, false, view));
        view
    } else {
        get_or_create_rt_view_locked(t, mip, layer)
    }
}

pub(crate) unsafe fn get_or_create_layered_rt_view_fmt_locked(
    t: *mut OunceTexture,
    mip: u32,
    vk_fmt: u32,
) -> VkImageView {
    if t.is_null() {
        return VK_NULL_HANDLE;
    }
    if vk_fmt == 0 || vk_fmt == (*t).vk_format {
        return get_or_create_layered_rt_view_locked(t, mip);
    }
    let tex = &mut *t;
    let (_, _, _, layers, vk_mips) = vk_tex_dims(tex);
    if !tex.vk_created || tex.target == 2 || layers <= 1 || tex.is_compressed || tex.samples > 1 {
        return get_or_create_layered_rt_view_locked(t, mip);
    }
    let m = mip.min(vk_mips.saturating_sub(1));
    let all_layers = u32::MAX;
    for &(cmip, clay, cfmt, is_lay, v) in tex.format_rt_views.iter() {
        if cmip == m && clay == all_layers && cfmt == vk_fmt && is_lay && v != VK_NULL_HANDLE {
            return v;
        }
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return get_or_create_layered_rt_view_locked(t, mip);
    }
    let attachment = if tex.is_depth || tex.has_stencil {
        VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT
    } else {
        VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
    };
    let vuci = VkImageViewUsageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
        pNext: null(),
        usage: attachment | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
    };
    let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &vuci as *const _ as *const c_void,
        flags: 0,
        image: tex.vk_img,
        viewType: if img_type == VK_IMAGE_TYPE_1D { VK_IMAGE_VIEW_TYPE_1D_ARRAY } else { VK_IMAGE_VIEW_TYPE_2D_ARRAY },
        format: vk_fmt,
        components: VkComponentMapping::default(),
        subresourceRange: VkImageSubresourceRange {
            aspectMask: image_aspect_for_tex(tex),
            baseMipLevel: m,
            levelCount: 1,
            baseArrayLayer: 0,
            layerCount: layers,
        },
    };
    let mut view = VK_NULL_HANDLE;
    if vkCreateImageView(dev, &ivci, null(), &mut view) == VK_SUCCESS && view != VK_NULL_HANDLE {
        tex.format_rt_views.push((m, all_layers, vk_fmt, true, view));
        view
    } else {
        get_or_create_layered_rt_view_locked(t, mip)
    }
}

/// Ensures a `VkBufferView` over the backing `OuncePool::vk_buf` for `Dim=Buffer` texel buffers.
pub(crate) unsafe fn ensure_texel_buffer_view_locked(t: *mut OunceTexture) -> VkBufferView {
    texel_buffer_view_locked(t).unwrap_or(VK_NULL_HANDLE)
}

/// Validates a `target == 10` (or buffer-viewed) texture and returns `(offset, range, bpp, pool)`.
unsafe fn validate_texel_buf_locked(
    t: *mut OunceTexture,
) -> Result<(u64, u64, u64, *mut crate::ovk_types::OuncePool), &'static str> {
    if t.is_null() {
        return Err("no texture");
    }
    let tex = &mut *t;
    let pool = tex.pool;
    if pool.is_null() || !(*pool).in_use {
        return Err("the texture has no memory pool");
    }
    if (*pool).is_virtual {
        return Err("the memory pool is a virtual one");
    }
    if tex.vk_format == 0 {
        return Err("the format has no Vulkan format");
    }
    if (*pool).vk_buf == VK_NULL_HANDLE {
        ensure_pool_vk_buffer(pool);
    }
    if (*pool).vk_buf == VK_NULL_HANDLE || (*pool).vk_sz == 0 {
        return Err("the memory pool has no Vulkan buffer");
    }
    let offset = tex.pool_offset.max(0) as u64;
    if offset >= (*pool).vk_sz as u64 {
        return Err("the offset is past the pool");
    }
    let bpp = tex.bpp.max(1) as u64;
    let max_bytes = crate::ovk_vk::init::max_texel_buf_elems().saturating_mul(bpp);
    let raw_elem_bytes = if tex.target == 10 {
        (tex.width.max(1) as u64).saturating_mul(bpp)
    } else {
        (tex.width.max(1) as u64)
            .saturating_mul(tex.height.max(1) as u64)
            .saturating_mul(tex.depth.max(1) as u64)
            .saturating_mul(bpp)
    };
    let elem_bytes = raw_elem_bytes.min(max_bytes);
    let avail_pool = ((*pool).vk_sz as u64).saturating_sub(offset);
    let range = (elem_bytes.min(avail_pool) / bpp) * bpp;
    if range < bpp {
        return Err("the pool has no room for one texel");
    }
    Ok((offset, range, bpp, pool))
}

unsafe fn sync_texel_buf_dirty_to_mapped_locked(
    sc: Option<&mut OvkSubmitCtx>,
    t: *mut OunceTexture,
    pool: *mut crate::ovk_types::OuncePool,
    offset: u64,
    range: u64,
) {
    if !(*t).is_content_dirty() || (*pool).cpu.is_null() || (*pool).mapped.is_null() {
        return;
    }
    let copy_len = (range as usize).min((*pool).size.saturating_sub(offset as usize));
    if copy_len > 0 {
        let gpu_addr = (*pool).gpu_base.wrapping_add(offset);
        let batch_gen = sc.as_deref().map_or(0, |s| s.batch_gen);
        let mut live_buf = [(0u64, 0u64); 128];
        let (cnt, trunc, _, _) =
            collect_live_persistent_for_pool(gpu_addr, copy_len as u64, pool, batch_gen, &mut live_buf);
        let (batch_writes, synced_gaps) = match sc {
            Some(s) => (s.shader_writes.as_slice(), Some(&mut s.synced_cpu_gaps)),
            None => (&[][..], None),
        };
        sync_pool_cpu_gaps(
            batch_writes,
            &live_buf[..cnt],
            trunc,
            pool,
            offset as usize,
            gpu_addr,
            copy_len as u64,
            true,
            synced_gaps,
        );
    }
    (*t).set_content_dirty(false);
    crate::ovk_vk::cmd_capture::watch_write(t, "the view of a buffer texture");
}

/// The buffer view of a texture that a shader reads as a texture buffer, or why there is none.
pub(crate) unsafe fn texel_buffer_view_locked(t: *mut OunceTexture) -> Result<VkBufferView, &'static str> {
    texel_buffer_view_inner_locked(None, t, false)
}

/// Resolves a `VkBufferView` for `t` within `sc`, falling back to an aligned temporary slice in `upload_buf`
/// when `t`'s pool offset does not satisfy `minTexelBufferOffsetAlignment`.
pub(crate) unsafe fn texel_buffer_view_for_submit_locked(
    sc: &mut OvkSubmitCtx,
    t: *mut OunceTexture,
    writable: bool,
) -> Result<VkBufferView, &'static str> {
    texel_buffer_view_inner_locked(Some(sc), t, writable)
}

unsafe fn texel_buffer_view_inner_locked(
    mut sc: Option<&mut OvkSubmitCtx>,
    t: *mut OunceTexture,
    writable: bool,
) -> Result<VkBufferView, &'static str> {
    let (offset, range, _bpp, pool) = validate_texel_buf_locked(t)?;
    let tex = &mut *t;
    let min_align = crate::ovk_vk::init::min_texel_buf_align() as u64;
    let dev = sc.as_deref().filter(|s| !s.dev.is_null()).map_or_else(|| OVK_VK.lock().dev, |s| s.dev);
    if dev.is_null() {
        return Err("no device");
    }

    if offset % min_align == 0 {
        sync_texel_buf_dirty_to_mapped_locked(sc.as_deref_mut(), t, pool, offset, range);
        if tex.vk_buf_view != VK_NULL_HANDLE && tex.vk_buf_view_fmt == tex.vk_format {
            return Ok(tex.vk_buf_view);
        }
        if tex.vk_buf_view != VK_NULL_HANDLE {
            vkDestroyBufferView(dev, tex.vk_buf_view, null());
            crate::ovk_vk::core::note_destroyed_desc_handle(tex.vk_buf_view);
            tex.vk_buf_view = VK_NULL_HANDLE;
            tex.vk_buf_view_fmt = 0;
        }
        let bvci = VkBufferViewCreateInfo {
            sType: VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO,
            pNext: null(),
            flags: 0,
            buffer: (*pool).vk_buf,
            format: tex.vk_format,
            offset,
            range,
        };
        let mut bv: VkBufferView = VK_NULL_HANDLE;
        if vkCreateBufferView(dev, &bvci as *const _ as *const c_void, null(), &mut bv) == VK_SUCCESS
            && bv != VK_NULL_HANDLE
        {
            tex.vk_buf_view = bv;
            tex.vk_buf_view_fmt = tex.vk_format;
            return Ok(bv);
        } else {
            return Err("vkCreateBufferView failed");
        }
    }

    let Some(sc) = sc else {
        return Err("the offset in the pool is not aligned for a buffer view");
    };
    if writable {
        return Err("unaligned writable storage texel buffer");
    }
    if let Some(&(_, cached_bv)) = sc.unaligned_tb_views.iter().find(|&&(p, _)| core::ptr::eq(p, t)) {
        return Ok(cached_bv);
    }

    let copy_len = (range as usize).min((*pool).size.saturating_sub(offset as usize));
    if copy_len == 0 {
        return Err("the pool has no room for one texel");
    }
    let gpu_addr = (*pool).gpu_base.wrapping_add(offset);
    let mut live_buf = [(0u64, 0u64); 128];
    let (cnt, trunc, had_overlap, _) =
        collect_live_persistent_for_pool(gpu_addr, copy_len as u64, pool, sc.batch_gen, &mut live_buf);
    let gpu_end = gpu_addr.saturating_add(copy_len as u64);
    let batch_overlap = !sc.shader_writes.is_empty()
        && sc.shader_writes.iter().any(|&(wa, wl)| wl > 0 && wa < gpu_end && gpu_addr < wa.saturating_add(wl));
    let gpu_overlap = batch_overlap || had_overlap || cnt > 0 || trunc;
    let alloc_align = (min_align as usize).max(256);

    let up_off = if !gpu_overlap && (!(*pool).cpu.is_null() || !(*pool).mapped.is_null()) {
        let src_ptr = if !(*pool).cpu.is_null() {
            (*pool).cpu.add(offset as usize)
        } else {
            ((*pool).mapped as *const u8).add(offset as usize)
        };
        let Some(off) = alloc_upload_aligned_sc_locked(Some(sc), copy_len, alloc_align, alloc_align, src_ptr) else {
            return Err("upload buffer full for unaligned texel buffer");
        };
        off
    } else {
        if !(*pool).cpu.is_null() && !(*pool).mapped.is_null() {
            sync_pool_cpu_gaps(
                &sc.shader_writes,
                &live_buf[..cnt],
                trunc,
                pool,
                offset as usize,
                gpu_addr,
                copy_len as u64,
                tex.is_content_dirty(),
                Some(&mut sc.synced_cpu_gaps),
            );
        }
        if sc.rp_active {
            end_rp_locked(sc);
        }
        let Some(off) = alloc_upload_aligned_sc_locked(Some(sc), copy_len, alloc_align, alloc_align, null()) else {
            return Err("upload buffer full for GPU-written unaligned texel buffer");
        };
        let up_buf = if sc.upload_buf != VK_NULL_HANDLE { sc.upload_buf } else { upload_buf_handle() };
        cmd_copy_buffer_to_shader_read(sc.cmd, (*pool).vk_buf, offset, up_buf, off as u64, copy_len as u64);
        off
    };

    let up_buf = if sc.upload_buf != VK_NULL_HANDLE { sc.upload_buf } else { upload_buf_handle() };
    let bvci = VkBufferViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_BUFFER_VIEW_CREATE_INFO,
        pNext: null(),
        flags: 0,
        buffer: up_buf,
        format: tex.vk_format,
        offset: up_off as u64,
        range,
    };
    let mut bv: VkBufferView = VK_NULL_HANDLE;
    if vkCreateBufferView(dev, &bvci as *const _ as *const c_void, null(), &mut bv) != VK_SUCCESS
        || bv == VK_NULL_HANDLE
    {
        return Err("vkCreateBufferView failed for unaligned fallback");
    }
    if !retire_temp_buf_view(bv) {
        vkDestroyBufferView(dev, bv, null());
        return Err("retired buffer views full");
    }
    sc.unaligned_tb_views.push((t, bv));
    static UNALIGNED_LOGS: AtomicU32 = AtomicU32::new(0);
    let log_idx = UNALIGNED_LOGS.fetch_add(1, Ordering::Relaxed);
    if log_idx < 8 {
        log_rust_locked(format_args!(
            "[ouncevk] unaligned texel-buf fallback #{}: key=0x{:x} fmt={} w={} off=0x{:x} align={} range={} gpu={}",
            log_idx + 1,
            tex.key_obj,
            tex.vk_format,
            tex.width,
            offset,
            min_align,
            range,
            gpu_overlap
        ));
    }
    Ok(bv)
}

/// Syncs GPU-written `Dim=Buffer` bytes in `pool.vk_buf` to any aliased 2D/other `OunceTexture`s.
pub(crate) unsafe fn sync_buffer_tex_aliases_locked(sc: &mut OvkSubmitCtx, src_tex: *mut OunceTexture) {
    if src_tex.is_null() || sc.cmd.is_null() {
        return;
    }
    let src = &*src_tex;
    let pool = src.pool;
    if pool.is_null()
        || !(*pool).in_use
        || (*pool).vk_buf == VK_NULL_HANDLE
        || (*pool).alias_color_tex_count.load(Ordering::Acquire) == 0
    {
        return;
    }
    let src_off = src.pool_offset.max(0) as u64;
    let src_bytes = (src.width.max(1) as u64).saturating_mul(src.bpp.max(1) as u64);
    let src_end = src_off.saturating_add(src_bytes);
    if src_end <= src_off {
        return;
    }

    let aliases: alloc::vec::Vec<*mut OunceTexture> = {
        let mut tbl = NVN_TABLES.lock();
        (*pool)
            .alias_color_texs
            .iter()
            .filter_map(|&idx| {
                let t = tbl.textures.get_mut(idx as usize)?;
                if !t.in_use
                    || t.target == 10
                    || t.is_depth
                    || t.has_stencil
                    || t.is_compressed
                    || !core::ptr::eq(t.pool, pool)
                    || t.pool_offset < 0
                {
                    return None;
                }
                let tp = &mut **t as *mut OunceTexture;
                if core::ptr::eq(tp, src_tex) {
                    return None;
                }
                let doff = t.pool_offset as u64;
                if doff >= src_off && doff < src_end {
                    Some(tp)
                } else {
                    None
                }
            })
            .collect()
    };

    for dst_ptr in aliases {
        if !ensure_texture_locked(dst_ptr) {
            continue;
        }
        let dst = &mut *dst_ptr;
        let doff = dst.pool_offset.max(0) as u64;
        let (vk_w, vk_h, _, _, _) = vk_tex_dims(dst);
        let bpp = dst.bpp.max(1);
        let row_texels = if dst.stride > 0 && dst.stride >= vk_w * bpp { dst.stride / bpp } else { 0 };
        let row_elems = if row_texels > 0 { row_texels } else { vk_w };
        let need_bytes = (row_elems as u64).saturating_mul(vk_h as u64).saturating_mul(bpp as u64);
        if doff.saturating_add(need_bytes) > (*pool).vk_sz as u64 {
            continue;
        }
        cmd_transition_tex(sc.cmd, dst_ptr, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
        let bic = VkBufferImageCopy {
            bufferOffset: doff,
            bufferRowLength: row_texels,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                mipLevel: 0,
                baseArrayLayer: 0,
                layerCount: 1,
            },
            imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
            imageExtent: VkExtent3D { width: vk_w, height: vk_h, depth: 1 },
        };
        vkCmdCopyBufferToImage(sc.cmd, (*pool).vk_buf, dst.vk_img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &bic);
        let back = if dst.vk_storage_ok { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
        cmd_transition_tex(sc.cmd, dst_ptr, back);
        dst.set_content_dirty(false);
        crate::ovk_vk::cmd_capture::watch_write(dst_ptr, "the copy between textures that share a buffer");
        static FIRST_ALIAS: AtomicBool = AtomicBool::new(false);
        if !FIRST_ALIAS.swap(true, Ordering::Relaxed) {
            log_rust_locked(format_args!(
                "[ouncevk] first buf-tex alias sync src_off={:#x} -> dst {}x{} fmt={:#x} off={:#x}",
                src_off, vk_w, vk_h, dst.vk_format, doff
            ));
        }
    }
}

/// Returns or creates a 2D slice view `(mip, z)` on a 3D `2D_ARRAY_COMPATIBLE` texture.
pub(crate) unsafe fn get_or_create_3d_slice_view_locked(t: *mut OunceTexture, mip: u32, z: u32) -> VkImageView {
    if t.is_null() {
        return VK_NULL_HANDLE;
    }
    let tex = &mut *t;
    if !tex.vk_created || tex.target != 2 {
        return tex.vk_rt_view;
    }
    for &(cmip, cz, v) in tex.slice_views.iter() {
        if cmip == mip && cz == z && v != VK_NULL_HANDLE {
            return v;
        }
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return VK_NULL_HANDLE;
    }
    let rt_usage =
        VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    let vuci = VkImageViewUsageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
        pNext: null(),
        usage: rt_usage,
    };
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &vuci as *const _ as *const c_void,
        flags: 0,
        image: tex.vk_img,
        viewType: VK_IMAGE_VIEW_TYPE_2D,
        format: tex.vk_format,
        components: VkComponentMapping::default(),
        subresourceRange: VkImageSubresourceRange {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            baseMipLevel: mip,
            levelCount: 1,
            baseArrayLayer: z,
            layerCount: 1,
        },
    };
    let mut view = VK_NULL_HANDLE;
    if vkCreateImageView(dev, &ivci, null(), &mut view) == VK_SUCCESS && view != VK_NULL_HANDLE {
        tex.slice_views.push((mip, z, view));
        view
    } else {
        tex.vk_rt_view
    }
}

/// The view of all layers of one level of a cube map or an array texture, for a render target that has all
/// layers (see `kanso_vk::target_layers`). `VK_NULL_HANDLE` when the texture has one layer, is a 3D texture,
/// or when the view cannot be made; the caller then binds one layer.
pub(crate) unsafe fn get_or_create_layered_rt_view_locked(t: *mut OunceTexture, mip: u32) -> VkImageView {
    if t.is_null() {
        return VK_NULL_HANDLE;
    }
    let tex = &mut *t;
    let (_, _, _, layers, vk_mips) = vk_tex_dims(tex);
    if !tex.vk_created || tex.target == 2 || layers <= 1 || tex.is_compressed || tex.samples > 1 {
        return VK_NULL_HANDLE;
    }
    let m = mip.min(vk_mips.saturating_sub(1));
    // The list of views of one layer holds this view too, with a layer number that no texture has.
    let all_layers = u32::MAX;
    for &(cmip, clay, v) in tex.slice_views.iter() {
        if cmip == m && clay == all_layers && v != VK_NULL_HANDLE {
            return v;
        }
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return VK_NULL_HANDLE;
    }
    let attachment = if tex.is_depth || tex.has_stencil {
        VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT
    } else {
        VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
    };
    let vuci = VkImageViewUsageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
        pNext: null(),
        usage: attachment | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
    };
    let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &vuci as *const _ as *const c_void,
        flags: 0,
        image: tex.vk_img,
        viewType: if img_type == VK_IMAGE_TYPE_1D { VK_IMAGE_VIEW_TYPE_1D_ARRAY } else { VK_IMAGE_VIEW_TYPE_2D_ARRAY },
        format: tex.vk_format,
        components: VkComponentMapping::default(),
        subresourceRange: VkImageSubresourceRange {
            aspectMask: image_aspect_for_tex(tex),
            baseMipLevel: m,
            levelCount: 1,
            baseArrayLayer: 0,
            layerCount: layers,
        },
    };
    let mut view = VK_NULL_HANDLE;
    if vkCreateImageView(dev, &ivci, null(), &mut view) == VK_SUCCESS && view != VK_NULL_HANDLE {
        tex.slice_views.push((m, all_layers, view));
        view
    } else {
        VK_NULL_HANDLE
    }
}

/// Returns or creates a layered `2D_ARRAY` view covering all `depth` slices for GS 3D LUT rendering.
pub(crate) unsafe fn get_or_create_3d_layered_rt_view_locked(t: *mut OunceTexture, mip: u32) -> VkImageView {
    if t.is_null() {
        return VK_NULL_HANDLE;
    }
    let tex = &mut *t;
    if !tex.vk_created || tex.target != 2 {
        return tex.vk_rt_view;
    }
    let sentinel_z = u32::MAX;
    for &(cmip, cz, v) in tex.slice_views.iter() {
        if cmip == mip && cz == sentinel_z && v != VK_NULL_HANDLE {
            return v;
        }
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return VK_NULL_HANDLE;
    }
    let rt_usage =
        VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    let vuci = VkImageViewUsageCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO,
        pNext: null(),
        usage: rt_usage,
    };
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &vuci as *const _ as *const c_void,
        flags: 0,
        image: tex.vk_img,
        viewType: VK_IMAGE_VIEW_TYPE_2D_ARRAY,
        format: tex.vk_format,
        components: VkComponentMapping::default(),
        subresourceRange: VkImageSubresourceRange {
            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
            baseMipLevel: mip,
            levelCount: 1,
            baseArrayLayer: 0,
            layerCount: tex.depth.max(1) as u32,
        },
    };
    let mut view = VK_NULL_HANDLE;
    if vkCreateImageView(dev, &ivci, null(), &mut view) == VK_SUCCESS && view != VK_NULL_HANDLE {
        tex.slice_views.push((mip, sentinel_z, view));
        view
    } else {
        tex.vk_rt_view
    }
}

/// Returns or creates a `Cube` or `CubeArray` sampled view for a cube-compatible `2D` image (`w == h && layers >= 6`).
pub(crate) unsafe fn get_or_create_cube_view_locked(t: *mut OunceTexture, view_type: u32) -> VkImageView {
    static LOG_CUBE_FAILS: AtomicU32 = AtomicU32::new(0);
    if t.is_null() {
        return VK_NULL_HANDLE;
    }
    if view_type != VK_IMAGE_VIEW_TYPE_CUBE && view_type != VK_IMAGE_VIEW_TYPE_CUBE_ARRAY {
        return VK_NULL_HANDLE;
    }
    let tex = &mut *t;
    if !tex.vk_created {
        return VK_NULL_HANDLE;
    }
    let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
    let (w, h, _, layers, mips) = vk_tex_dims(tex);
    if img_type != VK_IMAGE_TYPE_2D || w != h || layers < 6 {
        return VK_NULL_HANDLE;
    }
    for &(sentinel, cached_vt, v) in tex.slice_views.iter() {
        if sentinel == u32::MAX && cached_vt == view_type && v != VK_NULL_HANDLE {
            return v;
        }
    }
    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return VK_NULL_HANDLE;
    }
    let layer_count = if view_type == VK_IMAGE_VIEW_TYPE_CUBE { 6 } else { (layers / 6) * 6 };
    let aspect = if tex.is_depth {
        if tex.depth_stencil_mode == 1 && tex.has_stencil {
            VK_IMAGE_ASPECT_STENCIL_BIT
        } else {
            VK_IMAGE_ASPECT_DEPTH_BIT
        }
    } else {
        VK_IMAGE_ASPECT_COLOR_BIT
    };
    let mut usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
    if tex.vk_storage_ok && tex.swizzle == [2, 3, 4, 5] {
        usage |= VK_IMAGE_USAGE_STORAGE_BIT;
    }
    let vuci =
        VkImageViewUsageCreateInfo { sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO, pNext: null(), usage };
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &vuci as *const _ as *const c_void,
        flags: 0,
        image: tex.vk_img,
        viewType: view_type,
        format: tex.vk_format,
        components: VkComponentMapping {
            r: nvn_swizzle_to_vk(tex.swizzle[0]),
            g: nvn_swizzle_to_vk(tex.swizzle[1]),
            b: nvn_swizzle_to_vk(tex.swizzle[2]),
            a: nvn_swizzle_to_vk(tex.swizzle[3]),
        },
        subresourceRange: VkImageSubresourceRange {
            aspectMask: aspect,
            baseMipLevel: 0,
            levelCount: mips,
            baseArrayLayer: 0,
            layerCount: layer_count,
        },
    };
    let mut view = VK_NULL_HANDLE;
    set_ovk_abort_ctx_fmt(format_args!(
        "vkCreateImageView(cube) vt={} {}x{} l={} m={} fmt={:#x}",
        view_type, w, h, layer_count, mips, tex.vk_format
    ));
    let rc = vkCreateImageView(dev, &ivci, null(), &mut view);
    clear_ovk_abort_ctx();
    if rc == VK_SUCCESS && view != VK_NULL_HANDLE {
        tex.slice_views.push((u32::MAX, view_type, view));
        view
    } else {
        if LOG_CUBE_FAILS.fetch_add(1, Ordering::Relaxed) < 16 {
            log_rust_locked(format_args!(
                "[ouncevk] vkCreateImageView(cube) failed rc={} vt={} tgt={} {}x{} l={} m={} fmt={:#x}",
                rc, view_type, tex.target, w, h, layers, mips, tex.vk_format
            ));
        }
        VK_NULL_HANDLE
    }
}

#[inline]
pub(crate) fn unviewed_slot_storage_ok(tex: &OunceTexture) -> bool {
    tex.vk_storage_ok && tex.swizzle == [2, 3, 4, 5]
}

#[inline]
pub(crate) fn find_cached_slot_view(
    views: &[(NvnTexViewShadow, VkImageView, bool)],
    shadow: &NvnTexViewShadow,
) -> Option<(VkImageView, bool)> {
    views.iter().find_map(|&(ref v, view, ok)| (v == shadow && view != VK_NULL_HANDLE).then_some((view, ok)))
}

pub(crate) unsafe fn get_slot_view_locked(slot_idx: usize) -> (VkImageView, bool) {
    let (tex_ptr, has_view, view_shadow, existing_view, existing_ok) = {
        let tbl = NVN_TABLES.lock();
        let Some(s) = tbl.tex_slots.get(slot_idx) else {
            return (VK_NULL_HANDLE, false);
        };
        (s.tex, s.has_view, s.view, s.vk_view, s.vk_storage_ok)
    };
    if tex_ptr.is_null() || !ensure_texture_locked(tex_ptr) {
        return (VK_NULL_HANDLE, false);
    }
    let tex = &*tex_ptr;
    if !has_view {
        return (tex.vk_sample_view, unviewed_slot_storage_ok(tex));
    }
    if existing_view != VK_NULL_HANDLE {
        return (existing_view, existing_ok);
    }
    if let Some((cached_view, cached_ok)) = find_cached_slot_view(&tex.slot_views, &view_shadow) {
        let mut tbl = NVN_TABLES.lock();
        if let Some(s) = tbl.tex_slots.get_mut(slot_idx) {
            if s.tex == tex_ptr && s.has_view && s.view == view_shadow {
                s.vk_view = cached_view;
                s.vk_storage_ok = cached_ok;
            }
        }
        return (cached_view, cached_ok);
    }

    let dev = OVK_VK.lock().dev;
    if dev.is_null() {
        return (tex.vk_sample_view, false);
    }

    let eff_fmt = if (view_shadow.flags & kanso_vk::nvn_shadow::OVK_VIEW_HAS_FORMAT) != 0 {
        nvn_format_info(view_shadow.format as i32).vk_fmt
    } else {
        tex.vk_format
    };
    let view_fmt_info = if (view_shadow.flags & kanso_vk::nvn_shadow::OVK_VIEW_HAS_FORMAT) != 0 {
        nvn_format_info(view_shadow.format as i32)
    } else {
        nvn_format_info(tex.format)
    };
    let view_storage_feat = format_supports_storage(eff_fmt);
    let (_, _, _, layers, mips) = vk_tex_dims(tex);

    let plan = plan_tex_slot_view(
        tex.target as u8,
        tex.depth,
        mips as i32,
        layers as i32,
        tex.swizzle,
        tex.depth_stencil_mode,
        view_fmt_info.is_depth,
        view_fmt_info.is_stencil,
        view_fmt_info.is_compressed,
        tex.vk_storage_ok,
        &view_shadow,
        view_storage_feat,
    );

    let mut usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
    if plan.storage_ok {
        usage |= VK_IMAGE_USAGE_STORAGE_BIT;
    }
    let vuci =
        VkImageViewUsageCreateInfo { sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_USAGE_CREATE_INFO, pNext: null(), usage };
    let aspect = if view_fmt_info.is_depth {
        if plan.depth_stencil_mode == 1 && view_fmt_info.is_stencil {
            VK_IMAGE_ASPECT_STENCIL_BIT
        } else {
            VK_IMAGE_ASPECT_DEPTH_BIT
        }
    } else {
        VK_IMAGE_ASPECT_COLOR_BIT
    };
    let ivci = VkImageViewCreateInfo {
        sType: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        pNext: &vuci as *const _ as *const c_void,
        flags: 0,
        image: tex.vk_img,
        viewType: plan.view_type as u32,
        format: if eff_fmt != 0 { eff_fmt } else { tex.vk_format },
        components: VkComponentMapping {
            r: nvn_swizzle_to_vk(plan.swizzle[0]),
            g: nvn_swizzle_to_vk(plan.swizzle[1]),
            b: nvn_swizzle_to_vk(plan.swizzle[2]),
            a: nvn_swizzle_to_vk(plan.swizzle[3]),
        },
        subresourceRange: VkImageSubresourceRange {
            aspectMask: aspect,
            baseMipLevel: plan.base_mip_level,
            levelCount: plan.level_count,
            baseArrayLayer: plan.base_array_layer,
            layerCount: plan.layer_count,
        },
    };
    let mut vk_view = VK_NULL_HANDLE;
    set_ovk_abort_ctx_fmt(format_args!("vkCreateImageView(slot) vt={} fmt={:#x}", ivci.viewType, ivci.format));
    let rc_slotv = vkCreateImageView(dev, &ivci, null(), &mut vk_view);
    clear_ovk_abort_ctx();
    if rc_slotv == VK_SUCCESS && vk_view != VK_NULL_HANDLE {
        (*tex_ptr).slot_views.push((view_shadow, vk_view, plan.storage_ok));
        let mut tbl = NVN_TABLES.lock();
        if let Some(s) = tbl.tex_slots.get_mut(slot_idx) {
            if s.tex == tex_ptr && s.has_view && s.view == view_shadow {
                s.vk_view = vk_view;
                s.vk_storage_ok = plan.storage_ok;
            }
        }
        (vk_view, plan.storage_ok)
    } else {
        static LOG_SLOT_FAILS: AtomicU32 = AtomicU32::new(0);
        if LOG_SLOT_FAILS.fetch_add(1, Ordering::Relaxed) < 16 {
            let (w, h, d, _, _) = vk_tex_dims(tex);
            log_rust_locked(format_args!(
                "[ouncevk] vkCreateImageView(slot) failed rc={} vt={} tgt={} {}x{}x{} l={} bl={} nl={} by={} ny={} fmt={:#x}",
                rc_slotv,
                ivci.viewType,
                tex.target,
                w,
                h,
                d,
                layers,
                plan.base_mip_level,
                plan.level_count,
                plan.base_array_layer,
                plan.layer_count,
                ivci.format
            ));
        }
        (tex.vk_sample_view, false)
    }
}

pub(crate) unsafe fn destroy_slot_view_locked(slot_idx: usize) {
    let mut tbl = NVN_TABLES.lock();
    if let Some(s) = tbl.tex_slots.get_mut(slot_idx) {
        s.vk_view = VK_NULL_HANDLE;
        s.vk_storage_ok = false;
    }
}

/// Destroys Vulkan resources for `t`. Caller MUST hold `WORK_LOCK` (drained) and `SHIM_LOCK`.
pub(crate) unsafe fn destroy_texture_work_locked(t: *mut OunceTexture) {
    if t.is_null() {
        return;
    }
    let tex = &mut *t;
    // A texture buffer has a buffer view and no image.
    if !tex.vk_created && tex.vk_buf_view == VK_NULL_HANDLE {
        return;
    }
    {
        let _tbl = NVN_TABLES.lock();
        crate::ovk_nvn::tex::pool_unregister_img_alias(tex);
    }
    let owns_backing = match tex.shared_img.take() {
        Some(arc) => Arc::try_unwrap(arc).is_ok(),
        None => true,
    };
    let dev = OVK_VK.lock().dev;
    if !dev.is_null() {
        for &(_, _, sv) in &tex.slice_views {
            if sv != VK_NULL_HANDLE {
                invalidate_fbs_for_view_locked(sv);
                vkDestroyImageView(dev, sv, null());
                crate::ovk_vk::core::note_destroyed_desc_handle(sv);
            }
        }
        tex.slice_views.clear();
        for &(_, _, _, _, fv) in &tex.format_rt_views {
            if fv != VK_NULL_HANDLE {
                invalidate_fbs_for_view_locked(fv);
                vkDestroyImageView(dev, fv, null());
                crate::ovk_vk::core::note_destroyed_desc_handle(fv);
            }
        }
        tex.format_rt_views.clear();
        for &(_, sv, _) in &tex.slot_views {
            if sv != VK_NULL_HANDLE {
                invalidate_fbs_for_view_locked(sv);
                vkDestroyImageView(dev, sv, null());
                crate::ovk_vk::core::note_destroyed_desc_handle(sv);
            }
        }
        tex.slot_views.clear();
        if tex.vk_rt_view != VK_NULL_HANDLE && tex.vk_rt_view != tex.vk_sample_view {
            invalidate_fbs_for_view_locked(tex.vk_rt_view);
            vkDestroyImageView(dev, tex.vk_rt_view, null());
            crate::ovk_vk::core::note_destroyed_desc_handle(tex.vk_rt_view);
        }
        if tex.vk_view != VK_NULL_HANDLE && tex.vk_view != tex.vk_sample_view {
            invalidate_fbs_for_view_locked(tex.vk_view);
            vkDestroyImageView(dev, tex.vk_view, null());
            crate::ovk_vk::core::note_destroyed_desc_handle(tex.vk_view);
        }
        if tex.vk_sample_view != VK_NULL_HANDLE {
            invalidate_fbs_for_view_locked(tex.vk_sample_view);
            vkDestroyImageView(dev, tex.vk_sample_view, null());
            crate::ovk_vk::core::note_destroyed_desc_handle(tex.vk_sample_view);
        }
        if owns_backing && tex.vk_img != VK_NULL_HANDLE {
            vkDestroyImage(dev, tex.vk_img, null());
        }
        if tex.vk_buf_view != VK_NULL_HANDLE {
            vkDestroyBufferView(dev, tex.vk_buf_view, null());
            crate::ovk_vk::core::note_destroyed_desc_handle(tex.vk_buf_view);
        }
        if owns_backing && tex.vk_mem != VK_NULL_HANDLE {
            mem_free_image_locked(tex.vk_slab_idx, tex.vk_mem, tex.vk_slab_off, tex.vk_slab_size);
        }
    }
    tex.vk_img = VK_NULL_HANDLE;
    tex.vk_mem = VK_NULL_HANDLE;
    tex.vk_sample_view = VK_NULL_HANDLE;
    tex.vk_view = VK_NULL_HANDLE;
    tex.vk_rt_view = VK_NULL_HANDLE;
    tex.vk_buf_view = VK_NULL_HANDLE;
    tex.vk_buf_view_fmt = 0;
    tex.vk_created = false;
    tex.vk_slab_idx = -1;
}

/// The buffer views of texture buffers the game gave up, until no frame in flight can use them.
static RETIRED_BUF_VIEWS: SpinLock<RetireList<VkBufferView, RETIRED_BUF_VIEWS_MAX>> =
    SpinLock::new_ranked(RetireList::new(), "RETIRED_BUF_VIEWS", 36);
const RETIRED_BUF_VIEWS_MAX: usize = 4096;

#[derive(Clone, Copy)]
struct RetiredImage {
    img: VkImage,
    mem: VkDeviceMemory,
    slab_idx: i32,
    slab_off: u64,
    slab_size: u64,
    sample_view: VkImageView,
    view: VkImageView,
    rt_view: VkImageView,
}

const RETIRED_IMAGES_MAX: usize = 256;
const RETIRED_VIEWS_MAX: usize = 512;
const RETIRED_IMAGE_BYTES_CAP: u64 = 64 * 1024 * 1024;

static RETIRED_IMAGES: SpinLock<RetireList<RetiredImage, RETIRED_IMAGES_MAX>> =
    SpinLock::new_ranked(RetireList::new(), "RETIRED_IMAGES", 36);
static RETIRED_VIEWS: SpinLock<RetireList<VkImageView, RETIRED_VIEWS_MAX>> =
    SpinLock::new_ranked(RetireList::new(), "RETIRED_VIEWS", 36);
static RETIRED_IMAGE_BYTES: AtomicU64 = AtomicU64::new(0);

/// Destroys the retired buffer views that no frame in flight can use. The caller holds the shim lock.
unsafe fn destroy_free_buf_views_locked() {
    let dev = OVK_VK.lock().dev;
    loop {
        let Some(view) = RETIRED_BUF_VIEWS.lock().pop_free() else {
            break;
        };
        if !dev.is_null() && view != VK_NULL_HANDLE {
            vkDestroyBufferView(dev, view, null());
            crate::ovk_vk::core::note_destroyed_desc_handle(view);
        }
    }
}

/// Destroys the retired texture images, image views and slab allocations that no frame in flight can use.
/// The caller holds `SHIM_LOCK` and neither `OVK_VK` nor `NVN_TABLES`.
unsafe fn destroy_free_retired_images_locked() {
    let dev = OVK_VK.lock().dev;
    loop {
        let Some(r) = RETIRED_IMAGES.lock().pop_free() else {
            break;
        };
        let mut cur = RETIRED_IMAGE_BYTES.load(Ordering::Relaxed);
        loop {
            let next = cur.saturating_sub(r.slab_size);
            match RETIRED_IMAGE_BYTES.compare_exchange_weak(cur, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(v) => cur = v,
            }
        }
        if !dev.is_null() {
            let mut unique_views = [VK_NULL_HANDLE; 3];
            let mut nv = 0usize;
            for v in [r.rt_view, r.view, r.sample_view] {
                if v != VK_NULL_HANDLE && !unique_views[..nv].contains(&v) {
                    unique_views[nv] = v;
                    nv += 1;
                }
            }
            for &v in &unique_views[..nv] {
                invalidate_fbs_for_view_locked(v);
                vkDestroyImageView(dev, v, null());
                crate::ovk_vk::core::note_destroyed_desc_handle(v);
            }
            if r.img != VK_NULL_HANDLE {
                vkDestroyImage(dev, r.img, null());
            }
            if r.mem != VK_NULL_HANDLE {
                mem_free_image_locked(r.slab_idx, r.mem, r.slab_off, r.slab_size);
            }
        }
    }
    loop {
        let Some(v) = RETIRED_VIEWS.lock().pop_free() else {
            break;
        };
        if !dev.is_null() && v != VK_NULL_HANDLE {
            invalidate_fbs_for_view_locked(v);
            vkDestroyImageView(dev, v, null());
            crate::ovk_vk::core::note_destroyed_desc_handle(v);
        }
    }
}

/// Frame slot `slot` has completed: the buffer views that waited only for it are destroyed. The caller holds the
/// shim lock.
pub(crate) unsafe fn retired_buf_views_slot_done_locked(slot: usize) {
    RETIRED_BUF_VIEWS.lock().slot_done(slot);
    destroy_free_buf_views_locked();
}

/// Frame slot `slot` has completed: the retired texture images and views that waited only for it are destroyed.
/// The caller holds the shim lock.
pub(crate) unsafe fn retired_images_slot_done_locked(slot: usize) {
    RETIRED_IMAGES.lock().slot_done(slot);
    RETIRED_VIEWS.lock().slot_done(slot);
    destroy_free_retired_images_locked();
}

/// The GPU has no work left and no command buffer is being recorded: all retired buffer views are destroyed.
/// The caller holds the shim lock.
pub(crate) unsafe fn retired_buf_views_all_done_locked() {
    RETIRED_BUF_VIEWS.lock().all_done();
    destroy_free_buf_views_locked();
}

/// The GPU has no work left and no command buffer is being recorded: all retired texture images and views are
/// destroyed. The caller holds the shim lock.
pub(crate) unsafe fn retired_images_all_done_locked() {
    RETIRED_IMAGES.lock().all_done();
    RETIRED_VIEWS.lock().all_done();
    destroy_free_retired_images_locked();
}

pub(crate) unsafe fn retire_temp_buf_view(view: VkBufferView) -> bool {
    if view == VK_NULL_HANDLE {
        return true;
    }
    let all = RetireList::<VkBufferView, RETIRED_BUF_VIEWS_MAX>::all_slots(OVK_FIF);
    RETIRED_BUF_VIEWS.lock().retire(view, all)
}

/// Takes the buffer view of texture buffer `t` away and keeps it until no frame in flight can use it. `false`
/// when the list is full: the view is still in `t`.
pub(crate) unsafe fn retire_buf_view(t: *mut OunceTexture) -> bool {
    let view = (*t).vk_buf_view;
    if view == VK_NULL_HANDLE {
        return true;
    }
    let all = RetireList::<VkBufferView, RETIRED_BUF_VIEWS_MAX>::all_slots(OVK_FIF);
    if !RETIRED_BUF_VIEWS.lock().retire(view, all) {
        return false;
    }
    (*t).vk_buf_view = VK_NULL_HANDLE;
    (*t).vk_buf_view_fmt = 0;
    true
}

/// Moves `t`'s Vulkan image, views, and slab backing into the GPU retire queues if capacity allows.
/// Caller holds `WORK_LOCK` and `SHIM_LOCK`. Returns `false` when the retire queues are over capacity and a
/// GPU drain is required.
unsafe fn try_retire_texture_work_locked(t: *mut OunceTexture) -> bool {
    if t.is_null() {
        return true;
    }
    let tex = &mut *t;
    if !tex.vk_created && tex.vk_buf_view == VK_NULL_HANDLE {
        return true;
    }
    if tex.vk_buf_view != VK_NULL_HANDLE && !retire_buf_view(t) {
        return false;
    }
    if !tex.vk_created {
        return true;
    }
    let owns_backing = tex.shared_img.as_ref().is_none_or(|s| Arc::strong_count(s) == 1);
    if owns_backing
        && RETIRED_IMAGE_BYTES.load(Ordering::Relaxed).saturating_add(tex.vk_slab_size) > RETIRED_IMAGE_BYTES_CAP
    {
        return false;
    }
    let need_slice = tex.slice_views.iter().filter(|&&(_, _, sv)| sv != VK_NULL_HANDLE).count()
        + tex.format_rt_views.iter().filter(|&&(_, _, _, _, fv)| fv != VK_NULL_HANDLE).count()
        + tex.slot_views.iter().filter(|&&(_, sv, _)| sv != VK_NULL_HANDLE).count();
    if need_slice > 0 && RETIRED_VIEWS.lock().len().saturating_add(need_slice) > RETIRED_VIEWS_MAX {
        return false;
    }
    let all_img = RetireList::<RetiredImage, RETIRED_IMAGES_MAX>::all_slots(OVK_FIF);
    let rec = RetiredImage {
        img: if owns_backing { tex.vk_img } else { VK_NULL_HANDLE },
        mem: if owns_backing { tex.vk_mem } else { VK_NULL_HANDLE },
        slab_idx: if owns_backing { tex.vk_slab_idx } else { -1 },
        slab_off: if owns_backing { tex.vk_slab_off } else { 0 },
        slab_size: if owns_backing { tex.vk_slab_size } else { 0 },
        sample_view: tex.vk_sample_view,
        view: tex.vk_view,
        rt_view: tex.vk_rt_view,
    };
    if !RETIRED_IMAGES.lock().retire(rec, all_img) {
        return false;
    }
    if need_slice > 0 {
        let all_view = RetireList::<VkImageView, RETIRED_VIEWS_MAX>::all_slots(OVK_FIF);
        let mut rv = RETIRED_VIEWS.lock();
        for &(_, _, sv) in &tex.slice_views {
            if sv != VK_NULL_HANDLE {
                let _ = rv.retire(sv, all_view);
            }
        }
        for &(_, _, _, _, fv) in &tex.format_rt_views {
            if fv != VK_NULL_HANDLE {
                let _ = rv.retire(fv, all_view);
            }
        }
        for &(_, sv, _) in &tex.slot_views {
            if sv != VK_NULL_HANDLE {
                let _ = rv.retire(sv, all_view);
            }
        }
        tex.slice_views.clear();
        tex.format_rt_views.clear();
        tex.slot_views.clear();
    } else {
        tex.slice_views.clear();
        tex.format_rt_views.clear();
        tex.slot_views.clear();
    }
    RETIRED_IMAGE_BYTES.fetch_add(rec.slab_size, Ordering::Relaxed);
    drop(tex.shared_img.take());
    tex.vk_img = VK_NULL_HANDLE;
    tex.vk_mem = VK_NULL_HANDLE;
    tex.vk_sample_view = VK_NULL_HANDLE;
    tex.vk_view = VK_NULL_HANDLE;
    tex.vk_rt_view = VK_NULL_HANDLE;
    tex.vk_layout = VK_IMAGE_LAYOUT_UNDEFINED;
    tex.vk_created = false;
    tex.vk_slab_idx = -1;
    tex.vk_slab_off = 0;
    tex.vk_slab_size = 0;
    {
        let _tbl = NVN_TABLES.lock();
        crate::ovk_nvn::tex::pool_unregister_img_alias(tex);
    }
    true
}

/// Retires `texs` and `extra_views` via GPU fence queues, draining the GPU once if any queue exceeds its
/// budget so remaining items are destroyed immediately. Caller must hold neither `WORK_LOCK`, `SHIM_LOCK`, nor
/// `NVN_TABLES`.
pub(crate) unsafe fn retire_or_destroy_textures(texs: &[*mut OunceTexture], extra_views: &[VkImageView]) {
    if texs.is_empty() && extra_views.is_empty() {
        return;
    }
    work_lock();
    let mut guard = kanso_shims_tls_enter();
    let mut drained = false;
    let all_view = RetireList::<VkImageView, RETIRED_VIEWS_MAX>::all_slots(OVK_FIF);

    for &t in texs {
        if !drained && try_retire_texture_work_locked(t) {
            continue;
        }
        if !drained {
            kanso_shims_tls_exit(guard);
            work_drain_unlocked();
            guard = kanso_shims_tls_enter();
            drained = true;
        }
        destroy_texture_work_locked(t);
    }

    for &v in extra_views {
        if v == VK_NULL_HANDLE {
            continue;
        }
        if !drained {
            if RETIRED_VIEWS.lock().retire(v, all_view) {
                continue;
            }
            kanso_shims_tls_exit(guard);
            work_drain_unlocked();
            guard = kanso_shims_tls_enter();
            drained = true;
        }
        let dev = OVK_VK.lock().dev;
        if !dev.is_null() {
            invalidate_fbs_for_view_locked(v);
            vkDestroyImageView(dev, v, null());
            crate::ovk_vk::core::note_destroyed_desc_handle(v);
        }
    }

    kanso_shims_tls_exit(guard);
    work_unlock();
}

pub(crate) unsafe fn destroy_texture(t: *mut OunceTexture) {
    if t.is_null() {
        return;
    }
    // A texture buffer has only a buffer view. A game can make one anew for each draw, so this does not wait
    // for the GPU. Take `work_lock` so retiring cannot race with `ovk_replay_submit`.
    work_lock();
    let retired_buf_only = !(*t).vk_created && retire_buf_view(t);
    work_unlock();
    if retired_buf_only {
        return;
    }
    retire_or_destroy_textures(&[t], &[]);
}

/// For the texture trace: how many of the first bytes (at most 64 KiB) of a texture's guest storage are 0 and
/// 0xFF, and a hash of them. Says whether the storage had pixels when the loader read it.
unsafe fn storage_summary(addr: u64) -> (usize, usize, usize, u32) {
    let mut avail = 0usize;
    let p = ovk_cpu_ptr_range(addr, &mut avail);
    if p.is_null() {
        return (0, 0, 0, 0);
    }
    let bytes = core::slice::from_raw_parts(p, avail.min(64 * 1024));
    let mut zeros = 0;
    let mut ones = 0;
    let mut hash = 0x811c_9dc5u32;
    for &b in bytes {
        zeros += usize::from(b == 0);
        ones += usize::from(b == 0xFF);
        hash = (hash ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    (bytes.len(), zeros, ones, hash)
}

/// Names a texture as the source of the uploads until it is dropped (`upload_stats`).
struct UploadSourceGuard;

impl UploadSourceGuard {
    fn texture(reason: u8, key: u64) -> Self {
        crate::ovk_vk::upload_stats::STATS.set(crate::ovk_vk::upload_stats::Source::Texture, reason, key);
        Self
    }
}

impl Drop for UploadSourceGuard {
    fn drop(&mut self) {
        crate::ovk_vk::upload_stats::STATS.clear_source();
    }
}

pub(crate) unsafe fn upload_from_pool_locked(sc: &mut OvkSubmitCtx, t: *mut OunceTexture) {
    if t.is_null() || (*t).pool.is_null() || !(*(*t).pool).in_use {
        return;
    }
    let frame = crate::ovk_vk::present::present_count();
    if kanso_nvn::layout::is_cpu_written_linear((*t).flags) && !(*t).is_content_dirty() {
        crate::ovk_vk::cpu_linear::mark_if_cpu_changed_locked(t, frame);
    }
    if !(*t).is_content_dirty() {
        return;
    }
    let tex = &mut *t;
    if !ensure_texture_locked(t) {
        return;
    }
    if !tex.is_content_dirty() {
        return;
    }
    let _source = UploadSourceGuard::texture(tex.dirty_by, tex.key_obj);
    tex.dirty_by = 0;
    crate::ovk_vk::cpu_linear::note_upload_locked(t, frame);
    let desc = tex.to_desc();
    let pool_gpu = (*tex.pool).gpu_base;
    let base_addr = pool_gpu.wrapping_add(tex.pool_offset as u64);
    if crate::tracechan::enabled(kanso_vk::trace_chan::Channel::Texture) {
        let (n, zeros, ones, hash) = storage_summary(base_addr);
        crate::trace_locked!(
            kanso_vk::trace_chan::Channel::Texture,
            "upload key=0x{:x} fmt=0x{:x} {}x{}x{} lv={} storage=0x{:x}: first {} bytes zero={} ff={} hash={:08x}",
            tex.key_obj,
            tex.format,
            tex.width,
            tex.height,
            tex.depth,
            tex.levels,
            base_addr,
            n,
            zeros,
            ones,
            hash
        );
    }

    let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
    let (vk_w, vk_h, z_slices, layers, mips) = vk_tex_dims(tex);

    let target_layout =
        if tex.vk_storage_ok { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };

    cmd_barrier_image(
        sc.cmd,
        tex.vk_img,
        tex.vk_aspect,
        mips,
        layers,
        tex.current_layout(),
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    );

    let mut copied_any = false;
    // Why a level was not copied, with the bytes there were and the bytes that were necessary.
    let mut miss: (&str, usize, usize) = ("no level", 0, 0);
    if tex.target == 10 {
        let bpp = tex.bpp.max(1) as usize;
        let total_2d = (vk_w as usize).saturating_mul(vk_h as usize).saturating_mul(bpp);
        let elem_bytes = (tex.width.max(1) as usize).saturating_mul(bpp).min(total_2d);
        let mut avail = 0usize;
        let src_ptr = ovk_cpu_ptr_range(base_addr, &mut avail);
        if !src_ptr.is_null() && avail > 0 && total_2d > 0 {
            if let Some(off) = alloc_upload_sc_locked(Some(sc), total_2d, 256, null()) {
                let up_base = upload_ptr_base();
                if !up_base.is_null() {
                    let src_slice = core::slice::from_raw_parts(src_ptr, avail);
                    let dst_slice = core::slice::from_raw_parts_mut(up_base.add(off), total_2d);
                    let n = avail.min(elem_bytes);
                    dst_slice[..n].copy_from_slice(&src_slice[..n]);
                    if n < total_2d {
                        dst_slice[n..].fill(0);
                    }
                    let bic = VkBufferImageCopy {
                        bufferOffset: off as u64,
                        bufferRowLength: 0,
                        bufferImageHeight: 0,
                        imageSubresource: VkImageSubresourceLayers {
                            aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                            mipLevel: 0,
                            baseArrayLayer: 0,
                            layerCount: 1,
                        },
                        imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                        imageExtent: VkExtent3D { width: vk_w, height: vk_h, depth: 1 },
                    };
                    set_ovk_abort_ctx("vkCmdCopyBufferToImage(pool_buf2d)");
                    vkCmdCopyBufferToImage(
                        sc.cmd,
                        upload_buf_handle(),
                        tex.vk_img,
                        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                        1,
                        &bic,
                    );
                    clear_ovk_abort_ctx();
                    copied_any = true;
                }
            }
        }
    } else {
        let is_virt = (*tex.pool).is_virtual;
        let nvx_pitch = tex.nvx_linear_pitch;
        let use_nvx_linear = (tex.flags & kanso_vk::nvn_shadow::OVK_TEX_FLAG_LINEAR) == 0
            && nvx_pitch != 0
            && tex.bpp > 0
            && nvx_pitch.is_multiple_of(tex.bpp);
        let is_linear = (tex.flags & kanso_vk::nvn_shadow::OVK_TEX_FLAG_LINEAR) != 0 || use_nvx_linear;
        let upload_desc = if use_nvx_linear {
            kanso_abi::OvkTexDesc {
                flags: desc.flags | kanso_vk::nvn_shadow::OVK_TEX_FLAG_LINEAR,
                stride: nvx_pitch,
                ..desc
            }
        } else {
            desc
        };
        let mut scratch = alloc::vec::Vec::new();
        for mip in 0..mips {
            for lay in 0..layers {
                // A linear texture (the glyph cache of `nn::font` or Pitch-linear VIC output) has rows `stride`
                // bytes apart; the copy reads them with that pitch and tells Vulkan the row length in texels.
                let geom = if is_linear {
                    linear_level_geom_layer(&upload_desc, mip, lay)
                } else {
                    tex_level_geom_layer(&upload_desc, mip, lay)
                };
                let Some(geom) = geom else {
                    miss = ("no geometry for the level", 0, 0);
                    continue;
                };
                let addr = base_addr.wrapping_add(geom.base_offset as u64);
                let pitch = if is_linear { geom.laid_out_row_bytes.max(1) } else { geom.row_bytes.max(1) } as usize;
                let row_texels = if is_linear { linear_row_texels(&upload_desc, &geom) } else { Some(0) };
                let Some(row_texels) = row_texels else {
                    miss = ("the stride of the linear texture is no whole number of texels", pitch, 0);
                    continue;
                };
                let level_slices = geom.slices.max(1) as usize;
                let lin_bytes =
                    geom.linear_bytes.max(pitch.saturating_mul(geom.rows.max(1) as usize).saturating_mul(level_slices));
                let geom_rel = OvkLevelGeom { base_offset: 0, ..geom };

                let src_slice: &[u8] = if is_virt {
                    let need_src = if is_linear { lin_bytes } else { level_swizzled_bytes(&geom).max(lin_bytes) };
                    if need_src == 0 {
                        continue;
                    }
                    scratch.resize(need_src, 0);
                    if !with_global_vspace(|vs| vs.gather_bytes(addr, &mut scratch)) {
                        miss = ("the virtual pool has no memory for the level", 0, need_src);
                        continue;
                    }
                    &scratch
                } else {
                    let mut avail = 0usize;
                    let src_ptr = ovk_cpu_ptr_range(addr, &mut avail);
                    if src_ptr.is_null() || avail == 0 {
                        miss = ("the storage address is in no pool", 0, lin_bytes);
                        continue;
                    }
                    core::slice::from_raw_parts(src_ptr, avail)
                };
                miss = ("no room in the upload buffer", src_slice.len(), lin_bytes);

                // A level larger than the staging share of one frame goes up in bands of rows.
                let share = upload_share();
                if needs_bands(lin_bytes, share) && img_type != VK_IMAGE_TYPE_1D {
                    let block_h = u32::from(nvn_format_info(desc.format).block_h);
                    let Some(bands) = level_bands(&geom_rel, pitch, band_budget(share)) else {
                        miss = ("one row is larger than the upload buffer", share, pitch);
                        continue;
                    };
                    let mut count = 0u32;
                    let mut done = true;
                    for band in bands {
                        let n = band_len(&band, pitch).unwrap_or(0);
                        let off = if n == 0 { None } else { alloc_upload_sc_locked(Some(sc), n, n, null()) };
                        let up_base = upload_ptr_base();
                        let Some(off) = off.filter(|_| !up_base.is_null()) else {
                            miss = ("no room in the upload buffer for a band", share, n);
                            done = false;
                            break;
                        };
                        let dst_slice = core::slice::from_raw_parts_mut(up_base.add(off), n);
                        let ok = if is_linear {
                            match linear_band_range(&geom_rel, &band, pitch).and_then(|r| src_slice.get(r)) {
                                Some(rows) => {
                                    dst_slice.copy_from_slice(rows);
                                    true
                                }
                                None => false,
                            }
                        } else {
                            deswizzle_band_tegra(&geom_rel, &band, src_slice, dst_slice, pitch)
                        };
                        if !ok {
                            miss = (
                                "the storage is shorter than the level",
                                src_slice.len(),
                                level_swizzled_bytes(&geom).max(lin_bytes),
                            );
                            done = false;
                            break;
                        }
                        let (first_row, rows) = band_texel_rows(&band, block_h, (vk_h >> mip).max(1));
                        let bic = VkBufferImageCopy {
                            bufferOffset: off as u64,
                            bufferRowLength: row_texels,
                            bufferImageHeight: 0,
                            imageSubresource: VkImageSubresourceLayers {
                                aspectMask: if tex.is_depth {
                                    VK_IMAGE_ASPECT_DEPTH_BIT
                                } else {
                                    VK_IMAGE_ASPECT_COLOR_BIT
                                },
                                mipLevel: mip,
                                baseArrayLayer: lay,
                                layerCount: 1,
                            },
                            imageOffset: VkOffset3D { x: 0, y: first_row as i32, z: band.z as i32 },
                            imageExtent: VkExtent3D { width: (vk_w >> mip).max(1), height: rows, depth: 1 },
                        };
                        // The staging buffer can have sent the commands before this band: `sc.cmd` is read here.
                        set_ovk_abort_ctx("vkCmdCopyBufferToImage(pool_band)");
                        vkCmdCopyBufferToImage(
                            sc.cmd,
                            upload_buf_handle(),
                            tex.vk_img,
                            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                            1,
                            &bic,
                        );
                        clear_ovk_abort_ctx();
                        count += 1;
                    }
                    if done {
                        copied_any = true;
                        static LINES: AtomicU32 = AtomicU32::new(0);
                        if LINES.fetch_add(1, Ordering::Relaxed) < 4 {
                            log_rust_locked(format_args!(
                                "[ouncevk] texture level uploaded in {} bands: key=0x{:x} fmt=0x{:x} {}x{}x{} mip={} layer={} ({} bytes, the share of one frame is {} bytes)",
                                count, tex.key_obj, tex.format, tex.width, tex.height, tex.depth,
                                mip, lay, lin_bytes, share
                            ));
                        }
                    }
                    continue;
                }

                if let Some(off) = alloc_upload_sc_locked(Some(sc), lin_bytes, lin_bytes, null()) {
                    let up_base = upload_ptr_base();
                    if !up_base.is_null() {
                        let dst_slice = core::slice::from_raw_parts_mut(up_base.add(off), lin_bytes);
                        let ok = if is_linear {
                            let n = src_slice.len().min(lin_bytes);
                            dst_slice[..n].copy_from_slice(&src_slice[..n]);
                            true
                        } else {
                            deswizzle_level_tegra(&geom_rel, src_slice, dst_slice, pitch)
                        };
                        if !ok {
                            miss = (
                                "the storage is shorter than the level",
                                src_slice.len(),
                                level_swizzled_bytes(&geom).max(lin_bytes),
                            );
                        }
                        if ok {
                            let bic = VkBufferImageCopy {
                                bufferOffset: off as u64,
                                bufferRowLength: row_texels,
                                bufferImageHeight: 0,
                                imageSubresource: VkImageSubresourceLayers {
                                    aspectMask: if tex.is_depth {
                                        VK_IMAGE_ASPECT_DEPTH_BIT
                                    } else {
                                        VK_IMAGE_ASPECT_COLOR_BIT
                                    },
                                    mipLevel: mip,
                                    baseArrayLayer: lay,
                                    layerCount: 1,
                                },
                                imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                                imageExtent: VkExtent3D {
                                    width: (vk_w >> mip).max(1),
                                    height: if img_type == VK_IMAGE_TYPE_1D { 1 } else { (vk_h >> mip).max(1) },
                                    depth: (z_slices >> mip).max(1),
                                },
                            };
                            set_ovk_abort_ctx(if is_virt {
                                "vkCmdCopyBufferToImage(pool_v)"
                            } else {
                                "vkCmdCopyBufferToImage(pool)"
                            });
                            vkCmdCopyBufferToImage(
                                sc.cmd,
                                upload_buf_handle(),
                                tex.vk_img,
                                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                                1,
                                &bic,
                            );
                            clear_ovk_abort_ctx();
                            copied_any = true;
                        }
                    }
                }
            }
        }
    }

    cmd_barrier_image(
        sc.cmd,
        tex.vk_img,
        tex.vk_aspect,
        mips,
        layers,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        target_layout,
    );
    tex.set_current_layout(target_layout);
    if copied_any {
        tex.set_content_dirty(false);
        crate::ovk_vk::cmd_capture::watch_write(t, "the upload from the memory pool");
    } else {
        // The texture stays empty and is tried again at its next use: say why, for the first cases.
        static LINES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if LINES.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 8 {
            log_rust_locked(format_args!(
                "[ouncevk] texture not uploaded: key=0x{:x} fmt=0x{:x} {}x{}x{} lv={} flags=0x{:x} pool off=0x{:x} size=0x{:x}: {} (have {} bytes, need {})",
                tex.key_obj, tex.format, tex.width, tex.height, tex.depth, tex.levels, tex.flags,
                tex.pool_offset, (*tex.pool).size, miss.0, miss.1, miss.2
            ));
        }
    }
}

unsafe fn pkg_alloc_upload_locked(slot: usize, cmd: &mut VkCommandBuffer, bytes: usize) -> Option<usize> {
    if let Some(off) = alloc_upload_locked(bytes, 256, null()) {
        return Some(off);
    }
    crate::ovk_vk::upload_stats::STATS.ring_flush();
    submit_work_cmd_sync_locked(slot);
    *cmd = begin_work_cmd_locked(slot);
    alloc_upload_locked(bytes, 256, null())
}

pub(crate) unsafe fn upload_packaged_locked(t: *mut OunceTexture) {
    if t.is_null() || (*t).packaged_data.is_null() {
        return;
    }
    work_lock();
    let slot = work_acquire_slot_unlocked();
    let guard = kanso_shims_tls_enter();
    if ensure_texture_locked(t) {
        let tex = &mut *t;
        let _source = UploadSourceGuard::texture(crate::ovk_vk::upload_stats::Reason::Packaged as u8, tex.key_obj);
        let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
        let (vk_w, vk_h, z_slices, layers, mips) = vk_tex_dims(tex);
        let desc = tex.to_desc();
        let total_len = tex_calc_layout(&desc).size;
        let is_linear = (tex.flags & kanso_vk::nvn_shadow::OVK_TEX_FLAG_LINEAR) != 0;
        let aspect = if tex.is_depth { VK_IMAGE_ASPECT_DEPTH_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT };
        let dst_lay =
            if tex.vk_storage_ok { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };

        let mut cmd = begin_work_cmd_locked(slot);
        let mut copied_any = false;
        // The work lock keeps the slot and its mapping stable across all levels and layers.
        // A band flush resets its offset, not its backing buffer.
        let up_base = upload_ptr_base();
        let up_buf = upload_buf_handle();
        let share = upload_share();
        if total_len > 0 && !up_base.is_null() {
            let total_src = core::slice::from_raw_parts(tex.packaged_data, total_len);
            cmd_barrier_image(
                cmd,
                tex.vk_img,
                tex.vk_aspect,
                mips,
                layers,
                tex.current_layout(),
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            );

            for mip in 0..mips {
                let mip_w = (vk_w >> mip).max(1);
                let mip_h = if img_type == VK_IMAGE_TYPE_1D { 1 } else { (vk_h >> mip).max(1) };
                let mip_d = (z_slices >> mip).max(1);
                for lay in 0..layers {
                    let geom = if is_linear {
                        linear_level_geom_layer(&desc, mip, lay)
                    } else {
                        tex_level_geom_layer(&desc, mip, lay)
                    };
                    let Some(geom) = geom else {
                        continue;
                    };
                    let pitch = if is_linear { geom.laid_out_row_bytes.max(1) } else { geom.row_bytes.max(1) } as usize;
                    let Some(row_texels) = (if is_linear { linear_row_texels(&desc, &geom) } else { Some(0) }) else {
                        continue;
                    };
                    let level_slices = geom.slices.max(1) as usize;
                    let lin_bytes = geom
                        .linear_bytes
                        .max(pitch.saturating_mul(geom.rows.max(1) as usize).saturating_mul(level_slices));
                    if lin_bytes == 0 {
                        continue;
                    }
                    let Some(src_slice) = total_src.get(geom.base_offset..) else {
                        continue;
                    };
                    let geom_rel = OvkLevelGeom { base_offset: 0, ..geom };

                    if needs_bands(lin_bytes, share) && img_type != VK_IMAGE_TYPE_1D {
                        let block_h = u32::from(nvn_format_info(desc.format).block_h);
                        let Some(bands) = level_bands(&geom_rel, pitch, band_budget(share)) else {
                            continue;
                        };
                        let mut done = true;
                        for band in bands {
                            let n = band_len(&band, pitch).unwrap_or(0);
                            let Some(off) = (if n == 0 { None } else { pkg_alloc_upload_locked(slot, &mut cmd, n) })
                            else {
                                done = false;
                                break;
                            };
                            let dst_slice = core::slice::from_raw_parts_mut(up_base.add(off), n);
                            let ok = if is_linear {
                                match linear_band_range(&geom_rel, &band, pitch).and_then(|r| src_slice.get(r)) {
                                    Some(rows) => {
                                        dst_slice.copy_from_slice(rows);
                                        true
                                    }
                                    None => false,
                                }
                            } else {
                                deswizzle_band_tegra(&geom_rel, &band, src_slice, dst_slice, pitch)
                            };
                            if !ok {
                                done = false;
                                break;
                            }
                            let (first_row, rows) = band_texel_rows(&band, block_h, mip_h);
                            let bic = VkBufferImageCopy {
                                bufferOffset: off as u64,
                                bufferRowLength: row_texels,
                                bufferImageHeight: 0,
                                imageSubresource: VkImageSubresourceLayers {
                                    aspectMask: aspect,
                                    mipLevel: mip,
                                    baseArrayLayer: lay,
                                    layerCount: 1,
                                },
                                imageOffset: VkOffset3D { x: 0, y: first_row as i32, z: band.z as i32 },
                                imageExtent: VkExtent3D { width: mip_w, height: rows, depth: 1 },
                            };
                            crate::ovk_vk::upload_stats::STATS.copied(n as u64);
                            set_ovk_abort_ctx("vkCmdCopyBufferToImage(pkg_band)");
                            vkCmdCopyBufferToImage(
                                cmd,
                                up_buf,
                                tex.vk_img,
                                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                                1,
                                &bic,
                            );
                            clear_ovk_abort_ctx();
                        }
                        if done {
                            copied_any = true;
                        }
                        continue;
                    }

                    let Some(off) = pkg_alloc_upload_locked(slot, &mut cmd, lin_bytes) else {
                        continue;
                    };
                    let dst_slice = core::slice::from_raw_parts_mut(up_base.add(off), lin_bytes);
                    let ok = if is_linear {
                        let n = src_slice.len().min(lin_bytes);
                        dst_slice[..n].copy_from_slice(&src_slice[..n]);
                        if n < lin_bytes {
                            dst_slice[n..].fill(0);
                        }
                        true
                    } else {
                        deswizzle_level_tegra(&geom_rel, src_slice, dst_slice, pitch)
                    };
                    if !ok {
                        continue;
                    }
                    let bic = VkBufferImageCopy {
                        bufferOffset: off as u64,
                        bufferRowLength: row_texels,
                        bufferImageHeight: 0,
                        imageSubresource: VkImageSubresourceLayers {
                            aspectMask: aspect,
                            mipLevel: mip,
                            baseArrayLayer: lay,
                            layerCount: 1,
                        },
                        imageOffset: VkOffset3D { x: 0, y: 0, z: 0 },
                        imageExtent: VkExtent3D { width: mip_w, height: mip_h, depth: mip_d },
                    };
                    crate::ovk_vk::upload_stats::STATS.copied(lin_bytes as u64);
                    set_ovk_abort_ctx("vkCmdCopyBufferToImage(pkg_all)");
                    vkCmdCopyBufferToImage(cmd, up_buf, tex.vk_img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &bic);
                    clear_ovk_abort_ctx();
                    copied_any = true;
                }
            }

            cmd_barrier_image(
                cmd,
                tex.vk_img,
                tex.vk_aspect,
                mips,
                layers,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                dst_lay,
            );
            tex.set_current_layout(dst_lay);
            if copied_any {
                tex.set_content_dirty(false);
                crate::ovk_vk::cmd_capture::watch_write(t, "the upload of packaged data");
            }
        }
        submit_work_cmd_sync_locked(slot);
    }
    kanso_shims_tls_exit(guard);
    work_unlock();
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn upload_immediate_locked(
    t: *mut OunceTexture,
    mip: i32,
    layer: i32,
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    h: i32,
    d: i32,
    region: &kanso_nvn::swizzle::LevelRegion,
    data: *const u8,
    row_stride: isize,
    img_stride: isize,
) {
    if t.is_null() || data.is_null() || w <= 0 || h <= 0 {
        return;
    }
    // The region counts blocks for a compressed format: `w` x bytes-per-block over `h` rows read 16 times the
    // bytes of a 4x4-block format, past the end of the game's buffer.
    let pitch = if row_stride > 0 { row_stride as usize } else { region.bytes as usize };
    let slice_pitch = if img_stride > 0 { img_stride as usize } else { pitch.saturating_mul(region.rows as usize) };
    let (Some(src_len), Some(total_bytes)) = (region.linear_len(pitch, slice_pitch), region.packed_len()) else {
        return;
    };
    if total_bytes == 0 {
        return;
    }
    work_lock();
    let slot = work_acquire_slot_unlocked();
    let guard = kanso_shims_tls_enter();
    if ensure_texture_locked(t) {
        let tex = &mut *t;
        let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
        let layers = tex_layer_count(tex);
        let _source = UploadSourceGuard::texture(crate::ovk_vk::upload_stats::Reason::Immediate as u8, tex.key_obj);
        if let Some(off) = alloc_upload_locked(total_bytes, 16, null()) {
            let up = upload_ptr_base();
            if !up.is_null() {
                let src = core::slice::from_raw_parts(data, src_len);
                let dst = core::slice::from_raw_parts_mut(up.add(off), total_bytes);
                if kanso_nvn::swizzle::pack_region(region, src, pitch, slice_pitch, dst) {
                    crate::ovk_vk::upload_stats::STATS.copied(total_bytes as u64);
                }
                let cmd = begin_work_cmd_locked(slot);
                let prev = tex.current_layout();
                cmd_barrier_image(
                    cmd,
                    tex.vk_img,
                    tex.vk_aspect,
                    tex.levels.max(1) as u32,
                    layers,
                    prev,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                );
                let bic = VkBufferImageCopy {
                    bufferOffset: off as u64,
                    bufferRowLength: 0,
                    bufferImageHeight: 0,
                    imageSubresource: VkImageSubresourceLayers {
                        aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                        mipLevel: mip.max(0) as u32,
                        baseArrayLayer: layer.max(0) as u32,
                        layerCount: 1,
                    },
                    imageOffset: VkOffset3D {
                        x,
                        y: if img_type == VK_IMAGE_TYPE_1D { 0 } else { y },
                        z: if img_type == VK_IMAGE_TYPE_3D { z } else { 0 },
                    },
                    imageExtent: VkExtent3D {
                        width: w as u32,
                        height: if img_type == VK_IMAGE_TYPE_1D { 1 } else { h as u32 },
                        depth: if img_type == VK_IMAGE_TYPE_3D { d.max(1) as u32 } else { 1 },
                    },
                };
                set_ovk_abort_ctx("vkCmdCopyBufferToImage(pkg_sub)");
                vkCmdCopyBufferToImage(
                    cmd,
                    upload_buf_handle(),
                    tex.vk_img,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                    1,
                    &bic,
                );
                clear_ovk_abort_ctx();
                let dst_lay =
                    if tex.vk_storage_ok { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
                cmd_barrier_image(
                    cmd,
                    tex.vk_img,
                    tex.vk_aspect,
                    tex.levels.max(1) as u32,
                    layers,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                    dst_lay,
                );
                tex.set_current_layout(dst_lay);
                tex.set_content_dirty(false);
                crate::ovk_vk::cmd_capture::watch_write(t, "WriteTexels");
                submit_work_cmd_sync_locked(slot);
            }
        }
    }
    kanso_shims_tls_exit(guard);
    work_unlock();
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn readback_immediate_locked(
    t: *mut OunceTexture,
    mip: i32,
    layer: i32,
    x: i32,
    y: i32,
    z: i32,
    w: i32,
    h: i32,
    d: i32,
    out_data: *mut u8,
    row_stride: usize,
) {
    if t.is_null() || out_data.is_null() || w <= 0 || h <= 0 {
        return;
    }
    work_lock();
    work_drain_unlocked();
    let guard = kanso_shims_tls_enter();
    let tex = &mut *t;
    let (img_type, _) = nvn_target_to_vk_image_type(tex.target);
    let layers = tex_layer_count(tex);
    let bpp = tex.bpp.max(1) as usize;
    let row_bytes = (w as usize) * bpp;
    let total = row_bytes * (h as usize) * (d.max(1) as usize);
    if let Some((cap_ptr, cap_buf)) = ensure_cap_buffer_locked(total) {
        let cmd = begin_work_cmd_locked(0);
        let prev = tex.current_layout();
        cmd_barrier_image(
            cmd,
            tex.vk_img,
            tex.vk_aspect,
            tex.levels.max(1) as u32,
            layers,
            prev,
            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        );
        let bic = VkBufferImageCopy {
            bufferOffset: 0,
            bufferRowLength: 0,
            bufferImageHeight: 0,
            imageSubresource: VkImageSubresourceLayers {
                aspectMask: VK_IMAGE_ASPECT_COLOR_BIT,
                mipLevel: mip.max(0) as u32,
                baseArrayLayer: layer.max(0) as u32,
                layerCount: 1,
            },
            imageOffset: VkOffset3D {
                x,
                y: if img_type == VK_IMAGE_TYPE_1D { 0 } else { y },
                z: if img_type == VK_IMAGE_TYPE_3D { z } else { 0 },
            },
            imageExtent: VkExtent3D {
                width: w as u32,
                height: if img_type == VK_IMAGE_TYPE_1D { 1 } else { h as u32 },
                depth: if img_type == VK_IMAGE_TYPE_3D { d.max(1) as u32 } else { 1 },
            },
        };
        set_ovk_abort_ctx("vkCmdCopyImageToBuffer(readback)");
        vkCmdCopyImageToBuffer(cmd, tex.vk_img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, cap_buf, 1, &bic);
        clear_ovk_abort_ctx();
        let dst_lay = if prev == VK_IMAGE_LAYOUT_UNDEFINED { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL } else { prev };
        cmd_barrier_image(
            cmd,
            tex.vk_img,
            tex.vk_aspect,
            tex.levels.max(1) as u32,
            layers,
            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
            dst_lay,
        );
        tex.set_current_layout(dst_lay);
        submit_work_cmd_sync_locked(0);
        let pitch = if row_stride > 0 { row_stride } else { row_bytes };
        for row in 0..(h as usize * d.max(1) as usize) {
            core::ptr::copy_nonoverlapping(cap_ptr.add(row * row_bytes), out_data.add(row * pitch), row_bytes);
        }
    }
    kanso_shims_tls_exit(guard);
    work_unlock();
}

#[allow(clippy::too_many_arguments)]
type BlitFn =
    unsafe fn(VkCommandBuffer, VkImage, VkImageLayout, VkImage, VkImageLayout, u32, *const VkImageBlit, VkFilter);

/// One side of a copy: image, layout, aspect and mip level.
type CopySide = (VkImage, VkImageLayout, VkImageAspectFlags, u32);

/// The `vkCmdCopyImage` or `vkCmdBlitImage` of a planned copy between textures.
unsafe fn record_copy_or_blit(
    cmd: VkCommandBuffer,
    plan: &crate::ovk_vk::replay::CopyTexToTexPlan,
    (src_img, src_layout, src_aspect, src_mip): CopySide,
    (dst_img, dst_layout, dst_aspect, dst_mip): CopySide,
    copy_fn: unsafe fn(VkCommandBuffer, VkImage, VkImageLayout, VkImage, VkImageLayout, u32, *const VkImageCopy),
    blit_fn: BlitFn,
) {
    use crate::ovk_vk::replay::CopyTexToTexMode;
    let src_sub = VkImageSubresourceLayers {
        aspectMask: src_aspect,
        mipLevel: src_mip,
        baseArrayLayer: plan.src_base_layer,
        layerCount: plan.layer_count,
    };
    let dst_sub = VkImageSubresourceLayers {
        aspectMask: dst_aspect,
        mipLevel: dst_mip,
        baseArrayLayer: plan.dst_base_layer,
        layerCount: plan.layer_count,
    };
    let so = VkOffset3D { x: plan.src_offset[0], y: plan.src_offset[1], z: plan.src_offset[2] };
    let dof = VkOffset3D { x: plan.dst_offset[0], y: plan.dst_offset[1], z: plan.dst_offset[2] };
    match plan.mode {
        CopyTexToTexMode::Skip => {}
        CopyTexToTexMode::Copy => {
            let region = VkImageCopy {
                srcSubresource: src_sub,
                srcOffset: so,
                dstSubresource: dst_sub,
                dstOffset: dof,
                extent: VkExtent3D { width: plan.extent[0], height: plan.extent[1], depth: plan.extent[2] },
            };
            copy_fn(cmd, src_img, src_layout, dst_img, dst_layout, 1, &region);
        }
        CopyTexToTexMode::Blit { linear, mirror_x, mirror_y } => {
            let end = |o: VkOffset3D, e: [u32; 3]| VkOffset3D {
                x: o.x + e[0] as i32,
                y: o.y + e[1] as i32,
                z: o.z + e[2] as i32,
            };
            let mut src_offsets = [so, end(so, plan.extent)];
            if mirror_x {
                (src_offsets[0].x, src_offsets[1].x) = (src_offsets[1].x, src_offsets[0].x);
            }
            if mirror_y {
                (src_offsets[0].y, src_offsets[1].y) = (src_offsets[1].y, src_offsets[0].y);
            }
            let region = VkImageBlit {
                srcSubresource: src_sub,
                srcOffsets: src_offsets,
                dstSubresource: dst_sub,
                dstOffsets: [dof, end(dof, plan.dst_extent)],
            };
            let filter = if linear { VK_FILTER_LINEAR } else { VK_FILTER_NEAREST };
            blit_fn(cmd, src_img, src_layout, dst_img, dst_layout, 1, &region, filter);
        }
    }
}

unsafe fn copy_tex_to_tex_record_ops(
    cmd: VkCommandBuffer,
    src: *mut OunceTexture,
    dst: *mut OunceTexture,
    src_mip: u32,
    dst_mip: u32,
    plan: &crate::ovk_vk::replay::CopyTexToTexPlan,
    barrier_fn: unsafe fn(VkCommandBuffer, VkImage, VkImageAspectFlags, u32, u32, VkImageLayout, VkImageLayout),
    copy_fn: unsafe fn(VkCommandBuffer, VkImage, VkImageLayout, VkImage, VkImageLayout, u32, *const VkImageCopy),
    blit_fn: BlitFn,
) {
    if plan.mode == crate::ovk_vk::replay::CopyTexToTexMode::Skip {
        return;
    }
    if core::ptr::eq(src, dst) {
        let t = &mut *src;
        let layers = tex_layer_count(t);
        let prev = t.current_layout();
        let aspect = if t.is_depth { VK_IMAGE_ASPECT_DEPTH_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT };
        barrier_fn(cmd, t.vk_img, t.vk_aspect, t.levels.max(1) as u32, layers, prev, VK_IMAGE_LAYOUT_GENERAL);
        record_copy_or_blit(
            cmd,
            plan,
            (t.vk_img, VK_IMAGE_LAYOUT_GENERAL, aspect, src_mip),
            (t.vk_img, VK_IMAGE_LAYOUT_GENERAL, aspect, dst_mip),
            copy_fn,
            blit_fn,
        );
        let back = if t.vk_storage_ok {
            VK_IMAGE_LAYOUT_GENERAL
        } else if prev == VK_IMAGE_LAYOUT_UNDEFINED {
            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
        } else {
            prev
        };
        barrier_fn(cmd, t.vk_img, t.vk_aspect, t.levels.max(1) as u32, layers, VK_IMAGE_LAYOUT_GENERAL, back);
        t.set_current_layout(back);
        t.set_content_dirty(false);
        crate::ovk_vk::cmd_capture::watch_write(src, "the upload before a copy between textures");
        return;
    }

    let st = &mut *src;
    let dt = &mut *dst;
    let st_layers = tex_layer_count(st);
    let dt_layers = tex_layer_count(dt);
    let st_prev = st.current_layout();
    let dt_prev = dt.current_layout();
    barrier_fn(
        cmd,
        st.vk_img,
        st.vk_aspect,
        st.levels.max(1) as u32,
        st_layers,
        st_prev,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    );
    barrier_fn(
        cmd,
        dt.vk_img,
        dt.vk_aspect,
        dt.levels.max(1) as u32,
        dt_layers,
        dt_prev,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    );
    record_copy_or_blit(
        cmd,
        plan,
        (
            st.vk_img,
            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
            if st.is_depth { VK_IMAGE_ASPECT_DEPTH_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT },
            src_mip,
        ),
        (
            dt.vk_img,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            if dt.is_depth { VK_IMAGE_ASPECT_DEPTH_BIT } else { VK_IMAGE_ASPECT_COLOR_BIT },
            dst_mip,
        ),
        copy_fn,
        blit_fn,
    );
    let st_back = if st_prev == VK_IMAGE_LAYOUT_UNDEFINED { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL } else { st_prev };
    let dt_back = if dt.vk_storage_ok { VK_IMAGE_LAYOUT_GENERAL } else { VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL };
    barrier_fn(
        cmd,
        st.vk_img,
        st.vk_aspect,
        st.levels.max(1) as u32,
        st_layers,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        st_back,
    );
    barrier_fn(
        cmd,
        dt.vk_img,
        dt.vk_aspect,
        dt.levels.max(1) as u32,
        dt_layers,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        dt_back,
    );
    st.set_current_layout(st_back);
    dt.set_current_layout(dt_back);
    dt.set_content_dirty(false);
    crate::ovk_vk::cmd_capture::watch_write(dst, "CopyTextureToTexture");
}

pub(crate) unsafe fn cmd_copy_tex_to_tex_locked(
    sc: &mut OvkSubmitCtx,
    src: *mut OunceTexture,
    dst: *mut OunceTexture,
    src_mip: u32,
    dst_mip: u32,
    plan: &crate::ovk_vk::replay::CopyTexToTexPlan,
) {
    if src.is_null() || dst.is_null() {
        return;
    }
    if !ensure_texture_locked(src) || !ensure_texture_locked(dst) {
        return;
    }
    if (*src).is_content_dirty() {
        upload_from_pool_locked(sc, src);
    }
    unsafe fn live_copy(
        cmd: VkCommandBuffer,
        src_img: VkImage,
        src_layout: VkImageLayout,
        dst_img: VkImage,
        dst_layout: VkImageLayout,
        count: u32,
        regions: *const VkImageCopy,
    ) {
        set_ovk_abort_ctx("vkCmdCopyImage");
        vkCmdCopyImage(cmd, src_img, src_layout, dst_img, dst_layout, count, regions);
        clear_ovk_abort_ctx();
    }
    #[allow(clippy::too_many_arguments)]
    unsafe fn live_blit(
        cmd: VkCommandBuffer,
        src_img: VkImage,
        src_layout: VkImageLayout,
        dst_img: VkImage,
        dst_layout: VkImageLayout,
        count: u32,
        regions: *const VkImageBlit,
        filter: VkFilter,
    ) {
        set_ovk_abort_ctx("vkCmdBlitImage(copy)");
        vkCmdBlitImage(cmd, src_img, src_layout, dst_img, dst_layout, count, regions, filter);
        clear_ovk_abort_ctx();
    }
    copy_tex_to_tex_record_ops(sc.cmd, src, dst, src_mip, dst_mip, plan, cmd_barrier_image, live_copy, live_blit);
    let _ = (vec![0u8; 0], log_rust_locked);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvn_texture_targets_and_layer_counts_match_abi() {
        let mut t = OunceTexture { width: 64, height: 12, depth: 5, target: 0, ..OunceTexture::default() };
        assert_eq!(nvn_target_to_vk_image_type(0), (VK_IMAGE_TYPE_1D, false));
        assert_eq!(nvn_target_to_vk_view_type(0), VK_IMAGE_VIEW_TYPE_1D);
        assert_eq!(tex_layer_count(&t), 1);

        // 1 = 2D
        t.target = 1;
        assert_eq!(nvn_target_to_vk_image_type(1), (VK_IMAGE_TYPE_2D, false));
        assert_eq!(nvn_target_to_vk_view_type(1), VK_IMAGE_VIEW_TYPE_2D);
        assert_eq!(tex_layer_count(&t), 1);

        // 2 = 3D
        t.target = 2;
        assert_eq!(nvn_target_to_vk_image_type(2), (VK_IMAGE_TYPE_3D, false));
        assert_eq!(nvn_target_to_vk_view_type(2), VK_IMAGE_VIEW_TYPE_3D);
        assert_eq!(tex_layer_count(&t), 1);

        // 3 = 1D_ARRAY (layers stored in height)
        t.target = 3;
        assert_eq!(nvn_target_to_vk_image_type(3), (VK_IMAGE_TYPE_1D, true));
        assert_eq!(nvn_target_to_vk_view_type(3), VK_IMAGE_VIEW_TYPE_1D_ARRAY);
        assert_eq!(tex_layer_count(&t), 12);

        // 4 = 2D_ARRAY
        t.target = 4;
        assert_eq!(nvn_target_to_vk_image_type(4), (VK_IMAGE_TYPE_2D, true));
        assert_eq!(nvn_target_to_vk_view_type(4), VK_IMAGE_VIEW_TYPE_2D_ARRAY);
        assert_eq!(tex_layer_count(&t), 5);

        // 5 = 2D_MS
        t.target = 5;
        assert_eq!(nvn_target_to_vk_image_type(5), (VK_IMAGE_TYPE_2D, false));
        assert_eq!(nvn_target_to_vk_view_type(5), VK_IMAGE_VIEW_TYPE_2D);
        assert_eq!(tex_layer_count(&t), 1);

        // 6 = 2D_MS_ARRAY
        t.target = 6;
        assert_eq!(nvn_target_to_vk_image_type(6), (VK_IMAGE_TYPE_2D, true));
        assert_eq!(nvn_target_to_vk_view_type(6), VK_IMAGE_VIEW_TYPE_2D_ARRAY);
        assert_eq!(tex_layer_count(&t), 5);

        // 8 = CUBE
        t.target = 8;
        assert_eq!(nvn_target_to_vk_image_type(8), (VK_IMAGE_TYPE_2D, true));
        assert_eq!(nvn_target_to_vk_view_type(8), VK_IMAGE_VIEW_TYPE_CUBE);
        assert_eq!(tex_layer_count(&t), 6);

        // 9 = CUBE_ARRAY
        t.target = 9;
        assert_eq!(nvn_target_to_vk_image_type(9), (VK_IMAGE_TYPE_2D, true));
        assert_eq!(nvn_target_to_vk_view_type(9), VK_IMAGE_VIEW_TYPE_CUBE_ARRAY);
        assert_eq!(tex_layer_count(&t), 6);
        t.depth = 12;
        assert_eq!(tex_layer_count(&t), 12);
    }

    #[test]
    fn image_cube_compatible_matches_square_layered_2d_and_cubes() {
        assert!(image_cube_compatible(4, VK_IMAGE_TYPE_2D, 16, 16, 6));
        assert!(!image_cube_compatible(4, VK_IMAGE_TYPE_2D, 16, 32, 6));
        assert!(!image_cube_compatible(4, VK_IMAGE_TYPE_2D, 16, 16, 2));
        assert!(!image_cube_compatible(2, VK_IMAGE_TYPE_3D, 16, 16, 6));
        assert!(image_cube_compatible(8, VK_IMAGE_TYPE_2D, 16, 16, 6));
        assert!(image_cube_compatible(9, VK_IMAGE_TYPE_2D, 16, 16, 12));
    }

    #[test]
    fn unviewed_slot_storage_ok_requires_identity_swizzle() {
        let mut t = OunceTexture { vk_storage_ok: true, swizzle: [2, 3, 4, 5], ..OunceTexture::default() };
        assert!(unviewed_slot_storage_ok(&t));

        t.swizzle = [2, 3, 4, 2];
        assert!(!unviewed_slot_storage_ok(&t));

        t.swizzle = [2, 3, 4, 5];
        t.vk_storage_ok = false;
        assert!(!unviewed_slot_storage_ok(&t));
    }

    #[derive(Debug, PartialEq, Eq)]
    enum CopyTraceEvent {
        Barrier {
            old: VkImageLayout,
            new: VkImageLayout,
        },
        Copy {
            src_layout: VkImageLayout,
            dst_layout: VkImageLayout,
        },
        Blit {
            src_layout: VkImageLayout,
            dst_layout: VkImageLayout,
            src_mip: u32,
            dst_mip: u32,
            src: [i32; 4],
            dst: [i32; 4],
            linear: bool,
        },
    }

    std::thread_local! {
        static COPY_TRACE: core::cell::RefCell<alloc::vec::Vec<CopyTraceEvent>> =
            const { core::cell::RefCell::new(alloc::vec::Vec::new()) };
    }

    unsafe fn trace_barrier(
        _cmd: VkCommandBuffer,
        _img: VkImage,
        _aspect: VkImageAspectFlags,
        _levels: u32,
        _layers: u32,
        old: VkImageLayout,
        new: VkImageLayout,
    ) {
        if old != new {
            COPY_TRACE.with(|c| c.borrow_mut().push(CopyTraceEvent::Barrier { old, new }));
        }
    }

    unsafe fn trace_copy(
        _cmd: VkCommandBuffer,
        _src_img: VkImage,
        src_layout: VkImageLayout,
        _dst_img: VkImage,
        dst_layout: VkImageLayout,
        _count: u32,
        _regions: *const VkImageCopy,
    ) {
        COPY_TRACE.with(|c| c.borrow_mut().push(CopyTraceEvent::Copy { src_layout, dst_layout }));
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn trace_blit(
        _cmd: VkCommandBuffer,
        _src_img: VkImage,
        src_layout: VkImageLayout,
        _dst_img: VkImage,
        dst_layout: VkImageLayout,
        _count: u32,
        regions: *const VkImageBlit,
        filter: VkFilter,
    ) {
        let r = *regions;
        COPY_TRACE.with(|c| {
            c.borrow_mut().push(CopyTraceEvent::Blit {
                src_layout,
                dst_layout,
                src_mip: r.srcSubresource.mipLevel,
                dst_mip: r.dstSubresource.mipLevel,
                src: [r.srcOffsets[0].x, r.srcOffsets[0].y, r.srcOffsets[1].x, r.srcOffsets[1].y],
                dst: [r.dstOffsets[0].x, r.dstOffsets[0].y, r.dstOffsets[1].x, r.dstOffsets[1].y],
                linear: filter == VK_FILTER_LINEAR,
            })
        });
    }

    /// Pokémon Brilliant Diamond builds the mip chain of its field scene with NVN copies from mip i to mip i + 1,
    /// with the region of mip i as source and the region of mip i + 1 as destination: the 2D engine scales. A copy of
    /// the source size wrote 1280x720 texels into the 640x360 mip level, past the image, and the GPU stopped (runs
    /// 2026-12-09-bdsp26 to bdsp32). The copy must be a blit from the source region to the destination region.
    #[test]
    fn a_copy_into_a_smaller_mip_level_is_a_blit_inside_both_levels() {
        let mut tex = OunceTexture {
            width: 1280,
            height: 720,
            depth: 1,
            levels: 11,
            target: 1,
            vk_format: 37,
            vk_img: 0x4097,
            vk_aspect: VK_IMAGE_ASPECT_COLOR_BIT,
            vk_layout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            ..OunceTexture::default()
        };
        let reg = |w, h| kanso_vk::nvn_shadow::NvnCopyRegion { width: w, height: h, depth: 1, ..Default::default() };
        let plan = crate::ovk_vk::replay::plan_copy_tex_to_tex(&tex, &tex, &reg(1280, 720), &reg(640, 360), 0, 1, 1);
        assert_eq!(plan.extent, [1280, 720, 1]);
        assert_eq!(plan.dst_extent, [640, 360, 1]);
        COPY_TRACE.with(|c| c.borrow_mut().clear());
        unsafe {
            let ptr = &mut tex as *mut OunceTexture;
            copy_tex_to_tex_record_ops(
                core::ptr::null_mut(),
                ptr,
                ptr,
                0,
                1,
                &plan,
                trace_barrier,
                trace_copy,
                trace_blit,
            );
        }
        let events = COPY_TRACE.with(|c| core::mem::take(&mut *c.borrow_mut()));
        assert_eq!(
            events[1],
            CopyTraceEvent::Blit {
                src_layout: VK_IMAGE_LAYOUT_GENERAL,
                dst_layout: VK_IMAGE_LAYOUT_GENERAL,
                src_mip: 0,
                dst_mip: 1,
                src: [0, 0, 1280, 720],
                dst: [0, 0, 640, 360],
                linear: true,
            }
        );
        assert!(!events.iter().any(|e| matches!(e, CopyTraceEvent::Copy { .. })));
    }

    /// A region larger than its mip level is cut at the edge of the level, and a copy that cannot be a blit copies
    /// only what fits in both regions.
    #[test]
    fn copy_regions_stay_inside_their_mip_levels() {
        let t = OunceTexture { width: 64, height: 64, depth: 1, levels: 3, target: 1, ..OunceTexture::default() };
        let reg = |x, w, h| kanso_vk::nvn_shadow::NvnCopyRegion {
            xoffset: x,
            width: w,
            height: h,
            depth: 1,
            ..Default::default()
        };
        let p = crate::ovk_vk::replay::plan_copy_tex_to_tex(&t, &t, &reg(0, 64, 64), &reg(8, 64, 64), 0, 1, 0);
        assert_eq!(p.extent, [64, 64, 1]);
        assert_eq!(p.dst_extent, [24, 32, 1]);
        assert!(matches!(p.mode, crate::ovk_vk::replay::CopyTexToTexMode::Blit { linear: false, .. }));

        let depth = OunceTexture {
            is_depth: true,
            width: 64,
            height: 64,
            depth: 1,
            levels: 3,
            target: 1,
            ..OunceTexture::default()
        };
        let p = crate::ovk_vk::replay::plan_copy_tex_to_tex(&depth, &depth, &reg(0, 64, 64), &reg(0, 32, 32), 0, 1, 0);
        assert_eq!(p.mode, crate::ovk_vk::replay::CopyTexToTexMode::Copy);
        assert_eq!((p.extent, p.dst_extent), ([32, 32, 1], [32, 32, 1]));

        let p = crate::ovk_vk::replay::plan_copy_tex_to_tex(&t, &t, &reg(0, 64, 64), &reg(0, 64, 64), 0, 3, 0);
        assert_eq!(p.mode, crate::ovk_vk::replay::CopyTexToTexMode::Skip);
        let p = crate::ovk_vk::replay::plan_copy_tex_to_tex(&t, &t, &reg(70, 4, 4), &reg(0, 4, 4), 0, 0, 0);
        assert_eq!(p.mode, crate::ovk_vk::replay::CopyTexToTexMode::Skip);
    }

    #[test]
    fn cmd_copy_tex_to_tex_self_copy_uses_single_general_roundtrip_without_aliasing() {
        let mut tex = OunceTexture {
            width: 64,
            height: 64,
            depth: 1,
            levels: 4,
            target: 1,
            vk_img: 0x4097,
            vk_aspect: VK_IMAGE_ASPECT_COLOR_BIT,
            vk_layout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
            vk_storage_ok: false,
            content_dirty: false,
            ..OunceTexture::default()
        };
        let plan = crate::ovk_vk::replay::CopyTexToTexPlan {
            src_base_layer: 0,
            dst_base_layer: 0,
            layer_count: 1,
            src_offset: [0, 0, 0],
            dst_offset: [0, 0, 0],
            extent: [32, 32, 1],
            dst_extent: [32, 32, 1],
            mode: crate::ovk_vk::replay::CopyTexToTexMode::Copy,
        };
        let mut sc = OvkSubmitCtx::default();
        sc.cmd = 0x1000usize as VkCommandBuffer;

        // 1. Direct production call with src == dst (proves zero aliasing UB and coherent layout).
        unsafe {
            let ptr = &mut tex as *mut OunceTexture;
            cmd_copy_tex_to_tex_locked(&mut sc, ptr, ptr, 0, 1, &plan);
        }
        assert_eq!(tex.vk_layout, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
        assert!(!tex.content_dirty);

        // 2. Exact barrier & VkCmdCopyImage layout sequence trace for src == dst.
        COPY_TRACE.with(|c| c.borrow_mut().clear());
        unsafe {
            let ptr = &mut tex as *mut OunceTexture;
            copy_tex_to_tex_record_ops(sc.cmd, ptr, ptr, 0, 1, &plan, trace_barrier, trace_copy, trace_blit);
        }
        let events = COPY_TRACE.with(|c| core::mem::take(&mut *c.borrow_mut()));
        assert_eq!(
            events,
            vec![
                CopyTraceEvent::Barrier { old: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, new: VK_IMAGE_LAYOUT_GENERAL },
                CopyTraceEvent::Copy { src_layout: VK_IMAGE_LAYOUT_GENERAL, dst_layout: VK_IMAGE_LAYOUT_GENERAL },
                CopyTraceEvent::Barrier { old: VK_IMAGE_LAYOUT_GENERAL, new: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL },
            ]
        );

        // 3. Self-copy when vk_storage_ok = true from UNDEFINED stays in GENERAL cleanly.
        tex.vk_storage_ok = true;
        tex.vk_layout = VK_IMAGE_LAYOUT_UNDEFINED;
        unsafe {
            let ptr = &mut tex as *mut OunceTexture;
            copy_tex_to_tex_record_ops(sc.cmd, ptr, ptr, 0, 1, &plan, trace_barrier, trace_copy, trace_blit);
        }
        let events2 = COPY_TRACE.with(|c| core::mem::take(&mut *c.borrow_mut()));
        assert_eq!(
            events2,
            vec![
                CopyTraceEvent::Barrier { old: VK_IMAGE_LAYOUT_UNDEFINED, new: VK_IMAGE_LAYOUT_GENERAL },
                CopyTraceEvent::Copy { src_layout: VK_IMAGE_LAYOUT_GENERAL, dst_layout: VK_IMAGE_LAYOUT_GENERAL },
            ]
        );
        assert_eq!(tex.vk_layout, VK_IMAGE_LAYOUT_GENERAL);
    }

    #[test]
    fn vk_tex_dims_folds_buffer_and_clamps_bounds() {
        let buf =
            OunceTexture { target: 10, width: 300_000, height: 1, depth: 1, levels: 4, ..OunceTexture::default() };
        assert_eq!(vk_tex_dims(&buf), (16_384, 19, 1, 1, 1));

        let small_buf = OunceTexture { target: 10, width: 1024, levels: 3, ..OunceTexture::default() };
        assert_eq!(vk_tex_dims(&small_buf), (1024, 1, 1, 1, 1));

        let huge_3d =
            OunceTexture { target: 2, width: 4096, height: 4096, depth: 4096, levels: 20, ..OunceTexture::default() };
        assert_eq!(vk_tex_dims(&huge_3d), (2048, 2048, 2048, 1, 12));

        let huge_2d =
            OunceTexture { target: 4, width: 32768, height: 128, depth: 8, levels: 20, ..OunceTexture::default() };
        assert_eq!(vk_tex_dims(&huge_2d), (16_384, 128, 1, 8, 15));
    }

    #[test]
    fn deswizzle_sliced_mip1_uses_zeroed_base_offset() {
        let t = OunceTexture {
            target: 1,
            width: 64,
            height: 64,
            depth: 1,
            levels: 4,
            format: 0x25,
            ..OunceTexture::default()
        };
        let geom1 = tex_level_geom_layer(&t.to_desc(), 1, 0).expect("mip1");
        assert!(geom1.base_offset > 0);
        let swz_len = level_swizzled_bytes(&geom1);
        assert!(swz_len > 0);
        let swz = vec![0x5Au8; swz_len];
        let mut lin = vec![0u8; geom1.linear_bytes];
        let pitch = geom1.row_bytes as usize;
        let geom_rel = OvkLevelGeom { base_offset: 0, ..geom1 };
        assert!(deswizzle_level_tegra(&geom_rel, &swz, &mut lin, pitch));
        assert!(lin.iter().all(|&b| b == 0x5A));
        // Unzeroed geom fails or mis-indexes when sliced at base_offset.
        assert!(!deswizzle_level_tegra(&geom1, &swz, &mut lin, pitch));
    }

    #[test]
    fn packaged_layout_all_mips_and_layers_deswizzle_cleanly() {
        use kanso_nvn::swizzle::swizzle_level_tegra;

        let cases = [
            // 2D multi-mip BC7 (e.g. SSBU character diffuse)
            OunceTexture {
                target: 1,
                width: 1024,
                height: 1024,
                depth: 1,
                levels: 11,
                format: 0x4e,
                ..OunceTexture::default()
            },
            // Small BC7 where level_swizzled_bytes > linear_bytes at mip 0 and tails
            OunceTexture {
                target: 1,
                width: 16,
                height: 16,
                depth: 1,
                levels: 5,
                format: 0x4e,
                ..OunceTexture::default()
            },
            // BC6H cubemap across 6 faces and 7 mips
            OunceTexture {
                target: 8,
                width: 64,
                height: 64,
                depth: 1,
                levels: 7,
                format: 0x50,
                ..OunceTexture::default()
            },
            // 3D RGBA8 LUT
            OunceTexture {
                target: 2,
                width: 16,
                height: 16,
                depth: 16,
                levels: 1,
                format: 0x25,
                ..OunceTexture::default()
            },
        ];

        for tex in cases {
            let desc = tex.to_desc();
            let total_len = tex_calc_layout(&desc).size;
            assert!(total_len > 0);
            let (_, _, _, layers, mips) = vk_tex_dims(&tex);
            let mut pkg_buf = vec![0u8; total_len];

            for mip in 0..mips {
                for lay in 0..layers {
                    let geom = tex_level_geom_layer(&desc, mip, lay).expect("level geom");
                    let swz_len = level_swizzled_bytes(&geom);
                    assert!(
                        geom.base_offset + swz_len <= total_len,
                        "level out of packaged buffer: target={} mip={mip} lay={lay}",
                        tex.target
                    );
                    let pitch = geom.row_bytes as usize;
                    let level_slices = geom.slices.max(1) as usize;
                    let lin_bytes = geom
                        .linear_bytes
                        .max(pitch.saturating_mul(geom.rows.max(1) as usize).saturating_mul(level_slices));
                    let expected: alloc::vec::Vec<u8> =
                        (0..lin_bytes).map(|i| ((i as u32).wrapping_add(mip * 37 + lay * 13) & 0xff) as u8).collect();
                    let geom_rel = OvkLevelGeom { base_offset: 0, ..geom };
                    assert!(swizzle_level_tegra(&geom_rel, &expected, pitch, &mut pkg_buf[geom.base_offset..]));

                    let mut out = vec![0u8; lin_bytes];
                    assert!(deswizzle_level_tegra(&geom_rel, &pkg_buf[geom.base_offset..], &mut out, pitch));
                    assert_eq!(out, expected);
                }
            }
        }
    }

    #[test]
    fn texel_buffer_view_enforces_alignment_and_writable_guards() {
        use crate::ovk_types::OuncePool;
        unsafe {
            let mut pool = OuncePool {
                in_use: true,
                gpu_base: 0x1_8000_0000,
                size: 4096,
                vk_buf: 0x1234,
                vk_sz: 4096,
                ..OuncePool::default()
            };
            let mut tex = OunceTexture {
                in_use: true,
                target: 10,
                width: 4,
                height: 1,
                depth: 1,
                vk_format: 109,
                bpp: 16,
                pool: &mut pool,
                pool_offset: 0x30,
                ..OunceTexture::default()
            };
            assert!(crate::ovk_vk::init::min_texel_buf_align() >= 16);
            // Without submit context, unaligned offset fails if min_texel_buf_align() > 16 or vkCreateBufferView fails on host stub.
            let res_no_sc = texel_buffer_view_locked(&mut tex);
            assert!(res_no_sc.is_err());

            // Unaligned writable storage texel buffer is rejected cleanly if alignment > 16; aligned or stub fails at device/create.
            let mut sc = OvkSubmitCtx::default();
            let res_with_sc = texel_buffer_view_for_submit_locked(&mut sc, &mut tex, true);
            assert!(res_with_sc.is_err());

            assert!(retire_temp_buf_view(VK_NULL_HANDLE));
            assert!(retire_temp_buf_view(0x9999));
            RETIRED_BUF_VIEWS.lock().all_done();
        }
    }

    #[test]
    fn shared_vk_image_syncs_layout_and_dirty_and_keeps_backing_until_last_alias() {
        use crate::ovk_types::SharedVkImage;
        use crate::vk_ffi::{VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL};

        let shared = Arc::new(SharedVkImage {
            img: 0xDEAD_BEEF,
            mem: 0xCAFE_BABE,
            slab_idx: 2,
            slab_off: 0x4000,
            slab_size: 0x10_0000,
            layout: AtomicU32::new(VK_IMAGE_LAYOUT_UNDEFINED),
            content_dirty: AtomicBool::new(true),
        });
        let mut depth_tex = OunceTexture {
            in_use: true,
            vk_created: true,
            vk_img: shared.img,
            vk_mem: shared.mem,
            vk_slab_idx: shared.slab_idx,
            vk_slab_off: shared.slab_off,
            vk_slab_size: shared.slab_size,
            shared_img: Some(Arc::clone(&shared)),
            ..OunceTexture::default()
        };
        let mut stencil_tex = OunceTexture {
            in_use: true,
            vk_created: true,
            vk_img: shared.img,
            vk_mem: shared.mem,
            vk_slab_idx: shared.slab_idx,
            vk_slab_off: shared.slab_off,
            vk_slab_size: shared.slab_size,
            depth_stencil_mode: 1,
            shared_img: Some(shared),
            ..OunceTexture::default()
        };

        depth_tex.set_current_layout(VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL);
        depth_tex.set_content_dirty(false);
        assert_eq!(stencil_tex.current_layout(), VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL);
        assert!(!stencil_tex.is_content_dirty());

        stencil_tex.set_current_layout(VK_IMAGE_LAYOUT_GENERAL);
        assert_eq!(depth_tex.current_layout(), VK_IMAGE_LAYOUT_GENERAL);

        let first_owns = depth_tex.shared_img.take().is_none_or(|arc| Arc::try_unwrap(arc).is_ok());
        assert!(!first_owns);
        let second_owns = stencil_tex.shared_img.take().is_none_or(|arc| Arc::try_unwrap(arc).is_ok());
        assert!(second_owns);
    }

    #[test]
    fn plan_compressed_rt_proxy_handles_bc3_bc1_fallback_and_uncompressed() {
        // BC3_UNORM (0x44, 16 B/4x4 block) overridden with RGBA32UI (0x2f) at 128x128 across mips.
        assert_eq!(
            plan_compressed_rt_proxy(0x44, 0x2f, 128, 128, 0),
            Some(CompressedRtProxyPlan {
                proxy_vk_fmt: kanso_nvn::format::VK_FORMAT_R32G32B32A32_UINT,
                blk_w: 32,
                blk_h: 32,
            })
        );
        assert_eq!(
            plan_compressed_rt_proxy(0x44, 0x2f, 128, 128, 1),
            Some(CompressedRtProxyPlan {
                proxy_vk_fmt: kanso_nvn::format::VK_FORMAT_R32G32B32A32_UINT,
                blk_w: 16,
                blk_h: 16,
            })
        );
        for mip in [5u32, 6, 7] {
            assert_eq!(
                plan_compressed_rt_proxy(0x44, 0x2f, 128, 128, mip),
                Some(CompressedRtProxyPlan {
                    proxy_vk_fmt: kanso_nvn::format::VK_FORMAT_R32G32B32A32_UINT,
                    blk_w: 1,
                    blk_h: 1,
                })
            );
        }
        // BC1 (0x42, 8 B/4x4 block) with RG32UI (0x17) -> R32G32_UINT.
        assert_eq!(
            plan_compressed_rt_proxy(0x42, 0x17, 64, 32, 0),
            Some(CompressedRtProxyPlan { proxy_vk_fmt: kanso_nvn::format::VK_FORMAT_R32G32_UINT, blk_w: 16, blk_h: 8 })
        );
        // Mismatched byte-size view format (RGBA8 = 4 B vs BC3 = 16 B) falls back to R32G32B32A32_UINT.
        assert_eq!(
            plan_compressed_rt_proxy(0x44, 0x25, 128, 128, 0),
            Some(CompressedRtProxyPlan {
                proxy_vk_fmt: kanso_nvn::format::VK_FORMAT_R32G32B32A32_UINT,
                blk_w: 32,
                blk_h: 32,
            })
        );
        // Uncompressed RGBA8 (0x25) returns None.
        assert_eq!(plan_compressed_rt_proxy(0x25, 0x25, 128, 128, 0), None);
    }

    #[test]
    fn resolve_uncompressed_rt_vk_format_handles_srgb_and_rejects_mismatched_bpp() {
        assert_eq!(resolve_uncompressed_rt_vk_format(0x25, 37, 0x38), 43);
        assert_eq!(resolve_uncompressed_rt_vk_format(0x38, 43, 0x25), 37);
        assert_eq!(resolve_uncompressed_rt_vk_format(0x25, 37, 0), 37);
        assert_eq!(resolve_uncompressed_rt_vk_format(0x25, 37, 0x2f), 37);
        assert_eq!(resolve_uncompressed_rt_vk_format(0x44, 137, 0x2f), 137);
    }

    #[test]
    fn find_cached_slot_view_matches_exact_view_shadow() {
        let v1 = NvnTexViewShadow {
            flags: kanso_vk::nvn_shadow::OVK_VIEW_HAS_FORMAT,
            format: 0x38,
            ..NvnTexViewShadow::default()
        };
        let v2 = NvnTexViewShadow {
            flags: kanso_vk::nvn_shadow::OVK_VIEW_HAS_FORMAT,
            format: 0x25,
            ..NvnTexViewShadow::default()
        };
        let v3 = NvnTexViewShadow {
            flags: kanso_vk::nvn_shadow::OVK_VIEW_HAS_LEVELS,
            min_level: 1,
            num_levels: 1,
            ..NvnTexViewShadow::default()
        };
        let cache = [(v1, 0x1111, false), (v2, VK_NULL_HANDLE, true), (v3, 0x2222, true)];
        assert_eq!(find_cached_slot_view(&cache, &v1), Some((0x1111, false)));
        assert_eq!(find_cached_slot_view(&cache, &v2), None);
        assert_eq!(find_cached_slot_view(&cache, &v3), Some((0x2222, true)));
        assert_eq!(find_cached_slot_view(&cache, &NvnTexViewShadow::default()), None);
    }
}
