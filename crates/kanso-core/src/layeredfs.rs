//! Clean kaiHEN LayeredFS stager and restorer (`/kanso/.layered`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::library::{GameEntry, GameFormat, GameKind, ModItemKind};
use crate::nso_patch::{ips_name_matches_build_id, patch_nso_bytes, read_nso_build_id};
use crate::platform::{PlatformFs, PlatformSys};
use crate::views::common::HomeMode;

const LAYERED_STATE_PATH: &str = "/kanso/.layered";
const KAIHEN_CONTENTS: &str = "/kaihen/contents";
const KAIHEN_PATCHES_KANSO: &str = "/kaihen/exefs_patches/kanso";
const KANSO_ORIG_EXEFS: &str = "/kanso/orig_exefs";
const DONOR_NPDM_CACHE_DIR: &str = "/kanso/donor_npdm";
const MODS_STATE_DIR: &str = "/kanso/mods_state";
const PLAY_HISTORY_PATH: &str = "/kanso/play_history.txt";
const SETTINGS_PATH: &str = "/kanso/settings.ini";
const DEFAULT_MARKER_PATH: &str = "/kanso/.default_launcher";
const KANSO_NRO_PATH: &str = "/switch/kanso/kanso.nro";
const HBMENU_ROOT_PATH: &str = "/hbmenu.nro";
const HBMENU_BACKUP_PATH: &str = "/switch/hbmenu/hbmenu.nro";

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GameSortOrder {
    #[default]
    RecentlyPlayed,
    Alphabetical,
}

impl GameSortOrder {
    pub fn label(self) -> &'static str {
        match self {
            GameSortOrder::RecentlyPlayed => "Recently Played",
            GameSortOrder::Alphabetical => "Alphabetical",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            GameSortOrder::RecentlyPlayed => GameSortOrder::Alphabetical,
            GameSortOrder::Alphabetical => GameSortOrder::RecentlyPlayed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KansoSettings {
    pub default_prompted: bool,
    pub home_mode: HomeMode,
    pub sort_order: GameSortOrder,
    pub show_fps: bool,
    pub show_log: bool,
    pub delete_after_unpack: bool,
    pub usb_mtp_enabled: bool,
    pub launch_mode: LaunchMode,
}

impl Default for KansoSettings {
    fn default() -> Self {
        Self {
            default_prompted: false,
            home_mode: HomeMode::ConsoleHome,
            sort_order: GameSortOrder::RecentlyPlayed,
            show_fps: false,
            show_log: false,
            delete_after_unpack: true,
            usb_mtp_enabled: true,
            launch_mode: LaunchMode::Auto,
        }
    }
}

pub fn load_settings(fs: &dyn PlatformFs) -> KansoSettings {
    let mut cfg = KansoSettings::default();
    let Some(bytes) = fs.read_file(SETTINGS_PATH) else {
        return cfg;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return cfg;
    };
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let val = v.trim();
            match k.trim() {
                "default_prompted" => cfg.default_prompted = val == "1" || val == "true",
                "home_mode" => {
                    cfg.home_mode = if val == "cover_flow" { HomeMode::CoverFlow } else { HomeMode::ConsoleHome };
                }
                "sort_order" => {
                    cfg.sort_order = if val == "alpha" || val == "alphabetical" {
                        GameSortOrder::Alphabetical
                    } else {
                        GameSortOrder::RecentlyPlayed
                    };
                }
                "show_fps" => cfg.show_fps = val == "1" || val == "true",
                "show_log" => cfg.show_log = val == "1" || val == "true",
                "delete_after_unpack" => cfg.delete_after_unpack = val != "0" && val != "false",
                "usb_mtp_enabled" => cfg.usb_mtp_enabled = val != "0" && val != "false",
                "launch_mode" => {
                    cfg.launch_mode = match val {
                        "direct" => LaunchMode::DirectNupLoader,
                        "layeredfs" => LaunchMode::LayeredFs,
                        _ => LaunchMode::Auto,
                    };
                }
                _ => {}
            }
        }
    }
    cfg
}

pub fn save_settings(fs: &dyn PlatformFs, cfg: &KansoSettings) -> bool {
    fs.create_dir_all("/kanso");
    let home = match cfg.home_mode {
        HomeMode::ConsoleHome => "console_home",
        HomeMode::CoverFlow => "cover_flow",
    };
    let sort = match cfg.sort_order {
        GameSortOrder::RecentlyPlayed => "recent",
        GameSortOrder::Alphabetical => "alpha",
    };
    let launch_mode = match cfg.launch_mode {
        LaunchMode::Auto => "auto",
        LaunchMode::DirectNupLoader => "direct",
        LaunchMode::LayeredFs => "layeredfs",
    };
    let text = format!(
        "default_prompted={}\nhome_mode={home}\nsort_order={sort}\nshow_fps={}\nshow_log={}\ndelete_after_unpack={}\nusb_mtp_enabled={}\nlaunch_mode={launch_mode}\n",
        if cfg.default_prompted { 1 } else { 0 },
        if cfg.show_fps { 1 } else { 0 },
        if cfg.show_log { 1 } else { 0 },
        if cfg.delete_after_unpack { 1 } else { 0 },
        if cfg.usb_mtp_enabled { 1 } else { 0 },
    );
    fs.write_file(SETTINGS_PATH, text.as_bytes())
}

pub fn game_history_key(game: &GameEntry) -> String {
    if game.title_id != 0 {
        format!("{:016x}", game.title_id)
    } else {
        game.path.clone()
    }
}

pub fn load_play_history(fs: &dyn PlatformFs) -> Vec<String> {
    let Some(bytes) = fs.read_file(PLAY_HISTORY_PATH) else {
        return Vec::new();
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    text.lines().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

pub fn record_play_history(fs: &dyn PlatformFs, key: &str) -> Vec<String> {
    let trimmed = key.trim();
    let mut history = load_play_history(fs);
    if trimmed.is_empty() {
        return history;
    }
    history.retain(|k| !k.eq_ignore_ascii_case(trimmed));
    history.insert(0, String::from(trimmed));
    history.truncate(256);
    fs.create_dir_all("/kanso");
    let mut out = history.join("\n");
    out.push('\n');
    let _ = fs.write_file(PLAY_HISTORY_PATH, out.as_bytes());
    history
}

pub fn is_kanso_default_launcher(fs: &dyn PlatformFs) -> bool {
    if fs.exists(DEFAULT_MARKER_PATH) {
        return true;
    }
    if let Some(root_bytes) = fs.read_range(HBMENU_ROOT_PATH, 0, 256) {
        if let Some(kanso_bytes) = fs.read_range(KANSO_NRO_PATH, 0, 256) {
            if root_bytes.len() >= 0x40 && root_bytes == kanso_bytes {
                return true;
            }
        }
    }
    false
}

pub fn set_kanso_as_default(fs: &dyn PlatformFs) -> Result<String, String> {
    let kanso_bytes = fs.read_file(KANSO_NRO_PATH).ok_or_else(|| format!("{KANSO_NRO_PATH} not found on SD card"))?;
    if kanso_bytes.len() < 0x80 || &kanso_bytes[0x10..0x14] != b"NRO0" {
        return Err(String::from("Invalid /switch/kanso/kanso.nro binary"));
    }

    if fs.exists(HBMENU_ROOT_PATH) && !is_kanso_default_launcher(fs) {
        fs.create_dir_all("/switch/hbmenu");
        if !fs.exists(HBMENU_BACKUP_PATH) && !fs.rename(HBMENU_ROOT_PATH, HBMENU_BACKUP_PATH) {
            if let Some(old_hb) = fs.read_file(HBMENU_ROOT_PATH) {
                if !fs.write_file(HBMENU_BACKUP_PATH, &old_hb) {
                    return Err(String::from("Failed backing up existing /hbmenu.nro"));
                }
            }
        }
    }

    fs.create_dir_all("/kanso");
    if !fs.write_file(HBMENU_ROOT_PATH, &kanso_bytes) {
        return Err(String::from("Failed writing /hbmenu.nro"));
    }
    fs.write_file(DEFAULT_MARKER_PATH, b"1\n");
    Ok(String::from("Kanso set as default launcher (/hbmenu.nro)"))
}

pub fn sync_default_launcher_if_needed(fs: &dyn PlatformFs) {
    if !fs.exists(DEFAULT_MARKER_PATH) || !fs.exists(KANSO_NRO_PATH) {
        return;
    }
    let differs = !fs.exists(HBMENU_ROOT_PATH)
        || fs.read_range(KANSO_NRO_PATH, 0, 256) != fs.read_range(HBMENU_ROOT_PATH, 0, 256)
        || fs.read_range(KANSO_NRO_PATH, 0x20_0000, 1024) != fs.read_range(HBMENU_ROOT_PATH, 0x20_0000, 1024);
    if !differs {
        return;
    }
    if let Some(kanso_bytes) = fs.read_file(KANSO_NRO_PATH) {
        if kanso_bytes.len() >= 0x80 && &kanso_bytes[0x10..0x14] == b"NRO0" {
            let _ = fs.write_file(HBMENU_ROOT_PATH, &kanso_bytes);
        }
    }
}

pub fn restore_hbmenu_default(fs: &dyn PlatformFs) -> Result<String, String> {
    let mut restored_original = false;
    if fs.exists(HBMENU_BACKUP_PATH) {
        if let Some(orig) = fs.read_file(HBMENU_BACKUP_PATH) {
            if !fs.write_file(HBMENU_ROOT_PATH, &orig) {
                return Err(String::from("Failed restoring /hbmenu.nro from backup"));
            }
            restored_original = true;
        } else {
            fs.remove_file(HBMENU_ROOT_PATH);
            restored_original = fs.rename(HBMENU_BACKUP_PATH, HBMENU_ROOT_PATH);
        }
    } else if is_kanso_default_launcher(fs) {
        fs.remove_file(HBMENU_ROOT_PATH);
    }
    fs.remove_file(DEFAULT_MARKER_PATH);
    if restored_original {
        Ok(String::from("Restored original hbmenu as default (/hbmenu.nro)"))
    } else {
        Ok(String::from("Cleared Kanso default launcher marker"))
    }
}

pub fn load_disabled_mods(fs: &dyn PlatformFs, tid_hex: &str) -> Vec<String> {
    let tid_lower = tid_hex.to_ascii_lowercase();
    if tid_lower.is_empty() || tid_lower == "0000000000000000" {
        return Vec::new();
    }
    let path = format!("{MODS_STATE_DIR}/{tid_lower}.txt");
    let Some(bytes) = fs.read_file(&path) else {
        return Vec::new();
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return Vec::new();
    };
    text.lines().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

pub fn save_disabled_mods(fs: &dyn PlatformFs, tid_hex: &str, disabled: &[String]) -> bool {
    let tid_lower = tid_hex.to_ascii_lowercase();
    if tid_lower.is_empty() || tid_lower == "0000000000000000" {
        return false;
    }
    let path = format!("{MODS_STATE_DIR}/{tid_lower}.txt");
    if disabled.is_empty() {
        if fs.exists(&path) {
            return fs.remove_file(&path);
        }
        return true;
    }
    fs.create_dir_all("/kanso");
    fs.create_dir_all(MODS_STATE_DIR);
    let mut text = disabled.join("\n");
    text.push('\n');
    fs.write_file(&path, text.as_bytes())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayeredManifest {
    pub donor_id: String,
    pub game_dir: String,
    pub moved_exefs: bool,
    pub moved_romfs: bool,
    pub moved_romfs_overlay: Option<String>,
    pub hid_npdm: bool,
    pub backed_up_donor: Option<String>,
    pub patched_exefs: Vec<String>,
    pub added_exefs: Vec<String>,
}

impl LayeredManifest {
    pub fn serialize(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!("donor={}\n", self.donor_id));
        s.push_str(&format!("game={}\n", self.game_dir));
        s.push_str(&format!("exefs={}\n", if self.moved_exefs { "1" } else { "0" }));
        s.push_str(&format!("romfs={}\n", if self.moved_romfs { "1" } else { "0" }));
        if let Some(overlay) = &self.moved_romfs_overlay {
            s.push_str(&format!("moved_romfs_overlay={overlay}\n"));
        }
        s.push_str(&format!("hid_npdm={}\n", if self.hid_npdm { "1" } else { "0" }));
        if let Some(backup) = &self.backed_up_donor {
            s.push_str(&format!("backup={backup}\n"));
        }
        if !self.patched_exefs.is_empty() {
            s.push_str(&format!("patched_exefs={}\n", self.patched_exefs.join(",")));
        }
        if !self.added_exefs.is_empty() {
            s.push_str(&format!("added_exefs={}\n", self.added_exefs.join(",")));
        }
        s
    }

    pub fn deserialize(text: &str) -> Option<Self> {
        let mut donor_id = String::new();
        let mut game_dir = String::new();
        let mut moved_exefs = false;
        let mut moved_romfs = false;
        let mut moved_romfs_overlay = None;
        let mut hid_npdm = false;
        let mut backed_up_donor = None;
        let mut patched_exefs = Vec::new();
        let mut added_exefs = Vec::new();
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "donor" => donor_id = v.trim().to_string(),
                    "game" => game_dir = v.trim().to_string(),
                    "exefs" => moved_exefs = v.trim() == "1",
                    "romfs" => moved_romfs = v.trim() == "1",
                    "moved_romfs_overlay" if !v.trim().is_empty() => {
                        moved_romfs_overlay = Some(v.trim().to_string());
                    }
                    "hid_npdm" => hid_npdm = v.trim() == "1",
                    "backup" if !v.trim().is_empty() => backed_up_donor = Some(v.trim().to_string()),
                    "patched_exefs" if !v.trim().is_empty() => {
                        patched_exefs =
                            v.trim().split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
                    }
                    "added_exefs" if !v.trim().is_empty() => {
                        added_exefs =
                            v.trim().split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
                    }
                    _ => {}
                }
            }
        }
        if donor_id.is_empty() || game_dir.is_empty() {
            return None;
        }
        Some(Self {
            donor_id,
            game_dir,
            moved_exefs,
            moved_romfs,
            moved_romfs_overlay,
            hid_npdm,
            backed_up_donor,
            patched_exefs,
            added_exefs,
        })
    }
}

pub fn restore_previous(fs: &dyn PlatformFs) -> Result<bool, String> {
    let Some(bytes) = fs.read_file(LAYERED_STATE_PATH) else {
        return Ok(false);
    };
    let text = core::str::from_utf8(&bytes).map_err(|_| String::from("Invalid .layered UTF-8"))?;
    let Some(manifest) = LayeredManifest::deserialize(text) else {
        fs.remove_file(LAYERED_STATE_PATH);
        return Ok(false);
    };

    let target = format!("{KAIHEN_CONTENTS}/{}", manifest.donor_id);
    for marker in ["romfs.replace", "romfs.whole"] {
        let p = format!("{target}/{marker}");
        if fs.exists(&p) {
            fs.remove_file(&p);
        }
    }
    let staged_exefs = format!("{target}/exefs");
    let mut to_restore = manifest.patched_exefs.clone();
    if fs.is_dir(KANSO_ORIG_EXEFS) {
        for e in fs.read_dir(KANSO_ORIG_EXEFS) {
            if !e.is_dir && !e.name.starts_with('.') && !to_restore.contains(&e.name) {
                to_restore.push(e.name);
            }
        }
    }
    if fs.is_dir(&staged_exefs) {
        for name in &manifest.added_exefs {
            let p = format!("{staged_exefs}/{name}");
            if fs.exists(&p) {
                let _ = fs.remove_file(&p);
            }
        }
        for name in &to_restore {
            let bak = format!("{KANSO_ORIG_EXEFS}/{name}");
            let dst = format!("{staged_exefs}/{name}");
            if fs.exists(&bak) {
                let _ = fs.remove_file(&dst);
                if !fs.rename(&bak, &dst) {
                    if let Some(orig) = fs.read_file(&bak) {
                        if fs.write_file(&dst, &orig) {
                            let _ = fs.remove_file(&bak);
                        }
                    }
                }
            }
        }
    }
    if fs.is_dir(KANSO_ORIG_EXEFS) {
        let _ = fs.remove_dir_all(KANSO_ORIG_EXEFS);
    }

    let hidden_npdm = format!("{staged_exefs}/main.npdm.kanso-game");
    let staged_npdm = format!("{staged_exefs}/main.npdm");
    if (manifest.hid_npdm || fs.exists(&hidden_npdm)) && fs.exists(&hidden_npdm) {
        if fs.exists(&staged_npdm) {
            let _ = fs.remove_file(&staged_npdm);
        }
        fs.rename(&hidden_npdm, &staged_npdm);
    }
    if manifest.moved_exefs && fs.is_dir(&staged_exefs) {
        fs.rename(&staged_exefs, &format!("{}/exefs", manifest.game_dir));
    }
    if manifest.moved_romfs {
        let rom_bin = format!("{target}/romfs.bin");
        if fs.exists(&rom_bin) {
            fs.rename(&rom_bin, &format!("{}/romfs.bin", manifest.game_dir));
        }
    }
    let staged_romfs = format!("{target}/romfs");
    if fs.is_dir(&staged_romfs) {
        let moved_back = manifest
            .moved_romfs_overlay
            .as_ref()
            .is_some_and(|orig| !fs.exists(orig) && fs.rename(&staged_romfs, orig));
        if !moved_back {
            fs.remove_dir_all(&staged_romfs);
        }
    }
    if fs.is_dir(KAIHEN_PATCHES_KANSO) {
        fs.remove_dir_all(KAIHEN_PATCHES_KANSO);
    }
    if let Some(backup) = &manifest.backed_up_donor {
        if fs.is_dir(backup) {
            fs.remove_dir_all(&target);
            fs.rename(backup, &target);
        }
    } else if fs.is_dir(&target) && fs.read_dir(&target).is_empty() {
        fs.remove_dir_all(&target);
    }
    fs.remove_file(LAYERED_STATE_PATH);
    Ok(true)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LaunchMode {
    Auto,
    DirectNupLoader,
    LayeredFs,
}

impl LaunchMode {
    pub fn label(self) -> &'static str {
        match self {
            LaunchMode::Auto => "Auto (Direct / LayeredFS)",
            LaunchMode::DirectNupLoader => "Kanso Direct (No Donor)",
            LaunchMode::LayeredFs => "kaiHEN LayeredFS",
        }
    }

    pub fn rom_label(self) -> &'static str {
        match self {
            LaunchMode::Auto => "Auto (Recommended Emu)",
            LaunchMode::DirectNupLoader => "Standalone Emulator",
            LaunchMode::LayeredFs => "RetroArch Core",
        }
    }

    pub fn next(self) -> Self {
        match self {
            LaunchMode::Auto => LaunchMode::DirectNupLoader,
            LaunchMode::DirectNupLoader => LaunchMode::LayeredFs,
            LaunchMode::LayeredFs => LaunchMode::Auto,
        }
    }
}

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
    fs.write_file(&path, text.as_bytes())
}

pub fn save_game_display_mode(fs: &dyn PlatformFs, tid_hex: &str, display: GameDisplayMode) -> bool {
    let fps = load_game_fps_mode(fs, tid_hex);
    let preset = load_game_graphics_preset(fs, tid_hex);
    let upscaler = load_game_upscaler(fs, tid_hex);
    save_game_runtime_config(fs, tid_hex, fps, display, preset, upscaler)
}

/// Whether the card has the shader pack of a title. The loader takes the shaders of a Switch 1 game from
/// `shaders.spvpack`: without it no pipeline is built, and the game runs with a black screen.
pub fn has_shader_pack(fs: &dyn PlatformFs, program_id: u64) -> bool {
    let dir = format!("/kanso/{program_id:016x}");
    fs.exists(&format!("{dir}/switch2/shaders.spvpack")) || fs.exists(&format!("{dir}/shaders.spvpack"))
}

/// The message the menu shows when a Switch 1 game has no shader pack.
pub const MISSING_SHADER_PACK: &str = "No shader pack for this game: build it with Kanso Companion (Switch 2 Pack)";

pub fn find_kanso_loader(fs: &dyn PlatformFs) -> Option<&'static str> {
    if fs.exists("/switch/kanso/kanso-loader.nro") {
        Some("/switch/kanso/kanso-loader.nro")
    } else {
        None
    }
}

#[allow(dead_code)]
pub fn find_unpacker_nro(fs: &dyn PlatformFs) -> Option<(&'static str, &'static str)> {
    for (path, label) in [("/switch/sphaira/sphaira.nro", "Open Sphaira"), ("/switch/dbi/dbi.nro", "Open DBI")] {
        if fs.exists(path) {
            return Some((path, label));
        }
    }
    None
}

pub fn find_emulator_for_rom(
    fs: &dyn PlatformFs,
    kind: GameKind,
    mode: LaunchMode,
) -> Option<(&'static str, &'static str)> {
    let candidates: &[(&str, &str)] = match (kind, mode) {
        (GameKind::Gba, LaunchMode::LayeredFs) => &[
            ("/retroarch/cores/mgba_libretro_libnx.nro", "RetroArch mGBA"),
            ("/retroarch/cores/vba_next_libretro_libnx.nro", "RetroArch VBA Next"),
            ("/switch/mgba.nro", "mGBA"),
            ("/switch/mgba/mgba.nro", "mGBA"),
        ],
        (GameKind::Gba, _) => &[
            ("/switch/mgba.nro", "mGBA"),
            ("/switch/mgba/mgba.nro", "mGBA"),
            ("/retroarch/cores/mgba_libretro_libnx.nro", "RetroArch mGBA"),
        ],
        (GameKind::Gbc, LaunchMode::LayeredFs) => &[
            ("/retroarch/cores/gambatte_libretro_libnx.nro", "RetroArch Gambatte"),
            ("/retroarch/cores/sameboy_libretro_libnx.nro", "RetroArch SameBoy"),
            ("/switch/mgba.nro", "mGBA"),
        ],
        (GameKind::Gbc, _) => &[
            ("/switch/mgba.nro", "mGBA"),
            ("/retroarch/cores/gambatte_libretro_libnx.nro", "RetroArch Gambatte"),
            ("/retroarch/cores/sameboy_libretro_libnx.nro", "RetroArch SameBoy"),
        ],
        (GameKind::Nds, LaunchMode::LayeredFs) => &[
            ("/retroarch/cores/melonds_libretro_libnx.nro", "RetroArch melonDS"),
            ("/switch/melonds/melonds-switch2.nro", "melonDS"),
        ],
        (GameKind::Nds, _) => &[
            ("/switch/melonds/melonds-switch2.nro", "melonDS"),
            ("/retroarch/cores/melonds_libretro_libnx.nro", "RetroArch melonDS"),
        ],
        (GameKind::Psp, _) => {
            &[("/switch/ppsspp-nx/PPSSPP-switch2.nro", "PPSSPP"), ("/switch/ppsspp/PPSSPP-switch2.nro", "PPSSPP")]
        }
        (GameKind::GameCube, _) => {
            &[("/switch/dolphin/dolphin-nx2.nro", "Dolphin"), ("/switch/dolphin-nx2.nro", "Dolphin")]
        }
        _ => return None,
    };

    for &(path, label) in candidates {
        if fs.exists(path) {
            return Some((path, label));
        }
    }
    None
}

/// Splices higher `SystemResourceSize` (`0x14`) and `MainThreadStackSize` (`0x1C`) from `game_npdm`
/// into `donor_npdm`'s unsigned `META` header while leaving `ACID` and `ACI0` byte-identical to
/// the donor so kaiHEN's `sameSignedCodeFsPolicy` accepts it.
pub fn splice_donor_npdm(donor_npdm: &[u8], game_npdm: &[u8]) -> Option<Vec<u8>> {
    if donor_npdm.len() < 0x80 || game_npdm.len() < 0x80 {
        return None;
    }
    if &donor_npdm[0..4] != b"META" || &game_npdm[0..4] != b"META" {
        return None;
    }
    let donor_sys_res = u32::from_le_bytes(donor_npdm[0x14..0x18].try_into().ok()?);
    let game_sys_res = u32::from_le_bytes(game_npdm[0x14..0x18].try_into().ok()?);
    let donor_stack = u32::from_le_bytes(donor_npdm[0x1C..0x20].try_into().ok()?);
    let game_stack = u32::from_le_bytes(game_npdm[0x1C..0x20].try_into().ok()?);

    const MAX_SYS_RES: u32 = 0x1FE0_0000;
    const ALIGN_SYS_RES: u32 = 0x20_0000;
    let raw_sys_res = donor_sys_res.max(game_sys_res);
    let merged_sys_res = if raw_sys_res == 0 {
        0
    } else {
        let rem = raw_sys_res % ALIGN_SYS_RES;
        let aligned = if rem == 0 { raw_sys_res } else { raw_sys_res.saturating_add(ALIGN_SYS_RES - rem) };
        aligned.min(MAX_SYS_RES)
    };
    let merged_stack = donor_stack.max(game_stack);

    if merged_sys_res == donor_sys_res && merged_stack == donor_stack {
        return None;
    }

    let mut out = donor_npdm.to_vec();
    out[0x14..0x18].copy_from_slice(&merged_sys_res.to_le_bytes());
    out[0x1C..0x20].copy_from_slice(&merged_stack.to_le_bytes());
    Some(out)
}

pub fn launch_game(
    fs: &dyn PlatformFs,
    sys: &dyn PlatformSys,
    game: &GameEntry,
    donor_tid_hex: &str,
    mode: LaunchMode,
) -> Result<(), String> {
    if game.format == GameFormat::Nro {
        let argv = format!("\"sdmc:{}\"", game.path);
        return sys.launch_homebrew(&game.path, &argv);
    }

    if game.format == GameFormat::Rom {
        let Some((emu_path, _emu_name)) = find_emulator_for_rom(fs, game.kind, mode) else {
            return Err(format!("No emulator .nro found for {} ROM", game.kind.label()));
        };
        let argv = format!("\"sdmc:{emu_path}\" \"sdmc:{}\"", game.path);
        return sys.launch_homebrew(emu_path, &argv);
    }

    if game.format == GameFormat::Nup {
        return Err(String::from("Unpack this .nup first: Kanso starts unpacked game folders"));
    }

    if !fs.is_dir(&format!("{}/exefs", game.path)) {
        return Err(String::from("Game folder needs unpacked exefs/ before LayeredFS launch"));
    }

    if game.format == GameFormat::GameFolder && mode == LaunchMode::DirectNupLoader {
        let Some(loader) = find_kanso_loader(fs) else {
            return Err(String::from("Missing /switch/kanso/kanso-loader.nro for donor-free launch"));
        };
        // A user who comes from another launcher plays on from its save: the loader names the save folder by the
        // program id of main.npdm, so that id is the one looked up.
        let save_tid = crate::save_import::save_title_id(fs, &game.path, game.title_id);
        // The loader looks the pack up by the same program id.
        if game.kind == GameKind::Switch1 && !has_shader_pack(fs, save_tid) {
            return Err(String::from(MISSING_SHADER_PACK));
        }
        if let Some(import) = crate::save_import::import_foreign_save(fs, save_tid)? {
            sys.log(&format!("save: took {} files from {}", import.files, import.from));
        }
        let argv = format!("\"sdmc:{loader}\" \"sdmc:{}\" menu=sdmc:/switch/kanso/kanso.nro", game.path);
        return sys.launch_homebrew(loader, &argv);
    }

    restore_previous(fs)?;

    let donor_tid = match sys.pick_donor_tid(game.title_id, game.kind == GameKind::Switch2) {
        Some(Ok(tid)) => tid,
        Some(Err(err)) => return Err(err),
        None => u64::from_str_radix(donor_tid_hex.trim_start_matches("0x"), 16)
            .map_err(|_| String::from("Invalid donor title ID"))?,
    };
    let donor_folder = format!("{donor_tid:016x}");
    let same_title = (donor_tid & !0xFFF) == (game.title_id & !0xFFF);
    let donor_npdm = if !same_title {
        let cache_path = format!("{DONOR_NPDM_CACHE_DIR}/{donor_folder}.npdm");
        if let Some(bytes) = sys.read_donor_npdm(donor_tid) {
            fs.create_dir_all("/kanso");
            fs.create_dir_all(DONOR_NPDM_CACHE_DIR);
            let _ = fs.write_file(&cache_path, &bytes);
            Some(bytes)
        } else {
            fs.read_file(&cache_path)
        }
    } else {
        None
    };

    let target = format!("{KAIHEN_CONTENTS}/{donor_folder}");

    let mut backed_up_donor = None;
    if fs.is_dir(&target) {
        let backup = format!("{KAIHEN_CONTENTS}/.{donor_folder}.kanso-bak");
        if fs.is_dir(&backup) {
            fs.remove_dir_all(&backup);
        }
        if fs.rename(&target, &backup) {
            backed_up_donor = Some(backup);
        }
    }
    fs.create_dir_all(&target);

    let src_exefs = format!("{}/exefs", game.path);
    let staged_exefs = format!("{target}/exefs");
    let moved_exefs = fs.rename(&src_exefs, &staged_exefs);
    let mut hid_npdm = false;
    if moved_exefs && !same_title {
        let npdm = format!("{staged_exefs}/main.npdm");
        if fs.exists(&npdm) {
            let game_npdm = fs.read_file(&npdm);
            hid_npdm = fs.rename(&npdm, &format!("{staged_exefs}/main.npdm.kanso-game"));
            if hid_npdm {
                if let (Some(d_npdm), Some(g_npdm)) = (&donor_npdm, &game_npdm) {
                    if let Some(spliced) = splice_donor_npdm(d_npdm, g_npdm) {
                        let _ = fs.write_file(&npdm, &spliced);
                    }
                }
            }
        }
    }

    let src_romfs = format!("{}/romfs.bin", game.path);
    let moved_romfs = if fs.exists(&src_romfs) {
        let moved = fs.rename(&src_romfs, &format!("{target}/romfs.bin"));
        if moved {
            fs.write_file(&format!("{target}/romfs.replace"), &[]);
        }
        moved
    } else {
        false
    };

    // Stage enabled game mods and apply enabled ExeFS IPS/IPS32 patches directly to staged NSOs
    // (kaiHEN skips exefs_patches when code files are served from SD card exefs/).
    let mut patched_exefs: Vec<String> = Vec::new();
    let mut added_exefs: Vec<String> = Vec::new();
    let mut moved_romfs_overlay: Option<String> = None;
    if let Some(mods) = &game.mods {
        let enabled_romfs_items = mods
            .items
            .iter()
            .filter(|m| {
                m.enabled && matches!(m.kind, ModItemKind::RomFsFile | ModItemKind::RomFsDir | ModItemKind::ModPack)
            })
            .count();
        let mut enabled_ips: Vec<(String, Vec<u8>)> = Vec::new();
        for item in mods.items.iter().filter(|m| m.enabled) {
            match item.kind {
                ModItemKind::RomFsFile => {
                    if let Some(bytes) = fs.read_file(&item.source_path) {
                        let dst = format!("{target}/romfs/{}", item.rel_path);
                        if let Some((parent, _)) = dst.rsplit_once('/') {
                            fs.create_dir_all(parent);
                        }
                        fs.write_file(&dst, &bytes);
                    }
                }
                ModItemKind::RomFsDir => {
                    if fs.is_dir(&item.source_path) {
                        let dst_romfs = format!("{target}/romfs");
                        if enabled_romfs_items == 1
                            && !fs.exists(&dst_romfs)
                            && fs.rename(&item.source_path, &dst_romfs)
                        {
                            moved_romfs_overlay = Some(item.source_path.clone());
                        } else {
                            copy_dir_recursive(fs, &item.source_path, &dst_romfs);
                        }
                    }
                }
                ModItemKind::ExeFsPatchFile => {
                    if let Some(bytes) = fs.read_file(&item.source_path) {
                        let fname = item.source_path.rsplit('/').next().unwrap_or("patch.ips").to_string();
                        enabled_ips.push((fname, bytes));
                    }
                }
                ModItemKind::ExeFsPatchDir => {
                    collect_ips_recursive(fs, &item.source_path, &mut enabled_ips);
                }
                ModItemKind::ExeFsModule => {
                    if moved_exefs && fs.is_dir(&staged_exefs) {
                        let src_name = item.source_path.rsplit('/').next().unwrap_or("");
                        stage_exefs_module(
                            fs,
                            &item.source_path,
                            src_name,
                            &staged_exefs,
                            &mut patched_exefs,
                            &mut added_exefs,
                        );
                    }
                }
                ModItemKind::ModPack => {
                    let pack_rom = format!("{}/romfs", item.source_path);
                    if fs.is_dir(&pack_rom) {
                        copy_dir_recursive(fs, &pack_rom, &format!("{target}/romfs"));
                    }
                    let pack_ips = format!("{}/exefs_patches", item.source_path);
                    collect_ips_recursive(fs, &pack_ips, &mut enabled_ips);
                    let pack_exefs = format!("{}/exefs", item.source_path);
                    if fs.is_dir(&pack_exefs) {
                        for f in fs.read_dir(&pack_exefs) {
                            if f.is_dir || f.name.starts_with('.') {
                                continue;
                            }
                            let src_file = format!("{pack_exefs}/{}", f.name);
                            let lower = f.name.to_ascii_lowercase();
                            if lower.ends_with(".ips") || lower.ends_with(".ips32") {
                                if let Some(bytes) = fs.read_file(&src_file) {
                                    enabled_ips.push((f.name, bytes));
                                }
                            } else if moved_exefs && fs.is_dir(&staged_exefs) {
                                stage_exefs_module(
                                    fs,
                                    &src_file,
                                    &f.name,
                                    &staged_exefs,
                                    &mut patched_exefs,
                                    &mut added_exefs,
                                );
                            }
                        }
                    }
                }
            }
        }

        if !enabled_ips.is_empty() && moved_exefs && fs.is_dir(&staged_exefs) {
            for e in fs.read_dir(&staged_exefs) {
                if e.is_dir || e.name.starts_with('.') || e.name.starts_with("main.npdm") {
                    continue;
                }
                let nso_path = format!("{staged_exefs}/{}", e.name);
                let Some(hdr) = fs.read_range(&nso_path, 0, 0x60) else {
                    continue;
                };
                let Some(bid) = read_nso_build_id(&hdr) else {
                    continue;
                };
                let matching: Vec<&[u8]> = enabled_ips
                    .iter()
                    .filter(|(fname, _)| ips_name_matches_build_id(fname, &bid))
                    .map(|(_, bytes)| bytes.as_slice())
                    .collect();
                if matching.is_empty() {
                    continue;
                }
                fs.create_dir_all("/kanso");
                fs.create_dir_all(KANSO_ORIG_EXEFS);
                let bak = format!("{KANSO_ORIG_EXEFS}/{}", e.name);
                if fs.exists(&bak) {
                    let _ = fs.remove_file(&bak);
                }
                if !fs.rename(&nso_path, &bak) {
                    let Some(orig_tmp) = fs.read_file(&nso_path) else {
                        continue;
                    };
                    if !fs.write_file(&bak, &orig_tmp) {
                        continue;
                    }
                    let _ = fs.remove_file(&nso_path);
                }
                let Some(orig_bytes) = fs.read_file(&bak) else {
                    let _ = fs.rename(&bak, &nso_path);
                    continue;
                };
                match patch_nso_bytes(orig_bytes, &matching) {
                    Ok(patched) => {
                        if fs.write_file(&nso_path, &patched) {
                            if !patched_exefs.contains(&e.name) {
                                patched_exefs.push(e.name.clone());
                            }
                        } else {
                            let _ = fs.rename(&bak, &nso_path);
                        }
                    }
                    Err(_) => {
                        let _ = fs.rename(&bak, &nso_path);
                    }
                }
            }
        }

        if !enabled_ips.is_empty() {
            fs.create_dir_all(KAIHEN_PATCHES_KANSO);
            for (fname, bytes) in &enabled_ips {
                let dst = format!("{KAIHEN_PATCHES_KANSO}/{fname}");
                fs.write_file(&dst, bytes);
            }
        }
    }

    fs.create_dir_all("/kanso");
    let manifest = LayeredManifest {
        donor_id: donor_folder,
        game_dir: game.path.clone(),
        moved_exefs,
        moved_romfs,
        moved_romfs_overlay,
        hid_npdm,
        backed_up_donor,
        patched_exefs,
        added_exefs,
    };
    fs.write_file(LAYERED_STATE_PATH, manifest.serialize().as_bytes());

    sys.launch_application(donor_tid)
}

fn stage_exefs_module(
    fs: &dyn PlatformFs,
    src_path: &str,
    src_name: &str,
    staged_exefs: &str,
    patched_exefs: &mut Vec<String>,
    added_exefs: &mut Vec<String>,
) {
    if src_name.is_empty() || src_name.starts_with('.') || src_name.eq_ignore_ascii_case("main.npdm") {
        return;
    }
    let is_subsdk =
        src_name.strip_prefix("subsdk").is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit());
    let mut dst_name = String::from(src_name);
    if is_subsdk {
        let exact_dst = format!("{staged_exefs}/{src_name}");
        if !fs.exists(&exact_dst) {
            for slot in 0..=9u8 {
                let candidate = format!("subsdk{slot}");
                if !fs.exists(&format!("{staged_exefs}/{candidate}")) {
                    dst_name = candidate;
                    break;
                }
            }
        }
    }
    let Some(bytes) = fs.read_file(src_path) else {
        return;
    };
    let dst = format!("{staged_exefs}/{dst_name}");
    if fs.exists(&dst) {
        fs.create_dir_all("/kanso");
        fs.create_dir_all(KANSO_ORIG_EXEFS);
        let bak = format!("{KANSO_ORIG_EXEFS}/{dst_name}");
        if fs.exists(&bak) {
            let _ = fs.remove_file(&bak);
        }
        let backed_up = if fs.rename(&dst, &bak) {
            true
        } else if let Some(orig) = fs.read_file(&dst) {
            let ok = fs.write_file(&bak, &orig);
            if ok {
                let _ = fs.remove_file(&dst);
            }
            ok
        } else {
            false
        };
        if backed_up {
            if fs.write_file(&dst, &bytes) {
                if !patched_exefs.contains(&dst_name) {
                    patched_exefs.push(dst_name);
                }
            } else {
                let _ = fs.rename(&bak, &dst);
            }
        }
    } else if fs.write_file(&dst, &bytes) {
        if !added_exefs.contains(&dst_name) {
            added_exefs.push(dst_name);
        }
    }
}

fn collect_ips_recursive(fs: &dyn PlatformFs, dir: &str, out: &mut Vec<(String, Vec<u8>)>) {
    if !fs.is_dir(dir) {
        return;
    }
    for e in fs.read_dir(dir) {
        if e.name.starts_with('.') {
            continue;
        }
        let s = format!("{dir}/{}", e.name);
        if e.is_dir {
            collect_ips_recursive(fs, &s, out);
        } else {
            let l = e.name.to_ascii_lowercase();
            if l.ends_with(".ips") || l.ends_with(".ips32") {
                if let Some(bytes) = fs.read_file(&s) {
                    out.push((e.name, bytes));
                }
            }
        }
    }
}

fn copy_dir_recursive(fs: &dyn PlatformFs, src: &str, dst: &str) {
    fs.create_dir_all(dst);
    let entries: Vec<_> = fs.read_dir(src);
    for e in entries {
        if e.name.starts_with('.') {
            continue;
        }
        let s = format!("{src}/{}", e.name);
        let d = format!("{dst}/{}", e.name);
        if e.is_dir {
            copy_dir_recursive(fs, &s, &d);
        } else if let Some(bytes) = fs.read_file(&s) {
            fs.write_file(&d, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::GameStatus;
    use alloc::vec;

    #[test]
    fn manifest_round_trip() {
        let m = LayeredManifest {
            donor_id: String::from("01007ef00011e000"),
            game_dir: String::from("/games/switch1/Octopath II"),
            moved_exefs: true,
            moved_romfs: true,
            moved_romfs_overlay: Some(String::from("/nx2-flow/01007ef00011e000/mods/romfs")),
            hid_npdm: true,
            backed_up_donor: Some(String::from("/kaihen/contents/.bak")),
            patched_exefs: alloc::vec![String::from("main"), String::from("sdk")],
            added_exefs: alloc::vec![String::from("subsdk1")],
        };
        let s = m.serialize();
        let parsed = LayeredManifest::deserialize(&s).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn disabled_mods_persistence_round_trip() {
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
            fn remove_file(&self, path: &str) -> bool {
                let mut f = self.files.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f.remove(pos);
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        let fs = MemFs { files: RefCell::new(Vec::new()) };
        let tid = "010057d006492000";
        assert!(load_disabled_mods(&fs, tid).is_empty());
        let disabled = alloc::vec![
            String::from("ips:67DACC04.ips"),
            String::from("romfs:Kingship/Content/Paks/Kingship-Switch_P.pak"),
        ];
        assert!(save_disabled_mods(&fs, tid, &disabled));
        assert_eq!(load_disabled_mods(&fs, tid), disabled);
        assert!(save_disabled_mods(&fs, tid, &[]));
        assert!(load_disabled_mods(&fs, tid).is_empty());
        assert!(!fs.exists("/kanso/mods_state/010057d006492000.txt"));
    }

    #[test]
    fn settings_and_default_launcher_round_trip() {
        use core::cell::RefCell;

        struct MemFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl MemFs {
            fn new() -> Self {
                let mut kanso_bin = vec![0u8; 256];
                kanso_bin[0x10..0x14].copy_from_slice(b"NRO0");
                kanso_bin[0x20] = 0x77;
                let mut orig_hb = vec![0u8; 256];
                orig_hb[0x10..0x14].copy_from_slice(b"NRO0");
                orig_hb[0x20] = 0x11;
                Self {
                    files: RefCell::new(alloc::vec![
                        (String::from("/switch/kanso/kanso.nro"), kanso_bin),
                        (String::from("/hbmenu.nro"), orig_hb),
                    ]),
                }
            }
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
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files[pos].1 = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, path: &str) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files.remove(pos);
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                false
            }
            fn rename(&self, from: &str, to: &str) -> bool {
                if let Some(data) = self.read_file(from) {
                    self.write_file(to, &data);
                    self.remove_file(from);
                    return true;
                }
                false
            }
        }

        let fs = MemFs::new();
        assert!(!is_kanso_default_launcher(&fs));
        set_kanso_as_default(&fs).unwrap();
        assert!(is_kanso_default_launcher(&fs));
        assert_eq!(fs.read_file("/hbmenu.nro").unwrap()[0x20], 0x77);
        assert_eq!(fs.read_file("/switch/hbmenu/hbmenu.nro").unwrap()[0x20], 0x11);

        // Simulate updating /switch/kanso/kanso.nro -> sync_default_launcher_if_needed refreshes /hbmenu.nro
        let mut updated = fs.read_file("/switch/kanso/kanso.nro").unwrap();
        updated[0x20] = 0x99;
        fs.write_file("/switch/kanso/kanso.nro", &updated);
        sync_default_launcher_if_needed(&fs);
        assert_eq!(fs.read_file("/hbmenu.nro").unwrap()[0x20], 0x99);

        restore_hbmenu_default(&fs).unwrap();
        assert!(!is_kanso_default_launcher(&fs));
        assert_eq!(fs.read_file("/hbmenu.nro").unwrap()[0x20], 0x11);

        let cfg = KansoSettings {
            default_prompted: true,
            home_mode: HomeMode::CoverFlow,
            sort_order: GameSortOrder::Alphabetical,
            show_fps: true,
            show_log: true,
            delete_after_unpack: false,
            usb_mtp_enabled: false,
            launch_mode: LaunchMode::DirectNupLoader,
        };
        assert!(save_settings(&fs, &cfg));
        assert_eq!(load_settings(&fs), cfg);

        let cfg_layered = KansoSettings { launch_mode: LaunchMode::LayeredFs, ..cfg };
        assert!(save_settings(&fs, &cfg_layered));
        assert_eq!(load_settings(&fs), cfg_layered);
    }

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
    }

    #[test]
    fn play_history_records_most_recent_first_without_duplicates() {
        use core::cell::RefCell;

        struct HistFs(RefCell<Option<Vec<u8>>>);
        impl PlatformFs for HistFs {
            fn exists(&self, path: &str) -> bool {
                path == PLAY_HISTORY_PATH && self.0.borrow().is_some()
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                (path == PLAY_HISTORY_PATH).then(|| self.0.borrow().clone()).flatten()
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                if path == PLAY_HISTORY_PATH {
                    *self.0.borrow_mut() = Some(data.to_vec());
                    true
                } else {
                    false
                }
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, _path: &str) -> bool {
                false
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                false
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        let fs = HistFs(RefCell::new(None));
        assert_eq!(record_play_history(&fs, "0100a3501946e000"), alloc::vec![String::from("0100a3501946e000")]);
        assert_eq!(
            record_play_history(&fs, "0100000011d90000"),
            alloc::vec![String::from("0100000011d90000"), String::from("0100a3501946e000")]
        );
        assert_eq!(
            record_play_history(&fs, "0100A3501946E000"),
            alloc::vec![String::from("0100A3501946E000"), String::from("0100000011d90000")]
        );
        assert_eq!(load_play_history(&fs).len(), 2);
    }

    #[test]
    fn rom_launch_resolves_mgba_and_retroarch_with_quoted_sdmc_argv() {
        use core::cell::RefCell;

        struct RomFs;
        impl PlatformFs for RomFs {
            fn exists(&self, path: &str) -> bool {
                matches!(
                    path,
                    "/switch/mgba.nro"
                        | "/retroarch/cores/gambatte_libretro_libnx.nro"
                        | "/retroarch/cores/melonds_libretro_libnx.nro"
                        | "/switch/melonds/melonds-switch2.nro"
                )
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, _path: &str) -> Option<Vec<u8>> {
                None
            }
            fn write_file(&self, _path: &str, _data: &[u8]) -> bool {
                false
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                false
            }
            fn remove_file(&self, _path: &str) -> bool {
                false
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                false
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }
        struct RecSys {
            launched: RefCell<Option<(String, String)>>,
        }
        impl PlatformSys for RecSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> {
                Ok(())
            }
            fn launch_homebrew(&self, path: &str, argv: &str) -> Result<(), String> {
                *self.launched.borrow_mut() = Some((String::from(path), String::from(argv)));
                Ok(())
            }
            fn request_exit(&self) {}
            fn start_unpack(&self, _b: &str, _u: Option<&str>, _o: &str) -> Result<(), String> {
                Ok(())
            }
            fn poll_unpack(&self) -> Option<crate::platform::UnpackStatus> {
                None
            }
            fn cancel_unpack(&self) {}
        }

        let fs = RomFs;
        let sys = RecSys { launched: RefCell::new(None) };
        let gba = GameEntry {
            id: String::from("gba"),
            title_id: 0,
            title: String::from("Pokemon Unbound"),
            publisher: String::from("Game Boy Advance"),
            version: String::from("v2.1.1.1"),
            kind: GameKind::Gba,
            format: GameFormat::Rom,
            status: GameStatus::Ready,
            path: String::from("/roms/gba/Pokemon Unbound v2.1.1.1.gba"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::new(),
            play_time: String::new(),
        };
        launch_game(&fs, &sys, &gba, "", LaunchMode::Auto).unwrap();
        let (p, argv) = sys.launched.borrow().clone().unwrap();
        assert_eq!(p, "/switch/mgba.nro");
        assert_eq!(argv, "\"sdmc:/switch/mgba.nro\" \"sdmc:/roms/gba/Pokemon Unbound v2.1.1.1.gba\"");
        assert_eq!(
            find_emulator_for_rom(&fs, GameKind::Nds, LaunchMode::Auto),
            Some(("/switch/melonds/melonds-switch2.nro", "melonDS"))
        );
        assert_eq!(
            find_emulator_for_rom(&fs, GameKind::Nds, LaunchMode::LayeredFs),
            Some(("/retroarch/cores/melonds_libretro_libnx.nro", "RetroArch melonDS"))
        );
        assert_eq!(
            find_emulator_for_rom(&fs, GameKind::Nds, LaunchMode::DirectNupLoader),
            Some(("/switch/melonds/melonds-switch2.nro", "melonDS"))
        );
    }

    #[test]
    fn layeredfs_stages_whole_romfs_hides_npdm_and_restores_cleanly() {
        use core::cell::RefCell;

        struct StageFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
            dirs: RefCell<Vec<String>>,
        }
        impl StageFs {
            fn new() -> Self {
                Self {
                    files: RefCell::new(alloc::vec![
                        (String::from("/games/switch1/Hades/exefs/main"), vec![1, 2, 3]),
                        (String::from("/games/switch1/Hades/exefs/main.npdm"), vec![4, 5, 6]),
                        (String::from("/games/switch1/Hades/romfs.bin"), vec![7, 8, 9]),
                    ]),
                    dirs: RefCell::new(alloc::vec![
                        String::from("/games/switch1/Hades"),
                        String::from("/games/switch1/Hades/exefs"),
                    ]),
                }
            }
        }
        impl PlatformFs for StageFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path) || self.is_dir(path)
            }
            fn is_dir(&self, path: &str) -> bool {
                self.dirs.borrow().iter().any(|d| d == path)
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files[pos].1 = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, path: &str) -> bool {
                let mut dirs = self.dirs.borrow_mut();
                if !dirs.iter().any(|d| d == path) {
                    dirs.push(String::from(path));
                }
                true
            }
            fn remove_file(&self, path: &str) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files.remove(pos);
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, path: &str) -> bool {
                self.dirs.borrow_mut().retain(|d| d != path && !d.starts_with(&format!("{path}/")));
                self.files.borrow_mut().retain(|(p, _)| !p.starts_with(&format!("{path}/")));
                true
            }
            fn rename(&self, from: &str, to: &str) -> bool {
                let is_d = self.is_dir(from);
                if is_d {
                    let prefix = format!("{from}/");
                    let mut dirs = self.dirs.borrow_mut();
                    for d in dirs.iter_mut() {
                        if d == from {
                            *d = String::from(to);
                        } else if d.starts_with(&prefix) {
                            *d = format!("{to}/{}", &d[prefix.len()..]);
                        }
                    }
                    let mut files = self.files.borrow_mut();
                    for (p, _) in files.iter_mut() {
                        if p.starts_with(&prefix) {
                            *p = format!("{to}/{}", &p[prefix.len()..]);
                        }
                    }
                    return true;
                }
                if let Some(data) = self.read_file(from) {
                    self.write_file(to, &data);
                    self.remove_file(from);
                    return true;
                }
                false
            }
        }
        struct MockSys {
            launched: RefCell<Option<u64>>,
        }
        impl PlatformSys for MockSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, title_id: u64) -> Result<(), String> {
                *self.launched.borrow_mut() = Some(title_id);
                Ok(())
            }
            fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_exit(&self) {}
            fn pick_donor_tid(&self, _game_tid: u64, _is_switch2: bool) -> Option<Result<u64, String>> {
                Some(Ok(0x0100000000010000))
            }
        }

        let fs = StageFs::new();
        let sys = MockSys { launched: RefCell::new(None) };
        let hades = GameEntry {
            id: String::from("0100535012974000"),
            title_id: 0x0100535012974000,
            title: String::from("Hades"),
            publisher: String::from("Supergiant Games"),
            version: String::from("1.0.38290"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/Hades"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::new(),
            play_time: String::new(),
        };

        launch_game(&fs, &sys, &hades, "0400c3f00006e000", LaunchMode::Auto).unwrap();
        assert_eq!(*sys.launched.borrow(), Some(0x0100000000010000));
        assert!(fs.exists("/kaihen/contents/0100000000010000/romfs.bin"));
        assert!(fs.exists("/kaihen/contents/0100000000010000/romfs.replace"));
        assert!(!fs.exists("/kaihen/contents/0100000000010000/romfs.whole"));
        assert!(fs.exists("/kaihen/contents/0100000000010000/exefs/main.npdm.kanso-game"));
        assert!(!fs.exists("/kaihen/contents/0100000000010000/exefs/main.npdm"));

        assert!(restore_previous(&fs).unwrap());
        assert!(fs.exists("/games/switch1/Hades/exefs/main.npdm"));
        assert!(!fs.exists("/games/switch1/Hades/exefs/main.npdm.kanso-game"));
        assert!(fs.exists("/games/switch1/Hades/romfs.bin"));
        assert!(!fs.exists("/kaihen/contents/0100000000010000/romfs.replace"));
    }

    #[test]
    fn launch_patches_staged_nso_non_destructively_and_skips_disabled_mods() {
        use crate::library::{ModInfo, ModItem};
        use core::cell::RefCell;

        // Build minimal uncompressed NSO0 with Build ID 67DACC0400...
        let mut nso = vec![0u8; 0x130];
        nso[0..4].copy_from_slice(b"NSO0");
        nso[0x10..0x14].copy_from_slice(&0x100u32.to_le_bytes()); // text file_off
        nso[0x18..0x1C].copy_from_slice(&0x10u32.to_le_bytes()); // text size
        nso[0x20..0x24].copy_from_slice(&0x110u32.to_le_bytes()); // ro file_off
        nso[0x24..0x28].copy_from_slice(&0x10u32.to_le_bytes()); // ro mem_off
        nso[0x28..0x2C].copy_from_slice(&0x10u32.to_le_bytes()); // ro size
        nso[0x30..0x34].copy_from_slice(&0x120u32.to_le_bytes()); // data file_off
        nso[0x34..0x38].copy_from_slice(&0x20u32.to_le_bytes()); // data mem_off
        nso[0x38..0x3C].copy_from_slice(&0x10u32.to_le_bytes()); // data size
        nso[0x40..0x44].copy_from_slice(&[0x67, 0xDA, 0xCC, 0x04]);
        nso[0x60..0x64].copy_from_slice(&0x10u32.to_le_bytes());
        nso[0x64..0x68].copy_from_slice(&0x10u32.to_le_bytes());
        nso[0x68..0x6C].copy_from_slice(&0x10u32.to_le_bytes());
        nso[0x100..0x110].fill(0xAA);

        let mut ips = Vec::new();
        ips.extend_from_slice(b"IPS32");
        ips.extend_from_slice(&0x104u32.to_be_bytes());
        ips.extend_from_slice(&4u16.to_be_bytes());
        ips.extend_from_slice(&[0xC0, 0x03, 0x5F, 0xD6]);
        ips.extend_from_slice(b"EEOF");

        struct PatchFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
            dirs: RefCell<Vec<String>>,
        }
        impl PatchFs {
            fn parent_dirs(files: &[(String, Vec<u8>)], dirs: &mut Vec<String>) {
                for (p, _) in files {
                    if let Some((d, _)) = p.rsplit_once('/') {
                        let mut cur = String::new();
                        for part in d.split('/').filter(|x| !x.is_empty()) {
                            cur.push('/');
                            cur.push_str(part);
                            if !dirs.contains(&cur) {
                                dirs.push(cur.clone());
                            }
                        }
                    }
                }
            }
        }
        impl PlatformFs for PatchFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path) || self.is_dir(path)
            }
            fn is_dir(&self, path: &str) -> bool {
                self.dirs.borrow().iter().any(|d| d == path)
            }
            fn read_dir(&self, path: &str) -> Vec<crate::platform::DirEntry> {
                let prefix = format!("{path}/");
                let mut out = Vec::new();
                for (p, data) in self.files.borrow().iter() {
                    if let Some(rest) = p.strip_prefix(&prefix) {
                        if !rest.contains('/') && !rest.is_empty() {
                            out.push(crate::platform::DirEntry {
                                name: String::from(rest),
                                is_dir: false,
                                size: data.len() as u64,
                            });
                        }
                    }
                }
                out
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files[pos].1 = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, path: &str) -> bool {
                let mut dirs = self.dirs.borrow_mut();
                if !dirs.iter().any(|d| d == path) {
                    dirs.push(String::from(path));
                }
                true
            }
            fn remove_file(&self, path: &str) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files.remove(pos);
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, path: &str) -> bool {
                self.dirs.borrow_mut().retain(|d| d != path && !d.starts_with(&format!("{path}/")));
                self.files.borrow_mut().retain(|(p, _)| !p.starts_with(&format!("{path}/")));
                true
            }
            fn rename(&self, from: &str, to: &str) -> bool {
                if self.is_dir(from) {
                    let prefix = format!("{from}/");
                    let mut dirs = self.dirs.borrow_mut();
                    for d in dirs.iter_mut() {
                        if d == from {
                            *d = String::from(to);
                        } else if d.starts_with(&prefix) {
                            *d = format!("{to}/{}", &d[prefix.len()..]);
                        }
                    }
                    let mut files = self.files.borrow_mut();
                    for (p, _) in files.iter_mut() {
                        if p.starts_with(&prefix) {
                            *p = format!("{to}/{}", &p[prefix.len()..]);
                        }
                    }
                    return true;
                }
                if let Some(data) = self.read_file(from) {
                    self.write_file(to, &data);
                    self.remove_file(from);
                    return true;
                }
                false
            }
        }

        struct MockSys;
        impl PlatformSys for MockSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> {
                Ok(())
            }
            fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_exit(&self) {}
            fn pick_donor_tid(&self, _tid: u64, _s2: bool) -> Option<Result<u64, String>> {
                Some(Ok(0x0100000000010000))
            }
        }

        let files = alloc::vec![
            (String::from("/games/switch1/Octopath/exefs/main"), nso.clone()),
            (String::from("/games/switch1/Octopath/exefs/main.npdm"), vec![1, 2, 3]),
            (String::from("/games/switch1/Octopath/romfs.bin"), vec![9, 9]),
            (String::from("/nx2-flow/010057d006492000/mods/romfs/Kingship/Content/Paks/Disabled_P.pak"), vec![0xDE]),
            (String::from("/nx2-flow/010057d006492000/mods/romfs/Kingship/Content/Paks/Enabled_P.pak"), vec![0xEE]),
            (String::from("/nx2-flow/010057d006492000/exefs_patches/67DACC04.ips"), ips),
        ];
        let mut dirs = Vec::new();
        PatchFs::parent_dirs(&files, &mut dirs);
        let fs = PatchFs { files: RefCell::new(files), dirs: RefCell::new(dirs) };

        let entry = GameEntry {
            id: String::from("ot1"),
            title_id: 0x010057D006492000,
            title: String::from("Octopath Traveler"),
            publisher: String::from("Square Enix"),
            version: String::from("1.0.5"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/Octopath"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/nx2-flow/010057d006492000"),
                romfs_files: 2,
                exefs_patches: 1,
                items: alloc::vec![
                    ModItem {
                        id: String::from("romfs:Enabled_P.pak"),
                        name: String::from("Enabled_P.pak"),
                        subtitle: String::new(),
                        kind: ModItemKind::RomFsFile,
                        source_path: String::from(
                            "/nx2-flow/010057d006492000/mods/romfs/Kingship/Content/Paks/Enabled_P.pak"
                        ),
                        rel_path: String::from("Kingship/Content/Paks/Enabled_P.pak"),
                        enabled: true,
                    },
                    ModItem {
                        id: String::from("romfs:Disabled_P.pak"),
                        name: String::from("Disabled_P.pak"),
                        subtitle: String::new(),
                        kind: ModItemKind::RomFsFile,
                        source_path: String::from(
                            "/nx2-flow/010057d006492000/mods/romfs/Kingship/Content/Paks/Disabled_P.pak"
                        ),
                        rel_path: String::from("Kingship/Content/Paks/Disabled_P.pak"),
                        enabled: false,
                    },
                    ModItem {
                        id: String::from("ips:67DACC04.ips"),
                        name: String::from("main ExeFS Patch"),
                        subtitle: String::new(),
                        kind: ModItemKind::ExeFsPatchFile,
                        source_path: String::from("/nx2-flow/010057d006492000/exefs_patches/67DACC04.ips"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                ],
            }),
            last_played: String::new(),
            play_time: String::new(),
        };

        launch_game(&fs, &MockSys, &entry, "", LaunchMode::Auto).unwrap();
        // Enabled RomFS copied, disabled skipped
        assert!(fs.exists("/kaihen/contents/0100000000010000/romfs/Kingship/Content/Paks/Enabled_P.pak"));
        assert!(!fs.exists("/kaihen/contents/0100000000010000/romfs/Kingship/Content/Paks/Disabled_P.pak"));
        // Staged main NSO directly patched, original backed up
        let staged_main = fs.read_file("/kaihen/contents/0100000000010000/exefs/main").unwrap();
        assert_eq!(&staged_main[0x104..0x108], &[0xC0, 0x03, 0x5F, 0xD6]);
        assert!(fs.exists("/kanso/orig_exefs/main"));

        // Restore brings exact unpatched original main back into game folder
        assert!(restore_previous(&fs).unwrap());
        let restored_main = fs.read_file("/games/switch1/Octopath/exefs/main").unwrap();
        assert_eq!(restored_main, nso);
        assert!(!fs.exists("/kanso/orig_exefs/main"));
    }

    #[test]
    fn subsdk9_auto_renumbers_to_lowest_free_slot_and_cleans_up_on_restore() {
        use crate::library::{ModInfo, ModItem};
        use core::cell::RefCell;

        struct SubsdkFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
            dirs: RefCell<Vec<String>>,
        }
        impl SubsdkFs {
            fn new(files: Vec<(String, Vec<u8>)>) -> Self {
                let mut dirs = Vec::new();
                for (p, _) in &files {
                    if let Some((d, _)) = p.rsplit_once('/') {
                        let mut cur = String::new();
                        for part in d.split('/').filter(|x| !x.is_empty()) {
                            cur.push('/');
                            cur.push_str(part);
                            if !dirs.contains(&cur) {
                                dirs.push(cur.clone());
                            }
                        }
                    }
                }
                Self { files: RefCell::new(files), dirs: RefCell::new(dirs) }
            }
        }
        impl PlatformFs for SubsdkFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path) || self.is_dir(path)
            }
            fn is_dir(&self, path: &str) -> bool {
                self.dirs.borrow().iter().any(|d| d == path)
            }
            fn read_dir(&self, path: &str) -> Vec<crate::platform::DirEntry> {
                let prefix = format!("{path}/");
                let mut out = Vec::new();
                for (p, data) in self.files.borrow().iter() {
                    if let Some(rest) = p.strip_prefix(&prefix) {
                        if !rest.contains('/') && !rest.is_empty() {
                            out.push(crate::platform::DirEntry {
                                name: String::from(rest),
                                is_dir: false,
                                size: data.len() as u64,
                            });
                        }
                    }
                }
                out
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files[pos].1 = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, path: &str) -> bool {
                let mut dirs = self.dirs.borrow_mut();
                if !dirs.iter().any(|d| d == path) {
                    dirs.push(String::from(path));
                }
                true
            }
            fn remove_file(&self, path: &str) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files.remove(pos);
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, path: &str) -> bool {
                self.dirs.borrow_mut().retain(|d| d != path && !d.starts_with(&format!("{path}/")));
                self.files.borrow_mut().retain(|(p, _)| !p.starts_with(&format!("{path}/")));
                true
            }
            fn rename(&self, from: &str, to: &str) -> bool {
                if self.is_dir(from) {
                    let prefix = format!("{from}/");
                    let mut dirs = self.dirs.borrow_mut();
                    for d in dirs.iter_mut() {
                        if d == from {
                            *d = String::from(to);
                        } else if d.starts_with(&prefix) {
                            *d = format!("{to}/{}", &d[prefix.len()..]);
                        }
                    }
                    let mut files = self.files.borrow_mut();
                    for (p, _) in files.iter_mut() {
                        if p.starts_with(&prefix) {
                            *p = format!("{to}/{}", &p[prefix.len()..]);
                        }
                    }
                    return true;
                }
                if let Some(data) = self.read_file(from) {
                    self.write_file(to, &data);
                    self.remove_file(from);
                    return true;
                }
                false
            }
        }
        struct MockSys;
        impl PlatformSys for MockSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> {
                Ok(())
            }
            fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_exit(&self) {}
            fn pick_donor_tid(&self, _tid: u64, _s2: bool) -> Option<Result<u64, String>> {
                Some(Ok(0x0100000000010000))
            }
        }

        let fs = SubsdkFs::new(alloc::vec![
            (String::from("/games/switch1/BD/exefs/main"), vec![1]),
            (String::from("/games/switch1/BD/exefs/subsdk0"), vec![2]),
            (String::from("/games/switch1/BD/exefs/main.npdm"), vec![3]),
            (String::from("/kanso/0100000011d90000/exefs/subsdk9"), vec![9, 9, 9]),
        ]);
        let bd = GameEntry {
            id: String::from("bd"),
            title_id: 0x0100000011D90000,
            title: String::from("Pokemon Brilliant Diamond"),
            publisher: String::from("Nintendo"),
            version: String::from("1.3.0"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/BD"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/kanso/0100000011d90000"),
                romfs_files: 0,
                exefs_patches: 1,
                items: alloc::vec![ModItem {
                    id: String::from("exefs_mod:subsdk9"),
                    name: String::from("subsdk9"),
                    subtitle: String::new(),
                    kind: ModItemKind::ExeFsModule,
                    source_path: String::from("/kanso/0100000011d90000/exefs/subsdk9"),
                    rel_path: String::new(),
                    enabled: true,
                }],
            }),
            last_played: String::new(),
            play_time: String::new(),
        };

        launch_game(&fs, &MockSys, &bd, "", LaunchMode::Auto).unwrap();
        // subsdk0 is taken -> subsdk9 lands cleanly in subsdk1
        assert_eq!(fs.read_file("/kaihen/contents/0100000000010000/exefs/subsdk1").as_deref(), Some(&[9, 9, 9][..]));
        assert!(!fs.exists("/kaihen/contents/0100000000010000/exefs/subsdk9"));

        assert!(restore_previous(&fs).unwrap());
        assert!(!fs.exists("/games/switch1/BD/exefs/subsdk1"));
        assert!(fs.exists("/games/switch1/BD/exefs/subsdk0"));
    }

    #[test]
    fn multiple_ips_mods_for_same_build_id_both_apply() {
        use crate::library::{ModInfo, ModItem};
        use core::cell::RefCell;

        struct MultiIpsFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
            dirs: RefCell<Vec<String>>,
        }
        impl MultiIpsFs {
            fn new(files: Vec<(String, Vec<u8>)>) -> Self {
                let mut dirs = Vec::new();
                for (p, _) in &files {
                    if let Some((d, _)) = p.rsplit_once('/') {
                        let mut cur = String::new();
                        for part in d.split('/').filter(|x| !x.is_empty()) {
                            cur.push('/');
                            cur.push_str(part);
                            if !dirs.contains(&cur) {
                                dirs.push(cur.clone());
                            }
                        }
                    }
                }
                Self { files: RefCell::new(files), dirs: RefCell::new(dirs) }
            }
        }
        impl PlatformFs for MultiIpsFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path) || self.is_dir(path)
            }
            fn is_dir(&self, path: &str) -> bool {
                self.dirs.borrow().iter().any(|d| d == path)
            }
            fn read_dir(&self, path: &str) -> Vec<crate::platform::DirEntry> {
                let prefix = format!("{path}/");
                let mut out = Vec::new();
                for (p, data) in self.files.borrow().iter() {
                    if let Some(rest) = p.strip_prefix(&prefix) {
                        if !rest.contains('/') && !rest.is_empty() {
                            out.push(crate::platform::DirEntry {
                                name: String::from(rest),
                                is_dir: false,
                                size: data.len() as u64,
                            });
                        }
                    }
                }
                for d in self.dirs.borrow().iter() {
                    if let Some(rest) = d.strip_prefix(&prefix) {
                        if !rest.contains('/') && !rest.is_empty() {
                            out.push(crate::platform::DirEntry { name: String::from(rest), is_dir: true, size: 0 });
                        }
                    }
                }
                out
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files[pos].1 = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, path: &str) -> bool {
                let mut dirs = self.dirs.borrow_mut();
                if !dirs.iter().any(|d| d == path) {
                    dirs.push(String::from(path));
                }
                true
            }
            fn remove_file(&self, path: &str) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files.remove(pos);
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, path: &str) -> bool {
                self.dirs.borrow_mut().retain(|d| d != path && !d.starts_with(&format!("{path}/")));
                self.files.borrow_mut().retain(|(p, _)| !p.starts_with(&format!("{path}/")));
                true
            }
            fn rename(&self, from: &str, to: &str) -> bool {
                if self.is_dir(from) {
                    let prefix = format!("{from}/");
                    let mut dirs = self.dirs.borrow_mut();
                    for d in dirs.iter_mut() {
                        if d == from {
                            *d = String::from(to);
                        } else if d.starts_with(&prefix) {
                            *d = format!("{to}/{}", &d[prefix.len()..]);
                        }
                    }
                    let mut files = self.files.borrow_mut();
                    for (p, _) in files.iter_mut() {
                        if p.starts_with(&prefix) {
                            *p = format!("{to}/{}", &p[prefix.len()..]);
                        }
                    }
                    return true;
                }
                if let Some(data) = self.read_file(from) {
                    self.write_file(to, &data);
                    self.remove_file(from);
                    return true;
                }
                false
            }
        }
        struct MockSys;
        impl PlatformSys for MockSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> {
                Ok(())
            }
            fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_exit(&self) {}
            fn pick_donor_tid(&self, _tid: u64, _s2: bool) -> Option<Result<u64, String>> {
                Some(Ok(0x0100000000010000))
            }
        }

        let mut sdk = vec![0u8; 0x130];
        sdk[0..4].copy_from_slice(b"NSO0");
        sdk[0x10..0x14].copy_from_slice(&0x100u32.to_le_bytes());
        sdk[0x18..0x1C].copy_from_slice(&0x10u32.to_le_bytes());
        sdk[0x20..0x24].copy_from_slice(&0x110u32.to_le_bytes());
        sdk[0x24..0x28].copy_from_slice(&0x10u32.to_le_bytes());
        sdk[0x28..0x2C].copy_from_slice(&0x10u32.to_le_bytes());
        sdk[0x30..0x34].copy_from_slice(&0x120u32.to_le_bytes());
        sdk[0x34..0x38].copy_from_slice(&0x20u32.to_le_bytes());
        sdk[0x38..0x3C].copy_from_slice(&0x10u32.to_le_bytes());
        sdk[0x40..0x44].copy_from_slice(&[0xAE, 0x34, 0xE7, 0x5D]);
        sdk[0x60..0x64].copy_from_slice(&0x10u32.to_le_bytes());
        sdk[0x64..0x68].copy_from_slice(&0x10u32.to_le_bytes());
        sdk[0x68..0x6C].copy_from_slice(&0x10u32.to_le_bytes());
        sdk[0x100..0x110].fill(0xAA);

        let mut ips1 = Vec::new();
        ips1.extend_from_slice(b"IPS32");
        ips1.extend_from_slice(&0x102u32.to_be_bytes());
        ips1.extend_from_slice(&2u16.to_be_bytes());
        ips1.extend_from_slice(&[0x11, 0x22]);
        ips1.extend_from_slice(b"EEOF");

        let mut ips2 = Vec::new();
        ips2.extend_from_slice(b"IPS32");
        ips2.extend_from_slice(&0x108u32.to_be_bytes());
        ips2.extend_from_slice(&4u16.to_be_bytes());
        ips2.extend_from_slice(&[0x20, 0x00, 0x80, 0x52]);
        ips2.extend_from_slice(b"EEOF");

        let fs = MultiIpsFs::new(alloc::vec![
            (String::from("/games/switch1/OT/exefs/sdk"), sdk),
            (String::from("/games/switch1/OT/exefs/main.npdm"), vec![1]),
            (String::from("/nx2-flow/010057d006492000/exefs_patches/AE34E75D.ips"), ips1),
            (String::from("/nx2-flow/010057d006492000/exefs_patches/1080p_Handheld_UI/AE34E75D.ips"), ips2),
        ]);
        let entry = GameEntry {
            id: String::from("ot"),
            title_id: 0x010057D006492000,
            title: String::from("Octopath"),
            publisher: String::from("SE"),
            version: String::from("1.0"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/OT"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/nx2-flow/010057d006492000"),
                romfs_files: 0,
                exefs_patches: 2,
                items: alloc::vec![
                    ModItem {
                        id: String::from("ips:AE34E75D.ips"),
                        name: String::from("60 Hz"),
                        subtitle: String::new(),
                        kind: ModItemKind::ExeFsPatchFile,
                        source_path: String::from("/nx2-flow/010057d006492000/exefs_patches/AE34E75D.ips"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                    ModItem {
                        id: String::from("ipsdir:1080p_Handheld_UI"),
                        name: String::from("1080p Handheld UI"),
                        subtitle: String::new(),
                        kind: ModItemKind::ExeFsPatchDir,
                        source_path: String::from("/nx2-flow/010057d006492000/exefs_patches/1080p_Handheld_UI"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                ],
            }),
            last_played: String::new(),
            play_time: String::new(),
        };

        launch_game(&fs, &MockSys, &entry, "", LaunchMode::Auto).unwrap();
        let staged_sdk = fs.read_file("/kaihen/contents/0100000000010000/exefs/sdk").unwrap();
        assert_eq!(&staged_sdk[0x102..0x104], &[0x11, 0x22]);
        assert_eq!(&staged_sdk[0x108..0x10C], &[0x20, 0x00, 0x80, 0x52]);
    }

    #[test]
    fn romfs_dir_moves_via_rename_and_restores_cleanly() {
        use crate::library::{ModInfo, ModItem};
        use core::cell::RefCell;

        struct MoveFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
            dirs: RefCell<Vec<String>>,
        }
        impl MoveFs {
            fn new(files: Vec<(String, Vec<u8>)>) -> Self {
                let mut dirs = Vec::new();
                for (p, _) in &files {
                    if let Some((d, _)) = p.rsplit_once('/') {
                        let mut cur = String::new();
                        for part in d.split('/').filter(|x| !x.is_empty()) {
                            cur.push('/');
                            cur.push_str(part);
                            if !dirs.contains(&cur) {
                                dirs.push(cur.clone());
                            }
                        }
                    }
                }
                Self { files: RefCell::new(files), dirs: RefCell::new(dirs) }
            }
        }
        impl PlatformFs for MoveFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path) || self.is_dir(path)
            }
            fn is_dir(&self, path: &str) -> bool {
                self.dirs.borrow().iter().any(|d| d == path)
            }
            fn read_dir(&self, path: &str) -> Vec<crate::platform::DirEntry> {
                let prefix = format!("{path}/");
                let mut out = Vec::new();
                for (p, data) in self.files.borrow().iter() {
                    if let Some(rest) = p.strip_prefix(&prefix) {
                        if !rest.contains('/') && !rest.is_empty() {
                            out.push(crate::platform::DirEntry {
                                name: String::from(rest),
                                is_dir: false,
                                size: data.len() as u64,
                            });
                        }
                    }
                }
                out
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files[pos].1 = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, path: &str) -> bool {
                let mut dirs = self.dirs.borrow_mut();
                if !dirs.iter().any(|d| d == path) {
                    dirs.push(String::from(path));
                }
                true
            }
            fn remove_file(&self, path: &str) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|(p, _)| p == path) {
                    files.remove(pos);
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, path: &str) -> bool {
                self.dirs.borrow_mut().retain(|d| d != path && !d.starts_with(&format!("{path}/")));
                self.files.borrow_mut().retain(|(p, _)| !p.starts_with(&format!("{path}/")));
                true
            }
            fn rename(&self, from: &str, to: &str) -> bool {
                if self.is_dir(from) {
                    let prefix = format!("{from}/");
                    let mut dirs = self.dirs.borrow_mut();
                    for d in dirs.iter_mut() {
                        if d == from {
                            *d = String::from(to);
                        } else if d.starts_with(&prefix) {
                            *d = format!("{to}/{}", &d[prefix.len()..]);
                        }
                    }
                    let mut files = self.files.borrow_mut();
                    for (p, _) in files.iter_mut() {
                        if p.starts_with(&prefix) {
                            *p = format!("{to}/{}", &p[prefix.len()..]);
                        }
                    }
                    return true;
                }
                if let Some(data) = self.read_file(from) {
                    self.write_file(to, &data);
                    self.remove_file(from);
                    return true;
                }
                false
            }
        }
        struct MockSys;
        impl PlatformSys for MockSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> {
                Ok(())
            }
            fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_exit(&self) {}
            fn pick_donor_tid(&self, _tid: u64, _s2: bool) -> Option<Result<u64, String>> {
                Some(Ok(0x0100000000010000))
            }
        }

        let overlay_file = "/nx2-flow/0100000011d90000/mods/romfs/Data/globalgamemanagers";
        let staged_file = "/kaihen/contents/0100000000010000/romfs/Data/globalgamemanagers";
        let fs = MoveFs::new(alloc::vec![
            (String::from("/games/switch1/BD/exefs/main"), vec![1]),
            (String::from("/games/switch1/BD/exefs/main.npdm"), vec![2]),
            (String::from(overlay_file), vec![7, 8, 9]),
        ]);
        let entry = GameEntry {
            id: String::from("bd"),
            title_id: 0x0100000011D90000,
            title: String::from("Pokemon Brilliant Diamond"),
            publisher: String::from("Nintendo"),
            version: String::from("1.3.0"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/BD"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/nx2-flow/0100000011d90000"),
                romfs_files: 9,
                exefs_patches: 0,
                items: alloc::vec![ModItem {
                    id: String::from("romfs:all"),
                    name: String::from("Luminescent Platinum"),
                    subtitle: String::new(),
                    kind: ModItemKind::RomFsDir,
                    source_path: String::from("/nx2-flow/0100000011d90000/mods/romfs"),
                    rel_path: String::new(),
                    enabled: true,
                }],
            }),
            last_played: String::new(),
            play_time: String::new(),
        };

        launch_game(&fs, &MockSys, &entry, "", LaunchMode::Auto).unwrap();
        assert_eq!(fs.read_file(staged_file).as_deref(), Some(&[7, 8, 9][..]));
        assert!(!fs.exists("/nx2-flow/0100000011d90000/mods/romfs"));

        assert!(restore_previous(&fs).unwrap());
        assert_eq!(fs.read_file(overlay_file).as_deref(), Some(&[7, 8, 9][..]));
        assert!(!fs.exists("/kaihen/contents/0100000000010000/romfs"));
    }

    fn make_test_npdm(sys_res: u32, stack: u32, flags: u8, sig_seed: u8) -> Vec<u8> {
        let mut buf = vec![0u8; 0x100];
        buf[0..4].copy_from_slice(b"META");
        buf[0x0C] = flags;
        buf[0x14..0x18].copy_from_slice(&sys_res.to_le_bytes());
        buf[0x1C..0x20].copy_from_slice(&stack.to_le_bytes());
        buf[0x70..0x74].copy_from_slice(&0x80u32.to_le_bytes());
        buf[0x74..0x78].copy_from_slice(&0x40u32.to_le_bytes());
        buf[0x78..0x7C].copy_from_slice(&0xC0u32.to_le_bytes());
        buf[0x7C..0x80].copy_from_slice(&0x40u32.to_le_bytes());
        for i in 0x80..0x100 {
            buf[i] = sig_seed.wrapping_add(i as u8);
        }
        buf
    }

    #[test]
    fn splice_donor_npdm_merges_sys_res_and_stack_preserving_acid_aci() {
        let donor = make_test_npdm(0, 0x10_0000, 0x07, 0x10);
        let game = make_test_npdm(0x0500_0000, 0x4_0000, 0x37, 0x90);

        let spliced = splice_donor_npdm(&donor, &game).expect("should splice 80 MiB sys_res");
        assert_eq!(&spliced[0..4], b"META");
        assert_eq!(spliced[0x0C], 0x07); // donor flags preserved
        assert_eq!(u32::from_le_bytes(spliced[0x14..0x18].try_into().unwrap()), 0x0500_0000);
        assert_eq!(u32::from_le_bytes(spliced[0x1C..0x20].try_into().unwrap()), 0x10_0000);
        assert_eq!(&spliced[0x80..0x100], &donor[0x80..0x100]);

        // Unaligned game sys_res rounds up to 2 MiB boundary and smaller game values return None
        let game_unaligned = make_test_npdm(0x0010_0001, 0x4_0000, 0x37, 0x90);
        let spliced_align = splice_donor_npdm(&donor, &game_unaligned).unwrap();
        assert_eq!(u32::from_le_bytes(spliced_align[0x14..0x18].try_into().unwrap()), 0x0020_0000);

        let smaller_game = make_test_npdm(0, 0x4_0000, 0x37, 0x90);
        assert!(splice_donor_npdm(&donor, &smaller_game).is_none());
    }

    #[test]
    fn launch_and_restore_splices_donor_npdm_and_restores_original_game_npdm() {
        use core::cell::RefCell;

        struct SpliceFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
            dirs: RefCell<Vec<String>>,
        }
        impl SpliceFs {
            fn new(files: Vec<(String, Vec<u8>)>) -> Self {
                let mut dirs = Vec::new();
                for (p, _) in &files {
                    if let Some((d, _)) = p.rsplit_once('/') {
                        let mut cur = String::new();
                        for part in d.split('/').filter(|x| !x.is_empty()) {
                            cur.push('/');
                            cur.push_str(part);
                            if !dirs.contains(&cur) {
                                dirs.push(cur.clone());
                            }
                        }
                    }
                }
                Self { files: RefCell::new(files), dirs: RefCell::new(dirs) }
            }
        }
        impl PlatformFs for SpliceFs {
            fn exists(&self, path: &str) -> bool {
                self.is_dir(path) || self.files.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, path: &str) -> bool {
                self.dirs.borrow().iter().any(|d| d == path)
            }
            fn read_dir(&self, path: &str) -> Vec<crate::platform::DirEntry> {
                let mut out = Vec::new();
                let prefix = format!("{path}/");
                for d in self.dirs.borrow().iter() {
                    if let Some(rest) = d.strip_prefix(&prefix) {
                        if !rest.is_empty() && !rest.contains('/') {
                            out.push(crate::platform::DirEntry { name: String::from(rest), is_dir: true, size: 0 });
                        }
                    }
                }
                for (p, data) in self.files.borrow().iter() {
                    if let Some(rest) = p.strip_prefix(&prefix) {
                        if !rest.is_empty() && !rest.contains('/') {
                            out.push(crate::platform::DirEntry {
                                name: String::from(rest),
                                is_dir: false,
                                size: data.len() as u64,
                            });
                        }
                    }
                }
                out
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some((_, existing)) = files.iter_mut().find(|(p, _)| p == path) {
                    *existing = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, path: &str) -> bool {
                let mut dirs = self.dirs.borrow_mut();
                let mut cur = String::new();
                for part in path.split('/').filter(|x| !x.is_empty()) {
                    cur.push('/');
                    cur.push_str(part);
                    if !dirs.contains(&cur) {
                        dirs.push(cur.clone());
                    }
                }
                true
            }
            fn remove_file(&self, path: &str) -> bool {
                let mut files = self.files.borrow_mut();
                let before = files.len();
                files.retain(|(p, _)| p != path);
                files.len() != before
            }
            fn remove_dir_all(&self, path: &str) -> bool {
                let prefix = format!("{path}/");
                self.dirs.borrow_mut().retain(|d| d != path && !d.starts_with(&prefix));
                self.files.borrow_mut().retain(|(p, _)| !p.starts_with(&prefix));
                true
            }
            fn rename(&self, from: &str, to: &str) -> bool {
                if self.is_dir(from) {
                    if self.exists(to) {
                        return false;
                    }
                    let prefix = format!("{from}/");
                    for d in self.dirs.borrow_mut().iter_mut() {
                        if d == from {
                            *d = String::from(to);
                        } else if d.starts_with(&prefix) {
                            *d = format!("{to}/{}", &d[prefix.len()..]);
                        }
                    }
                    for (p, _) in self.files.borrow_mut().iter_mut() {
                        if p.starts_with(&prefix) {
                            *p = format!("{to}/{}", &p[prefix.len()..]);
                        }
                    }
                    return true;
                }
                if self.exists(to) {
                    return false;
                }
                if let Some(data) = self.read_file(from) {
                    self.write_file(to, &data);
                    self.remove_file(from);
                    return true;
                }
                false
            }
        }

        let donor_npdm = make_test_npdm(0, 0x10_0000, 0x07, 0x22);
        let game_npdm = make_test_npdm(0x0500_0000, 0x4_0000, 0x37, 0x77);
        let fs = SpliceFs::new(alloc::vec![
            (String::from("/games/switch1/OT2/exefs/main"), vec![0xAA]),
            (String::from("/games/switch1/OT2/exefs/main.npdm"), game_npdm.clone()),
        ]);

        struct DonorSys(Vec<u8>);
        impl PlatformSys for DonorSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> {
                Ok(())
            }
            fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_exit(&self) {}
            fn pick_donor_tid(&self, _tid: u64, _s2: bool) -> Option<Result<u64, String>> {
                Some(Ok(0x0100535012974000))
            }
            fn read_donor_npdm(&self, donor_tid: u64) -> Option<Vec<u8>> {
                assert_eq!(donor_tid, 0x0100535012974000);
                Some(self.0.clone())
            }
        }

        let entry = GameEntry {
            id: String::from("ot2"),
            title_id: 0x0100A3501946E000,
            title: String::from("OCTOPATH TRAVELER II"),
            publisher: String::from("Square Enix"),
            version: String::from("1.1.0"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/OT2"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::new(),
            play_time: String::new(),
        };

        let sys = DonorSys(donor_npdm.clone());
        launch_game(&fs, &sys, &entry, "", LaunchMode::Auto).unwrap();

        let staged_npdm = fs
            .read_file("/kaihen/contents/0100535012974000/exefs/main.npdm")
            .expect("spliced donor main.npdm must be staged");
        assert_eq!(u32::from_le_bytes(staged_npdm[0x14..0x18].try_into().unwrap()), 0x0500_0000);
        assert_eq!(&staged_npdm[0x80..0x100], &donor_npdm[0x80..0x100]);
        assert_eq!(
            fs.read_file("/kaihen/contents/0100535012974000/exefs/main.npdm.kanso-game").as_deref(),
            Some(game_npdm.as_slice())
        );
        assert_eq!(fs.read_file("/kanso/donor_npdm/0100535012974000.npdm").as_deref(), Some(donor_npdm.as_slice()));

        assert!(restore_previous(&fs).unwrap());
        assert_eq!(fs.read_file("/games/switch1/OT2/exefs/main.npdm").as_deref(), Some(game_npdm.as_slice()));
        assert!(!fs.exists("/games/switch1/OT2/exefs/main.npdm.kanso-game"));
    }

    #[test]
    fn direct_mode_launches_kanso_loader_without_donor_or_kaihen_staging() {
        use core::cell::RefCell;

        struct DirectFs;
        impl PlatformFs for DirectFs {
            fn exists(&self, p: &str) -> bool {
                p == "/switch/kanso/kanso-loader.nro" || p == "/games/switch2/Pokopia/exefs/main"
            }
            fn is_dir(&self, p: &str) -> bool {
                p == "/games/switch2/Pokopia" || p == "/games/switch2/Pokopia/exefs"
            }
            fn read_dir(&self, _: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, _: &str) -> Option<Vec<u8>> {
                None
            }
            fn write_file(&self, _: &str, _: &[u8]) -> bool {
                panic!("should not touch SD")
            }
            fn create_dir_all(&self, _: &str) -> bool {
                panic!("should not create /kaihen/contents")
            }
            fn remove_file(&self, _: &str) -> bool {
                false
            }
            fn remove_dir_all(&self, _: &str) -> bool {
                false
            }
            fn rename(&self, _: &str, _: &str) -> bool {
                panic!("should not move game files")
            }
        }

        struct DirectSys(RefCell<Option<(String, String)>>);
        impl PlatformSys for DirectSys {
            fn log(&self, _: &str) {}
            fn current_program_id(&self) -> u64 {
                0
            }
            fn launch_application(&self, _: u64) -> Result<(), String> {
                Err(String::from("should not launch donor app"))
            }
            fn launch_homebrew(&self, path: &str, argv: &str) -> Result<(), String> {
                *self.0.borrow_mut() = Some((String::from(path), String::from(argv)));
                Ok(())
            }
            fn request_exit(&self) {}
        }

        let entry = GameEntry {
            id: String::from("pokopia"),
            title_id: 0x0400a3a01ee4c000,
            title: String::from("Pokopia"),
            publisher: String::from("Nintendo"),
            version: String::from("1.0.0"),
            kind: GameKind::Switch2,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch2/Pokopia"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::new(),
            play_time: String::new(),
        };

        let sys = DirectSys(RefCell::new(None));
        launch_game(&DirectFs, &sys, &entry, "", LaunchMode::DirectNupLoader).unwrap();
        let (path, argv) = sys.0.borrow().clone().unwrap();
        assert_eq!(path, "/switch/kanso/kanso-loader.nro");
        assert_eq!(
            argv,
            "\"sdmc:/switch/kanso/kanso-loader.nro\" \"sdmc:/games/switch2/Pokopia\" menu=sdmc:/switch/kanso/kanso.nro"
        );
    }

    /// Pokémon Brilliant Diamond had no shader pack and ran for minutes with a black screen (run 2026-12-09-bdsp14):
    /// the menu now says so and does not start a Switch 1 game without one.
    #[test]
    fn a_switch1_game_without_a_shader_pack_is_not_started() {
        use core::cell::RefCell;

        struct PackFs(&'static str);
        impl PlatformFs for PackFs {
            fn exists(&self, p: &str) -> bool {
                p == "/switch/kanso/kanso-loader.nro" || p == self.0
            }
            fn is_dir(&self, p: &str) -> bool {
                p == "/games/switch1/BD" || p == "/games/switch1/BD/exefs"
            }
            fn read_dir(&self, _: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, _: &str) -> Option<Vec<u8>> {
                None
            }
            fn write_file(&self, _: &str, _: &[u8]) -> bool {
                false
            }
            fn create_dir_all(&self, _: &str) -> bool {
                false
            }
            fn remove_file(&self, _: &str) -> bool {
                false
            }
            fn remove_dir_all(&self, _: &str) -> bool {
                false
            }
            fn rename(&self, _: &str, _: &str) -> bool {
                false
            }
        }

        struct LaunchSys(RefCell<Option<String>>);
        impl PlatformSys for LaunchSys {
            fn log(&self, _: &str) {}
            fn launch_application(&self, _: u64) -> Result<(), String> {
                Err(String::from("should not launch donor app"))
            }
            fn launch_homebrew(&self, path: &str, _: &str) -> Result<(), String> {
                *self.0.borrow_mut() = Some(String::from(path));
                Ok(())
            }
            fn request_exit(&self) {}
        }

        let entry = GameEntry {
            id: String::from("bd"),
            title_id: 0x0100000011d90000,
            title: String::from("Brilliant Diamond"),
            publisher: String::from("Nintendo"),
            version: String::from("1.3.0"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/BD"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::new(),
            play_time: String::new(),
        };

        let sys = LaunchSys(RefCell::new(None));
        let none = PackFs("");
        assert_eq!(
            launch_game(&none, &sys, &entry, "", LaunchMode::DirectNupLoader),
            Err(String::from(MISSING_SHADER_PACK))
        );
        assert!(sys.0.borrow().is_none());

        for pack in ["/kanso/0100000011d90000/switch2/shaders.spvpack", "/kanso/0100000011d90000/shaders.spvpack"] {
            launch_game(&PackFs(pack), &sys, &entry, "", LaunchMode::DirectNupLoader).unwrap();
            assert_eq!(sys.0.borrow_mut().take().as_deref(), Some("/switch/kanso/kanso-loader.nro"));
        }

        // A native Switch 2 game brings its own shaders.
        let native = GameEntry { title_id: 0x0400a3a01ee4c000, kind: GameKind::Switch2, ..entry };
        launch_game(&none, &sys, &native, "", LaunchMode::DirectNupLoader).unwrap();
    }

    /// A .nup is unpacked first: it is never started through nx2-flow's nx2-game.nro, even when that is on the card.
    #[test]
    fn a_nup_is_not_launched_through_nx2_game() {
        use core::cell::RefCell;
        struct Nx2Fs;
        impl PlatformFs for Nx2Fs {
            fn exists(&self, p: &str) -> bool {
                p == "/switch/nx2-flow/nx2-game.nro" || p == "/switch/kanso/nx2-game.nro"
            }
            fn is_dir(&self, _: &str) -> bool {
                false
            }
            fn read_dir(&self, _: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, _: &str) -> Option<Vec<u8>> {
                None
            }
            fn write_file(&self, _: &str, _: &[u8]) -> bool {
                false
            }
            fn create_dir_all(&self, _: &str) -> bool {
                false
            }
            fn remove_file(&self, _: &str) -> bool {
                false
            }
            fn remove_dir_all(&self, _: &str) -> bool {
                false
            }
            fn rename(&self, _: &str, _: &str) -> bool {
                false
            }
        }
        struct NoLaunch(RefCell<bool>);
        impl PlatformSys for NoLaunch {
            fn log(&self, _: &str) {}
            fn launch_application(&self, _: u64) -> Result<(), String> {
                Err(String::new())
            }
            fn launch_homebrew(&self, _: &str, _: &str) -> Result<(), String> {
                *self.0.borrow_mut() = true;
                Ok(())
            }
            fn request_exit(&self) {}
        }
        let entry = GameEntry {
            id: String::from("pokopia"),
            title_id: 0x0400a3a01ee4c000,
            title: String::from("Pokopia"),
            publisher: String::new(),
            version: String::new(),
            kind: GameKind::Switch2,
            format: GameFormat::Nup,
            status: GameStatus::NeedsExtract,
            path: String::from("/games/switch2/Pokopia [NUP]/Pokopia.nup"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::new(),
            play_time: String::new(),
        };
        for mode in [LaunchMode::Auto, LaunchMode::DirectNupLoader] {
            let sys = NoLaunch(RefCell::new(false));
            assert!(launch_game(&Nx2Fs, &sys, &entry, "", mode).is_err());
            assert!(!*sys.0.borrow(), "nothing may be started for a .nup");
        }
    }
}
