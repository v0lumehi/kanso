pub mod catalog;
pub mod cli;
pub mod community;
pub mod gamecube;
pub mod nintendo;
pub mod psp;
pub mod normalize;
pub mod providers;
pub mod scan;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use crate::classifier::{canonical_base_tid, extract_title_id, TransferItem};
use crate::installer::ProgressEvent;
use crate::storage::StorageBackend;

pub use catalog::{
    clean_cover_title, match_catalog, slugify, strip_edition_suffix, strip_version_tokens,
    CatalogEntry,
};
pub use cli::{deploy_kanso_nro, run_cover_cli_pipeline, CoverQuery, NroDeployReport};
pub use community::{libretro_repo_for, LIBRETRO_REPOS};
pub use nintendo::{CoverLookupCache, BROWSER_UA};
pub use normalize::{image_dims, normalize_cover_to_1080p_jpeg, normalize_cover_to_jpeg};
pub use scan::{infer_platform_from_filename, scan_library_on_backend, DiscoveredGame};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverSyncReport {
    pub scanned: usize,
    pub synced: usize,
    pub already_present: usize,
    pub failed: usize,
}

#[derive(Clone, Debug)]
pub struct CoverSyncOptions {
    pub width: u32,
    pub height: u32,
    pub force: bool,
    pub online_search: bool,
    pub dry_run: bool,
    pub sgdb_key: Option<String>,
    pub out_dir: Option<PathBuf>,
}

impl Default for CoverSyncOptions {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            force: false,
            online_search: true,
            dry_run: false,
            sgdb_key: std::env::var("SGDB_API_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            out_dir: None,
        }
    }
}

pub(crate) fn default_http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(15))
        .build()
}

#[cfg(test)]
pub(crate) fn catalog_urls_for_game(
    title_id: Option<&str>,
    clean_title: &str,
    rom_system: Option<&str>,
) -> Vec<String> {
    let mut cache = CoverLookupCache::default();
    let agent = default_http_agent();
    let mut urls = Vec::new();
    if let Some(entry) = match_catalog(clean_title, title_id) {
        let tid = title_id
            .map(canonical_base_tid)
            .or_else(|| entry.title_id.as_deref().map(canonical_base_tid));
        urls.extend(providers::resolve_catalog_entry_urls(
            &entry,
            tid.as_deref(),
            &mut cache,
            &agent,
            None,
            false,
        ));
    }
    if let Some(sys) = rom_system {
        if let Some(repo) = libretro_repo_for(sys) {
            let encoded =
                catalog::url_encode_component(&community::libretro_sanitize_title(clean_title));
            catalog::push_unique_url(
                &mut urls,
                format!("https://raw.githubusercontent.com/libretro-thumbnails/{repo}/master/Named_Boxarts/{encoded}.png"),
            );
        }
    }
    urls
}

fn cover_filenames(
    title_id: Option<&str>,
    clean_title: &str,
    extra_slugs: &[&str],
) -> (Option<String>, Option<String>, Vec<String>) {
    let base_name = title_id
        .map(canonical_base_tid)
        .map(|tid| format!("{tid}.jpg"));
    let raw_name = title_id.and_then(|raw| {
        let base = canonical_base_tid(raw);
        let low = raw.to_ascii_lowercase();
        (low != base).then(|| format!("{low}.jpg"))
    });
    let mut slug_names = Vec::new();
    for raw_s in [
        slugify(clean_title),
        slugify(&strip_edition_suffix(clean_title)),
    ]
    .into_iter()
    .chain(extra_slugs.iter().map(|s| slugify(s)))
    {
        if !raw_s.is_empty() {
            let fname = format!("{raw_s}.jpg");
            if !slug_names.contains(&fname) {
                slug_names.push(fname);
            }
        }
    }
    (base_name, raw_name, slug_names)
}

fn cover_destinations(
    title_id: Option<&str>,
    clean_title: &str,
) -> (Option<String>, Option<String>, Vec<String>) {
    let (base, raw, slugs) = cover_filenames(title_id, clean_title, &[]);
    (
        base.map(|f| format!("/kanso/covers/{f}")),
        raw.map(|f| format!("/kanso/covers/{f}")),
        slugs
            .into_iter()
            .map(|f| format!("/kanso/covers/{f}"))
            .collect(),
    )
}

pub fn cover_exists_for_game(
    backend: &mut dyn StorageBackend,
    title_id: Option<&str>,
    clean_title: &str,
) -> bool {
    let (base_dest, raw_dest, slug_dests) = cover_destinations(title_id, clean_title);
    base_dest.as_ref().is_some_and(|p| backend.exists(p))
        || raw_dest.as_ref().is_some_and(|p| backend.exists(p))
        || slug_dests.iter().any(|p| backend.exists(p))
}

fn fetch_and_normalize(
    agent: &ureq::Agent,
    urls: &[String],
    width: u32,
    height: u32,
) -> Option<(Vec<u8>, Option<(u32, u32)>, String)> {
    for url in urls {
        let Ok(resp) = agent.get(url).set("User-Agent", BROWSER_UA).call() else {
            continue;
        };
        let mut raw = Vec::new();
        if resp.into_reader().read_to_end(&mut raw).is_err() || raw.is_empty() {
            continue;
        }
        let dims = image_dims(&raw);
        if let Ok(jpeg) = normalize_cover_to_jpeg(&raw, width, height) {
            return Some((jpeg, dims, url.clone()));
        }
    }
    None
}

fn resolve_urls_for_entry(
    game: &DiscoveredGame,
    title_id: Option<&str>,
    opts: &CoverSyncOptions,
    cache: &mut CoverLookupCache,
    agent: &ureq::Agent,
) -> (Vec<String>, String) {
    let (clean_title, raw_query) = (game.clean_title.as_str(), game.raw_query.as_str());
    let rom_system = game.rom_system.as_deref();
    let catalog_hit =
        match_catalog(raw_query, title_id).or_else(|| match_catalog(clean_title, title_id));
    let effective_tid = title_id
        .map(canonical_base_tid)
        .or_else(|| {
            catalog_hit
                .as_ref()
                .and_then(|e| e.title_id.as_deref())
                .map(canonical_base_tid)
        })
        .or_else(|| extract_title_id(raw_query).map(|t| canonical_base_tid(&t)));

    if let Some(ref entry) = catalog_hit {
        let urls = providers::resolve_catalog_entry_urls(
            entry,
            effective_tid.as_deref(),
            cache,
            agent,
            opts.sgdb_key.as_deref(),
            opts.online_search,
        );
        return (urls, String::from("catalog"));
    }
    let slug = slugify(clean_title);
    // The disc says what the game is (ID, title); the file name is the last resort.
    match (rom_system, game.disc_id.as_deref()) {
        (Some("gamecube"), id) => {
            let disc = id.map(|id| (id, game.disc_title.as_deref().unwrap_or("")));
            return gamecube::resolve_gamecube_urls(cache, agent, clean_title, disc, opts.online_search);
        }
        (Some("psp"), _) => {
            let has_pic1 = game.embedded_icon.is_some();
            let disc_title = game.disc_title.as_deref();
            let sgdb = opts.sgdb_key.as_deref();
            return psp::resolve_psp_urls(agent, clean_title, disc_title, sgdb, has_pic1, opts.online_search);
        }
        _ => {}
    }
    let (urls, src_label) = providers::resolve_dynamic_urls(
        clean_title,
        &slug,
        effective_tid.as_deref(),
        rom_system,
        cache,
        agent,
        opts.sgdb_key.as_deref(),
        opts.online_search,
    );
    (urls, format!("dynamic:{src_label}"))
}

pub(crate) fn sync_single_game(
    backend: Option<&mut dyn StorageBackend>,
    game: &DiscoveredGame,
    opts: &CoverSyncOptions,
    cache: &mut CoverLookupCache,
    agent: &ureq::Agent,
    out_files: &mut BTreeMap<String, Vec<u8>>,
    mut log: impl FnMut(&str),
) -> Result<bool, String> {
    let cat_hit = match_catalog(&game.raw_query, game.title_id.as_deref())
        .or_else(|| match_catalog(&game.clean_title, game.title_id.as_deref()));
    let eff_tid = game.title_id.as_deref().map(canonical_base_tid).or_else(|| {
        cat_hit
            .as_ref()
            .and_then(|e| e.title_id.as_deref())
            .map(canonical_base_tid)
    });
    let display_title = cat_hit
        .as_ref()
        .and_then(|e| e.title.as_deref())
        .unwrap_or(&game.clean_title);
    let cat_slug = cat_hit.as_ref().map(|e| e.slug.as_str()).unwrap_or("");
    let q_slug = slugify(&clean_cover_title(&game.raw_query));
    let key = eff_tid.clone().unwrap_or_else(|| {
        if !cat_slug.is_empty() {
            cat_slug.to_string()
        } else {
            slugify(&game.clean_title)
        }
    });
    if key.is_empty() {
        return Ok(false);
    }

    if opts.dry_run {
        let (urls, mode_tag) = resolve_urls_for_entry(game, eff_tid.as_deref(), opts, cache, agent);
        let top = urls.first().map(|s| s.as_str()).unwrap_or("NONE");
        let plat = game.rom_system.as_deref().unwrap_or("auto");
        log(&format!(
            "[{mode_tag}] {display_title} (plat={plat} -> {key}.jpg): {top}"
        ));
        return Ok(!urls.is_empty());
    }

    let mut jpeg_data: Option<Vec<u8>> = out_files.get(&format!("{key}.jpg")).cloned();
    if jpeg_data.is_none() && !opts.force {
        if let Some(ref out_dir) = opts.out_dir {
            let primary_path = out_dir.join(format!("{key}.jpg"));
            if primary_path.is_file() {
                if let Ok(bytes) = std::fs::read(&primary_path) {
                    jpeg_data = Some(bytes);
                }
            }
        }
    }

    if jpeg_data.is_none() {
        let (urls, mode_tag) = resolve_urls_for_entry(game, eff_tid.as_deref(), opts, cache, agent);
        if let Some((bytes, src_dims, used_url)) =
            fetch_and_normalize(agent, &urls, opts.width, opts.height)
        {
            let dims_s = src_dims
                .map(|(w, h)| format!("{w}x{h}"))
                .unwrap_or_else(|| String::from("unknown"));
            log(&format!(
                "Downloaded [{mode_tag}] {display_title} ({key}) {dims_s} -> {}x{} [{used_url}]",
                opts.width, opts.height
            ));
            jpeg_data = Some(bytes);
        } else if let Some(icon) = game.embedded_icon.as_deref() {
            if let Ok(bytes) = normalize_cover_to_jpeg(icon, opts.width, opts.height) {
                log(&format!(
                    "Normalized [embedded-icon] {display_title} ({key}) -> {}x{}",
                    opts.width, opts.height
                ));
                jpeg_data = Some(bytes);
            }
        }
    }

    let Some(jpeg) = jpeg_data else {
        return Ok(false);
    };

    let (base_name, raw_name, slug_names) = cover_filenames(
        eff_tid.as_deref().or(game.title_id.as_deref()),
        &game.clean_title,
        &[cat_slug, &q_slug],
    );

    let mut target_names = Vec::new();
    for name in base_name.into_iter().chain(raw_name).chain(slug_names) {
        if !target_names.contains(&name) {
            target_names.push(name);
        }
    }

    if let Some(ref out_dir) = opts.out_dir {
        std::fs::create_dir_all(out_dir)
            .map_err(|e| format!("Mkdir {}: {e}", out_dir.display()))?;
        for fname in &target_names {
            let p = out_dir.join(fname);
            if opts.force || !p.exists() {
                std::fs::write(&p, &jpeg).map_err(|e| format!("Write {}: {e}", p.display()))?;
            }
        }
    }

    for fname in &target_names {
        out_files.entry(fname.clone()).or_insert_with(|| jpeg.clone());
    }

    if let Some(b) = backend {
        b.mkdir_all("/kanso/covers")?;
        for fname in &target_names {
            b.write_file_bytes(&format!("/kanso/covers/{fname}"), &jpeg)?;
        }
    }

    Ok(true)
}

pub fn sync_cover_for_game(
    backend: &mut dyn StorageBackend,
    title_id: Option<&str>,
    clean_title: &str,
    rom_system: Option<&str>,
    embedded_icon: Option<&[u8]>,
) -> Result<Option<String>, String> {
    let opts = CoverSyncOptions::default();
    if !opts.force && cover_exists_for_game(backend, title_id, clean_title) {
        return Ok(None);
    }
    let game = DiscoveredGame {
        title_id: title_id.map(canonical_base_tid),
        clean_title: clean_title.to_string(),
        raw_query: clean_title.to_string(),
        rom_system: rom_system.map(str::to_string),
        embedded_icon: embedded_icon.map(|b| b.to_vec()),
        disc_id: None,
        disc_title: None,
    };
    let mut cache = CoverLookupCache::default();
    let agent = default_http_agent();
    if opts.online_search {
        if let Some(tid) = game.title_id.as_ref() {
            cache.prefetch_nintendo_eu(&agent, std::slice::from_ref(tid));
        }
    }
    let mut out_files = BTreeMap::new();
    let synced = sync_single_game(
        Some(backend),
        &game,
        &opts,
        &mut cache,
        &agent,
        &mut out_files,
        |_| {},
    )?;
    if synced {
        let (base_dest, _, slug_dests) = cover_destinations(title_id, clean_title);
        Ok(base_dest.or_else(|| slug_dests.into_iter().next()))
    } else {
        Ok(None)
    }
}

pub fn sync_cover_for_item(
    backend: &mut dyn StorageBackend,
    item: &TransferItem,
) -> Result<Option<String>, String> {
    sync_cover_for_game(
        backend,
        item.title_id.as_deref(),
        &item.clean_title,
        item.rom_system.as_deref(),
        item.embedded_icon.as_deref(),
    )
}

/// Scans the connected Switch 2 / SD card library (`/games/*`, `/kanso/games`, `/roms/*`)
/// and syncs missing covers using all bundled and online sources.
pub fn sync_all_library_covers(
    backend: &mut dyn StorageBackend,
    on_progress: impl FnMut(ProgressEvent),
) -> Result<CoverSyncReport, String> {
    sync_all_library_covers_with_options(backend, &CoverSyncOptions::default(), on_progress, |_| {})
}

pub fn sync_all_library_covers_with_options(
    backend: &mut dyn StorageBackend,
    opts: &CoverSyncOptions,
    mut on_progress: impl FnMut(ProgressEvent),
    mut on_log: impl FnMut(&str),
) -> Result<CoverSyncReport, String> {
    let discovered = scan_library_on_backend(backend);
    let total = discovered.len();
    let mut report = CoverSyncReport {
        scanned: total,
        ..CoverSyncReport::default()
    };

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

    let mut out_files = BTreeMap::new();
    for (idx, game) in discovered.iter().enumerate() {
        on_progress(ProgressEvent {
            label: format!("Checking cover: {}", game.clean_title),
            bytes_done: idx as u64,
            bytes_total: total.max(1) as u64,
            item_index: idx,
            item_count: total,
        });
        if !opts.dry_run
            && !opts.force
            && cover_exists_for_game(backend, game.title_id.as_deref(), &game.clean_title)
        {
            report.already_present += 1;
            continue;
        }
        let res = if opts.dry_run {
            sync_single_game(None, game, opts, &mut cache, &agent, &mut out_files, &mut on_log)
        } else {
            sync_single_game(Some(backend), game, opts, &mut cache, &agent, &mut out_files, &mut on_log)
        };
        match res {
            Ok(true) => report.synced += 1,
            Ok(false) | Err(_) => report.failed += 1,
        }
    }

    on_progress(ProgressEvent {
        label: String::from("Cover sync complete."),
        bytes_done: total.max(1) as u64,
        bytes_total: total.max(1) as u64,
        item_index: total,
        item_count: total,
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nup::tests::build_synthetic_nup;
    use crate::storage::SdCardBackend;
    use image::{ImageBuffer, Rgb};
    use std::io::Cursor;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn strips_edition_suffix_and_matches_catalog() {
        assert_eq!(
            strip_edition_suffix("The Legend of Zelda Tears of the Kingdom - Switch 2 Edition"),
            "The Legend of Zelda Tears of the Kingdom"
        );
        let urls = catalog_urls_for_game(
            None,
            "The Legend of Zelda Tears of the Kingdom - Switch 2 Edition",
            None,
        );
        assert!(
            !urls.is_empty(),
            "stripped Switch 2 Edition title should match bundled catalog"
        );
    }

    #[test]
    fn sync_all_library_covers_uses_embedded_nup_icon_when_offline() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("kanso_cover_sync_{nanos}"));
        std::fs::create_dir_all(dir.join("games/switch2/CustomGame")).unwrap();

        let img: ImageBuffer<Rgb<u8>, Vec<u8>> =
            ImageBuffer::from_fn(64, 64, |_, _| Rgb([30u8, 120u8, 220u8]));
        let mut jpg = Cursor::new(Vec::new());
        img.write_to(&mut jpg, image::ImageFormat::Jpeg).unwrap();

        let nup = build_synthetic_nup(
            0x0400999988880000,
            "Unlisted Test Odyssey",
            "1.0.0",
            jpg.get_ref(),
        );
        std::fs::write(dir.join("games/switch2/CustomGame/test.nup"), &nup).unwrap();

        let mut backend = SdCardBackend::open(&dir).unwrap();
        let opts = CoverSyncOptions {
            online_search: false,
            ..Default::default()
        };
        let report =
            sync_all_library_covers_with_options(&mut backend, &opts, |_| {}, |_| {}).unwrap();
        assert_eq!(report.scanned, 1);
        assert_eq!(report.synced, 1);
        assert!(backend.exists("/kanso/covers/0400999988880000.jpg"));
        assert!(backend.exists("/kanso/covers/unlisted-test-odyssey.jpg"));

        let second =
            sync_all_library_covers_with_options(&mut backend, &opts, |_| {}, |_| {}).unwrap();
        assert_eq!(second.already_present, 1);
        assert_eq!(second.synced, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_version_tokens_and_matches_rom_cover() {
        assert_eq!(
            strip_edition_suffix("Pokemon Unbound v2.1.1.1"),
            "Pokemon Unbound"
        );
        assert_eq!(strip_edition_suffix("Mario Kart Rev 1"), "Mario Kart");

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("kanso_rom_cover_{nanos}"));
        std::fs::create_dir_all(dir.join("kanso/covers")).unwrap();
        std::fs::write(dir.join("kanso/covers/pokemon-unbound.jpg"), b"fakejpg").unwrap();

        let mut backend = SdCardBackend::open(&dir).unwrap();
        assert!(cover_exists_for_game(
            &mut backend,
            None,
            "Pokemon Unbound v2.1.1.1"
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
