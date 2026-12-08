//! The last SVC of each game thread, for the crash report.
//!
//! Always on: the SVC hook stores, for the calling thread, the SVC number, the caller (`lr`) and a process-wide
//! sequence number. The crash report ([`report`]) writes the last SVC of the faulting thread and the last SVC of
//! the whole process into `crash.log`, so a crash at start says what the game asked the kernel last.
//!
//! A thread is found by its TLS address: 0x200 apart for threads of one TLS page, so `(tls >> 9)` picks the first
//! slot to look at; most calls find their slot there. No lock and no allocation.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use kanso_svc::{mask_addr_39, svc_table};

const SLOTS: usize = 128;

pub(crate) struct Slot {
    tls: AtomicU64,
    svc: AtomicU32,
    lr: AtomicU64,
    seq: AtomicU64,
}

#[allow(clippy::declare_interior_mutable_const)]
const EMPTY: Slot = Slot {
    tls: AtomicU64::new(0),
    svc: AtomicU32::new(0),
    lr: AtomicU64::new(0),
    seq: AtomicU64::new(0),
};

/// The table: one slot per thread, filled on its first SVC.
pub(crate) struct LastSvcTable {
    slots: [Slot; SLOTS],
    seq: AtomicU64,
}

/// What [`LastSvcTable::last_of`] and [`LastSvcTable::last_any`] give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LastSvc {
    pub tls: u64,
    pub svc: u32,
    pub lr: u64,
    /// The process-wide number of this call (1 = the first SVC the hook saw).
    pub seq: u64,
}

impl LastSvcTable {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [EMPTY; SLOTS],
            seq: AtomicU64::new(0),
        }
    }

    fn slot(&self, tls: u64, insert: bool) -> Option<&Slot> {
        let start = (tls >> 9) as usize % SLOTS;
        for i in 0..SLOTS {
            let s = &self.slots[(start + i) % SLOTS];
            let cur = s.tls.load(Ordering::Acquire);
            if cur == tls {
                return Some(s);
            }
            if cur == 0 {
                if !insert {
                    return None;
                }
                match s
                    .tls
                    .compare_exchange(0, tls, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => return Some(s),
                    Err(other) if other == tls => return Some(s),
                    Err(_) => continue,
                }
            }
        }
        None
    }

    /// Notes SVC `svc`, called from `lr`, on the thread with TLS `tls`.
    pub(crate) fn note(&self, tls: u64, svc: u32, lr: u64) {
        if tls == 0 {
            return;
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let Some(s) = self.slot(tls, true) else {
            return;
        };
        s.svc.store(svc, Ordering::Relaxed);
        s.lr.store(lr, Ordering::Relaxed);
        s.seq.store(seq, Ordering::Release);
    }

    fn read(s: &Slot) -> Option<LastSvc> {
        let seq = s.seq.load(Ordering::Acquire);
        if seq == 0 {
            return None;
        }
        Some(LastSvc {
            tls: s.tls.load(Ordering::Relaxed),
            svc: s.svc.load(Ordering::Relaxed),
            lr: s.lr.load(Ordering::Relaxed),
            seq,
        })
    }

    /// The last SVC of the thread with TLS `tls`.
    pub(crate) fn last_of(&self, tls: u64) -> Option<LastSvc> {
        self.slot(tls, false).and_then(Self::read)
    }

    /// The last SVC of any thread.
    pub(crate) fn last_any(&self) -> Option<LastSvc> {
        self.slots
            .iter()
            .filter_map(Self::read)
            .max_by_key(|l| l.seq)
    }

    /// How many SVCs the hook saw.
    pub(crate) fn total(&self) -> u64 {
        self.seq.load(Ordering::Relaxed)
    }
}

static LAST: LastSvcTable = LastSvcTable::new();

/// Called by the SVC hook for each call, before the arms.
///
/// # Safety
/// `r` points to the saved register frame of `kanso_svc_dispatch` (`x0..x15, x17, x18, x29, x30`).
pub(crate) unsafe fn on_svc(r: *const u64, n: u32) {
    LAST.note(
        crate::ffi_switch::arm_get_tls() as u64,
        n,
        mask_addr_39(*r.add(19)),
    );
}

/// One `CRASH last_svc ...` line: `thread=this|any name=<Horizon name> n=0x<number> from=<module+offset>
/// since=<SVCs of the process after it>`.
fn line(
    sink: &mut dyn FnMut(core::fmt::Arguments<'_>),
    who: &str,
    l: &LastSvc,
    total: u64,
    from: &str,
) {
    sink(format_args!(
        "CRASH last_svc thread={who} name={} n=0x{:x} from={from} since={}",
        svc_table::svc_full_name(l.svc).to_str().unwrap_or("?"),
        l.svc,
        total.saturating_sub(l.seq)
    ));
}

/// Writes the last SVC of the calling (faulting) thread and the last SVC of the process to `sink`.
///
/// # Safety
/// Runs on the faulting thread in the crash report.
pub(crate) unsafe fn report(sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
    let total = LAST.total();
    let this = LAST.last_of(crate::ffi_switch::arm_get_tls() as u64);
    let any = LAST.last_any();
    let mut name = [0u8; 32];
    let mut from = |lr: u64| -> crate::prof::StackBuf<64> {
        let mut sb = crate::prof::StackBuf::<64>::new();
        let _ = match super::svc_find_module_copy(lr, &mut name) {
            Some((len, off)) => core::fmt::Write::write_fmt(
                &mut sb,
                format_args!(
                    "{}+0x{off:x}",
                    core::str::from_utf8(&name[..len]).unwrap_or("?")
                ),
            ),
            None => core::fmt::Write::write_fmt(&mut sb, format_args!("0x{lr:x}")),
        };
        sb
    };
    match this {
        Some(l) => {
            let f = from(l.lr);
            line(
                sink,
                "this",
                &l,
                total,
                core::str::from_utf8(f.as_bytes()).unwrap_or("?"),
            );
        }
        None => sink(format_args!(
            "CRASH last_svc thread=this none (no SVC through the hook)"
        )),
    }
    if let Some(l) = any.filter(|a| Some(a.seq) != this.map(|t| t.seq)) {
        let f = from(l.lr);
        line(
            sink,
            "any",
            &l,
            total,
            core::str::from_utf8(f.as_bytes()).unwrap_or("?"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_thread_keeps_its_own_last_call() {
        let t = LastSvcTable::new();
        t.note(0x1000_0200, 0x21, 0x8000_1000);
        t.note(0x1000_0400, 0x0B, 0x8000_2000);
        t.note(0x1000_0200, 0x18, 0x8000_1100);
        let a = t.last_of(0x1000_0200).map(|l| (l.svc, l.lr, l.seq));
        assert_eq!(a, Some((0x18, 0x8000_1100, 3)));
        let b = t.last_of(0x1000_0400).map(|l| (l.svc, l.seq));
        assert_eq!(b, Some((0x0B, 2)));
        assert_eq!(t.last_of(0x1000_0600), None);
        assert_eq!(t.last_any().map(|l| l.tls), Some(0x1000_0200));
        assert_eq!(t.total(), 3);
    }

    #[test]
    fn threads_that_hash_to_one_slot_both_fit() {
        let t = LastSvcTable::new();
        // 128 slots of 0x200: these two start at the same slot.
        let (a, b) = (0x2000_0000u64, 0x2000_0000u64 + (SLOTS as u64) * 0x200);
        t.note(a, 0x01, 1);
        t.note(b, 0x02, 2);
        assert_eq!(t.last_of(a).map(|l| l.svc), Some(0x01));
        assert_eq!(t.last_of(b).map(|l| l.svc), Some(0x02));
    }

    #[test]
    fn a_full_table_drops_new_threads_but_counts_their_calls() {
        let t = LastSvcTable::new();
        for i in 0..SLOTS as u64 {
            t.note(0x4000_0000 + i * 0x200, 0x0B, 0);
        }
        t.note(0x9000_0000, 0x21, 0);
        assert_eq!(t.last_of(0x9000_0000), None);
        assert_eq!(t.total(), SLOTS as u64 + 1);
    }

    #[test]
    fn tls_zero_is_not_a_thread() {
        let t = LastSvcTable::new();
        t.note(0, 0x21, 0);
        assert_eq!(t.last_any(), None);
    }

    #[test]
    fn report_line_has_the_fields_the_runner_reads() {
        let mut out = Vec::new();
        let l = LastSvc {
            tls: 1,
            svc: 0x21,
            lr: 0,
            seq: 5,
        };
        line(&mut |a| out.push(a.to_string()), "this", &l, 9, "main+0x10");
        assert_eq!(
            out,
            ["CRASH last_svc thread=this name=SendSyncRequest n=0x21 from=main+0x10 since=4"]
        );
    }
}
