//! The channel devices: syncpoints, the device address space, and the submit of a command stream.

mod common;

use common::*;
use kanso_nvdrv::iova::{IovaSpace, IOVA_BASE};
use kanso_nvdrv::result;
use kanso_nvdrv::service::NvDrv;

const GET_SYNCPOINT: u32 = 0xC008_0002;
const GET_WAITBASE: u32 = 0xC008_0003;
const SET_SUBMIT_TIMEOUT: u32 = 0x4004_0007;
const SET_CLK_RATE: u32 = 0x4008_0008;
const GET_CLK_RATE: u32 = 0xC008_0023;
const SET_NVMAP_FD: u32 = 0x4004_4801;
const SYNCPT_READ: u32 = 0xC008_0014;
const EVENT_REGISTER: u32 = 0xC004_001F;
const EVENT_WAIT_ASYNC: u32 = 0xC010_001E;

struct Env {
    drv: NvDrv,
    plat: FakePlat,
    nvmap: u32,
    ctrl: u32,
    nvdec: u32,
    vic: u32,
}

fn env() -> Env {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let nvmap = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    let ctrl = open_ok(&mut drv, &mut plat, "/dev/nvhost-ctrl");
    let nvdec = open_ok(&mut drv, &mut plat, "/dev/nvhost-nvdec");
    let vic = open_ok(&mut drv, &mut plat, "/dev/nvhost-vic");
    Env {
        drv,
        plat,
        nvmap,
        ctrl,
        nvdec,
        vic,
    }
}

impl Env {
    fn io(&mut self, fd: u32, code: u32, args: &[u8]) -> (u32, Vec<u8>) {
        ioctl(&mut self.drv, &mut self.plat, fd, code, args)
    }
    fn handle(&mut self, size: u32, addr: u64) -> u32 {
        nvmap_handle(&mut self.drv, &mut self.plat, self.nvmap, size, addr)
    }
    fn syncpoint(&mut self, fd: u32, param: u32) -> u32 {
        let (r, out) = self.io(fd, GET_SYNCPOINT, &words(&[param, 0]));
        assert_eq!(r, result::SUCCESS);
        word_at(&out, 1)
    }
    fn read(&mut self, id: u32) -> u32 {
        let ctrl = self.ctrl;
        word_at(&self.io(ctrl, SYNCPT_READ, &words(&[id, 0])).1, 1)
    }
    fn map(&mut self, fd: u32, kind_nr: u32, handles: &[u32]) -> (u32, Vec<u32>) {
        let mut args = words(&[handles.len() as u32, 0, 1]);
        for h in handles {
            args.extend(words(&[*h, 0]));
        }
        let (r, out) = self.io(fd, rw_code(kind_nr, args.len()), &args);
        (
            r,
            (0..handles.len())
                .map(|i| word_at(&out, 4 + i * 2))
                .collect(),
        )
    }
}

struct Submit {
    cmdbufs: Vec<(u32, u32, u32)>,
    relocs: Vec<(u32, u32, u32, u32, u32)>,
    incrs: Vec<(u32, u32)>,
    fences: usize,
}

impl Submit {
    fn bytes(&self) -> Vec<u8> {
        let mut a = words(&[
            self.cmdbufs.len() as u32,
            self.relocs.len() as u32,
            self.incrs.len() as u32,
            self.fences as u32,
        ]);
        for c in &self.cmdbufs {
            a.extend(words(&[c.0, c.1, c.2]));
        }
        for r in &self.relocs {
            a.extend(words(&[r.0, r.1, r.2, r.3]));
        }
        for r in &self.relocs {
            a.extend(words(&[r.4]));
        }
        for i in &self.incrs {
            a.extend(words(&[i.0, i.1, 0xFFFF_FFFF, 0, 0]));
        }
        a.extend(vec![0u8; self.fences * 4]);
        a
    }
    fn run(&self, e: &mut Env, fd: u32, nr: u32) -> (u32, Vec<u32>) {
        let args = self.bytes();
        let (r, out) = e.io(fd, rw_code(nr, args.len()), &args);
        let start = args.len() / 4 - self.fences;
        (
            r,
            (0..self.fences).map(|i| word_at(&out, start + i)).collect(),
        )
    }
}

fn simple(handle: u32, words_count: u32, incrs: Vec<(u32, u32)>) -> Submit {
    let fences = incrs.len();
    Submit {
        cmdbufs: vec![(handle, 0, words_count)],
        relocs: vec![],
        incrs,
        fences,
    }
}

#[test]
fn iova_space_maps_page_aligned_ranges_above_the_base() {
    let mut s = IovaSpace::new();
    let a = s.map(0x80_0000_0000, 0x1800).unwrap();
    let b = s.map(0x90_0000_0000, 0x100).unwrap();
    assert_eq!((a, b), (IOVA_BASE, IOVA_BASE + 0x2000));
    assert_eq!(s.translate(a + 0x10, 0x10), Some(0x80_0000_0010));
    assert_eq!(
        s.translate(a + 0x17F0, 0x20),
        None,
        "past the end of the range"
    );
    assert_eq!(s.translate(b + 0xF0, 0x10), Some(0x90_0000_00F0));
    assert!(s.unmap(a));
    assert_eq!(
        s.map(0xA0_0000_0000, 0x2000),
        Some(IOVA_BASE),
        "the hole is used again"
    );
    assert_eq!(s.map(0, 0), None);
    assert_eq!(s.map(0, 0x1_0000_0000), None, "bigger than the space");
}

#[test]
fn get_syncpoint_allocates_one_id_per_device_and_parameter() {
    let mut e = env();
    let (nvdec, vic) = (e.nvdec, e.vic);
    let a = e.syncpoint(nvdec, 0);
    assert_ne!(a, 0);
    assert_eq!(e.syncpoint(nvdec, 0), a);
    let nvdec2 = open_ok(&mut e.drv, &mut e.plat, "/dev/nvhost-nvdec");
    assert_eq!(e.syncpoint(nvdec2, 0), a, "the same device");
    let b = e.syncpoint(vic, 0);
    let c = e.syncpoint(nvdec, 1);
    assert!(a != b && b != c && a != c);
    let (r, _) = e.io(nvdec, GET_SYNCPOINT, &words(&[16, 0]));
    assert_eq!(r, result::BAD_VALUE);
    let (r, out) = e.io(nvdec, GET_WAITBASE, &words(&[0, 9]));
    assert_eq!((r, word_at(&out, 1)), (result::SUCCESS, 0));
}

#[test]
fn map_buffer_gives_a_stable_32_bit_device_address() {
    let mut e = env();
    let nvdec = e.nvdec;
    let h1 = e.handle(0x3000, GAME_AT);
    let h2 = e.handle(0x1000, GAME_AT + 0x4000);
    let (r, iovas) = e.map(nvdec, 0x09, &[h1, h2]);
    assert_eq!(r, result::SUCCESS);
    assert!(iovas[0] as u64 >= IOVA_BASE && iovas[0] % 0x1000 == 0);
    assert!(iovas[1] >= iovas[0] + 0x3000, "no overlap");
    let (_, again) = e.map(e.vic, 0x25, &[h2, h1]);
    assert_eq!(
        again,
        vec![iovas[1], iovas[0]],
        "the same address on every channel"
    );
    let (r, _) = e.map(nvdec, 0x0A, &[h1]);
    assert_eq!(r, result::SUCCESS);
    let (r, _) = e.map(nvdec, 0x26, &[h1]);
    assert_eq!(r, result::SUCCESS);
    assert_eq!(e.drv.iova_space().len(), 2, "unmap keeps the address");
    let (r, _) = e.map(nvdec, 0x09, &[99]);
    assert_eq!(r, result::BAD_VALUE);
    // Freeing the handle releases the address.
    let nvmap = e.nvmap;
    e.io(nvmap, NVMAP_FREE, &words(&[h1, 0, 0, 0, 0, 0]));
    assert_eq!(e.drv.iova_space().len(), 1);
}

#[test]
fn map_buffer_refuses_a_count_bigger_than_the_struct() {
    let mut e = env();
    let nvdec = e.nvdec;
    let args = words(&[5, 0, 1, 1, 0]);
    let (r, _) = e.io(nvdec, rw_code(0x09, args.len()), &args);
    assert_eq!(r, result::INVALID_SIZE);
}

#[test]
fn submit_runs_the_stream_increments_and_answers_the_fences() {
    let mut e = env();
    let nvdec = e.nvdec;
    let sp = e.syncpoint(nvdec, 0);
    let h = e.handle(0x1000, GAME_AT);
    // SETCLASS NVDEC, then THI INCR_SYNCPT (cond 1 = op done) twice.
    e.plat
        .put_words(GAME_AT, &[0xF0 << 6, 0x2000_0002, 0x100 | sp, 0x100 | sp]);
    let (r, fences) = simple(h, 4, vec![(sp, 2)]).run(&mut e, nvdec, 0x01);
    assert_eq!(r, result::SUCCESS);
    assert_eq!(fences, vec![2]);
    assert_eq!(e.read(sp), 2);
    let (r, fences) = simple(h, 4, vec![(sp, 2)]).run(&mut e, nvdec, 0x24);
    assert_eq!((r, fences), (result::SUCCESS, vec![4]));
    assert_eq!(e.read(sp), 4);
    assert!(e.plat.logs.is_empty(), "{:?}", e.plat.logs);
}

#[test]
fn submit_catches_up_increments_that_the_stream_did_not_do() {
    let mut e = env();
    let vic = e.vic;
    let sp = e.syncpoint(vic, 0);
    let h = e.handle(0x1000, GAME_AT);
    e.plat.put_words(GAME_AT, &[0x5D << 6]);
    let (r, fences) = simple(h, 1, vec![(sp, 3)]).run(&mut e, vic, 0x01);
    assert_eq!((r, fences), (result::SUCCESS, vec![3]));
    assert_eq!(e.read(sp), 3);
    assert_eq!(e.plat.logged("moved up to its fence 3"), 1);
}

#[test]
fn submit_signals_an_event_that_waits_for_its_fence() {
    let mut e = env();
    let (ctrl, nvdec) = (e.ctrl, e.nvdec);
    let sp = e.syncpoint(nvdec, 0);
    e.io(ctrl, EVENT_REGISTER, &words(&[4]));
    let (r, _) = e.io(ctrl, EVENT_WAIT_ASYNC, &words(&[sp, 1, 1000, 4]));
    assert_eq!(r, result::TIMEOUT);
    let h = e.handle(0x1000, GAME_AT);
    e.plat
        .put_words(GAME_AT, &[0xF0 << 6, 0x2000_0001, 0x100 | sp]);
    simple(h, 3, vec![(sp, 1)]).run(&mut e, nvdec, 0x01);
    assert_eq!(e.plat.signaled, vec![0x100]);
}

#[test]
fn submit_applies_the_relocations() {
    let mut e = env();
    let nvdec = e.nvdec;
    let cmd = e.handle(0x1000, GAME_AT);
    let target = e.handle(0x2000, GAME_AT + 0x8000);
    e.plat
        .put_words(GAME_AT, &[0xF0 << 6, 0x1010_0002, 0x20, 0xDEAD_BEEF]);
    let s = Submit {
        cmdbufs: vec![(cmd, 0, 4)],
        relocs: vec![(cmd, 12, target, 0x100, 8)],
        incrs: vec![],
        fences: 0,
    };
    let (r, _) = s.run(&mut e, nvdec, 0x01);
    assert_eq!(r, result::SUCCESS);
    let iova = e.drv.nvmap().get(target).unwrap().iova.unwrap();
    assert_eq!(e.plat.word(GAME_AT + 12), ((iova + 0x100) >> 8) as u32);
}

#[test]
fn a_relocation_to_a_bad_handle_is_logged_and_left_alone() {
    let mut e = env();
    let nvdec = e.nvdec;
    let cmd = e.handle(0x1000, GAME_AT);
    e.plat
        .put_words(GAME_AT, &[0xF0 << 6, 0x1010_0002, 0x20, 0xDEAD_BEEF]);
    let s = Submit {
        cmdbufs: vec![(cmd, 0, 4)],
        relocs: vec![(cmd, 12, 77, 0, 8)],
        incrs: vec![],
        fences: 0,
    };
    let (r, _) = s.run(&mut e, nvdec, 0x01);
    assert_eq!(r, result::SUCCESS);
    assert_eq!(e.plat.word(GAME_AT + 12), 0xDEAD_BEEF);
    assert_eq!(e.plat.logged("not applied"), 1);
}

#[test]
fn submit_with_trace_logs_and_dumps_the_words() {
    let mut e = env();
    e.plat.trace = true;
    let nvdec = e.nvdec;
    let sp = e.syncpoint(nvdec, 0);
    let h = e.handle(0x1000, GAME_AT);
    let stream = [0xF0 << 6, 0x2000_0001, 0x100 | sp];
    e.plat.put_words(GAME_AT, &stream);
    let s = Submit {
        cmdbufs: vec![(h, 0, 3), (h, 4, 2)],
        relocs: vec![],
        incrs: vec![(sp, 1)],
        fences: 1,
    };
    s.run(&mut e, nvdec, 0x01);
    assert_eq!(e.plat.dumps.len(), 1);
    assert_eq!(e.plat.dumps[0].0, "submit_0001_nvdec.bin");
    let mut expect = words(&stream);
    expect.extend(words(&stream[1..]));
    assert_eq!(e.plat.dumps[0].1, expect);
    assert_eq!(e.plat.logged("submit 0001 nvdec: 2 cmdbufs, 5 words"), 1);
}

#[test]
fn bad_submits_are_refused_before_anything_runs() {
    let mut e = env();
    let nvdec = e.nvdec;
    let sp = e.syncpoint(nvdec, 0);
    let h = e.handle(0x1000, GAME_AT);
    e.plat
        .put_words(GAME_AT, &[0xF0 << 6, 0x2000_0001, 0x100 | sp]);
    let (r, _) = simple(99, 3, vec![(sp, 1)]).run(&mut e, nvdec, 0x01);
    assert_eq!(r, result::BAD_VALUE, "unknown handle");
    let s = Submit {
        cmdbufs: vec![(h, 0xFF8, 3)],
        relocs: vec![],
        incrs: vec![(sp, 1)],
        fences: 1,
    };
    assert_eq!(
        s.run(&mut e, nvdec, 0x01).0,
        result::BAD_VALUE,
        "past the end of the handle"
    );
    let (r, _) = simple(h, 3, vec![(500, 1)]).run(&mut e, nvdec, 0x01);
    assert_eq!(r, result::BAD_VALUE, "syncpoint out of range");
    assert_eq!(e.read(sp), 0);
    // A header that announces more than the struct holds.
    let args = words(&[4, 0, 0, 0, h, 0, 3]);
    let (r, _) = e.io(nvdec, rw_code(0x01, args.len()), &args);
    assert_eq!(r, result::INVALID_SIZE);
    let args = words(&[0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF, 0xFFFF_FFFF]);
    let (r, _) = e.io(nvdec, rw_code(0x01, args.len()), &args);
    assert_eq!(r, result::INVALID_SIZE);
}

#[test]
fn nvjpg_has_no_engine_and_logs_its_methods_once() {
    let mut e = env();
    let nvjpg = open_ok(&mut e.drv, &mut e.plat, "/dev/nvhost-nvjpg");
    let h = e.handle(0x1000, GAME_AT);
    e.plat.put_words(
        GAME_AT,
        &[0xC0 << 6, 0x1010_0002, 0x20, 0x1, 0x1010_0002, 0x20, 0x1],
    );
    let (r, _) = simple(h, 7, vec![]).run(&mut e, nvjpg, 0x01);
    assert_eq!(r, result::SUCCESS);
    assert_eq!(
        e.plat.logged("class 0xc0 (no engine)"),
        2,
        "methods 0x10 and 0x11, once each"
    );
}

#[test]
fn an_unreached_wait_inside_the_stream_is_logged_and_the_stream_goes_on() {
    let mut e = env();
    let nvdec = e.nvdec;
    let sp = e.syncpoint(nvdec, 0);
    let h = e.handle(0x1000, GAME_AT);
    // Host class: wait for sp >= 5, then THI increment.
    e.plat.put_words(
        GAME_AT,
        &[
            1 << 6,
            0x304E_0005,
            5,
            sp,
            0xF0 << 6,
            0x2000_0001,
            0x100 | sp,
        ],
    );
    simple(h, 7, vec![(sp, 1)]).run(&mut e, nvdec, 0x01);
    assert_eq!(e.read(sp), 1);
    assert_eq!(e.plat.logged("stream waits for syncpoint"), 1);
}

#[test]
fn the_small_channel_ioctls() {
    let mut e = env();
    let (nvdec, nvmap) = (e.nvdec, e.nvmap);
    assert_eq!(
        e.io(nvdec, SET_NVMAP_FD, &words(&[nvmap])).0,
        result::SUCCESS
    );
    assert_eq!(
        e.io(nvdec, SET_SUBMIT_TIMEOUT, &words(&[100])).0,
        result::SUCCESS
    );
    let (r, out) = e.io(nvdec, GET_CLK_RATE, &words(&[0, 2]));
    assert_eq!(r, result::SUCCESS);
    assert_ne!(word_at(&out, 0), 0);
    assert_eq!(
        e.io(nvdec, SET_CLK_RATE, &words(&[1234, 2])).0,
        result::SUCCESS
    );
    assert_eq!(
        word_at(&e.io(nvdec, GET_CLK_RATE, &words(&[0, 2])).1, 0),
        1234
    );
    assert_eq!(e.io(nvdec, 0x4004_4803, &words(&[5000])).0, result::SUCCESS);
    assert_eq!(
        e.io(nvdec, 0xC010_4809, &[0; 16]).0,
        result::NOT_IMPLEMENTED
    );
}
