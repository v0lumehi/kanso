//! Folded AArch64 NEON kernels for `shift >= 2` colour matrices (single-row & 2-row paired NV12).

use super::neon::store_16_rgba;
use super::MatrixFast;

/// Folded 32-bit colour matrix coefficients with bias pre-scaled by `<<(shift - 2)`.
#[derive(Clone, Copy)]
pub(super) struct FoldedYuvMatrix {
    pub ky: i32,
    pub kru: i32,
    pub krv: i32,
    pub rb_s: i32,
    pub kgu: i32,
    pub kgv: i32,
    pub gb_s: i32,
    pub kbu: i32,
    pub kbv: i32,
    pub bb_s: i32,
    pub total_shift: u32,
}

impl FoldedYuvMatrix {
    pub(super) fn from_fast(m: &MatrixFast) -> Option<Self> {
        if m.shift < 2 || m.shift > 23 || m.lo != 0 || m.hi != 1023 {
            return None;
        }
        if m.coeff[0][0] != m.coeff[1][0] || m.coeff[1][0] != m.coeff[2][0] {
            return None;
        }
        let s2 = m.shift - 2;
        let total_shift = s2 + 10;
        let mut ks = [[0i32; 3]; 3];
        let mut biases = [0i32; 3];
        for r in 0..3 {
            for c in 0..3 {
                if m.coeff[r][c] % 4 != 0 {
                    return None;
                }
                ks[r][c] = m.coeff[r][c] >> 2;
            }
            let b_s = (m.coeff[r][3] as i64).checked_shl(s2)?;
            let b_s_i32 = i32::try_from(b_s).ok()?;
            let (k0, k1, k2) = (ks[r][0] as i64, ks[r][1] as i64, ks[r][2] as i64);
            let min_x0 = (k0 * 255).min(0);
            let max_x0 = (k0 * 255).max(0);
            let min_x1 = (k1 * 255).min(0);
            let max_x1 = (k1 * 255).max(0);
            let min_x2 = (k2 * 255).min(0);
            let max_x2 = (k2 * 255).max(0);
            for v in [
                min_x0,
                max_x0,
                b_s + min_x1,
                b_s + max_x1,
                b_s + min_x2,
                b_s + max_x2,
                b_s + min_x1 + min_x2,
                b_s + max_x1 + max_x2,
                b_s + min_x1 + min_x2 + min_x0,
                b_s + max_x1 + max_x2 + max_x0,
            ] {
                if i32::try_from(v).is_err() {
                    return None;
                }
            }
            biases[r] = b_s_i32;
        }
        Some(Self {
            ky: ks[0][0],
            kru: ks[0][1],
            krv: ks[0][2],
            rb_s: biases[0],
            kgu: ks[1][1],
            kgv: ks[1][2],
            gb_s: biases[1],
            kbu: ks[2][1],
            kbv: ks[2][2],
            bb_s: biases[2],
            total_shift,
        })
    }
}

macro_rules! folded_uv_terms {
    ($u16v:expr, $v16v:expr, $rb_s:expr, $gb_s:expr, $bb_s:expr, $k0:expr, $k1:expr, $k2:expr, $skip_zero_uv:expr) => {{
        use core::arch::aarch64::*;
        let u32_lo = vreinterpretq_s32_u32(vmovl_u16(vget_low_u16($u16v)));
        let v32_lo = vreinterpretq_s32_u32(vmovl_u16(vget_low_u16($v16v)));
        let u32_hi = vreinterpretq_s32_u32(vmovl_u16(vget_high_u16($u16v)));
        let v32_hi = vreinterpretq_s32_u32(vmovl_u16(vget_high_u16($v16v)));
        let uv_r_lo = if $skip_zero_uv {
            vmlaq_laneq_s32::<1>($rb_s, v32_lo, $k0)
        } else {
            vmlaq_laneq_s32::<0>(vmlaq_laneq_s32::<1>($rb_s, v32_lo, $k0), u32_lo, $k2)
        };
        let uv_g_lo = vmlaq_laneq_s32::<1>(vmlaq_laneq_s32::<0>($gb_s, u32_lo, $k1), v32_lo, $k1);
        let uv_b_lo = if $skip_zero_uv {
            vmlaq_laneq_s32::<2>($bb_s, u32_lo, $k0)
        } else {
            vmlaq_laneq_s32::<1>(vmlaq_laneq_s32::<2>($bb_s, u32_lo, $k0), v32_lo, $k2)
        };
        let uv_r_hi = if $skip_zero_uv {
            vmlaq_laneq_s32::<1>($rb_s, v32_hi, $k0)
        } else {
            vmlaq_laneq_s32::<0>(vmlaq_laneq_s32::<1>($rb_s, v32_hi, $k0), u32_hi, $k2)
        };
        let uv_g_hi = vmlaq_laneq_s32::<1>(vmlaq_laneq_s32::<0>($gb_s, u32_hi, $k1), v32_hi, $k1);
        let uv_b_hi = if $skip_zero_uv {
            vmlaq_laneq_s32::<2>($bb_s, u32_hi, $k0)
        } else {
            vmlaq_laneq_s32::<1>(vmlaq_laneq_s32::<2>($bb_s, u32_hi, $k0), v32_hi, $k2)
        };
        (uv_r_lo, uv_g_lo, uv_b_lo, uv_r_hi, uv_g_hi, uv_b_hi)
    }};
}

macro_rules! folded_finish_row {
    ($ye16:expr, $yo16:expr, $uv_r_lo:expr, $uv_g_lo:expr, $uv_b_lo:expr, $uv_r_hi:expr, $uv_g_hi:expr, $uv_b_hi:expr, $k0:expr, $alpha_v:expr, $dst_ptr:expr, $shift_fn:expr) => {{
        use core::arch::aarch64::*;
        macro_rules! do_half {
            ($ye4:expr, $yo4:expr, $uv_r:expr, $uv_g:expr, $uv_b:expr) => {{
                let ye32 = vreinterpretq_s32_u32(vmovl_u16($ye4));
                let yo32 = vreinterpretq_s32_u32(vmovl_u16($yo4));
                let yy_ev = vmulq_laneq_s32::<0>(ye32, $k0);
                let yy_od = vmulq_laneq_s32::<0>(yo32, $k0);
                (
                    vqmovun_s32($shift_fn(vaddq_s32(yy_ev, $uv_r))),
                    vqmovun_s32($shift_fn(vaddq_s32(yy_od, $uv_r))),
                    vqmovun_s32($shift_fn(vaddq_s32(yy_ev, $uv_g))),
                    vqmovun_s32($shift_fn(vaddq_s32(yy_od, $uv_g))),
                    vqmovun_s32($shift_fn(vaddq_s32(yy_ev, $uv_b))),
                    vqmovun_s32($shift_fn(vaddq_s32(yy_od, $uv_b))),
                )
            }};
        }
        let (r0e, r0o, g0e, g0o, b0e, b0o) =
            do_half!(vget_low_u16($ye16), vget_low_u16($yo16), $uv_r_lo, $uv_g_lo, $uv_b_lo);
        let (r1e, r1o, g1e, g1o, b1e, b1o) =
            do_half!(vget_high_u16($ye16), vget_high_u16($yo16), $uv_r_hi, $uv_g_hi, $uv_b_hi);
        store_16_rgba(
            $dst_ptr,
            vqmovn_u16(vcombine_u16(r0e, r1e)),
            vqmovn_u16(vcombine_u16(r0o, r1o)),
            vqmovn_u16(vcombine_u16(g0e, g1e)),
            vqmovn_u16(vcombine_u16(g0o, g1o)),
            vqmovn_u16(vcombine_u16(b0e, b1e)),
            vqmovn_u16(vcombine_u16(b0o, b1o)),
            $alpha_v,
            false,
        );
    }};
}

#[inline(always)]
unsafe fn neon_folded_consts(
    f: &FoldedYuvMatrix,
    alpha: u8,
) -> (
    core::arch::aarch64::int32x4_t,
    core::arch::aarch64::int32x4_t,
    core::arch::aarch64::int32x4_t,
    core::arch::aarch64::int32x4_t,
    core::arch::aarch64::int32x4_t,
    core::arch::aarch64::int32x4_t,
    core::arch::aarch64::uint8x16_t,
) {
    use core::arch::aarch64::{vdupq_n_s32, vdupq_n_u8, vld1q_s32};
    let k0_arr = [f.ky, f.krv, f.kbu, 0];
    let k1_arr = [f.kgu, f.kgv, 0, 0];
    let k2_arr = [f.kru, f.kbv, 0, 0];
    (
        vld1q_s32(k0_arr.as_ptr()),
        vld1q_s32(k1_arr.as_ptr()),
        vld1q_s32(k2_arr.as_ptr()),
        vdupq_n_s32(f.rb_s),
        vdupq_n_s32(f.gb_s),
        vdupq_n_s32(f.bb_s),
        vdupq_n_u8(alpha),
    )
}

unsafe fn neon_yuv420_folded_row_const<const TOTAL_SHIFT: i32, const SKIP_ZERO_UV: bool>(
    dst_ptr: *mut u8,
    y_ptr: *const u8,
    u_ptr: *const u8,
    v_ptr: *const u8,
    pairs: usize,
    f: &FoldedYuvMatrix,
    alpha: u8,
) {
    use core::arch::aarch64::{vld1_u8, vld2_u8, vmovl_u8, vshrq_n_s32};
    let (k0, k1, k2, rb_s, gb_s, bb_s, alpha_v) = neon_folded_consts(f, alpha);
    let mut pair_idx = 0usize;
    while pair_idx + 8 <= pairs {
        let u16v = vmovl_u8(vld1_u8(u_ptr.add(pair_idx)));
        let v16v = vmovl_u8(vld1_u8(v_ptr.add(pair_idx)));
        let (uv_r_lo, uv_g_lo, uv_b_lo, uv_r_hi, uv_g_hi, uv_b_hi) =
            folded_uv_terms!(u16v, v16v, rb_s, gb_s, bb_s, k0, k1, k2, SKIP_ZERO_UV);
        let y2 = vld2_u8(y_ptr.add(pair_idx * 2));
        let ye16 = vmovl_u8(y2.0);
        let yo16 = vmovl_u8(y2.1);
        let shr = |v| vshrq_n_s32::<TOTAL_SHIFT>(v);
        folded_finish_row!(
            ye16,
            yo16,
            uv_r_lo,
            uv_g_lo,
            uv_b_lo,
            uv_r_hi,
            uv_g_hi,
            uv_b_hi,
            k0,
            alpha_v,
            dst_ptr.add(pair_idx * 8),
            shr
        );
        pair_idx += 8;
    }
}

unsafe fn neon_yuv420_folded_row_dyn<const SKIP_ZERO_UV: bool>(
    dst_ptr: *mut u8,
    y_ptr: *const u8,
    u_ptr: *const u8,
    v_ptr: *const u8,
    pairs: usize,
    f: &FoldedYuvMatrix,
    alpha: u8,
) {
    use core::arch::aarch64::{vdupq_n_s32, vld1_u8, vld2_u8, vmovl_u8, vshlq_s32};
    let (k0, k1, k2, rb_s, gb_s, bb_s, alpha_v) = neon_folded_consts(f, alpha);
    let neg_shift = vdupq_n_s32(-(f.total_shift as i32));
    let mut pair_idx = 0usize;
    while pair_idx + 8 <= pairs {
        let u16v = vmovl_u8(vld1_u8(u_ptr.add(pair_idx)));
        let v16v = vmovl_u8(vld1_u8(v_ptr.add(pair_idx)));
        let (uv_r_lo, uv_g_lo, uv_b_lo, uv_r_hi, uv_g_hi, uv_b_hi) =
            folded_uv_terms!(u16v, v16v, rb_s, gb_s, bb_s, k0, k1, k2, SKIP_ZERO_UV);
        let y2 = vld2_u8(y_ptr.add(pair_idx * 2));
        let ye16 = vmovl_u8(y2.0);
        let yo16 = vmovl_u8(y2.1);
        let shr = |v| vshlq_s32(v, neg_shift);
        folded_finish_row!(
            ye16,
            yo16,
            uv_r_lo,
            uv_g_lo,
            uv_b_lo,
            uv_r_hi,
            uv_g_hi,
            uv_b_hi,
            k0,
            alpha_v,
            dst_ptr.add(pair_idx * 8),
            shr
        );
        pair_idx += 8;
    }
}

unsafe fn neon_nv12_folded_row_const<const TOTAL_SHIFT: i32, const SKIP_ZERO_UV: bool>(
    dst_ptr: *mut u8,
    y_ptr: *const u8,
    uv_ptr: *const u8,
    pairs: usize,
    f: &FoldedYuvMatrix,
    alpha: u8,
) {
    use core::arch::aarch64::{vld2_u8, vmovl_u8, vshrq_n_s32};
    let (k0, k1, k2, rb_s, gb_s, bb_s, alpha_v) = neon_folded_consts(f, alpha);
    let mut pair_idx = 0usize;
    while pair_idx + 8 <= pairs {
        let uv2 = vld2_u8(uv_ptr.add(pair_idx * 2));
        let u16v = vmovl_u8(uv2.0);
        let v16v = vmovl_u8(uv2.1);
        let (uv_r_lo, uv_g_lo, uv_b_lo, uv_r_hi, uv_g_hi, uv_b_hi) =
            folded_uv_terms!(u16v, v16v, rb_s, gb_s, bb_s, k0, k1, k2, SKIP_ZERO_UV);
        let y2 = vld2_u8(y_ptr.add(pair_idx * 2));
        let ye16 = vmovl_u8(y2.0);
        let yo16 = vmovl_u8(y2.1);
        let shr = |v| vshrq_n_s32::<TOTAL_SHIFT>(v);
        folded_finish_row!(
            ye16,
            yo16,
            uv_r_lo,
            uv_g_lo,
            uv_b_lo,
            uv_r_hi,
            uv_g_hi,
            uv_b_hi,
            k0,
            alpha_v,
            dst_ptr.add(pair_idx * 8),
            shr
        );
        pair_idx += 8;
    }
}

unsafe fn neon_nv12_folded_row_dyn<const SKIP_ZERO_UV: bool>(
    dst_ptr: *mut u8,
    y_ptr: *const u8,
    uv_ptr: *const u8,
    pairs: usize,
    f: &FoldedYuvMatrix,
    alpha: u8,
) {
    use core::arch::aarch64::{vdupq_n_s32, vld2_u8, vmovl_u8, vshlq_s32};
    let (k0, k1, k2, rb_s, gb_s, bb_s, alpha_v) = neon_folded_consts(f, alpha);
    let neg_shift = vdupq_n_s32(-(f.total_shift as i32));
    let mut pair_idx = 0usize;
    while pair_idx + 8 <= pairs {
        let uv2 = vld2_u8(uv_ptr.add(pair_idx * 2));
        let u16v = vmovl_u8(uv2.0);
        let v16v = vmovl_u8(uv2.1);
        let (uv_r_lo, uv_g_lo, uv_b_lo, uv_r_hi, uv_g_hi, uv_b_hi) =
            folded_uv_terms!(u16v, v16v, rb_s, gb_s, bb_s, k0, k1, k2, SKIP_ZERO_UV);
        let y2 = vld2_u8(y_ptr.add(pair_idx * 2));
        let ye16 = vmovl_u8(y2.0);
        let yo16 = vmovl_u8(y2.1);
        let shr = |v| vshlq_s32(v, neg_shift);
        folded_finish_row!(
            ye16,
            yo16,
            uv_r_lo,
            uv_g_lo,
            uv_b_lo,
            uv_r_hi,
            uv_g_hi,
            uv_b_hi,
            k0,
            alpha_v,
            dst_ptr.add(pair_idx * 8),
            shr
        );
        pair_idx += 8;
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn neon_nv12_folded_pair_const<const TOTAL_SHIFT: i32, const SKIP_ZERO_UV: bool>(
    dst0_ptr: *mut u8,
    dst1_ptr: *mut u8,
    y0_ptr: *const u8,
    y1_ptr: *const u8,
    uv_ptr: *const u8,
    pairs: usize,
    f: &FoldedYuvMatrix,
    alpha: u8,
) {
    use core::arch::aarch64::{vld2_u8, vmovl_u8, vshrq_n_s32};
    let (k0, k1, k2, rb_s, gb_s, bb_s, alpha_v) = neon_folded_consts(f, alpha);
    let mut pair_idx = 0usize;
    while pair_idx + 8 <= pairs {
        let uv2 = vld2_u8(uv_ptr.add(pair_idx * 2));
        let u16v = vmovl_u8(uv2.0);
        let v16v = vmovl_u8(uv2.1);
        let (uv_r_lo, uv_g_lo, uv_b_lo, uv_r_hi, uv_g_hi, uv_b_hi) =
            folded_uv_terms!(u16v, v16v, rb_s, gb_s, bb_s, k0, k1, k2, SKIP_ZERO_UV);
        let shr = |v| vshrq_n_s32::<TOTAL_SHIFT>(v);
        let y2_0 = vld2_u8(y0_ptr.add(pair_idx * 2));
        let ye16_0 = vmovl_u8(y2_0.0);
        let yo16_0 = vmovl_u8(y2_0.1);
        folded_finish_row!(
            ye16_0,
            yo16_0,
            uv_r_lo,
            uv_g_lo,
            uv_b_lo,
            uv_r_hi,
            uv_g_hi,
            uv_b_hi,
            k0,
            alpha_v,
            dst0_ptr.add(pair_idx * 8),
            shr
        );
        let y2_1 = vld2_u8(y1_ptr.add(pair_idx * 2));
        let ye16_1 = vmovl_u8(y2_1.0);
        let yo16_1 = vmovl_u8(y2_1.1);
        folded_finish_row!(
            ye16_1,
            yo16_1,
            uv_r_lo,
            uv_g_lo,
            uv_b_lo,
            uv_r_hi,
            uv_g_hi,
            uv_b_hi,
            k0,
            alpha_v,
            dst1_ptr.add(pair_idx * 8),
            shr
        );
        pair_idx += 8;
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn neon_nv12_folded_pair_dyn<const SKIP_ZERO_UV: bool>(
    dst0_ptr: *mut u8,
    dst1_ptr: *mut u8,
    y0_ptr: *const u8,
    y1_ptr: *const u8,
    uv_ptr: *const u8,
    pairs: usize,
    f: &FoldedYuvMatrix,
    alpha: u8,
) {
    use core::arch::aarch64::{vdupq_n_s32, vld2_u8, vmovl_u8, vshlq_s32};
    let (k0, k1, k2, rb_s, gb_s, bb_s, alpha_v) = neon_folded_consts(f, alpha);
    let neg_shift = vdupq_n_s32(-(f.total_shift as i32));
    let mut pair_idx = 0usize;
    while pair_idx + 8 <= pairs {
        let uv2 = vld2_u8(uv_ptr.add(pair_idx * 2));
        let u16v = vmovl_u8(uv2.0);
        let v16v = vmovl_u8(uv2.1);
        let (uv_r_lo, uv_g_lo, uv_b_lo, uv_r_hi, uv_g_hi, uv_b_hi) =
            folded_uv_terms!(u16v, v16v, rb_s, gb_s, bb_s, k0, k1, k2, SKIP_ZERO_UV);
        let shr = |v| vshlq_s32(v, neg_shift);
        let y2_0 = vld2_u8(y0_ptr.add(pair_idx * 2));
        let ye16_0 = vmovl_u8(y2_0.0);
        let yo16_0 = vmovl_u8(y2_0.1);
        folded_finish_row!(
            ye16_0,
            yo16_0,
            uv_r_lo,
            uv_g_lo,
            uv_b_lo,
            uv_r_hi,
            uv_g_hi,
            uv_b_hi,
            k0,
            alpha_v,
            dst0_ptr.add(pair_idx * 8),
            shr
        );
        let y2_1 = vld2_u8(y1_ptr.add(pair_idx * 2));
        let ye16_1 = vmovl_u8(y2_1.0);
        let yo16_1 = vmovl_u8(y2_1.1);
        folded_finish_row!(
            ye16_1,
            yo16_1,
            uv_r_lo,
            uv_g_lo,
            uv_b_lo,
            uv_r_hi,
            uv_g_hi,
            uv_b_hi,
            k0,
            alpha_v,
            dst1_ptr.add(pair_idx * 8),
            shr
        );
        pair_idx += 8;
    }
}

pub(super) fn try_yuv420_folded(
    dst_pairs: &mut [u8],
    y_pairs: &[u8],
    u: &[u8],
    v: &[u8],
    pairs: usize,
    m: &MatrixFast,
    alpha: u8,
) -> Option<usize> {
    let f = FoldedYuvMatrix::from_fast(m)?;
    let zero_uv = f.kru == 0 && f.kbv == 0;
    let aligned_pairs = pairs & !7;
    // SAFETY: `aligned_pairs <= pairs` guarantees `aligned_pairs * 2` readable bytes in `y`,
    // `aligned_pairs` bytes in `u`/`v`, and `aligned_pairs * 8` writable bytes in `dst_pairs`.
    unsafe {
        let (dp, yp, up, vp) = (dst_pairs.as_mut_ptr(), y_pairs.as_ptr(), u.as_ptr(), v.as_ptr());
        match (f.total_shift, zero_uv) {
            (17, true) => neon_yuv420_folded_row_const::<17, true>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (17, false) => neon_yuv420_folded_row_const::<17, false>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (16, true) => neon_yuv420_folded_row_const::<16, true>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (16, false) => neon_yuv420_folded_row_const::<16, false>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (18, true) => neon_yuv420_folded_row_const::<18, true>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (18, false) => neon_yuv420_folded_row_const::<18, false>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (10, true) => neon_yuv420_folded_row_const::<10, true>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (10, false) => neon_yuv420_folded_row_const::<10, false>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (_, true) => neon_yuv420_folded_row_dyn::<true>(dp, yp, up, vp, aligned_pairs, &f, alpha),
            (_, false) => neon_yuv420_folded_row_dyn::<false>(dp, yp, up, vp, aligned_pairs, &f, alpha),
        }
    }
    Some(aligned_pairs)
}

pub(super) fn try_nv12_folded(
    dst_pairs: &mut [u8],
    y_pairs: &[u8],
    uv: &[u8],
    pairs: usize,
    m: &MatrixFast,
    alpha: u8,
) -> Option<usize> {
    let f = FoldedYuvMatrix::from_fast(m)?;
    let zero_uv = f.kru == 0 && f.kbv == 0;
    let aligned_pairs = pairs & !7;
    // SAFETY: `aligned_pairs <= pairs` guarantees `aligned_pairs * 2` readable bytes in `y`/`uv`
    // and `aligned_pairs * 8` writable bytes in `dst_pairs`.
    unsafe {
        let (dp, yp, uvp) = (dst_pairs.as_mut_ptr(), y_pairs.as_ptr(), uv.as_ptr());
        match (f.total_shift, zero_uv) {
            (17, true) => neon_nv12_folded_row_const::<17, true>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (17, false) => neon_nv12_folded_row_const::<17, false>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (16, true) => neon_nv12_folded_row_const::<16, true>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (16, false) => neon_nv12_folded_row_const::<16, false>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (18, true) => neon_nv12_folded_row_const::<18, true>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (18, false) => neon_nv12_folded_row_const::<18, false>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (10, true) => neon_nv12_folded_row_const::<10, true>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (10, false) => neon_nv12_folded_row_const::<10, false>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (_, true) => neon_nv12_folded_row_dyn::<true>(dp, yp, uvp, aligned_pairs, &f, alpha),
            (_, false) => neon_nv12_folded_row_dyn::<false>(dp, yp, uvp, aligned_pairs, &f, alpha),
        }
    }
    Some(aligned_pairs)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_nv12_folded_pair(
    dst0: &mut [u8],
    dst1: &mut [u8],
    y0: &[u8],
    y1: &[u8],
    uv: &[u8],
    m: &MatrixFast,
    alpha: u8,
) -> bool {
    let Some(f) = FoldedYuvMatrix::from_fast(m) else {
        return false;
    };
    let n = y0.len().min(y1.len());
    let pairs = n / 2;
    let (y0_pairs, y0_tail) = y0[..n].split_at(pairs * 2);
    let (y1_pairs, y1_tail) = y1[..n].split_at(pairs * 2);
    let (dst0_pairs, dst0_tail) = dst0[..n * 4].split_at_mut(pairs * 8);
    let (dst1_pairs, dst1_tail) = dst1[..n * 4].split_at_mut(pairs * 8);
    let zero_uv = f.kru == 0 && f.kbv == 0;
    let aligned_pairs = pairs & !7;
    // SAFETY: `aligned_pairs <= pairs` guarantees `aligned_pairs * 2` readable bytes in `y0`/`y1`/`uv`
    // and `aligned_pairs * 8` writable bytes in `dst0_pairs`/`dst1_pairs`.
    unsafe {
        let (d0p, d1p, y0p, y1p, uvp) =
            (dst0_pairs.as_mut_ptr(), dst1_pairs.as_mut_ptr(), y0_pairs.as_ptr(), y1_pairs.as_ptr(), uv.as_ptr());
        match (f.total_shift, zero_uv) {
            (17, true) => neon_nv12_folded_pair_const::<17, true>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (17, false) => neon_nv12_folded_pair_const::<17, false>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (16, true) => neon_nv12_folded_pair_const::<16, true>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (16, false) => neon_nv12_folded_pair_const::<16, false>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (18, true) => neon_nv12_folded_pair_const::<18, true>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (18, false) => neon_nv12_folded_pair_const::<18, false>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (10, true) => neon_nv12_folded_pair_const::<10, true>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (10, false) => neon_nv12_folded_pair_const::<10, false>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (_, true) => neon_nv12_folded_pair_dyn::<true>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
            (_, false) => neon_nv12_folded_pair_dyn::<false>(d0p, d1p, y0p, y1p, uvp, aligned_pairs, &f, alpha),
        }
    }
    let (r0c, r1c, r2c) = (&m.coeff[0], &m.coeff[1], &m.coeff[2]);
    let (shift, lo, hi) = (m.shift, m.lo, m.hi);
    for ((((out0, out1), yp0), yp1), uvp) in dst0_pairs[aligned_pairs * 8..]
        .chunks_exact_mut(8)
        .zip(dst1_pairs[aligned_pairs * 8..].chunks_exact_mut(8))
        .zip(y0_pairs[aligned_pairs * 2..].chunks_exact(2))
        .zip(y1_pairs[aligned_pairs * 2..].chunks_exact(2))
        .zip(uv[aligned_pairs * 2..].chunks_exact(2))
    {
        let (ui, vi) = (uvp[0] as i32, uvp[1] as i32);
        let uv0 = ui * r0c[1] + vi * r0c[2];
        let uv1 = ui * r1c[1] + vi * r1c[2];
        let uv2 = ui * r2c[1] + vi * r2c[2];
        for (out, yp) in [(out0, yp0), (out1, yp1)] {
            let y_a = yp[0] as i32;
            out[0] = ((((y_a * r0c[0] + uv0) >> shift) + r0c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
            out[1] = ((((y_a * r1c[0] + uv1) >> shift) + r1c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
            out[2] = ((((y_a * r2c[0] + uv2) >> shift) + r2c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
            out[3] = alpha;
            let y_b = yp[1] as i32;
            out[4] = ((((y_b * r0c[0] + uv0) >> shift) + r0c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
            out[5] = ((((y_b * r1c[0] + uv1) >> shift) + r1c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
            out[6] = ((((y_b * r2c[0] + uv2) >> shift) + r2c[3]) >> 8).clamp(lo, hi).wrapping_shr(2) as u8;
            out[7] = alpha;
        }
    }
    if let (Some(&yy0), Some(&yy1)) = (y0_tail.first(), y1_tail.first()) {
        let (uu, vv) = (uv[pairs * 2], uv[pairs * 2 + 1]);
        for (dst_t, yy) in [(dst0_tail, yy0), (dst1_tail, yy1)] {
            let rgb = m.eval(yy, uu, vv);
            dst_t[0] = rgb[0];
            dst_t[1] = rgb[1];
            dst_t[2] = rgb[2];
            dst_t[3] = alpha;
        }
    }
    true
}
