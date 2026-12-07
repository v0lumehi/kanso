use core::ffi::c_int;

use super::*;

    /// # Safety
    /// Must only be called on Switch 2 bare-metal threads with valid `tpidrro_el0` TLS.
    #[inline]
    pub unsafe fn arm_get_tls() -> *mut u8 {
        let tls: usize;
        core::arch::asm!(
            "mrs {}, tpidrro_el0",
            out(reg) tls,
            options(nostack, readonly, preserves_flags),
        );
        tls as *mut u8
    }

    /// # Safety
    /// Reads the `cntpct_el0` hardware system counter on AArch64.
    #[inline]
    pub unsafe fn arm_get_system_tick() -> u64 {
        let tick: u64;
        core::arch::asm!(
            "mrs {}, cntpct_el0",
            out(reg) tick,
            options(nostack, readonly, preserves_flags),
        );
        tick
    }

    /// # Safety
    /// `pad` must be a valid, non-null pointer to [`PadState`].
    #[inline]
    pub unsafe fn pad_initialize_default(pad: *mut PadState) {
        const DEFAULT_MASK: u64 = (1u64 << 0) | (1u64 << 32);
        padInitializeWithMask(pad, DEFAULT_MASK);
    }

    /// # Safety
    /// `c` and `m` must be valid, address-pinned pointers initialized via `condvar_init` and `mutex_init`.
    #[inline]
    pub unsafe fn condvar_wait(c: *mut CondVar, m: *mut Mutex) -> ResultCode {
        condvarWaitTimeout(c, m, u64::MAX)
    }

    /// # Safety
    /// `c` must be a valid, address-pinned pointer initialized via `condvar_init`.
    #[inline]
    pub unsafe fn condvar_wake_one(c: *mut CondVar) -> ResultCode {
        svcSignalProcessWideKey(c, 1);
        0
    }

    /// # Safety
    /// Must be called on a `libounce`/newlib thread with valid `_reent` TLS.
    #[inline]
    pub unsafe fn errno() -> c_int {
        *__errno()
    }

    /// # Safety
    /// `s` must hold valid Switch kernel session/object handles.
    #[inline]
    pub unsafe fn service_close(s: &mut Service) {
        if s.own_handle != 0 || s.object_id != 0 {
            let tls = arm_get_tls();
            if s.own_handle != 0 {
                core::ptr::write(tls as *mut u32, 2); // CmifCommandType_Close
                core::ptr::write(tls.add(4) as *mut u32, 0);
            } else {
                // CmifCommandType_Request (4), num_data_words = 8
                core::ptr::write(tls as *mut u32, 4);
                core::ptr::write(tls.add(4) as *mut u32, 8);
                let dom = tls.add(16);
                core::ptr::write_bytes(dom, 0, 16);
                *dom = 2; // CmifDomainRequestType_Close
                core::ptr::write(dom.add(4) as *mut u32, s.object_id);
            }
            let _ = svcSendSyncRequest(s.session);
            if s.own_handle != 0 {
                let _ = svcCloseHandle(s.session);
            }
        }
        *s = Service::default();
    }
