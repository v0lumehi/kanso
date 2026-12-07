//! NVN-to-Vulkan enum mappings, render pass / pipeline / sampler cache keys,
//! and quad-to-triangle index expansion (`ovk_vk_pipe.c`, `ovk_vk_draw.c`).

use alloc::vec::Vec;

use crate::cmd_ir::{OVK_MAX_COLOR_TARGETS, OVK_MAX_VTX_ATTRIBS, OVK_MAX_VTX_STREAMS};
use crate::nvn_shadow::NvnSamplerParams;
use crate::origin::{VkFrontFace, WindowOriginMode};

// VkBlendFactor
pub const VK_BLEND_FACTOR_ZERO: u32 = 0;
pub const VK_BLEND_FACTOR_ONE: u32 = 1;
pub const VK_BLEND_FACTOR_SRC_COLOR: u32 = 2;
pub const VK_BLEND_FACTOR_ONE_MINUS_SRC_COLOR: u32 = 3;
pub const VK_BLEND_FACTOR_DST_COLOR: u32 = 4;
pub const VK_BLEND_FACTOR_ONE_MINUS_DST_COLOR: u32 = 5;
pub const VK_BLEND_FACTOR_SRC_ALPHA: u32 = 6;
pub const VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA: u32 = 7;
pub const VK_BLEND_FACTOR_DST_ALPHA: u32 = 8;
pub const VK_BLEND_FACTOR_ONE_MINUS_DST_ALPHA: u32 = 9;
pub const VK_BLEND_FACTOR_CONSTANT_COLOR: u32 = 10;
pub const VK_BLEND_FACTOR_ONE_MINUS_CONSTANT_COLOR: u32 = 11;
pub const VK_BLEND_FACTOR_CONSTANT_ALPHA: u32 = 12;
pub const VK_BLEND_FACTOR_ONE_MINUS_CONSTANT_ALPHA: u32 = 13;
pub const VK_BLEND_FACTOR_SRC_ALPHA_SATURATE: u32 = 14;
pub const VK_BLEND_FACTOR_SRC1_COLOR: u32 = 15;
pub const VK_BLEND_FACTOR_ONE_MINUS_SRC1_COLOR: u32 = 16;
pub const VK_BLEND_FACTOR_SRC1_ALPHA: u32 = 17;
pub const VK_BLEND_FACTOR_ONE_MINUS_SRC1_ALPHA: u32 = 18;

// VkBlendOp
pub const VK_BLEND_OP_ADD: u32 = 0;
pub const VK_BLEND_OP_SUBTRACT: u32 = 1;
pub const VK_BLEND_OP_REVERSE_SUBTRACT: u32 = 2;
pub const VK_BLEND_OP_MIN: u32 = 3;
pub const VK_BLEND_OP_MAX: u32 = 4;

// VkCompareOp
pub const VK_COMPARE_OP_NEVER: u32 = 0;
pub const VK_COMPARE_OP_LESS: u32 = 1;
pub const VK_COMPARE_OP_EQUAL: u32 = 2;
pub const VK_COMPARE_OP_LESS_OR_EQUAL: u32 = 3;
pub const VK_COMPARE_OP_GREATER: u32 = 4;
pub const VK_COMPARE_OP_NOT_EQUAL: u32 = 5;
pub const VK_COMPARE_OP_GREATER_OR_EQUAL: u32 = 6;
pub const VK_COMPARE_OP_ALWAYS: u32 = 7;

// VkStencilOp
pub const VK_STENCIL_OP_KEEP: u32 = 0;
pub const VK_STENCIL_OP_ZERO: u32 = 1;
pub const VK_STENCIL_OP_REPLACE: u32 = 2;
pub const VK_STENCIL_OP_INCREMENT_AND_CLAMP: u32 = 3;
pub const VK_STENCIL_OP_DECREMENT_AND_CLAMP: u32 = 4;
pub const VK_STENCIL_OP_INVERT: u32 = 5;
pub const VK_STENCIL_OP_INCREMENT_AND_WRAP: u32 = 6;
pub const VK_STENCIL_OP_DECREMENT_AND_WRAP: u32 = 7;

// VkPrimitiveTopology
pub const VK_PRIMITIVE_TOPOLOGY_POINT_LIST: u32 = 0;
pub const VK_PRIMITIVE_TOPOLOGY_LINE_LIST: u32 = 1;
pub const VK_PRIMITIVE_TOPOLOGY_LINE_STRIP: u32 = 2;
pub const VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST: u32 = 3;
pub const VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP: u32 = 4;
pub const VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN: u32 = 5;

// VkCullModeFlagBits
pub const VK_CULL_MODE_NONE: u32 = 0;
pub const VK_CULL_MODE_FRONT_BIT: u32 = 1;
pub const VK_CULL_MODE_BACK_BIT: u32 = 2;
pub const VK_CULL_MODE_FRONT_AND_BACK: u32 = 3;

// VkSamplerAddressMode
pub const VK_SAMPLER_ADDRESS_MODE_REPEAT: u32 = 0;
pub const VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT: u32 = 1;
pub const VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE: u32 = 2;
pub const VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER: u32 = 3;
pub const VK_SAMPLER_ADDRESS_MODE_MIRROR_CLAMP_TO_EDGE: u32 = 4;

pub const fn nvn_blend_factor_to_vk(f: u32) -> u32 {
    match f {
        1 => VK_BLEND_FACTOR_ZERO,
        2 => VK_BLEND_FACTOR_ONE,
        3 => VK_BLEND_FACTOR_SRC_COLOR,
        4 => VK_BLEND_FACTOR_ONE_MINUS_SRC_COLOR,
        5 => VK_BLEND_FACTOR_SRC_ALPHA,
        6 => VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
        7 => VK_BLEND_FACTOR_DST_ALPHA,
        8 => VK_BLEND_FACTOR_ONE_MINUS_DST_ALPHA,
        9 => VK_BLEND_FACTOR_DST_COLOR,
        10 => VK_BLEND_FACTOR_ONE_MINUS_DST_COLOR,
        11 => VK_BLEND_FACTOR_SRC_ALPHA_SATURATE,
        0x10 => VK_BLEND_FACTOR_SRC1_COLOR,
        0x11 => VK_BLEND_FACTOR_ONE_MINUS_SRC1_COLOR,
        0x12 => VK_BLEND_FACTOR_SRC1_ALPHA,
        0x13 => VK_BLEND_FACTOR_ONE_MINUS_SRC1_ALPHA,
        0x61 => VK_BLEND_FACTOR_CONSTANT_COLOR,
        0x62 => VK_BLEND_FACTOR_ONE_MINUS_CONSTANT_COLOR,
        0x63 => VK_BLEND_FACTOR_CONSTANT_ALPHA,
        0x64 => VK_BLEND_FACTOR_ONE_MINUS_CONSTANT_ALPHA,
        _ => VK_BLEND_FACTOR_ONE,
    }
}

pub const fn nvn_blend_op_to_vk(eq: u32) -> u32 {
    match eq {
        2 => VK_BLEND_OP_SUBTRACT,
        3 => VK_BLEND_OP_REVERSE_SUBTRACT,
        4 => VK_BLEND_OP_MIN,
        5 => VK_BLEND_OP_MAX,
        _ => VK_BLEND_OP_ADD,
    }
}

pub const fn nvn_compare_func_to_vk(func: u32) -> u32 {
    match func {
        1 => VK_COMPARE_OP_NEVER,
        2 => VK_COMPARE_OP_LESS,
        3 => VK_COMPARE_OP_EQUAL,
        4 => VK_COMPARE_OP_LESS_OR_EQUAL,
        5 => VK_COMPARE_OP_GREATER,
        6 => VK_COMPARE_OP_NOT_EQUAL,
        7 => VK_COMPARE_OP_GREATER_OR_EQUAL,
        _ => VK_COMPARE_OP_ALWAYS,
    }
}

pub const fn nvn_stencil_op_to_vk(op: u32) -> u32 {
    match op {
        2 => VK_STENCIL_OP_ZERO,
        3 => VK_STENCIL_OP_REPLACE,
        4 => VK_STENCIL_OP_INCREMENT_AND_CLAMP,
        5 => VK_STENCIL_OP_DECREMENT_AND_CLAMP,
        6 => VK_STENCIL_OP_INVERT,
        7 => VK_STENCIL_OP_INCREMENT_AND_WRAP,
        8 => VK_STENCIL_OP_DECREMENT_AND_WRAP,
        _ => VK_STENCIL_OP_KEEP,
    }
}

pub const fn nvn_mode_to_vk_topo(mode: i32) -> u32 {
    match mode {
        0 => VK_PRIMITIVE_TOPOLOGY_POINT_LIST,
        1 => VK_PRIMITIVE_TOPOLOGY_LINE_LIST,
        2 | 3 => VK_PRIMITIVE_TOPOLOGY_LINE_STRIP,
        5 => VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP,
        6 => VK_PRIMITIVE_TOPOLOGY_TRIANGLE_FAN,
        _ => VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
    }
}

pub const fn nvn_cull_mode_to_vk(cull_mode: u32) -> u32 {
    match cull_mode {
        1 => VK_CULL_MODE_FRONT_BIT,
        2 => VK_CULL_MODE_BACK_BIT,
        3 => VK_CULL_MODE_FRONT_AND_BACK,
        _ => VK_CULL_MODE_NONE,
    }
}

pub const fn nvn_wrap_to_vk(w: u8) -> u32 {
    match w {
        1 => VK_SAMPLER_ADDRESS_MODE_REPEAT,
        2 | 3 => VK_SAMPLER_ADDRESS_MODE_MIRROR_CLAMP_TO_EDGE,
        4 | 5 => VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER,
        6 => VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT,
        _ => VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderPassKey {
    pub num_colors: usize,
    pub color_fmts: [u32; OVK_MAX_COLOR_TARGETS],
    pub depth_fmt: u32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FramebufferKey {
    pub rp: u64,
    pub width: u32,
    pub height: u32,
    pub num_colors: usize,
    pub color_views: [u64; OVK_MAX_COLOR_TARGETS],
    pub depth_view: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GraphicsPipelineKey {
    pub vs: u64,
    pub fs: u64,
    pub rp: u64,
    pub topology: u32,
    pub cull_mode: u32,
    pub front_face: VkFrontFace,
    pub origin_mode: WindowOriginMode,
    pub neg_one_to_one: bool,
    pub depth_state: u64,
    pub blend_enable_mask: u8,
    pub chmask: u32,
    pub blend: [u64; OVK_MAX_COLOR_TARGETS],
    pub num_attribs: u32,
    pub attribs: [u32; OVK_MAX_VTX_ATTRIBS],
    pub num_streams: u32,
    pub streams: [u64; OVK_MAX_VTX_STREAMS],
}

impl GraphicsPipelineKey {
    pub fn matches(&self, other: &Self) -> bool {
        let na = (self.num_attribs as usize).min(OVK_MAX_VTX_ATTRIBS);
        let ns = (self.num_streams as usize).min(OVK_MAX_VTX_STREAMS);
        self.vs == other.vs
            && self.fs == other.fs
            && self.rp == other.rp
            && self.topology == other.topology
            && self.cull_mode == other.cull_mode
            && self.front_face == other.front_face
            && self.origin_mode == other.origin_mode
            && self.neg_one_to_one == other.neg_one_to_one
            && self.depth_state == other.depth_state
            && self.blend_enable_mask == other.blend_enable_mask
            && self.chmask == other.chmask
            && self.num_attribs == other.num_attribs
            && self.num_streams == other.num_streams
            && self.blend == other.blend
            && self.attribs[..na] == other.attribs[..na]
            && self.streams[..ns] == other.streams[..ns]
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SamplerKey {
    pub params: NvnSamplerParams,
}

impl SamplerKey {
    pub fn matches(&self, other: &Self) -> bool {
        let a = &self.params;
        let b = &other.params;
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
}

/// Expands non-indexed NVN `QUADS` (`mode == 7`) into `u32` triangle indices (`ovk_vk_draw.c:394-400`).
pub fn expand_quad_indices_non_indexed(first: u32, vertex_count: u32) -> Vec<u32> {
    let quads = (vertex_count / 4) as usize;
    let mut out = Vec::with_capacity(quads * 6);
    for q in 0..quads {
        let b = first.wrapping_add((q as u32).wrapping_mul(4));
        out.extend_from_slice(&[
            b,
            b.wrapping_add(1),
            b.wrapping_add(2),
            b,
            b.wrapping_add(2),
            b.wrapping_add(3),
        ]);
    }
    out
}

/// Expands indexed `u8` NVN `QUADS` into `u32` triangle indices (`ovk_vk_draw.c:408-415`).
pub fn expand_quad_indices_u8(src: &[u8], vertex_count: usize) -> Vec<u32> {
    let quads = (vertex_count.min(src.len())) / 4;
    let mut out = Vec::with_capacity(quads * 6);
    for q in 0..quads {
        let b = q * 4;
        let (i0, i1, i2, i3) = (
            u32::from(src[b]),
            u32::from(src[b + 1]),
            u32::from(src[b + 2]),
            u32::from(src[b + 3]),
        );
        out.extend_from_slice(&[i0, i1, i2, i0, i2, i3]);
    }
    out
}

/// Expands indexed `u16` NVN `QUADS` into `u32` triangle indices.
pub fn expand_quad_indices_u16(src: &[u16], vertex_count: usize) -> Vec<u32> {
    let quads = (vertex_count.min(src.len())) / 4;
    let mut out = Vec::with_capacity(quads * 6);
    for q in 0..quads {
        let b = q * 4;
        let (i0, i1, i2, i3) = (
            u32::from(src[b]),
            u32::from(src[b + 1]),
            u32::from(src[b + 2]),
            u32::from(src[b + 3]),
        );
        out.extend_from_slice(&[i0, i1, i2, i0, i2, i3]);
    }
    out
}

/// Expands indexed `u32` NVN `QUADS` into `u32` triangle indices.
pub fn expand_quad_indices_u32(src: &[u32], vertex_count: usize) -> Vec<u32> {
    let quads = (vertex_count.min(src.len())) / 4;
    let mut out = Vec::with_capacity(quads * 6);
    for q in 0..quads {
        let b = q * 4;
        let (i0, i1, i2, i3) = (src[b], src[b + 1], src[b + 2], src[b + 3]);
        out.extend_from_slice(&[i0, i1, i2, i0, i2, i3]);
    }
    out
}
