//! Opens `shaders.spvpack` so that only the part before the SPIR-V stays in memory; the code is read from the
//! file when a shader is made (see `spvpack::SpvPack::parse_lazy`).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_void};
use core::sync::atomic::{AtomicU64, Ordering};

use crate::ffi_switch::{arm_get_system_tick, close, fstat, lseek, open, read, CStat, O_RDONLY, SEEK_SET};
use crate::spvpack::{lazy_head_len, CodeSource, SpvPack, HEADER_SIZE};

/// Code reads of this run: count, bytes, ticks, failures.
static READS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// `(reads, bytes, ticks, failures)` of the code reads so far.
pub fn read_stats() -> (u64, u64, u64, u64) {
    let v = |i: usize| READS[i].load(Ordering::Relaxed);
    (v(0), v(1), v(2), v(3))
}

/// The open pack file. Reads come one at a time: the pack is in OVK_VK, whose lock they hold.
struct PackFile {
    fd: c_int,
}

impl Drop for PackFile {
    fn drop(&mut self) {
        // SAFETY: the descriptor is ours and closed only here.
        let _ = unsafe { close(self.fd) };
    }
}

/// Reads `out.len()` bytes at `off`; `false` on a short read.
unsafe fn read_exact_at(fd: c_int, off: u64, out: &mut [u8]) -> bool {
    if lseek(fd, off as i64, SEEK_SET) != off as i64 {
        return false;
    }
    let mut done = 0usize;
    while done < out.len() {
        let r = read(fd, out[done..].as_mut_ptr() as *mut c_void, out.len() - done);
        if r <= 0 {
            return false;
        }
        done += r as usize;
    }
    true
}

impl CodeSource for PackFile {
    fn read_at(&mut self, off: u64, out: &mut [u8]) -> bool {
        let t0 = arm_get_system_tick();
        // SAFETY: `self.fd` is open for the life of `self`.
        let ok = unsafe { read_exact_at(self.fd, off, out) };
        READS[0].fetch_add(1, Ordering::Relaxed);
        READS[1].fetch_add(out.len() as u64, Ordering::Relaxed);
        READS[2].fetch_add(arm_get_system_tick().wrapping_sub(t0), Ordering::Relaxed);
        if !ok {
            READS[3].fetch_add(1, Ordering::Relaxed);
        }
        ok
    }
}

/// Opens the pack at `path`: `None` when there is no such file. A pack whose code comes after its index and
/// reflection records is opened lazy; any other is read whole.
pub unsafe fn open_pack(path: &str) -> Option<Result<SpvPack, String>> {
    let mut z = Vec::with_capacity(path.len() + 1);
    z.extend_from_slice(path.as_bytes());
    z.push(0);
    let fd = open(z.as_ptr() as *const c_char, O_RDONLY, 0u32);
    if fd < 0 {
        return None;
    }
    let file = PackFile { fd };
    let mut st = CStat::default();
    if fstat(fd, &mut st) != 0 || st.st_size < HEADER_SIZE as i64 {
        return Some(Err(String::from("spvpack: cannot read the file size")));
    }
    let len = st.st_size as usize;
    let mut header = [0u8; HEADER_SIZE];
    if !read_exact_at(fd, 0, &mut header) {
        return Some(Err(String::from("spvpack: cannot read the header")));
    }
    let head_len = lazy_head_len(&header, len).unwrap_or(len);
    let mut head = vec![0u8; head_len];
    if !read_exact_at(fd, 0, &mut head) {
        return Some(Err(String::from("spvpack: short read")));
    }
    Some(if head_len < len { SpvPack::parse_lazy(head, len, Box::new(file)) } else { SpvPack::parse(head) })
}
