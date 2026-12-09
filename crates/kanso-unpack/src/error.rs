//! Progress reporting, cancellation token, and error types for `kanso-unpack`.

use alloc::string::String;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};

/// Lifecycle states matching `KansoUnpackState`.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum UnpackState {
    #[default]
    Idle = 0,
    Running = 1,
    Done = 2,
    Failed = 3,
    Cancelled = 4,
}

/// Snapshot of current unpack progress.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnpackProgress {
    pub state: UnpackState,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub phase: String,
    pub error: String,
    pub out_dir: String,
}

/// Receives progress updates during [`crate::run_unpack`].
pub trait ProgressSink {
    fn on_progress(&mut self, progress: &UnpackProgress);

    /// A clock in microseconds for the timing lines of [`ProgressSink::note`]; 0 when the sink has none.
    fn now_us(&self) -> u64 {
        0
    }

    /// One line of the unpack's timing log (where the time goes: read, zstd, SHA-256, write).
    fn note(&mut self, _line: &str) {}
}

impl ProgressSink for UnpackProgress {
    fn on_progress(&mut self, progress: &UnpackProgress) {
        *self = progress.clone();
    }
}

impl<F: FnMut(&UnpackProgress)> ProgressSink for F {
    fn on_progress(&mut self, progress: &UnpackProgress) {
        self(progress);
    }
}

/// Cooperative cancellation token shared across threads.
#[derive(Debug, Default)]
pub struct CancelToken {
    flag: AtomicBool,
}

impl CancelToken {
    /// Creates an uncancelled token.
    pub const fn new() -> Self {
        Self {
            flag: AtomicBool::new(false),
        }
    }

    /// Requests cancellation.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
    }

    /// Returns `true` if cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    /// Resets the cancellation state to `false`.
    pub fn reset(&self) {
        self.flag.store(false, Ordering::Release);
    }
}

/// Errors returned by `kanso-unpack`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnpackError {
    Cancelled,
    InvalidInput(&'static str),
    Io(String),
    ProdKeysNotFound,
    MissingHeaderKey,
    MissingKey {
        kind: &'static str,
        detail: String,
    },
    InvalidFormat(String),
    UnsupportedVersion(String),
    Zstd(String),
    Overflow(&'static str),
}

impl fmt::Display for UnpackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Cancelled"),
            Self::InvalidInput(msg) => f.write_str(msg),
            Self::Io(msg) => f.write_str(msg),
            Self::ProdKeysNotFound => {
                f.write_str("prod.keys not found (/switch/prod.keys or /prod.keys)")
            }
            Self::MissingHeaderKey => f.write_str("prod.keys missing header_key"),
            Self::MissingKey { kind, detail } => write!(f, "Missing {kind}: {detail}"),
            Self::InvalidFormat(msg) => f.write_str(msg),
            Self::UnsupportedVersion(msg) => f.write_str(msg),
            Self::Zstd(msg) => f.write_str(msg),
            Self::Overflow(msg) => write!(f, "Numeric overflow: {msg}"),
        }
    }
}
