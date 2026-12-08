//! Kanso repository invariant checker and tooling (`cargo run -p xtask -- check|gen-shaders|gen-titles|shim-audit|cap`).

mod cap;
mod cap_layers;
mod shaders;
mod titles;
mod shim_audit;
mod title_layers;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MAX_LINES: usize = 600;

struct CrateMeta {
    name: String,
    layer: Option<String>,
    deps: Vec<String>,
    dir: PathBuf,
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(root) = find_repo_root() else {
        eprintln!("xtask: could not locate repository root (Cargo.toml + crates/)");
        return ExitCode::FAILURE;
    };
    match args.first().map(String::as_str) {
        Some("check") => run_check(&root),
        Some("gen-shaders") => match shaders::run(&root) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("gen-shaders failed: {e}");
                ExitCode::FAILURE
            }
        },
        Some("shim-audit") => match shim_audit::run(&root, &args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("shim-audit failed: {e}");
                ExitCode::FAILURE
            }
        },
        Some("gen-titles") => match titles::run(&root, &args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("gen-titles failed: {e}");
                ExitCode::FAILURE
            }
        },
        Some("cap") => match cap::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("cap failed: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("usage: cargo run -p xtask -- <check|gen-shaders|gen-titles|shim-audit|cap>");
            ExitCode::from(2)
        }
    }
}

fn run_check(root: &Path) -> ExitCode {
    let mut errors = Vec::new();
    let crates = collect_crates(root, &mut errors);
    check_layer_graph(&crates, &mut errors);
    check_line_limits(root, &crates, &mut errors);
    check_no_legacy_sources(root, &mut errors);
    check_no_panics(root, &crates, &mut errors);
    title_layers::check(root, &crates, &mut errors);

    if errors.is_empty() {
        println!("xtask check: all invariants passed.");
        ExitCode::SUCCESS
    } else {
        for err in &errors {
            eprintln!("ERROR: {err}");
        }
        eprintln!("xtask check: {} failure(s).", errors.len());
        ExitCode::FAILURE
    }
}

fn find_repo_root() -> Option<PathBuf> {
    if let Some(root) = option_env!("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .and_then(|p| p.parent()?.parent().map(Path::to_path_buf))
        .filter(|p| p.join("Cargo.toml").is_file() && p.join("crates").is_dir())
    {
        return Some(root);
    }
    if let Ok(mut cur) = env::current_dir() {
        loop {
            if cur.join("Cargo.toml").is_file() && cur.join("crates").is_dir() {
                return Some(cur);
            }
            if !cur.pop() {
                break;
            }
        }
    }
    None
}

fn strip_toml_comment(line: &str) -> &str {
    let (mut in_quote, mut escaped) = (false, false);
    for (idx, b) in line.bytes().enumerate() {
        if in_quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quote = false;
            }
        } else if b == b'"' {
            in_quote = true;
        } else if b == b'#' {
            return &line[..idx];
        }
    }
    line
}

fn unquote(s: &str) -> Option<String> {
    Some(s.trim().strip_prefix('"')?.strip_suffix('"')?.to_string())
}

fn parse_crate_manifest(manifest_path: &Path) -> Result<CrateMeta, String> {
    let text = fs::read_to_string(manifest_path)
        .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let (mut name, mut layer, mut section) = (None, None, String::new());
    let mut deps = BTreeSet::new();
    for raw in text.lines() {
        let line = strip_toml_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(hdr) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = hdr.trim().to_string();
            if let Some(sub) = section
                .strip_prefix("dependencies.")
                .or_else(|| section.strip_prefix("build-dependencies."))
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
        let (key, val) = (lhs.trim(), rhs.trim());
        match section.as_str() {
            "package" if key == "name" => name = unquote(val),
            "package.metadata.kanso" if key == "layer" => layer = unquote(val),
            s if s == "dependencies"
                || s == "build-dependencies"
                || (s.starts_with("target.") && s.ends_with(".dependencies")) =>
            {
                if let Some(dep) = key.split('.').next().map(str::trim).filter(|s| !s.is_empty()) {
                    deps.insert(dep.to_string());
                }
            }
            _ => {}
        }
    }
    let dir = manifest_path.parent().map(Path::to_path_buf).unwrap_or_default();
    let fallback = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();
    Ok(CrateMeta {
        name: name.unwrap_or(fallback),
        layer,
        deps: deps.into_iter().collect(),
        dir,
    })
}

fn collect_crates(root: &Path, errors: &mut Vec<String>) -> BTreeMap<String, CrateMeta> {
    let mut crates = BTreeMap::new();
    let crates_dir = root.join("crates");
    let entries = match fs::read_dir(&crates_dir) {
        Ok(e) => e,
        Err(e) => {
            errors.push(format!("cannot read {}: {e}", crates_dir.display()));
            return crates;
        }
    };
    for entry in entries.flatten() {
        let manifest = entry.path().join("Cargo.toml");
        if manifest.is_file() {
            match parse_crate_manifest(&manifest) {
                Ok(meta) => {
                    crates.insert(meta.name.clone(), meta);
                }
                Err(e) => errors.push(e),
            }
        }
    }
    crates
}

fn check_layer_graph(crates: &BTreeMap<String, CrateMeta>, errors: &mut Vec<String>) {
    for meta in crates.values() {
        let Some(layer) = meta.layer.as_deref() else {
            continue;
        };
        if !matches!(layer, "contract" | "domain" | "runtime" | "tooling") {
            errors.push(format!(
                "{}: invalid [package.metadata.kanso] layer `{layer}`",
                meta.dir.display()
            ));
            continue;
        }
        for dep in &meta.deps {
            let Some(dep_meta) = crates.get(dep) else {
                continue;
            };
            let dep_layer = dep_meta.layer.as_deref();
            let allowed = match layer {
                "contract" => false,
                "domain" => dep_layer == Some("contract"),
                "runtime" => matches!(dep_layer, Some("contract") | Some("domain") | None),
                "tooling" => true,
                _ => false,
            };
            if !allowed {
                errors.push(format!(
                    "layer violation: `{}` ({layer}) cannot depend on workspace crate `{dep}` ({})",
                    meta.name,
                    dep_layer.unwrap_or("unlayered")
                ));
            }
        }
    }
}

fn count_lines(path: &Path) -> Result<usize, String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.is_empty() {
        return Ok(0);
    }
    Ok(bytes.iter().filter(|&&b| b == b'\n').count() + usize::from(!bytes.ends_with(b"\n")))
}

fn walk_files(dir: &Path, skip_dirs: &[&str], out: &mut Vec<PathBuf>, errors: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            errors.push(format!("cannot read {}: {e}", dir.display()));
            return;
        }
    };
    let mut list: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    list.sort();
    for path in list {
        if path.is_dir() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !skip_dirs.contains(&name) {
                walk_files(&path, skip_dirs, out, errors);
            }
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn rel_str(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn check_line_limits(root: &Path, crates: &BTreeMap<String, CrateMeta>, errors: &mut Vec<String>) {
    for meta in crates.values() {
        if !matches!(
            meta.layer.as_deref(),
            Some("contract") | Some("domain") | Some("tooling")
        ) {
            continue;
        }
        let src_dir = meta.dir.join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        walk_files(&src_dir, &[], &mut files, errors);
        for path in files {
            if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                match count_lines(&path) {
                    Ok(n) if n > MAX_LINES => {
                        errors.push(format!("{}: {n} lines (> {MAX_LINES})", rel_str(root, &path)))
                    }
                    Err(e) => errors.push(e),
                    _ => {}
                }
            }
        }
    }
}

fn check_no_legacy_sources(root: &Path, errors: &mut Vec<String>) {
    let mut files = Vec::new();
    walk_files(root, &["target", ".git"], &mut files, errors);
    for path in files {
        match path.extension().and_then(|e| e.to_str()) {
            Some("py") => {
                errors.push(format!("forbidden python file: {}", rel_str(root, &path)));
            }
            Some("c" | "h" | "S" | "s") => {
                errors.push(format!(
                    "forbidden C/header/assembly file: {}",
                    rel_str(root, &path)
                ));
            }
            _ => {}
        }
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn match_raw_string_prefix(b: &[u8], i: usize) -> Option<(usize, usize)> {
    if i > 0 && is_ident_byte(b[i - 1]) {
        return None;
    }
    let prefix_len = if b[i..].starts_with(b"br") || b[i..].starts_with(b"cr") {
        2
    } else if b[i] == b'r' {
        1
    } else {
        return None;
    };
    let mut j = i + prefix_len;
    let mut hashes = 0usize;
    while j < b.len() && b[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if b.get(j) == Some(&b'"') {
        Some((j + 1, hashes))
    } else {
        None
    }
}

fn strip_rust_comments_and_literals(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i..].starts_with(b"//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i..].starts_with(b"/*") {
            let mut depth = 1usize;
            i += 2;
            while i < b.len() && depth > 0 {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    if b[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            out.push(' ');
            continue;
        }
        if let Some((mut j, hashes)) = match_raw_string_prefix(b, i) {
            out.push(' ');
            while j < b.len() {
                if b[j] == b'\n' {
                    out.push('\n');
                }
                if b[j] == b'"'
                    && b.get(j + 1..j + 1 + hashes)
                        .is_some_and(|s| s.iter().all(|&c| c == b'#'))
                {
                    j += 1 + hashes;
                    break;
                }
                j += 1;
            }
            i = j;
            continue;
        }
        if b[i] == b'"' {
            out.push(' ');
            i += 1;
            let mut esc = false;
            while i < b.len() {
                let ch = b[i];
                if ch == b'\n' {
                    out.push('\n');
                }
                i += 1;
                if esc {
                    esc = false;
                } else if ch == b'\\' {
                    esc = true;
                } else if ch == b'"' {
                    break;
                }
            }
            continue;
        }
        if b[i] == b'\'' {
            if b.get(i + 1) == Some(&b'\\') {
                let mut j = i + 2;
                if j < b.len() && b[j] != b'\n' {
                    j += 1;
                }
                let limit = (i + 16).min(b.len());
                while j < limit && b[j] != b'\n' && b[j] != b'\'' {
                    j += 1;
                }
                if j < limit && b[j] == b'\'' {
                    out.push(' ');
                    i = j + 1;
                    continue;
                }
            } else if let Some(ch) = src[i + 1..].chars().next() {
                let after = i + 1 + ch.len_utf8();
                if ch != '\n' && ch != '\'' && ch != '\\' && b.get(after) == Some(&b'\'') {
                    out.push(' ');
                    i = after + 1;
                    continue;
                }
            }
        }
        if let Some(ch) = src[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn is_cfg_test_attr(line: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    compact.starts_with("#[cfg(test)]") || compact.starts_with("#[cfg(all(test,")
}

/// The non-test code of a Rust source, one entry per source line: comments and literals blanked, and every item
/// under `#[cfg(test)]` removed.
fn prod_lines(src: &str) -> Vec<String> {
    let lexed = strip_rust_comments_and_literals(src);
    let (mut cfg_test_pending, mut test_depth, mut bracket) = (false, 0usize, 0usize);
    let mut out = Vec::new();
    for code in lexed.lines() {
        if test_depth == 0 && is_cfg_test_attr(code) {
            cfg_test_pending = true;
            bracket = 0;
        }
        let mut prod = String::new();
        for ch in code.chars() {
            if test_depth > 0 {
                if ch == '{' {
                    test_depth += 1;
                } else if ch == '}' {
                    test_depth -= 1;
                }
            } else if cfg_test_pending {
                match ch {
                    '[' => bracket += 1,
                    ']' => bracket = bracket.saturating_sub(1),
                    '{' if bracket == 0 => {
                        test_depth = 1;
                        cfg_test_pending = false;
                    }
                    ';' if bracket == 0 => {
                        cfg_test_pending = false;
                    }
                    _ => {}
                }
            } else {
                prod.push(ch);
            }
        }
        out.push(prod);
    }
    out
}

fn check_rust_file_panics(rel: &str, src: &str, errors: &mut Vec<String>) {
    for (idx, prod) in prod_lines(src).iter().enumerate() {
        for needle in [".unwrap(", ".expect(", "panic!("] {
            if prod.contains(needle) {
                errors.push(format!(
                    "{rel}:{}: forbidden `{needle}` in non-test code",
                    idx + 1
                ));
            }
        }
    }
}

fn check_no_panics(root: &Path, crates: &BTreeMap<String, CrateMeta>, errors: &mut Vec<String>) {
    for meta in crates.values() {
        if !matches!(meta.layer.as_deref(), Some("contract") | Some("domain")) {
            continue;
        }
        let src_dir = meta.dir.join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        walk_files(&src_dir, &["tests"], &mut files, errors);
        for path in files {
            if path.file_name().and_then(|s| s.to_str()) == Some("tests.rs") {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                match fs::read_to_string(&path) {
                    Ok(src) => check_rust_file_panics(&rel_str(root, &path), &src, errors),
                    Err(e) => errors.push(format!("{}: {e}", rel_str(root, &path))),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn check_no_legacy_sources_enforces_zero_py_c_h_s_and_allows_objc_shaders() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../target/xtask_legacy_test_{}_{}", std::process::id(), nanos));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::create_dir_all(dir.join("target/debug")).unwrap();
        fs::create_dir_all(dir.join("crates/demo/src")).unwrap();

        fs::write(dir.join("tool.py"), "").unwrap();
        fs::write(dir.join("foo.c"), "").unwrap();
        fs::write(dir.join("foo.h"), "").unwrap();
        fs::write(dir.join("entry.S"), "").unwrap();
        fs::write(dir.join("stub.s"), "").unwrap();
        fs::write(dir.join("crates/demo/src/platform_macos.m"), "").unwrap();
        fs::write(dir.join("crates/demo/src/conv0.comp"), "").unwrap();
        fs::write(dir.join("crates/demo/src/lib.rs"), "").unwrap();
        fs::write(dir.join(".git/hook.py"), "").unwrap();
        fs::write(dir.join("target/debug/gen.c"), "").unwrap();

        let mut errors = Vec::new();
        check_no_legacy_sources(&dir, &mut errors);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(errors.len(), 5, "unexpected errors: {errors:?}");
        assert!(errors.iter().any(|e| e == "forbidden python file: tool.py"));
        assert!(errors.iter().any(|e| e == "forbidden C/header/assembly file: foo.c"));
        assert!(errors.iter().any(|e| e == "forbidden C/header/assembly file: foo.h"));
        assert!(errors.iter().any(|e| e == "forbidden C/header/assembly file: entry.S"));
        assert!(errors.iter().any(|e| e == "forbidden C/header/assembly file: stub.s"));
    }
}
