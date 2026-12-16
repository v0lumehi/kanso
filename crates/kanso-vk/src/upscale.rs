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
pub fn pass_select_upscaler(cfg: &RuntimeConfig, tensor_ready: bool, fp16_enabled: bool) -> UpscaleMode {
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
    upscale_select_mode_with_fallback_level(cfg, up_ready, fsr_ready, tensor_ready, crop_w, crop_h, swap_w, swap_h, 0)
}

/// Selects the per-frame upscaler mode, allowing `Auto` + `Auto` to step down from `Tensor3D` to `Fsr1`.
#[allow(clippy::too_many_arguments)]
pub fn upscale_select_mode_with_fallback(
    cfg: &RuntimeConfig,
    up_ready: bool,
    fsr_ready: bool,
    tensor_ready: bool,
    crop_w: i32,
    crop_h: i32,
    swap_w: u32,
    swap_h: u32,
    tensor_fallback_fsr: bool,
) -> UpscaleMode {
    upscale_select_mode_with_fallback_level(
        cfg,
        up_ready,
        fsr_ready,
        tensor_ready,
        crop_w,
        crop_h,
        swap_w,
        swap_h,
        u8::from(tensor_fallback_fsr),
    )
}

/// Selects the per-frame upscaler mode, allowing `Auto` + `Auto` to step down `Tensor3D -> Fsr1 -> Off`.
#[allow(clippy::too_many_arguments)]
pub fn upscale_select_mode_with_fallback_level(
    cfg: &RuntimeConfig,
    up_ready: bool,
    fsr_ready: bool,
    tensor_ready: bool,
    crop_w: i32,
    crop_h: i32,
    swap_w: u32,
    swap_h: u32,
    fallback_level: u8,
) -> UpscaleMode {
    if !up_ready || crop_w <= 0 || crop_h <= 0 || swap_w == 0 || swap_h == 0 {
        return UpscaleMode::Off;
    }
    if crop_w >= swap_w as i32 && crop_h >= swap_h as i32 {
        return UpscaleMode::Off;
    }
    if cfg.gfx_preset == GraphicsPreset::Quality {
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
            if fallback_level == 0 && tensor_ready {
                UpscaleMode::Tensor3D
            } else if fallback_level <= 1 && fsr_ready {
                UpscaleMode::Fsr1
            } else {
                UpscaleMode::Off
            }
        }
    }
}

/// Computes FSR1 RCAS sharpness attenuation constant (`ovk_vk_upscale.c:449-450`).
pub fn rcas_attenuation(cfg: &RuntimeConfig) -> f32 {
    let sh_in = if cfg.gfx_preset == GraphicsPreset::Custom { cfg.custom_fsr_sharp } else { 0.25 };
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
    let unscaled = TexExtentOutput { width: w, height: h, scaled: false };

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

    let is_rt = t.is_window_tex || t.is_depth || t.is_stencil || (t.pool_flags & 0x01) != 0 || (t.flags & 0x04) != 0;
    if !is_rt || matches!(cfg.gfx_preset, GraphicsPreset::Performance | GraphicsPreset::PixelArt | GraphicsPreset::Off)
    {
        return unscaled;
    }

    let uhd = swap_h >= 2000;
    let s = if cfg.gfx_preset == GraphicsPreset::Custom && cfg.custom_render_scale > 0.0 {
        cfg.custom_render_scale
    } else if cfg.gfx_preset == GraphicsPreset::Custom
        && matches!(cfg.custom_upscaler, CustomUpscaler::Tensor3D | CustomUpscaler::Tensor2D)
    {
        if uhd && h <= 760 {
            1.5
        } else {
            1.0
        }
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
        if uhd && h <= 760 {
            1.5
        } else {
            1.0
        }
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
        TexExtentOutput { width: sw, height: sh, scaled: true }
    } else {
        unscaled
    }
}

/// Tracks sustained `Auto` frame times and steps down `Tensor3D -> FSR1 -> Off` when GPU+CPU time misses target FPS.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoUpscalerBudget {
    window_frames: u32,
    window_dt_us: u64,
    slow_windows: u8,
    fallback_level: u8,
}

impl AutoUpscalerBudget {
    pub const BOOT_GRACE_FRAMES: u64 = 60;
    pub const WINDOW_FRAMES: u32 = 30;
    pub const SLOW_WINDOWS_REQUIRED: u8 = 2;
    pub const SPIKE_CAP_US: u64 = 100_000;

    pub const fn new() -> Self {
        Self { window_frames: 0, window_dt_us: 0, slow_windows: 0, fallback_level: 0 }
    }

    pub fn is_fallback_fsr(&self) -> bool {
        self.fallback_level >= 1
    }

    pub fn fallback_level(&self) -> u8 {
        self.fallback_level
    }

    pub fn observe(
        &mut self,
        cfg: &RuntimeConfig,
        frame_num: u64,
        mode: UpscaleMode,
        dt_us: u64,
        compile_us: u64,
        captured: bool,
    ) -> Option<(UpscaleMode, u64, u64)> {
        let can_step = (self.fallback_level == 0 && mode == UpscaleMode::Tensor3D)
            || (self.fallback_level <= 1 && mode == UpscaleMode::Fsr1);
        if !can_step
            || frame_num < Self::BOOT_GRACE_FRAMES
            || cfg.custom_upscaler != CustomUpscaler::Auto
            || cfg.gfx_preset != GraphicsPreset::Auto
            || compile_us > 0
            || captured
            || dt_us == 0
            || dt_us > Self::SPIKE_CAP_US
        {
            return None;
        }
        let threshold_us = if cfg.pack.present_interval >= 2 || (cfg.pack.target_fps > 0 && cfg.pack.target_fps <= 35) {
            35_000
        } else {
            17_350
        };
        self.window_dt_us = self.window_dt_us.saturating_add(dt_us);
        self.window_frames += 1;
        if self.window_frames < Self::WINDOW_FRAMES {
            return None;
        }
        let avg_dt_us = self.window_dt_us / u64::from(self.window_frames);
        self.window_frames = 0;
        self.window_dt_us = 0;
        if avg_dt_us > threshold_us {
            self.slow_windows = self.slow_windows.saturating_add(1);
            if self.slow_windows >= Self::SLOW_WINDOWS_REQUIRED {
                self.slow_windows = 0;
                if mode == UpscaleMode::Tensor3D {
                    self.fallback_level = 1;
                    return Some((UpscaleMode::Fsr1, avg_dt_us, threshold_us));
                }
                self.fallback_level = 2;
                return Some((UpscaleMode::Off, avg_dt_us, threshold_us));
            }
        } else {
            self.slow_windows = 0;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_upscaler_budget_steps_down_after_two_slow_windows_at_60fps() {
        let mut cfg = RuntimeConfig::default();
        cfg.custom_upscaler = CustomUpscaler::Auto;
        cfg.gfx_preset = GraphicsPreset::Auto;
        cfg.pack.target_fps = 60;
        cfg.pack.present_interval = 1;

        let mut budget = AutoUpscalerBudget::new();
        for f in 60..89 {
            assert_eq!(budget.observe(&cfg, f, UpscaleMode::Tensor3D, 18_100, 0, false), None);
        }
        // End of window 1 (frame 89 = 30th sample): slow_windows = 1, not tripped yet.
        assert_eq!(budget.observe(&cfg, 89, UpscaleMode::Tensor3D, 18_100, 0, false), None);
        assert_eq!(budget.fallback_level(), 0);
        assert!(!budget.is_fallback_fsr());

        for f in 90..119 {
            assert_eq!(budget.observe(&cfg, f, UpscaleMode::Tensor3D, 18_100, 0, false), None);
        }
        // End of window 2 (frame 119 = 60th sample): trips Tensor3D -> Fsr1.
        assert_eq!(
            budget.observe(&cfg, 119, UpscaleMode::Tensor3D, 18_100, 0, false),
            Some((UpscaleMode::Fsr1, 18_100, 17_350))
        );
        assert_eq!(budget.fallback_level(), 1);
        assert!(budget.is_fallback_fsr());
        assert_eq!(
            upscale_select_mode_with_fallback_level(&cfg, true, true, true, 1280, 720, 1920, 1080, 1),
            UpscaleMode::Fsr1
        );

        // Two more slow windows in Fsr1 step down Fsr1 -> Off (bilinear blit).
        for f in 120..179 {
            assert_eq!(budget.observe(&cfg, f, UpscaleMode::Fsr1, 17_800, 0, false), None);
        }
        assert_eq!(
            budget.observe(&cfg, 179, UpscaleMode::Fsr1, 17_800, 0, false),
            Some((UpscaleMode::Off, 17_800, 17_350))
        );
        assert_eq!(budget.fallback_level(), 2);
        assert_eq!(
            upscale_select_mode_with_fallback_level(&cfg, true, true, true, 1280, 720, 1920, 1080, 2),
            UpscaleMode::Off
        );

        let mut pinned = cfg;
        pinned.custom_upscaler = CustomUpscaler::Tensor3D;
        assert_eq!(
            upscale_select_mode_with_fallback_level(&pinned, true, true, true, 1280, 720, 1920, 1080, 2),
            UpscaleMode::Tensor3D
        );
    }

    #[test]
    fn auto_upscaler_budget_ignores_compiles_captures_spikes_and_30fps_targets() {
        let mut cfg = RuntimeConfig::default();
        cfg.custom_upscaler = CustomUpscaler::Auto;
        cfg.gfx_preset = GraphicsPreset::Auto;
        cfg.pack.present_interval = 2;

        let mut budget_30 = AutoUpscalerBudget::new();
        for f in 60..140 {
            assert_eq!(budget_30.observe(&cfg, f, UpscaleMode::Tensor3D, 18_100, 0, false), None);
        }
        assert!(!budget_30.is_fallback_fsr());

        cfg.pack.present_interval = 1;
        cfg.pack.target_fps = 60;
        let mut budget_60 = AutoUpscalerBudget::new();
        for f in 60..200 {
            // Compile, capture, and >100ms stall frames must all be ignored cleanly.
            assert_eq!(budget_60.observe(&cfg, f, UpscaleMode::Tensor3D, 25_000, 500, false), None);
            assert_eq!(budget_60.observe(&cfg, f, UpscaleMode::Tensor3D, 160_000, 0, true), None);
            assert_eq!(budget_60.observe(&cfg, f, UpscaleMode::Tensor3D, 120_000, 0, false), None);
        }
        assert!(!budget_60.is_fallback_fsr());
    }
}
