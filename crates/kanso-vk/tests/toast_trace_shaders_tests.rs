use kanso_vk::font5x7::{glyph_columns, FONT_5X7};
use kanso_vk::shaders::{
    k_hmma_2x_3d_fp16, k_hmma_2x_an_fp16, k_ovk_fsr1_easu_spv, k_ovk_fsr1_rcas_spv, k_ovk_pixel_sharp_spv,
    k_ovk_tensor_comp_fs_spv, k_ovk_tensor_hmma_spv, k_ovk_upscale_vs_spv, HMMA_B1_OFF, HMMA_B2_OFF, HMMA_B3_OFF,
    HMMA_MODEL_BYTES, HMMA_MODEL_STRIDE, HMMA_W1_OFF, HMMA_W2_OFF, HMMA_W3_OFF,
};
use kanso_vk::spv::{SPV_EXEC_GL_COMPUTE, SPV_EXEC_VERTEX, SPV_MAGIC};
use kanso_vk::toast::{
    draw_rect, draw_text_2x, log_line_color, overlay_blit_rect, rasterize_hud, rasterize_log, rasterize_toast,
    rgba_u32, HudState, LogRing, OverlayBlitRect, ToastQueue, HUD_H, HUD_W, LOG_H, LOG_LINES, LOG_W, TOAST_H, TOAST_W,
};
use kanso_vk::trace::{
    dump_shader_name, f32_is_bad, TrPipe, TraceCollector, TraceCpuView, TracePresentAction, VK_INDEX_TYPE_UINT16,
    VK_WHOLE_SIZE,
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
    draw_text_2x(&mut fb, TOAST_W as i32, TOAST_H as i32, 0, 0, "KANSO", 0xFFFF_FFFF, 100);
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
        Some(OverlayBlitRect { x: 48, y: 48, w: 1240, h: 96 })
    );
}

#[test]
fn trace_collector_captures_frame_900_with_bad_float_detection() {
    let mut tc = TraceCollector::new(true);
    assert_eq!(tc.on_present(899), TracePresentAction::None);
    assert!(matches!(tc.on_present(900), TracePresentAction::Started { cap_idx: 1, frame_num: 900 }));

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
    let mut pipe = TrPipe { pipe: 99, topo: 3, vb_cnt: 1, va_cnt: 1, vs_idx: tc.find_shd_idx(50), ..TrPipe::default() };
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
fn generated_shaders_and_hmma_weights_invariants() {
    assert_eq!(HMMA_W1_OFF, 0);
    assert_eq!(HMMA_B1_OFF, 1280);
    assert_eq!(HMMA_W2_OFF, 1296);
    assert_eq!(HMMA_B2_OFF, 1808);
    assert_eq!(HMMA_W3_OFF, 1824);
    assert_eq!(HMMA_B3_OFF, 2848);
    assert_eq!(HMMA_MODEL_STRIDE, 2864);
    assert_eq!(HMMA_MODEL_BYTES, 5728);
    assert_eq!(k_hmma_2x_3d_fp16.len(), HMMA_MODEL_STRIDE);
    assert_eq!(k_hmma_2x_an_fp16.len(), HMMA_MODEL_STRIDE);
    for &b in k_hmma_2x_3d_fp16.iter().chain(k_hmma_2x_an_fp16.iter()) {
        assert_ne!(b & 0x7C00, 0x7C00, "unexpected Inf/NaN FP16 weight 0x{b:04x}");
    }

    for spv in [
        k_ovk_upscale_vs_spv,
        k_ovk_fsr1_easu_spv,
        k_ovk_fsr1_rcas_spv,
        k_ovk_pixel_sharp_spv,
        k_ovk_tensor_hmma_spv,
        k_ovk_tensor_comp_fs_spv,
    ] {
        assert!(spv.len() >= 5);
        assert_eq!(spv[0], SPV_MAGIC);
    }
    assert_eq!(kanso_vk::spv::detect_spv_execution_model(k_ovk_tensor_hmma_spv), Some(SPV_EXEC_GL_COMPUTE));
}

#[test]
fn hmma_sr_2x_im2col_tile_matches_direct_forward_pass() {
    fn f16_to_f32(bits: u16) -> f32 {
        let sign = ((bits & 0x8000) as u32) << 16;
        let exp = (bits >> 10) & 0x1F;
        let mant = (bits & 0x03FF) as u32;
        if exp == 0 {
            if mant == 0 {
                return f32::from_bits(sign);
            }
            let mut m = mant;
            let mut e = -14i32;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            return f32::from_bits(sign | (((e + 127) as u32) << 23) | (m << 13));
        }
        if exp == 31 {
            return f32::from_bits(sign | 0x7F80_0000 | (mant << 13));
        }
        f32::from_bits(sign | (((exp as u32) + 112) << 23) | (mant << 13))
    }

    let w_f32: Vec<f32> = k_hmma_2x_3d_fp16.iter().map(|&b| f16_to_f32(b)).collect();
    let (cw, ch) = (32usize, 24usize);
    let mut img = vec![[0.0f32; 3]; cw * ch];
    for y in 0..ch {
        for x in 0..cw {
            img[y * cw + x] = [
                ((x * 13 + y * 7) % 97) as f32 / 96.0,
                ((x * 5 + y * 19) % 89) as f32 / 88.0,
                ((x * 23 + y * 3) % 83) as f32 / 82.0,
            ];
        }
    }

    let mut direct_out = vec![[0.0f32; 3]; (cw * 2) * (ch * 2)];
    let mut shader_out = vec![[0.0f32; 3]; (cw * 2) * (ch * 2)];
    let get_px = |x: isize, y: isize| -> [f32; 3] {
        img[y.clamp(0, ch as isize - 1) as usize * cw + x.clamp(0, cw as isize - 1) as usize]
    };

    // 1. Direct 5x5 -> L1 -> L2 -> L3 skip + bilinear ref
    for y in 0..ch {
        for x in 0..cw {
            let mut h1 = [0.0f32; 16];
            h1.copy_from_slice(&w_f32[HMMA_B1_OFF..HMMA_B1_OFF + 16]);
            for dy in 0..5isize {
                for dx in 0..5isize {
                    let p = get_px(x as isize + dx - 2, y as isize + dy - 2);
                    for c in 0..3 {
                        let k = (dy as usize) * 16 + (dx as usize) * 3 + c;
                        for n in 0..16 {
                            h1[n] += p[c] * w_f32[HMMA_W1_OFF + k * 16 + n];
                        }
                    }
                }
            }
            let mut l1p = [0.0f32; 16];
            let mut l1n = [0.0f32; 16];
            for i in 0..16 {
                l1p[i] = h1[i].max(0.0);
                l1n[i] = (-h1[i]).max(0.0);
            }
            let mut h2 = [0.0f32; 16];
            h2.copy_from_slice(&w_f32[HMMA_B2_OFF..HMMA_B2_OFF + 16]);
            for k in 0..16 {
                for n in 0..16 {
                    h2[n] += l1p[k] * w_f32[HMMA_W2_OFF + k * 16 + n];
                    h2[n] += l1n[k] * w_f32[HMMA_W2_OFF + (16 + k) * 16 + n];
                }
            }
            let mut out = [0.0f32; 12];
            out.copy_from_slice(&w_f32[HMMA_B3_OFF..HMMA_B3_OFF + 12]);
            for k in 0..16 {
                let l2p = h2[k].max(0.0);
                let l2n = (-h2[k]).max(0.0);
                for n in 0..12 {
                    out[n] += l1p[k] * w_f32[HMMA_W3_OFF + k * 16 + n];
                    out[n] += l1n[k] * w_f32[HMMA_W3_OFF + (16 + k) * 16 + n];
                    out[n] += l2p * w_f32[HMMA_W3_OFF + (32 + k) * 16 + n];
                    out[n] += l2n * w_f32[HMMA_W3_OFF + (48 + k) * 16 + n];
                }
            }
            let c00 = get_px(x as isize, y as isize);
            for oy in 0..2isize {
                let dy_off = if oy == 0 { -1 } else { 1 };
                let cv = get_px(x as isize, y as isize + dy_off);
                for ox in 0..2isize {
                    let dx_off = if ox == 0 { -1 } else { 1 };
                    let ch_n = get_px(x as isize + dx_off, y as isize);
                    let cd_n = get_px(x as isize + dx_off, y as isize + dy_off);
                    let c_idx = (oy * 2 + ox) as usize;
                    let mut rgb = [0.0f32; 3];
                    for ch_i in 0..3 {
                        let base = 0.5625 * c00[ch_i] + 0.1875 * (ch_n[ch_i] + cv[ch_i]) + 0.0625 * cd_n[ch_i];
                        rgb[ch_i] = (base + out[ch_i * 4 + c_idx]).clamp(0.0, 1.0);
                    }
                    direct_out[(y * 2 + oy as usize) * (cw * 2) + (x * 2 + ox as usize)] = rgb;
                }
            }
        }
    }

    // 2. 16x16 tiled shader simulation using dy-chunked im2col + 20x20 s_rgb
    for ty in 0..ch.div_ceil(16) {
        for tx in 0..cw.div_ceil(16) {
            let tile_x = (tx * 16) as isize;
            let tile_y = (ty * 16) as isize;
            let mut s_rgb = vec![[0.0f32; 3]; 20 * 20];
            for py in 0..20usize {
                for px in 0..20usize {
                    s_rgb[py * 20 + px] = get_px(tile_x + px as isize - 2, tile_y + py as isize - 2);
                }
            }
            for sg in 0..4usize {
                let row0 = sg * 4;
                let mut acc = [[[0.0f32; 16]; 16]; 4];
                for r in 0..4 {
                    for m in 0..16 {
                        acc[r][m].copy_from_slice(&w_f32[HMMA_B1_OFF..HMMA_B1_OFF + 16]);
                    }
                }
                for sy in 0..8usize {
                    let mut im2col = [[0.0f32; 16]; 16];
                    for m in 0..16usize {
                        for dx in 0..5usize {
                            let p = s_rgb[(row0 + sy) * 20 + m + dx];
                            im2col[m][dx * 3] = p[0];
                            im2col[m][dx * 3 + 1] = p[1];
                            im2col[m][dx * 3 + 2] = p[2];
                        }
                    }
                    for r in 0..4usize {
                        let Some(dy) = sy.checked_sub(r) else { continue };
                        if dy >= 5 {
                            continue;
                        }
                        for m in 0..16 {
                            for k in 0..16 {
                                for n in 0..16 {
                                    acc[r][m][n] += im2col[m][k] * w_f32[HMMA_W1_OFF + (dy * 16 + k) * 16 + n];
                                }
                            }
                        }
                    }
                }
                for r in 0..4usize {
                    let gy = tile_y as usize + row0 + r;
                    if gy >= ch {
                        continue;
                    }
                    for px in 0..16usize {
                        let gx = tile_x as usize + px;
                        if gx >= cw {
                            continue;
                        }
                        let mut l1p = [0.0f32; 16];
                        let mut l1n = [0.0f32; 16];
                        for k in 0..16 {
                            l1p[k] = acc[r][px][k].max(0.0);
                            l1n[k] = (-acc[r][px][k]).max(0.0);
                        }
                        let mut h2 = [0.0f32; 16];
                        h2.copy_from_slice(&w_f32[HMMA_B2_OFF..HMMA_B2_OFF + 16]);
                        for k in 0..16 {
                            for n in 0..16 {
                                h2[n] += l1p[k] * w_f32[HMMA_W2_OFF + k * 16 + n]
                                    + l1n[k] * w_f32[HMMA_W2_OFF + (16 + k) * 16 + n];
                            }
                        }
                        let mut out = [0.0f32; 12];
                        out.copy_from_slice(&w_f32[HMMA_B3_OFF..HMMA_B3_OFF + 12]);
                        for k in 0..16 {
                            let l2p = h2[k].max(0.0);
                            let l2n = (-h2[k]).max(0.0);
                            for n in 0..12 {
                                out[n] += l1p[k] * w_f32[HMMA_W3_OFF + k * 16 + n]
                                    + l1n[k] * w_f32[HMMA_W3_OFF + (16 + k) * 16 + n]
                                    + l2p * w_f32[HMMA_W3_OFF + (32 + k) * 16 + n]
                                    + l2n * w_f32[HMMA_W3_OFF + (48 + k) * 16 + n];
                            }
                        }
                        let rgb_y = (row0 + r + 2) as isize;
                        let rgb_x = (px + 2) as isize;
                        let c00 = s_rgb[(rgb_y * 20 + rgb_x) as usize];
                        for oy in 0..2isize {
                            let dy_off = if oy == 0 { -1 } else { 1 };
                            let cv = s_rgb[((rgb_y + dy_off) * 20 + rgb_x) as usize];
                            for ox in 0..2isize {
                                let dx_off = if ox == 0 { -1 } else { 1 };
                                let ch_n = s_rgb[(rgb_y * 20 + rgb_x + dx_off) as usize];
                                let cd_n = s_rgb[((rgb_y + dy_off) * 20 + rgb_x + dx_off) as usize];
                                let c_idx = (oy * 2 + ox) as usize;
                                let mut rgb = [0.0f32; 3];
                                for ch_i in 0..3 {
                                    let base =
                                        0.5625 * c00[ch_i] + 0.1875 * (ch_n[ch_i] + cv[ch_i]) + 0.0625 * cd_n[ch_i];
                                    rgb[ch_i] = (base + out[ch_i * 4 + c_idx]).clamp(0.0, 1.0);
                                }
                                shader_out[(gy * 2 + oy as usize) * (cw * 2) + (gx * 2 + ox as usize)] = rgb;
                            }
                        }
                    }
                }
            }
        }
    }

    let mut max_diff = 0.0f32;
    for i in 0..direct_out.len() {
        for c in 0..3 {
            max_diff = max_diff.max((direct_out[i][c] - shader_out[i][c]).abs());
        }
    }
    assert!(max_diff < 1e-5, "HMMA tile mismatch: max_diff={max_diff}");
}

#[test]
fn regression_toast_extreme_dims_and_trace_u64_max_offsets() {
    let mut fb = vec![0u32; 16 * 16];
    draw_rect(&mut fb, 16, 16, i32::MAX, 0, 10, 10, 0xFFFF_FFFF);
    assert!(fb.iter().all(|&px| px == 0));

    draw_rect(&mut fb, 16, 16, 0, 0, i32::MAX, i32::MAX, 0xDEAD_BEEF);
    assert!(fb.iter().all(|&px| px == 0xDEAD_BEEF));

    let blit = overlay_blit_rect(u32::MAX, 100, 1920, 1080, false, false).expect("clamped overlay blit");
    assert_eq!(blit, OverlayBlitRect { x: 24, y: 24, w: 1896, h: 100 });
    assert!(blit.x + blit.w <= 1920);
    assert!(blit.y + blit.h <= 1080);

    // TraceCollector::cmd_draw_indexed must not panic on u64::MAX - 2 offsets.
    let mut tc = TraceCollector::new(true);
    let _ = tc.on_present(900);
    tc.alloc_mem(1, 4096, 0);
    tc.map_mem(1, 0, VK_WHOLE_SIZE, 0x1000);
    tc.create_buf(10, 4096, 0xFF);
    tc.bind_buf(10, 1, 0);
    let mut pipe = TrPipe { pipe: 99, topo: 3, vb_cnt: 1, va_cnt: 1, ..TrPipe::default() };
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
    assert!(matches!(tc.on_present(901), TracePresentAction::Finished { draws: 1, .. }));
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
