#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use kanso_vk::spv::{
    desc_type_for_kind, detect_spv_execution_model, find_texel_buffer_bindings,
    patch_spv_descriptor_set, vk_shader_stage_bit, ShaderBindingRecord, TexSlot,
    SPV_EXEC_FRAGMENT, SPV_EXEC_GEOMETRY, SPV_EXEC_GL_COMPUTE, SPV_EXEC_VERTEX,
    VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER,
};

static MAX_SHADER_BINDS_SEEN: AtomicU32 = AtomicU32::new(0);
static TEXEL_BUF_SHADER_LOGS: AtomicU32 = AtomicU32::new(0);
static SHADER_ERR_LOGS: AtomicU32 = AtomicU32::new(0);
/// A pack without sampler slots for separate textures was seen (said one time in the log).
static NO_SAMPLER_SLOT_SEEN: AtomicBool = AtomicBool::new(false);

pub(crate) fn max_shader_binds_seen() -> u32 {
    MAX_SHADER_BINDS_SEEN.load(Ordering::Relaxed)
}

use crate::ovk_nvn::{NVN_TABLES, OVK_VK};
use crate::ovk_types::CachedShader;
use crate::shims::core::log_rust_locked;
use crate::vk_ffi::{
    vkCreateDescriptorSetLayout, vkCreateShaderModule, vkDestroyDescriptorSetLayout,
    vkDestroyShaderModule, VkDescriptorSetLayoutBinding, VkDescriptorSetLayoutCreateInfo,
    VkShaderModuleCreateInfo, VK_NULL_HANDLE, VK_SHADER_STAGE_COMPUTE_BIT,
    VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_GEOMETRY_BIT, VK_SHADER_STAGE_VERTEX_BIT,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, VK_SUCCESS,
};

pub fn resolve_spv_stage_and_bit(words: &[u32], fallback_stage: u8) -> (u8, u32) {
    if let Some(exec) = detect_spv_execution_model(words) {
        return match exec {
            SPV_EXEC_VERTEX => (0, VK_SHADER_STAGE_VERTEX_BIT),
            SPV_EXEC_GEOMETRY => (2, VK_SHADER_STAGE_GEOMETRY_BIT),
            SPV_EXEC_FRAGMENT => (1, VK_SHADER_STAGE_FRAGMENT_BIT),
            SPV_EXEC_GL_COMPUTE => (5, VK_SHADER_STAGE_COMPUTE_BIT),
            _ => (fallback_stage, vk_shader_stage_bit(fallback_stage)),
        };
    }
    // No entry point in the SPIR-V: go by the pack's stage byte (2 = compute, 3 = geometry) and return the NVN
    // stage (5 = compute, 2 = geometry).
    let mapped = match fallback_stage {
        2 => 5,
        3 => 2,
        other => other,
    };
    (mapped, vk_shader_stage_bit(fallback_stage))
}

pub(crate) unsafe fn get_or_create_shader(
    _code_cpu: &[u8],
    hash: [u8; 8],
    _stage_hint: u8,
) -> *mut CachedShader {
    {
        let mut tbl = NVN_TABLES.lock();
        if let Some(found) = tbl.shaders.iter_mut().find(|s| s.in_use && s.hash == hash) {
            return &mut **found as *mut CachedShader;
        }
    }

    let (dev, empty_dsl, lookup_data) = {
        let mut vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return null_mut();
        }
        let res = vk.spv_pack.as_ref().and_then(|p| {
            p.lookup(hash).map(|v| {
                let mut words = Vec::with_capacity(v.spv_word_count as usize);
                for chunk in v.spv_bytes.as_chunks::<4>().0 {
                    words.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                }
                (
                    v.stage,
                    v.binding_count as usize,
                    v.bindings_bytes.to_vec(),
                    v.push_const_count,
                    words,
                )
            })
        });
        if res.is_none() && !vk.missing_keys.contains(&hash) {
            vk.missing_keys.push(hash);
            log_rust_locked(format_args!(
                "[ouncevk] spvpack miss key={:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                hash[0], hash[1], hash[2], hash[3], hash[4], hash[5], hash[6], hash[7]
            ));
        }
        (vk.dev, vk.empty_dsl, res)
    };

    let Some((pack_stage, bcnt, bbytes, push_cnt, mut words)) = lookup_data else {
        crate::ovk_vk::pipe_record::note_lookup_miss(hash);
        return null_mut();
    };
    if words.is_empty() {
        return null_mut();
    }

    let (stage, vk_stage) = resolve_spv_stage_and_bit(&words, pack_stage);
    if stage == 0 {
        kanso_vk::spv_vs_outputs::init_vertex_vec4_outputs(&mut words);
    } else if stage == 1 {
        patch_spv_descriptor_set(&mut words, 1);
    } else if stage == 2 {
        patch_spv_descriptor_set(&mut words, 2);
    }

    let texel_bufs = find_texel_buffer_bindings(&words);
    let mut bindings = Vec::with_capacity(bcnt);
    let mut binding_is_texel_buf = Vec::with_capacity(bcnt);
    let mut binding_texel_storage = Vec::with_capacity(bcnt);
    let mut vk_bindings = Vec::with_capacity(bcnt);
    let mut uses_c1 = false;
    let mut texel_hit_cnt = 0u32;
    for i in 0..bcnt {
        let off = i * 24;
        if off + 24 > bbytes.len() {
            break;
        }
        if let Some(mut rec) = ShaderBindingRecord::parse_24b(&bbytes[off..off + 24], stage) {
            if stage == 2 && rec.set == 0 {
                rec.set = 2;
            }
            if rec.nvn_slot == 1 && rec.kind == 0 {
                uses_c1 = true;
            }
            if rec.kind == 4
                && matches!(rec.tex_slot(), TexSlot::Separate(_))
                && rec.sep_sampler_index().is_none()
                && !NO_SAMPLER_SLOT_SEEN.swap(true, Ordering::Relaxed)
            {
                log_rust_locked(format_args!(
                    "[ouncevk] the shader pack names no sampler for separate textures (a pack of nxkit before 0.19.0): they get the default sampler until the pack is built again"
                ));
            }
            let tb_match = texel_bufs
                .iter()
                .find(|&&(s, b, _)| s == rec.set && b == rec.binding)
                .map(|&(_, _, is_stor)| is_stor);
            let is_tb = tb_match.is_some();
            let is_tb_stor = tb_match.unwrap_or(false) || (is_tb && rec.kind == 5);
            if is_tb {
                texel_hit_cnt += 1;
            }
            let dtype = if is_tb {
                if is_tb_stor {
                    VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER
                } else {
                    VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER
                }
            } else {
                desc_type_for_kind(rec.kind)
            };
            vk_bindings.push(VkDescriptorSetLayoutBinding {
                binding: rec.binding,
                descriptorType: dtype,
                descriptorCount: 1,
                stageFlags: vk_stage,
                pImmutableSamplers: null(),
            });
            bindings.push(rec);
            binding_is_texel_buf.push(is_tb);
            binding_texel_storage.push(is_tb_stor);
        }
    }

    let prev_max = MAX_SHADER_BINDS_SEEN.load(Ordering::Relaxed);
    if (bindings.len() as u32) > prev_max {
        MAX_SHADER_BINDS_SEEN.store(bindings.len() as u32, Ordering::Relaxed);
    }
    if texel_hit_cnt > 0 && TEXEL_BUF_SHADER_LOGS.fetch_add(1, Ordering::Relaxed) < 4 {
        log_rust_locked(format_args!(
            "[ouncevk] texel-buf shader st={} hash={:02x}{:02x}{:02x}{:02x} tb={} tot={}",
            stage,
            hash[0],
            hash[1],
            hash[2],
            hash[3],
            texel_hit_cnt,
            bindings.len()
        ));
    }

    let smci = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        codeSize: words.len() * 4,
        pCode: words.as_ptr(),
    };
    let mut module = VK_NULL_HANDLE;
    let rc_sm = {
        let _phase = crate::ovk_vk::progress::enter(crate::ovk_vk::progress::Phase::ShaderModule);
        vkCreateShaderModule(dev, &smci, null(), &mut module)
    };
    if rc_sm != VK_SUCCESS {
        if SHADER_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
            log_rust_locked(format_args!(
                "[ouncevk] vkCreateShaderModule failed rc={} st={} hash={:02x}{:02x}{:02x}{:02x}",
                rc_sm, stage, hash[0], hash[1], hash[2], hash[3]
            ));
        }
        return null_mut();
    }

    let dsl = if vk_bindings.is_empty() {
        empty_dsl
    } else {
        let dslci = VkDescriptorSetLayoutCreateInfo {
            sType: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
            pNext: null(),
            flags: 0,
            bindingCount: vk_bindings.len() as u32,
            pBindings: vk_bindings.as_ptr(),
        };
        let mut out_dsl = VK_NULL_HANDLE;
        let rc_dsl = vkCreateDescriptorSetLayout(dev, &dslci, null(), &mut out_dsl);
        if rc_dsl != VK_SUCCESS {
            if SHADER_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
                log_rust_locked(format_args!(
                    "[ouncevk] vkCreateDescriptorSetLayout failed rc={} st={} binds={}",
                    rc_dsl,
                    stage,
                    vk_bindings.len()
                ));
            }
            vkDestroyShaderModule(dev, module, null());
            return null_mut();
        }
        out_dsl
    };

    let mut tbl = NVN_TABLES.lock();
    if let Some(existing) = tbl.shaders.iter_mut().find(|s| s.in_use && s.hash == hash) {
        if dsl != empty_dsl && dsl != VK_NULL_HANDLE {
            vkDestroyDescriptorSetLayout(dev, dsl, null());
        }
        vkDestroyShaderModule(dev, module, null());
        return &mut **existing as *mut CachedShader;
    }
    let mut boxed = Box::new(CachedShader {
        in_use: true,
        hash,
        stage,
        vk_stage,
        module,
        dsl,
        bindings,
        binding_is_texel_buf,
        binding_texel_storage,
        push_const_size: (push_cnt as u32) * 16,
        uses_c1,
    });
    let ptr = &mut *boxed as *mut CachedShader;
    tbl.shaders.push(boxed);
    ptr
}

pub(crate) unsafe fn destroy_shader_cache_locked() {
    let (dev, empty_dsl) = {
        let vk = OVK_VK.lock();
        (vk.dev, vk.empty_dsl)
    };
    let mut tbl = NVN_TABLES.lock();
    for s in tbl.shaders.drain(..) {
        if !dev.is_null() {
            if s.dsl != VK_NULL_HANDLE && s.dsl != empty_dsl {
                vkDestroyDescriptorSetLayout(dev, s.dsl, null());
            }
            if s.module != VK_NULL_HANDLE {
                vkDestroyShaderModule(dev, s.module, null());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_stage_detects_geometry_and_compute() {
        // Minimal SPIR-V header + OpEntryPoint Geometry (3) %1 "main"
        let gs_words = [
            kanso_vk::spv::SPV_MAGIC,
            0x0001_0000,
            0,
            10,
            0,
            ((4u32 << 16) | (kanso_vk::spv::SPV_OP_ENTRY_POINT as u32)),
            SPV_EXEC_GEOMETRY,
            1,
            u32::from_le_bytes(*b"main"),
        ];
        let (st, bit) = resolve_spv_stage_and_bit(&gs_words, 1);
        assert_eq!(st, 2);
        assert_eq!(bit, VK_SHADER_STAGE_GEOMETRY_BIT);

        let cs_words = [
            kanso_vk::spv::SPV_MAGIC,
            0x0001_0000,
            0,
            10,
            0,
            ((4u32 << 16) | (kanso_vk::spv::SPV_OP_ENTRY_POINT as u32)),
            SPV_EXEC_GL_COMPUTE,
            1,
            u32::from_le_bytes(*b"main"),
        ];
        let (st_c, bit_c) = resolve_spv_stage_and_bit(&cs_words, 1);
        assert_eq!(st_c, 5);
        assert_eq!(bit_c, VK_SHADER_STAGE_COMPUTE_BIT);
    }

    #[test]
    fn without_an_entry_point_the_stage_byte_of_the_pack_decides() {
        assert_eq!(
            resolve_spv_stage_and_bit(&[], 0),
            (0, VK_SHADER_STAGE_VERTEX_BIT)
        );
        assert_eq!(
            resolve_spv_stage_and_bit(&[], 1),
            (1, VK_SHADER_STAGE_FRAGMENT_BIT)
        );
        assert_eq!(
            resolve_spv_stage_and_bit(&[], 2),
            (5, VK_SHADER_STAGE_COMPUTE_BIT)
        );
        assert_eq!(
            resolve_spv_stage_and_bit(&[], 3),
            (2, VK_SHADER_STAGE_GEOMETRY_BIT)
        );
    }
}
