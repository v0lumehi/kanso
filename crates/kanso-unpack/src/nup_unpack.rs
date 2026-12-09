//! Unpacks a `.nup` container into a game folder the Kanso loader starts directly: `exefs/<module>`,
//! `romfs.bin` (a Nintendo RomFS image built from the container's tree), `control.nacp`, `icon.jpg` and
//! `info.txt`. Every file is streamed (zstd frames decompressed on the fly) and checked against its size and
//! SHA-256 while it is written.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::{CancelToken, ProgressSink, UnpackError, UnpackProgress, UnpackState};
use crate::keystore::{join_path, make_sd_path};
use crate::nup::{Nup, NO_DIR, T_ICON, T_NACP};
use crate::romfs_build::{RomFsLayout, TreeDir, TreeFile};
use crate::sha256::Sha256;
use crate::traits::{write_all, OpenMode, UnpackFile, UnpackFs, ZstdCodec, ZstdDStream};

const CHUNK: usize = 1024 * 1024;
const MAX_DEPTH: usize = 64;

/// State of one unpack: the container, the decompressor, the buffers and the progress.
struct Job<'a, F: UnpackFs, Z: ZstdCodec, P: ProgressSink> {
    nup: Nup,
    src: F::File,
    zstd: &'a Z,
    progress: &'a mut P,
    prog: &'a mut UnpackProgress,
    cancel: &'a CancelToken,
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
    t: Timing,
}

/// Where the time of an unpack goes, in microseconds of [`ProgressSink::now_us`] (all 0 without a clock).
#[derive(Default)]
struct Timing {
    start: u64,
    read: u64,
    zstd: u64,
    sha: u64,
    write: u64,
    progress: u64,
    files: u64,
    last_note: u64,
    last_bytes: u64,
}

/// Microseconds as seconds with one decimal, for the timing lines.
fn secs(us: u64) -> String {
    format!("{}.{}s", us / 1_000_000, (us / 100_000) % 10)
}

/// MiB per second for `bytes` in `us` microseconds, with one decimal.
fn mib_per_s(bytes: u64, us: u64) -> String {
    let tenths = if us == 0 { 0 } else { bytes.saturating_mul(10_000_000) / us / (1024 * 1024) };
    format!("{}.{}", tenths / 10, tenths % 10)
}

/// The time between two timing lines.
const NOTE_EVERY_US: u64 = 5_000_000;

impl<F: UnpackFs, Z: ZstdCodec, P: ProgressSink> Job<'_, F, Z, P> {
    fn tick(&mut self, n: u64) -> Result<(), UnpackError> {
        if self.cancel.is_cancelled() {
            return Err(UnpackError::Cancelled);
        }
        self.prog.bytes_done = self.prog.bytes_done.saturating_add(n);
        let t0 = self.progress.now_us();
        self.progress.on_progress(self.prog);
        let t1 = self.progress.now_us();
        self.t.progress += t1.saturating_sub(t0);
        if t1 != 0 && t1.saturating_sub(self.t.last_note) >= NOTE_EVERY_US {
            self.note();
        }
        Ok(())
    }

    /// One timing line: total rate, rate since the last line, and the time in each step.
    fn note(&mut self) {
        let now = self.progress.now_us();
        let done = self.prog.bytes_done;
        let line = format!(
            "[nup] {} {}/{} MiB {} MiB/s (last {}: {} MiB/s) files={} read={} zstd={} sha={} write={} \
             progress={} phase={}",
            secs(now.saturating_sub(self.t.start)),
            done / (1024 * 1024),
            self.prog.bytes_total / (1024 * 1024),
            mib_per_s(done, now.saturating_sub(self.t.start)),
            secs(now.saturating_sub(self.t.last_note)),
            mib_per_s(done.saturating_sub(self.t.last_bytes), now.saturating_sub(self.t.last_note)),
            self.t.files,
            secs(self.t.read),
            secs(self.t.zstd),
            secs(self.t.sha),
            secs(self.t.write),
            secs(self.t.progress),
            self.prog.phase,
        );
        self.progress.note(&line);
        self.t.last_note = now;
        self.t.last_bytes = done;
    }

    fn read_src(&mut self, off: u64, len: usize) -> Result<(), UnpackError> {
        let t0 = self.progress.now_us();
        let r = self.read_src_untimed(off, len);
        self.t.read += self.progress.now_us().saturating_sub(t0);
        r
    }

    fn read_src_untimed(&mut self, off: u64, len: usize) -> Result<(), UnpackError> {
        self.src.seek(off)?;
        let mut done = 0usize;
        while done < len {
            let dst = self
                .inbuf
                .get_mut(done..len)
                .ok_or(UnpackError::Overflow("NUP read buffer"))?;
            let n = self.src.read(dst)?;
            if n == 0 {
                return Err(UnpackError::Io(format!("Unexpected end of the NUP at {}", off + done as u64)));
            }
            done += n;
        }
        Ok(())
    }

    /// Writes container file `i` to `out` (decompressed), checking its size and SHA-256.
    fn copy_file<W: UnpackFile>(&mut self, i: usize, out: &mut W) -> Result<(), UnpackError> {
        let f = self
            .nup
            .files
            .get(i)
            .cloned()
            .ok_or_else(|| UnpackError::InvalidFormat(String::from("NUP file index out of bounds")))?;
        let mut sha = Sha256::new();
        let mut written = 0u64;
        if f.size > 0 && !f.zstd {
            let mut at = 0u64;
            while at < f.size {
                let n = usize::try_from((f.size - at).min(CHUNK as u64))
                    .map_err(|_| UnpackError::Overflow("NUP chunk"))?;
                self.read_src(f.off + at, n)?;
                let chunk = self.inbuf.get(..n).ok_or(UnpackError::Overflow("NUP chunk"))?;
                let t0 = self.progress.now_us();
                sha.update(chunk);
                let t1 = self.progress.now_us();
                write_all(out, chunk)?;
                let t2 = self.progress.now_us();
                self.t.sha += t1.saturating_sub(t0);
                self.t.write += t2.saturating_sub(t1);
                at += n as u64;
                written = at;
                self.tick(n as u64)?;
            }
        } else if f.size > 0 {
            let t0 = self.progress.now_us();
            let mut ds = self.zstd.create_dstream()?;
            ds.reset()?;
            self.t.zstd += self.progress.now_us().saturating_sub(t0);
            let mut fed = 0u64;
            let (mut in_len, mut in_pos) = (0usize, 0usize);
            loop {
                if in_pos == in_len && fed < f.stored {
                    let n = usize::try_from((f.stored - fed).min(CHUNK as u64))
                        .map_err(|_| UnpackError::Overflow("NUP chunk"))?;
                    self.read_src(f.off + fed, n)?;
                    fed += n as u64;
                    in_len = n;
                    in_pos = 0;
                }
                let mut out_pos = 0usize;
                let input = self.inbuf.get(..in_len).ok_or(UnpackError::Overflow("NUP chunk"))?;
                let t0 = self.progress.now_us();
                let frame_done = ds.decompress_step(input, &mut in_pos, &mut self.outbuf, &mut out_pos)?;
                self.t.zstd += self.progress.now_us().saturating_sub(t0);
                let produced = self.outbuf.get(..out_pos).ok_or(UnpackError::Overflow("zstd output"))?;
                written += out_pos as u64;
                if written > f.size {
                    break;
                }
                let t0 = self.progress.now_us();
                sha.update(produced);
                let t1 = self.progress.now_us();
                write_all(out, produced)?;
                let t2 = self.progress.now_us();
                self.t.sha += t1.saturating_sub(t0);
                self.t.write += t2.saturating_sub(t1);
                self.tick(out_pos as u64)?;
                if frame_done {
                    break;
                }
                if out_pos == 0 && in_pos == in_len && fed >= f.stored {
                    break;
                }
            }
        }
        if written != f.size || sha.finish() != f.sha {
            return Err(UnpackError::InvalidFormat(format!(
                "{} does not match its size or SHA-256 (damaged file)",
                String::from_utf8_lossy(&f.name)
            )));
        }
        self.t.files += 1;
        Ok(())
    }
}

/// Adds folder `d` of the container (and everything under it) to the RomFS tree as `parent`'s child.
fn add_tree(
    nup: &Nup,
    d: u32,
    dirs: &mut Vec<TreeDir>,
    files: &mut Vec<TreeFile>,
    at: usize,
    depth: usize,
) -> Result<(), UnpackError> {
    if depth > MAX_DEPTH {
        return Err(UnpackError::InvalidFormat(String::from("NUP RomFS folders nest too deep")));
    }
    for (name, isdir, i) in nup.children(d) {
        if name.is_empty() || name.contains(&b'/') {
            return Err(UnpackError::InvalidFormat(String::from("NUP RomFS name is invalid")));
        }
        if isdir {
            let child = dirs.len();
            dirs.push(TreeDir { name, dirs: Vec::new(), files: Vec::new() });
            dirs.get_mut(at)
                .ok_or(UnpackError::Overflow("RomFS folder"))?
                .dirs
                .push(child);
            let idx = u32::try_from(i).map_err(|_| UnpackError::Overflow("NUP folder index"))?;
            add_tree(nup, idx, dirs, files, child, depth + 1)?;
        } else {
            let size = nup.files.get(i).map_or(0, |f| f.size);
            let fi = files.len();
            files.push(TreeFile { name, size, source: i });
            dirs.get_mut(at)
                .ok_or(UnpackError::Overflow("RomFS folder"))?
                .files
                .push(fi);
        }
    }
    Ok(())
}

fn write_zeros<W: UnpackFile>(out: &mut W, mut n: u64, zeros: &[u8]) -> Result<(), UnpackError> {
    while n > 0 {
        let k = n.min(zeros.len() as u64) as usize;
        write_all(out, zeros.get(..k).ok_or(UnpackError::Overflow("padding"))?)?;
        n -= k as u64;
    }
    Ok(())
}

fn write_small<F: UnpackFs>(fs: &F, path: &str, data: &[u8]) -> Result<(), UnpackError> {
    let mut wf = fs.open(path, OpenMode::WriteTruncate)?;
    write_all(&mut wf, data)?;
    wf.flush()
}

fn rollback<F: UnpackFs>(out: &str, fs: &F) {
    for name in ["info.txt", "romfs.bin", "control.nacp", "icon.jpg"] {
        let _ = fs.remove_file(&join_path(out, name));
    }
    let _ = fs.remove_dir_all(&join_path(out, "exefs"));
    // The game folder itself goes too when nothing else is in it (a cancelled TOTK unpack left an empty
    // "[Unpacked]" folder, 2026-12-09). A folder with other files of the user stays.
    if fs.read_dir(out).is_ok_and(|e| e.is_empty()) {
        let _ = fs.remove_dir_all(out);
    }
}

fn unpack_inner<F: UnpackFs, Z: ZstdCodec, P: ProgressSink>(
    nup_path: &str,
    out: &str,
    fs: &F,
    zstd: &Z,
    progress: &mut P,
    prog: &mut UnpackProgress,
    cancel: &CancelToken,
) -> Result<(), UnpackError> {
    let mut src = fs.open(nup_path, OpenMode::Read)?;
    prog.phase = String::from("Reading the NUP");
    progress.on_progress(prog);
    let nup = Nup::parse(&mut src)?;
    let choice = nup.pick(&mut src, zstd)?;
    let pkg = nup
        .packages
        .get(choice.package)
        .cloned()
        .ok_or_else(|| UnpackError::InvalidFormat(String::from("NUP package out of bounds")))?;

    let exefs: Vec<(Vec<u8>, usize)> = nup
        .children(pkg.exefs)
        .into_iter()
        .filter(|(n, isdir, _)| !isdir && !n.starts_with(b"."))
        .map(|(n, _, i)| (n, i))
        .collect();
    for (n, _) in &exefs {
        if n.is_empty() || n.contains(&b'/') || n.contains(&0) || core::str::from_utf8(n).is_err() {
            return Err(UnpackError::InvalidFormat(String::from("NUP ExeFS name is invalid")));
        }
    }
    let mut dirs = vec![TreeDir::default()];
    let mut files = Vec::new();
    if choice.romfs != NO_DIR {
        add_tree(&nup, choice.romfs, &mut dirs, &mut files, 0, 0)?;
    }
    let layout = RomFsLayout::build(&dirs, &files)?;
    let meta = nup.meta(&mut src, choice.package)?;

    prog.bytes_total = exefs
        .iter()
        .map(|(_, i)| nup.files.get(*i).map_or(0, |f| f.size))
        .sum::<u64>()
        .saturating_add(layout.files.iter().map(|p| p.size).sum::<u64>());
    prog.bytes_done = 0;
    fs.create_dir_all(out)?;
    let exefs_dir = join_path(out, "exefs");
    let _ = fs.remove_dir_all(&exefs_dir);
    fs.create_dir_all(&exefs_dir)?;

    let mut job: Job<'_, F, Z, P> = Job {
        nup,
        src,
        zstd,
        progress,
        prog,
        cancel,
        inbuf: vec![0u8; CHUNK],
        outbuf: vec![0u8; CHUNK],
        t: Timing::default(),
    };
    let start = job.progress.now_us();
    job.t.start = start;
    job.t.last_note = start;
    job.prog.phase = String::from("Extracting ExeFS");
    job.progress.on_progress(job.prog);
    for (name, i) in &exefs {
        let path = join_path(&exefs_dir, &String::from_utf8_lossy(name));
        let mut wf = fs.open(&path, OpenMode::WriteTruncate)?;
        job.copy_file(*i, &mut wf)?;
        wf.flush()?;
    }

    job.prog.phase = String::from("Extracting RomFS");
    job.progress.on_progress(job.prog);
    let zeros = vec![0u8; 0x1000];
    let mut rom = fs.open(&join_path(out, "romfs.bin"), OpenMode::WriteTruncate)?;
    write_all(&mut rom, &layout.header)?;
    let mut pos = layout.header.len() as u64;
    for placed in &layout.files {
        write_zeros(&mut rom, placed.offset.saturating_sub(pos), &zeros)?;
        job.copy_file(placed.source, &mut rom)?;
        pos = placed.offset + placed.size;
    }
    write_zeros(&mut rom, layout.tables_offset.saturating_sub(pos), &zeros)?;
    write_all(&mut rom, &layout.tables)?;
    rom.flush()?;
    job.note();

    job.prog.phase = String::from("Extracting metadata");
    job.progress.on_progress(job.prog);
    for (name, t) in [("control.nacp", T_NACP), ("icon.jpg", T_ICON)] {
        match meta.get(&t).filter(|d| !d.is_empty()) {
            Some(data) => write_small(fs, &join_path(out, name), data)?,
            None => {
                let _ = fs.remove_file(&join_path(out, name));
            }
        }
    }
    let info = format!(
        "title_id={:016x}\nkind=2\nsource=nup\nnup_version={}\n",
        choice.program_id, choice.version
    );
    write_small(fs, &join_path(out, "info.txt"), info.as_bytes())
}

/// Unpacks the `.nup` at `nup_path` into `out_dir` (see the module text). On failure or cancel the output is
/// removed again; the container itself is never changed.
pub fn run_nup_unpack<F: UnpackFs, Z: ZstdCodec, P: ProgressSink>(
    nup_path: &str,
    out_dir: &str,
    sd_prefix: &str,
    fs: &F,
    zstd: &Z,
    progress: &mut P,
    cancel: &CancelToken,
) -> Result<(), UnpackError> {
    let mut prog = UnpackProgress {
        state: UnpackState::Running,
        bytes_done: 0,
        bytes_total: 0,
        phase: String::from("Starting"),
        error: String::new(),
        out_dir: String::from(out_dir),
    };
    progress.on_progress(&prog);
    progress.note(&format!("[nup] start {nup_path} -> {out_dir}"));
    let real_src = make_sd_path(sd_prefix, nup_path);
    let real_out = make_sd_path(sd_prefix, out_dir);
    let result = if nup_path.is_empty() || out_dir.is_empty() {
        Err(UnpackError::InvalidInput("Missing package or output directory"))
    } else {
        unpack_inner(&real_src, &real_out, fs, zstd, progress, &mut prog, cancel)
    };
    match result {
        Ok(()) => {
            prog.state = UnpackState::Done;
            prog.phase = String::from("Complete");
            progress.on_progress(&prog);
            progress.note("[nup] done");
            Ok(())
        }
        Err(err) => {
            rollback(&real_out, fs);
            if matches!(err, UnpackError::Cancelled) || cancel.is_cancelled() {
                prog.state = UnpackState::Cancelled;
                prog.phase = String::from("Cancelled");
                progress.on_progress(&prog);
                progress.note("[nup] cancelled; the output was removed");
                Err(UnpackError::Cancelled)
            } else {
                prog.state = UnpackState::Failed;
                prog.error = format!("{err}");
                progress.on_progress(&prog);
                progress.note(&format!("[nup] failed: {err}; the output was removed"));
                Err(err)
            }
        }
    }
}
