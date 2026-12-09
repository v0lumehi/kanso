//! `.nup` containers (format version 1, as nx2-flow and nxkit write them): the base game, updates and DLC of a
//! Switch 2 game in one file. Each package has an `exefs/` and `romfs/` tree; every file is stored raw or as one
//! zstd frame, with its SHA-256. Nothing is encrypted. The layout follows `nxkit/crates/nxb-extract/src/nup`.
//!
//! The container is untrusted input: every offset, size and count is checked against the file before use.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::UnpackError;
use crate::sha256::sha256;
use crate::traits::{read_exact_at, UnpackFile, ZstdCodec};

/// Folder index meaning "none".
pub const NO_DIR: u32 = 0xFFFF_FFFF;
const BASE: u8 = 0;
const UPDATE: u8 = 1;
/// Package kind of add-on content (DLC, and the extra content of a Switch 2 Edition).
const ADD_ON: u8 = 2;
/// The title ID bits that an application, its update and its add-on content share (the top byte differs between a
/// Switch 1 application and its Switch 2 Edition program, the low 12 bits are the kind and index).
const FAMILY_BITS: u64 = 0x00FF_FFFF_FFFF_F000;
const STANDALONE: u8 = 1;
/// Meta record types.
pub const T_NACP: u16 = 2;
pub const T_ICON: u16 = 3;
const MAX_TOC: u64 = 512 << 20;
/// Upper bound for one small file read whole into memory (`main.npdm`).
const MAX_SMALL: u64 = 16 << 20;

fn bad(m: impl Into<String>) -> UnpackError {
    UnpackError::InvalidFormat(m.into())
}

fn u16le(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32le(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64le(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8).map_or(0, |s| {
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        u64::from_le_bytes(a)
    })
}

fn to_usize(v: u64, what: &'static str) -> Result<usize, UnpackError> {
    usize::try_from(v).map_err(|_| UnpackError::Overflow(what))
}

/// One package record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NupPackage {
    pub title_id: u64,
    pub exefs: u32,
    pub romfs: u32,
    pub version: u32,
    pub kind: u8,
    pub flags: u8,
    meta_off: u64,
    meta_size: u32,
}

/// One file record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NupFile {
    pub name: Vec<u8>,
    pub size: u64,
    pub sha: [u8; 32],
    pub off: u64,
    pub stored: u64,
    pub zstd: bool,
}

/// A checked container (its table of contents in memory, no file data).
#[derive(Clone, Debug)]
pub struct Nup {
    pub packages: Vec<NupPackage>,
    dirs: Vec<(Vec<u8>, u32, u32)>,
    pub files: Vec<NupFile>,
    slots: Vec<u32>,
}

/// What to unpack: the package whose code is taken, the folder its RomFS comes from, and the game's program ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub package: usize,
    pub romfs: u32,
    pub program_id: u64,
    /// Version of the chosen package (0 for the base game).
    pub version: u32,
    /// Title ID of the base game package (of the chosen package when there is no base game): the family of its
    /// add-on content ([`Nup::add_ons`]).
    pub base_title_id: u64,
}

impl Nup {
    /// Reads and checks the header and the table of contents (with its SHA-256) of the container in `file`.
    pub fn parse<F: UnpackFile>(file: &mut F) -> Result<Self, UnpackError> {
        let fsize = file.size()?;
        if fsize < 0x80 {
            return Err(bad("not a NUP (too short)"));
        }
        let mut h = [0u8; 0x80];
        read_exact_at(file, 0, 0, &mut h)?;
        if &h[..3] != b"NUP" {
            return Err(bad("not a NUP"));
        }
        if h[3] != 1 {
            return Err(UnpackError::UnsupportedVersion(format!("NUP format version {}; this reads version 1", h[3])));
        }
        let (hsize, toc_off, toc_size) = (u64::from(u16le(&h, 4)), u64le(&h, 8), u64le(&h, 16));
        let mut toc_sha = [0u8; 32];
        toc_sha.copy_from_slice(&h[24..56]);
        let (blob, declared, npkg, flags) = (u64le(&h, 56), u64le(&h, 64), u32le(&h, 72) as usize, u32le(&h, 76));
        if hsize < 0x80 || toc_off != hsize || flags != 0 {
            return Err(bad("unsupported NUP header"));
        }
        if declared != fsize {
            return Err(bad(format!("the file has {fsize} bytes, its header says {declared} (copied partly?)")));
        }
        if toc_size > MAX_TOC || blob < toc_off + toc_size || blob % 16 != 0 || blob > fsize {
            return Err(bad("NUP table of contents and data overlap"));
        }
        let mut toc = vec![0u8; to_usize(toc_size, "NUP TOC size")?];
        read_exact_at(file, toc_off, 0, &mut toc)?;
        if sha256(&toc) != toc_sha {
            return Err(bad("NUP table of contents does not match its SHA-256 (damaged file)"));
        }
        Self::parse_toc(&toc, npkg, blob, fsize)
    }

    fn parse_toc(toc: &[u8], npkg: usize, blob: u64, fsize: u64) -> Result<Self, UnpackError> {
        let (tpkg, ndirs, nfiles, pool_off, pool_size) =
            (u32le(toc, 4) as usize, u64le(toc, 8), u64le(toc, 16), u64le(toc, 24), u64le(toc, 32));
        let need = 0x30u64
            .checked_add((tpkg as u64).saturating_mul(0x40))
            .and_then(|x| x.checked_add(ndirs.saturating_mul(0x18)))
            .and_then(|x| x.checked_add(nfiles.saturating_mul(0x50)))
            .unwrap_or(u64::MAX);
        let tl = toc.len() as u64;
        if toc.get(..4) != Some(b"TOC\x01")
            || tpkg != npkg
            || npkg == 0
            || tl < need
            || pool_off < need
            || pool_off.checked_add(pool_size).is_none_or(|e| e > tl)
            || (pool_off - need) % 4 != 0
        {
            return Err(bad("malformed NUP table of contents"));
        }
        let pool = toc
            .get(pool_off as usize..(pool_off + pool_size) as usize)
            .ok_or_else(|| bad("NUP name pool out of bounds"))?;
        let name = |o: u32, n: u32| -> Result<Vec<u8>, UnpackError> {
            pool.get(o as usize..(o as usize).saturating_add(n as usize))
                .map(<[u8]>::to_vec)
                .ok_or_else(|| bad("NUP name out of bounds"))
        };
        let mut p = 0x30usize;
        let mut packages = Vec::with_capacity(npkg);
        for i in 0..npkg {
            let r = toc.get(p..p + 0x40).ok_or_else(|| bad("NUP package out of bounds"))?;
            let k = NupPackage {
                title_id: u64le(r, 0),
                exefs: u32le(r, 12),
                romfs: u32le(r, 16),
                version: u32le(r, 20),
                kind: r[24],
                flags: r[25],
                meta_off: u64le(r, 32),
                meta_size: u32le(r, 40),
            };
            if k.kind > 4 || u16le(r, 26) != 0 || u32le(r, 28) != 0 || k.flags & !STANDALONE != 0 {
                return Err(bad(format!("NUP package {i} has an unknown kind or reserved fields set")));
            }
            let root = u32le(r, 8);
            let dir_bad = |d: u32| d != NO_DIR && u64::from(d) >= ndirs;
            if u64::from(root) >= ndirs
                || dir_bad(k.exefs)
                || dir_bad(k.romfs)
                || (k.meta_size != 0 && k.meta_off.checked_add(u64::from(k.meta_size)).is_none_or(|e| e > fsize))
            {
                return Err(bad(format!("NUP package {i} out of bounds")));
            }
            packages.push(k);
            p += 0x40;
        }
        let mut dirs = Vec::with_capacity(ndirs.min(1 << 20) as usize);
        for _ in 0..ndirs {
            let r = toc.get(p..p + 0x18).ok_or_else(|| bad("NUP folder out of bounds"))?;
            dirs.push((name(u32le(r, 0), u32le(r, 4))?, u32le(r, 8), u32le(r, 12)));
            p += 0x18;
        }
        let mut files = Vec::with_capacity(nfiles.min(1 << 20) as usize);
        for _ in 0..nfiles {
            let r = toc.get(p..p + 0x50).ok_or_else(|| bad("NUP file out of bounds"))?;
            let n = name(u32le(r, 0), u32le(r, 4))?;
            let (size, off, stored) = (u64le(r, 8), u64le(r, 16), u64le(r, 24));
            let mut sha = [0u8; 32];
            sha.copy_from_slice(&r[32..64]);
            let (codec, cflags) = (r[64], r[65]);
            let shown = String::from_utf8_lossy(&n).into_owned();
            if codec > 1 || cflags != 0 {
                return Err(bad(format!("NUP file {shown:?} uses codec {codec}; this reads raw and zstd")));
            }
            let bounds_bad = size != 0
                && (off < blob
                    || off.checked_add(stored).is_none_or(|e| e > fsize)
                    || off % 16 != 0
                    || stored == 0
                    || (codec == 0 && stored != size));
            let empty_bad = size == 0 && (off != 0 || stored != 0 || codec != 0);
            if bounds_bad || empty_bad {
                return Err(bad(format!("NUP file {shown:?} out of bounds")));
            }
            files.push(NupFile { name: n, size, sha, off, stored, zstd: codec == 1 });
            p += 0x50;
        }
        let mut slots = Vec::new();
        while p + 4 <= pool_off as usize {
            slots.push(u32le(toc, p));
            p += 4;
        }
        for (n, first, count) in &dirs {
            if u64::from(*first) + u64::from(*count) > slots.len() as u64 {
                return Err(bad(format!("NUP folder {:?} out of bounds", String::from_utf8_lossy(n))));
            }
        }
        if slots.iter().any(|&s| u64::from(s) >= ndirs + nfiles) {
            return Err(bad("NUP folder child out of bounds"));
        }
        Ok(Self { packages, dirs, files, slots })
    }

    /// The children of folder `d`: (name, is folder, index), sorted by name, dump-tool `.listing` files left out.
    pub fn children(&self, d: u32) -> Vec<(Vec<u8>, bool, usize)> {
        let Some((_, first, count)) = self.dirs.get(d as usize) else {
            return Vec::new();
        };
        let nd = self.dirs.len();
        let slots = self.slots.get(*first as usize..(*first as usize + *count as usize)).unwrap_or(&[]);
        let mut out: Vec<(Vec<u8>, bool, usize)> = slots
            .iter()
            .filter_map(|&s| {
                let s = s as usize;
                if s < nd {
                    self.dirs.get(s).map(|d| (d.0.clone(), true, s))
                } else {
                    let f = self.files.get(s - nd)?;
                    (f.name != b".listing").then(|| (f.name.clone(), false, s - nd))
                }
            })
            .collect();
        out.sort();
        out
    }

    /// The add-on content of the game whose base package has title ID `base_tid`: (index, RomFS folder) for each
    /// add-on package with a RomFS, lowest index first; of two packages with one index the newer version.
    ///
    /// An add-on content ID is the application ID's family plus 0x1000, with the index in the low 12 bits. A
    /// Switch 2 Edition keeps the add-on IDs of its Switch 1 application (Super Mario Bros. Wonder: program
    /// 0x040015100B514001, add-on 0x010015100B515001), so the top byte is not compared.
    pub fn add_ons(&self, base_tid: u64) -> Vec<(u32, u32)> {
        let family = base_tid & FAMILY_BITS;
        let mut best: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
        for k in &self.packages {
            if k.kind != ADD_ON || k.romfs == NO_DIR {
                continue;
            }
            if (k.title_id & FAMILY_BITS).wrapping_sub(0x1000) != family {
                continue;
            }
            let index = (k.title_id & 0xFFF) as u32;
            if best.get(&index).is_none_or(|&(v, _)| k.version > v) {
                best.insert(index, (k.version, k.romfs));
            }
        }
        best.into_iter().map(|(i, (_, d))| (i, d)).collect()
    }

    /// The file `name` directly in folder `d`.
    pub fn child_file(&self, d: u32, name: &[u8]) -> Option<usize> {
        self.children(d).into_iter().find(|(n, isdir, _)| n == name && !isdir).map(|x| x.2)
    }

    /// The meta records of package `k` (first record of each type kept).
    pub fn meta<F: UnpackFile>(&self, file: &mut F, k: usize) -> Result<BTreeMap<u16, Vec<u8>>, UnpackError> {
        let mut out = BTreeMap::new();
        let Some(pkg) = self.packages.get(k) else {
            return Ok(out);
        };
        if pkg.meta_size == 0 {
            return Ok(out);
        }
        let mut b = vec![0u8; pkg.meta_size as usize];
        read_exact_at(file, pkg.meta_off, 0, &mut b)?;
        let mut p = 0usize;
        while p + 8 <= b.len() {
            let (t, n) = (u16le(&b, p), u32le(&b, p + 4) as usize);
            p += 8;
            let v = b.get(p..p.saturating_add(n)).ok_or_else(|| bad("NUP meta record runs past its block"))?;
            out.entry(t).or_insert_with(|| v.to_vec());
            p += n;
        }
        Ok(out)
    }

    /// A small file (raw or one zstd frame) read whole, decompressed and checked (for `main.npdm`).
    pub fn read_small<F: UnpackFile, Z: ZstdCodec>(
        &self,
        file: &mut F,
        zstd: &Z,
        i: usize,
    ) -> Result<Vec<u8>, UnpackError> {
        let f = self.files.get(i).ok_or_else(|| bad("NUP file index out of bounds"))?;
        if f.size > MAX_SMALL || f.stored > MAX_SMALL {
            return Err(bad(format!(
                "{} is too large to read whole ({} bytes)",
                String::from_utf8_lossy(&f.name),
                f.size
            )));
        }
        let mut data = vec![0u8; to_usize(f.size, "NUP small file")?];
        if f.zstd {
            let mut packed = vec![0u8; to_usize(f.stored, "NUP small file")?];
            read_exact_at(file, f.off, 0, &mut packed)?;
            let got = zstd.decompress_into(&packed, &mut data)?;
            if got != data.len() {
                return Err(bad(format!(
                    "{} does not match its size (damaged file)",
                    String::from_utf8_lossy(&f.name)
                )));
            }
        } else {
            read_exact_at(file, f.off, 0, &mut data)?;
        }
        if sha256(&data) != f.sha {
            return Err(bad(format!("{} does not match its SHA-256 (damaged file)", String::from_utf8_lossy(&f.name))));
        }
        Ok(data)
    }

    /// The version to unpack: the base game (the Switch 2 one when there are several) with its newest update;
    /// the update's code, and its RomFS (else the base game's). The package must have `exefs/main` and
    /// `exefs/main.npdm`.
    pub fn pick<F: UnpackFile, Z: ZstdCodec>(&self, file: &mut F, zstd: &Z) -> Result<Choice, UnpackError> {
        let bases: Vec<usize> = (0..self.packages.len()).filter(|&i| self.packages[i].kind == BASE).collect();
        let base =
            bases.iter().copied().find(|&i| self.packages[i].title_id >> 56 == 0x04).or_else(|| bases.first().copied());
        let family = base.map(|b| self.packages[b].title_id & !0xFFF);
        let update = (0..self.packages.len())
            .filter(|&i| {
                let k = &self.packages[i];
                k.kind == UPDATE
                    && match family {
                        Some(fam) => k.title_id & !0xFFF == fam,
                        None => k.flags & STANDALONE != 0,
                    }
            })
            .max_by_key(|&i| self.packages[i].version);
        let chosen = update.or(base).ok_or_else(|| bad("no base game in this NUP (and no standalone update)"))?;
        let k = &self.packages[chosen];
        let (Some(npdm), Some(_)) = (self.child_file(k.exefs, b"main.npdm"), self.child_file(k.exefs, b"main")) else {
            return Err(bad("the NUP package has no exefs/main and exefs/main.npdm"));
        };
        let program_id = npdm_program_id(&self.read_small(file, zstd, npdm)?)?;
        let romfs = if k.romfs != NO_DIR { k.romfs } else { base.map_or(NO_DIR, |b| self.packages[b].romfs) };
        if romfs == NO_DIR {
            return Err(bad("no romfs/ in this NUP"));
        }
        let base_title_id = base.map_or(k.title_id, |b| self.packages[b].title_id);
        Ok(Choice { package: chosen, romfs, program_id, version: k.version, base_title_id })
    }
}

/// The ACI0 program ID of an NPDM.
pub fn npdm_program_id(npdm: &[u8]) -> Result<u64, UnpackError> {
    if npdm.len() < 0x80 || npdm.get(..4) != Some(b"META") {
        return Err(bad("main.npdm is not an NPDM"));
    }
    let (off, size) = (u32le(npdm, 0x70) as usize, u32le(npdm, 0x74) as usize);
    let aci = off
        .checked_add(size)
        .and_then(|end| npdm.get(off..end))
        .ok_or_else(|| bad("main.npdm: ACI0 outside the file"))?;
    if aci.len() < 0x18 || aci.get(..4) != Some(b"ACI0") {
        return Err(bad("main.npdm has no ACI0 section"));
    }
    Ok(u64le(aci, 0x10))
}
