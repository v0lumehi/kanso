//! Measurement (flag file `sdmc:/kanso/thread_dump`): for each game thread, the last `svcWaitSynchronization`
//! it made, how it went (kernel, events of the loader, stood-in handles), and how many waits it made; for each
//! thread handle, how many `svcCancelSynchronization` calls named it. The thread dump of the heartbeat prints
//! this under each thread, so a thread that stopped names what it waits on and whether it still wakes up.
//!
//! Off unless the flag file is there: then each wait and each cancel costs one look through a small table.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use kanso_svc::{is_stood_handle, svc_id};

use crate::ffi_switch::{arm_get_tls, r_succeeded, svcQueryMemory, MemoryInfo};

static ON: AtomicBool = AtomicBool::new(false);

/// Starts the measurement (the heartbeat, when the flag file is there).
pub(crate) fn enable() {
    ON.store(true, Ordering::Relaxed);
}

/// How a wait went in the SVC hook.
const KIND_KERNEL: u32 = 0;
const KIND_LOADER_EVENTS: u32 = 1;
const KIND_STOOD_ONLY: u32 = 2;
const KIND_STOOD_AND_KERNEL: u32 = 3;
const KIND_NO_HANDLES: u32 = 4;

fn kind_name(k: u32) -> &'static str {
    match k {
        KIND_KERNEL => "kernel",
        KIND_LOADER_EVENTS => "loader-events",
        KIND_STOOD_ONLY => "stood-only",
        KIND_STOOD_AND_KERNEL => "stood+kernel",
        KIND_NO_HANDLES => "no-handles",
        _ => "?",
    }
}

struct WaitSlot {
    tls: AtomicU64,
    fp: AtomicU64,
    count: AtomicU32,
    handles: [AtomicU32; 4],
    timeout: AtomicU64,
    kind: AtomicU32,
    waits: AtomicU32,
    shown: AtomicU32,
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_WAIT: WaitSlot = WaitSlot {
    tls: AtomicU64::new(0),
    fp: AtomicU64::new(0),
    count: AtomicU32::new(0),
    handles: [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)],
    timeout: AtomicU64::new(0),
    kind: AtomicU32::new(0),
    waits: AtomicU32::new(0),
    shown: AtomicU32::new(0),
};

const WAIT_SLOTS: usize = 128;
static WAITS: [WaitSlot; WAIT_SLOTS] = [EMPTY_WAIT; WAIT_SLOTS];

struct CancelSlot {
    handle: AtomicU32,
    cancels: AtomicU32,
    shown: AtomicU32,
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY_CANCEL: CancelSlot =
    CancelSlot { handle: AtomicU32::new(0), cancels: AtomicU32::new(0), shown: AtomicU32::new(0) };

const CANCEL_SLOTS: usize = 64;
static CANCELS: [CancelSlot; CANCEL_SLOTS] = [EMPTY_CANCEL; CANCEL_SLOTS];

fn wait_slot(tls: u64) -> Option<&'static WaitSlot> {
    for s in &WAITS {
        let cur = s.tls.load(Ordering::Acquire);
        if cur == tls {
            return Some(s);
        }
        if cur == 0 {
            match s.tls.compare_exchange(0, tls, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(s),
                Err(other) if other == tls => return Some(s),
                Err(_) => continue,
            }
        }
    }
    None
}

fn cancel_slot(handle: u32) -> Option<&'static CancelSlot> {
    for s in &CANCELS {
        let cur = s.handle.load(Ordering::Acquire);
        if cur == handle {
            return Some(s);
        }
        if cur == 0 {
            match s.handle.compare_exchange(0, handle, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(s),
                Err(other) if other == handle => return Some(s),
                Err(_) => continue,
            }
        }
    }
    None
}

/// Called by the SVC hook for each call, before the arms.
///
/// # Safety
/// `r` points to the saved register frame of `kanso_svc_dispatch` (`x0..x15, x17, x18, x29, x30`).
pub(crate) unsafe fn on_svc(r: *const u64, n: u32) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    if n == svc_id::CANCEL_SYNCHRONIZATION {
        if let Some(s) = cancel_slot(*r as u32) {
            s.cancels.fetch_add(1, Ordering::Relaxed);
        }
        return;
    }
    if n != svc_id::WAIT_SYNCHRONIZATION {
        return;
    }
    let Some(s) = wait_slot(arm_get_tls() as u64) else {
        return;
    };
    let ptr = *r.add(1) as *const u32;
    let count = *r.add(2) as usize;
    let all: &[u32] = if ptr.is_null() || count == 0 || count > 64 {
        &[]
    } else {
        core::slice::from_raw_parts(ptr, count)
    };
    let kind = if all.is_empty() {
        KIND_NO_HANDLES
    } else if all.iter().any(|&h| super::events::is_event(h)) {
        KIND_LOADER_EVENTS
    } else if all.iter().all(|&h| is_stood_handle(h)) {
        KIND_STOOD_ONLY
    } else if all.iter().any(|&h| is_stood_handle(h)) {
        KIND_STOOD_AND_KERNEL
    } else {
        KIND_KERNEL
    };
    s.fp.store(*r.add(18), Ordering::Relaxed);
    s.count.store(count as u32, Ordering::Relaxed);
    for (k, slot) in s.handles.iter().enumerate() {
        slot.store(all.get(k).copied().unwrap_or(0), Ordering::Relaxed);
    }
    s.timeout.store(*r.add(3), Ordering::Relaxed);
    s.kind.store(kind, Ordering::Relaxed);
    s.waits.fetch_add(1, Ordering::Release);
}

/// The frame pointers on the chain from `fp`, as the backtrace of the thread dump walks it.
///
/// # Safety
/// `fp` may be any value; it is only read inside a readable mapping of this process.
unsafe fn frame_pointers(mut fp: u64, out: &mut [u64; 20]) -> usize {
    let mut n = 0usize;
    let mut mi = MemoryInfo::default();
    let mut pi = 0u32;
    if fp == 0 || !r_succeeded(svcQueryMemory(&mut mi, &mut pi, fp)) || mi.perm < 1 {
        return 0;
    }
    while n < out.len() {
        if fp < mi.addr || fp.saturating_add(16) > mi.addr.saturating_add(mi.size) || (fp & 7) != 0 {
            break;
        }
        out[n] = fp;
        n += 1;
        let next = *(fp as *const u64);
        if next <= fp {
            break;
        }
        fp = next;
    }
    n
}

/// One line for the thread dump: the last wait of the thread whose frame chain starts at `fp`, and the cancels
/// that named the thread handle `h`. Nothing when the measurement is off.
///
/// # Safety
/// `fp` may be any value (see [`frame_pointers`]).
pub(crate) unsafe fn describe(h: u32, fp: u64, sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let (mut cancels, mut cancels_new) = (0u32, 0u32);
    if let Some(c) = CANCELS.iter().find(|c| c.handle.load(Ordering::Acquire) == h) {
        cancels = c.cancels.load(Ordering::Relaxed);
        cancels_new = cancels.wrapping_sub(c.shown.swap(cancels, Ordering::Relaxed));
    }
    let mut fps = [0u64; 20];
    let n = frame_pointers(fp, &mut fps);
    let found = WAITS.iter().find(|s| {
        let f = s.fp.load(Ordering::Relaxed);
        s.tls.load(Ordering::Acquire) != 0 && f != 0 && fps[..n].contains(&f)
    });
    match found {
        Some(s) => {
            let waits = s.waits.load(Ordering::Acquire);
            let new = waits.wrapping_sub(s.shown.swap(waits, Ordering::Relaxed));
            let to = s.timeout.load(Ordering::Relaxed);
            sink(format_args!(
                "[dump]   thr=0x{h:x} last wait: {} n={} h=[0x{:x} 0x{:x} 0x{:x} 0x{:x}] timeout={} waits=+{new} ({waits}) cancels=+{cancels_new} ({cancels})",
                kind_name(s.kind.load(Ordering::Relaxed)),
                s.count.load(Ordering::Relaxed),
                s.handles[0].load(Ordering::Relaxed),
                s.handles[1].load(Ordering::Relaxed),
                s.handles[2].load(Ordering::Relaxed),
                s.handles[3].load(Ordering::Relaxed),
                if to == u64::MAX { -1i64 } else { to as i64 },
            ));
        }
        None => sink(format_args!(
            "[dump]   thr=0x{h:x} no wait on this frame chain, cancels=+{cancels_new} ({cancels})"
        )),
    }
}
