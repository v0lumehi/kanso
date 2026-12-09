mod e2e_common;

use e2e_common::{
    audit_switch_and_loader_staticlibs, collect_non_test_rust, compile_xtask_binary, copy_dir_recursive, docker_run,
    ensure_switch2_nro_built_fresh, has_host_aarch64_target, parse_and_validate_nro, parse_cargo_test_passed_count,
    read_str, rel_path, repo_root, run_cmd, run_companion_tests, skip_docker, verify_runtime_guards, walk_files,
    xtask_bin_real, TempDirGuard, TempWorkspace, XTASK_ROOT_ENV,
};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;

fn has_tool(name: &str) -> bool {
    let path_env = env::var("PATH").unwrap_or_default();
    let extra = format!("/opt/homebrew/bin:{path_env}");
    extra.split(':').any(|d| Path::new(d).join(name).is_file())
}

#[test]
fn tier4_always_on_runner_script_syntax_ok() {
    let root = repo_root();
    let runner = root.join("scripts/e2e-verify.sh");
    assert!(runner.is_file(), "missing scripts/e2e-verify.sh");
    let (code, stdout, stderr) = run_cmd("sh", &["-n", runner.to_str().expect("utf8")], &root, &[], &[]);
    assert_eq!(code, 0, "sh -n failed:\n{stdout}\n{stderr}");
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier4_scenario1_clean_xtask_check_and_repo_sweep() {
    let root = repo_root();
    assert!(!root.join("platform").exists(), "platform/ must be deleted");
    assert!(!root.join("tests/test_unpack.c").exists(), "tests/test_unpack.c must be deleted");

    let (code, stdout, stderr) = run_cmd(xtask_bin_real(), &["check"], &root, &[], &[]);
    assert_eq!(code, 0, "xtask check failed:\n{stdout}\n{stderr}");

    let offenders: Vec<_> = walk_files(&root, &[".git", "target"])
        .into_iter()
        .filter(|p| {
            let rel = rel_path(&root, p);
            !rel.starts_with("companion/target/")
                && matches!(p.extension().and_then(|e| e.to_str()), Some("c" | "h" | "S" | "s" | "py"))
        })
        .map(|p| rel_path(&root, &p))
        .collect();
    assert!(offenders.is_empty(), "forbidden C/H/S/Py files remain: {offenders:?}");
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier4_scenario2_full_host_cargo_test_suite() {
    let root = repo_root();
    let manifest = root.join("Cargo.toml");
    let m_str = manifest.to_str().expect("utf8");

    // Run all default-members except xtask integration tests (avoid recursion into e2e_tier*)
    let (code, stdout, stderr) = run_cmd(
        "cargo",
        &["test", "--manifest-path", m_str, "--workspace", "--exclude", "kanso-switch", "--exclude", "xtask"],
        &root,
        &[],
        &[],
    );
    assert_eq!(code, 0, "workspace host cargo test failed:\n{stdout}\n{stderr}");

    let (xcode, x_out, x_err) =
        run_cmd("cargo", &["test", "--manifest-path", m_str, "-p", "xtask", "--bins"], &root, &[], &[]);
    assert_eq!(xcode, 0, "xtask unit tests failed:\n{x_out}\n{x_err}");
    assert!(parse_cargo_test_passed_count(&x_out) > 0, "xtask reported 0 passing unit tests:\n{x_out}");

    for krate in [
        "kanso-unpack",
        "kanso-mtp",
        "kanso-vk",
        "kanso-nvn",
        "kanso-svc",
        "kanso-titles",
        "kanso-loader",
        "kanso-switch",
        "kanso-usbmtp",
        "kanso-core",
    ] {
        let (kcode, k_out, k_err) = run_cmd("cargo", &["test", "--manifest-path", m_str, "-p", krate], &root, &[], &[]);
        assert_eq!(kcode, 0, "{krate} tests failed:\n{k_out}\n{k_err}");
        let passed = parse_cargo_test_passed_count(&k_out);
        assert!(passed > 0, "{krate} reported 0 passing unit tests:\n{k_out}");
    }
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier4_scenario3_companion_and_nxkit_integrity() {
    let root = repo_root();
    let (ccode, c_out, c_err) = run_companion_tests(&root);
    assert_eq!(*ccode, 0, "companion tests failed:\n{c_out}\n{c_err}");
    assert!(parse_cargo_test_passed_count(c_out) > 0, "companion had 0 passing tests");

    let comp_bad: Vec<_> = walk_files(&root.join("companion"), &["target"])
        .into_iter()
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("c" | "h" | "S" | "s" | "py")))
        .map(|p| rel_path(&root, &p))
        .collect();
    assert!(comp_bad.is_empty(), "companion/ contains forbidden extensions: {comp_bad:?}");

    let (_, rel_diff, _) = run_cmd(
        "git",
        &["-C", root.to_str().expect("utf8"), "diff", "--", ".github/workflows/release.yml"],
        &root,
        &[],
        &[],
    );
    assert!(rel_diff.trim().is_empty(), ".github/workflows/release.yml was modified:\n{rel_diff}");

    let (nx_code, nx_status, nx_err) =
        run_cmd("git", &["-C", "/Users/nzaljic/repos/me/nxkit", "status", "--porcelain"], &root, &[], &[]);
    assert_eq!(nx_code, 0, "git status on nxkit failed: {nx_err}");

    let strict_clean = env::var("KANSO_E2E_STRICT_GIT_CLEAN").as_deref() == Ok("1");
    if strict_clean {
        assert!(nx_status.trim().is_empty(), "nxkit git status not clean:\n{nx_status}");
        let (_, comp_status, _) = run_cmd(
            "git",
            &["-C", root.to_str().expect("utf8"), "status", "--porcelain", "--", "companion/"],
            &root,
            &[],
            &[],
        );
        assert!(comp_status.trim().is_empty(), "companion git status not clean:\n{comp_status}");
    } else {
        for line in nx_status.lines() {
            assert!(
                !line.starts_with("??")
                    && !line.starts_with("A ")
                    && !line.starts_with(" A")
                    && !line.starts_with("D ")
                    && !line.starts_with(" D"),
                "unexpected untracked/added/deleted entry in nxkit: {line}"
            );
            assert!(
                !line.ends_with(".c")
                    && !line.ends_with(".h")
                    && !line.ends_with(".S")
                    && !line.ends_with(".s")
                    && !line.ends_with(".py"),
                "forbidden extension change in nxkit: {line}"
            );
        }
        let (comp_code, comp_status, comp_err) = run_cmd(
            "git",
            &["-C", root.to_str().expect("utf8"), "status", "--porcelain", "--", "companion/"],
            &root,
            &[],
            &[],
        );
        assert_eq!(comp_code, 0, "git status on companion/ failed: {comp_err}");
        for line in comp_status.lines() {
            let trimmed = line.trim_end().trim_end_matches('"');
            assert!(
                !trimmed.ends_with(".c")
                    && !trimmed.ends_with(".h")
                    && !trimmed.ends_with(".S")
                    && !trimmed.ends_with(".s")
                    && !trimmed.ends_with(".py"),
                "forbidden extension change in companion/: {line}"
            );
        }
        if !nx_status.trim().is_empty() {
            eprintln!(
                "NOTE: pre-existing dirty nxkit working tree (set KANSO_E2E_STRICT_GIT_CLEAN=1 to fail):\n{nx_status}"
            );
        }
    }
    assert!(
        root.join("crates/kanso-usbmtp/src/usb_ds/probe.rs").is_file(),
        "missing crates/kanso-usbmtp/src/usb_ds/probe.rs"
    );
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier4_scenario4_switch2_docker_nro_build() {
    let root = repo_root();
    let script = root.join("scripts/build-switch2.sh");
    let script_txt = read_str(&script);
    assert!(!script_txt.contains("platform/switch2"), "build-switch2.sh still references platform/switch2");
    let has_make = script_txt.lines().any(|l| {
        let t = l.trim_start();
        !t.starts_with('#') && (t.starts_with("make ") || t == "make")
    });
    assert!(!has_make, "build-switch2.sh still runs make");

    if skip_docker() {
        eprintln!("KANSO_E2E_SKIP_DOCKER=1: skipping scripts/build-switch2.sh execution");
        return;
    }

    ensure_switch2_nro_built_fresh(&root);

    for rel in [
        "target/aarch64-unknown-none/release/libkanso_switch.a",
        "target/aarch64-unknown-none/release/libkanso_loader.a",
        "build/kanso.nro",
        "build/kanso-loader.nro",
    ] {
        let meta = fs::metadata(root.join(rel)).unwrap_or_else(|e| panic!("missing {rel}: {e}"));
        assert!(meta.len() > 0, "{rel} is empty");
    }

    let sw = parse_and_validate_nro(&fs::read(root.join("build/kanso.nro")).expect("read kanso.nro"))
        .expect("invalid build/kanso.nro");
    assert_eq!(&sw.tag, b"HOMEBREW");
    assert_ne!(sw.mod0_off, 0, "kanso.nro missing MOD0");
    assert_eq!(sw.title, "Kanso");
    assert_eq!(sw.author, "Kanso Contributors");
    assert_eq!(sw.version, "0.1.1");
    assert!(sw.icon_size > 0);
    assert_eq!(sw.nacp_size, 0x4000);

    let ld = parse_and_validate_nro(&fs::read(root.join("build/kanso-loader.nro")).expect("read kanso-loader.nro"))
        .expect("invalid build/kanso-loader.nro");
    assert_eq!(&ld.tag, b"OUNCEMOD");
    assert_ne!(ld.mod0_off, 0, "kanso-loader.nro missing MOD0");
    assert!(ld.bss_size >= (3 << 20), "kanso-loader.nro .bss too small: {:#x}", ld.bss_size);
    assert_eq!(ld.title, "Kanso Loader");
    assert_eq!(ld.author, "Kanso Contributors");
    assert_eq!(ld.version, "0.1.1");
    assert!(ld.icon_size > 0);
    assert_eq!(ld.nacp_size, 0x4000);
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier4_scenario5_e2e_staticlib_symbol_and_safety_audit() {
    let root = repo_root();
    verify_runtime_guards(&root);
    // usb:ds MTP server lives in kanso-usbmtp (linked into kanso-switch).
    let sw_prod = collect_non_test_rust(&root.join("crates/kanso-switch/src"))
        + &collect_non_test_rust(&root.join("crates/kanso-usbmtp/src"));
    assert!(sw_prod.to_ascii_lowercase().contains("0x057e") && sw_prod.to_ascii_lowercase().contains("0x201d"));
    for tok in ["K_SWITCH2_PLAN", "cmd: 6", "BufKind::Map", "CmifBufKind::Map"] {
        assert!(sw_prod.contains(tok), "kanso-switch prod missing `{tok}`");
    }
    assert!(sw_prod.to_ascii_lowercase().contains("probe"));

    // Guarantee build-switch2.sh / fresh staticlib build completes before auditing .a symbols
    ensure_switch2_nro_built_fresh(&root);
    audit_switch_and_loader_staticlibs(&root);
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier4_scenario6_xtask_gen_shaders_consistency() {
    let root = repo_root();
    if !has_tool("glslangValidator") || !has_tool("spirv-opt") {
        eprintln!("glslangValidator / spirv-opt not installed; skipping gen-shaders consistency");
        return;
    }

    let vk_src_real = root.join("crates/kanso-vk/src");
    assert!(vk_src_real.is_dir(), "missing crates/kanso-vk/src");

    // Isolate `xtask gen-shaders` in a TempWorkspace so live repo files are never mutated
    let ws = TempWorkspace::new("gen_shaders");
    fs::copy(root.join("Cargo.toml"), ws.root.join("Cargo.toml")).expect("copy Cargo.toml");
    fs::create_dir_all(ws.root.join("crates/xtask")).expect("mkdir xtask");
    fs::copy(root.join("crates/xtask/Cargo.toml"), ws.root.join("crates/xtask/Cargo.toml"))
        .expect("copy xtask Cargo.toml");
    copy_dir_recursive(&root.join("crates/xtask/src"), &ws.root.join("crates/xtask/src"), &[]);
    fs::create_dir_all(ws.root.join("crates/kanso-vk")).expect("mkdir kanso-vk");
    fs::copy(root.join("crates/kanso-vk/Cargo.toml"), ws.root.join("crates/kanso-vk/Cargo.toml"))
        .expect("copy kanso-vk Cargo.toml");
    copy_dir_recursive(&root.join("crates/kanso-vk/shaders"), &ws.root.join("crates/kanso-vk/shaders"), &[]);
    copy_dir_recursive(&vk_src_real, &ws.root.join("crates/kanso-vk/src"), &[]);

    let bin_guard = TempDirGuard::new("xtask_shaders_bin");
    let xtask_iso = compile_xtask_binary(&ws.root, &bin_guard.path);
    let cur_path = env::var("PATH").unwrap_or_default();
    let new_path = format!("/opt/homebrew/bin:{cur_path}");
    let (code, stdout, stderr) = run_cmd(
        xtask_iso.to_str().expect("utf8"),
        &["gen-shaders"],
        &ws.root,
        &[("PATH", &new_path), (XTASK_ROOT_ENV, ws.root.to_str().expect("utf8"))],
        &["CARGO_MANIFEST_DIR"],
    );
    assert_eq!(code, 0, "isolated xtask gen-shaders failed:\n{stdout}\n{stderr}");

    let collect_rs = |dir: &Path| -> BTreeMap<String, Vec<u8>> {
        walk_files(dir, &[])
            .into_iter()
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rs"))
            .map(|p| (rel_path(dir, &p), fs::read(&p).expect("read shader rs")))
            .collect()
    };
    let expected = collect_rs(&vk_src_real);
    let generated = collect_rs(&ws.root.join("crates/kanso-vk/src"));
    for (rel, bytes) in &generated {
        match expected.get(rel) {
            Some(exp) if exp == bytes => {}
            Some(_) => panic!("checked-in crates/kanso-vk/src/{rel} is out of sync with `xtask gen-shaders`"),
            None => panic!("`xtask gen-shaders` produced untracked file crates/kanso-vk/src/{rel}"),
        }
    }
    for rel in expected.keys() {
        assert!(generated.contains_key(rel), "isolated `xtask gen-shaders` missing crates/kanso-vk/src/{rel}");
    }
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier4_scenario7_aarch64_unknown_none_clean_check() {
    let root = repo_root();
    if has_host_aarch64_target(&root) {
        let (code, stdout, stderr) = run_cmd(
            "cargo",
            &[
                "check",
                "--manifest-path",
                root.join("Cargo.toml").to_str().expect("utf8"),
                "-p",
                "kanso-switch",
                "-p",
                "kanso-loader",
                "--target",
                "aarch64-unknown-none",
            ],
            &root,
            &[],
            &[],
        );
        assert_eq!(code, 0, "host aarch64-unknown-none cargo check failed:\n{stdout}\n{stderr}");
    } else if !skip_docker() {
        let (code, stdout, stderr) = docker_run(
            &root,
            true,
            "CARGO_TARGET_DIR=/tmp/e2e_check_target cargo check --manifest-path /work/Cargo.toml -p kanso-switch -p kanso-loader --target aarch64-unknown-none",
        );
        assert_eq!(code, 0, "docker aarch64-unknown-none cargo check failed:\n{stdout}\n{stderr}");
    } else {
        eprintln!("KANSO_E2E_SKIP_DOCKER=1 and no host aarch64-unknown-none: skipping");
    }
}
