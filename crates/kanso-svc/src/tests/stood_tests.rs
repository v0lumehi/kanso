use super::*;

fn build_cmif_req(msg_type: u16, cmd: u32) -> [u8; TLS_MSG_SIZE] {
    let mut m = [0u8; TLS_MSG_SIZE];
    write_u32_le(&mut m, 0, u32::from(msg_type));
    write_u32_le(&mut m, 4, 6);
    write_u32_le(&mut m, 16, hipc::SFCI_MAGIC);
    write_u32_le(&mut m, 24, cmd);
    m
}

#[test]
fn distinguishes_core_services_and_generates_sm_family_candidates() {
    assert!(is_core_service("fsp-srv"));
    assert!(is_core_service("appletOE"));
    assert!(is_core_service("sm:"));
    assert!(!is_core_service("nifm:u"));
    assert!(!is_core_service("bcat:u"));
    assert!(!is_core_service("pctl:a"));

    let cands = family_candidates("nifm:u");
    assert!(cands.iter().any(|c| c == b"nifm\0\0\0\0"));
    assert!(cands.iter().any(|c| c == b"nifm:a\0\0"));
    assert!(!cands.iter().any(|c| c == b"nifm:u\0\0"));

    let mut into_buf = [[0u8; 8]; SM_FAMILY_SUFFIXES.len()];
    let n = family_candidates_into("nifm:u", &mut into_buf);
    assert_eq!(n, cands.len());
    assert_eq!(&into_buf[..n], cands.as_slice());
}

#[test]
fn dispatches_offline_services_and_stood_in_controls() {
    static STATIC_STOOD: StoodTable = StoodTable::new();
    let _ = &STATIC_STOOD;

    let mut table = StoodTable::new();
    assert_eq!(table.eval_offline("sm:", 2).result, RESULT_SM_NOT_ALLOWED);
    assert!(table.eval_offline("nifm:u", 18).handled);
    assert_eq!(table.eval_offline("pctl:a", 0).result, 0);
    assert_eq!(table.eval_offline("friend:u", 0).result, 0);
    assert_eq!(table.eval_offline("prepo:u", 10100).result, 0);
    assert_eq!(table.eval_offline("lm", 0).result, 0);
    assert_eq!(table.eval_offline("sfdnsres", 2).out0, 1);

    assert_eq!(table.eval_offline("bsd:u", 31).out0, 100);
    assert_eq!(table.eval_offline("bsd:u", 31).out0, 101);
    assert_eq!(table.eval_offline("bsd:u", 5).sleep_ns_hint, 20_000_000);

    let (idx, h) = table.register_stood("friend:u").unwrap();
    assert!(is_stood_handle(h));
    let (tag, len) = StoodTable::format_stood_tag(0, idx, "friend:u");
    let who = core::str::from_utf8(&tag[..len]).unwrap();

    let mut ctrl = build_cmif_req(hipc::TYPE_CONTROL, hipc::CONTROL_CONVERT_TO_DOMAIN);
    let out = table.answer_stood(&mut ctrl, h, who);
    assert_eq!(out.rc, 0);
    assert_eq!(out.bind_handle_as, Some((h, 1, idx)));
    assert_eq!(read_u32_le(&ctrl, 0x20), Some(0x100));

    let mut close_msg = [0u8; TLS_MSG_SIZE];
    write_u32_le(&mut close_msg, 0, u32::from(hipc::TYPE_CLOSE));
    assert_eq!(table.answer_stood(&mut close_msg, h, who).rc, RESULT_SESSION_CLOSED);
}

#[test]
fn eval_stood_plain_and_answer_stood_synthesize_handles_for_optional_services() {
    let mut table = StoodTable::new();

    // eval_stood_plain only handles bsd, sfdnsres, nsd
    assert!(table.eval_stood_plain("bsd:u", 24).handled);
    assert_eq!(table.eval_stood_plain("bsd:u", 24).out0, 8);
    assert!(table.eval_stood_plain("sfdnsres", 0).handled);
    assert_eq!(table.eval_stood_plain("sfdnsres", 0).out0, 1);
    assert!(table.eval_stood_plain("nsd:u", 0).handled);

    for svc in ["nifm:u", "pctl:a", "friend:u", "prepo:u", "lm"] {
        assert!(!table.eval_stood_plain(svc, 0).handled, "{svc} must not be plain");

        let (idx, h) = table.register_stood(svc).unwrap();
        // Normal non-domain session call without receive buffer must synthesize copy + move handles
        let (ntag, nlen) = StoodTable::format_stood_tag(0, idx, svc);
        let nwho = core::str::from_utf8(&ntag[..nlen]).unwrap();
        let mut req = build_cmif_req(hipc::TYPE_REQUEST, 0);
        let out = table.answer_stood(&mut req, h, nwho);
        assert_eq!(out.rc, 0);
        assert!(out.new_move_handle.is_some(), "{svc} should synthesize move handle");
        let special = read_u32_le(&req, 8).unwrap();
        assert_ne!((special >> 1) & 0xF, 0, "{svc} should synthesize copy handle");
        assert_ne!((special >> 5) & 0xF, 0, "{svc} should synthesize move handle");

        // Domain session call without receive buffer must synthesize domain object + copy handle
        let (dtag, dlen) = StoodTable::format_stood_tag(1, idx, svc);
        let dwho = core::str::from_utf8(&dtag[..dlen]).unwrap();
        let mut dreq = [0u8; TLS_MSG_SIZE];
        write_u32_le(&mut dreq, 0, u32::from(hipc::TYPE_REQUEST));
        write_u32_le(&mut dreq, 4, 10);
        dreq[16] = 1;
        write_u32_le(&mut dreq, 20, 0x100);
        write_u32_le(&mut dreq, 32, hipc::SFCI_MAGIC);
        write_u32_le(&mut dreq, 40, 1);
        let dout = table.answer_stood(&mut dreq, h, dwho);
        assert_eq!(dout.rc, 0);
        assert!(dout.new_move_handle.is_none());
        let dspecial = read_u32_le(&dreq, 8).unwrap();
        assert_ne!((dspecial >> 1) & 0xF, 0, "{svc} domain should synthesize copy handle");
        let sfco_off = find_magic(&dreq, *b"SFCO").unwrap();
        let obj = read_u32_le(&dreq, sfco_off + 16).unwrap();
        assert!(obj >= 0x200, "{svc} domain should synthesize object ID");
    }
}

#[test]
fn encodes_sm_stood_reply_and_enforces_bcat_and_slot_cap() {
    let mut table = StoodTable::new();
    for _ in 0..MAX_STOOD {
        assert!(table.register_stood("bcat:u").is_some());
    }
    assert!(table.register_stood("extra").is_none());

    let mut msg = [0u8; TLS_MSG_SIZE];
    StoodTable::encode_sm_stood_reply(&mut msg, 0x4000_0007, true);
    assert_eq!(hipc::first_answer_handle(&msg), 0x4000_0007);
    assert_eq!(find_magic(&msg, *b"SFCO"), Some(16));
}

#[test]
fn non_domain_stood_session_does_not_misread_hipc_descriptors_as_domain_header() {
    let mut table = StoodTable::new();
    let (idx, h) = table.register_stood("bcat:u").unwrap();
    let (stag, slen) = StoodTable::format_stood_tag(2, idx, "bcat:u");
    let swho = core::str::from_utf8(&stag[..slen]).unwrap();
    assert!(swho.starts_with("~s"));

    // Non-domain request with 1 send descriptor (offset 8..20), SFCI at 32, and msg[18] == 0x40
    // inside the HIPC descriptor. Must NOT treat offset 16 (32 - 16) as a Domain Header.
    let mut req = [0u8; TLS_MSG_SIZE];
    write_u32_le(&mut req, 0, u32::from(hipc::TYPE_REQUEST) | (1u32 << 20));
    write_u32_le(&mut req, 4, 10);
    req[18] = 0x40;
    write_u32_le(&mut req, 32, hipc::SFCI_MAGIC);
    write_u32_le(&mut req, 40, 1);

    let out = table.answer_stood(&mut req, h, swho);
    assert_eq!(out.rc, 0);
    let sfco_off = find_magic(&req, *b"SFCO").expect("SFCO reply");
    assert_eq!(read_u32_le(&req, sfco_off + 8), Some(0));
}

#[test]
fn stood_session_treats_tipc_as_tipc_even_with_stale_sfci_tail() {
    let mut table = StoodTable::new();
    let (idx, h) = table.register_stood("bcat:u").unwrap();
    let (stag, slen) = StoodTable::format_stood_tag(0, idx, "bcat:u");
    let who = core::str::from_utf8(&stag[..slen]).unwrap();

    // TIPC cmd=1 (msg_type = 17, w1 = 2) with stale SFCI + cmd=4 at 0x20 and 0x30
    let mut tipc_req = [0u8; TLS_MSG_SIZE];
    write_u32_le(&mut tipc_req, 0, u32::from(hipc::TIPC_CMD_BASE) + 1);
    write_u32_le(&mut tipc_req, 4, 2);
    for stale_off in [0x20usize, 0x30] {
        tipc_req[stale_off..stale_off + 4].copy_from_slice(b"SFCI");
        write_u32_le(&mut tipc_req, stale_off + 8, 4);
    }

    let out = table.answer_stood(&mut tipc_req, h, who);
    assert_eq!(out.rc, 0);
    assert_eq!(find_magic(&tipc_req, *b"SFCO"), None);
    assert_eq!(hipc::short_result(&tipc_req), 0);
}

#[test]
fn btm_root_returns_child_session_and_core_returns_ok_with_event_copy_handle() {
    let mut table = StoodTable::new();
    let (idx, root_h) = table.register_stood("btm:u").unwrap();
    let (rtag, rlen) = StoodTable::format_stood_tag(0, idx, "btm:u");
    let root_who = core::str::from_utf8(&rtag[..rlen]).unwrap();
    assert_eq!(root_who, "~nAbtm:u");

    // GetCore (cmd = 0) on root IBtmUser returns child IBtmUserCore as a move handle only
    let mut req = [0u8; TLS_MSG_SIZE];
    write_u32_le(&mut req, 0, u32::from(hipc::TYPE_REQUEST));
    write_u32_le(&mut req, 4, 6);
    write_u32_le(&mut req, 16, hipc::SFCI_MAGIC);
    write_u32_le(&mut req, 24, 0);
    let out = table.answer_stood(&mut req, root_h, root_who);
    assert_eq!(out.rc, 0);
    let (core_h, dk, out_idx) = out.new_move_handle.expect("child core handle");
    assert_eq!((dk, out_idx), (2, idx));
    let special = read_u32_le(&req, 8).unwrap();
    assert_eq!((special >> 1) & 0xF, 0);
    assert_eq!((special >> 5) & 0xF, 1);
    let sfco_off = find_magic(&req, *b"SFCO").expect("SFCO");
    assert_eq!(read_u32_le(&req, sfco_off + 8), Some(0));

    // Child IBtmUserCore (~sAbtm:u) AcquireBleScanEvent (cmd=0) and AcquireBleConnectionEvent (cmd=17)
    let (ctag, clen) = StoodTable::format_stood_tag(dk, out_idx, "btm:u");
    let core_who = core::str::from_utf8(&ctag[..clen]).unwrap();
    assert_eq!(core_who, "~sAbtm:u");

    for cmd in [0u32, 17u32] {
        let mut creq = [0u8; TLS_MSG_SIZE];
        write_u32_le(&mut creq, 0, u32::from(hipc::TYPE_REQUEST));
        write_u32_le(&mut creq, 4, 6);
        write_u32_le(&mut creq, 16, hipc::SFCI_MAGIC);
        write_u32_le(&mut creq, 24, cmd);
        let cout = table.answer_stood(&mut creq, core_h, core_who);
        assert_eq!(cout.rc, 0);
        assert!(cout.new_move_handle.is_none());
        let cspecial = read_u32_le(&creq, 8).unwrap();
        assert_eq!((cspecial >> 1) & 0xF, 1);
        assert_eq!((cspecial >> 5) & 0xF, 0);
        let csfco = find_magic(&creq, *b"SFCO").expect("SFCO");
        assert_eq!(read_u32_le(&creq, csfco + 8), Some(0));
        assert_eq!(read_u32_le(&creq, csfco + 16), Some(1));
    }
}
