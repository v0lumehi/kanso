//! Conservative static SPIR-V UBO read-bound analyzer.

use alloc::vec::Vec;

use crate::spv::{
    SPV_DECORATION_ARRAY_STRIDE, SPV_DECORATION_BINDING, SPV_DECORATION_BLOCK, SPV_DECORATION_DESCRIPTOR_SET,
    SPV_DECORATION_OFFSET, SPV_MAGIC, SPV_OP_ACCESS_CHAIN, SPV_OP_ARRAY_LENGTH, SPV_OP_BITCAST, SPV_OP_CONSTANT,
    SPV_OP_CONSTANT_NULL, SPV_OP_CONVERT_PTR_TO_U, SPV_OP_COPY_MEMORY, SPV_OP_COPY_MEMORY_SIZED, SPV_OP_COPY_OBJECT,
    SPV_OP_DECORATE, SPV_OP_EXT_INST, SPV_OP_FUNCTION, SPV_OP_FUNCTION_CALL, SPV_OP_GENERIC_CAST_TO_PTR,
    SPV_OP_GENERIC_CAST_TO_PTR_EXPLICIT, SPV_OP_IN_BOUNDS_ACCESS_CHAIN, SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN, SPV_OP_LOAD,
    SPV_OP_MEMBER_DECORATE, SPV_OP_PHI, SPV_OP_PTR_ACCESS_CHAIN, SPV_OP_PTR_CAST_TO_GENERIC, SPV_OP_RETURN_VALUE,
    SPV_OP_SELECT, SPV_OP_STORE, SPV_OP_TYPE_ARRAY, SPV_OP_TYPE_FLOAT, SPV_OP_TYPE_INT, SPV_OP_TYPE_POINTER,
    SPV_OP_TYPE_STRUCT, SPV_OP_TYPE_VECTOR, SPV_OP_VARIABLE, SPV_SC_UNIFORM,
};

/// Analyzes `Uniform` (`Block`-decorated) SPIR-V buffers whose accesses across all function bodies use
/// compile-time constant indices and never escape as raw or derived pointers.
///
/// Returns `(descriptor_set, binding, max_read_bytes)` (16-byte aligned) only for buffers proved strictly bounded.
pub fn analyze_ubo_read_bounds(words: &[u32]) -> Vec<(u32, u32, u32)> {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return Vec::new();
    }

    let mut dec_sets: Vec<(u32, u32)> = Vec::new();
    let mut dec_bindings: Vec<(u32, u32)> = Vec::new();
    let mut dec_strides: Vec<(u32, u32)> = Vec::new();
    let mut dec_blocks: Vec<u32> = Vec::new();
    let mut member_offsets: Vec<(u32, u32, u32)> = Vec::new();
    let mut scalar32_tys: Vec<u32> = Vec::new();
    let mut int32_tys: Vec<u32> = Vec::new();
    let mut vec_tys: Vec<(u32, u32, u32)> = Vec::new();
    let mut array_tys: Vec<(u32, u32)> = Vec::new();
    let mut struct_tys: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut ptr_tys: Vec<(u32, u32)> = Vec::new();
    let mut raw_consts: Vec<(u32, u32, u32)> = Vec::new();
    let mut raw_vars: Vec<(u32, u32)> = Vec::new();

    let mut i = 5usize;
    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            return Vec::new();
        }
        if op == SPV_OP_FUNCTION {
            break;
        }
        match op {
            SPV_OP_DECORATE => {
                if wc == 4 && words[i + 2] == SPV_DECORATION_DESCRIPTOR_SET {
                    dec_sets.push((words[i + 1], words[i + 3]));
                } else if wc == 4 && words[i + 2] == SPV_DECORATION_BINDING {
                    dec_bindings.push((words[i + 1], words[i + 3]));
                } else if wc == 4 && words[i + 2] == SPV_DECORATION_ARRAY_STRIDE {
                    dec_strides.push((words[i + 1], words[i + 3]));
                } else if wc == 3 && words[i + 2] == SPV_DECORATION_BLOCK {
                    dec_blocks.push(words[i + 1]);
                }
            }
            SPV_OP_MEMBER_DECORATE if wc == 5 && words[i + 3] == SPV_DECORATION_OFFSET => {
                member_offsets.push((words[i + 1], words[i + 2], words[i + 4]));
            }
            SPV_OP_TYPE_INT if wc >= 4 && words[i + 2] == 32 => {
                int32_tys.push(words[i + 1]);
                scalar32_tys.push(words[i + 1]);
            }
            SPV_OP_TYPE_FLOAT if wc >= 3 && words[i + 2] == 32 => {
                scalar32_tys.push(words[i + 1]);
            }
            SPV_OP_TYPE_VECTOR if wc >= 4 => {
                vec_tys.push((words[i + 1], words[i + 2], words[i + 3]));
            }
            SPV_OP_TYPE_ARRAY if wc >= 4 => {
                array_tys.push((words[i + 1], words[i + 2]));
            }
            SPV_OP_TYPE_STRUCT if wc >= 2 => {
                struct_tys.push((words[i + 1], words[i + 2..i + wc].to_vec()));
            }
            SPV_OP_TYPE_POINTER if wc >= 4 && words[i + 2] == SPV_SC_UNIFORM => {
                ptr_tys.push((words[i + 1], words[i + 3]));
            }
            SPV_OP_CONSTANT if wc == 4 => {
                raw_consts.push((words[i + 2], words[i + 1], words[i + 3]));
            }
            SPV_OP_CONSTANT_NULL if wc >= 3 => {
                raw_consts.push((words[i + 2], words[i + 1], 0));
            }
            SPV_OP_VARIABLE if wc >= 4 && words[i + 3] == SPV_SC_UNIFORM => {
                raw_vars.push((words[i + 2], words[i + 1]));
            }
            _ => {}
        }
        i += wc;
    }

    if raw_vars.is_empty() || i >= words.len() {
        return Vec::new();
    }

    let consts: Vec<(u32, u32)> =
        raw_consts.into_iter().filter(|&(_, ty, _)| int32_tys.contains(&ty)).map(|(id, _, v)| (id, v)).collect();
    let const_val = |id: u32| -> Option<u32> { consts.iter().find(|&&(cid, _)| cid == id).map(|&(_, v)| v) };
    let scalar_or_vec_bytes = |ty_id: u32| -> Option<(bool, u32)> {
        if scalar32_tys.contains(&ty_id) {
            return Some((false, 4));
        }
        if let Some(&(_, elem_ty, count)) = vec_tys.iter().find(|&&(vid, _, _)| vid == ty_id) {
            if scalar32_tys.contains(&elem_ty) && (1..=4).contains(&count) {
                return Some((true, count * 4));
            }
        }
        None
    };

    struct UboState<'a> {
        var_id: u32,
        set: u32,
        binding: u32,
        struct_ty: u32,
        members: &'a [u32],
        max_end: u32,
        seen_access: bool,
        unbounded: bool,
    }

    let mut ubos: Vec<UboState<'_>> = Vec::new();
    for &(var_id, ptr_ty) in &raw_vars {
        let Some(&(_, struct_ty)) = ptr_tys.iter().find(|&&(pid, _)| pid == ptr_ty) else { continue };
        if !dec_blocks.contains(&struct_ty) {
            continue;
        }
        let Some(&(_, ref members)) = struct_tys.iter().find(|&&(sid, _)| sid == struct_ty) else { continue };
        let Some(&(_, binding)) = dec_bindings.iter().find(|&&(id, _)| id == var_id) else { continue };
        let set = dec_sets.iter().find(|&&(id, _)| id == var_id).map_or(0, |&(_, s)| s);
        ubos.push(UboState {
            var_id,
            set,
            binding,
            struct_ty,
            members: members.as_slice(),
            max_end: 0,
            seen_access: false,
            unbounded: false,
        });
    }
    if ubos.is_empty() {
        return Vec::new();
    }

    let mut access_ptrs: Vec<(u32, usize)> = Vec::new();
    let find_tracked = |id: u32, ubos: &[UboState<'_>], ptrs: &[(u32, usize)]| -> Option<usize> {
        if let Some(idx) = ubos.iter().position(|u| u.var_id == id) {
            return Some(idx);
        }
        ptrs.iter().find(|&&(pid, _)| pid == id).map(|&(_, idx)| idx)
    };
    let mark_any_tracked = |ids: &[u32], ubos: &mut [UboState<'_>], ptrs: &[(u32, usize)]| {
        for &id in ids {
            if let Some(idx) = find_tracked(id, ubos, ptrs) {
                ubos[idx].unbounded = true;
            }
        }
    };

    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            return Vec::new();
        }
        match op {
            SPV_OP_ACCESS_CHAIN | SPV_OP_IN_BOUNDS_ACCESS_CHAIN if wc >= 4 => {
                let base = words[i + 3];
                mark_any_tracked(&words[i + 4..i + wc], &mut ubos, &access_ptrs);
                if let Some(ubo_idx) = ubos.iter().position(|u| u.var_id == base) {
                    let bound_end = if ubos[ubo_idx].unbounded {
                        None
                    } else if wc < 5 {
                        None
                    } else if let Some(member_idx) = const_val(words[i + 4]) {
                        let m_idx = member_idx as usize;
                        let m_ty = ubos[ubo_idx].members.get(m_idx).copied();
                        let m_off = member_offsets
                            .iter()
                            .find(|&&(sty, midx, _)| sty == ubos[ubo_idx].struct_ty && midx == member_idx)
                            .map(|&(_, _, off)| off);
                        match (m_ty, m_off) {
                            (Some(ty), Some(off)) => {
                                if let Some(&(_, elem_ty)) = array_tys.iter().find(|&&(aid, _)| aid == ty) {
                                    let stride =
                                        dec_strides.iter().find(|&&(aid, _)| aid == ty).map(|&(_, s)| s).unwrap_or(0);
                                    if let Some((is_vec, _)) = scalar_or_vec_bytes(elem_ty) {
                                        let valid_wc = wc == 6 || (is_vec && wc == 7);
                                        let arr_idx = if valid_wc { const_val(words[i + 5]) } else { None };
                                        if valid_wc && stride > 0 && stride <= 0x1000 {
                                            arr_idx.and_then(|idx| {
                                                if idx < 0x1_0000 {
                                                    (idx + 1).checked_mul(stride)?.checked_add(off)
                                                } else {
                                                    None
                                                }
                                            })
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    }
                                } else if let Some((is_vec, sz)) = scalar_or_vec_bytes(ty) {
                                    let valid_wc = wc == 5 || (is_vec && wc == 6);
                                    if valid_wc {
                                        off.checked_add(sz)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(end) = bound_end {
                        ubos[ubo_idx].max_end = ubos[ubo_idx].max_end.max(end);
                        ubos[ubo_idx].seen_access = true;
                        access_ptrs.push((words[i + 2], ubo_idx));
                    } else {
                        ubos[ubo_idx].unbounded = true;
                    }
                } else if let Some(idx) = find_tracked(base, &ubos, &access_ptrs) {
                    ubos[idx].unbounded = true;
                }
            }
            SPV_OP_LOAD if wc >= 4 => {
                // Direct load of a whole UBO variable (`var_id`) is unbounded; loading an access-chain ptr is fine.
                if let Some(idx) = ubos.iter().position(|u| u.var_id == words[i + 3]) {
                    ubos[idx].unbounded = true;
                }
            }
            SPV_OP_STORE | SPV_OP_RETURN_VALUE => {
                if wc >= 2 {
                    mark_any_tracked(&words[i + 1..i + 2], &mut ubos, &access_ptrs);
                }
            }
            SPV_OP_COPY_MEMORY | SPV_OP_COPY_MEMORY_SIZED => {
                if wc >= 3 {
                    mark_any_tracked(&words[i + 1..i + 3], &mut ubos, &access_ptrs);
                }
            }
            SPV_OP_PTR_ACCESS_CHAIN
            | SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN
            | SPV_OP_COPY_OBJECT
            | SPV_OP_CONVERT_PTR_TO_U
            | SPV_OP_PTR_CAST_TO_GENERIC
            | SPV_OP_GENERIC_CAST_TO_PTR
            | SPV_OP_GENERIC_CAST_TO_PTR_EXPLICIT
            | SPV_OP_BITCAST
            | SPV_OP_ARRAY_LENGTH
            | 227..=238
            | 401..=403 => {
                if wc >= 4 {
                    mark_any_tracked(&words[i + 3..i + wc], &mut ubos, &access_ptrs);
                }
            }
            SPV_OP_FUNCTION_CALL | SPV_OP_PHI | SPV_OP_SELECT => {
                if wc >= 4 {
                    mark_any_tracked(&words[i + 3..i + wc], &mut ubos, &access_ptrs);
                }
            }
            SPV_OP_EXT_INST => {
                if wc >= 6 {
                    mark_any_tracked(&words[i + 5..i + wc], &mut ubos, &access_ptrs);
                }
            }
            _ => {}
        }
        i += wc;
    }

    let mut out = Vec::new();
    for u in ubos {
        if u.seen_access && !u.unbounded && u.max_end > 0 {
            let aligned = u.max_end.div_ceil(16) * 16;
            out.push((u.set, u.binding, aligned));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn emit_op(out: &mut Vec<u32>, op: u16, operands: &[u32]) {
        let wc = (operands.len() + 1) as u32;
        out.push((wc << 16) | u32::from(op));
        out.extend_from_slice(operands);
    }

    fn header_module(body_start_fn: impl FnOnce(&mut Vec<u32>)) -> Vec<u32> {
        let mut w = vec![SPV_MAGIC, 0x0001_0000, 0, 64, 0];
        // Decorate UBO 0 (%18): set=0, binding=0; UBO 1 (%21): set=0, binding=1
        emit_op(&mut w, SPV_OP_DECORATE, &[18, SPV_DECORATION_DESCRIPTOR_SET, 0]);
        emit_op(&mut w, SPV_OP_DECORATE, &[18, SPV_DECORATION_BINDING, 0]);
        emit_op(&mut w, SPV_OP_DECORATE, &[21, SPV_DECORATION_DESCRIPTOR_SET, 0]);
        emit_op(&mut w, SPV_OP_DECORATE, &[21, SPV_DECORATION_BINDING, 1]);
        // ArrayStride 16 on %12, Block on %13, MemberOffset 0 on %13.0
        emit_op(&mut w, SPV_OP_DECORATE, &[12, SPV_DECORATION_ARRAY_STRIDE, 16]);
        emit_op(&mut w, SPV_OP_DECORATE, &[13, SPV_DECORATION_BLOCK]);
        emit_op(&mut w, SPV_OP_MEMBER_DECORATE, &[13, 0, SPV_DECORATION_OFFSET, 0]);
        // Types: 1=void, 2=fn(), 3=f32, 4=v4f32, 5=i32, 6=ptr_fn_i32
        emit_op(&mut w, 19, &[1]); // OpTypeVoid
        emit_op(&mut w, 33, &[2, 1]); // OpTypeFunction
        emit_op(&mut w, SPV_OP_TYPE_FLOAT, &[3, 32]);
        emit_op(&mut w, SPV_OP_TYPE_VECTOR, &[4, 3, 4]);
        emit_op(&mut w, SPV_OP_TYPE_INT, &[5, 32, 1]);
        // Constants: 10=4096, 11=0, 14=5, 15=-1(0xffff_ffff), 16=dynamic_i32_var_val(loaded below)
        emit_op(&mut w, SPV_OP_CONSTANT, &[5, 10, 4096]);
        emit_op(&mut w, SPV_OP_CONSTANT, &[5, 11, 0]);
        emit_op(&mut w, SPV_OP_TYPE_ARRAY, &[12, 4, 10]); // vec4[4096]
        emit_op(&mut w, SPV_OP_TYPE_STRUCT, &[13, 12]);
        emit_op(&mut w, SPV_OP_CONSTANT, &[5, 14, 5]);
        emit_op(&mut w, SPV_OP_CONSTANT, &[5, 15, 0xFFFF_FFFF]);
        // Pointer types: 17=ptr(Uniform, struct), 19=ptr(Uniform, f32), 20=ptr(Uniform, vec4), 22=ptr(Function, i32)
        emit_op(&mut w, SPV_OP_TYPE_POINTER, &[17, SPV_SC_UNIFORM, 13]);
        emit_op(&mut w, SPV_OP_TYPE_POINTER, &[19, SPV_SC_UNIFORM, 3]);
        emit_op(&mut w, SPV_OP_TYPE_POINTER, &[20, SPV_SC_UNIFORM, 4]);
        emit_op(&mut w, SPV_OP_TYPE_POINTER, &[22, 7, 5]);
        // UBO vars: 18 (set 0 bind 0), 21 (set 0 bind 1)
        emit_op(&mut w, SPV_OP_VARIABLE, &[17, 18, SPV_SC_UNIFORM]);
        emit_op(&mut w, SPV_OP_VARIABLE, &[17, 21, SPV_SC_UNIFORM]);
        // Function
        emit_op(&mut w, SPV_OP_FUNCTION, &[1, 30, 0, 2]);
        emit_op(&mut w, 248, &[31]); // OpLabel
        body_start_fn(&mut w);
        emit_op(&mut w, 253, &[]); // OpReturn
        emit_op(&mut w, 56, &[]); // OpFunctionEnd
        w
    }

    #[test]
    fn ubo_bounds_static_reads_bound_max_offset() {
        let spv = header_module(|w| {
            // UBO 0 (%18): read vec4 index 0 and f32 comp of index 5 -> 6 * 16 = 96 bytes
            emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 40, 18, 11, 11]);
            emit_op(w, SPV_OP_LOAD, &[4, 41, 40]);
            emit_op(w, SPV_OP_ACCESS_CHAIN, &[19, 42, 18, 11, 14, 11]);
            emit_op(w, SPV_OP_LOAD, &[3, 43, 42]);
            // UBO 1 (%21): dynamic index from local var %44 -> must NOT appear in output
            emit_op(w, SPV_OP_VARIABLE, &[22, 44, 7]);
            emit_op(w, SPV_OP_LOAD, &[5, 45, 44]);
            emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 46, 21, 11, 45]);
            emit_op(w, SPV_OP_LOAD, &[4, 47, 46]);
        });
        assert_eq!(analyze_ubo_read_bounds(&spv), vec![(0, 0, 96)]);
    }

    #[test]
    fn ubo_bounds_rejects_negative_const_and_escaping_ptr() {
        let spv = header_module(|w| {
            // UBO 0 (%18): negative constant index 0xffff_ffff -> unbounded
            emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 40, 18, 11, 15]);
            emit_op(w, SPV_OP_LOAD, &[4, 41, 40]);
            // UBO 1 (%21): valid static access chain, but passed to OpFunctionCall -> unbounded
            emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 42, 21, 11, 14]);
            emit_op(w, SPV_OP_FUNCTION_CALL, &[1, 43, 30, 42]);
        });
        assert!(analyze_ubo_read_bounds(&spv).is_empty());
    }
}
