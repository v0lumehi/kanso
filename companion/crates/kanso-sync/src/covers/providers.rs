use super::catalog::{
    expand_eu_highres, push_unique_url, rewrite_nintendo_assets_url, CatalogEntry,
};
use super::community::{
    is_pokemon_or_hack_candidate, search_libretro_thumbnails, search_pokeharbor_hack,
    search_steamgriddb,
};
use super::nintendo::{search_nintendo_eu_by_title, CoverLookupCache};

pub fn resolve_catalog_entry_urls(
    entry: &CatalogEntry,
    tid: Option<&str>,
    cache: &mut CoverLookupCache,
    agent: &ureq::Agent,
    sgdb_key: Option<&str>,
    online_search: bool,
) -> Vec<String> {
    let mut candidates = Vec::new();
    if let Some(tid_str) = tid {
        if let Some(eu) = cache.eu_by_tid.get(&tid_str.to_ascii_lowercase()) {
            for u in &eu.h16x9 {
                push_unique_url(&mut candidates, u.clone());
            }
        }
    }
    if entry.url.contains("assets.nintendo.com/image/upload/") {
        push_unique_url(&mut candidates, rewrite_nintendo_assets_url(&entry.url));
    }
    if let Some(tid_str) = tid {
        if let Some(eu) = cache.eu_by_tid.get(&tid_str.to_ascii_lowercase()) {
            for u in &eu.h2x1 {
                push_unique_url(&mut candidates, u.clone());
            }
        }
    }
    if entry.url.contains("www.nintendo.com") {
        for u in expand_eu_highres(&entry.url) {
            push_unique_url(&mut candidates, u);
        }
    }
    if online_search {
        if let Some(tid_str) = tid {
            if let Some(us_url) = cache.fetch_us_store_banner_url(agent, tid_str) {
                push_unique_url(&mut candidates, us_url);
            }
        }
    }
    if !entry.url.contains("cdn2.steamgriddb.com") {
        push_unique_url(&mut candidates, entry.url.clone());
    }
    if online_search {
        if let Some(tid_str) = tid {
            if let Some(tdb_url) = cache.fetch_titledb_eu_url(agent, tid_str) {
                push_unique_url(&mut candidates, tdb_url);
            }
        }
    }
    push_unique_url(&mut candidates, entry.url.clone());
    if online_search && candidates.is_empty() {
        if let Some(key) = sgdb_key.filter(|k| !k.is_empty()) {
            let title = entry.title.as_deref().unwrap_or("");
            for u in search_steamgriddb(agent, title, &entry.slug, key) {
                push_unique_url(&mut candidates, u);
            }
        }
    }
    candidates
}

pub fn resolve_dynamic_urls(
    title: &str,
    slug: &str,
    tid: Option<&str>,
    platform: Option<&str>,
    cache: &mut CoverLookupCache,
    agent: &ureq::Agent,
    sgdb_key: Option<&str>,
    online_search: bool,
) -> (Vec<String>, String) {
    let mut candidates = Vec::new();
    let mut sources: Vec<&'static str> = Vec::new();

    if let Some(tid_str) = tid {
        if let Some(eu) = cache.eu_by_tid.get(&tid_str.to_ascii_lowercase()).cloned() {
            for u in eu.h16x9.into_iter().chain(eu.h2x1) {
                push_unique_url(&mut candidates, u);
                if !sources.contains(&"NintendoEU") {
                    sources.push("NintendoEU");
                }
            }
        }
        if online_search {
            if let Some(us_url) = cache.fetch_us_store_banner_url(agent, tid_str) {
                push_unique_url(&mut candidates, us_url);
                if !sources.contains(&"NintendoUS") {
                    sources.push("NintendoUS");
                }
            }
            if let Some(tdb_url) = cache.fetch_titledb_eu_url(agent, tid_str) {
                push_unique_url(&mut candidates, tdb_url);
                if !sources.contains(&"TitleDB") {
                    sources.push("TitleDB");
                }
            }
        }
    }

    if !online_search {
        let label = if sources.is_empty() {
            String::from("none")
        } else {
            sources.join("+")
        };
        return (candidates, label);
    }

    if let Some(key) = sgdb_key.filter(|k| !k.is_empty()) {
        let sgdb_urls = search_steamgriddb(agent, title, slug, key);
        if !sgdb_urls.is_empty() {
            for u in sgdb_urls {
                push_unique_url(&mut candidates, u);
            }
            if !sources.contains(&"SteamGridDB") {
                sources.push("SteamGridDB");
            }
        }
    }

    if is_pokemon_or_hack_candidate(title, slug, platform) {
        let ph_urls = search_pokeharbor_hack(agent, title, slug);
        if !ph_urls.is_empty() {
            for u in ph_urls {
                push_unique_url(&mut candidates, u);
            }
            if !sources.contains(&"PokeHarbor") {
                sources.push("PokeHarbor");
            }
        }
    }

    if let Some(plat) = platform.filter(|p| !p.is_empty() && *p != "switch") {
        let lr_urls = search_libretro_thumbnails(agent, title, plat);
        if !lr_urls.is_empty() {
            for u in lr_urls {
                push_unique_url(&mut candidates, u);
            }
            if !sources.contains(&"Libretro") {
                sources.push("Libretro");
            }
        }
    }

    if candidates.is_empty() && matches!(platform, None | Some("") | Some("switch")) {
        let eu_urls = search_nintendo_eu_by_title(agent, title, slug);
        if !eu_urls.is_empty() {
            for u in eu_urls {
                push_unique_url(&mut candidates, u);
            }
            if !sources.contains(&"NintendoEU") {
                sources.push("NintendoEU");
            }
        }
    }

    let label = if sources.is_empty() {
        String::from("none")
    } else {
        sources.join("+")
    };
    (candidates, label)
}
