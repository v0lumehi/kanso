//! Inventory of the `OvkCmd` fields that refer to state inside the running
//! game.
//!
//! The command codec writes these values as they are. A capture tool uses
//! [`guest_refs`] to learn, per command, which values it must resolve or
//! which guest memory it must save so that a later replay can work without
//! the game.
//!
//! The kinds follow how the loader's replay (`ovk_vk/replay.rs`) uses each
//! field:
//!
//! | kind                | how replay resolves it                                   |
//! |---------------------|----------------------------------------------------------|
//! | `TextureObject`     | guest address of an `NVNtexture`, `ovk_find_texture`     |
//! | `ProgramObject`     | guest address of an `NVNprogram`, the program table      |
//! | `CombinedTexHandle` | `tex slot | sampler slot << 32`, pool bases already added |
//! | `TexSlot`           | texture pool slot, pool base already added               |
//! | `SamplerSlot`       | sampler pool slot, pool base already added               |
//! | `GpuRange`          | NVN GPU address, `ovk_cpu_ptr_range` / mapped pools      |
//! | `LiveBufRanges`     | guest CPU pointer, read at replay time                   |
//! | `LiveTexHandles`    | guest CPU pointer, read at replay time                   |
//!
//! Replay also reads guest state that no command of the batch names: the
//! binds that an earlier batch left in `OvkReplayState`. Those are listed by
//! [`crate::cmd_state_refs::state_guest_refs`].

use crate::cmd_ir::{
    OvkCmd, OVK_MAX_COLOR_TARGETS, OVK_MAX_SSBOS, OVK_MAX_TEX_BINDS, OVK_MAX_UBOS, OVK_STAGE_COUNT,
    OVK_UBO_UPDATE_CHUNK_BYTES,
};

/// Whether replay reads or writes guest memory at a GPU address.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    /// Shader storage buffers: shaders may read and write them.
    ReadWrite,
}

/// What a guest-relative field is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GuestRefKind {
    /// Guest address of an `NVNtexture` object. Replay looks it up in the
    /// loader's texture table.
    TextureObject,
    /// Guest address of an `NVNprogram` object. Replay looks it up in the
    /// loader's program table.
    ProgramObject,
    /// Texture slot in the low 32 bits and sampler slot in the high 32 bits.
    /// The command buffer's pool bases are already added at record time.
    CombinedTexHandle,
    /// A texture pool slot index (separate texture or image binding). The
    /// pool base is already added at record time.
    TexSlot,
    /// A sampler pool slot index. The pool base is already added.
    SamplerSlot,
    /// An NVN GPU virtual address. `len` is the byte length when the command
    /// itself tells it, and `None` when it depends on other state: texture
    /// format and size, values in an indirect buffer, or a buffer bind with
    /// size 0 (replay then reads up to the end of the memory pool, or the
    /// size the shader declares).
    GpuRange { len: Option<u64>, access: Access },
    /// A live guest CPU pointer to an array of `{ u64 gpu_addr, u64 size }`
    /// (16 bytes each). Replay reads it at replay time, not at record time,
    /// and only the entries whose bind slot exists: `count` entries starting
    /// at entry `skip`. Each entry is itself a GPU range.
    LiveBufRanges { skip: u32, count: u32 },
    /// A live guest CPU pointer to an array of raw `u64` texture handles
    /// (8 bytes each, pool bases NOT added). Replay reads `count` entries
    /// starting at entry `skip` at replay time and adds the command's
    /// `tex_base` / `samp_base`.
    LiveTexHandles { skip: u32, count: u32 },
}

impl GuestRefKind {
    /// Bytes per entry behind a live pointer, if this is one.
    pub const fn live_entry_size(&self) -> Option<u64> {
        match *self {
            GuestRefKind::LiveBufRanges { .. } => Some(16),
            GuestRefKind::LiveTexHandles { .. } => Some(8),
            _ => None,
        }
    }

    /// The number of guest bytes replay reads behind a live pointer, if this
    /// is one. The bytes start `skip * entry size` after the pointer.
    pub const fn live_bytes(&self) -> Option<u64> {
        match *self {
            GuestRefKind::LiveBufRanges { count, .. } => Some(count as u64 * 16),
            GuestRefKind::LiveTexHandles { count, .. } => Some(count as u64 * 8),
            _ => None,
        }
    }
}

/// One guest-relative field of one command.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GuestRef {
    /// The field name in `OvkCmd`.
    pub field: &'static str,
    /// The array index for array fields (`colors[i]`), else `None`.
    pub index: Option<u32>,
    /// The raw value of the field.
    pub value: u64,
    pub kind: GuestRefKind,
}

const fn r(field: &'static str, value: u64, kind: GuestRefKind) -> GuestRef {
    GuestRef {
        field,
        index: None,
        value,
        kind,
    }
}

const fn gpu(len: Option<u64>, access: Access) -> GuestRefKind {
    GuestRefKind::GpuRange { len, access }
}

/// Clamps a recorded `i32` count to a non-negative `u32`, as replay does.
const fn count_u32(count: i32) -> u32 {
    if count < 0 {
        0
    } else {
        count as u32
    }
}

/// The entries of a deferred bind array that replay reads: `(skip, count)`.
///
/// Replay walks `count` entries and reads entry `k` only when the bind slot
/// `first + k` exists (`0 <= first + k < slots`) and the stage is valid.
/// The entries outside that window are never touched, so a capture must not
/// read them either: they can lie outside the guest's mapped memory.
pub const fn deferred_window(stage: usize, first: i32, count: i32, slots: usize) -> (u32, u32) {
    if stage >= OVK_STAGE_COUNT || count <= 0 {
        return (0, 0);
    }
    let first = first as i64;
    let lo = if first < 0 { -first } else { 0 };
    let hi_slots = slots as i64 - first;
    let hi = if (count as i64) < hi_slots {
        count as i64
    } else {
        hi_slots
    };
    if hi <= lo {
        (0, 0)
    } else {
        (lo as u32, (hi - lo) as u32)
    }
}

/// The length of a buffer bind: `None` for size 0, where replay picks the
/// length from the memory pool or the shader.
const fn bind_len(size: u64) -> Option<u64> {
    if size == 0 {
        None
    } else {
        Some(size)
    }
}

/// Bytes per index for an NVN index type, as replay computes it.
const fn index_size(index_type: i32) -> u64 {
    match index_type {
        0 => 1,
        2 => 4,
        _ => 2,
    }
}

/// Reports every guest-relative field of `cmd` to `f`, in field order.
///
/// All fields are reported, also when the value is 0 (replay skips 0 for
/// most of them). The one exception: `SetRenderTargets` reports only the
/// first `num_colors` color targets, because replay ignores the rest.
///
/// This does not report memory that a command reaches through replay state
/// (for example the vertex buffers a draw reads). Those come from earlier
/// bind commands, which report them, or from an earlier batch: see
/// [`crate::cmd_state_refs::state_guest_refs`] for the state at batch start.
pub fn guest_refs(cmd: &OvkCmd, f: &mut dyn FnMut(GuestRef)) {
    use Access::{Read, ReadWrite, Write};
    use GuestRefKind::*;
    match *cmd {
        OvkCmd::SetRenderTargets {
            colors,
            num_colors,
            depth,
            ..
        } => {
            let n = num_colors.min(OVK_MAX_COLOR_TARGETS);
            for (i, &c) in colors.iter().enumerate().take(n) {
                f(GuestRef {
                    field: "colors",
                    index: Some(i as u32),
                    value: c,
                    kind: TextureObject,
                });
            }
            f(r("depth", depth, TextureObject));
        }
        OvkCmd::BindProgram { prog, .. } => f(r("prog", prog, ProgramObject)),
        OvkCmd::BindVtxBuf { addr, size, .. } => f(r("addr", addr, gpu(bind_len(size), Read))),
        OvkCmd::BindUbo { addr, size, .. } => f(r("addr", addr, gpu(bind_len(size), Read))),
        OvkCmd::BindSsbo { addr, size, .. } => f(r("addr", addr, gpu(bind_len(size), ReadWrite))),
        OvkCmd::BindUboDeferred {
            stage,
            first,
            count,
            ranges_ptr,
        } => {
            let (skip, count) = deferred_window(stage, first, count, OVK_MAX_UBOS);
            f(r("ranges_ptr", ranges_ptr, LiveBufRanges { skip, count }))
        }
        OvkCmd::BindSsboDeferred {
            stage,
            first,
            count,
            ranges_ptr,
        } => {
            let (skip, count) = deferred_window(stage, first, count, OVK_MAX_SSBOS);
            f(r("ranges_ptr", ranges_ptr, LiveBufRanges { skip, count }))
        }
        OvkCmd::BindTex { handle, .. } => f(r("handle", handle, CombinedTexHandle)),
        OvkCmd::BindTexDeferred {
            stage,
            first,
            count,
            handles_ptr,
            ..
        } => {
            let (skip, count) = deferred_window(stage, first, count, OVK_MAX_TEX_BINDS);
            f(r(
                "handles_ptr",
                handles_ptr,
                LiveTexHandles { skip, count },
            ))
        }
        OvkCmd::BindSepTex { handle, .. } | OvkCmd::BindImg { handle, .. } => {
            f(r("handle", handle, TexSlot))
        }
        OvkCmd::BindSepSamp { handle, .. } => f(r("handle", handle, SamplerSlot)),
        OvkCmd::CopyBufToTex {
            src_addr, dst_tex, ..
        } => {
            f(r("src_addr", src_addr, gpu(None, Read)));
            f(r("dst_tex", dst_tex, TextureObject));
        }
        OvkCmd::CopyTexToTex {
            src_tex, dst_tex, ..
        } => {
            f(r("src_tex", src_tex, TextureObject));
            f(r("dst_tex", dst_tex, TextureObject));
        }
        OvkCmd::CopyTexToBuf {
            src_tex, dst_addr, ..
        } => {
            f(r("src_tex", src_tex, TextureObject));
            f(r("dst_addr", dst_addr, gpu(None, Write)));
        }
        OvkCmd::CopyBufToBuf {
            src_addr,
            dst_addr,
            size,
            ..
        } => {
            f(r("src_addr", src_addr, gpu(Some(size), Read)));
            f(r("dst_addr", dst_addr, gpu(Some(size), Write)));
        }
        OvkCmd::UpdateUbo { dst_addr, size, .. } => {
            let len = (size as u64).min(OVK_UBO_UPDATE_CHUNK_BYTES as u64);
            f(r("dst_addr", dst_addr, gpu(Some(len), Write)));
        }
        OvkCmd::ClearTex { tex, .. } => f(r("tex", tex, TextureObject)),
        OvkCmd::ClearBuf { addr, size, .. } => f(r("addr", addr, gpu(Some(size), Write))),
        OvkCmd::DrawTex { handle, .. } => f(r("handle", handle, CombinedTexHandle)),
        OvkCmd::DrawElements {
            index_type,
            count,
            index_addr,
            ..
        } => {
            let len = count_u32(count) as u64 * index_size(index_type);
            f(r("index_addr", index_addr, gpu(Some(len), Read)));
        }
        OvkCmd::DrawArraysIndirect { indirect_addr, .. } => {
            f(r("indirect_addr", indirect_addr, gpu(Some(16), Read)))
        }
        OvkCmd::DrawElementsIndirect {
            index_addr,
            indirect_addr,
            ..
        } => {
            f(r("index_addr", index_addr, gpu(None, Read)));
            f(r("indirect_addr", indirect_addr, gpu(Some(20), Read)));
        }
        OvkCmd::DispatchComputeIndirect { indirect_addr } => {
            f(r("indirect_addr", indirect_addr, gpu(Some(12), Read)))
        }
        OvkCmd::SetRenderEnableConditional { addr, .. } => f(r("addr", addr, gpu(Some(8), Read))),
        OvkCmd::Downsample { src, dst } => {
            f(r("src", src, TextureObject));
            f(r("dst", dst, TextureObject));
        }
        OvkCmd::ReportValue { addr, .. } => f(r("addr", addr, gpu(Some(4), Write))),
        OvkCmd::ReportCounter { addr, .. } => f(r("addr", addr, gpu(Some(16), Write))),
        // These commands hold only plain values (state words, counts,
        // coordinates, colors). List them by name so that a new variant
        // must be sorted into one group or the other.
        OvkCmd::SetViewport { .. }
        | OvkCmd::SetViewportSwizzles { .. }
        | OvkCmd::SetDepthRange { .. }
        | OvkCmd::SetScissor { .. }
        | OvkCmd::SetBlendColor { .. }
        | OvkCmd::SetStencilValueMask { .. }
        | OvkCmd::SetStencilMask { .. }
        | OvkCmd::SetStencilRef { .. }
        | OvkCmd::ClearColor { .. }
        | OvkCmd::ClearDepth { .. }
        | OvkCmd::BindBlend { .. }
        | OvkCmd::BindColor { .. }
        | OvkCmd::BindChMask { .. }
        | OvkCmd::BindPoly { .. }
        | OvkCmd::BindDepth { .. }
        | OvkCmd::BindVtxAttribs { .. }
        | OvkCmd::BindVtxStreams { .. }
        | OvkCmd::DispatchCompute { .. }
        | OvkCmd::DrawArrays { .. }
        | OvkCmd::SetRenderEnable { .. }
        | OvkCmd::ResetCounter { .. }
        | OvkCmd::SetRasterizerDiscard { .. }
        | OvkCmd::SetDepthClamp { .. }
        | OvkCmd::SetPolygonOffsetClamp { .. }
        | OvkCmd::SetPrimitiveRestart { .. }
        | OvkCmd::SetDepthBounds { .. } => {}
    }
}
