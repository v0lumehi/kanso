//! Debug switch `sdmc:/kanso/stand_in`: a list of service names (one per line, at most [`MAX`]) for which Kanso
//! stands in although `sm` gives them to the game. The game then gets a Kanso session that answers every request
//! with success and empty output (the `stood` table), as for an optional service the host title may not open.
//!
//! A measurement: Super Mario Bros. Wonder ended 20 to 30 ms after it opened `stpl:u` (GameShare) and mapped
//! its input memory, in five runs, with every game thread waiting or in plain code (runs 2026-12-09-smbw1 to
//! smbw6). With `stpl:u` in this file the run shows whether the end comes from that service.

use core::ffi::CStr;
use core::sync::atomic::{AtomicU8, Ordering};

use crate::ffi_switch::{close, open, read, O_RDONLY};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};

/// The file.
pub(crate) const FILE: &CStr = c"sdmc:/kanso/stand_in";
/// Names at most.
pub(crate) const MAX: usize = 4;

/// The names, NUL-padded to the 8 bytes of an `sm` service name. Written once at start, before the game runs.
static NAMES: [[AtomicU8; 8]; MAX] = [const { [const { AtomicU8::new(0) }; 8] }; MAX];

/// The service names of the file's text: each line, trimmed, 1 to 8 bytes; others are left out.
pub(crate) fn parse(text: &[u8]) -> ([[u8; 8]; MAX], usize) {
    let mut out = [[0u8; 8]; MAX];
    let mut n = 0;
    for line in text.split(|&b| b == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() || line.len() > 8 || n == MAX {
            continue;
        }
        out[n][..line.len()].copy_from_slice(line);
        n += 1;
    }
    (out, n)
}

/// Whether `name` (an `sm` name, NUL-padded or not) is one of `names`.
pub(crate) fn listed(names: &[[u8; 8]], name: &[u8]) -> bool {
    let len = name.iter().position(|&b| b == 0).unwrap_or(name.len()).min(8);
    let mut key = [0u8; 8];
    key[..len].copy_from_slice(&name[..len]);
    names.iter().any(|n| n[0] != 0 && *n == key)
}

/// Reads the file. Call once at start, before the game runs.
///
/// # Safety
/// Host file calls; not under the shim lock.
pub(crate) unsafe fn load() {
    let mut buf = [0u8; 128];
    let guard = kanso_shims_tls_enter();
    let fd = open(FILE.as_ptr(), O_RDONLY, 0u32);
    let mut got = 0usize;
    if fd >= 0 {
        let r = read(fd, buf.as_mut_ptr().cast(), buf.len());
        got = r.max(0) as usize;
        let _ = close(fd);
    }
    kanso_shims_tls_exit(guard);
    let (names, n) = parse(&buf[..got]);
    for (slot, name) in NAMES.iter().zip(names.iter()) {
        for (b, &v) in slot.iter().zip(name.iter()) {
            b.store(v, Ordering::Relaxed);
        }
    }
    for name in &names[..n] {
        let len = name.iter().position(|&b| b == 0).unwrap_or(8);
        log_rust(format_args!(
            "[debug] stand_in: Kanso answers '{}' itself, also when sm gives it",
            core::str::from_utf8(&name[..len]).unwrap_or("?")
        ));
    }
}

/// Whether Kanso stands in for the service `name`.
pub(crate) fn wanted(name: &[u8]) -> bool {
    let mut names = [[0u8; 8]; MAX];
    for (out, slot) in names.iter_mut().zip(NAMES.iter()) {
        for (b, a) in out.iter_mut().zip(slot.iter()) {
            *b = a.load(Ordering::Relaxed);
        }
    }
    listed(&names, name)
}

#[cfg(test)]
mod tests {
    use super::{listed, parse};

    #[test]
    fn the_file_lists_service_names() {
        let (names, n) = parse(b"stpl:u\r\n\n  nfp:user \ntoo_long_name\n");
        assert_eq!(n, 2);
        assert!(listed(&names, b"stpl:u\0\0"));
        assert!(listed(&names, b"nfp:user"));
        assert!(!listed(&names, b"stpl:a\0\0"));
        assert!(!listed(&names, b"\0\0\0\0\0\0\0\0"));
        assert_eq!(parse(b"").1, 0);
    }
}
