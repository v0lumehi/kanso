//! Platform-agnostic filesystem, USB bulk transport, and aligned DMA buffer abstractions.

use alloc::alloc::{alloc_zeroed, dealloc, Layout};
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;

use crate::packet::CMD_BUF_SZ;

/// Required byte alignment for Switch 2 `usb:ds` DMA transfer buffers (4 KiB page).
pub const DMA_ALIGN: usize = 0x1000;
/// Default ping-pong transfer buffer size (1 MiB).
pub const DEFAULT_BUF_SIZE: usize = 1 << 20;

/// Configuration for [`crate::MtpResponder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MtpConfig {
    pub root_path: String,
    pub storage_desc: String,
    pub manufacturer: String,
    pub model: String,
    pub friendly_name: String,
    pub version: String,
    pub serial: String,
    pub buf_size: usize,
}

impl Default for MtpConfig {
    fn default() -> Self {
        Self {
            root_path: String::from("sdmc:/"),
            storage_desc: String::from("SD Card"),
            manufacturer: String::from("Nintendo"),
            model: String::from("Switch 2"),
            friendly_name: String::from("Kanso (Switch 2)"),
            version: String::from("Kanso 0.2.23"),
            serial: String::from("KANSO0000001"),
            buf_size: DEFAULT_BUF_SIZE,
        }
    }
}

/// File open mode required by the MTP responder.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OpenFlags {
    ReadOnly,
    WriteCreateExcl,
}

/// Filesystem metadata returned by [`MtpFs::lstat`] and [`MtpFs::stat`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StatInfo {
    pub is_dir: bool,
    pub is_file: bool,
    pub size: u64,
    pub mtime_secs: i64,
}

/// Storage capacity info returned by [`MtpFs::statvfs`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StatVfsInfo {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// Single directory entry returned by [`MtpFs::read_dir`].
///
/// If both `is_dir` and `is_file` are `false` (e.g. `DT_UNKNOWN`), the responder
/// falls back to `MtpFs::lstat` to classify regular files vs directories and skip
/// symlinks or special files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_file: bool,
}

/// Filesystem error categories mapped by the responder to MTP response codes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FsError {
    NotFound,
    AlreadyExists,
    NoSpace,
    FileTooLarge,
    AccessDenied,
    NotEmpty,
    InvalidInput,
    Io(i32),
}

/// Filesystem abstraction implemented by runtime backends (e.g. Switch SD card) or host mocks.
pub trait MtpFs {
    type File;

    /// Monotonic millisecond timestamp used for transfer speed tracking.
    fn now_ms(&self) -> u64 {
        0
    }

    /// Optional local timezone offset in seconds east of UTC for MTP date strings.
    fn utc_offset_secs(&self, _unix_secs: i64) -> i32 {
        0
    }

    fn statvfs(&self, path: &str) -> Result<StatVfsInfo, FsError>;
    fn lstat(&self, path: &str) -> Result<StatInfo, FsError>;

    fn stat(&self, path: &str) -> Result<StatInfo, FsError> {
        self.lstat(path)
    }

    fn read_dir(&mut self, path: &str) -> Result<Vec<DirEntry>, FsError>;

    fn open(&mut self, path: &str, flags: OpenFlags) -> Result<Self::File, FsError>;
    fn read(&mut self, file: &mut Self::File, buf: &mut [u8]) -> Result<usize, FsError>;
    fn write(&mut self, file: &mut Self::File, buf: &[u8]) -> Result<usize, FsError>;
    fn seek(&mut self, file: &mut Self::File, offset: u64) -> Result<u64, FsError>;
    fn file_size(&mut self, file: &mut Self::File) -> Result<u64, FsError>;
    fn ftruncate(&mut self, file: &mut Self::File, len: u64) -> Result<(), FsError>;
    fn fsync(&mut self, file: &mut Self::File) -> Result<(), FsError>;
    fn close(&mut self, file: Self::File) -> Result<(), FsError>;

    fn mkdir(&mut self, path: &str) -> Result<(), FsError>;
    fn rmdir(&mut self, path: &str) -> Result<(), FsError>;
    fn unlink(&mut self, path: &str) -> Result<(), FsError>;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), FsError>;
}

/// USB bulk transport error conditions.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    Timeout,
    Disconnected,
    Stopped,
    Io(u32),
}

/// USB bulk endpoint-pair transport abstraction.
///
/// At most one read (`read_begin`..`read_end`) and one write (`write_begin`..`write_end`)
/// may be in flight simultaneously. Callers guarantee slices passed to `*_begin` are
/// 4 KiB-aligned (`DMA_ALIGN`) and remain untouched until the matching `*_end` or
/// `reset_halt` returns.
pub trait MtpTransport {
    fn is_stopped(&self) -> bool;
    fn wait_configured(&mut self, timeout_ms: u32) -> Result<(), TransportError>;
    fn is_configured(&self) -> bool;
    fn max_packet_size(&self) -> u32;

    fn read_begin(&mut self, buf: &mut [u8]) -> Result<(), TransportError>;
    fn read_end(&mut self, timeout_ms: u32) -> Result<usize, TransportError>;

    fn write_begin(&mut self, buf: &[u8]) -> Result<(), TransportError>;
    fn write_end(&mut self, timeout_ms: u32) -> Result<usize, TransportError>;

    fn reset_halt(&mut self);

    fn stall(&mut self) -> Result<(), TransportError> {
        self.reset_halt();
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout_ms: u32) -> Result<usize, TransportError> {
        self.read_begin(buf)?;
        self.read_end(timeout_ms)
    }

    fn write(&mut self, buf: &[u8], timeout_ms: u32) -> Result<usize, TransportError> {
        self.write_begin(buf)?;
        self.write_end(timeout_ms)
    }
}

/// Heap-allocated, 4 KiB-aligned byte buffer for DMA-safe USB transfers.
///
/// Avoids placing 1 MiB transfer buffers on worker thread stacks and fails
/// gracefully on OOM instead of aborting.
pub struct AlignedBuf {
    ptr: NonNull<u8>,
    layout: Layout,
}

unsafe impl Send for AlignedBuf {}
unsafe impl Sync for AlignedBuf {}

impl AlignedBuf {
    /// Allocates a zero-initialized `len`-byte buffer aligned to [`DMA_ALIGN`] (4096 bytes).
    /// Returns `None` if `len == 0`, layout creation fails, or allocation returns null.
    pub fn try_new_zeroed(len: usize) -> Option<Self> {
        if len == 0 {
            return None;
        }
        let layout = Layout::from_size_align(len, DMA_ALIGN).ok()?;
        // SAFETY: `layout.size() > 0` and alignment is a power of two (`DMA_ALIGN`).
        let raw = unsafe { alloc_zeroed(layout) };
        let ptr = NonNull::new(raw)?;
        Some(Self { ptr, layout })
    }

    /// Returns the buffer length in bytes.
    pub const fn len(&self) -> usize {
        self.layout.size()
    }

    /// Returns `true` if the buffer length is zero.
    pub const fn is_empty(&self) -> bool {
        self.layout.size() == 0
    }

    /// Returns `true` if `cfg.buf_size` is valid for responder ping-pong buffers.
    pub const fn is_valid_xfer_size(buf_size: usize) -> bool {
        buf_size >= CMD_BUF_SZ && buf_size.is_multiple_of(DMA_ALIGN)
    }
}

impl Deref for AlignedBuf {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: `self.ptr` is valid for `self.layout.size()` initialized bytes for `&self`.
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr(), self.layout.size()) }
    }
}

impl DerefMut for AlignedBuf {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: `self.ptr` is uniquely owned and valid for `self.layout.size()` bytes.
        unsafe { core::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.layout.size()) }
    }
}

impl AsRef<[u8]> for AlignedBuf {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl AsMut<[u8]> for AlignedBuf {
    fn as_mut(&mut self) -> &mut [u8] {
        self
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` was allocated with `alloc_zeroed(self.layout)`.
        unsafe { dealloc(self.ptr.as_ptr(), self.layout) };
    }
}
