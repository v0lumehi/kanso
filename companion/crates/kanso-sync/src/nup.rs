use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use flate2::read::DeflateDecoder;

use crate::storage::StorageBackend;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NupMeta {
    pub title_id: u64,
    pub title: String,
    pub publisher: String,
    pub version: String,
    pub icon_bytes: Option<Vec<u8>>,
}

#[inline]
fn rd16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn rd32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn rd64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

fn cstr_utf8(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from(std::str::from_utf8(&slice[..end]).unwrap_or("").trim())
}

fn read_nacp_lang_entries(buf: &[u8]) -> (String, String) {
    let entries = buf.len() / 0x300;
    for i in 0..entries {
        let off = i * 0x300;
        let t = cstr_utf8(&buf[off..off + 0x200]);
        if !t.is_empty() {
            let pub_str = cstr_utf8(&buf[off + 0x200..off + 0x300]);
            return (t, pub_str);
        }
    }
    (String::new(), String::new())
}

/// Decodes title, publisher, and display version from Switch 1/2 `NACP` bytes
/// (including Horizon 21 deflate-compressed title tables).
pub fn parse_nacp_bytes(bytes: &[u8]) -> Option<(String, String, String)> {
    if bytes.len() < 0x3080 {
        return None;
    }
    let format_flag = if bytes.len() > 0x3215 { bytes[0x3215] } else { 0 };
    let (title, publisher) = if format_flag == 1 {
        let comp_len = rd16(bytes, 0) as usize;
        if comp_len > 0 && comp_len <= 0x2FFE && 2 + comp_len <= bytes.len() {
            let mut dec = DeflateDecoder::new(&bytes[2..2 + comp_len]);
            let mut raw = Vec::new();
            if dec.read_to_end(&mut raw).is_ok() {
                read_nacp_lang_entries(&raw)
            } else {
                (String::new(), String::new())
            }
        } else {
            (String::new(), String::new())
        }
    } else {
        read_nacp_lang_entries(bytes)
    };
    let version = cstr_utf8(&bytes[0x3060..0x3070]);
    Some((title, publisher, version))
}

pub fn parse_npdm_tid(npdm: &[u8]) -> u64 {
    if npdm.len() < 0x80 || &npdm[0..4] != b"META" {
        return 0;
    }
    let aci_off = rd32(npdm, 0x70) as usize;
    let aci_size = rd32(npdm, 0x74) as usize;
    if aci_size < 0x18 || aci_off > npdm.len() || aci_size > npdm.len() - aci_off {
        return 0;
    }
    let aci = &npdm[aci_off..aci_off + aci_size];
    if &aci[0..4] != b"ACI0" {
        return 0;
    }
    rd64(aci, 0x10)
}

/// Parses `.nup` (`NUP\x01`) TOC and embedded metadata TLV facts via bounded range reads.
pub fn parse_nup_with_reader<F>(mut read_range: F) -> Option<NupMeta>
where
    F: FnMut(u64, usize) -> Option<Vec<u8>>,
{
    let head = read_range(0, 0x80)?;
    if head.len() < 0x80 || &head[0..4] != b"NUP\x01" {
        return None;
    }
    let toc_at = rd64(&head, 0x08);
    let toc_size = rd64(&head, 0x10);
    let count = rd32(&head, 0x48) as usize;
    if count == 0 || count > 64 || toc_size < (0x30 + count * 0x40) as u64 {
        return None;
    }

    let toc = read_range(toc_at, 0x30 + count * 0x40)?;
    if toc.len() < 0x30 + count * 0x40 || &toc[0..4] != b"TOC\x01" {
        return None;
    }

    struct Pkg {
        title: u64,
        version: u32,
        kind: u8,
        facts: std::collections::BTreeMap<u16, Vec<u8>>,
    }

    fn get_fact(pk: &Pkg, base_fact: u16, offset: u16) -> Option<&Vec<u8>> {
        pk.facts.get(&(base_fact + offset)).filter(|v| !v.is_empty())
    }

    let mut packages = Vec::with_capacity(count);
    let mut first_fact: Option<u16> = None;

    for k in 0..count {
        let p = &toc[0x30 + k * 0x40..];
        let title = rd64(p, 0x00);
        let version = rd32(p, 0x14);
        let kind = p[0x18];
        let meta_at = rd64(p, 0x20);
        let meta_size = rd32(p, 0x28) as usize;

        let mut facts = std::collections::BTreeMap::new();
        if meta_size > 0 && meta_size <= (8 << 20) {
            if let Some(block) = read_range(meta_at, meta_size) {
                let mut at = 0usize;
                while at + 8 <= block.len() {
                    let fkind = rd16(&block, at);
                    let fsize = rd32(&block, at + 4) as usize;
                    if at + 8 + fsize > block.len() {
                        break;
                    }
                    let payload = &block[at + 8..at + 8 + fsize];
                    if first_fact.is_none() && payload.len() >= 4 && &payload[0..4] == b"META" {
                        first_fact = Some(fkind);
                    }
                    facts.insert(fkind, payload.to_vec());
                    at += 8 + fsize;
                }
            }
        }
        packages.push(Pkg {
            title,
            version,
            kind,
            facts,
        });
    }

    let base_fact = first_fact.unwrap_or(0);
    let mut base_idx: Option<usize> = None;
    let mut update_idx: Option<usize> = None;
    let mut base_title = 0u64;
    let mut update_title = 0u64;
    let mut update_ver = 0u32;

    for (idx, pk) in packages.iter().enumerate() {
        if pk.kind == 0 {
            if base_idx.is_none() {
                base_idx = Some(idx);
            }
            if base_title == 0 && pk.title != 0 {
                base_title = pk.title;
            }
        } else if pk.kind == 1 {
            if update_idx.is_none() || pk.version > packages[update_idx.unwrap()].version {
                update_idx = Some(idx);
            }
            if pk.title != 0 && (update_title == 0 || pk.version >= update_ver) {
                update_title = pk.title;
                update_ver = pk.version;
            }
        }
    }

    let newest = update_idx.or(base_idx)?;
    let base = base_idx.unwrap_or(newest);

    let mut npdm_pid = 0u64;
    if base_title == 0 && update_title == 0 {
        for idx in [newest, base] {
            if let Some(npdm) = get_fact(&packages[idx], base_fact, 0) {
                npdm_pid = parse_npdm_tid(npdm);
                if npdm_pid != 0 {
                    break;
                }
            }
        }
    }

    let resolved_tid = if base_title != 0 {
        base_title
    } else if update_title != 0 {
        update_title & !0xFFFu64
    } else {
        npdm_pid
    };

    let mut out = NupMeta {
        title_id: resolved_tid,
        ..NupMeta::default()
    };

    for idx in [newest, base] {
        let pk = &packages[idx];
        if out.version.is_empty() {
            if let Some(v) = get_fact(pk, base_fact, 3) {
                out.version = cstr_utf8(v);
            }
        }
        if out.title.is_empty() {
            if let Some(t) = get_fact(pk, base_fact, 4) {
                out.title = cstr_utf8(t);
            }
        }
        if out.publisher.is_empty() {
            if let Some(p) = get_fact(pk, base_fact, 5) {
                out.publisher = cstr_utf8(p);
            }
        }
        if let Some(nacp) = get_fact(pk, base_fact, 1) {
            if let Some((nt, np, nv)) = parse_nacp_bytes(nacp) {
                if out.title.is_empty() && !nt.is_empty() {
                    out.title = nt;
                }
                if out.publisher.is_empty() && !np.is_empty() {
                    out.publisher = np;
                }
                if out.version.is_empty() && !nv.is_empty() {
                    out.version = nv;
                }
            }
        }
        if out.icon_bytes.is_none() {
            if let Some(icon) = get_fact(pk, base_fact, 2) {
                out.icon_bytes = Some(icon.clone());
            }
        }
    }

    Some(out)
}

/// Reads metadata from a local `.nup` file without scanning the payload (instant even for >18 GiB).
pub fn read_local_nup_meta(path: &Path) -> Option<NupMeta> {
    let mut file = std::fs::File::open(path).ok()?;
    parse_nup_with_reader(|offset, len| {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut buf = vec![0u8; len];
        let mut filled = 0;
        while filled < len {
            match file.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        buf.truncate(filled);
        Some(buf)
    })
}

/// Reads metadata from an already-uploaded `.nup` on the Switch 2 / SD card.
pub fn read_sd_nup_meta(backend: &mut dyn StorageBackend, sd_path: &str) -> Option<NupMeta> {
    parse_nup_with_reader(|offset, len| backend.read_range(sd_path, offset, len).ok())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn push_tlv(buf: &mut Vec<u8>, kind: u16, data: &[u8]) {
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(data);
    }

    pub(crate) fn build_synthetic_nup(tid: u64, title: &str, version: &str, icon: &[u8]) -> Vec<u8> {
        let mut meta_block = Vec::new();
        push_tlv(&mut meta_block, 1, b"META\x00\x00\x00\x00");
        push_tlv(&mut meta_block, 3, icon);
        push_tlv(&mut meta_block, 4, format!("{version}\0").as_bytes());
        push_tlv(&mut meta_block, 5, format!("{title}\0").as_bytes());
        push_tlv(&mut meta_block, 6, b"Nintendo\0");

        let toc_at = 0x80u64;
        let toc_size = 0x30 + 0x40;
        let meta_at = toc_at + toc_size as u64;

        let mut file = vec![0u8; meta_at as usize + meta_block.len()];
        file[0..4].copy_from_slice(b"NUP\x01");
        file[0x08..0x10].copy_from_slice(&toc_at.to_le_bytes());
        file[0x10..0x18].copy_from_slice(&(toc_size as u64).to_le_bytes());
        file[0x48..0x4C].copy_from_slice(&1u32.to_le_bytes());

        let t = toc_at as usize;
        file[t..t + 4].copy_from_slice(b"TOC\x01");
        let p = t + 0x30;
        file[p..p + 8].copy_from_slice(&tid.to_le_bytes());
        file[p + 0x18] = 0; // base
        file[p + 0x20..p + 0x28].copy_from_slice(&meta_at.to_le_bytes());
        file[p + 0x28..p + 0x2C].copy_from_slice(&(meta_block.len() as u32).to_le_bytes());
        file[meta_at as usize..].copy_from_slice(&meta_block);
        file
    }

    #[test]
    fn parses_local_nup_binary_metadata() {
        let bytes = build_synthetic_nup(
            0x0400F2C0115B6000,
            "The Legend of Zelda: Tears of the Kingdom",
            "1.4.3",
            b"\xFF\xD8\xFF\xD9",
        );
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("kanso_nup_test_{nanos}.nup"));
        std::fs::write(&path, &bytes).unwrap();
        let meta = read_local_nup_meta(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(meta.title_id, 0x0400F2C0115B6000);
        assert_eq!(meta.title, "The Legend of Zelda: Tears of the Kingdom");
        assert_eq!(meta.version, "1.4.3");
        assert_eq!(meta.icon_bytes.as_deref(), Some(b"\xFF\xD8\xFF\xD9".as_slice()));
    }
}
