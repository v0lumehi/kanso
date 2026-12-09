//! `cargo run -p xtask -- kanso-release [--build-dir <dir>]`: packs the Switch build for a GitHub release.
//!
//! The Kanso Companion installs Kanso from one archive, `kanso-switch2.zip`, so that the menu and the loader
//! always reach the card together (`registry/packages.json`, package `kanso`). The archive holds
//! `switch/kanso/kanso.nro` and `switch/kanso/kanso-loader.nro`; `SHA256SUMS` next to it lists the archive and
//! is the checksum the Companion verifies the download against. The Switch build needs the local Docker image
//! (`scripts/build-switch2.sh`), so GitHub CI cannot make these files: this command packs `build/` after that build.

use std::fs;
use std::path::{Path, PathBuf};

use crate::pack::{sha256_hex, stored_zip};

/// The release asset the registry entry `kanso` names.
pub const ARCHIVE_NAME: &str = "kanso-switch2.zip";
/// The checksum file the Companion reads (`registry.rs`, `release_checksum`).
pub const SUMS_NAME: &str = "SHA256SUMS";
/// Each build output and where it goes on the card, in archive order.
const PARTS: [(&str, &str); 2] =
    [("kanso.nro", "switch/kanso/kanso.nro"), ("kanso-loader.nro", "switch/kanso/kanso-loader.nro")];

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let build_dir = match args {
        [] => root.join("build"),
        [flag, dir] if flag == "--build-dir" => PathBuf::from(dir),
        _ => return Err(String::from("usage: cargo run -p xtask -- kanso-release [--build-dir <dir>]")),
    };
    let mut parts = Vec::new();
    for (file, entry) in PARTS {
        let path = build_dir.join(file);
        let bytes = fs::read(&path)
            .map_err(|e| format!("{}: {e} (build it first with scripts/build-switch2.sh)", path.display()))?;
        parts.push((entry, bytes));
    }
    let version = common_version(&parts)?;
    let archive = pack(&parts)?;
    let archive_path = build_dir.join(ARCHIVE_NAME);
    let sums_path = build_dir.join(SUMS_NAME);
    fs::write(&archive_path, &archive).map_err(|e| format!("{}: {e}", archive_path.display()))?;
    fs::write(&sums_path, sums_line(&archive)).map_err(|e| format!("{}: {e}", sums_path.display()))?;

    println!("kanso-release: Kanso {version}, menu and loader packed.");
    println!("  {} ({} bytes)", archive_path.display(), archive.len());
    println!("  {}", sums_path.display());
    println!("Upload both to the release, for example:");
    println!("  gh release upload v{version} {} {} --clobber", archive_path.display(), sums_path.display());
    Ok(())
}

/// The NACP version that every part carries. A menu and a loader of different versions are refused: the
/// Companion counts such a pair as outdated and would offer the same release again and again.
fn common_version(parts: &[(&str, Vec<u8>)]) -> Result<String, String> {
    let mut version: Option<(&str, String)> = None;
    for (entry, bytes) in parts {
        let ver = nro_version(bytes).ok_or_else(|| format!("{entry}: no NACP version in the NRO"))?;
        match &version {
            Some((first, v)) if *v != ver => {
                return Err(format!(
                    "{first} has version {v} but {entry} has {ver}; set the same version for both in scripts/build-switch2.sh"
                ));
            }
            Some(_) => {}
            None => version = Some((entry, ver)),
        }
    }
    version.map(|(_, v)| v).ok_or_else(|| String::from("nothing to pack"))
}

/// The display version from an NRO's `ASET` → NACP block.
fn nro_version(nro: &[u8]) -> Option<String> {
    let u32_at = |off: usize| Some(u32::from_le_bytes(nro.get(off..off + 4)?.try_into().ok()?));
    let u64_at = |off: usize| Some(u64::from_le_bytes(nro.get(off..off + 8)?.try_into().ok()?));
    if nro.get(0x10..0x14)? != b"NRO0" {
        return None;
    }
    let aset = usize::try_from(u32_at(0x18)?).ok()?;
    if nro.get(aset..aset + 4)? != b"ASET" {
        return None;
    }
    let nacp_off = aset.checked_add(usize::try_from(u64_at(aset + 0x18)?).ok()?)?;
    if u64_at(aset + 0x20)? < 0x3080 {
        return None;
    }
    // The display version: 16 bytes at 0x3060 of the NACP, NUL-terminated.
    let field = nro.get(nacp_off.checked_add(0x3060)?..nacp_off.checked_add(0x3070)?)?;
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let version = std::str::from_utf8(&field[..end]).ok()?.trim();
    (!version.is_empty()).then(|| version.to_string())
}

/// The archive of the parts. The same build gives the same archive and checksum.
fn pack(parts: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let entries: Vec<(&str, &[u8])> = parts.iter().map(|(entry, bytes)| (*entry, bytes.as_slice())).collect();
    stored_zip(&entries).map_err(|e| format!("{ARCHIVE_NAME}: {e}"))
}

fn sums_line(archive: &[u8]) -> String {
    format!("{}  {ARCHIVE_NAME}\n", sha256_hex(archive))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::read_stored_zip;

    fn nro(version: &str) -> Vec<u8> {
        let (aset, nacp_rel, nacp_len) = (0x100usize, 0x38usize, 0x4000usize);
        let mut data = vec![0u8; aset + nacp_rel + nacp_len];
        data[0x10..0x14].copy_from_slice(b"NRO0");
        data[0x18..0x1C].copy_from_slice(&(aset as u32).to_le_bytes());
        data[aset..aset + 4].copy_from_slice(b"ASET");
        data[aset + 0x18..aset + 0x20].copy_from_slice(&(nacp_rel as u64).to_le_bytes());
        data[aset + 0x20..aset + 0x28].copy_from_slice(&(nacp_len as u64).to_le_bytes());
        let ver_off = aset + nacp_rel + 0x3060;
        data[ver_off..ver_off + version.len()].copy_from_slice(version.as_bytes());
        data
    }

    fn temp_build(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("xtask_kanso_release_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn packs_the_menu_and_the_loader_with_their_checksum() {
        let dir = temp_build("ok");
        fs::write(dir.join("kanso.nro"), nro("0.2.0")).unwrap();
        fs::write(dir.join("kanso-loader.nro"), nro("0.2.0")).unwrap();
        run(Path::new("/unused"), &[String::from("--build-dir"), dir.display().to_string()]).unwrap();

        let archive = fs::read(dir.join(ARCHIVE_NAME)).unwrap();
        let entries = read_stored_zip(&archive);
        let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["switch/kanso/kanso.nro", "switch/kanso/kanso-loader.nro"]);
        assert_eq!(entries[1].1, nro("0.2.0"));

        let sums = fs::read_to_string(dir.join(SUMS_NAME)).unwrap();
        assert_eq!(sums, format!("{}  kanso-switch2.zip\n", sha256_hex(&archive)));
        // The same build packs to the same bytes.
        run(Path::new("/unused"), &[String::from("--build-dir"), dir.display().to_string()]).unwrap();
        assert_eq!(fs::read(dir.join(ARCHIVE_NAME)).unwrap(), archive);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_a_loader_of_another_version_or_a_missing_one() {
        let dir = temp_build("mismatch");
        let args = [String::from("--build-dir"), dir.display().to_string()];
        fs::write(dir.join("kanso.nro"), nro("0.2.0")).unwrap();
        let missing = run(Path::new("/unused"), &args).unwrap_err();
        assert!(missing.contains("kanso-loader.nro"), "{missing}");

        fs::write(dir.join("kanso-loader.nro"), nro("0.1.1")).unwrap();
        let err = run(Path::new("/unused"), &args).unwrap_err();
        assert!(err.contains("0.2.0") && err.contains("0.1.1"), "{err}");
        assert!(!dir.join(ARCHIVE_NAME).exists());

        fs::write(dir.join("kanso-loader.nro"), b"not an nro").unwrap();
        assert!(run(Path::new("/unused"), &args).unwrap_err().contains("no NACP version"));
        let _ = fs::remove_dir_all(&dir);
    }
}
