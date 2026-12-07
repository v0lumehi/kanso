use core::mem::{offset_of, size_of};
use kanso_vk::bitpack::{
    adjust_sep_samp_handle, adjust_sep_tex_handle, adjust_tex_handle, decode_tex_handle,
    encode_sep_samp_handle, encode_sep_tex_handle, encode_tex_handle, ovk_pack32, ovk_pack64,
    ovk_unpack32, ovk_unpack64,
};
use kanso_vk::cmd_ir::{
    chunk_ubo_updates, decode_rec_handle, make_counter_report, make_rec_handle,
    map_nvn_stage_slot, OvkCmd, OvkReplayState, NVN_STAGE_BIT_COMPUTE, NVN_STAGE_BIT_FRAGMENT,
    NVN_STAGE_BIT_GEOMETRY, NVN_STAGE_BIT_VERTEX, OVK_COUNTER_REPORT_BYTES, OVK_MAX_IMG_BINDS,
    OVK_MAX_SEP_SAMP, OVK_MAX_SEP_TEX, OVK_MAX_TEX_BINDS, OVK_UBO_UPDATE_CHUNK_BYTES,
};
use kanso_vk::nvn_shadow::{
    register_fast_clear_color_supported, register_fast_clear_depth_supported,
    resolve_cpu_ptr_range, texture_raw_storage_class, texture_storage_class, zcull_storage_size,
    zcull_storage_size_for_desc, NvGraphicsMemoryInfo, NvnBufBuilderShadow, NvnBufferInline,
    NvnCopyRegion, NvnSamplerBuilderShadow, NvnSamplerParams, NvnSamplerShadow,
    NvnTexBuilderShadow, NvnTexViewShadow, PoolCpuRange, ResolvedCpuRange, IDENTITY_SWIZZLE,
    OVK_BUF_MAGIC, OVK_SAMPLER_MAGIC,
};
use kanso_vk::origin::SWIZZLE_NEGATIVE_Y;

#[test]
fn bitpack_64_and_32_roundtrip_and_bounds() {
    let mut w64 = 0u64;
    w64 = ovk_pack64(w64, 3, 7, 0x55);
    w64 = ovk_pack64(w64, 10, 7, 0x2A);
    assert_eq!(ovk_unpack64(w64, 3, 7), 0x55);
    assert_eq!(ovk_unpack64(w64, 10, 7), 0x2A);
    assert_eq!(ovk_pack64(w64, 64, 4, 1), w64);
    assert_eq!(ovk_unpack64(w64, 64, 4), 0);

    let mut w32 = 0u32;
    w32 = ovk_pack32(w32, 0, 8, 0xAB);
    w32 = ovk_pack32(w32, 8, 19, 0x12345);
    w32 = ovk_pack32(w32, 27, 5, 17);
    assert_eq!(ovk_unpack32(w32, 0, 8), 0xAB);
    assert_eq!(ovk_unpack32(w32, 8, 19), 0x12345);
    assert_eq!(ovk_unpack32(w32, 27, 5), 17);
    assert_eq!(ovk_pack32(w32, 32, 4, 1), w32);
    assert_eq!(ovk_unpack32(w32, 32, 4), 0);
}

#[test]
fn handle_encoding_adjustment_and_decoding() {
    let raw = encode_tex_handle(42, 7);
    assert_eq!(raw, 42 | (7 << 20));
    let adjusted = adjust_tex_handle(100, 10, raw);
    assert_eq!(decode_tex_handle(adjusted), (142, 17));

    assert_eq!(adjust_sep_tex_handle(50, encode_sep_tex_handle(12)), 62);
    assert_eq!(adjust_sep_samp_handle(20, encode_sep_samp_handle(5)), 25);
}

#[test]
fn nvn_buffer_inline_48b_layout_and_live_ring_mutation() {
    assert_eq!(size_of::<NvnBufferInline>(), 0x30);
    assert_eq!(offset_of!(NvnBufferInline, magic), 0x00);
    assert_eq!(offset_of!(NvnBufferInline, pool_obj), 0x08);
    assert_eq!(offset_of!(NvnBufferInline, gpu_addr), 0x10);
    assert_eq!(offset_of!(NvnBufferInline, offset), 0x18);
    assert_eq!(offset_of!(NvnBufferInline, size), 0x20);

    let mut b = NvnBufBuilderShadow {
        device: 0xDEAD_BEEF,
        pool: 0x1000,
        offset: 0x200,
        size: 0x400,
    };
    b.set_defaults();
    assert_eq!(b.device, 0xDEAD_BEEF);
    assert_eq!(b.pool, 0);
    assert_eq!(b.offset, 0);
    assert_eq!(b.size, 0);

    let mut buf = NvnBufferInline::default();
    buf.init(0x2000, 0x1_0000_0000, 0x100, 0x800);
    assert!(buf.is_valid());
    assert_eq!(buf.magic, OVK_BUF_MAGIC);
    assert_eq!(buf.gpu_address(), 0x1_0000_0100);
    assert_eq!(buf.pool(), 0x2000);
    assert_eq!(buf.offset(), 0x100);
    assert_eq!(buf.size(), 0x800);

    // Simulate guest ring allocator mutating +0x18/+0x20 directly.
    buf.offset = 0x300;
    buf.size = 0x1000;
    assert_eq!(buf.gpu_address(), 0x1_0000_0300);
    assert_eq!(buf.size(), 0x1000);

    buf.finalize();
    assert!(!buf.is_valid());
    assert_eq!(buf.gpu_address(), 0);
}

#[test]
fn tex_builder_defaults_packaged_layout_zcull_and_fast_clear() {
    let mut tb = NvnTexBuilderShadow {
        device: 0xCAFE_BABE,
        width: 512,
        height: 256,
        ..NvnTexBuilderShadow::default()
    };
    tb.set_packaged_layout(Some(4));
    assert_eq!(tb.has_packaged_layout, 1);
    assert_eq!(tb.packaged_block, 4);

    // Passing None must clear packaged layout (Octopath fix).
    tb.set_packaged_layout(None);
    assert_eq!(tb.has_packaged_layout, 0);
    assert_eq!(tb.packaged_block, 0);

    tb.set_defaults();
    assert_eq!(tb.device, 0xCAFE_BABE);
    assert_eq!(tb.width, 1);
    assert_eq!(tb.height, 1);
    assert_eq!(tb.depth, 1);
    assert_eq!(tb.levels, 1);
    assert_eq!(tb.target, 1);
    assert_eq!(tb.format, 0x25);
    assert_eq!(tb.swizzle, IDENTITY_SWIZZLE);

    assert_eq!(zcull_storage_size(0, 0, 1), 0x100);
    assert_eq!(zcull_storage_size(32, 32, 1), 0x100);
    // 1280x720 -> 40 * 23 = 920 tiles -> 7360 bytes -> aligned up to 256 = 7424 (0x1D00).
    assert_eq!(zcull_storage_size(1280, 720, 1), 0x1D00);
    let mut desc = tb.to_ovk_tex_desc();
    desc.width = 1920;
    desc.height = 1080;
    desc.depth = 1;
    // 60 * 34 = 2040 tiles -> 16320 -> 16384 (0x4000).
    assert_eq!(zcull_storage_size_for_desc(&desc), 0x4000);

    assert_eq!(texture_storage_class(), 0);
    assert_eq!(texture_raw_storage_class(), 1);
    assert!(register_fast_clear_color_supported());
    assert!(register_fast_clear_depth_supported());
}

#[test]
fn shadow_struct_sizes_and_view_compare() {
    assert_eq!(size_of::<NvnTexViewShadow>(), 16);
    assert_eq!(size_of::<NvnSamplerParams>(), 40);
    assert_eq!(size_of::<NvnCopyRegion>(), 24);
    assert_eq!(size_of::<NvGraphicsMemoryInfo>(), 32);

    let mut v1 = NvnTexViewShadow::default();
    let mut v2 = NvnTexViewShadow::default();
    v1.set_levels(1, 3);
    v2.set_levels(1, 3);
    assert!(v1.compare(&v2));
    v2.set_swizzle([2, 3, 4, 5]);
    assert!(!v1.compare(&v2));

    let mut sb = NvnSamplerBuilderShadow::default();
    sb.set_defaults();
    let mut s = NvnSamplerShadow::default();
    s.init(&sb);
    assert_eq!(s.magic, OVK_SAMPLER_MAGIC);
    assert_eq!(s.params.lod_max, 1000.0);
    s.finalize();
    assert_eq!(s.magic, 0);
}

#[test]
fn resolve_cpu_ptr_range_handles_physical_vmap_and_direct() {
    let pools = [PoolCpuRange {
        gpu_addr: 0x1_0000_0000,
        size: 0x4000,
        storage_cpu: 0xAAAA_0000,
    }];
    assert_eq!(resolve_cpu_ptr_range(0, &pools, |_| None), None);
    assert_eq!(
        resolve_cpu_ptr_range(0x1_0000_1234, &pools, |_| None),
        Some(ResolvedCpuRange::PhysicalPool {
            cpu_addr: 0xAAAA_1234,
            avail: 0x4000 - 0x1234
        })
    );
    assert_eq!(
        resolve_cpu_ptr_range(0x2_0000_0000, &pools, |a| Some((a + 0x100, 512))),
        Some(ResolvedCpuRange::VirtualMap {
            cpu_addr: 0x2_0000_0100,
            avail: 512
        })
    );
    assert_eq!(
        resolve_cpu_ptr_range(0x0200_0000, &pools, |_| None),
        Some(ResolvedCpuRange::DirectGuest {
            cpu_addr: 0x0200_0000,
            avail: 0x10_0000
        })
    );
}

#[test]
fn cmd_ir_compute_stage_ubo_chunks_and_replay_state() {
    assert_eq!(map_nvn_stage_slot(0), Some(0));
    assert_eq!(map_nvn_stage_slot(1), Some(1));
    assert_eq!(map_nvn_stage_slot(5), Some(2));
    assert_eq!(map_nvn_stage_slot(2), Some(3));
    assert_eq!(map_nvn_stage_slot(3), None);

    let h = make_rec_handle(77);
    assert_eq!(decode_rec_handle(h), Some(77));
    assert_eq!(decode_rec_handle(0x1234), None);

    assert_eq!(OVK_COUNTER_REPORT_BYTES, 16);
    assert_eq!(make_counter_report(0xABCD_1234), [1, 0xABCD_1234]);

    let payload = [0x5Au8; 150];
    let chunks = chunk_ubo_updates(0x5000, 16, &payload);
    assert_eq!(chunks.len(), 3);
    assert!(matches!(
        chunks[0],
        OvkCmd::UpdateUbo {
            dst_addr: 0x5010,
            size: 64,
            ..
        }
    ));
    assert!(matches!(
        chunks[2],
        OvkCmd::UpdateUbo {
            dst_addr: 0x5090,
            size: 22,
            ..
        }
    ));
    assert_eq!(OVK_UBO_UPDATE_CHUNK_BYTES, 64);

    let mut st = OvkReplayState::new();
    st.apply_state_cmd(&OvkCmd::BindProgram {
        prog: 0x1111,
        stages: NVN_STAGE_BIT_VERTEX | NVN_STAGE_BIT_GEOMETRY | NVN_STAGE_BIT_FRAGMENT,
    });
    assert_eq!(st.prog_vs, 0x1111);
    assert_eq!(st.prog_gs, 0x1111);
    assert_eq!(st.prog_fs, 0x1111);
    assert_eq!(st.prog_cs, 0);

    st.apply_state_cmd(&OvkCmd::BindProgram {
        prog: 0x2222,
        stages: NVN_STAGE_BIT_COMPUTE,
    });
    assert_eq!(st.prog_cs, 0x2222);

    st.apply_state_cmd(&OvkCmd::BindImg {
        stage: 2,
        slot: 3,
        handle: 0x999,
    });
    assert!(st.img_bound[2][3]);
    assert_eq!(st.img_handle[2][3], 0x999);

    st.apply_state_cmd(&OvkCmd::SetViewportSwizzles {
        first: 0,
        swizzle: SWIZZLE_NEGATIVE_Y,
    });
    assert_eq!(st.vp_swizzle, SWIZZLE_NEGATIVE_Y);

    let vs_slot = map_nvn_stage_slot(0).expect("VS slot");
    let gs_slot = map_nvn_stage_slot(2).expect("GS slot");
    assert_ne!(vs_slot, gs_slot);
    st.apply_state_cmd(&OvkCmd::BindUbo {
        stage: vs_slot,
        slot: 0,
        addr: 0x1000,
        size: 0x100,
    });
    st.apply_state_cmd(&OvkCmd::BindUbo {
        stage: gs_slot,
        slot: 0,
        addr: 0x2000,
        size: 0x200,
    });
    assert_eq!(st.ubo_addr[vs_slot][0], 0x1000);
    assert_eq!(st.ubo_addr[gs_slot][0], 0x2000);
}

#[test]
fn replay_state_raised_limits_and_new_pipeline_render_state_cmds() {
    assert_eq!(OVK_MAX_TEX_BINDS, 64);
    assert_eq!(OVK_MAX_SEP_TEX, 128);
    assert_eq!(OVK_MAX_SEP_SAMP, 128);
    assert_eq!(OVK_MAX_IMG_BINDS, 32);

    let mut st = Box::new(OvkReplayState::new());
    assert!(st.render_enable);
    assert!(!st.rasterizer_discard);
    assert!(!st.depth_clamp);
    assert!(!st.prim_restart);
    assert_eq!(st.depth_bias_factor, 0.0);
    assert_eq!(st.depth_bias_units, 0.0);
    assert_eq!(st.depth_bias_clamp, 0.0);

    st.apply_state_cmd(&OvkCmd::BindSepTex {
        stage: 1,
        slot: 127,
        handle: 0x1234,
    });
    st.apply_state_cmd(&OvkCmd::BindSepSamp {
        stage: 1,
        slot: 127,
        handle: 0x5678,
    });
    st.apply_state_cmd(&OvkCmd::BindTex {
        stage: 0,
        slot: 63,
        handle: 0x9ABC,
    });
    st.apply_state_cmd(&OvkCmd::BindImg {
        stage: 2,
        slot: 31,
        handle: 0xDEF0,
    });
    assert!(st.sep_tex_bound[1][127]);
    assert_eq!(st.sep_tex_handle[1][127], 0x1234);
    assert!(st.sep_samp_bound[1][127]);
    assert_eq!(st.sep_samp_handle[1][127], 0x5678);
    assert!(st.tex_bound[0][63]);
    assert_eq!(st.tex_handle[0][63], 0x9ABC);
    assert!(st.img_bound[2][31]);
    assert_eq!(st.img_handle[2][31], 0xDEF0);

    st.apply_state_cmd(&OvkCmd::SetRenderEnable { enable: false });
    st.apply_state_cmd(&OvkCmd::SetRasterizerDiscard { discard: true });
    st.apply_state_cmd(&OvkCmd::SetDepthClamp { enable: true });
    st.apply_state_cmd(&OvkCmd::SetPolygonOffsetClamp {
        factor: 1.5,
        units: 2.0,
        clamp: 0.25,
    });
    st.apply_state_cmd(&OvkCmd::SetPrimitiveRestart {
        enable: true,
        index: -1,
    });
    assert!(!st.render_enable);
    assert!(st.rasterizer_discard);
    assert!(st.depth_clamp);
    assert!(st.prim_restart);
    assert_eq!(st.depth_bias_factor, 1.5);
    assert_eq!(st.depth_bias_units, 2.0);
    assert_eq!(st.depth_bias_clamp, 0.25);

    st.reset();
    assert!(st.render_enable);
    assert!(!st.rasterizer_discard);
    assert!(!st.depth_clamp);
    assert!(!st.prim_restart);
    assert_eq!(st.depth_bias_factor, 0.0);
    assert!(!st.sep_tex_bound[1][127]);
    assert!(!st.sep_samp_bound[1][127]);
}
