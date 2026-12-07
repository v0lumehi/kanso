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

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum CmifBufKind {
        Map,
        Auto,
        Ptr,
    }

    /// # Safety
    /// `s` must be an active domain [`Service`], and any `in_buf` pointer must be valid for `size` bytes.
    pub unsafe fn cmif_domain_dispatch(
        s: &Service,
        request_id: u32,
        in_data: &[u8],
        in_buf: Option<(*const u8, usize, CmifBufKind)>,
        out_object: Option<&mut Service>,
        out_copy_handle: Option<&mut Handle>,
    ) -> Result<(), ResultCode> {
        if s.object_id == 0 {
            return Err(makeresult(MODULE_LIBNX, LIBNX_ERROR_INVALID_CMIF_OUT_HEADER));
        }

        let (num_statics, num_buffers) = match in_buf {
            None => (0u32, 0u32),
            Some((_, _, CmifBufKind::Map)) => (0u32, 1u32),
            Some((_, _, CmifBufKind::Ptr)) => (1u32, 0u32),
            Some((_, _, CmifBufKind::Auto)) => (1u32, 1u32),
        };

        let mut actual_size = 16usize + 16 + 16 + in_data.len();
        actual_size = (actual_size + 1) & !1;
        let num_data_words = actual_size.div_ceil(4) as u32;

        let tls = arm_get_tls();
        let w0 = 4u32 | (num_statics << 16) | (num_buffers << 20);
        let w1 = num_data_words & 0x3FF;
        core::ptr::write(tls as *mut u32, w0);
        core::ptr::write(tls.add(4) as *mut u32, w1);

        let mut cur = tls.add(8);

        let write_static = |dst: *mut u8, ptr: *const u8, size: usize| {
            let addr = ptr as usize;
            let sw0 = (((addr >> 36) as u32 & 0x3F) << 6)
                | (((addr >> 32) as u32 & 0xF) << 12)
                | (((size as u32) & 0xFFFF) << 16);
            let sw1 = addr as u32;
            core::ptr::write(dst as *mut u32, sw0);
            core::ptr::write(dst.add(4) as *mut u32, sw1);
        };

        let write_buffer = |dst: *mut u8, ptr: *const u8, size: usize| {
            let addr = ptr as usize;
            let bw0 = size as u32;
            let bw1 = addr as u32;
            let bw2 = (((addr >> 36) as u32 & 0x3F_FFFF) << 2)
                | (((size >> 32) as u32 & 0xF) << 24)
                | (((addr >> 32) as u32 & 0xF) << 28);
            core::ptr::write(dst as *mut u32, bw0);
            core::ptr::write(dst.add(4) as *mut u32, bw1);
            core::ptr::write(dst.add(8) as *mut u32, bw2);
        };

        if let Some((ptr, size, kind)) = in_buf {
            match kind {
                CmifBufKind::Ptr => {
                    write_static(cur, ptr, size);
                    cur = cur.add(8);
                }
                CmifBufKind::Map => {
                    write_buffer(cur, ptr, size);
                    cur = cur.add(12);
                }
                CmifBufKind::Auto => {
                    let use_ptr = s.pointer_buffer_size != 0 && size <= s.pointer_buffer_size as usize;
                    if use_ptr {
                        write_static(cur, ptr, size);
                        cur = cur.add(8);
                        write_buffer(cur, core::ptr::null(), 0);
                        cur = cur.add(12);
                    } else {
                        write_static(cur, core::ptr::null(), 0);
                        cur = cur.add(8);
                        write_buffer(cur, ptr, size);
                        cur = cur.add(12);
                    }
                }
            }
        }

        let start_off = ((cur as usize - tls as usize) + 15) & !15;
        let start = tls.add(start_off);

        // CmifDomainInHeader (16 bytes)
        let payload_size = (16 + in_data.len()) as u16;
        *start = 1; // SendMessage
        *start.add(1) = 0;
        core::ptr::write(start.add(2) as *mut u16, payload_size);
        core::ptr::write(start.add(4) as *mut u32, s.object_id);
        core::ptr::write(start.add(8) as *mut u32, 0);
        core::ptr::write(start.add(12) as *mut u32, 0);

        // CmifInHeader (16 bytes)
        let hdr = start.add(16);
        core::ptr::write(hdr as *mut u32, 0x4943_4653); // "SFCI"
        core::ptr::write(hdr.add(4) as *mut u32, 0);
        core::ptr::write(hdr.add(8) as *mut u32, request_id);
        core::ptr::write(hdr.add(12) as *mut u32, 0);

        if !in_data.is_empty() {
            core::ptr::copy_nonoverlapping(in_data.as_ptr(), hdr.add(16), in_data.len());
        }

        let rc = svcSendSyncRequest(s.session);
        if r_failed(rc) {
            return Err(rc);
        }

        // Parse HIPC response
        let rw0 = core::ptr::read(tls as *const u32);
        let rw1 = core::ptr::read(tls.add(4) as *const u32);
        let resp_statics = (rw0 >> 16) & 0xF;
        let has_special = (rw1 >> 31) & 1;

        let mut rcur = tls.add(8);
        let mut copy_handles_ptr: *const Handle = core::ptr::null();
        let mut num_copy = 0u32;

        if has_special != 0 {
            let sp = core::ptr::read(rcur as *const u32);
            rcur = rcur.add(4);
            let send_pid = sp & 1;
            num_copy = (sp >> 1) & 0xF;
            let num_move = (sp >> 5) & 0xF;
            if send_pid != 0 {
                rcur = rcur.add(8);
            }
            if num_copy > 0 {
                copy_handles_ptr = rcur as *const Handle;
                rcur = rcur.add((num_copy as usize) * 4);
            }
            if num_move > 0 {
                rcur = rcur.add((num_move as usize) * 4);
            }
        }
        rcur = rcur.add((resp_statics as usize) * 8);

        let rstart_off = ((rcur as usize - tls as usize) + 15) & !15;
        let rstart = tls.add(rstart_off);
        let out_hdr = rstart.add(16); // skip 16B CmifDomainOutHeader
        let magic = core::ptr::read(out_hdr as *const u32);
        if magic != 0x4F43_4653 {
            return Err(makeresult(MODULE_LIBNX, LIBNX_ERROR_INVALID_CMIF_OUT_HEADER));
        }
        let res = core::ptr::read(out_hdr.add(8) as *const ResultCode);
        if r_failed(res) {
            return Err(res);
        }

        if let Some(out_obj) = out_object {
            let obj_id = core::ptr::read(out_hdr.add(16) as *const u32);
            if obj_id != 0 {
                *out_obj = Service {
                    session: s.session,
                    own_handle: 0,
                    object_id: obj_id,
                    pointer_buffer_size: s.pointer_buffer_size,
                    _pad: 0,
                };
            } else {
                *out_obj = Service::default();
            }
        }

        if let Some(out_h) = out_copy_handle {
            if num_copy > 0 && !copy_handles_ptr.is_null() {
                *out_h = core::ptr::read(copy_handles_ptr);
            }
        }

        Ok(())
    }
