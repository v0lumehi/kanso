//! PSP covers: what the disc says (`PARAM.SFO` title and ID, `PIC1.PNG` background),
//! SteamGridDB, libretro title screens and snaps; portrait box art only as a last resort.

use std::io::Read;

use flate2::read::DeflateDecoder;

use super::catalog::slugify;
use super::community::{search_libretro_folders, search_steamgriddb};
use super::gamecube::{order_sources, title_candidates};
use crate::storage::StorageBackend;

const SECTOR: u64 = 2048;
const MAX_DIR: u32 = 256 * 1024;
const MAX_FILE: u32 = 4 * 1024 * 1024;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Range reader over the (decompressed) image: `(offset, len) -> bytes`.
type Reader<'a> = dyn FnMut(u64, usize) -> Option<Vec<u8>> + 'a;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PspDisc {
    pub disc_id: Option<String>,
    pub title: Option<String>,
    /// `PSP_GAME/PIC1.PNG`: the publisher's 480x272 background (wide, low resolution).
    pub pic1: Option<Vec<u8>>,
}

fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Reads `TITLE` and `DISC_ID` from a `PARAM.SFO` (`\0PSF`, key table, data table).
pub fn parse_param_sfo(b: &[u8]) -> (Option<String>, Option<String>) {
    let mut title = None;
    let mut disc_id = None;
    if !b.starts_with(b"\0PSF") {
        return (None, None);
    }
    let (Some(key_base), Some(data_base), Some(count)) = (u32le(b, 8), u32le(b, 12), u32le(b, 16))
    else {
        return (None, None);
    };
    for i in 0..count.min(64) as usize {
        let e = 20 + i * 16;
        let (Some(ent), Some(len), Some(data_off)) =
            (b.get(e..e + 4), u32le(b, e + 4), u32le(b, e + 12))
        else {
            break;
        };
        let key_off = u16::from_le_bytes([ent[0], ent[1]]) as usize;
        let Some(key_bytes) = b.get(key_base as usize + key_off..) else {
            continue;
        };
        let key = &key_bytes[..key_bytes.iter().position(|&c| c == 0).unwrap_or(0)];
        let start = data_base as usize + data_off as usize;
        let Some(val) = b.get(start..start + len as usize) else {
            continue;
        };
        let val = &val[..val.iter().position(|&c| c == 0).unwrap_or(val.len())];
        let text = String::from_utf8_lossy(val).trim().to_string();
        match key {
            b"TITLE" if !text.is_empty() => title = Some(text),
            b"DISC_ID" if !text.is_empty() => disc_id = Some(text),
            _ => {}
        }
    }
    (title, disc_id)
}

/// Finds `name` in one ISO9660 directory extent: `(extent LBA, size, is_dir)`.
fn find_in_dir(read: &mut Reader, lba: u32, size: u32, name: &str) -> Option<(u32, u32, bool)> {
    let dir = read(lba as u64 * SECTOR, size.min(MAX_DIR) as usize)?;
    let mut pos = 0usize;
    while pos < dir.len() {
        let len = dir[pos] as usize;
        if len == 0 {
            pos = (pos / SECTOR as usize + 1) * SECTOR as usize; // records never span sectors
            continue;
        }
        let rec = dir.get(pos..pos + len)?;
        let name_len = *rec.get(32)? as usize;
        let raw = rec.get(33..33 + name_len)?;
        let raw = String::from_utf8_lossy(raw);
        let entry = raw.split(';').next().unwrap_or("");
        if entry.eq_ignore_ascii_case(name) {
            return Some((u32le(rec, 2)?, u32le(rec, 10)?, rec.get(25)? & 2 != 0));
        }
        pos += len;
    }
    None
}

/// Opens the `PSP_GAME` directory of an ISO9660 image (PVD at sector 16).
fn iso_psp_game_dir(read: &mut Reader) -> Option<(u32, u32)> {
    let pvd = read(16 * SECTOR, 190)?;
    if pvd.get(..6)? != b"\x01CD001" {
        return None;
    }
    let root = (u32le(&pvd, 158)?, u32le(&pvd, 166)?);
    let (lba, size, is_dir) = find_in_dir(read, root.0, root.1, "PSP_GAME")?;
    is_dir.then_some((lba, size))
}

fn read_extent(read: &mut Reader, lba: u32, size: u32) -> Option<Vec<u8>> {
    (size > 0 && size <= MAX_FILE).then(|| read(lba as u64 * SECTOR, size as usize))?
}

/// Title, ID and PIC1 of an ISO9660 PSP image given a range reader.
pub fn disc_from_iso(read: &mut Reader) -> Option<PspDisc> {
    let (dlba, dsize) = iso_psp_game_dir(read)?;
    let mut disc = PspDisc::default();
    if let Some((l, s, false)) = find_in_dir(read, dlba, dsize, "PARAM.SFO") {
        let sfo = read_extent(read, l, s).unwrap_or_default();
        (disc.title, disc.disc_id) = parse_param_sfo(&sfo);
    }
    if let Some((l, s, false)) = find_in_dir(read, dlba, dsize, "PIC1.PNG") {
        disc.pic1 = read_extent(read, l, s).filter(|b| b.starts_with(PNG_MAGIC));
    }
    Some(disc)
}

/// PBP container: header offsets 0 = PARAM.SFO and 4 = PIC1.PNG, each ending where the next begins.
pub fn disc_from_pbp(read: &mut Reader) -> Option<PspDisc> {
    let h = read(0, 0x28)?;
    if h.get(..4)? != b"\0PBP" {
        return None;
    }
    let off = |i: usize| u32le(&h, 8 + i * 4);
    let part = |read: &mut Reader, i: usize| {
        let (a, b) = (off(i)?, off(i + 1)?);
        (b > a && b - a <= MAX_FILE).then(|| read(a as u64, (b - a) as usize))?
    };
    let (title, disc_id) = part(read, 0).map_or((None, None), |b| parse_param_sfo(&b));
    let pic1 = part(read, 4).filter(|b| b.starts_with(PNG_MAGIC));
    Some(PspDisc { disc_id, title, pic1 })
}

/// CSO v1: block index of `u32` (bit 31 = stored raw, offset `<< align`), raw-deflate blocks.
fn cso_read(raw: &mut Reader, hdr: &[u8], offset: u64, len: usize) -> Option<Vec<u8>> {
    let block_size = u32le(hdr, 16)? as u64;
    let align = *hdr.get(21)? as u32;
    if block_size == 0 || hdr.get(20)? > &1 {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    let mut pos = offset;
    while out.len() < len {
        let blk = pos / block_size;
        let idx = raw(24 + blk * 4, 8)?;
        let (e0, e1) = (u32le(&idx, 0)?, u32le(&idx, 4)?);
        let start = ((e0 & 0x7FFF_FFFF) as u64) << align;
        let end = ((e1 & 0x7FFF_FFFF) as u64) << align;
        if end <= start || end - start > block_size * 2 {
            return None;
        }
        let data = raw(start, (end - start) as usize)?;
        let mut block = if e0 & 0x8000_0000 != 0 {
            data
        } else {
            let mut v = Vec::with_capacity(block_size as usize);
            DeflateDecoder::new(&data[..]).read_to_end(&mut v).ok()?;
            v
        };
        block.truncate(block_size as usize);
        let skip = (pos % block_size) as usize;
        let take = (len - out.len()).min(block.len().checked_sub(skip)?);
        if take == 0 {
            return None;
        }
        out.extend_from_slice(&block[skip..skip + take]);
        pos += take as u64;
    }
    Some(out)
}

/// Reads title, ID and PIC1 from a PSP image on the card. `.iso`, `.cso` (v1) and `.pbp`
/// work; anything else, or a failed layout check, returns `None` (the name is used).
pub fn read_psp_disc(backend: &mut dyn StorageBackend, sd_path: &str) -> Option<PspDisc> {
    let low = sd_path.to_ascii_lowercase();
    let mut raw = |o: u64, l: usize| backend.read_range(sd_path, o, l).ok().filter(|b| b.len() == l);
    if low.ends_with(".iso") {
        return disc_from_iso(&mut raw);
    }
    if low.ends_with(".pbp") {
        return disc_from_pbp(&mut raw);
    }
    if low.ends_with(".cso") {
        let hdr = raw(0, 24)?;
        if hdr.get(..4)? != b"CISO" {
            return None;
        }
        let mut logical = |o: u64, l: usize| cso_read(&mut raw, &hdr, o, l);
        return disc_from_iso(&mut logical);
    }
    None
}

/// Candidate URLs for a PSP image, best first. Wide first (SteamGridDB, libretro title
/// screen and snap, all 480x272 or larger); portrait box art last. With `PIC1.PNG` from the
/// disc the sync uses that after these URLs, so snaps and box art are left out.
pub fn resolve_psp_urls(
    agent: &ureq::Agent,
    file_title: &str,
    disc_title: Option<&str>,
    sgdb_key: Option<&str>,
    has_pic1: bool,
    online_search: bool,
) -> (Vec<String>, String) {
    let none = || ("", Vec::new());
    if !online_search {
        return order_sources([none(), none(), none(), none()]);
    }
    let titles = title_candidates(disc_title, None, file_title);
    let mut sgdb = Vec::new();
    if let Some(key) = sgdb_key.filter(|k| !k.is_empty()) {
        for t in &titles {
            sgdb.extend(search_steamgriddb(agent, t, &slugify(t), key));
        }
    }
    let lr = |folders: &[&str]| {
        titles
            .iter()
            .map(|t| search_libretro_folders(agent, t, "psp", folders))
            .find(|v| !v.is_empty())
            .unwrap_or_default()
    };
    let (snap, boxart) = if has_pic1 {
        (Vec::new(), Vec::new())
    } else {
        (lr(&["Named_Snaps"]), lr(&["Named_Boxarts"]))
    };
    order_sources([
        ("SteamGridDB", sgdb),
        ("Libretro-title", lr(&["Named_Titles"])),
        ("Libretro-snap", snap),
        ("Libretro-boxart", boxart),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sfo(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut keys = Vec::new();
        let mut data = Vec::new();
        let mut table = Vec::new();
        for (k, v) in entries {
            table.extend((keys.len() as u16).to_le_bytes());
            table.extend(0x0204u16.to_le_bytes());
            table.extend(((v.len() + 1) as u32).to_le_bytes());
            table.extend(64u32.to_le_bytes());
            table.extend((data.len() as u32).to_le_bytes());
            keys.extend(k.bytes().chain([0]));
            data.extend(v.bytes().chain([0]));
        }
        let key_base = 20 + table.len();
        let mut out = b"\0PSF\x01\x01\0\0".to_vec();
        out.extend((key_base as u32).to_le_bytes());
        out.extend(((key_base + keys.len()) as u32).to_le_bytes());
        out.extend((entries.len() as u32).to_le_bytes());
        out.extend(table);
        out.extend(keys);
        out.extend(data);
        out
    }

    fn rec(name: &str, lba: u32, size: u32, dir: bool) -> Vec<u8> {
        let mut r = vec![0u8; 33 + name.len()];
        r[0] = r.len() as u8;
        r[2..6].copy_from_slice(&lba.to_le_bytes());
        r[10..14].copy_from_slice(&size.to_le_bytes());
        r[25] = if dir { 2 } else { 0 };
        r[32] = name.len() as u8;
        r[33..].copy_from_slice(name.as_bytes());
        r
    }

    fn put(img: &mut Vec<u8>, sector: u64, bytes: &[u8]) {
        let at = (sector * SECTOR) as usize;
        if img.len() < at + SECTOR as usize {
            img.resize(at + SECTOR as usize, 0);
        }
        img[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Root (sector 20) -> PSP_GAME (21) -> PARAM.SFO (22), PIC1.PNG (23).
    fn synthetic_iso(with_pic: bool) -> (Vec<u8>, Vec<u8>) {
        let mut img = Vec::new();
        let mut pvd = b"\x01CD001".to_vec();
        pvd.resize(156, 0);
        pvd.extend(rec("\0", 20, 2048, true));
        put(&mut img, 16, &pvd);
        let mut root = rec("SOMEDIR", 30, 2048, true);
        root.extend(rec("PSP_GAME", 21, 2048, true));
        put(&mut img, 20, &root);
        let sfo_bytes = sfo(&[("DISC_ID", "ULUS10391"), ("TITLE", "God of War: Chains of Olympus")]);
        let mut png = PNG_MAGIC.to_vec();
        png.extend([1, 2, 3]);
        let mut game = rec("PARAM.SFO;1", 22, sfo_bytes.len() as u32, false);
        if with_pic {
            game.extend(rec("PIC1.PNG;1", 23, png.len() as u32, false));
        }
        put(&mut img, 21, &game);
        put(&mut img, 22, &sfo_bytes);
        put(&mut img, 23, &png);
        (img, png)
    }

    fn reader(img: &[u8]) -> impl FnMut(u64, usize) -> Option<Vec<u8>> + '_ {
        move |o, l| img.get(o as usize..o as usize + l).map(<[u8]>::to_vec)
    }

    #[test]
    fn parses_param_sfo() {
        let b = sfo(&[("DISC_ID", "ULES00151"), ("TITLE", "Patapon"), ("X", "y")]);
        assert_eq!(
            parse_param_sfo(&b),
            (Some("Patapon".into()), Some("ULES00151".into()))
        );
        assert_eq!(parse_param_sfo(b"nope"), (None, None));
        assert_eq!(parse_param_sfo(&b[..30]), (None, None));
    }

    #[test]
    fn finds_files_in_synthetic_iso9660() {
        let (img, png) = synthetic_iso(true);
        let d = disc_from_iso(&mut reader(&img)).unwrap();
        assert_eq!(d.disc_id.as_deref(), Some("ULUS10391"));
        assert_eq!(d.title.as_deref(), Some("God of War: Chains of Olympus"));
        assert_eq!(d.pic1.as_deref(), Some(&png[..]));
        let (img, _) = synthetic_iso(false);
        let d = disc_from_iso(&mut reader(&img)).unwrap();
        assert!(d.pic1.is_none() && d.title.is_some());
        assert!(disc_from_iso(&mut reader(&vec![0u8; 40_000])).is_none());
    }

    #[test]
    fn reads_iso_through_cso_blocks() {
        use flate2::{write::DeflateEncoder, Compression};
        use std::io::Write;
        let (iso, png) = synthetic_iso(true);
        let bs = 2048usize;
        let blocks = iso.len().div_ceil(bs);
        let mut body = Vec::new();
        let mut index = Vec::new();
        let base = 24 + (blocks + 1) * 4;
        for i in 0..blocks {
            let chunk = &iso[i * bs..((i + 1) * bs).min(iso.len())];
            let mut chunk = chunk.to_vec();
            chunk.resize(bs, 0);
            let off = (base + body.len()) as u32;
            if i % 2 == 0 {
                let mut e = DeflateEncoder::new(Vec::new(), Compression::default());
                e.write_all(&chunk).unwrap();
                body.extend(e.finish().unwrap());
                index.push(off);
            } else {
                body.extend(&chunk);
                index.push(off | 0x8000_0000);
            }
        }
        index.push((base + body.len()) as u32);
        let mut cso = b"CISO".to_vec();
        cso.extend(24u32.to_le_bytes());
        cso.extend((iso.len() as u64).to_le_bytes());
        cso.extend((bs as u32).to_le_bytes());
        cso.extend([1, 0, 0, 0]);
        for i in &index {
            cso.extend(i.to_le_bytes());
        }
        cso.extend(body);
        let hdr = cso[..24].to_vec();
        let mut raw = reader(&cso);
        let mut logical = |o: u64, l: usize| cso_read(&mut raw, &hdr, o, l);
        let d = disc_from_iso(&mut logical).unwrap();
        assert_eq!(d.disc_id.as_deref(), Some("ULUS10391"));
        assert_eq!(d.pic1.as_deref(), Some(&png[..]));
    }

    #[test]
    fn reads_pbp_parts() {
        let s = sfo(&[("TITLE", "Patapon"), ("DISC_ID", "UCES00001")]);
        let mut png = PNG_MAGIC.to_vec();
        png.push(9);
        let mut pbp = b"\0PBP\0\0\x01\0".to_vec();
        let base = 0x28u32;
        let offs = [
            base,
            base + s.len() as u32, // ICON0..PIC0 empty
            base + s.len() as u32,
            base + s.len() as u32,
            base + s.len() as u32,
            base + (s.len() + png.len()) as u32,
            base + (s.len() + png.len()) as u32,
            base + (s.len() + png.len()) as u32,
        ];
        for o in offs {
            pbp.extend(o.to_le_bytes());
        }
        pbp.extend(&s);
        pbp.extend(&png);
        let d = disc_from_pbp(&mut reader(&pbp)).unwrap();
        assert_eq!(d.title.as_deref(), Some("Patapon"));
        assert_eq!(d.pic1.as_deref(), Some(&png[..]));
    }

    #[test]
    fn offline_psp_resolution_makes_no_requests() {
        let agent = ureq::AgentBuilder::new().build();
        let (urls, label) = resolve_psp_urls(&agent, "Patapon", None, None, false, false);
        assert!(urls.is_empty());
        assert_eq!(label, "dynamic:none");
    }

    #[test]
    fn psp_titles_prefer_the_disc() {
        let t = title_candidates(Some("God of War: Chains of Olympus"), None, "GoW CoO");
        assert_eq!(t, ["God of War: Chains of Olympus", "GoW CoO"]);
    }
}
