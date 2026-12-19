//! Rewrites Fragment shader floating-point `Output` variables to integer outputs (`uvecN`/`ivecN`)
//! with `OpBitcast` on stores/loads when bound to `UINT`/`SINT` color render targets.
//!
//! Maxwell shaders write raw packed bits (such as GPU BC3/DXT5 block words) via `intBitsToFloat`
//! into `layout(location = N) out vec4`. Binding a float fragment output to a `VK_FORMAT_*_UINT`
//! or `VK_FORMAT_*_SINT` attachment is undefined behavior in Vulkan and causes drivers to convert
//! float values instead of preserving the bit pattern.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

const SPV_MAGIC: u32 = 0x0723_0203;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_CALL: u32 = 57;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u32 = 66;
const OP_DECORATE: u32 = 71;
const OP_COPY_OBJECT: u32 = 83;
const OP_BITCAST: u32 = 124;

const EXEC_MODEL_FRAGMENT: u32 = 4;
const STORAGE_CLASS_OUTPUT: u32 = 3;
const DECORATION_BUILTIN: u32 = 11;
const DECORATION_LOCATION: u32 = 30;

/// Numeric class of a fragment color attachment format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FragOutKind {
    Float = 0,
    Uint = 1,
    Sint = 2,
}

/// Returns whether `vk_fmt` expects `Float`, `Uint`, or `Sint` fragment shader outputs.
pub fn frag_out_kind_for_vk_format(vk_fmt: u32) -> FragOutKind {
    match vk_fmt {
        13 | 20 | 27 | 34 | 41 | 48 | 55 | 62 | 68 | 74 | 81 | 88 | 95 | 98 | 101 | 104 | 107 | 110 | 113 => {
            FragOutKind::Uint
        }
        14 | 21 | 28 | 35 | 42 | 49 | 56 | 63 | 69 | 75 | 82 | 89 | 96 | 99 | 102 | 105 | 108 | 111 | 114 => {
            FragOutKind::Sint
        }
        _ => FragOutKind::Float,
    }
}

/// Computes a compact 16-bit cache key (2 bits per color attachment `0..8`) and per-location kinds.
pub fn frag_out_key_for_formats(color_fmts: &[u32], num_colors: usize) -> (u16, [FragOutKind; 8]) {
    let mut kinds = [FragOutKind::Float; 8];
    let mut key = 0u16;
    for (c, &fmt) in color_fmts.iter().take(num_colors.min(8)).enumerate() {
        let k = frag_out_kind_for_vk_format(fmt);
        kinds[c] = k;
        key |= (k as u16) << (c * 2);
    }
    (key, kinds)
}

#[derive(Clone, Copy)]
struct Candidate {
    var_off: usize,
    var_id: u32,
    kind: FragOutKind,
    count: u32,
}

#[derive(Clone, Copy)]
struct PatchedVar {
    new_var_ptr_ty: u32,
    int_pointee_ty: u32,
    int_scalar_ty: u32,
    elem_ptr_ty: u32,
    f32_scalar_ty: u32,
    count: u32,
}

/// Patches Fragment shader `Location`-decorated `f32`/`vecN<f32>` `Output` variables to
/// `u32`/`vecN<u32>` or `i32`/`vecN<i32>` according to `kinds`, inserting `OpBitcast` around
/// loads and stores. Returns `true` if `words` was modified.
pub fn patch_frag_outputs_for_int_targets(words: &mut Vec<u32>, kinds: &[FragOutKind; 8]) -> bool {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return false;
    }
    if kinds.iter().all(|&k| k == FragOutKind::Float) {
        return false;
    }

    let mut is_fragment = false;
    let mut f32_ty = None;
    let mut u32_ty: Option<(u32, usize)> = None;
    let mut i32_ty: Option<(u32, usize)> = None;
    let mut vec_info: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    let mut vec_by_key: BTreeMap<(u32, u32), (u32, usize)> = BTreeMap::new();
    let mut out_ptr_pointee: BTreeMap<u32, u32> = BTreeMap::new();
    let mut loc_map: BTreeMap<u32, u32> = BTreeMap::new();
    let mut builtin_ids: BTreeSet<u32> = BTreeSet::new();
    let mut global_out_vars: Vec<(usize, u32, u32)> = Vec::new(); // (offset, ptr_ty, var_id)

    let mut i = 5;
    while i < words.len() {
        let wc = (words[i] >> 16) as usize;
        let op = words[i] & 0xFFFF;
        if wc == 0 || i + wc > words.len() {
            return false;
        }
        let ins = &words[i..i + wc];
        match op {
            OP_FUNCTION => break,
            OP_ENTRY_POINT if wc >= 4 && ins[1] == EXEC_MODEL_FRAGMENT => {
                is_fragment = true;
            }
            OP_TYPE_FLOAT if wc == 3 && ins[2] == 32 => {
                f32_ty = Some(ins[1]);
            }
            OP_TYPE_INT if wc == 4 && ins[2] == 32 => {
                if ins[3] == 0 {
                    u32_ty = Some((ins[1], i));
                } else if ins[3] == 1 {
                    i32_ty = Some((ins[1], i));
                }
            }
            OP_TYPE_VECTOR if wc == 4 => {
                vec_info.insert(ins[1], (ins[2], ins[3]));
                vec_by_key.entry((ins[2], ins[3])).or_insert((ins[1], i));
            }
            OP_TYPE_POINTER if wc == 4 && ins[2] == STORAGE_CLASS_OUTPUT => {
                out_ptr_pointee.insert(ins[1], ins[3]);
            }
            OP_DECORATE if wc >= 4 && ins[2] == DECORATION_LOCATION => {
                loc_map.insert(ins[1], ins[3]);
            }
            OP_DECORATE if wc >= 3 && ins[2] == DECORATION_BUILTIN => {
                builtin_ids.insert(ins[1]);
            }
            OP_VARIABLE if wc == 4 && ins[3] == STORAGE_CLASS_OUTPUT => {
                global_out_vars.push((i, ins[1], ins[2]));
            }
            _ => {}
        }
        i += wc;
    }

    if !is_fragment {
        return false;
    }
    let Some(f32_scalar_ty) = f32_ty else {
        return false;
    };

    let mut candidates: Vec<Candidate> = Vec::new();
    for (var_off, ptr_ty, var_id) in global_out_vars {
        if builtin_ids.contains(&var_id) {
            continue;
        }
        let Some(&loc) = loc_map.get(&var_id) else {
            continue;
        };
        if loc as usize >= kinds.len() {
            continue;
        }
        let kind = kinds[loc as usize];
        if kind == FragOutKind::Float {
            continue;
        }
        let Some(&pointee_ty) = out_ptr_pointee.get(&ptr_ty) else {
            continue;
        };
        let count = if pointee_ty == f32_scalar_ty {
            1
        } else if let Some(&(elem, cnt)) = vec_info.get(&pointee_ty) {
            if elem == f32_scalar_ty && (2..=4).contains(&cnt) {
                cnt
            } else {
                continue;
            }
        } else {
            continue;
        };
        candidates.push(Candidate { var_off, var_id, kind, count });
    }

    if candidates.is_empty() {
        return false;
    }

    // Safety pass: drop any candidate whose pointer (or derived access chain) escapes through
    // OpFunctionCall or OpCopyObject.
    let cand_ids: BTreeSet<u32> = candidates.iter().map(|c| c.var_id).collect();
    let mut ptr_to_root: BTreeMap<u32, u32> = cand_ids.iter().map(|&id| (id, id)).collect();
    let mut unsafe_roots: BTreeSet<u32> = BTreeSet::new();
    let mut j = i;
    while j < words.len() {
        let wc = (words[j] >> 16) as usize;
        let op = words[j] & 0xFFFF;
        if wc == 0 || j + wc > words.len() {
            return false;
        }
        let ins = &words[j..j + wc];
        match op {
            OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if wc >= 4 => {
                if let Some(&root) = ptr_to_root.get(&ins[3]) {
                    ptr_to_root.insert(ins[2], root);
                }
            }
            OP_FUNCTION_CALL if wc >= 4 => {
                for &arg in &ins[4..] {
                    if let Some(&root) = ptr_to_root.get(&arg) {
                        unsafe_roots.insert(root);
                    }
                }
            }
            OP_COPY_OBJECT if wc >= 4 => {
                if let Some(&root) = ptr_to_root.get(&ins[3]) {
                    unsafe_roots.insert(root);
                }
            }
            _ => {}
        }
        j += wc;
    }
    candidates.retain(|c| !unsafe_roots.contains(&c.var_id));
    if candidates.is_empty() {
        return false;
    }

    let Some(insert_at) = candidates.iter().map(|c| c.var_off).min() else {
        return false;
    };
    let mut next_id = words[3];
    let mut preamble: Vec<u32> = Vec::new();

    let mut need_u32 = false;
    let mut need_i32 = false;
    for c in &candidates {
        match c.kind {
            FragOutKind::Uint => need_u32 = true,
            FragOutKind::Sint => need_i32 = true,
            FragOutKind::Float => {}
        }
    }

    let resolved_u32 = if need_u32 {
        match u32_ty {
            Some((id, off)) if off < insert_at => id,
            _ => {
                let id = next_id;
                next_id += 1;
                preamble.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, id, 32, 0]);
                id
            }
        }
    } else {
        0
    };
    let resolved_i32 = if need_i32 {
        match i32_ty {
            Some((id, off)) if off < insert_at => id,
            _ => {
                let id = next_id;
                next_id += 1;
                preamble.extend_from_slice(&[(4 << 16) | OP_TYPE_INT, id, 32, 1]);
                id
            }
        }
    } else {
        0
    };

    let mut int_vec_ty_cache: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    let mut out_ptr_ty_cache: BTreeMap<u32, u32> = BTreeMap::new();
    let mut patched_vars: BTreeMap<u32, PatchedVar> = BTreeMap::new();

    for c in &candidates {
        let int_scalar_ty = match c.kind {
            FragOutKind::Uint => resolved_u32,
            FragOutKind::Sint => resolved_i32,
            FragOutKind::Float => continue,
        };
        let int_pointee_ty = if c.count == 1 {
            int_scalar_ty
        } else {
            *int_vec_ty_cache.entry((int_scalar_ty, c.count)).or_insert_with(|| {
                match vec_by_key.get(&(int_scalar_ty, c.count)) {
                    Some(&(id, off)) if off < insert_at => id,
                    _ => {
                        let id = next_id;
                        next_id += 1;
                        preamble.extend_from_slice(&[(4 << 16) | OP_TYPE_VECTOR, id, int_scalar_ty, c.count]);
                        id
                    }
                }
            })
        };
        let new_var_ptr_ty = *out_ptr_ty_cache.entry(int_pointee_ty).or_insert_with(|| {
            let id = next_id;
            next_id += 1;
            preamble.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, id, STORAGE_CLASS_OUTPUT, int_pointee_ty]);
            id
        });
        let elem_ptr_ty = if c.count > 1 {
            *out_ptr_ty_cache.entry(int_scalar_ty).or_insert_with(|| {
                let id = next_id;
                next_id += 1;
                preamble.extend_from_slice(&[(4 << 16) | OP_TYPE_POINTER, id, STORAGE_CLASS_OUTPUT, int_scalar_ty]);
                id
            })
        } else {
            new_var_ptr_ty
        };
        patched_vars.insert(
            c.var_id,
            PatchedVar { new_var_ptr_ty, int_pointee_ty, int_scalar_ty, elem_ptr_ty, f32_scalar_ty, count: c.count },
        );
    }

    let mut out: Vec<u32> = Vec::with_capacity(words.len() + preamble.len() + 32);
    out.extend_from_slice(&words[..5]);

    // Map derived access-chain pointer ID -> (target_int_scalar_ty, orig_f32_scalar_ty).
    let mut ac_map: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    let mut seen_func = false;
    let mut k = 5;
    while k < words.len() {
        let wc = (words[k] >> 16) as usize;
        let op = words[k] & 0xFFFF;
        let ins = &words[k..k + wc];

        if k == insert_at {
            out.extend_from_slice(&preamble);
        }
        if op == OP_FUNCTION {
            seen_func = true;
        }

        if !seen_func {
            if op == OP_VARIABLE && wc == 4 && ins[3] == STORAGE_CLASS_OUTPUT {
                if let Some(pv) = patched_vars.get(&ins[2]) {
                    out.extend_from_slice(&[ins[0], pv.new_var_ptr_ty, ins[2], ins[3]]);
                    k += wc;
                    continue;
                }
            }
            out.extend_from_slice(ins);
        } else {
            match op {
                OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN if wc >= 4 => {
                    if let Some(pv) = patched_vars.get(&ins[3]) {
                        if pv.count > 1 {
                            out.push(ins[0]);
                            out.push(pv.elem_ptr_ty);
                            out.extend_from_slice(&ins[2..]);
                            ac_map.insert(ins[2], (pv.int_scalar_ty, pv.f32_scalar_ty));
                            k += wc;
                            continue;
                        }
                    }
                    out.extend_from_slice(ins);
                }
                OP_STORE if wc >= 3 => {
                    let target_int_ty = patched_vars
                        .get(&ins[1])
                        .map(|pv| pv.int_pointee_ty)
                        .or_else(|| ac_map.get(&ins[1]).map(|&(ity, _)| ity));
                    if let Some(int_ty) = target_int_ty {
                        let cast_id = next_id;
                        next_id += 1;
                        out.extend_from_slice(&[(4 << 16) | OP_BITCAST, int_ty, cast_id, ins[2]]);
                        out.push(ins[0]);
                        out.push(ins[1]);
                        out.push(cast_id);
                        out.extend_from_slice(&ins[3..]);
                        k += wc;
                        continue;
                    }
                    out.extend_from_slice(ins);
                }
                OP_LOAD if wc >= 4 => {
                    let target_int_ty = patched_vars
                        .get(&ins[3])
                        .map(|pv| pv.int_pointee_ty)
                        .or_else(|| ac_map.get(&ins[3]).map(|&(ity, _)| ity));
                    if let Some(int_ty) = target_int_ty {
                        let tmp_id = next_id;
                        next_id += 1;
                        out.push(ins[0]);
                        out.push(int_ty);
                        out.push(tmp_id);
                        out.extend_from_slice(&ins[3..]);
                        out.extend_from_slice(&[(4 << 16) | OP_BITCAST, ins[1], ins[2], tmp_id]);
                        k += wc;
                        continue;
                    }
                    out.extend_from_slice(ins);
                }
                _ => out.extend_from_slice(ins),
            }
        }
        k += wc;
    }

    out[3] = next_id;
    *words = out;
    true
}
