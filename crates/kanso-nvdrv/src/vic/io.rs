//! Reading the input pictures of VIC and writing its output surface.
//!
//! Plane geometry follows Ryujinx (`SurfaceReader`, `SurfaceWriter`, MIT license): the width of a plane in
//! the config is the width in pixels of the memory plane, the pitch of a linear plane is that width in bytes
//! rounded up to 256, and the block height is `1 << block_height` GOBs. A block kind of 0 is pitch.

use alloc::vec::Vec;

use crate::engine::{EngineHost, FrameStore};
use crate::surface::{
    block_linear_needs_zero, plane_layout_size, read_plane_with, vic_pitch, write_plane_with, write_row_bl, Layout,
    MAX_BLOCK_HEIGHT,
};
use crate::video::DecodedFrame;

use super::config::{fmt, OutputCfg, SlotCfg};

/// Largest picture side that VIC handles here.
pub const MAX_SIDE: usize = 4096;
/// Largest picture in pixels.
pub const MAX_PIXELS: usize = 4096 * 2304;

/// A planar YUV 4:2:0 source picture borrowing either a [`DecodedFrame`] or [`InputScratch`].
pub struct Yuv420<'a> {
    pub width: usize,
    pub height: usize,
    pub y: &'a [u8],
    pub y_stride: usize,
    pub u: &'a [u8],
    pub v: &'a [u8],
    pub uv_stride: usize,
}

/// A semi-planar NV12 source picture borrowing a [`DecodedFrame`].
pub struct Nv12<'a> {
    pub width: usize,
    pub height: usize,
    pub y: &'a [u8],
    pub y_stride: usize,
    pub uv: &'a [u8],
    pub uv_stride: usize,
}

/// An RGBA source picture borrowing [`InputScratch`] (4 bytes per pixel: R, G, B, A).
pub struct Rgba<'a> {
    pub width: usize,
    pub height: usize,
    pub data: &'a [u8],
    pub stride: usize,
}

/// An input picture ready for conversion or scaling without expanding to `[u8; 4]` per pixel.
pub enum Source<'a> {
    Yuv(Yuv420<'a>),
    Rgba(Rgba<'a>),
}

impl Source<'_> {
    pub fn width(&self) -> usize {
        match self {
            Self::Yuv(p) => p.width,
            Self::Rgba(p) => p.width,
        }
    }

    pub fn height(&self) -> usize {
        match self {
            Self::Yuv(p) => p.height,
            Self::Rgba(p) => p.height,
        }
    }

    pub fn is_yuv(&self) -> bool {
        matches!(self, Self::Yuv(_))
    }
}

/// Reusable scratch buffers for reading input surfaces from host memory.
#[derive(Default)]
pub struct InputScratch {
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub uv: Vec<u8>,
    pub tmp: Vec<u8>,
}

/// Reusable scratch buffers for compositing and writing output planes.
#[derive(Default)]
pub struct WorkScratch {
    pub canvas: Vec<[u8; 4]>,
    pub plane0: Vec<u8>,
    pub plane1: Vec<u8>,
    pub row_y: Vec<u8>,
    pub row_u: Vec<u8>,
    pub row_v: Vec<u8>,
    pub row_rgba: Vec<u8>,
    pub xs: Vec<(usize, usize, u32)>,
    pub tmp: Vec<u8>,
}

/// The layout of a plane of `width_bytes` bytes per row.
pub(crate) fn layout(kind: u32, block_height: u32, width_bytes: usize) -> Result<Layout, &'static str> {
    if kind == 0 {
        return Ok(Layout::Pitch { pitch: vic_pitch(width_bytes) as u32 });
    }
    let bh = 1usize << block_height.min(8);
    if bh > MAX_BLOCK_HEIGHT {
        return Err("block height too large");
    }
    Ok(Layout::BlockLinear { block_height: bh as u32 })
}

/// A picture size from the config (fields hold size less one). `luma` is the width of the memory plane.
pub(crate) fn size(w: u32, h: u32) -> Result<(usize, usize), &'static str> {
    let (w, h) = (w as usize + 1, h as usize + 1);
    if w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
        return Err("picture too large");
    }
    Ok((w, h))
}

/// The size in pixels of a chroma plane: from the config when it fits, else half the luma plane (a game
/// writes 16383 for "not used").
pub(crate) fn chroma_dims(cw: u32, ch: u32, lw: usize, lh: usize) -> (usize, usize) {
    let (cw, ch) = (cw as usize + 1, ch as usize + 1);
    let w = if cw <= lw { cw } else { (lw + 1) / 2 };
    let h = if ch <= lh { ch } else { (lh + 1) / 2 };
    (w, h)
}

fn validate_frame(f: &DecodedFrame) -> Result<Yuv420<'_>, &'static str> {
    let (w, h) = (f.width as usize, f.height as usize);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
        return Err("decoded frame has a bad size");
    }
    let (ls, cs) = (f.luma_stride as usize, f.chroma_stride as usize);
    let luma_end = (h - 1).checked_mul(ls).and_then(|o| o.checked_add(w));
    if luma_end.is_none_or(|end| end > f.luma.len()) {
        return Err("decoded frame luma is short");
    }
    let ch = (h - 1) / 2;
    let cw = w.div_ceil(2);
    let chroma_end = ch.checked_mul(cs).and_then(|o| o.checked_add(cw));
    if chroma_end.is_none_or(|end| end > f.cb.len() || end > f.cr.len()) {
        return Err("decoded frame chroma is short");
    }
    Ok(Yuv420 { width: w, height: h, y: &f.luma, y_stride: ls, u: &f.cb, v: &f.cr, uv_stride: cs })
}

/// Validates and borrows an NV12 [`DecodedFrame`] when `f.uv` is populated; returns `None` for planar frames.
pub(crate) fn validate_nv12_frame(f: &DecodedFrame) -> Option<Result<Nv12<'_>, &'static str>> {
    if f.uv.is_empty() {
        return None;
    }
    let (w, h) = (f.width as usize, f.height as usize);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
        return Some(Err("decoded frame has a bad size"));
    }
    let (ls, cs) = (f.luma_stride as usize, f.chroma_stride as usize);
    let luma_end = (h - 1).checked_mul(ls).and_then(|o| o.checked_add(w));
    if luma_end.is_none_or(|end| end > f.luma.len()) {
        return Some(Err("decoded frame luma is short"));
    }
    let ch = (h - 1) / 2;
    let cw_bytes = w.div_ceil(2) * 2;
    let uv_end = ch.checked_mul(cs).and_then(|o| o.checked_add(cw_bytes));
    if uv_end.is_none_or(|end| end > f.uv.len()) {
        return Some(Err("decoded frame chroma is short"));
    }
    Some(Ok(Nv12 { width: w, height: h, y: &f.luma, y_stride: ls, uv: &f.uv, uv_stride: cs }))
}

/// Gets the picture of an input slot: a frame that NVDEC decoded, or the surface in memory.
pub fn read_source<'a>(
    host: &mut dyn EngineHost,
    frames: &'a FrameStore,
    s: &SlotCfg,
    offsets: [u32; 3],
    input: &'a mut InputScratch,
) -> Result<Source<'a>, &'static str> {
    let luma_iova = (offsets[0] as u64) << 8;
    if let Some(f) = frames.get(luma_iova) {
        if let Some(res) = validate_nv12_frame(f) {
            let nv12 = res?;
            let cw = nv12.width.div_ceil(2);
            let ch = nv12.height.div_ceil(2);
            input.u.resize(cw * ch, 0);
            input.v.resize(cw * ch, 0);
            for cy in 0..ch {
                let row = &nv12.uv[cy * nv12.uv_stride..cy * nv12.uv_stride + cw * 2];
                let dst_u = &mut input.u[cy * cw..(cy + 1) * cw];
                let dst_v = &mut input.v[cy * cw..(cy + 1) * cw];
                for ((du, dv), pair) in dst_u.iter_mut().zip(dst_v.iter_mut()).zip(row.chunks_exact(2)) {
                    *du = pair[0];
                    *dv = pair[1];
                }
            }
            return Ok(Source::Yuv(Yuv420 {
                width: nv12.width,
                height: nv12.height,
                y: &f.luma,
                y_stride: nv12.y_stride,
                u: &input.u,
                v: &input.v,
                uv_stride: cw,
            }));
        }
        return validate_frame(f).map(Source::Yuv);
    }
    if host.trace() {
        host.log(format_args!(
            "vic: the surface 0x{luma_iova:x} is not in the frame store ({} frames kept); its memory is read",
            frames.len()
        ));
    }
    let (pw, ph) = size(s.width, s.height)?;
    let (lw, lh) = size(s.luma_width, s.luma_height)?;
    let (pw, ph) = (pw.min(lw), ph.min(lh));
    match s.format {
        fmt::A8B8G8R8 | fmt::X8B8G8R8 | fmt::A8R8G8B8 | fmt::X8R8G8B8 => {
            let lay = layout(s.block_kind, s.block_height, lw * 4)?;
            if !read_plane_with(host, luma_iova, lw * 4, ph, lay, &mut input.y, &mut input.tmp) {
                return Err("input surface not readable");
            }
            let bgr = matches!(s.format, fmt::A8R8G8B8 | fmt::X8R8G8B8);
            let opaque = matches!(s.format, fmt::X8B8G8R8 | fmt::X8R8G8B8);
            if bgr || opaque {
                let row_bytes = lw * 4;
                for row in input.y[..ph * row_bytes].chunks_exact_mut(row_bytes) {
                    for px in row[..pw * 4].chunks_exact_mut(4) {
                        if bgr {
                            px.swap(0, 2);
                        }
                        if opaque {
                            px[3] = 255;
                        }
                    }
                }
            }
            Ok(Source::Rgba(Rgba { width: pw, height: ph, data: &input.y, stride: lw * 4 }))
        }
        fmt::Y8_V8U8_N420 | fmt::Y8_U8V8_N420 | fmt::Y8_U8_V8_N420 => {
            let planar = s.format == fmt::Y8_U8_V8_N420;
            let (cw, ch) = chroma_dims(s.chroma_width, s.chroma_height, lw, lh);
            let (need_w, need_h) = ((pw + 1) / 2, (ph + 1) / 2);
            if cw < need_w || ch < need_h {
                return Err("chroma plane too small");
            }
            let lay = layout(s.block_kind, s.block_height, lw)?;
            if !read_plane_with(host, luma_iova, lw, ph, lay, &mut input.y, &mut input.tmp) {
                return Err("luma plane not readable");
            }
            let bpp = if planar { 1 } else { 2 };
            let lay_c = layout(s.block_kind, s.block_height, cw * bpp)?;
            if planar {
                if !read_plane_with(host, (offsets[1] as u64) << 8, cw, need_h, lay_c, &mut input.u, &mut input.tmp) {
                    return Err("chroma plane not readable");
                }
                if !read_plane_with(host, (offsets[2] as u64) << 8, cw, need_h, lay_c, &mut input.v, &mut input.tmp) {
                    return Err("chroma V plane not readable");
                }
                return Ok(Source::Yuv(Yuv420 {
                    width: pw,
                    height: ph,
                    y: &input.y,
                    y_stride: lw,
                    u: &input.u,
                    v: &input.v,
                    uv_stride: cw,
                }));
            }
            if !read_plane_with(host, (offsets[1] as u64) << 8, cw * 2, need_h, lay_c, &mut input.uv, &mut input.tmp) {
                return Err("chroma plane not readable");
            }
            let swap = s.format == fmt::Y8_U8V8_N420;
            let uv_len = need_w * need_h;
            input.u.resize(uv_len, 0);
            input.v.resize(uv_len, 0);
            let cstride = cw * 2;
            for ((src_row, u_row), v_row) in input.uv[..need_h * cstride]
                .chunks_exact(cstride)
                .zip(input.u[..uv_len].chunks_exact_mut(need_w))
                .zip(input.v[..uv_len].chunks_exact_mut(need_w))
            {
                let src_pairs = src_row[..need_w * 2].chunks_exact(2);
                for (pair, (du, dv)) in src_pairs.zip(u_row.iter_mut().zip(v_row.iter_mut())) {
                    *du = if swap { pair[1] } else { pair[0] };
                    *dv = if swap { pair[0] } else { pair[1] };
                }
            }
            Ok(Source::Yuv(Yuv420 {
                width: pw,
                height: ph,
                y: &input.y,
                y_stride: lw,
                u: &input.u,
                v: &input.v,
                uv_stride: need_w,
            }))
        }
        _ => Err("unsupported input pixel format"),
    }
}

/// `true` when the output format is one that [`write_output`] writes.
pub fn output_supported(format: u32) -> bool {
    matches!(
        format,
        fmt::A8B8G8R8 | fmt::X8B8G8R8 | fmt::A8R8G8B8 | fmt::X8R8G8B8 | fmt::Y8_V8U8_N420 | fmt::Y8_U8V8_N420
    )
}

/// `true` when the output is YUV (the canvas holds Y U V and gets no default conversion).
pub fn output_is_yuv(format: u32) -> bool {
    matches!(format, fmt::Y8_V8U8_N420 | fmt::Y8_U8V8_N420)
}

/// Writes an RGBA row from `[u8; 4]` canvas pixels into packed `u8` bytes (with R/B swap when `bgr`).
pub(crate) fn pack_rgba_row(dst: &mut [u8], src: &[[u8; 4]], bgr: bool) {
    if bgr {
        for (d, p) in dst.chunks_exact_mut(4).zip(src) {
            d[0] = p[2];
            d[1] = p[1];
            d[2] = p[0];
            d[3] = p[3];
        }
    } else {
        for (d, p) in dst.chunks_exact_mut(4).zip(src) {
            d[0] = p[0];
            d[1] = p[1];
            d[2] = p[2];
            d[3] = p[3];
        }
    }
}

/// Writes the canvas (`w` x `h`, R G B A, or Y U V A) to the output surface, reusing `work` buffers.
fn write_output_bufs(
    host: &mut dyn EngineHost,
    canvas: &[[u8; 4]],
    w: usize,
    h: usize,
    o: &OutputCfg,
    offsets: [u32; 3],
    plane0: &mut Vec<u8>,
    plane1: &mut Vec<u8>,
    row_rgba: &mut Vec<u8>,
    tmp: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let luma_iova = (offsets[0] as u64) << 8;
    match o.format {
        fmt::A8B8G8R8 | fmt::X8B8G8R8 | fmt::A8R8G8B8 | fmt::X8R8G8B8 => {
            let bgr = matches!(o.format, fmt::A8R8G8B8 | fmt::X8R8G8B8);
            let wb = w * 4;
            let lay = layout(o.block_kind, o.block_height, wb)?;
            let span_len = plane_layout_size(wb, h, lay).ok_or("output surface not writable")?;
            plane0.resize(span_len, 0);
            match lay {
                Layout::Pitch { pitch } => {
                    let pitch = pitch as usize;
                    let buf = &mut plane0[..span_len];
                    for (y, src_row) in canvas[..w * h].chunks_exact(w).enumerate() {
                        let s = y * pitch;
                        pack_rgba_row(&mut buf[s..s + wb], src_row, bgr);
                        if y + 1 < h && pitch > wb {
                            buf[s + wb..s + pitch].fill(0);
                        }
                    }
                    if host.write(luma_iova, buf) {
                        Ok(())
                    } else {
                        Err("output surface not writable")
                    }
                }
                Layout::BlockLinear { block_height } => {
                    let bh = block_height as usize;
                    let span = &mut plane0[..span_len];
                    if block_linear_needs_zero(wb, h, bh) {
                        span.fill(0);
                    }
                    row_rgba.resize(wb, 0);
                    let row = &mut row_rgba[..wb];
                    for (y, src_row) in canvas[..w * h].chunks_exact(w).enumerate() {
                        pack_rgba_row(row, src_row, bgr);
                        if !write_row_bl(span, row, y, wb, bh) {
                            return Err("output surface not writable");
                        }
                    }
                    if host.write(luma_iova, span) {
                        Ok(())
                    } else {
                        Err("output surface not writable")
                    }
                }
            }
        }
        fmt::Y8_V8U8_N420 | fmt::Y8_U8V8_N420 => {
            let (lw, lh) = size(o.luma_width, o.luma_height)?;
            let (cw, ch) = chroma_dims(o.chroma_width, o.chroma_height, lw, lh);
            let copy_w = lw.min(w);
            let copy_h = lh.min(h);
            plane0.resize(lw * lh, 0);
            if copy_w < lw || copy_h < lh {
                plane0[..lw * lh].fill(0);
            }
            for (y, dst_row) in plane0[..copy_h * lw].chunks_exact_mut(lw).enumerate() {
                let src_row = &canvas[y * w..y * w + copy_w];
                for (d, p) in dst_row[..copy_w].iter_mut().zip(src_row) {
                    *d = p[0];
                }
            }
            let swap = o.format == fmt::Y8_U8V8_N420;
            let active_cw = cw.min(w.div_ceil(2));
            let active_ch = ch.min(h.div_ceil(2));
            let uv_stride = cw * 2;
            plane1.resize(uv_stride * ch, 0);
            if active_cw < cw || active_ch < ch {
                plane1[..uv_stride * ch].fill(0);
            }
            for (cy, dst_row) in plane1[..active_ch * uv_stride].chunks_exact_mut(uv_stride).enumerate() {
                let src_row = &canvas[cy * 2 * w..cy * 2 * w + w];
                for (cx, d) in dst_row[..active_cw * 2].chunks_exact_mut(2).enumerate() {
                    let p = src_row[cx * 2];
                    d[0] = if swap { p[2] } else { p[1] };
                    d[1] = if swap { p[1] } else { p[2] };
                }
            }
            let lay = layout(o.block_kind, o.block_height, lw)?;
            if !write_plane_with(host, luma_iova, lw, lh, lay, &plane0[..lw * lh], tmp) {
                return Err("output luma not writable");
            }
            let lay = layout(o.block_kind, o.block_height, uv_stride)?;
            if !write_plane_with(host, (offsets[1] as u64) << 8, uv_stride, ch, lay, &plane1[..uv_stride * ch], tmp) {
                return Err("output chroma not writable");
            }
            Ok(())
        }
        _ => Err("unsupported output pixel format"),
    }
}

/// Writes `work.canvas` (`w` x `h`) to the output surface, reusing `work` scratch buffers.
pub(crate) fn write_work_canvas(
    host: &mut dyn EngineHost,
    w: usize,
    h: usize,
    o: &OutputCfg,
    offsets: [u32; 3],
    work: &mut WorkScratch,
) -> Result<(), &'static str> {
    write_output_bufs(
        host,
        &work.canvas,
        w,
        h,
        o,
        offsets,
        &mut work.plane0,
        &mut work.plane1,
        &mut work.row_rgba,
        &mut work.tmp,
    )
}

/// Writes the canvas (`w` x `h`, R G B A, or Y U V A) to the output surface.
pub fn write_output(
    host: &mut dyn EngineHost,
    canvas: &[[u8; 4]],
    w: usize,
    h: usize,
    o: &OutputCfg,
    offsets: [u32; 3],
) -> Result<(), &'static str> {
    let mut work = WorkScratch::default();
    write_output_bufs(
        host,
        canvas,
        w,
        h,
        o,
        offsets,
        &mut work.plane0,
        &mut work.plane1,
        &mut work.row_rgba,
        &mut work.tmp,
    )
}
