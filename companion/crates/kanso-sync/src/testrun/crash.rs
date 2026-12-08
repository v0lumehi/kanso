//! What a run that did not boot leaves for the summary: the crash place as module+offset and the last SVC (from
//! crash.log, crates/kanso-loader/src/exc.rs and svc/last_svc.rs), and the last lines of loader.log.

use serde::Serialize;

use super::{one_line, parse_heartbeat};

/// How many lines of loader.log the summary keeps for a run that did not boot.
pub const LAST_LINES: usize = 12;
/// How many of them go into the table cell; the rest are in the crash section below the table.
pub const TABLE_LINES: usize = 3;

/// The facts of crash.log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct CrashFacts {
    /// The exception kind, e.g. `DataAbort`.
    pub kind: Option<String>,
    /// The first frame of the backtrace (the pc) as the loader wrote it: `module+0xoffset`, or a bare address
    /// outside every module.
    pub at: Option<String>,
    /// The second frame (the lr): who called the function that crashed.
    pub caller: Option<String>,
    /// The fault address (`far=`), for a data abort the address that was read or written.
    pub far: Option<String>,
    /// The last SVC of the faulting thread, e.g. `SendSyncRequest (0x21) from main+0x10, 4 SVCs later`.
    /// From another thread when the faulting thread made none (`... on another thread`).
    pub last_svc: Option<String>,
}

impl CrashFacts {
    /// `DataAbort at main+0x510 (far=0x0)`, for the table.
    pub fn at_text(&self) -> Option<String> {
        let at = self.at.as_deref()?;
        let mut s = match &self.kind {
            Some(k) => format!("{k} at {at}"),
            None => at.to_string(),
        };
        if let Some(far) = &self.far {
            s.push_str(&format!(" (far={far})"));
        }
        Some(s)
    }
}

/// The value of `key=` among the words of `line`.
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|w| w.strip_prefix(key))
}

/// `SendSyncRequest (0x21) from main+0x10, 4 SVCs later` from the words of a `CRASH last_svc` line.
fn svc_text(line: &str) -> Option<String> {
    let name = field(line, "name=")?;
    let mut s = name.to_string();
    if let Some(n) = field(line, "n=") {
        s.push_str(&format!(" ({n})"));
    }
    if let Some(from) = field(line, "from=") {
        s.push_str(&format!(" from {from}"));
    }
    match field(line, "since=") {
        Some("0") => s.push_str(", the last SVC of the process"),
        Some(k) => s.push_str(&format!(", {k} SVCs later")),
        None => {}
    }
    Some(s)
}

/// Reads crash.log. A loader without the SVC record gives no `last_svc`.
pub fn read_crash_log(text: &str) -> CrashFacts {
    let mut f = CrashFacts::default();
    let (mut this_svc, mut any_svc) = (None, None);
    for line in text.lines() {
        let Some(rest) = line.trim_end().strip_prefix("CRASH ") else {
            continue;
        };
        if let Some(svc) = rest.strip_prefix("last_svc ") {
            match field(svc, "thread=") {
                Some("this") => this_svc = this_svc.or_else(|| svc_text(svc)),
                Some("any") => any_svc = any_svc.or_else(|| svc_text(svc)),
                _ => {}
            }
        } else if f.kind.is_none() && rest.contains(" pc=") && !rest.starts_with('x') {
            f.kind = rest.split_whitespace().next().map(str::to_string);
            f.far = field(rest, "far=").map(str::to_string);
        } else if f.at.is_none()
            && let Some(bt) = rest.strip_prefix("bt=[")
        {
            let mut frames = bt
                .trim_end_matches(']')
                .split(" <- ")
                .filter(|s| !s.is_empty());
            f.at = frames.next().map(str::to_string);
            f.caller = frames.next().map(str::to_string);
        }
    }
    f.last_svc = this_svc.or_else(|| any_svc.map(|s| format!("{s} on another thread")));
    f
}

/// The last `n` lines of loader.log that are not empty and not a heartbeat line (`[hb] <ms>ms ...`, four a
/// second, which say nothing about the start). Each line is cut to 200 characters.
pub fn last_log_lines(text: &str, n: usize) -> Vec<String> {
    let mut out: Vec<String> = text
        .lines()
        .rev()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty() && parse_heartbeat(l).is_none())
        .take(n)
        .map(|l| one_line(l, 200))
        .collect();
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRASH_WITH_SVC: &str = "CRASH DataAbort (desc=0x100) esr=0x92000006 far=0x10 pc=0x9bb5510 lr=0x9bb5500 sp=0x50de527010
CRASH x0=0x0 x1=0x1 x2=0x2 x3=0x3
CRASH fp=0x50de527100
CRASH bt=[main+0x510 <- main+0x500 <- sdk+0x1234]
CRASH last_svc thread=this name=QueryMemory n=0x6 from=sdk+0x88 since=2
CRASH last_svc thread=any name=WaitSynchronization n=0x18 from=sdk+0x90 since=0
[CRASH-thr] thr=0x81ff sp=0x1 bt=[sdk+0x1 <- sdk+0x2]
";

    #[test]
    fn crash_place_as_module_and_offset_and_last_svc() {
        let f = read_crash_log(CRASH_WITH_SVC);
        assert_eq!(f.kind.as_deref(), Some("DataAbort"));
        assert_eq!(f.at.as_deref(), Some("main+0x510"));
        assert_eq!(f.caller.as_deref(), Some("main+0x500"));
        assert_eq!(f.far.as_deref(), Some("0x10"));
        assert_eq!(
            f.at_text().as_deref(),
            Some("DataAbort at main+0x510 (far=0x10)")
        );
        assert_eq!(
            f.last_svc.as_deref(),
            Some("QueryMemory (0x6) from sdk+0x88, 2 SVCs later")
        );
    }

    #[test]
    fn without_an_svc_of_the_thread_the_last_of_the_process_is_named() {
        let log = "CRASH bt=[0x9bb5510]\nCRASH last_svc thread=this none (no SVC through the hook)\nCRASH last_svc thread=any name=SleepThread n=0xb from=main+0x4 since=0\n";
        let f = read_crash_log(log);
        assert_eq!(f.at.as_deref(), Some("0x9bb5510"));
        assert_eq!(f.caller, None);
        assert_eq!(f.kind, None);
        assert_eq!(f.at_text().as_deref(), Some("0x9bb5510"));
        assert_eq!(
            f.last_svc.as_deref(),
            Some("SleepThread (0xb) from main+0x4, the last SVC of the process on another thread")
        );
    }

    #[test]
    fn an_older_crash_log_has_no_svc() {
        let f =
            read_crash_log("CRASH DataAbort (desc=0x100) esr=0x0 far=0x0 pc=0x1 lr=0x2 sp=0x3\n");
        assert_eq!(f.last_svc, None);
        assert_eq!(f.at, None);
        assert_eq!(f.at_text(), None);
    }

    #[test]
    fn last_lines_skip_heartbeats_and_empty_lines() {
        let log = "STAGE0: main\nSTAGE1: pre-linker\n\n[hb] 250ms presents=0 | batch #0 done\n[svc] first CreateThread (0x8)\n[hb] 500ms presents=0 | batch #0 done\n";
        assert_eq!(
            last_log_lines(log, 2),
            ["STAGE1: pre-linker", "[svc] first CreateThread (0x8)"]
        );
        assert_eq!(last_log_lines(log, 10).len(), 3);
        assert!(last_log_lines("", 3).is_empty());
    }
}
