//! The events of the process, made by the loader (`kanso_svc::events`): the Switch 2 process of Kanso may not
//! call `svcCreateEvent` (the kernel ends the process at the call, run mario18 2026-12-08). The handles are
//! stood-in handles (`0x4xxx_xxxx`). Used by the SVC hooks of the game (`CreateEvent`, `SignalEvent`,
//! `ClearEvent`, `ResetSignal`, `WaitSynchronization`, `CloseHandle`) and by the emulated `nvdrv` service.

use kanso_svc::events::{wait_slice_ns, wait_step, EventTable, WaitStep};

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq, svcSleepThread, svcWaitSynchronization};
use crate::prof::SpinLock;

use super::stood::stood_alloc_handle;

static EVENTS: SpinLock<EventTable> = SpinLock::new_ranked(EventTable::new(), "SVC_EVENTS", 39);

/// `svc::ResultTimedOut`.
const RESULT_TIMED_OUT: u32 = 0xEA01;

/// Makes an event. The result for the game, the writable end and the readable end.
pub(crate) fn create() -> (u32, u32, u32) {
    // The handles come first: the lock of the stood-in table is not taken under the lock of the events.
    let w = stood_alloc_handle();
    let r = stood_alloc_handle();
    let rc = EVENTS.lock().create(w, r);
    if rc == 0 {
        (0, w, r)
    } else {
        (rc, 0, 0)
    }
}

/// `true` when `h` is a handle of an event of the loader.
pub(crate) fn is_event(h: u32) -> bool {
    kanso_svc::is_stood_handle(h) && EVENTS.lock().is_event(h)
}

/// A new handle for the same end of the event `h` (a handle that an answer copies to the game); `None` when `h`
/// is not an event of the loader or the table is full.
pub(crate) fn duplicate(h: u32) -> Option<u32> {
    if !is_event(h) {
        return None;
    }
    let copy = stood_alloc_handle();
    (EVENTS.lock().duplicate(h, copy) == 0).then_some(copy)
}

pub(crate) fn signal(h: u32) -> u32 {
    EVENTS.lock().signal(h)
}

pub(crate) fn clear(h: u32) -> u32 {
    EVENTS.lock().clear(h)
}

pub(crate) fn reset_signal(h: u32) -> u32 {
    EVENTS.lock().reset_signal(h)
}

/// Closes `h` when it is a handle of an event of the loader; `true` then.
pub(crate) fn close(h: u32) -> bool {
    kanso_svc::is_stood_handle(h) && EVENTS.lock().close(h)
}

fn now_ns() -> u64 {
    let freq = u128::from(arm_get_system_tick_freq().max(1));
    (u128::from(arm_get_system_tick()) * 1_000_000_000 / freq) as u64
}

/// `svcWaitSynchronization` of a list with at least one event of the loader in it; `None` when there is none
/// (the caller waits as before). The result and the index for the game.
///
/// The events of the loader have no kernel object, so the wait goes in slices
/// ([`kanso_svc::events::wait_slice_ns`]): it looks at the events, then waits on the kernel handles of the
/// list (or sleeps when there are none) for one slice, and again, until an event is signalled, a kernel handle
/// is signalled, or the time is over. Other stood-in handles in the list are never signalled.
///
/// # Safety
/// The kernel handles of `all` are handles of the process (as the game gave them).
pub(crate) unsafe fn wait(all: &[u32], timeout_ns: i64) -> Option<(u32, u64)> {
    if !all.iter().any(|&h| is_event(h)) {
        return None;
    }
    let mut real = [0u32; 64];
    let mut orig_idx = [0u32; 64];
    let mut real_n = 0usize;
    for (k, &h) in all.iter().enumerate().take(64) {
        if !kanso_svc::is_stood_handle(h) {
            real[real_n] = h;
            orig_idx[real_n] = k as u32;
            real_n += 1;
        }
    }
    // A negative timeout waits without an end.
    let end = (timeout_ns >= 0).then(|| now_ns().saturating_add(timeout_ns as u64));
    loop {
        if let WaitStep::Signalled(i) = wait_step(&EVENTS.lock(), all) {
            return Some((0, i as u64));
        }
        let remaining = match end {
            None => u64::MAX,
            Some(e) => e.saturating_sub(now_ns()),
        };
        let slice = wait_slice_ns(remaining);
        if real_n > 0 {
            let mut idx: i32 = -1;
            let rc = svcWaitSynchronization(&mut idx, real.as_ptr(), real_n as i32, slice);
            if rc == 0 {
                let k = if idx >= 0 && (idx as usize) < real_n {
                    u64::from(orig_idx[idx as usize])
                } else {
                    idx as i64 as u64
                };
                return Some((0, k));
            }
            if rc != RESULT_TIMED_OUT {
                return Some((rc, u64::MAX));
            }
        } else if slice > 0 {
            svcSleepThread(slice as i64);
        }
        if remaining == 0 || (end.is_some() && slice >= remaining) {
            // The last slice ran out: one more look, then the wait is over.
            if let WaitStep::Signalled(i) = wait_step(&EVENTS.lock(), all) {
                return Some((0, i as u64));
            }
            return Some((RESULT_TIMED_OUT, u64::MAX));
        }
    }
}
