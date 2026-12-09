#![allow(dead_code)]

use core::ffi::c_int;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use kanso_svc::hipc::{read_u32_le, write_u32_le};
use kanso_svc::{
    decode_service_name_8, encode_domain_answer_into, find_magic, first_answer_handle,
    is_stood_handle, parse_hipc_cmif_raw, short_result, FixedSessionTable, APPLET_ROOT_OBJ,
    PRESEL_RES_UNAVAIL, SFCO_MAGIC, TLS_MSG_SIZE,
};

use crate::ffi_switch::{appletGetServiceSession_Proxy, svcSendSyncRequest};
use crate::prof::SpinLock;
use crate::shims::core::{kanso_shims_log, kanso_shims_open_audu_manager};

use super::stood::{
    handle_preselected_before, presel_alloc_storage_if_valid, stood_answer,
    stood_handle_refused_sm, stood_reset,
};
use super::{SVC_DISPLAY_VER, SVC_IS_SWITCH2, SVC_VERBOSE};

#[derive(Clone, Copy)]
struct AppletProxyState {
    sdk: u32,
    host: u32,
    proxy: u32,
    state: u32,
    event: u32,
    funcs: u32,
    asked: u32,
    asked_cmd: u32,
    focus_pending: bool,
    receive_inflight: u32,
}

impl AppletProxyState {
    const fn new() -> Self {
        Self {
            sdk: 0,
            host: 0,
            proxy: 0,
            state: 0,
            event: 0,
            funcs: 0,
            asked: 0,
            asked_cmd: 0,
            focus_pending: true,
            receive_inflight: 0,
        }
    }

    fn reset(&mut self) {
        self.sdk = 0;
        self.host = 0;
        self.proxy = 0;
        self.state = 0;
        self.event = 0;
        self.funcs = 0;
        self.asked = 0;
        self.asked_cmd = 0;
        self.focus_pending = true;
        self.receive_inflight = 0;
    }
}

static SESSIONS: SpinLock<FixedSessionTable> =
    SpinLock::new_ranked(FixedSessionTable::new(), "SVC_SESSIONS", 38);
static APPLET: SpinLock<AppletProxyState> =
    SpinLock::new_ranked(AppletProxyState::new(), "SVC_APPLET", 38);

static SM_LOGS: AtomicU32 = AtomicU32::new(0);
static AUD_LOOP_LOGS: AtomicU32 = AtomicU32::new(0);
/// Debug switch (`sdmc:/kanso/no_audio`): refuse the audio services, so a game runs without sound.
pub(crate) static AUDIO_OFF: AtomicBool = AtomicBool::new(false);
static HID_VIB_LOGS: AtomicU32 = AtomicU32::new(0);
static ERR_LOGS: AtomicU32 = AtomicU32::new(0);

#[inline(always)]
unsafe fn game_tls() -> *mut u8 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let p: *mut u8;
        core::arch::asm!(
            "mrs {}, tpidrro_el0",
            out(reg) p,
            options(nostack, readonly, preserves_flags),
        );
        p
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        use core::cell::UnsafeCell;
        std::thread_local! {
            static HOST_TLS: UnsafeCell<[u8; 0x200]> = const { UnsafeCell::new([0u8; 0x200]) };
        }
        HOST_TLS.with(|c| (*c.get()).as_mut_ptr())
    }
}

pub(crate) fn ipc_reset() {
    SESSIONS.lock().clear();
    APPLET.lock().reset();
    SM_LOGS.store(0, Ordering::Relaxed);
    AUD_LOOP_LOGS.store(0, Ordering::Relaxed);
    HID_VIB_LOGS.store(0, Ordering::Relaxed);
    ERR_LOGS.store(0, Ordering::Relaxed);
    stood_reset();
}

pub(crate) fn session_forget(h: u32) {
    SESSIONS.lock().forget(h);
}

pub(crate) fn session_set(h: u32, prefix: &str, suffix: Option<&str>, cmd: Option<u32>) {
    let _ = SESSIONS.lock().register(h, prefix, suffix, cmd);
}

pub(crate) fn session_name_copy(h: u32, out: &mut [u8; 28]) -> usize {
    SESSIONS.lock().name_into(h, out)
}

pub(crate) fn applet_focus_match(all: &[u32]) -> Option<usize> {
    let (focus_pending, ev) = {
        let a = APPLET.lock();
        (a.focus_pending, a.event)
    };
    if !focus_pending || ev == 0 {
        return None;
    }
    all.iter().position(|&h| h == ev)
}

unsafe fn applet_bind_host(sdk_handle: u32) {
    let p = appletGetServiceSession_Proxy();
    if p.is_null() || (*p).session == 0 || (*p).object_id == 0 {
        return;
    }
    let host = (*p).session;
    let proxy = (*p).object_id;
    {
        let mut a = APPLET.lock();
        a.sdk = sdk_handle;
        a.host = host;
        a.proxy = proxy;
        a.state = 0;
        a.event = 0;
        a.funcs = 0;
        a.asked = 0;
        a.asked_cmd = 0;
    }
    kanso_shims_log(
        c"[svc] appletOE proxy shared (sdk=0x%x -> host=0x%x obj=%u)".as_ptr(),
        u64::from(sdk_handle),
        u64::from(host),
        u64::from(proxy),
        0,
        0,
        0,
        0,
    );
}

unsafe fn handle_applet_before(
    m: &mut [u8; TLS_MSG_SIZE],
    target_h: &mut u32,
    msg_type: u32,
    cmd: u32,
) -> bool {
    *target_h = APPLET.lock().host;
    if msg_type == 5 || msg_type == 7 {
        if cmd != 0 {
            return false;
        }
        m.fill(0);
        m[4] = 8;
        m[0x10] = b'S';
        m[0x11] = b'F';
        m[0x12] = b'C';
        m[0x13] = b'O';
        m[0x20] = APPLET_ROOT_OBJ as u8;
        return true;
    }

    let Some((d_off, buf, size)) = parse_hipc_cmif_raw(m) else {
        return false;
    };
    if d_off + 8 > TLS_MSG_SIZE {
        return false;
    }

    let kind = u32::from(m[d_off]);
    let object = read_u32_le(m, d_off + 4).unwrap_or(0);

    if handle_preselected_before(m, kind, object, d_off, buf, size) {
        return true;
    }

    // Read display version before acquiring APPLET so two SpinLocks are never held simultaneously.
    let display_ver = if cmd == 23 {
        *SVC_DISPLAY_VER.lock()
    } else {
        [0u8; 16]
    };

    enum Action {
        Forward,
        Answer {
            res: u32,
            raw: [u8; 16],
            raw_len: usize,
            obj: Option<u32>,
            log_focus: bool,
        },
    }

    let w0 = read_u32_le(m, 0).unwrap_or(0);
    let pop_param_kind = if d_off + 36 <= TLS_MSG_SIZE {
        read_u32_le(m, d_off + 32).unwrap_or(0)
    } else {
        0
    };

    let action = {
        let mut a = APPLET.lock();
        *target_h = a.host;
        if kind == 2 && (object == APPLET_ROOT_OBJ || object == a.proxy) {
            Action::Answer {
                res: 0,
                raw: [0; 16],
                raw_len: 0,
                obj: None,
                log_focus: false,
            }
        } else {
            if kind == 2 && a.funcs != 0 && object == a.funcs {
                a.funcs = 0;
            }
            a.asked = if kind == 1 && (cmd == 0 || cmd == 20) {
                object
            } else {
                0
            };
            a.asked_cmd = cmd;
            a.receive_inflight =
                u32::from(kind == 1 && a.state != 0 && object == a.state && cmd == 1);

            if kind == 1
                && a.funcs != 0
                && object == a.funcs
                && cmd == 22
                && (msg_type == 4 || msg_type == 6)
            {
                Action::Answer {
                    res: 0,
                    raw: [0; 16],
                    raw_len: 0,
                    obj: None,
                    log_focus: false,
                }
            } else if kind == 1
                && a.funcs != 0
                && object == a.funcs
                && cmd == 23
                && display_ver[0] != 0
            {
                Action::Answer {
                    res: 0,
                    raw: display_ver,
                    raw_len: 16,
                    obj: None,
                    log_focus: false,
                }
            } else if kind == 1
                && a.funcs != 0
                && object == a.funcs
                && (cmd == 110 || cmd == 111)
                && (msg_type == 4 || msg_type == 6)
                && ((w0 >> 24) & 15) != 0
            {
                Action::Answer {
                    res: 0,
                    raw: [0; 16],
                    raw_len: 4,
                    obj: None,
                    log_focus: false,
                }
            } else {
                if kind == 1
                    && a.funcs != 0
                    && object == a.funcs
                    && cmd == 1
                    && d_off + 36 <= TLS_MSG_SIZE
                    && pop_param_kind == 2
                {
                    a.asked = object;
                    a.asked_cmd = 0x10001;
                }
                if kind == 1 && a.state != 0 && object == a.state && cmd == 1 && a.focus_pending {
                    a.focus_pending = false;
                    a.receive_inflight = 0;
                    let mut raw = [0u8; 16];
                    raw[0] = 15;
                    Action::Answer {
                        res: 0,
                        raw,
                        raw_len: 4,
                        obj: None,
                        log_focus: true,
                    }
                } else if kind == 1 && object == APPLET_ROOT_OBJ && (cmd == 0 || cmd == 10) {
                    Action::Answer {
                        res: 0,
                        raw: [0; 16],
                        raw_len: 0,
                        obj: Some(a.proxy),
                        log_focus: false,
                    }
                } else if kind == 1 && object == APPLET_ROOT_OBJ {
                    Action::Answer {
                        res: 0x3E880,
                        raw: [0; 16],
                        raw_len: 0,
                        obj: None,
                        log_focus: false,
                    }
                } else {
                    Action::Forward
                }
            }
        }
    };

    match action {
        Action::Forward => false,
        Action::Answer {
            res,
            raw,
            raw_len,
            obj,
            log_focus,
        } => {
            let _ = encode_domain_answer_into(m, res, &raw[..raw_len], obj);
            if log_focus {
                kanso_shims_log(
                    c"[svc] injected AppletMessage_FocusStateChanged (15)".as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
            }
            true
        }
    }
}

unsafe fn handle_applet_after(m: &mut [u8; TLS_MSG_SIZE], got_handle: u32) {
    let sfco_exit_req = {
        let mut a = APPLET.lock();
        let inflight = a.receive_inflight;
        a.receive_inflight = 0;
        if inflight != 0 {
            if let Some(o) = find_magic(m, *b"SFCO") {
                read_u32_le(m, o + 8) == Some(0) && read_u32_le(m, o + 16) == Some(4)
            } else {
                false
            }
        } else {
            false
        }
    };
    if sfco_exit_req {
        kanso_shims_log(
            c"[svc] system ExitRequest (4) received via appletOE".as_ptr(),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        );
    }

    let parsed = parse_hipc_cmif_raw(m);
    let d_off = parsed.map(|(off, _, _)| off);
    let result = match d_off {
        Some(off) if off + 32 <= TLS_MSG_SIZE && read_u32_le(m, off + 16) == Some(SFCO_MAGIC) => {
            read_u32_le(m, off + 24).unwrap_or(0)
        }
        _ => 0,
    };
    let obj_word = match d_off {
        Some(off) if off + 36 <= TLS_MSG_SIZE && m.get(off) == Some(&1) => read_u32_le(m, off + 32),
        _ => None,
    };

    let need_presel = {
        let mut a = APPLET.lock();
        let mut alloc_presel = false;
        if a.asked == a.proxy && a.asked_cmd == 0 && a.state == 0 {
            if let Some(id) = obj_word {
                a.state = id;
            }
        } else if a.asked == a.proxy && a.asked_cmd == 20 && a.funcs == 0 {
            if let Some(id) = obj_word {
                a.funcs = id;
            }
        } else if a.state != 0
            && a.asked == a.state
            && a.asked_cmd == 0
            && got_handle != 0
            && a.event == 0
        {
            a.event = got_handle;
        } else if a.asked_cmd == 0x10001 && result == PRESEL_RES_UNAVAIL {
            alloc_presel = true;
        }
        a.asked = 0;
        a.asked_cmd = 0;
        alloc_presel
    };

    if need_presel {
        if let Some(sid) = presel_alloc_storage_if_valid() {
            let _ = encode_domain_answer_into(m, 0, &[], Some(sid));
            kanso_shims_log(
                c"[svc] PopLaunchParameter(PreselectedUser) -> synthesized UID storage 0x%x"
                    .as_ptr(),
                u64::from(sid),
                0,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }
}

pub(crate) unsafe fn handle_sync_request(r: *mut u64, verbose_on: bool) -> c_int {
    let m_ptr = game_tls();
    let m: &mut [u8; TLS_MSG_SIZE] = &mut *(m_ptr as *mut [u8; TLS_MSG_SIZE]);
    let h = *r as u32;

    if crate::nvdrv::is_session(h) {
        *r = u64::from(crate::nvdrv::answer(m.as_mut_ptr(), TLS_MSG_SIZE, h, false));
        return 1;
    }

    let mut who_buf = [0u8; 28];
    let who_len = session_name_copy(h, &mut who_buf);
    let who = core::str::from_utf8(&who_buf[..who_len]).unwrap_or("?");

    if is_stood_handle(h) && who_buf[0] == b'~' {
        stood_answer(r, m, who);
        return 1;
    }

    let is_sm = who.starts_with("sm:");
    let msg_type = read_u32_le(m, 0).unwrap_or(0) & 0xFFFF;
    let sfci_off = find_magic(m, *b"SFCI");
    let is_switch2 = SVC_IS_SWITCH2.load(Ordering::Acquire);
    let applet_sdk = APPLET.lock().sdk;

    if is_switch2
        && !is_sm
        && sfci_off.is_none()
        && msg_type >= 16
        && h != applet_sdk
        && (!verbose_on || SVC_VERBOSE.remaining() <= 0)
    {
        return 0;
    }

    let mut cmd = match sfci_off {
        Some(q) => read_u32_le(m, q + 8).unwrap_or(u32::MAX),
        None if msg_type >= 16 => msg_type - 16,
        None => u32::MAX,
    };

    let mut text_buf = [0u8; 9];
    if let Some(q) = sfci_off {
        if q + 24 <= TLS_MSG_SIZE {
            let (dec, _) = decode_service_name_8(&m[q + 16..q + 24]);
            text_buf = dec;
        }
    }
    let tipc_sm = is_sm && sfci_off.is_none() && msg_type == 17;
    if tipc_sm {
        cmd = 1;
        let (dec, _) = decode_service_name_8(&m[8..16]);
        text_buf = dec;
    }
    if super::SVC_TRACE.load(Ordering::Relaxed) {
        let tl = text_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(text_buf.len());
        let arg = |i: usize| sfci_off.and_then(|q| read_u32_le(m, q + 16 + 4 * i)).unwrap_or(0);
        crate::shims::core::log_rust(format_args!(
            "[trace] ipc> {} h=0x{:x} cmd={} type={} {} w=[{:08x} {:08x} {:08x} {:08x}] in=[{:08x} {:08x} {:08x} {:08x}]",
            who,
            h,
            cmd as i32,
            msg_type,
            core::str::from_utf8(&text_buf[..tl]).unwrap_or(""),
            read_u32_le(m, 0).unwrap_or(0),
            read_u32_le(m, 4).unwrap_or(0),
            read_u32_le(m, 8).unwrap_or(0),
            read_u32_le(m, 12).unwrap_or(0),
            arg(0),
            arg(1),
            arg(2),
            arg(3)
        ));
    }

    if is_switch2 && applet_sdk != 0 && h == applet_sdk {
        let mut target_h = 0u32;
        let mut rc = 0u32;
        let mut got_h;
        if handle_applet_before(m, &mut target_h, msg_type, cmd) {
            got_h = first_answer_handle(m);
        } else {
            rc = svcSendSyncRequest(target_h);
            got_h = if rc == 0 { first_answer_handle(m) } else { 0 };
            if rc == 0 {
                handle_applet_after(m, got_h);
                got_h = first_answer_handle(m);
            }
            if got_h != 0 {
                session_set(got_h, "applet", None, Some(cmd));
            }
        }
        if verbose_on && SVC_VERBOSE.try_consume_raw() {
            kanso_shims_log(
                c"[svc] ipc appletOE cmd=%u (type=%u) -> rc=0x%x got=0x%x".as_ptr(),
                u64::from(cmd),
                u64::from(msg_type),
                u64::from(rc),
                u64::from(got_h),
                0,
                0,
                0,
            );
        }
        *r = u64::from(rc);
        return 1;
    }

    let asks_service = is_sm && cmd == 1;
    let mut asked = [0u8; TLS_MSG_SIZE];
    if asks_service {
        asked.copy_from_slice(m);
    }

    let rc = svcSendSyncRequest(h);
    let a_off = if sfci_off.is_some() {
        find_magic(m, *b"SFCO")
    } else {
        None
    };
    let result = match a_off {
        Some(o) => read_u32_le(m, o + 8).unwrap_or(0),
        None if sfci_off.is_none() && msg_type >= 16 => short_result(m),
        None => 0,
    };
    let got = if rc == 0 { first_answer_handle(m) } else { 0 };

    let mut logged_ipc = false;
    if asks_service {
        if SM_LOGS.fetch_add(1, Ordering::Relaxed) < 64 {
            kanso_shims_log(
                c"[svc] sm: GetService('%s') -> rc=0x%x res=0x%x h=0x%x".as_ptr(),
                text_buf.as_ptr() as u64,
                u64::from(rc),
                u64::from(result),
                u64::from(got),
                0,
                0,
                0,
            );
            logged_ipc = true;
        }
    } else if verbose_on {
        let suppress = (who.starts_with("audout:u")
            && (cmd == 7 || cmd == 8)
            && AUD_LOOP_LOGS.fetch_add(1, Ordering::Relaxed) >= 6)
            || (who.starts_with("hid")
                && matches!(cmd, 79 | 80 | 82 | 200 | 201 | 206)
                && HID_VIB_LOGS.fetch_add(1, Ordering::Relaxed) >= 4);
        if !suppress && SVC_VERBOSE.try_consume_raw() {
            kanso_shims_log(
                c"[svc] ipc %s cmd=%u -> rc=0x%x res=0x%x h=0x%x".as_ptr(),
                who_buf.as_ptr() as u64,
                u64::from(cmd),
                u64::from(rc),
                u64::from(result),
                u64::from(got),
                0,
                0,
            );
            logged_ipc = true;
        }
    }
    if !logged_ipc && (rc != 0 || result != 0) && ERR_LOGS.fetch_add(1, Ordering::Relaxed) < 32 {
        kanso_shims_log(
            c"[svc] ipc-err %s cmd=%u -> rc=0x%x res=0x%x".as_ptr(),
            who_buf.as_ptr() as u64,
            u64::from(cmd),
            u64::from(rc),
            u64::from(result),
            0,
            0,
            0,
        );
    }

    let text_len = text_buf.iter().position(|&b| b == 0).unwrap_or(8);
    let text_str = core::str::from_utf8(&text_buf[..text_len]).unwrap_or("");

    // The NVIDIA driver service: the system refuses it on a Switch 2, the loader answers it (`crate::nvdrv`).
    if asks_service
        && got == 0
        && (rc != 0 || result != 0)
        && crate::nvdrv::serves(text_str)
        && crate::nvdrv::open_from_sm(m, sfci_off.is_some(), text_str, rc, result)
    {
        *r = 0;
        return 1;
    }

    if asks_service && rc == 0 && got == 0 && result == 0x1015 {
        let audu_kind = if !is_switch2 && !AUDIO_OFF.load(Ordering::Relaxed) {
            if text_str.starts_with("audin:u") {
                0
            } else if text_str.starts_with("audout:u") {
                1
            } else if text_str.starts_with("audren:u") {
                2
            } else {
                -1
            }
        } else {
            -1
        };
        let mut mgr_h = 0u32;
        if audu_kind >= 0 && kanso_shims_open_audu_manager(audu_kind, &mut mgr_h) && mgr_h != 0 {
            session_set(mgr_h, text_str, None, None);
            m.fill(0);
            write_u32_le(m, 8, 1 << 5);
            write_u32_le(m, 12, mgr_h);
            write_u32_le(
                m,
                4,
                if sfci_off.is_some() {
                    0x8000_0000 | 8
                } else {
                    0x8000_0000 | 1
                },
            );
            if sfci_off.is_some() {
                write_u32_le(m, 16, SFCO_MAGIC);
            }
            kanso_shims_log(
                c"[svc] aud:u cloned '%s' -> handle=0x%x".as_ptr(),
                text_buf.as_ptr() as u64,
                u64::from(mgr_h),
                0,
                0,
                0,
                0,
                0,
            );
            *r = 0;
            return 1;
        }
        stood_handle_refused_sm(m, &asked, h, &text_buf, sfci_off.is_some());
    }

    if got != 0 && result == 0 {
        if asks_service {
            session_set(got, text_str, None, None);
            if is_switch2 && text_str.starts_with("applet") {
                applet_bind_host(got);
            }
        } else {
            session_set(got, who, None, Some(cmd));
        }
    }

    if super::SVC_TRACE.load(Ordering::Relaxed) {
        let out = |i: usize| a_off.and_then(|q| read_u32_le(m, q + 16 + 4 * i)).unwrap_or(0);
        crate::shims::core::log_rust(format_args!(
            "[trace] ipc< {} cmd={} rc=0x{:x} res=0x{:x} got=0x{:x} out=[{:08x} {:08x} {:08x} {:08x}]",
            who,
            cmd as i32,
            rc,
            result,
            got,
            out(0),
            out(1),
            out(2),
            out(3)
        ));
    }
    *r = u64::from(rc);
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handle_applet_after_does_not_panic_when_descriptors_fill_tls_msg() {
        let mut msg = [0u8; TLS_MSG_SIZE];
        let w0 = 4u32 | (8u32 << 16) | (15u32 << 20);
        msg[0..4].copy_from_slice(&w0.to_le_bytes());
        assert_eq!(parse_hipc_cmif_raw(&msg), None);
        unsafe {
            handle_applet_after(&mut msg, 0);
        }
    }
}
