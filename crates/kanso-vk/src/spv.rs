//! SPIR-V inspection, fragment/geometry descriptor-set patching, texel-buffer detection, and binding metadata decoding.

use alloc::vec::Vec;

use crate::cmd_ir::{OVK_MAX_SEP_SAMP, OVK_MAX_SEP_TEX, OVK_MAX_TEX_BINDS};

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
pub const SPV_OP_TYPE_IMAGE: u16 = 25;
pub const SPV_OP_TYPE_SAMPLED_IMAGE: u16 = 27;
pub const SPV_OP_TYPE_ARRAY: u16 = 28;
pub const SPV_OP_TYPE_POINTER: u16 = 32;
pub const SPV_OP_VARIABLE: u16 = 59;
pub const SPV_OP_DECORATE: u16 = 71;
pub const SPV_DECORATION_BINDING: u32 = 33;
pub const SPV_DECORATION_DESCRIPTOR_SET: u32 = 34;
pub const SPV_DIM_BUFFER: u32 = 5;
pub const SPV_SC_UNIFORM_CONSTANT: u32 = 0;

pub const SPV_EXEC_VERTEX: u32 = 0;
pub const SPV_EXEC_GEOMETRY: u32 = 3;
pub const SPV_EXEC_FRAGMENT: u32 = 4;
pub const SPV_EXEC_GL_COMPUTE: u32 = 5;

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
        })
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
        if op == SPV_OP_DECORATE
            && wc == 4
            && words[i + 2] == SPV_DECORATION_DESCRIPTOR_SET
            && words[i + 3] == 0
        {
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
    let mut out = Vec::new();
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return out;
    }
    let mut dec_sets: Vec<(u32, u32)> = Vec::new();
    let mut dec_bindings: Vec<(u32, u32)> = Vec::new();
    let mut buf_images: Vec<(u32, bool)> = Vec::new();
    let mut sampled_images: Vec<(u32, u32)> = Vec::new();
    let mut arrays: Vec<(u32, u32)> = Vec::new();
    let mut ptrs: Vec<(u32, u32)> = Vec::new();
    let mut vars: Vec<(u32, u32)> = Vec::new();

    let mut i = 5usize;
    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            break;
        }
        match op {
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
                let sampled = words[i + 7];
                if dim == SPV_DIM_BUFFER {
                    buf_images.push((res_id, sampled == 2));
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
        let set = dec_sets
            .iter()
            .find(|&&(id, _)| id == var_id)
            .map_or(0, |&(_, s)| s);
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
