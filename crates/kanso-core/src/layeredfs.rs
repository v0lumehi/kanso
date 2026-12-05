//! Clean kaiHEN LayeredFS stager and restorer (`/kanso/.layered`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::library::{GameEntry, GameFormat, GameKind};
use crate::platform::{PlatformFs, PlatformSys};
use crate::views::common::HomeMode;

const LAYERED_STATE_PATH: &str = "/kanso/.layered";
const KAIHEN_CONTENTS: &str = "/kaihen/contents";
const KAIHEN_PATCHES_KANSO: &str = "/kaihen/exefs_patches/kanso";
const SETTINGS_PATH: &str = "/kanso/settings.ini";
const DEFAULT_MARKER_PATH: &str = "/kanso/.default_launcher";
const KANSO_NRO_PATH: &str = "/switch/kanso/kanso.nro";
const HBMENU_ROOT_PATH: &str = "/hbmenu.nro";
const HBMENU_BACKUP_PATH: &str = "/switch/hbmenu/hbmenu.nro";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KansoSettings {
    pub default_prompted: bool,
    pub home_mode: HomeMode,
    pub show_fps: bool,
    pub delete_after_unpack: bool,
}

impl Default for KansoSettings {
    fn default() -> Self {
        Self {
            default_prompted: false,
            home_mode: HomeMode::ConsoleHome,
            show_fps: false,
            delete_after_unpack: true,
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
                    cfg.home_mode = if val == "cover_flow" {
                        HomeMode::CoverFlow
                    } else {
                        HomeMode::ConsoleHome
                    };
                }
                "show_fps" => cfg.show_fps = val == "1" || val == "true",
                "delete_after_unpack" => cfg.delete_after_unpack = val != "0" && val != "false",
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
    let text = format!(
        "default_prompted={}\nhome_mode={home}\nshow_fps={}\ndelete_after_unpack={}\n",
        if cfg.default_prompted { 1 } else { 0 },
        if cfg.show_fps { 1 } else { 0 },
        if cfg.delete_after_unpack { 1 } else { 0 },
    );
    fs.write_file(SETTINGS_PATH, text.as_bytes())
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
    let kanso_bytes = fs
        .read_file(KANSO_NRO_PATH)
        .ok_or_else(|| format!("{KANSO_NRO_PATH} not found on SD card"))?;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayeredManifest {
    pub donor_id: String,
    pub game_dir: String,
    pub moved_exefs: bool,
    pub moved_romfs: bool,
    pub backed_up_donor: Option<String>,
}

impl LayeredManifest {
    pub fn serialize(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!("donor={}\n", self.donor_id));
        s.push_str(&format!("game={}\n", self.game_dir));
        s.push_str(&format!("exefs={}\n", if self.moved_exefs { "1" } else { "0" }));
        s.push_str(&format!("romfs={}\n", if self.moved_romfs { "1" } else { "0" }));
        if let Some(backup) = &self.backed_up_donor {
            s.push_str(&format!("backup={backup}\n"));
        }
        s
    }

    pub fn deserialize(text: &str) -> Option<Self> {
        let mut donor_id = String::new();
        let mut game_dir = String::new();
        let mut moved_exefs = false;
        let mut moved_romfs = false;
        let mut backed_up_donor = None;
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "donor" => donor_id = v.trim().to_string(),
                    "game" => game_dir = v.trim().to_string(),
                    "exefs" => moved_exefs = v.trim() == "1",
                    "romfs" => moved_romfs = v.trim() == "1",
                    "backup" if !v.trim().is_empty() => backed_up_donor = Some(v.trim().to_string()),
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
            backed_up_donor,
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
    if manifest.moved_exefs && fs.is_dir(&format!("{target}/exefs")) {
        fs.rename(&format!("{target}/exefs"), &format!("{}/exefs", manifest.game_dir));
    }
    if manifest.moved_romfs {
        let rom_bin = format!("{target}/romfs.bin");
        if fs.exists(&rom_bin) {
            fs.rename(&rom_bin, &format!("{}/romfs.bin", manifest.game_dir));
        }
    }
    let staged_romfs = format!("{target}/romfs");
    if fs.is_dir(&staged_romfs) {
        fs.remove_dir_all(&staged_romfs);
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
            LaunchMode::DirectNupLoader => "Direct NUP Loader",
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

pub fn find_nup_loader(fs: &dyn PlatformFs) -> Option<&'static str> {
    for candidate in ["/switch/kanso/nx2-game.nro", "/switch/nx2-flow/nx2-game.nro"] {
        if fs.exists(candidate) {
            return Some(candidate);
        }
    }
    None
}

#[allow(dead_code)]
pub fn find_unpacker_nro(fs: &dyn PlatformFs) -> Option<(&'static str, &'static str)> {
    for (path, label) in [
        ("/switch/nx2-flow/nx2-flow.nro", "Open nx2-flow to Unpack"),
        ("/switch/sphaira/sphaira.nro", "Open Sphaira"),
        ("/switch/dbi/dbi.nro", "Open DBI"),
    ] {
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
        (GameKind::Gbc, LaunchMode::DirectNupLoader) => &[
            ("/switch/mgba.nro", "mGBA"),
            ("/retroarch/cores/gambatte_libretro_libnx.nro", "RetroArch Gambatte"),
            ("/retroarch/cores/sameboy_libretro_libnx.nro", "RetroArch SameBoy"),
        ],
        (GameKind::Gbc, _) => &[
            ("/retroarch/cores/gambatte_libretro_libnx.nro", "RetroArch Gambatte"),
            ("/retroarch/cores/sameboy_libretro_libnx.nro", "RetroArch SameBoy"),
            ("/switch/mgba.nro", "mGBA"),
        ],
        (GameKind::Nds, LaunchMode::DirectNupLoader) => &[
            ("/switch/melonds/melonds-switch2.nro", "melonDS"),
            ("/retroarch/cores/melonds_libretro_libnx.nro", "RetroArch melonDS"),
        ],
        (GameKind::Nds, _) => &[
            ("/retroarch/cores/melonds_libretro_libnx.nro", "RetroArch melonDS"),
            ("/switch/melonds/melonds-switch2.nro", "melonDS"),
        ],
        (GameKind::Psp, _) => &[
            ("/switch/ppsspp-nx/PPSSPP-switch2.nro", "PPSSPP"),
            ("/switch/ppsspp/PPSSPP-switch2.nro", "PPSSPP"),
        ],
        _ => return None,
    };

    for &(path, label) in candidates {
        if fs.exists(path) {
            return Some((path, label));
        }
    }
    None
}

pub fn launch_game(
    fs: &dyn PlatformFs,
    sys: &dyn PlatformSys,
    game: &GameEntry,
    donor_tid_hex: &str,
    mode: LaunchMode,
) -> Result<(), String> {
    if game.format == GameFormat::Nro {
        return sys.launch_homebrew(&game.path, &game.path);
    }

    if game.format == GameFormat::Rom {
        let Some((emu_path, _emu_name)) = find_emulator_for_rom(fs, game.kind, mode) else {
            return Err(format!(
                "No emulator .nro found for {} ROM",
                game.kind.label()
            ));
        };
        let argv = format!("\"sdmc:{emu_path}\" \"sdmc:{}\"", game.path);
        return sys.launch_homebrew(emu_path, &argv);
    }

    if game.format == GameFormat::Nup && mode != LaunchMode::LayeredFs {
        let Some(loader) = find_nup_loader(fs) else {
            return Err(String::from(
                "Place nx2-game.nro in /switch/kanso/ or /switch/nx2-flow/ to launch .nup without extracting",
            ));
        };
        let argv = format!("{loader} \"sdmc:{}\" menu=sdmc:/switch/kanso/kanso.nro", game.path);
        return sys.launch_homebrew(loader, &argv);
    }

    if !fs.is_dir(&format!("{}/exefs", game.path)) {
        return Err(String::from("Game folder needs unpacked exefs/ before LayeredFS launch"));
    }

    restore_previous(fs)?;

    let donor_tid = u64::from_str_radix(donor_tid_hex.trim_start_matches("0x"), 16)
        .map_err(|_| String::from("Invalid donor title ID"))?;
    let donor_folder = format!("{donor_tid:016x}");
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
    let moved_exefs = fs.rename(&src_exefs, &format!("{target}/exefs"));
    let src_romfs = format!("{}/romfs.bin", game.path);
    let moved_romfs = if fs.exists(&src_romfs) {
        fs.rename(&src_romfs, &format!("{target}/romfs.bin"))
    } else {
        false
    };

    // Stage game mods if present
    if let Some(mods) = &game.mods {
        let rom_src = format!("{}/mods/romfs", mods.mod_dir);
        if fs.is_dir(&rom_src) {
            copy_dir_recursive(fs, &rom_src, &format!("{target}/romfs"));
        }
        let patch_src = format!("{}/exefs_patches", mods.mod_dir);
        if fs.is_dir(&patch_src) {
            copy_dir_recursive(fs, &patch_src, KAIHEN_PATCHES_KANSO);
        }
    }

    fs.create_dir_all("/kanso");
    let manifest = LayeredManifest {
        donor_id: donor_folder,
        game_dir: game.path.clone(),
        moved_exefs,
        moved_romfs,
        backed_up_donor,
    };
    fs.write_file(LAYERED_STATE_PATH, manifest.serialize().as_bytes());

    sys.launch_application(donor_tid)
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
    use alloc::vec;
    use crate::library::GameStatus;

    #[test]
    fn manifest_round_trip() {
        let m = LayeredManifest {
            donor_id: String::from("01007ef00011e000"),
            game_dir: String::from("/games/switch1/Octopath II"),
            moved_exefs: true,
            moved_romfs: true,
            backed_up_donor: Some(String::from("/kaihen/contents/.bak")),
        };
        let s = m.serialize();
        let parsed = LayeredManifest::deserialize(&s).unwrap();
        assert_eq!(parsed, m);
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

        restore_hbmenu_default(&fs).unwrap();
        assert!(!is_kanso_default_launcher(&fs));
        assert_eq!(fs.read_file("/hbmenu.nro").unwrap()[0x20], 0x11);

        let cfg = KansoSettings {
            default_prompted: true,
            home_mode: HomeMode::CoverFlow,
            show_fps: true,
            delete_after_unpack: false,
        };
        assert!(save_settings(&fs, &cfg));
        assert_eq!(load_settings(&fs), cfg);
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
            fn is_dir(&self, _path: &str) -> bool { false }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> { Vec::new() }
            fn read_file(&self, _path: &str) -> Option<Vec<u8>> { None }
            fn write_file(&self, _path: &str, _data: &[u8]) -> bool { false }
            fn create_dir_all(&self, _path: &str) -> bool { false }
            fn remove_file(&self, _path: &str) -> bool { false }
            fn remove_dir_all(&self, _path: &str) -> bool { false }
            fn rename(&self, _from: &str, _to: &str) -> bool { false }
        }
        struct RecSys {
            launched: RefCell<Option<(String, String)>>,
        }
        impl PlatformSys for RecSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> { Ok(()) }
            fn launch_homebrew(&self, path: &str, argv: &str) -> Result<(), String> {
                *self.launched.borrow_mut() = Some((String::from(path), String::from(argv)));
                Ok(())
            }
            fn request_exit(&self) {}
            fn start_unpack(&self, _b: &str, _u: Option<&str>, _o: &str) -> Result<(), String> { Ok(()) }
            fn poll_unpack(&self) -> Option<crate::platform::UnpackStatus> { None }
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
        assert_eq!(
            argv,
            "\"sdmc:/switch/mgba.nro\" \"sdmc:/roms/gba/Pokemon Unbound v2.1.1.1.gba\""
        );
        assert_eq!(
            find_emulator_for_rom(&fs, GameKind::Nds, LaunchMode::Auto),
            Some(("/retroarch/cores/melonds_libretro_libnx.nro", "RetroArch melonDS"))
        );
        assert_eq!(
            find_emulator_for_rom(&fs, GameKind::Nds, LaunchMode::DirectNupLoader),
            Some(("/switch/melonds/melonds-switch2.nro", "melonDS"))
        );
    }
}
