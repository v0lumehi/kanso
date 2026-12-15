//! The NVIDIA driver service `nvdrv`, answered by the loader.
//!
//! On a Switch 2 a program gets no `nvdrv` from the service manager (libounce gets its session from GSV), and
//! the video devices of the driver are not reachable (measured, commit becf04a). The SDK of a Switch 1 game
//! opens `nvdrv` in `nv::InitializeGraphics`, and its video library (NvMM) talks to NVDEC and VIC through it.
//! So the loader gives the game a stood-in session (`0x4xxx_xxxx`) for `nvdrv` (also `nvdrv:a`, `nvdrv:s`,
//! `nvdrv:t`) and answers its messages with [`kanso_nvdrv::service::NvDrv`]: one service for all sessions.
//!
//! - Routing: `svc::ipc` sends `sm:GetService("nvdrv")` to [`open_from_sm`] without asking sm, and the
//!   messages of a session ([`is_session`]) to [`answer`]; `svc` sends `svcSendSyncRequestWithUserBuffer` of
//!   a session to [`answer`] too, and `svcCloseHandle` to [`on_handle_closed`].
//! - [`wire`]: the HIPC/CMIF message (auto-select buffers, handles, pid) and the encoded answer.
//! - [`platform`]: the `NvPlatform` of the loader (memory checks, events, log, trace files).
//! - [`viddec`]: the Switch 2 hardware video decoder under NVDEC (`libounce` GSV1 `viddec`).
//!
//! Flag files: `sdmc:/kanso/nvdrv_off` turns the whole emulation off (then the SDK start does not run and
//! `nvdrv` is refused, as before); `sdmc:/kanso/nvdrv_trace` logs each command and keeps engine inputs.
//!
//! A message is answered with the shim lock held (the service allocates) and with the lock of the service
//! held, on a stack of the service (the decoder needs more than the 64 KiB stack of the SVC hook).

pub(crate) mod platform;
pub(crate) mod viddec;
pub(crate) mod wire;

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

use kanso_nvdrv::engine::Timing;
use kanso_nvdrv::request::Request;
use kanso_nvdrv::service::NvDrv;
use kanso_svc::hipc::{read_u32_le, CONTROL_CLONE, CONTROL_CLONE_EX, CONTROL_QUERY_POINTER_BUFFER_SIZE, TLS_MSG_SIZE};
use kanso_svc::{is_stood_handle, StoodTable, RESULT_SESSION_CLOSED};

use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust, log_rust_locked};

use platform::LoaderPlatform;
use wire::Incoming;

/// Flag file: the emulation of `nvdrv` is off.
pub(crate) const OFF_FLAG: &str = "sdmc:/kanso/nvdrv_off";

/// The SVC number of `svcSendSyncRequestWithUserBuffer`.
pub(crate) const SVC_SEND_SYNC_REQUEST_WITH_USER_BUFFER: u32 = 0x22;

/// The pointer buffer size that QueryPointerBufferSize answers. Not measured on a console: 0x8000 is what
/// the emulators answer for their services. The loader reads both kinds of auto-select buffer, so the value
/// only decides which kind the client sends.
const POINTER_BUFFER_SIZE: u16 = 0x8000;

/// `sf` "unknown command" (2010-0221): the answer to a control command or a message that the loader does
/// not serve.
const RESULT_UNKNOWN_COMMAND: u32 = 10 | (221 << 9);

/// Most sessions open at the same time.
const MAX_SESSIONS: usize = 32;

/// 0: not read yet, 1: on, 2: off.
static MODE: AtomicU8 = AtomicU8::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
static USER_BUFFER_SEEN: AtomicBool = AtomicBool::new(false);
/// Bit `n`: command `n` was seen once (its descriptors are logged the first time).
static CMDS_SEEN: AtomicU64 = AtomicU64::new(0);
static UNPAIRED_LOGGED: AtomicBool = AtomicBool::new(false);
static BAD_LOGS: AtomicU8 = AtomicU8::new(0);

static SESSIONS: SpinLock<[u32; MAX_SESSIONS]> = SpinLock::new_ranked([0u32; MAX_SESSIONS], "NVDRV_SESSIONS", 39);

/// The service and its platform. Only used under [`SERVICE`].
struct Service {
    drv: NvDrv,
    plat: LoaderPlatform,
    /// A measurement for the log: per message, the wait for the shim lock, the wait for the lock of the
    /// service, and the work.
    wait_shim: Timing,
    wait_service: Timing,
    work: Timing,
}

// SAFETY: the service is only reached through the lock, by one thread at a time.
unsafe impl Send for Service {}

static SERVICE: SpinLock<Service> = SpinLock::new_ranked(
    Service {
        drv: NvDrv::new(),
        plat: LoaderPlatform::new(),
        wait_shim: Timing::new(),
        wait_service: Timing::new(),
        work: Timing::new(),
    },
    "NVDRV",
    30,
);

/// `true` when the emulation is on (the flag file [`OFF_FLAG`] does not exist). Reads the flag once; takes
/// the shim lock for that, so the caller must not hold it.
pub(crate) fn emulation_on() -> bool {
    match MODE.load(Ordering::Acquire) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    let off = unsafe {
        let g = kanso_shims_tls_enter();
        let off = crate::nso_loader::file_exists_non_dir(OFF_FLAG);
        kanso_shims_tls_exit(g);
        off
    };
    MODE.store(if off { 2 } else { 1 }, Ordering::Release);
    if off {
        log_rust(format_args!("[nvdrv] emulation off ({OFF_FLAG}): no SDK graphics start, 'nvdrv' is refused"));
    }
    !off
}

/// `true` for the names of the service that the loader answers (when the emulation is on).
pub(crate) fn serves(name: &str) -> bool {
    answered_without_sm(name, emulation_on())
}

/// Whether `sm:GetService(name)` is answered by the loader before sm is asked. sm would make a donor title whose
/// access list names `nvdrv` wait for ever, since a Switch 2 registers no `nvdrv` for the game (run ssbu45).
fn answered_without_sm(name: &str, emulation: bool) -> bool {
    emulation && matches!(name, "nvdrv" | "nvdrv:a" | "nvdrv:s" | "nvdrv:t")
}

/// `true` when `h` is an open session of the emulated service.
pub(crate) fn is_session(h: u32) -> bool {
    is_stood_handle(h) && SESSIONS.lock().contains(&h)
}

fn add_session(h: u32) -> bool {
    let mut s = SESSIONS.lock();
    match s.iter_mut().find(|x| **x == 0) {
        Some(slot) => {
            *slot = h;
            true
        }
        None => false,
    }
}

fn remove_session(h: u32) -> bool {
    let mut s = SESSIONS.lock();
    match s.iter_mut().find(|x| **x == h) {
        Some(slot) => {
            *slot = 0;
            true
        }
        None => false,
    }
}

/// Answers `sm:GetService(name)` with a new session of the emulated service in `m` (the message buffer).
/// `false` when no session could be made (the caller then asks sm).
///
/// # Safety
/// `m` is the TLS message of the calling thread. Shim lock not held.
pub(crate) unsafe fn open_from_sm(m: &mut [u8; TLS_MSG_SIZE], has_sfci: bool, name: &str) -> bool {
    if !STARTED.swap(true, Ordering::AcqRel) {
        log_rust(format_args!(
            "[nvdrv] service started: the loader answers '{name}' (sm is not asked); off with {OFF_FLAG}"
        ));
    }
    let h = crate::svc::stood::stood_alloc_handle();
    if !add_session(h) {
        log_rust(format_args!("[nvdrv] no free session for '{name}' ({MAX_SESSIONS} open): refused"));
        return false;
    }
    StoodTable::encode_sm_stood_reply(m, h, has_sfci);
    log_rust(format_args!("[nvdrv] session 0x{h:x} opened ('{name}')"));
    true
}

/// The game closed a handle. Ends the session when `h` is one.
pub(crate) fn on_handle_closed(h: u32) {
    if is_stood_handle(h) && remove_session(h) {
        log_rust(format_args!("[nvdrv] session 0x{h:x} closed (svcCloseHandle)"));
    }
}

/// One message to answer, handed to the stack of the service.
struct Job {
    req: [u8; TLS_MSG_SIZE],
    out: [u8; TLS_MSG_SIZE],
    handle: u32,
    rc: u32,
    write: bool,
    vic_out: Option<(u64, u64, u32)>,
    svc: *mut Service,
}

/// Registers an external NVN CPU memory range as an `nvmap` handle (acquires `SHIM_LOCK` rank 20 before
/// `SERVICE` rank 30; caller must hold no spinlock).
pub(crate) fn register_external_mem(addr: u64, size: u32, align: u32, kind: u8) -> Option<u32> {
    let g = unsafe { kanso_shims_tls_enter() };
    let h = {
        let mut svc = SERVICE.lock();
        svc.drv.register_external_mem(addr, size, align, kind)
    };
    unsafe { kanso_shims_tls_exit(g) };
    h
}

/// Releases an external `nvmap` handle registered via [`register_external_mem`] (caller must hold no spinlock).
pub(crate) fn release_external_mem(handle: u32) {
    if handle == 0 {
        return;
    }
    let g = unsafe { kanso_shims_tls_enter() };
    {
        let mut svc = SERVICE.lock();
        svc.drv.release_external_mem(handle);
    }
    unsafe { kanso_shims_tls_exit(g) };
}

/// Answers the message at `msg` (`len` bytes: the TLS message, or the buffer of
/// `svcSendSyncRequestWithUserBuffer`) of the session `h`. Gives the result of the SVC; the answer is written
/// into `msg`.
///
/// # Safety
/// `msg` is valid for `len` bytes. Shim lock not held by an outer frame of another stack switch of this
/// module (the service is not reentrant).
pub(crate) unsafe fn answer(msg: *mut u8, len: usize, h: u32, user_buffer: bool) -> u32 {
    if msg.is_null() || len < 8 {
        return RESULT_SESSION_CLOSED;
    }
    let n = len.min(TLS_MSG_SIZE);
    let mut job = Job {
        req: [0u8; TLS_MSG_SIZE],
        out: [0u8; TLS_MSG_SIZE],
        handle: h,
        rc: 0,
        write: false,
        vic_out: None,
        svc: core::ptr::null_mut(),
    };
    core::ptr::copy_nonoverlapping(msg, job.req.as_mut_ptr(), n);

    let t0 = arm_get_system_tick();
    let g = kanso_shims_tls_enter();
    let t1 = arm_get_system_tick();
    if user_buffer && !USER_BUFFER_SEEN.swap(true, Ordering::Relaxed) {
        log_rust_locked(format_args!(
            "[nvdrv] the client uses svcSendSyncRequestWithUserBuffer (buffer 0x{:x}, 0x{len:x} bytes)",
            msg as usize
        ));
    }
    {
        let mut svc = SERVICE.lock();
        let t2 = arm_get_system_tick();
        job.svc = &mut *svc as *mut Service;
        on_service_stack(&mut job);
        let t3 = arm_get_system_tick();
        note_times(&mut svc, t1 - t0, t2 - t1, t3 - t2);
        if platform::trace_on() {
            log_stack_depth();
        }
    }
    kanso_shims_tls_exit(g);

    if let Some((cpu, size, linear_pitch)) = job.vic_out {
        crate::ovk_nvn::nvx::mark_textures_dirty_for_cpu_range(cpu, size, linear_pitch);
    }

    if job.write {
        core::ptr::copy_nonoverlapping(job.out.as_ptr(), msg, n);
    }
    job.rc
}

fn ticks_to_ns(t: u64) -> u64 {
    ((t as u128) * 1_000_000_000 / u128::from(arm_get_system_tick_freq().max(1))) as u64
}

/// Adds the times of one message; logs one line at the end of each window of [`Timing::WINDOW`] messages.
///
/// # Safety
/// Shim lock held.
unsafe fn note_times(svc: &mut Service, shim: u64, service: u64, work: u64) {
    let a = svc.wait_shim.add(ticks_to_ns(shim));
    let b = svc.wait_service.add(ticks_to_ns(service));
    let c = svc.work.add(ticks_to_ns(work));
    if let (Some(a), Some(b), Some(c)) = (a, b, c) {
        log_rust_locked(format_args!(
            "[nvdrv] time of the last {} messages (average / longest, us): wait for the shim lock {} / {}, wait for the service {} / {}, work {} / {}",
            a.runs, a.avg_us, a.max_us, b.avg_us, b.max_us, c.avg_us, c.max_us
        ));
    }
}

unsafe extern "C" fn job_entry(ctx: *mut c_void) {
    let job = &mut *(ctx as *mut Job);
    let svc = &mut *job.svc;
    let (rc, write) = process(&job.req, job.handle, &mut job.out, svc);
    job.rc = rc;
    job.write = write;
    job.vic_out = svc.drv.take_last_vic_output();
}

/// Answers one message. Gives the SVC result and whether `out` holds an answer.
unsafe fn process(req: &[u8], h: u32, out: &mut [u8], svc: &mut Service) -> (u32, bool) {
    platform::load_trace_flag();
    match wire::classify(req) {
        Incoming::Close => {
            if remove_session(h) {
                log_rust_locked(format_args!("[nvdrv] session 0x{h:x} closed (Close message)"));
            }
            (RESULT_SESSION_CLOSED, false)
        }
        Incoming::Control { cmd } => control(cmd, h, out),
        Incoming::Request(c) => {
            let bit = 1u64 << (c.cmd & 63);
            if c.cmd < 64 && CMDS_SEEN.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                log_rust_locked(format_args!(
                    "[nvdrv] first command {} on 0x{h:x}: type {} X{} A{} B{} W{} C{} recv-mode {} moves {} copies {:x?} pid {:?} data {} bytes",
                    c.cmd,
                    req[0] as u32 | ((req[1] as u32) << 8),
                    c.shape.x,
                    c.shape.a,
                    c.shape.b,
                    c.shape.w,
                    c.shape.c,
                    c.shape.recv_mode,
                    c.shape.move_handles,
                    c.copy_handles,
                    c.pid,
                    c.data.len()
                ));
            }
            if c.shape.unpaired() && !UNPAIRED_LOGGED.swap(true, Ordering::Relaxed) {
                log_rust_locked(format_args!(
                    "[nvdrv] command {}: the buffers are not auto-select pairs (X{} A{} B{} W{} C{}); paired by order",
                    c.cmd, c.shape.x, c.shape.a, c.shape.b, c.shape.w, c.shape.c
                ));
            }
            if platform::trace_on() {
                // One line before the command runs, so that a run that dies inside a command names it (the
                // crate logs its own line only when the command is done). Super Mario Galaxy died without a
                // crash report right after its first video frame (run mario11).
                log_rust_locked(format_args!(
                    "[nvdrv] begin command {} on 0x{h:x}: words {:08x} {:08x} (for an ioctl: fd, code)",
                    c.cmd,
                    read_u32_le(c.data, 0).unwrap_or(0),
                    read_u32_le(c.data, 4).unwrap_or(0)
                ));
            }
            let r = Request {
                cmd: c.cmd,
                data: c.data,
                in_bufs: &c.in_bufs,
                out_bufs: &c.out_bufs,
                copy_handles: &c.copy_handles,
                pid: c.pid,
            };
            let Service { drv, plat, .. } = svc;
            let mut reply = drv.handle(&r, plat);
            // A handle in an answer is a new handle for the receiver: the game gets a copy of an event of the
            // loader, so its close does not close the handle that the service keeps.
            for h in reply.copy_handles.iter_mut() {
                if let Some(copy) = crate::svc::events::duplicate(*h) {
                    *h = copy;
                }
            }
            if wire::encode_reply(out, &reply).is_some() {
                return (0, true);
            }
            log_rust_locked(format_args!(
                "[nvdrv] the answer to command {} does not fit the message ({} bytes, {} handles)",
                c.cmd,
                reply.data.len(),
                reply.copy_handles.len()
            ));
            (0, wire::encode_plain(out, RESULT_UNKNOWN_COMMAND, &[], &[]).is_some())
        }
        Incoming::Bad(why) => {
            if BAD_LOGS.fetch_add(1, Ordering::Relaxed) < 8 {
                log_rust_locked(format_args!(
                    "[nvdrv] message on 0x{h:x} not answered: {why}; words {:08x} {:08x} {:08x} {:08x} {:08x} {:08x} {:08x} {:08x}",
                    read_u32_le(req, 0).unwrap_or(0),
                    read_u32_le(req, 4).unwrap_or(0),
                    read_u32_le(req, 8).unwrap_or(0),
                    read_u32_le(req, 12).unwrap_or(0),
                    read_u32_le(req, 16).unwrap_or(0),
                    read_u32_le(req, 20).unwrap_or(0),
                    read_u32_le(req, 24).unwrap_or(0),
                    read_u32_le(req, 28).unwrap_or(0)
                ));
            }
            (0, wire::encode_plain(out, RESULT_UNKNOWN_COMMAND, &[], &[]).is_some())
        }
    }
}

/// Answers a control command of a session.
fn control(cmd: u32, h: u32, out: &mut [u8]) -> (u32, bool) {
    match cmd {
        CONTROL_CLONE | CONTROL_CLONE_EX => {
            let nh = crate::svc::stood::stood_alloc_handle();
            if !add_session(nh) {
                log_rust_locked(format_args!("[nvdrv] clone of 0x{h:x} refused: {MAX_SESSIONS} sessions are open"));
                return (0, wire::encode_plain(out, RESULT_UNKNOWN_COMMAND, &[], &[]).is_some());
            }
            log_rust_locked(format_args!("[nvdrv] session 0x{nh:x} opened (clone of 0x{h:x})"));
            (0, wire::encode_plain(out, 0, &[], &[nh]).is_some())
        }
        CONTROL_QUERY_POINTER_BUFFER_SIZE => {
            (0, wire::encode_plain(out, 0, &POINTER_BUFFER_SIZE.to_le_bytes(), &[]).is_some())
        }
        _ => {
            // ConvertToDomain (0), CopyFromCurrentDomain (1) and others: the sessions are not domains.
            log_rust_locked(format_args!(
                "[nvdrv] control command {cmd} on 0x{h:x} is not served (answered 0x{RESULT_UNKNOWN_COMMAND:x})"
            ));
            (0, wire::encode_plain(out, RESULT_UNKNOWN_COMMAND, &[], &[]).is_some())
        }
    }
}

// The stack of the service. Only used under the lock of the service.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
const STACK_SIZE: usize = 512 << 10;

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[repr(C, align(16))]
struct ServiceStack([u8; STACK_SIZE]);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static mut SERVICE_STACK: ServiceStack = ServiceStack([0u8; STACK_SIZE]);

// kanso_nvdrv_call_on_stack(func, ctx, stack_top): calls func(ctx) with sp = stack_top, then returns on the
// stack of the caller.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
core::arch::global_asm!(
    r#"
    .section .text.kanso_nvdrv_call_on_stack, "ax", %progbits
    .balign 4
    .global kanso_nvdrv_call_on_stack
    .type kanso_nvdrv_call_on_stack, %function
kanso_nvdrv_call_on_stack:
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
    mov x11, sp
    mov sp, x2
    str x11, [sp, #-16]!
    blr x9
    ldr x11, [sp], #16
    mov sp, x11
    add sp, sp, #80
    ldp x29, x30, [sp], #16
    ret
    "#
);

/// The service stack: start address and size. The caller's sp is kept in its top 16 bytes (see
/// `svc::gc_context`).
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn service_stack_range() -> (u64, u64) {
    (core::ptr::addr_of!(SERVICE_STACK) as u64, STACK_SIZE as u64)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe extern "C" {
    fn kanso_nvdrv_call_on_stack(func: unsafe extern "C" fn(*mut c_void), ctx: *mut c_void, stack_top: *mut u8);
}

/// No service stack on the host.
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub(crate) fn service_stack_range() -> (u64, u64) {
    (0, 0)
}

/// Runs the job on the stack of the service.
///
/// # Safety
/// The lock of the service held.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe fn on_service_stack(job: &mut Job) {
    let top = core::ptr::addr_of_mut!(SERVICE_STACK).cast::<u8>().add(STACK_SIZE);
    kanso_nvdrv_call_on_stack(job_entry, (job as *mut Job).cast(), top);
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
unsafe fn on_service_stack(job: &mut Job) {
    job_entry((job as *mut Job).cast());
}

/// The deepest use of the stack of the service that was logged, in bytes.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static STACK_LOGGED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The bytes of a stack of `stack.len()` bytes that a call used: the stack grows down from its end and starts
/// with zeros, so the first byte that is not zero is the deepest point a call wrote.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(crate) fn stack_used(stack: &[u8]) -> usize {
    stack.iter().position(|&b| b != 0).map_or(0, |i| stack.len() - i)
}

/// Logs the use of the stack of the service each time it is 8 KiB deeper than the last logged use. Below the
/// stack is the stack of the driver (`kanso_nvk_stack`), so a call that used all of it wrote over memory of
/// the driver. A measurement: Super Mario Galaxy took down the whole system a few milliseconds after the first
/// video frame decoded on this stack (runs mario11 to mario15).
///
/// # Safety
/// Shim lock and no call on the stack of the service.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
unsafe fn log_stack_depth() {
    let stack = &*core::ptr::addr_of!(SERVICE_STACK.0);
    let used = stack_used(stack);
    if used >= STACK_LOGGED.load(Ordering::Relaxed) + (8 << 10) {
        STACK_LOGGED.store(used, Ordering::Relaxed);
        log_rust_locked(format_args!(
            "[nvdrv] the stack of the service was used {} KiB deep of {} KiB{}",
            used >> 10,
            STACK_SIZE >> 10,
            if used >= STACK_SIZE {
                ": all of it, the calls wrote below it (over the stack of the driver)"
            } else {
                ""
            }
        ));
    }
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
unsafe fn log_stack_depth() {}

#[cfg(test)]
mod tests {

    #[test]
    fn the_driver_service_is_answered_before_sm_is_asked() {
        for name in ["nvdrv", "nvdrv:a", "nvdrv:s", "nvdrv:t"] {
            assert!(answered_without_sm(name, true), "{name}");
            assert!(!answered_without_sm(name, false), "{name} with sdmc:/kanso/nvdrv_off");
        }
        assert!(!answered_without_sm("nvdrv:x", true));
        assert!(!answered_without_sm("hid", true));
    }

    use super::*;
    use kanso_svc::hipc::{find_magic, first_answer_handle, SFCI_MAGIC};

    fn control_msg(cmd: u32) -> [u8; TLS_MSG_SIZE] {
        let mut m = [0u8; TLS_MSG_SIZE];
        m[0] = 5;
        m[4] = 8;
        m[16..20].copy_from_slice(&SFCI_MAGIC.to_le_bytes());
        m[24..28].copy_from_slice(&cmd.to_le_bytes());
        m
    }

    #[test]
    fn the_use_of_a_stack_is_counted_from_its_end() {
        let mut s = [0u8; 64];
        assert_eq!(stack_used(&s), 0);
        s[60] = 1;
        assert_eq!(stack_used(&s), 4);
        s[10] = 7;
        assert_eq!(stack_used(&s), 54);
        s[0] = 1;
        assert_eq!(stack_used(&s), 64);
    }

    #[test]
    fn names_of_the_service() {
        MODE.store(1, Ordering::Release);
        assert!(serves("nvdrv"));
        assert!(serves("nvdrv:t"));
        assert!(!serves("nvdrv:x"));
        assert!(!serves("nvmemp"));
        MODE.store(2, Ordering::Release);
        assert!(!serves("nvdrv"));
        MODE.store(0, Ordering::Release);
    }

    #[test]
    fn sessions_open_clone_query_and_close() {
        let h = 0x4ABC_0001;
        assert!(add_session(h));
        assert!(is_session(h));
        assert!(!is_session(0x1234));

        let mut m = control_msg(3);
        let rc = unsafe { answer(m.as_mut_ptr(), m.len(), h, false) };
        assert_eq!(rc, 0);
        let o = find_magic(&m, *b"SFCO").unwrap();
        assert_eq!(read_u32_le(&m, o + 8), Some(0));
        assert_eq!(read_u32_le(&m, o + 16).map(|w| w & 0xFFFF), Some(u32::from(POINTER_BUFFER_SIZE)));

        let mut m = control_msg(4);
        assert_eq!(unsafe { answer(m.as_mut_ptr(), m.len(), h, false) }, 0);
        let clone = first_answer_handle(&m);
        assert!(is_stood_handle(clone));
        assert!(is_session(clone));
        on_handle_closed(clone);
        assert!(!is_session(clone));

        let mut m = control_msg(0);
        assert_eq!(unsafe { answer(m.as_mut_ptr(), m.len(), h, false) }, 0);
        let o = find_magic(&m, *b"SFCO").unwrap();
        assert_eq!(read_u32_le(&m, o + 8), Some(RESULT_UNKNOWN_COMMAND));

        let mut close = [0u8; TLS_MSG_SIZE];
        close[0] = 2;
        assert_eq!(unsafe { answer(close.as_mut_ptr(), close.len(), h, false) }, RESULT_SESSION_CLOSED);
        assert!(!is_session(h));
    }
}
