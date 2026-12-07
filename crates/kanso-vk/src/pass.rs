//! Vulkan passthrough domain helpers (`ovk_vk_pass*.c`, `ovk_vk_core.c`, `ovk_vk_init.c`).

use alloc::vec::Vec;

use crate::cmd_ir::{OVK_MAX_IMG_BINDS, OVK_MAX_SEP_TEX, OVK_MAX_TEX_BINDS};
use crate::nvn_shadow::{
    NvnTexViewShadow, OVK_VIEW_HAS_DS_MODE, OVK_VIEW_HAS_LAYERS, OVK_VIEW_HAS_LEVELS,
    OVK_VIEW_HAS_SWIZZLE, OVK_VIEW_HAS_TARGET,
};

pub const FEATURE_COUNT: usize = 55;
pub const FEATURE_GEOMETRY_SHADER: usize = 4;

pub const VK_FORMAT_R8G8B8A8_UNORM: u32 = 37;
pub const VK_FORMAT_B8G8R8A8_UNORM: u32 = 44;
pub const VK_COLOR_SPACE_SRGB_NONLINEAR_KHR: u32 = 0;

pub const VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR: u32 = 0x0000_0001;
pub const VK_SURFACE_TRANSFORM_INHERIT_BIT_KHR: u32 = 0x0000_0100;
pub const VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR: u32 = 0x0000_0001;

pub const VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT: u32 = 0x01;
pub const VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT: u32 = 0x02;
pub const VK_MEMORY_PROPERTY_HOST_COHERENT_BIT: u32 = 0x04;
pub const VK_MEMORY_PROPERTY_HOST_CACHED_BIT: u32 = 0x08;

// VkImageLayout
pub const VK_IMAGE_LAYOUT_UNDEFINED: u32 = 0;
pub const VK_IMAGE_LAYOUT_GENERAL: u32 = 1;
pub const VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL: u32 = 2;
pub const VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL: u32 = 3;
pub const VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL: u32 = 5;
pub const VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL: u32 = 6;
pub const VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL: u32 = 7;
pub const VK_IMAGE_LAYOUT_PRESENT_SRC_KHR: u32 = 1_000_001_002;

// VkPipelineStageFlagBits & VkAccessFlagBits
pub const VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT: u32 = 0x0000_0001;
pub const VK_PIPELINE_STAGE_VERTEX_SHADER_BIT: u32 = 0x0000_0008;
pub const VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT: u32 = 0x0000_0080;
pub const VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT: u32 = 0x0000_0100;
pub const VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT: u32 = 0x0000_0200;
pub const VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT: u32 = 0x0000_0400;
pub const VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT: u32 = 0x0000_0800;
pub const VK_PIPELINE_STAGE_TRANSFER_BIT: u32 = 0x0000_1000;
pub const VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT: u32 = 0x0000_2000;
pub const VK_PIPELINE_STAGE_ALL_COMMANDS_BIT: u32 = 0x0001_0000;

pub const VK_ACCESS_SHADER_READ_BIT: u32 = 0x0000_0020;
pub const VK_ACCESS_SHADER_WRITE_BIT: u32 = 0x0000_0040;
pub const VK_ACCESS_COLOR_ATTACHMENT_READ_BIT: u32 = 0x0000_0080;
pub const VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT: u32 = 0x0000_0100;
pub const VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT: u32 = 0x0000_0200;
pub const VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT: u32 = 0x0000_0400;
pub const VK_ACCESS_TRANSFER_READ_BIT: u32 = 0x0000_0800;
pub const VK_ACCESS_TRANSFER_WRITE_BIT: u32 = 0x0000_1000;
pub const VK_ACCESS_MEMORY_READ_BIT: u32 = 0x0000_8000;
pub const VK_ACCESS_MEMORY_WRITE_BIT: u32 = 0x0001_0000;

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SurfaceFormat {
    pub format: u32,
    pub color_space: u32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Extent2D {
    pub width: u32,
    pub height: u32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SurfaceCaps {
    pub min_image_count: u32,
    pub max_image_count: u32,
    pub current_extent: Extent2D,
    pub min_image_extent: Extent2D,
    pub max_image_extent: Extent2D,
    pub supported_transforms: u32,
    pub current_transform: u32,
    pub supported_composite_alpha: u32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SwapchainClampInput {
    pub req_extent: Extent2D,
    pub req_min_images: u32,
    pub req_composite_alpha: u32,
    pub req_pre_transform: u32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SwapchainClampOutput {
    pub extent: Extent2D,
    pub min_images: u32,
    pub composite_alpha: u32,
    pub pre_transform: u32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryTypeInfo {
    pub property_flags: u32,
    pub heap_index: u32,
}

/// Device feature policy for NVN->Vulkan device creation (`ovk_vk_init.c:493-501`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DeviceFeaturePolicy {
    pub shader_draw_parameters: bool,
    pub depth_clip_control: bool,
    pub float16: bool,
    pub coop_matrix: bool,
    pub features: [u32; FEATURE_COUNT],
}

impl Default for DeviceFeaturePolicy {
    fn default() -> Self {
        Self {
            shader_draw_parameters: true,
            depth_clip_control: false,
            float16: false,
            coop_matrix: false,
            features: [0; FEATURE_COUNT],
        }
    }
}

pub fn pick_swap_format(formats: &[SurfaceFormat], req: u32) -> u32 {
    if formats.is_empty() {
        return req;
    }
    if formats.iter().any(|f| f.format == req) {
        req
    } else {
        formats[0].format
    }
}

pub fn augment_surface_formats(real: &[SurfaceFormat]) -> Vec<SurfaceFormat> {
    let mut out = Vec::with_capacity(18);
    let mut has_rgba = false;
    let mut has_bgra = false;
    for f in real.iter().take(16) {
        out.push(*f);
        if f.format == VK_FORMAT_R8G8B8A8_UNORM {
            has_rgba = true;
        }
        if f.format == VK_FORMAT_B8G8R8A8_UNORM {
            has_bgra = true;
        }
    }
    if !has_rgba && out.len() < 18 {
        out.push(SurfaceFormat {
            format: VK_FORMAT_R8G8B8A8_UNORM,
            color_space: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
        });
    }
    if !has_bgra && out.len() < 18 {
        out.push(SurfaceFormat {
            format: VK_FORMAT_B8G8R8A8_UNORM,
            color_space: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
        });
    }
    out
}

pub fn filter_extensions<'a>(requested: &[&'a str], supported: &[&str], cap: usize) -> Vec<&'a str> {
    let mut kept = Vec::new();
    for &nm in requested {
        if kept.len() >= cap {
            break;
        }
        if supported.contains(&nm) {
            kept.push(nm);
        }
    }
    kept
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MaskedFeatures {
    pub masked: [u32; FEATURE_COUNT],
    pub req_mask: u64,
    pub drop_mask: u64,
}

/// Masks 55-bool `VkPhysicalDeviceFeatures` (including `geometryShader` at index 4).
pub fn mask_physical_device_features(
    requested: &[u32; FEATURE_COUNT],
    supported: &[u32; FEATURE_COUNT],
) -> MaskedFeatures {
    let mut masked = [0u32; FEATURE_COUNT];
    let mut req_mask = 0u64;
    let mut drop_mask = 0u64;
    for i in 0..FEATURE_COUNT {
        if requested[i] != 0 {
            req_mask |= 1u64 << i;
            if supported[i] == 0 {
                drop_mask |= 1u64 << i;
            }
        }
        masked[i] = u32::from(requested[i] != 0 && supported[i] != 0);
    }
    MaskedFeatures {
        masked,
        req_mask,
        drop_mask,
    }
}

pub fn patch_reported_surface_caps(caps: &mut SurfaceCaps) {
    if caps.max_image_count == 0 || caps.max_image_count < 8 {
        caps.max_image_count = 8;
    }
    if caps.min_image_count > 2 {
        caps.min_image_count = 2;
    }
    caps.supported_transforms |=
        VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR | VK_SURFACE_TRANSFORM_INHERIT_BIT_KHR;
    caps.supported_composite_alpha |= VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR;
}

pub use crate::pass_surface::report_switch1_surface_extent;

pub fn clamp_swapchain_create(
    caps: &SurfaceCaps,
    input: &SwapchainClampInput,
) -> SwapchainClampOutput {
    let mut ext = if caps.current_extent.width != u32::MAX && caps.current_extent.width > 0 {
        caps.current_extent
    } else {
        input.req_extent
    };
    ext.width = ext.width.max(caps.min_image_extent.width);
    ext.height = ext.height.max(caps.min_image_extent.height);
    if caps.max_image_extent.width > 0 {
        ext.width = ext.width.min(caps.max_image_extent.width);
    }
    if caps.max_image_extent.height > 0 {
        ext.height = ext.height.min(caps.max_image_extent.height);
    }

    let mut min_imgs = input.req_min_images.max(3).max(caps.min_image_count);
    if caps.max_image_count > 0 {
        min_imgs = min_imgs.min(caps.max_image_count);
    }

    let composite_alpha = if (input.req_composite_alpha & caps.supported_composite_alpha) != 0 {
        input.req_composite_alpha
    } else {
        VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR
    };

    let pre_transform = if (input.req_pre_transform & caps.supported_transforms) != 0 {
        input.req_pre_transform
    } else if caps.current_transform != 0 {
        caps.current_transform
    } else {
        VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR
    };

    SwapchainClampOutput {
        extent: ext,
        min_images: min_imgs,
        composite_alpha,
        pre_transform,
    }
}

pub fn find_mem_type(mem_types: &[MemoryTypeInfo], type_bits: u32, props: u32) -> u32 {
    for (i, mt) in mem_types.iter().take(32).enumerate() {
        if (type_bits & (1u32 << i)) != 0 && (mt.property_flags & props) == props {
            return i as u32;
        }
    }
    for i in 0..mem_types.len().min(32) {
        if (type_bits & (1u32 << i)) != 0 {
            return i as u32;
        }
    }
    0
}

pub fn pick_nonchunked_type(mem_types: &[MemoryTypeInfo], req_type: u32) -> u32 {
    let Some(req) = mem_types.get(req_type as usize) else {
        return req_type;
    };
    if (req.property_flags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT) != 0 {
        return req_type;
    }
    let req_heap = req.heap_index;
    let wc = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT
        | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT
        | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    for (i, mt) in mem_types.iter().enumerate() {
        if mt.heap_index == req_heap
            && (mt.property_flags & wc) == wc
            && (mt.property_flags & VK_MEMORY_PROPERTY_HOST_CACHED_BIT) == 0
        {
            return i as u32;
        }
    }
    let vis = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT;
    for (i, mt) in mem_types.iter().enumerate() {
        if mt.heap_index == req_heap && (mt.property_flags & vis) == vis {
            return i as u32;
        }
    }
    req_type
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ImageBarrierMasks {
    pub src_stage: u32,
    pub src_access: u32,
    pub dst_stage: u32,
    pub dst_access: u32,
}

pub const fn image_barrier_masks(old_layout: u32, new_layout: u32) -> ImageBarrierMasks {
    let (src_access, src_stage) = match old_layout {
        VK_IMAGE_LAYOUT_UNDEFINED | VK_IMAGE_LAYOUT_PRESENT_SRC_KHR => {
            (0, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT)
        }
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL => {
            (VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT)
        }
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL => {
            (VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT)
        }
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL => (
            VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        ),
        VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL => (
            VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
            VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
        ),
        VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL => (
            VK_ACCESS_SHADER_READ_BIT,
            VK_PIPELINE_STAGE_VERTEX_SHADER_BIT
                | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT
                | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        ),
        VK_IMAGE_LAYOUT_GENERAL => (
            VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
            VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
        ),
        _ => (
            VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
        ),
    };
    let (dst_access, dst_stage) = match new_layout {
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL => {
            (VK_ACCESS_TRANSFER_WRITE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT)
        }
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL => {
            (VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT)
        }
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL => (
            VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        ),
        VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL => (
            VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT
                | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
            VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT
                | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT,
        ),
        VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL => (
            VK_ACCESS_SHADER_READ_BIT,
            VK_PIPELINE_STAGE_VERTEX_SHADER_BIT
                | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT
                | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        ),
        VK_IMAGE_LAYOUT_GENERAL => (
            VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
            VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
        ),
        VK_IMAGE_LAYOUT_PRESENT_SRC_KHR => (0, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT),
        _ => (
            VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
        ),
    };
    ImageBarrierMasks {
        src_stage,
        src_access,
        dst_stage,
        dst_access,
    }
}

/// Resolves storage-image handle lookup order (`img -> sep_tex -> combined_tex`) (`ovk_vk_draw.c:293-295`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StorageImageHandle {
    Image(u64),
    SeparateTex(u64),
    CombinedTex(u64),
}

pub fn resolve_storage_image_handle(
    slot: i32,
    img_bound: &[bool; OVK_MAX_IMG_BINDS],
    img_handle: &[u64; OVK_MAX_IMG_BINDS],
    sep_tex_bound: &[bool; OVK_MAX_SEP_TEX],
    sep_tex_handle: &[u64; OVK_MAX_SEP_TEX],
    tex_bound: &[bool; OVK_MAX_TEX_BINDS],
    tex_handle: &[u64; OVK_MAX_TEX_BINDS],
) -> Option<StorageImageHandle> {
    if slot < 0 {
        return None;
    }
    let s = slot as usize;
    if s < OVK_MAX_IMG_BINDS && img_bound[s] {
        return Some(StorageImageHandle::Image(img_handle[s]));
    }
    if s < OVK_MAX_SEP_TEX && sep_tex_bound[s] {
        return Some(StorageImageHandle::SeparateTex(sep_tex_handle[s]));
    }
    if s < OVK_MAX_TEX_BINDS && tex_bound[s] {
        return Some(StorageImageHandle::CombinedTex(tex_handle[s]));
    }
    None
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct GfxPipeDiag {
    pub topo_mask: u32,
    pub geom_pipes: u32,
    pub unaligned_strides: u32,
    pub va_lo: u64,
    pub va_hi: u64,
}

pub fn record_gfx_pipe_diag(
    diag: &mut GfxPipeDiag,
    topology: u32,
    has_geometry_stage: bool,
    strides: &[u32],
    attr_formats: &[u32],
) {
    if topology < 32 {
        diag.topo_mask |= 1u32 << topology;
    }
    if has_geometry_stage {
        diag.geom_pipes = diag.geom_pipes.saturating_add(1);
    }
    for &st in strides {
        if (st & 3) != 0 {
            diag.unaligned_strides = diag.unaligned_strides.saturating_add(1);
        }
    }
    for &f in attr_formats {
        if f < 64 {
            diag.va_lo |= 1u64 << f;
        } else if f < 128 {
            diag.va_hi |= 1u64 << (f - 64);
        }
    }
}

#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VkImageViewType {
    D1 = 0,
    D2 = 1,
    D3 = 2,
    Cube = 3,
    D1Array = 4,
    D2Array = 5,
    CubeArray = 6,
}

/// Maps NVN texture target to `VkImageViewType` (`ovk_vk_tex.c:78-88`).
pub const fn nvn_target_to_vk_view_type(target: u8) -> VkImageViewType {
    match target {
        0 => VkImageViewType::D1,
        2 => VkImageViewType::D3,
        3 => VkImageViewType::D1Array,
        4 | 6 => VkImageViewType::D2Array,
        8 => VkImageViewType::Cube,
        9 => VkImageViewType::CubeArray,
        _ => VkImageViewType::D2,
    }
}

/// Returns `true` iff base texture creation can enable `VK_IMAGE_USAGE_STORAGE_BIT` (`ovk_vk_tex.c:116-121`).
pub const fn texture_storage_ok(
    is_depth: bool,
    is_stencil: bool,
    is_compressed: bool,
    format_has_storage_feature: bool,
) -> bool {
    !is_depth && !is_stencil && !is_compressed && format_has_storage_feature
}

/// Returns `true` iff a texture slot view can enable `VK_IMAGE_USAGE_STORAGE_BIT` (`ovk_vk_tex.c:290-296`).
pub const fn slot_view_storage_ok(
    tex_storage_ok: bool,
    swizzle: [u8; 4],
    is_depth: bool,
    is_stencil: bool,
    is_compressed: bool,
    view_format_has_storage_feature: bool,
) -> bool {
    let sw_id = swizzle[0] == 2 && swizzle[1] == 3 && swizzle[2] == 4 && swizzle[3] == 5;
    tex_storage_ok && sw_id && !is_depth && !is_stencil && !is_compressed && view_format_has_storage_feature
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TexSlotViewPlan {
    pub view_type: VkImageViewType,
    pub base_mip_level: u32,
    pub level_count: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
    pub swizzle: [u8; 4],
    pub depth_stencil_mode: u8,
    pub storage_ok: bool,
}

/// Plans `VkImageView` subresource bounds and `vk_storage_ok` (`ovk_vk_tex.c:261-296`),
/// using `max_ly = depth` for non-3D views over 3D textures.
#[allow(clippy::too_many_arguments)]
pub const fn plan_tex_slot_view(
    tex_target: u8,
    tex_depth: i32,
    tex_levels: i32,
    tex_layers: i32,
    tex_swizzle: [u8; 4],
    tex_ds_mode: u8,
    is_depth: bool,
    is_stencil: bool,
    is_compressed: bool,
    tex_storage_ok: bool,
    view: &NvnTexViewShadow,
    view_format_has_storage_feature: bool,
) -> TexSlotViewPlan {
    let eff_target = if (view.flags & OVK_VIEW_HAS_TARGET) != 0 { view.target } else { tex_target };
    let view_type = nvn_target_to_vk_view_type(eff_target);
    let max_lv = if tex_levels > 0 { tex_levels as u32 } else { 1 };
    let max_ly = if tex_target == 2 && !matches!(view_type, VkImageViewType::D3) {
        if tex_depth > 0 { tex_depth as u32 } else { 1 }
    } else if tex_layers > 0 {
        tex_layers as u32
    } else {
        1
    };
    let mut bl = if (view.flags & OVK_VIEW_HAS_LEVELS) != 0 { view.min_level as u32 } else { 0 };
    let mut nl = if (view.flags & OVK_VIEW_HAS_LEVELS) != 0 {
        if view.num_levels != 0 { view.num_levels as u32 } else { 1 }
    } else {
        max_lv
    };
    let mut by = if (view.flags & OVK_VIEW_HAS_LAYERS) != 0 { view.min_layer as u32 } else { 0 };
    let mut ny = if (view.flags & OVK_VIEW_HAS_LAYERS) != 0 {
        if view.num_layers != 0 { view.num_layers as u32 } else { 1 }
    } else {
        max_ly
    };
    if bl >= max_lv { bl = max_lv - 1; }
    if nl > max_lv - bl { nl = max_lv - bl; }
    if by >= max_ly { by = max_ly - 1; }
    if ny > max_ly - by { ny = max_ly - by; }
    let swizzle = if (view.flags & OVK_VIEW_HAS_SWIZZLE) != 0 { view.swizzle } else { tex_swizzle };
    let depth_stencil_mode = if (view.flags & OVK_VIEW_HAS_DS_MODE) != 0 { view.depth_stencil } else { tex_ds_mode };
    let storage_ok = slot_view_storage_ok(tex_storage_ok, swizzle, is_depth, is_stencil, is_compressed, view_format_has_storage_feature);
    TexSlotViewPlan { view_type, base_mip_level: bl, level_count: nl, base_array_layer: by, layer_count: ny, swizzle, depth_stencil_mode, storage_ok }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StorageImageViewChoice { Dummy, BaseTexView, SlotView }

/// Selects the `VkImageView` for a storage-image descriptor write (`ovk_vk_draw.c:297-300`).
pub const fn select_storage_image_view(
    tex_valid: bool,
    tex_storage_ok: bool,
    is_active_rt: bool,
    slot_has_view: bool,
    slot_view_valid: bool,
    slot_storage_ok: bool,
) -> StorageImageViewChoice {
    if !tex_valid || !tex_storage_ok || is_active_rt {
        StorageImageViewChoice::Dummy
    } else if slot_has_view && slot_view_valid && slot_storage_ok {
        StorageImageViewChoice::SlotView
    } else {
        StorageImageViewChoice::BaseTexView
    }
}
