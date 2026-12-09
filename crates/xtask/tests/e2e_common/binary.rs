use std::path::Path;
use std::sync::{Mutex, OnceLock};

use super::{read_str, run_cmd, skip_docker, strip_rust_comments_and_cfg_test};

pub static DOCKER_BUILD_LOCK: Mutex<()> = Mutex::new(());
pub(super) static STATICLIB_BUILD_ONCE: OnceLock<()> = OnceLock::new();
pub(super) static NRO_BUILD_ONCE: OnceLock<()> = OnceLock::new();

pub struct NroInfo {
    pub tag: [u8; 8],
    pub mod0_off: u32,
    pub nro_size: u32,
    pub bss_size: u32,
    pub title: String,
    pub author: String,
    pub version: String,
    pub icon_size: u64,
    pub nacp_size: u64,
}

fn rd32(b: &[u8], off: usize) -> Result<u32, String> {
    let s = b.get(off..off + 4).ok_or_else(|| format!("oob u32 at {off:#x}"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rd64(b: &[u8], off: usize) -> Result<u64, String> {
    let s = b.get(off..off + 8).ok_or_else(|| format!("oob u64 at {off:#x}"))?;
    Ok(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn cstr_field(b: &[u8], off: usize, len: usize) -> String {
    let slice = b.get(off..off + len).unwrap_or(&[]);
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

pub fn parse_and_validate_nro(data: &[u8]) -> Result<NroInfo, String> {
    if data.len() < 0x80 {
        return Err(format!("NRO too small: {} bytes", data.len()));
    }
    if &data[0x10..0x14] != b"NRO0" {
        return Err(format!("bad NRO0 magic: {:?}", &data[0x10..0x14]));
    }
    let mod0_off_u32 = rd32(data, 0x04)?;
    let mut tag = [0u8; 8];
    tag.copy_from_slice(&data[0x08..0x10]);
    let nro_size = rd32(data, 0x18)?;
    if (nro_size as usize) < 0x80 || (nro_size as usize) > data.len() {
        return Err(format!("invalid nro_size {nro_size:#x} vs len {:#x}", data.len()));
    }
    let mod0_off = mod0_off_u32 as usize;
    if mod0_off != 0 {
        if mod0_off < 0x80 || mod0_off % 4 != 0 || mod0_off >= nro_size as usize {
            return Err(format!("invalid MOD0 offset {mod0_off:#x} (nro_size {nro_size:#x})"));
        }
        let mod0_end = mod0_off.checked_add(4).ok_or("MOD0 offset overflow")?;
        let magic = data.get(mod0_off..mod0_end).ok_or_else(|| format!("MOD0 offset {mod0_off:#x} OOB"))?;
        if magic != b"MOD0" {
            return Err(format!("bad MOD0 magic at {mod0_off:#x}"));
        }
    }
    let (text_off, text_sz) = (rd32(data, 0x20)?, rd32(data, 0x24)?);
    let (ro_off, ro_sz) = (rd32(data, 0x28)?, rd32(data, 0x2C)?);
    let (data_off, data_sz) = (rd32(data, 0x30)?, rd32(data, 0x34)?);
    let bss_size = rd32(data, 0x38)?;
    if text_off != 0 || text_sz == 0 || text_off.saturating_add(text_sz) > ro_off {
        return Err("invalid .text/.ro layout".into());
    }
    if ro_off.saturating_add(ro_sz) > data_off || data_off.saturating_add(data_sz) > nro_size {
        return Err("invalid .ro/.data layout".into());
    }
    let aset_base = nro_size as usize;
    let aset_end = aset_base.checked_add(0x38).ok_or("ASET offset overflow")?;
    let aset = data.get(aset_base..aset_end).ok_or("missing ASET header")?;
    if &aset[0..4] != b"ASET" {
        return Err(format!("bad ASET magic: {:?}", &aset[0..4]));
    }
    let (icon_off, icon_size) = (rd64(aset, 0x08)?, rd64(aset, 0x10)?);
    let (nacp_off, nacp_size) = (rd64(aset, 0x18)?, rd64(aset, 0x20)?);
    if icon_size > 0 {
        if icon_off < 0x38 {
            return Err(format!("invalid ASET icon offset {icon_off:#x} (< 0x38)"));
        }
        let icon_end = (aset_base as u64)
            .checked_add(icon_off)
            .and_then(|v| v.checked_add(icon_size))
            .ok_or("ASET icon offset/size overflow")?;
        if icon_end > data.len() as u64 {
            return Err("ASET icon exceeds file size".into());
        }
    }
    if !(0x3080..=0x8000).contains(&nacp_size) {
        return Err(format!("invalid NACP size {nacp_size:#x}"));
    }
    if nacp_off < 0x38 {
        return Err(format!("invalid NACP offset {nacp_off:#x} (< 0x38)"));
    }
    let nacp_off_usize = usize::try_from(nacp_off).map_err(|_| "nacp_off overflow".to_string())?;
    let nacp_size_usize = usize::try_from(nacp_size).map_err(|_| "nacp_size overflow".to_string())?;
    let nacp_start = aset_base.checked_add(nacp_off_usize).ok_or("nacp_off overflow")?;
    let nacp_end = nacp_start.checked_add(nacp_size_usize).ok_or("nacp_size overflow")?;
    let nacp = data.get(nacp_start..nacp_end).ok_or("ASET NACP exceeds file size")?;
    Ok(NroInfo {
        tag,
        mod0_off: mod0_off_u32,
        nro_size,
        bss_size,
        title: cstr_field(nacp, 0x0000, 0x200),
        author: cstr_field(nacp, 0x0200, 0x100),
        version: cstr_field(nacp, 0x3060, 0x10),
        icon_size,
        nacp_size,
    })
}

pub fn verify_runtime_guards(root: &Path) {
    let vspace = read_str(&root.join("crates/kanso-nvn/src/vspace.rs"));
    let vspace_clean = strip_rust_comments_and_cfg_test(&vspace);
    for tok in [
        "VSPACE_VA_START",
        "0x80_0000_0000",
        "VSPACE_VA_END",
        "0xFC_0000_0000",
        "MAX_POOLS: usize = 1024",
        "MAX_VMAPS: usize = 8192",
        "[PoolRegion; MAX_POOLS]",
        "[VMapEntry; MAX_VMAPS]",
    ] {
        assert!(vspace.contains(tok), "vspace.rs missing `{tok}`");
    }
    for forbidden in ["alloc::", "Vec::", "Box::", "malloc(", "realloc(", "free("] {
        assert!(!vspace_clean.contains(forbidden), "vspace.rs must remain allocation-free (found `{forbidden}`)");
    }
    // The libnx ThreadVars magic moved to `kanso-svc` with the thread tags.
    let thread_tags = read_str(&root.join("crates/kanso-svc/src/thread_tags.rs"));
    assert!(
        thread_tags.contains("THREADVARS_MAGIC: u32 = 0x2154_5624"),
        "kanso-svc/src/thread_tags.rs missing the ThreadVars magic 0x2154_5624"
    );
    let loader_lib = read_str(&root.join("crates/kanso-loader/src/lib.rs"));
    for tok in [
        "tpidrro_el0",
        "0x1E0",
        "kanso_shims_tls_enter",
        "kanso_shims_tls_exit",
        "KansoTlsGuard",
        "LibcAlloc",
        "with_host_tls",
    ] {
        assert!(loader_lib.contains(tok), "kanso-loader/src/lib.rs missing TLS guard token `{tok}`");
    }
}

pub fn has_host_aarch64_target(root: &Path) -> bool {
    let (code, sysroot, _) = run_cmd("rustc", &["--print", "sysroot"], root, &[], &[]);
    code == 0 && Path::new(sysroot.trim()).join("lib/rustlib/aarch64-unknown-none").is_dir()
}

pub fn docker_run(root: &Path, read_only: bool, shell_cmd: &str) -> (i32, String, String) {
    let mount = if read_only { format!("{}:/work:ro", root.display()) } else { format!("{}:/work", root.display()) };
    let wrapped = format!("export PATH=\"/opt/devkitpro/devkitA64/bin:$PATH\"; {shell_cmd}");
    run_cmd(
        "docker",
        &[
            "run",
            "--rm",
            "-v",
            &mount,
            "-v",
            "kanso-cargo-registry:/usr/local/cargo/registry",
            "-v",
            "kanso-cargo-git:/usr/local/cargo/git",
            "-w",
            "/work",
            "kanso-switch2-builder:latest",
            "sh",
            "-lc",
            &wrapped,
        ],
        root,
        &[],
        &[],
    )
}

pub fn ensure_switch2_staticlibs(root: &Path) {
    if skip_docker() {
        eprintln!("KANSO_E2E_SKIP_DOCKER=1: skipping Switch 2 staticlib rebuild");
        return;
    }
    STATICLIB_BUILD_ONCE.get_or_init(|| {
        let _guard = DOCKER_BUILD_LOCK.lock().expect("lock docker build");
        let (code, stdout, stderr) = if has_host_aarch64_target(root) {
            run_cmd(
                "cargo",
                &[
                    "build", "--manifest-path", root.join("Cargo.toml").to_str().expect("utf8"),
                    "--release", "-p", "kanso-switch", "-p", "kanso-loader", "--target", "aarch64-unknown-none",
                ],
                root,
                &[("RUSTFLAGS", "-C target-cpu=cortex-a78c -C relocation-model=pic")],
                &[],
            )
        } else {
            docker_run(
                root, false,
                "RUSTFLAGS='-C target-cpu=cortex-a78c -C relocation-model=pic' cargo build --manifest-path /work/Cargo.toml --release -p kanso-switch -p kanso-loader --target aarch64-unknown-none",
            )
        };
        assert_eq!(code, 0, "switch2 staticlib build failed:\n{stdout}\n{stderr}");
        let sw = root.join("target/aarch64-unknown-none/release/libkanso_switch.a");
        let ld = root.join("target/aarch64-unknown-none/release/libkanso_loader.a");
        assert!(sw.is_file() && ld.is_file(), "staticlibs missing after build");
    });
}

pub fn ensure_switch2_nro_built_fresh(root: &Path) {
    if skip_docker() {
        eprintln!("KANSO_E2E_SKIP_DOCKER=1: skipping scripts/build-switch2.sh");
        return;
    }
    NRO_BUILD_ONCE.get_or_init(|| {
        let _guard = DOCKER_BUILD_LOCK.lock().expect("lock docker build");
        let script = root.join("scripts/build-switch2.sh");
        let (code, stdout, stderr) = run_cmd("bash", &[script.to_str().expect("utf8")], root, &[], &[]);
        assert_eq!(code, 0, "scripts/build-switch2.sh failed:\n{stdout}\n{stderr}");
    });
}

/// Each check of a feature table must pass; a table has at least five checks.
pub fn assert_table(feature: &str, checks: &[(&str, bool, String)]) {
    assert!(checks.len() >= 5, "{feature}: expected >= 5 checks, got {}", checks.len());
    for (label, ok, detail) in checks {
        assert!(*ok, "[{feature}] check `{label}` failed: {detail}");
    }
}

/// The NRO at `rel` parses and carries `tag` and `title`; a missing file passes when Docker is skipped.
pub fn check_built_nro(root: &Path, rel: &str, tag: &[u8; 8], title: &str) -> Result<(), String> {
    if skip_docker() && !root.join(rel).is_file() {
        return Ok(());
    }
    parse_and_validate_nro(&std::fs::read(root.join(rel)).unwrap_or_default()).and_then(|n| {
        if &n.tag == tag && n.title == title {
            Ok(())
        } else {
            Err("unexpected NRO metadata".into())
        }
    })
}
