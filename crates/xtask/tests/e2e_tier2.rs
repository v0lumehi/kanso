mod e2e_common;

use e2e_common::{
    collect_non_test_rust, compile_xtask_binary, contains_call_at_ident_boundary, count_lines,
    find_unguarded_newlib_fns, parse_and_validate_nro, read_crate_layer_and_deps, read_str, rel_path, repo_root,
    run_cmd, strip_rust_comments_and_cfg_test, strip_toml_comments, verify_runtime_guards, walk_files, TempDirGuard,
    TempWorkspace, FORBIDDEN_NEWLIB_CALLS, XTASK_ROOT_ENV,
};

fn n_lines(n: usize) -> String {
    (0..n).map(|i| format!("pub fn f_{i}() -> u32 {{ {i} }}\n")).collect()
}

fn run_synth_check(xtask_bin: &std::path::Path, ws: &TempWorkspace) -> (i32, String, String) {
    let root = ws.root.to_str().expect("utf8");
    run_cmd(xtask_bin.to_str().expect("utf8"), &["check"], &ws.root, &[(XTASK_ROOT_ENV, root)], &[])
}

fn build_synthetic_nro(nacp_size: u64, mod0_off: u32, aset_magic: &[u8; 4]) -> Vec<u8> {
    let nro_size = 0x100u32;
    let icon_off = 0x38u64;
    let icon_size = 0x10u64;
    let nacp_off = icon_off + icon_size;
    let total = nro_size as usize + nacp_off as usize + nacp_size as usize;
    let mut buf = vec![0u8; total];
    buf[0x04..0x08].copy_from_slice(&mod0_off.to_le_bytes());
    buf[0x08..0x10].copy_from_slice(b"HOMEBREW");
    buf[0x10..0x14].copy_from_slice(b"NRO0");
    buf[0x18..0x1C].copy_from_slice(&nro_size.to_le_bytes());
    buf[0x20..0x24].copy_from_slice(&0u32.to_le_bytes());
    buf[0x24..0x28].copy_from_slice(&0x40u32.to_le_bytes());
    buf[0x28..0x2C].copy_from_slice(&0x40u32.to_le_bytes());
    buf[0x2C..0x30].copy_from_slice(&0x40u32.to_le_bytes());
    buf[0x30..0x34].copy_from_slice(&0x80u32.to_le_bytes());
    buf[0x34..0x38].copy_from_slice(&0x80u32.to_le_bytes());
    if mod0_off != 0 && (mod0_off as usize + 4) <= buf.len() {
        buf[mod0_off as usize..mod0_off as usize + 4].copy_from_slice(b"MOD0");
    }
    let ab = nro_size as usize;
    buf[ab..ab + 4].copy_from_slice(aset_magic);
    buf[ab + 0x08..ab + 0x10].copy_from_slice(&icon_off.to_le_bytes());
    buf[ab + 0x10..ab + 0x18].copy_from_slice(&icon_size.to_le_bytes());
    buf[ab + 0x18..ab + 0x20].copy_from_slice(&nacp_off.to_le_bytes());
    buf[ab + 0x20..ab + 0x28].copy_from_slice(&nacp_size.to_le_bytes());
    let nb = ab + nacp_off as usize;
    buf[nb..nb + 5].copy_from_slice(b"Kanso");
    buf[nb + 0x200..nb + 0x206].copy_from_slice(b"Author");
    buf[nb + 0x3060..nb + 0x3065].copy_from_slice(b"0.1.1");
    buf
}

#[test]
fn tier2_xtask_check_synthetic_rejections_always_on() {
    let repo = repo_root();
    let bin_guard = TempDirGuard::new("xtask_bin");
    let xtask = compile_xtask_binary(&repo, &bin_guard.path);

    // 1. CLI usage exit code 2
    for args in [&[][..], &["unknown-subcmd"][..]] {
        let ws = TempWorkspace::new("cli");
        let (code, _, stderr) = run_cmd(xtask.to_str().expect("utf8"), args, &ws.root, &[], &[]);
        assert_eq!(code, 2, "expected exit code 2 for {args:?}, stderr: {stderr}");
    }

    // 2. Python rejection & skip-dir boundaries
    let py_cases = [
        ("root_py", "script.py", true),
        ("nested_py", "crates/demo/sub/tool.py", true),
        ("hidden_non_git_py", ".ci/build.py", true),
        ("git_dir_py_allowed", ".git/hooks/pre-commit.py", false),
        ("target_dir_py_allowed", "target/debug/gen.py", false),
    ];
    for (label, rel, should_fail) in py_cases {
        let ws = TempWorkspace::new(label);
        ws.add_file(rel, "print('hi')\n");
        let (code, _, stderr) = run_synth_check(&xtask, &ws);
        assert_eq!(code != 0, should_fail, "py case `{label}`: code={code}, stderr={stderr}");
        if should_fail {
            assert!(stderr.contains("forbidden python file"), "{label}: {stderr}");
        }
    }

    // 3. Line-limit BVA: 600 vs 601 across layers
    let line_cases = [
        ("contract_600_ok", Some("contract"), 600, false, false),
        ("contract_601_fail", Some("contract"), 601, false, true),
        ("domain_nested_601_fail", Some("domain"), 601, true, true),
        ("tooling_601_fail", Some("tooling"), 601, false, true),
        ("runtime_601_ok", Some("runtime"), 601, false, false),
        ("unlayered_601_ok", None, 601, false, false),
    ];
    for (label, layer, lines, nested, should_fail) in line_cases {
        let ws = TempWorkspace::new(label);
        let body = n_lines(lines);
        if nested {
            ws.add_crate("demo", layer, &[], "pub mod sub;\n", &[("src/sub.rs", &body)]);
        } else {
            ws.add_crate("demo", layer, &[], &body, &[]);
        }
        let (code, _, stderr) = run_synth_check(&xtask, &ws);
        assert_eq!(code != 0, should_fail, "line case `{label}`: code={code}, stderr={stderr}");
        if should_fail {
            assert!(stderr.contains("601 lines (> 600)"), "{label}: {stderr}");
        }
    }

    // 4. Panic-ban BVA in contract & domain
    let panic_cases = [
        ("domain_unwrap_fail", Some("domain"), "src/lib.rs", "pub fn f(x: Option<u32>) -> u32 { x.unwrap() }\n", true),
        ("contract_expect_fail", Some("contract"), "src/lib.rs", "pub fn f(x: Option<u32>) -> u32 { x.expect(\"x\") }\n", true),
        ("domain_panic_fail", Some("domain"), "src/lib.rs", "pub fn f() { panic!(\"boom\"); }\n", true),
        ("cfg_test_allowed", Some("domain"), "src/lib.rs", "pub fn f() {}\n#[cfg(test)]\nmod tests { fn t() { Some(1).unwrap(); panic!(\"ok\"); } }\n", false),
        ("tests_rs_allowed", Some("domain"), "src/tests.rs", "pub fn t() { Some(1).expect(\"ok\"); }\n", false),
        ("tests_dir_allowed", Some("domain"), "src/tests/mod.rs", "pub fn t() { panic!(\"ok\"); }\n", false),
        ("comments_allowed", Some("contract"), "src/lib.rs", "// .unwrap()\n/* .expect(\n   panic!()\n*/\npub const S: &str = \"clean\";\n", false),
        ("raw_str_nested_comment_allowed", Some("domain"), "src/lib.rs", "/* /* .unwrap() */ .expect(\"x\") */\npub const R: &str = r#\" panic!(\"ok\"); \"#;\n", false),
        ("cfg_all_test_allowed", Some("domain"), "src/lib.rs", "#[cfg(all(test, not(target_os = \"none\")))]\nmod tests { const C: char = '}'; fn t() { Some(1).unwrap(); } }\npub fn ok() {}\n", false),
        ("raw_ident_unwrap_caught", Some("domain"), "src/lib.rs", "pub fn f() -> u32 { let r#match = Some(1u32); r#match.unwrap() }\n", true),
        ("runtime_unwrap_allowed", Some("runtime"), "src/lib.rs", "pub fn f(x: Option<u32>) -> u32 { x.unwrap() }\n", false),
        ("tooling_panic_allowed", Some("tooling"), "src/lib.rs", "pub fn f() { panic!(\"ok\"); }\n", false),
    ];
    for (label, layer, rel, code_txt, should_fail) in panic_cases {
        let ws = TempWorkspace::new(label);
        if rel == "src/lib.rs" {
            ws.add_crate("demo", layer, &[], code_txt, &[]);
        } else {
            ws.add_crate("demo", layer, &[], "pub fn ok() {}\n", &[(rel, code_txt)]);
        }
        let (code, _, stderr) = run_synth_check(&xtask, &ws);
        assert_eq!(code != 0, should_fail, "panic case `{label}`: code={code}, stderr={stderr}");
    }

    // 5. Layer DAG matrix
    let dag_cases = [
        ("contract_dep_forbidden", "contract", &["c2"][..], true),
        ("domain_dep_contract_ok", "domain", &["c"][..], false),
        ("domain_dep_domain_fail", "domain", &["d2"][..], true),
        ("domain_dep_runtime_fail", "domain", &["r"][..], true),
        ("domain_dep_unlayered_fail", "domain", &["u"][..], true),
        ("runtime_dep_c_d_u_ok", "runtime", &["c", "d2", "u"][..], false),
        ("runtime_dep_runtime_fail", "runtime", &["r"][..], true),
        ("runtime_dep_tooling_fail", "runtime", &["t"][..], true),
        ("tooling_dep_all_ok", "tooling", &["c", "d2", "r", "t2", "u"][..], false),
        ("invalid_layer_name", "bogus", &[][..], true),
    ];
    for (label, subject_layer, deps, should_fail) in dag_cases {
        let ws = TempWorkspace::new(label);
        ws.add_crate("c", Some("contract"), &[], "", &[]);
        ws.add_crate("c2", Some("contract"), &[], "", &[]);
        ws.add_crate("d2", Some("domain"), &[], "", &[]);
        ws.add_crate("r", Some("runtime"), &[], "", &[]);
        ws.add_crate("t", Some("tooling"), &[], "", &[]);
        ws.add_crate("t2", Some("tooling"), &[], "", &[]);
        ws.add_crate("u", None, &[], "", &[]);
        ws.add_crate("subject", Some(subject_layer), deps, "", &[]);
        let (code, _, stderr) = run_synth_check(&xtask, &ws);
        assert_eq!(code != 0, should_fail, "dag case `{label}`: code={code}, stderr={stderr}");
    }
}

#[test]
fn tier2_nro_parser_boundary_and_negative_cases() {
    let valid = build_synthetic_nro(0x4000, 0x80, b"ASET");
    let info = parse_and_validate_nro(&valid).expect("valid synthetic NRO");
    assert_eq!(info.title, "Kanso");
    assert_eq!(info.author, "Author");
    assert_eq!(info.version, "0.1.1");

    // Exact NACP size boundaries
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x3080, 0x80, b"ASET")).is_ok());
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x8000, 0x80, b"ASET")).is_ok());
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x307F, 0x80, b"ASET")).is_err());
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x8001, 0x80, b"ASET")).is_err());

    // Header & bounds corruptions
    assert!(parse_and_validate_nro(&[]).is_err());
    assert!(parse_and_validate_nro(&vec![0u8; 0x7F]).is_err());

    let mut bad_nro = valid.clone();
    bad_nro[0x10..0x14].copy_from_slice(b"NRO1");
    assert!(parse_and_validate_nro(&bad_nro).is_err());

    let mut bad_mod0 = valid.clone();
    bad_mod0[0x80..0x84].copy_from_slice(b"NOPE");
    assert!(parse_and_validate_nro(&bad_mod0).is_err());

    assert!(parse_and_validate_nro(&build_synthetic_nro(0x4000, 0x9999_9999, b"ASET")).is_err());
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x4000, 0x80, b"NOPE")).is_err());

    let mut overlap = valid.clone();
    overlap[0x24..0x28].copy_from_slice(&0x50u32.to_le_bytes());
    assert!(parse_and_validate_nro(&overlap).is_err());

    let mut trunc = valid.clone();
    trunc.truncate(0x110);
    assert!(parse_and_validate_nro(&trunc).is_err());

    // mod0_off == 0 skips MOD0 magic check; mod0_off < 0x80, unaligned, >= nro_size, nacp_off < 0x38, and icon_off < 0x38 fail
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x4000, 0, b"ASET")).is_ok());
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x4000, 0x40, b"ASET")).is_err());
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x4000, 0x7C, b"ASET")).is_err());
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x4000, 0x81, b"ASET")).is_err());
    assert!(parse_and_validate_nro(&build_synthetic_nro(0x4000, 0x104, b"ASET")).is_err());
    let mut bad_nacp_off = valid.clone();
    bad_nacp_off[0x100 + 0x18..0x100 + 0x20].copy_from_slice(&0x30u64.to_le_bytes());
    assert!(parse_and_validate_nro(&bad_nacp_off).is_err());
    let mut bad_icon_off = valid.clone();
    bad_icon_off[0x100 + 0x08..0x100 + 0x10].copy_from_slice(&0x30u64.to_le_bytes());
    assert!(parse_and_validate_nro(&bad_icon_off).is_err());
    let mut zero_icon_sz = valid.clone();
    zero_icon_sz[0x100 + 0x08..0x100 + 0x10].copy_from_slice(&0u64.to_le_bytes());
    zero_icon_sz[0x100 + 0x10..0x100 + 0x18].copy_from_slice(&0u64.to_le_bytes());
    assert!(parse_and_validate_nro(&zero_icon_sz).is_ok());

    let ab = 0x100usize;
    let u32_bva_cases: [(&str, usize, u32); 6] = [
        ("nro_size_lt_0x80", 0x18, 0x7F),
        ("nro_size_gt_len", 0x18, valid.len() as u32 + 1),
        ("text_off_nonzero", 0x20, 4),
        ("text_sz_zero", 0x24, 0),
        ("ro_exceeds_data", 0x2C, 0x41),
        ("data_exceeds_nro_size", 0x34, 0x81),
    ];
    for (label, off, val) in u32_bva_cases {
        let mut buf = valid.clone();
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
        assert!(parse_and_validate_nro(&buf).is_err(), "expected Err for {label}");
    }

    let u64_bva_cases: [(&str, &[(usize, u64)]); 4] = [
        ("icon_overflow", &[(ab + 0x08, u64::MAX), (ab + 0x10, 0x20)]),
        ("icon_oob", &[(ab + 0x08, valid.len() as u64), (ab + 0x10, 0x1000)]),
        ("nacp_overflow", &[(ab + 0x18, u64::MAX - 8)]),
        ("nacp_oob", &[(ab + 0x18, 0x10_0000)]),
    ];
    for (label, patches) in u64_bva_cases {
        let mut buf = valid.clone();
        for &(off, val) in patches {
            buf[off..off + 8].copy_from_slice(&val.to_le_bytes());
        }
        assert!(parse_and_validate_nro(&buf).is_err(), "expected Err for {label}");
    }
}

#[test]
fn tier2_always_on_parser_and_tls_guard_scanner_self_tests() {
    // 1. Char literals, lifetimes, nested comments, and raw strings must not desync brace depth
    let tricky_src = r####"
        const QUOTE: char = '"';
        const ESC_QUOTE: char = '\'';
        const SLASH: char = '\\';
        const LBRACE: char = '{';
        const RBRACE: char = '}';
        const UTF8: char = 'é';
        const RAW1: &str = r#"#[cfg(test)] fn fake() { malloc(1); } "#;
        const RAW2: &str = r###" } "## "} "##; "###;
        const BYTE_RAW: &[u8] = br#" { panic!("inside"); } "#;
        const C_RAW: &core::ffi::CStr = cr#" { panic!("cstr"); } "#;
        pub fn lifetime_ok<'a>(x: &'a str) -> &'a str { /* /* nested */ */ x }
        pub fn raw_ident_ok() -> u32 { let r#match = 7u32; r#match }
        #[cfg(test)]
        fn arr_sig(a: [u8; 4]) -> u32 {
            Some(a[0]).unwrap();
            malloc(4);
            0
        }
        #[cfg(test)]
        mod tests {
            const C1: char = '}';
            const R1: &str = r#" } "#;
            fn t() { Some(1).unwrap(); malloc(1); }
        }
        pub fn real_prod() -> u32 { 42 }
    "####;
    let stripped = strip_rust_comments_and_cfg_test(tricky_src);
    assert!(!stripped.contains("unwrap"), "cfg(test) leaked: {stripped}");
    assert!(!stripped.contains("arr_sig"), "cfg(test) array sig leaked: {stripped}");
    assert!(!stripped.contains("malloc("), "raw/test literal leaked: {stripped}");
    assert!(!stripped.contains("panic!"), "raw string leaked: {stripped}");
    assert!(stripped.contains("r#match"), "raw identifier stripped: {stripped}");
    assert!(stripped.contains("fn lifetime_ok"), "lifetime function stripped: {stripped}");
    assert!(stripped.contains("fn real_prod"), "post-cfg(test) brace desynced: {stripped}");

    // 2. Per-function TLS guard check catches unguarded fn even when sibling fn is guarded
    let mixed_file = r#"
        extern "C" {
            fn malloc(n: usize) -> *mut u8;
            fn vsnprintf(s: *mut u8, n: usize) -> i32;
        }
        pub fn good_guarded() -> [u8; 4] {
            let _g = kanso_shims_tls_enter();
            unsafe { malloc(16); }
            [0; 4]
        }
        pub fn good_with_host_tls() {
            with_host_tls(|| unsafe { malloc(8); });
        }
        pub fn benign_wrapper(p: *mut u8) {
            kanso_linker_free(p);
        }
        pub fn bad_unguarded_malloc() {
            unsafe { malloc(32); }
        }
        pub fn bad_unguarded_realloc(p: *mut u8) {
            unsafe { realloc(p, 64); }
        }
        pub fn bad_unguarded_calloc() {
            unsafe { calloc(1, 16); }
        }
        pub fn bad_unguarded_vsnprintf() {
            unsafe { vsnprintf(core::ptr::null_mut(), 0); }
        }
        pub fn bad_unguarded_fopen() {
            unsafe { fopen(core::ptr::null(), core::ptr::null()); }
        }
        pub fn bad_unguarded_printf() {
            unsafe { printf(core::ptr::null()); }
        }
    "#;
    let clean_mixed = strip_rust_comments_and_cfg_test(mixed_file);
    let violations = find_unguarded_newlib_fns(&clean_mixed);
    assert_eq!(
        violations,
        vec![
            ("bad_unguarded_malloc".to_string(), "malloc("),
            ("bad_unguarded_realloc".to_string(), "realloc("),
            ("bad_unguarded_calloc".to_string(), "calloc("),
            ("bad_unguarded_vsnprintf".to_string(), "vsnprintf("),
            ("bad_unguarded_fopen".to_string(), "fopen("),
            ("bad_unguarded_printf".to_string(), "printf("),
        ]
    );

    // Direct contains_call_at_ident_boundary corner cases
    for (expr, expected) in [
        ("a.free(p)", false),
        ("a . free(p)", false),
        ("..free(p)", true),
        ("libc::free(p)", true),
        ("free (p)", true),
        ("free\n(p)", true),
        ("libc::free::<u8>(p)", true),
        ("kanso_linker_free(p)", false),
        ("free_list(p)", false),
    ] {
        assert_eq!(
            contains_call_at_ident_boundary(expr, "free("),
            expected,
            "contains_call_at_ident_boundary({expr:?})"
        );
    }

    // 3. Nested `fn` / `extern "C" fn` items do not inherit outer guard, and inner guard does not leak outward
    let nested_fn_src = r#"
        pub fn ovk_vk_init() {
            let _g = kanso_shims_tls_enter();
            extern "C" fn debug_cb() {
                unsafe { printf(c"x".as_ptr()); }
            }
        }
        pub fn outer_unguarded() {
            extern "C" fn inner_guarded() {
                let _g = kanso_shims_tls_enter();
                unsafe { malloc(8); }
            }
            unsafe { free(core::ptr::null_mut()); }
        }
    "#;
    let clean_nested = strip_rust_comments_and_cfg_test(nested_fn_src);
    assert_eq!(
        find_unguarded_newlib_fns(&clean_nested),
        vec![("debug_cb".to_string(), "printf("), ("outer_unguarded".to_string(), "free("),]
    );

    // 4. TOML comment stripping ignores commented zstd/libc
    let toml = "# note: uses external zstd via ZstdCodec, no libc\n[package]\nname = \"kanso-unpack\"\n";
    let clean_toml = strip_toml_comments(toml);
    assert!(!clean_toml.contains("zstd") && !clean_toml.contains("libc"));
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier2_xtask_check_post_m6_c_h_s_rejections() {
    let repo = repo_root();
    let bin_guard = TempDirGuard::new("xtask_postm6");
    let xtask = compile_xtask_binary(&repo, &bin_guard.path);

    let cases = [
        ("root_c", "foo.c", true),
        ("crate_c", "crates/demo/src/foo.c", true),
        ("platform_c", "platform/switch2/bar.c", true),
        ("root_h", "foo.h", true),
        ("crate_h", "crates/demo/include/foo.h", true),
        ("root_S", "entry.S", true),
        ("crate_S", "crates/demo/src/entry.S", true),
        ("root_s", "stub.s", true),
        ("crate_s", "crates/demo/src/stub.s", true),
        ("objc_m_allowed", "crates/kanso-preview/src/platform_macos.m", false),
        ("shader_comp_allowed", "crates/kanso-vk/shaders/conv0.comp", false),
        ("git_c_allowed", ".git/tmp.c", false),
        ("target_h_allowed", "target/gen.h", false),
    ];
    for (label, rel, should_fail) in cases {
        let ws = TempWorkspace::new(label);
        ws.add_file(rel, "// fixture\n");
        let (code, _, stderr) = run_synth_check(&xtask, &ws);
        assert_eq!(code != 0, should_fail, "post-M6 ext `{label}`: code={code}, stderr={stderr}");
    }
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier2_domain_crate_boundaries_and_safety_audit() {
    let root = repo_root();
    verify_runtime_guards(&root);

    let strict_crates =
        ["kanso-abi", "kanso-unpack", "kanso-mtp", "kanso-vk", "kanso-nvn", "kanso-svc", "kanso-titles", "xtask"];
    for krate in strict_crates {
        let crate_dir = root.join("crates").join(krate);
        let (layer, _) = read_crate_layer_and_deps(&crate_dir.join("Cargo.toml"));
        let src_dir = crate_dir.join("src");
        let rs_files: Vec<_> = walk_files(&src_dir, &[])
            .into_iter()
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rs"))
            .collect();
        assert!(!rs_files.is_empty(), "{krate} has no .rs files");
        for p in &rs_files {
            let lines = count_lines(p);
            assert!(lines <= 600, "{}: {lines} lines (> 600)", rel_path(&root, p));
        }
        if matches!(layer.as_deref(), Some("contract") | Some("domain")) {
            let prod = collect_non_test_rust(&src_dir);
            for needle in [".unwrap(", ".expect(", "panic!("] {
                assert!(!prod.contains(needle), "{krate} prod code contains `{needle}`");
            }
        }
    }

    // kanso-unpack & kanso-mtp isolation boundaries (strip TOML # comments first)
    let unpack_toml = strip_toml_comments(&read_str(&root.join("crates/kanso-unpack/Cargo.toml")));
    assert!(
        !unpack_toml.contains("zstd") && !unpack_toml.contains("libc"),
        "kanso-unpack Cargo.toml must not depend on C zstd/libc"
    );
    let unpack_prod = collect_non_test_rust(&root.join("crates/kanso-unpack/src"));
    for bad in ["std::fs", "ZSTD_decompress", "ZSTD_createDStream"] {
        assert!(!unpack_prod.contains(bad), "kanso-unpack prod contains `{bad}`");
    }
    let mtp_prod = collect_non_test_rust(&root.join("crates/kanso-mtp/src"));
    for bad in ["std::fs", "std::net", "libc::"] {
        assert!(!mtp_prod.contains(bad), "kanso-mtp prod contains `{bad}`");
    }

    // SVC / game-thread safety in kanso-loader (normalized rel_path + per-fn TLS guard)
    for p in walk_files(&root.join("crates/kanso-loader/src"), &["tests"]) {
        if p.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let rel = rel_path(&root, &p);
        let raw = read_str(&p);
        let clean = strip_rust_comments_and_cfg_test(&raw);
        let is_svc_file = rel.contains("/svc/")
            || rel.ends_with("/svc.rs")
            || rel.contains("kanso_svc")
            || rel.contains("/svc_")
            || clean.contains("fn kanso_svc_dispatch")
            || clean.contains("fn svc_log_large_map_bt");
        if is_svc_file {
            for &bad in FORBIDDEN_NEWLIB_CALLS {
                assert!(
                    !contains_call_at_ident_boundary(&clean, bad),
                    "{rel}: forbidden newlib call `{bad}` in SVC path"
                );
            }
            for bad_alloc in ["alloc::", "Vec::", "String::", "Box::", "format!("] {
                assert!(!clean.contains(bad_alloc), "{rel}: forbidden heap allocation `{bad_alloc}` in SVC path");
            }
        }
        let is_nvn_or_ovk = rel.contains("/ovk/")
            || rel.contains("/nvn/")
            || rel.contains("/ovk_")
            || rel.contains("/nvn_")
            || rel.ends_with("/ovk.rs")
            || rel.ends_with("/nvn.rs")
            || rel.ends_with("/ffi_nvn.rs");
        if is_nvn_or_ovk {
            let unguarded = find_unguarded_newlib_fns(&clean);
            assert!(unguarded.is_empty(), "{rel}: unguarded newlib call(s) in NVN/OVK path: {unguarded:?}");
        }
        if rel.contains("/shims/") || rel.ends_with("/shims.rs") {
            let patched = clean
                .replace("fn sys_shutdown_locked(", "fn __sys_shutdown_locked_def(")
                .replace("sys_shutdown_locked(", "free(");
            let unguarded: Vec<_> = find_unguarded_newlib_fns(&patched)
                .into_iter()
                .filter(|(f, _)| f != "__sys_shutdown_locked_def")
                .collect();
            assert!(unguarded.is_empty(), "{rel}: unguarded newlib/shutdown call(s) in shims path: {unguarded:?}");
        }
    }
    for p in walk_files(&root.join("crates/kanso-svc/src"), &["tests"]) {
        if p.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let rel = rel_path(&root, &p);
        let clean = strip_rust_comments_and_cfg_test(&read_str(&p));
        for &bad in FORBIDDEN_NEWLIB_CALLS {
            assert!(!contains_call_at_ident_boundary(&clean, bad), "{rel}: forbidden newlib call `{bad}` in kanso-svc");
        }
    }

    // kanso-switch usb:ds protocol preservation (MTP server lives in kanso-usbmtp)
    let sw_prod = collect_non_test_rust(&root.join("crates/kanso-switch/src"))
        + &collect_non_test_rust(&root.join("crates/kanso-usbmtp/src"));
    assert!(sw_prod.to_ascii_lowercase().contains("0x057e") && sw_prod.to_ascii_lowercase().contains("0x201d"));
    assert!(
        sw_prod.contains("K_SWITCH2_PLAN") && sw_prod.contains("BufKind::Map") && sw_prod.contains("CmifBufKind::Map"),
        "kanso-switch/kanso-usbmtp prod missing K_SWITCH2_PLAN / BufKind::Map / CmifBufKind::Map"
    );
    assert!(sw_prod.to_ascii_lowercase().contains("probe"));

    // Run domain + runtime + xtask unit tests
    let m_str = root.join("Cargo.toml").to_str().expect("utf8").to_string();
    for (label, args) in [
        (
            "domain crates",
            vec![
                "test",
                "--manifest-path",
                &m_str,
                "-p",
                "kanso-unpack",
                "-p",
                "kanso-mtp",
                "-p",
                "kanso-vk",
                "-p",
                "kanso-nvn",
                "-p",
                "kanso-svc",
                "-p",
                "kanso-titles",
            ],
        ),
        (
            "kanso-switch/kanso-usbmtp/kanso-loader lib",
            vec![
                "test",
                "--manifest-path",
                &m_str,
                "-p",
                "kanso-switch",
                "-p",
                "kanso-usbmtp",
                "-p",
                "kanso-loader",
                "--lib",
            ],
        ),
        ("xtask bins", vec!["test", "--manifest-path", &m_str, "-p", "xtask", "--bins"]),
    ] {
        let (code, stdout, stderr) = run_cmd("cargo", &args, &root, &[], &[]);
        assert_eq!(code, 0, "{label} tests failed:\n{stdout}\n{stderr}");
    }
}
