//! A `.nup` container built in memory (base game and update, raw and zstd files) unpacked into a game folder:
//! the update's code, the right RomFS as a Nintendo RomFS image that a path lookup (through the hash tables, as
//! the console does, and through the folder tree, as the Kanso loader does) finds, the control data and info.txt.

mod common;

use common::mem_fs::MemFs;
use common::zstd_codec::{zstd_compress_raw_rle, TestZstdCodec};
use kanso_unpack::romfs_build::path_hash;
use kanso_unpack::sha256::sha256;
use kanso_unpack::{run_nup_unpack, CancelToken, UnpackProgress, UnpackState};

enum Child {
    D(usize),
    F(usize),
}

struct Dir {
    name: &'static str,
    kids: Vec<Child>,
}

struct File {
    name: &'static str,
    data: Vec<u8>,
    zstd: bool,
    /// Store a wrong SHA-256 (a damaged container).
    bad_sha: bool,
}

struct Pkg {
    tid: u64,
    root: u32,
    exefs: u32,
    romfs: u32,
    version: u32,
    kind: u8,
    meta: Vec<(u16, Vec<u8>)>,
}

const NO_DIR: u32 = 0xFFFF_FFFF;
const PROGRAM_ID: u64 = 0x0400_A3A0_1EE4_C000;

fn w16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn w32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn w64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn r32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn r64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn pad16(v: &mut Vec<u8>) {
    while v.len() % 16 != 0 {
        v.push(0);
    }
}

fn npdm(program_id: u64) -> Vec<u8> {
    let mut b = vec![0u8; 0xA0];
    b[0..4].copy_from_slice(b"META");
    w32(&mut b, 0x70, 0x80);
    w32(&mut b, 0x74, 0x20);
    b[0x80..0x84].copy_from_slice(b"ACI0");
    w64(&mut b, 0x90, program_id);
    b
}

fn build_nup(pkgs: &[Pkg], dirs: &[Dir], files: &[File]) -> Vec<u8> {
    let nd = dirs.len();
    let mut pool = Vec::new();
    let mut name_at = |n: &str| {
        let o = pool.len() as u32;
        pool.extend_from_slice(n.as_bytes());
        (o, n.len() as u32)
    };
    let mut slots = Vec::new();
    let mut dir_recs = Vec::new();
    for d in dirs {
        let first = slots.len() as u32;
        for k in &d.kids {
            slots.push(match k {
                Child::D(i) => *i as u32,
                Child::F(i) => (nd + *i) as u32,
            });
        }
        let (o, n) = name_at(d.name);
        dir_recs.push((o, n, first, d.kids.len() as u32));
    }
    let file_names: Vec<(u32, u32)> = files.iter().map(|f| name_at(f.name)).collect();
    let need = 0x30 + pkgs.len() * 0x40 + nd * 0x18 + files.len() * 0x50;
    let pool_off = need + slots.len() * 4;
    let toc_len = pool_off + pool.len();
    let blob = (0x80 + toc_len).div_ceil(16) * 16;

    // Data region: meta blocks, then file data.
    let mut data = Vec::new();
    let mut meta_at = Vec::new();
    for p in pkgs {
        pad16(&mut data);
        let start = blob + data.len();
        for (t, v) in &p.meta {
            let mut rec = vec![0u8; 8];
            w16(&mut rec, 0, *t);
            w32(&mut rec, 4, v.len() as u32);
            data.extend_from_slice(&rec);
            data.extend_from_slice(v);
        }
        meta_at.push((start as u64, (blob + data.len() - start) as u32));
    }
    let mut file_at = Vec::new();
    for f in files {
        pad16(&mut data);
        if f.data.is_empty() {
            file_at.push((0u64, 0u64));
            continue;
        }
        let stored = if f.zstd { zstd_compress_raw_rle(&f.data) } else { f.data.clone() };
        file_at.push(((blob + data.len()) as u64, stored.len() as u64));
        data.extend_from_slice(&stored);
    }

    let mut toc = vec![0u8; toc_len];
    toc[0..4].copy_from_slice(b"TOC\x01");
    w32(&mut toc, 4, pkgs.len() as u32);
    w64(&mut toc, 8, nd as u64);
    w64(&mut toc, 16, files.len() as u64);
    w64(&mut toc, 24, pool_off as u64);
    w64(&mut toc, 32, pool.len() as u64);
    let mut p = 0x30;
    for (i, k) in pkgs.iter().enumerate() {
        w64(&mut toc, p, k.tid);
        w32(&mut toc, p + 8, k.root);
        w32(&mut toc, p + 12, k.exefs);
        w32(&mut toc, p + 16, k.romfs);
        w32(&mut toc, p + 20, k.version);
        toc[p + 24] = k.kind;
        w64(&mut toc, p + 32, if k.meta.is_empty() { 0 } else { meta_at[i].0 });
        w32(&mut toc, p + 40, if k.meta.is_empty() { 0 } else { meta_at[i].1 });
        p += 0x40;
    }
    for (o, n, first, count) in &dir_recs {
        w32(&mut toc, p, *o);
        w32(&mut toc, p + 4, *n);
        w32(&mut toc, p + 8, *first);
        w32(&mut toc, p + 12, *count);
        p += 0x18;
    }
    for (i, f) in files.iter().enumerate() {
        w32(&mut toc, p, file_names[i].0);
        w32(&mut toc, p + 4, file_names[i].1);
        w64(&mut toc, p + 8, f.data.len() as u64);
        w64(&mut toc, p + 16, file_at[i].0);
        w64(&mut toc, p + 24, file_at[i].1);
        let mut sha = sha256(&f.data);
        if f.bad_sha {
            sha[0] ^= 1;
        }
        toc[p + 32..p + 64].copy_from_slice(&sha);
        toc[p + 64] = u8::from(f.zstd && !f.data.is_empty());
        p += 0x50;
    }
    for s in &slots {
        w32(&mut toc, p, *s);
        p += 4;
    }
    toc[pool_off..].copy_from_slice(&pool);

    let mut out = vec![0u8; blob];
    out.extend_from_slice(&data);
    let total = out.len() as u64;
    out[0..4].copy_from_slice(b"NUP\x01");
    w16(&mut out, 4, 0x80);
    w64(&mut out, 8, 0x80);
    w64(&mut out, 16, toc_len as u64);
    out[24..56].copy_from_slice(&sha256(&toc));
    w64(&mut out, 56, blob as u64);
    w64(&mut out, 64, total);
    w32(&mut out, 72, pkgs.len() as u32);
    out[0x80..0x80 + toc_len].copy_from_slice(&toc);
    out
}

/// A path lookup in a RomFS image through its hash tables (as the console does).
fn romfs_lookup_hashed(img: &[u8], path: &str) -> Option<Vec<u8>> {
    let (dh, dhs, dm, fh, fhs, fm, data) = (
        r64(img, 8) as usize,
        r64(img, 16) as usize,
        r64(img, 24) as usize,
        r64(img, 40) as usize,
        r64(img, 48) as usize,
        r64(img, 56) as usize,
        r64(img, 72) as usize,
    );
    let mut dir = 0u32;
    let parts: Vec<&str> = path.split('/').collect();
    let (dirs, file) = parts.split_at(parts.len() - 1);
    for name in dirs {
        let mut at = r32(img, dh + (path_hash(dir, name.as_bytes()) as usize % (dhs / 4)) * 4);
        loop {
            if at == NO_DIR {
                return None;
            }
            let e = dm + at as usize;
            let n = r32(img, e + 20) as usize;
            if r32(img, e) == dir && &img[e + 0x18..e + 0x18 + n] == name.as_bytes() {
                dir = at;
                break;
            }
            at = r32(img, e + 16);
        }
    }
    let name = file[0].as_bytes();
    let mut at = r32(img, fh + (path_hash(dir, name) as usize % (fhs / 4)) * 4);
    while at != NO_DIR {
        let e = fm + at as usize;
        let n = r32(img, e + 28) as usize;
        if r32(img, e) == dir && &img[e + 0x20..e + 0x20 + n] == name {
            let (off, size) = (r64(img, e + 8) as usize, r64(img, e + 16) as usize);
            return Some(img[data + off..data + off + size].to_vec());
        }
        at = r32(img, e + 24);
    }
    None
}

/// The names in a RomFS folder through the tree links (as the Kanso loader lists it).
fn romfs_list_root(img: &[u8]) -> (Vec<String>, Vec<String>) {
    let (dm, fm) = (r64(img, 24) as usize, r64(img, 56) as usize);
    let name_of = |base: usize, at: u32, fixed: usize, len_at: usize| {
        let e = base + at as usize;
        let n = r32(img, e + len_at) as usize;
        String::from_utf8(img[e + fixed..e + fixed + n].to_vec()).unwrap()
    };
    let (mut ds, mut fs) = (Vec::new(), Vec::new());
    let mut d = r32(img, dm + 8);
    while d != NO_DIR {
        ds.push(name_of(dm, d, 0x18, 20));
        d = r32(img, dm + d as usize + 4);
    }
    let mut f = r32(img, dm + 12);
    while f != NO_DIR {
        fs.push(name_of(fm, f, 0x20, 28));
        f = r32(img, fm + f as usize + 4);
    }
    (ds, fs)
}

fn file(name: &'static str, data: &[u8], zstd: bool) -> File {
    File { name, data: data.to_vec(), zstd, bad_sha: false }
}

/// Base game (exefs, romfs with `Data/a.bin` and `top.txt`) and an update (version 65536, exefs and a romfs with
/// `Data/a.bin` changed and `Data/Sub/new.bin` added). `update_romfs` false: the update has no romfs.
fn sample(update_romfs: bool, damage_update_main: bool) -> Vec<u8> {
    let big: Vec<u8> = (0..300_000u32).map(|i| (i / 1000) as u8).collect();
    let dirs = vec![
        Dir { name: "", kids: vec![Child::D(1), Child::D(2)] }, // 0 base root
        Dir { name: "exefs", kids: vec![Child::F(0), Child::F(1)] }, // 1
        Dir { name: "romfs", kids: vec![Child::D(3), Child::F(3)] }, // 2
        Dir { name: "Data", kids: vec![Child::F(2)] },          // 3
        Dir { name: "", kids: vec![Child::D(5), Child::D(6)] }, // 4 update root
        Dir { name: "exefs", kids: vec![Child::F(4), Child::F(5), Child::F(6)] }, // 5
        Dir { name: "romfs", kids: vec![Child::D(7)] },         // 6
        Dir { name: "Data", kids: vec![Child::F(7), Child::D(8)] }, // 7
        Dir { name: "Sub", kids: vec![Child::F(8), Child::F(9)] }, // 8
    ];
    let mut upd_main = file("main", b"update main code", true);
    upd_main.bad_sha = damage_update_main;
    let files = vec![
        file("main", b"base main code", false),      // 0
        file("main.npdm", &npdm(PROGRAM_ID), false), // 1
        file("a.bin", b"base a", false),             // 2
        file("top.txt", b"top", false),              // 3
        upd_main,                                    // 4
        file("main.npdm", &npdm(PROGRAM_ID), true),  // 5: zstd, as in Pokopia
        file(".hidden", b"x", false),                // 6
        file("a.bin", &big, true),                   // 7
        file("new.bin", b"new", false),              // 8
        file("empty", b"", false),                   // 9
    ];
    let pkgs = vec![
        Pkg {
            tid: PROGRAM_ID,
            root: 0,
            exefs: 1,
            romfs: 2,
            version: 0,
            kind: 0,
            meta: vec![(2, b"base nacp".to_vec())],
        },
        Pkg {
            tid: PROGRAM_ID | 0x800,
            root: 4,
            exefs: 5,
            romfs: if update_romfs { 6 } else { NO_DIR },
            version: 65536,
            kind: 1,
            meta: vec![(2, b"update nacp".to_vec()), (3, b"icon".to_vec())],
        },
    ];
    build_nup(&pkgs, &dirs, &files)
}

fn unpack(nup: Vec<u8>) -> (MemFs, Result<(), kanso_unpack::UnpackError>, UnpackProgress) {
    let fs = MemFs::new();
    fs.write_file("/games/switch2/Poke/game.nup", &nup);
    let mut prog = UnpackProgress::default();
    let cancel = CancelToken::new();
    let r = run_nup_unpack(
        "/games/switch2/Poke/game.nup",
        "/games/switch2/Pokopia",
        "",
        &fs,
        &TestZstdCodec,
        &mut prog,
        &cancel,
    );
    (fs, r, prog)
}

#[test]
fn unpacks_the_newest_update_with_its_own_romfs() {
    let (fs, r, prog) = unpack(sample(true, false));
    r.expect("NUP unpack must succeed");
    assert_eq!(prog.state, UnpackState::Done);
    assert_eq!(prog.bytes_done, prog.bytes_total);
    let out = "/games/switch2/Pokopia";
    assert_eq!(fs.read_file(&format!("{out}/exefs/main")).unwrap(), b"update main code");
    assert_eq!(fs.read_file(&format!("{out}/exefs/main.npdm")).unwrap(), npdm(PROGRAM_ID));
    assert!(fs.read_file(&format!("{out}/exefs/.hidden")).is_none());
    assert_eq!(fs.read_file(&format!("{out}/control.nacp")).unwrap(), b"update nacp");
    assert_eq!(fs.read_file(&format!("{out}/icon.jpg")).unwrap(), b"icon");
    let info = String::from_utf8(fs.read_file(&format!("{out}/info.txt")).unwrap()).unwrap();
    assert!(info.contains("title_id=0400a3a01ee4c000\n"), "{info}");
    assert!(info.contains("kind=2\n"), "{info}");

    let img = fs.read_file(&format!("{out}/romfs.bin")).unwrap();
    let big: Vec<u8> = (0..300_000u32).map(|i| (i / 1000) as u8).collect();
    assert_eq!(romfs_lookup_hashed(&img, "Data/a.bin").unwrap(), big);
    assert_eq!(romfs_lookup_hashed(&img, "Data/Sub/new.bin").unwrap(), b"new");
    assert_eq!(romfs_lookup_hashed(&img, "Data/Sub/empty").unwrap(), b"");
    assert!(romfs_lookup_hashed(&img, "top.txt").is_none(), "the update's RomFS is whole: no base files");
    assert_eq!(romfs_list_root(&img), (vec![String::from("Data")], Vec::new()));
}

#[test]
fn an_update_without_romfs_takes_the_base_games() {
    let (fs, r, _) = unpack(sample(false, false));
    r.expect("NUP unpack must succeed");
    let img = fs.read_file("/games/switch2/Pokopia/romfs.bin").unwrap();
    assert_eq!(romfs_lookup_hashed(&img, "Data/a.bin").unwrap(), b"base a");
    assert_eq!(romfs_lookup_hashed(&img, "top.txt").unwrap(), b"top");
    assert_eq!(romfs_list_root(&img), (vec![String::from("Data")], vec![String::from("top.txt")]));
    assert_eq!(fs.read_file("/games/switch2/Pokopia/exefs/main").unwrap(), b"update main code");
}

#[test]
fn a_damaged_file_fails_and_leaves_no_output_but_the_container() {
    let (fs, r, prog) = unpack(sample(true, true));
    assert!(r.is_err());
    assert_eq!(prog.state, UnpackState::Failed);
    assert!(prog.error.contains("SHA-256"), "{}", prog.error);
    let paths = fs.all_paths();
    assert!(paths.iter().all(|p| !p.starts_with("/games/switch2/Pokopia/")), "{paths:?}");
    assert!(fs.read_file("/games/switch2/Poke/game.nup").is_some());
    // The empty game folder goes too (a cancelled TOTK unpack left one, 2026-12-09).
    assert!(!fs.is_dir("/games/switch2/Pokopia"));
}

#[test]
fn a_damaged_table_of_contents_is_refused() {
    let mut nup = sample(true, false);
    nup[0x80 + 0x31] ^= 0xFF;
    let (_, r, prog) = unpack(nup);
    assert!(r.is_err());
    assert!(prog.error.contains("table of contents"), "{}", prog.error);
}

#[test]
fn a_failed_unpack_keeps_a_game_folder_with_other_files_of_the_user() {
    let fs = MemFs::new();
    fs.write_file("/games/switch2/Poke/game.nup", &sample(true, true));
    fs.write_file("/games/switch2/Pokopia/notes.txt", b"mine");
    let mut prog = UnpackProgress::default();
    let r = run_nup_unpack(
        "/games/switch2/Poke/game.nup",
        "/games/switch2/Pokopia",
        "",
        &fs,
        &TestZstdCodec,
        &mut prog,
        &CancelToken::new(),
    );
    assert!(r.is_err());
    assert_eq!(fs.read_file("/games/switch2/Pokopia/notes.txt").unwrap(), b"mine");
    assert!(fs.read_file("/games/switch2/Pokopia/romfs.bin").is_none());
}

/// A sink with a clock that goes on one second each time it is read, keeping the timing lines.
#[derive(Default)]
struct TimedSink {
    prog: UnpackProgress,
    clock: std::cell::Cell<u64>,
    lines: Vec<String>,
}

impl kanso_unpack::ProgressSink for TimedSink {
    fn on_progress(&mut self, progress: &UnpackProgress) {
        self.prog = progress.clone();
    }
    fn now_us(&self) -> u64 {
        let t = self.clock.get() + 1_000_000;
        self.clock.set(t);
        t
    }
    fn note(&mut self, line: &str) {
        self.lines.push(String::from(line));
    }
}

#[test]
fn the_unpack_writes_timing_lines_for_each_step() {
    let fs = MemFs::new();
    fs.write_file("/games/switch2/Poke/game.nup", &sample(true, false));
    let mut sink = TimedSink::default();
    let r = run_nup_unpack(
        "/games/switch2/Poke/game.nup",
        "/games/switch2/Pokopia",
        "",
        &fs,
        &TestZstdCodec,
        &mut sink,
        &CancelToken::new(),
    );
    r.expect("NUP unpack must succeed");
    let lines = &sink.lines;
    assert!(lines.first().is_some_and(|l| l.starts_with("[nup] start /games/switch2/Poke/game.nup")), "{lines:?}");
    assert_eq!(lines.last().map(String::as_str), Some("[nup] done"));
    let timing: Vec<&String> = lines.iter().filter(|l| l.contains(" MiB/s ")).collect();
    assert!(!timing.is_empty(), "{lines:?}");
    for word in ["files=", "read=", "zstd=", "sha=", "write=", "progress=", "phase="] {
        assert!(timing.iter().all(|l| l.contains(word)), "{word} missing: {timing:?}");
    }
    // The clock went on, so the steps have time.
    assert!(timing.last().is_some_and(|l| !l.contains("read=0.0s")), "{timing:?}");
}

#[derive(Default)]
struct IoCounters {
    nup_reads: usize,
    nup_seeks: usize,
    romfs_writes: usize,
    create_dstream_calls: usize,
}

struct CountingFs {
    inner: MemFs,
    counts: std::sync::Arc<std::sync::Mutex<IoCounters>>,
}

enum FileKind {
    Nup,
    Romfs,
    Other,
}

struct CountingFile {
    inner: common::mem_fs::MemFile,
    kind: FileKind,
    counts: std::sync::Arc<std::sync::Mutex<IoCounters>>,
}

impl kanso_unpack::UnpackFile for CountingFile {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, kanso_unpack::UnpackError> {
        if matches!(self.kind, FileKind::Nup) {
            self.counts.lock().unwrap().nup_reads += 1;
        }
        self.inner.read(buf)
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize, kanso_unpack::UnpackError> {
        if matches!(self.kind, FileKind::Romfs) {
            self.counts.lock().unwrap().romfs_writes += 1;
        }
        self.inner.write(buf)
    }
    fn seek(&mut self, pos: u64) -> Result<(), kanso_unpack::UnpackError> {
        if matches!(self.kind, FileKind::Nup) {
            self.counts.lock().unwrap().nup_seeks += 1;
        }
        self.inner.seek(pos)
    }
    fn size(&mut self) -> Result<u64, kanso_unpack::UnpackError> {
        self.inner.size()
    }
    fn flush(&mut self) -> Result<(), kanso_unpack::UnpackError> {
        self.inner.flush()
    }
}

impl kanso_unpack::UnpackFs for CountingFs {
    type File = CountingFile;

    fn open(&self, path: &str, mode: kanso_unpack::OpenMode) -> Result<Self::File, kanso_unpack::UnpackError> {
        let kind = if path.ends_with(".nup") {
            FileKind::Nup
        } else if path.ends_with("romfs.bin") {
            FileKind::Romfs
        } else {
            FileKind::Other
        };
        Ok(CountingFile { inner: self.inner.open(path, mode)?, kind, counts: std::sync::Arc::clone(&self.counts) })
    }
    fn exists(&self, path: &str) -> bool {
        self.inner.exists(path)
    }
    fn create_dir_all(&self, path: &str) -> Result<(), kanso_unpack::UnpackError> {
        self.inner.create_dir_all(path)
    }
    fn remove_file(&self, path: &str) -> Result<(), kanso_unpack::UnpackError> {
        self.inner.remove_file(path)
    }
    fn remove_dir_all(&self, path: &str) -> Result<(), kanso_unpack::UnpackError> {
        self.inner.remove_dir_all(path)
    }
    fn read_dir(&self, path: &str) -> Result<Vec<kanso_unpack::DirEntry>, kanso_unpack::UnpackError> {
        self.inner.read_dir(path)
    }
}

struct CountingZstd {
    counts: std::sync::Arc<std::sync::Mutex<IoCounters>>,
}

impl kanso_unpack::ZstdCodec for CountingZstd {
    type Stream = <TestZstdCodec as kanso_unpack::ZstdCodec>::Stream;

    fn decompress_into(&self, src: &[u8], dst: &mut [u8]) -> Result<usize, kanso_unpack::UnpackError> {
        TestZstdCodec.decompress_into(src, dst)
    }
    fn create_dstream(&self) -> Result<Self::Stream, kanso_unpack::UnpackError> {
        self.counts.lock().unwrap().create_dstream_calls += 1;
        TestZstdCodec.create_dstream()
    }
}

#[test]
fn unpacks_many_small_and_multimeg_files_with_buffered_io_and_reused_zstd() {
    let small_count = 210usize;
    let mut files = vec![file("main", b"main code", true), file("main.npdm", &npdm(PROGRAM_ID), true)];
    let mut expected_small: Vec<(String, Vec<u8>)> = Vec::new();
    for i in 0..small_count {
        let payload: Vec<u8> = (0..(128 + (i % 7) * 64)).map(|j| ((i * 13 + j) & 0xff) as u8).collect();
        let name: &'static str = Box::leak(format!("f_{i:03}.bin").into_boxed_str());
        let folder = ["DirA", "DirB", "DirC"][i % 3];
        expected_small.push((format!("{folder}/{name}"), payload.clone()));
        files.push(File { name, data: payload, zstd: i % 2 == 0, bad_sha: false });
    }
    let big_payload: Vec<u8> = (0..2_621_440u32).map(|i| (i / 4096) as u8).collect();
    files.push(File { name: "huge.bin", data: big_payload.clone(), zstd: true, bad_sha: false });

    // Place files in folders in reversed container-offset order to exercise offset sorting.
    let mut dir_a_kids = Vec::new();
    let mut dir_b_kids = Vec::new();
    let mut dir_c_kids = Vec::new();
    for i in (0..small_count).rev() {
        let f_idx = 2 + i;
        match i % 3 {
            0 => dir_a_kids.push(Child::F(f_idx)),
            1 => dir_b_kids.push(Child::F(f_idx)),
            _ => dir_c_kids.push(Child::F(f_idx)),
        }
    }
    let huge_idx = 2 + small_count;
    let dirs = vec![
        Dir { name: "", kids: vec![Child::D(1), Child::D(2)] },
        Dir { name: "exefs", kids: vec![Child::F(0), Child::F(1)] },
        Dir { name: "romfs", kids: vec![Child::D(5), Child::D(4), Child::D(3), Child::F(huge_idx)] },
        Dir { name: "DirA", kids: dir_a_kids },
        Dir { name: "DirB", kids: dir_b_kids },
        Dir { name: "DirC", kids: dir_c_kids },
    ];
    let pkgs = vec![Pkg {
        tid: PROGRAM_ID,
        root: 0,
        exefs: 1,
        romfs: 2,
        version: 0,
        kind: 0,
        meta: vec![(2, b"nacp".to_vec())],
    }];
    let nup = build_nup(&pkgs, &dirs, &files);

    let mem = MemFs::new();
    mem.write_file("/games/switch2/Totk/game.nup", &nup);
    let counts = std::sync::Arc::new(std::sync::Mutex::new(IoCounters::default()));
    let cfs = CountingFs { inner: mem.clone(), counts: std::sync::Arc::clone(&counts) };
    let czstd = CountingZstd { counts: std::sync::Arc::clone(&counts) };
    let mut prog = UnpackProgress::default();
    let r = run_nup_unpack(
        "/games/switch2/Totk/game.nup",
        "/games/switch2/Totk [Unpacked]",
        "",
        &cfs,
        &czstd,
        &mut prog,
        &CancelToken::new(),
    );
    r.expect("NUP unpack must succeed");
    assert_eq!(prog.state, UnpackState::Done);
    assert_eq!(prog.bytes_done, prog.bytes_total);

    let c = counts.lock().unwrap();
    assert_eq!(c.create_dstream_calls, 1, "must reuse a single ZSTD_DStream across all zstd files");
    assert!(c.romfs_writes <= 6, "expected buffered romfs writes <= 6, got {}", c.romfs_writes);
    assert!(c.nup_reads <= 6, "expected buffered nup reads <= 6, got {}", c.nup_reads);
    assert!(c.nup_seeks <= 6, "expected few nup seeks <= 6, got {}", c.nup_seeks);

    let img = mem.read_file("/games/switch2/Totk [Unpacked]/romfs.bin").unwrap();
    assert_eq!(romfs_lookup_hashed(&img, "huge.bin").unwrap(), big_payload);
    for (path, expected) in &expected_small {
        assert_eq!(romfs_lookup_hashed(&img, path).unwrap(), *expected, "mismatch for {path}");
    }
    assert_eq!(
        romfs_list_root(&img),
        (vec![String::from("DirA"), String::from("DirB"), String::from("DirC")], vec![String::from("huge.bin")])
    );
}

/// The base game with two add-on packages of its family (index 1 in two versions, index 2) and one add-on of an
/// other game. The add-on IDs keep the Switch 1 top byte, as Super Mario Bros. Wonder's do.
fn sample_with_add_ons() -> Vec<u8> {
    let dirs = vec![
        Dir { name: "", kids: vec![Child::D(1), Child::D(2)] }, // 0 base root
        Dir { name: "exefs", kids: vec![Child::F(0), Child::F(1)] }, // 1
        Dir { name: "romfs", kids: vec![Child::F(2)] },         // 2
        Dir { name: "", kids: vec![Child::D(4)] },              // 3 add-on 1, version 0
        Dir { name: "romfs", kids: vec![Child::F(3)] },         // 4
        Dir { name: "", kids: vec![Child::D(6)] },              // 5 add-on 1, version 65536
        Dir { name: "romfs", kids: vec![Child::D(7)] },         // 6
        Dir { name: "Stage", kids: vec![Child::F(4), Child::F(5)] }, // 7
        Dir { name: "", kids: vec![Child::D(9)] },              // 8 add-on 2
        Dir { name: "romfs", kids: vec![Child::F(6)] },         // 9
        Dir { name: "", kids: vec![Child::D(11)] },             // 10 add-on of another game
        Dir { name: "romfs", kids: vec![Child::F(7)] },         // 11
    ];
    let files = vec![
        file("main", b"base main code", false),      // 0
        file("main.npdm", &npdm(PROGRAM_ID), false), // 1
        file("top.txt", b"top", false),              // 2
        file("old.bin", b"old", false),              // 3
        file("w1.bin", b"world one", true),          // 4
        file("w2.bin", b"world two", false),         // 5
        file("two.bin", b"two", false),              // 6
        file("other.bin", b"other", false),          // 7
    ];
    let aoc = |tid: u64, root: u32, romfs: u32, version: u32| Pkg {
        tid,
        root,
        exefs: NO_DIR,
        romfs,
        version,
        kind: 2,
        meta: Vec::new(),
    };
    let family_aoc = (PROGRAM_ID & 0x00FF_FFFF_FFFF_F000) + 0x1000 | 0x0100_0000_0000_0000;
    let pkgs = vec![
        Pkg { tid: PROGRAM_ID, root: 0, exefs: 1, romfs: 2, version: 0, kind: 0, meta: vec![(2, b"nacp".to_vec())] },
        aoc(family_aoc | 1, 3, 4, 0),
        aoc(family_aoc | 1, 5, 6, 65536),
        aoc(family_aoc | 2, 8, 9, 0),
        aoc((family_aoc + 0x2000) | 1, 10, 11, 0),
    ];
    build_nup(&pkgs, &dirs, &files)
}

#[test]
fn add_on_content_of_the_game_is_unpacked_into_one_romfs_each() {
    let (fs, r, prog) = unpack(sample_with_add_ons());
    r.expect("NUP unpack must succeed");
    assert_eq!(prog.bytes_done, prog.bytes_total);
    let out = "/games/switch2/Pokopia";
    let base = fs.read_file(&format!("{out}/romfs.bin")).unwrap();
    assert_eq!(romfs_lookup_hashed(&base, "top.txt").unwrap(), b"top");
    assert!(romfs_lookup_hashed(&base, "Stage/w1.bin").is_none(), "add-on files stay out of the game's RomFS");

    let one = fs.read_file(&format!("{out}/aoc/0001.romfs")).unwrap();
    assert_eq!(romfs_lookup_hashed(&one, "Stage/w1.bin").unwrap(), b"world one");
    assert_eq!(romfs_lookup_hashed(&one, "Stage/w2.bin").unwrap(), b"world two");
    assert!(romfs_lookup_hashed(&one, "old.bin").is_none(), "the newer version of an add-on wins");
    let two = fs.read_file(&format!("{out}/aoc/0002.romfs")).unwrap();
    assert_eq!(romfs_lookup_hashed(&two, "two.bin").unwrap(), b"two");
    assert!(fs.read_file(&format!("{out}/aoc/0003.romfs")).is_none());
    let info = String::from_utf8(fs.read_file(&format!("{out}/info.txt")).unwrap()).unwrap();
    assert!(info.contains("aoc=1,2\n"), "{info}");
}

#[test]
fn a_game_without_add_on_content_gets_no_aoc_folder() {
    let (fs, r, _) = unpack(sample(true, false));
    r.expect("NUP unpack must succeed");
    assert!(fs.read_file("/games/switch2/Pokopia/aoc/0001.romfs").is_none());
    let info = String::from_utf8(fs.read_file("/games/switch2/Pokopia/info.txt").unwrap()).unwrap();
    assert!(!info.contains("aoc="), "{info}");
}
