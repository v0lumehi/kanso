//! The `nxb` shader translator from the GitHub releases of nxkit.
//!
//! A release has the asset `nxb-TAG-PLATFORM.zip`, the file `SHA256SUMS` and the file `SHA256SUMS.sig`.
//! `SHA256SUMS` lists the SHA-256 of the zip and of each program inside it. `SHA256SUMS.sig` is the base64 of the
//! 64-byte Ed25519 signature of the exact bytes of `SHA256SUMS` (nxkit `tools/release-sign.py`). The Companion
//! accepts a release only when the signature matches the public key below and every checksum matches.
//!
//! The release goes to `<local data dir>/Kanso/nxb/<platform>/<tag>/`, and `installed.json` in the platform folder
//! names the version in use. Only one version is kept.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::registry::{fetch_newest_release, normalize_version, release_check_agent, sha256_of};
use crate::updater::is_newer_version;

/// The GitHub repository that publishes nxb.
pub const NXKIT_REPO: &str = "v0lumehi/nxkit";

/// The public half of the key that signs `SHA256SUMS` of each nxkit release (nxkit `release-signing.pub`).
pub const NXKIT_RELEASE_KEY: &str = "9FKs7HGStVtytRbhJN38vwPyBmXjWs70Mn1hqKrug7M=";

const SUMS_NAME: &str = "SHA256SUMS";
const SIG_NAME: &str = "SHA256SUMS.sig";
const INSTALLED_NAME: &str = "installed.json";
/// The two programs of a release. nxb starts nxkit-host from its own folder.
const PROGRAMS: [&str; 2] = ["nxb", "nxkit-host"];

/// A newer nxb release on GitHub that has an asset for this platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NxbRelease {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub zip_url: String,
    pub sums_url: String,
    pub sig_url: String,
}

/// What the newest nxkit release offers this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NxbReleaseStatus {
    Available(NxbRelease),
    /// The newest release has no nxb for this platform.
    NoBuildForPlatform {
        version: String,
        platform: String,
    },
    /// The newest release has an asset for this platform but no `SHA256SUMS` or no signature, so it is not used.
    Unsigned {
        version: String,
    },
}

/// The downloaded release that the Companion uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledNxb {
    pub version: String,
    pub tag: String,
    pub nxb: PathBuf,
}

/// The platform part of an nxb release asset name, such as `macos-arm64`.
pub fn platform_suffix() -> String {
    platform_suffix_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn platform_suffix_for(os: &str, arch: &str) -> String {
    let arch = match arch {
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}")
}

fn exe_name(program: &str) -> String {
    if cfg!(windows) { format!("{program}.exe") } else { program.to_string() }
}

/// The folder that holds the downloaded nxb for this platform.
pub fn default_release_root() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Kanso").join("nxb").join(platform_suffix())
}

/// Reads the release from a GitHub tag and its assets (name, download URL).
pub fn release_from_assets(tag: &str, assets: &[(String, String)], platform: &str) -> Option<NxbReleaseStatus> {
    if tag.is_empty() {
        return None;
    }
    let version = normalize_version(tag).to_string();
    let asset_name = format!("nxb-{tag}-{platform}.zip");
    let url_of = |name: &str| assets.iter().find(|(n, _)| n == name).map(|(_, u)| u.clone());
    let Some(zip_url) = url_of(&asset_name) else {
        return Some(NxbReleaseStatus::NoBuildForPlatform { version, platform: platform.to_string() });
    };
    let (Some(sums_url), Some(sig_url)) = (url_of(SUMS_NAME), url_of(SIG_NAME)) else {
        return Some(NxbReleaseStatus::Unsigned { version });
    };
    Some(NxbReleaseStatus::Available(NxbRelease {
        version,
        tag: tag.to_string(),
        asset_name,
        zip_url,
        sums_url,
        sig_url,
    }))
}

/// Asks GitHub for the newest nxkit release. `None` when GitHub cannot be reached or nxkit has no release.
pub fn check_latest_nxb_release() -> Option<NxbReleaseStatus> {
    let (tag, assets) = fetch_newest_release(&release_check_agent(), NXKIT_REPO)?;
    release_from_assets(&tag, &assets, &platform_suffix())
}

/// The release to offer: the newest one when nothing is downloaded yet or when it is newer than the download.
pub fn release_to_offer<'a>(installed: Option<&str>, latest: &'a NxbReleaseStatus) -> Option<&'a NxbRelease> {
    let NxbReleaseStatus::Available(rel) = latest else {
        return None;
    };
    match installed {
        None => Some(rel),
        Some(cur) if is_newer_version(cur, &rel.version) => Some(rel),
        Some(_) => None,
    }
}

/// The downloaded release in `root`, if its nxb is still there.
pub fn installed_release(root: &Path) -> Option<InstalledNxb> {
    let raw = fs::read_to_string(root.join(INSTALLED_NAME)).ok()?;
    let rec: InstalledNxb = serde_json::from_str(&raw).ok()?;
    rec.nxb.is_file().then_some(rec)
}

/// Checks that `sig_b64` is the Ed25519 signature of `sums` by the key `key_b64` (both base64, as nxkit writes them).
pub fn verify_sums_signature(sums: &[u8], sig_b64: &str, key_b64: &str) -> Result<(), String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let key_bytes: [u8; 32] = b64
        .decode(key_b64.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| String::from("The nxkit release key is not 32 bytes of base64"))?;
    let sig_bytes: [u8; 64] = b64
        .decode(sig_b64.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| format!("{SIG_NAME} is not 64 bytes of base64"))?;
    let key = ed25519_dalek::VerifyingKey::from_bytes(&key_bytes)
        .map_err(|e| format!("The nxkit release key is not valid: {e}"))?;
    let sig = ed25519_dalek::Signature::from_bytes(&sig_bytes);
    key.verify_strict(sums, &sig)
        .map_err(|_| format!("{SIG_NAME} does not match {SUMS_NAME} and the nxkit release key"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Checks the SHA-256 of `data` against the value that `SHA256SUMS` lists for `name`.
pub fn check_sha256(sums: &str, name: &str, data: &[u8]) -> Result<(), String> {
    let want = sha256_of(sums, name).ok_or_else(|| format!("{SUMS_NAME} has no checksum for {name}"))?;
    let have = hex(&Sha256::digest(data));
    if have == want { Ok(()) } else { Err(format!("Checksum of {name} is {have}, {SUMS_NAME} says {want}")) }
}

/// Unpacks a checked release zip into `root/<tag>/` and records it in `root/installed.json`.
///
/// Every file of the zip must lie in the folder `nxb-TAG-PLATFORM/`. The programs must be listed in `SHA256SUMS`
/// and match it, and so must every other file that `SHA256SUMS` lists. Other versions in `root` are removed.
pub fn unpack_release(
    zip_bytes: &[u8],
    sums: &str,
    tag: &str,
    asset_name: &str,
    root: &Path,
) -> Result<InstalledNxb, String> {
    let top = asset_name.strip_suffix(".zip").unwrap_or(asset_name);
    let mut zip =
        zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).map_err(|e| format!("{asset_name} is not a zip: {e}"))?;
    fs::create_dir_all(root).map_err(|e| format!("Create {}: {e}", root.display()))?;
    let staging = root.join(format!("{tag}.partial"));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| format!("Create {}: {e}", staging.display()))?;

    let res = (|| {
        let mut seen = Vec::new();
        for i in 0..zip.len() {
            let mut ent = zip.by_index(i).map_err(|e| format!("Read {asset_name}: {e}"))?;
            if ent.is_dir() {
                continue;
            }
            let rel = ent.enclosed_name().ok_or_else(|| format!("{asset_name} has an unsafe path: {}", ent.name()))?;
            let inner = rel
                .strip_prefix(top)
                .map_err(|_| format!("{asset_name} has a file outside {top}/: {}", ent.name()))?
                .to_path_buf();
            let inner_name = inner.to_string_lossy().replace('\\', "/");
            if inner_name.is_empty() || inner_name.contains('/') {
                return Err(format!("{asset_name} has an unexpected file: {}", ent.name()));
            }
            let mut data = Vec::new();
            ent.read_to_end(&mut data).map_err(|e| format!("Read {}: {e}", ent.name()))?;
            let listed = format!("{top}/{inner_name}");
            let is_program = PROGRAMS.iter().any(|p| exe_name(p) == inner_name);
            if is_program || sha256_of(sums, &listed).is_some() {
                check_sha256(sums, &listed, &data)?;
            }
            let out = staging.join(&inner_name);
            let mut f = fs::File::create(&out).map_err(|e| format!("Write {}: {e}", out.display()))?;
            f.write_all(&data).map_err(|e| format!("Write {}: {e}", out.display()))?;
            drop(f);
            if is_program {
                make_executable(&out)?;
            }
            seen.push(inner_name);
        }
        let nxb_name = exe_name("nxb");
        if !seen.contains(&nxb_name) {
            return Err(format!("{asset_name} has no {nxb_name}"));
        }
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }

    let dest = root.join(tag);
    let _ = fs::remove_dir_all(&dest);
    fs::rename(&staging, &dest).map_err(|e| format!("Move {} to {}: {e}", staging.display(), dest.display()))?;
    let rec = InstalledNxb {
        version: normalize_version(tag).to_string(),
        tag: tag.to_string(),
        nxb: dest.join(exe_name("nxb")),
    };
    let json = serde_json::to_string_pretty(&rec).map_err(|e| format!("Encode {INSTALLED_NAME}: {e}"))?;
    fs::write(root.join(INSTALLED_NAME), json).map_err(|e| format!("Write {INSTALLED_NAME}: {e}"))?;
    remove_other_versions(root, tag);
    Ok(rec)
}

fn remove_other_versions(root: &Path, keep: &str) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() && p.file_name().and_then(|n| n.to_str()) != Some(keep) {
            let _ = fs::remove_dir_all(&p);
        }
    }
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| format!("chmod {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn download(
    agent: &ureq::Agent,
    url: &str,
    cap: u64,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<Vec<u8>, String> {
    let resp = agent
        .get(url)
        .set("User-Agent", &format!("KansoCompanion/{}", crate::updater::COMPANION_VERSION))
        .call()
        .map_err(|e| format!("Download {url} failed: {e}"))?;
    let total = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let mut reader = resp.into_reader().take(cap + 1);
    let mut out = Vec::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Download {url} failed: {e}"))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        on_progress(out.len() as u64, total);
    }
    if out.len() as u64 > cap {
        return Err(format!("Download {url} is larger than {cap} bytes"));
    }
    Ok(out)
}

/// Downloads a release, checks the signature and the checksums, and unpacks it into `root`.
pub fn install_nxb_release(
    rel: &NxbRelease,
    root: &Path,
    on_progress: impl FnMut(u64, u64),
) -> Result<InstalledNxb, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .build();
    let sums = download(&agent, &rel.sums_url, 64 * 1024, |_, _| {})?;
    let sig = download(&agent, &rel.sig_url, 4 * 1024, |_, _| {})?;
    let sig = String::from_utf8(sig).map_err(|_| format!("{SIG_NAME} is not text"))?;
    verify_sums_signature(&sums, &sig, NXKIT_RELEASE_KEY)?;
    let sums = String::from_utf8(sums).map_err(|_| format!("{SUMS_NAME} is not text"))?;
    sha256_of(&sums, &rel.asset_name).ok_or_else(|| format!("{SUMS_NAME} has no checksum for {}", rel.asset_name))?;
    let zip = download(&agent, &rel.zip_url, 512 * 1024 * 1024, on_progress)?;
    check_sha256(&sums, &rel.asset_name, &zip)?;
    unpack_release(&zip, &sums, &rel.tag, &rel.asset_name, root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::Signer;

    fn temp_root(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("kanso-nxb-{name}-{nanos}"))
    }

    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn sums_for(files: &[(&str, &[u8])]) -> String {
        files.iter().map(|(n, d)| format!("{}  {n}\n", hex(&Sha256::digest(d)))).collect()
    }

    const TOP: &str = "nxb-v0.19.0-macos-arm64";
    const ASSET: &str = "nxb-v0.19.0-macos-arm64.zip";

    fn release_files() -> Vec<(String, Vec<u8>)> {
        vec![
            (format!("{TOP}/{}", exe_name("nxb")), b"nxb program".to_vec()),
            (format!("{TOP}/{}", exe_name("nxkit-host")), b"host program".to_vec()),
            (format!("{TOP}/MANIFEST.json"), b"{\"format\": 1}".to_vec()),
            (format!("{TOP}/LICENSE"), b"MIT".to_vec()),
        ]
    }

    fn as_refs(files: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8])> {
        files.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect()
    }

    #[test]
    fn the_pinned_key_accepts_the_signature_of_nxkit_v0_18_1() {
        let sums = "b132f913719e660a88bc1ed79aeffa8bba536f3b65751ad146db735c1203be47  nxb-v0.18.1-macos-arm64.zip\n\
0b387b7abf5c4b6e78b6a3d3720ff5c9f6b1400c5639b9974bd871c20120959f  nxb-v0.18.1-macos-arm64/nxb\n\
b6ca4c8e9a56f6564652b09dfb1818bb484c1e4fc2cc72372b01930e679875b5  nxb-v0.18.1-macos-arm64/nxkit-host\n\
971735e48ec67c84dc2fb5bc290fedb8b6ba56d96d0df983bbbea781c0406024  nxb-v0.18.1-macos-arm64/MANIFEST.json\n";
        let sig = "pZbDi+EokTpzwzbkKbHr9YXBBty4mXC8Uvl6h9Z8rEAFvbyf9bvNDRFunUiLsPCRit9x75ejYej8o79I8RWjAg==\n";
        verify_sums_signature(sums.as_bytes(), sig, NXKIT_RELEASE_KEY).unwrap();
        let changed = sums.replacen("b132", "b133", 1);
        assert!(verify_sums_signature(changed.as_bytes(), sig, NXKIT_RELEASE_KEY).is_err());
        assert_eq!(
            sha256_of(sums, "nxb-v0.18.1-macos-arm64/nxb").as_deref(),
            Some("0b387b7abf5c4b6e78b6a3d3720ff5c9f6b1400c5639b9974bd871c20120959f")
        );
    }

    #[test]
    fn a_signature_by_another_key_is_refused() {
        let other = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let sums = b"00  x\n";
        let sig = base64::engine::general_purpose::STANDARD.encode(other.sign(sums).to_bytes());
        let other_pub = base64::engine::general_purpose::STANDARD.encode(other.verifying_key().to_bytes());
        verify_sums_signature(sums, &sig, &other_pub).unwrap();
        assert!(verify_sums_signature(sums, &sig, NXKIT_RELEASE_KEY).is_err());
        assert!(verify_sums_signature(sums, "not base64", &other_pub).is_err());
    }

    #[test]
    fn checksums_are_read_from_both_line_forms_and_compared() {
        let data = b"hello";
        let digest = hex(&Sha256::digest(data));
        let sums = format!("{digest}  a.zip\n{digest} *dir/b\n");
        check_sha256(&sums, "a.zip", data).unwrap();
        check_sha256(&sums, "dir/b", data).unwrap();
        assert!(check_sha256(&sums, "a.zip", b"hellO").is_err());
        assert!(check_sha256(&sums, "missing", data).is_err());
        assert_eq!(sha256_of("zz  a.zip\n", "a.zip"), None);
    }

    #[test]
    fn a_checked_release_is_unpacked_executable_and_recorded() {
        let root = temp_root("unpack");
        let files = release_files();
        let zip = make_zip(&as_refs(&files));
        let listed: Vec<_> = files.iter().filter(|(n, _)| !n.ends_with("LICENSE")).cloned().collect();
        let sums = sums_for(&as_refs(&listed));
        fs::create_dir_all(root.join("v0.18.1")).unwrap();

        let rec = unpack_release(&zip, &sums, "v0.19.0", ASSET, &root).unwrap();
        assert_eq!(rec.version, "0.19.0");
        assert_eq!(fs::read(&rec.nxb).unwrap(), b"nxb program");
        assert!(root.join("v0.19.0/LICENSE").is_file());
        assert!(!root.join("v0.18.1").exists(), "the old version is removed");
        assert_eq!(installed_release(&root), Some(rec.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in ["nxb", "nxkit-host"] {
                let mode = fs::metadata(root.join("v0.19.0").join(p)).unwrap().permissions().mode();
                assert_eq!(mode & 0o111, 0o111, "{p} must be executable");
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_program_with_a_wrong_checksum_is_not_installed() {
        let root = temp_root("badsum");
        let files = release_files();
        let zip = make_zip(&as_refs(&files));
        let mut tampered = files.clone();
        tampered[1].1 = b"other host".to_vec();
        let sums = sums_for(&as_refs(&tampered));
        let err = unpack_release(&zip, &sums, "v0.19.0", ASSET, &root).unwrap_err();
        assert!(err.contains("nxkit-host"), "{err}");
        assert_eq!(installed_release(&root), None);
        assert!(!root.join("v0.19.0").exists());

        let unlisted = sums_for(&as_refs(&files[2..]));
        assert!(unpack_release(&zip, &unlisted, "v0.19.0", ASSET, &root).is_err(), "programs must be listed");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn files_outside_the_release_folder_are_refused() {
        let root = temp_root("outside");
        let files = vec![(format!("{TOP}/nxb"), b"x".to_vec()), (String::from("elsewhere/nxb"), b"y".to_vec())];
        let zip = make_zip(&as_refs(&files));
        let sums = sums_for(&as_refs(&files));
        assert!(unpack_release(&zip, &sums, "v0.19.0", ASSET, &root).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn release_assets_map_to_the_platform_or_say_why_not() {
        let assets = vec![
            (String::from(ASSET), String::from("https://example.invalid/zip")),
            (String::from("SHA256SUMS"), String::from("https://example.invalid/sums")),
            (String::from("SHA256SUMS.sig"), String::from("https://example.invalid/sig")),
        ];
        let Some(NxbReleaseStatus::Available(rel)) = release_from_assets("v0.19.0", &assets, "macos-arm64") else {
            panic!("the macOS arm64 asset must be found");
        };
        assert_eq!((rel.version.as_str(), rel.zip_url.as_str()), ("0.19.0", "https://example.invalid/zip"));
        assert_eq!(
            release_from_assets("v0.19.0", &assets, "windows-x86_64"),
            Some(NxbReleaseStatus::NoBuildForPlatform {
                version: String::from("0.19.0"),
                platform: String::from("windows-x86_64")
            })
        );
        assert_eq!(
            release_from_assets("v0.19.0", &assets[..1], "macos-arm64"),
            Some(NxbReleaseStatus::Unsigned { version: String::from("0.19.0") })
        );
        assert_eq!(release_from_assets("", &assets, "macos-arm64"), None);
        assert_eq!(platform_suffix_for("macos", "aarch64"), "macos-arm64");
        assert_eq!(platform_suffix_for("linux", "x86_64"), "linux-x86_64");
    }

    #[test]
    fn a_release_is_offered_only_when_it_is_newer_than_the_download() {
        let rel = NxbRelease {
            version: String::from("0.18.2"),
            tag: String::from("v0.18.2"),
            asset_name: String::new(),
            zip_url: String::new(),
            sums_url: String::new(),
            sig_url: String::new(),
        };
        let latest = NxbReleaseStatus::Available(rel.clone());
        assert_eq!(release_to_offer(None, &latest), Some(&rel));
        assert_eq!(release_to_offer(Some("0.18.1"), &latest), Some(&rel));
        assert_eq!(release_to_offer(Some("0.18.2"), &latest), None);
        assert_eq!(release_to_offer(Some("0.19.0"), &latest), None);
        let none = NxbReleaseStatus::NoBuildForPlatform { version: String::from("0.18.2"), platform: String::new() };
        assert_eq!(release_to_offer(None, &none), None);
    }

    #[test]
    fn an_nxb_only_release_unpacks_without_nxkit_host() {
        let root = temp_root("nxb-only");
        let top = "nxb-v0.18.2-linux-x86_64";
        let asset = "nxb-v0.18.2-linux-x86_64.zip";
        let bin = exe_name("nxb");
        let files = vec![
            (format!("{top}/{bin}"), b"nxb cli".to_vec()),
            (format!("{top}/MANIFEST.json"), b"{\"format\": 1}".to_vec()),
            (format!("{top}/LICENSE"), b"MIT".to_vec()),
            (format!("{top}/THIRD_PARTY.md"), b"third party".to_vec()),
        ];
        let zip = make_zip(&as_refs(&files));
        let sums = sums_for(&as_refs(&files[..2]));

        let rec = unpack_release(&zip, &sums, "v0.18.2", asset, &root).unwrap();
        assert_eq!(rec.version, "0.18.2");
        assert_eq!(fs::read(&rec.nxb).unwrap(), b"nxb cli");
        assert_eq!(installed_release(&root), Some(rec));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(root.join("v0.18.2").join(&bin)).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "nxb must be executable");
        }
        let _ = fs::remove_dir_all(&root);
    }
}
