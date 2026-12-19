//! The tag table of the command codec: one fixed tag number and one field
//! order per `OvkCmd` variant. See [`crate::cmd_codec`] for the format.
//!
//! The functions here come from one macro table. Each generated `match` lists
//! every variant and has no wildcard arm, so a new `OvkCmd` variant does not
//! compile until it has a row in the table below.

use crate::cmd_codec::{ByteReader, ByteSink, DecodeError, Wire};
use crate::cmd_ir::OvkCmd;

/// Fixed tag numbers. A number is never reused or changed. Tag 0 is invalid.
pub mod tags {
    pub const SET_RENDER_TARGETS: u16 = 1;
    pub const SET_VIEWPORT: u16 = 2;
    pub const SET_VIEWPORT_SWIZZLES: u16 = 3;
    pub const SET_DEPTH_RANGE: u16 = 4;
    pub const SET_SCISSOR: u16 = 5;
    pub const SET_BLEND_COLOR: u16 = 6;
    pub const SET_STENCIL_VALUE_MASK: u16 = 7;
    pub const SET_STENCIL_MASK: u16 = 8;
    pub const SET_STENCIL_REF: u16 = 9;
    pub const CLEAR_COLOR: u16 = 10;
    pub const CLEAR_DEPTH: u16 = 11;
    pub const BIND_PROGRAM: u16 = 12;
    pub const BIND_BLEND: u16 = 13;
    pub const BIND_COLOR: u16 = 14;
    pub const BIND_CH_MASK: u16 = 15;
    pub const BIND_POLY: u16 = 16;
    pub const BIND_DEPTH: u16 = 17;
    pub const BIND_VTX_ATTRIBS: u16 = 18;
    pub const BIND_VTX_STREAMS: u16 = 19;
    pub const BIND_VTX_BUF: u16 = 20;
    pub const BIND_UBO: u16 = 21;
    pub const BIND_UBO_DEFERRED: u16 = 22;
    pub const BIND_SSBO: u16 = 23;
    pub const BIND_SSBO_DEFERRED: u16 = 24;
    pub const BIND_TEX: u16 = 25;
    pub const BIND_TEX_DEFERRED: u16 = 26;
    pub const BIND_SEP_TEX: u16 = 27;
    pub const BIND_SEP_SAMP: u16 = 28;
    pub const BIND_IMG: u16 = 29;
    pub const DISPATCH_COMPUTE: u16 = 30;
    pub const COPY_BUF_TO_TEX: u16 = 31;
    pub const COPY_TEX_TO_TEX: u16 = 32;
    pub const COPY_TEX_TO_BUF: u16 = 33;
    pub const COPY_BUF_TO_BUF: u16 = 34;
    pub const UPDATE_UBO: u16 = 35;
    pub const CLEAR_TEX: u16 = 36;
    pub const CLEAR_BUF: u16 = 37;
    pub const DRAW_TEX: u16 = 38;
    pub const DRAW_ARRAYS: u16 = 39;
    pub const DRAW_ELEMENTS: u16 = 40;
    pub const DRAW_ARRAYS_INDIRECT: u16 = 41;
    pub const DRAW_ELEMENTS_INDIRECT: u16 = 42;
    pub const DISPATCH_COMPUTE_INDIRECT: u16 = 43;
    pub const SET_RENDER_ENABLE: u16 = 44;
    pub const SET_RENDER_ENABLE_CONDITIONAL: u16 = 45;
    pub const RESET_COUNTER: u16 = 46;
    pub const SET_RASTERIZER_DISCARD: u16 = 47;
    pub const SET_DEPTH_CLAMP: u16 = 48;
    pub const SET_POLYGON_OFFSET_CLAMP: u16 = 49;
    pub const SET_PRIMITIVE_RESTART: u16 = 50;
    pub const DOWNSAMPLE: u16 = 51;
    pub const REPORT_VALUE: u16 = 52;
    pub const REPORT_COUNTER: u16 = 53;
    pub const SET_DEPTH_BOUNDS: u16 = 54;
    pub const BIND_TRANSFORM_FEEDBACK_BUFFER: u16 = 55;
    pub const BEGIN_TRANSFORM_FEEDBACK: u16 = 56;
    pub const END_TRANSFORM_FEEDBACK: u16 = 57;
    pub const SET_TEX_POOL_BASE: u16 = 58;
    pub const SET_SAMP_POOL_BASE: u16 = 59;
    pub const FENCE_SYNC: u16 = 60;
    pub const DRAW_TRANSFORM_FEEDBACK: u16 = 61;
    pub const SET_RENDER_TARGET_FORMATS: u16 = 62;
}

use tags::*;

/// Builds `cmd_tag`, `encode_cmd_body`, `decode_cmd_body` and `ALL_TAGS`
/// from one list of `Variant = TAG { fields in wire order }`.
macro_rules! codec_table {
    ($($variant:ident = $tag:ident { $($field:ident),* $(,)? }),* $(,)?) => {
        /// Every tag in the table, in table order.
        pub const ALL_TAGS: &[u16] = &[$($tag),*];

        /// The fixed wire tag of a command.
        pub const fn cmd_tag(cmd: &OvkCmd) -> u16 {
            match cmd {
                $(OvkCmd::$variant { .. } => $tag,)*
            }
        }

        /// Writes the fields of `cmd` in wire order, without tag or length.
        pub fn encode_cmd_body<S: ByteSink + ?Sized>(cmd: &OvkCmd, out: &mut S) {
            match cmd {
                $(OvkCmd::$variant { $($field),* } => {
                    $(Wire::put($field, out);)*
                })*
            }
        }

        /// Reads the fields of the variant that `tag` names.
        ///
        /// Struct fields are evaluated in the order written, which is the
        /// wire order.
        pub fn decode_cmd_body(tag: u16, r: &mut ByteReader<'_>) -> Result<OvkCmd, DecodeError> {
            match tag {
                $($tag => Ok(OvkCmd::$variant { $($field: Wire::read(r)?),* }),)*
                other => Err(DecodeError::UnknownTag(other)),
            }
        }
    };
}

codec_table! {
    SetRenderTargets = SET_RENDER_TARGETS {
        colors, color_mips, color_layers, depth, depth_mip, depth_layer, num_colors
    },
    SetViewport = SET_VIEWPORT { x, y, w, h },
    SetViewportSwizzles = SET_VIEWPORT_SWIZZLES { first, swizzle },
    SetDepthRange = SET_DEPTH_RANGE { near_val, far_val },
    SetScissor = SET_SCISSOR { x, y, w, h },
    SetBlendColor = SET_BLEND_COLOR { rgba },
    SetStencilValueMask = SET_STENCIL_VALUE_MASK { face, mask },
    SetStencilMask = SET_STENCIL_MASK { face, mask },
    SetStencilRef = SET_STENCIL_REF { face, stencil_ref },
    ClearColor = CLEAR_COLOR { idx, mask, is_int, rgba, u32_val },
    ClearDepth = CLEAR_DEPTH { depth, depth_mask, stencil, stencil_mask },
    BindProgram = BIND_PROGRAM { prog, stages },
    BindBlend = BIND_BLEND { val },
    BindColor = BIND_COLOR { val },
    BindChMask = BIND_CH_MASK { val },
    BindPoly = BIND_POLY { val },
    BindDepth = BIND_DEPTH { val },
    BindVtxAttribs = BIND_VTX_ATTRIBS { count, packed },
    BindVtxStreams = BIND_VTX_STREAMS { count, packed },
    BindVtxBuf = BIND_VTX_BUF { idx, addr, size },
    BindUbo = BIND_UBO { stage, slot, addr, size },
    BindUboDeferred = BIND_UBO_DEFERRED { stage, first, count, ranges_ptr },
    BindSsbo = BIND_SSBO { stage, slot, addr, size },
    BindSsboDeferred = BIND_SSBO_DEFERRED { stage, first, count, ranges_ptr },
    BindTex = BIND_TEX { stage, slot, handle },
    BindTexDeferred = BIND_TEX_DEFERRED {
        stage, first, count, handles_ptr, tex_base, samp_base
    },
    BindSepTex = BIND_SEP_TEX { stage, slot, handle },
    BindSepSamp = BIND_SEP_SAMP { stage, slot, handle },
    BindImg = BIND_IMG { stage, slot, handle },
    DispatchCompute = DISPATCH_COMPUTE { gx, gy, gz },
    CopyBufToTex = COPY_BUF_TO_TEX {
        src_addr, dst_tex, reg, mip_level, row_stride, img_stride, flags
    },
    CopyTexToTex = COPY_TEX_TO_TEX {
        src_tex, dst_tex, src_reg, dst_reg, src_mip, dst_mip, flags
    },
    CopyTexToBuf = COPY_TEX_TO_BUF {
        src_tex, dst_addr, reg, mip_level, row_stride, img_stride, flags
    },
    CopyBufToBuf = COPY_BUF_TO_BUF { src_addr, dst_addr, size, flags },
    UpdateUbo = UPDATE_UBO { dst_addr, size, data },
    ClearTex = CLEAR_TEX { tex, reg, mip_level, is_int, rgba, u32_val },
    ClearBuf = CLEAR_BUF { addr, size, val },
    DrawTex = DRAW_TEX { handle, dst, src },
    DrawArrays = DRAW_ARRAYS { mode, first, count, base_inst, inst_count },
    DrawElements = DRAW_ELEMENTS {
        mode, index_type, count, index_addr, base_vertex, base_inst, inst_count
    },
    DrawArraysIndirect = DRAW_ARRAYS_INDIRECT { mode, indirect_addr },
    DrawElementsIndirect = DRAW_ELEMENTS_INDIRECT {
        mode, index_type, index_addr, indirect_addr
    },
    DispatchComputeIndirect = DISPATCH_COMPUTE_INDIRECT { indirect_addr },
    SetRenderEnable = SET_RENDER_ENABLE { enable },
    SetRenderEnableConditional = SET_RENDER_ENABLE_CONDITIONAL { mode, addr },
    ResetCounter = RESET_COUNTER { kind },
    SetRasterizerDiscard = SET_RASTERIZER_DISCARD { discard },
    SetDepthClamp = SET_DEPTH_CLAMP { enable },
    SetPolygonOffsetClamp = SET_POLYGON_OFFSET_CLAMP { factor, units, clamp },
    SetPrimitiveRestart = SET_PRIMITIVE_RESTART { enable, index },
    Downsample = DOWNSAMPLE { src, dst },
    ReportValue = REPORT_VALUE { val, addr },
    ReportCounter = REPORT_COUNTER { kind, addr },
    SetDepthBounds = SET_DEPTH_BOUNDS { enable, min, max },
    BindTransformFeedbackBuffer = BIND_TRANSFORM_FEEDBACK_BUFFER { index, addr, size },
    BeginTransformFeedback = BEGIN_TRANSFORM_FEEDBACK { control },
    EndTransformFeedback = END_TRANSFORM_FEEDBACK { control },
    SetTexPoolBase = SET_TEX_POOL_BASE { base },
    SetSampPoolBase = SET_SAMP_POOL_BASE { base },
    FenceSync = FENCE_SYNC { sync_addr },
    DrawTransformFeedback = DRAW_TRANSFORM_FEEDBACK { mode, control_addr },
    SetRenderTargetFormats = SET_RENDER_TARGET_FORMATS { color_formats },
}
