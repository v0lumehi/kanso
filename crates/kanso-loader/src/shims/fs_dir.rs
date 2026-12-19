#![allow(dead_code, non_snake_case)]

use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int};

use crate::elf_link::Linker;
use crate::ffi_switch::{
    closedir, mkdir, opendir, readdir, rename, rmdir, s_isdir, stat, unlink, CStat, DT_DIR, RES_FS_ACCESS_DENIED,
    RES_FS_INVALID_ARG, RES_FS_NOT_FOUND, RES_OK,
};
use crate::prof::SpinLock;
use crate::romfs::RomFsDirChild;
use crate::shims::core::{ensure_parent_dir, kanso_shims_tls_enter, kanso_shims_tls_exit};
use crate::shims::fs::{
    cstr_bytes, current_errno_to_fs_res, fixed_cstr_bytes, join_path_to_buf, map_writable_sd_path, resolve_sd_path,
    split_vfs_path, try_open_romfs_entry, with_romfs, MOUNTS,
};
use crate::shims::{is_mod_romfs_file_disabled, runtime_cfg_copy, runtime_mod_romfs_dirs};
use kanso_vk::trace_chan::Channel;

pub struct DirSlot {
    pub used: bool,
    pub entries: Vec<RomFsDirChild>,
    pub pos: usize,
}

impl DirSlot {
    const fn empty() -> Self {
        Self { used: false, entries: Vec::new(), pos: 0 }
    }
}

static DIRS: SpinLock<Vec<DirSlot>> = SpinLock::new_ranked(Vec::new(), "DIRS", 35);

/// # Safety
/// Must be called during shim initialization.
pub unsafe fn fs_dir_init() {}

/// # Safety
/// Must be called under `KansoTlsGuard` during shim shutdown when no directory operations are active.
pub unsafe fn fs_dir_shutdown_locked() {
    let mut dirs = DIRS.lock();
    dirs.clear();
}

fn alloc_dir_slot(entries: Vec<RomFsDirChild>) -> u64 {
    let mut dirs = DIRS.lock();
    for (i, d) in dirs.iter_mut().enumerate() {
        if !d.used {
            d.used = true;
            d.entries = entries;
            d.pos = 0;
            return (i + 1) as u64;
        }
    }
    dirs.push(DirSlot { used: true, entries, pos: 0 });
    dirs.len() as u64
}

pub(crate) unsafe fn collect_sd_dir_entries(sd_path: &[u8], out: &mut Vec<RomFsDirChild>, dedup: bool) -> bool {
    let mut zpath = [0u8; 768];
    let n = sd_path.len().min(zpath.len() - 1);
    zpath[..n].copy_from_slice(&sd_path[..n]);
    zpath[n] = 0;

    let dp = opendir(zpath.as_ptr() as *const c_char);
    if dp.is_null() {
        return false;
    }
    loop {
        let ent = readdir(dp);
        if ent.is_null() {
            break;
        }
        let name_b = cstr_bytes((*ent).d_name.as_ptr() as *const c_char, 255);
        if name_b == b"." || name_b == b".." || name_b.is_empty() {
            continue;
        }
        let Ok(name_s) = core::str::from_utf8(name_b) else {
            continue;
        };
        if dedup && out.iter().any(|e| e.name == name_s) {
            continue;
        }
        let mut child_path = [0u8; 768];
        let mut is_dir = (*ent).d_type == DT_DIR;
        let mut file_size = 0u64;
        if join_path_to_buf(&zpath[..n], name_b, &mut child_path).is_some() {
            let mut st = CStat::default();
            if stat(child_path.as_ptr() as *const c_char, &mut st) == 0 {
                is_dir = s_isdir(st.st_mode);
                if !is_dir && st.st_size >= 0 {
                    file_size = st.st_size as u64;
                }
            }
        }
        out.push(RomFsDirChild { name: String::from(name_s), is_dir, file_size });
    }
    let _ = closedir(dp);
    true
}

unsafe fn remove_dir_contents_recursive(sd_path: &[u8], depth: u32) {
    if depth > 32 {
        return;
    }
    let mut zpath = [0u8; 768];
    let n = sd_path.len().min(zpath.len() - 1);
    zpath[..n].copy_from_slice(&sd_path[..n]);
    zpath[n] = 0;

    let dp = opendir(zpath.as_ptr() as *const c_char);
    if dp.is_null() {
        return;
    }
    let mut children: Vec<(String, bool)> = Vec::new();
    loop {
        let ent = readdir(dp);
        if ent.is_null() {
            break;
        }
        let name_b = cstr_bytes((*ent).d_name.as_ptr() as *const c_char, 255);
        if name_b == b"." || name_b == b".." || name_b.is_empty() {
            continue;
        }
        if let Ok(s) = core::str::from_utf8(name_b) {
            let mut child_path = [0u8; 768];
            let mut is_dir = (*ent).d_type == DT_DIR;
            if join_path_to_buf(&zpath[..n], name_b, &mut child_path).is_some() {
                let mut st = CStat::default();
                if stat(child_path.as_ptr() as *const c_char, &mut st) == 0 {
                    is_dir = s_isdir(st.st_mode);
                }
            }
            children.push((String::from(s), is_dir));
        }
    }
    let _ = closedir(dp);

    for (name, is_dir) in children {
        let mut child_path = [0u8; 768];
        if let Some(cn) = join_path_to_buf(&zpath[..n], name.as_bytes(), &mut child_path) {
            if is_dir {
                remove_dir_contents_recursive(&child_path[..cn], depth + 1);
                let _ = rmdir(child_path.as_ptr() as *const c_char);
            } else {
                let _ = unlink(child_path.as_ptr() as *const c_char);
            }
        }
    }
}

/// Write a `nn::fs::DirectoryEntry` record (0x310 bytes) into `dst`.
pub fn write_dir_entry_record(dst: &mut [u8], entry: &RomFsDirChild) {
    if dst.len() < 0x310 {
        return;
    }
    dst[..0x310].fill(0);
    let nb = entry.name.as_bytes();
    let n = nb.len().min(0x300);
    dst[..n].copy_from_slice(&nb[..n]);
    dst[n] = 0;
    let ty: u32 = if entry.is_dir { 0 } else { 1 };
    dst[0x304..0x308].copy_from_slice(&ty.to_le_bytes());
    let fsz: i64 = if entry.is_dir { 0 } else { entry.file_size as i64 };
    dst[0x308..0x310].copy_from_slice(&fsz.to_le_bytes());
}

// ---------------------------------------------------------------------------
// nn::fs directory shims
// ---------------------------------------------------------------------------

unsafe extern "C" fn shim_fs_GetEntryType(out_type: *mut c_int, path: *const c_char) -> u32 {
    if out_type.is_null() || path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    crate::trace_locked!(Channel::Fs, "GetEntryType {}", core::str::from_utf8(path_b).unwrap_or("?"));

    if let Some((mount, rel)) = split_vfs_path(path_b) {
        if crate::shims::aoc_mount::is_mount(mount) {
            let r = match crate::shims::aoc_mount::entry_type(mount, rel) {
                Some(t) => {
                    *out_type = t;
                    RES_OK
                }
                None => RES_FS_NOT_FOUND,
            };
            kanso_shims_tls_exit(guard);
            return r;
        }
        if crate::shims::sysdata_mount::is_mount(mount) {
            let mut sd = [0u8; 768];
            let r = if crate::shims::sysdata_mount::resolve_path(mount, rel, &mut sd).is_some() {
                let mut st = CStat::default();
                if stat(sd.as_ptr() as *const c_char, &mut st) == 0 {
                    *out_type = if s_isdir(st.st_mode) { 0 } else { 1 };
                    RES_OK
                } else {
                    RES_FS_NOT_FOUND
                }
            } else {
                RES_FS_NOT_FOUND
            };
            kanso_shims_tls_exit(guard);
            return r;
        }
        if crate::shims::fs::is_rom_mount(mount) {
            // Check mod RomFS overlay directories first
            let disabled_file = is_mod_romfs_file_disabled(rel);
            let mut sd = [0u8; 768];
            for mdir in runtime_mod_romfs_dirs() {
                if join_path_to_buf(&mdir, rel, &mut sd).is_some() {
                    let mut st = CStat::default();
                    if stat(sd.as_ptr() as *const c_char, &mut st) == 0 {
                        let is_dir = s_isdir(st.st_mode);
                        if !is_dir && disabled_file {
                            continue;
                        }
                        *out_type = if is_dir { 0 } else { 1 };
                        kanso_shims_tls_exit(guard);
                        return RES_OK;
                    }
                }
            }
            if let Ok(rel_s) = core::str::from_utf8(rel) {
                if let Some(found) = with_romfs(|st| {
                    if st.index.is_dir(rel_s) {
                        Some(0)
                    } else if st.index.lookup_file(rel_s).is_some() {
                        Some(1)
                    } else {
                        None
                    }
                })
                .flatten()
                {
                    *out_type = found;
                    crate::trace_locked!(Channel::Fs, "GetEntryType -> {} (0 dir, 1 file)", found);
                    kanso_shims_tls_exit(guard);
                    return RES_OK;
                }
            }
            if let Some(slot) = try_open_romfs_entry(rel) {
                if !slot.is_romfs && slot.fd >= 0 {
                    let _ = crate::ffi_switch::close(slot.fd);
                }
                *out_type = 1;
                kanso_shims_tls_exit(guard);
                return RES_OK;
            }
            // Check extracted `<game_dir>/romfs` dir
            let cfg = runtime_cfg_copy();
            let gdir = fixed_cstr_bytes(&cfg.game_dir);
            if !gdir.is_empty() {
                let mut rbase = [0u8; 512];
                let mut sd = [0u8; 768];
                if join_path_to_buf(gdir, b"romfs", &mut rbase).is_some() {
                    let rlen = fixed_cstr_bytes(&rbase).len();
                    if join_path_to_buf(&rbase[..rlen], rel, &mut sd).is_some() {
                        let mut st = CStat::default();
                        if stat(sd.as_ptr() as *const c_char, &mut st) == 0 {
                            *out_type = if s_isdir(st.st_mode) { 0 } else { 1 };
                            kanso_shims_tls_exit(guard);
                            return RES_OK;
                        }
                    }
                }
            }
            kanso_shims_tls_exit(guard);
            return RES_FS_NOT_FOUND;
        }
    }

    let cfg = runtime_cfg_copy();
    let (cbuf, clen) = {
        let m = MOUNTS.lock();
        (m.cache_dir, m.cache_dir_len)
    };
    let mut sd = [0u8; 768];
    if resolve_sd_path(&cfg, &cbuf[..clen], path_b, &mut sd).is_none() {
        kanso_shims_tls_exit(guard);
        return RES_FS_NOT_FOUND;
    }
    let mut st = CStat::default();
    if stat(sd.as_ptr() as *const c_char, &mut st) != 0 {
        kanso_shims_tls_exit(guard);
        return RES_FS_NOT_FOUND;
    }
    *out_type = if s_isdir(st.st_mode) { 0 } else { 1 };
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_OpenDirectory(out_handle: *mut u64, path: *const c_char, mode: c_int) -> u32 {
    if out_handle.is_null() || path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    *out_handle = 0;

    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    let mut entries: Vec<RomFsDirChild> = Vec::new();
    crate::trace_locked!(Channel::Fs, "OpenDirectory {}", core::str::from_utf8(path_b).unwrap_or("?"));
    let mut ok = false;

    if let Some((mount, rel)) = split_vfs_path(path_b) {
        if crate::shims::aoc_mount::is_mount(mount) {
            let Some(list) = crate::shims::aoc_mount::list_dir(mount, rel) else {
                kanso_shims_tls_exit(guard);
                return RES_FS_NOT_FOUND;
            };
            entries = list;
            entries.retain(|e| {
                let show_dir = (mode & 1) != 0;
                let show_file = (mode & 2) != 0 || mode == 0;
                (e.is_dir && show_dir) || (!e.is_dir && show_file) || mode == 3 || mode == 0
            });
            *out_handle = alloc_dir_slot(entries);
            kanso_shims_tls_exit(guard);
            return RES_OK;
        }
        if crate::shims::sysdata_mount::is_mount(mount) {
            let mut sd = [0u8; 768];
            let Some(n) = crate::shims::sysdata_mount::resolve_path(mount, rel, &mut sd) else {
                kanso_shims_tls_exit(guard);
                return RES_FS_NOT_FOUND;
            };
            if !collect_sd_dir_entries(&sd[..n], &mut entries, false) {
                kanso_shims_tls_exit(guard);
                return RES_FS_NOT_FOUND;
            }
            entries.retain(|e| {
                let show_dir = (mode & 1) != 0;
                let show_file = (mode & 2) != 0 || mode == 0;
                (e.is_dir && show_dir) || (!e.is_dir && show_file) || mode == 3 || mode == 0
            });
            *out_handle = alloc_dir_slot(entries);
            kanso_shims_tls_exit(guard);
            return RES_OK;
        }
        if crate::shims::fs::is_rom_mount(mount) {
            let trimmed_rel = {
                let mut r = rel;
                while let Some(&b'/' | &b'\\') = r.first() {
                    r = &r[1..];
                }
                core::str::from_utf8(r).unwrap_or("")
            };
            for mdir in runtime_mod_romfs_dirs() {
                let mut sd = [0u8; 768];
                if let Some(n) = join_path_to_buf(&mdir, rel, &mut sd) {
                    let prev_len = entries.len();
                    if collect_sd_dir_entries(&sd[..n], &mut entries, true) {
                        ok = true;
                        let mut i = prev_len;
                        while i < entries.len() {
                            if !entries[i].is_dir {
                                let child_rel = if trimmed_rel.is_empty() {
                                    entries[i].name.clone()
                                } else {
                                    alloc::format!("{}/{}", trimmed_rel, entries[i].name)
                                };
                                if is_mod_romfs_file_disabled(child_rel.as_bytes()) {
                                    entries.remove(i);
                                    continue;
                                }
                            }
                            i += 1;
                        }
                    }
                }
            }
            if let Ok(rel_s) = core::str::from_utf8(rel) {
                if let Some(list) = with_romfs(|st| st.index.list_dir(rel_s)).flatten() {
                    ok = true;
                    for item in list {
                        if !entries.iter().any(|e| e.name == item.name) {
                            entries.push(item);
                        }
                    }
                }
            }
            let cfg = runtime_cfg_copy();
            let gdir = fixed_cstr_bytes(&cfg.game_dir);
            if !gdir.is_empty() {
                let mut rbase = [0u8; 512];
                let mut sd = [0u8; 768];
                if join_path_to_buf(gdir, b"romfs", &mut rbase).is_some() {
                    let rlen = fixed_cstr_bytes(&rbase).len();
                    if let Some(n) = join_path_to_buf(&rbase[..rlen], rel, &mut sd) {
                        if collect_sd_dir_entries(&sd[..n], &mut entries, true) {
                            ok = true;
                        }
                    }
                }
            }
            if !ok {
                kanso_shims_tls_exit(guard);
                return RES_FS_NOT_FOUND;
            }
            entries.retain(|e| {
                let show_dir = (mode & 1) != 0;
                let show_file = (mode & 2) != 0 || mode == 0;
                (e.is_dir && show_dir) || (!e.is_dir && show_file) || mode == 3 || mode == 0
            });
            *out_handle = alloc_dir_slot(entries);
            kanso_shims_tls_exit(guard);
            return RES_OK;
        }
    }

    let cfg = runtime_cfg_copy();
    let (cbuf, clen) = {
        let m = MOUNTS.lock();
        (m.cache_dir, m.cache_dir_len)
    };
    let mut sd = [0u8; 768];
    let Some(n) = resolve_sd_path(&cfg, &cbuf[..clen], path_b, &mut sd) else {
        kanso_shims_tls_exit(guard);
        return RES_FS_NOT_FOUND;
    };
    if !collect_sd_dir_entries(&sd[..n], &mut entries, false) {
        kanso_shims_tls_exit(guard);
        return RES_FS_NOT_FOUND;
    }
    entries.retain(|e| {
        if mode == 0 || (mode & 3) == 3 {
            true
        } else if (mode & 1) != 0 {
            e.is_dir
        } else {
            !e.is_dir
        }
    });
    *out_handle = alloc_dir_slot(entries);
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_ReadDirectory(
    out_cnt: *mut i64,
    out_entries: *mut u8,
    handle: u64,
    max_entries: i64,
) -> u32 {
    if out_cnt.is_null() {
        return RES_FS_INVALID_ARG;
    }
    *out_cnt = 0;
    if handle == 0 || max_entries <= 0 || out_entries.is_null() {
        return RES_OK;
    }
    let idx = (handle - 1) as usize;
    let mut dirs = DIRS.lock();
    let Some(slot) = dirs.get_mut(idx) else {
        return RES_FS_INVALID_ARG;
    };
    if !slot.used {
        return RES_FS_INVALID_ARG;
    }
    let mut written = 0i64;
    while written < max_entries && slot.pos < slot.entries.len() {
        let dst = core::slice::from_raw_parts_mut(out_entries.add((written as usize) * 0x310), 0x310);
        write_dir_entry_record(dst, &slot.entries[slot.pos]);
        slot.pos += 1;
        written += 1;
    }
    *out_cnt = written;
    RES_OK
}

unsafe extern "C" fn shim_fs_GetDirectoryEntryCount(out_cnt: *mut i64, handle: u64) -> u32 {
    if out_cnt.is_null() || handle == 0 {
        return RES_FS_INVALID_ARG;
    }
    let idx = (handle - 1) as usize;
    let dirs = DIRS.lock();
    let Some(slot) = dirs.get(idx) else {
        return RES_FS_INVALID_ARG;
    };
    if !slot.used {
        return RES_FS_INVALID_ARG;
    }
    *out_cnt = slot.entries.len() as i64;
    RES_OK
}

unsafe extern "C" fn shim_fs_CloseDirectory(handle: u64) {
    if handle == 0 {
        return;
    }
    let idx = (handle - 1) as usize;
    let old = {
        let mut dirs = DIRS.lock();
        dirs.get_mut(idx).map(|d| core::mem::replace(d, DirSlot::empty()))
    };
    drop(old);
}

unsafe extern "C" fn shim_fs_CreateDirectory(path: *const c_char) -> u32 {
    if path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    let mut sd = [0u8; 768];
    if map_writable_sd_path(path_b, true, &mut sd).is_none() {
        kanso_shims_tls_exit(guard);
        return RES_FS_ACCESS_DENIED;
    }
    let rc = if mkdir(sd.as_ptr() as *const c_char, 0o755) == 0 { RES_OK } else { current_errno_to_fs_res() };
    kanso_shims_tls_exit(guard);
    rc
}

unsafe extern "C" fn shim_fs_DeleteDirectory(path: *const c_char) -> u32 {
    if path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    let mut sd = [0u8; 768];
    if map_writable_sd_path(path_b, false, &mut sd).is_none() {
        kanso_shims_tls_exit(guard);
        return RES_FS_ACCESS_DENIED;
    }
    let rc = if rmdir(sd.as_ptr() as *const c_char) == 0 { RES_OK } else { current_errno_to_fs_res() };
    kanso_shims_tls_exit(guard);
    rc
}

unsafe extern "C" fn shim_fs_RenameFile(old_path: *const c_char, new_path: *const c_char) -> u32 {
    if old_path.is_null() || new_path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let old_b = cstr_bytes(old_path, 512);
    let new_b = cstr_bytes(new_path, 512);
    let mut sd_old = [0u8; 768];
    let mut sd_new = [0u8; 768];
    if map_writable_sd_path(old_b, false, &mut sd_old).is_none() {
        kanso_shims_tls_exit(guard);
        return RES_FS_ACCESS_DENIED;
    }
    let Some(new_len) = map_writable_sd_path(new_b, true, &mut sd_new) else {
        kanso_shims_tls_exit(guard);
        return RES_FS_ACCESS_DENIED;
    };
    ensure_parent_dir(&sd_new[..new_len]);
    let rc = if rename(sd_old.as_ptr() as *const c_char, sd_new.as_ptr() as *const c_char) == 0 {
        RES_OK
    } else {
        current_errno_to_fs_res()
    };
    kanso_shims_tls_exit(guard);
    rc
}

unsafe extern "C" fn shim_fs_RenameDirectory(old_path: *const c_char, new_path: *const c_char) -> u32 {
    shim_fs_RenameFile(old_path, new_path)
}

unsafe extern "C" fn shim_fs_CleanDirectoryRecursively(path: *const c_char) -> u32 {
    if path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    let mut sd = [0u8; 768];
    let Some(n) = map_writable_sd_path(path_b, false, &mut sd) else {
        kanso_shims_tls_exit(guard);
        return RES_FS_ACCESS_DENIED;
    };
    remove_dir_contents_recursive(&sd[..n], 0);
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_DeleteDirectoryRecursively(path: *const c_char) -> u32 {
    if path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    let mut sd = [0u8; 768];
    let Some(n) = map_writable_sd_path(path_b, false, &mut sd) else {
        kanso_shims_tls_exit(guard);
        return RES_FS_ACCESS_DENIED;
    };
    remove_dir_contents_recursive(&sd[..n], 0);
    let rc = if rmdir(sd.as_ptr() as *const c_char) == 0 { RES_OK } else { current_errno_to_fs_res() };
    kanso_shims_tls_exit(guard);
    rc
}

pub fn register_fs_dir(linker: &mut Linker) {
    let mut reg = |sym: &str, addr: usize| {
        linker.register_shim(sym, addr);
    };
    reg("_ZN2nn2fs12GetEntryTypeEPNS0_18DirectoryEntryTypeEPKc", shim_fs_GetEntryType as *const () as usize);
    reg("_ZN2nn2fs13OpenDirectoryEPNS0_15DirectoryHandleEPKci", shim_fs_OpenDirectory as *const () as usize);
    reg(
        "_ZN2nn2fs13ReadDirectoryEPlPNS0_14DirectoryEntryENS0_15DirectoryHandleEl",
        shim_fs_ReadDirectory as *const () as usize,
    );
    reg(
        "_ZN2nn2fs22GetDirectoryEntryCountEPlNS0_15DirectoryHandleE",
        shim_fs_GetDirectoryEntryCount as *const () as usize,
    );
    reg("_ZN2nn2fs14CloseDirectoryENS0_15DirectoryHandleE", shim_fs_CloseDirectory as *const () as usize);
    reg("_ZN2nn2fs15CreateDirectoryEPKc", shim_fs_CreateDirectory as *const () as usize);
    reg("_ZN2nn2fs15DeleteDirectoryEPKc", shim_fs_DeleteDirectory as *const () as usize);
    reg("_ZN2nn2fs10RenameFileEPKcS2_", shim_fs_RenameFile as *const () as usize);
    reg("_ZN2nn2fs15RenameDirectoryEPKcS2_", shim_fs_RenameDirectory as *const () as usize);
    reg("_ZN2nn2fs25CleanDirectoryRecursivelyEPKc", shim_fs_CleanDirectoryRecursively as *const () as usize);
    reg("_ZN2nn2fs26DeleteDirectoryRecursivelyEPKc", shim_fs_DeleteDirectoryRecursively as *const () as usize);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_entry_record_layout() {
        let mut buf = [0xAAu8; 0x310];
        let child =
            RomFsDirChild { name: String::from("shader_cache.bin"), is_dir: false, file_size: 0x1234_5678_9ABC };
        write_dir_entry_record(&mut buf, &child);
        assert_eq!(&buf[..16], b"shader_cache.bin");
        assert_eq!(buf[16], 0);
        assert_eq!(u32::from_le_bytes(buf[0x304..0x308].try_into().unwrap()), 1);
        assert_eq!(i64::from_le_bytes(buf[0x308..0x310].try_into().unwrap()), 0x1234_5678_9ABC);

        let dir_child = RomFsDirChild { name: String::from("Shaders"), is_dir: true, file_size: 999 };
        write_dir_entry_record(&mut buf, &dir_child);
        assert_eq!(u32::from_le_bytes(buf[0x304..0x308].try_into().unwrap()), 0);
        assert_eq!(i64::from_le_bytes(buf[0x308..0x310].try_into().unwrap()), 0);
    }

    #[test]
    fn close_directory_drops_entries_outside_dirs_lock() {
        let handle = {
            let mut dirs = DIRS.lock();
            let slot = DirSlot {
                used: true,
                entries: alloc::vec![
                    RomFsDirChild { name: String::from("a.bin"), is_dir: false, file_size: 16 },
                    RomFsDirChild { name: String::from("sub"), is_dir: true, file_size: 0 },
                ],
                pos: 1,
            };
            dirs.push(slot);
            dirs.len() as u64
        };
        unsafe {
            let mut cnt = 0i64;
            assert_eq!(shim_fs_GetDirectoryEntryCount(&mut cnt, handle), RES_OK);
            assert_eq!(cnt, 2);
            shim_fs_CloseDirectory(handle);
            assert_ne!(shim_fs_GetDirectoryEntryCount(&mut cnt, handle), RES_OK);
        }
        assert!(!DIRS.is_locked());
    }
}
