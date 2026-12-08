//! Pure-Rust shader module generator (`cargo run -p xtask -- gen-shaders`).
//!
//! Compiles GLSL shaders and packs WebSR FP16 weights into checked-in `#![no_std]`
//! Rust `const` modules under `crates/kanso-vk/src/shaders/`.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const UPSCALE_SHADERS: &[(&str, &str)] = &[
    ("k_ovk_upscale_vs_spv", "upscale_vs.vert"),
    ("k_ovk_fsr1_easu_spv", "fsr1_easu.frag"),
    ("k_ovk_fsr1_rcas_spv", "fsr1_rcas.frag"),
    ("k_ovk_pixel_sharp_spv", "pixel_sharp.frag"),
];

const CLIP_PROBE_SHADERS: &[(&str, &str)] = &[
    ("k_ovk_clip_probe_vs_spv", "clip_probe.vert"),
    ("k_ovk_clip_probe_gs_spv", "clip_probe.geom"),
];

const TENSOR_SHADERS: &[(&str, &str, &str)] = &[
    ("tensor_conv0_spv.rs", "k_ovk_tensor_conv0_spv", "websr_m_conv0.comp"),
    ("tensor_conv8x4_spv.rs", "k_ovk_tensor_conv8x4_spv", "websr_m_conv8x4.comp"),
    ("tensor_conv56x12_spv.rs", "k_ovk_tensor_conv56x12_spv", "websr_m_conv56x12.comp"),
    ("tensor_comp_spv.rs", "k_ovk_tensor_comp_fs_spv", "websr_m_composite.frag"),
];

pub fn run(root: &Path) -> Result<(), String> {
    let crate_dir = root.join("crates/kanso-vk");
    let shaders_dir = crate_dir.join("shaders");
    let out_dir = crate_dir.join("src/shaders");
    fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;

    gen_spv_module(&shaders_dir, &out_dir, UPSCALE_SHADERS, "upscale_spv.rs")?;
    gen_spv_module(&shaders_dir, &out_dir, CLIP_PROBE_SHADERS, "clip_probe_spv.rs")?;
    gen_tensor_modules(&shaders_dir, &out_dir)?;
    gen_mod_rs(&out_dir)?;
    Ok(())
}

/// Converts IEEE-754 `f32` to IEEE-754 binary16 (`u16`) with round-to-nearest-even.
pub fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let abs = bits & 0x7FFF_FFFF;
    if abs > 0x7F80_0000 {
        let payload = ((abs >> 13) & 0x03FF).max(1) as u16;
        return sign | 0x7C00 | payload;
    }
    if abs >= 0x4780_0000 {
        return sign | 0x7C00;
    }
    if abs < 0x3880_0000 {
        if abs < 0x3300_0000 {
            return sign;
        }
        let exp = (abs >> 23) as i32;
        let mant = (abs & 0x007F_FFFF) | 0x0080_0000;
        let shift = 126 - exp;
        let half_lsb = 1u32 << (shift - 1);
        let mask = (1u32 << shift) - 1;
        let rem = mant & mask;
        let mut rounded = mant >> shift;
        if rem > half_lsb || (rem == half_lsb && (rounded & 1) != 0) {
            rounded += 1;
        }
        return sign | (rounded as u16);
    }
    let exp = ((abs >> 23) - 112) << 10;
    let mant = abs & 0x007F_FFFF;
    let round_bit = 1u32 << 12;
    let rem = mant & 0x1FFF;
    let mut base = (exp | (mant >> 13)) as u16;
    if rem > round_bit || (rem == round_bit && (base & 1) != 0) {
        base = base.wrapping_add(1);
    }
    sign | base
}

fn find_tool(preferred: &str, fallback: &str) -> String {
    if Path::new(preferred).is_file() {
        preferred.to_string()
    } else {
        fallback.to_string()
    }
}

fn compile_spv(src: &Path, target_env: &str, optimize: bool, tag: &str) -> Result<Vec<u32>, String> {
    let tmp_dir = std::env::temp_dir().join(format!("kanso_spv_{}_{}", std::process::id(), tag));
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("mkdir {}: {e}", tmp_dir.display()))?;
    let raw_spv = tmp_dir.join("raw.spv");
    let opt_spv = tmp_dir.join("opt.spv");

    let glslang = find_tool("/opt/homebrew/bin/glslangValidator", "glslangValidator");
    let status = Command::new(&glslang)
        .args(["-V", "--target-env", target_env, "-o"])
        .arg(&raw_spv)
        .arg(src)
        .status()
        .map_err(|e| format!("failed to execute {glslang}: {e}"))?;
    if !status.success() {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("{glslang} failed on {} ({status})", src.display()));
    }

    let final_path: PathBuf = if optimize {
        let spv_opt = find_tool("/opt/homebrew/bin/spirv-opt", "spirv-opt");
        let opt_status = Command::new(&spv_opt)
            .arg("-O")
            .arg(&raw_spv)
            .arg("-o")
            .arg(&opt_spv)
            .status()
            .map_err(|e| format!("failed to execute {spv_opt}: {e}"))?;
        if !opt_status.success() {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(format!("{spv_opt} failed on {} ({opt_status})", src.display()));
        }
        opt_spv
    } else {
        raw_spv
    };

    let bytes = fs::read(&final_path).map_err(|e| format!("read {}: {e}", final_path.display()))?;
    let _ = fs::remove_dir_all(&tmp_dir);
    if bytes.len() % 4 != 0 {
        return Err(format!("SPIR-V output for {} is not 4-byte aligned", src.display()));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect())
}

/// Compiles `shaders` (constant name, GLSL file) into the module `file_name`.
fn gen_spv_module(
    shaders_dir: &Path,
    out_dir: &Path,
    shaders: &[(&str, &str)],
    file_name: &str,
) -> Result<(), String> {
    let mut out = String::from(
        "// Auto-generated by `cargo run -p xtask -- gen-shaders`. Do not edit by hand.\n\
         #![allow(non_upper_case_globals)]\n\n",
    );
    for (idx, (sym, file)) in shaders.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let words = compile_spv(&shaders_dir.join(file), "vulkan1.2", true, sym)?;
        fmt_u32_slice(&mut out, sym, &words, 12);
    }
    let dst = out_dir.join(file_name);
    fs::write(&dst, out).map_err(|e| format!("write {}: {e}", dst.display()))?;
    println!("Generated {}", dst.display());
    Ok(())
}

fn gen_tensor_modules(shaders_dir: &Path, out_dir: &Path) -> Result<(), String> {
    let w3d = pack_cnn_2x_m(&shaders_dir.join("weights/cnn-2x-m-3d.json"))?;
    let wan = pack_cnn_2x_m(&shaders_dir.join("weights/cnn-2x-m-an.json"))?;

    let weights_hdr = "\
        // Auto-generated by `cargo run -p xtask -- gen-shaders`. Do not edit by hand.\n\
        // Includes MIT-licensed WebSR cnn-2x-m-3d / cnn-2x-m-an weights (sb2702/websr).\n\
        #![allow(non_upper_case_globals)]\n\n\
        pub const WEBSR_M_W0_OFF: usize = 0;\n\
        pub const WEBSR_M_B0_OFF: usize = 144;\n\
        pub const WEBSR_M_MID_BASE_OFF: usize = 148;\n\
        pub const WEBSR_M_MID_STRIDE: usize = 584;\n\
        pub const WEBSR_M_MID_BIAS_OFF: usize = 576;\n\
        pub const WEBSR_M_WLAST_OFF: usize = 3652;\n\
        pub const WEBSR_M_BLAST_OFF: usize = 4676;\n\
        pub const WEBSR_M_MODEL_STRIDE: usize = 4696;\n\
        pub const WEBSR_M_MODEL_BYTES: usize = WEBSR_M_MODEL_STRIDE * 2;\n\n\
        pub use super::tensor_weights_3d::k_websr_m_3d_fp16;\n\
        pub use super::tensor_weights_an::k_websr_m_an_fp16;\n";
    write_gen_file(&out_dir.join("tensor_weights.rs"), weights_hdr)?;

    let mut s3d = String::from(
        "// Auto-generated by `cargo run -p xtask -- gen-shaders`. Do not edit by hand.\n\
         // Includes MIT-licensed WebSR cnn-2x-m-3d weights (sb2702/websr).\n\
         #![allow(non_upper_case_globals)]\n\n",
    );
    fmt_u16_array(&mut s3d, "k_websr_m_3d_fp16", &w3d);
    write_gen_file(&out_dir.join("tensor_weights_3d.rs"), &s3d)?;

    let mut san = String::from(
        "// Auto-generated by `cargo run -p xtask -- gen-shaders`. Do not edit by hand.\n\
         // Includes MIT-licensed WebSR cnn-2x-m-an weights (sb2702/websr).\n\
         #![allow(non_upper_case_globals)]\n\n",
    );
    fmt_u16_array(&mut san, "k_websr_m_an_fp16", &wan);
    write_gen_file(&out_dir.join("tensor_weights_an.rs"), &san)?;

    for (out_name, sym, file) in TENSOR_SHADERS {
        let words = compile_spv(&shaders_dir.join(file), "vulkan1.3", false, sym)?;
        let mut out = String::from(
            "// Auto-generated by `cargo run -p xtask -- gen-shaders`. Do not edit by hand.\n\
             #![allow(non_upper_case_globals)]\n\n",
        );
        fmt_u32_slice(&mut out, sym, &words, 8);
        write_gen_file(&out_dir.join(out_name), &out)?;
    }

    println!("Generated tensor modules ({} B/model)", w3d.len() * 2);
    Ok(())
}

fn gen_mod_rs(out_dir: &Path) -> Result<(), String> {
    let mod_rs = "\
        // Auto-generated by `cargo run -p xtask -- gen-shaders`. Do not edit by hand.\n\
        pub mod clip_probe_spv;\n\
        pub mod tensor_comp_spv;\n\
        pub mod tensor_conv0_spv;\n\
        pub mod tensor_conv56x12_spv;\n\
        pub mod tensor_conv8x4_spv;\n\
        pub mod tensor_weights;\n\
        pub mod tensor_weights_3d;\n\
        pub mod tensor_weights_an;\n\
        pub mod upscale_spv;\n\n\
        pub use clip_probe_spv::{k_ovk_clip_probe_gs_spv, k_ovk_clip_probe_vs_spv};\n\
        pub use tensor_comp_spv::k_ovk_tensor_comp_fs_spv;\n\
        pub use tensor_conv0_spv::k_ovk_tensor_conv0_spv;\n\
        pub use tensor_conv56x12_spv::k_ovk_tensor_conv56x12_spv;\n\
        pub use tensor_conv8x4_spv::k_ovk_tensor_conv8x4_spv;\n\
        pub use tensor_weights::{\n\
        \x20   k_websr_m_3d_fp16, k_websr_m_an_fp16, WEBSR_M_B0_OFF, WEBSR_M_BLAST_OFF,\n\
        \x20   WEBSR_M_MID_BASE_OFF, WEBSR_M_MID_BIAS_OFF, WEBSR_M_MID_STRIDE, WEBSR_M_MODEL_BYTES,\n\
        \x20   WEBSR_M_MODEL_STRIDE, WEBSR_M_W0_OFF, WEBSR_M_WLAST_OFF,\n\
        };\n\
        pub use upscale_spv::{\n\
        \x20   k_ovk_fsr1_easu_spv, k_ovk_fsr1_rcas_spv, k_ovk_pixel_sharp_spv, k_ovk_upscale_vs_spv,\n\
        };\n";
    write_gen_file(&out_dir.join("mod.rs"), mod_rs)
}

fn write_gen_file(dst: &Path, content: &str) -> Result<(), String> {
    fs::write(dst, content).map_err(|e| format!("write {}: {e}", dst.display()))?;
    println!("Generated {}", dst.display());
    Ok(())
}

fn fmt_u32_slice(out: &mut String, sym: &str, words: &[u32], per_line: usize) {
    let _ = writeln!(out, "pub const {sym}: &[u32] = &[");
    for chunk in words.chunks(per_line) {
        out.push_str("    ");
        for (i, w) in chunk.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "0x{w:08x}");
        }
        out.push_str(",\n");
    }
    out.push_str("];\n");
}

fn fmt_u16_array(out: &mut String, sym: &str, vals: &[u16]) {
    let _ = writeln!(out, "pub const {sym}: [u16; {}] = [", vals.len());
    for chunk in vals.chunks(12) {
        out.push_str("    ");
        for (i, v) in chunk.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "0x{v:04x}");
        }
        out.push_str(",\n");
    }
    out.push_str("];\n");
}

fn extract_layer_arrays(json: &str, layer: &str) -> Result<(Vec<f32>, Vec<f32>), String> {
    let marker = format!("\"{layer}\":");
    let start = json.find(&marker).ok_or_else(|| format!("missing layer `{layer}`"))?;
    let sub = &json[start + marker.len()..];
    let weights = parse_json_f32_array(sub, "\"weights\"")?;
    let bias = parse_json_f32_array(sub, "\"bias\"")?;
    Ok((weights, bias))
}

fn parse_json_f32_array(haystack: &str, key: &str) -> Result<Vec<f32>, String> {
    let pos = haystack.find(key).ok_or_else(|| format!("missing key {key}"))?;
    let after = &haystack[pos + key.len()..];
    let lb = after.find('[').ok_or_else(|| format!("missing `[` for {key}"))?;
    let rb = after[lb + 1..].find(']').ok_or_else(|| format!("missing `]` for {key}"))?;
    let body = &after[lb + 1..lb + 1 + rb];
    let mut vals = Vec::new();
    for tok in body.split(',') {
        let s = tok.trim();
        if !s.is_empty() {
            let v: f32 = s.parse().map_err(|e| format!("bad float `{s}`: {e}"))?;
            vals.push(v);
        }
    }
    Ok(vals)
}

pub fn pack_cnn_2x_m(json_path: &Path) -> Result<Vec<u16>, String> {
    let json = fs::read_to_string(json_path).map_err(|e| format!("{}: {e}", json_path.display()))?;
    let mut out = Vec::with_capacity(4696);

    let (w0, b0) = extract_layer_arrays(&json, "conv2d_tf")?;
    if w0.len() != 144 || b0.len() != 4 {
        return Err("conv2d_tf weight/bias length mismatch".into());
    }
    for &w in &w0 {
        out.push(f32_to_f16(w));
    }
    for &b in &b0 {
        out.push(f32_to_f16(b));
    }

    for l_idx in 1..=6 {
        let (wi, bi) = extract_layer_arrays(&json, &format!("conv2d_{l_idx}_tf"))?;
        if wi.len() != 288 || bi.len() != 4 {
            return Err(format!("conv2d_{l_idx}_tf weight/bias length mismatch"));
        }
        for t in 0..9 {
            for k in 0..8 {
                let mat_idx = if k < 4 { t } else { t + 9 };
                let col = k & 3;
                for n in 0..8 {
                    let w = if n < 4 { wi[mat_idx * 16 + col * 4 + n] } else { 0.0 };
                    out.push(f32_to_f16(w));
                }
            }
        }
        for &b in &bi {
            out.push(f32_to_f16(b));
        }
        out.extend([0u16; 4]);
    }

    let last = [
        extract_layer_arrays(&json, "conv2d_7_tf")?,
        extract_layer_arrays(&json, "conv2d_7_tf1")?,
        extract_layer_arrays(&json, "conv2d_7_tf2")?,
    ];
    for (wi, bi) in &last {
        if wi.len() != 224 || bi.len() != 4 {
            return Err("conv2d_7_tf* weight/bias length mismatch".into());
        }
    }
    for pair in 0..4 {
        for k in 0..16 {
            let src_l = pair * 2 + (k / 8);
            let c_in = k % 8;
            for n in 0..16 {
                let w = if src_l < 7 && n < 12 {
                    let mat_idx = src_l * 2 + usize::from(c_in >= 4);
                    last[n / 4].0[mat_idx * 16 + (c_in & 3) * 4 + (n & 3)]
                } else {
                    0.0
                };
                out.push(f32_to_f16(w));
            }
        }
    }
    for (_, bi) in &last {
        for &b in bi {
            out.push(f32_to_f16(b));
        }
    }
    out.extend([0u16; 4]);
    while out.len() % 8 != 0 {
        out.push(0);
    }
    if out.len() != 4696 {
        return Err(format!("expected 4696 fp16 values, got {}", out.len()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ieee_f32_to_f16_matches_known_values() {
        assert_eq!(f32_to_f16(0.0), 0x0000);
        assert_eq!(f32_to_f16(-0.0), 0x8000);
        assert_eq!(f32_to_f16(1.0), 0x3C00);
        assert_eq!(f32_to_f16(-2.0), 0xC000);
        assert_eq!(f32_to_f16(65504.0), 0x7BFF);
        assert_eq!(f32_to_f16(100000.0), 0x7C00);
        assert_eq!(f32_to_f16(-100000.0), 0xFC00);
        assert_eq!(f32_to_f16(5.960_464_5e-8), 0x0001);
        assert_eq!(f32_to_f16(1e-10), 0x0000);
    }

    #[test]
    fn parses_weights_json_arrays() {
        let sample = r#"{"layers": {"conv2d_tf": {"weights": [-0.5, 1.0, 2.5e-2], "bias": [0.25]}}}"#;
        let (w, b) = extract_layer_arrays(sample, "conv2d_tf").expect("parse layer");
        assert_eq!(w, vec![-0.5, 1.0, 0.025]);
        assert_eq!(b, vec![0.25]);
    }
}
