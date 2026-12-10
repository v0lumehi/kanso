#![allow(dead_code, non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::fmt::Write as _;

use crate::elf_link::Linker;
use crate::ffi_switch::{r_failed, svcExitProcess, svcQueryMemory, MemoryInfo};
use crate::printf::format_printf_args;
use crate::prof::StackBuf;
use crate::shims::core::{force_log_rust, kanso_shims_fmt_caller_addr, kanso_shims_force_restore_tls, log_rust};
use crate::shims::fs::cstr_bytes;

#[unsafe(no_mangle)]
pub static mut g_ovk_abort_ctx: [u8; 96] = [0u8; 96];

pub fn set_ovk_abort_ctx(ctx: &str) {
    unsafe {
        let dst = core::ptr::addr_of_mut!(g_ovk_abort_ctx) as *mut u8;
        let b = ctx.as_bytes();
        let n = b.len().min(95);
        core::ptr::copy_nonoverlapping(b.as_ptr(), dst, n);
        *dst.add(n) = 0;
    }
}

pub fn clear_ovk_abort_ctx() {
    unsafe {
        let dst = core::ptr::addr_of_mut!(g_ovk_abort_ctx) as *mut u8;
        *dst = 0;
    }
}

/// Reads the current `g_ovk_abort_ctx` C string as a UTF-8 `&str`.
///
/// # Safety
/// Caller must ensure no concurrent writes to `g_ovk_abort_ctx` race with reading.
pub(crate) unsafe fn read_abort_ctx_str<'a>() -> &'a str {
    let p = core::ptr::addr_of!(g_ovk_abort_ctx) as *const u8;
    let slice = core::slice::from_raw_parts(p, 96);
    let len = slice.iter().position(|&b| b == 0).unwrap_or(95);
    core::str::from_utf8(&slice[..len]).unwrap_or("")
}

/// Walks up to `max_frames` AArch64 frame pointers validated via `svcQueryMemory`,
/// appending formatted return addresses to `out`.
///
/// # Safety
/// Must only be called when `fp` is zero or points to a stack readable on this thread.
#[inline(never)]
pub(crate) unsafe fn walk_fp_backtrace(mut fp: u64, skip_lr: u64, max_frames: usize, out: &mut StackBuf<512>) {
    let mut first = true;
    for _ in 0..max_frames {
        if fp == 0 || (fp & 7) != 0 {
            break;
        }
        let mut mi = MemoryInfo::default();
        let mut pinfo = 0u32;
        if r_failed(svcQueryMemory(&mut mi, &mut pinfo, fp))
            || mi.perm < 1
            || fp < mi.addr
            || fp.saturating_add(16) > mi.addr.saturating_add(mi.size)
        {
            break;
        }
        let frame = fp as *const u64;
        let next_fp = *frame;
        let ret_lr = *frame.add(1);
        if first && ret_lr == skip_lr {
            first = false;
            if next_fp == 0 || next_fp == fp {
                break;
            }
            fp = next_fp;
            continue;
        }
        first = false;
        let mut fbuf = [0u8; 64];
        kanso_shims_fmt_caller_addr(ret_lr as usize, fbuf.as_mut_ptr() as *mut c_char, fbuf.len());
        let flen = fbuf.iter().position(|&b| b == 0).unwrap_or(0);
        if let Ok(fs) = core::str::from_utf8(&fbuf[..flen]) {
            if out.len > 0 {
                let _ = out.write_str(", ");
            }
            let _ = out.write_str(fs);
        }
        if next_fp == 0 || next_fp == fp {
            break;
        }
        fp = next_fp;
    }
}

/// The frame pointer of the function that this is inlined into (0 on the host).
#[inline(always)]
unsafe fn current_fp() -> u64 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let out: u64;
        core::arch::asm!("mov {}, x29", out(reg) out, options(nostack, nomem, preserves_flags));
        out
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        0
    }
}

/// The callers of an abort of the SDK, for its log line: up to 8 return addresses as module and offset.
/// The message of an abort says what failed; the callers say which part of the SDK asked for it (seen with
/// Super Mario Galaxy: "SetGraphicsAllocator must be called prior to Alloc" at the start of a video, and
/// the line did not say who called the allocator).
///
/// # Safety
/// `fp` is 0 or the frame pointer of a function on the stack of this thread.
unsafe fn abort_callers(fp: u64) -> StackBuf<512> {
    let mut bt = StackBuf::<512>::new();
    walk_fp_backtrace(fp, 0, 8, &mut bt);
    bt
}

unsafe extern "C" fn shim_os_SetUserExceptionHandler(
    _handler: *const c_void,
    _stack: *mut c_void,
    _stack_sz: usize,
    _info: *mut c_void,
) {
    log_rust(format_args!("nn::os::SetUserExceptionHandler()"));
}

unsafe extern "C" fn shim_diag_AbortImpl_4(
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
) -> ! {
    kanso_shims_force_restore_tls();
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let fp: u64 = {
        let out: u64;
        core::arch::asm!("mov {}, x29", out(reg) out, options(nostack, nomem, preserves_flags));
        out
    };
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let fp: u64 = 0;

    let mut bt = StackBuf::<512>::new();
    walk_fp_backtrace(fp, 0, 4, &mut bt);

    let c_s = core::str::from_utf8(cstr_bytes(cond, 128)).unwrap_or("(null)");
    let fn_s = core::str::from_utf8(cstr_bytes(func, 128)).unwrap_or("(null)");
    let fl_s = core::str::from_utf8(cstr_bytes(file, 128)).unwrap_or("(null)");
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    force_log_rust(format_args!(
        "SOFT-EXIT AbortImpl(cond={} func={} file={}:{}) bt=[{}]",
        c_s, fn_s, fl_s, line, bt_s
    ));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_AbortImpl_5_res(
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    res: *const u32,
) -> ! {
    kanso_shims_force_restore_tls();
    let bt = abort_callers(current_fp());
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    let r = if res.is_null() { 0 } else { *res };
    let c_s = core::str::from_utf8(cstr_bytes(cond, 128)).unwrap_or("(null)");
    let fn_s = core::str::from_utf8(cstr_bytes(func, 128)).unwrap_or("(null)");
    let fl_s = core::str::from_utf8(cstr_bytes(file, 128)).unwrap_or("(null)");
    force_log_rust(format_args!(
        "SOFT-EXIT AbortImpl(res=0x{:08x} cond={} func={} file={}:{}) bt=[{}]",
        r, c_s, fn_s, fl_s, line, bt_s
    ));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_AbortImpl_5_resval(
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    res: u32,
) -> ! {
    kanso_shims_force_restore_tls();
    let bt = abort_callers(current_fp());
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    let c_s = core::str::from_utf8(cstr_bytes(cond, 128)).unwrap_or("(null)");
    let fn_s = core::str::from_utf8(cstr_bytes(func, 128)).unwrap_or("(null)");
    let fl_s = core::str::from_utf8(cstr_bytes(file, 128)).unwrap_or("(null)");
    force_log_rust(format_args!(
        "SOFT-EXIT AbortImpl(res=0x{:08x} cond={} func={} file={}:{}) bt=[{}]",
        res, c_s, fn_s, fl_s, line, bt_s
    ));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_AbortImpl_6_fmt(
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    res: *const u32,
    fmt: *const c_char,
    a0: u64,
    a1: u64,
) -> ! {
    kanso_shims_force_restore_tls();
    let bt = abort_callers(current_fp());
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    let r = if res.is_null() { 0 } else { *res };
    let mut msg = [0u8; 256];
    let n = format_printf_args(&mut msg, fmt, &[a0, a1, 0, 0, 0, 0, 0]);
    let msg_s = core::str::from_utf8(&msg[..n]).unwrap_or("");
    let c_s = core::str::from_utf8(cstr_bytes(cond, 128)).unwrap_or("(null)");
    let fn_s = core::str::from_utf8(cstr_bytes(func, 128)).unwrap_or("(null)");
    let fl_s = core::str::from_utf8(cstr_bytes(file, 128)).unwrap_or("(null)");
    force_log_rust(format_args!(
        "SOFT-EXIT AbortImpl(res=0x{:08x} cond={} func={} file={}:{}) msg={} bt=[{}]",
        r, c_s, fn_s, fl_s, line, msg_s, bt_s
    ));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_AbortImpl_5_fmt(
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    fmt: *const c_char,
    a0: u64,
    a1: u64,
    a2: u64,
) -> ! {
    kanso_shims_force_restore_tls();
    let bt = abort_callers(current_fp());
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    let mut msg = [0u8; 256];
    let n = format_printf_args(&mut msg, fmt, &[a0, a1, a2, 0, 0, 0, 0]);
    let msg_s = core::str::from_utf8(&msg[..n]).unwrap_or("");
    let c_s = core::str::from_utf8(cstr_bytes(cond, 128)).unwrap_or("(null)");
    let fn_s = core::str::from_utf8(cstr_bytes(func, 128)).unwrap_or("(null)");
    let fl_s = core::str::from_utf8(cstr_bytes(file, 128)).unwrap_or("(null)");
    force_log_rust(format_args!(
        "SOFT-EXIT AbortImpl(cond={} func={} file={}:{}) msg={} bt=[{}]",
        c_s, fn_s, fl_s, line, msg_s, bt_s
    ));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_AbortImpl_6_fmt_resval(
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    res: u32,
    fmt: *const c_char,
    a0: u64,
    a1: u64,
) -> ! {
    kanso_shims_force_restore_tls();
    let bt = abort_callers(current_fp());
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    let mut msg = [0u8; 256];
    let n = format_printf_args(&mut msg, fmt, &[a0, a1, 0, 0, 0, 0, 0]);
    let msg_s = core::str::from_utf8(&msg[..n]).unwrap_or("");
    let c_s = core::str::from_utf8(cstr_bytes(cond, 128)).unwrap_or("(null)");
    let fn_s = core::str::from_utf8(cstr_bytes(func, 128)).unwrap_or("(null)");
    let fl_s = core::str::from_utf8(cstr_bytes(file, 128)).unwrap_or("(null)");
    force_log_rust(format_args!(
        "SOFT-EXIT AbortImpl(res=0x{:08x} cond={} func={} file={}:{}) msg={} bt=[{}]",
        res, c_s, fn_s, fl_s, line, msg_s, bt_s
    ));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_AbortImpl_exc(
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    res: *const u32,
    _exc: *const c_void,
    fmt: *const c_char,
    a0: u64,
) -> ! {
    shim_diag_AbortImpl_6_fmt(cond, func, file, line, res, fmt, a0, 0)
}

unsafe extern "C" fn shim_diag_VAbortImpl_exc(
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
    res: *const u32,
    _exc: *const c_void,
    fmt: *const c_char,
    _ap: *const c_void,
) -> ! {
    kanso_shims_force_restore_tls();
    let r = if res.is_null() { 0 } else { *res };
    let c_s = core::str::from_utf8(cstr_bytes(cond, 128)).unwrap_or("(null)");
    let fn_s = core::str::from_utf8(cstr_bytes(func, 128)).unwrap_or("(null)");
    let fl_s = core::str::from_utf8(cstr_bytes(file, 128)).unwrap_or("(null)");
    let fmt_s = core::str::from_utf8(cstr_bytes(fmt, 128)).unwrap_or("(null)");
    force_log_rust(format_args!(
        "SOFT-EXIT VAbortImpl(res=0x{:08x} cond={} func={} file={}:{}) fmt={}",
        r, c_s, fn_s, fl_s, line, fmt_s
    ));
    svcExitProcess()
}

/// `AbortImpl()` has no text: the backtrace is the only way to the check that failed (Minecraft for Nintendo
/// Switch ended here after its RomFS was mounted, run 2026-12-10-minecraft7).
unsafe extern "C" fn shim_diag_AbortImpl_0() -> ! {
    kanso_shims_force_restore_tls();
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let fp: u64 = {
        let out: u64;
        core::arch::asm!("mov {}, x29", out(reg) out, options(nostack, nomem, preserves_flags));
        out
    };
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let fp: u64 = 0;
    let mut bt = StackBuf::<512>::new();
    walk_fp_backtrace(fp, 0, 8, &mut bt);
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    force_log_rust(format_args!("SOFT-EXIT nn::diag::detail::AbortImpl() bt=[{}]", bt_s));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_Abort_Result(res: *const u32) -> ! {
    kanso_shims_force_restore_tls();
    let r = if res.is_null() { 0 } else { *res };
    force_log_rust(format_args!("SOFT-EXIT nn::diag::Abort(res=0x{:08x})", r));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_Abort_ResultVal(res: u32) -> ! {
    kanso_shims_force_restore_tls();
    force_log_rust(format_args!("SOFT-EXIT nn::diag::Abort(res=0x{:08x})", res));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_AbortImpl_res_exc(res: *const u32, _exc: *const c_void) -> ! {
    shim_diag_Abort_Result(res)
}

unsafe extern "C" fn shim_diag_nndiagAbort() -> ! {
    kanso_shims_force_restore_tls();
    force_log_rust(format_args!("SOFT-EXIT nndiagAbort()"));
    svcExitProcess()
}

unsafe extern "C" fn shim_diag_Abort_generic() -> ! {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    let (lr, fp): (u64, u64) = {
        let a: u64;
        let b: u64;
        core::arch::asm!("mov {}, x30\nmov {}, x29", out(reg) a, out(reg) b, options(nostack, nomem, preserves_flags));
        (a, b)
    };
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    let (lr, fp): (u64, u64) = (0, 0);
    kanso_shims_force_restore_tls();
    let mut lbuf = [0u8; 64];
    kanso_shims_fmt_caller_addr(lr as usize, lbuf.as_mut_ptr() as *mut c_char, lbuf.len());
    let llen = lbuf.iter().position(|&b| b == 0).unwrap_or(0);
    let lr_s = core::str::from_utf8(&lbuf[..llen]).unwrap_or("");
    let mut bt = StackBuf::<512>::new();
    walk_fp_backtrace(fp, lr, 12, &mut bt);
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    force_log_rust(format_args!("SOFT-EXIT generic_abort lr={} bt=[{}]", lr_s, bt_s));
    svcExitProcess()
}

unsafe extern "C" fn shim_os_QuickExit() -> ! {
    kanso_shims_force_restore_tls();
    force_log_rust(format_args!("nn::os::QuickExit()"));
    svcExitProcess()
}

#[unsafe(no_mangle)]
pub extern "C" fn kanso_shims_generic_abort_addr() -> usize {
    shim_diag_Abort_generic as *const () as usize
}

/// Runtime `abort()` preemption (exports over libounce.so.1 `T abort`).
/// Captures `x30`/`x29` BEFORE calling `kanso_shims_force_restore_tls()`, never acquires `SHIM_LOCK`
/// or allocates on the heap, logs `g_ovk_abort_ctx` + 12-frame `svcQueryMemory`-validated FP backtrace,
/// and exits via `svcExitProcess()`.
///
/// # Safety
/// Diverges and terminates the process immediately via `svcExitProcess()`; must only be invoked as C `abort()`.
pub fn set_ovk_abort_ctx_fmt(args: core::fmt::Arguments<'_>) {
    let mut buf = StackBuf::<128>::new();
    let _ = buf.write_fmt(args);
    if let Ok(s) = core::str::from_utf8(buf.as_bytes()) {
        set_ovk_abort_ctx(s);
    }
}

#[cfg(target_os = "none")]
unsafe fn scan_vk_stack_addrs(sp_val: u64, lr: u64, out: &mut StackBuf<512>) {
    if (lr & 0xFFF) != 0x184 || lr < 0x8e184 || sp_val < 0x10000 {
        return;
    }
    let vk_base = lr - 0x8e184;
    let vk_end = vk_base.saturating_add(0x488000);
    let mut mi = MemoryInfo::default();
    let mut pageinfo: u32 = 0;
    if r_failed(svcQueryMemory(&mut mi, &mut pageinfo, sp_val)) || mi.type_ == 0 || (mi.perm & 1) == 0 {
        return;
    }
    let region_end = mi.addr.saturating_add(mi.size);
    let aligned_sp = (sp_val + 7) & !7;
    let scan_end = aligned_sp.saturating_add(8192).min(region_end);
    let mut ptr = aligned_sp;
    let mut count = 0usize;
    let _ = write!(out, "vkbase={:#x}:", vk_base);
    while ptr.saturating_add(8) <= scan_end && count < 16 {
        let val = core::ptr::read_unaligned(ptr as *const u64);
        if val >= vk_base && val < vk_end && (val & 3) == 0 {
            let off = val - vk_base;
            if off == 0 || (0x1c0000..0x2e0000).contains(&off) {
                ptr += 8;
                continue;
            }
            if count > 0 {
                let _ = out.write_str(" ");
            }
            let _ = write!(out, "+{:#x}", off);
            count += 1;
        }
        ptr += 8;
    }
}

#[cfg(target_os = "none")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn abort() -> ! {
    let mut lr: u64 = 0;
    let mut fp: u64 = 0;
    let mut sp_val: u64 = 0;
    #[cfg(target_arch = "aarch64")]
    core::arch::asm!(
        "mov {}, x30\nmov {}, x29\nmov {}, sp",
        out(reg) lr,
        out(reg) fp,
        out(reg) sp_val,
        options(nostack, nomem, preserves_flags)
    );
    kanso_shims_force_restore_tls();
    let mut lbuf = [0u8; 64];
    kanso_shims_fmt_caller_addr(lr as usize, lbuf.as_mut_ptr() as *mut c_char, lbuf.len());
    let llen = lbuf.iter().position(|&b| b == 0).unwrap_or(0);
    let lr_s = core::str::from_utf8(&lbuf[..llen]).unwrap_or("");
    let mut bt = StackBuf::<512>::new();
    walk_fp_backtrace(fp, lr, 12, &mut bt);
    let bt_s = core::str::from_utf8(bt.as_bytes()).unwrap_or("");
    let mut vk_bt = StackBuf::<512>::new();
    scan_vk_stack_addrs(sp_val, lr, &mut vk_bt);
    let vk_s = core::str::from_utf8(vk_bt.as_bytes()).unwrap_or("");
    let ctx_s = read_abort_ctx_str();

    if vk_s.is_empty() {
        force_log_rust(format_args!("SOFT-EXIT abort() lr={} ctx=[{}] bt=[{}]", lr_s, ctx_s, bt_s));
    } else {
        force_log_rust(format_args!("SOFT-EXIT abort() lr={} ctx=[{}] bt=[{}] vk=[{}]", lr_s, ctx_s, bt_s, vk_s));
    }
    svcExitProcess()
}

#[cfg(not(target_os = "none"))]
pub unsafe extern "C" fn abort_stub_for_host() -> ! {
    kanso_shims_force_restore_tls();
    let _ = read_abort_ctx_str();
    let mut bt = StackBuf::<512>::new();
    walk_fp_backtrace(0, 0, 12, &mut bt);
    svcExitProcess()
}

pub fn register_diag(linker: &mut Linker) {
    let mut reg = |sym: &str, addr: usize| {
        linker.register_shim(sym, addr);
    };

    reg(
        "_ZN2nn2os23SetUserExceptionHandlerEPFvPNS0_17UserExceptionInfoEEPvmS2_",
        shim_os_SetUserExceptionHandler as *const () as usize,
    );
    reg(
        "_ZN2nn2os23SetUserExceptionHandlerEPFvPNS0_17UserExceptionInfoEEPvmS5_",
        shim_os_SetUserExceptionHandler as *const () as usize,
    );
    reg("nndiagAbort", shim_diag_nndiagAbort as *const () as usize);
    reg("_ZN2nn4diag6detail9AbortImplEv", shim_diag_AbortImpl_0 as *const () as usize);
    reg("_ZN2nn4diag6detail5AbortEPKNS_6ResultE", shim_diag_Abort_Result as *const () as usize);
    reg("_ZN2nn4diag6detail9AbortImplEPKNS_6ResultE", shim_diag_Abort_Result as *const () as usize);
    reg(
        "_ZN2nn4diag6detail9AbortImplEPKNS_6ResultEPKNS_2os17UserExceptionInfoE",
        shim_diag_AbortImpl_res_exc as *const () as usize,
    );
    reg("_ZN2nn4diag6detail9AbortImplEPKcS3_S3_i", shim_diag_AbortImpl_4 as *const () as usize);
    reg("_ZN2nn4diag6detail9AbortImplEPKcS3_S3_iPKNS_6ResultE", shim_diag_AbortImpl_5_res as *const () as usize);
    reg("_ZN2nn4diag6detail9AbortImplEPKcS3_S3_iPKNS_6ResultES3_z", shim_diag_AbortImpl_6_fmt as *const () as usize);
    reg("_ZN2nn4diag6detail9AbortImplEPKcS3_S3_iS3_z", shim_diag_AbortImpl_5_fmt as *const () as usize);
    reg(
        "_ZN2nn4diag6detail9AbortImplEPKcS3_S3_iPKNS_6ResultEPKNS_2os17UserExceptionInfoES3_z",
        shim_diag_AbortImpl_exc as *const () as usize,
    );
    reg(
        "_ZN2nn4diag6detail10VAbortImplEPKcS3_S3_iPKNS_6ResultEPKNS_2os17UserExceptionInfoES3_St9__va_list",
        shim_diag_VAbortImpl_exc as *const () as usize,
    );
    reg(
        "_ZN2nn4diag6detail10VAbortImplEPKcS3_S3_iPKNS_6ResultEPKNS_2os17UserExceptionInfoES3_RSt9__va_list",
        shim_diag_VAbortImpl_exc as *const () as usize,
    );
    reg("_ZN2nn4diag6detail5AbortENS_6ResultE", shim_diag_Abort_ResultVal as *const () as usize);
    reg("_ZN2nn4diag6detail9AbortImplENS_6ResultE", shim_diag_Abort_ResultVal as *const () as usize);
    reg("_ZN2nn4diag6detail9AbortImplEPKcS3_S3_iNS_6ResultE", shim_diag_AbortImpl_5_resval as *const () as usize);
    reg(
        "_ZN2nn4diag6detail9AbortImplEPKcS3_S3_iNS_6ResultES3_z",
        shim_diag_AbortImpl_6_fmt_resval as *const () as usize,
    );
    reg("nndetailDiagAbortImpl", shim_diag_AbortImpl_4 as *const () as usize);
    reg("_ZN2nn2os6detail9BreakImplE15nnosBreakReasonmm", shim_diag_Abort_generic as *const () as usize);
    reg("nnosBreak", shim_diag_Abort_generic as *const () as usize);
    reg("_ZN2nn6detail21UnexpectedDefaultImplEv", shim_diag_Abort_generic as *const () as usize);
    reg("nnosQuickExit", shim_os_QuickExit as *const () as usize);
    reg("_ZN2nn2os9QuickExitEv", shim_os_QuickExit as *const () as usize);
}
