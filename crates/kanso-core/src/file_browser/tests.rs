use super::*;
use alloc::collections::BTreeMap;
use alloc::string::ToString;
use core::cell::RefCell;

/// In-memory file system. Keys are full paths; `None` is a folder.
struct FakeFs {
    nodes: RefCell<BTreeMap<String, Option<u64>>>,
    locked: Vec<String>,
    /// Card size for `disk_space`. Free space is this minus all file sizes. `None`: the host cannot tell.
    card_size: Option<u64>,
}

impl FakeFs {
    fn new() -> Self {
        Self { nodes: RefCell::new(BTreeMap::new()), locked: Vec::new(), card_size: None }
    }

    fn dir(&self, path: &str) {
        self.nodes.borrow_mut().insert(path.to_string(), None);
    }

    fn file(&self, path: &str, size: u64) {
        self.nodes.borrow_mut().insert(path.to_string(), Some(size));
    }

    fn has(&self, path: &str) -> bool {
        self.nodes.borrow().contains_key(path)
    }

    fn children(&self, dir: &str) -> Vec<DirEntry> {
        let prefix = if dir == "/" { String::from("/") } else { format!("{dir}/") };
        self.nodes
            .borrow()
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix) && k.len() > prefix.len() && !k[prefix.len()..].contains('/'))
            .map(|(k, v)| DirEntry { name: k[prefix.len()..].to_string(), is_dir: v.is_none(), size: v.unwrap_or(0) })
            .collect()
    }
}

impl PlatformFs for FakeFs {
    fn exists(&self, path: &str) -> bool {
        self.has(path)
    }
    fn is_dir(&self, path: &str) -> bool {
        matches!(self.nodes.borrow().get(path), Some(None))
    }
    fn read_dir(&self, path: &str) -> Vec<DirEntry> {
        // Like the device: no sizes in the fast listing.
        self.children(path)
            .into_iter()
            .map(|mut e| {
                e.size = 0;
                e
            })
            .collect()
    }
    fn read_dir_sized(&self, path: &str) -> Vec<DirEntry> {
        self.children(path)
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
    fn remove_file(&self, path: &str) -> bool {
        self.delete_file(path).is_ok()
    }
    fn remove_dir_all(&self, _path: &str) -> bool {
        false
    }
    fn rename(&self, _from: &str, _to: &str) -> bool {
        false
    }
    fn delete_file(&self, path: &str) -> Result<(), String> {
        if self.locked.iter().any(|l| l == path) {
            return Err(String::from("file is in use"));
        }
        match self.nodes.borrow_mut().remove(path) {
            Some(_) => Ok(()),
            None => Err(String::from("not found")),
        }
    }
    fn disk_space(&self, _path: &str) -> Option<DiskSpace> {
        let total = self.card_size?;
        let used: u64 = self.nodes.borrow().values().map(|v| v.unwrap_or(0)).sum();
        Some(DiskSpace { total, free: total.saturating_sub(used) })
    }
    fn delete_empty_dir(&self, path: &str) -> Result<(), String> {
        if !self.children(path).is_empty() {
            return Err(String::from("folder is not empty"));
        }
        match self.nodes.borrow_mut().remove(path) {
            Some(_) => Ok(()),
            None => Err(String::from("not found")),
        }
    }
}

fn sample_fs() -> FakeFs {
    let fs = FakeFs::new();
    fs.dir("/games");
    fs.dir("/games/switch1");
    fs.dir("/games/switch1/Junk");
    fs.dir("/games/switch1/Junk/exefs");
    fs.file("/games/switch1/Junk/exefs/main", 4096);
    fs.file("/games/switch1/Junk/romfs.bin", 10 * 1024 * 1024);
    fs.dir("/kanso");
    fs.file("/kanso/hbl.bin", 100);
    fs.file("/kanso/settings.ini", 20);
    fs.dir("/switch");
    fs.dir("/switch/kanso");
    fs.file("/switch/kanso/kanso.nro", 1000);
    fs.file("/b.txt", 5);
    fs.file("/A.txt", 7);
    fs.dir("/zeta");
    fs.dir("/Alpha");
    fs
}

fn names(b: &FileBrowser) -> Vec<&str> {
    b.entries.iter().map(|e| e.name.as_str()).collect()
}

fn run_job(b: &mut FileBrowser, fs: &FakeFs) -> String {
    for _ in 0..1000 {
        if let Some(msg) = b.tick(fs) {
            return msg;
        }
    }
    String::from("job did not end")
}

fn focus(b: &mut FileBrowser, name: &str) {
    b.focused = b.entries.iter().position(|e| e.name == name).unwrap();
}

#[test]
fn listing_puts_folders_first_then_files_by_name_with_sizes() {
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    assert_eq!(b.dir, "/");
    assert_eq!(names(&b), ["Alpha", "games", "kanso", "switch", "zeta", "A.txt", "b.txt"]);
    let a = b.entries.iter().find(|e| e.name == "A.txt").unwrap();
    assert_eq!(a.size, 7);
}

#[test]
fn paths_join_and_parent() {
    assert_eq!(join_path("/", "a"), "/a");
    assert_eq!(join_path("/a/", "b"), "/a/b");
    assert_eq!(parent_path("/a/b").as_deref(), Some("/a"));
    assert_eq!(parent_path("/a").as_deref(), Some("/"));
    assert_eq!(parent_path("/"), None);
    assert_eq!(file_name("/a/b"), "b");
    assert_eq!(display_path("/"), "sdmc:/");
    assert_eq!(display_path("/kanso"), "sdmc:/kanso");
    assert_eq!(format_size(5), "5 B");
    assert_eq!(format_size(10 * 1024 * 1024), "10.0 MB");
    assert_eq!(format_size(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
}

#[test]
fn enter_folder_and_go_up_focuses_the_folder_we_left() {
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    focus(&mut b, "games");
    assert_eq!(b.handle_action(InputAction::Activate, &fs), FilesOutcome::Stay);
    assert_eq!(b.dir, "/games");
    assert_eq!(names(&b), ["switch1"]);
    b.handle_action(InputAction::Activate, &fs);
    assert_eq!(b.dir, "/games/switch1");
    assert_eq!(b.handle_action(InputAction::Back, &fs), FilesOutcome::Stay);
    assert_eq!(b.dir, "/games");
    assert_eq!(b.handle_action(InputAction::Back, &fs), FilesOutcome::Stay);
    assert_eq!(b.dir, "/");
    assert_eq!(b.focused_entry().unwrap().name, "games");
    assert_eq!(b.handle_action(InputAction::Back, &fs), FilesOutcome::Leave);
}

#[test]
fn activate_on_a_file_does_nothing_and_scrolling_clamps() {
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, Vec::new());
    focus(&mut b, "b.txt");
    b.handle_action(InputAction::Activate, &fs);
    assert_eq!(b.dir, "/");
    b.handle_action(InputAction::Down, &fs);
    assert_eq!(b.focused, b.entries.len() - 1);
    b.handle_action(InputAction::PrevTab, &fs);
    assert_eq!(b.focused, 0);
    b.handle_action(InputAction::NextTab, &fs);
    assert_eq!(b.focused, b.entries.len() - 1);
}

#[test]
fn protected_paths_and_root_are_refused() {
    let p = protected_paths();
    assert!(check_delete("/", &p).is_err());
    assert!(check_delete("sdmc:/", &p).is_err());
    assert!(check_delete("/switch/kanso/kanso.nro", &p).is_err());
    assert!(check_delete("/KANSO/HBL.BIN", &p).is_err());
    // Protected even when Kanso is not the default launcher.
    assert!(check_delete("/hbmenu.nro", &p).is_err());
    assert!(check_delete("/kanso/settings.ini", &p).is_ok());

    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, p);
    focus(&mut b, "kanso");
    b.handle_action(InputAction::Activate, &fs);
    focus(&mut b, "hbl.bin");
    match b.handle_action(InputAction::Options, &fs) {
        FilesOutcome::Toast(msg) => assert!(msg.contains("hbl.bin")),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(b.dialog.is_none());
    assert!(fs.has("/kanso/hbl.bin"));
}

#[test]
fn confirm_defaults_to_cancel_and_cancel_keeps_the_item() {
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    focus(&mut b, "b.txt");
    b.handle_action(InputAction::Options, &fs);
    match &b.dialog {
        Some(FilesDialog::Confirm { target, focused }) => {
            assert_eq!(*focused, 1);
            assert_eq!(target.path, "/b.txt");
            assert!(!target.is_dir);
        }
        other => panic!("expected confirm, got {other:?}"),
    }
    b.handle_action(InputAction::Activate, &fs);
    assert!(b.dialog.is_none());
    assert!(b.tick(&fs).is_none());
    assert!(fs.has("/b.txt"));

    b.handle_action(InputAction::Options, &fs);
    b.handle_action(InputAction::Back, &fs);
    assert!(b.dialog.is_none());
    assert!(fs.has("/b.txt"));
}

#[test]
fn delete_file_then_list_is_read_again() {
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    focus(&mut b, "b.txt");
    b.handle_action(InputAction::Options, &fs);
    b.handle_action(InputAction::Left, &fs);
    b.handle_action(InputAction::Activate, &fs);
    assert_eq!(b.dialog, Some(FilesDialog::Deleting));
    let msg = run_job(&mut b, &fs);
    assert_eq!(msg, "Deleted \"b.txt\"");
    assert!(!fs.has("/b.txt"));
    assert!(!names(&b).contains(&"b.txt"));
    assert!(b.dialog.is_none());
    assert!(b.changed);
    assert_eq!(b.status.as_ref().map(|s| s.is_error), Some(false));
}

#[test]
fn delete_folder_removes_everything_in_it_over_several_frames() {
    let fs = sample_fs();
    for i in 0..40 {
        fs.file(&format!("/games/switch1/Junk/f{i}"), 1);
    }
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    b.dir = String::from("/games/switch1");
    b.reload(&fs);
    focus(&mut b, "Junk");
    b.handle_action(InputAction::Options, &fs);
    b.activate_dialog_button(0);
    // The first frame does not finish a 44 item tree.
    assert!(b.tick(&fs).is_none());
    let msg = run_job(&mut b, &fs);
    assert_eq!(msg, "Deleted folder \"Junk\" (44 item(s))");
    assert!(!fs.has("/games/switch1/Junk"));
    assert!(b.entries.is_empty());
    assert!(fs.has("/games/switch1"));
}

#[test]
fn failed_file_delete_names_the_item_and_reason() {
    let mut fs = sample_fs();
    fs.locked.push(String::from("/A.txt"));
    let mut b = FileBrowser::new();
    b.open(&fs, Vec::new());
    focus(&mut b, "A.txt");
    b.handle_action(InputAction::Options, &fs);
    b.activate_dialog_button(0);
    let msg = run_job(&mut b, &fs);
    assert_eq!(msg, "Could not delete \"A.txt\": file is in use");
    assert!(fs.has("/A.txt"));
    assert!(!b.changed);
    assert_eq!(b.status.as_ref().map(|s| s.is_error), Some(true));
}

#[test]
fn partial_folder_delete_reports_counts_and_first_failure() {
    let mut fs = sample_fs();
    fs.locked.push(String::from("/games/switch1/Junk/romfs.bin"));
    let mut b = FileBrowser::new();
    b.open(&fs, Vec::new());
    focus(&mut b, "games");
    b.handle_action(InputAction::Options, &fs);
    b.activate_dialog_button(0);
    let msg = run_job(&mut b, &fs);
    assert!(msg.starts_with("Folder \"games\" only partly deleted: 2 removed, 1 failed."), "{msg}");
    assert!(msg.contains("sdmc:/games/switch1/Junk/romfs.bin: file is in use"), "{msg}");
    assert!(fs.has("/games/switch1/Junk/romfs.bin"));
    assert!(!fs.has("/games/switch1/Junk/exefs"));
    assert!(b.changed);
}

#[test]
fn folder_delete_keeps_protected_files_inside() {
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    focus(&mut b, "kanso");
    b.handle_action(InputAction::Options, &fs);
    b.activate_dialog_button(0);
    let msg = run_job(&mut b, &fs);
    assert_eq!(msg, "Deleted \"kanso\" except 1 protected item(s) the system needs");
    assert!(fs.has("/kanso/hbl.bin"));
    assert!(!fs.has("/kanso/settings.ini"));
}

#[test]
fn stop_ends_the_job_early() {
    let fs = sample_fs();
    for i in 0..100 {
        fs.file(&format!("/zeta/f{i}"), 1);
    }
    let mut b = FileBrowser::new();
    b.open(&fs, Vec::new());
    focus(&mut b, "zeta");
    b.handle_action(InputAction::Options, &fs);
    b.activate_dialog_button(0);
    assert!(b.tick(&fs).is_none());
    b.handle_action(InputAction::Back, &fs);
    let msg = run_job(&mut b, &fs);
    assert!(msg.starts_with("Stopped: "), "{msg}");
    assert!(fs.has("/zeta"));
    assert!(b.dialog.is_none());
}

#[test]
fn default_trait_methods_use_the_basic_calls() {
    struct Basic;
    impl PlatformFs for Basic {
        fn exists(&self, _p: &str) -> bool {
            false
        }
        fn is_dir(&self, _p: &str) -> bool {
            false
        }
        fn read_dir(&self, p: &str) -> Vec<DirEntry> {
            if p == "/full" {
                alloc::vec![DirEntry { name: String::from("x"), is_dir: false, size: 0 }]
            } else {
                Vec::new()
            }
        }
        fn read_file(&self, _p: &str) -> Option<Vec<u8>> {
            None
        }
        fn write_file(&self, _p: &str, _d: &[u8]) -> bool {
            false
        }
        fn create_dir_all(&self, _p: &str) -> bool {
            false
        }
        fn remove_file(&self, p: &str) -> bool {
            p == "/ok"
        }
        fn remove_dir_all(&self, p: &str) -> bool {
            p == "/empty"
        }
        fn rename(&self, _f: &str, _t: &str) -> bool {
            false
        }
    }
    let fs = Basic;
    assert!(fs.delete_file("/ok").is_ok());
    assert!(fs.delete_file("/no").is_err());
    assert!(fs.delete_empty_dir("/empty").is_ok());
    assert_eq!(fs.delete_empty_dir("/full"), Err(String::from("folder is not empty")));
    assert_eq!(fs.read_dir_sized("/full").len(), 1);
}

struct NoSys;
impl crate::platform::PlatformSys for NoSys {
    fn log(&self, _msg: &str) {}
    fn launch_application(&self, _tid: u64) -> Result<(), String> {
        Ok(())
    }
    fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
        Ok(())
    }
    fn request_exit(&self) {}
}

fn press(app: &mut crate::app::KansoApp, fs: &FakeFs, events: &[InputAction]) {
    let input = crate::platform::FrameInput { events: events.to_vec(), ..Default::default() };
    app.update(&input, fs, &NoSys);
}

#[test]
fn settings_opens_files_and_delete_shows_a_toast() {
    use crate::app::{KansoApp, Screen};
    let fs = sample_fs();
    let mut app = KansoApp::new(&fs, &NoSys, false);
    app.modal = None;
    app.screen = Screen::Settings;
    app.settings_row = 0;
    press(&mut app, &fs, &[InputAction::Down; 12]);
    assert_eq!(app.settings_row, 10);
    press(&mut app, &fs, &[InputAction::Activate]);
    assert_eq!(app.screen, Screen::Files);
    assert_eq!(app.files.dir, "/");

    let idx = app.files.entries.iter().position(|e| e.name == "b.txt").unwrap();
    app.files.focused = idx;
    // Y opens the confirm dialog; A on the default button cancels.
    press(&mut app, &fs, &[InputAction::Options, InputAction::Activate]);
    assert!(fs.has("/b.txt"));
    // Y, Left to Delete, A. The job runs in the same frame's tick.
    press(&mut app, &fs, &[InputAction::Options, InputAction::Left, InputAction::Activate]);
    assert!(!fs.has("/b.txt"));
    assert_eq!(app.toast_msg, "Deleted \"b.txt\"");
    assert!(app.files.changed);

    // B at the root goes back to Settings and the library is rescanned once.
    press(&mut app, &fs, &[InputAction::Back]);
    assert_eq!(app.screen, Screen::Settings);
    assert!(!app.files.changed);
}

#[test]
fn settings_files_row_fits_on_the_handheld_canvas() {
    use crate::app::virtual_canvas;
    use crate::views::settings::draw_settings_page;
    let (w, h) = virtual_canvas(1280.0, 720.0, true);
    let mut fonts = crate::font::FontAtlas::new();
    let mut dl = crate::draw::DrawList::default();
    dl.clear(w, h);
    let status = crate::platform::UsbMtpStatus::default();
    let hits = draw_settings_page(
        &mut dl,
        &mut fonts,
        None,
        0,
        crate::views::common::HomeMode::ConsoleHome,
        crate::layeredfs::GameSortOrder::Alphabetical,
        "/games",
        "0100000000010000",
        false,
        false,
        false,
        false,
        &status,
        1280,
        720,
        true,
        10,
    );
    assert_eq!(hits.rows.len(), 11);
    assert!(hits.rows[10].y + hits.rows[10].h < h - 76.0);
}

#[test]
fn files_page_draws_rows_and_the_confirm_dialog() {
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    let mut fonts = crate::font::FontAtlas::new();
    let mut dl = crate::draw::DrawList::default();
    dl.clear(1920.0, 1080.0);
    let hits = crate::views::files::draw_files_page(&mut dl, &mut fonts, None, &b);
    assert_eq!(hits.rows.len(), b.entries.len());
    assert!(hits.dialog.is_none());

    focus(&mut b, "games");
    b.handle_action(InputAction::Options, &fs);
    dl.clear(1920.0, 1080.0);
    let hits = crate::views::files::draw_files_page(&mut dl, &mut fonts, None, &b);
    assert_eq!(hits.dialog.map(|d| d.buttons.len()), Some(2));
}

#[test]
fn long_folder_list_only_draws_rows_that_fit() {
    let fs = FakeFs::new();
    for i in 0..200 {
        fs.file(&format!("/f{i:03}"), 1);
    }
    let mut b = FileBrowser::new();
    b.open(&fs, Vec::new());
    b.focused = 150;
    let mut fonts = crate::font::FontAtlas::new();
    let mut dl = crate::draw::DrawList::default();
    dl.clear(1920.0, 1080.0);
    let hits = crate::views::files::draw_files_page(&mut dl, &mut fonts, None, &b);
    assert!(hits.rows.len() < 20);
    assert!(hits.rows.iter().any(|(i, _)| *i == 150));
    assert!(hits.rows.iter().all(|(_, r)| r.y + r.h < 1080.0 - 76.0));
}

#[test]
fn every_protected_entry_is_refused() {
    let p = protected_paths();
    for path in [
        // Trees: the folder itself, something inside, other case.
        "/kaihen",
        "/kaihen/contents/0100000000010000/exefs/main",
        "/KAIHEN/x",
        "/switch/kanso",
        "/switch/kanso/kanso-loader.nro",
        "/switch/kanso/nx2-game.nro",
        "/Switch/Kanso/KANSO.NRO",
        "/switch/hbmenu",
        "/switch/hbmenu/hbmenu.nro",
        "/SWITCH/HBMENU/",
        // Files.
        "/hbmenu.nro",
        "/HBMENU.NRO",
        "/kanso/hbl.bin",
        "/kanso/.default_launcher",
        "/Kanso/.Default_Launcher",
        "sdmc:/kaihen/contents",
    ] {
        assert!(check_delete(path, &p).is_err(), "{path} must be refused");
    }
}

#[test]
fn look_alike_names_are_not_protected() {
    let p = protected_paths();
    for path in [
        "/kaihen2",
        "/kaihen2/contents",
        "/kaihen.bak",
        "/switch/kanso-old",
        "/switch/kanso-old/kanso.nro",
        "/switch/hbmenu2",
        "/hbmenu.nro.bak",
        "/hbmenu",
        "/kanso",
        "/kanso/hbl.bin.old",
        "/kanso/settings.ini",
        "/switch",
        "/switch/mgba.nro",
    ] {
        assert!(check_delete(path, &p).is_ok(), "{path} must not be protected");
    }
}

#[test]
fn protected_folder_can_be_browsed_but_not_deleted() {
    let fs = sample_fs();
    fs.dir("/kaihen");
    fs.dir("/kaihen/contents");
    fs.file("/kaihen/contents/a.bin", 3);
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    focus(&mut b, "kaihen");
    assert!(matches!(b.handle_action(InputAction::Options, &fs), FilesOutcome::Toast(_)));
    assert!(b.dialog.is_none());
    b.handle_action(InputAction::Activate, &fs);
    assert_eq!(b.dir, "/kaihen");
    b.handle_action(InputAction::Activate, &fs);
    assert_eq!(names(&b), ["a.bin"]);
    assert!(matches!(b.handle_action(InputAction::Options, &fs), FilesOutcome::Toast(_)));
    assert!(fs.has("/kaihen/contents/a.bin"));
}

#[test]
fn deleting_switch_keeps_protected_trees_complete() {
    let fs = sample_fs();
    fs.file("/switch/kanso/kanso-loader.nro", 10);
    fs.file("/switch/kanso/nx2-game.nro", 10);
    fs.dir("/switch/hbmenu");
    fs.file("/switch/hbmenu/hbmenu.nro", 10);
    fs.dir("/switch/kanso-old");
    fs.file("/switch/kanso-old/kanso.nro", 10);
    fs.file("/switch/mgba.nro", 10);
    fs.dir("/switch/mgba");
    fs.file("/switch/mgba/cfg.ini", 1);
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    focus(&mut b, "switch");
    b.handle_action(InputAction::Options, &fs);
    assert!(matches!(b.dialog, Some(FilesDialog::Confirm { .. })));
    b.activate_dialog_button(0);
    let msg = run_job(&mut b, &fs);
    assert_eq!(msg, "Deleted \"switch\" except 2 protected item(s) the system needs");
    for kept in [
        "/switch",
        "/switch/kanso",
        "/switch/kanso/kanso.nro",
        "/switch/kanso/kanso-loader.nro",
        "/switch/kanso/nx2-game.nro",
        "/switch/hbmenu",
        "/switch/hbmenu/hbmenu.nro",
    ] {
        assert!(fs.has(kept), "{kept} must stay");
    }
    for gone in ["/switch/kanso-old", "/switch/kanso-old/kanso.nro", "/switch/mgba.nro", "/switch/mgba"] {
        assert!(!fs.has(gone), "{gone} must be deleted");
    }
}

#[test]
fn pick_mode_starts_in_the_given_folder_and_y_picks_the_folder_the_user_is_in() {
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open_pick(&fs, "/games/switch1", "Junk");
    assert!(b.is_picking());
    assert_eq!(b.dir, "/games/switch1");
    focus(&mut b, "Junk");
    b.handle_action(InputAction::Activate, &fs);
    // Y picks; nothing is deleted and no dialog opens.
    assert_eq!(b.handle_action(InputAction::Options, &fs), FilesOutcome::Picked(String::from("/games/switch1/Junk")));
    assert!(b.dialog.is_none());
    assert!(fs.has("/games/switch1/Junk/exefs/main"));

    // A start folder that is not there opens at the root.
    b.open_pick(&fs, "/nx2-flow/0100000000010000", "Junk");
    assert_eq!(b.dir, "/");
    assert_eq!(b.handle_action(InputAction::Back, &fs), FilesOutcome::Leave);

    // Opening the browser from Settings leaves pick mode.
    b.open(&fs, protected_paths());
    assert!(!b.is_picking());
}

#[test]
fn space_text_shows_used_of_total_and_free() {
    const GB: u64 = 1024 * 1024 * 1024;
    let space = DiskSpace { total: 238 * GB + GB / 5, free: 119 * GB + GB * 4 / 5 };
    assert_eq!(space.used(), 118 * GB + GB * 2 / 5);
    assert_eq!(space_text(&space), (String::from("118.4 GB of 238.2 GB used"), String::from("119.8 GB free")));
    assert!(!space_is_low(&space));

    // A card that reports more free than total does not wrap around.
    let odd = DiskSpace { total: 10, free: 20 };
    assert_eq!(odd.used(), 0);
    assert_eq!(odd.used_fraction(), 0.0);
    assert_eq!(DiskSpace::default().used_fraction(), 0.0);

    let full = DiskSpace { total: 100 * GB, free: 5 * GB };
    assert!((full.used_fraction() - 0.95).abs() < 1e-4);
    assert!(space_is_low(&full));
    assert!(!space_is_low(&DiskSpace::default()));
}

#[test]
fn space_is_read_on_open_and_again_after_a_delete() {
    let mut fs = sample_fs();
    let mut b = FileBrowser::new();

    // A host that cannot tell the size: nothing to show.
    b.open(&fs, protected_paths());
    assert_eq!(b.space, None);

    // A card that reports size 0 counts as unknown too.
    fs.card_size = Some(0);
    b.open(&fs, protected_paths());
    assert_eq!(b.space, None);

    let total = 64 * 1024 * 1024;
    fs.card_size = Some(total);
    b.open(&fs, protected_paths());
    let before = b.space.expect("space is read on open");
    assert_eq!(before.total, total);

    // Folder changes do not read it again.
    focus(&mut b, "games");
    b.handle_action(InputAction::Activate, &fs);
    fs.file("/games/new.bin", 1024);
    b.handle_action(InputAction::Back, &fs);
    assert_eq!(b.space, Some(before));

    // A delete that removed something reads it again.
    b.dir = String::from("/games/switch1");
    b.reload(&fs);
    focus(&mut b, "Junk");
    b.handle_action(InputAction::Options, &fs);
    b.handle_action(InputAction::Left, &fs);
    b.handle_action(InputAction::Activate, &fs);
    run_job(&mut b, &fs);
    let after = b.space.expect("space is read after a delete");
    assert_eq!(after.free, before.free - 1024 + 4096 + 10 * 1024 * 1024);

    // Pick mode shows it as well.
    b.open_pick(&fs, "/games", "Junk");
    assert_eq!(b.space, Some(after));
}

/// The texts the files page drew, as (text, y, max_lines).
fn drawn_texts(dl: &crate::draw::DrawList) -> Vec<(String, f32, u16)> {
    dl.cmds
        .iter()
        .filter_map(|c| match c {
            crate::draw::DrawCmd::Text { text, y, max_lines, .. } => Some((text.clone(), *y, *max_lines)),
            _ => None,
        })
        .collect()
}

#[test]
fn files_page_draws_the_sd_card_space_above_the_hint_bar() {
    use crate::views::files::{draw_files_page, SPACE_CARD_HEIGHT};
    const GB: u64 = 1024 * 1024 * 1024;
    let fs = sample_fs();
    let mut b = FileBrowser::new();
    b.open(&fs, protected_paths());
    let mut fonts = crate::font::FontAtlas::new();
    let mut dl = crate::draw::DrawList::default();

    // Without a size, nothing about the SD card is drawn.
    dl.clear(1920.0, 1080.0);
    draw_files_page(&mut dl, &mut fonts, None, &b);
    assert!(!drawn_texts(&dl).iter().any(|(t, _, _)| t == "SD Card"));

    b.space = Some(DiskSpace { total: 238 * GB + GB / 5, free: 119 * GB + GB * 4 / 5 });
    b.set_status(String::from("A long status line"), false);
    // The canvases the app draws on: docked and handheld.
    for handheld in [false, true] {
        let (w, h) = crate::app::virtual_canvas(1920.0, 1080.0, handheld);
        dl.clear(w, h);
        draw_files_page(&mut dl, &mut fonts, None, &b);
        let texts = drawn_texts(&dl);
        let label_y = texts.iter().find(|(t, _, _)| t == "SD Card").map(|(_, y, _)| *y).expect("label");
        assert!(texts.iter().any(|(t, _, _)| t == "118.4 GB of 238.2 GB used"), "h={h}");
        assert!(texts.iter().any(|(t, _, _)| t == "119.8 GB free"), "h={h}");
        let card_y = label_y - 18.0;
        assert!(card_y + SPACE_CARD_HEIGHT <= h - 76.0, "card must end above the hint bar, h={h}");
        // The status keeps at least one line and ends above the card.
        let (_, st_y, st_lines) = texts.iter().find(|(t, _, _)| t == "A long status line").cloned().expect("status");
        assert!(st_lines >= 1, "h={h}");
        assert!(st_y + f32::from(st_lines) * 22.0 <= card_y, "status must end above the card, h={h}");
    }
}
