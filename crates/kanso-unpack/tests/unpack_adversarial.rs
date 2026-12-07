mod common;

use common::builders::{
    build_pfs0, format_test_prod_keys, make_bktr_range_tbl, make_bktr_reloc_tbl,
    make_bktr_update_nca_ex, make_control_nca_ex, make_program_nca, make_program_nca_ex,
    nca_to_ncz_ex, w_u32le, w_u64le, xts_encrypt_nintendo, TEST_CTR_KEY, TEST_HK, TEST_KAK,
};
use common::mem_fs::MemFs;
use common::zstd_codec::{zstd_compress_raw_rle, TestZstdCodec};
use kanso_unpack::bktr::{bucket_parse_ranges, bucket_parse_relocs};
use kanso_unpack::{
    aes128_ctr_apply, run_unpack, Aes128Ctx, CancelToken, UnpackError, UnpackFs, UnpackProgress,
    UnpackState,
};

fn make_bktr_update_nsp(relocs: &[(u64, u64, u32)], rom_len: u64) -> Vec<u8> {
    let unca = make_bktr_update_nca_ex(relocs, &[(0, 1, 0)], 0x1000, &[], rom_len);
    build_pfs0(&[("upd.nca", &unca)])
}

#[test]
fn test_bktr_relocs_and_ranges_reject_nonzero_start_and_unsorted() {
    // Unit-level bucket parser checks
    let nonzero_reloc = make_bktr_reloc_tbl(&[(0x1000, 0, 0)], 0x4000);
    assert!(matches!(
        bucket_parse_relocs(&nonzero_reloc, 1, 0x4000),
        Err(UnpackError::InvalidFormat(_))
    ));

    let unsorted_reloc = make_bktr_reloc_tbl(&[(0, 0, 0), (0x2000, 0, 1), (0x1000, 0, 0)], 0x4000);
    assert!(matches!(
        bucket_parse_relocs(&unsorted_reloc, 3, 0x4000),
        Err(UnpackError::InvalidFormat(_))
    ));

    let dup_reloc = make_bktr_reloc_tbl(&[(0, 0, 0), (0x1000, 0, 1), (0x1000, 0, 0)], 0x4000);
    assert!(matches!(
        bucket_parse_relocs(&dup_reloc, 3, 0x4000),
        Err(UnpackError::InvalidFormat(_))
    ));

    let nonzero_range = make_bktr_range_tbl(&[(0x200, 1, 0)], 0x1000);
    assert!(matches!(
        bucket_parse_ranges(&nonzero_range, 1, &[0u8; 8]),
        Err(UnpackError::InvalidFormat(_))
    ));

    let unsorted_range = make_bktr_range_tbl(&[(0, 1, 0), (0x800, 3, 2), (0x400, 1, 0)], 0x1000);
    assert!(matches!(
        bucket_parse_ranges(&unsorted_range, 3, &[0u8; 8]),
        Err(UnpackError::InvalidFormat(_))
    ));

    let bad_end_range = make_bktr_range_tbl(&[(0, 1, 0), (0x1000, 3, 2)], 0x1000);
    assert!(matches!(
        bucket_parse_ranges(&bad_end_range, 2, &[0u8; 8]),
        Err(UnpackError::InvalidFormat(_))
    ));

    // Full unpack path: relocs[0].virt = 0x1000 & unsorted relocs must return Err without panic
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());
    let rom = vec![0x22u8; 0x4000];
    let base_nca = make_program_nca(0x0100_9990_0000_0000, b"BASE", &rom, None);
    fs.write_file("/base.nsp", &build_pfs0(&[("base.nca", &base_nca)]));

    fs.write_file(
        "/upd_nonzero.nsp",
        &make_bktr_update_nsp(&[(0x1000, 0, 0)], rom.len() as u64),
    );
    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    let err1 = run_unpack(
        "/base.nsp",
        Some("/upd_nonzero.nsp"),
        "/out_nz",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(err1, UnpackError::InvalidFormat(_)));

    fs.write_file(
        "/upd_unsorted.nsp",
        &make_bktr_update_nsp(&[(0, 0, 0), (0x2000, 0, 1), (0x1000, 0, 0)], rom.len() as u64),
    );
    let err2 = run_unpack(
        "/base.nsp",
        Some("/upd_unsorted.nsp"),
        "/out_us",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(err2, UnpackError::InvalidFormat(_)));
}

#[test]
fn test_solid_ncz_direct_extract_ex_doff_overflow_returns_err() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let rom = vec![0x44u8; 2048];
    let mut nca = make_program_nca(0x0100_8880_0000_0000, b"MAIN", &rom, None);
    // Decrypt header, set section 0 ex_doff = u64::MAX - 10, ex_dsize = 32, re-encrypt header.
    let mut hdr = nca[..0xC00].to_vec();
    let hk1 = Aes128Ctx::new(TEST_HK[..16].try_into().unwrap());
    let hk2 = Aes128Ctx::new(TEST_HK[16..].try_into().unwrap());
    kanso_unpack::xts_decrypt_nintendo(&hk1, &hk2, &mut hdr, 0x200, 0);
    w_u64le(&mut hdr, 0x440, u64::MAX - 10);
    w_u64le(&mut hdr, 0x448, 32);
    xts_encrypt_nintendo(&TEST_HK, &mut hdr, 0x200, 0);
    nca[..0xC00].copy_from_slice(&hdr);

    let sncz = nca_to_ncz_ex(&nca, false, 2, 20, None);
    fs.write_file("/bad_doff.nsz", &build_pfs0(&[("prog.ncz", &sncz)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    let err = run_unpack(
        "/bad_doff.nsz",
        None,
        "/out_doff",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(err, UnpackError::InvalidFormat(_)));
    assert_eq!(prog.state, UnpackState::Failed);
    assert!(!fs.exists("/out_doff/romfs.bin"));
    assert!(!fs.exists("/out_doff/exefs"));
}

#[test]
fn test_solid_ncz_truncated_stream_returns_zstd_err_and_rolls_back() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let rom = vec![0x77u8; 4096];
    let p_nca = make_program_nca(0x0100_7770_0000_0000, b"TRUNC_MAIN_PAYLOAD", &rom, None);
    let c_nca = make_control_nca_ex(0x0100_7770_0000_0000, "Trunc", "1.0.0", false, None);
    let mut sncz = nca_to_ncz_ex(&p_nca, false, 2, 20, None);

    // Truncate inside the Zstd frame after header + NCZSECTN (2 sections = 0x4010 + 2*0x40 = 0x4090)
    // Keeping 24 bytes of Zstd frame (enough to pass magic/header + partial PFS0, far short of stream_stop).
    let zstd_start = 0x4010 + 2 * 0x40;
    sncz.truncate(zstd_start + 24);

    fs.write_file(
        "/trunc.nsz",
        &build_pfs0(&[("prog.ncz", &sncz), ("ctrl.nca", &c_nca)]),
    );

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    let err = run_unpack(
        "/trunc.nsz",
        None,
        "/out_trunc",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(err, UnpackError::Zstd(_)), "got {err:?}");
    assert_eq!(prog.state, UnpackState::Failed);
    assert!(!fs.exists("/out_trunc/romfs.bin"));
    assert!(!fs.exists("/out_trunc/exefs"));
    assert!(!fs.exists("/out_trunc/info.txt"));
}

#[test]
fn test_solid_ncz_out_of_order_nczsectn_falls_back_to_packed() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let main_payload = b"OUT_OF_ORDER_EXEFS_MAIN!";
    let rom: Vec<u8> = (0..2048usize).map(|i| (i.wrapping_mul(17) ^ 0xA3) as u8).collect();
    let p_nca = make_program_nca(0x0100_6660_0000_0000, main_payload, &rom, None);

    // Decrypt NCA sections so we can concatenate [sec1_plain, sec0_plain] in reverse NCZSECTN order
    let mut hdr = [0u8; 0xC00];
    hdr.copy_from_slice(&p_nca[..0xC00]);
    let hk1 = Aes128Ctx::new(TEST_HK[..16].try_into().unwrap());
    let hk2 = Aes128Ctx::new(TEST_HK[16..].try_into().unwrap());
    kanso_unpack::xts_decrypt_nintendo(&hk1, &hk2, &mut hdr, 0x200, 0);

    let sec0_s = u32::from_le_bytes(hdr[0x240..0x244].try_into().unwrap()) as usize * 0x200;
    let sec0_e = u32::from_le_bytes(hdr[0x244..0x248].try_into().unwrap()) as usize * 0x200;
    let sec1_s = u32::from_le_bytes(hdr[0x250..0x254].try_into().unwrap()) as usize * 0x200;
    let sec1_e = u32::from_le_bytes(hdr[0x254..0x258].try_into().unwrap()) as usize * 0x200;

    let ctr = Aes128Ctx::new(&TEST_CTR_KEY);
    let mut u0 = [0u8; 8];
    let mut u1 = [0u8; 8];
    for j in 0..8 {
        u0[j] = hdr[0x400 + 0x147 - j];
        u1[j] = hdr[0x600 + 0x147 - j];
    }
    let mut sec0_plain = p_nca[sec0_s..sec0_e].to_vec();
    aes128_ctr_apply(&ctr, &u0, sec0_s as u64, &mut sec0_plain);
    let mut sec1_plain = p_nca[sec1_s..sec1_e].to_vec();
    aes128_ctr_apply(&ctr, &u1, sec1_s as u64, &mut sec1_plain);

    // Write NCZSECTN as [sec1, sec0] (reverse order, yet solid_stream_sum == virtual_size - 0x4000!)
    let mut ncz = Vec::new();
    ncz.extend_from_slice(&p_nca[..0x4000]);
    ncz.extend_from_slice(b"NCZSECTN");
    ncz.extend_from_slice(&2u64.to_le_bytes());
    let mut rec = [0u8; 0x40];
    w_u64le(&mut rec, 0, sec1_s as u64);
    w_u64le(&mut rec, 8, (sec1_e - sec1_s) as u64);
    w_u64le(&mut rec, 16, 3);
    ncz.extend_from_slice(&rec);
    w_u64le(&mut rec, 0, sec0_s as u64);
    w_u64le(&mut rec, 8, (sec0_e - sec0_s) as u64);
    w_u64le(&mut rec, 16, 3);
    ncz.extend_from_slice(&rec);

    let mut stream = Vec::new();
    stream.extend_from_slice(&sec1_plain);
    stream.extend_from_slice(&sec0_plain);
    ncz.extend_from_slice(&zstd_compress_raw_rle(&stream));

    fs.write_file("/ooo.nsz", &build_pfs0(&[("prog.ncz", &ncz)]));
    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack(
        "/ooo.nsz",
        None,
        "/out_ooo",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .expect("Out-of-order NCZSECTN solid NSZ must fall back to packed and succeed");

    assert_eq!(
        fs.read_file("/out_ooo/exefs/main").as_deref(),
        Some(main_payload.as_slice())
    );
    assert_eq!(
        fs.read_file("/out_ooo/romfs.bin").as_deref(),
        Some(rom.as_slice())
    );
}

#[test]
fn test_prod_keys_with_non_utf8_comment_parses_and_unpacks() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    let mut keys_bytes = b"# comment with non-utf8 byte: \xff\xfe\n".to_vec();
    keys_bytes.extend_from_slice(format_test_prod_keys().as_bytes());
    fs.write_file("/prod.keys", &keys_bytes);

    let rom = vec![0x5Au8; 1024];
    let p_nca = make_program_nca(0x0100_5550_0000_0000, b"UTF8_TOLERANT_MAIN", &rom, None);
    fs.write_file("/game.nsp", &build_pfs0(&[("prog.nca", &p_nca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack(
        "/game.nsp",
        None,
        "/out_keys",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .expect("prod.keys with non-UTF-8 comment must still parse valid keys");

    assert_eq!(
        fs.read_file("/out_keys/exefs/main").as_deref(),
        Some(b"UTF8_TOLERANT_MAIN".as_slice())
    );
    assert_eq!(
        fs.read_file("/out_keys/romfs.bin").as_deref(),
        Some(rom.as_slice())
    );
}

#[test]
fn test_exefs_dot_entry_is_skipped_and_siblings_unpack() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let p_nca = make_program_nca_ex(
        0x0100_4440_0000_0000,
        &[(".", b"BAD_DOT"), ("main", b"VALID_MAIN"), ("main.npdm", b"META")],
        None,
        None,
    );
    fs.write_file("/dot.nsp", &build_pfs0(&[("prog.nca", &p_nca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack(
        "/dot.nsp",
        None,
        "/out_dot",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .expect("ExeFS '.' entry must be skipped safely");

    assert_eq!(
        fs.read_file("/out_dot/exefs/main").as_deref(),
        Some(b"VALID_MAIN".as_slice())
    );
    assert_eq!(
        fs.read_file("/out_dot/exefs/main.npdm").as_deref(),
        Some(b"META".as_slice())
    );
    assert!(!fs.exists("/out_dot/exefs/."));
    let entries = fs.read_dir("/out_dot/exefs").unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["main", "main.npdm"]);
}

fn make_gap_solid_ncz(
    tid: u64,
    exefs_len: u64,
    sec1_s: usize,
    sec1_l: usize,
    rom_len: u64,
    zstd_payload: &[u8],
) -> Vec<u8> {
    let sec0_s = 0x4000usize;
    let sec0_l = 0x200usize;
    let mut hdr = vec![0u8; 0x4000];
    hdr[0x200..0x204].copy_from_slice(b"NCA3");
    hdr[0x206] = 1;
    w_u64le(&mut hdr, 0x210, tid);
    let mut enc_key = TEST_CTR_KEY;
    Aes128Ctx::new(&TEST_KAK).encrypt_block(&mut enc_key);
    hdr[0x320..0x330].copy_from_slice(&enc_key);
    w_u32le(&mut hdr, 0x240, (sec0_s / 0x200) as u32);
    w_u32le(&mut hdr, 0x244, ((sec0_s + sec0_l) / 0x200) as u32);
    w_u32le(&mut hdr, 0x250, (sec1_s / 0x200) as u32);
    w_u32le(&mut hdr, 0x254, ((sec1_s + sec1_l) / 0x200) as u32);
    hdr[0x402] = 1;
    hdr[0x403] = 2;
    hdr[0x404] = 3;
    w_u64le(&mut hdr, 0x448, exefs_len);
    hdr[0x602] = 0;
    hdr[0x603] = 3;
    hdr[0x604] = 3;
    hdr[0x608..0x60C].copy_from_slice(b"IVFC");
    w_u32le(&mut hdr, 0x614, 2);
    w_u64le(&mut hdr, 0x620, rom_len);
    xts_encrypt_nintendo(&TEST_HK, &mut hdr[..0xC00], 0x200, 0);

    let mut ncz = hdr;
    ncz.extend_from_slice(b"NCZSECTN");
    ncz.extend_from_slice(&2u64.to_le_bytes());
    for (s_off, s_len) in [(sec0_s, sec0_l), (sec1_s, sec1_l)] {
        let mut rec = [0u8; 0x40];
        w_u64le(&mut rec, 0, s_off as u64);
        w_u64le(&mut rec, 8, s_len as u64);
        w_u64le(&mut rec, 16, 3);
        ncz.extend_from_slice(&rec);
    }
    ncz.extend_from_slice(zstd_payload);
    ncz
}

fn zstd_raw_single_block_frame(data: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0xE0];
    frame.extend_from_slice(&(data.len() as u64).to_le_bytes());
    let bhdr = ((data.len() as u32) << 3) | 1;
    frame.extend_from_slice(&bhdr.to_le_bytes()[..3]);
    frame.extend_from_slice(data);
    frame
}

#[test]
fn test_virtual_gap_solid_ncz_midframe_truncation_returns_zstd_err_and_rolls_back() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());
    let c_nca = make_control_nca_ex(0x0100_3330_0000_0000, "GapTrunc", "1.0.0", false, None);

    let pfs = build_pfs0(&[("main", b"GAP_MAIN")]);
    let rom: Vec<u8> = (0..0x400usize).map(|i| (i as u8) ^ 0x5A).collect();
    let mut full_span = vec![0u8; 0xE00]; // s0=0x4000..0x4200, gap=0x400, s1=0x4600..0x4E00
    full_span[..pfs.len()].copy_from_slice(&pfs);
    full_span[0x600..0x600 + rom.len()].copy_from_slice(&rom);
    let full_zstd = zstd_raw_single_block_frame(&full_span);

    let mk = |payload: &[u8]| {
        make_gap_solid_ncz(0x0100_3330_0000_0000, pfs.len() as u64, 0x4600, 0x800, 0x400, payload)
    };
    // Check 4c-1: mid-frame truncated at written == solid_stream_sum (0xA00 < span_len 0xE00)
    fs.write_file(
        "/gap_4c1.nsz",
        &build_pfs0(&[("prog.ncz", &mk(&full_zstd[..16 + 0xA00])), ("ctrl.nca", &c_nca)]),
    );
    // Check 4c-3: mid-frame truncated at solid_stream_sum < written (0xB00) < span_len (0xE00)
    fs.write_file(
        "/gap_4c3.nsz",
        &build_pfs0(&[("prog.ncz", &mk(&full_zstd[..16 + 0xB00])), ("ctrl.nca", &c_nca)]),
    );
    // Check 4c-2: complete short Zstd frame with solid_stream_sum < written (0xB00) < span_len (0xE00)
    let short_zstd = zstd_compress_raw_rle(&full_span[..0xB00]);
    fs.write_file(
        "/gap_4c2.nsz",
        &build_pfs0(&[("prog.ncz", &mk(&short_zstd)), ("ctrl.nca", &c_nca)]),
    );

    for (pkg, out) in [
        ("/gap_4c1.nsz", "/out_4c1"),
        ("/gap_4c2.nsz", "/out_4c2"),
        ("/gap_4c3.nsz", "/out_4c3"),
    ] {
        let mut prog = UnpackProgress::default();
        let cancel = CancelToken::new();
        let err = run_unpack(pkg, None, out, None, "", &fs, &zstd, &mut prog, &cancel).unwrap_err();
        assert!(matches!(err, UnpackError::Zstd(_)), "{pkg}: got {err:?}");
        assert_eq!(prog.state, UnpackState::Failed, "{pkg}");
        assert!(!fs.exists(&format!("{out}/romfs.bin")));
        assert!(!fs.exists(&format!("{out}/exefs")));
        assert!(!fs.exists(&format!("{out}/info.txt")));
    }

    // Control: valid non-packed virtual-gap solid NCZ (written == span_len, frame_done == true) succeeds
    fs.write_file("/gap_ok.nsz", &build_pfs0(&[("prog.ncz", &mk(&full_zstd))]));
    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/gap_ok.nsz", None, "/out_gap_ok", None, "", &fs, &zstd, &mut prog, &cancel)
        .expect("Valid non-packed virtual-gap solid NCZ must succeed");
    assert_eq!(fs.read_file("/out_gap_ok/exefs/main").as_deref(), Some(b"GAP_MAIN".as_slice()));
    assert_eq!(fs.read_file("/out_gap_ok/romfs.bin").as_deref(), Some(rom.as_slice()));
}

#[test]
fn test_solid_ncz_temp_file_decompression_bomb_rejected() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let pfs = build_pfs0(&[("main", b"BOMB_MAIN")]);
    let bomb_zstd = zstd_compress_raw_rle(&vec![0xA5u8; 10 * 1024 * 1024]);
    let ncz = make_gap_solid_ncz(
        0x0100_2220_0000_0000,
        pfs.len() as u64,
        0x4400,
        9 * 1024 * 1024,
        0x1000,
        &bomb_zstd,
    );
    fs.write_file("/bomb.nsz", &build_pfs0(&[("prog.ncz", &ncz)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    let err = run_unpack("/bomb.nsz", None, "/out_bomb", None, "", &fs, &zstd, &mut prog, &cancel)
        .unwrap_err();
    assert!(matches!(err, UnpackError::Zstd(_)), "got {err:?}");
    assert_eq!(prog.state, UnpackState::Failed);
    assert!(!fs.all_paths().iter().any(|p| p.contains(".kanso_ncz_tmp_")));
    assert!(!fs.exists("/out_bomb/romfs.bin"));
    assert!(!fs.exists("/out_bomb/exefs"));
}

#[test]
fn test_bktr_ctr_ex_range_beyond_section_end_rejected() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let base_rom = vec![0x11u8; 0x1000];
    let base_nca = make_program_nca(0x0100_9990_0000_0000, b"BASE", &base_rom, None);
    fs.write_file("/base_h2.nsp", &build_pfs0(&[("base.nca", &base_nca)]));

    let mut unca = make_bktr_update_nca_ex(
        &[(0, 0x20000, 1)],
        &[(0, 1, 0), (0x20000, 1, 0)],
        0x30000,
        b"PATCH",
        0x1000,
    );
    unca.extend_from_slice(&vec![0u8; 0x10000]);
    unca.extend_from_slice(b"SECRET_TRAILING_OUT_OF_SECTION_DATA");
    fs.write_file("/upd_h2.nsp", &build_pfs0(&[("upd.nca", &unca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    let err = run_unpack(
        "/base_h2.nsp",
        Some("/upd_h2.nsp"),
        "/out_h2",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .unwrap_err();
    assert!(matches!(err, UnpackError::InvalidFormat(_)), "got {err:?}");
    assert!(!fs.exists("/out_h2/romfs.bin"));
}

#[test]
fn test_solid_ncz_100_pfs0_entries_plus_bktr_update_no_tmp_collision() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    // > 8 MiB solid NCZ triggers temp-file backing in both base and update packages.
    let rom_len = 8 * 1024 * 1024 + 0x4000;
    let base_rom = vec![0x11u8; rom_len];
    let base_nca = make_program_nca(0x0100_1010_0000_0000, b"BASE_MAIN", &base_rom, None);
    let base_ncz = nca_to_ncz_ex(&base_nca, false, 2, 20, None);

    let mut base_entries: Vec<(String, Vec<u8>)> = (0..100)
        .map(|i| (format!("pad_{i:03}.txt"), vec![b'P'; 16]))
        .collect();
    base_entries.push((String::from("prog.ncz"), base_ncz));
    let base_refs: Vec<(&str, &[u8])> = base_entries
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    fs.write_file("/base_100.nsz", &build_pfs0(&base_refs));

    let patch_data = vec![0x22u8; rom_len];
    let upd_nca = make_bktr_update_nca_ex(
        &[(0, 0, 1)],
        &[(0, 0, 0)],
        rom_len as u64,
        &patch_data,
        rom_len as u64,
    );
    let upd_ncz = nca_to_ncz_ex(&upd_nca, false, 2, 20, None);
    fs.write_file("/upd_solid.nsz", &build_pfs0(&[("upd.ncz", &upd_ncz)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack(
        "/base_100.nsz",
        Some("/upd_solid.nsz"),
        "/out_c4",
        None,
        "",
        &fs,
        &zstd,
        &mut prog,
        &cancel,
    )
    .expect("100-entry base solid NSZ + solid BKTR update must unpack cleanly");

    let out_rom = fs.read_file("/out_c4/romfs.bin").expect("romfs.bin present");
    assert_eq!(out_rom.len(), rom_len);
    assert!(out_rom.iter().all(|&b| b == 0x22), "RomFS corrupted by temp collision");
    assert!(!fs.all_paths().iter().any(|p| p.contains(".kanso_ncz_tmp_")));
}
