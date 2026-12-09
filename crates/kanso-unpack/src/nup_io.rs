//! Buffered sequential reader and writer for `.nup` unpacking.

use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::error::{ProgressSink, UnpackError};
use crate::traits::{write_all, UnpackFile};

pub(crate) const IO_BUF: usize = 2 * 1024 * 1024;

/// Buffered random-access reader with read-ahead and seek elision for sequential container access.
pub(crate) struct BufIn<F: UnpackFile> {
    file: F,
    file_pos: u64,
    buf: Vec<u8>,
    buf_off: u64,
    buf_len: usize,
}

impl<F: UnpackFile> BufIn<F> {
    pub(crate) fn new(file: F) -> Self {
        Self {
            file,
            file_pos: u64::MAX,
            buf: vec![0u8; IO_BUF],
            buf_off: 0,
            buf_len: 0,
        }
    }

    pub(crate) fn slice_at<P: ProgressSink>(
        &mut self,
        off: u64,
        len: usize,
        progress: &P,
        read_us: &mut u64,
    ) -> Result<&[u8], UnpackError> {
        if len == 0 {
            return Ok(&[]);
        }
        if len > self.buf.len() {
            return Err(UnpackError::Overflow("NUP read buffer"));
        }
        if off >= self.buf_off {
            let rel = off - self.buf_off;
            if rel <= self.buf_len as u64 {
                let rel_usize = rel as usize;
                if len <= self.buf_len - rel_usize {
                    return self
                        .buf
                        .get(rel_usize..rel_usize + len)
                        .ok_or(UnpackError::Overflow("NUP read buffer"));
                }
                let avail = self.buf_len - rel_usize;
                if avail > 0 {
                    self.buf.copy_within(rel_usize..self.buf_len, 0);
                }
                self.buf_off = off;
                self.buf_len = avail;
                self.refill(len, progress, read_us)?;
                return self
                    .buf
                    .get(..len)
                    .ok_or(UnpackError::Overflow("NUP read buffer"));
            }
        }
        self.buf_off = off;
        self.buf_len = 0;
        self.refill(len, progress, read_us)?;
        self.buf
            .get(..len)
            .ok_or(UnpackError::Overflow("NUP read buffer"))
    }

    fn refill<P: ProgressSink>(
        &mut self,
        need: usize,
        progress: &P,
        read_us: &mut u64,
    ) -> Result<(), UnpackError> {
        let target = self
            .buf_off
            .checked_add(self.buf_len as u64)
            .ok_or(UnpackError::Overflow("NUP read offset"))?;
        let t0 = progress.now_us();
        if self.file_pos != target {
            self.file.seek(target)?;
            self.file_pos = target;
        }
        while self.buf_len < self.buf.len() {
            let dst = self
                .buf
                .get_mut(self.buf_len..)
                .ok_or(UnpackError::Overflow("NUP read buffer"))?;
            let n = self.file.read(dst)?;
            if n == 0 {
                break;
            }
            self.buf_len += n;
            self.file_pos = self.file_pos.saturating_add(n as u64);
        }
        *read_us += progress.now_us().saturating_sub(t0);
        if self.buf_len < need {
            return Err(UnpackError::Io(format!(
                "Unexpected end of the NUP at {}",
                self.buf_off + self.buf_len as u64
            )));
        }
        Ok(())
    }
}

/// Buffered sequential writer coalescing small files and alignment padding into `cap`-sized writes.
pub(crate) struct BufOut<'a, W: UnpackFile> {
    file: W,
    buf: &'a mut Vec<u8>,
    cap: usize,
}

impl<'a, W: UnpackFile> BufOut<'a, W> {
    pub(crate) fn new(file: W, buf: &'a mut Vec<u8>, cap: usize) -> Self {
        buf.clear();
        Self { file, buf, cap }
    }

    fn flush_buf<P: ProgressSink>(
        &mut self,
        progress: &P,
        write_us: &mut u64,
    ) -> Result<(), UnpackError> {
        if !self.buf.is_empty() {
            let t0 = progress.now_us();
            let res = write_all(&mut self.file, self.buf);
            *write_us += progress.now_us().saturating_sub(t0);
            res?;
            self.buf.clear();
        }
        Ok(())
    }

    pub(crate) fn write_slice<P: ProgressSink>(
        &mut self,
        mut data: &[u8],
        progress: &P,
        write_us: &mut u64,
    ) -> Result<(), UnpackError> {
        while !data.is_empty() {
            if self.buf.is_empty() && data.len() >= self.cap {
                if let Some((head, rest)) = data.split_at_checked(self.cap) {
                    let t0 = progress.now_us();
                    let res = write_all(&mut self.file, head);
                    *write_us += progress.now_us().saturating_sub(t0);
                    res?;
                    data = rest;
                    continue;
                }
            }
            let room = self.cap.saturating_sub(self.buf.len());
            let take = room.min(data.len());
            if let Some((head, rest)) = data.split_at_checked(take) {
                self.buf.extend_from_slice(head);
                data = rest;
            } else {
                break;
            }
            if self.buf.len() >= self.cap {
                self.flush_buf(progress, write_us)?;
            }
        }
        Ok(())
    }

    pub(crate) fn write_zeros<P: ProgressSink>(
        &mut self,
        mut n: u64,
        progress: &P,
        write_us: &mut u64,
    ) -> Result<(), UnpackError> {
        while n > 0 {
            let room = self.cap.saturating_sub(self.buf.len());
            let take = usize::try_from(n.min(room as u64))
                .map_err(|_| UnpackError::Overflow("padding"))?;
            let new_len = self.buf.len() + take;
            self.buf.resize(new_len, 0);
            n -= take as u64;
            if self.buf.len() >= self.cap {
                self.flush_buf(progress, write_us)?;
            }
        }
        Ok(())
    }

    pub(crate) fn finish<P: ProgressSink>(
        mut self,
        progress: &P,
        write_us: &mut u64,
    ) -> Result<(), UnpackError> {
        self.flush_buf(progress, write_us)?;
        let t0 = progress.now_us();
        let res = self.file.flush();
        *write_us += progress.now_us().saturating_sub(t0);
        res
    }
}
