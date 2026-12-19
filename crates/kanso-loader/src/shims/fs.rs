#![allow(dead_code, non_snake_case)]

use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_void};
use core::fmt::Write as _;
use core::sync::atomic::Ordering;

use crate::elf_link::Linker;
use crate::ffi_switch::{
    __errno, arm_get_system_tick, close, fstat, fsync, ftruncate, lseek, open, read, s_isdir, stat, svcSleepThread,
    unlink, write, AccountUid, CStat, KansoGameRuntimeConfig, EACCES, EEXIST, ENOENT, O_CREAT, O_RDONLY, O_RDWR,
    O_TRUNC, RES_FS_ACCESS_DENIED, RES_FS_ALREADY_EXISTS, RES_FS_INVALID_ARG, RES_FS_NOT_FOUND, RES_OK,
    RES_OS_OUT_OF_MEMORY, SEEK_SET,
};
use crate::prof::{
    set_last_open, SpinLock, StackBuf, BOOT_DONE, PROF_FS_BYTES, PROF_FS_CALLS, PROF_FS_TICKS, PROF_IN_FS,
    PROF_OPEN_CALLS,
};
use crate::romfs::{RomFsIndex, RomFsRead};
use crate::shims::core::{
    ensure_dir_tree, ensure_parent_dir, kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_locked,
};
use crate::shims::{is_mod_romfs_file_disabled, runtime_cfg_copy, runtime_mod_romfs_dirs};

pub const ROMFS_CACHE_BLOCK: usize = 128 * 1024;
pub const ROMFS_CACHE_SLOTS: usize = 16;

pub struct RomfsCacheSlot {
    pub valid: bool,
    pub base_off: u64,
    pub len: usize,
    pub lru: u64,
    pub data: alloc::boxed::Box<[u8]>,
}

impl RomfsCacheSlot {
    fn new() -> Self {
        Self { valid: false, base_off: 0, len: 0, lru: 0, data: alloc::vec![0u8; ROMFS_CACHE_BLOCK].into_boxed_slice() }
    }
}

pub struct RomFsCache {
    slots: Vec<RomfsCacheSlot>,
    lru_seq: u64,
}

impl RomFsCache {
    pub fn new() -> Self {
        let mut slots = Vec::with_capacity(ROMFS_CACHE_SLOTS);
        for _ in 0..ROMFS_CACHE_SLOTS {
            slots.push(RomfsCacheSlot::new());
        }
        Self { slots, lru_seq: 0 }
    }

    /// Reads `[abs_off, abs_off + out.len())` purely from already-cached 128 KiB blocks.
    /// Never modifies `out` or performs I/O on a miss.
    pub fn try_read_hit(&mut self, abs_off: u64, out: &mut [u8]) -> bool {
        if out.is_empty() || out.len() > ROMFS_CACHE_BLOCK {
            return false;
        }
        let want = out.len();
        let Some(end) = abs_off.checked_add(want as u64) else {
            return false;
        };
        let mask = !((ROMFS_CACHE_BLOCK as u64) - 1);
        let b0 = abs_off & mask;
        let b1 = (end - 1) & mask;
        if b0 == b1 {
            let mut hit_idx = None;
            for (i, c) in self.slots.iter().enumerate() {
                if c.valid && c.base_off == b0 && end <= b0 + c.len as u64 {
                    hit_idx = Some(i);
                    break;
                }
            }
            let Some(i) = hit_idx else {
                return false;
            };
            self.lru_seq += 1;
            let seq = self.lru_seq;
            let c = &mut self.slots[i];
            c.lru = seq;
            let off_in = (abs_off - b0) as usize;
            out.copy_from_slice(&c.data[off_in..off_in + want]);
            return true;
        }

        let mut idx0 = None;
        let mut idx1 = None;
        for (i, c) in self.slots.iter().enumerate() {
            if !c.valid {
                continue;
            }
            if c.base_off == b0 && c.len == ROMFS_CACHE_BLOCK {
                idx0 = Some(i);
            } else if c.base_off == b1 && end <= b1 + c.len as u64 {
                idx1 = Some(i);
            }
        }
        let (Some(i0), Some(i1)) = (idx0, idx1) else {
            return false;
        };
        self.lru_seq += 1;
        let seq = self.lru_seq;
        let off0 = (abs_off - b0) as usize;
        let take0 = ROMFS_CACHE_BLOCK - off0;
        out[..take0].copy_from_slice(&self.slots[i0].data[off0..ROMFS_CACHE_BLOCK]);
        out[take0..].copy_from_slice(&self.slots[i1].data[..want - take0]);
        self.slots[i0].lru = seq;
        self.slots[i1].lru = seq;
        true
    }

    pub fn read_with(
        &mut self,
        abs_off: u64,
        out: &mut [u8],
        mut fetch_block: impl FnMut(u64, &mut [u8]) -> isize,
        mut read_direct: impl FnMut(u64, &mut [u8]) -> isize,
    ) -> isize {
        if out.is_empty() {
            return 0;
        }
        if out.len() > ROMFS_CACHE_BLOCK {
            return read_direct(abs_off, out);
        }
        let want = out.len();
        let mask = !((ROMFS_CACHE_BLOCK as u64) - 1);
        let mut done = 0usize;
        let mut cur = abs_off;
        while done < want {
            let block_base = cur & mask;
            let off_in = (cur - block_base) as usize;
            let need_in_block = (want - done).min(ROMFS_CACHE_BLOCK - off_in);
            self.lru_seq += 1;
            let seq = self.lru_seq;
            let mut hit_idx = None;
            for (i, c) in self.slots.iter().enumerate() {
                if c.valid && c.base_off == block_base {
                    hit_idx = Some(i);
                    break;
                }
            }
            let idx = if let Some(i) = hit_idx {
                self.slots[i].lru = seq;
                i
            } else {
                let mut victim = 0usize;
                let mut best_lru = u64::MAX;
                for (i, c) in self.slots.iter().enumerate() {
                    if !c.valid {
                        victim = i;
                        break;
                    }
                    if c.lru < best_lru {
                        best_lru = c.lru;
                        victim = i;
                    }
                }
                let got = fetch_block(block_base, &mut self.slots[victim].data[..]);
                if got <= 0 {
                    return if done == 0 { got } else { done as isize };
                }
                let slot = &mut self.slots[victim];
                slot.valid = true;
                slot.base_off = block_base;
                slot.len = (got as usize).min(ROMFS_CACHE_BLOCK);
                slot.lru = seq;
                victim
            };
            let slot = &self.slots[idx];
            if off_in >= slot.len {
                break;
            }
            let take = need_in_block.min(slot.len - off_in);
            out[done..done + take].copy_from_slice(&slot.data[off_in..off_in + take]);
            done += take;
            cur += take as u64;
            if take < need_in_block {
                break;
            }
        }
        done as isize
    }
}

pub struct RomFsState {
    pub fd: c_int,
    pub index: RomFsIndex,
    pub cache: RomFsCache,
}

#[derive(Clone, Copy)]
pub struct FileSlot {
    pub used: bool,
    pub is_romfs: bool,
    pub fd: c_int,
    pub data_offset: u64,
    pub size: i64,
    pub mode: i32,
}

impl FileSlot {
    const fn empty() -> Self {
        Self { used: false, is_romfs: false, fd: -1, data_offset: 0, size: 0, mode: 0 }
    }
}

pub struct MountState {
    pub rom_mounted: bool,
    pub save_mounted: bool,
    pub cache_mounted: bool,
    pub cache_dir: [u8; 512],
    pub cache_dir_len: usize,
    pub cache_list_open: bool,
    pub cache_list_done: bool,
    pub temp_mounted: bool,
    pub temp_dir: [u8; 512],
    pub temp_dir_len: usize,
    pub temp_mount_name: [u8; 64],
    pub temp_mount_name_len: usize,
    /// The names the game gave to `nn::fs::MountRom` (for example `Content`). A path with one of these names
    /// is a path into the RomFS, like `rom:`.
    pub rom_names: [[u8; ROM_NAME_CAP]; ROM_NAME_SLOTS],
    pub rom_name_lens: [u8; ROM_NAME_SLOTS],
}

/// How many RomFS mount names are kept, and the longest one (the SDK's limit for a mount name is 15 bytes).
pub const ROM_NAME_SLOTS: usize = 4;
pub const ROM_NAME_CAP: usize = 32;

/// A mount name as the game gives it: without the colon and what follows.
fn mount_name_only(name: &[u8]) -> &[u8] {
    let end = name.iter().position(|&b| b == b':').unwrap_or(name.len());
    &name[..end]
}

impl MountState {
    const fn new() -> Self {
        Self {
            rom_mounted: false,
            save_mounted: false,
            cache_mounted: false,
            cache_dir: [0u8; 512],
            cache_dir_len: 0,
            cache_list_open: false,
            cache_list_done: false,
            temp_mounted: false,
            temp_dir: [0u8; 512],
            temp_dir_len: 0,
            temp_mount_name: [0u8; 64],
            temp_mount_name_len: 0,
            rom_names: [[0u8; ROM_NAME_CAP]; ROM_NAME_SLOTS],
            rom_name_lens: [0u8; ROM_NAME_SLOTS],
        }
    }

    /// True when `mount` names the RomFS: `rom`, `romfs`, or a name the game mounted it under.
    pub fn is_rom_name(&self, mount: &[u8]) -> bool {
        if mount.eq_ignore_ascii_case(b"rom") || mount.eq_ignore_ascii_case(b"romfs") {
            return true;
        }
        self.rom_names
            .iter()
            .zip(self.rom_name_lens.iter())
            .any(|(n, &len)| len > 0 && mount.eq_ignore_ascii_case(&n[..len as usize]))
    }

    /// Keeps `name` as a name of the RomFS. False when the name is empty, too long, or no slot is free.
    pub fn add_rom_name(&mut self, name: &[u8]) -> bool {
        let name = mount_name_only(name);
        if name.is_empty() || name.len() > ROM_NAME_CAP {
            return false;
        }
        if self.is_rom_name(name) {
            return true;
        }
        let Some(slot) = self.rom_name_lens.iter().position(|&len| len == 0) else {
            return false;
        };
        self.rom_names[slot][..name.len()].copy_from_slice(name);
        self.rom_name_lens[slot] = name.len() as u8;
        true
    }

    /// Forgets `name` as a name of the RomFS. True when it was one.
    pub fn remove_rom_name(&mut self, name: &[u8]) -> bool {
        let name = mount_name_only(name);
        let mut found = false;
        for (n, len) in self.rom_names.iter().zip(self.rom_name_lens.iter_mut()) {
            if *len > 0 && name.eq_ignore_ascii_case(&n[..*len as usize]) {
                *len = 0;
                found = true;
            }
        }
        found
    }
}

/// True when `mount` names the RomFS (see [`MountState::is_rom_name`]). Takes the mount table's lock: do not
/// call it with that lock held.
pub fn is_rom_mount(mount: &[u8]) -> bool {
    MOUNTS.lock().is_rom_name(mount)
}

static ROMFS_STATE: SpinLock<Option<RomFsState>> = SpinLock::new_ranked(None, "ROMFS_STATE", 35);
static FILES: SpinLock<Vec<FileSlot>> = SpinLock::new_ranked(Vec::new(), "FILES", 35);
pub static MOUNTS: SpinLock<MountState> = SpinLock::new_ranked(MountState::new(), "MOUNTS", 35);

fn write_tid_subdir(dst: &mut [u8; 512], title_id: u64, sub: &str) -> usize {
    let mut sb = StackBuf::<512>::new();
    let _ = write!(sb, "sdmc:/kanso/{:016x}/{}", title_id, sub);
    let n = sb.len.min(dst.len() - 1);
    dst[..n].copy_from_slice(&sb.buf[..n]);
    dst[n] = 0;
    n
}

pub(crate) struct FdReader {
    pub(crate) fd: c_int,
}

impl RomFsRead for FdReader {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, ()> {
        unsafe {
            if lseek(self.fd, offset as i64, SEEK_SET) < 0 {
                return Err(());
            }
            let r = read(self.fd, buf.as_mut_ptr() as *mut c_void, buf.len());
            if r < 0 {
                Err(())
            } else {
                Ok(r as usize)
            }
        }
    }
}

/// # Safety
/// `ptr` must be null or point to a valid NUL-terminated buffer readable up to `max_len` bytes.
pub unsafe fn cstr_bytes<'a>(ptr: *const c_char, max_len: usize) -> &'a [u8] {
    if ptr.is_null() {
        return &[];
    }
    let p = ptr.cast::<u8>();
    let mut n = 0usize;
    while n < max_len && *p.add(n) != 0 {
        n += 1;
    }
    core::slice::from_raw_parts(p, n)
}

pub fn fixed_cstr_bytes(arr: &[u8]) -> &[u8] {
    let n = arr.iter().position(|&b| b == 0).unwrap_or(arr.len());
    &arr[..n]
}

/// Split a Switch VFS path like `"rom:/a/b"` or `"save:foo"` into `(mount, rel)`.
/// Strips leading slashes on `rel`.
pub fn split_vfs_path(path: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = path.iter().position(|&b| b == b':')?;
    let mount = &path[..colon];
    if mount.is_empty() {
        return None;
    }
    let mut rel = &path[colon + 1..];
    while let Some((&first, rest)) = rel.split_first() {
        if first == b'/' || first == b'\\' {
            rel = rest;
        } else {
            break;
        }
    }
    Some((mount, rel))
}

pub fn join_path_to_buf(base: &[u8], rel: &[u8], out: &mut [u8]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    let base_trimmed = trim_trailing_slashes(base);
    let rel_trimmed = trim_leading_slashes(rel);
    let mut pos = 0usize;
    if !base_trimmed.is_empty() {
        if pos + base_trimmed.len() >= out.len() {
            return None;
        }
        out[pos..pos + base_trimmed.len()].copy_from_slice(base_trimmed);
        pos += base_trimmed.len();
    }
    if !rel_trimmed.is_empty() {
        if pos > 0 && out[pos - 1] != b'/' {
            if pos + 1 >= out.len() {
                return None;
            }
            out[pos] = b'/';
            pos += 1;
        }
        if pos + rel_trimmed.len() >= out.len() {
            return None;
        }
        for &b in rel_trimmed {
            out[pos] = if b == b'\\' { b'/' } else { b };
            pos += 1;
        }
    }
    out[pos] = 0;
    Some(pos)
}

fn trim_trailing_slashes(s: &[u8]) -> &[u8] {
    let mut end = s.len();
    while end > 0 && (s[end - 1] == b'/' || s[end - 1] == b'\\') {
        if end >= 2 && s[end - 2] == b':' {
            break;
        }
        end -= 1;
    }
    &s[..end]
}

fn trim_leading_slashes(s: &[u8]) -> &[u8] {
    let mut start = 0usize;
    while start < s.len() && (s[start] == b'/' || s[start] == b'\\') {
        start += 1;
    }
    &s[start..]
}

/// Resolve a VFS path onto an SD-card path into `out` (NUL-terminated).
/// Note: for `"rom:"`, returns `mod_romfs_dir` override path if configured (caller checks `stat` / RomFS fallback).
pub fn resolve_sd_path(cfg: &KansoGameRuntimeConfig, cache_dir: &[u8], path: &[u8], out: &mut [u8]) -> Option<usize> {
    if path.is_empty() || out.is_empty() {
        return None;
    }
    if let Some((mount, rel)) = split_vfs_path(path) {
        if is_rom_mount(mount) {
            let mod_dir = fixed_cstr_bytes(&cfg.mod_romfs_dir);
            if mod_dir.is_empty() {
                return None;
            }
            return join_path_to_buf(mod_dir, rel, out);
        }
        if mount.eq_ignore_ascii_case(b"save") {
            let save_dir = fixed_cstr_bytes(&cfg.save_dir);
            if save_dir.is_empty() {
                return None;
            }
            return join_path_to_buf(save_dir, rel, out);
        }
        if mount.eq_ignore_ascii_case(b"cache") {
            let cdir = if !cache_dir.is_empty() { cache_dir } else { b"sdmc:/kanso/cache" };
            return join_path_to_buf(cdir, rel, out);
        }
        if mount.eq_ignore_ascii_case(b"temp") || mount.eq_ignore_ascii_case(b"tmp") {
            let mut sb = StackBuf::<512>::new();
            let tdir: &[u8] = if cfg.title_id != 0 {
                let _ = write!(sb, "sdmc:/kanso/{:016x}/temp", cfg.title_id);
                sb.as_bytes()
            } else if let Some(prefix) = cache_dir.strip_suffix(b"/cache") {
                if let Ok(p_str) = core::str::from_utf8(prefix) {
                    let _ = write!(sb, "{}/temp", p_str);
                    sb.as_bytes()
                } else {
                    b"sdmc:/kanso/temp"
                }
            } else {
                b"sdmc:/kanso/temp"
            };
            return join_path_to_buf(tdir, rel, out);
        }
        if mount.eq_ignore_ascii_case(b"sdmc") {
            return join_path_to_buf(b"sdmc:/", rel, out);
        }
        // Unknown mount: fall back under save_dir if available
        let save_dir = fixed_cstr_bytes(&cfg.save_dir);
        if !save_dir.is_empty() {
            return join_path_to_buf(save_dir, rel, out);
        }
        return None;
    }

    if path[0] == b'/' {
        return join_path_to_buf(b"sdmc:/", &path[1..], out);
    }
    let save_dir = fixed_cstr_bytes(&cfg.save_dir);
    if !save_dir.is_empty() {
        return join_path_to_buf(save_dir, path, out);
    }
    None
}

fn resolve_sd_path_for_runtime(cfg: &KansoGameRuntimeConfig, path: &[u8], out: &mut [u8]) -> Option<usize> {
    let (cache_buf, cache_len, temp_mounted, temp_buf, temp_len, temp_name, temp_name_len) = {
        let m = MOUNTS.lock();
        (
            m.cache_dir,
            m.cache_dir_len,
            m.temp_mounted,
            m.temp_dir,
            m.temp_dir_len,
            m.temp_mount_name,
            m.temp_mount_name_len,
        )
    };
    if temp_mounted && temp_name_len > 0 && temp_len > 0 {
        if let Some((mount, rel)) = split_vfs_path(path) {
            if mount.eq_ignore_ascii_case(&temp_name[..temp_name_len]) {
                return join_path_to_buf(&temp_buf[..temp_len], rel, out);
            }
        }
    }
    resolve_sd_path(cfg, &cache_buf[..cache_len], path, out)
}

pub fn map_writable_sd_path(path: &[u8], for_create: bool, out: &mut [u8]) -> Option<usize> {
    if let Some((mount, _)) = split_vfs_path(path) {
        if is_rom_mount(mount) || crate::shims::sysdata_mount::is_mount(mount) {
            return None;
        }
    }
    let cfg = runtime_cfg_copy();
    let len = resolve_sd_path_for_runtime(&cfg, path, out)?;
    if for_create {
        unsafe {
            ensure_parent_dir(&out[..len]);
        }
    }
    Some(len)
}

pub fn errno_to_fs_res(err: c_int) -> u32 {
    match err {
        ENOENT => RES_FS_NOT_FOUND,
        EEXIST => RES_FS_ALREADY_EXISTS,
        EACCES => RES_FS_ACCESS_DENIED,
        _ => RES_FS_NOT_FOUND,
    }
}

/// # Safety
/// Must be called on a thread with valid newlib TLS (`KansoTlsGuard`).
pub unsafe fn current_errno_to_fs_res() -> u32 {
    let ep = __errno();
    if ep.is_null() {
        RES_FS_NOT_FOUND
    } else {
        errno_to_fs_res(*ep)
    }
}

pub fn with_romfs<R>(f: impl FnOnce(&mut RomFsState) -> R) -> Option<R> {
    let mut g = ROMFS_STATE.lock();
    g.as_mut().map(f)
}

/// Initialize RomFS index and default cache directory under `KansoTlsGuard`.
///
/// # Safety
/// Must be called under `KansoTlsGuard` during shim initialization.
pub unsafe fn fs_init() {
    let cfg = runtime_cfg_copy();
    let game_dir = fixed_cstr_bytes(&cfg.game_dir);

    {
        let mut m = MOUNTS.lock();
        m.cache_dir_len = write_tid_subdir(&mut m.cache_dir, cfg.title_id, "cache");
        m.temp_dir_len = write_tid_subdir(&mut m.temp_dir, cfg.title_id, "temp");
        m.rom_mounted = false;
        m.save_mounted = false;
        m.cache_mounted = false;
        m.temp_mounted = false;
        m.temp_mount_name_len = 0;
    }

    // Attempt to open `<game_dir>/romfs.bin`, else fallback `"romfs:/romfs.bin"` or `<game_dir>/romfs`
    let mut romfs_path = [0u8; 768];
    let mut fd: c_int = -1;
    if !game_dir.is_empty() {
        if let Some(len) = join_path_to_buf(game_dir, b"romfs.bin", &mut romfs_path) {
            fd = open(romfs_path.as_ptr() as *const c_char, O_RDONLY, 0u32);
            if fd >= 0 {
                log_rust_locked(format_args!(
                    "nnsdk_fs: indexing romfs.bin ({})",
                    core::str::from_utf8(&romfs_path[..len]).unwrap_or("")
                ));
            }
        }
    }
    if fd < 0 {
        fd = open(c"romfs:/romfs.bin".as_ptr().cast::<c_char>(), O_RDONLY, 0u32);
    }

    if fd >= 0 {
        let reader = FdReader { fd };
        match RomFsIndex::parse(&reader) {
            Ok(index) => {
                let cache = RomFsCache::new();
                {
                    let mut g = ROMFS_STATE.lock();
                    *g = Some(RomFsState { fd, index, cache });
                }
                log_rust_locked(format_args!("nnsdk_fs: RomFS index ready"));
            }
            Err(e) => {
                log_rust_locked(format_args!("nnsdk_fs: RomFS parse failed: {}", e));
                let _ = close(fd);
            }
        }
    }

    let save_dir = fixed_cstr_bytes(&cfg.save_dir);
    if !save_dir.is_empty() {
        ensure_dir_tree(save_dir);
    }
}

/// # Safety
/// Must be called under `KansoTlsGuard` during shutdown when no concurrent FS shims are running.
pub unsafe fn fs_shutdown_locked() {
    {
        let mut files = FILES.lock();
        for slot in files.iter_mut() {
            if slot.used && !slot.is_romfs && slot.fd >= 0 {
                let _ = close(slot.fd);
            }
            *slot = FileSlot::empty();
        }
        files.clear();
    }
    {
        let mut g = ROMFS_STATE.lock();
        if let Some(st) = g.take() {
            if st.fd >= 0 {
                let _ = close(st.fd);
            }
        }
    }
    crate::shims::sysdata_mount::unmount_all_locked();
}

fn alloc_file_slot(slot: FileSlot) -> u64 {
    let mut files = FILES.lock();
    for (idx, s) in files.iter_mut().enumerate() {
        if !s.used {
            *s = slot;
            return (idx + 1) as u64;
        }
    }
    files.push(slot);
    files.len() as u64
}

pub fn romfs_read_cached_locked(st: &mut RomFsState, abs_off: u64, out: &mut [u8]) -> isize {
    let fd = st.fd;
    st.cache.read_with(
        abs_off,
        out,
        |block_base, dst| unsafe {
            if lseek(fd, block_base as i64, SEEK_SET) < 0 {
                -1
            } else {
                read(fd, dst.as_mut_ptr() as *mut c_void, dst.len())
            }
        },
        |off, dst| unsafe {
            if lseek(fd, off as i64, SEEK_SET) < 0 {
                -1
            } else {
                read(fd, dst.as_mut_ptr() as *mut c_void, dst.len())
            }
        },
    )
}

/// Resolve a `rom:/...` path, checking `mod_romfs_dir` first, then `RomFsIndex`, then `<game_dir>/romfs/...`.
///
/// # Safety
/// Must be called under `KansoTlsGuard` when invoking libc/newlib FS syscalls.
pub unsafe fn try_open_romfs_entry(rel: &[u8]) -> Option<FileSlot> {
    let mut sd = [0u8; 768];
    if !is_mod_romfs_file_disabled(rel) {
        for m in runtime_mod_romfs_dirs() {
            if join_path_to_buf(&m, rel, &mut sd).is_some() {
                let fd = open(sd.as_ptr() as *const c_char, O_RDONLY, 0u32);
                if fd >= 0 {
                    let mut st = CStat::default();
                    if fstat(fd, &mut st) == 0 && !s_isdir(st.st_mode) {
                        return Some(FileSlot {
                            used: true,
                            is_romfs: false,
                            fd,
                            data_offset: 0,
                            size: st.st_size,
                            mode: 1,
                        });
                    }
                    let _ = close(fd);
                }
            }
        }
    }

    if let Ok(rel_str) = core::str::from_utf8(rel) {
        let g = ROMFS_STATE.lock();
        if let Some(ref st) = *g {
            if let Some(entry) = st.index.lookup_file(rel_str) {
                return Some(FileSlot {
                    used: true,
                    is_romfs: true,
                    fd: st.fd,
                    data_offset: entry.data_offset,
                    size: entry.size as i64,
                    mode: 1,
                });
            }
        }
    }

    // Fallback: raw extracted `<game_dir>/romfs/<rel>`
    let cfg = runtime_cfg_copy();
    let gdir = fixed_cstr_bytes(&cfg.game_dir);
    if !gdir.is_empty() {
        let mut rbase = [0u8; 512];
        if join_path_to_buf(gdir, b"romfs", &mut rbase).is_some() {
            let rlen = fixed_cstr_bytes(&rbase).len();
            if join_path_to_buf(&rbase[..rlen], rel, &mut sd).is_some() {
                let fd = open(sd.as_ptr() as *const c_char, O_RDONLY, 0u32);
                if fd >= 0 {
                    let mut st = CStat::default();
                    if fstat(fd, &mut st) == 0 && !s_isdir(st.st_mode) {
                        return Some(FileSlot {
                            used: true,
                            is_romfs: false,
                            fd,
                            data_offset: 0,
                            size: st.st_size,
                            mode: 1,
                        });
                    }
                    let _ = close(fd);
                }
            }
        }
    }

    None
}

// ---------------------------------------------------------------------------
// nn::fs shims
// ---------------------------------------------------------------------------

unsafe extern "C" fn shim_fs_QueryMountRomCacheSize(out_sz: *mut usize) -> u32 {
    if !out_sz.is_null() {
        *out_sz = 128 * 1024;
    }
    RES_OK
}

unsafe extern "C" fn shim_fs_QueryMountRomCacheSize_2(out_sz: *mut usize, _arg: u64) -> u32 {
    shim_fs_QueryMountRomCacheSize(out_sz)
}

unsafe extern "C" fn shim_fs_SetAllocator(_alloc: *const c_void, _free: *const c_void) {}

/// `nn::fs::MountRom(name, cache, size)`. The game chooses the name (`rom` is only the usual one): from here
/// on a path with this name is a path into the RomFS.
unsafe extern "C" fn shim_fs_MountRom(name: *const c_char, _cache: *mut c_void, _sz: usize) -> u32 {
    let name_b: &[u8] = if name.is_null() { b"" } else { cstr_bytes(name, ROM_NAME_CAP + 1) };
    let kept = {
        let mut m = MOUNTS.lock();
        m.rom_mounted = true;
        m.add_rom_name(name_b)
    };
    log_rust(format_args!(
        "nn::fs::MountRom(\"{}\") -> ok{}",
        core::str::from_utf8(name_b).unwrap_or("?"),
        if kept { "" } else { " (name not kept: empty, too long or no free slot)" }
    ));
    RES_OK
}

unsafe extern "C" fn shim_fs_MountRom_1(_name: *const c_char) -> u32 {
    shim_fs_MountRom(_name, core::ptr::null_mut(), 0)
}

unsafe extern "C" fn shim_fs_MountRom_4(_name: *const c_char, _app_id: u64, _cache: *mut c_void, _sz: usize) -> u32 {
    shim_fs_MountRom(_name, _cache, _sz)
}

unsafe extern "C" fn shim_fs_MountSaveData(_name: *const c_char, _uid: *const AccountUid) -> u32 {
    let guard = kanso_shims_tls_enter();
    let cfg = runtime_cfg_copy();
    let sdir = fixed_cstr_bytes(&cfg.save_dir);
    if !sdir.is_empty() {
        ensure_dir_tree(sdir);
    }
    MOUNTS.lock().save_mounted = true;
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_MountSaveData_val(_name: *const c_char, _u0: u64, _u1: u64) -> u32 {
    shim_fs_MountSaveData(_name, core::ptr::null())
}

unsafe extern "C" fn shim_fs_MountSaveData_app(_name: *const c_char, _app_id: u64, _uid: *const AccountUid) -> u32 {
    shim_fs_MountSaveData(_name, _uid)
}

unsafe extern "C" fn shim_fs_EnsureSaveData(_uid: *const AccountUid) -> u32 {
    RES_OK
}

unsafe extern "C" fn shim_fs_MountDeviceSaveData(name: *const c_char) -> u32 {
    shim_fs_MountSaveData(name, core::ptr::null())
}

unsafe extern "C" fn shim_fs_MountDeviceSaveData_app(name: *const c_char, _app_id: u64) -> u32 {
    shim_fs_MountSaveData(name, core::ptr::null())
}

unsafe extern "C" fn shim_fs_ExtendDeviceSaveData(_save_size: i64, _journal_size: i64) -> u32 {
    RES_OK
}

unsafe extern "C" fn shim_fs_GetDeviceSaveDataSize(out_save_size: *mut i64, out_journal_size: *mut i64) -> u32 {
    const DEFAULT_DEVICE_SAVE_SIZE: i64 = 64 << 20;
    if !out_save_size.is_null() {
        *out_save_size = DEFAULT_DEVICE_SAVE_SIZE;
    }
    if !out_journal_size.is_null() {
        *out_journal_size = DEFAULT_DEVICE_SAVE_SIZE;
    }
    RES_OK
}

unsafe extern "C" fn shim_fs_GetSaveDataSizeMax(out_save_size: *mut i64, out_journal_size: *mut i64) -> u32 {
    const DEFAULT_MAX_SAVE_SIZE: i64 = 256 << 20;
    if !out_save_size.is_null() {
        *out_save_size = DEFAULT_MAX_SAVE_SIZE;
    }
    if !out_journal_size.is_null() {
        *out_journal_size = DEFAULT_MAX_SAVE_SIZE;
    }
    RES_OK
}

unsafe extern "C" fn shim_fs_GetSaveDataRestoreFlag(out_flag: *mut bool, _name: *const c_char) -> u32 {
    if !out_flag.is_null() {
        *out_flag = false;
    }
    RES_OK
}

unsafe extern "C" fn shim_fs_SetPriorityOnCurrentThread(_priority: c_int) {}

/// `nn::fs::Unmount(name)`. A name the RomFS was mounted under stops being one; `rom` itself stays, and the
/// other mounts (save data, cache, temporary storage) keep their directories.
unsafe extern "C" fn shim_fs_Unmount(name: *const c_char) {
    if name.is_null() {
        return;
    }
    let name_b = cstr_bytes(name, ROM_NAME_CAP + 1);
    if crate::shims::aoc_mount::unmount(cstr_bytes(name, 64)) {
        return;
    }
    let sd_name = cstr_bytes(name, 64);
    if crate::shims::sysdata_mount::is_mount(sd_name) {
        let guard = kanso_shims_tls_enter();
        let _ = crate::shims::sysdata_mount::unmount_locked(sd_name);
        kanso_shims_tls_exit(guard);
        return;
    }
    let _ = MOUNTS.lock().remove_rom_name(name_b);
}
unsafe extern "C" fn shim_fs_Commit(_name: *const c_char) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_fs_Commit_opt(_name: *const c_char, _opt: *const c_void) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_fs_Commit_multi(_names: *const *const c_char, _count: c_int) -> u32 {
    RES_OK
}

unsafe extern "C" fn shim_fs_OpenFile(out_handle: *mut u64, path: *const c_char, mode: c_int) -> u32 {
    if out_handle.is_null() || path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    *out_handle = 0;

    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    PROF_OPEN_CALLS.fetch_add(1, Ordering::Relaxed);
    set_last_open(path_b);
    crate::trace_locked!(
        kanso_vk::trace_chan::Channel::Fs,
        "OpenFile {} mode={}",
        core::str::from_utf8(path_b).unwrap_or("?"),
        mode
    );

    if let Some((mount, rel)) = split_vfs_path(path_b) {
        if crate::shims::aoc_mount::is_mount(mount) {
            let r = if (mode & 2) != 0 {
                RES_FS_ACCESS_DENIED
            } else if let Some(slot) = crate::shims::aoc_mount::open_file(mount, rel) {
                *out_handle = alloc_file_slot(slot);
                RES_OK
            } else {
                RES_FS_NOT_FOUND
            };
            kanso_shims_tls_exit(guard);
            return r;
        }
        if crate::shims::sysdata_mount::is_mount(mount) {
            if (mode & 2) != 0 {
                kanso_shims_tls_exit(guard);
                return RES_FS_ACCESS_DENIED;
            }
            let mut sd_path = [0u8; 768];
            if crate::shims::sysdata_mount::resolve_path(mount, rel, &mut sd_path).is_none() {
                kanso_shims_tls_exit(guard);
                return RES_FS_NOT_FOUND;
            }
            let fd = open(sd_path.as_ptr() as *const c_char, O_RDONLY, 0u32);
            if fd < 0 {
                let rc = current_errno_to_fs_res();
                kanso_shims_tls_exit(guard);
                return rc;
            }
            let mut st = CStat::default();
            if fstat(fd, &mut st) != 0 || s_isdir(st.st_mode) {
                let _ = close(fd);
                kanso_shims_tls_exit(guard);
                return RES_FS_NOT_FOUND;
            }
            *out_handle =
                alloc_file_slot(FileSlot { used: true, is_romfs: false, fd, data_offset: 0, size: st.st_size, mode });
            kanso_shims_tls_exit(guard);
            return RES_OK;
        }
        if is_rom_mount(mount) {
            if (mode & 2) != 0 {
                kanso_shims_tls_exit(guard);
                return RES_FS_ACCESS_DENIED;
            }
            if let Some(slot) = try_open_romfs_entry(rel) {
                let h = alloc_file_slot(slot);
                *out_handle = h;
                kanso_shims_tls_exit(guard);
                return RES_OK;
            }
            kanso_shims_tls_exit(guard);
            return RES_FS_NOT_FOUND;
        }
    }

    let cfg = runtime_cfg_copy();
    let mut sd_path = [0u8; 768];
    if resolve_sd_path_for_runtime(&cfg, path_b, &mut sd_path).is_none() {
        kanso_shims_tls_exit(guard);
        return RES_FS_NOT_FOUND;
    }

    // OpenMode_AllowAppend (mode & 3 == 2 or 3) MUST open with O_RDWR, NEVER O_APPEND.
    let flags = match mode & 3 {
        1 => O_RDONLY,
        2 | 3 => O_RDWR,
        _ => O_RDONLY,
    };
    let fd = open(sd_path.as_ptr() as *const c_char, flags, 0o644u32);
    if fd < 0 {
        let rc = current_errno_to_fs_res();
        kanso_shims_tls_exit(guard);
        return rc;
    }
    let mut st = CStat::default();
    if fstat(fd, &mut st) != 0 || s_isdir(st.st_mode) {
        let _ = close(fd);
        kanso_shims_tls_exit(guard);
        return RES_FS_NOT_FOUND;
    }

    let h = alloc_file_slot(FileSlot { used: true, is_romfs: false, fd, data_offset: 0, size: st.st_size, mode });
    *out_handle = h;
    kanso_shims_tls_exit(guard);
    RES_OK
}

pub(crate) unsafe fn get_file_slot_copy(handle: u64) -> Option<(usize, FileSlot)> {
    if handle == 0 {
        return None;
    }
    let idx = (handle - 1) as usize;
    let files = FILES.lock();
    let s = *files.get(idx)?;
    if s.used {
        Some((idx, s))
    } else {
        None
    }
}

/// Largest piece `ReadFile` reads while holding the shim lock.
const READ_CHUNK: usize = 1 << 20;

/// Reads `want` bytes in pieces of at most `chunk`: `piece(done, n)` reads `n` bytes at `done` and
/// returns the count or a negative error. Stops at a short read (end of file). Returns the bytes
/// read, or -1 when the first piece fails (a later failure returns what was read before it).
fn read_in_pieces(want: usize, chunk: usize, mut piece: impl FnMut(usize, usize) -> isize) -> isize {
    let mut done = 0usize;
    while done < want {
        let n = (want - done).min(chunk);
        let r = piece(done, n);
        if r < 0 {
            return if done == 0 { -1 } else { done as isize };
        }
        done += r as usize;
        if (r as usize) < n {
            break;
        }
    }
    done as isize
}

unsafe extern "C" fn shim_fs_ReadFile_6_opt(
    out_read: *mut usize,
    handle: u64,
    offset: i64,
    buffer: *mut c_void,
    size: usize,
    _option: *const c_void,
) -> u32 {
    if !out_read.is_null() {
        *out_read = 0;
    }
    if offset < 0 || (size > 0 && buffer.is_null()) {
        return RES_FS_INVALID_ARG;
    }
    let Some((_, slot)) = get_file_slot_copy(handle) else {
        return RES_FS_INVALID_ARG;
    };
    if size == 0 || offset >= slot.size {
        return RES_OK;
    }

    let avail = (slot.size - offset) as usize;
    let want = size.min(avail);
    if want == 0 {
        return RES_OK;
    }

    if slot.is_romfs && want <= ROMFS_CACHE_BLOCK {
        let out_slice = core::slice::from_raw_parts_mut(buffer as *mut u8, want);
        let hit = {
            let mut g = ROMFS_STATE.lock();
            g.as_mut().is_some_and(|st| st.cache.try_read_hit(slot.data_offset + offset as u64, out_slice))
        };
        if hit {
            PROF_FS_CALLS.fetch_add(1, Ordering::Relaxed);
            PROF_FS_BYTES.fetch_add(want as u64, Ordering::Relaxed);
            if !out_read.is_null() {
                *out_read = want;
            }
            return RES_OK;
        }
    }

    if !BOOT_DONE.load(Ordering::Acquire) && want >= 262_144 {
        svcSleepThread(1_000_000);
    }

    // Read in pieces and give the shim lock back after each one: a single read of a large asset
    // (Octopath Traveler II reads its 449 MB music bank in very large blocks) otherwise holds the
    // lock for many seconds and stalls every other game thread, audio included.
    let got = read_in_pieces(want, READ_CHUNK, |done, n| {
        let guard = kanso_shims_tls_enter();
        PROF_IN_FS.fetch_add(1, Ordering::Relaxed);
        let t0 = arm_get_system_tick();
        let piece = core::slice::from_raw_parts_mut((buffer as *mut u8).add(done), n);
        let off = offset as u64 + done as u64;
        let r = if slot.is_romfs {
            let mut g = ROMFS_STATE.lock();
            if let Some(ref mut st) = *g {
                romfs_read_cached_locked(st, slot.data_offset + off, piece)
            } else {
                -1
            }
        } else if lseek(slot.fd, (slot.data_offset + off) as i64, SEEK_SET) < 0 {
            -1
        } else {
            read(slot.fd, piece.as_mut_ptr() as *mut c_void, n)
        };
        PROF_FS_TICKS.fetch_add(arm_get_system_tick().wrapping_sub(t0), Ordering::Relaxed);
        PROF_FS_CALLS.fetch_add(1, Ordering::Relaxed);
        if r > 0 {
            PROF_FS_BYTES.fetch_add(r as u64, Ordering::Relaxed);
        }
        PROF_IN_FS.fetch_sub(1, Ordering::Relaxed);
        kanso_shims_tls_exit(guard);
        r
    });

    if got < 0 {
        return RES_FS_NOT_FOUND;
    }
    if !out_read.is_null() {
        *out_read = got as usize;
    }
    RES_OK
}

unsafe extern "C" fn shim_fs_ReadFile_4(handle: u64, offset: i64, buffer: *mut c_void, size: usize) -> u32 {
    let mut dummy = 0usize;
    shim_fs_ReadFile_6_opt(&mut dummy, handle, offset, buffer, size, core::ptr::null())
}

unsafe extern "C" fn shim_fs_ReadFile_5_out(
    out_read: *mut usize,
    handle: u64,
    offset: i64,
    buffer: *mut c_void,
    size: usize,
) -> u32 {
    shim_fs_ReadFile_6_opt(out_read, handle, offset, buffer, size, core::ptr::null())
}

unsafe extern "C" fn shim_fs_ReadFile_5_opt(
    handle: u64,
    offset: i64,
    buffer: *mut c_void,
    size: usize,
    option: *const c_void,
) -> u32 {
    let mut dummy = 0usize;
    shim_fs_ReadFile_6_opt(&mut dummy, handle, offset, buffer, size, option)
}

unsafe extern "C" fn shim_fs_GetFileSize(out_size: *mut i64, handle: u64) -> u32 {
    if out_size.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let Some((_, slot)) = get_file_slot_copy(handle) else {
        return RES_FS_INVALID_ARG;
    };
    *out_size = slot.size;
    RES_OK
}

unsafe extern "C" fn shim_fs_CloseFile(handle: u64) {
    if handle == 0 {
        return;
    }
    let idx = (handle - 1) as usize;
    let slot = {
        let mut files = FILES.lock();
        let Some(s) = files.get_mut(idx) else {
            return;
        };
        if !s.used {
            return;
        }
        let copy = *s;
        *s = FileSlot::empty();
        copy
    };
    if !slot.is_romfs && slot.fd >= 0 {
        let guard = kanso_shims_tls_enter();
        let _ = close(slot.fd);
        kanso_shims_tls_exit(guard);
    }
}

unsafe extern "C" fn shim_fs_CreateFile(path: *const c_char, size: i64) -> u32 {
    if path.is_null() || size < 0 {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    let mut sd_path = [0u8; 768];
    if map_writable_sd_path(path_b, true, &mut sd_path).is_none() {
        kanso_shims_tls_exit(guard);
        return RES_FS_ACCESS_DENIED;
    }
    let mut st = CStat::default();
    if stat(sd_path.as_ptr() as *const c_char, &mut st) == 0 {
        kanso_shims_tls_exit(guard);
        return RES_FS_ALREADY_EXISTS;
    }
    let fd = open(sd_path.as_ptr() as *const c_char, O_RDWR | O_CREAT | O_TRUNC, 0o644u32);
    if fd < 0 {
        let rc = current_errno_to_fs_res();
        kanso_shims_tls_exit(guard);
        return rc;
    }
    if size > 0 {
        let _ = ftruncate(fd, size);
    }
    let _ = close(fd);
    kanso_shims_tls_exit(guard);
    RES_OK
}

fn set_file_slot_size(idx: usize, new_size: i64, only_grow: bool) {
    let mut files = FILES.lock();
    if let Some(s) = files.get_mut(idx) {
        if s.used && (!only_grow || new_size > s.size) {
            s.size = new_size;
        }
    }
}

unsafe extern "C" fn shim_fs_WriteFile(
    handle: u64,
    offset: i64,
    buffer: *const c_void,
    size: usize,
    _option: *const c_void,
) -> u32 {
    if offset < 0 || (size > 0 && buffer.is_null()) {
        return RES_FS_INVALID_ARG;
    }
    let Some((idx, slot)) = get_file_slot_copy(handle) else {
        return RES_FS_INVALID_ARG;
    };
    if slot.is_romfs || slot.fd < 0 || (slot.mode & 2) == 0 {
        return RES_FS_ACCESS_DENIED;
    }
    if size == 0 {
        return RES_OK;
    }

    let guard = kanso_shims_tls_enter();
    if lseek(slot.fd, offset, SEEK_SET) < 0 {
        let rc = current_errno_to_fs_res();
        kanso_shims_tls_exit(guard);
        return rc;
    }
    let mut written = 0usize;
    let src = buffer as *const u8;
    while written < size {
        let w = write(slot.fd, src.add(written) as *const c_void, size - written);
        if w < 0 {
            let rc = current_errno_to_fs_res();
            kanso_shims_tls_exit(guard);
            return rc;
        }
        if w == 0 {
            break;
        }
        written += w as usize;
    }
    let end_off = offset.saturating_add(written as i64);
    if end_off > slot.size {
        set_file_slot_size(idx, end_off, true);
    }
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_FlushFile(handle: u64) -> u32 {
    let Some((_, slot)) = get_file_slot_copy(handle) else {
        return RES_FS_INVALID_ARG;
    };
    if slot.is_romfs || slot.fd < 0 {
        return RES_OK;
    }
    let guard = kanso_shims_tls_enter();
    let _ = fsync(slot.fd);
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_SetFileSize(handle: u64, size: i64) -> u32 {
    if size < 0 {
        return RES_FS_INVALID_ARG;
    }
    let Some((idx, slot)) = get_file_slot_copy(handle) else {
        return RES_FS_INVALID_ARG;
    };
    if slot.is_romfs || (slot.mode & 2) == 0 {
        return RES_FS_ACCESS_DENIED;
    }
    let guard = kanso_shims_tls_enter();
    if ftruncate(slot.fd, size) != 0 {
        let rc = current_errno_to_fs_res();
        kanso_shims_tls_exit(guard);
        return rc;
    }
    set_file_slot_size(idx, size, false);
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_DeleteFile(path: *const c_char) -> u32 {
    if path.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let path_b = cstr_bytes(path, 512);
    let mut sd_path = [0u8; 768];
    if map_writable_sd_path(path_b, false, &mut sd_path).is_none() {
        kanso_shims_tls_exit(guard);
        return RES_FS_ACCESS_DENIED;
    }
    let rc = if unlink(sd_path.as_ptr() as *const c_char) == 0 { RES_OK } else { current_errno_to_fs_res() };
    kanso_shims_tls_exit(guard);
    rc
}

unsafe extern "C" fn shim_fs_OpenCacheStorageList(out_h: *mut u64) -> u32 {
    if out_h.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let mut m = MOUNTS.lock();
    m.cache_list_open = true;
    m.cache_list_done = false;
    *out_h = 1;
    RES_OK
}

unsafe extern "C" fn shim_fs_ReadCacheStorageList(
    out_cnt: *mut c_int,
    out_info: *mut u8,
    _handle: u64,
    max_cnt: c_int,
) -> u32 {
    if out_cnt.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let mut m = MOUNTS.lock();
    if !m.cache_list_open || m.cache_list_done || max_cnt <= 0 || out_info.is_null() {
        *out_cnt = 0;
        return RES_OK;
    }
    m.cache_list_done = true;
    core::ptr::write_bytes(out_info, 0, 16);
    *out_cnt = 1;
    RES_OK
}

unsafe extern "C" fn shim_fs_CloseCacheStorageList(_handle: u64) {
    let mut m = MOUNTS.lock();
    m.cache_list_open = false;
}

unsafe extern "C" fn shim_fs_MountCacheStorage(_name: *const c_char, index: c_int) -> u32 {
    let guard = kanso_shims_tls_enter();
    let cfg = runtime_cfg_copy();
    {
        let mut m = MOUNTS.lock();
        let mut sb = StackBuf::<512>::new();
        if index <= 0 {
            let _ = write!(sb, "sdmc:/kanso/{:016x}/cache", cfg.title_id);
        } else {
            let _ = write!(sb, "sdmc:/kanso/{:016x}/cache_{}", cfg.title_id, index);
        }
        let n = sb.len.min(m.cache_dir.len() - 1);
        m.cache_dir[..n].copy_from_slice(&sb.buf[..n]);
        m.cache_dir[n] = 0;
        m.cache_dir_len = n;
        m.cache_mounted = true;
        ensure_dir_tree(&m.cache_dir[..n]);
    }
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_MountCacheStorage_1(name: *const c_char) -> u32 {
    shim_fs_MountCacheStorage(name, 0)
}

unsafe extern "C" fn shim_fs_CreateCacheStorage(_idx: c_int, _sz: i64, _jsz: i64) -> u32 {
    let guard = kanso_shims_tls_enter();
    let (buf, len) = {
        let m = MOUNTS.lock();
        (m.cache_dir, m.cache_dir_len)
    };
    if len > 0 {
        ensure_dir_tree(&buf[..len]);
    }
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_DeleteCacheStorage(_idx: c_int) -> u32 {
    RES_OK
}
unsafe extern "C" fn shim_fs_CacheUnsupported() -> u32 {
    RES_FS_NOT_FOUND
}
unsafe extern "C" fn shim_fs_NoopOk() -> u32 {
    let _ = RES_OS_OUT_OF_MEMORY;
    RES_OK
}

unsafe extern "C" fn shim_fs_QueryMountAddOnContentCacheSize(out_sz: *mut usize, _idx: c_int) -> u32 {
    if !out_sz.is_null() {
        *out_sz = 0;
    }
    RES_OK
}

unsafe extern "C" fn shim_fs_QueryMountAddOnContentCacheSize_3(out_sz: *mut usize, _app_id: u64, idx: c_int) -> u32 {
    shim_fs_QueryMountAddOnContentCacheSize(out_sz, idx)
}

unsafe extern "C" fn shim_fs_MountAddOnContent(
    name: *const c_char,
    idx: c_int,
    _cache: *mut c_void,
    _sz: usize,
) -> u32 {
    if name.is_null() || idx <= 0 {
        return RES_FS_NOT_FOUND;
    }
    let guard = kanso_shims_tls_enter();
    let r = crate::shims::aoc_mount::mount(cstr_bytes(name, 64), idx as u32);
    kanso_shims_tls_exit(guard);
    r
}

unsafe extern "C" fn shim_fs_MountAddOnContent_5(
    name: *const c_char,
    _app_id: u64,
    idx: c_int,
    cache: *mut c_void,
    sz: usize,
) -> u32 {
    shim_fs_MountAddOnContent(name, idx, cache, sz)
}

unsafe extern "C" fn shim_fs_QueryMountSystemDataCacheSize(out_sz: *mut usize, _data_id: u64) -> u32 {
    if !out_sz.is_null() {
        *out_sz = 0;
    }
    RES_OK
}

unsafe extern "C" fn shim_fs_MountSystemData(
    name: *const c_char,
    data_id: u64,
    _cache: *mut c_void,
    _sz: usize,
) -> u32 {
    if name.is_null() {
        return RES_FS_INVALID_ARG;
    }
    let guard = kanso_shims_tls_enter();
    let rc = crate::shims::sysdata_mount::mount_locked(cstr_bytes(name, 64), data_id);
    kanso_shims_tls_exit(guard);
    rc
}

unsafe extern "C" fn shim_fs_MountSystemData_2(name: *const c_char, data_id: u64) -> u32 {
    shim_fs_MountSystemData(name, data_id, core::ptr::null_mut(), 0)
}

unsafe extern "C" fn shim_fs_MountTemporaryStorage(name: *const c_char) -> u32 {
    let guard = kanso_shims_tls_enter();
    let cfg = runtime_cfg_copy();
    let name_b = cstr_bytes(name, 63);
    let trimmed = name_b.strip_suffix(b":").unwrap_or(name_b);
    {
        let mut m = MOUNTS.lock();
        let n = write_tid_subdir(&mut m.temp_dir, cfg.title_id, "temp");
        m.temp_dir_len = n;
        let mlen = trimmed.len().min(m.temp_mount_name.len() - 1);
        m.temp_mount_name[..mlen].copy_from_slice(&trimmed[..mlen]);
        m.temp_mount_name[mlen] = 0;
        m.temp_mount_name_len = mlen;
        m.temp_mounted = true;
        ensure_dir_tree(&m.temp_dir[..n]);
    }
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_CreateTemporaryStorage(_sz: i64, _work_sz: i64) -> u32 {
    let guard = kanso_shims_tls_enter();
    let cfg = runtime_cfg_copy();
    let (mut buf, mut len) = {
        let m = MOUNTS.lock();
        (m.temp_dir, m.temp_dir_len)
    };
    if len == 0 {
        len = write_tid_subdir(&mut buf, cfg.title_id, "temp");
    }
    ensure_dir_tree(&buf[..len]);
    kanso_shims_tls_exit(guard);
    RES_OK
}

unsafe extern "C" fn shim_fs_QueryMountTemporaryStorageSize(out_sz: *mut usize) -> u32 {
    if !out_sz.is_null() {
        *out_sz = 0;
    }
    RES_OK
}

pub fn register_fs(linker: &mut Linker) {
    let mut reg = |sym: &str, addr: usize| {
        linker.register_shim(sym, addr);
    };

    reg("_ZN2nn2fs22QueryMountRomCacheSizeEPm", shim_fs_QueryMountRomCacheSize as *const () as usize);
    reg("_ZN2nn2fs23QueryMountRomCacheSizeEPm", shim_fs_QueryMountRomCacheSize as *const () as usize);
    reg(
        "_ZN2nn2fs22QueryMountRomCacheSizeEPmNS_13ApplicationIdE",
        shim_fs_QueryMountRomCacheSize_2 as *const () as usize,
    );
    reg("_ZN2nn2fs22QueryMountRomCacheSizeEPmi", shim_fs_QueryMountRomCacheSize_2 as *const () as usize);
    reg("_ZN2nn2fs12SetAllocatorEPFPvmEPFvS1_mE", shim_fs_SetAllocator as *const () as usize);
    reg("_ZN2nn2fs8MountRomEPKcPvm", shim_fs_MountRom as *const () as usize);
    reg("_ZN2nn2fs8MountRomEPKc", shim_fs_MountRom_1 as *const () as usize);
    reg("_ZN2nn2fs8MountRomEPKciPvm", shim_fs_MountRom_4 as *const () as usize);
    reg("_ZN2nn2fs8MountRomEPKcNS_13ApplicationIdEPvm", shim_fs_MountRom_4 as *const () as usize);
    reg("_ZN2nn2fs13MountSaveDataEPKcRKNS_7account3UidE", shim_fs_MountSaveData as *const () as usize);
    reg("_ZN2nn2fs13MountSaveDataEPKcNS0_6UserIdE", shim_fs_MountSaveData_val as *const () as usize);
    reg(
        "_ZN2nn2fs13MountSaveDataEPKcNS_13ApplicationIdERKNS_7account3UidE",
        shim_fs_MountSaveData_app as *const () as usize,
    );
    reg(
        "_ZN2nn2fs13MountSaveDataEPKcNS_3ncm13ApplicationIdENS0_6UserIdE",
        shim_fs_MountSaveData_app as *const () as usize,
    );
    reg("_ZN2nn2fs21MountSaveDataReadOnlyEPKcRKNS_7account3UidE", shim_fs_MountSaveData as *const () as usize);
    reg(
        "_ZN2nn2fs21MountSaveDataReadOnlyEPKcNS_13ApplicationIdERKNS_7account3UidE",
        shim_fs_MountSaveData_app as *const () as usize,
    );
    reg(
        "_ZN2nn2fs21MountSaveDataReadOnlyEPKcNS_3ncm13ApplicationIdENS0_6UserIdE",
        shim_fs_MountSaveData_app as *const () as usize,
    );
    reg("_ZN2nn2fs14EnsureSaveDataERKNS_7account3UidE", shim_fs_EnsureSaveData as *const () as usize);
    reg("_ZN2nn2fs19MountDeviceSaveDataEPKc", shim_fs_MountDeviceSaveData as *const () as usize);
    reg("_ZN2nn2fs19MountDeviceSaveDataEPKcNS_13ApplicationIdE", shim_fs_MountDeviceSaveData_app as *const () as usize);
    reg(
        "_ZN2nn2fs19MountDeviceSaveDataEPKcNS_3ncm13ApplicationIdE",
        shim_fs_MountDeviceSaveData_app as *const () as usize,
    );
    reg("_ZN2nn2fs20ExtendDeviceSaveDataEll", shim_fs_ExtendDeviceSaveData as *const () as usize);
    reg("_ZN2nn2fs21GetDeviceSaveDataSizeEPlS1_", shim_fs_GetDeviceSaveDataSize as *const () as usize);
    reg("_ZN2nn2fs18GetSaveDataSizeMaxEPlS1_", shim_fs_GetSaveDataSizeMax as *const () as usize);
    reg("_ZN2nn2fs22GetSaveDataRestoreFlagEPbPKc", shim_fs_GetSaveDataRestoreFlag as *const () as usize);
    reg(
        "_ZN2nn2fs26SetPriorityOnCurrentThreadENS0_8PriorityE",
        shim_fs_SetPriorityOnCurrentThread as *const () as usize,
    );
    reg("_ZN2nn2fs7UnmountEPKc", shim_fs_Unmount as *const () as usize);
    reg("_ZN2nn2fs6CommitEPKc", shim_fs_Commit as *const () as usize);
    reg("_ZN2nn2fs6CommitEPKcRKNS0_12CommitOptionE", shim_fs_Commit_opt as *const () as usize);
    reg("_ZN2nn2fs6CommitEPKPKci", shim_fs_Commit_multi as *const () as usize);
    reg("_ZN2nn2fs14CommitSaveDataEPKc", shim_fs_Commit as *const () as usize);
    reg("_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci", shim_fs_OpenFile as *const () as usize);
    reg("_ZN2nn2fs8ReadFileENS0_10FileHandleElPvm", shim_fs_ReadFile_4 as *const () as usize);
    reg("_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm", shim_fs_ReadFile_5_out as *const () as usize);
    reg("_ZN2nn2fs8ReadFileENS0_10FileHandleElPvmRKNS0_10ReadOptionE", shim_fs_ReadFile_5_opt as *const () as usize);
    reg("_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvmRKNS0_10ReadOptionE", shim_fs_ReadFile_6_opt as *const () as usize);
    reg("_ZN2nn2fs11GetFileSizeEPlNS0_10FileHandleE", shim_fs_GetFileSize as *const () as usize);
    reg("_ZN2nn2fs9CloseFileENS0_10FileHandleE", shim_fs_CloseFile as *const () as usize);
    reg("_ZN2nn2fs10CreateFileEPKcl", shim_fs_CreateFile as *const () as usize);
    reg("_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvm", shim_fs_WriteFile as *const () as usize);
    reg("_ZN2nn2fs9WriteFileENS0_10FileHandleElPKvmRKNS0_11WriteOptionE", shim_fs_WriteFile as *const () as usize);
    reg("_ZN2nn2fs9FlushFileENS0_10FileHandleE", shim_fs_FlushFile as *const () as usize);
    reg("_ZN2nn2fs11SetFileSizeENS0_10FileHandleEl", shim_fs_SetFileSize as *const () as usize);
    reg("_ZN2nn2fs10DeleteFileEPKc", shim_fs_DeleteFile as *const () as usize);
    reg(
        "_ZN2nn2fs20OpenCacheStorageListEPNS0_22CacheStorageListHandleE",
        shim_fs_OpenCacheStorageList as *const () as usize,
    );
    reg(
        "_ZN2nn2fs20ReadCacheStorageListEPiPNS0_16CacheStorageInfoENS0_22CacheStorageListHandleEi",
        shim_fs_ReadCacheStorageList as *const () as usize,
    );
    reg(
        "_ZN2nn2fs21CloseCacheStorageListENS0_22CacheStorageListHandleE",
        shim_fs_CloseCacheStorageList as *const () as usize,
    );
    reg("_ZN2nn2fs17MountCacheStorageEPKci", shim_fs_MountCacheStorage as *const () as usize);
    reg("_ZN2nn2fs17MountCacheStorageEPKc", shim_fs_MountCacheStorage_1 as *const () as usize);
    reg("_ZN2nn2fs18CreateCacheStorageEill", shim_fs_CreateCacheStorage as *const () as usize);
    reg("_ZN2nn2fs18DeleteCacheStorageEi", shim_fs_DeleteCacheStorage as *const () as usize);
    reg("_ZN2nn2fs9MountHostEPKcS2_", shim_fs_CacheUnsupported as *const () as usize);
    reg(
        "_ZN2nn2fs30QueryMountAddOnContentCacheSizeEPmi",
        shim_fs_QueryMountAddOnContentCacheSize as *const () as usize,
    );
    reg(
        "_ZN2nn2fs30QueryMountAddOnContentCacheSizeEPmNS_13ApplicationIdEi",
        shim_fs_QueryMountAddOnContentCacheSize_3 as *const () as usize,
    );
    reg(
        "_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmi",
        shim_fs_QueryMountAddOnContentCacheSize as *const () as usize,
    );
    reg(
        "_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmNS_13ApplicationIdEi",
        shim_fs_QueryMountAddOnContentCacheSize_3 as *const () as usize,
    );
    reg(
        "_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmNS_3ncm13ApplicationIdEi",
        shim_fs_QueryMountAddOnContentCacheSize_3 as *const () as usize,
    );
    reg("_ZN2nn2fs17MountAddOnContentEPKciPvm", shim_fs_MountAddOnContent as *const () as usize);
    reg("_ZN2nn2fs17MountAddOnContentEPKcNS_13ApplicationIdEiPvm", shim_fs_MountAddOnContent_5 as *const () as usize);
    reg(
        "_ZN2nn2fs17MountAddOnContentEPKcNS_3ncm13ApplicationIdEiPvm",
        shim_fs_MountAddOnContent_5 as *const () as usize,
    );
    reg(
        "_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_3ncm12SystemDataIdE",
        shim_fs_QueryMountSystemDataCacheSize as *const () as usize,
    );
    reg(
        "_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_12SystemDataIdE",
        shim_fs_QueryMountSystemDataCacheSize as *const () as usize,
    );
    reg("_ZN2nn2fs15MountSystemDataEPKcNS_3ncm12SystemDataIdEPvm", shim_fs_MountSystemData as *const () as usize);
    reg("_ZN2nn2fs15MountSystemDataEPKcNS_12SystemDataIdEPvm", shim_fs_MountSystemData as *const () as usize);
    reg("_ZN2nn2fs15MountSystemDataEPKcNS_3ncm12SystemDataIdE", shim_fs_MountSystemData_2 as *const () as usize);
    reg("_ZN2nn2fs15MountSystemDataEPKcNS_12SystemDataIdE", shim_fs_MountSystemData_2 as *const () as usize);
    reg("_ZN2nn2fs21MountTemporaryStorageEPKc", shim_fs_MountTemporaryStorage as *const () as usize);
    reg("_ZN2nn2fs22CreateTemporaryStorageEll", shim_fs_CreateTemporaryStorage as *const () as usize);
    reg("_ZN2nn2fs22CreateTemporaryStorageEmm", shim_fs_CreateTemporaryStorage as *const () as usize);
    reg("_ZN2nn2fs27QueryMountTemporaryStorageSizeEPm", shim_fs_QueryMountTemporaryStorageSize as *const () as usize);
    reg("_ZN2nn2fs30QueryMountTemporaryStorageSizeEPm", shim_fs_QueryMountTemporaryStorageSize as *const () as usize);
    reg(
        "_ZN2nn2fs35QueryMountTemporaryStorageCacheSizeEPm",
        shim_fs_QueryMountTemporaryStorageSize as *const () as usize,
    );

    crate::shims::fs_dir::register_fs_dir(linker);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_reads_come_back_whole_across_lock_sized_pieces() {
        let data: Vec<u8> = (0..2_621_440usize).map(|i| (i * 7 % 251) as u8).collect();
        let chunk = 1 << 20;
        // A file of `data.len()` bytes read from `off`: each piece copies what is left.
        let read_at = |off: usize, buf: &mut Vec<u8>, calls: &mut Vec<usize>| {
            read_in_pieces(buf.len(), chunk, |done, n| {
                calls.push(n);
                let start = off + done;
                let k = n.min(data.len().saturating_sub(start));
                buf[done..done + k].copy_from_slice(&data[start..start + k]);
                k as isize
            })
        };
        let mut buf = vec![0u8; data.len()];
        let mut calls = Vec::new();
        assert_eq!(read_at(0, &mut buf, &mut calls), data.len() as isize);
        assert_eq!(calls, [chunk, chunk, data.len() - 2 * chunk]);
        assert!(buf == data);

        // From inside the second piece, asking for more than is left: a short read ends it.
        let off = chunk + 123;
        let mut tail = vec![0u8; data.len()];
        calls.clear();
        let got = read_at(off, &mut tail, &mut calls) as usize;
        assert_eq!(got, data.len() - off);
        assert!(tail[..got] == data[off..]);
        assert!(calls.iter().all(|&n| n <= chunk));

        // A failing first piece is an error; a failure later returns what was read.
        assert_eq!(read_in_pieces(10, 4, |_, _| -1), -1);
        assert_eq!(read_in_pieces(10, 4, |done, n| if done == 0 { n as isize } else { -1 }), 4);
        assert_eq!(read_in_pieces(0, 4, |_, _| unreachable!()), 0);
    }

    #[test]
    fn split_and_resolve_vfs_paths() {
        assert_eq!(split_vfs_path(b"rom:/shaders/test.spv"), Some((&b"rom"[..], &b"shaders/test.spv"[..])));
        assert_eq!(split_vfs_path(b"save:slot0.bin"), Some((&b"save"[..], &b"slot0.bin"[..])));
        assert_eq!(split_vfs_path(b"sdmc://kanso/cfg.ini"), Some((&b"sdmc"[..], &b"kanso/cfg.ini"[..])));
        assert_eq!(split_vfs_path(b"plain/path.txt"), None);

        let mut cfg = KansoGameRuntimeConfig::default();
        let sdir = b"sdmc:/kanso/0100/save";
        cfg.save_dir[..sdir.len()].copy_from_slice(sdir);
        let mdir = b"sdmc:/kanso/0100/romfs";
        cfg.mod_romfs_dir[..mdir.len()].copy_from_slice(mdir);

        let mut out = [0u8; 256];
        let n = resolve_sd_path(&cfg, b"sdmc:/kanso/0100/cache", b"save:/a/b.sav", &mut out).unwrap();
        assert_eq!(&out[..n], b"sdmc:/kanso/0100/save/a/b.sav");
        let n2 = resolve_sd_path(&cfg, b"sdmc:/kanso/0100/cache", b"cache:shader.bin", &mut out).unwrap();
        assert_eq!(&out[..n2], b"sdmc:/kanso/0100/cache/shader.bin");
        let n3 = resolve_sd_path(&cfg, b"", b"rom:/Content/file.pak", &mut out).unwrap();
        assert_eq!(&out[..n3], b"sdmc:/kanso/0100/romfs/Content/file.pak");

        cfg.title_id = 0x0100_1234_0000_0000;
        let n4 = resolve_sd_path(&cfg, b"", b"temp:/scratch/a.bin", &mut out).unwrap();
        assert_eq!(&out[..n4], b"sdmc:/kanso/0100123400000000/temp/scratch/a.bin");
        let n5 = resolve_sd_path(&cfg, b"", b"tmp:b.bin", &mut out).unwrap();
        assert_eq!(&out[..n5], b"sdmc:/kanso/0100123400000000/temp/b.bin");
    }

    #[test]
    fn aoc_and_temp_storage_shims_and_slot_size_growth() {
        unsafe {
            let mut sz = 123usize;
            assert_eq!(shim_fs_QueryMountAddOnContentCacheSize(&mut sz, 0), RES_OK);
            assert_eq!(sz, 0);

            let mut sz3 = 456usize;
            assert_eq!(shim_fs_QueryMountAddOnContentCacheSize_3(&mut sz3, 0x0100, 1), RES_OK);
            assert_eq!(sz3, 0);

            assert_eq!(shim_fs_MountAddOnContent(c"aoc".as_ptr(), 0, core::ptr::null_mut(), 0), RES_FS_NOT_FOUND);
            assert_eq!(
                shim_fs_MountAddOnContent_5(c"aoc".as_ptr(), 0x0100, 0, core::ptr::null_mut(), 0),
                RES_FS_NOT_FOUND
            );

            let mut tsz = 999usize;
            assert_eq!(shim_fs_QueryMountTemporaryStorageSize(&mut tsz), RES_OK);
            assert_eq!(tsz, 0);
        }

        let handle = alloc_file_slot(FileSlot {
            used: true,
            is_romfs: false,
            fd: -1,
            data_offset: 0,
            size: 10,
            mode: 6, // Write | AllowAppend
        });
        let idx = (handle - 1) as usize;
        set_file_slot_size(idx, 5, true);
        assert_eq!(unsafe { get_file_slot_copy(handle) }.unwrap().1.size, 10);
        set_file_slot_size(idx, 24, true);
        assert_eq!(unsafe { get_file_slot_copy(handle) }.unwrap().1.size, 24);
        set_file_slot_size(idx, 8, false);
        assert_eq!(unsafe { get_file_slot_copy(handle) }.unwrap().1.size, 8);
        unsafe {
            shim_fs_CloseFile(handle);
        }

        let mut linker = Linker::new();
        register_fs(&mut linker);
        for sym in [
            "_ZN2nn2fs30QueryMountAddOnContentCacheSizeEPmi",
            "_ZN2nn2fs30QueryMountAddOnContentCacheSizeEPmNS_13ApplicationIdEi",
            "_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmi",
            "_ZN2nn2fs31QueryMountAddOnContentCacheSizeEPmNS_13ApplicationIdEi",
            "_ZN2nn2fs17MountAddOnContentEPKciPvm",
            "_ZN2nn2fs17MountAddOnContentEPKcNS_13ApplicationIdEiPvm",
            "_ZN2nn2fs21MountTemporaryStorageEPKc",
            "_ZN2nn2fs22CreateTemporaryStorageEll",
            "_ZN2nn2fs22CreateTemporaryStorageEmm",
            "_ZN2nn2fs27QueryMountTemporaryStorageSizeEPm",
            "_ZN2nn2fs30QueryMountTemporaryStorageSizeEPm",
            "_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_3ncm12SystemDataIdE",
            "_ZN2nn2fs29QueryMountSystemDataCacheSizeEPmNS_12SystemDataIdE",
            "_ZN2nn2fs15MountSystemDataEPKcNS_3ncm12SystemDataIdEPvm",
            "_ZN2nn2fs15MountSystemDataEPKcNS_12SystemDataIdEPvm",
            "_ZN2nn2fs15MountSystemDataEPKcNS_3ncm12SystemDataIdE",
            "_ZN2nn2fs15MountSystemDataEPKcNS_12SystemDataIdE",
        ] {
            assert_eq!(linker.resolve_symbol(sym).1, true, "missing fs shim {sym}");
        }
        unsafe {
            let mut sd_sz = 99usize;
            assert_eq!(shim_fs_QueryMountSystemDataCacheSize(&mut sd_sz, 0x0100_0000_0000_0809), RES_OK);
            assert_eq!(sd_sz, 0);
        }
    }

    #[test]
    fn device_save_data_and_priority_shims_resolve_and_report_defaults() {
        let mut linker = Linker::new();
        register_fs(&mut linker);
        for sym in [
            "_ZN2nn2fs19MountDeviceSaveDataEPKc",
            "_ZN2nn2fs19MountDeviceSaveDataEPKcNS_13ApplicationIdE",
            "_ZN2nn2fs19MountDeviceSaveDataEPKcNS_3ncm13ApplicationIdE",
            "_ZN2nn2fs20ExtendDeviceSaveDataEll",
            "_ZN2nn2fs21GetDeviceSaveDataSizeEPlS1_",
            "_ZN2nn2fs22GetSaveDataRestoreFlagEPbPKc",
            "_ZN2nn2fs26SetPriorityOnCurrentThreadENS0_8PriorityE",
        ] {
            assert_eq!(linker.resolve_symbol(sym).1, true, "missing fs shim {sym}");
        }

        unsafe {
            let mut save_size = 0i64;
            let mut journal_size = 0i64;
            assert_eq!(shim_fs_GetDeviceSaveDataSize(&mut save_size, &mut journal_size), RES_OK);
            assert_eq!(save_size, 64 << 20);
            assert_eq!(journal_size, 64 << 20);
            assert_eq!(shim_fs_ExtendDeviceSaveData(64 << 20, 64 << 20), RES_OK);

            let mut restore = true;
            assert_eq!(shim_fs_GetSaveDataRestoreFlag(&mut restore, c"save".as_ptr()), RES_OK);
            assert!(!restore);
        }
    }

    #[test]
    fn a_name_given_to_mount_rom_is_a_name_of_the_romfs() {
        let mut m = MountState::new();
        assert!(m.is_rom_name(b"rom") && m.is_rom_name(b"ROMFS"));
        assert!(!m.is_rom_name(b"Content"));
        // The game can give the name with or without the colon.
        assert!(m.add_rom_name(b"Content"));
        assert!(m.add_rom_name(b"data:"));
        assert!(m.is_rom_name(b"Content") && m.is_rom_name(b"content") && m.is_rom_name(b"data"));
        assert!(!m.is_rom_name(b"save"));
        // The same name twice takes one slot; an empty or too long name is refused.
        assert!(m.add_rom_name(b"Content"));
        assert!(!m.add_rom_name(b""));
        assert!(!m.add_rom_name(&[b'x'; ROM_NAME_CAP + 1]));
        assert!(m.add_rom_name(b"c") && m.add_rom_name(b"d"));
        assert!(!m.add_rom_name(b"e"), "all slots are in use");
        assert!(m.remove_rom_name(b"Content:") && !m.is_rom_name(b"Content"));
        assert!(!m.remove_rom_name(b"Content"));
        assert!(m.add_rom_name(b"e"), "the freed slot is used again");
        assert!(m.is_rom_name(b"rom"), "`rom` cannot be removed");
    }

    #[test]
    fn a_path_under_the_mounted_name_goes_to_the_romfs_not_to_the_save_data() {
        let mut cfg = KansoGameRuntimeConfig::default();
        let sdir = b"sdmc:/kanso/0100/save";
        cfg.save_dir[..sdir.len()].copy_from_slice(sdir);
        let mdir = b"sdmc:/kanso/0100/romfs";
        cfg.mod_romfs_dir[..mdir.len()].copy_from_slice(mdir);
        let mut out = [0u8; 256];
        let path = b"KansoTestRomName:/.nrr/game.nrr";

        // Not mounted: an unknown name is routed to the save data, as before.
        let n = resolve_sd_path(&cfg, b"", path, &mut out).unwrap();
        assert_eq!(&out[..n], b"sdmc:/kanso/0100/save/.nrr/game.nrr");
        assert!(!is_rom_mount(b"KansoTestRomName"));

        assert!(MOUNTS.lock().add_rom_name(b"KansoTestRomName"));
        let n = resolve_sd_path(&cfg, b"", path, &mut out).unwrap();
        assert_eq!(&out[..n], b"sdmc:/kanso/0100/romfs/.nrr/game.nrr");
        assert!(is_rom_mount(b"kansotestromname"));
        assert!(map_writable_sd_path(path, false, &mut out).is_none(), "the RomFS is read-only");
        assert!(MOUNTS.lock().remove_rom_name(b"KansoTestRomName"));
    }

    #[test]
    fn romfs_cache_128k_serves_sequential_straddling_and_concurrent_reads_with_minimal_fetches() {
        // Measured in build/runs/2026-12-09-bdsp41/loader.log: AssetAssistant scene/audio
        // loads issue ~900 reads averaging ~28 KiB across concurrent AssetBundle streams; the
        // old 4x16 KiB cache bypassed reads > 8 KiB and thrashed on interleaved handles.
        let backing_len = ROMFS_CACHE_BLOCK * 10 + 1234;
        let backing: Vec<u8> = (0..backing_len).map(|i| ((i * 131 + (i >> 7)) & 0xFF) as u8).collect();
        let mut cache = RomFsCache::new();
        let fetch_calls = core::cell::Cell::new(0usize);
        let direct_calls = core::cell::Cell::new(0usize);

        let mut fetch = |base: u64, dst: &mut [u8]| -> isize {
            fetch_calls.set(fetch_calls.get() + 1);
            let start = base as usize;
            if start >= backing.len() {
                return 0;
            }
            let n = dst.len().min(backing.len() - start);
            dst[..n].copy_from_slice(&backing[start..start + n]);
            n as isize
        };
        let mut direct = |off: u64, dst: &mut [u8]| -> isize {
            direct_calls.set(direct_calls.get() + 1);
            let start = off as usize;
            let n = dst.len().min(backing.len().saturating_sub(start));
            dst[..n].copy_from_slice(&backing[start..start + n]);
            n as isize
        };

        // 1. Sequential 32 KiB reads across 256 KiB do only 2 block fetches (not 8).
        let mut buf = vec![0u8; 32 * 1024];
        for k in 0..8usize {
            let off = (k * 32 * 1024) as u64;
            let got = cache.read_with(off, &mut buf, &mut fetch, &mut direct);
            assert_eq!(got as usize, buf.len());
            assert_eq!(buf[..], backing[off as usize..off as usize + buf.len()]);
        }
        assert_eq!(fetch_calls.get(), 2);
        assert_eq!(direct_calls.get(), 0);

        // 2. Boundary-straddling 32 KiB read hits both already-cached 128 KiB blocks via try_read_hit.
        let straddle_off = (ROMFS_CACHE_BLOCK - 12 * 1024) as u64;
        buf.fill(0);
        assert!(cache.try_read_hit(straddle_off, &mut buf));
        assert_eq!(buf[..], backing[straddle_off as usize..straddle_off as usize + buf.len()]);

        // 3. 8 concurrent streams across distinct blocks stay resident in the 16-slot cache.
        for s in 2..10u64 {
            let off = s * (ROMFS_CACHE_BLOCK as u64) + 512;
            let got = cache.read_with(off, &mut buf[..4096], &mut fetch, &mut direct);
            assert_eq!(got, 4096);
            assert_eq!(buf[..4096], backing[off as usize..off as usize + 4096]);
        }
        let fetches_after_warm = fetch_calls.get();
        for s in 2..10u64 {
            let off = s * (ROMFS_CACHE_BLOCK as u64) + 8192;
            assert!(cache.try_read_hit(off, &mut buf[..4096]));
            assert_eq!(buf[..4096], backing[off as usize..off as usize + 4096]);
        }
        assert_eq!(fetch_calls.get(), fetches_after_warm);

        // 4. EOF short read on the final partial block returns exact remaining bytes.
        let eof_off = (backing.len() - 500) as u64;
        let mut tail = vec![0u8; 4096];
        let got_tail = cache.read_with(eof_off, &mut tail, &mut fetch, &mut direct);
        assert_eq!(got_tail, 500);
        assert_eq!(tail[..500], backing[eof_off as usize..]);
    }

    #[test]
    fn get_save_data_size_max_writes_sizes_and_handles_nulls() {
        let mut save = 0i64;
        let mut journal = 0i64;
        unsafe {
            assert_eq!(shim_fs_GetSaveDataSizeMax(&mut save, &mut journal), RES_OK);
            assert_eq!(save, 256 << 20);
            assert_eq!(journal, 256 << 20);
            assert_eq!(shim_fs_GetSaveDataSizeMax(core::ptr::null_mut(), core::ptr::null_mut()), RES_OK);
        }
        let mut linker = Linker::new();
        register_fs(&mut linker);
        assert!(linker.resolve_symbol("_ZN2nn2fs18GetSaveDataSizeMaxEPlS1_").1);
    }
}
