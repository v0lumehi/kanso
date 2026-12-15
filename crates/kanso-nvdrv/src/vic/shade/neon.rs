//! AArch64 NEON row shading kernels for YUV 4:2:0 / NV12 -> RGBA/BGRA conversion.

use super::MatrixFast;

#[inline(always)]
pub(super) unsafe fn store_16_rgba(
    dst_ptr: *mut u8,
    r_ev: core::arch::aarch64::uint8x8_t,
    r_od: core::arch::aarch64::uint8x8_t,
    g_ev: core::arch::aarch64::uint8x8_t,
    g_od: core::arch::aarch64::uint8x8_t,
    b_ev: core::arch::aarch64::uint8x8_t,
    b_od: core::arch::aarch64::uint8x8_t,
    alpha_v: core::arch::aarch64::uint8x16_t,
    bgr: bool,
) {
    use core::arch::aarch64::{uint8x16x4_t, vcombine_u8, vst4q_u8, vzip1_u8, vzip2_u8};
    let r = vcombine_u8(vzip1_u8(r_ev, r_od), vzip2_u8(r_ev, r_od));
    let g = vcombine_u8(vzip1_u8(g_ev, g_od), vzip2_u8(g_ev, g_od));
    let b = vcombine_u8(vzip1_u8(b_ev, b_od), vzip2_u8(b_ev, b_od));
    let packed = if bgr { uint8x16x4_t(b, g, r, alpha_v) } else { uint8x16x4_t(r, g, b, alpha_v) };
    vst4q_u8(dst_ptr, packed);
}

#[inline(always)]
pub(super) unsafe fn neon_default_block_16<
    const RV: i32,
    const GU: i32,
    const GV: i32,
    const BU: i32,
    const BGR: bool,
>(
    y_ev_u8: core::arch::aarch64::uint8x8_t,
    y_od_u8: core::arch::aarch64::uint8x8_t,
    u_u8: core::arch::aarch64::uint8x8_t,
    v_u8: core::arch::aarch64::uint8x8_t,
    alpha_v: core::arch::aarch64::uint8x16_t,
    dst_ptr: *mut u8,
) {
    use core::arch::aarch64::*;
    let c16 = vdupq_n_s16(16);
    let c128 = vdupq_n_s16(128);
    let c_ev = vsubq_s16(vreinterpretq_s16_u16(vmovl_u8(y_ev_u8)), c16);
    let c_od = vsubq_s16(vreinterpretq_s16_u16(vmovl_u8(y_od_u8)), c16);
    let d16 = vsubq_s16(vreinterpretq_s16_u16(vmovl_u8(u_u8)), c128);
    let e16 = vsubq_s16(vreinterpretq_s16_u16(vmovl_u8(v_u8)), c128);

    let rv = vdup_n_s16(RV as i16);
    let gu = vdup_n_s16(GU as i16);
    let gv = vdup_n_s16(GV as i16);
    let bu = vdup_n_s16(BU as i16);
    let k298 = vdup_n_s16(298);
    let bias = vdupq_n_s32(128);

    macro_rules! half {
        ($c_ev4:expr, $c_od4:expr, $d4:expr, $e4:expr) => {{
            let r_uv = vmlal_s16(bias, $e4, rv);
            let g_uv = vmlsl_s16(vmlsl_s16(bias, $d4, gu), $e4, gv);
            let b_uv = vmlal_s16(bias, $d4, bu);
            let yy_ev = vmull_s16($c_ev4, k298);
            let yy_od = vmull_s16($c_od4, k298);
            (
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_ev, r_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_od, r_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_ev, g_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_od, g_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_ev, b_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_od, b_uv))),
            )
        }};
    }

    let (r0e, r0o, g0e, g0o, b0e, b0o) =
        half!(vget_low_s16(c_ev), vget_low_s16(c_od), vget_low_s16(d16), vget_low_s16(e16));
    let (r1e, r1o, g1e, g1o, b1e, b1o) =
        half!(vget_high_s16(c_ev), vget_high_s16(c_od), vget_high_s16(d16), vget_high_s16(e16));

    store_16_rgba(
        dst_ptr,
        vqmovn_u16(vcombine_u16(r0e, r1e)),
        vqmovn_u16(vcombine_u16(r0o, r1o)),
        vqmovn_u16(vcombine_u16(g0e, g1e)),
        vqmovn_u16(vcombine_u16(g0o, g1o)),
        vqmovn_u16(vcombine_u16(b0e, b1e)),
        vqmovn_u16(vcombine_u16(b0o, b1o)),
        alpha_v,
        BGR,
    );
}

#[inline(always)]
pub(super) unsafe fn neon_matrix_shift0_block_16(
    y_ev_u8: core::arch::aarch64::uint8x8_t,
    y_od_u8: core::arch::aarch64::uint8x8_t,
    u_u8: core::arch::aarch64::uint8x8_t,
    v_u8: core::arch::aarch64::uint8x8_t,
    m: &MatrixFast,
    alpha_v: core::arch::aarch64::uint8x16_t,
    dst_ptr: *mut u8,
) {
    use core::arch::aarch64::*;
    let ye16 = vreinterpretq_s16_u16(vmovl_u8(y_ev_u8));
    let yo16 = vreinterpretq_s16_u16(vmovl_u8(y_od_u8));
    let u16v = vreinterpretq_s16_u16(vmovl_u8(u_u8));
    let v16v = vreinterpretq_s16_u16(vmovl_u8(v_u8));

    let ky = vdup_n_s16((m.coeff[0][0] >> 2) as i16);
    let kru = vdup_n_s16((m.coeff[0][1] >> 2) as i16);
    let krv = vdup_n_s16((m.coeff[0][2] >> 2) as i16);
    let rb = vdupq_n_s32(m.coeff[0][3] >> 2);
    let kgu = vdup_n_s16((m.coeff[1][1] >> 2) as i16);
    let kgv = vdup_n_s16((m.coeff[1][2] >> 2) as i16);
    let gb = vdupq_n_s32(m.coeff[1][3] >> 2);
    let kbu = vdup_n_s16((m.coeff[2][1] >> 2) as i16);
    let kbv = vdup_n_s16((m.coeff[2][2] >> 2) as i16);
    let bb = vdupq_n_s32(m.coeff[2][3] >> 2);

    macro_rules! half {
        ($ye4:expr, $yo4:expr, $u4:expr, $v4:expr) => {{
            let yy_ev = vmull_s16($ye4, ky);
            let yy_od = vmull_s16($yo4, ky);
            let r_uv = vmlal_s16(vmlal_s16(rb, $u4, kru), $v4, krv);
            let g_uv = vmlal_s16(vmlal_s16(gb, $u4, kgu), $v4, kgv);
            let b_uv = vmlal_s16(vmlal_s16(bb, $u4, kbu), $v4, kbv);
            (
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_ev, r_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_od, r_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_ev, g_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_od, g_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_ev, b_uv))),
                vqmovun_s32(vshrq_n_s32::<8>(vaddq_s32(yy_od, b_uv))),
            )
        }};
    }

    let (r0e, r0o, g0e, g0o, b0e, b0o) =
        half!(vget_low_s16(ye16), vget_low_s16(yo16), vget_low_s16(u16v), vget_low_s16(v16v));
    let (r1e, r1o, g1e, g1o, b1e, b1o) =
        half!(vget_high_s16(ye16), vget_high_s16(yo16), vget_high_s16(u16v), vget_high_s16(v16v));

    store_16_rgba(
        dst_ptr,
        vqmovn_u16(vcombine_u16(r0e, r1e)),
        vqmovn_u16(vcombine_u16(r0o, r1o)),
        vqmovn_u16(vcombine_u16(g0e, g1e)),
        vqmovn_u16(vcombine_u16(g0o, g1o)),
        vqmovn_u16(vcombine_u16(b0e, b1e)),
        vqmovn_u16(vcombine_u16(b0o, b1o)),
        alpha_v,
        false,
    );
}

#[inline(always)]
pub(super) unsafe fn neon_matrix_block_16(
    y_ev_u8: core::arch::aarch64::uint8x8_t,
    y_od_u8: core::arch::aarch64::uint8x8_t,
    u_u8: core::arch::aarch64::uint8x8_t,
    v_u8: core::arch::aarch64::uint8x8_t,
    m: &MatrixFast,
    alpha_v: core::arch::aarch64::uint8x16_t,
    dst_ptr: *mut u8,
) {
    use core::arch::aarch64::*;
    let ye16 = vmovl_u8(y_ev_u8);
    let yo16 = vmovl_u8(y_od_u8);
    let u16v = vmovl_u8(u_u8);
    let v16v = vmovl_u8(v_u8);

    let (r0c, r1c, r2c) = (&m.coeff[0], &m.coeff[1], &m.coeff[2]);
    let neg_shift = vdupq_n_s32(-(m.shift as i32));
    let lo_v = vdupq_n_s32(m.lo);
    let hi_v = vdupq_n_s32(m.hi);
    let c0_0 = vdupq_n_s32(r0c[0]);
    let c0_1 = vdupq_n_s32(r0c[1]);
    let c0_2 = vdupq_n_s32(r0c[2]);
    let c0_3 = vdupq_n_s32(r0c[3]);
    let c1_0 = vdupq_n_s32(r1c[0]);
    let c1_1 = vdupq_n_s32(r1c[1]);
    let c1_2 = vdupq_n_s32(r1c[2]);
    let c1_3 = vdupq_n_s32(r1c[3]);
    let c2_0 = vdupq_n_s32(r2c[0]);
    let c2_1 = vdupq_n_s32(r2c[1]);
    let c2_2 = vdupq_n_s32(r2c[2]);
    let c2_3 = vdupq_n_s32(r2c[3]);

    macro_rules! finish_chan {
        ($y_ev:expr, $y_od:expr, $uv:expr, $k0:expr, $k3:expr) => {{
            let se = vaddq_s32(vshlq_s32(vmlaq_s32($uv, $y_ev, $k0), neg_shift), $k3);
            let so = vaddq_s32(vshlq_s32(vmlaq_s32($uv, $y_od, $k0), neg_shift), $k3);
            let ce = vmaxq_s32(lo_v, vminq_s32(hi_v, vshrq_n_s32::<8>(se)));
            let co = vmaxq_s32(lo_v, vminq_s32(hi_v, vshrq_n_s32::<8>(so)));
            (vqmovun_s32(vshrq_n_s32::<2>(ce)), vqmovun_s32(vshrq_n_s32::<2>(co)))
        }};
    }

    macro_rules! half {
        ($ye4:expr, $yo4:expr, $u4:expr, $v4:expr) => {{
            let ye32 = vreinterpretq_s32_u32(vmovl_u16($ye4));
            let yo32 = vreinterpretq_s32_u32(vmovl_u16($yo4));
            let u32v = vreinterpretq_s32_u32(vmovl_u16($u4));
            let v32v = vreinterpretq_s32_u32(vmovl_u16($v4));
            let uv0 = vmlaq_s32(vmulq_s32(u32v, c0_1), v32v, c0_2);
            let uv1 = vmlaq_s32(vmulq_s32(u32v, c1_1), v32v, c1_2);
            let uv2 = vmlaq_s32(vmulq_s32(u32v, c2_1), v32v, c2_2);
            let (p0e, p0o) = finish_chan!(ye32, yo32, uv0, c0_0, c0_3);
            let (p1e, p1o) = finish_chan!(ye32, yo32, uv1, c1_0, c1_3);
            let (p2e, p2o) = finish_chan!(ye32, yo32, uv2, c2_0, c2_3);
            (p0e, p0o, p1e, p1o, p2e, p2o)
        }};
    }

    let (p00e, p00o, p01e, p01o, p02e, p02o) =
        half!(vget_low_u16(ye16), vget_low_u16(yo16), vget_low_u16(u16v), vget_low_u16(v16v));
    let (p10e, p10o, p11e, p11o, p12e, p12o) =
        half!(vget_high_u16(ye16), vget_high_u16(yo16), vget_high_u16(u16v), vget_high_u16(v16v));

    store_16_rgba(
        dst_ptr,
        vqmovn_u16(vcombine_u16(p00e, p10e)),
        vqmovn_u16(vcombine_u16(p00o, p10o)),
        vqmovn_u16(vcombine_u16(p01e, p11e)),
        vqmovn_u16(vcombine_u16(p01o, p11o)),
        vqmovn_u16(vcombine_u16(p02e, p12e)),
        vqmovn_u16(vcombine_u16(p02o, p12o)),
        alpha_v,
        false,
    );
}
