use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::classifier::{canonical_base_tid, extract_title_id};
use crate::storage::{SdCardBackend, StorageBackend, UsbMtpBackend};

use super::catalog::{clean_cover_title, match_catalog, slugify};
use super::nintendo::CoverLookupCache;
use super::scan::{infer_platform_from_filename, scan_library_on_backend, DiscoveredGame};
use super::{default_http_agent, sync_single_game, CoverSyncOptions, CoverSyncReport};

#[derive(Clone, Debug)]
pub struct CoverQuery {
    pub query: String,
    pub platform: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NroDeployReport {
    pub bytes_written: usize,
    pub sha256_prefix16: String,
    pub synced_default_hbmenu: bool,
    pub warning: Option<String>,
}

/// Deploys `kanso.nro` onto an SD card or USB MTP target, honoring `/kanso/.default_launcher`.
pub fn deploy_kanso_nro(
    backend: &mut dyn StorageBackend,
    nro_path: &Path,
) -> Result<NroDeployReport, String> {
    let nro_data =
        std::fs::read(nro_path).map_err(|e| format!("Read {}: {e}", nro_path.display()))?;
    let digest = Sha256::digest(&nro_data);
    let sha256_prefix16 = format!("{:x}", digest).chars().take(16).collect::<String>();

    backend.mkdir_all("/switch/kanso")?;
    backend.write_file_bytes("/switch/kanso/kanso.nro", &nro_data)?;

    let mut synced_default_hbmenu = false;
    let mut warning = None;
    if backend.exists("/kanso/.default_launcher") {
        if backend.is_usb() {
            if !backend.exists("/hbmenu.nro") {
                warning = Some(String::from(
                    "/hbmenu.nro is missing on SD root (NS2xUSBDirect MTP blocks creating /hbmenu.nro). \
                     Copy /switch/kanso/kanso.nro -> /hbmenu.nro or launch Kanso once to restore it.",
                ));
            }
        } else {
            backend.write_file_bytes("/hbmenu.nro", &nro_data)?;
            synced_default_hbmenu = true;
        }
    }

    Ok(NroDeployReport {
        bytes_written: nro_data.len(),
        sha256_prefix16,
        synced_default_hbmenu,
        warning,
    })
}

/// Shared CLI pipeline used by `kanso-sync-covers`: resolves positional/--games queries,
/// scans SD/USB libraries if requested, writes `--out` cache, deploys covers & optional `kanso.nro`.
pub fn run_cover_cli_pipeline(
    queries: &[CoverQuery],
    sd_path: Option<&Path>,
    usb: bool,
    nro_path: Option<&Path>,
    opts: &CoverSyncOptions,
    mut on_log: impl FnMut(&str),
) -> Result<CoverSyncReport, String> {
    let mut discovered: Vec<DiscoveredGame> = Vec::new();
    for q in queries {
        let plat = q
            .platform
            .clone()
            .or_else(|| infer_platform_from_filename(&q.query).map(str::to_string));
        discovered.push(DiscoveredGame {
            title_id: extract_title_id(&q.query).map(|t| canonical_base_tid(&t)),
            clean_title: clean_cover_title(&q.query),
            raw_query: q.query.clone(),
            rom_system: plat.filter(|p| p != "switch"),
            embedded_icon: None,
            disc_id: None,
            disc_title: None,
        });
    }

    let mut sd_backend = match sd_path {
        Some(p) => Some(SdCardBackend::open(p)?),
        None => None,
    };
    let mut usb_backend = if usb {
        Some(UsbMtpBackend::open()?)
    } else {
        None
    };

    if let Some(ref mut sd) = sd_backend {
        discovered.extend(scan_library_on_backend(sd));
    }
    if let Some(ref mut mtp) = usb_backend {
        discovered.extend(scan_library_on_backend(mtp));
    }

    let mut seen: HashSet<(String, Option<String>)> = HashSet::new();
    discovered.retain(|g| {
        let s = slugify(&g.clean_title);
        let key = if s.is_empty() {
            g.raw_query.to_ascii_lowercase()
        } else {
            s
        };
        seen.insert((key, g.rom_system.clone()))
    });

    if !opts.dry_run {
        if let Some(ref out_dir) = opts.out_dir {
            std::fs::create_dir_all(out_dir)
                .map_err(|e| format!("Mkdir {}: {e}", out_dir.display()))?;
        }
    }

    let agent = default_http_agent();
    let mut cache = CoverLookupCache::default();
    if opts.online_search {
        let tids: Vec<String> = discovered
            .iter()
            .filter_map(|g| {
                g.title_id
                    .clone()
                    .or_else(|| match_catalog(&g.raw_query, None).and_then(|e| e.title_id))
            })
            .collect();
        if !tids.is_empty() {
            cache.prefetch_nintendo_eu(&agent, &tids);
        }
    }

    let mut report = CoverSyncReport {
        scanned: discovered.len(),
        ..CoverSyncReport::default()
    };
    let mut out_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();

    for game in &discovered {
        match sync_single_game(None, game, opts, &mut cache, &agent, &mut out_files, &mut on_log)
        {
            Ok(true) => report.synced += 1,
            Ok(false) => {
                if !opts.dry_run {
                    on_log(&format!(
                        "WARN no cover found for {} ({})",
                        game.clean_title,
                        game.rom_system.as_deref().unwrap_or("unknown")
                    ));
                }
                report.failed += 1;
            }
            Err(e) => {
                on_log(&format!("WARN failed {}: {e}", game.clean_title));
                report.failed += 1;
            }
        }
    }

    if opts.dry_run {
        return Ok(report);
    }

    if let Some(ref mut sd) = sd_backend {
        sd.mkdir_all("/kanso/covers")?;
        for (fname, data) in &out_files {
            sd.write_file_bytes(&format!("/kanso/covers/{fname}"), data)?;
            on_log(&format!(
                "SD Copied {}/kanso/covers/{fname} ({} bytes)",
                sd.root_path().display(),
                data.len()
            ));
        }
        if let Some(nro) = nro_path {
            let dep = deploy_kanso_nro(sd, nro)?;
            on_log(&format!(
                "SD Copied {}/switch/kanso/kanso.nro ({} bytes)",
                sd.root_path().display(),
                dep.bytes_written
            ));
            if dep.synced_default_hbmenu {
                on_log(&format!(
                    "SD Copied {}/hbmenu.nro (default launcher synced)",
                    sd.root_path().display()
                ));
            }
        }
    }

    if let Some(ref mut mtp) = usb_backend {
        mtp.mkdir_all("/kanso/covers")?;
        for (fname, data) in &out_files {
            mtp.write_file_bytes(&format!("/kanso/covers/{fname}"), data)?;
            on_log(&format!(
                "USB Uploaded /kanso/covers/{fname} ({} bytes)",
                data.len()
            ));
        }
        if let Some(nro) = nro_path {
            let dep = deploy_kanso_nro(mtp, nro)?;
            on_log(&format!(
                "USB Uploaded /switch/kanso/kanso.nro ({} bytes, sha256={})",
                dep.bytes_written, dep.sha256_prefix16
            ));
            if let Some(w) = dep.warning {
                on_log(&format!("WARN {w}"));
            } else if mtp.exists("/kanso/.default_launcher") {
                on_log(
                    "NOTE Default launcher is enabled; launch Kanso once from /switch/kanso/kanso.nro to auto-sync /hbmenu.nro.",
                );
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn cli_pipeline_dry_run_and_deploy_nro_work_on_sd_backend() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("kanso_cli_pipe_{nanos}"));
        std::fs::create_dir_all(dir.join("sd/kanso")).unwrap();
        std::fs::write(dir.join("sd/kanso/.default_launcher"), b"1\n").unwrap();
        std::fs::write(dir.join("kanso.nro"), b"FAKE_NRO").unwrap();

        let opts = CoverSyncOptions {
            dry_run: true,
            online_search: false,
            ..Default::default()
        };
        let mut logs = Vec::new();
        let queries = vec![CoverQuery {
            query: String::from("Super Mario Odyssey"),
            platform: None,
        }];
        let rep = run_cover_cli_pipeline(&queries, Some(&dir.join("sd")), false, None, &opts, |l| {
            logs.push(l.to_string())
        })
        .unwrap();
        assert_eq!(rep.scanned, 1);
        assert_eq!(rep.synced, 1);
        assert!(logs
            .iter()
            .any(|l| l.contains("[catalog]") && l.contains("0100000000010000.jpg")));

        let mut sd = SdCardBackend::open(dir.join("sd")).unwrap();
        let dep = deploy_kanso_nro(&mut sd, &dir.join("kanso.nro")).unwrap();
        assert!(dep.synced_default_hbmenu);
        assert_eq!(
            std::fs::read(dir.join("sd/switch/kanso/kanso.nro")).unwrap(),
            b"FAKE_NRO"
        );
        assert_eq!(
            std::fs::read(dir.join("sd/hbmenu.nro")).unwrap(),
            b"FAKE_NRO"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
