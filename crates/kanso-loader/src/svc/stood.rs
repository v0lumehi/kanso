#![allow(dead_code)]

use core::ffi::c_char;
use core::sync::atomic::{AtomicU32, Ordering};

use kanso_svc::hipc::{read_u32_le, short_result};
use kanso_svc::{
    family_candidates_into, find_magic, first_answer_handle, is_core_service, PreselResult, PreselectedState,
    StoodOutcome, StoodTable, SM_FAMILY_SUFFIXES, TLS_MSG_SIZE,
};

use crate::ffi_switch::{r_succeeded, svcSendSyncRequest, svcSleepThread};
use crate::prof::SpinLock;
use crate::shims::core::kanso_shims_log;

use super::ipc::session_set;

static PRESEL: SpinLock<PreselectedState> = SpinLock::new_ranked(PreselectedState::new(1, 0, true), "SVC_PRESEL", 38);
static STOOD: SpinLock<StoodTable> = SpinLock::new_ranked(StoodTable::new(), "SVC_STOOD", 38);
static REFUSED_CORE: SpinLock<[u8; 12]> = SpinLock::new_ranked([0u8; 12], "SVC_REFUSED_CORE", 38);
static STOOD_LOGS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn stood_reset() {
    PRESEL.lock().reset();
    STOOD.lock().reset();
    *REFUSED_CORE.lock() = [0u8; 12];
    STOOD_LOGS.store(0, Ordering::Relaxed);
}

pub(crate) fn presel_set_uid(lo: u64, hi: u64) {
    let mut p = PRESEL.lock();
    p.uid_lo = lo;
    p.uid_hi = hi;
    p.uid_valid = true;
}

pub(crate) fn presel_alloc_storage_if_valid() -> Option<u32> {
    let mut p = PRESEL.lock();
    if p.uid_valid {
        p.alloc_storage()
    } else {
        None
    }
}

pub(crate) fn refused_core_copy(out: &mut [u8; 12]) {
    *out = *REFUSED_CORE.lock();
}

pub(crate) unsafe fn handle_preselected_before(
    m: &mut [u8; TLS_MSG_SIZE],
    kind: u32,
    object: u32,
    domain_off: usize,
    buf_addr: u64,
    buf_size: u64,
) -> bool {
    let res = {
        let mut p = PRESEL.lock();
        p.handle_domain_call_zero_alloc(m, kind, object, domain_off, buf_addr, buf_size)
    };
    match res {
        PreselResult::NotPresel => false,
        PreselResult::Handled => true,
        PreselResult::WriteRecv { data, len } => {
            if len > 0 && buf_addr != 0 {
                core::ptr::copy_nonoverlapping(data.as_ptr(), buf_addr as *mut u8, len);
            }
            true
        }
    }
}

/// A new stood-in handle, for a session of the emulated `nvdrv` (`crate::nvdrv`).
pub(crate) fn stood_alloc_handle() -> u32 {
    STOOD.lock().alloc_handle()
}

fn bind_stood_handle(handle: u32, domain_kind: u8, index: usize, service: &str) {
    let (tag, len) = StoodTable::format_stood_tag(domain_kind, index, service);
    let tag_str = core::str::from_utf8(&tag[..len]).unwrap_or("~nA");
    session_set(handle, tag_str, None, None);
}

pub(crate) unsafe fn stood_answer(r: *mut u64, m: &mut [u8; TLS_MSG_SIZE], who: &str) {
    let handle = *r as u32;
    let msg_type = read_u32_le(m, 0).unwrap_or(0) & 0xFFFF;
    let sfci_off = find_magic(m, *b"SFCI");
    let cmd = match sfci_off {
        Some(q) => read_u32_le(m, q + 8).unwrap_or(u32::MAX),
        None if msg_type >= 16 => msg_type - 16,
        None => u32::MAX,
    };
    let outcome: StoodOutcome = {
        let mut st = STOOD.lock();
        st.answer_stood(m, handle, who)
    };
    let service = who.get(3..).unwrap_or("");
    if let Some((bh, dk, idx)) = outcome.bind_handle_as {
        bind_stood_handle(bh, dk, idx, service);
    }
    if let Some((mh, dk, idx)) = outcome.new_move_handle {
        bind_stood_handle(mh, dk, idx, service);
    }
    if outcome.sleep_ns_hint > 0 {
        svcSleepThread(outcome.sleep_ns_hint as i64);
    }
    if STOOD_LOGS.fetch_add(1, Ordering::Relaxed) < 32 {
        let sfco_off = find_magic(m, *b"SFCO");
        let res = sfco_off.and_then(|o| read_u32_le(m, o + 8)).unwrap_or_else(|| short_result(m));
        let out0 = sfco_off.and_then(|o| read_u32_le(m, o + 16)).unwrap_or(0);
        let got = first_answer_handle(m);
        crate::shims::core::log_rust(format_args!(
            "[svc] stood {who} cmd={cmd} (type={msg_type}) -> rc=0x{:x} res=0x{res:x} h=0x{got:x} out0=0x{out0:x}",
            outcome.rc
        ));
    }
    *r = u64::from(outcome.rc);
}

unsafe fn family_given(m: &mut [u8; TLS_MSG_SIZE], asked: &[u8; TLS_MSG_SIZE], sm: u32, name: &str) -> bool {
    let sfci_off = find_magic(asked, *b"SFCI");
    let at = sfci_off.map_or(8usize, |q| q + 16);
    if at + 8 > TLS_MSG_SIZE {
        return false;
    }

    let mut cands = [[0u8; 8]; SM_FAMILY_SUFFIXES.len()];
    let count = family_candidates_into(name, &mut cands);
    for cand in &cands[..count] {
        m.copy_from_slice(asked);
        m[at..at + 8].copy_from_slice(cand);
        if !r_succeeded(svcSendSyncRequest(sm)) {
            continue;
        }
        let got = first_answer_handle(m);
        if got != 0 {
            // The answer in `m` hands `got` to the game: it must stay open. Closing it here gave Tears of the
            // Kingdom a dead handle for 'bsd:s', and its next request on it aborted with InvalidHandle
            // 0xE401 (run 2026-12-09-totk17).
            let len = cand.iter().position(|&b| b == 0).unwrap_or(8);
            let given = core::str::from_utf8(&cand[..len]).unwrap_or("");
            session_set(got, given, None, None);
            crate::shims::core::log_rust(format_args!(
                "[svc] sm: '{name}' refused, gave '{given}' instead (h=0x{got:x})"
            ));
            return true;
        }
    }
    false
}

pub(crate) unsafe fn stood_handle_refused_sm(
    m: &mut [u8; TLS_MSG_SIZE],
    asked: &[u8; TLS_MSG_SIZE],
    sm: u32,
    text_z: &[u8; 9],
    has_sfci: bool,
) {
    let text_len = text_z.iter().position(|&b| b == 0).unwrap_or(8);
    let text = core::str::from_utf8(&text_z[..text_len]).unwrap_or("");

    if is_core_service(text) {
        {
            let mut rc = REFUSED_CORE.lock();
            *rc = [0u8; 12];
            let n = text_len.min(8);
            rc[..n].copy_from_slice(&text_z[..n]);
        }
        kanso_shims_log(
            c"[svc] sm: core service '%s' refused (0x1015)".as_ptr(),
            text_z.as_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        return;
    }

    if family_given(m, asked, sm, text) {
        return;
    }

    let reg = STOOD.lock().register_stood(text);
    if let Some((idx, mine)) = reg {
        bind_stood_handle(mine, 0, idx, text);
        StoodTable::encode_sm_stood_reply(m, mine, has_sfci);
        kanso_shims_log(
            c"[svc] sm: stood in for optional service '%s' (0x%x)".as_ptr(),
            text_z.as_ptr() as u64,
            u64::from(mine),
            0,
            0,
            0,
            0,
            0,
        );
    } else {
        m.copy_from_slice(asked);
    }
}

/// Answers a `GetService` for `name` with a Kanso session (the `stood` table) in place of the one `sm` gave,
/// for the debug switch [`super::stand_in`]. The caller closes `sm`'s handle. Returns false when the table is full.
pub(crate) unsafe fn stand_in(m: &mut [u8; TLS_MSG_SIZE], name: &str, has_sfci: bool) -> bool {
    let Some((idx, mine)) = STOOD.lock().register_stood(name) else {
        return false;
    };
    bind_stood_handle(mine, 0, idx, name);
    StoodTable::encode_sm_stood_reply(m, mine, has_sfci);
    crate::shims::core::log_rust(format_args!("[svc] sm: stand_in: Kanso answers '{name}' (0x{mine:x})"));
    true
}

#[allow(dead_code)]
fn _cchar_marker(_: *const c_char) {}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sibling_service_handle_given_to_the_game_stays_open() {
        let src = include_str!("stood.rs");
        let body =
            src.split("unsafe fn family_given(").nth(1).and_then(|rest| rest.split("\n}\n").next()).unwrap_or("");
        assert!(body.contains("first_answer_handle(m)"), "family_given not found");
        assert!(
            !body.contains(concat!("svcClose", "Handle(got)")),
            "the handle in the answer to the game must not be closed"
        );
        assert!(body.contains("session_set(got"));
    }
}
