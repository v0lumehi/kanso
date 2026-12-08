//! The host1x command stream parser, with a sink that records what it gets.

use std::collections::HashMap;

use kanso_nvdrv::host1x::{Parser, StreamSink, Unknown};

#[derive(Default)]
struct Rec {
    writes: Vec<(u32, u32, u32)>,
    unknown: Vec<Unknown>,
    memory: HashMap<u64, Vec<u32>>,
}

impl StreamSink for Rec {
    fn write(&mut self, class: u32, method: u32, value: u32) {
        self.writes.push((class, method, value));
    }
    fn fetch(&mut self, iova: u64, count: usize) -> Option<Vec<u32>> {
        let w = self.memory.get(&iova)?;
        (w.len() >= count).then(|| w[..count].to_vec())
    }
    fn unknown(&mut self, what: Unknown, _word: u32) {
        self.unknown.push(what);
    }
}

fn setclass(class: u32, offset: u32, mask: u32) -> u32 {
    (offset << 16) | (class << 6) | mask
}
fn incr(offset: u32, count: u32) -> u32 {
    (1 << 28) | (offset << 16) | count
}
fn nonincr(offset: u32, count: u32) -> u32 {
    (2 << 28) | (offset << 16) | count
}
fn mask(offset: u32, mask: u32) -> u32 {
    (3 << 28) | (offset << 16) | mask
}
fn imm(offset: u32, value: u32) -> u32 {
    (4 << 28) | (offset << 16) | value
}
fn gather(offset: u32, insert: bool, incr: bool, count: u32) -> u32 {
    (6 << 28) | (offset << 16) | (u32::from(insert) << 15) | (u32::from(incr) << 14) | count
}

fn run(words: &[u32], rec: &mut Rec) -> Parser {
    let mut p = Parser::new(0xF0);
    p.run(words, rec);
    p
}

#[test]
fn falcon_method_pair_as_the_sdk_pushes_it() {
    let mut rec = Rec::default();
    // NvRmStreamPushSetClass(0xF0), NvRmStreamPushFalconMethod (INCR 0x10, 2), NvRmStreamPushIncr (NONINCR 0, 1).
    let p = run(
        &[
            setclass(0xF0, 0, 0),
            0x1010_0002,
            0x100,
            0xABCD,
            0x2000_0001,
            (1 << 8) | 0x13,
        ],
        &mut rec,
    );
    assert_eq!(
        rec.writes,
        vec![
            (0xF0, 0x10, 0x100),
            (0xF0, 0x11, 0xABCD),
            (0xF0, 0x00, 0x113)
        ]
    );
    assert!(rec.unknown.is_empty());
    assert_eq!(p.class(), 0xF0);
}

#[test]
fn setclass_with_a_mask_writes_the_set_bits() {
    let mut rec = Rec::default();
    run(
        &[setclass(0x5D, 0x20, 0b101), 1, 2, imm(3, 0xBEEF)],
        &mut rec,
    );
    assert_eq!(
        rec.writes,
        vec![(0x5D, 0x20, 1), (0x5D, 0x22, 2), (0x5D, 3, 0xBEEF)]
    );
}

#[test]
fn incr_nonincr_and_mask() {
    let mut rec = Rec::default();
    run(
        &[
            incr(0x40, 3),
            1,
            2,
            3,
            nonincr(0x50, 2),
            4,
            5,
            mask(0x60, 0b1001_0000_0000_0001),
            6,
            7,
            8,
        ],
        &mut rec,
    );
    let methods: Vec<u32> = rec.writes.iter().map(|w| w.1).collect();
    assert_eq!(
        methods,
        vec![0x40, 0x41, 0x42, 0x50, 0x50, 0x60, 0x6C, 0x6F]
    );
    let values: Vec<u32> = rec.writes.iter().map(|w| w.2).collect();
    assert_eq!(values, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(rec.unknown.is_empty());
}

#[test]
fn a_buffer_that_ends_inside_an_opcode_is_reported() {
    let mut rec = Rec::default();
    let mut p = Parser::new(0xF0);
    p.run(&[incr(0x40, 3), 1], &mut rec);
    assert_eq!(rec.unknown, vec![Unknown::Truncated]);
    // The next buffer starts clean.
    p.run(&[imm(1, 1)], &mut rec);
    assert_eq!(rec.writes, vec![(0xF0, 0x40, 1), (0xF0, 1, 1)]);
}

#[test]
fn the_host_wait_of_the_sdk() {
    let mut rec = Rec::default();
    // NvRmStreamPushWaits: SETCLASS host, MASK 0x4E 0b101, threshold, id, SETCLASS back.
    run(
        &[setclass(1, 0, 0), 0x304E_0005, 77, 9, setclass(0xF0, 0, 0)],
        &mut rec,
    );
    assert_eq!(rec.writes, vec![(1, 0x4E, 77), (1, 0x50, 9)]);
}

#[test]
fn gather_runs_the_words_at_the_address() {
    let mut rec = Rec::default();
    rec.memory.insert(0x1000_0000, vec![incr(0x10, 2), 5, 6]);
    run(
        &[gather(0, false, false, 3), 0x1000_0000, imm(1, 2)],
        &mut rec,
    );
    assert_eq!(
        rec.writes,
        vec![(0xF0, 0x10, 5), (0xF0, 0x11, 6), (0xF0, 1, 2)]
    );
}

#[test]
fn gather_with_insert_writes_the_data_to_the_method() {
    let mut rec = Rec::default();
    rec.memory.insert(0x2000, vec![7, 8, 9]);
    run(
        &[
            gather(0x30, true, true, 3),
            0x2000,
            gather(0x40, true, false, 2),
            0x2000,
        ],
        &mut rec,
    );
    assert_eq!(
        rec.writes,
        vec![
            (0xF0, 0x30, 7),
            (0xF0, 0x31, 8),
            (0xF0, 0x32, 9),
            (0xF0, 0x40, 7),
            (0xF0, 0x40, 8)
        ]
    );
}

#[test]
fn gather_faults_and_nesting_are_reported() {
    let mut rec = Rec::default();
    rec.memory
        .insert(0x3000, vec![gather(0, false, false, 1), 0x3000, imm(2, 1)]);
    run(
        &[
            gather(0, false, false, 4),
            0x9999,
            gather(0, false, false, 3),
            0x3000,
            imm(4, 4),
        ],
        &mut rec,
    );
    assert_eq!(
        rec.unknown,
        vec![Unknown::GatherFault(0x9999), Unknown::NestedGather]
    );
    assert_eq!(rec.writes, vec![(0xF0, 2, 1), (0xF0, 4, 4)]);
}

#[test]
fn restart_drops_the_rest_of_the_buffer() {
    let mut rec = Rec::default();
    run(&[imm(1, 1), 0x5000_1000, imm(2, 2)], &mut rec);
    assert_eq!(rec.writes, vec![(0xF0, 1, 1)]);
    assert_eq!(rec.unknown, vec![Unknown::Restart]);
}

#[test]
fn unknown_opcodes_are_reported_and_skipped() {
    let mut rec = Rec::default();
    run(
        &[
            0xF000_0000,
            imm(1, 1),
            0x7000_0003,
            0x8000_0001,
            0xE000_0001,
            imm(2, 2),
        ],
        &mut rec,
    );
    assert_eq!(rec.unknown, vec![Unknown::Opcode(15)]);
    assert_eq!(rec.writes, vec![(0xF0, 1, 1), (0xF0, 2, 2)]);
}

#[test]
fn wide_incr_takes_its_count_from_setpyld() {
    let mut rec = Rec::default();
    run(
        &[
            0x9000_0002,
            0xA000_0123,
            1,
            2,
            0x9000_0001,
            0xB000_0200,
            3,
            0xC000_0001,
            0,
            0,
            imm(1, 1),
        ],
        &mut rec,
    );
    assert_eq!(
        rec.writes,
        vec![(0xF0, 0x123, 1), (0xF0, 0x124, 2), (0xF0, 0x200, 3)]
    );
    assert_eq!(rec.unknown, vec![Unknown::WideGather]);
}

#[test]
fn a_truncated_gather_is_reported() {
    let mut rec = Rec::default();
    run(&[gather(0, false, false, 1)], &mut rec);
    assert_eq!(rec.unknown, vec![Unknown::Truncated]);
}

#[test]
fn the_state_goes_on_into_the_next_buffer_of_a_submit() {
    let mut rec = Rec::default();
    let mut p = Parser::new(0xF0);
    p.run(&[setclass(0x5D, 0, 0)], &mut rec);
    p.run(&[imm(5, 5)], &mut rec);
    assert_eq!(rec.writes, vec![(0x5D, 5, 5)]);
}
