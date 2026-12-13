//! Deletes a game from the SD card: its game folder and the shader files Kanso keeps for it under
//! `/kanso/<title id>/`. A shader pack can be about 2 GiB, so deleting only the folder would leave most of the
//! space in use. Saves (`save/`), mods and the per-game settings stay.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::library::{GameEntry, GameFormat};
use crate::platform::PlatformFs;

/// The folder the library scans.
pub const GAMES_ROOT: &str = "/games";

/// The folders under the games root whose game folders can be deleted from the game page.
const DELETABLE_PARENTS: [&str; 2] = ["/switch1/", "/switch2/"];

/// The shader pack and the runtime caches of a title, relative to `/kanso/<title id>/`. The loader reads them
/// (see `kanso-loader/src/ovk_vk/init.rs` and `pipe_record.rs`); older packs are in the title folder itself.
pub const SHADER_FILES: [&str; 7] = [
    "switch2/shaders.spvpack",
    "shaders.spvpack",
    "switch2/switch2_pack.json",
    "switch2_pack.json",
    "vk_pipeline.cache",
    "vk_pipeline.cache.tmp",
    "shader_gaps.txt",
];

/// What a delete removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeletedGame {
    /// The shader files removed, as paths.
    pub shader_files: Vec<String>,
}

/// Whether the game page offers to delete this game: an unpacked game folder inside `/games/switch1/` or
/// `/games/switch2/`. The check on the path keeps a library entry with an odd path from deleting a parent folder.
pub fn can_delete_game(game: &GameEntry) -> bool {
    game.format == GameFormat::GameFolder && is_game_folder_path(&game.path)
}

fn is_game_folder_path(path: &str) -> bool {
    let p = path.trim_end_matches('/');
    if p.split('/').skip(1).any(|part| part.is_empty() || part == "." || part == "..") {
        return false;
    }
    let lower = p.to_ascii_lowercase();
    DELETABLE_PARENTS.iter().any(|sub| {
        let base = format!("{GAMES_ROOT}{sub}");
        lower.len() > base.len() && lower.starts_with(&base)
    })
}

/// The folder under `/kanso/` that holds the per-title files of a title id.
pub fn title_dir(title_id: u64) -> String {
    format!("/kanso/{title_id:016x}")
}

/// The title ids whose `/kanso/<title id>/` folders belong to the game. The loader names the folder by the program
/// id of the game's `main.npdm`, which can differ from the library's id (an update's, say): both are taken.
/// Read before the game folder is gone.
pub fn game_title_ids(fs: &dyn PlatformFs, game: &GameEntry) -> Vec<u64> {
    let mut ids = Vec::new();
    for id in [crate::save_import::save_title_id(fs, &game.path, game.title_id), game.title_id] {
        if id != 0 && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// Deletes the game folder, then the game's shader files. Folders under `/kanso/<title id>/` that end up empty go
/// too; the save, mods and settings files stay. When the game folder cannot be deleted, the shader files stay.
pub fn delete_game(fs: &dyn PlatformFs, game: &GameEntry) -> Result<DeletedGame, String> {
    if !can_delete_game(game) {
        return Err(format!("Kanso does not delete {}", game.path));
    }
    let ids = game_title_ids(fs, game);
    if fs.is_dir(&game.path) && !fs.remove_dir_all(&game.path) && fs.exists(&game.path) {
        return Err(format!("Could not delete {}", game.path));
    }
    let mut deleted = DeletedGame::default();
    for id in ids {
        let dir = title_dir(id);
        for rel in SHADER_FILES {
            let path = format!("{dir}/{rel}");
            if fs.exists(&path) && fs.remove_file(&path) {
                deleted.shader_files.push(path);
            }
        }
        // Deepest first, so an emptied `switch2/` lets the title folder go too.
        for empty in [format!("{dir}/switch2"), dir] {
            if fs.is_dir(&empty) {
                let _ = fs.delete_empty_dir(&empty);
            }
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{KansoApp, ModalState, Screen};
    use crate::library::{GameKind, GameStatus};
    use crate::platform::{DirEntry, FrameInput, InputAction, PlatformSys};
    use crate::views::game_page::{launch_rows, overview_row_index, overview_rows, GameTab, LaunchRow, OverviewRow};
    use alloc::collections::{BTreeMap, BTreeSet};
    use alloc::string::ToString;
    use alloc::vec;
    use core::cell::RefCell;

    const TID: u64 = 0x01006a800016e000;

    #[derive(Default)]
    struct MemFs {
        dirs: RefCell<BTreeSet<String>>,
        files: RefCell<BTreeMap<String, Vec<u8>>>,
    }

    impl MemFs {
        fn add_file(&self, path: &str) {
            let mut cur = String::new();
            let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
            for part in &parts[..parts.len() - 1] {
                cur.push('/');
                cur.push_str(part);
                self.dirs.borrow_mut().insert(cur.clone());
            }
            self.files.borrow_mut().insert(path.to_string(), b"x".to_vec());
        }
        fn all_paths(&self) -> Vec<String> {
            self.files.borrow().keys().cloned().collect()
        }
    }

    impl PlatformFs for MemFs {
        fn exists(&self, path: &str) -> bool {
            self.is_dir(path) || self.files.borrow().contains_key(path)
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.borrow().contains(path)
        }
        fn read_dir(&self, path: &str) -> Vec<DirEntry> {
            let prefix = format!("{path}/");
            let child = |p: &String| p.strip_prefix(&prefix).filter(|r| !r.contains('/')).map(String::from);
            let mut out: Vec<DirEntry> = self
                .dirs
                .borrow()
                .iter()
                .filter_map(child)
                .map(|name| DirEntry { name, is_dir: true, size: 0 })
                .collect();
            out.extend(self.files.borrow().keys().filter_map(child).map(|name| DirEntry {
                name,
                is_dir: false,
                size: 1,
            }));
            out
        }
        fn read_file(&self, path: &str) -> Option<Vec<u8>> {
            self.files.borrow().get(path).cloned()
        }
        fn write_file(&self, _path: &str, _data: &[u8]) -> bool {
            false
        }
        fn create_dir_all(&self, _path: &str) -> bool {
            false
        }
        fn remove_file(&self, path: &str) -> bool {
            self.files.borrow_mut().remove(path).is_some()
        }
        fn remove_dir_all(&self, path: &str) -> bool {
            let prefix = format!("{path}/");
            self.dirs.borrow_mut().retain(|d| d != path && !d.starts_with(&prefix));
            self.files.borrow_mut().retain(|f, _| !f.starts_with(&prefix));
            true
        }
        fn rename(&self, _from: &str, _to: &str) -> bool {
            false
        }
    }

    struct NoSys;
    impl PlatformSys for NoSys {
        fn log(&self, _msg: &str) {}
        fn launch_application(&self, _title_id: u64) -> Result<(), String> {
            Ok(())
        }
        fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
            Ok(())
        }
        fn request_exit(&self) {}
    }

    const GAME_DIR: &str = "/games/switch1/Super Smash Bros. Ultimate [Unpacked]";

    fn game(path: &str) -> GameEntry {
        GameEntry {
            id: String::from("ssbu"),
            title_id: TID,
            title: String::from("Super Smash Bros. Ultimate"),
            publisher: String::new(),
            version: String::new(),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: path.to_string(),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::new(),
            play_time: String::new(),
        }
    }

    /// A card with the game, its shader pack and caches, a save, a mod, a settings file and another game.
    fn card() -> MemFs {
        let fs = MemFs::default();
        fs.add_file(&format!("{GAME_DIR}/exefs/main"));
        fs.add_file(&format!("{GAME_DIR}/romfs.bin"));
        let dir = title_dir(TID);
        for rel in SHADER_FILES {
            fs.add_file(&format!("{dir}/{rel}"));
        }
        fs.add_file(&format!("{dir}/save/system.sav"));
        fs.add_file(&format!("{dir}/mods/romfs/ui/skin.bntx"));
        fs.add_file(&format!("{dir}/switch2/runtime.ini"));
        fs.add_file("/games/switch1/Octopath Traveler II/exefs/main");
        fs.add_file("/kanso/0100a3501946e000/switch2/shaders.spvpack");
        fs
    }

    fn kept_paths() -> Vec<String> {
        let dir = title_dir(TID);
        let mut kept = vec![
            format!("{dir}/save/system.sav"),
            format!("{dir}/mods/romfs/ui/skin.bntx"),
            format!("{dir}/switch2/runtime.ini"),
            String::from("/games/switch1/Octopath Traveler II/exefs/main"),
            String::from("/kanso/0100a3501946e000/switch2/shaders.spvpack"),
        ];
        kept.sort();
        kept
    }

    fn press(app: &mut KansoApp, fs: &MemFs, events: &[InputAction]) {
        let input = FrameInput { events: events.to_vec(), ..Default::default() };
        app.update(&input, fs, &NoSys);
    }

    fn app_on_delete_row(fs: &MemFs) -> KansoApp {
        let mut app = KansoApp::new(fs, &NoSys, false);
        app.modal = None;
        app.games = vec![game(GAME_DIR)];
        app.selected = 0;
        app.screen = Screen::GamePage;
        app.game_tab = GameTab::Overview;
        app.game_row = overview_row_index(&app.games[0], OverviewRow::DeleteGame).expect("delete row");
        app
    }

    fn modal_text(app: &KansoApp) -> String {
        let mut out = String::new();
        for cmd in &app.draw_list.cmds {
            if let crate::draw::DrawCmd::Text { text, .. } = cmd {
                out.push_str(text);
                out.push(' ');
            }
        }
        out
    }

    #[test]
    fn delete_game_removes_the_folder_and_the_shader_files_and_keeps_saves_and_mods() {
        let fs = card();

        let deleted = delete_game(&fs, &game(GAME_DIR)).unwrap();

        assert_eq!(deleted.shader_files.len(), SHADER_FILES.len());
        assert!(!fs.exists(GAME_DIR));
        assert_eq!(fs.all_paths(), kept_paths());
        assert!(fs.is_dir("/games/switch1"));
    }

    #[test]
    fn delete_game_removes_title_folders_that_end_up_empty() {
        let fs = MemFs::default();
        fs.add_file(&format!("{GAME_DIR}/exefs/main"));
        fs.add_file(&format!("{}/switch2/shaders.spvpack", title_dir(TID)));

        delete_game(&fs, &game(GAME_DIR)).unwrap();

        assert!(!fs.exists(&title_dir(TID)));
        assert!(fs.is_dir("/kanso"));
    }

    #[test]
    fn only_game_folders_inside_switch1_and_switch2_can_be_deleted() {
        assert!(can_delete_game(&game(GAME_DIR)));
        assert!(can_delete_game(&game("/games/switch2/Zelda Breath of the Wild")));
        for path in [
            "/games/switch1",
            "/games/switch1/",
            "/games/switch2",
            "/games",
            "/games/homebrew/app",
            "/games/switch1/../switch2",
            "/games/switch1//x",
            "/kanso/0100a3501946e000",
            "",
        ] {
            assert!(!can_delete_game(&game(path)), "{path}");
        }
        let mut nsp = game("/games/switch1/Smash.nsp");
        nsp.format = GameFormat::Nsp;
        assert!(!can_delete_game(&nsp));
        assert!(!overview_rows(&nsp).contains(&OverviewRow::DeleteGame));

        let fs = card();
        assert!(delete_game(&fs, &game("/games/switch1")).is_err());
        assert!(fs.exists(GAME_DIR));
    }

    /// The row asks first: Cancel is focused, and it deletes nothing.
    #[test]
    fn cancel_in_the_delete_dialog_deletes_nothing() {
        let fs = card();
        let before = fs.all_paths();
        let mut app = app_on_delete_row(&fs);

        press(&mut app, &fs, &[InputAction::Activate]);
        assert_eq!(app.modal, Some(ModalState::DeleteGameConfirm { game_idx: 0, focused: 1 }));
        press(&mut app, &fs, &[InputAction::Activate]);

        assert_eq!(app.modal, None);
        assert_eq!(app.screen, Screen::GamePage);
        assert_eq!(fs.all_paths(), before);

        // B closes the dialog too.
        press(&mut app, &fs, &[InputAction::Activate, InputAction::Back]);
        assert_eq!(app.modal, None);
        assert_eq!(fs.all_paths(), before);
    }

    #[test]
    fn delete_dialog_names_the_game_and_says_the_saves_stay() {
        let fs = card();
        let mut app = app_on_delete_row(&fs);

        press(&mut app, &fs, &[InputAction::Activate]);

        let text = modal_text(&app);
        assert!(text.contains("Delete Game?"), "{text}");
        assert!(text.contains("Super Smash Bros. Ultimate"), "{text}");
        assert!(text.contains("shader"), "{text}");
        assert!(text.contains("save"), "{text}");
    }

    #[test]
    fn confirming_the_delete_dialog_deletes_the_game_and_goes_back_to_the_library() {
        let fs = card();
        let mut app = app_on_delete_row(&fs);

        press(&mut app, &fs, &[InputAction::Activate, InputAction::Left, InputAction::Activate]);

        assert_eq!(app.modal, None);
        assert_eq!(app.screen, Screen::Home);
        assert!(!fs.exists(GAME_DIR));
        assert_eq!(fs.all_paths(), kept_paths());
        assert!(app.toast_msg.contains("Deleted Super Smash Bros. Ultimate"), "{}", app.toast_msg);
        // The library was scanned again: the deleted game is not in it.
        assert!(app.games.iter().all(|g| g.path != GAME_DIR));
    }

    /// "Delete Game" is the last row of the Overview tab; the Launch tab does not have it.
    #[test]
    fn delete_game_is_on_the_overview_tab_and_not_on_the_launch_tab() {
        use crate::draw::{DrawCmd, DrawList};
        use crate::font::FontAtlas;
        use crate::game_settings::{
            GameDisplayMode, GameFpsCaps, GameFpsMode, GameGraphicsPreset, GameLanguage, GameUpscaler,
            Switch2LaunchMode,
        };
        use crate::launch::RomEmulator;
        use crate::views::game_page::draw_game_page;

        let g = game(GAME_DIR);
        assert_eq!(overview_rows(&g).last(), Some(&OverviewRow::DeleteGame));
        assert_eq!(
            launch_rows(&g),
            vec![
                LaunchRow::FrameRate,
                LaunchRow::Graphics,
                LaunchRow::Upscaler,
                LaunchRow::Display,
                LaunchRow::Language,
                LaunchRow::ImportSave,
            ]
        );

        let mut fonts = FontAtlas::new();
        let shows_delete = |tab: GameTab, fonts: &mut FontAtlas| {
            let mut dl = DrawList::default();
            dl.clear(1920.0, 1080.0);
            draw_game_page(
                &mut dl,
                fonts,
                &g,
                None,
                tab,
                0,
                RomEmulator::default(),
                GameFpsMode::Fps60,
                GameFpsCaps::default(),
                GameDisplayMode::Docked,
                GameGraphicsPreset::Auto,
                GameUpscaler::Auto,
                Switch2LaunchMode::Direct,
                GameLanguage::Auto,
            );
            dl.cmds.iter().any(|c| matches!(c, DrawCmd::Text { text, .. } if text == "Delete Game"))
        };
        assert!(shows_delete(GameTab::Overview, &mut fonts));
        assert!(!shows_delete(GameTab::Launch, &mut fonts));
    }
}
