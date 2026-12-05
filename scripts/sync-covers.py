#!/usr/bin/env python3
"""
Download official 16:9 EU/EN high-res covers on macOS using Nintendo of Europe
CleanArt + assets/cover_catalog.json + EU/US fallbacks, normalize them to crisp
1920x1080 baseline JPEGs, and optionally deploy to Switch 2
(/kanso/covers/ + /switch/kanso/kanso.nro) over USB MTP (NS2xUSBDirect).
"""

import argparse
import ctypes
import hashlib
import json
import os
import re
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
BROWSER_UA = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15"


def slugify(title: str) -> str:
    trans = str.maketrans("éèêëáàâäóòôöúùûüíìîïÉÈÊËÁÀÂÄÓÒÔÖÚÙÛÜÍÌÎÏ", "eeeeaaaaoooouuuuiiiiEEEEAAAAOOOOUUUUIIII")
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
                "fl": "application_id_s,image_url_h16x9_s,image_url_h2x1_s,title,type,playable_on_txt,nsuid_txt",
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
    # Rewrite Cloudinary transforms for crisp 1920x1080 JPEG output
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


def resolve_cover_urls(entry: dict, tid: str, eu_cache: dict) -> list:
    candidates = []
    eu_entry = eu_cache.get(tid, {})
    # 1. Native 16:9 EU CleanArt (1920x1080)
    for u in eu_entry.get("h16x9", []):
        if u not in candidates:
            candidates.append(u)
    # 2. Explicit 16:9 assets.nintendo.com catalog hero (avoids 2:1 edge-logo clipping)
    cat_url = entry.get("url") or ""
    if "assets.nintendo.com/image/upload/" in cat_url:
        hi_assets = re.sub(
            r"(https://assets\.nintendo\.com/image/upload/)(?:[^/]+/)+?(store/software/)",
            r"\1c_fill,w_1920,h_1080/q_92/f_jpg/\2",
            cat_url,
        )
        if hi_assets not in candidates:
            candidates.append(hi_assets)
    # 3. 2:1 EU CleanArt (2000x1000) or www.nintendo.com catalog URL
    for u in eu_entry.get("h2x1", []):
        if u not in candidates:
            candidates.append(u)
    if "www.nintendo.com" in cat_url:
        for u in expand_eu_highres(cat_url):
            if u not in candidates:
                candidates.append(u)
    # 4. Direct US Store fallback (only for Switch games with TID)
    if tid:
        us_url = fetch_us_store_banner_url(tid)
        if us_url and us_url not in candidates:
            candidates.append(us_url)
    # 5. Catalog fallback (for non-Chinese fallback entries)
    if cat_url and "cdn2.steamgriddb.com" not in cat_url and cat_url not in candidates:
        candidates.append(cat_url)
    # 6. blawar/titledb EU/EN fallback
    if tid:
        tdb_url = fetch_titledb_eu_url(tid)
        if tdb_url and tdb_url not in candidates:
            candidates.append(tdb_url)
    if cat_url and cat_url not in candidates:
        candidates.append(cat_url)
    return candidates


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
    with tempfile.TemporaryDirectory() as td:
        src = os.path.join(td, "src")
        with open(src, "wb") as f:
            f.write(raw)
        # Render exact WxH baseline JPEG (center-crop aspect-fill) using AppKit
        swift_code = f'''
import Cocoa
let srcImg = NSImage(contentsOfFile: "{src}")!
let tw = {width}, th = {height}
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: tw, pixelsHigh: th, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
rep.size = NSSize(width: tw, height: th)
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)!
NSColor(red: 14.0/255.0, green: 14.0/255.0, blue: 15.0/255.0, alpha: 1.0).setFill()
NSRect(x: 0, y: 0, width: tw, height: th).fill()
let sw = srcImg.size.width, sh = srcImg.size.height
let scale = max(CGFloat(tw) / sw, CGFloat(th) / sh)
let dw = sw * scale, dh = sh * scale
srcImg.draw(in: NSRect(x: (CGFloat(tw) - dw) / 2.0, y: (CGFloat(th) - dh) / 2.0, width: dw, height: dh), from: .zero, operation: .sourceOver, fraction: 1.0)
NSGraphicsContext.restoreGraphicsState()
let out = rep.representation(using: .jpeg, properties: [.compressionFactor: 0.92])!
try! out.write(to: URL(fileURLWithPath: "{dst_jpg}"))
'''
        subprocess.run(["swift", "-e", swift_code], check=True)
    with open(dst_jpg, "rb") as f:
        cleaned = strip_exif_to_jfif(f.read())
    with open(dst_jpg, "wb") as f:
        f.write(cleaned)
    return src_dims, used_url


class SwitchMtp:
    def __init__(self):
        self.lib = ctypes.CDLL("/opt/homebrew/lib/libusb-1.0.dylib")
        self.lib.libusb_init.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
        self.lib.libusb_exit.argtypes = [ctypes.c_void_p]
        self.lib.libusb_open_device_with_vid_pid.argtypes = [ctypes.c_void_p, ctypes.c_uint16, ctypes.c_uint16]
        self.lib.libusb_open_device_with_vid_pid.restype = ctypes.c_void_p
        self.lib.libusb_close.argtypes = [ctypes.c_void_p]
        self.lib.libusb_claim_interface.argtypes = [ctypes.c_void_p, ctypes.c_int]
        self.lib.libusb_release_interface.argtypes = [ctypes.c_void_p, ctypes.c_int]
        self.lib.libusb_bulk_transfer.argtypes = [
            ctypes.c_void_p, ctypes.c_ubyte, ctypes.c_char_p, ctypes.c_int, ctypes.POINTER(ctypes.c_int), ctypes.c_uint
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
            assert self.lib.libusb_bulk_transfer(self.dev, EP_OUT, buf, len(chunk), ctypes.byref(tr), timeout) == 0
            off += tr.value

    def recv(self, timeout=60000):
        buf = ctypes.create_string_buffer(262144)
        tr = ctypes.c_int()
        assert self.lib.libusb_bulk_transfer(self.dev, EP_IN, buf, 262144, ctypes.byref(tr), timeout) == 0
        raw = buf.raw[: tr.value]
        total, ctype, code, _ = struct.unpack_from("<IHHI", raw, 0)
        parts = [raw]
        got = len(raw)
        while got < total:
            assert self.lib.libusb_bulk_transfer(self.dev, EP_IN, buf, 262144, ctypes.byref(tr), timeout) == 0
            part = buf.raw[: tr.value]
            parts.append(part)
            got += len(part)
        full = b"".join(parts)
        return ctype, code, full[12:total]

    def cmd(self, code: int, params=()):
        self.tid += 1
        pkt = struct.pack("<IHHI" + "I" * len(params), 12 + 4 * len(params), 1, code, self.tid, *params)
        self._out(pkt)
        return self.tid

    def send_data(self, code: int, tid: int, payload: bytes):
        hdr = struct.pack("<IHHI", 12 + len(payload), 2, code, tid)
        self._out(hdr + payload)

    def ls(self, parent: int):
        self.cmd(0x1007, (STORAGE_ID, 0, parent))
        ct, code, data = self.recv()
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
        fixed = struct.pack("<IHHIH7IHII", STORAGE_ID, fmt, 0, size, 0, 0, 0, 0, 0, 0, 0, parent, assoc, 0, 0)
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


def clean_query_slug(query: str) -> str:
    stripped = re.sub(r"\.(?:gba|gbc|gb|nds|dsi|iso|cso|pbp|nsp|nsz|nup|nro)$", "", query, flags=re.I)
    stripped = re.sub(r"\[[^\]]*\]|\([^\)]*\)", "", stripped).strip()
    stripped = re.sub(r"\s+v\d+(?:\.\d+)*(?:-[A-Za-z0-9]+)?$", "", stripped, flags=re.I)
    return slugify(stripped)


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


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=os.path.join(ROOT, "build", "covers"))
    ap.add_argument("--games", nargs="*", default=[])
    ap.add_argument("--width", type=int, default=1920)
    ap.add_argument("--height", type=int, default=1080)
    ap.add_argument("--force", action="store_true")
    ap.add_argument("--usb", action="store_true")
    ap.add_argument("--deploy-nro", action="store_true")
    args = ap.parse_args()

    with open(CATALOG_PATH) as f:
        catalog = json.load(f)

    os.makedirs(args.out, exist_ok=True)
    queries = list(args.games)

    if args.usb:
        with SwitchMtp() as mtp:
            for root_dir, exts in [
                ("/games", (".nup", ".nsp", ".nsz")),
                ("/roms", (".gba", ".gbc", ".gb", ".nds", ".dsi", ".iso", ".cso", ".pbp")),
            ]:
                d_info = mtp.resolve(root_dir)
                if d_info:
                    def collect(handle, exts=exts, depth=0):
                        if depth > 3:
                            return
                        for e in mtp.ls(handle):
                            if e["name"].startswith(".") or e["name"] in ("exefs", "romfs"):
                                continue
                            if e["is_dir"]:
                                if e["name"].lower() not in ("gba", "gbc", "gb", "nds", "psp", "switch1", "switch2"):
                                    queries.append(e["name"])
                                collect(e["handle"], exts, depth + 1)
                            elif e["name"].lower().endswith(exts):
                                queries.append(e["name"])
                    collect(d_info["handle"])

    matched = []
    for q in queries:
        entry = match_catalog(catalog, q)
        if entry:
            matched.append((q, entry))

    eu_cache = query_nintendo_eu([entry["title_id"] for _, entry in matched if entry.get("title_id")])

    downloaded = {}
    fetched_keys = set()
    for q, entry in matched:
        raw_tid = entry.get("title_id") or ""
        tid = canonical_tid(raw_tid) if raw_tid else ""
        key = tid or entry["slug"]
        q_slug = clean_query_slug(q)
        primary_path = os.path.join(args.out, f"{key}.jpg")
        need_fetch = key not in fetched_keys and (args.force or not os.path.exists(primary_path))
        if need_fetch:
            urls = resolve_cover_urls(entry, tid, eu_cache)
            try:
                src_dims, used_url = fetch_and_normalize_cover(urls, primary_path, args.width, args.height)
                dims_s = f"{src_dims[0]}x{src_dims[1]}" if src_dims else "unknown"
                print(
                    f"Downloaded {entry['title']} ({key}) {dims_s} -> {args.width}x{args.height} [{used_url}]"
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

    if args.usb:
        with SwitchMtp() as mtp:
            for fname, data in sorted(downloaded.items()):
                mtp.upload_file("/kanso/covers", fname, data)
                print(f"USB Uploaded /kanso/covers/{fname} ({len(data)} bytes)")
            if args.deploy_nro:
                nro_path = os.path.join(ROOT, "build", "kanso.nro")
                with open(nro_path, "rb") as f:
                    nro_data = f.read()
                mtp.upload_file("/switch/kanso", "kanso.nro", nro_data)
                print(f"USB Uploaded /switch/kanso/kanso.nro ({len(nro_data)} bytes, sha256={hashlib.sha256(nro_data).hexdigest()[:16]})")


if __name__ == "__main__":
    main()
