//! The place and the size of the difference between two copies of the same bytes.

use kanso_vk::byte_diff::{byte_difference, ByteDifference};

#[test]
fn equal_ranges_have_no_difference() {
    assert_eq!(byte_difference(&[1, 2, 3], &[1, 2, 3]), ByteDifference { count: 0, first: 0, last: 0 });
    assert_eq!(byte_difference(&[], &[]), ByteDifference { count: 0, first: 0, last: 0 });
}

#[test]
fn one_block_that_was_overwritten_gives_its_first_and_last_byte() {
    let game = [7u8; 16];
    let mut gpu = game;
    gpu[4..8].copy_from_slice(&[0, 1, 2, 3]);
    assert_eq!(byte_difference(&game, &gpu), ByteDifference { count: 4, first: 4, last: 7 });
}

#[test]
fn two_places_are_counted_and_span_from_the_first_to_the_last() {
    let game = [0u8; 10];
    let mut gpu = game;
    gpu[1] = 9;
    gpu[8] = 9;
    assert_eq!(byte_difference(&game, &gpu), ByteDifference { count: 2, first: 1, last: 8 });
}

#[test]
fn only_the_length_of_the_shorter_range_is_compared() {
    assert_eq!(byte_difference(&[1, 2], &[1, 3, 4, 5]), ByteDifference { count: 1, first: 1, last: 1 });
}
