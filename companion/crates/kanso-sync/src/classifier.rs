use std::path::Path;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TransferKind {
    Switch2Nup,
    Switch1Package,
    UpdatePackage,
    DlcPackage,
    RetroRom,
    ModArchive,
    HomebrewNro,
    Unknown,
}

impl TransferKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Switch2Nup => "Switch 2",
            Self::Switch1Package => "Switch 1",
            Self::UpdatePackage => "Update",
            Self::DlcPackage => "DLC",
            Self::RetroRom => "ROM",
            Self::ModArchive => "Mod ZIP",
            Self::HomebrewNro => "Homebrew",
            Self::Unknown => "File",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferItem {
    pub source_path: std::path::PathBuf,
    pub display_name: String,
    pub kind: TransferKind,
    pub rom_system: Option<String>,
    pub target_sd_path: String,
    pub title_id: Option<String>,
    pub clean_title: String,
    pub size_bytes: u64,
}

pub fn extract_title_id(name: &str) -> Option<String> {
    for part in name.split(&['[', ']', '(', ')', '.', '_', ' '][..]) {
        if part.len() == 16 && part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(part.to_ascii_lowercase());
        }
    }
    None
}

pub fn canonical_base_tid(tid_hex: &str) -> String {
    if let Ok(val) = u64::from_str_radix(tid_hex, 16) {
        let base = if (val & 0xFFF) == 0x800 {
            val & !0xFFF
        } else {
            val
        };
        return format!("{base:016x}");
    }
    tid_hex.to_ascii_lowercase()
}

pub fn clean_display_title(filename: &str) -> String {
    let stem = filename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(filename);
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
    let safe: String = cleaned
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            _ => c,
        })
        .collect();
    let collapsed: Vec<&str> = safe.split_whitespace().collect();
    let res = collapsed.join(" ");
    if res.is_empty() {
        String::from("Untitled")
    } else {
        res
    }
}

pub fn classify_path(path: &Path) -> TransferItem {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    let lower = fname.to_ascii_lowercase();
    let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let tid = extract_title_id(&fname);
    let clean_title = clean_display_title(&fname);

    if lower.ends_with(".nup") {
        let dir_name = format!("{clean_title} [NUP]");
        return TransferItem {
            source_path: path.to_path_buf(),
            display_name: fname.clone(),
            kind: TransferKind::Switch2Nup,
            rom_system: None,
            target_sd_path: format!("/games/switch2/{dir_name}/{fname}"),
            title_id: tid.map(|t| canonical_base_tid(&t)),
            clean_title,
            size_bytes,
        };
    }

    if lower.ends_with(".nsp") || lower.ends_with(".nsz") || lower.ends_with(".xci") {
        let is_dlc = lower.contains("[dlc") || lower.contains(" dlc") || lower.contains("_dlc_");
        let is_upd = lower.contains("[upd")
            || lower.contains("update")
            || tid
                .as_deref()
                .and_then(|t| u64::from_str_radix(t, 16).ok())
                .is_some_and(|v| (v & 0xFFF) == 0x800);
        let kind = if is_dlc {
            TransferKind::DlcPackage
        } else if is_upd {
            TransferKind::UpdatePackage
        } else {
            TransferKind::Switch1Package
        };
        let is_s2_tid = tid.as_deref().is_some_and(|t| t.starts_with("04"));
        let root = if is_s2_tid { "/games/switch2" } else { "/games/switch1" };
        let folder = clean_title
            .strip_suffix(" DLC")
            .or_else(|| clean_title.strip_suffix(" Update"))
            .unwrap_or(&clean_title)
            .trim();
        return TransferItem {
            source_path: path.to_path_buf(),
            display_name: fname.clone(),
            kind,
            rom_system: None,
            target_sd_path: format!("{root}/{folder}/{fname}"),
            title_id: tid.map(|t| canonical_base_tid(&t)),
            clean_title: folder.to_string(),
            size_bytes,
        };
    }

    for (ext, sys) in [
        (".gba", "gba"),
        (".gbc", "gbc"),
        (".gb", "gb"),
        (".nds", "nds"),
        (".psp", "psp"),
        (".iso", "psp"),
        (".cso", "psp"),
        (".sfc", "snes"),
        (".smc", "snes"),
        (".nes", "nes"),
    ] {
        if lower.ends_with(ext) {
            return TransferItem {
                source_path: path.to_path_buf(),
                display_name: fname.clone(),
                kind: TransferKind::RetroRom,
                rom_system: Some(String::from(sys)),
                target_sd_path: format!("/roms/{sys}/{fname}"),
                title_id: None,
                clean_title,
                size_bytes,
            };
        }
    }

    if lower.ends_with(".nro") {
        let nacp = crate::nro::read_local_nro_nacp(path);
        let title_for_slug = nacp
            .as_ref()
            .and_then(|n| n.title.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| clean_title.clone());
        let slug: String = title_for_slug
            .to_ascii_lowercase()
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let app_dir = if slug.is_empty() {
            String::from("homebrew")
        } else {
            slug
        };
        let display_name = match &nacp {
            Some(n) => {
                let title = n.title.as_deref().unwrap_or(&title_for_slug);
                match n.version.as_deref() {
                    Some(v) => format!("{title} (v{})", crate::registry::normalize_version(v)),
                    None => title.to_string(),
                }
            }
            None => fname.clone(),
        };
        return TransferItem {
            source_path: path.to_path_buf(),
            display_name,
            kind: TransferKind::HomebrewNro,
            rom_system: None,
            target_sd_path: format!("/switch/{app_dir}/{fname}"),
            title_id: None,
            clean_title: title_for_slug,
            size_bytes,
        };
    }

    if lower.ends_with(".zip") {
        let base_tid = tid
            .as_deref()
            .map(canonical_base_tid)
            .unwrap_or_else(|| String::from("<title_id>"));
        return TransferItem {
            source_path: path.to_path_buf(),
            display_name: fname,
            kind: TransferKind::ModArchive,
            rom_system: None,
            target_sd_path: format!("/nx2-flow/{base_tid}/"),
            title_id: tid.map(|t| canonical_base_tid(&t)),
            clean_title,
            size_bytes,
        };
    }

    TransferItem {
        source_path: path.to_path_buf(),
        display_name: fname.clone(),
        kind: TransferKind::Unknown,
        rom_system: None,
        target_sd_path: format!("/kanso/inbox/{fname}"),
        title_id: tid,
        clean_title,
        size_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_switch1_update_dlc_switch2_and_roms() {
        let sw2 = classify_path(Path::new(
            "/tmp/Super Mario Bros Wonder [040015100B514000][Base].nup",
        ));
        assert_eq!(sw2.kind, TransferKind::Switch2Nup);
        assert_eq!(
            sw2.target_sd_path,
            "/games/switch2/Super Mario Bros Wonder [NUP]/Super Mario Bros Wonder [040015100B514000][Base].nup"
        );

        let upd = classify_path(Path::new("/tmp/Celeste [01002B30028F6800][v589824].nsz"));
        assert_eq!(upd.kind, TransferKind::UpdatePackage);
        assert_eq!(upd.title_id.as_deref(), Some("01002b30028f6000"));
        assert_eq!(
            upd.target_sd_path,
            "/games/switch1/Celeste/Celeste [01002B30028F6800][v589824].nsz"
        );

        let dlc = classify_path(Path::new(
            "/tmp/Pokemon Sword [DLC The Crown Tundra][0100ABF008969002][v0].nsp",
        ));
        assert_eq!(dlc.kind, TransferKind::DlcPackage);
        assert_eq!(
            dlc.target_sd_path,
            "/games/switch1/Pokemon Sword/Pokemon Sword [DLC The Crown Tundra][0100ABF008969002][v0].nsp"
        );

        let gba = classify_path(Path::new("/tmp/Pokemon Unbound v2.1.1.1.gba"));
        assert_eq!(gba.kind, TransferKind::RetroRom);
        assert_eq!(gba.rom_system.as_deref(), Some("gba"));
        assert_eq!(gba.target_sd_path, "/roms/gba/Pokemon Unbound v2.1.1.1.gba");
    }
}
