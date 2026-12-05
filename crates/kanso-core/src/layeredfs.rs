//! Clean kaiHEN LayeredFS stager and restorer (`/kanso/.layered`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::library::GameEntry;
use crate::platform::{PlatformFs, PlatformSys};

const LAYERED_STATE_PATH: &str = "/kanso/.layered";
const KAIHEN_CONTENTS: &str = "/kaihen/contents";
const KAIHEN_PATCHES_KANSO: &str = "/kaihen/exefs_patches/kanso";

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

pub fn launch_game(
    fs: &dyn PlatformFs,
    sys: &dyn PlatformSys,
    game: &GameEntry,
    donor_tid_hex: &str,
    mode: LaunchMode,
) -> Result<(), String> {
    if game.format == crate::library::GameFormat::Nro {
        return sys.launch_homebrew(&game.path, &game.path);
    }

    if game.format == crate::library::GameFormat::Nup && mode != LaunchMode::LayeredFs {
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
}
