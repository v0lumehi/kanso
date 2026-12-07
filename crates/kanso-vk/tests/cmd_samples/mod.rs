//! Shared test samples for the command codec tests: one `OvkCmd` value per
//! variant and the literal tag table.

#![allow(dead_code)]

use kanso_vk::cmd_ir::OvkCmd;
use kanso_vk::nvn_shadow::NvnCopyRegion;

/// The tag each variant must have, written as literal numbers. This match
/// has no wildcard arm: a new variant does not compile until it is added
/// here, and a changed tag number fails `tags_are_stable`.
pub fn expected_tag(cmd: &OvkCmd) -> u16 {
    match cmd {
        OvkCmd::SetRenderTargets { .. } => 1,
        OvkCmd::SetViewport { .. } => 2,
        OvkCmd::SetViewportSwizzles { .. } => 3,
        OvkCmd::SetDepthRange { .. } => 4,
        OvkCmd::SetScissor { .. } => 5,
        OvkCmd::SetBlendColor { .. } => 6,
        OvkCmd::SetStencilValueMask { .. } => 7,
        OvkCmd::SetStencilMask { .. } => 8,
        OvkCmd::SetStencilRef { .. } => 9,
        OvkCmd::ClearColor { .. } => 10,
        OvkCmd::ClearDepth { .. } => 11,
        OvkCmd::BindProgram { .. } => 12,
        OvkCmd::BindBlend { .. } => 13,
        OvkCmd::BindColor { .. } => 14,
        OvkCmd::BindChMask { .. } => 15,
        OvkCmd::BindPoly { .. } => 16,
        OvkCmd::BindDepth { .. } => 17,
        OvkCmd::BindVtxAttribs { .. } => 18,
        OvkCmd::BindVtxStreams { .. } => 19,
        OvkCmd::BindVtxBuf { .. } => 20,
        OvkCmd::BindUbo { .. } => 21,
        OvkCmd::BindUboDeferred { .. } => 22,
        OvkCmd::BindSsbo { .. } => 23,
        OvkCmd::BindSsboDeferred { .. } => 24,
        OvkCmd::BindTex { .. } => 25,
        OvkCmd::BindTexDeferred { .. } => 26,
        OvkCmd::BindSepTex { .. } => 27,
        OvkCmd::BindSepSamp { .. } => 28,
        OvkCmd::BindImg { .. } => 29,
        OvkCmd::DispatchCompute { .. } => 30,
        OvkCmd::CopyBufToTex { .. } => 31,
        OvkCmd::CopyTexToTex { .. } => 32,
        OvkCmd::CopyTexToBuf { .. } => 33,
        OvkCmd::CopyBufToBuf { .. } => 34,
        OvkCmd::UpdateUbo { .. } => 35,
        OvkCmd::ClearTex { .. } => 36,
        OvkCmd::ClearBuf { .. } => 37,
        OvkCmd::DrawTex { .. } => 38,
        OvkCmd::DrawArrays { .. } => 39,
        OvkCmd::DrawElements { .. } => 40,
        OvkCmd::DrawArraysIndirect { .. } => 41,
        OvkCmd::DrawElementsIndirect { .. } => 42,
        OvkCmd::DispatchComputeIndirect { .. } => 43,
        OvkCmd::SetRenderEnable { .. } => 44,
        OvkCmd::SetRenderEnableConditional { .. } => 45,
        OvkCmd::ResetCounter { .. } => 46,
        OvkCmd::SetRasterizerDiscard { .. } => 47,
        OvkCmd::SetDepthClamp { .. } => 48,
        OvkCmd::SetPolygonOffsetClamp { .. } => 49,
        OvkCmd::SetPrimitiveRestart { .. } => 50,
        OvkCmd::Downsample { .. } => 51,
        OvkCmd::ReportValue { .. } => 52,
        OvkCmd::ReportCounter { .. } => 53,
        OvkCmd::SetDepthBounds { .. } => 54,
    }
}

fn reg(seed: i32) -> NvnCopyRegion {
    NvnCopyRegion {
        xoffset: seed,
        yoffset: -seed - 1,
        zoffset: seed * 3,
        width: 640 + seed,
        height: 360 - seed,
        depth: 7,
    }
}

/// One value per variant, with non-zero and distinct field values.
pub fn one_of_each() -> Vec<OvkCmd> {
    let mut data = [0u8; 64];
    for (i, b) in data.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(37).wrapping_add(5);
    }
    vec![
        OvkCmd::SetRenderTargets {
            colors: [0x8000_1000, 0x8000_2000, 3, 4, 5, 6, 7, u64::MAX],
            color_mips: [1, 2, 3, 4, 5, 6, 7, 255],
            color_layers: [10, 20, 30, 40, 50, 60, 70, u16::MAX],
            depth: 0x8000_9000,
            depth_mip: 3,
            depth_layer: 513,
            num_colors: 2,
        },
        OvkCmd::SetViewport {
            x: 1.5,
            y: -2.25,
            w: 1280.0,
            h: 720.0,
        },
        OvkCmd::SetViewportSwizzles {
            first: 1,
            swizzle: [1, 3, 5, 7],
        },
        OvkCmd::SetDepthRange {
            near_val: 0.125,
            far_val: 0.875,
        },
        OvkCmd::SetScissor {
            x: -4,
            y: 8,
            w: 1920,
            h: 1080,
        },
        OvkCmd::SetBlendColor {
            rgba: [0.1, 0.2, 0.3, f32::MIN_POSITIVE],
        },
        OvkCmd::SetStencilValueMask {
            face: 3,
            mask: 0xAB,
        },
        OvkCmd::SetStencilMask {
            face: 1,
            mask: 0xCD,
        },
        OvkCmd::SetStencilRef {
            face: 2,
            stencil_ref: -7,
        },
        OvkCmd::ClearColor {
            idx: 2,
            mask: 0xF,
            is_int: true,
            rgba: [1.0, 0.5, 0.25, -0.0],
            u32_val: [9, 8, 7, u32::MAX],
        },
        OvkCmd::ClearDepth {
            depth: 0.75,
            depth_mask: true,
            stencil: 0x55,
            stencil_mask: 0xFF,
        },
        OvkCmd::BindProgram {
            prog: 0x0000_0080_1234_5670,
            stages: 0x23,
        },
        OvkCmd::BindBlend {
            val: 0x0123_4567_89AB_CDEF,
        },
        OvkCmd::BindColor { val: 0x0000_8300 },
        OvkCmd::BindChMask { val: 0x0F0F_0F0F },
        OvkCmd::BindPoly { val: 0x13 },
        OvkCmd::BindDepth {
            val: 0xDEAD_BEEF_0000_0005,
        },
        OvkCmd::BindVtxAttribs {
            count: 5,
            packed: core::array::from_fn(|i| 0x1000_0000 + i as u32),
        },
        OvkCmd::BindVtxStreams {
            count: 3,
            packed: core::array::from_fn(|i| 0x2_0000_0000 + i as u64 * 3),
        },
        OvkCmd::BindVtxBuf {
            idx: 2,
            addr: 0x5_0000_0000,
            size: 0x4000,
        },
        OvkCmd::BindUbo {
            stage: 1,
            slot: 3,
            addr: 0x6_0000_0100,
            size: 0x100,
        },
        OvkCmd::BindUboDeferred {
            stage: 0,
            first: 2,
            count: 4,
            ranges_ptr: 0x7F_1234_5000,
        },
        OvkCmd::BindSsbo {
            stage: 2,
            slot: 5,
            addr: 0x6_1000_0000,
            size: 0x2_0000,
        },
        OvkCmd::BindSsboDeferred {
            stage: 3,
            first: 0,
            count: 2,
            ranges_ptr: 0x7F_2222_0000,
        },
        OvkCmd::BindTex {
            stage: 1,
            slot: 63,
            handle: 0x0000_0101_0000_0203,
        },
        OvkCmd::BindTexDeferred {
            stage: 1,
            first: 4,
            count: 3,
            handles_ptr: 0x7F_3333_0008,
            tex_base: 256,
            samp_base: 32,
        },
        OvkCmd::BindSepTex {
            stage: 0,
            slot: 127,
            handle: 0x301,
        },
        OvkCmd::BindSepSamp {
            stage: 1,
            slot: 100,
            handle: 0x41,
        },
        OvkCmd::BindImg {
            stage: 2,
            slot: 31,
            handle: 0x77,
        },
        OvkCmd::DispatchCompute {
            gx: 64,
            gy: 32,
            gz: 1,
        },
        OvkCmd::CopyBufToTex {
            src_addr: 0x8_0000_0000,
            dst_tex: 0x80_0000_1000,
            reg: reg(1),
            mip_level: 2,
            row_stride: 4096,
            img_stride: 4096 * 64,
            flags: 1,
        },
        OvkCmd::CopyTexToTex {
            src_tex: 0x80_0000_2000,
            dst_tex: 0x80_0000_3000,
            src_reg: reg(2),
            dst_reg: reg(3),
            src_mip: 1,
            dst_mip: 0,
            flags: 4,
        },
        OvkCmd::CopyTexToBuf {
            src_tex: 0x80_0000_4000,
            dst_addr: 0x8_1000_0000,
            reg: reg(4),
            mip_level: 0,
            row_stride: 256,
            img_stride: 0,
            flags: -1,
        },
        OvkCmd::CopyBufToBuf {
            src_addr: 0x9_0000_0000,
            dst_addr: 0x9_1000_0000,
            size: 777,
            flags: 2,
        },
        OvkCmd::UpdateUbo {
            dst_addr: 0x6_0000_0140,
            size: 48,
            data,
        },
        OvkCmd::ClearTex {
            tex: 0x80_0000_5000,
            reg: reg(5),
            mip_level: 3,
            is_int: false,
            rgba: [0.0, 1.0, 0.5, 1.0],
            u32_val: [1, 2, 3, 4],
        },
        OvkCmd::ClearBuf {
            addr: 0xA_0000_0000,
            size: 0x1_0000,
            val: 0xCAFE_F00D,
        },
        OvkCmd::DrawTex {
            handle: 0x0000_0002_0000_0010,
            dst: [0.0, 0.0, 1280.0, 720.0],
            src: [0.0, 0.0, 640.0, 360.0],
        },
        OvkCmd::DrawArrays {
            mode: 4,
            first: 6,
            count: 300,
            base_inst: 2,
            inst_count: 9,
        },
        OvkCmd::DrawElements {
            mode: 5,
            index_type: 1,
            count: 600,
            index_addr: 0xB_0000_0000,
            base_vertex: -3,
            base_inst: 1,
            inst_count: 1,
        },
        OvkCmd::DrawArraysIndirect {
            mode: 4,
            indirect_addr: 0xC_0000_0010,
        },
        OvkCmd::DrawElementsIndirect {
            mode: 4,
            index_type: 2,
            index_addr: 0xB_1000_0000,
            indirect_addr: 0xC_0000_0040,
        },
        OvkCmd::DispatchComputeIndirect {
            indirect_addr: 0xC_0000_0080,
        },
        OvkCmd::SetRenderEnable { enable: false },
        OvkCmd::SetRenderEnableConditional {
            mode: 1,
            addr: 0xD_0000_0000,
        },
        OvkCmd::ResetCounter { kind: 6 },
        OvkCmd::SetRasterizerDiscard { discard: true },
        OvkCmd::SetDepthClamp { enable: true },
        OvkCmd::SetPolygonOffsetClamp {
            factor: 1.25,
            units: -2.0,
            clamp: 0.01,
        },
        OvkCmd::SetPrimitiveRestart {
            enable: true,
            index: 0xFFFF,
        },
        OvkCmd::Downsample {
            src: 0x80_0000_6000,
            dst: 0x80_0000_7000,
        },
        OvkCmd::ReportValue {
            val: 0x1234,
            addr: 0xE_0000_0000,
        },
        OvkCmd::ReportCounter {
            kind: 2,
            addr: 0xE_0000_0010,
        },
        OvkCmd::SetDepthBounds {
            enable: true,
            min: 0.125,
            max: 0.75,
        },
    ]
}
