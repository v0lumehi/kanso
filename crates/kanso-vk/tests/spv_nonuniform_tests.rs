//! A shader that selects a buffer block of an array with an index that is not a constant gets the
//! `NonUniform` decoration.
//!
//! The case that showed the fault: the vertex shaders of Super Mario Galaxy select the bone matrix of a
//! vertex with `position_matrix[index / 16].position_matrix_mem[index % 16]`, where `position_matrix` is an
//! array of 4 uniform blocks and `index` is a vertex attribute. Without the decoration the host's driver
//! took one block for a group of vertices, and the characters were drawn far to the side of the screen.

use kanso_vk::spv::SPV_MAGIC;
use kanso_vk::spv_nonuniform::decorate_non_uniform_block_arrays;

const OP_EXTENSION: u32 = 10;
const OP_MEMORY_MODEL: u32 = 14;
const OP_ENTRY_POINT: u32 = 15;
const OP_CAPABILITY: u32 = 17;
const OP_TYPE_VOID: u32 = 19;
const OP_DECORATE: u32 = 71;
const NON_UNIFORM: u32 = 5300;
const SC_UNIFORM: u32 = 2;
const SC_STORAGE_BUFFER: u32 = 12;
const SC_UNIFORM_CONSTANT: u32 = 0;

fn inst(op: u32, operands: &[u32]) -> Vec<u32> {
    let mut w = vec![((operands.len() as u32 + 1) << 16) | op];
    w.extend_from_slice(operands);
    w
}

/// The ids of [`module`].
mod id {
    pub const MAIN: u32 = 1;
    pub const IN_IDX: u32 = 2;
    pub const BLOCK: u32 = 3;
    pub const VAR: u32 = 4;
    pub const VOID: u32 = 5;
    pub const FN: u32 = 6;
    pub const UINT: u32 = 7;
    pub const FLOAT: u32 = 8;
    pub const V4: u32 = 9;
    pub const C16: u32 = 10;
    pub const C4: u32 = 11;
    pub const C0: u32 = 12;
    pub const C1: u32 = 13;
    pub const ARR16: u32 = 14;
    pub const BLOCKS: u32 = 15;
    pub const PTR_BLOCKS: u32 = 16;
    pub const PTR_IN: u32 = 17;
    pub const PTR_V4: u32 = 18;
    pub const PTR_BLOCK: u32 = 19;
    pub const LABEL: u32 = 20;
    pub const IDX: u32 = 21;
    pub const ELEM: u32 = 22;
    pub const ROW: u32 = 23;
    pub const P_DYNAMIC: u32 = 24;
    pub const P_CONST: u32 = 25;
    pub const P_BLOCK: u32 = 26;
    pub const P_DERIVED: u32 = 27;
    pub const BOUND: u32 = 28;
}

/// A vertex shader with an array of 4 blocks in storage class `class`. The struct of the blocks has
/// `block_decoration` (2 is `Block`, 3 is `BufferBlock`, 0 gives no decoration).
///
/// It has four access chains: one with the element `index / 16`, one with the constant element 1, one that
/// selects the block `index / 16` and one that starts at that block.
fn module(class: u32, block_decoration: u32, dynamic: bool) -> Vec<u32> {
    use id::*;
    let mut m = vec![SPV_MAGIC, 0x0001_0000, 0, BOUND, 0];
    m.extend(inst(OP_CAPABILITY, &[1]));
    m.extend(inst(OP_MEMORY_MODEL, &[0, 1]));
    // "main" as a string: 4 letters and the end in the second word.
    m.extend(inst(OP_ENTRY_POINT, &[0, MAIN, u32::from_le_bytes(*b"main"), 0, IN_IDX]));
    if block_decoration != 0 {
        m.extend(inst(OP_DECORATE, &[BLOCK, block_decoration]));
    }
    m.extend(inst(OP_DECORATE, &[VAR, 34, 3]));
    m.extend(inst(OP_DECORATE, &[VAR, 33, 0]));
    m.extend(inst(OP_TYPE_VOID, &[VOID]));
    m.extend(inst(33, &[FN, VOID]));
    m.extend(inst(21, &[UINT, 32, 0]));
    m.extend(inst(22, &[FLOAT, 32]));
    m.extend(inst(23, &[V4, FLOAT, 4]));
    m.extend(inst(43, &[UINT, C16, 16]));
    m.extend(inst(43, &[UINT, C4, 4]));
    m.extend(inst(43, &[UINT, C0, 0]));
    m.extend(inst(43, &[UINT, C1, 1]));
    m.extend(inst(28, &[ARR16, V4, C16]));
    m.extend(inst(30, &[BLOCK, ARR16]));
    m.extend(inst(28, &[BLOCKS, BLOCK, C4]));
    m.extend(inst(32, &[PTR_BLOCKS, class, BLOCKS]));
    m.extend(inst(59, &[PTR_BLOCKS, VAR, class]));
    m.extend(inst(32, &[PTR_IN, 1, UINT]));
    m.extend(inst(59, &[PTR_IN, IN_IDX, 1]));
    m.extend(inst(32, &[PTR_V4, class, V4]));
    m.extend(inst(32, &[PTR_BLOCK, class, BLOCK]));
    m.extend(inst(54, &[VOID, MAIN, 0, FN]));
    m.extend(inst(248, &[LABEL]));
    m.extend(inst(61, &[UINT, IDX, IN_IDX]));
    m.extend(inst(134, &[UINT, ELEM, IDX, C16]));
    m.extend(inst(137, &[UINT, ROW, IDX, C16]));
    let elem = if dynamic { ELEM } else { C0 };
    m.extend(inst(65, &[PTR_V4, P_DYNAMIC, VAR, elem, C0, ROW]));
    m.extend(inst(65, &[PTR_V4, P_CONST, VAR, C1, C0, ROW]));
    m.extend(inst(65, &[PTR_BLOCK, P_BLOCK, VAR, elem]));
    m.extend(inst(65, &[PTR_V4, P_DERIVED, P_BLOCK, C0, C0]));
    m.extend(inst(253, &[]));
    m.extend(inst(56, &[]));
    m
}

/// The instructions of a module as `(opcode, operands)`.
fn instructions(words: &[u32]) -> Vec<(u32, Vec<u32>)> {
    let mut out = Vec::new();
    let mut i = 5;
    while i < words.len() {
        let wc = (words[i] >> 16) as usize;
        assert!(wc > 0 && i + wc <= words.len(), "instruction at word {i} is not whole");
        out.push((words[i] & 0xFFFF, words[i + 1..i + wc].to_vec()));
        i += wc;
    }
    out
}

fn string_of(operands: &[u32]) -> String {
    let bytes: Vec<u8> = operands.iter().flat_map(|w| w.to_le_bytes()).take_while(|&b| b != 0).collect();
    String::from_utf8(bytes).expect("a string")
}

fn decorated(words: &[u32]) -> Vec<u32> {
    instructions(words)
        .into_iter()
        .filter(|(op, o)| *op == OP_DECORATE && o.len() == 2 && o[1] == NON_UNIFORM)
        .map(|(_, o)| o[0])
        .collect()
}

#[test]
fn a_block_selected_with_an_index_of_the_vertex_is_decorated() {
    let src = module(SC_UNIFORM, 2, true);
    let patch = decorate_non_uniform_block_arrays(&src).expect("the module needs the decoration");
    assert_eq!(patch.chains, 3);
    // The chain with the constant element stays as it is.
    assert_eq!(decorated(&patch.words), [id::P_DYNAMIC, id::P_BLOCK, id::P_DERIVED]);

    let insts = instructions(&patch.words);
    let ops: Vec<u32> = insts.iter().map(|(op, _)| *op).collect();
    // Capabilities first, then the extension, then the rest of the module in its order.
    assert_eq!(&ops[..5], [OP_CAPABILITY, OP_CAPABILITY, OP_CAPABILITY, OP_EXTENSION, OP_MEMORY_MODEL]);
    assert_eq!([insts[1].1[0], insts[2].1[0]], [5301, 5306]);
    assert_eq!(string_of(&insts[3].1), "SPV_EXT_descriptor_indexing");
    // The new decorations are the last ones, directly before the first type.
    let first_type = ops.iter().position(|&op| op == OP_TYPE_VOID).expect("a type");
    assert!(ops[first_type - 3..first_type].iter().all(|&op| op == OP_DECORATE));
    assert_eq!(insts[first_type - 1].1, [id::P_DERIVED, NON_UNIFORM]);
    assert_eq!(patch.words[..5], src[..5]);

    // Without the added instructions the module is the one of the game.
    let added = |(op, o): &(u32, Vec<u32>)| {
        (*op == OP_CAPABILITY && o[0] >= 5301) || *op == OP_EXTENSION || (*op == OP_DECORATE && o[1] == NON_UNIFORM)
    };
    let rest: Vec<_> = insts.into_iter().filter(|i| !added(i)).collect();
    assert_eq!(rest, instructions(&src));
}

#[test]
fn a_module_that_has_the_decoration_is_not_changed_again() {
    let patch = decorate_non_uniform_block_arrays(&module(SC_UNIFORM, 2, true)).expect("first time");
    assert_eq!(decorate_non_uniform_block_arrays(&patch.words), None);
}

#[test]
fn a_block_selected_with_a_constant_is_not_decorated() {
    assert_eq!(decorate_non_uniform_block_arrays(&module(SC_UNIFORM, 2, false)), None);
}

#[test]
fn an_array_that_is_not_made_of_buffer_blocks_is_not_decorated() {
    // No `Block` decoration on the struct, and a storage class that is not one of buffers.
    assert_eq!(decorate_non_uniform_block_arrays(&module(SC_UNIFORM, 0, true)), None);
    assert_eq!(decorate_non_uniform_block_arrays(&module(SC_UNIFORM_CONSTANT, 2, true)), None);
}

#[test]
fn storage_buffers_get_the_capability_of_storage_buffers() {
    let caps = |words: &[u32]| -> Vec<u32> {
        instructions(words).into_iter().filter(|(op, _)| *op == OP_CAPABILITY).map(|(_, o)| o[0]).collect()
    };
    // The old form (a `BufferBlock` struct in the uniform class) and the new form (the storage class).
    for (class, decoration) in [(SC_UNIFORM, 3), (SC_STORAGE_BUFFER, 2)] {
        let patch = decorate_non_uniform_block_arrays(&module(class, decoration, true)).expect("a patch");
        assert_eq!(caps(&patch.words), [1, 5301, 5307]);
        assert_eq!(patch.chains, 3);
    }
}

#[test]
fn words_that_are_not_a_whole_module_are_left_alone() {
    let src = module(SC_UNIFORM, 2, true);
    assert_eq!(decorate_non_uniform_block_arrays(&[]), None);
    assert_eq!(decorate_non_uniform_block_arrays(&src[..4]), None);
    // The two last instructions have one word each: this cut goes through the access chain before them.
    assert_eq!(decorate_non_uniform_block_arrays(&src[..src.len() - 3]), None);
    let mut bad_magic = src.clone();
    bad_magic[0] = 0;
    assert_eq!(decorate_non_uniform_block_arrays(&bad_magic), None);
    let mut no_words = src.clone();
    no_words[5] &= 0xFFFF;
    assert_eq!(decorate_non_uniform_block_arrays(&no_words), None);
    let mut huge_bound = src;
    huge_bound[3] = u32::MAX;
    assert_eq!(decorate_non_uniform_block_arrays(&huge_bound), None);
}

/// A tool for a shader that a trace wrote (`spv_<n>_vs.spv`): decorates the file named in `KANSO_SPV_FILE`
/// and writes the result next to it as `<name>.nonuniform.spv`, for `spirv-val` and `spirv-dis`.
/// `KANSO_SPV_FILE=<file> cargo test -p kanso-vk --test spv_nonuniform_tests decorate_a_file -- --ignored`
#[test]
#[ignore = "a tool: needs KANSO_SPV_FILE"]
fn decorate_a_file() {
    let path = std::env::var("KANSO_SPV_FILE").expect("KANSO_SPV_FILE names a SPIR-V file");
    let bytes = std::fs::read(&path).expect("the file can be read");
    let words: Vec<u32> = bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    match decorate_non_uniform_block_arrays(&words) {
        Some(patch) => {
            let out: Vec<u8> = patch.words.iter().flat_map(|w| w.to_le_bytes()).collect();
            let to = format!("{path}.nonuniform.spv");
            std::fs::write(&to, out).expect("the result can be written");
            println!("{path}: {} access chains decorated -> {to}", patch.chains);
        }
        None => println!("{path}: nothing to decorate"),
    }
}
