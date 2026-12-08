//! The commands of the service: Open, Close, Ioctl, Initialize, QueryEvent and the others, and the order of
//! the words of their answers.

mod common;

use common::*;
use kanso_nvdrv::request::{Buf, Request};
use kanso_nvdrv::result;
use kanso_nvdrv::service::{NvDrv, CURRENT_PROCESS_HANDLE, RESULT_UNKNOWN_COMMAND};

#[test]
fn open_gives_fds_for_the_known_devices() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let paths = [
        "/dev/nvmap",
        "/dev/nvhost-ctrl",
        "/dev/nvhost-nvdec",
        "/dev/nvhost-vic",
        "/dev/nvhost-nvjpg",
    ];
    let fds: Vec<u32> = paths
        .iter()
        .map(|p| open_ok(&mut drv, &mut plat, p))
        .collect();
    assert_eq!(fds, vec![1, 2, 3, 4, 5]);
    assert_eq!(
        plat.logged("nvhost-nvjpg"),
        1,
        "nvjpg has no engine: logged"
    );
}

#[test]
fn open_of_another_device_fails_and_logs_the_path_once() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    for _ in 0..3 {
        let (fd, r) = open(&mut drv, &mut plat, "/dev/nvhost-msenc");
        assert_eq!(r, result::FILE_OPERATION_FAILED);
        assert_eq!(fd, u32::MAX);
    }
    assert_eq!(plat.logged("/dev/nvhost-msenc"), 1);
    let (_, r) = open(&mut drv, &mut plat, "/dev/nvhost-gpu");
    assert_eq!(r, result::FILE_OPERATION_FAILED);
    assert_eq!(plat.logged("/dev/nvhost-gpu"), 1);
}

#[test]
fn open_without_a_path_buffer_fails() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let rep = cmd(&mut drv, &mut plat, 0, &[], &[]);
    assert_eq!(word_at(&rep.data, 1), result::FILE_OPERATION_FAILED);
}

#[test]
fn close_frees_the_fd_for_reuse() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let a = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    let b = open_ok(&mut drv, &mut plat, "/dev/nvhost-ctrl");
    let rep = cmd(&mut drv, &mut plat, 2, &words(&[a]), &[]);
    assert_eq!(rep.data, words(&[result::SUCCESS]));
    let rep = cmd(&mut drv, &mut plat, 2, &words(&[a]), &[]);
    assert_eq!(rep.data, words(&[result::NOT_IMPLEMENTED]), "closed twice");
    assert_eq!(open_ok(&mut drv, &mut plat, "/dev/nvhost-vic"), a);
    assert_ne!(a, b);
}

#[test]
fn ioctl_on_a_bad_fd() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let (r, _) = ioctl(&mut drv, &mut plat, 0, NVMAP_CREATE, &words(&[0x1000, 0]));
    assert_eq!(r, result::BAD_PARAMETER);
    let (r, _) = ioctl(&mut drv, &mut plat, 7, NVMAP_CREATE, &words(&[0x1000, 0]));
    assert_eq!(r, result::NOT_IMPLEMENTED);
    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        0xFFFF_FFFF,
        NVMAP_CREATE,
        &words(&[0x1000, 0]),
    );
    assert_eq!(r, result::BAD_PARAMETER);
}

#[test]
fn ioctl_with_a_buffer_smaller_than_the_struct_answers_invalid_size() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let fd = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    plat.put(IN_AT, &words(&[0x1000, 0]));
    let in_bufs = [Buf {
        addr: IN_AT,
        size: 4,
    }];
    let out_bufs = [Buf {
        addr: OUT_AT,
        size: 8,
    }];
    let data = words(&[fd, NVMAP_CREATE]);
    let req = Request {
        cmd: 1,
        data: &data,
        in_bufs: &in_bufs,
        out_bufs: &out_bufs,
        copy_handles: &[],
        pid: None,
    };
    let rep = drv.handle(&req, &mut plat);
    assert_eq!(rep.data, words(&[result::INVALID_SIZE]));
    assert!(drv.nvmap().is_empty());
}

#[test]
fn ioctl_with_buffers_outside_memory_answers_invalid_address() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let fd = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    let in_bufs = [Buf {
        addr: 0x10,
        size: 8,
    }];
    let out_bufs = [Buf {
        addr: OUT_AT,
        size: 8,
    }];
    let data = words(&[fd, NVMAP_CREATE]);
    let req = Request {
        cmd: 1,
        data: &data,
        in_bufs: &in_bufs,
        out_bufs: &out_bufs,
        copy_handles: &[],
        pid: None,
    };
    assert_eq!(
        drv.handle(&req, &mut plat).data,
        words(&[result::INVALID_ADDRESS])
    );
}

#[test]
fn ioctl2_and_ioctl3_work_like_ioctl() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let fd = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    for cmd_id in [1, 11, 12] {
        let (r, out) = ioctl_cmd(
            &mut drv,
            &mut plat,
            cmd_id,
            fd,
            NVMAP_CREATE,
            &words(&[0x2000, 0]),
        );
        assert_eq!(r, result::SUCCESS);
        assert_ne!(word_at(&out, 1), 0);
    }
    assert_eq!(drv.nvmap().len(), 3);
}

#[test]
fn unknown_ioctls_are_logged_once() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let fd = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    for _ in 0..3 {
        let (r, _) = ioctl(&mut drv, &mut plat, fd, 0xC004_0177, &[0; 4]);
        assert_eq!(r, result::NOT_IMPLEMENTED);
    }
    // A ctrl ioctl on the nvmap fd is unknown too.
    let (r, _) = ioctl(&mut drv, &mut plat, fd, 0xC008_0014, &[0; 8]);
    assert_eq!(r, result::NOT_IMPLEMENTED);
    assert_eq!(plat.logged("0xc0040177"), 1);
    assert_eq!(plat.logged("0xc0080014"), 1);
}

#[test]
fn initialize_closes_no_handle_of_the_game() {
    // Regression (Super Mario Galaxy, run mario10): the handles in the message are the game's own handles
    // (same process). The SDK closes the transfer memory itself after Initialize; a close by the service made
    // that close fail and the SDK abort with 0xe401.
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let rep = cmd(
        &mut drv,
        &mut plat,
        3,
        &words(&[0x30_0000, 0]),
        &[CURRENT_PROCESS_HANDLE, 0x4321],
    );
    assert_eq!(rep.result, 0);
    assert_eq!(rep.data, words(&[result::SUCCESS]));
    assert!(plat.closed.is_empty(), "the transfer memory belongs to the game");

    let mut plat = FakePlat::new();
    cmd(
        &mut drv,
        &mut plat,
        3,
        &words(&[0x30_0000, 0]),
        &[0x1111, CURRENT_PROCESS_HANDLE],
    );
    assert!(plat.closed.is_empty(), "pseudo handle is never closed");
}

#[test]
fn the_other_commands_answer_in_their_layout() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let rep = cmd(&mut drv, &mut plat, 6, &[], &[]);
    assert_eq!(
        rep.data.len(),
        0x24,
        "GetStatus: 0x20 bytes, then the NvResult"
    );
    assert_eq!(word_at(&rep.data, 8), result::SUCCESS);
    for c in [7, 8] {
        assert_eq!(
            cmd(&mut drv, &mut plat, c, &[0; 8], &[]).data,
            words(&[result::SUCCESS])
        );
    }
    for c in [9, 13] {
        let rep = cmd(&mut drv, &mut plat, c, &[1, 0, 0, 0], &[]);
        assert_eq!((rep.result, rep.data.len()), (0, 0));
    }
    let rep = cmd(&mut drv, &mut plat, 10, &[0; 4], &[0x77]);
    assert_eq!(rep.data, words(&[result::SUCCESS]));
    let rep = cmd(&mut drv, &mut plat, 5, &words(&[1, 0]), &[0x78]);
    assert_eq!(rep.data, words(&[result::SUCCESS]));
    assert!(plat.closed.is_empty(), "handles in the message belong to the game");
    let rep = cmd(&mut drv, &mut plat, 99, &[], &[]);
    assert_eq!(rep.result, RESULT_UNKNOWN_COMMAND);
    assert_eq!(plat.logged("unknown command 99"), 1);
}

#[test]
fn query_event_answers_result_and_copies_the_event() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let ctrl = open_ok(&mut drv, &mut plat, "/dev/nvhost-ctrl");
    let (r, _) = ioctl(&mut drv, &mut plat, ctrl, 0xC004_001F, &words(&[3]));
    assert_eq!(r, result::SUCCESS);
    let rep = cmd(&mut drv, &mut plat, 4, &words(&[ctrl, 0x1000_0003]), &[]);
    assert_eq!(rep.data, words(&[result::SUCCESS]));
    assert_eq!(rep.copy_handles, vec![0x101], "the readable end");

    let rep = cmd(&mut drv, &mut plat, 4, &words(&[ctrl, 0x1000_0004]), &[]);
    assert_eq!(rep.data, words(&[result::BAD_VALUE]));
    assert!(rep.copy_handles.is_empty());

    let nvmap = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    let rep = cmd(&mut drv, &mut plat, 4, &words(&[nvmap, 1]), &[]);
    assert_eq!(rep.data, words(&[result::NOT_IMPLEMENTED]));
}

#[test]
fn trace_logs_each_command_and_ioctl() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    plat.trace = true;
    let fd = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    ioctl(&mut drv, &mut plat, fd, NVMAP_CREATE, &words(&[0x1000, 0]));
    cmd(&mut drv, &mut plat, 2, &words(&[fd]), &[]);
    assert_eq!(plat.logged("Open \"/dev/nvmap\" -> fd 1"), 1);
    assert_eq!(plat.logged("ioctl fd 1 /dev/nvmap 0xc0080101 size 0x8"), 1);
    assert_eq!(plat.logged("Close -> 0x0"), 1);
}

#[test]
fn closing_a_ctrl_fd_closes_its_events() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let ctrl = open_ok(&mut drv, &mut plat, "/dev/nvhost-ctrl");
    ioctl(&mut drv, &mut plat, ctrl, 0xC004_001F, &words(&[0]));
    ioctl(&mut drv, &mut plat, ctrl, 0xC004_001F, &words(&[5]));
    cmd(&mut drv, &mut plat, 2, &words(&[ctrl]), &[]);
    let mut closed = plat.closed.clone();
    closed.sort();
    assert_eq!(closed, vec![0x100, 0x101, 0x102, 0x103]);
}

#[test]
fn closing_last_nvdec_fd_resets_decoder() {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let nvdec_a = open_ok(&mut drv, &mut plat, "/dev/nvhost-nvdec");
    let nvdec_b = open_ok(&mut drv, &mut plat, "/dev/nvhost-nvdec");
    let vic = open_ok(&mut drv, &mut plat, "/dev/nvhost-vic");

    cmd(&mut drv, &mut plat, 2, &words(&[nvdec_a]), &[]);
    assert_eq!(plat.resets, 0, "another nvdec channel is still open");

    cmd(&mut drv, &mut plat, 2, &words(&[nvdec_b]), &[]);
    assert_eq!(plat.resets, 1, "last nvdec channel closed");

    cmd(&mut drv, &mut plat, 2, &words(&[vic]), &[]);
    assert_eq!(plat.resets, 1, "closing vic does not trigger extra decoder reset");
}
