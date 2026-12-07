//! Manrope static-weight (Medium 500, SemiBold 600, ExtraBold 800) font rasterizer & glyph atlas.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use fontdue::{Font, FontSettings};

pub const ATLAS_SIZE: usize = 2048;
static MANROPE_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/Manrope-Medium.ttf");
static MANROPE_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/Manrope-SemiBold.ttf");
static MANROPE_EXTRABOLD: &[u8] = include_bytes!("../../../assets/fonts/Manrope-ExtraBold.ttf");

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FontWeight {
    Medium,
    SemiBold,
    ExtraBold,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct GlyphKey {
    weight: FontWeight,
    ch: char,
    px_tenths: u16,
}

#[derive(Copy, Clone, Debug)]
pub struct GlyphInfo {
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    pub width: f32,
    pub height: f32,
    pub xmin: f32,
    pub ymin: f32,
    pub advance: f32,
}

pub struct FontAtlas {
    medium: Font,
    semibold: Font,
    extrabold: Font,
    glyphs: BTreeMap<GlyphKey, GlyphInfo>,
    pub pixels: Vec<u8>,
    pub dirty: bool,
    cursor_x: usize,
    cursor_y: usize,
    row_height: usize,
}

impl FontAtlas {
    pub fn new() -> Self {
        let settings = FontSettings {
            collection_index: 0,
            scale: 120.0,
            load_substitutions: true,
        };
        Self {
            medium: Font::from_bytes(MANROPE_MEDIUM, settings).expect("Manrope-Medium.ttf"),
            semibold: Font::from_bytes(MANROPE_SEMIBOLD, settings).expect("Manrope-SemiBold.ttf"),
            extrabold: Font::from_bytes(MANROPE_EXTRABOLD, settings).expect("Manrope-ExtraBold.ttf"),
            glyphs: BTreeMap::new(),
            pixels: vec![0u8; ATLAS_SIZE * ATLAS_SIZE],
            dirty: true,
            cursor_x: 2,
            cursor_y: 2,
            row_height: 0,
        }
    }

    pub fn used_height(&self) -> usize {
        (self.cursor_y + self.row_height + 2).min(ATLAS_SIZE)
    }

    fn font_for(&self, weight: FontWeight) -> &Font {
        match weight {
            FontWeight::Medium => &self.medium,
            FontWeight::SemiBold => &self.semibold,
            FontWeight::ExtraBold => &self.extrabold,
        }
    }

    pub fn line_metrics(&self, size: f32, weight: FontWeight) -> (f32, f32, f32) {
        if let Some(m) = self.font_for(weight).horizontal_line_metrics(size) {
            (m.ascent, m.descent, m.new_line_size)
        } else {
            (size * 0.82, -size * 0.22, size * 1.24)
        }
    }

    pub fn center_y_in(&mut self, rect_y: f32, rect_h: f32, size: f32, weight: FontWeight) -> f32 {
        let (ascent, _, _) = self.line_metrics(size, weight);
        let cap_h = self.glyph('H', size, weight).height;
        let cap = if cap_h > 1.0 { cap_h } else { size * 0.72 };
        rect_y + (rect_h + cap) * 0.5 - ascent
    }

    /// As [`Self::center_y_in`], but the middle of the small letters is at the middle of the rect. A line in
    /// mixed case looks centred this way next to a symbol; with its capital letters centred it looks too low.
    pub fn center_x_height_y_in(&mut self, rect_y: f32, rect_h: f32, size: f32, weight: FontWeight) -> f32 {
        let (ascent, _, _) = self.line_metrics(size, weight);
        let x_h = self.glyph('x', size, weight).height;
        let x_h = if x_h > 1.0 { x_h } else { size * 0.52 };
        rect_y + (rect_h + x_h) * 0.5 - ascent
    }

    #[allow(clippy::too_many_arguments)]
    pub fn pair_y_in(
        &mut self,
        rect_y: f32,
        rect_h: f32,
        size1: f32,
        w1: FontWeight,
        size2: f32,
        w2: FontWeight,
        gap: f32,
    ) -> (f32, f32) {
        let (asc1, _, _) = self.line_metrics(size1, w1);
        let (asc2, _, _) = self.line_metrics(size2, w2);
        let h1 = self.glyph('H', size1, w1).height;
        let h2 = self.glyph('H', size2, w2).height;
        let cap1 = if h1 > 1.0 { h1 } else { size1 * 0.72 };
        let cap2 = if h2 > 1.0 { h2 } else { size2 * 0.72 };
        let block_h = cap1 + gap + cap2;
        let top = rect_y + (rect_h - block_h) * 0.5;
        let y1 = top + cap1 - asc1;
        let y2 = top + cap1 + gap + cap2 - asc2;
        (y1, y2)
    }

    pub fn glyph(&mut self, ch: char, size: f32, weight: FontWeight) -> GlyphInfo {
        let px_tenths = ((size.clamp(6.0, 192.0) * 10.0) + 0.5) as u16;
        let key = GlyphKey { weight, ch, px_tenths };
        if let Some(&info) = self.glyphs.get(&key) {
            return info;
        }

        let actual_px = px_tenths as f32 / 10.0;
        let (w, h, xmin, ymin, advance, bitmap) = match self.logo_glyph(ch, actual_px, weight) {
            Some(logo) => logo,
            None => {
                let (m, bitmap) = self.font_for(weight).rasterize(ch, actual_px);
                (m.width, m.height, m.xmin as f32, m.ymin as f32, m.advance_width, bitmap)
            }
        };

        let mut u0 = 0.0;
        let mut v0 = 0.0;
        let mut u1 = 0.0;
        let mut v1 = 0.0;

        if w > 0 && h > 0 && w + 4 < ATLAS_SIZE {
            if self.cursor_x + w + 2 >= ATLAS_SIZE {
                self.cursor_x = 2;
                self.cursor_y += self.row_height + 2;
                self.row_height = 0;
            }
            if self.cursor_y + h + 2 >= ATLAS_SIZE {
                self.pixels.fill(0);
                self.glyphs.clear();
                self.cursor_x = 2;
                self.cursor_y = 2;
                self.row_height = 0;
            }
            let x0 = self.cursor_x;
            let y0 = self.cursor_y;
            for row in 0..h {
                let dst_start = (y0 + row) * ATLAS_SIZE + x0;
                let src_start = row * w;
                self.pixels[dst_start..dst_start + w].copy_from_slice(&bitmap[src_start..src_start + w]);
            }
            self.cursor_x += w + 2;
            self.row_height = self.row_height.max(h);
            self.dirty = true;

            u0 = x0 as f32 / ATLAS_SIZE as f32;
            v0 = y0 as f32 / ATLAS_SIZE as f32;
            u1 = (x0 + w) as f32 / ATLAS_SIZE as f32;
            v1 = (y0 + h) as f32 / ATLAS_SIZE as f32;
        }

        let info = GlyphInfo {
            u0,
            v0,
            u1,
            v1,
            width: w as f32,
            height: h as f32,
            xmin,
            ymin,
            advance,
        };
        self.glyphs.insert(key, info);
        info
    }

    /// The glyph of a console logo (see [`crate::logo_glyphs`]): width, height, left edge, bottom edge above the
    /// baseline, advance, coverage. The logo's middle is at the middle of a capital letter.
    fn logo_glyph(&mut self, ch: char, px: f32, weight: FontWeight) -> Option<(usize, usize, f32, f32, f32, Vec<u8>)> {
        if !crate::logo_glyphs::is_logo(ch) {
            return None;
        }
        let logo = crate::logo_glyphs::rasterize(ch, px)?;
        let cap_h = self.glyph('H', px, weight).height;
        let cap = if cap_h > 1.0 { cap_h } else { px * 0.72 };
        let ymin = libm::floorf((cap - logo.height as f32) * 0.5 + 0.5);
        Some((logo.width, logo.height, 0.0, ymin, logo.width as f32, logo.coverage))
    }

    pub fn measure_line(&mut self, text: &str, size: f32, tracking: f32, weight: FontWeight) -> f32 {
        let mut w = 0.0;
        let mut count = 0usize;
        for ch in text.chars() {
            let g = self.glyph(ch, size, weight);
            w += g.advance;
            count += 1;
        }
        if count > 1 {
            w += tracking * (count - 1) as f32;
        }
        w
    }

    pub fn layout_lines(
        &mut self,
        text: &str,
        size: f32,
        tracking: f32,
        weight: FontWeight,
        max_width: f32,
        max_lines: u16,
    ) -> Vec<String> {
        if max_width <= 1.0 {
            return vec![String::from(text)];
        }
        let max_lines = max_lines.max(1) as usize;
        let mut lines: Vec<String> = Vec::new();
        let mut current = String::new();

        let words: Vec<&str> = text.split_whitespace().collect();
        if words.is_empty() {
            return vec![String::new()];
        }

        for word in words {
            let candidate = if current.is_empty() {
                String::from(word)
            } else {
                let mut s = current.clone();
                s.push(' ');
                s.push_str(word);
                s
            };

            if self.measure_line(&candidate, size, tracking, weight) <= max_width {
                current = candidate;
            } else if lines.len() + 1 < max_lines {
                if !current.is_empty() {
                    lines.push(current);
                    current = String::from(word);
                } else {
                    lines.push(self.truncate_line(word, size, tracking, weight, max_width));
                }
            } else {
                current = self.truncate_line(&candidate, size, tracking, weight, max_width);
                break;
            }
        }
        if !current.is_empty() && lines.len() < max_lines {
            if self.measure_line(&current, size, tracking, weight) > max_width {
                current = self.truncate_line(&current, size, tracking, weight, max_width);
            }
            lines.push(current);
        }
        lines
    }

    fn truncate_line(
        &mut self,
        text: &str,
        size: f32,
        tracking: f32,
        weight: FontWeight,
        max_width: f32,
    ) -> String {
        if self.measure_line(text, size, tracking, weight) <= max_width {
            return String::from(text);
        }
        let mut out = String::new();
        for ch in text.chars() {
            let mut test = out.clone();
            test.push(ch);
            test.push('…');
            if self.measure_line(&test, size, tracking, weight) > max_width {
                break;
            }
            out.push(ch);
        }
        out.push('…');
        out
    }
}
