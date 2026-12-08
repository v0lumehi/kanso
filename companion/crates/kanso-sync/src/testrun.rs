//! Automatic test runs of games on the Switch 2, the host side.
//!
//! The runner on the Mac writes `/kanso/autotest` (how long to run) and `/kanso/autolaunch.txt`
//! (which game). The Kanso menu starts the loader with that game; the loader runs it, writes
//! `/kanso/run.result` and goes back to the menu. Then the runner reads the files and classifies
//! the run. This module holds the file formats, the classification (pure, unit tested) and the
//! small device steps that `kanso-sd` and `kanso-run` share.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::storage::{StorageBackend, UsbMtpBackend, is_usb_mtp_available, normalize_sd_path};

mod crash;
pub use crash::{CrashFacts, LAST_LINES, TABLE_LINES, last_log_lines, read_crash_log};

/// The menu polls this file and starts the game folder written in it.
pub const AUTOLAUNCH_PATH: &str = "/kanso/autolaunch.txt";
/// Settings for the loader's test mode, written by the runner before the launch.
pub const AUTOTEST_PATH: &str = "/kanso/autotest";
/// The loader's result of a test run.
pub const RUN_RESULT_PATH: &str = "/kanso/run.result";
pub const LOADER_LOG_PATH: &str = "/kanso/loader.log";
pub const LAUNCH_LOG_PATH: &str = "/kanso/launch.log";
pub const CRASH_LOG_PATH: &str = "/kanso/crash.log";
pub const FRAME_PATH: &str = "/kanso/frame.bmp";
pub const MESA_LOG_PATH: &str = "/kanso/mesa.log";

/// The loader's files of one run (crates/kanso-loader/src/shims/run_logs.rs). They are in [`run_dir`] once the
/// loader knows the title id, and in `/kanso/` (the `*_PATH` paths above) when the run ended before, or when an
/// older loader ran. [`root_log_starts_a_run`] tells the two apart.
pub const RUN_FILE_NAMES: [&str; 5] = [
    "loader.log",
    "crash.log",
    "run.result",
    "frame.bmp",
    "mesa.log",
];
/// The folder with one folder per title id.
pub const LOGS_DIR: &str = "/kanso/logs";
/// Names the title id of the loader's last run (16 hex digits and a newline).
pub const LAST_RUN_PATH: &str = "/kanso/logs/last.txt";

/// The run folder of a title: `/kanso/logs/<16 hex digits, lower case>`, with the files of the last run, and of
/// the run before in `prev/`.
pub fn run_dir(title_id: u64) -> String {
    format!("{LOGS_DIR}/{title_id:016x}")
}

/// The title id in the text of [`LAST_RUN_PATH`].
pub fn parse_last_run(text: &str) -> Option<u64> {
    let t = text.trim();
    if t.len() != 16 {
        return None;
    }
    u64::from_str_radix(t, 16).ok()
}

/// Where the files of the loader's last run are on the card ([`run_files_dir`]). Without `title_id` the title id is
/// the one in [`LAST_RUN_PATH`].
pub fn locate_run_files(backend: &mut dyn StorageBackend, title_id: Option<u64>) -> String {
    let title_id = title_id.or_else(|| {
        let raw = backend.read_file(LAST_RUN_PATH).ok()?;
        parse_last_run(&String::from_utf8_lossy(&raw))
    });
    let root_head = backend.file_size(LOADER_LOG_PATH).and_then(|size| {
        let len = size.min(ROOT_HEAD_BYTES as u64) as usize;
        backend.read_range(LOADER_LOG_PATH, 0, len).ok()
    });
    let root_is_a_run =
        root_head.is_some_and(|h| root_log_starts_a_run(&String::from_utf8_lossy(&h)));
    run_files_dir(root_is_a_run, title_id)
}

/// How much of `/kanso/loader.log` [`locate_run_files`] reads.
const ROOT_HEAD_BYTES: usize = 4096;

/// Whether `/kanso/loader.log` (its first bytes in `head`) is the log of a whole run: every start of the loader
/// truncates the file and writes `STAGE_INIT: userAppInit ok` (or `STAGE0: main ...` when `userAppInit` did not
/// run) as the first line. A file that starts with another line is not a run: the loader of 10b8a55 writes its
/// later `STAGE1`/`STAGE_OVK` lines to `/kanso/loader.log` after it moved the log to the run folder (run mario28),
/// so the file is there again with two lines.
pub fn root_log_starts_a_run(head: &str) -> bool {
    head.lines()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| l.starts_with("STAGE_INIT:") || l.starts_with("STAGE0:"))
}

/// Where the files of the last run are: `/kanso` when `root_is_a_run` (`/kanso/loader.log` is the log of a run that
/// ended before the loader knew the title id, or of an older loader) or the title id is not known, else the run
/// folder of `title_id`.
pub fn run_files_dir(root_is_a_run: bool, title_id: Option<u64>) -> String {
    match title_id {
        Some(id) if !root_is_a_run => run_dir(id),
        _ => String::from("/kanso"),
    }
}

/// The folders on the SD card that hold game folders.
pub const GAME_ROOTS: [&str; 2] = ["/games", "/kanso/games"];

/// A running GPU batch older than this counts as a freeze when the loader did not finish the run.
pub const FROZEN_AFTER_MS: u64 = 5_000;

// ---------------------------------------------------------------------------------------------
// autolaunch.txt

/// What one line of `autolaunch.txt` asks the menu to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutolaunchTarget {
    Nro(String),
    GameDir(String),
}

/// Same rules as `to_sd_path` in crates/kanso-switch/src/fs.rs (the companion workspace cannot
/// depend on the device crates, so the few lines are copied).
fn device_sd_path(path: &str) -> String {
    if path.starts_with("sdmc:") {
        String::from(path)
    } else if path.starts_with('/') {
        format!("sdmc:{path}")
    } else {
        format!("sdmc:/{path}")
    }
}

/// A copy of `parse_autolaunch_line` in crates/kanso-switch/src/sys.rs. Keep the two the same:
/// the runner checks each line with this copy before it sends the line to the menu.
pub fn parse_autolaunch_line(raw: &[u8]) -> Option<AutolaunchTarget> {
    let text = std::str::from_utf8(raw).ok()?;
    let first_line = text.split(['\r', '\n']).next().unwrap_or("");
    let mut trimmed = first_line.trim_matches([' ', '\t']);
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed = &trimmed[1..trimmed.len() - 1];
    }
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("nro:") {
        let target = rest.trim_start_matches([' ', '\t']);
        if target.is_empty() {
            None
        } else {
            Some(AutolaunchTarget::Nro(String::from(target)))
        }
    } else {
        Some(AutolaunchTarget::GameDir(device_sd_path(trimmed)))
    }
}

/// Makes the `autolaunch.txt` text for a game folder. Returns the text and the folder as the
/// SD path without `sdmc:` (for example `/games/zelda`).
pub fn autolaunch_line_for(game_dir: &str) -> Result<(String, String), String> {
    if game_dir.trim_start().starts_with("nro:") {
        return Err(String::from("give a game folder, not an nro: line"));
    }
    if game_dir.contains(['"', '\r', '\n']) {
        return Err(format!(
            "the folder name must not hold a quote or a line break: {game_dir:?}"
        ));
    }
    let dir = normalize_sd_path(game_dir);
    if dir == "/" {
        return Err(String::from(
            "give a game folder, for example /games/<name>",
        ));
    }
    // Quotes keep spaces at the start or end of a name; the menu removes them.
    let line = format!("\"{dir}\"\n");
    let want = AutolaunchTarget::GameDir(device_sd_path(&dir));
    match parse_autolaunch_line(line.as_bytes()) {
        Some(got) if got == want => Ok((line, dir)),
        got => Err(format!(
            "the menu would read {line:?} as {got:?}, not as {want:?}"
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// main.npdm

/// Where the ACI0 block of a `main.npdm` is, from the first 0x80 bytes of the file. The same
/// checks as `parse_npdm_info` in crates/kanso-loader/src/config.rs.
pub fn npdm_aci_location(header: &[u8]) -> Option<(u64, usize)> {
    if header.len() < 0x80 || &header[0..4] != b"META" {
        return None;
    }
    let rd32 = |o: usize| u32::from_le_bytes(header[o..o + 4].try_into().unwrap());
    let aci_off = rd32(0x70) as u64;
    let aci_sz = rd32(0x74) as usize;
    (aci_sz >= 0x18).then_some((aci_off, 0x18))
}

/// The title id from the start of the ACI0 block (at least 0x18 bytes).
pub fn title_id_from_aci(aci: &[u8]) -> Option<u64> {
    if aci.len() < 0x18 || &aci[0..4] != b"ACI0" {
        return None;
    }
    Some(u64::from_le_bytes(aci[0x10..0x18].try_into().unwrap()))
}

pub fn format_title_id(id: Option<u64>) -> String {
    match id {
        Some(id) => format!("{id:016x}"),
        None => String::from("????????????????"),
    }
}

// ---------------------------------------------------------------------------------------------
// autotest and run.result

/// The settings the runner gives the loader's test mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AutotestConfig {
    /// How long the game runs after its first frame.
    pub run_seconds: u32,
    /// Hard limit from the loader start.
    pub timeout_seconds: u32,
    /// Save a frame before leaving.
    pub capture: bool,
}

impl AutotestConfig {
    pub fn file_text(&self) -> String {
        format!(
            "run_seconds={}\ntimeout_seconds={}\ncapture={}\n",
            self.run_seconds,
            self.timeout_seconds,
            u8::from(self.capture)
        )
    }
}

/// Reads `key=value` lines. Empty lines and lines without `=` are skipped; a later key wins.
pub fn parse_key_values(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            out.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

/// The loader's `run.result`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RunResult {
    /// running, done, timeout_no_frame, fatal, crash or exit.
    pub status: Option<String>,
    pub title: Option<String>,
    pub first_frame_ms: Option<u64>,
    pub presents: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub reason: Option<String>,
    pub last: Option<String>,
    /// Milliseconds from the last change of the present count to the end of the run. Absent in
    /// the result of an older loader.
    pub stalled_ms: Option<u64>,
    pub missing_nvn: MissingNvn,
}

/// One NVN function the game called that Kanso does not implement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MissingNvnCall {
    pub name: String,
    /// How often the game called it; `None` when the loader gave only the name.
    pub calls: Option<u64>,
}

/// The `missing_nvn=` line of run.result: `name:calls,name:calls,...,+N`. The loader gives at
/// most 40 names; `+N` says how many more there are. A name without `:calls` is accepted too.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MissingNvn {
    pub calls: Vec<MissingNvnCall>,
    /// The functions that are not in `calls` (from the `+N` entry).
    pub more: u64,
}

impl MissingNvn {
    pub fn is_empty(&self) -> bool {
        self.calls.is_empty() && self.more == 0
    }

    /// The number of functions, for the table: `3`, `40+5`, or `-` when there is none.
    pub fn count_text(&self) -> String {
        match (self.calls.len(), self.more) {
            (0, 0) => String::from("-"),
            (n, 0) => n.to_string(),
            (n, more) => format!("{n}+{more}"),
        }
    }

    /// The names on one line: `nvnFoo (12), nvnBar, +5 more`.
    pub fn list_text(&self) -> String {
        let mut parts: Vec<String> = self
            .calls
            .iter()
            .map(|c| match c.calls {
                Some(n) => format!("{} ({n})", c.name),
                None => c.name.clone(),
            })
            .collect();
        if self.more > 0 {
            parts.push(format!("+{} more", self.more));
        }
        parts.join(", ")
    }
}

pub fn parse_missing_nvn(value: &str) -> MissingNvn {
    let mut out = MissingNvn::default();
    for entry in value.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        // "+12" (also "+12 more"): the count of the names that did not fit.
        if let Some(rest) = entry.strip_prefix('+') {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse::<u64>() {
                out.more = out.more.saturating_add(n);
                continue;
            }
        }
        let (name, calls) = match entry.rsplit_once(':') {
            Some((name, n)) if !name.trim().is_empty() => match n.trim().parse::<u64>() {
                Ok(n) => (name.trim(), Some(n)),
                Err(_) => (entry, None),
            },
            _ => (entry, None),
        };
        out.calls.push(MissingNvnCall {
            name: name.to_string(),
            calls,
        });
    }
    out
}

pub fn parse_run_result(text: &str) -> RunResult {
    let kv = parse_key_values(text);
    let s = |k: &str| kv.get(k).filter(|v| !v.is_empty()).cloned();
    let n = |k: &str| kv.get(k).and_then(|v| v.parse::<u64>().ok());
    RunResult {
        status: s("status"),
        title: s("title"),
        first_frame_ms: n("first_frame_ms"),
        presents: n("presents"),
        elapsed_ms: n("elapsed_ms"),
        reason: s("reason"),
        last: s("last"),
        stalled_ms: n("stalled_ms"),
        missing_nvn: kv
            .get("missing_nvn")
            .map(|v| parse_missing_nvn(v))
            .unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------------------------
// loader.log and crash.log

/// One `[hb] <ms>ms ... presents=N ... | <progress snapshot>` line of the heartbeat
/// (crates/kanso-loader/src/bootwd.rs, snapshot text from crates/kanso-loader/src/ovk_vk/progress.rs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heartbeat {
    /// Milliseconds since the heartbeat thread started.
    pub t_ms: u64,
    pub presents: Option<u64>,
    /// The GPU progress without the totals, e.g. `batch #11 running 63000ms in gfxpipe: buf 1/1
    /// cmd 823/1031 DrawElements draws=52` or `batch #0 done`.
    pub activity: String,
    /// How long the current GPU batch has run, when one runs.
    pub running_ms: Option<u64>,
}

pub fn parse_heartbeat(line: &str) -> Option<Heartbeat> {
    let rest = line.trim_end().strip_prefix("[hb] ")?;
    let (t, rest) = rest.split_once("ms ")?;
    let t_ms = t.parse::<u64>().ok()?;
    let (head, tail) = rest.split_once(" | ").unwrap_or((rest, ""));
    let presents = head
        .split_whitespace()
        .find_map(|w| w.strip_prefix("presents="))
        .and_then(|v| v.parse().ok());
    let activity = tail
        .split(" | total")
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    // "batch #N running Mms in PHASE: ..."
    let running_ms = activity
        .split_once(" running ")
        .and_then(|(_, r)| r.split_once("ms in "))
        .and_then(|(ms, _)| ms.parse().ok());
    Some(Heartbeat {
        t_ms,
        presents,
        activity,
        running_ms,
    })
}

/// What the end of a loader.log says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogFacts {
    pub last_heartbeat: Option<Heartbeat>,
    /// `[hb] shim lock held by 0x... for Ns: thread dump` after the last heartbeat line.
    pub lock_held_after_last_heartbeat: Option<(String, u64)>,
    /// From `[boot-wd] first frame after Nms, stopping`.
    pub first_frame_ms: Option<u64>,
    /// The text after `FATAL: ` (the loader's error screen).
    pub fatal: Option<String>,
    /// The last line that is not empty.
    pub last_line: Option<String>,
}

pub fn read_loader_log(text: &str) -> LogFacts {
    let mut f = LogFacts::default();
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        f.last_line = Some(line.to_string());
        if let Some(hb) = parse_heartbeat(line) {
            f.last_heartbeat = Some(hb);
            f.lock_held_after_last_heartbeat = None;
        } else if let Some(rest) = line.strip_prefix("[hb] shim lock held by ") {
            // "0x10d24e3400 for 63s: thread dump"
            if let Some((owner, r)) = rest.split_once(" for ")
                && let Some((secs, _)) = r.split_once("s:")
                && let Ok(secs) = secs.parse::<u64>()
            {
                f.lock_held_after_last_heartbeat = Some((owner.to_string(), secs));
            }
        } else if let Some(rest) = line.strip_prefix("[boot-wd] first frame after ") {
            f.first_frame_ms = rest.split_once("ms").and_then(|(n, _)| n.parse().ok());
        } else if let Some(rest) = line.strip_prefix("FATAL: ") {
            f.fatal = Some(rest.to_string());
        }
    }
    f
}

/// A short text from crash.log (crates/kanso-loader/src/exc.rs): the exception kind, pc, far and
/// the first frame of the backtrace, e.g. `DataAbort pc=0x9bb5510 far=0x0 at main+0x1234`.
pub fn crash_summary(text: &str) -> Option<String> {
    let mut head = None;
    let mut frame = None;
    for line in text.lines() {
        let Some(rest) = line.trim_end().strip_prefix("CRASH ") else {
            continue;
        };
        if head.is_none() && rest.contains(" pc=") && !rest.starts_with('x') {
            // "DataAbort (desc=0x100) esr=0x... far=0x... pc=0x... lr=0x... sp=0x..."
            let kind = rest.split_whitespace().next().unwrap_or("?");
            let field = |k: &str| {
                rest.split_whitespace()
                    .find(|w| w.starts_with(k))
                    .map(str::to_string)
            };
            let mut s = kind.to_string();
            for k in ["pc=", "far="] {
                if let Some(v) = field(k) {
                    s.push(' ');
                    s.push_str(&v);
                }
            }
            head = Some(s);
        } else if frame.is_none()
            && let Some(bt) = rest.strip_prefix("bt=[")
        {
            let first = bt.trim_end_matches(']').split(" <- ").next().unwrap_or("");
            if !first.is_empty() {
                frame = Some(first.to_string());
            }
        }
    }
    match (head, frame) {
        (Some(h), Some(f)) => Some(format!("{h} at {f}")),
        (Some(h), None) => Some(h),
        (None, Some(f)) => Some(format!("crash at {f}")),
        (None, None) => text
            .lines()
            .find(|l| !l.trim().is_empty())
            .map(|l| one_line(l, 160)),
    }
}

/// Cuts `s` to at most `max` characters on one line.
pub fn one_line(s: &str, max: usize) -> String {
    let s = s.replace(['\r', '\n'], " ");
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(3)).collect();
        format!("{cut}...")
    }
}

// ---------------------------------------------------------------------------------------------
// Classification

/// How one test run ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    /// The game showed frames and ran the whole time (`status=done`, and new frames came until
    /// the end when the loader says so with `stalled_ms`).
    Booted {
        first_frame_ms: Option<u64>,
        presents: Option<u64>,
    },
    /// The game stopped making progress: no new frame for `for_ms` at the end of the run
    /// (`status=done` with `stalled_ms`), a GPU batch ran for `for_ms`, or the shim lock was held.
    Frozen { at: String, for_ms: Option<u64> },
    /// No frame before the hard limit (`status=timeout_no_frame`).
    NoFrame { reason: Option<String> },
    /// The loader's error screen: it could not load or start the title (`status=fatal`).
    LoaderError { reason: String },
    /// A CPU exception; `at` is from crash.log.
    Crashed { at: String },
    /// The game ended by itself (`status=exit`).
    GameExited { presents: Option<u64> },
    /// The process ended or hung and the loader did not notice; `last_line` is from loader.log.
    DiedSilently { last_line: Option<String> },
    /// The Switch 2 did not come back to the menu in time.
    DeviceLost { note: String },
    /// The menu did not start the game.
    NotStarted { reason: String },
    /// The run was stopped on the Mac (Ctrl-C).
    Interrupted { note: String },
}

impl Outcome {
    pub fn label(&self) -> &'static str {
        match self {
            Outcome::Booted { .. } => "booted",
            Outcome::Frozen { .. } => "frozen",
            Outcome::NoFrame { .. } => "no frame",
            Outcome::LoaderError { .. } => "loader error",
            Outcome::Crashed { .. } => "crashed",
            Outcome::GameExited { .. } => "game exited",
            Outcome::DiedSilently { .. } => "died silently",
            Outcome::DeviceLost { .. } => "device lost",
            Outcome::NotStarted { .. } => "not started",
            Outcome::Interrupted { .. } => "interrupted",
        }
    }
}

/// Where the classification came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultSource {
    /// run.result has a final status.
    RunResult,
    /// run.result still said `status=running`: the loader did not see the end.
    RunResultStillRunning,
    /// There was no run.result (or it had no status the runner knows).
    NoRunResult,
    /// Decided on the Mac without the device files.
    Host,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Classification {
    pub outcome: Outcome,
    pub source: ResultSource,
    pub first_frame_ms: Option<u64>,
    pub presents: Option<u64>,
    /// One line for the "where it stopped" column.
    pub stopped_at: Option<String>,
    pub missing_nvn: MissingNvn,
    /// From crash.log, when there was one.
    pub crash: Option<CrashFacts>,
    /// The last lines of loader.log (without heartbeats) when the game did not boot.
    pub last_log_lines: Vec<String>,
}

impl Classification {
    pub fn host(outcome: Outcome) -> Self {
        let stopped_at = match &outcome {
            Outcome::DeviceLost { note }
            | Outcome::NotStarted { reason: note }
            | Outcome::Interrupted { note } => Some(note.clone()),
            _ => None,
        };
        Self {
            outcome,
            source: ResultSource::Host,
            first_frame_ms: None,
            presents: None,
            stopped_at,
            missing_nvn: MissingNvn::default(),
            crash: None,
            last_log_lines: Vec::new(),
        }
    }
}

/// Classifies a run from the texts of run.result, loader.log and crash.log (each may be absent).
///
/// run.result's status comes first. The loader ends a frozen game by time and reports it as
/// `done`, so `done` with `stalled_ms` of `FROZEN_AFTER_MS` or more is a freeze, not a boot. When
/// the status still says `running` or is missing, the logs decide: crash.log, then a `FATAL:`
/// line, then a GPU batch or shim lock that did not move for `FROZEN_AFTER_MS`, and else the
/// process died silently.
pub fn classify(
    run_result: Option<&str>,
    loader_log: Option<&str>,
    crash_log: Option<&str>,
) -> Classification {
    let rr = run_result.map(parse_run_result).unwrap_or_default();
    let log = loader_log.map(read_loader_log).unwrap_or_default();
    let crash = crash_log.and_then(crash_summary);
    let crash_facts = crash_log.map(read_crash_log);
    let lines = loader_log
        .map(|l| last_log_lines(l, LAST_LINES))
        .unwrap_or_default();
    let hb = log.last_heartbeat.as_ref();
    let first_frame_ms = rr.first_frame_ms.or(log.first_frame_ms);
    let presents = rr.presents.or(hb.and_then(|h| h.presents));
    let hb_activity = hb.map(|h| h.activity.clone()).filter(|a| !a.is_empty());

    let status = rr.status.as_deref();
    let (outcome, stopped_at) = match status {
        Some("done") if rr.stalled_ms.is_some_and(|ms| ms >= FROZEN_AFTER_MS) => {
            let at = rr
                .last
                .clone()
                .or(rr.reason.clone())
                .or(hb_activity)
                .unwrap_or_else(|| String::from("no new frame"));
            let at = one_line(&at, 200);
            (
                Outcome::Frozen {
                    at: at.clone(),
                    for_ms: rr.stalled_ms,
                },
                Some(at),
            )
        }
        Some("done") => (
            Outcome::Booted {
                first_frame_ms,
                presents,
            },
            rr.last.clone(),
        ),
        Some("timeout_no_frame") => (
            Outcome::NoFrame {
                reason: rr.reason.clone(),
            },
            rr.last.clone().or(hb_activity).or(rr.reason.clone()),
        ),
        Some("fatal") => {
            let reason = rr
                .reason
                .clone()
                .or(log.fatal.clone())
                .unwrap_or_else(|| String::from("the loader showed its error screen"));
            (
                Outcome::LoaderError {
                    reason: reason.clone(),
                },
                rr.last.clone().or(Some(reason)),
            )
        }
        Some("crash") => {
            let at = crash
                .clone()
                .or(rr.reason.clone())
                .unwrap_or_else(|| String::from("no crash.log"));
            (Outcome::Crashed { at: at.clone() }, Some(at))
        }
        Some("exit") => (
            Outcome::GameExited { presents },
            rr.reason.clone().or(rr.last.clone()),
        ),
        _ => {
            let (o, s) = classify_from_logs(&log, crash, rr.last.clone());
            let source = if status == Some("running") {
                ResultSource::RunResultStillRunning
            } else {
                ResultSource::NoRunResult
            };
            return Classification {
                outcome: o,
                source,
                first_frame_ms,
                presents,
                stopped_at: s,
                missing_nvn: rr.missing_nvn,
                crash: crash_facts,
                last_log_lines: lines,
            };
        }
    };
    let booted = matches!(outcome, Outcome::Booted { .. });
    Classification {
        outcome,
        source: ResultSource::RunResult,
        first_frame_ms,
        presents,
        stopped_at: stopped_at.map(|s| one_line(&s, 200)),
        missing_nvn: rr.missing_nvn,
        crash: crash_facts,
        last_log_lines: if booted { Vec::new() } else { lines },
    }
}

fn classify_from_logs(
    log: &LogFacts,
    crash: Option<String>,
    rr_last: Option<String>,
) -> (Outcome, Option<String>) {
    if let Some(at) = crash {
        return (Outcome::Crashed { at: at.clone() }, Some(at));
    }
    if let Some(reason) = &log.fatal {
        return (
            Outcome::LoaderError {
                reason: reason.clone(),
            },
            Some(reason.clone()),
        );
    }
    if let Some(hb) = &log.last_heartbeat
        && let Some(ms) = hb.running_ms
        && ms >= FROZEN_AFTER_MS
    {
        let at = one_line(&hb.activity, 200);
        return (
            Outcome::Frozen {
                at: at.clone(),
                for_ms: Some(ms),
            },
            Some(at),
        );
    }
    // The heartbeat reports the lock from 1 s on; a short hold is no freeze.
    if let Some((owner, secs)) = &log.lock_held_after_last_heartbeat
        && secs.saturating_mul(1000) >= FROZEN_AFTER_MS
    {
        let at = format!("shim lock held by {owner} for {secs}s");
        return (
            Outcome::Frozen {
                at: at.clone(),
                for_ms: Some(secs.saturating_mul(1000)),
            },
            Some(at),
        );
    }
    let last_line = log.last_line.as_deref().map(|l| one_line(l, 200));
    // The last heartbeat says more about the place than the last line (often a thread dump line).
    let last_hb = log
        .last_heartbeat
        .as_ref()
        .filter(|hb| !hb.activity.is_empty())
        .map(|hb| {
            one_line(
                &format!("last heartbeat at {} ms: {}", hb.t_ms, hb.activity),
                200,
            )
        });
    (
        Outcome::DiedSilently {
            last_line: last_line.clone(),
        },
        rr_last.or(last_hb).or(last_line),
    )
}

// ---------------------------------------------------------------------------------------------
// Summary

/// One row of the summary table.
#[derive(Clone, Debug, Serialize)]
pub struct SummaryRow {
    pub title_id: String,
    pub folder: String,
    pub device_dir: String,
    pub classification: Classification,
    /// Wall time from the launch until the device was back (or the runner gave up).
    pub wall_ms: u64,
    /// The files that were copied into the title's result folder.
    pub files: Vec<String>,
}

fn md_cell(s: &str) -> String {
    one_line(s, 200).replace('|', "\\|")
}

fn fmt_ms(ms: Option<u64>) -> String {
    match ms {
        Some(ms) => format!("{:.1} s", ms as f64 / 1000.0),
        None => String::from("-"),
    }
}

/// The last log lines of a row for the table: the last [`TABLE_LINES`], joined by `<br>`.
fn log_cell(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::from("-");
    }
    let from = lines.len().saturating_sub(TABLE_LINES);
    lines[from..]
        .iter()
        .map(|l| md_cell(&one_line(l, 120)))
        .collect::<Vec<_>>()
        .join("<br>")
}

/// The Markdown table: title id, folder name, outcome, time to first frame, presents, where it
/// stopped; for a run that did not boot the crash place as module+offset, the last SVC and the
/// last log lines (more of them in `crash_section`); and the number of NVN functions the game
/// called that Kanso does not implement (the names are in `missing_nvn_section`).
pub fn markdown_table(rows: &[SummaryRow]) -> String {
    let mut s = String::from(
        "| title id | folder | outcome | first frame | presents | where it stopped | crash at | last SVC | last log lines | missing NVN |\n\
         |---|---|---|---|---|---|---|---|---|---|\n",
    );
    for r in rows {
        let c = &r.classification;
        let mut outcome = c.outcome.label().to_string();
        if let Outcome::Frozen {
            for_ms: Some(ms), ..
        } = &c.outcome
        {
            outcome.push_str(&format!(" ({})", fmt_ms(Some(*ms))));
        }
        if c.source == ResultSource::RunResultStillRunning {
            outcome.push_str(" (run.result: running)");
        }
        let crash = c.crash.as_ref();
        s.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            md_cell(&r.title_id),
            md_cell(&r.folder),
            md_cell(&outcome),
            fmt_ms(c.first_frame_ms),
            c.presents
                .map_or_else(|| String::from("-"), |p| p.to_string()),
            md_cell(c.stopped_at.as_deref().unwrap_or("-")),
            md_cell(
                &crash
                    .and_then(CrashFacts::at_text)
                    .unwrap_or_else(|| String::from("-"))
            ),
            md_cell(crash.and_then(|f| f.last_svc.as_deref()).unwrap_or("-")),
            log_cell(&c.last_log_lines),
            c.missing_nvn.count_text(),
        ));
    }
    s
}

/// For each game that did not boot: the crash place and its caller, the last SVC, and the last log lines in a
/// code block. Empty when every game booted.
pub fn crash_section(rows: &[SummaryRow]) -> String {
    let mut s = String::new();
    for r in rows {
        let c = &r.classification;
        if c.crash.is_none() && c.last_log_lines.is_empty() {
            continue;
        }
        if s.is_empty() {
            s.push_str("## Runs that did not boot\n\n");
        }
        s.push_str(&format!(
            "### {} {} ({})\n\n",
            one_line(&r.title_id, 200),
            one_line(&r.folder, 200),
            c.outcome.label()
        ));
        if let Some(f) = &c.crash {
            let at = f
                .at_text()
                .unwrap_or_else(|| String::from("crash.log has no backtrace"));
            s.push_str(&format!("- crash at: {}\n", one_line(&at, 200)));
            if let Some(caller) = &f.caller {
                s.push_str(&format!("- called from: {}\n", one_line(caller, 200)));
            }
            s.push_str(&format!(
                "- last SVC: {}\n",
                one_line(f.last_svc.as_deref().unwrap_or("not in crash.log"), 200)
            ));
        }
        if !c.last_log_lines.is_empty() {
            s.push_str("\nlast lines of loader.log:\n\n```text\n");
            for l in &c.last_log_lines {
                // A fence in a log line must not end the block.
                s.push_str(&l.replace("```", "` ` `"));
                s.push('\n');
            }
            s.push_str("```\n");
        }
        s.push('\n');
    }
    s
}

/// The names of the missing NVN functions, one line per game that has some: with the call
/// counts where the loader gave them. Empty when no game has one.
pub fn missing_nvn_section(rows: &[SummaryRow]) -> String {
    let mut s = String::new();
    for r in rows {
        let m = &r.classification.missing_nvn;
        if m.is_empty() {
            continue;
        }
        if s.is_empty() {
            s.push_str("## Missing NVN functions (calls)\n\n");
        }
        s.push_str(&format!(
            "- {} {}: {}\n",
            one_line(&r.title_id, 200),
            one_line(&r.folder, 200),
            one_line(&m.list_text(), 4000),
        ));
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Device steps (USB MTP)

/// Why a wait ended without success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitEnd {
    Timeout,
    Interrupted,
}

fn sleep_unless(stop: &dyn Fn() -> bool, d: Duration) -> bool {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if stop() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100).min(end - Instant::now()));
    }
    !stop()
}

/// Waits until the Switch 2 serves MTP and returns an open session. A device that is listed on the
/// bus is not enough: the menu may not serve MTP yet, so a session must open. After three failed
/// tries in a row the next try may reset the USB device once (as `UsbMtpBackend::open` does).
pub fn wait_for_device(
    timeout: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<UsbMtpBackend, WaitEnd> {
    let deadline = Instant::now() + timeout;
    let mut fails = 0u32;
    loop {
        if stop() {
            return Err(WaitEnd::Interrupted);
        }
        if is_usb_mtp_available() {
            let tried = if fails >= 3 {
                fails = 0;
                UsbMtpBackend::open()
            } else {
                UsbMtpBackend::open_without_reset()
            };
            match tried {
                Ok(m) => return Ok(m),
                Err(_) => fails += 1,
            }
        } else {
            fails = 0;
        }
        if Instant::now() >= deadline {
            return Err(WaitEnd::Timeout);
        }
        if !sleep_unless(stop, Duration::from_millis(500)) {
            return Err(WaitEnd::Interrupted);
        }
    }
}

/// Waits until the Switch 2 no longer serves MTP: it left the bus, or (after 15 s still listed)
/// two session tries in a row failed.
pub fn wait_until_gone(timeout: Duration, stop: &dyn Fn() -> bool) -> Result<(), WaitEnd> {
    let start = Instant::now();
    let deadline = start + timeout;
    let mut last_probe = start;
    let mut probe_fails = 0u32;
    loop {
        if stop() {
            return Err(WaitEnd::Interrupted);
        }
        if !is_usb_mtp_available() {
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(15)
            && last_probe.elapsed() >= Duration::from_secs(5)
        {
            last_probe = Instant::now();
            match UsbMtpBackend::open_without_reset() {
                Ok(m) => {
                    drop(m);
                    probe_fails = 0;
                }
                Err(_) => {
                    probe_fails += 1;
                    if probe_fails >= 2 {
                        return Ok(());
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(WaitEnd::Timeout);
        }
        if !sleep_unless(stop, Duration::from_millis(250)) {
            return Err(WaitEnd::Interrupted);
        }
    }
}

/// Writes `autolaunch.txt` for `game_dir` (an old one is removed first: an upload fails when the
/// file exists). Returns the folder as an SD path. The caller then closes the session and waits
/// until the device is gone.
pub fn push_autolaunch(mtp: &mut UsbMtpBackend, game_dir: &str) -> Result<String, String> {
    let (line, dir) = autolaunch_line_for(game_dir)?;
    match mtp.list_dir(&dir) {
        Ok(_) => {}
        Err(e) => return Err(format!("{dir} is not a folder on the SD card ({e})")),
    }
    mtp.remove_file(AUTOLAUNCH_PATH)?;
    mtp.mkdir_all("/kanso")?;
    mtp.write_file_bytes(AUTOLAUNCH_PATH, line.as_bytes())?;
    Ok(dir)
}

/// Reads the title id of a game folder with two small ranged reads of `exefs/main.npdm`.
pub fn read_title_id(mtp: &mut UsbMtpBackend, dir: &str) -> Option<u64> {
    let path = format!("{}/exefs/main.npdm", normalize_sd_path(dir));
    let header = mtp.read_range(&path, 0, 0x80).ok()?;
    let (off, len) = npdm_aci_location(&header)?;
    let aci = mtp.read_range(&path, off, len).ok()?;
    title_id_from_aci(&aci)
}

/// A game folder on the SD card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TitleEntry {
    pub title_id: Option<u64>,
    /// SD path without `sdmc:`, e.g. `/games/switch1/OCTOPATH TRAVELER II`.
    pub dir: String,
}

/// Lists the game folders (folders with an `exefs` folder) under `/games` and `/kanso/games`,
/// up to three levels deep, with their title ids.
pub fn list_titles(mtp: &mut UsbMtpBackend) -> Vec<TitleEntry> {
    fn walk(mtp: &mut UsbMtpBackend, dir: &str, depth: u32, out: &mut Vec<TitleEntry>) {
        let Ok(mut entries) = mtp.list_dir(dir) else {
            return;
        };
        if entries.iter().any(|e| e.is_dir && e.name == "exefs") {
            let title_id = read_title_id(mtp, dir);
            out.push(TitleEntry {
                title_id,
                dir: dir.to_string(),
            });
            return;
        }
        if depth >= 3 {
            return;
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for e in entries.into_iter().filter(|e| e.is_dir) {
            walk(mtp, &format!("{dir}/{}", e.name), depth + 1, out);
        }
    }
    let mut out = Vec::new();
    for root in GAME_ROOTS {
        walk(mtp, root, 0, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Lines copied from a real loader.log (a run that froze in OCTOPATH TRAVELER II).
    const HB_EARLY: &str = "[hb] 250ms shim_owner=0xcceb53c00 depth=1 presents=0 waits=22 wait_ms=21 waiting=0 | batch #0 done | total ms(n): cmds=0(0) sync=0(0) gfxpipe=0(0) comppipe=0(0) shader=0(0) upload=0KiB longest=0ms progs=0 texs=0";
    const HB_FROZEN: &str = "[hb] 72578ms shim_owner=0x10d24e3400 depth=1 presents=4 waits=9943 wait_ms=7268 waiting=3 | batch #11 running 63374ms in gfxpipe: buf 1/1 cmd 823/1031 DrawElements draws=52 | total ms(n): cmds=91(0) sync=0(0) gfxpipe=63364(17) comppipe=16(5) shader=279(1575) upload=39839KiB longest=69ms progs=1595 texs=200";
    const LOCK_DUMP: &str = "[hb] shim lock held by 0x10d24e3400 for 63s: thread dump";
    const THREAD_DUMP: &str = "[hb] thr=0x81ff cpu=260365ms pc=0x8002b18 lr=0x8002a10 x0=0x0 x1=0x0 fp=[13b61050, 9bb5590, 13ac76b4, 801e92c]";
    const LOG_START: &str = "STAGE_INIT: userAppInit ok\nSTAGE0: main argc=4 arg0=sdmc:/switch/kanso/kanso-loader.nro arg1=sdmc:/games/switch1/OCTOPATH TRAVELER II\nSTAGE1: pre-linker\n";

    fn frozen_log() -> String {
        format!(
            "{LOG_START}{HB_EARLY}\n[boot-wd] first frame after 9012ms, stopping\n{HB_FROZEN}\n{LOCK_DUMP}\n{THREAD_DUMP}\n"
        )
    }

    #[test]
    fn autolaunch_copy_matches_the_device_tests() {
        assert_eq!(
            parse_autolaunch_line(b"nro:  \t /switch/hb.nro \r\n"),
            Some(AutolaunchTarget::Nro("/switch/hb.nro".into()))
        );
        assert_eq!(
            parse_autolaunch_line(b"  \"/games/zelda\"  \nsecond line"),
            Some(AutolaunchTarget::GameDir("sdmc:/games/zelda".into()))
        );
        assert_eq!(
            parse_autolaunch_line(b"games/octopath"),
            Some(AutolaunchTarget::GameDir("sdmc:/games/octopath".into()))
        );
        assert_eq!(parse_autolaunch_line(b"   \t\r\n"), None);
        assert_eq!(parse_autolaunch_line(b"nro:   "), None);
        assert_eq!(parse_autolaunch_line(&[0xFF, 0xFE]), None);
    }

    #[test]
    fn autolaunch_line_for_a_game_folder() {
        let (line, dir) = autolaunch_line_for("sdmc:/games/switch1/OCTOPATH TRAVELER II/").unwrap();
        assert_eq!(line, "\"/games/switch1/OCTOPATH TRAVELER II\"\n");
        assert_eq!(dir, "/games/switch1/OCTOPATH TRAVELER II");
        assert_eq!(autolaunch_line_for("games/x").unwrap().1, "/games/x");
        assert!(autolaunch_line_for("/").is_err());
        assert!(autolaunch_line_for("nro:/switch/a.nro").is_err());
        assert!(autolaunch_line_for("/games/a\"b").is_err());
        assert!(autolaunch_line_for("/games/a\nb").is_err());
    }

    #[test]
    fn title_id_from_npdm_parts() {
        let mut npdm = [0u8; 0xA0];
        npdm[0..4].copy_from_slice(b"META");
        npdm[0x70..0x74].copy_from_slice(&0x80u32.to_le_bytes());
        npdm[0x74..0x78].copy_from_slice(&0x20u32.to_le_bytes());
        npdm[0x80..0x84].copy_from_slice(b"ACI0");
        npdm[0x90..0x98].copy_from_slice(&0x0100a3501946e000u64.to_le_bytes());
        let (off, len) = npdm_aci_location(&npdm[..0x80]).unwrap();
        assert_eq!((off, len), (0x80, 0x18));
        let aci = &npdm[off as usize..off as usize + len];
        assert_eq!(title_id_from_aci(aci), Some(0x0100a3501946e000));
        assert_eq!(format_title_id(title_id_from_aci(aci)), "0100a3501946e000");
        assert_eq!(npdm_aci_location(b"META"), None);
        assert_eq!(title_id_from_aci(&[0u8; 0x18]), None);
    }

    #[test]
    fn autotest_file_text() {
        let c = AutotestConfig {
            run_seconds: 20,
            timeout_seconds: 180,
            capture: true,
        };
        assert_eq!(
            c.file_text(),
            "run_seconds=20\ntimeout_seconds=180\ncapture=1\n"
        );
    }

    #[test]
    fn run_result_keys() {
        let r = parse_run_result(
            "status=done\ntitle=0100a3501946e000\nfirst_frame_ms=9012\npresents=1200\nelapsed_ms=29500\nreason=ran 20 s\nlast=batch #900 done\nmissing_nvn=nvnFoo, nvnBar\n",
        );
        assert_eq!(r.status.as_deref(), Some("done"));
        assert_eq!(r.title.as_deref(), Some("0100a3501946e000"));
        assert_eq!(r.first_frame_ms, Some(9012));
        assert_eq!(r.presents, Some(1200));
        assert_eq!(r.elapsed_ms, Some(29500));
        assert_eq!(r.last.as_deref(), Some("batch #900 done"));
        assert_eq!(r.stalled_ms, None);
        let names: Vec<&str> = r
            .missing_nvn
            .calls
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["nvnFoo", "nvnBar"]);
        assert!(r.missing_nvn.calls.iter().all(|c| c.calls.is_none()));
        // What the loader writes when no frame came.
        let r = parse_run_result("status=timeout_no_frame\nfirst_frame_ms=-1\nstalled_ms=180000\n");
        assert_eq!((r.first_frame_ms, r.stalled_ms), (None, Some(180_000)));
        assert!(r.missing_nvn.is_empty());
    }

    #[test]
    fn missing_nvn_with_counts_names_only_and_a_rest() {
        let call = |name: &str, calls| MissingNvnCall {
            name: name.into(),
            calls,
        };
        // The loader's form: name:calls, then +N for the names that did not fit.
        let m = parse_missing_nvn("nvnTextureGetSparseTileSize:12,nvnQueueFenceSync:3,+5");
        assert_eq!(
            m.calls,
            [
                call("nvnTextureGetSparseTileSize", Some(12)),
                call("nvnQueueFenceSync", Some(3))
            ]
        );
        assert_eq!(m.more, 5);
        assert_eq!(m.count_text(), "2+5");
        assert_eq!(
            m.list_text(),
            "nvnTextureGetSparseTileSize (12), nvnQueueFenceSync (3), +5 more"
        );
        // The older form (names only), mixed forms, spaces and a "+N more" tail.
        let m = parse_missing_nvn(" nvnFoo , nvnBar:7 ,, +2 more ");
        assert_eq!(m.calls, [call("nvnFoo", None), call("nvnBar", Some(7))]);
        assert_eq!(m.more, 2);
        assert_eq!(m.list_text(), "nvnFoo, nvnBar (7), +2 more");
        // A count that is not a number stays part of the name; nothing is dropped.
        let m = parse_missing_nvn("nn::gfx::Foo:x");
        assert_eq!(m.calls, [call("nn::gfx::Foo:x", None)]);
        assert_eq!(parse_missing_nvn("").count_text(), "-");
        assert!(parse_missing_nvn(" , ").is_empty());

        // In the classification, the table and the JSON.
        let c = classify(
            Some("status=done\npresents=900\nstalled_ms=0\nmissing_nvn=nvnFoo:12,nvnBar:3,+5\n"),
            None,
            None,
        );
        assert!(matches!(c.outcome, Outcome::Booted { .. }));
        assert_eq!(c.missing_nvn.calls.len(), 2);
        let rows = vec![
            SummaryRow {
                title_id: "0100a3501946e000".into(),
                folder: "OCTOPATH TRAVELER II".into(),
                device_dir: "/games/switch1/OCTOPATH TRAVELER II".into(),
                classification: c,
                wall_ms: 1,
                files: vec![],
            },
            SummaryRow {
                title_id: "0100000000010000".into(),
                folder: "none missing".into(),
                device_dir: "/games/none missing".into(),
                classification: classify(Some("status=done\n"), None, None),
                wall_ms: 1,
                files: vec![],
            },
        ];
        let t = markdown_table(&rows);
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].ends_with("| missing NVN |"));
        assert!(lines[2].ends_with("| 2+5 |"));
        assert!(lines[3].ends_with("| - |"));
        assert_eq!(
            missing_nvn_section(&rows),
            "## Missing NVN functions (calls)\n\n- 0100a3501946e000 OCTOPATH TRAVELER II: nvnFoo (12), nvnBar (3), +5 more\n"
        );
        assert_eq!(missing_nvn_section(&rows[1..]), "");
        let json = serde_json::to_string(&rows).unwrap();
        assert!(json.contains(
            "\"missing_nvn\":{\"calls\":[{\"name\":\"nvnFoo\",\"calls\":12},{\"name\":\"nvnBar\",\"calls\":3}],\"more\":5}"
        ));
    }

    #[test]
    fn status_done_with_a_stall_is_frozen_not_booted() {
        // The loader ends a frozen game by time and still says done.
        let text = "status=done\ntitle=0100a3501946e000\nfirst_frame_ms=9012\npresents=4\nelapsed_ms=29500\nreason=ran 20 s; no new frame for the last 20300 ms\nlast=batch #11 running 20100ms in gfxpipe: buf 1/1 cmd 823/1031 DrawElements draws=52\nstalled_ms=20300\n";
        let c = classify(Some(text), None, None);
        assert_eq!(
            c.outcome,
            Outcome::Frozen {
                at: "batch #11 running 20100ms in gfxpipe: buf 1/1 cmd 823/1031 DrawElements draws=52".into(),
                for_ms: Some(20_300)
            }
        );
        assert_eq!(c.source, ResultSource::RunResult);
        assert_eq!((c.first_frame_ms, c.presents), (Some(9012), Some(4)));
        assert_eq!(
            c.stopped_at.as_deref(),
            Some(
                "batch #11 running 20100ms in gfxpipe: buf 1/1 cmd 823/1031 DrawElements draws=52"
            )
        );
        // Without last= the reason says where.
        let c = classify(
            Some("status=done\npresents=4\nreason=ran 20 s\nstalled_ms=5000\n"),
            None,
            None,
        );
        assert_eq!(
            c.outcome,
            Outcome::Frozen {
                at: "ran 20 s".into(),
                for_ms: Some(5000)
            }
        );
        // Under the limit, and without the key (an older loader), done is booted.
        for text in [
            "status=done\npresents=900\nstalled_ms=4999\n",
            "status=done\npresents=900\nstalled_ms=0\n",
            "status=done\npresents=900\n",
        ] {
            let c = classify(Some(text), None, None);
            assert_eq!(
                c.outcome,
                Outcome::Booted {
                    first_frame_ms: None,
                    presents: Some(900)
                },
                "{text:?}"
            );
        }
        // No frame at all stays "no frame", however long the stall.
        let c = classify(
            Some(
                "status=timeout_no_frame\nfirst_frame_ms=-1\nreason=no frame in 180 s\nstalled_ms=180000\n",
            ),
            None,
            None,
        );
        assert_eq!(
            c.outcome,
            Outcome::NoFrame {
                reason: Some("no frame in 180 s".into())
            }
        );
    }

    // The end of a real loader.log: the last heartbeat, then a lock report after 1 s, and the log
    // stops in the middle of the thread dump.
    const HB_SHORT_BATCH: &str = "[hb] 9879ms shim_owner=0x1b0e8f3400 depth=1 presents=4 waits=9994 wait_ms=7210 waiting=3 | batch #11 running 684ms in gfxpipe: buf 1/1 cmd 111/1031 DrawElements draws=2 | total ms(n): cmds=50(0) sync=0(0) gfxpipe=686(6) comppipe=4(5) shader=277(1575) upload=34714KiB longest=30ms progs=1594 texs=200";
    const LOCK_DUMP_1S: &str = "[hb] shim lock held by 0x1b0e8f3400 for 1s: thread dump";
    const DUMP_LAST: &str = "[hb] thr=0x5881bd cpu=14ms pc=0x8002cc0 lr=0x8002c20 sp=0x2b8624ce30 x0=0x0 x1=0x0 fp=[a7accfc, 13b65ee8, 13b6c474]";

    #[test]
    fn a_log_that_ends_in_a_short_lock_report_is_not_a_freeze() {
        let log = format!(
            "{LOG_START}{HB_EARLY}\n{HB_SHORT_BATCH}\n{LOCK_DUMP_1S}\n{THREAD_DUMP}\n[ouncevk] pipe #11 gfx compiled in 966 ms (total 976 ms)\n{DUMP_LAST}\n"
        );
        for rr in [None, Some("status=running\ntitle=0100a3501946e000\n")] {
            let c = classify(rr, Some(&log), None);
            assert_eq!(
                c.outcome,
                Outcome::DiedSilently {
                    last_line: Some(DUMP_LAST.into())
                }
            );
            assert_eq!(
                c.stopped_at.as_deref(),
                Some(
                    "last heartbeat at 9879 ms: batch #11 running 684ms in gfxpipe: buf 1/1 cmd 111/1031 DrawElements draws=2"
                )
            );
            assert_eq!(c.presents, Some(4));
        }
        // From the limit on, the lock report alone is a freeze.
        let log = format!(
            "{LOG_START}{HB_SHORT_BATCH}\n[hb] shim lock held by 0x1b0e8f3400 for 7s: thread dump\n"
        );
        let c = classify(None, Some(&log), None);
        assert_eq!(
            c.outcome,
            Outcome::Frozen {
                at: "shim lock held by 0x1b0e8f3400 for 7s".into(),
                for_ms: Some(7000)
            }
        );
    }

    /// The text of the top-level function `name` in `src`, from its `fn` line to the closing
    /// brace in column 0, one trimmed line per line, without comment lines.
    fn fn_text(src: &str, name: &str) -> Option<String> {
        let mut out = String::new();
        let mut inside = false;
        for line in src.lines() {
            if !inside {
                let sig = line.strip_prefix("pub ").unwrap_or(line);
                if sig.starts_with(&format!("fn {name}(")) {
                    inside = true;
                    out.push_str(sig);
                    out.push('\n');
                }
                continue;
            }
            if line == "}" {
                out.push_str("}\n");
                return Some(out);
            }
            let t = line.trim();
            if !t.is_empty() && !t.starts_with("//") {
                out.push_str(t);
                out.push('\n');
            }
        }
        None
    }

    /// The round-trip check in `autolaunch_line_for` uses this file's copy of the menu's parser,
    /// so it protects only as long as the copy is the same as the original. This test reads the
    /// device sources and fails when one side changed.
    #[test]
    fn autolaunch_copy_is_the_same_text_as_the_device_source() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let read = |rel: &str| {
            let p = root.join(rel);
            std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("reading {}: {e}", p.display()))
        };
        let me = include_str!("testrun.rs");
        let pairs = [
            (
                "crates/kanso-switch/src/sys.rs",
                "parse_autolaunch_line",
                "parse_autolaunch_line",
            ),
            (
                "crates/kanso-switch/src/fs.rs",
                "to_sd_path",
                "device_sd_path",
            ),
        ];
        for (file, device_fn, host_fn) in pairs {
            let device = fn_text(&read(file), device_fn)
                .unwrap_or_else(|| panic!("{device_fn} not found in {file}"))
                .replace("core::str::", "std::str::")
                .replace("to_sd_path", "device_sd_path");
            let host = fn_text(me, host_fn).expect("the copy is in this file");
            assert_eq!(
                host, device,
                "{host_fn} in testrun.rs is no longer the same as {device_fn} in {file}: copy the change"
            );
        }
    }

    #[test]
    fn heartbeat_lines() {
        let h = parse_heartbeat(HB_FROZEN).unwrap();
        assert_eq!(h.t_ms, 72578);
        assert_eq!(h.presents, Some(4));
        assert_eq!(h.running_ms, Some(63374));
        assert_eq!(
            h.activity,
            "batch #11 running 63374ms in gfxpipe: buf 1/1 cmd 823/1031 DrawElements draws=52"
        );
        let e = parse_heartbeat(HB_EARLY).unwrap();
        assert_eq!((e.presents, e.running_ms), (Some(0), None));
        assert_eq!(e.activity, "batch #0 done");
        assert_eq!(parse_heartbeat("[hb] start rc=0x0"), None);
        assert_eq!(parse_heartbeat(THREAD_DUMP), None);
        assert_eq!(parse_heartbeat(LOCK_DUMP), None);
    }

    #[test]
    fn status_done_is_booted() {
        let c = classify(
            Some("status=done\nfirst_frame_ms=9012\npresents=1200\nlast=batch #900 done\n"),
            Some(&frozen_log()),
            None,
        );
        assert_eq!(
            c.outcome,
            Outcome::Booted {
                first_frame_ms: Some(9012),
                presents: Some(1200)
            }
        );
        assert_eq!(c.source, ResultSource::RunResult);
        assert_eq!(c.stopped_at.as_deref(), Some("batch #900 done"));
    }

    #[test]
    fn status_running_with_a_stuck_batch_is_frozen() {
        let c = classify(
            Some("status=running\ntitle=0100a3501946e000\n"),
            Some(&frozen_log()),
            None,
        );
        assert_eq!(c.source, ResultSource::RunResultStillRunning);
        assert_eq!(
            c.outcome,
            Outcome::Frozen {
                at: "batch #11 running 63374ms in gfxpipe: buf 1/1 cmd 823/1031 DrawElements draws=52".into(),
                for_ms: Some(63374)
            }
        );
        assert_eq!(c.presents, Some(4));
        assert_eq!(c.first_frame_ms, Some(9012));
    }

    #[test]
    fn missing_result_with_only_a_lock_dump_is_frozen() {
        let log = format!(
            "{LOG_START}[hb] 9000ms shim_owner=0x10d24e3400 depth=1 presents=4 waits=1 wait_ms=0 waiting=1 | batch #3 done | total ms(n): cmds=1(0)\n{LOCK_DUMP}\n{THREAD_DUMP}\n"
        );
        let c = classify(None, Some(&log), None);
        assert_eq!(c.source, ResultSource::NoRunResult);
        assert_eq!(
            c.outcome,
            Outcome::Frozen {
                at: "shim lock held by 0x10d24e3400 for 63s".into(),
                for_ms: Some(63_000)
            }
        );
    }

    #[test]
    fn missing_result_without_signs_died_silently() {
        let c = classify(None, Some(&format!("{LOG_START}{HB_EARLY}\n")), None);
        assert_eq!(
            c.outcome,
            Outcome::DiedSilently {
                last_line: Some(one_line(HB_EARLY, 200))
            }
        );
        let c = classify(None, None, None);
        assert_eq!(c.outcome, Outcome::DiedSilently { last_line: None });
    }

    const CRASH: &str = "CRASH DataAbort (desc=0x100) esr=0x92000006 far=0x0 pc=0x9bb5510 lr=0x9bb5500 sp=0x50de527010\nCRASH x0=0x0 x1=0x1 x2=0x2 x3=0x3\nCRASH fp=0x50de527100\nCRASH bt=[main+0x510 <- main+0x500 <- sdk+0x1234]\n";

    #[test]
    fn crash_log_summary_and_classification() {
        assert_eq!(
            crash_summary(CRASH).as_deref(),
            Some("DataAbort pc=0x9bb5510 far=0x0 at main+0x510")
        );
        let c = classify(Some("status=crash\nreason=exception\n"), None, Some(CRASH));
        assert_eq!(
            c.outcome,
            Outcome::Crashed {
                at: "DataAbort pc=0x9bb5510 far=0x0 at main+0x510".into()
            }
        );
        // The process died before the loader could update run.result.
        let c = classify(Some("status=running\n"), Some(&frozen_log()), Some(CRASH));
        assert!(matches!(c.outcome, Outcome::Crashed { .. }));
        assert_eq!(c.source, ResultSource::RunResultStillRunning);
    }

    #[test]
    fn fatal_no_frame_and_exit() {
        let c = classify(Some("status=fatal\nreason=main.npdm missing\n"), None, None);
        assert_eq!(
            c.outcome,
            Outcome::LoaderError {
                reason: "main.npdm missing".into()
            }
        );
        let log =
            format!("{LOG_START}FATAL: Missing game folder argument — Launch a game from Kanso.\n");
        let c = classify(None, Some(&log), None);
        assert_eq!(
            c.outcome,
            Outcome::LoaderError {
                reason: "Missing game folder argument — Launch a game from Kanso.".into()
            }
        );
        let c = classify(
            Some(
                "status=timeout_no_frame\nreason=no frame in 180 s\nlast=batch #2 running 170000ms in sync\n",
            ),
            None,
            None,
        );
        assert_eq!(
            c.outcome,
            Outcome::NoFrame {
                reason: Some("no frame in 180 s".into())
            }
        );
        assert_eq!(
            c.stopped_at.as_deref(),
            Some("batch #2 running 170000ms in sync")
        );
        let c = classify(Some("status=exit\npresents=33\n"), None, None);
        assert_eq!(c.outcome, Outcome::GameExited { presents: Some(33) });
    }

    #[test]
    fn table_has_one_row_per_title_and_escapes_pipes() {
        let rows = vec![
            SummaryRow {
                title_id: "0100a3501946e000".into(),
                folder: "OCTOPATH TRAVELER II".into(),
                device_dir: "/games/switch1/OCTOPATH TRAVELER II".into(),
                classification: classify(Some("status=running\n"), Some(&frozen_log()), None),
                wall_ms: 1,
                files: vec![],
            },
            SummaryRow {
                title_id: "0100000000010000".into(),
                folder: "a|b".into(),
                device_dir: "/games/a|b".into(),
                classification: Classification::host(Outcome::DeviceLost {
                    note: "not back after 270 s".into(),
                }),
                wall_ms: 1,
                files: vec![],
            },
        ];
        let t = markdown_table(&rows);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[2].contains("| frozen (63.4 s) (run.result: running) | 9.0 s | 4 |"));
        assert!(lines[3].contains("a\\|b"));
        assert!(lines[3].contains("device lost"));
        let json = serde_json::to_string(&rows).unwrap();
        assert!(json.contains("\"kind\":\"frozen\""));
    }

    #[test]
    fn run_folder_per_title_and_where_the_files_of_a_run_are() {
        assert_eq!(
            run_dir(0x0100_A350_1946_E000),
            "/kanso/logs/0100a3501946e000"
        );
        assert_eq!(
            parse_last_run("0100A3501946E000\n"),
            Some(0x0100_A350_1946_E000)
        );
        assert_eq!(
            parse_last_run("0100a3501946e000"),
            Some(0x0100_A350_1946_E000)
        );
        assert_eq!(parse_last_run("12\n"), None);
        assert_eq!(parse_last_run(""), None);
        // The loader knew the title id: the files are in its run folder.
        assert_eq!(
            run_files_dir(false, Some(0x10)),
            "/kanso/logs/0000000000000010"
        );
        // /kanso/loader.log is there: the run ended before the loader knew the title id.
        assert_eq!(run_files_dir(true, Some(0x10)), "/kanso");
        assert_eq!(run_files_dir(false, None), "/kanso");
        assert!(root_log_starts_a_run(
            "STAGE_INIT: userAppInit ok\nSTAGE0: main\n"
        ));
        assert!(root_log_starts_a_run("\nSTAGE0: main argc=4\n"));
        assert!(!root_log_starts_a_run(
            "STAGE1: pre-linker\nSTAGE_OVK: init done ok=1\n"
        ));
        assert!(!root_log_starts_a_run(""));
    }

    #[test]
    fn locate_run_files_reads_last_txt_and_prefers_an_early_log() {
        let root =
            std::env::temp_dir().join(format!("kanso_testrun_locate_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("kanso/logs/0100000000001000")).unwrap();
        std::fs::write(root.join("kanso/logs/last.txt"), "0100000000001000\n").unwrap();
        let mut sd = crate::storage::SdCardBackend::open(&root).unwrap();
        assert_eq!(
            locate_run_files(&mut sd, None),
            "/kanso/logs/0100000000001000"
        );
        assert_eq!(
            locate_run_files(&mut sd, Some(0x20)),
            "/kanso/logs/0000000000000020"
        );
        // Run mario28: the loader's later breadcrumbs made /kanso/loader.log again after the move. The run
        // folder still has the run.
        std::fs::write(
            root.join("kanso/loader.log"),
            "STAGE1: pre-linker\nSTAGE_OVK: init start\nSTAGE_OVK: init done ok=1\n",
        )
        .unwrap();
        assert_eq!(
            locate_run_files(&mut sd, None),
            "/kanso/logs/0100000000001000"
        );
        // A run that ended before the loader knew the title id starts the file anew.
        std::fs::write(
            root.join("kanso/loader.log"),
            "STAGE_INIT: userAppInit ok\nSTAGE0: main\n",
        )
        .unwrap();
        assert_eq!(locate_run_files(&mut sd, None), "/kanso");
        std::fs::write(root.join("kanso/loader.log"), "STAGE0: main\n").unwrap();
        assert_eq!(locate_run_files(&mut sd, None), "/kanso");
        let _ = std::fs::remove_dir_all(&root);
    }

    const CRASH_AT_START: &str = "CRASH DataAbort (desc=0x100) esr=0x92000006 far=0x8 pc=0x9bb5510 lr=0x9bb5500 sp=0x1\nCRASH bt=[main+0x510 <- main+0x500]\nCRASH last_svc thread=this name=MapMemory n=0x4 from=sdk+0x40 since=0\n";

    #[test]
    fn a_crash_at_start_has_place_svc_and_last_lines_in_the_table() {
        let log = format!("{LOG_START}{HB_EARLY}\n[svc] first MapMemory (0x4) x0=0x1 x1=0x2\n");
        let c = classify(Some("status=crash\n"), Some(&log), Some(CRASH_AT_START));
        assert!(matches!(c.outcome, Outcome::Crashed { .. }));
        let f = c.crash.clone().unwrap();
        assert_eq!(f.at.as_deref(), Some("main+0x510"));
        assert_eq!(
            c.last_log_lines.last().map(String::as_str),
            Some("[svc] first MapMemory (0x4) x0=0x1 x1=0x2")
        );
        assert!(!c.last_log_lines.iter().any(|l| l.starts_with("[hb] 250ms")));
        let rows = vec![SummaryRow {
            title_id: "0100000000001000".into(),
            folder: "Game".into(),
            device_dir: "/games/switch1/Game".into(),
            classification: c,
            wall_ms: 1,
            files: vec![],
        }];
        let t = markdown_table(&rows);
        let row = t.lines().nth(2).unwrap();
        assert!(
            row.contains("| DataAbort at main+0x510 (far=0x8) |"),
            "{row}"
        );
        assert!(
            row.contains("| MapMemory (0x4) from sdk+0x40, the last SVC of the process |"),
            "{row}"
        );
        assert!(
            row.contains("STAGE1: pre-linker<br>[svc] first MapMemory"),
            "{row}"
        );
        assert_eq!(
            row.matches(" | ").count() + 2,
            t.lines().next().unwrap().matches('|').count()
        );
        let sec = crash_section(&rows);
        assert!(sec.starts_with("## Runs that did not boot"));
        assert!(sec.contains("- crash at: DataAbort at main+0x510 (far=0x8)"));
        assert!(sec.contains("- called from: main+0x500"));
        assert!(sec.contains("```text\nSTAGE_INIT: userAppInit ok\n"));
        let json = serde_json::to_string(&rows).unwrap();
        assert!(json.contains(
            "\"last_svc\":\"MapMemory (0x4) from sdk+0x40, the last SVC of the process\""
        ));
    }

    #[test]
    fn a_booted_run_has_no_crash_columns_and_no_section() {
        let log = format!("{LOG_START}[boot-wd] first frame after 900ms, stopping\n");
        let c = classify(Some("status=done\npresents=100\n"), Some(&log), None);
        assert!(c.last_log_lines.is_empty());
        assert_eq!(c.crash, None);
        let rows = vec![SummaryRow {
            title_id: "0100000000001000".into(),
            folder: "Game".into(),
            device_dir: "/games/switch1/Game".into(),
            classification: c,
            wall_ms: 1,
            files: vec![],
        }];
        assert!(
            markdown_table(&rows)
                .lines()
                .nth(2)
                .unwrap()
                .ends_with("| - | - | - | - |")
        );
        assert_eq!(crash_section(&rows), "");
    }

    #[test]
    fn a_silent_death_at_start_keeps_the_last_lines() {
        let log = format!("{LOG_START}[svc] refused CreateEvent (0x45)\n");
        let c = classify(Some("status=running\n"), Some(&log), None);
        assert!(matches!(c.outcome, Outcome::DiedSilently { .. }));
        assert_eq!(
            c.last_log_lines.last().map(String::as_str),
            Some("[svc] refused CreateEvent (0x45)")
        );
        let rows = vec![SummaryRow {
            title_id: "t".into(),
            folder: "f".into(),
            device_dir: "/d".into(),
            classification: c,
            wall_ms: 1,
            files: vec![],
        }];
        let sec = crash_section(&rows);
        assert!(sec.contains("(died silently)"));
        assert!(!sec.contains("crash at"));
        assert!(sec.contains("[svc] refused CreateEvent (0x45)"));
    }
}
