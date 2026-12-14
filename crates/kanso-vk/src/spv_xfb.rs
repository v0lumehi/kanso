//! NVN1 Transform Feedback control-header parser and SPIR-V `Xfb` injector.
//!
//! Reads the stream-out (Transform Feedback) varying layout embedded in Switch 1 NVN1 shader
//! control sections (`nxb-shader/src/job.rs:tf_layout` format) and patches translated vertex
//! SPIR-V modules with `OpCapability TransformFeedback`, `OpExecutionMode ... Xfb`, and
//! `XfbBuffer` / `XfbStride` / `Offset` decorations for hardware `VK_EXT_transform_feedback`.

use alloc::vec;
use alloc::vec::Vec;

use crate::spv::{
    SPV_EXEC_VERTEX, SPV_MAGIC, SPV_OP_CONSTANT_NULL, SPV_OP_DECORATE, SPV_OP_ENTRY_POINT, SPV_OP_FUNCTION,
    SPV_OP_LOAD, SPV_OP_STORE, SPV_OP_TYPE_FLOAT, SPV_OP_TYPE_INT, SPV_OP_TYPE_POINTER, SPV_OP_TYPE_VECTOR,
    SPV_OP_VARIABLE,
};

const OP_CAPABILITY: u16 = 17;
const OP_EXECUTION_MODE: u16 = 16;
const OP_EXECUTION_MODE_ID: u16 = 331;
const OP_EXTENSION: u16 = 10;
const OP_EXT_INST_IMPORT: u16 = 11;
const OP_MEMORY_MODEL: u16 = 14;
const OP_STRING: u16 = 7;
const OP_SOURCE_CONTINUED: u16 = 2;
const OP_SOURCE: u16 = 3;
const OP_SOURCE_EXTENSION: u16 = 4;
const OP_NAME: u16 = 5;
const OP_MEMBER_NAME: u16 = 6;
const OP_MODULE_PROCESSED: u16 = 330;
const OP_MEMBER_DECORATE: u16 = 72;
const OP_DECORATION_GROUP: u16 = 73;
const OP_GROUP_DECORATE: u16 = 74;
const OP_GROUP_MEMBER_DECORATE: u16 = 75;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u16 = 5632;
const OP_MEMBER_DECORATE_STRING: u16 = 5633;
const OP_FUNCTION_END: u16 = 56;
const OP_VECTOR_SHUFFLE: u16 = 79;
const OP_COMPOSITE_EXTRACT: u16 = 81;
const OP_RETURN: u16 = 253;

const SC_OUTPUT: u32 = 3;
const CAP_TRANSFORM_FEEDBACK: u32 = 53;
const EXEC_MODE_XFB: u32 = 11;

const DEC_BUILT_IN: u32 = 11;
const DEC_LOCATION: u32 = 30;
const DEC_COMPONENT: u32 = 31;
const DEC_OFFSET: u32 = 35;
const DEC_XFB_BUFFER: u32 = 36;
const DEC_XFB_STRIDE: u32 = 37;

const MAX_ID_BOUND: u32 = 1 << 22;

/// Transform Feedback varying layout for one XFB buffer (`0..4`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TfBufferLayout {
    pub stride: u16,
    pub count: u8,
    pub locs: [u8; 32],
    pub sizes: [u8; 32],
}

/// Transform Feedback layout parsed from an NVN1 vertex shader control header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TfLayout {
    pub buffers: [TfBufferLayout; 4],
}

impl TfLayout {
    /// Returns `1 + highest buffer index` with `stride > 0`, or `0` if empty.
    pub fn max_buffer_count(&self) -> usize {
        self.buffers.iter().enumerate().rev().find(|(_, b)| b.stride > 0).map_or(0, |(i, _)| i + 1)
    }
}

/// Parses the Transform Feedback layout from an NVN1 control section (`>= 0x700` bytes).
///
/// Matches `nxb-shader/src/job.rs:tf_layout`: strides live at `+0x6dc`, varying counts at
/// `+0x6e8`, user output locations (`0x20 + loc`) at `+0x0dc + 0x80*b`, and component counts
/// (`1..=4`) at `+0x4dc + 0x80*b`.
pub fn parse_nvn1_tf_layout(ctl: &[u8]) -> Option<TfLayout> {
    if ctl.len() < 0x700 {
        return None;
    }
    // Reject NVN2 control headers (`0x9876_1234`, version `0xc9`).
    if ctl[..4] == [0x34, 0x12, 0x76, 0x98] && ctl[4..8] == [0xc9, 0, 0, 0] {
        return None;
    }

    let mut strides = [0u16; 4];
    for (b, s) in strides.iter_mut().enumerate() {
        *s = u16::from_le_bytes([ctl[0x6dc + 2 * b], ctl[0x6dc + 2 * b + 1]]);
    }
    if strides.iter().all(|&s| s == 0) {
        return None;
    }

    let mut layout = TfLayout::default();
    for (b, &stride) in strides.iter().enumerate() {
        if stride == 0 {
            continue;
        }
        let count = ctl[0x6e8 + b];
        if !(1..=32).contains(&count) {
            return None;
        }
        let mut buf = TfBufferLayout { stride, count, locs: [0; 32], sizes: [0; 32] };
        let mut sum = 0u32;
        for k in 0..usize::from(count) {
            let raw_loc = ctl[0x0dc + 0x80 * b + k];
            let sz = ctl[0x4dc + 0x80 * b + k];
            if !(0x20..0x40).contains(&raw_loc) || !(1..=4).contains(&sz) {
                return None;
            }
            buf.locs[k] = raw_loc - 0x20;
            buf.sizes[k] = sz;
            sum += u32::from(sz);
        }
        if u32::from(stride) != 4 * sum {
            return None;
        }
        layout.buffers[b] = buf;
    }

    Some(layout)
}

#[derive(Clone, Copy, Default)]
struct OutputVarInfo {
    var_id: u32,
    val_ty: u32,
    scalar_ty: u32,
    comp_count: u8,
    has_location: bool,
    location: u8,
    has_component: bool,
    has_builtin: bool,
    xfb_bound: bool,
}

enum CopyKind {
    LoadExtractStore { orig_var: u32, orig_ty: u32, orig_n: u8, scalar_ty: u32, xfb_var: u32, dst_ty: u32, dst_n: u8 },
    StoreNull { xfb_var: u32, const_id: u32 },
}

#[inline]
fn inst_word(op: u16, wc: usize) -> u32 {
    ((wc as u32) << 16) | u32::from(op)
}

#[inline]
fn is_debug_op(op: u16) -> bool {
    matches!(
        op,
        OP_SOURCE_CONTINUED
            | OP_SOURCE
            | OP_SOURCE_EXTENSION
            | OP_NAME
            | OP_MEMBER_NAME
            | OP_STRING
            | OP_MODULE_PROCESSED
    )
}

#[inline]
fn is_annotation_op(op: u16) -> bool {
    op == SPV_OP_DECORATE
        || op == OP_MEMBER_DECORATE
        || op == OP_DECORATION_GROUP
        || op == OP_GROUP_DECORATE
        || op == OP_GROUP_MEMBER_DECORATE
        || u32::from(op) == OP_DECORATE_ID
        || op == OP_DECORATE_STRING
        || op == OP_MEMBER_DECORATE_STRING
}

/// Patches a Vertex SPIR-V module in place to emit hardware `VK_EXT_transform_feedback` outputs
/// matching `tf`. Returns `false` if the module is malformed or cannot be patched cleanly.
pub fn inject_transform_feedback(words: &mut Vec<u32>, tf: &TfLayout) -> bool {
    if tf.max_buffer_count() == 0 || words.len() < 5 || words[0] != SPV_MAGIC {
        return false;
    }
    let bound = words[3];
    if bound == 0 || bound > MAX_ID_BOUND {
        return false;
    }

    // Track single Vertex entry point & SPIR-V section boundaries up to the first OpFunction.
    let mut entry_pos: Option<usize> = None;
    let mut entry_id: Option<u32> = None;
    let mut interface_ids: Vec<u32> = Vec::new();
    let mut has_xfb_cap = false;
    let mut has_xfb_mode = false;

    let mut last_cap_end = 5usize;
    let mut last_entry_end = 5usize;
    let mut last_exec_end: Option<usize> = None;
    let mut last_annot_end: Option<usize> = None;
    let mut first_type_start: Option<usize> = None;
    let mut first_fn_start: Option<usize> = None;

    let bound_len = bound as usize;
    let mut f32_ty: Option<u32> = None;
    let mut is_scalar32 = vec![false; bound_len];
    let mut vec_types: Vec<(u32, u32, u8)> = Vec::new(); // (vec_ty, scalar_ty, count)
    let mut out_ptr_types: Vec<(u32, u32)> = Vec::new(); // (ptr_ty, pointee_ty)
    let mut null_consts: Vec<(u32, u32)> = Vec::new(); // (ty_id, const_id)
    let mut vars: Vec<OutputVarInfo> = Vec::new();
    let mut loc_map: Vec<(u32, u8)> = Vec::new();
    let mut builtin_ids: Vec<u32> = Vec::new();
    let mut comp_nonzero_ids: Vec<u32> = Vec::new();

    let mut pos = 5usize;
    while pos < words.len() {
        let w0 = words[pos];
        let wc = (w0 >> 16) as usize;
        let op = (w0 & 0xffff) as u16;
        if wc == 0 || pos + wc > words.len() {
            return false;
        }
        if op == SPV_OP_FUNCTION {
            first_fn_start = Some(pos);
            break;
        }
        let end = pos + wc;
        match op {
            OP_CAPABILITY if wc == 2 => {
                last_cap_end = end;
                last_entry_end = last_entry_end.max(end);
                if words[pos + 1] == CAP_TRANSFORM_FEEDBACK {
                    has_xfb_cap = true;
                }
            }
            OP_EXTENSION | OP_EXT_INST_IMPORT | OP_MEMORY_MODEL => {
                last_entry_end = last_entry_end.max(end);
            }
            SPV_OP_ENTRY_POINT if wc >= 4 => {
                last_entry_end = end;
                if words[pos + 1] == SPV_EXEC_VERTEX {
                    if entry_id.is_some() {
                        return false;
                    }
                    entry_pos = Some(pos);
                    entry_id = Some(words[pos + 2]);
                    let mut j = pos + 3;
                    while j < end {
                        let has_nul = words[j].to_le_bytes().contains(&0);
                        j += 1;
                        if has_nul {
                            break;
                        }
                    }
                    interface_ids.extend_from_slice(&words[j..end]);
                }
            }
            OP_EXECUTION_MODE | OP_EXECUTION_MODE_ID if wc >= 3 => {
                last_exec_end = Some(end);
                if Some(words[pos + 1]) == entry_id && words[pos + 2] == EXEC_MODE_XFB {
                    has_xfb_mode = true;
                }
            }
            _ if is_debug_op(op) => {
                last_annot_end = Some(end);
            }
            _ if is_annotation_op(op) => {
                last_annot_end = Some(end);
                if op == SPV_OP_DECORATE && wc >= 3 {
                    let target = words[pos + 1];
                    match words[pos + 2] {
                        DEC_LOCATION if wc >= 4 => {
                            if let Ok(loc) = u8::try_from(words[pos + 3]) {
                                loc_map.push((target, loc));
                            }
                        }
                        DEC_BUILT_IN => builtin_ids.push(target),
                        DEC_COMPONENT if wc >= 4 && words[pos + 3] != 0 => comp_nonzero_ids.push(target),
                        _ => {}
                    }
                }
            }
            SPV_OP_TYPE_FLOAT if wc >= 3 => {
                first_type_start.get_or_insert(pos);
                let tid = words[pos + 1];
                if words[pos + 2] == 32 && (tid as usize) < bound_len {
                    is_scalar32[tid as usize] = true;
                    f32_ty.get_or_insert(tid);
                }
            }
            SPV_OP_TYPE_INT if wc >= 4 => {
                first_type_start.get_or_insert(pos);
                let tid = words[pos + 1];
                if words[pos + 2] == 32 && (tid as usize) < bound_len {
                    is_scalar32[tid as usize] = true;
                }
            }
            SPV_OP_TYPE_VECTOR if wc == 4 => {
                first_type_start.get_or_insert(pos);
                let vec_id = words[pos + 1];
                let elem_id = words[pos + 2];
                let cnt = words[pos + 3];
                if (2..=4).contains(&cnt) {
                    vec_types.push((vec_id, elem_id, cnt as u8));
                }
            }
            SPV_OP_TYPE_POINTER if wc == 4 => {
                first_type_start.get_or_insert(pos);
                if words[pos + 2] == SC_OUTPUT {
                    out_ptr_types.push((words[pos + 1], words[pos + 3]));
                }
            }
            SPV_OP_CONSTANT_NULL if wc == 3 => {
                first_type_start.get_or_insert(pos);
                null_consts.push((words[pos + 1], words[pos + 2]));
            }
            SPV_OP_VARIABLE if wc >= 4 => {
                first_type_start.get_or_insert(pos);
                if words[pos + 3] == SC_OUTPUT {
                    let ptr_ty = words[pos + 1];
                    let var_id = words[pos + 2];
                    if interface_ids.contains(&var_id) {
                        if let Some(&(_, val_ty)) = out_ptr_types.iter().find(|&&(p, _)| p == ptr_ty) {
                            let (scalar_ty, comp_count) =
                                if (val_ty as usize) < bound_len && is_scalar32[val_ty as usize] {
                                    (val_ty, 1)
                                } else if let Some(&(_, elem, cnt)) = vec_types.iter().find(|&&(v, _, _)| v == val_ty) {
                                    if (elem as usize) < bound_len && is_scalar32[elem as usize] {
                                        (elem, cnt)
                                    } else {
                                        (0, 0)
                                    }
                                } else {
                                    (0, 0)
                                };
                            let loc = loc_map.iter().find(|&&(id, _)| id == var_id).map(|&(_, l)| l);
                            vars.push(OutputVarInfo {
                                var_id,
                                val_ty,
                                scalar_ty,
                                comp_count,
                                has_location: loc.is_some(),
                                location: loc.unwrap_or(0),
                                has_component: comp_nonzero_ids.contains(&var_id),
                                has_builtin: builtin_ids.contains(&var_id),
                                xfb_bound: false,
                            });
                        }
                    }
                }
            }
            _ => {
                first_type_start.get_or_insert(pos);
            }
        }
        pos = end;
    }

    let (Some(entry_pos), Some(entry_id), Some(first_fn_start)) = (entry_pos, entry_id, first_fn_start) else {
        return false;
    };

    let mut used_locs = 0u32;
    for v in &vars {
        if !v.has_builtin && v.has_location && v.location < 32 {
            used_locs |= 1u32 << v.location;
        }
    }

    let mut next_id = bound;
    let mut alloc_id = || -> u32 {
        let id = next_id;
        next_id += 1;
        id
    };

    let mut new_decs: Vec<u32> = Vec::new();
    let mut new_types_vars: Vec<u32> = Vec::new();
    let mut new_iface_vars: Vec<u32> = Vec::new();
    let mut copies: Vec<CopyKind> = Vec::new();

    let mut ensure_f32 = |new_tv: &mut Vec<u32>, alloc: &mut dyn FnMut() -> u32| -> u32 {
        if let Some(id) = f32_ty {
            return id;
        }
        let id = alloc();
        new_tv.extend_from_slice(&[inst_word(SPV_OP_TYPE_FLOAT, 3), id, 32]);
        f32_ty = Some(id);
        id
    };

    let mut ensure_val_ty =
        |scalar_ty: u32, comp_count: u8, new_tv: &mut Vec<u32>, alloc: &mut dyn FnMut() -> u32| -> u32 {
            if comp_count == 1 {
                return scalar_ty;
            }
            if let Some(&(vid, _, _)) = vec_types.iter().find(|&&(_, e, c)| e == scalar_ty && c == comp_count) {
                return vid;
            }
            let vid = alloc();
            new_tv.extend_from_slice(&[inst_word(SPV_OP_TYPE_VECTOR, 4), vid, scalar_ty, u32::from(comp_count)]);
            vec_types.push((vid, scalar_ty, comp_count));
            vid
        };

    let mut ensure_out_ptr_ty = |val_ty: u32, new_tv: &mut Vec<u32>, alloc: &mut dyn FnMut() -> u32| -> u32 {
        if let Some(&(pid, _)) = out_ptr_types.iter().find(|&&(_, pt)| pt == val_ty) {
            return pid;
        }
        let pid = alloc();
        new_tv.extend_from_slice(&[inst_word(SPV_OP_TYPE_POINTER, 4), pid, SC_OUTPUT, val_ty]);
        out_ptr_types.push((pid, val_ty));
        pid
    };

    let mut ensure_null_const = |val_ty: u32, new_tv: &mut Vec<u32>, alloc: &mut dyn FnMut() -> u32| -> u32 {
        if let Some(&(_, cid)) = null_consts.iter().find(|&&(ty, _)| ty == val_ty) {
            return cid;
        }
        let cid = alloc();
        new_tv.extend_from_slice(&[inst_word(SPV_OP_CONSTANT_NULL, 3), val_ty, cid]);
        null_consts.push((val_ty, cid));
        cid
    };

    for (b, buf) in tf.buffers.iter().enumerate() {
        if buf.stride == 0 {
            continue;
        }
        let mut offset = 0u32;
        for k in 0..usize::from(buf.count) {
            let loc = buf.locs[k];
            let n = buf.sizes[k];
            let orig_idx = vars.iter().position(|v| {
                !v.has_builtin && !v.has_component && v.has_location && v.location == loc && v.comp_count > 0
            });
            if let Some(idx) = orig_idx {
                if !vars[idx].xfb_bound && vars[idx].comp_count == n {
                    let var_id = vars[idx].var_id;
                    vars[idx].xfb_bound = true;
                    new_decs.extend_from_slice(&[inst_word(SPV_OP_DECORATE, 4), var_id, DEC_XFB_BUFFER, b as u32]);
                    new_decs.extend_from_slice(&[
                        inst_word(SPV_OP_DECORATE, 4),
                        var_id,
                        DEC_XFB_STRIDE,
                        u32::from(buf.stride),
                    ]);
                    new_decs.extend_from_slice(&[inst_word(SPV_OP_DECORATE, 4), var_id, DEC_OFFSET, offset]);
                    offset += u32::from(n) * 4;
                    continue;
                }
            }

            let Some(free_loc) = (0u8..32).find(|&l| (used_locs & (1u32 << l)) == 0) else {
                return false;
            };
            used_locs |= 1u32 << free_loc;

            let orig = orig_idx.map(|idx| vars[idx]);
            let scalar_ty = orig.map_or_else(|| ensure_f32(&mut new_types_vars, &mut alloc_id), |o| o.scalar_ty);
            let dst_ty = ensure_val_ty(scalar_ty, n, &mut new_types_vars, &mut alloc_id);
            let ptr_ty = ensure_out_ptr_ty(dst_ty, &mut new_types_vars, &mut alloc_id);
            let xfb_var = alloc_id();
            new_types_vars.extend_from_slice(&[inst_word(SPV_OP_VARIABLE, 4), ptr_ty, xfb_var, SC_OUTPUT]);
            new_iface_vars.push(xfb_var);

            new_decs.extend_from_slice(&[inst_word(SPV_OP_DECORATE, 4), xfb_var, DEC_LOCATION, u32::from(free_loc)]);
            new_decs.extend_from_slice(&[inst_word(SPV_OP_DECORATE, 4), xfb_var, DEC_XFB_BUFFER, b as u32]);
            new_decs.extend_from_slice(&[
                inst_word(SPV_OP_DECORATE, 4),
                xfb_var,
                DEC_XFB_STRIDE,
                u32::from(buf.stride),
            ]);
            new_decs.extend_from_slice(&[inst_word(SPV_OP_DECORATE, 4), xfb_var, DEC_OFFSET, offset]);

            match orig {
                Some(o) if o.comp_count >= n => copies.push(CopyKind::LoadExtractStore {
                    orig_var: o.var_id,
                    orig_ty: o.val_ty,
                    orig_n: o.comp_count,
                    scalar_ty,
                    xfb_var,
                    dst_ty,
                    dst_n: n,
                }),
                _ => {
                    let const_id = ensure_null_const(dst_ty, &mut new_types_vars, &mut alloc_id);
                    copies.push(CopyKind::StoreNull { xfb_var, const_id });
                }
            }

            offset += u32::from(n) * 4;
        }
    }

    // Build pre-function section, preserving strict SPIR-V §2.4 order.
    let exec_insert = last_exec_end.unwrap_or(last_entry_end);
    let annot_insert = last_annot_end.unwrap_or_else(|| first_type_start.unwrap_or(first_fn_start));

    let mut ret_positions: Vec<usize> = Vec::new();
    if !copies.is_empty() {
        let mut p = first_fn_start;
        let mut in_entry = false;
        while p < words.len() {
            let w0 = words[p];
            let wc = (w0 >> 16) as usize;
            let op = (w0 & 0xffff) as u16;
            if wc == 0 || p + wc > words.len() {
                return false;
            }
            match op {
                SPV_OP_FUNCTION if wc >= 5 => in_entry = words[p + 2] == entry_id,
                OP_FUNCTION_END => in_entry = false,
                OP_RETURN if in_entry => ret_positions.push(p),
                _ => {}
            }
            p += wc;
        }
        if ret_positions.is_empty() {
            return false;
        }
    }

    let mut out = Vec::with_capacity(words.len() + 64);

    // 1. Header + Capabilities
    out.extend_from_slice(&words[..last_cap_end]);
    let mut cursor = last_cap_end;
    if !has_xfb_cap {
        out.extend_from_slice(&[inst_word(OP_CAPABILITY, 2), CAP_TRANSFORM_FEEDBACK]);
    }

    // 2. EntryPoint (extend interface IDs if any companion XFB variables were added)
    let entry_wc = (words[entry_pos] >> 16) as usize;
    let entry_end = entry_pos + entry_wc;
    out.extend_from_slice(&words[cursor..entry_pos]);
    out.push(inst_word(SPV_OP_ENTRY_POINT, entry_wc + new_iface_vars.len()));
    out.extend_from_slice(&words[entry_pos + 1..entry_end]);
    out.extend_from_slice(&new_iface_vars);
    cursor = entry_end;

    // 3. ExecutionModes
    out.extend_from_slice(&words[cursor..exec_insert]);
    cursor = exec_insert;
    if !has_xfb_mode {
        out.extend_from_slice(&[inst_word(OP_EXECUTION_MODE, 3), entry_id, EXEC_MODE_XFB]);
    }

    // 4. Debug & Annotations
    out.extend_from_slice(&words[cursor..annot_insert]);
    cursor = annot_insert;
    out.extend_from_slice(&new_decs);

    // 5. Types, Constants, Global Variables
    out.extend_from_slice(&words[cursor..first_fn_start]);
    cursor = first_fn_start;
    out.extend_from_slice(&new_types_vars);

    // 6. Functions (inserting copy stores before each OpReturn in the Vertex entry function)
    for &rp in &ret_positions {
        out.extend_from_slice(&words[cursor..rp]);
        for c in &copies {
            match *c {
                CopyKind::LoadExtractStore { orig_var, orig_ty, orig_n, scalar_ty, xfb_var, dst_ty, dst_n } => {
                    let loaded = alloc_id();
                    out.extend_from_slice(&[inst_word(SPV_OP_LOAD, 4), orig_ty, loaded, orig_var]);
                    let val = if orig_n == dst_n {
                        loaded
                    } else if dst_n == 1 {
                        let ex = alloc_id();
                        out.extend_from_slice(&[inst_word(OP_COMPOSITE_EXTRACT, 5), scalar_ty, ex, loaded, 0]);
                        ex
                    } else {
                        let shuf = alloc_id();
                        out.extend_from_slice(&[
                            inst_word(OP_VECTOR_SHUFFLE, 5 + usize::from(dst_n)),
                            dst_ty,
                            shuf,
                            loaded,
                            loaded,
                        ]);
                        out.extend(0..u32::from(dst_n));
                        shuf
                    };
                    out.extend_from_slice(&[inst_word(SPV_OP_STORE, 3), xfb_var, val]);
                }
                CopyKind::StoreNull { xfb_var, const_id } => {
                    out.extend_from_slice(&[inst_word(SPV_OP_STORE, 3), xfb_var, const_id]);
                }
            }
        }
        cursor = rp;
    }
    out.extend_from_slice(&words[cursor..]);
    out[3] = next_id;
    *words = out;
    true
}
