//! Starting a library entry: game folders through Kanso Direct (`/switch/kanso/kanso-loader.nro`), ROMs through an
//! emulator `.nro`, and homebrew `.nro` files directly.

use alloc::format;
use alloc::string::String;

use crate::library::{GameEntry, GameFormat, GameKind};
use crate::platform::{PlatformFs, PlatformSys};

/// Which kind of emulator a ROM starts with when both kinds are on the card.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum RomEmulator {
    /// A standalone emulator `.nro` first (mGBA, melonDS, ...), a RetroArch core if none is there.
    #[default]
    Standalone,
    /// A RetroArch core first.
    RetroArch,
}

impl RomEmulator {
    pub fn label(self) -> &'static str {
        match self {
            RomEmulator::Standalone => "Standalone Emulator",
            RomEmulator::RetroArch => "RetroArch Core",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            RomEmulator::Standalone => RomEmulator::RetroArch,
            RomEmulator::RetroArch => RomEmulator::Standalone,
        }
    }

    pub fn as_ini_value(self) -> &'static str {
        match self {
            RomEmulator::Standalone => "standalone",
            RomEmulator::RetroArch => "retroarch",
        }
    }

    pub fn from_ini_value(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "retroarch" => RomEmulator::RetroArch,
            _ => RomEmulator::Standalone,
        }
    }
}

/// The path of the Kanso Direct loader.
const KANSO_LOADER_PATH: &str = "/switch/kanso/kanso-loader.nro";

/// The message the menu shows when a game folder is started and the loader is not on the card.
pub const MISSING_LOADER: &str = "Missing /switch/kanso/kanso-loader.nro: copy it to the SD card to start games";

/// Whether the card has the shader pack of a title. The loader takes the shaders of a Switch 1 game from
/// `shaders.spvpack`: without it no pipeline is built, and the game runs with a black screen.
pub fn has_shader_pack(fs: &dyn PlatformFs, program_id: u64) -> bool {
    let dir = format!("/kanso/{program_id:016x}");
    fs.exists(&format!("{dir}/switch2/shaders.spvpack")) || fs.exists(&format!("{dir}/shaders.spvpack"))
}

/// Whether a Switch 1 game needs a shader pack: one on NVN, and one whose graphics API Kanso does not know. A game
/// on Vulkan or OpenGL brings shaders the driver takes as they are (Minecraft for Nintendo Switch is on Vulkan), and
/// nxb refuses to build a pack for it. The same rule as Companion's `needs_shader_pack`.
pub fn needs_shader_pack(program_id: u64) -> bool {
    matches!(
        kanso_titles::graphics_api(program_id),
        kanso_titles::GraphicsApi::Nvn | kanso_titles::GraphicsApi::Unknown
    )
}

/// The message the menu shows when a Switch 1 game has no shader pack.
pub const MISSING_SHADER_PACK: &str = "No shader pack for this game: build it with Kanso Companion (Switch 2 Pack)";

pub fn find_kanso_loader(fs: &dyn PlatformFs) -> Option<&'static str> {
    if fs.exists(KANSO_LOADER_PATH) {
        Some(KANSO_LOADER_PATH)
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

/// The emulator a ROM starts with: the first of the candidates for its kind that is on the card.
pub fn find_emulator_for_rom(
    fs: &dyn PlatformFs,
    kind: GameKind,
    pref: RomEmulator,
) -> Option<(&'static str, &'static str)> {
    let candidates: &[(&str, &str)] = match (kind, pref) {
        (GameKind::Gba, RomEmulator::RetroArch) => &[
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
        (GameKind::Gbc, RomEmulator::RetroArch) => &[
            ("/retroarch/cores/gambatte_libretro_libnx.nro", "RetroArch Gambatte"),
            ("/retroarch/cores/sameboy_libretro_libnx.nro", "RetroArch SameBoy"),
            ("/switch/mgba.nro", "mGBA"),
        ],
        (GameKind::Gbc, _) => &[
            ("/switch/mgba.nro", "mGBA"),
            ("/retroarch/cores/gambatte_libretro_libnx.nro", "RetroArch Gambatte"),
            ("/retroarch/cores/sameboy_libretro_libnx.nro", "RetroArch SameBoy"),
        ],
        (GameKind::Nds, RomEmulator::RetroArch) => &[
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

/// Starts a library entry. A game folder always starts through Kanso Direct.
pub fn launch_game(
    fs: &dyn PlatformFs,
    sys: &dyn PlatformSys,
    game: &GameEntry,
    rom_emulator: RomEmulator,
) -> Result<(), String> {
    match game.format {
        GameFormat::Nro => {
            let argv = format!("\"sdmc:{}\"", game.path);
            return sys.launch_homebrew(&game.path, &argv);
        }
        GameFormat::Rom => {
            let Some((emu_path, _emu_name)) = find_emulator_for_rom(fs, game.kind, rom_emulator) else {
                return Err(format!("No emulator .nro found for {} ROM", game.kind.label()));
            };
            let argv = format!("\"sdmc:{emu_path}\" \"sdmc:{}\"", game.path);
            return sys.launch_homebrew(emu_path, &argv);
        }
        GameFormat::Nup => return Err(String::from("Unpack this .nup first: Kanso starts unpacked game folders")),
        GameFormat::Nsp | GameFormat::Nsz => {
            return Err(String::from("Unpack this package first: Kanso starts unpacked game folders"));
        }
        GameFormat::GameFolder => {}
    }

    if !fs.is_dir(&format!("{}/exefs", game.path)) {
        return Err(String::from("Game folder has no exefs/ folder"));
    }
    if game.kind == GameKind::Switch2
        && game.title_id != 0
        && crate::game_settings::load_switch2_launch_mode(fs, &game.title_id_hex())
            == crate::game_settings::Switch2LaunchMode::LayeredFs
    {
        return crate::layered_s2::launch_switch2_layeredfs(fs, sys, game);
    }
    let Some(loader) = find_kanso_loader(fs) else {
        return Err(String::from(MISSING_LOADER));
    };
    // A user who comes from another launcher plays on from its save: the loader names the save folder by the
    // program id of main.npdm, so that id is the one looked up.
    let save_tid = crate::save_import::save_title_id(fs, &game.path, game.title_id);
    // The loader looks the pack up by the same program id.
    if game.kind == GameKind::Switch1 && needs_shader_pack(save_tid) && !has_shader_pack(fs, save_tid) {
        return Err(String::from(MISSING_SHADER_PACK));
    }
    if let Some(import) = crate::save_import::import_foreign_save(fs, save_tid)? {
        sys.log(&format!("save: took {} files from {}", import.files, import.from));
    }
    let argv = format!("\"sdmc:{loader}\" \"sdmc:{}\" menu=sdmc:/switch/kanso/kanso.nro", game.path);
    sys.launch_homebrew(loader, &argv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::GameStatus;
    use alloc::vec::Vec;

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
        launch_game(&fs, &sys, &gba, RomEmulator::Standalone).unwrap();
        let (p, argv) = sys.launched.borrow().clone().unwrap();
        assert_eq!(p, "/switch/mgba.nro");
        assert_eq!(argv, "\"sdmc:/switch/mgba.nro\" \"sdmc:/roms/gba/Pokemon Unbound v2.1.1.1.gba\"");
        assert_eq!(
            find_emulator_for_rom(&fs, GameKind::Nds, RomEmulator::default()),
            Some(("/switch/melonds/melonds-switch2.nro", "melonDS"))
        );
        assert_eq!(
            find_emulator_for_rom(&fs, GameKind::Nds, RomEmulator::RetroArch),
            Some(("/retroarch/cores/melonds_libretro_libnx.nro", "RetroArch melonDS"))
        );
        assert_eq!(
            find_emulator_for_rom(&fs, GameKind::Nds, RomEmulator::Standalone),
            Some(("/switch/melonds/melonds-switch2.nro", "melonDS"))
        );
    }

    #[test]
    fn a_game_folder_starts_with_the_kanso_loader_and_nothing_is_staged() {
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
                panic!("should not create folders")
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
                Err(String::from("should not launch an installed title"))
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
        launch_game(&DirectFs, &sys, &entry, RomEmulator::default()).unwrap();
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
                Err(String::from("should not launch an installed title"))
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
        assert_eq!(launch_game(&none, &sys, &entry, RomEmulator::default()), Err(String::from(MISSING_SHADER_PACK)));
        assert!(sys.0.borrow().is_none());

        for pack in ["/kanso/0100000011d90000/switch2/shaders.spvpack", "/kanso/0100000011d90000/shaders.spvpack"] {
            launch_game(&PackFs(pack), &sys, &entry, RomEmulator::default()).unwrap();
            assert_eq!(sys.0.borrow_mut().take().as_deref(), Some("/switch/kanso/kanso-loader.nro"));
        }

        // A native Switch 2 game brings its own shaders.
        let native = GameEntry { title_id: 0x0400a3a01ee4c000, kind: GameKind::Switch2, ..entry.clone() };
        launch_game(&none, &sys, &native, RomEmulator::default()).unwrap();
        sys.0.borrow_mut().take();

        // A Switch 1 game on Vulkan needs no pack, and nxb builds none for it (Minecraft for Nintendo Switch).
        let vulkan = GameEntry { title_id: 0x0100d71004694000, ..entry };
        launch_game(&none, &sys, &vulkan, RomEmulator::default()).unwrap();
        assert_eq!(sys.0.borrow_mut().take().as_deref(), Some("/switch/kanso/kanso-loader.nro"));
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
        for pref in [RomEmulator::Standalone, RomEmulator::RetroArch] {
            let sys = NoLaunch(RefCell::new(false));
            assert!(launch_game(&Nx2Fs, &sys, &entry, pref).is_err());
            assert!(!*sys.0.borrow(), "nothing may be started for a .nup");
        }
    }

    /// Kanso Direct is the only way to start a game folder: without the loader on the card the menu says so and
    /// starts nothing (an older Kanso moved the game into a donor title instead).
    #[test]
    fn a_game_folder_without_the_loader_is_not_started() {
        use core::cell::RefCell;

        struct NoLoaderFs;
        impl PlatformFs for NoLoaderFs {
            fn exists(&self, _: &str) -> bool {
                false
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
                panic!("should not create folders")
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
        struct NoStart(RefCell<bool>);
        impl PlatformSys for NoStart {
            fn log(&self, _: &str) {}
            fn launch_application(&self, _: u64) -> Result<(), String> {
                *self.0.borrow_mut() = true;
                Ok(())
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
        let sys = NoStart(RefCell::new(false));
        assert_eq!(launch_game(&NoLoaderFs, &sys, &entry, RomEmulator::default()), Err(String::from(MISSING_LOADER)));
        assert!(!*sys.0.borrow(), "nothing may be started without the loader");

        let package = GameEntry { format: GameFormat::Nsp, status: GameStatus::NeedsExtract, ..entry };
        assert!(launch_game(&NoLoaderFs, &sys, &package, RomEmulator::default()).is_err());
        assert!(!*sys.0.borrow(), "nothing may be started for a package");
    }

    #[test]
    fn switch2_defaults_to_direct_and_only_uses_layeredfs_when_selected() {
        use alloc::vec;
        use core::cell::RefCell;

        struct DualFs {
            layered: RefCell<bool>,
            files: RefCell<Vec<(String, Vec<u8>)>>,
            dirs: RefCell<Vec<String>>,
        }
        impl DualFs {
            fn new() -> Self {
                Self {
                    layered: RefCell::new(false),
                    files: RefCell::new(vec![
                        (String::from("/switch/kanso/kanso-loader.nro"), vec![1, 2, 3]),
                        (String::from("/games/switch2/DK/exefs/main.npdm"), vec![b'M', b'E', b'T', b'A']),
                        (String::from("/games/switch1/BotW/exefs/main.npdm"), vec![b'M', b'E', b'T', b'A']),
                        (String::from("/kanso/01007ef00011e000/switch2/shaders.spvpack"), vec![0u8; 4]),
                    ]),
                    dirs: RefCell::new(vec![
                        String::from("/games"),
                        String::from("/games/switch2"),
                        String::from("/games/switch2/DK"),
                        String::from("/games/switch2/DK/exefs"),
                        String::from("/games/switch1"),
                        String::from("/games/switch1/BotW"),
                        String::from("/games/switch1/BotW/exefs"),
                    ]),
                }
            }
        }
        impl PlatformFs for DualFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path) || self.is_dir(path)
            }
            fn is_dir(&self, path: &str) -> bool {
                self.dirs.borrow().iter().any(|d| d == path)
            }
            fn read_dir(&self, _: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                if path == "/kanso/.layered" {
                    *self.layered.borrow_mut() = true;
                }
                let mut files = self.files.borrow_mut();
                if let Some((_, existing)) = files.iter_mut().find(|(p, _)| p == path) {
                    *existing = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, path: &str) -> bool {
                let mut cur = String::new();
                for seg in path.split('/').filter(|s| !s.is_empty()) {
                    cur.push('/');
                    cur.push_str(seg);
                    let mut dirs = self.dirs.borrow_mut();
                    if !dirs.iter().any(|d| d == &cur) {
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
                self.files.borrow_mut().retain(|(p, _)| p != path && !p.starts_with(&prefix));
                self.dirs.borrow_mut().retain(|d| d != path && !d.starts_with(&prefix));
                true
            }
            fn rename(&self, from: &str, to: &str) -> bool {
                let prefix = format!("{from}/");
                for d in self.dirs.borrow_mut().iter_mut() {
                    if d == from {
                        *d = String::from(to);
                    } else if let Some(rest) = d.strip_prefix(&prefix) {
                        *d = format!("{to}/{rest}");
                    }
                }
                for (p, _) in self.files.borrow_mut().iter_mut() {
                    if let Some(rest) = p.strip_prefix(&prefix) {
                        *p = format!("{to}/{rest}");
                    }
                }
                true
            }
        }

        struct TrackSys {
            app_tid: RefCell<Option<u64>>,
            hb_path: RefCell<Option<String>>,
        }
        impl PlatformSys for TrackSys {
            fn log(&self, _: &str) {}
            fn pick_switch2_donor_tid(&self) -> Option<u64> {
                Some(0x0400c3f00006e000)
            }
            fn launch_application(&self, tid: u64) -> Result<(), String> {
                *self.app_tid.borrow_mut() = Some(tid);
                Ok(())
            }
            fn launch_homebrew(&self, path: &str, _: &str) -> Result<(), String> {
                *self.hb_path.borrow_mut() = Some(String::from(path));
                Ok(())
            }
            fn request_exit(&self) {}
        }

        let s2 = GameEntry {
            id: String::from("dk"),
            title_id: 0x0400a3a01ee4c000,
            title: String::from("DK"),
            publisher: String::new(),
            version: String::new(),
            kind: GameKind::Switch2,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch2/DK"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::new(),
            play_time: String::new(),
        };

        // 1. Switch 2 defaults to Kanso Direct
        let fs = DualFs::new();
        let sys = TrackSys { app_tid: RefCell::new(None), hb_path: RefCell::new(None) };
        launch_game(&fs, &sys, &s2, RomEmulator::default()).unwrap();
        assert_eq!(sys.hb_path.borrow().as_deref(), Some("/switch/kanso/kanso-loader.nro"));
        assert_eq!(*sys.app_tid.borrow(), None);

        // 2. Switch 2 with LayeredFs configured launches donor via launch_application
        assert!(crate::game_settings::save_switch2_launch_mode(
            &fs,
            &s2.title_id_hex(),
            crate::game_settings::Switch2LaunchMode::LayeredFs,
        ));
        let sys2 = TrackSys { app_tid: RefCell::new(None), hb_path: RefCell::new(None) };
        launch_game(&fs, &sys2, &s2, RomEmulator::default()).unwrap();
        assert_eq!(*sys2.app_tid.borrow(), Some(0x0400c3f00006e000));
        assert_eq!(sys2.hb_path.borrow().as_deref(), None);

        // 3. Switch 1 always starts via Kanso Direct even if launch_mode=layeredfs is written
        let s1 = GameEntry {
            title_id: 0x01007ef00011e000,
            kind: GameKind::Switch1,
            path: String::from("/games/switch1/BotW"),
            ..s2
        };
        assert!(crate::game_settings::save_switch2_launch_mode(
            &fs,
            &s1.title_id_hex(),
            crate::game_settings::Switch2LaunchMode::LayeredFs,
        ));
        let sys1 = TrackSys { app_tid: RefCell::new(None), hb_path: RefCell::new(None) };
        launch_game(&fs, &sys1, &s1, RomEmulator::default()).unwrap();
        assert_eq!(sys1.hb_path.borrow().as_deref(), Some("/switch/kanso/kanso-loader.nro"));
        assert_eq!(*sys1.app_tid.borrow(), None);
    }
}
