//! Pixel work of VIC: YUV to RGB, the slot colour matrix, scaling.
//!
//! Channel convention of the hardware (Ryujinx `Blender`, MIT license): a YUV picture has Y in the first
//! channel, U in the second and V in the third; the slot colour matrix turns it into R, G, B. When the slot
//! has no matrix, the pixels pass unchanged, unless a YUV picture goes to an RGB output: then the default
//! conversion of this module (BT.601, limited range) runs.

use alloc::vec::Vec;

use super::config::{Matrix, SlotCfg};

/// A picture with four 8-bit channels per pixel (Y U V A, or R G B A).
#[derive(Clone, Debug, Default)]
pub struct Pic {
    pub width: usize,
    pub height: usize,
    pub px: Vec<[u8; 4]>,
    /// `true` when the channels are Y, U, V.
    pub yuv: bool,
}

/// The colour spaces of the default conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    Bt601,
    Bt709,
}

fn clamp8(v: i32) -> u8 {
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

/// Applies a colour matrix to 10-bit channels (`MatrixMultiply` of Ryujinx).
fn apply_matrix(m: &Matrix, c: [i64; 3]) -> [i64; 3] {
    let mut out = [0i64; 3];
    for (o, row) in out.iter_mut().zip(m.coeff.iter()) {
        let sum = c[0] * row[0] as i64 + c[1] * row[1] as i64 + c[2] * row[2] as i64;
        *o = (((sum >> m.shift.min(31)) + row[3] as i64) >> 8) as i64;
    }
    out
}

/// What `draw` needs from the slot.
pub struct Draw<'a> {
    pub slot: &'a SlotCfg,
    /// Convert YUV to RGB with the default conversion when the slot has no matrix.
    pub default_convert: bool,
    pub color_space: ColorSpace,
}

fn shade(c: [u8; 3], d: &Draw<'_>) -> [u8; 3] {
    let m = &d.slot.matrix;
    if m.enable {
        let x = [(c[0] as i64) << 2, (c[1] as i64) << 2, (c[2] as i64) << 2];
        let r = apply_matrix(m, x);
        let hi = if d.slot.clamp_high == 0 { 1023 } else { d.slot.clamp_high as i64 };
        let lo = (d.slot.clamp_low as i64).min(hi);
        return [(r[0].clamp(lo, hi) >> 2) as u8, (r[1].clamp(lo, hi) >> 2) as u8, (r[2].clamp(lo, hi) >> 2) as u8];
    }
    if d.default_convert {
        return yuv_to_rgb(c[0], c[1], c[2], d.color_space);
    }
    c
}

/// Position along one axis for the destination index `i` of `n`: 16.16 fixed point in the source, with the
/// first and the last destination pixel on the first and the last source position (the convention of the
/// libdrm tests: source right = `(width - 1) << 16`).
fn position(i: i64, n: i64, from: i64, to: i64, max: i64) -> (usize, usize, u32) {
    let pos = if n > 1 { from + i * (to - from) / (n - 1) } else { from };
    let pos = pos.clamp(0, max << 16);
    let x0 = (pos >> 16) as usize;
    (x0, (x0 + 1).min(max as usize), ((pos >> 8) & 0xff) as u32)
}

fn lerp(a: u8, b: u8, f: u32) -> u32 {
    a as u32 * (256 - f) + b as u32 * f
}

/// Draws `pic` into `canvas` (`cw` x `ch` pixels, R G B A) inside the destination rectangle of the slot,
/// clipped to the canvas. Returns the number of pixels written; 0 for an empty or refused rectangle.
pub fn draw(canvas: &mut [[u8; 4]], cw: usize, ch: usize, pic: &Pic, d: &Draw<'_>) -> usize {
    let s = d.slot;
    if pic.width == 0 || pic.height == 0 || pic.px.len() < pic.width * pic.height {
        return 0;
    }
    let (dl, mut dr, dt, mut db) = (s.dst[0] as i64, s.dst[1] as i64, s.dst[2] as i64, s.dst[3] as i64);
    if s.dst.iter().all(|&v| v == 0) {
        dr = cw as i64 - 1;
        db = ch as i64 - 1;
    }
    let (mut sl, mut sr, mut st, mut sb) = (s.src[0] as i64, s.src[1] as i64, s.src[2] as i64, s.src[3] as i64);
    if s.src.iter().all(|&v| v == 0) {
        sr = (pic.width as i64 - 1) << 16;
        sb = (pic.height as i64 - 1) << 16;
    }
    if dr < dl || db < dt || sr < sl || sb < st {
        return 0;
    }
    let (dw, dh) = (dr - dl + 1, db - dt + 1);
    let (mw, mh) = (pic.width as i64 - 1, pic.height as i64 - 1);
    sl = sl.min(mw << 16);
    sr = sr.min(mw << 16);
    st = st.min(mh << 16);
    sb = sb.min(mh << 16);
    let alpha = if s.constant_alpha { (s.planar_alpha >> 2) as u8 } else { 255 };

    if sr - sl == (dw - 1) << 16 && sb - st == (dh - 1) << 16 && (sl & 0xffff) == 0 && (st & 0xffff) == 0 {
        return copy_1to1(canvas, cw, ch, pic, d, [dl, dt, dw, dh], [sl >> 16, st >> 16], alpha);
    }
    let xs: Vec<(usize, usize, u32)> = (0..dw).map(|i| position(i, dw, sl, sr, mw)).collect();
    let mut written = 0;
    for j in 0..dh {
        let oy = dt + j;
        if oy < 0 || oy >= ch as i64 {
            continue;
        }
        let (y0, y1, fy) = position(j, dh, st, sb, mh);
        let row0 = y0 * pic.width;
        let row1 = y1 * pic.width;
        for (i, &(x0, x1, fx)) in xs.iter().enumerate() {
            let ox = dl + i as i64;
            if ox < 0 || ox >= cw as i64 {
                continue;
            }
            let (Some(a), Some(b), Some(c), Some(e)) =
                (pic.px.get(row0 + x0), pic.px.get(row0 + x1), pic.px.get(row1 + x0), pic.px.get(row1 + x1))
            else {
                continue;
            };
            let mut v = [0u8; 3];
            for k in 0..3 {
                let top = lerp(a[k], b[k], fx);
                let bot = lerp(c[k], e[k], fx);
                v[k] = ((top * (256 - fy) + bot * fy + 32768) >> 16) as u8;
            }
            let rgb = shade(v, d);
            if let Some(p) = canvas.get_mut(oy as usize * cw + ox as usize) {
                *p = [rgb[0], rgb[1], rgb[2], alpha];
                written += 1;
            }
        }
    }
    written
}

/// The colour space of the default conversion when the slot has no matrix: HD pictures (720 lines or more,
/// or 1280 columns or more) are BT.709, the rest BT.601 (the usual rule of video players).
pub fn pick_color_space(width: usize, height: usize) -> ColorSpace {
    if height >= 720 || width >= 1280 { ColorSpace::Bt709 } else { ColorSpace::Bt601 }
}

/// The unscaled path: rows are sliced once, so the inner loop has no bounds checks. `dst` is
/// `[left, top, width, height]`, `src0` the integer source position of the first destination pixel.
fn copy_1to1(
    canvas: &mut [[u8; 4]],
    cw: usize,
    ch: usize,
    pic: &Pic,
    d: &Draw<'_>,
    dst: [i64; 4],
    src0: [i64; 2],
    alpha: u8,
) -> usize {
    let [dl, dt, dw, dh] = dst;
    let ox0 = dl.max(0);
    let ox1 = (dl + dw).min(cw as i64).min(dl + pic.width as i64 - src0[0]);
    if ox1 <= ox0 {
        return 0;
    }
    let n = (ox1 - ox0) as usize;
    let sx = (src0[0] + (ox0 - dl)) as usize;
    let mut written = 0;
    for j in 0..dh {
        let (oy, sy) = (dt + j, src0[1] + j);
        if oy < 0 || oy >= ch as i64 || sy >= pic.height as i64 {
            continue;
        }
        let s = sy as usize * pic.width + sx;
        let o = oy as usize * cw + ox0 as usize;
        let (Some(src), Some(out)) = (pic.px.get(s..s + n), canvas.get_mut(o..o + n)) else { continue };
        if !d.slot.matrix.enable && !d.default_convert {
            for (p, q) in out.iter_mut().zip(src) {
                *p = [q[0], q[1], q[2], alpha];
            }
        } else {
            for (p, q) in out.iter_mut().zip(src) {
                let rgb = shade([q[0], q[1], q[2]], d);
                *p = [rgb[0], rgb[1], rgb[2], alpha];
            }
        }
        written += n;
    }
    written
}
