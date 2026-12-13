//! Import audit: which SDK functions a game calls that Kanso does not take over.
//!
//! Kanso runs the game's own SDK on real HOS, so most `nn::` calls work natively. They
//! break where the loader took over part of a library: when `nn::aoc::Initialize` is a
//! no-op, every other `nn::aoc` function the game imports runs the SDK client against a
//! service that was never set up (Octopath Traveler II faulted that way). So an import is
//! *suspect* when it resolves to SDK code and its library has at least one shim.
//!
//! The loader logs the suspects of every game at link time. The ignored test
//! [`tests::audit_games`] runs the same classification on game dumps on the Mac and joins
//! it with the reference take-over catalogs of nxkit and nxnative, so the missing shims
//! of many games show up in one report (`cargo run -p xtask -- shim-audit`).

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use crate::elf_link::Linker;

/// How an import of a game module is bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImportClass {
    /// Kanso's shim.
    Shim,
    /// SDK (or other module) code, in a library Kanso does not touch.
    Native,
    /// SDK code in a library Kanso partly takes over.
    Suspect,
    /// Nothing defines it.
    Unresolved,
}

/// The library of a mangled `nn::` symbol: `_ZN2nn3aoc...` gives `aoc`.
pub fn library_of(sym: &str) -> Option<&str> {
    let rest = sym.strip_prefix("_ZN2nn")?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let len: usize = rest[..digits].parse().ok()?;
    rest.get(digits..digits + len)
}

/// The libraries whose entry Kanso takes over: a shim of `nn::<lib>::Initialize*` means the
/// SDK client of that library is never set up, so its other functions cannot run natively.
/// (Libraries with shims but a native `Initialize`, such as `nn::os`, are not included.)
pub fn shimmed_libraries(linker: &Linker) -> BTreeSet<String> {
    let mut libs: BTreeSet<String> = linker
        .shim_names()
        .filter(|s| function_of(s).is_some_and(|f| f.starts_with("Initialize")))
        .filter_map(library_of)
        .map(String::from)
        .collect();
    if libs.contains("oe") {
        libs.extend(APPLET_PROXY_USERS.iter().map(|&l| String::from(l)));
    }
    libs
}

/// Libraries whose SDK code reaches the applet proxy that `nn::oe::Initialize` makes (through `nn::am`'s
/// getters). With that shimmed, the getters give null (Super Smash Bros. Ultimate faulted in `nn::pl::IsVrMode`,
/// run 2026-12-09-ssbu09, and in `nn::web::ShowOfflineHtmlPage`, run 2026-12-12-ssbu61), so their imports are
/// suspect too, although they have no shim of their own.
const APPLET_PROXY_USERS: [&str; 4] = ["am", "applet", "pl", "web"];

/// The first name after the library: `_ZN2nn3aoc10InitializeEv` gives `Initialize`.
fn function_of(sym: &str) -> Option<&str> {
    let lib = library_of(sym)?;
    let rest = &sym[sym.find(lib)? + lib.len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let len: usize = rest[..digits].parse().ok()?;
    rest.get(digits..digits + len)
}

/// Classifies one import. `defined` says whether a loaded module exports it.
pub fn classify(linker: &Linker, shimmed: &BTreeSet<String>, sym: &str, defined: bool) -> ImportClass {
    if linker.resolve_symbol(sym).1 {
        return ImportClass::Shim;
    }
    if !defined {
        return ImportClass::Unresolved;
    }
    // SDK functions proven pure (no service, SVC or global state), see each list.
    if [crate::shims::err::NATIVE_OK, crate::shims::online::NATIVE_OK, crate::shims::account::NATIVE_OK]
        .iter()
        .any(|l| l.contains(&sym))
    {
        return ImportClass::Native;
    }
    match library_of(sym) {
        Some(lib) if shimmed.contains(lib) => ImportClass::Suspect,
        _ => ImportClass::Native,
    }
}

/// The suspect imports of every loaded module except the SDK, sorted and unique.
pub fn suspects(linker: &Linker) -> Vec<String> {
    let shimmed = shimmed_libraries(linker);
    let mut out = BTreeSet::new();
    for m in linker.modules() {
        if m.is_sdk {
            continue;
        }
        for sym in m.imports() {
            let defined = linker.find_module_symbol(sym).is_some();
            if classify(linker, &shimmed, sym, defined) == ImportClass::Suspect {
                out.insert(String::from(sym));
            }
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::elf_link::ElfModule;
    use alloc::collections::BTreeMap;
    use alloc::format;
    use alloc::string::ToString;
    use std::path::{Path, PathBuf};

    #[test]
    fn library_names() {
        assert_eq!(function_of("_ZN2nn3aoc10InitializeEv"), Some("Initialize"));
        assert_eq!(function_of("_ZN2nn2os6detail4WaitEv"), Some("detail"));
        assert_eq!(library_of("_ZN2nn3aoc17CountAddOnContentEv"), Some("aoc"));
        assert_eq!(library_of("_ZN2nn7account10InitializeEv"), Some("account"));
        assert_eq!(library_of("_ZN2nn2os4WaitEv"), Some("os"));
        assert_eq!(library_of("nvnBootstrapLoader"), None);
        assert_eq!(library_of("_ZN2nn"), None);
    }

    #[test]
    fn an_unshimmed_function_of_a_shimmed_library_is_suspect() {
        let mut l = Linker::new();
        l.register_shim("_ZN2nn3aoc10InitializeEv", 0x10);
        let libs = shimmed_libraries(&l);
        assert_eq!(classify(&l, &libs, "_ZN2nn3aoc10InitializeEv", true), ImportClass::Shim);
        assert_eq!(
            classify(&l, &libs, "_ZN2nn3aoc31GetAddOnContentListChangedEventEPNS_2os11SystemEventE", true),
            ImportClass::Suspect
        );
        assert_eq!(classify(&l, &libs, "_ZN2nn3hid10InitializeEv", true), ImportClass::Native);
        l.register_shim("_ZN2nn2os17SetMemoryHeapSizeEm", 0x20);
        let libs = shimmed_libraries(&l);
        assert_eq!(classify(&l, &libs, "_ZN2nn2os4WaitEv", true), ImportClass::Native);
        assert_eq!(classify(&l, &libs, "_ZN2nn3hid5NopeEv", false), ImportClass::Unresolved);
    }

    #[test]
    fn octopath_ii_frame_pacing_and_oe_queries_are_shimmed_in_switch1_mode() {
        let mut l = Linker::new();
        crate::shims::register_all(&mut l, false);
        crate::ovk_nvn::register_shims(&mut l);
        for s in [
            "_ZN2nn2oe17GetPseudoDeviceIdEPNS_4util4UuidE",
            "_ZN2nn2oe25GetProgramTotalActiveTimeEv",
            "_ZN2nn2vi16ListFrameHistoryEPNS0_9FrameInfoEiPKNS0_5LayerE",
            "_ZN2nn2vi20GetLatestFrameNumberEPmPKNS0_5LayerE",
        ] {
            assert!(l.resolve_symbol(s).1, "{s}");
        }
    }

    #[test]
    fn a_function_on_the_applet_proxy_is_suspect_when_oe_is_shimmed() {
        let mut l = Linker::new();
        l.register_shim("_ZN2nn2oe10InitializeEv", 0x10);
        let libs = shimmed_libraries(&l);
        assert_eq!(classify(&l, &libs, "_ZN2nn2pl8IsVrModeEv", true), ImportClass::Suspect);
        assert_eq!(classify(&l, &libs, "_ZN2nn6applet19IsAutoSleepDisabledEv", true), ImportClass::Suspect);
        assert_eq!(
            classify(
                &l,
                &libs,
                "_ZN2nn3web19ShowOfflineHtmlPageEPNS0_26OfflineHtmlPageReturnValueERKNS0_22ShowOfflineHtmlPageArgE",
                true
            ),
            ImportClass::Suspect
        );
        let l = Linker::new();
        let libs = shimmed_libraries(&l);
        assert_eq!(classify(&l, &libs, "_ZN2nn2pl8IsVrModeEv", true), ImportClass::Native);
        assert_eq!(
            classify(
                &l,
                &libs,
                "_ZN2nn3web19ShowOfflineHtmlPageEPNS0_26OfflineHtmlPageReturnValueERKNS0_22ShowOfflineHtmlPageArgE",
                true
            ),
            ImportClass::Native
        );
    }

    #[test]
    fn smash_ultimate_vr_mode_query_and_screen_calls_are_shimmed_in_switch1_mode() {
        let mut l = Linker::new();
        crate::shims::register_all(&mut l, false);
        for s in [
            "_ZN2nn2pl8IsVrModeEv",
            "_ZN2nn2oe20SwitchLcdBacklightOnEv",
            "_ZN2nn2oe21SwitchLcdBacklightOffEv",
            "_ZN2nn2oe27SetTvPowerStateMatchingModeENS0_24TvPowerStateMatchingModeE",
        ] {
            assert!(l.resolve_symbol(s).1, "{s}");
        }
    }

    #[test]
    fn smash_ultimate_offline_web_call_is_shimmed_in_switch1_mode() {
        let mut l = Linker::new();
        crate::shims::register_all(&mut l, false);
        assert!(
            l.resolve_symbol(
                "_ZN2nn3web19ShowOfflineHtmlPageEPNS0_26OfflineHtmlPageReturnValueERKNS0_22ShowOfflineHtmlPageArgE"
            )
            .1
        );
    }

    #[test]
    fn ori_controller_support_is_shimmed_in_switch1_mode_only() {
        let sym = "_ZN2nn3hid21ShowControllerSupportERKNS0_20ControllerSupportArgE";
        let mut s1 = Linker::new();
        crate::shims::register_all(&mut s1, false);
        assert!(s1.resolve_symbol(sym).1);

        let mut s2 = Linker::new();
        crate::shims::register_all(&mut s2, true);
        assert!(!s2.resolve_symbol(sym).1);
    }

    #[test]
    fn the_octopath_ii_event_is_shimmed() {
        let mut l = Linker::new();
        crate::shims::register_all(&mut l, true);
        let libs = shimmed_libraries(&l);
        assert_eq!(
            classify(&l, &libs, "_ZN2nn3aoc31GetAddOnContentListChangedEventEPNS_2os11SystemEventE", true),
            ImportClass::Shim
        );
    }

    /// `"_ZN..."` string literals in the Rust sources under `dir` (nxkit `nxkit-svc-*`).
    fn nxkit_catalog(dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                nxkit_catalog(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let Ok(text) = std::fs::read_to_string(&p) else {
                    continue;
                };
                for part in text.split('"').skip(1).step_by(2) {
                    if part.starts_with("_ZN") && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                        out.entry(part.to_string()).or_insert_with(|| format!("nxkit {}", p.display()));
                    }
                }
            }
        }
    }

    /// `HLE*("_ZN...", "note", ...)` entries of nxnative `dm/host/*.c`, with their notes.
    fn nxnative_catalog(dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if !p.extension().is_some_and(|x| x == "c") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            for line in text.lines() {
                let Some(i) = line.find("HLE") else { continue };
                let mut parts = line[i..].split('"').skip(1).step_by(2);
                if let Some(sym) = parts.next().filter(|s| s.starts_with("_Z")) {
                    let note = parts.next().unwrap_or("");
                    out.entry(sym.to_string()).or_insert_with(|| format!("nxnative: {note}"));
                }
            }
        }
    }

    /// Loads `exefs/{main,subsdk*,sdk}` of one game dump into memory and parses the modules.
    fn load_game(exefs: &Path) -> Vec<(Vec<u8>, String)> {
        let mut mods = Vec::new();
        let Ok(rd) = std::fs::read_dir(exefs) else {
            return mods;
        };
        let mut names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n == "main" || n == "sdk" || n.starts_with("subsdk"))
            .collect();
        names.sort();
        for n in names {
            let Ok(bytes) = std::fs::read(exefs.join(&n)) else {
                continue;
            };
            let Ok(img) = crate::nso::nso_to_nro0(&bytes, &[]) else {
                continue;
            };
            let mut mem = img.nro_bytes;
            mem.resize(mem.len() + img.bss_size, 0);
            // Keep only the module image (from the game base on).
            mods.push((mem.split_off(img.game_base_offset), n));
        }
        mods
    }

    /// Writes the import audit of every game dump in `KANSO_AUDIT_GAMES` (a directory of game
    /// folders, each with `exefs/`) to `KANSO_AUDIT_OUT` (default `shim-audit.md`).
    /// References: `NXKIT_DIR` (default `../nxkit`), `NXNATIVE_DIR` (default `../nxnative`).
    #[test]
    #[ignore = "needs game dumps; run with `cargo run -p xtask -- shim-audit`"]
    fn audit_games() {
        let root = std::env::var("KANSO_AUDIT_GAMES").expect("KANSO_AUDIT_GAMES");
        let out = std::env::var("KANSO_AUDIT_OUT").unwrap_or_else(|_| "shim-audit.md".into());
        let nxkit = PathBuf::from(std::env::var("NXKIT_DIR").unwrap_or_else(|_| "../nxkit".into()));
        let nxnative = PathBuf::from(std::env::var("NXNATIVE_DIR").unwrap_or_else(|_| "../nxnative".into()));

        let mut reference = BTreeMap::new();
        nxnative_catalog(&nxnative.join("dm/host"), &mut reference);
        if let Ok(rd) = std::fs::read_dir(nxkit.join("crates")) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("nxkit-svc-") {
                    nxkit_catalog(&e.path().join("src"), &mut reference);
                }
            }
        }

        // symbol -> games that import it as a suspect
        let mut missing: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut per_game = String::new();
        let mut games: Vec<PathBuf> = std::fs::read_dir(&root)
            .expect("KANSO_AUDIT_GAMES")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("exefs").is_dir())
            .collect();
        games.sort();
        for g in &games {
            let name = g.file_name().unwrap().to_string_lossy().into_owned();
            let mods = load_game(&g.join("exefs"));
            let mut linker = Linker::new();
            for (mem, n) in &mods {
                // SAFETY: `mem` outlives `linker`; parsing only reads it.
                if let Ok(m) = unsafe { ElfModule::parse(n, mem.as_ptr() as usize, mem.len()) } {
                    linker.add_module(m);
                }
            }
            // Same set as a Switch 1 game on the device (entry.rs): Switch 1 mode plus the NVN/vi shims.
            crate::shims::register_all(&mut linker, false);
            crate::ovk_nvn::register_shims(&mut linker);
            let shimmed = shimmed_libraries(&linker);
            let mut counts: BTreeMap<ImportClass, usize> = BTreeMap::new();
            let mut sus = BTreeSet::new();
            for m in linker.modules() {
                if m.is_sdk {
                    continue;
                }
                for sym in m.imports() {
                    let defined = linker.find_module_symbol(sym).is_some();
                    let c = classify(&linker, &shimmed, sym, defined);
                    *counts.entry(c).or_default() += 1;
                    if c == ImportClass::Suspect {
                        sus.insert(sym.to_string());
                    }
                }
            }
            per_game.push_str(&format!(
                "- **{name}**: {} modules, shim {}, native {}, suspect {}, unresolved {}\n",
                linker.modules().len(),
                counts.get(&ImportClass::Shim).unwrap_or(&0),
                counts.get(&ImportClass::Native).unwrap_or(&0),
                sus.len(),
                counts.get(&ImportClass::Unresolved).unwrap_or(&0),
            ));
            for s in sus {
                missing.entry(s).or_default().push(name.clone());
            }
            drop(linker);
            drop(mods);
        }

        let mut rows: Vec<(&String, &Vec<String>)> = missing.iter().collect();
        rows.sort_by(|a, b| {
            let ra = reference.contains_key(a.0);
            let rb = reference.contains_key(b.0);
            rb.cmp(&ra).then(b.1.len().cmp(&a.1.len())).then(a.0.cmp(b.0))
        });
        let with_ref = rows.iter().filter(|r| reference.contains_key(r.0)).count();
        let mut md = format!(
            "# Shim audit\n\n{} games, {} suspect imports ({} taken over by nxkit or nxnative).\n\n\
             A suspect import resolves to SDK code in a library whose `Initialize` Kanso takes over.\n\n## Games\n\n{per_game}\n\
             ## Suspect imports\n\n| symbol | games | reference |\n|---|---|---|\n",
            games.len(),
            rows.len(),
            with_ref
        );
        for (sym, gs) in rows {
            let r = reference.get(sym).map(String::as_str).unwrap_or("");
            md.push_str(&format!("| `{sym}` | {} ({}) | {} |\n", gs.len(), gs.join(", "), r.replace('|', "/")));
        }
        std::fs::write(&out, md).expect("write report");
        std::println!("shim audit: {} games, {} suspects -> {out}", games.len(), missing.len());
    }
}
