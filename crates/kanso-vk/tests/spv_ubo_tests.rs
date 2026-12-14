use kanso_vk::spv::{
    SPV_DECORATION_ARRAY_STRIDE, SPV_DECORATION_BINDING, SPV_DECORATION_BLOCK, SPV_DECORATION_DESCRIPTOR_SET,
    SPV_DECORATION_OFFSET, SPV_MAGIC, SPV_OP_ACCESS_CHAIN, SPV_OP_CONSTANT, SPV_OP_DECORATE, SPV_OP_FUNCTION,
    SPV_OP_FUNCTION_CALL, SPV_OP_LOAD, SPV_OP_MEMBER_DECORATE, SPV_OP_SELECT, SPV_OP_TYPE_ARRAY, SPV_OP_TYPE_FLOAT,
    SPV_OP_TYPE_INT, SPV_OP_TYPE_POINTER, SPV_OP_TYPE_STRUCT, SPV_OP_TYPE_VECTOR, SPV_OP_U_LESS_THAN,
    SPV_OP_VARIABLE, SPV_SC_UNIFORM,
};
use kanso_vk::spv_ubo::{analyze_ubo_read_bounds, clamp_ubo_dynamic_indices};

fn emit_op(out: &mut Vec<u32>, op: u16, operands: &[u32]) {
    let wc = (operands.len() + 1) as u32;
    out.push((wc << 16) | u32::from(op));
    out.extend_from_slice(operands);
}

fn header_module(body_start_fn: impl FnOnce(&mut Vec<u32>)) -> Vec<u32> {
    let mut w = vec![SPV_MAGIC, 0x0001_0000, 0, 64, 0];
    emit_op(&mut w, SPV_OP_DECORATE, &[18, SPV_DECORATION_DESCRIPTOR_SET, 0]);
    emit_op(&mut w, SPV_OP_DECORATE, &[18, SPV_DECORATION_BINDING, 0]);
    emit_op(&mut w, SPV_OP_DECORATE, &[21, SPV_DECORATION_DESCRIPTOR_SET, 0]);
    emit_op(&mut w, SPV_OP_DECORATE, &[21, SPV_DECORATION_BINDING, 1]);
    emit_op(&mut w, SPV_OP_DECORATE, &[12, SPV_DECORATION_ARRAY_STRIDE, 16]);
    emit_op(&mut w, SPV_OP_DECORATE, &[13, SPV_DECORATION_BLOCK]);
    emit_op(&mut w, SPV_OP_MEMBER_DECORATE, &[13, 0, SPV_DECORATION_OFFSET, 0]);
    emit_op(&mut w, 19, &[1]); // OpTypeVoid
    emit_op(&mut w, 33, &[2, 1]); // OpTypeFunction
    emit_op(&mut w, SPV_OP_TYPE_FLOAT, &[3, 32]);
    emit_op(&mut w, SPV_OP_TYPE_VECTOR, &[4, 3, 4]);
    emit_op(&mut w, SPV_OP_TYPE_INT, &[5, 32, 1]);
    emit_op(&mut w, SPV_OP_CONSTANT, &[5, 10, 4096]);
    emit_op(&mut w, SPV_OP_CONSTANT, &[5, 11, 0]);
    emit_op(&mut w, SPV_OP_TYPE_ARRAY, &[12, 4, 10]); // vec4[4096]
    emit_op(&mut w, SPV_OP_TYPE_STRUCT, &[13, 12]);
    emit_op(&mut w, SPV_OP_CONSTANT, &[5, 14, 5]);
    emit_op(&mut w, SPV_OP_CONSTANT, &[5, 15, 0xFFFF_FFFF]);
    emit_op(&mut w, SPV_OP_TYPE_POINTER, &[17, SPV_SC_UNIFORM, 13]);
    emit_op(&mut w, SPV_OP_TYPE_POINTER, &[19, SPV_SC_UNIFORM, 3]);
    emit_op(&mut w, SPV_OP_TYPE_POINTER, &[20, SPV_SC_UNIFORM, 4]);
    emit_op(&mut w, SPV_OP_TYPE_POINTER, &[22, 7, 5]);
    emit_op(&mut w, SPV_OP_VARIABLE, &[17, 18, SPV_SC_UNIFORM]);
    emit_op(&mut w, SPV_OP_VARIABLE, &[17, 21, SPV_SC_UNIFORM]);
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
        emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 40, 18, 11, 11]);
        emit_op(w, SPV_OP_LOAD, &[4, 41, 40]);
        emit_op(w, SPV_OP_ACCESS_CHAIN, &[19, 42, 18, 11, 14, 11]);
        emit_op(w, SPV_OP_LOAD, &[3, 43, 42]);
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
        emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 40, 18, 11, 15]);
        emit_op(w, SPV_OP_LOAD, &[4, 41, 40]);
        emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 42, 21, 11, 14]);
        emit_op(w, SPV_OP_FUNCTION_CALL, &[1, 43, 30, 42]);
    });
    assert!(analyze_ubo_read_bounds(&spv).is_empty());
}

#[test]
fn clamp_leaves_static_ubo_and_ssbo_untouched() {
    let orig = header_module(|w| {
        emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 40, 18, 11, 14]);
        emit_op(w, SPV_OP_LOAD, &[4, 41, 40]);
    });
    let mut spv = orig.clone();
    assert_eq!(clamp_ubo_dynamic_indices(&mut spv), 0);
    assert_eq!(spv, orig);

    let mut ssbo = vec![SPV_MAGIC, 0x0001_0000, 0, 48, 0];
    emit_op(&mut ssbo, SPV_OP_DECORATE, &[12, SPV_DECORATION_ARRAY_STRIDE, 16]);
    emit_op(&mut ssbo, SPV_OP_DECORATE, &[13, 3]); // BufferBlock
    emit_op(&mut ssbo, SPV_OP_TYPE_INT, &[5, 32, 0]);
    emit_op(&mut ssbo, SPV_OP_TYPE_FLOAT, &[3, 32]);
    emit_op(&mut ssbo, SPV_OP_TYPE_VECTOR, &[4, 3, 4]);
    emit_op(&mut ssbo, SPV_OP_CONSTANT, &[5, 10, 4096]);
    emit_op(&mut ssbo, SPV_OP_CONSTANT, &[5, 11, 0]);
    emit_op(&mut ssbo, SPV_OP_TYPE_ARRAY, &[12, 4, 10]);
    emit_op(&mut ssbo, SPV_OP_TYPE_STRUCT, &[13, 12]);
    emit_op(&mut ssbo, SPV_OP_TYPE_POINTER, &[17, SPV_SC_UNIFORM, 13]);
    emit_op(&mut ssbo, SPV_OP_TYPE_POINTER, &[20, SPV_SC_UNIFORM, 4]);
    emit_op(&mut ssbo, SPV_OP_TYPE_POINTER, &[22, 7, 5]);
    emit_op(&mut ssbo, SPV_OP_VARIABLE, &[17, 18, SPV_SC_UNIFORM]);
    emit_op(&mut ssbo, 19, &[1]);
    emit_op(&mut ssbo, 33, &[2, 1]);
    emit_op(&mut ssbo, SPV_OP_FUNCTION, &[1, 30, 0, 2]);
    emit_op(&mut ssbo, 248, &[31]);
    emit_op(&mut ssbo, SPV_OP_VARIABLE, &[22, 40, 7]);
    emit_op(&mut ssbo, SPV_OP_LOAD, &[5, 41, 40]);
    emit_op(&mut ssbo, SPV_OP_ACCESS_CHAIN, &[20, 42, 18, 11, 41]);
    emit_op(&mut ssbo, 253, &[]);
    emit_op(&mut ssbo, 56, &[]);
    let ssbo_orig = ssbo.clone();
    assert_eq!(clamp_ubo_dynamic_indices(&mut ssbo), 0);
    assert_eq!(ssbo, ssbo_orig);
}

#[test]
fn clamp_rewrites_dynamic_array_and_vector_indices_preserving_static() {
    let mut spv = header_module(|w| {
        emit_op(w, SPV_OP_ACCESS_CHAIN, &[20, 40, 18, 11, 14]);
        emit_op(w, SPV_OP_VARIABLE, &[22, 44, 7]);
        emit_op(w, SPV_OP_LOAD, &[5, 45, 44]);
        emit_op(w, SPV_OP_LOAD, &[5, 46, 44]);
        emit_op(w, SPV_OP_ACCESS_CHAIN, &[19, 47, 21, 11, 45, 46]);
        emit_op(w, SPV_OP_LOAD, &[3, 48, 47]);
    });
    let count = clamp_ubo_dynamic_indices(&mut spv);
    assert_eq!(count, 2);
    assert!(spv[3] > 64);

    let mut uless_count = 0;
    let mut select_count = 0;
    let mut max_4095 = false;
    let mut max_3 = false;
    let mut pos = 5;
    while pos < spv.len() {
        let wc = (spv[pos] >> 16) as usize;
        let op = (spv[pos] & 0xFFFF) as u16;
        match op {
            SPV_OP_CONSTANT if spv[pos + 3] == 4095 => max_4095 = true,
            SPV_OP_CONSTANT if spv[pos + 3] == 3 => max_3 = true,
            SPV_OP_U_LESS_THAN => uless_count += 1,
            SPV_OP_SELECT => select_count += 1,
            SPV_OP_ACCESS_CHAIN if spv[pos + 3] == 18 => {
                assert_eq!(spv[pos + 5], 14);
            }
            SPV_OP_ACCESS_CHAIN if spv[pos + 3] == 21 => {
                assert_ne!(spv[pos + 5], 45);
                assert_ne!(spv[pos + 6], 46);
            }
            _ => {}
        }
        pos += wc;
    }
    assert!(max_4095 && max_3);
    assert_eq!(uless_count, 2);
    assert_eq!(select_count, 2);
}

#[test]
fn clamp_caps_max_index_by_hw_64k_cbuf_limit() {
    let mut spv = vec![SPV_MAGIC, 0x0001_0000, 0, 64, 0];
    emit_op(&mut spv, SPV_OP_DECORATE, &[12, SPV_DECORATION_ARRAY_STRIDE, 32]);
    emit_op(&mut spv, SPV_OP_DECORATE, &[13, SPV_DECORATION_BLOCK]);
    emit_op(&mut spv, 19, &[1]);
    emit_op(&mut spv, 33, &[2, 1]);
    emit_op(&mut spv, SPV_OP_TYPE_FLOAT, &[3, 32]);
    emit_op(&mut spv, SPV_OP_TYPE_VECTOR, &[4, 3, 4]);
    emit_op(&mut spv, SPV_OP_TYPE_INT, &[5, 32, 0]);
    emit_op(&mut spv, SPV_OP_CONSTANT, &[5, 10, 4096]);
    emit_op(&mut spv, SPV_OP_CONSTANT, &[5, 11, 0]);
    emit_op(&mut spv, SPV_OP_TYPE_ARRAY, &[12, 4, 10]);
    emit_op(&mut spv, SPV_OP_TYPE_STRUCT, &[13, 12]);
    emit_op(&mut spv, SPV_OP_TYPE_POINTER, &[17, SPV_SC_UNIFORM, 13]);
    emit_op(&mut spv, SPV_OP_TYPE_POINTER, &[20, SPV_SC_UNIFORM, 4]);
    emit_op(&mut spv, SPV_OP_TYPE_POINTER, &[22, 7, 5]);
    emit_op(&mut spv, SPV_OP_VARIABLE, &[17, 18, SPV_SC_UNIFORM]);
    emit_op(&mut spv, SPV_OP_FUNCTION, &[1, 30, 0, 2]);
    emit_op(&mut spv, 248, &[31]);
    emit_op(&mut spv, SPV_OP_VARIABLE, &[22, 40, 7]);
    emit_op(&mut spv, SPV_OP_LOAD, &[5, 41, 40]);
    emit_op(&mut spv, SPV_OP_ACCESS_CHAIN, &[20, 42, 18, 11, 41]);
    emit_op(&mut spv, 253, &[]);
    emit_op(&mut spv, 56, &[]);

    assert_eq!(clamp_ubo_dynamic_indices(&mut spv), 1);
    let mut saw_2047 = false;
    let mut pos = 5;
    while pos < spv.len() {
        let wc = (spv[pos] >> 16) as usize;
        let op = (spv[pos] & 0xFFFF) as u16;
        if op == SPV_OP_CONSTANT && spv[pos + 3] == 2047 {
            saw_2047 = true;
        }
        pos += wc;
    }
    assert!(saw_2047);
}
