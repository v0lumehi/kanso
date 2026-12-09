//! Measurement (flag file `sdmc:/kanso/movie_trace`): the calls of a game to the video decoder of the SDK movie
//! library (`movie::Decoder`). Wrappers around the methods of the decoder count each call and log the first ones;
//! the thread dump prints the counts and the state of the events the game gave the decoder
//! (`RegisterClientEvents`). Each wrapper does what the method of the game does.
//!
//! Used to find why a game never takes the decoded pictures of a video (Super Mario Galaxy, runs mario19 to
//! mario25, 2026-12-08). The log lines are written without the shim lock, so the measurement changes the timing
//! of the game threads as little as possible.
//!
//! The linker puts a branch to the shim over the first instruction of a function that a module defines (run
//! mario26: a wrapper that called that address called itself until the stack ran out). The methods of
//! `movie::Decoder` are thunks: `ldr x0, [x0, #8]; cbz x0, 1f; b <implementation>; 1: mov w0, #0x1000; ret`. The
//! wrapper does the first two steps itself and calls the implementation; it checks the thunk first and leaves the
//! method alone (result 0x1000) when it looks different.
//!
//! A game thread may not write the log itself: outside the shim lock it has no thread data of libnx, and
//! newlib's `write` then aborts with `LibnxError_BadReent` 0x1959 (run mario27). The wrappers put each line
//! into a ring without locks; the heartbeat thread writes the ring to the log ([`flush`]).

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::elf_link::Linker;
use crate::ffi_switch::{arm_get_system_tick, arm_get_system_tick_freq};
use crate::shims::core::log_raw;

const NAMES: [&str; 7] = [
    "_ZN5movie7Decoder20RegisterClientEventsEPNS_13DecoderEventsE",
    "_ZN5movie7Decoder15GetOutputFormatEPNS_9MediaDataE",
    "_ZN5movie7Decoder23AcquireInputBufferIndexEPiS1_",
    "_ZN5movie7Decoder24SendInputBufferForDecodeEiiilj",
    "_ZN5movie7Decoder24AcquireOutputBufferIndexEPiPlPjS1_",
    "_ZN5movie7Decoder24ReleaseOutputBufferIndexEi",
    "_ZN5movie7Decoder5StartEv",
];
const REGISTER: usize = 0;
const FORMAT: usize = 1;
const ACQ_IN: usize = 2;
const SEND_IN: usize = 3;
const ACQ_OUT: usize = 4;
const RELEASE_OUT: usize = 5;
const START: usize = 6;
const SHORT: [&str; 7] = ["register", "format", "acq-in", "send-in", "acq-out", "release-out", "start"];

/// The implementation each thunk branches to; `usize::MAX` when the thunk did not look as expected.
/// `true` when the flag file was there at the link.
static ON: AtomicBool = AtomicBool::new(false);
static IMPL: [AtomicUsize; 7] = [const { AtomicUsize::new(0) }; 7];
static CALLS: [AtomicU32; 7] = [const { AtomicU32::new(0) }; 7];
static OK: [AtomicU32; 7] = [const { AtomicU32::new(0) }; 7];

/// The events that decoders registered (`movie::DecoderEvents`: four pointers to `nn::os::EventType`).
const MAX_EVENTS: usize = 8;
static EVENTS: [AtomicUsize; MAX_EVENTS] = [const { AtomicUsize::new(0) }; MAX_EVENTS];

/// How many lines each kind of call logs.
const LOG_FIRST: u32 = 40;
/// The result of a thunk whose decoder has no implementation object.
const NO_DECODER: u32 = 0x1000;

/// What a line of the ring says.
const LINE_THUNK: u64 = 1;
const LINE_CALL: u64 = 2;
const RING: usize = 512;
/// A line: `[header, ms << 32 | rc, a, b]`; the header is `1 << 63 | kind << 48 | method << 40 | number`, and 0
/// while the line is free or being written.
static LINES: [[AtomicU64; 4]; RING] = [const { [const { AtomicU64::new(0) }; 4] }; RING];
static HEAD: AtomicU64 = AtomicU64::new(0);
static TAIL: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU32 = AtomicU32::new(0);

/// Puts a line into the ring (any thread, no lock, no allocation).
fn push(kind: u64, method: usize, n: u32, rc: u32, a: u64, b: u64) {
    let at = HEAD.fetch_add(1, Ordering::AcqRel);
    if at.wrapping_sub(TAIL.load(Ordering::Acquire)) >= RING as u64 {
        DROPPED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let line = &LINES[(at % RING as u64) as usize];
    line[1].store(now_ms() << 32 | u64::from(rc), Ordering::Relaxed);
    line[2].store(a, Ordering::Relaxed);
    line[3].store(b, Ordering::Relaxed);
    line[0].store(1 << 63 | kind << 48 | (method as u64) << 40 | u64::from(n), Ordering::Release);
}

/// Writes the lines of the ring to the log. Only the heartbeat thread calls it.
pub fn flush() {
    loop {
        let at = TAIL.load(Ordering::Acquire);
        if at >= HEAD.load(Ordering::Acquire) {
            break;
        }
        let line = &LINES[(at % RING as u64) as usize];
        let head = line[0].load(Ordering::Acquire);
        if head == 0 {
            // A wrapper still writes this line (or it was dropped while the ring was full): next time.
            break;
        }
        let (w1, a, b) =
            (line[1].load(Ordering::Relaxed), line[2].load(Ordering::Relaxed), line[3].load(Ordering::Relaxed));
        line[0].store(0, Ordering::Relaxed);
        TAIL.store(at + 1, Ordering::Release);
        let (kind, method, n) = ((head >> 48) & 0x7FFF, ((head >> 40) & 0xFF) as usize, head as u32);
        let (ms, rc) = (w1 >> 32, w1 as u32);
        let name = SHORT.get(method).copied().unwrap_or("?");
        match kind {
            LINE_THUNK => log_raw(format_args!("[movie] {name}: thunk at 0x{a:x} -> implementation 0x{b:x}")),
            _ if method == REGISTER => log_raw(format_args!(
                "[movie] {ms}ms register #{n} -> 0x{rc:x} decoder 0x{a:x} events 0x{:x} 0x{:x} 0x{:x} 0x{:x}",
                EVENTS[0].load(Ordering::Relaxed),
                EVENTS[1].load(Ordering::Relaxed),
                EVENTS[2].load(Ordering::Relaxed),
                EVENTS[3].load(Ordering::Relaxed)
            )),
            _ => log_raw(format_args!("[movie] {ms}ms {name} #{n} -> 0x{rc:x} a=0x{a:x} b=0x{b:x}")),
        }
    }
    let dropped = DROPPED.swap(0, Ordering::Relaxed);
    if dropped != 0 {
        log_raw(format_args!("[movie] {dropped} lines dropped (the ring was full)"));
    }
}

fn now_ms() -> u64 {
    arm_get_system_tick() * 1000 / arm_get_system_tick_freq().max(1)
}

/// The target of the thunk `sym` (see the module doc), or `None` when the thunk looks different.
///
/// # Safety
/// `sym` is the address of a function in the text of a loaded module.
unsafe fn thunk_target(sym: usize) -> Option<usize> {
    let cbz = *((sym + 4) as *const u32);
    let b = *((sym + 8) as *const u32);
    // `cbz x0, +8` and `b imm26`.
    if cbz != 0xB400_0040 || b & 0xFC00_0000 != 0x1400_0000 {
        return None;
    }
    let imm = ((b & 0x03FF_FFFF) as i32) << 6 >> 6;
    Some((sym + 8).wrapping_add_signed(imm as isize * 4))
}

/// The implementation of method `i` and the implementation object of `this`. `Err` with the result for the game.
unsafe fn target(i: usize, this: *mut c_void) -> Result<(usize, *mut c_void), u32> {
    let f = IMPL[i].load(Ordering::Acquire);
    if f == 0 || f == usize::MAX {
        return Err(NO_DECODER);
    }
    let inner = *(this as *const *mut c_void).add(1);
    if inner.is_null() {
        return Err(NO_DECODER);
    }
    Ok((f, inner))
}

/// Finds the implementation behind each thunk, once the modules are linked (the entry calls it before the game
/// starts). The search goes through the symbol tables and takes time: done at the first call of each method (run
/// mario28, mario29) or at `RegisterClientEvents` (run mario30), it came right at the start of the video, and the
/// stall of the video (a race at that start) did not come.
pub fn resolve_all(linker: &Linker) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    for i in 0..NAMES.len() {
        let sym = linker.find_module_symbol(NAMES[i]).unwrap_or(0);
        let f = if sym == 0 { usize::MAX } else { unsafe { thunk_target(sym) }.unwrap_or(usize::MAX) };
        IMPL[i].store(f, Ordering::Release);
        push(LINE_THUNK, i, 0, 0, sym as u64, f as u64);
    }
}

fn event_index(ev: usize) -> Option<usize> {
    if ev == 0 {
        return None;
    }
    EVENTS.iter().position(|e| e.load(Ordering::Relaxed) == ev)
}

/// Registers the wrappers when the flag file is there.
pub fn register(linker: &mut Linker) {
    if !unsafe { crate::nso_loader::file_exists_non_dir("sdmc:/kanso/movie_trace") } {
        return;
    }
    let shims: [usize; 7] = [
        register_events as *const () as usize,
        get_output_format as *const () as usize,
        acquire_input as *const () as usize,
        send_input as *const () as usize,
        acquire_output as *const () as usize,
        release_output as *const () as usize,
        start as *const () as usize,
    ];
    for (name, addr) in NAMES.iter().zip(shims) {
        linker.register_shim(name, addr);
    }
    ON.store(true, Ordering::Relaxed);
    log_raw(format_args!("[movie] trace on (sdmc:/kanso/movie_trace)"));
}

/// Lines with the counts and the state of the registered events, for the thread dump.
pub fn summary(sink: &mut dyn FnMut(core::fmt::Arguments<'_>)) {
    if IMPL.iter().all(|o| o.load(Ordering::Relaxed) == 0) {
        return;
    }
    let c = |i: usize| (CALLS[i].load(Ordering::Relaxed), OK[i].load(Ordering::Relaxed));
    sink(format_args!(
        "[movie] calls (all, ok): acq-in {:?} send-in {:?} acq-out {:?} release-out {:?} format {:?} start {:?}",
        c(ACQ_IN),
        c(SEND_IN),
        c(ACQ_OUT),
        c(RELEASE_OUT),
        c(FORMAT),
        c(START)
    ));
    for (k, e) in EVENTS.iter().enumerate() {
        let ev = e.load(Ordering::Relaxed);
        if ev != 0 {
            // `nn::os::EventType`: the signalled flag at +0x10, the clear mode at +0x12, the broadcast counter at +0x14.
            let (set, mode, counter) =
                unsafe { (*((ev + 0x10) as *const u8), *((ev + 0x12) as *const u8), *((ev + 0x14) as *const u32)) };
            sink(format_args!("[movie] event {k} at 0x{ev:x}: signalled {set} clear mode {mode} counter {counter}"));
        }
    }
}

/// Counts a call and logs it while it is one of the first.
fn note(i: usize, rc: u32, a: u64, b: u64) {
    let n = CALLS[i].fetch_add(1, Ordering::Relaxed);
    if rc == 0 {
        OK[i].fetch_add(1, Ordering::Relaxed);
    }
    if n < LOG_FIRST {
        push(LINE_CALL, i, n, rc, a, b);
    }
}

unsafe extern "C" fn register_events(this: *mut c_void, events: *const usize) -> u32 {
    let mut evs = [0usize; 4];
    if !events.is_null() {
        for (k, e) in evs.iter_mut().enumerate() {
            *e = *events.add(k);
        }
    }
    for &e in &evs {
        if e != 0 && event_index(e).is_none() {
            if let Some(free) = EVENTS.iter().find(|s| s.load(Ordering::Relaxed) == 0) {
                free.store(e, Ordering::Relaxed);
            }
        }
    }
    let rc = match target(REGISTER, this) {
        Ok((f, inner)) => {
            let f: unsafe extern "C" fn(*mut c_void, *const usize) -> u32 = core::mem::transmute(f);
            f(inner, events)
        }
        Err(rc) => rc,
    };
    note(REGISTER, rc, this as u64, 0);
    rc
}

unsafe extern "C" fn get_output_format(this: *mut c_void, data: *mut c_void) -> u32 {
    let rc = match target(FORMAT, this) {
        Ok((f, inner)) => {
            let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32 = core::mem::transmute(f);
            f(inner, data)
        }
        Err(rc) => rc,
    };
    note(FORMAT, rc, this as u64, 0);
    rc
}

unsafe extern "C" fn acquire_input(this: *mut c_void, index: *mut i32, a: *mut i32) -> u32 {
    let rc = match target(ACQ_IN, this) {
        Ok((f, inner)) => {
            let f: unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> u32 = core::mem::transmute(f);
            f(inner, index, a)
        }
        Err(rc) => rc,
    };
    if rc == 0 {
        note(ACQ_IN, rc, if index.is_null() { u64::MAX } else { *index as u64 }, 0);
    } else {
        CALLS[ACQ_IN].fetch_add(1, Ordering::Relaxed);
    }
    rc
}

unsafe extern "C" fn send_input(this: *mut c_void, index: i32, offset: i32, size: i32, time: i64, flags: u32) -> u32 {
    let rc = match target(SEND_IN, this) {
        Ok((f, inner)) => {
            let f: unsafe extern "C" fn(*mut c_void, i32, i32, i32, i64, u32) -> u32 = core::mem::transmute(f);
            f(inner, index, offset, size, time, flags)
        }
        Err(rc) => rc,
    };
    note(SEND_IN, rc, (index as u32 as u64) << 32 | size as u32 as u64, time as u64);
    rc
}

unsafe extern "C" fn acquire_output(
    this: *mut c_void,
    index: *mut i32,
    time: *mut i64,
    flags: *mut u32,
    a: *mut i32,
) -> u32 {
    let rc = match target(ACQ_OUT, this) {
        Ok((f, inner)) => {
            let f: unsafe extern "C" fn(*mut c_void, *mut i32, *mut i64, *mut u32, *mut i32) -> u32 =
                core::mem::transmute(f);
            f(inner, index, time, flags, a)
        }
        Err(rc) => rc,
    };
    if rc == 0 {
        note(
            ACQ_OUT,
            rc,
            if index.is_null() { u64::MAX } else { *index as u64 },
            if time.is_null() { 0 } else { *time as u64 },
        );
    } else {
        // A failed look (no picture yet) is only counted, except the first ones.
        let n = CALLS[ACQ_OUT].fetch_add(1, Ordering::Relaxed);
        if n < 8 {
            push(LINE_CALL, ACQ_OUT, n, rc, u64::MAX, 0);
        }
    }
    rc
}

unsafe extern "C" fn release_output(this: *mut c_void, index: i32) -> u32 {
    let rc = match target(RELEASE_OUT, this) {
        Ok((f, inner)) => {
            let f: unsafe extern "C" fn(*mut c_void, i32) -> u32 = core::mem::transmute(f);
            f(inner, index)
        }
        Err(rc) => rc,
    };
    note(RELEASE_OUT, rc, index as u64, 0);
    rc
}

unsafe extern "C" fn start(this: *mut c_void) -> u32 {
    let rc = match target(START, this) {
        Ok((f, inner)) => {
            let f: unsafe extern "C" fn(*mut c_void) -> u32 = core::mem::transmute(f);
            f(inner)
        }
        Err(rc) => rc,
    };
    note(START, rc, this as u64, 0);
    rc
}

#[cfg(test)]
mod tests {
    use super::thunk_target;

    #[test]
    fn the_target_of_a_decoder_thunk_is_read_from_its_branch() {
        // The thunk of `movie::Decoder::AcquireOutputBufferIndex` in Super Mario Galaxy (subsdk0+0x126724),
        // with the first instruction already overwritten by the linker.
        let code: [u32; 5] = [0x1400_0000, 0xB400_0040, 0x1408_7FB9, 0x5282_0000, 0xD65F_03C0];
        let sym = code.as_ptr() as usize;
        assert_eq!(unsafe { thunk_target(sym) }, Some(sym + 8 + 0x8_7FB9 * 4));
    }

    #[test]
    fn a_function_that_is_not_such_a_thunk_is_left_alone() {
        let code: [u32; 5] = [0xA9BF_7BFD, 0x9100_03FD, 0x9400_0010, 0xA8C1_7BFD, 0xD65F_03C0];
        assert_eq!(unsafe { thunk_target(code.as_ptr() as usize) }, None);
    }
}
