//! The near clip probe tells a driver that cuts a triangle at the near plane from one that does not.

use kanso_vk::clip_probe::{expected_depth, judge, CLEAR_DEPTH, SIZE};

/// The target after a draw: `drawn(depth of the triangle)` is the depth that the texel gets, `None` for a
/// texel that the draw leaves.
fn target(drawn: impl Fn(f32) -> Option<f32>) -> Vec<f32> {
    (0..SIZE * SIZE)
        .map(|i| drawn(expected_depth(i % SIZE, i / SIZE)).unwrap_or(CLEAR_DEPTH))
        .collect()
}

#[test]
fn the_triangle_has_depths_on_both_sides_of_the_near_plane() {
    assert_eq!(expected_depth(0, 0), -0.9375);
    assert_eq!(expected_depth(7, 8), 0.0);
    assert_eq!(expected_depth(15, 15), 0.9375);
    // No texel of the triangle has the clear depth.
    assert!(target(Some).iter().all(|&d| (d - CLEAR_DEPTH).abs() > 0.01));
}

#[test]
fn a_driver_that_cuts_at_the_near_plane_passes() {
    let r = judge(&target(|d| (d >= 0.0).then_some(d))).expect("a full target");
    assert_eq!((r.behind_near, r.behind_near_written), (120, 0));
    assert_eq!((r.in_range, r.in_range_written), (136, 136));
    assert_eq!(r.min, 0.0);
    assert!(r.cut_at_near_plane());
}

#[test]
fn a_driver_that_writes_depths_below_0_fails() {
    // What the shadow map of OCTOPATH TRAVELER II showed: the whole surface, with depths below 0.
    let r = judge(&target(Some)).expect("a full target");
    assert_eq!(r.behind_near_written, 120);
    assert_eq!(r.min, -0.9375);
    assert!(!r.cut_at_near_plane());
}

#[test]
fn a_driver_that_clamps_the_part_in_front_of_the_near_plane_to_0_fails() {
    let r = judge(&target(|d| Some(d.max(0.0)))).expect("a full target");
    assert_eq!(r.behind_near_written, 120);
    assert_eq!(r.min, 0.0);
    assert!(!r.cut_at_near_plane());
}

#[test]
fn a_draw_that_writes_nothing_fails() {
    let r = judge(&target(|_| None)).expect("a full target");
    assert_eq!(r.in_range_written, 0);
    assert!(!r.cut_at_near_plane());
}

#[test]
fn a_target_of_16_bit_depth_gives_the_clear_depth_with_a_small_error() {
    let unorm16 = |d: f32| (d * 65535.0).round() / 65535.0;
    let r = judge(&target(|d| (d >= 0.0).then_some(unorm16(d))).iter().map(|&d| unorm16(d)).collect::<Vec<_>>())
        .expect("a full target");
    assert!(r.cut_at_near_plane());
}

#[test]
fn a_target_of_the_wrong_size_gives_no_result() {
    assert!(judge(&[0.0; 5]).is_none());
}
