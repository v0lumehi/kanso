//! `kanso-cap <folder> [--cmds] [--no-images] [--mem=<address>:<bytes>] [--spirv=<folder>] [--layers=<out.bmp>]
//! [--layers-from=<depth>]`: reads the files of one batch capture that the loader wrote
//! (`sdmc:/kanso/<title id>/cap<n>`): each `cmds*.ovkcap` and the pictures of the passes (`pass_*.raw`,
//! `texgpu_*.raw`).
//!
//! It prints what the capture holds (commands by kind, textures, notes) and writes each picture as a `.bmp`
//! next to its `.raw`. With `--cmds` it prints each command, with `--mem=` a range of guest memory as
//! floats, with `--spirv=` it writes the SPIR-V of each shader to a folder and prints the shaders of each program.
//! With `--layers=` it prints numbers for each layer of each depth texture with layers and writes all of them
//! to one picture (see [`crate::cap_layers`]); nothing else is read or written then.
//! This is a tool for the developer's machine.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use kanso_vk::cap_read::CapBatch;

pub fn run(args: &[String]) -> Result<(), String> {
    let mut dir: Option<PathBuf> = None;
    let (mut cmds, mut images) = (false, true);
    let mut mem: Vec<(u64, usize)> = Vec::new();
    let mut spirv_dir: Option<PathBuf> = None;
    let mut layers_out: Option<PathBuf> = None;
    let mut layers_from = crate::cap_layers::DEFAULT_FROM;
    for a in args {
        match a.as_str() {
            "--cmds" => cmds = true,
            "--no-images" => images = false,
            range if range.starts_with("--mem=") => mem.push(parse_mem_range(&range[6..])?),
            out if out.starts_with("--spirv=") => spirv_dir = Some(PathBuf::from(&out[8..])),
            from if from.starts_with("--layers-from=") => {
                layers_from = from[14..].parse().map_err(|_| format!("not a depth: {}", &from[14..]))?;
            }
            out if out.starts_with("--layers=") => layers_out = Some(PathBuf::from(&out[9..])),
            other if dir.is_none() => dir = Some(PathBuf::from(other)),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let dir = dir.ok_or(
        "usage: cargo run -p kanso-cap -- <folder> [--cmds] [--no-images] [--mem=<address>:<bytes>] \
         [--spirv=<folder>] [--layers=<out.bmp>] [--layers-from=<depth>]",
    )?;
    if let Some(out) = layers_out {
        return crate::cap_layers::run(&dir, &out, layers_from);
    }
    let mut names: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    names.sort();
    for path in &names {
        match path.extension().and_then(|e| e.to_str()) {
            Some("ovkcap") => print_batch(path, cmds, &mem, spirv_dir.as_deref())?,
            Some("raw") if images => match raw_to_bmp(path) {
                Ok(line) => println!("{line}"),
                Err(e) => println!("{}: not converted: {e}", name_of(path)),
            },
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The name of a command's kind: the text of its `Debug` form up to the first sign that is not part of a name.
fn kind_of(debug: &str) -> &str {
    let end = debug.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(debug.len());
    &debug[..end]
}

/// `<address>:<bytes>` of `--mem=`, both decimal (as the commands print them) or with `0x`.
fn parse_mem_range(text: &str) -> Result<(u64, usize), String> {
    let number = |t: &str| match t.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => t.parse::<u64>().ok(),
    };
    text.split_once(':')
        .and_then(|(addr, len)| Some((number(addr)?, number(len)? as usize)))
        .ok_or_else(|| format!("--mem={text}: not <address>:<bytes>"))
}

/// Prints guest memory of the capture (the data of a uniform buffer, for example) as 32-bit floats, 4 in
/// a line, with the offset of each line.
fn print_mem(batch: &CapBatch, addr: u64, len: usize) {
    let Some(bytes) = batch.guest_mem(addr, len) else {
        println!("  memory {addr}:{len}: not in the capture");
        return;
    };
    println!("  memory {addr}:{len}");
    for (i, line) in bytes.chunks(16).enumerate() {
        let mut text = format!("    {:4}:", i * 16);
        for w in line.chunks_exact(4) {
            let _ = write!(text, " {:>14.6}", f32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        }
        println!("{text}");
    }
}

/// Writes the SPIR-V of each shader of the capture to `dir` (`<shader key>.spv`) and prints which shaders
/// each program has, so that `spirv-dis` or `spirv-cross` can show what a draw runs.
fn write_spirv(batch: &CapBatch, dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let hex = |hash: &[u8; 8]| {
        hash.iter().fold(String::new(), |mut t, b| {
            let _ = write!(t, "{b:02x}");
            t
        })
    };
    for sp in &batch.spirv {
        let file = dir.join(format!("{}.spv", hex(&sp.hash)));
        fs::write(&file, sp.code).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    println!("  SPIR-V: {} shaders -> {}", batch.spirv.len(), dir.display());
    for p in &batch.programs {
        let mut line = format!("  program {}:", p.key);
        for i in 0..(p.stage_count as usize).min(p.hashes.len()) {
            let _ = write!(line, " stage {} {}", p.stage_types[i], hex(&p.hashes[i]));
        }
        println!("{line}");
    }
    Ok(())
}

fn print_batch(path: &Path, with_cmds: bool, mem: &[(u64, usize)], spirv_dir: Option<&Path>) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let batch = CapBatch::read(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Some(dir) = spirv_dir {
        write_spirv(&batch, dir)?;
    }
    for &(addr, len) in mem {
        print_mem(&batch, addr, len);
    }
    let h = &batch.header;
    println!(
        "== {}: title {:016x} frame {} batch {} command buffers {}",
        name_of(path),
        h.title_id,
        h.frame,
        h.batch_seq,
        batch.cmdbufs.len()
    );
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for (bi, cb) in batch.cmdbufs.iter().enumerate() {
        for (ci, cmd) in cb.cmds.iter().enumerate() {
            let text = format!("{cmd:?}");
            *kinds.entry(kind_of(&text).to_string()).or_default() += 1;
            if with_cmds {
                println!("  {bi}.{ci:04} {text}");
            }
        }
    }
    let mut line = String::from("  commands:");
    for (kind, n) in &kinds {
        let _ = write!(line, " {kind}={n}");
    }
    println!("{line}");
    println!(
        "  textures {} programs {} shaders {} texture slots {} sampler slots {} memory pieces {} ({} bytes)",
        batch.textures.len(),
        batch.programs.len(),
        batch.shaders.len(),
        batch.tex_slots.len(),
        batch.samp_slots.len(),
        batch.mem.len(),
        batch.mem.iter().map(|m| m.bytes.len()).sum::<usize>()
    );
    if with_cmds {
        // The state that the first command of the batch finds: the parts that no command of the batch
        // has to set again.
        let st = &batch.state;
        println!(
            "  state at the start: depth clamp {} rasterizer discard {} render enable {} primitive restart {} \
             polygon 0x{:x} depth 0x{:x} depth bias factor {} units {} clamp {} depth bounds {} {}..{} \
             depth range {} {}..{}",
            st.depth_clamp,
            st.rasterizer_discard,
            st.render_enable,
            st.prim_restart,
            st.poly,
            st.depth_state,
            st.depth_bias_factor,
            st.depth_bias_units,
            st.depth_bias_clamp,
            st.depth_bounds_enable,
            st.depth_bounds_min,
            st.depth_bounds_max,
            st.has_depth_range,
            st.depth_near,
            st.depth_far
        );
        for g in &batch.globals {
            println!("  global: {g:?}");
        }
        for t in &batch.textures {
            println!(
                "  texture {:x}: target {} {}x{}x{} levels {} format 0x{:x} vk {} samples {} flags 0x{:x} state 0x{:x} contents {} pool {:x} storage 0x{:x}:{}",
                t.key, t.target, t.width, t.height, t.depth, t.levels, t.format, t.vk_format, t.samples, t.flags,
                t.state, t.contents, t.pool_key, t.storage_addr, t.storage_len
            );
        }
        // What the handle of a bind command names.
        for slot in &batch.tex_slots {
            println!("  texture slot: {slot:?}");
        }
        for slot in &batch.samp_slots {
            println!("  sampler slot: {slot:?}");
        }
    }
    for note in &batch.notes {
        println!("  note: {note:?}");
    }
    Ok(())
}

/// One colour of a texel in a `.raw` file, as 8-bit red, green and blue.
fn texel_rgb(vk_format: u32, t: &[u8], depth_range: (f32, f32)) -> [u8; 3] {
    let f32_at = |i: usize| f32::from_le_bytes([t[i], t[i + 1], t[i + 2], t[i + 3]]);
    let half = |i: usize| half_to_f32(u16::from_le_bytes([t[i], t[i + 1]]));
    let unit = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let grey = |v: f32| {
        let (lo, hi) = depth_range;
        let g = unit(if hi > lo { (v - lo) / (hi - lo) } else { v });
        [g, g, g]
    };
    match vk_format {
        // B8G8R8A8 (UNORM, SRGB).
        44 | 50 => [t[2], t[1], t[0]],
        // R8, R8G8.
        9 | 15 => [t[0], t[0], t[0]],
        16 | 22 => [t[0], t[1], 0],
        // A2B10G10R10 pack32.
        64 => {
            let v = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
            [(v & 0x3FF) >> 2, ((v >> 10) & 0x3FF) >> 2, ((v >> 20) & 0x3FF) >> 2].map(|c| c as u8)
        }
        // R16F, R16G16F, R16G16B16A16F.
        76 => grey(half(0)),
        83 => [unit(half(0)), unit(half(2)), 0],
        97 => [unit(half(0)), unit(half(2)), unit(half(4))],
        // R32F, R32G32B32A32F.
        100 => grey(f32_at(0)),
        109 => [unit(f32_at(0)), unit(f32_at(4)), unit(f32_at(8))],
        // B10G11R11 float pack32.
        122 => {
            let v = u32::from_le_bytes([t[0], t[1], t[2], t[3]]);
            [
                unit(small_float(v & 0x7FF, 6)),
                unit(small_float((v >> 11) & 0x7FF, 6)),
                unit(small_float((v >> 22) & 0x3FF, 5)),
            ]
        }
        // Depth: D16, D32F, and D24 in the low 24 bits (the loader reads the depth aspect back).
        124 => grey(f32::from(u16::from_le_bytes([t[0], t[1]])) / 65535.0),
        126 | 130 => grey(f32_at(0)),
        125 | 129 => grey((u32::from_le_bytes([t[0], t[1], t[2], t[3]]) & 0xFF_FFFF) as f32 / 16_777_215.0),
        // R8G8B8A8 and what is laid out like it.
        _ if t.len() >= 3 => [t[0], t[1], t[2]],
        _ => [t[0], t[0], t[0]],
    }
}

/// The value of a texel of a format with one channel of depth (or one float channel), `None` for a colour.
pub(crate) fn depth_value(vk_format: u32, t: &[u8]) -> Option<f32> {
    Some(match vk_format {
        76 => half_to_f32(u16::from_le_bytes([t[0], t[1]])),
        100 | 126 | 130 => f32::from_le_bytes([t[0], t[1], t[2], t[3]]),
        124 => f32::from(u16::from_le_bytes([t[0], t[1]])) / 65535.0,
        125 | 129 => (u32::from_le_bytes([t[0], t[1], t[2], t[3]]) & 0xFF_FFFF) as f32 / 16_777_215.0,
        _ => return None,
    })
}

fn half_to_f32(h: u16) -> f32 {
    let (sign, exp, man) = (h >> 15, (h >> 10) & 0x1F, f32::from(h & 0x3FF));
    let v = match exp {
        0 => man / 1024.0 * 2f32.powi(-14),
        31 => f32::MAX,
        e => (1.0 + man / 1024.0) * 2f32.powi(i32::from(e) - 15),
    };
    if sign == 1 {
        -v
    } else {
        v
    }
}

/// An unsigned float of 11 or 10 bits: 5 bits of exponent above `man_bits` bits of mantissa.
fn small_float(v: u32, man_bits: u32) -> f32 {
    let (exp, man) = (v >> man_bits, (v & ((1 << man_bits) - 1)) as f32 / (1u32 << man_bits) as f32);
    match exp {
        0 => man * 2f32.powi(-14),
        31 => f32::MAX,
        e => (1.0 + man) * 2f32.powi(e as i32 - 15),
    }
}

/// The bytes of one row of a 24-bit `.bmp` that is `w` pixels wide: 3 bytes for each pixel (blue, green, red),
/// filled up to a multiple of 4.
pub(crate) fn bmp_row_bytes(w: usize) -> usize {
    (w * 3).div_ceil(4) * 4
}

/// The header of a 24-bit `.bmp` of `w` x `h` pixels. The rows follow it, the first row at the top, each
/// [`bmp_row_bytes`] long.
pub(crate) fn bmp_header(w: usize, h: usize) -> Vec<u8> {
    let size = 54 + bmp_row_bytes(w) * h;
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    // A negative height: the rows are in the order of the file, first row at the top.
    out.extend_from_slice(&(-(h as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    out
}

/// Converts a `.raw` file of the loader (16 bytes of header, then texels) to a 24-bit `.bmp` next to it.
fn raw_to_bmp(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let word = |i: usize| bytes.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (Some(w), Some(h), Some(vk_format), Some(packed)) = (word(0), word(4), word(8), word(12)) else {
        return Err("shorter than its header".into());
    };
    let (bpp, depth) = ((packed & 0xFFFF) as usize, (packed >> 16).max(1));
    let (w, h) = (w as usize, h as usize);
    let texels = bytes.get(16..).unwrap_or(&[]);
    if bpp == 0 || w == 0 || h == 0 || texels.len() < w * h * bpp {
        return Err(format!("{w}x{h} with {bpp} bytes per texel does not go into {} bytes", texels.len()));
    }
    // A depth picture is shown from its smallest to its largest value, without the cleared far plane. The
    // range is taken from the values themselves: the depths of a shadow map can all be in 0.99..1.
    let mut range = (f32::MAX, f32::MIN);
    for t in texels[..w * h * bpp].chunks_exact(bpp) {
        if let Some(v) = depth_value(vk_format, t) {
            if v > 0.0 && v < 1.0 {
                range = (range.0.min(v), range.1.max(v));
            }
        }
    }
    let row = bmp_row_bytes(w);
    let mut out = bmp_header(w, h);
    for y in 0..h {
        let line = &texels[y * w * bpp..(y + 1) * w * bpp];
        for t in line.chunks_exact(bpp) {
            let [r, g, b] = match depth_value(vk_format, t) {
                Some(v) if range.1 > range.0 => {
                    let g = (((v - range.0) / (range.1 - range.0)).clamp(0.0, 1.0) * 255.0) as u8;
                    [g, g, g]
                }
                _ => texel_rgb(vk_format, t, (0.0, 1.0)),
            };
            out.extend_from_slice(&[b, g, r]);
        }
        out.resize(out.len() + row - w * 3, 0);
    }
    let bmp = path.with_extension("bmp");
    fs::write(&bmp, out).map_err(|e| e.to_string())?;
    Ok(format!("{}: {w}x{h}x{depth} vk format {vk_format}, {bpp} bytes per texel -> {}", name_of(path), name_of(&bmp)))
}
