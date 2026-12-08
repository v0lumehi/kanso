use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::installer::ProgressEvent;
use crate::storage::StorageBackend;
use crate::testrun::{Classification, classify, locate_run_files, one_line, parse_run_result};
use crate::updater::COMPANION_VERSION;

mod body;
mod names;

use body::{
    BodyFacts, count_shader_gap_lines, issue_title, issue_url, loader_version_from_log,
    missing_nvn_line,
};
use names::find_game_name;

const GITHUB_NEW_ISSUE_URL: &str = "https://github.com/v0lumehi/kanso/issues/new";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueReportBundle {
    pub zip_path: PathBuf,
    pub issue_url: String,
    pub included_files: Vec<String>,
    pub title_id: Option<String>,
    pub summary_line: String,
}

fn replace_user_prefix(line: &str, prefix: &str, sep: char) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    let lower_prefix = prefix.to_ascii_lowercase();
    loop {
        let lower_rest = rest.to_ascii_lowercase();
        let Some(pos) = lower_rest.find(&lower_prefix) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        if let Some(end) = after.find(sep) {
            out.push_str("<USER>");
            out.push(sep);
            rest = &after[end + 1..];
        } else {
            out.push_str("<USER>");
            break;
        }
    }
    out
}

fn replace_win_user_prefix(line: &str) -> String {
    let mut s = line.to_owned();
    for drv in ['c', 'd', 'e', 'f'] {
        let p = format!("{drv}:\\Users\\");
        s = replace_user_prefix(&s, &p, '\\');
    }
    s
}

pub fn sanitize_log_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for raw in input.lines() {
        let lower = raw.to_ascii_lowercase();
        if (lower.contains("prod.keys") || lower.contains("title.keys"))
            && (raw.contains('/') || raw.contains('\\'))
        {
            out.push_str("<KEYS_PATH>");
            out.push('\n');
            continue;
        }
        let mut s = replace_user_prefix(raw, "/Users/", '/');
        s = replace_user_prefix(&s, "/home/", '/');
        s = replace_win_user_prefix(&s);
        if let Some(idx) = s.find("uid=") {
            let tail = &s[idx + 4..];
            if tail.len() >= 32 && tail.bytes().take(32).all(|b| b.is_ascii_hexdigit()) {
                let mut masked = String::with_capacity(s.len());
                masked.push_str(&s[..idx + 4]);
                masked.push_str("<REDACTED>");
                masked.push_str(&s[idx + 36..]);
                s = masked;
            }
        }
        out.push_str(&s);
        out.push('\n');
    }
    if !input.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.as_bytes() {
        let is_unreserved = matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~');
        if is_unreserved {
            out.push(*b as char);
        } else {
            out.push('%');
            let hi = (b >> 4) & 0xF;
            let lo = b & 0xF;
            let hex = |v: u8| match v {
                0..=9 => (b'0' + v) as char,
                _ => (b'A' + (v - 10)) as char,
            };
            out.push(hex(hi));
            out.push(hex(lo));
        }
    }
    out
}

pub fn is_switch_title_id(s: &str) -> bool {
    s.len() == 16
        && s.bytes().all(|b| b.is_ascii_hexdigit())
        && (s.starts_with("0100") || s.starts_with("0400"))
}

pub fn extract_latest_title_id(loader_log: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for tok in loader_log.split(|c: char| !c.is_ascii_hexdigit()) {
        if is_switch_title_id(tok) {
            found = Some(tok.to_ascii_uppercase());
        }
    }
    found
}

fn read_tail_capped(backend: &mut dyn StorageBackend, path: &str, max_bytes: usize) -> Option<Vec<u8>> {
    if !backend.exists(path) {
        return None;
    }
    let sz = backend.file_size(path);
    if let Some(total) = sz {
        if total > max_bytes as u64 {
            let off = total - max_bytes as u64;
            if let Ok(mut chunk) = backend.read_range(path, off, max_bytes) {
                let mut out = Vec::from(format!("[...truncated {} leading bytes...]\n", off).as_bytes());
                out.append(&mut chunk);
                return Some(out);
            }
        }
    }
    backend.read_file(path).ok()
}

fn pick_highlights(loader_log: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in loader_log.lines() {
        let low = line.to_ascii_lowercase();
        if low.contains("soft-exit")
            || low.contains("exception")
            || low.contains("failed")
            || low.contains("oom")
            || low.contains("stall")
            || low.contains("error")
            || low.contains("abort")
        {
            out.push(line.to_owned());
        }
    }
    if out.len() > 20 {
        out = out.split_off(out.len() - 20);
    }
    out
}

fn default_export_dir() -> PathBuf {
    dirs::desktop_dir()
        .or_else(dirs::download_dir)
        .unwrap_or_else(std::env::temp_dir)
}

pub fn collect_and_export_issue_report(
    backend: &mut dyn StorageBackend,
    on_progress: impl FnMut(ProgressEvent),
) -> Result<IssueReportBundle, String> {
    collect_and_export_issue_report_to_dir(backend, &default_export_dir(), on_progress)
}

/// GitHub accepts attachments up to 25 MB.
const GITHUB_ATTACHMENT_LIMIT: u64 = 25_000_000;
/// Room for the zip headers and `summary.txt` when the size of the zip is estimated.
const ZIP_OVERHEAD_ESTIMATE: u64 = 64 * 1024;

/// Whether `frame.bmp` can go into the zip. The check uses the sizes before compression, so the
/// zip is always smaller than the number it checks.
pub(crate) fn frame_fits(other_bytes: u64, frame_bytes: u64) -> bool {
    other_bytes
        .saturating_add(frame_bytes)
        .saturating_add(ZIP_OVERHEAD_ESTIMATE)
        <= GITHUB_ATTACHMENT_LIMIT
}

fn read_clean_text(backend: &mut dyn StorageBackend, path: &str, cap: usize) -> Option<String> {
    let raw = read_tail_capped(backend, path, cap)?;
    Some(sanitize_log_text(&String::from_utf8_lossy(&raw)))
}

pub fn collect_and_export_issue_report_to_dir(
    backend: &mut dyn StorageBackend,
    out_dir: &Path,
    mut on_progress: impl FnMut(ProgressEvent),
) -> Result<IssueReportBundle, String> {
    let mut emit = |idx: usize, total: usize, label: &str| {
        on_progress(ProgressEvent {
            label: label.to_owned(),
            bytes_done: 0,
            bytes_total: 0,
            item_index: idx,
            item_count: total,
        });
    };

    emit(0, 6, "Collecting Switch 2 logs…");
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut loader_text = String::new();
    let mut crash_text: Option<String> = None;
    let mut run_result_text: Option<String> = None;

    // The loader's files of the last run: in /kanso/logs/<title id>/, or in /kanso/ when that run ended before the
    // loader knew the title id. The zip keeps the names it always had.
    let run_dir = locate_run_files(backend, None);
    let in_run = |name: &str| format!("{run_dir}/{name}");
    for (i, (sd_path, zip_name, cap)) in [
        (in_run("loader.log"), "kanso/loader.log", 2 * 1024 * 1024),
        (in_run("mesa.log"), "kanso/mesa.log", 1024 * 1024),
        (String::from("/kanso/kanso.log"), "kanso/kanso.log", 512 * 1024),
        (String::from("/kanso/launch.log"), "kanso/launch.log", 256 * 1024),
        (in_run("crash.log"), "kanso/crash.log", 256 * 1024),
        (in_run("run.result"), "kanso/run.result", 16 * 1024),
    ]
    .into_iter()
    .enumerate()
    {
        emit(i.min(3), 6, &format!("Reading {sd_path}…"));
        if let Some(txt) = read_clean_text(backend, &sd_path, cap) {
            match zip_name {
                "kanso/loader.log" => loader_text = txt.clone(),
                "kanso/crash.log" => crash_text = Some(txt.clone()),
                "kanso/run.result" => run_result_text = Some(txt.clone()),
                _ => {}
            }
            entries.push((zip_name.to_owned(), txt.into_bytes()));
        }
    }

    let mut installed_raw: Option<String> = None;
    for mp in ["/switch/kanso/installed.json", "/kanso/installed.json"] {
        if let Some(raw) = read_tail_capped(backend, mp, 256 * 1024) {
            installed_raw = Some(String::from_utf8_lossy(&raw).into_owned());
            let txt = sanitize_log_text(&String::from_utf8_lossy(&raw));
            entries.push(("kanso/installed.json".to_owned(), txt.into_bytes()));
            break;
        }
    }

    let run_result = run_result_text.as_deref().map(parse_run_result);
    let title_id = extract_latest_title_id(&loader_text).or_else(|| {
        run_result
            .as_ref()
            .and_then(|r| r.title.as_deref())
            .filter(|t| is_switch_title_id(t))
            .map(str::to_ascii_uppercase)
    });

    emit(4, 6, "Reading per-title configs & crash reports…");
    let mut shader_gap_text: Option<String> = None;
    if let Ok(kanso_dirs) = backend.list_dir("/kanso") {
        let mut dirs: Vec<String> = kanso_dirs
            .into_iter()
            .filter(|d| d.is_dir && is_switch_title_id(&d.name))
            .map(|d| d.name)
            .collect();
        // The reported title comes first, so the limit of 8 folders never leaves it out.
        let reported = title_id
            .as_deref()
            .and_then(|t| dirs.iter().position(|d| d.eq_ignore_ascii_case(t)));
        if let Some(pos) = reported {
            let d = dirs.remove(pos);
            dirs.insert(0, d);
        }
        for (n, d) in dirs.iter().take(8).enumerate() {
            for fname in ["runtime.ini", "switch2_pack.json"] {
                let p = format!("/kanso/{d}/switch2/{fname}");
                if let Some(txt) = read_clean_text(backend, &p, 256 * 1024) {
                    entries.push((format!("kanso/{d}/switch2/{fname}"), txt.into_bytes()));
                }
            }
            if n == 0 && reported.is_some() {
                let gaps = format!("/kanso/{d}/shader_gaps.txt");
                if let Some(txt) = read_clean_text(backend, &gaps, 256 * 1024) {
                    shader_gap_text = Some(txt.clone());
                    entries.push((format!("kanso/{d}/shader_gaps.txt"), txt.into_bytes()));
                }
                let skipped = format!("/kanso/{d}/switch2/skipped.json");
                if let Some(txt) = read_clean_text(backend, &skipped, 256 * 1024) {
                    entries.push((format!("kanso/{d}/switch2/skipped.json"), txt.into_bytes()));
                }
            }
        }
    }

    if let Ok(crashes) = backend.list_dir("/atmosphere/crash_reports") {
        let mut logs: Vec<String> = crashes
            .into_iter()
            .filter(|e| !e.is_dir && e.name.ends_with(".log"))
            .map(|e| e.name)
            .collect();
        logs.sort();
        for name in logs.into_iter().rev().take(3) {
            let p = format!("/atmosphere/crash_reports/{name}");
            if let Some(txt) = read_clean_text(backend, &p, 256 * 1024) {
                entries.push((format!("atmosphere/crash_reports/{name}"), txt.into_bytes()));
            }
        }
    }

    // frame.bmp is binary and is not changed: it goes in only when the zip stays under 25 MB.
    let mut frame_note: Option<String> = None;
    let frame_path = in_run("frame.bmp");
    if let Some(frame_bytes) = backend.file_size(&frame_path) {
        let other: u64 = entries.iter().map(|(_, d)| d.len() as u64).sum();
        if frame_fits(other, frame_bytes) {
            match backend.read_file(&frame_path) {
                Ok(data) => {
                    frame_note = Some(format!("included ({} bytes)", data.len()));
                    entries.push(("kanso/frame.bmp".to_owned(), data));
                }
                Err(e) => frame_note = Some(format!("not included (read failed: {e})")),
            }
        } else {
            frame_note = Some(format!(
                "left out: {frame_bytes} bytes would make the zip larger than GitHub's 25 MB attachment limit"
            ));
        }
    }

    let game_name = title_id
        .as_deref()
        .and_then(|t| find_game_name(backend, t, installed_raw.as_deref()));
    let classification = run_result_text.as_deref().map(|rr| {
        classify(
            Some(rr),
            Some(loader_text.as_str()),
            crash_text.as_deref(),
        )
    });
    let outcome_line = classification.as_ref().map(outcome_text);
    let highlights = pick_highlights(&loader_text);
    let mut tail_lines: Vec<&str> = loader_text.lines().collect();
    if tail_lines.len() > 30 {
        tail_lines = tail_lines.split_off(tail_lines.len() - 30);
    }
    let loader_version = loader_version_from_log(&loader_text);

    let included_files: Vec<String> = entries.iter().map(|(k, _)| k.clone()).collect();
    let tid_label = title_id.as_deref().unwrap_or("unknown");
    let mut summary = format!(
        "Kanso Companion: v{COMPANION_VERSION}\nHost: {} / {}\nDevice: {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        backend.device_label(),
    );
    if let Some(n) = &game_name {
        summary.push_str(&format!("Game: {n}\n"));
    }
    summary.push_str(&format!("Title ID: {tid_label}\n"));
    if let Some(v) = &loader_version {
        summary.push_str(&format!("Kanso loader: {v}\n"));
    }
    if let Some(o) = &outcome_line {
        summary.push_str(&format!("Run result: {o}\n"));
    }
    if let Some(c) = &classification {
        if let Some(l) = missing_nvn_line(&c.missing_nvn) {
            summary.push_str(&format!("Missing NVN functions: {l}\n"));
        }
    }
    let gap_count = shader_gap_text.as_deref().map(count_shader_gap_lines);
    if let (Some(n), Some(text)) = (gap_count, shader_gap_text.as_deref()) {
        summary.push_str(&format!(
            "Shader keys missing from the pack: {n} (non-empty lines of shader_gaps.txt without #)\n"
        ));
        summary.push_str("First lines of shader_gaps.txt:\n");
        for l in text.lines().take(10) {
            summary.push_str(&format!("  {l}\n"));
        }
    }
    if let Some(n) = &frame_note {
        summary.push_str(&format!("frame.bmp: {n}\n"));
    }
    summary.push_str(&format!("Files ({}):\n", included_files.len()));
    for f in &included_files {
        summary.push_str(&format!("  - {f}\n"));
    }
    if !highlights.is_empty() {
        summary.push_str("\nError highlights:\n");
        for h in &highlights {
            summary.push_str(&format!("  {h}\n"));
        }
    }
    if !tail_lines.is_empty() {
        summary.push_str("\nLast lines of loader.log:\n");
        for l in &tail_lines {
            summary.push_str(&format!("  {l}\n"));
        }
    }
    entries.insert(0, (String::from("summary.txt"), summary.into_bytes()));

    emit(5, 6, "Writing bug report archive…");
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Create {}: {e}", out_dir.display()))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let zip_name = format!("kanso-bug-report-{ts}.zip");
    let zip_path = out_dir.join(&zip_name);
    let file = std::fs::File::create(&zip_path)
        .map_err(|e| format!("Create {}: {e}", zip_path.display()))?;
    let mut zw = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in &entries {
        zw.start_file(name, opts)
            .map_err(|e| format!("Zip {name}: {e}"))?;
        zw.write_all(data)
            .map_err(|e| format!("Zip write {name}: {e}"))?;
    }
    zw.finish().map_err(|e| format!("Finalize zip: {e}"))?;

    let issue_title = issue_title(game_name.as_deref(), tid_label);
    let snippet = if !highlights.is_empty() {
        highlights.join("\n")
    } else {
        tail_lines.join("\n")
    };
    let facts = BodyFacts {
        game_name: game_name.clone(),
        title_id: title_id.clone(),
        companion_version: COMPANION_VERSION.to_owned(),
        host: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
        loader_version,
        outcome_line,
        shader_gaps: gap_count,
        missing_nvn_line: classification
            .as_ref()
            .and_then(|c| missing_nvn_line(&c.missing_nvn)),
        file_count: included_files.len(),
        snippet,
        zip_name,
    };
    let issue_url = issue_url(&issue_title, &facts);

    let name_part = game_name
        .as_deref()
        .map(|n| format!("{n}, "))
        .unwrap_or_default();
    let summary_line = format!(
        "Saved {} ({} file(s), {name_part}Title ID: {tid_label}).",
        zip_path.display(),
        included_files.len()
    );
    Ok(IssueReportBundle {
        zip_path,
        issue_url,
        included_files,
        title_id,
        summary_line,
    })
}

/// One line for the body and `summary.txt`: `frozen: <where>`, with the first frame and the
/// present count when the loader gave them. Cleaned like log text.
fn outcome_text(c: &Classification) -> String {
    let mut s = c.outcome.label().to_owned();
    if let Some(at) = c.stopped_at.as_deref().filter(|a| !a.is_empty()) {
        s.push_str(&format!(": {}", one_line(&sanitize_log_text(at), 160)));
    }
    let mut extra = Vec::new();
    if let Some(ms) = c.first_frame_ms {
        extra.push(format!("first frame {ms} ms"));
    }
    if let Some(p) = c.presents {
        extra.push(format!("{p} presents"));
    }
    if !extra.is_empty() {
        s.push_str(&format!(" ({})", extra.join(", ")));
    }
    s
}

/// Opens the pre-filled GitHub issue in the browser.
pub fn open_issue(bundle: &IssueReportBundle) -> Result<(), String> {
    let quiet = |cmd: &mut Command| {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Open browser: {e}"))
    };
    #[cfg(target_os = "macos")]
    return quiet(Command::new("open").arg(&bundle.issue_url));
    #[cfg(target_os = "windows")]
    return quiet(Command::new("cmd").args(["/C", "start", "", &bundle.issue_url]));
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return quiet(Command::new("xdg-open").arg(&bundle.issue_url));
}

/// Shows the zip in the file manager. For callers with no window to drag the zip from.
pub fn reveal_bundle(bundle: &IssueReportBundle) {
    let quiet = |cmd: &mut Command| {
        let _ = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    };
    #[cfg(target_os = "macos")]
    quiet(Command::new("open").arg("-R").arg(&bundle.zip_path));
    #[cfg(target_os = "windows")]
    quiet(Command::new("explorer").arg(format!("/select,{}", bundle.zip_path.display())));
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    if let Some(dir) = bundle.zip_path.parent() {
        quiet(Command::new("xdg-open").arg(dir));
    }
}

/// Shows the zip in the file manager and opens the issue in the browser.
pub fn open_issue_and_reveal_bundle(bundle: &IssueReportBundle) -> Result<(), String> {
    reveal_bundle(bundle);
    open_issue(bundle)
}

#[cfg(test)]
mod tests;
