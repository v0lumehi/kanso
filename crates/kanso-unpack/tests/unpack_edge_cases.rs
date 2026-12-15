mod common;

use std::sync::Arc;

use common::builders::{
    build_pfs0, format_test_prod_keys, make_control_nca_ex, make_program_nca, make_program_nca_ex, nca_to_ncz_ex,
    w_u32le, w_u64le, xts_encrypt_nintendo, TEST_CTR_KEY, TEST_HK, TEST_KAK,
};
use common::mem_fs::MemFs;
use common::zstd_codec::{zstd_compress_raw_rle, TestZstdCodec};
use kanso_unpack::{
    aes128_ctr_apply, run_unpack, Aes128Ctx, CancelToken, UnpackError, UnpackFs, UnpackProgress, UnpackState,
};

#[test]
fn test_ncz_block_v1_multiblock_cache_raw_copy_and_packed() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let main_payload = b"MULTIBLOCK_EXEFS_PAYLOAD";
    // 24 KiB RomFS (> 4 blocks at exp=12 -> 4 KiB blocks) so 4-slot cache evicts & wraps
    let mut rom = vec![0u8; 24 * 1024];
    for (i, b) in rom.iter_mut().enumerate() {
        *b = ((i / 128) ^ (i & 0x1F)) as u8;
    }

    // Build NCA with a 0x200 gap between section 0 and section 1 to test `packed = true`
    let pfs = build_pfs0(&[("main", main_payload)]);
    let sec0_s = 0x4000usize;
    let sec0_l = pfs.len().div_ceil(0x200) * 0x200;
    let sec1_s = sec0_s + sec0_l + 0x200; // intentional 0x200 gap!
    let sec1_l = rom.len().div_ceil(0x200) * 0x200;
    let mut nca = vec![0u8; sec1_s + sec1_l];
    nca[0x200..0x204].copy_from_slice(b"NCA3");
    nca[0x206] = 1;
    w_u64le(&mut nca, 0x210, 0x0100_AAA0_0000_0000);
    let mut enc_key = TEST_CTR_KEY;
    Aes128Ctx::new(&TEST_KAK).encrypt_block(&mut enc_key);
    nca[0x320..0x330].copy_from_slice(&enc_key);
    w_u32le(&mut nca, 0x240, (sec0_s / 0x200) as u32);
    w_u32le(&mut nca, 0x244, ((sec0_s + sec0_l) / 0x200) as u32);
    w_u32le(&mut nca, 0x250, (sec1_s / 0x200) as u32);
    w_u32le(&mut nca, 0x254, ((sec1_s + sec1_l) / 0x200) as u32);
    nca[0x402] = 1;
    nca[0x403] = 2;
    nca[0x404] = 3;
    w_u64le(&mut nca, 0x448, pfs.len() as u64);
    nca[0x602] = 0;
    nca[0x603] = 3;
    nca[0x604] = 3;
    nca[0x608..0x60C].copy_from_slice(b"IVFC");
    w_u32le(&mut nca, 0x614, 2);
    w_u64le(&mut nca, 0x620, rom.len() as u64);
    xts_encrypt_nintendo(&TEST_HK, &mut nca[..0xC00], 0x200, 0);

    // Build packed NCZBLOCK v1 (exp=12 -> 4 KiB blocks, block 1 stored raw `c_len == want`)
    let mut stream = Vec::new();
    stream.extend_from_slice(&pfs);
    stream.resize(sec0_l, 0);
    stream.extend_from_slice(&rom);
    stream.resize(sec0_l + sec1_l, 0);

    let bs = 4096usize;
    let mut chunks = Vec::new();
    for (idx, chunk) in stream.chunks(bs).enumerate() {
        if idx == 1 {
            chunks.push(chunk.to_vec()); // c_len == want raw copy path!
        } else {
            chunks.push(zstd_compress_raw_rle(chunk));
        }
    }
    assert!(chunks.len() > 4);

    let mut ncz = Vec::new();
    ncz.extend_from_slice(&nca[..0x4000]);
    ncz.extend_from_slice(b"NCZSECTN");
    ncz.extend_from_slice(&2u64.to_le_bytes());
    let mut srec = [0u8; 0x40];
    w_u64le(&mut srec, 0, sec0_s as u64);
    w_u64le(&mut srec, 8, sec0_l as u64);
    w_u64le(&mut srec, 16, 3);
    ncz.extend_from_slice(&srec);
    w_u64le(&mut srec, 0, sec1_s as u64);
    w_u64le(&mut srec, 8, sec1_l as u64);
    w_u64le(&mut srec, 16, 3);
    ncz.extend_from_slice(&srec);

    let mut bh = [0u8; 24];
    bh[..8].copy_from_slice(b"NCZBLOCK");
    bh[8] = 1; // v1
    bh[9] = 1; // Zstd
    bh[11] = 12; // 4 KiB blocks
    w_u32le(&mut bh, 12, chunks.len() as u32);
    w_u64le(&mut bh, 16, stream.len() as u64); // == stream_sum => packed = true
    ncz.extend_from_slice(&bh);
    for c in &chunks {
        ncz.extend_from_slice(&(c.len() as u32).to_le_bytes());
    }
    for c in chunks {
        ncz.extend_from_slice(&c);
    }

    fs.write_file("/packed_v1.nsz", &build_pfs0(&[("prog.ncz", &ncz)]));
    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/packed_v1.nsz", None, "/out_v1", None, "", &fs, &zstd, &mut prog, &cancel)
        .expect("NCZBLOCK v1 packed unpack must succeed");

    assert_eq!(fs.read_file("/out_v1/exefs/main").as_deref(), Some(main_payload.as_slice()));
    assert_eq!(fs.read_file("/out_v1/romfs.bin").as_deref(), Some(rom.as_slice()));
}

#[test]
fn test_solid_ncz_non_direct_ram_and_temp_file_fallback() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    // 1) > 8 MiB RomFS (9 MiB of 0xA5 compressed via RLE) + dummy ExeFS-only update so direct-extract
    //    is bypassed and ensure_solid_decoded spills to `.kanso_ncz_tmp_100.bin` and cleans it up.
    let rom_9m = vec![0xA5u8; 9 * 1024 * 1024];
    let p_nca = make_program_nca(0x0100_BBB0_0000_0000, b"BASE_MAIN", &rom_9m, None);
    let sncz = nca_to_ncz_ex(&p_nca, false, 2, 20, None);
    fs.write_file("/big_solid.nsz", &build_pfs0(&[("prog.ncz", &sncz)]));

    let upd_nca = make_program_nca_ex(
        0x0100_BBB0_0000_0800,
        &[("main", b"UPD_MAIN")],
        None, // no section 1 -> falls back to base RomFS via ensure_solid_decoded!
        None,
    );
    fs.write_file("/upd_exefs_only.nsp", &build_pfs0(&[("upd.nca", &upd_nca)]));

    let mut phases = Vec::new();
    let cancel = CancelToken::new();
    run_unpack(
        "/big_solid.nsz",
        Some("/upd_exefs_only.nsp"),
        "/out_big",
        None,
        "",
        &fs,
        &zstd,
        &mut |p: &UnpackProgress| {
            if phases.last() != Some(&p.phase) {
                phases.push(p.phase.clone());
            }
        },
        &cancel,
    )
    .expect("Solid temp-file fallback unpack must succeed");

    assert!(phases.iter().any(|p| p == "Decompressing NSZ"));
    assert_eq!(fs.read_file("/out_big/exefs/main").as_deref(), Some(b"UPD_MAIN".as_slice()));
    assert_eq!(fs.read_file("/out_big/romfs.bin").as_deref(), Some(rom_9m.as_slice()));
    // Verify temp file cleanup!
    assert!(!fs.all_paths().iter().any(|p| p.contains(".kanso_ncz_tmp_")));
}

#[test]
fn test_bktr_plain_range_and_ncz_update() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let rom_len = 0x1_0000usize;
    let rom_base: Vec<u8> = (0..rom_len).map(|i| (i & 0xFF) as u8).collect();
    let mut rom_expected = rom_base.clone();
    rom_expected[0x2000..0x4000].fill(0x55); // plain=1 range in update!
    rom_expected[0x4000..0x6000].fill(0x99); // gen=3 encrypted range in update!

    let base_nca = make_program_nca(0x0100_CCC0_0000_0000, b"BASE", &rom_base, None);
    fs.write_file("/base.nsp", &build_pfs0(&[("base.nca", &base_nca)]));

    // Build BKTR update NCA with 2 patch ranges: [0..0x2000) plain=1, [0x2000..0x4000) enc=3 gen=3
    let upfs = build_pfs0(&[("main", b"UPD_PLAIN_NCZ")]);
    let usec0_s = 0x4000usize;
    let usec0_l = upfs.len().div_ceil(0x200) * 0x200;
    let usec1_s = usec0_s + usec0_l;
    let patch_len = 0x4000usize;
    let ind_tbl_len = 0x4000 + 16 + 3 * 0x14;
    let ex_tbl_len = 0x4000 + 16 + 2 * 0x10;
    let ind_off = patch_len;
    let ex_off = ind_off + ind_tbl_len;
    let usec1_l = (ex_off + ex_tbl_len).div_ceil(0x200) * 0x200;

    let mut unca = vec![0u8; usec1_s + usec1_l];
    unca[0x200..0x204].copy_from_slice(b"NCA3");
    unca[0x206] = 1;
    w_u64le(&mut unca, 0x210, 0x0100_CCC0_0000_0800);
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
    w_u64le(&mut unca, 0x540, 0x0005_0000_0000_0001);

    unca[0x602] = 0;
    unca[0x603] = 3;
    unca[0x604] = 4;
    unca[0x608..0x60C].copy_from_slice(b"IVFC");
    w_u32le(&mut unca, 0x614, 2);
    w_u64le(&mut unca, 0x620, rom_len as u64);
    w_u64le(&mut unca, 0x700, ind_off as u64);
    w_u64le(&mut unca, 0x708, ind_tbl_len as u64);
    unca[0x710..0x714].copy_from_slice(b"BKTR");
    w_u32le(&mut unca, 0x718, 3);
    w_u64le(&mut unca, 0x720, ex_off as u64);
    w_u64le(&mut unca, 0x728, ex_tbl_len as u64);
    unca[0x730..0x734].copy_from_slice(b"BKTR");
    w_u32le(&mut unca, 0x738, 2);
    w_u64le(&mut unca, 0x740, 0x0005_0000_0000_0002);

    let mut uu0 = [0u8; 8];
    let mut uu1 = [0u8; 8];
    for i in 0..8 {
        uu0[i] = unca[0x400 + 0x147 - i];
        uu1[i] = unca[0x600 + 0x147 - i];
    }
    let mut uu1_gen3 = uu1;
    uu1_gen3[4..8].copy_from_slice(&3u32.to_be_bytes());

    let ctr = Aes128Ctx::new(&TEST_CTR_KEY);
    unca[usec0_s..usec0_s + upfs.len()].copy_from_slice(&upfs);
    aes128_ctr_apply(&ctr, &uu0, usec0_s as u64, &mut unca[usec0_s..usec0_s + usec0_l]);

    // Patch payload: [0..0x2000) plain=1 (0x55), [0x2000..0x4000) encrypted with gen=3 (0x99)
    unca[usec1_s..usec1_s + 0x2000].fill(0x55);
    unca[usec1_s + 0x2000..usec1_s + 0x4000].fill(0x99);
    aes128_ctr_apply(&ctr, &uu1_gen3, (usec1_s + 0x2000) as u64, &mut unca[usec1_s + 0x2000..usec1_s + 0x4000]);

    let mut itbl = vec![0u8; ind_tbl_len];
    w_u32le(&mut itbl, 4, 1);
    w_u64le(&mut itbl, 8, rom_len as u64);
    w_u32le(&mut itbl, 0x4000 + 4, 3);
    let ie = 0x4000 + 16;
    w_u64le(&mut itbl, ie, 0);
    w_u64le(&mut itbl, ie + 8, 0);
    w_u32le(&mut itbl, ie + 16, 0);
    w_u64le(&mut itbl, ie + 0x14, 0x2000);
    w_u64le(&mut itbl, ie + 0x14 + 8, 0);
    w_u32le(&mut itbl, ie + 0x14 + 16, 1);
    w_u64le(&mut itbl, ie + 0x28, 0x6000);
    w_u64le(&mut itbl, ie + 0x28 + 8, 0x6000);
    w_u32le(&mut itbl, ie + 0x28 + 16, 0);
    aes128_ctr_apply(&ctr, &uu1, (usec1_s + ind_off) as u64, &mut itbl);
    unca[usec1_s + ind_off..usec1_s + ind_off + ind_tbl_len].copy_from_slice(&itbl);

    let mut etbl = vec![0u8; ex_tbl_len];
    w_u32le(&mut etbl, 4, 1);
    w_u64le(&mut etbl, 8, patch_len as u64);
    w_u32le(&mut etbl, 0x4000 + 4, 2);
    let ee = 0x4000 + 16;
    w_u64le(&mut etbl, ee, 0);
    etbl[ee + 8] = 1; // plain=1!
    w_u32le(&mut etbl, ee + 12, 0);
    w_u64le(&mut etbl, ee + 0x10, 0x2000);
    etbl[ee + 0x10 + 8] = 3;
    w_u32le(&mut etbl, ee + 0x10 + 12, 3);
    aes128_ctr_apply(&ctr, &uu1, (usec1_s + ex_off) as u64, &mut etbl);
    unca[usec1_s + ex_off..usec1_s + ex_off + ex_tbl_len].copy_from_slice(&etbl);

    xts_encrypt_nintendo(&TEST_HK, &mut unca[..0xC00], 0x200, 0);
    fs.write_file("/upd_plain.nsp", &build_pfs0(&[("upd.nca", &unca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/base.nsp", Some("/upd_plain.nsp"), "/out_plain", None, "", &fs, &zstd, &mut prog, &cancel)
        .expect("BKTR plain=1 unpack must succeed");
    assert_eq!(fs.read_file("/out_plain/romfs.bin").as_deref(), Some(rom_expected.as_slice()));

    // Also test NCZ-compressed BKTR update (pre-decrypted patch payload inside NCZ!)
    let mut unca_ncz_src = unca.clone();
    // Re-encrypt plain[0..0x2000] with uu1? No, nca_to_ncz_ex decrypts whole section with uu1!
    // For NCZ BKTR update, the NCZ already stores decrypted plaintext for sections[1]!
    // Build a clean NCZ update where section 1 plaintext already contains patch_plain + tables:
    let mut plain_sec1 = vec![0u8; usec1_l];
    plain_sec1[..0x2000].fill(0x55);
    plain_sec1[0x2000..0x4000].fill(0x99);
    // Decrypt itbl back to plain for NCZ
    aes128_ctr_apply(&ctr, &uu1, (usec1_s + ind_off) as u64, &mut itbl);
    plain_sec1[ind_off..ind_off + ind_tbl_len].copy_from_slice(&itbl);
    // Re-encrypt sec1 with plain uu1 so nca_to_ncz_ex produces plain_sec1 cleanly:
    unca_ncz_src[usec1_s..usec1_s + usec1_l].copy_from_slice(&plain_sec1);
    aes128_ctr_apply(&ctr, &uu1, usec1_s as u64, &mut unca_ncz_src[usec1_s..usec1_s + usec1_l]);
    let upd_ncz = nca_to_ncz_ex(&unca_ncz_src, true, 2, 20, None);
    fs.write_file("/upd.nsz", &build_pfs0(&[("upd.ncz", &upd_ncz)]));

    run_unpack("/base.nsp", Some("/upd.nsz"), "/out_ncz_bktr", None, "", &fs, &zstd, &mut prog, &cancel)
        .expect("NCZ BKTR update unpack must succeed");
    assert_eq!(fs.read_file("/out_ncz_bktr/romfs.bin").as_deref(), Some(rom_expected.as_slice()));
}

#[test]
fn test_traversal_code_only_compressed_nacp_and_icon() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let p_nca = make_program_nca_ex(
        0x0100_DDD0_0000_0000,
        &[("../escape", b"BAD"), ("sub/file", b"BAD"), ("bad\\path", b"BAD"), ("main", b"CODE_ONLY_MAIN")],
        None, // code-only: no RomFS section!
        None,
    );
    let icon_bytes = b"\xFF\xD8\xFF\xE0FAKE_JPEG_ICON";
    let c_nca = make_control_nca_ex(
        0x0100_DDD0_0000_0000,
        "Compressed Title Should Be Ignored",
        "2.3.4",
        true, // Horizon 21 compressed NACP flag
        Some(("icon_AmericanEnglish.jpg", icon_bytes)),
    );
    fs.write_file("/code.nsp", &build_pfs0(&[("p.nca", &p_nca), ("c.nca", &c_nca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/code.nsp", None, "/out_code", None, "", &fs, &zstd, &mut prog, &cancel)
        .expect("Code-only unpack must succeed");

    assert_eq!(fs.read_file("/out_code/exefs/main").as_deref(), Some(b"CODE_ONLY_MAIN".as_slice()));
    assert!(!fs.exists("/out_code/escape"));
    assert!(!fs.exists("/out_code/exefs/sub/file"));
    assert!(!fs.exists("/out_code/romfs.bin"));
    assert_eq!(fs.read_file("/out_code/icon.jpg").as_deref(), Some(icon_bytes.as_slice()));
    let info = String::from_utf8(fs.read_file("/out_code/info.txt").unwrap()).unwrap();
    assert_eq!(info, "title_id=0100ddd000000000\nversion=2.3.4\nkind=1\n");
}

#[test]
fn test_midstream_cancel_and_error_rollback() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let rom = vec![0x33u8; 3 * 1024 * 1024]; // > 1 MiB -> multiple RomFS writes
    let p_nca = make_program_nca(0x0100_EEE0_0000_0000, b"MAIN", &rom, None);
    let nsp = build_pfs0(&[("p.nca", &p_nca)]);
    fs.write_file("/mid.nsp", &nsp);

    let cancel = Arc::new(CancelToken::new());
    fs.trigger_cancel_on_write("romfs.bin", Arc::clone(&cancel), 2);

    let mut prog = UnpackProgress::default();
    let err = run_unpack("/mid.nsp", None, "/out_mid", None, "", &fs, &zstd, &mut prog, &cancel).unwrap_err();
    assert_eq!(err, UnpackError::Cancelled);
    assert_eq!(prog.state, UnpackState::Cancelled);
    assert!(!fs.exists("/out_mid/exefs"));
    assert!(!fs.exists("/out_mid/romfs.bin"));
    assert!(!fs.exists("/out_mid/info.txt"));

    // Error rollback test (injected I/O write failure on romfs.bin)
    let fs2 = MemFs::new();
    fs2.write_file("/prod.keys", format_test_prod_keys().as_bytes());
    fs2.write_file("/err.nsp", &nsp);
    fs2.trigger_fail_on_write("romfs.bin");
    let cancel2 = CancelToken::new();
    let err2 = run_unpack("/err.nsp", None, "/out_err", None, "", &fs2, &zstd, &mut prog, &cancel2).unwrap_err();
    assert!(matches!(err2, UnpackError::Io(_)));
    assert_eq!(prog.state, UnpackState::Failed);
    assert!(!fs2.exists("/out_err/exefs"));
    assert!(!fs2.exists("/out_err/romfs.bin"));
    assert!(!fs2.exists("/out_err/info.txt"));
}

#[test]
fn test_solid_ncz_packed_ram_fallback_and_keystore_search() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    // Place prod.keys in 5th fallback location with sd_prefix
    fs.write_file("sdmc:/nx2-flow/prod.keys", format_test_prod_keys().as_bytes());

    let main_payload = b"PACKED_SOLID_RAM_MAIN";
    let rom: Vec<u8> = (0..4096usize).map(|i| (i.wrapping_mul(3) ^ 0x5C) as u8).collect();
    let pfs = build_pfs0(&[("main", main_payload)]);
    let sec0_s = 0x4000usize;
    let sec0_l = pfs.len().div_ceil(0x200) * 0x200;
    let sec1_s = sec0_s + sec0_l + 0x200; // 0x200 gap => packed = true, bypasses direct-extract
    let sec1_l = rom.len().div_ceil(0x200) * 0x200;

    let mut nca = vec![0u8; sec1_s + sec1_l];
    nca[0x200..0x204].copy_from_slice(b"NCA3");
    nca[0x206] = 1;
    w_u64le(&mut nca, 0x210, 0x0100_FFF0_0000_0000);
    let mut enc_key = TEST_CTR_KEY;
    Aes128Ctx::new(&TEST_KAK).encrypt_block(&mut enc_key);
    nca[0x320..0x330].copy_from_slice(&enc_key);
    w_u32le(&mut nca, 0x240, (sec0_s / 0x200) as u32);
    w_u32le(&mut nca, 0x244, ((sec0_s + sec0_l) / 0x200) as u32);
    w_u32le(&mut nca, 0x250, (sec1_s / 0x200) as u32);
    w_u32le(&mut nca, 0x254, ((sec1_s + sec1_l) / 0x200) as u32);
    nca[0x402] = 1;
    nca[0x403] = 2;
    nca[0x404] = 3;
    w_u64le(&mut nca, 0x448, pfs.len() as u64);
    nca[0x602] = 0;
    nca[0x603] = 3;
    nca[0x604] = 3;
    nca[0x608..0x60C].copy_from_slice(b"IVFC");
    w_u32le(&mut nca, 0x614, 2);
    w_u64le(&mut nca, 0x620, rom.len() as u64);
    xts_encrypt_nintendo(&TEST_HK, &mut nca[..0xC00], 0x200, 0);

    let mut stream = Vec::new();
    stream.extend_from_slice(&pfs);
    stream.resize(sec0_l, 0);
    stream.extend_from_slice(&rom);
    stream.resize(sec0_l + sec1_l, 0);

    let mut ncz = Vec::new();
    ncz.extend_from_slice(&nca[..0x4000]);
    ncz.extend_from_slice(b"NCZSECTN");
    ncz.extend_from_slice(&2u64.to_le_bytes());
    let mut srec = [0u8; 0x40];
    w_u64le(&mut srec, 0, sec0_s as u64);
    w_u64le(&mut srec, 8, sec0_l as u64);
    w_u64le(&mut srec, 16, 3);
    ncz.extend_from_slice(&srec);
    w_u64le(&mut srec, 0, sec1_s as u64);
    w_u64le(&mut srec, 8, sec1_l as u64);
    w_u64le(&mut srec, 16, 3);
    ncz.extend_from_slice(&srec);
    ncz.extend_from_slice(&zstd_compress_raw_rle(&stream));

    fs.write_file("sdmc:/packed_solid.nsz", &build_pfs0(&[("prog.ncz", &ncz)]));
    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/packed_solid.nsz", None, "/out_solid_ram", None, "sdmc:", &fs, &zstd, &mut prog, &cancel)
        .expect("Packed solid RAM fallback must succeed");

    assert_eq!(fs.read_file("sdmc:/out_solid_ram/exefs/main").as_deref(), Some(main_payload.as_slice()));
    assert_eq!(fs.read_file("sdmc:/out_solid_ram/romfs.bin").as_deref(), Some(rom.as_slice()));
    assert!(!fs.all_paths().iter().any(|p| p.contains(".kanso_ncz_tmp_")));
}

#[test]
fn validate_romfs_file_accepts_valid_header_and_rejects_truncated_metadata() {
    let fs = MemFs::new();
    let mut valid = vec![0u8; 0x1000];
    w_u64le(&mut valid, 0x00, 0x50);
    w_u64le(&mut valid, 0x08, 0x200); // dir_hash
    w_u64le(&mut valid, 0x10, 0x40);
    w_u64le(&mut valid, 0x18, 0x300); // dir_meta
    w_u64le(&mut valid, 0x20, 0x80);
    w_u64le(&mut valid, 0x28, 0x400); // file_hash
    w_u64le(&mut valid, 0x30, 0x100);
    w_u64le(&mut valid, 0x38, 0x600); // file_meta
    w_u64le(&mut valid, 0x40, 0x200);
    w_u64le(&mut valid, 0x48, 0x200); // file_data_off
    fs.write_file("/ok/romfs.bin", &valid);
    kanso_unpack::unpack::validate_romfs_file("/ok/romfs.bin", valid.len() as u64, &fs)
        .expect("complete RomFS must pass validation");

    // Truncated before file_meta end (reproducing Jamboree issue #17 where file ended 48 MiB early).
    let truncated = &valid[..0x700];
    fs.write_file("/trunc_meta/romfs.bin", truncated);
    let err =
        kanso_unpack::unpack::validate_romfs_file("/trunc_meta/romfs.bin", truncated.len() as u64, &fs).unwrap_err();
    assert!(matches!(err, kanso_unpack::UnpackError::InvalidFormat(_)), "unexpected error: {err}");

    // Shorter than expected_size.
    let err = kanso_unpack::unpack::validate_romfs_file("/ok/romfs.bin", (valid.len() + 4096) as u64, &fs).unwrap_err();
    assert!(matches!(err, kanso_unpack::UnpackError::InvalidFormat(_)), "unexpected error: {err}");
}
