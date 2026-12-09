mod e2e_common;

use e2e_common::{
    assert_table, check_built_nro, collect_all_rust, collect_non_test_rust, count_lines,
    ensure_switch2_nro_built_fresh, parse_and_validate_nro, parse_cargo_test_passed_count, read_crate_layer_and_deps,
    read_str, rel_path, repo_root, run_cmd, run_companion_tests, skip_docker, strip_rust_comments_and_cfg_test,
    verify_runtime_guards, walk_files, xtask_bin_real,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn tier1_always_on_suite_self_invariants() {
    let root = repo_root();
    let tests_dir = root.join("crates/xtask/tests");
    let files = walk_files(&tests_dir, &[]);
    let rs_files: Vec<_> = files.iter().filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rs")).collect();
    assert!(!rs_files.is_empty(), "no .rs files in crates/xtask/tests");
    for p in rs_files {
        let lines = count_lines(p);
        assert!(lines <= 600, "{}: {lines} lines (> 600)", rel_path(&root, p));
    }
    for p in &files {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        assert!(
            !matches!(ext, "c" | "h" | "S" | "s" | "py"),
            "forbidden non-Rust file in E2E suite: {}",
            rel_path(&root, p)
        );
    }

    let runner = root.join("scripts/e2e-verify.sh");
    assert!(runner.is_file(), "missing scripts/e2e-verify.sh");
    let mode = fs::metadata(&runner).expect("stat runner").permissions().mode();
    assert_ne!(mode & 0o111, 0, "scripts/e2e-verify.sh must be executable");

    let (layer, deps) = read_crate_layer_and_deps(&root.join("crates/xtask/Cargo.toml"));
    assert_eq!(layer.as_deref(), Some("tooling"));
    // `xtask cap` reads a batch capture of the loader with the decoder of `kanso-vk` (commit b9227a8).
    assert_eq!(deps, ["kanso-vk"], "xtask may depend only on kanso-vk, got {deps:?}");

    let (code, stdout, stderr) = run_cmd(xtask_bin_real(), &["check"], &root, &[], &[]);
    assert_eq!(code, 0, "xtask check failed:\n{stdout}\n{stderr}");
}

#[test]
fn tier1_always_on_existing_guards_and_crates() {
    let root = repo_root();
    verify_runtime_guards(&root);

    let (abi_layer, abi_deps) = read_crate_layer_and_deps(&root.join("crates/kanso-abi/Cargo.toml"));
    assert_eq!(abi_layer.as_deref(), Some("contract"));
    assert!(abi_deps.is_empty(), "kanso-abi must have zero deps");

    let (code, stdout, stderr) = run_cmd(
        "cargo",
        &[
            "test",
            "--manifest-path",
            root.join("Cargo.toml").to_str().expect("utf8"),
            "-p",
            "kanso-abi",
            "-p",
            "kanso-nvn",
            "-p",
            "kanso-svc",
            "-p",
            "kanso-mtp",
            "-p",
            "kanso-titles",
            "--lib",
        ],
        &root,
        &[],
        &[],
    );
    assert_eq!(code, 0, "existing host domain tests failed:\n{stdout}\n{stderr}");
    assert!(parse_cargo_test_passed_count(&stdout) >= 6, "expected >= 6 existing domain tests");

    let (ccode, c_out, c_err) = run_companion_tests(&root);
    assert_eq!(*ccode, 0, "companion tests failed:\n{c_out}\n{c_err}");

    let kanso_nro = root.join("build/kanso.nro");
    let loader_nro = root.join("build/kanso-loader.nro");
    if kanso_nro.is_file() {
        let info = parse_and_validate_nro(&fs::read(&kanso_nro).expect("read kanso.nro"))
            .expect("validate existing build/kanso.nro");
        assert_eq!(&info.tag, b"HOMEBREW");
        assert_eq!(info.title, "Kanso");
    }
    if loader_nro.is_file() {
        let info = parse_and_validate_nro(&fs::read(&loader_nro).expect("read kanso-loader.nro"))
            .expect("validate existing build/kanso-loader.nro");
        assert_eq!(&info.tag, b"OUNCEMOD");
        assert_eq!(info.title, "Kanso Loader");
    }
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier1_f01_to_f03_kanso_unpack() {
    let root = repo_root();
    let crate_dir = root.join("crates/kanso-unpack");
    let manifest = crate_dir.join("Cargo.toml");
    let (layer, deps) = if manifest.is_file() { read_crate_layer_and_deps(&manifest) } else { (None, Vec::new()) };
    let src_dir = crate_dir.join("src");
    let all_rs = collect_all_rust(&src_dir);
    let prod_rs = collect_non_test_rust(&src_dir);
    let rs_files: Vec<_> = walk_files(&src_dir, &[])
        .into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rs"))
        .collect();
    let max_lines = rs_files.iter().map(|p| count_lines(p)).max().unwrap_or(0);

    let f1 = [
        ("crate_exists", manifest.is_file(), manifest.display().to_string()),
        ("layer_domain", layer.as_deref() == Some("domain"), format!("{layer:?}")),
        ("only_contract_dep", deps.iter().all(|d| d == "kanso-abi"), format!("{deps:?}")),
        ("no_std_crate", prod_rs.contains("no_std"), "missing no_std".into()),
        (
            "aes_xts_ctr_keystore",
            prod_rs.contains("Aes128Ctx") && prod_rs.contains("ctr") && prod_rs.contains("xts"),
            "missing XTS/AES/CTR logic".into(),
        ),
        (
            "prod_keys_and_tik",
            prod_rs.contains("load_prod_keys")
                && prod_rs.contains("KeyStore")
                && prod_rs.contains("title_key")
                && all_rs.contains("prod.keys")
                && all_rs.contains("\".tik\""),
            "missing prod.keys/.tik keystore".into(),
        ),
    ];
    assert_table("F1 Crypto & KeyStore", &f1);

    let f2 = [
        ("unpack_fs_trait", all_rs.contains("trait UnpackFs"), "missing UnpackFs".into()),
        ("zstd_codec_trait", all_rs.contains("trait ZstdCodec"), "missing ZstdCodec".into()),
        ("run_unpack_api", all_rs.contains("fn run_unpack"), "missing run_unpack".into()),
        (
            "progress_and_cancel",
            all_rs.contains("UnpackProgress") && all_rs.contains("CancelToken"),
            "missing progress/cancel".into(),
        ),
        (
            "containers_pfs0_nca_ncz_bktr",
            ["PFS0", "NCA", "NCZ", "BKTR"].iter().all(|t| all_rs.to_ascii_uppercase().contains(t)),
            "missing container formats".into(),
        ),
        ("no_std_fs_in_prod", !prod_rs.contains("std::fs"), "found std::fs in kanso-unpack".into()),
        ("line_limit_600", !rs_files.is_empty() && max_lines <= 600, format!("max={max_lines}")),
    ];
    assert_table("F2 Container Unpacker", &f2);

    let (tcode, t_out, t_err) = run_cmd(
        "cargo",
        &["test", "--manifest-path", root.join("Cargo.toml").to_str().expect("utf8"), "-p", "kanso-unpack"],
        &root,
        &[],
        &[],
    );
    let passed = parse_cargo_test_passed_count(&t_out);
    let (_, list_out, _) = run_cmd(
        "cargo",
        &[
            "test",
            "--manifest-path",
            root.join("Cargo.toml").to_str().expect("utf8"),
            "-p",
            "kanso-unpack",
            "--",
            "--list",
        ],
        &root,
        &[],
        &[],
    );
    let lower_list = list_out.to_ascii_lowercase();
    let f3 = [
        (
            "legacy_test_unpack_c_deleted",
            !root.join("tests/test_unpack.c").exists(),
            "tests/test_unpack.c still exists".into(),
        ),
        ("cargo_test_passes", tcode == 0, format!("{t_out}\n{t_err}")),
        ("at_least_5_unit_tests", passed >= 5, format!("passed={passed}")),
        (
            "covers_crypto_aes",
            lower_list.contains("aes") || lower_list.contains("xts") || lower_list.contains("ctr"),
            "missing crypto test".into(),
        ),
        (
            "covers_container_ncz_bktr",
            lower_list.contains("ncz")
                || lower_list.contains("bktr")
                || lower_list.contains("pfs0")
                || lower_list.contains("nsp"),
            "missing container test".into(),
        ),
        (
            "covers_cancel_or_error",
            lower_list.contains("cancel") || lower_list.contains("err") || lower_list.contains("invalid"),
            "missing cancel/error test".into(),
        ),
    ];
    assert_table("F3 Unpack Host Tests", &f3);
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier1_f04_kanso_mtp() {
    let root = repo_root();
    let crate_dir = root.join("crates/kanso-mtp");
    let (layer, deps) = read_crate_layer_and_deps(&crate_dir.join("Cargo.toml"));
    let all_rs = collect_all_rust(&crate_dir.join("src"));
    let (code, stdout, stderr) = run_cmd(
        "cargo",
        &["test", "--manifest-path", root.join("Cargo.toml").to_str().expect("utf8"), "-p", "kanso-mtp"],
        &root,
        &[],
        &[],
    );
    let passed = parse_cargo_test_passed_count(&stdout);
    let f4 = [
        ("layer_domain", layer.as_deref() == Some("domain"), format!("{layer:?}")),
        ("only_contract_dep", deps.iter().all(|d| d == "kanso-abi"), format!("{deps:?}")),
        (
            "mtp_fs_and_transport_traits",
            all_rs.contains("trait MtpFs") && all_rs.contains("trait MtpTransport"),
            "missing traits".into(),
        ),
        (
            "mtp_responder_and_part_staging",
            (all_rs.contains("MtpResponder") || all_rs.contains("MtpSession")) && all_rs.contains(".ns2usb-"),
            "missing responder/.part".into(),
        ),
        ("cargo_test_passes", code == 0, format!("{stdout}\n{stderr}")),
        ("at_least_5_unit_tests", passed >= 5, format!("passed={passed}")),
    ];
    assert_table("F4 MTP Responder", &f4);
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier1_f05_f06_kanso_vk_and_shaders() {
    let root = repo_root();
    let crate_dir = root.join("crates/kanso-vk");
    let manifest = crate_dir.join("Cargo.toml");
    let (layer, deps) = if manifest.is_file() { read_crate_layer_and_deps(&manifest) } else { (None, Vec::new()) };
    let all_rs = collect_all_rust(&crate_dir.join("src"));
    let (code, stdout, stderr) = run_cmd(
        "cargo",
        &["test", "--manifest-path", root.join("Cargo.toml").to_str().expect("utf8"), "-p", "kanso-vk"],
        &root,
        &[],
        &[],
    );
    let passed = parse_cargo_test_passed_count(&stdout);
    let f5 = [
        ("crate_exists", manifest.is_file(), manifest.display().to_string()),
        ("layer_domain", layer.as_deref() == Some("domain"), format!("{layer:?}")),
        ("only_contract_dep", deps.iter().all(|d| d == "kanso-abi"), format!("{deps:?}")),
        (
            "no_std_and_ovk_domain",
            all_rs.contains("no_std") && (all_rs.contains("OvkCmd") || all_rs.contains("MemSlab")),
            "missing OVK domain".into(),
        ),
        ("cargo_test_passes", code == 0, format!("{stdout}\n{stderr}")),
        ("at_least_5_unit_tests", passed >= 5, format!("passed={passed}")),
    ];
    assert_table("F5 OVK/NVN-HLE Pure Domain", &f5);

    let shaders_dir = crate_dir.join("shaders");
    let shader_inputs = walk_files(&shaders_dir, &[]);
    let has_glsl = ["vert", "frag", "comp"]
        .iter()
        .all(|ext| shader_inputs.iter().any(|p| p.extension().and_then(|e| e.to_str()) == Some(*ext)));
    let has_weights = shader_inputs.iter().any(|p| p.file_name().and_then(|s| s.to_str()) == Some("cnn-2x-m-3d.json"))
        && shader_inputs.iter().any(|p| p.file_name().and_then(|s| s.to_str()) == Some("cnn-2x-m-an.json"));
    let gen_rs_files: Vec<_> = walk_files(&crate_dir.join("src"), &[])
        .into_iter()
        .filter(|p| {
            let s = p.to_string_lossy();
            s.ends_with(".rs") && (s.contains("spv") || s.contains("shader") || s.contains("tensor_weights"))
        })
        .collect();
    let gen_max = gen_rs_files.iter().map(|p| count_lines(p)).max().unwrap_or(0);
    let xtask_shaders = read_str(&root.join("crates/xtask/src/shaders.rs"));
    let xtask_shaders_clean = strip_rust_comments_and_cfg_test(&xtask_shaders);
    let f6 = [
        ("shaders_dir_exists", shaders_dir.is_dir(), shaders_dir.display().to_string()),
        ("glsl_sources_present", has_glsl, "missing .vert/.frag/.comp".into()),
        ("websr_weights_present", has_weights, "missing cnn-2x-m-{3d,an}.json".into()),
        ("generated_rust_modules_present", !gen_rs_files.is_empty(), "no generated shader .rs files".into()),
        ("generated_modules_le_600_lines", gen_max > 0 && gen_max <= 600, format!("gen_max={gen_max}")),
        (
            "xtask_shaders_targets_kanso_vk",
            xtask_shaders.contains("kanso-vk") && !xtask_shaders_clean.contains("platform/switch2"),
            "xtask shaders.rs still references platform".into(),
        ),
    ];
    assert_table("F6 Shader Generation", &f6);
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier1_f07_f08_kanso_switch_runtime_and_mtp() {
    let root = repo_root();
    let sw_dir = root.join("crates/kanso-switch");
    let (layer, deps) = read_crate_layer_and_deps(&sw_dir.join("Cargo.toml"));
    let all_rs = collect_all_rust(&sw_dir.join("src"));
    let prod_rs = collect_non_test_rust(&sw_dir.join("src"));
    let usbmtp_prod = collect_non_test_rust(&root.join("crates/kanso-usbmtp/src"));
    let no_c_in_sw = !walk_files(&sw_dir, &[])
        .iter()
        .any(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("c" | "h" | "S" | "s" | "py")));
    let (sw_code, sw_out, sw_err) = run_cmd(
        "cargo",
        &["test", "--manifest-path", root.join("Cargo.toml").to_str().expect("utf8"), "-p", "kanso-switch", "--lib"],
        &root,
        &[],
        &[],
    );
    let sw_passed = parse_cargo_test_passed_count(&sw_out);
    let f7 = [
        ("layer_runtime", layer.as_deref() == Some("runtime"), format!("{layer:?}")),
        (
            "depends_unpack_mtp_usbmtp",
            deps.iter().any(|d| d == "kanso-unpack")
                && deps.iter().any(|d| d == "kanso-mtp")
                && deps.iter().any(|d| d == "kanso-usbmtp"),
            format!("{deps:?}"),
        ),
        (
            "entrypoints_main_userAppExit",
            prod_rs.contains("fn main") && prod_rs.contains("userAppExit"),
            "missing main/userAppExit".into(),
        ),
        (
            "libounce_egl_sdmc_present",
            prod_rs.contains("eglGetDisplay") && all_rs.contains("sdmc:"),
            "missing libounce/EGL/sdmc".into(),
        ),
        ("no_c_h_S_s_in_kanso_switch", no_c_in_sw, "found C/H/S/s/Py in kanso-switch".into()),
        ("platform_switch2_deleted", !root.join("platform/switch2").exists(), "platform/switch2 still exists".into()),
        ("kanso_switch_tests_pass", sw_code == 0 && sw_passed >= 5, format!("passed={sw_passed}\n{sw_out}\n{sw_err}")),
    ];
    assert_table("F7 Switch 2 Runtime", &f7);

    // usb:ds transport + MTP server live in kanso-usbmtp (linked into kanso-switch).
    let mtp_rs = format!("{prod_rs}\n{usbmtp_prod}");
    let prod_lower = mtp_rs.to_ascii_lowercase();
    let (ccode, c_out, c_err) = run_companion_tests(&root);
    let f8 = [
        (
            "usb_vid_pid_057e_201d",
            prod_lower.contains("0x057e") && prod_lower.contains("0x201d"),
            "missing VID/PID 0x057e/0x201d".into(),
        ),
        (
            "switch2_cmd6_plan",
            mtp_rs.contains("usbDs")
                && mtp_rs.contains("K_SWITCH2_PLAN")
                && mtp_rs.contains("6")
                && mtp_rs.contains("BufKind::Map")
                && mtp_rs.contains("CmifBufKind::Map"),
            "missing usb:ds cmd 6 plan".into(),
        ),
        ("probe_fallback_present", prod_lower.contains("probe"), "missing usb:ds probe fallback".into()),
        (
            "mtp_bridge_wired",
            prod_rs.contains("kanso_usbmtp") && usbmtp_prod.contains("kanso_mtp") && usbmtp_prod.contains("MtpFs"),
            "missing kanso-mtp wiring".into(),
        ),
        ("companion_tests_pass", *ccode == 0, format!("{c_out}\n{c_err}")),
    ];
    assert_table("F8 Switch 2 MTP USB Bridge", &f8);
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier1_f09_to_f12_kanso_loader_and_svc() {
    let root = repo_root();
    verify_runtime_guards(&root);
    ensure_switch2_nro_built_fresh(&root);
    let ld_dir = root.join("crates/kanso-loader");
    let (ld_layer, ld_deps) = read_crate_layer_and_deps(&ld_dir.join("Cargo.toml"));
    let ld_all = collect_all_rust(&ld_dir.join("src"));
    let (lcode, l_out, l_err) = run_cmd(
        "cargo",
        &["test", "--manifest-path", root.join("Cargo.toml").to_str().expect("utf8"), "-p", "kanso-loader", "--lib"],
        &root,
        &[],
        &[],
    );
    let f9 = [
        ("layer_runtime", ld_layer.as_deref() == Some("runtime"), format!("{ld_layer:?}")),
        (
            "threadvars_magic_offset",
            ld_all.contains("0x2154_5624") && ld_all.contains("0x1E0"),
            "missing ThreadVars guard".into(),
        ),
        (
            "tls_enter_exit_defined",
            ld_all.contains("fn kanso_shims_tls_enter") && ld_all.contains("fn kanso_shims_tls_exit"),
            "missing tls_enter/exit definition".into(),
        ),
        (
            "nnsdk_shims_ported",
            ld_all.contains("romfs") && ld_all.contains("diagAbortWithResult"),
            "missing NNSDK shims".into(),
        ),
        ("loader_host_tests_pass", lcode == 0, format!("{l_out}\n{l_err}")),
    ];
    assert_table("F9 NNSDK Shims", &f9);

    let loader_nro_ok = if skip_docker() && !root.join("build/kanso-loader.nro").is_file() {
        true
    } else {
        root.join("build/kanso-loader.nro").is_file()
            && parse_and_validate_nro(&fs::read(root.join("build/kanso-loader.nro")).unwrap_or_default()).is_ok()
    };
    let f10 = [
        (
            "main_and_userAppInit",
            ld_all.contains("fn main") && ld_all.contains("userAppInit"),
            "missing main/userAppInit".into(),
        ),
        (
            "libnx_heap_and_exc",
            ld_all.contains("__libnx_initheap") && ld_all.contains("__libnx_exception_handler"),
            "missing __libnx_*".into(),
        ),
        ("diagAbortWithResult", ld_all.contains("diagAbortWithResult"), "missing diagAbortWithResult".into()),
        (
            "splash_1280_720",
            (ld_all.contains("1280") && ld_all.contains("720"))
                || ld_all.contains("0x500")
                || ld_all.to_ascii_lowercase().contains("splash"),
            "missing splash logic".into(),
        ),
        ("loader_nro_valid", loader_nro_ok, "invalid build/kanso-loader.nro".into()),
    ];
    assert_table("F10 Loader Main, NSO & Splash", &f10);

    let (ncode, n_out, n_err) = run_cmd(
        "cargo",
        &["test", "--manifest-path", root.join("Cargo.toml").to_str().expect("utf8"), "-p", "kanso-nvn"],
        &root,
        &[],
        &[],
    );
    let f11 = [
        (
            "depends_kanso_vk_and_nvn",
            ld_deps.iter().any(|d| d == "kanso-vk") && ld_deps.iter().any(|d| d == "kanso-nvn"),
            format!("{ld_deps:?}"),
        ),
        ("vspace_intact", root.join("crates/kanso-nvn/src/vspace.rs").is_file(), "missing vspace.rs".into()),
        (
            "ouncevk_entrypoints",
            ld_all.contains("kanso_ouncevk_init") && ld_all.contains("kanso_ouncevk_get_proc_address"),
            "missing kanso_ouncevk_*".into(),
        ),
        ("nvn_host_tests_pass", ncode == 0, format!("{n_out}\n{n_err}")),
        ("nvn_has_ge_5_tests", parse_cargo_test_passed_count(&n_out) >= 5, format!("{n_out}")),
    ];
    assert_table("F11 OunceVK & NVN Runtime", &f11);

    let (scode, s_out, s_err) = run_cmd(
        "cargo",
        &["test", "--manifest-path", root.join("Cargo.toml").to_str().expect("utf8"), "-p", "kanso-svc"],
        &root,
        &[],
        &[],
    );
    let f12 = [
        ("depends_kanso_svc", ld_deps.iter().any(|d| d == "kanso-svc"), format!("{ld_deps:?}")),
        ("global_asm_present", ld_all.contains("global_asm!"), "missing core::arch::global_asm!".into()),
        (
            "svc_asm_symbols",
            ["kanso_svc_entry", "kanso_svc_stubs", "kanso_call_on_big_stack", "kanso_own_stacks", "kanso_nvk_stack"]
                .iter()
                .all(|s| ld_all.contains(s)),
            "missing SVC asm symbols".into(),
        ),
        (
            "svc_dispatch_and_bt",
            ld_all.contains("kanso_svc_dispatch") && ld_all.contains("svc_log_large_map_bt"),
            "missing dispatch/bt".into(),
        ),
        ("svc_host_tests_pass", scode == 0 && parse_cargo_test_passed_count(&s_out) > 0, format!("{s_out}\n{s_err}")),
    ];
    assert_table("F12 SVC Interception & global_asm!", &f12);
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier1_f13_to_f15_cleanup_build_integrity() {
    let root = repo_root();
    ensure_switch2_nro_built_fresh(&root);
    let repo_files = walk_files(&root, &[".git", "target"]);
    let bad_ext: Vec<_> = repo_files
        .iter()
        .filter(|p| {
            let rel = rel_path(&root, p);
            !rel.starts_with("companion/target/")
                && matches!(p.extension().and_then(|e| e.to_str()), Some("c" | "h" | "S" | "s" | "py"))
        })
        .map(|p| rel_path(&root, p))
        .collect();
    let (xcode, x_out, x_err) = run_cmd(xtask_bin_real(), &["check"], &root, &[], &[]);
    let root_toml = read_str(&root.join("Cargo.toml"));
    let f13 = [
        ("platform_deleted", !root.join("platform").exists(), "platform/ still exists".into()),
        ("test_unpack_c_deleted", !root.join("tests/test_unpack.c").exists(), "tests/test_unpack.c exists".into()),
        ("zero_c_h_S_s_py_repo_wide", bad_ext.is_empty(), format!("{bad_ext:?}")),
        ("xtask_check_passes", xcode == 0, format!("{x_out}\n{x_err}")),
        (
            "workspace_has_new_crates",
            root_toml.contains("kanso-unpack") && root_toml.contains("kanso-vk"),
            "root Cargo.toml missing new crates".into(),
        ),
    ];
    assert_table("F13 Repo Cleanup & xtask check", &f13);

    let build_sh = read_str(&root.join("scripts/build-switch2.sh"));
    let has_make = build_sh.lines().any(|l| {
        let t = l.trim_start();
        !t.starts_with('#') && (t.starts_with("make ") || t == "make")
    });
    let sw_nro_ok = check_built_nro(&root, "build/kanso.nro", b"HOMEBREW", "Kanso");
    let ld_nro_ok = check_built_nro(&root, "build/kanso-loader.nro", b"OUNCEMOD", "Kanso Loader");
    let f14 = [
        (
            "build_sh_no_platform_make",
            !build_sh.contains("platform/switch2") && !has_make,
            "build-switch2.sh still invokes make".into(),
        ),
        (
            "build_sh_links_staticlibs",
            build_sh.contains("libkanso_switch.a") && build_sh.contains("libkanso_loader.a"),
            "build-switch2.sh missing staticlibs".into(),
        ),
        (
            "build_sh_uses_nacptool_elf2nro",
            build_sh.contains("nacptool") && build_sh.contains("elf2nro"),
            "build-switch2.sh missing nacptool/elf2nro".into(),
        ),
        ("kanso_nro_valid", sw_nro_ok.is_ok(), format!("{:?}", sw_nro_ok.err())),
        ("loader_nro_valid", ld_nro_ok.is_ok(), format!("{:?}", ld_nro_ok.err())),
    ];
    assert_table("F14 Switch 2 Docker NRO Pipeline", &f14);

    let (_, rel_diff, _) = run_cmd(
        "git",
        &["-C", root.to_str().expect("utf8"), "diff", "--", ".github/workflows/release.yml"],
        &root,
        &[],
        &[],
    );
    let (nx_code, nx_status, _) =
        run_cmd("git", &["-C", "/Users/nzaljic/repos/me/nxkit", "status", "--porcelain"], &root, &[], &[]);
    let strict_clean = std::env::var("KANSO_E2E_STRICT_GIT_CLEAN").as_deref() == Ok("1");
    let nx_ok = nx_code == 0
        && if strict_clean {
            nx_status.trim().is_empty()
        } else {
            !nx_status.lines().any(|l| {
                l.starts_with("??")
                    || l.starts_with("A ")
                    || l.starts_with(" A")
                    || l.starts_with("D ")
                    || l.starts_with(" D")
            })
        };
    let comp_bad = walk_files(&root.join("companion"), &["target"])
        .into_iter()
        .any(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("c" | "h" | "S" | "s" | "py")));
    let (ccode, c_out, c_err) = run_companion_tests(&root);
    let f15 = [
        ("companion_zero_c_h_S_s_py", !comp_bad, "forbidden files in companion/".into()),
        ("companion_tests_pass", *ccode == 0, format!("{c_out}\n{c_err}")),
        ("release_yml_untouched", rel_diff.trim().is_empty(), rel_diff),
        ("nxkit_integrity", nx_ok, nx_status),
        ("e2e_verify_sh_exists", root.join("scripts/e2e-verify.sh").is_file(), "missing scripts/e2e-verify.sh".into()),
    ];
    assert_table("F15 E2E & Integrity", &f15);
}
