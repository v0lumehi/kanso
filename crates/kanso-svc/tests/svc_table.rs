//! Tests for `kanso_svc::svc_table`: what the loader does with each SVC of a Switch 1 game on Switch 2.

use kanso_svc::svc_table::{
    action_word, fallthrough, svc_entry, svc_full_name, Fallthrough, Proof, SvcAction, SvcOnce, SVC_COUNT,
    RESULT_INVALID_HANDLE, RESULT_NOT_IMPLEMENTED,
};

/// SVCs that games made through the dispatcher and that the kernel answered (run logs in `build/runs`).
/// None of them may be refused: a refusal would break a game that runs today.
const SEEN_IN_GAME_RUNS: &[u32] = &[
    0x03, 0x04, 0x05, 0x06, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x13, 0x15, 0x16, 0x17, 0x18,
    0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1F, 0x21, 0x25, 0x29, 0x2C, 0x2D, 0x34, 0x35,
];

/// Allowed without proof ("unchecked"). A new entry here must be a choice, so the list is fixed.
const UNCHECKED: &[u32] = &[0x02, 0x10, 0x11, 0x14, 0x1E, 0x32, 0x33];

/// Made by the loader; the kernel never sees them.
const EMULATED: &[u32] = &[0x07, 0x26, 0x27, 0x45];

const fn kernel_result(description: u32) -> u32 {
    1 | (description << 9)
}

#[test]
fn result_codes_are_kernel_results() {
    assert_eq!(RESULT_NOT_IMPLEMENTED, kernel_result(33));
    assert_eq!(RESULT_INVALID_HANDLE, kernel_result(114));
}

#[test]
fn create_event_is_made_by_the_loader_because_the_kernel_kills_the_process() {
    let e = svc_entry(0x45);
    assert_eq!(e.name_str(), "CreateEvent");
    assert_eq!(e.action, SvcAction::Emulated);
    assert_eq!(e.proof, Proof::Fatal("2026-12-08-mario18"));
}

#[test]
fn return_from_exception_is_refused_because_the_kernel_kills_the_process() {
    let e = svc_entry(0x28);
    assert_eq!(e.name_str(), "ReturnFromException");
    assert_eq!(e.action, SvcAction::Unknown);
    assert_eq!(e.proof, Proof::Fatal("2026-12-09-totk8"));
    assert_eq!(fallthrough(0x28), Fallthrough::Refuse(RESULT_NOT_IMPLEMENTED));
}

#[test]
fn unknown80_goes_to_the_kernel_because_libounce_makes_it_before_gpu_mappings() {
    // Mario Kart World makes it at start; refused (0x4201), its run ended 0.4 s later (2026-12-08-mkw1).
    let e = svc_entry(0x80);
    assert_eq!(e.name_str(), "Unknown80");
    assert_eq!(e.action, SvcAction::Allowed);
    assert!(matches!(e.proof, Proof::Loader(_)));
    assert_eq!(fallthrough(0x80), Fallthrough::Kernel);
    assert_eq!(action_word(SvcAction::Allowed), "allowed");
}

#[test]
fn signal_and_clear_of_a_kernel_event_go_to_the_kernel() {
    // Mario Kart World signals a kernel event from the applet service; refused with 0xE401, the game
    // aborted (2026-12-08-mkw2). Events of the loader never reach the fallthrough: the dispatcher arm answers them.
    let signal = svc_entry(0x11);
    assert_eq!(signal.name_str(), "SignalEvent");
    assert_eq!(signal.action, SvcAction::Allowed);
    assert!(matches!(signal.proof, Proof::Unchecked(_)));
    assert_eq!(fallthrough(0x11), Fallthrough::Kernel);

    let clear = svc_entry(0x12);
    assert_eq!(clear.name_str(), "ClearEvent");
    assert_eq!(clear.action, SvcAction::Allowed);
    assert!(matches!(clear.proof, Proof::Loader(_)));
    assert_eq!(fallthrough(0x12), Fallthrough::Kernel);
}

#[test]
fn calls_games_made_in_runs_go_to_the_kernel() {
    for &n in SEEN_IN_GAME_RUNS {
        let e = svc_entry(n);
        assert_eq!(e.action, SvcAction::Allowed, "0x{n:02X} {}", e.name_str());
        assert!(matches!(e.proof, Proof::GameRun(runs) if !runs.is_empty()), "0x{n:02X}");
        assert_eq!(fallthrough(n), Fallthrough::Kernel, "0x{n:02X}");
    }
}

#[test]
fn every_allowed_call_has_a_proof_and_the_unchecked_list_is_fixed() {
    let mut unchecked = Vec::new();
    for n in 0..SVC_COUNT as u32 {
        let e = svc_entry(n);
        if e.action != SvcAction::Allowed {
            continue;
        }
        match e.proof {
            Proof::GameRun(_) | Proof::Loader(_) => {}
            Proof::Unchecked(why) => {
                assert!(!why.is_empty());
                unchecked.push(n);
            }
            other => panic!("0x{n:02X} allowed with {other:?}"),
        }
    }
    assert_eq!(unchecked, UNCHECKED);
    assert_eq!(svc_entry(0x01).proof, Proof::Loader("entry.rs sets the heap at boot"));
}

#[test]
fn emulated_calls_never_reach_the_kernel() {
    let emulated: Vec<u32> =
        (0..SVC_COUNT as u32).filter(|&n| svc_entry(n).action == SvcAction::Emulated).collect();
    assert_eq!(emulated, EMULATED);
    for &n in EMULATED {
        // An emulated call falls through only when its arm did not know the handle.
        assert_eq!(fallthrough(n), Fallthrough::Refuse(RESULT_INVALID_HANDLE), "0x{n:02X}");
    }
}

#[test]
fn unknown_calls_are_refused_with_not_implemented() {
    // GetResourceLimitLimitValue: suspected to end the process, not proved.
    for n in [0x00, 0x20, 0x22, 0x24, 0x30, 0x31, 0x40, 0x43, 0x4B, 0x81, 0xBF, 0xC0, 0xFFFF] {
        let e = svc_entry(n);
        assert_eq!(e.action, SvcAction::Unknown, "0x{n:02X}");
        assert_eq!(e.proof, Proof::None, "0x{n:02X}");
        assert_eq!(fallthrough(n), Fallthrough::Refuse(RESULT_NOT_IMPLEMENTED), "0x{n:02X}");
    }
    assert_eq!(action_word(SvcAction::Unknown), "unknown");
}

#[test]
fn every_number_has_a_name_and_known_numbers_have_their_horizon_name() {
    for n in 0..SVC_COUNT as u32 {
        assert!(!svc_entry(n).name_str().is_empty());
    }
    assert_eq!(svc_full_name(0x10), c"GetCurrentProcessorNumber");
    assert_eq!(svc_full_name(0x17), c"ResetSignal");
    assert_eq!(svc_full_name(0x30), c"GetResourceLimitLimitValue");
    assert_eq!(svc_full_name(0x7F), c"CallSecureMonitor");
    assert_eq!(svc_full_name(0x00), c"Unassigned");
    assert_eq!(svc_full_name(0xC5), c"Unassigned");
}

#[test]
fn svc_once_is_true_once_per_number_and_numbers_above_the_table_share_a_slot() {
    let once = SvcOnce::new();
    assert!(once.first(0x30));
    assert!(!once.first(0x30));
    assert!(once.first(0x31));
    assert!(once.first(0xBF));
    assert!(once.first(0xC0));
    assert!(!once.first(0xFFFF_FFFF));
    once.reset();
    assert!(once.first(0x30));
}
