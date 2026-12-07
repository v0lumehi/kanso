//! Switch 2 MTP server lifecycle: owns the `kanso-mtp` worker thread
//! ([`MtpResponder`] + [`UsbDsTransport`] + [`SwitchMtpFs`]), console serial lookup
//! (`setsysGetSerialNumber`), and the shared [`MtpStatus`] block.
//!
//! The API is UI-agnostic so any NRO (menu or loader) can host the same server.
//!
//! [`MtpResponder`]: kanso_mtp::MtpResponder
//! [`UsbDsTransport`]: crate::usb_ds::UsbDsTransport
//! [`SwitchMtpFs`]: crate::mtp_fs::SwitchMtpFs
//! [`MtpStatus`]: kanso_mtp::MtpStatus

/// Worker thread stack size used for the MTP responder thread.
pub const WORKER_STACK_SIZE: usize = 0x20000;

/// CPU id passed to `threadCreate` when the requested core is rejected.
pub const FALLBACK_CORE: i32 = -2;

#[cfg(target_os = "none")]
mod imp {
    use super::{FALLBACK_CORE, WORKER_STACK_SIZE};
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use core::cell::UnsafeCell;
    use core::ffi::c_void;
    use core::sync::atomic::{AtomicBool, Ordering};

    use kanso_mtp::{AppState, MtpConfig, MtpResponder, MtpStatus, StatusSnapshot};

    use crate::ffi::{
        r_description, r_failed, r_module, r_succeeded, setsysExit, setsysGetSerialNumber,
        setsysInitialize, threadClose, threadCreate, threadStart, threadWaitForExit,
        SetSysSerialNumber, Thread,
    };
    use crate::mtp_fs::SwitchMtpFs;
    use crate::paths::cstr_from_bytes;
    use crate::usb_ds::UsbDsTransport;

    struct PinnedCell<T>(UnsafeCell<T>);

    // SAFETY: Server functions are invoked from a single control thread and worker
    // ownership is transferred exclusively across `threadStart` / `threadWaitForExit`.
    unsafe impl<T> Sync for PinnedCell<T> {}

    impl<T> PinnedCell<T> {
        const fn new(val: T) -> Self {
            Self(UnsafeCell::new(val))
        }

        #[allow(clippy::mut_from_ref)]
        unsafe fn get_mut(&self) -> &mut T {
            &mut *self.0.get()
        }

        fn as_ptr(&self) -> *mut T {
            self.0.get()
        }
    }

    struct MtpWorkerCtx {
        responder: MtpResponder<'static>,
        tp: Box<UsbDsTransport>,
        fs: SwitchMtpFs,
    }

    struct ServerState {
        active: bool,
        thread_alive: bool,
        worker_ctx: *mut MtpWorkerCtx,
    }

    static MTP_STATUS: MtpStatus = MtpStatus::new();
    static MTP_STOP: AtomicBool = AtomicBool::new(false);
    static MTP_THREAD: PinnedCell<Thread> = PinnedCell::new(Thread::zeroed());
    static SERVER: PinnedCell<ServerState> = PinnedCell::new(ServerState {
        active: false,
        thread_alive: false,
        worker_ctx: core::ptr::null_mut(),
    });

    extern "C" fn mtp_worker_fn(arg: *mut c_void) {
        if arg.is_null() {
            return;
        }
        let ctx = unsafe { &mut *(arg as *mut MtpWorkerCtx) };
        ctx.responder.run(&mut ctx.fs, ctx.tp.as_mut());
    }

    fn read_console_serial() -> String {
        let mut serial = String::from("KANSO0000001");
        unsafe {
            if r_succeeded(setsysInitialize()) {
                let mut sn = SetSysSerialNumber::default();
                if r_succeeded(setsysGetSerialNumber(&mut sn)) {
                    let s = cstr_from_bytes(&sn.number);
                    if !s.is_empty() {
                        serial = String::from(s);
                    }
                }
                setsysExit();
            }
        }
        serial
    }

    /// Stops the worker thread (if any), tears down `usb:ds`, and marks the server inactive.
    /// Safe to call repeatedly.
    pub fn stop() {
        unsafe {
            let st = SERVER.get_mut();
            if !st.active && !st.thread_alive && st.worker_ctx.is_null() {
                return;
            }
            MTP_STOP.store(true, Ordering::Release);
            if st.thread_alive {
                let _ = threadWaitForExit(MTP_THREAD.as_ptr());
                let _ = threadClose(MTP_THREAD.as_ptr());
                st.thread_alive = false;
            }
            if !st.worker_ctx.is_null() {
                let mut ctx = Box::from_raw(st.worker_ctx);
                st.worker_ctx = core::ptr::null_mut();
                ctx.tp.exit();
                drop(ctx);
            }
            st.active = false;
        }
    }

    /// Starts the MTP server on a worker thread with priority `prio` pinned to `core`
    /// (retrying on [`FALLBACK_CORE`] if `core` is rejected).
    ///
    /// No-op returning `Ok(())` if the server is already active. On failure the error is
    /// also recorded in [`status`] and the server stays *active* (in the error state)
    /// until [`stop`] is called, so UIs can display it.
    pub fn start(prio: i32, core: i32) -> Result<(), String> {
        unsafe {
            let st = SERVER.get_mut();
            if st.active {
                return Ok(());
            }

            MTP_STATUS.reset();
            MTP_STATUS.set_state(AppState::Starting);
            MTP_STOP.store(false, Ordering::Release);

            let serial = read_console_serial();
            let cfg = MtpConfig {
                serial: serial.clone(),
                ..MtpConfig::default()
            };

            let Ok(responder) = MtpResponder::try_new(cfg, &MTP_STATUS) else {
                let msg = String::from("Failed to initialize MTP buffers");
                MTP_STATUS.set_error(&msg);
                st.active = true;
                return Err(msg);
            };

            let mut tp = Box::new(UsbDsTransport::new(&MTP_STOP, &MTP_STATUS, &serial));
            if tp.init().is_err() {
                let rc = tp.last_result();
                let msg = format!(
                    "USB setup failed ({}): {:04}-{:04}",
                    tp.last_step(),
                    2000 + r_module(rc),
                    r_description(rc)
                );
                MTP_STATUS.set_error(&msg);
                drop(tp);
                drop(responder);
                st.active = true;
                return Err(msg);
            }

            let ctx_ptr = Box::into_raw(Box::new(MtpWorkerCtx {
                responder,
                tp,
                fs: SwitchMtpFs,
            }));

            let mut rc = threadCreate(
                MTP_THREAD.as_ptr(),
                mtp_worker_fn,
                ctx_ptr as *mut c_void,
                core::ptr::null_mut(),
                WORKER_STACK_SIZE,
                prio,
                core,
            );
            if r_failed(rc) && core != FALLBACK_CORE {
                rc = threadCreate(
                    MTP_THREAD.as_ptr(),
                    mtp_worker_fn,
                    ctx_ptr as *mut c_void,
                    core::ptr::null_mut(),
                    WORKER_STACK_SIZE,
                    prio,
                    FALLBACK_CORE,
                );
            }
            if r_succeeded(rc) {
                rc = threadStart(MTP_THREAD.as_ptr());
                if r_succeeded(rc) {
                    st.thread_alive = true;
                    st.worker_ctx = ctx_ptr;
                } else {
                    let _ = threadClose(MTP_THREAD.as_ptr());
                }
            }
            st.active = true;
            if !st.thread_alive {
                let msg = format!("MTP thread start failed: 0x{rc:x}");
                MTP_STATUS.set_error(&msg);
                let mut ctx = Box::from_raw(ctx_ptr);
                ctx.tp.exit();
                drop(ctx);
                return Err(msg);
            }
            Ok(())
        }
    }

    /// `true` between a [`start`] call (successful or failed) and the next [`stop`].
    pub fn is_active() -> bool {
        unsafe { SERVER.get_mut().active }
    }

    /// Lock-free snapshot of the shared MTP status block.
    pub fn status() -> StatusSnapshot {
        MTP_STATUS.snapshot()
    }
}

#[cfg(target_os = "none")]
pub use imp::*;
