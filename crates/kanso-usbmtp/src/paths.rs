//! `sdmc:/` path and NUL-terminated C string helpers (copied from `kanso-switch/src/fs.rs`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Normalizes a path to Switch `sdmc:/...` format matching `platform_switch2_fs.c`.
pub fn to_sd_path(path: &str) -> String {
    if path.starts_with("sdmc:") {
        String::from(path)
    } else if path.starts_with('/') {
        format!("sdmc:{path}")
    } else {
        format!("sdmc:/{path}")
    }
}

pub fn to_cstr(s: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity(s.len() + 1);
    b.extend_from_slice(s.as_bytes());
    b.push(0);
    b
}

pub fn cstr_from_bytes(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("")
}
