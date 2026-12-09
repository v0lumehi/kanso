//! The console's own error reports. On a Switch 2 a fault ends a program at once and nothing of it reaches the
//! program, but the system writes a report of every program it closes "because of an error", with its error code
//! (2168-0002 data abort, 2168-0001 instruction abort, 2168-0006 break, 2168-0008 forbidden SVC). The place of the
//! fault is only in an attached dump that is not readable here; the code tells the kind. The menu copies new reports to
//! `sdmc:/kanso/reports/` (see `kanso-switch`'s `erpt`); this module reads the service's list and a report's code.
//!
//! The layout (a list entry of 0x70 bytes after an 8-byte count, the report id at +4, its time at +0x40, a report
//! as MessagePack with an `ErrorCode` string) is the one nx2-flow's `loader/runtime/erpt.c` reads.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Size of the list buffer the service accepts on a Switch 2.
pub const LIST_SIZE: usize = 0x15E8;
const ENTRY: usize = 0x70;
/// Reports read from a list at most.
pub const MAX_REPORTS: usize = 50;

/// One report in the service's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportInfo {
    pub id: [u8; 20],
    /// When the report was written, by the console's clock (seconds).
    pub time: i64,
}

/// The reports of a list buffer, newest first (the service's order).
pub fn parse_list(list: &[u8]) -> Vec<ReportInfo> {
    let Some(count) = list.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for k in 0..count.min(MAX_REPORTS) {
        let at = 8 + k * ENTRY;
        let (Some(id), Some(time)) = (list.get(at + 4..at + 24), list.get(at + 0x40..at + 0x48)) else {
            break;
        };
        let mut info = ReportInfo { id: [0u8; 20], time: 0 };
        info.id.copy_from_slice(id);
        let mut t = [0u8; 8];
        t.copy_from_slice(time);
        info.time = i64::from_le_bytes(t);
        out.push(info);
    }
    out
}

/// The report id in hex.
pub fn id_hex(id: &[u8; 20]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// The file name a copied report gets: its time, then its id.
pub fn file_name(info: &ReportInfo) -> String {
    format!("{}-{}.bin", info.time, id_hex(&info.id))
}

/// The `ErrorCode` string of a report (MessagePack: the key, then a short string).
pub fn error_code(report: &[u8]) -> Option<String> {
    const KEY: &[u8] = b"ErrorCode";
    let at = report.windows(KEY.len()).position(|w| w == KEY)?;
    let tag = *report.get(at + KEY.len())?;
    if tag & 0xE0 != 0xA0 {
        return None;
    }
    let len = usize::from(tag & 0x1F);
    let start = at + KEY.len() + 1;
    let s = report.get(start..start + len)?;
    core::str::from_utf8(s).ok().map(String::from)
}

/// What an error code of a program's fault means.
pub fn describe(code: &str) -> &'static str {
    match code {
        "2168-0000" => "an instruction the processor does not know",
        "2168-0001" => "a jump to a place without code (instruction abort)",
        "2168-0002" => "memory read or written where there is none (data abort)",
        "2168-0003" => "a misaligned access",
        "2168-0006" => "the program ended itself (break)",
        "2168-0008" => "a system call the kernel does not allow",
        c if c.starts_with("2168-") => "a fault of the program",
        _ => "not a fault of the program",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list_with(entries: &[([u8; 20], i64)]) -> Vec<u8> {
        let mut b = alloc::vec![0u8; LIST_SIZE];
        b[..4].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        for (k, (id, time)) in entries.iter().enumerate() {
            let at = 8 + k * ENTRY;
            b[at + 4..at + 24].copy_from_slice(id);
            b[at + 0x40..at + 0x48].copy_from_slice(&time.to_le_bytes());
        }
        b
    }

    #[test]
    fn the_list_gives_each_report_id_and_time() {
        let a = [0xABu8; 20];
        let mut b = [0u8; 20];
        b[0] = 1;
        let list = parse_list(&list_with(&[(a, 1_765_000_000), (b, 1_764_000_000)]));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], ReportInfo { id: a, time: 1_765_000_000 });
        assert_eq!(list[1].time, 1_764_000_000);
        assert_eq!(file_name(&list[1]), format!("1764000000-01{}.bin", "00".repeat(19)));
        assert!(parse_list(&[]).is_empty());
        // A count larger than the buffer stops at its end.
        let mut short = list_with(&[(a, 5)]);
        short[..4].copy_from_slice(&1000u32.to_le_bytes());
        short.truncate(8 + 2 * ENTRY);
        assert_eq!(parse_list(&short).len(), 2);
    }

    #[test]
    fn a_report_names_its_error_code() {
        let mut r = alloc::vec![0x83u8, 0xA9];
        r.extend_from_slice(b"ErrorCode");
        r.push(0xA9);
        r.extend_from_slice(b"2168-0002");
        r.extend_from_slice(&[0xA4, b'r', b'e', b's', b't']);
        let code = error_code(&r).unwrap();
        assert_eq!(code, "2168-0002");
        assert!(describe(&code).contains("data abort"));
        assert_eq!(error_code(b"no code here"), None);
        assert_eq!(describe("2001-0123"), "not a fault of the program");
    }
}
