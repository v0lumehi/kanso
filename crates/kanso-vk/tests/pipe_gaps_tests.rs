use kanso_vk::pipe_gaps::{
    bump_saturating, check_cache_blob, commit_new_file, format_gaps, CacheBlobCheck, CommitFs,
    CommitName, GapEvent, GapTable, PipeTotals, SaveGate, GAP_SLOTS, STAGE_FRAGMENT,
    STAGE_GEOMETRY, STAGE_VERTEX,
};

fn key(n: u64) -> [u8; 8] {
    n.to_be_bytes()
}

#[test]
fn gaps_are_sorted_merged_and_counted() {
    let t = Box::new(GapTable::new());
    let g0 = t.generation();
    t.note(key(0x20), None, GapEvent::LookupMiss);
    t.note(key(0x10), Some(STAGE_FRAGMENT), GapEvent::Dropped);
    t.note(key(0x10), Some(STAGE_FRAGMENT), GapEvent::Dropped);
    t.note(key(0x10), Some(STAGE_GEOMETRY), GapEvent::Degraded);
    t.note(key(0), Some(STAGE_VERTEX), GapEvent::Dropped);
    assert_ne!(t.generation(), g0);
    let e = t.collect();
    assert_eq!(e.len(), 3);
    assert_eq!(e[0].key, key(0));
    assert_eq!(e[1].key, key(0x10));
    assert_eq!(e[1].drops, 2);
    assert_eq!(e[1].degraded, 1);
    assert_eq!(
        e[1].stage_mask,
        (1 << STAGE_FRAGMENT) | (1 << STAGE_GEOMETRY)
    );
    assert_eq!(e[2].lookups, 1);
    assert_eq!(e[2].stage_mask, 0);
}

#[test]
fn full_table_counts_overflow() {
    let t = Box::new(GapTable::new());
    for i in 0..(GAP_SLOTS as u64 + 5) {
        t.note(key(i + 1), None, GapEvent::LookupMiss);
    }
    assert_eq!(t.collect().len(), GAP_SLOTS);
    assert_eq!(t.overflow(), 5);
}

#[test]
fn concurrent_notes_lose_no_counts() {
    let t: &'static GapTable = Box::leak(Box::new(GapTable::new()));
    let hs: Vec<_> = (0..4)
        .map(|_| {
            std::thread::spawn(move || {
                for i in 0..1000u64 {
                    t.note(key(i % 7 + 1), Some(STAGE_FRAGMENT), GapEvent::Dropped);
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let e = t.collect();
    assert_eq!(e.len(), 7);
    assert_eq!(e.iter().map(|x| x.drops).sum::<u32>(), 4000);
}

#[test]
fn gaps_file_is_stable_text() {
    let t = Box::new(GapTable::new());
    t.note(key(0xab), Some(STAGE_FRAGMENT), GapEvent::Dropped);
    t.note(key(0x01), None, GapEvent::LookupMiss);
    let totals = PipeTotals::new();
    totals.note_compile(false, 500);
    totals.note_compile(false, 70_000);
    totals.note_compile(true, 3_000);
    let s = totals.snapshot();
    assert_eq!(s.gfx_created, 2);
    assert_eq!(s.compute_created, 1);
    assert_eq!(s.fast_compiles, 1);
    assert_eq!(s.slowest_us, 70_000);
    let text = format_gaps(&t.collect(), &s, 0);
    let keys: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(
        keys,
        vec![
            "0000000000000001 stages=- lookups=1 drops=0 degraded=0",
            "00000000000000ab stages=f lookups=0 drops=1 degraded=0",
        ]
    );
    assert!(text.contains("slowest_ms=70"));
    assert_eq!(text, format_gaps(&t.collect(), &s, 0));
}

fn blob(hsz: u32, ver: u32, vendor: u32, dev: u32, uuid: [u8; 16]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&hsz.to_le_bytes());
    b.extend_from_slice(&ver.to_le_bytes());
    b.extend_from_slice(&vendor.to_le_bytes());
    b.extend_from_slice(&dev.to_le_bytes());
    b.extend_from_slice(&uuid);
    b.extend_from_slice(&[0u8; 8]);
    b
}

#[test]
fn cache_header_is_checked() {
    let u = [7u8; 16];
    assert_eq!(
        check_cache_blob(&[0; 10], 1, 2, &u),
        CacheBlobCheck::TooShort
    );
    assert_eq!(
        check_cache_blob(&blob(32, 1, 0x10de, 2, u), 0x10de, 2, &u),
        CacheBlobCheck::Ok
    );
    assert_eq!(
        check_cache_blob(&blob(16, 1, 0x10de, 2, u), 0x10de, 2, &u),
        CacheBlobCheck::BadHeaderSize
    );
    assert_eq!(
        check_cache_blob(&blob(32, 2, 0x10de, 2, u), 0x10de, 2, &u),
        CacheBlobCheck::BadVersion
    );
    assert_eq!(
        check_cache_blob(&blob(32, 1, 0x10de, 3, u), 0x10de, 2, &u),
        CacheBlobCheck::OtherDevice
    );
    assert_eq!(
        check_cache_blob(&blob(32, 1, 0x10de, 2, [8; 16]), 0x10de, 2, &u),
        CacheBlobCheck::OtherDriverBuild
    );
    assert_eq!(
        check_cache_blob(&blob(32, 1, 5, 6, [8; 16]), 0, 0, &u),
        CacheBlobCheck::Ok
    );
}

#[test]
fn save_gate_waits_for_quiet_or_burst_or_max_wait() {
    let g = SaveGate::for_freq(100);
    // Nothing new.
    assert!(!g.should_save(5, 5, 10_000, 0, 0));
    // Never saved, compiles just happened, few new: wait for quiet.
    assert!(!g.should_save(3, 0, 500, 450, 0));
    assert!(g.should_save(3, 0, 700, 450, 0));
    // Burst saves even while compiles go on, but not within min_gap of the last save.
    assert!(g.should_save(64, 0, 500, 499, 0));
    assert!(!g.should_save(200, 64, 1_100, 1_099, 1_000));
    // Continuous compiles: max wait forces a save.
    assert!(g.should_save(70, 64, 2_000, 1_999, 1_000));
    assert!(!g.should_save(70, 64, 1_900, 1_899, 1_000));
}

#[test]
fn counters_stop_at_the_maximum() {
    use core::sync::atomic::{AtomicU32, Ordering};
    let c = AtomicU32::new(u32::MAX - 1);
    bump_saturating(&c);
    bump_saturating(&c);
    bump_saturating(&c);
    assert_eq!(c.load(Ordering::Relaxed), u32::MAX);
}

#[test]
fn failed_saves_back_off() {
    let g = SaveGate::for_freq(100);
    assert!(g.retry_due(0, 5, 4));
    assert!(!g.retry_due(1, 1_999, 1_000));
    assert!(g.retry_due(1, 2_000, 1_000));
    assert!(!g.retry_due(3, 3_999, 1_000));
    assert!(g.retry_due(3, 4_000, 1_000));
    // Capped at six times max_wait.
    assert!(g.retry_due(1_000, 7_000, 1_000));
}

/// Three file names with a version each (`None`: no file), on a file system whose rename does not
/// replace a file. After `ops_left` operations the process is killed: nothing changes any more.
struct FakeFs {
    files: [Option<u32>; 3],
    ops_left: usize,
    replace_ok: bool,
}

impl FakeFs {
    /// What the loader reads: `Dst`, and `Tmp` when `Dst` is missing.
    fn loaded(&self) -> Option<u32> {
        self.files[CommitName::Dst as usize].or(self.files[CommitName::Tmp as usize])
    }
    fn alive(&mut self) -> bool {
        if self.ops_left == 0 {
            return false;
        }
        self.ops_left -= 1;
        true
    }
}

impl CommitFs for FakeFs {
    fn rename(&mut self, from: CommitName, to: CommitName) -> bool {
        if !self.alive() || self.files[from as usize].is_none() {
            return false;
        }
        if self.files[to as usize].is_some() && !self.replace_ok {
            return false;
        }
        self.files[to as usize] = self.files[from as usize].take();
        true
    }
    fn remove(&mut self, name: CommitName) -> bool {
        self.alive() && self.files[name as usize].take().is_some()
    }
}

#[test]
fn commit_keeps_a_complete_file_at_every_kill_point() {
    const NEW: u32 = 9;
    // (Dst, Tmp) before the save: nothing, a normal file, a save ended before its last rename,
    // and a save ended between the two renames (Tmp newer than Dst).
    let starts = [
        (None, None),
        (Some(1), None),
        (None, Some(1)),
        (Some(1), Some(2)),
    ];
    for replace_ok in [false, true] {
        for (dst, tmp) in starts {
            for kill_after in 0..=8 {
                let mut fs = FakeFs {
                    files: [Some(NEW), tmp, dst],
                    ops_left: kill_after,
                    replace_ok,
                };
                let before = dst.or(tmp);
                let ok = commit_new_file(&mut fs);
                let after = fs.loaded();
                let what =
                    format!("replace_ok={replace_ok} start={dst:?}/{tmp:?} kill={kill_after}");
                // The loader never loses the file it had, and never gets an older one.
                assert!(after >= before, "{what}: {before:?} -> {after:?}");
                if ok {
                    assert_eq!(after, Some(NEW), "{what}");
                }
                if kill_after == 8 {
                    assert!(ok, "{what}");
                    assert_eq!(fs.files, [None, None, Some(NEW)], "{what}");
                }
            }
        }
    }
}
