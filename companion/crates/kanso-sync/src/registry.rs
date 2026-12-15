use serde::{Deserialize, Serialize};

pub const BUNDLED_REGISTRY_JSON: &str = include_str!("../../../../registry/packages.json");

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageCategory {
    System,
    Launcher,
    Emulator,
    Tool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveKind {
    Raw,
    Zip,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KaiHenEntrypoint {
    #[default]
    Civ7,
    SmileBasic,
    SdUpdateOnly,
}

impl KaiHenEntrypoint {
    pub fn label(self) -> &'static str {
        match self {
            Self::Civ7 => "Civilization VII (CivSwitch)",
            Self::SmileBasic => "SmileBASIC",
            Self::SdUpdateOnly => "SD Update Only",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Civ7 => "Installs sdcard/ files and places bootstrap.bin at /kaihen/bin/bootstrap.bin",
            Self::SmileBasic => "Installs sdcard/ files and exports bootstrap.bin locally for SmileBASIC upload",
            Self::SdUpdateOnly => "Updates sdcard/ files while keeping existing /kaihen/config/kaihen.ini intact",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSpec {
    pub id: String,
    pub name: String,
    pub category: PackageCategory,
    pub version: String,
    pub summary: String,
    pub repo: String,
    pub url: String,
    pub archive_kind: ArchiveKind,
    #[serde(default)]
    pub extract_subdir: Option<String>,
    #[serde(default)]
    pub bootstrap_bin_entry: Option<String>,
    pub target_path: String,
    #[serde(default)]
    pub preserve_files: Vec<String>,
    #[serde(default)]
    pub rom_dirs: Vec<String>,
    #[serde(default)]
    pub requires_reboot: bool,
    #[serde(default)]
    pub default_selected: bool,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub unreleased: bool,
    #[serde(default)]
    pub nacp_versions: Vec<String>,
    /// The single file that older releases carry in place of `url`'s archive, and where it goes on the card.
    #[serde(default)]
    pub legacy_asset: Option<LegacyAsset>,
}

/// A single file that older releases of a package carry instead of its archive: Kanso releases up to v0.1.1
/// have only `kanso.nro`, the newer ones `kanso-switch2.zip` with the menu and the loader. Such a release still
/// installs: the file goes to `target_path`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyAsset {
    pub name: String,
    pub target_path: String,
}

impl PackageSpec {
    /// The URL of the legacy file in the same release as `url`.
    pub fn legacy_url(&self) -> Option<String> {
        let legacy = self.legacy_asset.as_ref()?;
        let (base, file) = self.url.rsplit_once('/')?;
        (file != legacy.name).then(|| format!("{base}/{}", legacy.name))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRegistry {
    pub schema_version: u32,
    pub packages: Vec<PackageSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledRecord {
    pub id: String,
    pub version: String,
    #[serde(default)]
    pub nacp_version: Option<String>,
    pub requires_reboot: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledManifest {
    pub packages: Vec<InstalledRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateItem {
    pub spec: PackageSpec,
    pub installed_version: Option<String>,
    pub needs_update: bool,
}

/// Strips an optional leading `v`/`V` prefix and whitespace for version display and comparisons.
pub fn normalize_version(v: &str) -> &str {
    v.trim().trim_start_matches(['v', 'V'])
}

pub fn load_bundled_registry() -> Result<PackageRegistry, String> {
    serde_json::from_str(BUNDLED_REGISTRY_JSON)
        .map_err(|e| format!("Failed to parse bundled registry/packages.json: {e}"))
}

pub fn diff_updates(registry: &PackageRegistry, installed: &InstalledManifest) -> Vec<UpdateItem> {
    registry
        .packages
        .iter()
        .map(|spec| {
            let cur = installed.packages.iter().find(|r| r.id == spec.id).map(|r| r.version.clone());
            let needs_update = if spec.unreleased {
                false
            } else {
                match &cur {
                    Some(v) if v == "installed" => false,
                    Some(v) => {
                        let cur_n = normalize_version(v);
                        let latest_n = normalize_version(&spec.version);
                        !cur_n.eq_ignore_ascii_case(latest_n)
                            && !spec.nacp_versions.iter().any(|nv| normalize_version(nv).eq_ignore_ascii_case(cur_n))
                    }
                    None => false,
                }
            };
            UpdateItem { spec: spec.clone(), installed_version: cur, needs_update }
        })
        .collect()
}

/// A GitHub release: its tag and its assets as name and download URL.
pub type GithubRelease = (String, Vec<(String, String)>);

/// The newest GitHub release of `repo` (`owner/name`): its tag and its assets as name and download URL.
///
/// `None` when GitHub cannot be reached or the answer does not parse. A repository without releases gives an
/// empty tag and no assets. Prereleases count: GitHub lists the newest release first, whatever its kind.
pub fn fetch_newest_release(agent: &ureq::Agent, repo: &str) -> Option<GithubRelease> {
    let api_url = format!("https://api.github.com/repos/{repo}/releases?per_page=1");
    let resp = agent
        .get(&api_url)
        .set("User-Agent", "KansoCompanion/0.2")
        .set("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let val: serde_json::Value = resp.into_json().ok()?;
    let arr = val.as_array()?;
    let Some(first) = arr.first() else {
        return Some((String::new(), Vec::new()));
    };
    let tag = first.get("tag_name")?.as_str()?.to_string();
    let assets = first
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|item| {
                    Some((
                        item.get("name")?.as_str()?.to_string(),
                        item.get("browser_download_url")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some((tag, assets))
}

/// A GitHub agent with short timeouts for release checks at startup.
pub fn release_check_agent() -> ureq::Agent {
    use std::time::Duration;
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(2)).timeout_read(Duration::from_secs(3)).build()
}

/// Refreshes package versions and release availability against GitHub Releases (best-effort, short timeout).
pub fn refresh_registry_from_github(reg: &mut PackageRegistry) {
    use std::collections::HashMap;

    let agent = release_check_agent();
    let mut cache: HashMap<String, Option<GithubRelease>> = HashMap::new();
    for spec in &mut reg.packages {
        if spec.repo.is_empty() {
            continue;
        }
        let release =
            cache.entry(spec.repo.clone()).or_insert_with(|| fetch_newest_release(&agent, &spec.repo)).clone();
        let Some((tag, assets)) = release else {
            continue;
        };
        let pinned = spec.sha256.is_some();
        apply_latest_release(spec, &tag, &assets);
        if spec.sha256.is_none() {
            // A release that ships a SHA256SUMS (Kanso's, the driver's) is checked against it.
            spec.sha256 = release_checksum(&agent, spec, &assets);
            if pinned && spec.sha256.is_none() {
                // A package that ships with a checksum is never installed without one.
                spec.unreleased = true;
            }
        }
    }
}

/// The SHA-256 of the file `spec.url` names, from the release's `SHA256SUMS` asset.
fn release_checksum(agent: &ureq::Agent, spec: &PackageSpec, assets: &[(String, String)]) -> Option<String> {
    let (_, sums_url) = assets.iter().find(|(name, _)| name == "SHA256SUMS")?;
    let text = agent.get(sums_url).set("User-Agent", "KansoCompanion/0.2").call().ok()?.into_string().ok()?;
    sha256_of(&text, spec.url.rsplit('/').next()?)
}

/// The checksum of `file` in a `SHA256SUMS` text (`<64 hex digits>  <name>` lines, `*` before a binary name).
pub(crate) fn sha256_of(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (name == file && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

/// Takes the newest GitHub release (`tag`, assets as name and download URL) into `spec`.
///
/// `nacp_versions` are the version strings the bundled release writes into its NACP, so they belong to the
/// bundled version only. When the release is newer they are dropped: else an installed old version that
/// matches one of them counts as up to date (NS2xUSBDirect 0.5.0-RC1 next to release 0.6.1-RC1, 2026-12-09).
fn apply_latest_release(spec: &mut PackageSpec, tag: &str, assets: &[(String, String)]) {
    if tag.is_empty() {
        spec.unreleased = true;
        return;
    }
    spec.unreleased = false;
    let tag_clean = normalize_version(tag);
    let old_ver = normalize_version(&spec.version).to_string();
    let Some(old_fname) = spec.url.rsplit('/').next().map(str::to_string) else {
        return;
    };
    let expected_fname = old_fname.replace(&old_ver, tag_clean);
    let legacy_name = spec.legacy_asset.as_ref().map(|l| l.name.as_str());
    if let Some((_, dl_url)) = assets
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&expected_fname) || name.eq_ignore_ascii_case(&old_fname))
        .or_else(|| assets.iter().find(|(name, _)| legacy_name.is_some_and(|l| name.eq_ignore_ascii_case(l))))
    {
        if !old_ver.eq_ignore_ascii_case(tag_clean) {
            spec.nacp_versions.clear();
            // The bundled checksum belongs to the bundled file; the newer one comes from the release's SHA256SUMS.
            spec.sha256 = None;
        }
        spec.version = tag_clean.to_string();
        spec.url = dl_url.clone();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `apply_latest_release` for tests of other modules.
    pub(crate) fn apply_release(spec: &mut PackageSpec, tag: &str, assets: &[(String, String)]) {
        apply_latest_release(spec, tag, assets);
    }

    #[test]
    fn a_newer_release_is_offered_although_the_old_nacp_alias_matches_the_installed_version() {
        let mut reg = load_bundled_registry().unwrap();
        let spec = reg.packages.iter_mut().find(|p| p.id == "ns2xusbdirect").unwrap();
        spec.version = String::from("0.5.0-RC1");
        spec.url = String::from(
            "https://github.com/blueshockz47/NS2xUSBDirect/releases/download/v0.5.0-RC1/NS2xUSBDirect-v0.5.0-RC1.zip",
        );
        spec.nacp_versions = vec![String::from("0.5.0-RC1")];
        let assets = vec![
            (String::from("NS2xUSBDirect-v0.6.1-RC1-SOURCE.zip"), String::from("https://example.invalid/src.zip")),
            (String::from("NS2xUSBDirect-v0.6.1-RC1.zip"), String::from("https://example.invalid/app.zip")),
        ];
        apply_latest_release(spec, "v0.6.1-RC1", &assets);
        assert_eq!((spec.version.as_str(), spec.url.as_str()), ("0.6.1-RC1", "https://example.invalid/app.zip"));

        let installed = InstalledManifest {
            packages: vec![InstalledRecord {
                id: String::from("ns2xusbdirect"),
                version: String::from("0.5.0-RC1"),
                nacp_version: None,
                requires_reboot: false,
            }],
        };
        let item = diff_updates(&reg, &installed).into_iter().find(|u| u.spec.id == "ns2xusbdirect").unwrap();
        assert!(item.needs_update);
    }

    #[test]
    fn a_newer_driver_release_drops_the_bundled_checksum_and_reads_the_one_of_its_sums() {
        let mut reg = load_bundled_registry().unwrap();
        let spec = reg.packages.iter_mut().find(|p| p.id == "ouncevk").unwrap();
        assert!(spec.sha256.is_some(), "the driver ships with a checksum");
        let assets = vec![(String::from("libouncevk.so.1"), String::from("https://example.invalid/libouncevk.so.1"))];
        apply_latest_release(spec, "20261201-kanso1", &assets);
        assert_eq!(spec.version, "20261201-kanso1");
        assert_eq!(spec.sha256, None);

        let sums = format!("{}  libouncevk.so.1\n{}  other.zip\n", "AB".repeat(32), "cd".repeat(32));
        assert_eq!(sha256_of(&sums, "libouncevk.so.1"), Some("ab".repeat(32)));
        assert_eq!(
            sha256_of(&format!("{} *libouncevk.so.1", "ef".repeat(32)), "libouncevk.so.1"),
            Some("ef".repeat(32))
        );
        assert_eq!(sha256_of("xyz  libouncevk.so.1", "libouncevk.so.1"), None);
        assert_eq!(sha256_of(&sums, "missing"), None);
    }

    #[test]
    fn the_same_driver_release_keeps_its_bundled_checksum() {
        let mut reg = load_bundled_registry().unwrap();
        let spec = reg.packages.iter_mut().find(|p| p.id == "ouncevk").unwrap();
        let before = spec.sha256.clone();
        let assets = vec![(String::from("libouncevk.so.1"), String::from("https://example.invalid/libouncevk.so.1"))];
        apply_latest_release(spec, "20261123.1-kanso1", &assets);
        assert_eq!(spec.sha256, before);
    }

    #[test]
    fn the_same_release_keeps_its_nacp_alias() {
        let mut reg = load_bundled_registry().unwrap();
        let spec = reg.packages.iter_mut().find(|p| p.id == "mgba").unwrap();
        let assets = vec![(String::from("mgba.nro"), String::from("https://example.invalid/mgba.nro"))];
        apply_latest_release(spec, "v1.0.0", &assets);
        assert_eq!(spec.nacp_versions, vec![String::from("0.11-1-d58ea8a-")]);
    }

    #[test]
    fn bundled_registry_loads_all_core_packages() {
        let reg = load_bundled_registry().expect("bundled registry should parse");
        assert_eq!(reg.schema_version, 1);
        assert!(reg.packages.iter().any(|p| p.id == "kaihen"));
        assert!(reg.packages.iter().any(|p| p.id == "kanso"));
        assert!(reg.packages.iter().any(|p| p.id == "mgba"));
        assert!(reg.packages.iter().any(|p| p.id == "melonds"));
        assert!(reg.packages.iter().any(|p| p.id == "ppsspp"));
        assert!(reg.packages.iter().any(|p| p.id == "retroarch"));
    }

    #[test]
    fn diff_updates_respects_unreleased_and_nacp_aliases() {
        let mut reg = load_bundled_registry().unwrap();
        let installed = InstalledManifest {
            packages: vec![
                InstalledRecord {
                    id: String::from("kanso"),
                    version: String::from("0.2.23"),
                    nacp_version: None,
                    requires_reboot: false,
                },
                InstalledRecord {
                    id: String::from("hbmenu"),
                    version: String::from("3.6.1"),
                    nacp_version: None,
                    requires_reboot: false,
                },
                InstalledRecord {
                    id: String::from("mgba"),
                    version: String::from("0.11-1-d58ea8a-"),
                    nacp_version: None,
                    requires_reboot: false,
                },
                InstalledRecord {
                    id: String::from("melonds"),
                    version: String::from("0.8.3-s2-test"),
                    nacp_version: None,
                    requires_reboot: false,
                },
                InstalledRecord {
                    id: String::from("ns2xusbdirect"),
                    version: String::from("0.4.0-rc14"),
                    nacp_version: None,
                    requires_reboot: false,
                },
            ],
        };
        let updates = diff_updates(&reg, &installed);
        let kanso = updates.iter().find(|u| u.spec.id == "kanso").unwrap();
        assert!(!kanso.needs_update, "kanso 0.2.23 matches release 0.2.23");
        for id in ["hbmenu", "mgba", "melonds"] {
            let item = updates.iter().find(|u| u.spec.id == id).unwrap();
            assert!(!item.needs_update, "{id} NACP alias should match latest release");
        }
        let usb = updates.iter().find(|u| u.spec.id == "ns2xusbdirect").unwrap();
        assert!(usb.needs_update);

        reg.packages.iter_mut().find(|p| p.id == "ns2xusbdirect").unwrap().unreleased = true;
        let updates_unreleased = diff_updates(&reg, &installed);
        let usb_unreleased = updates_unreleased.iter().find(|u| u.spec.id == "ns2xusbdirect").unwrap();
        assert!(!usb_unreleased.needs_update);
    }
}
