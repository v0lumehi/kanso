//! The fast path from planar YUV 4:2:0 to an RGBA output surface.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn run_yuv_to_rgba(
    host: &mut dyn EngineHost,
    o: &OutputCfg,
    s: &SlotCfg,
    slot_idx: usize,
    yuv: &Yuv420<'_>,
    r: &Rects,
    out_offsets: [u32; 3],
    work: &mut WorkScratch,
) -> Result<(), &'static str> {
    let (w, h) = (o.width as usize + 1, o.height as usize + 1);
    let cs = pick_color_space(yuv.width, yuv.height);
    let how = if s.matrix.enable {
        "slot matrix"
    } else if cs == ColorSpace::Bt709 {
        "BT.709"
    } else {
        "BT.601"
    };
    log_slot_trace(host, slot_idx, yuv.width, yuv.height, how, w * h);

    let wb = w * 4;
    let bgr = matches!(o.format, fmt::A8R8G8B8 | fmt::X8R8G8B8);
    let lay = layout(o.block_kind, o.block_height, wb)?;
    let span_len = plane_layout_size(wb, h, lay).ok_or("output surface not writable")?;
    let horiz_1to1 = r.sl == 0 && r.sr == (yuv.width as i64 - 1) << 16 && w == yuv.width;
    let in_cw = yuv.width.div_ceil(2);

    work.row_y.resize(w, 0);
    let chroma_w = if horiz_1to1 {
        in_cw
    } else {
        work.xs.clear();
        work.xs.extend((0..w).map(|i| position(i as i64, r.dw, r.sl, r.sr, r.mw)));
        w
    };
    work.row_u.resize(chroma_w, 0);
    work.row_v.resize(chroma_w, 0);

    let shade_row = |dst_rgba: &mut [u8],
                     y: usize,
                     row_y: &mut [u8],
                     row_u: &mut [u8],
                     row_v: &mut [u8],
                     xs: &[(usize, usize, u32)]| {
        let (y0, y1, fy) = position(y as i64, r.dh, r.st, r.sb, r.mh);
        let yr0 = &yuv.y[y0 * yuv.y_stride..y0 * yuv.y_stride + yuv.width];
        let yr1 = &yuv.y[y1 * yuv.y_stride..y1 * yuv.y_stride + yuv.width];
        let (cy0, cy1) = (y0 >> 1, y1 >> 1);
        let ur0 = &yuv.u[cy0 * yuv.uv_stride..cy0 * yuv.uv_stride + in_cw];
        let ur1 = &yuv.u[cy1 * yuv.uv_stride..cy1 * yuv.uv_stride + in_cw];
        let vr0 = &yuv.v[cy0 * yuv.uv_stride..cy0 * yuv.uv_stride + in_cw];
        let vr1 = &yuv.v[cy1 * yuv.uv_stride..cy1 * yuv.uv_stride + in_cw];

        if horiz_1to1 {
            let y_slice = if fy == 0 || y0 == y1 {
                &yr0[..w]
            } else {
                lerp_row_u16(&mut row_y[..w], &yr0[..w], &yr1[..w], fy);
                &row_y[..w]
            };
            let (u_slice, v_slice) = if fy == 0 || cy0 == cy1 {
                (&ur0[..in_cw], &vr0[..in_cw])
            } else {
                lerp_row_u16(&mut row_u[..in_cw], &ur0[..in_cw], &ur1[..in_cw], fy);
                lerp_row_u16(&mut row_v[..in_cw], &vr0[..in_cw], &vr1[..in_cw], fy);
                (&row_u[..in_cw], &row_v[..in_cw])
            };
            shade_yuv420_row_rgba(dst_rgba, y_slice, u_slice, v_slice, s, !s.matrix.enable, cs, r.alpha, bgr);
        } else {
            let same_y = fy == 0 || y0 == y1;
            fill_scaled_y_row(&mut row_y[..w], yr0, yr1, xs, fy, same_y);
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
                    row_u[i] =
                        ((lerp(ur0[cx0], ur0[cx1], fx) * inv + lerp(ur1[cx0], ur1[cx1], fx) * fy + 32768) >> 16) as u8;
                    row_v[i] =
                        ((lerp(vr0[cx0], vr0[cx1], fx) * inv + lerp(vr1[cx0], vr1[cx1], fx) * fy + 32768) >> 16) as u8;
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
    let xs = core::mem::take(&mut work.xs);
    let (row_y, row_u, row_v, row_rgba) = (&mut work.row_y, &mut work.row_u, &mut work.row_v, &mut work.row_rgba);
    let res =
        write_plane_buf(host, out_iova, span_len, &mut work.plane0, "output surface not writable", |dst| match lay {
            Layout::Pitch { pitch } => {
                let pitch = pitch as usize;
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
                    dst.fill(0);
                }
                row_rgba.resize(wb, 0);
                let row_rgba = &mut row_rgba[..wb];
                for y in 0..h {
                    shade_row(row_rgba, y, row_y, row_u, row_v, &xs);
                    if !write_row_bl(dst, row_rgba, y, wb, bh) {
                        return false;
                    }
                }
                true
            }
        });
    work.xs = xs;
    res
}
