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
            let cur = installed
                .packages
                .iter()
                .find(|r| r.id == spec.id)
                .map(|r| r.version.clone());
            let needs_update = if spec.unreleased {
                false
            } else {
                match &cur {
                    Some(v) if v == "installed" => false,
                    Some(v) => {
                        let cur_n = normalize_version(v);
                        let latest_n = normalize_version(&spec.version);
                        !cur_n.eq_ignore_ascii_case(latest_n)
                            && !spec
                                .nacp_versions
                                .iter()
                                .any(|nv| normalize_version(nv).eq_ignore_ascii_case(cur_n))
                    }
                    None => false,
                }
            };
            UpdateItem {
                spec: spec.clone(),
                installed_version: cur,
                needs_update,
            }
        })
        .collect()
}

/// Refreshes package versions and release availability against GitHub Releases (best-effort, short timeout).
pub fn refresh_registry_from_github(reg: &mut PackageRegistry) {
    use std::collections::HashMap;
    use std::time::Duration;

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_read(Duration::from_secs(3))
        .build();

    let mut cache: HashMap<String, Option<(String, Vec<(String, String)>)>> = HashMap::new();
    for spec in &mut reg.packages {
        if spec.repo.is_empty() {
            continue;
        }
        let release = cache
            .entry(spec.repo.clone())
            .or_insert_with(|| {
                let api_url = format!("https://api.github.com/repos/{}/releases?per_page=1", spec.repo);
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
            })
            .clone();

        let Some((tag, assets)) = release else {
            continue;
        };
        if tag.is_empty() {
            spec.unreleased = true;
            continue;
        }
        spec.unreleased = false;
        let tag_clean = normalize_version(&tag);
        let old_ver = normalize_version(&spec.version);
        if let Some(old_fname) = spec.url.rsplit('/').next() {
            let expected_fname = old_fname.replace(old_ver, tag_clean);
            if let Some((_, dl_url)) = assets.iter().find(|(name, _)| {
                name.eq_ignore_ascii_case(&expected_fname) || name.eq_ignore_ascii_case(old_fname)
            }) {
                spec.version = tag_clean.to_string();
                spec.url = dl_url.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    version: String::from("0.1.1"),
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
        assert!(!kanso.needs_update, "kanso 0.1.1 matches release 0.1.1");
        for id in ["hbmenu", "mgba", "melonds"] {
            let item = updates.iter().find(|u| u.spec.id == id).unwrap();
            assert!(!item.needs_update, "{id} NACP alias should match latest release");
        }
        let usb = updates.iter().find(|u| u.spec.id == "ns2xusbdirect").unwrap();
        assert!(usb.needs_update);

        reg.packages
            .iter_mut()
            .find(|p| p.id == "ns2xusbdirect")
            .unwrap()
            .unreleased = true;
        let updates_unreleased = diff_updates(&reg, &installed);
        let usb_unreleased = updates_unreleased
            .iter()
            .find(|u| u.spec.id == "ns2xusbdirect")
            .unwrap();
        assert!(!usb_unreleased.needs_update);
    }
}
