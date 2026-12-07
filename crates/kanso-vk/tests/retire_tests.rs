//! Tests for `kanso_vk::retire`: when an object the game gave up can be destroyed.

use kanso_vk::retire::RetireList;

type List = RetireList<u64, 4>;
const BOTH: u8 = List::all_slots(2);

#[test]
fn the_mask_has_one_bit_per_frame_slot() {
    assert_eq!(List::all_slots(2), 0b11);
    assert_eq!(List::all_slots(3), 0b111);
    assert_eq!(List::all_slots(8), 0xff);
    assert_eq!(List::all_slots(0), 0);
}

#[test]
fn an_object_is_free_when_each_slot_has_completed_after_the_release() {
    let mut list = List::new();
    assert!(list.retire(7, BOTH));
    assert_eq!(list.pop_free(), None);
    // The slot that was submitted before the release completes: the slot that records now can still use it.
    list.slot_done(1);
    assert_eq!(list.pop_free(), None);
    list.slot_done(0);
    assert_eq!(list.pop_free(), Some(7));
    assert_eq!(list.pop_free(), None);
    assert!(list.is_empty());
}

#[test]
fn a_slot_that_completes_two_times_does_not_stand_for_the_other_slot() {
    let mut list = List::new();
    assert!(list.retire(7, BOTH));
    list.slot_done(0);
    list.slot_done(0);
    assert_eq!(list.pop_free(), None);
    assert_eq!(list.len(), 1);
}

#[test]
fn an_object_released_later_waits_for_its_own_completions() {
    let mut list = List::new();
    assert!(list.retire(1, BOTH));
    list.slot_done(0);
    assert!(list.retire(2, BOTH));
    list.slot_done(1);
    assert_eq!(list.pop_free(), Some(1));
    assert_eq!(list.pop_free(), None);
    list.slot_done(0);
    assert_eq!(list.pop_free(), Some(2));
}

#[test]
fn an_idle_gpu_frees_every_object() {
    let mut list = List::new();
    assert!(list.retire(1, BOTH));
    assert!(list.retire(2, BOTH));
    list.all_done();
    let mut freed = [list.pop_free(), list.pop_free()];
    freed.sort();
    assert_eq!(freed, [Some(1), Some(2)]);
    assert_eq!(list.pop_free(), None);
}

#[test]
fn a_full_list_refuses_and_takes_objects_again_after_a_pop() {
    let mut list = List::new();
    for handle in 0..4 {
        assert!(list.retire(handle, BOTH));
    }
    assert!(!list.retire(99, BOTH));
    assert_eq!(list.len(), 4);
    list.all_done();
    assert!(list.pop_free().is_some());
    assert!(list.retire(99, BOTH));
    assert_eq!(list.len(), 4);
}

#[test]
fn an_object_that_no_slot_uses_is_free_at_once() {
    let mut list = List::new();
    assert!(list.retire(5, 0));
    assert_eq!(list.pop_free(), Some(5));
}
