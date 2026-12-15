//! Pure `#![no_std]` Nintendo Switch RomFS / IVFC Level 6 index and path lookup.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::nso::{rd32, rd64};

const ROMFS_EMPTY: u32 = 0xFFFF_FFFF;

#[allow(clippy::result_unit_err)]
pub trait RomFsRead {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, ()>;
}

impl RomFsRead for &[u8] {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, ()> {
        let start = usize::try_from(offset).map_err(|_| ())?;
        if start >= self.len() {
            return Ok(0);
        }
        let avail = self.len() - start;
        let n = avail.min(buf.len());
        buf[..n].copy_from_slice(&self[start..start + n]);
        Ok(n)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomFsFileEntry {
    pub data_offset: u64,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomFsDirChild {
    pub name: String,
    pub is_dir: bool,
    pub file_size: u64,
}

/// In-memory RomFS metadata tree referencing byte offsets in the underlying `romfs.bin`.
#[derive(Clone, Debug)]
pub struct RomFsIndex {
    pub data_base_offset: u64,
    dir_meta: Vec<u8>,
    file_meta: Vec<u8>,
}

impl RomFsIndex {
    /// Parses a Switch `romfs.bin` (either raw RomFS starting with header size `0x50`
    /// or IVFC-prefixed image). Only metadata tables are loaded into RAM.
    pub fn parse(reader: &dyn RomFsRead) -> Result<Self, String> {
        let mut head = [0u8; 0x60];
        let got = reader.read_at(0, &mut head).map_err(|_| String::from("Failed reading romfs.bin header"))?;
        if got < 0x50 {
            return Err(String::from("romfs.bin too small"));
        }

        let romfs_base = if &head[0..4] == b"IVFC" {
            let levels = rd32(&head, 0x0C) as usize;
            if !(2..=7).contains(&levels) {
                return Err(String::from("Invalid IVFC level count"));
            }
            let last_off = 0x10 + 0x18 * (levels - 2);
            if last_off + 16 > got {
                return Err(String::from("IVFC header truncated"));
            }
            let lv6_off = rd64(&head, last_off);
            let mut sub = [0u8; 0x50];
            let sub_got = reader
                .read_at(lv6_off, &mut sub)
                .map_err(|_| String::from("Failed reading IVFC level 6 RomFS header"))?;
            if sub_got < 0x50 {
                return Err(String::from("Truncated IVFC RomFS header"));
            }
            head[..0x50].copy_from_slice(&sub);
            lv6_off
        } else {
            0
        };

        let hdr_sz = rd64(&head, 0x00);
        if hdr_sz != 0x50 {
            return Err(format!("Unsupported RomFS header size: {hdr_sz:#x}"));
        }
        let dir_meta_off = rd64(&head, 0x18);
        let dir_meta_sz = rd64(&head, 0x20) as usize;
        let file_meta_off = rd64(&head, 0x38);
        let file_meta_sz = rd64(&head, 0x40) as usize;
        let data_off = rd64(&head, 0x48);

        if dir_meta_sz > 64 * 1024 * 1024 || file_meta_sz > 64 * 1024 * 1024 {
            return Err(String::from("RomFS metadata table exceeds limit"));
        }

        let dir_meta = Self::read_exact_table(reader, romfs_base + dir_meta_off, dir_meta_sz)?;
        let file_meta = Self::read_exact_table(reader, romfs_base + file_meta_off, file_meta_sz)?;

        Ok(Self { data_base_offset: romfs_base + data_off, dir_meta, file_meta })
    }

    fn read_exact_table(reader: &dyn RomFsRead, offset: u64, size: usize) -> Result<Vec<u8>, String> {
        let mut out = vec![0u8; size];
        let mut done = 0usize;
        while done < size {
            let n = reader
                .read_at(offset + done as u64, &mut out[done..])
                .map_err(|_| String::from("Failed reading RomFS metadata table"))?;
            if n == 0 {
                return Err(String::from("Unexpected EOF in RomFS metadata table"));
            }
            done += n;
        }
        Ok(out)
    }

    fn read_dir_node(&self, off: u32) -> Option<(u32, u32, u32, &str)> {
        let o = off as usize;
        if off == ROMFS_EMPTY || o.checked_add(0x18)? > self.dir_meta.len() {
            return None;
        }
        let sibling = rd32(&self.dir_meta, o + 4);
        let child_dir = rd32(&self.dir_meta, o + 8);
        let child_file = rd32(&self.dir_meta, o + 12);
        let name_len = rd32(&self.dir_meta, o + 20) as usize;
        let end = o + 0x18 + name_len;
        if end > self.dir_meta.len() {
            return None;
        }
        let name = core::str::from_utf8(&self.dir_meta[o + 0x18..end]).ok()?;
        Some((sibling, child_dir, child_file, name))
    }

    fn read_file_node(&self, off: u32) -> Option<(u32, u64, u64, &str)> {
        let o = off as usize;
        if off == ROMFS_EMPTY || o.checked_add(0x20)? > self.file_meta.len() {
            return None;
        }
        let sibling = rd32(&self.file_meta, o + 4);
        let data_off = rd64(&self.file_meta, o + 8);
        let size = rd64(&self.file_meta, o + 16);
        let name_len = rd32(&self.file_meta, o + 28) as usize;
        let end = o + 0x20 + name_len;
        if end > self.file_meta.len() {
            return None;
        }
        let name = core::str::from_utf8(&self.file_meta[o + 0x20..end]).ok()?;
        Some((sibling, self.data_base_offset + data_off, size, name))
    }

    /// Strips optional `rom:/` prefix and splits into path segments.
    pub fn normalize_rel_path(path: &str) -> &str {
        let s = if let Some((_, rest)) = path.split_once(":/") {
            rest
        } else if let Some((_, rest)) = path.split_once(':') {
            rest
        } else {
            path
        };
        s.trim_matches('/')
    }

    /// Resolves a normalized relative RomFS path into clean segments, skipping empty and `.`
    /// components and unwinding `..` (returning `None` if `..` escapes above root).
    fn resolve_segments(rel: &str) -> Option<Vec<&str>> {
        let mut segs = Vec::new();
        for comp in rel.split('/') {
            match comp {
                "" | "." => {}
                ".." => {
                    segs.pop()?;
                }
                _ => segs.push(comp),
            }
        }
        Some(segs)
    }

    fn find_dir_segments(&self, segs: &[&str]) -> Option<u32> {
        let mut cur_dir = 0u32;
        if segs.is_empty() {
            return Some(0);
        }
        let max_dirs = (self.dir_meta.len() / 0x18).saturating_add(1);
        let mut depth_steps = 0usize;
        for &comp in segs {
            depth_steps += 1;
            if depth_steps > max_dirs {
                return None;
            }
            let (_, mut child_dir, _, _) = self.read_dir_node(cur_dir)?;
            let mut matched = None;
            let mut sib_steps = 0usize;
            while child_dir != ROMFS_EMPTY {
                if sib_steps >= max_dirs {
                    return None;
                }
                sib_steps += 1;
                let (sib, _, _, name) = self.read_dir_node(child_dir)?;
                if name == comp {
                    matched = Some(child_dir);
                    break;
                }
                child_dir = sib;
            }
            cur_dir = matched?;
        }
        Some(cur_dir)
    }

    fn find_dir_offset(&self, rel: &str) -> Option<u32> {
        let segs = Self::resolve_segments(rel)?;
        self.find_dir_segments(&segs)
    }

    pub fn lookup_file(&self, path: &str) -> Option<RomFsFileEntry> {
        let rel = Self::normalize_rel_path(path);
        if matches!(rel.split('/').rfind(|p| !p.is_empty()), None | Some(".") | Some("..")) {
            return None;
        }
        let mut segs = Self::resolve_segments(rel)?;
        let fname = segs.pop()?;
        let parent_dir = self.find_dir_segments(&segs)?;
        let (_, _, mut child_file, _) = self.read_dir_node(parent_dir)?;
        let max_files = (self.file_meta.len() / 0x20).saturating_add(1);
        let mut steps = 0usize;
        while child_file != ROMFS_EMPTY {
            if steps >= max_files {
                return None;
            }
            steps += 1;
            let (sib, data_offset, size, name) = self.read_file_node(child_file)?;
            if name == fname {
                return Some(RomFsFileEntry { data_offset, size });
            }
            child_file = sib;
        }
        None
    }

    pub fn is_dir(&self, path: &str) -> bool {
        let rel = Self::normalize_rel_path(path);
        self.find_dir_offset(rel).is_some()
    }

    pub fn list_dir(&self, path: &str) -> Option<Vec<RomFsDirChild>> {
        let rel = Self::normalize_rel_path(path);
        let dir_off = self.find_dir_offset(rel)?;
        let (_, mut child_dir, mut child_file, _) = self.read_dir_node(dir_off)?;
        let max_dirs = (self.dir_meta.len() / 0x18).saturating_add(1);
        let max_files = (self.file_meta.len() / 0x20).saturating_add(1);
        let mut out = Vec::new();
        let mut d_steps = 0usize;
        while child_dir != ROMFS_EMPTY {
            if d_steps >= max_dirs {
                return None;
            }
            d_steps += 1;
            let (sib, _, _, name) = self.read_dir_node(child_dir)?;
            out.push(RomFsDirChild { name: String::from(name), is_dir: true, file_size: 0 });
            child_dir = sib;
        }
        let mut f_steps = 0usize;
        while child_file != ROMFS_EMPTY {
            if f_steps >= max_files {
                return None;
            }
            f_steps += 1;
            let (sib, _, size, name) = self.read_file_node(child_file)?;
            out.push(RomFsDirChild { name: String::from(name), is_dir: false, file_size: size });
            child_file = sib;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nso::align_up;

    fn build_synthetic_romfs() -> Vec<u8> {
        // Root dir (0) -> subdir "data" (dir_off=0x18) -> file "level.bin" (file_off=0) = b"KANSO"
        let mut dir_meta = Vec::new();
        let mut file_meta = Vec::new();

        let push_dir = |buf: &mut Vec<u8>, parent: u32, sib: u32, child_dir: u32, child_file: u32, name: &str| {
            let start = buf.len();
            let total = align_up(0x18 + name.len(), 4);
            buf.resize(start + total, 0);
            buf[start..start + 4].copy_from_slice(&parent.to_le_bytes());
            buf[start + 4..start + 8].copy_from_slice(&sib.to_le_bytes());
            buf[start + 8..start + 12].copy_from_slice(&child_dir.to_le_bytes());
            buf[start + 12..start + 16].copy_from_slice(&child_file.to_le_bytes());
            buf[start + 16..start + 20].copy_from_slice(&ROMFS_EMPTY.to_le_bytes());
            buf[start + 20..start + 24].copy_from_slice(&(name.len() as u32).to_le_bytes());
            buf[start + 24..start + 24 + name.len()].copy_from_slice(name.as_bytes());
        };
        let push_file = |buf: &mut Vec<u8>, parent: u32, sib: u32, off: u64, sz: u64, name: &str| {
            let start = buf.len();
            let total = align_up(0x20 + name.len(), 4);
            buf.resize(start + total, 0);
            buf[start..start + 4].copy_from_slice(&parent.to_le_bytes());
            buf[start + 4..start + 8].copy_from_slice(&sib.to_le_bytes());
            buf[start + 8..start + 16].copy_from_slice(&off.to_le_bytes());
            buf[start + 16..start + 24].copy_from_slice(&sz.to_le_bytes());
            buf[start + 24..start + 28].copy_from_slice(&ROMFS_EMPTY.to_le_bytes());
            buf[start + 28..start + 32].copy_from_slice(&(name.len() as u32).to_le_bytes());
            buf[start + 32..start + 32 + name.len()].copy_from_slice(name.as_bytes());
        };

        push_dir(&mut dir_meta, 0, ROMFS_EMPTY, 0x18, ROMFS_EMPTY, "");
        push_dir(&mut dir_meta, 0, ROMFS_EMPTY, ROMFS_EMPTY, 0, "data");
        push_file(&mut file_meta, 0x18, ROMFS_EMPTY, 0, 5, "level.bin");

        let dir_meta_off = 0x60u64;
        let file_meta_off = dir_meta_off + dir_meta.len() as u64;
        let data_off = align_up(file_meta_off as usize + file_meta.len(), 0x10) as u64;

        let mut img = vec![0u8; data_off as usize + 5];
        img[0..8].copy_from_slice(&0x50u64.to_le_bytes());
        img[0x18..0x20].copy_from_slice(&dir_meta_off.to_le_bytes());
        img[0x20..0x28].copy_from_slice(&(dir_meta.len() as u64).to_le_bytes());
        img[0x38..0x40].copy_from_slice(&file_meta_off.to_le_bytes());
        img[0x40..0x48].copy_from_slice(&(file_meta.len() as u64).to_le_bytes());
        img[0x48..0x50].copy_from_slice(&data_off.to_le_bytes());
        img[dir_meta_off as usize..dir_meta_off as usize + dir_meta.len()].copy_from_slice(&dir_meta);
        img[file_meta_off as usize..file_meta_off as usize + file_meta.len()].copy_from_slice(&file_meta);
        img[data_off as usize..].copy_from_slice(b"KANSO");
        img
    }

    #[test]
    fn parses_romfs_and_looks_up_files_and_dirs() {
        let raw = build_synthetic_romfs();
        let slice: &[u8] = &raw;
        let idx = RomFsIndex::parse(&slice).unwrap();
        let entry = idx.lookup_file("rom:/data/level.bin").unwrap();
        assert_eq!(entry.size, 5);
        assert_eq!(&raw[entry.data_offset as usize..entry.data_offset as usize + 5], b"KANSO");
        let root_items = idx.list_dir("rom:/").unwrap();
        assert_eq!(root_items, vec![RomFsDirChild { name: String::from("data"), is_dir: true, file_size: 0 }]);
        let data_items = idx.list_dir("rom:/data").unwrap();
        assert_eq!(data_items, vec![RomFsDirChild { name: String::from("level.bin"), is_dir: false, file_size: 5 }]);
    }

    #[test]
    fn cyclic_dir_and_file_siblings_terminate_cleanly() {
        let mut raw = build_synthetic_romfs();
        // Corrupt subdir "data" (dir_meta + 0x18) sibling field (offset +4) to point to itself (0x18)
        let dir_meta_off = 0x60usize;
        raw[dir_meta_off + 0x18 + 4..dir_meta_off + 0x18 + 8].copy_from_slice(&0x18u32.to_le_bytes());
        // Also corrupt file "level.bin" (file_meta + 0) sibling field (offset +4) to point to itself (0)
        let file_meta_off = 0x60 + 0x18 + align_up(0x18 + 4, 4);
        raw[file_meta_off + 4..file_meta_off + 8].copy_from_slice(&0u32.to_le_bytes());

        let slice: &[u8] = &raw;
        let idx = RomFsIndex::parse(&slice).unwrap();
        assert!(idx.lookup_file("rom:/missing/level.bin").is_none());
        assert!(idx.lookup_file("rom:/data/missing.bin").is_none());
        assert!(idx.list_dir("rom:/").is_none());
        assert!(idx.list_dir("rom:/data").is_none());
    }

    /// The RomFS image the `.nup` unpacker builds (kanso-unpack `romfs_build`) is read by this index.
    #[test]
    fn reads_the_image_the_nup_unpacker_builds() {
        use kanso_unpack::romfs_build::{RomFsLayout, TreeDir, TreeFile};
        let dirs = vec![
            TreeDir { name: Vec::new(), dirs: vec![1], files: vec![0] },
            TreeDir { name: b"Data".to_vec(), dirs: Vec::new(), files: vec![1, 2] },
        ];
        let files = vec![
            TreeFile { name: b"top.txt".to_vec(), size: 3, source: 0 },
            TreeFile { name: b"a.bin".to_vec(), size: 5, source: 1 },
            TreeFile { name: b"b.bin".to_vec(), size: 0, source: 2 },
        ];
        let contents: [&[u8]; 3] = [b"top", b"KANSO", b""];
        let l = RomFsLayout::build(&dirs, &files).unwrap();
        let mut img = vec![0u8; l.total_size as usize];
        img[..0x50].copy_from_slice(&l.header);
        for p in &l.files {
            img[p.offset as usize..(p.offset + p.size) as usize].copy_from_slice(contents[p.source]);
        }
        img[l.tables_offset as usize..].copy_from_slice(&l.tables);

        let idx = RomFsIndex::parse(&img.as_slice()).unwrap();
        let read = |path: &str| {
            let e = idx.lookup_file(path).unwrap();
            img[e.data_offset as usize..(e.data_offset + e.size) as usize].to_vec()
        };
        assert_eq!(read("rom:/top.txt"), b"top");
        assert_eq!(read("rom:/Data/a.bin"), b"KANSO");
        assert_eq!(read("rom:/Data/b.bin"), b"");
        let names: Vec<String> = idx.list_dir("rom:/Data").unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, vec![String::from("a.bin"), String::from("b.bin")]);
        assert!(idx.is_dir("rom:/Data"));
    }

    #[test]
    fn resolves_dot_and_dotdot_and_double_slash_segments() {
        use kanso_unpack::romfs_build::{RomFsLayout, TreeDir, TreeFile};
        let dirs = vec![
            TreeDir { name: Vec::new(), dirs: vec![1, 2], files: vec![] },
            TreeDir { name: b"Archive".to_vec(), dirs: vec![3], files: vec![0] },
            TreeDir { name: b".nrr".to_vec(), dirs: Vec::new(), files: vec![1] },
            TreeDir { name: b"Sub".to_vec(), dirs: Vec::new(), files: Vec::new() },
        ];
        let files = vec![
            TreeFile { name: b"file".to_vec(), size: 3, source: 0 },
            TreeFile { name: b"file".to_vec(), size: 3, source: 1 },
        ];
        let contents: [&[u8]; 2] = [b"arc", b"nrr"];
        let l = RomFsLayout::build(&dirs, &files).unwrap();
        let mut img = vec![0u8; l.total_size as usize];
        img[..0x50].copy_from_slice(&l.header);
        for p in &l.files {
            img[p.offset as usize..(p.offset + p.size) as usize].copy_from_slice(contents[p.source]);
        }
        img[l.tables_offset as usize..].copy_from_slice(&l.tables);

        let idx = RomFsIndex::parse(&img.as_slice()).unwrap();
        let read = |path: &str| {
            let e = idx.lookup_file(path).unwrap();
            img[e.data_offset as usize..(e.data_offset + e.size) as usize].to_vec()
        };
        assert_eq!(read("Contents:/./Archive/file"), b"arc");
        assert_eq!(read("Contents://.nrr/file"), b"nrr");
        assert_eq!(read("Contents:/Archive/./Sub/../file"), b"arc");
        assert!(idx.is_dir("Contents:/./"));
        assert!(idx.is_dir("Contents:/Archive/./Sub/.."));
        assert!(idx.lookup_file("Contents:/../file").is_none());
        assert!(idx.lookup_file("Contents:/Archive/.").is_none());
    }
}
