#![allow(dead_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::fmt::Write as _;

use crate::elf_link::{
    patch_nro_cross_module_branches, patch_nro_svc_thunks, CrossModPatchReport, ElfModule, HosModSpan, Linker,
};
use crate::entry::{alloc_nso_mem, free_nso_mem, reset_nso_arena};
use crate::ffi_switch::{
    appletMainLoop, armDCacheFlush, armICacheInvalidate, close, closedir, consoleExit, consoleInit, consoleUpdate,
    fstat, ldrRoLoadNro, ldrRoUnloadNro, lseek, open, opendir, padConfigureInput, padUpdate, pad_get_buttons_down,
    pad_initialize_default, printf, r_description, r_failed, r_module, read, readdir, s_isdir, stat, CStat, PadState,
    ZSTD_decompress, ZSTD_isError, HID_NPAD_BUTTON_B, HID_NPAD_BUTTON_PLUS, HID_NPAD_STYLE_SET_STANDARD, O_RDONLY,
    SEEK_END, SEEK_SET,
};
use crate::nso::{nro0_size, nro0_size_from_header, nso_to_nro0_into, nso_to_nro0_streaming, rd32};
use crate::prof::{SpinLock, StackBuf};
use crate::shims::core::log_rust;
use crate::shims::diag::kanso_shims_generic_abort_addr;
use crate::shims::fs::cstr_bytes;
use crate::svc::{kanso_svc_entry, kanso_svc_register_module};

pub struct LoadedMod {
    pub name: String,
    pub nro_base: u64,
    pub nro_buf: *mut u8,
    pub bss_buf: *mut u8,
    pub nro_len: usize,
    pub bss_len: usize,
    pub map_span: usize,
}

unsafe impl Send for LoadedMod {}

static LOADED_MODS: SpinLock<Vec<LoadedMod>> = SpinLock::new_ranked(Vec::new(), "LOADED_MODS", 35);

unsafe extern "C" fn zstd_decompress(dst: *mut u8, dst_cap: usize, src: *const u8, src_len: usize) -> usize {
    let rc = ZSTD_decompress(dst as *mut c_void, dst_cap, src as *const c_void, src_len);
    if ZSTD_isError(rc) != 0 {
        0
    } else {
        rc
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NsoPeek {
    pub file_sz: u64,
    pub flat_len: u64,
    pub bss_sz: u64,
    pub hos_span: u64,
    pub segs: [u32; 3],
}

#[inline]
fn align_page_u64(v: u64) -> u64 {
    (v + 0xFFF) & !0xFFF
}

pub fn format_addr_to_buf(addr: usize, out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    let stripped = addr & ((1usize << 39) - 1);
    let mut sb = StackBuf::<128>::new();
    {
        let mut found = false;
        if let Some(mods) = LOADED_MODS.try_lock() {
            for m in mods.iter() {
                let nro_base = m.nro_base as usize;
                let game_base = nro_base + 0x1000;
                if stripped >= game_base && stripped < game_base + m.map_span {
                    let _ = write!(sb, "{}+0x{:x}", m.name, stripped - game_base);
                    found = true;
                    break;
                }
                if stripped >= nro_base && stripped < nro_base + 0x1000 {
                    let _ = write!(sb, "{}_hdr+0x{:x}", m.name, stripped - nro_base);
                    found = true;
                    break;
                }
            }
        }
        if !found {
            let _ = write!(sb, "0x{:x}", stripped);
        }
    }
    let n = sb.len.min(out.len() - 1);
    out[..n].copy_from_slice(&sb.buf[..n]);
    out[n] = 0;
    n
}

pub(crate) unsafe extern "C" fn format_addr_c(addr: usize, out: *mut c_char, cap: usize) {
    if out.is_null() || cap == 0 {
        return;
    }
    let slice = core::slice::from_raw_parts_mut(out.cast::<u8>(), cap);
    format_addr_to_buf(addr, slice);
}

pub fn to_sd_path(src: &str) -> String {
    if src.is_empty() {
        String::from("sdmc:/")
    } else if src.starts_with("sdmc:/") {
        String::from(src)
    } else if src.starts_with('/') {
        format!("sdmc:{}", src)
    } else {
        format!("sdmc:/{}", src)
    }
}

unsafe fn read_exact_at(fd: i32, off: usize, dst: &mut [u8]) -> Result<(), String> {
    if lseek(fd, off as i64, SEEK_SET) < 0 {
        return Err(format!("Failed seeking to offset {off:#x}"));
    }
    let mut done = 0usize;
    while done < dst.len() {
        let r = read(fd, dst[done..].as_mut_ptr() as *mut c_void, dst.len() - done);
        if r <= 0 {
            return Err(format!("Short read at offset {off:#x} ({done}/{} bytes)", dst.len()));
        }
        done += r as usize;
    }
    Ok(())
}

pub(crate) unsafe fn read_file_bytes(path: &str) -> Option<Vec<u8>> {
    let mut z = Vec::with_capacity(path.len() + 1);
    z.extend_from_slice(path.as_bytes());
    z.push(0);
    let fd = open(z.as_ptr() as *const c_char, O_RDONLY, 0u32);
    if fd < 0 {
        return None;
    }
    let mut st = CStat::default();
    let fsz = if fstat(fd, &mut st) == 0 && !s_isdir(st.st_mode) && st.st_size >= 0 {
        st.st_size as usize
    } else {
        let end = lseek(fd, 0, SEEK_END);
        if end < 0 {
            let _ = close(fd);
            return None;
        }
        let _ = lseek(fd, 0, SEEK_SET);
        end as usize
    };
    let mut buf = vec![0u8; fsz];
    let mut off = 0usize;
    while off < fsz {
        let r = read(fd, buf[off..].as_mut_ptr() as *mut c_void, fsz - off);
        if r <= 0 {
            break;
        }
        off += r as usize;
    }
    let _ = close(fd);
    buf.truncate(off);
    Some(buf)
}

pub(crate) unsafe fn file_exists_non_dir(path: &str) -> bool {
    let mut z = Vec::with_capacity(path.len() + 1);
    z.extend_from_slice(path.as_bytes());
    z.push(0);
    let mut st = CStat::default();
    stat(z.as_ptr() as *const c_char, &mut st) == 0 && !s_isdir(st.st_mode)
}

pub(crate) unsafe fn dir_exists(path: &str) -> bool {
    let mut z = Vec::with_capacity(path.len() + 1);
    z.extend_from_slice(path.as_bytes());
    z.push(0);
    let mut st = CStat::default();
    stat(z.as_ptr() as *const c_char, &mut st) == 0 && s_isdir(st.st_mode)
}

pub(crate) unsafe fn list_subdirs(dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut zd = Vec::with_capacity(dir.len() + 1);
    zd.extend_from_slice(dir.as_bytes());
    zd.push(0);
    let dp = opendir(zd.as_ptr() as *const c_char);
    if dp.is_null() {
        return out;
    }
    loop {
        let ent = readdir(dp);
        if ent.is_null() {
            break;
        }
        let nb = cstr_bytes((*ent).d_name.as_ptr() as *const c_char, 255);
        if nb.is_empty() || nb[0] == b'.' {
            continue;
        }
        let Ok(name_s) = core::str::from_utf8(nb) else {
            continue;
        };
        let full = format!("{dir}/{name_s}");
        if dir_exists(&full) {
            out.push(String::from(name_s));
        }
    }
    let _ = closedir(dp);
    out
}

pub(crate) fn is_mod_disabled(disabled: &[String], id: &str) -> bool {
    disabled.iter().any(|d| d.eq_ignore_ascii_case(id))
}

pub(crate) struct PatchSource {
    pub(crate) dir: String,
    pub(crate) id_prefix: &'static str,
    pub(crate) top_dir_prefix: Option<&'static str>,
    pub(crate) recursive: bool,
}

pub(crate) struct NsoModPatchConfig {
    pub(crate) sources: Vec<PatchSource>,
    pub(crate) disabled_mods: Vec<String>,
}

pub(crate) unsafe fn peek_nso_header(path: &str) -> Option<NsoPeek> {
    let mut z = Vec::with_capacity(path.len() + 1);
    z.extend_from_slice(path.as_bytes());
    z.push(0);
    let fd = open(z.as_ptr() as *const c_char, O_RDONLY, 0u32);
    if fd < 0 {
        return None;
    }
    let mut hdr = [0u8; 0x100];
    let got = read(fd, hdr.as_mut_ptr() as *mut c_void, hdr.len());
    let fsz = lseek(fd, 0, SEEK_END);
    let _ = close(fd);
    if got < 0x40 || fsz <= 0 || &hdr[0..4] != b"NSO0" {
        return None;
    }
    let mut flat_len = 0u64;
    let mut segs = [0u32; 3];
    for (i, seg) in segs.iter_mut().enumerate() {
        let mem_off = rd32(&hdr, 0x14 + i * 0x10);
        let decomp_sz = rd32(&hdr, 0x18 + i * 0x10);
        *seg = decomp_sz;
        let seg_end = align_page_u64(mem_off as u64 + decomp_sz as u64);
        if seg_end > flat_len {
            flat_len = seg_end;
        }
    }
    let bss_sz = align_page_u64(rd32(&hdr, 0x3C) as u64);
    let data_mem_off = rd32(&hdr, 0x34) as u64;
    let data_decomp_sz = rd32(&hdr, 0x38) as u64;
    let raw_bss_sz = rd32(&hdr, 0x3C) as u64;
    let hos_span = align_page_u64((data_mem_off + data_decomp_sz + raw_bss_sz).max(flat_len));
    Some(NsoPeek { file_sz: fsz as u64, flat_len, bss_sz, hos_span, segs })
}

pub(crate) unsafe fn show_fatal_error(title: &str, detail: &str) {
    log_rust(format_args!("FATAL: {} — {}", title, detail));
    if crate::autotest::active() {
        // Test mode: record the error in run.result and return at once (no button wait); the caller returns
        // from main and the next-load chain brings back the menu.
        crate::autotest::on_fatal(title, detail);
        return;
    }
    consoleInit(core::ptr::null_mut());
    let mut tbuf = Vec::from(title.as_bytes());
    tbuf.push(0);
    let mut dbuf = Vec::from(detail.as_bytes());
    dbuf.push(0);
    printf(c"\n  Kanso Game Loader Error\n".as_ptr());
    printf(c"  =======================\n\n".as_ptr());
    printf(c"  ".as_ptr());
    printf(tbuf.as_ptr() as *const c_char);
    printf(c"\n  ".as_ptr());
    printf(dbuf.as_ptr() as *const c_char);
    printf(c"\n\n".as_ptr());
    let log = crate::shims::run_logs::path(crate::shims::run_logs::LOADER_LOG);
    printf(c"  Log: ".as_ptr());
    printf(log.as_ptr());
    printf(c"\n".as_ptr());
    printf(c"  Press B or + to return to Kanso.\n".as_ptr());
    consoleUpdate(core::ptr::null_mut());

    padConfigureInput(1, HID_NPAD_STYLE_SET_STANDARD);
    let mut pad = PadState::default();
    pad_initialize_default(&mut pad);
    while appletMainLoop() {
        padUpdate(&mut pad);
        let down = pad_get_buttons_down(&pad);
        if (down & (HID_NPAD_BUTTON_B | HID_NPAD_BUTTON_PLUS)) != 0 {
            break;
        }
        consoleUpdate(core::ptr::null_mut());
    }
    consoleExit(core::ptr::null_mut());
}

unsafe fn collect_patches_recursive(dir: &str, build_id: &[u8; 32], depth: u32, out: &mut Vec<(String, Vec<u8>)>) {
    if depth > 6 {
        return;
    }
    let mut zd = Vec::with_capacity(dir.len() + 1);
    zd.extend_from_slice(dir.as_bytes());
    zd.push(0);
    let dp = opendir(zd.as_ptr() as *const c_char);
    if dp.is_null() {
        return;
    }
    loop {
        let ent = readdir(dp);
        if ent.is_null() {
            break;
        }
        let nb = cstr_bytes((*ent).d_name.as_ptr() as *const c_char, 255);
        if nb.is_empty() || nb[0] == b'.' {
            continue;
        }
        let Ok(name_s) = core::str::from_utf8(nb) else {
            continue;
        };
        let full = format!("{dir}/{name_s}");
        if dir_exists(&full) {
            collect_patches_recursive(&full, build_id, depth + 1, out);
        } else if kanso_core::nso_patch::ips_name_matches_build_id(name_s, build_id) {
            if let Some(raw) = read_file_bytes(&full) {
                out.push((full, raw));
            }
        }
    }
    let _ = closedir(dp);
}

unsafe fn collect_patches_for_nso(cfg: &NsoModPatchConfig, build_id: &[u8; 32]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for src in &cfg.sources {
        if src.dir.is_empty() {
            continue;
        }
        let mut zd = Vec::with_capacity(src.dir.len() + 1);
        zd.extend_from_slice(src.dir.as_bytes());
        zd.push(0);
        let dp = opendir(zd.as_ptr() as *const c_char);
        if dp.is_null() {
            continue;
        }
        loop {
            let ent = readdir(dp);
            if ent.is_null() {
                break;
            }
            let nb = cstr_bytes((*ent).d_name.as_ptr() as *const c_char, 255);
            if nb.is_empty() || nb[0] == b'.' {
                continue;
            }
            let Ok(name_s) = core::str::from_utf8(nb) else {
                continue;
            };
            let full = format!("{}/{name_s}", src.dir);
            if dir_exists(&full) {
                if !src.recursive {
                    continue;
                }
                if let Some(prefix) = src.top_dir_prefix {
                    if is_mod_disabled(&cfg.disabled_mods, &format!("{prefix}{name_s}")) {
                        continue;
                    }
                }
                collect_patches_recursive(&full, build_id, 1, &mut out);
                continue;
            }
            if !kanso_core::nso_patch::ips_name_matches_build_id(name_s, build_id) {
                continue;
            }
            if !src.id_prefix.is_empty() && is_mod_disabled(&cfg.disabled_mods, &format!("{}{name_s}", src.id_prefix)) {
                continue;
            }
            if let Some(raw) = read_file_bytes(&full) {
                out.push((full, raw));
            }
        }
        let _ = closedir(dp);
    }
    out
}

pub(crate) unsafe fn load_single_nso(
    linker: &mut Linker,
    mod_name: &str,
    nso_path: &str,
    patch_cfg: &NsoModPatchConfig,
    is_mod: bool,
    hos_mod: Option<&HosModSpan>,
    all_hos_mods: &[HosModSpan],
) -> Result<(), String> {
    let mut path_z = Vec::with_capacity(nso_path.len() + 1);
    path_z.extend_from_slice(nso_path.as_bytes());
    path_z.push(0);
    let fd = open(path_z.as_ptr() as *const c_char, O_RDONLY, 0u32);
    if fd < 0 {
        return Err(format!("Failed opening {}", nso_path));
    }
    let mut hdr = [0u8; 0x100];
    if let Err(e) = read_exact_at(fd, 0, &mut hdr) {
        let _ = close(fd);
        return Err(format!("Failed reading {} header: {}", nso_path, e));
    }
    let end = lseek(fd, 0, SEEK_END);
    if end < 0 {
        let _ = close(fd);
        return Err(format!("Failed sizing {}", nso_path));
    }
    let file_len = end as usize;

    let build_id = kanso_core::nso_patch::read_nso_build_id(&hdr).unwrap_or([0u8; 32]);
    let patch_entries = collect_patches_for_nso(patch_cfg, &build_id);
    let patch_count = patch_entries.len();
    let patch_names: Vec<String> = patch_entries.iter().map(|(p, _)| p.clone()).collect();
    let ips_ranges: Vec<(usize, usize)> = if !patch_entries.is_empty() {
        let patch_refs: Vec<&[u8]> = patch_entries.iter().map(|(_, v)| v.as_slice()).collect();
        kanso_core::nso_patch::ips_patched_ranges(&patch_refs)
    } else {
        Vec::new()
    };

    let (nro_len, nro_buf, nro): (usize, *mut u8, crate::nso::Nro0Layout);
    if patch_entries.is_empty() {
        nro_len = match nro0_size_from_header(&hdr, file_len) {
            Ok(len) => len,
            Err(e) => {
                let _ = close(fd);
                return Err(e);
            }
        };
        nro_buf = alloc_nso_mem(nro_len);
        if nro_buf.is_null() {
            let _ = close(fd);
            return Err(format!("Out of memory mapping {} (nro={} bytes)", mod_name, nro_len));
        }
        let nro_slice = core::slice::from_raw_parts_mut(nro_buf, nro_len);
        let res = nso_to_nro0_streaming(&hdr, file_len, Some(zstd_decompress), nro_slice, |off, dst| {
            read_exact_at(fd, off, dst)
        });
        let _ = close(fd);
        nro = match res {
            Ok(layout) => layout,
            Err(e) => {
                free_nso_mem(nro_buf, nro_len);
                return Err(e);
            }
        };
    } else {
        let _ = close(fd);
        let patch_refs: Vec<&[u8]> = patch_entries.iter().map(|(_, v)| v.as_slice()).collect();
        let nso_raw = read_file_bytes(nso_path).ok_or_else(|| format!("Failed reading {}", nso_path))?;
        let nso = kanso_core::nso_patch::patch_nso_bytes(nso_raw, &patch_refs)?;
        drop(patch_refs);
        drop(patch_entries);
        nro_len = nro0_size(&nso)?;
        nro_buf = alloc_nso_mem(nro_len);
        if nro_buf.is_null() {
            return Err(format!("Out of memory mapping {} (nro={} bytes)", mod_name, nro_len));
        }
        let nro_slice = core::slice::from_raw_parts_mut(nro_buf, nro_len);
        nro = match nso_to_nro0_into(&nso, Some(zstd_decompress), nro_slice) {
            Ok(layout) => layout,
            Err(e) => {
                free_nso_mem(nro_buf, nro_len);
                return Err(e);
            }
        };
    }
    let nro_slice = core::slice::from_raw_parts_mut(nro_buf, nro_len);

    let orig_bss_size = nro.bss_size;
    let mut bss_size = orig_bss_size;
    let text_size_raw = nro.text_size_raw;
    let ro_start = nro.ro_start;
    let data_start = nro.data_start;

    let svc_rep = patch_nro_svc_thunks(nro_slice, text_size_raw, ro_start, kanso_svc_entry as *const () as usize);
    let inline_rep = linker.patch_nro_inline_shims(
        mod_name,
        nro_slice,
        ro_start,
        svc_rep.next_header_off,
        kanso_shims_generic_abort_addr(),
    );

    let mut cross_rep = CrossModPatchReport::default();
    if let Some(hm) = hos_mod {
        if is_mod || !ips_ranges.is_empty() {
            let mod_range = [(0usize, text_size_raw)];
            let scan_ranges: &[(usize, usize)] = if is_mod { &mod_range } else { &ips_ranges };
            let hdr_start_off = if svc_rep.patched_count == 0 && inline_rep.patched_count == 0 {
                0x80
            } else {
                (inline_rep.next_header_off + 15) & !15
            };
            let tail_reserved = if svc_rep.far_count > 0 { svc_rep.far_count * 24 + 8 } else { 0 };
            cross_rep = patch_nro_cross_module_branches(
                nro_slice,
                text_size_raw,
                ro_start,
                orig_bss_size,
                hdr_start_off,
                tail_reserved,
                hm,
                all_hos_mods,
                scan_ranges,
            );
            if cross_rep.extra_bss_bytes > 0 {
                bss_size += cross_rep.extra_bss_bytes;
                nro_slice[0x38..0x3C].copy_from_slice(&(bss_size as u32).to_le_bytes());
            }
            if cross_rep.sites_patched > 0 || cross_rep.skipped_sites > 0 {
                log_rust(format_args!(
                    "[nso] cross-mod {}: sites={} veneers={} skipped={} extra_bss=0x{:x}",
                    mod_name,
                    cross_rep.sites_patched,
                    cross_rep.veneers_emitted,
                    cross_rep.skipped_sites,
                    cross_rep.extra_bss_bytes
                ));
            }
        }
    }

    let bss_alloc = if bss_size > 0 { bss_size } else { 0x1000 };
    let bss_buf = alloc_nso_mem(bss_alloc);
    if bss_buf.is_null() {
        free_nso_mem(nro_buf, nro_len);
        return Err(format!(
            "Out of memory mapping {} (nro={} bss={} total={} bytes)",
            mod_name,
            nro_len,
            bss_alloc,
            nro_len + bss_alloc
        ));
    }
    core::ptr::write_bytes(bss_buf, 0, bss_alloc);

    armDCacheFlush(nro_buf as *mut c_void, nro_len);

    let mut nro_base = 0u64;
    let rc = ldrRoLoadNro(&mut nro_base, nro_buf as u64, nro_len as u64, bss_buf as u64, bss_size as u64);
    if r_failed(rc) {
        free_nso_mem(nro_buf, nro_len);
        free_nso_mem(bss_buf, bss_alloc);
        return Err(format!(
            "ldrRoLoadNro({}) failed: rc=0x{:x} (mod={} desc={}) nro=0x{:x}(0x{:x}) bss=0x{:x}(0x{:x})",
            mod_name,
            rc,
            r_module(rc),
            r_description(rc),
            nro_buf as usize,
            nro_len,
            bss_buf as usize,
            bss_size
        ));
    }

    let map_span = (nro_len - 0x1000) + bss_size;
    let game_base = (nro_base + 0x1000) as usize;
    let mut elf_mod = match ElfModule::parse(mod_name, game_base, map_span) {
        Ok(m) => m,
        Err(e) => {
            let _ = ldrRoUnloadNro(nro_base);
            free_nso_mem(nro_buf, nro_len);
            free_nso_mem(bss_buf, bss_alloc);
            return Err(e);
        }
    };
    if let Some(hm) = hos_mod {
        elf_mod.hos_off = hm.hos_off;
        elf_mod.hos_span = hm.hos_span;
    }
    elf_mod.cross_mod_table = cross_rep.table;
    linker.add_module(elf_mod);

    let mut mname_z = Vec::from(mod_name.as_bytes());
    mname_z.push(0);
    kanso_svc_register_module(mname_z.as_ptr() as *const c_char, game_base as u64, map_span);

    let loaded =
        LoadedMod { name: String::from(mod_name), nro_base, nro_buf, bss_buf, nro_len, bss_len: bss_alloc, map_span };
    LOADED_MODS.lock().push(loaded);

    crate::bootwd::dense::note_game_code(nro_base as u64, nro_len as u64);
    for ppath in &patch_names {
        log_rust(format_args!("[nso] applied IPS patch {} to {}", ppath, mod_name));
    }
    if mod_name == "sdk" && ro_start > 0 && data_start > ro_start && data_start <= nro_len.saturating_sub(0x1000) {
        let text = core::slice::from_raw_parts(game_base as *const u8, ro_start);
        let ro = core::slice::from_raw_parts((game_base + ro_start) as *const u8, data_start - ro_start);
        if let Some((major, minor)) = kanso_nvn::device::detect_sdk_nvn_api(text, ro, ro_start) {
            kanso_nvn::device::set_api_version(major, minor);
            log_rust(format_args!("[nvn] detected SDK NVN API version {}.{} from sdk", major, minor));
        }
    }
    let hooks = inline_rep.sample.join(", ");
    log_rust(format_args!(
        "mapped {}: nro_base=0x{:x} game_base=0x{:x} size=0x{:x} bss=0x{:x} ro=0x{:x} data=0x{:x} patches={} svc_hooks={} inline_hooks={} hooks=[{}]",
        mod_name,
        nro_base,
        game_base,
        nro_len,
        bss_size,
        ro_start,
        data_start,
        patch_count,
        svc_rep.patched_count,
        inline_rep.patched_count,
        hooks
    ));
    Ok(())
}

pub(crate) unsafe fn unload_all_mods() {
    let mods = core::mem::take(&mut *LOADED_MODS.lock());
    for m in mods {
        let _ = ldrRoUnloadNro(m.nro_base);
        free_nso_mem(m.nro_buf, m.nro_len);
        free_nso_mem(m.bss_buf, m.bss_len);
    }
    reset_nso_arena();
}

pub fn mod_count() -> usize {
    LOADED_MODS.lock().len()
}

pub(crate) unsafe fn flush_caches() {
    let mods = LOADED_MODS.lock();
    for m in mods.iter() {
        armDCacheFlush(m.nro_base as usize as *mut c_void, m.nro_len);
        armICacheInvalidate(m.nro_base as usize as *mut c_void, m.nro_len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_sd_path_normalization() {
        assert_eq!(to_sd_path(""), "sdmc:/");
        assert_eq!(to_sd_path("sdmc:/switch/game"), "sdmc:/switch/game");
        assert_eq!(to_sd_path("/kanso/0100"), "sdmc:/kanso/0100");
        assert_eq!(to_sd_path("kanso/0100"), "sdmc:/kanso/0100");
    }

    #[test]
    fn format_addr_strips_pac_and_matches_span() {
        {
            let mut mods = LOADED_MODS.lock();
            mods.clear();
            mods.push(LoadedMod {
                name: String::from("main"),
                nro_base: 0x0008_0000_0000,
                nro_buf: core::ptr::null_mut(),
                bss_buf: core::ptr::null_mut(),
                nro_len: 0x20_0000,
                bss_len: 0x10_0000,
                map_span: 0x2F_F000,
            });
        }
        let mut buf = [0u8; 64];
        let pac_addr = 0xDEAD_0008_0000_1234usize;
        let n = format_addr_to_buf(pac_addr, &mut buf);
        assert_eq!(&buf[..n], b"main+0x234");
        LOADED_MODS.lock().clear();
    }
}
