//! Inventory of the guest references that [`OvkReplayState`] holds.
//!
//! Replay keeps its state from one submitted batch to the next. A draw in
//! one batch can read a vertex buffer, a uniform buffer or a texture that a
//! command of an earlier batch bound. [`crate::cmd_guest_refs::guest_refs`]
//! lists what the commands of a batch name; [`state_guest_refs`] lists what
//! the state at the start of the batch names. A capture needs both.

use crate::cmd_guest_refs::{Access, GuestRef, GuestRefKind};
use crate::cmd_ir::{OvkReplayState, OVK_MAX_COLOR_TARGETS};

/// The length of a buffer bind in the state: `None` for size 0, where replay
/// picks the length from the memory pool or the shader.
const fn bind_len(size: u64) -> Option<u64> {
    if size == 0 {
        None
    } else {
        Some(size)
    }
}

fn at(field: &'static str, index: usize, value: u64, kind: GuestRefKind) -> GuestRef {
    GuestRef {
        field,
        index: Some(index as u32),
        value,
        kind,
    }
}

/// Reports every guest reference in `st` to `f`.
///
/// Only live entries are reported: render targets below `num_colors`, bound
/// texture, sampler and image slots, and buffer binds with a non-zero
/// address. For the two-dimensional bind tables the index is
/// `stage * slots_per_stage + slot`.
pub fn state_guest_refs(st: &OvkReplayState, f: &mut dyn FnMut(GuestRef)) {
    use GuestRefKind::*;
    let n = st.num_colors.min(OVK_MAX_COLOR_TARGETS);
    for (i, &c) in st.colors.iter().enumerate().take(n) {
        if c != 0 {
            f(at("colors", i, c, TextureObject));
        }
    }
    if st.depth != 0 {
        f(at("depth", 0, st.depth, TextureObject));
    }
    let progs = [
        ("prog_vs", st.prog_vs),
        ("prog_fs", st.prog_fs),
        ("prog_gs", st.prog_gs),
        ("prog_cs", st.prog_cs),
    ];
    for (field, prog) in progs {
        if prog != 0 {
            f(at(field, 0, prog, ProgramObject));
        }
    }
    for (i, (&addr, &size)) in st.vb_addr.iter().zip(st.vb_size.iter()).enumerate() {
        if addr != 0 {
            let kind = GpuRange {
                len: bind_len(size),
                access: Access::Read,
            };
            f(at("vb_addr", i, addr, kind));
        }
    }
    buf_table("ubo_addr", &st.ubo_addr, &st.ubo_size, Access::Read, f);
    buf_table(
        "ssbo_addr",
        &st.ssbo_addr,
        &st.ssbo_size,
        Access::ReadWrite,
        f,
    );
    slot_table(
        "tex_handle",
        &st.tex_bound,
        &st.tex_handle,
        CombinedTexHandle,
        f,
    );
    slot_table(
        "sep_tex_handle",
        &st.sep_tex_bound,
        &st.sep_tex_handle,
        TexSlot,
        f,
    );
    slot_table(
        "sep_samp_handle",
        &st.sep_samp_bound,
        &st.sep_samp_handle,
        SamplerSlot,
        f,
    );
    slot_table("img_handle", &st.img_bound, &st.img_handle, TexSlot, f);
}

fn buf_table<const N: usize, const S: usize>(
    field: &'static str,
    addrs: &[[u64; N]; S],
    sizes: &[[u64; N]; S],
    access: Access,
    f: &mut dyn FnMut(GuestRef),
) {
    for (stage, (row_a, row_s)) in addrs.iter().zip(sizes.iter()).enumerate() {
        for (slot, (&addr, &size)) in row_a.iter().zip(row_s.iter()).enumerate() {
            if addr != 0 {
                let kind = GuestRefKind::GpuRange {
                    len: bind_len(size),
                    access,
                };
                f(at(field, stage * N + slot, addr, kind));
            }
        }
    }
}

fn slot_table<const N: usize, const S: usize>(
    field: &'static str,
    bound: &[[bool; N]; S],
    handles: &[[u64; N]; S],
    kind: GuestRefKind,
    f: &mut dyn FnMut(GuestRef),
) {
    for (stage, (row_b, row_h)) in bound.iter().zip(handles.iter()).enumerate() {
        for (slot, (&is_bound, &handle)) in row_b.iter().zip(row_h.iter()).enumerate() {
            if is_bound {
                f(at(field, stage * N + slot, handle, kind));
            }
        }
    }
}
