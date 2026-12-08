//! Tests for `kanso_svc::events`: events that the loader makes instead of the kernel (the Switch 2 process of
//! Kanso may not call `svcCreateEvent`).

use kanso_svc::events::{
    wait_slice_ns, wait_step, End, EventTable, WaitStep, MAX_EVENTS, RESULT_INVALID_HANDLE, RESULT_INVALID_STATE,
    RESULT_OUT_OF_RESOURCE,
};

const W: u32 = 0x4000_0100;
const R: u32 = 0x4000_0101;

fn table_with_event() -> Box<EventTable> {
    let mut t = Box::new(EventTable::new());
    assert_eq!(t.create(W, R), 0);
    t
}

#[test]
fn a_new_event_is_not_signalled_and_has_two_ends() {
    let t = table_with_event();
    assert_eq!(t.end_of(W), Some(End::Writable));
    assert_eq!(t.end_of(R), Some(End::Readable));
    assert_eq!(t.readable_signalled(R), Some(false));
    // A wait waits on the readable end only.
    assert_eq!(t.readable_signalled(W), None);
    assert_eq!(t.live_events(), 1);
}

#[test]
fn signal_takes_the_writable_end_and_stays_until_cleared() {
    let mut t = table_with_event();
    assert_eq!(t.signal(R), RESULT_INVALID_HANDLE);
    assert_eq!(t.signal(W), 0);
    assert_eq!(t.readable_signalled(R), Some(true));
    // Nothing clears it on its own: two looks see it signalled.
    assert_eq!(t.readable_signalled(R), Some(true));
    assert_eq!(t.clear(W), 0);
    assert_eq!(t.readable_signalled(R), Some(false));
    assert_eq!(t.signal(W), 0);
    assert_eq!(t.clear(R), 0);
    assert_eq!(t.readable_signalled(R), Some(false));
}

#[test]
fn reset_signal_fails_on_an_event_that_is_not_signalled() {
    let mut t = table_with_event();
    assert_eq!(t.reset_signal(R), RESULT_INVALID_STATE);
    assert_eq!(t.signal(W), 0);
    assert_eq!(t.reset_signal(W), RESULT_INVALID_HANDLE);
    assert_eq!(t.reset_signal(R), 0);
    assert_eq!(t.readable_signalled(R), Some(false));
}

#[test]
fn a_copy_is_its_own_handle_and_the_event_goes_with_the_last_handle() {
    let mut t = table_with_event();
    let copy = 0x4000_0200;
    assert_eq!(t.duplicate(R, copy), 0);
    assert_eq!(t.end_of(copy), Some(End::Readable));
    assert_eq!(t.signal(W), 0);
    assert_eq!(t.readable_signalled(copy), Some(true));
    // The receiver closes its copy: the event and the other handles stay.
    assert!(t.close(copy));
    assert!(!t.close(copy));
    assert_eq!(t.readable_signalled(R), Some(true));
    assert!(t.close(W));
    assert_eq!(t.live_events(), 1);
    assert!(t.close(R));
    assert_eq!(t.live_events(), 0);
    assert!(!t.is_event(R));
}

#[test]
fn create_refuses_bad_values_and_a_full_table() {
    let mut t = table_with_event();
    assert_eq!(t.create(0, 5), RESULT_INVALID_HANDLE);
    assert_eq!(t.create(7, 7), RESULT_INVALID_HANDLE);
    assert_eq!(t.create(W, 9), RESULT_INVALID_HANDLE);
    assert_eq!(t.duplicate(0x1234, 0x99), RESULT_INVALID_HANDLE);
    let mut t = Box::new(EventTable::new());
    for i in 0..MAX_EVENTS as u32 {
        assert_eq!(t.create(0x4100_0000 + 2 * i, 0x4100_0001 + 2 * i), 0);
    }
    assert_eq!(t.create(0x4200_0000, 0x4200_0001), RESULT_OUT_OF_RESOURCE);
    // A closed event makes room again.
    assert!(t.close(0x4100_0000));
    assert!(t.close(0x4100_0001));
    assert_eq!(t.create(0x4200_0000, 0x4200_0001), 0);
}

#[test]
fn a_wait_ends_at_the_first_signalled_readable_event_of_the_list() {
    let mut t = table_with_event();
    assert_eq!(t.create(0x4000_0300, 0x4000_0301), 0);
    // Kernel handles and a writable end in the list are never signalled for the table.
    let list = [0x1234, W, R, 0x4000_0301];
    assert_eq!(wait_step(&t, &list), WaitStep::Again);
    assert_eq!(t.signal(0x4000_0300), 0);
    assert_eq!(wait_step(&t, &list), WaitStep::Signalled(3));
    assert_eq!(t.signal(W), 0);
    assert_eq!(wait_step(&t, &list), WaitStep::Signalled(2));
}

#[test]
fn a_slice_of_a_wait_is_short_and_not_longer_than_the_wait() {
    assert_eq!(wait_slice_ns(u64::MAX), 250_000);
    assert_eq!(wait_slice_ns(1_000), 1_000);
    assert_eq!(wait_slice_ns(0), 0);
}
