use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::classifier::classify_path;
use crate::installer::{ProgressEvent, transfer_items};
use crate::storage::StorageBackend;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ResolutionPreset {
    Native1x,
    Crisp15x,
    #[default]
    Ultra2x,
}

impl ResolutionPreset {
    pub fn scale(self) -> f32 {
        match self {
            Self::Native1x => 1.0,
            Self::Crisp15x => 1.5,
            Self::Ultra2x => 2.0,
        }
    }

    pub fn cli_value(self) -> &'static str {
        match self {
            Self::Native1x => "1.0",
            Self::Crisp15x => "1.5",
            Self::Ultra2x => "2.0",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Native1x => 0,
            Self::Crisp15x => 1,
            Self::Ultra2x => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Crisp15x,
            2 => Self::Ultra2x,
            _ => Self::Native1x,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Native1x => "1× Native",
            Self::Crisp15x => "1.5× HD",
            Self::Ultra2x => "2× 4K",
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FpsPreset {
    Stock,
    #[default]
    Fps60,
    Uncapped,
}

impl FpsPreset {
    pub fn index(self) -> usize {
        match self {
            Self::Stock => 0,
            Self::Fps60 => 1,
            Self::Uncapped => 2,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Fps60,
            2 => Self::Uncapped,
            _ => Self::Stock,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stock => "Stock",
            Self::Fps60 => "60 FPS",
            Self::Uncapped => "Uncapped",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Switch2BuildOptions {
    pub input_path: PathBuf,
    pub keys_path: Option<PathBuf>,
    pub output_dir: Option<PathBuf>,
    pub nxb_path: Option<PathBuf>,
    pub resolution: ResolutionPreset,
    pub fps: FpsPreset,
    pub auto_analyze: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Switch2BuildReport {
    pub output_dir: PathBuf,
    pub pack_file: PathBuf,
    pub meta_file: PathBuf,
    pub title_id: String,
    pub shader_count: u32,
    pub resolution_scale: f32,
    pub target_fps: u32,
    pub pack_bytes: u64,
    pub log_tail: Vec<String>,
}

fn push_tail(tail: &mut VecDeque<String>, line: String, cap: usize) {
    let clean = line.trim();
    if clean.is_empty() {
        return;
    }
    if tail.len() >= cap {
        tail.pop_front();
    }
    tail.push_back(clean.to_string());
}

fn binary_name() -> &'static str {
    if cfg!(windows) { "nxb.exe" } else { "nxb" }
}

/// Where the nxb in use comes from.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NxbSource {
    /// The `KANSO_NXB_BIN` environment variable.
    EnvVar,
    /// A build in a local nxkit checkout.
    DeveloperBuild,
    /// The nxkit release that the Companion downloaded.
    Release,
    /// A copy next to the Companion program.
    NextToApp,
    /// A program on `PATH`.
    Path,
    /// The file that the user picked in the Build tab.
    Picked,
}

impl NxbSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::EnvVar => "KANSO_NXB_BIN",
            Self::DeveloperBuild => "developer build",
            Self::Release => "nxkit release",
            Self::NextToApp => "next to the app",
            Self::Path => "PATH",
            Self::Picked => "picked file",
        }
    }
}

/// The nxb that a build uses, where it comes from, and its version when known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NxbChoice {
    pub path: PathBuf,
    pub source: NxbSource,
    pub version: Option<String>,
}

/// The places that can hold nxb, in the order of `choose_nxb`.
#[derive(Clone, Debug, Default)]
pub struct NxbCandidates {
    pub env: Option<PathBuf>,
    pub developer: Vec<PathBuf>,
    /// The downloaded release and its version.
    pub release: Option<(PathBuf, String)>,
    pub fallback: Vec<(PathBuf, NxbSource)>,
}

/// Picks nxb: `KANSO_NXB_BIN`, then a developer build unless the downloaded release is newer, then the downloaded
/// release, then a copy next to the app or on `PATH`.
///
/// A developer build with the same version as the release wins: it is that release or a later commit before the
/// version bump. A developer build whose version cannot be read loses to the release. `version_of` runs only when
/// a developer build and a release are both there.
pub fn choose_nxb(c: &NxbCandidates, mut version_of: impl FnMut(&Path) -> Option<String>) -> Option<NxbChoice> {
    if let Some(p) = c.env.as_ref().filter(|p| p.is_file()) {
        return Some(NxbChoice { path: p.clone(), source: NxbSource::EnvVar, version: None });
    }
    let release = c.release.as_ref().filter(|(p, _)| p.is_file());
    if let Some(dev) = c.developer.iter().find(|p| p.is_file()) {
        let Some((_, rel_ver)) = release else {
            return Some(NxbChoice { path: dev.clone(), source: NxbSource::DeveloperBuild, version: None });
        };
        if let Some(dev_ver) = version_of(dev)
            && !crate::updater::is_newer_version(&dev_ver, rel_ver)
        {
            return Some(NxbChoice { path: dev.clone(), source: NxbSource::DeveloperBuild, version: Some(dev_ver) });
        }
    }
    if let Some((p, v)) = release {
        return Some(NxbChoice { path: p.clone(), source: NxbSource::Release, version: Some(v.clone()) });
    }
    c.fallback.iter().find(|(p, _)| p.is_file()).map(|(p, source)| NxbChoice {
        path: p.clone(),
        source: *source,
        version: None,
    })
}

/// The version that `nxb version` prints (`nxb 0.18.1`), without a leading `v`.
pub fn nxb_version(nxb: &Path) -> Option<String> {
    let out = Command::new(nxb).arg("version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_nxb_version(&String::from_utf8_lossy(&out.stdout))
}

fn parse_nxb_version(stdout: &str) -> Option<String> {
    let line = stdout.lines().find(|l| !l.trim().is_empty())?;
    let ver = line.trim().strip_prefix("nxb").unwrap_or(line).trim();
    let ver = crate::registry::normalize_version(ver.split_whitespace().next()?);
    ver.starts_with(|c: char| c.is_ascii_digit()).then(|| ver.to_string())
}

/// The places on this computer that can hold nxb.
pub fn nxb_candidates() -> NxbCandidates {
    let bin = binary_name();
    let mut developer = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        developer.push(cwd.join("nxkit/target/release").join(bin));
        developer.push(cwd.join("../nxkit/target/release").join(bin));
        developer.push(cwd.join("nxkit/target/debug").join(bin));
        developer.push(cwd.join("../nxkit/target/debug").join(bin));
    }
    let mut fallback = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            fallback.push((dir.join(bin), NxbSource::NextToApp));
            for anc in dir.ancestors().take(5) {
                developer.push(anc.join("nxkit/target/release").join(bin));
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        developer.push(home.join("repos/me/nxkit/target/release").join(bin));
        developer.push(home.join("repos/nxkit/target/release").join(bin));
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            fallback.push((dir.join(bin), NxbSource::Path));
        }
    }
    let release = crate::nxb_release::installed_release(&crate::nxb_release::default_release_root())
        .map(|rec| (rec.nxb, rec.version));
    NxbCandidates { env: std::env::var_os("KANSO_NXB_BIN").map(PathBuf::from), developer, release, fallback }
}

/// Finds nxb (see `choose_nxb`) and reads its version when the choice did not need it.
pub fn detect_nxb() -> Option<NxbChoice> {
    let mut choice = choose_nxb(&nxb_candidates(), nxb_version)?;
    if choice.version.is_none() {
        choice.version = nxb_version(&choice.path);
    }
    Some(choice)
}

/// The nxb to use, without its version (see `choose_nxb`).
pub fn detect_nxb_binary() -> Option<PathBuf> {
    choose_nxb(&nxb_candidates(), nxb_version).map(|c| c.path)
}

pub fn detect_prod_keys() -> Option<PathBuf> {
    if let Some(env_keys) = std::env::var_os("KANSO_PROD_KEYS") {
        let p = PathBuf::from(env_keys);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(home) = dirs::home_dir() {
        let switch_keys = home.join(".switch/prod.keys");
        if switch_keys.is_file() {
            return Some(switch_keys);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local_keys = cwd.join("prod.keys");
        if local_keys.is_file() {
            return Some(local_keys);
        }
    }
    None
}

fn sanitize_stem(name: &str) -> String {
    let out: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() { String::from("game") } else { trimmed.to_string() }
}

pub fn default_output_dir(input_path: &Path) -> PathBuf {
    let stem = input_path
        .file_stem()
        .or_else(|| input_path.file_name())
        .and_then(|s| s.to_str())
        .map(sanitize_stem)
        .unwrap_or_else(|| String::from("game"));
    let base = dirs::data_local_dir()
        .map(|d| d.join("Kanso/switch2-packs"))
        .unwrap_or_else(|| PathBuf::from("/tmp/kanso-switch2-packs"));
    base.join(stem)
}

fn is_nup_input(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("nup"))
}

fn is_package_file(path: &Path) -> bool {
    let is_apple_double = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("._"));
    if is_apple_double {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "nsp" | "nsz" | "xci" | "xcz" | "nup"))
}

pub fn collect_game_packages(path: &Path) -> Vec<PathBuf> {
    if path.is_file() {
        return vec![path.to_path_buf()];
    }
    if !path.is_dir() {
        return Vec::new();
    }
    let mut pkgs: Vec<PathBuf> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_package_file(p))
        .collect();
    pkgs.sort();
    pkgs
}

pub fn build_nxb_args(opts: &Switch2BuildOptions, out_dir: &Path) -> Vec<String> {
    let mut args = vec![
        String::from("build"),
        opts.input_path.to_string_lossy().into_owned(),
        String::from("--platform"),
        String::from("switch2"),
        String::from("--progress"),
        String::from("json"),
        String::from("-o"),
        out_dir.to_string_lossy().into_owned(),
        String::from("--resolution-scale"),
        opts.resolution.cli_value().to_string(),
    ];

    let nup_only = is_nup_input(&opts.input_path)
        || (opts.input_path.is_dir() && {
            let pkgs = collect_game_packages(&opts.input_path);
            !pkgs.is_empty() && pkgs.iter().all(|p| is_nup_input(p))
        });

    if !nup_only {
        if let Some(keys) = &opts.keys_path {
            args.push(String::from("-k"));
            args.push(keys.to_string_lossy().into_owned());
        }
    }

    match opts.fps {
        FpsPreset::Stock => {}
        FpsPreset::Fps60 => args.push(String::from("--60fps")),
        FpsPreset::Uncapped => {
            args.push(String::from("--present-interval"));
            args.push(String::from("0"));
        }
    }

    if opts.auto_analyze {
        args.push(String::from("--auto-analyze"));
    }

    args
}

pub fn parse_pack_meta_json(
    meta_path: &Path,
    pack_path: &Path,
    out_dir: &Path,
    log_tail: Vec<String>,
) -> Result<Switch2BuildReport, String> {
    let raw = fs::read_to_string(meta_path).map_err(|e| format!("Failed reading {}: {e}", meta_path.display()))?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("Failed parsing {}: {e}", meta_path.display()))?;

    let title_id = val.get("title_id").and_then(Value::as_str).unwrap_or("0000000000000000").to_string();
    let shader_count = val.get("shader_count").and_then(Value::as_u64).unwrap_or(0).min(u64::from(u32::MAX)) as u32;
    let resolution_scale = val.get("resolution_scale").and_then(Value::as_f64).unwrap_or(1.0) as f32;
    let target_fps = val.get("target_fps").and_then(Value::as_u64).unwrap_or(0).min(u64::from(u32::MAX)) as u32;
    let pack_bytes = fs::metadata(pack_path).map(|m| m.len()).unwrap_or(0);

    Ok(Switch2BuildReport {
        output_dir: out_dir.to_path_buf(),
        pack_file: pack_path.to_path_buf(),
        meta_file: meta_path.to_path_buf(),
        title_id,
        shader_count,
        resolution_scale,
        target_fps,
        pack_bytes,
        log_tail,
    })
}

fn parse_json_progress_line(line: &str) -> (String, u64, u64, Option<String>) {
    if let Ok(val) = serde_json::from_str::<Value>(line) {
        let ev = val.get("ev").or_else(|| val.get("event")).and_then(Value::as_str);
        let stage = val
            .get("name")
            .or_else(|| val.get("stage"))
            .or_else(|| val.get("phase"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let step = val.get("step").and_then(Value::as_str).filter(|s| !s.is_empty());
        let msg = val
            .get("msg")
            .or_else(|| val.get("message"))
            .or_else(|| val.get("summary"))
            .or_else(|| val.get("detail"))
            .or_else(|| val.get("note"))
            .or_else(|| val.get("title"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let done = val.get("done").and_then(Value::as_u64).unwrap_or(0);
        let total = val.get("total").and_then(Value::as_u64).unwrap_or(0);

        if ev == Some("say") {
            if let Some(m) = msg {
                return (m.to_string(), done, total, Some(m.to_string()));
            }
        }

        let label = match (stage, msg.or(step)) {
            (Some(s), Some(m)) => format!("{s}: {m}"),
            (Some(s), None) => String::from(s),
            (None, Some(m)) => String::from(m),
            (None, None) => String::from(ev.unwrap_or("Building")),
        };
        let log_line = if msg.is_some() || step.is_some() || stage.is_some() { Some(label.clone()) } else { None };
        (label, done, total, log_line)
    } else {
        (line.to_string(), 0, 0, Some(line.to_string()))
    }
}

fn run_nxb_once(
    nxb: &Path,
    args: &[String],
    on_progress: &mut impl FnMut(ProgressEvent, Option<String>),
) -> Result<Vec<String>, (i32, Vec<String>)> {
    let mut child = Command::new(nxb)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| (-1, vec![format!("Failed launching {}: {e}", nxb.display())]))?;

    let stderr_handle = child.stderr.take().map(|err| {
        std::thread::spawn(move || {
            let mut lines = VecDeque::with_capacity(24);
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                push_tail(&mut lines, line, 20);
            }
            lines.into_iter().collect::<Vec<_>>()
        })
    });

    let mut tail = VecDeque::with_capacity(24);
    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let clean = line.trim();
            if clean.is_empty() {
                continue;
            }
            let (label, done, total, log_line) = parse_json_progress_line(clean);
            if let Some(ref log) = log_line {
                push_tail(&mut tail, log.clone(), 20);
            }
            on_progress(
                ProgressEvent { label, bytes_done: done, bytes_total: total, item_index: 0, item_count: 1 },
                log_line,
            );
        }
    }

    let status = child.wait().map_err(|e| (-1, vec![format!("Failed waiting for nxb: {e}")]))?;
    let stderr_lines = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    for line in &stderr_lines {
        push_tail(&mut tail, line.clone(), 20);
    }

    let tail_vec: Vec<String> = tail.into_iter().collect();
    if status.success() { Ok(tail_vec) } else { Err((status.code().unwrap_or(-1), tail_vec)) }
}

/// nxb exit code for "not supported yet" (nxkit `exit::fail(4, ...)`). Some of these failures are about the title
/// module (it is made for another update of the game) and the generic analyzer can build the game without it; others
/// are about the game itself (see [`GAME_UNSUPPORTED`]) and fail on the generic path the same way.
const NXB_EXIT_UNSUPPORTED: i32 = 4;
/// nxb exit code for damaged or incomplete package data. A retry cannot fix it.
const NXB_EXIT_DAMAGED: i32 = 3;
/// nxb exit code for a missing `prod.keys`. A retry cannot fix it.
const NXB_EXIT_MISSING_KEYS: i32 = 6;

/// Texts of exit-4 failures that the generic analyzer meets as well: the game's files need its own Oodle/LZ5 decoder
/// (Pokémon Scarlet), or the game does not use NVN. A retry would only replace nxb's error with a less clear one.
const GAME_UNSUPPORTED: [&str; 2] = ["needs the game's own decoder", "requires an NVN title"];

/// Whether a failed run is repeated with `--auto-analyze`: a failure of the title module is, a failure that is about
/// the input (damaged data, missing keys, a game the generic path cannot build either) is final.
fn retry_with_auto_analyze(code: i32, tail: &[String], auto_analyze: bool) -> bool {
    if auto_analyze || matches!(code, NXB_EXIT_DAMAGED | NXB_EXIT_MISSING_KEYS) {
        return false;
    }
    !(code == NXB_EXIT_UNSUPPORTED && tail.iter().any(|l| GAME_UNSUPPORTED.iter().any(|t| l.contains(t))))
}

fn format_nxb_failure(code: i32, tail: Vec<String>) -> String {
    let hint = match code {
        NXB_EXIT_MISSING_KEYS => " (missing prod.keys — select prod.keys or use an unencrypted .nup)",
        NXB_EXIT_UNSUPPORTED => " (not supported yet)",
        NXB_EXIT_DAMAGED => " (damaged or incomplete package data)",
        _ => "",
    };
    let errors: Vec<&str> = tail
        .iter()
        .map(String::as_str)
        .filter(|l| {
            let low = l.trim_start().to_ascii_lowercase();
            low.contains("nxb: error:") || low.contains("unsupported:") || low.starts_with("error:")
        })
        .collect();
    let snippet = if !errors.is_empty() {
        let start = errors.len().saturating_sub(3);
        errors[start..].join(" | ")
    } else {
        let start = tail.len().saturating_sub(5);
        tail[start..].join(" | ")
    };
    if snippet.is_empty() {
        format!("nxb exited with code {code}{hint}")
    } else {
        format!("nxb exited with code {code}{hint}: {snippet}")
    }
}

pub fn detect_native_switch2_title(input_dir: &Path) -> Option<(String, String)> {
    if let Some(dir_name) = input_dir.file_name().and_then(|s| s.to_str()) {
        if let Some(tid) = crate::classifier::extract_title_id(dir_name) {
            if tid.to_ascii_lowercase().starts_with("04") {
                return Some((tid, crate::classifier::clean_display_title(dir_name)));
            }
        }
    }
    for pkg in collect_game_packages(input_dir) {
        let item = classify_path(&pkg);
        if let Some(tid) = item.title_id {
            if tid.to_ascii_lowercase().starts_with("04") {
                return Some((tid, item.clean_title));
            }
        }
    }
    None
}

pub fn run_switch2_build(
    opts: &Switch2BuildOptions,
    mut on_progress: impl FnMut(ProgressEvent, Option<String>),
) -> Result<Switch2BuildReport, String> {
    if !opts.input_path.is_dir() {
        return Err(format!(
            "Game input must be a folder containing Switch 1 packages (.nsp/.nsz/.xci/.xcz/.nup): {}",
            opts.input_path.display()
        ));
    }
    if let Some((tid, name)) = detect_native_switch2_title(&opts.input_path) {
        return Err(format!(
            "Native Switch 2 game detected ({name} · {tid}) — Switch 2 games already run natively and do not need Switch 1 shader recompilation. Use the Transfer tab directly."
        ));
    }
    let input = crate::graphics::input_graphics(&opts.input_path);
    if let Some(g) = &input
        && !crate::graphics::needs_shader_pack(g.api)
    {
        return Err(crate::graphics::api_guidance(g.api, &g.name));
    }
    let game_name = input.map(|g| g.name).unwrap_or_else(|| String::from("This game"));
    let refused = |tail: &[String]| {
        crate::graphics::api_from_nxb_refusal(tail)
            .filter(|api| !crate::graphics::needs_shader_pack(*api))
            .map(|api| crate::graphics::api_guidance(api, &game_name))
    };

    let nxb = opts
        .nxb_path
        .clone()
        .or_else(detect_nxb_binary)
        .ok_or_else(|| String::from("nxb binary not found. Build nxkit or pick the nxb binary in Toolchain."))?;
    if !nxb.is_file() {
        return Err(format!("nxb binary does not exist: {}", nxb.display()));
    }

    let out_dir = opts.output_dir.clone().unwrap_or_else(|| default_output_dir(&opts.input_path));
    if let Some(parent) = out_dir.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }

    let args = build_nxb_args(opts, &out_dir);
    on_progress(
        ProgressEvent {
            label: format!("Running {} for Switch 2…", nxb.display()),
            bytes_done: 5,
            bytes_total: 100,
            item_index: 0,
            item_count: 1,
        },
        Some(format!("$ {} {}", nxb.display(), args.join(" "))),
    );

    let tail = match run_nxb_once(&nxb, &args, &mut on_progress) {
        Ok(tail) => tail,
        Err((_code, first_tail)) if refused(&first_tail).is_some() => {
            return Err(refused(&first_tail).unwrap_or_default());
        }
        Err((code, first_tail)) if retry_with_auto_analyze(code, &first_tail, opts.auto_analyze) => {
            let msg =
                String::from("Title module unavailable for this build — retrying with generic Switch 2 analyzer…");
            on_progress(
                ProgressEvent { label: msg.clone(), bytes_done: 10, bytes_total: 100, item_index: 0, item_count: 1 },
                Some(msg),
            );
            let mut retry_opts = opts.clone();
            retry_opts.auto_analyze = true;
            let retry_args = build_nxb_args(&retry_opts, &out_dir);
            on_progress(
                ProgressEvent {
                    label: String::from("Retrying with --auto-analyze…"),
                    bytes_done: 12,
                    bytes_total: 100,
                    item_index: 0,
                    item_count: 1,
                },
                Some(format!("$ {} {}", nxb.display(), retry_args.join(" "))),
            );
            run_nxb_once(&nxb, &retry_args, &mut on_progress).map_err(|(retry_code, retry_tail)| {
                refused(&retry_tail).unwrap_or_else(|| format_nxb_failure(retry_code, retry_tail))
            })?
        }
        Err((code, tail)) => return Err(format_nxb_failure(code, tail)),
    };

    let pack_file = out_dir.join("shaders.spvpack");
    let meta_file = out_dir.join("switch2_pack.json");
    let report = parse_pack_meta_json(&meta_file, &pack_file, &out_dir, tail)?;
    if report.shader_count == 0 {
        return Err(String::from(
            "nxb found no NVN shaders in this game (0 shaders translated), so there is no shader pack to build. Use Report Issue so the game can be checked.",
        ));
    }
    Ok(report)
}

fn normalize_tid_hex(raw: &str) -> String {
    let hex: String = raw
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if hex.is_empty() {
        String::from("unknown")
    } else if hex.len() < 16 {
        format!("{hex:0>16}")
    } else {
        hex[..16].to_string()
    }
}

/// The pack builder's list of shaders that are not in the pack (written next to `shaders.spvpack`).
const SKIPPED_FILE: &str = "skipped.json";
/// Replaces an old `skipped.json` on the card when the new pack came without one.
const NO_SKIPPED_LIST: &str =
    "{\n \"schema_version\": 1,\n \"shaders\": null,\n \"note\": \"the pack builder wrote no list for this pack\"\n}\n";

pub fn deploy_switch2_pack(
    backend: &mut dyn StorageBackend,
    report: &Switch2BuildReport,
    source_game: Option<&Path>,
    sync_covers: bool,
    mut on_progress: impl FnMut(ProgressEvent),
) -> Result<String, String> {
    let tid = normalize_tid_hex(&report.title_id);
    let target_dir = format!("/kanso/{tid}/switch2");
    backend.mkdir_all(&target_dir)?;

    let pkg_items: Vec<_> =
        source_game.map(collect_game_packages).unwrap_or_default().into_iter().map(|p| classify_path(&p)).collect();
    let total_steps = 2 + pkg_items.len();

    let pack_dest = format!("{target_dir}/shaders.spvpack");
    let pack_size = fs::metadata(&report.pack_file)
        .map_err(|e| format!("Failed reading {}: {e}", report.pack_file.display()))?
        .len();
    let mut pack_reader =
        File::open(&report.pack_file).map_err(|e| format!("Failed opening {}: {e}", report.pack_file.display()))?;
    backend.write_file_from_reader(&pack_dest, pack_size, &mut pack_reader, &mut |done, total| {
        on_progress(ProgressEvent {
            label: String::from("Copying shaders.spvpack…"),
            bytes_done: done,
            bytes_total: total,
            item_index: 0,
            item_count: total_steps,
        });
    })?;

    let meta_dest = format!("{target_dir}/switch2_pack.json");
    let meta_bytes =
        fs::read(&report.meta_file).map_err(|e| format!("Failed reading {}: {e}", report.meta_file.display()))?;
    backend.write_file_bytes(&meta_dest, &meta_bytes)?;
    on_progress(ProgressEvent {
        label: String::from("Wrote switch2_pack.json"),
        bytes_done: meta_bytes.len() as u64,
        bytes_total: meta_bytes.len() as u64,
        item_index: 1,
        item_count: total_steps,
    });

    // `skipped.json` lists the shaders the pack builder could not put into the pack. It goes next to the
    // pack, so a bug report can say which missing shader the builder refused. A pack from an older builder
    // has none: then an old copy on the card would describe another pack, so it is replaced by a note (the
    // storage backends have no delete).
    let skipped_dest = format!("{target_dir}/{SKIPPED_FILE}");
    let skipped_src = report.pack_file.with_file_name(SKIPPED_FILE);
    match fs::read(&skipped_src) {
        Ok(bytes) => backend.write_file_bytes(&skipped_dest, &bytes)?,
        Err(_) if backend.exists(&skipped_dest) => {
            backend.write_file_bytes(&skipped_dest, NO_SKIPPED_LIST.as_bytes())?;
        }
        Err(_) => {}
    }

    if !pkg_items.is_empty() {
        transfer_items(backend, &pkg_items, sync_covers, |mut ev| {
            ev.item_index += 2;
            ev.item_count = total_steps;
            on_progress(ev);
        })?;
    }

    Ok(target_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SdCardBackend;

    fn nxb_files(name: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "kanso-nxb-order-{name}-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let paths = ["env/nxb", "dev/nxb", "release/nxb", "path/nxb"].map(|p| base.join(p));
        for p in &paths {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"nxb").unwrap();
        }
        let [env, dev, rel, path] = paths;
        (base, env, dev, rel, path)
    }

    #[test]
    fn nxb_search_order_is_env_then_newer_developer_build_then_release_then_path() {
        let (base, env, dev, rel, path) = nxb_files("all");
        let mut c = NxbCandidates {
            env: Some(env.clone()),
            developer: vec![base.join("missing/nxb"), dev.clone()],
            release: Some((rel.clone(), String::from("0.18.1"))),
            fallback: vec![(path.clone(), NxbSource::Path)],
        };
        let pick = |c: &NxbCandidates, dev_ver: Option<&str>| {
            choose_nxb(c, |_| dev_ver.map(String::from)).map(|ch| (ch.path, ch.source))
        };
        assert_eq!(pick(&c, Some("0.18.1")), Some((env.clone(), NxbSource::EnvVar)));

        c.env = Some(base.join("missing/env-nxb"));
        assert_eq!(pick(&c, Some("0.19.0")), Some((dev.clone(), NxbSource::DeveloperBuild)), "newer dev build");
        assert_eq!(pick(&c, Some("0.18.1")), Some((dev.clone(), NxbSource::DeveloperBuild)), "same version");
        assert_eq!(pick(&c, Some("0.17.1")), Some((rel.clone(), NxbSource::Release)), "older dev build");
        assert_eq!(pick(&c, None), Some((rel.clone(), NxbSource::Release)), "unknown dev version");

        c.release = None;
        let mut asked = false;
        let ch = choose_nxb(&c, |_| {
            asked = true;
            None
        });
        assert_eq!(ch.map(|ch| ch.source), Some(NxbSource::DeveloperBuild));
        assert!(!asked, "without a release the developer build is used without running it");

        c.developer.clear();
        assert_eq!(pick(&c, None), Some((path.clone(), NxbSource::Path)));
        c.release = Some((base.join("missing/release-nxb"), String::from("0.18.1")));
        assert_eq!(pick(&c, None), Some((path, NxbSource::Path)), "a release whose file is gone is skipped");
        c.fallback.clear();
        assert_eq!(pick(&c, None), None);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn nxb_version_output_is_parsed() {
        assert_eq!(parse_nxb_version("nxb 0.18.1\n").as_deref(), Some("0.18.1"));
        assert_eq!(parse_nxb_version("\nnxb v0.19.0-rc1 (abc)\n").as_deref(), Some("0.19.0-rc1"));
        assert_eq!(parse_nxb_version("usage: nxb <command>\n"), None);
        assert_eq!(parse_nxb_version(""), None);
    }

    #[test]
    fn build_nxb_args_formats_switch2_flags_correctly() {
        let opts = Switch2BuildOptions {
            input_path: PathBuf::from("/games/oot.nsp"),
            keys_path: Some(PathBuf::from("/keys/prod.keys")),
            output_dir: None,
            nxb_path: None,
            resolution: ResolutionPreset::Ultra2x,
            fps: FpsPreset::Fps60,
            auto_analyze: true,
        };
        let args = build_nxb_args(&opts, Path::new("/tmp/out_pack"));
        assert_eq!(
            args,
            vec![
                "build",
                "/games/oot.nsp",
                "--platform",
                "switch2",
                "--progress",
                "json",
                "-o",
                "/tmp/out_pack",
                "--resolution-scale",
                "2.0",
                "-k",
                "/keys/prod.keys",
                "--60fps",
                "--auto-analyze",
            ]
        );

        let nup_opts = Switch2BuildOptions {
            input_path: PathBuf::from("/games/celeste.nup"),
            keys_path: Some(PathBuf::from("/keys/prod.keys")),
            output_dir: None,
            nxb_path: None,
            resolution: ResolutionPreset::Crisp15x,
            fps: FpsPreset::Uncapped,
            auto_analyze: false,
        };
        let nup_args = build_nxb_args(&nup_opts, Path::new("/tmp/celeste_pack"));
        assert!(!nup_args.iter().any(|a| a == "-k"));
        assert!(nup_args.windows(2).any(|w| w == ["--present-interval", "0"]));
    }

    #[test]
    fn parse_pack_meta_json_reads_switch2_pack_schema() {
        let dir = std::env::temp_dir().join(format!("kanso-recomp-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pack = dir.join("shaders.spvpack");
        let meta = dir.join("switch2_pack.json");
        fs::write(&pack, b"SPVPACK\0dummy").unwrap();
        fs::write(
            &meta,
            r#"{
  "schema_version": 1,
  "title_id": "01002b30028f6000",
  "shader_count": 42,
  "resolution_scale": 1.5,
  "target_fps": 60
}"#,
        )
        .unwrap();

        let report = parse_pack_meta_json(&meta, &pack, &dir, vec![]).unwrap();
        assert_eq!(report.title_id, "01002b30028f6000");
        assert_eq!(report.shader_count, 42);
        assert_eq!(report.resolution_scale, 1.5);
        assert_eq!(report.target_fps, 60);
        assert_eq!(report.pack_bytes, 13);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deploy_switch2_pack_writes_spvpack_and_meta_to_sd_backend() {
        let base = std::env::temp_dir().join(format!("kanso-recomp-deploy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let pack_dir = base.join("src_pack");
        let sd_dir = base.join("sd_root");
        fs::create_dir_all(&pack_dir).unwrap();
        fs::create_dir_all(&sd_dir).unwrap();

        let pack_file = pack_dir.join("shaders.spvpack");
        let meta_file = pack_dir.join("switch2_pack.json");
        fs::write(&pack_file, b"SPVPACK\0bytes").unwrap();
        fs::write(&meta_file, br#"{"title_id":"01002B30028F6000","shader_count":7}"#).unwrap();

        let report = Switch2BuildReport {
            output_dir: pack_dir.clone(),
            pack_file,
            meta_file,
            title_id: String::from("01002B30028F6000"),
            shader_count: 7,
            resolution_scale: 1.0,
            target_fps: 60,
            pack_bytes: 13,
            log_tail: Vec::new(),
        };

        let mut backend = SdCardBackend::open(&sd_dir).unwrap();
        let dest = deploy_switch2_pack(&mut backend, &report, None, false, |_| {}).unwrap();
        assert_eq!(dest, "/kanso/01002b30028f6000/switch2");
        assert!(sd_dir.join("kanso/01002b30028f6000/switch2/shaders.spvpack").is_file());
        assert!(sd_dir.join("kanso/01002b30028f6000/switch2/switch2_pack.json").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn default_resolution_is_ultra2x_and_deploy_copies_folder_packages() {
        assert_eq!(ResolutionPreset::default(), ResolutionPreset::Ultra2x);
        assert_eq!(FpsPreset::default(), FpsPreset::Fps60);

        let base = std::env::temp_dir().join(format!("kanso-recomp-folder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("Celeste");
        let pack_dir = base.join("pack");
        let sd_dir = base.join("sd");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&pack_dir).unwrap();
        fs::create_dir_all(&sd_dir).unwrap();

        fs::write(game_dir.join("Celeste [01002B30028F6000][v0].nsp"), b"base").unwrap();
        fs::write(game_dir.join("Celeste [01002B30028F6800][v65536].nsz"), b"upd").unwrap();
        fs::write(game_dir.join("._Celeste.nsp"), b"appledouble").unwrap();
        fs::write(game_dir.join("readme.txt"), b"ignore").unwrap();

        let pkgs = collect_game_packages(&game_dir);
        assert_eq!(pkgs.len(), 2);
        assert!(pkgs[0].ends_with("Celeste [01002B30028F6000][v0].nsp"));
        assert!(pkgs[1].ends_with("Celeste [01002B30028F6800][v65536].nsz"));

        let pack_file = pack_dir.join("shaders.spvpack");
        let meta_file = pack_dir.join("switch2_pack.json");
        fs::write(&pack_file, b"SPVPACK\0bytes").unwrap();
        fs::write(&meta_file, br#"{"title_id":"01002B30028F6000","shader_count":7}"#).unwrap();

        let report = Switch2BuildReport {
            output_dir: pack_dir,
            pack_file,
            meta_file,
            title_id: String::from("01002B30028F6000"),
            shader_count: 7,
            resolution_scale: 2.0,
            target_fps: 60,
            pack_bytes: 13,
            log_tail: Vec::new(),
        };

        let mut backend = SdCardBackend::open(&sd_dir).unwrap();
        let dest = deploy_switch2_pack(&mut backend, &report, Some(&game_dir), false, |_| {}).unwrap();
        assert_eq!(dest, "/kanso/01002b30028f6000/switch2");
        assert!(sd_dir.join("kanso/01002b30028f6000/switch2/shaders.spvpack").is_file());
        assert!(sd_dir.join("games/switch1/Celeste/Celeste [01002B30028F6000][v0].nsp").is_file());
        assert!(sd_dir.join("games/switch1/Celeste/Celeste [01002B30028F6800][v65536].nsz").is_file());

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn run_switch2_build_retries_with_auto_analyze_after_title_module_failure() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::env::temp_dir().join(format!("kanso-recomp-fallback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("Celeste");
        let out_dir = base.join("out");
        fs::create_dir_all(&game_dir).unwrap();
        let fake_nxb = base.join("fake_nxb.sh");

        let script = r#"#!/bin/sh
out=""
auto=0
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    --auto-analyze) auto=1; shift ;;
    *) shift ;;
  esac
done
if [ "$auto" -eq 0 ]; then
  echo "nxb: error: Game: the title module is made for v5 and the input has no update with that version" >&2
  exit 4
fi
mkdir -p "$out"
printf 'SPVPACK\0mock' > "$out/shaders.spvpack"
cat > "$out/switch2_pack.json" <<'EOF'
{"schema_version":1,"title_id":"01002b30028f6000","shader_count":9,"resolution_scale":2.0,"target_fps":60}
EOF
exit 0
"#;
        fs::write(&fake_nxb, script).unwrap();
        let mut perms = fs::metadata(&fake_nxb).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_nxb, perms).unwrap();

        let opts = Switch2BuildOptions {
            input_path: game_dir,
            keys_path: None,
            output_dir: Some(out_dir.clone()),
            nxb_path: Some(fake_nxb),
            resolution: ResolutionPreset::Ultra2x,
            fps: FpsPreset::Fps60,
            auto_analyze: false,
        };

        let mut logs = Vec::new();
        let report = run_switch2_build(&opts, |_ev, log| {
            if let Some(l) = log {
                logs.push(l);
            }
        })
        .expect("Option A fallback should succeed on retry with --auto-analyze");

        assert_eq!(report.title_id, "01002b30028f6000");
        assert_eq!(report.shader_count, 9);
        assert_eq!(report.resolution_scale, 2.0);
        assert_eq!(report.target_fps, 60);
        assert!(logs.iter().any(|l| l.contains("--auto-analyze")));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn detect_native_switch2_title_blocks_04_and_allows_01() {
        let base = std::env::temp_dir().join(format!("kanso-s2-guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let s1_dir = base.join("Celeste");
        let s2_dir = base.join("MarioKartWorld");
        fs::create_dir_all(&s1_dir).unwrap();
        fs::create_dir_all(&s2_dir).unwrap();
        fs::write(s1_dir.join("Celeste [01002B30028F6000].nsp"), b"s1").unwrap();
        fs::write(s2_dir.join("Mario Kart World [0400990000110000].nsz"), b"s2").unwrap();

        assert_eq!(detect_native_switch2_title(&s1_dir), None);
        let hit = detect_native_switch2_title(&s2_dir).expect("0400 title must be blocked");
        assert_eq!(hit.0, "0400990000110000");

        let opts = Switch2BuildOptions {
            input_path: s2_dir.clone(),
            keys_path: None,
            output_dir: None,
            nxb_path: None,
            resolution: ResolutionPreset::Ultra2x,
            fps: FpsPreset::Fps60,
            auto_analyze: false,
        };
        let err = run_switch2_build(&opts, |_, _| {}).unwrap_err();
        assert!(err.contains("Native Switch 2 game detected"));

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn run_switch2_build_rejects_vulkan_only_titles_without_auto_analyze() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::env::temp_dir().join(format!("kanso-vk-only-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("Hades");
        let out_dir = base.join("out");
        fs::create_dir_all(&game_dir).unwrap();
        let fake_nxb = base.join("fake_vk_nxb.sh");
        fs::write(
            &fake_nxb,
            "#!/bin/sh\necho \"unsupported: --platform switch2 requires an NVN title (found Vulkan)\" >&2\nexit 1\n",
        )
        .unwrap();
        let mut perms = fs::metadata(&fake_nxb).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_nxb, perms).unwrap();

        let opts = Switch2BuildOptions {
            input_path: game_dir,
            keys_path: None,
            output_dir: Some(out_dir),
            nxb_path: Some(fake_nxb),
            resolution: ResolutionPreset::Ultra2x,
            fps: FpsPreset::Fps60,
            auto_analyze: false,
        };
        let mut saw_retry = false;
        let err = run_switch2_build(&opts, |_, log| {
            if let Some(l) = log {
                if l.contains("--auto-analyze") {
                    saw_retry = true;
                }
            }
        })
        .unwrap_err();
        assert!(!saw_retry);
        assert!(err.contains("This game renders with Vulkan"), "{err}");
        assert!(err.contains("Transfer tab"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn run_switch2_build_refuses_known_vulkan_title_before_nxb_runs() {
        let base = std::env::temp_dir().join(format!("kanso-vk-known-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("Hades [0100535012974000]");
        fs::create_dir_all(&game_dir).unwrap();
        let opts = Switch2BuildOptions {
            input_path: game_dir,
            keys_path: None,
            output_dir: Some(base.join("out")),
            nxb_path: Some(base.join("nxb-must-not-run")),
            resolution: ResolutionPreset::Ultra2x,
            fps: FpsPreset::Fps60,
            auto_analyze: false,
        };
        let err = run_switch2_build(&opts, |_, _| {}).unwrap_err();
        assert!(err.starts_with("Hades renders with Vulkan"), "{err}");
        assert!(!base.join("out").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_json_progress_line_reads_nxb_say_and_stage_events() {
        let say = r#"{"ev": "say", "msg": "nxb: error: unsupported: --platform switch2 requires an NVN title (found vulkan)", "code": "NXB1007", "severity": "error", "t": 1.2}"#;
        let (label, _, _, log) = parse_json_progress_line(say);
        assert_eq!(label, "nxb: error: unsupported: --platform switch2 requires an NVN title (found vulkan)");
        assert_eq!(log.as_deref(), Some(label.as_str()));

        let prog = r#"{"ev":"progress","name":"shaders","step":"translate","done":5,"total":10,"note":"5/10"}"#;
        let (plabel, done, total, plog) = parse_json_progress_line(prog);
        assert_eq!(plabel, "shaders: 5/10");
        assert_eq!((done, total), (5, 10));
        assert_eq!(plog.as_deref(), Some("shaders: 5/10"));
    }

    #[test]
    fn a_game_the_generic_path_cannot_build_either_is_not_retried_with_auto_analyze() {
        let decoder = vec![String::from(
            "nxb: error: unsupported: the shader split needs the game's own decoder: arc/data.trpfs",
        )];
        assert!(!retry_with_auto_analyze(4, &decoder, false));
        let not_nvn =
            vec![String::from("nxb: error: unsupported: --platform switch2 requires an NVN title (found vulkan)")];
        assert!(!retry_with_auto_analyze(4, &not_nvn, false));
        assert!(!retry_with_auto_analyze(3, &[], false));
        assert!(!retry_with_auto_analyze(6, &[], false));
    }

    #[test]
    fn a_title_module_failure_is_still_retried_once() {
        let other_update = vec![String::from(
            "nxb: error: X: the title module is made for v5 and the input has no update with that version",
        )];
        assert!(retry_with_auto_analyze(4, &other_update, false));
        assert!(retry_with_auto_analyze(1, &[], false));
        assert!(!retry_with_auto_analyze(1, &[], true));
    }

    #[test]
    fn unsupported_failure_shows_nxb_error_line() {
        let line = "nxb: error: unsupported: the shader split needs the game's own decoder";
        let msg = format_nxb_failure(4, vec![String::from("noise"), String::from(line)]);
        assert!(msg.contains(line));
    }

    #[test]
    fn format_nxb_failure_prioritizes_explicit_error_lines() {
        let msg = format_nxb_failure(
            1,
            vec![
                String::from("== /tmp/extract/v0"),
                String::from("ExeFS: 9 files"),
                String::from("RomFS.img: 3974 files"),
                String::from("nxb: error: bad package layout"),
            ],
        );
        assert!(msg.contains("nxb: error: bad package layout"));
        assert!(!msg.contains("RomFS.img"));
    }

    #[cfg(unix)]
    #[test]
    fn run_switch2_build_reports_opengl_refusal_as_opengl() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::env::temp_dir().join(format!("kanso-vk-json-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("Galaxy");
        let out_dir = base.join("out");
        fs::create_dir_all(&game_dir).unwrap();
        let fake_nxb = base.join("fake_vk_json_nxb.sh");
        fs::write(
            &fake_nxb,
            "#!/bin/sh\necho '{\"ev\": \"say\", \"msg\": \"nxb: error: unsupported: --platform switch2 requires an NVN title (found opengl)\", \"code\": \"NXB1007\", \"severity\": \"error\"}'\nexit 4\n",
        )
        .unwrap();
        let mut perms = fs::metadata(&fake_nxb).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_nxb, perms).unwrap();

        let opts = Switch2BuildOptions {
            input_path: game_dir,
            keys_path: None,
            output_dir: Some(out_dir),
            nxb_path: Some(fake_nxb),
            resolution: ResolutionPreset::Ultra2x,
            fps: FpsPreset::Fps60,
            auto_analyze: false,
        };
        let mut saw_retry = false;
        let err = run_switch2_build(&opts, |_, log| {
            if let Some(l) = log {
                if l.contains("--auto-analyze") {
                    saw_retry = true;
                }
            }
        })
        .unwrap_err();
        assert!(!saw_retry);
        assert!(err.contains("renders with OpenGL"), "{err}");
        assert!(!err.contains("Vulkan"));

        let _ = fs::remove_dir_all(&base);
    }
}
