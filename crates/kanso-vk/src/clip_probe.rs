//! The near clip probe: what the driver does with the part of a triangle that is in front of the near plane.
//!
//! NVN (as OpenGL) cuts a triangle at the near plane and at the far plane when the depth clamp is off.
//! Vulkan says the same for a pipeline with `depthClampEnable = VK_FALSE`. The loader relies on it for each
//! draw of a game.
//!
//! The fault that showed the need for a measurement: OCTOPATH TRAVELER II draws the shadow map of a point
//! light (a cube map of 32-bit float depth) with the depth clamp off. A surface nearer to the light than the
//! near plane must get a hole there. The shadow map got depths below 0 instead (down to -4 and less): the
//! surface was drawn whole, and the light was dark.
//!
//! The probe draws one triangle (`shaders/clip_probe.vert`) to a small depth target at start and reads the
//! target back. The triangle covers the target; its depth is [`expected_depth`], from below 0 to above 0.
//! The target is cleared to [`CLEAR_DEPTH`] first, and the depth test passes always, so each texel that the
//! triangle reaches has the depth of the triangle. [`judge`] says what the texels show.

/// The width and the height of the target of the probe, in texels.
pub const SIZE: u32 = 16;

/// The depth that the target is cleared to. No texel of the triangle has this depth.
pub const CLEAR_DEPTH: f32 = 0.7;

/// The depth of the triangle at the centre of texel (`x`, `y`): `(x + y + 1) / SIZE - 1`.
pub fn expected_depth(x: u32, y: u32) -> f32 {
    (x + y + 1) as f32 / SIZE as f32 - 1.0
}

/// What the texels of the target show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProbeResult {
    /// The number of texels where the triangle is in front of the near plane (depth below 0).
    pub behind_near: u32,
    /// How many of those texels the draw wrote. 0 when the driver cuts the triangle.
    pub behind_near_written: u32,
    /// The number of texels where the triangle is in the depth range, and how many of them the draw wrote.
    pub in_range: u32,
    pub in_range_written: u32,
    /// The smallest and the largest depth in the target.
    pub min: f32,
    pub max: f32,
}

impl ProbeResult {
    /// `true` when the driver cut the triangle at the near plane and drew the rest of it.
    pub fn cut_at_near_plane(&self) -> bool {
        self.behind_near_written == 0 && self.in_range_written == self.in_range
    }
}

/// Reads the texels of the target (`SIZE * SIZE` depths, row after row). `None` when the number of texels
/// is not that of the target.
///
/// A texel counts as written when its depth is not the clear depth. A target of 16-bit depth gives the clear
/// depth with a small error, so the comparison has a tolerance.
pub fn judge(texels: &[f32]) -> Option<ProbeResult> {
    if texels.len() != (SIZE * SIZE) as usize {
        return None;
    }
    let mut r = ProbeResult {
        behind_near: 0,
        behind_near_written: 0,
        in_range: 0,
        in_range_written: 0,
        min: f32::INFINITY,
        max: f32::NEG_INFINITY,
    };
    for (i, &depth) in texels.iter().enumerate() {
        let (x, y) = (i as u32 % SIZE, i as u32 / SIZE);
        let written = (depth - CLEAR_DEPTH).abs() > 1.0e-4;
        if expected_depth(x, y) < 0.0 {
            r.behind_near += 1;
            r.behind_near_written += u32::from(written);
        } else {
            r.in_range += 1;
            r.in_range_written += u32::from(written);
        }
        r.min = r.min.min(depth);
        r.max = r.max.max(depth);
    }
    Some(r)
}
