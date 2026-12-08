use kanso_vk::font5x7::{glyph_columns, FONT_5X7};
use kanso_vk::shaders::{
    k_ovk_fsr1_easu_spv, k_ovk_fsr1_rcas_spv, k_ovk_pixel_sharp_spv, k_ovk_tensor_comp_fs_spv,
    k_ovk_tensor_conv0_spv, k_ovk_tensor_conv56x12_spv, k_ovk_tensor_conv8x4_spv,
    k_ovk_upscale_vs_spv, k_websr_m_3d_fp16, k_websr_m_an_fp16, WEBSR_M_B0_OFF, WEBSR_M_BLAST_OFF,
    WEBSR_M_MID_BASE_OFF, WEBSR_M_MID_BIAS_OFF, WEBSR_M_MID_STRIDE, WEBSR_M_MODEL_BYTES,
    WEBSR_M_MODEL_STRIDE, WEBSR_M_W0_OFF, WEBSR_M_WLAST_OFF,
};
use kanso_vk::spv::{SPV_EXEC_GL_COMPUTE, SPV_EXEC_VERTEX, SPV_MAGIC};
use kanso_vk::toast::{
    draw_rect, draw_text_2x, log_line_color, overlay_blit_rect, rasterize_hud, rasterize_log,
    rasterize_toast, rgba_u32, HudState, LogRing, OverlayBlitRect, ToastQueue, HUD_H, HUD_W,
    LOG_H, LOG_LINES, LOG_W, TOAST_H, TOAST_W,
};
use kanso_vk::trace::{
    dump_shader_name, f32_is_bad, TrPipe, TraceCollector, TraceCpuView, TracePresentAction,
    VK_INDEX_TYPE_UINT16, VK_WHOLE_SIZE,
};

struct MemMapView<'a> {
    data: &'a [u8],
}

impl<'a> TraceCpuView for MemMapView<'a> {
    fn read_mapped(&self, _map_ptr: u64, rel_off: u64, out_len: usize) -> Option<&[u8]> {
        let s = rel_off as usize;
        let e = s.checked_add(out_len)?;
        self.data.get(s..e)
    }
}

#[test]
fn font_and_toast_hud_log_rasterization() {
    assert_eq!(FONT_5X7.len(), 95);
    assert_eq!(glyph_columns(b'\n'), glyph_columns(b'?'));

    let mut fb = vec![0u32; TOAST_W * TOAST_H];
    draw_text_2x(
        &mut fb,
        TOAST_W as i32,
        TOAST_H as i32,
        0,
        0,
        "KANSO",
        0xFFFF_FFFF,
        100,
    );
    assert!(fb.contains(&0xFFFF_FFFF));

    let mut tq = ToastQueue::new();
    tq.show("First", 2, 0);
    tq.show("Compiling shaders...", 5, 1); // preempts current
    let (active, up) = tq.step_frame();
    assert!(up);
    let msg = active.expect("active toast");
    assert_eq!(msg.text, "Compiling shaders...");
    rasterize_toast(&mut fb, &msg);

    let mut hud = HudState::default();
    hud.update(60.0, 16.6, 1280, 720, 3840, 2160);
    assert!(hud.text.contains("60.0 FPS") && hud.text.contains("720p>2160p"));
    let mut hud_fb = vec![0u32; HUD_W * HUD_H];
    rasterize_hud(&mut hud_fb, &hud);
    assert!(hud_fb.iter().any(|&px| px != 0));

    let mut ring = LogRing::new();
    for i in 0..(LOG_LINES + 3) {
        ring.push(&format!("line {i}   \n"));
    }
    let snap = ring.snapshot();
    assert_eq!(snap.len(), LOG_LINES);
    assert_eq!(snap[0], "line 3");
    assert_eq!(log_line_color("vkAllocateMemory OOM"), rgba_u32(248, 113, 113, 255));
    let mut log_fb = vec![0u32; LOG_W * LOG_H];
    rasterize_log(&mut log_fb, &snap);

    assert_eq!(
        overlay_blit_rect(TOAST_W as u32, TOAST_H as u32, 3840, 2160, false, false),
        Some(OverlayBlitRect {
            x: 48,
            y: 48,
            w: 1240,
            h: 96
        })
    );
}

#[test]
fn trace_collector_captures_frame_900_with_bad_float_detection() {
    let mut tc = TraceCollector::new(true);
    assert_eq!(tc.on_present(899), TracePresentAction::None);
    assert!(matches!(
        tc.on_present(900),
        TracePresentAction::Started { cap_idx: 1, frame_num: 900 }
    ));

    assert_eq!(dump_shader_name(3, 2), "spv_003_gs.spv");
    assert!(f32_is_bad(f32::NAN) && f32_is_bad(2.0e6) && !f32_is_bad(1.5));

    // Setup memory, buffers, pipeline, DS, shader
    let mut backing = vec![0u8; 4096];
    // IB at offset 0: indices [0, 1, 2] (u16)
    backing[0..2].copy_from_slice(&0u16.to_le_bytes());
    backing[2..4].copy_from_slice(&1u16.to_le_bytes());
    backing[4..6].copy_from_slice(&2u16.to_le_bytes());
    // VB at offset 64: vertex 0 has NaN at foff=0
    backing[64..68].copy_from_slice(&f32::NAN.to_le_bytes());
    backing[68..72].copy_from_slice(&1.0f32.to_le_bytes());
    backing[72..76].copy_from_slice(&2.0f32.to_le_bytes());
    // UBO at offset 256: 4 floats, one > 1e6
    backing[256..260].copy_from_slice(&2.5e6f32.to_le_bytes());
    backing[260..264].copy_from_slice(&1.0f32.to_le_bytes());
    backing[264..268].copy_from_slice(&2.0f32.to_le_bytes());
    backing[268..272].copy_from_slice(&3.0f32.to_le_bytes());

    tc.alloc_mem(1, 4096, 0);
    tc.map_mem(1, 0, VK_WHOLE_SIZE, 0x1000);
    tc.create_buf(10, 4096, 0xFF);
    tc.bind_buf(10, 1, 0);
    tc.create_shader(50, &[SPV_MAGIC, 0x10500, 0, 10, 0, (3 << 16) | 15, SPV_EXEC_VERTEX, 1]);
    let mut pipe = TrPipe {
        pipe: 99,
        topo: 3,
        vb_cnt: 1,
        va_cnt: 1,
        vs_idx: tc.find_shd_idx(50),
        ..TrPipe::default()
    };
    pipe.vb_stride[0] = 12;
    pipe.va_fmt[0] = 106; // vec3
    tc.create_gfx_pipe(pipe);
    tc.update_ds(77, 0, 6, 10, 256, 64);

    tc.flush_mem(1, 0, 256);
    tc.cmd_bind_pipe(99);
    tc.cmd_bind_ib(10, 0, VK_INDEX_TYPE_UINT16);
    tc.cmd_bind_vb(0, &[10], &[64]);
    tc.cmd_bind_ds(0, &[77], &[]);
    tc.cmd_push_const(0x10, 0, &[0xDEAD_BEEF]);
    tc.cmd_barrier(0x100, 0x200, 1, 0, 0);
    tc.cmd_draw(3, 1, 0, 0);
    let view = MemMapView { data: &backing };
    tc.cmd_draw_indexed(&view, 3, 1, 0, 0, 0);

    let TracePresentAction::Finished { draws, flushes, text, .. } = tc.on_present(901) else {
        panic!("expected Finished");
    };
    assert_eq!(draws, 2);
    assert_eq!(flushes, 1);
    assert!(text.contains("FLUSH #1"));
    assert!(text.contains("DRAW_IDX #2"));
    assert!(text.contains("vb_bad=1"));
    assert!(text.contains("ubo_bad=1"));
    assert!(tc.shds[0].used);
}

#[test]
fn generated_shaders_and_websr_weights_invariants() {
    assert_eq!(WEBSR_M_W0_OFF, 0);
    assert_eq!(WEBSR_M_B0_OFF, 144);
    assert_eq!(WEBSR_M_MID_BASE_OFF, 148);
    assert_eq!(WEBSR_M_MID_STRIDE, 584);
    assert_eq!(WEBSR_M_MID_BIAS_OFF, 576);
    assert_eq!(WEBSR_M_WLAST_OFF, 3652);
    assert_eq!(WEBSR_M_BLAST_OFF, 4676);
    assert_eq!(WEBSR_M_MODEL_STRIDE, 4696);
    assert_eq!(WEBSR_M_MODEL_BYTES, 9392);
    assert_eq!(k_websr_m_3d_fp16.len(), WEBSR_M_MODEL_STRIDE);
    assert_eq!(k_websr_m_an_fp16.len(), WEBSR_M_MODEL_STRIDE);
    assert_eq!(k_websr_m_3d_fp16[0], 0xaf6e);
    assert_eq!(k_websr_m_an_fp16[0], 0xac9e);

    for spv in [
        k_ovk_upscale_vs_spv,
        k_ovk_fsr1_easu_spv,
        k_ovk_fsr1_rcas_spv,
        k_ovk_pixel_sharp_spv,
        k_ovk_tensor_conv0_spv,
        k_ovk_tensor_conv8x4_spv,
        k_ovk_tensor_conv56x12_spv,
        k_ovk_tensor_comp_fs_spv,
    ] {
        assert!(spv.len() >= 5);
        assert_eq!(spv[0], SPV_MAGIC);
    }
    assert_eq!(
        kanso_vk::spv::detect_spv_execution_model(k_ovk_tensor_conv0_spv),
        Some(SPV_EXEC_GL_COMPUTE)
    );
}

#[test]
fn regression_toast_extreme_dims_and_trace_u64_max_offsets() {
    let mut fb = vec![0u32; 16 * 16];
    draw_rect(&mut fb, 16, 16, i32::MAX, 0, 10, 10, 0xFFFF_FFFF);
    assert!(fb.iter().all(|&px| px == 0));

    draw_rect(&mut fb, 16, 16, 0, 0, i32::MAX, i32::MAX, 0xDEAD_BEEF);
    assert!(fb.iter().all(|&px| px == 0xDEAD_BEEF));

    let blit = overlay_blit_rect(u32::MAX, 100, 1920, 1080, false, false)
        .expect("clamped overlay blit");
    assert_eq!(
        blit,
        OverlayBlitRect {
            x: 24,
            y: 24,
            w: 1896,
            h: 100
        }
    );
    assert!(blit.x + blit.w <= 1920);
    assert!(blit.y + blit.h <= 1080);

    // TraceCollector::cmd_draw_indexed must not panic on u64::MAX - 2 offsets.
    let mut tc = TraceCollector::new(true);
    let _ = tc.on_present(900);
    tc.alloc_mem(1, 4096, 0);
    tc.map_mem(1, 0, VK_WHOLE_SIZE, 0x1000);
    tc.create_buf(10, 4096, 0xFF);
    tc.bind_buf(10, 1, 0);
    let mut pipe = TrPipe {
        pipe: 99,
        topo: 3,
        vb_cnt: 1,
        va_cnt: 1,
        ..TrPipe::default()
    };
    pipe.vb_stride[0] = 16;
    pipe.va_fmt[0] = 106;
    tc.create_gfx_pipe(pipe);
    tc.update_ds(77, 0, 8, 10, u64::MAX - 2, 64);

    tc.cmd_bind_pipe(99);
    tc.cmd_bind_ib(10, u64::MAX - 2, VK_INDEX_TYPE_UINT16);
    tc.cmd_bind_vb(0, &[10], &[u64::MAX - 2]);
    tc.cmd_bind_ds(0, &[77], &[u32::MAX]);
    let view = MemMapView { data: &[0u8; 64] };
    tc.cmd_draw_indexed(&view, 6, 1, 4, 10, 0);
    assert!(matches!(
        tc.on_present(901),
        TracePresentAction::Finished { draws: 1, .. }
    ));
}

#[test]
fn the_arm_file_can_ask_for_a_trace_each_n_frames() {
    use kanso_vk::trace::{parse_trace_arm, TraceCollector, TracePresentAction};
    assert_eq!(parse_trace_arm(""), (0, 0));
    assert_eq!(parse_trace_arm("every=1800 count=3\n"), (1800, 3));
    assert_eq!(parse_trace_arm("every=600"), (600, 1));
    assert_eq!(parse_trace_arm("count=4"), (0, 0));

    let mut tc = TraceCollector::with_schedule(true, 1800, 3);
    let mut started = Vec::new();
    for frame in 1..=9000u32 {
        if let TracePresentAction::Started { frame_num, .. } = tc.on_present(frame) {
            started.push(frame_num);
        }
    }
    assert_eq!(started, [1800, 3600, 5400]);

    // Without a schedule the fixed frames stay.
    let mut fixed = TraceCollector::new(true);
    let mut started = Vec::new();
    for frame in 1..=4000u32 {
        if let TracePresentAction::Started { frame_num, .. } = fixed.on_present(frame) {
            started.push(frame_num);
        }
    }
    assert_eq!(started, [900, 2100, 3600]);
}

#[test]
fn a_series_of_frame_pictures_numbers_its_pictures_from_one() {
    use kanso_vk::trace_schedule::series_index;
    // No series: no picture, also not on the frames of the trace's default schedule.
    assert_eq!(series_index(0, 0, 900), None);
    assert_eq!(series_index(0, 5, 60), None);
    // One picture each 600 presents, 3 times.
    assert_eq!(series_index(600, 3, 0), None);
    assert_eq!(series_index(600, 3, 599), None);
    assert_eq!(series_index(600, 3, 600), Some(1));
    assert_eq!(series_index(600, 3, 1200), Some(2));
    assert_eq!(series_index(600, 3, 1800), Some(3));
    assert_eq!(series_index(600, 3, 2400), None);
}
