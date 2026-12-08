//! Pure-Rust SVC policy, HIPC/CMIF framing, session registry, and offline
//! service stand-in domain logic for Kanso (`domain` layer).

#![cfg_attr(target_os = "none", no_std)]

extern crate alloc;

pub mod cmif;
pub mod events;
pub mod fixed_sessions;
pub mod hipc;
pub mod modules;
pub mod policy;
pub mod presel;
pub mod sessions;
pub mod shim_lock;
pub mod stood;
pub mod svc_table;
pub mod thread_tags;

pub use fixed_sessions::{FixedSessionEntry, FixedSessionTable};
pub use hipc::{
    decode_service_name_8, encode_cmif_reply, encode_cmif_reply_into, encode_domain_answer_into,
    encode_tipc_reply_into, find_magic, first_answer_handle, parse_cmif_domain, parse_cmif_session,
    parse_hipc, parse_hipc_cmif_raw, primary_receive_buffer, short_result, BufferKind, CmifCall,
    CmifError, HipcBuffer, HipcError, HipcReply, ParsedHipc, TipcReply, SFCI_MAGIC, SFCO_MAGIC,
    TLS_MSG_SIZE,
};
pub use kanso_abi::RuntimeProfile;
pub use modules::{
    mask_addr_39, ModuleError, ModuleRange, ModuleRegistry, ResolvedAddr, ADDR_SPACE_39_MASK,
    MAX_MODULES,
};
pub use policy::{
    clamp_core_mask, clamp_create_thread_core, clamp_get_info_core_mask, classify_svc,
    is_quiet_svc, should_pin_default_core0, svc_id, svc_name, SvcClass, SvcWatchdogCounters,
    ThreadCorePolicy, VerboseBudget, DEFAULT_VERBOSE_BUDGET, SVC_TABLE_LEN, WATCHDOG_SVC_IDS,
};
pub use svc_table::{
    fallthrough, svc_entry, svc_full_name, Fallthrough, Proof, SvcAction, SvcEntry, SvcOnce,
    RESULT_INVALID_HANDLE, RESULT_NOT_IMPLEMENTED,
};
pub use sessions::{
    DomainObjectTable, ServiceKind, SessionError, SessionMeta, SessionRegistry, APPLET_ROOT_OBJ,
    MAX_DOMAIN_OBJECTS, MAX_SESSIONS,
};
pub use stood::{
    family_candidates, family_candidates_into, is_core_service, is_stood_handle,
    lookup_offline_mode, OfflineMode, OfflineRule, PlainResponse, PreselResult, PreselectedState,
    StoodOutcome, StoodTable, CORE_SERVICE_PREFIXES, MAX_STOOD, PRESEL_ACCESSOR_BASE, PRESEL_MAGIC,
    PRESEL_RES_INVALID, PRESEL_RES_OOB, PRESEL_RES_UNAVAIL, PRESEL_SIZE, PRESEL_SLOTS,
    PRESEL_STORAGE_BASE, RESULT_BCAT_UNAVAIL, RESULT_SESSION_CLOSED, RESULT_SM_NOT_ALLOWED,
    SM_FAMILY_SUFFIXES, STOOD_HANDLE_MASK, STOOD_HANDLE_TAG,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_to_end_stood_session_dispatch_and_module_resolution() {
        let mut sessions = SessionRegistry::new();
        let mut stood = StoodTable::new();
        let mut mods = ModuleRegistry::new();
        let counters = SvcWatchdogCounters::new();

        mods.register("main", 0x0080_0000_00, 0x0100_0000).unwrap();
        assert_eq!(mods.format_addr(0xFF00_0080_0004_20), "main+0x420");

        let (idx, handle) = stood.register_stood("pctl:a").unwrap();
        let (tag, len) = StoodTable::format_stood_tag(0, idx, "pctl:a");
        let who = core::str::from_utf8(&tag[..len]).unwrap();
        sessions.register(handle, who, None, None).unwrap();

        let mut msg = [0u8; TLS_MSG_SIZE];
        hipc::write_u32_le(&mut msg, 0, u32::from(hipc::TYPE_REQUEST));
        hipc::write_u32_le(&mut msg, 4, 6);
        hipc::write_u32_le(&mut msg, 16, SFCI_MAGIC);
        hipc::write_u32_le(&mut msg, 24, 0);

        assert_eq!(counters.record(svc_id::SEND_SYNC_REQUEST), Some(0));
        let outcome = stood.answer_stood(&mut msg, handle, sessions.name_of(handle));
        assert_eq!(outcome.rc, 0);
        let sfco_off = find_magic(&msg, *b"SFCO").unwrap();
        assert_eq!(hipc::read_u32_le(&msg, sfco_off + 8), Some(0));
        assert_eq!(counters.watchdog_snapshot()[6], 1);
    }
}
