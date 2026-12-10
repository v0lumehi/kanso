use kanso_unpack::{aes128_ctr_apply, xts_decrypt_nintendo, Aes128Ctx};

use super::zstd_codec::zstd_compress_raw_rle;

pub const TEST_HK: [u8; 32] = [
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x21, 0x22,
    0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e, 0x2f,
];
pub const TEST_TK_KEK: [u8; 16] =
    [0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x3e, 0x3f];
pub const TEST_KAK: [u8; 16] =
    [0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x4b, 0x4c, 0x4d, 0x4e, 0x4f];
pub const TEST_CTR_KEY: [u8; 16] =
    [0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00, 0x11, 0x22, 0x33, 0x44];

pub fn w_u32le(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn w_u64le(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn xts_encrypt_nintendo(hk: &[u8; 32], data: &mut [u8], sector_size: usize, first_sector: u64) {
    let k1 = Aes128Ctx::new(hk[..16].try_into().unwrap());
    let k2 = Aes128Ctx::new(hk[16..].try_into().unwrap());
    for (sec_idx, sector) in (first_sector..).zip(data.chunks_mut(sector_size)) {
        let mut tweak = [0u8; 16];
        tweak[8..].copy_from_slice(&sec_idx.to_be_bytes());
        k2.encrypt_block(&mut tweak);
        for blk in sector.as_chunks_mut::<16>().0 {
            let mut tmp = [0u8; 16];
            for j in 0..16 {
                tmp[j] = blk[j] ^ tweak[j];
            }
            k1.encrypt_block(&mut tmp);
            for j in 0..16 {
                blk[j] = tmp[j] ^ tweak[j];
            }
            let mut carry = 0u8;
            for b in tweak.iter_mut() {
                let nc = *b >> 7;
                *b = (*b << 1) | carry;
                carry = nc;
            }
            if carry != 0 {
                tweak[0] ^= 0x87;
            }
        }
    }
}

pub fn build_pfs0(items: &[(&str, &[u8])]) -> Vec<u8> {
    let count = items.len();
    let mut str_len: usize = items.iter().map(|(n, _)| n.len() + 1).sum();
    let data_len: usize = items.iter().map(|(_, d)| d.len()).sum();
    let mut hdr_len = 16 + count * 24 + str_len;
    let pad = (16 - (hdr_len % 16)) % 16;
    hdr_len += pad;
    str_len += pad;

    let mut buf = vec![0u8; hdr_len + data_len];
    buf[..4].copy_from_slice(b"PFS0");
    w_u32le(&mut buf, 4, count as u32);
    w_u32le(&mut buf, 8, str_len as u32);

    let mut cur_str = 0usize;
    let mut cur_data = 0usize;
    for (i, (name, data)) in items.iter().enumerate() {
        let e = 16 + 24 * i;
        w_u64le(&mut buf, e, cur_data as u64);
        w_u64le(&mut buf, e + 8, data.len() as u64);
        w_u32le(&mut buf, e + 16, cur_str as u32);
        let nb = name.as_bytes();
        let str_off = 16 + count * 24 + cur_str;
        buf[str_off..str_off + nb.len()].copy_from_slice(nb);
        cur_str += nb.len() + 1;
        buf[hdr_len + cur_data..hdr_len + cur_data + data.len()].copy_from_slice(data);
        cur_data += data.len();
    }
    buf
}

pub fn build_multi_romfs(items: &[(&str, &[u8])]) -> Vec<u8> {
    let dm_off = 0x50usize;
    let dm_size = 0x18usize;
    let fm_off = dm_off + dm_size;
    let mut fm_size = 0usize;
    let mut total_data = 0usize;
    for (name, data) in items {
        fm_size += 0x20 + name.len();
        total_data += data.len();
    }
    let data_off = (fm_off + fm_size + 15) & !15usize;
    let mut r = vec![0u8; data_off + total_data];

    w_u64le(&mut r, 0, 0x50);
    w_u64le(&mut r, 0x18, dm_off as u64);
    w_u64le(&mut r, 0x20, dm_size as u64);
    w_u64le(&mut r, 0x38, fm_off as u64);
    w_u64le(&mut r, 0x40, fm_size as u64);
    w_u64le(&mut r, 0x48, data_off as u64);

    w_u32le(&mut r, dm_off + 8, u32::MAX);
    w_u32le(&mut r, dm_off + 12, if items.is_empty() { u32::MAX } else { 0 });

    let mut cur_fm = 0usize;
    let mut cur_data = 0usize;
    for (i, (name, data)) in items.iter().enumerate() {
        let entry_len = 0x20 + name.len();
        let next = if i + 1 < items.len() { (cur_fm + entry_len) as u32 } else { u32::MAX };
        let off = fm_off + cur_fm;
        w_u32le(&mut r, off + 4, next);
        w_u64le(&mut r, off + 8, cur_data as u64);
        w_u64le(&mut r, off + 16, data.len() as u64);
        w_u32le(&mut r, off + 0x1C, name.len() as u32);
        r[off + 0x20..off + 0x20 + name.len()].copy_from_slice(name.as_bytes());
        r[data_off + cur_data..data_off + cur_data + data.len()].copy_from_slice(data);
        cur_fm += entry_len;
        cur_data += data.len();
    }
    r
}

pub fn make_program_nca_ex(
    tid: u64,
    exefs_items: &[(&str, &[u8])],
    romfs_bytes: Option<&[u8]>,
    rights_id: Option<&[u8; 16]>,
) -> Vec<u8> {
    let pfs = build_pfs0(exefs_items);
    let sec0_start = 0x4000usize;
    let sec0_len = pfs.len().div_ceil(0x200) * 0x200;
    let sec1_start = sec0_start + sec0_len;
    let sec1_len = romfs_bytes.map_or(0, |r| r.len().div_ceil(0x200) * 0x200);
    let total_len = sec1_start + sec1_len;
    let mut nca = vec![0u8; total_len];

    nca[0x200..0x204].copy_from_slice(b"NCA3");
    nca[0x205] = 0;
    nca[0x206] = 1;
    nca[0x207] = 0;
    w_u64le(&mut nca, 0x210, tid);

    if let Some(rid) = rights_id {
        nca[0x230..0x240].copy_from_slice(rid);
    } else {
        let mut enc_key = TEST_CTR_KEY;
        Aes128Ctx::new(&TEST_KAK).encrypt_block(&mut enc_key);
        nca[0x320..0x330].copy_from_slice(&enc_key);
    }

    w_u32le(&mut nca, 0x240, (sec0_start / 0x200) as u32);
    w_u32le(&mut nca, 0x244, ((sec0_start + sec0_len) / 0x200) as u32);
    if sec1_len > 0 {
        w_u32le(&mut nca, 0x250, (sec1_start / 0x200) as u32);
        w_u32le(&mut nca, 0x254, ((sec1_start + sec1_len) / 0x200) as u32);
    }

    nca[0x402] = 1;
    nca[0x403] = 2;
    nca[0x404] = 3;
    w_u64le(&mut nca, 0x440, 0);
    w_u64le(&mut nca, 0x448, pfs.len() as u64);
    w_u64le(&mut nca, 0x540, 0x0001_0000_0000_0001);

    let ctr = Aes128Ctx::new(&TEST_CTR_KEY);
    let mut upper0 = [0u8; 8];
    for i in 0..8 {
        upper0[i] = nca[0x400 + 0x147 - i];
    }
    nca[sec0_start..sec0_start + pfs.len()].copy_from_slice(&pfs);
    aes128_ctr_apply(&ctr, &upper0, sec0_start as u64, &mut nca[sec0_start..sec0_start + sec0_len]);

    if let Some(rom) = romfs_bytes {
        nca[0x602] = 0;
        nca[0x603] = 3;
        nca[0x604] = 3;
        nca[0x608..0x60C].copy_from_slice(b"IVFC");
        w_u32le(&mut nca, 0x614, 2);
        w_u64le(&mut nca, 0x618, 0);
        w_u64le(&mut nca, 0x620, rom.len() as u64);
        w_u64le(&mut nca, 0x740, 0x0001_0000_0000_0002);

        let mut upper1 = [0u8; 8];
        for i in 0..8 {
            upper1[i] = nca[0x600 + 0x147 - i];
        }
        nca[sec1_start..sec1_start + rom.len()].copy_from_slice(rom);
        aes128_ctr_apply(&ctr, &upper1, sec1_start as u64, &mut nca[sec1_start..sec1_start + sec1_len]);
    }

    xts_encrypt_nintendo(&TEST_HK, &mut nca[..0xC00], 0x200, 0);
    nca
}

pub fn make_program_nca(tid: u64, exefs_main: &[u8], romfs_bytes: &[u8], rights_id: Option<&[u8; 16]>) -> Vec<u8> {
    let items = [("main", exefs_main), ("main.npdm", b"META".as_slice())];
    make_program_nca_ex(tid, &items, Some(romfs_bytes), rights_id)
}

pub fn make_control_nca_ex(
    tid: u64,
    title: &str,
    ver: &str,
    compressed_nacp: bool,
    extra_icon: Option<(&str, &[u8])>,
) -> Vec<u8> {
    let mut nacp = vec![0u8; 0x4000];
    let tb = title.as_bytes();
    nacp[..tb.len().min(0x200)].copy_from_slice(&tb[..tb.len().min(0x200)]);
    let vb = ver.as_bytes();
    nacp[0x3060..0x3060 + vb.len().min(15)].copy_from_slice(&vb[..vb.len().min(15)]);
    if compressed_nacp {
        nacp[0x3215] = 1;
    }

    let mut rom_items: Vec<(&str, &[u8])> = vec![("control.nacp", &nacp)];
    if let Some((iname, ibytes)) = extra_icon {
        rom_items.push((iname, ibytes));
    }
    let rom = build_multi_romfs(&rom_items);

    let sec0_start = 0x4000usize;
    let sec0_len = rom.len().div_ceil(0x200) * 0x200;
    let mut nca = vec![0u8; sec0_start + sec0_len];

    nca[0x200..0x204].copy_from_slice(b"NCA3");
    nca[0x205] = 2;
    nca[0x206] = 1;
    w_u64le(&mut nca, 0x210, tid);
    let mut enc_key = TEST_CTR_KEY;
    Aes128Ctx::new(&TEST_KAK).encrypt_block(&mut enc_key);
    nca[0x320..0x330].copy_from_slice(&enc_key);
    w_u32le(&mut nca, 0x240, (sec0_start / 0x200) as u32);
    w_u32le(&mut nca, 0x244, ((sec0_start + sec0_len) / 0x200) as u32);

    nca[0x402] = 0;
    nca[0x403] = 3;
    nca[0x404] = 3;
    nca[0x408..0x40C].copy_from_slice(b"IVFC");
    w_u32le(&mut nca, 0x414, 2);
    w_u64le(&mut nca, 0x418, 0);
    w_u64le(&mut nca, 0x420, rom.len() as u64);
    w_u64le(&mut nca, 0x540, 0x0002_0000_0000_0001);

    let mut upper0 = [0u8; 8];
    for i in 0..8 {
        upper0[i] = nca[0x400 + 0x147 - i];
    }
    nca[sec0_start..sec0_start + rom.len()].copy_from_slice(&rom);
    aes128_ctr_apply(
        &Aes128Ctx::new(&TEST_CTR_KEY),
        &upper0,
        sec0_start as u64,
        &mut nca[sec0_start..sec0_start + sec0_len],
    );
    xts_encrypt_nintendo(&TEST_HK, &mut nca[..0xC00], 0x200, 0);
    nca
}

pub fn nca_to_ncz_ex(
    nca: &[u8],
    block_mode: bool,
    block_ver: u8,
    block_exp: u8,
    force_raw_block_idx: Option<usize>,
) -> Vec<u8> {
    let mut hdr = [0u8; 0xC00];
    hdr.copy_from_slice(&nca[..0xC00]);
    let hk1 = Aes128Ctx::new(&TEST_HK[..16].try_into().unwrap());
    let hk2 = Aes128Ctx::new(&TEST_HK[16..].try_into().unwrap());
    xts_decrypt_nintendo(&hk1, &hk2, &mut hdr, 0x200, 0);

    let mut secs = Vec::new();
    let mut body_plain = nca[0x4000..].to_vec();
    let ctr = Aes128Ctx::new(&TEST_CTR_KEY);
    for i in 0..4 {
        let st = u32::from_le_bytes(hdr[0x240 + 16 * i..0x244 + 16 * i].try_into().unwrap()) as usize * 0x200;
        let en = u32::from_le_bytes(hdr[0x244 + 16 * i..0x248 + 16 * i].try_into().unwrap()) as usize * 0x200;
        if st == 0 && en == 0 {
            continue;
        }
        let mut upper = [0u8; 8];
        for j in 0..8 {
            upper[j] = hdr[0x400 + 0x200 * i + 0x147 - j];
        }
        let enc = hdr[0x400 + 0x200 * i + 4];
        if enc == 3 || enc == 4 {
            aes128_ctr_apply(&ctr, &upper, st as u64, &mut body_plain[st - 0x4000..en - 0x4000]);
        }
        secs.push((st as u64, (en - st) as u64, u64::from(enc)));
    }

    let mut out = Vec::new();
    out.extend_from_slice(&nca[..0x4000]);
    out.extend_from_slice(b"NCZSECTN");
    out.extend_from_slice(&(secs.len() as u64).to_le_bytes());
    for (st, sz, kind) in secs {
        let mut rec = [0u8; 0x40];
        w_u64le(&mut rec, 0, st);
        w_u64le(&mut rec, 8, sz);
        w_u64le(&mut rec, 16, kind);
        out.extend_from_slice(&rec);
    }

    if block_mode {
        let bs = 1usize << block_exp;
        let chunks: Vec<&[u8]> = body_plain.chunks(bs).collect();
        let mut comp_chunks = Vec::with_capacity(chunks.len());
        for (idx, chunk) in chunks.iter().enumerate() {
            if force_raw_block_idx == Some(idx) {
                comp_chunks.push(chunk.to_vec());
            } else {
                comp_chunks.push(zstd_compress_raw_rle(chunk));
            }
        }
        let mut bh = [0u8; 24];
        bh[..8].copy_from_slice(b"NCZBLOCK");
        bh[8] = block_ver;
        bh[9] = 1;
        bh[11] = block_exp;
        w_u32le(&mut bh, 12, comp_chunks.len() as u32);
        w_u64le(&mut bh, 16, body_plain.len() as u64);
        out.extend_from_slice(&bh);
        for c in &comp_chunks {
            out.extend_from_slice(&(c.len() as u32).to_le_bytes());
        }
        for c in comp_chunks {
            out.extend_from_slice(&c);
        }
    } else {
        out.extend_from_slice(&zstd_compress_raw_rle(&body_plain));
    }
    out
}

pub fn format_test_prod_keys() -> String {
    let mut s = String::from("header_key = ");
    for b in TEST_HK {
        s.push_str(&format!("{b:02x}"));
    }
    s.push_str("\ntitlekek_00 = ");
    for b in TEST_TK_KEK {
        s.push_str(&format!("{b:02x}"));
    }
    s.push_str("\nkey_area_key_application_00 = ");
    for b in TEST_KAK {
        s.push_str(&format!("{b:02x}"));
    }
    s.push('\n');
    s
}

pub fn make_bktr_reloc_tbl(entries: &[(u64, u64, u32)], end: u64) -> Vec<u8> {
    let mut tbl = vec![0u8; 0x4000 + 16 + entries.len() * 0x14];
    w_u32le(&mut tbl, 4, 1);
    w_u64le(&mut tbl, 8, end);
    w_u32le(&mut tbl, 0x4000 + 4, entries.len() as u32);
    for (i, &(virt, phys, src)) in entries.iter().enumerate() {
        let e = 0x4000 + 16 + i * 0x14;
        w_u64le(&mut tbl, e, virt);
        w_u64le(&mut tbl, e + 8, phys);
        w_u32le(&mut tbl, e + 16, src);
    }
    tbl
}

pub fn make_bktr_range_tbl(entries: &[(u64, u8, u32)], end: u64) -> Vec<u8> {
    let mut tbl = vec![0u8; 0x4000 + 16 + entries.len() * 0x10];
    w_u32le(&mut tbl, 4, 1);
    w_u64le(&mut tbl, 8, end);
    w_u32le(&mut tbl, 0x4000 + 4, entries.len() as u32);
    for (i, &(off, plain, gen)) in entries.iter().enumerate() {
        let e = 0x4000 + 16 + i * 0x10;
        w_u64le(&mut tbl, e, off);
        tbl[e + 8] = plain;
        w_u32le(&mut tbl, e + 12, gen);
    }
    tbl
}

pub fn make_bktr_update_nca_ex(
    relocs: &[(u64, u64, u32)],
    ranges: &[(u64, u8, u32)],
    range_end: u64,
    patch_data: &[u8],
    rom_len: u64,
) -> Vec<u8> {
    let upfs = build_pfs0(&[("main", b"UPD_MAIN")]);
    let usec0_s = 0x4000usize;
    let usec0_l = upfs.len().div_ceil(0x200) * 0x200;
    let usec1_s = usec0_s + usec0_l;
    let patch_len = patch_data.len().max(0x1000).div_ceil(0x200) * 0x200;
    let itbl_plain = make_bktr_reloc_tbl(relocs, rom_len);
    let etbl_plain = make_bktr_range_tbl(ranges, range_end);
    let ind_off = patch_len;
    let ex_off = ind_off + itbl_plain.len();
    let usec1_l = (ex_off + etbl_plain.len()).div_ceil(0x200) * 0x200;

    let mut unca = vec![0u8; usec1_s + usec1_l];
    unca[0x200..0x204].copy_from_slice(b"NCA3");
    unca[0x206] = 1;
    w_u64le(&mut unca, 0x210, 0x0100_9990_0000_0800);
    let mut enc_k = TEST_CTR_KEY;
    Aes128Ctx::new(&TEST_KAK).encrypt_block(&mut enc_k);
    unca[0x320..0x330].copy_from_slice(&enc_k);
    w_u32le(&mut unca, 0x240, (usec0_s / 0x200) as u32);
    w_u32le(&mut unca, 0x244, ((usec0_s + usec0_l) / 0x200) as u32);
    w_u32le(&mut unca, 0x250, (usec1_s / 0x200) as u32);
    w_u32le(&mut unca, 0x254, ((usec1_s + usec1_l) / 0x200) as u32);

    unca[0x402] = 1;
    unca[0x403] = 2;
    unca[0x404] = 3;
    w_u64le(&mut unca, 0x448, upfs.len() as u64);
    w_u64le(&mut unca, 0x540, 0x0001_0000_0000_0001);

    unca[0x602] = 0;
    unca[0x603] = 3;
    unca[0x604] = 4;
    unca[0x608..0x60C].copy_from_slice(b"IVFC");
    w_u32le(&mut unca, 0x614, 2);
    w_u64le(&mut unca, 0x620, rom_len);
    w_u64le(&mut unca, 0x700, ind_off as u64);
    w_u64le(&mut unca, 0x708, itbl_plain.len() as u64);
    unca[0x710..0x714].copy_from_slice(b"BKTR");
    w_u32le(&mut unca, 0x718, relocs.len() as u32);
    w_u64le(&mut unca, 0x720, ex_off as u64);
    w_u64le(&mut unca, 0x728, etbl_plain.len() as u64);
    unca[0x730..0x734].copy_from_slice(b"BKTR");
    w_u32le(&mut unca, 0x738, ranges.len() as u32);
    w_u64le(&mut unca, 0x740, 0x0001_0000_0000_0002);

    let mut uu0 = [0u8; 8];
    let mut uu1 = [0u8; 8];
    for i in 0..8 {
        uu0[i] = unca[0x400 + 0x147 - i];
        uu1[i] = unca[0x600 + 0x147 - i];
    }
    let ctr = Aes128Ctx::new(&TEST_CTR_KEY);
    unca[usec0_s..usec0_s + upfs.len()].copy_from_slice(&upfs);
    aes128_ctr_apply(&ctr, &uu0, usec0_s as u64, &mut unca[usec0_s..usec0_s + usec0_l]);
    unca[usec1_s..usec1_s + patch_data.len()].copy_from_slice(patch_data);
    if ranges.first().is_some_and(|r| r.1 == 0) {
        aes128_ctr_apply(&ctr, &uu1, usec1_s as u64, &mut unca[usec1_s..usec1_s + patch_data.len()]);
    }

    let mut itbl = itbl_plain;
    aes128_ctr_apply(&ctr, &uu1, (usec1_s + ind_off) as u64, &mut itbl);
    unca[usec1_s + ind_off..usec1_s + ind_off + itbl.len()].copy_from_slice(&itbl);

    let mut etbl = etbl_plain;
    aes128_ctr_apply(&ctr, &uu1, (usec1_s + ex_off) as u64, &mut etbl);
    unca[usec1_s + ex_off..usec1_s + ex_off + etbl.len()].copy_from_slice(&etbl);

    xts_encrypt_nintendo(&TEST_HK, &mut unca[..0xC00], 0x200, 0);
    unca
}

/// Writes a sparse layer (`NcaSparseInfo`) into the fs header at `fs_hdr` of a plain NCA header.
fn write_sparse_info(nca: &mut [u8], fs_hdr: usize, meta_off: u64, meta_size: u64, count: u32, phys_off: u64) {
    w_u64le(nca, fs_hdr + 0x148, meta_off);
    w_u64le(nca, fs_hdr + 0x150, meta_size);
    nca[fs_hdr + 0x158..fs_hdr + 0x15C].copy_from_slice(b"BKTR");
    w_u32le(nca, fs_hdr + 0x15C, 1);
    w_u32le(nca, fs_hdr + 0x160, count);
    w_u64le(nca, fs_hdr + 0x168, phys_off);
    nca[fs_hdr + 0x170..fs_hdr + 0x172].copy_from_slice(&1u16.to_le_bytes());
}

/// Builds a sparse base Program NCA, laid out like the ones shipped next to a patch.
///
/// The RomFS section spans `rom_virt_len` bytes, but only `kept` is stored, at virtual offset
/// `kept_virt`; the rest reads as zeros. The ExeFS section has no stored data at all.
/// Both sections end past the end of the file.
pub fn make_sparse_program_nca(tid: u64, rom_virt_len: u64, kept_virt: u64, kept: &[u8]) -> Vec<u8> {
    let sec1_start = 0x4000usize;
    let kept_len = kept.len().div_ceil(0x200) * 0x200;
    let meta_off = kept_len;
    let mut entries = vec![(0u64, 0u64, 1u32), (kept_virt, 0, 0)];
    if kept_virt + (kept_len as u64) < rom_virt_len {
        entries.push((kept_virt + kept_len as u64, 0, 1));
    }
    if kept_virt == 0 {
        entries.remove(0);
    }
    let meta_plain = make_bktr_reloc_tbl(&entries, rom_virt_len);
    let file_len = sec1_start + meta_off + meta_plain.len();
    let mut nca = vec![0u8; file_len];

    nca[0x200..0x204].copy_from_slice(b"NCA3");
    nca[0x206] = 1;
    w_u64le(&mut nca, 0x210, tid);
    let mut enc_key = TEST_CTR_KEY;
    Aes128Ctx::new(&TEST_KAK).encrypt_block(&mut enc_key);
    nca[0x320..0x330].copy_from_slice(&enc_key);

    // ExeFS: virtual range past the file end, no stored data.
    let sec0_start = (sec1_start as u64 + rom_virt_len).div_ceil(0x200) * 0x200;
    w_u32le(&mut nca, 0x240, (sec0_start / 0x200) as u32);
    w_u32le(&mut nca, 0x244, (sec0_start / 0x200 + 1) as u32);
    nca[0x402] = 1;
    nca[0x403] = 2;
    nca[0x404] = 3;
    w_u64le(&mut nca, 0x540, 0x0001_0000_0000_0001);
    write_sparse_info(&mut nca, 0x400, 0, 0, 0, file_len as u64);

    // RomFS: sparse, kept data and bucket tree stored from `sec1_start`.
    w_u32le(&mut nca, 0x250, (sec1_start / 0x200) as u32);
    w_u32le(&mut nca, 0x254, ((sec1_start as u64 + rom_virt_len) / 0x200) as u32);
    nca[0x602] = 0;
    nca[0x603] = 3;
    nca[0x604] = 3;
    nca[0x608..0x60C].copy_from_slice(b"IVFC");
    w_u32le(&mut nca, 0x614, 2);
    w_u64le(&mut nca, 0x620, rom_virt_len);
    w_u64le(&mut nca, 0x740, 0x0002_0000_0000_0000);
    write_sparse_info(
        &mut nca,
        0x600,
        meta_off as u64,
        meta_plain.len() as u64,
        entries.len() as u32,
        sec1_start as u64,
    );

    let ctr = Aes128Ctx::new(&TEST_CTR_KEY);
    let mut upper1 = [0u8; 8];
    for i in 0..8 {
        upper1[i] = nca[0x600 + 0x147 - i];
    }
    // Kept data keeps the cipher stream of its virtual position.
    nca[sec1_start..sec1_start + kept.len()].copy_from_slice(kept);
    aes128_ctr_apply(&ctr, &upper1, sec1_start as u64 + kept_virt, &mut nca[sec1_start..sec1_start + kept_len]);
    // The bucket tree uses the sparse generation (`1 << 16`) in the counter.
    let mut meta_upper = upper1;
    meta_upper[4..8].copy_from_slice(&(1u32 << 16).to_be_bytes());
    let meta_abs = sec1_start + meta_off;
    nca[meta_abs..meta_abs + meta_plain.len()].copy_from_slice(&meta_plain);
    aes128_ctr_apply(&ctr, &meta_upper, meta_abs as u64, &mut nca[meta_abs..]);

    xts_encrypt_nintendo(&TEST_HK, &mut nca[..0xC00], 0x200, 0);
    nca
}
