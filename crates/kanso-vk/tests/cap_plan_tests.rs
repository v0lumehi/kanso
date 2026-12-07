//! Host tests for the pure part of the batch capture: what to save.

use kanso_vk::cap_plan::{
    copy_buf_to_tex_span, deferred_read, indirect_index_range, is_draw, CapPlan, DeferredRead,
    PendingIndirect, RangeSet, TexCopyShape,
};
use kanso_vk::cmd_ir::{OvkCmd, OvkReplayState};
use kanso_vk::nvn_shadow::NvnCopyRegion;

fn ranges(set: &RangeSet) -> Vec<(u64, u64)> {
    set.iter().collect()
}

#[test]
fn range_set_merges_overlapping_and_touching_ranges() {
    let mut s = RangeSet::new();
    assert!(s.is_empty());
    s.add(100, 10);
    s.add(200, 10);
    s.add(50, 0); // empty: nothing
    assert_eq!(ranges(&s), [(100, 10), (200, 10)]);
    s.add(110, 5); // touches the first
    assert_eq!(ranges(&s), [(100, 15), (200, 10)]);
    s.add(90, 20); // overlaps its start
    assert_eq!(ranges(&s), [(90, 25), (200, 10)]);
    s.add(116, 4); // one byte gap: stays apart
    assert_eq!(ranges(&s), [(90, 25), (116, 4), (200, 10)]);
    s.add(0, 1000); // swallows all
    assert_eq!(ranges(&s), [(0, 1000)]);
    assert_eq!(s.len(), 1);
    assert_eq!(s.total_bytes(), 1000);

    assert!(s.contains(0, 1000) && s.contains(999, 1) && s.contains(5, 0));
    assert!(!s.contains(999, 2) && !s.contains(1000, 1));
    assert!(s.intersects(999, 50) && !s.intersects(1000, 50) && !s.intersects(5, 0));

    // The end of the address space does not wrap.
    let mut top = RangeSet::new();
    top.add(u64::MAX - 4, 100);
    assert_eq!(ranges(&top), [(u64::MAX - 4, 4)]);
    assert!(!top.contains(u64::MAX - 1, 10));
}

#[test]
fn range_set_agrees_with_a_byte_map() {
    // A small deterministic generator; no dependency needed.
    let mut seed = 0x1234_5678_9ABC_DEF0u64;
    let mut next = |below: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % below
    };
    for _ in 0..200 {
        let mut set = RangeSet::new();
        let mut map = [false; 256];
        for _ in 0..next(12) {
            let (addr, len) = (next(236), next(20));
            set.add(addr, len);
            for b in map.iter_mut().skip(addr as usize).take(len as usize) {
                *b = true;
            }
        }
        // The merged ranges are sorted, apart, and cover exactly the map.
        let mut covered = [false; 256];
        let mut last_end = None;
        for (addr, len) in set.iter() {
            assert!(len > 0);
            assert!(last_end.is_none_or(|e| addr > e), "ranges touch or overlap");
            last_end = Some(addr + len);
            for b in covered.iter_mut().skip(addr as usize).take(len as usize) {
                *b = true;
            }
        }
        assert_eq!(covered, map);
        assert_eq!(set.total_bytes(), map.iter().filter(|&&b| b).count() as u64);
        for _ in 0..20 {
            let (addr, len) = (next(250), next(12));
            let bytes = &map[addr as usize..(addr + len).min(256) as usize];
            assert_eq!(set.intersects(addr, len), bytes.iter().any(|&b| b));
            if addr + len <= 256 {
                assert_eq!(set.contains(addr, len), bytes.iter().all(|&b| b));
            }
        }
    }
}

#[test]
fn deferred_read_gives_the_window_replay_reads() {
    let ubo = OvkCmd::BindUboDeferred {
        stage: 2,
        first: 14,
        count: 8,
        ranges_ptr: 0x7F_0000_1000,
    };
    let d = deferred_read(&ubo).expect("live pointer");
    assert_eq!(
        d,
        DeferredRead {
            ptr: 0x7F_0000_1000,
            skip: 0,
            count: 2,
            entry_size: 16
        }
    );
    assert_eq!((d.start(), d.byte_len()), (0x7F_0000_1000, 32));

    let tex = OvkCmd::BindTexDeferred {
        stage: 0,
        first: -3,
        count: 5,
        handles_ptr: 0x7F_0000_2000,
        tex_base: 0,
        samp_base: 0,
    };
    let d = deferred_read(&tex).expect("live pointer");
    assert_eq!((d.skip, d.count, d.entry_size), (3, 2, 8));
    assert_eq!((d.start(), d.byte_len()), (0x7F_0000_2018, 16));

    // Replay reads nothing: null pointer, no slot in range, bad stage.
    let none = [
        OvkCmd::BindSsboDeferred {
            stage: 0,
            first: 0,
            count: 4,
            ranges_ptr: 0,
        },
        OvkCmd::BindSsboDeferred {
            stage: 0,
            first: 16,
            count: 4,
            ranges_ptr: 0x7F_0000_3000,
        },
        OvkCmd::BindUboDeferred {
            stage: 4,
            first: 0,
            count: 4,
            ranges_ptr: 0x7F_0000_3000,
        },
        OvkCmd::BindUbo {
            stage: 0,
            slot: 0,
            addr: 0xA_0000_0000,
            size: 16,
        },
    ];
    for cmd in &none {
        assert_eq!(deferred_read(cmd), None, "{}", cmd.name());
    }
}

fn region(x: i32, y: i32, z: i32, w: i32, h: i32, d: i32) -> NvnCopyRegion {
    NvnCopyRegion {
        xoffset: x,
        yoffset: y,
        zoffset: z,
        width: w,
        height: h,
        depth: d,
    }
}

#[test]
fn plan_collects_what_state_and_commands_refer_to() {
    let mut st = OvkReplayState::new();
    st.num_colors = 1;
    st.colors[0] = 0x8000_1000;
    st.prog_vs = 0x80_1000;
    st.vb_addr[0] = 0xA_0000_0000; // bound by an earlier batch
    st.vb_size[0] = 0x100;
    st.ubo_addr[0][1] = 0xA_0001_0000; // size 0
    st.tex_bound[1][0] = true;
    st.tex_handle[1][0] = 7 | (3 << 32);

    let ranges_live: Vec<u8> = [0xB_0000_0000u64, 0x40, 0, 0x99, 0xB_0000_1000, 0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    // Raw handles: 20 bits texture, 12 bits sampler.
    let handles_live: Vec<u8> = [5u64 | (2 << 20), 0xF_FFFF | (0xFFF << 20)]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();

    let cmds = [
        OvkCmd::SetRenderTargets {
            colors: [0x8000_2000, 0, 0, 0, 0, 0, 0, 0],
            color_mips: [0; 8],
            color_layers: [0; 8],
            depth: 0x8000_3000,
            depth_mip: 0,
            depth_layer: 0,
            num_colors: 1,
        },
        OvkCmd::BindProgram {
            prog: 0x80_2000,
            stages: 0,
        },
        OvkCmd::BindVtxBuf {
            idx: 1,
            addr: 0xA_0000_0100, // touches the range from the state
            size: 0x80,
        },
        OvkCmd::BindSsbo {
            stage: 2,
            slot: 0,
            addr: 0xC_0000_0000,
            size: 0x20,
        },
        OvkCmd::BindSepTex {
            stage: 1,
            slot: 4,
            handle: 11,
        },
        OvkCmd::BindSepSamp {
            stage: 1,
            slot: 4,
            handle: 12,
        },
        OvkCmd::BindImg {
            stage: 2,
            slot: 0,
            handle: 13,
        },
        OvkCmd::UpdateUbo {
            dst_addr: 0xD_0000_0000, // a write: not saved
            size: 16,
            data: [0; 64],
        },
        OvkCmd::CopyBufToBuf {
            src_addr: 0xD_1000_0000,
            dst_addr: 0xD_2000_0000,
            size: 0x10,
            flags: 0,
        },
        OvkCmd::CopyBufToTex {
            src_addr: 0xE_0000_0000,
            dst_tex: 0x8000_4000,
            reg: region(0, 0, 0, 4, 4, 1),
            mip_level: 0,
            row_stride: 0,
            img_stride: 0,
            flags: 0,
        },
        OvkCmd::DrawElements {
            mode: 4,
            index_type: 1,
            count: 6,
            index_addr: 0xF_0000_0000,
            base_vertex: 0,
            base_inst: 0,
            inst_count: 1,
        },
        OvkCmd::DrawElementsIndirect {
            mode: 4,
            index_type: 2,
            index_addr: 0xF_1000_0000,
            indirect_addr: 0xF_2000_0000,
        },
        OvkCmd::DispatchCompute {
            gx: 1,
            gy: 1,
            gz: 1,
        },
    ];
    let ubo_deferred = OvkCmd::BindUboDeferred {
        stage: 0,
        first: 0,
        count: 3,
        ranges_ptr: 0x7F_0000_1000,
    };
    let tex_deferred = OvkCmd::BindTexDeferred {
        stage: 1,
        first: 2,
        count: 2,
        handles_ptr: 0x7F_0000_2000,
        tex_base: 100,
        samp_base: 50,
    };

    let mut plan = CapPlan::new();
    plan.add_state(&st);
    for cmd in &cmds {
        plan.add_cmd(cmd, None);
    }
    plan.add_cmd(&ubo_deferred, Some(&ranges_live));
    plan.add_cmd(&tex_deferred, Some(&handles_live));
    // A deferred bind whose pointer could not be read adds nothing.
    plan.add_cmd(&ubo_deferred, None);

    let set = |s: &std::collections::BTreeSet<u64>| s.iter().copied().collect::<Vec<_>>();
    assert_eq!(
        set(&plan.textures),
        [0x8000_1000, 0x8000_2000, 0x8000_3000, 0x8000_4000]
    );
    assert_eq!(set(&plan.programs), [0x80_1000, 0x80_2000]);
    assert_eq!(
        plan.tex_slots.iter().copied().collect::<Vec<_>>(),
        [7, 11, 13, 105, 0xF_FFFF + 100]
    );
    assert_eq!(
        plan.samp_slots.iter().copied().collect::<Vec<_>>(),
        [3, 12, 52, 0xFFF + 50]
    );
    assert_eq!(
        ranges(&plan.reads),
        [
            (0xA_0000_0000, 0x180), // state + bind, merged
            (0xB_0000_0000, 0x40),  // deferred entry 0
            (0xC_0000_0000, 0x20),  // storage buffer (read and written)
            (0xD_1000_0000, 0x10),  // copy source
            (0xF_0000_0000, 12),    // 6 indices of 2 bytes
            (0xF_2000_0000, 20),    // indirect buffer
        ]
    );
    // Size 0: the state's uniform buffer and deferred entry 2. Entry 1 has
    // a null address and is skipped.
    assert_eq!(set(&plan.open_reads), [0xA_0001_0000, 0xB_0000_1000]);
    assert_eq!(plan.tex_copies.len(), 1);
    assert_eq!(plan.tex_copies[0].tex, 0x8000_4000);
    assert_eq!(
        plan.indirect_draws,
        [PendingIndirect {
            index_type: 2,
            index_addr: 0xF_1000_0000,
            indirect_addr: 0xF_2000_0000
        }]
    );
    assert_eq!(plan.commands, 16);
    assert_eq!(plan.draws, 2);
    assert!(!is_draw(&cmds[12]), "a compute dispatch is not a draw");
}

/// What `copy_buf_to_tex_locked` in the loader reads: the end of the last
/// source row it copies, with the same early returns.
fn model_span(
    t: &TexCopyShape,
    reg: &NvnCopyRegion,
    mip_level: i32,
    row_stride: u32,
    img_stride: u32,
) -> Option<u64> {
    let (target, vk_w, vk_h, vk_d, vk_mips) = (t.target, t.vk_w, t.vk_h, t.vk_d, t.vk_mips);
    let is_1d = target == 0 || target == 3;
    let is_3d = target == 2;
    let mip = mip_level.max(0) as u32;
    if mip >= vk_mips {
        return None;
    }
    let mip_w = (vk_w >> mip).max(1);
    let mip_h = if is_1d { 1 } else { (vk_h >> mip).max(1) };
    let mip_d = if is_3d { (vk_d >> mip).max(1) } else { 1 };
    let raw_w = if reg.width > 0 {
        reg.width as u32
    } else {
        mip_w
    };
    let raw_h = if is_1d {
        1
    } else if reg.height > 0 {
        reg.height as u32
    } else {
        mip_h
    };
    let raw_d = if is_3d && reg.depth > 0 {
        reg.depth as u32
    } else {
        1
    };
    let bpp = t.bpp.max(1) as usize;
    if target == 10 && reg.xoffset == 0 && reg.yoffset == 0 && reg.height <= 1 && raw_w > vk_w {
        let copy_h = raw_w.div_ceil(vk_w).min(vk_h);
        if copy_h == 0 {
            return None;
        }
        let total = (vk_w as usize) * (copy_h as usize) * bpp;
        return Some((raw_w as usize).saturating_mul(bpp).min(total) as u64);
    }
    let ox = reg.xoffset.max(0) as u32;
    let oy = if is_1d { 0 } else { reg.yoffset.max(0) as u32 };
    let oz = if is_3d { reg.zoffset.max(0) as u32 } else { 0 };
    if ox >= mip_w || oy >= mip_h || oz >= mip_d {
        return None;
    }
    let (cw, ch, cd) = (
        raw_w.min(mip_w - ox),
        raw_h.min(mip_h - oy),
        raw_d.min(mip_d - oz),
    );
    if cw == 0 || ch == 0 || cd == 0 {
        return None;
    }
    let row_bytes = (cw as usize) * bpp;
    let src_row_stride = if row_stride > 0 {
        row_stride as usize
    } else {
        row_bytes
    };
    let src_img_stride = if img_stride > 0 {
        img_stride as usize
    } else {
        src_row_stride * (ch as usize)
    };
    let mut end = 0usize;
    for z in 0..(cd as usize) {
        for y in 0..(ch as usize) {
            end = end.max(z * src_img_stride + y * src_row_stride + row_bytes);
        }
    }
    Some(end as u64)
}

#[test]
fn copy_span_matches_the_rows_replay_reads() {
    let shape = |target, vk_w, vk_h, vk_d, vk_mips, bpp| TexCopyShape {
        target,
        vk_w,
        vk_h,
        vk_d,
        vk_mips,
        bpp,
    };
    let tex2d = shape(1, 64, 32, 1, 7, 4);
    // Whole level 0, tight rows.
    assert_eq!(
        copy_buf_to_tex_span(&tex2d, &region(0, 0, 0, 0, 0, 0), 0, 0, 0),
        Some(64 * 32 * 4)
    );
    // A 10x3 region with a row stride of 100 bytes: two full strides and one row.
    assert_eq!(
        copy_buf_to_tex_span(&tex2d, &region(4, 4, 0, 10, 3, 1), 0, 100, 0),
        Some(2 * 100 + 40)
    );
    // Level 2 is 16x8; a region past its edge is cut.
    assert_eq!(
        copy_buf_to_tex_span(&tex2d, &region(12, 6, 0, 10, 10, 1), 2, 0, 0),
        Some(4 * 2 * 4)
    );
    // Replay skips: level out of range, offset outside the level.
    assert_eq!(
        copy_buf_to_tex_span(&tex2d, &region(0, 0, 0, 0, 0, 0), 7, 0, 0),
        None
    );
    assert_eq!(
        copy_buf_to_tex_span(&tex2d, &region(64, 0, 0, 1, 1, 1), 0, 0, 0),
        None
    );
    // 3D with an image stride: the last slice starts at 3 * 5000.
    let tex3d = shape(2, 16, 16, 8, 1, 2);
    assert_eq!(
        copy_buf_to_tex_span(&tex3d, &region(0, 0, 2, 16, 16, 4), 0, 40, 5000),
        Some(3 * 5000 + 15 * 40 + 32)
    );
    // A buffer texture of 40000 elements is folded to 16384 x 3 texels;
    // replay reads the 40000 elements.
    let buf = shape(10, 16384, 3, 1, 1, 4);
    assert_eq!(
        copy_buf_to_tex_span(&buf, &region(0, 0, 0, 40000, 1, 1), 0, 0, 0),
        Some(160_000)
    );

    // Every combination of a grid agrees with the row-by-row model.
    let shapes = [
        tex2d,
        tex3d,
        buf,
        shape(0, 128, 1, 1, 8, 1),
        shape(3, 128, 6, 1, 8, 8),
        shape(4, 32, 32, 1, 6, 16),
        shape(8, 8, 8, 1, 4, 0),
        shape(10, 100, 1, 1, 1, 12),
        shape(1, 1, 1, 1, 1, 4),
    ];
    let offs = [-2, 0, 1, 7, 200];
    let dims = [-1, 0, 1, 5, 70, 40000];
    let mut cases = 0u32;
    for t in &shapes {
        for &x in &offs {
            for &y in &[0, 3] {
                for &z in &[0, 2] {
                    for &w in &dims {
                        for &h in &[0, 1, 9] {
                            for &d in &[0, 3] {
                                for &(mip, rs, is) in
                                    &[(0, 0, 0), (1, 300, 0), (-1, 0, 7000), (3, 64, 9000)]
                                {
                                    let reg = region(x, y, z, w, h, d);
                                    assert_eq!(
                                        copy_buf_to_tex_span(t, &reg, mip, rs, is),
                                        model_span(t, &reg, mip, rs, is),
                                        "{t:?} {reg:?} mip={mip} rs={rs} is={is}"
                                    );
                                    cases += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(cases > 10_000);
}

#[test]
fn indirect_index_range_follows_the_indirect_buffer() {
    let draw = |index_type, index_addr| PendingIndirect {
        index_type,
        index_addr,
        indirect_addr: 0xF_2000_0000,
    };
    // Words: count, instance count, first index, base vertex, base instance.
    let words = [300u32, 1, 10, 0, 0];
    assert_eq!(
        indirect_index_range(&draw(1, 0xF_0000_0000), &words),
        Some((0xF_0000_0000 + 20, 600))
    );
    assert_eq!(
        indirect_index_range(&draw(2, 0xF_0000_0000), &words),
        Some((0xF_0000_0000 + 40, 1200))
    );
    assert_eq!(
        indirect_index_range(&draw(0, 0xF_0000_0000), &words),
        Some((0xF_0000_0000 + 10, 300))
    );
    // No index buffer, no indices, a count that is negative as `i32`.
    assert_eq!(indirect_index_range(&draw(1, 0), &words), None);
    assert_eq!(
        indirect_index_range(&draw(1, 0xF_0000_0000), &[0, 1, 0, 0, 0]),
        None
    );
    assert_eq!(
        indirect_index_range(&draw(1, 0xF_0000_0000), &[0x8000_0000, 1, 0, 0, 0]),
        None
    );
}
