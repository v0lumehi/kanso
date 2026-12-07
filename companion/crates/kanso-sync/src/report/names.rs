//! Finds the name of the game for a title id. Sources, in this order: `installed.json` from the
//! SD card, the bundled package registry, the game folder name on the card. Nothing is invented:
//! when no source has a name, the result is `None`.

use serde_json::Value;

use super::sanitize_log_text;
use crate::registry::load_bundled_registry;
use crate::storage::StorageBackend;
use crate::testrun::{GAME_ROOTS, npdm_aci_location, title_id_from_aci};

/// The longest game name that goes into a title or a summary.
const MAX_NAME_CHARS: usize = 80;
/// The most folder listings and file reads the folder scan may do (on USB each one is slow).
const SCAN_BUDGET: u32 = 120;

/// Makes text from an untrusted source (a folder name, a JSON value) safe for a public issue:
/// the same rules as the log files, one line, no backticks, at most 80 characters. Returns `None`
/// when nothing is left, when the text is only a title id, or when it was a keys path.
pub(super) fn clean_game_name(raw: &str) -> Option<String> {
    let text = sanitize_log_text(raw);
    let text: String = text
        .chars()
        .map(|c| if c.is_control() || c == '`' { ' ' } else { c })
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text: String = text.chars().take(MAX_NAME_CHARS).collect();
    let text = text.trim().to_owned();
    if text.is_empty() || text.starts_with("<KEYS_PATH>") || super::is_switch_title_id(&text) {
        return None;
    }
    Some(text)
}

pub(super) fn find_game_name(
    backend: &mut dyn StorageBackend,
    title_id: &str,
    installed_json: Option<&str>,
) -> Option<String> {
    if !super::is_switch_title_id(title_id) {
        return None;
    }
    if let Some(name) = installed_json.and_then(|t| name_from_installed_json(t, title_id)) {
        return Some(name);
    }
    if let Some(name) = name_from_registry(title_id) {
        return Some(name);
    }
    name_from_game_folders(backend, title_id)
}

fn name_from_registry(title_id: &str) -> Option<String> {
    let reg = load_bundled_registry().ok()?;
    reg.packages
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(title_id))
        .and_then(|p| clean_game_name(&p.name))
}

const NAME_KEYS: [&str; 4] = ["name", "title", "game_name", "game"];
const ID_KEYS: [&str; 3] = ["title_id", "titleid", "tid"];

fn name_in_object(map: &serde_json::Map<String, Value>) -> Option<String> {
    NAME_KEYS
        .iter()
        .find_map(|k| map.get(*k).and_then(Value::as_str))
        .and_then(clean_game_name)
}

fn walk_json(v: &Value, tid: &str) -> Option<String> {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                if k.eq_ignore_ascii_case(tid) {
                    match child {
                        Value::String(s) => {
                            if let Some(n) = clean_game_name(s) {
                                return Some(n);
                            }
                        }
                        Value::Object(m) => {
                            if let Some(n) = name_in_object(m) {
                                return Some(n);
                            }
                        }
                        _ => {}
                    }
                }
            }
            let has_id = ID_KEYS.iter().any(|k| {
                map.get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case(tid))
            });
            if has_id && let Some(n) = name_in_object(map) {
                return Some(n);
            }
            map.values().find_map(|c| walk_json(c, tid))
        }
        Value::Array(items) => items.iter().find_map(|c| walk_json(c, tid)),
        _ => None,
    }
}

pub(super) fn name_from_installed_json(text: &str, title_id: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    walk_json(&v, title_id)
}

/// The title id of a game folder from `exefs/main.npdm`, as a number.
fn folder_title_id(backend: &mut dyn StorageBackend, dir: &str) -> Option<u64> {
    let path = format!("{dir}/exefs/main.npdm");
    let header = backend.read_range(&path, 0, 0x80).ok()?;
    let (off, len) = npdm_aci_location(&header)?;
    let aci = backend.read_range(&path, off, len).ok()?;
    title_id_from_aci(&aci)
}

fn scan(
    backend: &mut dyn StorageBackend,
    dir: &str,
    depth: u32,
    budget: &mut u32,
    want: u64,
) -> Option<String> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    let mut entries = backend.list_dir(dir).ok()?;
    if entries.iter().any(|e| e.is_dir && e.name == "exefs") {
        if *budget < 2 {
            return None;
        }
        *budget -= 2;
        if folder_title_id(backend, dir) == Some(want) {
            let last = dir.rsplit('/').next().unwrap_or("");
            return clean_game_name(last);
        }
        return None;
    }
    if depth >= 3 {
        return None;
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for e in entries.into_iter().filter(|e| e.is_dir) {
        if let Some(n) = scan(
            backend,
            &format!("{dir}/{}", e.name),
            depth + 1,
            budget,
            want,
        ) {
            return Some(n);
        }
    }
    None
}

/// Looks for the game folder (a folder with `exefs/main.npdm` whose title id matches) under
/// `/games` and `/kanso/games`, up to three levels deep, and returns its cleaned folder name.
pub(super) fn name_from_game_folders(
    backend: &mut dyn StorageBackend,
    title_id: &str,
) -> Option<String> {
    let want = u64::from_str_radix(title_id, 16).ok()?;
    let mut budget = SCAN_BUDGET;
    GAME_ROOTS
        .iter()
        .find_map(|root| scan(backend, root, 0, &mut budget, want))
}
