#!/usr/bin/env python3
"""
Cross-platform cover downloader, normalizer, and deployer for Kanso
(macOS, Linux, and Windows).

Sources (in priority order):
  1. Curated assets/cover_catalog.json + Switch TID lookups (Nintendo EU CleanArt, US Store, titledb)
  2. SteamGridDB API v2 (--sgdb-key or SGDB_API_KEY env var) — great for ROM hacks & all consoles
  3. PokéHarbor WP REST API (free, zero-key dynamic Pokémon ROM-hack artwork search)
  4. Libretro Thumbnails (free, zero-key boxart/title art across GBA/GBC/GB/NDS/3DS/PSP/PS1/SNES/NES/N64/MD/DC/GC/Wii/Switch)
  5. Nintendo of Europe CleanArt title search

Deployment targets:
  - --sd <mount_path>   Scan <sd>/games & <sd>/roms, write <sd>/kanso/covers/ (+ kanso.nro with --deploy-nro)
  - --usb               Scan & upload via USB MTP (NS2xUSBDirect) using libusb-1.0
"""

import argparse
import ctypes
import ctypes.util
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CATALOG_PATH = os.path.join(ROOT, "assets", "cover_catalog.json")

VID, PID = 0x057E, 0x201D
EP_OUT, EP_IN = 0x01, 0x81
STORAGE_ID, ROOT_HANDLE = 0x10001, 0xFFFFFFFF
BROWSER_UA = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) "
    "AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36"
)

PLATFORM_EXTS = {
    ".nsp": "switch",
    ".nsz": "switch",
    ".xci": "switch",
    ".nup": "switch",
    ".gba": "gba",
    ".gbc": "gbc",
    ".gb": "gb",
    ".nds": "nds",
    ".dsi": "nds",
    ".3ds": "3ds",
    ".cia": "3ds",
    ".cci": "3ds",
    ".iso": "psp",
    ".cso": "psp",
    ".pbp": "psp",
    ".chd": "ps1",
    ".cue": "ps1",
    ".m3u": "ps1",
    ".sfc": "snes",
    ".smc": "snes",
    ".nes": "nes",
    ".z64": "n64",
    ".n64": "n64",
    ".v64": "n64",
    ".md": "md",
    ".gen": "md",
    ".smd": "md",
    ".gdi": "dreamcast",
    ".cdi": "dreamcast",
    ".rvz": "gamecube",
    ".gcz": "gamecube",
    ".wbfs": "wii",
}

PLATFORM_FOLDER_ALIASES = {
    "switch": "switch",
    "switch1": "switch",
    "switch2": "switch",
    "ns": "switch",
    "gba": "gba",
    "gbc": "gbc",
    "gb": "gb",
    "nds": "nds",
    "ds": "nds",
    "dsi": "nds",
    "3ds": "3ds",
    "psp": "psp",
    "ps1": "ps1",
    "psx": "ps1",
    "snes": "snes",
    "sfc": "snes",
    "nes": "nes",
    "n64": "n64",
    "md": "md",
    "genesis": "md",
    "megadrive": "md",
    "dreamcast": "dreamcast",
    "dc": "dreamcast",
    "gamecube": "gamecube",
    "gc": "gamecube",
    "wii": "wii",
}

IGNORED_CATEGORY_DIRS = set(PLATFORM_FOLDER_ALIASES.keys()) | {
    "games",
    "roms",
    "saves",
    "states",
    "exefs",
    "romfs",
}

LIBRETRO_REPOS = {
    "switch": "Nintendo_-_Nintendo_Switch",
    "gba": "Nintendo_-_Game_Boy_Advance",
    "gbc": "Nintendo_-_Game_Boy_Color",
    "gb": "Nintendo_-_Game_Boy",
    "nds": "Nintendo_-_Nintendo_DS",
    "3ds": "Nintendo_-_Nintendo_3DS",
    "psp": "Sony_-_PlayStation_Portable",
    "ps1": "Sony_-_PlayStation",
    "snes": "Nintendo_-_Super_Nintendo_Entertainment_System",
    "nes": "Nintendo_-_Nintendo_Entertainment_System",
    "n64": "Nintendo_-_Nintendo_64",
    "md": "Sega_-_Mega_Drive_-_Genesis",
    "dreamcast": "Sega_-_Dreamcast",
    "gamecube": "Nintendo_-_GameCube",
    "wii": "Nintendo_-_Wii",
}

POKEHARBOR_SKIP_URL_PARTS = (
    "2023/07/Pokemon-Unbound-GBA",
    "Pokemon-Radical-Red-1",
)


def slugify(title: str) -> str:
    trans = str.maketrans(
        "éèêëáàâäóòôöúùûüíìîïÉÈÊËÁÀÂÄÓÒÔÖÚÙÛÜÍÌÎÏ",
        "eeeeaaaaoooouuuuiiiiEEEEAAAAOOOOUUUUIIII",
    )
    s = title.translate(trans).replace("'", "").replace("’", "")
    return re.sub(r"[^a-zA-Z0-9]+", "-", s.lower()).strip("-")


def strip_exif_to_jfif(jpg_bytes: bytes) -> bytes:
    if jpg_bytes[:2] != b"\xff\xd8":
        return jpg_bytes
    out = bytearray(jpg_bytes[:2])
    i = 2
    while i < len(jpg_bytes):
        if jpg_bytes[i] != 0xFF:
            out.extend(jpg_bytes[i:])
            break
        marker = jpg_bytes[i + 1]
        if marker == 0xDA:
            out.extend(jpg_bytes[i:])
            break
        if marker in (0xD8, 0xD9, 0x00) or (0xD0 <= marker <= 0xD7):
            out.extend(jpg_bytes[i : i + 2])
            i += 2
            continue
        seg_len = int.from_bytes(jpg_bytes[i + 2 : i + 4], "big")
        if marker != 0xE1:
            out.extend(jpg_bytes[i : i + 2 + seg_len])
        i += 2 + seg_len
    return bytes(out)


def canonical_tid(tid_hex: str) -> str:
    tid_int = int(tid_hex, 16)
    if (tid_int & 0xFFF) == 0x800:
        tid_int &= ~0xFFF
    return f"{tid_int:016x}"


def image_dims(raw: bytes):
    if raw[:8] == b"\x89PNG\r\n\x1a\n" and len(raw) >= 24:
        return struct.unpack(">II", raw[16:24])
    if raw[:2] == b"\xff\xd8":
        i = 2
        while i + 4 <= len(raw):
            if raw[i] != 0xFF:
                break
            m = raw[i + 1]
            if m in (0xD8, 0xD9, 0x00) or (0xD0 <= m <= 0xD7):
                i += 2
                continue
            if m in (0xC0, 0xC1, 0xC2) and i + 9 <= len(raw):
                h, w = struct.unpack(">HH", raw[i + 5 : i + 9])
                return (w, h)
            seg_len = struct.unpack(">H", raw[i + 2 : i + 4])[0]
            i += 2 + seg_len
    return None


def clean_display_title(query: str) -> str:
    exts_re = "|".join(re.escape(ext.lstrip(".")) for ext in PLATFORM_EXTS)
    stripped = re.sub(rf"\.(?:{exts_re}|nro)$", "", query.strip(), flags=re.I)
    stripped = re.sub(r"\[[^\]]*\]|\([^\)]*\)", "", stripped).strip()
    stripped = re.sub(r"\s+v\d+(?:\.\d+)*(?:-[A-Za-z0-9]+)?$", "", stripped, flags=re.I)
    stripped = re.sub(r"\s{2,}", " ", stripped).strip(" -_")
    return stripped or query.strip()


def clean_query_slug(query: str) -> str:
    return slugify(clean_display_title(query))


def infer_platform_from_filename(name: str):
    ext = os.path.splitext(name.lower())[1]
    return PLATFORM_EXTS.get(ext)


def expand_eu_highres(url: str) -> list:
    if not url or "www.nintendo.com" not in url:
        return [url] if url else []
    candidates = []
    orig = re.sub(r"_image\d+w\.", ".", url)
    large = re.sub(r"_image\d+w\.", "_image1600w.", url)
    for u in (orig, large, url):
        if u and u not in candidates:
            candidates.append(u)
    return candidates


def query_nintendo_eu(tids: list) -> dict:
    """Batch-query Nintendo Europe CleanArt Solr API for official 16:9 & 2:1 EU banners."""
    out = {}
    unique = [t.lower() for t in dict.fromkeys(tids) if t]
    for i in range(0, len(unique), 40):
        chunk = unique[i : i + 40]
        fq = "application_id_s:(" + " OR ".join(chunk) + ")"
        params = urllib.parse.urlencode(
            {
                "q": "*",
                "fq": fq,
                "fl": "application_id_s,image_url_h16x9_s,image_url_h2x1_s,title,type",
                "rows": str(len(chunk) * 10),
                "wt": "json",
            }
        )
        url = f"https://searching.nintendo-europe.com/en/select?{params}"
        try:
            req = urllib.request.Request(url, headers={"User-Agent": BROWSER_UA})
            with urllib.request.urlopen(req, timeout=12) as resp:
                data = json.loads(resp.read().decode("utf-8"))
        except Exception as exc:
            print(f"WARN EU Solr lookup failed: {exc}", file=sys.stderr)
            continue
        for doc in data.get("response", {}).get("docs", []):
            if doc.get("type") != "GAME":
                continue
            tid = (doc.get("application_id_s") or "").lower()
            if not tid:
                continue
            h16 = doc.get("image_url_h16x9_s") or ""
            h2x1 = doc.get("image_url_h2x1_s") or ""
            h16_urls = expand_eu_highres(h16) if h16.startswith("https://www.nintendo.com/") else []
            h2x1_urls = expand_eu_highres(h2x1) if h2x1.startswith("https://www.nintendo.com/") else []
            if (h16_urls or h2x1_urls) and tid not in out:
                out[tid] = {"h16x9": h16_urls, "h2x1": h2x1_urls}
    return out


def search_nintendo_eu_by_title(title: str, slug: str) -> list:
    """Search Nintendo Europe CleanArt Solr API by title when no TitleID is available."""
    if not slug:
        return []
    params = urllib.parse.urlencode(
        {
            "q": title,
            "fq": "type:GAME",
            "fl": "title,image_url_h16x9_s,image_url_h2x1_s",
            "rows": "6",
            "wt": "json",
        }
    )
    url = f"https://searching.nintendo-europe.com/en/select?{params}"
    try:
        req = urllib.request.Request(url, headers={"User-Agent": BROWSER_UA})
        with urllib.request.urlopen(req, timeout=10) as resp:
            data = json.loads(resp.read().decode("utf-8"))
    except Exception:
        return []

    q_tokens = set(slug.split("-"))
    best_urls = []
    best_score = 0.0
    for doc in data.get("response", {}).get("docs", []):
        doc_title = doc.get("title") or ""
        doc_slug = slugify(doc_title)
        if not doc_slug:
            continue
        doc_tokens = set(doc_slug.split("-"))
        overlap = len(q_tokens & doc_tokens) / max(len(q_tokens | doc_tokens), 1)
        if doc_slug == slug:
            score = 1.0
        elif slug in doc_slug or doc_slug in slug:
            score = 0.90
        elif overlap >= 0.75:
            score = overlap
        else:
            continue
        if score > best_score:
            cand = []
            h16 = doc.get("image_url_h16x9_s") or ""
            h2x1 = doc.get("image_url_h2x1_s") or ""
            if h16.startswith("https://www.nintendo.com/"):
                cand.extend(expand_eu_highres(h16))
            if h2x1.startswith("https://www.nintendo.com/"):
                cand.extend(expand_eu_highres(h2x1))
            if cand:
                best_score = score
                best_urls = cand
    return list(dict.fromkeys(best_urls))


def fetch_us_store_banner_url(tid: str):
    """Fetch official Nintendo US store page (never HK/CN) and return high-res assets.nintendo.com URL."""
    page_url = f"https://ec.nintendo.com/apps/{tid.upper()}/US"
    try:
        req = urllib.request.Request(page_url, headers={"User-Agent": BROWSER_UA})
        with urllib.request.urlopen(req, timeout=10) as resp:
            html = resp.read().decode("utf-8", errors="ignore")
    except Exception:
        return None
    m = re.search(
        r"(https://assets\.nintendo\.com/image/upload/[^\"'\\]+/store/software/switch2?/\d+/[0-9a-f]+)",
        html,
    )
    if not m:
        return None
    asset_url = m.group(1)
    return re.sub(
        r"(https://assets\.nintendo\.com/image/upload/)(?:[^/]+/)+?(store/software/)",
        r"\1c_fill,w_1920,h_1080/q_92/f_jpg/\2",
        asset_url,
    )


_TITLEDB_CACHE = {}


def fetch_titledb_eu_url(tid: str):
    """Fallback to blawar/titledb EU/EN regional lists (GB, DE, US — never CN/HK/JP)."""
    tid_u = tid.upper()
    for list_name in ("GB.en.json", "DE.de.json", "US.en.json"):
        if list_name not in _TITLEDB_CACHE:
            u = f"https://raw.githubusercontent.com/blawar/titledb/master/{list_name}"
            try:
                req = urllib.request.Request(u, headers={"User-Agent": BROWSER_UA})
                with urllib.request.urlopen(req, timeout=20) as resp:
                    raw = json.loads(resp.read().decode("utf-8"))
                by_id = {}
                for item in raw.values():
                    if isinstance(item, dict) and item.get("id") and item.get("bannerUrl"):
                        by_id[item["id"].upper()] = item["bannerUrl"]
                _TITLEDB_CACHE[list_name] = by_id
            except Exception as exc:
                print(f"WARN titledb {list_name} fetch failed: {exc}", file=sys.stderr)
                _TITLEDB_CACHE[list_name] = {}
        hit = _TITLEDB_CACHE[list_name].get(tid_u)
        if hit:
            return hit
    return None


def search_steamgriddb(title: str, slug: str, api_key: str) -> list:
    """Search SteamGridDB v2 API for wide landscape Heroes or Grids (requires API key)."""
    if not api_key or not title:
        return []
    headers = {"Authorization": f"Bearer {api_key}", "User-Agent": BROWSER_UA}
    search_url = f"https://www.steamgriddb.com/api/v2/search/autocomplete/{urllib.parse.quote(title)}"
    try:
        req = urllib.request.Request(search_url, headers=headers)
        with urllib.request.urlopen(req, timeout=10) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
    except Exception:
        return []
    if not payload.get("success") or not payload.get("data"):
        return []

    q_tokens = set(slug.split("-"))
    best_id = None
    best_score = 0.0
    for item in payload["data"][:8]:
        name_slug = slugify(item.get("name") or "")
        if not name_slug:
            continue
        i_tokens = set(name_slug.split("-"))
        overlap = len(q_tokens & i_tokens) / max(len(q_tokens | i_tokens), 1)
        if name_slug == slug:
            score = 1.0
        elif slug in name_slug or name_slug in slug:
            score = 0.88
        elif overlap >= 0.70:
            score = overlap
        else:
            continue
        if score > best_score:
            best_score = score
            best_id = item.get("id")
    if not best_id:
        return []

    urls = []
    for endpoint in (
        f"https://www.steamgriddb.com/api/v2/heroes/game/{best_id}?nsfw=false&epilepsy=false",
        f"https://www.steamgriddb.com/api/v2/grids/game/{best_id}?dimensions=920x430,460x215&nsfw=false&epilepsy=false",
    ):
        try:
            req = urllib.request.Request(endpoint, headers=headers)
            with urllib.request.urlopen(req, timeout=10) as resp:
                art = json.loads(resp.read().decode("utf-8"))
            if art.get("success"):
                items = sorted(
                    art.get("data") or [],
                    key=lambda x: (x.get("width", 0) * x.get("height", 0)),
                    reverse=True,
                )
                for row in items[:4]:
                    u = row.get("url")
                    if u and u not in urls:
                        urls.append(u)
        except Exception:
            continue
    return urls


def search_pokeharbor_hack(title: str, slug: str) -> list:
    """Dynamically search PokéHarbor WP REST API for Pokémon ROM-hack featured artwork."""
    stop_tokens = {"pokemon", "rom", "hack", "version", "edition", "gba", "gbc", "nds", "ds"}
    q_tokens_all = set(slug.split("-"))
    q_tokens = {t for t in q_tokens_all if t and t not in stop_tokens}
    if not q_tokens:
        q_tokens = q_tokens_all

    endpoints = [
        "https://www.pokeharbor.com/wp-json/wp/v2/posts?"
        + urllib.parse.urlencode({"slug": slug, "_embed": "wp:featuredmedia"}),
        "https://www.pokeharbor.com/wp-json/wp/v2/posts?"
        + urllib.parse.urlencode({"search": title, "per_page": "15", "_embed": "wp:featuredmedia"}),
    ]
    posts = []
    for url in endpoints:
        try:
            req = urllib.request.Request(url, headers={"User-Agent": BROWSER_UA})
            with urllib.request.urlopen(req, timeout=12) as resp:
                chunk = json.loads(resp.read().decode("utf-8"))
            if isinstance(chunk, list) and chunk:
                posts = chunk
                # If exact slug endpoint hit, prefer it immediately unless filtered below
                if "slug=" in url:
                    break
        except Exception:
            continue

    scored = []
    for post in posts if isinstance(posts, list) else []:
        raw_post_title = re.sub(r"<[^>]+>", "", (post.get("title") or {}).get("rendered") or "")
        post_slug = slugify(raw_post_title)
        if not post_slug:
            continue
        post_tokens_all = set(post_slug.split("-"))
        post_tokens = {t for t in post_tokens_all if t and t not in stop_tokens} or post_tokens_all

        inter = len(q_tokens & post_tokens)
        recall = inter / max(len(q_tokens), 1)
        jaccard = inter / max(len(q_tokens | post_tokens), 1)
        if slug == post_slug:
            score = 1.0
        elif recall >= 0.99 and jaccard >= 0.55:
            score = 0.85 + jaccard * 0.14
        elif recall >= 0.75 and jaccard >= 0.50:
            score = 0.70 + jaccard * 0.20
        else:
            continue

        media_list = (post.get("_embedded") or {}).get("wp:featuredmedia") or []
        for media in media_list:
            src_url = media.get("source_url") or ""
            if not src_url or any(skip in src_url for skip in POKEHARBOR_SKIP_URL_PARTS):
                continue
            mw = ((media.get("media_details") or {}).get("width")) or 0
            if mw and mw < 200:
                continue
            scored.append((score, src_url))

    scored.sort(key=lambda x: x[0], reverse=True)
    return list(dict.fromkeys(u for _, u in scored))


def libretro_sanitize_title(title: str) -> str:
    # Libretro Thumbnails naming: ":" -> " - " and [&*/?<>\|"] -> "_"
    s = re.sub(r"\s*:\s*", " - ", title.strip())
    s = re.sub(r'[&*/?<>\\|"]', "_", s)
    return re.sub(r"\s{2,}", " ", s).strip()


def probe_http_head(url: str) -> bool:
    try:
        req = urllib.request.Request(url, method="HEAD", headers={"User-Agent": BROWSER_UA})
        with urllib.request.urlopen(req, timeout=6) as resp:
            return 200 <= resp.status < 300
    except Exception:
        return False


def search_libretro_thumbnails(title: str, platform: str) -> list:
    """Resolve official boxart / title screen via Libretro Thumbnails GitHub repository."""
    if not platform or platform not in LIBRETRO_REPOS:
        return []
    repo = LIBRETRO_REPOS[platform]
    clean_name = libretro_sanitize_title(title)
    if not clean_name:
        return []

    variants = []
    has_region = bool(re.search(r"\((USA|Europe|World|Japan|En|De|Fr)\b", clean_name, re.I))
    if has_region:
        variants.append(clean_name)
    else:
        for reg in ("USA", "Europe", "USA, Europe", "World"):
            variants.append(f"{clean_name} ({reg})")
        variants.append(clean_name)

    for folder in ("Named_Boxarts", "Named_Titles"):
        for cand in variants:
            url = (
                f"https://raw.githubusercontent.com/libretro-thumbnails/{repo}/master/"
                f"{folder}/{urllib.parse.quote(cand)}.png"
            )
            if probe_http_head(url):
                return [url]
    return []


def is_pokemon_or_hack_candidate(title: str, slug: str, platform: str) -> bool:
    if platform in ("gba", "gbc", "gb", "nds", "3ds"):
        return True
    lower = f"{title} {slug}".lower()
    return any(
        kw in lower
        for kw in ("pokemon", "hack", "unbound", "emerald", "firered", "platinum", "crystal", "redux")
    )


def resolve_catalog_entry_urls(entry: dict, tid: str, eu_cache: dict, sgdb_key: str) -> list:
    candidates = []
    eu_entry = eu_cache.get(tid, {})
    for u in eu_entry.get("h16x9", []):
        if u not in candidates:
            candidates.append(u)
    cat_url = entry.get("url") or ""
    if "assets.nintendo.com/image/upload/" in cat_url:
        hi_assets = re.sub(
            r"(https://assets\.nintendo\.com/image/upload/)(?:[^/]+/)+?(store/software/)",
            r"\1c_fill,w_1920,h_1080/q_92/f_jpg/\2",
            cat_url,
        )
        if hi_assets not in candidates:
            candidates.append(hi_assets)
    for u in eu_entry.get("h2x1", []):
        if u not in candidates:
            candidates.append(u)
    if "www.nintendo.com" in cat_url:
        for u in expand_eu_highres(cat_url):
            if u not in candidates:
                candidates.append(u)
    if tid:
        us_url = fetch_us_store_banner_url(tid)
        if us_url and us_url not in candidates:
            candidates.append(us_url)
    if cat_url and "cdn2.steamgriddb.com" not in cat_url and cat_url not in candidates:
        candidates.append(cat_url)
    if tid:
        tdb_url = fetch_titledb_eu_url(tid)
        if tdb_url and tdb_url not in candidates:
            candidates.append(tdb_url)
    if cat_url and cat_url not in candidates:
        candidates.append(cat_url)
    if not candidates and sgdb_key:
        for u in search_steamgriddb(entry.get("title") or "", entry.get("slug") or "", sgdb_key):
            if u not in candidates:
                candidates.append(u)
    return candidates


def resolve_dynamic_urls(
    title: str,
    slug: str,
    tid: str,
    platform: str,
    eu_cache: dict,
    sgdb_key: str,
    online_search: bool,
) -> tuple:
    """Resolve uncatalogued Switch/ROM/ROM-hack cover URLs dynamically; returns (urls, source_label)."""
    candidates = []
    sources = []

    if tid:
        eu_entry = eu_cache.get(tid, {})
        for u in eu_entry.get("h16x9", []) + eu_entry.get("h2x1", []):
            if u not in candidates:
                candidates.append(u)
                sources.append("NintendoEU")
        us_url = fetch_us_store_banner_url(tid)
        if us_url and us_url not in candidates:
            candidates.append(us_url)
            sources.append("NintendoUS")
        tdb_url = fetch_titledb_eu_url(tid)
        if tdb_url and tdb_url not in candidates:
            candidates.append(tdb_url)
            sources.append("TitleDB")

    if not online_search:
        return candidates, "+".join(dict.fromkeys(sources)) or "none"

    if sgdb_key:
        sgdb_urls = search_steamgriddb(title, slug, sgdb_key)
        if sgdb_urls:
            for u in sgdb_urls:
                if u not in candidates:
                    candidates.append(u)
            sources.append("SteamGridDB")

    if is_pokemon_or_hack_candidate(title, slug, platform):
        ph_urls = search_pokeharbor_hack(title, slug)
        if ph_urls:
            for u in ph_urls:
                if u not in candidates:
                    candidates.append(u)
            sources.append("PokeHarbor")

    if platform and platform != "switch":
        lr_urls = search_libretro_thumbnails(title, platform)
        if lr_urls:
            for u in lr_urls:
                if u not in candidates:
                    candidates.append(u)
            sources.append("Libretro")

    if not candidates and (platform in ("switch", None, "")):
        eu_title_urls = search_nintendo_eu_by_title(title, slug)
        if eu_title_urls:
            for u in eu_title_urls:
                if u not in candidates:
                    candidates.append(u)
            sources.append("NintendoEU")

    return candidates, "+".join(dict.fromkeys(sources)) or "none"


def normalize_image_to_jpeg(raw: bytes, dst_jpg: str, width: int, height: int):
    """Cross-platform cover normalization (Pillow -> ImageMagick -> ffmpeg -> macOS AppKit)."""
    with tempfile.TemporaryDirectory() as td:
        src = os.path.join(td, "src")
        with open(src, "wb") as f:
            f.write(raw)

        converted = False
        # 1. Cross-platform Pillow (recommended for Windows/Linux/macOS)
        try:
            from PIL import Image, ImageOps

            with Image.open(src) as img:
                rgba = img.convert("RGBA")
                fitted = ImageOps.fit(
                    rgba, (width, height), method=Image.Resampling.LANCZOS, centering=(0.5, 0.5)
                )
                bg = Image.new("RGBA", (width, height), (14, 14, 15, 255))
                bg.alpha_composite(fitted)
                bg.convert("RGB").save(dst_jpg, format="JPEG", quality=92, progressive=False)
                converted = True
        except ImportError:
            pass

        # 2. ImageMagick (cross-platform CLI)
        if not converted:
            magick = shutil.which("magick") or shutil.which("convert")
            if magick:
                cmd = [
                    magick,
                    src,
                    "-background",
                    "#0E0E0F",
                    "-alpha",
                    "remove",
                    "-resize",
                    f"{width}x{height}^",
                    "-gravity",
                    "center",
                    "-extent",
                    f"{width}x{height}",
                    "-quality",
                    "92",
                    "-interlace",
                    "none",
                    dst_jpg,
                ]
                subprocess.run(cmd, check=True)
                converted = True

        # 3. ffmpeg (cross-platform CLI)
        if not converted:
            ffmpeg = shutil.which("ffmpeg")
            if ffmpeg:
                vf = (
                    f"scale={width}:{height}:force_original_aspect_ratio=increase,"
                    f"crop={width}:{height}"
                )
                subprocess.run(
                    [ffmpeg, "-y", "-loglevel", "error", "-i", src, "-vf", vf, "-q:v", "2", dst_jpg],
                    check=True,
                )
                converted = True

        # 4. macOS native AppKit fallback (zero external dependencies on macOS)
        if not converted and sys.platform == "darwin" and shutil.which("swift"):
            swift_code = """
import Cocoa
let args = CommandLine.arguments
let src = args[1]
let dst = args[2]
let tw = Int(args[3])!
let th = Int(args[4])!
let srcImg = NSImage(contentsOfFile: src)!
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: tw, pixelsHigh: th,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
)!
rep.size = NSSize(width: tw, height: th)
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)!
NSColor(red: 14.0/255.0, green: 14.0/255.0, blue: 15.0/255.0, alpha: 1.0).setFill()
NSRect(x: 0, y: 0, width: tw, height: th).fill()
let sw = srcImg.size.width, sh = srcImg.size.height
let scale = max(CGFloat(tw) / sw, CGFloat(th) / sh)
let dw = sw * scale, dh = sh * scale
srcImg.draw(
    in: NSRect(x: (CGFloat(tw) - dw) / 2.0, y: (CGFloat(th) - dh) / 2.0, width: dw, height: dh),
    from: .zero, operation: .sourceOver, fraction: 1.0
)
NSGraphicsContext.restoreGraphicsState()
let out = rep.representation(using: .jpeg, properties: [.compressionFactor: 0.92])!
try! out.write(to: URL(fileURLWithPath: dst))
"""
            subprocess.run(["swift", "-e", swift_code, src, dst_jpg, str(width), str(height)], check=True)
            converted = True

        if not converted:
            raise RuntimeError(
                "No image backend available. Install Pillow (`pip install pillow`) or ImageMagick/ffmpeg."
            )

    with open(dst_jpg, "rb") as f:
        cleaned = strip_exif_to_jfif(f.read())
    with open(dst_jpg, "wb") as f:
        f.write(cleaned)


def fetch_and_normalize_cover(urls: list, dst_jpg: str, width: int, height: int):
    last_err = None
    raw = None
    used_url = None
    for url in urls:
        try:
            req = urllib.request.Request(url, headers={"User-Agent": BROWSER_UA})
            with urllib.request.urlopen(req, timeout=15) as resp:
                raw = resp.read()
            used_url = url
            break
        except Exception as exc:
            last_err = exc
    if raw is None or used_url is None:
        raise last_err or RuntimeError("No candidate cover URL succeeded")

    src_dims = image_dims(raw)
    normalize_image_to_jpeg(raw, dst_jpg, width, height)
    return src_dims, used_url


def load_libusb():
    """Load libusb-1.0 across macOS, Linux, and Windows."""
    found = ctypes.util.find_library("usb-1.0")
    candidates = [found] if found else []
    if sys.platform == "darwin":
        candidates.extend(
            [
                "/opt/homebrew/lib/libusb-1.0.dylib",
                "/usr/local/lib/libusb-1.0.dylib",
            ]
        )
    elif sys.platform.startswith("linux"):
        candidates.extend(
            [
                "libusb-1.0.so.0",
                "libusb-1.0.so",
                "/usr/lib/x86_64-linux-gnu/libusb-1.0.so.0",
                "/usr/lib/aarch64-linux-gnu/libusb-1.0.so.0",
                "/usr/lib/libusb-1.0.so.0",
            ]
        )
    elif sys.platform == "win32":
        candidates.extend(["libusb-1.0.dll"])

    for path in candidates:
        if not path:
            continue
        try:
            return ctypes.CDLL(path)
        except OSError:
            continue

    raise RuntimeError(
        "libusb-1.0 shared library not found. Install libusb (`brew install libusb`, "
        "`sudo apt install libusb-1.0-0`, or place libusb-1.0.dll on PATH), or use `--sd <mount_path>`."
    )


class SwitchMtp:
    def __init__(self):
        self.lib = load_libusb()
        self.lib.libusb_init.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
        self.lib.libusb_exit.argtypes = [ctypes.c_void_p]
        self.lib.libusb_open_device_with_vid_pid.argtypes = [
            ctypes.c_void_p,
            ctypes.c_uint16,
            ctypes.c_uint16,
        ]
        self.lib.libusb_open_device_with_vid_pid.restype = ctypes.c_void_p
        self.lib.libusb_close.argtypes = [ctypes.c_void_p]
        self.lib.libusb_claim_interface.argtypes = [ctypes.c_void_p, ctypes.c_int]
        self.lib.libusb_release_interface.argtypes = [ctypes.c_void_p, ctypes.c_int]
        self.lib.libusb_bulk_transfer.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ubyte,
            ctypes.c_char_p,
            ctypes.c_int,
            ctypes.POINTER(ctypes.c_int),
            ctypes.c_uint,
        ]
        self.ctx = ctypes.c_void_p()
        assert self.lib.libusb_init(ctypes.byref(self.ctx)) == 0
        self.dev = self.lib.libusb_open_device_with_vid_pid(self.ctx, VID, PID)
        if not self.dev:
            self.lib.libusb_exit(self.ctx)
            raise RuntimeError("Switch 2 USB MTP device (057e:201d) not open")
        if self.lib.libusb_claim_interface(self.dev, 0) != 0:
            self.lib.libusb_close(self.dev)
            self.lib.libusb_exit(self.ctx)
            raise RuntimeError("Cannot claim USB MTP interface 0")
        self.tid = 0

    def __enter__(self):
        self.cmd(0x1002, (1,))
        _, code, _ = self.recv()
        assert code == 0x2001
        return self

    def __exit__(self, *_):
        try:
            self.cmd(0x1003)
            self.recv()
        finally:
            self.lib.libusb_release_interface(self.dev, 0)
            self.lib.libusb_close(self.dev)
            self.lib.libusb_exit(self.ctx)

    def _out(self, data: bytes, timeout=60000):
        off = 0
        while off < len(data):
            chunk = data[off : off + 262144]
            buf = ctypes.create_string_buffer(chunk, len(chunk))
            tr = ctypes.c_int()
            assert (
                self.lib.libusb_bulk_transfer(
                    self.dev, EP_OUT, buf, len(chunk), ctypes.byref(tr), timeout
                )
                == 0
            )
            off += tr.value

    def recv(self, timeout=60000):
        buf = ctypes.create_string_buffer(262144)
        tr = ctypes.c_int()
        assert (
            self.lib.libusb_bulk_transfer(self.dev, EP_IN, buf, 262144, ctypes.byref(tr), timeout)
            == 0
        )
        raw = buf.raw[: tr.value]
        total, ctype, code, _ = struct.unpack_from("<IHHI", raw, 0)
        parts = [raw]
        got = len(raw)
        while got < total:
            assert (
                self.lib.libusb_bulk_transfer(
                    self.dev, EP_IN, buf, 262144, ctypes.byref(tr), timeout
                )
                == 0
            )
            part = buf.raw[: tr.value]
            parts.append(part)
            got += len(part)
        full = b"".join(parts)
        return ctype, code, full[12:total]

    def cmd(self, code: int, params=()):
        self.tid += 1
        pkt = struct.pack(
            "<IHHI" + "I" * len(params), 12 + 4 * len(params), 1, code, self.tid, *params
        )
        self._out(pkt)
        return self.tid

    def send_data(self, code: int, tid: int, payload: bytes):
        hdr = struct.pack("<IHHI", 12 + len(payload), 2, code, tid)
        self._out(hdr + payload)

    def ls(self, parent: int):
        self.cmd(0x1007, (STORAGE_ID, 0, parent))
        ct, _, data = self.recv()
        if ct == 3:
            return []
        ct2, code2, _ = self.recv()
        assert ct == 2 and ct2 == 3 and code2 == 0x2001
        n = struct.unpack_from("<I", data, 0)[0]
        handles = struct.unpack_from(f"<{n}I", data, 4)
        out = []
        for h in handles:
            self.cmd(0x1008, (h,))
            c_i, _, d_i = self.recv()
            c_r, code_r, _ = self.recv()
            assert c_i == 2 and c_r == 3 and code_r == 0x2001
            fmt = struct.unpack_from("<H", d_i, 4)[0]
            size = struct.unpack_from("<I", d_i, 8)[0]
            fn_len = d_i[52]
            name = d_i[53 : 53 + fn_len * 2].decode("utf-16le", errors="ignore").rstrip("\x00")
            out.append({"handle": h, "is_dir": fmt == 0x3001, "size": size, "name": name})
        return out

    def resolve(self, path: str):
        cur = ROOT_HANDLE
        found = None
        for part in [p for p in path.strip("/").split("/") if p]:
            match = next((e for e in self.ls(cur) if e["name"] == part), None)
            if not match:
                return None
            found = match
            cur = match["handle"]
        return found

    def obj_info(self, parent: int, name: str, fmt: int, size: int) -> bytes:
        assoc = 1 if fmt == 0x3001 else 0
        fixed = struct.pack(
            "<IHHIH7IHII", STORAGE_ID, fmt, 0, size, 0, 0, 0, 0, 0, 0, 0, parent, assoc, 0, 0
        )
        enc = name.encode("utf-16le") + b"\x00\x00"
        return fixed + struct.pack("<B", len(name) + 1) + enc + b"\x00\x00\x00"

    def ensure_dir(self, path: str) -> int:
        cur = ROOT_HANDLE
        for part in [p for p in path.strip("/").split("/") if p]:
            hit = next((e for e in self.ls(cur) if e["name"] == part), None)
            if hit:
                assert hit["is_dir"]
                cur = hit["handle"]
            else:
                tid = self.cmd(0x100C, (STORAGE_ID, cur))
                self.send_data(0x100C, tid, self.obj_info(cur, part, 0x3001, 0))
                ct, code, payload = self.recv()
                assert ct == 3 and code == 0x2001
                cur = struct.unpack_from("<3I", payload, 0)[2]
        return cur

    def upload_file(self, parent_dir: str, name: str, data: bytes):
        parent = self.ensure_dir(parent_dir)
        hit = next((e for e in self.ls(parent) if e["name"] == name), None)
        if hit:
            self.cmd(0x100B, (hit["handle"], 0))
            ct, code, _ = self.recv()
            assert ct == 3 and code == 0x2001
        tid = self.cmd(0x100C, (STORAGE_ID, parent))
        self.send_data(0x100C, tid, self.obj_info(parent, name, 0x3000, len(data)))
        ct, code, _ = self.recv()
        assert ct == 3 and code == 0x2001
        tid2 = self.cmd(0x100D)
        self.send_data(0x100D, tid2, data)
        ct2, code2, _ = self.recv()
        assert ct2 == 3 and code2 == 0x2001


def match_catalog(catalog: dict, query: str):
    all_entries = catalog["games"] + catalog.get("roms", [])
    by_tid = {g["title_id"]: g for g in catalog["games"] if g.get("title_id")}
    m_tid = re.search(r"([0-9a-fA-F]{16})", query)
    if m_tid:
        ctid = canonical_tid(m_tid.group(1))
        if ctid in by_tid:
            return by_tid[ctid]
        if m_tid.group(1).lower() in by_tid:
            return by_tid[m_tid.group(1).lower()]
    q_slug = clean_query_slug(query)
    if q_slug in catalog.get("aliases", {}):
        tid = catalog["aliases"][q_slug]
        if tid in by_tid:
            return by_tid[tid]
    for g in all_entries:
        if g["slug"] == q_slug:
            return g
    for g in all_entries:
        if q_slug and (q_slug in g["slug"] or g["slug"] in q_slug):
            return g
    return None


def scan_sd_dir(root_dir: str, default_platform: str, discovered: list, depth: int = 0):
    if depth > 3 or not os.path.isdir(root_dir):
        return
    for entry in os.scandir(root_dir):
        name = entry.name
        if name.startswith(".") or name.lower() in ("exefs", "romfs", "saves", "states"):
            continue
        if entry.is_dir(follow_symlinks=False):
            low = name.lower()
            next_plat = PLATFORM_FOLDER_ALIASES.get(low, default_platform)
            if low not in IGNORED_CATEGORY_DIRS:
                discovered.append((name, next_plat or "switch"))
            scan_sd_dir(entry.path, next_plat, discovered, depth + 1)
        elif entry.is_file(follow_symlinks=False):
            plat = infer_platform_from_filename(name) or default_platform
            if plat:
                discovered.append((name, plat))


def main():
    ap = argparse.ArgumentParser(
        description="Cross-platform cover downloader & Switch 2 deployer for Kanso."
    )
    ap.add_argument("--out", default=os.path.join(ROOT, "build", "covers"))
    ap.add_argument("--games", nargs="*", default=[], help="Game titles, ROM filenames, or TitleIDs")
    ap.add_argument(
        "--platform",
        default="",
        choices=[""] + sorted(LIBRETRO_REPOS.keys()),
        help="Optional platform hint for --games lookups (e.g. gba, snes, nds, psp, switch)",
    )
    ap.add_argument("--width", type=int, default=1920)
    ap.add_argument("--height", type=int, default=1080)
    ap.add_argument("--force", action="store_true", help="Re-download existing local covers")
    ap.add_argument("--sd", default="", help="Path to mounted Switch SD card root")
    ap.add_argument("--usb", action="store_true", help="Scan & upload via USB MTP (NS2xUSBDirect)")
    ap.add_argument("--deploy-nro", action="store_true", help="Also copy build/kanso.nro")
    ap.add_argument(
        "--sgdb-key",
        default=os.environ.get("SGDB_API_KEY", ""),
        help="Optional SteamGridDB API key (or set SGDB_API_KEY)",
    )
    ap.add_argument(
        "--no-online-search",
        action="store_true",
        help="Disable dynamic online lookup for games missing from assets/cover_catalog.json",
    )
    ap.add_argument(
        "--dry-run",
        action="store_true",
        help="Resolve cover URLs without downloading, writing, or uploading",
    )
    args = ap.parse_args()

    with open(CATALOG_PATH, encoding="utf-8") as f:
        catalog = json.load(f)

    if not args.dry_run:
        os.makedirs(args.out, exist_ok=True)

    discovered = []
    for q in args.games:
        discovered.append((q, args.platform or infer_platform_from_filename(q) or ""))

    if args.sd:
        scan_sd_dir(os.path.join(args.sd, "games"), "switch", discovered)
        scan_sd_dir(os.path.join(args.sd, "roms"), "", discovered)

    if args.usb:
        with SwitchMtp() as mtp:
            all_exts = tuple(PLATFORM_EXTS.keys())
            for root_dir, default_plat in (("/games", "switch"), ("/roms", "")):
                d_info = mtp.resolve(root_dir)
                if d_info:
                    def collect(handle, cur_plat=default_plat, depth=0):
                        if depth > 3:
                            return
                        for e in mtp.ls(handle):
                            name = e["name"]
                            low = name.lower()
                            if name.startswith(".") or low in ("exefs", "romfs", "saves", "states"):
                                continue
                            if e["is_dir"]:
                                next_plat = PLATFORM_FOLDER_ALIASES.get(low, cur_plat)
                                if low not in IGNORED_CATEGORY_DIRS:
                                    discovered.append((name, next_plat or "switch"))
                                collect(e["handle"], next_plat, depth + 1)
                            elif low.endswith(all_exts):
                                plat = infer_platform_from_filename(name) or cur_plat
                                if plat:
                                    discovered.append((name, plat))

                    collect(d_info["handle"])

    resolved_items = []
    all_tids = []
    seen_queries = set()
    for q, plat in discovered:
        q_slug = clean_query_slug(q)
        dedup_key = (q_slug or q.lower(), plat)
        if dedup_key in seen_queries:
            continue
        seen_queries.add(dedup_key)

        entry = match_catalog(catalog, q)
        m_tid = re.search(r"([0-9a-fA-F]{16})", q)
        q_tid = canonical_tid(m_tid.group(1)) if m_tid else ""
        if entry:
            raw_tid = entry.get("title_id") or ""
            tid = canonical_tid(raw_tid) if raw_tid else ""
            if tid:
                all_tids.append(tid)
            resolved_items.append((q, plat or entry.get("platform") or "", entry, tid, True))
        elif q_slug:
            if q_tid:
                all_tids.append(q_tid)
            dyn_entry = {
                "title": clean_display_title(q),
                "slug": q_slug,
                "title_id": q_tid,
                "platform": plat,
            }
            resolved_items.append((q, plat, dyn_entry, q_tid, False))

    eu_cache = query_nintendo_eu(all_tids) if all_tids else {}

    downloaded = {}
    fetched_keys = set()
    for q, plat, entry, tid, is_catalog in resolved_items:
        key = tid or entry["slug"]
        q_slug = clean_query_slug(q)
        primary_path = os.path.join(args.out, f"{key}.jpg")

        if args.dry_run:
            if is_catalog:
                urls = resolve_catalog_entry_urls(entry, tid, eu_cache, args.sgdb_key)
                mode_tag = "catalog"
            else:
                urls, src_label = resolve_dynamic_urls(
                    entry["title"],
                    entry["slug"],
                    tid,
                    plat,
                    eu_cache,
                    args.sgdb_key,
                    not args.no_online_search,
                )
                mode_tag = f"dynamic:{src_label}"
            top_url = urls[0] if urls else "NONE"
            print(f"[{mode_tag}] {entry['title']} (plat={plat or 'auto'} -> {key}.jpg): {top_url}")
            continue

        need_fetch = key not in fetched_keys and (args.force or not os.path.exists(primary_path))
        if need_fetch:
            if is_catalog:
                urls = resolve_catalog_entry_urls(entry, tid, eu_cache, args.sgdb_key)
                mode_tag = "catalog"
            else:
                urls, src_label = resolve_dynamic_urls(
                    entry["title"],
                    entry["slug"],
                    tid,
                    plat,
                    eu_cache,
                    args.sgdb_key,
                    not args.no_online_search,
                )
                mode_tag = f"dynamic:{src_label}"
            if not urls:
                print(f"WARN no cover found for {entry['title']} ({plat or 'unknown'})", file=sys.stderr)
                continue
            try:
                src_dims, used_url = fetch_and_normalize_cover(
                    urls, primary_path, args.width, args.height
                )
                dims_s = f"{src_dims[0]}x{src_dims[1]}" if src_dims else "unknown"
                print(
                    f"Downloaded [{mode_tag}] {entry['title']} ({key}) "
                    f"{dims_s} -> {args.width}x{args.height} [{used_url}]"
                )
            except Exception as exc:
                print(f"WARN failed {entry['title']}: {exc}", file=sys.stderr)
                continue

        fetched_keys.add(key)
        if not os.path.exists(primary_path):
            continue
        with open(primary_path, "rb") as f:
            jpg_data = f.read()
        if tid:
            downloaded[f"{tid}.jpg"] = jpg_data
        downloaded[f"{entry['slug']}.jpg"] = jpg_data
        entry_slug_path = os.path.join(args.out, f"{entry['slug']}.jpg")
        if args.force or not os.path.exists(entry_slug_path):
            with open(entry_slug_path, "wb") as f:
                f.write(jpg_data)
        if q_slug:
            downloaded[f"{q_slug}.jpg"] = jpg_data
            slug_path = os.path.join(args.out, f"{q_slug}.jpg")
            if args.force or not os.path.exists(slug_path):
                with open(slug_path, "wb") as f:
                    f.write(jpg_data)

    if args.dry_run:
        return

    if args.sd:
        covers_dir = os.path.join(args.sd, "kanso", "covers")
        os.makedirs(covers_dir, exist_ok=True)
        for fname, data in sorted(downloaded.items()):
            out_path = os.path.join(covers_dir, fname)
            with open(out_path, "wb") as f:
                f.write(data)
            print(f"SD Copied {out_path} ({len(data)} bytes)")
        if args.deploy_nro:
            nro_src = os.path.join(ROOT, "build", "kanso.nro")
            nro_dst_dir = os.path.join(args.sd, "switch", "kanso")
            os.makedirs(nro_dst_dir, exist_ok=True)
            nro_dst = os.path.join(nro_dst_dir, "kanso.nro")
            shutil.copy2(nro_src, nro_dst)
            print(f"SD Copied {nro_dst} ({os.path.getsize(nro_dst)} bytes)")
            if os.path.exists(os.path.join(args.sd, "kanso", ".default_launcher")):
                hb_dst = os.path.join(args.sd, "hbmenu.nro")
                shutil.copy2(nro_src, hb_dst)
                print(f"SD Copied {hb_dst} (default launcher synced)")

    if args.usb:
        with SwitchMtp() as mtp:
            for fname, data in sorted(downloaded.items()):
                mtp.upload_file("/kanso/covers", fname, data)
                print(f"USB Uploaded /kanso/covers/{fname} ({len(data)} bytes)")
            if args.deploy_nro:
                nro_path = os.path.join(ROOT, "build", "kanso.nro")
                with open(nro_path, "rb") as f:
                    nro_data = f.read()
                sha16 = hashlib.sha256(nro_data).hexdigest()[:16]
                mtp.upload_file("/switch/kanso", "kanso.nro", nro_data)
                print(
                    f"USB Uploaded /switch/kanso/kanso.nro ({len(nro_data)} bytes, sha256={sha16})"
                )
                if mtp.resolve("/kanso/.default_launcher") is not None:
                    hb_root = mtp.resolve("/hbmenu.nro")
                    if hb_root is None:
                        print(
                            "WARN /hbmenu.nro is missing on SD root (NS2xUSBDirect MTP blocks creating /hbmenu.nro). "
                            "Copy /switch/kanso/kanso.nro -> /hbmenu.nro (or /switch/hbmenu/hbmenu.nro -> /hbmenu.nro) "
                            "or launch Kanso once to restore it.",
                            file=sys.stderr,
                        )
                    else:
                        print(
                            "NOTE Default launcher is enabled; launch Kanso once from /switch/kanso/kanso.nro "
                            "to auto-sync /hbmenu.nro."
                        )


if __name__ == "__main__":
    main()
