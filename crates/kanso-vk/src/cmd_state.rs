//! Replay state tracking for NVN-HLE command buffers.

use crate::bitpack::{ovk_pack32, ovk_pack64, ovk_unpack64};
use crate::cmd_ir::{
    OvkCmd, DEFAULT_VIEWPORT_SWIZZLE, NVN_STAGE_BIT_COMPUTE, NVN_STAGE_BIT_FRAGMENT, NVN_STAGE_BIT_GEOMETRY,
    NVN_STAGE_BIT_VERTEX, OVK_MAX_COLOR_TARGETS, OVK_MAX_IMG_BINDS, OVK_MAX_SEP_SAMP, OVK_MAX_SEP_TEX, OVK_MAX_SSBOS,
    OVK_MAX_TEX_BINDS, OVK_MAX_UBOS, OVK_MAX_VTX_ATTRIBS, OVK_MAX_VTX_STREAMS, OVK_STAGE_COUNT,
};

#[derive(Clone, Debug, PartialEq)]
pub struct OvkReplayState {
    pub colors: [u64; OVK_MAX_COLOR_TARGETS],
    pub color_mips: [u8; OVK_MAX_COLOR_TARGETS],
    pub color_layers: [u16; OVK_MAX_COLOR_TARGETS],
    pub color_formats: [u16; OVK_MAX_COLOR_TARGETS],
    pub depth: u64,
    pub depth_mip: u8,
    pub depth_layer: u16,
    pub num_colors: usize,
    pub has_vp: bool,
    pub vp_x: f32,
    pub vp_y: f32,
    pub vp_w: f32,
    pub vp_h: f32,
    pub vp_swizzle: [u32; 4],
    pub has_depth_range: bool,
    pub depth_near: f32,
    pub depth_far: f32,
    pub has_scissor: bool,
    pub sc_x: i32,
    pub sc_y: i32,
    pub sc_w: i32,
    pub sc_h: i32,
    pub blend_color: [f32; 4],
    pub stencil_val_mask: [u32; 2],
    pub stencil_write_mask: [u32; 2],
    pub stencil_ref: [i32; 2],
    pub prog_vs: u64,
    pub prog_fs: u64,
    pub prog_gs: u64,
    pub prog_cs: u64,
    pub blend: [u64; OVK_MAX_COLOR_TARGETS],
    pub color_state: u32,
    pub chmask: u32,
    pub poly: u32,
    pub depth_state: u64,
    pub num_attribs: u32,
    pub attribs: [u32; OVK_MAX_VTX_ATTRIBS],
    pub num_streams: u32,
    pub streams: [u64; OVK_MAX_VTX_STREAMS],
    pub vb_addr: [u64; OVK_MAX_VTX_STREAMS],
    pub vb_size: [u64; OVK_MAX_VTX_STREAMS],
    pub ubo_addr: [[u64; OVK_MAX_UBOS]; OVK_STAGE_COUNT],
    pub ubo_size: [[u64; OVK_MAX_UBOS]; OVK_STAGE_COUNT],
    pub ssbo_addr: [[u64; OVK_MAX_SSBOS]; OVK_STAGE_COUNT],
    pub ssbo_size: [[u64; OVK_MAX_SSBOS]; OVK_STAGE_COUNT],
    pub tex_bound: [[bool; OVK_MAX_TEX_BINDS]; OVK_STAGE_COUNT],
    pub tex_handle: [[u64; OVK_MAX_TEX_BINDS]; OVK_STAGE_COUNT],
    pub sep_tex_bound: [[bool; OVK_MAX_SEP_TEX]; OVK_STAGE_COUNT],
    pub sep_tex_handle: [[u64; OVK_MAX_SEP_TEX]; OVK_STAGE_COUNT],
    pub sep_samp_bound: [[bool; OVK_MAX_SEP_SAMP]; OVK_STAGE_COUNT],
    pub sep_samp_handle: [[u64; OVK_MAX_SEP_SAMP]; OVK_STAGE_COUNT],
    pub img_bound: [[bool; OVK_MAX_IMG_BINDS]; OVK_STAGE_COUNT],
    pub img_handle: [[u64; OVK_MAX_IMG_BINDS]; OVK_STAGE_COUNT],
    pub render_enable: bool,
    pub rasterizer_discard: bool,
    pub depth_clamp: bool,
    pub prim_restart: bool,
    pub depth_bias_factor: f32,
    pub depth_bias_units: f32,
    pub depth_bias_clamp: f32,
    /// The depth bounds test (`nvnCommandBufferSetDepthBounds`): on or off, and
    /// the depth range it keeps. NVN starts with the test off and `0.0..1.0`.
    pub depth_bounds_enable: bool,
    pub depth_bounds_min: f32,
    pub depth_bounds_max: f32,
    pub tf_addr: [u64; 4],
    pub tf_size: [u64; 4],
    pub tf_control: u64,
    pub tf_active: bool,
    pub tex_pool_base: u32,
    pub samp_pool_base: u32,
}

impl Default for OvkReplayState {
    fn default() -> Self {
        Self::new()
    }
}

impl OvkReplayState {
    pub fn new() -> Self {
        let mut def_b = 0u64;
        def_b = ovk_pack64(def_b, 3, 7, 2);
        def_b = ovk_pack64(def_b, 10, 7, 1);
        def_b = ovk_pack64(def_b, 17, 7, 2);
        def_b = ovk_pack64(def_b, 24, 7, 1);
        def_b = ovk_pack64(def_b, 31, 3, 1);
        def_b = ovk_pack64(def_b, 34, 3, 1);
        Self {
            colors: [0; OVK_MAX_COLOR_TARGETS],
            color_mips: [0; OVK_MAX_COLOR_TARGETS],
            color_layers: [0; OVK_MAX_COLOR_TARGETS],
            color_formats: [0; OVK_MAX_COLOR_TARGETS],
            depth: 0,
            depth_mip: 0,
            depth_layer: 0,
            num_colors: 0,
            has_vp: false,
            vp_x: 0.0,
            vp_y: 0.0,
            vp_w: 0.0,
            vp_h: 0.0,
            vp_swizzle: DEFAULT_VIEWPORT_SWIZZLE,
            has_depth_range: false,
            depth_near: 0.0,
            depth_far: 1.0,
            has_scissor: false,
            sc_x: 0,
            sc_y: 0,
            sc_w: 0,
            sc_h: 0,
            blend_color: [0.0; 4],
            stencil_val_mask: [0xFF; 2],
            stencil_write_mask: [0xFF; 2],
            stencil_ref: [0; 2],
            prog_vs: 0,
            prog_fs: 0,
            prog_gs: 0,
            prog_cs: 0,
            blend: [def_b; OVK_MAX_COLOR_TARGETS],
            color_state: ovk_pack32(ovk_pack32(0, 8, 4, 3), 12, 4, 8),
            chmask: 0xFFFF_FFFF,
            poly: ovk_pack32(ovk_pack32(0, 2, 1, 1), 3, 2, 2),
            depth_state: ovk_pack64(ovk_pack64(0, 1, 1, 1), 2, 4, 2),
            num_attribs: 0,
            attribs: [0; OVK_MAX_VTX_ATTRIBS],
            num_streams: 0,
            streams: [0; OVK_MAX_VTX_STREAMS],
            vb_addr: [0; OVK_MAX_VTX_STREAMS],
            vb_size: [0; OVK_MAX_VTX_STREAMS],
            ubo_addr: [[0; OVK_MAX_UBOS]; OVK_STAGE_COUNT],
            ubo_size: [[0; OVK_MAX_UBOS]; OVK_STAGE_COUNT],
            ssbo_addr: [[0; OVK_MAX_SSBOS]; OVK_STAGE_COUNT],
            ssbo_size: [[0; OVK_MAX_SSBOS]; OVK_STAGE_COUNT],
            tex_bound: [[false; OVK_MAX_TEX_BINDS]; OVK_STAGE_COUNT],
            tex_handle: [[0; OVK_MAX_TEX_BINDS]; OVK_STAGE_COUNT],
            sep_tex_bound: [[false; OVK_MAX_SEP_TEX]; OVK_STAGE_COUNT],
            sep_tex_handle: [[0; OVK_MAX_SEP_TEX]; OVK_STAGE_COUNT],
            sep_samp_bound: [[false; OVK_MAX_SEP_SAMP]; OVK_STAGE_COUNT],
            sep_samp_handle: [[0; OVK_MAX_SEP_SAMP]; OVK_STAGE_COUNT],
            img_bound: [[false; OVK_MAX_IMG_BINDS]; OVK_STAGE_COUNT],
            img_handle: [[0; OVK_MAX_IMG_BINDS]; OVK_STAGE_COUNT],
            render_enable: true,
            rasterizer_discard: false,
            depth_clamp: false,
            prim_restart: false,
            depth_bias_factor: 0.0,
            depth_bias_units: 0.0,
            depth_bias_clamp: 0.0,
            depth_bounds_enable: false,
            depth_bounds_min: 0.0,
            depth_bounds_max: 1.0,
            tf_addr: [0; 4],
            tf_size: [0; 4],
            tf_control: 0,
            tf_active: false,
            tex_pool_base: 0,
            samp_pool_base: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Applies pure state-tracking commands matching `ovk_vk_replay.c`.
    pub fn apply_state_cmd(&mut self, cmd: &OvkCmd) {
        match *cmd {
            OvkCmd::SetRenderTargets {
                colors,
                color_mips,
                color_layers,
                depth,
                depth_mip,
                depth_layer,
                num_colors,
            } => {
                let n = num_colors.min(OVK_MAX_COLOR_TARGETS);
                self.num_colors = n;
                for c in 0..OVK_MAX_COLOR_TARGETS {
                    if c < n {
                        self.colors[c] = colors[c];
                        self.color_mips[c] = color_mips[c];
                        self.color_layers[c] = color_layers[c];
                    } else {
                        self.colors[c] = 0;
                        self.color_mips[c] = 0;
                        self.color_layers[c] = 0;
                    }
                }
                self.depth = depth;
                self.depth_mip = depth_mip;
                self.depth_layer = depth_layer;
                self.color_formats = [0; OVK_MAX_COLOR_TARGETS];
            }
            OvkCmd::SetRenderTargetFormats { color_formats } => {
                self.color_formats = color_formats;
            }
            OvkCmd::SetViewport { x, y, w, h } => {
                self.has_vp = true;
                self.vp_x = x;
                self.vp_y = y;
                self.vp_w = w;
                self.vp_h = h;
            }
            OvkCmd::SetViewportSwizzles { first, swizzle } => {
                if first == 0 {
                    self.vp_swizzle = swizzle;
                }
            }
            OvkCmd::SetDepthRange { near_val, far_val } => {
                self.has_depth_range = true;
                self.depth_near = near_val;
                self.depth_far = far_val;
            }
            OvkCmd::SetScissor { x, y, w, h } => {
                self.has_scissor = true;
                self.sc_x = x;
                self.sc_y = y;
                self.sc_w = w;
                self.sc_h = h;
            }
            OvkCmd::SetBlendColor { rgba } => self.blend_color = rgba,
            OvkCmd::SetStencilValueMask { face, mask } => {
                if (face & 1) != 0 {
                    self.stencil_val_mask[0] = mask;
                }
                if (face & 2) != 0 {
                    self.stencil_val_mask[1] = mask;
                }
            }
            OvkCmd::SetStencilMask { face, mask } => {
                if (face & 1) != 0 {
                    self.stencil_write_mask[0] = mask;
                }
                if (face & 2) != 0 {
                    self.stencil_write_mask[1] = mask;
                }
            }
            OvkCmd::SetStencilRef { face, stencil_ref } => {
                if (face & 1) != 0 {
                    self.stencil_ref[0] = stencil_ref;
                }
                if (face & 2) != 0 {
                    self.stencil_ref[1] = stencil_ref;
                }
            }
            OvkCmd::BindProgram { prog, stages } => {
                if stages == 0 || (stages & NVN_STAGE_BIT_VERTEX) != 0 {
                    self.prog_vs = prog;
                }
                if stages == 0 || (stages & NVN_STAGE_BIT_FRAGMENT) != 0 {
                    self.prog_fs = prog;
                }
                if stages == 0 || (stages & NVN_STAGE_BIT_GEOMETRY) != 0 {
                    self.prog_gs = prog;
                }
                if stages == 0 || (stages & NVN_STAGE_BIT_COMPUTE) != 0 {
                    self.prog_cs = prog;
                }
            }
            OvkCmd::BindBlend { val } => {
                let tid = ovk_unpack64(val, 0, 3) as usize;
                if tid < OVK_MAX_COLOR_TARGETS {
                    self.blend[tid] = val;
                }
            }
            OvkCmd::BindColor { val } => self.color_state = val,
            OvkCmd::BindChMask { val } => self.chmask = val,
            OvkCmd::BindPoly { val } => self.poly = val,
            OvkCmd::BindDepth { val } => self.depth_state = val,
            OvkCmd::BindVtxAttribs { count, packed } => {
                self.num_attribs = count.min(OVK_MAX_VTX_ATTRIBS as u32);
                self.attribs = packed;
            }
            OvkCmd::BindVtxStreams { count, packed } => {
                self.num_streams = count.min(OVK_MAX_VTX_STREAMS as u32);
                self.streams = packed;
            }
            OvkCmd::BindVtxBuf { idx, addr, size } => {
                if idx < OVK_MAX_VTX_STREAMS {
                    self.vb_addr[idx] = addr;
                    self.vb_size[idx] = size;
                }
            }
            OvkCmd::BindUbo { stage, slot, addr, size } => {
                if stage < OVK_STAGE_COUNT && slot < OVK_MAX_UBOS {
                    self.ubo_addr[stage][slot] = addr;
                    self.ubo_size[stage][slot] = size;
                }
            }
            OvkCmd::BindSsbo { stage, slot, addr, size } => {
                if stage < OVK_STAGE_COUNT && slot < OVK_MAX_SSBOS {
                    self.ssbo_addr[stage][slot] = addr;
                    self.ssbo_size[stage][slot] = size;
                }
            }
            OvkCmd::BindTex { stage, slot, handle } => {
                if stage < OVK_STAGE_COUNT && slot < OVK_MAX_TEX_BINDS {
                    self.tex_bound[stage][slot] = true;
                    self.tex_handle[stage][slot] = handle;
                }
            }
            OvkCmd::BindSepTex { stage, slot, handle } => {
                if stage < OVK_STAGE_COUNT && slot < OVK_MAX_SEP_TEX {
                    self.sep_tex_bound[stage][slot] = true;
                    self.sep_tex_handle[stage][slot] = handle;
                }
            }
            OvkCmd::BindSepSamp { stage, slot, handle } => {
                if stage < OVK_STAGE_COUNT && slot < OVK_MAX_SEP_SAMP {
                    self.sep_samp_bound[stage][slot] = true;
                    self.sep_samp_handle[stage][slot] = handle;
                }
            }
            OvkCmd::BindImg { stage, slot, handle } if stage < OVK_STAGE_COUNT && slot < OVK_MAX_IMG_BINDS => {
                self.img_bound[stage][slot] = true;
                self.img_handle[stage][slot] = handle;
            }
            OvkCmd::SetRenderEnable { enable } => self.render_enable = enable,
            OvkCmd::SetRasterizerDiscard { discard } => self.rasterizer_discard = discard,
            OvkCmd::SetDepthClamp { enable } => self.depth_clamp = enable,
            OvkCmd::SetPolygonOffsetClamp { factor, units, clamp } => {
                self.depth_bias_factor = factor;
                self.depth_bias_units = units;
                self.depth_bias_clamp = clamp;
            }
            OvkCmd::SetPrimitiveRestart { enable, .. } => self.prim_restart = enable,
            OvkCmd::SetDepthBounds { enable, min, max } => {
                self.depth_bounds_enable = enable;
                self.depth_bounds_min = min;
                self.depth_bounds_max = max;
            }
            OvkCmd::BindTransformFeedbackBuffer { index, addr, size } => {
                let idx = index as usize;
                if idx < 4 {
                    self.tf_addr[idx] = addr;
                    self.tf_size[idx] = size;
                }
            }
            OvkCmd::BeginTransformFeedback { control } => {
                self.tf_active = true;
                self.tf_control = control;
            }
            OvkCmd::EndTransformFeedback { .. } => {
                self.tf_active = false;
                self.tf_control = 0;
            }
            OvkCmd::SetTexPoolBase { base } => self.tex_pool_base = base,
            OvkCmd::SetSampPoolBase { base } => self.samp_pool_base = base,
            OvkCmd::FenceSync { .. } => {}
            _ => {}
        }
    }
}
