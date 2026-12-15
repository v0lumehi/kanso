use kanso_vk::mem::{
    align_up_u64, MemReq, SlabAllocPlan, SlabAllocator, MAX_MEM_SLABS, MAX_SPANS_PER_SLAB, MEM_SLAB_SIZE,
    MIN_IMAGE_ALIGN,
};
use kanso_vk::spv::{
    desc_type_for_kind, detect_spv_execution_model, detect_spv_stage, find_texel_buffer_bindings,
    patch_fragment_spv_descriptor_set, patch_spv_descriptor_set, vk_shader_stage_bit, ShaderBindingRecord,
    SPV_DIM_BUFFER, SPV_EXEC_FRAGMENT, SPV_EXEC_GEOMETRY, SPV_EXEC_GL_COMPUTE, SPV_EXEC_VERTEX, SPV_MAGIC,
    SPV_OP_DECORATE, SPV_OP_TYPE_ARRAY, SPV_OP_TYPE_IMAGE, SPV_OP_TYPE_POINTER, SPV_OP_VARIABLE,
    SPV_SC_UNIFORM_CONSTANT, VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
    VK_DESCRIPTOR_TYPE_SAMPLER, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
    VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER, VK_SHADER_STAGE_COMPUTE_BIT, VK_SHADER_STAGE_FRAGMENT_BIT,
    VK_SHADER_STAGE_VERTEX_BIT,
};

#[test]
fn slab_allocator_alignment_carve_coalesce_and_hysteresis() {
    assert_eq!(align_up_u64(1, 256), 256);
    assert_eq!(align_up_u64(256, 256), 256);
    assert_eq!(align_up_u64(257, 0), 257);

    let mut alloc = SlabAllocator::<u32>::new();
    let p0 = alloc.plan_alloc(MemReq { size: 0, alignment: 64, mem_type: 1 });
    let SlabAllocPlan::NeedNewSlab { slab_idx, size, cap, dedicated, .. } = p0 else {
        panic!("expected NeedNewSlab");
    };
    assert_eq!(size, MIN_IMAGE_ALIGN);
    assert_eq!(cap, MEM_SLAB_SIZE);
    assert!(!dedicated);
    assert!(alloc.commit_new_slab(slab_idx, 1, 100, size, cap, dedicated));

    let p1 = alloc.plan_alloc(MemReq { size: 1024, alignment: 512, mem_type: 1 });
    let SlabAllocPlan::Suballocated { mem, off: off1, slab_idx: s1, size: sz1 } = p1 else {
        panic!("expected Suballocated");
    };
    assert_eq!(mem, 100);
    assert_eq!(off1, 512);
    assert_eq!(s1, slab_idx);
    assert_eq!(sz1, 1024);

    // Next aligned allocation at 256 carves the leading [256..512) hole.
    let p2 = alloc.plan_alloc(MemReq { size: 256, alignment: 256, mem_type: 1 });
    assert_eq!(p2, SlabAllocPlan::Suballocated { mem: 100, off: 256, slab_idx, size: 256 });

    // Freeing [0..256) and [512..1536) leaves [256..512) occupied, then freeing [256..512)
    // coalesces both sides. Wait until slab drops to 0 allocs -> kept under <= 2 empty hysteresis.
    assert_eq!(alloc.free(slab_idx as i16, 0, 256), None);
    assert_eq!(alloc.free(slab_idx as i16, 512, 1024), None);
    assert_eq!(alloc.slab(slab_idx as usize).expect("slab").spans.len(), 2);
    assert_eq!(alloc.free(slab_idx as i16, 256, 256), None);
    assert_eq!(alloc.stats(), (1, MEM_SLAB_SIZE));
}

#[test]
fn slab_allocator_empty_hysteresis_and_dedicated_release() {
    let mut alloc = SlabAllocator::<u32>::new();

    // Dedicated allocation > 8 MiB releases immediately on free.
    let big = alloc.plan_alloc(MemReq { size: MEM_SLAB_SIZE + 4096, alignment: 4096, mem_type: 0 });
    let SlabAllocPlan::NeedNewSlab { slab_idx: big_idx, size, cap, dedicated, .. } = big else {
        panic!("expected NeedNewSlab");
    };
    assert!(dedicated);
    assert!(alloc.commit_new_slab(big_idx, 0, 999, size, cap, dedicated));
    assert_eq!(alloc.free(big_idx as i16, 0, size), Some(999));
    assert_eq!(alloc.stats(), (0, 0));

    // Three pooled slabs of over half MEM_SLAB_SIZE -> cannot share one slab.
    let over_half = (MEM_SLAB_SIZE / 2) + 1024 * 1024;
    let mut indices = [0u16; 3];
    for (i, slot) in indices.iter_mut().enumerate() {
        let plan = alloc.plan_alloc(MemReq { size: over_half, alignment: 256, mem_type: 2 });
        let SlabAllocPlan::NeedNewSlab { slab_idx, size, cap, dedicated, .. } = plan else {
            panic!("expected new slab");
        };
        assert!(alloc.commit_new_slab(slab_idx, 2, 10 + i as u32, size, cap, dedicated));
        *slot = slab_idx;
    }
    assert_eq!(alloc.free(indices[0] as i16, 0, over_half), None);
    assert_eq!(alloc.free(indices[1] as i16, 0, over_half), None);
    // 3rd empty slab of same mem_type exceeds hysteresis (2) -> released!
    assert_eq!(alloc.free(indices[2] as i16, 0, over_half), Some(12));
    assert_eq!(alloc.stats(), (2, 2 * MEM_SLAB_SIZE));

    let drained = alloc.destroy_all();
    assert_eq!(drained.len(), 2);
    assert_eq!(alloc.stats(), (0, 0));

    // Three 0x480000 (4.5 MiB) images with 0x2000 alignment pack into a single 16 MiB slab.
    let mut depth_alloc = SlabAllocator::<u32>::new();
    let p0 = depth_alloc.plan_alloc(MemReq { size: 0x48_0000, alignment: 0x2000, mem_type: 0 });
    let SlabAllocPlan::NeedNewSlab { slab_idx, size, cap, dedicated, .. } = p0 else {
        panic!("expected NeedNewSlab for first 4.5 MiB image");
    };
    assert!(!dedicated);
    assert!(depth_alloc.commit_new_slab(slab_idx, 0, 777, size, cap, dedicated));
    let p1 = depth_alloc.plan_alloc(MemReq { size: 0x48_0000, alignment: 0x2000, mem_type: 0 });
    assert!(matches!(p1, SlabAllocPlan::Suballocated { slab_idx: s, .. } if s == slab_idx));
    let p2 = depth_alloc.plan_alloc(MemReq { size: 0x48_0000, alignment: 0x2000, mem_type: 0 });
    assert!(matches!(p2, SlabAllocPlan::Suballocated { slab_idx: s, .. } if s == slab_idx));
    assert_eq!(depth_alloc.stats(), (1, MEM_SLAB_SIZE));
}

#[test]
fn slab_allocator_span_limit_and_out_of_slabs() {
    let mut alloc = SlabAllocator::<u32>::new();
    for i in 0..MAX_MEM_SLABS {
        let p = alloc.plan_alloc(MemReq { size: MEM_SLAB_SIZE + 256, alignment: 256, mem_type: 0 });
        let SlabAllocPlan::NeedNewSlab { slab_idx, size, cap, dedicated, .. } = p else {
            panic!("expected NeedNewSlab");
        };
        assert!(alloc.commit_new_slab(slab_idx, 0, i as u32 + 1, size, cap, dedicated));
    }
    assert_eq!(alloc.plan_alloc(MemReq { size: 1024, alignment: 256, mem_type: 0 }), SlabAllocPlan::OutOfSlabs);

    let mut alloc2 = SlabAllocator::<u32>::new();
    let p = alloc2.plan_alloc(MemReq { size: 256, alignment: 256, mem_type: 0 });
    let SlabAllocPlan::NeedNewSlab { slab_idx, size, cap, dedicated, .. } = p else {
        panic!("expected slab");
    };
    assert!(alloc2.commit_new_slab(slab_idx, 0, 1, size, cap, dedicated));
    // Carve alternating holes until MAX_SPANS_PER_SLAB is reached.
    for k in 1..(MAX_SPANS_PER_SLAB * 2) {
        let _ = alloc2.plan_alloc(MemReq { size: 256, alignment: 256, mem_type: 0 });
        if k % 2 == 1 {
            alloc2.free(slab_idx as i16, (k as u64) * 256, 256);
        }
    }
    assert!(alloc2.slab(slab_idx as usize).expect("slab").spans.len() <= MAX_SPANS_PER_SLAB);
}

#[test]
fn spv_descriptor_patching_stage_detection_and_bindings() {
    assert_eq!(desc_type_for_kind(0), VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER);
    assert_eq!(desc_type_for_kind(1), VK_DESCRIPTOR_TYPE_STORAGE_BUFFER);
    assert_eq!(desc_type_for_kind(2), VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE);
    assert_eq!(desc_type_for_kind(3), VK_DESCRIPTOR_TYPE_SAMPLER);
    assert_eq!(desc_type_for_kind(4), VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER);
    assert_eq!(desc_type_for_kind(5), VK_DESCRIPTOR_TYPE_STORAGE_IMAGE);
    assert_eq!(desc_type_for_kind(255), VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER);

    assert_eq!(vk_shader_stage_bit(0), VK_SHADER_STAGE_VERTEX_BIT);
    assert_eq!(vk_shader_stage_bit(1), VK_SHADER_STAGE_FRAGMENT_BIT);
    assert_eq!(vk_shader_stage_bit(2), VK_SHADER_STAGE_COMPUTE_BIT);
    assert_eq!(vk_shader_stage_bit(3), kanso_vk::spv::VK_SHADER_STAGE_GEOMETRY_BIT);

    // SPIR-V: header (5), OpEntryPoint Vertex (3), OpDecorate %10 DescriptorSet 0 (4),
    // OpDecorate %11 DescriptorSet 2 (4), OpDecorate %12 Binding 0 (4).
    let mut words = [
        SPV_MAGIC,
        0x0001_0600,
        0,
        20,
        0,
        (3u32 << 16) | 15,
        SPV_EXEC_VERTEX,
        1,
        (4u32 << 16) | 71,
        10,
        34,
        0,
        (4u32 << 16) | 71,
        11,
        34,
        2,
        (4u32 << 16) | 71,
        12,
        33,
        0,
    ];
    assert_eq!(detect_spv_stage(&words), 1);
    assert_eq!(detect_spv_execution_model(&words), Some(SPV_EXEC_VERTEX));
    assert_eq!(patch_fragment_spv_descriptor_set(&mut words), 1);
    assert_eq!(words[11], 1);
    assert_eq!(words[15], 2);
    assert_eq!(words[19], 0);

    // Geometry / Fragment / Compute / Invalid
    let gs = [SPV_MAGIC, 0x10500, 0, 10, 0, (3 << 16) | 15, SPV_EXEC_GEOMETRY, 1];
    assert_eq!(detect_spv_stage(&gs), 2);
    let fs = [SPV_MAGIC, 0x10500, 0, 10, 0, (3 << 16) | 15, SPV_EXEC_FRAGMENT, 1];
    assert_eq!(detect_spv_stage(&fs), 0);
    let cs = [SPV_MAGIC, 0x10500, 0, 10, 0, (3 << 16) | 15, SPV_EXEC_GL_COMPUTE, 1];
    assert_eq!(detect_spv_execution_model(&cs), Some(SPV_EXEC_GL_COMPUTE));
    assert_eq!(detect_spv_stage(&[0, 1, 2, 3, 4]), 0);

    // Zero-word-count safety
    let mut malformed = [SPV_MAGIC, 0, 0, 1, 0, 0];
    assert_eq!(patch_fragment_spv_descriptor_set(&mut malformed), 0);

    let mut rec = [0u8; 24];
    rec[0..4].copy_from_slice(&0u32.to_le_bytes());
    rec[4..8].copy_from_slice(&3u32.to_le_bytes());
    rec[8] = 5; // STORAGE_IMAGE
    rec[9] = 1; // writable
    rec[16..20].copy_from_slice(&2i32.to_le_bytes());
    rec[20..24].copy_from_slice(&64u32.to_le_bytes());
    let fs_b = ShaderBindingRecord::parse_24b(&rec, 1).expect("fs binding");
    assert_eq!(fs_b.set, 1);
    assert_eq!(fs_b.kind, 5);
    assert_eq!(fs_b.writable, 1);
    let cs_b = ShaderBindingRecord::parse_24b(&rec, 2).expect("cs binding");
    assert_eq!(cs_b.set, 0);
}

#[test]
fn a_binding_record_names_the_table_of_its_texture_and_its_separate_sampler() {
    use kanso_vk::spv::{TexSlot, SEP_TEX_SLOT0};

    let record = |slot: i32, sampler_plus_one: u16| {
        let mut rec = [0u8; 24];
        rec[8] = 4; // COMBINED_IMAGE_SAMPLER
        rec[10..12].copy_from_slice(&sampler_plus_one.to_le_bytes());
        rec[16..20].copy_from_slice(&slot.to_le_bytes());
        ShaderBindingRecord::parse_24b(&rec, 1).expect("binding")
    };

    // A slot below the separate textures is a texture bound with its sampler.
    let combined = record(5, 0);
    assert_eq!(combined.tex_slot(), TexSlot::Combined(5));
    assert_eq!(combined.sampler_slot, -1);
    assert_eq!(combined.sep_sampler_index(), None);

    // The first separate texture, sampled with separate sampler 3.
    let separate = record(SEP_TEX_SLOT0 as i32, 4);
    assert_eq!(separate.tex_slot(), TexSlot::Separate(0));
    assert_eq!(separate.sep_sampler_index(), Some(3));
    assert_eq!(record(128 + 127, 128).tex_slot(), TexSlot::Separate(127));
    assert_eq!(record(128 + 127, 128).sep_sampler_index(), Some(127));

    // No slot, a slot between the tables and a slot or sampler past the tables.
    assert_eq!(record(-1, 0).tex_slot(), TexSlot::None);
    assert_eq!(record(64, 0).tex_slot(), TexSlot::None);
    assert_eq!(record(127, 0).tex_slot(), TexSlot::None);
    assert_eq!(record(256, 0).tex_slot(), TexSlot::None);
    assert_eq!(record(128, 129).sep_sampler_index(), None);
}

#[test]
fn legacy_smash_normal_shader_reads_index_pairs_before_vertex_positions() {
    use kanso_vk::spv::fix_legacy_adjacency_slots;
    let key = 0x38f5_7392_f72e_39eau64.to_be_bytes();
    let ssbo = |binding: u32, slot: i32| {
        let mut bytes = [0; 24];
        bytes[4..8].copy_from_slice(&binding.to_le_bytes());
        bytes[8] = 1;
        bytes[16..20].copy_from_slice(&slot.to_le_bytes());
        ShaderBindingRecord::parse_24b(&bytes, 0).unwrap()
    };
    let old = [ssbo(4, 0), ssbo(5, 1)];
    let mut records = old;
    fix_legacy_adjacency_slots([0; 8], &mut records);
    assert_eq!(records, old);
    fix_legacy_adjacency_slots(key, &mut records);
    // These are the ranges bound by the game in the two captured draws.
    let sizes = [562688, 168804];
    assert_eq!(sizes[records[0].nvn_slot as usize], 168804);
    assert_eq!(sizes[records[1].nvn_slot as usize], 562688);
    fix_legacy_adjacency_slots(key, &mut records);
    assert_eq!(records, [ssbo(4, 1), ssbo(5, 0)]);
    let mut writable = old;
    writable[1].writable = 1;
    let mut untouched = writable;
    fix_legacy_adjacency_slots(key, &mut untouched);
    assert_eq!(untouched, writable);
}

#[test]
fn octopath_legacy_light_shader_uses_the_shadow_sampler_only_for_the_cube() {
    use kanso_vk::spv::resolve_texture_bindings;

    // Binding 4 of Octopath II's light pass reads separate texture 0 with comparison
    // sampler 1. Bindings 2 and 3 read different textures with regular sampler 0.
    let mut words = vec![SPV_MAGIC, 0x10500, 0, 32, 0];
    let mut records = Vec::new();
    for (binding, texture, name) in [
        (2u32, 132i32, "fp_t_cb196610_10568062"),
        (3, 131, "fp_t_cb196610_10568060"),
        (4, 128, "fp_t_cb196610_1057005A"),
    ] {
        let id = binding + 12;
        let mut bytes = name.as_bytes().to_vec();
        bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
        words.extend([((2 + bytes.len() as u32 / 4) << 16) | 5, id]);
        words.extend(bytes.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes));
        let mut record = [0u8; 24];
        record[4..8].copy_from_slice(&binding.to_le_bytes());
        record[8] = 4;
        record[16..20].copy_from_slice(&texture.to_le_bytes());
        records.push(ShaderBindingRecord::parse_24b(&record, 1).unwrap());
    }
    for binding in (2..=4).rev() {
        let id = binding + 12;
        words.extend([(4 << 16) | 71, id, 34, 1, (4 << 16) | 71, id, 33, binding]);
    }
    for id in 14..=16 {
        words.extend([(4 << 16) | 59, 10, id, 0]);
    }
    let mut mismatched = records.clone();
    mismatched[0].set = 0;
    mismatched[1].nvn_slot = 129;
    mismatched[2].sampler_slot = 6;
    resolve_texture_bindings(&words, &mut mismatched);
    assert_eq!(mismatched.iter().map(|b| b.sampler_slot).collect::<Vec<_>>(), [-1, -1, 6]);
    resolve_texture_bindings(&words, &mut records);
    assert_eq!(records.iter().map(|b| b.sampler_slot).collect::<Vec<_>>(), [0, 0, 1]);
}

#[test]
fn resolve_texture_bindings_marks_cube_and_cube_array_expected_view() {
    use kanso_vk::spv::{resolve_texture_bindings, EXPECTED_VIEW_ANY, EXPECTED_VIEW_CUBE, EXPECTED_VIEW_CUBE_ARRAY};

    // Types:
    //   1: f32
    //   2: OpTypeImage(f32, Dim=2D(1), arrayed=0)
    //   3: OpTypeSampledImage(2)
    //   4: OpTypePointer(UniformConstant=0, 3)
    //   5: OpTypeImage(f32, Dim=Cube(3), arrayed=0)
    //   6: OpTypeSampledImage(5)
    //   7: OpTypePointer(UniformConstant=0, 6)
    //   8: OpTypeImage(f32, Dim=Cube(3), arrayed=1)
    //   9: OpTypeSampledImage(8)
    //  10: OpTypePointer(UniformConstant=0, 9)
    // Variables: 20 -> binding 1 (2D), 21 -> binding 2 (Cube), 22 -> binding 6 (CubeArray), all DescriptorSet 1
    let mut words = vec![
        SPV_MAGIC,
        0x10500,
        0,
        32,
        0,
        (3 << 16) | 22,
        1,
        32, // OpTypeFloat
        // Images (wc = 9: op, res_id, sampled_type, dim, depth, arrayed, ms, sampled, format)
        (9 << 16) | 25,
        2,
        1,
        1,
        0,
        0,
        0,
        1,
        0, // 2D
        (9 << 16) | 25,
        5,
        1,
        3,
        0,
        0,
        0,
        1,
        0, // Cube
        (9 << 16) | 25,
        8,
        1,
        3,
        0,
        1,
        0,
        1,
        0, // CubeArray
        // SampledImage
        (3 << 16) | 27,
        3,
        2,
        (3 << 16) | 27,
        6,
        5,
        (3 << 16) | 27,
        9,
        8,
        // Pointers (UniformConstant = 0)
        (4 << 16) | 32,
        4,
        0,
        3,
        (4 << 16) | 32,
        7,
        0,
        6,
        (4 << 16) | 32,
        10,
        0,
        9,
        // Variables (UniformConstant = 0)
        (4 << 16) | 59,
        4,
        20,
        0,
        (4 << 16) | 59,
        7,
        21,
        0,
        (4 << 16) | 59,
        10,
        22,
        0,
    ];
    for (var_id, binding) in [(20u32, 1u32), (21, 2), (22, 6)] {
        words.extend([(4 << 16) | 71, var_id, 34, 1, (4 << 16) | 71, var_id, 33, binding]);
    }
    let make_rec = |binding: u32, slot: i32| {
        let mut r = [0u8; 24];
        r[4..8].copy_from_slice(&binding.to_le_bytes());
        r[8] = 4;
        r[16..20].copy_from_slice(&slot.to_le_bytes());
        ShaderBindingRecord::parse_24b(&r, 1).unwrap()
    };
    let mut recs = vec![make_rec(1, 0), make_rec(2, 1), make_rec(6, 4)];
    let texel_bufs = resolve_texture_bindings(&words, &mut recs);
    assert!(texel_bufs.is_empty());
    assert_eq!(recs[0].expected_view, EXPECTED_VIEW_ANY);
    assert_eq!(recs[1].expected_view, EXPECTED_VIEW_CUBE);
    assert_eq!(recs[2].expected_view, EXPECTED_VIEW_CUBE_ARRAY);
}

#[test]
fn regression_slab_free_u64_max_and_spv_wc1_entry_point() {
    let mut alloc = SlabAllocator::<u32>::new();
    let SlabAllocPlan::NeedNewSlab { slab_idx, size, cap, dedicated, .. } =
        alloc.plan_alloc(MemReq { size: 1024, alignment: 256, mem_type: 0 })
    else {
        panic!("expected NeedNewSlab");
    };
    assert!(alloc.commit_new_slab(slab_idx, 0, 1, size, cap, dedicated));
    assert!(matches!(
        alloc.plan_alloc(MemReq { size: 1024, alignment: 256, mem_type: 0 }),
        SlabAllocPlan::Suballocated { .. }
    ));
    // alloc_count >= 2: freeing (off=1, size=u64::MAX) must not panic on off + size overflow.
    assert_eq!(alloc.free(slab_idx as i16, 1, u64::MAX), None);

    // Malformed wc=1 OpEntryPoint must NOT read the next instruction's header as ExecutionModel.
    // Next instruction has header word 0 (== SPV_EXEC_VERTEX) or (1<<16)|3 (== 0x10003).
    let wc1_spv = [SPV_MAGIC, 0x10500, 0, 10, 0, (1u32 << 16) | 15, SPV_EXEC_VERTEX];
    assert_eq!(detect_spv_stage(&wc1_spv), 0);
    assert_eq!(detect_spv_execution_model(&wc1_spv), None);
}

#[test]
fn slab_allocator_rejects_double_free_and_preserves_live_bytes_on_max_release() {
    let mut alloc = SlabAllocator::<u32>::new();
    let SlabAllocPlan::NeedNewSlab { slab_idx, size, cap, dedicated, .. } =
        alloc.plan_alloc(MemReq { size: 0x1000, alignment: 256, mem_type: 0 })
    else {
        panic!("expected NeedNewSlab");
    };
    assert!(alloc.commit_new_slab(slab_idx, 0, 10, size, cap, dedicated));

    let SlabAllocPlan::Suballocated { off: live_off, .. } =
        alloc.plan_alloc(MemReq { size: 0x1000, alignment: 256, mem_type: 0 })
    else {
        panic!("expected Suballocated");
    };
    assert_eq!(live_off, 0x1000);

    // Free [0..0x1000), then double-free [0..0x1000) and invalid overlapping [0x800..0x1000):
    // alloc_count must remain 1 and live allocation [0x1000..0x2000) must not be wiped.
    assert_eq!(alloc.free(slab_idx as i16, 0, 0x1000), None);
    assert_eq!(alloc.slab(slab_idx as usize).expect("slab").alloc_count, 1);
    assert_eq!(alloc.free(slab_idx as i16, 0, 0x1000), None);
    assert_eq!(alloc.free(slab_idx as i16, 0x800, 0x800), None);
    assert_eq!(alloc.slab(slab_idx as usize).expect("slab").alloc_count, 1);

    let SlabAllocPlan::Suballocated { off: next_off, .. } =
        alloc.plan_alloc(MemReq { size: 0x2000, alignment: 256, mem_type: 0 })
    else {
        panic!("expected Suballocated");
    };
    assert_eq!(next_off, 0x2000, "must not alias live [0x1000..0x2000)");

    // Dedicated u64::MAX slab release must recompute slab_bytes from remaining live slabs.
    let SlabAllocPlan::NeedNewSlab { slab_idx: max_idx, size: max_sz, cap: max_cap, dedicated: max_ded, .. } =
        alloc.plan_alloc(MemReq { size: u64::MAX, alignment: 256, mem_type: 0 })
    else {
        panic!("expected NeedNewSlab for u64::MAX");
    };
    assert!(max_ded);
    assert!(alloc.commit_new_slab(max_idx, 0, 20, max_sz, max_cap, max_ded));
    assert_eq!(alloc.free(max_idx as i16, 0, u64::MAX), Some(20));
    assert_eq!(alloc.stats(), (1, MEM_SLAB_SIZE));
}

#[test]
fn spv_gs_descriptor_set_patch_and_texel_buffer_detection() {
    // Minimal SPIR-V containing:
    // - %10 (storage buffer texel image: Dim=Buffer(5), Sampled=2) at set 0, binding 4
    // - %11 (uniform texel buffer: OpTypeArray of Dim=Buffer(5), Sampled=1) at set 1, binding 7
    // - %12 (2D sampled image: Dim=2D(1), Sampled=1) at set 0, binding 2 (must NOT match)
    let mut spv = vec![
        SPV_MAGIC,
        0x10500,
        0,
        32,
        0,
        // OpDecorate %10 DescriptorSet 0
        (4 << 16) | (SPV_OP_DECORATE as u32),
        10,
        34,
        0,
        // OpDecorate %10 Binding 4
        (4 << 16) | (SPV_OP_DECORATE as u32),
        10,
        33,
        4,
        // OpDecorate %11 DescriptorSet 1
        (4 << 16) | (SPV_OP_DECORATE as u32),
        11,
        34,
        1,
        // OpDecorate %11 Binding 7
        (4 << 16) | (SPV_OP_DECORATE as u32),
        11,
        33,
        7,
        // OpDecorate %12 DescriptorSet 0
        (4 << 16) | (SPV_OP_DECORATE as u32),
        12,
        34,
        0,
        // OpDecorate %12 Binding 2
        (4 << 16) | (SPV_OP_DECORATE as u32),
        12,
        33,
        2,
        // %20 = OpTypeImage %uint Dim=Buffer(5) Depth=0 Arrayed=0 MS=0 Sampled=2 Format=R32ui
        (9 << 16) | (SPV_OP_TYPE_IMAGE as u32),
        20,
        1,
        SPV_DIM_BUFFER,
        0,
        0,
        0,
        2,
        33,
        // %21 = OpTypePointer UniformConstant %20
        (4 << 16) | (SPV_OP_TYPE_POINTER as u32),
        21,
        SPV_SC_UNIFORM_CONSTANT,
        20,
        // %22 = OpTypeImage %float Dim=Buffer(5) Depth=0 Arrayed=0 MS=0 Sampled=1 Format=Unknown
        (9 << 16) | (SPV_OP_TYPE_IMAGE as u32),
        22,
        2,
        SPV_DIM_BUFFER,
        0,
        0,
        0,
        1,
        0,
        // %23 = OpTypeArray %22 %len
        (4 << 16) | (SPV_OP_TYPE_ARRAY as u32),
        23,
        22,
        3,
        // %24 = OpTypePointer UniformConstant %23
        (4 << 16) | (SPV_OP_TYPE_POINTER as u32),
        24,
        SPV_SC_UNIFORM_CONSTANT,
        23,
        // %25 = OpTypeImage %float Dim=2D(1) ... Sampled=1
        (9 << 16) | (SPV_OP_TYPE_IMAGE as u32),
        25,
        2,
        1,
        0,
        0,
        0,
        1,
        0,
        // %26 = OpTypePointer UniformConstant %25
        (4 << 16) | (SPV_OP_TYPE_POINTER as u32),
        26,
        SPV_SC_UNIFORM_CONSTANT,
        25,
        // Variables: %10 -> %21, %11 -> %24, %12 -> %26
        (4 << 16) | (SPV_OP_VARIABLE as u32),
        21,
        10,
        SPV_SC_UNIFORM_CONSTANT,
        (4 << 16) | (SPV_OP_VARIABLE as u32),
        24,
        11,
        SPV_SC_UNIFORM_CONSTANT,
        (4 << 16) | (SPV_OP_VARIABLE as u32),
        26,
        12,
        SPV_SC_UNIFORM_CONSTANT,
    ];

    let tb = find_texel_buffer_bindings(&spv);
    assert_eq!(tb, vec![(0, 4, true), (1, 7, false)]);

    // Geometry stage patches set 0 -> 2 without altering set 1
    assert_eq!(patch_spv_descriptor_set(&mut spv, 2), 2);
    let tb_after = find_texel_buffer_bindings(&spv);
    assert_eq!(tb_after, vec![(2, 4, true), (1, 7, false)]);
}

/// A `samplerBuffer`: the variable points to an `OpTypeSampledImage` of the buffer image, not to the image.
#[test]
fn find_texel_buffer_bindings_sees_a_sampled_buffer_image() {
    use kanso_vk::spv::{SPV_DECORATION_BINDING, SPV_DECORATION_DESCRIPTOR_SET, SPV_OP_TYPE_SAMPLED_IMAGE};
    let decorate = |id: u32, dec: u32, val: u32| [(4 << 16) | (SPV_OP_DECORATE as u32), id, dec, val];
    let image = |id: u32, dim: u32| [(9 << 16) | (SPV_OP_TYPE_IMAGE as u32), id, 2, dim, 0, 0, 0, 1, 0];
    let mut spv: Vec<u32> = vec![SPV_MAGIC, 0x0001_0500, 0, 64, 0];
    // %10: samplerBuffer at set 0, binding 8. %11: sampler2D at binding 9. %12: an array of 2 samplerBuffer at 3.
    spv.extend(decorate(10, SPV_DECORATION_DESCRIPTOR_SET, 0));
    spv.extend(decorate(10, SPV_DECORATION_BINDING, 8));
    spv.extend(decorate(11, SPV_DECORATION_DESCRIPTOR_SET, 0));
    spv.extend(decorate(11, SPV_DECORATION_BINDING, 9));
    spv.extend(decorate(12, SPV_DECORATION_DESCRIPTOR_SET, 0));
    spv.extend(decorate(12, SPV_DECORATION_BINDING, 3));
    spv.extend(image(35, SPV_DIM_BUFFER));
    spv.extend([(3 << 16) | (SPV_OP_TYPE_SAMPLED_IMAGE as u32), 36, 35]);
    spv.extend([(4 << 16) | (SPV_OP_TYPE_POINTER as u32), 37, SPV_SC_UNIFORM_CONSTANT, 36]);
    spv.extend(image(25, 1));
    spv.extend([(3 << 16) | (SPV_OP_TYPE_SAMPLED_IMAGE as u32), 26, 25]);
    spv.extend([(4 << 16) | (SPV_OP_TYPE_POINTER as u32), 27, SPV_SC_UNIFORM_CONSTANT, 26]);
    spv.extend([(4 << 16) | (SPV_OP_TYPE_ARRAY as u32), 38, 36, 3]);
    spv.extend([(4 << 16) | (SPV_OP_TYPE_POINTER as u32), 39, SPV_SC_UNIFORM_CONSTANT, 38]);
    spv.extend([(4 << 16) | (SPV_OP_VARIABLE as u32), 37, 10, SPV_SC_UNIFORM_CONSTANT]);
    spv.extend([(4 << 16) | (SPV_OP_VARIABLE as u32), 27, 11, SPV_SC_UNIFORM_CONSTANT]);
    spv.extend([(4 << 16) | (SPV_OP_VARIABLE as u32), 39, 12, SPV_SC_UNIFORM_CONSTANT]);

    assert_eq!(find_texel_buffer_bindings(&spv), vec![(0, 8, false), (0, 3, false)]);
}

#[test]
fn ubo_bindless_texture_opnames_decode_all_variants_and_ignore_arrays() {
    use kanso_vk::spv::{parse_ubo_texture_name, resolve_texture_bindings, UboSamplerSource, UboTexRef};

    let encode_str_words = |s: &str| -> Vec<u32> {
        let mut bytes = s.as_bytes().to_vec();
        bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
        bytes.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes).collect()
    };

    assert_eq!(
        parse_ubo_texture_name(&encode_str_words("fp_t_cb11_0")),
        Some(UboTexRef { ubo_slot: 8, byte_off: 0, sampler: UboSamplerSource::Combined })
    );
    assert_eq!(
        parse_ubo_texture_name(&encode_str_words("fp_t_cb4_144")),
        Some(UboTexRef { ubo_slot: 1, byte_off: 0x510, sampler: UboSamplerSource::Combined })
    );
    assert_eq!(
        parse_ubo_texture_name(&encode_str_words("vp_t_cb14_4")),
        Some(UboTexRef { ubo_slot: 11, byte_off: 16, sampler: UboSamplerSource::Combined })
    );
    assert_eq!(
        parse_ubo_texture_name(&encode_str_words("fp_i_cb11_10_rgba16f")),
        Some(UboTexRef { ubo_slot: 8, byte_off: 0x40, sampler: UboSamplerSource::Combined })
    );
    assert_eq!(
        parse_ubo_texture_name(&encode_str_words("fp_s_cb4_8")),
        Some(UboTexRef { ubo_slot: 1, byte_off: 0x20, sampler: UboSamplerSource::Combined })
    );
    // ty == 1, tb=11 (slot 8, o0=0x10 -> 0x40), sb=4 (slot 1, o1=0x20 -> 0x80): cbuf_slot = 11 | ((4+1)<<16) = 327691
    assert_eq!(
        parse_ubo_texture_name(&encode_str_words("fp_t_cb327691_10080010")),
        Some(UboTexRef { ubo_slot: 8, byte_off: 0x40, sampler: UboSamplerSource::Ubo { slot: 1, byte_off: 0x80 } })
    );
    // ty == 1, tb=11 (slot 8, o0=4 -> 16), sb=2 (C2 sep sampler slot 1 -> o1=0x15c): cbuf_slot = 11 | ((2+1)<<16) = 196619
    assert_eq!(
        parse_ubo_texture_name(&encode_str_words("fp_t_cb196619_10570004")),
        Some(UboTexRef { ubo_slot: 8, byte_off: 16, sampler: UboSamplerSource::C2SepSlot(1) })
    );
    // ty == 3, constant sampler id=5 at cb4 o0=8
    assert_eq!(
        parse_ubo_texture_name(&encode_str_words("gp_t_cb4_30014008")),
        Some(UboTexRef { ubo_slot: 1, byte_off: 32, sampler: UboSamplerSource::ConstId(5) })
    );
    // Non-scalar prefixes and non-UBO slots must be rejected.
    assert_eq!(parse_ubo_texture_name(&encode_str_words("fp_t2d_cb12_0")), None);
    assert_eq!(parse_ubo_texture_name(&encode_str_words("fp_tcube_cb12_0")), None);
    assert_eq!(parse_ubo_texture_name(&encode_str_words("fp_t_cb2_0")), None);
    assert_eq!(parse_ubo_texture_name(&encode_str_words("fp_t_tcb_8")), None);

    // End-to-end SPIR-V resolution: var 20 (scalar, binding 2) gets ubo_tex, var 21 (OpTypeArray, binding 3) does not.
    let mut words = vec![SPV_MAGIC, 0x10500, 0, 64, 0];
    let n20 = encode_str_words("fp_t_cb11_C");
    words.extend([((2 + n20.len() as u32) << 16) | 5, 20]);
    words.extend(n20);
    let n21 = encode_str_words("fp_t_cb12_0");
    words.extend([((2 + n21.len() as u32) << 16) | 5, 21]);
    words.extend(n21);
    for (var_id, binding) in [(20u32, 2u32), (21, 3)] {
        words.extend([(4 << 16) | 71, var_id, 34, 1, (4 << 16) | 71, var_id, 33, binding]);
    }
    words.extend([
        (3 << 16) | 22,
        1,
        32, // OpTypeFloat %1
        (9 << 16) | 25,
        2,
        1,
        1,
        0,
        0,
        0,
        1,
        0, // OpTypeImage %2
        (3 << 16) | 27,
        3,
        2, // OpTypeSampledImage %3
        (4 << 16) | 32,
        4,
        0,
        3, // Ptr %4 -> %3
        (4 << 16) | 28,
        5,
        3,
        99, // OpTypeArray %5 (len id 99)
        (4 << 16) | 32,
        6,
        0,
        5, // Ptr %6 -> %5
        (4 << 16) | 59,
        4,
        20,
        0, // Var %20 (scalar)
        (4 << 16) | 59,
        6,
        21,
        0, // Var %21 (array)
    ]);
    let make_rec = |binding: u32, nvn_slot: i32| {
        let mut r = [0u8; 24];
        r[4..8].copy_from_slice(&binding.to_le_bytes());
        r[8] = 4;
        r[16..20].copy_from_slice(&nvn_slot.to_le_bytes());
        ShaderBindingRecord::parse_24b(&r, 1).unwrap()
    };
    let mut recs = vec![make_rec(2, -1), make_rec(3, -1), make_rec(4, 0)];
    resolve_texture_bindings(&words, &mut recs);
    assert_eq!(recs[0].ubo_tex, Some(UboTexRef { ubo_slot: 8, byte_off: 0x30, sampler: UboSamplerSource::Combined }));
    assert!(recs[0].has_tex_source());
    assert_eq!(recs[1].ubo_tex, None);
    assert!(!recs[1].has_tex_source());
    assert_eq!(recs[2].ubo_tex, None);
    assert!(recs[2].has_tex_source());
}
