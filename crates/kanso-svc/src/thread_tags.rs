//! Which kernel thread handle a thread carries as its lock owner tag while it runs host code.
//!
//! The host runtime takes the owner tag of its locks from the thread variables at the end of the thread's TLS
//! area (`+0x1E4`). The kernel reads that tag as a thread handle: a thread that waits for a lock is put on the
//! wait list of the thread the tag names, and only that thread can wake it. A game thread that enters host code
//! gets the host main thread's thread variables, so it must get its own handle in them, or a waiter is put on the
//! wrong thread and never wakes.
//!
//! The parts, all made of atomics and usable from a `static`:
//! - [`ThreadRegistry`]: kernel thread id -> thread handle, for the threads the game created.
//! - [`TagCache`]: thread key -> handle, so that entering host code needs no system call most of the time.
//! - [`plan_tail`]: which four words go to `TLS + 0x1E0` for a thread.
//! - [`ThreadTags`]: the three together, with the counters that say what happened.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// The first word of the host runtime's thread variables (`TLS + 0x1E0`).
pub const THREADVARS_MAGIC: u32 = 0x2154_5624;
/// How many game threads the registry can hold at one time.
pub const REGISTRY_SLOTS: usize = 256;
/// How many threads the cache can hold: sets of two places.
pub const CACHE_SLOTS: usize = 128;
const CACHE_SETS: usize = CACHE_SLOTS / 2;

const HANDLE_FREE: u32 = 0;
/// A slot that an insert has taken and not filled yet. No kernel handle has this value.
const HANDLE_RESERVED: u32 = u32::MAX;

/// A thread was not in the registry and had no host thread variables: it got the main thread's tag.
pub const ANOMALY_UNKNOWN: u32 = 1 << 0;
/// A new game thread did not fit into the registry.
pub const ANOMALY_REGISTRY_FULL: u32 = 1 << 1;
/// The kernel did not give a thread id.
pub const ANOMALY_TID_FAILED: u32 = 1 << 2;
/// The game closed a thread handle while that thread ran host code with the handle as its tag.
pub const ANOMALY_CLOSED_ACTIVE: u32 = 1 << 3;

/// `true` for a value that can be a kernel handle: not the mark of a free or of a reserved slot.
const fn is_handle(handle: u32) -> bool {
    handle != HANDLE_FREE && handle != HANDLE_RESERVED
}

struct RegSlot {
    handle: AtomicU32,
    tid: AtomicU64,
}

/// The game's threads: kernel thread id and thread handle of each.
///
/// Every operation is safe from several threads at one time and takes no lock. A reader never sees a handle
/// with the thread id of another entry: an insert writes the thread id while the slot is reserved and makes the
/// handle visible last, and a reader reads the handle again after the thread id.
pub struct ThreadRegistry {
    slots: [RegSlot; REGISTRY_SLOTS],
}

impl ThreadRegistry {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self {
            slots: [const {
                RegSlot {
                    handle: AtomicU32::new(HANDLE_FREE),
                    tid: AtomicU64::new(0),
                }
            }; REGISTRY_SLOTS],
        }
    }

    /// Adds a thread. `false` when the handle is not a handle or no slot is free.
    ///
    /// An entry that has the same handle goes first: the kernel gives a handle value again only after the handle
    /// was closed, so such an entry is of a thread that has no handle any more.
    pub fn insert(&self, handle: u32, tid: u64) -> bool {
        if !is_handle(handle) {
            return false;
        }
        self.remove_handle(handle);
        for slot in &self.slots {
            let claim = slot.handle.compare_exchange(
                HANDLE_FREE,
                HANDLE_RESERVED,
                Ordering::AcqRel,
                Ordering::Relaxed,
            );
            if claim.is_ok() {
                slot.tid.store(tid, Ordering::Release);
                slot.handle.store(handle, Ordering::Release);
                return true;
            }
        }
        false
    }

    /// The handle of the thread with this kernel thread id.
    pub fn handle_of(&self, tid: u64) -> Option<u32> {
        for slot in &self.slots {
            let handle = slot.handle.load(Ordering::Acquire);
            if !is_handle(handle) || slot.tid.load(Ordering::Acquire) != tid {
                continue;
            }
            // The slot can have changed between the two reads. The same handle again means the pair was in
            // the registry when the first read was made.
            if slot.handle.load(Ordering::Acquire) == handle {
                return Some(handle);
            }
        }
        None
    }

    /// Removes the thread with this handle. `true` when there was one.
    pub fn remove_handle(&self, handle: u32) -> bool {
        if !is_handle(handle) {
            return false;
        }
        let mut removed = false;
        for slot in &self.slots {
            if slot.handle.load(Ordering::Acquire) == handle {
                let freed = slot.handle.compare_exchange(
                    handle,
                    HANDLE_FREE,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
                removed |= freed.is_ok();
            }
        }
        removed
    }

    /// How many threads are in the registry now.
    pub fn count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| is_handle(slot.handle.load(Ordering::Acquire)))
            .count()
    }
}

struct CacheSlot {
    key: AtomicUsize,
    /// `epoch << 32 | handle`. Handle 0: the thread is not in the registry.
    val: AtomicU64,
}

/// Thread key -> handle, as the registry gave it at one epoch.
///
/// Only one thread at a time may use the cache: the thread that owns the shim lock. The atomics make a wrong
/// use free of data races, not correct. An entry counts only at the epoch it was written at.
///
/// The key is the address of the thread's TLS area. The kernel puts the pages that hold these areas at random
/// addresses, so two threads can fall into the same set. Each set has two places: two such threads keep both
/// their entries, and the older entry goes only when a third thread comes.
pub struct TagCache {
    slots: [CacheSlot; CACHE_SLOTS],
}

impl TagCache {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self {
            slots: [const {
                CacheSlot {
                    key: AtomicUsize::new(0),
                    val: AtomicU64::new(0),
                }
            }; CACHE_SLOTS],
        }
    }

    /// The set a key falls into. The multiply lets every bit of the key change the result, so keys that are
    /// 0x200 apart (TLS areas in one page) or a number of pages apart do not all get the same set.
    pub const fn set_of(key: usize) -> usize {
        let mixed = (key as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (mixed >> (64 - CACHE_SETS.trailing_zeros())) as usize % CACHE_SETS
    }

    fn set(&self, key: usize) -> Option<(&CacheSlot, &CacheSlot)> {
        let base = Self::set_of(key) * 2;
        Some((self.slots.get(base)?, self.slots.get(base + 1)?))
    }

    /// The handle stored for `key` at `epoch`; `Some(0)` says the thread is not in the registry. `None` when
    /// there is no entry or the entry is from another epoch.
    pub fn lookup(&self, key: usize, epoch: u32) -> Option<u32> {
        if key == 0 {
            return None;
        }
        let (first, second) = self.set(key)?;
        for slot in [first, second] {
            if slot.key.load(Ordering::Acquire) == key {
                let val = slot.val.load(Ordering::Acquire);
                return ((val >> 32) as u32 == epoch).then_some(val as u32);
            }
        }
        None
    }

    /// Stores the handle for `key` at `epoch`.
    pub fn store(&self, key: usize, epoch: u32, handle: u32) {
        if key == 0 {
            return;
        }
        let Some((first, second)) = self.set(key) else {
            return;
        };
        let val = (u64::from(epoch) << 32) | u64::from(handle);
        for slot in [first, second] {
            if slot.key.load(Ordering::Acquire) == key {
                slot.val.store(val, Ordering::Release);
                return;
            }
        }
        // A new key. The first place is free when it is empty or from an older epoch. If it is not, its entry
        // moves to the second place, and the entry that was there goes.
        let first_key = first.key.load(Ordering::Acquire);
        let first_val = first.val.load(Ordering::Acquire);
        if first_key != 0 && (first_val >> 32) as u32 == epoch {
            second.key.store(0, Ordering::Release);
            second.val.store(first_val, Ordering::Release);
            second.key.store(first_key, Ordering::Release);
        }
        first.key.store(0, Ordering::Release);
        first.val.store(val, Ordering::Release);
        first.key.store(key, Ordering::Release);
    }

    /// `true` when an entry of `epoch` holds this handle.
    pub fn holds_handle(&self, handle: u32, epoch: u32) -> bool {
        let want = (u64::from(epoch) << 32) | u64::from(handle);
        self.slots.iter().any(|slot| {
            slot.key.load(Ordering::Acquire) != 0 && slot.val.load(Ordering::Acquire) == want
        })
    }
}

/// What kind of thread enters host code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    /// The host main thread (it is the game's main thread too).
    Main,
    /// A thread the game created, with the handle the game got for it.
    Game { handle: u32 },
    /// A thread the host runtime created: its own thread variables are in place and correct.
    NativeHost,
    /// Not in the registry and no host thread variables.
    Unknown,
}

/// What to do with the four words at `TLS + 0x1E0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailPlan {
    /// Leave them as they are.
    Keep,
    /// Write these words.
    Write([u64; 4]),
}

/// `true` when the words start with the host runtime's thread variables magic.
pub const fn tail_has_magic(tail: &[u64; 4]) -> bool {
    tail[0] as u32 == THREADVARS_MAGIC
}

/// `true` when host code can use the words `t`: on the main thread the SDK keeps the magic but not `+0x1F8`.
pub const fn tail_is_host_ready(t: &[u64; 4], host: &[u64; 4]) -> bool {
    tail_has_magic(t) && (t[1] != host[1] || (t[2] == host[2] && t[3] == host[3]))
}

/// The thread handle in the words (`TLS + 0x1E4`): the lock owner tag.
pub const fn tail_handle(tail: &[u64; 4]) -> u32 {
    (tail[0] >> 32) as u32
}

/// The host main thread's words with another thread's handle as the lock owner tag.
pub const fn tail_with_handle(host_main: &[u64; 4], handle: u32) -> [u64; 4] {
    [
        (host_main[0] & 0xFFFF_FFFF) | ((handle as u64) << 32),
        host_main[1],
        host_main[2],
        host_main[3],
    ]
}

/// What a thread that is not the main thread is. The registry decides first: a thread the game created is a
/// game thread, also when old thread variables of a thread that is gone are in its TLS area. Only for a thread
/// that is not in the registry do the words in its TLS area decide.
pub const fn who_is(registry_handle: Option<u32>, current: &[u64; 4]) -> Who {
    match registry_handle {
        Some(handle) if handle != 0 => Who::Game { handle },
        _ if tail_has_magic(current) => Who::NativeHost,
        _ => Who::Unknown,
    }
}

/// The words a thread gets at `TLS + 0x1E0` while it runs host code.
///
/// - The main thread gets the host main thread's words, all four, always: the game's SDK uses `+0x1F8` on that
///   thread between two calls into host code.
/// - A game thread gets the host main thread's words with its own handle as the lock owner tag.
/// - A thread of the host runtime keeps its own words.
/// - An unknown thread gets the host main thread's words. Its locks then carry the main thread's tag.
pub const fn plan_tail(current: &[u64; 4], host_main: &[u64; 4], who: Who) -> TailPlan {
    match who {
        Who::Main | Who::Unknown => TailPlan::Write(*host_main),
        Who::Game { handle } if handle != 0 => TailPlan::Write(tail_with_handle(host_main, handle)),
        Who::Game { .. } => TailPlan::Write(*host_main),
        // Only words that are thread variables can stay.
        Who::NativeHost if tail_has_magic(current) => TailPlan::Keep,
        Who::NativeHost => TailPlan::Write(*host_main),
    }
}

/// What a thread is and what it gets, from [`ThreadTags::plan_swap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Swap {
    pub who: Who,
    pub plan: TailPlan,
}

/// Numbers that say what the thread tags did so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadTagStats {
    /// `true`: every thread gets the main thread's tag (the behaviour without this module).
    pub tag_main_mode: bool,
    /// Goes up when the registry changes.
    pub epoch: u32,
    /// Game threads in the registry now.
    pub registered: u32,
    /// Game threads created so far.
    pub created: u32,
    /// Entries that had to ask the kernel for the thread id (no cache entry of this epoch).
    pub slow_lookups: u64,
    /// Entries of threads that are not in the registry and have no host thread variables.
    pub unknown_entries: u64,
    /// The key (TLS address) of the first such thread.
    pub first_unknown_key: usize,
    /// New game threads that did not fit into the registry.
    pub registry_full: u32,
    /// Times the kernel gave no thread id.
    pub tid_failures: u32,
    /// Closed thread handles that the cache still held. Usual when a thread ends: no fault by itself.
    pub closed_cached: u32,
    /// Thread handles closed while that thread ran host code with the handle as its tag.
    pub closed_active: u32,
}

/// The registry, the cache and the rules, as one state.
pub struct ThreadTags {
    registry: ThreadRegistry,
    cache: TagCache,
    /// Goes up after each change of the registry. A cache entry of an older epoch is looked up again. A TLS
    /// address gets a new owner only when a thread is created, and each game thread that is created changes
    /// the registry: so no entry outlives the thread it was made for.
    epoch: AtomicU32,
    main_key: AtomicUsize,
    tag_main: AtomicBool,
    /// The handle the thread that runs host code now carries as its tag, when it is a game thread's own.
    active: AtomicU32,
    created: AtomicU32,
    slow_lookups: AtomicU64,
    unknown_entries: AtomicU64,
    first_unknown_key: AtomicUsize,
    registry_full: AtomicU32,
    tid_failures: AtomicU32,
    closed_cached: AtomicU32,
    closed_active: AtomicU32,
    /// `ANOMALY_*` bits of the counters that left zero and were not reported yet.
    pending: AtomicU32,
}

impl ThreadTags {
    pub const fn new() -> Self {
        Self {
            registry: ThreadRegistry::new(),
            cache: TagCache::new(),
            epoch: AtomicU32::new(1),
            main_key: AtomicUsize::new(0),
            tag_main: AtomicBool::new(false),
            active: AtomicU32::new(0),
            created: AtomicU32::new(0),
            slow_lookups: AtomicU64::new(0),
            unknown_entries: AtomicU64::new(0),
            first_unknown_key: AtomicUsize::new(0),
            registry_full: AtomicU32::new(0),
            tid_failures: AtomicU32::new(0),
            closed_cached: AtomicU32::new(0),
            closed_active: AtomicU32::new(0),
            pending: AtomicU32::new(0),
        }
    }

    /// Sets the key of the main thread.
    pub fn set_main_key(&self, key: usize) {
        self.main_key.store(key, Ordering::Release);
    }

    pub fn main_key(&self) -> usize {
        self.main_key.load(Ordering::Acquire)
    }

    /// `true`: every thread gets the main thread's words, as without this module. For a comparison run.
    pub fn set_tag_main_mode(&self, on: bool) {
        self.tag_main.store(on, Ordering::Release);
    }

    /// `true` when `me` is the key of the main thread.
    pub fn is_main(&self, me: usize) -> bool {
        me != 0 && me == self.main_key.load(Ordering::Acquire)
    }

    /// The handle of the game thread with this kernel thread id, when it is in the registry.
    pub fn handle_of(&self, tid: u64) -> Option<u32> {
        self.registry.handle_of(tid)
    }

    /// How many threads the game created so far.
    pub fn created(&self) -> u32 {
        self.created.load(Ordering::Relaxed)
    }

    fn count_anomaly(&self, counter: &AtomicU32, bit: u32) {
        if counter.fetch_add(1, Ordering::AcqRel) == 0 {
            self.pending.fetch_or(bit, Ordering::AcqRel);
        }
    }

    /// The game created a thread. `tid` is its kernel thread id, `None` when the kernel gave none.
    ///
    /// Safe from any thread, without a lock. The registry changes first and the epoch second: a reader that
    /// sees the new epoch sees the new registry.
    pub fn thread_created(&self, handle: u32, tid: Option<u64>) {
        self.created.fetch_add(1, Ordering::Relaxed);
        match tid {
            Some(tid) => {
                if !self.registry.insert(handle, tid) {
                    self.count_anomaly(&self.registry_full, ANOMALY_REGISTRY_FULL);
                }
            }
            None => self.count_anomaly(&self.tid_failures, ANOMALY_TID_FAILED),
        }
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    /// The game closes a handle. `true` when it was the handle of a game thread in the registry.
    ///
    /// The thread, if it still runs, is an unknown thread from then on: the closed handle names no thread any
    /// more, and a tag the kernel cannot resolve ends the wait of another thread with an error.
    pub fn handle_closed(&self, handle: u32) -> bool {
        if !self.registry.remove_handle(handle) {
            return false;
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        if self.cache.holds_handle(handle, epoch) {
            self.closed_cached.fetch_add(1, Ordering::Relaxed);
        }
        if self.active.load(Ordering::Acquire) == handle {
            self.count_anomaly(&self.closed_active, ANOMALY_CLOSED_ACTIVE);
        }
        self.epoch.fetch_add(1, Ordering::AcqRel);
        true
    }

    fn fallback(&self, me: usize, current: &[u64; 4]) -> Who {
        let who = who_is(None, current);
        if who == Who::Unknown && self.unknown_entries.fetch_add(1, Ordering::Relaxed) == 0 {
            self.first_unknown_key.store(me, Ordering::Release);
            self.pending.fetch_or(ANOMALY_UNKNOWN, Ordering::AcqRel);
        }
        who
    }

    /// What the thread with key `me` is. `cur_tid` asks the kernel for the caller's thread id; it is called
    /// only when the cache has no answer.
    ///
    /// The caller must own the shim lock (the cache has one user at a time).
    pub fn resolve(
        &self,
        me: usize,
        current: &[u64; 4],
        cur_tid: impl FnOnce() -> Option<u64>,
    ) -> Who {
        if self.is_main(me) {
            return Who::Main;
        }
        // The epoch is read before the registry: an entry stored with this epoch is never newer than the
        // registry state it was made from.
        let epoch = self.epoch.load(Ordering::Acquire);
        match self.cache.lookup(me, epoch) {
            Some(0) => return self.fallback(me, current),
            // A game thread has no host thread variables in its TLS area when it enters. If the magic is
            // there, a thread of the host runtime can have got the TLS area of a game thread that ended (the
            // host creates its threads without a change of the registry): ask the kernel again.
            Some(handle) if !tail_has_magic(current) => return Who::Game { handle },
            _ => {}
        }
        self.slow_lookups.fetch_add(1, Ordering::Relaxed);
        let registered = match cur_tid() {
            Some(tid) => self.registry.handle_of(tid),
            None => {
                self.count_anomaly(&self.tid_failures, ANOMALY_TID_FAILED);
                None
            }
        };
        self.cache.store(me, epoch, registered.unwrap_or(0));
        match registered {
            Some(handle) => Who::Game { handle },
            None => self.fallback(me, current),
        }
    }

    /// What the thread with key `me` gets at `TLS + 0x1E0` when it enters host code for the first time (not
    /// from inside host code). `current` are the words that are there now, `host_main` the host main thread's.
    ///
    /// The caller must own the shim lock.
    pub fn plan_swap(
        &self,
        me: usize,
        current: &[u64; 4],
        host_main: &[u64; 4],
        cur_tid: impl FnOnce() -> Option<u64>,
    ) -> Swap {
        if self.tag_main.load(Ordering::Acquire) {
            let who = match self.is_main(me) {
                true => Who::Main,
                false => Who::Unknown,
            };
            let plan = TailPlan::Write(*host_main);
            return Swap { who, plan };
        }
        let who = self.resolve(me, current, cur_tid);
        let active = match who {
            Who::Game { handle } => handle,
            _ => 0,
        };
        self.active.store(active, Ordering::Release);
        let plan = plan_tail(current, host_main, who);
        Swap { who, plan }
    }

    /// The thread that ran host code left it.
    pub fn shim_left(&self) {
        self.active.store(0, Ordering::Release);
    }

    /// [`ThreadTags::plan_swap`] for a thread on a fatal path, which takes no lock: no cache, no counters.
    ///
    /// `owns_lock`: the caller owns the shim lock, so it entered host code before and has its words. Then the
    /// words stay when they are thread variables: the locks the thread holds carry the tag that is in them, and
    /// the host runtime does not release a lock whose tag is not the caller's. The main thread always gets its
    /// full words back (same tag).
    pub fn plan_forced(
        &self,
        me: usize,
        current: &[u64; 4],
        host_main: &[u64; 4],
        owns_lock: bool,
        cur_tid: impl FnOnce() -> Option<u64>,
    ) -> TailPlan {
        if self.tag_main.load(Ordering::Acquire) || self.is_main(me) {
            return TailPlan::Write(*host_main);
        }
        if owns_lock && tail_has_magic(current) {
            return TailPlan::Keep;
        }
        let registered = cur_tid().and_then(|tid| self.registry.handle_of(tid));
        plan_tail(current, host_main, who_is(registered, current))
    }

    /// `true` when a counter left zero and [`ThreadTags::take_anomalies`] did not report it yet.
    pub fn has_anomalies(&self) -> bool {
        self.pending.load(Ordering::Relaxed) != 0
    }

    /// The `ANOMALY_*` bits not reported yet. Each bit comes one time.
    pub fn take_anomalies(&self) -> u32 {
        self.pending.swap(0, Ordering::AcqRel)
    }

    pub fn stats(&self) -> ThreadTagStats {
        ThreadTagStats {
            tag_main_mode: self.tag_main.load(Ordering::Relaxed),
            epoch: self.epoch.load(Ordering::Relaxed),
            registered: self.registry.count() as u32,
            created: self.created.load(Ordering::Relaxed),
            slow_lookups: self.slow_lookups.load(Ordering::Relaxed),
            unknown_entries: self.unknown_entries.load(Ordering::Relaxed),
            first_unknown_key: self.first_unknown_key.load(Ordering::Relaxed),
            registry_full: self.registry_full.load(Ordering::Relaxed),
            tid_failures: self.tid_failures.load(Ordering::Relaxed),
            closed_cached: self.closed_cached.load(Ordering::Relaxed),
            closed_active: self.closed_active.load(Ordering::Relaxed),
        }
    }
}

impl Default for ThreadTags {
    fn default() -> Self {
        Self::new()
    }
}
