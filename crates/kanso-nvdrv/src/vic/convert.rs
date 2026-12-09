//! Pixel work of VIC: YUV to RGB, the slot colour matrix, scaling.
//!
//! Channel convention of the hardware (Ryujinx `Blender`, MIT license): a YUV picture has Y in the first
//! channel, U in the second and V in the third; the slot colour matrix turns it into R, G, B. When the slot
//! has no matrix, the pixels pass unchanged, unless a YUV picture goes to an RGB output: then the default
//! conversion of this module (BT.601 or BT.709, limited range) runs.

use alloc::vec::Vec;

use super::config::SlotCfg;
use super::io::Source;
use super::shade::{shade_i64, MatrixFast};

/// The colour spaces of the default conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    Bt601,
    Bt709,
}

#[inline(always)]
pub(crate) fn clamp8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// Converts limited-range YUV (8 bit) to full-range RGB (integer maths, 8 fractional bits).
pub fn yuv_to_rgb(y: u8, u: u8, v: u8, cs: ColorSpace) -> [u8; 3] {
    let c = y as i32 - 16;
    let d = u as i32 - 128;
    let e = v as i32 - 128;
    let (rv, gu, gv, bu) = match cs {
        ColorSpace::Bt601 => (409, 100, 208, 516),
        ColorSpace::Bt709 => (459, 55, 136, 541),
    };
    let y = 298 * c + 128;
    [clamp8((y + rv * e) >> 8), clamp8((y - gu * d - gv * e) >> 8), clamp8((y + bu * d) >> 8)]
}

/// What `draw_source` needs from the slot.
pub struct Draw<'a> {
    pub slot: &'a SlotCfg,
    /// Convert YUV to RGB with the default conversion when the slot has no matrix.
    pub default_convert: bool,
    pub color_space: ColorSpace,
}

#[inline(always)]
fn shade(c: [u8; 3], d: &Draw<'_>, fast_m: Option<&MatrixFast>) -> [u8; 3] {
    if let Some(m) = fast_m {
        return m.eval(c[0], c[1], c[2]);
    }
    if d.slot.matrix.enable {
        return shade_i64(c, d.slot);
    }
    if d.default_convert {
        return yuv_to_rgb(c[0], c[1], c[2], d.color_space);
    }
    c
}

/// Validated and clamped source/destination rectangles for one slot draw.
#[derive(Clone, Copy)]
pub(crate) struct Rects {
    pub dl: i64,
    pub dr: i64,
    pub dt: i64,
    pub db: i64,
    pub dw: i64,
    pub dh: i64,
    pub sl: i64,
    pub sr: i64,
    pub st: i64,
    pub sb: i64,
    pub mw: i64,
    pub mh: i64,
    pub alpha: u8,
}

pub(crate) fn resolve_rects(s: &SlotCfg, cw: usize, ch: usize, pw: usize, ph: usize) -> Option<Rects> {
    if pw == 0 || ph == 0 {
        return None;
    }
    let (dl, mut dr, dt, mut db) = (s.dst[0] as i64, s.dst[1] as i64, s.dst[2] as i64, s.dst[3] as i64);
    if s.dst.iter().all(|&v| v == 0) {
        dr = cw as i64 - 1;
        db = ch as i64 - 1;
    }
    let (mut sl, mut sr, mut st, mut sb) = (s.src[0] as i64, s.src[1] as i64, s.src[2] as i64, s.src[3] as i64);
    if s.src.iter().all(|&v| v == 0) {
        sr = (pw as i64 - 1) << 16;
        sb = (ph as i64 - 1) << 16;
    }
    if dr < dl || db < dt || sr < sl || sb < st {
        return None;
    }
    let (dw, dh) = (dr - dl + 1, db - dt + 1);
    let (mw, mh) = (pw as i64 - 1, ph as i64 - 1);
    sl = sl.min(mw << 16);
    sr = sr.min(mw << 16);
    st = st.min(mh << 16);
    sb = sb.min(mh << 16);
    let alpha = if s.constant_alpha { (s.planar_alpha >> 2) as u8 } else { 255 };
    Some(Rects { dl, dr, dt, db, dw, dh, sl, sr, st, sb, mw, mh, alpha })
}

/// Position along one axis for the destination index `i` of `n`: 16.16 fixed point in the source, with the
/// first and the last destination pixel on the first and the last source position (the convention of the
/// libdrm tests: source right = `(width - 1) << 16`).
#[inline(always)]
pub(crate) fn position(i: i64, n: i64, from: i64, to: i64, max: i64) -> (usize, usize, u32) {
    let pos = if n > 1 { from + i * (to - from) / (n - 1) } else { from };
    let pos = pos.clamp(0, max << 16);
    let x0 = (pos >> 16) as usize;
    (x0, (x0 + 1).min(max as usize), ((pos >> 8) & 0xff) as u32)
}

#[inline(always)]
pub(crate) fn lerp(a: u8, b: u8, f: u32) -> u32 {
    a as u32 * (256 - f) + b as u32 * f
}

/// Vertical or horizontal 1D linear interpolation across equal-length slices (`fy` in 0..=256).
#[inline]
pub(crate) fn lerp_row_u16(dst: &mut [u8], r0: &[u8], r1: &[u8], fy: u32) {
    let n = dst.len().min(r0.len()).min(r1.len());
    if fy == 0 {
        dst[..n].copy_from_slice(&r0[..n]);
        return;
    }
    if fy >= 256 {
        dst[..n].copy_from_slice(&r1[..n]);
        return;
    }
    let mut i = 0usize;
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `i + 16 <= n` guarantees 16 readable/writable bytes in `r0`, `r1`, and `dst`.
    unsafe {
        use core::arch::aarch64::{
            vcombine_u8, vdup_n_u8, vget_high_u8, vget_low_u8, vld1q_u8, vmlal_u8, vmull_u8, vrshrn_n_u16, vst1q_u8,
        };
        let fy8 = vdup_n_u8(fy as u8);
        let inv8 = vdup_n_u8((256 - fy) as u8);
        let rp0 = r0.as_ptr();
        let rp1 = r1.as_ptr();
        let dp = dst.as_mut_ptr();
        while i + 16 <= n {
            let a = vld1q_u8(rp0.add(i));
            let b = vld1q_u8(rp1.add(i));
            let lo = vrshrn_n_u16::<8>(vmlal_u8(vmull_u8(vget_low_u8(a), inv8), vget_low_u8(b), fy8));
            let hi = vrshrn_n_u16::<8>(vmlal_u8(vmull_u8(vget_high_u8(a), inv8), vget_high_u8(b), fy8));
            vst1q_u8(dp.add(i), vcombine_u8(lo, hi));
            i += 16;
        }
    }
    let fy16 = fy as u16;
    let inv = 256u16 - fy16;
    while i < n {
        dst[i] = ((r0[i] as u16 * inv + r1[i] as u16 * fy16 + 128) >> 8) as u8;
        i += 1;
    }
}

/// The colour space of the default conversion when the slot has no matrix: HD pictures (720 lines or more,
/// or 1280 columns or more) are BT.709, the rest BT.601 (the usual rule of video players).
pub fn pick_color_space(width: usize, height: usize) -> ColorSpace {
    if height >= 720 || width >= 1280 {
        ColorSpace::Bt709
    } else {
        ColorSpace::Bt601
    }
}

/// Draws `src` into `canvas` (`cw` x `ch` pixels, R G B A or Y U V A) inside the destination rectangle of
/// the slot, clipped to the canvas. Returns the number of pixels written; 0 for an empty or refused rect.
pub fn draw_source(
    canvas: &mut [[u8; 4]],
    cw: usize,
    ch: usize,
    src: &Source<'_>,
    d: &Draw<'_>,
    xs: &mut Vec<(usize, usize, u32)>,
) -> usize {
    let Some(r) = resolve_rects(d.slot, cw, ch, src.width(), src.height()) else {
        return 0;
    };
    let fast_m = d.slot.matrix.enable.then(|| MatrixFast::from_slot(d.slot, false)).flatten();
    if r.sr - r.sl == (r.dw - 1) << 16
        && r.sb - r.st == (r.dh - 1) << 16
        && (r.sl & 0xffff) == 0
        && (r.st & 0xffff) == 0
    {
        return copy_1to1(
            canvas,
            cw,
            ch,
            src,
            d,
            fast_m.as_ref(),
            [r.dl, r.dt, r.dw, r.dh],
            [r.sl >> 16, r.st >> 16],
            r.alpha,
        );
    }

    let ox0 = r.dl.max(0);
    let ox1 = (r.dl + r.dw).min(cw as i64);
    if ox1 <= ox0 {
        return 0;
    }
    xs.clear();
    xs.extend((0..r.dw).map(|i| position(i, r.dw, r.sl, r.sr, r.mw)));
    let x_slice = &xs[(ox0 - r.dl) as usize..(ox1 - r.dl) as usize];
    let n = x_slice.len();
    let ox0_u = ox0 as usize;

    let mut written = 0;
    match src {
        Source::Yuv(p) => {
            for j in 0..r.dh {
                let oy = r.dt + j;
                if oy < 0 || oy >= ch as i64 {
                    continue;
                }
                let (y0, y1, fy) = position(j, r.dh, r.st, r.sb, r.mh);
                let yr0 = &p.y[y0 * p.y_stride..y0 * p.y_stride + p.width];
                let yr1 = &p.y[y1 * p.y_stride..y1 * p.y_stride + p.width];
                let (cy0, cy1) = (y0 >> 1, y1 >> 1);
                let cu_w = p.width.div_ceil(2);
                let ur0 = &p.u[cy0 * p.uv_stride..cy0 * p.uv_stride + cu_w];
                let ur1 = &p.u[cy1 * p.uv_stride..cy1 * p.uv_stride + cu_w];
                let vr0 = &p.v[cy0 * p.uv_stride..cy0 * p.uv_stride + cu_w];
                let vr1 = &p.v[cy1 * p.uv_stride..cy1 * p.uv_stride + cu_w];
                let out_row = &mut canvas[oy as usize * cw + ox0_u..oy as usize * cw + ox0_u + n];
                for (out, &(x0, x1, fx)) in out_row.iter_mut().zip(x_slice) {
                    let yv = ((lerp(yr0[x0], yr0[x1], fx) * (256 - fy) + lerp(yr1[x0], yr1[x1], fx) * fy + 32768) >> 16)
                        as u8;
                    let (cx0, cx1) = (x0 >> 1, x1 >> 1);
                    let uv = ((lerp(ur0[cx0], ur0[cx1], fx) * (256 - fy) + lerp(ur1[cx0], ur1[cx1], fx) * fy + 32768)
                        >> 16) as u8;
                    let vv = ((lerp(vr0[cx0], vr0[cx1], fx) * (256 - fy) + lerp(vr1[cx0], vr1[cx1], fx) * fy + 32768)
                        >> 16) as u8;
                    let rgb = shade([yv, uv, vv], d, fast_m.as_ref());
                    *out = [rgb[0], rgb[1], rgb[2], r.alpha];
                }
                written += n;
            }
        }
        Source::Rgba(p) => {
            for j in 0..r.dh {
                let oy = r.dt + j;
                if oy < 0 || oy >= ch as i64 {
                    continue;
                }
                let (y0, y1, fy) = position(j, r.dh, r.st, r.sb, r.mh);
                let row0 = &p.data[y0 * p.stride..y0 * p.stride + p.width * 4];
                let row1 = &p.data[y1 * p.stride..y1 * p.stride + p.width * 4];
                let out_row = &mut canvas[oy as usize * cw + ox0_u..oy as usize * cw + ox0_u + n];
                for (out, &(x0, x1, fx)) in out_row.iter_mut().zip(x_slice) {
                    let (a, b) = (&row0[x0 * 4..x0 * 4 + 4], &row0[x1 * 4..x1 * 4 + 4]);
                    let (c, e) = (&row1[x0 * 4..x0 * 4 + 4], &row1[x1 * 4..x1 * 4 + 4]);
                    let mut v = [0u8; 3];
                    for k in 0..3 {
                        v[k] = ((lerp(a[k], b[k], fx) * (256 - fy) + lerp(c[k], e[k], fx) * fy + 32768) >> 16) as u8;
                    }
                    let rgb = shade(v, d, fast_m.as_ref());
                    *out = [rgb[0], rgb[1], rgb[2], r.alpha];
                }
                written += n;
            }
        }
    }
    written
}

fn copy_1to1(
    canvas: &mut [[u8; 4]],
    cw: usize,
    ch: usize,
    src: &Source<'_>,
    d: &Draw<'_>,
    fast_m: Option<&MatrixFast>,
    dst: [i64; 4],
    src0: [i64; 2],
    alpha: u8,
) -> usize {
    let [dl, dt, dw, dh] = dst;
    let ox0 = dl.max(0);
    let ox1 = (dl + dw).min(cw as i64).min(dl + src.width() as i64 - src0[0]);
    if ox1 <= ox0 {
        return 0;
    }
    let n = (ox1 - ox0) as usize;
    let sx = (src0[0] + (ox0 - dl)) as usize;
    let ox0_u = ox0 as usize;
    let mut written = 0;
    match src {
        Source::Yuv(p) => {
            for j in 0..dh {
                let (oy, sy) = (dt + j, src0[1] + j);
                if oy < 0 || oy >= ch as i64 || sy < 0 || sy >= p.height as i64 {
                    continue;
                }
                let sy = sy as usize;
                let yr = &p.y[sy * p.y_stride + sx..sy * p.y_stride + sx + n];
                let cy = sy >> 1;
                let ur = &p.u[cy * p.uv_stride..cy * p.uv_stride + p.width.div_ceil(2)];
                let vr = &p.v[cy * p.uv_stride..cy * p.uv_stride + p.width.div_ceil(2)];
                let out = &mut canvas[oy as usize * cw + ox0_u..oy as usize * cw + ox0_u + n];
                if !d.slot.matrix.enable && !d.default_convert {
                    for (i, (q, &yy)) in out.iter_mut().zip(yr).enumerate() {
                        let cx = (sx + i) >> 1;
                        *q = [yy, ur[cx], vr[cx], alpha];
                    }
                } else {
                    for (i, (q, &yy)) in out.iter_mut().zip(yr).enumerate() {
                        let cx = (sx + i) >> 1;
                        let rgb = shade([yy, ur[cx], vr[cx]], d, fast_m);
                        *q = [rgb[0], rgb[1], rgb[2], alpha];
                    }
                }
                written += n;
            }
        }
        Source::Rgba(p) => {
            for j in 0..dh {
                let (oy, sy) = (dt + j, src0[1] + j);
                if oy < 0 || oy >= ch as i64 || sy < 0 || sy >= p.height as i64 {
                    continue;
                }
                let sy = sy as usize;
                let srow = &p.data[sy * p.stride + sx * 4..sy * p.stride + (sx + n) * 4];
                let out = &mut canvas[oy as usize * cw + ox0_u..oy as usize * cw + ox0_u + n];
                if !d.slot.matrix.enable && !d.default_convert {
                    for (q, px) in out.iter_mut().zip(srow.chunks_exact(4)) {
                        *q = [px[0], px[1], px[2], alpha];
                    }
                } else {
                    for (q, px) in out.iter_mut().zip(srow.chunks_exact(4)) {
                        let rgb = shade([px[0], px[1], px[2]], d, fast_m);
                        *q = [rgb[0], rgb[1], rgb[2], alpha];
                    }
                }
                written += n;
            }
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::lerp_row_u16;

    #[test]
    fn lerp_row_matches_scalar_across_weights_and_lengths() {
        let a: Vec<u8> = (0..65).map(|i| ((i * 37 + 13) & 0xFF) as u8).collect();
        let b: Vec<u8> = (0..65).map(|i| ((255 - i * 29 + 7) & 0xFF) as u8).collect();
        for len in [1usize, 15, 16, 17, 31, 32, 33, 64, 65] {
            let mut dst = vec![0u8; len];
            for fy in 0..=256u32 {
                lerp_row_u16(&mut dst, &a[..len], &b[..len], fy);
                let inv = 256 - fy;
                for i in 0..len {
                    let expected = ((a[i] as u32 * inv + b[i] as u32 * fy + 128) >> 8) as u8;
                    assert_eq!(dst[i], expected, "len={len} fy={fy} i={i}");
                }
            }
        }
    }
}
