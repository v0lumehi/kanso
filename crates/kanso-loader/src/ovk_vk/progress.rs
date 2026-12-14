//! Where the replay of a command batch is, readable without a lock.
//!
//! The replay of one `nvnQueueSubmitCommands` holds the shim lock from its first command to its last. While it
//! holds the lock, no other thread can write a normal log line. These counters are plain atomics: the replay thread
//! writes them, and the heartbeat thread (`bootwd`) prints them past the lock. So a batch that takes seconds shows
//! which command it is at, how far it is, and what the time went into.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq};

/// What the replay thread waits for or works on. `Commands` is everything that has no entry of its own.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Phase {
    Idle = 0,
    Commands = 1,
    /// A flush in the middle of a batch: submit, then wait for the GPU.
    SyncWait = 2,
    GraphicsPipeline = 3,
    ComputePipeline = 4,
    ShaderModule = 5,
}

const PHASES: usize = 6;
const PHASE_NAMES: [&str; PHASES] = ["idle", "cmds", "sync", "gfxpipe", "comppipe", "shader"];

static PHASE: AtomicU32 = AtomicU32::new(0);
static PHASE_SINCE: AtomicU64 = AtomicU64::new(0);
static PHASE_TICKS: [AtomicU64; PHASES] = [const { AtomicU64::new(0) }; PHASES];
static PHASE_COUNT: [AtomicU32; PHASES] = [const { AtomicU32::new(0) }; PHASES];

static BATCH: AtomicU32 = AtomicU32::new(0);
static IN_BATCH: AtomicBool = AtomicBool::new(false);
static BATCH_SINCE: AtomicU64 = AtomicU64::new(0);
static BUF_TOTAL: AtomicU32 = AtomicU32::new(0);
static BUF_AT: AtomicU32 = AtomicU32::new(0);
static CMD_TOTAL: AtomicU32 = AtomicU32::new(0);
static CMD_DONE: AtomicU32 = AtomicU32::new(0);
static CMD_NAME: AtomicU64 = AtomicU64::new(0);
static DRAWS: AtomicU32 = AtomicU32::new(0);
static UPLOAD_BYTES: AtomicU64 = AtomicU64::new(0);
static LONGEST_BATCH_TICKS: AtomicU64 = AtomicU64::new(0);
static PROGRAMS: AtomicU32 = AtomicU32::new(0);
static TEXTURES: AtomicU32 = AtomicU32::new(0);

/// A `&'static str` in one word: the length in the top 16 bits, the address below (user addresses are under 2^48).
fn pack(name: &'static str) -> u64 {
    ((name.len().min(0xFFFF) as u64) << 48) | (name.as_ptr() as u64 & 0xFFFF_FFFF_FFFF)
}

fn unpack(word: u64) -> &'static str {
    let (len, addr) = ((word >> 48) as usize, (word & 0xFFFF_FFFF_FFFF) as usize);
    if addr == 0 {
        return "-";
    }
    // SAFETY: only `pack` writes the word, from a `&'static str`.
    unsafe { core::str::from_utf8_unchecked(core::slice::from_raw_parts(addr as *const u8, len)) }
}

fn switch_phase(to: u32) -> u32 {
    let now = arm_get_system_tick();
    let from = PHASE.swap(to, Ordering::Relaxed);
    let since = PHASE_SINCE.swap(now, Ordering::Relaxed);
    if let Some(slot) = PHASE_TICKS.get(from as usize) {
        slot.fetch_add(now.saturating_sub(since), Ordering::Relaxed);
    }
    from
}

/// Restores the phase that was active before [`enter`].
pub struct PhaseGuard(u32);

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        switch_phase(self.0);
    }
}

/// Marks `phase` until the guard drops. It counts and takes the time also outside a batch (a shader module is
/// built when the game sets a program's shaders, not in a replay).
pub fn enter(phase: Phase) -> PhaseGuard {
    PHASE_COUNT[phase as usize].fetch_add(1, Ordering::Relaxed);
    PhaseGuard(switch_phase(phase as u32))
}

/// A batch (one submit) of `buffers` command buffers starts.
pub fn batch_begin(buffers: usize) {
    BUF_TOTAL.store(buffers.min(u32::MAX as usize) as u32, Ordering::Relaxed);
    BUF_AT.store(0, Ordering::Relaxed);
    CMD_TOTAL.store(0, Ordering::Relaxed);
    CMD_DONE.store(0, Ordering::Relaxed);
    DRAWS.store(0, Ordering::Relaxed);
    BATCH_SINCE.store(arm_get_system_tick(), Ordering::Relaxed);
    BATCH.fetch_add(1, Ordering::Relaxed);
    IN_BATCH.store(true, Ordering::Relaxed);
    switch_phase(Phase::Commands as u32);
}

/// The replay starts the next command buffer of the batch, with `commands` commands.
pub fn buffer(commands: usize) {
    BUF_AT.fetch_add(1, Ordering::Relaxed);
    CMD_TOTAL.fetch_add(commands.min(u32::MAX as usize) as u32, Ordering::Relaxed);
}

/// The replay starts the command `name`; `draws` is the batch's draw count so far.
#[inline]
pub fn command(name: &'static str, draws: u32) {
    CMD_NAME.store(pack(name), Ordering::Relaxed);
    DRAWS.store(draws, Ordering::Relaxed);
}

/// Account for all chunks of a coalesced update in the original command count.
#[inline]
pub fn commands_done(count: usize) {
    CMD_DONE.fetch_add(count as u32, Ordering::Relaxed);
}

/// Set the completed command count directly without an atomic read-modify-write.
#[inline]
pub fn set_commands_done(done: u32) {
    CMD_DONE.store(done, Ordering::Relaxed);
}

/// The batch is done. Returns its duration in milliseconds.
pub fn batch_end() -> u64 {
    IN_BATCH.store(false, Ordering::Relaxed);
    switch_phase(Phase::Idle as u32);
    let ticks = arm_get_system_tick().saturating_sub(BATCH_SINCE.load(Ordering::Relaxed));
    LONGEST_BATCH_TICKS.fetch_max(ticks, Ordering::Relaxed);
    ticks_to_ms(ticks)
}

/// Bytes copied into the upload buffer.
#[inline]
pub fn uploaded(bytes: usize) {
    UPLOAD_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
    crate::ovk_vk::upload_stats::STATS.add(bytes as u64);
}

/// Account for `count` uploads accumulated for a single source and key in one batch update.
#[inline]
pub fn uploaded_batch(
    source: crate::ovk_vk::upload_stats::Source,
    key: u64,
    alloc_bytes: u64,
    copied_bytes: u64,
    count: u32,
) {
    UPLOAD_BYTES.fetch_add(alloc_bytes, Ordering::Relaxed);
    crate::ovk_vk::upload_stats::STATS.record_batch(source, key, alloc_bytes, copied_bytes, count);
}

/// The size of the program table, seen at a lookup.
#[inline]
pub fn programs(entries: usize) {
    PROGRAMS.store(entries as u32, Ordering::Relaxed);
}

/// The size of the texture table, seen at a lookup.
#[inline]
pub fn textures(entries: usize) {
    TEXTURES.store(entries as u32, Ordering::Relaxed);
}

/// MiB the loader's Rust code holds on the host heap (0 in host tests).
fn rust_heap_mib() -> i64 {
    #[cfg(all(not(test), target_os = "none"))]
    {
        crate::switch_rt::RUST_HEAP_BYTES.load(Ordering::Relaxed) >> 20
    }
    #[cfg(not(all(not(test), target_os = "none")))]
    {
        0
    }
}

/// Writes the `[mem]` line after an `[upload]` line: the process's memory in use, to see whether memory grows before
/// a crash (upload_stats). Only kernel calls, no allocator lock: the heartbeat thread writes it too.
pub fn log_memory(sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
    let mut used = 0u64;
    let mut total = 0u64;
    // SAFETY: svcGetInfo writes one u64 through the pointer; the handle is the current process.
    unsafe {
        let _ = crate::ffi_switch::svcGetInfo(
            &mut used,
            crate::ffi_switch::INFO_TYPE_USED_MEMORY_SIZE,
            crate::ffi_switch::CUR_PROCESS_HANDLE,
            0,
        );
        let _ = crate::ffi_switch::svcGetInfo(
            &mut total,
            crate::ffi_switch::INFO_TYPE_TOTAL_MEMORY_SIZE,
            crate::ffi_switch::CUR_PROCESS_HANDLE,
            0,
        );
    }
    // SAFETY: reads the allocator's counters.
    let (heap_free, heap_total) =
        unsafe { (crate::ffi_switch::heapGetFreeSize(), crate::ffi_switch::heapGetTotalSize()) };
    let (reads, bytes, ticks, failed) = crate::ovk_vk::pack_file::read_stats();
    let ms = ticks * 1000 / crate::ffi_switch::arm_get_system_tick_freq().max(1);
    let (rec_cnt, rec_bytes, rec_ev) = crate::ovk_nvn::cmdbuf::recorded_mem_stats();
    let rust_mib = rust_heap_mib();
    let pool_mib = crate::ovk_vk::core::POOL_VK_BYTES.load(Ordering::Relaxed) >> 20;
    let gblk_mib = crate::shims::game_heap_used_bytes() >> 20;
    let rec_made = crate::ovk_nvn::cmdbuf::RECORDED_MADE.load(Ordering::Relaxed);
    let rec_freed = crate::ovk_nvn::cmdbuf::RECORDED_FREED.load(Ordering::Relaxed);
    let rec_fin = crate::ovk_nvn::cmdbuf::RECORDED_FINALIZED.load(Ordering::Relaxed);
    sink(format_args!(
        "[mem] used={} of {} MiB; loader heap free={} of {} MiB; shader code reads={} ({} KiB, {} ms, failed {}); rec={}({}MiB,ev={}); rust={}MiB pool={}MiB gblk={}MiB rec_ops={}/{}/{}",
        used >> 20,
        total >> 20,
        heap_free >> 20,
        heap_total >> 20,
        reads,
        bytes >> 10,
        ms,
        failed,
        rec_cnt,
        rec_bytes >> 20,
        rec_ev,
        rust_mib,
        pool_mib,
        gblk_mib,
        rec_made,
        rec_freed,
        rec_fin
    ));
}

/// Milliseconds since boot.
pub fn now_ms() -> u64 {
    ticks_to_ms(arm_get_system_tick())
}

fn ticks_to_ms(ticks: u64) -> u64 {
    let freq = arm_get_system_tick_freq().max(1);
    ticks.saturating_mul(1000) / freq
}

/// One reading of the counters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub batch: u32,
    /// `None` when no batch is running.
    pub running_ms: Option<u64>,
    pub phase: &'static str,
    pub cmd_name: &'static str,
    /// The command buffer the replay is in (from 1) and how many the batch has.
    pub buf_at: u32,
    pub buf_total: u32,
    /// Commands done, and the commands of the buffers the replay has reached so far.
    pub cmd_done: u32,
    pub cmd_total: u32,
    pub draws: u32,
    /// Total time per phase in milliseconds and how often it was entered, in the order of [`Phase`] without `Idle`.
    pub phase_ms: [u64; PHASES - 1],
    pub phase_count: [u32; PHASES - 1],
    pub upload_kib: u64,
    pub longest_batch_ms: u64,
    /// Entries in the program and the texture table.
    pub programs: u32,
    pub textures: u32,
}

pub fn snapshot() -> Snapshot {
    let now = arm_get_system_tick();
    let phase = PHASE.load(Ordering::Relaxed) as usize;
    let since = PHASE_SINCE.load(Ordering::Relaxed);
    let mut phase_ms = [0u64; PHASES - 1];
    let mut phase_count = [0u32; PHASES - 1];
    for i in 1..PHASES {
        let mut ticks = PHASE_TICKS[i].load(Ordering::Relaxed);
        if i == phase {
            ticks += now.saturating_sub(since);
        }
        phase_ms[i - 1] = ticks_to_ms(ticks);
        phase_count[i - 1] = PHASE_COUNT[i].load(Ordering::Relaxed);
    }
    let running = IN_BATCH.load(Ordering::Relaxed);
    Snapshot {
        batch: BATCH.load(Ordering::Relaxed),
        running_ms: running.then(|| ticks_to_ms(now.saturating_sub(BATCH_SINCE.load(Ordering::Relaxed)))),
        phase: PHASE_NAMES.get(phase).copied().unwrap_or("?"),
        cmd_name: unpack(CMD_NAME.load(Ordering::Relaxed)),
        buf_at: BUF_AT.load(Ordering::Relaxed),
        buf_total: BUF_TOTAL.load(Ordering::Relaxed),
        cmd_done: CMD_DONE.load(Ordering::Relaxed),
        cmd_total: CMD_TOTAL.load(Ordering::Relaxed),
        draws: DRAWS.load(Ordering::Relaxed),
        phase_ms,
        phase_count,
        upload_kib: UPLOAD_BYTES.load(Ordering::Relaxed) >> 10,
        longest_batch_ms: ticks_to_ms(LONGEST_BATCH_TICKS.load(Ordering::Relaxed)),
        programs: PROGRAMS.load(Ordering::Relaxed),
        textures: TEXTURES.load(Ordering::Relaxed),
    }
}

impl core::fmt::Display for Snapshot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.running_ms {
            Some(ms) => write!(
                f,
                "batch #{} running {}ms in {}: buf {}/{} cmd {}/{} {} draws={}",
                self.batch,
                ms,
                self.phase,
                self.buf_at,
                self.buf_total,
                self.cmd_done,
                self.cmd_total,
                self.cmd_name,
                self.draws
            )?,
            None if self.phase == PHASE_NAMES[0] => write!(f, "batch #{} done", self.batch)?,
            None => write!(f, "batch #{} done, now in {}", self.batch, self.phase)?,
        }
        write!(f, " | total ms(n):")?;
        for (i, name) in PHASE_NAMES.iter().skip(1).enumerate() {
            write!(f, " {}={}({})", name, self.phase_ms[i], self.phase_count[i])?;
        }
        write!(
            f,
            " upload={}KiB longest={}ms progs={} texs={}",
            self.upload_kib, self.longest_batch_ms, self.programs, self.textures
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_survives_the_one_word_form() {
        for name in ["DrawElementsIndirect", "UpdateUbo", ""] {
            assert_eq!(unpack(pack(name)), name);
        }
        assert_eq!(unpack(0), "-");
    }

    #[test]
    fn a_batch_shows_its_command_and_its_phase_and_ends_idle() {
        batch_begin(2);
        buffer(3);
        command("BindProgram", 0);
        commands_done(1);
        command("DrawElements", 1);
        let s = snapshot();
        assert!(s.running_ms.is_some());
        assert_eq!((s.buf_at, s.buf_total), (1, 2));
        assert_eq!((s.phase, s.cmd_name, s.cmd_done, s.cmd_total, s.draws), ("cmds", "DrawElements", 1, 3, 1));
        {
            let _wait = enter(Phase::SyncWait);
            assert_eq!(snapshot().phase, "sync");
        }
        assert_eq!(snapshot().phase, "cmds");
        assert!(snapshot().phase_count[Phase::SyncWait as usize - 1] >= 1);
        batch_end();
        {
            // A shader module built between two batches is not a running batch.
            let _module = enter(Phase::ShaderModule);
            let s = snapshot();
            assert_eq!((s.running_ms, s.phase), (None, "shader"));
            assert!(format!("{s}").contains("done, now in shader"));
        }
        let s = snapshot();
        assert_eq!((s.running_ms, s.phase), (None, "idle"));
        let line = format!("{s}");
        assert!(line.contains("done") && line.contains("sync="), "{line}");
    }
}
