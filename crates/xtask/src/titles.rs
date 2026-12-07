//! Title table generator (`cargo run -p xtask -- gen-titles [--nxkit <dir>]`).
//!
//! nxkit holds one title module per game under `titles/games/<TID>/`. Every module states its graphics API as one
//! `Fact<GraphicsApi>` and the id of its engine family in `fn engine` in `src/lib.rs`, and its name as `title = "…"`
//! in `profile.toml`. This reads those three facts for every game and writes them as a sorted `const` table to
//! `crates/kanso-titles/src/nxkit_titles.rs`, so Kanso knows the API and the engine of a game from its title ID
//! alone, before anything is built or launched. nxkit stays a source of data: Kanso does not build against it.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const OUT: &str = "crates/kanso-titles/src/nxkit_titles.rs";
const FACT: &str = "Fact<GraphicsApi> = Fact::new(";
const ENGINE_FN: &str = "fn engine(&self) -> &'static str {";

pub struct Row {
    pub title_id: u64,
    pub api: &'static str,
    pub engine: String,
    pub name: String,
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let nxkit = nxkit_dir(root, args)?;
    let rows = read_rows(&nxkit.join("titles/games"))?;
    let rev = Command::new("git")
        .arg("-C")
        .arg(&nxkit)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| String::from("unknown"));
    let out = root.join(OUT);
    fs::write(&out, render(&rows, &rev)).map_err(|e| format!("write {}: {e}", out.display()))?;
    let count = |api: &str| rows.iter().filter(|r| r.api == api).count();
    let engines: BTreeSet<&str> = rows.iter().map(|r| r.engine.as_str()).collect();
    println!(
        "gen-titles: {} titles from nxkit {rev} (nvn {}, vulkan {}, opengl {}; {} engines) -> {OUT}",
        rows.len(),
        count("Nvn"),
        count("Vulkan"),
        count("OpenGl"),
        engines.len(),
    );
    Ok(())
}

fn nxkit_dir(root: &Path, args: &[String]) -> Result<PathBuf, String> {
    let dir = match args {
        [flag, dir] if flag == "--nxkit" => PathBuf::from(dir),
        [] => match std::env::var_os("NXKIT_DIR") {
            Some(d) => PathBuf::from(d),
            None => root.join("../nxkit"),
        },
        _ => return Err(String::from("usage: gen-titles [--nxkit <dir>]")),
    };
    if dir.join("titles/games").is_dir() {
        Ok(dir)
    } else {
        Err(format!(
            "{} has no titles/games (pass --nxkit <dir>)",
            dir.display()
        ))
    }
}

pub fn read_rows(games: &Path) -> Result<Vec<Row>, String> {
    let entries = fs::read_dir(games).map_err(|e| format!("read {}: {e}", games.display()))?;
    let mut rows = Vec::new();
    for entry in entries {
        let dir = entry.map_err(|e| e.to_string())?.path();
        let Some(tid) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if tid.len() != 16 || !dir.is_dir() {
            continue;
        }
        let title_id = u64::from_str_radix(tid, 16)
            .map_err(|e| format!("{}: bad title id: {e}", dir.display()))?;
        let lib = read(&dir.join("src/lib.rs"))?;
        let api = parse_api(&lib).map_err(|e| format!("{tid}: {e}"))?;
        let engine = parse_engine(&lib).map_err(|e| format!("{tid}: {e}"))?;
        let name =
            parse_name(&read(&dir.join("profile.toml"))?).map_err(|e| format!("{tid}: {e}"))?;
        rows.push(Row {
            title_id,
            api,
            engine,
            name,
        });
    }
    rows.sort_by_key(|r| r.title_id);
    if let Some(w) = rows.windows(2).find(|w| w[0].title_id == w[1].title_id) {
        return Err(format!("duplicate title id {:016X}", w[0].title_id));
    }
    if rows.is_empty() {
        return Err(format!("no title modules in {}", games.display()));
    }
    Ok(rows)
}

fn read(p: &Path) -> Result<String, String> {
    fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()))
}

/// The variant of the one `Fact<GraphicsApi>` the module declares.
pub fn parse_api(lib: &str) -> Result<&'static str, String> {
    let mut found = lib.match_indices(FACT);
    let (at, _) = found.next().ok_or("no Fact<GraphicsApi>")?;
    if found.next().is_some() {
        return Err(String::from("more than one Fact<GraphicsApi>"));
    }
    let rest = lib[at + FACT.len()..].trim_start();
    let ident = rest
        .strip_prefix("GraphicsApi::")
        .ok_or("Fact<GraphicsApi> does not start with a GraphicsApi value")?;
    let end = ident
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(ident.len());
    match &ident[..end] {
        "Nvn" => Ok("Nvn"),
        "Vulkan" => Ok("Vulkan"),
        "OpenGl" => Ok("OpenGl"),
        other => Err(format!("unknown graphics API {other}")),
    }
}

/// The engine family id the module's one `fn engine` returns: a string literal of lower-case letters, digits and `-`.
pub fn parse_engine(lib: &str) -> Result<String, String> {
    let mut found = lib.match_indices(ENGINE_FN);
    let (at, _) = found.next().ok_or("no fn engine")?;
    if found.next().is_some() {
        return Err(String::from("more than one fn engine"));
    }
    let body = lib[at + ENGINE_FN.len()..].trim_start();
    let id = body
        .strip_prefix('"')
        .and_then(|s| s.split_once('"'))
        .map(|(id, _)| id)
        .ok_or("fn engine does not return a string literal")?;
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if id.is_empty() || !id.chars().all(ok) {
        return Err(format!("bad engine id {id:?}"));
    }
    Ok(id.to_string())
}

/// `title = "…"` from the `[declared]` table of `profile.toml`.
pub fn parse_name(profile: &str) -> Result<String, String> {
    let mut in_declared = false;
    for line in profile.lines().map(str::trim) {
        if line.starts_with('[') {
            in_declared = line == "[declared]";
        } else if in_declared {
            if let Some(v) = line.strip_prefix("title").map(str::trim_start) {
                if let Some(v) = v.strip_prefix('=') {
                    let v = v.trim();
                    let inner = v
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .ok_or("title is not a basic string")?;
                    return Ok(inner.replace("\\\"", "\"").replace("\\\\", "\\"));
                }
            }
        }
    }
    Err(String::from("profile.toml has no [declared] title"))
}

fn render(rows: &[Row], rev: &str) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "//! Generated by `cargo run -p xtask -- gen-titles` from nxkit `titles/games` at {rev}. Do not edit.\n\
         //!\n\
         //! The graphics API and the engine family id every nxkit title module declares, keyed by title ID.\n\n\
         use kanso_abi::GraphicsApi::{{Nvn, OpenGl, Vulkan}};\n\n\
         use crate::nxkit::NxkitTitle as T;\n\n\
         /// `(title id, graphics API, engine id, name)`, sorted by title id.\n\
         #[rustfmt::skip]\n\
         pub const NXKIT_TITLES: &[T] = &["
    );
    for r in rows {
        let h = format!("{:016x}", r.title_id);
        let _ = writeln!(
            s,
            "    T::new(0x{}_{}_{}_{}, {}, {:?}, {:?}),",
            &h[0..4],
            &h[4..8],
            &h[8..12],
            &h[12..16],
            r.api,
            r.engine,
            r.name
        );
    }
    s.push_str("];\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_api_fact_and_the_declared_title() {
        let lib = "const GRAPHICS: Fact<GraphicsApi> = Fact::new(\n    GraphicsApi::OpenGl,\n    Evidence::X,\n);";
        assert_eq!(parse_api(lib).unwrap(), "OpenGl");
        let two = format!("{lib}\n{lib}");
        assert!(parse_api(&two).is_err());
        assert!(parse_api("fn x() {}").is_err());

        let engine = "impl Title for X {\n    fn engine(&self) -> &'static str {\n        \"re-engine\"\n    }\n}";
        assert_eq!(parse_engine(engine).unwrap(), "re-engine");
        assert!(parse_engine(&format!("{engine}\n{engine}")).is_err());
        assert!(parse_engine("fn engine(&self) -> &'static str {\n        ENGINE\n    }").is_err());
        assert!(
            parse_engine("fn engine(&self) -> &'static str {\n        \"Unreal 4\"\n    }")
                .is_err()
        );
        assert!(parse_engine("fn x() {}").is_err());

        let profile = "title_id = \"X\"\n[declared]\ntitle = \"OCTOPATH TRAVELER II\"\n[other]\ntitle = \"no\"";
        assert_eq!(parse_name(profile).unwrap(), "OCTOPATH TRAVELER II");
        assert!(parse_name("[other]\ntitle = \"x\"").is_err());
    }

    #[test]
    fn renders_sorted_rows_with_grouped_ids() {
        let rows = vec![Row {
            title_id: 0x0100_a350_1946_e000,
            api: "Nvn",
            engine: String::from("unreal"),
            name: String::from("A \"B\""),
        }];
        let out = render(&rows, "abc");
        assert!(out.contains("T::new(0x0100_a350_1946_e000, Nvn, \"unreal\", \"A \\\"B\\\"\"),"));
    }
}
