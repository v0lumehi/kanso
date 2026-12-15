//! The fast path from planar YUV 4:2:0 to an RGBA output surface.

use super::*;

#[allow(clippy::too_many_arguments)]
fn shade_nv12_pitch_1to1(
    dst: &mut [u8],
    y_plane: &[u8],
    y_stride: usize,
    uv_plane: &[u8],
    uv_stride: usize,
    w: usize,
    h: usize,
    pitch: usize,
    s: &SlotCfg,
    cs: ColorSpace,
    alpha: u8,
    bgr: bool,
) {
    let wb = w * 4;
    let uv_bytes = w.div_ceil(2) * 2;
    let default_convert = !s.matrix.enable;
    let mut y_idx = 0usize;
    while y_idx + 2 <= h {
        let yr0 = &y_plane[y_idx * y_stride..y_idx * y_stride + w];
        let yr1 = &y_plane[(y_idx + 1) * y_stride..(y_idx + 1) * y_stride + w];
        let uv_row = &uv_plane[(y_idx >> 1) * uv_stride..(y_idx >> 1) * uv_stride + uv_bytes];
        let (r0, rest) = dst[y_idx * pitch..].split_at_mut(pitch);
        shade_nv12_row_pair_rgba(&mut r0[..wb], &mut rest[..wb], yr0, yr1, uv_row, s, default_convert, cs, alpha, bgr);
        if pitch > wb {
            r0[wb..pitch].fill(0);
            if y_idx + 2 < h {
                rest[wb..pitch].fill(0);
            }
        }
        y_idx += 2;
    }
    if y_idx < h {
        let yr = &y_plane[y_idx * y_stride..y_idx * y_stride + w];
        let uv_row = &uv_plane[(y_idx >> 1) * uv_stride..(y_idx >> 1) * uv_stride + uv_bytes];
        let row_start = y_idx * pitch;
        shade_nv12_row_rgba(&mut dst[row_start..row_start + wb], yr, uv_row, s, default_convert, cs, alpha, bgr);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_yuv_to_rgba(
    host: &mut dyn EngineHost,
    o: &OutputCfg,
    s: &SlotCfg,
    slot_idx: usize,
    src: &YuvSrc<'_>,
    r: &Rects,
    out_offsets: [u32; 3],
    work: &mut WorkScratch,
) -> Result<(), &'static str> {
    let (w, h) = (o.width as usize + 1, o.height as usize + 1);
    let cs = pick_color_space(src.w, src.h);
    let how = if s.matrix.enable {
        "slot matrix"
    } else if cs == ColorSpace::Bt709 {
        "BT.709"
    } else {
        "BT.601"
    };
    log_slot_trace(host, slot_idx, src.w, src.h, how, w * h);

    let wb = w * 4;
    let bgr = matches!(o.format, fmt::A8R8G8B8 | fmt::X8R8G8B8);
    let lay = layout(o.block_kind, o.block_height, wb)?;
    let span_len = plane_layout_size(wb, h, lay).ok_or("output surface not writable")?;
    let horiz_1to1 = r.sl == 0 && r.sr == (src.w as i64 - 1) << 16 && w == src.w;
    let vert_1to1 = r.st == 0 && r.sb == (h as i64 - 1) << 16 && h <= src.h;
    let in_cw = src.w.div_ceil(2);
    let chroma = src.chroma;

    work.row_y.resize(w, 0);
    let chroma_w = if horiz_1to1 {
        match chroma {
            Chroma::Planar { .. } => in_cw,
            Chroma::Nv12 { .. } => in_cw * 2,
        }
    } else {
        work.xs.clear();
        work.xs.extend((0..w).map(|i| position(i as i64, r.dw, r.sl, r.sr, r.mw)));
        w
    };
    work.row_u.resize(chroma_w, 0);
    if !horiz_1to1 || matches!(chroma, Chroma::Planar { .. }) {
        work.row_v.resize(if horiz_1to1 { in_cw } else { w }, 0);
    }

    let shade_row = |dst_rgba: &mut [u8],
                     y: usize,
                     row_y: &mut [u8],
                     row_u: &mut [u8],
                     row_v: &mut [u8],
                     xs: &[(usize, usize, u32)]| {
        let (y0, y1, fy) = position(y as i64, r.dh, r.st, r.sb, r.mh);
        let yr0 = &src.y[y0 * src.y_stride..y0 * src.y_stride + src.w];
        let yr1 = &src.y[y1 * src.y_stride..y1 * src.y_stride + src.w];
        let (cy0, cy1) = (y0 >> 1, y1 >> 1);

        if horiz_1to1 {
            let y_slice = if fy == 0 || y0 == y1 {
                &yr0[..w]
            } else {
                lerp_row_u16(&mut row_y[..w], &yr0[..w], &yr1[..w], fy);
                &row_y[..w]
            };
            match chroma {
                Chroma::Planar { u, v, stride } => {
                    let ur0 = &u[cy0 * stride..cy0 * stride + in_cw];
                    let ur1 = &u[cy1 * stride..cy1 * stride + in_cw];
                    let vr0 = &v[cy0 * stride..cy0 * stride + in_cw];
                    let vr1 = &v[cy1 * stride..cy1 * stride + in_cw];
                    let (u_slice, v_slice) = if fy == 0 || cy0 == cy1 {
                        (&ur0[..in_cw], &vr0[..in_cw])
                    } else {
                        lerp_row_u16(&mut row_u[..in_cw], &ur0[..in_cw], &ur1[..in_cw], fy);
                        lerp_row_u16(&mut row_v[..in_cw], &vr0[..in_cw], &vr1[..in_cw], fy);
                        (&row_u[..in_cw], &row_v[..in_cw])
                    };
                    shade_yuv420_row_rgba(dst_rgba, y_slice, u_slice, v_slice, s, !s.matrix.enable, cs, r.alpha, bgr);
                }
                Chroma::Nv12 { uv, stride } => {
                    let uv_bytes = in_cw * 2;
                    let uv0 = &uv[cy0 * stride..cy0 * stride + uv_bytes];
                    let uv1 = &uv[cy1 * stride..cy1 * stride + uv_bytes];
                    let uv_slice = if fy == 0 || cy0 == cy1 {
                        uv0
                    } else {
                        lerp_row_u16(&mut row_u[..uv_bytes], uv0, uv1, fy);
                        &row_u[..uv_bytes]
                    };
                    shade_nv12_row_rgba(dst_rgba, y_slice, uv_slice, s, !s.matrix.enable, cs, r.alpha, bgr);
                }
            }
        } else {
            let same_y = fy == 0 || y0 == y1;
            fill_scaled_y_row(&mut row_y[..w], yr0, yr1, xs, fy, same_y);
            match chroma {
                Chroma::Planar { u, v, stride } => {
                    let ur0 = &u[cy0 * stride..cy0 * stride + in_cw];
                    let ur1 = &u[cy1 * stride..cy1 * stride + in_cw];
                    let vr0 = &v[cy0 * stride..cy0 * stride + in_cw];
                    let vr1 = &v[cy1 * stride..cy1 * stride + in_cw];
                    if fy == 0 || cy0 == cy1 {
                        for (i, &(x0, x1, fx)) in xs.iter().enumerate() {
                            let (cx0, cx1) = (x0 >> 1, x1 >> 1);
                            row_u[i] = ((lerp(ur0[cx0], ur0[cx1], fx) + 128) >> 8) as u8;
                            row_v[i] = ((lerp(vr0[cx0], vr0[cx1], fx) + 128) >> 8) as u8;
                        }
                    } else {
                        let inv = 256 - fy;
                        for (i, &(x0, x1, fx)) in xs.iter().enumerate() {
                            let (cx0, cx1) = (x0 >> 1, x1 >> 1);
                            row_u[i] = ((lerp(ur0[cx0], ur0[cx1], fx) * inv
                                + lerp(ur1[cx0], ur1[cx1], fx) * fy
                                + 32768)
                                >> 16) as u8;
                            row_v[i] = ((lerp(vr0[cx0], vr0[cx1], fx) * inv
                                + lerp(vr1[cx0], vr1[cx1], fx) * fy
                                + 32768)
                                >> 16) as u8;
                        }
                    }
                }
                Chroma::Nv12 { uv, stride } => {
                    let uv_bytes = in_cw * 2;
                    let uv0 = &uv[cy0 * stride..cy0 * stride + uv_bytes];
                    let uv1 = &uv[cy1 * stride..cy1 * stride + uv_bytes];
                    if fy == 0 || cy0 == cy1 {
                        for (i, &(x0, x1, fx)) in xs.iter().enumerate() {
                            let (c0, c1) = ((x0 >> 1) * 2, (x1 >> 1) * 2);
                            row_u[i] = ((lerp(uv0[c0], uv0[c1], fx) + 128) >> 8) as u8;
                            row_v[i] = ((lerp(uv0[c0 + 1], uv0[c1 + 1], fx) + 128) >> 8) as u8;
                        }
                    } else {
                        let inv = 256 - fy;
                        for (i, &(x0, x1, fx)) in xs.iter().enumerate() {
                            let (c0, c1) = ((x0 >> 1) * 2, (x1 >> 1) * 2);
                            row_u[i] = ((lerp(uv0[c0], uv0[c1], fx) * inv + lerp(uv1[c0], uv1[c1], fx) * fy + 32768)
                                >> 16) as u8;
                            row_v[i] = ((lerp(uv0[c0 + 1], uv0[c1 + 1], fx) * inv
                                + lerp(uv1[c0 + 1], uv1[c1 + 1], fx) * fy
                                + 32768)
                                >> 16) as u8;
                        }
                    }
                }
            }
            shade_planar_row_rgba(
                dst_rgba,
                &row_y[..w],
                &row_u[..w],
                &row_v[..w],
                s,
                !s.matrix.enable,
                cs,
                r.alpha,
                bgr,
            );
        }
    };

    let out_iova = (out_offsets[0] as u64) << 8;
    if matches!(lay, Layout::BlockLinear { .. }) {
        work.row_rgba.resize(wb * 8, 0);
    }
    let xs = core::mem::take(&mut work.xs);
    let (row_y, row_u, row_v, row_rgba) = (&mut work.row_y, &mut work.row_u, &mut work.row_v, &mut work.row_rgba);
    let res =
        write_plane_buf(host, out_iova, span_len, &mut work.plane0, "output surface not writable", |dst| match lay {
            Layout::Pitch { pitch } => {
                let pitch = pitch as usize;
                if horiz_1to1 && vert_1to1 {
                    if let Chroma::Nv12 { uv, stride } = chroma {
                        shade_nv12_pitch_1to1(dst, src.y, src.y_stride, uv, stride, w, h, pitch, s, cs, r.alpha, bgr);
                        return true;
                    }
                }
                for y in 0..h {
                    let row_start = y * pitch;
                    shade_row(&mut dst[row_start..row_start + wb], y, row_y, row_u, row_v, &xs);
                    if y + 1 < h && pitch > wb {
                        dst[row_start + wb..row_start + pitch].fill(0);
                    }
                }
                true
            }
            Layout::BlockLinear { block_height } => {
                let bh = block_height as usize;
                if block_linear_needs_zero(wb, h, bh) {
                    zero_bl_padding(dst, wb, h, bh);
                }
                let strip = &mut row_rgba[..wb * 8];
                let mut y = 0usize;
                while y + 8 <= h {
                    if horiz_1to1 && vert_1to1 {
                        if let Chroma::Nv12 { uv, stride } = chroma {
                            let uv_bytes = in_cw * 2;
                            for p in 0..4 {
                                let yy = y + p * 2;
                                let yr0 = &src.y[yy * src.y_stride..yy * src.y_stride + w];
                                let yr1 = &src.y[(yy + 1) * src.y_stride..(yy + 1) * src.y_stride + w];
                                let uv_row = &uv[(yy >> 1) * stride..(yy >> 1) * stride + uv_bytes];
                                let (d0, d1) = strip[p * 2 * wb..(p * 2 + 2) * wb].split_at_mut(wb);
                                shade_nv12_row_pair_rgba(
                                    d0,
                                    d1,
                                    yr0,
                                    yr1,
                                    uv_row,
                                    s,
                                    !s.matrix.enable,
                                    cs,
                                    r.alpha,
                                    bgr,
                                );
                            }
                        } else {
                            for local_y in 0..8 {
                                shade_row(
                                    &mut strip[local_y * wb..(local_y + 1) * wb],
                                    y + local_y,
                                    row_y,
                                    row_u,
                                    row_v,
                                    &xs,
                                );
                            }
                        }
                    } else {
                        for local_y in 0..8 {
                            shade_row(
                                &mut strip[local_y * wb..(local_y + 1) * wb],
                                y + local_y,
                                row_y,
                                row_u,
                                row_v,
                                &xs,
                            );
                        }
                    }
                    if !write_gob_strip_bl(dst, strip, y, wb, bh) {
                        return false;
                    }
                    y += 8;
                }
                while y < h {
                    shade_row(&mut strip[..wb], y, row_y, row_u, row_v, &xs);
                    if !write_row_bl(dst, &strip[..wb], y, wb, bh) {
                        return false;
                    }
                    y += 1;
                }
                true
            }
        });
    work.xs = xs;
    res
}
