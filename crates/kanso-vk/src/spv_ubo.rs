//! Conservative static SPIR-V UBO read-bound analyzer.

use alloc::vec::Vec;

use crate::spv::{
    SPV_DECORATION_ARRAY_STRIDE, SPV_DECORATION_BINDING, SPV_DECORATION_BLOCK, SPV_DECORATION_DESCRIPTOR_SET,
    SPV_DECORATION_OFFSET, SPV_MAGIC, SPV_OP_ACCESS_CHAIN, SPV_OP_ARRAY_LENGTH, SPV_OP_BITCAST, SPV_OP_CONSTANT,
    SPV_OP_CONSTANT_NULL, SPV_OP_CONVERT_PTR_TO_U, SPV_OP_COPY_MEMORY, SPV_OP_COPY_MEMORY_SIZED, SPV_OP_COPY_OBJECT,
    SPV_OP_DECORATE, SPV_OP_EXT_INST, SPV_OP_FUNCTION, SPV_OP_FUNCTION_CALL, SPV_OP_GENERIC_CAST_TO_PTR,
    SPV_OP_GENERIC_CAST_TO_PTR_EXPLICIT, SPV_OP_IN_BOUNDS_ACCESS_CHAIN, SPV_OP_IN_BOUNDS_PTR_ACCESS_CHAIN, SPV_OP_LOAD,
    SPV_OP_MEMBER_DECORATE, SPV_OP_PHI, SPV_OP_PTR_ACCESS_CHAIN, SPV_OP_PTR_CAST_TO_GENERIC, SPV_OP_RETURN_VALUE,
    SPV_OP_SELECT, SPV_OP_STORE, SPV_OP_TYPE_ARRAY, SPV_OP_TYPE_BOOL, SPV_OP_TYPE_FLOAT, SPV_OP_TYPE_INT,
    SPV_OP_TYPE_POINTER, SPV_OP_TYPE_STRUCT, SPV_OP_TYPE_VECTOR, SPV_OP_U_LESS_THAN, SPV_OP_VARIABLE, SPV_SC_UNIFORM,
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

/// Clamps dynamic array and vector indices on `Uniform` (`Block`-decorated) UBO `OpAccessChain`
/// and `OpInBoundsAccessChain` instructions to valid element bounds and `< 65536` byte offsets
/// using unsigned `OpULessThan` + `OpSelect`.
///
/// Negative signed indices wrap above the unsigned upper bound and are clamped alongside positive
/// out-of-range indices, preventing GPU fault `channel error 0xd` on NVK hardware constant-buffer loads.
/// Returns the number of clamped index operands.
pub fn clamp_ubo_dynamic_indices(words: &mut Vec<u32>) -> u32 {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return 0;
    }
    let mut bound = words[3];
    if bound == 0 || bound > (1 << 22) {
        return 0;
    }

    let mut bool_ty: Option<u32> = None;
    let mut int32_tys: Vec<u32> = Vec::new();
    let mut vec_tys: Vec<(u32, u32, u32)> = Vec::new();
    let mut array_tys: Vec<(u32, u32, u32)> = Vec::new();
    let mut struct_tys: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut ptr_tys: Vec<(u32, u32)> = Vec::new();
    let mut block_structs: Vec<u32> = Vec::new();
    let mut array_strides: Vec<(u32, u32)> = Vec::new();
    let mut int_consts: Vec<(u32, u32, u32)> = Vec::new();
    let mut raw_consts: Vec<(u32, u32, u32)> = Vec::new();
    let mut raw_vars: Vec<(u32, u32)> = Vec::new();

    let mut i = 5usize;
    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            return 0;
        }
        if op == SPV_OP_FUNCTION {
            break;
        }
        match op {
            SPV_OP_DECORATE => {
                if wc == 3 && words[i + 2] == SPV_DECORATION_BLOCK {
                    block_structs.push(words[i + 1]);
                } else if wc == 4 && words[i + 2] == SPV_DECORATION_ARRAY_STRIDE {
                    array_strides.push((words[i + 1], words[i + 3]));
                }
            }
            SPV_OP_TYPE_BOOL if wc >= 2 => {
                if bool_ty.is_none() {
                    bool_ty = Some(words[i + 1]);
                }
            }
            SPV_OP_TYPE_INT if wc >= 4 && words[i + 2] == 32 => {
                int32_tys.push(words[i + 1]);
            }
            SPV_OP_TYPE_VECTOR if wc >= 4 => {
                vec_tys.push((words[i + 1], words[i + 2], words[i + 3]));
            }
            SPV_OP_TYPE_ARRAY if wc >= 4 => {
                array_tys.push((words[i + 1], words[i + 2], words[i + 3]));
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

    let first_func_idx = i;
    if first_func_idx >= words.len() {
        return 0;
    }

    let mut ubo_ptrs: Vec<(u32, u32)> = Vec::new();
    for &(var_id, ptr_ty) in &raw_vars {
        let Some(&(_, pointee_ty)) = ptr_tys.iter().find(|&&(pid, _)| pid == ptr_ty) else { continue };
        if block_structs.contains(&pointee_ty) {
            ubo_ptrs.push((var_id, pointee_ty));
        }
    }
    if ubo_ptrs.is_empty() || int32_tys.is_empty() {
        return 0;
    }

    let mut val_int_ty = alloc::vec![0u32; bound as usize];
    for (cid, ty_id, val) in raw_consts {
        if int32_tys.contains(&ty_id) {
            int_consts.push((cid, ty_id, val));
            if (cid as usize) < val_int_ty.len() {
                val_int_ty[cid as usize] = ty_id;
            }
        }
    }
    let const_val = |id: u32| -> Option<u32> { int_consts.iter().find(|&&(cid, _, _)| cid == id).map(|&(_, _, v)| v) };

    struct PendingClamp {
        insn_word_idx: usize,
        op_pos: usize,
        idx_id: u32,
        idx_ty: u32,
        max_idx: u32,
    }
    let mut clamps: Vec<PendingClamp> = Vec::new();

    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            return 0;
        }
        if op != SPV_OP_FUNCTION && wc >= 3 && int32_tys.contains(&words[i + 1]) {
            let res_id = words[i + 2] as usize;
            if res_id < val_int_ty.len() {
                val_int_ty[res_id] = words[i + 1];
            }
        }
        match op {
            SPV_OP_COPY_OBJECT if wc >= 4 => {
                if let Some(&(_, ty)) = ubo_ptrs.iter().find(|&&(pid, _)| pid == words[i + 3]) {
                    ubo_ptrs.push((words[i + 2], ty));
                }
            }
            SPV_OP_ACCESS_CHAIN | SPV_OP_IN_BOUNDS_ACCESS_CHAIN if wc >= 4 => {
                let base = words[i + 3];
                if let Some(&(_, mut cur_ty)) = ubo_ptrs.iter().find(|&&(pid, _)| pid == base) {
                    for k in 4..wc {
                        let idx_id = words[i + k];
                        if let Some((_, members)) = struct_tys.iter().find(|&&(sid, _)| sid == cur_ty) {
                            let Some(member_idx) = const_val(idx_id) else {
                                cur_ty = 0;
                                break;
                            };
                            let Some(&next_ty) = members.get(member_idx as usize) else {
                                cur_ty = 0;
                                break;
                            };
                            cur_ty = next_ty;
                        } else if let Some(&(_, elem_ty, len_const_id)) =
                            array_tys.iter().find(|&&(aid, _, _)| aid == cur_ty)
                        {
                            if let Some(array_len) = const_val(len_const_id) {
                                if array_len > 0 && const_val(idx_id).is_none() {
                                    let idx_ty = val_int_ty.get(idx_id as usize).copied().unwrap_or(0);
                                    if idx_ty != 0 {
                                        let mut max_idx = array_len - 1;
                                        if let Some(&(_, stride)) =
                                            array_strides.iter().find(|&&(aid, _)| aid == cur_ty)
                                        {
                                            if stride > 0 {
                                                let max_hw = 65536u32.saturating_sub(stride) / stride;
                                                max_idx = max_idx.min(max_hw);
                                            }
                                        }
                                        clamps.push(PendingClamp {
                                            insn_word_idx: i,
                                            op_pos: k,
                                            idx_id,
                                            idx_ty,
                                            max_idx,
                                        });
                                    }
                                }
                            }
                            cur_ty = elem_ty;
                        } else if let Some(&(_, elem_ty, comp_count)) =
                            vec_tys.iter().find(|&&(vid, _, _)| vid == cur_ty)
                        {
                            if comp_count > 0 && const_val(idx_id).is_none() {
                                let idx_ty = val_int_ty.get(idx_id as usize).copied().unwrap_or(0);
                                if idx_ty != 0 {
                                    clamps.push(PendingClamp {
                                        insn_word_idx: i,
                                        op_pos: k,
                                        idx_id,
                                        idx_ty,
                                        max_idx: comp_count - 1,
                                    });
                                }
                            }
                            cur_ty = elem_ty;
                        } else {
                            cur_ty = 0;
                            break;
                        }
                    }
                    if cur_ty != 0 {
                        ubo_ptrs.push((words[i + 2], cur_ty));
                    }
                }
            }
            _ => {}
        }
        i += wc;
    }

    if clamps.is_empty() {
        return 0;
    }

    let mut extra_globals: Vec<u32> = Vec::new();
    let bool_id = match bool_ty {
        Some(id) => id,
        None => {
            let id = bound;
            bound += 1;
            extra_globals.push((2 << 16) | u32::from(SPV_OP_TYPE_BOOL));
            extra_globals.push(id);
            id
        }
    };

    let mut max_consts: Vec<(u32, u32, u32)> = Vec::new();
    for c in &clamps {
        if max_consts.iter().any(|&(ty, val, _)| ty == c.idx_ty && val == c.max_idx) {
            continue;
        }
        let cid = if let Some(&(existing_id, _, _)) =
            int_consts.iter().find(|&&(_, ty, val)| ty == c.idx_ty && val == c.max_idx)
        {
            existing_id
        } else {
            let id = bound;
            bound += 1;
            extra_globals.push((4 << 16) | u32::from(SPV_OP_CONSTANT));
            extra_globals.push(c.idx_ty);
            extra_globals.push(id);
            extra_globals.push(c.max_idx);
            id
        };
        max_consts.push((c.idx_ty, c.max_idx, cid));
    }

    let mut out = Vec::with_capacity(words.len() + extra_globals.len() + clamps.len() * 11);
    out.extend_from_slice(&words[..first_func_idx]);
    out.extend_from_slice(&extra_globals);

    let mut pos = first_func_idx;
    let mut c_idx = 0usize;
    while pos < words.len() {
        let hdr = words[pos];
        let wc = (hdr >> 16) as usize;
        if c_idx < clamps.len() && clamps[c_idx].insn_word_idx == pos {
            let mut patched = words[pos..pos + wc].to_vec();
            while c_idx < clamps.len() && clamps[c_idx].insn_word_idx == pos {
                let c = &clamps[c_idx];
                let Some(&(_, _, max_const_id)) =
                    max_consts.iter().find(|&&(ty, val, _)| ty == c.idx_ty && val == c.max_idx)
                else {
                    c_idx += 1;
                    continue;
                };
                let cond_id = bound;
                bound += 1;
                let clamped_id = bound;
                bound += 1;
                out.push((5 << 16) | u32::from(SPV_OP_U_LESS_THAN));
                out.push(bool_id);
                out.push(cond_id);
                out.push(c.idx_id);
                out.push(max_const_id);
                out.push((6 << 16) | u32::from(SPV_OP_SELECT));
                out.push(c.idx_ty);
                out.push(clamped_id);
                out.push(cond_id);
                out.push(c.idx_id);
                out.push(max_const_id);
                patched[c.op_pos] = clamped_id;
                c_idx += 1;
            }
            out.extend_from_slice(&patched);
        } else {
            out.extend_from_slice(&words[pos..pos + wc]);
        }
        pos += wc;
    }

    out[3] = bound;
    *words = out;
    clamps.len() as u32
}
