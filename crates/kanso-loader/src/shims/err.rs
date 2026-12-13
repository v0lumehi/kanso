//! nn::err and nn::diag take-overs (see `crate::shim_audit` and `cargo run -p xtask -- shim-audit`).
//!
//! Kanso cannot start library applets, so every error applet call only logs the error and
//! returns as if the user closed the dialog. The diag functions that walk the process (module
//! list, stack) or report through the SDK's observers are replaced by Kanso's own logging.
//! Functions that only fill or read a plain struct stay native: see [`NATIVE_OK`].

#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};

use crate::elf_link::Linker;
use crate::ffi_switch::svcExitProcess;
use crate::printf::format_printf_args;
use crate::shims::core::{force_log_rust, kanso_shims_force_restore_tls, log_rust};
use crate::shims::fs::cstr_bytes;

/// `nn::err` / `nn::diag` imports that may run the game's own SDK code although their library
/// has shims: they touch no service and no process state. `shim_audit::classify` treats them as
/// native. Checked against the SDK of Pokemon Brilliant Diamond (disassembly of `exefs/sdk`).
pub const NATIVE_OK: &[&str] = &[
    // `ErrorResultVariant()`: stores type 0 (`str wzr, [x0]`).
    "_ZN2nn3err18ErrorResultVariantC1Ev",
    // `ErrorResultVariant(Result const&)`: stores type 1 and the Result's 22 value bits.
    "_ZN2nn3err18ErrorResultVariantC1ERKNS_6ResultE",
    // `ErrorResultVariant(ErrorCode const&)`: stores type 2 and the 8-byte ErrorCode.
    "_ZN2nn3err18ErrorResultVariantC1ERKNS0_9ErrorCodeE",
    // `ErrorResultVariant::operator=(Result const&)`: same stores as the Result constructor.
    "_ZN2nn3err18ErrorResultVariantaSERKNS_6ResultE",
    // `ErrorResultVariant::operator=(ErrorCode const&)`: same stores as the ErrorCode constructor.
    "_ZN2nn3err18ErrorResultVariantaSERKNS0_9ErrorCodeE",
    // `ErrorCode::GetInvalidErrorCode()`: returns 0 (`mov x0, xzr`).
    "_ZN2nn3err9ErrorCode19GetInvalidErrorCodeEv",
    // `ApplicationErrorArg()`: writes the version bytes and clears the number and both messages.
    "_ZN2nn3err19ApplicationErrorArgC1Ev",
    // `ApplicationErrorArg::SetApplicationErrorCodeNumber(u32)`: one store at +8.
    "_ZN2nn3err19ApplicationErrorArg29SetApplicationErrorCodeNumberEj",
    // `ApplicationErrorArg::SetLanguageCode(LanguageCode const&)`: copies up to 8 bytes to +12.
    "_ZN2nn3err19ApplicationErrorArg15SetLanguageCodeERKNS_8settings12LanguageCodeE",
    // `ApplicationErrorArg::SetDialogMessage(char const*)`: bounded copy (2047 bytes + NUL) to +20.
    "_ZN2nn3err19ApplicationErrorArg16SetDialogMessageEPKc",
    // `ApplicationErrorArg::SetFullScreenMessage(char const*)`: bounded copy (2047 bytes + NUL) to +2068.
    "_ZN2nn3err19ApplicationErrorArg20SetFullScreenMessageEPKc",
    // `nn::diag::detail::NotNullImpl(unsigned long)`: returns `x0 != 0` (`cmp x0, #0; cset w0, ne`).
    "_ZN2nn4diag6detail11NotNullImplEm",
];

/// Offset of the application error code number in `nn::err::ApplicationErrorArg`.
const APP_ERR_NUMBER: usize = 8;
/// Offset of the dialog message (char[2048]) in `nn::err::ApplicationErrorArg`.
const APP_ERR_DIALOG: usize = 20;
/// Size of the dialog message buffer in `nn::err::ApplicationErrorArg`.
const APP_ERR_MESSAGE_LEN: usize = 2048;
/// Most bytes of a game message that go to the log.
const LOG_TEXT_MAX: usize = 256;

/// Splits an `nn::err::ErrorCode` passed by value (`{u32 category, u32 number}` in one register).
fn error_code_parts(code: u64) -> (u32, u32) {
    (code as u32, (code >> 32) as u32)
}

/// The longest valid UTF-8 prefix of `b`.
fn utf8_prefix(b: &[u8]) -> &str {
    match core::str::from_utf8(b) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&b[..e.valid_up_to()]).unwrap_or(""),
    }
}

/// A C string as text for the log: at most `max` bytes, `(null)` for a null pointer.
unsafe fn log_cstr<'a>(p: *const c_char, max: usize) -> &'a str {
    if p.is_null() {
        "(null)"
    } else {
        utf8_prefix(cstr_bytes(p, max))
    }
}

/// `nn::err::ShowError(ErrorCode)`: logs the code (`CCCC-NNNN`), returns as if the dialog was closed.
unsafe extern "C" fn shim_err_ShowError_ErrorCode(code: u64) {
    let (cat, num) = error_code_parts(code);
    log_rust(format_args!("nn::err::ShowError(ErrorCode {:04}-{:04})", cat, num));
}

/// `nn::err::ShowError(ErrorResultVariant const&)`: logs raw header word and returns cleanly.
unsafe extern "C" fn shim_err_ShowError_Variant(variant: *const u8) {
    let raw = if variant.is_null() { 0u64 } else { core::ptr::read_unaligned(variant as *const u64) };
    log_rust(format_args!("nn::err::ShowError(ErrorResultVariant raw=0x{:016x})", raw));
}

/// `nn::err::ShowApplicationError(ApplicationErrorArg const&)`: logs the number and dialog message.
unsafe extern "C" fn shim_err_ShowApplicationError(arg: *const u8) {
    if arg.is_null() {
        log_rust(format_args!("nn::err::ShowApplicationError(null)"));
        return;
    }
    let num = core::ptr::read_unaligned(arg.add(APP_ERR_NUMBER) as *const u32);
    let max = (APP_ERR_MESSAGE_LEN - 1).min(LOG_TEXT_MAX);
    let msg = log_cstr(arg.add(APP_ERR_DIALOG) as *const c_char, max);
    log_rust(format_args!("nn::err::ShowApplicationError(number={} message=\"{}\")", num, msg));
}

/// `nn::err::ShowUnacceptableApplicationVersionError()`: logs it, returns as if the dialog was closed.
unsafe extern "C" fn shim_err_ShowUnacceptableApplicationVersionError() {
    log_rust(format_args!("nn::err::ShowUnacceptableApplicationVersionError(): game version mismatch"));
}

/// `nn::err::ShowUnacceptableAddOnContentVersionError()`: logs it, returns as if the dialog was closed.
unsafe extern "C" fn shim_err_ShowUnacceptableAddOnContentVersionError() {
    log_rust(format_args!("nn::err::ShowUnacceptableAddOnContentVersionError(): add-on content version mismatch"));
}

/// `nn::err::ReportMultimediaError(Result, movie::MultimediaTelemetryReport const&)`: the SDK
/// sends the report to an error service (and aborts if that fails); Kanso only logs the Result.
unsafe extern "C" fn shim_err_ReportMultimediaError(res: u32, _report: *const c_void) {
    log_rust(format_args!("nn::err::ReportMultimediaError(0x{:08x})", res));
}

/// `int nn::diag::GetBacktrace(uintptr_t* out, int count)`: no backtrace (0 frames).
unsafe extern "C" fn shim_diag_GetBacktrace(_out: *mut u64, _count: c_int) -> c_int {
    0
}

/// `uintptr_t nn::diag::GetModulePath(char* buf, size_t size, uintptr_t addr)`: no module is
/// known (0, the SDK's "not found"); `buf` gets an empty string when it has room.
unsafe extern "C" fn shim_diag_GetModulePath(buf: *mut c_char, size: usize, _addr: usize) -> usize {
    if !buf.is_null() && size > 0 {
        *buf = 0;
    }
    0
}

/// `nn::diag::detail::OnAssertionFailure(AssertionType, condition, function, file, line)`: logs
/// the failed assertion and exits, like the `AbortImpl` shims in `shims/diag.rs`.
unsafe extern "C" fn shim_diag_OnAssertionFailure(
    kind: c_int,
    cond: *const c_char,
    func: *const c_char,
    file: *const c_char,
    line: c_int,
) -> ! {
    kanso_shims_force_restore_tls();
    force_log_rust(format_args!(
        "SOFT-EXIT OnAssertionFailure(type={} cond={} func={} file={}:{})",
        kind,
        log_cstr(cond, 128),
        log_cstr(func, 128),
        log_cstr(file, 128),
        line
    ));
    svcExitProcess()
}

/// Formats an SDK log message (`printf` format, up to six integer/pointer arguments) into `out`
/// and returns it without trailing newlines.
unsafe fn format_log_message(out: &mut [u8], fmt: *const c_char, args: [u64; 6]) -> &str {
    let a = [args[0], args[1], args[2], args[3], args[4], args[5], 0];
    let n = format_printf_args(out, fmt, &a).min(out.len());
    utf8_prefix(&out[..n]).trim_end_matches(['\n', '\r'])
}

/// `nn::diag::detail::LogImpl(LogMetaData const&, char const* fmt, ...)`: the game's log line goes
/// to Kanso's log. The variadic arguments in x2..x7 are formatted; floating-point ones are not.
unsafe extern "C" fn shim_diag_LogImpl(
    _meta: *const c_void,
    fmt: *const c_char,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) {
    let mut buf = [0u8; 512];
    let msg = format_log_message(&mut buf, fmt, [a0, a1, a2, a3, a4, a5]);
    if !msg.is_empty() {
        log_rust(format_args!("[game] {}", msg));
    }
}

pub fn register_err(linker: &mut Linker) {
    let mut reg = |sym: &str, addr: usize| {
        linker.register_shim(sym, addr);
    };

    reg("_ZN2nn3err9ShowErrorENS0_9ErrorCodeE", shim_err_ShowError_ErrorCode as *const () as usize);
    reg("_ZN2nn3err9ShowErrorERKNS0_18ErrorResultVariantE", shim_err_ShowError_Variant as *const () as usize);
    reg(
        "_ZN2nn3err20ShowApplicationErrorERKNS0_19ApplicationErrorArgE",
        shim_err_ShowApplicationError as *const () as usize,
    );
    reg(
        "_ZN2nn3err39ShowUnacceptableApplicationVersionErrorEv",
        shim_err_ShowUnacceptableApplicationVersionError as *const () as usize,
    );
    reg(
        "_ZN2nn3err40ShowUnacceptableAddOnContentVersionErrorEv",
        shim_err_ShowUnacceptableAddOnContentVersionError as *const () as usize,
    );
    reg(
        "_ZN2nn3err21ReportMultimediaErrorENS_6ResultERKN5movie25MultimediaTelemetryReportE",
        shim_err_ReportMultimediaError as *const () as usize,
    );
    reg("_ZN2nn4diag12GetBacktraceEPmi", shim_diag_GetBacktrace as *const () as usize);
    reg("_ZN2nn4diag13GetModulePathEPcmm", shim_diag_GetModulePath as *const () as usize);
    reg(
        "_ZN2nn4diag6detail18OnAssertionFailureENS0_13AssertionTypeEPKcS4_S4_i",
        shim_diag_OnAssertionFailure as *const () as usize,
    );
    reg("_ZN2nn4diag6detail7LogImplERKNS0_11LogMetaDataEPKcz", shim_diag_LogImpl as *const () as usize);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIMMED: &[&str] = &[
        "_ZN2nn3err9ShowErrorENS0_9ErrorCodeE",
        "_ZN2nn3err20ShowApplicationErrorERKNS0_19ApplicationErrorArgE",
        "_ZN2nn3err39ShowUnacceptableApplicationVersionErrorEv",
        "_ZN2nn3err40ShowUnacceptableAddOnContentVersionErrorEv",
        "_ZN2nn3err21ReportMultimediaErrorENS_6ResultERKN5movie25MultimediaTelemetryReportE",
        "_ZN2nn4diag12GetBacktraceEPmi",
        "_ZN2nn4diag13GetModulePathEPcmm",
        "_ZN2nn4diag6detail18OnAssertionFailureENS0_13AssertionTypeEPKcS4_S4_i",
        "_ZN2nn4diag6detail7LogImplERKNS0_11LogMetaDataEPKcz",
    ];

    #[test]
    fn every_err_shim_resolves_as_a_shim() {
        let mut linker = Linker::new();
        register_err(&mut linker);
        for sym in SHIMMED {
            assert!(linker.resolve_symbol(sym).1, "missing shim {sym}");
        }
    }

    #[test]
    fn native_ok_entries_are_not_shimmed_anywhere() {
        let mut linker = Linker::new();
        crate::shims::register_all(&mut linker, false);
        for sym in NATIVE_OK {
            assert!(!linker.resolve_symbol(sym).1, "{sym} is both shimmed and in NATIVE_OK");
            assert!(matches!(crate::shim_audit::library_of(sym), Some("err") | Some("diag")));
        }
    }

    #[test]
    fn error_code_by_value_splits_category_and_number() {
        let code = (42u64 << 32) | 2168;
        assert_eq!(error_code_parts(code), (2168, 42));
        unsafe { shim_err_ShowError_ErrorCode(code) };
    }

    #[test]
    fn application_error_reads_number_and_bounded_message() {
        // Layout of the SDK's ApplicationErrorArg: number at +8, dialog at +20, full screen at +2068.
        let mut arg = [0u8; 4116];
        arg[APP_ERR_NUMBER..APP_ERR_NUMBER + 4].copy_from_slice(&1234u32.to_le_bytes());
        // An unterminated message must not be read past the dialog buffer.
        for b in &mut arg[APP_ERR_DIALOG..APP_ERR_DIALOG + APP_ERR_MESSAGE_LEN] {
            *b = b'x';
        }
        unsafe {
            shim_err_ShowApplicationError(arg.as_ptr());
            shim_err_ShowApplicationError(core::ptr::null());
            shim_err_ShowError_Variant(arg.as_ptr());
            shim_err_ShowError_Variant(core::ptr::null());
            shim_err_ShowUnacceptableApplicationVersionError();
            shim_err_ShowUnacceptableAddOnContentVersionError();
            shim_err_ReportMultimediaError(0x1234, core::ptr::null());
        }
        let mut linker = Linker::new();
        register_err(&mut linker);
        assert!(linker.resolve_symbol("_ZN2nn3err9ShowErrorERKNS0_18ErrorResultVariantE").1);
    }

    #[test]
    fn backtrace_is_empty_and_leaves_the_buffer_alone() {
        let mut out = [7u64; 4];
        assert_eq!(unsafe { shim_diag_GetBacktrace(out.as_mut_ptr(), 4) }, 0);
        assert_eq!(out, [7; 4]);
    }

    #[test]
    fn module_path_is_empty_and_respects_the_size() {
        let mut buf = [b'a' as c_char; 4];
        assert_eq!(unsafe { shim_diag_GetModulePath(buf.as_mut_ptr(), buf.len(), 0x1000) }, 0);
        assert_eq!(buf[0], 0);
        assert_eq!(buf[1], b'a' as c_char);

        let mut untouched = [b'a' as c_char; 1];
        assert_eq!(unsafe { shim_diag_GetModulePath(untouched.as_mut_ptr(), 0, 0) }, 0);
        assert_eq!(untouched[0], b'a' as c_char);
        assert_eq!(unsafe { shim_diag_GetModulePath(core::ptr::null_mut(), 16, 0) }, 0);
    }

    #[test]
    fn log_message_is_formatted_and_trimmed() {
        let mut buf = [0u8; 64];
        let fmt = c"value=%d name=%s\n";
        let name = c"kanso";
        let msg = unsafe { format_log_message(&mut buf, fmt.as_ptr(), [7, name.as_ptr() as u64, 0, 0, 0, 0]) };
        assert_eq!(msg, "value=7 name=kanso");
        unsafe { shim_diag_LogImpl(core::ptr::null(), fmt.as_ptr(), 7, name.as_ptr() as u64, 0, 0, 0, 0) };
        unsafe { shim_diag_LogImpl(core::ptr::null(), core::ptr::null(), 0, 0, 0, 0, 0, 0) };
    }

    #[test]
    fn utf8_prefix_cuts_at_invalid_bytes() {
        assert_eq!(utf8_prefix(b"ok\xffrest"), "ok");
        assert_eq!(utf8_prefix(b"fine"), "fine");
    }
}
