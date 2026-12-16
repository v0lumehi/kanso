//! Per-title record of shader-pack gaps and pipeline compile cost, written to
//! `sdmc:/kanso/<tid>/shader_gaps.txt`, plus the snapshot entry points that also save the Vulkan
//! pipeline cache.
//!
//! Locks: the `note_*` functions are lock-free and do not allocate; they run on the draw path
//! (WORK_LOCK + SHIM held) and at program setup (SHIM held). `note_stage_missing` takes the
//! NVN_TABLES lock for the program lookup only (no allocation, no log while held): it runs for a
//! dropped draw, and for a draw whose geometry stage comes from another program than its vertex
//! stage and is missing. `snapshot*` takes the SHIM lock without waiting (a thread that is stuck
//! while holding it must not also stop the heartbeat), allocates and does file I/O under SHIM
//! only, never under a table lock. The SHIM lock stays held for the whole cache save (read the
//! blob from the driver, hash it, write it): libc needs the lock, so the write cannot move out.

use alloc::format;
use alloc::vec::Vec;
use core::ffi::{c_char, c_void};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use kanso_vk::pipe_gaps::{
    bump_saturating, commit_new_file, format_gaps, CommitFs, CommitName, GapEvent, GapTable, PipeTotals,
};

use crate::ffi_switch::{
    arm_get_system_tick, arm_get_system_tick_freq, close, fsync, open, rename, svcSleepThread, unlink, write, O_CREAT,
    O_TRUNC, O_WRONLY,
};
use crate::ovk_nvn::{ovk_find_program, OVK_VK};
use crate::ovk_types::OunceProgram;
use crate::shims::core::{
    ensure_dir_tree, kanso_shims_tls_enter, kanso_shims_tls_exit, kanso_shims_tls_try_enter, log_rust_locked,
};
use crate::vk_ffi::VK_NULL_HANDLE;

/// Missing shader keys of this run.
pub(crate) static GAPS: GapTable = GapTable::new();
/// Pipeline creation totals of this run.
pub(crate) static TOTALS: PipeTotals = PipeTotals::new();
/// Tick of the last created pipeline (0: none yet).
pub(crate) static LAST_CREATE_TICK: AtomicU64 = AtomicU64::new(0);
static GAPS_WRITTEN_GEN: AtomicU32 = AtomicU32::new(0);
static TOTALS_WRITTEN: AtomicU32 = AtomicU32::new(0);
static GAPS_WRITES: AtomicU32 = AtomicU32::new(0);

/// A pack lookup failed for `key` (program setup).
pub(crate) fn note_lookup_miss(key: [u8; 8]) {
    GAPS.note(key, None, GapEvent::LookupMiss);
}

/// A pipeline was created; `t0` is the tick before the create call. Returns the compile time in us.
pub(crate) fn note_compile(compute: bool, t0: u64) -> u64 {
    let now = arm_get_system_tick();
    let f = arm_get_system_tick_freq().max(1);
    let us = now.saturating_sub(t0).saturating_mul(1_000_000) / f;
    TOTALS.note_compile(compute, us);
    LAST_CREATE_TICK.store(now.max(1), Ordering::Relaxed);
    us
}

/// Creating a pipeline failed (the draw or dispatch is dropped).
pub(crate) fn note_pipe_failed(compute: bool) {
    let c = if compute { &TOTALS.compute_pipe_failed } else { &TOTALS.gfx_pipe_failed };
    bump_saturating(c);
}

/// A draw was dropped because no render pass could be made active.
pub(crate) fn note_rp_drop() {
    bump_saturating(&TOTALS.rp_failed_drops);
}

/// A draw or dispatch needed `stage` from program `prog_u64` and the program had no usable
/// shader for it. Every unresolved key of the program is charged with `ev`; with none, the
/// per-stage `no_stage_drops` counter is (for `Dropped`).
///
/// # Safety
/// Caller holds the SHIM lock (draw path). Takes NVN_TABLES briefly through `ovk_find_program`.
pub(crate) unsafe fn note_stage_missing(prog_u64: u64, stage: u8, ev: GapEvent) {
    let prog = if prog_u64 != 0 { ovk_find_program(prog_u64 as usize as *const c_void) } else { core::ptr::null_mut() };
    note_unresolved_in(prog, stage, ev);
    if ev == GapEvent::Dropped {
        log_drop_reason(prog_u64, prog, stage);
    }
}

/// How many dropped draws or dispatches the log names with their reason.
const DROP_LOG_MAX: u32 = 12;
static DROPS_LOGGED: AtomicU32 = AtomicU32::new(0);

/// Why a draw that needed `stage` found no shader for it. `prog` is the program found for the key `prog_u64`.
pub(crate) fn drop_reason(prog_u64: u64, prog: Option<&OunceProgram>, stage: u8) -> &'static str {
    let Some(p) = prog else {
        return if prog_u64 == 0 { "no program bound" } else { "program not known to Kanso" };
    };
    let cnt = (p.stage_count as usize).min(6);
    match p.stage_types[..cnt].iter().position(|&t| t == stage) {
        None => "the program has no such stage",
        Some(i) if p.shaders[i].is_null() && p.hashes[i] == [0u8; 8] => "the stage has no shader and no pack key",
        Some(i) if p.shaders[i].is_null() => "the stage's shader is not in the pack",
        Some(_) => "the stage's shader module was not made",
    }
}

/// Logs the reason of the first [`DROP_LOG_MAX`] dropped draws or dispatches: `shader_gaps.txt` counts drops
/// that no pack key explains (`no_stage_drops`) without saying why. Ori and the Will of the Wisps dropped 27132
/// draws that way and showed one colour (run 2026-12-10-ori0).
///
/// # Safety
/// `prog` is null or points to a live program entry. Caller holds the SHIM lock.
unsafe fn log_drop_reason(prog_u64: u64, prog: *const OunceProgram, stage: u8) {
    if DROPS_LOGGED.fetch_add(1, Ordering::Relaxed) >= DROP_LOG_MAX {
        return;
    }
    let p = prog.as_ref();
    let (cnt, types) = p.map_or((0, [0u8; 6]), |p| (p.stage_count, p.stage_types));
    // The object's first words: Kanso's mark (see `copied_program_key`), zeros or the game's own data.
    let head = if prog_u64 != 0 { core::ptr::read_unaligned(prog_u64 as usize as *const [u64; 2]) } else { [0; 2] };
    log_rust_locked(format_args!(
        "[ouncevk] draw dropped: stage {} of program 0x{:x}: {} (stages={} types={:?} head=[0x{:x} 0x{:x}])",
        stage,
        prog_u64,
        drop_reason(prog_u64, p, stage),
        cnt,
        types,
        head[0],
        head[1]
    ));
}

/// Like [`note_stage_missing`] for a program the caller already looked up (no lock taken).
///
/// # Safety
/// `prog` is null or points to a live program entry.
pub(crate) unsafe fn note_unresolved_in(prog: *const OunceProgram, stage: u8, ev: GapEvent) {
    let mut charged = false;
    if !prog.is_null() {
        let p = &*prog;
        let cnt = (p.stage_count as usize).min(6);
        for s in 0..cnt {
            let sh = p.shaders[s];
            let unresolved = sh.is_null() || (*sh).module == VK_NULL_HANDLE;
            if unresolved && p.hashes[s] != [0u8; 8] {
                GAPS.note(p.hashes[s], Some(stage), ev);
                charged = true;
            }
        }
    }
    if !charged && ev == GapEvent::Dropped {
        if let Some(c) = TOTALS.no_stage_drops.get(stage as usize) {
            bump_saturating(c);
        }
    }
}

/// Builds `sdmc:/kanso/<tid>/<name>` from the title id stored at init. `None` before init.
fn title_path(name: &str) -> Option<alloc::string::String> {
    let (tid, n) = {
        let vk = OVK_VK.lock();
        (vk.tid_hex, vk.tid_hex_len)
    };
    let t = core::str::from_utf8(&tid[..n.min(tid.len())]).ok()?;
    if t.is_empty() {
        return None;
    }
    Some(format!("sdmc:/kanso/{}/{}", t, name))
}

/// The three names of one file replace as C strings, and the two libc calls on them.
struct CommitPaths {
    new_z: Vec<u8>,
    tmp_z: Vec<u8>,
    dst_z: Vec<u8>,
}

impl CommitPaths {
    fn new(path: &str) -> Self {
        let name = |suffix: &[u8]| {
            let mut v = Vec::with_capacity(path.len() + suffix.len() + 1);
            v.extend_from_slice(path.as_bytes());
            v.extend_from_slice(suffix);
            v.push(0);
            v
        };
        Self { new_z: name(b".new"), tmp_z: name(b".tmp"), dst_z: name(b"") }
    }

    fn ptr(&self, name: CommitName) -> *const c_char {
        match name {
            CommitName::New => self.new_z.as_ptr() as *const c_char,
            CommitName::Tmp => self.tmp_z.as_ptr() as *const c_char,
            CommitName::Dst => self.dst_z.as_ptr() as *const c_char,
        }
    }
}

/// Only made by [`write_file_atomic_locked`], whose caller holds the SHIM lock.
impl CommitFs for CommitPaths {
    fn rename(&mut self, from: CommitName, to: CommitName) -> bool {
        unsafe { rename(self.ptr(from), self.ptr(to)) == 0 }
    }
    fn remove(&mut self, name: CommitName) -> bool {
        unsafe { unlink(self.ptr(name)) == 0 }
    }
}

/// Writes `bytes` to `path` so that a kill at any step leaves a complete file for the loader. The
/// bytes go to `<path>.new` (write, fsync, close); only that name can hold a partial file and
/// nothing reads it. `kanso_vk::pipe_gaps::commit_new_file` then makes it `path`: the FS layer's
/// rename does not replace an existing file (Horizon FS), so the complete file becomes
/// `<path>.tmp`, the old `path` is removed and `<path>.tmp` renamed. A kill between the last two
/// steps leaves the complete `<path>.tmp`, which the loader reads when `path` is missing.
///
/// # Safety
/// Caller holds the SHIM lock.
pub(crate) unsafe fn write_file_atomic_locked(path: &str, bytes: &[u8]) -> bool {
    let mut names = CommitPaths::new(path);
    if let Some(slash) = path.rfind('/') {
        ensure_dir_tree(&path.as_bytes()[..slash]);
    }
    let new_p = names.ptr(CommitName::New);
    let fd = open(new_p, O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
    if fd < 0 {
        return false;
    }
    let mut off = 0usize;
    while off < bytes.len() {
        let w = write(fd, bytes[off..].as_ptr() as *const c_void, bytes.len() - off);
        if w <= 0 {
            break;
        }
        off += w as usize;
    }
    let _ = fsync(fd);
    let _ = close(fd);
    if off != bytes.len() {
        let _ = unlink(new_p);
        return false;
    }
    commit_new_file(&mut names)
}

unsafe fn with_shim_timed<R>(max_ticks: &mut u64, f: impl FnOnce() -> R) -> R {
    let guard = kanso_shims_tls_enter();
    let t0 = arm_get_system_tick();
    let res = f();
    let dt = arm_get_system_tick().saturating_sub(t0);
    if dt > *max_ticks {
        *max_ticks = dt;
    }
    kanso_shims_tls_exit(guard);
    res
}

/// Acquires `SHIM_LOCK` politely without contending with an active render thread, polling
/// `try_enter` up to 25 times (2 ms sleep each) before falling back to blocking `enter`.
/// Returns `None` immediately if `should_stop()` becomes true before the lock is taken.
unsafe fn with_shim_polite<R>(
    max_ticks: &mut u64,
    should_stop: &impl Fn() -> bool,
    f: impl FnOnce() -> R,
) -> Option<R> {
    let mut guard = None;
    for _ in 0..25 {
        if should_stop() {
            return None;
        }
        if let Some(g) = kanso_shims_tls_try_enter() {
            guard = Some(g);
            break;
        }
        svcSleepThread(2_000_000);
    }
    if should_stop() {
        if let Some(g) = guard {
            kanso_shims_tls_exit(g);
        }
        return None;
    }
    let guard = guard.unwrap_or_else(|| kanso_shims_tls_enter());
    let t0 = arm_get_system_tick();
    let res = f();
    let dt = arm_get_system_tick().saturating_sub(t0);
    if dt > *max_ticks {
        *max_ticks = dt;
    }
    kanso_shims_tls_exit(guard);
    Some(res)
}

/// Writes `bytes` to `path` atomically, acquiring `SHIM_LOCK` politely only around the open, each
/// 32 KiB write chunk (with a 10 ms yield between chunks), `fsync`, and close/commit steps. Aborts
/// early if `should_stop()` returns true. Returns `(ok, max_lock_ms)`.
///
/// # Safety
/// Caller MUST NOT hold `SHIM_LOCK` or any table lock.
pub(crate) unsafe fn write_file_atomic_chunked(
    path: &str,
    bytes: &[u8],
    should_stop: impl Fn() -> bool,
) -> (bool, u64) {
    const CHUNK_BYTES: usize = 32 * 1024;
    const CHUNK_SLEEP_NS: i64 = 10_000_000;
    let freq = arm_get_system_tick_freq().max(1);
    let mut names = CommitPaths::new(path);
    let mut max_ticks = 0u64;
    let max_ms = |ticks: u64| ticks.saturating_mul(1000) / freq;

    let Some(fd) = with_shim_polite(&mut max_ticks, &should_stop, || {
        if let Some(slash) = path.rfind('/') {
            ensure_dir_tree(&path.as_bytes()[..slash]);
        }
        open(names.ptr(CommitName::New), O_WRONLY | O_CREAT | O_TRUNC, 0o644u32)
    }) else {
        return (false, max_ms(max_ticks));
    };
    if fd < 0 {
        return (false, max_ms(max_ticks));
    }

    let mut off = 0usize;
    while off < bytes.len() {
        if should_stop() {
            break;
        }
        let end = (off + CHUNK_BYTES).min(bytes.len());
        let Some(w) = with_shim_polite(&mut max_ticks, &should_stop, || {
            write(fd, bytes[off..end].as_ptr() as *const c_void, end - off)
        }) else {
            break;
        };
        if w <= 0 {
            break;
        }
        off += w as usize;
        if off < bytes.len() && !should_stop() {
            svcSleepThread(CHUNK_SLEEP_NS);
        }
    }

    let cleanup_new = |ticks: &mut u64, paths: &CommitPaths| {
        with_shim_timed(ticks, || {
            let _ = close(fd);
            let _ = unlink(paths.ptr(CommitName::New));
        });
    };

    if off != bytes.len() {
        cleanup_new(&mut max_ticks, &names);
        return (false, max_ms(max_ticks));
    }

    if with_shim_polite(&mut max_ticks, &should_stop, || {
        let _ = fsync(fd);
    })
    .is_none()
    {
        cleanup_new(&mut max_ticks, &names);
        return (false, max_ms(max_ticks));
    }

    if should_stop() {
        cleanup_new(&mut max_ticks, &names);
        return (false, max_ms(max_ticks));
    }
    svcSleepThread(CHUNK_SLEEP_NS);

    let Some(ok) = with_shim_polite(&mut max_ticks, &should_stop, || {
        let _ = close(fd);
        commit_new_file(&mut names)
    }) else {
        cleanup_new(&mut max_ticks, &names);
        return (false, max_ms(max_ticks));
    };
    (ok, max_ms(max_ticks))
}

/// Writes `shader_gaps.txt` if anything changed since the last write.
///
/// # Safety
/// Caller holds the SHIM lock and no table lock.
pub(crate) unsafe fn write_gaps_locked() -> bool {
    let gen = GAPS.generation();
    let t = TOTALS.snapshot();
    let tot_sig = t
        .gfx_created
        .wrapping_add(t.compute_created)
        .wrapping_add(t.gfx_pipe_failed)
        .wrapping_add(t.compute_pipe_failed)
        .wrapping_add(t.rp_failed_drops)
        .wrapping_add(t.cache_saves)
        .wrapping_add(t.no_stage_drops.iter().fold(0u32, |a, &b| a.wrapping_add(b)));
    if GAPS_WRITES.load(Ordering::Relaxed) > 0
        && gen == GAPS_WRITTEN_GEN.load(Ordering::Relaxed)
        && tot_sig == TOTALS_WRITTEN.load(Ordering::Relaxed)
    {
        return true;
    }
    if gen == 0 && tot_sig == 0 {
        return true;
    }
    let Some(path) = title_path("shader_gaps.txt") else {
        return false;
    };
    let text = format_gaps(&GAPS.collect(), &t, GAPS.overflow());
    let ok = write_file_atomic_locked(&path, text.as_bytes());
    if ok {
        GAPS_WRITTEN_GEN.store(gen, Ordering::Relaxed);
        TOTALS_WRITTEN.store(tot_sig, Ordering::Relaxed);
        if GAPS_WRITES.fetch_add(1, Ordering::Relaxed) == 0 {
            log_rust_locked(format_args!("[ouncevk] wrote {}", path));
        }
    }
    ok
}

/// What a snapshot did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotResult {
    /// Another thread held the SHIM lock; nothing was written. Try again later.
    Busy,
    /// Gaps file and (if new pipelines existed) the pipeline cache were written or were current.
    Done,
    /// A write failed (SD error or title not initialised yet).
    Failed,
}

/// Periodic safe-point snapshot (heartbeat thread): writes `shader_gaps.txt` when a counter
/// changed, and saves the Vulkan pipeline cache when the same gate as on the present path is open
/// (`kanso_vk::pipe_gaps::SaveGate`), so a title that compiles a pipeline now and then does not
/// get its whole cache written at the rate of the caller. Never waits for the SHIM lock.
///
/// # Safety
/// Must not be called while the calling thread holds a table lock. May be called with or without
/// the SHIM lock held by the calling thread (re-entrant).
pub unsafe fn snapshot() -> SnapshotResult {
    snapshot_with(false)
}

/// Last snapshot before a run ends (test mode): like [`snapshot`], but the pipeline cache is saved
/// whenever a pipeline was created since the last save. Allow up to 100 ms of backoff for a
/// busy SHIM lock. It does wait for the table locks (OVK_VK,
/// the toast lock): a thread that is stuck while it holds one of them without SHIM stops the
/// caller too, so the test mode must write its result before it calls this.
///
/// # Safety
/// As [`snapshot`].
pub unsafe fn snapshot_final() -> SnapshotResult {
    retry_final(
        || snapshot_with(true),
        || {
            crate::ffi_switch::svcSleepThread(5_000_000);
        },
    )
}

fn retry_final(mut save: impl FnMut() -> SnapshotResult, mut pause: impl FnMut()) -> SnapshotResult {
    // A transient busy lock at the final frame should not lose all pipelines
    // compiled since the last periodic save. Never repeat a failed SD write.
    for _ in 0..20 {
        match save() {
            SnapshotResult::Busy => pause(),
            result => return result,
        }
    }
    save()
}

unsafe fn snapshot_with(force: bool) -> SnapshotResult {
    if !force {
        crate::ovk_vk::init::maybe_save_pipeline_cache(crate::ovk_vk::present::present_count());
    } else {
        crate::ovk_vk::init::mark_pipe_cache_stopping();
        for _ in 0..300 {
            if !crate::ovk_vk::init::pipe_cache_bg_in_flight() {
                break;
            }
            svcSleepThread(10_000_000);
        }
    }
    let Some(guard) = kanso_shims_tls_try_enter() else {
        return SnapshotResult::Busy;
    };
    let cache_ok = if force { crate::ovk_vk::init::save_pipeline_cache_if_dirty_locked(true) } else { true };
    let gaps_ok = write_gaps_locked();
    kanso_shims_tls_exit(guard);
    if cache_ok && gaps_ok {
        SnapshotResult::Done
    } else {
        SnapshotResult::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_snapshot_retries_contention_but_not_a_failed_write() {
        use SnapshotResult::*;
        let mut attempts = [Busy, Busy, Done].into_iter();
        let mut sleeps = 0;
        assert!(matches!(retry_final(|| attempts.next().unwrap(), || sleeps += 1), Done));
        assert_eq!(sleeps, 2);
        assert!(matches!(retry_final(|| Failed, || panic!("retry on SD error")), Failed));
        let mut sleeps = 0;
        assert!(matches!(retry_final(|| Busy, || sleeps += 1), Busy));
        assert!(sleeps > 0 && sleeps <= 20);
    }

    #[test]
    fn a_dropped_draw_names_its_reason() {
        assert_eq!(drop_reason(0, None, 0), "no program bound");
        assert_eq!(drop_reason(0x1234, None, 0), "program not known to Kanso");
        let mut p = OunceProgram { stage_count: 1, ..Default::default() };
        p.stage_types[0] = 1;
        assert_eq!(drop_reason(0x1234, Some(&p), 0), "the program has no such stage");
        p.stage_types[0] = 0;
        assert_eq!(drop_reason(0x1234, Some(&p), 0), "the stage has no shader and no pack key");
        p.hashes[0] = [1; 8];
        assert_eq!(drop_reason(0x1234, Some(&p), 0), "the stage's shader is not in the pack");
    }

    #[test]
    fn unresolved_program_slots_are_charged_to_the_needed_stage() {
        let mut p = OunceProgram::default();
        p.stage_count = 2;
        p.hashes[0] = [0xE1, 0, 0, 0, 0, 0, 0, 0x01];
        p.hashes[1] = [0xE1, 0, 0, 0, 0, 0, 0, 0x02];
        unsafe { note_unresolved_in(&p, 1, GapEvent::Dropped) };
        let mine: alloc::vec::Vec<_> = GAPS.collect().into_iter().filter(|e| e.key[0] == 0xE1).collect();
        assert_eq!(mine.len(), 2);
        assert!(mine.iter().all(|e| e.drops == 1 && e.stage_mask == 1 << 1));

        let before = TOTALS.no_stage_drops[5].load(Ordering::Relaxed);
        unsafe { note_unresolved_in(core::ptr::null(), 5, GapEvent::Dropped) };
        assert!(TOTALS.no_stage_drops[5].load(Ordering::Relaxed) > before);
    }
}
