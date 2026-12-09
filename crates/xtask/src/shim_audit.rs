//! Shim audit (`cargo run -p xtask -- shim-audit [--games <dir>] [--out <file>] [--nxkit <dir>] [--nxnative <dir>]`).
//!
//! Runs the loader's own import classification (`kanso_loader::shim_audit`, an ignored host test)
//! over every game dump in `--games` (default `build/audit-games`, one folder per game with
//! `exefs/`), joined with the take-over catalogs of nxkit and nxnative. The report
//! (default `build/shim-audit.md`) lists, per symbol, the games that call SDK code in a library
//! Kanso partly shims, and how the reference projects handle that function.

use std::path::Path;
use std::process::Command;

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let mut games = root.join("build/audit-games");
    let mut out = root.join("build/shim-audit.md");
    let mut nxkit = root.join("../nxkit");
    let mut nxnative = root.join("../nxnative");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let v = it.next().ok_or_else(|| format!("{a} needs a value"))?;
        match a.as_str() {
            "--games" => games = v.into(),
            "--out" => out = v.into(),
            "--nxkit" => nxkit = v.into(),
            "--nxnative" => nxnative = v.into(),
            _ => return Err(format!("unknown option {a}")),
        }
    }
    if !games.is_dir() {
        return Err(format!("{} is not a directory of game dumps", games.display()));
    }
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .current_dir(root)
        .args([
            "test",
            "-q",
            "-p",
            "kanso-loader",
            "--lib",
            "shim_audit::tests::audit_games",
            "--",
            "--ignored",
            "--nocapture",
        ])
        .env("KANSO_AUDIT_GAMES", &games)
        .env("KANSO_AUDIT_OUT", &out)
        .env("NXKIT_DIR", &nxkit)
        .env("NXNATIVE_DIR", &nxnative)
        .status()
        .map_err(|e| format!("cargo test: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("audit test failed ({status})"))
    }
}
