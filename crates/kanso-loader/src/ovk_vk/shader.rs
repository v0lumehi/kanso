#![allow(dead_code, non_snake_case)]

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use kanso_vk::spv::{
    desc_type_for_kind, detect_spv_execution_model, patch_spv_descriptor_set, resolve_texture_bindings,
    vk_shader_stage_bit, ShaderBindingRecord, TexSlot, SPV_EXEC_FRAGMENT, SPV_EXEC_GEOMETRY, SPV_EXEC_GL_COMPUTE,
    SPV_EXEC_VERTEX, VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER, VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC,
    VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER,
};

static MAX_SHADER_BINDS_SEEN: AtomicU32 = AtomicU32::new(0);
static TEXEL_BUF_SHADER_LOGS: AtomicU32 = AtomicU32::new(0);
static SHADER_ERR_LOGS: AtomicU32 = AtomicU32::new(0);
/// A pack without sampler slots for separate textures was seen (said one time in the log).
static NO_SAMPLER_SLOT_SEEN: AtomicBool = AtomicBool::new(false);

pub(crate) fn max_shader_binds_seen() -> u32 {
    MAX_SHADER_BINDS_SEEN.load(Ordering::Relaxed)
}

use crate::ovk_nvn::lookup::KeyIndex;
use crate::ovk_nvn::{NVN_TABLES, OVK_VK};
use crate::ovk_types::{CachedShader, OunceProgram};

/// All UBOs whose analyzed upper bound fits within Maxwell's 64 KiB constant buffer limit
/// (including `ubo_max == 0` dynamically-indexed UBOs, whose indices are clamped to `< 65536`
/// bytes by `clamp_ubo_dynamic_indices`) use `VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC`.
#[inline]
fn ubo_can_be_dynamic(
    is_tb: bool,
    kind: u8,
    nvn_slot: i32,
    ubo_max: u32,
    bidx: usize,
    dyn_used: u32,
    dyn_budget: u32,
) -> bool {
    !is_tb && kind == 0 && nvn_slot >= 3 && ubo_max <= 65536 && bidx < 64 && dyn_used < dyn_budget
}

static SHADER_INDEX: KeyIndex = KeyIndex::new();

#[inline]
fn shader_hash_key(hash: &[u8; 8]) -> u64 {
    u64::from_le_bytes(*hash)
}
use crate::shims::core::log_rust_locked;
use crate::svc::kanso_call_on_big_stack;
use crate::vk_ffi::{
    vkCreateDescriptorSetLayout, vkCreateShaderModule, vkDestroyDescriptorSetLayout, vkDestroyShaderModule,
    VkDescriptorSetLayoutBinding, VkDescriptorSetLayoutCreateInfo, VkDevice, VkResult, VkShaderModule,
    VkShaderModuleCreateInfo, VK_NULL_HANDLE, VK_SHADER_STAGE_COMPUTE_BIT, VK_SHADER_STAGE_FRAGMENT_BIT,
    VK_SHADER_STAGE_GEOMETRY_BIT, VK_SHADER_STAGE_VERTEX_BIT, VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, VK_SUCCESS,
};

#[repr(C)]
struct ShaderModBuildCtx {
    dev: VkDevice,
    ci: *const VkShaderModuleCreateInfo,
    module: VkShaderModule,
    rc: VkResult,
}

unsafe extern "C" fn ovk_shader_mod_trampoline(arg: *mut c_void) {
    let c = &mut *(arg as *mut ShaderModBuildCtx);
    c.rc = vkCreateShaderModule(c.dev, c.ci, null(), &mut c.module);
}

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
    tf_layout: Option<&kanso_vk::spv_xfb::TfLayout>,
) -> *mut CachedShader {
    {
        let tbl = NVN_TABLES.lock();
        if let Some(at) = SHADER_INDEX.find(&tbl.shaders, shader_hash_key(&hash), |s| s.in_use && s.hash == hash) {
            return &*tbl.shaders[at] as *const CachedShader as *mut CachedShader;
        }
    }

    let (dev, empty_dsl, max_dyn_ubo, lookup_data) = {
        let mut vk = OVK_VK.lock();
        if vk.dev.is_null() {
            return null_mut();
        }
        // A lazy pack reads the code from the SD card here, once per shader: the shader is kept in NVN_TABLES.
        let res = vk.spv_pack.as_mut().and_then(|p| {
            let (stage, bcnt, bbytes, push_cnt, code) = {
                let v = p.lookup(hash)?;
                (v.stage, v.binding_count as usize, v.bindings_bytes.to_vec(), v.push_const_count, v.code)
            };
            let mut bytes = Vec::with_capacity(code.len);
            if !p.read_spv(code, &mut bytes) {
                return None;
            }
            let words: Vec<u32> = bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
            Some((stage, bcnt, bbytes, push_cnt, words))
        });
        if res.is_none() && !vk.missing_keys.contains(&hash) {
            vk.missing_keys.push(hash);
            log_rust_locked(format_args!(
                "[ouncevk] spvpack miss key={:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                hash[0], hash[1], hash[2], hash[3], hash[4], hash[5], hash[6], hash[7]
            ));
        }
        (vk.dev, vk.empty_dsl, vk.phys_props.limits.maxDescriptorSetUniformBuffersDynamic, res)
    };

    let Some((pack_stage, bcnt, bbytes, push_cnt, mut words)) = lookup_data else {
        crate::ovk_vk::pipe_record::note_lookup_miss(hash);
        return null_mut();
    };
    if words.is_empty() {
        return null_mut();
    }

    let (stage, vk_stage) = resolve_spv_stage_and_bit(&words, pack_stage);
    let mut has_xfb = false;
    if stage == 0 {
        kanso_vk::spv_vs_outputs::strip_single_viewport_output(&mut words);
        kanso_vk::spv_vs_outputs::init_vertex_vec4_outputs(&mut words);
        if crate::ovk_vk::xfb::enabled() {
            if let Some(tf) = tf_layout {
                if kanso_vk::spv_xfb::inject_transform_feedback(&mut words, tf) {
                    has_xfb = true;
                    static XFB_LOG: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
                    if XFB_LOG.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 6 {
                        log_rust_locked(format_args!(
                            "[ouncevk] Xfb injected hash={:016x} bufs={:?}",
                            u64::from_be_bytes(hash),
                            tf.buffers
                                .iter()
                                .enumerate()
                                .filter(|(_, b)| b.stride > 0)
                                .map(|(i, b)| (i, b.stride, b.count))
                                .collect::<Vec<_>>()
                        ));
                    }
                }
            }
        }
    } else if stage == 1 {
        patch_spv_descriptor_set(&mut words, 1);
    } else if stage == 2 {
        patch_spv_descriptor_set(&mut words, 2);
    }

    let mut bindings = Vec::with_capacity(bcnt);
    let mut binding_is_texel_buf = Vec::with_capacity(bcnt);
    let mut binding_texel_storage = Vec::with_capacity(bcnt);
    let mut vk_bindings = Vec::with_capacity(bcnt);
    let mut uses_c1 = false;
    let mut texel_hit_cnt = 0u32;
    for bytes in bbytes.as_chunks::<24>().0.iter().take(bcnt) {
        if let Some(mut rec) = ShaderBindingRecord::parse_24b(bytes, stage) {
            if stage == 2 && rec.set == 0 {
                rec.set = 2;
            }
            bindings.push(rec);
        }
    }
    if stage == 0 {
        kanso_vk::spv::fix_legacy_adjacency_slots(hash, &mut bindings);
    }
    let texel_bufs = resolve_texture_bindings(&words, &mut bindings);
    let ubo_bounds = kanso_vk::spv::analyze_ubo_read_bounds(&words);
    let dyn_budget = if stage == 5 { max_dyn_ubo.min(16) } else { (max_dyn_ubo / 3).min(16) };
    let mut dyn_ubo_mask = 0u64;
    let mut dyn_used = 0u32;
    let mut has_writable_storage = false;
    let mut has_texel_bufs = false;
    let mut tex_sync_mask = 0u64;
    let mut has_tex_sync_overflow = false;
    let mut binding_max_ubo_read = Vec::with_capacity(bindings.len());
    for (bidx, rec) in bindings.iter().enumerate() {
        let ubo_max = if rec.kind == 0 {
            ubo_bounds
                .iter()
                .find(|&&(s, b, _)| (s == rec.set || s == 0) && b == rec.binding)
                .map_or(0, |&(_, _, max_b)| max_b)
        } else {
            0
        };
        binding_max_ubo_read.push(ubo_max);
        if rec.nvn_slot == 1 && rec.kind == 0 {
            uses_c1 = true;
        }
        let tb_match =
            texel_bufs.iter().find(|&&(s, b, _)| s == rec.set && b == rec.binding).map(|&(_, _, is_stor)| is_stor);
        let is_tb = tb_match.is_some();
        let is_tb_stor = tb_match.unwrap_or(false) || (is_tb && rec.kind == 5);
        if is_tb {
            texel_hit_cnt += 1;
        }
        has_writable_storage |= is_tb_stor || rec.kind == 5 || (rec.kind == 1 && rec.writable != 0);
        if matches!(rec.kind, 2 | 4 | 5) && rec.has_tex_source() {
            if is_tb {
                has_texel_bufs = true;
            } else if bidx < 64 {
                tex_sync_mask |= 1u64 << bidx;
            } else {
                has_tex_sync_overflow = true;
            }
        }
        // `clamp_ubo_dynamic_indices` clamps dynamic UBO indices to < 65536 bytes and `draw.rs` caps UBO
        // upload/descriptor ranges at 65536 bytes, so `ubo_max == 0` also uses UNIFORM_BUFFER_DYNAMIC.
        let is_dyn_ubo = ubo_can_be_dynamic(is_tb, rec.kind, rec.nvn_slot, ubo_max, bidx, dyn_used, dyn_budget);
        let dtype = if is_tb {
            if is_tb_stor {
                VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER
            } else {
                VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER
            }
        } else if is_dyn_ubo {
            dyn_ubo_mask |= 1u64 << bidx;
            dyn_used += 1;
            VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC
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
        binding_is_texel_buf.push(is_tb);
        binding_texel_storage.push(is_tb_stor);
    }

    if !NO_SAMPLER_SLOT_SEEN.load(Ordering::Relaxed)
        && bindings.iter().zip(&binding_is_texel_buf).any(|(b, &texel)| {
            !texel && b.kind == 4 && matches!(b.tex_slot(), TexSlot::Separate(_)) && b.sep_sampler_index().is_none()
        })
        && !NO_SAMPLER_SLOT_SEEN.swap(true, Ordering::Relaxed)
    {
        log_rust_locked(format_args!(
            "[ouncevk] missing separate sampler after legacy lookup; using default sampler. Rebuild the pack with nxkit 0.19.0 or newer."
        ));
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

    kanso_vk::spv_ubo::clamp_ubo_dynamic_indices(&mut words);
    kanso_vk::spv::fix_array_layer_bitcasts(&mut words);

    let smci = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        codeSize: words.len() * 4,
        pCode: words.as_ptr(),
    };
    let mut sctx = ShaderModBuildCtx { dev, ci: &smci, module: VK_NULL_HANDLE, rc: -13 };
    {
        let _phase = crate::ovk_vk::progress::enter(crate::ovk_vk::progress::Phase::ShaderModule);
        if crate::ovk_vk::async_queue::on_async_queue_thread() {
            ovk_shader_mod_trampoline(&mut sctx as *mut _ as *mut c_void);
        } else {
            kanso_call_on_big_stack(ovk_shader_mod_trampoline, &mut sctx as *mut _ as *mut c_void);
        }
    }
    let module = sctx.module;
    let rc_sm = sctx.rc;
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
    if let Some(at) = SHADER_INDEX.find(&tbl.shaders, shader_hash_key(&hash), |s| s.in_use && s.hash == hash) {
        if dsl != empty_dsl && dsl != VK_NULL_HANDLE {
            vkDestroyDescriptorSetLayout(dev, dsl, null());
        }
        vkDestroyShaderModule(dev, module, null());
        return &mut *tbl.shaders[at] as *mut CachedShader;
    }
    let mut boxed = Box::new(CachedShader {
        in_use: true,
        hash,
        stage,
        vk_stage,
        module,
        dsl,
        dyn_ubo_mask,
        bindings,
        binding_is_texel_buf,
        binding_texel_storage,
        binding_max_ubo_read,
        push_const_size: (push_cnt as u32) * 16,
        uses_c1,
        has_xfb,
        has_writable_storage,
        has_texel_bufs,
        tex_sync_mask,
        has_tex_sync_overflow,
    });
    let ptr = &mut *boxed as *mut CachedShader;
    tbl.shaders.push(boxed);
    ptr
}

pub(crate) unsafe fn resolve_program_shaders_locked(prog: *mut OunceProgram) {
    if prog.is_null() || (*prog).shaders_resolved {
        return;
    }
    let cnt = (*prog).stage_count.clamp(0, 6) as usize;
    for i in 0..cnt {
        let hash = (*prog).hashes[i];
        if hash == [0u8; 8] || !(*prog).shaders[i].is_null() {
            continue;
        }
        let st = (*prog).stage_types[i];
        let tf = if st == 0 { (*prog).tf_layout.as_ref() } else { None };
        let cs = get_or_create_shader(&[], hash, st, tf);
        (*prog).shaders[i] = cs;
        if !cs.is_null() {
            (*prog).modules[i] = (*cs).module;
            (*prog).stage_types[i] = (*cs).stage;
        }
    }
    (*prog).shaders_resolved = true;
}

pub(crate) unsafe fn get_or_create_int_fs_module(
    dev: VkDevice,
    hash: [u8; 8],
    fallback: VkShaderModule,
    frag_out_key: u16,
    kinds: &[kanso_vk::spv_frag_out::FragOutKind; 8],
) -> VkShaderModule {
    if dev.is_null() || frag_out_key == 0 {
        return fallback;
    }
    let words_opt = {
        let mut vk = OVK_VK.lock();
        if let Some((_, _, cached)) = vk.int_fs_modules.iter().find(|&&(h, k, _)| h == hash && k == frag_out_key) {
            return cached.unwrap_or(fallback);
        }
        vk.spv_pack.as_mut().and_then(|p| {
            let code = p.lookup(hash)?.code;
            let mut bytes = Vec::with_capacity(code.len);
            if !p.read_spv(code, &mut bytes) {
                return None;
            }
            Some(bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect::<Vec<u32>>())
        })
    };
    let Some(mut words) = words_opt else {
        let mut vk = OVK_VK.lock();
        if !vk.int_fs_modules.iter().any(|&(h, k, _)| h == hash && k == frag_out_key) {
            vk.int_fs_modules.push((hash, frag_out_key, None));
        }
        return fallback;
    };

    patch_spv_descriptor_set(&mut words, 1);
    kanso_vk::spv_ubo::clamp_ubo_dynamic_indices(&mut words);
    kanso_vk::spv::fix_array_layer_bitcasts(&mut words);
    if !kanso_vk::spv_frag_out::patch_frag_outputs_for_int_targets(&mut words, kinds) {
        let mut vk = OVK_VK.lock();
        if !vk.int_fs_modules.iter().any(|&(h, k, _)| h == hash && k == frag_out_key) {
            vk.int_fs_modules.push((hash, frag_out_key, None));
        }
        return fallback;
    }

    let smci = VkShaderModuleCreateInfo {
        sType: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        pNext: null(),
        flags: 0,
        codeSize: words.len() * 4,
        pCode: words.as_ptr(),
    };
    let mut sctx = ShaderModBuildCtx { dev, ci: &smci, module: VK_NULL_HANDLE, rc: -13 };
    {
        let _phase = crate::ovk_vk::progress::enter(crate::ovk_vk::progress::Phase::ShaderModule);
        if crate::ovk_vk::async_queue::on_async_queue_thread() {
            ovk_shader_mod_trampoline(&mut sctx as *mut _ as *mut c_void);
        } else {
            kanso_call_on_big_stack(ovk_shader_mod_trampoline, &mut sctx as *mut _ as *mut c_void);
        }
    }
    let module = sctx.module;
    if sctx.rc != VK_SUCCESS || module == VK_NULL_HANDLE {
        if SHADER_ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
            log_rust_locked(format_args!(
                "[ouncevk] int fs vkCreateShaderModule failed rc={} key={:#x} hash={:02x}{:02x}{:02x}{:02x}",
                sctx.rc, frag_out_key, hash[0], hash[1], hash[2], hash[3]
            ));
        }
        return fallback;
    }

    let mut vk = OVK_VK.lock();
    if let Some((_, _, existing)) = vk.int_fs_modules.iter().find(|&&(h, k, _)| h == hash && k == frag_out_key) {
        let ret = existing.unwrap_or(fallback);
        drop(vk);
        vkDestroyShaderModule(dev, module, null());
        return ret;
    }
    vk.int_fs_modules.push((hash, frag_out_key, Some(module)));
    module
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
                crate::ovk_vk::core::bump_desc_epoch();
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
        assert_eq!(resolve_spv_stage_and_bit(&[], 0), (0, VK_SHADER_STAGE_VERTEX_BIT));
        assert_eq!(resolve_spv_stage_and_bit(&[], 1), (1, VK_SHADER_STAGE_FRAGMENT_BIT));
        assert_eq!(resolve_spv_stage_and_bit(&[], 2), (5, VK_SHADER_STAGE_COMPUTE_BIT));
        assert_eq!(resolve_spv_stage_and_bit(&[], 3), (2, VK_SHADER_STAGE_GEOMETRY_BIT));
    }

    #[test]
    fn resolve_program_shaders_fast_path_skips_resolved_or_empty_programs() {
        unsafe {
            resolve_program_shaders_locked(core::ptr::null_mut());
            let mut p = OunceProgram {
                in_use: true,
                stage_count: 2,
                stage_types: [0, 1, 0, 0, 0, 0],
                hashes: [[1; 8], [2; 8], [0; 8], [0; 8], [0; 8], [0; 8]],
                shaders_resolved: true,
                ..OunceProgram::default()
            };
            resolve_program_shaders_locked(&mut p);
            assert!(p.shaders[0].is_null());

            // Unresolved program with zero hashes resolves to true without touching OVK_VK.
            p.shaders_resolved = false;
            p.hashes = [[0; 8]; 6];
            resolve_program_shaders_locked(&mut p);
            assert!(p.shaders_resolved);
        }
    }

    #[test]
    fn ubo_can_be_dynamic_allows_clamped_and_caps_at_64k() {
        assert!(ubo_can_be_dynamic(false, 0, 4, 0, 0, 0, 16));
        assert!(!ubo_can_be_dynamic(false, 0, 4, 65537, 0, 0, 16));
        assert!(ubo_can_be_dynamic(false, 0, 4, 256, 0, 0, 16));
        assert!(ubo_can_be_dynamic(false, 0, 3, 65536, 63, 15, 16));
        assert!(!ubo_can_be_dynamic(false, 0, 2, 256, 0, 0, 16));
        assert!(!ubo_can_be_dynamic(true, 0, 4, 256, 0, 0, 16));
        assert!(!ubo_can_be_dynamic(false, 1, 4, 256, 0, 0, 16));
        assert!(!ubo_can_be_dynamic(false, 0, 4, 256, 0, 16, 16));
    }
}
