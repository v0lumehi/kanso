//! Filesystem and Zstandard codec traits for `kanso-unpack`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::UnpackError;

/// File open mode required by the unpacker.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OpenMode {
    Read,
    WriteTruncate,
    ReadWriteCreate,
}

/// Directory entry returned by [`UnpackFs::read_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Random-access file handle abstraction.
pub trait UnpackFile {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, UnpackError>;
    fn write(&mut self, buf: &[u8]) -> Result<usize, UnpackError>;
    fn seek(&mut self, pos: u64) -> Result<(), UnpackError>;
    fn size(&mut self) -> Result<u64, UnpackError>;
    fn flush(&mut self) -> Result<(), UnpackError>;
}

/// Host/runtime filesystem abstraction.
pub trait UnpackFs {
    type File: UnpackFile;

    fn open(&self, path: &str, mode: OpenMode) -> Result<Self::File, UnpackError>;
    fn exists(&self, path: &str) -> bool;
    fn create_dir_all(&self, path: &str) -> Result<(), UnpackError>;
    fn remove_file(&self, path: &str) -> Result<(), UnpackError>;
    fn remove_dir_all(&self, path: &str) -> Result<(), UnpackError>;
    fn read_dir(&self, path: &str) -> Result<Vec<DirEntry>, UnpackError>;
}

/// Streaming Zstandard decompressor session.
pub trait ZstdDStream {
    fn reset(&mut self) -> Result<(), UnpackError>;

    /// Advances decompression across `input[*in_pos..]` into `output[*out_pos..]`.
    ///
    /// Returns `Ok(true)` when the current Zstd frame completes.
    fn decompress_step(
        &mut self,
        input: &[u8],
        in_pos: &mut usize,
        output: &mut [u8],
        out_pos: &mut usize,
    ) -> Result<bool, UnpackError>;
}

/// Zstandard one-shot and streaming codec abstraction.
pub trait ZstdCodec {
    type Stream: ZstdDStream;

    fn decompress_into(&self, src: &[u8], dst: &mut [u8]) -> Result<usize, UnpackError>;
    fn create_dstream(&self) -> Result<Self::Stream, UnpackError>;
}

/// Reads exactly `dst.len()` bytes from `file` at `base_off + rel_off`.
pub(crate) fn read_exact_at<F: UnpackFile>(
    file: &mut F,
    base_off: u64,
    rel_off: u64,
    dst: &mut [u8],
) -> Result<(), UnpackError> {
    if dst.is_empty() {
        return Ok(());
    }
    let pos = base_off
        .checked_add(rel_off)
        .ok_or(UnpackError::Overflow("file offset"))?;
    file.seek(pos)?;
    let mut done = 0usize;
    while done < dst.len() {
        let Some(slice) = dst.get_mut(done..) else {
            return Err(UnpackError::Overflow("read slice"));
        };
        let n = file.read(slice)?;
        if n == 0 {
            return Err(UnpackError::Io(format!(
                "Unexpected EOF at offset {pos} (read {done}/{})",
                dst.len()
            )));
        }
        done = done
            .checked_add(n)
            .ok_or(UnpackError::Overflow("read count"))?;
    }
    Ok(())
}

/// Writes all bytes of `src` to `file`.
pub(crate) fn write_all<F: UnpackFile>(file: &mut F, src: &[u8]) -> Result<(), UnpackError> {
    let mut done = 0usize;
    while done < src.len() {
        let Some(slice) = src.get(done..) else {
            return Err(UnpackError::Overflow("write slice"));
        };
        let n = file.write(slice)?;
        if n == 0 {
            return Err(UnpackError::Io(String::from("Write returned zero bytes")));
        }
        done = done
            .checked_add(n)
            .ok_or(UnpackError::Overflow("write count"))?;
    }
    Ok(())
}
