//! Optional Switch 2 LayeredFS (donor) fallback launcher via `/kaihen/contents/<donor>`.
//!
//! Kanso Direct (`kanso-loader.nro`) remains the default for Switch 2 and the sole mode for
//! Switch 1. When a Switch 2 folder game has `launch_mode=layeredfs` in `runtime.ini`, this
//! module stages its `exefs` and `romfs` under an installed Switch 2 donor's `/kaihen/contents/`
//! folder, hides/splices `main.npdm`, records `/kanso/.layered` so `legacy_staging::revert_legacy_staging`
//! restores everything on the next menu boot, and launches the donor application.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::legacy_staging::revert_legacy_staging;
use crate::library::{GameEntry, GameFormat, GameKind};
use crate::platform::{PlatformFs, PlatformSys};

const KAIHEN_CONTENTS: &str = "/kaihen/contents";
const STATE_PATH: &str = "/kanso/.layered";
const DONOR_NPDM_CACHE_DIR: &str = "/kanso/donors";

/// Splices higher `SystemResourceSize` (`0x14`) and `MainThreadStackSize` (`0x1C`) from
/// `game_npdm` into `donor_npdm`'s unsigned `META` header while leaving `ACID` and `ACI0`
/// byte-identical to the donor so `kaiHEN` accepts it.
///
/// Returns `None` when headers are invalid (`< 0x80` bytes or missing `META`) or when the donor's
/// existing values already meet or exceed the target game's requirements (in which case leaving out
/// `main.npdm` lets `kaiHEN` use the donor's signed NPDM untouched).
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

fn load_donor_npdm(fs: &dyn PlatformFs, sys: &dyn PlatformSys, donor_tid: u64, donor_hex: &str) -> Option<Vec<u8>> {
    let cache_path = format!("{DONOR_NPDM_CACHE_DIR}/{donor_hex}.npdm");
    if let Some(bytes) = sys.read_donor_npdm(donor_tid) {
        fs.create_dir_all("/kanso");
        fs.create_dir_all(DONOR_NPDM_CACHE_DIR);
        let _ = fs.write_file(&cache_path, &bytes);
        return Some(bytes);
    }
    fs.read_file(&cache_path)
}

/// Stages a Switch 2 game folder for `kaiHEN` LayeredFS using an installed Switch 2 donor
/// and launches the donor application.
pub fn launch_switch2_layeredfs(fs: &dyn PlatformFs, sys: &dyn PlatformSys, game: &GameEntry) -> Result<(), String> {
    if game.kind != GameKind::Switch2 || game.format != GameFormat::GameFolder {
        return Err(String::from("LayeredFS donor launch is only supported for Switch 2 game folders"));
    }

    let src_exefs = format!("{}/exefs", game.path);
    if !fs.is_dir(&src_exefs) {
        return Err(String::from("Game folder has no exefs/ folder"));
    }

    let _ = revert_legacy_staging(fs);

    let donor_tid = sys
        .pick_switch2_donor_tid()
        .ok_or_else(|| String::from("No installed Switch 2 donor title found for LayeredFS"))?;
    let donor_hex = format!("{donor_tid:016x}");
    let same_title = (donor_tid & !0xFFF) == (game.title_id & !0xFFF);

    let donor_npdm = if same_title { None } else { load_donor_npdm(fs, sys, donor_tid, &donor_hex) };

    let target = format!("{KAIHEN_CONTENTS}/{donor_hex}");
    let mut backed_up_donor: Option<String> = None;
    if fs.is_dir(&target) {
        let backup = format!("{KAIHEN_CONTENTS}/.{donor_hex}.kanso-bak");
        if fs.is_dir(&backup) {
            fs.remove_dir_all(&backup);
        }
        if fs.rename(&target, &backup) {
            backed_up_donor = Some(backup);
        }
    }
    fs.create_dir_all(KAIHEN_CONTENTS);
    fs.create_dir_all(&target);

    let staged_exefs = format!("{target}/exefs");
    let moved_exefs = fs.rename(&src_exefs, &staged_exefs);
    if !moved_exefs {
        if let Some(backup) = &backed_up_donor {
            let _ = fs.remove_dir_all(&target);
            let _ = fs.rename(backup, &target);
        } else if fs.read_dir(&target).is_empty() {
            let _ = fs.remove_dir_all(&target);
        }
        return Err(String::from("Could not move game exefs/ into kaiHEN staging folder"));
    }

    let mut hid_npdm = false;
    if !same_title {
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

    let src_romfs_bin = format!("{}/romfs.bin", game.path);
    let src_romfs_dir = format!("{}/romfs", game.path);
    let mut moved_romfs = false;
    let mut moved_romfs_overlay: Option<String> = None;

    if !fs.is_dir(&src_romfs_bin) && fs.exists(&src_romfs_bin) {
        if fs.rename(&src_romfs_bin, &format!("{target}/romfs.bin")) {
            let _ = fs.write_file(&format!("{target}/romfs.replace"), &[]);
            moved_romfs = true;
        }
    } else if fs.is_dir(&src_romfs_dir) && fs.rename(&src_romfs_dir, &format!("{target}/romfs")) {
        let _ = fs.write_file(&format!("{target}/romfs.replace"), &[]);
        moved_romfs_overlay = Some(src_romfs_dir);
    }

    let mut state = format!(
        "donor={donor_hex}\ngame={}\nexefs=1\nromfs={}\nhid_npdm={}\n",
        game.path,
        u8::from(moved_romfs),
        u8::from(hid_npdm)
    );
    if let Some(ref overlay) = moved_romfs_overlay {
        state.push_str(&format!("moved_romfs_overlay={overlay}\n"));
    }
    if let Some(ref backup) = backed_up_donor {
        state.push_str(&format!("backup={backup}\n"));
    }
    fs.create_dir_all("/kanso");
    fs.write_file(STATE_PATH, state.as_bytes());

    sys.log(&format!("layeredfs: staged {} under donor {donor_hex}", game.path));
    if let Err(err) = sys.launch_application(donor_tid) {
        let _ = revert_legacy_staging(fs);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::GameStatus;
    use crate::platform::DirEntry;
    use alloc::vec;
    use core::cell::RefCell;

    #[derive(Default)]
    struct MemFs {
        files: RefCell<Vec<(String, Vec<u8>)>>,
        dirs: RefCell<Vec<String>>,
    }

    impl MemFs {
        fn add_file(&self, path: &str, data: &[u8]) {
            if let Some((parent, _)) = path.rsplit_once('/') {
                self.create_dir_all(parent);
            }
            self.write_file(path, data);
        }
    }

    impl PlatformFs for MemFs {
        fn exists(&self, path: &str) -> bool {
            self.files.borrow().iter().any(|(p, _)| p == path) || self.is_dir(path)
        }
        fn is_dir(&self, path: &str) -> bool {
            self.dirs.borrow().iter().any(|d| d == path)
        }
        fn read_dir(&self, dir: &str) -> Vec<DirEntry> {
            let prefix = if dir == "/" { String::from("/") } else { format!("{dir}/") };
            let mut out: Vec<DirEntry> = Vec::new();
            for d in self.dirs.borrow().iter() {
                if let Some(rest) = d.strip_prefix(&prefix) {
                    if !rest.is_empty() && !rest.contains('/') {
                        out.push(DirEntry { name: String::from(rest), is_dir: true, size: 0 });
                    }
                }
            }
            for (p, data) in self.files.borrow().iter() {
                if let Some(rest) = p.strip_prefix(&prefix) {
                    if !rest.is_empty() && !rest.contains('/') {
                        out.push(DirEntry { name: String::from(rest), is_dir: false, size: data.len() as u64 });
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
            if self.is_dir(from) {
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
                return true;
            }
            let mut files = self.files.borrow_mut();
            if let Some((p, _)) = files.iter_mut().find(|(p, _)| p == from) {
                *p = String::from(to);
                return true;
            }
            false
        }
    }

    fn make_npdm(sys_res: u32, stack: u32, acid_byte: u8) -> Vec<u8> {
        let mut buf = vec![0u8; 0x100];
        buf[0..4].copy_from_slice(b"META");
        buf[0x14..0x18].copy_from_slice(&sys_res.to_le_bytes());
        buf[0x1C..0x20].copy_from_slice(&stack.to_le_bytes());
        buf[0x80..0x100].fill(acid_byte);
        buf
    }

    fn sample_s2_game() -> GameEntry {
        GameEntry {
            id: String::from("bananza"),
            title_id: 0x0400a3a01ee4c000,
            title: String::from("Donkey Kong Bananza"),
            publisher: String::new(),
            version: String::new(),
            kind: GameKind::Switch2,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch2/Bananza"),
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

    struct MockSys {
        donor: Option<u64>,
        donor_npdm: Option<Vec<u8>>,
        launched: RefCell<Option<u64>>,
        fail_launch: bool,
    }

    impl PlatformSys for MockSys {
        fn log(&self, _: &str) {}
        fn pick_switch2_donor_tid(&self) -> Option<u64> {
            self.donor
        }
        fn read_donor_npdm(&self, _: u64) -> Option<Vec<u8>> {
            self.donor_npdm.clone()
        }
        fn launch_application(&self, tid: u64) -> Result<(), String> {
            if self.fail_launch {
                return Err(String::from("launch failed"));
            }
            *self.launched.borrow_mut() = Some(tid);
            Ok(())
        }
        fn launch_homebrew(&self, _: &str, _: &str) -> Result<(), String> {
            panic!("should not start kanso-loader in layeredfs mode")
        }
        fn request_exit(&self) {}
    }

    #[test]
    fn splice_donor_npdm_preserves_acid_and_aligns_larger_sys_res() {
        let donor = make_npdm(0x0040_0000, 0x10_0000, 0xAA);
        let game = make_npdm(0x0410_0001, 0x20_0000, 0xBB);
        let spliced = splice_donor_npdm(&donor, &game).expect("should splice larger values");
        assert_eq!(&spliced[0..4], b"META");
        assert_eq!(u32::from_le_bytes(spliced[0x14..0x18].try_into().unwrap()), 0x0420_0000);
        assert_eq!(u32::from_le_bytes(spliced[0x1C..0x20].try_into().unwrap()), 0x20_0000);
        assert_eq!(&spliced[0x80..0x100], &donor[0x80..0x100]);

        // Donor already equal or larger -> None (leave signed donor main.npdm untouched).
        let smaller = make_npdm(0x0020_0000, 0x08_0000, 0xCC);
        assert!(splice_donor_npdm(&donor, &smaller).is_none());
    }

    #[test]
    fn stages_switch2_game_under_donor_and_reverts_cleanly() {
        let fs = MemFs::default();
        let game_npdm = make_npdm(0x0500_0000, 0x10_0000, 0x11);
        let donor_npdm = make_npdm(0x0100_0000, 0x10_0000, 0x99);
        fs.add_file("/games/switch2/Bananza/exefs/main.npdm", &game_npdm);
        fs.add_file("/games/switch2/Bananza/exefs/main", b"elf");
        fs.add_file("/games/switch2/Bananza/romfs.bin", b"romfs");

        let sys = MockSys {
            donor: Some(0x0400c3f00006e000),
            donor_npdm: Some(donor_npdm.clone()),
            launched: RefCell::new(None),
            fail_launch: false,
        };
        let game = sample_s2_game();
        launch_switch2_layeredfs(&fs, &sys, &game).unwrap();

        assert_eq!(*sys.launched.borrow(), Some(0x0400c3f00006e000));
        assert!(fs.exists("/kaihen/contents/0400c3f00006e000/exefs/main"));
        assert!(fs.exists("/kaihen/contents/0400c3f00006e000/exefs/main.npdm.kanso-game"));
        assert!(fs.exists("/kaihen/contents/0400c3f00006e000/romfs.bin"));
        assert!(fs.exists("/kaihen/contents/0400c3f00006e000/romfs.replace"));
        let staged_npdm = fs.read_file("/kaihen/contents/0400c3f00006e000/exefs/main.npdm").unwrap();
        assert_eq!(&staged_npdm[0x80..0x100], &donor_npdm[0x80..0x100]);

        assert!(revert_legacy_staging(&fs));
        assert!(fs.exists("/games/switch2/Bananza/exefs/main.npdm"));
        assert!(fs.exists("/games/switch2/Bananza/romfs.bin"));
        assert!(!fs.exists("/kanso/.layered"));
        assert!(!fs.is_dir("/kaihen/contents/0400c3f00006e000"));
    }

    #[test]
    fn failed_launch_automatically_reverts_staging() {
        let fs = MemFs::default();
        let game_npdm = make_npdm(0x0500_0000, 0x10_0000, 0x11);
        let donor_npdm = make_npdm(0x0100_0000, 0x10_0000, 0x99);
        fs.add_file("/games/switch2/Bananza/exefs/main.npdm", &game_npdm);
        fs.add_file("/games/switch2/Bananza/romfs.bin", b"romfs");

        let sys = MockSys {
            donor: Some(0x0400c3f00006e000),
            donor_npdm: Some(donor_npdm),
            launched: RefCell::new(None),
            fail_launch: true,
        };
        let game = sample_s2_game();
        assert!(launch_switch2_layeredfs(&fs, &sys, &game).is_err());
        assert!(fs.exists("/games/switch2/Bananza/exefs/main.npdm"));
        assert!(fs.exists("/games/switch2/Bananza/romfs.bin"));
        assert!(!fs.exists("/kanso/.layered"));
    }
}
