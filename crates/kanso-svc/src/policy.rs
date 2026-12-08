//! SVC classification, core mask clamping, and atomic watchdog counters.
//!
//! Matches `kanso_svc.c` policies without raw hardware SVC execution.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use kanso_abi::RuntimeProfile;

/// Number of entries in the per-SVC counter table (`0x00..0xC0`).
pub const SVC_TABLE_LEN: usize = 0xC0;

/// Default verbose log budget matching `g_svc_verbose_budget = 800`.
pub const DEFAULT_VERBOSE_BUDGET: i32 = 800;

/// The 8 SVC IDs sampled by `kanso_svc_get_watchdog_counts`.
pub const WATCHDOG_SVC_IDS: [u32; 8] = [0x0B, 0x0D, 0x18, 0x19, 0x1C, 0x1D, 0x21, 0x34];

/// Well-known Horizon OS SVC numbers.
pub mod svc_id {
    pub const SET_HEAP_SIZE: u32 = 0x01;
    pub const SET_MEMORY_PERMISSION: u32 = 0x02;
    pub const SET_MEMORY_ATTRIBUTE: u32 = 0x03;
    pub const MAP_MEMORY: u32 = 0x04;
    pub const QUERY_MEMORY: u32 = 0x06;
    pub const EXIT_PROCESS: u32 = 0x07;
    pub const CREATE_THREAD: u32 = 0x08;
    pub const START_THREAD: u32 = 0x09;
    pub const EXIT_THREAD: u32 = 0x0A;
    pub const SLEEP_THREAD: u32 = 0x0B;
    pub const GET_THREAD_PRIORITY: u32 = 0x0C;
    pub const SET_THREAD_PRIORITY: u32 = 0x0D;
    pub const SET_THREAD_CORE_MASK: u32 = 0x0F;
    pub const GET_CURRENT_PROCESSOR_NUMBER: u32 = 0x10;
    pub const SIGNAL_EVENT: u32 = 0x11;
    pub const CLEAR_EVENT: u32 = 0x12;
    pub const MAP_SHARED_MEMORY: u32 = 0x13;
    pub const CREATE_TRANSFER_MEMORY: u32 = 0x15;
    pub const CLOSE_HANDLE: u32 = 0x16;
    pub const RESET_SIGNAL: u32 = 0x17;
    pub const WAIT_SYNCHRONIZATION: u32 = 0x18;
    pub const CANCEL_SYNCHRONIZATION: u32 = 0x19;
    pub const ARBITRATE_LOCK: u32 = 0x1A;
    pub const ARBITRATE_UNLOCK: u32 = 0x1B;
    pub const WAIT_PROCESS_WIDE_KEY_ATOMIC: u32 = 0x1C;
    pub const SIGNAL_PROCESS_WIDE_KEY: u32 = 0x1D;
    pub const GET_SYSTEM_TICK: u32 = 0x1E;
    pub const CONNECT_TO_NAMED_PORT: u32 = 0x1F;
    pub const SEND_SYNC_REQUEST: u32 = 0x21;
    pub const GET_THREAD_ID: u32 = 0x25;
    pub const BREAK: u32 = 0x26;
    pub const OUTPUT_DEBUG_STRING: u32 = 0x27;
    pub const GET_INFO: u32 = 0x29;
    pub const MAP_PHYSICAL_MEMORY: u32 = 0x2C;
    pub const UNMAP_PHYSICAL_MEMORY: u32 = 0x2D;
    pub const SET_THREAD_ACTIVITY: u32 = 0x32;
    pub const GET_THREAD_CONTEXT3: u32 = 0x33;
    pub const WAIT_FOR_ADDRESS: u32 = 0x34;
    pub const SIGNAL_TO_ADDRESS: u32 = 0x35;
    pub const CREATE_EVENT: u32 = 0x45;
}

/// High-level functional category of a Horizon SVC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvcClass {
    Memory,
    Thread,
    Sync,
    Ipc,
    Info,
    Debug,
    Process,
    Other,
}

/// Returns the human-readable name for `svc` matching `svc_name()` in `kanso_svc.c`.
pub const fn svc_name(svc: u32) -> &'static str {
    match svc {
        svc_id::SET_HEAP_SIZE => "SetHeapSize",
        svc_id::SET_MEMORY_PERMISSION => "SetMemoryPermission",
        svc_id::SET_MEMORY_ATTRIBUTE => "SetMemoryAttribute",
        svc_id::MAP_MEMORY => "MapMemory",
        svc_id::QUERY_MEMORY => "QueryMemory",
        svc_id::EXIT_PROCESS => "ExitProcess",
        svc_id::CREATE_THREAD => "CreateThread",
        svc_id::START_THREAD => "StartThread",
        svc_id::EXIT_THREAD => "ExitThread",
        svc_id::SET_THREAD_CORE_MASK => "SetThreadCoreMask",
        svc_id::MAP_SHARED_MEMORY => "MapSharedMemory",
        svc_id::CREATE_TRANSFER_MEMORY => "CreateTransferMemory",
        svc_id::CLOSE_HANDLE => "CloseHandle",
        svc_id::WAIT_SYNCHRONIZATION => "WaitSynchronization",
        svc_id::CONNECT_TO_NAMED_PORT => "ConnectToNamedPort",
        svc_id::SEND_SYNC_REQUEST => "SendSyncRequest",
        svc_id::GET_THREAD_ID => "GetThreadId",
        svc_id::BREAK => "Break",
        svc_id::OUTPUT_DEBUG_STRING => "OutputDebugString",
        svc_id::GET_INFO => "GetInfo",
        svc_id::MAP_PHYSICAL_MEMORY => "MapPhysicalMemory",
        svc_id::UNMAP_PHYSICAL_MEMORY => "UnmapPhysicalMemory",
        svc_id::SET_THREAD_ACTIVITY => "SetThreadActivity",
        svc_id::GET_THREAD_CONTEXT3 => "GetThreadContext3",
        svc_id::CREATE_EVENT => "CreateEvent",
        svc_id::SIGNAL_EVENT => "SignalEvent",
        _ => "svc",
    }
}

/// Classifies an SVC ID into a [`SvcClass`].
pub const fn classify_svc(svc: u32) -> SvcClass {
    match svc {
        svc_id::SET_HEAP_SIZE
        | svc_id::SET_MEMORY_PERMISSION
        | svc_id::SET_MEMORY_ATTRIBUTE
        | svc_id::MAP_MEMORY
        | svc_id::QUERY_MEMORY
        | svc_id::MAP_SHARED_MEMORY
        | svc_id::CREATE_TRANSFER_MEMORY
        | svc_id::MAP_PHYSICAL_MEMORY
        | svc_id::UNMAP_PHYSICAL_MEMORY => SvcClass::Memory,

        svc_id::CREATE_THREAD
        | svc_id::START_THREAD
        | svc_id::EXIT_THREAD
        | svc_id::GET_THREAD_ID
        | svc_id::SLEEP_THREAD
        | svc_id::GET_THREAD_PRIORITY
        | svc_id::SET_THREAD_PRIORITY
        | svc_id::SET_THREAD_CORE_MASK
        | svc_id::GET_CURRENT_PROCESSOR_NUMBER
        | svc_id::SET_THREAD_ACTIVITY
        | svc_id::GET_THREAD_CONTEXT3 => SvcClass::Thread,

        svc_id::SIGNAL_EVENT
        | svc_id::CLEAR_EVENT
        | svc_id::CLOSE_HANDLE
        | svc_id::RESET_SIGNAL
        | svc_id::WAIT_SYNCHRONIZATION
        | svc_id::CANCEL_SYNCHRONIZATION
        | svc_id::ARBITRATE_LOCK
        | svc_id::ARBITRATE_UNLOCK
        | svc_id::WAIT_PROCESS_WIDE_KEY_ATOMIC
        | svc_id::SIGNAL_PROCESS_WIDE_KEY
        | svc_id::WAIT_FOR_ADDRESS
        | svc_id::SIGNAL_TO_ADDRESS
        | svc_id::CREATE_EVENT => SvcClass::Sync,

        svc_id::CONNECT_TO_NAMED_PORT | svc_id::SEND_SYNC_REQUEST => SvcClass::Ipc,

        svc_id::GET_SYSTEM_TICK | svc_id::GET_INFO => SvcClass::Info,

        svc_id::BREAK | svc_id::OUTPUT_DEBUG_STRING => SvcClass::Debug,

        svc_id::EXIT_PROCESS => SvcClass::Process,

        _ => SvcClass::Other,
    }
}

/// Returns `true` for high-frequency SVCs suppressed by verbose logging in `kanso_svc.c`.
pub const fn is_quiet_svc(svc: u32) -> bool {
    matches!(
        svc,
        svc_id::QUERY_MEMORY
            | svc_id::SLEEP_THREAD
            | svc_id::SET_THREAD_PRIORITY
            | svc_id::GET_CURRENT_PROCESSOR_NUMBER
            | svc_id::CLEAR_EVENT
            | svc_id::RESET_SIGNAL
            | svc_id::WAIT_SYNCHRONIZATION
            | svc_id::CANCEL_SYNCHRONIZATION
            | svc_id::ARBITRATE_LOCK
            | svc_id::ARBITRATE_UNLOCK
            | svc_id::WAIT_PROCESS_WIDE_KEY_ATOMIC
            | svc_id::SIGNAL_PROCESS_WIDE_KEY
            | svc_id::GET_SYSTEM_TICK
            | svc_id::WAIT_FOR_ADDRESS
            | svc_id::SIGNAL_TO_ADDRESS
    )
}

/// Policy configuration for thread core affinity clamping derived from [`RuntimeProfile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadCorePolicy {
    pub is_switch2: bool,
    pub pin_default_core0: bool,
}

impl ThreadCorePolicy {
    /// Builds a [`ThreadCorePolicy`] from a title's [`RuntimeProfile`].
    pub const fn from_profile(profile: &RuntimeProfile, is_switch2: bool) -> Self {
        Self {
            is_switch2,
            pin_default_core0: profile.pin_default_core0,
        }
    }
}

/// Clamps `(ideal_core, affinity_mask)` for `svcSetThreadCoreMask` on Switch 1 (cores 0..=2).
///
/// On Switch 2, returns the inputs unchanged as hardware supports the full core set.
pub const fn clamp_core_mask(ideal: i32, raw_mask: u64, is_switch2: bool) -> (i32, u64) {
    if is_switch2 {
        return (ideal, raw_mask);
    }
    let clamped_ideal = if ideal >= 3 { ideal % 3 } else { ideal };
    let mut mask = raw_mask & 0x7;
    if mask == 0 {
        mask = 0x7;
    }
    if clamped_ideal >= 0 {
        let bit = 1u64 << (clamped_ideal as u32);
        if (mask & bit) == 0 {
            mask |= bit;
        }
    }
    (clamped_ideal, mask)
}

/// Clamps `core` passed to `svcCreateThread` on Switch 1 (`>= 3` wraps modulo 3).
pub const fn clamp_create_thread_core(core: i32, is_switch2: bool) -> i32 {
    if !is_switch2 && core >= 3 {
        core % 3
    } else {
        core
    }
}

/// Returns `true` when a newly created default-core (`-2`) thread should be pinned to core 0.
pub const fn should_pin_default_core0(
    requested_core: i32,
    allowed_core_mask: u64,
    policy: ThreadCorePolicy,
) -> bool {
    !policy.is_switch2
        && policy.pin_default_core0
        && requested_core == -2
        && (allowed_core_mask & 1) != 0
}

/// Masks `InfoType_CoreMask` (`type == 0`) on Switch 1 to the 3 game cores when bits `0..3` are set.
pub const fn clamp_get_info_core_mask(
    info_type: u32,
    handle: u32,
    cur_process_handle: u32,
    val: u64,
) -> u64 {
    if info_type == 0 && handle == cur_process_handle && (val & 0x7) != 0 {
        val & 0x7
    } else {
        val
    }
}

/// Per-SVC atomic call counters (`0x00..0xC0`).
pub struct SvcWatchdogCounters {
    counts: [AtomicU32; SVC_TABLE_LEN],
}

impl Default for SvcWatchdogCounters {
    fn default() -> Self {
        Self::new()
    }
}

impl SvcWatchdogCounters {
    /// Creates a zero-initialized counter table.
    pub const fn new() -> Self {
        #[allow(clippy::declare_interior_mutable_const)]
        const ZERO: AtomicU32 = AtomicU32::new(0);
        Self {
            counts: [ZERO; SVC_TABLE_LEN],
        }
    }

    /// Atomically increments the counter for `svc_id`, returning the previous count if in range.
    pub fn record(&self, svc_id: u32) -> Option<u32> {
        let slot = self.counts.get(svc_id as usize)?;
        Some(slot.fetch_add(1, Ordering::Relaxed))
    }

    /// Returns the current count for `svc_id` (or `0` if out of range).
    pub fn count(&self, svc_id: u32) -> u32 {
        self.counts
            .get(svc_id as usize)
            .map_or(0, |slot| slot.load(Ordering::Relaxed))
    }

    /// Snapshots the 8 watchdog SVC counters matching `kanso_svc_get_watchdog_counts`.
    pub fn watchdog_snapshot(&self) -> [u32; 8] {
        let mut out = [0u32; 8];
        for (slot, &id) in out.iter_mut().zip(WATCHDOG_SVC_IDS.iter()) {
            *slot = self.count(id);
        }
        out
    }

    /// Resets all SVC counters to zero.
    pub fn reset(&self) {
        for slot in &self.counts {
            slot.store(0, Ordering::Relaxed);
        }
    }
}

/// Atomic verbose-logging gate with bounded budget.
pub struct VerboseBudget {
    enabled: AtomicBool,
    remaining: AtomicI32,
}

impl Default for VerboseBudget {
    fn default() -> Self {
        Self::new(DEFAULT_VERBOSE_BUDGET)
    }
}

impl VerboseBudget {
    /// Creates a disabled verbose gate with `budget` log lines.
    pub const fn new(budget: i32) -> Self {
        Self {
            enabled: AtomicBool::new(false),
            remaining: AtomicI32::new(budget),
        }
    }

    /// Enables or disables verbose SVC logging.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    /// Returns whether verbose logging is enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Returns the remaining verbose log budget without modifying it.
    pub fn remaining(&self) -> i32 {
        self.remaining.load(Ordering::Relaxed)
    }

    /// Resets the verbose gate to disabled with a fresh `budget`.
    pub fn reset(&self, budget: i32) {
        self.enabled.store(false, Ordering::Release);
        self.remaining.store(budget, Ordering::Release);
    }

    /// Consumes one log slot if verbose logging is enabled and budget remains (no quiet-SVC filter).
    pub fn try_consume_raw(&self) -> bool {
        self.is_enabled() && self.remaining.fetch_sub(1, Ordering::Relaxed) > 0
    }

    /// Consumes one log slot if enabled, `svc_id` is not quiet, and budget remains.
    pub fn try_consume_for(&self, svc_id: u32) -> bool {
        if !self.is_enabled() || is_quiet_svc(svc_id) {
            return false;
        }
        self.remaining.fetch_sub(1, Ordering::Relaxed) > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_core_masks_for_switch1_and_passes_switch2() {
        assert_eq!(clamp_core_mask(3, 0xFF, false), (0, 0x7));
        assert_eq!(clamp_core_mask(5, 0x0, false), (2, 0x7));
        assert_eq!(clamp_core_mask(2, 0x1, false), (2, 0x5));
        assert_eq!(clamp_core_mask(-1, 0x0, false), (-1, 0x7));
        assert_eq!(clamp_core_mask(7, 0xFF, true), (7, 0xFF));

        assert_eq!(clamp_create_thread_core(4, false), 1);
        assert_eq!(clamp_create_thread_core(-2, false), -2);
        assert_eq!(clamp_create_thread_core(4, true), 4);
    }

    #[test]
    fn derives_core0_pinning_policy_from_runtime_profile() {
        let mut profile = RuntimeProfile::default();
        profile.pin_default_core0 = true;
        let policy = ThreadCorePolicy::from_profile(&profile, false);
        assert!(should_pin_default_core0(-2, 0x7, policy));
        assert!(!should_pin_default_core0(1, 0x7, policy));
        assert!(!should_pin_default_core0(-2, 0x6, policy));

        let s2_policy = ThreadCorePolicy::from_profile(&profile, true);
        assert!(!should_pin_default_core0(-2, 0x7, s2_policy));
    }

    #[test]
    fn classifies_svcs_and_tracks_watchdog_counters() {
        assert_eq!(svc_name(svc_id::SEND_SYNC_REQUEST), "SendSyncRequest");
        assert_eq!(svc_name(0xFE), "svc");
        assert_eq!(classify_svc(svc_id::SET_HEAP_SIZE), SvcClass::Memory);
        assert_eq!(classify_svc(svc_id::SEND_SYNC_REQUEST), SvcClass::Ipc);
        assert!(is_quiet_svc(svc_id::WAIT_SYNCHRONIZATION));
        assert!(!is_quiet_svc(svc_id::SEND_SYNC_REQUEST));

        let counters = SvcWatchdogCounters::new();
        assert_eq!(counters.record(svc_id::WAIT_SYNCHRONIZATION), Some(0));
        assert_eq!(counters.record(svc_id::WAIT_SYNCHRONIZATION), Some(1));
        assert_eq!(counters.record(svc_id::SEND_SYNC_REQUEST), Some(0));
        assert_eq!(counters.record(0xFF), None);

        let snap = counters.watchdog_snapshot();
        // WATCHDOG_SVC_IDS[2] == 0x18 (WaitSynchronization), [6] == 0x21 (SendSyncRequest)
        assert_eq!(snap[2], 2);
        assert_eq!(snap[6], 1);

        counters.reset();
        assert_eq!(counters.watchdog_snapshot(), [0; 8]);
    }

    #[test]
    fn verbose_budget_filters_quiet_svcs_and_caps_count() {
        let gate = VerboseBudget::new(2);
        assert_eq!(gate.remaining(), 2);
        assert!(!gate.try_consume_for(svc_id::SET_HEAP_SIZE));
        assert!(!gate.try_consume_raw());
        gate.set_enabled(true);
        assert!(!gate.try_consume_for(svc_id::WAIT_SYNCHRONIZATION));
        assert!(gate.try_consume_for(svc_id::SET_HEAP_SIZE));
        assert!(gate.try_consume_raw());
        assert!(!gate.try_consume_for(svc_id::CREATE_EVENT));
        gate.reset(5);
        assert!(!gate.is_enabled());
        assert_eq!(gate.remaining(), 5);
    }

    #[test]
    fn thread_gc_svcs_have_names_and_thread_class() {
        assert_eq!(svc_id::SET_THREAD_ACTIVITY, 0x32);
        assert_eq!(svc_id::GET_THREAD_CONTEXT3, 0x33);
        assert_eq!(svc_name(svc_id::SET_THREAD_ACTIVITY), "SetThreadActivity");
        assert_eq!(svc_name(svc_id::GET_THREAD_CONTEXT3), "GetThreadContext3");
        assert_eq!(classify_svc(svc_id::SET_THREAD_ACTIVITY), SvcClass::Thread);
        assert_eq!(classify_svc(svc_id::GET_THREAD_CONTEXT3), SvcClass::Thread);
        assert!(!is_quiet_svc(svc_id::SET_THREAD_ACTIVITY));
        assert!(!is_quiet_svc(svc_id::GET_THREAD_CONTEXT3));
        assert_eq!(svc_name(svc_id::EXIT_THREAD), "ExitThread");
        assert_eq!(svc_name(svc_id::GET_THREAD_ID), "GetThreadId");
        assert_eq!(classify_svc(svc_id::GET_THREAD_ID), SvcClass::Thread);
    }
}
