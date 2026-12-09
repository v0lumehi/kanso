use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use kanso_unpack::{CancelToken, DirEntry, OpenMode, UnpackError, UnpackFile, UnpackFs};

#[derive(Default)]
struct FsInner {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    cancel_on_write_path: Option<(String, Arc<CancelToken>, usize)>,
    write_hits: usize,
    fail_on_write_path: Option<String>,
}

/// Deterministic in-memory `UnpackFs` for unit and integration tests.
#[derive(Clone)]
pub struct MemFs {
    inner: Arc<Mutex<FsInner>>,
}

impl Default for MemFs {
    fn default() -> Self {
        Self::new()
    }
}

impl MemFs {
    pub fn new() -> Self {
        let mut dirs = BTreeSet::new();
        dirs.insert(String::from("/"));
        Self {
            inner: Arc::new(Mutex::new(FsInner {
                files: BTreeMap::new(),
                dirs,
                cancel_on_write_path: None,
                write_hits: 0,
                fail_on_write_path: None,
            })),
        }
    }

    pub fn write_file(&self, path: &str, data: &[u8]) {
        let norm = normalize_path(path);
        let mut g = self.inner.lock().unwrap();
        ensure_parents(&mut g.dirs, &norm);
        g.files.insert(norm, data.to_vec());
    }

    pub fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        let norm = normalize_path(path);
        self.inner.lock().unwrap().files.get(&norm).cloned()
    }

    pub fn is_dir(&self, path: &str) -> bool {
        self.inner.lock().unwrap().dirs.contains(&normalize_path(path))
    }

    pub fn all_paths(&self) -> Vec<String> {
        self.inner.lock().unwrap().files.keys().cloned().collect()
    }

    pub fn trigger_cancel_on_write(&self, substr: &str, token: Arc<CancelToken>, after_writes: usize) {
        let mut g = self.inner.lock().unwrap();
        g.cancel_on_write_path = Some((String::from(substr), token, after_writes));
        g.write_hits = 0;
    }

    pub fn trigger_fail_on_write(&self, substr: &str) {
        let mut g = self.inner.lock().unwrap();
        g.fail_on_write_path = Some(String::from(substr));
    }
}

fn normalize_path(path: &str) -> String {
    let mut s = path.replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}

fn ensure_parents(dirs: &mut BTreeSet<String>, path: &str) {
    let mut cur = String::new();
    for (idx, part) in path.split('/').enumerate() {
        if idx == 0 && part.is_empty() {
            cur.push('/');
            dirs.insert(cur.clone());
            continue;
        }
        if part.is_empty() {
            continue;
        }
        let next = if cur.is_empty() {
            String::from(part)
        } else if cur == "/" {
            format!("/{part}")
        } else {
            format!("{cur}/{part}")
        };
        if next != path {
            dirs.insert(next.clone());
        }
        cur = next;
    }
}

pub struct MemFile {
    inner: Arc<Mutex<FsInner>>,
    path: String,
    pos: usize,
    writable: bool,
}

impl UnpackFile for MemFile {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, UnpackError> {
        let g = self.inner.lock().unwrap();
        let data = g
            .files
            .get(&self.path)
            .ok_or_else(|| UnpackError::Io(format!("File missing: {}", self.path)))?;
        if self.pos >= data.len() {
            return Ok(0);
        }
        let n = (data.len() - self.pos).min(buf.len());
        buf[..n].copy_from_slice(&data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }

    fn write(&mut self, buf: &[u8]) -> Result<usize, UnpackError> {
        if !self.writable {
            return Err(UnpackError::Io(String::from("File not writable")));
        }
        let mut g = self.inner.lock().unwrap();
        if let Some(ref fail_sub) = g.fail_on_write_path {
            if self.path.contains(fail_sub) {
                return Err(UnpackError::Io(format!("Injected write failure on {}", self.path)));
            }
        }
        let trigger = if let Some((ref sub, ref tok, target)) = g.cancel_on_write_path {
            if self.path.contains(sub) {
                Some((Arc::clone(tok), target))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((tok, target)) = trigger {
            g.write_hits += 1;
            if g.write_hits >= target {
                tok.cancel();
            }
        }
        let data = g
            .files
            .get_mut(&self.path)
            .ok_or_else(|| UnpackError::Io(format!("File missing: {}", self.path)))?;
        let end = self.pos + buf.len();
        if end > data.len() {
            data.resize(end, 0);
        }
        data[self.pos..end].copy_from_slice(buf);
        self.pos = end;
        Ok(buf.len())
    }

    fn seek(&mut self, pos: u64) -> Result<(), UnpackError> {
        self.pos = usize::try_from(pos).map_err(|_| UnpackError::Overflow("seek"))?;
        Ok(())
    }

    fn size(&mut self) -> Result<u64, UnpackError> {
        let g = self.inner.lock().unwrap();
        let data = g
            .files
            .get(&self.path)
            .ok_or_else(|| UnpackError::Io(format!("File missing: {}", self.path)))?;
        Ok(data.len() as u64)
    }

    fn flush(&mut self) -> Result<(), UnpackError> {
        Ok(())
    }
}

impl UnpackFs for MemFs {
    type File = MemFile;

    fn open(&self, path: &str, mode: OpenMode) -> Result<Self::File, UnpackError> {
        let norm = normalize_path(path);
        let mut g = self.inner.lock().unwrap();
        match mode {
            OpenMode::Read => {
                if !g.files.contains_key(&norm) {
                    return Err(UnpackError::Io(format!("Cannot open: {norm}")));
                }
                Ok(MemFile {
                    inner: Arc::clone(&self.inner),
                    path: norm,
                    pos: 0,
                    writable: false,
                })
            }
            OpenMode::WriteTruncate => {
                ensure_parents(&mut g.dirs, &norm);
                g.files.insert(norm.clone(), Vec::new());
                Ok(MemFile {
                    inner: Arc::clone(&self.inner),
                    path: norm,
                    pos: 0,
                    writable: true,
                })
            }
            OpenMode::ReadWriteCreate => {
                ensure_parents(&mut g.dirs, &norm);
                g.files.entry(norm.clone()).or_default();
                Ok(MemFile {
                    inner: Arc::clone(&self.inner),
                    path: norm,
                    pos: 0,
                    writable: true,
                })
            }
        }
    }

    fn exists(&self, path: &str) -> bool {
        let norm = normalize_path(path);
        let g = self.inner.lock().unwrap();
        g.files.contains_key(&norm) || g.dirs.contains(&norm)
    }

    fn create_dir_all(&self, path: &str) -> Result<(), UnpackError> {
        let norm = normalize_path(path);
        let mut g = self.inner.lock().unwrap();
        ensure_parents(&mut g.dirs, &norm);
        g.dirs.insert(norm);
        Ok(())
    }

    fn remove_file(&self, path: &str) -> Result<(), UnpackError> {
        let norm = normalize_path(path);
        let mut g = self.inner.lock().unwrap();
        g.files.remove(&norm);
        Ok(())
    }

    fn remove_dir_all(&self, path: &str) -> Result<(), UnpackError> {
        let norm = normalize_path(path);
        let prefix = format!("{norm}/");
        let mut g = self.inner.lock().unwrap();
        g.files.retain(|k, _| k != &norm && !k.starts_with(&prefix));
        g.dirs.retain(|k| k != &norm && !k.starts_with(&prefix));
        Ok(())
    }

    fn read_dir(&self, path: &str) -> Result<Vec<DirEntry>, UnpackError> {
        let norm = normalize_path(path);
        let prefix = if norm == "/" {
            String::from("/")
        } else {
            format!("{norm}/")
        };
        let g = self.inner.lock().unwrap();
        if !g.dirs.contains(&norm) {
            return Err(UnpackError::Io(format!("Directory not found: {norm}")));
        }
        let mut out = Vec::new();
        for d in &g.dirs {
            if let Some(rest) = d.strip_prefix(&prefix) {
                if !rest.is_empty() && !rest.contains('/') {
                    out.push(DirEntry {
                        name: String::from(rest),
                        is_dir: true,
                        size: 0,
                    });
                }
            }
        }
        for (f, data) in &g.files {
            if let Some(rest) = f.strip_prefix(&prefix) {
                if !rest.is_empty() && !rest.contains('/') {
                    out.push(DirEntry {
                        name: String::from(rest),
                        is_dir: false,
                        size: data.len() as u64,
                    });
                }
            }
        }
        Ok(out)
    }
}
