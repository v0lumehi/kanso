//! Reading the input pictures of VIC and writing its output surface.
//!
//! Plane geometry follows Ryujinx (`SurfaceReader`, `SurfaceWriter`, MIT license): the width of a plane in
//! the config is the width in pixels of the memory plane, the pitch of a linear plane is that width in bytes
//! rounded up to 256, and the block height is `1 << block_height` GOBs. A block kind of 0 is pitch.

use alloc::vec;
use alloc::vec::Vec;

use crate::engine::{EngineHost, FrameStore};
use crate::surface::{read_plane, vic_pitch, write_plane, Layout, MAX_BLOCK_HEIGHT};

use super::config::{fmt, OutputCfg, SlotCfg};
use super::convert::Pic;

/// Largest picture side that VIC handles here.
pub const MAX_SIDE: usize = 4096;
/// Largest picture in pixels.
pub const MAX_PIXELS: usize = 4096 * 2304;

/// The layout of a plane of `width_bytes` bytes per row.
fn layout(kind: u32, block_height: u32, width_bytes: usize) -> Result<Layout, &'static str> {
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
fn size(w: u32, h: u32) -> Result<(usize, usize), &'static str> {
    let (w, h) = (w as usize + 1, h as usize + 1);
    if w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
        return Err("picture too large");
    }
    Ok((w, h))
}

/// The size in pixels of a chroma plane: from the config when it fits, else half the luma plane (a game
/// writes 16383 for "not used").
fn chroma_dims(cw: u32, ch: u32, lw: usize, lh: usize) -> (usize, usize) {
    let (cw, ch) = (cw as usize + 1, ch as usize + 1);
    let w = if cw <= lw { cw } else { (lw + 1) / 2 };
    let h = if ch <= lh { ch } else { (lh + 1) / 2 };
    (w, h)
}

/// Gets the picture of an input slot: a frame that NVDEC decoded, or the surface in memory.
pub fn read_picture(
    host: &mut dyn EngineHost,
    frames: &FrameStore,
    s: &SlotCfg,
    offsets: [u32; 3],
) -> Result<Pic, &'static str> {
    let luma_iova = (offsets[0] as u64) << 8;
    if let Some(f) = frames.get(luma_iova) {
        return from_frame(f);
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
            let mut buf = Vec::new();
            if !read_plane(host, luma_iova, lw * 4, ph, lay, &mut buf) {
                return Err("input surface not readable");
            }
            let bgr = matches!(s.format, fmt::A8R8G8B8 | fmt::X8R8G8B8);
            let opaque = matches!(s.format, fmt::X8B8G8R8 | fmt::X8R8G8B8);
            let mut px = Vec::with_capacity(pw * ph);
            for y in 0..ph {
                for x in 0..pw {
                    let o = y * lw * 4 + x * 4;
                    let p = buf.get(o..o + 4).ok_or("short surface")?;
                    let a = if opaque { 255 } else { p[3] };
                    px.push(if bgr { [p[2], p[1], p[0], a] } else { [p[0], p[1], p[2], a] });
                }
            }
            Ok(Pic { width: pw, height: ph, px, yuv: false })
        }
        fmt::Y8_V8U8_N420 | fmt::Y8_U8V8_N420 | fmt::Y8_U8_V8_N420 => {
            let planar = s.format == fmt::Y8_U8_V8_N420;
            let (cw, ch) = chroma_dims(s.chroma_width, s.chroma_height, lw, lh);
            let (need_w, need_h) = ((pw + 1) / 2, (ph + 1) / 2);
            if cw < need_w || ch < need_h {
                return Err("chroma plane too small");
            }
            let mut luma = Vec::new();
            let lay = layout(s.block_kind, s.block_height, lw)?;
            if !read_plane(host, luma_iova, lw, ph, lay, &mut luma) {
                return Err("luma plane not readable");
            }
            let bpp = if planar { 1 } else { 2 };
            let lay_c = layout(s.block_kind, s.block_height, cw * bpp)?;
            let mut c0 = Vec::new();
            if !read_plane(host, (offsets[1] as u64) << 8, cw * bpp, need_h, lay_c, &mut c0) {
                return Err("chroma plane not readable");
            }
            let mut c1 = Vec::new();
            if planar && !read_plane(host, (offsets[2] as u64) << 8, cw, need_h, lay_c, &mut c1) {
                return Err("chroma V plane not readable");
            }
            // Y8___V8U8: the first byte of a pair is U (little endian V8U8 word), the second V.
            let swap = s.format == fmt::Y8_U8V8_N420;
            let mut px = Vec::with_capacity(pw * ph);
            let cstride = cw * bpp;
            for y in 0..ph {
                let lrow = luma.get(y * lw..y * lw + pw).ok_or("short luma")?;
                let co = (y / 2) * cstride;
                let crow = c0.get(co..co + need_w * bpp).ok_or("short chroma")?;
                if planar {
                    let vrow = c1.get(co..co + need_w).ok_or("short chroma")?;
                    for (pair, (&u, &v)) in lrow.chunks(2).zip(crow.iter().zip(vrow)) {
                        px.extend(pair.iter().map(|&yy| [yy, u, v, 255]));
                    }
                } else {
                    for (pair, uv) in lrow.chunks(2).zip(crow.chunks_exact(2)) {
                        let (u, v) = if swap { (uv[1], uv[0]) } else { (uv[0], uv[1]) };
                        px.extend(pair.iter().map(|&yy| [yy, u, v, 255]));
                    }
                }
            }
            Ok(Pic { width: pw, height: ph, px, yuv: true })
        }
        _ => Err("unsupported input pixel format"),
    }
}

/// Makes a picture from a decoded frame (planar 4:2:0).
fn from_frame(f: &crate::video::DecodedFrame) -> Result<Pic, &'static str> {
    let (w, h) = (f.width as usize, f.height as usize);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
        return Err("decoded frame has a bad size");
    }
    let (ls, cs) = (f.luma_stride as usize, f.chroma_stride as usize);
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        let luma = f.luma.get(y * ls..y * ls + w).ok_or("decoded frame luma is short")?;
        let c0 = (y / 2) * cs;
        let cb = f.cb.get(c0..c0 + w.div_ceil(2)).ok_or("decoded frame chroma is short")?;
        let cr = f.cr.get(c0..c0 + w.div_ceil(2)).ok_or("decoded frame chroma is short")?;
        for (pair, (&u, &v)) in luma.chunks(2).zip(cb.iter().zip(cr)) {
            px.extend(pair.iter().map(|&yy| [yy, u, v, 255]));
        }
    }
    Ok(Pic { width: w, height: h, px, yuv: true })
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

/// Writes the canvas (`w` x `h`, R G B A, or Y U V A) to the output surface.
pub fn write_output(
    host: &mut dyn EngineHost,
    canvas: &[[u8; 4]],
    w: usize,
    h: usize,
    o: &OutputCfg,
    offsets: [u32; 3],
) -> Result<(), &'static str> {
    let luma_iova = (offsets[0] as u64) << 8;
    match o.format {
        fmt::A8B8G8R8 | fmt::X8B8G8R8 | fmt::A8R8G8B8 | fmt::X8R8G8B8 => {
            let bgr = matches!(o.format, fmt::A8R8G8B8 | fmt::X8R8G8B8);
            let mut buf = Vec::with_capacity(w * h * 4);
            for p in canvas.iter().take(w * h) {
                buf.extend_from_slice(&if bgr { [p[2], p[1], p[0], p[3]] } else { *p });
            }
            let lay = layout(o.block_kind, o.block_height, w * 4)?;
            if write_plane(host, luma_iova, w * 4, h, lay, &buf) { Ok(()) } else { Err("output surface not writable") }
        }
        fmt::Y8_V8U8_N420 | fmt::Y8_U8V8_N420 => {
            let (lw, lh) = size(o.luma_width, o.luma_height)?;
            let (cw, ch) = chroma_dims(o.chroma_width, o.chroma_height, lw, lh);
            let mut y_plane = vec![0u8; lw * lh];
            for y in 0..lh.min(h) {
                for x in 0..lw.min(w) {
                    if let (Some(d), Some(p)) = (y_plane.get_mut(y * lw + x), canvas.get(y * w + x)) {
                        *d = p[0];
                    }
                }
            }
            let swap = o.format == fmt::Y8_U8V8_N420;
            let mut uv = vec![0u8; cw * 2 * ch];
            for y in 0..ch {
                for x in 0..cw {
                    if let (Some(d), Some(p)) = (uv.get_mut(y * cw * 2 + x * 2..y * cw * 2 + x * 2 + 2), canvas.get(y * 2 * w + x * 2)) {
                        if x * 2 < w && y * 2 < h {
                            d[0] = if swap { p[2] } else { p[1] };
                            d[1] = if swap { p[1] } else { p[2] };
                        }
                    }
                }
            }
            let lay = layout(o.block_kind, o.block_height, lw)?;
            if !write_plane(host, luma_iova, lw, lh, lay, &y_plane) {
                return Err("output luma not writable");
            }
            let lay = layout(o.block_kind, o.block_height, cw * 2)?;
            if !write_plane(host, (offsets[1] as u64) << 8, cw * 2, ch, lay, &uv) {
                return Err("output chroma not writable");
            }
            Ok(())
        }
        _ => Err("unsupported output pixel format"),
    }
}
