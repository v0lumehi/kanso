//! `kanso-run`: runs a list of games on the Switch 2 with no hands on the console and writes a
//! result table.
//!
//! ```text
//! kanso-run [--run-seconds 20] [--timeout-seconds 180] [--grace-seconds 90] [--out <dir>]
//!           [--no-capture] [<title id or device dir> ...]
//! ```
//!
//! For each game: wait for the Kanso menu, remove the old result files, write `/kanso/autotest`
//! and `/kanso/autolaunch.txt`, wait until the game has started (MTP gone) and until the menu is
//! back, copy the result files to `<out>/<title id>/` and classify the run. At the end it writes
//! `<out>/summary.md` and `<out>/summary.json` and removes `/kanso/autotest`.
//!
//! The loader writes the files of a run to `/kanso/logs/<title id>/` once it knows the title id,
//! and to `/kanso/` when the run ends before that (a crash at the very start). The runner takes
//! them from where this run left them (`testrun::run_files_dir`). Games are run one after the
//! other; a crash at start goes into the table with the crash place as module+offset, the last
//! SVC and the last log lines.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

use kanso_sync::storage::{StorageBackend, UsbMtpBackend, normalize_sd_path};
use kanso_sync::testrun::{
    self, AutotestConfig, Classification, Outcome, SummaryRow, TitleEntry, WaitEnd,
};

const USAGE: &str = "usage: kanso-run [--run-seconds 20] [--timeout-seconds 180] [--grace-seconds 90] [--out <dir>] [--no-capture] [<title id or device dir> ...]

Runs each game on the Switch 2 from the Kanso menu, with the loader's test mode, and writes
<out>/summary.md and <out>/summary.json. With no games given, it runs all games that
`kanso-sd titles` lists.

  --run-seconds <n>      how long a game runs after its first frame (default 20)
  --timeout-seconds <n>  hard limit per game from the loader start (default 180)
  --grace-seconds <n>    extra time for the way back to the menu (default 90)
  --out <dir>            result folder (default <repo>/build/runs/<YYYY-MM-DD-HHMM>)
  --no-capture           do not save a frame (frame.bmp)

Exit code: 0 when all runs finished, 2 when the Switch 2 did not come back, 130 when stopped
with Ctrl-C, 1 on other errors.";

/// How long the runner waits for the menu at the start and between games.
const MENU_WAIT: Duration = Duration::from_secs(120);
/// How long the menu may take to start the game after autolaunch.txt is written.
const LAUNCH_WAIT: Duration = Duration::from_secs(30);

/// Removed before each run, so a file found after the run belongs to it: the loader's files in
/// `/kanso/` and the pointer to the last run. The same files in the title's run folder are removed
/// too (see `prepare_and_launch`); its `prev/` stays.
const CLEAR_FILES: [&str; 6] = [
    testrun::RUN_RESULT_PATH,
    testrun::CRASH_LOG_PATH,
    testrun::FRAME_PATH,
    testrun::LOADER_LOG_PATH,
    testrun::MESA_LOG_PATH,
    testrun::LAST_RUN_PATH,
];

static STOP: AtomicBool = AtomicBool::new(false);

fn stop_requested() -> bool {
    STOP.load(Ordering::SeqCst)
}

#[cfg(unix)]
mod sig {
    use super::STOP;
    use std::sync::atomic::Ordering;

    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
        fn write(fd: i32, buf: *const std::ffi::c_void, count: usize) -> isize;
        fn _exit(code: i32) -> !;
    }

    const FIRST: &str = "\nkanso-run: stopping after the current step (a USB step can take up to 2 minutes); press Ctrl-C again to end at once\n";
    const SECOND: &str = "\nkanso-run: ended at once; /kanso/autotest may still be on the SD card, remove it with: kanso-sd rm /kanso/autotest\n";

    extern "C" fn on_signal(_sig: i32) {
        // The first Ctrl-C asks for a clean stop; a second one ends the process at once. Only
        // `write` and `_exit` here: both are safe in a signal handler.
        let second = STOP.swap(true, Ordering::SeqCst);
        let msg = if second { SECOND } else { FIRST };
        unsafe {
            write(2, msg.as_ptr().cast(), msg.len());
            if second {
                _exit(130)
            }
        }
    }

    pub fn install() {
        let h = on_signal as extern "C" fn(i32) as usize;
        // SIGHUP = 1, SIGINT = 2, SIGTERM = 15 on macOS and Linux.
        unsafe {
            signal(1, h);
            signal(2, h);
            signal(15, h);
        }
    }
}

#[cfg(not(unix))]
mod sig {
    pub fn install() {}
}

struct Options {
    autotest: AutotestConfig,
    grace_seconds: u32,
    out: Option<PathBuf>,
    targets: Vec<String>,
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        autotest: AutotestConfig {
            run_seconds: 20,
            timeout_seconds: 180,
            capture: true,
        },
        grace_seconds: 90,
        out: None,
        targets: Vec::new(),
    };
    let mut it = args.iter();
    let num = |it: &mut std::slice::Iter<'_, String>, name: &str| -> Result<u32, String> {
        let v = it.next().ok_or(format!("{name} needs a number"))?;
        v.parse::<u32>()
            .map_err(|e| format!("bad number for {name}: {v} ({e})"))
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => return Err(String::new()),
            "--run-seconds" => o.autotest.run_seconds = num(&mut it, a)?,
            "--timeout-seconds" => o.autotest.timeout_seconds = num(&mut it, a)?,
            "--grace-seconds" => o.grace_seconds = num(&mut it, a)?,
            "--no-capture" => o.autotest.capture = false,
            "--out" => o.out = Some(PathBuf::from(it.next().ok_or("--out needs a folder")?)),
            _ if a.starts_with("--") => return Err(format!("unknown option {a}")),
            _ => o.targets.push(a.clone()),
        }
    }
    if o.autotest.timeout_seconds == 0 {
        return Err(String::from("--timeout-seconds must be more than 0"));
    }
    Ok(o)
}

/// The repo root: three folders above this crate's manifest, else the first folder above the
/// current folder that holds `companion/` and `.git`.
fn repo_root() -> Option<PathBuf> {
    let looks_right = |p: &Path| p.join("companion").is_dir() && p.join(".git").exists();
    let from_manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    if looks_right(&from_manifest) {
        return from_manifest.canonicalize().ok();
    }
    let mut dir = std::env::current_dir().ok()?;
    loop {
        if looks_right(&dir) {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// Local time as `YYYY-MM-DD-HHMM` (from `date`; UTC when `date` is not there).
fn timestamp() -> String {
    if let Ok(out) = std::process::Command::new("date")
        .arg("+%Y-%m-%d-%H%M")
        .output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if s.len() == 15 {
            return s;
        }
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}-{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

fn is_title_id(s: &str) -> bool {
    s.len() == 16 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Turns the arguments into game folders. A title id is looked up in the folder list.
fn resolve_targets(
    mtp: &mut UsbMtpBackend,
    targets: &[String],
    all: &[TitleEntry],
) -> Result<Vec<TitleEntry>, String> {
    if targets.is_empty() {
        return Ok(all.to_vec());
    }
    let mut out = Vec::new();
    for t in targets {
        if is_title_id(t) {
            let id = u64::from_str_radix(t, 16).map_err(|e| e.to_string())?;
            let hits: Vec<&TitleEntry> = all.iter().filter(|e| e.title_id == Some(id)).collect();
            match hits.as_slice() {
                [] => return Err(format!("no game folder with title id {t}")),
                [one] => out.push((*one).clone()),
                [first, ..] => {
                    eprintln!(
                        "kanso-run: {t} is in {} folders; using {}",
                        hits.len(),
                        first.dir
                    );
                    out.push((*first).clone());
                }
            }
        } else {
            testrun::autolaunch_line_for(t)?;
            let dir = normalize_sd_path(t);
            let title_id = all
                .iter()
                .find(|e| e.dir == dir)
                .and_then(|e| e.title_id)
                .or_else(|| testrun::read_title_id(mtp, &dir));
            out.push(TitleEntry { title_id, dir });
        }
    }
    Ok(out)
}

fn folder_name(dir: &str) -> String {
    dir.rsplit('/').next().unwrap_or(dir).to_string()
}

/// A folder name for the results of one game: the title id, else the folder name.
fn result_dir_name(t: &TitleEntry, used: &mut Vec<String>) -> String {
    let base = match t.title_id {
        Some(id) => format!("{id:016x}"),
        None => folder_name(&t.dir)
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect(),
    };
    let mut name = base.clone();
    let mut n = 2;
    while used.contains(&name) {
        name = format!("{base}-{n}");
        n += 1;
    }
    used.push(name.clone());
    name
}

#[derive(Serialize)]
struct Summary<'a> {
    started: &'a str,
    autotest: AutotestConfig,
    grace_seconds: u32,
    device_lost: bool,
    interrupted: bool,
    rows: &'a [SummaryRow],
}

fn write_summary(out: &Path, s: &Summary<'_>) -> Result<(), String> {
    let mut md = format!(
        "# Kanso test run {}\n\nrun_seconds={} timeout_seconds={} capture={} grace_seconds={}\n\n{}",
        s.started,
        s.autotest.run_seconds,
        s.autotest.timeout_seconds,
        u8::from(s.autotest.capture),
        s.grace_seconds,
        testrun::markdown_table(s.rows)
    );
    for section in [
        testrun::crash_section(s.rows),
        testrun::missing_nvn_section(s.rows),
    ] {
        if !section.is_empty() {
            md.push('\n');
            md.push_str(&section);
        }
    }
    std::fs::write(out.join("summary.md"), md).map_err(|e| format!("writing summary.md: {e}"))?;
    let json = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    std::fs::write(out.join("summary.json"), json).map_err(|e| format!("writing summary.json: {e}"))
}

/// Copies the result files of one run into `dir`. Returns the texts the classification needs
/// and the names of the copied files.
struct Pulled {
    run_result: Option<String>,
    loader_log: Option<String>,
    crash_log: Option<String>,
    files: Vec<String>,
}

/// The loader's record file of a title: the shader keys the game asked for that are not in its pack.
const SHADER_GAPS_FILE: &str = "shader_gaps.txt";

/// The folder the loader keeps for a title (`/kanso/<title id>`). The loader chooses the case of the hex
/// digits, so the folder is looked up, not built.
fn title_folder(mtp: &mut UsbMtpBackend, title_id: Option<u64>) -> Option<String> {
    let tid = format!("{:016x}", title_id?);
    let dirs = mtp.list_dir("/kanso").ok()?;
    let hit = dirs.into_iter().find(|e| e.is_dir && e.name.eq_ignore_ascii_case(&tid))?;
    Some(format!("/kanso/{}", hit.name))
}

/// Copies one optional file of a run into `dir`. Returns its bytes when it was there.
fn pull_one(mtp: &mut UsbMtpBackend, sd: &str, dir: &Path, files: &mut Vec<String>) -> Option<Vec<u8>> {
    if !mtp.exists(sd) {
        return None;
    }
    let data = match mtp.read_file(sd) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("kanso-run: could not copy {sd}: {e}");
            return None;
        }
    };
    let name = folder_name(sd);
    if let Err(e) = std::fs::write(dir.join(&name), &data) {
        eprintln!("kanso-run: could not write {}: {e}", dir.join(&name).display());
    }
    files.push(name);
    Some(data)
}

fn pull_results(mtp: &mut UsbMtpBackend, dir: &Path, title_id: Option<u64>) -> Pulled {
    let mut p = Pulled {
        run_result: None,
        loader_log: None,
        crash_log: None,
        files: Vec::new(),
    };
    // Without the title id of the game folder: the one the loader wrote to last.txt (removed before
    // the launch, so it is this run's).
    let from = testrun::locate_run_files(mtp, title_id);
    eprintln!("  files of the run: {from}/");
    for name in testrun::RUN_FILE_NAMES {
        let Some(data) = pull_one(mtp, &format!("{from}/{name}"), dir, &mut p.files) else {
            continue;
        };
        let text = || Some(String::from_utf8_lossy(&data).into_owned());
        match name {
            "run.result" => p.run_result = text(),
            "loader.log" => p.loader_log = text(),
            "crash.log" => p.crash_log = text(),
            _ => {}
        }
    }
    // The menu's log of the launch is always in /kanso/.
    let _ = pull_one(mtp, testrun::LAUNCH_LOG_PATH, dir, &mut p.files);
    if let Some(folder) = title_folder(mtp, title_id) {
        let _ = pull_one(mtp, &format!("{folder}/{SHADER_GAPS_FILE}"), dir, &mut p.files);
    }
    p
}

/// Prepares the SD card and writes autolaunch.txt.
fn prepare_and_launch(
    mtp: &mut UsbMtpBackend,
    autotest: &AutotestConfig,
    dir: &str,
    title_id: Option<u64>,
) -> Result<(), String> {
    for f in CLEAR_FILES {
        mtp.remove_file(f)?;
    }
    // The files of the title's last run: the loader moves them to prev/ at the start, but a run
    // that ends before the loader knows the title id leaves them, and then they must not pass for
    // this run's. remove_file does nothing for a file that is not there.
    if let Some(id) = title_id {
        let run_dir = testrun::run_dir(id);
        for name in testrun::RUN_FILE_NAMES {
            mtp.remove_file(&format!("{run_dir}/{name}"))?;
        }
    }
    // The record file of an earlier run must not pass for this run's.
    if let Some(folder) = title_folder(mtp, title_id) {
        mtp.remove_file(&format!("{folder}/{SHADER_GAPS_FILE}"))?;
    }
    mtp.mkdir_all("/kanso")?;
    mtp.remove_file(testrun::AUTOTEST_PATH)?;
    mtp.write_file_bytes(testrun::AUTOTEST_PATH, autotest.file_text().as_bytes())?;
    testrun::push_autolaunch(mtp, dir)?;
    Ok(())
}

/// What happened to one game, and whether the whole run must stop.
enum Step {
    Done(Classification),
    /// The Switch 2 did not come back: stop everything.
    Lost(Classification),
    /// Ctrl-C.
    Stopped(Classification),
}

/// Runs one game. `mtp` holds an open session on entry; on return it holds one again when the
/// device is back.
fn run_one(mtp: &mut Option<UsbMtpBackend>, o: &Options, t: &TitleEntry, res_dir: &Path) -> Step {
    let stop = stop_requested;
    let Some(m) = mtp.as_mut() else {
        return Step::Lost(Classification::host(Outcome::DeviceLost {
            note: String::from("no MTP session before the launch"),
        }));
    };
    if let Err(e) = prepare_and_launch(m, &o.autotest, &t.dir, t.title_id) {
        // The session may be broken; get a fresh one for the next game.
        *mtp = None;
        let _ = std::fs::write(res_dir.join("runner-error.txt"), &e);
        let back = testrun::wait_for_device(MENU_WAIT, &stop);
        let stopped = matches!(back, Err(WaitEnd::Interrupted));
        *mtp = back.ok();
        // The upload of autolaunch.txt may be what failed, with the file on the card: take it
        // away so the menu does not start this game in the middle of the next one.
        let removed = mtp
            .as_mut()
            .is_some_and(|m| m.remove_file(testrun::AUTOLAUNCH_PATH).is_ok());
        let note = if removed {
            String::new()
        } else {
            format!("; {} may still be on the SD card", testrun::AUTOLAUNCH_PATH)
        };
        let c = Classification::host(Outcome::NotStarted {
            reason: format!("preparing the SD card failed: {e}{note}"),
        });
        return if stopped {
            Step::Stopped(c)
        } else if mtp.is_some() {
            Step::Done(c)
        } else {
            Step::Lost(c)
        };
    }
    // Close the session so the menu sees an idle MTP server.
    *mtp = None;
    let launched = Instant::now();
    match testrun::wait_until_gone(LAUNCH_WAIT, &stop) {
        Ok(()) => {}
        Err(end) => {
            // The menu did not take the file: take it away so it does not fire later.
            let back = testrun::wait_for_device(Duration::from_secs(20), &|| false);
            let removed = match back {
                Ok(mut m) => {
                    let r = m.remove_file(testrun::AUTOLAUNCH_PATH).is_ok();
                    *mtp = Some(m);
                    r
                }
                Err(_) => false,
            };
            let note = if removed {
                String::new()
            } else {
                format!("; {} may still be on the SD card", testrun::AUTOLAUNCH_PATH)
            };
            return match end {
                WaitEnd::Interrupted => Step::Stopped(Classification::host(Outcome::Interrupted {
                    note: format!("stopped before the game started{note}"),
                })),
                WaitEnd::Timeout => Step::Done(Classification::host(Outcome::NotStarted {
                    reason: format!(
                        "the menu did not start the game within {} s{note}",
                        LAUNCH_WAIT.as_secs()
                    ),
                })),
            };
        }
    }
    eprintln!(
        "  started after {:.1} s; waiting for the menu",
        launched.elapsed().as_secs_f64()
    );
    let limit =
        Duration::from_secs(u64::from(o.autotest.timeout_seconds) + u64::from(o.grace_seconds));
    let left = limit.saturating_sub(launched.elapsed());
    match testrun::wait_for_device(left, &stop) {
        Ok(m) => *mtp = Some(m),
        Err(WaitEnd::Timeout) => {
            return Step::Lost(Classification::host(Outcome::DeviceLost {
                note: format!(
                    "not back in the menu {} s after the launch",
                    limit.as_secs()
                ),
            }));
        }
        Err(WaitEnd::Interrupted) => {
            return Step::Stopped(Classification::host(Outcome::Interrupted {
                note: String::from("stopped while the game ran"),
            }));
        }
    }
    let m = mtp.as_mut().expect("set above");
    let p = pull_results(m, res_dir, t.title_id);
    let mut c = testrun::classify(
        p.run_result.as_deref(),
        p.loader_log.as_deref(),
        p.crash_log.as_deref(),
    );
    if p.loader_log.is_none() && p.run_result.is_none() {
        c.stopped_at
            .get_or_insert_with(|| String::from("no loader.log and no run.result"));
    }
    Step::Done(c)
}

const LOST_HELP: &str = "The Switch 2 did not come back to the Kanso menu.
A person must close the game on the console and open Kanso again.
Then remove the test settings with:  kanso-sd rm /kanso/autotest
(else the next game started by hand also runs in test mode).";

fn run(args: &[String]) -> Result<ExitCode, String> {
    let o = parse_args(args).map_err(|e| {
        if e.is_empty() {
            e
        } else {
            format!("{e}\n\n{USAGE}")
        }
    })?;
    sig::install();
    // A panic skips the cleanup at the end: say that the test settings may still be there.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        eprintln!(
            "kanso-run: stopped by an internal error; {} may still be on the SD card, remove it with: kanso-sd rm {}",
            testrun::AUTOTEST_PATH,
            testrun::AUTOTEST_PATH
        );
    }));
    let stop = stop_requested;
    let started = timestamp();
    let out = match &o.out {
        Some(p) => p.clone(),
        None => repo_root()
            .ok_or("cannot find the repo root; give --out <dir>")?
            .join("build/runs")
            .join(&started),
    };
    std::fs::create_dir_all(&out).map_err(|e| format!("creating {}: {e}", out.display()))?;
    eprintln!("kanso-run: results go to {}", out.display());

    eprintln!("kanso-run: waiting for the Kanso menu (MTP)...");
    let mut mtp = match testrun::wait_for_device(MENU_WAIT, &stop) {
        Ok(m) => Some(m),
        Err(WaitEnd::Interrupted) => return Ok(ExitCode::from(130)),
        Err(WaitEnd::Timeout) => {
            return Err(format!(
                "the Switch 2 did not serve MTP within {} s; open Kanso and connect USB",
                MENU_WAIT.as_secs()
            ));
        }
    };
    let jobs = {
        let m = mtp.as_mut().expect("set above");
        let all = testrun::list_titles(m);
        let jobs = resolve_targets(m, &o.targets, &all);
        match jobs {
            Ok(j) => j,
            Err(e) => {
                let _ = m.remove_file(testrun::AUTOTEST_PATH);
                return Err(e);
            }
        }
    };
    if jobs.is_empty() {
        return Err(String::from(
            "no game folders found under /games or /kanso/games",
        ));
    }

    let mut rows: Vec<SummaryRow> = Vec::new();
    let mut used = Vec::new();
    let (mut lost, mut interrupted) = (false, false);
    let mut failed: Option<String> = None;
    for (i, t) in jobs.iter().enumerate() {
        if stop_requested() {
            interrupted = true;
            break;
        }
        let tid = testrun::format_title_id(t.title_id);
        eprintln!("[{}/{}] {tid} {}", i + 1, jobs.len(), t.dir);
        let res_dir = out.join(result_dir_name(t, &mut used));
        if let Err(e) = std::fs::create_dir_all(&res_dir) {
            failed = Some(format!("creating {}: {e}", res_dir.display()));
            break;
        }
        if mtp.is_none() {
            match testrun::wait_for_device(MENU_WAIT, &stop) {
                Ok(m) => mtp = Some(m),
                Err(WaitEnd::Interrupted) => {
                    interrupted = true;
                    break;
                }
                Err(WaitEnd::Timeout) => {
                    lost = true;
                    rows.push(SummaryRow {
                        title_id: tid,
                        folder: folder_name(&t.dir),
                        device_dir: t.dir.clone(),
                        classification: Classification::host(Outcome::DeviceLost {
                            note: String::from("the menu was not reachable before the launch"),
                        }),
                        wall_ms: 0,
                        files: Vec::new(),
                    });
                    break;
                }
            }
        }
        let t0 = Instant::now();
        let step = run_one(&mut mtp, &o, t, &res_dir);
        let (c, end_lost, end_stop) = match step {
            Step::Done(c) => (c, false, false),
            Step::Lost(c) => (c, true, false),
            Step::Stopped(c) => (c, false, true),
        };
        let files = std::fs::read_dir(&res_dir)
            .map(|rd| {
                let mut v: Vec<String> = rd
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                v.sort();
                v
            })
            .unwrap_or_default();
        eprintln!(
            "  -> {}{}",
            c.outcome.label(),
            c.stopped_at
                .as_deref()
                .map(|s| format!(": {s}"))
                .unwrap_or_default()
        );
        rows.push(SummaryRow {
            title_id: tid,
            folder: folder_name(&t.dir),
            device_dir: t.dir.clone(),
            classification: c,
            wall_ms: t0.elapsed().as_millis() as u64,
            files,
        });
        // Keep partial results on disk after each game.
        let partial = Summary {
            started: &started,
            autotest: o.autotest,
            grace_seconds: o.grace_seconds,
            device_lost: end_lost,
            interrupted: end_stop,
            rows: &rows,
        };
        if let Err(e) = write_summary(&out, &partial) {
            eprintln!("kanso-run: {e}");
        }
        if end_lost {
            lost = true;
            break;
        }
        if end_stop {
            interrupted = true;
            break;
        }
    }

    // Remove the test settings so a later manual start is normal again.
    let mut cleaned = false;
    if !lost {
        if mtp.is_none() {
            mtp = testrun::wait_for_device(Duration::from_secs(15), &|| false).ok();
        }
        if let Some(m) = mtp.as_mut() {
            cleaned = m.remove_file(testrun::AUTOTEST_PATH).is_ok();
        }
    }
    drop(mtp);

    let summary = Summary {
        started: &started,
        autotest: o.autotest,
        grace_seconds: o.grace_seconds,
        device_lost: lost,
        interrupted,
        rows: &rows,
    };
    write_summary(&out, &summary)?;
    println!("{}", testrun::markdown_table(&rows));
    for section in [
        testrun::crash_section(&rows),
        testrun::missing_nvn_section(&rows),
    ] {
        if !section.is_empty() {
            println!("{section}");
        }
    }
    println!("results: {}", out.display());
    if lost {
        eprintln!("\n{LOST_HELP}");
        return Ok(ExitCode::from(2));
    }
    if !cleaned {
        eprintln!(
            "kanso-run: could not remove {}; remove it with: kanso-sd rm {}",
            testrun::AUTOTEST_PATH,
            testrun::AUTOTEST_PATH
        );
    }
    if let Some(e) = failed {
        return Err(e);
    }
    if interrupted {
        return Ok(ExitCode::from(130));
    }
    Ok(if cleaned {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) if e.is_empty() => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("kanso-run: {e}");
            ExitCode::FAILURE
        }
    }
}
