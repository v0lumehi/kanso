//! `/dev/nvmap`: create, alloc, param, ids, free with references, and bad input.

mod common;

use common::*;
use kanso_nvdrv::result;
use kanso_nvdrv::service::NvDrv;

fn setup() -> (NvDrv, FakePlat, u32) {
    let (mut drv, mut plat) = (NvDrv::new(), FakePlat::new());
    let fd = open_ok(&mut drv, &mut plat, "/dev/nvmap");
    (drv, plat, fd)
}

fn alloc_args(handle: u32, align: u32, kind: u8, addr: u64) -> Vec<u8> {
    let mut a = words(&[handle, 0, 0, align]);
    a.extend_from_slice(&[kind, 0, 0, 0, 0, 0, 0, 0]);
    a.extend_from_slice(&addr.to_le_bytes());
    a
}

#[test]
fn create_rounds_the_size_up_to_a_page() {
    let (mut drv, mut plat, fd) = setup();
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_CREATE, &words(&[0x1234, 0]));
    assert_eq!(r, result::SUCCESS);
    let h = word_at(&out, 1);
    assert_eq!(h, 1);
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_PARAM, &words(&[h, 1, 0]));
    assert_eq!((r, word_at(&out, 2)), (result::SUCCESS, 0x2000));
}

#[test]
fn create_of_size_zero_is_refused() {
    let (mut drv, mut plat, fd) = setup();
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_CREATE, &words(&[0, 0]));
    assert_eq!(r, result::BAD_VALUE);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_CREATE, &words(&[0xFFFF_FFFF, 0]));
    assert_eq!(r, result::BAD_VALUE, "size overflows when rounded up");
}

#[test]
fn alloc_keeps_the_memory_of_the_game() {
    let (mut drv, mut plat, fd) = setup();
    let (_, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_CREATE, &words(&[0x3000, 0]));
    let h = word_at(&out, 1);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_ALLOC, &alloc_args(h, 0x100, 7, GAME_AT));
    assert_eq!(r, result::SUCCESS);
    let m = *drv.nvmap().get(h).unwrap();
    assert_eq!((m.addr, m.size, m.align, m.kind, m.allocated), (GAME_AT, 0x3000, 0x1000, 7, true));
    assert!(plat.allocs.is_empty());
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_PARAM, &words(&[h, 2, 0]));
    assert_eq!((r, word_at(&out, 2)), (result::SUCCESS, 0x1000));
    let (_, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_PARAM, &words(&[h, 5, 0]));
    assert_eq!(word_at(&out, 2), 7);
    let (_, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_PARAM, &words(&[h, 4, 0]));
    assert_eq!(word_at(&out, 2), 0x4000_0000);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_PARAM, &words(&[h, 3, 0]));
    assert_eq!(r, result::BAD_VALUE, "base is not answered (Ryujinx)");
}

#[test]
fn alloc_at_address_zero_takes_memory_of_the_platform_and_free_gives_it_back() {
    let (mut drv, mut plat, fd) = setup();
    let (_, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_CREATE, &words(&[0x2000, 0]));
    let h = word_at(&out, 1);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_ALLOC, &alloc_args(h, 0x4000, 0, 0));
    assert_eq!(r, result::SUCCESS);
    assert_eq!(plat.allocs.len(), 1);
    let (addr, size) = plat.allocs[0];
    assert_eq!((addr % 0x4000, size), (0, 0x2000));
    assert_eq!(drv.nvmap().get(h).unwrap().addr, addr);
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_FREE, &words(&[h, 0, 0, 0, 0, 0]));
    assert_eq!(r, result::SUCCESS);
    assert_eq!(plat.freed, vec![(addr, 0x2000)]);
    assert_eq!((word_at(&out, 2), word_at(&out, 3), word_at(&out, 4), word_at(&out, 5)), (0, 0, 0x2000, 0));
    assert!(drv.nvmap().is_empty());
}

#[test]
fn alloc_without_memory_answers_insufficient_memory() {
    let (mut drv, mut plat, fd) = setup();
    let (_, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_CREATE, &words(&[64 << 20, 0]));
    let h = word_at(&out, 1);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_ALLOC, &alloc_args(h, 0x1000, 0, 0));
    assert_eq!(r, result::INSUFFICIENT_MEMORY);
    assert!(!drv.nvmap().get(h).unwrap().allocated);
}

#[test]
fn alloc_refuses_bad_alignments_and_handles() {
    let (mut drv, mut plat, fd) = setup();
    let (_, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_CREATE, &words(&[0x1000, 0]));
    let h = word_at(&out, 1);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_ALLOC, &alloc_args(h, 0x3000, 0, GAME_AT));
    assert_eq!(r, result::BAD_VALUE);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_ALLOC, &alloc_args(h + 5, 0x1000, 0, GAME_AT));
    assert_eq!(r, result::BAD_VALUE);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_ALLOC, &alloc_args(0, 0x1000, 0, GAME_AT));
    assert_eq!(r, result::BAD_VALUE);
}

#[test]
fn second_alloc_changes_nothing() {
    let (mut drv, mut plat, fd) = setup();
    let h = nvmap_handle(&mut drv, &mut plat, fd, 0x1000, GAME_AT);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_ALLOC, &alloc_args(h, 0x1000, 0, GAME_AT + 0x8000));
    assert_eq!(r, result::SUCCESS);
    assert_eq!(drv.nvmap().get(h).unwrap().addr, GAME_AT);
}

#[test]
fn get_id_and_from_id_share_the_handle_and_count_references() {
    let (mut drv, mut plat, fd) = setup();
    let h = nvmap_handle(&mut drv, &mut plat, fd, 0x1000, GAME_AT);
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_GET_ID, &words(&[0, h]));
    assert_eq!(r, result::SUCCESS);
    let id = word_at(&out, 0);
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_FROM_ID, &words(&[id, 0]));
    assert_eq!((r, word_at(&out, 1)), (result::SUCCESS, h));

    // Two references: the first free keeps the handle.
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_FREE, &words(&[h, 0, 0, 0, 0, 0]));
    assert_eq!(r, result::SUCCESS);
    assert_eq!((word_at(&out, 2), word_at(&out, 4), word_at(&out, 5)), (0, 0x1000, 1));
    assert!(drv.nvmap().get(h).is_some());
    // The second gives the address of the game back.
    let (_, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_FREE, &words(&[h, 0, 0, 0, 0, 0]));
    let addr = u64::from(word_at(&out, 2)) | (u64::from(word_at(&out, 3)) << 32);
    assert_eq!((addr, word_at(&out, 5)), (GAME_AT, 0));
    assert!(drv.nvmap().get(h).is_none());
    assert!(plat.freed.is_empty(), "the memory of the game is not the platform's");

    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_FREE, &words(&[h, 0, 0, 0, 0, 0]));
    assert_eq!(r, result::BAD_VALUE);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_GET_ID, &words(&[0, h]));
    assert_eq!(r, result::BAD_VALUE);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, NVMAP_FROM_ID, &words(&[h, 0]));
    assert_eq!(r, result::BAD_VALUE);
}

#[test]
fn freed_handles_are_reused() {
    let (mut drv, mut plat, fd) = setup();
    let a = nvmap_handle(&mut drv, &mut plat, fd, 0x1000, GAME_AT);
    let b = nvmap_handle(&mut drv, &mut plat, fd, 0x1000, GAME_AT + 0x1000);
    ioctl(&mut drv, &mut plat, fd, NVMAP_FREE, &words(&[a, 0, 0, 0, 0, 0]));
    let c = nvmap_handle(&mut drv, &mut plat, fd, 0x1000, GAME_AT + 0x2000);
    assert_eq!(c, a);
    assert_ne!(b, c);
}

#[test]
fn the_ioctls_that_nvmap_does_not_support() {
    let (mut drv, mut plat, fd) = setup();
    for nr in [0x02u32, 0x06, 0x07, 0x08, 0x0A, 0x0C, 0x0D, 0x0F, 0x10, 0x11] {
        let (r, _) = ioctl(&mut drv, &mut plat, fd, 0xC008_0100 | nr, &[0; 8]);
        assert_eq!(r, result::NOT_SUPPORTED, "nr {nr:#x}");
    }
    let (r, _) = ioctl(&mut drv, &mut plat, fd, 0x4010_0112, &[0; 16]);
    assert_eq!(r, result::NOT_IMPLEMENTED);
}

#[test]
fn structs_shorter_than_the_layout_are_refused() {
    let (mut drv, mut plat, fd) = setup();
    // CREATE with a 4-byte struct: no room for the handle.
    let (r, _) = ioctl(&mut drv, &mut plat, fd, 0xC004_0101, &words(&[0x1000]));
    assert_eq!(r, result::INVALID_SIZE);
    assert!(drv.nvmap().is_empty());
    let h = nvmap_handle(&mut drv, &mut plat, fd, 0x1000, GAME_AT);
    let (r, _) = ioctl(&mut drv, &mut plat, fd, 0xC010_0105, &words(&[h, 0, 0, 0]));
    assert_eq!(r, result::INVALID_SIZE, "FREE needs 0x18 bytes");
    let (r, _) = ioctl(&mut drv, &mut plat, fd, 0xC008_0109, &words(&[h, 1]));
    assert_eq!(r, result::INVALID_SIZE, "PARAM needs 0xC bytes");
    let (r, _) = ioctl(&mut drv, &mut plat, fd, 0xC010_0104, &words(&[h, 0, 0, 0]));
    assert_eq!(r, result::INVALID_SIZE, "ALLOC needs 0x20 bytes");
}

#[test]
fn register_external_handles_get_id_from_id_free_and_release_refcount() {
    let (mut drv, mut plat, fd) = setup();
    assert_eq!(drv.register_external_mem(0, 0x1000, 0x1000, 0), None);
    assert_eq!(drv.register_external_mem(GAME_AT, 0, 0x1000, 0), None);
    assert_eq!(drv.register_external_mem(GAME_AT, 0x1000, 0x3000, 0), None);

    let h = drv.register_external_mem(GAME_AT, 0x1500, 0x1000, 0xfe).unwrap();
    assert_eq!(drv.register_external_mem(GAME_AT, 0x2000, 0x1000, 0xfe), Some(h));

    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_GET_ID, &words(&[0, h]));
    assert_eq!(r, result::SUCCESS);
    let id = word_at(&out, 0);
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_FROM_ID, &words(&[id, 0]));
    assert_eq!((r, word_at(&out, 1)), (result::SUCCESS, h));

    // Game FREE drops the FROM_ID ref while NVN external refs keep it alive.
    let (r, out) = ioctl(&mut drv, &mut plat, fd, NVMAP_FREE, &words(&[h, 0, 0, 0, 0, 0]));
    assert_eq!((r, word_at(&out, 5)), (result::SUCCESS, 1));
    assert!(drv.nvmap().get(h).is_some());

    // Two external releases: first leaves refs=1, second removes slot.
    drv.release_external_mem(h);
    assert!(drv.nvmap().get(h).is_some());
    drv.release_external_mem(h);
    assert!(drv.nvmap().get(h).is_none());
    assert!(plat.freed.is_empty());
}
