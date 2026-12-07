//! Per-title record of what the shader pack lacks and what pipeline compiles cost.
//!
//! The loader notes shader keys that the pack does not have and draws that were dropped because of
//! them. Noting is lock-free and does not allocate, so it can run on the draw path. A snapshot at a
//! safe point (not on the draw path) turns the record into `shader_gaps.txt`: one key per line,
//! sorted by key, so the Mac side can diff two runs and feed the keys to the pack builder.
//!
//! The module also holds the pure checks of the Vulkan pipeline cache blob: the header test done
//! before the blob goes to the driver, and the gate that decides when the blob is saved again.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Number of distinct missing keys the table holds. More keys only raise `overflow`.
pub const GAP_SLOTS: usize = 512;

/// Stage index used by the loader: 0 vertex, 1 fragment, 2 geometry, 5 compute.
pub const STAGE_VERTEX: u8 = 0;
/// Fragment stage index.
pub const STAGE_FRAGMENT: u8 = 1;
/// Geometry stage index.
pub const STAGE_GEOMETRY: u8 = 2;
/// Compute stage index.
pub const STAGE_COMPUTE: u8 = 5;
/// Highest stage index plus one that the stage mask and the per-stage counters know.
pub const STAGE_COUNT: usize = 6;

/// A compile shorter than this is counted as a probable pipeline cache hit (heuristic: the driver
/// does not say whether it compiled or loaded the pipeline from the cache).
pub const FAST_COMPILE_US: u64 = 2_000;

const SLOT_EMPTY: u32 = 0;
const SLOT_CLAIMING: u32 = 1;
const SLOT_READY: u32 = 2;

/// Adds one to an event counter and stops at `u32::MAX`: a key that is dropped thousands of times
/// per frame must not wrap to a small number in a long run. Lock-free, does not allocate.
pub fn bump_saturating(c: &AtomicU32) {
    let mut v = c.load(Ordering::Relaxed);
    while v != u32::MAX {
        match c.compare_exchange_weak(v, v + 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(seen) => v = seen,
        }
    }
}

/// One slot of the lock-free key table.
pub struct GapSlot {
    state: AtomicU32,
    key: AtomicU64,
    stage_mask: AtomicU32,
    lookups: AtomicU32,
    drops: AtomicU32,
    degraded: AtomicU32,
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_SLOT: GapSlot = GapSlot {
    state: AtomicU32::new(SLOT_EMPTY),
    key: AtomicU64::new(0),
    stage_mask: AtomicU32::new(0),
    lookups: AtomicU32::new(0),
    drops: AtomicU32::new(0),
    degraded: AtomicU32::new(0),
};

/// What a note adds to a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapEvent {
    /// The pack lookup for the key failed (program setup, once per lookup).
    LookupMiss,
    /// A draw or dispatch was dropped: the key belongs to a program that lacked the stage.
    Dropped,
    /// A draw ran without the stage (for example without its geometry shader).
    Degraded,
}

/// One missing key, as collected for the gaps file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GapEntry {
    /// Shader key as the pack uses it (8 bytes, printed as 16 hex digits).
    pub key: [u8; 8],
    /// Bit `s` set: a draw needed stage `s` while this key was unresolved.
    pub stage_mask: u32,
    /// Failed pack lookups.
    pub lookups: u32,
    /// Dropped draws or dispatches.
    pub drops: u32,
    /// Draws that ran without the stage.
    pub degraded: u32,
}

/// Lock-free table of missing keys. Two threads that claim a new key at the same time can create
/// two slots for it; `collect` merges them.
pub struct GapTable {
    slots: [GapSlot; GAP_SLOTS],
    overflow: AtomicU32,
    generation: AtomicU32,
}

impl Default for GapTable {
    fn default() -> Self {
        Self::new()
    }
}

impl GapTable {
    /// Empty table, usable as a `static`.
    pub const fn new() -> Self {
        Self {
            slots: [EMPTY_SLOT; GAP_SLOTS],
            overflow: AtomicU32::new(0),
            generation: AtomicU32::new(0),
        }
    }

    /// Records one event for `key`. Does not allocate and does not block.
    pub fn note(&self, key: [u8; 8], stage: Option<u8>, ev: GapEvent) {
        let Some(slot) = self.find_or_claim(key) else {
            bump_saturating(&self.overflow);
            self.generation.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if let Some(s) = stage {
            if (s as usize) < STAGE_COUNT {
                slot.stage_mask.fetch_or(1u32 << s, Ordering::Relaxed);
            }
        }
        let ctr = match ev {
            GapEvent::LookupMiss => &slot.lookups,
            GapEvent::Dropped => &slot.drops,
            GapEvent::Degraded => &slot.degraded,
        };
        bump_saturating(ctr);
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Changes whenever a note was recorded; lets a snapshot skip an unchanged file.
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Notes that could not get a slot because the table was full.
    pub fn overflow(&self) -> u32 {
        self.overflow.load(Ordering::Relaxed)
    }

    fn find_or_claim(&self, key: [u8; 8]) -> Option<&GapSlot> {
        let k = u64::from_be_bytes(key);
        let start = (k ^ (k >> 29) ^ (k >> 47)).wrapping_mul(0x9E37_79B9_7F4A_7C15) as usize;
        for i in 0..GAP_SLOTS {
            let slot = &self.slots[(start.wrapping_add(i)) % GAP_SLOTS];
            match slot.state.load(Ordering::Acquire) {
                SLOT_READY => {
                    if slot.key.load(Ordering::Relaxed) == k {
                        return Some(slot);
                    }
                }
                SLOT_EMPTY => {
                    if slot
                        .state
                        .compare_exchange(
                            SLOT_EMPTY,
                            SLOT_CLAIMING,
                            Ordering::Acquire,
                            Ordering::Relaxed,
                        )
                        .is_ok()
                    {
                        slot.key.store(k, Ordering::Relaxed);
                        slot.state.store(SLOT_READY, Ordering::Release);
                        return Some(slot);
                    }
                    // Lost the race: the winner may be claiming the same key; a duplicate slot is
                    // merged by `collect`, so keep probing instead of waiting.
                }
                _ => {}
            }
        }
        None
    }

    /// All recorded keys, duplicates merged, sorted by key. Allocates: call at a safe point.
    pub fn collect(&self) -> Vec<GapEntry> {
        let mut out: Vec<GapEntry> = Vec::new();
        for slot in self.slots.iter() {
            if slot.state.load(Ordering::Acquire) != SLOT_READY {
                continue;
            }
            out.push(GapEntry {
                key: slot.key.load(Ordering::Relaxed).to_be_bytes(),
                stage_mask: slot.stage_mask.load(Ordering::Relaxed),
                lookups: slot.lookups.load(Ordering::Relaxed),
                drops: slot.drops.load(Ordering::Relaxed),
                degraded: slot.degraded.load(Ordering::Relaxed),
            });
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        let mut merged: Vec<GapEntry> = Vec::with_capacity(out.len());
        for e in out {
            match merged.last_mut() {
                Some(last) if last.key == e.key => {
                    last.stage_mask |= e.stage_mask;
                    last.lookups = last.lookups.saturating_add(e.lookups);
                    last.drops = last.drops.saturating_add(e.drops);
                    last.degraded = last.degraded.saturating_add(e.degraded);
                }
                _ => merged.push(e),
            }
        }
        merged
    }
}

/// Lock-free totals of pipeline creation and of drops that no key explains.
pub struct PipeTotals {
    pub gfx_created: AtomicU32,
    pub compute_created: AtomicU32,
    pub fast_compiles: AtomicU32,
    pub compile_us_total: AtomicU64,
    pub slowest_us: AtomicU64,
    pub gfx_pipe_failed: AtomicU32,
    pub compute_pipe_failed: AtomicU32,
    pub rp_failed_drops: AtomicU32,
    /// Draws dropped because the bound program has no shader for the stage at all (index = stage).
    pub no_stage_drops: [AtomicU32; STAGE_COUNT],
    pub cache_saves: AtomicU32,
}

#[allow(clippy::declare_interior_mutable_const)]
const ZERO32: AtomicU32 = AtomicU32::new(0);

impl Default for PipeTotals {
    fn default() -> Self {
        Self::new()
    }
}

impl PipeTotals {
    /// All counters zero, usable as a `static`.
    pub const fn new() -> Self {
        Self {
            gfx_created: AtomicU32::new(0),
            compute_created: AtomicU32::new(0),
            fast_compiles: AtomicU32::new(0),
            compile_us_total: AtomicU64::new(0),
            slowest_us: AtomicU64::new(0),
            gfx_pipe_failed: AtomicU32::new(0),
            compute_pipe_failed: AtomicU32::new(0),
            rp_failed_drops: AtomicU32::new(0),
            no_stage_drops: [ZERO32; STAGE_COUNT],
            cache_saves: AtomicU32::new(0),
        }
    }

    /// Counts one created pipeline that took `us` microseconds.
    pub fn note_compile(&self, compute: bool, us: u64) {
        if compute {
            self.compute_created.fetch_add(1, Ordering::Relaxed);
        } else {
            self.gfx_created.fetch_add(1, Ordering::Relaxed);
        }
        if us < FAST_COMPILE_US {
            self.fast_compiles.fetch_add(1, Ordering::Relaxed);
        }
        self.compile_us_total.fetch_add(us, Ordering::Relaxed);
        self.slowest_us.fetch_max(us, Ordering::Relaxed);
    }

    /// Plain copy of the counters.
    pub fn snapshot(&self) -> PipeTotalsSnapshot {
        let mut no_stage = [0u32; STAGE_COUNT];
        for (d, s) in no_stage.iter_mut().zip(self.no_stage_drops.iter()) {
            *d = s.load(Ordering::Relaxed);
        }
        PipeTotalsSnapshot {
            gfx_created: self.gfx_created.load(Ordering::Relaxed),
            compute_created: self.compute_created.load(Ordering::Relaxed),
            fast_compiles: self.fast_compiles.load(Ordering::Relaxed),
            compile_us_total: self.compile_us_total.load(Ordering::Relaxed),
            slowest_us: self.slowest_us.load(Ordering::Relaxed),
            gfx_pipe_failed: self.gfx_pipe_failed.load(Ordering::Relaxed),
            compute_pipe_failed: self.compute_pipe_failed.load(Ordering::Relaxed),
            rp_failed_drops: self.rp_failed_drops.load(Ordering::Relaxed),
            no_stage_drops: no_stage,
            cache_saves: self.cache_saves.load(Ordering::Relaxed),
        }
    }
}

/// Plain copy of [`PipeTotals`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipeTotalsSnapshot {
    pub gfx_created: u32,
    pub compute_created: u32,
    pub fast_compiles: u32,
    pub compile_us_total: u64,
    pub slowest_us: u64,
    pub gfx_pipe_failed: u32,
    pub compute_pipe_failed: u32,
    pub rp_failed_drops: u32,
    pub no_stage_drops: [u32; STAGE_COUNT],
    pub cache_saves: u32,
}

fn stage_letters(mask: u32, out: &mut String) {
    const NAMES: [(u8, char); 4] = [
        (STAGE_VERTEX, 'v'),
        (STAGE_FRAGMENT, 'f'),
        (STAGE_GEOMETRY, 'g'),
        (STAGE_COMPUTE, 'c'),
    ];
    let mut any = false;
    for (s, c) in NAMES {
        if mask & (1u32 << s) != 0 {
            out.push(c);
            any = true;
        }
    }
    if !any {
        out.push('-');
    }
}

/// Text of `shader_gaps.txt`. Lines starting with `#` are totals; every other line is
/// `<16 hex key> stages=<v|f|g|c|-> lookups=<n> drops=<n> degraded=<n>`, sorted by key. Stages
/// lists the stages a draw needed while the key was unresolved (`-`: only the lookup failed).
pub fn format_gaps(entries: &[GapEntry], t: &PipeTotalsSnapshot, overflow: u32) -> String {
    let mut s = String::with_capacity(256 + entries.len() * 72);
    let _ = writeln!(s, "# kanso shader_gaps v1");
    let _ = writeln!(
        s,
        "# pipes gfx={} compute={} fast={} compile_ms={} slowest_ms={} cache_saves={}",
        t.gfx_created,
        t.compute_created,
        t.fast_compiles,
        t.compile_us_total / 1000,
        t.slowest_us / 1000,
        t.cache_saves
    );
    let _ = writeln!(
        s,
        "# fails gfx_pipe={} compute_pipe={} rp_drops={} no_stage_drops v={} f={} g={} c={} overflow={}",
        t.gfx_pipe_failed,
        t.compute_pipe_failed,
        t.rp_failed_drops,
        t.no_stage_drops[STAGE_VERTEX as usize],
        t.no_stage_drops[STAGE_FRAGMENT as usize],
        t.no_stage_drops[STAGE_GEOMETRY as usize],
        t.no_stage_drops[STAGE_COMPUTE as usize],
        overflow
    );
    for e in entries {
        for b in e.key {
            let _ = write!(s, "{:02x}", b);
        }
        s.push_str(" stages=");
        stage_letters(e.stage_mask, &mut s);
        let _ = writeln!(
            s,
            " lookups={} drops={} degraded={}",
            e.lookups, e.drops, e.degraded
        );
    }
    s
}

/// Size of the version-one Vulkan pipeline cache header.
pub const VK_CACHE_HEADER_LEN: usize = 32;

/// Result of [`check_cache_blob`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheBlobCheck {
    /// Header matches this device and driver build.
    Ok,
    /// Shorter than the header.
    TooShort,
    /// `headerSize` field is not 32 or larger than the blob.
    BadHeaderSize,
    /// `headerVersion` is not 1.
    BadVersion,
    /// Vendor or device id differ.
    OtherDevice,
    /// `pipelineCacheUUID` differs: written by another driver build, the driver would ignore it.
    OtherDriverBuild,
}

fn le32(b: &[u8], off: usize) -> u32 {
    let mut w = [0u8; 4];
    if let Some(src) = b.get(off..off + 4) {
        w.copy_from_slice(src);
    }
    u32::from_le_bytes(w)
}

/// Checks the header of a saved pipeline cache blob against the device. `vendor == 0` means the
/// device properties are unknown: then only the layout of the header is checked. The format has
/// no length field, so a cut-off blob passes: the writer must make sure that no partial file gets
/// a name the loader reads ([`commit_new_file`]).
pub fn check_cache_blob(blob: &[u8], vendor: u32, device: u32, uuid: &[u8; 16]) -> CacheBlobCheck {
    if blob.len() < VK_CACHE_HEADER_LEN {
        return CacheBlobCheck::TooShort;
    }
    let hsz = le32(blob, 0) as usize;
    if hsz != VK_CACHE_HEADER_LEN || hsz > blob.len() {
        return CacheBlobCheck::BadHeaderSize;
    }
    if le32(blob, 4) != 1 {
        return CacheBlobCheck::BadVersion;
    }
    if vendor == 0 {
        return CacheBlobCheck::Ok;
    }
    if le32(blob, 8) != vendor || le32(blob, 12) != device {
        return CacheBlobCheck::OtherDevice;
    }
    if blob.get(16..32) != Some(&uuid[..]) {
        return CacheBlobCheck::OtherDriverBuild;
    }
    CacheBlobCheck::Ok
}

/// The three names of one file replace, see [`commit_new_file`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitName {
    /// `<path>.new`: the file that is written. The only name that can hold a partial file.
    New,
    /// `<path>.tmp`: a complete file on its way to `Dst`. The loader reads it when `Dst` is missing.
    Tmp,
    /// `<path>`.
    Dst,
}

/// The file operations [`commit_new_file`] needs. Both return true when they did the change.
pub trait CommitFs {
    /// Renames `from` to `to`. May fail when `to` exists (Horizon FS does not replace a file).
    fn rename(&mut self, from: CommitName, to: CommitName) -> bool;
    /// Removes `name`.
    fn remove(&mut self, name: CommitName) -> bool;
}

/// Makes the complete, synced file `New` the file `Dst` on a file system whose rename does not
/// replace an existing file. A kill between any two steps leaves a complete file at `Dst` or at
/// `Tmp` (when one was there before), and never a partial one: `Tmp` only ever gets its content by
/// a rename of a complete `New`. When both exist, `Tmp` is the newer one.
pub fn commit_new_file(fs: &mut impl CommitFs) -> bool {
    use CommitName::{Dst, New, Tmp};
    // No file at `Dst` yet (first save, or the last save was ended before its last rename).
    if fs.rename(New, Dst) {
        let _ = fs.remove(Tmp);
        return true;
    }
    if !fs.rename(New, Tmp) {
        // A `Tmp` of an ended save is in the way; `Dst` exists, so `Tmp` is not the only copy.
        let _ = fs.remove(Tmp);
        if !fs.rename(New, Tmp) {
            let _ = fs.remove(New);
            return false;
        }
    }
    let _ = fs.remove(Dst);
    fs.rename(Tmp, Dst)
}

/// When to write the pipeline cache again. All times are in the same tick unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveGate {
    /// Save once no pipeline was created for this long (the burst is over).
    pub quiet: u64,
    /// While new pipelines exist, save at the latest this long after the last save.
    pub max_wait: u64,
    /// Save once this many pipelines are new, but not sooner than `min_gap` after the last save.
    pub burst: u32,
    /// Shortest time between two saves.
    pub min_gap: u64,
}

impl SaveGate {
    /// Gate for a tick frequency in Hz: quiet 2 s, max wait 10 s, burst 64 new, min gap 2 s.
    pub const fn for_freq(freq: u64) -> Self {
        Self {
            quiet: freq * 2,
            max_wait: freq * 10,
            burst: 64,
            min_gap: freq * 2,
        }
    }

    /// True when the blob should be written now. `last_save == 0` means never saved (then the time
    /// since tick 0 counts as the time since the last save).
    pub fn should_save(
        &self,
        created: u32,
        saved: u32,
        now: u64,
        last_create: u64,
        last_save: u64,
    ) -> bool {
        let new = created.wrapping_sub(saved);
        if new == 0 || new > (u32::MAX / 2) {
            return false;
        }
        let since_save = now.saturating_sub(last_save);
        if last_save != 0 && since_save < self.min_gap {
            return false;
        }
        now.saturating_sub(last_create) >= self.quiet
            || since_save >= self.max_wait
            || new >= self.burst
    }

    /// After `fails` failed saves in a row (SD card full or gone): true when the next try is due.
    /// Each failure adds `max_wait`, up to six times, so that a save that cannot work does not
    /// read and write the whole blob again every `min_gap`.
    pub fn retry_due(&self, fails: u32, now: u64, last_try: u64) -> bool {
        let wait = self.max_wait.saturating_mul(u64::from(fails.min(6)));
        fails == 0 || now.saturating_sub(last_try) >= wait
    }
}
