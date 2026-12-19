//! Dedicated asynchronous NVN queue replay worker thread.
//!
//! Pipelines game command-buffer recording with OunceVk Vulkan command translation and mid-batch
//! GPU kicks on a dedicated host thread with native host TLS and a 1 MiB stack (zero `SHIM_LOCK`
//! contention on the hot replay loop).
//!
//! Lock order & safety rules:
//! - `ASYNC_QUEUE` has rank 31 (below `OVK_VK_OPT`=32, `WORK_STATE`=33, `NVN_TABLES`=35).
//! - `ASYNC_QUEUE` is NEVER held across Vulkan calls, `WORK_LOCK`, `SHIM_LOCK`, `OVK_VK`, or `NVN_TABLES`.
//! - `drain()` must only be called with NO locks held.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use kanso_vk::cmd_ir::OvkCmd;

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq, svcSleepThread};
use crate::ovk_vk::core::DEVICE_LOST;
use crate::prof::SpinLock;

/// High bit set on `NvnSyncInline::seq` while the referenced enqueue seq has not yet been submitted by the worker.
pub(crate) const PENDING_QSEQ_FLAG: u64 = 1u64 << 63;

const WORKER_STACK_SIZE: usize = 0x10_0000;
const QSEQ_RING_LEN: usize = 64;

enum QueueOp {
    Submit { qseq: u64, handles: Vec<u64>, resolved: Vec<Arc<Vec<OvkCmd>>>, is_report_only: bool },
    Present { win_ptr: usize, tex_idx: i32 },
}

struct AsyncQueueState {
    ops: VecDeque<QueueOp>,
    qseq_ring: [(u64, u64); QSEQ_RING_LEN],
}

impl AsyncQueueState {
    const fn new() -> Self {
        Self { ops: VecDeque::new(), qseq_ring: [(0, 0); QSEQ_RING_LEN] }
    }
}

static ASYNC_QUEUE: SpinLock<AsyncQueueState> = SpinLock::new_ranked(AsyncQueueState::new(), "ASYNC_QUEUE", 31);
static WORKER_STARTED: AtomicBool = AtomicBool::new(false);
static STOP_FLAG: AtomicBool = AtomicBool::new(false);
static WORKER_ACTIVE: AtomicBool = AtomicBool::new(false);
static WORKER_BUSY: AtomicBool = AtomicBool::new(false);
static WORKER_TLS: AtomicUsize = AtomicUsize::new(0);
static QUEUE_ENQUEUE_SEQ: AtomicU64 = AtomicU64::new(0);
static QUEUE_DISPATCHED_SEQ: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT_SUBMITS: AtomicU32 = AtomicU32::new(0);
static IN_FLIGHT_PRESENTS: AtomicU32 = AtomicU32::new(0);

#[inline]
pub(crate) fn is_running() -> bool {
    WORKER_STARTED.load(Ordering::Acquire) && !STOP_FLAG.load(Ordering::Acquire)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[inline]
pub(crate) fn on_async_queue_thread() -> bool {
    let wtls = WORKER_TLS.load(Ordering::Relaxed);
    wtls != 0 && (unsafe { crate::ffi_switch::arm_get_tls() } as usize) == wtls
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
#[inline]
pub(crate) fn on_async_queue_thread() -> bool {
    false
}

#[inline]
pub(crate) fn current_enqueue_seq() -> u64 {
    QUEUE_ENQUEUE_SEQ.load(Ordering::Acquire)
}

#[inline]
pub(crate) fn is_dispatched(qseq: u64) -> bool {
    qseq == 0 || QUEUE_DISPATCHED_SEQ.load(Ordering::Acquire) >= qseq
}

/// Returns the Vulkan `submit_seq` corresponding to `qseq` once dispatched, or `None` if still queued.
pub(crate) fn lookup_dispatched_vk_seq(qseq: u64) -> Option<u64> {
    if !is_dispatched(qseq) {
        return None;
    }
    if qseq == 0 {
        return Some(crate::ovk_nvn::OVK_VK.lock().submit_seq);
    }
    let hit = {
        let q = ASYNC_QUEUE.lock();
        let entry = q.qseq_ring[(qseq as usize) & (QSEQ_RING_LEN - 1)];
        (entry.0 == qseq).then_some(entry.1)
    };
    Some(hit.unwrap_or_else(|| crate::ovk_nvn::OVK_VK.lock().submit_seq))
}

/// Waits until `qseq` has been submitted by the worker (or `timeout_ns` expires) and returns its Vulkan `submit_seq`.
pub(crate) fn wait_dispatched(qseq: u64, timeout_ns: u64) -> Option<u64> {
    if let Some(vk_seq) = lookup_dispatched_vk_seq(qseq) {
        return Some(vk_seq);
    }
    if timeout_ns == 0 || on_async_queue_thread() {
        return None;
    }
    let freq = arm_get_system_tick_freq().max(1);
    let start = arm_get_system_tick();
    let mut tries = 0u32;
    while !is_dispatched(qseq) {
        if DEVICE_LOST.load(Ordering::Acquire) || !is_running() {
            break;
        }
        let sleep_ns = if tries < 4 {
            0
        } else if tries < 24 {
            50_000
        } else {
            200_000
        };
        unsafe { svcSleepThread(sleep_ns) };
        tries = tries.saturating_add(1);
        if timeout_ns < 2_000_000_000 {
            let now = arm_get_system_tick();
            if now > start {
                let elapsed_ns = ((now - start) as u128 * 1_000_000_000 / freq as u128) as u64;
                if elapsed_ns >= timeout_ns {
                    break;
                }
            }
        }
    }
    lookup_dispatched_vk_seq(qseq)
}

/// Waits until all enqueued submits and presents have finished executing on the worker thread.
///
/// Caller MUST hold no locks (`WORK_LOCK`, `SHIM_LOCK`, `NVN_TABLES`, `OVK_VK`).
pub(crate) fn drain() {
    if on_async_queue_thread() {
        return;
    }
    if !is_running()
        && IN_FLIGHT_SUBMITS.load(Ordering::Acquire) == 0
        && IN_FLIGHT_PRESENTS.load(Ordering::Acquire) == 0
        && !WORKER_BUSY.load(Ordering::Acquire)
    {
        return;
    }
    let mut tries = 0u32;
    loop {
        let pending = IN_FLIGHT_SUBMITS.load(Ordering::Acquire) != 0
            || IN_FLIGHT_PRESENTS.load(Ordering::Acquire) != 0
            || QUEUE_DISPATCHED_SEQ.load(Ordering::Acquire) < QUEUE_ENQUEUE_SEQ.load(Ordering::Acquire)
            || WORKER_BUSY.load(Ordering::Acquire)
            || !ASYNC_QUEUE.lock().ops.is_empty();
        if !pending {
            return;
        }
        if DEVICE_LOST.load(Ordering::Acquire) || !WORKER_ACTIVE.load(Ordering::Acquire) {
            return;
        }
        let sleep_ns = if tries < 4 {
            0
        } else if tries < 24 {
            50_000
        } else {
            200_000
        };
        unsafe { svcSleepThread(sleep_ns) };
        tries = tries.saturating_add(1);
    }
}

#[inline]
fn should_backpressure_submit(in_flight_submits: u32, in_flight_presents: u32) -> bool {
    in_flight_submits >= 1 || in_flight_presents >= 2
}

/// Enqueues a resolved command-buffer submission onto the worker thread.
///
/// For draw submissions (`!is_report_only`), caps in-flight draw submits to 1 (allowing enqueue
/// while a single `Present` finishes to avoid a wakeup bubble on the worker).
pub(crate) fn enqueue_submit(handles: Vec<u64>, resolved: Vec<Arc<Vec<OvkCmd>>>, is_report_only: bool) -> u64 {
    if !is_report_only {
        let mut tries = 0u32;
        while should_backpressure_submit(
            IN_FLIGHT_SUBMITS.load(Ordering::Acquire),
            IN_FLIGHT_PRESENTS.load(Ordering::Acquire),
        ) && is_running()
            && !DEVICE_LOST.load(Ordering::Acquire)
        {
            let sleep_ns = if tries < 4 { 0 } else { 50_000 };
            unsafe { svcSleepThread(sleep_ns) };
            tries = tries.saturating_add(1);
        }
    }
    let mut q = ASYNC_QUEUE.lock();
    let qseq = QUEUE_ENQUEUE_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    if !is_report_only {
        IN_FLIGHT_SUBMITS.fetch_add(1, Ordering::AcqRel);
    }
    q.ops.push_back(QueueOp::Submit { qseq, handles, resolved, is_report_only });
    qseq
}

/// Enqueues a frame present onto the worker thread after any preceding submits.
pub(crate) fn enqueue_present(win_ptr: usize, tex_idx: i32) {
    let mut q = ASYNC_QUEUE.lock();
    IN_FLIGHT_PRESENTS.fetch_add(1, Ordering::AcqRel);
    q.ops.push_back(QueueOp::Present { win_ptr, tex_idx });
}

fn pop_next_op() -> Option<QueueOp> {
    let mut q = ASYNC_QUEUE.lock();
    let op = q.ops.pop_front();
    if op.is_some() {
        WORKER_BUSY.store(true, Ordering::Release);
    }
    op
}

fn record_dispatched_qseq(qseq: u64, vk_seq: u64) {
    let mut q = ASYNC_QUEUE.lock();
    q.qseq_ring[(qseq as usize) & (QSEQ_RING_LEN - 1)] = (qseq, vk_seq);
    drop(q);
    QUEUE_DISPATCHED_SEQ.store(qseq, Ordering::Release);
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe extern "C" fn async_queue_worker_entry(_arg: *mut core::ffi::c_void) {
    WORKER_TLS.store(crate::ffi_switch::arm_get_tls() as usize, Ordering::Release);
    WORKER_ACTIVE.store(true, Ordering::Release);
    let mut idle = 0u32;
    while !STOP_FLAG.load(Ordering::Acquire) {
        let Some(op) = pop_next_op() else {
            let sleep_ns = if idle < 8 {
                0
            } else if idle < 28 {
                50_000
            } else {
                250_000
            };
            svcSleepThread(sleep_ns);
            idle = idle.saturating_add(1);
            continue;
        };
        idle = 0;
        match op {
            QueueOp::Submit { qseq, handles, resolved, is_report_only } => {
                crate::ovk_vk::replay::execute_cmdbufs_on_worker(&handles, &resolved, is_report_only);
                let vk_seq = crate::ovk_nvn::OVK_VK.lock().submit_seq;
                record_dispatched_qseq(qseq, vk_seq);
                if !is_report_only {
                    IN_FLIGHT_SUBMITS.fetch_sub(1, Ordering::AcqRel);
                }
                WORKER_BUSY.store(false, Ordering::Release);
            }
            QueueOp::Present { win_ptr, tex_idx } => {
                crate::ovk_vk::present::present_frame(win_ptr as *mut crate::ovk_types::OunceWindow, tex_idx);
                IN_FLIGHT_PRESENTS.fetch_sub(1, Ordering::AcqRel);
                WORKER_BUSY.store(false, Ordering::Release);
            }
        }
    }
    WORKER_TLS.store(0, Ordering::Release);
    WORKER_ACTIVE.store(false, Ordering::Release);
}

/// Picks the highest set core index in `core_mask` so the replay worker stays off Core 0 (the game's main thread).
/// On Switch 2 (6 app cores, `0x3F`), this selects Core 5 — completely off Switch 1's Cores 0..2.
#[inline]
fn pick_highest_core_from_mask(core_mask: u32) -> i32 {
    if core_mask == 0 {
        -2
    } else {
        (31 - core_mask.leading_zeros()) as i32
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) unsafe fn start_worker_locked() {
    use core::alloc::Layout;

    use crate::ffi_switch::{
        stat, svcGetInfo, svcSetThreadCoreMask, threadCreate, threadStart, CStat, Thread, CUR_PROCESS_HANDLE,
        INFO_TYPE_CORE_MASK,
    };
    use crate::shims::core::log_rust_locked;

    let mut st = CStat::default();
    if stat(c"sdmc:/kanso/no_async_queue".as_ptr(), &mut st) == 0 {
        log_rust_locked(format_args!("[ouncevk] async queue worker disabled by sdmc:/kanso/no_async_queue"));
        return;
    }
    if WORKER_STARTED.load(Ordering::Acquire) {
        return;
    }
    STOP_FLAG.store(false, Ordering::Release);

    static mut WORKER_THREAD: core::mem::MaybeUninit<Thread> = core::mem::MaybeUninit::zeroed();
    let Ok(layout) = Layout::from_size_align(WORKER_STACK_SIZE, 4096) else {
        return;
    };
    let stk = alloc::alloc::alloc(layout);
    if stk.is_null() {
        return;
    }
    let thr = (&raw mut WORKER_THREAD).cast::<Thread>();
    let mut rc = 1;
    for prio in [0x28, 0x2C, 0x30] {
        rc =
            threadCreate(thr, async_queue_worker_entry, core::ptr::null_mut(), stk.cast(), WORKER_STACK_SIZE, prio, -2);
        if rc == 0 {
            rc = threadStart(thr);
            break;
        }
    }
    if rc == 0 {
        let mut mask = 0u64;
        let mask_rc = svcGetInfo(&mut mask, INFO_TYPE_CORE_MASK, CUR_PROCESS_HANDLE, 0);
        let avail = if mask_rc == 0 { mask as u32 } else { 0 };
        let ideal = pick_highest_core_from_mask(avail);
        let set_rc = if avail != 0 { svcSetThreadCoreMask((*thr).raw[0] as u32, ideal, avail) } else { mask_rc };
        WORKER_STARTED.store(true, Ordering::Release);
        log_rust_locked(format_args!(
            "[ouncevk] async queue worker started (stack=1MiB core={} mask=0x{:x} set_rc=0x{:x})",
            ideal, avail, set_rc
        ));
    } else {
        alloc::alloc::dealloc(stk, layout);
    }
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub(crate) unsafe fn start_worker_locked() {}

pub(crate) fn stop_worker() {
    if !WORKER_STARTED.load(Ordering::Acquire) {
        return;
    }
    drain();
    STOP_FLAG.store(true, Ordering::Release);
    for _ in 0..200u32 {
        if !WORKER_ACTIVE.load(Ordering::Acquire) {
            break;
        }
        unsafe { svcSleepThread(1_000_000) };
    }
    WORKER_STARTED.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset_test_state() {
        ASYNC_QUEUE.lock().ops.clear();
        ASYNC_QUEUE.lock().qseq_ring = [(0, 0); QSEQ_RING_LEN];
        WORKER_STARTED.store(false, Ordering::Release);
        STOP_FLAG.store(false, Ordering::Release);
        WORKER_ACTIVE.store(false, Ordering::Release);
        WORKER_BUSY.store(false, Ordering::Release);
        QUEUE_ENQUEUE_SEQ.store(0, Ordering::Release);
        QUEUE_DISPATCHED_SEQ.store(0, Ordering::Release);
        IN_FLIGHT_SUBMITS.store(0, Ordering::Release);
        IN_FLIGHT_PRESENTS.store(0, Ordering::Release);
    }

    #[test]
    fn qseq_ring_and_flag_round_trip() {
        reset_test_state();
        let raw = PENDING_QSEQ_FLAG | 42;
        assert_ne!(raw & PENDING_QSEQ_FLAG, 0);
        assert_eq!(raw & !PENDING_QSEQ_FLAG, 42);
        assert!(!is_dispatched(42));
        assert_eq!(lookup_dispatched_vk_seq(42), None);
        record_dispatched_qseq(42, 777);
        assert!(is_dispatched(42));
        assert_eq!(lookup_dispatched_vk_seq(42), Some(777));
        // Ring wrap preserves newest mapping.
        record_dispatched_qseq(42 + QSEQ_RING_LEN as u64, 999);
        assert_eq!(lookup_dispatched_vk_seq(42 + QSEQ_RING_LEN as u64), Some(999));
        reset_test_state();
    }

    #[test]
    fn enqueue_and_pop_preserves_fifo_order_and_accounting() {
        reset_test_state();
        let q1 = enqueue_submit(alloc::vec![11], Vec::new(), false);
        let q2 = enqueue_submit(alloc::vec![22], Vec::new(), true);
        enqueue_present(0x1234, 1);
        assert_eq!(q1, 1);
        assert_eq!(q2, 2);
        assert_eq!(IN_FLIGHT_SUBMITS.load(Ordering::Acquire), 1);
        assert_eq!(IN_FLIGHT_PRESENTS.load(Ordering::Acquire), 1);

        match pop_next_op().expect("first op") {
            QueueOp::Submit { qseq, handles, is_report_only, .. } => {
                assert_eq!(qseq, 1);
                assert_eq!(handles, alloc::vec![11]);
                assert!(!is_report_only);
                IN_FLIGHT_SUBMITS.fetch_sub(1, Ordering::AcqRel);
            }
            _ => panic!("expected submit 1"),
        }
        assert!(WORKER_BUSY.load(Ordering::Acquire));
        WORKER_BUSY.store(false, Ordering::Release);

        match pop_next_op().expect("second op") {
            QueueOp::Submit { qseq, handles, is_report_only, .. } => {
                assert_eq!(qseq, 2);
                assert_eq!(handles, alloc::vec![22]);
                assert!(is_report_only);
            }
            _ => panic!("expected submit 2"),
        }
        WORKER_BUSY.store(false, Ordering::Release);

        match pop_next_op().expect("third op") {
            QueueOp::Present { win_ptr, tex_idx } => {
                assert_eq!(win_ptr, 0x1234);
                assert_eq!(tex_idx, 1);
                IN_FLIGHT_PRESENTS.fetch_sub(1, Ordering::AcqRel);
            }
            _ => panic!("expected present"),
        }
        WORKER_BUSY.store(false, Ordering::Release);
        assert!(pop_next_op().is_none());
        assert_eq!(IN_FLIGHT_SUBMITS.load(Ordering::Acquire), 0);
        assert_eq!(IN_FLIGHT_PRESENTS.load(Ordering::Acquire), 0);
        reset_test_state();
    }

    #[test]
    fn pick_highest_core_selects_dedicated_non_zero_core() {
        assert_eq!(pick_highest_core_from_mask(0), -2);
        assert_eq!(pick_highest_core_from_mask(0x1), 0);
        assert_eq!(pick_highest_core_from_mask(0x7), 2);
        assert_eq!(pick_highest_core_from_mask(0x3F), 5);
        assert_eq!(pick_highest_core_from_mask(0xFF), 7);
    }

    #[test]
    fn backpressure_allows_enqueue_during_single_present() {
        assert!(!should_backpressure_submit(0, 0));
        assert!(!should_backpressure_submit(0, 1));
        assert!(should_backpressure_submit(0, 2));
        assert!(should_backpressure_submit(1, 0));
        assert!(should_backpressure_submit(1, 1));
    }
}
