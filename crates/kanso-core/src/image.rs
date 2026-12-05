//! Pure no_std image decoder (JPEG via zune-jpeg, PNG via miniz_oxide) and deterministic placeholder art.

use alloc::vec;
use alloc::vec::Vec;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::tokens::{color, Color};

#[derive(Clone, Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>, // RGBA8
}

impl RgbaImage {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
            Self::decode_png(bytes)
        } else if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
            Self::decode_jpeg(bytes)
        } else {
            None
        }
    }

    pub fn decode_jpeg(bytes: &[u8]) -> Option<Self> {
        let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut decoder = JpegDecoder::new_with_options(bytes, opts);
        let pixels = decoder.decode().ok()?;
        let info = decoder.info()?;
        let w = info.width as u32;
        let h = info.height as u32;
        let expected_rgba = (w as usize) * (h as usize) * 4;
        let rgba = if pixels.len() == expected_rgba {
            pixels
        } else if pixels.len() == (w as usize) * (h as usize) * 3 {
            let mut out = Vec::with_capacity(expected_rgba);
            for rgb in pixels.chunks_exact(3) {
                out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            out
        } else if pixels.len() == (w as usize) * (h as usize) {
            let mut out = Vec::with_capacity(expected_rgba);
            for &g in &pixels {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        } else {
            return None;
        };
        Some(Self {
            width: w,
            height: h,
            pixels: rgba,
        })
    }

    pub fn decode_png(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
            return None;
        }
        let mut pos = 8;
        let mut width = 0u32;
        let mut height = 0u32;
        let mut bit_depth = 0u8;
        let mut color_type = 0u8;
        let mut interlace = 0u8;
        let mut idat = Vec::new();
        let mut palette: Vec<[u8; 4]> = Vec::new();

        while pos + 12 <= bytes.len() {
            let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
            let ctype = &bytes[pos + 4..pos + 8];
            let data_start = pos + 8;
            let data_end = data_start.checked_add(len)?;
            if data_end + 4 > bytes.len() {
                return None;
            }
            let chunk = &bytes[data_start..data_end];
            if ctype == b"IHDR" && len >= 13 {
                width = u32::from_be_bytes(chunk[0..4].try_into().ok()?);
                height = u32::from_be_bytes(chunk[4..8].try_into().ok()?);
                bit_depth = chunk[8];
                color_type = chunk[9];
                interlace = chunk[12];
            } else if ctype == b"PLTE" {
                for rgb in chunk.chunks_exact(3) {
                    palette.push([rgb[0], rgb[1], rgb[2], 255]);
                }
            } else if ctype == b"tRNS" && color_type == 3 {
                for (idx, &alpha) in chunk.iter().enumerate() {
                    if let Some(entry) = palette.get_mut(idx) {
                        entry[3] = alpha;
                    }
                }
            } else if ctype == b"IDAT" {
                idat.extend_from_slice(chunk);
            } else if ctype == b"IEND" {
                break;
            }
            pos = data_end + 4;
        }

        if width == 0 || height == 0 || bit_depth != 8 || interlace != 0 {
            return None;
        }

        let bpp = match color_type {
            0 => 1usize, // Gray
            2 => 3usize, // RGB
            3 => 1usize, // Indexed
            4 => 2usize, // Gray + Alpha
            6 => 4usize, // RGBA
            _ => return None,
        };

        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&idat).ok()?;
        let row_bytes = (width as usize).checked_mul(bpp)?;
        let expected = (row_bytes + 1).checked_mul(height as usize)?;
        if raw.len() < expected {
            return None;
        }

        let mut prev = vec![0u8; row_bytes];
        let mut curr = vec![0u8; row_bytes];
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];

        for y in 0..(height as usize) {
            let line = &raw[y * (row_bytes + 1)..(y + 1) * (row_bytes + 1)];
            let filter = line[0];
            let src = &line[1..];
            for i in 0..row_bytes {
                let a = if i >= bpp { curr[i - bpp] } else { 0 };
                let b = prev[i];
                let c = if i >= bpp { prev[i - bpp] } else { 0 };
                let recon = match filter {
                    0 => src[i],
                    1 => src[i].wrapping_add(a),
                    2 => src[i].wrapping_add(b),
                    3 => src[i].wrapping_add((((a as u16) + (b as u16)) >> 1) as u8),
                    4 => src[i].wrapping_add(paeth(a, b, c)),
                    _ => return None,
                };
                curr[i] = recon;
            }

            let dst_row = &mut rgba[y * (width as usize) * 4..(y + 1) * (width as usize) * 4];
            match color_type {
                0 => {
                    for x in 0..(width as usize) {
                        let v = curr[x];
                        dst_row[x * 4..x * 4 + 4].copy_from_slice(&[v, v, v, 255]);
                    }
                }
                2 => {
                    for x in 0..(width as usize) {
                        let o = x * 3;
                        dst_row[x * 4..x * 4 + 4].copy_from_slice(&[curr[o], curr[o + 1], curr[o + 2], 255]);
                    }
                }
                3 => {
                    for x in 0..(width as usize) {
                        let px = palette.get(curr[x] as usize).copied().unwrap_or([26, 26, 28, 255]);
                        dst_row[x * 4..x * 4 + 4].copy_from_slice(&px);
                    }
                }
                4 => {
                    for x in 0..(width as usize) {
                        let v = curr[x * 2];
                        let a = curr[x * 2 + 1];
                        dst_row[x * 4..x * 4 + 4].copy_from_slice(&[v, v, v, a]);
                    }
                }
                6 => {
                    dst_row.copy_from_slice(&curr);
                }
                _ => return None,
            }
            core::mem::swap(&mut prev, &mut curr);
        }

        Some(Self {
            width,
            height,
            pixels: rgba,
        })
    }

    /// Generates an NX2Apple ConsolePlaceholder gradient banner (480x270) tinted deterministically by title.
    pub fn placeholder_for_title(title: &str) -> Self {
        let accents = [
            color::ACCENT,
            color::STATUS_READY,
            color::STATUS_WARNING,
            Color::rgb(0x6E, 0xA8, 0xFF),
        ];
        let mut seed: u32 = 5381;
        for b in title.bytes() {
            seed = seed.wrapping_mul(33).wrapping_add(b as u32);
        }
        let accent = accents[(seed as usize) % accents.len()];
        let top = Color::rgba_u8(0x1E, 0x1E, 0x22, 255).lerp(accent, 0.36);
        let mid = color::SURFACE.lerp(accent, 0.14);
        let bot = color::BACKGROUND;

        let w = 480u32;
        let h = 270u32;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let cx = w as f32 * (0.28 + ((seed % 40) as f32 / 100.0));
        let cy = h as f32 * 0.32;

        for y in 0..h {
            let fy = y as f32 / h as f32;
            for x in 0..w {
                let fx = x as f32 / w as f32;
                let diag = (fx * 0.55 + fy * 0.65).clamp(0.0, 1.0);
                let base = if diag < 0.5 {
                    top.lerp(mid, diag * 2.0)
                } else {
                    mid.lerp(bot, (diag - 0.5) * 2.0)
                };
                // Subtle soft radial highlight for rich editorial depth
                let dx = (x as f32 - cx) / (w as f32 * 0.55);
                let dy = (y as f32 - cy) / (h as f32 * 0.65);
                let dist = (dx * dx + dy * dy).min(1.0);
                let glow = (1.0 - dist) * (1.0 - dist) * 0.24;
                let col = base.lerp(accent, glow);

                let idx = ((y * w + x) * 4) as usize;
                pixels[idx] = (col.r.clamp(0.0, 1.0) * 255.0) as u8;
                pixels[idx + 1] = (col.g.clamp(0.0, 1.0) * 255.0) as u8;
                pixels[idx + 2] = (col.b.clamp(0.0, 1.0) * 255.0) as u8;
                pixels[idx + 3] = 255;
            }
        }
        Self {
            width: w,
            height: h,
            pixels,
        }
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = a as i32;
    let b = b as i32;
    let c = c as i32;
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_hbmenu_icon_decodes_at_256x256() {
        let icon_bytes = include_bytes!("../../../assets/icon.jpg");
        let img = RgbaImage::decode(icon_bytes).expect("icon.jpg must decode");
        assert_eq!(img.width, 256);
        assert_eq!(img.height, 256);
        assert_eq!(img.pixels.len(), 256 * 256 * 4);
    }
}
