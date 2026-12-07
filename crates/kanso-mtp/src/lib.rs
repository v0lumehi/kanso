//! MTP (Media Transfer Protocol) domain crate for Kanso (`domain` layer).
//!
//! Pure-Rust `#![no_std]` + `alloc` implementation of MTP USB bulk containers,
//! UTF-16LE wire datasets, session-stable object handle database, and lock-free
//! transfer status snapshots.

#![cfg_attr(target_os = "none", no_std)]

extern crate alloc;

pub mod dataset;
pub mod fs_ops;
pub mod objdb;
mod ops_session;
mod ops_upload;
mod ops_xfer;
pub mod packet;
pub mod responder;
pub mod status;
pub mod stream;
pub mod traits;

pub use dataset::{
    DataType, DatasetBuf, DatasetError, DatasetReader, DeviceInfo, MTP_STR_MAX_UNITS, ObjectInfo,
    ObjectProp, ObjectPropDesc, PERSISTENT_UID_HI, PropValue, SUPPORTED_PROPS, StorageInfo,
    utf8_bytes_to_utf16, utf8_to_utf16, utf16_to_utf8,
};
pub use fs_ops::{
    ObjView, fmt_date_with_offset, fmt_object_date, fmt_size, is_staging_name, list_children,
    resolve_child_path, resolve_obj_path, sync_dir_from_fs, view_object,
};
pub use kanso_abi::{EngineFamily, GraphicsApi, RuntimeProfile};
pub use objdb::{
    MAX_HANDLES, OBJ_INVALID, OBJ_PATH_MAX, OBJ_ROOT, ObjEntry, ObjectDb, allowed_name,
    parent_from_mtp, parent_to_mtp, sanitize_name,
};
pub use packet::{
    ALL_HANDLES, CMD_BUF_SZ, CONTAINER_HEADER_SIZE, CommandRequest, ContainerHeader, ContainerType,
    DATASET_CAP, DEVPROP_FRIENDLY_NAME, DataContainer, EventCode, EventContainer, LEN_UNKNOWN_32,
    LEN_UNKNOWN_64, MAX_EVENT_PARAMS, MAX_PARAM_CONTAINER_SIZE, MAX_PARAMS, ObjectFormat, Opcode,
    PacketError, ResponseCode, ResponseContainer, STORAGE_ID, SUPPORTED_DEVICE_PROPS,
    SUPPORTED_FORMATS, SUPPORTED_OPS, XFER_TIMEOUT_MS,
};
pub use responder::{MtpError, MtpResponder, StepOutcome};
pub use status::{
    AppState, MtpStatus, STATUS_ERROR_LEN, STATUS_LINE_LEN, STATUS_LOG_LINES, StatusSnapshot,
    XferDir,
};
pub use stream::{
    RxResult, RxSink, TxResult, drain_data, recv_dataset, rx_stream, send_dataset, tx_stream,
};
pub use traits::{
    AlignedBuf, DEFAULT_BUF_SIZE, DMA_ALIGN, DirEntry, FsError, MtpConfig, MtpFs, MtpTransport,
    OpenFlags, StatInfo, StatVfsInfo, TransportError,
};

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn packet_command_response_event_roundtrip() {
        let cmd = CommandRequest::new(Opcode::GetObjectHandles as u16, 42, &[STORAGE_ID, 0, ALL_HANDLES])
            .unwrap();
        let raw = cmd.to_vec();
        assert_eq!(raw.len(), 24);
        let parsed = CommandRequest::parse(&raw).unwrap();
        assert_eq!(parsed, cmd);
        assert_eq!(parsed.opcode(), Some(Opcode::GetObjectHandles));
        assert_eq!(parsed.param(0), STORAGE_ID);
        assert_eq!(parsed.param(4), 0);

        let resp = ResponseContainer::new(
            ResponseCode::Ok as u16,
            42,
            &[STORAGE_ID, 0, 7],
        )
        .unwrap();
        let rraw = resp.to_vec();
        let rparsed = ResponseContainer::parse(&rraw).unwrap();
        assert_eq!(rparsed, resp);
        assert_eq!(rparsed.response_code(), Some(ResponseCode::Ok));

        let ev = EventContainer::new(EventCode::ObjectAdded as u16, 99, &[7]).unwrap();
        let eraw = ev.to_vec();
        let eparsed = EventContainer::parse(&eraw).unwrap();
        assert_eq!(eparsed, ev);
        assert_eq!(eparsed.event_code(), Some(EventCode::ObjectAdded));

        assert_eq!(
            CommandRequest::new(0x1001, 1, &[1, 2, 3, 4, 5, 6]),
            Err(PacketError::TooManyParams(6))
        );
        assert_eq!(
            EventContainer::new(0x4002, 1, &[1, 2, 3, 4]),
            Err(PacketError::TooManyParams(4))
        );
        assert!(Opcode::has_data_out(Opcode::SendObjectInfo as u16));
        assert!(!Opcode::has_data_out(Opcode::GetDeviceInfo as u16));
    }

    #[test]
    fn packet_data_container_and_errors() {
        let hdr_4g = DataContainer::header(Opcode::GetObject as u16, 7, Some(0x1_0000_0000));
        assert_eq!(hdr_4g.length, LEN_UNKNOWN_32);
        assert_eq!(hdr_4g.payload_len(), None);

        let hdr_exact = DataContainer::header(Opcode::GetObject as u16, 7, Some(100));
        assert_eq!(hdr_exact.length, 112);
        assert_eq!(hdr_exact.payload_len(), Some(100));

        let bytes = DataContainer::encode(Opcode::GetDeviceInfo as u16, 5, b"hello");
        let (parsed_hdr, payload) = DataContainer::parse(&bytes).unwrap();
        assert_eq!(parsed_hdr.transaction_id, 5);
        assert_eq!(payload, b"hello");

        assert_eq!(ContainerHeader::parse(&[0u8; 8]), Err(PacketError::BufferTooSmall));
        let bad_len = [8, 0, 0, 0, 1, 0, 1, 0x10, 1, 0, 0, 0];
        assert_eq!(ContainerHeader::parse(&bad_len), Err(PacketError::InvalidLength(8)));
        let bad_type = [12, 0, 0, 0, 9, 0, 1, 0x10, 1, 0, 0, 0];
        assert_eq!(ContainerHeader::parse(&bad_type), Err(PacketError::InvalidContainerType(9)));
    }

    #[test]
    fn utf16_codec_and_surrogates() {
        let sample = "Switch2 🎮 日本語";
        let units = utf8_to_utf16(sample, MTP_STR_MAX_UNITS);
        assert_eq!(utf16_to_utf8(&units), sample);

        // Invalid UTF-8 bytes become U+FFFD without panicking.
        let mut buf = [0u16; 8];
        let n = utf8_bytes_to_utf16(&[b'A', 0xFF, b'B'], &mut buf);
        assert_eq!(&buf[..n], &[b'A' as u16, 0xFFFD, b'B' as u16]);

        // Lone surrogate decodes to U+FFFD; stops at NUL.
        assert_eq!(utf16_to_utf8(&[b'x' as u16, 0xD800, 0, b'y' as u16]), "x\u{FFFD}");

        // Does not split surrogate pair at buffer boundary.
        let mut small = [0u16; 2];
        let n2 = utf8_bytes_to_utf16("a🎮".as_bytes(), &mut small);
        assert_eq!(n2, 1);
        assert_eq!(small[0], b'a' as u16);
    }

    #[test]
    fn dataset_roundtrips() {
        let dev = DeviceInfo::with_identity("Kanso", "Switch2", "1.0.0", "XAW0001");
        let dev_bytes = dev.to_vec();
        let dev2 = DeviceInfo::parse(&dev_bytes).unwrap();
        assert_eq!(dev2, dev);
        assert_eq!(dev2.operations_supported.len(), SUPPORTED_OPS.len());

        let stor = StorageInfo::removable_ram(64 * 1024 * 1024, 32 * 1024 * 1024, "SD Card");
        let stor_bytes = stor.to_vec();
        assert_eq!(StorageInfo::parse(&stor_bytes).unwrap(), stor);

        let obj = ObjectInfo::new_entry(
            STORAGE_ID,
            0,
            "game.nsp",
            5 * 1024 * 1024 * 1024,
            false,
            "20261206T230000",
        );
        assert_eq!(obj.object_compressed_size, 0xFFFF_FFFF);
        let obj_bytes = obj.to_vec();
        assert_eq!(ObjectInfo::parse(&obj_bytes).unwrap(), obj);

        for &raw_prop in SUPPORTED_PROPS {
            let prop = ObjectProp::from_u16(raw_prop).unwrap();
            let desc = ObjectPropDesc::for_prop(prop);
            let bytes = desc.to_vec();
            assert_eq!(ObjectPropDesc::parse(&bytes).unwrap(), desc);
        }

        let mut dbuf = DatasetBuf::new();
        dbuf.write_u32(0);
        dbuf.write_str("");
        assert_eq!(dbuf.as_slice(), &[0, 0, 0, 0, 0]);
        assert!(dbuf.patch_u32(0, 0x1234_5678));
        assert!(!dbuf.patch_u32(2, 1));
        let mut rdr = DatasetReader::new(dbuf.as_slice());
        assert_eq!(rdr.read_u32().unwrap(), 0x1234_5678);
        assert_eq!(rdr.read_str().unwrap(), "");
        assert!(rdr.is_eof());
        assert_eq!(rdr.read_u8(), Err(DatasetError::UnexpectedEof));
    }

    #[test]
    fn objdb_tree_paths_and_sync() {
        let mut db = ObjectDb::new("sdmc:/");
        assert_eq!(db.root_path(), "sdmc:");
        assert_eq!(db.path(OBJ_ROOT).as_deref(), Some("sdmc:/"));
        assert!(db.is_valid(OBJ_ROOT));
        assert_eq!(db.count(), 0);

        // Root deny list & invalid FAT names.
        assert_eq!(db.add(OBJ_ROOT, "Nintendo", true), None);
        assert_eq!(db.add(OBJ_ROOT, "atmosphere", true), None);
        assert_eq!(db.add(OBJ_ROOT, ".ns2usb-0001.part", false), None);
        assert_eq!(db.add(OBJ_ROOT, "bad.", false), None);
        assert_eq!(db.add(OBJ_ROOT, "bad:name", false), None);
        assert_eq!(sanitize_name("a<b>c:d. "), Some("a_b_c_d".into()));
        assert_eq!(sanitize_name(".."), None);

        let games = db.add(OBJ_ROOT, "games", true).unwrap();
        let rom = db.add(games, "zelda.nsp", false).unwrap();
        assert_eq!(db.count(), 2);
        assert_eq!(db.find(games, "zelda.nsp"), Some(rom));
        assert_eq!(db.path(rom).as_deref(), Some("sdmc:/games/zelda.nsp"));
        assert_eq!(
            db.child_path(OBJ_ROOT, "notes.txt").as_deref(),
            Some("sdmc:/notes.txt")
        );

        // Same add returns stable handle; type change replaces handle.
        assert_eq!(db.add(games, "zelda.nsp", false), Some(rom));
        let rom_dir = db.add(games, "zelda.nsp", true).unwrap();
        assert_ne!(rom_dir, rom);
        assert!(!db.is_valid(rom));
        assert_eq!(db.count(), 2);

        // Rename and move with cycle guard.
        assert!(db.rename(rom_dir, "mods"));
        assert_eq!(db.path(rom_dir).as_deref(), Some("sdmc:/games/mods"));
        assert!(!db.move_obj(games, rom_dir));
        assert!(db.is_within(rom_dir, games));
        assert!(db.move_obj(rom_dir, OBJ_ROOT));
        assert_eq!(db.path(rom_dir).as_deref(), Some("sdmc:/mods"));

        // sync_dir preserves existing handles and drops vanished ones.
        let sub = db.add(rom_dir, "keep.txt", false).unwrap();
        let gone = db.add(rom_dir, "vanished.txt", false).unwrap();
        let listed = db
            .sync_dir(rom_dir, [("keep.txt", false), ("new.txt", false), (".", true)])
            .unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.contains(&sub));
        assert!(!db.is_valid(gone));

        // Subtree removal & reset.
        db.remove(rom_dir);
        assert!(!db.is_valid(rom_dir));
        assert!(!db.is_valid(sub));
        assert_eq!(db.count(), 1);
        db.reset();
        assert_eq!(db.count(), 0);
        assert_eq!(parent_from_mtp(ALL_HANDLES), OBJ_ROOT);
        assert_eq!(parent_to_mtp(OBJ_ROOT), 0);
    }

    #[test]
    fn status_atomic_snapshots_and_log_ring() {
        let st = MtpStatus::new();
        st.set_speed(1024);
        st.set_state(AppState::Session);
        st.xfer_begin(XferDir::ToSwitch, "update.nsp", 4096, 1234);
        st.xfer_progress(2048);
        let mid = st.snapshot();
        assert_eq!(mid.state, AppState::Transfer);
        assert_eq!(mid.dir, XferDir::ToSwitch);
        assert_eq!(mid.name_str(), "update.nsp");
        assert_eq!(mid.done, 2048);
        assert_eq!(mid.total, 4096);
        assert_eq!(mid.start_ms, 1234);
        assert_eq!(mid.usb_speed_mps, 1024);

        st.xfer_progress(4096);
        st.xfer_end(true);
        let end = st.snapshot();
        assert_eq!(end.state, AppState::Session);
        assert_eq!(end.dir, XferDir::None);
        assert_eq!(end.bytes_to_switch, 4096);
        assert_eq!(end.files_to_switch, 1);

        for i in 0..20 {
            let line = alloc::format!("event-{i}");
            st.log(&line);
        }
        let logged = st.snapshot();
        assert_eq!(logged.recent_log_count(), STATUS_LOG_LINES);
        assert_eq!(logged.recent_log(0), Some("event-6"));
        assert_eq!(logged.recent_log(STATUS_LOG_LINES - 1), Some("event-19"));

        // Truncates multibyte UTF-8 cleanly without splitting codepoints.
        let long_utf8: alloc::string::String = vec!['🦀'; 40].into_iter().collect();
        st.set_error(&long_utf8);
        let err_snap = st.snapshot();
        assert_eq!(err_snap.state, AppState::Error);
        assert!(err_snap.error_str().len() < STATUS_ERROR_LEN);
        assert!(err_snap.error_str().chars().all(|c| c == '🦀'));
    }
}
