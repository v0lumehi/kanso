//! The unpacked NVN pipeline state objects.

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BlendState {
    pub target: u32,
    pub src_rgb: u32,
    pub dst_rgb: u32,
    pub src_alpha: u32,
    pub dst_alpha: u32,
    pub eq_rgb: u32,
    pub eq_alpha: u32,
    pub advanced_mode: u32,
    pub premultiplied_src: bool,
    pub normalized_dst: bool,
    pub overlap: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ColorState {
    pub blend_enable: u8,
    pub logic_op: u32,
    pub alpha_func: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ChannelMaskState {
    pub mask: u32,
}
impl ChannelMaskState {
    pub const fn channels(&self, idx: u32) -> u8 {
        if idx < 8 {
            ((self.mask >> (idx * 4)) & 0xF) as u8
        } else {
            0
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StencilFace {
    pub func: u32,
    pub fail: u32,
    pub zfail: u32,
    pub zpass: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DepthStencilState {
    pub depth_test: bool,
    pub depth_write: bool,
    pub depth_func: u32,
    pub stencil_test: bool,
    pub front: StencilFace,
    pub back: StencilFace,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MultisampleState {
    pub enable: bool,
    pub samples: u8,
    pub alpha_to_coverage: bool,
    pub alpha_to_coverage_dither: bool,
    pub raster_samples: u8,
    pub coverage_modulation: u8,
    pub coverage_to_color: bool,
    pub coverage_to_color_output: u8,
    pub sample_locations: bool,
    pub sample_locations_grid: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PolygonState {
    pub cull_face: u32,
    pub front_face: u32,
    pub mode: u32,
    pub offset_enables: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VertexAttribState {
    pub format: u32,
    pub offset: u32,
    pub stream: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VertexStreamState {
    pub stride: u32,
    pub divisor: u32,
}
