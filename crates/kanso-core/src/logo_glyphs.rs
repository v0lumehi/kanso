//! Console logos that the menu's font draws as characters.
//!
//! Each logo is a white image with an alpha channel in `assets/logos` (sources and their terms: `THIRD_PARTY.md`).
//! It has a character in the Unicode private use area. [`crate::font::FontAtlas`] asks [`rasterize`] for that
//! character in place of the font, so a logo stands in a line of text, takes the text's colour and is laid out
//! and cut off as a letter is.

use alloc::vec;
use alloc::vec::Vec;

use crate::image::RgbaImage;

/// The characters of the logos.
pub const SWITCH1: char = '\u{E000}';
pub const SWITCH2: char = '\u{E001}';
pub const NDS: char = '\u{E002}';
pub const GBA: char = '\u{E003}';
pub const GBC: char = '\u{E004}';
pub const PSP: char = '\u{E005}';
pub const GAMECUBE: char = '\u{E006}';

/// The first characters of the colour layers of a logo (see [`color_layers`]).
const GBC_LAYER: u32 = 0xE010;
const GBA_LAYER: u32 = 0xE020;

struct Logo {
    ch: char,
    png: &'static [u8],
    /// The logo's height as a share of the font size. A long word mark is lower than a symbol, so that the
    /// two have about the same weight in a line.
    height: f32,
}

static LOGOS: [Logo; 15] = [
    Logo { ch: SWITCH1, png: include_bytes!("../../../assets/logos/switch1.png"), height: 1.30 },
    Logo { ch: SWITCH2, png: include_bytes!("../../../assets/logos/switch2.png"), height: 1.30 },
    Logo { ch: NDS, png: include_bytes!("../../../assets/logos/nds.png"), height: 0.95 },
    Logo { ch: GBA, png: include_bytes!("../../../assets/logos/gba.png"), height: 0.80 },
    Logo { ch: GBC, png: include_bytes!("../../../assets/logos/gbc.png"), height: 0.85 },
    Logo { ch: PSP, png: include_bytes!("../../../assets/logos/psp.png"), height: 0.85 },
    Logo { ch: GAMECUBE, png: include_bytes!("../../../assets/logos/gamecube.png"), height: 1.25 },
    layer(GBC_LAYER, include_bytes!("../../../assets/logos/gbc_0.png"), 0.85),
    layer(GBC_LAYER + 1, include_bytes!("../../../assets/logos/gbc_1.png"), 0.85),
    layer(GBC_LAYER + 2, include_bytes!("../../../assets/logos/gbc_2.png"), 0.85),
    layer(GBC_LAYER + 3, include_bytes!("../../../assets/logos/gbc_3.png"), 0.85),
    layer(GBC_LAYER + 4, include_bytes!("../../../assets/logos/gbc_4.png"), 0.85),
    layer(GBC_LAYER + 5, include_bytes!("../../../assets/logos/gbc_5.png"), 0.85),
    layer(GBA_LAYER, include_bytes!("../../../assets/logos/gba_0.png"), 1.0),
    layer(GBA_LAYER + 1, include_bytes!("../../../assets/logos/gba_1.png"), 1.0),
];

const fn layer(code: u32, png: &'static [u8], height: f32) -> Logo {
    let ch = match char::from_u32(code) {
        Some(ch) => ch,
        None => '\u{E0FF}',
    };
    Logo { ch, png, height }
}

/// One colour of a logo that has more than one: the character that draws the part, and the part's colour.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ColorLayer {
    pub ch: char,
    pub rgb: (u8, u8, u8),
}

const fn color_layer(code: u32, r: u8, g: u8, b: u8) -> ColorLayer {
    let ch = match char::from_u32(code) {
        Some(ch) => ch,
        None => '\u{E0FF}',
    };
    ColorLayer { ch, rgb: (r, g, b) }
}

/// "GAME BOY" is dark blue in the logo; on the dark screen it is white. The letters of "COLOR" keep their colours.
static GBC_LAYERS: [ColorLayer; 6] = [
    color_layer(GBC_LAYER, 255, 255, 255),
    color_layer(GBC_LAYER + 1, 184, 10, 65),
    color_layer(GBC_LAYER + 2, 78, 75, 168),
    color_layer(GBC_LAYER + 3, 110, 177, 34),
    color_layer(GBC_LAYER + 4, 218, 172, 6),
    color_layer(GBC_LAYER + 5, 0, 147, 138),
];

/// The blue outline, then the white letters.
static GBA_LAYERS: [ColorLayer; 2] = [
    color_layer(GBA_LAYER, 31, 0, 204),
    color_layer(GBA_LAYER + 1, 255, 255, 255),
];

/// The colour layers of the logo with the character `ch`, for a dark background. All layers of a logo have the
/// same size: draw them at the same place, in this order. Empty for a logo of one colour.
pub fn color_layers(ch: char) -> &'static [ColorLayer] {
    match ch {
        GBC => &GBC_LAYERS,
        GBA => &GBA_LAYERS,
        _ => &[],
    }
}

/// A logo as a glyph: coverage values, one byte for each pixel, row by row from the top.
pub struct LogoBitmap {
    pub width: usize,
    pub height: usize,
    pub coverage: Vec<u8>,
}

/// Whether `ch` is the character of a logo.
pub fn is_logo(ch: char) -> bool {
    LOGOS.iter().any(|l| l.ch == ch)
}

/// The logo of `ch` for a font of `size` pixels. `None` when `ch` is no logo or its image cannot be read.
pub fn rasterize(ch: char, size: f32) -> Option<LogoBitmap> {
    let logo = LOGOS.iter().find(|l| l.ch == ch)?;
    let img = RgbaImage::decode_png(logo.png)?;
    let (sw, sh) = (img.width as usize, img.height as usize);
    if sw == 0 || sh == 0 {
        return None;
    }
    let alpha: Vec<u8> = img.pixels.chunks_exact(4).map(|p| p[3]).collect();
    let height = ((size * logo.height) + 0.5) as usize;
    let height = height.clamp(1, sh);
    let width = ((sw * height) as f32 / sh as f32 + 0.5) as usize;
    let width = width.max(1);
    Some(LogoBitmap {
        width,
        height,
        coverage: scale_down(&alpha, sw, sh, width, height),
    })
}

/// `src` (`sw` x `sh`) made smaller to `dw` x `dh`: each new pixel is the mean of the pixels it covers, with the
/// pixels at its edges counted by the part it covers.
pub fn scale_down(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src.len() < sw * sh {
        return out;
    }
    let (fx, fy) = (sw as f32 / dw as f32, sh as f32 / dh as f32);
    for dy in 0..dh {
        let (y0, y1) = (dy as f32 * fy, (dy + 1) as f32 * fy);
        for dx in 0..dw {
            let (x0, x1) = (dx as f32 * fx, (dx + 1) as f32 * fx);
            let (mut sum, mut area) = (0.0f32, 0.0f32);
            let mut sy = y0 as usize;
            while (sy as f32) < y1 && sy < sh {
                let wy = (y1.min((sy + 1) as f32) - y0.max(sy as f32)).max(0.0);
                let mut sx = x0 as usize;
                while (sx as f32) < x1 && sx < sw {
                    let wx = (x1.min((sx + 1) as f32) - x0.max(sx as f32)).max(0.0);
                    sum += src[sy * sw + sx] as f32 * wx * wy;
                    area += wx * wy;
                    sx += 1;
                }
                sy += 1;
            }
            if area > 0.0 {
                out[dy * dw + dx] = (sum / area + 0.5).min(255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_logo_decodes_and_keeps_its_shape() {
        for logo in &LOGOS {
            let img = RgbaImage::decode_png(logo.png).expect("logo image decodes");
            let glyph = rasterize(logo.ch, 20.0).expect("logo rasterizes");
            assert_eq!(glyph.coverage.len(), glyph.width * glyph.height);
            let want = img.width as f32 / img.height as f32;
            let got = glyph.width as f32 / glyph.height as f32;
            assert!((want - got).abs() / want < 0.08, "aspect {want} became {got}");
            assert!(glyph.coverage.iter().any(|&c| c > 200), "the logo has full pixels");
            assert!(glyph.coverage.iter().any(|&c| c == 0), "the logo has empty pixels");
        }
        for layers in [color_layers(GBC), color_layers(GBA)] {
            let first = rasterize(layers[0].ch, 40.0).expect("layer rasterizes");
            for l in layers {
                let g = rasterize(l.ch, 40.0).expect("layer rasterizes");
                assert_eq!((g.width, g.height), (first.width, first.height));
            }
        }
        assert!(color_layers(NDS).is_empty());
        assert!(is_logo(GBA));
        assert!(!is_logo('A'));
        assert!(rasterize('A', 20.0).is_none());
    }

    #[test]
    fn scale_down_takes_the_mean_of_the_covered_pixels() {
        // 4x2 to 2x1: each new pixel covers a 2x2 block.
        let src = [0, 255, 100, 100, 255, 0, 100, 100];
        assert_eq!(scale_down(&src, 4, 2, 2, 1), vec![128, 100]);
        // 3x1 to 2x1: the middle pixel counts half for each side.
        assert_eq!(scale_down(&[0, 90, 255], 3, 1, 2, 1), vec![30, 200]);
        assert_eq!(scale_down(&[1, 2], 0, 0, 2, 1), vec![0, 0]);
    }
}
