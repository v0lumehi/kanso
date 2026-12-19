//! NVN-HLE command buffer IR, replay state, UBO chunking, and recorded command handles.

use alloc::vec::Vec;

pub use crate::cmd_state::OvkReplayState;
use crate::nvn_shadow::NvnCopyRegion;

pub const OVK_MAX_COLOR_TARGETS: usize = 8;
pub const OVK_MAX_VTX_ATTRIBS: usize = 16;
pub const OVK_MAX_VTX_STREAMS: usize = 8;
pub const OVK_MAX_UBOS: usize = 16;
pub const OVK_MAX_SSBOS: usize = 16;
pub const OVK_MAX_TEX_BINDS: usize = 64;
pub const OVK_MAX_SEP_TEX: usize = 128;
pub const OVK_MAX_SEP_SAMP: usize = 128;
pub const OVK_MAX_IMG_BINDS: usize = 32;
pub const OVK_STAGE_COUNT: usize = 4;
pub const OVK_UPLOAD_CAP: usize = 80 * 1024 * 1024;
pub const OVK_FIF: usize = 2;

pub const OVK_REC_HANDLE_TAG: u64 = 0x4F56_4B00_0000_0000;
pub const OVK_REC_HANDLE_MASK: u64 = 0xFFFF_FFFF_FF00_0000;
pub const OVK_MAX_RECORDED_CMDS: u32 = 1024;
pub const OVK_UBO_UPDATE_CHUNK_BYTES: usize = 64;
pub const OVK_COUNTER_REPORT_BYTES: usize = 16;

pub const NVN_STAGE_VERTEX: i32 = 0;
pub const NVN_STAGE_FRAGMENT: i32 = 1;
pub const NVN_STAGE_GEOMETRY: i32 = 2;
pub const NVN_STAGE_COMPUTE: i32 = 5;

pub const NVN_STAGE_BIT_VERTEX: i32 = 0x01;
pub const NVN_STAGE_BIT_FRAGMENT: i32 = 0x02;
pub const NVN_STAGE_BIT_GEOMETRY: i32 = 0x04;
pub const NVN_STAGE_BIT_COMPUTE: i32 = 0x20;

pub const DEFAULT_VIEWPORT_SWIZZLE: [u32; 4] = [0, 2, 4, 6];

/// Maps NVN shader stage enum (`0=VS, 1=FS, 5=CS, 2=GS`) into the 4-slot replay array index (`0, 1, 2, 3`).
pub const fn map_nvn_stage_slot(nvn_stage: i32) -> Option<usize> {
    match nvn_stage {
        NVN_STAGE_VERTEX => Some(0),
        NVN_STAGE_FRAGMENT => Some(1),
        NVN_STAGE_COMPUTE => Some(2),
        NVN_STAGE_GEOMETRY => Some(3),
        _ => None,
    }
}

/// Encodes a recorded command-buffer handle from a slot index (`< 0x0100_0000`).
pub const fn make_rec_handle(slot: u32) -> u64 {
    OVK_REC_HANDLE_TAG | ((slot as u64) & 0x00FF_FFFF)
}

/// Decodes a recorded command-buffer handle back into its slot index if tagged.
pub const fn decode_rec_handle(handle: u64) -> Option<u32> {
    if (handle & OVK_REC_HANDLE_MASK) == OVK_REC_HANDLE_TAG {
        Some((handle & 0x00FF_FFFF) as u32)
    } else {
        None
    }
}

/// Builds the 16-byte GPU counter/timestamp report `[1, system_tick]`.
pub const fn make_counter_report(system_tick: u64) -> [u64; 2] {
    [1, system_tick]
}

/// `NVN_COUNTER_TYPE_TIMESTAMP`: end-of-pipe GPU timestamp (counter word = 0).
pub const NVN_COUNTER_TYPE_TIMESTAMP: i32 = 0;
/// `NVN_COUNTER_TYPE_TIMESTAMP_TOP`: top-of-pipe GPU timestamp (counter word = 0).
pub const NVN_COUNTER_TYPE_TIMESTAMP_TOP: i32 = 16;

/// Builds a 16-byte `NVNcounterData` report `[counter, system_tick]` matching `kind`.
pub const fn make_counter_report_for_kind(kind: i32, counter: u64, system_tick: u64) -> [u64; 2] {
    let cnt = if kind == NVN_COUNTER_TYPE_TIMESTAMP || kind == NVN_COUNTER_TYPE_TIMESTAMP_TOP { 0 } else { counter };
    [cnt, system_tick]
}

/// Recorded NVN-HLE command IR (`ovk_types.h` + Follow-up #2/#3 extensions).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OvkCmd {
    SetRenderTargets {
        colors: [u64; OVK_MAX_COLOR_TARGETS],
        color_mips: [u8; OVK_MAX_COLOR_TARGETS],
        color_layers: [u16; OVK_MAX_COLOR_TARGETS],
        depth: u64,
        depth_mip: u8,
        depth_layer: u16,
        num_colors: usize,
    },
    SetRenderTargetFormats {
        color_formats: [u16; OVK_MAX_COLOR_TARGETS],
    },
    SetViewport {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    SetViewportSwizzles {
        first: i32,
        swizzle: [u32; 4],
    },
    SetDepthRange {
        near_val: f32,
        far_val: f32,
    },
    SetScissor {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    },
    SetBlendColor {
        rgba: [f32; 4],
    },
    SetStencilValueMask {
        face: i32,
        mask: u32,
    },
    SetStencilMask {
        face: i32,
        mask: u32,
    },
    SetStencilRef {
        face: i32,
        stencil_ref: i32,
    },
    ClearColor {
        idx: i32,
        mask: i32,
        is_int: bool,
        rgba: [f32; 4],
        u32_val: [u32; 4],
    },
    ClearDepth {
        depth: f32,
        depth_mask: bool,
        stencil: i32,
        stencil_mask: u32,
    },
    BindProgram {
        prog: u64,
        stages: i32,
    },
    BindBlend {
        val: u64,
    },
    BindColor {
        val: u32,
    },
    BindChMask {
        val: u32,
    },
    BindPoly {
        val: u32,
    },
    BindDepth {
        val: u64,
    },
    BindVtxAttribs {
        count: u32,
        packed: [u32; OVK_MAX_VTX_ATTRIBS],
    },
    BindVtxStreams {
        count: u32,
        packed: [u64; OVK_MAX_VTX_STREAMS],
    },
    BindVtxBuf {
        idx: usize,
        addr: u64,
        size: u64,
    },
    BindUbo {
        stage: usize,
        slot: usize,
        addr: u64,
        size: u64,
    },
    BindUboDeferred {
        stage: usize,
        first: i32,
        count: i32,
        ranges_ptr: u64,
    },
    BindSsbo {
        stage: usize,
        slot: usize,
        addr: u64,
        size: u64,
    },
    BindSsboDeferred {
        stage: usize,
        first: i32,
        count: i32,
        ranges_ptr: u64,
    },
    BindTex {
        stage: usize,
        slot: usize,
        handle: u64,
    },
    BindTexDeferred {
        stage: usize,
        first: i32,
        count: i32,
        handles_ptr: u64,
        tex_base: u32,
        samp_base: u32,
    },
    BindSepTex {
        stage: usize,
        slot: usize,
        handle: u64,
    },
    BindSepSamp {
        stage: usize,
        slot: usize,
        handle: u64,
    },
    BindImg {
        stage: usize,
        slot: usize,
        handle: u64,
    },
    DispatchCompute {
        gx: u32,
        gy: u32,
        gz: u32,
    },
    CopyBufToTex {
        src_addr: u64,
        dst_tex: u64,
        reg: NvnCopyRegion,
        mip_level: i32,
        row_stride: u32,
        img_stride: u32,
        flags: i32,
    },
    CopyTexToTex {
        src_tex: u64,
        dst_tex: u64,
        src_reg: NvnCopyRegion,
        dst_reg: NvnCopyRegion,
        src_mip: i32,
        dst_mip: i32,
        flags: i32,
    },
    CopyTexToBuf {
        src_tex: u64,
        dst_addr: u64,
        reg: NvnCopyRegion,
        mip_level: i32,
        row_stride: u32,
        img_stride: u32,
        flags: i32,
    },
    CopyBufToBuf {
        src_addr: u64,
        dst_addr: u64,
        size: u64,
        flags: i32,
    },
    UpdateUbo {
        dst_addr: u64,
        size: u32,
        data: [u8; OVK_UBO_UPDATE_CHUNK_BYTES],
    },
    ClearTex {
        tex: u64,
        reg: NvnCopyRegion,
        mip_level: i32,
        is_int: bool,
        rgba: [f32; 4],
        u32_val: [u32; 4],
    },
    ClearBuf {
        addr: u64,
        size: u64,
        val: u32,
    },
    DrawTex {
        handle: u64,
        dst: [f32; 4],
        src: [f32; 4],
    },
    DrawArrays {
        mode: i32,
        first: i32,
        count: i32,
        base_inst: i32,
        inst_count: i32,
    },
    DrawElements {
        mode: i32,
        index_type: i32,
        count: i32,
        index_addr: u64,
        base_vertex: i32,
        base_inst: i32,
        inst_count: i32,
    },
    DrawArraysIndirect {
        mode: i32,
        indirect_addr: u64,
    },
    DrawElementsIndirect {
        mode: i32,
        index_type: i32,
        index_addr: u64,
        indirect_addr: u64,
    },
    DispatchComputeIndirect {
        indirect_addr: u64,
    },
    SetRenderEnable {
        enable: bool,
    },
    SetRenderEnableConditional {
        mode: i32,
        addr: u64,
    },
    ResetCounter {
        kind: i32,
    },
    SetRasterizerDiscard {
        discard: bool,
    },
    SetDepthClamp {
        enable: bool,
    },
    SetPolygonOffsetClamp {
        factor: f32,
        units: f32,
        clamp: f32,
    },
    SetPrimitiveRestart {
        enable: bool,
        index: i32,
    },
    Downsample {
        src: u64,
        dst: u64,
    },
    ReportValue {
        val: u32,
        addr: u64,
    },
    ReportCounter {
        kind: i32,
        addr: u64,
    },
    /// `nvnCommandBufferSetDepthBounds`: turns the depth bounds test on or
    /// off and sets the depth range `[min, max]` that it keeps.
    SetDepthBounds {
        enable: bool,
        min: f32,
        max: f32,
    },
    BindTransformFeedbackBuffer {
        index: u8,
        addr: u64,
        size: u64,
    },
    BeginTransformFeedback {
        control: u64,
    },
    EndTransformFeedback {
        control: u64,
    },
    DrawTransformFeedback {
        mode: i32,
        control_addr: u64,
    },
    SetTexPoolBase {
        base: u32,
    },
    SetSampPoolBase {
        base: u32,
    },
    FenceSync {
        sync_addr: u64,
    },
}

impl OvkCmd {
    /// The variant's name, for a log line.
    pub const fn name(&self) -> &'static str {
        match self {
            OvkCmd::SetRenderTargets { .. } => "SetRenderTargets",
            OvkCmd::SetRenderTargetFormats { .. } => "SetRenderTargetFormats",
            OvkCmd::SetViewport { .. } => "SetViewport",
            OvkCmd::SetViewportSwizzles { .. } => "SetViewportSwizzles",
            OvkCmd::SetDepthRange { .. } => "SetDepthRange",
            OvkCmd::SetScissor { .. } => "SetScissor",
            OvkCmd::SetBlendColor { .. } => "SetBlendColor",
            OvkCmd::SetStencilValueMask { .. } => "SetStencilValueMask",
            OvkCmd::SetStencilMask { .. } => "SetStencilMask",
            OvkCmd::SetStencilRef { .. } => "SetStencilRef",
            OvkCmd::ClearColor { .. } => "ClearColor",
            OvkCmd::ClearDepth { .. } => "ClearDepth",
            OvkCmd::BindProgram { .. } => "BindProgram",
            OvkCmd::BindBlend { .. } => "BindBlend",
            OvkCmd::BindColor { .. } => "BindColor",
            OvkCmd::BindChMask { .. } => "BindChMask",
            OvkCmd::BindPoly { .. } => "BindPoly",
            OvkCmd::BindDepth { .. } => "BindDepth",
            OvkCmd::BindVtxAttribs { .. } => "BindVtxAttribs",
            OvkCmd::BindVtxStreams { .. } => "BindVtxStreams",
            OvkCmd::BindVtxBuf { .. } => "BindVtxBuf",
            OvkCmd::BindUbo { .. } => "BindUbo",
            OvkCmd::BindUboDeferred { .. } => "BindUboDeferred",
            OvkCmd::BindSsbo { .. } => "BindSsbo",
            OvkCmd::BindSsboDeferred { .. } => "BindSsboDeferred",
            OvkCmd::BindTex { .. } => "BindTex",
            OvkCmd::BindTexDeferred { .. } => "BindTexDeferred",
            OvkCmd::BindSepTex { .. } => "BindSepTex",
            OvkCmd::BindSepSamp { .. } => "BindSepSamp",
            OvkCmd::BindImg { .. } => "BindImg",
            OvkCmd::DispatchCompute { .. } => "DispatchCompute",
            OvkCmd::CopyBufToTex { .. } => "CopyBufToTex",
            OvkCmd::CopyTexToTex { .. } => "CopyTexToTex",
            OvkCmd::CopyTexToBuf { .. } => "CopyTexToBuf",
            OvkCmd::CopyBufToBuf { .. } => "CopyBufToBuf",
            OvkCmd::UpdateUbo { .. } => "UpdateUbo",
            OvkCmd::ClearTex { .. } => "ClearTex",
            OvkCmd::ClearBuf { .. } => "ClearBuf",
            OvkCmd::DrawTex { .. } => "DrawTex",
            OvkCmd::DrawArrays { .. } => "DrawArrays",
            OvkCmd::DrawElements { .. } => "DrawElements",
            OvkCmd::DrawArraysIndirect { .. } => "DrawArraysIndirect",
            OvkCmd::DrawElementsIndirect { .. } => "DrawElementsIndirect",
            OvkCmd::DispatchComputeIndirect { .. } => "DispatchComputeIndirect",
            OvkCmd::SetRenderEnable { .. } => "SetRenderEnable",
            OvkCmd::SetRenderEnableConditional { .. } => "SetRenderEnableConditional",
            OvkCmd::ResetCounter { .. } => "ResetCounter",
            OvkCmd::SetRasterizerDiscard { .. } => "SetRasterizerDiscard",
            OvkCmd::SetDepthClamp { .. } => "SetDepthClamp",
            OvkCmd::SetPolygonOffsetClamp { .. } => "SetPolygonOffsetClamp",
            OvkCmd::SetPrimitiveRestart { .. } => "SetPrimitiveRestart",
            OvkCmd::Downsample { .. } => "Downsample",
            OvkCmd::ReportValue { .. } => "ReportValue",
            OvkCmd::ReportCounter { .. } => "ReportCounter",
            OvkCmd::SetDepthBounds { .. } => "SetDepthBounds",
            OvkCmd::BindTransformFeedbackBuffer { .. } => "BindTransformFeedbackBuffer",
            OvkCmd::BeginTransformFeedback { .. } => "BeginTransformFeedback",
            OvkCmd::EndTransformFeedback { .. } => "EndTransformFeedback",
            OvkCmd::DrawTransformFeedback { .. } => "DrawTransformFeedback",
            OvkCmd::SetTexPoolBase { .. } => "SetTexPoolBase",
            OvkCmd::SetSampPoolBase { .. } => "SetSampPoolBase",
            OvkCmd::FenceSync { .. } => "FenceSync",
        }
    }
}

/// Splits an inline `nvnCommandBufferUpdateUniformBuffer` payload into `<= 64`-byte `UpdateUbo` IR cmds.
pub fn chunk_ubo_updates(buf_addr: u64, offset: i64, data: &[u8]) -> Vec<OvkCmd> {
    iter_ubo_updates(buf_addr, offset, data).collect()
}

/// Record directly into a command buffer without allocating a temporary command list per update.
pub fn iter_ubo_updates(buf_addr: u64, offset: i64, data: &[u8]) -> impl Iterator<Item = OvkCmd> + '_ {
    let base = buf_addr.wrapping_add(offset as u64);
    let data = if offset < 0 { &[] } else { data };
    data.chunks(OVK_UBO_UPDATE_CHUNK_BYTES).enumerate().map(move |(i, chunk)| {
        let mut buf = [0u8; OVK_UBO_UPDATE_CHUNK_BYTES];
        buf[..chunk.len()].copy_from_slice(chunk);
        let dst_addr = base.wrapping_add((i * OVK_UBO_UPDATE_CHUNK_BYTES) as u64);
        OvkCmd::UpdateUbo { dst_addr, size: chunk.len() as u32, data: buf }
    })
}
