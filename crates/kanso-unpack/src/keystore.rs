//! Switch `prod.keys` and common `.tik` title key storage and parsing.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::crypto::zeroize_bytes;
use crate::error::UnpackError;
use crate::traits::{OpenMode, UnpackFile, UnpackFs};

pub const MAX_KEY_REVS: usize = 32;
pub const MAX_TITLE_KEYS: usize = 128;

/// Prepends `sd_prefix` to `path` unless `sd_prefix` is empty or `path` already starts with it.
pub fn make_sd_path(sd_prefix: &str, path: &str) -> String {
    if sd_prefix.is_empty() || path.starts_with(sd_prefix) {
        String::from(path)
    } else if path.starts_with('/') {
        format!("{sd_prefix}{path}")
    } else {
        format!("{sd_prefix}/{path}")
    }
}

/// Joins a directory path and child name with a single `/`.
pub(crate) fn join_path(dir: &str, child: &str) -> String {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        if dir.starts_with('/') {
            format!("/{child}")
        } else {
            String::from(child)
        }
    } else {
        format!("{trimmed}/{child}")
    }
}

#[derive(Clone)]
struct TitleKeyEntry {
    rights_id: [u8; 16],
    enc_key: [u8; 16],
}

/// Decryption key store populated from `prod.keys` and `.tik` files.
pub struct KeyStore {
    pub has_header_key: bool,
    pub header_key: [u8; 32],
    pub has_titlekek: [bool; MAX_KEY_REVS],
    pub titlekek: [[u8; 16]; MAX_KEY_REVS],
    pub has_kak: [[bool; MAX_KEY_REVS]; 3],
    pub kak: [[[u8; 16]; MAX_KEY_REVS]; 3],
    title_keys: Vec<TitleKeyEntry>,
}

impl Drop for KeyStore {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.header_key);
        for tk in self.titlekek.iter_mut() {
            zeroize_bytes(tk);
        }
        for area in self.kak.iter_mut() {
            for k in area.iter_mut() {
                zeroize_bytes(k);
            }
        }
        for entry in self.title_keys.iter_mut() {
            zeroize_bytes(&mut entry.rights_id);
            zeroize_bytes(&mut entry.enc_key);
        }
    }
}

impl Default for KeyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyStore {
    /// Creates an empty key store.
    pub fn new() -> Self {
        Self {
            has_header_key: false,
            header_key: [0u8; 32],
            has_titlekek: [false; MAX_KEY_REVS],
            titlekek: [[0u8; 16]; MAX_KEY_REVS],
            has_kak: [[false; MAX_KEY_REVS]; 3],
            kak: [[[0u8; 16]; MAX_KEY_REVS]; 3],
            title_keys: Vec::new(),
        }
    }

    /// Searches standard `prod.keys` paths (with optional override) and parses recognized keys.
    pub fn load_prod_keys<F: UnpackFs>(
        keys_override: Option<&str>,
        sd_prefix: &str,
        fs: &F,
    ) -> Result<Self, UnpackError> {
        let candidates = [
            keys_override.filter(|s| !s.is_empty()),
            Some("/switch/prod.keys"),
            Some("/prod.keys"),
            Some("/kanso/prod.keys"),
            Some("/nx2-flow/prod.keys"),
        ];

        let mut opened = None;
        for cand in candidates.into_iter().flatten() {
            let real = make_sd_path(sd_prefix, cand);
            if let Ok(file) = fs.open(&real, OpenMode::Read) {
                opened = Some(file);
                break;
            }
        }
        let mut file = opened.ok_or(UnpackError::ProdKeysNotFound)?;

        let sz = file.size()?;
        let cap = usize::try_from(sz.min(4 * 1024 * 1024))
            .map_err(|_| UnpackError::Overflow("prod.keys size"))?;
        let mut raw = Vec::new();
        raw.try_reserve_exact(cap)
            .map_err(|_| UnpackError::Io(String::from("Out of memory reading prod.keys")))?;
        let mut chunk = [0u8; 4096];
        loop {
            let n = file.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            if let Some(slice) = chunk.get(..n) {
                if raw.len() + slice.len() > 4 * 1024 * 1024 {
                    zeroize_bytes(&mut raw);
                    return Err(UnpackError::InvalidFormat(String::from(
                        "prod.keys exceeds 4 MiB limit",
                    )));
                }
                raw.extend_from_slice(slice);
            }
        }

        let mut ks = Self::new();
        for raw_line in raw.split(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(raw_line);
            ks.parse_line(&line);
        }
        zeroize_bytes(&mut raw);

        if !ks.has_header_key {
            return Err(UnpackError::MissingHeaderKey);
        }
        Ok(ks)
    }

    /// Parses a single `key = hex` line from `prod.keys`.
    pub fn parse_line(&mut self, line: &str) {
        let Some((lhs, rhs)) = line.split_once('=') else {
            return;
        };
        let name = lhs.trim().to_ascii_lowercase();
        let val = rhs.trim();

        if name == "header_key" {
            if parse_hex_bytes(val, &mut self.header_key) {
                self.has_header_key = true;
            }
            return;
        }
        if let Some(hex_rev) = name.strip_prefix("titlekek_") {
            if let Some(rev) = parse_rev_hex(hex_rev) {
                if let (Some(dst), Some(flag)) =
                    (self.titlekek.get_mut(rev), self.has_titlekek.get_mut(rev))
                {
                    if parse_hex_bytes(val, dst) {
                        *flag = true;
                    }
                }
            }
            return;
        }

        let area_prefixes = [
            "key_area_key_application_",
            "key_area_key_ocean_",
            "key_area_key_system_",
        ];
        for (a, prefix) in area_prefixes.iter().enumerate() {
            if let Some(hex_rev) = name.strip_prefix(prefix) {
                if let Some(rev) = parse_rev_hex(hex_rev) {
                    if let (Some(dst), Some(flag)) = (
                        self.kak.get_mut(a).and_then(|k| k.get_mut(rev)),
                        self.has_kak.get_mut(a).and_then(|k| k.get_mut(rev)),
                    ) {
                        if parse_hex_bytes(val, dst) {
                            *flag = true;
                        }
                    }
                }
                break;
            }
        }
    }

    /// Inserts or updates an encrypted title key for `rights_id`.
    pub fn add_title_key(&mut self, rights_id: &[u8; 16], enc_key: &[u8; 16]) {
        for entry in self.title_keys.iter_mut() {
            if &entry.rights_id == rights_id {
                entry.enc_key = *enc_key;
                return;
            }
        }
        if self.title_keys.len() < MAX_TITLE_KEYS {
            self.title_keys.push(TitleKeyEntry {
                rights_id: *rights_id,
                enc_key: *enc_key,
            });
        }
    }

    /// Looks up the encrypted title key associated with `rights_id`.
    pub fn find_title_key(&self, rights_id: &[u8; 16]) -> Option<[u8; 16]> {
        self.title_keys
            .iter()
            .find(|e| &e.rights_id == rights_id)
            .map(|e| e.enc_key)
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_rev_hex(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if b.len() != 2 {
        return None;
    }
    let hi = hex_val(b[0])? as usize;
    let lo = hex_val(b[1])? as usize;
    let rev = (hi << 4) | lo;
    (rev < MAX_KEY_REVS).then_some(rev)
}

fn parse_hex_bytes(hex: &str, out: &mut [u8]) -> bool {
    let trimmed = hex.trim().as_bytes();
    if trimmed.len() != out.len() * 2 {
        return false;
    }
    for (i, dst) in out.iter_mut().enumerate() {
        let Some(&b_hi) = trimmed.get(2 * i) else {
            return false;
        };
        let Some(&b_lo) = trimmed.get(2 * i + 1) else {
            return false;
        };
        let (Some(hi), Some(lo)) = (hex_val(b_hi), hex_val(b_lo)) else {
            return false;
        };
        *dst = (hi << 4) | lo;
    }
    true
}
