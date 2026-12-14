mod e2e_common;

use e2e_common::{
    audit_loader_objdump_svc_calls, audit_switch_and_loader_staticlibs, collect_non_test_rust,
    ensure_switch2_nro_built_fresh, parse_and_validate_nro, parse_cargo_test_passed_count, read_crate_layer_and_deps,
    read_str, repo_root, run_cmd, skip_docker, strip_toml_comments, verify_runtime_guards,
};
use std::collections::BTreeMap;
use std::fs;

fn load_workspace_crates(root: &std::path::Path) -> BTreeMap<String, (Option<String>, Vec<String>)> {
    let mut map = BTreeMap::new();
    for entry in fs::read_dir(root.join("crates")).expect("read crates/") {
        let p = entry.expect("dir entry").path();
        let manifest = p.join("Cargo.toml");
        if manifest.is_file() {
            let name = p.file_name().and_then(|s| s.to_str()).expect("utf8").to_string();
            map.insert(name, read_crate_layer_and_deps(&manifest));
        }
    }
    map
}

#[test]
fn tier3_always_on_existing_cross_layer_contracts() {
    let root = repo_root();
    let crates = load_workspace_crates(&root);

    let (abi_layer, abi_deps) = crates.get("kanso-abi").expect("kanso-abi");
    assert_eq!(abi_layer.as_deref(), Some("contract"));
    assert!(abi_deps.is_empty());

    for dom in ["kanso-mtp", "kanso-nvn", "kanso-svc", "kanso-titles"] {
        let (layer, deps) = crates.get(dom).unwrap_or_else(|| panic!("missing {dom}"));
        assert_eq!(layer.as_deref(), Some("domain"), "{dom} layer");
        assert!(deps.iter().any(|d| d == "kanso-abi"), "{dom} -> kanso-abi");
    }

    let (ld_layer, ld_deps) = crates.get("kanso-loader").expect("kanso-loader");
    assert_eq!(ld_layer.as_deref(), Some("runtime"));
    for dep in ["kanso-abi", "kanso-core", "kanso-nvn", "kanso-titles"] {
        assert!(ld_deps.iter().any(|d| d == dep), "kanso-loader missing `{dep}`");
    }

    let (_, sw_deps) = crates.get("kanso-switch").expect("kanso-switch");
    for dep in ["kanso-core", "kanso-gl"] {
        assert!(sw_deps.iter().any(|d| d == dep), "kanso-switch missing `{dep}`");
    }
}

#[test]
fn tier3_always_on_objdump_svc_scanner_self_tests() {
    let clean_dump = "\
0000000000000000 <_RNvCshdrKZ2oEEaI_10kanso_loader20svc_log_large_map_bt>:
   0: d503201f nop
   4: 94000000 bl 0 <kanso_shims_log>
   4: R_AARCH64_CALL26 kanso_shims_log
   8: 94000000 bl 0 <memcpy>
   8: R_AARCH64_CALL26 memcpy

0000000000000000 <kanso_svc_dispatch>:
   0: 94000000 bl 0 <svcQueryMemory>
   0: R_AARCH64_CALL26 svcQueryMemory
   4: 94000000 bl 0 <kanso_shims_force_log>
   4: R_AARCH64_CALL26 kanso_shims_force_log
   8: 94000000 bl 0 <kanso_shims_open_audu_manager>
   8: R_AARCH64_CALL26 kanso_shims_open_audu_manager
   c: 94000000 bl 0 <.text._RNvCshdrKZ2oEEaI_10kanso_loader20svc_log_large_map_bt>
   c: R_AARCH64_CALL26 .text._RNvCshdrKZ2oEEaI_10kanso_loader20svc_log_large_map_bt
";
    assert_eq!(audit_loader_objdump_svc_calls(clean_dump), Ok(()));

    // Mangled svc_log_large_map_bt calling snprintf must be caught
    let mangled_bt_snprintf = "\
0000000000000000 <_RNvCshdrKZ2oEEaI_10probe_svc220svc_log_large_map_bt>:
  28: 94000000 bl 0 <snprintf>
  28: R_AARCH64_CALL26 snprintf

0000000000000000 <kanso_svc_dispatch>:
   c: 94000000 bl 0 <.text._RNvCshdrKZ2oEEaI_10probe_svc220svc_log_large_map_bt>
   c: R_AARCH64_CALL26 .text._RNvCshdrKZ2oEEaI_10probe_svc220svc_log_large_map_bt
";
    let err = audit_loader_objdump_svc_calls(mangled_bt_snprintf).unwrap_err();
    assert!(err.contains("snprintf") && err.contains("svc_log_large_map_bt"), "got: {err}");

    // Uninlined Rust allocator & forbidden newlib calls directly or 2 hops away
    for bad in [
        "__rust_alloc",
        "__rust_alloc_zeroed",
        "__rust_realloc",
        "__rust_dealloc",
        "malloc",
        "calloc",
        "vsnprintf",
        "fopen",
        "printf",
    ] {
        let two_hop = format!(
            "0000000000000000 <kanso_svc_dispatch>:\n\
             \t0: R_AARCH64_CALL26 .text._RNv4hop1\n\
             0000000000000000 <_RNv4hop1>:\n\
             \t0: R_AARCH64_CALL26 _RNv4hop2\n\
             0000000000000000 <_RNv4hop2>:\n\
             \t0: 94000000 bl 0 <{bad}>\n"
        );
        let e = audit_loader_objdump_svc_calls(&two_hop).unwrap_err();
        assert!(e.contains(bad) && e.contains("_RNv4hop2"), "failed to catch `{bad}`: {e}");
    }

    // 3+ hop callgraph (matching Challenger R2 probe_svc3) + cycle must be caught without depth cap
    let three_hop_repro = "\
0000000000000000 <kanso_svc_dispatch>:
   0: 14000000 b 0 <.text._RNvCs7hHp7bixTX2_10probe_svc34hop1>
   0: R_AARCH64_JUMP26 .text._RNvCs7hHp7bixTX2_10probe_svc34hop1

0000000000000000 <_RNvCs7hHp7bixTX2_10probe_svc34hop1>:
   0: 14000000 b 0 <.text._RNvCs7hHp7bixTX2_10probe_svc34hop2>
   0: R_AARCH64_JUMP26 .text._RNvCs7hHp7bixTX2_10probe_svc34hop2

0000000000000000 <_RNvCs7hHp7bixTX2_10probe_svc34hop2>:
   0: 94000000 bl 0 <svcQueryMemory>
   0: R_AARCH64_CALL26 svcQueryMemory
   4: 94000000 bl 0 <.text._RNvCs7hHp7bixTX2_10probe_svc34hop1>
   4: R_AARCH64_CALL26 .text._RNvCs7hHp7bixTX2_10probe_svc34hop1
   8: 94000000 bl 0 <.text._RNvCs7hHp7bixTX2_10probe_svc38hop3_bad>
   8: R_AARCH64_CALL26 .text._RNvCs7hHp7bixTX2_10probe_svc38hop3_bad

0000000000000000 <_RNvCs7hHp7bixTX2_10probe_svc38hop3_bad>:
   0: 14000000 b 0 <snprintf>
   0: R_AARCH64_JUMP26 snprintf
";
    let err3 = audit_loader_objdump_svc_calls(three_hop_repro).unwrap_err();
    assert!(
        err3.contains("snprintf") && err3.contains("hop3_bad") && err3.contains("hop 3"),
        "failed to catch 3-hop snprintf: {err3}"
    );

    // Missing kanso_svc_dispatch must fail loudly
    assert!(audit_loader_objdump_svc_calls("0000000000000000 <other>:\n  0: nop\n").is_err());

    // v0-mangled Rust allocator & expanded forbidden libc/stdio calls must be caught
    for (bad, expect_substr) in [
        ("_RNvCs5WqGp7zLRnA_7___rustc12___rust_alloc", "___rust_alloc"),
        ("_RNvCs5WqGp7zLRnA_7___rustc14___rust_dealloc", "___rust_dealloc"),
        ("_RNvXNtC_10LibcAlloc5alloc", "LibcAlloc"),
        ("_RNvNtNt4core5alloc6RawVec8grow_one", "RawVec"),
        ("_RNvNt4core5alloc18handle_alloc_error", "handle_alloc_error"),
        ("aligned_alloc", "aligned_alloc"),
        ("puts", "puts"),
    ] {
        let dump = format!(
            "0000000000000000 <kanso_svc_dispatch>:\n\
             \t0: R_AARCH64_CALL26 .text._RNv4hop1\n\
             0000000000000000 <_RNv4hop1>:\n\
             \t0: 94000000 bl 0 <{bad}>\n"
        );
        let e = audit_loader_objdump_svc_calls(&dump).unwrap_err();
        assert!(e.contains(expect_substr), "failed to catch `{bad}`: {e}");
    }

    // kanso_shims_log body must be traversed (not skipped by is_allowed_svc_callee)
    let log_calls_snprintf = "\
0000000000000000 <kanso_svc_dispatch>:
   0: 94000000 bl 0 <kanso_shims_log>
   0: R_AARCH64_CALL26 kanso_shims_log

0000000000000000 <kanso_shims_log>:
   4: 94000000 bl 0 <snprintf>
   4: R_AARCH64_CALL26 snprintf
";
    let err_log = audit_loader_objdump_svc_calls(log_calls_snprintf).unwrap_err();
    assert!(err_log.contains("snprintf") && err_log.contains("kanso_shims_log"), "got: {err_log}");

    // kanso_svc_entry -> kanso_svc_dispatch + kanso_svc_stubs positive & negative edge coverage
    let entry_clean = "\
0000000000000000 <kanso_svc_entry>:
   b8: 94000000 bl 0 <kanso_svc_entry>
   b8: R_AARCH64_CALL26 kanso_svc_dispatch
   1c0: 90000011 adrp x17, 220 <kanso_svc_stubs>
   1c0: R_AARCH64_ADR_PREL_PG_HI21 kanso_svc_stubs

0000000000000220 <kanso_svc_stubs>:
   220: d4000001 svc #0x0

0000000000000000 <kanso_svc_dispatch>:
   0: 94000000 bl 0 <svcQueryMemory>
   0: R_AARCH64_CALL26 svcQueryMemory
";
    assert_eq!(audit_loader_objdump_svc_calls(entry_clean), Ok(()));

    let entry_missing_dispatch = "\
0000000000000000 <kanso_svc_entry>:
   0: d65f03c0 ret

0000000000000000 <kanso_svc_dispatch>:
   0: d65f03c0 ret
";
    assert!(audit_loader_objdump_svc_calls(entry_missing_dispatch).is_err());

    // Conditional cross-function branch (`b.ne`) + `:     file format ` archive boundary
    let cond_branch_bad = "\
foo.o:     file format elf64-littleaarch64
0000000000000000 <kanso_svc_dispatch>:
   0: 54000001 b.ne 0 <cond_tail>

0000000000000000 <cond_tail>:
   0: 94000000 bl 0 <aligned_alloc>
";
    let err_cond = audit_loader_objdump_svc_calls(cond_branch_bad).unwrap_err();
    assert!(err_cond.contains("aligned_alloc") && err_cond.contains("cond_tail"), "got: {err_cond}");

    // abort() must be allocation-free and must NOT call kanso_shims_tls_enter
    let abort_clean = "\
0000000000000000 <kanso_svc_dispatch>:
   0: d65f03c0 ret

0000000000000000 <abort>:
   0: 94000000 bl 0 <kanso_shims_force_log>
   4: 94000000 bl 0 <svcExitProcess>

0000000000000000 <kanso_shims_force_log>:
   0: 94000000 bl 0 <memcpy>
";
    assert_eq!(audit_loader_objdump_svc_calls(abort_clean), Ok(()));

    let abort_tls_bad = "\
0000000000000000 <kanso_svc_dispatch>:
   0: d65f03c0 ret

0000000000000000 <abort>:
   0: 94000000 bl 0 <kanso_shims_tls_enter>
";
    let err_abort = audit_loader_objdump_svc_calls(abort_tls_bad).unwrap_err();
    assert!(err_abort.contains("kanso_shims_tls_enter") && err_abort.contains("abort"), "got: {err_abort}");

    // Legacy 2-underscore __rust_alloc, internal <svcHelper>, R_AARCH64_{CONDBR19,TSTBR14}, cbz/tbnz
    let legacy_and_branch_cases = [
        (
            "legacy_rust_alloc",
            "0000000000000000 <kanso_svc_dispatch>:\n  0: 94000000 bl 0 <_ZN4core5alloc12__rust_alloc17h1234E>\n",
            "__rust_alloc",
        ),
        (
            "internal_svc_helper",
            "0000000000000000 <kanso_svc_dispatch>:\n  0: 94000000 bl 0 <svcHelper>\n0000000000000000 <svcHelper>:\n  0: 94000000 bl 0 <malloc>\n",
            "malloc",
        ),
        (
            "reloc_condbr19",
            "0000000000000000 <kanso_svc_dispatch>:\n  0: R_AARCH64_CONDBR19 cond19_bad\n0000000000000000 <cond19_bad>:\n  0: 94000000 bl 0 <malloc>\n",
            "malloc",
        ),
        (
            "reloc_tstbr14",
            "0000000000000000 <kanso_svc_dispatch>:\n  0: R_AARCH64_TSTBR14 tst14_bad\n0000000000000000 <tst14_bad>:\n  0: 94000000 bl 0 <free>\n",
            "free",
        ),
        (
            "cbz_cross_fn",
            "0000000000000000 <kanso_svc_dispatch>:\n  0: b4000000 cbz x0, 0 <cbz_bad>\n0000000000000000 <cbz_bad>:\n  0: 94000000 bl 0 <snprintf>\n",
            "snprintf",
        ),
        (
            "tbnz_cross_fn",
            "0000000000000000 <kanso_svc_dispatch>:\n  0: 37000000 tbnz w0, #0, 0 <tbnz_bad>\n0000000000000000 <tbnz_bad>:\n  0: 94000000 bl 0 <calloc>\n",
            "calloc",
        ),
    ];
    for (label, dump, expect) in legacy_and_branch_cases {
        let e = audit_loader_objdump_svc_calls(dump).unwrap_err();
        assert!(e.contains(expect), "{label}: expected `{expect}`, got: {e}");
    }

    // Indirect calls via adrp/adr + add/ldr/mov + blr/br must be caught, while benign .rodata adrp passes
    let indirect_cases = [
        (
            "adrp_add_blr_malloc",
            "0000000000000000 <kanso_svc_dispatch>:\n\
               0: 90000008 adrp x8, 0 <kanso_svc_dispatch>\n\
               0: R_AARCH64_ADR_PREL_PG_HI21 malloc\n\
               4: 91000108 add x8, x8, #0x0\n\
               4: R_AARCH64_ADD_ABS_LO12_NC malloc\n\
               8: d63f0100 blr x8\n",
            "malloc",
        ),
        (
            "adrp_got_mov_blr_rust_alloc",
            "0000000000000000 <kanso_svc_dispatch>:\n\
               0: 90000009 adrp x9, 0 <kanso_svc_dispatch>\n\
               0: R_AARCH64_ADR_GOT_PAGE __rust_alloc\n\
               4: f9400129 ldr x9, [x9]\n\
               4: R_AARCH64_LD64_GOT_LO12_NC __rust_alloc\n\
               8: aa0903e8 mov x8, x9\n\
               c: d63f0100 blr x8\n",
            "__rust_alloc",
        ),
        (
            "adr_inline_br_snprintf",
            "0000000000000000 <kanso_svc_dispatch>:\n\
               0: 10000008 adr x8, 1000 <snprintf>\n\
               4: d61f0100 br x8\n",
            "snprintf",
        ),
    ];
    for (label, dump, expect) in indirect_cases {
        let e = audit_loader_objdump_svc_calls(dump).unwrap_err();
        assert!(e.contains(expect), "{label}: expected `{expect}`, got: {e}");
    }

    let benign_rodata_adrp = "\
0000000000000000 <kanso_svc_dispatch>:
   0: 90000000 adrp x0, 0 <.rodata>
   0: R_AARCH64_ADR_PREL_PG_HI21 .rodata
   4: 91000000 add x0, x0, #0x10
   4: R_AARCH64_ADD_ABS_LO12_NC .rodata
   8: 94000000 bl 0 <kanso_shims_log>
   8: R_AARCH64_CALL26 kanso_shims_log
";
    assert_eq!(audit_loader_objdump_svc_calls(benign_rodata_adrp), Ok(()));
}

fn extract_toml_array(toml: &str, key: &str) -> String {
    let clean = strip_toml_comments(toml);
    let pat = format!("{key} = [");
    let Some(start) = clean.find(&pat) else {
        panic!("Cargo.toml missing `{pat}`");
    };
    let rest = &clean[start + pat.len()..];
    let end = rest.find(']').expect("unterminated TOML array");
    rest[..end].to_string()
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier3_pairwise_workspace_dependency_wiring() {
    let root = repo_root();
    let crates = load_workspace_crates(&root);

    let (abi_layer, abi_deps) = crates.get("kanso-abi").expect("kanso-abi");
    assert_eq!(abi_layer.as_deref(), Some("contract"), "kanso-abi must be contract layer");
    assert!(abi_deps.is_empty(), "kanso-abi must have no workspace deps");

    let (xtask_layer, _) = crates.get("xtask").expect("xtask");
    assert_eq!(xtask_layer.as_deref(), Some("tooling"), "xtask must be tooling layer");

    for dom in ["kanso-unpack", "kanso-mtp", "kanso-vk", "kanso-nvn", "kanso-svc", "kanso-titles"] {
        let (layer, deps) = crates.get(dom).unwrap_or_else(|| panic!("missing {dom}"));
        assert_eq!(layer.as_deref(), Some("domain"), "{dom} must be domain layer");
        for dep in deps {
            if let Some((dep_layer, _)) = crates.get(dep) {
                assert_eq!(dep_layer.as_deref(), Some("contract"), "{dom} depends on non-contract `{dep}`");
            }
        }
    }

    let (sw_layer, sw_deps) = crates.get("kanso-switch").expect("kanso-switch");
    assert_eq!(sw_layer.as_deref(), Some("runtime"), "kanso-switch must have layer=runtime");
    for expected in ["kanso-unpack", "kanso-mtp", "kanso-core", "kanso-gl"] {
        assert!(sw_deps.iter().any(|d| d == expected), "kanso-switch missing dep `{expected}`");
    }

    let (ld_layer, ld_deps) = crates.get("kanso-loader").expect("kanso-loader");
    assert_eq!(ld_layer.as_deref(), Some("runtime"), "kanso-loader must be runtime layer");
    for expected in ["kanso-vk", "kanso-nvn", "kanso-svc", "kanso-titles", "kanso-abi", "kanso-core"] {
        assert!(ld_deps.iter().any(|d| d == expected), "kanso-loader missing dep `{expected}`");
    }

    let root_toml = read_str(&root.join("Cargo.toml"));
    let members = extract_toml_array(&root_toml, "members");
    let default_members = extract_toml_array(&root_toml, "default-members");
    let all_13 = [
        "crates/kanso-abi",
        "crates/kanso-core",
        "crates/kanso-gl",
        "crates/kanso-loader",
        "crates/kanso-mtp",
        "crates/kanso-nvn",
        "crates/kanso-svc",
        "crates/kanso-switch",
        "crates/kanso-preview",
        "crates/kanso-titles",
        "crates/kanso-unpack",
        "crates/kanso-vk",
        "crates/xtask",
    ];
    for member in all_13 {
        let quoted = format!("\"{member}\"");
        assert!(members.contains(&quoted), "root Cargo.toml members missing `{member}`");
        if member == "crates/kanso-switch" {
            assert!(!default_members.contains(&quoted), "root Cargo.toml default-members must exclude `{member}`");
        } else {
            assert!(default_members.contains(&quoted), "root Cargo.toml default-members missing `{member}`");
        }
    }
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier3_staticlib_symbols_linkage_and_disasm() {
    let root = repo_root();
    audit_switch_and_loader_staticlibs(&root);
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier3_nro_binary_and_runtime_guard_crosscheck() {
    let root = repo_root();
    verify_runtime_guards(&root);
    ensure_switch2_nro_built_fresh(&root);

    if !skip_docker() || root.join("build/kanso.nro").is_file() {
        let sw_nro = parse_and_validate_nro(&fs::read(root.join("build/kanso.nro")).expect("read build/kanso.nro"))
            .expect("validate build/kanso.nro");
        assert_eq!(&sw_nro.tag, b"HOMEBREW");
        assert_ne!(sw_nro.mod0_off, 0, "kanso.nro missing MOD0");
        assert_eq!(sw_nro.nacp_size, 0x4000, "kanso.nro NACP size");
        assert_eq!(sw_nro.title, "Kanso");
        assert_eq!(sw_nro.author, "Kanso Contributors");
        assert_eq!(sw_nro.version, "0.2.17");
        assert!(sw_nro.icon_size > 0);
    }

    if !skip_docker() || root.join("build/kanso-loader.nro").is_file() {
        let ld_nro = parse_and_validate_nro(
            &fs::read(root.join("build/kanso-loader.nro")).expect("read build/kanso-loader.nro"),
        )
        .expect("validate build/kanso-loader.nro");
        assert_eq!(&ld_nro.tag, b"OUNCEMOD");
        assert_ne!(ld_nro.mod0_off, 0, "kanso-loader.nro missing MOD0");
        assert_eq!(ld_nro.nacp_size, 0x4000, "kanso-loader.nro NACP size");
        assert!(ld_nro.bss_size >= (3 << 20), "kanso-loader.nro .bss too small: {:#x}", ld_nro.bss_size);
        assert_eq!(ld_nro.title, "Kanso Loader");
        assert_eq!(ld_nro.author, "Kanso Contributors");
        assert_eq!(ld_nro.version, "0.2.17");
        assert!(ld_nro.icon_size > 0);
    }

    // Pairwise runtime <-> domain <-> FFI integration & Octopath UE 4.18 parity checks (non-test production code)
    let ld_prod = collect_non_test_rust(&root.join("crates/kanso-loader/src"));
    for tok in [
        "global_asm!",
        "kanso_svc_entry",
        "kanso_svc_stubs",
        "kanso_call_on_big_stack",
        "kanso_own_stacks",
        "kanso_nvk_stack",
        "svc_log_large_map_bt",
        "kanso_titles::resolve_profile",
        "kanso_vk::shaders::",
        "with_global_vspace",
        "tex_view_offset",
        "tex_calc_layout",
        "fill_state_procs",
        "FixedSessionTable",
        "StoodTable",
        "PreselectedState",
        "ModuleRegistry",
        "SvcWatchdogCounters",
        "NvnBufferInline",
        "OVK_BUF_MAGIC",
        "select_3d_rt_view_type",
        "plan_3d_slice_draws",
        "VkImageViewUsageCreateInfo",
        "vk_storage_ok",
        "VK_SHADER_STAGE_COMPUTE_BIT",
        "vkCmdDispatch",
        "compute_viewport",
        "compute_front_face",
        "align_cmd_block_4_to_8",
        "g_ovk_abort_ctx",
        "fn abort(",
    ] {
        assert!(ld_prod.contains(tok), "kanso-loader prod code missing `{tok}`");
    }

    // usb:ds transport + MTP server live in kanso-usbmtp (linked into kanso-switch).
    let sw_prod = collect_non_test_rust(&root.join("crates/kanso-switch/src"))
        + &collect_non_test_rust(&root.join("crates/kanso-usbmtp/src"));
    for tok in [
        "UnpackFs",
        "ZstdCodec",
        "run_unpack",
        "kanso_unpack",
        "MtpFs",
        "MtpTransport",
        "MtpResponder",
        "kanso_mtp",
        "K_SWITCH2_PLAN",
        "cmd: 6",
        "BufKind::Map",
        "full: true",
        "super_: true",
        "probe",
    ] {
        assert!(sw_prod.contains(tok), "kanso-switch/kanso-usbmtp prod code missing `{tok}`");
    }
    assert!(sw_prod.to_ascii_lowercase().contains("0x057e") && sw_prod.to_ascii_lowercase().contains("0x201d"));
    let usb_mod_raw = read_str(&root.join("crates/kanso-usbmtp/src/usb_ds/mod.rs"));
    assert!(usb_mod_raw.contains("Nintendo Switch 2") && usb_mod_raw.contains("MTP"));
}

#[test]
#[ignore = "post-M6 E2E suite"]
fn tier3_pairwise_host_runtime_cross_crate_tests() {
    let root = repo_root();
    let manifest = root.join("Cargo.toml");
    let m_str = manifest.to_str().expect("utf8");
    for pkg in ["kanso-loader", "kanso-switch", "kanso-usbmtp"] {
        let (code, stdout, stderr) =
            run_cmd("cargo", &["test", "--manifest-path", m_str, "--offline", "-p", pkg, "--lib"], &root, &[], &[]);
        assert_eq!(code, 0, "cargo test -p {pkg} --lib failed:\n{stdout}\n{stderr}");
        let passed = parse_cargo_test_passed_count(&stdout);
        assert!(passed > 0, "expected > 0 passed tests for {pkg}, got 0:\n{stdout}");
    }
}
