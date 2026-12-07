//! MTP filesystem helpers: symlink-safe path resolution, directory sync, recursive copy/delete, and formatting.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::dataset::{DatasetBuf, ObjectProp, PERSISTENT_UID_HI};
use crate::objdb::{OBJ_PATH_MAX, OBJ_ROOT, ObjectDb, allowed_name, parent_from_mtp, parent_to_mtp};
use crate::packet::{ALL_HANDLES, DATASET_CAP, ObjectFormat, ResponseCode, STORAGE_ID};
use crate::status::MtpStatus;
use crate::traits::{FsError, MtpFs, MtpTransport, OpenFlags};

const MAX_TREE_DEPTH: u32 = 64;

/// Cached metadata snapshot for an [`ObjectDb`] handle.
#[derive(Clone, Debug)]
pub struct ObjView {
    pub h: u32,
    pub name: String,
    pub parent: u32,
    pub is_dir: bool,
    pub st_ok: bool,
    pub size: u64,
    pub mtime_secs: i64,
}

impl ObjView {
    pub const fn size(&self) -> u64 {
        if self.is_dir || !self.st_ok {
            0
        } else {
            self.size
        }
    }
}

/// Checks whether a filename is an internal `.ns2usb-*` staging file.
#[inline]
pub fn is_staging_name(name: &str) -> bool {
    name.as_bytes()
        .get(..8)
        .is_some_and(|pfx| pfx.eq_ignore_ascii_case(b".ns2usb-"))
}

/// Truncates a string to at most `max_bytes` UTF-8 bytes without splitting codepoints.
pub fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return String::from(s);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    String::from(&s[..end])
}

/// Resolves `h` to a filesystem path while verifying every path component via `lstat`
/// to reject symlinks and special files. Allows `NotFound` on the leaf itself (needed
/// before `SendObject` creates the staged target).
pub fn resolve_obj_path<F: MtpFs>(fs: &F, db: &ObjectDb, h: u32) -> Option<String> {
    let path = db.path(h)?;
    if h == OBJ_ROOT {
        return Some(path);
    }
    let root_len = db.root_path().len();
    let bytes = path.as_bytes();
    let scan_start = root_len.saturating_add(1);
    if scan_start < bytes.len() {
        for (idx, &b) in bytes[scan_start..].iter().enumerate() {
            if b == b'/' {
                let prefix = &path[..scan_start + idx];
                match fs.lstat(prefix) {
                    Ok(st) if st.is_dir => {}
                    _ => return None,
                }
            }
        }
    }
    match fs.lstat(&path) {
        Ok(st) if st.is_file || st.is_dir => Some(path),
        Err(FsError::NotFound) => Some(path),
        _ => None,
    }
}

/// Resolves a prospective child `(parent, name)` with `lstat` verification on parent
/// components and on the leaf (allowing `NotFound`, rejecting symlinks/special files).
pub fn resolve_child_path<F: MtpFs>(
    fs: &F,
    db: &ObjectDb,
    parent: u32,
    name: &str,
) -> Option<String> {
    if !allowed_name(parent, name) {
        return None;
    }
    let parent_path = resolve_obj_path(fs, db, parent)?;
    if parent != OBJ_ROOT && !fs.lstat(&parent_path).is_ok_and(|st| st.is_dir) {
        return None;
    }
    let child = db.child_path(parent, name)?;
    match fs.lstat(&child) {
        Ok(st) if st.is_file || st.is_dir => Some(child),
        Err(FsError::NotFound) => Some(child),
        _ => None,
    }
}

/// Synchronizes `parent`'s indexed children against `fs.read_dir`, falling back to
/// `lstat` when `DirEntry` does not distinguish file vs directory (`!is_dir && !is_file`)
/// and skipping symlinks/special files.
pub fn sync_dir_from_fs<F: MtpFs>(
    fs: &mut F,
    db: &mut ObjectDb,
    parent: u32,
) -> Result<Vec<u32>, FsError> {
    if !db.get(parent).is_some_and(|e| e.is_dir()) {
        return Err(FsError::InvalidInput);
    }
    let dir_path = resolve_obj_path(fs, db, parent).ok_or(FsError::InvalidInput)?;
    let entries = fs.read_dir(&dir_path)?;
    let mut resolved: Vec<(String, bool)> = Vec::with_capacity(entries.len());

    for entry in entries {
        if entry.name == "." || entry.name == ".." {
            continue;
        }
        if !allowed_name(parent, &entry.name) {
            continue;
        }
        let is_dir = if entry.is_dir {
            true
        } else if entry.is_file {
            false
        } else {
            let Some(child) = db.child_path(parent, &entry.name) else {
                continue;
            };
            match fs.lstat(&child) {
                Ok(st) if st.is_dir => true,
                Ok(st) if st.is_file => false,
                _ => continue,
            }
        };
        resolved.push((entry.name, is_dir));
    }

    db.sync_dir(parent, resolved.iter().map(|(n, d)| (n.as_str(), *d)))
        .ok_or(FsError::InvalidInput)
}

/// Lists child handles of `mtp_parent`, validating storage and filtering by `format`.
pub fn list_children<F: MtpFs>(
    fs: &mut F,
    db: &mut ObjectDb,
    storage: u32,
    format: u32,
    mtp_parent: u32,
) -> Result<Vec<u32>, ResponseCode> {
    if storage != STORAGE_ID && storage != ALL_HANDLES {
        return Err(ResponseCode::InvalidStorageId);
    }
    let parent = parent_from_mtp(mtp_parent);
    if !db.get(parent).is_some_and(|e| e.is_dir()) {
        return Err(ResponseCode::InvalidParentObject);
    }
    let mut handles = sync_dir_from_fs(fs, db, parent).map_err(|_| ResponseCode::GeneralError)?;
    if format != 0 && format != ALL_HANDLES {
        handles.retain(|&h| {
            let fmt = if db.get(h).is_some_and(|e| e.is_dir()) {
                ObjectFormat::Association as u32
            } else {
                ObjectFormat::Undefined as u32
            };
            fmt == format
        });
    }
    Ok(handles)
}

/// Builds an [`ObjView`] for handle `h` (returns `None` for `OBJ_ROOT` or invalid handles).
pub fn view_object<F: MtpFs>(fs: &F, db: &ObjectDb, h: u32) -> Option<ObjView> {
    let o = db.get(h)?;
    if h == OBJ_ROOT {
        return None;
    }
    let name = String::from(o.name()?);
    let parent = o.parent();
    let is_dir = o.is_dir();
    let st = resolve_obj_path(fs, db, h).and_then(|p| fs.stat(&p).ok());
    let (st_ok, size, mtime_secs) = match st {
        Some(s) => (true, s.size, s.mtime_secs),
        None => (false, 0, 0),
    };
    Some(ObjView {
        h,
        name,
        parent,
        is_dir,
        st_ok,
        size,
        mtime_secs,
    })
}

/// Formats a byte count into human-readable `GiB`/`MiB`/`KiB`/`B` using integer math.
pub fn fmt_size(n: u64) -> String {
    if n >= (1u64 << 30) {
        let hundredths = ((n as u128 * 100 + (1u128 << 29)) >> 30) as u64;
        format!("{}.{:02} GiB", hundredths / 100, hundredths % 100)
    } else if n >= (1u64 << 20) {
        let tenths = ((n as u128 * 10 + (1u128 << 19)) >> 20) as u64;
        format!("{}.{} MiB", tenths / 10, tenths % 10)
    } else if n >= 1024 {
        let tenths = ((n as u128 * 10 + 512) >> 10) as u64;
        format!("{}.{} KiB", tenths / 10, tenths % 10)
    } else {
        format!("{n} B")
    }
}

/// Formats a Unix timestamp as MTP DateTime (`YYYYMMDDTHHMMSS`), or `""` if `<= 0`.
pub fn fmt_date_with_offset(unix_secs: i64, offset_secs: i32) -> String {
    if unix_secs <= 0 {
        return String::new();
    }
    let local = unix_secs.saturating_add(offset_secs as i64);
    if local <= 0 {
        return String::new();
    }
    let days = local.div_euclid(86_400);
    let sod = local.rem_euclid(86_400) as u32;
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;

    // Howard Hinnant civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    if !(0..=9999).contains(&year) {
        return String::new();
    }
    format!("{year:04}{month:02}{day:02}T{hour:02}{min:02}{sec:02}")
}

/// Formats `v`'s `mtime_secs` using `fs.utc_offset_secs`.
pub fn fmt_object_date<F: MtpFs>(fs: &F, v: &ObjView) -> String {
    if v.st_ok {
        fmt_date_with_offset(v.mtime_secs, fs.utc_offset_secs(v.mtime_secs))
    } else {
        String::new()
    }
}

/// Appends a typed property value for `v` to `dbuf`.
pub fn put_prop_value<F: MtpFs>(fs: &F, dbuf: &mut DatasetBuf, v: &ObjView, prop: ObjectProp) {
    match prop {
        ObjectProp::StorageId => dbuf.write_u32(STORAGE_ID),
        ObjectProp::ObjectFormat => dbuf.write_u16(if v.is_dir {
            ObjectFormat::Association as u16
        } else {
            ObjectFormat::Undefined as u16
        }),
        ObjectProp::ProtectionStatus => dbuf.write_u16(0),
        ObjectProp::ObjectSize => dbuf.write_u64(v.size()),
        ObjectProp::ObjectFileName | ObjectProp::Name => dbuf.write_str(&v.name),
        ObjectProp::DateCreated | ObjectProp::DateModified => {
            let date = fmt_object_date(fs, v);
            dbuf.write_str(&date);
        }
        ObjectProp::ParentObject => dbuf.write_u32(parent_to_mtp(v.parent)),
        ObjectProp::PersistentUid => {
            let uid = ((PERSISTENT_UID_HI as u128) << 64) | (v.h as u128);
            dbuf.write_u128(uid);
        }
    }
}

/// Appends an `ObjectInfo` dataset for `v` to `dbuf`.
pub fn put_object_info<F: MtpFs>(fs: &F, dbuf: &mut DatasetBuf, v: &ObjView) {
    let date = fmt_object_date(fs, v);
    let sz = v.size();
    let csize = if sz >= 0xFFFF_FFFF {
        0xFFFF_FFFF
    } else {
        sz as u32
    };
    dbuf.write_u32(STORAGE_ID);
    dbuf.write_u16(if v.is_dir {
        ObjectFormat::Association as u16
    } else {
        ObjectFormat::Undefined as u16
    });
    dbuf.write_u16(0);
    dbuf.write_u32(csize);
    dbuf.write_u16(0);
    dbuf.write_u32(0);
    dbuf.write_u32(0);
    dbuf.write_u32(0);
    dbuf.write_u32(0);
    dbuf.write_u32(0);
    dbuf.write_u32(0);
    dbuf.write_u32(parent_to_mtp(v.parent));
    dbuf.write_u16(if v.is_dir { 0x0001 } else { 0x0000 });
    dbuf.write_u32(0);
    dbuf.write_u32(0);
    dbuf.write_str(&v.name);
    dbuf.write_str(&date);
    dbuf.write_str(&date);
    dbuf.write_str("");
}

/// Appends property list quadruples `(handle, prop, datatype, value)` for `v`.
/// Returns `false` if appending would exceed [`DATASET_CAP`].
pub fn put_prop_list_entries<F: MtpFs>(
    fs: &F,
    dbuf: &mut DatasetBuf,
    v: &ObjView,
    prop_filter: u32,
    count: &mut u32,
) -> bool {
    for &raw in crate::dataset::SUPPORTED_PROPS {
        if prop_filter != ALL_HANDLES && prop_filter != raw as u32 {
            continue;
        }
        let Some(prop) = ObjectProp::from_u16(raw) else {
            continue;
        };
        dbuf.write_u32(v.h);
        dbuf.write_u16(raw);
        dbuf.write_u16(prop.data_type() as u16);
        put_prop_value(fs, dbuf, v, prop);
        *count = count.saturating_add(1);
        if dbuf.len() > DATASET_CAP {
            return false;
        }
    }
    true
}

fn join_path(dir: &str, name: &str) -> Option<String> {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.len() + 1 + name.len() + 1 > OBJ_PATH_MAX {
        return None;
    }
    Some(format!("{trimmed}/{name}"))
}

/// Recursively deletes `path`, refusing symlinks, special files, and `.ns2usb-*` staging files.
pub fn rm_rf<F: MtpFs, T: MtpTransport>(fs: &mut F, tp: &T, path: &str) -> bool {
    rm_rf_depth(fs, tp, path, 0)
}

fn rm_rf_depth<F: MtpFs, T: MtpTransport>(fs: &mut F, tp: &T, path: &str, depth: u32) -> bool {
    if depth >= MAX_TREE_DEPTH || tp.is_stopped() {
        return false;
    }
    let Ok(st) = fs.lstat(path) else {
        return false;
    };
    if !st.is_dir {
        return st.is_file && fs.unlink(path).is_ok();
    }
    let Ok(entries) = fs.read_dir(path) else {
        return false;
    };
    let mut ok = true;
    for entry in entries {
        if entry.name == "." || entry.name == ".." {
            continue;
        }
        if is_staging_name(&entry.name) {
            ok = false;
            continue;
        }
        let Some(child) = join_path(path, &entry.name) else {
            ok = false;
            continue;
        };
        if !rm_rf_depth(fs, tp, &child, depth + 1) {
            ok = false;
        }
    }
    if fs.rmdir(path).is_err() {
        ok = false;
    }
    ok
}

fn copy_file<F: MtpFs, T: MtpTransport>(
    fs: &mut F,
    tp: &T,
    status: &MtpStatus,
    buf: &mut [u8],
    src: &str,
    dst: &str,
    done: &mut u64,
) -> bool {
    let Ok(mut fin) = fs.open(src, OpenFlags::ReadOnly) else {
        return false;
    };
    let mut fout = match fs.open(dst, OpenFlags::WriteCreateExcl) {
        Ok(f) => f,
        Err(_) => {
            let _ = fs.close(fin);
            return false;
        }
    };
    let mut ok = true;
    loop {
        match fs.read(&mut fin, buf) {
            Ok(0) => break,
            Ok(n) => {
                let mut written = 0usize;
                while written < n {
                    match fs.write(&mut fout, &buf[written..n]) {
                        Ok(0) | Err(_) => {
                            ok = false;
                            break;
                        }
                        Ok(w) => written += w,
                    }
                }
                if !ok {
                    break;
                }
                *done = done.saturating_add(n as u64);
                status.xfer_progress(*done);
                if tp.is_stopped() {
                    ok = false;
                    break;
                }
            }
            Err(_) => {
                ok = false;
                break;
            }
        }
    }
    let _ = fs.close(fin);
    if fs.close(fout).is_err() {
        ok = false;
    }
    if !ok {
        let _ = fs.unlink(dst);
    }
    ok
}

/// Recursively copies `src` to `dst`, updating `status` copy progress.
pub fn copy_tree<F: MtpFs, T: MtpTransport>(
    fs: &mut F,
    tp: &T,
    status: &MtpStatus,
    buf: &mut [u8],
    src: &str,
    dst: &str,
) -> bool {
    let mut done = 0u64;
    copy_tree_depth(fs, tp, status, buf, src, dst, 0, &mut done)
}

fn rm_rf_rollback<F: MtpFs>(fs: &mut F, path: &str, depth: u32) {
    if depth >= MAX_TREE_DEPTH {
        return;
    }
    let Ok(st) = fs.lstat(path) else {
        return;
    };
    if !st.is_dir {
        if st.is_file {
            let _ = fs.unlink(path);
        }
        return;
    }
    if let Ok(entries) = fs.read_dir(path) {
        for entry in entries {
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            if let Some(child) = join_path(path, &entry.name) {
                rm_rf_rollback(fs, &child, depth + 1);
            }
        }
    }
    let _ = fs.rmdir(path);
}

#[allow(clippy::too_many_arguments)]
fn copy_tree_depth<F: MtpFs, T: MtpTransport>(
    fs: &mut F,
    tp: &T,
    status: &MtpStatus,
    buf: &mut [u8],
    src: &str,
    dst: &str,
    depth: u32,
    done: &mut u64,
) -> bool {
    if depth >= MAX_TREE_DEPTH || tp.is_stopped() {
        return false;
    }
    let Ok(st) = fs.lstat(src) else {
        return false;
    };
    if !st.is_dir {
        return st.is_file && copy_file(fs, tp, status, buf, src, dst, done);
    }
    if fs.mkdir(dst).is_err() {
        return false;
    }
    let Ok(entries) = fs.read_dir(src) else {
        rm_rf_rollback(fs, dst, depth);
        return false;
    };
    for entry in entries {
        if entry.name == "." || entry.name == ".." {
            continue;
        }
        if is_staging_name(&entry.name) {
            rm_rf_rollback(fs, dst, depth);
            return false;
        }
        let (Some(a), Some(b)) = (join_path(src, &entry.name), join_path(dst, &entry.name)) else {
            rm_rf_rollback(fs, dst, depth);
            return false;
        };
        if !copy_tree_depth(fs, tp, status, buf, &a, &b, depth + 1, done) {
            rm_rf_rollback(fs, dst, depth);
            return false;
        }
    }
    true
}
