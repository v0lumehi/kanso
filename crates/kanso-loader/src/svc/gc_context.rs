//! `GetThreadContext3` for the game: a thread that runs on one of Kanso's own stacks is reported at the sp of the
//! game code that called into Kanso.
//!
//! Unity's collector pauses every thread (`SetThreadActivity`), reads its context and scans its stack from the sp up
//! to the top of the thread's stack. A thread paused in an SVC that Kanso handles, or in a Vulkan or nvdrv call, has
//! its sp on a stack in the loader's image (`entry_asm.rs`, `nvdrv`). A scan from there runs through unmapped memory:
//! Ori and the Will of the Wisps died with a data abort while its main thread paused the others (runs
//! 2026-12-11-ori2 .. ori4).
//!
//! Every Kanso stack keeps the caller's sp in its top 16 bytes, and the caller's x19..x28 are stored on the caller's
//! stack before the switch, so the scan from the caller's sp also sees the registers that Kanso's code may have
//! replaced.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::bootwd::{get_thread_context3, ThreadContext};

/// One of Kanso's own stacks: `slots` stacks of the same size, one after the other, from `lo`.
#[derive(Clone, Copy)]
pub(crate) struct KansoStack {
    pub(crate) lo: u64,
    pub(crate) len: u64,
    pub(crate) slot: u64,
}

impl KansoStack {
    /// The top of the stack that holds `sp`, when `sp` is on one.
    fn top_of(&self, sp: u64) -> Option<u64> {
        if self.slot == 0 || sp < self.lo || sp >= self.lo + self.len {
            return None;
        }
        Some(self.lo + ((sp - self.lo) / self.slot + 1) * self.slot)
    }
}

/// How many Kanso stacks can be nested (an SVC stack, then a Vulkan call on the big stack, ...).
const MAX_NESTING: usize = 4;

/// The sp of the game code under `sp`: while `sp` is on a Kanso stack, follow the caller's sp kept in the top 16
/// bytes of that stack. `read` reads a word, `None` when it cannot. `sp` itself when it is not on a Kanso stack.
pub(crate) fn game_sp(sp: u64, stacks: &[KansoStack], read: impl Fn(u64) -> Option<u64>) -> u64 {
    let mut sp = sp;
    for _ in 0..MAX_NESTING {
        let Some(top) = stacks.iter().find_map(|s| s.top_of(sp)) else {
            return sp;
        };
        match read(top - 16) {
            Some(caller) if caller != 0 => sp = caller,
            _ => return sp,
        }
    }
    sp
}

/// Kanso's own stacks in this process.
fn kanso_stacks() -> [KansoStack; 3] {
    use crate::svc::entry_asm::{kanso_nvk_stack, kanso_own_stacks, kanso_own_used};
    let own_lo = core::ptr::addr_of!(kanso_own_stacks) as u64;
    let own_len = core::mem::size_of_val(unsafe { &*core::ptr::addr_of!(kanso_own_stacks) }) as u64;
    let own_slots = core::mem::size_of_val(unsafe { &*core::ptr::addr_of!(kanso_own_used) }) as u64;
    let big_lo = core::ptr::addr_of!(kanso_nvk_stack) as u64;
    let big_len = core::mem::size_of_val(unsafe { &*core::ptr::addr_of!(kanso_nvk_stack) }) as u64;
    let (svc_lo, svc_len) = crate::nvdrv::service_stack_range();
    [
        KansoStack { lo: own_lo, len: own_len, slot: own_len / own_slots.max(1) },
        KansoStack { lo: big_lo, len: big_len, slot: big_len },
        KansoStack { lo: svc_lo, len: svc_len, slot: svc_len },
    ]
}

static REPORTED: AtomicU32 = AtomicU32::new(0);

/// The game's `svcGetThreadContext3(out, handle)`: the kernel's answer, with the sp of a thread on a Kanso stack
/// replaced by the game's.
///
/// # Safety
/// `out` is the game's buffer of 0x320 bytes (the kernel checks it).
pub(crate) unsafe fn get_context_for_game(out: *mut ThreadContext, handle: u32) -> u32 {
    let rc = get_thread_context3(out, handle);
    if rc != 0 || out.is_null() {
        return rc;
    }
    let sp = (*out).sp;
    let fixed = game_sp(sp, &kanso_stacks(), |a| Some(core::ptr::read_volatile(a as usize as *const u64)));
    if fixed != sp {
        (*out).sp = fixed;
        if REPORTED.fetch_add(1, Ordering::Relaxed) < 8 {
            crate::shims::core::log_rust_try(format_args!(
                "[svc] GetThreadContext3: thread 0x{:x} is on a Kanso stack, sp 0x{:x} reported as 0x{:x}",
                handle, sp, fixed
            ));
        }
    }
    rc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A thread paused on a Kanso stack is reported at the game's sp, also through two nested Kanso stacks (an SVC
    /// stack, then the big Vulkan stack). Ori and the Will of the Wisps died when the collector scanned from a sp on
    /// a Kanso stack.
    #[test]
    fn a_thread_on_a_kanso_stack_is_reported_at_the_game_sp() {
        let own = KansoStack { lo: 0x10_0000, len: 4 * 0x1_0000, slot: 0x1_0000 };
        let big = KansoStack { lo: 0x80_0000, len: 0x10_0000, slot: 0x10_0000 };
        let stacks = [own, big];
        let game = 0x2a_bf92_5040u64;
        // Slot 2 of the SVC stacks keeps the game's sp; the big stack keeps a sp on slot 2.
        let read = |a: u64| match a {
            x if x == 0x10_0000 + 3 * 0x1_0000 - 16 => Some(game),
            x if x == 0x90_0000 - 16 => Some(0x10_0000 + 2 * 0x1_0000 + 0x800),
            _ => None,
        };
        assert_eq!(game_sp(0x10_0000 + 2 * 0x1_0000 + 0x100, &stacks, read), game);
        assert_eq!(game_sp(0x80_0000 + 0x4000, &stacks, read), game, "nested stacks");
        assert_eq!(game_sp(game, &stacks, read), game, "a sp on the game's stack stays");
        assert_eq!(game_sp(0x10_0000 + 0x100, &stacks, read), 0x10_0000 + 0x100, "unreadable top: sp stays");
    }
}
