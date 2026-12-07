//! Upscaler mode selection, FSR1 RCAS attenuation, and render-target scaling extent math.

use crate::config::{CustomUpscaler, GraphicsPreset, RuntimeConfig};

#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum UpscaleMode {
    #[default]
    Off = 0,
    Fsr1 = 1,
    PixelSharp = 2,
    Tensor3D = 3,
    Tensor2D = 4,
}

/// Selects the active swapchain upscaler pipeline mode (`ovk_vk_upscale.c:382-394`).
pub fn pass_select_upscaler(
    cfg: &RuntimeConfig,
    tensor_ready: bool,
    fp16_enabled: bool,
) -> UpscaleMode {
    if cfg.custom_upscaler != CustomUpscaler::Auto {
        return match cfg.custom_upscaler {
            CustomUpscaler::Bilinear => UpscaleMode::Off,
            CustomUpscaler::PixelSharp => UpscaleMode::PixelSharp,
            CustomUpscaler::Tensor3D => {
                if tensor_ready {
                    UpscaleMode::Tensor3D
                } else if fp16_enabled {
                    UpscaleMode::Fsr1
                } else {
                    UpscaleMode::PixelSharp
                }
            }
            CustomUpscaler::Tensor2D => {
                if tensor_ready {
                    UpscaleMode::Tensor2D
                } else if fp16_enabled {
                    UpscaleMode::Fsr1
                } else {
                    UpscaleMode::PixelSharp
                }
            }
            CustomUpscaler::Fsr1 | CustomUpscaler::Auto => {
                if fp16_enabled {
                    UpscaleMode::Fsr1
                } else {
                    UpscaleMode::PixelSharp
                }
            }
        };
    }

    match cfg.gfx_preset {
        GraphicsPreset::Off => UpscaleMode::Off,
        GraphicsPreset::PixelArt => UpscaleMode::PixelSharp,
        GraphicsPreset::Performance => {
            if fp16_enabled {
                UpscaleMode::Fsr1
            } else {
                UpscaleMode::Off
            }
        }
        _ => {
            if tensor_ready {
                UpscaleMode::Tensor3D
            } else if fp16_enabled {
                UpscaleMode::Fsr1
            } else {
                UpscaleMode::PixelSharp
            }
        }
    }
}

/// Selects the per-frame upscaler mode (`ovk_vk_upscale.c:396-410`).
#[allow(clippy::too_many_arguments)]
pub fn upscale_select_mode(
    cfg: &RuntimeConfig,
    up_ready: bool,
    fsr_ready: bool,
    tensor_ready: bool,
    crop_w: i32,
    crop_h: i32,
    swap_w: u32,
    swap_h: u32,
) -> UpscaleMode {
    if !up_ready || crop_w <= 0 || crop_h <= 0 || swap_w == 0 || swap_h == 0 {
        return UpscaleMode::Off;
    }
    if crop_w >= swap_w as i32 && crop_h >= swap_h as i32 {
        return UpscaleMode::Off;
    }

    if cfg.custom_upscaler != CustomUpscaler::Auto {
        return match cfg.custom_upscaler {
            CustomUpscaler::Bilinear => UpscaleMode::Off,
            CustomUpscaler::PixelSharp => UpscaleMode::PixelSharp,
            CustomUpscaler::Tensor3D => {
                if tensor_ready {
                    UpscaleMode::Tensor3D
                } else if fsr_ready {
                    UpscaleMode::Fsr1
                } else {
                    UpscaleMode::Off
                }
            }
            CustomUpscaler::Tensor2D => {
                if tensor_ready {
                    UpscaleMode::Tensor2D
                } else if fsr_ready {
                    UpscaleMode::Fsr1
                } else {
                    UpscaleMode::Off
                }
            }
            CustomUpscaler::Fsr1 | CustomUpscaler::Auto => {
                if fsr_ready {
                    UpscaleMode::Fsr1
                } else {
                    UpscaleMode::Off
                }
            }
        };
    }

    match cfg.gfx_preset {
        GraphicsPreset::Quality | GraphicsPreset::Off => UpscaleMode::Off,
        GraphicsPreset::PixelArt => UpscaleMode::PixelSharp,
        GraphicsPreset::Performance => {
            if fsr_ready {
                UpscaleMode::Fsr1
            } else {
                UpscaleMode::Off
            }
        }
        _ => {
            if tensor_ready {
                UpscaleMode::Tensor3D
            } else if fsr_ready {
                UpscaleMode::Fsr1
            } else {
                UpscaleMode::Off
            }
        }
    }
}

/// Computes FSR1 RCAS sharpness attenuation constant (`ovk_vk_upscale.c:449-450`).
pub fn rcas_attenuation(cfg: &RuntimeConfig) -> f32 {
    let sh_in = if cfg.gfx_preset == GraphicsPreset::Custom {
        cfg.custom_fsr_sharp
    } else {
        0.25
    };
    if sh_in >= 0.4 {
        core::f32::consts::FRAC_1_SQRT_2
    } else if sh_in >= 0.2 {
        0.840_896_4
    } else if sh_in >= 0.05 {
        0.933_033
    } else {
        1.0
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TexExtentInput {
    pub width: i32,
    pub height: i32,
    pub target: i32,
    pub levels: i32,
    pub layers: i32,
    pub flags: i32,
    pub pool_flags: u32,
    pub is_window_tex: bool,
    pub is_depth: bool,
    pub is_stencil: bool,
    pub is_linear: bool,
    pub is_compressed: bool,
    pub pin_native: bool,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TexExtentOutput {
    pub width: u32,
    pub height: u32,
    pub scaled: bool,
}

/// Computes the Vulkan backing extent for an NVN texture (`ovk_vk_core.c:195-226`).
pub fn calc_tex_extent(
    t: &TexExtentInput,
    cfg: &RuntimeConfig,
    swap_h: u32,
    tensor_ready: bool,
    coop_mat_enabled: bool,
) -> TexExtentOutput {
    let w = if t.width > 0 { t.width as u32 } else { 1 };
    let h = if t.height > 0 { t.height as u32 } else { 1 };
    let unscaled = TexExtentOutput {
        width: w,
        height: h,
        scaled: false,
    };

    if t.pin_native
        || t.is_linear
        || t.is_compressed
        || t.target != 1
        || t.levels > 1
        || t.layers > 1
        || w < 640
        || h < 360
    {
        return unscaled;
    }

    let is_rt = t.is_window_tex
        || t.is_depth
        || t.is_stencil
        || (t.pool_flags & 0x01) != 0
        || (t.flags & 0x04) != 0;
    if !is_rt
        || matches!(
            cfg.gfx_preset,
            GraphicsPreset::Performance | GraphicsPreset::PixelArt | GraphicsPreset::Off
        )
    {
        return unscaled;
    }

    let uhd = swap_h >= 2000;
    let s = if cfg.gfx_preset == GraphicsPreset::Custom && cfg.custom_render_scale > 0.0 {
        cfg.custom_render_scale
    } else if cfg.gfx_preset == GraphicsPreset::Custom
        && matches!(
            cfg.custom_upscaler,
            CustomUpscaler::Tensor3D | CustomUpscaler::Tensor2D
        )
    {
        if uhd && h <= 760 { 1.5 } else { 1.0 }
    } else if cfg.gfx_preset == GraphicsPreset::Quality {
        if uhd {
            if h <= 760 {
                3.0
            } else if h <= 1100 {
                2.0
            } else {
                1.0
            }
        } else if h <= 760 {
            1.5
        } else {
            1.0
        }
    } else if cfg.gfx_preset == GraphicsPreset::Auto && (tensor_ready || coop_mat_enabled) {
        if uhd && h <= 760 { 1.5 } else { 1.0 }
    } else if uhd {
        if h <= 760 {
            2.0
        } else if h <= 1100 {
            4.0 / 3.0
        } else {
            1.0
        }
    } else if h <= 760 {
        1.5
    } else {
        1.0
    };

    if s <= 1.01 {
        return unscaled;
    }

    let mut sw = (w as f32 * s + 0.5) as u32;
    let mut sh = (h as f32 * s + 0.5) as u32;
    if sw > 3840 {
        sh = ((u64::from(sh) * 3840) / u64::from(sw)) as u32;
        sw = 3840;
    }
    if sh > 2160 {
        sw = ((u64::from(sw) * 2160) / u64::from(sh)) as u32;
        sh = 2160;
    }
    if sw > w || sh > h {
        TexExtentOutput {
            width: sw,
            height: sh,
            scaled: true,
        }
    } else {
        unscaled
    }
}
