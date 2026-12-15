//! [`NvPlatform`] of the loader: memory of the process, kernel events, the hardware decoder, the log, the
//! trace files. Called by `NvDrv::handle` with the shim lock and the lock of the service held.

use core::ffi::{c_char, c_void};
use core::fmt::{self, Write as _};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

use kanso_nvdrv::platform::{EventPair, NvPlatform};
use kanso_nvdrv::video::{Codec, DecodeError, DecodedFrame};
use kanso_svc::is_stood_handle;

use super::viddec::{codec_name, Viddec};
use crate::ffi_switch::{
    aligned_alloc, arm_get_system_tick, arm_get_system_tick_freq, close, free, open, r_succeeded, svcCloseHandle,
    svcQueryMemory, write, MemoryInfo, CUR_PROCESS_HANDLE, CUR_THREAD_HANDLE, O_CREAT, O_TRUNC, O_WRONLY,
};

/// Flag file: the service logs each command and ioctl, and keeps the inputs of the engines in
/// [`DUMP_DIR`]. Read once, at the first command.
pub(crate) const TRACE_FLAG: &str = "sdmc:/kanso/nvdrv_trace";
/// Folder of the files of [`NvPlatform::dump`].
const DUMP_DIR: &str = "sdmc:/kanso/nvdrv";
/// Most bytes that [`NvPlatform::dump`] writes in one run of the loader.
const DUMP_CAP: u64 = 64 << 20;

/// 0: not read yet, 1: off, 2: on.
static TRACE: AtomicU8 = AtomicU8::new(0);
static TRACE_FROM_FRAME: AtomicU32 = AtomicU32::new(0);
static DUMP_BYTES: AtomicU64 = AtomicU64::new(0);
static DUMP_CAPPED: AtomicBool = AtomicBool::new(false);
static DUMP_DIR_MADE: AtomicBool = AtomicBool::new(false);

/// Reads the trace flag file the first time it is called.
///
/// # Safety
/// Shim lock held (it calls the file system).
pub(crate) unsafe fn load_trace_flag() {
    if TRACE.load(Ordering::Acquire) != 0 {
        return;
    }
    let on = crate::nso_loader::file_exists_non_dir(TRACE_FLAG);
    let from = if on {
        let bytes = crate::nso_loader::read_file_bytes(TRACE_FLAG).unwrap_or_default();
        crate::ovk_vk::core::parse_gpu_sync_from_frame(&bytes)
    } else {
        0
    };
    TRACE_FROM_FRAME.store(from, Ordering::Release);
    TRACE.store(if on { 2 } else { 1 }, Ordering::Release);
    if on {
        crate::shims::core::log_rust_locked(format_args!(
            "[nvdrv] trace on ({TRACE_FLAG}, from={from}): each command is logged, engine inputs go to {DUMP_DIR}/ (at most {} MiB)",
            DUMP_CAP >> 20
        ));
    }
}

/// `true` when the trace flag file was there at the first command and `present_count` reached `from`.
pub(crate) fn trace_on() -> bool {
    TRACE.load(Ordering::Acquire) == 2
        && crate::ovk_vk::present::present_count() >= TRACE_FROM_FRAME.load(Ordering::Relaxed)
}

/// Flag file for a measurement: with it (and the trace on) the platform logs each memory access and each
/// kernel call of the service before it runs, to find where a run stops inside a command.
const STEPS_FLAG: &str = "sdmc:/kanso/nvdrv_steps";
/// 0: not read yet, 1: off, 2: on.
static STEPS: AtomicU8 = AtomicU8::new(0);

/// Logs one step of the platform when `sdmc:/kanso/nvdrv_steps` is there. Shim lock held.
unsafe fn step(args: fmt::Arguments<'_>) {
    let mut on = STEPS.load(Ordering::Relaxed);
    if on == 0 {
        on = if crate::nso_loader::file_exists_non_dir(STEPS_FLAG) { 2 } else { 1 };
        STEPS.store(on, Ordering::Relaxed);
    }
    if on == 2 && trace_on() {
        let us = arm_get_system_tick().saturating_mul(1_000_000) / arm_get_system_tick_freq().max(1);
        crate::shims::core::log_rust_locked(format_args!("[nvdrv] step at {us} us: {args}"));
    }
}

/// Flag file for a measurement: with it the service does not call the hardware decoder; the engine gets no picture.
const NO_DECODE_FLAG: &str = "sdmc:/kanso/nvdrv_nodecode";
/// 0: not read yet, 1: off, 2: on.
static NO_DECODE: AtomicU8 = AtomicU8::new(0);

/// `true` when `sdmc:/kanso/nvdrv_nodecode` is there. Shim lock held.
unsafe fn no_decode() -> bool {
    let mut on = NO_DECODE.load(Ordering::Relaxed);
    if on == 0 {
        on = if crate::nso_loader::file_exists_non_dir(NO_DECODE_FLAG) { 2 } else { 1 };
        NO_DECODE.store(on, Ordering::Relaxed);
        if on == 2 && trace_on() {
            crate::shims::core::log_rust_locked(format_args!(
                "[nvdrv] {NO_DECODE_FLAG}: viddec is not called, the video engine gives no picture"
            ));
        }
    }
    on == 2
}

/// Memory permission bits of `MemoryInfo::perm`.
const PERM_R: u32 = 1;
const PERM_W: u32 = 2;

/// `true` when `[addr, addr + len)` is mapped memory of the process with all bits of `need` in its
/// permission. Walks the regions with `svcQueryMemory`; never touches the memory itself.
unsafe fn range_has(addr: u64, len: u64, need: u32) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = addr.checked_add(len) else {
        return false;
    };
    let mut at = addr;
    while at < end {
        let mut mi = MemoryInfo::default();
        let mut page = 0u32;
        if !r_succeeded(svcQueryMemory(&mut mi, &mut page, at)) {
            return false;
        }
        if mi.perm & need != need {
            return false;
        }
        let region_end = mi.addr.saturating_add(mi.size);
        if region_end <= at {
            return false;
        }
        at = region_end;
    }
    true
}

/// A plain file name for [`NvPlatform::dump`]: no folder, no `..`, only `[A-Za-z0-9._-]`.
pub(crate) fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A fixed buffer for one log line (no allocation).
struct Line {
    buf: [u8; 512],
    len: usize,
}

impl fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// The platform of the service in the loader.
pub(crate) struct LoaderPlatform {
    pub(crate) viddec: Viddec,
    /// Time of the hardware decode calls (a measurement for the log).
    decode_time: kanso_nvdrv::engine::Timing,
    /// Accumulated `poll_decoded` wait/copy time charged to the next `submit_decode` window entry.
    pending_viddec_ns: u64,
}

impl LoaderPlatform {
    pub(crate) const fn new() -> Self {
        Self { viddec: Viddec::new(), decode_time: kanso_nvdrv::engine::Timing::new(), pending_viddec_ns: 0 }
    }
}

impl NvPlatform for LoaderPlatform {
    fn read(&self, addr: u64, out: &mut [u8]) -> bool {
        unsafe {
            step(format_args!("read 0x{addr:x} +0x{:x}", out.len()));
            if !range_has(addr, out.len() as u64, PERM_R) {
                return false;
            }
            core::ptr::copy_nonoverlapping(addr as usize as *const u8, out.as_mut_ptr(), out.len());
        }
        true
    }

    fn write(&mut self, addr: u64, data: &[u8]) -> bool {
        unsafe {
            step(format_args!("write 0x{addr:x} +0x{:x}", data.len()));
            if !range_has(addr, data.len() as u64, PERM_W) {
                return false;
            }
            core::ptr::copy_nonoverlapping(data.as_ptr(), addr as usize as *mut u8, data.len());
        }
        true
    }

    fn write_in_place(&mut self, addr: u64, len: usize, fill: &mut dyn FnMut(&mut [u8])) -> Option<bool> {
        unsafe {
            step(format_args!("write_in_place 0x{addr:x} +0x{len:x}"));
            if len == 0 {
                return Some(true);
            }
            if !range_has(addr, len as u64, PERM_W) {
                return Some(false);
            }
            let dst = core::slice::from_raw_parts_mut(addr as usize as *mut u8, len);
            fill(dst);
        }
        Some(true)
    }

    fn alloc(&mut self, size: u64, align: u64) -> Option<u64> {
        if size == 0 || size > (isize::MAX as u64) {
            return None;
        }
        let align = align.max(16).checked_next_power_of_two()?;
        if align > (1 << 30) {
            return None;
        }
        // C11 wants the size to be a multiple of the alignment.
        let size = size.checked_add(align - 1)? & !(align - 1);
        unsafe {
            let p = aligned_alloc(align as usize, size as usize);
            if p.is_null() {
                return None;
            }
            core::ptr::write_bytes(p.cast::<u8>(), 0, size as usize);
            Some(p as usize as u64)
        }
    }

    fn free(&mut self, addr: u64, _size: u64, _align: u64) {
        if addr != 0 {
            unsafe { free(addr as usize as *mut c_void) };
        }
    }

    fn create_event(&mut self) -> Option<EventPair> {
        // An event of the loader, not of the kernel: the Switch 2 process of Kanso may not call svcCreateEvent
        // (the kernel ended Super Mario Galaxy at the call, without a crash report: runs mario14 to mario18,
        // 2026-12-08). The game waits on it through the SVC hooks.
        let (rc, w, r) = crate::svc::events::create();
        if rc != 0 {
            crate::shims::core::log_rust_locked(format_args!(
                "[nvdrv] no event: the table of events is full (0x{rc:x})"
            ));
            return None;
        }
        Some(EventPair { writable: w, readable: r })
    }

    fn signal_event(&mut self, writable: u32) {
        let rc = crate::svc::events::signal(writable);
        if rc != 0 {
            crate::shims::core::log_rust_locked(format_args!(
                "[nvdrv] signal of event 0x{writable:x} failed: 0x{rc:x}"
            ));
        }
    }

    fn clear_event(&mut self, writable: u32) {
        let _ = crate::svc::events::clear(writable);
    }

    fn close_handle(&mut self, handle: u32) {
        // The pseudo handles of the process and the thread are not closed, nor a stood-in handle that is not an
        // event of the loader (it is not a kernel handle).
        if handle == 0 || handle == CUR_PROCESS_HANDLE || handle == CUR_THREAD_HANDLE {
            return;
        }
        if is_stood_handle(handle) {
            let _ = crate::svc::events::close(handle);
            return;
        }
        let rc = unsafe { svcCloseHandle(handle) };
        crate::shims::core::log_rust_locked(format_args!("[nvdrv] closed handle 0x{handle:x} of the game -> 0x{rc:x}"));
    }

    fn decode(&mut self, codec: Codec, data: &[u8]) -> Result<Option<DecodedFrame>, DecodeError> {
        if unsafe { no_decode() } {
            return Ok(None);
        }
        let t0 = self.now_ns();
        let dropped0 = self.viddec.dropped;
        let r = unsafe { self.viddec.decode(codec, data) };
        if let Some(w) = self.decode_time.add(self.now_ns().saturating_sub(t0)) {
            crate::shims::core::log_rust_locked(format_args!(
                "[nvdrv] time of the last {} viddec calls: average {} us, longest {} us",
                w.runs, w.avg_us, w.max_us
            ));
        }
        if self.trace() {
            let us = self.now_ns().saturating_sub(t0) / 1000;
            match &r {
                Ok(Some(f)) => crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] decode {} {} bytes -> {}x{} in {} us{}",
                    codec_name(codec),
                    data.len(),
                    f.width,
                    f.height,
                    us,
                    if self.viddec.dropped != dropped0 { " (an older picture was dropped)" } else { "" }
                )),
                Ok(None) => crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] decode {} {} bytes -> no picture yet, in {} us",
                    codec_name(codec),
                    data.len(),
                    us
                )),
                Err(e) => crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] decode {} {} bytes -> {:?} in {} us",
                    codec_name(codec),
                    data.len(),
                    e,
                    us
                )),
            }
        }
        r
    }

    fn submit_decode(
        &mut self,
        codec: Codec,
        data: &[u8],
        tag: u64,
    ) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        if unsafe { no_decode() } {
            return Ok(None);
        }
        let t0 = self.now_ns();
        let r = unsafe { self.viddec.submit_decode(codec, data, tag) };
        let dt = self.now_ns().saturating_sub(t0);
        let total = self.pending_viddec_ns.saturating_add(dt);
        self.pending_viddec_ns = 0;
        if let Some(w) = self.decode_time.add(total) {
            crate::shims::core::log_rust_locked(format_args!(
                "[nvdrv] time of the last {} viddec calls: average {} us, longest {} us",
                w.runs, w.avg_us, w.max_us
            ));
        }
        if self.trace() {
            let us = dt / 1000;
            match &r {
                Ok(Some((_, f))) => crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] submit {} {} bytes -> drained {}x{} in {} us",
                    codec_name(codec),
                    data.len(),
                    f.width,
                    f.height,
                    us
                )),
                Ok(None) => crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] submit {} {} bytes queued in {} us",
                    codec_name(codec),
                    data.len(),
                    us
                )),
                Err(e) => crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] submit {} {} bytes -> {:?} in {} us",
                    codec_name(codec),
                    data.len(),
                    e,
                    us
                )),
            }
        }
        r
    }

    fn poll_decoded(&mut self, wait: bool) -> Result<Option<(u64, DecodedFrame)>, DecodeError> {
        if unsafe { no_decode() } {
            return Ok(None);
        }
        let t0 = self.now_ns();
        let r = unsafe { self.viddec.poll_decoded(wait) };
        let dt = self.now_ns().saturating_sub(t0);
        if r.as_ref().is_ok_and(|o| o.is_some()) || wait {
            self.pending_viddec_ns = self.pending_viddec_ns.saturating_add(dt);
        }
        r
    }

    fn recycle_frame(&mut self, frame: DecodedFrame) {
        self.viddec.recycle_frame(frame);
    }

    fn reset_decoder(&mut self) {
        unsafe { self.viddec.reset() };
    }

    fn log(&mut self, args: fmt::Arguments<'_>) {
        let mut line = Line { buf: [0; 512], len: 0 };
        let _ = line.write_fmt(args);
        let text = core::str::from_utf8(&line.buf[..line.len]).unwrap_or("?");
        if text.starts_with('[') {
            crate::shims::core::log_rust_locked(format_args!("{text}"));
        } else {
            crate::shims::core::log_rust_locked(format_args!("[nvdrv] {text}"));
        }
    }

    fn trace(&self) -> bool {
        trace_on()
    }

    fn dump(&mut self, name: &str, data: &[u8]) {
        if !self.trace() {
            return;
        }
        if !plain_name(name) {
            crate::shims::core::log_rust_locked(format_args!("[nvdrv] dump: '{name}' is not a plain file name"));
            return;
        }
        let total = DUMP_BYTES.load(Ordering::Relaxed);
        if total.saturating_add(data.len() as u64) > DUMP_CAP {
            if !DUMP_CAPPED.swap(true, Ordering::Relaxed) {
                crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] dump: the cap of {} MiB is reached at '{name}'; no more files are written",
                    DUMP_CAP >> 20
                ));
            }
            return;
        }
        unsafe {
            if !DUMP_DIR_MADE.swap(true, Ordering::Relaxed) {
                crate::shims::core::ensure_dir_tree(DUMP_DIR.as_bytes());
            }
            let mut path = [0u8; 160];
            let dir = DUMP_DIR.as_bytes();
            let n = dir.len() + 1 + name.len();
            path[..dir.len()].copy_from_slice(dir);
            path[dir.len()] = b'/';
            path[dir.len() + 1..n].copy_from_slice(name.as_bytes());
            let fd = open(path.as_ptr() as *const c_char, O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
            if fd < 0 {
                crate::shims::core::log_rust_locked(format_args!("[nvdrv] dump: cannot open {DUMP_DIR}/{name}"));
                return;
            }
            let mut done = 0usize;
            while done < data.len() {
                let k = write(fd, data[done..].as_ptr() as *const c_void, data.len() - done);
                if k <= 0 {
                    break;
                }
                done += k as usize;
            }
            let _ = close(fd);
            DUMP_BYTES.fetch_add(done as u64, Ordering::Relaxed);
            if done < data.len() {
                crate::shims::core::log_rust_locked(format_args!(
                    "[nvdrv] dump: {DUMP_DIR}/{name} short write ({done} of {} bytes)",
                    data.len()
                ));
            }
        }
    }

    fn now_ns(&self) -> u64 {
        let freq = arm_get_system_tick_freq().max(1);
        ((arm_get_system_tick() as u128) * 1_000_000_000 / freq as u128) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dump_names_must_be_plain() {
        assert!(plain_name("nvdec_0003_vp9.bin"));
        assert!(!plain_name(""));
        assert!(!plain_name("../x"));
        assert!(!plain_name("a/b"));
        assert!(!plain_name(".hidden"));
        assert!(!plain_name(&"a".repeat(97)));
    }

    #[test]
    fn host_memory_checks_fail_closed_and_alloc_is_zeroed_and_aligned() {
        let mut p = LoaderPlatform::new();
        let mut b = [0u8; 4];
        // The host stub of svcQueryMemory fails: nothing is read.
        assert!(!p.read(0x1000, &mut b));
        assert!(!p.write(0x1000, &b));
        assert!(p.read(0x1000, &mut []));
        assert_eq!(p.alloc(0, 16), None);
        let a = p.alloc(100, 0x1000).unwrap();
        assert_eq!(a % 0x1000, 0);
        let s = unsafe { core::slice::from_raw_parts(a as usize as *const u8, 100) };
        assert!(s.iter().all(|&x| x == 0));
        p.free(a, 100, 0x1000);
    }
}
