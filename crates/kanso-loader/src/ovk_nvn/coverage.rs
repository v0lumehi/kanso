//! One entry point for every NVN function that Kanso does not implement.
//!
//! A game asks for NVN functions by name, and the SDK asks for every name at start-up. A shared stub for all missing
//! names could not tell which of them the game really calls. Here each name of the full NVN list
//! (`kanso_nvn::nvn_names`) has its own function. The first real call of a missing function logs its name once, and
//! a counter per name counts the calls, so a run can report the missing functions that a game used.
//!
//! The stubs take no arguments and use none, so the game's arguments and registers are not disturbed beyond the
//! normal AArch64 calling convention. The return value is 1 for names that contain "Initialize" (so a game sees the
//! call as a success) and 0 for the rest. A stub does not allocate: the counters are atomics in a static table, and
//! the log line is built on the stack by `log_rust`, the logging function that is safe on a game thread.

use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use kanso_nvn::nvn_names;

use crate::shims::core::log_rust;

/// The signature of every stub. The game calls it with its own arguments, which the stub ignores.
type Stub = unsafe extern "C" fn() -> u64;

/// The number of stub functions. It is a multiple of 256 that is not smaller than the NVN list.
pub const STUB_CAPACITY: usize = 768;

const _: () = assert!(nvn_names::COUNT <= STUB_CAPACITY);

/// How often the game called the stub of each name. Index = position of the name in the list.
static CALLS: [AtomicU32; STUB_CAPACITY] = [const { AtomicU32::new(0) }; STUB_CAPACITY];

/// The return value of each stub, found at its first call: 0 = not known yet, 1 = returns 0, 2 = returns 1.
static RETURNS: [AtomicU8; STUB_CAPACITY] = [const { AtomicU8::new(0) }; STUB_CAPACITY];

/// The stub for position `N` of the list. The generic argument gives each stub its own address.
unsafe extern "C" fn stub<const N: usize>() -> u64 {
    missing_call(N)
}

/// Counts one call of the missing function at `index`, logs its name at the first call, and gives the return value.
fn missing_call(index: usize) -> u64 {
    let Some(calls) = CALLS.get(index) else {
        return 0;
    };
    let mut before = calls.load(Ordering::Relaxed);
    while before != u32::MAX {
        match calls.compare_exchange_weak(before, before + 1, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => break,
            Err(now) => before = now,
        }
    }
    if before == 0 {
        announce(index);
    }
    return_value(index)
}

/// The value a missing function returns: 1 for an "Initialize" function, else 0. The name is searched once.
fn return_value(index: usize) -> u64 {
    let slot = &RETURNS[index];
    let known = slot.load(Ordering::Relaxed);
    if known != 0 {
        return u64::from(known - 1);
    }
    let one = nvn_names::name_at(index).is_some_and(|n| n.contains("Initialize"));
    slot.store(if one { 2 } else { 1 }, Ordering::Relaxed);
    u64::from(one)
}

/// Writes the log line for the first call of a missing function.
fn announce(index: usize) {
    #[cfg(test)]
    test_hooks::ANNOUNCED.lock().unwrap().push(index);
    let name = nvn_names::name_at(index).unwrap_or("<unknown>");
    log_rust(format_args!(
        "[ouncevk] NVN call to a function that is not implemented: {}",
        name
    ));
}

/// The address of the stub for `name`, or `None` when `name` is not in the NVN list.
pub fn stub_address(name: &str) -> Option<usize> {
    let index = nvn_names::index_of(name)?;
    STUBS.get(index).map(|&f| f as usize)
}

/// Calls `f(name, count)` for every missing function that the game called at least once. It does not allocate.
pub fn missing_calls(f: &mut dyn FnMut(&'static str, u32)) {
    for (index, name) in nvn_names::names().enumerate() {
        let count = CALLS[index].load(Ordering::Relaxed);
        if count != 0 {
            f(name, count);
        }
    }
}

/// Joins `B` rows of `A` stubs into one table of `C` stubs.
const fn join<const A: usize, const B: usize, const C: usize>(rows: [[Stub; A]; B]) -> [Stub; C] {
    assert!(A * B == C);
    let mut out = [stub::<0> as Stub; C];
    let mut r = 0;
    while r < B {
        let mut i = 0;
        while i < A {
            out[r * A + i] = rows[r][i];
            i += 1;
        }
        r += 1;
    }
    out
}

/// 16 stubs, from position `$b` on.
macro_rules! row16 {
    ($b:expr) => {
        [
            stub::<{ $b }> as Stub,
            stub::<{ $b + 1 }> as Stub,
            stub::<{ $b + 2 }> as Stub,
            stub::<{ $b + 3 }> as Stub,
            stub::<{ $b + 4 }> as Stub,
            stub::<{ $b + 5 }> as Stub,
            stub::<{ $b + 6 }> as Stub,
            stub::<{ $b + 7 }> as Stub,
            stub::<{ $b + 8 }> as Stub,
            stub::<{ $b + 9 }> as Stub,
            stub::<{ $b + 10 }> as Stub,
            stub::<{ $b + 11 }> as Stub,
            stub::<{ $b + 12 }> as Stub,
            stub::<{ $b + 13 }> as Stub,
            stub::<{ $b + 14 }> as Stub,
            stub::<{ $b + 15 }> as Stub,
        ]
    };
}

/// 256 stubs, from position `$b` on.
macro_rules! block256 {
    ($b:expr) => {
        join::<16, 16, 256>([
            row16!($b),
            row16!($b + 16),
            row16!($b + 32),
            row16!($b + 48),
            row16!($b + 64),
            row16!($b + 80),
            row16!($b + 96),
            row16!($b + 112),
            row16!($b + 128),
            row16!($b + 144),
            row16!($b + 160),
            row16!($b + 176),
            row16!($b + 192),
            row16!($b + 208),
            row16!($b + 224),
            row16!($b + 240),
        ])
    };
}

/// The stub functions. `STUBS[i]` is the entry point for the name at position `i` of the NVN list.
static STUBS: [Stub; STUB_CAPACITY] =
    join::<256, 3, STUB_CAPACITY>([block256!(0), block256!(256), block256!(512)]);

/// What the tests can see of the stubs.
#[cfg(test)]
mod test_hooks {
    use std::sync::Mutex;

    /// The positions whose first-call log line was requested, in order.
    pub static ANNOUNCED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str) -> u64 {
        let addr = stub_address(name).expect("name is in the list");
        let f: Stub = unsafe { core::mem::transmute::<usize, Stub>(addr) };
        unsafe { f() }
    }

    fn calls_of(name: &str) -> u32 {
        let mut n = 0;
        missing_calls(&mut |m, c| {
            if m == name {
                n = c;
            }
        });
        n
    }

    fn announced(name: &str) -> usize {
        let i = nvn_names::index_of(name).expect("name is in the list");
        test_hooks::ANNOUNCED
            .lock()
            .unwrap()
            .iter()
            .filter(|&&x| x == i)
            .count()
    }

    #[test]
    fn table_is_sized_for_the_list() {
        assert_eq!(STUBS.len(), STUB_CAPACITY);
        assert!(nvn_names::COUNT <= STUB_CAPACITY);
        assert!(
            STUB_CAPACITY - nvn_names::COUNT < 256,
            "the table is larger than needed"
        );
    }

    #[test]
    fn every_name_has_its_own_address() {
        let mut seen = std::collections::BTreeSet::new();
        for n in nvn_names::names() {
            let a = stub_address(n).unwrap();
            assert!(seen.insert(a), "two names share a stub: {n}");
        }
        assert_eq!(stub_address("nvnNotAFunction"), None);
    }

    #[test]
    fn stub_returns_zero_counts_and_logs_once() {
        let name = "nvnCommandBufferSetPatchSize";
        assert_eq!(calls_of(name), 0);
        assert_eq!(call(name), 0);
        assert_eq!(call(name), 0);
        assert_eq!(call(name), 0);
        assert_eq!(calls_of(name), 3);
        assert_eq!(announced(name), 1);
    }

    #[test]
    fn initialize_stub_returns_one() {
        let name = "nvnDlssNetworkInitialize";
        assert_eq!(call(name), 1);
        assert_eq!(call(name), 1);
        assert_eq!(calls_of(name), 2);
        assert_eq!(announced(name), 1);
    }

    #[test]
    fn other_names_stay_unseen() {
        let name = "nvnDlssNetworkResize";
        assert_eq!(calls_of(name), 0);
        assert_eq!(announced(name), 0);
    }
}
