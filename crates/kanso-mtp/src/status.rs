//! Atomic, lock-free MTP responder status snapshot shared between worker and UI.

use core::hint::spin_loop;
use core::sync::atomic::{fence, AtomicU32, AtomicU64, AtomicU8, Ordering};

/// Number of log lines kept in the status ring buffer.
pub const STATUS_LOG_LINES: usize = 14;
/// Maximum byte length of a single status log or filename buffer (incl. NUL).
pub const STATUS_LINE_LEN: usize = 96;
/// Maximum byte length of the error message buffer (two UI lines).
pub const STATUS_ERROR_LEN: usize = 2 * STATUS_LINE_LEN;

/// High-level state of the MTP responder and USB transport.
#[repr(u8)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum AppState {
    #[default]
    Starting = 0,
    WaitingCable = 1,
    Connected = 2,
    Session = 3,
    Transfer = 4,
    Error = 5,
}

impl AppState {
    /// Converts a raw `u8` state into an [`AppState`].
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Starting,
            1 => Self::WaitingCable,
            2 => Self::Connected,
            3 => Self::Session,
            4 => Self::Transfer,
            5 => Self::Error,
            _ => Self::Starting,
        }
    }
}

/// Direction of an active file transfer.
#[repr(u8)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum XferDir {
    #[default]
    None = 0,
    ToPc = 1,
    ToSwitch = 2,
    Copy = 3,
}

impl XferDir {
    /// Converts a raw `u8` direction into an [`XferDir`].
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ToPc,
            2 => Self::ToSwitch,
            3 => Self::Copy,
            _ => Self::None,
        }
    }
}

/// Consistent point-in-time snapshot of [`MtpStatus`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub state: AppState,
    pub error: [u8; STATUS_ERROR_LEN],
    pub usb_speed_mps: u32,
    pub dir: XferDir,
    pub name: [u8; STATUS_LINE_LEN],
    pub done: u64,
    pub total: u64,
    pub start_ms: u64,
    pub bytes_to_pc: u64,
    pub bytes_to_switch: u64,
    pub files_to_pc: u32,
    pub files_to_switch: u32,
    /// Files and folders the host deleted, moved or renamed this session (see [`MtpStatus::sd_changed`]).
    pub sd_changes: u32,
    pub log: [[u8; STATUS_LINE_LEN]; STATUS_LOG_LINES],
    pub log_head: u32,
}

impl Default for StatusSnapshot {
    fn default() -> Self {
        Self {
            state: AppState::Starting,
            error: [0u8; STATUS_ERROR_LEN],
            usb_speed_mps: 0,
            dir: XferDir::None,
            name: [0u8; STATUS_LINE_LEN],
            done: 0,
            total: 0,
            start_ms: 0,
            bytes_to_pc: 0,
            bytes_to_switch: 0,
            files_to_pc: 0,
            files_to_switch: 0,
            sd_changes: 0,
            log: [[0u8; STATUS_LINE_LEN]; STATUS_LOG_LINES],
            log_head: 0,
        }
    }
}

fn cstr_from_buf(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("")
}

impl StatusSnapshot {
    pub fn error_str(&self) -> &str {
        cstr_from_buf(&self.error)
    }

    pub fn name_str(&self) -> &str {
        cstr_from_buf(&self.name)
    }

    /// Returns the raw ring slot `slot_idx` (`0..STATUS_LOG_LINES`) as UTF-8.
    pub fn log_slot(&self, slot_idx: usize) -> Option<&str> {
        self.log.get(slot_idx).map(|line| cstr_from_buf(line))
    }

    /// Returns the number of populated log lines (`<= STATUS_LOG_LINES`).
    pub const fn recent_log_count(&self) -> usize {
        let head = self.log_head as usize;
        if head < STATUS_LOG_LINES {
            head
        } else {
            STATUS_LOG_LINES
        }
    }

    /// Returns the `idx`-th recent log line ordered oldest-to-newest.
    pub fn recent_log(&self, idx: usize) -> Option<&str> {
        let count = self.recent_log_count();
        if idx >= count {
            return None;
        }
        let start = (self.log_head as usize).saturating_sub(count);
        let slot = (start + idx) % STATUS_LOG_LINES;
        self.log_slot(slot)
    }
}

fn write_atomic_str(dst: &[AtomicU8], s: &str) {
    let max_len = dst.len().saturating_sub(1);
    let bytes = s.as_bytes();
    let mut copy_len = bytes.len().min(max_len);
    while copy_len > 0 && !s.is_char_boundary(copy_len) {
        copy_len -= 1;
    }
    for (i, slot) in dst.iter().enumerate() {
        let b = bytes.get(i).copied().filter(|_| i < copy_len).unwrap_or(0);
        slot.store(b, Ordering::Relaxed);
    }
}

fn read_atomic_buf<const N: usize>(src: &[AtomicU8; N]) -> [u8; N] {
    let mut out = [0u8; N];
    for (dst, atom) in out.iter_mut().zip(src.iter()) {
        *dst = atom.load(Ordering::Relaxed);
    }
    out
}

/// Lock-free atomic status store using a sequence lock for consistent snapshots.
pub struct MtpStatus {
    seq: AtomicU64,
    state: AtomicU8,
    error: [AtomicU8; STATUS_ERROR_LEN],
    usb_speed_mps: AtomicU32,
    dir: AtomicU8,
    name: [AtomicU8; STATUS_LINE_LEN],
    done: AtomicU64,
    total: AtomicU64,
    start_ms: AtomicU64,
    bytes_to_pc: AtomicU64,
    bytes_to_switch: AtomicU64,
    files_to_pc: AtomicU32,
    files_to_switch: AtomicU32,
    sd_changes: AtomicU32,
    log: [[AtomicU8; STATUS_LINE_LEN]; STATUS_LOG_LINES],
    log_head: AtomicU32,
}

impl Default for MtpStatus {
    fn default() -> Self {
        Self::new()
    }
}

impl MtpStatus {
    /// Creates a zero-initialized [`MtpStatus`] suitable for `static` placement.
    pub const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            state: AtomicU8::new(AppState::Starting as u8),
            error: [const { AtomicU8::new(0) }; STATUS_ERROR_LEN],
            usb_speed_mps: AtomicU32::new(0),
            dir: AtomicU8::new(XferDir::None as u8),
            name: [const { AtomicU8::new(0) }; STATUS_LINE_LEN],
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            start_ms: AtomicU64::new(0),
            bytes_to_pc: AtomicU64::new(0),
            bytes_to_switch: AtomicU64::new(0),
            files_to_pc: AtomicU32::new(0),
            files_to_switch: AtomicU32::new(0),
            sd_changes: AtomicU32::new(0),
            log: [const { [const { AtomicU8::new(0) }; STATUS_LINE_LEN] }; STATUS_LOG_LINES],
            log_head: AtomicU32::new(0),
        }
    }

    fn write_locked(&self, f: impl FnOnce(&Self)) {
        let mut cur = self.seq.load(Ordering::Relaxed);
        loop {
            if (cur & 1) != 0 {
                spin_loop();
                cur = self.seq.load(Ordering::Relaxed);
                continue;
            }
            match self.seq.compare_exchange_weak(cur, cur.wrapping_add(1), Ordering::Acquire, Ordering::Relaxed) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
        fence(Ordering::Release);
        f(self);
        self.seq.store(cur.wrapping_add(2), Ordering::Release);
    }

    /// Resets all status fields, counters, and log lines.
    pub fn reset(&self) {
        self.write_locked(|s| {
            s.state.store(AppState::Starting as u8, Ordering::Relaxed);
            write_atomic_str(&s.error, "");
            s.usb_speed_mps.store(0, Ordering::Relaxed);
            s.dir.store(XferDir::None as u8, Ordering::Relaxed);
            write_atomic_str(&s.name, "");
            s.done.store(0, Ordering::Relaxed);
            s.total.store(0, Ordering::Relaxed);
            s.start_ms.store(0, Ordering::Relaxed);
            s.bytes_to_pc.store(0, Ordering::Relaxed);
            s.bytes_to_switch.store(0, Ordering::Relaxed);
            s.files_to_pc.store(0, Ordering::Relaxed);
            s.files_to_switch.store(0, Ordering::Relaxed);
            s.sd_changes.store(0, Ordering::Relaxed);
            for line in &s.log {
                write_atomic_str(line, "");
            }
            s.log_head.store(0, Ordering::Relaxed);
        });
    }

    pub fn set_state(&self, state: AppState) {
        self.write_locked(|s| {
            s.state.store(state as u8, Ordering::Relaxed);
        });
    }

    pub fn set_error(&self, msg: &str) {
        self.write_locked(|s| {
            write_atomic_str(&s.error, msg);
            s.state.store(AppState::Error as u8, Ordering::Relaxed);
        });
    }

    pub fn set_speed(&self, mps: u32) {
        self.write_locked(|s| {
            s.usb_speed_mps.store(mps, Ordering::Relaxed);
        });
    }

    /// Appends a message to the circular event log.
    pub fn log(&self, msg: &str) {
        self.write_locked(|s| {
            let head = s.log_head.load(Ordering::Relaxed);
            let slot = (head as usize) % STATUS_LOG_LINES;
            if let Some(dst) = s.log.get(slot) {
                write_atomic_str(dst, msg);
            }
            s.log_head.store(head.wrapping_add(1), Ordering::Relaxed);
        });
    }

    /// Marks the start of a transfer and transitions state to [`AppState::Transfer`].
    pub fn xfer_begin(&self, dir: XferDir, name: &str, total: u64, now_ms: u64) {
        self.write_locked(|s| {
            s.state.store(AppState::Transfer as u8, Ordering::Relaxed);
            s.dir.store(dir as u8, Ordering::Relaxed);
            write_atomic_str(&s.name, name);
            s.done.store(0, Ordering::Relaxed);
            s.total.store(total, Ordering::Relaxed);
            s.start_ms.store(now_ms, Ordering::Relaxed);
        });
    }

    /// Updates transferred byte progress lock-free without bumping the seqlock.
    pub fn xfer_progress(&self, done: u64) {
        self.done.store(done, Ordering::Release);
    }

    /// Completes the active transfer, updating session totals on `ok` and returning to `Session`.
    pub fn xfer_end(&self, ok: bool) {
        self.write_locked(|s| {
            let dir = XferDir::from_u8(s.dir.load(Ordering::Relaxed));
            let done = s.done.load(Ordering::Relaxed);
            if ok {
                match dir {
                    XferDir::ToPc => {
                        let prev_b = s.bytes_to_pc.load(Ordering::Relaxed);
                        let prev_f = s.files_to_pc.load(Ordering::Relaxed);
                        s.bytes_to_pc.store(prev_b.saturating_add(done), Ordering::Relaxed);
                        s.files_to_pc.store(prev_f.saturating_add(1), Ordering::Relaxed);
                    }
                    XferDir::ToSwitch => {
                        let prev_b = s.bytes_to_switch.load(Ordering::Relaxed);
                        let prev_f = s.files_to_switch.load(Ordering::Relaxed);
                        s.bytes_to_switch.store(prev_b.saturating_add(done), Ordering::Relaxed);
                        s.files_to_switch.store(prev_f.saturating_add(1), Ordering::Relaxed);
                    }
                    XferDir::None | XferDir::Copy => {}
                }
            }
            s.dir.store(XferDir::None as u8, Ordering::Relaxed);
            if AppState::from_u8(s.state.load(Ordering::Relaxed)) == AppState::Transfer {
                s.state.store(AppState::Session as u8, Ordering::Relaxed);
            }
        });
    }

    /// Counts a file or folder the host deleted, moved or renamed: the menu rescans its library when the count
    /// grows, as it does for a received file.
    pub fn sd_changed(&self) {
        self.write_locked(|s| {
            let prev = s.sd_changes.load(Ordering::Relaxed);
            s.sd_changes.store(prev.saturating_add(1), Ordering::Relaxed);
        });
    }

    /// Reads a consistent lock-free snapshot via the seqlock retry loop.
    pub fn snapshot(&self) -> StatusSnapshot {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if (s1 & 1) != 0 {
                spin_loop();
                continue;
            }
            let mut log = [[0u8; STATUS_LINE_LEN]; STATUS_LOG_LINES];
            for (dst, src) in log.iter_mut().zip(self.log.iter()) {
                *dst = read_atomic_buf(src);
            }
            let snap = StatusSnapshot {
                state: AppState::from_u8(self.state.load(Ordering::Relaxed)),
                error: read_atomic_buf(&self.error),
                usb_speed_mps: self.usb_speed_mps.load(Ordering::Relaxed),
                dir: XferDir::from_u8(self.dir.load(Ordering::Relaxed)),
                name: read_atomic_buf(&self.name),
                done: self.done.load(Ordering::Acquire),
                total: self.total.load(Ordering::Relaxed),
                start_ms: self.start_ms.load(Ordering::Relaxed),
                bytes_to_pc: self.bytes_to_pc.load(Ordering::Relaxed),
                bytes_to_switch: self.bytes_to_switch.load(Ordering::Relaxed),
                files_to_pc: self.files_to_pc.load(Ordering::Relaxed),
                files_to_switch: self.files_to_switch.load(Ordering::Relaxed),
                sd_changes: self.sd_changes.load(Ordering::Relaxed),
                log,
                log_head: self.log_head.load(Ordering::Relaxed),
            };
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Acquire) == s1 {
                return snap;
            }
        }
    }
}
