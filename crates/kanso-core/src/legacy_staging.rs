//! One-time cleanup after older Kanso versions that started game folders through kaiHEN LayeredFS.
//!
//! Those versions moved the `exefs/` and `romfs.bin` of a game into `/kaihen/contents/<donor title id>/`, where kaiHEN
//! serves them in place of an installed title (the donor), and wrote down what they moved in `/kanso/.layered`.
//! Kanso does not do that any more. Files that stay there keep replacing the donor title, so at start the menu moves
//! them back into the game folder once and removes the state file.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::platform::PlatformFs;

const STATE_PATH: &str = "/kanso/.layered";
const KAIHEN_CONTENTS: &str = "/kaihen/contents";
const KAIHEN_PATCHES_KANSO: &str = "/kaihen/exefs_patches/kanso";
const ORIG_EXEFS: &str = "/kanso/orig_exefs";

/// What an older Kanso wrote to `/kanso/.layered` when it staged a game.
#[derive(Debug, Default)]
struct Staging {
    donor_id: String,
    game_dir: String,
    moved_exefs: bool,
    moved_romfs: bool,
    moved_romfs_overlay: Option<String>,
    hid_npdm: bool,
    backed_up_donor: Option<String>,
    patched_exefs: Vec<String>,
    added_exefs: Vec<String>,
}

fn name_list(v: &str) -> Vec<String> {
    v.split(',').map(str::trim).filter(|s| !s.is_empty() && !s.contains('/')).map(String::from).collect()
}

/// Reads the state file. Values that could point outside the staging folders are refused.
fn parse_staging(text: &str) -> Option<Staging> {
    let mut s = Staging::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "donor" => s.donor_id = String::from(v),
            "game" => s.game_dir = String::from(v),
            "exefs" => s.moved_exefs = v == "1",
            "romfs" => s.moved_romfs = v == "1",
            "moved_romfs_overlay" if v.starts_with('/') => s.moved_romfs_overlay = Some(String::from(v)),
            "hid_npdm" => s.hid_npdm = v == "1",
            "backup" if v.starts_with(KAIHEN_CONTENTS) && !v.contains("..") => {
                s.backed_up_donor = Some(String::from(v));
            }
            "patched_exefs" => s.patched_exefs = name_list(v),
            "added_exefs" => s.added_exefs = name_list(v),
            _ => {}
        }
    }
    let donor_ok = s.donor_id.len() == 16 && s.donor_id.bytes().all(|b| b.is_ascii_hexdigit());
    let game_ok = s.game_dir.starts_with('/') && !s.game_dir.contains("..");
    (donor_ok && game_ok).then_some(s)
}

/// Moves a staged game of an older Kanso back into its folder and removes `/kanso/.layered`.
/// Returns true when a staging was found and reverted.
pub fn revert_legacy_staging(fs: &dyn PlatformFs) -> bool {
    let Some(bytes) = fs.read_file(STATE_PATH) else {
        return false;
    };
    let staging = core::str::from_utf8(&bytes).ok().and_then(parse_staging);
    if let Some(s) = &staging {
        revert(fs, s);
    }
    fs.remove_file(STATE_PATH);
    staging.is_some()
}

fn revert(fs: &dyn PlatformFs, s: &Staging) {
    let target = format!("{KAIHEN_CONTENTS}/{}", s.donor_id);
    for marker in ["romfs.replace", "romfs.whole"] {
        let p = format!("{target}/{marker}");
        if fs.exists(&p) {
            fs.remove_file(&p);
        }
    }

    // Code modules that a mod replaced go back from their backup; modules that a mod added are removed.
    let staged_exefs = format!("{target}/exefs");
    let mut to_restore = s.patched_exefs.clone();
    if fs.is_dir(ORIG_EXEFS) {
        for e in fs.read_dir(ORIG_EXEFS) {
            if !e.is_dir && !e.name.starts_with('.') && !to_restore.contains(&e.name) {
                to_restore.push(e.name);
            }
        }
    }
    if fs.is_dir(&staged_exefs) {
        for name in &s.added_exefs {
            let p = format!("{staged_exefs}/{name}");
            if fs.exists(&p) {
                fs.remove_file(&p);
            }
        }
        for name in &to_restore {
            let bak = format!("{ORIG_EXEFS}/{name}");
            let dst = format!("{staged_exefs}/{name}");
            if !fs.exists(&bak) {
                continue;
            }
            fs.remove_file(&dst);
            if !fs.rename(&bak, &dst) {
                if let Some(orig) = fs.read_file(&bak) {
                    if fs.write_file(&dst, &orig) {
                        fs.remove_file(&bak);
                    }
                }
            }
        }
    }
    if fs.is_dir(ORIG_EXEFS) {
        fs.remove_dir_all(ORIG_EXEFS);
    }

    // The game's own main.npdm was hidden behind the donor's.
    let hidden_npdm = format!("{staged_exefs}/main.npdm.kanso-game");
    let staged_npdm = format!("{staged_exefs}/main.npdm");
    if fs.exists(&hidden_npdm) {
        if fs.exists(&staged_npdm) {
            fs.remove_file(&staged_npdm);
        }
        fs.rename(&hidden_npdm, &staged_npdm);
    }
    if s.moved_exefs && fs.is_dir(&staged_exefs) {
        fs.rename(&staged_exefs, &format!("{}/exefs", s.game_dir));
    }
    if s.moved_romfs {
        let rom_bin = format!("{target}/romfs.bin");
        if fs.exists(&rom_bin) {
            fs.rename(&rom_bin, &format!("{}/romfs.bin", s.game_dir));
        }
    }
    let staged_romfs = format!("{target}/romfs");
    if fs.is_dir(&staged_romfs) {
        let moved_back =
            s.moved_romfs_overlay.as_ref().is_some_and(|orig| !fs.exists(orig) && fs.rename(&staged_romfs, orig));
        if !moved_back {
            fs.remove_dir_all(&staged_romfs);
        }
    }
    if fs.is_dir(KAIHEN_PATCHES_KANSO) {
        fs.remove_dir_all(KAIHEN_PATCHES_KANSO);
    }

    // The donor folder that was there before the staging comes back; else an empty staging folder goes.
    if let Some(backup) = &s.backed_up_donor {
        if fs.is_dir(backup) {
            fs.remove_dir_all(&target);
            fs.rename(backup, &target);
        }
    } else if fs.is_dir(&target) && fs.read_dir(&target).is_empty() {
        fs.remove_dir_all(&target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::DirEntry;
    use core::cell::RefCell;

    #[derive(Default)]
    struct MemFs {
        files: RefCell<Vec<(String, Vec<u8>)>>,
        dirs: RefCell<Vec<String>>,
    }

    impl MemFs {
        fn add(&self, path: &str, data: &[u8]) {
            if let Some((parent, _)) = path.rsplit_once('/') {
                self.create_dir_all(parent);
            }
            self.write_file(path, data);
        }
    }

    fn under(path: &str, dir: &str) -> bool {
        path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
    }

    /// The name of `path` when it is directly in `dir`.
    fn child_name<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
        path.strip_prefix(dir).and_then(|r| r.strip_prefix('/')).filter(|r| !r.contains('/'))
    }

    impl PlatformFs for MemFs {
        fn exists(&self, path: &str) -> bool {
            self.files.borrow().iter().any(|(p, _)| p == path) || self.is_dir(path)
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.borrow().iter().any(|d| d == path)
        }
        fn read_dir(&self, path: &str) -> Vec<DirEntry> {
            let mut out: Vec<DirEntry> = Vec::new();
            for d in self.dirs.borrow().iter() {
                if let Some(name) = child_name(d, path) {
                    out.push(DirEntry { name: String::from(name), is_dir: true, size: 0 });
                }
            }
            for (p, data) in self.files.borrow().iter() {
                if let Some(name) = child_name(p, path) {
                    out.push(DirEntry { name: String::from(name), is_dir: false, size: data.len() as u64 });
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
            let mut cur = String::new();
            for part in path.split('/').filter(|p| !p.is_empty()) {
                cur.push('/');
                cur.push_str(part);
                if !self.is_dir(&cur) {
                    self.dirs.borrow_mut().push(cur.clone());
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
            self.dirs.borrow_mut().retain(|d| d != path && !under(d, path));
            self.files.borrow_mut().retain(|(p, _)| !under(p, path));
            true
        }
        fn rename(&self, from: &str, to: &str) -> bool {
            if self.exists(to) {
                return false;
            }
            if self.is_dir(from) {
                for d in self.dirs.borrow_mut().iter_mut() {
                    if d == from || under(d, from) {
                        *d = format!("{to}{}", &d[from.len()..]);
                    }
                }
                for (p, _) in self.files.borrow_mut().iter_mut() {
                    if under(p, from) {
                        *p = format!("{to}{}", &p[from.len()..]);
                    }
                }
                return true;
            }
            let Some(data) = self.read_file(from) else {
                return false;
            };
            self.remove_file(from);
            self.write_file(to, &data);
            true
        }
    }

    const DONOR: &str = "/kaihen/contents/0100000000010000";

    #[test]
    fn a_staged_game_goes_back_to_its_folder_once() {
        let fs = MemFs::default();
        fs.create_dir_all("/games/switch1/Hades");
        fs.add(&format!("{DONOR}/exefs/main"), &[1, 2, 3]);
        fs.add(&format!("{DONOR}/exefs/main.npdm"), b"donor npdm");
        fs.add(&format!("{DONOR}/exefs/main.npdm.kanso-game"), b"game npdm");
        fs.add(&format!("{DONOR}/romfs.bin"), &[7, 8, 9]);
        fs.add(&format!("{DONOR}/romfs.replace"), &[]);
        fs.add(STATE_PATH, b"donor=0100000000010000\ngame=/games/switch1/Hades\nexefs=1\nromfs=1\nhid_npdm=1\n");

        assert!(revert_legacy_staging(&fs));
        assert_eq!(fs.read_file("/games/switch1/Hades/exefs/main").as_deref(), Some(&[1u8, 2, 3][..]));
        assert_eq!(fs.read_file("/games/switch1/Hades/exefs/main.npdm").as_deref(), Some(&b"game npdm"[..]));
        assert!(!fs.exists("/games/switch1/Hades/exefs/main.npdm.kanso-game"));
        assert_eq!(fs.read_file("/games/switch1/Hades/romfs.bin").as_deref(), Some(&[7u8, 8, 9][..]));
        assert!(!fs.exists(DONOR), "the donor title is no longer replaced");
        assert!(!fs.exists(STATE_PATH));

        // Done once: the next start finds nothing to do.
        assert!(!revert_legacy_staging(&fs));
    }

    #[test]
    fn mods_patches_and_the_previous_donor_folder_are_put_back() {
        let fs = MemFs::default();
        fs.create_dir_all("/games/switch1/OT2");
        fs.add(&format!("{DONOR}/exefs/main"), b"patched main");
        fs.add(&format!("{DONOR}/exefs/subsdk9"), b"added module");
        fs.add(&format!("{ORIG_EXEFS}/main"), b"original main");
        fs.add(&format!("{DONOR}/romfs/Paks/mod.pak"), b"mod");
        fs.add(&format!("{KAIHEN_PATCHES_KANSO}/ABCD.ips"), b"PATCH");
        fs.add("/kaihen/contents/.0100000000010000.kanso-bak/exefs/user.bin", b"user");
        fs.add(
            STATE_PATH,
            b"donor=0100000000010000\ngame=/games/switch1/OT2\nexefs=1\nromfs=0\n\
moved_romfs_overlay=/kanso/0100a3501946e000/mods/romfs\nhid_npdm=0\n\
backup=/kaihen/contents/.0100000000010000.kanso-bak\npatched_exefs=main\nadded_exefs=subsdk9\n",
        );

        assert!(revert_legacy_staging(&fs));
        assert_eq!(fs.read_file("/games/switch1/OT2/exefs/main").as_deref(), Some(&b"original main"[..]));
        assert!(!fs.exists("/games/switch1/OT2/exefs/subsdk9"));
        assert!(fs.exists("/kanso/0100a3501946e000/mods/romfs/Paks/mod.pak"));
        assert!(!fs.exists(ORIG_EXEFS));
        assert!(!fs.exists(KAIHEN_PATCHES_KANSO));
        assert_eq!(fs.read_file(&format!("{DONOR}/exefs/user.bin")).as_deref(), Some(&b"user"[..]));
        assert!(!fs.exists("/kaihen/contents/.0100000000010000.kanso-bak"));
        assert!(!fs.exists(STATE_PATH));
    }

    #[test]
    fn a_state_file_that_cannot_be_trusted_is_removed_without_touching_files() {
        for state in
            [&b"game=/games/switch1/Hades\nexefs=1\n"[..], b"donor=../../switch\ngame=/games/x\n", &[0xff, 0xfe]]
        {
            let fs = MemFs::default();
            fs.add("/switch/kanso/kanso.nro", b"NRO");
            fs.add(&format!("{DONOR}/exefs/main"), &[1]);
            fs.add(STATE_PATH, state);

            assert!(!revert_legacy_staging(&fs));
            assert!(fs.exists("/switch/kanso/kanso.nro"));
            assert!(fs.exists(&format!("{DONOR}/exefs/main")));
            assert!(!fs.exists(STATE_PATH));
        }
    }

    #[test]
    fn no_state_file_means_nothing_to_do() {
        let fs = MemFs::default();
        fs.add(&format!("{DONOR}/exefs/main"), &[1]);
        assert!(!revert_legacy_staging(&fs));
        assert!(fs.exists(&format!("{DONOR}/exefs/main")));
    }
}
