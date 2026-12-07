//! GameCube covers: Nintendo Europe wide art (official), then GameTDB by disc ID, EU packshot, libretro.

use serde::Deserialize;

use super::catalog::{push_unique_url, title_match_key, url_encode_form};
use super::nintendo::CoverLookupCache;
use std::collections::HashMap;
use super::community::search_libretro_thumbnails;
use super::nintendo::BROWSER_UA;
use crate::storage::StorageBackend;

const GC_MAGIC: [u8; 4] = [0xC2, 0x33, 0x9F, 0x3D];
/// First data block of a CISO image (header + 0x7FF8 byte block map).
const CISO_DATA_START: u64 = 0x8000;
/// `wia_file_head_t` (0x48) + disc type, compression, level, chunk size (16) = `dhead`.
const WIA_DISC_HEADER_AT: usize = 0x58;
const EU_PACKSHOT_DIR: &str = "/05_packshots/";

/// Extensions that can hold a GameCube disc (`.iso` is also PSP, so the folder decides).
pub fn is_disc_image_name(lower_name: &str) -> bool {
    [".iso", ".gcm", ".ciso", ".gcz", ".rvz", ".wia"]
        .iter()
        .any(|e| lower_name.ends_with(e))
}

/// What a GameCube disc header says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscInfo {
    /// 6-character game ID, e.g. `GALE01`.
    pub id: String,
    /// Internal game name (offset 0x20): often upper case or shortened.
    pub name: String,
}

/// Parses a GameCube disc header (ID at 0, magic at 0x1C, name at 0x20).
pub fn disc_info_from_header(h: &[u8]) -> Option<DiscInfo> {
    if h.len() < 0x20 || h[0x1C..0x20] != GC_MAGIC {
        return None;
    }
    let id = &h[..6];
    if !id.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
        return None;
    }
    let raw = h.get(0x20..0x60).unwrap_or(&[]);
    let raw = &raw[..raw.iter().position(|&b| b == 0).unwrap_or(raw.len())];
    Some(DiscInfo {
        id: String::from_utf8_lossy(id).into_owned(),
        name: raw.iter().map(|&b| b as char).collect::<String>().trim().to_string(),
    })
}

/// Finds the disc header inside the first bytes of an image, per container format.
/// Returns `None` when the format is unknown or its layout check fails (caller uses the name).
pub fn disc_info_from_image(lower_name: &str, head: &[u8]) -> Option<DiscInfo> {
    if lower_name.ends_with(".iso") || lower_name.ends_with(".gcm") {
        return disc_info_from_header(head);
    }
    if lower_name.ends_with(".rvz") || lower_name.ends_with(".wia") {
        // Magic "RVZ\x01"/"WIA\x01"; disc_type (BE u32 after the 0x48 byte head) 1 = GameCube.
        let magic_ok = head.starts_with(b"RVZ\x01") || head.starts_with(b"WIA\x01");
        let gc = head.get(0x48..0x4C) == Some(&[0, 0, 0, 1][..]);
        if magic_ok && gc {
            return disc_info_from_header(head.get(WIA_DISC_HEADER_AT..)?);
        }
        return None;
    }
    if lower_name.ends_with(".ciso") {
        // Block 0 must be present (map byte 0 = 1) so the disc header starts at 0x8000.
        if head.starts_with(b"CISO") && head.get(8) == Some(&1) {
            return disc_info_from_header(head.get(CISO_DATA_START as usize..)?);
        }
        return None;
    }
    // `.gcz` keeps the header deflate-compressed: not readable without inflating.
    None
}

fn header_read_len(lower_name: &str) -> usize {
    const HEAD: usize = 0x60;
    if lower_name.ends_with(".ciso") {
        CISO_DATA_START as usize + HEAD
    } else if lower_name.ends_with(".rvz") || lower_name.ends_with(".wia") {
        WIA_DISC_HEADER_AT + HEAD
    } else {
        HEAD
    }
}

/// Reads the disc header of an image on the card with one small range read.
pub fn read_disc_info(backend: &mut dyn StorageBackend, sd_path: &str) -> Option<DiscInfo> {
    let low = sd_path.to_ascii_lowercase();
    let head = backend.read_range(sd_path, 0, header_read_len(&low)).ok()?;
    disc_info_from_image(&low, &head)
}

/// GameTDB region folder for the 4th ID character (`E` = USA, `P` = Europe, ...).
pub fn gametdb_region(disc_id: &str) -> &'static str {
    match disc_id.as_bytes().get(3) {
        Some(b'E') => "US",
        Some(b'J') => "JA",
        Some(b'K') => "KO",
        Some(b'W') => "ZHTW",
        Some(b'D') => "DE",
        Some(b'F') => "FR",
        Some(b'S') => "ES",
        Some(b'I') => "IT",
        Some(b'U') => "AU",
        _ => "EN",
    }
}

/// GameTDB serves GameCube covers under `/wii/cover/{region}/{ID}.png`; own region first.
pub fn gametdb_urls(disc_id: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for region in [gametdb_region(disc_id), "EN", "US"] {
        push_unique_url(
            &mut urls,
            format!("https://art.gametdb.com/wii/cover/{region}/{disc_id}.png"),
        );
    }
    urls
}

#[derive(Deserialize)]
struct EuResp {
    response: Option<EuBody>,
}

#[derive(Deserialize)]
struct EuBody {
    #[serde(default)]
    docs: Vec<EuDoc>,
}

#[derive(Deserialize)]
pub(crate) struct EuDoc {
    title: Option<String>,
    image_url: Option<String>,
    image_url_h2x1_s: Option<String>,
}

/// Larger variants of a Nintendo EU image URL (`..._image500w.jpg`), best first:
/// 1600w, original size, 1280w, then the URL as given. Not every size exists; the
/// downloader tries them in order.
pub fn wide_candidates(url: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some((prefix, rest)) = url.rsplit_once("_image") {
        if let Some((digits, ext)) = rest.split_once("w.") {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                push_unique_url(&mut out, format!("{prefix}_image1600w.{ext}"));
                push_unique_url(&mut out, format!("{prefix}.{ext}"));
                push_unique_url(&mut out, format!("{prefix}_image1280w.{ext}"));
            }
        }
    }
    push_unique_url(&mut out, url.to_string());
    out
}

fn is_nintendo_eu(url: &str) -> bool {
    url.starts_with("https://www.nintendo.com/")
}

/// Wide (2:1) art of the title whose normalised name equals the query. No fuzzy match:
/// "Pikmin" must not take "Pikmin 2".
pub(crate) fn pick_eu_wide(docs: &[EuDoc], title: &str) -> Vec<String> {
    let key = title_match_key(title);
    docs.iter()
        .filter(|d| title_match_key(d.title.as_deref().unwrap_or("")) == key)
        .filter_map(|d| d.image_url_h2x1_s.as_deref())
        .find(|u| is_nintendo_eu(u))
        .map(wide_candidates)
        .unwrap_or_default()
}

/// Packshot (portrait box art) of the exactly matching title; teaser squares are skipped.
pub(crate) fn pick_eu_packshot(docs: &[EuDoc], title: &str) -> Vec<String> {
    let key = title_match_key(title);
    docs.iter()
        .filter(|d| title_match_key(d.title.as_deref().unwrap_or("")) == key)
        .filter_map(|d| d.image_url.as_deref())
        .find(|u| is_nintendo_eu(u) && u.contains(EU_PACKSHOT_DIR))
        .map(|u| vec![u.to_string()])
        .unwrap_or_default()
}

/// Official: Nintendo Europe search with the GameCube system filter (title match, no ID).
fn search_nintendo_eu_gamecube(agent: &ureq::Agent, title: &str) -> Vec<EuDoc> {
    if title_match_key(title).is_empty() {
        return Vec::new();
    }
    let qs = url_encode_form(&[
        ("q", title),
        ("fq", "system_names_txt:\"Nintendo GameCube\""),
        ("fl", "title,image_url,image_url_h2x1_s"),
        ("rows", "10"),
        ("wt", "json"),
    ]);
    let url = format!("https://searching.nintendo-europe.com/en/select?{qs}");
    let Ok(resp) = agent.get(&url).set("User-Agent", BROWSER_UA).call() else {
        return Vec::new();
    };
    resp.into_json::<EuResp>()
        .ok()
        .and_then(|r| r.response)
        .map(|b| b.docs)
        .unwrap_or_default()
}

/// Joins the sources in order. Wide art fits the menu tiles, so portrait art
/// (GameTDB, packshot, libretro) is only a last resort.
pub fn order_sources(groups: [(&'static str, Vec<String>); 4]) -> (Vec<String>, String) {
    let mut urls = Vec::new();
    let mut labels = Vec::new();
    for (label, list) in groups {
        if !list.is_empty() {
            labels.push(label);
        }
        for u in list {
            push_unique_url(&mut urls, u);
        }
    }
    let label = if labels.is_empty() {
        String::from("none")
    } else {
        labels.join("+")
    };
    (urls, format!("dynamic:{label}"))
}

const GAMETDB_TITLES_URL: &str = "https://www.gametdb.com/wiitdb.txt?LANG=EN";

/// Parses GameTDB's `wiitdb.txt` (`ID = Title` per line; the first line is a header).
pub fn parse_wiitdb(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once(" = "))
        .filter(|(id, t)| {
            id.len() == 6 && *id != "TITLES"
                && id.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && !t.trim().is_empty()
        })
        .map(|(id, t)| (id.to_string(), t.trim().to_string()))
        .collect()
}

/// Real title for a disc ID. The list (about 340 KB) is fetched once per run.
fn title_for_id(cache: &mut CoverLookupCache, agent: &ureq::Agent, id: &str) -> Option<String> {
    let list = cache.gametdb_titles.get_or_insert_with(|| {
        agent
            .get(GAMETDB_TITLES_URL)
            .set("User-Agent", BROWSER_UA)
            .call()
            .ok()
            .and_then(|r| r.into_string().ok())
            .map(|t| parse_wiitdb(&t))
            .unwrap_or_default()
    });
    list.get(id).cloned()
}

/// Titles to try, best first, without duplicates (by normalised key).
pub fn title_candidates(id_title: Option<&str>, header_name: Option<&str>, file_title: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in [id_title, header_name, Some(file_title)].into_iter().flatten() {
        let key = title_match_key(t);
        if !key.is_empty() && !out.iter().any(|o| title_match_key(o) == key) {
            out.push(t.to_string());
        }
    }
    out
}

/// All candidate cover URLs for a GameCube image, best first. The disc says what the
/// game is (ID -> GameTDB title, then header name); the file name is the last resort.
pub fn resolve_gamecube_urls(
    cache: &mut CoverLookupCache,
    agent: &ureq::Agent,
    file_title: &str,
    disc: Option<(&str, &str)>,
    online_search: bool,
) -> (Vec<String>, String) {
    let none = || ("", Vec::new());
    if !online_search {
        return order_sources([none(), none(), none(), none()]);
    }
    let id_title = disc.and_then(|(id, _)| title_for_id(cache, agent, id));
    let titles = title_candidates(id_title.as_deref(), disc.map(|d| d.1), file_title);
    let mut packshot = Vec::new();
    for t in &titles {
        let docs = search_nintendo_eu_gamecube(agent, t);
        let wide = pick_eu_wide(&docs, t);
        if !wide.is_empty() {
            return order_sources([("NintendoEU-wide", wide), none(), none(), none()]);
        }
        if packshot.is_empty() {
            packshot = pick_eu_packshot(&docs, t);
        }
    }
    let lr_title = titles.first().map_or(file_title, String::as_str);
    order_sources([
        none(),
        ("GameTDB", disc.map(|d| gametdb_urls(d.0)).unwrap_or_default()),
        ("NintendoEU-packshot", packshot),
        ("Libretro", search_libretro_thumbnails(agent, lr_title, "gamecube")),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gc_header(id: &[u8; 6]) -> Vec<u8> {
        let mut h = vec![0u8; 0x60];
        h[..6].copy_from_slice(id);
        h[0x1C..0x20].copy_from_slice(&GC_MAGIC);
        h[0x20..0x2B].copy_from_slice(b"WIND WAKER ");
        h
    }

    fn disc_info_id(name: &str, head: &[u8]) -> Option<String> {
        disc_info_from_image(name, head).map(|i| i.id)
    }

    #[test]
    fn parses_iso_and_rejects_non_gamecube() {
        let h = gc_header(b"GALE01");
        assert_eq!(disc_info_id("a.iso", &h).as_deref(), Some("GALE01"));
        assert_eq!(disc_info_from_header(&h).unwrap().name, "WIND WAKER");
        assert_eq!(disc_info_id("a.gcm", &h).as_deref(), Some("GALE01"));
        let mut psp = h.clone();
        psp[0x1C] = 0;
        assert_eq!(disc_info_id("a.iso", &psp), None);
        assert_eq!(disc_info_id("a.iso", &h[..10]), None);
        assert_eq!(disc_info_id("a.gcz", &h), None);
        let mut lower = h;
        lower[0] = b'g';
        assert_eq!(disc_info_from_header(&lower), None);
    }

    #[test]
    fn parses_ciso_and_rvz_containers() {
        let mut ciso = vec![0u8; 0x8000];
        ciso[..4].copy_from_slice(b"CISO");
        ciso[8] = 1;
        ciso.extend(gc_header(b"GZLP01"));
        assert_eq!(disc_info_id("z.ciso", &ciso).as_deref(), Some("GZLP01"));
        ciso[8] = 0;
        assert_eq!(disc_info_id("z.ciso", &ciso), None);

        let mut rvz = vec![0u8; 0x58];
        rvz[..4].copy_from_slice(b"RVZ\x01");
        rvz[0x4B] = 1;
        rvz.extend(gc_header(b"GM4E01"));
        assert_eq!(disc_info_id("m.rvz", &rvz).as_deref(), Some("GM4E01"));
        rvz[0x4B] = 2; // Wii disc
        assert_eq!(disc_info_id("m.rvz", &rvz), None);
        assert_eq!(header_read_len("m.rvz"), 0xB8);
        assert_eq!(header_read_len("z.ciso"), 0x8060);
        assert_eq!(header_read_len("a.iso"), 0x60);
    }

    #[test]
    fn maps_regions_and_builds_gametdb_urls() {
        assert_eq!(gametdb_region("GALE01"), "US");
        assert_eq!(gametdb_region("GZLP01"), "EN");
        assert_eq!(gametdb_region("GZLJ01"), "JA");
        assert_eq!(gametdb_region("GZLD01"), "DE");
        assert_eq!(gametdb_region("GZLK01"), "KO");
        assert_eq!(
            gametdb_urls("GALE01"),
            vec![
                "https://art.gametdb.com/wii/cover/US/GALE01.png",
                "https://art.gametdb.com/wii/cover/EN/GALE01.png",
            ]
        );
        assert_eq!(
            gametdb_urls("GZLF01"),
            vec![
                "https://art.gametdb.com/wii/cover/FR/GZLF01.png",
                "https://art.gametdb.com/wii/cover/EN/GZLF01.png",
                "https://art.gametdb.com/wii/cover/US/GZLF01.png",
            ]
        );
    }

    fn doc(t: &str, wide: Option<&str>, img: Option<&str>) -> EuDoc {
        EuDoc {
            title: Some(t.into()),
            image_url: img.map(Into::into),
            image_url_h2x1_s: wide.map(Into::into),
        }
    }

    const WIDE: &str = "https://www.nintendo.com/eu/media/images/10_share_images/games_15/gamecube_12/SI_GCN_Pikmin_image500w.jpg";

    #[test]
    fn builds_wide_candidates_in_order() {
        let stem = "https://www.nintendo.com/eu/media/images/10_share_images/games_15/gamecube_12/SI_GCN_Pikmin";
        assert_eq!(
            wide_candidates(WIDE),
            [
                format!("{stem}_image1600w.jpg"),
                format!("{stem}.jpg"),
                format!("{stem}_image1280w.jpg"),
                WIDE.to_string(),
            ]
        );
        assert_eq!(wide_candidates("https://x/y.jpg"), ["https://x/y.jpg"]);
    }

    #[test]
    fn wide_match_is_exact_not_fuzzy() {
        let docs = vec![
            doc("Pikmin 2", Some("https://www.nintendo.com/p2_image500w.jpg"), None),
            doc("The Legend of Zelda: The Wind Waker", Some(WIDE), None),
        ];
        assert!(pick_eu_wide(&docs, "Pikmin").is_empty());
        assert_eq!(pick_eu_wide(&docs, "Pikmin 2").len(), 4);
        assert_eq!(pick_eu_wide(&docs, "Legend of Zelda - The Wind Waker").len(), 4);
        assert_eq!(
            pick_eu_wide(&docs, "The Legend of Zelda: The Wind Waker").len(),
            4
        );
        assert_eq!(pick_eu_wide(&docs, "legend of zelda the wind waker").len(), 4);
        assert_eq!(title_match_key("The Pikmin"), title_match_key("Pikmin"));
    }

    #[test]
    fn packshot_only_for_exact_title_and_packshot_dir() {
        let pack = "https://www.nintendo.com/eu/media/images/05_packshots/g/PS_GCN_Pikmin_image500w.jpg";
        let teaser = "https://www.nintendo.com/eu/media/images/03_teaser_module_1_square/x/TM_Pikmin_image300w.jpg";
        let docs = vec![doc("Pikmin 2", None, Some(pack)), doc("Pikmin", None, Some(teaser))];
        assert!(pick_eu_packshot(&docs, "Pikmin").is_empty());
        assert_eq!(pick_eu_packshot(&docs, "Pikmin 2"), [pack]);
    }

    #[test]
    fn orders_wide_before_portrait_sources() {
        let v = |s: &str| vec![s.to_string()];
        let (urls, label) = order_sources([
            ("NintendoEU-wide", v("w")),
            ("GameTDB", v("tdb")),
            ("NintendoEU-packshot", v("ps")),
            ("Libretro", vec!["lr".into(), "w".into()]),
        ]);
        assert_eq!(urls, ["w", "tdb", "ps", "lr"]);
        assert_eq!(label, "dynamic:NintendoEU-wide+GameTDB+NintendoEU-packshot+Libretro");
        let (urls, label) = order_sources([("", vec![]), ("", vec![]), ("", vec![]), ("", vec![])]);
        assert!(urls.is_empty());
        assert_eq!(label, "dynamic:none");
    }

    #[test]
    fn folder_decides_ambiguous_iso() {
        assert!(is_disc_image_name("game.iso") && is_disc_image_name("g.rvz"));
        assert!(!is_disc_image_name("game.gba"));
    }

    #[test]
    fn parses_wiitdb_list() {
        let txt = "TITLES = https://www.gametdb.com (type: Wii language: EN version: 1)\n\
                   GZLE01 = The Legend of Zelda: The Wind Waker\n\
                   GPIP01 = Pikmin\n\
                   007E01 = Auto Erase Disc\n\
                   AB = short\n\
                   GALE01 = \n";
        let m = parse_wiitdb(txt);
        assert_eq!(m.len(), 3);
        assert_eq!(m["GZLE01"], "The Legend of Zelda: The Wind Waker");
        assert_eq!(m["GPIP01"], "Pikmin");
    }

    #[test]
    fn title_from_id_beats_file_name_and_dedupes() {
        let c = title_candidates(
            Some("The Legend of Zelda: The Wind Waker"),
            Some("ZELDA THE WIND WAKER"),
            "Wind Waker",
        );
        assert_eq!(c.len(), 3);
        assert_eq!(c[0], "The Legend of Zelda: The Wind Waker");
        let same = title_candidates(Some("Pikmin"), Some("PIKMIN"), "pikmin");
        assert_eq!(same, ["Pikmin"]);
        assert_eq!(title_candidates(None, None, "Wind Waker"), ["Wind Waker"]);
    }

    #[test]
    fn catalogue_title_matches_list_title_variants() {
        let docs = vec![
            doc("Pikmin 2", Some("https://www.nintendo.com/p2_image500w.jpg"), None),
            doc("The Legend of Zelda: The Wind Waker", Some(WIDE), None),
            doc("Mario & Luigi", Some(WIDE), None),
        ];
        for t in [
            "Legend of Zelda, The: The Wind Waker",
            "The Legend of Zelda - The Wind Waker",
            "THE LEGEND OF ZELDA: THE WIND WAKER",
        ] {
            assert_eq!(pick_eu_wide(&docs, t).len(), 4, "{t}");
        }
        assert_eq!(pick_eu_wide(&docs, "Mario and Luigi").len(), 4);
        assert!(pick_eu_wide(&docs, "Pikmin").is_empty());
        assert!(pick_eu_wide(&docs, "Wind Waker").is_empty());
    }
}
