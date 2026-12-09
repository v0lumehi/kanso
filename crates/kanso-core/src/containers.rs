//! Binary container metadata & embedded icon extractors (`.nup` and `.nro` ASET).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::library::parse_nacp;
use crate::platform::PlatformFs;

#[derive(Clone, Debug, Default)]
pub struct ContainerMeta {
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
    u64::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7]])
}

fn cstr_from_bytes(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from(core::str::from_utf8(&b[..end]).unwrap_or("").trim())
}

fn npdm_program_id(npdm: &[u8]) -> u64 {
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

pub fn parse_nup_metadata(fs: &dyn PlatformFs, path: &str) -> Option<ContainerMeta> {
    let head = fs.read_range(path, 0, 0x80)?;
    if head.len() < 0x80 || &head[0..4] != b"NUP\x01" {
        return None;
    }
    let toc_at = rd64(&head, 0x08);
    let toc_size = rd64(&head, 0x10);
    let count = rd32(&head, 0x48) as usize;
    if count == 0 || count > 64 || toc_size < (0x30 + count * 0x40) as u64 {
        return None;
    }

    let toc = fs.read_range(path, toc_at, 0x30 + count * 0x40)?;
    if toc.len() < 0x30 + count * 0x40 || &toc[0..4] != b"TOC\x01" {
        return None;
    }

    struct Pkg {
        title: u64,
        version: u32,
        kind: u8,
        facts: BTreeMap<u16, Vec<u8>>,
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

        let mut facts = BTreeMap::new();
        if meta_size > 0 && meta_size <= (8 << 20) {
            if let Some(block) = fs.read_range(path, meta_at, meta_size) {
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
        packages.push(Pkg { title, version, kind, facts });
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
                npdm_pid = npdm_program_id(npdm);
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

    let mut out = ContainerMeta { title_id: resolved_tid, ..ContainerMeta::default() };

    for idx in [newest, base] {
        let pk = &packages[idx];
        if out.version.is_empty() {
            if let Some(v) = get_fact(pk, base_fact, 3) {
                out.version = cstr_from_bytes(v);
            }
        }
        if out.title.is_empty() {
            if let Some(t) = get_fact(pk, base_fact, 4) {
                out.title = cstr_from_bytes(t);
            }
        }
        if out.publisher.is_empty() {
            if let Some(p) = get_fact(pk, base_fact, 5) {
                out.publisher = cstr_from_bytes(p);
            }
        }
        if let Some(nacp) = get_fact(pk, base_fact, 1) {
            if let Some(parsed) = parse_nacp(nacp) {
                if out.title.is_empty() && !parsed.title.is_empty() {
                    out.title = parsed.title;
                }
                if out.publisher.is_empty() && !parsed.publisher.is_empty() {
                    out.publisher = parsed.publisher;
                }
                if out.version.is_empty() && !parsed.version.is_empty() {
                    out.version = parsed.version;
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

pub fn parse_nro_metadata(fs: &dyn PlatformFs, path: &str) -> Option<ContainerMeta> {
    let head = fs.read_range(path, 0, 0x20)?;
    if head.len() < 0x20 || &head[0x10..0x14] != b"NRO0" {
        return None;
    }
    let nro_size = rd32(&head, 0x18) as u64;
    let aset = fs.read_range(path, nro_size, 0x38)?;
    if aset.len() < 0x38 || &aset[0x00..0x04] != b"ASET" {
        return None;
    }

    let icon_off = rd64(&aset, 0x08);
    let icon_size = rd64(&aset, 0x10) as usize;
    let nacp_off = rd64(&aset, 0x18);
    let nacp_size = rd64(&aset, 0x20) as usize;

    let mut out = ContainerMeta::default();
    if icon_size > 0 && icon_size <= (2 << 20) {
        if let Some(icon) = fs.read_range(path, nro_size + icon_off, icon_size) {
            out.icon_bytes = Some(icon);
        }
    }
    if nacp_size >= 0x3080 && nacp_size <= 0x8000 {
        if let Some(nacp) = fs.read_range(path, nro_size + nacp_off, nacp_size) {
            if let Some(parsed) = parse_nacp(&nacp) {
                out.title = parsed.title;
                out.publisher = parsed.publisher;
                out.version = parsed.version;
            }
        }
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::DirEntry;
    use alloc::vec;

    struct MemFs {
        path: &'static str,
        data: Vec<u8>,
    }

    impl PlatformFs for MemFs {
        fn exists(&self, p: &str) -> bool {
            p == self.path
        }
        fn is_dir(&self, _: &str) -> bool {
            false
        }
        fn read_dir(&self, _: &str) -> Vec<DirEntry> {
            Vec::new()
        }
        fn read_file(&self, p: &str) -> Option<Vec<u8>> {
            if p == self.path {
                Some(self.data.clone())
            } else {
                None
            }
        }
        fn write_file(&self, _: &str, _: &[u8]) -> bool {
            false
        }
        fn create_dir_all(&self, _: &str) -> bool {
            false
        }
        fn remove_file(&self, _: &str) -> bool {
            false
        }
        fn remove_dir_all(&self, _: &str) -> bool {
            false
        }
        fn rename(&self, _: &str, _: &str) -> bool {
            false
        }
    }

    fn push_tlv(buf: &mut Vec<u8>, kind: u16, data: &[u8]) {
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(data);
    }

    #[test]
    fn parses_nup_facts_and_icon() {
        let mut meta_block = Vec::new();
        push_tlv(&mut meta_block, 1, b"META\x00\x00\x00\x00");
        push_tlv(&mut meta_block, 3, b"\xFF\xD8\xFF\xD9");
        push_tlv(&mut meta_block, 4, b"1.4.0\0");
        push_tlv(&mut meta_block, 5, b"Mario Kart World\0");
        push_tlv(&mut meta_block, 6, b"Nintendo\0");

        let toc_at = 0x80u64;
        let toc_size = 0x30 + 0x40;
        let meta_at = toc_at + toc_size as u64;

        let mut file = vec![0u8; meta_at as usize + meta_block.len()];
        file[0..4].copy_from_slice(b"NUP\x01");
        file[0x08..0x10].copy_from_slice(&toc_at.to_le_bytes());
        file[0x10..0x18].copy_from_slice(&(toc_size as u64).to_le_bytes());
        file[0x48..0x4c].copy_from_slice(&1u32.to_le_bytes());

        let t = toc_at as usize;
        file[t..t + 4].copy_from_slice(b"TOC\x01");
        let p = t + 0x30;
        file[p..p + 8].copy_from_slice(&0x0100999000100000u64.to_le_bytes());
        file[p + 0x18] = 0; // base
        file[p + 0x20..p + 0x28].copy_from_slice(&meta_at.to_le_bytes());
        file[p + 0x28..p + 0x2c].copy_from_slice(&(meta_block.len() as u32).to_le_bytes());
        file[meta_at as usize..].copy_from_slice(&meta_block);

        let fs = MemFs { path: "/test.nup", data: file };
        let parsed = parse_nup_metadata(&fs, "/test.nup").unwrap();
        assert_eq!(parsed.title_id, 0x0100999000100000);
        assert_eq!(parsed.title, "Mario Kart World");
        assert_eq!(parsed.publisher, "Nintendo");
        assert_eq!(parsed.version, "1.4.0");
        assert_eq!(parsed.icon_bytes.unwrap(), b"\xFF\xD8\xFF\xD9");
    }

    #[test]
    fn parses_nro_aset_icon_and_nacp() {
        let nro_size = 0x100usize;
        let aset_size = 0x38usize;
        let icon = b"\xFF\xD8\xFF\xE0FAKEJPG";
        let mut nacp = vec![0u8; 0x4000];
        nacp[0..5].copy_from_slice(b"Kanso");
        nacp[0x3060..0x3065].copy_from_slice(b"0.1.0");

        let mut file = vec![0u8; nro_size + aset_size + icon.len() + nacp.len()];
        file[0x10..0x14].copy_from_slice(b"NRO0");
        file[0x18..0x1c].copy_from_slice(&(nro_size as u32).to_le_bytes());

        let a = nro_size;
        file[a..a + 4].copy_from_slice(b"ASET");
        let icon_off = aset_size as u64;
        let nacp_off = icon_off + icon.len() as u64;
        file[a + 0x08..a + 0x10].copy_from_slice(&icon_off.to_le_bytes());
        file[a + 0x10..a + 0x18].copy_from_slice(&(icon.len() as u64).to_le_bytes());
        file[a + 0x18..a + 0x20].copy_from_slice(&nacp_off.to_le_bytes());
        file[a + 0x20..a + 0x28].copy_from_slice(&(nacp.len() as u64).to_le_bytes());
        file[a + aset_size..a + aset_size + icon.len()].copy_from_slice(icon);
        file[a + aset_size + icon.len()..].copy_from_slice(&nacp);

        let fs = MemFs { path: "/app.nro", data: file };
        let parsed = parse_nro_metadata(&fs, "/app.nro").unwrap();
        assert_eq!(parsed.title, "Kanso");
        assert_eq!(parsed.version, "0.1.0");
        assert_eq!(parsed.icon_bytes.unwrap(), icon);
    }
}
