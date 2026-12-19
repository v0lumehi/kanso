//! SPIR-V inspection, fragment/geometry descriptor-set patching, texel-buffer detection, and binding metadata decoding.

use alloc::vec::Vec;

use crate::cmd_ir::{OVK_MAX_SEP_SAMP, OVK_MAX_SEP_TEX, OVK_MAX_TEX_BINDS, OVK_MAX_UBOS};

pub const SPV_MAGIC: u32 = 0x0723_0203;
pub const MAX_SHADER_BINDINGS: usize = 64;

pub const VK_DESCRIPTOR_TYPE_SAMPLER: u32 = 0;
pub const VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER: u32 = 1;
pub const VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE: u32 = 2;
pub const VK_DESCRIPTOR_TYPE_STORAGE_IMAGE: u32 = 3;
pub const VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER: u32 = 4;
pub const VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER: u32 = 5;
pub const VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER: u32 = 6;
pub const VK_DESCRIPTOR_TYPE_STORAGE_BUFFER: u32 = 7;
pub const VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC: u32 = 8;

pub const VK_SHADER_STAGE_VERTEX_BIT: u32 = 0x01;
pub const VK_SHADER_STAGE_GEOMETRY_BIT: u32 = 0x08;
pub const VK_SHADER_STAGE_FRAGMENT_BIT: u32 = 0x10;
pub const VK_SHADER_STAGE_COMPUTE_BIT: u32 = 0x20;

/// Maps the stage byte of a shader pack (`0=VS, 1=FS, 2=CS, 3=GS`) to `VkShaderStageFlags`.
pub const fn vk_shader_stage_bit(stage: u8) -> u32 {
    match stage {
        0 => VK_SHADER_STAGE_VERTEX_BIT,
        2 => VK_SHADER_STAGE_COMPUTE_BIT,
        3 => VK_SHADER_STAGE_GEOMETRY_BIT,
        _ => VK_SHADER_STAGE_FRAGMENT_BIT,
    }
}

pub const SPV_OP_ENTRY_POINT: u16 = 15;
pub const SPV_OP_TYPE_BOOL: u16 = 20;
pub const SPV_OP_TYPE_INT: u16 = 21;
pub const SPV_OP_TYPE_FLOAT: u16 = 22;
pub const SPV_OP_TYPE_VECTOR: u16 = 23;
pub const SPV_OP_TYPE_IMAGE: u16 = 25;
pub const SPV_OP_TYPE_SAMPLED_IMAGE: u16 = 27;
pub const SPV_OP_TYPE_ARRAY: u16 = 28;
pub const SPV_OP_TYPE_STRUCT: u16 = 30;
pub const SPV_OP_TYPE_POINTER: u16 = 32;
pub const SPV_OP_CONSTANT: u16 = 43;
pub const SPV_OP_CONSTANT_NULL: u16 = 46;
pub const SPV_OP_FUNCTION: u16 = 54;
pub const SPV_OP_FUNCTION_CALL: u16 = 57;
pub const SPV_OP_VARIABLE: u16 = 59;
pub const SPV_OP_LOAD: u16 = 61;
pub const SPV_OP_STORE: u16 = 62;
pub const SPV_OP_COPY_MEMORY: u16 = 63;
pub const SPV_OP_COPY_MEMORY_SIZED: u16 = 64;
pub const SPV_OP_ACCESS_CHAIN: u16 = 65;
pub const SPV_OP_IN_BOUNDS_ACCESS_CHAIN: u16 = 66;
pub const SPV_OP_PTR_ACCESS_CHAIN: u16 = 67;
pub const SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN: u16 = 70;
pub const SPV_OP_DECORATE: u16 = 71;
pub const SPV_OP_MEMBER_DECORATE: u16 = 72;
pub const SPV_OP_COPY_OBJECT: u16 = 83;
pub const SPV_OP_CONVERT_PTR_TO_U: u16 = 117;
pub const SPV_OP_PTR_CAST_TO_GENERIC: u16 = 121;
pub const SPV_OP_GENERIC_CAST_TO_PTR: u16 = 122;
pub const SPV_OP_GENERIC_CAST_TO_PTR_EXPLICIT: u16 = 123;
pub const SPV_OP_BITCAST: u16 = 124;
pub const SPV_OP_SELECT: u16 = 169;
pub const SPV_OP_U_LESS_THAN: u16 = 176;
pub const SPV_OP_PHI: u16 = 245;
pub const SPV_OP_RETURN_VALUE: u16 = 254;
pub const SPV_OP_ARRAY_LENGTH: u16 = 257;
pub const SPV_OP_EXT_INST: u16 = 12;
pub const SPV_DECORATION_BLOCK: u32 = 2;
pub const SPV_DECORATION_ARRAY_STRIDE: u32 = 6;
pub const SPV_DECORATION_BINDING: u32 = 33;
pub const SPV_DECORATION_DESCRIPTOR_SET: u32 = 34;
pub const SPV_DECORATION_OFFSET: u32 = 35;
pub const SPV_DIM_CUBE: u32 = 3;
pub const SPV_DIM_BUFFER: u32 = 5;
pub const EXPECTED_VIEW_ANY: u8 = 0;
pub const EXPECTED_VIEW_CUBE: u8 = 1;
pub const EXPECTED_VIEW_CUBE_ARRAY: u8 = 2;
pub const SPV_SC_UNIFORM_CONSTANT: u32 = 0;
pub const SPV_SC_UNIFORM: u32 = 2;

pub const SPV_EXEC_VERTEX: u32 = 0;
pub const SPV_EXEC_GEOMETRY: u32 = 3;
pub const SPV_EXEC_FRAGMENT: u32 = 4;
pub const SPV_EXEC_GL_COMPUTE: u32 = 5;

/// Where a UBO-bindless texture binding gets its sampler when sampling.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UboSamplerSource {
    /// Combined texture+sampler handle in the same 32-bit handle word (`ty == 0`).
    Combined,
    /// Separate sampler handle in a guest UBO slot (`ty == 1`, constant buffer `3..=16`).
    Ubo { slot: u8, byte_off: u32 },
    /// Separate sampler bound to driver table slot `sl` (`ty == 1`, constant buffer `2`).
    C2SepSlot(u8),
    /// Constant sampler ID embedded in `o1` (`ty == 3`).
    ConstId(u16),
}

/// Guest UBO slot and byte offset holding a bindless NVN texture handle (`*_cb<slot>_<handle:X>`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UboTexRef {
    pub ubo_slot: u8,
    pub byte_off: u32,
    pub sampler: UboSamplerSource,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ShaderBindingRecord {
    pub set: u32,
    pub binding: u32,
    pub kind: u8,
    pub writable: u8,
    pub nvn_slot: i32,
    /// The slot of the separate sampler (`nvnCommandBufferBindSeparateSampler`) the binding samples
    /// with, or -1: the record does not name one.
    pub sampler_slot: i32,
    pub size_bytes: u32,
    /// View dimension required by the shader when sampling must not use a `2D`/`2D_ARRAY` view (`EXPECTED_VIEW_*`).
    pub expected_view: u8,
    /// Guest UBO reference resolved from `OpName` when `nvn_slot == -1` (bindless texture in UBO).
    pub ubo_tex: Option<UboTexRef>,
}

/// The slot number of the first separate texture in a binding record. The packer gives a texture that the
/// game binds with `nvnCommandBufferBindSeparateTexture` at index `i` the slot `SEP_TEX_SLOT0 + i`; a slot
/// below it is an index of the textures bound with `nvnCommandBufferBindTexture`.
pub const SEP_TEX_SLOT0: usize = 128;

/// The table a shader binding reads its texture from, with the index in that table.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TexSlot {
    /// The record names no texture slot, or one outside both tables.
    None,
    /// A texture bound together with its sampler.
    Combined(usize),
    /// A texture bound without a sampler.
    Separate(usize),
}

impl ShaderBindingRecord {
    /// Parses a 24-byte `spvpack` binding record and applies the fragment `set 0 -> 1` rule.
    pub fn parse_24b(bytes: &[u8], stage: u8) -> Option<Self> {
        if bytes.len() < 24 {
            return None;
        }
        let mut set = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let binding = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let kind = bytes[8];
        let writable = bytes[9];
        // The sampler slot is stored plus one, so that 0 (all packs before the field) is "none".
        let sampler_slot = i32::from(u16::from_le_bytes([bytes[10], bytes[11]])) - 1;
        let nvn_slot = i32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let size_bytes = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if stage == 1 && set == 0 {
            set = 1;
        }
        Some(Self {
            set,
            binding,
            kind,
            writable,
            nvn_slot,
            sampler_slot,
            size_bytes,
            expected_view: EXPECTED_VIEW_ANY,
            ubo_tex: None,
        })
    }

    /// True if the binding reads its texture/image/sampler either from a fixed NVN slot or a UBO handle.
    pub const fn has_tex_source(&self) -> bool {
        self.nvn_slot >= 0 || self.ubo_tex.is_some()
    }

    /// Where the binding reads its texture.
    pub const fn tex_slot(&self) -> TexSlot {
        if self.nvn_slot < 0 {
            return TexSlot::None;
        }
        let slot = self.nvn_slot as usize;
        if slot < SEP_TEX_SLOT0 {
            if slot < OVK_MAX_TEX_BINDS {
                TexSlot::Combined(slot)
            } else {
                TexSlot::None
            }
        } else if slot - SEP_TEX_SLOT0 < OVK_MAX_SEP_TEX {
            TexSlot::Separate(slot - SEP_TEX_SLOT0)
        } else {
            TexSlot::None
        }
    }

    /// The index of the separate sampler the binding samples with, when the record names one.
    pub const fn sep_sampler_index(&self) -> Option<usize> {
        if self.sampler_slot >= 0 && (self.sampler_slot as usize) < OVK_MAX_SEP_SAMP {
            Some(self.sampler_slot as usize)
        } else {
            None
        }
    }
}

/// Older nxkit packs used first-use order instead of the driver's storage-buffer slots.
/// These Smash vertex variants reconstruct normals: binding 4 reads nine index pairs
/// per vertex (slot 1), then binding 5 reads positions at a 28-byte stride (slot 0).
/// The original driver offsets are absent from the old reflection, so only repair
/// known keys with the exact old pair. Newer packs already have the right slots.
pub fn fix_legacy_adjacency_slots(key: [u8; 8], bindings: &mut [ShaderBindingRecord]) {
    if !matches!(
        u64::from_be_bytes(key),
        0x2be4_5b98_3c84_e801
            | 0x4d52_10a2_0b21_2226
            | 0x32b6_4f7c_f42e_46c9
            | 0x38f5_7392_f72e_39ea
            | 0x7a70_5d95_b7b2_63b0
            | 0xaad8_a28f_3c46_0601
            | 0x8e31_5e43_38e3_ebcf
            | 0x90e4_3622_3deb_318d
    ) {
        return;
    }
    let mut buffers = bindings.iter_mut().filter(|b| b.kind == 1);
    let (Some(pairs), Some(positions), None) = (buffers.next(), buffers.next(), buffers.next()) else { return };
    let signature = |b: &ShaderBindingRecord| (b.set, b.binding, b.writable, b.nvn_slot, b.size_bytes);
    if signature(pairs) == (0, 4, 0, 0, 0) && signature(positions) == (0, 5, 0, 1, 0) {
        core::mem::swap(&mut pairs.nvn_slot, &mut positions.nvn_slot);
    }
}

/// Legacy nxkit packs have no sampler field, but their OpName still encodes the two
/// C2 word offsets. Both offsets must point at 8-byte entries in the respective tables.
fn legacy_texture_name(words: &[u32]) -> Option<(usize, usize)> {
    let mut bytes = [0u8; 24];
    if words.len() > bytes.len() / 4 {
        return None;
    }
    for (dst, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *dst = word.to_le_bytes();
    }
    let end = bytes[..words.len() * 4].iter().position(|&b| b == 0)?;
    let name = core::str::from_utf8(&bytes[..end]).ok()?;
    let (stage, rest) = name.split_once("_t_cb")?;
    let (buffers, hex) = rest.split_once('_')?;
    // 196610 = 2 | ((2 + 1) << 16): both words come from constant buffer 2.
    if !matches!(stage, "vp" | "fp" | "gp" | "cp") || !matches!(buffers, "196610" | "2") || hex.len() != 8 {
        return None;
    }
    let handle = u32::from_str_radix(hex, 16).ok()?;
    if handle >> 28 != 1 {
        return None;
    }
    let texture = ((handle & 0x3fff) * 4).checked_sub(0x168)?;
    let sampler = (((handle >> 14) & 0x3fff) * 4).checked_sub(0x568)?;
    if (texture | sampler) & 7 != 0 {
        return None;
    }
    let slots = ((texture / 8) as usize, (sampler / 8) as usize);
    (slots.0 < OVK_MAX_SEP_TEX && slots.1 < OVK_MAX_SEP_SAMP).then_some(slots)
}

/// Decodes scalar UBO-bindless `OpName` tags generated by nxkit (`{vp|fp|gp|cp}_{t|i|s}_cb<slot>_<hex>[_<fmt>]`).
pub fn parse_ubo_texture_name(words: &[u32]) -> Option<UboTexRef> {
    let mut bytes = [0u8; 64];
    if words.len() > bytes.len() / 4 {
        return None;
    }
    for (dst, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *dst = word.to_le_bytes();
    }
    let end = bytes[..words.len() * 4].iter().position(|&b| b == 0)?;
    let name = core::str::from_utf8(&bytes[..end]).ok()?;
    let (head, tail) = name.split_once("_cb")?;
    let (stage, prefix) = head.split_once('_')?;
    if !matches!(stage, "vp" | "fp" | "gp" | "cp") || !matches!(prefix, "t" | "i" | "s") {
        return None;
    }
    let (slot_str, rest) = tail.split_once('_')?;
    let cbuf_slot: i32 = slot_str.parse().ok()?;
    if cbuf_slot < 0 {
        return None;
    }
    let hex = if prefix == "i" { rest.split_once('_')?.0 } else { rest };
    if hex.is_empty() || hex.len() > 8 {
        return None;
    }
    let handle = u32::from_str_radix(hex, 16).ok()?;
    let tb = cbuf_slot & 0xffff;
    let sb = if (cbuf_slot >> 16) != 0 { (cbuf_slot >> 16) - 1 } else { tb };
    if !(3..=16).contains(&tb) || ((tb - 3) as usize) >= OVK_MAX_UBOS {
        return None;
    }
    let o0 = handle & 0x3fff;
    let o1 = (handle >> 14) & 0x3fff;
    let ty = handle >> 28;
    let sampler = match ty {
        0 => UboSamplerSource::Combined,
        3 => UboSamplerSource::ConstId(o1 as u16),
        1 if (3..=16).contains(&sb) && ((sb - 3) as usize) < OVK_MAX_UBOS => {
            UboSamplerSource::Ubo { slot: (sb - 3) as u8, byte_off: o1 * 4 }
        }
        1 if sb == 2 => {
            let off = (o1 * 4).checked_sub(0x568)?;
            if off % 8 != 0 || (off / 8) as usize >= OVK_MAX_SEP_SAMP {
                return None;
            }
            UboSamplerSource::C2SepSlot((off / 8) as u8)
        }
        _ => return None,
    };
    Some(UboTexRef { ubo_slot: (tb - 3) as u8, byte_off: o0 * 4, sampler })
}

/// Maps an OVK `spvpack` binding kind into a `VkDescriptorType` value (`ovk_vk_shader.c`).
pub const fn desc_type_for_kind(kind: u8) -> u32 {
    match kind {
        0 => VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
        1 => VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        2 => VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
        3 => VK_DESCRIPTOR_TYPE_SAMPLER,
        4 => VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
        5 => VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
        _ => VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
    }
}

/// Rewrites `OpDecorate %id DescriptorSet 0` -> `target_set`.
/// Returns the number of rewritten decorations.
pub fn patch_spv_descriptor_set(words: &mut [u32], target_set: u32) -> usize {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return 0;
    }
    let mut patched = 0usize;
    let mut i = 5usize;
    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            break;
        }
        if op == SPV_OP_DECORATE && wc == 4 && words[i + 2] == SPV_DECORATION_DESCRIPTOR_SET && words[i + 3] == 0 {
            words[i + 3] = target_set;
            patched += 1;
        }
        i += wc;
    }
    patched
}

/// Rewrites `OpDecorate %id DescriptorSet 0` -> `1` so VS uses set 0 and FS uses set 1.
/// Returns the number of rewritten decorations.
pub fn patch_fragment_spv_descriptor_set(words: &mut [u32]) -> usize {
    patch_spv_descriptor_set(words, 1)
}

/// Scans a SPIR-V module for `UniformConstant` variables backed by `OpTypeImage ... Dim=Buffer`: the image
/// itself (`textureBuffer`, `imageBuffer`), an `OpTypeSampledImage` of it (`samplerBuffer`), or an array of
/// either. Returns `(descriptor_set, binding, is_storage)` tuples (`Sampled == 2` -> storage texel buffer).
pub fn find_texel_buffer_bindings(words: &[u32]) -> Vec<(u32, u32, bool)> {
    resolve_texture_bindings(words, &mut [])
}

/// Find texel buffers and recover missing separate sampler slots in the same pass.
/// The pack's explicit sampler always wins. Match by variable, set, binding and texture
/// slot, since OpName and the reflection table can be in different orders.
pub fn resolve_texture_bindings(words: &[u32], bindings: &mut [ShaderBindingRecord]) -> Vec<(u32, u32, bool)> {
    let mut out = Vec::new();
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return out;
    }
    let mut dec_sets: Vec<(u32, u32)> = Vec::new();
    let mut dec_bindings: Vec<(u32, u32)> = Vec::new();
    let mut buf_images: Vec<(u32, bool)> = Vec::new();
    let mut cube_images: Vec<(u32, u8)> = Vec::new();
    let mut sampled_images: Vec<(u32, u32)> = Vec::new();
    let mut arrays: Vec<(u32, u32)> = Vec::new();
    let mut ptrs: Vec<(u32, u32)> = Vec::new();
    let mut vars: Vec<(u32, u32)> = Vec::new();
    let legacy =
        bindings.iter().any(|b| b.kind == 4 && b.sampler_slot == -1 && matches!(b.tex_slot(), TexSlot::Separate(_)));
    let want_ubo_tex = bindings.iter().any(|b| b.nvn_slot < 0 && matches!(b.kind, 2 | 3 | 4 | 5));
    let mut names = Vec::new();
    let mut ubo_names = Vec::new();

    let mut i = 5usize;
    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            break;
        }
        match op {
            5 if (legacy || want_ubo_tex) && wc >= 3 => {
                // OpName
                if legacy {
                    if let Some((texture, sampler)) = legacy_texture_name(&words[i + 2..i + wc]) {
                        names.push((words[i + 1], texture, sampler));
                    }
                }
                if want_ubo_tex {
                    if let Some(ubo_tex) = parse_ubo_texture_name(&words[i + 2..i + wc]) {
                        ubo_names.push((words[i + 1], ubo_tex));
                    }
                }
            }
            54 => break, // OpFunction: global variables and annotations are complete.
            SPV_OP_DECORATE if wc == 4 => {
                let id = words[i + 1];
                let dec = words[i + 2];
                let val = words[i + 3];
                if dec == SPV_DECORATION_DESCRIPTOR_SET {
                    dec_sets.push((id, val));
                } else if dec == SPV_DECORATION_BINDING {
                    dec_bindings.push((id, val));
                }
            }
            SPV_OP_TYPE_IMAGE if wc >= 9 => {
                let res_id = words[i + 1];
                let dim = words[i + 3];
                let arrayed = words[i + 5];
                let sampled = words[i + 7];
                if dim == SPV_DIM_BUFFER {
                    buf_images.push((res_id, sampled == 2));
                } else if dim == SPV_DIM_CUBE {
                    let exp = if arrayed != 0 { EXPECTED_VIEW_CUBE_ARRAY } else { EXPECTED_VIEW_CUBE };
                    cube_images.push((res_id, exp));
                }
            }
            SPV_OP_TYPE_SAMPLED_IMAGE if wc >= 3 => {
                sampled_images.push((words[i + 1], words[i + 2]));
            }
            SPV_OP_TYPE_ARRAY if wc >= 4 => {
                arrays.push((words[i + 1], words[i + 2]));
            }
            SPV_OP_TYPE_POINTER if wc >= 4 => {
                let res_id = words[i + 1];
                let sc = words[i + 2];
                let pointee = words[i + 3];
                if sc == SPV_SC_UNIFORM_CONSTANT {
                    ptrs.push((res_id, pointee));
                }
            }
            SPV_OP_VARIABLE if wc >= 4 => {
                let ty_id = words[i + 1];
                let var_id = words[i + 2];
                let sc = words[i + 3];
                if sc == SPV_SC_UNIFORM_CONSTANT {
                    vars.push((var_id, ty_id));
                }
            }
            _ => {}
        }
        i += wc;
    }

    for (id, texture, sampler) in names {
        if !vars.iter().any(|&(var, _)| var == id) {
            continue;
        }
        let Some(&(_, set)) = dec_sets.iter().find(|&&(var, _)| var == id) else { continue };
        let Some(&(_, binding)) = dec_bindings.iter().find(|&&(var, _)| var == id) else { continue };
        if let Some(rec) = bindings.iter_mut().find(|b| {
            b.kind == 4
                && b.sampler_slot == -1
                && b.set == set
                && b.binding == binding
                && b.tex_slot() == TexSlot::Separate(texture)
        }) {
            rec.sampler_slot = sampler as i32;
        }
    }
    for (id, ubo_tex) in ubo_names {
        let Some(&(_, ptr_ty_id)) = vars.iter().find(|&&(var, _)| var == id) else { continue };
        let Some(&(_, elem_ty)) = ptrs.iter().find(|&&(pid, _)| pid == ptr_ty_id) else { continue };
        if arrays.iter().any(|&(aid, _)| aid == elem_ty) {
            continue;
        }
        let set = dec_sets.iter().find(|&&(var, _)| var == id).map_or(0, |&(_, s)| s);
        let Some(&(_, binding)) = dec_bindings.iter().find(|&&(var, _)| var == id) else { continue };
        if let Some(rec) = bindings
            .iter_mut()
            .find(|b| b.nvn_slot < 0 && matches!(b.kind, 2 | 3 | 4 | 5) && b.set == set && b.binding == binding)
        {
            rec.ubo_tex = Some(ubo_tex);
        }
    }
    if !cube_images.is_empty() && !bindings.is_empty() {
        for &(var_id, ptr_ty_id) in &vars {
            let Some(&(_, mut elem_ty)) = ptrs.iter().find(|&&(pid, _)| pid == ptr_ty_id) else {
                continue;
            };
            if let Some(&(_, inner)) = arrays.iter().find(|&&(aid, _)| aid == elem_ty) {
                elem_ty = inner;
            }
            if let Some(&(_, image)) = sampled_images.iter().find(|&&(sid, _)| sid == elem_ty) {
                elem_ty = image;
            }
            let Some(&(_, exp)) = cube_images.iter().find(|&&(iid, _)| iid == elem_ty) else {
                continue;
            };
            let Some(&(_, binding)) = dec_bindings.iter().find(|&&(id, _)| id == var_id) else {
                continue;
            };
            let set = dec_sets.iter().find(|&&(id, _)| id == var_id).map_or(0, |&(_, s)| s);
            for rec in bindings.iter_mut() {
                if rec.set == set && rec.binding == binding {
                    rec.expected_view = exp;
                }
            }
        }
    }
    if buf_images.is_empty() {
        return out;
    }

    for &(var_id, ptr_ty_id) in &vars {
        let Some(&(_, mut elem_ty)) = ptrs.iter().find(|&&(pid, _)| pid == ptr_ty_id) else {
            continue;
        };
        if let Some(&(_, inner)) = arrays.iter().find(|&&(aid, _)| aid == elem_ty) {
            elem_ty = inner;
        }
        // A `samplerBuffer` is a sampled image of the buffer image.
        if let Some(&(_, image)) = sampled_images.iter().find(|&&(sid, _)| sid == elem_ty) {
            elem_ty = image;
        }
        let Some(&(_, is_stor)) = buf_images.iter().find(|&&(iid, _)| iid == elem_ty) else {
            continue;
        };
        let Some(&(_, binding)) = dec_bindings.iter().find(|&&(id, _)| id == var_id) else {
            continue;
        };
        let set = dec_sets.iter().find(|&&(id, _)| id == var_id).map_or(0, |&(_, s)| s);
        out.push((set, binding, is_stor));
    }
    out
}

/// Detects trace SPIR-V stage (`1 = Vertex`, `2 = Geometry`, `0 = other/invalid`) from
/// `OpEntryPoint` ExecutionModel (`ovk_vk_trace.c:144-160`).
pub fn detect_spv_stage(words: &[u32]) -> u8 {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return 0;
    }
    let mut pos = 5usize;
    while pos < words.len() {
        let w = words[pos];
        let op = (w & 0xFFFF) as u16;
        let wc = (w >> 16) as usize;
        if wc == 0 || pos + wc > words.len() {
            break;
        }
        if op == SPV_OP_ENTRY_POINT && wc >= 2 && pos + 1 < words.len() {
            let model = words[pos + 1];
            if model == SPV_EXEC_VERTEX {
                return 1;
            }
            if model == SPV_EXEC_GEOMETRY {
                return 2;
            }
        }
        pos += wc;
    }
    0
}

/// Detects the raw SPIR-V `OpEntryPoint` ExecutionModel if valid.
pub fn detect_spv_execution_model(words: &[u32]) -> Option<u32> {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return None;
    }
    let mut pos = 5usize;
    while pos < words.len() {
        let w = words[pos];
        let op = (w & 0xFFFF) as u16;
        let wc = (w >> 16) as usize;
        if wc == 0 || pos + wc > words.len() {
            break;
        }
        if op == SPV_OP_ENTRY_POINT && wc >= 2 && pos + 1 < words.len() {
            return Some(words[pos + 1]);
        }
        pos += wc;
    }
    None
}

pub use crate::spv_array_layer::fix_array_layer_bitcasts;
pub use crate::spv_ubo::{analyze_ubo_read_bounds, clamp_ubo_dynamic_indices};
