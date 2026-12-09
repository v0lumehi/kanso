#![allow(dead_code)]

pub mod audit;
pub mod binary;
pub mod scan;
#[allow(unused_imports)]
pub use audit::*;
#[allow(unused_imports)]
pub use binary::*;
pub use scan::*;

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

static TEMP_SEQ: AtomicUsize = AtomicUsize::new(1);
static COMPANION_TESTS_ONCE: OnceLock<(i32, String, String)> = OnceLock::new();

pub const FORBIDDEN_NEWLIB_CALLS: &[&str] =
    &["malloc(", "realloc(", "free(", "calloc(", "snprintf(", "vsnprintf(", "fopen(", "printf("];

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("CARGO_MANIFEST_DIR must be crates/xtask")
        .to_path_buf()
}

pub fn xtask_bin_real() -> &'static str {
    env!("CARGO_BIN_EXE_xtask")
}

pub fn skip_docker() -> bool {
    env::var("KANSO_E2E_SKIP_DOCKER").as_deref() == Ok("1")
}

pub fn run_cmd(
    prog: &str,
    args: &[&str],
    cwd: &Path,
    extra_env: &[(&str, &str)],
    remove_env: &[&str],
) -> (i32, String, String) {
    let mut cmd = Command::new(prog);
    cmd.args(args).current_dir(cwd);
    for key in remove_env {
        cmd.env_remove(key);
    }
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap_or_else(|e| panic!("failed to spawn `{prog}`: {e}"));
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

pub fn run_companion_tests(root: &Path) -> &'static (i32, String, String) {
    COMPANION_TESTS_ONCE.get_or_init(|| {
        let manifest = root.join("companion/Cargo.toml");
        let m_str = manifest.to_str().expect("utf8");
        let res = run_cmd("cargo", &["test", "--manifest-path", m_str, "--offline"], root, &[], &[]);
        if res.0 != 0 && !res.1.contains("test result:") {
            run_cmd("cargo", &["test", "--manifest-path", m_str], root, &[], &[])
        } else {
            res
        }
    })
}

pub struct TempDirGuard {
    pub path: PathBuf,
}

impl TempDirGuard {
    pub fn new(tag: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("kanso_e2e_{tag}_{}_{id}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub struct TempWorkspace {
    pub root: PathBuf,
}

impl TempWorkspace {
    pub fn new(tag: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("kanso_ws_{tag}_{}_{id}", std::process::id()));
        fs::create_dir_all(root.join("crates")).expect("create temp workspace");
        let ws = Self { root };
        ws.add_file("Cargo.toml", "[workspace]\nresolver = \"2\"\nmembers = []\n");
        ws
    }

    pub fn add_file(&self, rel: &str, content: &str) {
        let full = self.root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&full, content).expect("write fixture file");
    }

    pub fn add_crate(
        &self,
        name: &str,
        layer: Option<&str>,
        deps: &[&str],
        lib_rs: &str,
        extra_files: &[(&str, &str)],
    ) {
        let mut toml = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        if let Some(l) = layer {
            toml.push_str(&format!("\n[package.metadata.kanso]\nlayer = \"{l}\"\n"));
        }
        toml.push_str("\n[dependencies]\n");
        for dep in deps {
            toml.push_str(&format!("{dep} = {{ path = \"../{dep}\" }}\n"));
        }
        self.add_file(&format!("crates/{name}/Cargo.toml"), &toml);
        self.add_file(&format!("crates/{name}/src/lib.rs"), lib_rs);
        for (rel, content) in extra_files {
            self.add_file(&format!("crates/{name}/{rel}"), content);
        }
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub fn copy_dir_recursive(src: &Path, dst: &Path, skip_dirs: &[&str]) {
    fs::create_dir_all(dst).unwrap_or_else(|e| panic!("mkdir {}: {e}", dst.display()));
    let mut entries: Vec<PathBuf> = fs::read_dir(src)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", src.display()))
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let target = dst.join(name);
        if p.is_dir() {
            if !skip_dirs.contains(&name) {
                copy_dir_recursive(&p, &target, skip_dirs);
            }
        } else if p.is_file() {
            fs::copy(&p, &target).unwrap_or_else(|e| panic!("copy {} -> {}: {e}", p.display(), target.display()));
        }
    }
}

pub fn compile_xtask_binary(repo: &Path, bin_dir: &Path) -> PathBuf {
    let bin = bin_dir.join("xtask_synth");
    let main_rs = repo.join("crates/xtask/src/main.rs");
    let (code, stdout, stderr) = run_cmd(
        "rustc",
        &["--edition", "2021", main_rs.to_str().expect("utf8"), "-o", bin.to_str().expect("utf8")],
        repo,
        &[],
        &["CARGO_MANIFEST_DIR"],
    );
    assert_eq!(code, 0, "rustc failed compiling xtask:\n{stdout}\n{stderr}");
    bin
}

pub fn walk_files(dir: &Path, skip_dirs: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_into(dir, skip_dirs, &mut out);
    out.sort();
    out
}

fn walk_into(dir: &Path, skip_dirs: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !skip_dirs.contains(&name) {
                walk_into(&p, skip_dirs, out);
            }
        } else if p.is_file() {
            out.push(p);
        }
    }
}

pub fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

pub fn count_lines(path: &Path) -> usize {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    if bytes.is_empty() {
        0
    } else {
        bytes.iter().filter(|&&b| b == b'\n').count() + usize::from(!bytes.ends_with(b"\n"))
    }
}

pub fn read_str(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

pub fn strip_toml_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for raw in text.lines() {
        let (mut in_quote, mut esc, mut cut) = (false, false, raw.len());
        for (idx, b) in raw.bytes().enumerate() {
            if in_quote {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_quote = false;
                }
            } else if b == b'"' {
                in_quote = true;
            } else if b == b'#' {
                cut = idx;
                break;
            }
        }
        out.push_str(&raw[..cut]);
        out.push('\n');
    }
    out
}

pub fn read_crate_layer_and_deps(manifest: &Path) -> (Option<String>, Vec<String>) {
    let text = strip_toml_comments(&read_str(manifest));
    let (mut layer, mut section) = (None, String::new());
    let mut deps = BTreeSet::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(hdr) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = hdr.trim().to_string();
            if let Some(sub) =
                section.strip_prefix("dependencies.").or_else(|| section.strip_prefix("build-dependencies."))
            {
                if let Some(dep) = sub.split('.').next().map(str::trim).filter(|s| !s.is_empty()) {
                    deps.insert(dep.to_string());
                }
            }
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (lhs.trim(), rhs.trim());
        if section == "package.metadata.kanso" && k == "layer" {
            layer = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')).map(String::from);
        } else if section == "dependencies"
            || section == "build-dependencies"
            || (section.starts_with("target.") && section.ends_with(".dependencies"))
        {
            if let Some(dep) = k.split('.').next().map(str::trim).filter(|s| !s.is_empty()) {
                deps.insert(dep.to_string());
            }
        }
    }
    (layer, deps.into_iter().collect())
}

pub fn parse_cargo_test_passed_count(stdout: &str) -> usize {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("test result: ok. ")?.split_whitespace().next()?.parse::<usize>().ok())
        .sum()
}
