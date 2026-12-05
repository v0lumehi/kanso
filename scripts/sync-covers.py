#!/usr/bin/env python3
"""
Download official 16:9 covers on macOS from assets/cover_catalog.json,
normalize them to crisp 1280x720 baseline JPEGs, and optionally deploy
to Switch 2 (/kanso/covers/ + /switch/kanso/kanso.nro) over USB MTP (NS2xUSBDirect).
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
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CATALOG_PATH = os.path.join(ROOT, "assets", "cover_catalog.json")

VID, PID = 0x057E, 0x201D
EP_OUT, EP_IN = 0x01, 0x81
STORAGE_ID, ROOT_HANDLE = 0x10001, 0xFFFFFFFF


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


def fetch_and_normalize_cover(url: str, dst_jpg: str) -> bool:
    req = urllib.request.Request(
        url,
        headers={
            "User-Agent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15"
        },
    )
    with urllib.request.urlopen(req, timeout=15) as resp:
        raw = resp.read()
    with tempfile.TemporaryDirectory() as td:
        src = os.path.join(td, "src")
        with open(src, "wb") as f:
            f.write(raw)
        # Render exact 1280x720 baseline JPEG (center-crop aspect-fill) using AppKit
        swift_code = f'''
import Cocoa
let srcImg = NSImage(contentsOfFile: "{src}")!
let tw = 1280, th = 720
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
let out = rep.representation(using: .jpeg, properties: [.compressionFactor: 0.90])!
try! out.write(to: URL(fileURLWithPath: "{dst_jpg}"))
'''
        subprocess.run(["swift", "-e", swift_code], check=True)
    with open(dst_jpg, "rb") as f:
        cleaned = strip_exif_to_jfif(f.read())
    with open(dst_jpg, "wb") as f:
        f.write(cleaned)
    return True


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


def match_catalog(catalog: dict, query: str):
    by_tid = {g["title_id"]: g for g in catalog["games"]}
    q_slug = slugify(re.sub(r"\[[^\]]*\]|\([^\)]*\)", "", query))
    if q_slug in catalog.get("aliases", {}):
        tid = catalog["aliases"][q_slug]
        if tid in by_tid:
            return by_tid[tid]
    m_tid = re.search(r"([0-9a-fA-F]{16})", query)
    if m_tid and m_tid.group(1).lower() in by_tid:
        return by_tid[m_tid.group(1).lower()]
    for g in catalog["games"]:
        if g["slug"] == q_slug:
            return g
    for g in catalog["games"]:
        if q_slug and (q_slug in g["slug"] or g["slug"] in q_slug):
            return g
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=os.path.join(ROOT, "build", "covers"))
    ap.add_argument("--games", nargs="*", default=[])
    ap.add_argument("--usb", action="store_true")
    ap.add_argument("--deploy-nro", action="store_true")
    args = ap.parse_args()

    with open(CATALOG_PATH) as f:
        catalog = json.load(f)

    os.makedirs(args.out, exist_ok=True)
    queries = list(args.games)

    if args.usb:
        with SwitchMtp() as mtp:
            games_dir = mtp.resolve("/games")
            if games_dir:
                def collect(handle, depth=0):
                    if depth > 3:
                        return
                    for e in mtp.ls(handle):
                        if e["name"].startswith(".") or e["name"] in ("exefs", "romfs"):
                            continue
                        if e["is_dir"]:
                            queries.append(e["name"])
                            collect(e["handle"], depth + 1)
                        elif e["name"].lower().endswith((".nup", ".nsp", ".nsz")):
                            queries.append(e["name"])
                collect(games_dir["handle"])

    downloaded = {}
    for q in queries:
        entry = match_catalog(catalog, q)
        if not entry:
            continue
        tid = entry["title_id"]
        q_slug = slugify(re.sub(r"\[[^\]]*\]|\([^\)]*\)", "", q))
        tid_path = os.path.join(args.out, f"{tid}.jpg")
        if not os.path.exists(tid_path):
            try:
                fetch_and_normalize_cover(entry["url"], tid_path)
                print(f"Downloaded {entry['title']} ({tid}) -> {tid_path}")
            except Exception as exc:
                print(f"WARN failed {entry['title']}: {exc}", file=sys.stderr)
                continue
        with open(tid_path, "rb") as f:
            jpg_data = f.read()
        downloaded[f"{tid}.jpg"] = jpg_data
        downloaded[f"{entry['slug']}.jpg"] = jpg_data
        if q_slug:
            downloaded[f"{q_slug}.jpg"] = jpg_data
            slug_path = os.path.join(args.out, f"{q_slug}.jpg")
            if not os.path.exists(slug_path):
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
