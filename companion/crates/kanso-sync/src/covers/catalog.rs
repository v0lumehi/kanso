use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use crate::classifier::{canonical_base_tid, extract_title_id};

use super::scan::PLATFORM_EXTS;

const BUNDLED_CATALOG_JSON: &str = include_str!("../../../../../assets/cover_catalog.json");

#[derive(Deserialize)]
struct Catalog {
    games: Vec<CatalogEntry>,
    #[serde(default)]
    roms: Vec<CatalogEntry>,
    #[serde(default)]
    aliases: HashMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CatalogEntry {
    pub title_id: Option<String>,
    pub title: Option<String>,
    pub slug: String,
    pub url: String,
}

fn load_catalog() -> Option<Catalog> {
    serde_json::from_str::<Catalog>(BUNDLED_CATALOG_JSON).ok()
}

pub fn push_unique_url(out: &mut Vec<String>, url: String) {
    if !url.is_empty() && !out.contains(&url) {
        out.push(url);
    }
}

pub fn url_encode_component(q: &str) -> String {
    let mut out = String::with_capacity(q.len() * 2);
    for b in q.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn url_encode_form(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode_component(k), url_encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Key for comparing titles of different sources: `&` as "and", punctuation and
/// separators ignored, the article "the" dropped wherever it stands ("Legend of Zelda,
/// The: ..." equals "The Legend of Zelda: ..."). Numbers stay, so "Pikmin" != "Pikmin 2".
pub fn title_match_key(title: &str) -> String {
    slugify(&title.replace('&', " and "))
        .split('-')
        .filter(|t| !t.is_empty() && *t != "the")
        .collect::<Vec<_>>()
        .join("-")
}

pub fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in title.chars() {
        let mapped = match ch {
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
            'á' | 'à' | 'â' | 'ä' | 'Á' | 'À' | 'Â' | 'Ä' => 'a',
            'ó' | 'ò' | 'ô' | 'ö' | 'Ó' | 'Ò' | 'Ô' | 'Ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
            'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
            '\'' | '’' => continue,
            _ if ch.is_ascii_alphanumeric() => ch.to_ascii_lowercase(),
            _ => '-',
        };
        if mapped == '-' {
            if !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(mapped);
            prev_dash = false;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub fn strip_version_tokens(title: &str) -> String {
    let mut words: Vec<&str> = title.split_whitespace().collect();
    while words.len() > 1 {
        let last = words[words.len() - 1];
        let lower = last.to_ascii_lowercase();
        let ver_part = lower.strip_prefix('v').unwrap_or("");
        let (ver_main, ver_tag) = ver_part
            .split_once('-')
            .map(|(a, b)| (a, Some(b)))
            .unwrap_or((ver_part, None));
        let is_v_ver = lower.starts_with('v')
            && !ver_main.is_empty()
            && ver_main.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && ver_main.bytes().any(|b| b.is_ascii_digit())
            && ver_tag.is_none_or(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphanumeric()));
        if is_v_ver {
            words.pop();
            continue;
        }
        if words.len() > 2
            && words[words.len() - 2].eq_ignore_ascii_case("rev")
            && last.bytes().all(|b| b.is_ascii_digit())
        {
            words.truncate(words.len() - 2);
            continue;
        }
        break;
    }
    words.join(" ")
}

pub fn strip_edition_suffix(title: &str) -> String {
    let mut cur = title.trim().to_string();
    for suffix in [
        " [NUP]",
        " (Nintendo Switch 2 Edition)",
        " (Switch 2 Edition)",
        " - Nintendo Switch 2 Edition",
        " - Switch 2 Edition",
        " Nintendo Switch 2 Edition",
        " Switch 2 Edition",
    ] {
        if let Some(prefix) = cur
            .to_ascii_lowercase()
            .strip_suffix(&suffix.to_ascii_lowercase())
        {
            cur = cur[..prefix.len()].trim().to_string();
        }
    }
    strip_version_tokens(&cur)
}

/// Cleans a game title, ROM filename, or query string for cover matching and online search.
pub fn clean_cover_title(query: &str) -> String {
    let trimmed = query.trim();
    let lower = trimmed.to_ascii_lowercase();
    let without_ext = PLATFORM_EXTS
        .iter()
        .map(|(e, _)| *e)
        .chain(std::iter::once(".nro"))
        .find(|ext| lower.ends_with(ext))
        .map(|ext| &trimmed[..trimmed.len() - ext.len()])
        .unwrap_or(trimmed);

    let mut no_brackets = String::with_capacity(without_ext.len());
    let mut square_depth = 0usize;
    let mut paren_depth = 0usize;
    for ch in without_ext.chars() {
        match ch {
            '[' => square_depth += 1,
            ']' if square_depth > 0 => square_depth -= 1,
            '(' => paren_depth += 1,
            ')' if paren_depth > 0 => paren_depth -= 1,
            _ if square_depth == 0 && paren_depth == 0 => no_brackets.push(ch),
            _ => {}
        }
    }

    let collapsed = no_brackets
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let stripped_ver = strip_version_tokens(&collapsed);
    let cleaned = stripped_ver
        .trim_matches(|c: char| c == ' ' || c == '-' || c == '_')
        .to_string();
    if cleaned.is_empty() {
        trimmed.to_string()
    } else {
        cleaned
    }
}

/// Expands Nintendo Europe CleanArt URLs to try un-suffixed original and 1600w variants first.
pub fn expand_eu_highres(url: &str) -> Vec<String> {
    if url.is_empty() {
        return Vec::new();
    }
    if !url.contains("www.nintendo.com") {
        return vec![url.to_string()];
    }
    let mut out = Vec::new();
    if let Some((prefix, rest)) = replace_image_width_suffix(url) {
        push_unique_url(&mut out, format!("{prefix}.{rest}"));
        push_unique_url(&mut out, format!("{prefix}_image1600w.{rest}"));
    }
    push_unique_url(&mut out, url.to_string());
    out
}

fn replace_image_width_suffix(url: &str) -> Option<(&str, &str)> {
    for (idx, _) in url.match_indices("_image") {
        let after = &url[idx + 6..];
        let Some(w_pos) = after.find("w.") else {
            continue;
        };
        let digits = &after[..w_pos];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return Some((&url[..idx], &after[w_pos + 2..]));
        }
    }
    None
}

/// Rewrites `assets.nintendo.com/image/upload/.../store/software/...` URLs to 1920x1080 JPEG.
pub fn rewrite_nintendo_assets_url(url: &str) -> String {
    const PREFIX: &str = "https://assets.nintendo.com/image/upload/";
    const MARKER: &str = "/store/software/";
    if !url.starts_with(PREFIX) {
        return url.to_string();
    }
    let Some(marker_pos) = url.find(MARKER) else {
        return url.to_string();
    };
    let tail = &url[marker_pos + 1..]; // starts with "store/software/..."
    format!("{PREFIX}c_fill,w_1920,h_1080/q_92/f_jpg/{tail}")
}

/// Computes slug similarity score (`1.0` exact, `0.88`/`0.90` substring, or Jaccard token overlap).
pub fn slug_match_score(
    query_slug: &str,
    cand_slug: &str,
    sub_score: f32,
    min_jaccard: f32,
) -> Option<f32> {
    if query_slug.is_empty() || cand_slug.is_empty() {
        return None;
    }
    if query_slug == cand_slug {
        return Some(1.0);
    }
    if query_slug.contains(cand_slug) || cand_slug.contains(query_slug) {
        return Some(sub_score);
    }
    let q_tokens: HashSet<&str> = query_slug.split('-').filter(|t| !t.is_empty()).collect();
    let c_tokens: HashSet<&str> = cand_slug.split('-').filter(|t| !t.is_empty()).collect();
    let inter = q_tokens.intersection(&c_tokens).count();
    let union = q_tokens.union(&c_tokens).count().max(1);
    let overlap = inter as f32 / union as f32;
    (overlap >= min_jaccard).then_some(overlap)
}

/// Matches a query or TitleID against the bundled `assets/cover_catalog.json` (`games`, `roms`, `aliases`).
pub fn match_catalog(query: &str, title_id: Option<&str>) -> Option<CatalogEntry> {
    let cat = load_catalog()?;
    let mut tid_candidates = Vec::new();
    if let Some(tid) = title_id {
        tid_candidates.push(canonical_base_tid(tid));
        tid_candidates.push(tid.to_ascii_lowercase());
    }
    if let Some(q_tid) = extract_title_id(query) {
        tid_candidates.push(canonical_base_tid(&q_tid));
        tid_candidates.push(q_tid);
    }

    for cand_tid in &tid_candidates {
        if let Some(hit) = cat
            .games
            .iter()
            .find(|g| g.title_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(cand_tid)))
        {
            return Some(hit.clone());
        }
    }

    let cleaned = clean_cover_title(query);
    let stripped = strip_edition_suffix(&cleaned);
    let slugs = [slugify(&cleaned), slugify(&stripped)];

    for s in &slugs {
        if s.is_empty() {
            continue;
        }
        if let Some(alias_tid) = cat.aliases.get(s) {
            if let Some(hit) = cat
                .games
                .iter()
                .find(|g| g.title_id.as_deref().is_some_and(|id| id.eq_ignore_ascii_case(alias_tid)))
            {
                return Some(hit.clone());
            }
        }
    }

    let all_entries = || cat.games.iter().chain(cat.roms.iter());
    for s in &slugs {
        if s.is_empty() {
            continue;
        }
        if let Some(hit) = all_entries().find(|g| g.slug == *s) {
            return Some(hit.clone());
        }
    }
    for s in &slugs {
        if s.is_empty() {
            continue;
        }
        if let Some(hit) = all_entries().find(|g| g.slug.contains(s.as_str()) || s.contains(&g.slug)) {
            return Some(hit.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_eu_highres_and_rewrites_nintendo_assets_urls() {
        let eu = expand_eu_highres(
            "https://www.nintendo.com/eu/media/images/10_share_images/games_15/H2x1_Test_image500w.jpg",
        );
        assert_eq!(
            eu,
            vec![
                "https://www.nintendo.com/eu/media/images/10_share_images/games_15/H2x1_Test.jpg",
                "https://www.nintendo.com/eu/media/images/10_share_images/games_15/H2x1_Test_image1600w.jpg",
                "https://www.nintendo.com/eu/media/images/10_share_images/games_15/H2x1_Test_image500w.jpg",
            ]
        );

        let rewritten = rewrite_nintendo_assets_url(
            "https://assets.nintendo.com/image/upload/q_auto/f_auto/store/software/switch2/70010000096904/abc123",
        );
        assert_eq!(
            rewritten,
            "https://assets.nintendo.com/image/upload/c_fill,w_1920,h_1080/q_92/f_jpg/store/software/switch2/70010000096904/abc123"
        );
    }

    #[test]
    fn matches_catalog_games_roms_and_aliases() {
        let rom = match_catalog("Pokemon Unbound v2.1.1.1.gba", None).unwrap();
        assert_eq!(rom.slug, "pokemon-unbound");
        assert!(rom.url.contains("pokeharbor.com"));

        let alias = match_catalog("Octopath Traveler II", None).unwrap();
        assert_eq!(alias.title_id.as_deref(), Some("0100a3501946e000"));
    }
}
