//! Game library scanner, metadata/NACP parser, cover/mod discovery, and preview fixtures.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::containers::{parse_nro_metadata, parse_nup_metadata};
use crate::image::RgbaImage;
use crate::platform::{DirEntry, PlatformFs};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GameKind {
    Switch1,
    Switch2,
    EnhancedEdition,
    Homebrew,
    Gba,
    Gbc,
    Nds,
    Psp,
    GameCube,
}

impl GameKind {
    pub fn label(self) -> &'static str {
        match self {
            GameKind::Switch1 => "Switch 1",
            GameKind::Switch2 => "Switch 2",
            GameKind::EnhancedEdition => "Switch 2 Ed.",
            GameKind::Homebrew => "Homebrew",
            GameKind::Gba => "GBA",
            GameKind::Gbc => "GBC",
            GameKind::Nds => "NDS",
            GameKind::Psp => "PSP",
            GameKind::GameCube => "GameCube",
        }
    }

    /// The console as the menu shows it in a line of text: its logo (a character of [`crate::logo_glyphs`])
    /// where there is one, and words for the rest.
    pub fn mark(self) -> alloc::string::String {
        use crate::logo_glyphs as logo;
        let mut out = alloc::string::String::new();
        match self {
            GameKind::Switch1 => out.push(logo::SWITCH1),
            GameKind::Switch2 => out.push(logo::SWITCH2),
            GameKind::EnhancedEdition => {
                out.push(logo::SWITCH2);
                out.push_str(" Edition");
            }
            GameKind::Gba => out.push(logo::GBA),
            GameKind::Gbc => out.push(logo::GBC),
            GameKind::Nds => out.push(logo::NDS),
            GameKind::Psp => out.push(logo::PSP),
            GameKind::GameCube => out.push(logo::GAMECUBE),
            GameKind::Homebrew => out.push_str(self.label()),
        }
        out
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GameFormat {
    GameFolder,
    Nup,
    Nsp,
    Nsz,
    Nro,
    Rom,
}

impl GameFormat {
    pub fn label(self) -> &'static str {
        match self {
            GameFormat::GameFolder => "LayeredFS",
            GameFormat::Nup => "NUP",
            GameFormat::Nsp => "NSP",
            GameFormat::Nsz => "NSZ",
            GameFormat::Nro => "NRO",
            GameFormat::Rom => "ROM",
        }
    }

    /// The text the menu shows next to a game for its format. An unpacked game folder is the usual state of
    /// a game and gets no text.
    pub fn badge(self) -> Option<&'static str> {
        match self {
            GameFormat::GameFolder => None,
            other => Some(other.label()),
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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ModItemKind {
    RomFsFile,
    RomFsDir,
    ExeFsPatchFile,
    ExeFsPatchDir,
    ExeFsModule,
    ModPack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModItem {
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub kind: ModItemKind,
    pub source_path: String,
    pub rel_path: String,
    pub enabled: bool,
}

#[derive(Clone, Debug)]
pub struct ModInfo {
    pub mod_dir: String,
    pub romfs_files: usize,
    pub exefs_patches: usize,
    pub items: Vec<ModItem>,
}

impl ModInfo {
    pub fn enabled_count(&self) -> usize {
        self.items.iter().filter(|m| m.enabled).count()
    }

    pub fn enabled_romfs_count(&self) -> usize {
        self.items
            .iter()
            .filter(|m| {
                m.enabled
                    && matches!(
                        m.kind,
                        ModItemKind::RomFsFile | ModItemKind::RomFsDir | ModItemKind::ModPack
                    )
            })
            .count()
    }

    pub fn enabled_exefs_count(&self) -> usize {
        self.items
            .iter()
            .filter(|m| {
                m.enabled
                    && matches!(
                        m.kind,
                        ModItemKind::ExeFsPatchFile
                            | ModItemKind::ExeFsPatchDir
                            | ModItemKind::ExeFsModule
                            | ModItemKind::ModPack
                    )
            })
            .count()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PackageRole {
    Base,
    Update,
    Dlc,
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
    pub update_path: Option<String>,
    pub dlc_count: usize,
    pub redundant_packages: Vec<String>,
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

    pub fn has_active_mods(&self) -> bool {
        self.mods.as_ref().is_some_and(|m| m.enabled_count() > 0)
    }
}

struct ScannedItem {
    entry: GameEntry,
    role: PackageRole,
    parent_dir: String,
}

struct ScanCache {
    kanso_covers: BTreeMap<String, String>,
    nx2flow_covers: BTreeMap<String, String>,
    kanso_dirs: BTreeMap<String, String>,
    nx2flow_dirs: BTreeMap<String, String>,
    emu_cache: BTreeMap<u8, Option<(&'static str, &'static str)>>,
}

impl ScanCache {
    fn build(fs: &dyn PlatformFs) -> Self {
        Self {
            kanso_covers: Self::index_files(fs, "/kanso/covers"),
            nx2flow_covers: Self::index_files(fs, "/nx2-flow/covers"),
            kanso_dirs: Self::index_dirs(fs, "/kanso"),
            nx2flow_dirs: Self::index_dirs(fs, "/nx2-flow"),
            emu_cache: BTreeMap::new(),
        }
    }

    fn index_files(fs: &dyn PlatformFs, dir: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        if fs.is_dir(dir) {
            for e in fs.read_dir(dir) {
                if !e.is_dir && !e.name.starts_with('.') {
                    map.insert(e.name.to_ascii_lowercase(), e.name);
                }
            }
        }
        map
    }

    fn index_dirs(fs: &dyn PlatformFs, dir: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        if fs.is_dir(dir) {
            for e in fs.read_dir(dir) {
                if e.is_dir && !e.name.starts_with('.') {
                    map.insert(e.name.to_ascii_lowercase(), e.name);
                }
            }
        }
        map
    }

    fn emulator_for_rom(
        &mut self,
        fs: &dyn PlatformFs,
        kind: GameKind,
    ) -> Option<(&'static str, &'static str)> {
        let key = kind as u8;
        if let Some(&cached) = self.emu_cache.get(&key) {
            return cached;
        }
        let found = crate::layeredfs::find_emulator_for_rom(
            fs,
            kind,
            crate::layeredfs::LaunchMode::Auto,
        );
        self.emu_cache.insert(key, found);
        found
    }
}

pub fn scan_library(fs: &dyn PlatformFs, games_root: &str, include_homebrew: bool) -> Vec<GameEntry> {
    let mut cache = ScanCache::build(fs);
    let mut raw_items = Vec::new();
    let roots = [games_root, "/kanso/games"];
    for root in roots {
        if fs.is_dir(root) {
            scan_dir(fs, &cache, root, 0, &mut raw_items);
        }
    }
    let mut out = deduplicate_entries(fs, &cache, raw_items);
    scan_roms(fs, &mut cache, &mut out);
    if include_homebrew && fs.is_dir("/switch") {
        scan_homebrew(fs, Some(&cache), "/switch", &mut out);
    }
    out.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
    out
}

fn classify_package(format: GameFormat, title_id: u64, filename: &str) -> PackageRole {
    if matches!(format, GameFormat::GameFolder | GameFormat::Nro | GameFormat::Rom) {
        return PackageRole::Base;
    }
    if title_id != 0 {
        let low = title_id & 0xFFF;
        if low == 0x800 {
            return PackageRole::Update;
        }
        if low != 0 {
            return PackageRole::Dlc;
        }
    }
    let lower = filename.to_ascii_lowercase();
    if lower.contains("[upd")
        || lower.contains("(upd")
        || lower.contains(" update]")
        || lower.contains(" update ")
        || lower.contains("_upd_")
        || lower.ends_with(" update.nsp")
        || lower.ends_with(" update.nsz")
        || lower.ends_with(" update.nup")
    {
        PackageRole::Update
    } else if lower.contains("[dlc")
        || lower.contains("(dlc")
        || lower.contains(" dlc]")
        || lower.contains(" dlc ")
        || lower.contains("_dlc_")
    {
        PackageRole::Dlc
    } else {
        PackageRole::Base
    }
}

fn canonical_base_tid(tid: u64, role: PackageRole, known_bases: &[u64]) -> u64 {
    if tid == 0 {
        return 0;
    }
    match role {
        PackageRole::Base => tid,
        PackageRole::Update => tid & !0xFFF,
        PackageRole::Dlc => {
            if tid >= 0x1000 {
                let candidate = (tid - 0x1000) & !0xFFF;
                if known_bases.contains(&candidate) {
                    return candidate;
                }
            }
            let same_block = tid & !0xFFF;
            if known_bases.contains(&same_block) {
                same_block
            } else {
                0
            }
        }
    }
}

fn canonical_merge_slug(title: &str) -> String {
    let mut slug = title_slug(title);
    for suffix in ["-update", "-upd", "-patch", "-dlc", "-base"] {
        while slug.ends_with(suffix) {
            let new_len = slug.len() - suffix.len();
            slug.truncate(new_len);
        }
    }
    slug
}

fn is_leaf_game_folder(parent_dir: &str) -> bool {
    let norm = parent_dir.trim_end_matches('/');
    !norm.is_empty()
        && !matches!(
            norm,
            "/games" | "/games/switch1" | "/games/switch2" | "/kanso/games"
        )
}

fn is_better_primary(candidate_role: PackageRole, candidate_fmt: GameFormat, best_role: PackageRole, best_fmt: GameFormat) -> bool {
    fn role_rank(r: PackageRole) -> u8 {
        match r {
            PackageRole::Base => 2,
            PackageRole::Update => 1,
            PackageRole::Dlc => 0,
        }
    }
    fn fmt_rank(f: GameFormat) -> u8 {
        match f {
            GameFormat::GameFolder => 5,
            GameFormat::Nup => 4,
            GameFormat::Nsp => 3,
            GameFormat::Nsz => 2,
            GameFormat::Rom => 1,
            GameFormat::Nro => 0,
        }
    }
    (role_rank(candidate_role), fmt_rank(candidate_fmt))
        > (role_rank(best_role), fmt_rank(best_fmt))
}

fn parse_numeric_version(v: &str) -> Option<u64> {
    let trimmed = v.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        return Some(n);
    }
    // Semver like 1.2.3 -> packed u64 for ordering comparison
    let mut acc = 0u64;
    let mut parts = 0usize;
    for p in trimmed.split('.') {
        let num = p.parse::<u64>().ok()?;
        acc = acc.saturating_mul(10000).saturating_add(num);
        parts += 1;
    }
    if parts > 0 { Some(acc) } else { None }
}

fn is_newer_version(candidate: &str, current: &str) -> bool {
    if candidate.is_empty() {
        return false;
    }
    if current.is_empty() || current.eq_ignore_ascii_case("v0") || current == "0" {
        return true;
    }
    match (parse_numeric_version(candidate), parse_numeric_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => candidate != current,
    }
}

struct MergedGroup {
    base_tid: u64,
    slug: String,
    items: Vec<ScannedItem>,
}

fn deduplicate_entries(fs: &dyn PlatformFs, cache: &ScanCache, items: Vec<ScannedItem>) -> Vec<GameEntry> {
    let mut known_bases = Vec::new();
    for item in &items {
        if item.entry.title_id != 0 {
            let candidate = match item.role {
                PackageRole::Base => item.entry.title_id,
                PackageRole::Update => item.entry.title_id & !0xFFF,
                PackageRole::Dlc => 0,
            };
            if candidate != 0 && !known_bases.contains(&candidate) {
                known_bases.push(candidate);
            }
        }
    }

    // Pass 1: Group items with a non-zero canonical Base Title ID
    let mut groups: Vec<MergedGroup> = Vec::new();
    for item in items {
        let base_tid = canonical_base_tid(item.entry.title_id, item.role, &known_bases);
        let slug = canonical_merge_slug(&item.entry.title);
        if base_tid != 0 {
            if let Some(g) = groups.iter_mut().find(|g| g.base_tid == base_tid) {
                if g.slug.is_empty() && !slug.is_empty() {
                    g.slug = slug;
                }
                g.items.push(item);
                continue;
            }
        }
        groups.push(MergedGroup {
            base_tid,
            slug,
            items: vec![item],
        });
    }

    // Pass 2: Merge remaining groups by matching canonical slug (without conflicting non-zero TIDs)
    // or matching per-game leaf folder when an Update/DLC has no TID match.
    let mut merged: Vec<MergedGroup> = Vec::new();
    for group in groups {
        let has_only_addon = group
            .items
            .iter()
            .all(|i| matches!(i.role, PackageRole::Update | PackageRole::Dlc));
        let group_leaf_dir = if group.items.len() == 1 && is_leaf_game_folder(&group.items[0].parent_dir) {
            Some(group.items[0].parent_dir.as_str())
        } else {
            None
        };

        let target_idx = merged.iter().position(|existing| {
            let compatible_tid =
                existing.base_tid == 0 || group.base_tid == 0 || existing.base_tid == group.base_tid;
            if !compatible_tid {
                return false;
            }
            if !group.slug.is_empty() && existing.slug == group.slug {
                return true;
            }
            if has_only_addon {
                if let Some(leaf) = group_leaf_dir {
                    return existing.items.iter().any(|it| it.parent_dir == leaf);
                }
            }
            false
        });

        if let Some(idx) = target_idx {
            let dst = &mut merged[idx];
            if dst.base_tid == 0 && group.base_tid != 0 {
                dst.base_tid = group.base_tid;
            }
            if dst.slug.is_empty() && !group.slug.is_empty() {
                dst.slug = group.slug;
            }
            dst.items.extend(group.items);
        } else {
            merged.push(group);
        }
    }

    // Collapse each group into a single GameEntry
    let mut out = Vec::with_capacity(merged.len());
    for group in merged {
        let mut items = group.items;
        let mut best_idx = 0usize;
        for i in 1..items.len() {
            if is_better_primary(
                items[i].role,
                items[i].entry.format,
                items[best_idx].role,
                items[best_idx].entry.format,
            ) {
                best_idx = i;
            }
        }
        let primary_item = items.swap_remove(best_idx);
        let primary_role = primary_item.role;
        let mut primary = primary_item.entry;

        if group.base_tid != 0 {
            primary.title_id = group.base_tid;
        }
        if matches!(primary_role, PackageRole::Update | PackageRole::Dlc) {
            for suffix in [" Update", " update", " DLC", " dlc"] {
                if let Some(stripped) = primary.title.strip_suffix(suffix) {
                    primary.title = String::from(stripped.trim());
                    break;
                }
            }
        }

        let mut best_update_ver = String::new();
        for other in items {
            let other_entry = other.entry;
            if primary.publisher.is_empty() && !other_entry.publisher.is_empty() {
                primary.publisher = other_entry.publisher;
            }
            if primary.cover_path.is_none() && other_entry.cover_path.is_some() {
                primary.cover_path = other_entry.cover_path;
            }
            if primary.embedded_icon.is_none() && other_entry.embedded_icon.is_some() {
                primary.embedded_icon = other_entry.embedded_icon;
            }
            if primary.mods.is_none() && other_entry.mods.is_some() {
                primary.mods = other_entry.mods;
            }
            if primary.kind == GameKind::Switch1 && other_entry.kind == GameKind::Switch2 {
                primary.kind = GameKind::Switch2;
            }
            if primary.format == GameFormat::GameFolder
                && other_entry.format != GameFormat::GameFolder
                && !other_entry.path.is_empty()
                && !primary.redundant_packages.contains(&other_entry.path)
            {
                primary.redundant_packages.push(other_entry.path.clone());
            }

            match other.role {
                PackageRole::Update => {
                    if primary.update_path.is_none()
                        || is_newer_version(&other_entry.version, &best_update_ver)
                    {
                        primary.update_path = Some(other_entry.path);
                        best_update_ver = other_entry.version.clone();
                    }
                    if is_newer_version(&other_entry.version, &primary.version) {
                        primary.version = other_entry.version;
                    }
                }
                PackageRole::Dlc => {
                    primary.dlc_count += 1;
                }
                PackageRole::Base => {
                    if primary.version.is_empty() && !other_entry.version.is_empty() {
                        primary.version = other_entry.version;
                    }
                }
            }
        }

        if primary.title_id != 0 {
            let tid_hex = format!("{:016x}", primary.title_id);
            if primary.cover_path.is_none() {
                primary.cover_path =
                    find_cover_path_cached(fs, Some(cache), None, None, &tid_hex, &primary.title, None);
            }
            if primary.mods.is_none() {
                let gdir = if primary.format == GameFormat::GameFolder {
                    Some(primary.path.as_str())
                } else {
                    None
                };
                primary.mods = detect_mods_cached(fs, Some(cache), &tid_hex, gdir);
            }
        }

        out.push(primary);
    }

    out
}

fn scan_dir(
    fs: &dyn PlatformFs,
    cache: &ScanCache,
    dir: &str,
    depth: usize,
    out: &mut Vec<ScannedItem>,
) {
    if depth > 3 {
        return;
    }
    let items = fs.read_dir(dir);
    // Check if this directory itself is a LayeredFS-ready game folder (exefs/ or info.txt)
    let looks_like_game_folder = depth > 0
        && items
            .iter()
            .any(|e| (e.is_dir && e.name == "exefs") || (!e.is_dir && e.name == "info.txt"));
    if looks_like_game_folder {
        if let Some(entry) = parse_game_folder(fs, cache, dir, &items) {
            out.push(ScannedItem {
                entry,
                role: PackageRole::Base,
                parent_dir: String::from(dir),
            });
            return;
        }
    }

    let has_nameless_parts = depth > 0
        && items.iter().any(|e| !e.is_dir && e.name == "00")
        && items.iter().any(|e| !e.is_dir && e.name == "01");
    if has_nameless_parts {
        let first_part = format!("{}/00", dir.trim_end_matches('/'));
        let folder_name = dir.rsplit('/').next().unwrap_or("Game");
        let entry = entry_from_package(fs, cache, &first_part, folder_name, dir, &items, GameFormat::Nup);
        let role = classify_package(GameFormat::Nup, entry.title_id, folder_name);
        out.push(ScannedItem {
            entry,
            role,
            parent_dir: String::from(dir),
        });
        return;
    }

    for item in &items {
        if item.name.starts_with('.') {
            continue;
        }
        let full = format!("{}/{}", dir.trim_end_matches('/'), item.name);
        if item.is_dir {
            scan_dir(fs, cache, &full, depth + 1, out);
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
                let entry = entry_from_package(fs, cache, &full, &item.name, dir, &items, fmt);
                let role = classify_package(fmt, entry.title_id, &item.name);
                out.push(ScannedItem {
                    entry,
                    role,
                    parent_dir: String::from(dir),
                });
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

pub fn is_emulator_tool(entry: &GameEntry) -> bool {
    let lp = entry.path.to_ascii_lowercase();
    let lt = entry.title.to_ascii_lowercase();
    [
        "mgba",
        "melonds",
        "retroarch",
        "ppsspp",
        "snes9x",
        "nes",
        "flycast",
        "dolphin",
        "citra",
        "duckstation",
    ]
    .iter()
    .any(|kw| lp.contains(kw) || lt.contains(kw))
}

pub fn scan_tools(fs: &dyn PlatformFs) -> Vec<GameEntry> {
    let cache = ScanCache::build(fs);
    let mut out: Vec<GameEntry> = Vec::new();
    let mut seen_paths: Vec<String> = Vec::new();

    if fs.exists("/switch/hbmenu/hbmenu.nro") {
        let mut hb = entry_from_nro(fs, Some(&cache), None, "/switch/hbmenu/hbmenu.nro", "hbmenu.nro");
        hb.title = String::from("hbmenu (Original)");
        if hb.publisher == "Homebrew" || hb.publisher.is_empty() {
            hb.publisher = String::from("SwitchBrew");
        }
        seen_paths.push(hb.path.to_ascii_lowercase());
        out.push(hb);
    } else if fs.exists("/hbmenu.nro") && !crate::layeredfs::is_kanso_default_launcher(fs) {
        let mut hb = entry_from_nro(fs, Some(&cache), None, "/hbmenu.nro", "hbmenu.nro");
        hb.title = String::from("hbmenu (Original)");
        if hb.publisher == "Homebrew" || hb.publisher.is_empty() {
            hb.publisher = String::from("SwitchBrew");
        }
        seen_paths.push(hb.path.to_ascii_lowercase());
        out.push(hb);
    }

    if fs.is_dir("/switch") {
        let mut scanned = Vec::new();
        scan_homebrew(fs, Some(&cache), "/switch", &mut scanned);
        for item in scanned {
            let lp = item.path.to_ascii_lowercase();
            if lp.ends_with("/nx2-game.nro")
                || lp.ends_with("/kanso-loader.nro")
                || lp.contains("/switch/kanso/")
                || lp.ends_with("/emerald-nx.nro")
                || seen_paths.contains(&lp)
            {
                continue;
            }
            seen_paths.push(lp);
            out.push(item);
        }
    }

    out.sort_by(|a, b| {
        let a_hb = a.path.to_ascii_lowercase().contains("hbmenu");
        let b_hb = b.path.to_ascii_lowercase().contains("hbmenu");
        match (a_hb, b_hb) {
            (true, false) => core::cmp::Ordering::Less,
            (false, true) => core::cmp::Ordering::Greater,
            _ => a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()),
        }
    });
    out
}

/// GameCube disc images that Dolphin's Switch frontend opens from a launch argument.
const GAMECUBE_EXTS: &[&str] = &[".iso", ".gcm", ".rvz", ".gcz", ".ciso", ".tgc"];

fn scan_roms(fs: &dyn PlatformFs, cache: &mut ScanCache, out: &mut Vec<GameEntry>) {
    let specs: &[(&str, GameKind, &[&str], &str)] = &[
        ("/roms/gba", GameKind::Gba, &[".gba"], "Game Boy Advance"),
        ("/roms/gbc", GameKind::Gbc, &[".gbc", ".gb"], "Game Boy Color"),
        ("/roms/gb", GameKind::Gbc, &[".gb", ".gbc"], "Game Boy"),
        ("/roms/nds", GameKind::Nds, &[".nds", ".dsi"], "Nintendo DS"),
        ("/roms/psp", GameKind::Psp, &[".iso", ".cso", ".pbp"], "PlayStation Portable"),
        ("/roms/gc", GameKind::GameCube, GAMECUBE_EXTS, "Nintendo GameCube"),
        ("/roms/gamecube", GameKind::GameCube, GAMECUBE_EXTS, "Nintendo GameCube"),
    ];

    for &(dir, kind, exts, platform_name) in specs {
        if !fs.is_dir(dir) {
            continue;
        }
        let dir_items = fs.read_dir(dir);
        for item in &dir_items {
            if item.is_dir || item.name.starts_with('.') {
                continue;
            }
            let lower = item.name.to_ascii_lowercase();
            if !exts.iter().any(|ext| lower.ends_with(ext)) {
                continue;
            }
            let full = format!("{dir}/{}", item.name);
            let stem = clean_stem(&item.name);
            let (title, version) = split_rom_title_version(&stem);
            let cover_path = find_cover_path_cached(
                fs,
                Some(cache),
                Some(dir),
                Some(&dir_items),
                "",
                &title,
                Some(&stem),
            );
            let emu = cache.emulator_for_rom(fs, kind);
            let status = if emu.is_some() {
                GameStatus::Ready
            } else {
                GameStatus::NeedsDonor
            };
            let emu_note = emu
                .map(|(_, label)| format!("Via {label}"))
                .unwrap_or_else(|| String::from("Emulator .nro missing"));
            out.push(GameEntry {
                id: full.clone(),
                title_id: 0,
                title,
                publisher: String::from(platform_name),
                version,
                kind,
                format: GameFormat::Rom,
                status,
                path: full,
                update_path: None,
                dlc_count: 0,
                redundant_packages: Vec::new(),
                cover_path,
                embedded_icon: None,
                mods: None,
                last_played: emu_note,
                play_time: String::from("On SD card"),
            });
        }
    }
}

fn split_rom_title_version(stem: &str) -> (String, String) {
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
    let cleaned = out.trim().replace('_', " ");
    let cleaned = if cleaned.is_empty() { String::from(stem) } else { cleaned };
    // Split trailing " v1.2.3..." or " v0.95..." into clean title + version
    let lower = cleaned.to_ascii_lowercase();
    if let Some(pos) = lower.rfind(" v") {
        let after = &cleaned[pos + 2..];
        if after.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            let t = cleaned[..pos].trim();
            if !t.is_empty() {
                return (String::from(t), format!("v{after}"));
            }
        }
    }
    (cleaned, String::new())
}

fn scan_homebrew(
    fs: &dyn PlatformFs,
    cache: Option<&ScanCache>,
    switch_dir: &str,
    out: &mut Vec<GameEntry>,
) {
    let switch_items = fs.read_dir(switch_dir);
    for item in &switch_items {
        if item.name.starts_with('.') || item.name == "kanso" {
            continue;
        }
        let full = format!("{switch_dir}/{}", item.name);
        if item.is_dir {
            let sub_items = fs.read_dir(&full);
            let nros: Vec<_> = sub_items
                .iter()
                .filter(|sub| {
                    if sub.is_dir {
                        return false;
                    }
                    let l = sub.name.to_ascii_lowercase();
                    l.ends_with(".nro") && l != "nx2-game.nro" && l != "kanso-loader.nro"
                })
                .collect();
            if let Some(best) = nros.iter().find(|s| s.name != "emerald-nx.nro").or(nros.first()) {
                let nro_path = format!("{full}/{}", best.name);
                out.push(entry_from_nro(fs, cache, Some(&sub_items), &nro_path, &best.name));
            }
        } else if item.name.to_ascii_lowercase().ends_with(".nro") {
            out.push(entry_from_nro(
                fs,
                cache,
                Some(&switch_items),
                &full,
                &item.name,
            ));
        }
    }
}

fn entry_from_nro(
    fs: &dyn PlatformFs,
    cache: Option<&ScanCache>,
    folder_items: Option<&[DirEntry]>,
    nro_path: &str,
    filename: &str,
) -> GameEntry {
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
    let cover_path = find_cover_path_cached(fs, cache, parent_dir, folder_items, "", &title, None);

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
        update_path: None,
        dlc_count: 0,
        redundant_packages: Vec::new(),
        cover_path,
        embedded_icon,
        mods: None,
        last_played: String::from("Ready"),
        play_time: String::from("--"),
    }
}

fn parse_game_folder(
    fs: &dyn PlatformFs,
    cache: &ScanCache,
    dir: &str,
    dir_items: &[DirEntry],
) -> Option<GameEntry> {
    let mut title = dir.rsplit('/').next().unwrap_or("Game").to_string();
    let mut publisher = String::new();
    let mut version = String::new();
    let mut title_id = 0u64;
    let mut kind = if dir.to_ascii_lowercase().contains("switch2") {
        GameKind::Switch2
    } else {
        GameKind::Switch1
    };

    if dir_items.iter().any(|e| !e.is_dir && e.name == "control.nacp") {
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
    }

    if dir_items.iter().any(|e| !e.is_dir && e.name == "info.txt") {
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
    }

    let tid_hex = format!("{title_id:016x}");
    let cover_path =
        find_cover_path_cached(fs, Some(cache), Some(dir), Some(dir_items), &tid_hex, &title, None);
    let mods = detect_mods_cached(fs, Some(cache), &tid_hex, Some(dir));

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
        update_path: None,
        dlc_count: 0,
        redundant_packages: Vec::new(),
        cover_path,
        embedded_icon: None,
        mods,
        last_played: String::from("Installed"),
        play_time: String::from("--"),
    })
}

fn entry_from_package(
    fs: &dyn PlatformFs,
    cache: &ScanCache,
    full_path: &str,
    filename: &str,
    parent_dir: &str,
    parent_items: &[DirEntry],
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
    let lookup_tid = if (title_id & 0xFFF) == 0x800 {
        title_id & !0xFFF
    } else {
        title_id
    };
    let tid_hex = format!("{lookup_tid:016x}");
    let cover_path = find_cover_path_cached(
        fs,
        Some(cache),
        Some(parent_dir),
        Some(parent_items),
        if lookup_tid != 0 { &tid_hex } else { "" },
        &title,
        parent_name.as_deref(),
    );
    let mods = if lookup_tid != 0 {
        detect_mods_cached(fs, Some(cache), &tid_hex, None)
    } else {
        None
    };

    // Every package is unpacked once into a game folder (a .nup too: the Kanso loader starts folders only).
    let status = GameStatus::NeedsExtract;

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
        update_path: None,
        dlc_count: 0,
        redundant_packages: Vec::new(),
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
    find_cover_path_cached(fs, None, folder, None, tid_hex, title, alt_title)
}

fn find_cover_path_cached(
    fs: &dyn PlatformFs,
    cache: Option<&ScanCache>,
    folder: Option<&str>,
    folder_items: Option<&[DirEntry]>,
    tid_hex: &str,
    title: &str,
    alt_title: Option<&str>,
) -> Option<String> {
    let find_in_folder = |name: &str| -> Option<String> {
        let dir = folder?;
        if let Some(items) = folder_items {
            items
                .iter()
                .find(|e| !e.is_dir && e.name.eq_ignore_ascii_case(name))
                .map(|e| format!("{}/{}", dir.trim_end_matches('/'), e.name))
        } else {
            let p = format!("{}/{}", dir.trim_end_matches('/'), name);
            if fs.exists(&p) { Some(p) } else { None }
        }
    };

    for name in ["cover.jpg", "cover.png", "banner.jpg", "banner.png"] {
        if let Some(hit) = find_in_folder(name) {
            return Some(hit);
        }
    }
    if !tid_hex.is_empty() && tid_hex != "0000000000000000" {
        let lower = tid_hex.to_ascii_lowercase();
        let upper = tid_hex.to_ascii_uppercase();
        if let Some(c) = cache {
            for (base, map) in [
                ("/kanso/covers", &c.kanso_covers),
                ("/nx2-flow/covers", &c.nx2flow_covers),
            ] {
                for ext in ["jpg", "png"] {
                    let key = format!("{lower}.{ext}");
                    if let Some(orig) = map.get(&key) {
                        return Some(format!("{base}/{orig}"));
                    }
                }
            }
        } else {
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
    }
    for candidate_title in core::iter::once(title).chain(alt_title.into_iter()) {
        let slug = title_slug(candidate_title);
        if !slug.is_empty() {
            if let Some(c) = cache {
                for ext in ["jpg", "png"] {
                    let key = format!("{slug}.{ext}");
                    if let Some(orig) = c.kanso_covers.get(&key) {
                        return Some(format!("/kanso/covers/{orig}"));
                    }
                }
            } else {
                for ext in ["jpg", "png"] {
                    let p = format!("/kanso/covers/{slug}.{ext}");
                    if fs.exists(&p) {
                        return Some(p);
                    }
                }
            }
        }
    }
    for name in ["icon.jpg", "icon.png"] {
        if let Some(hit) = find_in_folder(name) {
            return Some(hit);
        }
    }
    None
}

pub fn detect_mods(fs: &dyn PlatformFs, tid_hex: &str) -> Option<ModInfo> {
    detect_mods_cached(fs, None, tid_hex, None)
}

fn collect_files_rel(
    fs: &dyn PlatformFs,
    root: &str,
    prefix: &str,
    out: &mut Vec<(String, String)>,
) {
    collect_files_rel_capped(fs, root, prefix, out, usize::MAX);
}

fn collect_files_rel_capped(
    fs: &dyn PlatformFs,
    root: &str,
    prefix: &str,
    out: &mut Vec<(String, String)>,
    limit: usize,
) {
    if out.len() >= limit || !fs.is_dir(root) {
        return;
    }
    for e in fs.read_dir(root) {
        if out.len() >= limit {
            break;
        }
        if e.name.starts_with('.') {
            continue;
        }
        let full = format!("{root}/{}", e.name);
        let rel = if prefix.is_empty() {
            e.name.clone()
        } else {
            format!("{prefix}/{}", e.name)
        };
        if e.is_dir {
            collect_files_rel_capped(fs, &full, &rel, out, limit);
        } else {
            out.push((rel, full));
        }
    }
}

fn is_ips_filename(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".ips") || l.ends_with(".ips32")
}

fn load_mod_labels(
    fs: &dyn PlatformFs,
    mod_dir: &str,
) -> BTreeMap<String, (String, Option<String>)> {
    let mut map = BTreeMap::new();
    let path = format!("{mod_dir}/mods.ini");
    let Some(bytes) = fs.read_file(&path) else {
        return map;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return map;
    };
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() || val.is_empty() {
            continue;
        }
        let (name, sub) = if let Some((n, s)) = val.split_once('|') {
            let n = n.trim();
            let s = s.trim();
            (
                String::from(n),
                if s.is_empty() {
                    None
                } else {
                    Some(String::from(s))
                },
            )
        } else {
            (String::from(val), None)
        };
        if !name.is_empty() {
            map.insert(key.to_ascii_lowercase(), (name, sub));
        }
    }
    map
}

fn load_game_nso_build_ids(fs: &dyn PlatformFs, game_dir: Option<&str>) -> Vec<(String, [u8; 32])> {
    let mut out = Vec::new();
    let Some(gd) = game_dir else {
        return out;
    };
    let exefs = format!("{gd}/exefs");
    if !fs.is_dir(&exefs) {
        return out;
    }
    for name in [
        "main", "sdk", "rtld", "subsdk0", "subsdk1", "subsdk2", "subsdk3",
    ] {
        let p = format!("{exefs}/{name}");
        if let Some(hdr) = fs.read_range(&p, 0, 0x60) {
            if let Some(bid) = crate::nso_patch::read_nso_build_id(&hdr) {
                out.push((String::from(name), bid));
            }
        }
    }
    out
}

fn detect_mods_cached(
    fs: &dyn PlatformFs,
    cache: Option<&ScanCache>,
    tid_hex: &str,
    game_dir: Option<&str>,
) -> Option<ModInfo> {
    if tid_hex == "0000000000000000" || tid_hex.is_empty() {
        return None;
    }
    let tid_lower = tid_hex.to_ascii_lowercase();
    let sources: [(&str, Option<&BTreeMap<String, String>>); 2] = match cache {
        Some(c) => [
            ("/kanso", Some(&c.kanso_dirs)),
            ("/nx2-flow", Some(&c.nx2flow_dirs)),
        ],
        None => [("/kanso", None), ("/nx2-flow", None)],
    };
    let disabled = crate::layeredfs::load_disabled_mods(fs, &tid_lower);

    for (root, maybe_map) in sources {
        let base = if let Some(map) = maybe_map {
            match map.get(&tid_lower) {
                Some(orig) => format!("{root}/{orig}"),
                None => continue,
            }
        } else {
            let p = format!("{root}/{tid_hex}");
            if !fs.is_dir(&p) {
                continue;
            }
            p
        };

        let mut items: Vec<ModItem> = Vec::new();
        let mut romfs_files = 0usize;
        let mut exefs_patches = 0usize;

        let mods_root = format!("{base}/mods");
        if fs.is_dir(&mods_root) {
            for e in fs.read_dir(&mods_root) {
                if e.name.starts_with('.') || !e.is_dir {
                    continue;
                }
                if e.name.eq_ignore_ascii_case("romfs") {
                    let romfs_dir = format!("{mods_root}/{}", e.name);
                    let mut collected = Vec::new();
                    collect_files_rel_capped(fs, &romfs_dir, "", &mut collected, 9);
                    romfs_files += collected.len();
                    if collected.len() <= 8 {
                        for (rel, full) in collected {
                            let id = format!("romfs:{rel}");
                            let fname = rel.rsplit('/').next().unwrap_or(&rel).to_string();
                            let enabled = !disabled.contains(&id);
                            items.push(ModItem {
                                id,
                                name: fname,
                                subtitle: format!("RomFS  ·  {rel}"),
                                kind: ModItemKind::RomFsFile,
                                source_path: full,
                                rel_path: rel,
                                enabled,
                            });
                        }
                    } else {
                        let id = String::from("romfs:all");
                        let enabled = !disabled.contains(&id);
                        items.push(ModItem {
                            id,
                            name: String::from("RomFS Overlay"),
                            subtitle: format!("RomFS  ·  {romfs_dir}"),
                            kind: ModItemKind::RomFsDir,
                            source_path: romfs_dir,
                            rel_path: String::new(),
                            enabled,
                        });
                    }
                } else if !e.name.eq_ignore_ascii_case("exefs_patches") {
                    let pack_dir = format!("{mods_root}/{}", e.name);
                    let pack_rom = count_files_shallow(fs, &format!("{pack_dir}/romfs"));
                    let pack_ips = count_files_shallow(fs, &format!("{pack_dir}/exefs_patches"));
                    let pack_exefs = fs
                        .read_dir(&format!("{pack_dir}/exefs"))
                        .into_iter()
                        .filter(|f| {
                            !f.is_dir
                                && !f.name.starts_with('.')
                                && !f.name.eq_ignore_ascii_case("main.npdm")
                        })
                        .count();
                    let pack_code = pack_ips + pack_exefs;
                    if pack_rom > 0 || pack_code > 0 {
                        romfs_files += pack_rom;
                        exefs_patches += pack_code;
                        let id = format!("pack:{}", e.name);
                        let enabled = !disabled.contains(&id);
                        items.push(ModItem {
                            id,
                            name: e.name.clone(),
                            subtitle: format!("Mod Pack  ·  {pack_rom} RomFS, {pack_code} ExeFS"),
                            kind: ModItemKind::ModPack,
                            source_path: pack_dir,
                            rel_path: String::new(),
                            enabled,
                        });
                    }
                }
            }
        }

        let exefs_root = format!("{base}/exefs");
        let patches_root = format!("{base}/exefs_patches");
        let exefs_entries = if fs.is_dir(&exefs_root) {
            fs.read_dir(&exefs_root)
        } else {
            Vec::new()
        };
        let patch_entries = if fs.is_dir(&patches_root) {
            fs.read_dir(&patches_root)
        } else {
            Vec::new()
        };
        let has_any_code = exefs_entries.iter().any(|e| !e.name.starts_with('.'))
            || patch_entries.iter().any(|e| !e.name.starts_with('.'));
        let build_ids = if has_any_code {
            load_game_nso_build_ids(fs, game_dir)
        } else {
            Vec::new()
        };

        for e in exefs_entries {
            if e.is_dir || e.name.starts_with('.') || e.name.eq_ignore_ascii_case("main.npdm") {
                continue;
            }
            let full = format!("{exefs_root}/{}", e.name);
            exefs_patches += 1;
            if is_ips_filename(&e.name) {
                let matched_mod = build_ids
                    .iter()
                    .find(|(_, bid)| crate::nso_patch::ips_name_matches_build_id(&e.name, bid))
                    .map(|(m, _)| m.as_str());
                let (title, subtitle) = if let Some(m) = matched_mod {
                    (
                        format!("{m} ExeFS Patch"),
                        format!("ExeFS IPS  ·  {}", e.name),
                    )
                } else {
                    (e.name.clone(), String::from("ExeFS IPS Patch"))
                };
                let id = format!("exefs_ips:{}", e.name);
                let enabled = !disabled.contains(&id);
                items.push(ModItem {
                    id,
                    name: title,
                    subtitle,
                    kind: ModItemKind::ExeFsPatchFile,
                    source_path: full,
                    rel_path: String::new(),
                    enabled,
                });
            } else {
                let id = format!("exefs_mod:{}", e.name);
                let enabled = !disabled.contains(&id);
                items.push(ModItem {
                    id,
                    name: format!("{} (ExeFS Module)", e.name),
                    subtitle: format!("ExeFS Code Mod  ·  exefs/{}", e.name),
                    kind: ModItemKind::ExeFsModule,
                    source_path: full,
                    rel_path: String::new(),
                    enabled,
                });
            }
        }

        if !patch_entries.is_empty() {
            for e in patch_entries {
                if e.name.starts_with('.') {
                    continue;
                }
                let full = format!("{patches_root}/{}", e.name);
                if !e.is_dir {
                    if !is_ips_filename(&e.name) {
                        continue;
                    }
                    exefs_patches += 1;
                    let matched_mod = build_ids
                        .iter()
                        .find(|(_, bid)| crate::nso_patch::ips_name_matches_build_id(&e.name, bid))
                        .map(|(m, _)| m.as_str());
                    let (title, subtitle) = if let Some(m) = matched_mod {
                        (
                            format!("{m} ExeFS Patch"),
                            format!("ExeFS IPS  ·  {}", e.name),
                        )
                    } else {
                        (e.name.clone(), String::from("ExeFS IPS Patch"))
                    };
                    let id = format!("ips:{}", e.name);
                    let enabled = !disabled.contains(&id);
                    items.push(ModItem {
                        id,
                        name: title,
                        subtitle,
                        kind: ModItemKind::ExeFsPatchFile,
                        source_path: full,
                        rel_path: String::new(),
                        enabled,
                    });
                } else {
                    let mut dir_ips = Vec::new();
                    collect_files_rel(fs, &full, "", &mut dir_ips);
                    dir_ips.retain(|(rel, _)| is_ips_filename(rel));
                    if !dir_ips.is_empty() {
                        exefs_patches += dir_ips.len();
                        let mut mods_matched: Vec<&str> = Vec::new();
                        for (rel, _) in &dir_ips {
                            if let Some((m, _)) = build_ids
                                .iter()
                                .find(|(_, bid)| crate::nso_patch::ips_name_matches_build_id(rel, bid))
                            {
                                if !mods_matched.contains(&m.as_str()) {
                                    mods_matched.push(m.as_str());
                                }
                            }
                        }
                        let subtitle = if mods_matched.is_empty() {
                            format!("ExeFS IPS Set  ·  {} file(s)", dir_ips.len())
                        } else {
                            format!(
                                "ExeFS IPS ({})  ·  {} file(s)",
                                mods_matched.join(", "),
                                dir_ips.len()
                            )
                        };
                        let id = format!("ipsdir:{}", e.name);
                        let enabled = !disabled.contains(&id);
                        items.push(ModItem {
                            id,
                            name: e.name.clone(),
                            subtitle,
                            kind: ModItemKind::ExeFsPatchDir,
                            source_path: full,
                            rel_path: String::new(),
                            enabled,
                        });
                    }
                }
            }
        }

        if romfs_files > 0 || exefs_patches > 0 {
            let labels = load_mod_labels(fs, &base);
            if !labels.is_empty() {
                for item in &mut items {
                    let id_key = item.id.to_ascii_lowercase();
                    let fname_key = item
                        .source_path
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if let Some((name, sub)) = labels.get(&id_key).or_else(|| labels.get(&fname_key)) {
                        item.name = name.clone();
                        if let Some(custom_sub) = sub {
                            item.subtitle = custom_sub.clone();
                        }
                    }
                }
            }
            items.sort_by(|a, b| {
                fn rank(k: ModItemKind) -> u8 {
                    match k {
                        ModItemKind::ModPack => 0,
                        ModItemKind::RomFsFile | ModItemKind::RomFsDir => 1,
                        ModItemKind::ExeFsModule => 2,
                        ModItemKind::ExeFsPatchFile | ModItemKind::ExeFsPatchDir => 3,
                    }
                }
                (rank(a.kind), a.name.to_ascii_lowercase())
                    .cmp(&(rank(b.kind), b.name.to_ascii_lowercase()))
            });
            return Some(ModInfo {
                mod_dir: base,
                romfs_files,
                exefs_patches,
                items,
            });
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
            version: String::from("1.4.0"),
            kind: GameKind::EnhancedEdition,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch2/Zelda Breath of the Wild"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/kanso/01007ef00011e000"),
                romfs_files: 3,
                exefs_patches: 1,
                items: vec![
                    ModItem {
                        id: String::from("romfs:all"),
                        name: String::from("RomFS Overlay (3 files)"),
                        subtitle: String::from("RomFS  ·  /kanso/01007ef00011e000/mods/romfs"),
                        kind: ModItemKind::RomFsDir,
                        source_path: String::from("/kanso/01007ef00011e000/mods/romfs"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                    ModItem {
                        id: String::from("ips:botw60.ips"),
                        name: String::from("main ExeFS Patch"),
                        subtitle: String::from("ExeFS IPS  ·  botw60.ips"),
                        kind: ModItemKind::ExeFsPatchFile,
                        source_path: String::from("/kanso/01007ef00011e000/exefs_patches/botw60.ips"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                ],
            }),
            last_played: String::from("Played today"),
            play_time: String::from("42h 15m"),
        },
        GameEntry {
            id: String::from("octopath2"),
            title_id: 0x0100A3501946E000,
            title: String::from("Octopath Traveler II"),
            publisher: String::from("Square Enix"),
            version: String::from("1.1.1"),
            kind: GameKind::Switch1,
            format: GameFormat::GameFolder,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/Octopath Traveler II"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/nx2-flow/0100a3501946e000"),
                romfs_files: 1,
                exefs_patches: 2,
                items: vec![
                    ModItem {
                        id: String::from("romfs:Majesty/Content/Paks/Majesty-Switch_P.pak"),
                        name: String::from("Majesty-Switch_P.pak"),
                        subtitle: String::from("RomFS  ·  Majesty/Content/Paks/Majesty-Switch_P.pak"),
                        kind: ModItemKind::RomFsFile,
                        source_path: String::from("/nx2-flow/0100a3501946e000/mods/romfs/Majesty/Content/Paks/Majesty-Switch_P.pak"),
                        rel_path: String::from("Majesty/Content/Paks/Majesty-Switch_P.pak"),
                        enabled: true,
                    },
                    ModItem {
                        id: String::from("ips:0D9649011312F62E93F6A5673A09D7E9.ips"),
                        name: String::from("main ExeFS Patch"),
                        subtitle: String::from("ExeFS IPS  ·  0D9649011312F62E93F6A5673A09D7E9.ips"),
                        kind: ModItemKind::ExeFsPatchFile,
                        source_path: String::from("/nx2-flow/0100a3501946e000/exefs_patches/0D9649011312F62E93F6A5673A09D7E9.ips"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                    ModItem {
                        id: String::from("ips:5BCF525F24EB28658A8D67AC27800D9B0EE9BDD5.ips"),
                        name: String::from("sdk ExeFS Patch"),
                        subtitle: String::from("ExeFS IPS  ·  5BCF525F24EB28658A8D67AC27800D9B0EE9BDD5.ips"),
                        kind: ModItemKind::ExeFsPatchFile,
                        source_path: String::from("/nx2-flow/0100a3501946e000/exefs_patches/5BCF525F24EB28658A8D67AC27800D9B0EE9BDD5.ips"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                ],
            }),
            last_played: String::from("Played yesterday"),
            play_time: String::from("18h 40m"),
        },
        GameEntry {
            id: String::from("hades"),
            title_id: 0x0100535012974000,
            title: String::from("Hades"),
            publisher: String::from("Supergiant Games"),
            version: String::from("1.0.3"),
            kind: GameKind::Switch1,
            format: GameFormat::Nsp,
            status: GameStatus::Ready,
            path: String::from("/games/switch1/Hades"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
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
            version: String::from("1.2.0"),
            kind: GameKind::Switch2,
            format: GameFormat::Nup,
            status: GameStatus::Ready,
            path: String::from("/games/switch2/MarioKartWorld.nup"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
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
            version: String::from("1.0.5"),
            kind: GameKind::Switch1,
            format: GameFormat::Nsz,
            status: GameStatus::NeedsExtract,
            path: String::from("/games/switch1/Octopath Traveler.nsz"),
            update_path: None,
            dlc_count: 0,
            redundant_packages: Vec::new(),
            cover_path: None,
            embedded_icon: None,
            mods: Some(ModInfo {
                mod_dir: String::from("/nx2-flow/010057d006492000"),
                romfs_files: 1,
                exefs_patches: 2,
                items: vec![
                    ModItem {
                        id: String::from("romfs:Kingship/Content/Paks/Kingship-Switch_P.pak"),
                        name: String::from("Kingship-Switch_P.pak"),
                        subtitle: String::from("RomFS  ·  Kingship/Content/Paks/Kingship-Switch_P.pak"),
                        kind: ModItemKind::RomFsFile,
                        source_path: String::from("/nx2-flow/010057d006492000/mods/romfs/Kingship/Content/Paks/Kingship-Switch_P.pak"),
                        rel_path: String::from("Kingship/Content/Paks/Kingship-Switch_P.pak"),
                        enabled: true,
                    },
                    ModItem {
                        id: String::from("ips:67DACC049CEEE8585B1583336C565B43.ips"),
                        name: String::from("main ExeFS Patch"),
                        subtitle: String::from("ExeFS IPS  ·  67DACC049CEEE8585B1583336C565B43.ips"),
                        kind: ModItemKind::ExeFsPatchFile,
                        source_path: String::from("/nx2-flow/010057d006492000/exefs_patches/67DACC049CEEE8585B1583336C565B43.ips"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                    ModItem {
                        id: String::from("ips:AE34E75D02925F4417B24499AD80C39412FC76DB.ips"),
                        name: String::from("sdk ExeFS Patch"),
                        subtitle: String::from("ExeFS IPS  ·  AE34E75D02925F4417B24499AD80C39412FC76DB.ips"),
                        kind: ModItemKind::ExeFsPatchFile,
                        source_path: String::from("/nx2-flow/010057d006492000/exefs_patches/AE34E75D02925F4417B24499AD80C39412FC76DB.ips"),
                        rel_path: String::new(),
                        enabled: true,
                    },
                ],
            }),
            last_played: String::from("On SD card"),
            play_time: String::from("--"),
        },
    ]
}

pub fn preview_sample_tools() -> Vec<GameEntry> {
    let mk = |title: &str, publisher: &str, version: &str, path: &str| GameEntry {
        id: String::from(path),
        title_id: 0,
        title: String::from(title),
        publisher: String::from(publisher),
        version: String::from(version),
        kind: GameKind::Homebrew,
        format: GameFormat::Nro,
        status: GameStatus::Ready,
        path: String::from(path),
        update_path: None,
        dlc_count: 0,
        redundant_packages: Vec::new(),
        cover_path: None,
        embedded_icon: None,
        mods: None,
        last_played: String::from("Ready"),
        play_time: String::from("--"),
    };
    vec![
        mk("hbmenu (Original)", "SwitchBrew", "3.6.0", "/switch/hbmenu/hbmenu.nro"),
        mk("mGBA", "endrift", "1.0.0", "/switch/mgba.nro"),
        mk("melonDS", "Hydr8gon / S2", "0.8.3", "/switch/melonds/melonds-switch2.nro"),
        mk("RetroArch", "Libretro", "0.5.4", "/switch/retroarch/retroarch_switch.nro"),
        mk("PPSSPP", "Henrik Rydgard", "1.17", "/switch/ppsspp-nx/PPSSPP-switch2.nro"),
        mk("Dolphin", "Dolphin Emulator Project", "1.2.3", "/switch/dolphin/dolphin-nx2.nro"),
        mk("NS2xUSBDirect", "MTP Server", "1.0", "/switch/NS2xUSBDirect/NS2xUSBDirect.nro"),
        mk("OunceShell", "File Manager", "0.4", "/switch/ounceshell/ounceshell.nro"),
        mk("nx2-flow", "Launcher", "0.6.6", "/switch/nx2-flow/nx2-flow.nro"),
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

    struct MockFs {
        dirs: Vec<String>,
        files: Vec<(String, Vec<u8>)>,
    }

    impl MockFs {
        fn new() -> Self {
            Self {
                dirs: Vec::new(),
                files: Vec::new(),
            }
        }

        fn add_dir(&mut self, path: &str) {
            let norm = String::from(path.trim_end_matches('/'));
            if !self.dirs.contains(&norm) {
                self.dirs.push(norm);
            }
        }

        fn add_file(&mut self, path: &str, bytes: &[u8]) {
            if let Some((parent, _)) = path.rsplit_once('/') {
                let mut cur = String::new();
                for part in parent.split('/').filter(|p| !p.is_empty()) {
                    cur.push('/');
                    cur.push_str(part);
                    self.add_dir(&cur);
                }
            }
            self.files.push((String::from(path), bytes.to_vec()));
        }
    }

    impl crate::platform::PlatformFs for MockFs {
        fn exists(&self, path: &str) -> bool {
            self.is_dir(path) || self.files.iter().any(|(p, _)| p == path)
        }

        fn is_dir(&self, path: &str) -> bool {
            let norm = path.trim_end_matches('/');
            self.dirs.iter().any(|d| d == norm)
        }

        fn read_dir(&self, path: &str) -> Vec<crate::platform::DirEntry> {
            let norm = path.trim_end_matches('/');
            let prefix = format!("{norm}/");
            let mut entries = Vec::new();
            let mut seen = Vec::new();
            for d in &self.dirs {
                if let Some(rest) = d.strip_prefix(&prefix) {
                    if !rest.contains('/') && !rest.is_empty() && !seen.iter().any(|s| s == rest) {
                        seen.push(String::from(rest));
                        entries.push(crate::platform::DirEntry {
                            name: String::from(rest),
                            is_dir: true,
                            size: 0,
                        });
                    }
                }
            }
            for (p, data) in &self.files {
                if let Some(rest) = p.strip_prefix(&prefix) {
                    if !rest.contains('/') && !rest.is_empty() && !seen.iter().any(|s| s == rest) {
                        seen.push(String::from(rest));
                        entries.push(crate::platform::DirEntry {
                            name: String::from(rest),
                            is_dir: false,
                            size: data.len() as u64,
                        });
                    }
                }
            }
            entries
        }

        fn read_file(&self, path: &str) -> Option<Vec<u8>> {
            self.files.iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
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

    #[test]
    fn scan_library_merges_base_and_update_by_tid() {
        let mut fs = MockFs::new();
        fs.add_file("/games/switch1/Octopath Traveler II/Octopath Traveler II [0100A3501946E000][v0].nsp", b"base");
        fs.add_file("/games/switch1/Octopath Traveler II/Octopath Traveler II [0100A3501946E800][v131072].nsp", b"upd");

        let games = scan_library(&fs, "/games", false);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title_id, 0x0100A3501946E000);
        assert!(games[0].update_path.is_some());
        assert_eq!(games[0].version, "v131072");
    }

    #[test]
    fn scan_library_merges_base_update_and_dlc() {
        let mut fs = MockFs::new();
        fs.add_file("/games/switch1/Pokemon Scarlet/Pokemon Scarlet [0100A3D008C5C000][v0].nsz", b"base");
        fs.add_file("/games/switch1/Pokemon Scarlet/Pokemon Scarlet [0100A3D008C5C800][v196608].nsz", b"upd");
        fs.add_file("/games/switch1/Pokemon Scarlet/Pokemon Scarlet DLC [0100A3D008C5D001][v0].nsz", b"dlc");

        let games = scan_library(&fs, "/games", false);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title_id, 0x0100A3D008C5C000);
        assert!(games[0].update_path.is_some());
        assert_eq!(games[0].dlc_count, 1);
    }

    #[test]
    fn scan_library_merges_game_folder_and_nup_for_same_game() {
        let mut fs = MockFs::new();
        fs.add_dir("/games/Mario Kart World/exefs");
        fs.add_file("/games/Mario Kart World/info.txt", b"title=Mario Kart World\ntitle_id=0400c3f00006e000\nkind=2\n");
        fs.add_file("/games/switch2/Mario Kart World [NUP]/Mario Kart World [0400C3F00006E000].nup", b"nup");

        let games = scan_library(&fs, "/games", false);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].format, GameFormat::GameFolder);
        assert_eq!(games[0].title_id, 0x0400C3F00006E000);
        assert_eq!(
            games[0].redundant_packages,
            vec![String::from("/games/switch2/Mario Kart World [NUP]/Mario Kart World [0400C3F00006E000].nup")]
        );
    }

    /// A .nup alone is unpacked first (Kanso starts game folders), not started through nx2-flow's nx2-game.nro.
    #[test]
    fn a_nup_alone_needs_unpacking_and_is_never_launched_through_nx2_game() {
        let mut fs = MockFs::new();
        fs.add_file("/games/switch2/Pokopia [NUP]/Pokemon Pokopia [0400A3A01EE4C000][v655360].nup", b"nup");
        fs.add_file("/switch/nx2-flow/nx2-game.nro", b"helper");

        let games = scan_library(&fs, "/games", false);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].format, GameFormat::Nup);
        assert_eq!(games[0].status, GameStatus::NeedsExtract);
    }

    #[test]
    fn scan_library_keeps_distinct_games_in_same_folder_separate() {
        let mut fs = MockFs::new();
        fs.add_file("/games/switch1/Hades [0100535012974000][v0].nsp", b"hades");
        fs.add_file("/games/switch1/Super Mario Galaxy [010099C022B96000][v0].nsp", b"smg");

        let games = scan_library(&fs, "/games", false);
        assert_eq!(games.len(), 2);
    }

    #[test]
    fn scan_roms_parses_gba_gbc_nds_and_ignores_saves() {
        let mut fs = MockFs::new();
        fs.add_file("/switch/mgba.nro", b"NRO");
        fs.add_file("/retroarch/cores/gambatte_libretro_libnx.nro", b"NRO");
        fs.add_file("/retroarch/cores/melonds_libretro_libnx.nro", b"NRO");
        fs.add_file("/kanso/covers/pokemon-unbound.jpg", b"jpg");
        fs.add_file("/roms/gba/Pokemon Unbound v2.1.1.1.gba", b"rom");
        fs.add_file("/roms/gba/Pokemon Unbound v2.1.1.1.sav", b"sav");
        fs.add_file("/roms/gba/Pokemon Unbound v2.1.1.1.ss0", b"ss0");
        fs.add_file("/roms/gba/._Pokemon Unbound v2.1.1.1.gba", b"dot");
        fs.add_file("/roms/gbc/Pokemon Prism (v0.95 b0254).gbc", b"rom");
        fs.add_file("/roms/nds/Pokemon Blaze Black 2 Redux v1.4.1.nds", b"rom");

        let games = scan_library(&fs, "/games", false);
        assert_eq!(games.len(), 3);
        let unbound = games.iter().find(|g| g.title == "Pokemon Unbound").unwrap();
        assert_eq!(unbound.kind, GameKind::Gba);
        assert_eq!(unbound.format, GameFormat::Rom);
        assert_eq!(unbound.version, "v2.1.1.1");
        assert_eq!(unbound.status, GameStatus::Ready);
        assert_eq!(unbound.cover_path.as_deref(), Some("/kanso/covers/pokemon-unbound.jpg"));

        let bb2 = games.iter().find(|g| g.kind == GameKind::Nds).unwrap();
        assert_eq!(bb2.title, "Pokemon Blaze Black 2 Redux");
        assert_eq!(bb2.version, "v1.4.1");
        assert_eq!(bb2.status, GameStatus::Ready);
    }

    #[test]
    fn scan_roms_finds_gamecube_images_in_both_folders() {
        let mut fs = MockFs::new();
        fs.add_file("/switch/dolphin/dolphin-nx2.nro", b"NRO");
        fs.add_file("/roms/gc/The Wind Waker (USA).rvz", b"rom");
        fs.add_file("/roms/gc/Super Mario Sunshine.iso", b"rom");
        fs.add_file("/roms/gc/Super Mario Sunshine.gci", b"save");
        fs.add_file("/roms/gamecube/Luigi's Mansion.gcm", b"rom");

        let games = scan_library(&fs, "/games", false);
        assert_eq!(games.len(), 3);
        assert!(games.iter().all(|g| g.kind == GameKind::GameCube));
        assert!(games.iter().all(|g| g.format == GameFormat::Rom));
        assert!(games.iter().all(|g| g.status == GameStatus::Ready));
        let ww = games.iter().find(|g| g.title == "The Wind Waker").unwrap();
        assert_eq!(ww.path, "/roms/gc/The Wind Waker (USA).rvz");
        assert_eq!(ww.last_played, "Via Dolphin");
    }

    #[test]
    fn scan_roms_marks_gamecube_image_without_dolphin() {
        let mut fs = MockFs::new();
        fs.add_file("/roms/gc/The Wind Waker (USA).rvz", b"rom");

        let games = scan_library(&fs, "/games", false);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].status, GameStatus::NeedsDonor);
    }

    #[test]
    fn scan_tools_pins_hbmenu_and_skips_helper_nros() {
        let mut fs = MockFs::new();
        fs.add_file("/switch/hbmenu/hbmenu.nro", b"hb");
        fs.add_file("/switch/mgba.nro", b"mgba");
        fs.add_file("/switch/nx2-flow/nx2-game.nro", b"helper");
        fs.add_file("/switch/nx2-flow/nx2-flow.nro", b"flow");
        fs.add_file("/switch/kanso/kanso.nro", b"self");

        let tools = scan_tools(&fs);
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0].title, "hbmenu (Original)");
        assert!(tools.iter().any(|t| t.path == "/switch/mgba.nro"));
        assert!(tools.iter().any(|t| t.path == "/switch/nx2-flow/nx2-flow.nro"));
        assert!(!tools.iter().any(|t| t.path.contains("nx2-game.nro")));
        assert!(!tools.iter().any(|t| t.path.contains("kanso.nro")));
    }

    #[test]
    fn detect_mods_applies_mods_ini_labels_and_discovers_exefs_subsdk() {
        let mut fs = MockFs::new();
        fs.add_file("/kanso/0100000011d90000/mods/romfs/StreamingAssets/lumi.bin", b"lumi");
        fs.add_file("/kanso/0100000011d90000/exefs/subsdk9", b"NSO0");
        fs.add_file("/kanso/0100000011d90000/exefs/main.npdm", b"META");
        fs.add_file(
            "/kanso/0100000011d90000/exefs_patches/D9E96F4B3B96215E.ips",
            b"PATCHEOF",
        );
        fs.add_file(
            "/kanso/0100000011d90000/mods.ini",
            b"# Friendly names\nsubsdk9 = Luminescent Code Module | ExLaunch subsdk9 hook\nlumi.bin = Luminescent Core Assets\nips:D9E96F4B3B96215E.ips = Luminescent ExeFS Patch\n",
        );

        let info = detect_mods(&fs, "0100000011d90000").expect("mods detected");
        assert_eq!(info.romfs_files, 1);
        assert_eq!(info.exefs_patches, 2);
        assert_eq!(info.items.len(), 3);

        let subsdk = info
            .items
            .iter()
            .find(|m| m.kind == ModItemKind::ExeFsModule)
            .expect("subsdk9 discovered");
        assert_eq!(subsdk.id, "exefs_mod:subsdk9");
        assert_eq!(subsdk.name, "Luminescent Code Module");
        assert_eq!(subsdk.subtitle, "ExLaunch subsdk9 hook");

        let romfs_item = info
            .items
            .iter()
            .find(|m| m.kind == ModItemKind::RomFsFile)
            .unwrap();
        assert_eq!(romfs_item.name, "Luminescent Core Assets");

        let ips_item = info
            .items
            .iter()
            .find(|m| m.kind == ModItemKind::ExeFsPatchFile)
            .unwrap();
        assert_eq!(ips_item.name, "Luminescent ExeFS Patch");
    }
}
