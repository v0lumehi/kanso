//! Runtime INI configuration, window dimension policy, present interval, and FNV-1a hash.

#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GraphicsPreset {
    #[default]
    Auto = 0,
    Quality = 1,
    Performance = 2,
    PixelArt = 3,
    Custom = 4,
    Off = 5,
}

#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CustomUpscaler {
    #[default]
    Auto = 0,
    Fsr1 = 1,
    PixelSharp = 2,
    Bilinear = 3,
    Tensor3D = 4,
    Tensor2D = 5,
}

#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum DisplayMode {
    #[default]
    Docked = 0,
    Auto = 1,
    Handheld = 2,
}

#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum OutputRes {
    #[default]
    Auto = 0,
    P1080 = 1,
    P720 = 2,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PackConfig {
    pub resolution_scale: f32,
    pub present_interval: i32,
    pub target_fps: u32,
    pub handheld_width: u32,
    pub handheld_height: u32,
    pub docked_width: u32,
    pub docked_height: u32,
    pub flip_y: bool,
    pub remap_ndc_z: bool,
}

impl Default for PackConfig {
    fn default() -> Self {
        Self {
            resolution_scale: 1.0,
            present_interval: -1,
            target_fps: 60,
            handheld_width: 1280,
            handheld_height: 720,
            docked_width: 3840,
            docked_height: 2160,
            flip_y: false,
            remap_ndc_z: false,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RuntimeConfig {
    pub pack: PackConfig,
    pub display_mode: DisplayMode,
    pub gfx_preset: GraphicsPreset,
    pub custom_upscaler: CustomUpscaler,
    pub custom_render_scale: f32,
    pub custom_fsr_sharp: f32,
    pub custom_output_res: OutputRes,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            pack: PackConfig::default(),
            display_mode: DisplayMode::Docked,
            gfx_preset: GraphicsPreset::Auto,
            custom_upscaler: CustomUpscaler::Auto,
            custom_render_scale: 0.0,
            custom_fsr_sharp: 0.25,
            custom_output_res: OutputRes::Auto,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CapsInfo {
    pub stock_fps: u32,
    pub max_fps: u32,
    pub tested_120: bool,
    pub observed_game_interval: i32,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsConfig {
    pub show_perf_hud: bool,
    pub show_debug_log: bool,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowDims {
    pub handheld_w: u32,
    pub handheld_h: u32,
    pub docked_w: u32,
    pub docked_h: u32,
}

/// Parses one line of `runtime.ini` matching `ovk_vk_parse_runtime_line` (`ovk_vk_upscale.c:337-380`).
pub fn parse_runtime_line(cfg: &mut RuntimeConfig, line: &str) {
    if line.is_empty() {
        return;
    }
    if let Some(v) = line.strip_prefix("fps_mode=") {
        if v == "stock" || v == "30" {
            cfg.pack.target_fps = 30;
            cfg.pack.present_interval = -1;
        } else if v == "120" || v == "uncapped" {
            cfg.pack.target_fps = 120;
            cfg.pack.present_interval = 0;
        } else {
            cfg.pack.target_fps = 60;
            cfg.pack.present_interval = 1;
        }
    } else if let Some(v) = line.strip_prefix("display_mode=") {
        cfg.display_mode = match v {
            "handheld" | "720" => DisplayMode::Handheld,
            "auto" | "switch" | "console" => DisplayMode::Auto,
            _ => DisplayMode::Docked,
        };
    } else if let Some(v) = line.strip_prefix("graphics_preset=") {
        cfg.gfx_preset = match v {
            "quality" | "4k" | "2x" => GraphicsPreset::Quality,
            "performance" | "1x" => GraphicsPreset::Performance,
            "pixel_art" | "pixel" | "sharp" => GraphicsPreset::PixelArt,
            "custom" => GraphicsPreset::Custom,
            "off" | "native" | "none" | "bilinear" => GraphicsPreset::Off,
            _ => GraphicsPreset::Auto,
        };
    } else if let Some(v) = line.strip_prefix("upscaler=") {
        cfg.custom_upscaler = match v {
            "fsr1" | "fsr" => CustomUpscaler::Fsr1,
            "pixel_sharp" | "sharp" => CustomUpscaler::PixelSharp,
            "bilinear" | "off" => CustomUpscaler::Bilinear,
            "tensor_3d" | "tensor3d" | "tensor" => CustomUpscaler::Tensor3D,
            "tensor_2d" | "tensor2d" => CustomUpscaler::Tensor2D,
            _ => CustomUpscaler::Auto,
        };
    } else if let Some(v) = line.strip_prefix("fsr_sharpness=") {
        cfg.custom_fsr_sharp = match v {
            "0.5" | "0.50" | "soft" => 0.5,
            "0.1" | "0.10" | "crisp" => 0.1,
            "0.0" | "0" | "max" => 0.0,
            _ => 0.25,
        };
    } else if let Some(v) = line.strip_prefix("render_scale=") {
        cfg.custom_render_scale = match v {
            "1.0" | "1" => 1.0,
            "1.33" => 1.33,
            "1.5" | "1.50" => 1.5,
            "2.0" | "2" => 2.0,
            _ => 0.0,
        };
    } else if let Some(v) = line.strip_prefix("output_res=") {
        cfg.custom_output_res = match v {
            "1080p" | "1080" => OutputRes::P1080,
            "720p" | "720" => OutputRes::P720,
            _ => OutputRes::Auto,
        };
    }
}

/// The operation mode the game is told (0: handheld, 1: docked). `console_mode` is what the console
/// reports:
/// - `DisplayMode::Docked` (default): always tell the game docked (`1`, native 1080p).
/// - `DisplayMode::Auto`: pass through `console_mode` (`0` handheld / `1` docked) so Switch-mode games upscale.
/// - `DisplayMode::Handheld`: always tell the game handheld (`0`, 720p + Touch).
pub fn operation_mode_for_game(cfg: &RuntimeConfig, console_mode: u32) -> u32 {
    match cfg.display_mode {
        DisplayMode::Docked => 1,
        DisplayMode::Auto => u32::from(console_mode != 0),
        DisplayMode::Handheld => 0,
    }
}

/// The settings of a title from the text of its `runtime.ini`.
pub fn parse_runtime_text(cfg: &mut RuntimeConfig, text: &str) {
    for line in text.lines() {
        parse_runtime_line(cfg, line.trim());
    }
}

/// Parses one line of `caps.ini` (`ovk_vk_init.c:351-353`).
pub fn parse_caps_line(caps: &mut CapsInfo, line: &str) {
    if let Some(v) = line.strip_prefix("stock_fps=") {
        if let Ok(n) = v.trim().parse::<u32>() {
            caps.stock_fps = n;
        }
    } else if let Some(v) = line.strip_prefix("max_fps=") {
        if let Ok(n) = v.trim().parse::<u32>() {
            caps.max_fps = n;
        }
    } else if let Some(v) = line.strip_prefix("tested_120=") {
        if let Ok(n) = v.trim().parse::<i32>() {
            caps.tested_120 = n != 0;
        }
    }
}

/// Parses one line of `settings.ini` (`ovk_vk_init.c:369-370`).
pub fn parse_settings_line(settings: &mut SettingsConfig, line: &str) {
    if let Some(v) = line.strip_prefix("show_fps=") {
        let t = v.trim();
        settings.show_perf_hud = t == "1" || t == "true";
    } else if let Some(v) = line.strip_prefix("show_log=") {
        let t = v.trim();
        settings.show_debug_log = t == "1" || t == "true";
    }
}

/// The size of the console's own screen.
pub const HANDHELD_SCREEN_W: u32 = 1920;
pub const HANDHELD_SCREEN_H: u32 = 1080;

/// Computes Switch 2 handheld & docked window dimensions (`ovk_vk_init.c:441-451`).
pub fn compute_window_dims(cfg: &RuntimeConfig) -> WindowDims {
    if cfg.gfx_preset == GraphicsPreset::Custom {
        if cfg.custom_output_res == OutputRes::P1080 {
            return WindowDims { handheld_w: 1920, handheld_h: 1080, docked_w: 1920, docked_h: 1080 };
        }
        if cfg.custom_output_res == OutputRes::P720 {
            return WindowDims { handheld_w: 1280, handheld_h: 720, docked_w: 1280, docked_h: 720 };
        }
    }
    // 0x0 docked asks libounce `nwindowSetModeDimensions` for the console's TV output setting
    // (3840x2160 at 4K, 2560x1440 at 1440p, 1920x1080 at 1080p) and tracks live dock/undock changes.
    WindowDims { handheld_w: HANDHELD_SCREEN_W, handheld_h: HANDHELD_SCREEN_H, docked_w: 0, docked_h: 0 }
}

/// Updates observed game interval / stock FPS and resolves effective present interval
/// (`ovk_nvn_device.c:116-125`).
pub fn effective_present_interval(caps: &mut CapsInfo, pack: &PackConfig, game_interval: i32) -> u32 {
    if game_interval >= 0 {
        caps.observed_game_interval = game_interval;
        if game_interval >= 2 && caps.stock_fps == 0 {
            caps.stock_fps = 30;
        } else if game_interval == 1 && caps.stock_fps == 0 {
            caps.stock_fps = 60;
        }
    }
    if pack.present_interval >= 0 {
        return pack.present_interval as u32;
    }
    if pack.target_fps >= 60 && game_interval > 1 {
        return 1;
    }
    if game_interval >= 0 {
        game_interval as u32
    } else {
        1
    }
}

/// 64-bit FNV-1a hash (`ovk_vk_init.c:60-67`).
pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h = 14_695_981_039_346_656_037u64;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h
}

/// Where a file of a title can be on the SD card, in the order to try: in the title's `switch2` folder (where
/// the menu and the pack builder write), then in the title's folder (the place of older installs).
///
/// The menu and the loader must agree on this. A loader that read `runtime.ini` only from the title's folder
/// never saw the settings the menu wrote (seen on the device: the upscaler was set to off in the menu and the
/// game ran with the default one).
pub fn title_file_paths(tid_hex: &str, name: &str) -> [alloc::string::String; 2] {
    [alloc::format!("sdmc:/kanso/{tid_hex}/switch2/{name}"), alloc::format!("sdmc:/kanso/{tid_hex}/{name}")]
}
