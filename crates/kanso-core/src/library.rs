//! Game library scanner, metadata/NACP parser, cover/mod discovery, and preview fixtures.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::containers::{parse_nro_metadata, parse_nup_metadata};
use crate::image::RgbaImage;
use crate::platform::PlatformFs;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GameKind {
    Switch1,
    Switch2,
    EnhancedEdition,
    Homebrew,
}

impl GameKind {
    pub fn label(self) -> &'static str {
        match self {
            GameKind::Switch1 => "Switch 1",
            GameKind::Switch2 => "Switch 2",
            GameKind::EnhancedEdition => "Switch 2 Ed.",
            GameKind::Homebrew => "Homebrew",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GameFormat {
    GameFolder,
    Nup,
    Nsp,
    Nsz,
    Nro,
}

impl GameFormat {
    pub fn label(self) -> &'static str {
        match self {
            GameFormat::GameFolder => "LayeredFS",
            GameFormat::Nup => "NUP",
            GameFormat::Nsp => "NSP",
            GameFormat::Nsz => "NSZ",
            GameFormat::Nro => "NRO",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GameStatus {
    Ready,
    NeedsExtract,
    NeedsDonor,
}

impl GameStatus {
    pub fn label(self) -> &'static str {
        match self {
            GameStatus::Ready => "READY TO PLAY",
            GameStatus::NeedsExtract => "UNPACK NEEDED",
            GameStatus::NeedsDonor => "CHOOSE DONOR",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ModInfo {
    pub mod_dir: String,
    pub romfs_files: usize,
    pub exefs_patches: usize,
}

#[derive(Clone, Debug)]
pub struct GameEntry {
    pub id: String,
    pub title_id: u64,
    pub title: String,
    pub publisher: String,
    pub version: String,
    pub kind: GameKind,
    pub format: GameFormat,
    pub status: GameStatus,
    pub path: String,
    pub cover_path: Option<String>,
    pub embedded_icon: Option<Vec<u8>>,
    pub mods: Option<ModInfo>,
    pub last_played: String,
    pub play_time: String,
}

impl GameEntry {
    pub fn title_id_hex(&self) -> String {
        if self.title_id == 0 {
            String::from("0000000000000000")
        } else {
            format!("{:016x}", self.title_id)
        }
    }

    pub fn has_artwork(&self) -> bool {
        self.cover_path.is_some() || self.embedded_icon.is_some()
    }
}

pub fn scan_library(fs: &dyn PlatformFs, games_root: &str) -> Vec<GameEntry> {
    let mut out = Vec::new();
    let roots = [games_root, "/kanso/games"];
    for root in roots {
        if fs.is_dir(root) {
            scan_dir(fs, root, 0, &mut out);
        }
    }
    if fs.is_dir("/switch") {
        scan_homebrew(fs, "/switch", &mut out);
    }
    out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
    out
}

fn scan_dir(fs: &dyn PlatformFs, dir: &str, depth: usize, out: &mut Vec<GameEntry>) {
    if depth > 3 {
        return;
    }
    // Check if this directory itself is a LayeredFS-ready game folder (exefs/ or info.txt)
    let exefs = format!("{dir}/exefs");
    let info_path = format!("{dir}/info.txt");
    if depth > 0 && (fs.is_dir(&exefs) || fs.exists(&info_path)) {
        if let Some(entry) = parse_game_folder(fs, dir) {
            out.push(entry);
            return;
        }
    }

    let items = fs.read_dir(dir);
    let has_nameless_parts = depth > 0
        && items.iter().any(|e| !e.is_dir && e.name == "00")
        && items.iter().any(|e| !e.is_dir && e.name == "01");
    if has_nameless_parts {
        let first_part = format!("{}/00", dir.trim_end_matches('/'));
        let folder_name = dir.rsplit('/').next().unwrap_or("Game");
        out.push(entry_from_package(
            fs,
            &first_part,
            folder_name,
            dir,
            GameFormat::Nup,
        ));
        return;
    }

    for item in items {
        if item.name.starts_with('.') {
            continue;
        }
        let full = format!("{}/{}", dir.trim_end_matches('/'), item.name);
        if item.is_dir {
            scan_dir(fs, &full, depth + 1, out);
        } else {
            let lower = item.name.to_ascii_lowercase();
            let format = if lower.ends_with(".nup") && !is_secondary_split_part(&lower) {
                Some(GameFormat::Nup)
            } else if is_first_split_nup_part(&lower) {
                Some(GameFormat::Nup)
            } else if lower.ends_with(".nsp") && !is_secondary_split_part(&lower) {
                Some(GameFormat::Nsp)
            } else if lower.ends_with(".nsz") && !is_secondary_split_part(&lower) {
                Some(GameFormat::Nsz)
            } else {
                None
            };
            if let Some(fmt) = format {
                out.push(entry_from_package(fs, &full, &item.name, dir, fmt));
            }
        }
    }
}

fn is_first_split_nup_part(lower: &str) -> bool {
    lower.ends_with(".nup.00")
        || lower.ends_with(".nup.000")
        || lower.ends_with(".nup.001")
        || lower.ends_with(".nup.part1")
        || lower.ends_with(".nup.part01")
        || lower.ends_with(".nup.aa")
}

fn is_secondary_split_part(lower: &str) -> bool {
    // Handles *.part2.nup, *.002.nup, *.02.nup, etc.
    for sep in [".part", ".0"] {
        if let Some(idx) = lower.rfind(sep) {
            let rest = &lower[idx + 1..];
            if rest.ends_with(".nup") || rest.ends_with(".nsp") || rest.ends_with(".nsz") {
                let digits: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || c.is_ascii_alphabetic())
                    .collect();
                if digits == "00" || digits == "000" || digits == "001" || digits == "part1" || digits == "part01" {
                    return false;
                }
                if rest.starts_with("part") || rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    return true;
                }
            }
        }
    }
    false
}

fn scan_homebrew(fs: &dyn PlatformFs, switch_dir: &str, out: &mut Vec<GameEntry>) {
    for item in fs.read_dir(switch_dir) {
        if item.name.starts_with('.') || item.name == "kanso" {
            continue;
        }
        let full = format!("{switch_dir}/{}", item.name);
        if item.is_dir {
            for sub in fs.read_dir(&full) {
                if !sub.is_dir && sub.name.to_ascii_lowercase().ends_with(".nro") {
                    let nro_path = format!("{full}/{}", sub.name);
                    out.push(entry_from_nro(fs, &nro_path, &sub.name));
                    break;
                }
            }
        } else if item.name.to_ascii_lowercase().ends_with(".nro") {
            out.push(entry_from_nro(fs, &full, &item.name));
        }
    }
}

fn entry_from_nro(fs: &dyn PlatformFs, nro_path: &str, filename: &str) -> GameEntry {
    let mut title = clean_stem(filename);
    let mut publisher = String::from("Homebrew");
    let mut version = String::new();
    let mut embedded_icon = None;

    if let Some(meta) = parse_nro_metadata(fs, nro_path) {
        if !meta.title.is_empty() {
            title = meta.title;
        }
        if !meta.publisher.is_empty() {
            publisher = meta.publisher;
        }
        if !meta.version.is_empty() {
            version = meta.version;
        }
        embedded_icon = meta.icon_bytes;
    }

    let parent_dir = nro_path.rsplit_once('/').map(|(d, _)| d);
    let cover_path = find_cover_path(fs, parent_dir, "", &title, None);

    GameEntry {
        id: nro_path.to_string(),
        title_id: 0,
        title,
        publisher,
        version,
        kind: GameKind::Homebrew,
        format: GameFormat::Nro,
        status: GameStatus::Ready,
        path: nro_path.to_string(),
        cover_path,
        embedded_icon,
        mods: None,
        last_played: String::from("Ready"),
        play_time: String::from("--"),
    }
}

fn parse_game_folder(fs: &dyn PlatformFs, dir: &str) -> Option<GameEntry> {
    let mut title = dir.rsplit('/').next().unwrap_or("Game").to_string();
    let mut publisher = String::new();
    let mut version = String::new();
    let mut title_id = 0u64;
    let mut kind = if dir.to_ascii_lowercase().contains("switch2") {
        GameKind::Switch2
    } else {
        GameKind::Switch1
    };

    if let Some(nacp_bytes) = fs.read_file(&format!("{dir}/control.nacp")) {
        if let Some(parsed) = parse_nacp(&nacp_bytes) {
            if !parsed.title.is_empty() {
                title = parsed.title;
            }
            if !parsed.publisher.is_empty() {
                publisher = parsed.publisher;
            }
            if !parsed.version.is_empty() {
                version = parsed.version;
            }
        }
    }

    if let Some(info_bytes) = fs.read_file(&format!("{dir}/info.txt")) {
        if let Ok(text) = core::str::from_utf8(&info_bytes) {
            for line in text.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    match k {
                        "title" if !v.is_empty() => title = String::from(v),
                        "publisher" if !v.is_empty() => publisher = String::from(v),
                        "version" if !v.is_empty() => version = String::from(v),
                        "title_id" => {
                            if let Ok(id) = u64::from_str_radix(v.trim_start_matches("0x"), 16) {
                                title_id = id;
                            }
                        }
                        "kind" => {
                            kind = match v {
                                "1" => GameKind::Switch1,
                                "2" => GameKind::Switch2,
                                "3" => GameKind::EnhancedEdition,
                                _ => kind,
                            };
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    let tid_hex = format!("{title_id:016x}");
    let cover_path = find_cover_path(fs, Some(dir), &tid_hex, &title, None);
    let mods = detect_mods(fs, &tid_hex);

    Some(GameEntry {
        id: dir.to_string(),
        title_id,
        title,
        publisher,
        version,
        kind,
        format: GameFormat::GameFolder,
        status: GameStatus::Ready,
        path: dir.to_string(),
        cover_path,
        embedded_icon: None,
        mods,
        last_played: String::from("Installed"),
        play_time: String::from("--"),
    })
}

fn entry_from_package(
    fs: &dyn PlatformFs,
    full_path: &str,
    filename: &str,
    parent_dir: &str,
    format: GameFormat,
) -> GameEntry {
    let lower_path = full_path.to_ascii_lowercase();
    let kind = if format == GameFormat::Nup || lower_path.contains("switch2") {
        GameKind::Switch2
    } else {
        GameKind::Switch1
    };

    let mut title_id = extract_tid_from_name(filename).unwrap_or(0);
    let mut title = clean_package_title(filename);
    let mut publisher = String::new();
    let mut version = extract_version_from_name(filename);
    let mut embedded_icon = None;

    if format == GameFormat::Nup {
        if let Some(meta) = parse_nup_metadata(fs, full_path) {
            if meta.title_id != 0 {
                title_id = meta.title_id;
            }
            if !meta.title.is_empty() {
                title = meta.title;
            }
            if !meta.publisher.is_empty() {
                publisher = meta.publisher;
            }
            if !meta.version.is_empty() {
                version = meta.version;
            }
            embedded_icon = meta.icon_bytes;
        }
    }

    let parent_name = parent_dir.rsplit('/').next().map(clean_package_title);
    let tid_hex = format!("{title_id:016x}");
    let cover_path = find_cover_path(
        fs,
        Some(parent_dir),
        if title_id != 0 { &tid_hex } else { "" },
        &title,
        parent_name.as_deref(),
    );
    let mods = if title_id != 0 {
        detect_mods(fs, &tid_hex)
    } else {
        None
    };

    let status = if format == GameFormat::Nup {
        GameStatus::Ready
    } else {
        GameStatus::NeedsExtract
    };

    GameEntry {
        id: full_path.to_string(),
        title_id,
        title,
        publisher,
        version,
        kind,
        format,
        status,
        path: full_path.to_string(),
        cover_path,
        embedded_icon,
        mods,
        last_played: String::from("On SD card"),
        play_time: String::from("--"),
    }
}

pub fn title_slug(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        let mapped = match ch {
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => Some('e'),
            'á' | 'à' | 'â' | 'ä' | 'Á' | 'À' | 'Â' | 'Ä' => Some('a'),
            'ó' | 'ò' | 'ô' | 'ö' | 'Ó' | 'Ò' | 'Ô' | 'Ö' => Some('o'),
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => Some('u'),
            'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => Some('i'),
            '\'' | '’' => None,
            c if c.is_ascii_alphanumeric() => Some(c.to_ascii_lowercase()),
            _ => Some('-'),
        };
        if let Some(c) = mapped {
            if c == '-' {
                if !slug.is_empty() && !prev_dash {
                    slug.push('-');
                    prev_dash = true;
                }
            } else {
                slug.push(c);
                prev_dash = false;
            }
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

pub fn find_cover_path(
    fs: &dyn PlatformFs,
    folder: Option<&str>,
    tid_hex: &str,
    title: &str,
    alt_title: Option<&str>,
) -> Option<String> {
    if let Some(dir) = folder {
        for name in ["cover.jpg", "cover.png", "banner.jpg", "banner.png"] {
            let p = format!("{dir}/{name}");
            if fs.exists(&p) {
                return Some(p);
            }
        }
    }
    if !tid_hex.is_empty() && tid_hex != "0000000000000000" {
        let lower = tid_hex.to_ascii_lowercase();
        let upper = tid_hex.to_ascii_uppercase();
        for base in ["/kanso/covers", "/nx2-flow/covers"] {
            for tid in [&lower, &upper] {
                for ext in ["jpg", "png"] {
                    let p = format!("{base}/{tid}.{ext}");
                    if fs.exists(&p) {
                        return Some(p);
                    }
                }
            }
        }
    }
    for candidate_title in core::iter::once(title).chain(alt_title.into_iter()) {
        let slug = title_slug(candidate_title);
        if !slug.is_empty() {
            for ext in ["jpg", "png"] {
                let p = format!("/kanso/covers/{slug}.{ext}");
                if fs.exists(&p) {
                    return Some(p);
                }
            }
        }
    }
    if let Some(dir) = folder {
        for name in ["icon.jpg", "icon.png"] {
            let p = format!("{dir}/{name}");
            if fs.exists(&p) {
                return Some(p);
            }
        }
    }
    None
}

pub fn detect_mods(fs: &dyn PlatformFs, tid_hex: &str) -> Option<ModInfo> {
    if tid_hex == "0000000000000000" || tid_hex.is_empty() {
        return None;
    }
    for root in ["/kanso", "/nx2-flow"] {
        let base = format!("{root}/{tid_hex}");
        if fs.is_dir(&base) {
            let romfs_files = count_files_shallow(fs, &format!("{base}/mods"));
            let exefs_patches = count_files_shallow(fs, &format!("{base}/exefs_patches"));
            if romfs_files > 0 || exefs_patches > 0 {
                return Some(ModInfo {
                    mod_dir: base,
                    romfs_files,
                    exefs_patches,
                });
            }
        }
    }
    None
}

fn count_files_shallow(fs: &dyn PlatformFs, path: &str) -> usize {
    if !fs.is_dir(path) {
        return 0;
    }
    let mut total = 0;
    for e in fs.read_dir(path) {
        if e.name.starts_with('.') {
            continue;
        }
        if e.is_dir {
            total += count_files_shallow(fs, &format!("{path}/{}", e.name));
        } else {
            total += 1;
        }
    }
    total
}

#[derive(Debug, Default)]
pub struct NacpMetadata {
    pub title: String,
    pub publisher: String,
    pub version: String,
}

/// Parses Nintendo Switch / Switch 2 `control.nacp` (0x4000 bytes, format 0 & Horizon 21+ format 1).
pub fn parse_nacp(bytes: &[u8]) -> Option<NacpMetadata> {
    if bytes.len() < 0x3080 {
        return None;
    }
    let mut title = String::new();
    let mut publisher = String::new();
    let format_flag = if bytes.len() > 0x3215 { bytes[0x3215] } else { 0 };

    if format_flag == 1 {
        let comp_len = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
        if comp_len > 0 && comp_len <= 0x2FFE && 2 + comp_len <= bytes.len() {
            if let Ok(raw) = miniz_oxide::inflate::decompress_to_vec(&bytes[2..2 + comp_len]) {
                read_nacp_lang_entries(&raw, &mut title, &mut publisher);
            }
        }
    } else {
        read_nacp_lang_entries(bytes, &mut title, &mut publisher);
    }

    let version = cstr_utf8(&bytes[0x3060..0x3070]);
    Some(NacpMetadata {
        title,
        publisher,
        version,
    })
}

fn read_nacp_lang_entries(buf: &[u8], title: &mut String, publisher: &mut String) {
    let entries = buf.len() / 0x300;
    for i in 0..entries {
        let off = i * 0x300;
        let t = cstr_utf8(&buf[off..off + 0x200]);
        if !t.is_empty() {
            *title = t;
            *publisher = cstr_utf8(&buf[off + 0x200..off + 0x300]);
            break;
        }
    }
}

fn cstr_utf8(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from(core::str::from_utf8(&slice[..end]).unwrap_or("").trim())
}

fn clean_stem(filename: &str) -> String {
    if let Some((stem, _)) = filename.rsplit_once('.') {
        String::from(stem)
    } else {
        String::from(filename)
    }
}

fn clean_package_title(filename: &str) -> String {
    let stem = clean_stem(filename);
    // Strip trailing [0100...] [v...] tags for display cleanliness
    let mut out = String::new();
    let mut in_bracket = false;
    for ch in stem.chars() {
        match ch {
            '[' | '(' => in_bracket = true,
            ']' | ')' => in_bracket = false,
            _ if !in_bracket => out.push(ch),
            _ => {}
        }
    }
    let trimmed = out.trim().replace('_', " ");
    if trimmed.is_empty() { stem } else { trimmed }
}

fn extract_tid_from_name(name: &str) -> Option<u64> {
    for part in name.split(&['[', ']', '(', ')', '.', '_', ' '][..]) {
        if part.len() == 16 && part.bytes().all(|b| b.is_ascii_hexdigit()) {
            if let Ok(v) = u64::from_str_radix(part, 16) {
                return Some(v);
            }
        }
    }
    None
}

fn extract_version_from_name(name: &str) -> String {
    if let Some(pos) = name.find("[v") {
        let rest = &name[pos + 2..];
        if let Some(end) = rest.find(']') {
            return format!("v{}", &rest[..end]);
        }
    }
    String::new()
}

pub fn load_cover_or_placeholder(fs: &dyn PlatformFs, game: &GameEntry) -> RgbaImage {
    if let Some(path) = &game.cover_path {
        if let Some(bytes) = fs.read_file(path) {
            if let Some(img) = RgbaImage::decode(&bytes) {
                return img;
            }
        }
    }
    if let Some(icon) = &game.embedded_icon {
        if let Some(img) = RgbaImage::decode(icon) {
            return img;
        }
    }
    RgbaImage::placeholder_for_title(&game.title)
}

pub fn preview_sample_library() -> Vec<GameEntry> {
    vec![
        GameEntry {
            id: String::from("botw-s2"),
            title_id: 0x01007EF00011E000,
            title: String::from("The Legend of Zelda: Breath of the Wild"),
            publisher: String::from("Nintendo"),
            version: String::from("Version 1.4.0"),
            kind: GameKind::EnhancedEdition,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch2/Zelda Breath of the Wild"),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/kanso/01007ef00011e000"),
                romfs_files: 3,
                exefs_patches: 1,
            }),
            last_played: String::from("Played today"),
            play_time: String::from("42h 15m"),
        },
        GameEntry {
            id: String::from("octopath2"),
            title_id: 0x0100A3501946E000,
            title: String::from("Octopath Traveler II"),
            publisher: String::from("Square Enix"),
            version: String::from("Version 1.1.1"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/Octopath Traveler II"),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/nx2-flow/0100a3501946e000"),
                romfs_files: 1,
                exefs_patches: 2,
            }),
            last_played: String::from("Played yesterday"),
            play_time: String::from("18h 40m"),
        },
        GameEntry {
            id: String::from("hades"),
            title_id: 0x0100535012974000,
            title: String::from("Hades"),
            publisher: String::from("Supergiant Games"),
            version: String::from("Version 1.0.3"),
            kind: GameKind::Switch1,
            format: GameFormat::Nsp,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/Hades"),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::from("3 days ago"),
            play_time: String::from("64h 10m"),
        },
        GameEntry {
            id: String::from("mkworld"),
            title_id: 0x0100999000100000,
            title: String::from("Mario Kart World"),
            publisher: String::from("Nintendo"),
            version: String::from("Version 1.2.0"),
            kind: GameKind::Switch2,
            format: GameFormat::Nup,
            status: GameStatus::Ready,
            path: String::from("/games/switch2/MarioKartWorld.nup"),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::from("Installed"),
            play_time: String::from("9h 05m"),
        },
        GameEntry {
            id: String::from("octopath1"),
            title_id: 0x010057D006492000,
            title: String::from("Octopath Traveler"),
            publisher: String::from("Square Enix"),
            version: String::from("Version 1.0.5"),
            kind: GameKind::Switch1,
            format: GameFormat::Nsz,
            status: GameStatus::NeedsExtract,
            path: String::from("/games/switch1/Octopath Traveler.nsz"),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/nx2-flow/010057d006492000"),
                romfs_files: 1,
                exefs_patches: 2,
            }),
            last_played: String::from("On SD card"),
            play_time: String::from("--"),
        },
        GameEntry {
            id: String::from("emerald-nx"),
            title_id: 0,
            title: String::from("Pokemon Smaragd (120Hz)"),
            publisher: String::from("Homebrew"),
            version: String::from("Switch 2"),
            kind: GameKind::Homebrew,
            format: GameFormat::Nro,
            status: GameStatus::Ready,
            path: String::from("/switch/emerald-nx/emerald-nx.nro"),
            cover_path: None,
            embedded_icon: None,
            mods: None,
            last_played: String::from("Installed"),
            play_time: String::from("2h 20m"),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_nacp_reads_title_and_version() {
        let mut buf = vec![0u8; 0x4000];
        let title = b"Octopath Traveler II";
        buf[..title.len()].copy_from_slice(title);
        let pub_name = b"Square Enix";
        buf[0x200..0x200 + pub_name.len()].copy_from_slice(pub_name);
        let ver = b"1.1.1";
        buf[0x3060..0x3060 + ver.len()].copy_from_slice(ver);

        let meta = parse_nacp(&buf).unwrap();
        assert_eq!(meta.title, "Octopath Traveler II");
        assert_eq!(meta.publisher, "Square Enix");
        assert_eq!(meta.version, "1.1.1");
    }

    #[test]
    fn parse_nacp_reads_horizon21_compressed_titles() {
        let mut raw = vec![0u8; 0x300];
        let title = b"Mario Kart World";
        raw[..title.len()].copy_from_slice(title);
        let pub_name = b"Nintendo";
        raw[0x200..0x200 + pub_name.len()].copy_from_slice(pub_name);

        let compressed = miniz_oxide::deflate::compress_to_vec(&raw, 6);
        let mut buf = vec![0u8; 0x4000];
        buf[0..2].copy_from_slice(&(compressed.len() as u16).to_le_bytes());
        buf[2..2 + compressed.len()].copy_from_slice(&compressed);
        buf[0x3060..0x3065].copy_from_slice(b"1.2.0");
        buf[0x3215] = 1;

        let meta = parse_nacp(&buf).unwrap();
        assert_eq!(meta.title, "Mario Kart World");
        assert_eq!(meta.publisher, "Nintendo");
        assert_eq!(meta.version, "1.2.0");
    }

    #[test]
    fn title_slug_normalizes_punctuation_and_accents() {
        assert_eq!(title_slug("Fire Emblem: Fortune's Weave"), "fire-emblem-fortunes-weave");
        assert_eq!(title_slug("Pokémon Scarlet"), "pokemon-scarlet");
        assert_eq!(title_slug("Super Mario Galaxy 1-2"), "super-mario-galaxy-1-2");
    }

    #[test]
    fn tid_extraction_handles_brackets() {
        let tid = extract_tid_from_name("Octopath Traveler [010057D006492000][v327680].nsz").unwrap();
        assert_eq!(tid, 0x010057D006492000);
    }
}
