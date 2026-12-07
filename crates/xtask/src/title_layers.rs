//! The rule of the title layers for the rest of the workspace (`xtask check`).
//!
//! `kanso-titles` sorts what Kanso knows about games into four layers: title, engine family, graphics API and core
//! default. Every other crate asks the resolved profile a question ("pin the default core?") and never the game
//! ("is this Unreal?", "is this Octopath?"). So a fact about an engine or a game has one place, and the core knows
//! no game and no engine. Two things in production code break that rule and are refused here:
//!
//! - an engine family named by its variant (`EngineFamily::Unity`), which is a branch on the engine;
//! - a title ID compared or matched as a number (`title_id == 0x0100_a350_1946_e000`), which is a branch on the game.
//!   A title ID as data (a sample library) or as a range bound is none.
//!
//! `kanso-abi` defines the families and `kanso-titles` holds the layers, so both are exempt, as is this tool.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::{prod_lines, rel_str, walk_files, CrateMeta};

const EXEMPT: [&str; 3] = ["kanso-abi", "kanso-titles", "xtask"];
const FAMILY: &str = "EngineFamily::";

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The variant a line names after `EngineFamily::`, if any. A variant is CamelCase; a constant such as `ALL` and a
/// function such as `from_u8` are not variants.
fn named_family(line: &str) -> Option<&str> {
    let mut rest = line;
    while let Some(at) = rest.find(FAMILY) {
        let after = &rest[at + FAMILY.len()..];
        let name = &after[..after.find(|c| !is_ident(c)).unwrap_or(after.len())];
        let mut chars = name.chars();
        let upper_first = chars.next().is_some_and(|c| c.is_ascii_uppercase());
        if upper_first && chars.any(|c| c.is_ascii_lowercase()) {
            return Some(name);
        }
        rest = after;
    }
    None
}

/// A title ID the line branches on: a hexadecimal number of 16 digits that starts with `0100` (Switch) or `0400`
/// (Switch 2), compared with `==` or `!=` or used as a pattern (`=>`, `|`, `matches!`). A title ID as plain data (a
/// sample library entry) or as a range bound (`id < 0x0100_0000_0001_0000`) is no branch on a game.
fn title_id_branch(line: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(at) = line[from..].find("0x") {
        let start = from + at;
        let body = &line[start + 2..];
        let len = body
            .find(|c: char| !(c.is_ascii_hexdigit() || c == '_'))
            .unwrap_or(body.len());
        let end = start + 2 + len;
        let digits: String = body[..len].chars().filter(|c| *c != '_').collect();
        let prefixed = digits.starts_with("0100") || digits.starts_with("0400");
        let standalone = start == 0 || !line[..start].ends_with(is_ident);
        if standalone && digits.len() == 16 && prefixed {
            let before = line[..start].trim_end();
            // Skip an integer suffix such as `u64`.
            let after = line[end..].trim_start_matches(is_ident).trim_start();
            // A pattern alternative is one `|`; `||` is a boolean or.
            let alt_before = before.ends_with('|') && !before.ends_with("||");
            let alt_after = after.starts_with('|') && !after.starts_with("||");
            let compared = ["==", "!="].iter().any(|op| before.ends_with(op))
                || ["==", "!=", "=>"].iter().any(|op| after.starts_with(op))
                || alt_before
                || alt_after
                || line.contains("matches!");
            if compared {
                return Some(&line[start..end]);
            }
        }
        from = end;
    }
    None
}

/// Checks the non-test code of one source file.
fn check_source(rel: &str, src: &str, errors: &mut Vec<String>) {
    for (idx, line) in prod_lines(src).iter().enumerate() {
        if let Some(name) = named_family(line) {
            errors.push(format!(
                "{rel}:{}: names the engine family `{name}`: ask the resolved profile instead (a fact of an engine \
                 belongs in crates/kanso-titles/src/families)",
                idx + 1
            ));
        }
        if let Some(id) = title_id_branch(line) {
            errors.push(format!(
                "{rel}:{}: branches on the title ID `{id}`: a fact of one game belongs in \
                 crates/kanso-titles/src/titles.rs",
                idx + 1
            ));
        }
    }
}

pub fn check(root: &Path, crates: &BTreeMap<String, CrateMeta>, errors: &mut Vec<String>) {
    for meta in crates.values() {
        if EXEMPT.contains(&meta.name.as_str()) {
            continue;
        }
        let src_dir = meta.dir.join("src");
        if !src_dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        walk_files(&src_dir, &["tests"], &mut files, errors);
        for path in files {
            let name = path.file_name().and_then(|s| s.to_str());
            if name == Some("tests.rs") || path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            match fs::read_to_string(&path) {
                Ok(src) => check_source(&rel_str(root, &path), &src, errors),
                Err(e) => errors.push(format!("{}: {e}", rel_str(root, &path))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errors_of(src: &str) -> Vec<String> {
        let mut errors = Vec::new();
        check_source("x.rs", src, &mut errors);
        errors
    }

    #[test]
    fn a_branch_on_an_engine_or_on_a_game_is_refused() {
        let e = errors_of(
            "fn f(p: RuntimeProfile) {\n    if p.engine_family == EngineFamily::Unity {}\n}\n",
        );
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].starts_with("x.rs:2: names the engine family `Unity`"));

        let src = "fn g(id: u64) -> u32 {\n\
                       if id == 0x0100_a350_1946_e000 { return 1; }\n\
                       if 0x0400A3A01EE4C000u64 != id { return 2; }\n\
                       match id {\n\
                           0x0100_5350_1297_4000 => 3,\n\
                           0x0100_99c0_22b9_6000 | 0x0100_2b30_028f_6000 => 4,\n\
                           _ => 0,\n\
                       }\n\
                   }\n\
                   fn h(id: u64) -> bool { matches!(id, 0x0100_abf0_0896_8000) }\n";
        let e = errors_of(src);
        let lines: Vec<&str> = e.iter().filter_map(|m| m.split(": ").next()).collect();
        assert_eq!(
            lines,
            ["x.rs:2", "x.rs:3", "x.rs:5", "x.rs:6", "x.rs:10"],
            "{e:?}"
        );
        assert!(e[0].contains("branches on the title ID `0x0100_a350_1946_e000`"));
    }

    #[test]
    fn a_question_to_the_profile_and_other_numbers_pass() {
        let ok = "use kanso_abi::EngineFamily;\n\
                  fn f(v: u8, p: RuntimeProfile) -> bool {\n\
                      let _ = EngineFamily::from_u8(v);\n\
                      let _ = EngineFamily::ALL;\n\
                      let _mask = 0x0100_0000_0000_0000u64;\n\
                      let _addr = 0x0100_a350_1946u64;\n\
                      let _tls = 0x0000_0100_a350_1946_e000u128;\n\
                      let _sample = Game { title_id: 0x0100_a350_1946_e000, pad: 0 };\n\
                      let _first_app = v as u64 >= 0x0100_0000_0001_0000;\n\
                      let _in_range = (v as u64) < 0x0100_0000_0001_0000 || 0x0400_0000_0001_0000 > v as u64 || v > 0;\n\
                      p.pin_default_core0\n\
                  }\n";
        assert_eq!(errors_of(ok), Vec::<String>::new());
    }

    #[test]
    fn tests_comments_and_text_are_not_production_code() {
        let ok = "// EngineFamily::Unity and 0x0100_a350_1946_e000 in a comment\n\
                  const S: &str = \"EngineFamily::Unity 0x0100a3501946e000\";\n\
                  #[cfg(test)]\n\
                  mod tests {\n\
                      const T: u64 = 0x0100_a350_1946_e000;\n\
                      fn f() { let _ = EngineFamily::Unity; }\n\
                  }\n";
        assert_eq!(errors_of(ok), Vec::<String>::new());
    }
}
