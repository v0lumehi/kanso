//! Layout of a Nintendo RomFS image (`romfs.bin`) built from a file tree: header, file data and the four
//! metadata tables (directory hash, directory entries, file hash, file entries), as `hacbrewpack` writes them.
//!
//! The caller writes the image in one pass: [`RomFsLayout::header`], zeros up to [`RomFsLayout::DATA_OFFSET`],
//! each file's bytes at its offset (zero padding between), then [`RomFsLayout::tables`] at
//! [`RomFsLayout::tables_offset`]. Nothing of the file data has to be held in memory.

use alloc::vec;
use alloc::vec::Vec;

use crate::error::UnpackError;

const EMPTY: u32 = 0xFFFF_FFFF;
const HEADER_SIZE: u64 = 0x50;
const DIR_ENTRY: usize = 0x18;
const FILE_ENTRY: usize = 0x20;
const FILE_ALIGN: u64 = 0x10;

/// A folder of the tree. Index 0 is the root (its name is empty).
#[derive(Clone, Debug, Default)]
pub struct TreeDir {
    pub name: Vec<u8>,
    pub dirs: Vec<usize>,
    pub files: Vec<usize>,
}

/// A file of the tree. `source` is the caller's own index (in the container's file table).
#[derive(Clone, Debug)]
pub struct TreeFile {
    pub name: Vec<u8>,
    pub size: u64,
    pub source: usize,
}

/// Where one file's bytes go in the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub source: usize,
    /// Offset in the image (not relative to the data region).
    pub offset: u64,
    pub size: u64,
}

/// The computed image.
#[derive(Clone, Debug)]
pub struct RomFsLayout {
    pub header: [u8; HEADER_SIZE as usize],
    /// Files in the order their bytes appear in the image.
    pub files: Vec<Placed>,
    pub tables_offset: u64,
    pub tables: Vec<u8>,
    pub total_size: u64,
}

fn align(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

fn entry_len(fixed: usize, name: &[u8]) -> usize {
    fixed + name.len().div_ceil(4) * 4
}

/// The RomFS path hash of `name` under the entry at `parent`.
pub fn path_hash(parent: u32, name: &[u8]) -> u32 {
    let mut h = parent ^ 123_456_789;
    for &b in name {
        h = h.rotate_right(5) ^ u32::from(b);
    }
    h
}

/// Buckets of a hash table for `n` entries (the rule of the console's own builder).
pub fn bucket_count(n: usize) -> usize {
    if n < 3 {
        3
    } else if n < 19 {
        n | 1
    } else {
        let mut c = n;
        while [2, 3, 5, 7, 11, 13, 17].iter().any(|p| c % p == 0) {
            c += 1;
        }
        c
    }
}

fn put32(b: &mut [u8], o: usize, v: u32) -> Result<(), UnpackError> {
    b.get_mut(o..o + 4)
        .ok_or(UnpackError::Overflow("RomFS table write"))?
        .copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn put64(b: &mut [u8], o: usize, v: u64) -> Result<(), UnpackError> {
    b.get_mut(o..o + 8)
        .ok_or(UnpackError::Overflow("RomFS table write"))?
        .copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn get32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4)
        .map_or(EMPTY, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn to_u32(v: usize) -> Result<u32, UnpackError> {
    u32::try_from(v).map_err(|_| UnpackError::Overflow("RomFS table offset"))
}

impl RomFsLayout {
    /// Where the file data starts.
    pub const DATA_OFFSET: u64 = 0x200;

    /// Lays out `dirs` (index 0 the root) and `files`. Folders are visited depth first, children in the order given.
    pub fn build(dirs: &[TreeDir], files: &[TreeFile]) -> Result<Self, UnpackError> {
        Self::build_impl::<u8, fn(usize) -> u8>(dirs, files, None)
    }

    /// Lays out `dirs` and `files` with tree/metadata order preserved, while placing file data ordered stably
    /// by `data_key(file.source)` (e.g. source container offset for sequential reads).
    pub fn build_with_data_order<K: Ord, F: FnMut(usize) -> K>(
        dirs: &[TreeDir],
        files: &[TreeFile],
        data_key: F,
    ) -> Result<Self, UnpackError> {
        Self::build_impl(dirs, files, Some(data_key))
    }

    fn build_impl<K: Ord, F: FnMut(usize) -> K>(
        dirs: &[TreeDir],
        files: &[TreeFile],
        data_key: Option<F>,
    ) -> Result<Self, UnpackError> {
        if dirs.is_empty() {
            return Err(UnpackError::InvalidFormat("RomFS tree has no root".into()));
        }
        // Visit order (depth first) with each folder's parent.
        let mut order: Vec<(usize, usize)> = Vec::with_capacity(dirs.len());
        let mut stack = vec![(0usize, 0usize)];
        let mut seen = vec![false; dirs.len()];
        while let Some((d, parent)) = stack.pop() {
            let seen_d = seen.get_mut(d).ok_or(UnpackError::Overflow("RomFS folder index"))?;
            if *seen_d {
                return Err(UnpackError::InvalidFormat("RomFS tree has a loop".into()));
            }
            *seen_d = true;
            order.push((d, parent));
            if let Some(dir) = dirs.get(d) {
                for &c in dir.dirs.iter().rev() {
                    stack.push((c, d));
                }
            }
        }

        // Entry offsets.
        let mut dir_off = vec![EMPTY; dirs.len()];
        let mut at = 0usize;
        for &(d, _) in &order {
            dir_off[d] = to_u32(at)?;
            at += entry_len(DIR_ENTRY, &dirs[d].name);
        }
        let dir_meta_len = at;
        let mut file_off = vec![EMPTY; files.len()];
        let mut file_parent = vec![0usize; files.len()];
        let mut file_order = Vec::with_capacity(files.len());
        at = 0;
        for &(d, _) in &order {
            for &f in &dirs[d].files {
                let file = files.get(f).ok_or(UnpackError::Overflow("RomFS file index"))?;
                if file_off[f] != EMPTY {
                    return Err(UnpackError::InvalidFormat("RomFS file listed twice".into()));
                }
                file_off[f] = to_u32(at)?;
                file_parent[f] = d;
                file_order.push(f);
                at += entry_len(FILE_ENTRY, &file.name);
            }
        }
        let file_meta_len = at;

        // Precompute O(1) sibling links across all visited folders and files.
        let mut dir_sibling = vec![EMPTY; dirs.len()];
        let mut file_sibling = vec![EMPTY; files.len()];
        for &(d, _) in &order {
            let dir = &dirs[d];
            for pair in dir.dirs.windows(2) {
                if let (Some(&next_off), Some(slot)) =
                    (dir_off.get(pair[1]), dir_sibling.get_mut(pair[0]))
                {
                    *slot = next_off;
                }
            }
            for pair in dir.files.windows(2) {
                if let (Some(&next_off), Some(slot)) =
                    (file_off.get(pair[1]), file_sibling.get_mut(pair[0]))
                {
                    *slot = next_off;
                }
            }
        }

        // File data placement (optionally ordered by container offset for sequential reads).
        let mut data_order = file_order.clone();
        if let Some(mut key_fn) = data_key {
            data_order.sort_by_key(|&f| key_fn(files[f].source));
        }
        let mut placed = Vec::with_capacity(data_order.len());
        let mut data_end = 0u64;
        let mut data_rel = vec![0u64; files.len()];
        for &f in &data_order {
            let start = align(data_end, FILE_ALIGN);
            data_rel[f] = start;
            placed.push(Placed {
                source: files[f].source,
                offset: Self::DATA_OFFSET + start,
                size: files[f].size,
            });
            data_end = start
                .checked_add(files[f].size)
                .ok_or(UnpackError::Overflow("RomFS data size"))?;
        }

        // Tables.
        let dir_buckets = bucket_count(order.len());
        let file_buckets = bucket_count(file_order.len());
        let mut dir_hash = vec![0u8; dir_buckets * 4];
        let mut file_hash = vec![0u8; file_buckets * 4];
        for b in dir_hash.chunks_exact_mut(4).chain(file_hash.chunks_exact_mut(4)) {
            b.copy_from_slice(&EMPTY.to_le_bytes());
        }
        let mut dir_meta = vec![0u8; dir_meta_len];
        for &(d, parent) in &order {
            let dir = &dirs[d];
            let o = dir_off[d] as usize;
            let sibling = dir_sibling[d];
            let bucket = path_hash(dir_off[parent], &dir.name) as usize % dir_buckets;
            put32(&mut dir_meta, o, dir_off[parent])?;
            put32(&mut dir_meta, o + 4, sibling)?;
            put32(&mut dir_meta, o + 8, dir.dirs.first().map_or(EMPTY, |&c| dir_off[c]))?;
            put32(&mut dir_meta, o + 12, dir.files.first().map_or(EMPTY, |&c| file_off[c]))?;
            put32(&mut dir_meta, o + 16, get32(&dir_hash, bucket * 4))?;
            put32(&mut dir_meta, o + 20, to_u32(dir.name.len())?)?;
            dir_meta
                .get_mut(o + DIR_ENTRY..o + DIR_ENTRY + dir.name.len())
                .ok_or(UnpackError::Overflow("RomFS folder name"))?
                .copy_from_slice(&dir.name);
            put32(&mut dir_hash, bucket * 4, dir_off[d])?;
        }
        let mut file_meta = vec![0u8; file_meta_len];
        for &f in &file_order {
            let file = &files[f];
            let parent = file_parent[f];
            let o = file_off[f] as usize;
            let sibling = file_sibling[f];
            let bucket = path_hash(dir_off[parent], &file.name) as usize % file_buckets;
            put32(&mut file_meta, o, dir_off[parent])?;
            put32(&mut file_meta, o + 4, sibling)?;
            put64(&mut file_meta, o + 8, data_rel[f])?;
            put64(&mut file_meta, o + 16, file.size)?;
            put32(&mut file_meta, o + 24, get32(&file_hash, bucket * 4))?;
            put32(&mut file_meta, o + 28, to_u32(file.name.len())?)?;
            file_meta
                .get_mut(o + FILE_ENTRY..o + FILE_ENTRY + file.name.len())
                .ok_or(UnpackError::Overflow("RomFS file name"))?
                .copy_from_slice(&file.name);
            put32(&mut file_hash, bucket * 4, file_off[f])?;
        }

        let tables_offset = align(Self::DATA_OFFSET + data_end, 4);
        let dir_hash_off = tables_offset;
        let dir_meta_off = dir_hash_off + dir_hash.len() as u64;
        let file_hash_off = dir_meta_off + dir_meta.len() as u64;
        let file_meta_off = file_hash_off + file_hash.len() as u64;
        let mut header = [0u8; HEADER_SIZE as usize];
        for (i, v) in [
            HEADER_SIZE,
            dir_hash_off,
            dir_hash.len() as u64,
            dir_meta_off,
            dir_meta.len() as u64,
            file_hash_off,
            file_hash.len() as u64,
            file_meta_off,
            file_meta.len() as u64,
            Self::DATA_OFFSET,
        ]
        .iter()
        .enumerate()
        {
            put64(&mut header, i * 8, *v)?;
        }
        let mut tables = dir_hash;
        tables.extend_from_slice(&dir_meta);
        tables.extend_from_slice(&file_hash);
        tables.extend_from_slice(&file_meta);
        let total_size = tables_offset + tables.len() as u64;
        Ok(Self {
            header,
            files: placed,
            tables_offset,
            tables,
            total_size,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_bucket_rules() {
        assert_eq!(path_hash(0, b""), 123_456_789);
        assert_eq!(bucket_count(0), 3);
        assert_eq!(bucket_count(4), 5);
        assert_eq!(bucket_count(18), 19);
        // 19 is not divisible by 2..17; 20 -> 23.
        assert_eq!(bucket_count(19), 19);
        assert_eq!(bucket_count(20), 23);
    }

    #[test]
    fn lays_out_files_aligned_after_the_header() {
        let dirs = vec![
            TreeDir { name: Vec::new(), dirs: vec![1], files: vec![0] },
            TreeDir { name: b"Data".to_vec(), dirs: Vec::new(), files: vec![1, 2] },
        ];
        let files = vec![
            TreeFile { name: b"a.bin".to_vec(), size: 5, source: 10 },
            TreeFile { name: b"b".to_vec(), size: 17, source: 11 },
            TreeFile { name: b"empty".to_vec(), size: 0, source: 12 },
        ];
        let l = RomFsLayout::build(&dirs, &files).unwrap();
        let offs: Vec<(usize, u64)> = l.files.iter().map(|p| (p.source, p.offset)).collect();
        assert_eq!(offs, vec![(10, 0x200), (11, 0x210), (12, 0x230)]);
        assert_eq!(l.tables_offset, 0x230);
        assert_eq!(l.total_size, l.tables_offset + l.tables.len() as u64);
        assert_eq!(u64::from_le_bytes(l.header[0..8].try_into().unwrap()), 0x50);
        assert_eq!(u64::from_le_bytes(l.header[0x48..0x50].try_into().unwrap()), 0x200);
    }

    #[test]
    fn builds_with_data_order_and_preserves_500_sibling_chain() {
        let count = 500usize;
        let files: Vec<TreeFile> = (0..count)
            .map(|i| TreeFile {
                name: alloc::format!("f_{i:03}.bin").into_bytes(),
                size: ((i % 19) + 1) as u64,
                source: i,
            })
            .collect();
        let dirs = vec![TreeDir {
            name: Vec::new(),
            dirs: Vec::new(),
            files: (0..count).collect(),
        }];
        // Reverse container offsets relative to tree order.
        let l = RomFsLayout::build_with_data_order(&dirs, &files, |src| count - src).unwrap();
        let sources: Vec<usize> = l.files.iter().map(|p| p.source).collect();
        let expected_sources: Vec<usize> = (0..count).rev().collect();
        assert_eq!(sources, expected_sources);

        // Every placed file offset is 16-byte aligned and monotonic.
        let mut prev_end = RomFsLayout::DATA_OFFSET;
        for p in &l.files {
            assert_eq!(p.offset % 16, 0);
            assert!(p.offset >= prev_end);
            prev_end = p.offset + p.size;
        }

        // Walk the sibling chain in file_meta: must visit all 500 files in original tree order.
        let dm_len = u64::from_le_bytes(l.header[0x20..0x28].try_into().unwrap()) as usize;
        let dh_len = u64::from_le_bytes(l.header[0x10..0x18].try_into().unwrap()) as usize;
        let fh_len = u64::from_le_bytes(l.header[0x30..0x38].try_into().unwrap()) as usize;
        let dm = &l.tables[dh_len..dh_len + dm_len];
        let fm = &l.tables[dh_len + dm_len + fh_len..];
        let mut cur = get32(dm, 12);
        let mut walked = Vec::new();
        while cur != EMPTY {
            let off = cur as usize;
            let nlen = get32(fm, off + 28) as usize;
            walked.push(fm[off + FILE_ENTRY..off + FILE_ENTRY + nlen].to_vec());
            cur = get32(fm, off + 4);
        }
        let expected_names: Vec<Vec<u8>> = files.iter().map(|f| f.name.clone()).collect();
        assert_eq!(walked, expected_names);
    }
}
