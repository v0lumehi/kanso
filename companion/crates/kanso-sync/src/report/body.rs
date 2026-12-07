//! The pre-filled GitHub issue: title, body and URL, and the small facts the body is made of.

use super::{GITHUB_NEW_ISSUE_URL, percent_encode};
use crate::testrun::{MissingNvn, one_line};

/// The URL must stay well under 6000 characters after percent-encoding.
pub(super) const MAX_URL_LEN: usize = 5000;
/// The most bytes of log lines in the body (cut further when the URL is too long).
pub(super) const SNIPPET_MAX_BYTES: usize = 1200;
const NVN_NAMES_SHOWN: usize = 3;

/// Everything the body shows. Each `Option` that is `None` leaves its line out.
#[derive(Clone, Debug, Default)]
pub(super) struct BodyFacts {
    pub game_name: Option<String>,
    pub title_id: Option<String>,
    pub companion_version: String,
    pub host: String,
    pub loader_version: Option<String>,
    pub outcome_line: Option<String>,
    pub shader_gaps: Option<usize>,
    pub missing_nvn_line: Option<String>,
    pub file_count: usize,
    pub snippet: String,
    pub zip_name: String,
}

/// `[Bug] <Game Name> (<title id>): `; without a name `[Bug] <title id>: ` (as before).
pub(super) fn issue_title(game_name: Option<&str>, tid_label: &str) -> String {
    match game_name {
        Some(n) => format!("[Bug] {n} ({tid_label}): "),
        None => format!("[Bug] {tid_label}: "),
    }
}

/// The last `max` bytes of `s`, cut at a character boundary.
pub(super) fn tail_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

pub(super) fn issue_body(f: &BodyFacts, snippet_max: usize) -> String {
    let mut b = String::new();
    b.push_str(&format!(
        "- **Game:** {}\n",
        f.game_name.as_deref().unwrap_or("unknown")
    ));
    b.push_str(&format!(
        "- **Title ID:** `{}`\n",
        f.title_id.as_deref().unwrap_or("unknown")
    ));
    b.push_str(&format!(
        "- **Kanso Companion:** v{} ({})\n",
        f.companion_version, f.host
    ));
    if let Some(v) = &f.loader_version {
        b.push_str(&format!("- **Kanso loader:** {v}\n"));
    }
    if let Some(o) = &f.outcome_line {
        b.push_str(&format!("- **Run result:** {o}\n"));
    }
    if let Some(n) = f.shader_gaps.filter(|n| *n > 0) {
        b.push_str(&format!(
            "- **Shaders:** {n} shader keys missing from the pack\n"
        ));
    }
    if let Some(l) = &f.missing_nvn_line {
        b.push_str(&format!("- **Missing NVN functions:** {l}\n"));
    }
    b.push_str(&format!("- **Collected files:** {}\n\n", f.file_count));
    b.push_str("### What happened?\n<!-- Describe the crash, freeze, or graphical glitch -->\n\n");
    let snip = tail_bytes(&f.snippet, snippet_max).trim();
    b.push_str("### Key log lines\n```\n");
    b.push_str(if snip.is_empty() {
        "No loader.log found on SD"
    } else {
        snip
    });
    b.push_str("\n```\n\n");
    b.push_str(&attach_line(&f.zip_name));
    b.push('\n');
    b
}

pub(super) fn attach_line(zip_name: &str) -> String {
    format!(
        "Please attach `{zip_name}` to this issue by dragging it into this box. The report cannot be worked on without it."
    )
}

fn url_for(title: &str, body: &str) -> String {
    format!(
        "{GITHUB_NEW_ISSUE_URL}?title={}&body={}",
        percent_encode(title),
        percent_encode(body)
    )
}

/// Builds the URL. When it is too long the log lines are cut (half, then none) and last the
/// short fallback body is used (game, title id, the attach line).
pub(super) fn issue_url(title: &str, f: &BodyFacts) -> String {
    for max in [SNIPPET_MAX_BYTES, 600, 300, 0] {
        let url = url_for(title, &issue_body(f, max));
        if url.len() <= MAX_URL_LEN {
            return url;
        }
    }
    let short = format!(
        "- **Game:** {}\n- **Title ID:** `{}`\n- **Kanso Companion:** v{}\n\n{}\n",
        f.game_name.as_deref().unwrap_or("unknown"),
        f.title_id.as_deref().unwrap_or("unknown"),
        f.companion_version,
        attach_line(&f.zip_name),
    );
    url_for(title, &short)
}

/// Counts the lines of `shader_gaps.txt` that are not empty and do not start with `#`.
pub(super) fn count_shader_gap_lines(text: &str) -> usize {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .count()
}

/// `a, b, c (+N)`: the first three names and how many more there are.
pub(super) fn missing_nvn_line(m: &MissingNvn) -> Option<String> {
    if m.is_empty() {
        return None;
    }
    let names: Vec<String> = m
        .calls
        .iter()
        .take(NVN_NAMES_SHOWN)
        .map(|c| one_line(&c.name, 60))
        .collect();
    let rest = (m.calls.len().saturating_sub(NVN_NAMES_SHOWN) as u64).saturating_add(m.more);
    Some(match (names.is_empty(), rest) {
        (true, n) => format!("{n} functions"),
        (false, 0) => names.join(", "),
        (false, n) => format!("{} (+{n})", names.join(", ")),
    })
}

/// A loader version from a log line such as `kanso-loader v0.1.1 ...`: the first token that looks
/// like `1.2.3` (an optional leading `v`) on a line that names the loader. `None` when no line
/// has one.
pub(super) fn loader_version_from_log(log: &str) -> Option<String> {
    for line in log.lines() {
        let low = line.to_ascii_lowercase();
        if !(low.contains("kanso-loader") || low.contains("kanso loader")) {
            continue;
        }
        for tok in
            line.split(|c: char| c.is_whitespace() || c == '=' || c == ',' || c == '(' || c == ')')
        {
            let t = tok.trim_start_matches(['v', 'V']);
            let parts: Vec<&str> = t.split('.').collect();
            if parts.len() >= 3
                && parts[..3]
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                && tok.len() <= 32
            {
                return Some(tok.trim_start_matches(['v', 'V']).to_owned());
            }
        }
    }
    None
}
