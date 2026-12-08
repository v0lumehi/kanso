//! Takes a game's save from another launcher once, so that a user who comes from it plays on from the same save.
//!
//! Kanso's direct loader keeps a title's save in `/kanso/<title id>/save/`: the game's own files as a plain tree, one save
//! for all users (`kanso-loader` `entry.rs`, the `save_dir` of the runtime config).
//!
//! nx2-flow (github.com/Olmectron/nx2-flow, `docs/wiki/FAQ.md` "Where are my saves?") keeps its saves in
//! `/nx2-flow/<title id>/`, also as plain trees:
//! - `lfs-save/<user id>/` when the game ran through LayeredFS (nx2-flow's default for game folders). The user id is 32
//!   lower-case hex digits.
//! - `save/` when the game ran with nx2-flow's game loader (one save for all users, as Kanso's).
//!
//! Other slots that the user named (`lfs-saves/<slot>/`, `saves/<slot>/`) are not taken: the default slot is the one in use.
//!
//! When Kanso has no save of its own for the title (its folder is missing or empty), the first place of [`SOURCES`] that
//! holds a save is copied into Kanso's folder. The other launcher's files are not changed, so the user can go back to it.
//! The copy is made in a folder next to Kanso's save and renamed into place only when it is complete, so that a copy
//! that stops halfway never looks like a save.
//!
//! For any other place (JKSV or Checkpoint backups, another launcher, another nx2-flow slot or user) the user picks the
//! save folder in the file browser from the game page: [`resolve_picked_save`] and [`import_save_from`]. A save of Kanso
//! that is replaced that way is kept as `save.bak-<n>` next to it.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::platform::PlatformFs;

/// A place where another launcher keeps a title's save.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SaveSource {
    /// nx2-flow, game run through LayeredFS: `/nx2-flow/<tid>/lfs-save/<user id>/` (the first user, by name).
    Nx2FlowLayeredFs,
    /// nx2-flow, game run with its game loader: `/nx2-flow/<tid>/save/`.
    Nx2FlowLoader,
}

/// The places looked at, in order: the first that holds a save is taken.
pub const SOURCES: [SaveSource; 2] = [SaveSource::Nx2FlowLayeredFs, SaveSource::Nx2FlowLoader];

impl SaveSource {
    pub fn label(self) -> &'static str {
        match self {
            SaveSource::Nx2FlowLayeredFs => "nx2-flow (LayeredFS)",
            SaveSource::Nx2FlowLoader => "nx2-flow (game loader)",
        }
    }

    /// The folder of this place that holds the title's save, if there is one with files in it.
    fn find(self, fs: &dyn PlatformFs, tid_hex: &str) -> Option<String> {
        match self {
            SaveSource::Nx2FlowLayeredFs => {
                let users_dir = format!("/nx2-flow/{tid_hex}/lfs-save");
                if !fs.is_dir(&users_dir) {
                    return None;
                }
                let mut users: Vec<String> = fs
                    .read_dir(&users_dir)
                    .into_iter()
                    .filter(|e| e.is_dir && is_user_id(&e.name))
                    .map(|e| e.name)
                    .collect();
                users.sort();
                users
                    .into_iter()
                    .map(|u| format!("{users_dir}/{u}"))
                    .find(|dir| has_entries(fs, dir))
            }
            SaveSource::Nx2FlowLoader => {
                let dir = format!("/nx2-flow/{tid_hex}/save");
                has_entries(fs, &dir).then_some(dir)
            }
        }
    }
}

/// What a save import copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveImport {
    /// The known place it came from; `None` for a folder the user picked.
    pub source: Option<SaveSource>,
    pub from: String,
    pub files: usize,
    /// Where Kanso's save that was there before was kept, when the import replaced one.
    pub backup: Option<String>,
}

/// Kanso's save folder of a title, as the direct loader uses it.
pub fn kanso_save_dir(title_id: u64) -> String {
    format!("/kanso/{title_id:016x}/save")
}

/// True when Kanso has a save of its own for the title (its folder has something in it).
pub fn kanso_has_save(fs: &dyn PlatformFs, title_id: u64) -> bool {
    title_id != 0 && has_entries(fs, &kanso_save_dir(title_id))
}

/// The title id the direct loader names a game's save folder by: the program id of its `exefs/main.npdm`, or
/// `fallback` (the library's id) when that cannot be read.
pub fn save_title_id(fs: &dyn PlatformFs, game_dir: &str, fallback: u64) -> u64 {
    fs.read_file(&format!("{}/exefs/main.npdm", game_dir.trim_end_matches('/')))
        .and_then(|npdm| npdm_program_id(&npdm))
        .unwrap_or(fallback)
}

/// The save of another launcher that [`import_foreign_save`] would take for the title, if any.
pub fn find_foreign_save(fs: &dyn PlatformFs, title_id: u64) -> Option<(SaveSource, String)> {
    if title_id == 0 {
        return None;
    }
    let tid_hex = format!("{title_id:016x}");
    SOURCES.iter().find_map(|s| s.find(fs, &tid_hex).map(|dir| (*s, dir)))
}

/// Copies another launcher's save of the title into Kanso's save folder, when Kanso has no save of its own for it.
///
/// `Ok(None)`: nothing to do (Kanso has a save, or no other launcher has one). `Err`: the copy failed; Kanso's save folder
/// is then as it was before.
pub fn import_foreign_save(fs: &dyn PlatformFs, title_id: u64) -> Result<Option<SaveImport>, String> {
    if title_id == 0 || kanso_has_save(fs, title_id) {
        return Ok(None);
    }
    let Some((source, from)) = find_foreign_save(fs, title_id) else {
        return Ok(None);
    };
    let (files, backup) = copy_into_place(fs, title_id, &from, false)
        .map_err(|err| format!("Could not take the {} save: {err}", source.label()))?;
    Ok(Some(SaveImport { source: Some(source), from, files, backup }))
}

/// The folder whose files are a save, for a folder the user picked in the file browser.
///
/// A folder that holds only user folders (32 hex digits, as nx2-flow's `lfs-save/`) stands for the save in it when there
/// is one user; with several the user has to open one. The error is for the user.
pub fn resolve_picked_save(fs: &dyn PlatformFs, dir: &str) -> Result<String, String> {
    let mut dir = String::from(dir.trim_end_matches('/'));
    if dir.is_empty() {
        return Err(String::from("Open the folder of one game's save, not the SD card root"));
    }
    loop {
        let entries: Vec<_> = fs
            .read_dir(&dir)
            .into_iter()
            .filter(|e| !e.name.is_empty() && e.name != "." && e.name != "..")
            .collect();
        if entries.is_empty() {
            return Err(String::from("This folder is empty. Open the folder that holds the save files."));
        }
        if !entries.iter().all(|e| e.is_dir && is_user_id(&e.name)) {
            return Ok(dir);
        }
        if entries.len() > 1 {
            return Err(format!(
                "This folder holds the saves of {} users. Open the folder of one user.",
                entries.len()
            ));
        }
        dir = format!("{dir}/{}", entries[0].name);
    }
}

/// Copies the save in `from` (a folder the user picked, see [`resolve_picked_save`]) into Kanso's save folder of the
/// title. When Kanso has a save already, `replace` must be true: that save is then kept next to it as `save.bak-<n>`.
/// `Err`: nothing changed. The error is for the user.
pub fn import_save_from(
    fs: &dyn PlatformFs,
    title_id: u64,
    from: &str,
    replace: bool,
) -> Result<SaveImport, String> {
    if title_id == 0 {
        return Err(String::from("This game has no title id, so Kanso has no save folder for it"));
    }
    if kanso_has_save(fs, title_id) && !replace {
        return Err(String::from("Kanso already has a save for this game"));
    }
    let from = String::from(from.trim_end_matches('/'));
    let (files, backup) = copy_into_place(fs, title_id, &from, replace)?;
    Ok(SaveImport { source: None, from, files, backup })
}

/// Copies `from` to `<save>.import`, then puts it in place of Kanso's save folder. A save that is there is renamed to
/// `save.bak-<n>` when `replace` is set; an empty save folder just gives way. Returns the number of files and the backup.
fn copy_into_place(
    fs: &dyn PlatformFs,
    title_id: u64,
    from: &str,
    replace: bool,
) -> Result<(usize, Option<String>), String> {
    let dst = kanso_save_dir(title_id);
    let staging = format!("{dst}.import");
    if overlaps(from, &dst) || overlaps(from, &staging) {
        return Err(String::from("This is Kanso's own save folder of the game. Pick the save to take."));
    }
    if fs.exists(&staging) {
        fs.remove_dir_all(&staging);
    }
    let mut files = 0usize;
    if let Err(err) = copy_tree(fs, from, &staging, &mut files) {
        fs.remove_dir_all(&staging);
        return Err(err);
    }
    let mut backup = None;
    if has_entries(fs, &dst) {
        if !replace {
            fs.remove_dir_all(&staging);
            return Err(String::from("Kanso already has a save for this game"));
        }
        let bak = free_backup_path(fs, &dst);
        if !fs.rename(&dst, &bak) {
            fs.remove_dir_all(&staging);
            return Err(format!("could not move Kanso's save aside to {bak}"));
        }
        backup = Some(bak);
    } else if fs.is_dir(&dst) {
        // The loader makes the folder at start: an empty one gives way to the copy.
        fs.remove_dir_all(&dst);
    }
    if !fs.rename(&staging, &dst) {
        fs.remove_dir_all(&staging);
        if let Some(bak) = &backup {
            fs.rename(bak, &dst);
        }
        return Err(format!("could not move the copy into {dst}"));
    }
    Ok((files, backup))
}

fn free_backup_path(fs: &dyn PlatformFs, dst: &str) -> String {
    let mut n = 1u32;
    loop {
        let p = format!("{dst}.bak-{n}");
        if !fs.exists(&p) {
            return p;
        }
        n += 1;
    }
}

/// True when one path is the other or inside it. FAT names ignore case.
fn overlaps(a: &str, b: &str) -> bool {
    let a = a.trim_end_matches('/').to_ascii_lowercase();
    let b = b.trim_end_matches('/').to_ascii_lowercase();
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

/// The program id in a `main.npdm` (its ACI0's), which the direct loader names the save folder by.
pub fn npdm_program_id(npdm: &[u8]) -> Option<u64> {
    if npdm.len() < 0x80 || &npdm[0..4] != b"META" {
        return None;
    }
    let rd32 = |o: usize| u32::from_le_bytes(npdm[o..o + 4].try_into().unwrap()) as usize;
    let aci_off = rd32(0x70);
    let aci_sz = rd32(0x74);
    if aci_sz < 0x18 || aci_off > npdm.len() || aci_sz > npdm.len() - aci_off {
        return None;
    }
    if &npdm[aci_off..aci_off + 4] != b"ACI0" {
        return None;
    }
    let id = u64::from_le_bytes(npdm[aci_off + 0x10..aci_off + 0x18].try_into().ok()?);
    (id != 0).then_some(id)
}

fn is_user_id(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn has_entries(fs: &dyn PlatformFs, dir: &str) -> bool {
    fs.is_dir(dir) && !fs.read_dir(dir).is_empty()
}

fn copy_tree(fs: &dyn PlatformFs, from: &str, to: &str, files: &mut usize) -> Result<(), String> {
    if !fs.create_dir_all(to) {
        return Err(format!("could not make {to}"));
    }
    for entry in fs.read_dir(from) {
        if entry.name.is_empty() || entry.name == "." || entry.name == ".." {
            continue;
        }
        let src = format!("{from}/{}", entry.name);
        let dst = format!("{to}/{}", entry.name);
        if entry.is_dir {
            copy_tree(fs, &src, &dst, files)?;
        } else {
            let data = fs.read_file(&src).ok_or_else(|| format!("could not read {src}"))?;
            if !fs.write_file(&dst, &data) {
                return Err(format!("could not write {dst}"));
            }
            *files += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{DirEntry, PlatformSys};
    use alloc::collections::{BTreeMap, BTreeSet};
    use alloc::string::ToString;
    use alloc::vec;
    use core::cell::RefCell;

    const TID: u64 = 0x010057D006492000;
    const USER_A: &str = "0123456789abcdef0123456789abcdef";
    const USER_B: &str = "fedcba9876543210fedcba9876543210";

    /// A file tree in memory: folders are kept apart from files, as on the SD card.
    #[derive(Default)]
    struct TreeFs {
        dirs: RefCell<BTreeSet<String>>,
        files: RefCell<BTreeMap<String, Vec<u8>>>,
        /// A path whose write fails, to stop a copy halfway.
        fail_write: Option<String>,
    }

    impl TreeFs {
        fn add_file(&self, path: &str, data: &[u8]) {
            self.add_dirs_above(path);
            self.files.borrow_mut().insert(path.to_string(), data.to_vec());
        }
        fn add_dir(&self, path: &str) {
            self.add_dirs_above(path);
            self.dirs.borrow_mut().insert(path.to_string());
        }
        fn add_dirs_above(&self, path: &str) {
            let mut cur = String::new();
            let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
            for part in &parts[..parts.len().saturating_sub(1)] {
                cur.push('/');
                cur.push_str(part);
                self.dirs.borrow_mut().insert(cur.clone());
            }
        }
        fn file(&self, path: &str) -> Option<Vec<u8>> {
            self.files.borrow().get(path).cloned()
        }
        fn paths_under(&self, dir: &str) -> Vec<String> {
            let prefix = format!("{dir}/");
            let mut out: Vec<String> = self
                .files
                .borrow()
                .keys()
                .filter_map(|p| p.strip_prefix(&prefix).map(String::from))
                .collect();
            out.sort();
            out
        }
    }

    impl PlatformFs for TreeFs {
        fn exists(&self, path: &str) -> bool {
            self.is_dir(path) || self.files.borrow().contains_key(path)
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.borrow().contains(path.trim_end_matches('/'))
        }
        fn read_dir(&self, path: &str) -> Vec<DirEntry> {
            let prefix = format!("{}/", path.trim_end_matches('/'));
            let mut out = Vec::new();
            for d in self.dirs.borrow().iter() {
                if let Some(rest) = d.strip_prefix(&prefix) {
                    if !rest.contains('/') {
                        out.push(DirEntry { name: rest.to_string(), is_dir: true, size: 0 });
                    }
                }
            }
            for (p, data) in self.files.borrow().iter() {
                if let Some(rest) = p.strip_prefix(&prefix) {
                    if !rest.contains('/') {
                        out.push(DirEntry { name: rest.to_string(), is_dir: false, size: data.len() as u64 });
                    }
                }
            }
            out
        }
        fn read_file(&self, path: &str) -> Option<Vec<u8>> {
            self.file(path)
        }
        fn write_file(&self, path: &str, data: &[u8]) -> bool {
            if self.fail_write.as_deref() == Some(path) {
                return false;
            }
            let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            if !self.is_dir(parent) {
                return false;
            }
            self.files.borrow_mut().insert(path.to_string(), data.to_vec());
            true
        }
        fn create_dir_all(&self, path: &str) -> bool {
            self.add_dir(path);
            true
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
        fn rename(&self, from: &str, to: &str) -> bool {
            if self.exists(to) || !self.is_dir(from) {
                return false;
            }
            let prefix = format!("{from}/");
            let moved = |p: &String| format!("{to}{}", &p[from.len()..]);
            let dirs: Vec<String> = self.dirs.borrow().iter().cloned().collect();
            let mut new_dirs = BTreeSet::new();
            for d in dirs {
                new_dirs.insert(if d == from || d.starts_with(&prefix) { moved(&d) } else { d });
            }
            *self.dirs.borrow_mut() = new_dirs;
            let files: Vec<(String, Vec<u8>)> =
                self.files.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            let mut new_files = BTreeMap::new();
            for (k, v) in files {
                new_files.insert(if k.starts_with(&prefix) { moved(&k) } else { k }, v);
            }
            *self.files.borrow_mut() = new_files;
            true
        }
    }

    fn nx2_lfs(user: &str) -> String {
        format!("/nx2-flow/{TID:016x}/lfs-save/{user}")
    }

    #[test]
    fn takes_the_nx2_flow_layeredfs_save_when_kanso_has_none() {
        let fs = TreeFs::default();
        fs.add_file(&format!("{}/system.sav", nx2_lfs(USER_A)), b"SYS");
        fs.add_file(&format!("{}/slots/slot1.sav", nx2_lfs(USER_A)), b"SLOT1");

        let got = import_foreign_save(&fs, TID).unwrap().unwrap();

        assert_eq!(got.source, Some(SaveSource::Nx2FlowLayeredFs));
        assert_eq!(got.from, nx2_lfs(USER_A));
        assert_eq!(got.files, 2);
        let dst = kanso_save_dir(TID);
        assert_eq!(dst, "/kanso/010057d006492000/save");
        assert_eq!(fs.paths_under(&dst), vec!["slots/slot1.sav", "system.sav"]);
        assert_eq!(fs.file(&format!("{dst}/slots/slot1.sav")).unwrap(), b"SLOT1");
        // nx2-flow keeps its save: the user can go back to it.
        assert_eq!(fs.file(&format!("{}/system.sav", nx2_lfs(USER_A))).unwrap(), b"SYS");
        assert!(!fs.exists(&format!("{dst}.import")));
    }

    #[test]
    fn takes_the_nx2_flow_game_loader_save() {
        let fs = TreeFs::default();
        fs.add_file(&format!("/nx2-flow/{TID:016x}/save/data.bin"), b"LOADER");

        let got = import_foreign_save(&fs, TID).unwrap().unwrap();

        assert_eq!(got.source, Some(SaveSource::Nx2FlowLoader));
        assert_eq!(fs.file(&format!("{}/data.bin", kanso_save_dir(TID))).unwrap(), b"LOADER");
    }

    #[test]
    fn layeredfs_save_goes_before_the_game_loader_save_and_the_first_user_with_files_is_taken() {
        let fs = TreeFs::default();
        fs.add_file(&format!("/nx2-flow/{TID:016x}/save/data.bin"), b"LOADER");
        fs.add_dir(&nx2_lfs(USER_A)); // empty: not a save
        fs.add_file(&format!("{}/data.bin", nx2_lfs(USER_B)), b"USER_B");
        fs.add_file(&format!("/nx2-flow/{TID:016x}/lfs-save/not-a-user/data.bin"), b"NO");

        let got = import_foreign_save(&fs, TID).unwrap().unwrap();

        assert_eq!(got.from, nx2_lfs(USER_B));
        assert_eq!(fs.file(&format!("{}/data.bin", kanso_save_dir(TID))).unwrap(), b"USER_B");
    }

    #[test]
    fn a_save_of_kanso_is_never_replaced() {
        let fs = TreeFs::default();
        fs.add_file(&format!("{}/data.bin", nx2_lfs(USER_A)), b"NX2");
        fs.add_file(&format!("{}/data.bin", kanso_save_dir(TID)), b"KANSO");

        assert_eq!(import_foreign_save(&fs, TID).unwrap(), None);
        assert_eq!(fs.file(&format!("{}/data.bin", kanso_save_dir(TID))).unwrap(), b"KANSO");
    }

    #[test]
    fn an_empty_kanso_save_folder_gives_way_to_the_copy() {
        let fs = TreeFs::default();
        fs.add_dir(&kanso_save_dir(TID));
        fs.add_file(&format!("{}/data.bin", nx2_lfs(USER_A)), b"NX2");

        assert!(import_foreign_save(&fs, TID).unwrap().is_some());
        assert_eq!(fs.file(&format!("{}/data.bin", kanso_save_dir(TID))).unwrap(), b"NX2");
    }

    #[test]
    fn other_slots_and_other_titles_are_not_taken() {
        let fs = TreeFs::default();
        fs.add_file(&format!("/nx2-flow/{TID:016x}/lfs-saves/second/{USER_A}/data.bin"), b"SLOT");
        fs.add_file(&format!("/nx2-flow/{TID:016x}/saves/second/data.bin"), b"SLOT");
        fs.add_file(&format!("/nx2-flow/0100000000010000/save/data.bin"), b"OTHER");

        assert_eq!(import_foreign_save(&fs, TID).unwrap(), None);
        assert!(!fs.exists(&kanso_save_dir(TID)));
        assert_eq!(import_foreign_save(&fs, 0).unwrap(), None);
    }

    #[test]
    fn a_copy_that_stops_halfway_leaves_no_save() {
        let fs = TreeFs {
            fail_write: Some(format!("{}.import/b.sav", kanso_save_dir(TID))),
            ..Default::default()
        };
        fs.add_file(&format!("{}/a.sav", nx2_lfs(USER_A)), b"A");
        fs.add_file(&format!("{}/b.sav", nx2_lfs(USER_A)), b"B");

        assert!(import_foreign_save(&fs, TID).is_err());
        assert!(!fs.exists(&kanso_save_dir(TID)));
        assert!(!fs.exists(&format!("{}.import", kanso_save_dir(TID))));
        assert_eq!(fs.file(&format!("{}/b.sav", nx2_lfs(USER_A))).unwrap(), b"B");
    }

    #[test]
    fn a_picked_folder_of_user_folders_stands_for_its_one_user() {
        let fs = TreeFs::default();
        let lfs = format!("/nx2-flow/{TID:016x}/lfs-save");
        fs.add_file(&format!("{lfs}/{USER_A}/data.bin"), b"A");
        assert_eq!(resolve_picked_save(&fs, &lfs).unwrap(), format!("{lfs}/{USER_A}"));
        assert_eq!(resolve_picked_save(&fs, &format!("{lfs}/")).unwrap(), format!("{lfs}/{USER_A}"));

        fs.add_file(&format!("{lfs}/{USER_B}/data.bin"), b"B");
        let err = resolve_picked_save(&fs, &lfs).unwrap_err();
        assert!(err.contains("2 users"), "{err}");
        assert_eq!(resolve_picked_save(&fs, &format!("{lfs}/{USER_B}")).unwrap(), format!("{lfs}/{USER_B}"));
    }

    #[test]
    fn a_picked_folder_with_files_is_the_save_and_empty_or_root_is_refused() {
        let fs = TreeFs::default();
        fs.add_file("/switch/JKSV/Octopath/2026-12-01/data.bin", b"J");
        fs.add_dir("/empty");
        assert_eq!(
            resolve_picked_save(&fs, "/switch/JKSV/Octopath/2026-12-01").unwrap(),
            "/switch/JKSV/Octopath/2026-12-01"
        );
        assert!(resolve_picked_save(&fs, "/empty").is_err());
        assert!(resolve_picked_save(&fs, "/").is_err());
    }

    #[test]
    fn a_picked_save_goes_in_when_kanso_has_none() {
        let fs = TreeFs::default();
        fs.add_file("/switch/JKSV/Octopath/2026-12-01/data.bin", b"JKSV");

        let got = import_save_from(&fs, TID, "/switch/JKSV/Octopath/2026-12-01", false).unwrap();

        assert_eq!(got.source, None);
        assert_eq!(got.files, 1);
        assert_eq!(got.backup, None);
        assert_eq!(fs.file(&format!("{}/data.bin", kanso_save_dir(TID))).unwrap(), b"JKSV");
        assert_eq!(fs.file("/switch/JKSV/Octopath/2026-12-01/data.bin").unwrap(), b"JKSV");
    }

    #[test]
    fn a_picked_save_replaces_kanso_save_only_when_asked_and_keeps_it_as_a_backup() {
        let fs = TreeFs::default();
        let dst = kanso_save_dir(TID);
        fs.add_file(&format!("{dst}/data.bin"), b"KANSO");
        fs.add_dir(&format!("{dst}.bak-1")); // an older backup stays as it is
        fs.add_file("/saves/new/data.bin", b"NEW");

        assert!(import_save_from(&fs, TID, "/saves/new", false).is_err());
        assert_eq!(fs.file(&format!("{dst}/data.bin")).unwrap(), b"KANSO");

        let got = import_save_from(&fs, TID, "/saves/new", true).unwrap();

        let bak = format!("{dst}.bak-2");
        assert_eq!(got.backup.as_deref(), Some(bak.as_str()));
        assert_eq!(fs.file(&format!("{dst}/data.bin")).unwrap(), b"NEW");
        assert_eq!(fs.file(&format!("{bak}/data.bin")).unwrap(), b"KANSO");
        assert!(!fs.exists(&format!("{dst}.import")));
    }

    #[test]
    fn a_backup_of_kanso_can_be_picked_to_go_back_to_it() {
        let fs = TreeFs::default();
        let dst = kanso_save_dir(TID);
        fs.add_file(&format!("{dst}/data.bin"), b"NOW");
        fs.add_file(&format!("{dst}.bak-1/data.bin"), b"BEFORE");

        import_save_from(&fs, TID, &format!("{dst}.bak-1"), true).unwrap();

        assert_eq!(fs.file(&format!("{dst}/data.bin")).unwrap(), b"BEFORE");
        assert_eq!(fs.file(&format!("{dst}.bak-2/data.bin")).unwrap(), b"NOW");
    }

    #[test]
    fn kanso_own_save_folder_or_a_folder_around_it_is_refused() {
        let fs = TreeFs::default();
        let dst = kanso_save_dir(TID);
        fs.add_file(&format!("{dst}/data.bin"), b"KANSO");

        for from in [dst.clone(), format!("{dst}/sub"), format!("/kanso/{TID:016x}"), String::from("/KANSO")] {
            assert!(import_save_from(&fs, TID, &from, true).is_err(), "{from}");
        }
        assert_eq!(fs.file(&format!("{dst}/data.bin")).unwrap(), b"KANSO");
        assert!(!fs.exists(&format!("{dst}.bak-1")));
    }

    #[test]
    fn save_title_id_prefers_the_npdm_and_falls_back_to_the_library_id() {
        let fs = TreeFs::default();
        fs.add_file("/games/a/exefs/main.npdm", &npdm_with_program_id(TID));
        assert_eq!(save_title_id(&fs, "/games/a", 0x1234), TID);
        assert_eq!(save_title_id(&fs, "/games/b", 0x1234), 0x1234);
    }

    fn npdm_with_program_id(id: u64) -> Vec<u8> {
        let mut npdm = vec![0u8; 0x100];
        npdm[0..4].copy_from_slice(b"META");
        npdm[0x70..0x74].copy_from_slice(&0x80u32.to_le_bytes());
        npdm[0x74..0x78].copy_from_slice(&0x40u32.to_le_bytes());
        npdm[0x80..0x84].copy_from_slice(b"ACI0");
        npdm[0x90..0x98].copy_from_slice(&id.to_le_bytes());
        npdm
    }

    #[test]
    fn npdm_program_id_reads_the_aci0() {
        assert_eq!(npdm_program_id(&npdm_with_program_id(TID)), Some(TID));
        assert_eq!(npdm_program_id(&npdm_with_program_id(0)), None);
        assert_eq!(npdm_program_id(b"META"), None);
    }

    struct LaunchSys {
        launched: RefCell<Option<String>>,
    }
    impl PlatformSys for LaunchSys {
        fn log(&self, _msg: &str) {}
        fn launch_application(&self, _title_id: u64) -> Result<(), String> {
            Ok(())
        }
        fn launch_homebrew(&self, path: &str, _argv: &str) -> Result<(), String> {
            *self.launched.borrow_mut() = Some(path.to_string());
            Ok(())
        }
        fn request_exit(&self) {}
    }

    fn game_folder(path: &str, title_id: u64) -> crate::library::GameEntry {
        use crate::library::{GameEntry, GameFormat, GameKind, GameStatus};
        GameEntry {
            id: path.to_string(),
            title_id,
            title: String::from("Octopath Traveler"),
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

    /// The case of the feature: a user comes from nx2-flow and starts the game with Kanso's direct loader. The loader
    /// then finds the nx2-flow save in its own save folder, named by the program id of the game's `main.npdm`.
    #[test]
    fn a_direct_launch_takes_the_nx2_flow_save_into_the_folder_the_loader_reads() {
        use crate::layeredfs::{launch_game, LaunchMode};
        let fs = TreeFs::default();
        fs.add_file("/switch/kanso/kanso-loader.nro", b"NRO");
        let game_dir = "/games/switch1/Octopath";
        fs.add_file(&format!("{game_dir}/exefs/main"), b"NSO");
        fs.add_file(&format!("{game_dir}/exefs/main.npdm"), &npdm_with_program_id(TID));
        fs.add_file(&format!("{}/system.sav", nx2_lfs(USER_A)), b"PROGRESS");
        let sys = LaunchSys { launched: RefCell::new(None) };

        // The library's title id may be a different one (an update's, say): the npdm's is what the loader uses.
        launch_game(&fs, &sys, &game_folder(game_dir, TID | 0x800), "", LaunchMode::DirectNupLoader).unwrap();

        assert_eq!(sys.launched.borrow().as_deref(), Some("/switch/kanso/kanso-loader.nro"));
        assert_eq!(fs.file("/kanso/010057d006492000/save/system.sav").unwrap(), b"PROGRESS");
    }

    #[test]
    fn a_direct_launch_does_not_start_the_game_when_the_save_copy_fails() {
        use crate::layeredfs::{launch_game, LaunchMode};
        let fs = TreeFs {
            fail_write: Some(format!("{}.import/system.sav", kanso_save_dir(TID))),
            ..Default::default()
        };
        fs.add_file("/switch/kanso/kanso-loader.nro", b"NRO");
        let game_dir = "/games/switch1/Octopath";
        fs.add_file(&format!("{game_dir}/exefs/main"), b"NSO");
        fs.add_file(&format!("{}/system.sav", nx2_lfs(USER_A)), b"PROGRESS");
        let sys = LaunchSys { launched: RefCell::new(None) };

        let err = launch_game(&fs, &sys, &game_folder(game_dir, TID), "", LaunchMode::DirectNupLoader).unwrap_err();

        assert!(err.contains("nx2-flow"), "{err}");
        assert_eq!(*sys.launched.borrow(), None);
    }

    fn press(app: &mut crate::app::KansoApp, fs: &TreeFs, sys: &LaunchSys, events: &[crate::platform::InputAction]) {
        let input = crate::platform::FrameInput { events: events.to_vec(), ..Default::default() };
        app.update(&input, fs, sys);
    }

    fn app_on_launch_tab(fs: &TreeFs, sys: &LaunchSys, game_dir: &str) -> crate::app::KansoApp {
        use crate::app::{KansoApp, Screen};
        use crate::views::game_page::GameTab;
        let mut app = KansoApp::new(fs, sys, false);
        app.modal = None;
        app.games = vec![game_folder(game_dir, TID)];
        app.selected = 0;
        app.screen = Screen::GamePage;
        app.game_tab = GameTab::Launch;
        app.game_row = crate::views::game_page::LAUNCH_TAB_SAVE_ROW;
        app
    }

    /// The manual way: "Import Save" on the Launch tab opens the file browser at the game's nx2-flow folder; the user
    /// opens `lfs-save` (one user in it) and presses Y; the save is in Kanso's folder and the game page is back.
    #[test]
    fn import_save_row_picks_a_folder_and_copies_it_into_kanso_save() {
        use crate::app::Screen;
        use crate::platform::InputAction;
        let fs = TreeFs::default();
        let game_dir = "/games/switch1/Octopath";
        fs.add_file(&format!("{game_dir}/exefs/main.npdm"), &npdm_with_program_id(TID));
        fs.add_file(&format!("{}/system.sav", nx2_lfs(USER_A)), b"PROGRESS");
        let sys = LaunchSys { launched: RefCell::new(None) };
        let mut app = app_on_launch_tab(&fs, &sys, game_dir);

        press(&mut app, &fs, &sys, &[InputAction::Activate]);
        assert_eq!(app.screen, Screen::Files);
        assert!(app.files.is_picking());
        assert_eq!(app.files.dir, format!("/nx2-flow/{TID:016x}"));

        let lfs = app.files.entries.iter().position(|e| e.name == "lfs-save").unwrap();
        app.files.focused = lfs;
        press(&mut app, &fs, &sys, &[InputAction::Activate, InputAction::Options]);

        assert_eq!(fs.file("/kanso/010057d006492000/save/system.sav").unwrap(), b"PROGRESS");
        assert_eq!(app.screen, Screen::GamePage);
        assert!(app.toast_msg.contains("Imported save (1 file(s))"), "{}", app.toast_msg);
    }

    #[test]
    fn import_save_row_asks_before_it_replaces_kanso_save() {
        use crate::app::{ModalState, Screen};
        use crate::platform::InputAction;
        let fs = TreeFs::default();
        let game_dir = "/games/switch1/Octopath";
        fs.add_file(&format!("{game_dir}/exefs/main"), b"NSO");
        fs.add_file(&format!("{}/data.bin", kanso_save_dir(TID)), b"KANSO");
        fs.add_file("/switch/JKSV/Octopath/2026-12-01/data.bin", b"JKSV");
        let sys = LaunchSys { launched: RefCell::new(None) };
        let mut app = app_on_launch_tab(&fs, &sys, game_dir);

        press(&mut app, &fs, &sys, &[InputAction::Activate]);
        assert_eq!(app.files.dir, "/"); // no nx2-flow folder for this game
        app.files.dir = String::from("/switch/JKSV/Octopath/2026-12-01");
        app.files.reload(&fs);

        // Y asks; Cancel (the default) keeps Kanso's save and stays in the browser.
        press(&mut app, &fs, &sys, &[InputAction::Options]);
        assert!(matches!(app.modal, Some(ModalState::ReplaceSaveConfirm { .. })));
        press(&mut app, &fs, &sys, &[InputAction::Activate]);
        assert_eq!(fs.file(&format!("{}/data.bin", kanso_save_dir(TID))).unwrap(), b"KANSO");
        assert_eq!(app.screen, Screen::Files);

        // Y, Left to Replace, A: the picked save is in, the old one kept.
        press(&mut app, &fs, &sys, &[InputAction::Options, InputAction::Left, InputAction::Activate]);
        assert_eq!(fs.file(&format!("{}/data.bin", kanso_save_dir(TID))).unwrap(), b"JKSV");
        assert_eq!(fs.file(&format!("{}.bak-1/data.bin", kanso_save_dir(TID))).unwrap(), b"KANSO");
        assert_eq!(app.screen, Screen::GamePage);
    }

    #[test]
    fn a_refused_pick_stays_in_the_browser_and_says_why() {
        use crate::app::Screen;
        use crate::platform::InputAction;
        let fs = TreeFs::default();
        let game_dir = "/games/switch1/Octopath";
        fs.add_file(&format!("{}/a.sav", nx2_lfs(USER_A)), b"A");
        fs.add_file(&format!("{}/b.sav", nx2_lfs(USER_B)), b"B");
        let sys = LaunchSys { launched: RefCell::new(None) };
        let mut app = app_on_launch_tab(&fs, &sys, game_dir);

        press(&mut app, &fs, &sys, &[InputAction::Activate]);
        let lfs = app.files.entries.iter().position(|e| e.name == "lfs-save").unwrap();
        app.files.focused = lfs;
        press(&mut app, &fs, &sys, &[InputAction::Activate, InputAction::Options]);

        assert_eq!(app.screen, Screen::Files);
        assert!(app.files.status.as_ref().unwrap().text.contains("2 users"));
        assert!(!fs.exists(&kanso_save_dir(TID)));

        // B at the SD root leaves to the game page, not to Settings.
        app.files.dir = String::from("/");
        app.files.reload(&fs);
        press(&mut app, &fs, &sys, &[InputAction::Back]);
        assert_eq!(app.screen, Screen::GamePage);
    }
}
