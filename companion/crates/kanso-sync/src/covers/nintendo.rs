use std::collections::HashMap;

use serde::Deserialize;

use super::catalog::{
    expand_eu_highres, push_unique_url, rewrite_nintendo_assets_url, slug_match_score, slugify,
    url_encode_form,
};

pub const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
    AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

#[derive(Clone, Debug, Default)]
pub struct EuArtUrls {
    pub h16x9: Vec<String>,
    pub h2x1: Vec<String>,
}

#[derive(Default)]
pub struct CoverLookupCache {
    pub eu_by_tid: HashMap<String, EuArtUrls>,
    titledb_by_list: HashMap<&'static str, HashMap<String, String>>,
    us_store_by_tid: HashMap<String, Option<String>>,
    /// GameTDB `wiitdb.txt` (ID -> title), fetched at most once per run.
    pub(crate) gametdb_titles: Option<HashMap<String, String>>,
}

#[derive(Deserialize)]
struct EuropeSolrResp {
    response: Option<EuropeSolrBody>,
}

#[derive(Deserialize)]
struct EuropeSolrBody {
    #[serde(default)]
    docs: Vec<EuropeDoc>,
}

#[derive(Deserialize)]
struct EuropeDoc {
    #[serde(rename = "type", default)]
    doc_type: Option<String>,
    application_id_s: Option<String>,
    title: Option<String>,
    image_url_h16x9_s: Option<String>,
    image_url_h2x1_s: Option<String>,
}

impl CoverLookupCache {
    /// Batch-queries Nintendo Europe CleanArt Solr API for official 16:9 & 2:1 EU banners.
    pub fn prefetch_nintendo_eu(&mut self, agent: &ureq::Agent, tids: &[String]) {
        let mut unique = Vec::new();
        for tid in tids {
            let low = tid.to_ascii_lowercase();
            if !low.is_empty() && !self.eu_by_tid.contains_key(&low) && !unique.contains(&low) {
                unique.push(low);
            }
        }
        for chunk in unique.chunks(40) {
            let fq = format!("application_id_s:({})", chunk.join(" OR "));
            let rows = (chunk.len() * 10).to_string();
            let qs = url_encode_form(&[
                ("q", "*"),
                ("fq", &fq),
                (
                    "fl",
                    "application_id_s,image_url_h16x9_s,image_url_h2x1_s,title,type",
                ),
                ("rows", &rows),
                ("wt", "json"),
            ]);
            let url = format!("https://searching.nintendo-europe.com/en/select?{qs}");
            let Ok(resp) = agent.get(&url).set("User-Agent", BROWSER_UA).call() else {
                continue;
            };
            let Ok(parsed) = resp.into_json::<EuropeSolrResp>() else {
                continue;
            };
            let Some(body) = parsed.response else {
                continue;
            };
            for doc in body.docs {
                if doc.doc_type.as_deref() != Some("GAME") {
                    continue;
                }
                let Some(tid) = doc.application_id_s.map(|t| t.to_ascii_lowercase()) else {
                    continue;
                };
                if tid.is_empty() || self.eu_by_tid.contains_key(&tid) {
                    continue;
                }
                let h16x9 = doc
                    .image_url_h16x9_s
                    .filter(|u| u.starts_with("https://www.nintendo.com/"))
                    .map(|u| expand_eu_highres(&u))
                    .unwrap_or_default();
                let h2x1 = doc
                    .image_url_h2x1_s
                    .filter(|u| u.starts_with("https://www.nintendo.com/"))
                    .map(|u| expand_eu_highres(&u))
                    .unwrap_or_default();
                if !h16x9.is_empty() || !h2x1.is_empty() {
                    self.eu_by_tid.insert(tid, EuArtUrls { h16x9, h2x1 });
                }
            }
        }
    }

    /// Fetches official Nintendo US store page (never HK/CN) and extracts high-res `assets.nintendo.com` banner URL.
    pub fn fetch_us_store_banner_url(&mut self, agent: &ureq::Agent, tid: &str) -> Option<String> {
        let key = tid.to_ascii_uppercase();
        if let Some(cached) = self.us_store_by_tid.get(&key) {
            return cached.clone();
        }
        let page_url = format!("https://ec.nintendo.com/apps/{key}/US");
        let found = agent
            .get(&page_url)
            .set("User-Agent", BROWSER_UA)
            .call()
            .ok()
            .and_then(|resp| resp.into_string().ok())
            .and_then(|html| extract_us_store_asset_url(&html));
        self.us_store_by_tid.insert(key, found.clone());
        found
    }

    /// Falls back to `blawar/titledb` EU/EN regional lists (`GB.en.json`, `DE.de.json`, `US.en.json`).
    pub fn fetch_titledb_eu_url(&mut self, agent: &ureq::Agent, tid: &str) -> Option<String> {
        let tid_u = tid.to_ascii_uppercase();
        for list_name in ["GB.en.json", "DE.de.json", "US.en.json"] {
            if !self.titledb_by_list.contains_key(list_name) {
                let u = format!("https://raw.githubusercontent.com/blawar/titledb/master/{list_name}");
                let mut by_id = HashMap::new();
                if let Ok(resp) = agent.get(&u).set("User-Agent", BROWSER_UA).call() {
                    if let Ok(raw) = resp.into_json::<HashMap<String, serde_json::Value>>() {
                        for item in raw.into_values() {
                            if let (Some(id), Some(banner)) = (
                                item.get("id").and_then(|v| v.as_str()),
                                item.get("bannerUrl").and_then(|v| v.as_str()),
                            ) {
                                if !id.is_empty() && !banner.is_empty() {
                                    by_id.insert(id.to_ascii_uppercase(), banner.to_string());
                                }
                            }
                        }
                    }
                }
                self.titledb_by_list.insert(list_name, by_id);
            }
            if let Some(hit) = self
                .titledb_by_list
                .get(list_name)
                .and_then(|m| m.get(&tid_u))
            {
                return Some(hit.clone());
            }
        }
        None
    }
}

pub fn extract_us_store_asset_url(html: &str) -> Option<String> {
    const NEEDLE: &str = "https://assets.nintendo.com/image/upload/";
    let mut rest = html;
    while let Some(pos) = rest.find(NEEDLE) {
        let candidate_slice = &rest[pos..];
        let end = candidate_slice
            .find(|c: char| matches!(c, '"' | '\'' | '\\' | '<' | '>') || c.is_whitespace())
            .unwrap_or(candidate_slice.len());
        let url = &candidate_slice[..end];
        if url.contains("/store/software/switch") {
            return Some(rewrite_nintendo_assets_url(url));
        }
        rest = &candidate_slice[NEEDLE.len()..];
    }
    None
}

/// Searches Nintendo Europe CleanArt Solr API by title when no TitleID is available.
pub fn search_nintendo_eu_by_title(
    agent: &ureq::Agent,
    title: &str,
    slug: &str,
) -> Vec<String> {
    if slug.is_empty() || title.is_empty() {
        return Vec::new();
    }
    let qs = url_encode_form(&[
        ("q", title),
        ("fq", "type:GAME"),
        ("fl", "title,image_url_h16x9_s,image_url_h2x1_s"),
        ("rows", "6"),
        ("wt", "json"),
    ]);
    let url = format!("https://searching.nintendo-europe.com/en/select?{qs}");
    let Ok(resp) = agent.get(&url).set("User-Agent", BROWSER_UA).call() else {
        return Vec::new();
    };
    let Ok(parsed) = resp.into_json::<EuropeSolrResp>() else {
        return Vec::new();
    };
    let Some(body) = parsed.response else {
        return Vec::new();
    };

    let mut best_score = 0.0f32;
    let mut best_urls = Vec::new();
    for doc in body.docs {
        let doc_slug = slugify(doc.title.as_deref().unwrap_or(""));
        let Some(score) = slug_match_score(slug, &doc_slug, 0.90, 0.75) else {
            continue;
        };
        if score <= best_score {
            continue;
        }
        let mut cand = Vec::new();
        for opt in [doc.image_url_h16x9_s, doc.image_url_h2x1_s] {
            if let Some(u) = opt.filter(|u| u.starts_with("https://www.nintendo.com/")) {
                for expanded in expand_eu_highres(&u) {
                    push_unique_url(&mut cand, expanded);
                }
            }
        }
        if !cand.is_empty() {
            best_score = score;
            best_urls = cand;
        }
    }
    best_urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_us_store_assets_url() {
        let html = r#"<meta property="og:image" content="https://assets.nintendo.com/image/upload/ar_16:9,c_lpad,w_1240/b_white/f_auto/q_auto/store/software/switch2/70010000096904/deadbeef01" />"#;
        assert_eq!(
            extract_us_store_asset_url(html).as_deref(),
            Some("https://assets.nintendo.com/image/upload/c_fill,w_1920,h_1080/q_92/f_jpg/store/software/switch2/70010000096904/deadbeef01")
        );
    }
}
