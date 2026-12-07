mod common;

use common::{MockFs, MockTransport, open_test_session, test_config};
use kanso_mtp::{
    ALL_HANDLES, AppState, DEVPROP_FRIENDLY_NAME, DataType, DatasetBuf, DatasetReader, DeviceInfo,
    MtpResponder, MtpStatus, OBJ_ROOT, ObjectFormat, ObjectInfo, ObjectProp, ObjectPropDesc,
    Opcode, PERSISTENT_UID_HI, PropValue, ResponseCode, STORAGE_ID, SUPPORTED_PROPS, StepOutcome,
    StorageInfo, TransportError, resolve_child_path, resolve_obj_path,
};

#[test]
fn lifecycle_session_disconnect_and_pre_session_drain() {
    let status = MtpStatus::new();
    let mut fs = MockFs::default();
    let mut tp = MockTransport { mps: 1024, ..MockTransport::default() };
    let mut r = MtpResponder::try_new(test_config(), &status).expect("responder");
    assert_eq!(status.snapshot().state, AppState::WaitingCable);

    // 1. Pre-session GetDeviceInfo succeeds without session.
    tp.push_cmd(Opcode::GetDeviceInfo as u16, 1, &[]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(status.snapshot().state, AppState::Connected);
    assert_eq!(status.snapshot().usb_speed_mps, 1024);
    assert_eq!(
        status.snapshot().recent_log(0),
        Some("PC connected (USB 3 SuperSpeed)")
    );
    let (_hdr, data, resp) = tp.pop_tx_data_and_response();
    assert_eq!(resp.code, ResponseCode::Ok as u16);
    let dev = DeviceInfo::parse(&data).expect("device info");
    assert_eq!(dev.manufacturer, "Nintendo");
    assert_eq!(dev.model, "Switch 2");

    // 2. Pre-session SendObjectInfo drains data OUT and returns SessionNotOpen.
    tp.push_cmd(Opcode::SendObjectInfo as u16, 2, &[STORAGE_ID, 0]);
    tp.push_data(Opcode::SendObjectInfo as u16, 2, b"ignored-data");
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::SessionNotOpen as u16);
    assert!(tp.rx_queue.is_empty());

    // 3. Unsupported opcode & SendObjectPropList & AndroidSendPartialObject drain + OperationNotSupported.
    tp.push_cmd(0x9999, 3, &[]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::OperationNotSupported as u16);

    tp.push_cmd(Opcode::SendObjectPropList as u16, 4, &[]);
    tp.push_data(Opcode::SendObjectPropList as u16, 4, &[1, 2, 3, 4]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::OperationNotSupported as u16);
    assert!(tp.rx_queue.is_empty());

    // 4. OpenSession(0) -> InvalidParameter; OpenSession(42) -> Ok.
    tp.push_cmd(Opcode::OpenSession as u16, 5, &[0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::InvalidParameter as u16);
    assert!(!r.is_session_open());

    tp.push_cmd(Opcode::OpenSession as u16, 6, &[42]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::Ok as u16);
    assert!(r.is_session_open());
    assert_eq!(r.session_id(), 42);
    assert_eq!(status.snapshot().state, AppState::Session);

    // 5. AndroidSendPartialObject inside open session drains + OperationNotSupported.
    tp.push_cmd(Opcode::AndroidSendPartialObject as u16, 7, &[1, 0, 0, 4]);
    tp.push_data(Opcode::AndroidSendPartialObject as u16, 7, b"abcd");
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::OperationNotSupported as u16);
    assert!(tp.rx_queue.is_empty());

    // 6. CloseSession returns to Connected.
    tp.push_cmd(Opcode::CloseSession as u16, 8, &[]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::Ok as u16);
    assert!(!r.is_session_open());
    assert_eq!(status.snapshot().state, AppState::Connected);

    // 7. Re-open then disconnect resets handles and speed.
    tp.push_cmd(Opcode::OpenSession as u16, 9, &[7]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let _ = tp.pop_tx_response();
    tp.configured = false;
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Disconnected);
    assert!(!r.is_session_open());
    assert!(!r.is_connected());
    assert_eq!(status.snapshot().usb_speed_mps, 0);
    assert_eq!(status.snapshot().state, AppState::WaitingCable);

    // 8. run() exits cleanly when stopped.
    tp.configured = true;
    tp.push_cmd(Opcode::OpenSession as u16, 10, &[9]);
    tp.rx_queue.push_back(Err(TransportError::Stopped));
    r.run(&mut fs, &mut tp);
    assert!(!r.is_session_open());
}

#[test]
fn storage_handles_info_and_symlink_blocking() {
    let status = MtpStatus::new();
    let mut fs = MockFs::default();
    fs.add_dir("sdmc:/games");
    fs.add_file("sdmc:/games/zelda.nsp", b"123456");
    fs.add_file("sdmc:/readme.txt", b"hello");
    fs.add_symlink("sdmc:/link_file", "sdmc:/readme.txt");
    fs.add_dir("sdmc:/Nintendo"); // denied at root
    fs.dt_unknown_names.push(String::from("readme.txt")); // test DT_UNKNOWN fallback
    let mut tp = MockTransport { mps: 512, ..MockTransport::default() };
    let mut r = open_test_session(&status, &mut fs, &mut tp);

    // GetStorageIDs
    tp.push_cmd(Opcode::GetStorageIds as u16, 2, &[]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, data, resp) = tp.pop_tx_data_and_response();
    assert_eq!(resp.code, ResponseCode::Ok as u16);
    let ids = DatasetReader::new(&data).read_arr32().expect("ids");
    assert_eq!(ids, vec![STORAGE_ID]);

    // GetStorageInfo (valid + invalid + statvfs failure fallback)
    tp.push_cmd(Opcode::GetStorageInfo as u16, 3, &[0xDEAD]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::InvalidStorageId as u16);

    tp.push_cmd(Opcode::GetStorageInfo as u16, 4, &[STORAGE_ID]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, sdata, sresp) = tp.pop_tx_data_and_response();
    assert_eq!(sresp.code, ResponseCode::Ok as u16);
    let sinfo = StorageInfo::parse(&sdata).expect("sinfo");
    assert_eq!(sinfo.max_capacity, fs.total_bytes);
    assert_eq!(sinfo.free_space_bytes, fs.free_bytes);

    fs.statvfs_fail = true;
    tp.push_cmd(Opcode::GetStorageInfo as u16, 5, &[STORAGE_ID]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, sdata2, sresp2) = tp.pop_tx_data_and_response();
    assert_eq!(sresp2.code, ResponseCode::Ok as u16);
    let sinfo2 = StorageInfo::parse(&sdata2).expect("sinfo2");
    assert_eq!(sinfo2.max_capacity, 0);
    fs.statvfs_fail = false;

    // GetNumObjects & GetObjectHandles (filters out symlink and Nintendo)
    tp.push_cmd(Opcode::GetNumObjects as u16, 6, &[STORAGE_ID, 0, ALL_HANDLES]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let nresp = tp.pop_tx_response();
    assert_eq!(nresp.code, ResponseCode::Ok as u16);
    assert_eq!(nresp.param(0), 2); // games + readme.txt

    tp.push_cmd(Opcode::GetObjectHandles as u16, 7, &[STORAGE_ID, ObjectFormat::Association as u32, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, hdata, hresp) = tp.pop_tx_data_and_response();
    assert_eq!(hresp.code, ResponseCode::Ok as u16);
    let dir_handles = DatasetReader::new(&hdata).read_arr32().expect("hs");
    assert_eq!(dir_handles.len(), 1);
    let games_h = dir_handles[0];

    // Check symlink rejection in resolve_obj_path / resolve_child_path directly
    assert_eq!(resolve_child_path(&fs, r.db(), OBJ_ROOT, "link_file"), None);
    assert!(resolve_child_path(&fs, r.db(), OBJ_ROOT, "new_ok.txt").is_some());

    // GetObjectInfo on >= 4 GiB file clamps object_compressed_size to 0xFFFFFFFF
    let readme_h = r.db().find(OBJ_ROOT, "readme.txt").expect("readme");
    fs.stat_override_size.insert(String::from("sdmc:/readme.txt"), 5 * 1024 * 1024 * 1024);
    tp.push_cmd(Opcode::GetObjectInfo as u16, 8, &[readme_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, odata, oresp) = tp.pop_tx_data_and_response();
    assert_eq!(oresp.code, ResponseCode::Ok as u16);
    let oinfo = ObjectInfo::parse(&odata).expect("oinfo");
    assert_eq!(oinfo.filename, "readme.txt");
    assert_eq!(oinfo.object_compressed_size, 0xFFFF_FFFF);

    // GetObjectInfo on missing handle / OBJ_ROOT -> InvalidObjectHandle
    tp.push_cmd(Opcode::GetObjectInfo as u16, 9, &[OBJ_ROOT]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::InvalidObjectHandle as u16);

    // List subdir and verify symlink-prefix blocking
    tp.push_cmd(Opcode::GetObjectHandles as u16, 10, &[STORAGE_ID, 0, games_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, sub_data, sub_resp) = tp.pop_tx_data_and_response();
    assert_eq!(sub_resp.code, ResponseCode::Ok as u16);
    let sub_hs = DatasetReader::new(&sub_data).read_arr32().expect("sub");
    assert_eq!(sub_hs.len(), 1);
    let zelda_h = sub_hs[0];
    assert!(resolve_obj_path(&fs, r.db(), zelda_h).is_some());
    // Replace intermediate dir with symlink -> resolve_obj_path blocks it
    fs.add_symlink("sdmc:/games", "sdmc:/other");
    assert_eq!(resolve_obj_path(&fs, r.db(), zelda_h), None);
}

#[test]
fn object_and_device_property_operations() {
    let status = MtpStatus::new();
    let mut fs = MockFs::default();
    fs.add_file("sdmc:/alpha.txt", b"abcdef");
    let mut tp = MockTransport::default();
    let mut r = open_test_session(&status, &mut fs, &mut tp);

    // Enumerate root so alpha.txt gets a handle
    tp.push_cmd(Opcode::GetObjectHandles as u16, 2, &[STORAGE_ID, 0, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, hs_data, _) = tp.pop_tx_data_and_response();
    let alpha_h = DatasetReader::new(&hs_data).read_arr32().expect("hs")[0];

    // GetObjectPropsSupported
    tp.push_cmd(Opcode::GetObjectPropsSupported as u16, 3, &[ObjectFormat::Undefined as u32]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, pdata, presp) = tp.pop_tx_data_and_response();
    assert_eq!(presp.code, ResponseCode::Ok as u16);
    assert_eq!(DatasetReader::new(&pdata).read_arr16().expect("props"), SUPPORTED_PROPS);

    // GetObjectPropDesc (valid + invalid)
    tp.push_cmd(Opcode::GetObjectPropDesc as u16, 4, &[ObjectProp::ObjectFileName as u32]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, ddata, dresp) = tp.pop_tx_data_and_response();
    assert_eq!(dresp.code, ResponseCode::Ok as u16);
    let desc = ObjectPropDesc::parse(&ddata).expect("desc");
    assert_eq!(desc.get_set, 1);

    tp.push_cmd(Opcode::GetObjectPropDesc as u16, 5, &[0xDEAD]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::InvalidObjectPropCode as u16);

    // GetObjectPropValue for PersistentUid and ObjectSize
    tp.push_cmd(Opcode::GetObjectPropValue as u16, 6, &[alpha_h, ObjectProp::PersistentUid as u32]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, uid_data, _) = tp.pop_tx_data_and_response();
    let uid = DatasetReader::new(&uid_data).read_u128().expect("uid");
    assert_eq!(uid, ((PERSISTENT_UID_HI as u128) << 64) | (alpha_h as u128));

    // SetObjectPropValue: rename ObjectFileName, reject non-filename prop
    let mut name_buf = DatasetBuf::new();
    name_buf.write_str("beta:new.txt");
    tp.push_cmd(Opcode::SetObjectPropValue as u16, 7, &[alpha_h, ObjectProp::ObjectFileName as u32]);
    tp.push_data(Opcode::SetObjectPropValue as u16, 7, name_buf.as_slice());
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::Ok as u16);
    assert!(fs.get_file("sdmc:/beta_new.txt").is_some());
    assert!(fs.get_file("sdmc:/alpha.txt").is_none());

    tp.push_cmd(Opcode::SetObjectPropValue as u16, 8, &[alpha_h, ObjectProp::ObjectSize as u32]);
    tp.push_data(Opcode::SetObjectPropValue as u16, 8, &0u64.to_le_bytes());
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::AccessDenied as u16);

    // GetObjectPropList: depth 0, depth 1, error cases
    tp.push_cmd(Opcode::GetObjectPropList as u16, 9, &[alpha_h, 0, ALL_HANDLES, 0, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, list_data, list_resp) = tp.pop_tx_data_and_response();
    assert_eq!(list_resp.code, ResponseCode::Ok as u16);
    let mut rdr = DatasetReader::new(&list_data);
    assert_eq!(rdr.read_u32().expect("cnt"), SUPPORTED_PROPS.len() as u32);

    tp.push_cmd(Opcode::GetObjectPropList as u16, 10, &[0, 0, 0, 1, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::SpecByGroupUnsupported as u16);

    tp.push_cmd(Opcode::GetObjectPropList as u16, 11, &[0, 0, ALL_HANDLES, 0, 2]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::SpecByDepthUnsupported as u16);

    tp.push_cmd(Opcode::GetObjectPropList as u16, 12, &[0, 0, 0xBEEF, 0, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::ObjectPropNotSupported as u16);

    // References & DeviceProps
    tp.push_cmd(Opcode::GetObjectReferences as u16, 13, &[alpha_h]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, ref_data, ref_resp) = tp.pop_tx_data_and_response();
    assert_eq!(ref_resp.code, ResponseCode::Ok as u16);
    assert!(DatasetReader::new(&ref_data).read_arr32().expect("refs").is_empty());

    tp.push_cmd(Opcode::SetObjectReferences as u16, 14, &[alpha_h]);
    tp.push_data(Opcode::SetObjectReferences as u16, 14, &[0, 0, 0, 0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::Ok as u16);

    tp.push_cmd(Opcode::GetDevicePropDesc as u16, 15, &[DEVPROP_FRIENDLY_NAME as u32]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, dp_data, dp_resp) = tp.pop_tx_data_and_response();
    assert_eq!(dp_resp.code, ResponseCode::Ok as u16);
    let mut dr = DatasetReader::new(&dp_data);
    assert_eq!(dr.read_u16().expect("code"), DEVPROP_FRIENDLY_NAME);
    assert_eq!(dr.read_u16().expect("dt"), DataType::Str as u16);

    tp.push_cmd(Opcode::GetDevicePropValue as u16, 16, &[DEVPROP_FRIENDLY_NAME as u32]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    let (_h, dv_data, dv_resp) = tp.pop_tx_data_and_response();
    assert_eq!(dv_resp.code, ResponseCode::Ok as u16);
    assert_eq!(
        PropValue::parse(DataType::Str, &mut DatasetReader::new(&dv_data)).expect("val"),
        PropValue::Str(String::from("Kanso (Switch 2)"))
    );

    tp.push_cmd(Opcode::SetDevicePropValue as u16, 17, &[DEVPROP_FRIENDLY_NAME as u32]);
    tp.push_data(Opcode::SetDevicePropValue as u16, 17, &[0]);
    assert_eq!(r.step(&mut fs, &mut tp), StepOutcome::Continue);
    assert_eq!(tp.pop_tx_response().code, ResponseCode::AccessDenied as u16);
}
