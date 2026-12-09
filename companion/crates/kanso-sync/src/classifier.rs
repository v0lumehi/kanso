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
    pub embedded_icon: Option<Vec<u8>>,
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

pub fn sanitize_title_component(raw: &str) -> String {
    let cleaned = raw.trim().replace('_', " ");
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
    sanitize_title_component(&out)
}

/// True when the file starts with a GameCube disc header (magic word `C2339F3D` at offset `0x1C`).
fn is_gamecube_disc(path: &Path) -> bool {
    use std::io::Read;
    let mut header = [0u8; 0x20];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok_and(|()| header[0x1C..0x20] == [0xC2, 0x33, 0x9F, 0x3D])
}

/// What to copy where. The path on the card has only ASCII letters (see [`ascii_sd_path`]).
pub fn classify_path(path: &Path) -> TransferItem {
    let mut item = classify_path_any_name(path);
    item.target_sd_path = ascii_sd_path(&item.target_sd_path);
    item
}

/// A card path with only ASCII letters: accented Latin letters lose the accent ("Pokémon" -> "Pokemon"), ™ ® ©
/// go, other letters become `_`. On the Switch 2 (2026-12-09) the folder Companion made for "Pokémon Pokopia" was
/// listed as "Pok_mon Pokopia [NUP]", could neither be opened nor deleted under that name, and the menu did not
/// show the game; the "é" is the likely cause. The menu names its unpack folders the same way (`kanso-core` `unpack_target_dir`).
pub fn ascii_sd_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_ascii() {
            out.push(c);
            continue;
        }
        match c {
            '™' | '®' | '©' => {}
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => out.push('A'),
            'æ' => out.push_str("ae"),
            'Æ' => out.push_str("AE"),
            'ç' => out.push('c'),
            'Ç' => out.push('C'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'È' | 'É' | 'Ê' | 'Ë' => out.push('E'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'Ì' | 'Í' | 'Î' | 'Ï' => out.push('I'),
            'ñ' => out.push('n'),
            'Ñ' => out.push('N'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => out.push('o'),
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => out.push('O'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'Ù' | 'Ú' | 'Û' | 'Ü' => out.push('U'),
            'ý' | 'ÿ' => out.push('y'),
            'Ý' => out.push('Y'),
            'ß' => out.push_str("ss"),
            _ => out.push('_'),
        }
    }
    out
}

fn classify_path_any_name(path: &Path) -> TransferItem {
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
        let meta = crate::nup::read_local_nup_meta(path);
        let resolved_title = meta
            .as_ref()
            .map(|m| sanitize_title_component(&m.title))
            .filter(|t| !t.is_empty() && t != "Untitled")
            .unwrap_or_else(|| clean_title.clone());
        let resolved_tid = meta
            .as_ref()
            .filter(|m| m.title_id != 0)
            .map(|m| canonical_base_tid(&format!("{:016x}", m.title_id)))
            .or_else(|| tid.map(|t| canonical_base_tid(&t)));
        let display_name = match meta.as_ref() {
            Some(m) if !m.title.is_empty() && !m.version.is_empty() => {
                format!("{} (v{})", m.title.trim(), crate::registry::normalize_version(&m.version))
            }
            Some(m) if !m.title.is_empty() => m.title.trim().to_string(),
            _ => fname.clone(),
        };
        let dir_name = format!("{resolved_title} [NUP]");
        return TransferItem {
            source_path: path.to_path_buf(),
            display_name,
            kind: TransferKind::Switch2Nup,
            rom_system: None,
            target_sd_path: format!("/games/switch2/{dir_name}/{fname}"),
            title_id: resolved_tid,
            clean_title: resolved_title,
            size_bytes,
            embedded_icon: meta.and_then(|m| m.icon_bytes),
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
            embedded_icon: None,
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
        (".rvz", "gc"),
        (".gcz", "gc"),
        (".gcm", "gc"),
        (".sfc", "snes"),
        (".smc", "snes"),
        (".nes", "nes"),
    ] {
        if lower.ends_with(ext) {
            // PSP and GameCube images share ".iso": the disc header decides.
            let sys = if ext == ".iso" && is_gamecube_disc(path) { "gc" } else { sys };
            return TransferItem {
                source_path: path.to_path_buf(),
                display_name: fname.clone(),
                kind: TransferKind::RetroRom,
                rom_system: Some(String::from(sys)),
                target_sd_path: format!("/roms/{sys}/{fname}"),
                title_id: None,
                clean_title,
                size_bytes,
                embedded_icon: None,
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
            embedded_icon: None,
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
            target_sd_path: format!("/kanso/{base_tid}/"),
            title_id: tid.map(|t| canonical_base_tid(&t)),
            clean_title,
            size_bytes,
            embedded_icon: None,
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
        embedded_icon: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_paths_have_only_ascii_letters() {
        let nup = classify_path(Path::new("/tmp/Pokémon Pokopia [0400000000000000][Base].nup"));
        assert_eq!(nup.kind, TransferKind::Switch2Nup);
        assert!(nup.target_sd_path.is_ascii(), "{}", nup.target_sd_path);
        assert_eq!(
            nup.target_sd_path,
            "/games/switch2/Pokemon Pokopia [NUP]/Pokemon Pokopia [0400000000000000][Base].nup"
        );
        assert_eq!(ascii_sd_path("/games/switch1/Ōkami™ HD/ö.nsp"), "/games/switch1/_kami HD/o.nsp");
        assert_eq!(ascii_sd_path("/roms/gba/Pokemon.gba"), "/roms/gba/Pokemon.gba");
    }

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

    #[test]
    fn routes_gamecube_images_to_roms_gc_and_keeps_psp_iso() {
        let rvz = classify_path(Path::new("/tmp/The Wind Waker (USA).rvz"));
        assert_eq!(rvz.kind, TransferKind::RetroRom);
        assert_eq!(rvz.target_sd_path, "/roms/gc/The Wind Waker (USA).rvz");

        let dir = std::env::temp_dir().join(format!("kanso-classifier-gc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut gc_header = [0u8; 0x40];
        gc_header[..6].copy_from_slice(b"GZLE01");
        gc_header[0x1C..0x20].copy_from_slice(&[0xC2, 0x33, 0x9F, 0x3D]);
        let gc_iso = dir.join("Wind Waker.iso");
        std::fs::write(&gc_iso, gc_header).unwrap();
        let gc = classify_path(&gc_iso);
        assert_eq!(gc.rom_system.as_deref(), Some("gc"));
        assert_eq!(gc.target_sd_path, "/roms/gc/Wind Waker.iso");

        let psp_iso = dir.join("Lumines.iso");
        std::fs::write(&psp_iso, [0u8; 0x40]).unwrap();
        let psp = classify_path(&psp_iso);
        assert_eq!(psp.rom_system.as_deref(), Some("psp"));
        assert_eq!(psp.target_sd_path, "/roms/psp/Lumines.iso");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
