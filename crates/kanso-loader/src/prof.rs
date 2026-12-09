#![allow(dead_code)]

use core::cell::UnsafeCell;
use core::fmt;
use core::ops::{Deref, DerefMut};
use core::panic::Location;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};

// Global profiling counters (matching nnsdk_shims.h)
pub static BOOT_DONE: AtomicBool = AtomicBool::new(false);
pub static PROF_FS_CALLS: AtomicU64 = AtomicU64::new(0);
pub static PROF_FS_BYTES: AtomicU64 = AtomicU64::new(0);
pub static PROF_FS_TICKS: AtomicU64 = AtomicU64::new(0);
pub static PROF_LOCK_WAITS: AtomicU64 = AtomicU64::new(0);
pub static PROF_LOCK_TICKS: AtomicU64 = AtomicU64::new(0);
pub static PROF_VK_SUB_TICKS: AtomicU64 = AtomicU64::new(0);
pub static PROF_VK_WF_TICKS: AtomicU64 = AtomicU64::new(0);
pub static PROF_VK_PRES_TICKS: AtomicU64 = AtomicU64::new(0);
pub static PROF_OPEN_CALLS: AtomicU64 = AtomicU64::new(0);
pub static PROF_IN_VK: AtomicI32 = AtomicI32::new(0);
pub static PROF_IN_FS: AtomicI32 = AtomicI32::new(0);

static LAST_OPEN_LOCK: SpinLock<[u8; 96]> = SpinLock::new_ranked([0u8; 96], "LAST_OPEN_LOCK", 40);

pub fn set_last_open(s: &[u8]) {
    let mut g = LAST_OPEN_LOCK.lock();
    let n = s.len().min(95);
    g[..n].copy_from_slice(&s[..n]);
    g[n] = 0;
}

pub fn get_last_open(out: &mut [u8; 96]) {
    let g = LAST_OPEN_LOCK.lock();
    *out = *g;
}

#[cfg(test)]
std::thread_local! {
    static LOCK_STACK: core::cell::RefCell<std::vec::Vec<(&'static str, u8)>> =
        const { core::cell::RefCell::new(std::vec::Vec::new()) };
}

#[cfg(test)]
pub(crate) fn rank_push(name: &'static str, rank: u8) {
    LOCK_STACK.with(|st| {
        let mut v = st.borrow_mut();
        if let Some(&(prev_name, prev_rank)) = v.iter().max_by_key(|&&(_, r)| r) {
            assert!(
                rank > prev_rank,
                "lock-order / self-deadlock violation: acquiring `{}` (rank {}) while holding `{}` (rank {}); stack={:?}",
                name,
                rank,
                prev_name,
                prev_rank,
                *v
            );
        }
        v.push((name, rank));
    });
}

#[cfg(test)]
pub(crate) fn rank_push_trylock(name: &'static str, rank: u8) {
    LOCK_STACK.with(|st| {
        st.borrow_mut().push((name, rank));
    });
}

#[cfg(test)]
pub(crate) fn rank_pop(name: &'static str, rank: u8) {
    LOCK_STACK.with(|st| {
        let mut v = st.borrow_mut();
        if let Some(pos) = v.iter().rposition(|&(n, r)| n == name && r == rank) {
            v.remove(pos);
        }
    });
}

/// Lightweight no_std spin mutex backed by AtomicBool.
///
/// It notes where it was taken and by which thread (the TLS address, the tag the shim lock uses), so that a
/// hang names the holder (run 2026-12-09-ssbu24: a thread held the shim lock and spun on `NVN_TABLES` for
/// 45 s, and nothing told who held `NVN_TABLES`).
#[cfg(not(test))]
pub struct SpinLock<T> {
    locked: AtomicBool,
    holder_at: AtomicUsize,
    holder_tls: AtomicUsize,
    boost: crate::prio_boost::HolderBoost,
    val: UnsafeCell<T>,
}

/// Lightweight no_std spin mutex backed by AtomicBool, with runtime lock-rank tracking in tests.
#[cfg(test)]
pub struct SpinLock<T> {
    locked: AtomicBool,
    holder_at: AtomicUsize,
    holder_tls: AtomicUsize,
    boost: crate::prio_boost::HolderBoost,
    name: &'static str,
    rank: u8,
    val: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for SpinLock<T> {}
unsafe impl<T: Send> Send for SpinLock<T> {}

impl<T> SpinLock<T> {
    #[cfg(not(test))]
    pub const fn new(v: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            holder_at: AtomicUsize::new(0),
            holder_tls: AtomicUsize::new(0),
            boost: crate::prio_boost::HolderBoost::new(),
            val: UnsafeCell::new(v),
        }
    }

    #[cfg(test)]
    pub const fn new(v: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            holder_at: AtomicUsize::new(0),
            holder_tls: AtomicUsize::new(0),
            boost: crate::prio_boost::HolderBoost::new(),
            name: "unnamed",
            rank: 35,
            val: UnsafeCell::new(v),
        }
    }

    #[cfg(not(test))]
    pub const fn new_ranked(v: T, _name: &'static str, _rank: u8) -> Self {
        Self::new(v)
    }

    #[cfg(test)]
    pub const fn new_ranked(v: T, name: &'static str, rank: u8) -> Self {
        Self {
            locked: AtomicBool::new(false),
            holder_at: AtomicUsize::new(0),
            holder_tls: AtomicUsize::new(0),
            boost: crate::prio_boost::HolderBoost::new(),
            name,
            rank,
            val: UnsafeCell::new(v),
        }
    }

    #[track_caller]
    pub fn lock(&self) -> SpinGuard<'_, T> {
        #[cfg(test)]
        rank_push(self.name, self.rank);
        let mut spins = 0u32;
        let mut rounds = 0u32;
        while self.locked.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            spins = spins.wrapping_add(1);
            if spins >= 64 {
                spins = 0;
                let ns = spin_backoff_ns(rounds);
                rounds = rounds.saturating_add(1);
                #[cfg(target_os = "none")]
                if rounds == crate::prio_boost::BOOST_AFTER_ROUNDS {
                    self.raise_holder();
                }
                #[cfg(target_os = "none")]
                unsafe {
                    crate::ffi_switch::svcSleepThread(ns);
                }
                #[cfg(not(target_os = "none"))]
                let _ = ns;
            }
            core::hint::spin_loop();
        }
        self.note_holder(Location::caller());
        SpinGuard { parent: self }
    }

    #[track_caller]
    pub fn try_lock(&self) -> Option<SpinGuard<'_, T>> {
        if self.locked.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            #[cfg(test)]
            rank_push_trylock(self.name, self.rank);
            self.note_holder(Location::caller());
            Some(SpinGuard { parent: self })
        } else {
            None
        }
    }

    /// Gives the holder a priority above the game's threads until it releases the lock (see `prio_boost`).
    #[cfg(target_os = "none")]
    #[cold]
    #[inline(never)]
    fn raise_holder(&self) {
        // SAFETY: `holder_tls` is 0 or the TLS address of the thread that took the lock.
        let handle = unsafe { crate::prio_boost::holder_handle(self.holder_tls.load(Ordering::Relaxed)) };
        self.boost.raise(&crate::prio_boost::Horizon, handle, || self.locked.load(Ordering::SeqCst));
    }

    fn note_holder(&self, at: &'static Location<'static>) {
        self.holder_at.store(at as *const Location<'static> as usize, Ordering::Relaxed);
        self.holder_tls.store(unsafe { crate::ffi_switch::arm_get_tls() } as usize, Ordering::Relaxed);
    }

    /// Where the lock was taken and the TLS address of the thread that took it, while it is held.
    pub fn holder(&self) -> Option<(&'static Location<'static>, usize)> {
        if !self.locked.load(Ordering::Relaxed) {
            return None;
        }
        let at = self.holder_at.load(Ordering::Relaxed) as *const Location<'static>;
        // SAFETY: only `note_holder` stores here, with a `&'static Location`.
        let at = unsafe { at.as_ref() }?;
        Some((at, self.holder_tls.load(Ordering::Relaxed)))
    }

    /// Force-unlock (used only if needed or testing).
    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }
}

pub struct SpinGuard<'a, T> {
    parent: &'a SpinLock<T>,
}

impl<T> Deref for SpinGuard<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        unsafe { &*self.parent.val.get() }
    }
}

impl<T> DerefMut for SpinGuard<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.parent.val.get() }
    }
}

impl<T> Drop for SpinGuard<'_, T> {
    #[inline]
    fn drop(&mut self) {
        self.parent.holder_at.store(0, Ordering::Relaxed);
        // SeqCst: a waiter that raised this thread sees the release before it looks at the record, or this thread
        // sees the record (`prio_boost::HolderBoost::raise`).
        self.parent.locked.store(false, Ordering::SeqCst);
        self.parent.boost.on_released(&crate::prio_boost::Horizon);
        #[cfg(test)]
        rank_pop(self.parent.name, self.parent.rank);
    }
}

/// Fixed-capacity stack buffer implementing `core::fmt::Write` and preserving a trailing NUL byte.
pub struct StackBuf<const N: usize> {
    pub buf: [u8; N],
    pub len: usize,
}

impl<const N: usize> Default for StackBuf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> StackBuf<N> {
    pub const fn new() -> Self {
        Self { buf: [0u8; N], len: 0 }
    }

    pub fn clear(&mut self) {
        self.len = 0;
        if N > 0 {
            self.buf[0] = 0;
        }
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) {
        if N == 0 {
            return;
        }
        let avail = (N - 1).saturating_sub(self.len);
        let n = bytes.len().min(avail);
        if n > 0 {
            self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
            self.len += n;
        }
        self.buf[self.len] = 0;
    }

    pub fn push_cstr_ptr(&mut self, ptr: *const core::ffi::c_char) {
        if ptr.is_null() {
            self.push_bytes(b"(null)");
            return;
        }
        let mut p = ptr.cast::<u8>();
        let mut cnt = 0usize;
        unsafe {
            while cnt < 512 && *p != 0 {
                let b = *p;
                self.push_bytes(&[b]);
                p = p.add(1);
                cnt += 1;
            }
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    pub fn as_c_ptr(&self) -> *const core::ffi::c_char {
        self.buf.as_ptr() as *const core::ffi::c_char
    }
}

impl<const N: usize> fmt::Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push_bytes(s.as_bytes());
        Ok(())
    }
}

/// Sleep for a SpinLock waiter after each 64 failed spins.
///
/// Horizon's `svcSleepThread(0)` only yields to threads of the same priority on
/// the same core. If a lower-priority thread holds the lock and shares the
/// core, it never runs again and the waiter spins for seconds (priority
/// inversion). The waiter often also holds the global shim lock, so every game
/// thread stops and HOS kills the title. After a few plain yields, sleep for
/// real so that the holder can run and release the lock.
pub(crate) const fn spin_backoff_ns(round: u32) -> i64 {
    if round < 8 {
        0
    } else {
        10_000
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_held_spin_lock_names_the_line_that_took_it_and_forgets_it_on_release() {
        let lock = super::SpinLock::new(0u32);
        assert!(lock.holder().is_none());
        let line = line!() + 1;
        let guard = lock.lock();
        let (at, tls) = lock.holder().expect("held");
        assert_eq!((at.file(), at.line()), (file!(), line));
        assert_ne!(tls, 0);
        drop(guard);
        assert!(lock.holder().is_none());
        let guard = lock.try_lock().expect("free");
        assert_eq!(lock.holder().map(|(at, _)| at.line()), Some(line!() - 1));
        drop(guard);
    }

    use super::*;

    #[test]
    fn spin_lock_waiter_stops_busy_yielding_so_a_lower_priority_holder_can_run() {
        assert_eq!(spin_backoff_ns(0), 0);
        assert!((8..64).all(|r| spin_backoff_ns(r) > 0));
        assert!(spin_backoff_ns(u32::MAX) > 0);
    }

    #[test]
    fn lock_rank_enforcer_allows_strictly_ascending_ranks() {
        let l1 = SpinLock::new_ranked(1u32, "TEST_L1", 10);
        let l2 = SpinLock::new_ranked(2u32, "TEST_L2", 20);
        let l3 = SpinLock::new_ranked(3u32, "TEST_L3", 30);
        let _g1 = l1.lock();
        let _g2 = l2.lock();
        let _g3 = l3.lock();
        assert_eq!(*_g1 + *_g2 + *_g3, 6);
    }

    #[test]
    #[should_panic(expected = "lock-order")]
    fn lock_rank_enforcer_rejects_rank_inversion() {
        let low = SpinLock::new_ranked(1u32, "TEST_LOW", 20);
        let high = SpinLock::new_ranked(2u32, "TEST_HIGH", 30);
        let _gh = high.lock();
        let _gl = low.lock();
    }

    #[test]
    #[should_panic(expected = "lock-order")]
    fn lock_rank_enforcer_rejects_self_deadlock() {
        let l = SpinLock::new_ranked(1u32, "TEST_SELF", 32);
        let _g1 = l.lock();
        let _g2 = l.lock();
    }

    fn collect_rs_files(dir: &std::path::Path, out: &mut std::vec::Vec<std::path::PathBuf>) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    collect_rs_files(&p, out);
                } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }

    /// Strips comments and string/char literals into spaces, preserving braces/parens/newlines,
    /// and truncates at `#[cfg(test)]`.
    fn sanitize_non_test_rust(src: &str) -> std::string::String {
        let cut = src.find("#[cfg(test)]").unwrap_or(src.len());
        let bytes = &src.as_bytes()[..cut];
        let mut out = std::vec::Vec::with_capacity(bytes.len());
        let mut i = 0usize;
        let n = bytes.len();
        while i < n {
            let b = bytes[i];
            if b == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
                while i < n && bytes[i] != b'\n' {
                    out.push(b' ');
                    i += 1;
                }
                continue;
            }
            if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
                out.push(b' ');
                out.push(b' ');
                i += 2;
                let mut depth = 1usize;
                while i < n && depth > 0 {
                    if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
                        depth += 1;
                        out.push(b' ');
                        out.push(b' ');
                        i += 2;
                    } else if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                        depth -= 1;
                        out.push(b' ');
                        out.push(b' ');
                        i += 2;
                    } else {
                        out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                        i += 1;
                    }
                }
                continue;
            }
            if b == b'"' {
                out.push(b'"');
                i += 1;
                while i < n {
                    let c = bytes[i];
                    out.push(if c == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                    if c == b'\\' && i < n {
                        out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                        i += 1;
                    } else if c == b'"' {
                        break;
                    }
                }
                continue;
            }
            out.push(b);
            i += 1;
        }
        std::string::String::from_utf8(out).unwrap()
    }

    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }

    fn find_ident_call(hay: &str, name: &str, from: usize) -> Option<usize> {
        let pat = format!("{}(", name);
        let bytes = hay.as_bytes();
        let mut pos = from;
        while let Some(rel) = hay[pos..].find(&pat) {
            let idx = pos + rel;
            if idx == 0 || !is_ident_byte(bytes[idx - 1]) {
                return Some(idx);
            }
            pos = idx + pat.len();
        }
        None
    }

    fn balanced_paren_end(s: &str, open_paren: usize) -> usize {
        let bytes = s.as_bytes();
        let mut depth = 0usize;
        let mut i = open_paren;
        while i < bytes.len() {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        bytes.len()
    }

    #[test]
    fn static_scan_no_lock_inside_log_rust_or_toast_push_or_guard_scope() {
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = std::vec::Vec::new();
        collect_rs_files(&src_dir, &mut files);
        files.sort();
        assert!(!files.is_empty());

        for path in files {
            let raw = std::fs::read_to_string(&path).unwrap();
            let clean = sanitize_non_test_rust(&raw);

            // 1. Zero `.lock()` inside `log_rust(...)` or `toast_push(...)` argument spans
            for fn_name in ["log_rust", "toast_push"] {
                let mut pos = 0usize;
                while let Some(idx) = find_ident_call(&clean, fn_name, pos) {
                    let open = idx + fn_name.len();
                    let end = balanced_paren_end(&clean, open);
                    let arg_span = &clean[open..end];
                    assert!(
                        !arg_span.contains(".lock("),
                        "static scan violation in {}: `{}` call contains `.lock()`: {}",
                        path.display(),
                        fn_name,
                        arg_span.trim()
                    );
                    pos = end;
                }
            }

            // 2. Zero `log_rust(` or `toast_push(` inside any lexical `SpinGuard` scope
            let bytes = clean.as_bytes();
            let mut brace_depth = 0usize;
            let mut paren_depth = 0usize;
            let mut guard_depths: std::vec::Vec<usize> = std::vec::Vec::new();
            let mut stmt_start = 0usize;
            let mut i = 0usize;
            while i < bytes.len() {
                match bytes[i] {
                    b'(' => paren_depth += 1,
                    b')' => paren_depth = paren_depth.saturating_sub(1),
                    b'{' => {
                        brace_depth += 1;
                        if paren_depth == 0 {
                            stmt_start = i + 1;
                        }
                    }
                    b'}' => {
                        guard_depths.retain(|&d| d < brace_depth);
                        brace_depth = brace_depth.saturating_sub(1);
                        if paren_depth == 0 {
                            stmt_start = i + 1;
                        }
                    }
                    b';' if paren_depth == 0 => {
                        let stmt = clean[stmt_start..i].trim();
                        if stmt.starts_with("let ")
                            && (stmt.ends_with(".lock()") || stmt.ends_with(".try_lock()"))
                            && !stmt.contains('{')
                        {
                            guard_depths.push(brace_depth);
                        }
                        stmt_start = i + 1;
                    }
                    _ => {}
                }
                if !guard_depths.is_empty() {
                    for fn_name in ["log_rust", "toast_push"] {
                        let pat = format!("{}(", fn_name);
                        if clean[i..].starts_with(&pat) && (i == 0 || !is_ident_byte(bytes[i - 1])) {
                            panic!(
                                "static scan violation in {}: `{}(...)` called while a SpinGuard is held in scope",
                                path.display(),
                                fn_name
                            );
                        }
                    }
                }
                i += 1;
            }
        }
    }
}
