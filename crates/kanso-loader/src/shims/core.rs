#![allow(dead_code)]

use core::ffi::{c_char, c_int, c_void};
use core::fmt::{self, Write as _};
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_tls, auduOpenAudioInManager, auduOpenAudioOutManager, auduOpenAudioRendererManager,
    close, fsync, mkdir, open, r_succeeded, s_isdir, stat, svcArbitrateLock, svcArbitrateUnlock, svcOutputDebugString,
    svcSleepThread, write, CStat, KansoTlsGuard, Service, O_APPEND, O_CREAT, O_WRONLY,
};
use crate::printf::format_printf_args;
use crate::prof::{StackBuf, PROF_LOCK_TICKS, PROF_LOCK_WAITS};
use crate::shims::thread_tags;
use kanso_svc::shim_lock::{LockKernel, ShimLock, ShimLockStats};
use kanso_svc::thread_tags::{tail_handle, tail_has_magic, Swap, TailPlan, ThreadTags, Who};

/// The shim lock: the one lock around host code. `kanso_svc::shim_lock` has the rules for its word.
static SHIM_LOCK: ShimLock = ShimLock::new();
/// The thread that owns [`SHIM_LOCK`] (its TLS address, 0 when free). Written by the owner only: after it took
/// the lock and before it releases it. A thread that finds its own address here is inside host code already.
static SHIM_OWNER: AtomicUsize = AtomicUsize::new(0);
static SHIM_DEPTH: AtomicU32 = AtomicU32::new(0);
/// Threads that wait for the shim lock now.
static SHIM_WAITERS: AtomicU32 = AtomicU32::new(0);
/// How many waiting threads [`shim_lock_waiters`] can name.
pub const WAITER_SLOTS: usize = 8;
/// The threads that wait for the shim lock now (their TLS address, 0 for a free place).
static WAITER_TAG: [AtomicUsize; WAITER_SLOTS] = [const { AtomicUsize::new(0) }; WAITER_SLOTS];
/// Where each of them waits: an address in the function that holds the wait loop, and the stack pointer there.
static WAITER_AT: [AtomicUsize; WAITER_SLOTS] = [const { AtomicUsize::new(0) }; WAITER_SLOTS];
static WAITER_SP: [AtomicUsize; WAITER_SLOTS] = [const { AtomicUsize::new(0) }; WAITER_SLOTS];
static LIBOUNCE_TLS_TAIL: [AtomicU64; 4] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
static LOG_FD: AtomicI32 = AtomicI32::new(-1);
static ADDR_FORMATTER: AtomicUsize = AtomicUsize::new(0);
static LOG_ENABLED: AtomicBool = AtomicBool::new(false);

/// The kernel calls of the shim lock. They are plain system calls: they need no host thread variables, so a
/// thread can make them with the game's words at `TLS + 0x1E0`.
struct Horizon;

impl LockKernel for Horizon {
    fn arbitrate_lock(&self, owner: u32, word: &AtomicU32, me: u32) -> u32 {
        // SAFETY: `word` is a static; the kernel reads it and writes it.
        unsafe { svcArbitrateLock(owner, word.as_ptr(), me) }
    }

    fn arbitrate_unlock(&self, word: &AtomicU32) -> u32 {
        // SAFETY: as above.
        unsafe { svcArbitrateUnlock(word.as_ptr()) }
    }

    fn nap(&self) {
        self.nap_ns(1000);
    }

    fn nap_ns(&self, ns: u64) {
        // SAFETY: a system call without arguments that point anywhere.
        unsafe { svcSleepThread(ns as i64) };
        #[cfg(not(target_os = "none"))]
        std::thread::yield_now();
    }
}

/// The calling thread's kernel handle, for a thread that does not own the shim lock: 0 when it is not known.
///
/// The owner of the lock gets its handle from the tag cache; a waiter cannot use the cache (it has one user
/// at a time), so it asks the kernel for its thread id and looks in the registry, which needs no lock. One
/// system call, and only on the way into a wait.
///
/// `me` is the caller's [`shim_thread_tag`].
#[cold]
#[inline(never)]
unsafe fn own_handle_unlocked(me: usize) -> u32 {
    let tags = &thread_tags::TAGS;
    if tags.is_main(me) {
        return tail_handle(&host_main_tail());
    }
    if let Some(handle) = thread_tags::current_thread_id().and_then(|tid| tags.handle_of(tid)) {
        return handle;
    }
    // Not a thread the game created. A thread of the host runtime has its own thread variables in place.
    let tls = arm_get_tls();
    if tls.is_null() {
        return 0;
    }
    let tail = tls.add(0x1E0) as *const u64;
    let mut current = [0u64; 4];
    for (i, word) in current.iter_mut().enumerate() {
        *word = core::ptr::read_volatile(tail.add(i));
    }
    if tail_has_magic(&current) {
        tail_handle(&current)
    } else {
        0
    }
}

/// The words the game's SDK finds at `TLS + 0x1E0` of the main thread when it starts: none, as on its console.
///
/// A newer SDK keeps a pointer of its C library at `+0x1E0`, and its `pthread_self` follows any value that is
/// not 0: Super Mario Bros. Wonder read the byte at the host main thread's magic and handle there
/// (`0x81ff21545624 + 1`) and the console closed it for a data abort (error report 2168-0002, 2026-12-09).
/// The host words are put in place on each entry into host code, as for every thread the game creates.
pub(crate) const GAME_START_TAIL: [u64; 4] = [0; 4];

/// Hands the main thread's `TLS + 0x1E0` to the game: [`GAME_START_TAIL`]. Call it right before the game's
/// start function; nothing of the host runtime that needs its thread variables may run on this thread after
/// it without `kanso_shims_tls_enter` (that call puts them back for the time it holds).
///
/// # Safety
/// On the main thread, without the shim lock held.
pub(crate) unsafe fn hand_main_tail_to_game() {
    let tls = arm_get_tls();
    if !tls.is_null() {
        write_tail_at(tls.add(0x1E0) as *mut u64, &GAME_START_TAIL);
    }
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// Reads the switch for a comparison run of the shim lock and writes which mode is on.
///
/// With the file `sdmc:/kanso/lock_spin` a waiter looks at the lock again every microsecond, as before
/// `kanso_svc::shim_lock`. Without it a waiter sleeps in the kernel and lends the owner its priority.
///
/// # Safety
/// The caller must own the shim lock (the call reads the SD card and writes the log).
pub(crate) unsafe fn init_lock_mode_locked() {
    let mut st = CStat::default();
    let spin = stat(c"sdmc:/kanso/lock_spin".as_ptr(), &mut st) == 0 && !s_isdir(st.st_mode);
    SHIM_LOCK.set_spin_only(spin);
    if spin {
        log_rust_locked(format_args!(
            "[lock] mode=spin: a waiter looks again every microsecond (sdmc:/kanso/lock_spin is there)"
        ));
    } else {
        log_rust_locked(format_args!(
            "[lock] mode=kernel: a waiter sleeps in the kernel and lends the owner its priority (no sdmc:/kanso/lock_spin)"
        ));
    }
}

/// How threads waited for the shim lock, and its word as it is now.
pub fn shim_lock_kernel_stats() -> (ShimLockStats, u32) {
    (SHIM_LOCK.stats(), SHIM_LOCK.word())
}

#[inline]
fn shim_thread_tag() -> usize {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let tls = unsafe { arm_get_tls() as usize };
        if tls == 0 {
            1
        } else {
            tls
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        std::thread_local! {
            static HOST_THREAD_TAG: u8 = const { 0 };
        }
        HOST_THREAD_TAG.with(|t| t as *const u8 as usize)
    }
}

pub fn set_log_enabled(enabled: bool) {
    LOG_ENABLED.store(enabled, Ordering::Release);
}

pub fn is_log_enabled() -> bool {
    LOG_ENABLED.load(Ordering::Acquire)
}

/// Takes the host main thread's thread variables (the four words at `TLS + 0x1E0`) as the words a thread gets
/// while it runs host code, and notes which thread the main thread is. The main thread calls this.
pub(crate) unsafe fn init_libounce_tls_tail() {
    let tls = arm_get_tls();
    if !tls.is_null() {
        let src = tls.add(0x1E0) as *const u64;
        for (i, slot) in LIBOUNCE_TLS_TAIL.iter().enumerate() {
            slot.store(core::ptr::read_volatile(src.add(i)), Ordering::Release);
        }
        thread_tags::TAGS.set_main_key(shim_thread_tag());
    }
}

/// The host main thread's thread variables, as [`init_libounce_tls_tail`] took them.
#[inline(always)]
pub(crate) fn host_main_tail() -> [u64; 4] {
    let mut words = [0u64; 4];
    for (word, slot) in words.iter_mut().zip(LIBOUNCE_TLS_TAIL.iter()) {
        *word = slot.load(Ordering::Acquire);
    }
    words
}

pub fn set_addr_formatter(f: Option<unsafe extern "C" fn(usize, *mut c_char, usize)>) {
    let addr = match f {
        Some(fp) => fp as usize,
        None => 0,
    };
    ADDR_FORMATTER.store(addr, Ordering::Release);
}

/// Formats a caller address into `out` (up to `cap` bytes, NUL-terminated).
///
/// # Safety
/// `out` must be valid for writing `cap` bytes when non-null and `cap > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_shims_fmt_caller_addr(addr: usize, out: *mut c_char, cap: usize) {
    if out.is_null() || cap == 0 {
        return;
    }
    let fn_ptr = ADDR_FORMATTER.load(Ordering::Acquire);
    if fn_ptr != 0 {
        let f: unsafe extern "C" fn(usize, *mut c_char, usize) = core::mem::transmute(fn_ptr);
        f(addr, out, cap);
        return;
    }
    let mut sb = StackBuf::<64>::new();
    let _ = write!(sb, "0x{:x}", addr);
    let n = sb.len.min(cap - 1);
    core::ptr::copy_nonoverlapping(sb.buf.as_ptr(), out.cast::<u8>(), n);
    *out.add(n) = 0;
}

/// Enters host libounce TLS context on the calling thread (reentrant per thread).
///
/// # Safety
/// Must be paired with `kanso_shims_tls_exit` on the same thread in LIFO order.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_shims_tls_enter() -> KansoTlsGuard {
    let mut g = KansoTlsGuard::default();
    let me = shim_thread_tag();
    let reentrant = if SHIM_OWNER.load(Ordering::Acquire) == me {
        SHIM_DEPTH.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        #[cfg(test)]
        crate::prof::rank_push("SHIM_LOCK", 20);
        if !SHIM_LOCK.try_acquire() {
            PROF_LOCK_WAITS.fetch_add(1, Ordering::Relaxed);
            let t0 = arm_get_system_tick();
            SHIM_WAITERS.fetch_add(1, Ordering::Relaxed);
            let (at, sp) = wait_site();
            let place = waiter_note(me, at, sp);
            SHIM_LOCK.acquire_slow(&Horizon, || own_handle_unlocked(me));
            waiter_forget(place);
            SHIM_WAITERS.fetch_sub(1, Ordering::Relaxed);
            PROF_LOCK_TICKS.fetch_add(arm_get_system_tick().wrapping_sub(t0), Ordering::Relaxed);
        }
        SHIM_OWNER.store(me, Ordering::Release);
        SHIM_DEPTH.store(1, Ordering::Relaxed);
        false
    };
    shim_tls_swap_in(&mut g, reentrant, me);
    g
}

/// An address in the code that runs now and the stack pointer, (0, 0) off the device.
///
/// The loader has no frame pointers, so a waiting thread cannot name its callers. It gives the two values from
/// which the watchdog can. The stack above the stack pointer holds the return addresses of its callers. The
/// address names the function only where the compiler put the wait loop into the caller; for most callers it is
/// one address in `kanso_shims_tls_enter`.
#[inline(always)]
fn wait_site() -> (usize, usize) {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let at: usize;
        let sp: usize;
        unsafe {
            core::arch::asm!(
                "adr {at}, .",
                "mov {sp}, sp",
                at = out(reg) at,
                sp = out(reg) sp,
                options(nomem, nostack, preserves_flags),
            );
        }
        (at, sp)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        (0, 0)
    }
}

/// Writes down that thread `me` starts to wait for the shim lock, and where. Gives the place to hand to
/// [`waiter_forget`], or `WAITER_SLOTS` when all places are taken.
///
/// A measurement only, three stores and no system call: a thread that waits and is not one of the game's threads
/// is not in the watchdog's thread list, and this is the one thing that says what it is.
fn waiter_note(me: usize, at: usize, sp: usize) -> usize {
    for (place, tag) in WAITER_TAG.iter().enumerate() {
        if tag.compare_exchange(0, me, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            WAITER_AT[place].store(at, Ordering::Release);
            WAITER_SP[place].store(sp, Ordering::Release);
            return place;
        }
    }
    WAITER_SLOTS
}

fn waiter_forget(place: usize) {
    if let Some(tag) = WAITER_TAG.get(place) {
        WAITER_SP[place].store(0, Ordering::Release);
        WAITER_AT[place].store(0, Ordering::Release);
        tag.store(0, Ordering::Release);
    }
}

/// A thread that waits for the shim lock: its TLS address, an address in the function it waits in, and its
/// stack pointer there.
#[derive(Clone, Copy, Default)]
pub struct LockWaiter {
    pub tls: usize,
    pub at: usize,
    pub sp: usize,
}

/// The threads that wait for the shim lock now. A reader can see a thread whose place is not written yet (`sp`
/// is 0 then); the next look has it.
pub fn shim_lock_waiters(out: &mut [LockWaiter; WAITER_SLOTS]) -> usize {
    let mut n = 0;
    for place in 0..WAITER_SLOTS {
        let tls = WAITER_TAG[place].load(Ordering::Acquire);
        if tls != 0 {
            out[n] = LockWaiter {
                tls,
                at: WAITER_AT[place].load(Ordering::Acquire),
                sp: WAITER_SP[place].load(Ordering::Acquire),
            };
            n += 1;
        }
    }
    n
}

/// The second half of entering: the thread owns the shim lock, now save its IPC buffer and, on the first entry,
/// put the host's thread variables in place of the game's.
///
/// `me` is the caller's [`shim_thread_tag`].
unsafe fn shim_tls_swap_in(g: &mut KansoTlsGuard, reentrant: bool, me: usize) {
    let tls = arm_get_tls();
    if !tls.is_null() {
        core::ptr::copy_nonoverlapping(tls, g.saved_ipc.as_mut_ptr(), 0x100);
        if !reentrant {
            let host_main = host_main_tail();
            let (saved, swap) = swap_tail_at(
                tls.add(0x1E0) as *mut u64,
                me,
                &thread_tags::TAGS,
                &host_main,
                thread_tags::current_thread_id,
            );
            // For a thread that keeps its own words these are the words that stay: the exit writes the same
            // words back.
            g.saved_tail = saved;
            core::sync::atomic::compiler_fence(Ordering::SeqCst);
            // The lock's word gets this thread's handle: the next thread that has to wait can then wait in
            // the kernel and lend this thread its priority. A thread without a known handle writes none.
            SHIM_LOCK.publish(match swap.who {
                Who::Main => tail_handle(&host_main),
                Who::Game { handle } => handle,
                Who::NativeHost => tail_handle(&saved),
                Who::Unknown => 0,
            });
            // The swap is complete and this thread owns the shim lock: from here a log line is legal.
            thread_tags::after_swap(&swap, me, &saved, &host_main);
        }
    }
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// Puts the words thread `me` gets while it runs host code at `tail` (`TLS + 0x1E0`). Gives the words that
/// were there, for [`restore_tail_at`], and what the thread is.
///
/// Who gets what (`kanso_svc::thread_tags::plan_tail` has the reasons):
/// - the main thread: the host main thread's words, all four;
/// - a thread the game created: the host main thread's words, with its own kernel handle at `+0x1E4`. The host
///   runtime tags its locks with that handle, and the kernel wakes a waiter only through the thread the tag
///   names;
/// - a thread the host runtime created (it has its own thread variables): nothing is written;
/// - any other thread: the host main thread's words.
///
/// The caller must own the shim lock: `tags` keeps a cache that has one user at a time.
#[inline(always)]
unsafe fn swap_tail_at(
    tail: *mut u64,
    me: usize,
    tags: &ThreadTags,
    host_main: &[u64; 4],
    cur_tid: impl FnOnce() -> Option<u64>,
) -> ([u64; 4], Swap) {
    let mut current = [0u64; 4];
    for (i, word) in current.iter_mut().enumerate() {
        *word = core::ptr::read_volatile(tail.add(i));
    }
    let swap = tags.plan_swap(me, &current, host_main, cur_tid);
    if let TailPlan::Write(words) = swap.plan {
        write_tail_at(tail, &words);
    }
    (current, swap)
}

/// Writes four words at `tail` (`TLS + 0x1E0`).
#[inline(always)]
unsafe fn write_tail_at(tail: *mut u64, words: &[u64; 4]) {
    for (i, &word) in words.iter().enumerate() {
        core::ptr::write_volatile(tail.add(i), word);
    }
}

/// [`kanso_shims_force_restore_tls`] for the words at `tail`.
///
/// A fatal path must be able to write the log, which needs host thread variables, and it takes no lock. It
/// must not write words that are worse than the ones in place:
/// - The main thread gets its full words: they are its own, with its own tag.
/// - A thread that owns the shim lock entered host code before, so its words are in place already. They stay.
///   The thread can hold locks of the host runtime, tagged with the handle that is in the words now. With
///   another tag it could not release them: the host runtime's unlock does nothing when the lock does not
///   carry the caller's tag. (Words without the magic mean the tail changed under the lock; then the rules for
///   a thread without the lock apply.)
/// - A thread without the shim lock is asked for at the kernel, without the cache (the cache belongs to the
///   owner of the lock): a thread the game created gets the host main thread's words with its own handle, a
///   thread of the host runtime keeps its own words, any other thread gets the host main thread's words.
unsafe fn force_tail_at(
    tail: *mut u64,
    me: usize,
    owns_lock: bool,
    tags: &ThreadTags,
    host_main: &[u64; 4],
    cur_tid: impl FnOnce() -> Option<u64>,
) {
    let mut current = [0u64; 4];
    for (i, word) in current.iter_mut().enumerate() {
        *word = core::ptr::read_volatile(tail.add(i));
    }
    if let TailPlan::Write(words) = tags.plan_forced(me, &current, host_main, owns_lock, cur_tid) {
        write_tail_at(tail, &words);
    }
}

/// [`kanso_shims_tls_enter`] that does not wait: `None` when another thread holds the shim lock.
///
/// For a thread that must keep its own rhythm (the vsync pacer) and only wants to log.
///
/// # Safety
/// A returned guard must be given to `kanso_shims_tls_exit` on the same thread, in LIFO order.
pub unsafe fn kanso_shims_tls_try_enter() -> Option<KansoTlsGuard> {
    let mut g = KansoTlsGuard::default();
    let me = shim_thread_tag();
    let reentrant = if SHIM_OWNER.load(Ordering::Acquire) == me {
        SHIM_DEPTH.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        if !SHIM_LOCK.try_acquire() {
            return None;
        }
        // A try cannot wait, so it cannot be part of a lock cycle: no order check.
        #[cfg(test)]
        crate::prof::rank_push_trylock("SHIM_LOCK", 20);
        SHIM_OWNER.store(me, Ordering::Release);
        SHIM_DEPTH.store(1, Ordering::Relaxed);
        false
    };
    shim_tls_swap_in(&mut g, reentrant, me);
    Some(g)
}

/// Exits host libounce TLS context, releasing `SHIM_OWNER` when recursion depth reaches 0.
///
/// # Safety
/// Must be called on the same thread that created `guard` via `kanso_shims_tls_enter`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_shims_tls_exit(guard: KansoTlsGuard) {
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
    let tls = arm_get_tls();
    let prev_depth = SHIM_DEPTH.fetch_sub(1, Ordering::Relaxed);
    if !tls.is_null() {
        if prev_depth == 1 {
            write_tail_at(tls.add(0x1E0) as *mut u64, &guard.saved_tail);
        }
        core::ptr::copy_nonoverlapping(guard.saved_ipc.as_ptr(), tls, 0x100);
    }
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
    if prev_depth == 1 {
        thread_tags::TAGS.shim_left();
        SHIM_OWNER.store(0, Ordering::Release);
        SHIM_LOCK.release(&Horizon);
        #[cfg(test)]
        crate::prof::rank_pop("SHIM_LOCK", 20);
    }
}

/// Puts host thread variables at `tpidrro_el0 + 0x1E0` WITHOUT taking `SHIM_LOCK`, so that the calling thread
/// can run host code (write the log). Safe from crash/abort/exception handlers. [`force_tail_at`] says which
/// words each kind of thread gets; a thread that has its own correct words keeps them.
///
/// # Safety
/// Only intended for crash/abort/exception paths or contexts where TLS tail must be forced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_shims_force_restore_tls() {
    let tls = arm_get_tls();
    if !tls.is_null() {
        let me = shim_thread_tag();
        let owns_lock = SHIM_OWNER.load(Ordering::Acquire) == me;
        force_tail_at(
            tls.add(0x1E0) as *mut u64,
            me,
            owns_lock,
            &thread_tags::TAGS,
            &host_main_tail(),
            thread_tags::current_thread_id,
        );
    }
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
}

/// Opens a libounce audio manager service session (`0=in, 1=out, 2=renderer`).
///
/// # Safety
/// `out_handle` must be a valid non-null pointer to `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_shims_open_audu_manager(kind: c_int, out_handle: *mut u32) -> bool {
    if out_handle.is_null() {
        return false;
    }
    let guard = kanso_shims_tls_enter();
    let mut srv = Service::default();
    let rc = match kind {
        0 => auduOpenAudioInManager(&mut srv),
        1 => auduOpenAudioOutManager(&mut srv),
        2 => auduOpenAudioRendererManager(&mut srv),
        _ => 1,
    };
    if r_succeeded(rc) && srv.session != 0 {
        *out_handle = srv.session;
        kanso_shims_tls_exit(guard);
        return true;
    }
    kanso_shims_tls_exit(guard);
    false
}

pub(crate) unsafe fn ensure_dir_tree(path: &[u8]) {
    if path.is_empty() {
        return;
    }
    let mut tmp = [0u8; 768];
    let n = path.len().min(tmp.len() - 1);
    tmp[..n].copy_from_slice(&path[..n]);
    tmp[n] = 0;
    if n == 0 {
        return;
    }
    // Strip trailing slashes unless root-like "sdmc:/"
    let mut end = n;
    while end > 1 && tmp[end - 1] == b'/' {
        if end >= 2 && tmp[end - 2] == b':' {
            break;
        }
        end -= 1;
        tmp[end] = 0;
    }

    let mut i = 0usize;
    while i < end {
        if tmp[i] == b'/' && i > 0 && tmp[i - 1] != b':' {
            tmp[i] = 0;
            let _ = mkdir(tmp.as_ptr() as *const c_char, 0o755);
            tmp[i] = b'/';
        }
        i += 1;
    }
    let _ = mkdir(tmp.as_ptr() as *const c_char, 0o755);
}

pub(crate) unsafe fn ensure_parent_dir(file_path: &[u8]) {
    let mut tmp = [0u8; 768];
    let n = file_path.len().min(tmp.len() - 1);
    tmp[..n].copy_from_slice(&file_path[..n]);
    tmp[n] = 0;
    if let Some(pos) = tmp[..n].iter().rposition(|&b| b == b'/') {
        if pos > 0 && tmp[pos - 1] != b':' {
            ensure_dir_tree(&tmp[..pos]);
        }
    }
}

pub(crate) unsafe fn write_log_line_locked(line: &[u8]) {
    write_log_line(line, true);
}

/// [`write_log_line_locked`] without the flush to the SD card. For trace lines: a channel can write many
/// lines a second, and a flush for each one under the shim lock would change the timing it is meant to show.
pub(crate) unsafe fn write_log_line_nosync_locked(line: &[u8]) {
    write_log_line(line, false);
}

/// Appends one line to the loader log; `sync` also flushes it to the SD card. Data handed to
/// the FS service survives the process dying, so `sync` only matters for a whole-system crash.
unsafe fn write_log_line(line: &[u8], sync: bool) {
    // Push to standalone zero-alloc Level 4 log ring regardless of file logging
    crate::ovk_vk::toast::push_log_line(line);
    crate::bootwd::dense::on_log_line(line);

    let mut fd = LOG_FD.load(Ordering::Relaxed);
    if fd < 0 {
        let path = super::run_logs::path(super::run_logs::LOADER_LOG);
        ensure_parent_dir(path.as_str().as_bytes());
        fd = open(path.as_ptr(), O_WRONLY | O_CREAT | O_APPEND, 0o644u32);
        if fd >= 0 {
            LOG_FD.store(fd, Ordering::Relaxed);
        }
    }
    if fd >= 0 {
        let mut out = [0u8; 1026];
        let n = line.len().min(out.len() - 2);
        out[..n].copy_from_slice(&line[..n]);
        let len = if n == 0 || out[n - 1] != b'\n' {
            out[n] = b'\n';
            n + 1
        } else {
            n
        };
        let _ = write(fd, out.as_ptr() as *const c_void, len);
        if sync {
            let _ = fsync(fd);
        }
    } else {
        let _ = svcOutputDebugString(line.as_ptr() as *const c_char, line.len() as u64);
    }
}

pub(crate) unsafe fn close_log_fd_locked() {
    let fd = LOG_FD.swap(-1, Ordering::AcqRel);
    if fd >= 0 {
        let _ = close(fd);
    }
}

/// Never block on `SHIM_LOCK` while the game's GC holds another thread paused, since that paused
/// thread could own the lock and deadlock the collector or logger.
unsafe fn shim_enter_for_log() -> Option<KansoTlsGuard> {
    if crate::bootwd::gate::game_holds_paused() {
        kanso_shims_tls_try_enter()
    } else {
        Some(kanso_shims_tls_enter())
    }
}

pub fn log_rust(args: fmt::Arguments<'_>) {
    if !LOG_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let mut sb = StackBuf::<1024>::new();
    let _ = sb.write_fmt(args);
    unsafe {
        let Some(guard) = shim_enter_for_log() else {
            return;
        };
        write_log_line_locked(sb.as_bytes());
        kanso_shims_tls_exit(guard);
    }
}

/// [`log_rust`] that does not wait for the shim lock. Returns `false`, and writes nothing, when another thread
/// holds the lock.
pub fn log_rust_try(args: fmt::Arguments<'_>) -> bool {
    if !LOG_ENABLED.load(Ordering::Acquire) {
        return true;
    }
    let mut sb = StackBuf::<1024>::new();
    let _ = sb.write_fmt(args);
    unsafe {
        let Some(guard) = kanso_shims_tls_try_enter() else {
            return false;
        };
        write_log_line_locked(sb.as_bytes());
        kanso_shims_tls_exit(guard);
    }
    true
}

/// [`log_rust`] without the fsync, for high-rate diagnostics (the boot watchdog).
pub fn log_rust_nosync(args: fmt::Arguments<'_>) {
    if !LOG_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let mut sb = StackBuf::<1024>::new();
    let _ = sb.write_fmt(args);
    unsafe {
        let Some(guard) = shim_enter_for_log() else {
            return;
        };
        write_log_line(sb.as_bytes(), false);
        kanso_shims_tls_exit(guard);
    }
}

pub fn log_rust_locked(args: fmt::Arguments<'_>) {
    if !LOG_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let mut sb = StackBuf::<1024>::new();
    let _ = sb.write_fmt(args);
    unsafe {
        write_log_line_locked(sb.as_bytes());
    }
}

unsafe fn force_write_bytes(bytes: &[u8]) {
    kanso_shims_force_restore_tls();
    let mut out = [0u8; 1026];
    let n = bytes.len().min(out.len() - 2);
    out[..n].copy_from_slice(&bytes[..n]);
    let len = if n == 0 || out[n - 1] != b'\n' {
        out[n] = b'\n';
        n + 1
    } else {
        n
    };
    let existing = LOG_FD.load(Ordering::Acquire);
    if existing >= 0 {
        let _ = write(existing, out.as_ptr() as *const c_void, len);
        let _ = fsync(existing);
        return;
    }
    let path = super::run_logs::path(super::run_logs::LOADER_LOG);
    ensure_parent_dir(path.as_str().as_bytes());
    let fd = open(path.as_ptr(), O_WRONLY | O_CREAT | O_APPEND, 0o644u32);
    if fd >= 0 {
        let _ = write(fd, out.as_ptr() as *const c_void, len);
        let _ = fsync(fd);
        let _ = close(fd);
    } else {
        let _ = svcOutputDebugString(out.as_ptr() as *const c_char, len as u64);
    }
}

pub fn force_log_rust(args: fmt::Arguments<'_>) {
    let mut sb = StackBuf::<1024>::new();
    let _ = sb.write_fmt(args);
    unsafe {
        force_write_bytes(sb.as_bytes());
    }
}

/// Logs a formatted C message when logging is enabled (takes `SHIM_LOCK`).
///
/// # Safety
/// `fmt` and any `%s`/`%p` arguments in `a0..a6` must be valid pointers for the format string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_shims_log(
    fmt: *const c_char,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
) {
    if !LOG_ENABLED.load(Ordering::Acquire) || fmt.is_null() {
        return;
    }
    let mut buf = [0u8; 1024];
    let n = format_printf_args(&mut buf, fmt, &[a0, a1, a2, a3, a4, a5, a6]);
    let Some(guard) = shim_enter_for_log() else {
        return;
    };
    write_log_line_locked(&buf[..n]);
    kanso_shims_tls_exit(guard);
}

/// Lock-free and allocation-free crash/abort logger (bypasses `SHIM_LOCK` and `LOG_RING`).
///
/// # Safety
/// `fmt` and any `%s`/`%p` arguments in `a0..a6` must be valid pointers for the format string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_shims_force_log(
    fmt: *const c_char,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
) {
    if fmt.is_null() {
        return;
    }
    let mut buf = [0u8; 1024];
    let n = format_printf_args(&mut buf, fmt, &[a0, a1, a2, a3, a4, a5, a6]);
    force_write_bytes(&buf[..n]);
}

/// Writes one line to the loader log without the shim lock and without fsync, for the lock-free
/// heartbeat: it still gets through when another thread holds the lock forever.
pub fn log_raw(args: fmt::Arguments<'_>) {
    let fd = LOG_FD.load(Ordering::Relaxed);
    if fd < 0 {
        return;
    }
    let mut sb = StackBuf::<512>::new();
    let _ = sb.write_fmt(args);
    sb.push_bytes(b"\n");
    let b = sb.as_bytes();
    crate::bootwd::dense::on_log_line(b);
    unsafe {
        let _ = write(fd, b.as_ptr() as *const c_void, b.len());
    }
}

/// How often a thread had to wait for the shim lock, the ticks all finished waits took together, and how many
/// threads wait now.
///
/// [`shim_lock_kernel_stats`] says how they waited: in the kernel, or with a short sleep between two looks.
pub fn shim_lock_waits() -> (u64, u64, u32) {
    (
        PROF_LOCK_WAITS.load(Ordering::Relaxed),
        PROF_LOCK_TICKS.load(Ordering::Relaxed),
        SHIM_WAITERS.load(Ordering::Relaxed),
    )
}

/// The shim lock's owner (a thread's TLS address, 0 when free) and its recursion depth.
pub fn shim_lock_state() -> (usize, u32) {
    (SHIM_OWNER.load(Ordering::Relaxed), SHIM_DEPTH.load(Ordering::Relaxed))
}

/// Thread handle currently holding `SHIM_LOCK` (0 if free or unpublished).
pub(crate) fn shim_lock_owner_handle() -> u32 {
    SHIM_LOCK.word() & !kanso_svc::shim_lock::LOCK_WAITERS
}

#[cfg(test)]
mod tests {
    use super::*;

    static SHIM_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn stack_buf_truncates_cleanly_at_capacity() {
        let mut sb = StackBuf::<8>::new();
        let _ = write!(sb, "hello_world_long");
        assert_eq!(&sb.buf[..sb.len], b"hello_w");
        assert_eq!(sb.len, 7);
        assert_eq!(sb.buf[7], 0);
    }

    #[test]
    fn fmt_caller_addr_defaults_to_hex_and_truncates() {
        set_addr_formatter(None);
        let mut out = [0x55u8; 16];
        unsafe {
            kanso_shims_fmt_caller_addr(0x12ab, out.as_mut_ptr() as *mut c_char, out.len());
        }
        let s = core::str::from_utf8(&out[..6]).unwrap();
        assert_eq!(s, "0x12ab");
        assert_eq!(out[6], 0);

        let mut tiny = [0xAAu8; 4];
        unsafe {
            kanso_shims_fmt_caller_addr(0x123456, tiny.as_mut_ptr() as *mut c_char, tiny.len());
        }
        assert_eq!(&tiny, b"0x1\0");
    }

    #[test]
    fn tls_enter_exit_roundtrip_and_reentrant_nesting() {
        let _shim_test_guard = SHIM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let g1 = kanso_shims_tls_enter();
            assert_ne!(SHIM_OWNER.load(Ordering::Acquire), 0);
            assert_eq!(SHIM_DEPTH.load(Ordering::Relaxed), 1);

            let g2 = kanso_shims_tls_enter();
            assert_eq!(SHIM_DEPTH.load(Ordering::Relaxed), 2);
            let g3 = kanso_shims_tls_enter();
            assert_eq!(SHIM_DEPTH.load(Ordering::Relaxed), 3);

            kanso_shims_tls_exit(g3);
            assert_eq!(SHIM_DEPTH.load(Ordering::Relaxed), 2);
            assert_ne!(SHIM_OWNER.load(Ordering::Acquire), 0);

            kanso_shims_tls_exit(g2);
            assert_eq!(SHIM_DEPTH.load(Ordering::Relaxed), 1);
            assert_ne!(SHIM_OWNER.load(Ordering::Acquire), 0);

            kanso_shims_tls_exit(g1);
            assert_eq!(SHIM_DEPTH.load(Ordering::Relaxed), 0);
            assert_eq!(SHIM_OWNER.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn tls_enter_exit_multithreaded_contention_is_safe() {
        let _shim_test_guard = SHIM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let handles: std::vec::Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    for _ in 0..200 {
                        unsafe {
                            let g1 = kanso_shims_tls_enter();
                            let g2 = kanso_shims_tls_enter();
                            assert!(SHIM_DEPTH.load(Ordering::Relaxed) >= 2);
                            kanso_shims_tls_exit(g2);
                            kanso_shims_tls_exit(g1);
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(SHIM_OWNER.load(Ordering::Acquire), 0);
        assert_eq!(SHIM_DEPTH.load(Ordering::Relaxed), 0);
    }

    use kanso_svc::thread_tags::{Who, THREADVARS_MAGIC};

    const MAIN_HANDLE: u32 = 0x81ff;
    /// The host main thread's words: magic and handle, `Thread*`, `_reent*`, thread pointer.
    const HOST: [u64; 4] =
        [((MAIN_HANDLE as u64) << 32) | THREADVARS_MAGIC as u64, 0x0924_0e70, 0x0923_f000, 0x0a00_0000];
    /// What a game thread has at `TLS + 0x1E0`: no magic, the SDK's own pointer in the last word.
    const GAME_WORDS: [u64; 4] = [0x11, 0x22, 0x33, 0x13d8_a400];
    /// The words of a thread the host runtime created.
    const NATIVE_WORDS: [u64; 4] =
        [(0x0055_01e4u64 << 32) | THREADVARS_MAGIC as u64, 0x0930_1000, 0x0930_2000, 0x0930_3000];
    const MAIN_KEY: usize = 0x50_de52_7000;
    const GAME_KEY: usize = 0x1c_341d_ec00;
    const NATIVE_KEY: usize = 0x23_89d6_9200;
    const GAME_HANDLE: u32 = 0x0049_81ec;
    const GAME_TID: u64 = 41;

    /// A TLS area of its own, with `words` at `+0x1E0`.
    fn tls_with(words: [u64; 4]) -> [u64; 64] {
        let mut tls = [0xAAAA_AAAA_AAAA_AAAAu64; 64];
        tls[0x1E0 / 8..].copy_from_slice(&words);
        tls
    }

    fn tail_of(tls: &mut [u64; 64]) -> *mut u64 {
        unsafe { tls.as_mut_ptr().add(0x1E0 / 8) }
    }

    /// Tags with a main thread and one game thread.
    fn test_tags() -> ThreadTags {
        let tags = ThreadTags::new();
        tags.set_main_key(MAIN_KEY);
        tags.thread_created(GAME_HANDLE, Some(GAME_TID));
        tags
    }

    #[test]
    fn swap_gives_a_game_thread_its_own_handle_and_the_exit_restores_its_words() {
        let tags = test_tags();
        let mut tls = tls_with(GAME_WORDS);
        let tail = tail_of(&mut tls);
        unsafe {
            let (saved, swap) = swap_tail_at(tail, GAME_KEY, &tags, &HOST, || Some(GAME_TID));
            assert_eq!(swap.who, Who::Game { handle: GAME_HANDLE });
            assert_eq!(saved, GAME_WORDS);
            let bytes = tls.as_ptr().cast::<u8>();
            // What the host runtime reads: magic at +0x1E0, the lock owner tag at +0x1E4.
            assert_eq!(bytes.add(0x1E0).cast::<u32>().read(), THREADVARS_MAGIC);
            assert_eq!(bytes.add(0x1E4).cast::<u32>().read(), GAME_HANDLE);
            assert_eq!(tls[0x1E8 / 8..], HOST[1..]);
            // The exit writes the saved words back.
            write_tail_at(tail, &saved);
        }
        assert_eq!(tls[0x1E0 / 8..], GAME_WORDS);
        assert!(tls[..0x1E0 / 8].iter().all(|&w| w == 0xAAAA_AAAA_AAAA_AAAA));
    }

    #[test]
    fn the_game_starts_without_host_words_and_gets_them_only_in_host_code() {
        let tags = test_tags();
        let mut tls = tls_with(GAME_START_TAIL);
        let tail = tail_of(&mut tls);
        // Wonder's pthread_self follows +0x1E0 when it is not 0: the game must start with 0 there.
        assert_eq!(tls[0x1E0 / 8], 0);
        unsafe {
            let (saved, swap) = swap_tail_at(tail, MAIN_KEY, &tags, &HOST, || None);
            assert_eq!(swap.who, Who::Main);
            assert_eq!(tls[0x1E0 / 8..], HOST);
            write_tail_at(tail, &saved);
        }
        assert_eq!(tls[0x1E0 / 8..], GAME_START_TAIL);
    }

    #[test]
    fn swap_writes_nothing_for_a_thread_of_the_host_runtime() {
        let tags = test_tags();
        let mut tls = tls_with(NATIVE_WORDS);
        let tail = tail_of(&mut tls);
        unsafe {
            let (saved, swap) = swap_tail_at(tail, NATIVE_KEY, &tags, &HOST, || Some(900));
            assert_eq!(swap.who, Who::NativeHost);
            assert_eq!(swap.plan, TailPlan::Keep);
            // The guard gets the words that stay, so the exit writes the same words.
            assert_eq!(saved, NATIVE_WORDS);
            assert_eq!(tls[0x1E0 / 8..], NATIVE_WORDS);
            write_tail_at(tail, &saved);
        }
        assert_eq!(tls[0x1E0 / 8..], NATIVE_WORDS);
    }

    #[test]
    fn swap_gives_the_main_thread_the_full_host_words() {
        let tags = test_tags();
        // The game's SDK has its own value at +0x1F8 on the main thread; the other words are the host's.
        let mut on_main = HOST;
        on_main[3] = 0x13d8_a400;
        let mut tls = tls_with(on_main);
        let tail = tail_of(&mut tls);
        unsafe {
            let (saved, swap) = swap_tail_at(tail, MAIN_KEY, &tags, &HOST, || None);
            assert_eq!(swap.who, Who::Main);
            assert_eq!(saved, on_main);
            assert_eq!(tls[0x1E0 / 8..], HOST);
            write_tail_at(tail, &saved);
        }
        assert_eq!(tls[0x1E0 / 8..], on_main);
    }

    #[test]
    fn swap_gives_an_unknown_thread_the_host_words() {
        let tags = test_tags();
        let mut tls = tls_with(GAME_WORDS);
        let tail = tail_of(&mut tls);
        unsafe {
            let (saved, swap) = swap_tail_at(tail, GAME_KEY, &tags, &HOST, || Some(900));
            assert_eq!(swap.who, Who::Unknown);
            assert_eq!(saved, GAME_WORDS);
        }
        assert_eq!(tls[0x1E0 / 8..], HOST);
        assert_eq!(tags.stats().unknown_entries, 1);
    }

    #[test]
    fn swap_in_tag_main_mode_writes_the_host_words_for_every_thread() {
        let tags = test_tags();
        tags.set_tag_main_mode(true);
        for (key, words) in [(GAME_KEY, GAME_WORDS), (NATIVE_KEY, NATIVE_WORDS), (MAIN_KEY, GAME_WORDS)] {
            let mut tls = tls_with(words);
            let tail = tail_of(&mut tls);
            unsafe {
                let (saved, _) = swap_tail_at(tail, key, &tags, &HOST, || panic!("this mode asks the kernel nothing"));
                assert_eq!(saved, words);
                assert_eq!(tls[0x1E0 / 8..], HOST);
                write_tail_at(tail, &saved);
            }
            assert_eq!(tls[0x1E0 / 8..], words);
        }
    }

    #[test]
    fn force_restore_keeps_correct_words_and_gives_a_game_thread_its_own_tag() {
        let tags = test_tags();
        let own = kanso_svc::thread_tags::tail_with_handle(&HOST, GAME_HANDLE);
        let forced = |words: [u64; 4], key: usize, owns_lock: bool, tid: Option<u64>| {
            let mut tls = tls_with(words);
            unsafe { force_tail_at(tail_of(&mut tls), key, owns_lock, &tags, &HOST, || tid) };
            let mut out = [0u64; 4];
            out.copy_from_slice(&tls[0x1E0 / 8..]);
            out
        };
        // A game thread on its own TLS (no lock): the host words with its own handle.
        assert_eq!(forced(GAME_WORDS, GAME_KEY, false, Some(GAME_TID)), own);
        // A game thread inside host code: its words stay.
        assert_eq!(forced(own, GAME_KEY, true, Some(GAME_TID)), own);
        // A thread of the host runtime: its own words stay.
        assert_eq!(forced(NATIVE_WORDS, NATIVE_KEY, false, Some(900)), NATIVE_WORDS);
        // The main thread and an unknown thread: the host main thread's words.
        assert_eq!(forced(GAME_WORDS, MAIN_KEY, false, None), HOST);
        assert_eq!(forced(GAME_WORDS, NATIVE_KEY, false, Some(900)), HOST);
        tags.set_tag_main_mode(true);
        assert_eq!(forced(NATIVE_WORDS, NATIVE_KEY, false, Some(900)), HOST);
    }

    /// The kernel for the test below: the calling thread is game thread 0x7701.
    fn fake_kernel(handle: u32) -> Option<u64> {
        const CUR: u32 = crate::ffi_switch::CUR_THREAD_HANDLE;
        match handle {
            0x0077_0101 | CUR => Some(0x7701_0000_0001),
            _ => None,
        }
    }

    #[test]
    fn enter_and_exit_give_a_registered_game_thread_its_own_tag() {
        let _shim_test_guard = SHIM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        const HANDLE: u32 = 0x0077_0101;
        let me = shim_thread_tag();
        // A thread that ended can have had this thread's tag as the main thread's key.
        if thread_tags::TAGS.is_main(me) {
            thread_tags::TAGS.set_main_key(0);
        }
        thread_tags::set_host_thread_id_of(Some(fake_kernel));
        thread_tags::on_thread_created(HANDLE);
        unsafe {
            let tag_at_1e4 = || arm_get_tls().add(0x1E4).cast::<u32>().read_volatile();
            let g1 = kanso_shims_tls_enter();
            let before = g1.saved_tail;
            assert_eq!(tag_at_1e4(), HANDLE);
            // An entry from inside host code changes nothing.
            let g2 = kanso_shims_tls_enter();
            assert_eq!(tag_at_1e4(), HANDLE);
            kanso_shims_tls_exit(g2);
            assert_eq!(tag_at_1e4(), HANDLE);
            kanso_shims_tls_exit(g1);

            // The comparison mode: the main thread's tag again. The entry finds the words the exit wrote back.
            thread_tags::TAGS.set_tag_main_mode(true);
            let g3 = kanso_shims_tls_enter();
            assert_eq!(g3.saved_tail, before);
            assert_eq!(tag_at_1e4(), kanso_svc::thread_tags::tail_handle(&host_main_tail()));
            kanso_shims_tls_exit(g3);
            thread_tags::TAGS.set_tag_main_mode(false);

            // The game closes the handle: the thread is not in the registry any more.
            thread_tags::on_handle_closed(HANDLE);
            let g4 = kanso_shims_tls_enter();
            assert_eq!(g4.saved_tail, before);
            assert_ne!(tag_at_1e4(), HANDLE);
            kanso_shims_tls_exit(g4);
        }
        thread_tags::set_host_thread_id_of(None);
    }
}
