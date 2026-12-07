use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::registry::normalize_version;

pub const COMPANION_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionUpdateInfo {
    pub latest_version: String,
    pub asset_name: String,
    pub download_url: String,
    pub release_url: String,
    pub notes: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: Option<String>,
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

pub fn platform_asset_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "kanso-companion-macos-arm64.zip"
    }
    #[cfg(target_os = "windows")]
    {
        "kanso-companion-windows-x86_64.zip"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "kanso-companion-linux-x86_64.tar.gz"
    }
}

fn parse_semver_nums(v: &str) -> Vec<u32> {
    let clean = normalize_version(v).split(['-', '+']).next().unwrap_or("");
    clean
        .split('.')
        .filter_map(|p| p.parse::<u32>().ok())
        .collect()
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let a = parse_semver_nums(current);
    let b = parse_semver_nums(candidate);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let av = *a.get(i).unwrap_or(&0);
        let bv = *b.get(i).unwrap_or(&0);
        if bv != av {
            return bv > av;
        }
    }
    false
}

/// Checks GitHub Releases (`v0lumehi/kanso`) for a newer Kanso Companion release.
pub fn check_companion_update(current_version: &str) -> Option<CompanionUpdateInfo> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(4))
        .build();
    let resp = agent
        .get("https://api.github.com/repos/v0lumehi/kanso/releases/latest")
        .set("User-Agent", &format!("KansoCompanion/{current_version}"))
        .set("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let rel: GhRelease = resp.into_json().ok()?;
    let latest = normalize_version(&rel.tag_name).to_string();
    if !is_newer_version(current_version, &latest) {
        return None;
    }
    let want_asset = platform_asset_name();
    let asset = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(want_asset))?;
    Some(CompanionUpdateInfo {
        latest_version: latest,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        release_url: rel
            .html_url
            .unwrap_or_else(|| format!("https://github.com/v0lumehi/kanso/releases/tag/{}", rel.tag_name)),
        notes: rel.body.unwrap_or_default(),
    })
}

fn temp_update_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("kanso-companion-update-{nanos}"))
}

#[cfg(target_os = "macos")]
fn find_enclosing_app_bundle(exe: &Path) -> Option<PathBuf> {
    for anc in exe.ancestors() {
        if anc.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(anc.to_path_buf());
        }
    }
    None
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn find_named_file(dir: &Path, target: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(hit) = find_named_file(&p, target) {
                return Some(hit);
            }
        } else if p.file_name().and_then(|n| n.to_str()) == Some(target) {
            return Some(p);
        }
    }
    None
}

/// Downloads the release archive for this OS, unpacks it to a temporary directory,
/// and spawns a detached helper that replaces the running app cleanly and relaunches it.
pub fn download_and_install_companion_update(
    info: &CompanionUpdateInfo,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<String, String> {
    let work_dir = temp_update_dir();
    std::fs::create_dir_all(&work_dir)
        .map_err(|e| format!("Cannot create temp update directory: {e}"))?;
    let archive_path = work_dir.join(&info.asset_name);

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .build();
    let resp = agent
        .get(&info.download_url)
        .set("User-Agent", &format!("KansoCompanion/{COMPANION_VERSION}"))
        .call()
        .map_err(|e| format!("Download {} failed: {e}", info.download_url))?;

    let total = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);

    let mut out = std::fs::File::create(&archive_path)
        .map_err(|e| format!("Create {}: {e}", archive_path.display()))?;
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 65_536];
    let mut done = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Download read error: {e}"))?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut out, &buf[..n])
            .map_err(|e| format!("Write error: {e}"))?;
        done += n as u64;
        on_progress(done, total);
    }
    drop(out);

    let extract_dir = work_dir.join("extracted");
    std::fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Create extract dir failed: {e}"))?;
    let cur_exe = std::env::current_exe()
        .map_err(|e| format!("Locate current executable failed: {e}"))?;

    #[cfg(target_os = "macos")]
    {
        let st = Command::new("ditto")
            .arg("-x")
            .arg("-k")
            .arg(&archive_path)
            .arg(&extract_dir)
            .status()
            .map_err(|e| format!("Failed launching ditto: {e}"))?;
        if !st.success() {
            return Err(String::from("Failed extracting macOS Companion update zip"));
        }
        let new_app = extract_dir.join("Kanso Companion.app");
        if !new_app.exists() {
            return Err(String::from("Extracted update is missing Kanso Companion.app"));
        }
        if let Some(dest_app) = find_enclosing_app_bundle(&cur_exe) {
            let pid = std::process::id();
            let script = format!(
                "while kill -0 {pid} 2>/dev/null; do sleep 0.2; done; rm -rf '{dst}' && ditto '{src}' '{dst}' && open -a '{dst}'",
                src = new_app.display(),
                dst = dest_app.display()
            );
            Command::new("sh")
                .arg("-c")
                .arg(script)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Failed launching updater script: {e}"))?;
        } else {
            let new_bin = new_app.join("Contents/MacOS/kanso-companion");
            let pid = std::process::id();
            let script = format!(
                "while kill -0 {pid} 2>/dev/null; do sleep 0.2; done; cp -f '{src}' '{dst}' && chmod +x '{dst}' && nohup '{dst}' >/dev/null 2>&1 &",
                src = new_bin.display(),
                dst = cur_exe.display()
            );
            Command::new("sh")
                .arg("-c")
                .arg(script)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Failed launching updater script: {e}"))?;
        }
        return Ok(format!(
            "Updated to Kanso Companion v{}. Relaunching…",
            info.latest_version
        ));
    }

    #[cfg(target_os = "windows")]
    {
        let file = std::fs::File::open(&archive_path)
            .map_err(|e| format!("Open update zip failed: {e}"))?;
        let mut zip = zip::ZipArchive::new(file)
            .map_err(|e| format!("Invalid update zip: {e}"))?;
        let mut new_exe_path: Option<PathBuf> = None;
        for i in 0..zip.len() {
            let mut ent = zip.by_index(i).map_err(|e| format!("Zip read error: {e}"))?;
            if ent.is_dir() {
                continue;
            }
            let out_p = extract_dir.join(ent.name());
            if let Some(parent) = out_p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut dst = std::fs::File::create(&out_p)
                .map_err(|e| format!("Extract {} failed: {e}", out_p.display()))?;
            std::io::copy(&mut ent, &mut dst)
                .map_err(|e| format!("Extract copy failed: {e}"))?;
            if out_p.file_name().and_then(|n| n.to_str()) == Some("kanso-companion.exe") {
                new_exe_path = Some(out_p);
            }
        }
        let new_exe = new_exe_path
            .ok_or_else(|| String::from("Update zip is missing kanso-companion.exe"))?;
        let cmdline = format!(
            "ping 127.0.0.1 -n 2 > nul & move /Y \"{}\" \"{}\" & start \"\" \"{}\"",
            new_exe.display(),
            cur_exe.display(),
            cur_exe.display()
        );
        Command::new("cmd")
            .args(["/C", &cmdline])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed launching Windows updater: {e}"))?;
        return Ok(format!(
            "Updated to Kanso Companion v{}. Relaunching…",
            info.latest_version
        ));
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let st = Command::new("tar")
            .arg("-xzf")
            .arg(&archive_path)
            .arg("-C")
            .arg(&extract_dir)
            .status()
            .map_err(|e| format!("Failed launching tar: {e}"))?;
        if !st.success() {
            return Err(String::from("Failed extracting Linux Companion tarball"));
        }
        let new_bin = find_named_file(&extract_dir, "kanso-companion")
            .ok_or_else(|| String::from("Tarball missing kanso-companion binary"))?;
        let pid = std::process::id();
        let script = format!(
            "while kill -0 {pid} 2>/dev/null; do sleep 0.2; done; cp -f '{src}' '{dst}' && chmod +x '{dst}' && nohup '{dst}' >/dev/null 2>&1 &",
            src = new_bin.display(),
            dst = cur_exe.display()
        );
        Command::new("sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed launching Linux updater: {e}"))?;
        Ok(format!(
            "Updated to Kanso Companion v{}. Relaunching…",
            info.latest_version
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_cleanly() {
        assert!(is_newer_version("0.1.0", "0.1.1"));
        assert!(is_newer_version("v0.1.1", "v0.2.0"));
        assert!(!is_newer_version("0.1.1", "0.1.1"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
    }

    #[test]
    fn resolves_platform_asset_name() {
        let name = platform_asset_name();
        assert!(name.starts_with("kanso-companion-"));
    }
}
