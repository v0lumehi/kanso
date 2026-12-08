use kanso_vk::origin::{
    align_cmd_block_4_to_8, aspect_mask_for_clear, compute_front_face, compute_neg_one_to_one,
    compute_scissor, compute_viewport, console_rows, is_layer_picking_geometry, is_supported_viewport_swizzle,
    plan_3d_slice_draws, scissor_origin, select_3d_rt_view_type, ClearKeeps, DepthMode, Slice3dPass, ViewType3D,
    ViewportInput, VkFrontFace, VkRect2D, VkViewport, WindowOriginMode, SWIZZLE_IDENTITY,
    SWIZZLE_NEGATIVE_Y, VK_IMAGE_ASPECT_DEPTH_BIT, VK_IMAGE_ASPECT_STENCIL_BIT,
};
use kanso_vk::pipe::{
    expand_quad_indices_non_indexed, expand_quad_indices_u16, expand_quad_indices_u32,
    expand_quad_indices_u8, nvn_blend_factor_to_vk, nvn_blend_op_to_vk, nvn_compare_func_to_vk,
    nvn_cull_mode_to_vk, nvn_mode_to_vk_topo, nvn_stencil_op_to_vk, nvn_wrap_to_vk,
    GraphicsPipelineKey, SamplerKey, VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA, VK_BLEND_FACTOR_SRC_ALPHA,
    VK_BLEND_OP_ADD, VK_COMPARE_OP_LESS_OR_EQUAL, VK_CULL_MODE_BACK_BIT,
    VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT,
    VK_STENCIL_OP_REPLACE,
};

#[test]
fn octopath_8_case_viewport_origin_flip_y_and_swizzle_matrix() {
    let mk = |origin_mode, flip_y, swizzle| ViewportInput {
        has_vp: true,
        vp_x: 10.0,
        vp_y: 20.0,
        vp_w: 100.0,
        vp_h: 40.0,
        has_depth_range: true,
        depth_near: 0.25,
        depth_far: 0.75,
        active_w: 200,
        active_h: 120,
        sx: 1.0,
        sy: 1.0,
        origin_mode,
        flip_y,
        swizzle,
        console_rows: false,
    };

    // LOWER_LEFT: y_top = 120 - (20 + 40) = 60, y_bot = 120 - 20 = 100
    // UPPER_LEFT: y_top = 20, y_bot = 60
    // neg_vp = (!flip_y) ^ (swizzle == NEGATIVE_Y)
    let cases = [
        (WindowOriginMode::LowerLeft, false, SWIZZLE_IDENTITY, 100.0, -40.0),
        (WindowOriginMode::LowerLeft, true, SWIZZLE_IDENTITY, 60.0, 40.0),
        (WindowOriginMode::LowerLeft, false, SWIZZLE_NEGATIVE_Y, 60.0, 40.0),
        (WindowOriginMode::LowerLeft, true, SWIZZLE_NEGATIVE_Y, 100.0, -40.0),
        // Octopath critical rule: UPPER_LEFT + !flip_y STILL uses negative viewport height!
        (WindowOriginMode::UpperLeft, false, SWIZZLE_IDENTITY, 60.0, -40.0),
        (WindowOriginMode::UpperLeft, true, SWIZZLE_IDENTITY, 20.0, 40.0),
        (WindowOriginMode::UpperLeft, false, SWIZZLE_NEGATIVE_Y, 20.0, 40.0),
        (WindowOriginMode::UpperLeft, true, SWIZZLE_NEGATIVE_Y, 60.0, -40.0),
    ];

    for (orig, flip_y, swiz, exp_y, exp_h) in cases {
        let vp = compute_viewport(&mk(orig, flip_y, swiz));
        assert_eq!(
            vp,
            VkViewport {
                x: 10.0,
                y: exp_y,
                width: 100.0,
                height: exp_h,
                min_depth: 0.25,
                max_depth: 0.75,
            },
            "failed case origin={orig:?} flip_y={flip_y} swiz={swiz:?}"
        );
    }

    // Unsupported swizzles fall back to IDENTITY behavior.
    assert!(is_supported_viewport_swizzle(SWIZZLE_IDENTITY));
    assert!(is_supported_viewport_swizzle(SWIZZLE_NEGATIVE_Y));
    for bad in [[1, 2, 4, 6], [2, 0, 4, 6], [0, 2, 5, 6], [0, 2, 4, 7]] {
        assert!(!is_supported_viewport_swizzle(bad));
        assert_eq!(
            compute_viewport(&mk(WindowOriginMode::UpperLeft, false, bad)),
            compute_viewport(&mk(WindowOriginMode::UpperLeft, false, SWIZZLE_IDENTITY))
        );
    }
}

#[test]
fn front_face_scissor_and_ndc_depth_mode() {
    // flip_wind = flip_y ONLY (independent of window_origin_mode and viewport swizzle).
    assert_eq!(compute_front_face(0, false), VkFrontFace::Clockwise);
    assert_eq!(compute_front_face(0, true), VkFrontFace::CounterClockwise);
    assert_eq!(compute_front_face(1, false), VkFrontFace::CounterClockwise);
    assert_eq!(compute_front_face(1, true), VkFrontFace::Clockwise);

    // Scissor LOWER_LEFT flips Y; UPPER_LEFT keeps top-down Y.
    assert_eq!(
        compute_scissor(true, 10, 20, 100, 40, 200, 120, 1.0, 1.0, WindowOriginMode::LowerLeft),
        VkRect2D { x: 10, y: 60, width: 100, height: 40 }
    );
    assert_eq!(
        compute_scissor(true, 10, 20, 100, 40, 200, 120, 1.0, 1.0, WindowOriginMode::UpperLeft),
        VkRect2D { x: 10, y: 20, width: 100, height: 40 }
    );
    assert_eq!(
        compute_scissor(true, -10, 0, 50, 50, 100, 100, 1.0, 1.0, WindowOriginMode::UpperLeft),
        VkRect2D { x: 0, y: 0, width: 40, height: 50 }
    );
    assert_eq!(
        compute_scissor(true, 500, 0, 50, 50, 100, 100, 1.0, 1.0, WindowOriginMode::UpperLeft),
        VkRect2D { x: 0, y: 0, width: 0, height: 0 }
    );

    assert!(compute_neg_one_to_one(true, DepthMode::MinusOneToOne, false));
    assert!(!compute_neg_one_to_one(true, DepthMode::NearIsZero, false));
    assert!(!compute_neg_one_to_one(true, DepthMode::MinusOneToOne, true));
    assert!(!compute_neg_one_to_one(false, DepthMode::MinusOneToOne, false));
}

#[test]
fn clear_keeps_3d_lut_slices_geometry_and_cmd_align() {
    assert_eq!(ClearKeeps::of_masks(true, 0xFF), ClearKeeps::Nothing);
    assert_eq!(ClearKeeps::of_masks(false, 0xFF), ClearKeeps::Depth);
    assert!(ClearKeeps::Depth.depth() && !ClearKeeps::Depth.stencil());
    assert_eq!(ClearKeeps::of_masks(true, 0), ClearKeeps::Stencil);
    assert!(ClearKeeps::Stencil.stencil() && !ClearKeeps::Stencil.depth());
    assert_eq!(ClearKeeps::of_masks(false, 0x100), ClearKeeps::Both);

    assert_eq!(
        aspect_mask_for_clear(false, 0xFF, true, true),
        VK_IMAGE_ASPECT_STENCIL_BIT
    );
    assert_eq!(
        aspect_mask_for_clear(true, 0, true, true),
        VK_IMAGE_ASPECT_DEPTH_BIT
    );
    assert_eq!(
        aspect_mask_for_clear(true, 0xFF, true, true),
        VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT
    );

    assert!(is_layer_picking_geometry(Some(3), Some(1)));
    assert!(!is_layer_picking_geometry(Some(18), Some(1)));
    assert!(!is_layer_picking_geometry(Some(3), Some(6)));
    assert!(!is_layer_picking_geometry(None, Some(1)));

    assert_eq!(select_3d_rt_view_type(true, 32), (ViewType3D::D2Array, 32));
    assert_eq!(select_3d_rt_view_type(false, 32), (ViewType3D::D2, 1));

    // Per-slice 3D LUT planning (ovk_vk_draw.c:453-481):
    // Blend OFF -> instance_count = z + 1, first_instance = base_inst.
    let p_off = plan_3d_slice_draws(1, false, 2, 32, false, false, 0, 10, 32).expect("3d slices");
    assert_eq!(p_off.len(), 32);
    assert_eq!(p_off[0], Slice3dPass { z: 0, first_instance: 10, instance_count: 1 });
    assert_eq!(p_off[5], Slice3dPass { z: 5, first_instance: 10, instance_count: 6 });

    // Blend ON -> instance_count = 1, first_instance = base_inst + z.
    let p_on = plan_3d_slice_draws(1, false, 2, 32, false, false, 1, 10, 16).expect("3d slices");
    assert_eq!(p_on.len(), 16);
    assert_eq!(p_on[5], Slice3dPass { z: 5, first_instance: 15, instance_count: 1 });

    // Non-3D or single-instance returns None.
    assert!(plan_3d_slice_draws(1, false, 1, 1, false, false, 0, 0, 32).is_none());
    assert!(plan_3d_slice_draws(1, true, 2, 32, false, false, 0, 0, 32).is_none());
    assert!(plan_3d_slice_draws(1, false, 2, 32, false, false, 0, 0, 1).is_none());

    // 4-byte aligned command memory block moves up to 8-byte boundary and shrinks length.
    assert_eq!(align_cmd_block_4_to_8(0x1004, 0x100), (0x1008, 0xF8));
    assert_eq!(align_cmd_block_4_to_8(0x1008, 0x100), (0x1008, 0x100));
}

#[test]
fn pipe_enums_keys_and_quad_index_expansion() {
    assert_eq!(nvn_blend_factor_to_vk(5), VK_BLEND_FACTOR_SRC_ALPHA);
    assert_eq!(nvn_blend_factor_to_vk(6), VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA);
    assert_eq!(nvn_blend_op_to_vk(1), VK_BLEND_OP_ADD);
    assert_eq!(nvn_compare_func_to_vk(4), VK_COMPARE_OP_LESS_OR_EQUAL);
    assert_eq!(nvn_stencil_op_to_vk(3), VK_STENCIL_OP_REPLACE);
    assert_eq!(nvn_mode_to_vk_topo(4), VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST);
    assert_eq!(nvn_cull_mode_to_vk(2), VK_CULL_MODE_BACK_BIT);
    assert_eq!(nvn_wrap_to_vk(6), VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT);

    let k1 = GraphicsPipelineKey {
        vs: 1,
        fs: 2,
        rp: 3,
        topology: VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
        cull_mode: 2,
        front_face: VkFrontFace::Clockwise,
        origin_mode: WindowOriginMode::UpperLeft,
        neg_one_to_one: true,
        depth_state: 0x1234,
        blend_enable_mask: 1,
        chmask: 0xFFFF_FFFF,
        blend: [0; kanso_vk::cmd_ir::OVK_MAX_COLOR_TARGETS],
        num_attribs: 1,
        attribs: [7; 16],
        num_streams: 1,
        streams: [32; 8],
    };
    let mut k2 = k1;
    k2.attribs[5] = 999; // beyond num_attribs -> still matches
    assert!(k1.matches(&k2));
    k2.neg_one_to_one = false;
    assert!(!k1.matches(&k2));

    let s1 = SamplerKey { params: Default::default() };
    assert!(s1.matches(&s1));

    assert_eq!(expand_quad_indices_non_indexed(10, 8), vec![10, 11, 12, 10, 12, 13, 14, 15, 16, 14, 16, 17]);
    assert_eq!(expand_quad_indices_u8(&[1, 2, 3, 4], 4), vec![1, 2, 3, 1, 3, 4]);
    assert_eq!(expand_quad_indices_u16(&[5, 6, 7, 8], 4), vec![5, 6, 7, 5, 7, 8]);
    assert_eq!(expand_quad_indices_u32(&[9, 10, 11, 12], 4), vec![9, 10, 11, 9, 11, 12]);
}

#[test]
fn regression_scissor_i32_max_and_quad_wrapping() {
    // UpperLeft unconstrained width (i32::MAX) must clamp cleanly to rt_w - x.
    assert_eq!(
        compute_scissor(true, 100, 100, i32::MAX, 200, 1280, 720, 1.0, 1.0, WindowOriginMode::UpperLeft),
        VkRect2D { x: 100, y: 100, width: 1180, height: 200 }
    );
    // LowerLeft unconstrained height (i32::MAX) must not panic and must clamp <= rt_h.
    let ll = compute_scissor(true, 10, 100, 200, i32::MAX, 1280, 720, 1.0, 1.0, WindowOriginMode::LowerLeft);
    assert_eq!(ll, VkRect2D { x: 10, y: 0, width: 200, height: 620 });
    assert!(ll.y + ll.height as i32 <= 720);

    // Scaled i32::MAX must also clamp safely without overflow.
    let scaled = compute_scissor(true, 50, 50, i32::MAX, i32::MAX, 3840, 2160, 2.0, 2.0, WindowOriginMode::UpperLeft);
    assert_eq!(scaled, VkRect2D { x: 100, y: 100, width: 3740, height: 2060 });

    // Non-indexed quad expansion near u32::MAX wraps cleanly without panic.
    assert_eq!(
        expand_quad_indices_non_indexed(u32::MAX - 1, 4),
        vec![u32::MAX - 1, u32::MAX, 0, u32::MAX - 1, 0, 1]
    );
}

#[test]
fn a_lower_left_draw_to_a_target_that_is_not_the_window_keeps_the_rows_of_the_console() {
    // Only a lower-left origin with a target that is not the window gives the console's rows.
    assert!(console_rows(WindowOriginMode::LowerLeft, false));
    assert!(!console_rows(WindowOriginMode::LowerLeft, true));
    assert!(!console_rows(WindowOriginMode::UpperLeft, false));
    assert!(!console_rows(WindowOriginMode::UpperLeft, true));

    let mk = |rows, swizzle| ViewportInput {
        has_vp: true,
        vp_x: 10.0,
        vp_y: 20.0,
        vp_w: 100.0,
        vp_h: 40.0,
        has_depth_range: false,
        depth_near: 0.0,
        depth_far: 1.0,
        active_w: 200,
        active_h: 120,
        sx: 1.0,
        sy: 1.0,
        origin_mode: WindowOriginMode::LowerLeft,
        flip_y: false,
        swizzle,
        console_rows: rows,
    };
    // The console's rows: the rectangle stays (rows 20..60), clip-space -1 is in its first row.
    let vp = compute_viewport(&mk(true, SWIZZLE_IDENTITY));
    assert_eq!((vp.y, vp.height), (20.0, 40.0));
    // A negative-Y swizzle turns the direction, not the rectangle.
    let vp = compute_viewport(&mk(true, SWIZZLE_NEGATIVE_Y));
    assert_eq!((vp.y, vp.height), (60.0, -40.0));
    // The window: turned as before (rows 60..100 from the other end, +1 at the top).
    let vp = compute_viewport(&mk(false, SWIZZLE_IDENTITY));
    assert_eq!((vp.y, vp.height), (100.0, -40.0));

    // The scissor of a draw with the console's rows does not move; the front face turns.
    let sc = |o| compute_scissor(true, 10, 20, 100, 40, 200, 120, 1.0, 1.0, o);
    assert_eq!(sc(scissor_origin(WindowOriginMode::LowerLeft, true)).y, 20);
    assert_eq!(sc(scissor_origin(WindowOriginMode::LowerLeft, false)).y, 60);
    assert_ne!(compute_front_face(0, true), compute_front_face(0, false));
}
