//! Crash capture for game code.
//!
//! The kernel sends every CPU exception of the process to the process entry: the
//! homebrew loader's image (hbloader). Its exception path loads a function pointer
//! from its own data segment and branches to it with the kernel's `x0`/`x1`
//! (`adrp x7, slot; ldr x7, [x7, #off]; cbz x7, abort; br x7`). By default the
//! pointer names libounce's entry, whose libnx exception path ends in
//! `svcReturnFromException(0xF801)` before our handler logs anything.
//!
//! [`install`] points that slot at [`kanso_exc_entry`] (assembly below), which
//! saves the full context into a [`ThreadExceptionDump`], switches the faulting
//! thread to a dedicated exception stack and calls [`kanso_exc_report`] there. It never
//! calls `svcReturnFromException`: on Switch 2 that call ends the process at once, with
//! no report (run 2026-12-09-totk8).
//! The report logs the fault, the faulting thread's backtrace and every other game
//! thread's position. In debug mode (`sdmc:/kanso/debug` exists) the faulting
//! thread is parked instead of ending the process, so the USB debug server keeps
//! running and the state can be inspected; otherwise the process exits.
//!
//! The report goes to `crash.log` in the run folder (`shims::run_logs`). Its lines start with `CRASH`; the
//! runner on the Mac reads `CRASH ... pc=`, `CRASH bt=[...]` and `CRASH last_svc ...`.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::ffi_switch::{close, fsync, open, write, O_CREAT, O_TRUNC, O_WRONLY};
use crate::ffi_switch::{
    svcExitProcess, svcQueryMemory, svcSleepThread, MemoryInfo, ThreadExceptionDump,
};
use crate::shims::core::kanso_shims_force_restore_tls;
use crate::svc::format_backtrace;

const _: () = assert!(core::mem::size_of::<ThreadExceptionDump>() == 0x340);
const _: () = assert!(core::mem::offset_of!(ThreadExceptionDump, cpu_gprs) == 0x10);
const _: () = assert!(core::mem::offset_of!(ThreadExceptionDump, fp) == 0xF8);
const _: () = assert!(core::mem::offset_of!(ThreadExceptionDump, pc) == 0x110);
const _: () = assert!(core::mem::offset_of!(ThreadExceptionDump, fpu_gprs) == 0x120);
const _: () = assert!(core::mem::offset_of!(ThreadExceptionDump, pstate) == 0x320);
const _: () = assert!(core::mem::offset_of!(ThreadExceptionDump, far) == 0x330);

/// Park the faulting thread instead of exiting (set by debug mode).
pub static KEEP_ALIVE: AtomicBool = AtomicBool::new(false);
/// Address of the hbloader slot we took over, and the value it held before.
pub static HOOK_SLOT: AtomicU64 = AtomicU64::new(0);
pub static HOOK_PREV: AtomicU64 = AtomicU64::new(0);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .bss.kanso_exc, "aw", %nobits
    .balign 16
    .global kanso_exc_dump
kanso_exc_dump:
    .space 0x340
    .balign 16
kanso_exc_stack:
    .space 0x20000
kanso_exc_stack_top:
    .balign 16
kanso_exc_park_stack:
    .space 0x1000
kanso_exc_park_stack_top:
    .global kanso_exc_busy
kanso_exc_busy:
    .space 8
    .global kanso_exc_stage
kanso_exc_stage:
    .space 8
    .global kanso_exc_hold
kanso_exc_hold:
    .space 8

    .section .text.kanso_exc, "ax", %progbits
    .balign 16
    // x0 = exception type, x1 = kernel exception frame:
    //   x0..x8 (0x48), lr (+0x48), sp (+0x50), pc (+0x58), psr/afsr0/afsr1/esr (+0x60), far (+0x70).
    // x9..x29 still hold the faulting thread's values. The frame is only read: the report runs in
    // this entry and does not go back to the kernel (see below).
    .global kanso_exc_entry
    .type kanso_exc_entry, %function
kanso_exc_entry:
    adrp x2, kanso_exc_stage
    mov w3, #1
    str w3, [x2, :lo12:kanso_exc_stage]
    // Measurement (sdmc:/kanso/exc_hold): stop here, so the watchdog logs that the entry was reached.
    adrp x2, kanso_exc_hold
    ldr x3, [x2, :lo12:kanso_exc_hold]
    cbnz x3, 7f
    cbz x1, 9f
    // Only one thread reports; any other faulting thread is parked.
    adrp x2, kanso_exc_busy
    add x2, x2, :lo12:kanso_exc_busy
1:  ldaxr x3, [x2]
    cbnz x3, 8f
    mov x3, #1
    stlxr w4, x3, [x2]
    cbnz w4, 1b

    adrp x2, kanso_exc_dump
    add x2, x2, :lo12:kanso_exc_dump
    mov x5, x2
    str w0, [x2], #4
    str wzr, [x2], #4
    str wzr, [x2], #4
    str wzr, [x2], #4
    ldp x3, x4, [x1], #16
    stp x3, x4, [x2], #16
    ldp x3, x4, [x1], #16
    stp x3, x4, [x2], #16
    ldp x3, x4, [x1], #16
    stp x3, x4, [x2], #16
    ldp x3, x4, [x1], #16
    stp x3, x4, [x2], #16
    ldr x3, [x1], #8
    str x3, [x2], #8
    str x9, [x2], #8
    stp x10, x11, [x2], #16
    stp x12, x13, [x2], #16
    stp x14, x15, [x2], #16
    stp x16, x17, [x2], #16
    stp x18, x19, [x2], #16
    stp x20, x21, [x2], #16
    stp x22, x23, [x2], #16
    stp x24, x25, [x2], #16
    stp x26, x27, [x2], #16
    str x28, [x2], #8
    str x29, [x2], #8
    ldr x3, [x1], #8
    str x3, [x2], #8
    ldr x3, [x1], #8
    str x3, [x2], #8
    ldr x3, [x1], #8
    str x3, [x2], #8
    str xzr, [x2], #8
    stp q0, q1, [x2], #32
    stp q2, q3, [x2], #32
    stp q4, q5, [x2], #32
    stp q6, q7, [x2], #32
    stp q8, q9, [x2], #32
    stp q10, q11, [x2], #32
    stp q12, q13, [x2], #32
    stp q14, q15, [x2], #32
    stp q16, q17, [x2], #32
    stp q18, q19, [x2], #32
    stp q20, q21, [x2], #32
    stp q22, q23, [x2], #32
    stp q24, q25, [x2], #32
    stp q26, q27, [x2], #32
    stp q28, q29, [x2], #32
    stp q30, q31, [x2], #32
    ldr w3, [x1], #4
    str w3, [x2], #4
    ldr w3, [x1], #4
    str w3, [x2], #4
    ldr w3, [x1], #4
    str w3, [x2], #4
    ldr w3, [x1], #4
    str w3, [x2], #4
    ldr x3, [x1], #8
    str x3, [x2], #8
    adrp x2, kanso_exc_stage
    mov w3, #2
    str w3, [x2, :lo12:kanso_exc_stage]
    // The report runs here, in the exception entry, on its own stack, and never returns to the kernel:
    // on Switch 2, svcReturnFromException ends the process at once (run 2026-12-09-totk8).
    adrp x0, kanso_exc_dump
    add x0, x0, :lo12:kanso_exc_dump
    adrp x4, kanso_exc_stack_top
    add x4, x4, :lo12:kanso_exc_stack_top
    mov sp, x4
    b kanso_exc_return

    // Busy: this thread goes to the park loop on the shared park stack (the loop does not use the stack).
8:  clrex
    adrp x2, kanso_exc_stage
    mov w3, #9
    str w3, [x2, :lo12:kanso_exc_stage]
    adrp x4, kanso_exc_park_stack_top
    add x4, x4, :lo12:kanso_exc_park_stack_top
    mov sp, x4
    b kanso_exc_park
    // No kernel frame: nothing to report; end the process.
9:  svc 0x07
7:  mvn x0, xzr
    lsr x0, x0, #1
    svc 0x0b
    b 7b

    .type kanso_exc_return, %function
kanso_exc_return:
    // x0 = &kanso_exc_dump, sp = kanso_exc_stack_top (set by kanso_exc_entry)
    adrp x2, kanso_exc_stage
    mov w3, #3
    str w3, [x2, :lo12:kanso_exc_stage]
    mov x29, xzr
    mov x30, xzr
    bl kanso_exc_report
    b kanso_exc_park

    .type kanso_exc_park, %function
kanso_exc_park:
    mvn x0, xzr
    lsr x0, x0, #1
    svc 0x0b
    b kanso_exc_park
"#
);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe extern "C" {
    fn kanso_exc_entry();
    static kanso_exc_stage: core::sync::atomic::AtomicU32;
    static kanso_exc_hold: core::sync::atomic::AtomicU64;
}

/// The value in the hook slot now and whether it still names the crash entry. `None` without a hook.
/// A slot that something else overwrote sends the next fault to that value: the process then ends
/// without a report.
pub fn hook_check() -> Option<(u64, bool)> {
    let slot = HOOK_SLOT.load(Ordering::Relaxed);
    if slot == 0 {
        return None;
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        let v = core::ptr::read_volatile(slot as *const u64);
        Some((v, v == kanso_exc_entry as usize as u64))
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        None
    }
}

/// How far the last exception got: 1 entry, 2 resumed to report, 3 report stack, 4 TLS,
/// 5 crash.log opened, 6 first line written, 7 report done, 9 second fault parked.
pub fn stage() -> u32 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        return kanso_exc_stage.load(Ordering::Acquire);
    }
    #[allow(unreachable_code)]
    0
}

fn set_stage(_s: u32) {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        kanso_exc_stage.store(_s, Ordering::Release);
    }
}

/// Decodes `adrp xN, page` at `pc`; returns the page address.
fn decode_adrp(pc: u64, w: u32) -> Option<(u32, u64)> {
    if w & 0x9F00_0000 != 0x9000_0000 {
        return None;
    }
    let immlo = u64::from((w >> 29) & 3);
    let immhi = u64::from((w >> 5) & 0x7_FFFF);
    let imm = ((immhi << 2) | immlo) << 12;
    // sign-extend the 33-bit offset
    let off = ((imm << 31) as i64 >> 31) as u64;
    Some((w & 0x1F, (pc & !0xFFF).wrapping_add(off)))
}

/// Finds the exception-forward slot in the entry module image at `base`
/// (the instruction words are read through `read`).
pub fn find_hook_slot(base: u64, read: impl Fn(u64) -> u32) -> Option<u64> {
    // crt0: cmp x0, #0; ccmn x1, #1, #4, ne; b.eq start; b exception_entry
    if read(base + 0x80) != 0xF100_001F || read(base + 0x84) != 0xBA41_1824 {
        return None;
    }
    let b = read(base + 0x8C);
    if b & 0xFC00_0000 != 0x1400_0000 {
        return None;
    }
    let off = (((b & 0x03FF_FFFF) << 6) as i32 >> 4) as i64;
    let entry = (base + 0x8C).wrapping_add(off as u64);
    let (rd, page) = decode_adrp(entry, read(entry))?;
    let ldr = read(entry + 4);
    // ldr xRd, [xRd, #imm12*8]
    if ldr & 0xFFC0_0000 != 0xF940_0000 || ldr & 0x1F != rd || (ldr >> 5) & 0x1F != rd {
        return None;
    }
    let cbz = read(entry + 8);
    let br = read(entry + 12);
    if cbz & 0xFF00_001F != 0xB400_0000 | rd || br != 0xD61F_0000 | (rd << 5) {
        return None;
    }
    Some(page + u64::from((ldr >> 10) & 0xFFF) * 8)
}

/// Takes over the entry module's exception-forward slot. Returns the slot address.
///
/// # Safety
/// Call once from the loader's main thread before the hand-off.
pub unsafe fn install() -> Option<u64> {
    // The process entry is the lowest executable CodeStatic (type 3) image.
    let mut addr = 0u64;
    let mut base = None;
    for _ in 0..512 {
        let mut mi = MemoryInfo::default();
        let mut pi = 0u32;
        if svcQueryMemory(&mut mi, &mut pi, addr) != 0 || mi.size == 0 {
            break;
        }
        if mi.type_ & 0xFF == 3 && mi.perm & 5 == 5 {
            base = Some(mi.addr);
            break;
        }
        let next = mi.addr.wrapping_add(mi.size);
        if next <= addr {
            break;
        }
        addr = next;
    }
    let base = base?;
    let slot = find_hook_slot(base, |a| core::ptr::read_volatile(a as *const u32))?;
    let mut mi = MemoryInfo::default();
    let mut pi = 0u32;
    if svcQueryMemory(&mut mi, &mut pi, slot) != 0 || mi.perm & 3 != 3 {
        return None;
    }
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let p = slot as *mut u64;
        HOOK_PREV.store(core::ptr::read_volatile(p), Ordering::Relaxed);
        core::ptr::write_volatile(p, kanso_exc_entry as usize as u64);
        HOOK_SLOT.store(slot, Ordering::Relaxed);
        if crate::nso_loader::file_exists_non_dir("sdmc:/kanso/exc_hold") {
            kanso_exc_hold.store(1, Ordering::Release);
        }
    }
    Some(slot)
}

const fn exc_kind(desc: u32) -> &'static str {
    match desc {
        0x000 => "InstructionAbort",
        0x001 => "MisalignedPC",
        0x002 => "MisalignedSP",
        0x003 => "SError",
        0x004 => "BadSVC",
        0x100 => "DataAbort",
        0x101 => "FpuException",
        0x102 => "InvalidSystemRegister",
        0x103 => "UndefinedInstruction",
        0x104 => "Breakpoint",
        _ => "?",
    }
}

/// Logs the fault and either parks the thread (debug mode) or ends the process.
///
/// # Safety
/// Only entered from `kanso_exc_return` on the exception stack with the saved dump.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kanso_exc_report(d: *mut ThreadExceptionDump) -> ! {
    kanso_shims_force_restore_tls();
    set_stage(4);
    // Test mode: mark the end as a crash now, so the test ends even if this report hangs on a file lock.
    crate::autotest::on_crash();
    let d = &*d;
    // The faulting thread may hold the loader log's lock (it often crashes mid-log), so the
    // report goes to its own file, raw values first: symbolising takes the module-table lock.
    // The run folder of the title (`sdmc:/kanso/logs/<title id>/`), or sdmc:/kanso/ before the title id is known.
    let path = crate::shims::run_logs::path(crate::shims::run_logs::CRASH_LOG);
    let fd = open(path.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644u32);
    set_stage(5);
    let mut clog = |args: core::fmt::Arguments<'_>| {
        if fd < 0 {
            return;
        }
        let mut sb = crate::prof::StackBuf::<1024>::new();
        let _ = core::fmt::Write::write_fmt(&mut sb, args);
        let _ = core::fmt::Write::write_str(&mut sb, "\n");
        let b = sb.as_bytes();
        let _ = write(fd, b.as_ptr().cast(), b.len());
        let _ = fsync(fd);
    };
    clog(format_args!(
        "CRASH {} (desc=0x{:x}) esr=0x{:x} far=0x{:x} pc=0x{:x} lr=0x{:x} sp=0x{:x}",
        exc_kind(d.error_desc),
        d.error_desc,
        d.esr,
        d.far,
        d.pc,
        d.lr,
        d.sp
    ));
    set_stage(6);
    for (i, r) in d.cpu_gprs.chunks(4).enumerate() {
        let mut line = crate::prof::StackBuf::<160>::new();
        for (j, v) in r.iter().enumerate() {
            let _ =
                core::fmt::Write::write_fmt(&mut line, format_args!(" x{}=0x{:x}", i * 4 + j, v));
        }
        clog(format_args!(
            "CRASH{}",
            core::str::from_utf8(line.as_bytes()).unwrap_or("")
        ));
    }
    clog(format_args!("CRASH fp=0x{:x}", d.fp));
    let mut bt = [0u8; 768];
    format_backtrace(&[d.pc, d.lr], d.fp, &mut bt);
    let n = bt.iter().position(|&x| x == 0).unwrap_or(0);
    clog(format_args!(
        "CRASH bt=[{}]",
        core::str::from_utf8(&bt[..n]).unwrap_or("?")
    ));
    crate::svc::last_svc::report(&mut clog);
    crate::bootwd::log_all_threads("CRASH-thr", &mut clog);
    set_stage(7);
    // Test mode never parks: the exit below ends the test and restarts the program.
    if KEEP_ALIVE.load(Ordering::Acquire) && !crate::autotest::active() {
        clog(format_args!(
            "CRASH: debug mode, faulting thread parked; process kept alive"
        ));
        if fd >= 0 {
            close(fd);
        }
        loop {
            svcSleepThread(i64::MAX);
        }
    }
    svcExitProcess()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Switch 2, `svcReturnFromException` ends the process at once (run 2026-12-09-totk8): a crash
    /// path that calls it never writes `crash.log`. The entry must report without it.
    #[test]
    fn the_crash_path_never_returns_to_the_kernel() {
        let src = include_str!("exc.rs");
        let call = concat!("svc 0x", "28");
        assert!(!src.contains(call), "exc.rs calls svcReturnFromException");
        assert!(src.contains("    mov sp, x4\n    b kanso_exc_return\n"));
    }

    #[test]
    fn decodes_the_switch2_hbloader_exception_slot() {
        // Words from the hbloader image found on device: crt0 at +0x80 branches to +0x3800,
        // which loads the forward pointer from page 0x128000 + 0x828.
        let words = |a: u64| -> u32 {
            match a {
                0x80 => 0xF100_001F,
                0x84 => 0xBA41_1824,
                0x88 => 0x5400_0040,
                0x8C => 0x1400_0DDD,
                0x3800 => 0xB000_0927,
                0x3804 => 0xF944_14E7,
                0x3808 => 0xB400_0047,
                0x380C => 0xD61F_00E0,
                _ => 0,
            }
        };
        assert_eq!(find_hook_slot(0, words), Some(0x12_8828));
    }

    #[test]
    fn rejects_an_unknown_entry() {
        assert_eq!(find_hook_slot(0, |_| 0), None);
    }
}
