#![allow(dead_code)]

use core::ffi::c_void;

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
// Kanso's own stacks (the SVC stacks below, `kanso_nvk_stack`, the nvdrv service stack) keep the caller's sp in their
// top 16 bytes, and the caller's x19..x28 are stored on the caller's stack before the switch. Unity's collector pauses
// a thread and scans its stack from the sp that `GetThreadContext3` gives: `svc::gc_context` reports the caller's sp
// for a thread on one of these stacks, and the scan from there finds the saved registers.
core::arch::global_asm!(
    r#"
    .set OWN_STACKS, 32

    .macro SAVE_Q
    sub sp, sp, #512
    stp q0, q1, [sp, #0]
    stp q2, q3, [sp, #32]
    stp q4, q5, [sp, #64]
    stp q6, q7, [sp, #96]
    stp q8, q9, [sp, #128]
    stp q10, q11, [sp, #160]
    stp q12, q13, [sp, #192]
    stp q14, q15, [sp, #224]
    stp q16, q17, [sp, #256]
    stp q18, q19, [sp, #288]
    stp q20, q21, [sp, #320]
    stp q22, q23, [sp, #352]
    stp q24, q25, [sp, #384]
    stp q26, q27, [sp, #416]
    stp q28, q29, [sp, #448]
    stp q30, q31, [sp, #480]
    .endm

    .macro RESTORE_Q
    ldp q0, q1, [sp, #0]
    ldp q2, q3, [sp, #32]
    ldp q4, q5, [sp, #64]
    ldp q6, q7, [sp, #96]
    ldp q8, q9, [sp, #128]
    ldp q10, q11, [sp, #160]
    ldp q12, q13, [sp, #192]
    ldp q14, q15, [sp, #224]
    ldp q16, q17, [sp, #256]
    ldp q18, q19, [sp, #288]
    ldp q20, q21, [sp, #320]
    ldp q22, q23, [sp, #352]
    ldp q24, q25, [sp, #384]
    ldp q26, q27, [sp, #416]
    ldp q28, q29, [sp, #448]
    ldp q30, q31, [sp, #480]
    add sp, sp, #512
    .endm

    .macro OWN_STACK fn
    adrp x9, kanso_own_used
    add x9, x9, :lo12:kanso_own_used
    mov x10, #0
10: add x12, x9, x10
11: ldaxrb w13, [x12]
    cbnz w13, 12f
    mov w14, #1
    stlxrb w15, w14, [x12]
    cbnz w15, 11b
    b 13f
12: clrex
    add x10, x10, #1
    cmp x10, #OWN_STACKS
    b.ne 10b
    // All own stacks are taken: the call runs on the caller's stack. Counted for the heartbeat.
    adrp x10, kanso_own_fallbacks
    add x10, x10, :lo12:kanso_own_fallbacks
15: ldxr x11, [x10]
    add x11, x11, #1
    stxr w12, x11, [x10]
    cbnz w12, 15b
    SAVE_Q
    bl \fn
    RESTORE_Q
    b 14f
13: adrp x11, kanso_own_stacks
    add x11, x11, :lo12:kanso_own_stacks
    add x10, x10, #1
    add x11, x11, x10, lsl #16
    mov x13, sp
    mov sp, x11
    stp x13, x12, [sp, #-16]!
    SAVE_Q
    bl \fn
    RESTORE_Q
    ldp x13, x12, [sp], #16
    mov sp, x13
    stlrb wzr, [x12]
14:
    .endm

    .section .bss.kanso_svc_own, "aw", %nobits
    .balign 16
    .global kanso_own_stacks
    .type kanso_own_stacks, %object
kanso_own_stacks:
    .space OWN_STACKS << 16
    .global kanso_own_used
    .type kanso_own_used, %object
kanso_own_used:
    .space OWN_STACKS
    .balign 8
    .global kanso_own_fallbacks
    .type kanso_own_fallbacks, %object
kanso_own_fallbacks:
    .space 8

    .section .text.kanso_svc_entry, "ax", %progbits
    .balign 4
    .global kanso_svc_entry
    .type kanso_svc_entry, %function
kanso_svc_entry:
    sub sp, sp, #256
    stp x0, x1, [sp, #0]
    stp x2, x3, [sp, #16]
    stp x4, x5, [sp, #32]
    stp x6, x7, [sp, #48]
    stp x8, x9, [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x17, x18, [sp, #128]
    stp x29, x30, [sp, #144]
    mrs x9, nzcv
    stp x16, x9, [sp, #160]
    stp x19, x20, [sp, #176]
    stp x21, x22, [sp, #192]
    stp x23, x24, [sp, #208]
    stp x25, x26, [sp, #224]
    stp x27, x28, [sp, #240]
    mov x0, sp
    mov w1, w16
    OWN_STACK {dispatch}
    cbnz w0, 2f
    ldr w16, [sp, #160]
    cmp w16, #0xC0
    b.hs 4f
    adrp x17, kanso_svc_stubs
    add x17, x17, :lo12:kanso_svc_stubs
    add x17, x17, x16, lsl #3
    ldp x0, x1, [sp, #0]
    ldp x2, x3, [sp, #16]
    ldp x4, x5, [sp, #32]
    ldp x6, x7, [sp, #48]
    blr x17
    b 3f
4:
    mov w0, #0xF801
    b 3f
2:
    ldp x0, x1, [sp, #0]
    ldp x2, x3, [sp, #16]
    ldp x4, x5, [sp, #32]
    ldp x6, x7, [sp, #48]
3:
    ldr x9, [sp, #168]
    msr nzcv, x9
    ldp x8, x9, [sp, #64]
    ldp x10, x11, [sp, #80]
    ldp x12, x13, [sp, #96]
    ldp x14, x15, [sp, #112]
    ldp x17, x18, [sp, #128]
    ldp x29, x30, [sp, #144]
    add sp, sp, #256
    ret

    .balign 8
    .global kanso_svc_stubs
    .type kanso_svc_stubs, %object
kanso_svc_stubs:
    .set n, 0
    .rept 0xC0
    svc n
    ret
    .set n, n + 1
    .endr

    .section .bss.kanso_nvk_stack, "aw", %nobits
    .balign 16
    .global kanso_nvk_stack
    .type kanso_nvk_stack, %object
kanso_nvk_stack:
    .space 1 << 20
kanso_nvk_stack_top:

    .section .text.kanso_call_on_big_stack, "ax", %progbits
    .balign 4
    .global kanso_call_on_big_stack
    .type kanso_call_on_big_stack, %function
kanso_call_on_big_stack:
    stp x29, x30, [sp, #-16]!
    mov x29, sp
    sub sp, sp, #80
    stp x19, x20, [sp, #0]
    stp x21, x22, [sp, #16]
    stp x23, x24, [sp, #32]
    stp x25, x26, [sp, #48]
    stp x27, x28, [sp, #64]
    mov x9, x0
    mov x0, x1
    adrp x12, kanso_nvk_stack
    add x12, x12, :lo12:kanso_nvk_stack
    adrp x10, kanso_nvk_stack_top
    add x10, x10, :lo12:kanso_nvk_stack_top
    mov x11, sp
    cmp x11, x12
    b.lo 1f
    cmp x11, x10
    b.hs 1f
    blr x9
    b 2f
1:
    mov sp, x10
    str x11, [sp, #-16]!
    blr x9
    ldr x11, [sp], #16
    mov sp, x11
2:
    add sp, sp, #80
    ldp x29, x30, [sp], #16
    ret
    "#,
    dispatch = sym super::kanso_svc_dispatch,
);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe extern "C" {
    pub static kanso_own_stacks: [u8; 32 * 65536];
    pub static kanso_own_used: [u8; 32];
    /// SVC calls that found every own stack taken and ran on the caller's stack.
    pub static kanso_own_fallbacks: u64;
    pub static kanso_nvk_stack: [u8; 1 << 20];
    pub static kanso_svc_stubs: [u32; 0xC0 * 2];
    pub fn kanso_svc_entry();
    pub fn kanso_call_on_big_stack(func: unsafe extern "C" fn(*mut c_void), ctx: *mut c_void);
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
mod host_asm_stubs {
    use super::*;

    #[unsafe(no_mangle)]
    pub static kanso_own_stacks: [u8; 64] = [0; 64];
    #[unsafe(no_mangle)]
    pub static kanso_own_used: [u8; 32] = [0; 32];
    #[unsafe(no_mangle)]
    pub static kanso_own_fallbacks: u64 = 0;
    #[unsafe(no_mangle)]
    pub static kanso_nvk_stack: [u8; 64] = [0; 64];
    #[unsafe(no_mangle)]
    pub static kanso_svc_stubs: [u32; 0xC0 * 2] = [0; 0xC0 * 2];

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn kanso_svc_entry() {}

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn kanso_call_on_big_stack(func: unsafe extern "C" fn(*mut c_void), ctx: *mut c_void) {
        func(ctx);
    }
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub use host_asm_stubs::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_stack_helper_allows_nested_calls() {
        struct State {
            outer: bool,
            inner: bool,
        }
        unsafe extern "C" fn inner(p: *mut c_void) {
            let st = &mut *(p as *mut State);
            st.inner = true;
        }
        unsafe extern "C" fn outer(p: *mut c_void) {
            let st = &mut *(p as *mut State);
            st.outer = true;
            kanso_call_on_big_stack(inner, p);
        }

        let mut st = State { outer: false, inner: false };
        unsafe {
            kanso_call_on_big_stack(outer, (&mut st as *mut State).cast());
        }
        assert!(st.outer);
        assert!(st.inner);
    }

    #[test]
    fn big_stack_asm_checks_reentrancy_bounds() {
        let src = include_str!("entry_asm.rs");
        assert!(src.contains("adrp x12, kanso_nvk_stack"));
        assert!(src.contains("cmp x11, x12"));
        assert!(src.contains("b.lo 1f"));
        assert!(src.contains("cmp x11, x10"));
        assert!(src.contains("b.hs 1f"));
    }
}
