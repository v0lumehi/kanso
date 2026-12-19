use kanso_vk::spv_frag_out::{frag_out_key_for_formats, patch_frag_outputs_for_int_targets, FragOutKind};

const SPV_MAGIC: u32 = 0x0723_0203;
const EXEC_MODEL_FRAGMENT: u32 = 4;
const DECORATION_LOCATION: u32 = 30;
const STORAGE_CLASS_OUTPUT: u32 = 3;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_POINTER: u32 = 32;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_STORE: u32 = 62;
const OP_ACCESS_CHAIN: u32 = 65;
const OP_DECORATE: u32 = 71;
const OP_BITCAST: u32 = 124;

fn instr(op: u32, args: &[u32]) -> Vec<u32> {
    let mut v = Vec::with_capacity(1 + args.len());
    v.push((((1 + args.len()) as u32) << 16) | op);
    v.extend_from_slice(args);
    v
}

fn build_spv(bound: u32, body: &[Vec<u32>]) -> Vec<u32> {
    let mut w = vec![SPV_MAGIC, 0x0001_0000, 0, bound, 0];
    for i in body {
        w.extend_from_slice(i);
    }
    w
}

#[test]
fn frag_out_key_distinguishes_float_uint_sint() {
    let fmts = [107, 42, 37, 98, 0, 0, 0, 0]; // RGBA32_UINT, RGBA8_SINT, RGBA8_UNORM, R32_UINT
    let (key, kinds) = frag_out_key_for_formats(&fmts, 4);
    assert_eq!(kinds[0], FragOutKind::Uint);
    assert_eq!(kinds[1], FragOutKind::Sint);
    assert_eq!(kinds[2], FragOutKind::Float);
    assert_eq!(kinds[3], FragOutKind::Uint);
    assert_eq!(key, (1) | (2 << 2) | (1 << 6));
    assert_eq!(frag_out_key_for_formats(&[37, 44], 2).0, 0);
}

#[test]
fn patches_access_chain_stores_for_uint_and_sint() {
    // Mirrors c2_bake_fs.spv: out vec4 out_color0, OpAccessChain + OpStore component 0.
    let mut words = build_spv(
        20,
        &[
            instr(17, &[1]),    // OpCapability Shader
            instr(14, &[0, 1]), // OpMemoryModel Logical GLSL450
            instr(OP_ENTRY_POINT, &[EXEC_MODEL_FRAGMENT, 1, 0x6e69616d, 0, 6]),
            instr(OP_DECORATE, &[6, DECORATION_LOCATION, 0]),
            instr(OP_TYPE_FLOAT, &[2, 32]),
            instr(OP_TYPE_VECTOR, &[3, 2, 4]),
            instr(OP_TYPE_INT, &[4, 32, 1]),                       // i32
            instr(OP_TYPE_POINTER, &[5, STORAGE_CLASS_OUTPUT, 3]), // Output vec4*
            instr(OP_VARIABLE, &[5, 6, STORAGE_CLASS_OUTPUT]),
            instr(OP_TYPE_POINTER, &[7, STORAGE_CLASS_OUTPUT, 2]), // Output float*
            instr(43, &[4, 8, 0]),                                 // OpConstant i32 0
            instr(19, &[9]),                                       // OpTypeVoid
            instr(33, &[10, 9]),                                   // OpTypeFunction void
            instr(OP_FUNCTION, &[9, 1, 0, 10]),
            instr(248, &[11]), // OpLabel
            instr(OP_ACCESS_CHAIN, &[7, 12, 6, 8]),
            instr(OP_STORE, &[12, 13]),
            instr(253, &[]), // OpReturn
            instr(56, &[]),  // OpFunctionEnd
        ],
    );

    let mut kinds = [FragOutKind::Float; 8];
    kinds[0] = FragOutKind::Uint;
    assert!(patch_frag_outputs_for_int_targets(&mut words, &kinds));

    let mut saw_bitcast = false;
    let mut saw_u32_ty = false;
    let mut saw_var_retyped = false;
    let mut i = 5;
    while i < words.len() {
        let wc = (words[i] >> 16) as usize;
        let op = words[i] & 0xFFFF;
        let ins = &words[i..i + wc];
        if op == OP_TYPE_INT && ins[2] == 32 && ins[3] == 0 {
            saw_u32_ty = true;
        } else if op == OP_VARIABLE && ins[2] == 6 {
            assert_ne!(ins[1], 5);
            saw_var_retyped = true;
        } else if op == OP_BITCAST {
            assert_eq!(ins[3], 13);
            saw_bitcast = true;
        }
        i += wc;
    }
    assert!(saw_u32_ty);
    assert!(saw_var_retyped);
    assert!(saw_bitcast);
    assert!(words[3] > 20);
}

#[test]
fn patches_whole_vec4_store_and_leaves_float_mrt_untouched() {
    let mut words = build_spv(
        20,
        &[
            instr(17, &[1]),
            instr(14, &[0, 1]),
            instr(OP_ENTRY_POINT, &[EXEC_MODEL_FRAGMENT, 1, 0x6e69616d, 0, 6, 7]),
            instr(OP_DECORATE, &[6, DECORATION_LOCATION, 0]),
            instr(OP_DECORATE, &[7, DECORATION_LOCATION, 1]),
            instr(OP_TYPE_FLOAT, &[2, 32]),
            instr(OP_TYPE_VECTOR, &[3, 2, 4]),
            instr(OP_TYPE_POINTER, &[5, STORAGE_CLASS_OUTPUT, 3]), // shared by loc 0 and loc 1
            instr(OP_VARIABLE, &[5, 6, STORAGE_CLASS_OUTPUT]),
            instr(OP_VARIABLE, &[5, 7, STORAGE_CLASS_OUTPUT]),
            instr(19, &[9]),
            instr(33, &[10, 9]),
            instr(OP_FUNCTION, &[9, 1, 0, 10]),
            instr(248, &[11]),
            instr(OP_STORE, &[6, 12]),
            instr(OP_STORE, &[7, 13]),
            instr(253, &[]),
            instr(56, &[]),
        ],
    );

    let mut kinds = [FragOutKind::Float; 8];
    kinds[0] = FragOutKind::Uint;
    assert!(patch_frag_outputs_for_int_targets(&mut words, &kinds));

    let mut var6_ptr = 0;
    let mut var7_ptr = 0;
    let mut bitcasts = 0;
    let mut i = 5;
    while i < words.len() {
        let wc = (words[i] >> 16) as usize;
        let op = words[i] & 0xFFFF;
        let ins = &words[i..i + wc];
        if op == OP_VARIABLE && ins[2] == 6 {
            var6_ptr = ins[1];
        } else if op == OP_VARIABLE && ins[2] == 7 {
            var7_ptr = ins[1];
        } else if op == OP_BITCAST {
            assert_eq!(ins[3], 12);
            bitcasts += 1;
        }
        i += wc;
    }
    assert_ne!(var6_ptr, 5);
    assert_eq!(var7_ptr, 5);
    assert_eq!(bitcasts, 1);
}

#[test]
fn patches_output_load_and_store() {
    let mut words = build_spv(
        20,
        &[
            instr(17, &[1]),
            instr(14, &[0, 1]),
            instr(OP_ENTRY_POINT, &[EXEC_MODEL_FRAGMENT, 1, 0x6e69616d, 0, 6]),
            instr(OP_DECORATE, &[6, DECORATION_LOCATION, 0]),
            instr(OP_TYPE_FLOAT, &[2, 32]),
            instr(OP_TYPE_POINTER, &[5, STORAGE_CLASS_OUTPUT, 2]),
            instr(OP_VARIABLE, &[5, 6, STORAGE_CLASS_OUTPUT]),
            instr(19, &[9]),
            instr(33, &[10, 9]),
            instr(OP_FUNCTION, &[9, 1, 0, 10]),
            instr(248, &[11]),
            instr(OP_LOAD, &[2, 12, 6]),
            instr(OP_STORE, &[6, 12]),
            instr(253, &[]),
            instr(56, &[]),
        ],
    );

    let mut kinds = [FragOutKind::Float; 8];
    kinds[0] = FragOutKind::Sint;
    assert!(patch_frag_outputs_for_int_targets(&mut words, &kinds));

    let mut ops = Vec::new();
    let mut i = 5;
    while i < words.len() {
        let wc = (words[i] >> 16) as usize;
        let op = words[i] & 0xFFFF;
        ops.push(op);
        i += wc;
    }
    let load_idx = ops.iter().position(|&o| o == OP_LOAD).unwrap();
    assert_eq!(ops[load_idx + 1], OP_BITCAST);
    assert_eq!(ops[load_idx + 2], OP_BITCAST);
    assert_eq!(ops[load_idx + 3], OP_STORE);
}

#[test]
fn ignores_already_integer_outputs_and_non_fragment_shaders() {
    let mut int_fs = build_spv(
        20,
        &[
            instr(17, &[1]),
            instr(14, &[0, 1]),
            instr(OP_ENTRY_POINT, &[EXEC_MODEL_FRAGMENT, 1, 0x6e69616d, 0, 6]),
            instr(OP_DECORATE, &[6, DECORATION_LOCATION, 0]),
            instr(OP_TYPE_FLOAT, &[2, 32]),
            instr(OP_TYPE_INT, &[4, 32, 0]),
            instr(OP_TYPE_VECTOR, &[3, 4, 4]),
            instr(OP_TYPE_POINTER, &[5, STORAGE_CLASS_OUTPUT, 3]),
            instr(OP_VARIABLE, &[5, 6, STORAGE_CLASS_OUTPUT]),
            instr(OP_FUNCTION, &[9, 1, 0, 10]),
            instr(56, &[]),
        ],
    );
    let mut kinds = [FragOutKind::Float; 8];
    kinds[0] = FragOutKind::Uint;
    assert!(!patch_frag_outputs_for_int_targets(&mut int_fs, &kinds));

    let mut vs = build_spv(
        20,
        &[
            instr(17, &[1]),
            instr(14, &[0, 1]),
            instr(OP_ENTRY_POINT, &[0, 1, 0x6e69616d, 0, 6]), // Vertex
            instr(OP_DECORATE, &[6, DECORATION_LOCATION, 0]),
            instr(OP_TYPE_FLOAT, &[2, 32]),
            instr(OP_TYPE_POINTER, &[5, STORAGE_CLASS_OUTPUT, 2]),
            instr(OP_VARIABLE, &[5, 6, STORAGE_CLASS_OUTPUT]),
            instr(OP_FUNCTION, &[9, 1, 0, 10]),
            instr(56, &[]),
        ],
    );
    assert!(!patch_frag_outputs_for_int_targets(&mut vs, &kinds));
}
