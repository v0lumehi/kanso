//! Test mode for automatic test runs.
//!
//! A runner on the Mac writes `sdmc:/kanso/autotest` (`key=value` lines: `run_seconds`, `timeout_seconds`,
//! `capture`) and then asks the menu to start a game. When that file exists, the loader:
//!
//! - writes `run.result` with `status=running` early, from the main thread, into the title's run folder
//!   `sdmc:/kanso/logs/<title id>/` (`shims::run_logs`; `sdmc:/kanso/` while the title id is not known);
//! - starts a deadline thread that watches the present counters, notes the first frame, asks for one frame
//!   capture a few seconds before the end (`capture=1`), and ends the test `run_seconds` after the first frame
//!   or `timeout_seconds` after the first loader start;
//! - catches every process exit (`svcExitProcess` goes through [`exit_hook`]) and every crash;
//! - at the end restarts the program (`appletRestartProgram`), so that the title starts again and brings back
//!   the Kanso menu with its USB MTP server, without hands.
//!
//! The end must never block on a file write, because a file write can hang forever in a libnx mutex while a
//! game thread writes at the same time. So the deadline thread and the exit hook only set atomics: the
//! heartbeat thread (bootwd) sees "finishing", writes the `[autotest] end` line and `run.result`, and sets
//! "written". The thread that ends the test waits for "written" at most about 2 s and then makes the
//! terminal call anyway. If the write hung, `run.result` still says `status=running`.
//!
//! Without the flag file nothing here changes the loader: every entry point first loads one atomic and
//! returns.
//!
//! Rules for the end path ([`finish`], [`exit_hook`], the deadline thread after start): no allocation, no
//! logging, no lock, no shim lock. Only atomics, `svcSleepThread`, `appletRestartProgram` and the raw
//! `svcExitProcess`.

use core::ffi::c_void;
use core::fmt::{self, Write as _};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, svcSleepThread, threadCreate, threadStart, Thread,
};
use crate::prof::StackBuf;

/// The flag file the runner writes. Missing file = normal mode.
pub const FLAG_PATH: &str = "sdmc:/kanso/autotest";
/// The argument the loader gives to its own restart (Switch 1 titles, `nso_mb=`), so that the time limit
/// counts from the first start.
pub const T0_ARG: &str = "autotest_t0=";

/// Used when the flag file does not name a value.
pub const DEFAULT_RUN_SECONDS: u32 = 20;
pub const DEFAULT_TIMEOUT_SECONDS: u32 = 120;
/// The frame capture is asked for this long before the planned end.
pub const CAPTURE_LEAD_MS: u64 = 3_000;
/// How long the ending thread waits for the heartbeat to write `run.result`.
const WRITE_WAIT_MS: u64 = 2_000;
/// How long the ending thread waits, after a crash, for the crash report (`crash.log`) to finish.
const CRASH_REPORT_WAIT_MS: u64 = 5_000;
/// How long a thread that called `svcExitProcess` waits for the deadline thread to end the process.
const EXIT_PARK_MS: u64 = 6_000;
/// How long the thread that asked for the restart waits for the system to end the process.
const RESTART_GRACE_MS: u64 = 3_500;
/// A competing exit and the heartbeat share the same fallback, after the owner's grace period.
const TERMINAL_WAIT_MS: u64 = RESTART_GRACE_MS + 500;
/// The deadline thread looks at the counters this often.
const POLL_MS: u64 = 100;
/// A run that ends with no new frame for this long says so in its reason (a frozen game).
const STALL_NOTE_MS: u64 = 2_000;
/// How far behind the deadline thread may be before the heartbeat does its work (see [`on_heartbeat`]). Longer
/// than the longest end sequence (`WRITE_WAIT_MS` + `CRASH_REPORT_WAIT_MS`, or `EXIT_PARK_MS` +
/// `TERMINAL_WAIT_MS`), so that it never cuts a normal end short.
const BACKSTOP_MS: u64 = 15_000;

/// The values of the flag file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub run_seconds: u32,
    pub timeout_seconds: u32,
    pub capture: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { run_seconds: DEFAULT_RUN_SECONDS, timeout_seconds: DEFAULT_TIMEOUT_SECONDS, capture: false }
    }
}

/// Reads the flag file text: one `key=value` per line. Unknown keys, empty lines, `#` comments and values that
/// do not parse are ignored (the default stays). A `timeout_seconds` of 0 means the default.
pub fn parse(text: &[u8]) -> Config {
    let mut cfg = Config::default();
    for line in text.split(|&b| b == b'\n') {
        let Ok(line) = core::str::from_utf8(line) else {
            continue;
        };
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "run_seconds" => {
                if let Ok(n) = value.parse::<u32>() {
                    cfg.run_seconds = n;
                }
            }
            "timeout_seconds" => {
                if let Ok(n) = value.parse::<u32>() {
                    cfg.timeout_seconds = if n == 0 { DEFAULT_TIMEOUT_SECONDS } else { n };
                }
            }
            "capture" => match value {
                "1" | "true" | "yes" => cfg.capture = true,
                "0" | "false" | "no" => cfg.capture = false,
                _ => {}
            },
            _ => {}
        }
    }
    cfg
}

/// How a test ended. The numbers are stored in an atomic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    Running = 0,
    Done = 1,
    TimeoutNoFrame = 2,
    Fatal = 3,
    Crash = 4,
    Exit = 5,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Done => "done",
            Status::TimeoutNoFrame => "timeout_no_frame",
            Status::Fatal => "fatal",
            Status::Crash => "crash",
            Status::Exit => "exit",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Status::Done,
            2 => Status::TimeoutNoFrame,
            3 => Status::Fatal,
            4 => Status::Crash,
            5 => Status::Exit,
            _ => Status::Running,
        }
    }
}

/// Why a test ended. The ending thread stores only this code; the text is made when the result is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Reason {
    None = 0,
    /// `run_seconds` passed after the first frame.
    RunDone = 1,
    /// `timeout_seconds` passed and no frame came.
    NoFrame = 2,
    /// `timeout_seconds` passed before `run_seconds` after the first frame.
    HardTimeout = 3,
    /// A CPU exception.
    Crash = 4,
    /// Something called `svcExitProcess`.
    Exit = 5,
    /// The game's main function returned.
    MainReturned = 6,
    /// The loader showed its error screen (the message is in [`FATAL_MSG`]).
    Fatal = 7,
}

impl Reason {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Reason::RunDone,
            2 => Reason::NoFrame,
            3 => Reason::HardTimeout,
            4 => Reason::Crash,
            5 => Reason::Exit,
            6 => Reason::MainReturned,
            7 => Reason::Fatal,
            _ => Reason::None,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Reason::None => "none",
            Reason::RunDone => "run_seconds passed after the first frame",
            Reason::NoFrame => "timeout_seconds passed with no frame",
            Reason::HardTimeout => "timeout_seconds passed before run_seconds after the first frame",
            Reason::Crash => "CPU exception (see crash.log)",
            Reason::Exit => "svcExitProcess was called (abort, panic or game exit; see loader.log)",
            Reason::MainReturned => "the game's main function returned",
            Reason::Fatal => "loader error",
        }
    }
}

/// What the deadline thread does after one look at the counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Wait,
    RequestCapture,
    Finish(Status, Reason),
}

/// The deadline rules as a pure function. `elapsed_ms` counts from the first loader start, `first_frame_ms`
/// is the time of the first presented frame on the same clock, `capture_asked` says whether the capture was
/// already asked for.
pub fn decide(cfg: &Config, elapsed_ms: u64, first_frame_ms: Option<u64>, capture_asked: bool) -> Action {
    let timeout_ms = u64::from(cfg.timeout_seconds) * 1000;
    let Some(first) = first_frame_ms else {
        if elapsed_ms >= timeout_ms {
            return Action::Finish(Status::TimeoutNoFrame, Reason::NoFrame);
        }
        return Action::Wait;
    };
    let run_end = first.saturating_add(u64::from(cfg.run_seconds) * 1000);
    if elapsed_ms >= run_end {
        return Action::Finish(Status::Done, Reason::RunDone);
    }
    if elapsed_ms >= timeout_ms {
        return Action::Finish(Status::Done, Reason::HardTimeout);
    }
    let end = run_end.min(timeout_ms);
    if cfg.capture && !capture_asked && elapsed_ms.saturating_add(CAPTURE_LEAD_MS) >= end {
        return Action::RequestCapture;
    }
    Action::Wait
}

/// Everything the final `run.result` says.
pub struct Report<'a> {
    pub status: Status,
    pub title_id: u64,
    pub first_frame_ms: Option<u64>,
    pub presents: u32,
    pub elapsed_ms: u64,
    pub reason: Reason,
    /// The loader's error message (fatal only).
    pub detail: &'a str,
    /// Time since the last new frame when the test ended (0 when frames came until the end).
    pub stalled_ms: u64,
}

/// Writes text with line ends replaced by spaces, so that a value stays on its one line.
struct OneLine<'a, W: fmt::Write>(&'a mut W);

impl<W: fmt::Write> fmt::Write for OneLine<'_, W> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for part in s.split(['\n', '\r']).enumerate() {
            if part.0 > 0 {
                self.0.write_char(' ')?;
            }
            self.0.write_str(part.1)?;
        }
        Ok(())
    }
}

/// The reason line's value.
pub fn write_reason(w: &mut impl fmt::Write, r: &Report<'_>) -> fmt::Result {
    let mut w = OneLine(w);
    w.write_str(r.reason.text())?;
    if r.reason == Reason::Fatal && !r.detail.is_empty() {
        write!(w, ": {}", r.detail)?;
    }
    if r.first_frame_ms.is_some() && r.stalled_ms >= STALL_NOTE_MS {
        write!(w, "; no new frame for the last {} ms", r.stalled_ms)?;
    }
    Ok(())
}

/// The text of the final `run.result`. `first_frame_ms=-1` means no frame came.
pub fn write_report(w: &mut impl fmt::Write, r: &Report<'_>, last: &dyn fmt::Display) -> fmt::Result {
    writeln!(w, "status={}", r.status.as_str())?;
    writeln!(w, "title={:016x}", r.title_id)?;
    match r.first_frame_ms {
        Some(ms) => writeln!(w, "first_frame_ms={ms}")?,
        None => writeln!(w, "first_frame_ms=-1")?,
    }
    writeln!(w, "presents={}", r.presents)?;
    writeln!(w, "elapsed_ms={}", r.elapsed_ms)?;
    w.write_str("reason=")?;
    write_reason(w, r)?;
    w.write_str("\nlast=")?;
    write!(OneLine(w), "{last}")?;
    w.write_str("\n")
}

/// The text of the early `run.result`.
pub fn write_running(w: &mut impl fmt::Write, title_id: u64, cfg: &Config) -> fmt::Result {
    writeln!(w, "status=running")?;
    writeln!(w, "title={title_id:016x}")?;
    writeln!(w, "run_seconds={}", cfg.run_seconds)?;
    writeln!(w, "timeout_seconds={}", cfg.timeout_seconds)?;
    writeln!(w, "capture={}", u8::from(cfg.capture))
}

// ---------------------------------------------------------------------------------------------------------
// State. Every value is an atomic, so that any thread can read it without a lock.
// ---------------------------------------------------------------------------------------------------------

static ACTIVE: AtomicBool = AtomicBool::new(false);
static RUN_S: AtomicU32 = AtomicU32::new(0);
static TIMEOUT_S: AtomicU32 = AtomicU32::new(0);
static CAPTURE: AtomicBool = AtomicBool::new(false);
static TITLE_ID: AtomicU64 = AtomicU64::new(0);
/// System tick of the first loader start (the system tick is the same clock in every process).
static START_TICK: AtomicU64 = AtomicU64::new(0);
/// Milliseconds from the start to the first frame; `u64::MAX` = no frame yet.
static FIRST_FRAME_MS: AtomicU64 = AtomicU64::new(u64::MAX);
/// Milliseconds from the start to the last time the present count changed.
static LAST_CHANGE_MS: AtomicU64 = AtomicU64::new(0);
static STATUS: AtomicU8 = AtomicU8::new(Status::Running as u8);
static REASON: AtomicU8 = AtomicU8::new(Reason::None as u8);
/// Milliseconds from the start to the end of the test.
static END_MS: AtomicU64 = AtomicU64::new(0);
/// Set once by the first thread that ends the test, before it stores the status, the reason and the end time.
static CLAIMED: AtomicBool = AtomicBool::new(false);
/// Set after those three are stored: a thread that sees "finishing" reads the values of the end, not the
/// start values.
static FINISHING: AtomicBool = AtomicBool::new(false);
/// Set by the thread that wrote the final `run.result` (or gave up on it).
static WRITTEN: AtomicBool = AtomicBool::new(false);
/// Set by [`start`]: the heartbeat and the deadline thread exist from now on.
static STARTED: AtomicBool = AtomicBool::new(false);
static DEADLINE_RUNNING: AtomicBool = AtomicBool::new(false);
/// The deadline thread could not be started: the heartbeat does its work.
static DEADLINE_FAILED: AtomicBool = AtomicBool::new(false);
/// What [`poll`] saw last: the present count, and whether the capture was asked for.
static POLL_PRESENTS: AtomicU32 = AtomicU32::new(0);
static POLL_CAPTURE_ASKED: AtomicBool = AtomicBool::new(false);
/// System tick of the restart request, refreshed once if the request succeeds; 0 = not yet.
static TERMINAL_TICK: AtomicU64 = AtomicU64::new(0);
/// Set by the deadline thread, cleared by the present path when it takes the capture.
static CAPTURE_REQ: AtomicBool = AtomicBool::new(false);
/// The loader error message (fatal), written once by the main thread before `FINISHING` is set.
const FATAL_CAP: usize = 160;
static FATAL_MSG: [AtomicU8; FATAL_CAP] = [const { AtomicU8::new(0) }; FATAL_CAP];
static FATAL_LEN: AtomicU32 = AtomicU32::new(0);

/// libnx `threadCreate` takes caller stack memory only when it is page-aligned.
#[repr(C, align(4096))]
struct Stack([u8; 0x4000]);
static mut DL_STACK: Stack = Stack([0; 0x4000]);
static mut DL_THREAD: core::mem::MaybeUninit<Thread> = core::mem::MaybeUninit::zeroed();

/// Whether test mode is on. One atomic load.
#[inline]
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn ticks_to_ms(ticks: u64) -> u64 {
    ticks.saturating_mul(1000) / arm_get_system_tick_freq().max(1)
}

fn elapsed_ms() -> u64 {
    ticks_to_ms(arm_get_system_tick().saturating_sub(START_TICK.load(Ordering::Relaxed)))
}

fn first_frame_ms() -> Option<u64> {
    let v = FIRST_FRAME_MS.load(Ordering::Acquire);
    (v != u64::MAX).then_some(v)
}

/// The frames presented so far, on both present paths (translated and passthrough).
fn presents() -> u32 {
    crate::ovk_vk::total_presents().saturating_add(crate::svc::sw2_vi2::total_presents())
}

/// Reads the flag file once, early on the main thread. `t0_arg` is the value of the `autotest_t0=` argument
/// when the loader restarted itself: the time limit then counts from the first start.
///
/// # Safety
/// Main thread, before the hand-off to the game (reads a file and allocates).
pub unsafe fn load(t0_arg: Option<&str>) {
    if !crate::nso_loader::file_exists_non_dir(FLAG_PATH) {
        return;
    }
    let text = crate::nso_loader::read_file_bytes(FLAG_PATH).unwrap_or_default();
    let cfg = parse(&text);
    RUN_S.store(cfg.run_seconds, Ordering::Relaxed);
    TIMEOUT_S.store(cfg.timeout_seconds, Ordering::Relaxed);
    CAPTURE.store(cfg.capture, Ordering::Relaxed);
    let now = arm_get_system_tick();
    // An old or future tick (a stale argument) is not trusted: then the limit counts from this start.
    let limit = u64::from(cfg.timeout_seconds) * arm_get_system_tick_freq().max(1);
    let start =
        t0_arg.and_then(|s| s.parse::<u64>().ok()).filter(|&t| t != 0 && t <= now && now - t <= limit).unwrap_or(now);
    START_TICK.store(start, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Release);
}

fn config() -> Config {
    Config {
        run_seconds: RUN_S.load(Ordering::Relaxed),
        timeout_seconds: TIMEOUT_S.load(Ordering::Relaxed),
        capture: CAPTURE.load(Ordering::Relaxed),
    }
}

/// The extra argument for the loader's own restart: ` autotest_t0=<tick>` in test mode, nothing otherwise.
pub fn restart_arg() -> impl fmt::Display {
    struct Arg;
    impl fmt::Display for Arg {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            if active() {
                write!(f, " {T0_ARG}{}", START_TICK.load(Ordering::Relaxed))?;
            }
            Ok(())
        }
    }
    Arg
}

/// Writes `status=running` and the title id to `run.result`.
///
/// # Safety
/// Main thread, before the hand-off to the game (file I/O).
pub unsafe fn write_running_result(title_id: u64) {
    if !active() {
        return;
    }
    TITLE_ID.store(title_id, Ordering::Relaxed);
    let mut sb = crate::prof::StackBuf::<256>::new();
    let _ = write_running(&mut sb, title_id, &config());
    write_result_file(sb.as_bytes());
}

/// Writes `run.result` through a temporary file, so that a write that hangs leaves the old file in place.
unsafe fn write_result_file(text: &[u8]) {
    use crate::ffi_switch::{close, fsync, mkdir, open, rename, unlink, write};
    use crate::ffi_switch::{O_CREAT, O_TRUNC, O_WRONLY};
    use crate::shims::run_logs::{self, RUN_RESULT};
    // The run folder of the title once the loader knows it (`run_logs::select`), else sdmc:/kanso/.
    let tmp = run_logs::path("run.result.tmp");
    let dst = run_logs::path(RUN_RESULT);
    let _ = mkdir(c"sdmc:/kanso".as_ptr(), 0o777);
    let fd = open(tmp.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
    if fd < 0 {
        return;
    }
    let _ = write(fd, text.as_ptr().cast::<c_void>(), text.len());
    let _ = fsync(fd);
    let _ = close(fd);
    // The SD card's rename does not replace an existing file.
    let _ = unlink(dst.as_ptr());
    let _ = rename(tmp.as_ptr(), dst.as_ptr());
}

/// Starts the deadline thread and logs the start line. Called once right after the boot watchdog started
/// (the heartbeat thread exists then).
///
/// # Safety
/// Main thread, before the hand-off to the game.
pub unsafe fn start() {
    if !active() {
        return;
    }
    let cfg = config();
    crate::shims::core::log_rust(format_args!(
        "[autotest] start run_seconds={} timeout_seconds={} capture={} since_first_start_ms={}",
        cfg.run_seconds,
        cfg.timeout_seconds,
        u8::from(cfg.capture),
        elapsed_ms()
    ));
    STARTED.store(true, Ordering::Release);
    let thr = (&raw mut DL_THREAD).cast::<Thread>();
    let stk = (&raw mut DL_STACK).cast::<c_void>();
    let mut rc = 1;
    for prio in [0x1C, 0x2C, 0x3B] {
        rc = threadCreate(thr, deadline, core::ptr::null_mut(), stk, 0x4000, prio, -2);
        if rc == 0 {
            rc = threadStart(thr);
            break;
        }
    }
    if rc == 0 {
        DEADLINE_RUNNING.store(true, Ordering::Release);
    } else {
        // Without the deadline thread nothing would end a game that runs or hangs: the heartbeat takes over.
        DEADLINE_FAILED.store(true, Ordering::Release);
    }
    // A game thread that spins on the default core at the same priority must not starve the deadline.
    let cores_rc = if rc == 0 { crate::bootwd::allow_all_cores(thr) } else { 0 };
    crate::shims::core::log_rust(format_args!("[autotest] deadline thread rc=0x{rc:x} cores_rc=0x{cores_rc:x}"));
}

/// Ends the test with this status, when no other thread ended it first. Returns whether this call did.
/// Only atomics: safe on any thread, with any lock held.
pub fn finish(status: Status, reason: Reason) -> bool {
    if !active() || CLAIMED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return false;
    }
    STATUS.store(status as u8, Ordering::Relaxed);
    REASON.store(reason as u8, Ordering::Relaxed);
    END_MS.store(elapsed_ms(), Ordering::Relaxed);
    // Last: the heartbeat writes the result as soon as it sees this, from the three values above.
    FINISHING.store(true, Ordering::Release);
    true
}

/// Called first thing by the crash paths: ends the test as `crash`. The crash report still gets written; the
/// ending thread waits for it (see [`CRASH_REPORT_WAIT_MS`]).
pub fn on_crash() {
    finish(Status::Crash, Reason::Crash);
}

/// Records a loader error message (first line, truncated) and ends the test as `fatal`, then writes
/// `run.result` directly. Only for the main thread before the hand-off: no game runs then.
///
/// # Safety
/// Main thread, before the hand-off to the game (file I/O).
pub unsafe fn on_fatal(title: &str, detail: &str) {
    if !active() {
        return;
    }
    let mut n = 0usize;
    let first_line = detail.split(['\n', '\r']).next().unwrap_or("");
    for b in title.bytes().chain(b": ".iter().copied()).chain(first_line.bytes()) {
        if n == FATAL_CAP {
            break;
        }
        FATAL_MSG[n].store(b, Ordering::Relaxed);
        n += 1;
    }
    FATAL_LEN.store(n as u32, Ordering::Release);
    if finish(Status::Fatal, Reason::Fatal) {
        write_final_result();
        WRITTEN.store(true, Ordering::Release);
    }
}

/// Called by the `svcExitProcess` wrapper before every process exit, on whatever thread exits. In normal mode
/// one atomic load. In test mode it does not return: it ends the test and restarts the program.
///
/// The calling thread may hold the shim lock or be the heartbeat, so it never takes a lock and never waits for
/// anything without a time limit.
pub fn exit_hook() {
    if !active() {
        return;
    }
    finish(Status::Exit, Reason::Exit);
    unsafe {
        if DEADLINE_RUNNING.load(Ordering::Acquire) {
            // The deadline thread (a real libnx thread) sees "finishing" within 100 ms, waits for the result
            // write and makes the terminal call. This thread only waits; if that does not happen in time, it
            // makes the call itself.
            sleep_ms(EXIT_PARK_MS);
        } else if STARTED.load(Ordering::Acquire) {
            wait_written();
        }
        terminal()
    }
}

/// [`exit_hook`] for the end of the loader's main function after the game's main returned.
pub fn main_returned() {
    finish(Status::Exit, Reason::MainReturned);
    exit_hook();
}

/// Called by the present path. True once after the deadline thread asked for a frame capture.
#[inline]
pub fn take_capture_request() -> bool {
    CAPTURE_REQ.load(Ordering::Relaxed) && CAPTURE_REQ.swap(false, Ordering::AcqRel)
}

unsafe fn sleep_ms(ms: u64) {
    svcSleepThread((ms * 1_000_000) as i64);
}

/// Waits until the result was written, at most [`WRITE_WAIT_MS`].
unsafe fn wait_written() {
    let mut waited = 0;
    while !WRITTEN.load(Ordering::Acquire) && waited < WRITE_WAIT_MS {
        sleep_ms(50);
        waited += 50;
    }
}

fn secondary_wait_ms(start: u64, now: u64) -> u64 {
    TERMINAL_WAIT_MS.saturating_sub(ticks_to_ms(now.saturating_sub(start)))
}

/// The terminal call: restart the program, and when that returns, end the process. A second thread that gets
/// here waits for the first one and then ends the process without a restart.
unsafe fn terminal() -> ! {
    let now = arm_get_system_tick().max(1);
    if TERMINAL_TICK.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        // On success the system ends this process and starts the title again; the call may return first.
        // Then this thread must not end the process itself: a process that ends on its own while the system
        // is about to end it shows the system's error screen before the title starts again. So wait for the
        // system. Count the grace period from acceptance, not from the start of the IPC call.
        let rc = crate::ffi_switch::appletRestartProgram(core::ptr::null(), 0);
        if crate::ffi_switch::r_succeeded(rc) {
            TERMINAL_TICK.store(arm_get_system_tick().max(1), Ordering::Release);
            sleep_ms(RESTART_GRACE_MS);
        }
    } else {
        // A successful return can move the deadline once while this thread sleeps.
        // A stuck request never moves it, so neither path waits indefinitely.
        loop {
            let start = TERMINAL_TICK.load(Ordering::Acquire);
            let remaining = secondary_wait_ms(start, arm_get_system_tick());
            if remaining > 0 {
                sleep_ms(remaining);
            }
            if TERMINAL_TICK.load(Ordering::Acquire) == start {
                break;
            }
        }
    }
    crate::ffi_switch::svc_exit_process_raw()
}

/// One look at the present counters: notes the first frame and the last new frame, and does what [`decide`]
/// says. Only atomics. The deadline thread calls it; the heartbeat does when the deadline thread is missing
/// or far behind, and two threads that call it at the same time do no harm.
fn poll(cfg: &Config) {
    let now_ms = elapsed_ms();
    let p = presents();
    if POLL_PRESENTS.swap(p, Ordering::Relaxed) != p {
        LAST_CHANGE_MS.store(now_ms, Ordering::Relaxed);
        if p > 0 && first_frame_ms().is_none() {
            FIRST_FRAME_MS.store(now_ms, Ordering::Release);
        }
    }
    let capture_asked = POLL_CAPTURE_ASKED.load(Ordering::Relaxed);
    match decide(cfg, now_ms, first_frame_ms(), capture_asked) {
        Action::Wait => {}
        Action::RequestCapture => {
            POLL_CAPTURE_ASKED.store(true, Ordering::Relaxed);
            CAPTURE_REQ.store(true, Ordering::Release);
        }
        Action::Finish(status, reason) => {
            finish(status, reason);
        }
    }
}

/// The deadline thread: watches the present counters and ends the test on time.
unsafe extern "C" fn deadline(_arg: *mut c_void) {
    let cfg = config();
    while !FINISHING.load(Ordering::Acquire) {
        sleep_ms(POLL_MS);
        poll(&cfg);
    }
    wait_written();
    if Status::from_u8(STATUS.load(Ordering::Relaxed)) == Status::Crash {
        // Give the crash report time to reach its end (stage 7), within a limit.
        let mut waited = 0;
        while crate::exc::stage() < 7 && waited < CRASH_REPORT_WAIT_MS {
            sleep_ms(50);
            waited += 50;
        }
    }
    terminal()
}

/// Called by the heartbeat thread on every tick (bootwd). Logs the first frame, and when the test is ending
/// writes the `[autotest] end` line and the final `run.result`. If a terminal call hangs for more than 4 s,
/// it ends the process itself. The heartbeat is the only thread in test mode that writes files after the
/// hand-off.
///
/// It also stands in for the deadline thread: all the time when that thread could not be started, and
/// [`BACKSTOP_MS`] late when it is there but did not act (it faulted, or gets no CPU time). Without this a
/// test with no deadline thread would never end.
pub fn on_heartbeat() {
    static FIRST_LOGGED: AtomicBool = AtomicBool::new(false);
    if !active() {
        return;
    }
    let started = STARTED.load(Ordering::Acquire);
    let no_deadline = DEADLINE_FAILED.load(Ordering::Acquire);
    if started && !FINISHING.load(Ordering::Acquire) {
        let cfg = config();
        let late = (u64::from(cfg.timeout_seconds) * 1000).saturating_add(BACKSTOP_MS);
        if no_deadline || elapsed_ms() >= late {
            poll(&cfg);
        }
    }
    if !FIRST_LOGGED.load(Ordering::Relaxed) {
        if let Some(ms) = first_frame_ms() {
            FIRST_LOGGED.store(true, Ordering::Relaxed);
            crate::shims::core::log_raw(format_args!("[autotest] first_frame ms={ms}"));
        }
    }
    if FINISHING.load(Ordering::Acquire) && !WRITTEN.load(Ordering::Acquire) {
        unsafe { write_final_result() };
        WRITTEN.store(true, Ordering::Release);
    }
    let t = TERMINAL_TICK.load(Ordering::Acquire);
    if t != 0 && secondary_wait_ms(t, arm_get_system_tick()) == 0 && TERMINAL_TICK.load(Ordering::Acquire) == t {
        unsafe { crate::ffi_switch::svc_exit_process_raw() };
    }
    // The result is written (above) and no thread made the terminal call: make it here. With no deadline
    // thread at once, but after a crash only when the crash report had its time.
    if started && t == 0 && FINISHING.load(Ordering::Acquire) {
        let crashed = Status::from_u8(STATUS.load(Ordering::Relaxed)) == Status::Crash;
        let wait_ms = match (no_deadline, crashed) {
            (false, _) => BACKSTOP_MS,
            (true, true) => WRITE_WAIT_MS + CRASH_REPORT_WAIT_MS,
            (true, false) => 0,
        };
        if elapsed_ms().saturating_sub(END_MS.load(Ordering::Relaxed)) >= wait_ms {
            unsafe { terminal() }
        }
    }
}

/// Builds the final report from the atomics, logs the end line and writes `run.result`.
unsafe fn write_final_result() {
    let mut msg = [0u8; FATAL_CAP];
    let n = (FATAL_LEN.load(Ordering::Acquire) as usize).min(FATAL_CAP);
    for (i, b) in msg[..n].iter_mut().enumerate() {
        *b = FATAL_MSG[i].load(Ordering::Relaxed);
    }
    let detail = match core::str::from_utf8(&msg[..n]) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&msg[..e.valid_up_to()]).unwrap_or(""),
    };
    let end_ms = END_MS.load(Ordering::Acquire);
    let report = Report {
        status: Status::from_u8(STATUS.load(Ordering::Relaxed)),
        title_id: TITLE_ID.load(Ordering::Relaxed),
        first_frame_ms: first_frame_ms(),
        presents: presents(),
        elapsed_ms: end_ms,
        reason: Reason::from_u8(REASON.load(Ordering::Relaxed)),
        detail,
        stalled_ms: end_ms.saturating_sub(LAST_CHANGE_MS.load(Ordering::Relaxed)),
    };
    let mut reason = crate::prof::StackBuf::<320>::new();
    let _ = write_reason(&mut reason, &report);
    crate::shims::core::log_raw(format_args!(
        "[autotest] end status={} presents={} reason={}",
        report.status.as_str(),
        report.presents,
        core::str::from_utf8(reason.as_bytes()).unwrap_or("?")
    ));
    let mut sb = crate::prof::StackBuf::<2048>::new();
    let _ = write_report(&mut sb, &report, &crate::ovk_vk::progress::snapshot());
    // Milliseconds since the present count last changed: the runner tells a frozen game from a live one by it.
    let _ = writeln!(sb, "stalled_ms={}", report.stalled_ms);
    write_missing_nvn(&mut sb, &mut |f| crate::ovk_nvn::coverage::missing_calls(f));
    end_last_line(&mut sb);
    write_result_file(sb.as_bytes());
    // After the result is on the card: the title's record files (shader gaps, pipeline cache), so the last
    // pipelines of the run are kept. `Busy` (a game thread holds the shim lock) writes nothing. The ending
    // thread waits for this function only `WRITE_WAIT_MS`; the cache write is atomic, so a cut is harmless.
    let _ = crate::ovk_vk::pipe_record::snapshot_final();
}

/// A buffer that ran full has lost the end of its last line: gives that line its end back (in place of its
/// last byte), so that the file never ends in the middle of a line.
fn end_last_line<const N: usize>(sb: &mut StackBuf<N>) {
    if sb.len > 0 && sb.buf[sb.len - 1] != b'\n' {
        sb.buf[sb.len - 1] = b'\n';
    }
}

/// Most names of one `missing_nvn=` line; the rest is given as a count.
const MISSING_NVN_NAMES: usize = 40;
/// Room that stays free behind each name, for the count of the names left out (`,+<count>`) and the line end.
const MISSING_NVN_TAIL: usize = 16;

/// Adds the `missing_nvn=` line: the NVN functions the game called that Kanso does not implement, as
/// `name:calls` separated by commas. Writes nothing when the game called none. `each` calls its argument once
/// for every such function.
///
/// The buffer has a fixed size and drops what does not fit. So a name is written whole or not at all, and
/// from the first name that does not fit (or the 41st) the rest is counted and given as `+<count>`: the line
/// never ends in the middle of a name or of a call count, and always has its line end.
fn write_missing_nvn<const N: usize>(sb: &mut StackBuf<N>, each: &mut dyn FnMut(&mut dyn FnMut(&'static str, u32))) {
    const KEY: &str = "missing_nvn=";
    let room = |sb: &StackBuf<N>| (N - 1).saturating_sub(sb.len);
    if room(sb) < KEY.len() + MISSING_NVN_TAIL {
        return;
    }
    let (mut written, mut left_out) = (0usize, 0usize);
    each(&mut |name, calls| {
        let mut item = StackBuf::<128>::new();
        let lead = if written == 0 { KEY } else { "," };
        let _ = write!(item, "{lead}{name}:{calls}");
        // `item` is full only when the name was too long for it: then it is not whole, and is left out.
        if left_out == 0 && written < MISSING_NVN_NAMES && item.len < 127 && item.len + MISSING_NVN_TAIL <= room(sb) {
            sb.push_bytes(item.as_bytes());
            written += 1;
        } else {
            left_out += 1;
        }
    });
    if left_out > 0 {
        let lead = if written == 0 { KEY } else { "," };
        let _ = write!(sb, "{lead}+{left_out}");
    }
    if written + left_out > 0 {
        sb.push_bytes(b"\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    fn cfg(run: u32, timeout: u32, capture: bool) -> Config {
        Config { run_seconds: run, timeout_seconds: timeout, capture }
    }

    #[test]
    fn parses_all_keys() {
        let c = parse(b"run_seconds=30\ntimeout_seconds=90\ncapture=1\n");
        assert_eq!(c, cfg(30, 90, true));
    }

    #[test]
    fn parse_ignores_unknown_keys_comments_and_spaces() {
        let c = parse(b"# test\r\n  run_seconds = 7 \r\nfoo=bar\nnoequals\n\ncapture=0\r\n");
        assert_eq!(c, cfg(7, DEFAULT_TIMEOUT_SECONDS, false));
    }

    #[test]
    fn parse_keeps_defaults_for_bad_values() {
        let c = parse(b"run_seconds=-3\ntimeout_seconds=abc\ncapture=maybe\n");
        assert_eq!(c, Config::default());
        assert_eq!(parse(b""), Config::default());
        assert_eq!(parse(b"timeout_seconds=0").timeout_seconds, DEFAULT_TIMEOUT_SECONDS);
        assert_eq!(parse(b"run_seconds=0").run_seconds, 0);
        assert!(parse(b"capture=true").capture);
    }

    #[test]
    fn waits_before_first_frame_and_times_out_without_one() {
        let c = cfg(10, 60, true);
        assert_eq!(decide(&c, 0, None, false), Action::Wait);
        assert_eq!(decide(&c, 59_999, None, false), Action::Wait);
        assert_eq!(decide(&c, 60_000, None, false), Action::Finish(Status::TimeoutNoFrame, Reason::NoFrame));
    }

    #[test]
    fn a_second_exit_must_not_cut_short_a_successful_restart() {
        let second = arm_get_system_tick_freq();
        let start = second;
        assert!(secondary_wait_ms(start, start) >= RESTART_GRACE_MS);
        let accepted = start + second;
        let first_deadline = start + 4 * second;
        assert_eq!(secondary_wait_ms(start, first_deadline), 0, "stuck request");
        assert_eq!(secondary_wait_ms(accepted, first_deadline), 1000, "accepted during the wait");
        assert_eq!(secondary_wait_ms(accepted, first_deadline + second), 0);
    }

    #[test]
    fn ends_run_seconds_after_first_frame_and_asks_for_capture_before() {
        let c = cfg(10, 60, true);
        assert_eq!(decide(&c, 5_000, Some(5_000), false), Action::Wait);
        assert_eq!(decide(&c, 11_999, Some(5_000), false), Action::Wait);
        assert_eq!(decide(&c, 12_000, Some(5_000), false), Action::RequestCapture);
        assert_eq!(decide(&c, 13_000, Some(5_000), true), Action::Wait);
        assert_eq!(decide(&c, 15_000, Some(5_000), true), Action::Finish(Status::Done, Reason::RunDone));
    }

    #[test]
    fn no_capture_when_not_asked_for() {
        let c = cfg(10, 60, false);
        assert_eq!(decide(&c, 14_000, Some(5_000), false), Action::Wait);
    }

    #[test]
    fn hard_timeout_wins_after_first_frame() {
        let c = cfg(100, 30, true);
        // The capture comes before the hard limit, not before the (later) planned end.
        assert_eq!(decide(&c, 26_000, Some(20_000), false), Action::Wait);
        assert_eq!(decide(&c, 27_000, Some(20_000), false), Action::RequestCapture);
        assert_eq!(decide(&c, 30_000, Some(20_000), true), Action::Finish(Status::Done, Reason::HardTimeout));
    }

    #[test]
    fn zero_run_seconds_ends_at_first_frame() {
        let c = cfg(0, 60, false);
        assert_eq!(decide(&c, 3_000, Some(3_000), false), Action::Finish(Status::Done, Reason::RunDone));
    }

    fn report(status: Status, reason: Reason, detail: &str) -> Report<'_> {
        Report {
            status,
            title_id: 0x0100_1234_5678_9000,
            first_frame_ms: Some(4_321),
            presents: 900,
            elapsed_ms: 34_321,
            reason,
            detail,
            stalled_ms: 0,
        }
    }

    #[test]
    fn report_text_has_every_key_on_its_own_line() {
        let mut s = String::new();
        let r = report(Status::Done, Reason::RunDone, "");
        write_report(&mut s, &r, &"batch #3\nidle").unwrap();
        assert_eq!(
            s,
            "status=done\ntitle=0100123456789000\nfirst_frame_ms=4321\npresents=900\nelapsed_ms=34321\n\
             reason=run_seconds passed after the first frame\nlast=batch #3 idle\n"
        );
    }

    #[test]
    fn report_text_for_fatal_and_frozen_and_no_frame() {
        let mut s = String::new();
        let r = report(Status::Fatal, Reason::Fatal, "Module load failed: bad\r\nheader");
        write_report(&mut s, &r, &"").unwrap();
        assert!(s.starts_with("status=fatal\n"));
        assert!(s.contains("\nreason=loader error: Module load failed: bad  header\n"));

        let mut s = String::new();
        let mut r = report(Status::Done, Reason::RunDone, "");
        r.stalled_ms = 12_000;
        write_report(&mut s, &r, &"").unwrap();
        assert!(s.contains("reason=run_seconds passed after the first frame; no new frame for the last 12000 ms\n"));

        let mut s = String::new();
        let mut r = report(Status::TimeoutNoFrame, Reason::NoFrame, "");
        r.first_frame_ms = None;
        r.stalled_ms = 50_000;
        write_report(&mut s, &r, &"").unwrap();
        assert!(s.contains("first_frame_ms=-1\n"));
        assert!(s.contains("reason=timeout_seconds passed with no frame\n"));
    }

    #[test]
    fn running_text() {
        let mut s = String::new();
        write_running(&mut s, 0x0100_0000_0000_1000, &cfg(5, 50, true)).unwrap();
        assert_eq!(s, "status=running\ntitle=0100000000001000\nrun_seconds=5\ntimeout_seconds=50\ncapture=1\n");
    }

    /// Feeds `n` missing functions with this name and call count to `write_missing_nvn`.
    fn missing<const N: usize>(sb: &mut StackBuf<N>, n: usize, name: &'static str, calls: u32) {
        write_missing_nvn(sb, &mut |f| {
            for _ in 0..n {
                f(name, calls);
            }
        });
    }

    fn text<const N: usize>(sb: &StackBuf<N>) -> &str {
        core::str::from_utf8(sb.as_bytes()).unwrap()
    }

    #[test]
    fn missing_nvn_line_lists_names_and_counts_the_rest() {
        let mut sb = StackBuf::<4096>::new();
        missing(&mut sb, 0, "nvnFoo", 1);
        assert_eq!(text(&sb), "");

        write_missing_nvn(&mut sb, &mut |f| {
            f("nvnFoo", 3);
            f("nvnBar", 12);
        });
        assert_eq!(text(&sb), "missing_nvn=nvnFoo:3,nvnBar:12\n");

        let mut sb = StackBuf::<4096>::new();
        missing(&mut sb, MISSING_NVN_NAMES + 5, "nvnFoo", 7);
        let line = text(&sb);
        assert_eq!(line.matches("nvnFoo:7").count(), MISSING_NVN_NAMES);
        assert!(line.ends_with(",nvnFoo:7,+5\n"), "{line}");
    }

    #[test]
    fn missing_nvn_line_never_ends_in_the_middle_of_a_name() {
        // The longest name of the NVN list has 57 characters.
        const NAME: &str = "nvnCommandBufferAVeryLongFunctionNameOfFiftySevenLetters_";
        assert_eq!(NAME.len(), 57);
        // Every size of the room that is left: the head of the report takes the rest of the buffer.
        for head in 0..400 {
            let mut sb = StackBuf::<400>::new();
            for _ in 0..head {
                sb.push_bytes(b"x");
            }
            sb.push_bytes(b"\n");
            let head_len = sb.len;
            missing(&mut sb, 45, NAME, 123_456);
            let all = text(&sb);
            let line = &all[head_len..];
            if line.is_empty() {
                continue;
            }
            assert!(line.ends_with('\n'), "head {head}: {line:?}");
            let items = line.trim_end().strip_prefix("missing_nvn=").unwrap();
            let (mut names, mut rest) = (0, 0);
            for item in items.split(',') {
                match item.strip_prefix('+') {
                    Some(n) => rest += n.parse::<usize>().unwrap(),
                    None => {
                        assert_eq!(item, "nvnCommandBufferAVeryLongFunctionNameOfFiftySevenLetters_:123456");
                        names += 1;
                    }
                }
            }
            assert_eq!(names + rest, 45, "head {head}: {line:?}");
        }
    }

    #[test]
    fn a_full_buffer_still_ends_its_last_line() {
        let mut sb = StackBuf::<16>::new();
        sb.push_bytes(b"status=done\nlast=batch #900 done");
        assert_eq!(sb.len, 15);
        end_last_line(&mut sb);
        assert_eq!(text(&sb), "status=done\nla\n");

        let mut sb = StackBuf::<64>::new();
        sb.push_bytes(b"status=done\n");
        end_last_line(&mut sb);
        assert_eq!(text(&sb), "status=done\n");
    }

    #[test]
    fn normal_mode_hooks_do_nothing() {
        // ACTIVE is never set in host tests.
        assert!(!active());
        exit_hook();
        assert!(!finish(Status::Exit, Reason::Exit));
        assert!(!take_capture_request());
        assert_eq!(alloc::format!("{}", restart_arg()), "");
    }
}
