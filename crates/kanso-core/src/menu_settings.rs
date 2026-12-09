//! Menu settings (`/kanso/settings.ini`), play history, and Kanso as the default launcher (`/hbmenu.nro`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::launch::RomEmulator;
use crate::library::GameEntry;
use crate::platform::PlatformFs;
use crate::views::common::HomeMode;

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
    pub rom_emulator: RomEmulator,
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
            rom_emulator: RomEmulator::Standalone,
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
                "rom_emulator" => cfg.rom_emulator = RomEmulator::from_ini_value(val),
                // Keys of older versions (such as `launch_mode`) and unknown keys are ignored.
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
    let rom_emulator = cfg.rom_emulator.as_ini_value();
    let text = format!(
        "default_prompted={}\nhome_mode={home}\nsort_order={sort}\nshow_fps={}\nshow_log={}\ndelete_after_unpack={}\nusb_mtp_enabled={}\nrom_emulator={rom_emulator}\n",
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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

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
            rom_emulator: RomEmulator::RetroArch,
        };
        assert!(save_settings(&fs, &cfg));
        assert_eq!(load_settings(&fs), cfg);

        let standalone = KansoSettings { rom_emulator: RomEmulator::Standalone, ..cfg };
        assert!(save_settings(&fs, &standalone));
        assert_eq!(load_settings(&fs), standalone);

        // A settings file of an older version still loads: its launch mode and donor keys are ignored.
        let old = b"default_prompted=1\nhome_mode=cover_flow\nsort_order=alpha\nshow_fps=1\nshow_log=0\nlaunch_mode=layeredfs\ndonor_tid=0100000000010000\n";
        assert!(fs.write_file(SETTINGS_PATH, old));
        let loaded = load_settings(&fs);
        assert!(loaded.default_prompted);
        assert_eq!(loaded.home_mode, HomeMode::CoverFlow);
        assert_eq!(loaded.sort_order, GameSortOrder::Alphabetical);
        assert!(loaded.show_fps);
        assert_eq!(loaded.rom_emulator, RomEmulator::Standalone);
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
}
