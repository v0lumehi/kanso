//! Tests for `kanso_svc::thread_tags`: the thread registry, the tag cache, the rules for the words at
//! `TLS + 0x1E0`, and the state that joins them.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use kanso_svc::thread_tags::{
    plan_tail, tail_handle, tail_has_magic, tail_with_handle, who_is, Swap, TagCache, TailPlan,
    ThreadRegistry, ThreadTags, Who, ANOMALY_CLOSED_ACTIVE, ANOMALY_REGISTRY_FULL,
    ANOMALY_TID_FAILED, ANOMALY_UNKNOWN, CACHE_SLOTS, REGISTRY_SLOTS, THREADVARS_MAGIC,
};

const MAIN_HANDLE: u32 = 0x81ff;
/// The host main thread's words: magic and handle, `Thread*`, `_reent*`, thread pointer.
const HOST: [u64; 4] = [
    ((MAIN_HANDLE as u64) << 32) | THREADVARS_MAGIC as u64,
    0x0924_0e70,
    0x0923_f000,
    0x0a00_0000,
];
/// What a game thread has at `TLS + 0x1E0`: no magic, and the SDK's own pointer in the last word.
const GAME_WORDS: [u64; 4] = [0, 0, 0, 0x13d8_a400];
/// The words of a thread the host runtime created: its own handle and pointers.
const NATIVE_WORDS: [u64; 4] = [
    (0x5501_e4u64 << 32) | THREADVARS_MAGIC as u64,
    0x0930_1000,
    0x0930_2000,
    0x0930_3000,
];

const MAIN_KEY: usize = 0x50_de52_7000;
const KEY_A: usize = 0x1c_341d_ec00;
const KEY_B: usize = 0x1c_341d_e800;

fn no_kernel() -> Option<u64> {
    panic!("the kernel must not be asked here")
}

// ---------------------------------------------------------------------------------------------------------------
// ThreadRegistry
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn registry_insert_lookup_remove() {
    let reg = ThreadRegistry::new();
    assert_eq!(reg.count(), 0);
    assert_eq!(reg.handle_of(7), None);
    assert!(reg.insert(0x4981ec, 7));
    assert!(reg.insert(0x4a01eb, 8));
    assert_eq!(reg.handle_of(7), Some(0x4981ec));
    assert_eq!(reg.handle_of(8), Some(0x4a01eb));
    assert_eq!(reg.handle_of(9), None);
    assert_eq!(reg.count(), 2);

    assert!(reg.remove_handle(0x4981ec));
    assert_eq!(reg.handle_of(7), None);
    assert_eq!(reg.handle_of(8), Some(0x4a01eb));
    assert!(
        !reg.remove_handle(0x4981ec),
        "a second remove finds nothing"
    );
    assert_eq!(reg.count(), 1);
}

#[test]
fn registry_refuses_values_that_are_no_handle() {
    let reg = ThreadRegistry::new();
    assert!(!reg.insert(0, 1));
    assert!(!reg.insert(u32::MAX, 1));
    assert!(!reg.remove_handle(0));
    assert!(!reg.remove_handle(u32::MAX));
    assert_eq!(reg.count(), 0);
    // Thread id 0 is the value of an empty slot's id field: it must not match an empty slot.
    assert_eq!(reg.handle_of(0), None);
}

#[test]
fn registry_reuses_a_freed_slot_and_reports_overflow() {
    let reg = ThreadRegistry::new();
    for i in 0..REGISTRY_SLOTS as u32 {
        assert!(reg.insert(0x1000 + i, 0x9000 + u64::from(i)));
    }
    assert_eq!(reg.count(), REGISTRY_SLOTS);
    assert!(!reg.insert(0xffff, 0xffff), "the registry is full");
    assert_eq!(reg.handle_of(0xffff), None);

    assert!(reg.remove_handle(0x1000 + 100));
    assert!(reg.insert(0xffff, 0xffff), "the freed slot is used again");
    assert_eq!(reg.handle_of(0xffff), Some(0xffff));
    assert_eq!(reg.handle_of(0x9000 + 100), None);
    assert_eq!(reg.count(), REGISTRY_SLOTS);
}

#[test]
fn registry_insert_replaces_an_old_entry_with_the_same_handle() {
    let reg = ThreadRegistry::new();
    assert!(reg.insert(0x4981ec, 7));
    // The kernel gave the same handle value again, to a new thread.
    assert!(reg.insert(0x4981ec, 99));
    assert_eq!(reg.handle_of(7), None);
    assert_eq!(reg.handle_of(99), Some(0x4981ec));
    assert_eq!(reg.count(), 1);
}

#[test]
fn registry_concurrent_insert_from_several_threads() {
    const THREADS: u32 = 8;
    const PER_THREAD: u32 = 30;
    let reg = Arc::new(ThreadRegistry::new());
    let workers: Vec<_> = (0..THREADS)
        .map(|t| {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || {
                for i in 0..PER_THREAD {
                    let handle = 0x10_0000 + t * 0x100 + i;
                    assert!(reg.insert(handle, u64::from(handle) << 8));
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    assert_eq!(reg.count(), (THREADS * PER_THREAD) as usize);
    for t in 0..THREADS {
        for i in 0..PER_THREAD {
            let handle = 0x10_0000 + t * 0x100 + i;
            assert_eq!(reg.handle_of(u64::from(handle) << 8), Some(handle));
        }
    }
}

#[test]
fn registry_reader_never_sees_a_handle_of_another_thread() {
    // Writers insert and remove pairs with tid == handle << 8. A reader that asks for a thread id must get that
    // thread's handle or nothing, never the handle of another pair that used the same slot.
    const WRITERS: u32 = 4;
    let reg = Arc::new(ThreadRegistry::new());
    let stop = Arc::new(AtomicBool::new(false));
    let writers: Vec<_> = (0..WRITERS)
        .map(|t| {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || {
                for round in 0..4000u32 {
                    let handle = 0x20_0000 + t * 0x1_0000 + (round % 16);
                    assert!(reg.insert(handle, u64::from(handle) << 8));
                    assert!(reg.remove_handle(handle));
                }
            })
        })
        .collect();
    let readers: Vec<_> = (0..2)
        .map(|_| {
            let reg = Arc::clone(&reg);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut hits = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    for t in 0..WRITERS {
                        for k in 0..16 {
                            let handle = 0x20_0000 + t * 0x1_0000 + k;
                            if let Some(found) = reg.handle_of(u64::from(handle) << 8) {
                                assert_eq!(found, handle);
                                hits += 1;
                            }
                        }
                    }
                }
                hits
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    for r in readers {
        r.join().unwrap();
    }
    assert_eq!(reg.count(), 0);
}

// ---------------------------------------------------------------------------------------------------------------
// TagCache
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn cache_hit_miss_and_epoch() {
    let cache = TagCache::new();
    assert_eq!(cache.lookup(KEY_A, 1), None);
    cache.store(KEY_A, 1, 0x4981ec);
    assert_eq!(cache.lookup(KEY_A, 1), Some(0x4981ec));
    assert_eq!(cache.lookup(KEY_B, 1), None);
    // The registry changed: the entry does not count any more.
    assert_eq!(cache.lookup(KEY_A, 2), None);
    // A new answer for the same key takes the same place.
    cache.store(KEY_A, 2, 0x5201eb);
    assert_eq!(cache.lookup(KEY_A, 2), Some(0x5201eb));
    assert_eq!(cache.lookup(KEY_A, 1), None);
}

#[test]
fn cache_keeps_the_answer_not_in_the_registry() {
    let cache = TagCache::new();
    cache.store(KEY_A, 5, 0);
    assert_eq!(cache.lookup(KEY_A, 5), Some(0));
    assert_eq!(cache.lookup(KEY_A, 6), None);
}

#[test]
fn cache_empty_slot_and_key_zero_never_hit() {
    let cache = TagCache::new();
    // An empty slot has key 0 and epoch 0.
    assert_eq!(cache.lookup(0, 0), None);
    cache.store(0, 0, 0x1234);
    assert_eq!(cache.lookup(0, 0), None);
    assert!(!cache.holds_handle(0x1234, 0));
    assert!(!cache.holds_handle(0, 0), "an empty slot holds no handle");
}

/// Three keys that fall into the same set.
fn three_keys_of_one_set() -> [usize; 3] {
    let set = TagCache::set_of(KEY_A);
    let mut keys = [KEY_A, 0, 0];
    let mut n = 1;
    let mut key = KEY_A;
    while n < 3 {
        key += 0x200;
        if TagCache::set_of(key) == set {
            keys[n] = key;
            n += 1;
        }
    }
    keys
}

#[test]
fn cache_two_keys_of_one_set_stay_and_a_third_takes_the_oldest_place() {
    let [k1, k2, k3] = three_keys_of_one_set();
    let cache = TagCache::new();
    cache.store(k1, 1, 0x11);
    cache.store(k2, 1, 0x22);
    // Two threads that share a set do not push each other out.
    for _ in 0..4 {
        assert_eq!(cache.lookup(k1, 1), Some(0x11));
        assert_eq!(cache.lookup(k2, 1), Some(0x22));
    }
    cache.store(k3, 1, 0x33);
    assert_eq!(cache.lookup(k3, 1), Some(0x33));
    assert_eq!(cache.lookup(k2, 1), Some(0x22));
    assert_eq!(cache.lookup(k1, 1), None, "the oldest entry went");
    // A wrong answer is impossible: a key never gets another key's handle.
    cache.store(k1, 1, 0x11);
    assert_eq!(cache.lookup(k1, 1), Some(0x11));
    assert_eq!(cache.lookup(k3, 1), Some(0x33));
    assert_eq!(cache.lookup(k2, 1), None);
}

#[test]
fn cache_an_entry_of_an_old_epoch_gives_its_place_first() {
    let [k1, k2, k3] = three_keys_of_one_set();
    let cache = TagCache::new();
    cache.store(k1, 1, 0x11);
    // k1 is in the first place and old: k2 takes that place, nothing moves to the second.
    cache.store(k2, 2, 0x22);
    assert_eq!(cache.lookup(k1, 1), None);
    // k2 is in the first place and of this epoch: it moves to the second place, k3 takes the first.
    cache.store(k3, 2, 0x33);
    assert_eq!(cache.lookup(k2, 2), Some(0x22));
    assert_eq!(cache.lookup(k3, 2), Some(0x33));
    // The first place is old now (epoch 2 at epoch 3): the new key takes it and the second place stays.
    cache.store(k1, 3, 0x11);
    assert_eq!(cache.lookup(k1, 3), Some(0x11));
    cache.store(k2, 3, 0x22);
    assert_eq!(cache.lookup(k2, 3), Some(0x22));
    assert_eq!(cache.lookup(k1, 3), Some(0x11));
}

#[test]
fn cache_spreads_tls_addresses() {
    let sets = CACHE_SLOTS / 2;
    // The eight TLS areas of one page are 0x200 apart.
    let page: Vec<usize> = (0..8)
        .map(|i| TagCache::set_of(KEY_B - 0x800 + i * 0x200))
        .collect();
    let mut distinct = page.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert!(distinct.len() >= 6, "one page fell into {distinct:?}");
    // Areas 0x8000 apart, and pages one after the other.
    for stride in [0x1000usize, 0x8000] {
        let mut used = vec![0u32; sets];
        for i in 0..64 {
            used[TagCache::set_of(0x23_89d6_9200 + i * stride)] += 1;
        }
        let filled = used.iter().filter(|&&n| n > 0).count();
        let worst = used.iter().copied().max().unwrap();
        assert!(
            filled >= 32,
            "stride {stride:#x}: only {filled} of {sets} sets used"
        );
        assert!(worst <= 4, "stride {stride:#x}: {worst} keys in one set");
    }
    assert!(page.iter().all(|&s| s < sets));
}

#[test]
fn cache_holds_handle_looks_at_the_epoch() {
    let cache = TagCache::new();
    cache.store(KEY_A, 3, 0x4981ec);
    assert!(cache.holds_handle(0x4981ec, 3));
    assert!(!cache.holds_handle(0x4981ec, 4));
    assert!(!cache.holds_handle(0x4a01eb, 3));
}

// ---------------------------------------------------------------------------------------------------------------
// plan_tail / who_is
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn tail_helpers() {
    assert!(tail_has_magic(&HOST));
    assert!(!tail_has_magic(&GAME_WORDS));
    assert_eq!(tail_handle(&HOST), MAIN_HANDLE);
    let own = tail_with_handle(&HOST, 0x4981ec);
    assert_eq!(tail_handle(&own), 0x4981ec);
    assert!(tail_has_magic(&own));
    assert_eq!(own[1..], HOST[1..]);
}

#[test]
fn plan_tail_main_gets_the_full_host_words() {
    assert_eq!(
        plan_tail(&GAME_WORDS, &HOST, Who::Main),
        TailPlan::Write(HOST)
    );
    // Also when the words in place look like thread variables: the game's SDK owns +0x1F8 on this thread.
    let mut on_main = HOST;
    on_main[3] = 0x13d8_a400;
    assert_eq!(plan_tail(&on_main, &HOST, Who::Main), TailPlan::Write(HOST));
}

#[test]
fn plan_tail_game_thread_gets_its_own_handle_and_the_other_host_words() {
    let plan = plan_tail(&GAME_WORDS, &HOST, Who::Game { handle: 0x4981ec });
    let TailPlan::Write(words) = plan else {
        panic!("a game thread gets words");
    };
    assert_eq!(words[0] as u32, THREADVARS_MAGIC);
    assert_eq!((words[0] >> 32) as u32, 0x4981ec);
    assert_eq!(words[1..], HOST[1..]);
    // A game thread without a handle cannot have its own tag.
    assert_eq!(
        plan_tail(&GAME_WORDS, &HOST, Who::Game { handle: 0 }),
        TailPlan::Write(HOST)
    );
}

#[test]
fn plan_tail_native_host_thread_keeps_its_words() {
    assert_eq!(
        plan_tail(&NATIVE_WORDS, &HOST, Who::NativeHost),
        TailPlan::Keep
    );
    // Words that are no thread variables cannot stay.
    assert_eq!(
        plan_tail(&GAME_WORDS, &HOST, Who::NativeHost),
        TailPlan::Write(HOST)
    );
}

#[test]
fn plan_tail_unknown_thread_gets_the_host_words() {
    assert_eq!(
        plan_tail(&GAME_WORDS, &HOST, Who::Unknown),
        TailPlan::Write(HOST)
    );
}

#[test]
fn who_is_asks_the_registry_first_and_the_magic_second() {
    assert_eq!(
        who_is(Some(0x4981ec), &GAME_WORDS),
        Who::Game { handle: 0x4981ec }
    );
    // Old thread variables in a TLS area that a game thread got: the registry says it is a game thread.
    assert_eq!(
        who_is(Some(0x4981ec), &NATIVE_WORDS),
        Who::Game { handle: 0x4981ec }
    );
    assert_eq!(who_is(None, &NATIVE_WORDS), Who::NativeHost);
    assert_eq!(who_is(None, &GAME_WORDS), Who::Unknown);
    assert_eq!(who_is(Some(0), &GAME_WORDS), Who::Unknown);
    // The plan for old magic with a registry hit: the thread's own handle, not "keep".
    let who = who_is(Some(0x4981ec), &NATIVE_WORDS);
    assert_eq!(
        plan_tail(&NATIVE_WORDS, &HOST, who),
        TailPlan::Write(tail_with_handle(&HOST, 0x4981ec))
    );
}

// ---------------------------------------------------------------------------------------------------------------
// ThreadTags
// ---------------------------------------------------------------------------------------------------------------

fn tags_with_main() -> ThreadTags {
    let tags = ThreadTags::new();
    tags.set_main_key(MAIN_KEY);
    tags
}

#[test]
fn tags_main_thread_is_known_by_its_key_without_the_kernel() {
    let tags = tags_with_main();
    let swap = tags.plan_swap(MAIN_KEY, &GAME_WORDS, &HOST, no_kernel);
    assert_eq!(
        swap,
        Swap {
            who: Who::Main,
            plan: TailPlan::Write(HOST)
        }
    );
    // The magic in place does not make the main thread a "keep" thread.
    let swap = tags.plan_swap(MAIN_KEY, &HOST, &HOST, no_kernel);
    assert_eq!(swap.plan, TailPlan::Write(HOST));
    assert_eq!(tags.stats().slow_lookups, 0);
}

#[test]
fn tags_game_thread_asks_the_kernel_one_time_per_epoch() {
    let tags = tags_with_main();
    tags.thread_created(0x4981ec, Some(41));
    tags.thread_created(0x4a01eb, Some(42));
    let asked = Cell::new(0u32);
    let kernel = |tid: u64| {
        asked.set(asked.get() + 1);
        Some(tid)
    };

    for _ in 0..5 {
        let swap = tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || kernel(41));
        assert_eq!(swap.who, Who::Game { handle: 0x4981ec });
        assert_eq!(
            swap.plan,
            TailPlan::Write(tail_with_handle(&HOST, 0x4981ec))
        );
        let swap = tags.plan_swap(KEY_B, &GAME_WORDS, &HOST, || kernel(42));
        assert_eq!(swap.who, Who::Game { handle: 0x4a01eb });
    }
    assert_eq!(asked.get(), 2, "one kernel call for each thread");
    assert_eq!(tags.stats().slow_lookups, 2);

    // A new thread changes the registry: each cached answer is checked one time.
    tags.thread_created(0x5201eb, Some(43));
    for _ in 0..3 {
        let swap = tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || kernel(41));
        assert_eq!(swap.who, Who::Game { handle: 0x4981ec });
    }
    assert_eq!(asked.get(), 3);
    let s = tags.stats();
    assert_eq!((s.registered, s.created, s.unknown_entries), (3, 3, 0));
    assert!(!tags.has_anomalies());
}

#[test]
fn tags_a_new_thread_at_an_old_tls_address_gets_its_own_handle() {
    let tags = tags_with_main();
    tags.thread_created(0x4981ec, Some(41));
    let swap = tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || Some(41));
    assert_eq!(swap.who, Who::Game { handle: 0x4981ec });
    // Thread 41 ends (its handle stays open). The game creates thread 50, and the kernel gives it the TLS
    // area thread 41 had.
    tags.thread_created(0x5301c9, Some(50));
    let swap = tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || Some(50));
    assert_eq!(swap.who, Who::Game { handle: 0x5301c9 });
}

#[test]
fn tags_closed_handle_makes_the_thread_unknown_and_reports_it_one_time() {
    let tags = tags_with_main();
    tags.thread_created(0x4981ec, Some(41));
    assert_eq!(
        tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || Some(41)).who,
        Who::Game { handle: 0x4981ec }
    );
    tags.shim_left();

    assert!(!tags.handle_closed(0x7777), "not a game thread's handle");
    assert!(tags.handle_closed(0x4981ec));
    assert_eq!(tags.handle_of(41), None);
    let s = tags.stats();
    assert_eq!((s.registered, s.closed_cached, s.closed_active), (0, 1, 0));

    // The thread still runs and enters again: the closed handle is no tag any more.
    for _ in 0..3 {
        let swap = tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || Some(41));
        assert_eq!(
            swap,
            Swap {
                who: Who::Unknown,
                plan: TailPlan::Write(HOST)
            }
        );
    }
    let s = tags.stats();
    assert_eq!(s.unknown_entries, 3);
    assert_eq!(s.first_unknown_key, KEY_A);
    assert_eq!(
        s.slow_lookups, 2,
        "the answer `not in the registry` is cached too"
    );
    assert_eq!(tags.take_anomalies(), ANOMALY_UNKNOWN);
    assert_eq!(
        tags.take_anomalies(),
        0,
        "each anomaly is reported one time"
    );
    assert!(!tags.has_anomalies());
}

#[test]
fn tags_handle_closed_while_the_thread_runs_host_code_is_an_anomaly() {
    let tags = tags_with_main();
    tags.thread_created(0x4981ec, Some(41));
    let swap = tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || Some(41));
    assert_eq!(swap.who, Who::Game { handle: 0x4981ec });
    // Another thread closes the handle before the first one left host code.
    assert!(tags.handle_closed(0x4981ec));
    assert_eq!(tags.stats().closed_active, 1);
    assert_eq!(tags.take_anomalies(), ANOMALY_CLOSED_ACTIVE);
}

#[test]
fn tags_native_host_thread_keeps_its_words() {
    let tags = tags_with_main();
    for _ in 0..3 {
        let swap = tags.plan_swap(KEY_B, &NATIVE_WORDS, &HOST, || Some(900));
        assert_eq!(
            swap,
            Swap {
                who: Who::NativeHost,
                plan: TailPlan::Keep
            }
        );
    }
    let s = tags.stats();
    assert_eq!((s.slow_lookups, s.unknown_entries), (1, 0));
    assert!(!tags.has_anomalies());
}

#[test]
fn tags_host_thread_at_the_tls_address_of_an_ended_game_thread_keeps_its_words() {
    let tags = tags_with_main();
    tags.thread_created(0x4981ec, Some(41));
    assert_eq!(
        tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || Some(41)).who,
        Who::Game { handle: 0x4981ec }
    );
    // Thread 41 ends and its handle stays open. The host runtime creates a thread (no change of the registry)
    // and the kernel gives it the same TLS area. Its thread variables are in place: the cached answer must
    // not be used for it.
    let swap = tags.plan_swap(KEY_A, &NATIVE_WORDS, &HOST, || Some(900));
    assert_eq!(
        swap,
        Swap {
            who: Who::NativeHost,
            plan: TailPlan::Keep
        }
    );
}

#[test]
fn tags_game_thread_with_old_magic_in_its_tls_area_is_a_game_thread() {
    let tags = tags_with_main();
    tags.thread_created(0x4981ec, Some(41));
    for _ in 0..2 {
        let swap = tags.plan_swap(KEY_A, &NATIVE_WORDS, &HOST, || Some(41));
        assert_eq!(swap.who, Who::Game { handle: 0x4981ec });
        assert_eq!(
            swap.plan,
            TailPlan::Write(tail_with_handle(&HOST, 0x4981ec))
        );
    }
}

#[test]
fn tags_without_a_thread_id_the_magic_decides() {
    let tags = tags_with_main();
    let swap = tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || None);
    assert_eq!(
        swap,
        Swap {
            who: Who::Unknown,
            plan: TailPlan::Write(HOST)
        }
    );
    let swap = tags.plan_swap(KEY_B, &NATIVE_WORDS, &HOST, || None);
    assert_eq!(
        swap,
        Swap {
            who: Who::NativeHost,
            plan: TailPlan::Keep
        }
    );
    assert_eq!(tags.stats().tid_failures, 2);
    assert_eq!(tags.take_anomalies(), ANOMALY_TID_FAILED | ANOMALY_UNKNOWN);
}

#[test]
fn tags_registry_full_and_missing_thread_id_are_counted() {
    let tags = tags_with_main();
    for i in 0..REGISTRY_SLOTS as u32 {
        tags.thread_created(0x1000 + i, Some(0x9000 + u64::from(i)));
    }
    assert!(!tags.has_anomalies());
    tags.thread_created(0xffff, Some(0xffff));
    tags.thread_created(0xfffe, None);
    let s = tags.stats();
    assert_eq!((s.registry_full, s.tid_failures), (1, 1));
    assert_eq!(s.registered as usize, REGISTRY_SLOTS);
    assert_eq!(s.created as usize, REGISTRY_SLOTS + 2);
    assert_eq!(
        tags.take_anomalies(),
        ANOMALY_REGISTRY_FULL | ANOMALY_TID_FAILED
    );
    // The thread that did not fit is an unknown thread.
    let swap = tags.plan_swap(KEY_A, &GAME_WORDS, &HOST, || Some(0xffff));
    assert_eq!(swap.who, Who::Unknown);
}

#[test]
fn tags_without_a_main_key_no_thread_is_the_main_thread() {
    let tags = ThreadTags::new();
    assert!(!tags.is_main(0));
    assert!(!tags.is_main(MAIN_KEY));
    let swap = tags.plan_swap(MAIN_KEY, &GAME_WORDS, &HOST, || None);
    assert_eq!(
        swap,
        Swap {
            who: Who::Unknown,
            plan: TailPlan::Write(HOST)
        }
    );
}

#[test]
fn tags_tag_main_mode_writes_the_host_words_for_every_thread() {
    let tags = tags_with_main();
    tags.thread_created(0x4981ec, Some(41));
    tags.set_tag_main_mode(true);
    assert!(tags.stats().tag_main_mode);
    for (key, words) in [
        (MAIN_KEY, GAME_WORDS),
        (KEY_A, GAME_WORDS),
        (KEY_B, NATIVE_WORDS),
    ] {
        let swap = tags.plan_swap(key, &words, &HOST, no_kernel);
        assert_eq!(swap.plan, TailPlan::Write(HOST));
        assert_eq!(swap.who == Who::Main, key == MAIN_KEY);
        assert_eq!(
            tags.plan_forced(key, &words, &HOST, false, no_kernel),
            TailPlan::Write(HOST)
        );
    }
    let s = tags.stats();
    assert_eq!((s.slow_lookups, s.unknown_entries), (0, 0));
}

#[test]
fn tags_plan_forced() {
    let tags = tags_with_main();
    tags.thread_created(0x4981ec, Some(41));
    let own = tail_with_handle(&HOST, 0x4981ec);

    // The main thread: its full words, with or without the lock.
    for owns_lock in [false, true] {
        assert_eq!(
            tags.plan_forced(MAIN_KEY, &GAME_WORDS, &HOST, owns_lock, no_kernel),
            TailPlan::Write(HOST)
        );
    }
    // A game thread on its own TLS, without the lock: the host words with its own handle.
    assert_eq!(
        tags.plan_forced(KEY_A, &GAME_WORDS, &HOST, false, || Some(41)),
        TailPlan::Write(own)
    );
    // A game thread inside host code (it owns the lock, its words are in place): they stay, without a
    // kernel call.
    assert_eq!(
        tags.plan_forced(KEY_A, &own, &HOST, true, no_kernel),
        TailPlan::Keep
    );
    // Its handle was closed while it was inside: the words still stay, the locks it holds carry that tag.
    assert!(tags.handle_closed(0x4981ec));
    assert_eq!(
        tags.plan_forced(KEY_A, &own, &HOST, true, no_kernel),
        TailPlan::Keep
    );
    // A thread of the host runtime, without the lock: its words stay.
    assert_eq!(
        tags.plan_forced(KEY_B, &NATIVE_WORDS, &HOST, false, || Some(900)),
        TailPlan::Keep
    );
    // An unknown thread, also when the kernel gives no thread id: the host words.
    assert_eq!(
        tags.plan_forced(KEY_B, &GAME_WORDS, &HOST, false, || None),
        TailPlan::Write(HOST)
    );
    // The lock without thread variables in place: the rules for a thread without the lock.
    assert_eq!(
        tags.plan_forced(KEY_B, &GAME_WORDS, &HOST, true, || Some(900)),
        TailPlan::Write(HOST)
    );
    // The forced path counts nothing and reports nothing.
    let s = tags.stats();
    assert_eq!(
        (s.slow_lookups, s.unknown_entries, s.tid_failures),
        (0, 0, 0)
    );
    assert!(!tags.has_anomalies());
}

#[test]
fn host_ready_needs_more_than_the_magic_on_the_main_thread() {
    use kanso_svc::thread_tags::{tail_is_host_ready, tail_with_handle};
    // The main thread in host code, and a game thread that owns the shim lock.
    assert!(tail_is_host_ready(&HOST, &HOST));
    assert!(tail_is_host_ready(
        &tail_with_handle(&HOST, 0x5801be),
        &HOST
    ));
    // The main thread in game code: the SDK kept the magic and the thread pointer and put its own values
    // in the last two words (measured with Hades).
    let in_game = [HOST[0], HOST[1], 0x3_3edc_6420, 0xfbc_b088];
    assert!(!tail_is_host_ready(&in_game, &HOST));
    assert!(!tail_is_host_ready(
        &[HOST[0], HOST[1], HOST[2], 0xfbc_b088],
        &HOST
    ));
    // A game thread in game code has no magic; a thread of the host runtime has its own words.
    assert!(!tail_is_host_ready(&GAME_WORDS, &HOST));
    assert!(tail_is_host_ready(&NATIVE_WORDS, &HOST));
    // Before the host main thread's words are taken, the main thread is in host code.
    assert!(tail_is_host_ready(&HOST, &[0; 4]));
}
