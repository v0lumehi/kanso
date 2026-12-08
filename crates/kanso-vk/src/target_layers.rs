//! The layers of a texture that a render target binds.
//!
//! NVN binds a texture as a render target with a texture view or without one. A view can select one layer
//! (one face of a cube map, one element of an array). Without a view, or with a view that selects no layers,
//! the target has all layers of the texture: a geometry shader (or a vertex shader that writes the layer)
//! then selects the layer of each primitive. A game draws the six faces of a cube map in one pass this way.
//!
//! The fault that showed it: OCTOPATH TRAVELER II (Unreal Engine 4) draws the shadow map of a point light,
//! a cube map of depth, in one pass with a geometry shader. The target got only layer 0, so five faces
//! stayed empty and each point light with a shadow gave no light.
//!
//! `SetRenderTargets` records one `u16` for each target: the layer of the view, or [`ALL_LAYERS`].

/// The value in `SetRenderTargets` for a target that has all layers of its texture.
pub const ALL_LAYERS: u16 = u16::MAX;

/// The value that `SetRenderTargets` records for one target.
///
/// `view_layers` is `None` when the target has no view or when its view selects no layers, and
/// `Some((first layer, number of layers))` when the view selects layers.
///
/// A view that selects more than one layer from layer 0 is recorded as all layers. A view that selects
/// more than one layer from a different layer is recorded as its first layer only: the record has no
/// place for a range.
pub const fn recorded_target_layer(view_layers: Option<(u16, u16)>) -> u16 {
    match view_layers {
        None => ALL_LAYERS,
        Some((0, n)) if n > 1 => ALL_LAYERS,
        Some((first, _)) => first,
    }
}

/// The layers of a texture that one target binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundLayers {
    /// The first layer.
    pub base: u32,
    /// The number of layers, 1 or more.
    pub count: u32,
}

/// The layers that a target binds, from the value in `SetRenderTargets` and the number of layers of the
/// texture's image (6 for a cube map, the number of elements for an array, 1 for all other textures).
/// A layer that the texture does not have becomes its last layer.
pub const fn bound_layers(recorded: u16, tex_layers: u32) -> BoundLayers {
    let n = if tex_layers == 0 { 1 } else { tex_layers };
    if recorded == ALL_LAYERS {
        return BoundLayers { base: 0, count: n };
    }
    let layer = recorded as u32;
    BoundLayers {
        base: if layer < n { layer } else { n - 1 },
        count: 1,
    }
}

/// The one layer (or the one slice of a 3D texture) for code that binds or reads a single layer: the
/// recorded layer, and layer 0 for a target with all layers.
pub const fn single_layer(recorded: u16) -> u32 {
    if recorded == ALL_LAYERS {
        0
    } else {
        recorded as u32
    }
}

/// The number of layers of the framebuffer of a pass: the smallest number of layers of its targets, because
/// each target must have all layers of the framebuffer. 1 for a pass without targets.
pub fn pass_layers(target_layer_counts: impl IntoIterator<Item = u32>) -> u32 {
    target_layer_counts.into_iter().map(|n| n.max(1)).min().unwrap_or(1)
}
