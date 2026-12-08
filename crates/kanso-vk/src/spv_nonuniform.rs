//! The `NonUniform` decoration for a game's shader that selects a buffer block of an array with an index
//! that is not a constant.
//!
//! Vulkan lets a shader select an element of an array of buffer blocks with an index that changes from
//! vertex to vertex (or fragment to fragment) of one draw only when the access has the `NonUniform`
//! decoration. A game for the console can leave the decoration out, because the console's driver reads each
//! index as it is. The driver of the host takes one element for a group of vertices when the decoration is
//! not there, and the vertices of the group that asked for a different element get the wrong data.
//!
//! The fault that showed it: Super Mario Galaxy selects the bone matrix of a vertex with
//! `position_matrix[index / 16].position_matrix_mem[index % 16]`, where `position_matrix` is an array of 4
//! uniform blocks. The vertices of the characters were drawn far to the side of the screen.
//!
//! [`decorate_non_uniform_block_arrays`] adds the decoration (and the capabilities and the extension that
//! it needs) to each such access. A decoration on an access with an index that is in fact the same for the
//! whole draw changes no result.

use alloc::vec;
use alloc::vec::Vec;

use crate::spv::SPV_MAGIC;

const OP_UNDEF: u16 = 1;
const OP_EXTENSION: u16 = 10;
const OP_MEMORY_MODEL: u16 = 14;
const OP_CAPABILITY: u16 = 17;
const OP_TYPE_FIRST: u16 = 19;
const OP_TYPE_ARRAY: u16 = 28;
const OP_TYPE_RUNTIME_ARRAY: u16 = 29;
const OP_TYPE_POINTER: u16 = 32;
const OP_TYPE_LAST: u16 = 39;
const OP_CONSTANT_FIRST: u16 = 41;
const OP_CONSTANT_LAST: u16 = 52;
const OP_FUNCTION: u16 = 54;
const OP_VARIABLE: u16 = 59;
const OP_ACCESS_CHAIN: u16 = 65;
const OP_IN_BOUNDS_ACCESS_CHAIN: u16 = 66;
const OP_DECORATE: u16 = 71;
const OP_COPY_OBJECT: u16 = 83;

const DECORATION_BLOCK: u32 = 2;
const DECORATION_BUFFER_BLOCK: u32 = 3;
const DECORATION_NON_UNIFORM: u32 = 5300;

const SC_UNIFORM: u32 = 2;
const SC_STORAGE_BUFFER: u32 = 12;

const CAP_SHADER_NON_UNIFORM: u32 = 5301;
const CAP_UNIFORM_BUFFER_ARRAY_NON_UNIFORM_INDEXING: u32 = 5306;
const CAP_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING: u32 = 5307;

/// `OpExtension "SPV_EXT_descriptor_indexing"`: the name as the words of a SPIR-V string.
const EXT_DESCRIPTOR_INDEXING: [u32; 7] = string_words(b"SPV_EXT_descriptor_indexing");

/// The largest id bound that the tables are made for. A module of a game has some thousand ids.
const MAX_ID_BOUND: u32 = 1 << 22;

const fn string_words<const N: usize>(text: &[u8]) -> [u32; N] {
    let mut words = [0u32; N];
    let mut i = 0;
    while i < text.len() {
        words[i / 4] |= (text[i] as u32) << (8 * (i % 4));
        i += 1;
    }
    words
}

/// The result of [`decorate_non_uniform_block_arrays`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NonUniformPatch {
    /// The module with the decorations.
    pub words: Vec<u32>,
    /// The number of access chains that got the decoration.
    pub chains: u32,
}

const IS_CONST: u8 = 1;
const IS_BLOCK: u8 = 2;
const IS_BUFFER_BLOCK: u8 = 4;
const HAS_NON_UNIFORM: u8 = 8;
/// A pointer into an element of an array of blocks that an index that is not a constant selected.
const SELECTED: u8 = 16;

/// What the module says about its ids. Each table has one entry for each id below the bound.
struct Ids {
    flags: Vec<u8>,
    /// The element type of an array type, 0 for an id that is not an array type.
    array_elem: Vec<u32>,
    /// The type that a pointer type points to, 0 for an id that is not a pointer type.
    pointee: Vec<u32>,
    /// The pointer type of a variable, 0 for an id that is not a variable.
    var_type: Vec<u32>,
    /// The storage class of a variable.
    var_class: Vec<u32>,
}

impl Ids {
    fn new(bound: usize) -> Self {
        Self {
            flags: vec![0; bound],
            array_elem: vec![0; bound],
            pointee: vec![0; bound],
            var_type: vec![0; bound],
            var_class: vec![0; bound],
        }
    }

    fn has(&self, id: u32, flag: u8) -> bool {
        self.flags.get(id as usize).is_some_and(|f| f & flag != 0)
    }

    fn set(&mut self, id: u32, flag: u8) {
        if let Some(f) = self.flags.get_mut(id as usize) {
            *f |= flag;
        }
    }

    fn put(table: &mut [u32], id: u32, value: u32) {
        if let Some(slot) = table.get_mut(id as usize) {
            *slot = value;
        }
    }

    fn get(table: &[u32], id: u32) -> u32 {
        table.get(id as usize).copied().unwrap_or(0)
    }

    /// The storage class of `id` when it is a variable that is an array of buffer blocks, and whether the
    /// blocks are storage buffers.
    fn block_array_var(&self, id: u32) -> Option<bool> {
        let class = Self::get(&self.var_class, id);
        let ptr = Self::get(&self.var_type, id);
        if ptr == 0 || (class != SC_UNIFORM && class != SC_STORAGE_BUFFER) {
            return None;
        }
        let elem = Self::get(&self.array_elem, Self::get(&self.pointee, ptr));
        if elem == 0 || !self.has(elem, IS_BLOCK | IS_BUFFER_BLOCK) {
            return None;
        }
        Some(class == SC_STORAGE_BUFFER || self.has(elem, IS_BUFFER_BLOCK))
    }
}

/// The instructions of a module: `(index of the first word, opcode, the words of the instruction)`. `None`
/// when an instruction has no words or goes past the end of the module.
fn instructions(words: &[u32]) -> Option<Vec<(usize, u16, &[u32])>> {
    let mut out = Vec::new();
    let mut i = 5usize;
    while i < words.len() {
        let wc = (words[i] >> 16) as usize;
        let end = i.checked_add(wc)?;
        if wc == 0 || end > words.len() {
            return None;
        }
        out.push((i, (words[i] & 0xFFFF) as u16, &words[i..end]));
        i = end;
    }
    Some(out)
}

fn is_declaration(op: u16) -> bool {
    (OP_TYPE_FIRST..=OP_TYPE_LAST).contains(&op)
        || (OP_CONSTANT_FIRST..=OP_CONSTANT_LAST).contains(&op)
        || op == OP_VARIABLE
        || op == OP_UNDEF
        || op == OP_FUNCTION
}

/// Adds the `NonUniform` decoration to each access chain that selects a block of an array of buffer blocks
/// (uniform or storage) with an index that is not a constant, and to the access chains that start at such
/// a chain. Adds the capabilities and the extension of the decoration when the module does not have them.
///
/// `None` when the module has no such access chain without the decoration, or when the words are not a
/// SPIR-V module that this function can read. The module is then used as it is.
pub fn decorate_non_uniform_block_arrays(words: &[u32]) -> Option<NonUniformPatch> {
    if words.len() < 5 || words[0] != SPV_MAGIC || words[3] == 0 || words[3] > MAX_ID_BOUND {
        return None;
    }
    let insts = instructions(words)?;
    let mut ids = Ids::new(words[3] as usize);

    let (mut caps_end, mut decl_at, mut seen_memory_model) = (5usize, None, false);
    let (mut has_ext, mut has_cap_shader, mut has_cap_ubo, mut has_cap_ssbo) = (false, false, false, false);
    for &(at, op, w) in &insts {
        match (op, w.len()) {
            (OP_CAPABILITY, 2) => {
                caps_end = at + w.len();
                has_cap_shader |= w[1] == CAP_SHADER_NON_UNIFORM;
                has_cap_ubo |= w[1] == CAP_UNIFORM_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
                has_cap_ssbo |= w[1] == CAP_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
            }
            (OP_EXTENSION, _) => has_ext |= w[1..] == EXT_DESCRIPTOR_INDEXING,
            (OP_MEMORY_MODEL, _) => seen_memory_model = true,
            (OP_DECORATE, 3) => match w[2] {
                DECORATION_BLOCK => ids.set(w[1], IS_BLOCK),
                DECORATION_BUFFER_BLOCK => ids.set(w[1], IS_BUFFER_BLOCK),
                DECORATION_NON_UNIFORM => ids.set(w[1], HAS_NON_UNIFORM),
                _ => {}
            },
            (OP_TYPE_ARRAY, 4) | (OP_TYPE_RUNTIME_ARRAY, 3) => Ids::put(&mut ids.array_elem, w[1], w[2]),
            (OP_TYPE_POINTER, 4) => Ids::put(&mut ids.pointee, w[1], w[3]),
            (OP_VARIABLE, n) if n >= 4 => {
                Ids::put(&mut ids.var_type, w[2], w[1]);
                Ids::put(&mut ids.var_class, w[2], w[3]);
            }
            (op, n) if (OP_CONSTANT_FIRST..=OP_CONSTANT_LAST).contains(&op) && n >= 3 => ids.set(w[2], IS_CONST),
            _ => {}
        }
        if decl_at.is_none() && seen_memory_model && is_declaration(op) {
            decl_at = Some(at);
        }
    }
    let decl_at = decl_at?;

    // The access chains are in the functions, after all types and variables.
    let mut to_decorate = Vec::new();
    let (mut need_ubo, mut need_ssbo) = (false, false);
    for &(_, op, w) in &insts {
        let selected = match (op, w.len()) {
            (OP_ACCESS_CHAIN | OP_IN_BOUNDS_ACCESS_CHAIN, n) if n >= 4 => {
                let (base, first_index) = (w[3], w.get(4).copied());
                match (ids.block_array_var(base), first_index) {
                    (Some(storage), Some(index)) if !ids.has(index, IS_CONST) => {
                        need_ssbo |= storage;
                        need_ubo |= !storage;
                        true
                    }
                    _ => ids.has(base, SELECTED),
                }
            }
            (OP_COPY_OBJECT, 4) => ids.has(w[3], SELECTED),
            _ => false,
        };
        if selected {
            ids.set(w[2], SELECTED);
            if !ids.has(w[2], HAS_NON_UNIFORM) {
                to_decorate.push(w[2]);
            }
        }
    }
    if to_decorate.is_empty() {
        return None;
    }

    let mut out = Vec::with_capacity(words.len() + 16 + to_decorate.len() * 3);
    out.extend_from_slice(&words[..caps_end]);
    let caps = [
        (!has_cap_shader, CAP_SHADER_NON_UNIFORM),
        (need_ubo && !has_cap_ubo, CAP_UNIFORM_BUFFER_ARRAY_NON_UNIFORM_INDEXING),
        (need_ssbo && !has_cap_ssbo, CAP_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING),
    ];
    for (add, cap) in caps {
        if add {
            out.extend_from_slice(&[(2 << 16) | u32::from(OP_CAPABILITY), cap]);
        }
    }
    if !has_ext {
        out.push(((1 + EXT_DESCRIPTOR_INDEXING.len() as u32) << 16) | u32::from(OP_EXTENSION));
        out.extend_from_slice(&EXT_DESCRIPTOR_INDEXING);
    }
    out.extend_from_slice(&words[caps_end..decl_at]);
    for &id in &to_decorate {
        out.extend_from_slice(&[(3 << 16) | u32::from(OP_DECORATE), id, DECORATION_NON_UNIFORM]);
    }
    out.extend_from_slice(&words[decl_at..]);
    Some(NonUniformPatch {
        words: out,
        chains: to_decorate.len() as u32,
    })
}
