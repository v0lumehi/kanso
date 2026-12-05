use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::GenericImageView;
use serde::Deserialize;

use crate::classifier::TransferItem;
use crate::storage::StorageBackend;

const BUNDLED_CATALOG_JSON: &str = include_str!("../../../../assets/cover_catalog.json");

#[derive(Deserialize)]
struct Catalog {
    games: Vec<CatalogEntry>,
    #[serde(default)]
    aliases: std::collections::HashMap<String, String>,
}

#[derive(Deserialize)]
struct CatalogEntry {
    title_id: Option<String>,
    slug: String,
    url: String,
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
    image_url_h16x9_s: Option<String>,
    image_url_h2x1_s: Option<String>,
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

fn candidate_urls_for_item(item: &TransferItem) -> Vec<String> {
    let mut urls = Vec::new();
    let slug = slugify(&item.clean_title);
    if let Ok(cat) = serde_json::from_str::<Catalog>(BUNDLED_CATALOG_JSON) {
        if let Some(tid) = &item.title_id {
            if let Some(hit) = cat
                .games
                .iter()
                .find(|g| g.title_id.as_deref() == Some(tid.as_str()))
            {
                urls.push(upgrade_eu_url(&hit.url));
                urls.push(hit.url.clone());
            }
        }
        if let Some(alias_tid) = cat.aliases.get(&slug) {
            if let Some(hit) = cat
                .games
                .iter()
                .find(|g| g.title_id.as_deref() == Some(alias_tid.as_str()))
            {
                urls.push(upgrade_eu_url(&hit.url));
            }
        }
        if let Some(hit) = cat.games.iter().find(|g| g.slug == slug) {
            urls.push(upgrade_eu_url(&hit.url));
        }
    }

    if let Some(tid) = &item.title_id {
        let eu_q = format!(
            "https://searching.nintendo-europe.com/en/select?q=*&fq=application_id_s:{}&fl=image_url_h16x9_s,image_url_h2x1_s&rows=3&wt=json",
            tid.to_ascii_lowercase()
        );
        if let Ok(resp) = ureq::get(&eu_q).call() {
            if let Ok(parsed) = resp.into_json::<EuropeSolrResp>() {
                if let Some(body) = parsed.response {
                    for doc in body.docs {
                        if let Some(u) = doc.image_url_h16x9_s.or(doc.image_url_h2x1_s) {
                            urls.push(upgrade_eu_url(&u));
                            urls.push(u);
                        }
                    }
                }
            }
        }
    }

    if let Some(sys) = &item.rom_system {
        let libretro_repo = match sys.as_str() {
            "gba" => Some("Nintendo_-_Game_Boy_Advance"),
            "gbc" => Some("Nintendo_-_Game_Boy_Color"),
            "gb" => Some("Nintendo_-_Game_Boy"),
            "nds" => Some("Nintendo_-_Nintendo_DS"),
            "psp" => Some("Sony_-_PlayStation_Portable"),
            "snes" => Some("Nintendo_-_Super_Nintendo_Entertainment_System"),
            "nes" => Some("Nintendo_-_Nintendo_Entertainment_System"),
            _ => None,
        };
        if let Some(repo) = libretro_repo {
            let encoded = item.clean_title.replace('&', "_").replace(' ', "%20");
            urls.push(format!(
                "https://thumbnails.libretro.com/{repo}/Named_Boxarts/{encoded}.png"
            ));
        }
    }

    urls
}

fn upgrade_eu_url(url: &str) -> String {
    if !url.contains("www.nintendo.com") {
        return url.to_string();
    }
    for pat in ["_image500w.", "_image800w.", "_image1200w."] {
        if url.contains(pat) {
            return url.replace(pat, "_image1600w.");
        }
    }
    url.to_string()
}

pub fn normalize_cover_to_1080p_jpeg(raw: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(raw).map_err(|e| format!("Image decode failed: {e}"))?;
    let (w, h) = img.dimensions();
    let target_w = 1920u32;
    let target_h = 1080u32;
    let target_aspect = target_w as f32 / target_h as f32;
    let src_aspect = w as f32 / h.max(1) as f32;

    let cropped = if (src_aspect - target_aspect).abs() > 0.02 {
        if src_aspect > target_aspect {
            let new_w = ((h as f32) * target_aspect).round() as u32;
            let x = (w.saturating_sub(new_w)) / 2;
            img.crop_imm(x, 0, new_w.max(1), h)
        } else {
            let new_h = ((w as f32) / target_aspect).round() as u32;
            let y = (h.saturating_sub(new_h)) / 2;
            img.crop_imm(0, y, w, new_h.max(1))
        }
    } else {
        img
    };

    let resized = cropped.resize_exact(target_w, target_h, FilterType::Lanczos3);
    let mut out = Cursor::new(Vec::new());
    let mut enc = JpegEncoder::new_with_quality(&mut out, 91);
    enc.encode_image(&resized.to_rgb8())
        .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok(out.into_inner())
}

pub fn sync_cover_for_item(
    backend: &mut dyn StorageBackend,
    item: &TransferItem,
) -> Result<Option<String>, String> {
    let tid_dest = item
        .title_id
        .as_ref()
        .map(|tid| format!("/kanso/covers/{tid}.jpg"));
    let slug_dest = format!("/kanso/covers/{}.jpg", slugify(&item.clean_title));

    if tid_dest.as_ref().is_some_and(|p| backend.exists(p)) || backend.exists(&slug_dest) {
        return Ok(None);
    }

    let urls = candidate_urls_for_item(item);
    for url in urls {
        let Ok(resp) = ureq::get(&url)
            .set("User-Agent", "Mozilla/5.0 KansoCompanion/0.2")
            .call()
        else {
            continue;
        };
        let mut raw = Vec::new();
        if resp.into_reader().read_to_end(&mut raw).is_err() || raw.is_empty() {
            continue;
        }
        let Ok(jpeg) = normalize_cover_to_1080p_jpeg(&raw) else {
            continue;
        };
        backend.mkdir_all("/kanso/covers")?;
        if let Some(p) = &tid_dest {
            backend.write_file_bytes(p, &jpeg)?;
        }
        backend.write_file_bytes(&slug_dest, &jpeg)?;
        return Ok(Some(tid_dest.unwrap_or(slug_dest)));
    }
    Ok(None)
}
