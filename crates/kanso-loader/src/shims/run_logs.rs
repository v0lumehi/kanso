//! The folder for the files of one run: `sdmc:/kanso/logs/<title id>/`.
//!
//! The loader writes `loader.log`, `crash.log`, `run.result`, `frame.bmp` and `mesa.log`. Until it knows the title
//! id these go to `sdmc:/kanso/` as before. When `entry.rs` has read the title id from `main.npdm`, [`select`]:
//!
//! 1. moves the files of the title's last run into `<folder>/prev/` (only on the first start of a run: the restart
//!    of a Switch 1 title with `nso_mb=` is the same run);
//! 2. appends the lines that `sdmc:/kanso/loader.log` has so far to `<folder>/loader.log` and removes the file
//!    in `sdmc:/kanso/`;
//! 3. writes the title id to `sdmc:/kanso/logs/last.txt`, so a tool on the Mac finds the last run;
//! 4. from then on [`path`] gives `<folder>/<name>` for every file.
//!
//! So `sdmc:/kanso/loader.log` is there after a run only when the run ended before the loader knew the title id.
//!
//! [`path`] does not allocate and takes no lock: the crash report and the end of a test run call it.

use core::cell::UnsafeCell;
use core::ffi::{c_char, c_void};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::ffi_switch::{close, fsync, open, read, rename, unlink, write};
use crate::ffi_switch::{O_APPEND, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY};

/// The folder before the title id is known (and when it is 0).
pub const ROOT: &str = "sdmc:/kanso";
/// The folder that holds one folder per title id.
pub const LOGS: &str = "sdmc:/kanso/logs";
/// The file in [`LOGS`] that names the title of the last run.
pub const LAST: &str = "sdmc:/kanso/logs/last.txt";
/// The sub folder with the files of the run before.
pub const PREV: &str = "prev";

pub const LOADER_LOG: &str = "loader.log";
pub const CRASH_LOG: &str = "crash.log";
pub const RUN_RESULT: &str = "run.result";
pub const FRAME: &str = "frame.bmp";
pub const MESA_LOG: &str = "mesa.log";

/// The files of one run that [`select`] moves to `prev/` at the start of the next run.
pub const RUN_FILES: [&str; 5] = [LOADER_LOG, CRASH_LOG, RUN_RESULT, FRAME, MESA_LOG];

/// `sdmc:/kanso/logs/` + 16 hex digits.
const DIR_LEN: usize = LOGS.len() + 1 + 16;
/// Room for the folder, `/prev/` and the longest file name the loader uses (`frame_<n>.bmp`, `run.result.tmp`).
const PATH_CAP: usize = 96;

/// A NUL-terminated path in a fixed buffer.
pub struct RunPath {
    buf: [u8; PATH_CAP],
    len: usize,
}

impl RunPath {
    const fn empty() -> Self {
        Self {
            buf: [0; PATH_CAP],
            len: 0,
        }
    }

    fn push(&mut self, s: &str) {
        for &b in s.as_bytes() {
            if self.len + 1 >= PATH_CAP {
                break;
            }
            self.buf[self.len] = b;
            self.len += 1;
        }
        self.buf[self.len] = 0;
    }

    /// The path without the NUL.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    /// The path with the NUL, for the C file functions.
    pub fn as_bytes_with_nul(&self) -> &[u8] {
        &self.buf[..=self.len]
    }

    pub fn as_ptr(&self) -> *const c_char {
        self.buf.as_ptr().cast()
    }
}

/// `sdmc:/kanso/logs/<16 hex digits, lower case>`: the case `entry.rs` uses for `sdmc:/kanso/<title id>/`.
pub fn title_dir(title_id: u64) -> RunPath {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut p = RunPath::empty();
    p.push(LOGS);
    p.push("/");
    let mut hex = [0u8; 16];
    for (i, h) in hex.iter_mut().enumerate() {
        *h = HEX[((title_id >> (60 - 4 * i)) & 0xF) as usize];
    }
    p.push(core::str::from_utf8(&hex).unwrap_or("0000000000000000"));
    p
}

/// `<dir>/<name>`, or `sdmc:/kanso/<name>` without a folder.
pub fn join(dir: Option<&str>, name: &str) -> RunPath {
    let mut p = RunPath::empty();
    p.push(dir.unwrap_or(ROOT));
    p.push("/");
    p.push(name);
    p
}

/// The moves of [`select`] for `dir`: each file of the last run to `prev/`, in [`RUN_FILES`] order.
pub fn rotation(dir: &str) -> [(RunPath, RunPath); RUN_FILES.len()] {
    let mut prev = RunPath::empty();
    prev.push(dir);
    prev.push("/");
    prev.push(PREV);
    RUN_FILES.map(|name| (join(Some(dir), name), join(Some(prev.as_str()), name)))
}

/// The run folder, written once by [`select`] before `SET` is published.
struct RunDir {
    set: AtomicBool,
    dir: UnsafeCell<RunPath>,
}

// SAFETY: `dir` is written only by `select` on the main thread before any other thread starts and before `set` is
// stored with Release; readers read it only after an Acquire load of `set` saw `true`.
unsafe impl Sync for RunDir {}

static RUN_DIR: RunDir = RunDir {
    set: AtomicBool::new(false),
    dir: UnsafeCell::new(RunPath::empty()),
};

/// The run folder, once [`select`] chose it.
pub fn dir() -> Option<&'static str> {
    if !RUN_DIR.set.load(Ordering::Acquire) {
        return None;
    }
    // SAFETY: see `RunDir`.
    Some(unsafe { (*RUN_DIR.dir.get()).as_str() })
}

/// The path of file `name` of this run.
pub fn path(name: &str) -> RunPath {
    join(dir(), name)
}

/// Chooses the run folder for `title_id` (see the module text). `first_start` is false on the loader's own restart
/// (`nso_mb=` in the arguments): then the files of the last run stay where they are. Does nothing for title id 0.
///
/// # Safety
/// Main thread, once, after the title id is known and before another thread of the loader or the game starts.
pub unsafe fn select(title_id: u64, first_start: bool) {
    if title_id == 0 || RUN_DIR.set.load(Ordering::Acquire) {
        return;
    }
    let dir = title_dir(title_id);
    let prev = join(Some(dir.as_str()), PREV);
    super::core::ensure_dir_tree(prev.as_str().as_bytes());
    if first_start {
        for (from, to) in rotation(dir.as_str()) {
            // The SD card's rename does not replace a file.
            let _ = unlink(to.as_ptr());
            let _ = rename(from.as_ptr(), to.as_ptr());
        }
    }
    // Nothing writes the log on another thread yet; the next line opens the new file.
    super::core::close_log_fd_locked();
    let early = join(None, LOADER_LOG);
    let log = join(Some(dir.as_str()), LOADER_LOG);
    let moved = append_file(&early, &log);
    if moved {
        let _ = unlink(early.as_ptr());
    }
    // Files an older loader left in sdmc:/kanso/ must not pass for this run's.
    for name in [CRASH_LOG, RUN_RESULT, FRAME, MESA_LOG] {
        let _ = unlink(join(None, name).as_ptr());
    }
    write_last(&dir);
    // SAFETY: see `RunDir`; `set` is still false, so no reader looks at `dir`.
    *RUN_DIR.dir.get() = dir;
    RUN_DIR.set.store(true, Ordering::Release);
    // The loader log is not open yet (`kanso_shims_init` comes later): the line goes straight into the file.
    let d = (*RUN_DIR.dir.get()).as_str();
    let mut line = crate::prof::StackBuf::<256>::new();
    let _ = core::fmt::Write::write_fmt(
        &mut line,
        format_args!(
            "[logs] files of this run: {d}/ (last run: {d}/{PREV}/){}\n",
            if moved {
                ""
            } else {
                "; the first lines stay in sdmc:/kanso/loader.log"
            }
        ),
    );
    append_bytes(&log, line.as_bytes());
}

/// Appends `bytes` to the file `to`.
unsafe fn append_bytes(to: &RunPath, bytes: &[u8]) {
    let fd = open(to.as_ptr(), O_WRONLY | O_CREAT | O_APPEND, 0o644u32);
    if fd < 0 {
        return;
    }
    let _ = write(fd, bytes.as_ptr().cast::<c_void>(), bytes.len());
    let _ = fsync(fd);
    let _ = close(fd);
}

/// Appends the bytes of `from` to `to`. `true` when all of `from` was written (also when `from` is not there).
unsafe fn append_file(from: &RunPath, to: &RunPath) -> bool {
    let src = open(from.as_ptr(), O_RDONLY, 0);
    if src < 0 {
        return true;
    }
    let dst = open(to.as_ptr(), O_WRONLY | O_CREAT | O_APPEND, 0o644u32);
    if dst < 0 {
        let _ = close(src);
        return false;
    }
    let mut ok = true;
    let mut buf = [0u8; 2048];
    loop {
        let n = read(src, buf.as_mut_ptr().cast::<c_void>(), buf.len());
        if n == 0 {
            break;
        }
        if n < 0 || write(dst, buf.as_ptr().cast::<c_void>(), n as usize) != n {
            ok = false;
            break;
        }
    }
    let _ = fsync(dst);
    let _ = close(dst);
    let _ = close(src);
    ok
}

/// Writes the title id (the last part of `dir`) and a newline to [`LAST`].
unsafe fn write_last(dir: &RunPath) {
    let s = dir.as_str();
    let tid = &s[s.len().saturating_sub(16)..];
    let mut last = RunPath::empty();
    last.push(LAST);
    let fd = open(last.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
    if fd < 0 {
        return;
    }
    let _ = write(fd, tid.as_ptr().cast::<c_void>(), tid.len());
    let _ = write(fd, b"\n".as_ptr().cast::<c_void>(), 1);
    let _ = fsync(fd);
    let _ = close(fd);
}

const _: () = assert!(DIR_LEN + 1 + PREV.len() + 1 + "run.result.tmp".len() < PATH_CAP);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_dir_is_lower_case_hex_under_logs() {
        assert_eq!(
            title_dir(0x0100_ABCD_1234_5000).as_str(),
            "sdmc:/kanso/logs/0100abcd12345000"
        );
        assert_eq!(title_dir(1).as_str(), "sdmc:/kanso/logs/0000000000000001");
        assert_eq!(title_dir(0x0100_ABCD_1234_5000).as_str().len(), DIR_LEN);
    }

    #[test]
    fn without_a_title_the_files_stay_in_kanso() {
        assert_eq!(join(None, LOADER_LOG).as_str(), "sdmc:/kanso/loader.log");
        assert_eq!(path(CRASH_LOG).as_str(), "sdmc:/kanso/crash.log");
        let p = join(None, RUN_RESULT);
        assert_eq!(p.as_bytes_with_nul(), b"sdmc:/kanso/run.result\0");
    }

    #[test]
    fn run_files_go_to_the_title_folder() {
        let d = title_dir(0x0100_0000_0000_1000);
        assert_eq!(
            join(Some(d.as_str()), "run.result.tmp").as_str(),
            "sdmc:/kanso/logs/0100000000001000/run.result.tmp"
        );
    }

    #[test]
    fn rotation_moves_each_run_file_to_prev() {
        let moves = rotation("sdmc:/kanso/logs/0100000000001000");
        let got: Vec<(&str, &str)> = moves
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        assert_eq!(got.len(), RUN_FILES.len());
        assert_eq!(
            got[0],
            (
                "sdmc:/kanso/logs/0100000000001000/loader.log",
                "sdmc:/kanso/logs/0100000000001000/prev/loader.log"
            )
        );
        for (from, to) in got {
            let name = from.rsplit('/').next().unwrap_or("");
            assert!(RUN_FILES.contains(&name));
            assert_eq!(to, format!("sdmc:/kanso/logs/0100000000001000/prev/{name}"));
        }
    }

    #[test]
    fn a_long_name_is_cut_and_stays_nul_terminated() {
        let long = "x".repeat(200);
        let p = join(None, &long);
        assert_eq!(p.as_str().len(), PATH_CAP - 1);
        assert_eq!(p.as_bytes_with_nul().last(), Some(&0));
    }
}
