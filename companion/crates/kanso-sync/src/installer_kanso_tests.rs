//! Kanso through the Companion: the release archive brings the menu and the loader, the default launcher's
//! `/hbmenu.nro` follows the menu, and a loader that does not match the menu counts as outdated.

use super::*;
use crate::nro::tests::build_synthetic_nro;
use crate::registry::{diff_updates, load_bundled_registry};
use crate::storage::SdCardBackend;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("kanso_sync_kanso_{tag}_{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The archive `cargo run -p xtask -- kanso-release` packs (`crates/xtask/src/kanso_release.rs`).
fn release_zip(menu: &[u8], loader: &[u8]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut cursor);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in [("switch/kanso/kanso.nro", menu), ("switch/kanso/kanso-loader.nro", loader)] {
            zw.start_file(name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }
    cursor.into_inner()
}

/// Installs the bundled `kanso` package from `payload` (as if downloaded) the way "Update all" and the per-row
/// Reinstall do: `set_default_launcher` is whether Kanso already is the default launcher.
fn update_kanso(sd: &Path, payload: &[u8], set_default_launcher: bool) -> Result<InstallReport, String> {
    let work = temp_dir("payload");
    let payload_path = work.join("download");
    std::fs::write(&payload_path, payload).unwrap();
    let reg = load_bundled_registry().unwrap();
    let mut backend = SdCardBackend::open(sd).unwrap();
    let opts = InstallOptions {
        selected_ids: vec![String::from("kanso")],
        set_default_launcher,
        local_overrides: HashMap::from([(String::from("kanso"), payload_path)]),
        ..InstallOptions::default()
    };
    let report = install_packages(&mut backend, &reg, &opts, |_| {});
    let _ = std::fs::remove_dir_all(&work);
    report
}

fn kanso_update(sd: &Path) -> crate::registry::UpdateItem {
    let reg = load_bundled_registry().unwrap();
    let mut backend = SdCardBackend::open(sd).unwrap();
    let pre = inspect_preflight(&mut backend);
    diff_updates(&reg, &pre.installed).into_iter().find(|u| u.spec.id == "kanso").unwrap()
}

fn bundled_version() -> String {
    load_bundled_registry().unwrap().packages.into_iter().find(|p| p.id == "kanso").unwrap().version
}

#[test]
fn the_kanso_release_archive_installs_the_menu_and_the_loader() {
    let sd = temp_dir("zip");
    let ver = bundled_version();
    let menu = build_synthetic_nro("Kanso", &ver);
    let loader = build_synthetic_nro("Kanso Loader", &ver);
    std::fs::create_dir_all(sd.join("kanso")).unwrap();
    std::fs::write(sd.join("kanso/settings.ini"), b"quality=high\n").unwrap();

    update_kanso(&sd, &release_zip(&menu, &loader), false).unwrap();

    assert_eq!(std::fs::read(sd.join("switch/kanso/kanso.nro")).unwrap(), menu);
    assert_eq!(std::fs::read(sd.join("switch/kanso/kanso-loader.nro")).unwrap(), loader);
    assert_eq!(std::fs::read(sd.join("kanso/settings.ini")).unwrap(), b"quality=high\n");
    assert!(!sd.join("hbmenu.nro").exists(), "Kanso is not the default launcher");
    assert!(!kanso_update(&sd).needs_update);

    let _ = std::fs::remove_dir_all(&sd);
}

#[test]
fn an_update_refreshes_hbmenu_when_kanso_is_the_default_launcher() {
    let sd = temp_dir("default");
    let ver = bundled_version();
    let old = build_synthetic_nro("Kanso", "0.0.9");
    std::fs::create_dir_all(sd.join("switch/kanso")).unwrap();
    std::fs::create_dir_all(sd.join("kanso")).unwrap();
    std::fs::write(sd.join("switch/kanso/kanso.nro"), &old).unwrap();
    std::fs::write(sd.join("switch/kanso/kanso-loader.nro"), &old).unwrap();
    std::fs::write(sd.join("hbmenu.nro"), &old).unwrap();
    std::fs::write(sd.join("kanso/.default_launcher"), b"1\n").unwrap();
    assert!(kanso_update(&sd).needs_update);

    let has_default_hbmenu = SdCardBackend::open(&sd).map(|mut b| inspect_preflight(&mut b).has_default_hbmenu);
    let menu = build_synthetic_nro("Kanso", &ver);
    let loader = build_synthetic_nro("Kanso Loader", &ver);
    update_kanso(&sd, &release_zip(&menu, &loader), has_default_hbmenu.unwrap()).unwrap();

    // The console boots the new menu, not the archive and not the old menu.
    assert_eq!(std::fs::read(sd.join("hbmenu.nro")).unwrap(), menu);
    assert_eq!(std::fs::read(sd.join("switch/kanso/kanso-loader.nro")).unwrap(), loader);
    assert!(!sd.join("switch/hbmenu/hbmenu.nro").exists(), "the old Kanso copy is no hbmenu backup");
    assert!(!kanso_update(&sd).needs_update);

    let _ = std::fs::remove_dir_all(&sd);
}

#[test]
fn a_stale_or_missing_loader_counts_as_outdated() {
    let sd = temp_dir("stale");
    let ver = bundled_version();
    let menu = build_synthetic_nro("Kanso", &ver);
    std::fs::create_dir_all(sd.join("switch/kanso")).unwrap();
    std::fs::create_dir_all(sd.join("kanso")).unwrap();
    std::fs::write(sd.join("switch/kanso/kanso.nro"), &menu).unwrap();

    let missing = kanso_update(&sd);
    assert!(missing.needs_update);
    assert_eq!(missing.installed_version.as_deref(), Some(format!("{ver}, no loader").as_str()));

    std::fs::write(sd.join("switch/kanso/kanso-loader.nro"), build_synthetic_nro("Kanso Loader", "0.0.9")).unwrap();
    let stale = kanso_update(&sd);
    assert!(stale.needs_update);
    assert_eq!(stale.installed_version.as_deref(), Some(format!("{ver}, loader 0.0.9").as_str()));

    // The record of an earlier Companion install does not hide the stale loader.
    let record = format!(
        r#"{{"packages":[{{"id":"kanso","version":"{ver}","nacp_version":"{ver}","requires_reboot":false}}]}}"#
    );
    std::fs::write(sd.join("kanso/installed.json"), record).unwrap();
    assert!(kanso_update(&sd).needs_update);

    // As default launcher, an old /hbmenu.nro is outdated too.
    std::fs::write(sd.join("switch/kanso/kanso-loader.nro"), build_synthetic_nro("Kanso Loader", &ver)).unwrap();
    assert!(!kanso_update(&sd).needs_update);
    std::fs::write(sd.join("kanso/.default_launcher"), b"1\n").unwrap();
    std::fs::write(sd.join("hbmenu.nro"), build_synthetic_nro("Kanso", "0.0.9")).unwrap();
    assert!(kanso_update(&sd).needs_update);

    let _ = std::fs::remove_dir_all(&sd);
}

#[test]
fn an_old_release_with_only_kanso_nro_still_installs() {
    let sd = temp_dir("legacy");
    let menu = build_synthetic_nro("Kanso", "0.1.1");
    std::fs::write(sd.join("hbmenu.nro"), b"STOCK_HBMENU").unwrap();

    update_kanso(&sd, &menu, true).unwrap();

    assert_eq!(std::fs::read(sd.join("switch/kanso/kanso.nro")).unwrap(), menu);
    assert_eq!(std::fs::read(sd.join("hbmenu.nro")).unwrap(), menu);
    assert_eq!(std::fs::read(sd.join("switch/hbmenu/hbmenu.nro")).unwrap(), b"STOCK_HBMENU");
    assert!(!sd.join("switch/kanso/kanso").exists());
    // That release has no loader, and nothing newer is there to install: no update is offered in a loop.
    let mut backend = SdCardBackend::open(&sd).unwrap();
    let pre = inspect_preflight(&mut backend);
    let rec = pre.installed.packages.iter().find(|r| r.id == "kanso").unwrap();
    assert_eq!(rec.version, bundled_version());

    let _ = std::fs::remove_dir_all(&sd);
}

#[test]
fn the_registry_falls_back_to_kanso_nro_for_a_release_without_the_archive() {
    let reg = load_bundled_registry().unwrap();
    let bundled = reg.packages.iter().find(|p| p.id == "kanso").unwrap();
    assert_eq!(bundled.archive_kind, ArchiveKind::Zip);
    assert!(bundled.url.ends_with("/kanso-switch2.zip"));
    assert!(bundled.preserve_files.iter().any(|p| p == "/kanso/settings.ini"));
    assert_eq!(
        bundled.legacy_url().as_deref(),
        Some(bundled.url.replace("kanso-switch2.zip", "kanso.nro").as_str()),
        "a download of a release without the archive falls back to its kanso.nro"
    );

    let mut spec = bundled.clone();
    let old_release = vec![
        (String::from("kanso.nro"), String::from("https://example.invalid/v0.1.1/kanso.nro")),
        (String::from("Kanso-Companion-macOS.zip"), String::from("https://example.invalid/v0.1.1/companion.zip")),
    ];
    crate::registry::tests::apply_release(&mut spec, "v0.1.1", &old_release);
    assert_eq!(spec.url, "https://example.invalid/v0.1.1/kanso.nro");

    let mut spec = bundled.clone();
    let new_release = vec![
        (String::from("kanso.nro"), String::from("https://example.invalid/v0.2.0/kanso.nro")),
        (String::from("kanso-switch2.zip"), String::from("https://example.invalid/v0.2.0/kanso-switch2.zip")),
        (String::from("SHA256SUMS"), String::from("https://example.invalid/v0.2.0/SHA256SUMS")),
    ];
    crate::registry::tests::apply_release(&mut spec, "v0.2.0", &new_release);
    assert_eq!(
        (spec.version.as_str(), spec.url.as_str()),
        ("0.2.0", "https://example.invalid/v0.2.0/kanso-switch2.zip")
    );
}

#[test]
fn a_local_build_brings_its_loader_along() {
    let sd = temp_dir("local_sd");
    let build = temp_dir("local_build");
    let ver = bundled_version();
    let menu = build_synthetic_nro("Kanso", &ver);
    let loader = build_synthetic_nro("Kanso Loader", &ver);
    std::fs::write(build.join("kanso.nro"), &menu).unwrap();
    std::fs::write(build.join("kanso-loader.nro"), &loader).unwrap();

    let reg = load_bundled_registry().unwrap();
    let mut backend = SdCardBackend::open(&sd).unwrap();
    let opts = InstallOptions {
        selected_ids: vec![String::from("kanso")],
        set_default_launcher: true,
        local_kanso_nro: Some(build.join("kanso.nro")),
        ..InstallOptions::default()
    };
    install_packages(&mut backend, &reg, &opts, |_| {}).unwrap();

    assert_eq!(std::fs::read(sd.join("switch/kanso/kanso.nro")).unwrap(), menu);
    assert_eq!(std::fs::read(sd.join("switch/kanso/kanso-loader.nro")).unwrap(), loader);
    assert_eq!(std::fs::read(sd.join("hbmenu.nro")).unwrap(), menu);

    let _ = std::fs::remove_dir_all(&sd);
    let _ = std::fs::remove_dir_all(&build);
}
