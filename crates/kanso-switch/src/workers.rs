//! Background worker threads (unpacker + async cover decoder) with address-pinned
//! `libounce` `Mutex`, `CondVar`, and `Thread` primitives.

use alloc::string::String;
use alloc::vec::Vec;
use kanso_core::image::RgbaImage;

#[allow(dead_code)]
#[derive(Default)]
struct CoverState {
    thread_alive: bool,
    stop: bool,
    busy: bool,
    job_pending: bool,
    job_gen: u32,
    job_slot: usize,
    job_path: Option<String>,
    job_embedded: Option<Vec<u8>>,
    result_ready: bool,
    res_gen: u32,
    res_slot: usize,
    res_img: Option<RgbaImage>,
}

impl CoverState {
    const fn new_const() -> Self {
        Self {
            thread_alive: false,
            stop: false,
            busy: false,
            job_pending: false,
            job_gen: 0,
            job_slot: 0,
            job_path: None,
            job_embedded: None,
            result_ready: false,
            res_gen: 0,
            res_slot: 0,
            res_img: None,
        }
    }

    fn reset_on_init(&mut self) {
        self.thread_alive = true;
        self.stop = false;
        self.busy = false;
        self.job_pending = false;
        self.result_ready = false;
    }

    fn begin_shutdown(&mut self) -> bool {
        let alive = self.thread_alive;
        if alive {
            self.stop = true;
        }
        alive
    }

    fn finish_shutdown(&mut self) {
        self.thread_alive = false;
        self.stop = false;
        self.busy = false;
        self.job_pending = false;
        self.result_ready = false;
        self.job_path = None;
        self.job_embedded = None;
        self.res_img = None;
    }
}

#[cfg(target_os = "none")]
mod imp {
    use super::CoverState;
    use alloc::format;
    use alloc::string::String;
    use core::cell::UnsafeCell;
    use core::ffi::c_void;

    use kanso_core::image::RgbaImage;
    use kanso_core::platform::{UnpackState as CoreUnpackState, UnpackStatus};
    use kanso_unpack::{
        run_nup_unpack, run_unpack, CancelToken, ProgressSink, UnpackProgress,
        UnpackState as DomainUnpackState,
    };

    use crate::ffi::{
        condvar_init, condvar_wait, condvar_wake_one, mutexLock, mutexUnlock, mutex_init,
        r_failed, r_succeeded, threadClose, threadCreate, threadStart, threadWaitForExit, CondVar,
        Mutex, Thread,
    };
    use crate::fs::sd_read_file;
    use crate::unpack_io::{SwitchUnpackFs, SwitchZstdCodec};

    struct PinnedCell<T>(UnsafeCell<T>);

    // SAFETY: Access is synchronized via `libounce` `Mutex` or occurs only after `threadWaitForExit`.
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

    // --- Unpack worker ---

    struct UnpackJob {
        base: String,
        update: Option<String>,
        out_dir: String,
    }

    struct UnpackShared {
        thread_alive: bool,
        prog: UnpackProgress,
        job: Option<UnpackJob>,
    }

    static UNPACK_MTX: PinnedCell<Mutex> = PinnedCell::new(0);
    static UNPACK_THREAD: PinnedCell<Thread> = PinnedCell::new(Thread::zeroed());
    static UNPACK_CANCEL: CancelToken = CancelToken::new();
    static UNPACK_SHARED: PinnedCell<UnpackShared> = PinnedCell::new(UnpackShared {
        thread_alive: false,
        prog: UnpackProgress {
            state: DomainUnpackState::Idle,
            bytes_done: 0,
            bytes_total: 0,
            phase: String::new(),
            error: String::new(),
            out_dir: String::new(),
        },
        job: None,
    });

    struct LockedProgressSink;

    impl ProgressSink for LockedProgressSink {
        fn on_progress(&mut self, progress: &UnpackProgress) {
            unsafe {
                mutexLock(UNPACK_MTX.as_ptr());
                UNPACK_SHARED.get_mut().prog = progress.clone();
                mutexUnlock(UNPACK_MTX.as_ptr());
            }
        }

        fn now_us(&self) -> u64 {
            let (tick, freq): (u64, u64);
            // SAFETY: reads the AArch64 system counter and its frequency; no memory is touched.
            unsafe {
                core::arch::asm!("mrs {}, cntpct_el0", out(reg) tick, options(nostack, readonly, preserves_flags));
                core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nostack, readonly, preserves_flags));
            }
            if freq == 0 {
                return 0;
            }
            ((u128::from(tick) * 1_000_000) / u128::from(freq)) as u64
        }

        /// Appends the timing line to `sdmc:/kanso/unpack.log` (one line every few seconds).
        fn note(&mut self, line: &str) {
            use crate::ffi::{close, open, write, O_APPEND, O_CREAT, O_WRONLY};
            let mut text = String::from(line);
            text.push('\n');
            // SAFETY: a NUL-terminated path, a valid buffer, and the descriptor is closed again.
            unsafe {
                let fd = open(c"sdmc:/kanso/unpack.log".as_ptr(), O_WRONLY | O_APPEND | O_CREAT, 0o666u32);
                if fd >= 0 {
                    let _ = write(fd, text.as_ptr() as *const c_void, text.len());
                    let _ = close(fd);
                }
            }
        }
    }

    extern "C" fn unpack_worker_fn(_arg: *mut c_void) {
        let (base, update, out_dir) = unsafe {
            mutexLock(UNPACK_MTX.as_ptr());
            let job = UNPACK_SHARED.get_mut().job.take();
            mutexUnlock(UNPACK_MTX.as_ptr());
            match job {
                Some(j) => (j.base, j.update, j.out_dir),
                None => return,
            }
        };

        let mut sink = LockedProgressSink;
        if base.to_ascii_lowercase().ends_with(".nup") {
            let _ = run_nup_unpack(
                &base,
                &out_dir,
                "sdmc:",
                &SwitchUnpackFs,
                &SwitchZstdCodec,
                &mut sink,
                &UNPACK_CANCEL,
            );
            return;
        }
        let _ = run_unpack(
            &base,
            update.as_deref(),
            &out_dir,
            None,
            "sdmc:",
            &SwitchUnpackFs,
            &SwitchZstdCodec,
            &mut sink,
            &UNPACK_CANCEL,
        );
    }

    pub fn unpack_worker_init() {
        unsafe {
            mutex_init(UNPACK_MTX.get_mut());
        }
    }

    pub fn unpack_worker_shutdown() {
        unsafe {
            mutexLock(UNPACK_MTX.as_ptr());
            let alive = UNPACK_SHARED.get_mut().thread_alive;
            mutexUnlock(UNPACK_MTX.as_ptr());
            if alive {
                UNPACK_CANCEL.cancel();
                let _ = threadWaitForExit(UNPACK_THREAD.as_ptr());
                let _ = threadClose(UNPACK_THREAD.as_ptr());
                mutexLock(UNPACK_MTX.as_ptr());
                UNPACK_SHARED.get_mut().thread_alive = false;
                mutexUnlock(UNPACK_MTX.as_ptr());
            }
        }
    }

    pub fn start_unpack(
        base_path: &str,
        update_path: Option<&str>,
        out_dir: &str,
    ) -> Result<(), String> {
        if base_path.is_empty() || out_dir.is_empty() {
            return Err(String::from("Failed to start unpacker (-1)"));
        }
        unsafe {
            mutexLock(UNPACK_MTX.as_ptr());
            let shared = UNPACK_SHARED.get_mut();
            if shared.thread_alive && shared.prog.state == DomainUnpackState::Running {
                mutexUnlock(UNPACK_MTX.as_ptr());
                return Err(String::from("Failed to start unpacker (-2)"));
            }
            if shared.thread_alive {
                mutexUnlock(UNPACK_MTX.as_ptr());
                let _ = threadWaitForExit(UNPACK_THREAD.as_ptr());
                let _ = threadClose(UNPACK_THREAD.as_ptr());
                mutexLock(UNPACK_MTX.as_ptr());
                UNPACK_SHARED.get_mut().thread_alive = false;
            }
            let shared = UNPACK_SHARED.get_mut();
            shared.job = Some(UnpackJob {
                base: String::from(base_path),
                update: update_path.filter(|s| !s.is_empty()).map(String::from),
                out_dir: String::from(out_dir),
            });
            shared.prog = UnpackProgress {
                state: DomainUnpackState::Running,
                bytes_done: 0,
                bytes_total: 0,
                phase: String::from("Starting..."),
                error: String::new(),
                out_dir: String::from(out_dir),
            };
            UNPACK_CANCEL.reset();

            let mut rc = threadCreate(
                UNPACK_THREAD.as_ptr(),
                unpack_worker_fn,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                0x40000,
                0x2C,
                1,
            );
            if r_failed(rc) {
                rc = threadCreate(
                    UNPACK_THREAD.as_ptr(),
                    unpack_worker_fn,
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                    0x40000,
                    0x2C,
                    -2,
                );
            }
            if r_succeeded(rc) {
                rc = threadStart(UNPACK_THREAD.as_ptr());
                if r_succeeded(rc) {
                    shared.thread_alive = true;
                } else {
                    let _ = threadClose(UNPACK_THREAD.as_ptr());
                }
            }
            if r_failed(rc) {
                shared.prog.state = DomainUnpackState::Failed;
                shared.prog.error = format!("threadCreate failed: 0x{rc:x}");
                shared.job = None;
                mutexUnlock(UNPACK_MTX.as_ptr());
                return Err(format!("Failed to start unpacker ({rc})"));
            }
            mutexUnlock(UNPACK_MTX.as_ptr());
            Ok(())
        }
    }

    pub fn poll_unpack() -> Option<UnpackStatus> {
        unsafe {
            mutexLock(UNPACK_MTX.as_ptr());
            let shared = UNPACK_SHARED.get_mut();
            let st = shared.prog.state;
            if st == DomainUnpackState::Idle {
                mutexUnlock(UNPACK_MTX.as_ptr());
                return None;
            }
            let mapped = match st {
                DomainUnpackState::Idle => CoreUnpackState::Idle,
                DomainUnpackState::Running => CoreUnpackState::Running,
                DomainUnpackState::Done => CoreUnpackState::Done,
                DomainUnpackState::Failed => CoreUnpackState::Failed,
                DomainUnpackState::Cancelled => CoreUnpackState::Cancelled,
            };
            let out = UnpackStatus {
                state: mapped,
                bytes_done: shared.prog.bytes_done,
                bytes_total: shared.prog.bytes_total,
                phase: shared.prog.phase.clone(),
                error: shared.prog.error.clone(),
                out_dir: shared.prog.out_dir.clone(),
            };
            let is_terminal = matches!(
                st,
                DomainUnpackState::Done | DomainUnpackState::Failed | DomainUnpackState::Cancelled
            );
            if is_terminal {
                let alive = shared.thread_alive;
                shared.prog.state = DomainUnpackState::Idle;
                if alive {
                    shared.thread_alive = false;
                    mutexUnlock(UNPACK_MTX.as_ptr());
                    let _ = threadWaitForExit(UNPACK_THREAD.as_ptr());
                    let _ = threadClose(UNPACK_THREAD.as_ptr());
                    return Some(out);
                }
            }
            mutexUnlock(UNPACK_MTX.as_ptr());
            Some(out)
        }
    }

    pub fn cancel_unpack() {
        UNPACK_CANCEL.cancel();
    }

    static COVER_MTX: PinnedCell<Mutex> = PinnedCell::new(0);
    static COVER_CV: PinnedCell<CondVar> = PinnedCell::new(0);
    static COVER_THREAD: PinnedCell<Thread> = PinnedCell::new(Thread::zeroed());
    static COVER_STATE: PinnedCell<CoverState> = PinnedCell::new(CoverState::new_const());

    extern "C" fn cover_worker_fn(_arg: *mut c_void) {
        loop {
            let (gen, slot, path, embedded) = unsafe {
                mutexLock(COVER_MTX.as_ptr());
                loop {
                    let st = COVER_STATE.get_mut();
                    if st.stop || st.job_pending {
                        break;
                    }
                    let _ = condvar_wait(COVER_CV.as_ptr(), COVER_MTX.as_ptr());
                }
                let st = COVER_STATE.get_mut();
                if st.stop {
                    mutexUnlock(COVER_MTX.as_ptr());
                    break;
                }
                let gen = st.job_gen;
                let slot = st.job_slot;
                let path = st.job_path.take();
                let embedded = st.job_embedded.take();
                st.job_pending = false;
                mutexUnlock(COVER_MTX.as_ptr());
                (gen, slot, path, embedded)
            };

            let mut img: Option<RgbaImage> = None;
            if let Some(p) = path.as_deref() {
                if !p.is_empty() {
                    if let Some(raw) = sd_read_file(p) {
                        if !raw.is_empty() {
                            img = RgbaImage::decode(&raw);
                        }
                    }
                }
            }
            if img.is_none() {
                if let Some(emb) = embedded.as_deref() {
                    if !emb.is_empty() {
                        img = RgbaImage::decode(emb);
                    }
                }
            }

            unsafe {
                mutexLock(COVER_MTX.as_ptr());
                let st = COVER_STATE.get_mut();
                st.res_gen = gen;
                st.res_slot = slot;
                st.res_img = img;
                st.busy = false;
                st.result_ready = true;
                mutexUnlock(COVER_MTX.as_ptr());
            }
        }
    }

    pub fn cover_worker_init() {
        unsafe {
            mutex_init(COVER_MTX.get_mut());
            condvar_init(COVER_CV.get_mut());
            mutexLock(COVER_MTX.as_ptr());
            COVER_STATE.get_mut().stop = false;
            COVER_STATE.get_mut().busy = false;
            COVER_STATE.get_mut().job_pending = false;
            COVER_STATE.get_mut().result_ready = false;
            mutexUnlock(COVER_MTX.as_ptr());
            let rc = threadCreate(
                COVER_THREAD.as_ptr(),
                cover_worker_fn,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                0x40000,
                0x32,
                -2,
            );
            if r_succeeded(rc) {
                mutexLock(COVER_MTX.as_ptr());
                if r_succeeded(threadStart(COVER_THREAD.as_ptr())) {
                    COVER_STATE.get_mut().reset_on_init();
                    mutexUnlock(COVER_MTX.as_ptr());
                } else {
                    mutexUnlock(COVER_MTX.as_ptr());
                    let _ = threadClose(COVER_THREAD.as_ptr());
                }
            }
        }
    }

    pub fn cover_worker_shutdown() {
        unsafe {
            mutexLock(COVER_MTX.as_ptr());
            let alive = COVER_STATE.get_mut().begin_shutdown();
            if alive {
                let _ = condvar_wake_one(COVER_CV.as_ptr());
            }
            mutexUnlock(COVER_MTX.as_ptr());

            if alive {
                let _ = threadWaitForExit(COVER_THREAD.as_ptr());
                let _ = threadClose(COVER_THREAD.as_ptr());
            }

            mutexLock(COVER_MTX.as_ptr());
            COVER_STATE.get_mut().finish_shutdown();
            mutexUnlock(COVER_MTX.as_ptr());
        }
    }

    pub fn submit_cover_decode(
        gen: u32,
        slot: usize,
        path: Option<&str>,
        embedded: Option<&[u8]>,
    ) -> bool {
        unsafe {
            mutexLock(COVER_MTX.as_ptr());
            let st = COVER_STATE.get_mut();
            if !st.thread_alive || st.busy || st.job_pending || st.result_ready {
                mutexUnlock(COVER_MTX.as_ptr());
                return false;
            }
            st.job_gen = gen;
            st.job_slot = slot;
            st.job_path = path.filter(|s| !s.is_empty()).map(String::from);
            st.job_embedded = embedded.filter(|b| !b.is_empty()).map(|b| b.to_vec());
            st.busy = true;
            st.job_pending = true;
            let _ = condvar_wake_one(COVER_CV.as_ptr());
            mutexUnlock(COVER_MTX.as_ptr());
            true
        }
    }

    pub fn poll_cover_decode() -> Option<(u32, usize, Option<RgbaImage>)> {
        unsafe {
            mutexLock(COVER_MTX.as_ptr());
            let st = COVER_STATE.get_mut();
            if !st.result_ready {
                mutexUnlock(COVER_MTX.as_ptr());
                return None;
            }
            let gen = st.res_gen;
            let slot = st.res_slot;
            let img = st.res_img.take();
            st.result_ready = false;
            mutexUnlock(COVER_MTX.as_ptr());
            Some((gen, slot, img))
        }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;

#[cfg(test)]
mod tests {
    use super::CoverState;

    #[test]
    fn cover_worker_state_resets_stop_across_shutdown_and_reinit() {
        let mut st = CoverState::new_const();
        st.reset_on_init();
        assert!(st.thread_alive);
        assert!(!st.stop);

        assert!(st.begin_shutdown());
        assert!(st.stop);
        st.finish_shutdown();
        assert!(!st.thread_alive);
        assert!(!st.stop);

        // Even if stop was externally left true before re-init, reset_on_init clears it.
        st.stop = true;
        st.busy = true;
        st.job_pending = true;
        st.result_ready = true;
        st.reset_on_init();
        assert!(st.thread_alive);
        assert!(!st.stop);
        assert!(!st.busy);
        assert!(!st.job_pending);
        assert!(!st.result_ready);
    }
}
