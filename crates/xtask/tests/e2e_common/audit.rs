use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use super::{
    docker_run, ensure_switch2_nro_built_fresh, ensure_switch2_staticlibs, skip_docker, DOCKER_BUILD_LOCK,
    NRO_BUILD_ONCE,
};

pub const FORBIDDEN_SVC_CALLS: &[&str] = &[
    "malloc",
    "realloc",
    "free",
    "calloc",
    "aligned_alloc",
    "posix_memalign",
    "memalign",
    "valloc",
    "snprintf",
    "vsnprintf",
    "sprintf",
    "fprintf",
    "vprintf",
    "vasprintf",
    "asprintf",
    "puts",
    "strdup",
    "strndup",
    "fopen",
    "printf",
    "__rust_alloc",
    "__rust_alloc_zeroed",
    "__rust_realloc",
    "__rust_dealloc",
];

const FORBIDDEN_RUST_ALLOC_PATTERNS: &[&str] = &[
    "__rust_alloc_zeroed",
    "__rust_alloc_error_handler",
    "__rust_alloc",
    "__rust_realloc",
    "__rust_dealloc",
    "__rdl_alloc_zeroed",
    "__rdl_alloc",
    "__rdl_realloc",
    "__rdl_dealloc",
    "LibcAlloc",
    "RawVec",
    "handle_alloc_error",
];

pub fn match_forbidden_svc_target(target: &str) -> Option<&'static str> {
    if let Some(&bad) = FORBIDDEN_SVC_CALLS.iter().find(|&&b| b == target) {
        return Some(bad);
    }
    FORBIDDEN_RUST_ALLOC_PATTERNS.iter().copied().find(|&pat| target.contains(pat))
}

pub fn audit_switch_and_loader_staticlibs(root: &Path) {
    if skip_docker() {
        eprintln!("KANSO_E2E_SKIP_DOCKER=1: skipping Docker staticlib symbol/objdump audit");
        return;
    }
    ensure_switch2_nro_built_fresh(root);
    let sw = root.join("target/aarch64-unknown-none/release/libkanso_switch.a");
    let ld = root.join("target/aarch64-unknown-none/release/libkanso_loader.a");
    if NRO_BUILD_ONCE.get().is_none() || !sw.is_file() || !ld.is_file() {
        ensure_switch2_staticlibs(root);
    }
    let cmd = concat!(
        "echo '===SW_DEF===' && aarch64-none-elf-nm -g --defined-only -f posix /work/target/aarch64-unknown-none/release/libkanso_switch.a && ",
        "echo '===SW_UNDEF===' && aarch64-none-elf-nm -u /work/target/aarch64-unknown-none/release/libkanso_switch.a | grep ' U ' || true && ",
        "echo '===LD_DEF===' && aarch64-none-elf-nm -g --defined-only -f posix /work/target/aarch64-unknown-none/release/libkanso_loader.a && ",
        "echo '===LD_SYMS===' && aarch64-none-elf-readelf -sW /work/target/aarch64-unknown-none/release/libkanso_loader.a && ",
        "echo '===LD_UNDEF===' && aarch64-none-elf-nm -u /work/target/aarch64-unknown-none/release/libkanso_loader.a | grep ' U ' || true && ",
        "echo '===SW_ELF_DEF===' && if [ -f /work/target/switch2-link/kanso.elf ]; then aarch64-none-elf-nm -g --defined-only -f posix /work/target/switch2-link/kanso.elf; fi && ",
        "echo '===LD_ELF_DEF===' && if [ -f /work/target/switch2-link/kanso-loader.elf ]; then aarch64-none-elf-nm -g --defined-only -f posix /work/target/switch2-link/kanso-loader.elf; fi && ",
        "echo '===LD_ELF_DYN===' && if [ -f /work/target/switch2-link/kanso-loader.elf ]; then aarch64-none-elf-readelf -d /work/target/switch2-link/kanso-loader.elf; fi && ",
        "echo '===LD_OBJDUMP===' && aarch64-none-elf-objdump -dr /work/target/aarch64-unknown-none/release/libkanso_loader.a"
    );
    let (code, stdout, stderr) = {
        let _guard = DOCKER_BUILD_LOCK.lock().expect("lock docker build");
        docker_run(root, true, cmd)
    };
    assert_eq!(code, 0, "docker staticlib audit failed:\n{stderr}");

    let sw_def = section_between(&stdout, "===SW_DEF===", "===SW_UNDEF===");
    let sw_undef = section_between(&stdout, "===SW_UNDEF===", "===LD_DEF===");
    let ld_def = section_between(&stdout, "===LD_DEF===", "===LD_SYMS===");
    let ld_syms = section_between(&stdout, "===LD_SYMS===", "===LD_UNDEF===");
    let ld_undef = section_between(&stdout, "===LD_UNDEF===", "===SW_ELF_DEF===");
    let sw_elf_def = section_between(&stdout, "===SW_ELF_DEF===", "===LD_ELF_DEF===");
    let ld_elf_def = section_between(&stdout, "===LD_ELF_DEF===", "===LD_ELF_DYN===");
    let ld_elf_dyn = section_between(&stdout, "===LD_ELF_DYN===", "===LD_OBJDUMP===");
    let ld_objdump = stdout.split("===LD_OBJDUMP===").nth(1).unwrap_or("");

    for sym in ["main", "userAppExit"] {
        assert!(has_nm_sym(sw_def, sym), "libkanso_switch.a missing `{sym}`");
    }
    for ext in [
        "eglGetDisplay",
        "glCreateProgram",
        "appletMainLoop",
        "usbDsInitialize",
        "usbDsEnable",
        "usbDsSetBinaryObjectStore",
        "usbDsSetUsbDeviceDescriptor",
        "usbDsGetServiceSession",
        "setsysGetSerialNumber",
        "nsListApplicationRecord",
        "lrOpenLocationResolver",
        "fsldrOpenCodeFileSystem",
    ] {
        assert!(has_undef_sym(sw_undef, ext), "libkanso_switch.a missing extern `{ext}`");
    }
    assert!(
        has_undef_sym(sw_undef, "ZSTD_decompress") || has_undef_sym(sw_undef, "ZSTD_createDStream"),
        "libkanso_switch.a missing zstd extern"
    );

    let ld_required = [
        "main",
        "userAppInit",
        "__libnx_initheap",
        "__libnx_exception_handler",
        "diagAbortWithResult",
        "abort",
        "g_ovk_abort_ctx",
        "kanso_own_stacks",
        "kanso_own_used",
        "kanso_nvk_stack",
        "kanso_svc_entry",
        "kanso_svc_stubs",
        "kanso_call_on_big_stack",
        "kanso_svc_dispatch",
        "kanso_shims_tls_enter",
        "kanso_shims_tls_exit",
        "kanso_shims_force_restore_tls",
        "kanso_ouncevk_init",
        "kanso_ouncevk_bootstrap_loader",
        "kanso_ouncevk_shutdown",
        "kanso_ouncevk_get_proc_address",
        "kanso_nvn_vspace_alloc_pool",
        "kanso_nvn_tex_view_offset",
        "kanso_loader_nso_to_nro0_zstd",
        "kanso_linker_link_all",
        "kanso_romfs_open",
        "kanso_spvpack_lookup",
    ];
    for sym in ld_required {
        assert!(has_nm_sym(ld_def, sym), "libkanso_loader.a missing `{sym}`");
    }
    for sym in [
        "kanso_own_stacks",
        "kanso_own_used",
        "kanso_nvk_stack",
        "kanso_svc_entry",
        "kanso_svc_stubs",
        "kanso_svc_dispatch",
        "kanso_call_on_big_stack",
        "abort",
        "g_ovk_abort_ctx",
        "kanso_shims_force_restore_tls",
        "kanso_ouncevk_bootstrap_loader",
        "kanso_ouncevk_shutdown",
        "kanso_nvn_vspace_alloc_pool",
        "kanso_nvn_tex_view_offset",
        "kanso_loader_nso_to_nro0_zstd",
        "kanso_linker_link_all",
        "kanso_romfs_open",
        "kanso_spvpack_lookup",
    ] {
        assert!(has_readelf_global_sym(ld_syms, sym), "libkanso_loader.a readelf missing GLOBAL `{sym}`");
    }
    assert!(
        ld_syms.lines().any(|l| l.contains("kanso_nvn") && l.contains("VSpace")),
        "libkanso_loader.a readelf missing kanso_nvn::VSpace symbols"
    );
    for ext in [
        "vkCreateInstance",
        "vkCreateDevice",
        "vkCreateGraphicsPipelines",
        "vkCreateComputePipelines",
        "vkCmdDispatch",
        "ZSTD_decompress",
        "svcQueryMemory",
        "svcMapPhysicalMemory",
        "svcCreateThread",
        "svcSendSyncRequest",
        "nwindowGetDefault",
        "auduOpenAudioOutManager",
        "malloc",
        "free",
    ] {
        assert!(has_undef_sym(ld_undef, ext), "libkanso_loader.a missing extern `{ext}`");
    }

    assert!(root.join("target/switch2-link/kanso.elf").is_file(), "missing target/switch2-link/kanso.elf");
    for sym in ["main", "userAppExit"] {
        assert!(has_nm_sym(sw_elf_def, sym), "kanso.elf missing linked `{sym}`");
    }
    assert!(
        root.join("target/switch2-link/kanso-loader.elf").is_file(),
        "missing target/switch2-link/kanso-loader.elf"
    );
    for sym in [
        "main",
        "userAppInit",
        "__libnx_initheap",
        "__libnx_exception_handler",
        "diagAbortWithResult",
        "abort",
        "kanso_svc_entry",
        "kanso_ouncevk_get_proc_address",
    ] {
        assert!(has_nm_sym(ld_elf_def, sym), "kanso-loader.elf missing linked `{sym}`");
    }
    for lib in ["libouncevk.so.1", "libounce.so.1"] {
        assert!(has_readelf_needed(ld_elf_dyn, lib), "kanso-loader.elf missing NEEDED `{lib}`");
    }

    if let Err(e) = audit_loader_objdump_svc_calls(ld_objdump) {
        panic!("SVC objdump safety audit failed: {e}");
    }
}

fn section_between<'a>(s: &'a str, start: &str, end: &str) -> &'a str {
    let after = s.split(start).nth(1).unwrap_or("");
    after.split(end).next().unwrap_or(after)
}

fn has_nm_sym(nm_posix: &str, sym: &str) -> bool {
    nm_posix.lines().any(|l| l.split_whitespace().next() == Some(sym))
}

fn has_undef_sym(nm_u: &str, sym: &str) -> bool {
    nm_u.lines().any(|l| {
        let mut it = l.split_whitespace();
        it.next() == Some("U") && it.next() == Some(sym)
    })
}

fn has_readelf_global_sym(readelf_sw: &str, sym: &str) -> bool {
    readelf_sw.lines().any(|l| {
        let cols: Vec<&str> = l.split_whitespace().collect();
        cols.len() >= 8 && cols[4] == "GLOBAL" && cols[6] != "UND" && cols[7] == sym
    })
}

fn has_readelf_needed(readelf_d: &str, lib: &str) -> bool {
    let needle = format!("Shared library: [{lib}]");
    readelf_d.lines().any(|l| l.contains("(NEEDED)") && l.trim_end().ends_with(&needle))
}

fn parse_objdump_header_sym(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    let stripped = trimmed.strip_suffix(">:")?;
    let (addr, sym) = stripped.split_once(" <")?;
    let addr = addr.trim();
    if addr.is_empty() || !addr.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(sym)
}

pub fn parse_objdump_functions(dump: &str) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur_sym: Option<String> = None;
    let mut cur_body = String::new();
    for line in dump.lines() {
        if let Some(sym) = parse_objdump_header_sym(line) {
            if let Some(prev) = cur_sym.take() {
                map.entry(prev).or_default().push(std::mem::take(&mut cur_body));
            }
            cur_sym = Some(sym.to_string());
            cur_body.push_str(line);
            cur_body.push('\n');
        } else if line.starts_with("In archive ")
            || line.starts_with("Disassembly of section ")
            || line.contains(":     file format ")
        {
            if let Some(prev) = cur_sym.take() {
                map.entry(prev).or_default().push(std::mem::take(&mut cur_body));
            }
        } else if cur_sym.is_some() {
            cur_body.push_str(line);
            cur_body.push('\n');
        }
    }
    if let Some(prev) = cur_sym.take() {
        map.entry(prev).or_default().push(cur_body);
    }
    map
}

pub fn extract_objdump_fns_matching<'a>(
    fns: &'a BTreeMap<String, Vec<String>>,
    substr: &str,
) -> Vec<(&'a str, &'a str)> {
    let mut res = Vec::new();
    for (name, bodies) in fns {
        if name.contains(substr) {
            for b in bodies {
                res.push((name.as_str(), b.as_str()));
            }
        }
    }
    res
}

fn normalize_call_target(raw: &str) -> String {
    let s = raw.trim().trim_start_matches('<').trim_end_matches('>');
    let s = s.split('@').next().unwrap_or(s);
    let s = if let Some(pos) = s.find("+0x").or_else(|| s.find("-0x")) { &s[..pos] } else { s };
    for prefix in [".text.unlikely.", ".text.hot.", ".text."] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    s.to_string()
}

fn is_allowed_svc_callee(sym: &str) -> bool {
    matches!(sym, "memset" | "memcpy" | "memmove" | "memcmp") || sym.contains("compiler_builtins")
}

fn norm_aarch64_reg(tok: &str) -> Option<String> {
    let t = tok.trim_matches(|c: char| matches!(c, ',' | '[' | ']' | '!'));
    if t == "lr" {
        return Some("x30".to_string());
    }
    let rest = t.strip_prefix('x').or_else(|| t.strip_prefix('w'))?;
    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(n) = rest.parse::<u8>() {
            if n <= 30 {
                return Some(format!("x{n}"));
            }
        }
    }
    None
}

fn parse_insn_mnemonic_and_regs(line: &str) -> Option<(&str, Option<String>, Option<String>)> {
    let before_sym = line.split('<').next().unwrap_or("");
    let tokens: Vec<&str> = before_sym.split_whitespace().collect();
    let idx = tokens.iter().position(|t| t.ends_with(':'))?;
    let mut i = idx + 1;
    // Skip optional hex machine-code word(s)
    while i < tokens.len() && tokens[i].len() == 8 && tokens[i].bytes().all(|b| b.is_ascii_hexdigit()) {
        i += 1;
    }
    let mnem = *tokens.get(i)?;
    let op1 = tokens.get(i + 1).and_then(|t| norm_aarch64_reg(t));
    let op2 = tokens.get(i + 2).and_then(|t| norm_aarch64_reg(t));
    Some((mnem, op1, op2))
}

fn extract_inline_sym(line: &str) -> Option<String> {
    let (lt, gt) = (line.rfind('<')?, line.rfind('>')?);
    (lt < gt).then(|| normalize_call_target(&line[lt + 1..gt])).filter(|s| !s.is_empty())
}

fn extract_call_targets(body: &str, current_fn: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut reg_syms: BTreeMap<String, String> = BTreeMap::new();
    let mut pending_reg: Option<(String, Option<String>)> = None;

    for line in body.lines() {
        if let Some(idx) = line
            .find("R_AARCH64_CALL26")
            .or_else(|| line.find("R_AARCH64_JUMP26"))
            .or_else(|| line.find("R_AARCH64_CONDBR19"))
            .or_else(|| line.find("R_AARCH64_TSTBR14"))
        {
            pending_reg = None;
            if let Some(tok) = line[idx..].split_whitespace().nth(1) {
                let norm = normalize_call_target(tok);
                if !norm.is_empty() && norm != current_fn {
                    targets.push(norm);
                }
            }
            continue;
        }
        if let Some(idx) = line
            .find("R_AARCH64_ADR_PREL_PG_HI21")
            .or_else(|| line.find("R_AARCH64_ADR_GOT_PAGE"))
            .or_else(|| line.find("R_AARCH64_ADR_PREL_LO21"))
            .or_else(|| line.find("R_AARCH64_ADD_ABS_LO12_NC"))
            .or_else(|| line.find("R_AARCH64_LD64_GOT_LO12_NC"))
            .or_else(|| line.find("R_AARCH64_LDST64_ABS_LO12_NC"))
            .or_else(|| line.find("R_AARCH64_ABS64"))
        {
            if let Some(tok) = line[idx..].split_whitespace().nth(1) {
                let norm = normalize_call_target(tok);
                if !norm.is_empty() {
                    if let Some((reg, _)) = pending_reg.take() {
                        reg_syms.insert(reg, norm.clone());
                    }
                    if norm != current_fn
                        && (match_forbidden_svc_target(&norm).is_some()
                            || norm == "kanso_shims_tls_enter"
                            || norm == "kanso_shims_tls_exit")
                    {
                        targets.push(norm);
                    }
                }
            }
            pending_reg = None;
            continue;
        }
        if let Some((reg, Some(sym))) = pending_reg.take() {
            reg_syms.insert(reg, sym);
        }
        let Some((mnem, op1, op2)) = parse_insn_mnemonic_and_regs(line) else {
            continue;
        };
        if matches!(mnem, "bl" | "b" | "cbz" | "cbnz" | "tbz" | "tbnz") || mnem.starts_with("b.") {
            if let Some(norm) = extract_inline_sym(line) {
                if norm != current_fn {
                    targets.push(norm);
                }
            }
        } else if matches!(mnem, "blr" | "br" | "blraa" | "blrab" | "braa" | "brab") {
            if let Some(reg) = op1 {
                if let Some(sym) = reg_syms.get(&reg) {
                    if sym != current_fn {
                        targets.push(sym.clone());
                    }
                }
            }
        } else if matches!(mnem, "adrp" | "adr") {
            if let Some(dst) = op1 {
                pending_reg = Some((dst, extract_inline_sym(line)));
            }
        } else if matches!(mnem, "add" | "ldr" | "mov") {
            if let Some(dst) = op1 {
                let propagated = op2.as_ref().and_then(|src| reg_syms.get(src).cloned());
                if let Some(sym) = propagated {
                    pending_reg = Some((dst, Some(sym)));
                } else {
                    reg_syms.remove(&dst);
                    pending_reg = Some((dst, None));
                }
            }
        } else if let Some(dst) = op1 {
            reg_syms.remove(&dst);
        }
    }
    if let Some((reg, Some(sym))) = pending_reg {
        reg_syms.insert(reg, sym);
    }
    targets
}

fn audit_callgraph_bfs(
    fns: &BTreeMap<String, Vec<String>>,
    roots: &[String],
    forbid_tls_guard: bool,
) -> Result<(), String> {
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    for root in roots {
        if visited.insert(root.clone()) {
            queue.push_back((root.clone(), 0));
        }
    }
    while let Some((fn_name, depth)) = queue.pop_front() {
        let Some(bodies) = fns.get(&fn_name) else {
            continue;
        };
        for body in bodies {
            for target in extract_call_targets(body, &fn_name) {
                if let Some(bad) = match_forbidden_svc_target(&target) {
                    return Err(format!(
                        "forbidden `{bad}` (target `{target}`) called from `{fn_name}` (callgraph hop {depth})"
                    ));
                }
                if forbid_tls_guard && (target == "kanso_shims_tls_enter" || target == "kanso_shims_tls_exit") {
                    return Err(format!("forbidden `{target}` called from `{fn_name}` (callgraph hop {depth})"));
                }
                if !is_allowed_svc_callee(&target) && fns.contains_key(&target) && visited.insert(target.clone()) {
                    queue.push_back((target, depth + 1));
                }
            }
        }
    }
    Ok(())
}

pub fn audit_loader_objdump_svc_calls(ld_objdump: &str) -> Result<(), String> {
    let fns = parse_objdump_functions(ld_objdump);
    if !fns.contains_key("kanso_svc_dispatch") {
        return Err("objdump missing <kanso_svc_dispatch>:".into());
    }
    let mut roots = vec!["kanso_svc_dispatch".to_string()];
    if let Some(entry_bodies) = fns.get("kanso_svc_entry") {
        let calls_dispatch = entry_bodies
            .iter()
            .any(|b| extract_call_targets(b, "kanso_svc_entry").iter().any(|t| t == "kanso_svc_dispatch"));
        if !calls_dispatch {
            return Err("kanso_svc_entry does not call kanso_svc_dispatch".into());
        }
        if fns.contains_key("kanso_svc_stubs") && !entry_bodies.iter().any(|b| b.contains("kanso_svc_stubs")) {
            return Err("kanso_svc_entry does not reference kanso_svc_stubs".into());
        }
        roots.push("kanso_svc_entry".to_string());
    }
    for (name, _) in extract_objdump_fns_matching(&fns, "svc_log_large_map_bt") {
        roots.push(name.to_string());
    }
    audit_callgraph_bfs(&fns, &roots, false)?;
    if fns.contains_key("abort") {
        audit_callgraph_bfs(&fns, &["abort".to_string()], true)?;
    }
    Ok(())
}
