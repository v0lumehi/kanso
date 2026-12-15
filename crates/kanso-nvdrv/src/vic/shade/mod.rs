//! Colour space conversion and row shading helpers for VIC.

#[cfg(target_arch = "aarch64")]
mod folded;
#[cfg(target_arch = "aarch64")]
mod neon;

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

    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    pub(crate) fn can_fast_shift0(&self) -> bool {
        self.shift == 0
            && self.lo == 0
            && self.hi == 1023
            && self.coeff[0][0] == self.coeff[1][0]
            && self.coeff[1][0] == self.coeff[2][0]
            && self.coeff.iter().all(|row| row[..3].iter().all(|&v| v % 4 == 0 && i16::try_from(v >> 2).is_ok()))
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

    let mut pair_idx = 0usize;
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `pair_idx + 8 <= pairs` guarantees 16 readable bytes in `y`, 8 bytes in `u`/`v`, and 64 writable bytes in `dst_pairs`.
    unsafe {
        use core::arch::aarch64::{vdupq_n_u8, vld1_u8, vld2_u8};
        let alpha_v = vdupq_n_u8(alpha);
        while pair_idx + 8 <= pairs {
            let y2 = vld2_u8(y_pairs.as_ptr().add(pair_idx * 2));
            let uu = vld1_u8(u.as_ptr().add(pair_idx));
            let vv = vld1_u8(v.as_ptr().add(pair_idx));
            neon::neon_default_block_16::<RV, GU, GV, BU, BGR>(
                y2.0,
                y2.1,
                uu,
                vv,
                alpha_v,
                dst_pairs.as_mut_ptr().add(pair_idx * 8),
            );
            pair_idx += 8;
        }
    }

    for (((out, yp), &uu), &vv) in dst_pairs[pair_idx * 8..]
        .chunks_exact_mut(8)
        .zip(y_pairs[pair_idx * 2..].chunks_exact(2))
        .zip(&u[pair_idx..pairs])
        .zip(&v[pair_idx..pairs])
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

    let mut pair_idx = 0usize;
    #[cfg(target_arch = "aarch64")]
    if m.can_fast_shift0() {
        // SAFETY: `pair_idx + 8 <= pairs` guarantees 16 readable bytes in `y`, 8 bytes in `u`/`v`, and 64 writable bytes in `dst_pairs`.
        unsafe {
            use core::arch::aarch64::{vdupq_n_u8, vld1_u8, vld2_u8};
            let alpha_v = vdupq_n_u8(alpha);
            while pair_idx + 8 <= pairs {
                let y2 = vld2_u8(y_pairs.as_ptr().add(pair_idx * 2));
                let uu = vld1_u8(u.as_ptr().add(pair_idx));
                let vv = vld1_u8(v.as_ptr().add(pair_idx));
                neon::neon_matrix_shift0_block_16(
                    y2.0,
                    y2.1,
                    uu,
                    vv,
                    m,
                    alpha_v,
                    dst_pairs.as_mut_ptr().add(pair_idx * 8),
                );
                pair_idx += 8;
            }
        }
    } else if let Some(done) = folded::try_yuv420_folded(dst_pairs, y_pairs, u, v, pairs, m, alpha) {
        pair_idx = done;
    } else if lo >= 0 && hi <= 1023 {
        // SAFETY: `pair_idx + 8 <= pairs` guarantees 16 readable bytes in `y`, 8 bytes in `u`/`v`, and 64 writable bytes in `dst_pairs`.
        unsafe {
            use core::arch::aarch64::{vdupq_n_u8, vld1_u8, vld2_u8};
            let alpha_v = vdupq_n_u8(alpha);
            while pair_idx + 8 <= pairs {
                let y2 = vld2_u8(y_pairs.as_ptr().add(pair_idx * 2));
                let uu = vld1_u8(u.as_ptr().add(pair_idx));
                let vv = vld1_u8(v.as_ptr().add(pair_idx));
                neon::neon_matrix_block_16(y2.0, y2.1, uu, vv, m, alpha_v, dst_pairs.as_mut_ptr().add(pair_idx * 8));
                pair_idx += 8;
            }
        }
    }

    for (((out, yp), &uu), &vv) in dst_pairs[pair_idx * 8..]
        .chunks_exact_mut(8)
        .zip(y_pairs[pair_idx * 2..].chunks_exact(2))
        .zip(&u[pair_idx..pairs])
        .zip(&v[pair_idx..pairs])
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

fn shade_nv12_default_impl<const RV: i32, const GU: i32, const GV: i32, const BU: i32, const BGR: bool>(
    dst_rgba: &mut [u8],
    y: &[u8],
    uv: &[u8],
    alpha: u8,
) {
    let n = y.len();
    let pairs = n / 2;
    let (y_pairs, y_tail) = y.split_at(pairs * 2);
    let (dst_pairs, dst_tail) = dst_rgba[..n * 4].split_at_mut(pairs * 8);

    let mut pair_idx = 0usize;
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `pair_idx + 8 <= pairs` guarantees 16 readable bytes in `y`, 16 bytes in `uv`, and 64 writable bytes in `dst_pairs`.
    unsafe {
        use core::arch::aarch64::{vdupq_n_u8, vld2_u8};
        let alpha_v = vdupq_n_u8(alpha);
        while pair_idx + 8 <= pairs {
            let y2 = vld2_u8(y_pairs.as_ptr().add(pair_idx * 2));
            let uv2 = vld2_u8(uv.as_ptr().add(pair_idx * 2));
            neon::neon_default_block_16::<RV, GU, GV, BU, BGR>(
                y2.0,
                y2.1,
                uv2.0,
                uv2.1,
                alpha_v,
                dst_pairs.as_mut_ptr().add(pair_idx * 8),
            );
            pair_idx += 8;
        }
    }

    for ((out, yp), uvp) in dst_pairs[pair_idx * 8..]
        .chunks_exact_mut(8)
        .zip(y_pairs[pair_idx * 2..].chunks_exact(2))
        .zip(uv[pair_idx * 2..].chunks_exact(2))
    {
        let d = uvp[0] as i32 - 128;
        let e = uvp[1] as i32 - 128;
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
        let d = uv[pairs * 2] as i32 - 128;
        let e = uv[pairs * 2 + 1] as i32 - 128;
        let yv = 298 * (yy as i32 - 16) + 128;
        let (r, g, b) = (clamp8((yv + RV * e) >> 8), clamp8((yv - GU * d - GV * e) >> 8), clamp8((yv + BU * d) >> 8));
        dst_tail[0] = if BGR { b } else { r };
        dst_tail[1] = g;
        dst_tail[2] = if BGR { r } else { b };
        dst_tail[3] = alpha;
    }
}

fn shade_nv12_matrix_i32(dst_rgba: &mut [u8], y: &[u8], uv: &[u8], m: &MatrixFast, alpha: u8) {
    let n = y.len();
    let pairs = n / 2;
    let (y_pairs, y_tail) = y.split_at(pairs * 2);
    let (dst_pairs, dst_tail) = dst_rgba[..n * 4].split_at_mut(pairs * 8);
    let (r0c, r1c, r2c) = (&m.coeff[0], &m.coeff[1], &m.coeff[2]);
    let (shift, lo, hi) = (m.shift, m.lo, m.hi);

    let mut pair_idx = 0usize;
    #[cfg(target_arch = "aarch64")]
    if m.can_fast_shift0() {
        // SAFETY: `pair_idx + 8 <= pairs` guarantees 16 readable bytes in `y`, 16 bytes in `uv`, and 64 writable bytes in `dst_pairs`.
        unsafe {
            use core::arch::aarch64::{vdupq_n_u8, vld2_u8};
            let alpha_v = vdupq_n_u8(alpha);
            while pair_idx + 8 <= pairs {
                let y2 = vld2_u8(y_pairs.as_ptr().add(pair_idx * 2));
                let uv2 = vld2_u8(uv.as_ptr().add(pair_idx * 2));
                neon::neon_matrix_shift0_block_16(
                    y2.0,
                    y2.1,
                    uv2.0,
                    uv2.1,
                    m,
                    alpha_v,
                    dst_pairs.as_mut_ptr().add(pair_idx * 8),
                );
                pair_idx += 8;
            }
        }
    } else if let Some(done) = folded::try_nv12_folded(dst_pairs, y_pairs, uv, pairs, m, alpha) {
        pair_idx = done;
    } else if lo >= 0 && hi <= 1023 {
        // SAFETY: `pair_idx + 8 <= pairs` guarantees 16 readable bytes in `y`, 16 bytes in `uv`, and 64 writable bytes in `dst_pairs`.
        unsafe {
            use core::arch::aarch64::{vdupq_n_u8, vld2_u8};
            let alpha_v = vdupq_n_u8(alpha);
            while pair_idx + 8 <= pairs {
                let y2 = vld2_u8(y_pairs.as_ptr().add(pair_idx * 2));
                let uv2 = vld2_u8(uv.as_ptr().add(pair_idx * 2));
                neon::neon_matrix_block_16(
                    y2.0,
                    y2.1,
                    uv2.0,
                    uv2.1,
                    m,
                    alpha_v,
                    dst_pairs.as_mut_ptr().add(pair_idx * 8),
                );
                pair_idx += 8;
            }
        }
    }

    for ((out, yp), uvp) in dst_pairs[pair_idx * 8..]
        .chunks_exact_mut(8)
        .zip(y_pairs[pair_idx * 2..].chunks_exact(2))
        .zip(uv[pair_idx * 2..].chunks_exact(2))
    {
        let (ui, vi) = (uvp[0] as i32, uvp[1] as i32);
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
        let rgb = m.eval(yy, uv[pairs * 2], uv[pairs * 2 + 1]);
        dst_tail[0] = rgb[0];
        dst_tail[1] = rgb[1];
        dst_tail[2] = rgb[2];
        dst_tail[3] = alpha;
    }
}

/// Shades an NV12 row (`uv` holds interleaved `[U, V]` pairs) directly into packed RGBA/BGRA bytes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shade_nv12_row_rgba(
    dst_rgba: &mut [u8],
    y: &[u8],
    uv: &[u8],
    s: &SlotCfg,
    default_convert: bool,
    cs: ColorSpace,
    alpha: u8,
    bgr: bool,
) {
    if s.matrix.enable {
        if let Some(m) = MatrixFast::from_slot(s, bgr) {
            shade_nv12_matrix_i32(dst_rgba, y, uv, &m, alpha);
            return;
        }
        for (idx, (out, &yy)) in dst_rgba[..y.len() * 4].chunks_exact_mut(4).zip(y).enumerate() {
            let c = (idx >> 1) * 2;
            let rgb = shade_i64([yy, uv[c], uv[c + 1]], s);
            out[0] = if bgr { rgb[2] } else { rgb[0] };
            out[1] = rgb[1];
            out[2] = if bgr { rgb[0] } else { rgb[2] };
            out[3] = alpha;
        }
        return;
    }
    if default_convert {
        match (cs, bgr) {
            (ColorSpace::Bt601, false) => shade_nv12_default_impl::<409, 100, 208, 516, false>(dst_rgba, y, uv, alpha),
            (ColorSpace::Bt601, true) => shade_nv12_default_impl::<409, 100, 208, 516, true>(dst_rgba, y, uv, alpha),
            (ColorSpace::Bt709, false) => shade_nv12_default_impl::<459, 55, 136, 541, false>(dst_rgba, y, uv, alpha),
            (ColorSpace::Bt709, true) => shade_nv12_default_impl::<459, 55, 136, 541, true>(dst_rgba, y, uv, alpha),
        }
        return;
    }
    for (idx, (out, &yy)) in dst_rgba[..y.len() * 4].chunks_exact_mut(4).zip(y).enumerate() {
        let c = (idx >> 1) * 2;
        out[0] = if bgr { uv[c + 1] } else { yy };
        out[1] = uv[c];
        out[2] = if bgr { yy } else { uv[c + 1] };
        out[3] = alpha;
    }
}

/// Shades a pair of NV12 rows sharing one interleaved `uv` row directly into packed RGBA/BGRA rows.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shade_nv12_row_pair_rgba(
    dst0: &mut [u8],
    dst1: &mut [u8],
    y0: &[u8],
    y1: &[u8],
    uv: &[u8],
    s: &SlotCfg,
    default_convert: bool,
    cs: ColorSpace,
    alpha: u8,
    bgr: bool,
) {
    #[cfg(target_arch = "aarch64")]
    if s.matrix.enable {
        if let Some(m) = MatrixFast::from_slot(s, bgr) {
            if folded::try_nv12_folded_pair(dst0, dst1, y0, y1, uv, &m, alpha) {
                return;
            }
        }
    }
    shade_nv12_row_rgba(dst0, y0, uv, s, default_convert, cs, alpha, bgr);
    shade_nv12_row_rgba(dst1, y1, uv, s, default_convert, cs, alpha, bgr);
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
