//! Trace channels: log lines that a text file on the SD card turns on, without a rebuild.
//!
//! The names and the file parser live in [`kanso_vk::trace_chan`]. This file holds the switch
//! (one atomic mask), the file reader, and the macros that call sites use:
//!
//! - [`trace!`](crate::trace) logs a line when its channel is on. The arguments are not evaluated when it is off.
//! - [`trace_locked!`](crate::trace_locked) is the same for code that already holds the shim lock.
//! - [`log_once!`](crate::log_once) logs a line the first time the call site is reached. It replaces the
//!   hand-written `static LOGGED: AtomicBool` that many places have.
//!
//! The file is `sdmc:/kanso/trace_channels`. Example contents: `thread lock` or `all,-draw` (see
//! [`kanso_vk::trace_chan`] for the full format). No file means no channels.
//!
//! A channel that is on logs even when `log=0` in `game.cfg`: asking for a channel in the file is
//! an explicit wish, and a trace that needs a second switch is a trace nobody gets.

use core::ffi::CStr;
use core::fmt::{self, Write as _};
use core::sync::atomic::{AtomicU32, Ordering};

use kanso_vk::trace_chan::{parse_mask, unknown_names, Channel};

use crate::ffi_switch::{close, open, read, O_RDONLY};
use crate::prof::StackBuf;
use crate::shims::core::{
    kanso_shims_tls_enter, kanso_shims_tls_exit, write_log_line_locked,
    write_log_line_nosync_locked,
};

/// The file that lists the channels to turn on.
pub const TRACE_FILE: &CStr = c"sdmc:/kanso/trace_channels";

/// Bytes of the file that are read. Names past this limit are ignored. The buffer is on the stack
/// because the reader may run where the allocator must not be used (see [`load_from_file`]).
const FILE_CAP: usize = 2048;

/// One bit per channel. Zero (nothing on) at start.
static TRACE_MASK: AtomicU32 = AtomicU32::new(0);

/// True when the channel is on. One relaxed load and a bit test; safe from any thread and state.
#[inline]
pub fn enabled(ch: Channel) -> bool {
    TRACE_MASK.load(Ordering::Relaxed) & ch.bit() != 0
}

/// The current mask (one bit per channel).
#[inline]
pub fn mask() -> u32 {
    TRACE_MASK.load(Ordering::Relaxed)
}

/// Sets the mask directly. Bits outside the known channels are dropped. Safe from any thread and
/// state: it only stores an atomic.
pub fn set_mask(mask: u32) {
    TRACE_MASK.store(mask & Channel::ALL_MASK, Ordering::Relaxed);
}

/// Parses the text of a channel file, stores the mask and returns it. Does not log, does not
/// allocate, takes no lock: safe from any thread and state. Unknown names are ignored here; see
/// [`load_from_file`] for the version that reports them.
pub fn load_from_text(text: &str) -> u32 {
    let (mask, _unknown) = parse_mask(text);
    set_mask(mask);
    mask & Channel::ALL_MASK
}

/// Writes `[trace:<name>] <args>` to the loader log, no matter whether `log=` is on.
///
/// Why not `log_rust`: it returns at once when `LOG_ENABLED` is off, and a channel that the user
/// turned on must still log. Why not `force_log_rust`: it rewrites the host TLS tail without the
/// shim lock, which is only right on a crash path and would damage the TLS of a running game
/// thread. So this takes the same path as `log_rust` (shim lock plus host TLS, the same guard
/// that makes libc calls safe on a game thread) and only leaves out the `LOG_ENABLED` check.
///
/// May wait for the shim lock, like `log_rust`. Do not call it from a host thread that must not
/// block on that lock. It does not allocate: the line is built in a 1 KiB stack buffer.
pub fn emit(ch: Channel, args: fmt::Arguments<'_>) {
    let mut sb = StackBuf::<1024>::new();
    let _ = write!(sb, "[trace:{}] ", ch.name());
    let _ = sb.write_fmt(args);
    // SAFETY: the guard takes the shim lock (reentrant) and is released in the same order.
    unsafe {
        let guard = kanso_shims_tls_enter();
        // No flush per line: see `write_log_line_nosync_locked`.
        write_log_line_nosync_locked(sb.as_bytes());
        kanso_shims_tls_exit(guard);
    }
}

/// [`emit`] for a caller that already holds the shim lock (and so has the host TLS). Takes no lock.
///
/// # Safety
/// The calling thread must hold the shim lock, as for `log_rust_locked`.
pub unsafe fn emit_locked(ch: Channel, args: fmt::Arguments<'_>) {
    let mut sb = StackBuf::<1024>::new();
    let _ = write!(sb, "[trace:{}] ", ch.name());
    let _ = sb.write_fmt(args);
    write_log_line_nosync_locked(sb.as_bytes());
}

/// Plain line (no channel) for [`log_once!`](crate::log_once): goes through `log_rust`, so `log=` decides.
pub fn emit_plain(args: fmt::Arguments<'_>) {
    crate::shims::core::log_rust(args);
}

/// Logs the channels that are on, and the names in the file that no channel has.
fn report(text: &str, mask: u32) {
    let mut sb = StackBuf::<512>::new();
    let _ = sb.write_str("channels on:");
    if mask == 0 {
        let _ = sb.write_str(" none");
    }
    for ch in Channel::ALL {
        if mask & ch.bit() != 0 {
            let _ = write!(sb, " {}", ch.name());
        }
    }
    let _ = sb.write_str("; unknown:");
    let mut any = false;
    for name in unknown_names(text) {
        let _ = write!(sb, " {name}");
        any = true;
    }
    if !any {
        let _ = sb.write_str(" none");
    }
    // The buffer may cut a long unknown name in the middle of a character: keep the valid start
    // instead of losing the whole line.
    let bytes = sb.as_bytes();
    let line = match core::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
    };
    emit_plain_always(format_args!("[trace] {line}"));
}

/// A line about the channel system itself. It is written when the mask changes, so it uses the
/// same path as a channel line (no `LOG_ENABLED` check).
fn emit_plain_always(args: fmt::Arguments<'_>) {
    let mut sb = StackBuf::<1024>::new();
    let _ = sb.write_fmt(args);
    // SAFETY: as in `emit`.
    unsafe {
        let guard = kanso_shims_tls_enter();
        write_log_line_locked(sb.as_bytes());
        kanso_shims_tls_exit(guard);
    }
}

/// Turns the first `got` bytes of `buf` into text for the parser, in place and without allocating.
///
/// - Bytes that are not UTF-8 (a Latin-1 comment, a binary file) become spaces, so the names after
///   them still count.
/// - When the buffer is full, the file may go on past it: the last word may be cut, and a cut name
///   is not the name the user wrote, so everything after the last separator is dropped.
fn file_text(buf: &mut [u8], got: usize) -> &str {
    let got = got.min(buf.len());
    let mut end = got;
    if got == buf.len() {
        end = buf[..got]
            .iter()
            .rposition(|&b| b == b',' || b == b'#' || b.is_ascii_whitespace())
            .map_or(0, |i| i + 1);
    }
    let bytes = &mut buf[..end];
    let mut from = 0;
    while let Err(e) = core::str::from_utf8(&bytes[from..]) {
        let bad = from + e.valid_up_to();
        let n = e.error_len().unwrap_or(bytes.len() - bad);
        bytes[bad..bad + n].fill(b' ');
        from = bad + n;
    }
    core::str::from_utf8(bytes).unwrap_or("")
}

/// Reads the channel file at `path` (normally [`TRACE_FILE`]) and stores the mask. A missing or
/// empty file gives mask 0, so deleting the file turns tracing off at the next call. When the
/// mask changes, one line says which channels are on and which names were unknown. Returns the mask.
///
/// Callable again and again (the present poll calls it about once a second). It does not allocate
/// (a 2 KiB stack buffer, `open`/`read`/`close` only), because the allocator of a game thread waits
/// for the shim lock (see `with_host_tls` in `lib.rs`).
///
/// It does the libc calls under the shim lock and host TLS guard, so it may wait for the shim
/// lock like `log_rust`. Call it from the boot thread (before the game runs) or from the present
/// thread. Do not call it from a thread that holds a lock ranked after the shim lock.
///
/// # Safety
/// Must run where libc file calls are allowed with the TLS guard: on the target, any loader or
/// game thread; on the host it only sees the test stubs.
pub unsafe fn load_from_file(path: &CStr) -> u32 {
    let mut buf = [0u8; FILE_CAP];
    let guard = kanso_shims_tls_enter();
    let mut got = 0usize;
    let fd = open(path.as_ptr(), O_RDONLY, 0u32);
    if fd >= 0 {
        while got < FILE_CAP {
            let r = read(fd, buf[got..].as_mut_ptr().cast(), FILE_CAP - got);
            if r <= 0 {
                break;
            }
            got += r as usize;
        }
        let _ = close(fd);
    }
    kanso_shims_tls_exit(guard);
    let text = file_text(&mut buf, got);
    let old = mask();
    let new = load_from_text(text);
    if new != old {
        report(text, new);
    }
    new
}

/// Logs `[trace:<name>] ...` when the channel is on. The arguments are evaluated only then.
///
/// Use it where the shim lock is not held. It may wait for that lock. See [`emit`].
///
/// ```ignore
/// trace!(Channel::Thread, "create tid={} entry=0x{:x}", tid, entry);
/// ```
#[macro_export]
macro_rules! trace {
    ($ch:expr, $($arg:tt)+) => {{
        let ch: ::kanso_vk::trace_chan::Channel = $ch;
        if $crate::tracechan::enabled(ch) {
            $crate::tracechan::emit(ch, ::core::format_args!($($arg)+));
        }
    }};
}

/// [`trace!`] for code that already holds the shim lock.
#[macro_export]
macro_rules! trace_locked {
    ($ch:expr, $($arg:tt)+) => {{
        let ch: ::kanso_vk::trace_chan::Channel = $ch;
        if $crate::tracechan::enabled(ch) {
            // SAFETY: the caller of the macro holds the shim lock.
            unsafe { $crate::tracechan::emit_locked(ch, ::core::format_args!($($arg)+)) };
        }
    }};
}

/// Logs a line the first time this call site runs, and never again. Each call site has its own
/// private `static AtomicBool`.
///
/// - `log_once!("fmt", args...)`: plain line through `log_rust` (so `log=` decides).
/// - `log_once!(Channel::X, "fmt", args...)`: `[trace:x]` line, only when the channel is on. The
///   flag is used up only when the line is really written, so turning the channel on later still
///   gives the line once.
#[macro_export]
macro_rules! log_once {
    ($fmt:literal $(, $arg:expr)* $(,)?) => {{
        static ONCE: ::core::sync::atomic::AtomicBool = ::core::sync::atomic::AtomicBool::new(false);
        if !ONCE.swap(true, ::core::sync::atomic::Ordering::Relaxed) {
            $crate::tracechan::emit_plain(::core::format_args!($fmt $(, $arg)*));
        }
    }};
    ($ch:expr, $($arg:tt)+) => {{
        static ONCE: ::core::sync::atomic::AtomicBool = ::core::sync::atomic::AtomicBool::new(false);
        let ch: ::kanso_vk::trace_chan::Channel = $ch;
        if $crate::tracechan::enabled(ch) && !ONCE.swap(true, ::core::sync::atomic::Ordering::Relaxed) {
            $crate::tracechan::emit(ch, ::core::format_args!($($arg)+));
        }
    }};
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    /// The mask is one global, so the tests that change it run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn text_sets_mask_and_enabled() {
        let _g = serial();
        let m = load_from_text("thread\nfs # comment\nbogus");
        assert_eq!(m, Channel::Thread.bit() | Channel::Fs.bit());
        assert_eq!(mask(), m);
        assert!(enabled(Channel::Thread));
        assert!(enabled(Channel::Fs));
        assert!(!enabled(Channel::Draw));
        assert_eq!(
            load_from_text("all,-draw"),
            Channel::ALL_MASK & !Channel::Draw.bit()
        );
        assert!(!enabled(Channel::Draw) && enabled(Channel::Nvn));
        set_mask(u32::MAX);
        assert_eq!(mask(), Channel::ALL_MASK);
        set_mask(0);
        assert!(!enabled(Channel::Thread));
    }

    #[test]
    fn missing_file_turns_everything_off() {
        let _g = serial();
        set_mask(Channel::ALL_MASK);
        // On the host the libc stubs fail to open, which is the same as a missing file.
        let m = unsafe { load_from_file(TRACE_FILE) };
        assert_eq!(m, 0);
        assert_eq!(mask(), 0);
    }

    #[test]
    fn file_text_repairs_bytes_and_drops_a_cut_name() {
        let mut b = *b"thread \xfc\xff lock\xc3";
        let n = b.len();
        assert_eq!(file_text(&mut b, n - 1), "thread    lock");
        // Full buffer: the last word may be cut ("pipel" of "pipeline"), so it is dropped.
        let mut full = [b' '; 16];
        full[..4].copy_from_slice(b"fs,x");
        full[10..].copy_from_slice(b"pipeli");
        assert_eq!(parse_mask(file_text(&mut full, 16)).0, Channel::Fs.bit());
        let mut one = *b"thread";
        assert_eq!(file_text(&mut one, 6), "");
        let mut tail = *b"fs \xc3";
        assert_eq!(file_text(&mut tail, 3), "fs ");
        assert_eq!(file_text(&mut tail, 4), "fs ");
    }

    static EVALS: AtomicUsize = AtomicUsize::new(0);
    fn counted() -> u32 {
        EVALS.fetch_add(1, Ordering::Relaxed);
        7
    }

    #[test]
    fn trace_does_not_evaluate_arguments_when_off() {
        let _g = serial();
        set_mask(0);
        EVALS.store(0, Ordering::Relaxed);
        crate::trace!(Channel::Draw, "x={}", counted());
        crate::trace_locked!(Channel::Draw, "x={}", counted());
        assert_eq!(EVALS.load(Ordering::Relaxed), 0);
        set_mask(Channel::Draw.bit());
        crate::trace!(Channel::Draw, "x={}", counted());
        assert_eq!(EVALS.load(Ordering::Relaxed), 1);
        crate::trace!(Channel::Fs, "x={}", counted());
        assert_eq!(EVALS.load(Ordering::Relaxed), 1);
        set_mask(0);
    }

    #[test]
    fn log_once_fires_once_per_call_site() {
        let _g = serial();
        set_mask(0);
        EVALS.store(0, Ordering::Relaxed);
        for _ in 0..3 {
            // Channel off: nothing is evaluated and the flag is not used up.
            crate::log_once!(Channel::Pipeline, "p={}", counted());
        }
        assert_eq!(EVALS.load(Ordering::Relaxed), 0);
        set_mask(Channel::Pipeline.bit());
        for _ in 0..3 {
            crate::log_once!(Channel::Pipeline, "p={}", counted());
        }
        assert_eq!(EVALS.load(Ordering::Relaxed), 1);
        for _ in 0..3 {
            crate::log_once!("plain={}", counted());
        }
        assert_eq!(EVALS.load(Ordering::Relaxed), 2);
        set_mask(0);
    }
}
