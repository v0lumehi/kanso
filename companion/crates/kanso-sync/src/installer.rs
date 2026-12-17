use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::PathBuf;

use sha2::{Digest, Sha256};

use crate::classifier::{TransferItem, TransferKind};
use crate::covers::sync_cover_for_item;
use crate::registry::{
    ArchiveKind, InstalledManifest, InstalledRecord, KaiHenEntrypoint, PackageRegistry, PackageSpec,
};
use crate::storage::StorageBackend;

const INSTALLED_MANIFEST_PATH: &str = "/kanso/installed.json";
/// Kanso's menu. When Kanso is the default launcher, `/hbmenu.nro` is a copy of it.
const KANSO_MENU_PATH: &str = "/switch/kanso/kanso.nro";
/// Kanso's loader: the menu starts every game folder through it (`kanso-core` `launch.rs`).
const KANSO_LOADER_PATH: &str = "/switch/kanso/kanso-loader.nro";

#[derive(Clone, Debug)]
pub struct ProgressEvent {
    pub label: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub item_index: usize,
    pub item_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreflightStatus {
    pub has_kaihen: bool,
    pub has_kanso: bool,
    pub has_prod_keys: bool,
    pub has_default_hbmenu: bool,
    pub installed: InstalledManifest,
}

#[derive(Clone, Debug)]
pub struct InstallOptions {
    pub selected_ids: Vec<String>,
    pub set_default_launcher: bool,
    pub kaihen_entrypoint: KaiHenEntrypoint,
    /// Optional local `build/kanso.nro` used when offline or testing unreleased builds.
    pub local_kanso_nro: Option<PathBuf>,
    /// Directory where SmileBASIC `bootstrap.bin` is exported if selected.
    pub export_dir: Option<PathBuf>,
    /// Optional local downloaded package cache / zip override (id -> path) for tests & offline bundles.
    pub local_overrides: HashMap<String, PathBuf>,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            selected_ids: Vec::new(),
            set_default_launcher: true,
            kaihen_entrypoint: KaiHenEntrypoint::Civ7,
            local_kanso_nro: None,
            export_dir: None,
            local_overrides: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstallReport {
    pub installed_ids: Vec<String>,
    pub requires_reboot: bool,
    pub exported_bootstrap_path: Option<PathBuf>,
}

fn probe_nro_version(backend: &mut dyn StorageBackend, paths: &[&str], dir_fallbacks: &[&str]) -> Option<String> {
    let mut found = false;
    for path in paths {
        if backend.exists(path) {
            found = true;
            if let Some(ver) = crate::nro::read_nro_nacp_with(|off, len| backend.read_range(path, off, len).ok())
                .and_then(|n| n.version)
            {
                let norm = crate::registry::normalize_version(&ver);
                if !norm.is_empty() {
                    return Some(norm.to_string());
                }
            }
        }
    }
    if found || dir_fallbacks.iter().any(|d| backend.exists(d)) {
        return Some(String::from("installed"));
    }
    None
}

fn probe_kaihen_version(backend: &mut dyn StorageBackend, has_kaihen: bool) -> Option<String> {
    for path in ["/kaihen/version.txt", "/kaihen/VERSION"] {
        if backend.exists(path) {
            if let Ok(bytes) = backend.read_range(path, 0, 64) {
                if let Ok(txt) = std::str::from_utf8(&bytes) {
                    let first = txt.lines().next().unwrap_or("").trim();
                    let norm = crate::registry::normalize_version(first);
                    if !norm.is_empty() {
                        return Some(norm.to_string());
                    }
                }
            }
        }
    }
    has_kaihen.then(|| String::from("installed"))
}

/// Kanso's version on the card: the menu's NACP version when the loader (and, for the default launcher, the
/// `/hbmenu.nro` copy) carries the same one. Otherwise the text names the part that differs, so the install
/// counts as outdated: a new menu cannot start games with an old or missing loader.
fn probe_kanso_version(backend: &mut dyn StorageBackend, default_launcher: bool) -> Option<String> {
    let menu = probe_nro_version(backend, &[KANSO_MENU_PATH], &[])?;
    let loader = probe_nro_version(backend, &[KANSO_LOADER_PATH], &[]);
    let boot_menu = if default_launcher { probe_nro_version(backend, &["/hbmenu.nro"], &[]) } else { None };
    Some(match (loader, boot_menu) {
        (None, _) => format!("{menu}, no loader"),
        (Some(l), _) if l != menu => format!("{menu}, loader {l}"),
        (_, Some(b)) if b != menu => format!("{menu}, /hbmenu.nro {b}"),
        _ => menu,
    })
}

pub fn inspect_preflight(backend: &mut dyn StorageBackend) -> PreflightStatus {
    let has_kaihen = backend.exists("/kaihen/bin/hen/main") || backend.exists("/kaihen");
    let has_kanso = backend.exists(KANSO_MENU_PATH);
    let has_prod_keys = backend.exists("/switch/prod.keys");
    let has_default_hbmenu = backend.exists("/kanso/.default_launcher");
    let mut installed = backend
        .read_file(INSTALLED_MANIFEST_PATH)
        .ok()
        .and_then(|b| serde_json::from_slice::<InstalledManifest>(&b).ok())
        .unwrap_or_default();

    let hbmenu_paths: &[&str] =
        if has_default_hbmenu { &["/switch/hbmenu/hbmenu.nro"] } else { &["/switch/hbmenu/hbmenu.nro", "/hbmenu.nro"] };
    let detected: [(&str, Option<String>, bool); 9] = [
        ("kaihen", probe_kaihen_version(backend, has_kaihen), true),
        ("kanso", probe_kanso_version(backend, has_default_hbmenu), false),
        ("hbmenu", probe_nro_version(backend, hbmenu_paths, &[]), false),
        ("mgba", probe_nro_version(backend, &["/switch/mgba.nro", "/switch/mgba/mgba.nro"], &[]), false),
        (
            "melonds",
            probe_nro_version(backend, &["/switch/melonds/melonds-switch2.nro", "/switch/melonds/melonds.nro"], &[]),
            false,
        ),
        (
            "ppsspp",
            probe_nro_version(
                backend,
                &["/switch/ppsspp-nx/PPSSPP-switch2.nro", "/switch/ppsspp/PPSSPP-switch2.nro"],
                &[],
            ),
            false,
        ),
        (
            "dolphin",
            probe_nro_version(backend, &["/switch/dolphin/dolphin-nx2.nro", "/switch/dolphin-nx2.nro"], &[]),
            false,
        ),
        (
            "retroarch",
            probe_nro_version(
                backend,
                &[
                    "/switch/retroarch_switch.nro",
                    "/retroarch/retroarch_switch.nro",
                    "/switch/retroarch/retroarch_switch.nro",
                ],
                &["/retroarch", "/switch/retroarch"],
            ),
            false,
        ),
        (
            "ns2xusbdirect",
            probe_nro_version(backend, &["/switch/NS2xUSBDirect/NS2xUSBDirect.nro"], &["/switch/NS2xUSBDirect"]),
            false,
        ),
    ];

    for (id, probe_ver, reboot) in detected {
        let Some(ver) = probe_ver else {
            continue;
        };
        if let Some(rec) = installed.packages.iter_mut().find(|r| r.id == id) {
            if ver != "installed" && rec.nacp_version.as_deref() != Some(ver.as_str()) {
                rec.version = ver;
            }
        } else {
            installed.packages.push(InstalledRecord {
                id: String::from(id),
                version: ver,
                nacp_version: None,
                requires_reboot: reboot,
            });
        }
    }

    note_driver_without_record(backend, &mut installed);

    PreflightStatus { has_kaihen, has_kanso, has_prod_keys, has_default_hbmenu, installed }
}

/// Where Kanso's Vulkan driver lies on the card.
const DRIVER_PATH: &str = "/switch/kanso/libouncevk.so.1";

/// A driver the Companion did not install has no version it can read (the NRO module has no NACP), so it is
/// recorded as `unknown`: that differs from every release, and the Companion offers the fork driver with the
/// cooperative matrix patch in its place. Kanso's tensor upscaler needs that patch.
fn note_driver_without_record(backend: &mut dyn StorageBackend, installed: &mut InstalledManifest) {
    if backend.exists(DRIVER_PATH) && !installed.packages.iter().any(|r| r.id == "ouncevk") {
        installed.packages.push(InstalledRecord {
            id: String::from("ouncevk"),
            version: String::from("unknown"),
            nacp_version: None,
            requires_reboot: false,
        });
    }
}

fn download(spec: &PackageSpec, url: &str) -> Result<Vec<u8>, String> {
    let resp = ureq::get(url)
        .set("User-Agent", "KansoCompanion/0.2")
        .call()
        .map_err(|e| format!("Download {} ({url}) failed: {e}", spec.name))?;
    let mut bytes = Vec::new();
    resp.into_reader().read_to_end(&mut bytes).map_err(|e| format!("Read download body for {}: {e}", spec.name))?;
    Ok(bytes)
}

/// A local Kanso build: `kanso.nro` alone, or packed like the release archive when `kanso-loader.nro` lies
/// next to it, so the menu and the loader go to the card together.
fn local_kanso_payload(local_nro: &std::path::Path) -> Result<Vec<u8>, String> {
    let menu = std::fs::read(local_nro).map_err(|e| format!("Read local {}: {e}", local_nro.display()))?;
    let loader_path = local_nro.with_file_name("kanso-loader.nro");
    if !loader_path.is_file() {
        return Ok(menu);
    }
    let loader = std::fs::read(&loader_path).map_err(|e| format!("Read local {}: {e}", loader_path.display()))?;
    let mut cursor = Cursor::new(Vec::new());
    let mut zw = zip::ZipWriter::new(&mut cursor);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (dest, data) in [(KANSO_MENU_PATH, &menu), (KANSO_LOADER_PATH, &loader)] {
        zw.start_file(dest.trim_start_matches('/'), opts).map_err(|e| format!("Pack local build: {e}"))?;
        std::io::Write::write_all(&mut zw, data).map_err(|e| format!("Pack local build: {e}"))?;
    }
    zw.finish().map_err(|e| format!("Pack local build: {e}"))?;
    Ok(cursor.into_inner())
}

fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

fn fetch_package_bytes(spec: &PackageSpec, opts: &InstallOptions) -> Result<Vec<u8>, String> {
    if let Some(override_path) = opts.local_overrides.get(&spec.id) {
        return std::fs::read(override_path).map_err(|e| format!("Read override {}: {e}", override_path.display()));
    }
    if spec.id == "kanso" {
        if let Some(local_nro) = &opts.local_kanso_nro {
            if local_nro.is_file() {
                return local_kanso_payload(local_nro);
            }
        }
    }
    let bytes = match download(spec, &spec.url) {
        Ok(bytes) => bytes,
        // A release from before the archive has only the legacy file; its checksum is not the archive's.
        Err(e) => {
            return match spec.legacy_url() {
                Some(legacy) => download(spec, &legacy).map_err(|_| e),
                None => Err(e),
            };
        }
    };

    if let Some(expected_hex) = &spec.sha256 {
        let digest = Sha256::digest(&bytes);
        let actual = format!("{digest:x}");
        if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
            return Err(format!("SHA-256 mismatch for {}: expected {expected_hex}, got {actual}", spec.name));
        }
    }
    Ok(bytes)
}

fn ensure_base_dirs(backend: &mut dyn StorageBackend, rom_dirs: &[String]) -> Result<(), String> {
    for d in ["/switch", "/switch/kanso", "/games/switch1", "/games/switch2", "/kanso/covers"] {
        backend.mkdir_all(d)?;
    }
    for d in rom_dirs {
        backend.mkdir_all(d)?;
    }
    Ok(())
}

pub fn install_packages(
    backend: &mut dyn StorageBackend,
    registry: &PackageRegistry,
    opts: &InstallOptions,
    mut on_progress: impl FnMut(ProgressEvent),
) -> Result<InstallReport, String> {
    let selected: Vec<&PackageSpec> =
        registry.packages.iter().filter(|p| opts.selected_ids.iter().any(|id| id == &p.id)).collect();
    if selected.is_empty() {
        return Err(String::from("No packages selected"));
    }

    let mut installed = inspect_preflight(backend).installed;
    let mut report = InstallReport::default();
    let total_count = selected.len();

    for (idx, spec) in selected.iter().enumerate() {
        on_progress(ProgressEvent {
            label: format!("Installing {} ({})...", spec.name, spec.version),
            bytes_done: 0,
            bytes_total: 1,
            item_index: idx,
            item_count: total_count,
        });

        ensure_base_dirs(backend, &spec.rom_dirs)?;

        // Back up files that must survive upgrades (e.g. /kaihen/config/kaihen.ini).
        let mut preserved: Vec<(String, Vec<u8>)> = Vec::new();
        for p in &spec.preserve_files {
            if let Ok(data) = backend.read_file(p) {
                preserved.push((p.clone(), data));
            }
        }

        let payload = fetch_package_bytes(spec, opts)?;
        // The menu as written to the card, for the `/hbmenu.nro` copy when Kanso is the default launcher.
        let mut kanso_menu: Option<Vec<u8>> = None;

        let legacy = spec.legacy_asset.as_ref().filter(|_| spec.archive_kind == ArchiveKind::Zip && !is_zip(&payload));
        match (spec.archive_kind, legacy) {
            (_, Some(legacy)) => {
                backend.write_file_bytes(&legacy.target_path, &payload)?;
                if legacy.target_path == KANSO_MENU_PATH {
                    kanso_menu = Some(payload.clone());
                }
            }
            (ArchiveKind::Raw, None) => {
                backend.write_file_bytes(&spec.target_path, &payload)?;
                if spec.target_path == KANSO_MENU_PATH {
                    kanso_menu = Some(payload.clone());
                }
            }
            (ArchiveKind::Zip, None) => {
                let mut zip = zip::ZipArchive::new(Cursor::new(&payload))
                    .map_err(|e| format!("Invalid ZIP for {}: {e}", spec.name))?;
                let default_kanso = backend.exists("/kanso/.default_launcher");
                let subdir_trimmed = spec.extract_subdir.as_deref().map(|s| s.trim_matches('/'));
                let single_file_subdir =
                    subdir_trimmed.filter(|s| s.rsplit('/').next().is_some_and(|tail| tail.contains('.')));
                let prefix = if single_file_subdir.is_some() { None } else { subdir_trimmed.map(|s| format!("{s}/")) };
                for i in 0..zip.len() {
                    let mut entry = zip.by_index(i).map_err(|e| format!("Read ZIP entry {i}: {e}"))?;
                    if entry.is_dir() {
                        continue;
                    }
                    let raw_name = entry.name().replace('\\', "/");
                    if raw_name.contains("..") {
                        continue;
                    }

                    // Special handling for kaiHEN's bootstrap.bin according to user's chosen entrypoint.
                    if let Some(bs_name) = &spec.bootstrap_bin_entry {
                        if raw_name.trim_start_matches('/') == bs_name {
                            let mut bs = Vec::new();
                            entry.read_to_end(&mut bs).map_err(|e| format!("Read {bs_name}: {e}"))?;
                            match opts.kaihen_entrypoint {
                                KaiHenEntrypoint::Civ7 => {
                                    backend.write_file_bytes("/kaihen/bin/bootstrap.bin", &bs)?;
                                }
                                KaiHenEntrypoint::SmileBasic => {
                                    let out_dir = opts
                                        .export_dir
                                        .clone()
                                        .or_else(dirs::download_dir)
                                        .unwrap_or_else(|| PathBuf::from("."));
                                    let out_file = out_dir.join("kaihen-bootstrap.bin");
                                    std::fs::write(&out_file, &bs)
                                        .map_err(|e| format!("Export {}: {e}", out_file.display()))?;
                                    report.exported_bootstrap_path = Some(out_file);
                                }
                                KaiHenEntrypoint::SdUpdateOnly => {}
                            }
                            continue;
                        }
                    }

                    let mut dest = if let Some(target_entry) = single_file_subdir {
                        if raw_name.trim_start_matches('/') == target_entry {
                            spec.target_path.clone()
                        } else {
                            continue;
                        }
                    } else {
                        let rel = if let Some(pfx) = &prefix {
                            match raw_name.strip_prefix(pfx.as_str()) {
                                Some(rest) if !rest.is_empty() => rest.to_string(),
                                _ => continue,
                            }
                        } else {
                            raw_name.trim_start_matches('/').to_string()
                        };

                        let base = spec.target_path.trim_end_matches('/');
                        if spec.extract_subdir.is_some() || base.is_empty() {
                            format!("/{rel}")
                        } else {
                            format!("{base}/{rel}")
                        }
                    };

                    if (spec.id == "hbmenu" || spec.id == "kaihen") && dest == "/hbmenu.nro" && default_kanso {
                        dest = String::from("/switch/hbmenu/hbmenu.nro");
                    }

                    if preserved.iter().any(|(p, _)| p == &dest) {
                        continue;
                    }
                    let mut file_bytes = Vec::new();
                    entry.read_to_end(&mut file_bytes).map_err(|e| format!("Extract {dest}: {e}"))?;
                    backend.write_file_bytes(&dest, &file_bytes)?;
                    if dest == KANSO_MENU_PATH {
                        kanso_menu = Some(file_bytes);
                    }
                }
            }
        }

        // Restore preserved user config files if overwritten or missing
        for (p, data) in preserved {
            backend.write_file_bytes(&p, &data)?;
        }

        if spec.id == "kanso" && opts.set_default_launcher {
            let menu = kanso_menu
                .as_deref()
                .ok_or_else(|| format!("{} has no {KANSO_MENU_PATH} to copy to /hbmenu.nro", spec.name))?;
            if backend.exists("/hbmenu.nro")
                && !backend.exists("/kanso/.default_launcher")
                && !backend.exists("/switch/hbmenu/hbmenu.nro")
            {
                if let Ok(old_hb) = backend.read_file("/hbmenu.nro") {
                    backend.write_file_bytes("/switch/hbmenu/hbmenu.nro", &old_hb)?;
                }
            }
            backend.write_file_bytes("/hbmenu.nro", menu)?;
            backend.write_file_bytes("/kanso/.default_launcher", b"1\n")?;
        }

        if spec.requires_reboot {
            report.requires_reboot = true;
        }
        report.installed_ids.push(spec.id.clone());

        let default_launcher = backend.exists("/kanso/.default_launcher");
        let written_nacp = match spec.id.as_str() {
            "kanso" => probe_kanso_version(backend, default_launcher),
            "hbmenu" => probe_nro_version(backend, &["/switch/hbmenu/hbmenu.nro", "/hbmenu.nro"], &[]),
            "mgba" => probe_nro_version(backend, &["/switch/mgba.nro", "/switch/mgba/mgba.nro"], &[]),
            "melonds" => {
                probe_nro_version(backend, &["/switch/melonds/melonds-switch2.nro", "/switch/melonds/melonds.nro"], &[])
            }
            "ppsspp" => probe_nro_version(
                backend,
                &["/switch/ppsspp-nx/PPSSPP-switch2.nro", "/switch/ppsspp/PPSSPP-switch2.nro"],
                &[],
            ),
            "dolphin" => {
                probe_nro_version(backend, &["/switch/dolphin/dolphin-nx2.nro", "/switch/dolphin-nx2.nro"], &[])
            }
            "ns2xusbdirect" => probe_nro_version(backend, &["/switch/NS2xUSBDirect/NS2xUSBDirect.nro"], &[]),
            _ => None,
        }
        .filter(|v| v != "installed")
        .or_else(|| spec.nacp_versions.first().cloned());

        if let Some(rec) = installed.packages.iter_mut().find(|r| r.id == spec.id) {
            rec.version = spec.version.clone();
            rec.nacp_version = written_nacp;
            rec.requires_reboot = spec.requires_reboot;
        } else {
            installed.packages.push(InstalledRecord {
                id: spec.id.clone(),
                version: spec.version.clone(),
                nacp_version: written_nacp,
                requires_reboot: spec.requires_reboot,
            });
        }

        on_progress(ProgressEvent {
            label: format!("Installed {}", spec.name),
            bytes_done: 1,
            bytes_total: 1,
            item_index: idx + 1,
            item_count: total_count,
        });
    }

    let manifest_json =
        serde_json::to_vec_pretty(&installed).map_err(|e| format!("Serialize installed manifest: {e}"))?;
    backend.write_file_bytes(INSTALLED_MANIFEST_PATH, &manifest_json)?;
    Ok(report)
}

fn is_mod_exefs_module(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "main" || lower == "rtld" || lower == "sdk" {
        return true;
    }
    lower.strip_prefix("subsdk").is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
}

fn install_mod_zip(
    backend: &mut dyn StorageBackend,
    item: &TransferItem,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    let tid = item.title_id.as_deref().filter(|t| t.len() == 16).ok_or_else(|| {
        format!("Mod ZIP '{}' filename needs the 16-hex Title ID (e.g. [0100A3501946E000])", item.display_name)
    })?;
    let base_mod_dir = format!("/kanso/{tid}");
    let raw =
        std::fs::read(&item.source_path).map_err(|e| format!("Read mod ZIP {}: {e}", item.source_path.display()))?;
    let mut zip =
        zip::ZipArchive::new(Cursor::new(&raw)).map_err(|e| format!("Invalid mod ZIP {}: {e}", item.display_name))?;

    let mut romfs_count = 0usize;
    let mut ini_lines = Vec::new();
    let total = zip.len() as u64;

    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| format!("Read ZIP entry {i}: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let norm = entry.name().replace('\\', "/");
        if norm.contains("__MACOSX/") || norm.contains("..") {
            continue;
        }
        let fname = norm.rsplit('/').next().unwrap_or("");
        if fname.is_empty() || fname == ".DS_Store" || fname.starts_with("._") {
            continue;
        }

        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(|e| format!("Extract {norm}: {e}"))?;

        if let Some((_, rel)) = norm.split_once("romfs/") {
            if !rel.is_empty() {
                backend.write_file_bytes(&format!("{base_mod_dir}/mods/romfs/{rel}"), &bytes)?;
                romfs_count += 1;
            }
        } else if norm.to_ascii_lowercase().ends_with(".ips") || norm.to_ascii_lowercase().ends_with(".ips32") {
            backend.write_file_bytes(&format!("{base_mod_dir}/exefs_patches/{fname}"), &bytes)?;
            ini_lines.push(format!("{fname} = {} ({fname})", item.clean_title));
        } else if norm.contains("exefs/") && is_mod_exefs_module(fname) {
            backend.write_file_bytes(&format!("{base_mod_dir}/exefs/{fname}"), &bytes)?;
            ini_lines.push(format!("{fname} = {} ({fname})", item.clean_title));
        }
        on_progress((i + 1) as u64, total.max(1));
    }

    if romfs_count > 0 {
        ini_lines.push(format!("romfs:all = {} | RomFS Overlay · {romfs_count} files", item.clean_title));
    }
    if !ini_lines.is_empty() {
        let existing = backend
            .read_file(&format!("{base_mod_dir}/mods.ini"))
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        let mut merged = existing;
        for line in ini_lines {
            let key = line.split('=').next().unwrap_or("").trim();
            if !key.is_empty() && !merged.lines().any(|l| l.starts_with(key)) {
                if !merged.is_empty() && !merged.ends_with('\n') {
                    merged.push('\n');
                }
                merged.push_str(&line);
                merged.push('\n');
            }
        }
        backend.write_file_bytes(&format!("{base_mod_dir}/mods.ini"), merged.as_bytes())?;
    }
    Ok(())
}

pub fn transfer_items(
    backend: &mut dyn StorageBackend,
    items: &[TransferItem],
    sync_covers: bool,
    mut on_progress: impl FnMut(ProgressEvent),
) -> Result<usize, String> {
    let mut done_count = 0usize;
    let total_items = items.len();
    for (idx, item) in items.iter().enumerate() {
        if item.kind == TransferKind::ModArchive {
            install_mod_zip(backend, item, &mut |cur, tot| {
                on_progress(ProgressEvent {
                    label: format!("Installing mod {}", item.display_name),
                    bytes_done: cur,
                    bytes_total: tot,
                    item_index: idx,
                    item_count: total_items,
                });
            })?;
        } else {
            let mut file = std::fs::File::open(&item.source_path)
                .map_err(|e| format!("Open {}: {e}", item.source_path.display()))?;
            let size = file.metadata().map(|m| m.len()).unwrap_or(item.size_bytes);
            backend.write_file_from_reader(&item.target_sd_path, size, &mut file, &mut |done, tot| {
                on_progress(ProgressEvent {
                    label: format!("Copying {}", item.display_name),
                    bytes_done: done,
                    bytes_total: tot,
                    item_index: idx,
                    item_count: total_items,
                });
            })?;
            if sync_covers && item.kind != crate::classifier::TransferKind::HomebrewNro {
                on_progress(ProgressEvent {
                    label: format!("Syncing HD cover for {}", item.clean_title),
                    bytes_done: 1,
                    bytes_total: 1,
                    item_index: idx,
                    item_count: total_items,
                });
                let _ = sync_cover_for_item(backend, item);
            }
        }
        done_count += 1;
        on_progress(ProgressEvent {
            label: format!("Completed {}", item.display_name),
            bytes_done: 1,
            bytes_total: 1,
            item_index: idx + 1,
            item_count: total_items,
        });
    }
    Ok(done_count)
}

#[cfg(test)]
#[path = "installer_kanso_tests.rs"]
mod kanso_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classifier::classify_path;
    use crate::registry::load_bundled_registry;
    use crate::storage::SdCardBackend;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("kanso_sync_test_{tag}_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn bootstrap_handles_civ7_and_smilebasic_entrypoints_and_preserves_kaihen_ini() {
        let sd_dir = temp_dir("bootstrap");
        let work_dir = temp_dir("work");
        let kaihen_zip_path = work_dir.join("kaihen.zip");
        let kanso_nro_path = work_dir.join("kanso.nro");
        let export_dir = temp_dir("export");

        let kaihen_zip = make_zip(&[
            ("sdcard/kaihen/bin/hen/main", b"HEN"),
            ("sdcard/kaihen/config/kaihen.ini", b"[hbloader]\noverride_key = R\n"),
            ("sdcard/hbmenu.nro", b"HBMENU"),
            ("bootstrap.bin", b"BOOTBIN"),
        ]);
        std::fs::write(&kaihen_zip_path, &kaihen_zip).unwrap();
        std::fs::write(&kanso_nro_path, b"KANSO_NRO").unwrap();

        // Pre-existing user config must be preserved during upgrade!
        std::fs::create_dir_all(sd_dir.join("kaihen/config")).unwrap();
        std::fs::write(sd_dir.join("kaihen/config/kaihen.ini"), b"[hbloader]\noverride_key = ZR\n").unwrap();

        let reg = load_bundled_registry().unwrap();
        let mut backend = SdCardBackend::open(&sd_dir).unwrap();
        let mut local_overrides = HashMap::new();
        local_overrides.insert(String::from("kaihen"), kaihen_zip_path);
        local_overrides.insert(String::from("kanso"), kanso_nro_path);

        let report = install_packages(
            &mut backend,
            &reg,
            &InstallOptions {
                selected_ids: vec![String::from("kaihen"), String::from("kanso")],
                set_default_launcher: true,
                kaihen_entrypoint: KaiHenEntrypoint::Civ7,
                local_kanso_nro: None,
                export_dir: Some(export_dir.clone()),
                local_overrides: local_overrides.clone(),
            },
            |_| {},
        )
        .unwrap();

        assert!(report.requires_reboot);
        assert_eq!(report.exported_bootstrap_path, None);
        assert_eq!(std::fs::read(sd_dir.join("kaihen/bin/bootstrap.bin")).unwrap(), b"BOOTBIN");
        assert_eq!(std::fs::read(sd_dir.join("kaihen/config/kaihen.ini")).unwrap(), b"[hbloader]\noverride_key = ZR\n");
        assert_eq!(std::fs::read(sd_dir.join("hbmenu.nro")).unwrap(), b"KANSO_NRO");
        assert_eq!(std::fs::read(sd_dir.join("switch/hbmenu/hbmenu.nro")).unwrap(), b"HBMENU");

        // SmileBASIC exports bootstrap.bin locally instead of overwriting Civ7 SD path
        let report_sb = install_packages(
            &mut backend,
            &reg,
            &InstallOptions {
                selected_ids: vec![String::from("kaihen")],
                set_default_launcher: false,
                kaihen_entrypoint: KaiHenEntrypoint::SmileBasic,
                local_kanso_nro: None,
                export_dir: Some(export_dir.clone()),
                local_overrides,
            },
            |_| {},
        )
        .unwrap();
        let exported = report_sb.exported_bootstrap_path.unwrap();
        assert_eq!(std::fs::read(exported).unwrap(), b"BOOTBIN");

        let _ = std::fs::remove_dir_all(&sd_dir);
        let _ = std::fs::remove_dir_all(&work_dir);
        let _ = std::fs::remove_dir_all(&export_dir);
    }

    #[test]
    fn mod_zip_installs_cleanly_skips_license_and_writes_mods_ini() {
        let sd_dir = temp_dir("mod_sd");
        let work_dir = temp_dir("mod_zip");
        let mod_path = work_dir.join("Resaturated [0100000011D90000].zip");
        let mod_zip = make_zip(&[
            ("Mod/exefs/subsdk1", b"SUBSDK"),
            ("Mod/exefs/LICENSE", b"GPL"),
            ("Mod/exefs/NOTICE", b"NOTICE"),
            ("Mod/exefs/94CEAE325C205C4B.ips", b"PATCH"),
            ("Mod/romfs/Data/file.bin", b"DATA"),
        ]);
        std::fs::write(&mod_path, &mod_zip).unwrap();

        let item = classify_path(&mod_path);
        assert_eq!(item.kind, TransferKind::ModArchive);

        let mut backend = SdCardBackend::open(&sd_dir).unwrap();
        let count = transfer_items(&mut backend, &[item], false, |_| {}).unwrap();
        assert_eq!(count, 1);
        assert!(sd_dir.join("kanso/0100000011d90000/exefs/subsdk1").is_file());
        assert!(!sd_dir.join("kanso/0100000011d90000/exefs/LICENSE").exists());
        assert!(!sd_dir.join("kanso/0100000011d90000/exefs/NOTICE").exists());
        assert!(sd_dir.join("kanso/0100000011d90000/exefs_patches/94CEAE325C205C4B.ips").is_file());
        assert!(sd_dir.join("kanso/0100000011d90000/mods/romfs/Data/file.bin").is_file());
        let ini = std::fs::read_to_string(sd_dir.join("kanso/0100000011d90000/mods.ini")).unwrap();
        assert!(ini.contains("romfs:all = Resaturated"));

        let _ = std::fs::remove_dir_all(&sd_dir);
        let _ = std::fs::remove_dir_all(&work_dir);
    }

    #[test]
    fn hbmenu_update_respects_default_launcher_flag() {
        let sd_dir = temp_dir("hbmenu_sd");
        let work_dir = temp_dir("hbmenu_zip");
        let zip_path = work_dir.join("kaihen.zip");
        let zip_bytes = make_zip(&[("sdcard/hbmenu.nro", b"NEW_HBMENU"), ("sdcard/kaihen/bin/hen/main", b"HEN")]);
        std::fs::write(&zip_path, &zip_bytes).unwrap();

        let reg = load_bundled_registry().unwrap();
        let mut backend = SdCardBackend::open(&sd_dir).unwrap();
        let mut local_overrides = HashMap::new();
        local_overrides.insert(String::from("hbmenu"), zip_path);

        // Without Kanso as default launcher, updates /hbmenu.nro directly
        install_packages(
            &mut backend,
            &reg,
            &InstallOptions {
                selected_ids: vec![String::from("hbmenu")],
                set_default_launcher: false,
                kaihen_entrypoint: KaiHenEntrypoint::SdUpdateOnly,
                local_kanso_nro: None,
                export_dir: None,
                local_overrides: local_overrides.clone(),
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(std::fs::read(sd_dir.join("hbmenu.nro")).unwrap(), b"NEW_HBMENU");

        // With Kanso as default launcher, preserves /hbmenu.nro and writes /switch/hbmenu/hbmenu.nro
        std::fs::create_dir_all(sd_dir.join("kanso")).unwrap();
        std::fs::write(sd_dir.join("hbmenu.nro"), b"KANSO_DEFAULT").unwrap();
        std::fs::write(sd_dir.join("kanso/.default_launcher"), b"1\n").unwrap();
        install_packages(
            &mut backend,
            &reg,
            &InstallOptions {
                selected_ids: vec![String::from("hbmenu")],
                set_default_launcher: false,
                kaihen_entrypoint: KaiHenEntrypoint::SdUpdateOnly,
                local_kanso_nro: None,
                export_dir: None,
                local_overrides,
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(std::fs::read(sd_dir.join("hbmenu.nro")).unwrap(), b"KANSO_DEFAULT");
        assert_eq!(std::fs::read(sd_dir.join("switch/hbmenu/hbmenu.nro")).unwrap(), b"NEW_HBMENU");

        let _ = std::fs::remove_dir_all(&sd_dir);
        let _ = std::fs::remove_dir_all(&work_dir);
    }

    #[test]
    fn inspect_preflight_detects_installed_packages_without_manifest() {
        let sd_dir = temp_dir("preflight_auto_detect");
        std::fs::create_dir_all(sd_dir.join("kaihen/bin/hen")).unwrap();
        std::fs::write(sd_dir.join("kaihen/bin/hen/main"), b"HEN").unwrap();
        std::fs::create_dir_all(sd_dir.join("switch/kanso")).unwrap();
        std::fs::write(sd_dir.join("switch/kanso/kanso.nro"), b"KANSO").unwrap();
        std::fs::write(sd_dir.join("switch/kanso/kanso-loader.nro"), b"LOADER").unwrap();
        std::fs::write(sd_dir.join("switch/mgba.nro"), b"MGBA").unwrap();
        std::fs::create_dir_all(sd_dir.join("switch/melonds")).unwrap();
        std::fs::write(sd_dir.join("switch/melonds/melonds-switch2.nro"), b"MELON").unwrap();

        let mut backend = SdCardBackend::open(&sd_dir).unwrap();
        let pre = inspect_preflight(&mut backend);
        assert!(pre.has_kaihen);
        assert!(pre.has_kanso);
        for expected in ["kaihen", "kanso", "mgba", "melonds"] {
            assert!(
                pre.installed.packages.iter().any(|r| r.id == expected && r.version == "installed"),
                "missing auto-detected {expected}"
            );
        }
        assert!(!pre.installed.packages.iter().any(|r| r.id == "ppsspp"));

        let _ = std::fs::remove_dir_all(&sd_dir);
    }

    #[test]
    fn a_driver_the_companion_did_not_install_is_offered_the_fork_driver() {
        let sd_dir = temp_dir("preflight_driver");
        std::fs::create_dir_all(sd_dir.join("switch/kanso")).unwrap();
        std::fs::write(sd_dir.join("switch/kanso/libouncevk.so.1"), b"NRO0").unwrap();
        let reg = load_bundled_registry().unwrap();
        let mut backend = SdCardBackend::open(&sd_dir).unwrap();
        let pre = inspect_preflight(&mut backend);
        let updates = crate::registry::diff_updates(&reg, &pre.installed);
        let driver = updates.iter().find(|u| u.spec.id == "ouncevk").unwrap();
        assert!(driver.needs_update);
        assert_eq!(driver.spec.repo, "v0lumehi/ouncevk");

        // After the Companion installed it, the record names the release and nothing is offered.
        let mut installed = pre.installed.clone();
        installed.packages.iter_mut().find(|r| r.id == "ouncevk").unwrap().version = driver.spec.version.clone();
        backend.write_file_bytes(INSTALLED_MANIFEST_PATH, &serde_json::to_vec(&installed).unwrap()).unwrap();
        let pre = inspect_preflight(&mut backend);
        let updates = crate::registry::diff_updates(&reg, &pre.installed);
        assert!(!updates.iter().find(|u| u.spec.id == "ouncevk").unwrap().needs_update);

        let _ = std::fs::remove_dir_all(&sd_dir);
    }

    #[test]
    fn inspect_preflight_reads_nro_nacp_versions_and_detects_updates() {
        let sd_dir = temp_dir("preflight_nacp_ver");
        std::fs::create_dir_all(sd_dir.join("switch/kanso")).unwrap();
        std::fs::create_dir_all(sd_dir.join("switch/melonds")).unwrap();
        std::fs::create_dir_all(sd_dir.join("kanso")).unwrap();

        // Stale manifest entry should be overridden by the live NACP version on SD.
        std::fs::write(
            sd_dir.join("kanso/installed.json"),
            r#"{"packages":[{"id":"kanso","version":"0.0.9","requires_reboot":false}]}"#,
        )
        .unwrap();

        let mut kanso_nro = vec![0u8; 0x4138];
        let nro_size: u32 = 0x100;
        kanso_nro[0x10..0x14].copy_from_slice(b"NRO0");
        kanso_nro[0x18..0x1C].copy_from_slice(&nro_size.to_le_bytes());
        let aset_off = nro_size as usize;
        kanso_nro[aset_off..aset_off + 4].copy_from_slice(b"ASET");
        kanso_nro[aset_off + 0x18..aset_off + 0x20].copy_from_slice(&0x38u64.to_le_bytes());
        kanso_nro[aset_off + 0x20..aset_off + 0x28].copy_from_slice(&0x4000u64.to_le_bytes());
        let nacp_off = aset_off + 0x38;
        kanso_nro[nacp_off..nacp_off + 5].copy_from_slice(b"Kanso");
        kanso_nro[nacp_off + 0x3060..nacp_off + 0x3066].copy_from_slice(b"0.2.32");
        std::fs::write(sd_dir.join("switch/kanso/kanso.nro"), &kanso_nro).unwrap();
        std::fs::write(sd_dir.join("switch/kanso/kanso-loader.nro"), &kanso_nro).unwrap();

        let mut melon_nro = kanso_nro.clone();
        melon_nro[nacp_off + 0x3060..nacp_off + 0x3070].fill(0);
        let mv = b"0.8.3-s2-test.1";
        melon_nro[nacp_off + 0x3060..nacp_off + 0x3060 + mv.len()].copy_from_slice(mv);
        std::fs::write(sd_dir.join("switch/melonds/melonds-switch2.nro"), &melon_nro).unwrap();

        let mut ns2_nro = kanso_nro.clone();
        ns2_nro[nacp_off + 0x3060..nacp_off + 0x3070].fill(0);
        let nv = b"0.4.0-rc14";
        ns2_nro[nacp_off + 0x3060..nacp_off + 0x3060 + nv.len()].copy_from_slice(nv);
        std::fs::create_dir_all(sd_dir.join("switch/NS2xUSBDirect")).unwrap();
        std::fs::write(sd_dir.join("switch/NS2xUSBDirect/NS2xUSBDirect.nro"), &ns2_nro).unwrap();

        let reg = load_bundled_registry().unwrap();
        let mut backend = SdCardBackend::open(&sd_dir).unwrap();
        let pre = inspect_preflight(&mut backend);
        let kanso_rec = pre.installed.packages.iter().find(|r| r.id == "kanso").unwrap();
        assert_eq!(kanso_rec.version, "0.2.32");
        let melon_rec = pre.installed.packages.iter().find(|r| r.id == "melonds").unwrap();
        assert_eq!(melon_rec.version, "0.8.3-s2-test.1");

        let updates = crate::registry::diff_updates(&reg, &pre.installed);
        let kanso_u = updates.iter().find(|u| u.spec.id == "kanso").unwrap();
        assert!(!kanso_u.needs_update);
        let melon_u = updates.iter().find(|u| u.spec.id == "melonds").unwrap();
        assert!(!melon_u.needs_update);
        let ns2_u = updates.iter().find(|u| u.spec.id == "ns2xusbdirect").unwrap();
        assert!(ns2_u.needs_update);

        let _ = std::fs::remove_dir_all(&sd_dir);
    }
}
