use kanso_vk::spv::{SPV_EXEC_FRAGMENT, SPV_EXEC_GEOMETRY, SPV_EXEC_VERTEX, SPV_MAGIC};
use kanso_vk::spv_vs_outputs::init_vertex_vec4_outputs;

const OP_MEMORY_MODEL: u32 = 14;
const OP_ENTRY_POINT: u32 = 15;
const OP_CAPABILITY: u32 = 17;
const OP_TYPE_VOID: u32 = 19;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_TYPE_FUNCTION: u32 = 33;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_COMPOSITE: u32 = 44;
const OP_FUNCTION: u32 = 54;
const OP_FUNCTION_END: u32 = 56;
const OP_VARIABLE: u32 = 59;
const OP_STORE: u32 = 62;
const OP_RETURN: u32 = 253;
const OP_LABEL: u32 = 248;
const OP_DECORATE: u32 = 71;

const DEC_BUILT_IN: u32 = 11;
const DEC_LOCATION: u32 = 30;
const DEC_COMPONENT: u32 = 31;

const SC_OUTPUT: u32 = 3;
const SC_FUNCTION: u32 = 7;

fn inst(op: u32, operands: &[u32]) -> Vec<u32> {
    let mut w = vec![((operands.len() as u32 + 1) << 16) | op];
    w.extend_from_slice(operands);
    w
}

fn find_op(words: &[u32], op: u16) -> Vec<(usize, Vec<u32>)> {
    let mut out = Vec::new();
    let mut i = 5;
    while i < words.len() {
        let wc = (words[i] >> 16) as usize;
        let opc = (words[i] & 0xffff) as u16;
        if wc == 0 || i + wc > words.len() {
            break;
        }
        if opc == op {
            out.push((i, words[i..i + wc].to_vec()));
        }
        i += wc;
    }
    out
}

fn build_shader(exec_model: u32, include_existing_01: bool, with_fn_var: bool) -> Vec<u32> {
    let main_id = 1;
    let void_ty = 2;
    let fn_ty = 3;
    let f32_ty = 4;
    let v4_ty = 5;
    let ptr_out_v4 = 6;
    let ptr_out_f32 = 7;
    let ptr_fn_f32 = 8;
    let c0 = 9;
    let c1 = 10;
    let out_pos = 11; // BuiltIn Position
    let out_loc0 = 12; // Location 0 vec4 -> SHOULD initialize
    let out_loc1_comp = 13; // Location 1, Component 2 -> untouched
    let out_loc2_scalar = 14; // Location 2 float -> untouched
    let out_non_iface = 15; // Location 3 vec4 not in interface -> untouched
    let label = 16;
    let local_var = 17;
    let bound = 18;

    let mut m = vec![SPV_MAGIC, 0x0001_0000, 0, bound, 0];
    m.extend(inst(OP_CAPABILITY, &[1]));
    m.extend(inst(OP_MEMORY_MODEL, &[0, 1]));
    m.extend(inst(
        OP_ENTRY_POINT,
        &[
            exec_model,
            main_id,
            u32::from_le_bytes(*b"main"),
            0,
            out_pos,
            out_loc0,
            out_loc1_comp,
            out_loc2_scalar,
        ],
    ));
    m.extend(inst(OP_DECORATE, &[out_pos, DEC_BUILT_IN, 0]));
    m.extend(inst(OP_DECORATE, &[out_loc0, DEC_LOCATION, 0]));
    m.extend(inst(OP_DECORATE, &[out_loc1_comp, DEC_LOCATION, 1]));
    m.extend(inst(OP_DECORATE, &[out_loc1_comp, DEC_COMPONENT, 2]));
    m.extend(inst(OP_DECORATE, &[out_loc2_scalar, DEC_LOCATION, 2]));
    m.extend(inst(OP_DECORATE, &[out_non_iface, DEC_LOCATION, 3]));

    m.extend(inst(OP_TYPE_VOID, &[void_ty]));
    m.extend(inst(OP_TYPE_FUNCTION, &[fn_ty, void_ty]));
    m.extend(inst(OP_TYPE_FLOAT, &[f32_ty, 32]));
    m.extend(inst(OP_TYPE_VECTOR, &[v4_ty, f32_ty, 4]));
    m.extend(inst(OP_TYPE_POINTER, &[ptr_out_v4, SC_OUTPUT, v4_ty]));
    m.extend(inst(OP_TYPE_POINTER, &[ptr_out_f32, SC_OUTPUT, f32_ty]));
    m.extend(inst(OP_TYPE_POINTER, &[ptr_fn_f32, SC_FUNCTION, f32_ty]));

    if include_existing_01 {
        m.extend(inst(OP_CONSTANT, &[f32_ty, c0, 0x0000_0000]));
        m.extend(inst(OP_CONSTANT, &[f32_ty, c1, 0x3f80_0000]));
    }

    m.extend(inst(OP_VARIABLE, &[ptr_out_v4, out_pos, SC_OUTPUT]));
    m.extend(inst(OP_VARIABLE, &[ptr_out_v4, out_loc0, SC_OUTPUT]));
    m.extend(inst(OP_VARIABLE, &[ptr_out_v4, out_loc1_comp, SC_OUTPUT]));
    m.extend(inst(OP_VARIABLE, &[ptr_out_f32, out_loc2_scalar, SC_OUTPUT]));
    m.extend(inst(OP_VARIABLE, &[ptr_out_v4, out_non_iface, SC_OUTPUT]));

    m.extend(inst(OP_FUNCTION, &[void_ty, main_id, 0, fn_ty]));
    m.extend(inst(OP_LABEL, &[label]));
    if with_fn_var {
        m.extend(inst(OP_VARIABLE, &[ptr_fn_f32, local_var, SC_FUNCTION]));
    }
    m.extend(inst(OP_RETURN, &[]));
    m.extend(inst(OP_FUNCTION_END, &[]));
    m
}

#[test]
fn initializes_only_generic_vec4_interface_outputs_with_existing_constants() {
    let mut spv = build_shader(SPV_EXEC_VERTEX, true, true);
    let old_bound = spv[3];

    let count = init_vertex_vec4_outputs(&mut spv);
    assert_eq!(count, 1);
    // Only OpConstantComposite was needed since 0.0 and 1.0 already existed.
    assert_eq!(spv[3], old_bound + 1);

    let composites = find_op(&spv, OP_CONSTANT_COMPOSITE as u16);
    assert_eq!(composites.len(), 1);
    let (comp_pos, comp_words) = &composites[0];
    assert_eq!(comp_words, &[((7 << 16) | OP_CONSTANT_COMPOSITE), 5, old_bound, 9, 9, 9, 10]);

    let first_fn = find_op(&spv, OP_FUNCTION as u16)[0].0;
    assert!(*comp_pos < first_fn);

    let stores = find_op(&spv, OP_STORE as u16);
    assert_eq!(stores.len(), 1);
    let (store_pos, store_words) = &stores[0];
    assert_eq!(store_words, &[((3 << 16) | OP_STORE), 12, old_bound]);

    // Store must come strictly after the Function OpVariable and before OpReturn.
    let fn_vars = find_op(&spv, OP_VARIABLE as u16);
    let local_var_pos = fn_vars.last().unwrap().0;
    let ret_pos = find_op(&spv, OP_RETURN as u16)[0].0;
    assert!(*store_pos > local_var_pos);
    assert!(*store_pos < ret_pos);
}

#[test]
fn synthesizes_missing_zero_and_one_constants() {
    let mut spv = build_shader(SPV_EXEC_VERTEX, false, false);
    let old_bound = spv[3];

    let count = init_vertex_vec4_outputs(&mut spv);
    assert_eq!(count, 1);
    // Synthesized 0.0, 1.0, and vec4(0, 0, 0, 1).
    assert_eq!(spv[3], old_bound + 3);

    let f_consts = find_op(&spv, OP_CONSTANT as u16);
    assert_eq!(f_consts.len(), 2);
    assert_eq!(f_consts[0].1[3], 0x0000_0000);
    assert_eq!(f_consts[1].1[3], 0x3f80_0000);

    let composites = find_op(&spv, OP_CONSTANT_COMPOSITE as u16);
    assert_eq!(composites.len(), 1);
    assert_eq!(composites[0].1[3..], [f_consts[0].1[2], f_consts[0].1[2], f_consts[0].1[2], f_consts[1].1[2]]);

    let label_pos = find_op(&spv, OP_LABEL as u16)[0].0;
    let store_pos = find_op(&spv, OP_STORE as u16)[0].0;
    let ret_pos = find_op(&spv, OP_RETURN as u16)[0].0;
    assert!(store_pos > label_pos);
    assert!(store_pos < ret_pos);
}

#[test]
fn ignores_non_vertex_and_invalid_modules() {
    let mut frag = build_shader(SPV_EXEC_FRAGMENT, true, false);
    let frag_orig = frag.clone();
    assert_eq!(init_vertex_vec4_outputs(&mut frag), 0);
    assert_eq!(frag, frag_orig);

    let mut geom = build_shader(SPV_EXEC_GEOMETRY, true, false);
    let geom_orig = geom.clone();
    assert_eq!(init_vertex_vec4_outputs(&mut geom), 0);
    assert_eq!(geom, geom_orig);

    let mut short = vec![SPV_MAGIC, 0x0001_0000];
    assert_eq!(init_vertex_vec4_outputs(&mut short), 0);

    let mut bad_magic = vec![0x1234_5678, 0x0001_0000, 0, 10, 0];
    assert_eq!(init_vertex_vec4_outputs(&mut bad_magic), 0);
}
