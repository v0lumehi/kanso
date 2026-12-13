//! Per-game runtime settings that the loader reads from `/kanso/<tid>/switch2/`: frame rate, graphics preset,
//! upscaler, display profile and language (`runtime.ini`), and the frame rates a game is known to support
//! (`caps.ini`).

use alloc::format;
use alloc::string::String;

use crate::platform::PlatformFs;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameFpsMode {
    Stock,
    #[default]
    Fps60,
    Fps120,
}

impl GameFpsMode {
    pub fn label(self) -> &'static str {
        match self {
            GameFpsMode::Stock => "30 FPS (Stock)",
            GameFpsMode::Fps60 => "60 FPS",
            GameFpsMode::Fps120 => "120 FPS (VRR)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            GameFpsMode::Fps60 => GameFpsMode::Fps120,
            GameFpsMode::Fps120 => GameFpsMode::Stock,
            GameFpsMode::Stock => GameFpsMode::Fps60,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            GameFpsMode::Fps60 => GameFpsMode::Stock,
            GameFpsMode::Stock => GameFpsMode::Fps120,
            GameFpsMode::Fps120 => GameFpsMode::Fps60,
        }
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            GameFpsMode::Stock => "stock",
            GameFpsMode::Fps60 => "60",
            GameFpsMode::Fps120 => "120",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stock" | "30" => GameFpsMode::Stock,
            "120" | "uncapped" => GameFpsMode::Fps120,
            _ => GameFpsMode::Fps60,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct GameFpsCaps {
    pub stock_fps: u32,
    pub max_fps: u32,
    pub tested_120: bool,
    pub hw_120: Option<bool>,
}

impl GameFpsCaps {
    pub fn allows(self, mode: GameFpsMode) -> bool {
        match mode {
            GameFpsMode::Stock => self.stock_fps == 0 || self.stock_fps <= 30,
            GameFpsMode::Fps60 => true,
            GameFpsMode::Fps120 => self.hw_120 != Some(false) && (self.max_fps == 0 || self.max_fps >= 120),
        }
    }

    pub fn clamp_mode(self, mode: GameFpsMode) -> GameFpsMode {
        if self.allows(mode) {
            mode
        } else {
            GameFpsMode::Fps60
        }
    }

    pub fn next_mode(self, cur: GameFpsMode) -> GameFpsMode {
        let mut cand = cur;
        for _ in 0..3 {
            cand = cand.next();
            if self.allows(cand) {
                return cand;
            }
        }
        self.clamp_mode(cur)
    }

    pub fn label_for(self, mode: GameFpsMode) -> &'static str {
        match mode {
            GameFpsMode::Stock => "30 FPS (Stock)",
            GameFpsMode::Fps60 => {
                if self.stock_fps >= 60 {
                    "60 FPS (Stock)"
                } else {
                    "60 FPS"
                }
            }
            GameFpsMode::Fps120 => {
                if self.max_fps >= 120 {
                    "120 FPS (VRR)"
                } else {
                    "120 FPS (Test)"
                }
            }
        }
    }

    pub fn subtitle(self) -> &'static str {
        if !self.allows(GameFpsMode::Stock) && !self.allows(GameFpsMode::Fps120) {
            if self.hw_120 == Some(false) {
                "Verified: 60 FPS native; active display/NVK is 60 Hz only"
            } else {
                "Verified: game runs natively capped at 60 FPS"
            }
        } else if !self.allows(GameFpsMode::Stock) {
            if self.max_fps >= 120 {
                "Verified: 60 FPS (Stock) · 120 FPS (VRR)"
            } else {
                "60 FPS (Stock) · 120 FPS (Test) — probes unlock automatically"
            }
        } else if self.hw_120 == Some(false) {
            "30 FPS (Stock) · 60 FPS — display/NVK is 60 Hz only"
        } else if self.max_fps >= 120 {
            "Verified: 30 FPS (Stock) · 60 FPS · 120 FPS (VRR)"
        } else if self.tested_120 {
            "Verified: 30 FPS (Stock) · 60 FPS (game capped at 60)"
        } else {
            "60 FPS · 120 FPS (Test) · 30 FPS (Stock) — no rebuild needed"
        }
    }
}

fn caps_ini_path(tid_hex: &str) -> Option<String> {
    let tid = tid_hex.trim().trim_start_matches("0x").trim_start_matches("0X").to_ascii_lowercase();
    if tid.is_empty() {
        None
    } else {
        Some(format!("/kanso/{tid}/switch2/caps.ini"))
    }
}

pub fn load_game_fps_caps(fs: &dyn PlatformFs, tid_hex: &str) -> GameFpsCaps {
    let mut caps = GameFpsCaps::default();
    let Some(path) = caps_ini_path(tid_hex) else {
        return caps;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return caps;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return caps;
    };
    for line in text.lines() {
        if let Some((key, val)) = line.trim().split_once('=') {
            let v = val.trim();
            match key.trim() {
                "stock_fps" => caps.stock_fps = v.parse().unwrap_or(0),
                "max_fps" => caps.max_fps = v.parse().unwrap_or(0),
                "tested_120" => caps.tested_120 = v == "1" || v == "true",
                "hw_120" => {
                    caps.hw_120 = match v {
                        "1" | "true" => Some(true),
                        "0" | "false" => Some(false),
                        _ => None,
                    };
                }
                _ => {}
            }
        }
    }
    caps
}

fn runtime_ini_path(tid_hex: &str) -> Option<String> {
    let tid = tid_hex.trim().trim_start_matches("0x").trim_start_matches("0X").to_ascii_lowercase();
    if tid.is_empty() {
        None
    } else {
        Some(format!("/kanso/{tid}/switch2/runtime.ini"))
    }
}

pub fn load_game_fps_mode(fs: &dyn PlatformFs, tid_hex: &str) -> GameFpsMode {
    let Some(path) = runtime_ini_path(tid_hex) else {
        return GameFpsMode::Fps60;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return GameFpsMode::Fps60;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return GameFpsMode::Fps60;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((key, val)) = trimmed.split_once('=') {
            if key.trim() == "fps_mode" {
                return GameFpsMode::from_ini_value(val);
            }
        }
    }
    GameFpsMode::Fps60
}

pub fn save_game_fps_mode(fs: &dyn PlatformFs, tid_hex: &str, mode: GameFpsMode) -> bool {
    let display = load_game_display_mode(fs, tid_hex);
    let preset = load_game_graphics_preset(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, mode, display, preset, upscaler)
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameUpscaler {
    #[default]
    Auto,
    Tensor3D,
    Tensor2D,
    Fsr1,
    PixelSharp,
    Off,
}

impl GameUpscaler {
    pub fn label(self) -> &'static str {
        match self {
            GameUpscaler::Auto => "Auto",
            GameUpscaler::Tensor3D => "Tensor AI (3D)",
            GameUpscaler::Tensor2D => "Tensor AI (2D)",
            GameUpscaler::Fsr1 => "AMD FSR 1 (Fast)",
            GameUpscaler::PixelSharp => "Pixel-Sharp",
            GameUpscaler::Off => "Off (Bilinear)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            GameUpscaler::Auto => GameUpscaler::Tensor3D,
            GameUpscaler::Tensor3D => GameUpscaler::Tensor2D,
            GameUpscaler::Tensor2D => GameUpscaler::Fsr1,
            GameUpscaler::Fsr1 => GameUpscaler::PixelSharp,
            GameUpscaler::PixelSharp => GameUpscaler::Off,
            GameUpscaler::Off => GameUpscaler::Auto,
        }
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            GameUpscaler::Auto => "auto",
            GameUpscaler::Tensor3D => "tensor_3d",
            GameUpscaler::Tensor2D => "tensor_2d",
            GameUpscaler::Fsr1 => "fsr1",
            GameUpscaler::PixelSharp => "pixel_sharp",
            GameUpscaler::Off => "off",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tensor_3d" | "tensor3d" | "tensor" => GameUpscaler::Tensor3D,
            "tensor_2d" | "tensor2d" => GameUpscaler::Tensor2D,
            "fsr1" | "fsr" => GameUpscaler::Fsr1,
            "pixel_sharp" | "sharp" => GameUpscaler::PixelSharp,
            "off" | "bilinear" | "none" => GameUpscaler::Off,
            _ => GameUpscaler::Auto,
        }
    }
}

pub fn load_game_upscaler(fs: &dyn PlatformFs, tid_hex: &str) -> GameUpscaler {
    let Some(path) = runtime_ini_path(tid_hex) else {
        return GameUpscaler::Auto;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return GameUpscaler::Auto;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return GameUpscaler::Auto;
    };
    for line in text.lines() {
        if let Some((key, val)) = line.trim().split_once('=') {
            if key.trim() == "upscaler" {
                return GameUpscaler::from_ini_value(val);
            }
        }
    }
    GameUpscaler::Auto
}

pub fn save_game_upscaler(fs: &dyn PlatformFs, tid_hex: &str, upscaler: GameUpscaler) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let display = load_game_display_mode(fs, tid_hex);
    let preset = load_game_graphics_preset(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, fps, display, preset, upscaler)
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameGraphicsPreset {
    #[default]
    Auto,
    Quality,
    Performance,
    PixelArt,
    Off,
}

impl GameGraphicsPreset {
    pub fn label(self) -> &'static str {
        match self {
            GameGraphicsPreset::Auto => "Auto (Tensor AI)",
            GameGraphicsPreset::Quality => "Quality (Native 4K)",
            GameGraphicsPreset::Performance => "Performance (Fast)",
            GameGraphicsPreset::PixelArt => "Pixel-Art (Crisp)",
            GameGraphicsPreset::Off => "Off (Native)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            GameGraphicsPreset::Auto => GameGraphicsPreset::Quality,
            GameGraphicsPreset::Quality => GameGraphicsPreset::Performance,
            GameGraphicsPreset::Performance => GameGraphicsPreset::PixelArt,
            GameGraphicsPreset::PixelArt => GameGraphicsPreset::Off,
            GameGraphicsPreset::Off => GameGraphicsPreset::Auto,
        }
    }

    /// `Quality (Native 4K)` renders at 2× internal resolution (>= 1080p), so
    /// OunceVK bypasses post-process upscaling regardless of `upscaler=`.
    pub const fn bypasses_upscaler(self) -> bool {
        matches!(self, GameGraphicsPreset::Quality)
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            GameGraphicsPreset::Auto => "auto",
            GameGraphicsPreset::Quality => "quality",
            GameGraphicsPreset::Performance => "performance",
            GameGraphicsPreset::PixelArt => "pixel_art",
            GameGraphicsPreset::Off => "off",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "quality" | "4k" | "2x" => GameGraphicsPreset::Quality,
            "performance" | "1x" => GameGraphicsPreset::Performance,
            "pixel_art" | "pixel" | "sharp" => GameGraphicsPreset::PixelArt,
            "off" | "native" | "none" | "bilinear" => GameGraphicsPreset::Off,
            _ => GameGraphicsPreset::Auto,
        }
    }
}

pub fn load_game_graphics_preset(fs: &dyn PlatformFs, tid_hex: &str) -> GameGraphicsPreset {
    let Some(path) = runtime_ini_path(tid_hex) else {
        return GameGraphicsPreset::Auto;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return GameGraphicsPreset::Auto;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return GameGraphicsPreset::Auto;
    };
    for line in text.lines() {
        if let Some((key, val)) = line.trim().split_once('=') {
            if key.trim() == "graphics_preset" {
                return GameGraphicsPreset::from_ini_value(val);
            }
        }
    }
    GameGraphicsPreset::Auto
}

pub fn save_game_graphics_preset(fs: &dyn PlatformFs, tid_hex: &str, preset: GameGraphicsPreset) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let display = load_game_display_mode(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, fps, display, preset, upscaler)
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameDisplayMode {
    #[default]
    Docked,
    Handheld,
}

impl GameDisplayMode {
    pub fn label(self) -> &'static str {
        match self {
            GameDisplayMode::Docked => "Docked (1080p)",
            GameDisplayMode::Handheld => "Handheld (720p · Touch)",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            GameDisplayMode::Docked => GameDisplayMode::Handheld,
            GameDisplayMode::Handheld => GameDisplayMode::Docked,
        }
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            GameDisplayMode::Docked => "docked",
            GameDisplayMode::Handheld => "handheld",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "handheld" | "720" => GameDisplayMode::Handheld,
            _ => GameDisplayMode::Docked,
        }
    }
}

pub fn load_game_display_mode(fs: &dyn PlatformFs, tid_hex: &str) -> GameDisplayMode {
    let Some(path) = runtime_ini_path(tid_hex) else {
        return GameDisplayMode::Docked;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return GameDisplayMode::Docked;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return GameDisplayMode::Docked;
    };
    for line in text.lines() {
        if let Some((key, val)) = line.trim().split_once('=') {
            if key.trim() == "display_mode" {
                return GameDisplayMode::from_ini_value(val);
            }
        }
    }
    GameDisplayMode::Docked
}

pub fn save_game_runtime_config(
    fs: &dyn PlatformFs,
    tid_hex: &str,
    fps: GameFpsMode,
    display: GameDisplayMode,
    preset: GameGraphicsPreset,
    upscaler: GameUpscaler,
) -> bool {
    let launch_mode = load_switch2_launch_mode(fs, tid_hex);
    let language = load_game_language(fs, tid_hex);
    save_runtime_ini(fs, tid_hex, fps, display, preset, upscaler, launch_mode, language)
}

#[allow(clippy::too_many_arguments)]
fn save_runtime_ini(
    fs: &dyn PlatformFs,
    tid_hex: &str,
    fps: GameFpsMode,
    display: GameDisplayMode,
    preset: GameGraphicsPreset,
    upscaler: GameUpscaler,
    launch_mode: Switch2LaunchMode,
    language: GameLanguage,
) -> bool {
    let tid = tid_hex.trim().trim_start_matches("0x").trim_start_matches("0X").to_ascii_lowercase();
    if tid.is_empty() {
        return false;
    }
    fs.create_dir_all("/kanso");
    fs.create_dir_all(&format!("/kanso/{tid}"));
    fs.create_dir_all(&format!("/kanso/{tid}/switch2"));
    let path = format!("/kanso/{tid}/switch2/runtime.ini");
    let mut text = format!("fps_mode={}\n", fps.as_ini_value());
    if display == GameDisplayMode::Handheld {
        text.push_str("display_mode=handheld\n");
    }
    if preset != GameGraphicsPreset::Auto {
        text.push_str(&format!("graphics_preset={}\n", preset.as_ini_value()));
    }
    if upscaler != GameUpscaler::Auto {
        text.push_str(&format!("upscaler={}\n", upscaler.as_ini_value()));
    }
    if launch_mode == Switch2LaunchMode::LayeredFs {
        text.push_str(&format!("launch_mode={}\n", launch_mode.as_ini_value()));
    }
    if language != GameLanguage::Auto {
        text.push_str(&format!("language={}\n", language.as_ini_value()));
    }
    fs.write_file(&path, text.as_bytes())
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Switch2LaunchMode {
    #[default]
    Direct,
    LayeredFs,
}

impl Switch2LaunchMode {
    pub fn label(self) -> &'static str {
        match self {
            Switch2LaunchMode::Direct => "Kanso Direct",
            Switch2LaunchMode::LayeredFs => "LayeredFS (Donor)",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Switch2LaunchMode::Direct => Switch2LaunchMode::LayeredFs,
            Switch2LaunchMode::LayeredFs => Switch2LaunchMode::Direct,
        }
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            Switch2LaunchMode::Direct => "direct",
            Switch2LaunchMode::LayeredFs => "layeredfs",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "layeredfs" | "layered" | "donor" => Switch2LaunchMode::LayeredFs,
            _ => Switch2LaunchMode::Direct,
        }
    }
}

pub fn load_switch2_launch_mode(fs: &dyn PlatformFs, tid_hex: &str) -> Switch2LaunchMode {
    let Some(path) = runtime_ini_path(tid_hex) else {
        return Switch2LaunchMode::Direct;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return Switch2LaunchMode::Direct;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return Switch2LaunchMode::Direct;
    };
    for line in text.lines() {
        if let Some((key, val)) = line.trim().split_once('=') {
            if key.trim() == "launch_mode" {
                return Switch2LaunchMode::from_ini_value(val);
            }
        }
    }
    Switch2LaunchMode::Direct
}

pub fn save_switch2_launch_mode(fs: &dyn PlatformFs, tid_hex: &str, mode: Switch2LaunchMode) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let display = load_game_display_mode(fs, tid_hex);
    let preset = load_game_graphics_preset(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    let language = load_game_language(fs, tid_hex);
    save_runtime_ini(fs, tid_hex, fps, display, preset, upscaler, mode, language)
}

pub fn save_game_display_mode(fs: &dyn PlatformFs, tid_hex: &str, display: GameDisplayMode) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let preset = load_game_graphics_preset(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, fps, display, preset, upscaler)
}

/// The language a game is told (`language=`): the console's (`Auto`) or one of the languages of the Switch. The
/// loader tells a game that does not have the chosen language a close one, as it does for the console's.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameLanguage {
    #[default]
    Auto,
    EnglishUs,
    EnglishUk,
    Japanese,
    French,
    German,
    SpanishLatinAmerica,
    Spanish,
    Italian,
    Dutch,
    FrenchCanada,
    Portuguese,
    Russian,
    Korean,
    ChineseTraditional,
    ChineseSimplified,
    PortugueseBrazil,
}

impl GameLanguage {
    /// `Auto`, then the languages in the order of the bits of `SupportedLanguageFlag` in `control.nacp`.
    pub const ALL: [GameLanguage; 17] = [
        GameLanguage::Auto,
        GameLanguage::EnglishUs,
        GameLanguage::EnglishUk,
        GameLanguage::Japanese,
        GameLanguage::French,
        GameLanguage::German,
        GameLanguage::SpanishLatinAmerica,
        GameLanguage::Spanish,
        GameLanguage::Italian,
        GameLanguage::Dutch,
        GameLanguage::FrenchCanada,
        GameLanguage::Portuguese,
        GameLanguage::Russian,
        GameLanguage::Korean,
        GameLanguage::ChineseTraditional,
        GameLanguage::ChineseSimplified,
        GameLanguage::PortugueseBrazil,
    ];

    pub fn label(self) -> &'static str {
        match self {
            GameLanguage::Auto => "Auto",
            GameLanguage::EnglishUs => "English (US)",
            GameLanguage::EnglishUk => "English (UK)",
            GameLanguage::Japanese => "Japanese",
            GameLanguage::French => "French",
            GameLanguage::German => "German",
            GameLanguage::SpanishLatinAmerica => "Spanish (Latin America)",
            GameLanguage::Spanish => "Spanish",
            GameLanguage::Italian => "Italian",
            GameLanguage::Dutch => "Dutch",
            GameLanguage::FrenchCanada => "French (Canada)",
            GameLanguage::Portuguese => "Portuguese",
            GameLanguage::Russian => "Russian",
            GameLanguage::Korean => "Korean",
            GameLanguage::ChineseTraditional => "Chinese (Traditional)",
            GameLanguage::ChineseSimplified => "Chinese (Simplified)",
            GameLanguage::PortugueseBrazil => "Portuguese (Brazil)",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|&l| l == self).unwrap_or(0)
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            GameLanguage::Auto => "auto",
            GameLanguage::EnglishUs => "en-US",
            GameLanguage::EnglishUk => "en-GB",
            GameLanguage::Japanese => "ja",
            GameLanguage::French => "fr",
            GameLanguage::German => "de",
            GameLanguage::SpanishLatinAmerica => "es-419",
            GameLanguage::Spanish => "es",
            GameLanguage::Italian => "it",
            GameLanguage::Dutch => "nl",
            GameLanguage::FrenchCanada => "fr-CA",
            GameLanguage::Portuguese => "pt",
            GameLanguage::Russian => "ru",
            GameLanguage::Korean => "ko",
            GameLanguage::ChineseTraditional => "zh-Hant",
            GameLanguage::ChineseSimplified => "zh-Hans",
            GameLanguage::PortugueseBrazil => "pt-BR",
        }
    }

    /// A value that is not a language code is `Auto`, as in the loader.
    pub fn from_ini_value(raw: &str) -> Self {
        let raw = raw.trim();
        Self::ALL.into_iter().find(|l| l.as_ini_value().eq_ignore_ascii_case(raw)).unwrap_or(GameLanguage::Auto)
    }
}

pub fn load_game_language(fs: &dyn PlatformFs, tid_hex: &str) -> GameLanguage {
    let Some(path) = runtime_ini_path(tid_hex) else {
        return GameLanguage::Auto;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return GameLanguage::Auto;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return GameLanguage::Auto;
    };
    for line in text.lines() {
        if let Some((key, val)) = line.trim().split_once('=') {
            if key.trim() == "language" {
                return GameLanguage::from_ini_value(val);
            }
        }
    }
    GameLanguage::Auto
}

pub fn save_game_language(fs: &dyn PlatformFs, tid_hex: &str, language: GameLanguage) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let display = load_game_display_mode(fs, tid_hex);
    let preset = load_game_graphics_preset(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    let launch_mode = load_switch2_launch_mode(fs, tid_hex);
    save_runtime_ini(fs, tid_hex, fps, display, preset, upscaler, launch_mode, language)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn game_fps_mode_round_trip() {
        use core::cell::RefCell;

        struct MemFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl PlatformFs for MemFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                true
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut f = self.files.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f[pos].1 = data.to_vec();
                } else {
                    f.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, _path: &str) -> bool {
                true
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        let fs = MemFs { files: RefCell::new(Vec::new()) };
        assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Fps60);
        assert!(save_game_fps_mode(&fs, "01002B30028F6000", GameFpsMode::Fps120));
        assert_eq!(
            fs.files
                .borrow()
                .iter()
                .find(|(p, _)| p == "/kanso/01002b30028f6000/switch2/runtime.ini")
                .map(|(_, v)| String::from_utf8_lossy(v).into_owned()),
            Some(String::from("fps_mode=120\n"))
        );
        assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Fps120);

        assert!(save_game_fps_mode(&fs, "01002B30028F6000", GameFpsMode::Stock));
        assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Stock);
        assert_eq!(load_game_fps_mode(&fs, ""), GameFpsMode::Fps60);
    }

    #[test]
    fn game_fps_caps_filters_supported_modes() {
        use core::cell::RefCell;

        struct CapsFs(RefCell<Vec<(String, Vec<u8>)>>);
        impl PlatformFs for CapsFs {
            fn exists(&self, path: &str) -> bool {
                self.0.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.0.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut f = self.0.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f[pos].1 = data.to_vec();
                } else {
                    f.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, _path: &str) -> bool {
                true
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        let fs = CapsFs(RefCell::new(alloc::vec![(
            String::from("/kanso/01002b30028f6000/switch2/caps.ini"),
            b"stock_fps=60\nmax_fps=60\ntested_120=1\nhw_120=0\n".to_vec(),
        )]));
        let caps = load_game_fps_caps(&fs, "01002B30028F6000");
        assert!(!caps.allows(GameFpsMode::Stock));
        assert!(caps.allows(GameFpsMode::Fps60));
        assert!(!caps.allows(GameFpsMode::Fps120));
        assert_eq!(caps.clamp_mode(GameFpsMode::Fps120), GameFpsMode::Fps60);
        assert_eq!(caps.next_mode(GameFpsMode::Fps60), GameFpsMode::Fps60);
        assert_eq!(caps.label_for(GameFpsMode::Fps60), "60 FPS (Stock)");

        let unlocked = GameFpsCaps { stock_fps: 60, max_fps: 120, tested_120: true, hw_120: Some(true) };
        assert!(!unlocked.allows(GameFpsMode::Stock));
        assert!(unlocked.allows(GameFpsMode::Fps120));
        assert_eq!(unlocked.next_mode(GameFpsMode::Fps60), GameFpsMode::Fps120);
        assert_eq!(unlocked.next_mode(GameFpsMode::Fps120), GameFpsMode::Fps60);
        assert_eq!(unlocked.label_for(GameFpsMode::Fps120), "120 FPS (VRR)");

        assert_eq!(load_game_display_mode(&fs, "01002B30028F6000"), GameDisplayMode::Docked);
        assert!(save_game_display_mode(&fs, "01002B30028F6000", GameDisplayMode::Handheld));
        assert!(save_game_graphics_preset(&fs, "01002B30028F6000", GameGraphicsPreset::Quality));
        assert!(save_game_fps_mode(&fs, "01002B30028F6000", GameFpsMode::Stock));
        assert_eq!(load_game_display_mode(&fs, "01002B30028F6000"), GameDisplayMode::Handheld);
        assert_eq!(load_game_graphics_preset(&fs, "01002B30028F6000"), GameGraphicsPreset::Quality);
        assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Stock);
        assert!(save_game_graphics_preset(&fs, "01002B30028F6000", GameGraphicsPreset::PixelArt));
        assert_eq!(load_game_graphics_preset(&fs, "01002B30028F6000"), GameGraphicsPreset::PixelArt);
        assert_eq!(load_game_display_mode(&fs, "01002B30028F6000"), GameDisplayMode::Handheld);
        assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Stock);

        assert!(save_game_graphics_preset(&fs, "01002B30028F6000", GameGraphicsPreset::Off));
        assert_eq!(load_game_graphics_preset(&fs, "01002B30028F6000"), GameGraphicsPreset::Off);
        assert_eq!(GameGraphicsPreset::from_ini_value("custom"), GameGraphicsPreset::Auto);
        assert_eq!(GameGraphicsPreset::Auto.next(), GameGraphicsPreset::Quality);
        assert_eq!(GameGraphicsPreset::Quality.next(), GameGraphicsPreset::Performance);
        assert_eq!(GameGraphicsPreset::Performance.next(), GameGraphicsPreset::PixelArt);
        assert_eq!(GameGraphicsPreset::PixelArt.next(), GameGraphicsPreset::Off);
        assert_eq!(GameGraphicsPreset::Off.next(), GameGraphicsPreset::Auto);
        assert!(!GameGraphicsPreset::Auto.bypasses_upscaler());
        assert!(GameGraphicsPreset::Quality.bypasses_upscaler());
        assert!(!GameGraphicsPreset::Performance.bypasses_upscaler());
        assert!(!GameGraphicsPreset::PixelArt.bypasses_upscaler());
        assert!(!GameGraphicsPreset::Off.bypasses_upscaler());

        assert_eq!(load_game_upscaler(&fs, "01002B30028F6000"), GameUpscaler::Auto);
        for up in [
            GameUpscaler::Tensor3D,
            GameUpscaler::Tensor2D,
            GameUpscaler::Fsr1,
            GameUpscaler::PixelSharp,
            GameUpscaler::Off,
            GameUpscaler::Auto,
        ] {
            assert!(save_game_upscaler(&fs, "01002B30028F6000", up));
            assert_eq!(load_game_upscaler(&fs, "01002B30028F6000"), up);
            assert_eq!(load_game_display_mode(&fs, "01002B30028F6000"), GameDisplayMode::Handheld);
            assert_eq!(load_game_graphics_preset(&fs, "01002B30028F6000"), GameGraphicsPreset::Off);
            assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Stock);
        }

        // Switching to Quality preserves the saved explicit upscaler in runtime.ini.
        assert!(save_game_upscaler(&fs, "01002B30028F6000", GameUpscaler::Fsr1));
        assert!(save_game_graphics_preset(&fs, "01002B30028F6000", GameGraphicsPreset::Quality));
        assert_eq!(load_game_graphics_preset(&fs, "01002B30028F6000"), GameGraphicsPreset::Quality);
        assert_eq!(load_game_upscaler(&fs, "01002B30028F6000"), GameUpscaler::Fsr1);

        assert_eq!(load_switch2_launch_mode(&fs, "0400a3a01ee4c000"), Switch2LaunchMode::Direct);
        assert!(save_switch2_launch_mode(&fs, "0400a3a01ee4c000", Switch2LaunchMode::LayeredFs));
        assert_eq!(load_switch2_launch_mode(&fs, "0400a3a01ee4c000"), Switch2LaunchMode::LayeredFs);
        assert!(save_game_fps_mode(&fs, "0400a3a01ee4c000", GameFpsMode::Stock));
        assert!(save_game_display_mode(&fs, "0400a3a01ee4c000", GameDisplayMode::Handheld));
        assert!(save_game_graphics_preset(&fs, "0400a3a01ee4c000", GameGraphicsPreset::Performance));
        assert!(save_game_upscaler(&fs, "0400a3a01ee4c000", GameUpscaler::Fsr1));
        assert_eq!(load_switch2_launch_mode(&fs, "0400a3a01ee4c000"), Switch2LaunchMode::LayeredFs);
        assert!(save_switch2_launch_mode(&fs, "0400a3a01ee4c000", Switch2LaunchMode::Direct));
        assert_eq!(load_switch2_launch_mode(&fs, "0400a3a01ee4c000"), Switch2LaunchMode::Direct);
    }

    #[test]
    fn game_language_round_trip_and_kept_by_the_other_settings() {
        use core::cell::RefCell;

        struct LangFs(RefCell<Vec<(String, Vec<u8>)>>);
        impl PlatformFs for LangFs {
            fn exists(&self, path: &str) -> bool {
                self.0.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.0.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut f = self.0.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f[pos].1 = data.to_vec();
                } else {
                    f.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, _path: &str) -> bool {
                true
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        // Every value goes through the file and back; the codes are the ones the loader knows.
        for lang in GameLanguage::ALL {
            assert_eq!(GameLanguage::from_ini_value(lang.as_ini_value()), lang);
        }
        assert_eq!(GameLanguage::from_ini_value(" ZH-hans "), GameLanguage::ChineseSimplified);
        assert_eq!(GameLanguage::from_ini_value("klingon"), GameLanguage::Auto);
        assert_eq!(GameLanguage::Auto.next(), GameLanguage::EnglishUs);
        assert_eq!(GameLanguage::PortugueseBrazil.next(), GameLanguage::Auto);
        assert_eq!(GameLanguage::Auto.prev(), GameLanguage::PortugueseBrazil);
        assert_eq!(GameLanguage::Russian.prev(), GameLanguage::Portuguese);
        let mut cur = GameLanguage::Auto;
        for _ in 0..GameLanguage::ALL.len() {
            cur = cur.next();
        }
        assert_eq!(cur, GameLanguage::Auto);

        let fs = LangFs(RefCell::new(Vec::new()));
        let tid = "0400A3A01EE4C000";
        let ini = || {
            fs.0.borrow()
                .iter()
                .find(|(p, _)| p == "/kanso/0400a3a01ee4c000/switch2/runtime.ini")
                .map(|(_, v)| String::from_utf8_lossy(v).into_owned())
        };
        assert_eq!(load_game_language(&fs, tid), GameLanguage::Auto);
        assert!(save_game_language(&fs, tid, GameLanguage::Russian));
        assert_eq!(ini(), Some(String::from("fps_mode=60\nlanguage=ru\n")));
        assert_eq!(load_game_language(&fs, tid), GameLanguage::Russian);

        // Changing any other setting keeps the language.
        assert!(save_game_fps_mode(&fs, tid, GameFpsMode::Stock));
        assert!(save_game_display_mode(&fs, tid, GameDisplayMode::Handheld));
        assert!(save_game_graphics_preset(&fs, tid, GameGraphicsPreset::Performance));
        assert!(save_game_upscaler(&fs, tid, GameUpscaler::Fsr1));
        assert!(save_switch2_launch_mode(&fs, tid, Switch2LaunchMode::LayeredFs));
        assert_eq!(load_game_language(&fs, tid), GameLanguage::Russian);

        // Changing the language keeps the other settings.
        assert!(save_game_language(&fs, tid, GameLanguage::ChineseTraditional));
        assert_eq!(load_game_language(&fs, tid), GameLanguage::ChineseTraditional);
        assert_eq!(load_game_fps_mode(&fs, tid), GameFpsMode::Stock);
        assert_eq!(load_game_display_mode(&fs, tid), GameDisplayMode::Handheld);
        assert_eq!(load_game_graphics_preset(&fs, tid), GameGraphicsPreset::Performance);
        assert_eq!(load_game_upscaler(&fs, tid), GameUpscaler::Fsr1);
        assert_eq!(load_switch2_launch_mode(&fs, tid), Switch2LaunchMode::LayeredFs);
        assert!(ini().unwrap().contains("language=zh-Hant\n"));

        // Auto writes no line: the loader then uses the console's language.
        assert!(save_game_language(&fs, tid, GameLanguage::Auto));
        assert_eq!(load_game_language(&fs, tid), GameLanguage::Auto);
        assert!(!ini().unwrap().contains("language="));
    }
}
