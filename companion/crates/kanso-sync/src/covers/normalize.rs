use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageBuffer, Rgba, RgbaImage};

/// Extracts `(width, height)` from raw encoded image bytes without full pixel decode when possible.
pub fn image_dims(raw: &[u8]) -> Option<(u32, u32)> {
    let reader = image::ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    reader.into_dimensions().ok()
}

/// Strips EXIF (`APP1`, marker `0xE1`) segments from a JPEG byte stream to produce clean JFIF.
pub fn strip_exif_to_jfif(jpg_bytes: &[u8]) -> Vec<u8> {
    if jpg_bytes.len() < 2 || jpg_bytes[0] != 0xFF || jpg_bytes[1] != 0xD8 {
        return jpg_bytes.to_vec();
    }
    let mut out = Vec::with_capacity(jpg_bytes.len());
    out.extend_from_slice(&jpg_bytes[..2]);
    let mut i = 2usize;
    while i < jpg_bytes.len() {
        if jpg_bytes[i] != 0xFF {
            out.extend_from_slice(&jpg_bytes[i..]);
            break;
        }
        if i + 1 >= jpg_bytes.len() {
            out.push(jpg_bytes[i]);
            break;
        }
        let marker = jpg_bytes[i + 1];
        if marker == 0xDA {
            out.extend_from_slice(&jpg_bytes[i..]);
            break;
        }
        if matches!(marker, 0xD8 | 0xD9 | 0x00) || (0xD0..=0xD7).contains(&marker) {
            out.extend_from_slice(&jpg_bytes[i..i + 2]);
            i += 2;
            continue;
        }
        if i + 4 > jpg_bytes.len() {
            out.extend_from_slice(&jpg_bytes[i..]);
            break;
        }
        let seg_len = u16::from_be_bytes([jpg_bytes[i + 2], jpg_bytes[i + 3]]) as usize;
        let next = (i + 2 + seg_len).min(jpg_bytes.len());
        if marker != 0xE1 {
            out.extend_from_slice(&jpg_bytes[i..next]);
        }
        i = next;
    }
    out
}

fn composite_over_dark_bg(rgba: &RgbaImage) -> image::RgbImage {
    const BG_R: u16 = 14;
    const BG_G: u16 = 14;
    const BG_B: u16 = 15;

    let (w, h) = rgba.dimensions();
    ImageBuffer::from_fn(w, h, |x, y| {
        let Rgba([r, g, b, a]) = *rgba.get_pixel(x, y);
        if a == 255 {
            image::Rgb([r, g, b])
        } else if a == 0 {
            image::Rgb([BG_R as u8, BG_G as u8, BG_B as u8])
        } else {
            let alpha = a as u16;
            let inv = 255 - alpha;
            let out_r = ((r as u16 * alpha + BG_R * inv + 127) / 255) as u8;
            let out_g = ((g as u16 * alpha + BG_G * inv + 127) / 255) as u8;
            let out_b = ((b as u16 * alpha + BG_B * inv + 127) / 255) as u8;
            image::Rgb([out_r, out_g, out_b])
        }
    })
}

fn center_crop_to_aspect(img: DynamicImage, target_w: u32, target_h: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    let target_aspect = target_w as f32 / target_h.max(1) as f32;
    let src_aspect = w as f32 / h.max(1) as f32;

    if (src_aspect - target_aspect).abs() <= 0.02 {
        return img;
    }
    if src_aspect > target_aspect {
        let new_w = ((h as f32) * target_aspect).round() as u32;
        let x = w.saturating_sub(new_w) / 2;
        img.crop_imm(x, 0, new_w.max(1), h)
    } else {
        let new_h = ((w as f32) / target_aspect).round() as u32;
        let y = h.saturating_sub(new_h) / 2;
        img.crop_imm(0, y, w, new_h.max(1))
    }
}

/// Decodes an image, center-crops/resizes with Lanczos3 to `width x height`,
/// composites transparency over `#0E0E0F`, and encodes as clean JFIF JPEG.
pub fn normalize_cover_to_jpeg(raw: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let target_w = width.max(1);
    let target_h = height.max(1);
    let img = image::load_from_memory(raw).map_err(|e| format!("Image decode failed: {e}"))?;
    let cropped = center_crop_to_aspect(img, target_w, target_h);
    let resized = cropped.resize_exact(target_w, target_h, FilterType::Lanczos3);
    let rgb = composite_over_dark_bg(&resized.to_rgba8());

    let mut out = Cursor::new(Vec::new());
    let mut enc = JpegEncoder::new_with_quality(&mut out, 92);
    enc.encode_image(&rgb)
        .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok(strip_exif_to_jfif(&out.into_inner()))
}

/// Normalizes an arbitrary cover image to 1920x1080 JFIF JPEG.
pub fn normalize_cover_to_1080p_jpeg(raw: &[u8]) -> Result<Vec<u8>, String> {
    normalize_cover_to_jpeg(raw, 1920, 1080)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};

    #[test]
    fn normalizes_rgba_png_to_custom_jpeg_and_composites_dark_bg() {
        let img: RgbaImage = ImageBuffer::from_fn(32, 32, |x, _| {
            if x < 16 {
                Rgba([0, 0, 0, 0])
            } else {
                Rgba([255, 255, 255, 255])
            }
        });
        let mut png = Cursor::new(Vec::new());
        img.write_to(&mut png, ImageFormat::Png).unwrap();

        let jpg = normalize_cover_to_jpeg(png.get_ref(), 256, 256).unwrap();
        assert_eq!(&jpg[..2], &[0xFF, 0xD8]);
        assert_eq!(image_dims(&jpg), Some((256, 256)));

        let decoded = image::load_from_memory(&jpg).unwrap().to_rgb8();
        let left = decoded.get_pixel(16, 128);
        assert!(left[0] <= 20 && left[1] <= 20 && left[2] <= 20);
        let right = decoded.get_pixel(240, 128);
        assert!(right[0] >= 240 && right[1] >= 240 && right[2] >= 240);
    }

    #[test]
    fn strips_app1_exif_segment_from_jpeg() {
        let mut fake_jpg = vec![0xFF, 0xD8];
        fake_jpg.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x06, b'E', b'x', b'i', b'f']);
        fake_jpg.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x04, 0x01, 0x02]);
        fake_jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x03, 0xAA, 0xFF, 0xD9]);

        let cleaned = strip_exif_to_jfif(&fake_jpg);
        assert_eq!(
            cleaned,
            vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x01, 0x02, 0xFF, 0xDA, 0x00, 0x03, 0xAA, 0xFF, 0xD9]
        );
    }
}
