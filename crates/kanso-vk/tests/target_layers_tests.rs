//! A render target without a view has all layers of its texture.
//!
//! The case that showed the fault: the shadow map of a point light in OCTOPATH TRAVELER II, a cube map of
//! depth (200x200, 6 faces) that the game draws in one pass with a geometry shader. The target got layer 0
//! only.

use kanso_vk::target_layers::{
    bound_layers, pass_layers, recorded_target_layer, single_layer, BoundLayers, ALL_LAYERS,
};

#[test]
fn a_target_without_a_view_is_recorded_with_all_layers() {
    assert_eq!(recorded_target_layer(None), ALL_LAYERS);
}

#[test]
fn a_view_of_one_layer_is_recorded_with_that_layer() {
    assert_eq!(recorded_target_layer(Some((0, 1))), 0);
    assert_eq!(recorded_target_layer(Some((4, 1))), 4);
    // A view with a layer count of 0 is read as one layer, as before.
    assert_eq!(recorded_target_layer(Some((3, 0))), 3);
}

#[test]
fn a_view_of_all_faces_is_recorded_with_all_layers() {
    assert_eq!(recorded_target_layer(Some((0, 6))), ALL_LAYERS);
    // The record has no place for a range that does not start at layer 0.
    assert_eq!(recorded_target_layer(Some((6, 6))), 6);
}

#[test]
fn the_cube_shadow_map_of_a_point_light_binds_its_six_faces() {
    let cube = 6;
    assert_eq!(bound_layers(ALL_LAYERS, cube), BoundLayers { base: 0, count: 6 });
    // One face through a view.
    assert_eq!(bound_layers(3, cube), BoundLayers { base: 3, count: 1 });
    // A layer that the texture does not have.
    assert_eq!(bound_layers(9, cube), BoundLayers { base: 5, count: 1 });
}

#[test]
fn a_texture_of_one_layer_binds_one_layer_with_and_without_a_view() {
    assert_eq!(bound_layers(ALL_LAYERS, 1), BoundLayers { base: 0, count: 1 });
    assert_eq!(bound_layers(0, 1), BoundLayers { base: 0, count: 1 });
    assert_eq!(bound_layers(ALL_LAYERS, 0), BoundLayers { base: 0, count: 1 });
}

#[test]
fn code_for_one_layer_takes_layer_0_of_a_target_with_all_layers() {
    assert_eq!(single_layer(ALL_LAYERS), 0);
    assert_eq!(single_layer(0), 0);
    assert_eq!(single_layer(5), 5);
}

#[test]
fn the_framebuffer_has_the_layers_that_all_its_targets_have() {
    // Depth only, a cube map: 6 layers.
    assert_eq!(pass_layers([6]), 6);
    // A cube map of depth with a colour target of one layer: 1 layer.
    assert_eq!(pass_layers([1, 6]), 1);
    assert_eq!(pass_layers([12, 6]), 6);
    assert_eq!(pass_layers([]), 1);
    assert_eq!(pass_layers([0]), 1);
}
