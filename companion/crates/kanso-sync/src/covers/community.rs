use std::collections::HashSet;

use serde::Deserialize;

use super::catalog::{
    push_unique_url, slug_match_score, slugify, url_encode_component, url_encode_form,
};
use super::nintendo::BROWSER_UA;

pub const LIBRETRO_REPOS: &[(&str, &str)] = &[
    ("switch", "Nintendo_-_Nintendo_Switch"),
    ("gba", "Nintendo_-_Game_Boy_Advance"),
    ("gbc", "Nintendo_-_Game_Boy_Color"),
    ("gb", "Nintendo_-_Game_Boy"),
    ("nds", "Nintendo_-_Nintendo_DS"),
    ("3ds", "Nintendo_-_Nintendo_3DS"),
    ("psp", "Sony_-_PlayStation_Portable"),
    ("ps1", "Sony_-_PlayStation"),
    ("snes", "Nintendo_-_Super_Nintendo_Entertainment_System"),
    ("nes", "Nintendo_-_Nintendo_Entertainment_System"),
    ("n64", "Nintendo_-_Nintendo_64"),
    ("md", "Sega_-_Mega_Drive_-_Genesis"),
    ("dreamcast", "Sega_-_Dreamcast"),
    ("gamecube", "Nintendo_-_GameCube"),
    ("wii", "Nintendo_-_Wii"),
];

const POKEHARBOR_SKIP_URL_PARTS: &[&str] = &[
    "2023/07/Pokemon-Unbound-GBA",
    "Pokemon-Radical-Red-1",
];

#[derive(Deserialize)]
struct SgdbSearchResp {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    data: Vec<SgdbGame>,
}

#[derive(Deserialize)]
struct SgdbGame {
    id: u64,
    name: Option<String>,
}

#[derive(Deserialize)]
struct SgdbArtResp {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    data: Vec<SgdbArt>,
}

#[derive(Deserialize)]
struct SgdbArt {
    url: Option<String>,
    #[serde(default)]
    width: u64,
    #[serde(default)]
    height: u64,
}

#[derive(Deserialize)]
struct WpPost {
    title: Option<WpRendered>,
    #[serde(rename = "_embedded")]
    embedded: Option<WpEmbedded>,
}

#[derive(Deserialize)]
struct WpRendered {
    rendered: Option<String>,
}

#[derive(Deserialize)]
struct WpEmbedded {
    #[serde(rename = "wp:featuredmedia", default)]
    featured_media: Vec<WpMedia>,
}

#[derive(Deserialize)]
struct WpMedia {
    source_url: Option<String>,
    media_details: Option<WpMediaDetails>,
}

#[derive(Deserialize)]
struct WpMediaDetails {
    width: Option<u64>,
}

pub fn libretro_repo_for(platform: &str) -> Option<&'static str> {
    LIBRETRO_REPOS
        .iter()
        .find(|(p, _)| *p == platform)
        .map(|(_, repo)| *repo)
}

/// Searches SteamGridDB v2 API for wide landscape Heroes or Grids (requires API key).
pub fn search_steamgriddb(
    agent: &ureq::Agent,
    title: &str,
    slug: &str,
    api_key: &str,
) -> Vec<String> {
    if api_key.is_empty() || title.is_empty() {
        return Vec::new();
    }
    let auth = format!("Bearer {api_key}");
    let search_url = format!(
        "https://www.steamgriddb.com/api/v2/search/autocomplete/{}",
        url_encode_component(title)
    );
    let Ok(resp) = agent
        .get(&search_url)
        .set("Authorization", &auth)
        .set("User-Agent", BROWSER_UA)
        .call()
    else {
        return Vec::new();
    };
    let Ok(payload) = resp.into_json::<SgdbSearchResp>() else {
        return Vec::new();
    };
    if !payload.success || payload.data.is_empty() {
        return Vec::new();
    }

    let mut best_id = None;
    let mut best_score = 0.0f32;
    for item in payload.data.into_iter().take(8) {
        let name_slug = slugify(item.name.as_deref().unwrap_or(""));
        let Some(score) = slug_match_score(slug, &name_slug, 0.88, 0.70) else {
            continue;
        };
        if score > best_score {
            best_score = score;
            best_id = Some(item.id);
        }
    }
    let Some(game_id) = best_id else {
        return Vec::new();
    };

    let mut urls = Vec::new();
    for endpoint in [
        format!("https://www.steamgriddb.com/api/v2/heroes/game/{game_id}?nsfw=false&epilepsy=false"),
        format!(
            "https://www.steamgriddb.com/api/v2/grids/game/{game_id}?dimensions=920x430,460x215&nsfw=false&epilepsy=false"
        ),
    ] {
        let Ok(art_resp) = agent
            .get(&endpoint)
            .set("Authorization", &auth)
            .set("User-Agent", BROWSER_UA)
            .call()
        else {
            continue;
        };
        let Ok(mut art) = art_resp.into_json::<SgdbArtResp>() else {
            continue;
        };
        if !art.success {
            continue;
        }
        art.data
            .sort_by(|a, b| (b.width * b.height).cmp(&(a.width * a.height)));
        for row in art.data.into_iter().take(4) {
            if let Some(u) = row.url {
                push_unique_url(&mut urls, u);
            }
        }
    }
    urls
}

fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&#8217;", "'")
        .replace("&rsquo;", "'")
        .replace("&amp;", "&")
        .replace("&#038;", "&")
}

/// Dynamically searches PokéHarbor WP REST API for Pokémon ROM-hack featured artwork.
pub fn search_pokeharbor_hack(agent: &ureq::Agent, title: &str, slug: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "pokemon", "rom", "hack", "version", "edition", "gba", "gbc", "nds", "ds",
    ];
    let q_all: HashSet<&str> = slug.split('-').filter(|t| !t.is_empty()).collect();
    let mut q_tokens: HashSet<&str> = q_all.iter().copied().filter(|t| !STOP.contains(t)).collect();
    if q_tokens.is_empty() {
        q_tokens = q_all;
    }

    let slug_url = format!(
        "https://www.pokeharbor.com/wp-json/wp/v2/posts?{}",
        url_encode_form(&[("slug", slug), ("_embed", "wp:featuredmedia")])
    );
    let search_url = format!(
        "https://www.pokeharbor.com/wp-json/wp/v2/posts?{}",
        url_encode_form(&[
            ("search", title),
            ("per_page", "15"),
            ("_embed", "wp:featuredmedia"),
        ])
    );

    let mut posts = Vec::new();
    for (is_slug, url) in [(true, slug_url), (false, search_url)] {
        let Ok(resp) = agent.get(&url).set("User-Agent", BROWSER_UA).call() else {
            continue;
        };
        if let Ok(chunk) = resp.into_json::<Vec<WpPost>>() {
            if !chunk.is_empty() {
                posts = chunk;
                if is_slug {
                    break;
                }
            }
        }
    }

    let mut scored: Vec<(f32, String)> = Vec::new();
    for post in posts {
        let raw_title = post
            .title
            .and_then(|t| t.rendered)
            .map(|r| strip_html_tags(&r))
            .unwrap_or_default();
        let post_slug = slugify(&raw_title);
        if post_slug.is_empty() {
            continue;
        }
        let p_all: HashSet<&str> = post_slug.split('-').filter(|t| !t.is_empty()).collect();
        let mut p_tokens: HashSet<&str> =
            p_all.iter().copied().filter(|t| !STOP.contains(t)).collect();
        if p_tokens.is_empty() {
            p_tokens = p_all;
        }

        let inter = q_tokens.intersection(&p_tokens).count();
        let recall = inter as f32 / q_tokens.len().max(1) as f32;
        let jaccard = inter as f32 / q_tokens.union(&p_tokens).count().max(1) as f32;
        let score = if slug == post_slug {
            1.0
        } else if recall >= 0.99 && jaccard >= 0.55 {
            0.85 + jaccard * 0.14
        } else if recall >= 0.75 && jaccard >= 0.50 {
            0.70 + jaccard * 0.20
        } else {
            continue;
        };

        let media_list = post.embedded.map(|e| e.featured_media).unwrap_or_default();
        for media in media_list {
            let Some(src_url) = media.source_url else {
                continue;
            };
            if src_url.is_empty()
                || POKEHARBOR_SKIP_URL_PARTS
                    .iter()
                    .any(|skip| src_url.contains(skip))
            {
                continue;
            }
            let mw = media.media_details.and_then(|d| d.width).unwrap_or(0);
            if mw > 0 && mw < 200 {
                continue;
            }
            scored.push((score, src_url));
        }
    }

    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut urls = Vec::new();
    for (_, u) in scored {
        push_unique_url(&mut urls, u);
    }
    urls
}

pub fn libretro_sanitize_title(title: &str) -> String {
    let mut colon_fixed = String::with_capacity(title.len());
    let mut chars = title.trim().chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == ':' {
            while colon_fixed.ends_with(' ') {
                colon_fixed.pop();
            }
            colon_fixed.push_str(" - ");
            while chars.peek() == Some(&' ') {
                chars.next();
            }
        } else {
            colon_fixed.push(ch);
        }
    }
    let replaced: String = colon_fixed
        .chars()
        .map(|c| {
            if matches!(c, '&' | '*' | '/' | '?' | '<' | '>' | '\\' | '|' | '"') {
                '_'
            } else {
                c
            }
        })
        .collect();
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_region_tag(clean_name: &str) -> bool {
    let low = clean_name.to_ascii_lowercase();
    [
        "(usa", "(europe", "(world", "(japan", "(en", "(de", "(fr",
    ]
    .iter()
    .any(|tag| low.contains(tag))
}

/// Resolves official boxart / title screen via Libretro Thumbnails GitHub repository.
pub fn search_libretro_thumbnails(agent: &ureq::Agent, title: &str, platform: &str) -> Vec<String> {
    search_libretro_folders(agent, title, platform, &["Named_Boxarts", "Named_Titles"])
}

/// Like [`search_libretro_thumbnails`] with the image folders to try, in order.
pub fn search_libretro_folders(
    agent: &ureq::Agent,
    title: &str,
    platform: &str,
    folders: &[&str],
) -> Vec<String> {
    let Some(repo) = libretro_repo_for(platform) else {
        return Vec::new();
    };
    let clean_name = libretro_sanitize_title(title);
    if clean_name.is_empty() {
        return Vec::new();
    }

    let mut variants = Vec::new();
    if has_region_tag(&clean_name) {
        variants.push(clean_name);
    } else {
        for reg in ["USA", "Europe", "USA, Europe", "World"] {
            variants.push(format!("{clean_name} ({reg})"));
        }
        variants.push(clean_name);
    }

    for folder in folders {
        for cand in &variants {
            let url = format!(
                "https://raw.githubusercontent.com/libretro-thumbnails/{repo}/master/{folder}/{}.png",
                url_encode_component(cand)
            );
            if let Ok(resp) = agent.head(&url).set("User-Agent", BROWSER_UA).call() {
                if (200..300).contains(&resp.status()) {
                    return vec![url];
                }
            }
        }
    }
    Vec::new()
}

pub fn is_pokemon_or_hack_candidate(title: &str, slug: &str, platform: Option<&str>) -> bool {
    if platform.is_some_and(|p| matches!(p, "gba" | "gbc" | "gb" | "nds" | "3ds")) {
        return true;
    }
    let lower = format!("{title} {slug}").to_ascii_lowercase();
    [
        "pokemon", "hack", "unbound", "emerald", "firered", "platinum", "crystal", "redux",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_libretro_titles_and_maps_15_platforms() {
        assert_eq!(
            libretro_sanitize_title("Zelda: A Link to the Past & Four Swords?"),
            "Zelda - A Link to the Past _ Four Swords_"
        );
        assert_eq!(LIBRETRO_REPOS.len(), 15);
        for plat in [
            "switch", "gba", "gbc", "gb", "nds", "3ds", "psp", "ps1", "snes", "nes", "n64",
            "md", "dreamcast", "gamecube", "wii",
        ] {
            assert!(libretro_repo_for(plat).is_some(), "missing {plat}");
        }
    }
}
