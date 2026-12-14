use kanso_vk::cmd_ir::{OVK_MAX_IMG_BINDS, OVK_MAX_SEP_TEX, OVK_MAX_TEX_BINDS};
use kanso_vk::nvn_shadow::{NvnTexViewShadow, IDENTITY_SWIZZLE};
use kanso_vk::pass::{
    augment_surface_formats, clamp_swapchain_create, filter_extensions, find_mem_type, image_barrier_masks,
    mask_physical_device_features, nvn_target_to_vk_view_type, patch_reported_surface_caps, pick_nonchunked_type,
    pick_swap_format, plan_tex_slot_view, record_gfx_pipe_diag, resolve_storage_image_handle,
    select_storage_image_view, slot_view_storage_ok, texture_storage_ok, DeviceFeaturePolicy, Extent2D, GfxPipeDiag,
    MemoryTypeInfo, StorageImageHandle, StorageImageViewChoice, SurfaceCaps, SurfaceFormat, SwapchainClampInput,
    TexSlotViewPlan, VkImageViewType, FEATURE_COUNT, FEATURE_GEOMETRY_SHADER, VK_ACCESS_COLOR_ATTACHMENT_READ_BIT,
    VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_SHADER_WRITE_BIT,
    VK_ACCESS_TRANSFER_WRITE_BIT, VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR, VK_FORMAT_B8G8R8A8_UNORM,
    VK_FORMAT_R8G8B8A8_UNORM, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL,
    VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, VK_MEMORY_PROPERTY_HOST_CACHED_BIT, VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
    VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
    VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR, VK_SURFACE_TRANSFORM_INHERIT_BIT_KHR,
};

#[test]
fn swap_format_augmentation_and_extension_filtering() {
    let empty: [SurfaceFormat; 0] = [];
    assert_eq!(pick_swap_format(&empty, 44), 44);

    let fmts = [SurfaceFormat { format: 50, color_space: 0 }];
    assert_eq!(pick_swap_format(&fmts, 44), 50);
    assert_eq!(pick_swap_format(&fmts, 50), 50);

    let aug = augment_surface_formats(&fmts);
    assert_eq!(aug.len(), 3);
    assert_eq!(aug[1].format, VK_FORMAT_R8G8B8A8_UNORM);
    assert_eq!(aug[2].format, VK_FORMAT_B8G8R8A8_UNORM);

    let req = ["VK_KHR_swapchain", "VK_NV_bogus", "VK_EXT_depth_clip_control"];
    let sup = ["VK_EXT_depth_clip_control", "VK_KHR_swapchain"];
    assert_eq!(filter_extensions(&req, &sup, 64), vec!["VK_KHR_swapchain", "VK_EXT_depth_clip_control"]);
    assert_eq!(filter_extensions(&req, &sup, 1), vec!["VK_KHR_swapchain"]);
}

#[test]
fn feature_masking_geometry_shader_and_shader_draw_parameters() {
    let policy = DeviceFeaturePolicy::default();
    assert!(policy.shader_draw_parameters);

    let mut req = [0u32; FEATURE_COUNT];
    let mut sup = [0u32; FEATURE_COUNT];
    req[FEATURE_GEOMETRY_SHADER] = 1;
    sup[FEATURE_GEOMETRY_SHADER] = 1;
    req[10] = 1; // unsupported requested feature
    let res = mask_physical_device_features(&req, &sup);
    assert_eq!(res.masked[FEATURE_GEOMETRY_SHADER], 1);
    assert_eq!(res.masked[10], 0);
    assert_eq!(res.req_mask, (1 << FEATURE_GEOMETRY_SHADER) | (1 << 10));
    assert_eq!(res.drop_mask, 1 << 10);
}

#[test]
fn surface_caps_patching_and_swapchain_clamp() {
    let mut caps = SurfaceCaps {
        min_image_count: 4,
        max_image_count: 0,
        current_extent: Extent2D { width: 1920, height: 1080 },
        min_image_extent: Extent2D { width: 640, height: 360 },
        max_image_extent: Extent2D { width: 3840, height: 2160 },
        supported_transforms: 0,
        current_transform: VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
        supported_composite_alpha: 0,
    };
    patch_reported_surface_caps(&mut caps);
    assert_eq!(caps.min_image_count, 2);
    assert_eq!(caps.max_image_count, 8);
    assert_ne!(caps.supported_transforms & VK_SURFACE_TRANSFORM_INHERIT_BIT_KHR, 0);
    assert_ne!(caps.supported_composite_alpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR, 0);

    let clamped = clamp_swapchain_create(
        &caps,
        &SwapchainClampInput {
            req_extent: Extent2D { width: 1280, height: 720 },
            req_min_images: 2,
            req_composite_alpha: 0x80,
            req_pre_transform: 0x80,
        },
    );
    assert_eq!(clamped.extent, Extent2D { width: 1920, height: 1080 });
    assert_eq!(clamped.min_images, 3);
    assert_eq!(clamped.composite_alpha, VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR);
    assert_eq!(clamped.pre_transform, VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR);
}

#[test]
fn memory_type_selection_barriers_storage_image_and_diag() {
    let types = [
        MemoryTypeInfo { property_flags: VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, heap_index: 0 },
        MemoryTypeInfo {
            property_flags: VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT
                | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT
                | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT
                | VK_MEMORY_PROPERTY_HOST_CACHED_BIT,
            heap_index: 0,
        },
        MemoryTypeInfo {
            property_flags: VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT
                | VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT
                | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
            heap_index: 0,
        },
    ];
    assert_eq!(find_mem_type(&types, 0b111, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT), 0);
    // >8 MiB nonchunked type prefers WC-coherent (index 2, non-cached) on same heap.
    assert_eq!(pick_nonchunked_type(&types, 0), 2);

    let m = image_barrier_masks(VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    assert_eq!(m.src_stage, VK_PIPELINE_STAGE_TRANSFER_BIT);
    assert_eq!(m.src_access, VK_ACCESS_TRANSFER_WRITE_BIT);
    assert_eq!(m.dst_stage, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT);
    assert_eq!(m.dst_access, VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT);

    let gm = image_barrier_masks(VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL);
    assert_ne!(gm.dst_stage & VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, 0);
    assert_eq!(gm.dst_access, VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT);
    assert_eq!(gm.src_access, VK_ACCESS_SHADER_READ_BIT);
    assert_ne!(gm.src_stage & VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT, 0);

    let mut img_b = [false; OVK_MAX_IMG_BINDS];
    let mut img_h = [0u64; OVK_MAX_IMG_BINDS];
    let mut sep_b = [false; OVK_MAX_SEP_TEX];
    let mut sep_h = [0u64; OVK_MAX_SEP_TEX];
    let mut tex_b = [false; OVK_MAX_TEX_BINDS];
    let mut tex_h = [0u64; OVK_MAX_TEX_BINDS];
    tex_b[1] = true;
    tex_h[1] = 100;
    assert_eq!(
        resolve_storage_image_handle(1, &img_b, &img_h, &sep_b, &sep_h, &tex_b, &tex_h),
        Some(StorageImageHandle::CombinedTex(100))
    );
    sep_b[1] = true;
    sep_h[1] = 200;
    assert_eq!(
        resolve_storage_image_handle(1, &img_b, &img_h, &sep_b, &sep_h, &tex_b, &tex_h),
        Some(StorageImageHandle::SeparateTex(200))
    );
    img_b[1] = true;
    img_h[1] = 300;
    assert_eq!(
        resolve_storage_image_handle(1, &img_b, &img_h, &sep_b, &sep_h, &tex_b, &tex_h),
        Some(StorageImageHandle::Image(300))
    );

    sep_b[127] = true;
    sep_h[127] = 1200;
    assert_eq!(
        resolve_storage_image_handle(127, &img_b, &img_h, &sep_b, &sep_h, &tex_b, &tex_h),
        Some(StorageImageHandle::SeparateTex(1200))
    );
    tex_b[63] = true;
    tex_h[63] = 630;
    assert_eq!(
        resolve_storage_image_handle(63, &img_b, &img_h, &sep_b, &sep_h, &tex_b, &tex_h),
        Some(StorageImageHandle::CombinedTex(630))
    );
    img_b[31] = true;
    img_h[31] = 310;
    assert_eq!(
        resolve_storage_image_handle(31, &img_b, &img_h, &sep_b, &sep_h, &tex_b, &tex_h),
        Some(StorageImageHandle::Image(310))
    );

    let mut diag = GfxPipeDiag::default();
    record_gfx_pipe_diag(&mut diag, 3, true, &[12, 15], &[103, 106]);
    assert_eq!(diag.topo_mask, 1 << 3);
    assert_eq!(diag.geom_pipes, 1);
    assert_eq!(diag.unaligned_strides, 1);
    assert_ne!(diag.va_hi, 0);
}

#[test]
fn regression_find_mem_type_33_entries_and_storage_view_rules() {
    // 33 memory types must not panic on `1u32 << 32`.
    let mut many = [MemoryTypeInfo::default(); 33];
    many[31].property_flags = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
    assert_eq!(find_mem_type(&many, 0, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT), 0);
    assert_eq!(find_mem_type(&many, 1u32 << 31, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT), 31);

    // Storage texture eligibility (`ovk_vk_tex.c:116-121`).
    assert!(texture_storage_ok(false, false, false, true));
    assert!(!texture_storage_ok(true, false, false, true));
    assert!(!texture_storage_ok(false, true, false, true));
    assert!(!texture_storage_ok(false, false, true, true));
    assert!(!texture_storage_ok(false, false, false, false));

    // Slot view storage eligibility requires identity swizzle [2,3,4,5] (`ovk_vk_tex.c:290-296`).
    assert!(slot_view_storage_ok(true, IDENTITY_SWIZZLE, false, false, false, true));
    assert!(!slot_view_storage_ok(true, [2, 3, 4, 1], false, false, false, true));
    assert!(!slot_view_storage_ok(false, IDENTITY_SWIZZLE, false, false, false, true));

    // Non-3D view (e.g. 2D or 2DArray) of a 3D texture (target=2, depth=32, layers=1) uses max_ly = depth!
    let mut v2d = NvnTexViewShadow::default();
    v2d.set_target(4); // 2D_ARRAY
    let plan_2d_of_3d = plan_tex_slot_view(2, 32, 4, 1, IDENTITY_SWIZZLE, 0, false, false, false, true, &v2d, true);
    assert_eq!(
        plan_2d_of_3d,
        TexSlotViewPlan {
            view_type: VkImageViewType::D2Array,
            base_mip_level: 0,
            level_count: 4,
            base_array_layer: 0,
            layer_count: 32,
            swizzle: IDENTITY_SWIZZLE,
            depth_stencil_mode: 0,
            storage_ok: true,
        }
    );

    // 3D view of a 3D texture uses layers (1), and custom swizzle disables slot storage_ok.
    let mut v3d_swiz = NvnTexViewShadow::default();
    v3d_swiz.set_swizzle([5, 4, 3, 2]);
    let plan_3d = plan_tex_slot_view(2, 32, 1, 1, IDENTITY_SWIZZLE, 0, false, false, false, true, &v3d_swiz, true);
    assert_eq!(plan_3d.view_type, nvn_target_to_vk_view_type(2));
    assert_eq!(plan_3d.layer_count, 1);
    assert!(!plan_3d.storage_ok);

    // Storage image descriptor view selection (`ovk_vk_draw.c:297-300`).
    assert_eq!(select_storage_image_view(true, true, false, true, true, true), StorageImageViewChoice::SlotView);
    assert_eq!(select_storage_image_view(true, true, false, true, true, false), StorageImageViewChoice::BaseTexView);
    assert_eq!(select_storage_image_view(true, false, false, false, false, false), StorageImageViewChoice::Dummy);
    assert_eq!(select_storage_image_view(true, true, true, false, false, false), StorageImageViewChoice::Dummy);
}

#[test]
fn plan_tex_slot_view_zero_ranges_and_cube_clamping() {
    let mut v_cube = NvnTexViewShadow::default();
    v_cube.set_target(8);
    v_cube.set_layers(0, 0);
    v_cube.set_levels(1, 0);
    let plan_cube = plan_tex_slot_view(4, 1, 8, 6, IDENTITY_SWIZZLE, 0, false, false, true, false, &v_cube, false);
    assert_eq!(plan_cube.view_type, VkImageViewType::Cube);
    assert_eq!(plan_cube.base_mip_level, 1);
    assert_eq!(plan_cube.level_count, 7);
    assert_eq!(plan_cube.base_array_layer, 0);
    assert_eq!(plan_cube.layer_count, 6);

    let mut v_cube_clamp = NvnTexViewShadow::default();
    v_cube_clamp.set_target(8);
    let plan_cube_12 =
        plan_tex_slot_view(4, 1, 1, 12, IDENTITY_SWIZZLE, 0, false, false, true, false, &v_cube_clamp, false);
    assert_eq!(plan_cube_12.view_type, VkImageViewType::Cube);
    assert_eq!(plan_cube_12.layer_count, 6);

    let mut v_cube_arr = NvnTexViewShadow::default();
    v_cube_arr.set_target(9);
    let plan_cube_arr_14 =
        plan_tex_slot_view(4, 1, 1, 14, IDENTITY_SWIZZLE, 0, false, false, true, false, &v_cube_arr, false);
    assert_eq!(plan_cube_arr_14.view_type, VkImageViewType::CubeArray);
    assert_eq!(plan_cube_arr_14.layer_count, 12);
}

#[test]
fn a_switch1_game_is_told_the_window_of_its_operation_mode_and_gets_scaled_to_the_screen() {
    use kanso_vk::pass::report_switch1_surface_extent;
    // What the driver reports for the console's screen.
    let real = SurfaceCaps {
        min_image_count: 3,
        max_image_count: 3,
        current_extent: Extent2D { width: 1920, height: 1080 },
        min_image_extent: Extent2D { width: 1920, height: 1080 },
        max_image_extent: Extent2D { width: 1920, height: 1080 },
        supported_transforms: 1,
        current_transform: 1,
        supported_composite_alpha: 1,
    };
    let mut told = real;
    report_switch1_surface_extent(&mut told, false);
    assert_eq!(told.current_extent, Extent2D { width: 1280, height: 720 });
    assert_eq!(told.min_image_extent, told.current_extent);
    assert_eq!(told.max_image_extent, told.current_extent);

    // The game asks for a swapchain of the size it was told; the real one keeps the size of the screen, so
    // the two differ and the loader scales.
    let clamped = clamp_swapchain_create(
        &real,
        &SwapchainClampInput {
            req_extent: told.current_extent,
            req_min_images: 2,
            req_composite_alpha: 1,
            req_pre_transform: 1,
        },
    );
    assert_eq!(clamped.extent, Extent2D { width: 1920, height: 1080 });
    assert_ne!(clamped.extent, told.current_extent);

    let mut docked = real;
    report_switch1_surface_extent(&mut docked, true);
    assert_eq!(docked.current_extent, Extent2D { width: 1920, height: 1080 });
}
