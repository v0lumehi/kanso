mod common;

use common::builders::{
    build_pfs0, format_test_prod_keys, make_bktr_update_nca_ex, make_control_nca_ex, make_program_nca,
    make_sparse_program_nca, nca_to_ncz_ex, w_u32le, w_u64le, xts_encrypt_nintendo, TEST_CTR_KEY, TEST_HK, TEST_KAK,
    TEST_TK_KEK,
};
use common::mem_fs::MemFs;
use common::zstd_codec::TestZstdCodec;
use kanso_unpack::{
    aes128_ctr_apply, aes128_ctr_apply_scalar, run_unpack, xts_decrypt_nintendo, Aes128Ctx, CancelToken, UnpackError,
    UnpackFs, UnpackProgress, UnpackState,
};

#[test]
fn test_aes_vectors_and_scalar_neon_parity() {
    // FIPS-197 Appendix B
    let key: [u8; 16] =
        [0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c];
    let pt: [u8; 16] = [0x32, 0x43, 0xf6, 0xa8, 0x88, 0x5a, 0x30, 0x8d, 0x31, 0x31, 0x98, 0xa2, 0xe0, 0x37, 0x07, 0x34];
    let exp: [u8; 16] =
        [0x39, 0x25, 0x84, 0x1d, 0x02, 0xdc, 0x09, 0xfb, 0xdc, 0x11, 0x85, 0x97, 0x19, 0x6a, 0x0b, 0x32];

    let ctx = Aes128Ctx::new(&key);
    let mut blk = pt;
    ctx.encrypt_block(&mut blk);
    assert_eq!(blk, exp);

    let mut blk_scalar = pt;
    ctx.encrypt_block_scalar(&mut blk_scalar);
    assert_eq!(blk_scalar, exp);

    ctx.decrypt_block(&mut blk);
    assert_eq!(blk, pt);

    // AES-XTS-0x200 3-sector roundtrip
    let mut hk = [0u8; 32];
    for (i, b) in hk.iter_mut().enumerate() {
        *b = 0xA0 + i as u8;
    }
    let mut orig = [0u8; 0x600];
    for (i, b) in orig.iter_mut().enumerate() {
        *b = (i.wrapping_mul(7).wrapping_add(3)) as u8;
    }
    let mut xbuf = orig;
    xts_encrypt_nintendo(&hk, &mut xbuf, 0x200, 0);
    assert_ne!(xbuf, orig);
    let k1 = Aes128Ctx::new(hk[..16].try_into().unwrap());
    let k2 = Aes128Ctx::new(hk[16..].try_into().unwrap());
    xts_decrypt_nintendo(&k1, &k2, &mut xbuf, 0x200, 0);
    assert_eq!(xbuf, orig);

    // Unaligned multi-block CTR roundtrip at offset 0x4005 (head + 64B NEON loop + tail)
    let upper: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut corig = [0u8; 512];
    for (i, b) in corig.iter_mut().enumerate() {
        *b = (i as u8) ^ 0x5A;
    }
    let mut cbuf = corig;
    let mut cbuf_scalar = corig;
    aes128_ctr_apply(&ctx, &upper, 0x4005, &mut cbuf);
    aes128_ctr_apply_scalar(&ctx, &upper, 0x4005, &mut cbuf_scalar);
    assert_eq!(cbuf, cbuf_scalar);
    assert_ne!(cbuf, corig);
    aes128_ctr_apply(&ctx, &upper, 0x4005, &mut cbuf);
    assert_eq!(cbuf, corig);
}

#[test]
fn test_nsp_unpack_with_common_ticket() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/switch/prod.keys", format_test_prod_keys().as_bytes());

    let main_base = b"BASE_EXEFS_MAIN_BINARY_PAYLOAD!\0";
    let rom_len = 70 * 1024usize;
    let rom_base: Vec<u8> = (0..rom_len).map(|i| ((i * 13 + 5) & 0xFF) as u8).collect();
    let rights_id: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0];

    let mut tik = vec![0u8; 0x2C0];
    let mut enc_tk = TEST_CTR_KEY;
    Aes128Ctx::new(&TEST_TK_KEK).encrypt_block(&mut enc_tk);
    tik[0x180..0x190].copy_from_slice(&enc_tk);
    tik[0x2A0..0x2B0].copy_from_slice(&rights_id);

    let p_nca = make_program_nca(0x0100_1234_5678_0000, main_base, &rom_base, Some(&rights_id));
    let c_nca = make_control_nca_ex(0x0100_1234_5678_0000, "Kanso Test Game", "1.0.0", false, None);
    let nsp = build_pfs0(&[("0100123456780000.tik", &tik), ("aaaa0000.nca", &p_nca), ("bbbb0000.nca", &c_nca)]);
    fs.write_file("/game.nsp", &nsp);

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/game.nsp", None, "/out_nsp", None, "", &fs, &zstd, &mut prog, &cancel)
        .expect("NSP unpack must succeed");

    assert_eq!(prog.state, UnpackState::Done);
    assert_eq!(fs.read_file("/out_nsp/exefs/main").as_deref(), Some(main_base.as_slice()));
    assert_eq!(fs.read_file("/out_nsp/exefs/main.npdm").as_deref(), Some(b"META".as_slice()));
    assert_eq!(fs.read_file("/out_nsp/romfs.bin").as_deref(), Some(rom_base.as_slice()));
    assert!(fs.exists("/out_nsp/control.nacp"));
    let info = String::from_utf8(fs.read_file("/out_nsp/info.txt").unwrap()).unwrap();
    assert_eq!(info, "title_id=0100123456780000\ntitle=Kanso Test Game\nversion=1.0.0\nkind=1\n");
}

#[test]
fn test_nsz_block_and_solid_stream_unpack() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/keys/prod.keys", format_test_prod_keys().as_bytes());

    let main_base = b"BASE_EXEFS_MAIN_BINARY_PAYLOAD!\0";
    let rom_len = 70 * 1024usize;
    let rom_base: Vec<u8> = (0..rom_len).map(|i| ((i * 13 + 5) & 0xFF) as u8).collect();
    let p_nca = make_program_nca(0x0100_1234_5678_0000, main_base, &rom_base, None);
    let c_nca = make_control_nca_ex(0x0100_1234_5678_0000, "Kanso Test Game", "1.0.0", false, None);

    // 3a: NCZBLOCK v2
    let bncz = nca_to_ncz_ex(&p_nca, true, 2, 20, None);
    let bnsz = build_pfs0(&[("aaaa0000.ncz", &bncz), ("bbbb0000.nca", &c_nca)]);
    fs.write_file("/game_block.nsz", &bnsz);

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/game_block.nsz", None, "/out_bnsz", Some("/keys/prod.keys"), "", &fs, &zstd, &mut prog, &cancel)
        .expect("NSZ block unpack must succeed");
    assert_eq!(prog.state, UnpackState::Done);
    assert_eq!(fs.read_file("/out_bnsz/exefs/main").as_deref(), Some(main_base.as_slice()));
    assert_eq!(fs.read_file("/out_bnsz/romfs.bin").as_deref(), Some(rom_base.as_slice()));

    // 3b: Solid stream fast path
    let sncz = nca_to_ncz_ex(&p_nca, false, 2, 20, None);
    let snsz = build_pfs0(&[("aaaa0000.ncz", &sncz), ("bbbb0000.nca", &c_nca)]);
    fs.write_file("/game_solid.nsz", &snsz);

    let mut phases = Vec::new();
    run_unpack(
        "/game_solid.nsz",
        None,
        "/out_snsz",
        Some("/keys/prod.keys"),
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
    .expect("NSZ solid unpack must succeed");
    assert!(phases.iter().any(|p| p == "Streaming NSZ (ExeFS + RomFS)"));
    assert_eq!(fs.read_file("/out_snsz/exefs/main").as_deref(), Some(main_base.as_slice()));
    assert_eq!(fs.read_file("/out_snsz/romfs.bin").as_deref(), Some(rom_base.as_slice()));
}

#[test]
fn test_base_plus_update_bktr_merge() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("sdmc:/switch/prod.keys", format_test_prod_keys().as_bytes());

    let main_base = b"BASE_EXEFS_MAIN_BINARY_PAYLOAD!\0";
    let main_upd = b"UPDATED_EXEFS_MAIN_1.2.0_PATCH!\0";
    let rom_len = 70 * 1024usize;
    let rom_base: Vec<u8> = (0..rom_len).map(|i| ((i * 13 + 5) & 0xFF) as u8).collect();
    let mut rom_expected = rom_base.clone();
    rom_expected[0x4000..0x8000].fill(0x7E);

    let p_nca = make_program_nca(0x0100_1234_5678_0000, main_base, &rom_base, None);
    let c_nca = make_control_nca_ex(0x0100_1234_5678_0000, "Kanso Test Game", "1.0.0", false, None);
    let base_nsp = build_pfs0(&[("aaaa0000.nca", &p_nca), ("bbbb0000.nca", &c_nca)]);
    fs.write_file("sdmc:/game.nsp", &base_nsp);

    let upfs = build_pfs0(&[("main", main_upd)]);
    let usec0_s = 0x4000usize;
    let usec0_l = upfs.len().div_ceil(0x200) * 0x200;
    let usec1_s = usec0_s + usec0_l;
    let patch_data_len = 0x4000usize;
    let ind_tbl_len = 0x4000 + 16 + 3 * 0x14;
    let ex_tbl_len = 0x4000 + 16 + 0x10;
    let ind_off = patch_data_len;
    let ex_off = ind_off + ind_tbl_len;
    let usec1_l = (ex_off + ex_tbl_len).div_ceil(0x200) * 0x200;

    let mut unca = vec![0u8; usec1_s + usec1_l];
    unca[0x200..0x204].copy_from_slice(b"NCA3");
    unca[0x205] = 0;
    unca[0x206] = 1;
    w_u64le(&mut unca, 0x210, 0x0100_1234_5678_0800);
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
    w_u64le(&mut unca, 0x440, 0);
    w_u64le(&mut unca, 0x448, upfs.len() as u64);
    w_u64le(&mut unca, 0x540, 0x0005_0000_0000_0001);

    unca[0x602] = 0;
    unca[0x603] = 3;
    unca[0x604] = 4;
    unca[0x608..0x60C].copy_from_slice(b"IVFC");
    w_u32le(&mut unca, 0x614, 2);
    w_u64le(&mut unca, 0x618, 0);
    w_u64le(&mut unca, 0x620, rom_len as u64);
    w_u64le(&mut unca, 0x700, ind_off as u64);
    w_u64le(&mut unca, 0x708, ind_tbl_len as u64);
    unca[0x710..0x714].copy_from_slice(b"BKTR");
    w_u32le(&mut unca, 0x718, 3);
    w_u64le(&mut unca, 0x720, ex_off as u64);
    w_u64le(&mut unca, 0x728, ex_tbl_len as u64);
    unca[0x730..0x734].copy_from_slice(b"BKTR");
    w_u32le(&mut unca, 0x738, 1);
    w_u64le(&mut unca, 0x740, 0x0005_0000_0000_0002);

    let mut uu0 = [0u8; 8];
    let mut uu1 = [0u8; 8];
    for i in 0..8 {
        uu0[i] = unca[0x400 + 0x147 - i];
        uu1[i] = unca[0x600 + 0x147 - i];
    }
    let mut uu1_gen2 = uu1;
    uu1_gen2[4..8].copy_from_slice(&2u32.to_be_bytes());

    let ctr = Aes128Ctx::new(&TEST_CTR_KEY);
    unca[usec0_s..usec0_s + upfs.len()].copy_from_slice(&upfs);
    aes128_ctr_apply(&ctr, &uu0, usec0_s as u64, &mut unca[usec0_s..usec0_s + usec0_l]);

    unca[usec1_s..usec1_s + patch_data_len].fill(0x7E);
    aes128_ctr_apply(&ctr, &uu1_gen2, usec1_s as u64, &mut unca[usec1_s..usec1_s + patch_data_len]);

    let mut itbl = vec![0u8; ind_tbl_len];
    w_u32le(&mut itbl, 4, 1);
    w_u64le(&mut itbl, 8, rom_len as u64);
    w_u32le(&mut itbl, 0x4000 + 4, 3);
    let ie = 0x4000 + 16;
    w_u64le(&mut itbl, ie, 0);
    w_u64le(&mut itbl, ie + 8, 0);
    w_u32le(&mut itbl, ie + 16, 0);
    w_u64le(&mut itbl, ie + 0x14, 0x4000);
    w_u64le(&mut itbl, ie + 0x14 + 8, 0);
    w_u32le(&mut itbl, ie + 0x14 + 16, 1);
    w_u64le(&mut itbl, ie + 0x28, 0x8000);
    w_u64le(&mut itbl, ie + 0x28 + 8, 0x8000);
    w_u32le(&mut itbl, ie + 0x28 + 16, 0);
    aes128_ctr_apply(&ctr, &uu1, (usec1_s + ind_off) as u64, &mut itbl);
    unca[usec1_s + ind_off..usec1_s + ind_off + ind_tbl_len].copy_from_slice(&itbl);

    let mut etbl = vec![0u8; ex_tbl_len];
    w_u32le(&mut etbl, 4, 1);
    w_u64le(&mut etbl, 8, patch_data_len as u64);
    w_u32le(&mut etbl, 0x4000 + 4, 1);
    let ee = 0x4000 + 16;
    w_u64le(&mut etbl, ee, 0);
    etbl[ee + 8] = 3;
    w_u32le(&mut etbl, ee + 12, 2);
    aes128_ctr_apply(&ctr, &uu1, (usec1_s + ex_off) as u64, &mut etbl);
    unca[usec1_s + ex_off..usec1_s + ex_off + ex_tbl_len].copy_from_slice(&etbl);

    xts_encrypt_nintendo(&TEST_HK, &mut unca[..0xC00], 0x200, 0);
    let uc_nca = make_control_nca_ex(0x0100_1234_5678_0800, "Kanso Test Game", "1.2.0", false, None);
    let unsp = build_pfs0(&[("cccc0000.nca", &unca), ("dddd0000.nca", &uc_nca)]);
    fs.write_file("sdmc:/upd.nsp", &unsp);

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/game.nsp", Some("/upd.nsp"), "/out_bktr", None, "sdmc:", &fs, &zstd, &mut prog, &cancel)
        .expect("BKTR unpack must succeed");

    assert_eq!(prog.state, UnpackState::Done);
    assert_eq!(fs.read_file("sdmc:/out_bktr/exefs/main").as_deref(), Some(main_upd.as_slice()));
    assert_eq!(fs.read_file("sdmc:/out_bktr/romfs.bin").as_deref(), Some(rom_expected.as_slice()));
    let info = String::from_utf8(fs.read_file("sdmc:/out_bktr/info.txt").unwrap()).unwrap();
    assert!(info.contains("version=1.2.0\n"));
}

// A sparse base (shipped next to its patch, e.g. Hollow Knight 0100633007D48000) has sections whose
// virtual range ends past the end of the NCA file. Opening it must not fail on section bounds,
// and the patch must read the kept base data through the sparse table.
#[test]
fn test_sparse_base_plus_update_bktr_merge() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("sdmc:/switch/prod.keys", format_test_prod_keys().as_bytes());

    let tid = 0x0100_1234_5678_0000;
    let kept: Vec<u8> = (0..0x4000usize).map(|i| ((i * 7 + 3) & 0xFF) as u8).collect();
    let p_nca = make_sparse_program_nca(tid, 0x40000, 0x8000, &kept);
    assert!(p_nca.len() < 0x40000, "sparse sections must reach past the file end");
    let c_nca = make_control_nca_ex(tid, "Kanso Sparse Game", "1.0.0", false, None);
    fs.write_file("sdmc:/game.nsp", &build_pfs0(&[("aaaa0000.nca", &p_nca), ("bbbb0000.nca", &c_nca)]));

    // RomFS 0x10000: patch bytes, then the kept base bytes, then patch bytes again.
    let rom_len = 0x10000u64;
    let mut patch = vec![0x41u8; 0x8000];
    patch.extend_from_slice(&[0x43u8; 0x4000]);
    let relocs = [(0, 0, 1), (0x8000, 0x8000, 0), (0xC000, 0x8000, 1)];
    let unca = make_bktr_update_nca_ex(&relocs, &[(0, 1, 0)], patch.len() as u64, &patch, rom_len);
    let uc_nca = make_control_nca_ex(tid + 0x800, "Kanso Sparse Game", "1.1.0", false, None);
    fs.write_file("sdmc:/upd.nsp", &build_pfs0(&[("cccc0000.nca", &unca), ("dddd0000.nca", &uc_nca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/game.nsp", Some("/upd.nsp"), "/out_sparse", None, "sdmc:", &fs, &zstd, &mut prog, &cancel)
        .expect("sparse base + update unpack must succeed");

    let mut rom_expected = vec![0x41u8; 0x8000];
    rom_expected.extend_from_slice(&kept);
    rom_expected.extend_from_slice(&[0x43u8; 0x4000]);
    assert_eq!(prog.state, UnpackState::Done);
    assert_eq!(fs.read_file("sdmc:/out_sparse/exefs/main").as_deref(), Some(b"UPD_MAIN".as_slice()));
    assert_eq!(fs.read_file("sdmc:/out_sparse/romfs.bin").as_deref(), Some(rom_expected.as_slice()));
}

#[test]
fn test_sparse_base_alone_is_rejected() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("sdmc:/switch/prod.keys", format_test_prod_keys().as_bytes());
    let p_nca = make_sparse_program_nca(0x0100_1234_5678_0000, 0x40000, 0x8000, &[0x5A; 0x4000]);
    fs.write_file("sdmc:/game.nsp", &build_pfs0(&[("aaaa0000.nca", &p_nca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    let err = run_unpack("/game.nsp", None, "/out_sparse", None, "sdmc:", &fs, &zstd, &mut prog, &cancel).unwrap_err();
    assert_eq!(err, UnpackError::InvalidInput("Sparse base package: unpack it together with its update"));
    assert_eq!(prog.state, UnpackState::Failed);
}

#[test]
fn test_pre_cancel_rollback() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());
    let p_nca = make_program_nca(0x0100_1234_5678_0000, b"MAIN", &[1u8; 512], None);
    fs.write_file("/game.nsp", &build_pfs0(&[("a.nca", &p_nca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    cancel.cancel();

    let err = run_unpack("/game.nsp", None, "/out_cancel", None, "", &fs, &zstd, &mut prog, &cancel).unwrap_err();
    assert_eq!(err, UnpackError::Cancelled);
    assert_eq!(prog.state, UnpackState::Cancelled);
    assert!(!fs.exists("/out_cancel/info.txt"));
    assert!(!fs.exists("/out_cancel/romfs.bin"));
    assert!(!fs.exists("/out_cancel/exefs"));
}

#[test]
fn test_compressed_romfs_lz4_none_zero() {
    let fs = MemFs::new();
    let zstd = TestZstdCodec;
    fs.write_file("/prod.keys", format_test_prod_keys().as_bytes());

    let raw_head = vec![0x5Au8; 0x200];
    let lz4_src: [u8; 7] = [0x42, b'a', b'b', b'c', b'd', 1, 0]; // "abcddddddd" (10 bytes)
    let lz4_phys = 0x200u64;
    let tbl_off = 0x400u64;
    let virtual_end = 0x60Au64;

    let mut comp_tbl = vec![0u8; 0x4000 + 16 + 3 * 0x18];
    w_u32le(&mut comp_tbl, 4, 1);
    w_u64le(&mut comp_tbl, 8, virtual_end);
    w_u32le(&mut comp_tbl, 0x4004, 3);
    w_u64le(&mut comp_tbl, 0x4008, virtual_end);
    let entries =
        [(0u64, 0u64, 0u8, u32::MAX), (0x200u64, 0x200u64, 1u8, 0u32), (0x600u64, lz4_phys, 3u8, lz4_src.len() as u32)];
    for (i, &(v, ph, ct, psz)) in entries.iter().enumerate() {
        let e = 0x4010 + i * 0x18;
        w_u64le(&mut comp_tbl, e, v);
        w_u64le(&mut comp_tbl, e + 8, ph);
        comp_tbl[e + 16] = ct;
        w_u32le(&mut comp_tbl, e + 20, psz);
    }

    let mut phys_sec1 = vec![0u8; tbl_off as usize + comp_tbl.len()];
    phys_sec1[..0x200].copy_from_slice(&raw_head);
    phys_sec1[lz4_phys as usize..lz4_phys as usize + lz4_src.len()].copy_from_slice(&lz4_src);
    phys_sec1[tbl_off as usize..].copy_from_slice(&comp_tbl);

    let mut p_nca = make_program_nca(0x0100_1234_5678_0000, b"MAIN", &phys_sec1, None);
    let hk1 = Aes128Ctx::new(&TEST_HK[..16].try_into().unwrap());
    let hk2 = Aes128Ctx::new(&TEST_HK[16..].try_into().unwrap());
    xts_decrypt_nintendo(&hk1, &hk2, &mut p_nca[..0xC00], 0x200, 0);
    w_u64le(&mut p_nca, 0x600 + 0x178, tbl_off);
    w_u64le(&mut p_nca, 0x600 + 0x180, comp_tbl.len() as u64);
    p_nca[0x600 + 0x188..0x600 + 0x18C].copy_from_slice(b"BKTR");
    w_u32le(&mut p_nca, 0x600 + 0x18C, 1);
    w_u32le(&mut p_nca, 0x600 + 0x190, entries.len() as u32);
    xts_encrypt_nintendo(&TEST_HK, &mut p_nca[..0xC00], 0x200, 0);

    fs.write_file("/game.nsp", &build_pfs0(&[("a.nca", &p_nca)]));

    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    run_unpack("/game.nsp", None, "/out_comp", None, "", &fs, &zstd, &mut prog, &cancel)
        .expect("compressed RomFS unpack must succeed");

    let mut expected = raw_head;
    expected.extend_from_slice(&vec![0u8; 0x400]);
    expected.extend_from_slice(b"abcddddddd");
    assert_eq!(prog.state, UnpackState::Done);
    assert_eq!(fs.read_file("/out_comp/romfs.bin").as_deref(), Some(expected.as_slice()));
}
