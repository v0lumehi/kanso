//! `xtask cap <folder> --layers=<out.bmp> [--layers-from=<depth>]`: the depth textures with layers of a
//! capture (or of a watch of the loader), one line of numbers for each layer and all layers in one picture.
//!
//! The loader writes a texture with layers as `texgpu_<key>.raw` (layer 0) and `texgpu_<key>_l<n>.raw`
//! (layer `n`). The picture has one row for each texture and one column for each layer, so the six faces of
//! the shadow map of a point light are side by side and the maps of different lights are below each other.
//!
//! The colours of the picture:
//! - white: the cleared far plane (a depth of 1 or more that is in the range);
//! - red: a depth outside 0..1, or not a number. A correct draw does not write such a depth;
//! - dark blue to light grey: a depth from `--layers-from` (0.95 when not given) to 1. The depths of a shadow
//!   map are near 1, so the range starts high.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::cap::{bmp_header, bmp_row_bytes, depth_value, name_of};

/// The depth where the shades of the picture start when `--layers-from` is not given.
pub const DEFAULT_FROM: f32 = 0.95;

/// The numbers of one layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerStats {
    /// The texels with a depth below 1 (a draw wrote them).
    pub below_one: usize,
    /// The texels with a depth outside 0..1, or not a number.
    pub outside: usize,
    /// The smallest depth, `None` for a layer without texels.
    pub min: Option<f32>,
}

/// The numbers of the depths of one layer.
pub fn layer_stats(depths: &[f32]) -> LayerStats {
    let mut s = LayerStats { below_one: 0, outside: 0, min: None };
    for &v in depths {
        if v < 1.0 {
            s.below_one += 1;
        }
        if !(0.0..=1.0).contains(&v) {
            s.outside += 1;
        }
        if !v.is_nan() && s.min.is_none_or(|m| v < m) {
            s.min = Some(v);
        }
    }
    s
}

/// The key of the texture and the layer from the name of a file of the loader: `texgpu_26811a4788_l2.raw`
/// gives `("26811a4788", 2)`. `None` for a file that is not a picture of a texture.
pub fn texture_key(file_name: &str) -> Option<(String, u32)> {
    let rest = file_name.strip_prefix("texgpu_")?.strip_suffix(".raw")?;
    match rest.rsplit_once("_l") {
        Some((key, layer)) if !key.is_empty() && !layer.is_empty() && layer.bytes().all(|b| b.is_ascii_digit()) => {
            Some((key.to_string(), layer.parse().ok()?))
        }
        _ if rest.is_empty() => None,
        _ => Some((rest.to_string(), 0)),
    }
}

/// The colour of one depth in the picture (red, green, blue).
pub fn depth_colour(v: f32, from: f32) -> [u8; 3] {
    if !(0.0..=1.0).contains(&v) {
        return [255, 0, 0];
    }
    if v >= 1.0 {
        return [255, 255, 255];
    }
    let g = (((v - from) / (1.0 - from)).clamp(0.0, 1.0) * 200.0) as u8;
    [g, g, 60 + g / 4 * 3]
}

/// One layer of a texture: its size and its depths, row after row.
struct Layer {
    w: usize,
    h: usize,
    depths: Vec<f32>,
}

/// Reads a `.raw` file of the loader as depths. An error for a file that is too short or has a colour format.
fn read_layer(path: &Path) -> Result<Layer, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let word = |i: usize| bytes.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(w), Some(h), Some(vk_format), Some(packed)) = (word(0), word(4), word(8), word(12)) else {
        return Err("shorter than its header".into());
    };
    let (w, h, bpp) = (w as usize, h as usize, (packed & 0xFFFF) as usize);
    let texels = bytes.get(16..).unwrap_or(&[]);
    if bpp == 0 || w == 0 || h == 0 || texels.len() < w * h * bpp {
        return Err(format!("{w}x{h} with {bpp} bytes per texel does not go into {} bytes", texels.len()));
    }
    let depths: Option<Vec<f32>> = texels[..w * h * bpp].chunks_exact(bpp).map(|t| depth_value(vk_format, t)).collect();
    let depths = depths.ok_or(format!("vk format {vk_format} is not a depth format"))?;
    Ok(Layer { w, h, depths })
}

/// Prints the numbers of each layer of each texture with more than one layer in `dir` and writes the picture
/// of all of them to `out`.
pub fn run(dir: &Path, out: &Path, from: f32) -> Result<(), String> {
    let mut files: BTreeMap<String, BTreeMap<u32, PathBuf>> = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if let Some((key, layer)) = texture_key(&name_of(&path)) {
            files.entry(key).or_default().insert(layer, path);
        }
    }
    let mut rows: Vec<Vec<Layer>> = Vec::new();
    for (key, layers) in &files {
        if layers.len() < 2 {
            continue;
        }
        let mut row = Vec::new();
        for (n, path) in layers {
            match read_layer(path) {
                Ok(layer) => {
                    let s = layer_stats(&layer.depths);
                    println!(
                        "texgpu_{key} layer {n}: {}x{} below 1: {} outside 0..1: {} min {}",
                        layer.w,
                        layer.h,
                        s.below_one,
                        s.outside,
                        s.min.map_or("-".to_string(), |m| m.to_string()),
                    );
                    row.push(layer);
                }
                Err(e) => println!("texgpu_{key} layer {n}: not read: {e}"),
            }
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    if rows.is_empty() {
        return Err(format!("{}: no depth texture with layers (texgpu_<key>_l<n>.raw)", dir.display()));
    }
    // Each cell has the size of the largest layer, and one column of green between the cells.
    let cell_w = rows.iter().flatten().map(|l| l.w).max().unwrap_or(1);
    let cell_h = rows.iter().flatten().map(|l| l.h).max().unwrap_or(1);
    let columns = rows.iter().map(Vec::len).max().unwrap_or(1);
    let (w, h) = ((cell_w + 1) * columns, cell_h * rows.len());
    let row_bytes = bmp_row_bytes(w);
    let mut bmp = bmp_header(w, h);
    for row in &rows {
        for y in 0..cell_h {
            let start = bmp.len();
            for column in 0..columns {
                let layer = row.get(column);
                for x in 0..cell_w {
                    let [r, g, b] = match layer {
                        Some(l) if x < l.w && y < l.h => depth_colour(l.depths[y * l.w + x], from),
                        _ => [128, 128, 128],
                    };
                    bmp.extend_from_slice(&[b, g, r]);
                }
                bmp.extend_from_slice(&[0, 160, 0]);
            }
            bmp.resize(start + row_bytes, 0);
        }
    }
    fs::write(out, bmp).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("{} textures with layers -> {} ({w}x{h}, shades from depth {from})", rows.len(), out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_a_file_gives_the_texture_and_the_layer() {
        assert_eq!(texture_key("texgpu_26811a4788.raw"), Some(("26811a4788".to_string(), 0)));
        assert_eq!(texture_key("texgpu_26811a4788_l5.raw"), Some(("26811a4788".to_string(), 5)));
        assert_eq!(texture_key("texgpu_26811a4788_l12.raw"), Some(("26811a4788".to_string(), 12)));
        assert_eq!(texture_key("pass_0_001_c0_50c1604788.raw"), None);
        assert_eq!(texture_key("texgpu_26811a4788.bmp"), None);
        assert_eq!(texture_key("texgpu_.raw"), None);
    }

    #[test]
    fn the_numbers_of_a_layer_count_what_a_draw_wrote_and_what_is_out_of_range() {
        let s = layer_stats(&[1.0, 0.997, 0.5, -12.0, f32::NAN, 1.5]);
        assert_eq!(s.below_one, 3);
        assert_eq!(s.outside, 3);
        assert_eq!(s.min, Some(-12.0));
        // A layer that no draw wrote.
        assert_eq!(layer_stats(&[1.0; 4]), LayerStats { below_one: 0, outside: 0, min: Some(1.0) });
        assert_eq!(layer_stats(&[]).min, None);
    }

    #[test]
    fn the_picture_marks_the_far_plane_and_a_depth_out_of_range() {
        assert_eq!(depth_colour(1.0, DEFAULT_FROM), [255, 255, 255]);
        assert_eq!(depth_colour(-0.1, DEFAULT_FROM), [255, 0, 0]);
        assert_eq!(depth_colour(1.5, DEFAULT_FROM), [255, 0, 0]);
        assert_eq!(depth_colour(f32::NAN, DEFAULT_FROM), [255, 0, 0]);
        // A depth below the start of the shades has the darkest shade; a depth near 1 has a light shade.
        assert_eq!(depth_colour(0.5, DEFAULT_FROM), [0, 0, 60]);
        let near_far = depth_colour(0.999, DEFAULT_FROM);
        assert!(near_far[0] > 180 && near_far != [255, 255, 255]);
    }
}
