mod common;

use common::{MockFs, MockTransport, open_test_session};
use kanso_mtp::{
    ALL_HANDLES, AppState, DatasetBuf, DatasetReader, FsError, MtpStatus, OBJ_ROOT, ObjectFormat,
    ObjectInfo, Opcode, ResponseCode, STORAGE_ID, StepOutcome, TransportError,
};

fn encode_truncated_object_info(format: u16, csize: u32, name: &str) -> Vec<u8> {
    let mut b = DatasetBuf::new();
    b.write_u32(STORAGE_ID);
    b.write_u16(format);
    b.write_u16(0);
    b.write_u32(csize);
    b.write_u16(0);
    for _ in 0..6 {
        b.write_u32(0);
    }
    b.write_u32(0); // parent
    b.write_u16(0); // assoc_type
    b.write_u32(0);
    b.write_u32(0);
    b.write_str(name);
    // Intentionally omit capture_date, modification_date, keywords!
    b.into_vec()
}

#[test]
fn get_object_and_partial_reads_and_source_failure() {
    let status = MtpStatus::new();
    let mut fs = MockFs::default();
    let payload: Vec<u8> = (0..1024u32).map(|i| (i & 0xFF) as u8).collect();
    fs.add_file("sdmc:/rom.bin", &payload);
    let mut tp = MockTransport::default();
    let mut r = open_test_session(&status, &mut fs, &mut tp);

    tp.push_cmd(Opcode::GetObjectHandles as u16, 2, &[STORAGE_ID, 0, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, hs, _) = tp.pop_tx_data_and_response();
    let h = DatasetReader::new(&hs).read_arr32().expect("hs")[0];

    // Full GetObject
    tp.push_cmd(Opcode::GetObject as u16, 3, &[h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (hdr, data, resp) = tp.pop_tx_data_and_response();
    assert_eq!(resp.code, ResponseCode::Ok as u16);
    assert_eq!(hdr.payload_len(), Some(1024));
    assert_eq!(data, payload);
    assert_eq!(status.snapshot().files_to_pc, 1);
    assert_eq!(status.snapshot().bytes_to_pc, 1024);

    // GetPartialObject
    tp.push_cmd(Opcode::GetPartialObject as u16, 4, &[h, 100, 250]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, pdata, presp) = tp.pop_tx_data_and_response();
    assert_eq!(presp.code, ResponseCode::Ok as u16);
    assert_eq!(presp.param(0), 250);
    assert_eq!(pdata, &payload[100..350]);

    // AndroidGetPartialObject64 with clamping past EOF & missing-param check
    tp.push_cmd(Opcode::AndroidGetPartialObject64 as u16, 5, &[h, 900]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::InvalidParameter as u16);

    tp.push_cmd(Opcode::AndroidGetPartialObject64 as u16, 6, &[h, 900, 0, 500]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, p64, r64) = tp.pop_tx_data_and_response();
    assert_eq!(r64.code, ResponseCode::Ok as u16);
    assert_eq!(r64.param(0), 124);
    assert_eq!(p64, &payload[900..1024]);

    // Mid-stream read error in single buffer -> chunk zero-padded + IncompleteTransfer
    fs.read_fail_after = Some(200);
    tp.push_cmd(Opcode::GetObject as u16, 7, &[h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, fail_data, fail_resp) = tp.pop_tx_data_and_response();
    assert_eq!(fail_resp.code, ResponseCode::IncompleteTransfer as u16);
    assert_eq!(fail_data.len(), 1024);
    assert!(fail_data.iter().all(|&b| b == 0));
    assert_eq!(fs.open_count, 0);

    // Multi-buffer mid-stream read error -> 1st buffer preserved, 2nd buffer zero-padded
    fs.read_fail_after = None;
    let big_payload = vec![0x3Cu8; 10_000];
    fs.add_file("sdmc:/big.bin", &big_payload);
    tp.push_cmd(Opcode::GetObjectHandles as u16, 8, &[STORAGE_ID, 0, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let _ = tp.pop_tx_data_and_response();
    let big_h = r.db().find(OBJ_ROOT, "big.bin").expect("big");
    fs.read_fail_after = Some(8500);
    tp.push_cmd(Opcode::GetObject as u16, 9, &[big_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, big_fail, big_resp) = tp.pop_tx_data_and_response();
    assert_eq!(big_resp.code, ResponseCode::IncompleteTransfer as u16);
    assert_eq!(big_fail.len(), 10_000);
    assert!(big_fail[..8180].iter().all(|&b| b == 0x3C));
    assert!(big_fail[8180..].iter().all(|&b| b == 0));
    assert_eq!(fs.open_count, 0);
}

#[test]
fn send_object_info_staging_retry_and_upload_lifecycle() {
    let status = MtpStatus::new();
    let mut fs = MockFs::default();
    let mut tp = MockTransport::default();
    let mut r = open_test_session(&status, &mut fs, &mut tp);

    // 1. SendObject without SendObjectInfo -> drains data + NoValidObjectInfo
    tp.push_cmd(Opcode::SendObject as u16, 2, &[]);
    tp.push_data(Opcode::SendObject as u16, 2, b"orphan");
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::NoValidObjectInfo as u16);
    assert!(tp.rx_queue.is_empty());

    // 2. Folder creation via SendObjectInfo (Association)
    let dir_info = ObjectInfo::new_entry(STORAGE_ID, 0, "dumps", 0, true, "").to_vec();
    tp.push_cmd(Opcode::SendObjectInfo as u16, 3, &[STORAGE_ID, 0]);
    tp.push_data(Opcode::SendObjectInfo as u16, 3, &dir_info);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let dir_resp = tp.pop_tx_response();
    assert_eq!(dir_resp.code, ResponseCode::Ok as u16);
    let dumps_h = dir_resp.param(2);
    assert!(fs.nodes.contains_key("sdmc:/dumps"));

    // 3. Truncated ObjectInfo (no trailing dates/keywords) + sanitized name + staging collision retry
    let upload_bytes = b"switch-homebrew-payload-0123456789";
    let trunc_info = encode_truncated_object_info(
        ObjectFormat::Undefined as u16,
        upload_bytes.len() as u32,
        "bad:name?.nsp ",
    );
    tp.push_cmd(Opcode::SendObjectInfo as u16, 4, &[STORAGE_ID, dumps_h]);
    tp.push_data(Opcode::SendObjectInfo as u16, 4, &trunc_info);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let info_resp = tp.pop_tx_response();
    assert_eq!(info_resp.code, ResponseCode::Ok as u16);
    let file_h = info_resp.param(2);

    // Pre-create attempt 000 staging file so open_stage_file retries attempt 001.
    fs.add_file(&format!("sdmc:/dumps/.ns2usb-{file_h:08x}-000.part"), b"stale");

    tp.push_cmd(Opcode::SendObject as u16, 5, &[]);
    tp.push_data(Opcode::SendObject as u16, 5, upload_bytes);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::Ok as u16);
    assert_eq!(fs.get_file("sdmc:/dumps/bad_name_.nsp"), Some(upload_bytes.as_slice()));
    assert!(!fs.nodes.contains_key(&format!("sdmc:/dumps/.ns2usb-{file_h:08x}-001.part")));
    assert_eq!(status.snapshot().files_to_switch, 1);
    assert_eq!(status.snapshot().bytes_to_switch, upload_bytes.len() as u64);
    assert_eq!(fs.open_count, 0);
}

#[test]
fn send_object_error_paths_drain_and_cleanup() {
    let status = MtpStatus::new();
    let mut fs = MockFs::default();
    let mut tp = MockTransport::default();
    let mut r = open_test_session(&status, &mut fs, &mut tp);

    // 1. Upfront StoreFull in SendObjectInfo when free_bytes < csize
    fs.free_bytes = 100;
    let big_info = encode_truncated_object_info(ObjectFormat::Undefined as u16, 500, "big.nsp");
    tp.push_cmd(Opcode::SendObjectInfo as u16, 2, &[STORAGE_ID, 0]);
    tp.push_data(Opcode::SendObjectInfo as u16, 2, &big_info);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::StoreFull as u16);
    fs.free_bytes = 64 * 1024 * 1024;

    // 2. ftruncate EFBIG -> drains payload, removes handle, unlinks .part, returns ObjectTooLarge
    let info = encode_truncated_object_info(ObjectFormat::Undefined as u16, 1024, "fat32_fail.nsp");
    tp.push_cmd(Opcode::SendObjectInfo as u16, 3, &[STORAGE_ID, 0]);
    tp.push_data(Opcode::SendObjectInfo as u16, 3, &info);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let h1 = tp.pop_tx_response().param(2);

    fs.ftruncate_err = Some(FsError::FileTooLarge);
    tp.push_cmd(Opcode::SendObject as u16, 4, &[]);
    tp.push_data(Opcode::SendObject as u16, 4, &[0xAA; 1024]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::ObjectTooLarge as u16);
    assert!(tp.rx_queue.is_empty());
    assert!(!r.db().is_valid(h1));
    assert!(!fs.nodes.contains_key("sdmc:/fat32_fail.nsp"));
    assert_eq!(fs.open_count, 0);
    fs.ftruncate_err = None;

    // 3. Mismatched length (host sends fewer bytes than announced) -> IncompleteTransfer + cleanup
    let info2 = encode_truncated_object_info(ObjectFormat::Undefined as u16, 200, "short.nsp");
    tp.push_cmd(Opcode::SendObjectInfo as u16, 5, &[STORAGE_ID, 0]);
    tp.push_data(Opcode::SendObjectInfo as u16, 5, &info2);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let h2 = tp.pop_tx_response().param(2);

    tp.push_cmd(Opcode::SendObject as u16, 6, &[]);
    tp.push_data(Opcode::SendObject as u16, 6, b"only10byte");
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::IncompleteTransfer as u16);
    assert!(!r.db().is_valid(h2));
    assert!(!fs.nodes.contains_key("sdmc:/short.nsp"));
    assert_eq!(fs.open_count, 0);
}

#[test]
fn delete_move_copy_and_resync() {
    let status = MtpStatus::new();
    let mut fs = MockFs::default();
    fs.add_dir("sdmc:/src");
    fs.add_dir("sdmc:/src/sub");
    fs.add_file("sdmc:/src/sub/a.bin", b"hello-world");
    fs.add_dir("sdmc:/dst");
    let mut tp = MockTransport::default();
    let mut r = open_test_session(&status, &mut fs, &mut tp);

    // Index root & src
    tp.push_cmd(Opcode::GetObjectHandles as u16, 2, &[STORAGE_ID, 0, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let _ = tp.pop_tx_data_and_response();
    let src_h = r.db().find(OBJ_ROOT, "src").expect("src");
    let dst_h = r.db().find(OBJ_ROOT, "dst").expect("dst");

    tp.push_cmd(Opcode::GetObjectHandles as u16, 3, &[STORAGE_ID, 0, src_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let _ = tp.pop_tx_data_and_response();
    let sub_h = r.db().find(src_h, "sub").expect("sub");

    // CopyObject (recursive tree copy) + cycle guard
    tp.push_cmd(Opcode::CopyObject as u16, 4, &[src_h, STORAGE_ID, sub_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::InvalidParentObject as u16);

    tp.push_cmd(Opcode::CopyObject as u16, 5, &[src_h, STORAGE_ID, dst_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let cresp = tp.pop_tx_response();
    assert_eq!(cresp.code, ResponseCode::Ok as u16);
    assert_eq!(fs.get_file("sdmc:/dst/src/sub/a.bin"), Some(b"hello-world".as_slice()));

    // MoveObject
    tp.push_cmd(Opcode::MoveObject as u16, 6, &[sub_h, STORAGE_ID, OBJ_ROOT]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::Ok as u16);
    assert_eq!(fs.get_file("sdmc:/sub/a.bin"), Some(b"hello-world".as_slice()));
    assert!(!fs.nodes.contains_key("sdmc:/src/sub/a.bin"));

    // DeleteObject: root protected, partial deletion with .ns2usb- file, then clean delete
    tp.push_cmd(Opcode::DeleteObject as u16, 7, &[ALL_HANDLES]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::ObjectWriteProtected as u16);

    let copied_src_h = cresp.param(0);
    fs.add_file("sdmc:/dst/src/.ns2usb-deadbeef-000.part", b"partial");
    tp.push_cmd(Opcode::DeleteObject as u16, 8, &[copied_src_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::PartialDeletion as u16);
    assert!(fs.nodes.contains_key("sdmc:/dst/src")); // still exists because .part refused

    // Clean delete of moved sub_h
    tp.push_cmd(Opcode::DeleteObject as u16, 9, &[sub_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::Ok as u16);
    assert!(!fs.nodes.contains_key("sdmc:/sub"));
    assert!(!r.db().is_valid(sub_h));

    // Transport error during command/data triggers Resynced while keeping session open
    tp.rx_queue.push_back(Err(TransportError::Timeout));
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Resynced);
    assert!(tp.reset_halt_calls >= 1);
    assert!(r.is_session_open());
    assert_eq!(status.snapshot().state, AppState::Session);
}

#[test]
fn move_to_same_parent_is_ok_and_copy_mid_tree_failure_rolls_back() {
    let status = MtpStatus::new();
    let mut fs = MockFs::default();
    fs.add_dir("sdmc:/src_dir");
    fs.add_dir("sdmc:/src_dir/nested");
    fs.add_file("sdmc:/src_dir/a.bin", b"aaaaaaaaaa");
    fs.add_file("sdmc:/src_dir/nested/b.bin", b"bbbbbbbbbbbbbbbbbbbb");
    fs.add_dir("sdmc:/dst_parent");
    let mut tp = MockTransport::default();
    let mut r = open_test_session(&status, &mut fs, &mut tp);

    tp.push_cmd(Opcode::GetObjectHandles as u16, 2, &[STORAGE_ID, 0, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let _ = tp.pop_tx_data_and_response();
    let src_h = r.db().find(OBJ_ROOT, "src_dir").expect("src_dir");
    let dst_h = r.db().find(OBJ_ROOT, "dst_parent").expect("dst_parent");

    // MoveObject to same parent (OBJ_ROOT) must succeed cleanly as a no-op
    tp.push_cmd(Opcode::MoveObject as u16, 3, &[src_h, STORAGE_ID, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::Ok as u16);
    assert_eq!(fs.get_file("sdmc:/src_dir/a.bin"), Some(b"aaaaaaaaaa".as_slice()));

    // CopyObject mid-tree write failure must fail with StoreFull and roll back partial tree
    fs.write_fail_after = Some(15);
    tp.push_cmd(Opcode::CopyObject as u16, 4, &[src_h, STORAGE_ID, dst_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::StoreFull as u16);
    assert!(!fs.nodes.contains_key("sdmc:/dst_parent/src_dir"));
    assert!(!fs.nodes.contains_key("sdmc:/dst_parent/src_dir/a.bin"));
    assert!(!fs.nodes.contains_key("sdmc:/dst_parent/src_dir/nested"));
    assert_eq!(fs.open_count, 0);
    assert_eq!(status.snapshot().state, AppState::Session);
}
