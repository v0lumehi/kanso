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
            let needs_update = match &cur {
                Some(v) if v == "installed" => false,
                Some(v) => normalize_version(v) != normalize_version(&spec.version),
                None => false,
            };
            UpdateItem {
                spec: spec.clone(),
                installed_version: cur,
                needs_update,
            }
        })
        .collect()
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
    fn diff_updates_detects_outdated_installed_packages() {
        let reg = load_bundled_registry().unwrap();
        let installed = InstalledManifest {
            packages: vec![
                InstalledRecord {
                    id: String::from("kanso"),
                    version: String::from("0.1.0"),
                    requires_reboot: false,
                },
                InstalledRecord {
                    id: String::from("mgba"),
                    version: String::from("1.0.0"),
                    requires_reboot: false,
                },
            ],
        };
        let updates = diff_updates(&reg, &installed);
        let kanso = updates.iter().find(|u| u.spec.id == "kanso").unwrap();
        assert!(kanso.needs_update);
        assert_eq!(kanso.installed_version.as_deref(), Some("0.1.0"));
        let mgba = updates.iter().find(|u| u.spec.id == "mgba").unwrap();
        assert!(!mgba.needs_update);
    }
}
