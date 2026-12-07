#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kanso_mtp::{
    CommandRequest, ContainerHeader, ContainerType, DataContainer, DirEntry, FsError, MtpConfig,
    MtpFs, MtpResponder, MtpStatus, MtpTransport, OpenFlags, ResponseContainer, StatInfo,
    StatVfsInfo, StepOutcome, TransportError,
};

#[derive(Clone, Debug)]
pub enum MockNode {
    Dir { mtime: i64 },
    File { data: Vec<u8>, mtime: i64 },
    Symlink { target: String },
}

#[derive(Clone, Debug)]
pub struct OpenFile {
    pub path: String,
    pub pos: u64,
    pub writable: bool,
    pub data: Vec<u8>,
}

pub struct MockFs {
    pub nodes: BTreeMap<String, MockNode>,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub statvfs_fail: bool,
    pub now_ms_val: u64,
    pub utc_offset: i32,
    pub dt_unknown_names: Vec<String>,
    pub read_fail_after: Option<usize>,
    pub write_fail_after: Option<usize>,
    pub ftruncate_err: Option<FsError>,
    pub fsync_fail: bool,
    pub close_fail: bool,
    pub open_count: usize,
    pub unlink_calls: Vec<String>,
    pub stat_override_size: BTreeMap<String, u64>,
}

impl Default for MockFs {
    fn default() -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(String::from("sdmc:"), MockNode::Dir { mtime: 1_700_000_000 });
        Self {
            nodes,
            total_bytes: 64 * 1024 * 1024 * 1024,
            free_bytes: 32 * 1024 * 1024 * 1024,
            statvfs_fail: false,
            now_ms_val: 1000,
            utc_offset: 0,
            dt_unknown_names: Vec::new(),
            read_fail_after: None,
            write_fail_after: None,
            ftruncate_err: None,
            fsync_fail: false,
            close_fail: false,
            open_count: 0,
            unlink_calls: Vec::new(),
            stat_override_size: BTreeMap::new(),
        }
    }
}

impl MockFs {
    fn norm(path: &str) -> String {
        let p = path.trim_end_matches('/');
        if p.is_empty() { String::from("/") } else { String::from(p) }
    }

    pub fn add_dir(&mut self, path: &str) {
        self.nodes.insert(Self::norm(path), MockNode::Dir { mtime: 1_700_000_100 });
    }

    pub fn add_file(&mut self, path: &str, data: &[u8]) {
        self.nodes.insert(
            Self::norm(path),
            MockNode::File { data: data.to_vec(), mtime: 1_700_000_200 },
        );
    }

    pub fn add_symlink(&mut self, path: &str, target: &str) {
        self.nodes.insert(
            Self::norm(path),
            MockNode::Symlink { target: String::from(target) },
        );
    }

    pub fn get_file(&self, path: &str) -> Option<&[u8]> {
        match self.nodes.get(&Self::norm(path)) {
            Some(MockNode::File { data, .. }) => Some(data.as_slice()),
            _ => None,
        }
    }
}

impl MtpFs for MockFs {
    type File = OpenFile;

    fn now_ms(&self) -> u64 {
        self.now_ms_val
    }

    fn utc_offset_secs(&self, _unix_secs: i64) -> i32 {
        self.utc_offset
    }

    fn statvfs(&self, _path: &str) -> Result<StatVfsInfo, FsError> {
        if self.statvfs_fail {
            return Err(FsError::Io(5));
        }
        Ok(StatVfsInfo {
            total_bytes: self.total_bytes,
            free_bytes: self.free_bytes,
        })
    }

    fn lstat(&self, path: &str) -> Result<StatInfo, FsError> {
        let key = Self::norm(path);
        match self.nodes.get(&key) {
            Some(MockNode::Dir { mtime }) => Ok(StatInfo {
                is_dir: true,
                is_file: false,
                size: 0,
                mtime_secs: *mtime,
            }),
            Some(MockNode::File { data, mtime }) => Ok(StatInfo {
                is_dir: false,
                is_file: true,
                size: self.stat_override_size.get(&key).copied().unwrap_or(data.len() as u64),
                mtime_secs: *mtime,
            }),
            Some(MockNode::Symlink { .. }) => Ok(StatInfo {
                is_dir: false,
                is_file: false,
                size: 0,
                mtime_secs: 0,
            }),
            None => Err(FsError::NotFound),
        }
    }

    fn read_dir(&mut self, path: &str) -> Result<Vec<DirEntry>, FsError> {
        let dir_key = Self::norm(path);
        match self.nodes.get(&dir_key) {
            Some(MockNode::Dir { .. }) => {}
            Some(_) => return Err(FsError::InvalidInput),
            None => return Err(FsError::NotFound),
        }
        let prefix = format!("{dir_key}/");
        let mut out = Vec::new();
        for (k, node) in &self.nodes {
            if let Some(rest) = k.strip_prefix(&prefix) {
                if !rest.is_empty() && !rest.contains('/') {
                    let unknown = self.dt_unknown_names.iter().any(|n| n == rest);
                    let (is_dir, is_file) = if unknown {
                        (false, false)
                    } else {
                        match node {
                            MockNode::Dir { .. } => (true, false),
                            MockNode::File { .. } => (false, true),
                            MockNode::Symlink { .. } => (false, false),
                        }
                    };
                    out.push(DirEntry {
                        name: String::from(rest),
                        is_dir,
                        is_file,
                    });
                }
            }
        }
        Ok(out)
    }

    fn open(&mut self, path: &str, flags: OpenFlags) -> Result<Self::File, FsError> {
        let key = Self::norm(path);
        match flags {
            OpenFlags::ReadOnly => match self.nodes.get(&key) {
                Some(MockNode::File { data, .. }) => {
                    self.open_count += 1;
                    Ok(OpenFile { path: key, pos: 0, writable: false, data: data.clone() })
                }
                Some(_) => Err(FsError::InvalidInput),
                None => Err(FsError::NotFound),
            },
            OpenFlags::WriteCreateExcl => {
                if self.nodes.contains_key(&key) {
                    return Err(FsError::AlreadyExists);
                }
                self.nodes.insert(key.clone(), MockNode::File { data: Vec::new(), mtime: 1_700_000_300 });
                self.open_count += 1;
                Ok(OpenFile { path: key, pos: 0, writable: true, data: Vec::new() })
            }
        }
    }

    fn read(&mut self, file: &mut Self::File, buf: &mut [u8]) -> Result<usize, FsError> {
        if let Some(rem) = self.read_fail_after.as_mut() {
            if *rem == 0 {
                return Err(FsError::Io(5));
            }
            let max = (*rem).min(buf.len());
            let avail = file.data.len().saturating_sub(file.pos as usize);
            let n = max.min(avail);
            buf[..n].copy_from_slice(&file.data[file.pos as usize..file.pos as usize + n]);
            file.pos += n as u64;
            *rem -= n;
            return Ok(n);
        }
        let avail = file.data.len().saturating_sub(file.pos as usize);
        let n = buf.len().min(avail);
        buf[..n].copy_from_slice(&file.data[file.pos as usize..file.pos as usize + n]);
        file.pos += n as u64;
        Ok(n)
    }

    fn write(&mut self, file: &mut Self::File, buf: &[u8]) -> Result<usize, FsError> {
        if !file.writable {
            return Err(FsError::AccessDenied);
        }
        if let Some(rem) = self.write_fail_after.as_mut() {
            if *rem == 0 {
                return Err(FsError::NoSpace);
            }
            let n = (*rem).min(buf.len());
            let pos = file.pos as usize;
            if pos + n > file.data.len() {
                file.data.resize(pos + n, 0);
            }
            file.data[pos..pos + n].copy_from_slice(&buf[..n]);
            file.pos += n as u64;
            *rem -= n;
            return Ok(n);
        }
        let pos = file.pos as usize;
        if pos + buf.len() > file.data.len() {
            file.data.resize(pos + buf.len(), 0);
        }
        file.data[pos..pos + buf.len()].copy_from_slice(buf);
        file.pos += buf.len() as u64;
        Ok(buf.len())
    }

    fn seek(&mut self, file: &mut Self::File, offset: u64) -> Result<u64, FsError> {
        file.pos = offset;
        Ok(offset)
    }

    fn file_size(&mut self, file: &mut Self::File) -> Result<u64, FsError> {
        Ok(file.data.len() as u64)
    }

    fn ftruncate(&mut self, file: &mut Self::File, len: u64) -> Result<(), FsError> {
        if let Some(err) = self.ftruncate_err {
            return Err(err);
        }
        file.data.resize(len as usize, 0);
        Ok(())
    }

    fn fsync(&mut self, _file: &mut Self::File) -> Result<(), FsError> {
        if self.fsync_fail { Err(FsError::Io(5)) } else { Ok(()) }
    }

    fn close(&mut self, file: Self::File) -> Result<(), FsError> {
        self.open_count = self.open_count.saturating_sub(1);
        if file.writable {
            self.nodes.insert(
                file.path,
                MockNode::File { data: file.data, mtime: 1_700_000_300 },
            );
        }
        if self.close_fail { Err(FsError::Io(5)) } else { Ok(()) }
    }

    fn mkdir(&mut self, path: &str) -> Result<(), FsError> {
        let key = Self::norm(path);
        if self.nodes.contains_key(&key) {
            return Err(FsError::AlreadyExists);
        }
        self.nodes.insert(key, MockNode::Dir { mtime: 1_700_000_100 });
        Ok(())
    }

    fn rmdir(&mut self, path: &str) -> Result<(), FsError> {
        let key = Self::norm(path);
        let prefix = format!("{key}/");
        if self.nodes.keys().any(|k| k.starts_with(&prefix)) {
            return Err(FsError::NotEmpty);
        }
        match self.nodes.remove(&key) {
            Some(MockNode::Dir { .. }) => Ok(()),
            Some(other) => {
                self.nodes.insert(key, other);
                Err(FsError::InvalidInput)
            }
            None => Err(FsError::NotFound),
        }
    }

    fn unlink(&mut self, path: &str) -> Result<(), FsError> {
        let key = Self::norm(path);
        self.unlink_calls.push(key.clone());
        match self.nodes.remove(&key) {
            Some(MockNode::File { .. }) => Ok(()),
            Some(other) => {
                self.nodes.insert(key, other);
                Err(FsError::InvalidInput)
            }
            None => Err(FsError::NotFound),
        }
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), FsError> {
        let fkey = Self::norm(from);
        let tkey = Self::norm(to);
        if !self.nodes.contains_key(&fkey) {
            return Err(FsError::NotFound);
        }
        if self.nodes.contains_key(&tkey) {
            return Err(FsError::AlreadyExists);
        }
        let prefix = format!("{fkey}/");
        let keys: Vec<String> = self
            .nodes
            .keys()
            .filter(|k| *k == &fkey || k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in keys {
            let suffix = &k[fkey.len()..];
            let new_k = format!("{tkey}{suffix}");
            if let Some(v) = self.nodes.remove(&k) {
                self.nodes.insert(new_k, v);
            }
        }
        Ok(())
    }
}

pub struct MockTransport {
    pub rx_queue: VecDeque<Result<Vec<u8>, TransportError>>,
    pub tx_writes: Vec<Vec<u8>>,
    pub configured: bool,
    pub wait_err: Option<TransportError>,
    pub mps: u32,
    pub stopped: Arc<AtomicBool>,
    pub stop_after_writes: Option<usize>,
    pub reset_halt_calls: usize,
    pub stall_calls: usize,
    pub pending_rx: Option<(*mut u8, usize)>,
    pub pending_tx_len: Option<usize>,
}

impl Default for MockTransport {
    fn default() -> Self {
        Self {
            rx_queue: VecDeque::new(),
            tx_writes: Vec::new(),
            configured: true,
            wait_err: None,
            mps: 512,
            stopped: Arc::new(AtomicBool::new(false)),
            stop_after_writes: None,
            reset_halt_calls: 0,
            stall_calls: 0,
            pending_rx: None,
            pending_tx_len: None,
        }
    }
}

impl MockTransport {
    pub fn push_cmd(&mut self, code: u16, tid: u32, params: &[u32]) {
        let cmd = CommandRequest::new(code, tid, params).expect("valid cmd");
        self.rx_queue.push_back(Ok(cmd.to_vec()));
    }

    pub fn push_data(&mut self, code: u16, tid: u32, payload: &[u8]) {
        self.rx_queue.push_back(Ok(DataContainer::encode(code, tid, payload)));
    }

    pub fn push_rx(&mut self, bytes: Vec<u8>) {
        self.rx_queue.push_back(Ok(bytes));
    }

    pub fn pop_tx_response(&mut self) -> ResponseContainer {
        let raw = self.tx_writes.pop().expect("expected response write");
        ResponseContainer::parse(&raw).expect("valid response")
    }

    pub fn pop_tx_data_and_response(&mut self) -> (ContainerHeader, Vec<u8>, ResponseContainer) {
        let resp_raw = self.tx_writes.pop().expect("expected response write");
        let resp = ResponseContainer::parse(&resp_raw).expect("valid response");
        let mut combined = Vec::new();
        for w in self.tx_writes.drain(..) {
            combined.extend_from_slice(&w);
        }
        let hdr = ContainerHeader::parse(&combined).expect("valid data header");
        assert_eq!(hdr.container_type, ContainerType::Data);
        let payload = combined[12..].to_vec();
        (hdr, payload, resp)
    }
}

impl MtpTransport for MockTransport {
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    fn wait_configured(&mut self, _timeout_ms: u32) -> Result<(), TransportError> {
        if self.is_stopped() {
            return Err(TransportError::Stopped);
        }
        if let Some(e) = self.wait_err {
            return Err(e);
        }
        if self.configured { Ok(()) } else { Err(TransportError::Timeout) }
    }

    fn is_configured(&self) -> bool {
        self.configured
    }

    fn max_packet_size(&self) -> u32 {
        self.mps
    }

    fn read_begin(&mut self, buf: &mut [u8]) -> Result<(), TransportError> {
        assert_eq!(buf.as_ptr() as usize % 4096, 0, "read buffer not 4KiB aligned");
        self.pending_rx = Some((buf.as_mut_ptr(), buf.len()));
        Ok(())
    }

    fn read_end(&mut self, _timeout_ms: u32) -> Result<usize, TransportError> {
        let (ptr, cap) = self.pending_rx.take().expect("read_end without read_begin");
        if self.is_stopped() {
            return Err(TransportError::Stopped);
        }
        match self.rx_queue.pop_front() {
            Some(Ok(bytes)) => {
                let n = bytes.len().min(cap);
                unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, n); }
                Ok(n)
            }
            Some(Err(e)) => Err(e),
            None => Err(TransportError::Disconnected),
        }
    }

    fn write_begin(&mut self, buf: &[u8]) -> Result<(), TransportError> {
        assert_eq!(buf.as_ptr() as usize % 4096, 0, "write buffer not 4KiB aligned");
        self.tx_writes.push(buf.to_vec());
        self.pending_tx_len = Some(buf.len());
        if let Some(limit) = self.stop_after_writes {
            if self.tx_writes.len() >= limit {
                self.stopped.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    fn write_end(&mut self, _timeout_ms: u32) -> Result<usize, TransportError> {
        let len = self.pending_tx_len.take().expect("write_end without write_begin");
        Ok(len)
    }

    fn reset_halt(&mut self) {
        self.reset_halt_calls += 1;
        self.pending_rx = None;
        self.pending_tx_len = None;
    }

    fn stall(&mut self) -> Result<(), TransportError> {
        self.stall_calls += 1;
        self.reset_halt();
        Ok(())
    }
}

pub fn test_config() -> MtpConfig {
    MtpConfig {
        buf_size: 8192,
        ..MtpConfig::default()
    }
}

pub fn open_test_session<'a>(
    status: &'a MtpStatus,
    fs: &mut MockFs,
    tp: &mut MockTransport,
) -> MtpResponder<'a> {
    let mut r = MtpResponder::try_new(test_config(), status).expect("responder");
    tp.push_cmd(kanso_mtp::Opcode::OpenSession as u16, 1, &[1]);
    assert_eq!(r.step(fs, tp), StepOutcome::Continue);
    let resp = tp.pop_tx_response();
    assert_eq!(resp.code, kanso_mtp::ResponseCode::Ok as u16);
    r
}
