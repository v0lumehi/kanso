use std::collections::HashSet;

use crate::classifier::{
    canonical_base_tid, clean_display_title, extract_title_id, sanitize_title_component,
};
use crate::nup::{parse_nacp_bytes, parse_npdm_tid, read_sd_nup_meta};
use crate::storage::StorageBackend;

use super::catalog::{clean_cover_title, slugify, strip_edition_suffix};
use super::{gamecube, psp};

pub const PLATFORM_EXTS: &[(&str, &str)] = &[
    (".nsp", "switch"),
    (".nsz", "switch"),
    (".xci", "switch"),
    (".nup", "switch"),
    (".gba", "gba"),
    (".gbc", "gbc"),
    (".gb", "gb"),
    (".nds", "nds"),
    (".dsi", "nds"),
    (".3ds", "3ds"),
    (".cia", "3ds"),
    (".cci", "3ds"),
    (".iso", "psp"),
    (".cso", "psp"),
    (".pbp", "psp"),
    (".chd", "ps1"),
    (".cue", "ps1"),
    (".m3u", "ps1"),
    (".sfc", "snes"),
    (".smc", "snes"),
    (".nes", "nes"),
    (".z64", "n64"),
    (".n64", "n64"),
    (".v64", "n64"),
    (".md", "md"),
    (".gen", "md"),
    (".smd", "md"),
    (".gdi", "dreamcast"),
    (".cdi", "dreamcast"),
    (".rvz", "gamecube"),
    (".gcz", "gamecube"),
    (".gcm", "gamecube"),
    (".wbfs", "wii"),
];

pub const PLATFORM_FOLDER_ALIASES: &[(&str, &str)] = &[
    ("switch", "switch"),
    ("switch1", "switch"),
    ("switch2", "switch"),
    ("ns", "switch"),
    ("gba", "gba"),
    ("gbc", "gbc"),
    ("gb", "gb"),
    ("nds", "nds"),
    ("ds", "nds"),
    ("dsi", "nds"),
    ("3ds", "3ds"),
    ("psp", "psp"),
    ("ps1", "ps1"),
    ("psx", "ps1"),
    ("snes", "snes"),
    ("sfc", "snes"),
    ("nes", "nes"),
    ("n64", "n64"),
    ("md", "md"),
    ("genesis", "md"),
    ("megadrive", "md"),
    ("dreamcast", "dreamcast"),
    ("dc", "dreamcast"),
    ("gamecube", "gamecube"),
    ("gc", "gamecube"),
    ("wii", "wii"),
];

const EXTRA_IGNORED_DIRS: &[&str] = &["games", "roms", "saves", "states", "exefs", "romfs"];

const IGNORED_NON_ROM_EXTS: &[&str] = &[
    ".sav", ".srm", ".state", ".rtc", ".cht", ".ips", ".bps", ".ups", ".txt", ".png", ".jpg",
    ".jpeg", ".cfg", ".ini", ".dat", ".nfo",
];

#[derive(Clone, Debug)]
pub struct DiscoveredGame {
    pub title_id: Option<String>,
    pub clean_title: String,
    pub raw_query: String,
    pub rom_system: Option<String>,
    pub embedded_icon: Option<Vec<u8>>,
    /// 6-character GameCube disc ID (e.g. `GALE01`) read from the image header, if any.
    pub disc_id: Option<String>,
    /// Title the image itself reports (GameCube header name, PSP `PARAM.SFO` `TITLE`).
    pub disc_title: Option<String>,
}

/// Infers a platform identifier (`switch`, `gba`, `snes`, etc.) from a filename extension.
pub fn infer_platform_from_filename(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    PLATFORM_EXTS
        .iter()
        .find(|(ext, _)| lower.ends_with(ext))
        .map(|(_, plat)| *plat)
}

/// Maps a folder name (e.g. `switch2`, `gc`, `genesis`) to its canonical platform string.
pub fn platform_folder_alias(name: &str) -> Option<&'static str> {
    let low = name.to_ascii_lowercase();
    PLATFORM_FOLDER_ALIASES
        .iter()
        .find(|(alias, _)| *alias == low)
        .map(|(_, plat)| *plat)
}

/// Returns `true` if `name` is a category/system container directory rather than a game title.
pub fn is_ignored_category_dir(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    platform_folder_alias(&low).is_some() || EXTRA_IGNORED_DIRS.contains(&low.as_str())
}

fn is_dlc_or_update(lower: &str, tid_raw: Option<&str>) -> bool {
    let is_dlc = lower.contains("[dlc") || lower.contains(" dlc") || lower.contains("_dlc_");
    let is_upd = lower.contains("[upd")
        || lower.contains("update")
        || tid_raw
            .and_then(|t| u64::from_str_radix(t, 16).ok())
            .is_some_and(|v| (v & 0xFFF) == 0x800);
    is_dlc || is_upd
}

fn scan_dir_recursive(
    backend: &mut dyn StorageBackend,
    dir_path: &str,
    folder_name: &str,
    default_platform: Option<&str>,
    depth: usize,
    out: &mut Vec<DiscoveredGame>,
) -> usize {
    if depth > 3 {
        return 0;
    }
    let Ok(entries) = backend.list_dir(dir_path) else {
        return 0;
    };

    let mut yielded = 0usize;
    let has_exefs = entries
        .iter()
        .any(|e| e.is_dir && e.name.eq_ignore_ascii_case("exefs"));
    if has_exefs {
        let tid = backend
            .read_file(&format!("{dir_path}/exefs/main.npdm"))
            .ok()
            .map(|b| parse_npdm_tid(&b))
            .filter(|&id| id != 0)
            .map(|id| canonical_base_tid(&format!("{id:016x}")))
            .or_else(|| extract_title_id(folder_name).map(|t| canonical_base_tid(&t)));
        let title = backend
            .read_file(&format!("{dir_path}/control.nacp"))
            .ok()
            .and_then(|b| parse_nacp_bytes(&b))
            .map(|(t, _, _)| sanitize_title_component(&t))
            .filter(|t| !t.is_empty() && t != "Untitled")
            .unwrap_or_else(|| {
                strip_edition_suffix(&clean_display_title(&format!("{folder_name}.dir")))
            });
        let icon = backend.read_file(&format!("{dir_path}/icon.jpg")).ok();
        out.push(DiscoveredGame {
            title_id: tid,
            clean_title: title.clone(),
            raw_query: if folder_name.is_empty() {
                title
            } else {
                folder_name.to_string()
            },
            rom_system: None,
            embedded_icon: icon,
            disc_id: None,
            disc_title: None,
        });
        yielded += 1;
    }

    for entry in &entries {
        if entry.name.starts_with('.') {
            continue;
        }
        let low = entry.name.to_ascii_lowercase();
        if matches!(low.as_str(), "exefs" | "romfs" | "saves" | "states") {
            continue;
        }
        let full = format!("{dir_path}/{}", entry.name);
        if entry.is_dir {
            let next_plat = platform_folder_alias(&low).or(default_platform);
            let sub_yielded =
                scan_dir_recursive(backend, &full, &entry.name, next_plat, depth + 1, out);
            yielded += sub_yielded;
            if sub_yielded == 0 && !is_ignored_category_dir(&entry.name) {
                let plat = next_plat.unwrap_or("switch");
                let rom_system = (plat != "switch").then(|| plat.to_string());
                let clean = clean_cover_title(&entry.name);
                if !clean.is_empty() {
                    out.push(DiscoveredGame {
                        title_id: extract_title_id(&entry.name).map(|t| canonical_base_tid(&t)),
                        clean_title: clean,
                        raw_query: entry.name.clone(),
                        rom_system,
                        embedded_icon: None,
                        disc_id: None,
                        disc_title: None,
                    });
                    yielded += 1;
                }
            }
            continue;
        }

        if low.ends_with(".nup") {
            let meta = read_sd_nup_meta(backend, &full);
            let title = meta
                .as_ref()
                .map(|m| sanitize_title_component(&m.title))
                .filter(|t| !t.is_empty() && t != "Untitled")
                .unwrap_or_else(|| strip_edition_suffix(&clean_cover_title(&entry.name)));
            let tid = meta
                .as_ref()
                .filter(|m| m.title_id != 0)
                .map(|m| canonical_base_tid(&format!("{:016x}", m.title_id)))
                .or_else(|| extract_title_id(&entry.name).map(|t| canonical_base_tid(&t)));
            out.push(DiscoveredGame {
                title_id: tid,
                clean_title: title,
                raw_query: entry.name.clone(),
                rom_system: None,
                embedded_icon: meta.and_then(|m| m.icon_bytes),
                disc_id: None,
                disc_title: None,
            });
            yielded += 1;
        } else if low.ends_with(".nsp") || low.ends_with(".nsz") || low.ends_with(".xci") {
            let tid_raw = extract_title_id(&entry.name);
            if is_dlc_or_update(&low, tid_raw.as_deref()) {
                continue;
            }
            out.push(DiscoveredGame {
                title_id: tid_raw.map(|t| canonical_base_tid(&t)),
                clean_title: clean_cover_title(&entry.name),
                raw_query: entry.name.clone(),
                rom_system: None,
                embedded_icon: None,
                disc_id: None,
                disc_title: None,
            });
            yielded += 1;
        } else {
            if IGNORED_NON_ROM_EXTS.iter().any(|ext| low.ends_with(ext)) {
                continue;
            }
            // `.iso` maps to PSP by extension; the folder or the disc header says otherwise.
            let mut gc = None;
            let plat = if default_platform == Some("gamecube") && gamecube::is_disc_image_name(&low)
            {
                Some("gamecube")
            } else if low.ends_with(".iso") && default_platform.is_none() && {
                gc = gamecube::read_disc_info(backend, &full);
                gc.is_some()
            } {
                Some("gamecube")
            } else {
                infer_platform_from_filename(&entry.name).or(default_platform)
            };
            if let Some(sys) = plat {
                if sys == "switch" {
                    continue;
                }
                let (mut disc_id, mut disc_title, mut embedded_icon) = (None, None, None);
                if sys == "gamecube" {
                    if let Some(info) = gc.or_else(|| gamecube::read_disc_info(backend, &full)) {
                        (disc_id, disc_title) = (Some(info.id), Some(info.name).filter(|n| !n.is_empty()));
                    }
                } else if sys == "psp" {
                    if let Some(d) = psp::read_psp_disc(backend, &full) {
                        (disc_id, disc_title, embedded_icon) = (d.disc_id, d.title, d.pic1);
                    }
                }
                out.push(DiscoveredGame {
                    title_id: None,
                    clean_title: clean_cover_title(&entry.name),
                    raw_query: entry.name.clone(),
                    rom_system: Some(sys.to_string()),
                    embedded_icon,
                    disc_id,
                    disc_title,
                });
                yielded += 1;
            }
        }
    }

    yielded
}

/// Scans `/games`, `/kanso/games`, and `/roms` on the given `StorageBackend`
/// across Switch packages, unpacked `exefs` titles, `.nup` containers, and all 15 retro platforms.
pub fn scan_library_on_backend(backend: &mut dyn StorageBackend) -> Vec<DiscoveredGame> {
    let mut raw = Vec::new();
    for (root, default_plat) in [
        ("/games", Some("switch")),
        ("/kanso/games", Some("switch")),
        ("/roms", None),
    ] {
        if backend.exists(root) {
            scan_dir_recursive(backend, root, "", default_plat, 0, &mut raw);
        }
    }

    let mut seen: HashSet<(String, Option<String>)> = HashSet::new();
    let mut deduped = Vec::with_capacity(raw.len());
    for g in raw {
        let slug = slugify(&g.clean_title);
        let key_name = if slug.is_empty() {
            g.raw_query.to_ascii_lowercase()
        } else {
            slug
        };
        let key = (key_name, g.rom_system.clone());
        if seen.insert(key) {
            deduped.push(g);
        }
    }
    deduped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SdCardBackend;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn scans_all_retro_platforms_and_skips_dlc_and_updates() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("kanso_scan_test_{nanos}"));
        std::fs::create_dir_all(dir.join("games/switch1/Celeste")).unwrap();
        std::fs::create_dir_all(dir.join("roms/gba")).unwrap();
        std::fs::create_dir_all(dir.join("roms/gc")).unwrap();
        std::fs::create_dir_all(dir.join("roms/genesis")).unwrap();

        std::fs::write(
            dir.join("games/switch1/Celeste/Celeste [01002B30028F6000][v0].nsz"),
            b"x",
        )
        .unwrap();
        std::fs::write(
            dir.join("games/switch1/Celeste/Celeste [01002B30028F6800][v589824].nsz"),
            b"x",
        )
        .unwrap();
        std::fs::write(dir.join("roms/gba/Pokemon Unbound v2.1.1.1.gba"), b"x").unwrap();
        std::fs::write(dir.join("roms/gba/Pokemon Unbound v2.1.1.1.sav"), b"x").unwrap();
        std::fs::write(dir.join("roms/gc/Wind Waker.rvz"), b"x").unwrap();
        std::fs::write(dir.join("roms/genesis/Sonic 2.md"), b"x").unwrap();

        let mut backend = SdCardBackend::open(&dir).unwrap();
        let items = scan_library_on_backend(&mut backend);

        assert_eq!(items.len(), 4);
        assert!(items
            .iter()
            .any(|g| g.title_id.as_deref() == Some("01002b30028f6000")));
        assert!(items
            .iter()
            .any(|g| g.rom_system.as_deref() == Some("gba") && g.clean_title == "Pokemon Unbound"));
        assert!(items
            .iter()
            .any(|g| g.rom_system.as_deref() == Some("gamecube") && g.clean_title == "Wind Waker"));
        assert!(items
            .iter()
            .any(|g| g.rom_system.as_deref() == Some("md") && g.clean_title == "Sonic 2"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
