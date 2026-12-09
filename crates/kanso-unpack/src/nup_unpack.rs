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
use crate::nup_io::{BufIn, BufOut, IO_BUF};
use crate::romfs_build::{RomFsLayout, TreeDir, TreeFile};
use crate::sha256::Sha256;
use crate::traits::{write_all, OpenMode, UnpackFile, UnpackFs, ZstdCodec, ZstdDStream};

const DECOMP_BUF: usize = 1024 * 1024;
const MAX_DEPTH: usize = 64;
const PROG_EVERY_BYTES: u64 = 1024 * 1024;
const PROG_EVERY_FILES: u64 = 64;
const PROG_EVERY_US: u64 = 100_000;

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
    last_prog_bytes: u64,
    files_since_prog: u64,
    last_prog_us: u64,
}

struct JobState<'a, P: ProgressSink> {
    progress: &'a mut P,
    prog: &'a mut UnpackProgress,
    cancel: &'a CancelToken,
    t: Timing,
}

/// State of one unpack: the container, the reused decompressor, the buffers and the progress.
struct Job<'a, F: UnpackFs, Z: ZstdCodec, P: ProgressSink> {
    nup: Nup,
    src: BufIn<F::File>,
    zstd: &'a Z,
    dstream: Option<Z::Stream>,
    outbuf: Vec<u8>,
    state: JobState<'a, P>,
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

impl<P: ProgressSink> JobState<'_, P> {
    fn tick(&mut self, n: u64) -> Result<(), UnpackError> {
        if self.cancel.is_cancelled() {
            return Err(UnpackError::Cancelled);
        }
        self.prog.bytes_done = self.prog.bytes_done.saturating_add(n);
        let bytes_delta = self.prog.bytes_done.saturating_sub(self.t.last_prog_bytes);
        if bytes_delta >= PROG_EVERY_BYTES || self.t.files_since_prog >= PROG_EVERY_FILES {
            let t0 = self.progress.now_us();
            if t0 == 0 || bytes_delta >= PROG_EVERY_BYTES || t0.saturating_sub(self.t.last_prog_us) >= PROG_EVERY_US {
                self.progress.on_progress(self.prog);
                let t1 = self.progress.now_us();
                self.t.progress += t1.saturating_sub(t0);
                self.t.last_prog_bytes = self.prog.bytes_done;
                self.t.files_since_prog = 0;
                self.t.last_prog_us = t1;
                if t1 != 0 && t1.saturating_sub(self.t.last_note) >= NOTE_EVERY_US {
                    self.note();
                }
            }
        }
        Ok(())
    }

    fn flush_progress(&mut self) {
        let t0 = self.progress.now_us();
        self.progress.on_progress(self.prog);
        let t1 = self.progress.now_us();
        self.t.progress += t1.saturating_sub(t0);
        self.t.last_prog_bytes = self.prog.bytes_done;
        self.t.files_since_prog = 0;
        self.t.last_prog_us = t1;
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
}

impl<F: UnpackFs, Z: ZstdCodec, P: ProgressSink> Job<'_, F, Z, P> {
    /// Writes the RomFS image `layout` to `path`: header, each file's data at its offset, then the tables.
    fn write_romfs(&mut self, fs: &F, path: &str, layout: &RomFsLayout, wbuf: &mut Vec<u8>) -> Result<(), UnpackError> {
        let rom = fs.open(path, OpenMode::WriteTruncate)?;
        let mut out_rom = BufOut::new(rom, wbuf, IO_BUF);
        out_rom.write_slice(&layout.header, self.state.progress, &mut self.state.t.write)?;
        let mut pos = layout.header.len() as u64;
        for placed in &layout.files {
            out_rom.write_zeros(placed.offset.saturating_sub(pos), self.state.progress, &mut self.state.t.write)?;
            self.copy_file(placed.source, &mut out_rom)?;
            pos = placed.offset + placed.size;
        }
        out_rom.write_zeros(layout.tables_offset.saturating_sub(pos), self.state.progress, &mut self.state.t.write)?;
        out_rom.write_slice(&layout.tables, self.state.progress, &mut self.state.t.write)?;
        out_rom.finish(self.state.progress, &mut self.state.t.write)?;
        self.state.flush_progress();
        self.state.note();
        Ok(())
    }

    /// Writes container file `i` to `out` (decompressed), checking its size and SHA-256.
    fn copy_file<W: UnpackFile>(&mut self, i: usize, out: &mut BufOut<'_, W>) -> Result<(), UnpackError> {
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
                let n = usize::try_from((f.size - at).min(IO_BUF as u64))
                    .map_err(|_| UnpackError::Overflow("NUP chunk"))?;
                let chunk = self.src.slice_at(f.off + at, n, self.state.progress, &mut self.state.t.read)?;
                let t0 = self.state.progress.now_us();
                sha.update(chunk);
                self.state.t.sha += self.state.progress.now_us().saturating_sub(t0);
                out.write_slice(chunk, self.state.progress, &mut self.state.t.write)?;
                at += n as u64;
                written = at;
                self.state.tick(n as u64)?;
            }
        } else if f.size > 0 {
            let t0 = self.state.progress.now_us();
            if let Some(ds) = self.dstream.as_mut() {
                ds.reset()?;
            } else {
                self.dstream = Some(self.zstd.create_dstream()?);
            }
            self.state.t.zstd += self.state.progress.now_us().saturating_sub(t0);
            let mut fed = 0u64;
            let mut done_frame = false;
            while !done_frame && fed < f.stored {
                let n = usize::try_from((f.stored - fed).min(IO_BUF as u64))
                    .map_err(|_| UnpackError::Overflow("NUP chunk"))?;
                let input = self.src.slice_at(f.off + fed, n, self.state.progress, &mut self.state.t.read)?;
                fed += n as u64;
                let mut in_pos = 0usize;
                let ds =
                    self.dstream.as_mut().ok_or_else(|| UnpackError::Zstd(String::from("Missing ZSTD_DStream")))?;
                loop {
                    let prev_in = in_pos;
                    let mut out_pos = 0usize;
                    let t0 = self.state.progress.now_us();
                    let frame_done = ds.decompress_step(input, &mut in_pos, &mut self.outbuf, &mut out_pos)?;
                    self.state.t.zstd += self.state.progress.now_us().saturating_sub(t0);
                    if out_pos > 0 {
                        let produced = self.outbuf.get(..out_pos).ok_or(UnpackError::Overflow("zstd output"))?;
                        written += out_pos as u64;
                        if written > f.size {
                            done_frame = true;
                            break;
                        }
                        let t0 = self.state.progress.now_us();
                        sha.update(produced);
                        self.state.t.sha += self.state.progress.now_us().saturating_sub(t0);
                        out.write_slice(produced, self.state.progress, &mut self.state.t.write)?;
                        self.state.tick(out_pos as u64)?;
                    }
                    if frame_done {
                        done_frame = true;
                        break;
                    }
                    if (in_pos == input.len() && out_pos < self.outbuf.len()) || (out_pos == 0 && in_pos == prev_in) {
                        break;
                    }
                }
            }
        }
        if written != f.size || sha.finish() != f.sha {
            return Err(UnpackError::InvalidFormat(format!(
                "{} does not match its size or SHA-256 (damaged file)",
                String::from_utf8_lossy(&f.name)
            )));
        }
        self.state.t.files += 1;
        self.state.t.files_since_prog += 1;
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
            dirs.get_mut(at).ok_or(UnpackError::Overflow("RomFS folder"))?.dirs.push(child);
            let idx = u32::try_from(i).map_err(|_| UnpackError::Overflow("NUP folder index"))?;
            add_tree(nup, idx, dirs, files, child, depth + 1)?;
        } else {
            let size = nup.files.get(i).map_or(0, |f| f.size);
            let fi = files.len();
            files.push(TreeFile { name, size, source: i });
            dirs.get_mut(at).ok_or(UnpackError::Overflow("RomFS folder"))?.files.push(fi);
        }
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
    let layout =
        RomFsLayout::build_with_data_order(&dirs, &files, |src_idx| nup.files.get(src_idx).map_or(0, |f| f.off))?;
    let mut add_ons: Vec<(u32, RomFsLayout)> = Vec::new();
    for (index, dir) in nup.add_ons(choice.base_title_id) {
        let mut a_dirs = vec![TreeDir::default()];
        let mut a_files = Vec::new();
        add_tree(&nup, dir, &mut a_dirs, &mut a_files, 0, 0)?;
        let a_layout = RomFsLayout::build_with_data_order(&a_dirs, &a_files, |src_idx| {
            nup.files.get(src_idx).map_or(0, |f| f.off)
        })?;
        add_ons.push((index, a_layout));
    }
    let meta = nup.meta(&mut src, choice.package)?;

    prog.bytes_total = exefs
        .iter()
        .map(|(_, i)| nup.files.get(*i).map_or(0, |f| f.size))
        .sum::<u64>()
        .saturating_add(layout.files.iter().map(|p| p.size).sum::<u64>())
        .saturating_add(add_ons.iter().flat_map(|(_, l)| l.files.iter()).map(|p| p.size).sum::<u64>());
    prog.bytes_done = 0;
    fs.create_dir_all(out)?;
    let exefs_dir = join_path(out, "exefs");
    let _ = fs.remove_dir_all(&exefs_dir);
    fs.create_dir_all(&exefs_dir)?;

    let mut job: Job<'_, F, Z, P> = Job {
        nup,
        src: BufIn::new(src),
        zstd,
        dstream: None,
        outbuf: vec![0u8; DECOMP_BUF],
        state: JobState { progress, prog, cancel, t: Timing::default() },
    };
    let start = job.state.progress.now_us();
    job.state.t.start = start;
    job.state.t.last_note = start;
    job.state.t.last_prog_us = start;
    job.state.prog.phase = String::from("Extracting ExeFS");
    job.state.progress.on_progress(job.state.prog);
    let mut wbuf = Vec::with_capacity(IO_BUF);
    for (name, i) in &exefs {
        let path = join_path(&exefs_dir, &String::from_utf8_lossy(name));
        let wf = fs.open(&path, OpenMode::WriteTruncate)?;
        let mut out_w = BufOut::new(wf, &mut wbuf, IO_BUF);
        job.copy_file(*i, &mut out_w)?;
        out_w.finish(job.state.progress, &mut job.state.t.write)?;
    }
    job.state.flush_progress();

    job.state.prog.phase = String::from("Extracting RomFS");
    job.state.progress.on_progress(job.state.prog);
    job.write_romfs(fs, &join_path(out, "romfs.bin"), &layout, &mut wbuf)?;

    // Add-on content: one RomFS image each, `aoc/<index>.romfs` (index in four decimal digits).
    let aoc_dir = join_path(out, "aoc");
    let _ = fs.remove_dir_all(&aoc_dir);
    if !add_ons.is_empty() {
        fs.create_dir_all(&aoc_dir)?;
    }
    for (index, aoc_layout) in &add_ons {
        job.state.prog.phase = format!("Extracting add-on content {index}");
        job.state.progress.on_progress(job.state.prog);
        job.write_romfs(fs, &join_path(&aoc_dir, &format!("{index:04}.romfs")), aoc_layout, &mut wbuf)?;
    }

    let progress = job.state.progress;
    let prog = job.state.prog;
    prog.phase = String::from("Extracting metadata");
    progress.on_progress(prog);
    for (name, t) in [("control.nacp", T_NACP), ("icon.jpg", T_ICON)] {
        match meta.get(&t).filter(|d| !d.is_empty()) {
            Some(data) => write_small(fs, &join_path(out, name), data)?,
            None => {
                let _ = fs.remove_file(&join_path(out, name));
            }
        }
    }
    let mut info = format!("title_id={:016x}\nkind=2\nsource=nup\nnup_version={}\n", choice.program_id, choice.version);
    if !add_ons.is_empty() {
        let list: Vec<String> = add_ons.iter().map(|(i, _)| format!("{i}")).collect();
        info.push_str(&format!("aoc={}\n", list.join(",")));
    }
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
