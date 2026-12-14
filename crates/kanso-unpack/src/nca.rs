//! NCA3 header parser, CTR key derivation, section reader, and `.nsp`/`.nsz` package loader.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use crate::bktr::{bucket_parse_relocs, BktrReloc};
use crate::compress::NcaCompressionInfo;
use crate::crypto::{aes128_ctr_apply, xts_decrypt_nintendo, zeroize_bytes, Aes128Ctx};
use crate::error::{CancelToken, ProgressSink, UnpackError, UnpackProgress};
use crate::keystore::{make_sd_path, KeyStore, MAX_KEY_REVS};
use crate::ncz::NcaDataSource;
use crate::pfs0::{ends_with_ci, read_pfs0_entries, read_u32_le, read_u64_le, subslice};
use crate::traits::{read_exact_at, OpenMode, UnpackFile, UnpackFs, ZstdCodec};

/// Largest sparse bucket tree table read into memory.
const SPARSE_MAX_TABLE_SIZE: u64 = 256 * 1024 * 1024;

/// Sparse layer of an NCA3 section (`NcaSparseInfo` at fs header `0x148`).
///
/// A sparse section keeps only the parts of its data that a later patch still reads.
/// Its `start..end` is the full virtual range, which can reach past the end of the NCA file.
/// The kept data and the bucket tree that maps it live at `physical_offset`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NcaSparseInfo {
    /// Bucket tree table offset, relative to `physical_offset`.
    pub meta_offset: u64,
    pub meta_size: u64,
    pub entry_count: u32,
    /// Absolute NCA offset of the kept data.
    pub physical_offset: u64,
    pub generation: u16,
}

impl NcaSparseInfo {
    /// Parses the sparse info of a decrypted fs header; `None` when the section has no sparse layer.
    pub fn parse(raw: &[u8; 0x200]) -> Result<Option<Self>, UnpackError> {
        let generation = u16::from_le_bytes([raw[0x170], raw[0x171]]);
        if generation == 0 {
            return Ok(None);
        }
        if raw.get(0x158..0x15C) != Some(b"BKTR".as_slice()) {
            return Err(UnpackError::InvalidFormat(String::from("Sparse NCA section missing BKTR header")));
        }
        Ok(Some(Self {
            meta_offset: read_u64_le(raw, 0x148)?,
            meta_size: read_u64_le(raw, 0x150)?,
            entry_count: read_u32_le(raw, 0x160)?,
            physical_offset: read_u64_le(raw, 0x168)?,
            generation,
        }))
    }

    /// Absolute NCA end of the kept data and the bucket tree table.
    pub fn physical_end(&self) -> Option<u64> {
        self.physical_offset.checked_add(self.meta_offset)?.checked_add(self.meta_size)
    }
}

/// Metadata for a single NCA3 section (`0..4`).
#[derive(Clone)]
pub struct NcaSectionInfo {
    pub valid: bool,
    pub start: u64,
    pub end: u64,
    pub fs_type: u8,
    pub hash_type: u8,
    pub encryption: u8,
    pub upper: [u8; 8],
    pub raw: [u8; 0x200],
    pub sparse: Option<NcaSparseInfo>,
    pub compression: Option<NcaCompressionInfo>,
}

impl Default for NcaSectionInfo {
    fn default() -> Self {
        Self {
            valid: false,
            start: 0,
            end: 0,
            fs_type: 0,
            hash_type: 0,
            encryption: 0,
            upper: [0u8; 8],
            raw: [0u8; 0x200],
            sparse: None,
            compression: None,
        }
    }
}

/// Decrypted NCA3 metadata and backing data source.
pub struct NcaFile<'a, F: UnpackFs> {
    pub src: NcaDataSource<'a, F>,
    pub content_type: u8,
    pub title_id: u64,
    pub key_generation: u8,
    pub key_area: u8,
    pub rights_id: [u8; 16],
    pub enc_key_area: [[u8; 16]; 4],
    pub sections: [NcaSectionInfo; 4],
    pub ctr_ctx: Option<Aes128Ctx>,
    /// Parsed sparse bucket trees, filled on the first read of a sparse section.
    pub sparse_maps: [Option<Vec<BktrReloc>>; 4],
}

impl<F: UnpackFs> Drop for NcaFile<'_, F> {
    fn drop(&mut self) {
        self.ctr_ctx = None;
        zeroize_bytes(&mut self.rights_id);
        for key in self.enc_key_area.iter_mut() {
            zeroize_bytes(key);
        }
    }
}

impl<'a, F: UnpackFs> NcaFile<'a, F> {
    /// Opens an `.nca` or `.ncz` entry inside a package and XTS-decrypts its `0xC00` NCA3 header.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        fs: &'a F,
        ks: &KeyStore,
        pkg_file: Rc<RefCell<F::File>>,
        entry_off: u64,
        entry_size: u64,
        is_ncz: bool,
        tmp_dir: &str,
        tmp_id: &str,
    ) -> Result<Self, UnpackError> {
        let src = if is_ncz {
            NcaDataSource::open_ncz(fs, pkg_file, entry_off, entry_size, tmp_dir, tmp_id)?
        } else {
            NcaDataSource::open_plain_nca(fs, pkg_file, entry_off, entry_size)?
        };

        let mut h = [0u8; 0xC00];
        let hdr_src = subslice(&src.header_4000, 0, 0xC00)?;
        h.copy_from_slice(hdr_src);

        let mut hk1_bytes = [0u8; 16];
        let mut hk2_bytes = [0u8; 16];
        hk1_bytes.copy_from_slice(&ks.header_key[..16]);
        hk2_bytes.copy_from_slice(&ks.header_key[16..]);
        let hk1 = Aes128Ctx::new(&hk1_bytes);
        let hk2 = Aes128Ctx::new(&hk2_bytes);
        zeroize_bytes(&mut hk1_bytes);
        zeroize_bytes(&mut hk2_bytes);

        xts_decrypt_nintendo(&hk1, &hk2, &mut h, 0x200, 0);
        drop(hk1);
        drop(hk2);

        if h.get(0x200..0x204) != Some(b"NCA3".as_slice()) {
            zeroize_bytes(&mut h);
            return Err(UnpackError::InvalidFormat(String::from(
                "Not an NCA3 header (wrong header_key in prod.keys?)",
            )));
        }

        let content_type = h[0x205];
        let title_id = read_u64_le(&h, 0x210)?;
        let key_generation = h[0x206].max(h[0x220]);
        let key_area = h[0x207];

        let mut rights_id = [0u8; 16];
        rights_id.copy_from_slice(subslice(&h, 0x230, 16)?);

        let mut enc_key_area = [[0u8; 16]; 4];
        for (i, slot) in enc_key_area.iter_mut().enumerate() {
            slot.copy_from_slice(subslice(&h, 0x300 + 16 * i, 16)?);
        }

        let mut sections: [NcaSectionInfo; 4] = Default::default();
        for (i, sec) in sections.iter_mut().enumerate() {
            let st = u64::from(read_u32_le(&h, 0x240 + 16 * i)?) * 0x200;
            let en = u64::from(read_u32_le(&h, 0x244 + 16 * i)?) * 0x200;
            if st == 0 && en == 0 {
                continue;
            }
            sec.raw.copy_from_slice(subslice(&h, 0x400 + 0x200 * i, 0x200)?);
            let sparse = match NcaSparseInfo::parse(&sec.raw) {
                Ok(sparse) => sparse,
                Err(err) => {
                    zeroize_bytes(&mut h);
                    return Err(err);
                }
            };
            let compression = match NcaCompressionInfo::parse(&sec.raw) {
                Ok(compression) => compression,
                Err(err) => {
                    zeroize_bytes(&mut h);
                    return Err(err);
                }
            };
            // A sparse section's virtual range may pass the file end; only its kept data must fit.
            let stored_end = match sparse {
                Some(sp) => sp.physical_end(),
                None => Some(en),
            };
            if st == 0 || en <= st || stored_end.is_none_or(|e| e > src.virtual_size) {
                zeroize_bytes(&mut h);
                return Err(UnpackError::InvalidFormat(String::from("Invalid NCA section bounds")));
            }
            sec.valid = true;
            sec.start = st;
            sec.end = en;
            sec.fs_type = sec.raw[2];
            sec.hash_type = sec.raw[3];
            sec.encryption = sec.raw[4];
            sec.upper = read_u64_le(&sec.raw, 0x140)?.to_be_bytes();
            sec.sparse = sparse;
            sec.compression = compression;
        }

        zeroize_bytes(&mut h);
        Ok(Self {
            src,
            content_type,
            title_id,
            key_generation,
            key_area,
            rights_id,
            enc_key_area,
            sections,
            ctr_ctx: None,
            sparse_maps: Default::default(),
        })
    }

    /// True when any section of this NCA has a sparse layer (its data is only complete with its patch).
    pub fn is_sparse(&self) -> bool {
        self.sections.iter().any(|s| s.valid && s.sparse.is_some())
    }

    /// Reads and parses the sparse bucket tree of section `sec_idx` once.
    fn load_sparse_map(&mut self, sec_idx: usize, ks: &KeyStore) -> Result<(), UnpackError> {
        if self.sparse_maps.get(sec_idx).is_some_and(Option::is_some) {
            return Ok(());
        }
        let (sp, sec_len, encryption, upper) = {
            let s = self
                .sections
                .get(sec_idx)
                .ok_or_else(|| UnpackError::InvalidFormat(String::from("Invalid section index")))?;
            let sp = s.sparse.ok_or_else(|| UnpackError::InvalidFormat(String::from("Section is not sparse")))?;
            (sp, s.end - s.start, s.encryption, s.upper)
        };

        let map = if sp.entry_count == 0 {
            // No kept data: the whole section reads as zeros.
            vec![BktrReloc { virt: 0, phys: 0, source: 1 }]
        } else {
            if sp.meta_size > SPARSE_MAX_TABLE_SIZE {
                return Err(UnpackError::InvalidFormat(String::from("Sparse table exceeds 256 MiB limit")));
            }
            let meta_abs =
                sp.physical_offset.checked_add(sp.meta_offset).ok_or(UnpackError::Overflow("sparse meta"))?;
            let tbl_len = usize::try_from(sp.meta_size).map_err(|_| UnpackError::Overflow("sparse table size"))?;
            let mut tbl = vec![0u8; tbl_len];
            self.src.read_pkg_exact(meta_abs, &mut tbl)?;
            if encryption == 3 || encryption == 4 {
                // The table uses the section counter with the sparse generation in place of its own.
                let mut meta_upper = upper;
                meta_upper[4..8].copy_from_slice(&(u32::from(sp.generation) << 16).to_be_bytes());
                let ctx = self.derive_ctr_key(ks)?;
                aes128_ctr_apply(ctx, &meta_upper, meta_abs, &mut tbl);
            } else if encryption != 1 {
                return Err(UnpackError::UnsupportedVersion(format!("Unsupported section encryption {encryption}")));
            }
            let (map, end) = bucket_parse_relocs(&tbl, sp.entry_count, sec_len)?;
            if end != sec_len || map.iter().any(|r| r.source > 1) {
                return Err(UnpackError::InvalidFormat(String::from("Corrupt sparse table")));
            }
            map
        };
        let slot = self.sparse_maps.get_mut(sec_idx).ok_or(UnpackError::Overflow("sparse map slot"))?;
        *slot = Some(map);
        Ok(())
    }

    /// Reads decrypted bytes of a sparse section: kept ranges from the file, dropped ranges as zeros.
    fn read_sparse_plain(
        &mut self,
        sec_idx: usize,
        ks: &KeyStore,
        rel_off: u64,
        dst: &mut [u8],
    ) -> Result<(), UnpackError> {
        if self.src.is_ncz {
            return Err(UnpackError::UnsupportedVersion(String::from(
                "Sparse NCA sections inside NCZ are not supported",
            )));
        }
        self.load_sparse_map(sec_idx, ks)?;
        let (start, end, encryption, upper, sp) = {
            let s = self
                .sections
                .get(sec_idx)
                .ok_or_else(|| UnpackError::InvalidFormat(String::from("Invalid section index")))?;
            let sp = s.sparse.ok_or_else(|| UnpackError::InvalidFormat(String::from("Section is not sparse")))?;
            (s.start, s.end, s.encryption, s.upper, sp)
        };
        let sec_len = end - start;
        let phys_size = sp.meta_offset.checked_add(sp.meta_size).ok_or(UnpackError::Overflow("sparse size"))?;
        if encryption != 1 && encryption != 3 && encryption != 4 {
            return Err(UnpackError::UnsupportedVersion(format!("Unsupported section encryption {encryption}")));
        }

        let mut pos = 0usize;
        while pos < dst.len() {
            let v = rel_off.checked_add(pos as u64).ok_or(UnpackError::Overflow("sparse virtual offset"))?;
            let (seg, seg_end) = {
                let map = self
                    .sparse_maps
                    .get(sec_idx)
                    .and_then(Option::as_ref)
                    .ok_or_else(|| UnpackError::Io(String::from("Sparse table unavailable")))?;
                let lo = map.partition_point(|r| r.virt <= v).saturating_sub(1);
                let seg = map
                    .get(lo)
                    .cloned()
                    .ok_or_else(|| UnpackError::InvalidFormat(String::from("Missing sparse entry")))?;
                let seg_end = map.get(lo + 1).map(|next| next.virt).unwrap_or(sec_len);
                (seg, seg_end)
            };
            if v < seg.virt || v >= seg_end {
                return Err(UnpackError::InvalidFormat(String::from("Sparse read outside table")));
            }
            let n = usize::try_from((seg_end - v).min((dst.len() - pos) as u64))
                .map_err(|_| UnpackError::Overflow("sparse chunk"))?;
            let slice = dst.get_mut(pos..pos + n).ok_or(UnpackError::Overflow("sparse dst slice"))?;
            if seg.source == 1 {
                slice.fill(0);
            } else {
                let phys = seg.phys.checked_add(v - seg.virt).ok_or(UnpackError::Overflow("sparse physical offset"))?;
                if phys.checked_add(n as u64).is_none_or(|e| e > phys_size) {
                    return Err(UnpackError::InvalidFormat(String::from("Sparse entry exceeds kept data")));
                }
                self.src.read_pkg_exact(sp.physical_offset + phys, slice)?;
                if encryption != 1 {
                    // Kept data is still encrypted for its virtual position in the full NCA.
                    let ctx = self.derive_ctr_key(ks)?;
                    aes128_ctr_apply(ctx, &upper, start + v, slice);
                }
            }
            pos += n;
        }
        Ok(())
    }

    /// Derives and caches the AES-128-CTR context for this NCA if not yet derived.
    pub fn derive_ctr_key(&mut self, ks: &KeyStore) -> Result<&Aes128Ctx, UnpackError> {
        if self.ctr_ctx.is_none() {
            let rev = usize::from(self.key_generation.saturating_sub(1));
            if rev >= MAX_KEY_REVS {
                return Err(UnpackError::UnsupportedVersion(format!("Unsupported key revision {rev}")));
            }

            let has_rid = self.rights_id.iter().any(|&b| b != 0);
            let mut sec_key = if has_rid {
                let has_tk = ks.has_titlekek.get(rev).copied().unwrap_or(false);
                if !has_tk {
                    return Err(UnpackError::MissingKey { kind: "titlekek", detail: format!("titlekek_{rev:02x}") });
                }
                let mut tk_key = ks.find_title_key(&self.rights_id).ok_or_else(|| UnpackError::MissingKey {
                    kind: "common ticket/title key",
                    detail: format!("title_id {:016x}", self.title_id),
                })?;
                let tk_bytes = ks.titlekek.get(rev).ok_or(UnpackError::Overflow("rev"))?;
                let tk = Aes128Ctx::new(tk_bytes);
                tk.decrypt_ecb(&mut tk_key);
                tk_key
            } else {
                let area = usize::from(self.key_area);
                let has_kak = ks.has_kak.get(area).and_then(|a| a.get(rev)).copied().unwrap_or(false);
                if area >= 3 || !has_kak {
                    return Err(UnpackError::MissingKey {
                        kind: "key_area_key",
                        detail: format!("area {area} rev {rev:02x}"),
                    });
                }
                let kak_bytes = ks.kak.get(area).and_then(|a| a.get(rev)).ok_or(UnpackError::Overflow("kak"))?;
                let mut key = self.enc_key_area[2];
                let kk = Aes128Ctx::new(kak_bytes);
                kk.decrypt_ecb(&mut key);
                key
            };

            let ctx = Aes128Ctx::new(&sec_key);
            zeroize_bytes(&mut sec_key);
            self.ctr_ctx = Some(ctx);
        }

        self.ctr_ctx.as_ref().ok_or_else(|| UnpackError::Io(String::from("CTR context unavailable")))
    }

    /// Reads decrypted bytes from section `sec_idx` at section-relative offset `rel_off`.
    #[allow(clippy::too_many_arguments)]
    pub fn read_section_plain<Z: ZstdCodec, P: ProgressSink>(
        &mut self,
        sec_idx: usize,
        ks: &KeyStore,
        rel_off: u64,
        dst: &mut [u8],
        zstd: &Z,
        cancel: &CancelToken,
        progress: &mut P,
        prog_state: &mut UnpackProgress,
    ) -> Result<(), UnpackError> {
        let (valid, start, end, encryption, upper, sparse) = {
            let s = self
                .sections
                .get(sec_idx)
                .ok_or_else(|| UnpackError::InvalidFormat(String::from("Invalid section index")))?;
            (s.valid, s.start, s.end, s.encryption, s.upper, s.sparse.is_some())
        };
        let len_u64 = u64::try_from(dst.len()).map_err(|_| UnpackError::Overflow("section read len"))?;
        let rel_end = rel_off.checked_add(len_u64).ok_or(UnpackError::Overflow("section read end"))?;
        if !valid || rel_end > (end - start) {
            return Err(UnpackError::InvalidFormat(String::from("Section read out of bounds")));
        }
        if sparse {
            return self.read_sparse_plain(sec_idx, ks, rel_off, dst);
        }
        let abs_off = start.checked_add(rel_off).ok_or(UnpackError::Overflow("section abs_off"))?;

        if self.src.is_ncz {
            return self.src.read_ncz_plain(abs_off, dst, zstd, cancel, progress, prog_state);
        }

        self.src.read_pkg_exact(abs_off, dst)?;
        if encryption == 1 {
            return Ok(());
        }
        if encryption == 3 || encryption == 4 {
            let ctx = self.derive_ctr_key(ks)?;
            aes128_ctr_apply(ctx, &upper, abs_off, dst);
            return Ok(());
        }
        Err(UnpackError::UnsupportedVersion(format!("Unsupported section encryption {encryption}")))
    }
}

/// Extracts `(offset, size)` of the innermost IVFC data level for a RomFS section.
pub fn ivfc_data_span(s: &NcaSectionInfo, check_physical_bounds: bool) -> Option<(u64, u64)> {
    if !s.valid || s.hash_type != 3 || s.raw.get(8..12) != Some(b"IVFC".as_slice()) {
        return None;
    }
    let levels = read_u32_le(&s.raw, 0x14).ok()?;
    if !(2..=7).contains(&levels) {
        return None;
    }
    let last = 0x18 + 0x18 * usize::try_from(levels - 2).ok()?;
    let off = read_u64_le(&s.raw, last).ok()?;
    let size = read_u64_le(&s.raw, last + 8).ok()?;
    if check_physical_bounds {
        let end = off.checked_add(size)?;
        (end <= (s.end - s.start)).then_some((off, size))
    } else {
        (size > 0).then_some((off, size))
    }
}

/// Opened `.nsp` or `.nsz` PFS0 container holding `.tik` keys and `.nca`/`.ncz` files.
pub struct Package<'a, F: UnpackFs> {
    pub ncas: Vec<NcaFile<'a, F>>,
}

impl<'a, F: UnpackFs> Package<'a, F> {
    /// Opens a package file, parses its PFS0 directory, loads `.tik` entries into `ks`,
    /// and opens all `.nca` and `.ncz` entries.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        path: &str,
        sd_prefix: &str,
        ks: &mut KeyStore,
        tmp_dir: &str,
        tmp_prefix: &str,
        fs: &'a F,
    ) -> Result<Self, UnpackError> {
        let real_path = make_sd_path(sd_prefix, path);
        let mut file = fs.open(&real_path, OpenMode::Read)?;
        let sz = file.size()?;
        if sz == 0 {
            return Err(UnpackError::InvalidFormat(format!("Empty package file: {real_path}")));
        }

        let entries = read_pfs0_entries(&mut file, 0, sz)?;
        for entry in &entries {
            if ends_with_ci(&entry.name, ".tik") && entry.size >= 0x2C0 {
                let mut tik = [0u8; 0x2C0];
                if read_exact_at(&mut file, 0, entry.offset, &mut tik).is_ok() && tik[0x281] == 0 {
                    let mut rid = [0u8; 16];
                    let mut enc_key = [0u8; 16];
                    if let (Some(r), Some(k)) = (tik.get(0x2A0..0x2B0), tik.get(0x180..0x190)) {
                        rid.copy_from_slice(r);
                        enc_key.copy_from_slice(k);
                        ks.add_title_key(&rid, &enc_key);
                    }
                    zeroize_bytes(&mut rid);
                    zeroize_bytes(&mut enc_key);
                }
                zeroize_bytes(&mut tik);
            }
        }

        let pkg_file = Rc::new(RefCell::new(file));
        let mut ncas = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            let is_nca = ends_with_ci(&entry.name, ".nca");
            let is_ncz = ends_with_ci(&entry.name, ".ncz");
            if !is_nca && !is_ncz {
                continue;
            }
            let tmp_id = format!("{tmp_prefix}_{i}");
            let nca = NcaFile::open(fs, ks, Rc::clone(&pkg_file), entry.offset, entry.size, is_ncz, tmp_dir, &tmp_id)?;
            ncas.push(nca);
        }

        Ok(Self { ncas })
    }

    /// Returns the index of the NCA matching `content_type` with the smallest `title_id`.
    pub fn pick_index(&self, content_type: u8) -> Option<usize> {
        let mut best: Option<(usize, u64)> = None;
        for (idx, nca) in self.ncas.iter().enumerate() {
            if nca.content_type == content_type {
                match best {
                    None => best = Some((idx, nca.title_id)),
                    Some((_, tid)) if nca.title_id < tid => best = Some((idx, nca.title_id)),
                    _ => {}
                }
            }
        }
        best.map(|(idx, _)| idx)
    }
}
