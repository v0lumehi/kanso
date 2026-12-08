//! Fast streaming paths for a single enabled YUV 4:2:0 slot covering the full output surface.
//!
//! Works directly from planar Y/U/V rows to the final pitch or block-linear output buffer without
//! allocating an intermediate `[u8; 4]` picture or RGBA canvas, while staying byte-identical to the
//! general compositor path.

use crate::engine::EngineHost;
use crate::surface::{block_linear_needs_zero, plane_layout_size, write_row_bl, Layout};

use super::config::{fmt, Config, OutputCfg, SlotCfg};
use super::convert::{lerp, lerp_row_u16, pick_color_space, position, resolve_rects, ColorSpace, Rects};
use super::io::{chroma_dims, layout, size, WorkScratch, Yuv420};
use super::shade::{shade_planar_row_rgba, shade_yuv420_row_rgba};

/// Runs a single-slot YUV 4:2:0 operation directly when it covers the full output canvas and uses a
/// compatible output mode. Returns `None` to fall back to the general canvas path.
pub(crate) fn try_run_yuv(
    host: &mut dyn EngineHost,
    cfg: &Config,
    slot_idx: usize,
    yuv: &Yuv420<'_>,
    out_offsets: [u32; 3],
    work: &mut WorkScratch,
) -> Option<Result<(), &'static str>> {
    let o = &cfg.out;
    let (w, h) = (o.width as usize + 1, o.height as usize + 1);
    let s = &cfg.slots[slot_idx];
    let r = resolve_rects(s, w, h, yuv.width, yuv.height)?;
    if r.dl != 0 || r.dt != 0 || r.dr != w as i64 - 1 || r.db != h as i64 - 1 {
        return None;
    }
    match o.format {
        fmt::Y8_V8U8_N420 | fmt::Y8_U8V8_N420 => {
            if s.matrix.enable {
                return None;
            }
            Some(run_yuv_to_yuv(host, o, slot_idx, yuv, &r, out_offsets, work))
        }
        fmt::A8B8G8R8 | fmt::X8B8G8R8 | fmt::A8R8G8B8 | fmt::X8R8G8B8 => {
            Some(run_yuv_to_rgba(host, o, s, slot_idx, yuv, &r, out_offsets, work))
        }
        _ => None,
    }
}

fn log_slot_trace(
    host: &mut dyn EngineHost,
    slot_idx: usize,
    yuv: &Yuv420<'_>,
    how: &'static str,
    drawn: usize,
) {
    if host.trace() {
        host.log(format_args!(
            "vic: slot {slot_idx} picture {}x{} yuv true colour {how}, {drawn} pixels",
            yuv.width, yuv.height
        ));
    }
}

#[inline]
fn interleave_uv_impl<const SWAP: bool>(dst: &mut [u8], u: &[u8], v: &[u8]) {
    for (d, (&uu, &vv)) in dst.chunks_exact_mut(2).zip(u.iter().zip(v)) {
        if SWAP {
            d[0] = vv;
            d[1] = uu;
        } else {
            d[0] = uu;
            d[1] = vv;
        }
    }
}

#[inline]
fn interleave_uv_lerp_impl<const SWAP: bool>(
    dst: &mut [u8],
    u0: &[u8],
    u1: &[u8],
    v0: &[u8],
    v1: &[u8],
    fy: u32,
) {
    let fy16 = fy as u16;
    let inv = 256u16 - fy16;
    for (d, (((&ua, &ub), &va), &vb)) in dst
        .chunks_exact_mut(2)
        .zip(u0.iter().zip(u1).zip(v0).zip(v1))
    {
        let u = ((ua as u16 * inv + ub as u16 * fy16 + 128) >> 8) as u8;
        let v = ((va as u16 * inv + vb as u16 * fy16 + 128) >> 8) as u8;
        if SWAP {
            d[0] = v;
            d[1] = u;
        } else {
            d[0] = u;
            d[1] = v;
        }
    }
}

fn fill_scaled_y_row(dst: &mut [u8], yr0: &[u8], yr1: &[u8], xs: &[(usize, usize, u32)], fy: u32, same_row: bool) {
    if same_row {
        for (d, &(x0, x1, fx)) in dst.iter_mut().zip(xs) {
            *d = ((lerp(yr0[x0], yr0[x1], fx) + 128) >> 8) as u8;
        }
    } else {
        let inv = 256 - fy;
        for (d, &(x0, x1, fx)) in dst.iter_mut().zip(xs) {
            *d = ((lerp(yr0[x0], yr0[x1], fx) * inv + lerp(yr1[x0], yr1[x1], fx) * fy + 32768) >> 16) as u8;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_scaled_uv_row(
    dst: &mut [u8],
    ur0: &[u8],
    ur1: &[u8],
    vr0: &[u8],
    vr1: &[u8],
    xs: &[(usize, usize, u32)],
    fy: u32,
    same_row: bool,
    swap: bool,
) {
    if same_row {
        for (cx, d) in dst.chunks_exact_mut(2).enumerate() {
            let (x0, x1, fx) = xs[cx * 2];
            let (cx0, cx1) = (x0 >> 1, x1 >> 1);
            let u = ((lerp(ur0[cx0], ur0[cx1], fx) + 128) >> 8) as u8;
            let v = ((lerp(vr0[cx0], vr0[cx1], fx) + 128) >> 8) as u8;
            d[0] = if swap { v } else { u };
            d[1] = if swap { u } else { v };
        }
    } else {
        let inv = 256 - fy;
        for (cx, d) in dst.chunks_exact_mut(2).enumerate() {
            let (x0, x1, fx) = xs[cx * 2];
            let (cx0, cx1) = (x0 >> 1, x1 >> 1);
            let u = ((lerp(ur0[cx0], ur0[cx1], fx) * inv + lerp(ur1[cx0], ur1[cx1], fx) * fy + 32768) >> 16) as u8;
            let v = ((lerp(vr0[cx0], vr0[cx1], fx) * inv + lerp(vr1[cx0], vr1[cx1], fx) * fy + 32768) >> 16) as u8;
            d[0] = if swap { v } else { u };
            d[1] = if swap { u } else { v };
        }
    }
}

fn run_yuv_to_yuv(
    host: &mut dyn EngineHost,
    o: &OutputCfg,
    slot_idx: usize,
    yuv: &Yuv420<'_>,
    r: &Rects,
    out_offsets: [u32; 3],
    work: &mut WorkScratch,
) -> Result<(), &'static str> {
    let (w, h) = (o.width as usize + 1, o.height as usize + 1);
    log_slot_trace(host, slot_idx, yuv, "none", w * h);

    let (lw, lh) = size(o.luma_width, o.luma_height)?;
    let (cw, ch) = chroma_dims(o.chroma_width, o.chroma_height, lw, lh);
    let copy_w = lw.min(w);
    let copy_h = lh.min(h);
    let horiz_1to1 = r.sl == 0 && r.sr == (yuv.width as i64 - 1) << 16 && w == yuv.width;
    if !horiz_1to1 {
        work.xs.clear();
        work.xs.extend((0..w).map(|i| position(i as i64, r.dw, r.sl, r.sr, r.mw)));
    }

    let lay_y = layout(o.block_kind, o.block_height, lw)?;
    let span_y = plane_layout_size(lw, lh, lay_y).ok_or("output luma not writable")?;
    work.plane0.resize(span_y, 0);
    let out_y_iova = (out_offsets[0] as u64) << 8;

    match lay_y {
        Layout::Pitch { pitch } => {
            let pitch = pitch as usize;
            let dst = &mut work.plane0[..span_y];
            for y in 0..copy_h {
                let row_start = y * pitch;
                let row_end = if y + 1 < lh { row_start + pitch } else { row_start + lw };
                let (y0, y1, fy) = position(y as i64, r.dh, r.st, r.sb, r.mh);
                let yr0 = &yuv.y[y0 * yuv.y_stride..y0 * yuv.y_stride + yuv.width];
                let yr1 = &yuv.y[y1 * yuv.y_stride..y1 * yuv.y_stride + yuv.width];
                let same_row = fy == 0 || y0 == y1;
                if horiz_1to1 {
                    if same_row {
                        dst[row_start..row_start + copy_w].copy_from_slice(&yr0[..copy_w]);
                    } else {
                        lerp_row_u16(&mut dst[row_start..row_start + copy_w], &yr0[..copy_w], &yr1[..copy_w], fy);
                    }
                } else {
                    fill_scaled_y_row(&mut dst[row_start..row_start + copy_w], yr0, yr1, &work.xs[..copy_w], fy, same_row);
                }
                if copy_w < row_end - row_start {
                    dst[row_start + copy_w..row_end].fill(0);
                }
            }
            for y in copy_h..lh {
                let row_start = y * pitch;
                let row_end = if y + 1 < lh { row_start + pitch } else { row_start + lw };
                dst[row_start..row_end].fill(0);
            }
            if !host.write(out_y_iova, dst) {
                return Err("output luma not writable");
            }
        }
        Layout::BlockLinear { block_height } => {
            let bh = block_height as usize;
            let span = &mut work.plane0[..span_y];
            if copy_w < lw || copy_h < lh || block_linear_needs_zero(lw, lh, bh) {
                span.fill(0);
            }
            work.row_y.resize(lw, 0);
            if copy_w < lw {
                work.row_y[copy_w..lw].fill(0);
            }
            for y in 0..copy_h {
                let (y0, y1, fy) = position(y as i64, r.dh, r.st, r.sb, r.mh);
                let yr0 = &yuv.y[y0 * yuv.y_stride..y0 * yuv.y_stride + yuv.width];
                let same_row = fy == 0 || y0 == y1;
                if horiz_1to1 && same_row && copy_w == lw {
                    if !write_row_bl(span, &yr0[..lw], y, lw, bh) {
                        return Err("output luma not writable");
                    }
                } else {
                    let yr1 = &yuv.y[y1 * yuv.y_stride..y1 * yuv.y_stride + yuv.width];
                    if horiz_1to1 {
                        if same_row {
                            work.row_y[..copy_w].copy_from_slice(&yr0[..copy_w]);
                        } else {
                            lerp_row_u16(&mut work.row_y[..copy_w], &yr0[..copy_w], &yr1[..copy_w], fy);
                        }
                    } else {
                        fill_scaled_y_row(&mut work.row_y[..copy_w], yr0, yr1, &work.xs[..copy_w], fy, same_row);
                    }
                    if !write_row_bl(span, &work.row_y[..lw], y, lw, bh) {
                        return Err("output luma not writable");
                    }
                }
            }
            if !host.write(out_y_iova, span) {
                return Err("output luma not writable");
            }
        }
    }

    let uv_stride = cw * 2;
    let active_cw = cw.min(w.div_ceil(2));
    let active_ch = ch.min(h.div_ceil(2));
    let swap = o.format == fmt::Y8_U8V8_N420;
    let in_cw = yuv.width.div_ceil(2);
    let lay_uv = layout(o.block_kind, o.block_height, uv_stride)?;
    let span_uv = plane_layout_size(uv_stride, ch, lay_uv).ok_or("output chroma not writable")?;
    work.plane1.resize(span_uv, 0);
    let out_uv_iova = (out_offsets[1] as u64) << 8;

    let write_uv_row = |dst_uv: &mut [u8], cy: usize| {
        let (y0, y1, fy) = position((cy * 2) as i64, r.dh, r.st, r.sb, r.mh);
        let (cy0, cy1) = (y0 >> 1, y1 >> 1);
        let ur0 = &yuv.u[cy0 * yuv.uv_stride..cy0 * yuv.uv_stride + in_cw];
        let ur1 = &yuv.u[cy1 * yuv.uv_stride..cy1 * yuv.uv_stride + in_cw];
        let vr0 = &yuv.v[cy0 * yuv.uv_stride..cy0 * yuv.uv_stride + in_cw];
        let vr1 = &yuv.v[cy1 * yuv.uv_stride..cy1 * yuv.uv_stride + in_cw];
        let same_row = fy == 0 || cy0 == cy1;
        if horiz_1to1 {
            match (same_row, swap) {
                (true, false) => interleave_uv_impl::<false>(dst_uv, &ur0[..active_cw], &vr0[..active_cw]),
                (true, true) => interleave_uv_impl::<true>(dst_uv, &ur0[..active_cw], &vr0[..active_cw]),
                (false, false) => interleave_uv_lerp_impl::<false>(
                    dst_uv, &ur0[..active_cw], &ur1[..active_cw], &vr0[..active_cw], &vr1[..active_cw], fy,
                ),
                (false, true) => interleave_uv_lerp_impl::<true>(
                    dst_uv, &ur0[..active_cw], &ur1[..active_cw], &vr0[..active_cw], &vr1[..active_cw], fy,
                ),
            }
        } else {
            fill_scaled_uv_row(dst_uv, ur0, ur1, vr0, vr1, &work.xs, fy, same_row, swap);
        }
    };

    match lay_uv {
        Layout::Pitch { pitch } => {
            let pitch = pitch as usize;
            let dst = &mut work.plane1[..span_uv];
            let active_bytes = active_cw * 2;
            for cy in 0..active_ch {
                let row_start = cy * pitch;
                let row_end = if cy + 1 < ch { row_start + pitch } else { row_start + uv_stride };
                write_uv_row(&mut dst[row_start..row_start + active_bytes], cy);
                if active_bytes < row_end - row_start {
                    dst[row_start + active_bytes..row_end].fill(0);
                }
            }
            for cy in active_ch..ch {
                let row_start = cy * pitch;
                let row_end = if cy + 1 < ch { row_start + pitch } else { row_start + uv_stride };
                dst[row_start..row_end].fill(0);
            }
            if !host.write(out_uv_iova, dst) {
                return Err("output chroma not writable");
            }
        }
        Layout::BlockLinear { block_height } => {
            let bh = block_height as usize;
            let span = &mut work.plane1[..span_uv];
            if active_cw < cw || active_ch < ch || block_linear_needs_zero(uv_stride, ch, bh) {
                span.fill(0);
            }
            work.row_u.resize(uv_stride, 0);
            let active_bytes = active_cw * 2;
            if active_bytes < uv_stride {
                work.row_u[active_bytes..uv_stride].fill(0);
            }
            for cy in 0..active_ch {
                write_uv_row(&mut work.row_u[..active_bytes], cy);
                if !write_row_bl(span, &work.row_u[..uv_stride], cy, uv_stride, bh) {
                    return Err("output chroma not writable");
                }
            }
            if !host.write(out_uv_iova, span) {
                return Err("output chroma not writable");
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_yuv_to_rgba(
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
    log_slot_trace(host, slot_idx, yuv, how, w * h);

    let wb = w * 4;
    let bgr = matches!(o.format, fmt::A8R8G8B8 | fmt::X8R8G8B8);
    let lay = layout(o.block_kind, o.block_height, wb)?;
    let span_len = plane_layout_size(wb, h, lay).ok_or("output surface not writable")?;
    work.plane0.resize(span_len, 0);
    let horiz_1to1 = r.sl == 0 && r.sr == (yuv.width as i64 - 1) << 16 && w == yuv.width;
    let in_cw = yuv.width.div_ceil(2);

    if horiz_1to1 {
        work.row_y.resize(w, 0);
        work.row_u.resize(in_cw, 0);
        work.row_v.resize(in_cw, 0);
    } else {
        work.xs.clear();
        work.xs.extend((0..w).map(|i| position(i as i64, r.dw, r.sl, r.sr, r.mw)));
        work.row_y.resize(w, 0);
        work.row_u.resize(w, 0);
        work.row_v.resize(w, 0);
    }

    let shade_row = |dst_rgba: &mut [u8], y: usize, row_y: &mut [u8], row_u: &mut [u8], row_v: &mut [u8], xs: &[(usize, usize, u32)]| {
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
                    row_u[i] = ((lerp(ur0[cx0], ur0[cx1], fx) * inv + lerp(ur1[cx0], ur1[cx1], fx) * fy + 32768) >> 16) as u8;
                    row_v[i] = ((lerp(vr0[cx0], vr0[cx1], fx) * inv + lerp(vr1[cx0], vr1[cx1], fx) * fy + 32768) >> 16) as u8;
                }
            }
            shade_planar_row_rgba(dst_rgba, &row_y[..w], &row_u[..w], &row_v[..w], s, !s.matrix.enable, cs, r.alpha, bgr);
        }
    };

    let out_iova = (out_offsets[0] as u64) << 8;
    match lay {
        Layout::Pitch { pitch } => {
            let pitch = pitch as usize;
            let dst = &mut work.plane0[..span_len];
            for y in 0..h {
                let row_start = y * pitch;
                shade_row(
                    &mut dst[row_start..row_start + wb],
                    y,
                    &mut work.row_y,
                    &mut work.row_u,
                    &mut work.row_v,
                    &work.xs,
                );
                if y + 1 < h && pitch > wb {
                    dst[row_start + wb..row_start + pitch].fill(0);
                }
            }
            if host.write(out_iova, dst) { Ok(()) } else { Err("output surface not writable") }
        }
        Layout::BlockLinear { block_height } => {
            let bh = block_height as usize;
            let span = &mut work.plane0[..span_len];
            if block_linear_needs_zero(wb, h, bh) {
                span.fill(0);
            }
            work.row_rgba.resize(wb, 0);
            let row_rgba = &mut work.row_rgba[..wb];
            for y in 0..h {
                shade_row(row_rgba, y, &mut work.row_y, &mut work.row_u, &mut work.row_v, &work.xs);
                if !write_row_bl(span, row_rgba, y, wb, bh) {
                    return Err("output surface not writable");
                }
            }
            if host.write(out_iova, span) { Ok(()) } else { Err("output surface not writable") }
        }
    }
}
