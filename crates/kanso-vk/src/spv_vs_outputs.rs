//! Initializes generic `vec4` vertex-shader outputs to `(0.0, 0.0, 0.0, 1.0)`.
//!
//! Switch 1's Maxwell hardware initializes vertex-attribute outputs to `(0, 0, 0, 1)`, so NVN shaders often
//! omit stores to `.xyz` (for `0.0`) or `.w` (for `1.0`). In Vulkan/SPIR-V, unwritten components of a
//! `Location`-decorated `vec4` output are undefined and read stale values from attribute RAM when a downstream
//! geometry or fragment stage consumes the full vector (e.g. Octopath Traveler II's cubemap shadow VS/GS).

use alloc::vec;
use alloc::vec::Vec;

use crate::spv::{SPV_EXEC_VERTEX, SPV_MAGIC, SPV_OP_DECORATE, SPV_OP_ENTRY_POINT, SPV_OP_TYPE_POINTER, SPV_OP_VARIABLE};

const OP_LINE: u16 = 8;
const OP_TYPE_FLOAT: u16 = 22;
const OP_TYPE_VECTOR: u16 = 23;
const OP_CONSTANT: u16 = 43;
const OP_CONSTANT_COMPOSITE: u16 = 44;
const OP_FUNCTION: u16 = 54;
const OP_FUNCTION_PARAMETER: u16 = 55;
const OP_FUNCTION_END: u16 = 56;
const OP_STORE: u16 = 62;
const OP_LABEL: u16 = 248;
const OP_NO_LINE: u16 = 317;

const SC_OUTPUT: u32 = 3;

const DEC_BUILT_IN: u32 = 11;
const DEC_LOCATION: u32 = 30;
const DEC_COMPONENT: u32 = 31;

const F32_ZERO_BITS: u32 = 0x0000_0000;
const F32_ONE_BITS: u32 = 0x3f80_0000;

const MAX_ID_BOUND: u32 = 1 << 22;

const FLAG_IS_F32: u8 = 1 << 0;
const FLAG_IN_INTERFACE: u8 = 1 << 1;
const FLAG_HAS_LOCATION: u8 = 1 << 2;
const FLAG_HAS_BUILTIN: u8 = 1 << 3;
const FLAG_HAS_COMPONENT: u8 = 1 << 4;

fn parse_vertex_entry_point(words: &[u32], pos: usize, wc: usize, flags: &mut [u8]) -> Option<u32> {
    if wc < 4 || words.get(pos + 1).copied() != Some(SPV_EXEC_VERTEX) {
        return None;
    }
    let fn_id = words[pos + 2];
    let mut j = pos + 3;
    let end = pos + wc;
    while j < end {
        let has_nul = words[j].to_le_bytes().contains(&0);
        j += 1;
        if has_nul {
            break;
        }
    }
    for &id in &words[j..end] {
        if let Some(f) = flags.get_mut(id as usize) {
            *f |= FLAG_IN_INTERFACE;
        }
    }
    Some(fn_id)
}

fn find_store_insert_pos(words: &[u32], entry_fn_id: u32) -> Option<usize> {
    let mut i = 5usize;
    while i < words.len() {
        let word0 = words[i];
        let wc = (word0 >> 16) as usize;
        let op = (word0 & 0xffff) as u16;
        if wc == 0 || i + wc > words.len() {
            return None;
        }
        if op == OP_FUNCTION && wc >= 5 && words[i + 2] == entry_fn_id {
            let mut j = i + wc;
            while j < words.len() {
                let sw0 = words[j];
                let swc = (sw0 >> 16) as usize;
                let sop = (sw0 & 0xffff) as u16;
                if swc == 0 || j + swc > words.len() || sop == OP_FUNCTION_END {
                    return None;
                }
                j += swc;
                if sop == OP_LABEL {
                    let mut insert_pos = j;
                    let mut k = j;
                    while k < words.len() {
                        let bw0 = words[k];
                        let bwc = (bw0 >> 16) as usize;
                        let bop = (bw0 & 0xffff) as u16;
                        if bwc == 0 || k + bwc > words.len() {
                            return None;
                        }
                        match bop {
                            SPV_OP_VARIABLE => {
                                k += bwc;
                                insert_pos = k;
                            }
                            OP_LINE | OP_NO_LINE => {
                                k += bwc;
                            }
                            _ => break,
                        }
                    }
                    return Some(insert_pos);
                } else if sop != OP_FUNCTION_PARAMETER {
                    return None;
                }
            }
            return None;
        }
        i += wc;
    }
    None
}

/// Inserts an `OpStore` of `(0.0, 0.0, 0.0, 1.0)` at the start of the `Vertex` entry point for every
/// `Location`-decorated `vec4` `Output` variable in its interface (excluding `BuiltIn` and `Component`
/// outputs). Returns the number of output variables initialized.
pub fn init_vertex_vec4_outputs(words: &mut Vec<u32>) -> u32 {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return 0;
    }
    let bound = words[3];
    if bound == 0 || bound > MAX_ID_BOUND {
        return 0;
    }
    let bound_len = bound as usize;

    let mut flags = vec![0u8; bound_len];
    let mut vec4_elem = vec![0u32; bound_len];
    let mut out_ptr_pointee = vec![0u32; bound_len];
    let mut f0_consts: Vec<(u32, u32)> = Vec::new();
    let mut f1_consts: Vec<(u32, u32)> = Vec::new();
    let mut targets: Vec<(u32, u32)> = Vec::new();

    let mut entry_fn_id: Option<u32> = None;
    let mut first_fn_pos: Option<usize> = None;

    let mut i = 5usize;
    while i < words.len() {
        let word0 = words[i];
        let wc = (word0 >> 16) as usize;
        let op = (word0 & 0xffff) as u16;
        if wc == 0 || i + wc > words.len() {
            return 0;
        }
        if op == OP_FUNCTION {
            first_fn_pos = Some(i);
            break;
        }
        match op {
            SPV_OP_ENTRY_POINT => {
                if let Some(fn_id) = parse_vertex_entry_point(words, i, wc, &mut flags) {
                    if entry_fn_id.is_none() {
                        entry_fn_id = Some(fn_id);
                    } else {
                        // Multiple Vertex entry points in one module are unexpected; avoid patching ambiguously.
                        return 0;
                    }
                }
            }
            SPV_OP_DECORATE if wc >= 3 => {
                let target = words[i + 1] as usize;
                let dec = words[i + 2];
                if let Some(f) = flags.get_mut(target) {
                    match dec {
                        DEC_BUILT_IN => *f |= FLAG_HAS_BUILTIN,
                        DEC_LOCATION => *f |= FLAG_HAS_LOCATION,
                        DEC_COMPONENT => *f |= FLAG_HAS_COMPONENT,
                        _ => {}
                    }
                }
            }
            OP_TYPE_FLOAT if wc >= 3 => {
                let ty_id = words[i + 1] as usize;
                let width = words[i + 2];
                if width == 32 {
                    if let Some(f) = flags.get_mut(ty_id) {
                        *f |= FLAG_IS_F32;
                    }
                }
            }
            OP_TYPE_VECTOR if wc == 4 => {
                let vec_id = words[i + 1] as usize;
                let elem_id = words[i + 2];
                let count = words[i + 3];
                if count == 4
                    && flags
                        .get(elem_id as usize)
                        .is_some_and(|f| f & FLAG_IS_F32 != 0)
                {
                    if let Some(slot) = vec4_elem.get_mut(vec_id) {
                        *slot = elem_id;
                    }
                }
            }
            SPV_OP_TYPE_POINTER if wc == 4 => {
                let ptr_id = words[i + 1] as usize;
                let storage = words[i + 2];
                let pointee = words[i + 3];
                if storage == SC_OUTPUT
                    && vec4_elem.get(pointee as usize).copied().unwrap_or(0) != 0
                {
                    if let Some(slot) = out_ptr_pointee.get_mut(ptr_id) {
                        *slot = pointee;
                    }
                }
            }
            OP_CONSTANT if wc == 4 => {
                let ty_id = words[i + 1];
                let const_id = words[i + 2];
                let bits = words[i + 3];
                if flags
                    .get(ty_id as usize)
                    .is_some_and(|f| f & FLAG_IS_F32 != 0)
                {
                    if bits == F32_ZERO_BITS && !f0_consts.iter().any(|&(t, _)| t == ty_id) {
                        f0_consts.push((ty_id, const_id));
                    } else if bits == F32_ONE_BITS && !f1_consts.iter().any(|&(t, _)| t == ty_id)
                    {
                        f1_consts.push((ty_id, const_id));
                    }
                }
            }
            SPV_OP_VARIABLE if wc >= 4 => {
                let ptr_ty = words[i + 1] as usize;
                let var_id = words[i + 2];
                let storage = words[i + 3];
                if storage == SC_OUTPUT {
                    let v4_ty = out_ptr_pointee.get(ptr_ty).copied().unwrap_or(0);
                    let f = flags.get(var_id as usize).copied().unwrap_or(0);
                    if v4_ty != 0
                        && (f & FLAG_IN_INTERFACE) != 0
                        && (f & FLAG_HAS_LOCATION) != 0
                        && (f & (FLAG_HAS_BUILTIN | FLAG_HAS_COMPONENT)) == 0
                    {
                        targets.push((var_id, v4_ty));
                    }
                }
            }
            _ => {}
        }
        i += wc;
    }

    if targets.is_empty() {
        return 0;
    }
    let (Some(entry_fn_id), Some(first_fn_pos)) = (entry_fn_id, first_fn_pos) else {
        return 0;
    };
    let Some(store_insert_pos) = find_store_insert_pos(words, entry_fn_id) else {
        return 0;
    };
    if store_insert_pos <= first_fn_pos {
        return 0;
    }

    let mut next_bound = bound;
    let mut new_consts: Vec<u32> = Vec::new();
    let mut v4_consts: Vec<(u32, u32)> = Vec::new();

    for &(_, v4_ty) in &targets {
        if v4_consts.iter().any(|&(t, _)| t == v4_ty) {
            continue;
        }
        let f32_ty = vec4_elem.get(v4_ty as usize).copied().unwrap_or(0);
        if f32_ty == 0 {
            return 0;
        }
        let f0_id = if let Some(&(_, id)) = f0_consts.iter().find(|&&(t, _)| t == f32_ty) {
            id
        } else {
            let id = next_bound;
            next_bound += 1;
            new_consts.push((4 << 16) | u32::from(OP_CONSTANT));
            new_consts.push(f32_ty);
            new_consts.push(id);
            new_consts.push(F32_ZERO_BITS);
            f0_consts.push((f32_ty, id));
            id
        };
        let f1_id = if let Some(&(_, id)) = f1_consts.iter().find(|&&(t, _)| t == f32_ty) {
            id
        } else {
            let id = next_bound;
            next_bound += 1;
            new_consts.push((4 << 16) | u32::from(OP_CONSTANT));
            new_consts.push(f32_ty);
            new_consts.push(id);
            new_consts.push(F32_ONE_BITS);
            f1_consts.push((f32_ty, id));
            id
        };
        let v4_const_id = next_bound;
        next_bound += 1;
        new_consts.push((7 << 16) | u32::from(OP_CONSTANT_COMPOSITE));
        new_consts.push(v4_ty);
        new_consts.push(v4_const_id);
        new_consts.push(f0_id);
        new_consts.push(f0_id);
        new_consts.push(f0_id);
        new_consts.push(f1_id);
        v4_consts.push((v4_ty, v4_const_id));
    }

    let mut out = Vec::with_capacity(words.len() + new_consts.len() + targets.len() * 3);
    out.extend_from_slice(&words[..first_fn_pos]);
    out.extend_from_slice(&new_consts);
    out.extend_from_slice(&words[first_fn_pos..store_insert_pos]);
    for &(var_id, v4_ty) in &targets {
        let Some(&(_, v4_const_id)) = v4_consts.iter().find(|&&(t, _)| t == v4_ty) else {
            return 0;
        };
        out.push((3 << 16) | u32::from(OP_STORE));
        out.push(var_id);
        out.push(v4_const_id);
    }
    out.extend_from_slice(&words[store_insert_pos..]);
    out[3] = next_bound;
    *words = out;
    targets.len() as u32
}
