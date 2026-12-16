//! Per-game runtime settings that the loader reads from `/kanso/<tid>/switch2/`: frame rate, graphics preset,
//! upscaler and display profile (`runtime.ini`), and the frame rates a game is known to support (`caps.ini`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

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
    let render_scale = load_game_render_scale(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, mode, display, render_scale, upscaler)
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameUpscaler {
    #[default]
    Tensor3D,
    Tensor2D,
    Fsr1,
    PixelSharp,
    Off,
}

impl GameUpscaler {
    pub fn label(self) -> &'static str {
        match self {
            GameUpscaler::Tensor3D => "Tensor AI (3D)",
            GameUpscaler::Tensor2D => "Tensor AI (2D)",
            GameUpscaler::Fsr1 => "AMD FSR 1 (Fast)",
            GameUpscaler::PixelSharp => "Pixel-Sharp",
            GameUpscaler::Off => "Off (Bilinear)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            GameUpscaler::Tensor3D => GameUpscaler::Tensor2D,
            GameUpscaler::Tensor2D => GameUpscaler::Fsr1,
            GameUpscaler::Fsr1 => GameUpscaler::PixelSharp,
            GameUpscaler::PixelSharp => GameUpscaler::Off,
            GameUpscaler::Off => GameUpscaler::Tensor3D,
        }
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            GameUpscaler::Tensor3D => "tensor_3d",
            GameUpscaler::Tensor2D => "tensor_2d",
            GameUpscaler::Fsr1 => "fsr1",
            GameUpscaler::PixelSharp => "pixel_sharp",
            GameUpscaler::Off => "off",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tensor_2d" | "tensor2d" => GameUpscaler::Tensor2D,
            "fsr1" | "fsr" => GameUpscaler::Fsr1,
            "pixel_sharp" | "sharp" => GameUpscaler::PixelSharp,
            "off" | "bilinear" | "none" => GameUpscaler::Off,
            _ => GameUpscaler::Tensor3D,
        }
    }
}

pub fn load_game_upscaler(fs: &dyn PlatformFs, tid_hex: &str) -> GameUpscaler {
    let Some(path) = runtime_ini_path(tid_hex) else {
        return GameUpscaler::Tensor3D;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return GameUpscaler::Tensor3D;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return GameUpscaler::Tensor3D;
    };
    let mut legacy_preset: Option<GameUpscaler> = None;
    for line in text.lines() {
        if let Some((key, val)) = line.trim().split_once('=') {
            let k = key.trim();
            if k == "upscaler" {
                return GameUpscaler::from_ini_value(val);
            } else if k == "graphics_preset" {
                legacy_preset = Some(match val.trim().to_ascii_lowercase().as_str() {
                    "performance" | "1x" => GameUpscaler::Fsr1,
                    "pixel_art" | "pixel" | "sharp" => GameUpscaler::PixelSharp,
                    "off" | "native" | "none" | "bilinear" => GameUpscaler::Off,
                    _ => GameUpscaler::Tensor3D,
                });
            }
        }
    }
    legacy_preset.unwrap_or(GameUpscaler::Tensor3D)
}

pub fn save_game_upscaler(fs: &dyn PlatformFs, tid_hex: &str, upscaler: GameUpscaler) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let display = load_game_display_mode(fs, tid_hex);
    let render_scale = load_game_render_scale(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, fps, display, render_scale, upscaler)
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameRenderScale {
    #[default]
    Native1x,
    Native2x,
}

impl GameRenderScale {
    pub fn label(self) -> &'static str {
        match self {
            GameRenderScale::Native1x => "1× (Standard)",
            GameRenderScale::Native2x => "2× (Native 4K)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            GameRenderScale::Native1x => GameRenderScale::Native2x,
            GameRenderScale::Native2x => GameRenderScale::Native1x,
        }
    }

    pub fn prev(self) -> Self {
        self.next()
    }

    pub fn toggle(self) -> Self {
        self.next()
    }

    /// `2× (Native 4K)` renders at 2× internal resolution (>= 1080p), so
    /// OunceVK bypasses post-process upscaling regardless of `upscaler=`.
    pub const fn bypasses_upscaler(self) -> bool {
        matches!(self, GameRenderScale::Native2x)
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            GameRenderScale::Native1x => "auto",
            GameRenderScale::Native2x => "quality",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "quality" | "4k" | "2x" | "2.0" | "2" => GameRenderScale::Native2x,
            _ => GameRenderScale::Native1x,
        }
    }
}

pub fn load_game_render_scale(fs: &dyn PlatformFs, tid_hex: &str) -> GameRenderScale {
    let Some(path) = runtime_ini_path(tid_hex) else {
        return GameRenderScale::Native1x;
    };
    let Some(bytes) = fs.read_file(&path) else {
        return GameRenderScale::Native1x;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return GameRenderScale::Native1x;
    };
    for line in text.lines() {
        if let Some((key, val)) = line.trim().split_once('=') {
            let k = key.trim();
            if k == "graphics_preset" || k == "render_scale" {
                return GameRenderScale::from_ini_value(val);
            }
        }
    }
    GameRenderScale::Native1x
}

pub fn save_game_render_scale(fs: &dyn PlatformFs, tid_hex: &str, render_scale: GameRenderScale) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let display = load_game_display_mode(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, fps, display, render_scale, upscaler)
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameDisplayMode {
    #[default]
    Docked,
    Auto,
    Handheld,
}

impl GameDisplayMode {
    pub fn label(self) -> &'static str {
        match self {
            GameDisplayMode::Docked => "Docked (1080p)",
            GameDisplayMode::Auto => "Auto (Switch Mode)",
            GameDisplayMode::Handheld => "Handheld (720p · Touch)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            GameDisplayMode::Docked => GameDisplayMode::Auto,
            GameDisplayMode::Auto => GameDisplayMode::Handheld,
            GameDisplayMode::Handheld => GameDisplayMode::Docked,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            GameDisplayMode::Docked => GameDisplayMode::Handheld,
            GameDisplayMode::Auto => GameDisplayMode::Docked,
            GameDisplayMode::Handheld => GameDisplayMode::Auto,
        }
    }

    pub fn toggle(self) -> Self {
        self.next()
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            GameDisplayMode::Docked => "docked",
            GameDisplayMode::Auto => "auto",
            GameDisplayMode::Handheld => "handheld",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "handheld" | "720" => GameDisplayMode::Handheld,
            "auto" | "switch" | "console" => GameDisplayMode::Auto,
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
    render_scale: GameRenderScale,
    upscaler: GameUpscaler,
) -> bool {
    let launch_mode = load_switch2_launch_mode(fs, tid_hex);
    save_runtime_ini(fs, tid_hex, fps, display, render_scale, upscaler, launch_mode)
}

fn save_runtime_ini(
    fs: &dyn PlatformFs,
    tid_hex: &str,
    fps: GameFpsMode,
    display: GameDisplayMode,
    render_scale: GameRenderScale,
    upscaler: GameUpscaler,
    launch_mode: Switch2LaunchMode,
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
    if display != GameDisplayMode::Docked {
        text.push_str(&format!("display_mode={}\n", display.as_ini_value()));
    }
    if render_scale == GameRenderScale::Native2x {
        text.push_str(&format!("graphics_preset={}\n", render_scale.as_ini_value()));
    }
    if upscaler != GameUpscaler::Tensor3D {
        text.push_str(&format!("upscaler={}\n", upscaler.as_ini_value()));
    }
    if launch_mode == Switch2LaunchMode::LayeredFs {
        text.push_str(&format!("launch_mode={}\n", launch_mode.as_ini_value()));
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
    let render_scale = load_game_render_scale(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    save_runtime_ini(fs, tid_hex, fps, display, render_scale, upscaler, mode)
}

pub fn save_game_display_mode(fs: &dyn PlatformFs, tid_hex: &str, display: GameDisplayMode) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let render_scale = load_game_render_scale(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, fps, display, render_scale, upscaler)
}

fn disabled_mods_path(tid_hex: &str) -> Option<(String, String)> {
    let tid = tid_hex.trim().trim_start_matches("0x").trim_start_matches("0X").to_ascii_lowercase();
    if tid.is_empty() {
        None
    } else {
        Some((format!("/kanso/{tid}"), format!("/kanso/{tid}/mods_disabled.txt")))
    }
}

pub fn load_disabled_mods(fs: &dyn PlatformFs, tid_hex: &str) -> Vec<String> {
    let Some((_, path)) = disabled_mods_path(tid_hex) else {
        return Vec::new();
    };
    let Some(bytes) = fs.read_file(&path) else {
        return Vec::new();
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

pub fn save_disabled_mods(fs: &dyn PlatformFs, tid_hex: &str, disabled: &[String]) -> bool {
    let Some((dir, path)) = disabled_mods_path(tid_hex) else {
        return false;
    };
    let _ = fs.create_dir_all(&dir);
    let mut text = String::new();
    for id in disabled {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            text.push_str(trimmed);
            text.push('\n');
        }
    }
    fs.write_file(&path, text.as_bytes())
}

pub fn is_mod_disabled(disabled: &[String], id: &str) -> bool {
    disabled.iter().any(|d| d.eq_ignore_ascii_case(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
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
        assert!(save_game_display_mode(&fs, "01002B30028F6000", GameDisplayMode::Auto));
        assert_eq!(load_game_display_mode(&fs, "01002B30028F6000"), GameDisplayMode::Auto);
        assert_eq!(GameDisplayMode::Docked.next(), GameDisplayMode::Auto);
        assert_eq!(GameDisplayMode::Auto.next(), GameDisplayMode::Handheld);
        assert_eq!(GameDisplayMode::Handheld.next(), GameDisplayMode::Docked);
        assert!(save_game_display_mode(&fs, "01002B30028F6000", GameDisplayMode::Handheld));
        assert!(save_game_render_scale(&fs, "01002B30028F6000", GameRenderScale::Native2x));
        assert!(save_game_fps_mode(&fs, "01002B30028F6000", GameFpsMode::Stock));
        assert_eq!(load_game_display_mode(&fs, "01002B30028F6000"), GameDisplayMode::Handheld);
        assert_eq!(load_game_render_scale(&fs, "01002B30028F6000"), GameRenderScale::Native2x);
        assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Stock);
        assert!(save_game_render_scale(&fs, "01002B30028F6000", GameRenderScale::Native1x));
        assert_eq!(load_game_render_scale(&fs, "01002B30028F6000"), GameRenderScale::Native1x);
        assert_eq!(load_game_display_mode(&fs, "01002B30028F6000"), GameDisplayMode::Handheld);
        assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Stock);

        assert_eq!(GameRenderScale::Native1x.next(), GameRenderScale::Native2x);
        assert_eq!(GameRenderScale::Native2x.next(), GameRenderScale::Native1x);
        assert!(!GameRenderScale::Native1x.bypasses_upscaler());
        assert!(GameRenderScale::Native2x.bypasses_upscaler());
        assert_eq!(GameRenderScale::from_ini_value("quality"), GameRenderScale::Native2x);
        assert_eq!(GameRenderScale::from_ini_value("auto"), GameRenderScale::Native1x);

        assert_eq!(load_game_upscaler(&fs, "01002B30028F6000"), GameUpscaler::Tensor3D);
        for up in [
            GameUpscaler::Tensor2D,
            GameUpscaler::Fsr1,
            GameUpscaler::PixelSharp,
            GameUpscaler::Off,
            GameUpscaler::Tensor3D,
        ] {
            assert!(save_game_upscaler(&fs, "01002B30028F6000", up));
            assert_eq!(load_game_upscaler(&fs, "01002B30028F6000"), up);
            assert_eq!(load_game_display_mode(&fs, "01002B30028F6000"), GameDisplayMode::Handheld);
            assert_eq!(load_game_render_scale(&fs, "01002B30028F6000"), GameRenderScale::Native1x);
            assert_eq!(load_game_fps_mode(&fs, "01002B30028F6000"), GameFpsMode::Stock);
        }

        // Switching to 2x (Native 4K) preserves the saved explicit upscaler in runtime.ini.
        assert!(save_game_upscaler(&fs, "01002B30028F6000", GameUpscaler::Fsr1));
        assert!(save_game_render_scale(&fs, "01002B30028F6000", GameRenderScale::Native2x));
        assert_eq!(load_game_render_scale(&fs, "01002B30028F6000"), GameRenderScale::Native2x);
        assert_eq!(load_game_upscaler(&fs, "01002B30028F6000"), GameUpscaler::Fsr1);

        // Legacy graphics_preset= entries migrate cleanly when upscaler= is absent.
        assert!(fs.write_file("/kanso/01002b30028f6001/switch2/runtime.ini", b"graphics_preset=performance\n"));
        assert_eq!(load_game_upscaler(&fs, "01002B30028F6001"), GameUpscaler::Fsr1);
        assert_eq!(load_game_render_scale(&fs, "01002B30028F6001"), GameRenderScale::Native1x);

        assert_eq!(load_switch2_launch_mode(&fs, "0400a3a01ee4c000"), Switch2LaunchMode::Direct);
        assert!(save_switch2_launch_mode(&fs, "0400a3a01ee4c000", Switch2LaunchMode::LayeredFs));
        assert_eq!(load_switch2_launch_mode(&fs, "0400a3a01ee4c000"), Switch2LaunchMode::LayeredFs);
        assert!(save_game_fps_mode(&fs, "0400a3a01ee4c000", GameFpsMode::Stock));
        assert!(save_game_display_mode(&fs, "0400a3a01ee4c000", GameDisplayMode::Handheld));
        assert!(save_game_render_scale(&fs, "0400a3a01ee4c000", GameRenderScale::Native1x));
        assert!(save_game_upscaler(&fs, "0400a3a01ee4c000", GameUpscaler::Fsr1));
        assert_eq!(load_switch2_launch_mode(&fs, "0400a3a01ee4c000"), Switch2LaunchMode::LayeredFs);
        assert!(save_switch2_launch_mode(&fs, "0400a3a01ee4c000", Switch2LaunchMode::Direct));
        assert_eq!(load_switch2_launch_mode(&fs, "0400a3a01ee4c000"), Switch2LaunchMode::Direct);
    }

    #[test]
    fn disabled_mods_round_trip() {
        use core::cell::RefCell;

        struct ModFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl PlatformFs for ModFs {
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

        let fs = ModFs { files: RefCell::new(Vec::new()) };
        assert!(load_disabled_mods(&fs, "0100000011D90000").is_empty());

        let ids = vec![String::from("exefs_mod:subsdk9"), String::from("ips:60fps.ips")];
        assert!(save_disabled_mods(&fs, "0100000011D90000", &ids));
        let loaded = load_disabled_mods(&fs, "0100000011d90000");
        assert_eq!(loaded, ids);
        assert!(is_mod_disabled(&loaded, "EXEFS_MOD:subsdk9"));
        assert!(!is_mod_disabled(&loaded, "romfs:all"));

        assert!(save_disabled_mods(&fs, "0100000011d90000", &[]));
        assert!(load_disabled_mods(&fs, "0100000011d90000").is_empty());
    }
}
