//! Add-on content: `nn::fs::MountAddOnContent(name, index)` mounts `<game_dir>/aoc/<index>.romfs`, the RomFS image
//! the unpacker writes for each add-on package of a `.nup` (the index in four decimal digits, `0001.romfs`). The
//! `nn::aoc` count and list shims report the images that are there.
//!
//! Mods: a file in `sdmc:/kanso/<title id>/mods/aoc/<index>/` (the index in four decimal digits, `0001`) is taken
//! before the one of the same path in that add-on's image, as `mods/romfs` is for the game's own RomFS. A Switch 2
//! Edition keeps most of its data in its add-on content (Xenoblade Chronicles: Definitive Edition: all of its text
//! in add-on 1), so a translation or another data mod of it goes there.

use alloc::vec::Vec;
use core::ffi::{c_char, c_int};
use core::fmt::Write as _;

use crate::ffi_switch::{close, fstat, open, s_isdir, stat, CStat, O_RDONLY, RES_FS_NOT_FOUND, RES_OK};
use crate::prof::{SpinLock, StackBuf};
use crate::romfs::{RomFsDirChild, RomFsIndex};
use crate::shims::core::log_rust_locked;
use crate::shims::fs::{fixed_cstr_bytes, join_path_to_buf, FdReader, FileSlot};
use crate::shims::{runtime_cfg_copy, runtime_cfg_mod_romfs_dir};

/// Add-on content mounted at one time, at most.
pub const MAX_MOUNTS: usize = 8;
const NAME_CAP: usize = 32;
const PATH_CAP: usize = 512;

struct AocMount {
    name: [u8; NAME_CAP],
    name_len: usize,
    path: [u8; PATH_CAP],
    rom: RomFsIndex,
    /// `sdmc:/kanso/<title id>/mods/aoc/<index>` when that folder is there (`mods_len` 0: no mods).
    mods: [u8; PATH_CAP],
    mods_len: usize,
}

impl AocMount {
    fn named(&self, name: &[u8]) -> bool {
        name.eq_ignore_ascii_case(&self.name[..self.name_len])
    }
}

static MOUNTS: SpinLock<[Option<AocMount>; MAX_MOUNTS]> =
    SpinLock::new_ranked([const { None }; MAX_MOUNTS], "AOC_MOUNTS", 35);

/// `<game_dir>/aoc/<index>.romfs`, NUL-terminated in `out`; the length without the NUL.
pub fn image_path(game_dir: &[u8], index: u32, out: &mut [u8]) -> Option<usize> {
    let mut sb = StackBuf::<PATH_CAP>::new();
    let dir = core::str::from_utf8(game_dir).ok()?;
    write!(sb, "{}/aoc/{:04}.romfs", dir.trim_end_matches('/'), index).ok()?;
    let n = sb.len;
    if n + 1 > out.len() || n + 1 > PATH_CAP {
        return None;
    }
    out[..n].copy_from_slice(&sb.buf[..n]);
    out[n] = 0;
    Some(n)
}

/// The add-on index of an image file name (`0001.romfs` gives 1).
pub fn index_of_image(file_name: &str) -> Option<u32> {
    let digits = file_name.strip_suffix(".romfs")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&i| i > 0)
}

/// `<mods>/aoc/<index>` beside the game's `mods/romfs` folder (`sdmc:/kanso/<title id>/mods/romfs`), NUL-terminated
/// in `out`; the length without the NUL.
pub fn mods_path(mod_romfs_dir: &[u8], index: u32, out: &mut [u8]) -> Option<usize> {
    let dir = core::str::from_utf8(mod_romfs_dir).ok()?.trim_end_matches('/');
    let mods = dir.strip_suffix("/romfs")?;
    let mut sb = StackBuf::<PATH_CAP>::new();
    write!(sb, "{}/aoc/{:04}", mods, index).ok()?;
    let n = sb.len;
    if n + 1 > out.len() || n + 1 > PATH_CAP {
        return None;
    }
    out[..n].copy_from_slice(&sb.buf[..n]);
    out[n] = 0;
    Some(n)
}

/// The mods folder of the add-on content mounted as `name` (empty when it has none).
fn mods_of(name: &[u8]) -> Option<([u8; PATH_CAP], usize)> {
    let m = MOUNTS.lock();
    let s = m.iter().flatten().find(|s| s.named(name))?;
    Some((s.mods, s.mods_len))
}

/// `<mods folder>/<rel>`, NUL-terminated in `out`: None when there are no mods or it doesn't fit.
fn mod_file_path(mods: &[u8], rel: &[u8], out: &mut [u8; 768]) -> Option<usize> {
    if mods.is_empty() {
        return None;
    }
    let n = join_path_to_buf(mods, rel, &mut out[..767])?;
    out[n] = 0;
    Some(n)
}

fn mount_name(name: &[u8]) -> &[u8] {
    let end = name.iter().position(|&b| b == b':' || b == 0).unwrap_or(name.len());
    &name[..end]
}

/// Mounts add-on content `index` as `name`. Returns `RES_FS_NOT_FOUND` when its image is not there.
///
/// # Safety
/// Under `KansoTlsGuard` (host file calls and a log line); the shim lock is held.
pub unsafe fn mount(name: &[u8], index: u32) -> u32 {
    let name = mount_name(name);
    if name.is_empty() || name.len() > NAME_CAP {
        return RES_FS_NOT_FOUND;
    }
    let cfg = runtime_cfg_copy();
    let mut path = [0u8; PATH_CAP];
    let Some(plen) = image_path(fixed_cstr_bytes(&cfg.game_dir), index, &mut path) else {
        return RES_FS_NOT_FOUND;
    };
    let shown = core::str::from_utf8(&path[..plen]).unwrap_or("?");
    let fd = open(path.as_ptr() as *const c_char, O_RDONLY, 0u32);
    if fd < 0 {
        log_rust_locked(format_args!("nn::fs::MountAddOnContent({}, {index}): no {shown}", fmt_name(name)));
        return RES_FS_NOT_FOUND;
    }
    let parsed = RomFsIndex::parse(&FdReader { fd });
    let _ = close(fd);
    let rom = match parsed {
        Ok(rom) => rom,
        Err(e) => {
            log_rust_locked(format_args!("nn::fs::MountAddOnContent({}, {index}): {shown}: {e}", fmt_name(name)));
            return RES_FS_NOT_FOUND;
        }
    };
    let mut mods = [0u8; PATH_CAP];
    let mut mods_len = 0usize;
    if let Some(mdir) = runtime_cfg_mod_romfs_dir() {
        if let Some(n) = mods_path(&mdir, index, &mut mods) {
            let mut st = CStat::default();
            if stat(mods.as_ptr() as *const c_char, &mut st) == 0 && s_isdir(st.st_mode) {
                mods_len = n;
                log_rust_locked(format_args!(
                    "nn::fs::MountAddOnContent({}, {index}): mods in {}",
                    fmt_name(name),
                    core::str::from_utf8(&mods[..n]).unwrap_or("?")
                ));
            }
        }
    }
    let mut entry = AocMount { name: [0u8; NAME_CAP], name_len: name.len(), path, rom, mods, mods_len };
    entry.name[..name.len()].copy_from_slice(name);
    let (old, placed) = {
        let mut m = MOUNTS.lock();
        let slot = m
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.named(name)))
            .or_else(|| m.iter().position(Option::is_none));
        match slot {
            Some(i) => (m[i].replace(entry), None),
            None => (None, Some(entry)),
        }
    };
    // Freed outside the table lock.
    drop(old);
    if placed.is_some() {
        log_rust_locked(format_args!(
            "nn::fs::MountAddOnContent({}, {index}): all {MAX_MOUNTS} slots used",
            fmt_name(name)
        ));
        return RES_FS_NOT_FOUND;
    }
    log_rust_locked(format_args!("nn::fs::MountAddOnContent({}, {index}) -> {shown}", fmt_name(name)));
    RES_OK
}

fn fmt_name(name: &[u8]) -> &str {
    core::str::from_utf8(name).unwrap_or("?")
}

/// Unmounts `name`. True when it was add-on content.
pub fn unmount(name: &[u8]) -> bool {
    let name = mount_name(name);
    let old = {
        let mut m = MOUNTS.lock();
        m.iter_mut().find(|s| s.as_ref().is_some_and(|s| s.named(name))).and_then(Option::take)
    };
    old.is_some()
}

/// Whether `mount` is mounted add-on content.
pub fn is_mount(mount: &[u8]) -> bool {
    let name = mount_name(mount);
    MOUNTS.lock().iter().flatten().any(|s| s.named(name))
}

/// Opens file `rel` of the add-on content mounted as `mount`: None when it is not there.
///
/// # Safety
/// Under `KansoTlsGuard` (host file calls).
pub unsafe fn open_file(mount: &[u8], rel: &[u8]) -> Option<FileSlot> {
    let name = mount_name(mount);
    let (mods, mods_len) = mods_of(name)?;
    let mut sd = [0u8; 768];
    if mod_file_path(&mods[..mods_len], rel, &mut sd).is_some() {
        let fd = open(sd.as_ptr() as *const c_char, O_RDONLY, 0u32);
        if fd >= 0 {
            let mut st = CStat::default();
            if fstat(fd, &mut st) == 0 && !s_isdir(st.st_mode) {
                return Some(FileSlot { used: true, is_romfs: false, fd, data_offset: 0, size: st.st_size, mode: 1 });
            }
            let _ = close(fd);
        }
    }
    let rel = core::str::from_utf8(rel).ok()?;
    let (path, entry) = {
        let m = MOUNTS.lock();
        let s = m.iter().flatten().find(|s| s.named(name))?;
        (s.path, s.rom.lookup_file(rel)?)
    };
    let fd = open(path.as_ptr() as *const c_char, O_RDONLY, 0u32);
    if fd < 0 {
        return None;
    }
    let mut st = CStat::default();
    if fstat(fd, &mut st) != 0 || s_isdir(st.st_mode) {
        let _ = close(fd);
        return None;
    }
    Some(FileSlot { used: true, is_romfs: false, fd, data_offset: entry.data_offset, size: entry.size as i64, mode: 1 })
}

/// The entry type of `rel` (0 folder, 1 file) in the add-on content mounted as `mount`.
///
/// # Safety
/// Under `KansoTlsGuard` (host file calls).
pub unsafe fn entry_type(mount: &[u8], rel: &[u8]) -> Option<c_int> {
    let name = mount_name(mount);
    let (mods, mods_len) = mods_of(name)?;
    let mut sd = [0u8; 768];
    if mod_file_path(&mods[..mods_len], rel, &mut sd).is_some() {
        let mut st = CStat::default();
        if stat(sd.as_ptr() as *const c_char, &mut st) == 0 {
            return Some(if s_isdir(st.st_mode) { 0 } else { 1 });
        }
    }
    let rel = core::str::from_utf8(rel).ok()?;
    let m = MOUNTS.lock();
    let s = m.iter().flatten().find(|s| s.named(name))?;
    if s.rom.is_dir(rel) {
        Some(0)
    } else {
        s.rom.lookup_file(rel).map(|_| 1)
    }
}

/// The entries of folder `rel` in the add-on content mounted as `mount`, its mods' first.
///
/// # Safety
/// Under `KansoTlsGuard` (host file calls).
pub unsafe fn list_dir(mount: &[u8], rel: &[u8]) -> Option<Vec<RomFsDirChild>> {
    let name = mount_name(mount);
    let (mods, mods_len) = mods_of(name)?;
    let mut entries: Vec<RomFsDirChild> = Vec::new();
    let mut sd = [0u8; 768];
    let modded = match mod_file_path(&mods[..mods_len], rel, &mut sd) {
        Some(n) => crate::shims::fs_dir::collect_sd_dir_entries(&sd[..n], &mut entries, false),
        None => false,
    };
    let rel = core::str::from_utf8(rel).ok()?;
    let listed = {
        let m = MOUNTS.lock();
        m.iter().flatten().find(|s| s.named(name))?.rom.list_dir(rel)
    };
    match listed {
        Some(list) => {
            for item in list {
                if !entries.iter().any(|e| e.name == item.name) {
                    entries.push(item);
                }
            }
            Some(entries)
        }
        None if modded => Some(entries),
        None => None,
    }
}

/// The add-on indices whose images are in `<game_dir>/aoc`, lowest first.
///
/// # Safety
/// Under `KansoTlsGuard` (host file calls).
pub unsafe fn installed() -> Vec<u32> {
    let cfg = runtime_cfg_copy();
    let game_dir = fixed_cstr_bytes(&cfg.game_dir);
    let mut dir = StackBuf::<PATH_CAP>::new();
    let Ok(gd) = core::str::from_utf8(game_dir) else {
        return Vec::new();
    };
    if gd.is_empty() || write!(dir, "{}/aoc", gd.trim_end_matches('/')).is_err() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    if !crate::shims::fs_dir::collect_sd_dir_entries(&dir.buf[..dir.len], &mut entries, false) {
        return Vec::new();
    }
    let mut out: Vec<u32> = entries.iter().filter(|e| !e.is_dir).filter_map(|e| index_of_image(&e.name)).collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::{image_path, index_of_image, mods_path, mount_name};

    #[test]
    fn an_add_on_has_its_mods_beside_the_games_romfs_mods() {
        let mut out = [0u8; 128];
        let n = mods_path(b"sdmc:/kanso/0400ff500e34a001/mods/romfs", 1, &mut out).unwrap();
        assert_eq!(&out[..n], b"sdmc:/kanso/0400ff500e34a001/mods/aoc/0001");
        assert_eq!(out[n], 0);
        assert!(mods_path(b"sdmc:/games/x", 1, &mut out).is_none());
    }

    #[test]
    fn an_add_on_image_has_its_index_in_four_digits() {
        let mut out = [0u8; 128];
        let n = image_path(b"sdmc:/games/switch2/Wonder/", 1, &mut out).unwrap();
        assert_eq!(&out[..n], b"sdmc:/games/switch2/Wonder/aoc/0001.romfs");
        assert_eq!(out[n], 0);
        assert_eq!(index_of_image("0001.romfs"), Some(1));
        assert_eq!(index_of_image("0123.romfs"), Some(123));
        assert_eq!(index_of_image("0000.romfs"), None);
        assert_eq!(index_of_image("1.bin"), None);
        assert_eq!(index_of_image(".romfs"), None);
        assert_eq!(index_of_image("x1.romfs"), None);
    }

    #[test]
    fn a_mount_name_stops_at_its_colon() {
        assert_eq!(mount_name(b"aoc0:"), b"aoc0");
        assert_eq!(mount_name(b"aoc0:/Stage/a.bin"), b"aoc0");
        assert_eq!(mount_name(b"aoc0\0junk"), b"aoc0");
    }
}
