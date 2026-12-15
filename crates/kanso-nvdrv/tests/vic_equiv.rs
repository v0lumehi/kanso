//! Byte-exact equivalence tests comparing the optimized VIC engine against the original reference
//! implementation across random inputs, formats, layouts, matrices, scaling, and edge cases.

mod vic_common;

use kanso_nvdrv::engine::{Engine, EngineHost, FrameStore};
use kanso_nvdrv::surface::{
    align_up, gob_offset, gobs_across, Layout, GOB_HEIGHT, GOB_SIZE, GOB_WIDTH, MAX_BLOCK_HEIGHT, MAX_PLANE_BYTES,
};
use kanso_nvdrv::vic::config::{fmt, Config, Matrix, OutputCfg, SlotCfg, CONFIG_SIZE};
use kanso_nvdrv::vic::convert::{pick_color_space, yuv_to_rgb, ColorSpace};
use kanso_nvdrv::vic::io::{output_is_yuv, output_supported, MAX_PIXELS, MAX_SIDE};
use kanso_nvdrv::vic::regs::{self, surface_reg, EXECUTE, REG_COUNT, SET_CONFIG_STRUCT_OFFSET, SET_OUTPUT_SURFACE};
use kanso_nvdrv::vic::Vic;
use kanso_nvdrv::video::DecodedFrame;
use vic_common::*;

// --- Verbatim reference implementation (pre-optimization) ---

mod ref_impl {
    use super::*;

    fn ref_block_linear_size(width_bytes: usize, height: usize, block_height: usize) -> usize {
        let bh = if block_height == 0 { 1 } else { block_height };
        let rows = (height + GOB_HEIGHT * bh - 1) / (GOB_HEIGHT * bh);
        rows * gobs_across(width_bytes) * GOB_SIZE * bh
    }

    struct BlockRow {
        start: usize,
        len: usize,
        y0: usize,
        y1: usize,
    }

    fn ref_block_row(br: usize, width_bytes: usize, height: usize, bh: usize) -> BlockRow {
        let wg = gobs_across(width_bytes);
        let y0 = br * GOB_HEIGHT * bh;
        let y1 = (y0 + GOB_HEIGHT * bh).min(height);
        let gobs = (y1 - y0 + GOB_HEIGHT - 1) / GOB_HEIGHT;
        BlockRow { start: br * wg * bh * GOB_SIZE, len: (wg - 1) * bh * GOB_SIZE + gobs * GOB_SIZE, y0, y1 }
    }

    fn ref_check(width_bytes: usize, height: usize, layout: Layout) -> Option<(usize, usize)> {
        if width_bytes == 0 || height == 0 || width_bytes > MAX_PLANE_BYTES || height > MAX_PLANE_BYTES {
            return None;
        }
        match layout {
            Layout::Pitch { pitch } => {
                let pitch = pitch as usize;
                let size = pitch.checked_mul(height - 1)?.checked_add(width_bytes)?;
                if pitch < width_bytes || size > MAX_PLANE_BYTES {
                    return None;
                }
                Some((0, size))
            }
            Layout::BlockLinear { block_height } => {
                let bh = block_height as usize;
                if bh == 0 || bh > MAX_BLOCK_HEIGHT || !bh.is_power_of_two() {
                    return None;
                }
                let size = ref_block_linear_size(width_bytes, height, bh);
                if size > MAX_PLANE_BYTES {
                    return None;
                }
                Some((bh, size))
            }
        }
    }

    fn ref_copy_row_bl(
        span: &mut [u8],
        plane: &mut [u8],
        y: usize,
        wb: usize,
        bh: usize,
        y0: usize,
        to_plane: bool,
    ) -> bool {
        let local = y - y0;
        let gob_in_block = (local / GOB_HEIGHT) % bh;
        let mut x = 0;
        while x < wb {
            let n = (wb - x).min(16);
            let off = (x / GOB_WIDTH) * bh * GOB_SIZE + gob_in_block * GOB_SIZE + gob_offset(x, local);
            let (Some(s), Some(p)) = (span.get_mut(off..off + n), plane.get_mut(y * wb + x..y * wb + x + n)) else {
                return false;
            };
            if to_plane {
                p.copy_from_slice(s);
            } else {
                s.copy_from_slice(p);
            }
            x += n;
        }
        true
    }

    fn ref_read_plane(
        host: &mut dyn EngineHost,
        iova: u64,
        width_bytes: usize,
        height: usize,
        layout: Layout,
        out: &mut Vec<u8>,
    ) -> bool {
        let Some((bh, size)) = ref_check(width_bytes, height, layout) else { return false };
        out.clear();
        out.resize(width_bytes * height, 0);
        match layout {
            Layout::Pitch { pitch } => {
                let mut tmp = vec![0u8; size];
                if !host.read(iova, &mut tmp) {
                    return false;
                }
                for y in 0..height {
                    let s = y * pitch as usize;
                    let (Some(src), Some(dst)) =
                        (tmp.get(s..s + width_bytes), out.get_mut(y * width_bytes..(y + 1) * width_bytes))
                    else {
                        return false;
                    };
                    dst.copy_from_slice(src);
                }
                true
            }
            Layout::BlockLinear { .. } => {
                let rows = (height + GOB_HEIGHT * bh - 1) / (GOB_HEIGHT * bh);
                let mut tmp: Vec<u8> = Vec::new();
                for br in 0..rows {
                    let b = ref_block_row(br, width_bytes, height, bh);
                    tmp.clear();
                    tmp.resize(b.len, 0);
                    if !host.read(iova + b.start as u64, &mut tmp) {
                        return false;
                    }
                    for y in b.y0..b.y1 {
                        if !ref_copy_row_bl(&mut tmp, out, y, width_bytes, bh, b.y0, true) {
                            return false;
                        }
                    }
                }
                true
            }
        }
    }

    fn ref_write_plane(
        host: &mut dyn EngineHost,
        iova: u64,
        width_bytes: usize,
        height: usize,
        layout: Layout,
        data: &[u8],
    ) -> bool {
        let Some((bh, size)) = ref_check(width_bytes, height, layout) else { return false };
        if data.len() < width_bytes * height {
            return false;
        }
        match layout {
            Layout::Pitch { pitch } => {
                let mut tmp = vec![0u8; size];
                for y in 0..height {
                    let s = y * pitch as usize;
                    let (Some(dst), Some(src)) =
                        (tmp.get_mut(s..s + width_bytes), data.get(y * width_bytes..(y + 1) * width_bytes))
                    else {
                        return false;
                    };
                    dst.copy_from_slice(src);
                }
                host.write(iova, &tmp)
            }
            Layout::BlockLinear { .. } => {
                let rows = (height + GOB_HEIGHT * bh - 1) / (GOB_HEIGHT * bh);
                let mut plane = data[..width_bytes * height].to_vec();
                let mut tmp: Vec<u8> = Vec::new();
                for br in 0..rows {
                    let b = ref_block_row(br, width_bytes, height, bh);
                    tmp.clear();
                    tmp.resize(b.len, 0);
                    for y in b.y0..b.y1 {
                        if !ref_copy_row_bl(&mut tmp, &mut plane, y, width_bytes, bh, b.y0, false) {
                            return false;
                        }
                    }
                    if !host.write(iova + b.start as u64, &tmp) {
                        return false;
                    }
                }
                true
            }
        }
    }

    #[derive(Clone, Debug, Default)]
    struct Pic {
        width: usize,
        height: usize,
        px: Vec<[u8; 4]>,
        yuv: bool,
    }

    struct Draw<'a> {
        slot: &'a SlotCfg,
        default_convert: bool,
        color_space: ColorSpace,
    }

    fn apply_matrix(m: &Matrix, c: [i64; 3]) -> [i64; 3] {
        let mut out = [0i64; 3];
        for (o, row) in out.iter_mut().zip(m.coeff.iter()) {
            let sum = c[0] * row[0] as i64 + c[1] * row[1] as i64 + c[2] * row[2] as i64;
            *o = ((sum >> m.shift.min(31)) + row[3] as i64) >> 8;
        }
        out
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

    fn position(i: i64, n: i64, from: i64, to: i64, max: i64) -> (usize, usize, u32) {
        let pos = if n > 1 { from + i * (to - from) / (n - 1) } else { from };
        let pos = pos.clamp(0, max << 16);
        let x0 = (pos >> 16) as usize;
        (x0, (x0 + 1).min(max as usize), ((pos >> 8) & 0xff) as u32)
    }

    fn lerp(a: u8, b: u8, f: u32) -> u32 {
        a as u32 * (256 - f) + b as u32 * f
    }

    fn ref_copy_1to1(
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
            let (Some(src), Some(out)) = (pic.px.get(s..s + n), canvas.get_mut(o..o + n)) else {
                continue;
            };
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

    fn ref_draw(canvas: &mut [[u8; 4]], cw: usize, ch: usize, pic: &Pic, d: &Draw<'_>) -> usize {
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
            return ref_copy_1to1(canvas, cw, ch, pic, d, [dl, dt, dw, dh], [sl >> 16, st >> 16], alpha);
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

    fn ref_layout(kind: u32, block_height: u32, width_bytes: usize) -> Result<Layout, &'static str> {
        if kind == 0 {
            return Ok(Layout::Pitch { pitch: align_up(width_bytes, 256) as u32 });
        }
        let bh = 1usize << block_height.min(8);
        if bh > MAX_BLOCK_HEIGHT {
            return Err("block height too large");
        }
        Ok(Layout::BlockLinear { block_height: bh as u32 })
    }

    fn ref_size(w: u32, h: u32) -> Result<(usize, usize), &'static str> {
        let (w, h) = (w as usize + 1, h as usize + 1);
        if w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
            return Err("picture too large");
        }
        Ok((w, h))
    }

    fn ref_chroma_dims(cw: u32, ch: u32, lw: usize, lh: usize) -> (usize, usize) {
        let (cw, ch) = (cw as usize + 1, ch as usize + 1);
        let w = if cw <= lw { cw } else { (lw + 1) / 2 };
        let h = if ch <= lh { ch } else { (lh + 1) / 2 };
        (w, h)
    }

    fn ref_from_frame(f: &DecodedFrame) -> Result<Pic, &'static str> {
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

    fn ref_read_picture(
        host: &mut dyn EngineHost,
        frames: &FrameStore,
        s: &SlotCfg,
        offsets: [u32; 3],
    ) -> Result<Pic, &'static str> {
        let luma_iova = (offsets[0] as u64) << 8;
        if let Some(f) = frames.get(luma_iova) {
            return ref_from_frame(f);
        }
        let (pw, ph) = ref_size(s.width, s.height)?;
        let (lw, lh) = ref_size(s.luma_width, s.luma_height)?;
        let (pw, ph) = (pw.min(lw), ph.min(lh));
        match s.format {
            fmt::A8B8G8R8 | fmt::X8B8G8R8 | fmt::A8R8G8B8 | fmt::X8R8G8B8 => {
                let lay = ref_layout(s.block_kind, s.block_height, lw * 4)?;
                let mut buf = Vec::new();
                if !ref_read_plane(host, luma_iova, lw * 4, ph, lay, &mut buf) {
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
                let (cw, ch) = ref_chroma_dims(s.chroma_width, s.chroma_height, lw, lh);
                let (need_w, need_h) = ((pw + 1) / 2, (ph + 1) / 2);
                if cw < need_w || ch < need_h {
                    return Err("chroma plane too small");
                }
                let mut luma = Vec::new();
                let lay = ref_layout(s.block_kind, s.block_height, lw)?;
                if !ref_read_plane(host, luma_iova, lw, ph, lay, &mut luma) {
                    return Err("luma plane not readable");
                }
                let bpp = if planar { 1 } else { 2 };
                let lay_c = ref_layout(s.block_kind, s.block_height, cw * bpp)?;
                let mut c0 = Vec::new();
                if !ref_read_plane(host, (offsets[1] as u64) << 8, cw * bpp, need_h, lay_c, &mut c0) {
                    return Err("chroma plane not readable");
                }
                let mut c1 = Vec::new();
                if planar && !ref_read_plane(host, (offsets[2] as u64) << 8, cw, need_h, lay_c, &mut c1) {
                    return Err("chroma V plane not readable");
                }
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

    fn ref_write_output(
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
                let lay = ref_layout(o.block_kind, o.block_height, w * 4)?;
                if ref_write_plane(host, luma_iova, w * 4, h, lay, &buf) {
                    Ok(())
                } else {
                    Err("output surface not writable")
                }
            }
            fmt::Y8_V8U8_N420 | fmt::Y8_U8V8_N420 => {
                let (lw, lh) = ref_size(o.luma_width, o.luma_height)?;
                let (cw, ch) = ref_chroma_dims(o.chroma_width, o.chroma_height, lw, lh);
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
                        if let (Some(d), Some(p)) =
                            (uv.get_mut(y * cw * 2 + x * 2..y * cw * 2 + x * 2 + 2), canvas.get(y * 2 * w + x * 2))
                        {
                            if x * 2 < w && y * 2 < h {
                                d[0] = if swap { p[2] } else { p[1] };
                                d[1] = if swap { p[1] } else { p[2] };
                            }
                        }
                    }
                }
                let lay = ref_layout(o.block_kind, o.block_height, lw)?;
                if !ref_write_plane(host, luma_iova, lw, lh, lay, &y_plane) {
                    return Err("output luma not writable");
                }
                let lay = ref_layout(o.block_kind, o.block_height, cw * 2)?;
                if !ref_write_plane(host, (offsets[1] as u64) << 8, cw * 2, ch, lay, &uv) {
                    return Err("output chroma not writable");
                }
                Ok(())
            }
            _ => Err("unsupported output pixel format"),
        }
    }

    pub struct RefVic {
        regs: [u32; REG_COUNT],
    }

    impl Default for RefVic {
        fn default() -> Self {
            Self { regs: [0; REG_COUNT] }
        }
    }

    impl RefVic {
        fn reg(&self, method: u32) -> u32 {
            self.regs.get(method as usize).copied().unwrap_or(0)
        }
        fn offsets(&self, base: u32) -> [u32; 3] {
            [self.reg(base), self.reg(base + 1), self.reg(base + 2)]
        }
        fn execute(&mut self, host: &mut dyn EngineHost, frames: &FrameStore) {
            let mut raw = vec![0u8; CONFIG_SIZE];
            let iova = (self.reg(SET_CONFIG_STRUCT_OFFSET) as u64) << 8;
            if !host.read(iova, &mut raw) {
                return;
            }
            let cfg = Config::parse(&raw);
            let _ = self.run(&cfg, host, frames);
        }
        fn run(&mut self, cfg: &Config, host: &mut dyn EngineHost, frames: &FrameStore) -> Result<(), &'static str> {
            let o = &cfg.out;
            let (w, h) = (o.width as usize + 1, o.height as usize + 1);
            if w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
                return Err("output surface too large");
            }
            if !output_supported(o.format) {
                return Err("unsupported output pixel format");
            }
            let bg = o.background;
            let mut canvas =
                vec![[(bg[1] >> 2) as u8, (bg[2] >> 2) as u8, (bg[3] >> 2) as u8, (bg[0] >> 2) as u8]; w * h];
            let yuv_out = output_is_yuv(o.format);
            for (i, s) in cfg.slots.iter().enumerate() {
                if !s.enable {
                    continue;
                }
                let offsets = self.offsets(surface_reg(i, 0, 0));
                let Ok(pic) = ref_read_picture(host, frames, s, offsets) else {
                    continue;
                };
                let d = Draw {
                    slot: s,
                    default_convert: pic.yuv && !yuv_out,
                    color_space: pick_color_space(pic.width, pic.height),
                };
                let _ = ref_draw(&mut canvas, w, h, &pic, &d);
            }
            ref_write_output(host, &canvas, w, h, o, self.offsets(SET_OUTPUT_SURFACE))
        }
        pub fn write_method(&mut self, method: u32, value: u32, host: &mut dyn EngineHost, frames: &mut FrameStore) {
            if let Some(r) = self.regs.get_mut(method as usize) {
                *r = value;
            }
            if method == EXECUTE {
                self.execute(host, frames);
            }
        }
    }
}

// --- Test harness & PRNG ---

struct Rng(u64);

impl Rng {
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 32) as u32
    }
    fn next_u8(&mut self) -> u8 {
        self.next_u32() as u8
    }
    fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + self.next_u32() % (hi - lo + 1)
    }
}

const CFG_IOVA: u64 = 0x1000;
const IN_Y: u64 = 0x1_0000;
const IN_U: u64 = 0x10_0000;
const IN_V: u64 = 0x18_0000;
const OUT_Y: u64 = 0x20_0000;
const OUT_UV: u64 = 0x120_0000;

fn run_ref(
    vic: &mut ref_impl::RefVic,
    host: &mut Mem,
    frames: &mut FrameStore,
    config_iova: u64,
    slot_planes: &[[u64; 3]],
    out_planes: [u64; 3],
) {
    vic.write_method(regs::SET_APPLICATION_ID, 1, host, frames);
    vic.write_method(regs::SET_CONFIG_STRUCT_OFFSET, (config_iova >> 8) as u32, host, frames);
    for (idx, planes) in slot_planes.iter().enumerate() {
        for (p, a) in planes.iter().enumerate() {
            vic.write_method(regs::surface_reg(idx, 0, p), (*a >> 8) as u32, host, frames);
        }
    }
    for (p, a) in out_planes.iter().enumerate() {
        vic.write_method(regs::SET_OUTPUT_SURFACE + p as u32, (*a >> 8) as u32, host, frames);
    }
    vic.write_method(regs::EXECUTE, 0, host, frames);
}

fn run_new(
    vic: &mut Vic,
    host: &mut Mem,
    frames: &mut FrameStore,
    config_iova: u64,
    slot_planes: &[[u64; 3]],
    out_planes: [u64; 3],
) {
    vic.write_method(regs::SET_APPLICATION_ID, 1, host, frames);
    vic.write_method(regs::SET_CONFIG_STRUCT_OFFSET, (config_iova >> 8) as u32, host, frames);
    for (idx, planes) in slot_planes.iter().enumerate() {
        for (p, a) in planes.iter().enumerate() {
            vic.write_method(regs::surface_reg(idx, 0, p), (*a >> 8) as u32, host, frames);
        }
    }
    for (p, a) in out_planes.iter().enumerate() {
        vic.write_method(regs::SET_OUTPUT_SURFACE + p as u32, (*a >> 8) as u32, host, frames);
    }
    vic.write_method(regs::EXECUTE, 0, host, frames);
}

fn random_frame(rng: &mut Rng, w: u32, h: u32, pad_l: u32, pad_c: u32) -> DecodedFrame {
    let ls = w + pad_l;
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);
    let cs = cw + pad_c;
    let luma = (0..ls * h).map(|_| rng.next_u8()).collect();
    let cb = (0..cs * ch).map(|_| rng.next_u8()).collect();
    let cr = (0..cs * ch).map(|_| rng.next_u8()).collect();
    DecodedFrame { width: w, height: h, luma, luma_stride: ls, cb, cr, uv: Vec::new(), chroma_stride: cs }
}

fn fill_random_matrix(cfg: &mut [u8], slot: usize, rng: &mut Rng) {
    let m = slot_base(slot) + 96;
    let shift = rng.range(0, 4) as u64;
    put(cfg, m, 60, 4, shift);
    let mask20 = |v: i32| (v as u32 as u64) & 0xF_FFFF;
    let coeffs = [
        (0, 298 + rng.range(0, 40) as i32 - 20),
        (64, rng.range(0, 60) as i32 - 30),
        (128, 459 + rng.range(0, 40) as i32 - 20),
        (192, -254_000 + rng.range(0, 10_000) as i32),
        (20, 298),
        (84, -55 - rng.range(0, 30) as i32),
        (148, -136 - rng.range(0, 30) as i32),
        (212, 78_640),
        (40, 298),
        (104, 541 + rng.range(0, 40) as i32 - 20),
        (168, rng.range(0, 40) as i32 - 20),
        (232, -284_000),
    ];
    for (lo, val) in coeffs {
        put(cfg, m, lo, 20, mask20(val));
    }
    put(cfg, m, 127, 1, 1);
    let lo = rng.range(0, 40) as u64;
    let hi = if rng.next_u32() % 4 == 0 { 0 } else { rng.range(900, 1023) as u64 };
    put(cfg, slot_base(slot), 128, 10, lo);
    put(cfg, slot_base(slot), 138, 10, hi);
}

fn assert_equiv(
    label: &str,
    mem_seed: &[u8],
    cfg: &[u8],
    frames: &mut FrameStore,
    slot_planes: &[[u64; 3]],
    out_planes: [u64; 3],
    vic_reuse: Option<&mut Vic>,
) {
    let mut mem_ref = Mem::new(mem_seed.len());
    mem_ref.bytes.copy_from_slice(mem_seed);
    mem_ref.bytes[CFG_IOVA as usize..CFG_IOVA as usize + cfg.len()].copy_from_slice(cfg);

    let mut mem_new = Mem::new(mem_seed.len());
    mem_new.bytes.copy_from_slice(mem_seed);
    mem_new.bytes[CFG_IOVA as usize..CFG_IOVA as usize + cfg.len()].copy_from_slice(cfg);

    let mut ref_vic = ref_impl::RefVic::default();
    run_ref(&mut ref_vic, &mut mem_ref, frames, CFG_IOVA, slot_planes, out_planes);

    let mut local_vic = Vic::default();
    let vic = vic_reuse.unwrap_or(&mut local_vic);
    run_new(vic, &mut mem_new, frames, CFG_IOVA, slot_planes, out_planes);

    assert_eq!(mem_new.bytes, mem_ref.bytes, "byte mismatch in {label}");
}

#[test]
fn equiv_mario_galaxy_1080_to_1088_and_uv_orders() {
    let mut rng = Rng(0x5A17_CAFE_1080_1088);
    let mut frames = FrameStore::new();
    frames.insert(IN_Y, random_frame(&mut rng, 1920, 1080, 0, 0));
    let mem_seed = vec![0xA5u8; 24 << 20];

    for &(out_fmt, out_kind, out_bh) in &[
        (fmt::Y8_V8U8_N420, 0u32, 0u32),
        (fmt::Y8_U8V8_N420, 0, 0),
        (fmt::Y8_V8U8_N420, 1, 0),
        (fmt::Y8_V8U8_N420, 1, 1),
        (fmt::Y8_U8V8_N420, 1, 2),
        (fmt::A8B8G8R8, 1, 1),
        (fmt::A8R8G8B8, 0, 0),
    ] {
        let mut c = Cfg::new();
        c.out(out_fmt, 1920, 1088, out_kind, out_bh);
        c.slot(fmt::Y8_V8U8_N420, 1920, 1088, 1920, 1, 1, 1920, 1088);
        assert_equiv(
            &format!("1080->1088 fmt={out_fmt} kind={out_kind} bh={out_bh}"),
            &mem_seed,
            &c.0,
            &mut frames,
            &[[IN_Y, IN_U, 0]],
            [OUT_Y, OUT_UV, 0],
            None,
        );
    }
}

#[test]
fn equiv_sizes_odd_widths_and_padded_strides() {
    let mut rng = Rng(0xDEAD_BEEF_1234_5678);
    let mem_seed = vec![0x3Cu8; 20 << 20];
    let cases = [
        (1, 1, 1, 1),
        (1, 1, 7, 5),
        (7, 5, 1, 1),
        (17, 13, 17, 13),
        (17, 13, 17, 19),
        (17, 13, 23, 19),
        (33, 15, 19, 11),
        (64, 32, 64, 32),
        (64, 32, 64, 40),
        (64, 40, 64, 32),
        (65, 9, 65, 13),
        (127, 73, 131, 79),
    ];

    let mut vic = Vic::default();
    for (iw, ih, ow, oh) in cases {
        let mut frames = FrameStore::new();
        let (pad_l, pad_c) = (rng.range(0, 32), rng.range(0, 16));
        frames.insert(IN_Y, random_frame(&mut rng, iw, ih, pad_l, pad_c));
        for &out_fmt in
            &[fmt::Y8_V8U8_N420, fmt::Y8_U8V8_N420, fmt::A8B8G8R8, fmt::X8B8G8R8, fmt::A8R8G8B8, fmt::X8R8G8B8]
        {
            for &(kind, bh) in &[(0, 0), (1, 0), (1, 1), (1, 2)] {
                let mut c = Cfg::new();
                c.out(out_fmt, ow, oh, kind, bh);
                c.slot(fmt::Y8_V8U8_N420, iw, ih, iw, 0, 0, ow, oh);
                if rng.next_u32() % 2 == 0 {
                    fill_random_matrix(&mut c.0, 0, &mut rng);
                }
                if rng.next_u32() % 3 == 0 {
                    put(&mut c.0, slot_base(0), 170, 1, 1);
                    put(&mut c.0, slot_base(0), 160, 10, rng.range(0, 1023) as u64);
                }
                assert_equiv(
                    &format!("{iw}x{ih}->{ow}x{oh} fmt={out_fmt} kind={kind} bh={bh}"),
                    &mem_seed,
                    &c.0,
                    &mut frames,
                    &[[IN_Y, IN_U, 0]],
                    [OUT_Y, OUT_UV, 0],
                    Some(&mut vic),
                );
            }
        }
    }
}

#[test]
fn equiv_memory_inputs_and_edge_cases() {
    let mut rng = Rng(0xF00D_CAFE_9876_5432);
    let mut base_mem = vec![0x5Au8; 20 << 20];

    // Prepare memory-backed inputs of various formats.
    let (iw, ih, lw) = (67u32, 35u32, 80u32);
    let cw = (lw + 1) / 2;
    let ch = (ih + 1) / 2;
    let luma: Vec<u8> = (0..lw * ih).map(|_| rng.next_u8()).collect();
    let uv: Vec<u8> = (0..cw * 2 * ch).map(|_| rng.next_u8()).collect();
    let u_p: Vec<u8> = (0..cw * ch).map(|_| rng.next_u8()).collect();
    let v_p: Vec<u8> = (0..cw * ch).map(|_| rng.next_u8()).collect();
    let rgba: Vec<u8> = (0..lw * 4 * ih).map(|_| rng.next_u8()).collect();

    let mut frames = FrameStore::new();
    let mut vic = Vic::default();

    for &(in_fmt, in_kind, in_bh) in &[
        (fmt::Y8_V8U8_N420, 0u32, 0u32),
        (fmt::Y8_U8V8_N420, 1, 1),
        (fmt::Y8_U8_V8_N420, 1, 2),
        (fmt::A8B8G8R8, 0, 0),
        (fmt::X8B8G8R8, 1, 1),
        (fmt::A8R8G8B8, 0, 0),
        (fmt::X8R8G8B8, 1, 0),
    ] {
        let mut mem_seed = base_mem.clone();
        {
            let mut host = Mem::new(mem_seed.len());
            host.bytes.copy_from_slice(&mem_seed);
            let lay_l = if in_kind == 0 {
                Layout::Pitch { pitch: align_up(lw as usize, 256) as u32 }
            } else {
                Layout::BlockLinear { block_height: 1 << in_bh }
            };
            match in_fmt {
                fmt::A8B8G8R8 | fmt::X8B8G8R8 | fmt::A8R8G8B8 | fmt::X8R8G8B8 => {
                    let lay = if in_kind == 0 {
                        Layout::Pitch { pitch: align_up(lw as usize * 4, 256) as u32 }
                    } else {
                        Layout::BlockLinear { block_height: 1 << in_bh }
                    };
                    assert!(kanso_nvdrv::surface::write_plane(
                        &mut host,
                        IN_Y,
                        lw as usize * 4,
                        ih as usize,
                        lay,
                        &rgba
                    ));
                }
                fmt::Y8_U8_V8_N420 => {
                    let lay_c = if in_kind == 0 {
                        Layout::Pitch { pitch: align_up(cw as usize, 256) as u32 }
                    } else {
                        Layout::BlockLinear { block_height: 1 << in_bh }
                    };
                    assert!(kanso_nvdrv::surface::write_plane(&mut host, IN_Y, lw as usize, ih as usize, lay_l, &luma));
                    assert!(kanso_nvdrv::surface::write_plane(&mut host, IN_U, cw as usize, ch as usize, lay_c, &u_p));
                    assert!(kanso_nvdrv::surface::write_plane(&mut host, IN_V, cw as usize, ch as usize, lay_c, &v_p));
                }
                _ => {
                    let lay_c = if in_kind == 0 {
                        Layout::Pitch { pitch: align_up(cw as usize * 2, 256) as u32 }
                    } else {
                        Layout::BlockLinear { block_height: 1 << in_bh }
                    };
                    assert!(kanso_nvdrv::surface::write_plane(&mut host, IN_Y, lw as usize, ih as usize, lay_l, &luma));
                    assert!(kanso_nvdrv::surface::write_plane(
                        &mut host,
                        IN_U,
                        cw as usize * 2,
                        ch as usize,
                        lay_c,
                        &uv
                    ));
                }
            }
            mem_seed = host.bytes;
        }

        for &(out_fmt, out_kind, out_bh) in
            &[(fmt::A8B8G8R8, 1u32, 1u32), (fmt::A8R8G8B8, 0, 0), (fmt::Y8_V8U8_N420, 0, 0), (fmt::Y8_U8V8_N420, 1, 1)]
        {
            let mut c = Cfg::new();
            c.out(out_fmt, 73, 41, out_kind, out_bh);
            // Non-zero background
            put(&mut c.0, 16, 6, 10, 100 << 2);
            put(&mut c.0, 16, 16, 10, 50 << 2);
            put(&mut c.0, 16, 26, 10, 150 << 2);
            put(&mut c.0, 16, 36, 10, 200 << 2);
            c.slot(in_fmt, iw, ih, lw, in_kind, in_bh, 73, 41);
            // Partial dst & fractional src crop
            put(&mut c.0, slot_base(0), 256, 30, 0x1_4000);
            put(&mut c.0, slot_base(0), 288, 30, ((iw - 3) as u64) << 16);
            put(&mut c.0, slot_base(0), 320, 30, 0x0_8000);
            put(&mut c.0, slot_base(0), 352, 30, ((ih - 2) as u64) << 16);
            put(&mut c.0, slot_base(0), 384, 14, 3);
            put(&mut c.0, slot_base(0), 400, 14, 80); // clipped right past 73
            put(&mut c.0, slot_base(0), 416, 14, 2);
            put(&mut c.0, slot_base(0), 432, 14, 45); // clipped bottom past 41
            if rng.next_u32() % 2 == 0 {
                fill_random_matrix(&mut c.0, 0, &mut rng);
            }
            assert_equiv(
                &format!("mem in_fmt={in_fmt} out_fmt={out_fmt}"),
                &mem_seed,
                &c.0,
                &mut frames,
                &[[IN_Y, IN_U, IN_V]],
                [OUT_Y, OUT_UV, 0],
                Some(&mut vic),
            );
        }
    }

    // 0 slots enabled (background only) + 2 slots enabled + output luma smaller/larger than w/h
    {
        let mut c0 = Cfg::new();
        c0.out(fmt::Y8_V8U8_N420, 32, 24, 0, 0);
        put(&mut c0.0, 16, 6, 10, 128 << 2);
        put(&mut c0.0, 16, 16, 10, 77 << 2);
        put(&mut c0.0, 16, 26, 10, 99 << 2);
        put(&mut c0.0, 16, 36, 10, 111 << 2);
        assert_equiv(
            "0 slots background",
            &base_mem,
            &c0.0,
            &mut frames,
            &[[IN_Y, IN_U, IN_V]],
            [OUT_Y, OUT_UV, 0],
            Some(&mut vic),
        );
    }

    {
        // Larger output luma_width/luma_height than w/h and two overlapping slots
        base_mem.fill(0x7E);
        frames.insert(IN_Y, random_frame(&mut rng, 40, 28, 4, 2));
        frames.insert(IN_Y + 0x10_0000, random_frame(&mut rng, 20, 14, 0, 0));
        let mut c2 = Cfg::new();
        c2.out(fmt::Y8_V8U8_N420, 40, 28, 1, 1);
        put(&mut c2.0, 32, 64, 14, 48 - 1); // luma_width = 48 > 40
        put(&mut c2.0, 32, 78, 14, 32 - 1); // luma_height = 32 > 28
        c2.slot(fmt::Y8_V8U8_N420, 40, 28, 40, 0, 0, 40, 28);
        // Enable slot 1
        let b1 = slot_base(1);
        put(&mut c2.0, b1, 0, 1, 1);
        put(&mut c2.0, b1, 138, 10, 1023);
        put(&mut c2.0, b1, 160, 10, 1023);
        put(&mut c2.0, b1, 170, 1, 1);
        put(&mut c2.0, b1, 288, 30, 19 << 16);
        put(&mut c2.0, b1, 352, 30, 13 << 16);
        put(&mut c2.0, b1, 384, 14, 5);
        put(&mut c2.0, b1, 400, 14, 24);
        put(&mut c2.0, b1, 416, 14, 3);
        put(&mut c2.0, b1, 432, 14, 16);
        put(&mut c2.0, b1 + 64, 0, 7, fmt::Y8_V8U8_N420 as u64);
        assert_equiv(
            "2 slots + padded luma out",
            &base_mem,
            &c2.0,
            &mut frames,
            &[[IN_Y, IN_U, 0], [IN_Y + 0x10_0000, IN_U, 0]],
            [OUT_Y, OUT_UV, 0],
            Some(&mut vic),
        );
    }
}

#[test]
fn equiv_40_random_configs_reusing_one_vic() {
    let mut rng = Rng(0x1337_C0DE_9988_7766);
    let mem_seed = vec![0x91u8; 20 << 20];
    let mut vic = Vic::default();
    let fmts = [fmt::Y8_V8U8_N420, fmt::Y8_U8V8_N420, fmt::A8B8G8R8, fmt::X8B8G8R8, fmt::A8R8G8B8, fmt::X8R8G8B8];

    for iter in 0..40 {
        let iw = rng.range(16, 160);
        let ih = rng.range(16, 120);
        let ow = if iter % 3 == 0 { iw } else { rng.range(16, 180) };
        let oh = if iter % 3 == 1 { ih } else { rng.range(16, 140) };
        let mut frames = FrameStore::new();
        let (pad_l, pad_c) = (rng.range(0, 16), rng.range(0, 8));
        frames.insert(IN_Y, random_frame(&mut rng, iw, ih, pad_l, pad_c));

        let out_fmt = fmts[(rng.next_u32() as usize) % fmts.len()];
        let out_kind = rng.next_u32() % 2;
        let out_bh = if out_kind == 0 { 0 } else { rng.range(0, 3) };

        let mut c = Cfg::new();
        c.out(out_fmt, ow, oh, out_kind, out_bh);
        c.slot(fmt::Y8_V8U8_N420, iw, ih, iw, 0, 0, ow, oh);
        if rng.next_u32() % 2 == 0 {
            // All-zero src/dst defaults in half of those
            if rng.next_u32() % 2 == 0 {
                for lo in [256, 288, 320, 352] {
                    put(&mut c.0, slot_base(0), lo, 30, 0);
                }
            }
            if rng.next_u32() % 2 == 0 {
                for lo in [384, 400, 416, 432] {
                    put(&mut c.0, slot_base(0), lo, 14, 0);
                }
            }
        }
        if rng.next_u32() % 2 == 0 {
            fill_random_matrix(&mut c.0, 0, &mut rng);
        }
        assert_equiv(
            &format!("random iter {iter}: {iw}x{ih}->{ow}x{oh} fmt={out_fmt}"),
            &mem_seed,
            &c.0,
            &mut frames,
            &[[IN_Y, IN_U, 0]],
            [OUT_Y, OUT_UV, 0],
            Some(&mut vic),
        );
    }
}

fn to_nv12_frame(planar: &DecodedFrame, pad_uv: u32) -> DecodedFrame {
    let cw = planar.width.div_ceil(2);
    let ch = planar.height.div_ceil(2);
    let cs = planar.chroma_stride;
    let uv_stride = cw * 2 + pad_uv;
    let mut uv = vec![0x99u8; (uv_stride * ch) as usize];
    for cy in 0..ch {
        for cx in 0..cw {
            let src_idx = (cy * cs + cx) as usize;
            let dst_idx = (cy * uv_stride + cx * 2) as usize;
            uv[dst_idx] = planar.cb[src_idx];
            uv[dst_idx + 1] = planar.cr[src_idx];
        }
    }
    DecodedFrame {
        width: planar.width,
        height: planar.height,
        luma: planar.luma.clone(),
        luma_stride: planar.luma_stride,
        cb: Vec::new(),
        cr: Vec::new(),
        uv,
        chroma_stride: uv_stride,
    }
}

struct InPlaceMem {
    inner: Mem,
    in_place_writes: usize,
}

impl EngineHost for InPlaceMem {
    fn read(&mut self, iova: u64, out: &mut [u8]) -> bool {
        self.inner.read(iova, out)
    }
    fn write(&mut self, iova: u64, data: &[u8]) -> bool {
        self.inner.write(iova, data)
    }
    fn write_in_place(&mut self, iova: u64, len: usize, fill: &mut dyn FnMut(&mut [u8])) -> Option<bool> {
        let start = iova as usize;
        let end = start.checked_add(len)?;
        if end > self.inner.bytes.len() {
            return Some(false);
        }
        fill(&mut self.inner.bytes[start..end]);
        self.in_place_writes += 1;
        Some(true)
    }
    fn decode(
        &mut self,
        codec: kanso_nvdrv::video::Codec,
        data: &[u8],
    ) -> Result<Option<DecodedFrame>, kanso_nvdrv::video::DecodeError> {
        self.inner.decode(codec, data)
    }
    fn log(&mut self, args: std::fmt::Arguments<'_>) {
        self.inner.log(args);
    }
    fn trace(&self) -> bool {
        self.inner.trace()
    }
    fn dump(&mut self, name: &str, data: &[u8]) {
        self.inner.dump(name, data);
    }
}

#[test]
fn equiv_nv12_frame_and_in_place_write() {
    let mut rng = Rng(0xA112_7788_1920_1088);
    let mem_seed = vec![0xD3u8; 24 << 20];
    let mut vic_new = Vic::default();
    let mut ref_vic = ref_impl::RefVic::default();

    for &(iw, ih, ow, oh, pad_uv, out_fmt, out_kind, out_bh) in &[
        (1920u32, 1080u32, 1920u32, 1088u32, 0u32, fmt::Y8_V8U8_N420, 0u32, 0u32),
        (1920, 1080, 1920, 1088, 16, fmt::Y8_U8V8_N420, 0, 0),
        (1920, 1080, 1920, 1088, 0, fmt::Y8_V8U8_N420, 1, 1),
        (1920, 1080, 1920, 1088, 0, fmt::A8B8G8R8, 1, 1),
        (1920, 1080, 1920, 1080, 0, fmt::A8B8G8R8, 0, 0),
        (1920, 1080, 1920, 1080, 0, fmt::A8B8G8R8, 1, 1),
        (1920, 1080, 1920, 1080, 16, fmt::X8R8G8B8, 1, 1),
        (65, 35, 79, 43, 4, fmt::Y8_V8U8_N420, 0, 0),
        (65, 35, 79, 43, 0, fmt::Y8_U8V8_N420, 1, 2),
        (65, 35, 65, 35, 4, fmt::A8B8G8R8, 1, 1),
    ] {
        for use_matrix in [false, true] {
            if use_matrix && !matches!(out_fmt, fmt::A8B8G8R8 | fmt::X8R8G8B8) {
                continue;
            }
            let planar = random_frame(&mut rng, iw, ih, 8, 4);
            let nv12 = to_nv12_frame(&planar, pad_uv);
            let mut frames_ref = FrameStore::new();
            frames_ref.insert(IN_Y, planar);
            let mut frames_nv12 = FrameStore::new();
            frames_nv12.insert(IN_Y, nv12);

            let mut c = Cfg::new();
            c.out(out_fmt, ow, oh, out_kind, out_bh);
            c.slot(fmt::Y8_V8U8_N420, iw, ih, iw, 0, 0, ow, oh);
            if use_matrix {
                let m = slot_base(0) + 96;
                let mask20 = |v: i32| (v as u32 as u64) & 0xF_FFFF;
                put(&mut c.0, m, 60, 4, 0);
                put(&mut c.0, m, 0, 20, mask20(298));
                put(&mut c.0, m, 64, 20, mask20(0));
                put(&mut c.0, m, 128, 20, mask20(459));
                put(&mut c.0, m, 192, 20, mask20(-254_000));
                put(&mut c.0, m, 20, 20, mask20(298));
                put(&mut c.0, m, 84, 20, mask20(-55));
                put(&mut c.0, m, 148, 20, mask20(-136));
                put(&mut c.0, m, 212, 20, mask20(78_640));
                put(&mut c.0, m, 40, 20, mask20(298));
                put(&mut c.0, m, 104, 20, mask20(541));
                put(&mut c.0, m, 168, 20, mask20(0));
                put(&mut c.0, m, 232, 20, mask20(-284_000));
                put(&mut c.0, m, 127, 1, 1);
            }

            let mut mem_ref = Mem::new(mem_seed.len());
            mem_ref.bytes.copy_from_slice(&mem_seed);
            mem_ref.bytes[CFG_IOVA as usize..CFG_IOVA as usize + c.0.len()].copy_from_slice(&c.0);
            run_ref(&mut ref_vic, &mut mem_ref, &mut frames_ref, CFG_IOVA, &[[IN_Y, IN_U, 0]], [OUT_Y, OUT_UV, 0]);

            let mut mem_in_place = InPlaceMem { inner: Mem::new(mem_seed.len()), in_place_writes: 0 };
            mem_in_place.inner.bytes.copy_from_slice(&mem_seed);
            mem_in_place.inner.bytes[CFG_IOVA as usize..CFG_IOVA as usize + c.0.len()].copy_from_slice(&c.0);

            vic_new.write_method(regs::SET_APPLICATION_ID, 1, &mut mem_in_place, &mut frames_nv12);
            vic_new.write_method(
                regs::SET_CONFIG_STRUCT_OFFSET,
                (CFG_IOVA >> 8) as u32,
                &mut mem_in_place,
                &mut frames_nv12,
            );
            for (p, a) in [IN_Y, IN_U, 0].iter().enumerate() {
                vic_new.write_method(regs::surface_reg(0, 0, p), (*a >> 8) as u32, &mut mem_in_place, &mut frames_nv12);
            }
            for (p, a) in [OUT_Y, OUT_UV, 0].iter().enumerate() {
                vic_new.write_method(
                    regs::SET_OUTPUT_SURFACE + p as u32,
                    (*a >> 8) as u32,
                    &mut mem_in_place,
                    &mut frames_nv12,
                );
            }
            vic_new.write_method(regs::EXECUTE, 0, &mut mem_in_place, &mut frames_nv12);

            assert!(mem_in_place.in_place_writes > 0);
            assert_eq!(
                mem_in_place.inner.bytes, mem_ref.bytes,
                "NV12 mismatch for {iw}x{ih}->{ow}x{oh} fmt={out_fmt} matrix={use_matrix}"
            );
        }
    }
}

#[test]
fn equiv_folded_matrix_shift9_jamboree_and_variants() {
    let mut rng = Rng(0x5A99_1920_1088_0001);
    let mem_seed = vec![0xD3u8; 24 << 20];
    let mut vic_new = Vic::default();
    let mut ref_vic = ref_impl::RefVic::default();

    let jamboree_coeff =
        [[152_618i32, 0, 234_979, -254_802], [152_618, -27_950, -69_849, 78_955], [152_618, 276_881, 0, -296_828]];
    let nonzero_uv_coeff = [
        [152_618i32, 4_200, 234_979, -254_802],
        [152_618, -27_950, -69_849, 78_955],
        [152_618, 276_881, -3_100, -296_828],
    ];

    for &(iw, ih, ow, oh, pad_uv, out_fmt, out_kind, out_bh, shift, coeff, use_nv12) in &[
        (1920u32, 1088u32, 1920u32, 1080u32, 0u32, fmt::A8B8G8R8, 0u32, 0u32, 9u32, jamboree_coeff, true),
        (1920, 1088, 1920, 1080, 0, fmt::A8B8G8R8, 1, 1, 9, jamboree_coeff, true),
        (1920, 1088, 1920, 1080, 0, fmt::A8B8G8R8, 0, 0, 9, jamboree_coeff, false),
        (1920, 1088, 1920, 1080, 16, fmt::A8R8G8B8, 0, 0, 9, jamboree_coeff, true),
        (191, 107, 191, 107, 6, fmt::A8B8G8R8, 0, 0, 9, jamboree_coeff, true),
        (191, 107, 191, 107, 0, fmt::A8R8G8B8, 1, 1, 8, nonzero_uv_coeff, true),
        (128, 66, 128, 64, 0, fmt::A8B8G8R8, 0, 0, 7, nonzero_uv_coeff, false),
    ] {
        let planar = random_frame(&mut rng, iw, ih, 8, 4);
        let nv12 = to_nv12_frame(&planar, pad_uv);
        let mut frames_ref = FrameStore::new();
        frames_ref.insert(IN_Y, planar.clone());
        let mut frames_test = FrameStore::new();
        frames_test.insert(IN_Y, if use_nv12 { nv12 } else { planar });

        let mut c = Cfg::new();
        c.out(out_fmt, ow, oh, out_kind, out_bh);
        c.slot(fmt::Y8_V8U8_N420, iw, ih, iw, 0, 0, ow, oh);
        put(&mut c.0, slot_base(0), 352, 30, ((oh - 1) as u64) << 16);
        let m = slot_base(0) + 96;
        let mask20 = |v: i32| (v as u32 as u64) & 0xF_FFFF;
        put(&mut c.0, m, 60, 4, shift as u64);
        for (r, row) in coeff.iter().enumerate() {
            let bit = r as u32 * 20;
            put(&mut c.0, m, bit, 20, mask20(row[0]));
            put(&mut c.0, m, 64 + bit, 20, mask20(row[1]));
            put(&mut c.0, m, 128 + bit, 20, mask20(row[2]));
            put(&mut c.0, m, 192 + bit, 20, mask20(row[3]));
        }
        put(&mut c.0, m, 127, 1, 1);

        let mut mem_ref = Mem::new(mem_seed.len());
        mem_ref.bytes.copy_from_slice(&mem_seed);
        mem_ref.bytes[CFG_IOVA as usize..CFG_IOVA as usize + c.0.len()].copy_from_slice(&c.0);
        run_ref(&mut ref_vic, &mut mem_ref, &mut frames_ref, CFG_IOVA, &[[IN_Y, IN_U, 0]], [OUT_Y, OUT_UV, 0]);

        let mut mem_in_place = InPlaceMem { inner: Mem::new(mem_seed.len()), in_place_writes: 0 };
        mem_in_place.inner.bytes.copy_from_slice(&mem_seed);
        mem_in_place.inner.bytes[CFG_IOVA as usize..CFG_IOVA as usize + c.0.len()].copy_from_slice(&c.0);

        vic_new.write_method(regs::SET_APPLICATION_ID, 1, &mut mem_in_place, &mut frames_test);
        vic_new.write_method(
            regs::SET_CONFIG_STRUCT_OFFSET,
            (CFG_IOVA >> 8) as u32,
            &mut mem_in_place,
            &mut frames_test,
        );
        for (p, a) in [IN_Y, IN_U, 0].iter().enumerate() {
            vic_new.write_method(regs::surface_reg(0, 0, p), (*a >> 8) as u32, &mut mem_in_place, &mut frames_test);
        }
        for (p, a) in [OUT_Y, OUT_UV, 0].iter().enumerate() {
            vic_new.write_method(
                regs::SET_OUTPUT_SURFACE + p as u32,
                (*a >> 8) as u32,
                &mut mem_in_place,
                &mut frames_test,
            );
        }
        vic_new.write_method(regs::EXECUTE, 0, &mut mem_in_place, &mut frames_test);

        assert!(mem_in_place.in_place_writes > 0);
        assert_eq!(
            mem_in_place.inner.bytes, mem_ref.bytes,
            "Folded matrix mismatch for {iw}x{ih}->{ow}x{oh} fmt={out_fmt} kind={out_kind} shift={shift} nv12={use_nv12}"
        );
    }
}
