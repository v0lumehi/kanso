//! Host tests for the guest-reference inventory of `OvkCmd`.

mod cmd_samples;

use cmd_samples::one_of_each;
use kanso_vk::cmd_codec::cmd_tag;
use kanso_vk::cmd_guest_refs::{deferred_window, guest_refs, Access, GuestRef, GuestRefKind};
use kanso_vk::cmd_ir::{OvkCmd, OvkReplayState, OVK_MAX_SSBOS, OVK_MAX_TEX_BINDS, OVK_MAX_UBOS};
use kanso_vk::cmd_state_refs::state_guest_refs;

fn refs_of(cmd: &OvkCmd) -> Vec<GuestRef> {
    let mut out = Vec::new();
    guest_refs(cmd, &mut |r| out.push(r));
    out
}

fn one(field: &'static str, value: u64, kind: GuestRefKind) -> GuestRef {
    GuestRef {
        field,
        index: None,
        value,
        kind,
    }
}

#[test]
fn guest_refs_for_deferred_binds_and_program() {
    let cmds = one_of_each();
    let find = |tag: u16| cmds.iter().find(|c| cmd_tag(c) == tag).cloned().unwrap();

    let ubo = refs_of(&find(22));
    assert_eq!(
        ubo,
        [one(
            "ranges_ptr",
            0x7F_1234_5000,
            GuestRefKind::LiveBufRanges { skip: 0, count: 4 }
        )]
    );
    assert_eq!(ubo[0].kind.live_bytes(), Some(64));

    let ssbo = refs_of(&find(24));
    assert_eq!(
        ssbo,
        [one(
            "ranges_ptr",
            0x7F_2222_0000,
            GuestRefKind::LiveBufRanges { skip: 0, count: 2 }
        )]
    );

    let tex = refs_of(&find(26));
    assert_eq!(
        tex,
        [one(
            "handles_ptr",
            0x7F_3333_0008,
            GuestRefKind::LiveTexHandles { skip: 0, count: 3 }
        )]
    );
    assert_eq!(tex[0].kind.live_bytes(), Some(24));

    let neg = OvkCmd::BindTexDeferred {
        stage: 0,
        first: 0,
        count: -5,
        handles_ptr: 1,
        tex_base: 0,
        samp_base: 0,
    };
    assert_eq!(
        refs_of(&neg)[0].kind,
        GuestRefKind::LiveTexHandles { skip: 0, count: 0 }
    );

    let prog = refs_of(&find(12));
    assert_eq!(
        prog,
        [one(
            "prog",
            0x0000_0080_1234_5670,
            GuestRefKind::ProgramObject
        )]
    );
}

#[test]
fn guest_refs_for_other_commands() {
    let cmds = one_of_each();
    let find = |tag: u16| cmds.iter().find(|c| cmd_tag(c) == tag).cloned().unwrap();
    let gpu = |len, access| GuestRefKind::GpuRange { len, access };

    let rts = refs_of(&find(1));
    assert_eq!(rts.len(), 3, "two colors (num_colors = 2) and depth");
    assert_eq!(rts[1].index, Some(1));
    assert_eq!(rts[1].value, 0x8000_2000);
    assert_eq!(
        rts[2],
        one("depth", 0x8000_9000, GuestRefKind::TextureObject)
    );

    assert_eq!(
        refs_of(&find(40)),
        [one(
            "index_addr",
            0xB_0000_0000,
            gpu(Some(1200), Access::Read)
        )]
    );
    assert_eq!(
        refs_of(&find(34)),
        [
            one("src_addr", 0x9_0000_0000, gpu(Some(777), Access::Read)),
            one("dst_addr", 0x9_1000_0000, gpu(Some(777), Access::Write)),
        ]
    );
    assert_eq!(
        refs_of(&find(53)),
        [one("addr", 0xE_0000_0010, gpu(Some(16), Access::Write))]
    );
    assert_eq!(refs_of(&find(25))[0].kind, GuestRefKind::CombinedTexHandle);
    assert_eq!(refs_of(&find(28))[0].kind, GuestRefKind::SamplerSlot);
    assert!(refs_of(&find(39)).is_empty());
}

/// Replay (`replay_one_cmd_locked`) reads entry `k` of a deferred array only
/// when bind slot `first + k` exists. The inventory must give the same
/// window, because a capture reads guest memory through it.
#[test]
fn deferred_window_matches_the_entries_replay_reads() {
    // What replay does, entry by entry.
    let model = |stage: usize, first: i32, count: i32, slots: usize| -> Vec<u32> {
        let mut read = Vec::new();
        if stage < 4 {
            for k in 0..count.max(0) as usize {
                let sl = first as i64 + k as i64;
                if sl >= 0 && (sl as usize) < slots {
                    read.push(k as u32);
                }
            }
        }
        read
    };
    for &slots in &[OVK_MAX_UBOS, OVK_MAX_SSBOS, OVK_MAX_TEX_BINDS] {
        for stage in [0usize, 3, 4, 9] {
            for first in [-70, -3, -1, 0, 1, 15, 16, 63, 64, 200] {
                for count in [-5, 0, 1, 2, 16, 17, 64, 65, 1000] {
                    let want = model(stage, first, count, slots);
                    let (skip, n) = deferred_window(stage, first, count, slots);
                    let got: Vec<u32> = (skip..skip + n).collect();
                    assert_eq!(got, want, "stage={stage} first={first} count={count}");
                }
            }
        }
    }
    assert_eq!(deferred_window(0, i32::MAX, i32::MAX, 16), (0, 0));
    assert_eq!(deferred_window(0, i32::MIN, i32::MAX, 16), (0, 0));

    // A game that binds 1000 entries from slot 10 has only 6 read.
    let big = OvkCmd::BindUboDeferred {
        stage: 1,
        first: 10,
        count: 1000,
        ranges_ptr: 0x7F_0000_1000,
    };
    let r = refs_of(&big);
    assert_eq!(r[0].kind, GuestRefKind::LiveBufRanges { skip: 0, count: 6 });
    assert_eq!(r[0].kind.live_bytes(), Some(96));
    assert_eq!(r[0].kind.live_entry_size(), Some(16));

    let neg = OvkCmd::BindTexDeferred {
        stage: 0,
        first: -2,
        count: 5,
        handles_ptr: 0x7F_0000_2000,
        tex_base: 0,
        samp_base: 0,
    };
    assert_eq!(
        refs_of(&neg)[0].kind,
        GuestRefKind::LiveTexHandles { skip: 2, count: 3 }
    );
}

/// Replay (`upload_slice_cached_locked`, `bind_shader_descriptor_set_locked`)
/// does not read 0 bytes for a bind with size 0: it reads up to the end of
/// the pool, or the size the shader declares.
#[test]
fn buffer_bind_with_size_zero_has_no_known_length() {
    let gpu = |len, access| GuestRefKind::GpuRange { len, access };
    let vb = |size| OvkCmd::BindVtxBuf {
        idx: 1,
        addr: 0xA_0000_0100,
        size,
    };
    assert_eq!(refs_of(&vb(0))[0].kind, gpu(None, Access::Read));
    assert_eq!(refs_of(&vb(64))[0].kind, gpu(Some(64), Access::Read));
    let ubo = OvkCmd::BindUbo {
        stage: 0,
        slot: 2,
        addr: 0xA_0000_0200,
        size: 0,
    };
    assert_eq!(refs_of(&ubo)[0].kind, gpu(None, Access::Read));
    let ssbo = OvkCmd::BindSsbo {
        stage: 2,
        slot: 0,
        addr: 0xA_0000_0300,
        size: 0,
    };
    assert_eq!(refs_of(&ssbo)[0].kind, gpu(None, Access::ReadWrite));
}

#[test]
fn state_guest_refs_lists_only_live_entries() {
    let mut st = OvkReplayState::new();
    let refs = |st: &OvkReplayState| {
        let mut out = Vec::new();
        state_guest_refs(st, &mut |r| out.push(r));
        out
    };
    assert!(refs(&st).is_empty(), "a fresh state names nothing");

    st.num_colors = 2;
    st.colors = [0x8000_1000, 0x8000_2000, 0x8000_3000, 0, 0, 0, 0, 0];
    st.depth = 0x8000_9000;
    st.prog_vs = 0x80_1000;
    st.prog_fs = 0x80_1000;
    st.prog_cs = 0x80_2000;
    st.vb_addr[3] = 0xA_0000_0000;
    st.vb_size[3] = 4096;
    st.vb_addr[4] = 0xA_0001_0000; // size 0
    st.ubo_addr[1][5] = 0xB_0000_0000;
    st.ubo_size[1][5] = 256;
    st.ssbo_addr[2][0] = 0xC_0000_0000;
    st.ssbo_size[2][0] = 0;
    st.tex_bound[1][7] = true;
    st.tex_handle[1][7] = 300 | (40 << 32);
    st.tex_handle[1][8] = 999; // not bound: must not be listed
    st.sep_tex_bound[0][100] = true;
    st.sep_tex_handle[0][100] = 301;
    st.sep_samp_bound[3][1] = true;
    st.sep_samp_handle[3][1] = 41;
    st.img_bound[2][31] = true;
    st.img_handle[2][31] = 302;

    let got = refs(&st);
    let gpu = |len, access| GuestRefKind::GpuRange { len, access };
    let has = |field: &str, index: u32, value: u64, kind: GuestRefKind| {
        got.iter().any(|r| {
            r.field == field && r.index == Some(index) && r.value == value && r.kind == kind
        })
    };
    assert!(has("colors", 0, 0x8000_1000, GuestRefKind::TextureObject));
    assert!(has("colors", 1, 0x8000_2000, GuestRefKind::TextureObject));
    assert!(
        !got.iter().any(|r| r.value == 0x8000_3000),
        "past num_colors"
    );
    assert!(has("depth", 0, 0x8000_9000, GuestRefKind::TextureObject));
    assert!(has("prog_vs", 0, 0x80_1000, GuestRefKind::ProgramObject));
    assert!(has("prog_cs", 0, 0x80_2000, GuestRefKind::ProgramObject));
    assert!(!got.iter().any(|r| r.field == "prog_gs"));
    assert!(has(
        "vb_addr",
        3,
        0xA_0000_0000,
        gpu(Some(4096), Access::Read)
    ));
    assert!(has("vb_addr", 4, 0xA_0001_0000, gpu(None, Access::Read)));
    assert!(has(
        "ubo_addr",
        16 + 5,
        0xB_0000_0000,
        gpu(Some(256), Access::Read)
    ));
    assert!(has(
        "ssbo_addr",
        32,
        0xC_0000_0000,
        gpu(None, Access::ReadWrite)
    ));
    assert!(has(
        "tex_handle",
        64 + 7,
        300 | (40 << 32),
        GuestRefKind::CombinedTexHandle
    ));
    assert!(!got.iter().any(|r| r.value == 999));
    assert!(has("sep_tex_handle", 100, 301, GuestRefKind::TexSlot));
    assert!(has(
        "sep_samp_handle",
        3 * 128 + 1,
        41,
        GuestRefKind::SamplerSlot
    ));
    assert!(has("img_handle", 2 * 32 + 31, 302, GuestRefKind::TexSlot));
    assert_eq!(got.len(), 14);
}
