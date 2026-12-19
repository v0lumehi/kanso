//! Rewrites Maxwell raw integer array-layer coordinates fed into Vulkan arrayed image samples.
//!
//! Maxwell `TEX` instructions take the array layer index as an integer bit pattern inside a float
//! register. Translators such as `nxkit` therefore emit `OpBitcast %float %uint_layer` or subnormal
//! float literals like `OpConstant %float 0x1p-149` (`0x0000_0001` = layer 1) as the array-layer
//! component of `OpImageSample*` coordinates on `sampler2DArray` / `samplerCubeArray`. Vulkan reads
//! those values as floating-point `~0.0`, forcing every object to sample layer 0 (e.g. MK8D samples
//! cubemap 0 and deferred diffuse layer 0 instead of specular layer 1 across 70 shaders).
//!
//! [`fix_array_layer_bitcasts`] inserts `OpConvertUToF` immediately before the coordinate's
//! `OpCompositeConstruct` (leaving any non-texture uses of the original `OpBitcast` intact) and
//! replaces subnormal constant layer coordinates (`1..=65535`) with true float constants (`1.0`,
//! `2.0`, ...).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::spv::{
    SPV_DIM_CUBE, SPV_MAGIC, SPV_OP_BITCAST, SPV_OP_CONSTANT, SPV_OP_FUNCTION, SPV_OP_LOAD, SPV_OP_TYPE_FLOAT,
    SPV_OP_TYPE_IMAGE, SPV_OP_TYPE_INT, SPV_OP_TYPE_SAMPLED_IMAGE,
};

const SPV_DIM_1D: u32 = 0;
const SPV_DIM_2D: u32 = 1;
const SPV_OP_COMPOSITE_CONSTRUCT: u16 = 80;
const SPV_OP_IMAGE_SAMPLE_FIRST: u16 = 87;
const SPV_OP_IMAGE_SAMPLE_LAST: u16 = 94;
const SPV_OP_CONVERT_U_TO_F: u16 = 112;

/// Returns the coordinate component index that holds the array layer for an arrayed `OpTypeImage`.
const fn layer_coord_index(dim: u32) -> Option<usize> {
    match dim {
        SPV_DIM_1D => Some(1),
        SPV_DIM_2D => Some(2),
        SPV_DIM_CUBE => Some(3),
        _ => None,
    }
}

/// Maximum integer layer index encoded as a subnormal `f32` constant bit pattern (`0x0000_0001..=0x0000_FFFF`).
const MAX_SUBNORMAL_LAYER_BITS: u32 = 65_535;

/// Patches arrayed `OpImageSample*` coordinates that pass raw `OpBitcast %float %uint` or subnormal
/// `f32` constants (`1..=65535`) as the array-layer component. Returns the number of rewritten sites.
pub fn fix_array_layer_bitcasts(words: &mut Vec<u32>) -> usize {
    if words.len() < 5 || words[0] != SPV_MAGIC {
        return 0;
    }

    let mut next_id = words[3];
    let mut f32_ty: u32 = 0;
    let mut uint32_tys: Vec<u32> = Vec::new();
    let mut arrayed_imgs: BTreeMap<u32, usize> = BTreeMap::new();
    let mut sampled_imgs: BTreeMap<u32, u32> = BTreeMap::new();
    let mut subnormal_f32_consts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut f32_consts_by_bits: BTreeMap<u32, u32> = BTreeMap::new();
    let mut first_fn_idx: Option<usize> = None;

    // Pass 1: collect types, constants, and the insertion point right before the first `OpFunction`.
    let mut i = 5usize;
    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            return 0;
        }
        if op == SPV_OP_FUNCTION {
            first_fn_idx = Some(i);
            break;
        }
        match op {
            SPV_OP_TYPE_FLOAT if wc >= 3 && words[i + 2] == 32 => {
                f32_ty = words[i + 1];
            }
            SPV_OP_TYPE_INT if wc >= 4 && words[i + 2] == 32 && words[i + 3] == 0 => {
                uint32_tys.push(words[i + 1]);
            }
            SPV_OP_TYPE_IMAGE if wc >= 9 => {
                let res_id = words[i + 1];
                let dim = words[i + 3];
                let arrayed = words[i + 5];
                if arrayed != 0 {
                    if let Some(layer_idx) = layer_coord_index(dim) {
                        arrayed_imgs.insert(res_id, layer_idx);
                    }
                }
            }
            SPV_OP_TYPE_SAMPLED_IMAGE if wc >= 3 => {
                sampled_imgs.insert(words[i + 1], words[i + 2]);
            }
            SPV_OP_CONSTANT if wc == 4 && f32_ty != 0 && words[i + 1] == f32_ty => {
                let cid = words[i + 2];
                let bits = words[i + 3];
                f32_consts_by_bits.entry(bits).or_insert(cid);
                if (1..=MAX_SUBNORMAL_LAYER_BITS).contains(&bits) {
                    subnormal_f32_consts.insert(cid, bits);
                }
            }
            _ => {}
        }
        i += wc;
    }

    let Some(fn_start) = first_fn_idx else {
        return 0;
    };
    if f32_ty == 0 || arrayed_imgs.is_empty() {
        return 0;
    }

    // Track `result_id -> result_type` for `uint32` checks and `OpLoad` image checks.
    // Also map `OpBitcast` results (`f32_id -> uint_operand_id`) and `OpCompositeConstruct` sites.
    let mut id_types: BTreeMap<u32, u32> = BTreeMap::new();
    let mut bitcasts: BTreeMap<u32, u32> = BTreeMap::new();
    let mut constructs: BTreeMap<u32, (usize, usize)> = BTreeMap::new(); // res_id -> (inst_idx, wc)

    // Seed constants' types? Only instructions with `%res_ty %res_id` in functions need tracking for
    // `OpBitcast` operands, plus check `uint32_tys` for `OpConstant`? No harm in seeding globals too.
    let mut j = 5usize;
    while j < fn_start {
        let hdr = words[j];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if op == SPV_OP_CONSTANT && wc >= 4 {
            id_types.insert(words[j + 2], words[j + 1]);
        }
        j += wc;
    }

    // Pass 2: scan all function bodies for arrayed `OpImageSample*` instructions.
    // Track replacements keyed by `cc_inst_idx` so each `OpCompositeConstruct` is patched at most once.
    let mut replacements: BTreeMap<usize, (usize, u32, Option<u32>)> = BTreeMap::new();
    // value = (layer_operand_offset_within_inst, new_layer_id, optional_uint_operand_for_OpConvertUToF)
    let mut new_consts: Vec<(u32, u32)> = Vec::new(); // (cid, f32_bits)

    i = fn_start;
    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        let op = (hdr & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            return 0;
        }
        match op {
            SPV_OP_LOAD if wc >= 4 => {
                id_types.insert(words[i + 2], words[i + 1]);
            }
            SPV_OP_BITCAST if wc == 4 => {
                let res_ty = words[i + 1];
                let res_id = words[i + 2];
                let operand = words[i + 3];
                id_types.insert(res_id, res_ty);
                if res_ty == f32_ty {
                    if let Some(&op_ty) = id_types.get(&operand) {
                        if uint32_tys.contains(&op_ty) {
                            bitcasts.insert(res_id, operand);
                        }
                    }
                }
            }
            SPV_OP_COMPOSITE_CONSTRUCT if wc >= 4 => {
                id_types.insert(words[i + 2], words[i + 1]);
                constructs.insert(words[i + 2], (i, wc));
            }
            SPV_OP_IMAGE_SAMPLE_FIRST..=SPV_OP_IMAGE_SAMPLE_LAST if wc >= 5 => {
                id_types.insert(words[i + 2], words[i + 1]);
                let sampled_img = words[i + 3];
                let coord = words[i + 4];
                let Some(&sty) = id_types.get(&sampled_img) else {
                    i += wc;
                    continue;
                };
                let Some(&img_ty) = sampled_imgs.get(&sty) else {
                    i += wc;
                    continue;
                };
                let Some(&layer_idx) = arrayed_imgs.get(&img_ty) else {
                    i += wc;
                    continue;
                };
                let Some(&(cc_idx, cc_wc)) = constructs.get(&coord) else {
                    i += wc;
                    continue;
                };
                if replacements.contains_key(&cc_idx) {
                    i += wc;
                    continue;
                }
                let operand_off = 3 + layer_idx;
                if operand_off >= cc_wc {
                    i += wc;
                    continue;
                }
                let layer_id = words[cc_idx + operand_off];
                if let Some(&uint_operand) = bitcasts.get(&layer_id) {
                    let conv_id = next_id;
                    next_id = next_id.checked_add(1).unwrap_or(next_id);
                    replacements.insert(cc_idx, (operand_off, conv_id, Some(uint_operand)));
                } else if let Some(&layer_bits) = subnormal_f32_consts.get(&layer_id) {
                    let fixed_bits = (layer_bits as f32).to_bits();
                    let new_cid = match f32_consts_by_bits.get(&fixed_bits) {
                        Some(&existing) => existing,
                        None => {
                            let cid = next_id;
                            next_id = next_id.checked_add(1).unwrap_or(next_id);
                            f32_consts_by_bits.insert(fixed_bits, cid);
                            new_consts.push((cid, fixed_bits));
                            cid
                        }
                    };
                    replacements.insert(cc_idx, (operand_off, new_cid, None));
                }
            }
            _ => {
                // Record result type for instructions whose encoding is `[op, res_ty, res_id, ...]`
                // so `OpBitcast` can always identify `uint32` operands from clamp/min/max/add/select/phi.
                if wc >= 3 && has_type_and_result(op) {
                    id_types.insert(words[i + 2], words[i + 1]);
                }
            }
        }
        i += wc;
    }

    if replacements.is_empty() {
        return 0;
    }

    let patched_count = replacements.len();
    let mut out = Vec::with_capacity(words.len() + new_consts.len() * 4 + replacements.len() * 4);
    out.extend_from_slice(&words[..fn_start]);
    for &(cid, bits) in &new_consts {
        out.push((4u32 << 16) | u32::from(SPV_OP_CONSTANT));
        out.push(f32_ty);
        out.push(cid);
        out.push(bits);
    }

    i = fn_start;
    while i < words.len() {
        let hdr = words[i];
        let wc = (hdr >> 16) as usize;
        if let Some(&(operand_off, new_id, maybe_uint)) = replacements.get(&i) {
            if let Some(uint_operand) = maybe_uint {
                out.push((4u32 << 16) | u32::from(SPV_OP_CONVERT_U_TO_F));
                out.push(f32_ty);
                out.push(new_id);
                out.push(uint_operand);
            }
            for k in 0..wc {
                out.push(if k == operand_off { new_id } else { words[i + k] });
            }
        } else {
            out.extend_from_slice(&words[i..i + wc]);
        }
        i += wc;
    }

    out[3] = next_id;
    *words = out;
    patched_count
}

/// Returns `true` for common SPIR-V instructions whose word layout is `[hdr, result_type, result_id, ...]`.
/// Used to record `uint32` result types feeding `OpBitcast %float %uint`.
const fn has_type_and_result(op: u16) -> bool {
    matches!(
        op,
        12 /* ExtInst */
            | 61 /* Load */
            | 77 /* VectorExtractDynamic */
            | 78 /* VectorInsertDynamic */
            | 79 /* VectorShuffle */
            | 80 /* CompositeConstruct */
            | 81 /* CompositeExtract */
            | 82 /* CompositeInsert */
            | 83 /* CopyObject */
            | 109 /* ConvertFToU */
            | 110 /* ConvertFToS */
            | 111 /* ConvertSToF */
            | 112 /* ConvertUToF */
            | 113 /* UConvert */
            | 114 /* SConvert */
            | 124 /* Bitcast */
            | 126 /* SNegate */
            | 128 /* IAdd */
            | 130 /* ISub */
            | 132 /* IMul */
            | 134 /* UDiv */
            | 135 /* SDiv */
            | 136 /* UMod */
            | 137 /* SRem */
            | 138 /* SMod */
            | 169 /* Select */
            | 194 /* ShiftRightLogical */
            | 195 /* ShiftRightArithmetic */
            | 196 /* ShiftLeftLogical */
            | 197 /* BitwiseOr */
            | 198 /* BitwiseXor */
            | 199 /* BitwiseAnd */
            | 200 /* Not */
            | 201 /* BitFieldInsert */
            | 202 /* BitFieldSExtract */
            | 203 /* BitFieldUExtract */
            | 245 /* Phi */
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn inst(op: u16, operands: &[u32]) -> Vec<u32> {
        let wc = (operands.len() + 1) as u32;
        let mut v = Vec::with_capacity(wc as usize);
        v.push((wc << 16) | u32::from(op));
        v.extend_from_slice(operands);
        v
    }

    fn build_module(bound: u32, body: Vec<Vec<u32>>) -> Vec<u32> {
        let mut out = vec![SPV_MAGIC, 0x0001_0300, 0, bound, 0];
        for i in body {
            out.extend(i);
        }
        out
    }

    #[test]
    fn rewrites_cube_array_bitcast_and_preserves_original_bitcast() {
        // Types: 1=void, 2=fn(), 3=f32, 4=u32, 5=v4f32, 6=img(cube,arrayed=1), 7=sampled(6), 8=ptr_uc(7)
        // Consts: 9=f32(0.0), 10=u32(2)
        // Var: 11=samplerCubeArray
        // Fn: 12=main, 13=entry, 14=loaded_simg, 15=bitcast_f32, 16=coord, 17=sample, 18=other_use
        let words = &mut build_module(
            19,
            vec![
                inst(19, &[1]),                     // OpTypeVoid
                inst(33, &[2, 1]),                  // OpTypeFunction
                inst(SPV_OP_TYPE_FLOAT, &[3, 32]),  // OpTypeFloat
                inst(SPV_OP_TYPE_INT, &[4, 32, 0]), // OpTypeInt u32
                inst(23, &[5, 3, 4]),               // OpTypeVector v4f32
                inst(SPV_OP_TYPE_IMAGE, &[6, 3, SPV_DIM_CUBE, 0, 1, 0, 1, 0]),
                inst(SPV_OP_TYPE_SAMPLED_IMAGE, &[7, 6]),
                inst(32, &[8, 0, 7]),               // OpTypePointer UniformConstant
                inst(SPV_OP_CONSTANT, &[3, 9, 0]),  // 0.0f
                inst(SPV_OP_CONSTANT, &[4, 10, 2]), // 2u
                inst(59, &[8, 11, 0]),              // OpVariable
                inst(SPV_OP_FUNCTION, &[1, 12, 0, 2]),
                inst(248, &[13]), // OpLabel
                inst(SPV_OP_LOAD, &[7, 14, 11]),
                inst(SPV_OP_BITCAST, &[3, 15, 10]), // raw bitcast u32 -> f32
                inst(SPV_OP_COMPOSITE_CONSTRUCT, &[5, 16, 9, 9, 9, 15]),
                inst(88, &[5, 17, 14, 16, 2, 9]), // OpImageSampleExplicitLod
                inst(83, &[3, 18, 15]),           // OpCopyObject reusing %15
                inst(253, &[]),                   // OpReturn
                inst(56, &[]),                    // OpFunctionEnd
            ],
        );

        let patched = fix_array_layer_bitcasts(words);
        assert_eq!(patched, 1);
        assert_eq!(words[3], 20);

        // Verify OpBitcast is untouched, OpConvertUToF %3 %19 %10 was emitted, and %16 uses %19.
        let mut saw_bitcast = false;
        let mut saw_utof = false;
        let mut saw_cc_with_19 = false;
        let mut i = 5;
        while i < words.len() {
            let wc = (words[i] >> 16) as usize;
            let op = (words[i] & 0xFFFF) as u16;
            if op == SPV_OP_BITCAST && words[i + 2] == 15 && words[i + 3] == 10 {
                saw_bitcast = true;
            }
            if op == SPV_OP_CONVERT_U_TO_F && words[i + 1] == 3 && words[i + 2] == 19 && words[i + 3] == 10 {
                saw_utof = true;
            }
            if op == SPV_OP_COMPOSITE_CONSTRUCT && words[i + 2] == 16 && words[i + 6] == 19 {
                saw_cc_with_19 = true;
            }
            i += wc;
        }
        assert!(saw_bitcast);
        assert!(saw_utof);
        assert!(saw_cc_with_19);
    }

    #[test]
    fn rewrites_2d_array_subnormal_constant_and_deduplicates() {
        let words = &mut build_module(
            19,
            vec![
                inst(19, &[1]),
                inst(33, &[2, 1]),
                inst(SPV_OP_TYPE_FLOAT, &[3, 32]),
                inst(23, &[4, 3, 3]), // vec3
                inst(23, &[5, 3, 4]), // vec4
                inst(SPV_OP_TYPE_IMAGE, &[6, 3, SPV_DIM_2D, 0, 1, 0, 1, 0]),
                inst(SPV_OP_TYPE_SAMPLED_IMAGE, &[7, 6]),
                inst(32, &[8, 0, 7]),
                inst(SPV_OP_CONSTANT, &[3, 9, 0]),  // 0.0f
                inst(SPV_OP_CONSTANT, &[3, 10, 1]), // 0x1p-149 (layer 1!)
                inst(59, &[8, 11, 0]),
                inst(SPV_OP_FUNCTION, &[1, 12, 0, 2]),
                inst(248, &[13]),
                inst(SPV_OP_LOAD, &[7, 14, 11]),
                inst(SPV_OP_COMPOSITE_CONSTRUCT, &[4, 15, 9, 9, 10]),
                inst(87, &[5, 16, 14, 15]),
                inst(SPV_OP_COMPOSITE_CONSTRUCT, &[4, 17, 9, 9, 10]),
                inst(87, &[5, 18, 14, 17]),
                inst(253, &[]),
                inst(56, &[]),
            ],
        );

        let patched = fix_array_layer_bitcasts(words);
        assert_eq!(patched, 2);
        // Only one new OpConstant (1.0f) should have been allocated: %19.
        assert_eq!(words[3], 20);

        let one_bits = 1.0f32.to_bits();
        let mut const_1_count = 0;
        let mut cc_using_19 = 0;
        let mut i = 5;
        while i < words.len() {
            let wc = (words[i] >> 16) as usize;
            let op = (words[i] & 0xFFFF) as u16;
            if op == SPV_OP_CONSTANT && words[i + 1] == 3 && words[i + 2] == 19 && words[i + 3] == one_bits {
                const_1_count += 1;
            }
            if op == SPV_OP_COMPOSITE_CONSTRUCT && words[i + 5] == 19 {
                cc_using_19 += 1;
            }
            i += wc;
        }
        assert_eq!(const_1_count, 1);
        assert_eq!(cc_using_19, 2);
    }

    #[test]
    fn leaves_non_arrayed_and_normal_constants_untouched() {
        let mut words = build_module(
            18,
            vec![
                inst(19, &[1]),
                inst(33, &[2, 1]),
                inst(SPV_OP_TYPE_FLOAT, &[3, 32]),
                inst(SPV_OP_TYPE_INT, &[4, 32, 0]),
                inst(23, &[5, 3, 2]),                                        // vec2
                inst(SPV_OP_TYPE_IMAGE, &[6, 3, SPV_DIM_2D, 0, 0, 0, 1, 0]), // arrayed=0
                inst(SPV_OP_TYPE_SAMPLED_IMAGE, &[7, 6]),
                inst(32, &[8, 0, 7]),
                inst(SPV_OP_CONSTANT, &[3, 9, 0]),
                inst(SPV_OP_CONSTANT, &[3, 10, 1]),
                inst(59, &[8, 11, 0]),
                inst(SPV_OP_FUNCTION, &[1, 12, 0, 2]),
                inst(248, &[13]),
                inst(SPV_OP_LOAD, &[7, 14, 11]),
                inst(SPV_OP_COMPOSITE_CONSTRUCT, &[5, 15, 9, 10]),
                inst(87, &[5, 16, 14, 15]),
                inst(253, &[]),
                inst(56, &[]),
            ],
        );
        let before = words.clone();
        assert_eq!(fix_array_layer_bitcasts(&mut words), 0);
        assert_eq!(words, before);
    }
}
