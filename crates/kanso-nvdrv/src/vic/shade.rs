//! Colour space conversion and row shading helpers for VIC.

use super::config::{Matrix, SlotCfg};
use super::convert::{clamp8, yuv_to_rgb, ColorSpace};

/// Applies a colour matrix to 10-bit channels (`MatrixMultiply` of Ryujinx).
pub(crate) fn apply_matrix_i64(m: &Matrix, c: [i64; 3]) -> [i64; 3] {
    let mut out = [0i64; 3];
    for (o, row) in out.iter_mut().zip(m.coeff.iter()) {
        let sum = c[0] * row[0] as i64 + c[1] * row[1] as i64 + c[2] * row[2] as i64;
        *o = ((sum >> m.shift.min(31)) + row[3] as i64) >> 8;
    }
    out
}

/// Precomputed `i32` colour matrix for 8-bit inputs (columns 0..3 pre-shifted by `<< 2`).
#[derive(Clone, Copy)]
pub(crate) struct MatrixFast {
    pub coeff: [[i32; 4]; 3],
    pub shift: u32,
    pub lo: i32,
    pub hi: i32,
}

impl MatrixFast {
    /// Builds a fast `i32` matrix when all coefficients fit the 20-bit hardware range.
    pub(crate) fn from_slot(s: &SlotCfg, bgr: bool) -> Option<Self> {
        let m = &s.matrix;
        let fits = m.coeff.iter().flatten().all(|&v| (-524_288..=524_287).contains(&v));
        if !fits {
            return None;
        }
        let hi = if s.clamp_high == 0 { 1023 } else { s.clamp_high as i32 };
        let lo = (s.clamp_low as i32).min(hi);
        let row = |r: usize| [m.coeff[r][0] * 4, m.coeff[r][1] * 4, m.coeff[r][2] * 4, m.coeff[r][3]];
        let coeff = if bgr { [row(2), row(1), row(0)] } else { [row(0), row(1), row(2)] };
        Some(Self { coeff, shift: m.shift.min(31), lo, hi })
    }

    #[inline(always)]
    pub(crate) fn eval(&self, c0: u8, c1: u8, c2: u8) -> [u8; 3] {
        let (x0, x1, x2) = (c0 as i32, c1 as i32, c2 as i32);
        let r0 = &self.coeff[0];
        let r1 = &self.coeff[1];
        let r2 = &self.coeff[2];
        let o0 = (((x0 * r0[0] + x1 * r0[1] + x2 * r0[2]) >> self.shift) + r0[3]) >> 8;
        let o1 = (((x0 * r1[0] + x1 * r1[1] + x2 * r1[2]) >> self.shift) + r1[3]) >> 8;
        let o2 = (((x0 * r2[0] + x1 * r2[1] + x2 * r2[2]) >> self.shift) + r2[3]) >> 8;
        [
            (o0.clamp(self.lo, self.hi) >> 2) as u8,
            (o1.clamp(self.lo, self.hi) >> 2) as u8,
            (o2.clamp(self.lo, self.hi) >> 2) as u8,
        ]
    }
}

#[inline(always)]
pub(crate) fn shade_i64(c: [u8; 3], s: &SlotCfg) -> [u8; 3] {
    let x = [(c[0] as i64) << 2, (c[1] as i64) << 2, (c[2] as i64) << 2];
    let r = apply_matrix_i64(&s.matrix, x);
    let hi = if s.clamp_high == 0 { 1023 } else { s.clamp_high as i64 };
    let lo = (s.clamp_low as i64).min(hi);
    [(r[0].clamp(lo, hi) >> 2) as u8, (r[1].clamp(lo, hi) >> 2) as u8, (r[2].clamp(lo, hi) >> 2) as u8]
}

fn shade_yuv420_default_impl<const RV: i32, const GU: i32, const GV: i32, const BU: i32, const BGR: bool>(
    dst_rgba: &mut [u8],
    y: &[u8],
    u: &[u8],
    v: &[u8],
    alpha: u8,
) {
    let n = y.len();
    let pairs = n / 2;
    let (y_pairs, y_tail) = y.split_at(pairs * 2);
    let (dst_pairs, dst_tail) = dst_rgba[..n * 4].split_at_mut(pairs * 8);

    for (((out, yp), &uu), &vv) in
        dst_pairs.chunks_exact_mut(8).zip(y_pairs.chunks_exact(2)).zip(&u[..pairs]).zip(&v[..pairs])
    {
        let d = uu as i32 - 128;
        let e = vv as i32 - 128;
        let r_uv = RV * e + 128;
        let g_uv = -GU * d - GV * e + 128;
        let b_uv = BU * d + 128;

        let yy0 = 298 * (yp[0] as i32 - 16);
        let (r0, g0, b0) = (clamp8((yy0 + r_uv) >> 8), clamp8((yy0 + g_uv) >> 8), clamp8((yy0 + b_uv) >> 8));

        let yy1 = 298 * (yp[1] as i32 - 16);
        let (r1, g1, b1) = (clamp8((yy1 + r_uv) >> 8), clamp8((yy1 + g_uv) >> 8), clamp8((yy1 + b_uv) >> 8));

        let (c0, c2, c4, c6) = if BGR { (b0, r0, b1, r1) } else { (r0, b0, r1, b1) };
        out[0] = c0;
        out[1] = g0;
        out[2] = c2;
        out[3] = alpha;
        out[4] = c4;
        out[5] = g1;
        out[6] = c6;
        out[7] = alpha;
    }

    if let Some(&yy) = y_tail.first() {
        let d = u[pairs] as i32 - 128;
        let e = v[pairs] as i32 - 128;
        let yv = 298 * (yy as i32 - 16) + 128;
        let (r, g, b) = (clamp8((yv + RV * e) >> 8), clamp8((yv - GU * d - GV * e) >> 8), clamp8((yv + BU * d) >> 8));
        dst_tail[0] = if BGR { b } else { r };
        dst_tail[1] = g;
        dst_tail[2] = if BGR { r } else { b };
        dst_tail[3] = alpha;
    }
}

fn shade_yuv420_matrix_i32(dst_rgba: &mut [u8], y: &[u8], u: &[u8], v: &[u8], m: &MatrixFast, alpha: u8) {
    let n = y.len();
    let pairs = n / 2;
    let (y_pairs, y_tail) = y.split_at(pairs * 2);
    let (dst_pairs, dst_tail) = dst_rgba[..n * 4].split_at_mut(pairs * 8);
    let (r0c, r1c, r2c) = (&m.coeff[0], &m.coeff[1], &m.coeff[2]);
    let (shift, lo, hi) = (m.shift, m.lo, m.hi);

    for (((out, yp), &uu), &vv) in
        dst_pairs.chunks_exact_mut(8).zip(y_pairs.chunks_exact(2)).zip(&u[..pairs]).zip(&v[..pairs])
    {
        let (ui, vi) = (uu as i32, vv as i32);
        let uv0 = ui * r0c[1] + vi * r0c[2];
        let uv1 = ui * r1c[1] + vi * r1c[2];
        let uv2 = ui * r2c[1] + vi * r2c[2];

        let y0 = yp[0] as i32;
        out[0] = ((((y0 * r0c[0] + uv0) >> shift) + r0c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
        out[1] = ((((y0 * r1c[0] + uv1) >> shift) + r1c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
        out[2] = ((((y0 * r2c[0] + uv2) >> shift) + r2c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
        out[3] = alpha;

        let y1 = yp[1] as i32;
        out[4] = ((((y1 * r0c[0] + uv0) >> shift) + r0c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
        out[5] = ((((y1 * r1c[0] + uv1) >> shift) + r1c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
        out[6] = ((((y1 * r2c[0] + uv2) >> shift) + r2c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
        out[7] = alpha;
    }

    if let Some(&yy) = y_tail.first() {
        let rgb = m.eval(yy, u[pairs], v[pairs]);
        dst_tail[0] = rgb[0];
        dst_tail[1] = rgb[1];
        dst_tail[2] = rgb[2];
        dst_tail[3] = alpha;
    }
}

/// Shades a YUV 4:2:0 row (`u` and `v` have half resolution) directly into packed RGBA/BGRA bytes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shade_yuv420_row_rgba(
    dst_rgba: &mut [u8],
    y: &[u8],
    u: &[u8],
    v: &[u8],
    s: &SlotCfg,
    default_convert: bool,
    cs: ColorSpace,
    alpha: u8,
    bgr: bool,
) {
    if s.matrix.enable {
        if let Some(m) = MatrixFast::from_slot(s, bgr) {
            shade_yuv420_matrix_i32(dst_rgba, y, u, v, &m, alpha);
            return;
        }
        for (idx, (out, &yy)) in dst_rgba[..y.len() * 4].chunks_exact_mut(4).zip(y).enumerate() {
            let rgb = shade_i64([yy, u[idx >> 1], v[idx >> 1]], s);
            out[0] = if bgr { rgb[2] } else { rgb[0] };
            out[1] = rgb[1];
            out[2] = if bgr { rgb[0] } else { rgb[2] };
            out[3] = alpha;
        }
        return;
    }
    if default_convert {
        match (cs, bgr) {
            (ColorSpace::Bt601, false) => {
                shade_yuv420_default_impl::<409, 100, 208, 516, false>(dst_rgba, y, u, v, alpha)
            }
            (ColorSpace::Bt601, true) => {
                shade_yuv420_default_impl::<409, 100, 208, 516, true>(dst_rgba, y, u, v, alpha)
            }
            (ColorSpace::Bt709, false) => {
                shade_yuv420_default_impl::<459, 55, 136, 541, false>(dst_rgba, y, u, v, alpha)
            }
            (ColorSpace::Bt709, true) => shade_yuv420_default_impl::<459, 55, 136, 541, true>(dst_rgba, y, u, v, alpha),
        }
        return;
    }
    for (idx, (out, &yy)) in dst_rgba[..y.len() * 4].chunks_exact_mut(4).zip(y).enumerate() {
        let (uu, vv) = (u[idx >> 1], v[idx >> 1]);
        out[0] = if bgr { vv } else { yy };
        out[1] = uu;
        out[2] = if bgr { yy } else { vv };
        out[3] = alpha;
    }
}

/// Shades equal-length planar `y`, `u`, `v` rows directly into packed RGBA/BGRA bytes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shade_planar_row_rgba(
    dst_rgba: &mut [u8],
    y: &[u8],
    u: &[u8],
    v: &[u8],
    s: &SlotCfg,
    default_convert: bool,
    cs: ColorSpace,
    alpha: u8,
    bgr: bool,
) {
    let dst = &mut dst_rgba[..y.len() * 4];
    if s.matrix.enable {
        if let Some(m) = MatrixFast::from_slot(s, bgr) {
            for (((out, &yy), &uu), &vv) in dst.chunks_exact_mut(4).zip(y).zip(u).zip(v) {
                let rgb = m.eval(yy, uu, vv);
                out[0] = rgb[0];
                out[1] = rgb[1];
                out[2] = rgb[2];
                out[3] = alpha;
            }
            return;
        }
        for (((out, &yy), &uu), &vv) in dst.chunks_exact_mut(4).zip(y).zip(u).zip(v) {
            let rgb = shade_i64([yy, uu, vv], s);
            out[0] = if bgr { rgb[2] } else { rgb[0] };
            out[1] = rgb[1];
            out[2] = if bgr { rgb[0] } else { rgb[2] };
            out[3] = alpha;
        }
        return;
    }
    if default_convert {
        for (((out, &yy), &uu), &vv) in dst.chunks_exact_mut(4).zip(y).zip(u).zip(v) {
            let rgb = yuv_to_rgb(yy, uu, vv, cs);
            out[0] = if bgr { rgb[2] } else { rgb[0] };
            out[1] = rgb[1];
            out[2] = if bgr { rgb[0] } else { rgb[2] };
            out[3] = alpha;
        }
        return;
    }
    for (((out, &yy), &uu), &vv) in dst.chunks_exact_mut(4).zip(y).zip(u).zip(v) {
        out[0] = if bgr { vv } else { yy };
        out[1] = uu;
        out[2] = if bgr { yy } else { vv };
        out[3] = alpha;
    }
}
