use kanso_vk::spv::{
    SPV_EXEC_VERTEX, SPV_MAGIC, SPV_OP_CONSTANT_NULL, SPV_OP_DECORATE, SPV_OP_ENTRY_POINT, SPV_OP_FUNCTION,
    SPV_OP_LOAD, SPV_OP_STORE, SPV_OP_TYPE_FLOAT, SPV_OP_TYPE_POINTER, SPV_OP_TYPE_VECTOR, SPV_OP_VARIABLE,
};
use kanso_vk::spv_xfb::{inject_transform_feedback, parse_nvn1_tf_layout};

const OP_CAPABILITY: u16 = 17;
const OP_EXECUTION_MODE: u16 = 16;
const OP_EXECUTION_MODE_ID: u16 = 331;
const OP_MEMORY_MODEL: u16 = 14;
const OP_VECTOR_SHUFFLE: u16 = 79;
const OP_COMPOSITE_EXTRACT: u16 = 81;
const OP_RETURN: u16 = 253;
const OP_FUNCTION_END: u16 = 56;
const OP_MEMBER_DECORATE: u16 = 72;
const OP_DECORATION_GROUP: u16 = 73;
const OP_GROUP_DECORATE: u16 = 74;
const OP_GROUP_MEMBER_DECORATE: u16 = 75;
const OP_DECORATE_ID: u32 = 332;
const OP_DECORATE_STRING: u16 = 5632;
const OP_MEMBER_DECORATE_STRING: u16 = 5633;

const SC_OUTPUT: u32 = 3;
const CAP_TRANSFORM_FEEDBACK: u32 = 53;
const EXEC_MODE_XFB: u32 = 11;
const DEC_LOCATION: u32 = 30;
const DEC_XFB_BUFFER: u32 = 36;
const DEC_XFB_STRIDE: u32 = 37;

fn inst_word(op: u16, wc: usize) -> u32 {
    ((wc as u32) << 16) | u32::from(op)
}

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

#[test]
fn parses_valid_nvn1_tf_layout_and_rejects_empty_or_malformed() {
    let mut ctl = vec![0u8; 0x880];
    assert_eq!(parse_nvn1_tf_layout(&ctl), None);

    ctl[0x6dc..0x6de].copy_from_slice(&12u16.to_le_bytes());
    ctl[0x6de..0x6e0].copy_from_slice(&4u16.to_le_bytes());
    ctl[0x6e0..0x6e2].copy_from_slice(&4u16.to_le_bytes());
    ctl[0x6e8] = 1;
    ctl[0x6e9] = 1;
    ctl[0x6ea] = 1;
    ctl[0x0dc] = 32;
    ctl[0x4dc] = 3;
    ctl[0x0dc + 0x80] = 33;
    ctl[0x4dc + 0x80] = 1;
    ctl[0x0dc + 0x100] = 34;
    ctl[0x4dc + 0x100] = 1;

    let tf = parse_nvn1_tf_layout(&ctl).expect("valid TF layout");
    assert_eq!(tf.max_buffer_count(), 3);
    assert_eq!(tf.buffers[0].stride, 12);
    assert_eq!(tf.buffers[0].locs[0], 0);
    assert_eq!(tf.buffers[0].sizes[0], 3);
    assert_eq!(tf.buffers[1].locs[0], 1);
    assert_eq!(tf.buffers[2].locs[0], 2);

    ctl[0x6dc..0x6de].copy_from_slice(&16u16.to_le_bytes());
    assert_eq!(parse_nvn1_tf_layout(&ctl), None);
}

fn build_sample_vs_spirv() -> Vec<u32> {
    vec![
        SPV_MAGIC,
        0x0001_0000,
        0,
        12,
        0,
        inst_word(OP_CAPABILITY, 2),
        1,
        inst_word(OP_MEMORY_MODEL, 3),
        0,
        1,
        inst_word(SPV_OP_ENTRY_POINT, 8),
        SPV_EXEC_VERTEX,
        1,
        u32::from_le_bytes(*b"main"),
        0,
        5,
        6,
        7,
        inst_word(SPV_OP_DECORATE, 4),
        5,
        DEC_LOCATION,
        0,
        inst_word(SPV_OP_DECORATE, 4),
        6,
        DEC_LOCATION,
        1,
        inst_word(SPV_OP_DECORATE, 4),
        7,
        DEC_LOCATION,
        2,
        inst_word(SPV_OP_TYPE_FLOAT, 3),
        2,
        32,
        inst_word(SPV_OP_TYPE_VECTOR, 4),
        3,
        2,
        4,
        inst_word(SPV_OP_TYPE_POINTER, 4),
        4,
        SC_OUTPUT,
        3,
        inst_word(SPV_OP_CONSTANT_NULL, 3),
        3,
        11,
        inst_word(SPV_OP_VARIABLE, 4),
        4,
        5,
        SC_OUTPUT,
        inst_word(SPV_OP_VARIABLE, 4),
        4,
        6,
        SC_OUTPUT,
        inst_word(SPV_OP_VARIABLE, 4),
        4,
        7,
        SC_OUTPUT,
        inst_word(19, 2),
        8,
        inst_word(33, 3),
        9,
        8,
        inst_word(SPV_OP_FUNCTION, 5),
        8,
        1,
        0,
        9,
        inst_word(248, 2),
        10,
        inst_word(SPV_OP_STORE, 3),
        5,
        11,
        inst_word(OP_RETURN, 1),
        inst_word(OP_FUNCTION_END, 1),
    ]
}

#[test]
fn inject_transform_feedback_adds_xfb_cap_mode_decorations_and_return_copies() {
    let mut ctl = vec![0u8; 0x880];
    ctl[0x6dc..0x6de].copy_from_slice(&12u16.to_le_bytes());
    ctl[0x6de..0x6e0].copy_from_slice(&4u16.to_le_bytes());
    ctl[0x6e0..0x6e2].copy_from_slice(&4u16.to_le_bytes());
    ctl[0x6e8] = 1;
    ctl[0x6e9] = 1;
    ctl[0x6ea] = 1;
    ctl[0x0dc] = 32;
    ctl[0x4dc] = 3;
    ctl[0x0dc + 0x80] = 33;
    ctl[0x4dc + 0x80] = 1;
    ctl[0x0dc + 0x100] = 34;
    ctl[0x4dc + 0x100] = 1;

    let tf = parse_nvn1_tf_layout(&ctl).unwrap();
    let mut spv = build_sample_vs_spirv();
    assert!(inject_transform_feedback(&mut spv, &tf));

    let bound = spv[3];
    let mut pos = 5usize;
    let mut caps = Vec::new();
    let mut execs = Vec::new();
    let mut decs = Vec::new();
    let mut seen_fn = false;
    let mut prev_rank = 0u8;
    let mut loads = 0u32;
    let mut shuffles = 0u32;
    let mut extracts = 0u32;
    let mut stores = 0u32;

    while pos < spv.len() {
        let w0 = spv[pos];
        let wc = (w0 >> 16) as usize;
        let op = (w0 & 0xffff) as u16;
        assert!(wc > 0 && pos + wc <= spv.len());
        let rank = if op == OP_CAPABILITY {
            1
        } else if op == OP_MEMORY_MODEL {
            2
        } else if op == SPV_OP_ENTRY_POINT {
            3
        } else if op == OP_EXECUTION_MODE || op == OP_EXECUTION_MODE_ID {
            4
        } else if is_annotation_op(op) {
            5
        } else if op == SPV_OP_FUNCTION || seen_fn {
            seen_fn = true;
            7
        } else {
            6
        };
        assert!(rank >= prev_rank, "SPIR-V section order violated at pos {pos}: op={op}");
        prev_rank = rank;

        match op {
            OP_CAPABILITY => caps.push(spv[pos + 1]),
            OP_EXECUTION_MODE => execs.push((spv[pos + 1], spv[pos + 2])),
            SPV_OP_DECORATE if wc >= 4 => decs.push((spv[pos + 1], spv[pos + 2], spv[pos + 3])),
            SPV_OP_LOAD => loads += 1,
            OP_VECTOR_SHUFFLE => shuffles += 1,
            OP_COMPOSITE_EXTRACT => extracts += 1,
            SPV_OP_STORE => stores += 1,
            _ => {}
        }
        assert!(wc == 1 || matches!(op, OP_CAPABILITY | OP_MEMORY_MODEL) || spv[pos + 1] < bound);
        pos += wc;
    }

    assert!(caps.contains(&CAP_TRANSFORM_FEEDBACK));
    assert!(execs.contains(&(1, EXEC_MODE_XFB)));
    assert!(decs.iter().any(|&(_, d, v)| d == DEC_XFB_BUFFER && v == 0));
    assert!(decs.iter().any(|&(_, d, v)| d == DEC_XFB_BUFFER && v == 1));
    assert!(decs.iter().any(|&(_, d, v)| d == DEC_XFB_BUFFER && v == 2));
    assert!(decs.iter().any(|&(_, d, v)| d == DEC_XFB_STRIDE && v == 12));
    assert_eq!(loads, 3);
    assert_eq!(shuffles, 1);
    assert_eq!(extracts, 2);
    assert_eq!(stores, 4);

    if let Ok(status_check) = std::process::Command::new("spirv-val").arg("--version").output() {
        if status_check.status.success() {
            let tmp = std::env::temp_dir().join(format!("kanso_xfb_test_{}.spv", std::process::id()));
            let mut bytes = Vec::with_capacity(spv.len() * 4);
            for w in &spv {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
            std::fs::write(&tmp, &bytes).unwrap();
            let val_out = std::process::Command::new("spirv-val")
                .args(["--target-env", "vulkan1.2"])
                .arg(&tmp)
                .output()
                .unwrap();
            let _ = std::fs::remove_file(&tmp);
            assert!(
                val_out.status.success(),
                "spirv-val failed: {}",
                String::from_utf8_lossy(&val_out.stderr)
            );
        }
    }
}
