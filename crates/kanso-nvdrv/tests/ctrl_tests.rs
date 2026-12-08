//! `/dev/nvhost-ctrl`: syncpoints, waits that are reached and not reached, and the events.

mod common;

use common::*;
use kanso_nvdrv::result;
use kanso_nvdrv::service::NvDrv;

const SYNCPT_READ: u32 = 0xC008_0014;
const SYNCPT_INCR: u32 = 0x4004_0015;
const SYNCPT_WAIT: u32 = 0xC00C_0016;
const SYNCPT_WAITEX: u32 = 0xC010_0019;
const SYNCPT_READ_MAX: u32 = 0xC008_001A;
const GET_CONFIG: u32 = 0xC183_001B;
const EVENT_SIGNAL: u32 = 0xC004_001C;
const EVENT_WAIT: u32 = 0xC010_001D;
const EVENT_WAIT_ASYNC: u32 = 0xC010_001E;
const EVENT_REGISTER: u32 = 0xC004_001F;
const EVENT_UNREGISTER: u32 = 0xC004_0020;
const EVENT_KILL: u32 = 0x4008_0021;

fn setup() -> (NvDrv, FakePlat, u32) {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let fd = open_ok(&mut drv, &mut plat, "/dev/nvhost-ctrl");
    (drv, plat, fd)
}

fn read(drv: &mut NvDrv, plat: &mut FakePlat, fd: u32, id: u32) -> u32 {
    let (r, out) = ioctl(drv, plat, fd, SYNCPT_READ, &words(&[id, 0]));
    assert_eq!(r, result::SUCCESS);
    word_at(&out, 1)
}

#[test]
fn incr_and_read() {
    let (mut drv, mut plat, fd) = setup();
    assert_eq!(read(&mut drv, &mut plat, fd, 9), 0);
    for _ in 0..3 {
        let (r, _) = ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[9]));
        assert_eq!(r, result::SUCCESS);
    }
    assert_eq!(read(&mut drv, &mut plat, fd, 9), 3);
    let (r, out) = ioctl(&mut drv, &mut plat, fd, SYNCPT_READ_MAX, &words(&[9, 0]));
    assert_eq!(
        (r, word_at(&out, 1)),
        (result::SUCCESS, 3),
        "max follows the counter"
    );
}

#[test]
fn ids_out_of_range_are_refused() {
    let (mut drv, mut plat, fd) = setup();
    let (r, _) = ioctl(&mut drv, &mut plat, fd, SYNCPT_READ, &words(&[192, 0]));
    assert_eq!(r, result::BAD_VALUE);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[0xFFFF_FFFF]));
    assert_eq!(r, result::BAD_VALUE);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, SYNCPT_WAIT, &words(&[500, 0, 0]));
    assert_eq!(r, result::BAD_VALUE);
}

#[test]
fn wait_for_a_reached_value_returns_at_once() {
    let (mut drv, mut plat, fd) = setup();
    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[4]));
    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[4]));
    let (r, _) = ioctl(&mut drv, &mut plat, fd, SYNCPT_WAIT, &words(&[4, 2, 100]));
    assert_eq!(r, result::SUCCESS);
    let (r, out) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        SYNCPT_WAITEX,
        &words(&[4, 1, u32::MAX, 0]),
    );
    assert_eq!((r, word_at(&out, 3)), (result::SUCCESS, 2));
    assert!(plat.logs.is_empty());
}

#[test]
fn wait_for_a_value_not_reached_times_out_and_logs_once() {
    let (mut drv, mut plat, fd) = setup();
    for _ in 0..2 {
        let (r, _) = ioctl(
            &mut drv,
            &mut plat,
            fd,
            SYNCPT_WAIT,
            &words(&[4, 1, u32::MAX]),
        );
        assert_eq!(r, result::TIMEOUT);
    }
    assert_eq!(plat.logged("syncpoint wait 4 >= 1"), 1);
    // A poll (timeout 0) is not worth a log.
    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        SYNCPT_WAITEX,
        &words(&[5, 1, 0, 0]),
    );
    assert_eq!(r, result::TIMEOUT);
    assert_eq!(plat.logged("syncpoint wait 5"), 0);
}

#[test]
fn wait_handles_wrap_around() {
    let (mut drv, mut plat, fd) = setup();
    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[3]));
    // 1 is past 0xFFFF_FFF0 when the counter wraps.
    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        SYNCPT_WAIT,
        &words(&[3, 0xFFFF_FFF0, 0]),
    );
    assert_eq!(r, result::SUCCESS);
}

#[test]
fn async_wait_reached_answers_the_value() {
    let (mut drv, mut plat, fd) = setup();
    ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[2]));
    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[7]));
    let (r, out) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_WAIT_ASYNC,
        &words(&[7, 1, 1000, 2]),
    );
    assert_eq!((r, word_at(&out, 3)), (result::SUCCESS, 1));
    assert!(plat.signaled.is_empty());
}

#[test]
fn async_wait_not_reached_is_signalled_by_a_later_increment() {
    let (mut drv, mut plat, fd) = setup();
    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[2]));
    assert_eq!(r, result::SUCCESS);
    let rep = cmd(&mut drv, &mut plat, 4, &words(&[fd, 0x1000_0002]), &[]);
    let readable = rep.copy_handles[0];
    let writable = readable - 1;

    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_WAIT_ASYNC,
        &words(&[7, 2, 1000, 2]),
    );
    assert_eq!(r, result::TIMEOUT);
    assert!(plat.signaled.is_empty());
    assert_eq!(plat.cleared, vec![writable]);
    // Unregister while it waits: busy.
    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_UNREGISTER, &words(&[2]));
    assert_eq!(r, result::BUSY);

    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[7]));
    assert!(plat.signaled.is_empty(), "1 < 2");
    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[7]));
    assert_eq!(plat.signaled, vec![writable]);
    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[7]));
    assert_eq!(plat.signaled.len(), 1, "signalled once");

    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_UNREGISTER, &words(&[2]));
    assert_eq!(r, result::SUCCESS);
    assert_eq!(plat.closed, vec![writable, readable]);
}

#[test]
fn async_wait_without_timeout_is_signalled_at_once() {
    let (mut drv, mut plat, fd) = setup();
    ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[0]));
    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_WAIT_ASYNC,
        &words(&[9, 5, u32::MAX, 0]),
    );
    assert_eq!(r, result::TIMEOUT);
    assert_eq!(plat.signaled, vec![0x100]);
    assert_eq!(plat.logged("signalled at once"), 1);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_UNREGISTER, &words(&[0]));
    assert_eq!(r, result::SUCCESS, "the slot is not waiting any more");
}

#[test]
fn async_wait_with_timeout_zero_or_a_bad_slot() {
    let (mut drv, mut plat, fd) = setup();
    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_WAIT_ASYNC,
        &words(&[1, 1, 0, 3]),
    );
    assert_eq!(r, result::TIMEOUT);
    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_WAIT_ASYNC,
        &words(&[1, 1, 10, 3]),
    );
    assert_eq!(r, result::BAD_VALUE, "slot 3 is not registered");
    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_WAIT_ASYNC,
        &words(&[1, 1, 10, 64]),
    );
    assert_eq!(r, result::BAD_VALUE);
}

#[test]
fn signal_cancels_the_wait() {
    let (mut drv, mut plat, fd) = setup();
    ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[1]));
    ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_WAIT_ASYNC,
        &words(&[3, 1, 10, 1]),
    );
    // The SDK sends 0x1000_0000 | slot when its own wait timed out.
    let (r, _) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_SIGNAL,
        &words(&[0x1000_0001]),
    );
    assert_eq!(r, result::SUCCESS);
    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[3]));
    assert!(
        plat.signaled.is_empty(),
        "a cancelled wait is not signalled"
    );
    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_UNREGISTER, &words(&[1]));
    assert_eq!(r, result::SUCCESS);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_SIGNAL, &words(&[1]));
    assert_eq!(r, result::BAD_VALUE);
}

#[test]
fn event_wait_picks_a_slot_and_names_it() {
    let (mut drv, mut plat, fd) = setup();
    let (r, out) = ioctl(
        &mut drv,
        &mut plat,
        fd,
        EVENT_WAIT,
        &words(&[0x12, 1, 10, 0]),
    );
    assert_eq!(r, result::TIMEOUT);
    let id = word_at(&out, 3);
    assert_eq!(id, 0x1000_0000 | (0x12 << 16));
    let rep = cmd(&mut drv, &mut plat, 4, &words(&[fd, id]), &[]);
    assert_eq!(rep.data, words(&[result::SUCCESS]));
    ioctl(&mut drv, &mut plat, fd, SYNCPT_INCR, &words(&[0x12]));
    assert_eq!(plat.signaled, vec![0x100]);
}

#[test]
fn register_twice_replaces_and_kill_unregisters() {
    let (mut drv, mut plat, fd) = setup();
    ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[1]));
    ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[1]));
    assert_eq!(plat.closed, vec![0x100, 0x101]);
    ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[63]));
    let mut kill = Vec::new();
    kill.extend_from_slice(&((1u64 << 1) | (1u64 << 63)).to_le_bytes());
    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_KILL, &kill);
    assert_eq!(r, result::SUCCESS);
    assert_eq!(plat.closed.len(), 6);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[64]));
    assert_eq!(r, result::BAD_VALUE);
}

#[test]
fn register_fails_when_the_kernel_refuses_an_event() {
    let (mut drv, mut plat, fd) = setup();
    plat.refuse_events = true;
    let (r, _) = ioctl(&mut drv, &mut plat, fd, EVENT_REGISTER, &words(&[1]));
    assert_eq!(r, result::INSUFFICIENT_MEMORY);
}

#[test]
fn get_config_is_not_available() {
    let (mut drv, mut plat, fd) = setup();
    let mut args = vec![0u8; 0x183];
    args[..2].copy_from_slice(b"nv");
    args[0x41..0x41 + 10].copy_from_slice(b"some_param");
    let (r, _) = ioctl(&mut drv, &mut plat, fd, GET_CONFIG, &args);
    assert_eq!(r, result::BAD_VALUE);
    assert_eq!(plat.logged("GET_CONFIG nv!some_param"), 1);
}

#[test]
fn syncpoints_are_shared_by_all_ctrl_fds() {
    let (mut drv, mut plat, a) = setup();
    let b = open_ok(&mut drv, &mut plat, "/dev/nvhost-ctrl");
    ioctl(&mut drv, &mut plat, b, EVENT_REGISTER, &words(&[0]));
    ioctl(
        &mut drv,
        &mut plat,
        b,
        EVENT_WAIT_ASYNC,
        &words(&[6, 1, 10, 0]),
    );
    ioctl(&mut drv, &mut plat, a, SYNCPT_INCR, &words(&[6]));
    assert_eq!(read(&mut drv, &mut plat, b, 6), 1);
    assert_eq!(
        plat.signaled,
        vec![0x100],
        "the event of the other fd is signalled"
    );
}
