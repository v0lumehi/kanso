//! Octopath Traveler hardware origin, viewport/winding/swizzle, clear masks,
//! 3D layered/per-slice LUT rendering, and 4-byte command block alignment rules.

use alloc::vec::Vec;

use crate::bitpack::ovk_unpack32;

#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum WindowOriginMode {
    #[default]
    LowerLeft = 0,
    UpperLeft = 1,
}

#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum DepthMode {
    #[default]
    MinusOneToOne = 0,
    NearIsZero = 1,
}

#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VkFrontFace {
    CounterClockwise = 0,
    Clockwise = 1,
}

#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ViewType3D {
    D2 = 1,
    D2Array = 5,
}

pub const VK_IMAGE_ASPECT_COLOR_BIT: u32 = 0x1;
pub const VK_IMAGE_ASPECT_DEPTH_BIT: u32 = 0x2;
pub const VK_IMAGE_ASPECT_STENCIL_BIT: u32 = 0x4;

/// `NVNviewportSwizzle` constants (`nxkit-gpu/src/walk/origin.rs`).
pub const SWIZZLE_IDENTITY: [u32; 4] = [0, 2, 4, 6];
pub const SWIZZLE_NEGATIVE_Y: [u32; 4] = [0, 3, 4, 6];

/// Returns `true` iff `swizzle` is supported (`IDENTITY` or `NEGATIVE_Y`).
pub const fn is_supported_viewport_swizzle(swizzle: [u32; 4]) -> bool {
    (swizzle[0] == 0 && swizzle[1] == 2 && swizzle[2] == 4 && swizzle[3] == 6)
        || (swizzle[0] == 0 && swizzle[1] == 3 && swizzle[2] == 4 && swizzle[3] == 6)
}

pub const fn is_negative_y_swizzle(swizzle: [u32; 4]) -> bool {
    swizzle[0] == 0 && swizzle[1] == 3 && swizzle[2] == 4 && swizzle[3] == 6
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct VkViewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct VkRect2D {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ViewportInput {
    pub has_vp: bool,
    pub vp_x: f32,
    pub vp_y: f32,
    pub vp_w: f32,
    pub vp_h: f32,
    pub has_depth_range: bool,
    pub depth_near: f32,
    pub depth_far: f32,
    pub active_w: u32,
    pub active_h: u32,
    pub sx: f32,
    pub sy: f32,
    pub origin_mode: WindowOriginMode,
    pub flip_y: bool,
    pub swizzle: [u32; 4],
    /// [`console_rows`] of the draw: the target keeps the rows that it has on the console.
    pub console_rows: bool,
}

/// `true` when a draw must leave its target with the rows that the console gives it.
///
/// With a lower-left device origin the console puts the bottom of the picture in row 0 of a target. For the
/// window texture Kanso turns the draw instead (the top of the picture is in row 0), because the present shows
/// row 0 at the top. A target that is not the window is read again by the game as a texture, with coordinates
/// that are made for the console's rows. Such a target must have these rows: with the turn, a picture that
/// goes through one such target comes out upside down (Celeste: game picture -> window), and the front-face
/// test is the wrong way round. So: lower-left origin and not the window -> the console's rows.
///
/// Not covered: a copy between a window texture and another target, a window texture that the game reads as a
/// texture, and a depth target that a window draw and another draw share. They mix the two row orders.
pub const fn console_rows(origin: WindowOriginMode, target_is_window: bool) -> bool {
    matches!(origin, WindowOriginMode::LowerLeft) && !target_is_window
}

/// The origin for the rectangle of a scissor ([`compute_scissor`]): with the console's rows a rectangle names
/// the same rows as on the console, so it does not move.
pub const fn scissor_origin(origin: WindowOriginMode, console_rows: bool) -> WindowOriginMode {
    if console_rows {
        WindowOriginMode::UpperLeft
    } else {
        origin
    }
}

/// Computes the Vulkan `VkViewport` honoring the Octopath `UPPER_LEFT` + `!flip_y` rule
/// and `NVNviewportSwizzle::NEGATIVE_Y` XOR composition (`ovk_vk_draw.c:348-360`,
/// `nxkit-gpu/src/walk/origin.rs`).
pub fn compute_viewport(in_: &ViewportInput) -> VkViewport {
    let vx = if in_.has_vp { in_.vp_x * in_.sx } else { 0.0 };
    let vy = if in_.has_vp { in_.vp_y * in_.sy } else { 0.0 };
    let vw = if in_.has_vp && in_.vp_w > 0.0 {
        in_.vp_w * in_.sx
    } else {
        in_.active_w as f32
    };
    let vh = if in_.has_vp && in_.vp_h > 0.0 {
        in_.vp_h * in_.sy
    } else {
        in_.active_h as f32
    };

    // The rectangle moves to the other end of the target only when the draw is turned (lower-left origin, to
    // the window). With the console's rows it names the same rows as on the console.
    let moved = in_.origin_mode == WindowOriginMode::LowerLeft && !in_.console_rows;
    let y_top = if moved { in_.active_h as f32 - (vy + vh) } else { vy };
    let y_bot = if moved { in_.active_h as f32 - vy } else { vy + vh };

    // With the console's rows clip-space -1 is in the first row of the rectangle (a Vulkan viewport of
    // positive height); a turned draw and an upper-left origin have +1 there.
    let neg_y = is_negative_y_swizzle(in_.swizzle);
    let neg_vp = (!in_.flip_y) ^ neg_y ^ in_.console_rows;

    VkViewport {
        x: vx,
        y: if neg_vp { y_bot } else { y_top },
        width: vw,
        height: if neg_vp { -vh } else { vh },
        min_depth: if in_.has_depth_range { in_.depth_near } else { 0.0 },
        max_depth: if in_.has_depth_range { in_.depth_far } else { 1.0 },
    }
}

fn scale_sc(v: i32, s: f32, round_sz: bool) -> i64 {
    ((v as f64) * (s as f64) + if round_sz && v > 0 { 0.5 } else { 0.0 }) as i64
}

/// Computes the scaled and clamped Vulkan scissor rectangle (`ovk_vk_draw.c:33-52`).
#[allow(clippy::too_many_arguments)]
pub fn compute_scissor(
    has_scissor: bool,
    sc_x: i32,
    sc_y: i32,
    sc_w: i32,
    sc_h: i32,
    rt_w: u32,
    rt_h: u32,
    sx: f32,
    sy: f32,
    origin_mode: WindowOriginMode,
) -> VkRect2D {
    if !has_scissor || sc_w <= 0 || sc_h <= 0 {
        return VkRect2D {
            x: 0,
            y: 0,
            width: rt_w,
            height: rt_h,
        };
    }
    let rtw = i64::from(rt_w);
    let rth = i64::from(rt_h);
    let mut x = scale_sc(sc_x, sx, false);
    let mut w = scale_sc(sc_w, sx, true);
    let sy_off = scale_sc(sc_y, sy, false);
    let mut h = scale_sc(sc_h, sy, true);
    let mut y = if origin_mode == WindowOriginMode::LowerLeft {
        rth.saturating_sub(sy_off.saturating_add(h))
    } else {
        sy_off
    };
    if x < 0 {
        w = w.saturating_add(x);
        x = 0;
    }
    if y < 0 {
        h = h.saturating_add(y);
        y = 0;
    }
    if x >= rtw || y >= rth || w <= 0 || h <= 0 {
        return VkRect2D {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
    }
    if x.saturating_add(w) > rtw {
        w = rtw - x;
    }
    if y.saturating_add(h) > rth {
        h = rth - y;
    }
    VkRect2D {
        x: x.clamp(0, i64::from(i32::MAX)) as i32,
        y: y.clamp(0, i64::from(i32::MAX)) as i32,
        width: w.clamp(0, i64::from(u32::MAX)) as u32,
        height: h.clamp(0, i64::from(u32::MAX)) as u32,
    }
}

/// Computes `VkFrontFace`: `flip_wind = flip_y` ONLY (`ovk_vk_pipe.c:456-457`). The caller gives
/// `flip_y ^ console_rows`: a draw with the console's rows has a viewport of the other direction, which turns
/// the winding that Vulkan sees.
/// Unaffected by `WindowOriginMode` or `ViewportSwizzle`.
pub const fn compute_front_face(nvn_front_face: u32, flip_y: bool) -> VkFrontFace {
    if (nvn_front_face == 0) ^ flip_y {
        VkFrontFace::Clockwise
    } else {
        VkFrontFace::CounterClockwise
    }
}

/// Computes `negativeOneToOne` for `VK_EXT_depth_clip_control` (`ovk_vk_pipe.c:381`).
pub const fn compute_neg_one_to_one(
    depth_clip_control_enabled: bool,
    depth_mode: DepthMode,
    remap_ndc_z: bool,
) -> bool {
    depth_clip_control_enabled
        && matches!(depth_mode, DepthMode::MinusOneToOne)
        && !remap_ndc_z
}

/// What a depth/stencil clear leaves untouched (`nxkit-nvn/src/frame.rs`, commit `f78fb15b`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ClearKeeps {
    #[default]
    Nothing,
    Depth,
    Stencil,
    Both,
}

impl ClearKeeps {
    pub const fn of_masks(depth_mask: bool, stencil_mask: u32) -> Self {
        match (depth_mask, (stencil_mask & 0xFF) != 0) {
            (true, true) => Self::Nothing,
            (false, true) => Self::Depth,
            (true, false) => Self::Stencil,
            (false, false) => Self::Both,
        }
    }

    pub const fn depth(self) -> bool {
        matches!(self, Self::Depth | Self::Both)
    }

    pub const fn stencil(self) -> bool {
        matches!(self, Self::Stencil | Self::Both)
    }
}

/// Computes independent Vulkan clear `VkImageAspectFlags` (`ovk_vk_replay.c:167-168`).
pub const fn aspect_mask_for_clear(
    depth_mask: bool,
    stencil_mask: u32,
    has_depth: bool,
    has_stencil: bool,
) -> u32 {
    let mut aspect = 0u32;
    if depth_mask && has_depth {
        aspect |= VK_IMAGE_ASPECT_DEPTH_BIT;
    }
    if (stencil_mask & 0xFF) != 0 && has_stencil {
        aspect |= VK_IMAGE_ASPECT_STENCIL_BIT;
    }
    aspect
}

/// True when a geometry shader only picks the target layer (`nxkit` `f5d3407b`).
pub const fn is_layer_picking_geometry(vertices: Option<i64>, invocations: Option<i64>) -> bool {
    matches!(vertices, Some(1..=3)) && matches!(invocations, Some(1))
}

/// Selects the RT view type for a 3D texture (`2D_ARRAY` with `depth` layers for layered
/// geometry-shader LUT passes, otherwise `2D` with 1 layer).
pub const fn select_3d_rt_view_type(layered_gs: bool, depth: u32) -> (ViewType3D, u32) {
    if layered_gs && depth > 1 {
        (ViewType3D::D2Array, depth)
    } else {
        (ViewType3D::D2, 1)
    }
}

/// One 2D slice pass emitted for instanced 3D LUT rendering (`ovk_vk_draw.c:453-481`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Slice3dPass {
    pub z: u32,
    pub first_instance: u32,
    pub instance_count: u32,
}

/// Plans per-slice 2D render passes over a `2D_ARRAY_COMPATIBLE` 3D color target
/// (`ovk_vk_draw.c:453-481`). Returns `None` if standard single-pass rendering applies.
#[allow(clippy::too_many_arguments)]
pub fn plan_3d_slice_draws(
    num_colors: usize,
    has_depth: bool,
    ct0_target: i32,
    ct0_depth: i32,
    ct0_is_depth: bool,
    ct0_is_compressed: bool,
    color_state: u32,
    base_inst: i32,
    inst_count: i32,
) -> Option<Vec<Slice3dPass>> {
    if num_colors == 0
        || has_depth
        || inst_count <= 1
        || ct0_target != 2
        || ct0_depth <= 1
        || ct0_is_depth
        || ct0_is_compressed
    {
        return None;
    }
    let slices = (inst_count as u32).min(ct0_depth as u32);
    let blend_off = (ovk_unpack32(color_state, 0, 8) & 1) == 0;
    let base = base_inst.max(0) as u32;
    let mut passes = Vec::with_capacity(slices as usize);
    for z in 0..slices {
        passes.push(Slice3dPass {
            z,
            first_instance: if blend_off { base } else { base.wrapping_add(z) },
            instance_count: if blend_off { z + 1 } else { 1 },
        });
    }
    Some(passes)
}

/// Aligns a 4-byte-aligned NVN command memory block up to 8-byte host alignment,
/// shrinking the usable length (`nxkit` `4790ffdd`).
pub const fn align_cmd_block_4_to_8(start: u64, len: u64) -> (u64, u64) {
    let rem = start % 8;
    let aligned = if rem == 0 { start } else { start.saturating_add(8 - rem) };
    let used_len = len.saturating_sub(aligned.saturating_sub(start)) & !7;
    (aligned, used_len)
}
