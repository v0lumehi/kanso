//! Entry points for the Vulkan functions that Kanso does not wrap one by one.
//!
//! `vkGetInstanceProcAddr` and `vkGetDeviceProcAddr` give the game Kanso's own wrapper where one exists
//! (`pass.rs`, `pass_cmds.rs`). For every other name the driver's function was given to the game as it is. The
//! game then calls the driver on its own thread data: no shim lock, no libnx thread data. The driver's first
//! `malloc` goes to newlib, whose `__getreent` finds no libnx thread data and aborts with `LibnxError_BadReent`
//! (0x1959). Minecraft for Nintendo Switch asks for about 500 Vulkan names this way; its first
//! `vkCmdCopyQueryPoolResults` builds a meta shader in the driver and aborts there (run 2026-12-10-minecraft11:
//! `nvk_CmdCopyQueryPoolResults -> nir_builder_init_simple_shader -> ralloc -> malloc -> __getreent`).
//!
//! [`guard`] gives such a function a jump point of its own instead. A jump point puts its slot number into `x16`
//! and goes to `kanso_vk_guard_entry`. That saves the argument registers (`x0`-`x8`, `q0`-`q7`) and the caller's
//! stack pointer in a [`GuardFrame`], and calls [`kanso_vk_guard_call`]. That takes the shim lock (which also puts
//! the host's thread data in place) and calls the driver on the big driver stack, with the caller's first eight
//! stack arguments copied (Vulkan functions have at most 11 integer arguments). The return registers go back the
//! same way.
//!
//! A function that waits (`vkWaitSemaphores`, `vkWaitForPresentKHR`) does not wait under the shim lock: the jump
//! point asks with a timeout of 0 and sleeps outside the lock between tries, as `vkWaitForFences` does in `pass.rs`.
//!
//! The first call through each jump point logs the function's name: the log then lists the unwrapped Vulkan
//! functions a game really uses.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq, svcSleepThread};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust_locked};
use crate::vk_ffi::VK_TIMEOUT;

/// Number of jump points.
pub const SLOTS: usize = 1024;
/// Bytes of one jump point (`movz x16, #n; b kanso_vk_guard_entry`).
const THUNK_BYTES: usize = 8;
/// Bytes kept of each function name for the log.
const NAME_BYTES: usize = 64;
/// No timeout argument (a function that does not wait).
const NO_WAIT: u8 = 0xFF;

static TARGETS: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
static WAIT_ARG: [AtomicU8; SLOTS] = [const { AtomicU8::new(NO_WAIT) }; SLOTS];
static CALLED: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];
static NEXT: AtomicUsize = AtomicUsize::new(0);
static FULL_LOGGED: AtomicBool = AtomicBool::new(false);
/// The names, written once per slot before the slot is published by [`TARGETS`].
static mut NAMES: [[u8; NAME_BYTES]; SLOTS] = [[0; NAME_BYTES]; SLOTS];

/// The registers of one call through a jump point. `kanso_vk_guard_entry` relies on these offsets.
#[repr(C)]
pub struct GuardFrame {
    fp_lr: [u64; 2],
    /// `x0`-`x7`; after the call `x[0]` and `x[1]` are the return registers.
    x: [u64; 8],
    /// `x8`, the indirect result register.
    x8: u64,
    /// The slot number on entry; [`kanso_vk_guard_call`] puts the driver's function here for the call.
    slot: u64,
    /// `q0`-`q7`; after the call `q[0]`-`q[3]` are the return registers.
    q: [[u64; 2]; 8],
    /// The caller's stack pointer: its stack arguments start here.
    caller_sp: u64,
    _pad: u64,
}

const _: () = assert!(core::mem::size_of::<GuardFrame>() == 240);
const _: () = assert!(core::mem::offset_of!(GuardFrame, x) == 16);
const _: () = assert!(core::mem::offset_of!(GuardFrame, x8) == 80);
const _: () = assert!(core::mem::offset_of!(GuardFrame, slot) == 88);
const _: () = assert!(core::mem::offset_of!(GuardFrame, q) == 96);
const _: () = assert!(core::mem::offset_of!(GuardFrame, caller_sp) == 224);

/// The argument register that holds the timeout, for the Vulkan functions that wait.
fn wait_arg(name: &[u8]) -> u8 {
    match name {
        // (device, pWaitInfo, timeout)
        b"vkWaitSemaphores" | b"vkWaitSemaphoresKHR" => 2,
        // (device, swapchain, presentId, timeout)
        b"vkWaitForPresentKHR" | b"vkWaitForPresent2KHR" => 3,
        _ => NO_WAIT,
    }
}

/// The slot of `target`: the slot it already has, or a new one. `None` when all slots are taken. Callers hold the
/// shim lock, so two callers never take a slot at the same time.
fn slot_for(target: usize, name: &[u8]) -> Option<usize> {
    let used = NEXT.load(Ordering::Acquire).min(SLOTS);
    if let Some(i) = (0..used).find(|&i| TARGETS[i].load(Ordering::Acquire) == target) {
        return Some(i);
    }
    if used >= SLOTS {
        return None;
    }
    let n = name.len().min(NAME_BYTES - 1);
    // SAFETY: slot `used` is not yet published (NEXT and TARGETS are written after), and callers hold the shim
    // lock, so nobody else writes or reads this row now.
    unsafe {
        let row = &mut *core::ptr::addr_of_mut!(NAMES[used]);
        row[..n].copy_from_slice(&name[..n]);
        row[n..].fill(0);
    }
    WAIT_ARG[used].store(wait_arg(name), Ordering::Relaxed);
    TARGETS[used].store(target, Ordering::Release);
    NEXT.store(used + 1, Ordering::Release);
    Some(used)
}

/// The function to give the game for the driver's function `target` named `name`: a jump point that calls it under
/// the shim lock, or `target` itself when it is null or all jump points are taken. Callers hold the shim lock.
pub fn guard(name: &[u8], target: usize) -> usize {
    if target == 0 {
        return 0;
    }
    match slot_for(target, name) {
        Some(slot) => thunk_base() + slot * THUNK_BYTES,
        None => {
            if !FULL_LOGGED.swap(true, Ordering::Relaxed) {
                log_rust_locked(format_args!(
                    "[vk-guard] all {} entry points taken: {} goes to the driver without the shim lock",
                    SLOTS,
                    core::str::from_utf8(name).unwrap_or("?")
                ));
            }
            target
        }
    }
}

/// The driver's function behind a jump point, or `None` for another address.
pub fn target_of(addr: usize) -> Option<usize> {
    let off = addr.checked_sub(thunk_base())?;
    if off % THUNK_BYTES != 0 || off / THUNK_BYTES >= NEXT.load(Ordering::Acquire).min(SLOTS) {
        return None;
    }
    Some(TARGETS[off / THUNK_BYTES].load(Ordering::Acquire))
}

fn name_of(slot: usize) -> &'static str {
    // SAFETY: the row of a published slot is no longer written.
    let row = unsafe { &*core::ptr::addr_of!(NAMES[slot]) };
    let n = row.iter().position(|&b| b == 0).unwrap_or(NAME_BYTES);
    core::str::from_utf8(&row[..n]).unwrap_or("?")
}

/// Whether the stack pointer is on the big driver stack already (a call from Kanso's own code on that stack).
fn on_big_stack() -> bool {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let sp: usize;
        // SAFETY: reads the stack pointer only.
        unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags)) };
        let base = core::ptr::addr_of!(crate::svc::kanso_nvk_stack) as usize;
        sp >= base && sp <= base + (1 << 20)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        false
    }
}

/// Calls the driver for `f` with the shim lock held.
unsafe fn invoke_locked(f: *mut GuardFrame) {
    let g = kanso_shims_tls_enter();
    if on_big_stack() {
        kanso_vk_guard_invoke(f as *mut c_void);
    } else {
        crate::svc::kanso_call_on_big_stack(kanso_vk_guard_invoke, f as *mut c_void);
    }
    kanso_shims_tls_exit(g);
}

/// Called by `kanso_vk_guard_entry` with the registers of one call through a jump point.
///
/// # Safety
/// `f` is the frame `kanso_vk_guard_entry` filled; its slot was published by [`guard`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_vk_guard_call(f: *mut GuardFrame) {
    let slot = ((*f).slot as usize).min(SLOTS - 1);
    (*f).slot = TARGETS[slot].load(Ordering::Acquire) as u64;
    if !CALLED[slot].swap(true, Ordering::Relaxed) {
        let g = kanso_shims_tls_enter();
        log_rust_locked(format_args!("[vk-guard] first call: {} (no wrapper of its own)", name_of(slot)));
        kanso_shims_tls_exit(g);
    }
    let arg = WAIT_ARG[slot].load(Ordering::Relaxed) as usize;
    if arg >= 8 {
        invoke_locked(f);
        return;
    }
    // A function that waits: ask with a timeout of 0, sleep between tries without the shim lock.
    let x = (*f).x;
    let x8 = (*f).x8;
    let q = (*f).q;
    let timeout = x[arg];
    let freq = arm_get_system_tick_freq();
    let start = arm_get_system_tick();
    for tries in 0u32.. {
        (*f).x = x;
        (*f).x[arg] = 0;
        (*f).x8 = x8;
        (*f).q = q;
        invoke_locked(f);
        if (*f).x[0] as u32 as i32 != VK_TIMEOUT || timeout == 0 {
            return;
        }
        if timeout != u64::MAX && freq > 0 {
            let el_ns = arm_get_system_tick().saturating_sub(start).saturating_mul(1_000_000_000) / freq;
            if el_ns >= timeout {
                return;
            }
        }
        svcSleepThread(if tries < 16 { 0 } else { 50_000 });
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .text.kanso_vk_guard_thunks, "ax", %progbits
    .balign 8
    .global kanso_vk_guard_thunks
    .type kanso_vk_guard_thunks, %function
kanso_vk_guard_thunks:
    .set n, 0
    .rept {slots}
    movz x16, #n
    b kanso_vk_guard_entry
    .set n, n + 1
    .endr

    .section .text.kanso_vk_guard_entry, "ax", %progbits
    .balign 4
    .global kanso_vk_guard_entry
    .type kanso_vk_guard_entry, %function
kanso_vk_guard_entry:
    sub sp, sp, #240
    stp x29, x30, [sp]
    mov x29, sp
    stp x0, x1, [sp, #16]
    stp x2, x3, [sp, #32]
    stp x4, x5, [sp, #48]
    stp x6, x7, [sp, #64]
    stp x8, x16, [sp, #80]
    stp q0, q1, [sp, #96]
    stp q2, q3, [sp, #128]
    stp q4, q5, [sp, #160]
    stp q6, q7, [sp, #192]
    add x9, sp, #240
    str x9, [sp, #224]
    mov x0, sp
    bl {call}
    ldp x0, x1, [sp, #16]
    ldp q0, q1, [sp, #96]
    ldp q2, q3, [sp, #128]
    ldp x29, x30, [sp]
    add sp, sp, #240
    ret

    .section .text.kanso_vk_guard_invoke, "ax", %progbits
    .balign 4
    .global kanso_vk_guard_invoke
    .type kanso_vk_guard_invoke, %function
kanso_vk_guard_invoke:
    stp x29, x30, [sp, #-32]!
    mov x29, sp
    str x19, [sp, #16]
    mov x19, x0
    sub sp, sp, #64
    ldr x9, [x19, #224]
    ldp x10, x11, [x9, #0]
    stp x10, x11, [sp, #0]
    ldp x10, x11, [x9, #16]
    stp x10, x11, [sp, #16]
    ldp x10, x11, [x9, #32]
    stp x10, x11, [sp, #32]
    ldp x10, x11, [x9, #48]
    stp x10, x11, [sp, #48]
    ldp q0, q1, [x19, #96]
    ldp q2, q3, [x19, #128]
    ldp q4, q5, [x19, #160]
    ldp q6, q7, [x19, #192]
    ldp x0, x1, [x19, #16]
    ldp x2, x3, [x19, #32]
    ldp x4, x5, [x19, #48]
    ldp x6, x7, [x19, #64]
    ldr x8, [x19, #80]
    ldr x16, [x19, #88]
    blr x16
    stp x0, x1, [x19, #16]
    stp q0, q1, [x19, #96]
    stp q2, q3, [x19, #128]
    add sp, sp, #64
    ldr x19, [sp, #16]
    ldp x29, x30, [sp], #32
    ret
    "#,
    slots = const SLOTS,
    call = sym kanso_vk_guard_call,
);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe extern "C" {
    static kanso_vk_guard_thunks: [u8; SLOTS * THUNK_BYTES];
    fn kanso_vk_guard_invoke(f: *mut c_void);
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn thunk_base() -> usize {
    core::ptr::addr_of!(kanso_vk_guard_thunks) as usize
}

/// On the host the jump points are a block of memory with the same layout, so tests can check the addresses.
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
static HOST_THUNKS: [u64; SLOTS] = [0; SLOTS];

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
fn thunk_base() -> usize {
    HOST_THUNKS.as_ptr() as usize
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
unsafe extern "C" fn kanso_vk_guard_invoke(_f: *mut c_void) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The game must not get the driver's own function for a name Kanso does not wrap: called on the game's
    /// thread data, the driver's `malloc` aborts with `LibnxError_BadReent` (Minecraft for Nintendo Switch,
    /// `vkCmdCopyQueryPoolResults`, run 2026-12-10-minecraft11).
    #[test]
    fn an_unwrapped_driver_function_gets_a_jump_point() {
        let target = 0x1234_5670usize;
        let a = guard(b"vkCmdCopyQueryPoolResults", target);
        assert_ne!(a, target);
        assert_eq!(target_of(a), Some(target));
        assert_eq!(guard(b"vkCmdCopyQueryPoolResults", target), a, "the same function keeps its jump point");
        let b = guard(b"vkCmdFillBuffer", target + 0x40);
        assert_ne!(b, a);
        assert_eq!(target_of(b), Some(target + 0x40));
        assert_eq!(guard(b"vkCmdFillBuffer", 0), 0, "a name the driver does not know stays null");
        assert_eq!(target_of(target), None);
    }

    #[test]
    fn the_functions_that_wait_name_their_timeout_argument() {
        assert_eq!(wait_arg(b"vkWaitSemaphores"), 2);
        assert_eq!(wait_arg(b"vkWaitSemaphoresKHR"), 2);
        assert_eq!(wait_arg(b"vkWaitForPresentKHR"), 3);
        assert_eq!(wait_arg(b"vkCmdCopyQueryPoolResults"), NO_WAIT);
    }
}
