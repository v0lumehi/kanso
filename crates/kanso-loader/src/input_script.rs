//! Scripted controller input for runs without hands on the console.
//!
//! With the file `sdmc:/kanso/input_script` the loader binds the game's controller reads
//! (`nn::hid::GetNpadState(s)`, imported from the SDK module) to wrappers: each calls the game's own function and
//! then adds the buttons and sticks the script holds now, for player 1 or handheld when that controller is
//! connected. With a USB recovery pad attached, `target handheld` prevents the same scripted button press
//! from joining a second player. Physical input from the pad still reaches the game.
//!
//! Everything stays in the game process. The first version attached a virtual controller through the system's
//! `hid:dbg` service; after a crash of the game with that controller attached, the console froze at the next
//! start of Kanso (runs ssbu41, ssbu42, 2026-12-10): the system kept a controller whose process was gone.
//!
//! The file has one step per line; `#` starts a comment. Times are in milliseconds.
//!
//! ```text
//! target handheld      # only handheld; target default restores player 1 and handheld
//! frames 60            # wait until the game has shown 60 more frames
//! wait 2000            # wait 2 s
//! press A              # press A for 100 ms, then release it
//! press A+R 300        # press A and R together for 300 ms
//! hold ZR              # press ZR and keep it pressed
//! release              # release every button
//! stick L 0 32767 500  # left stick up for 500 ms, then back to the middle
//! stick R 32767 0      # right stick right, kept
//! capture              # a picture of the next frame: frame_<k>.bmp in the run folder
//! log text             # a line `[input] text` in loader.log
//! ```
//!
//! Buttons: A B X Y L R ZL ZR PLUS MINUS UP DOWN LEFT RIGHT LSTICK RSTICK. Each step is logged before it runs,
//! so the log says how far the script came.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// The script file. Missing file: no virtual controller.
pub const SCRIPT_PATH: &str = "sdmc:/kanso/input_script";

/// How long `press` holds the buttons when the step gives no time.
const DEFAULT_PRESS_MS: u32 = 100;
/// The largest stick value (`JOYSTICK_MAX`).
const STICK_MAX: i32 = 0x7FFF;

/// One step of the script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    HandheldOnly(bool),
    Wait(u32),
    Frames(u32),
    Press { buttons: u64, ms: u32 },
    Hold(u64),
    Release,
    Stick { right: bool, x: i32, y: i32, ms: Option<u32> },
    Capture,
    Log(String),
}

/// The `HidNpadButton` bit of a button name.
fn button_bit(name: &str) -> Option<u64> {
    let bit = match name.to_ascii_uppercase().as_str() {
        "A" => 0,
        "B" => 1,
        "X" => 2,
        "Y" => 3,
        "LSTICK" => 4,
        "RSTICK" => 5,
        "L" => 6,
        "R" => 7,
        "ZL" => 8,
        "ZR" => 9,
        "PLUS" => 10,
        "MINUS" => 11,
        "LEFT" => 12,
        "UP" => 13,
        "RIGHT" => 14,
        "DOWN" => 15,
        _ => return None,
    };
    Some(1u64 << bit)
}

/// The button mask of `A+R`-style text.
fn buttons(text: &str) -> Result<u64, String> {
    let mut mask = 0;
    for name in text.split('+') {
        mask |= button_bit(name.trim()).ok_or_else(|| alloc::format!("unknown button '{name}'"))?;
    }
    Ok(mask)
}

fn number<T: core::str::FromStr>(text: Option<&str>, what: &str) -> Result<T, String> {
    let text = text.ok_or_else(|| alloc::format!("{what} is missing"))?;
    text.parse().map_err(|_| alloc::format!("{what} '{text}' is not a number"))
}

fn stick_value(text: Option<&str>, what: &str) -> Result<i32, String> {
    let v: i32 = number(text, what)?;
    if v.abs() > STICK_MAX {
        return Err(alloc::format!("{what} {v} is outside -{STICK_MAX}..{STICK_MAX}"));
    }
    Ok(v)
}

/// Parses one line. `Ok(None)` for an empty line or a comment.
pub fn parse_line(line: &str) -> Result<Option<Step>, String> {
    let line = line.split('#').next().unwrap_or("").trim();
    if line.is_empty() {
        return Ok(None);
    }
    let mut words = line.split_whitespace();
    let Some(cmd) = words.next() else {
        return Ok(None);
    };
    let step = match cmd.to_ascii_lowercase().as_str() {
        "target" => match words.next() {
            Some("handheld") => Step::HandheldOnly(true),
            Some("default") => Step::HandheldOnly(false),
            _ => return Err("expected target handheld or target default".into()),
        },
        "wait" => Step::Wait(number(words.next(), "the time")?),
        "frames" => Step::Frames(number(words.next(), "the frame count")?),
        "press" => {
            let buttons = buttons(words.next().ok_or("the buttons are missing")?)?;
            let ms = match words.next() {
                Some(t) => number(Some(t), "the time")?,
                None => DEFAULT_PRESS_MS,
            };
            Step::Press { buttons, ms }
        }
        "hold" => Step::Hold(buttons(words.next().ok_or("the buttons are missing")?)?),
        "release" => Step::Release,
        "stick" => {
            let right = match words.next().map(str::to_ascii_uppercase).as_deref() {
                Some("L") => false,
                Some("R") => true,
                _ => return Err(String::from("the stick must be L or R")),
            };
            let x = stick_value(words.next(), "x")?;
            let y = stick_value(words.next(), "y")?;
            let ms = match words.next() {
                Some(t) => Some(number(Some(t), "the time")?),
                None => None,
            };
            Step::Stick { right, x, y, ms }
        }
        "capture" => Step::Capture,
        "log" => Step::Log(String::from(line[cmd.len()..].trim())),
        other => return Err(alloc::format!("unknown step '{other}'")),
    };
    if let Some(extra) = words.next() {
        if !matches!(step, Step::Log(_)) {
            return Err(alloc::format!("'{extra}' is too much"));
        }
    }
    Ok(Some(step))
}

/// Parses a whole script. An error names the line (from 1).
pub fn parse(text: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for (i, line) in text.lines().enumerate() {
        match parse_line(line) {
            Ok(Some(s)) => steps.push(s),
            Ok(None) => {}
            Err(e) => return Err(alloc::format!("line {}: {e}", i + 1)),
        }
    }
    Ok(steps)
}

/// A picture the script asked for: 0 for none, else `k` for `frame_<k>.bmp`.
static CAPTURE: AtomicU32 = AtomicU32::new(0);

/// For the present: the picture the script asked for, once.
pub fn take_capture() -> Option<u32> {
    match CAPTURE.swap(0, Ordering::AcqRel) {
        0 => None,
        k => Some(k),
    }
}

// ---------------------------------------------------------------------------
// Input into the game's own controller reads
// ---------------------------------------------------------------------------

/// Buttons the script holds now (`HidNpadButton` bits).
static BUTTONS: AtomicU64 = AtomicU64::new(0);
/// Stick values the script sets: x in the low 32 bits, y in the high 32 bits; used while the flag is set.
static STICK: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
static STICK_ON: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
/// Wrapper calls, states changed, and the npad ids seen connected (bit = id, Handheld 0x20 = bit 32).
static READS: AtomicU32 = AtomicU32::new(0);
static CHANGED: AtomicU32 = AtomicU32::new(0);
static IDS_SEEN: AtomicU64 = AtomicU64::new(0);
static HANDHELD_ONLY: AtomicBool = AtomicBool::new(false);

/// `NpadIdType::No1` and `NpadIdType::Handheld`: the script plays player 1.
const NPAD_NO1: u32 = 0;
const NPAD_HANDHELD: u32 = 0x20;
/// `nn::hid::NpadBaseState`: sampling number (8), buttons (8), stick L (8), stick R (8), attributes (4), pad.
const STATE_SIZE: usize = 0x28;
const OFF_BUTTONS: usize = 8;
const OFF_STICK: [usize; 2] = [16, 24];
const OFF_ATTRIBUTES: usize = 32;
/// `NpadAttribute::IsConnected`.
const ATTR_CONNECTED: u32 = 1;

fn pack_stick(x: i32, y: i32) -> u64 {
    u64::from(x as u32) | (u64::from(y as u32) << 32)
}

fn unpack_stick(v: u64) -> (i32, i32) {
    (v as u32 as i32, (v >> 32) as u32 as i32)
}

/// Puts the script's input into one controller state the game read (`state`, at least [`STATE_SIZE`]
/// bytes) for npad `id`. Only player 1 and handheld, and only a connected controller, so the script never
/// adds a controller the game does not have. Returns whether it changed the state.
pub(crate) fn apply(state: &mut [u8], id: u32, buttons: u64, sticks: [Option<(i32, i32)>; 2]) -> bool {
    if state.len() < STATE_SIZE || (id != NPAD_NO1 && id != NPAD_HANDHELD) {
        return false;
    }
    let attrs = u32::from_le_bytes([
        state[OFF_ATTRIBUTES],
        state[OFF_ATTRIBUTES + 1],
        state[OFF_ATTRIBUTES + 2],
        state[OFF_ATTRIBUTES + 3],
    ]);
    if attrs & ATTR_CONNECTED == 0 || (buttons == 0 && sticks.iter().all(Option::is_none)) {
        return false;
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(&state[OFF_BUTTONS..OFF_BUTTONS + 8]);
    let held = u64::from_le_bytes(b) | buttons;
    state[OFF_BUTTONS..OFF_BUTTONS + 8].copy_from_slice(&held.to_le_bytes());
    for (i, stick) in sticks.iter().enumerate() {
        if let Some((x, y)) = stick {
            let o = OFF_STICK[i];
            state[o..o + 4].copy_from_slice(&x.to_le_bytes());
            state[o + 4..o + 8].copy_from_slice(&y.to_le_bytes());
        }
    }
    true
}

/// Runs on the game's thread, outside the shim lock: atomics only, no log, no allocation (`movie_trace.rs`).
unsafe fn inject(states: *mut u8, count: usize, id: *const u32) {
    READS.fetch_add(1, Ordering::Relaxed);
    if states.is_null() || id.is_null() {
        return;
    }
    let id = *id;
    let buttons = BUTTONS.load(Ordering::Relaxed);
    let sticks =
        [0, 1].map(|i| STICK_ON[i].load(Ordering::Relaxed).then(|| unpack_stick(STICK[i].load(Ordering::Relaxed))));
    for k in 0..count {
        let state = core::slice::from_raw_parts_mut(states.add(k * STATE_SIZE), STATE_SIZE);
        if k == 0 && id < 64 && state[OFF_ATTRIBUTES] & ATTR_CONNECTED as u8 != 0 {
            IDS_SEEN.fetch_or(1 << id, Ordering::Relaxed);
        }
        if HANDHELD_ONLY.load(Ordering::Relaxed) && id != NPAD_HANDHELD {
            continue;
        }
        if apply(state, id, buttons, sticks) {
            CHANGED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// A wrapper of `nn::hid::GetNpadState(State*, NpadIdType const&)`: the game's own function, then the script.
macro_rules! one_state {
    ($name:ident, $slot:ident) => {
        static $slot: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn $name(out: *mut u8, id: *const u32) {
            let f = $slot.load(Ordering::Acquire);
            if f != 0 {
                let real: unsafe extern "C" fn(*mut u8, *const u32) = core::mem::transmute(f);
                real(out, id);
            }
            inject(out, 1, id);
        }
    };
}

/// A wrapper of `nn::hid::GetNpadStates(State*, int, NpadIdType const&) -> int` for the states of
/// [`STATE_SIZE`] bytes.
macro_rules! many_states {
    ($name:ident, $slot:ident) => {
        static $slot: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn $name(out: *mut u8, count: i32, id: *const u32) -> i32 {
            let f = $slot.load(Ordering::Acquire);
            if f == 0 {
                return 0;
            }
            let real: unsafe extern "C" fn(*mut u8, i32, *const u32) -> i32 = core::mem::transmute(f);
            let got = real(out, count, id);
            inject(out, got.clamp(0, count.max(0)) as usize, id);
            got
        }
    };
}

one_state!(get_full_key, ORIG_FULL_KEY);
one_state!(get_handheld, ORIG_HANDHELD);
one_state!(get_joy_dual, ORIG_JOY_DUAL);
one_state!(get_joy_left, ORIG_JOY_LEFT);
one_state!(get_joy_right, ORIG_JOY_RIGHT);
one_state!(get_gc, ORIG_GC);
many_states!(get_full_key_n, ORIG_FULL_KEY_N);
many_states!(get_handheld_n, ORIG_HANDHELD_N);
many_states!(get_joy_dual_n, ORIG_JOY_DUAL_N);

/// The game's controller reads and their wrappers.
fn wrappers() -> [(&'static str, usize, &'static AtomicUsize); 9] {
    [
        ("_ZN2nn3hid12GetNpadStateEPNS0_16NpadFullKeyStateERKj", get_full_key as *const () as usize, &ORIG_FULL_KEY),
        ("_ZN2nn3hid12GetNpadStateEPNS0_17NpadHandheldStateERKj", get_handheld as *const () as usize, &ORIG_HANDHELD),
        ("_ZN2nn3hid12GetNpadStateEPNS0_16NpadJoyDualStateERKj", get_joy_dual as *const () as usize, &ORIG_JOY_DUAL),
        ("_ZN2nn3hid12GetNpadStateEPNS0_16NpadJoyLeftStateERKj", get_joy_left as *const () as usize, &ORIG_JOY_LEFT),
        ("_ZN2nn3hid12GetNpadStateEPNS0_17NpadJoyRightStateERKj", get_joy_right as *const () as usize, &ORIG_JOY_RIGHT),
        ("_ZN2nn3hid12GetNpadStateEPNS0_11NpadGcStateERKj", get_gc as *const () as usize, &ORIG_GC),
        (
            "_ZN2nn3hid13GetNpadStatesEPNS0_16NpadFullKeyStateEiRKj",
            get_full_key_n as *const () as usize,
            &ORIG_FULL_KEY_N,
        ),
        (
            "_ZN2nn3hid13GetNpadStatesEPNS0_17NpadHandheldStateEiRKj",
            get_handheld_n as *const () as usize,
            &ORIG_HANDHELD_N,
        ),
        (
            "_ZN2nn3hid13GetNpadStatesEPNS0_16NpadJoyDualStateEiRKj",
            get_joy_dual_n as *const () as usize,
            &ORIG_JOY_DUAL_N,
        ),
    ]
}

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// True when `sdmc:/kanso/input_script` was loaded for an unattended scripted run.
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// The steps read at the link; the script thread reads them after the link only.
static mut STEPS: Vec<Step> = Vec::new();

/// Reads `sdmc:/kanso/input_script` and, when it parses, binds the game's controller reads to the wrappers.
/// Called before the link.
///
/// # Safety
/// Call once, on the loader's main thread, before the modules are linked.
pub unsafe fn register(linker: &mut crate::elf_link::Linker) {
    let Some(raw) = crate::nso_loader::read_file_bytes(SCRIPT_PATH) else {
        return;
    };
    let text = core::str::from_utf8(&raw).unwrap_or("");
    let steps = match parse(text) {
        Ok(s) => s,
        Err(e) => {
            crate::shims::core::log_raw(format_args!("[input] {SCRIPT_PATH}: {e}; the script does not run"));
            return;
        }
    };
    crate::shims::core::log_raw(format_args!("[input] script with {} steps; controller reads wrapped", steps.len()));
    ACTIVE.store(true, Ordering::Relaxed);
    *core::ptr::addr_of_mut!(STEPS) = steps;
    for (name, wrapper, original) in wrappers() {
        linker.register_wrapper(name, wrapper, original);
    }
}

#[cfg(target_os = "none")]
mod device {
    //! The thread that plays the script.

    use core::ffi::c_void;
    use core::sync::atomic::{AtomicU32, Ordering};

    use super::{pack_stick, Step, BUTTONS, CAPTURE, CHANGED, IDS_SEEN, READS, STEPS, STICK, STICK_ON};
    use crate::ffi_switch::{svcSleepThread, threadCreate, threadStart, Thread};
    use crate::shims::core::{log_raw, log_rust};

    static mut THREAD: Thread = unsafe { core::mem::zeroed() };
    #[repr(C, align(4096))]
    struct Stack([u8; 0x8000]);
    static mut STACK: Stack = Stack([0; 0x8000]);
    static NEXT_PICTURE: AtomicU32 = AtomicU32::new(1);

    fn sleep_ms(ms: u32) {
        unsafe { svcSleepThread(i64::from(ms) * 1_000_000) };
    }

    /// Frames shown so far: NVN titles count in `present`, Vulkan titles in `pass_present`.
    fn present_count() -> u32 {
        crate::ovk_vk::present::present_count()
            .wrapping_add(crate::ovk_vk::pass_present::pass_present_count())
            .wrapping_add(crate::svc::sw2_vi2::total_presents())
    }

    fn set_stick(i: usize, x: i32, y: i32, on: bool) {
        STICK[i].store(pack_stick(x, y), Ordering::Relaxed);
        STICK_ON[i].store(on, Ordering::Relaxed);
    }

    unsafe extern "C" fn run(_: *mut c_void) {
        // The game first: the script starts when the game shows its first frame, or after 30 s.
        let mut waited = 0;
        while present_count() == 0 && waited < 30_000 {
            sleep_ms(100);
            waited += 100;
        }
        let steps = &*core::ptr::addr_of!(STEPS);
        for (i, step) in steps.iter().enumerate() {
            log_raw(format_args!(
                "[input] step {}/{}: {step:?} (frame {}, reads {} changed {} ids 0x{:x})",
                i + 1,
                steps.len(),
                present_count(),
                READS.load(Ordering::Relaxed),
                CHANGED.load(Ordering::Relaxed),
                IDS_SEEN.load(Ordering::Relaxed)
            ));
            match step {
                Step::HandheldOnly(on) => super::HANDHELD_ONLY.store(*on, Ordering::Relaxed),
                Step::Wait(ms) => sleep_ms(*ms),
                Step::Frames(n) => {
                    let start = present_count();
                    while present_count().wrapping_sub(start) < *n {
                        sleep_ms(5);
                    }
                }
                Step::Press { buttons, ms } => {
                    BUTTONS.fetch_or(*buttons, Ordering::Relaxed);
                    sleep_ms(*ms);
                    BUTTONS.fetch_and(!*buttons, Ordering::Relaxed);
                }
                Step::Hold(buttons) => {
                    BUTTONS.fetch_or(*buttons, Ordering::Relaxed);
                }
                Step::Release => BUTTONS.store(0, Ordering::Relaxed),
                Step::Stick { right, x, y, ms } => {
                    let i = usize::from(*right);
                    set_stick(i, *x, *y, true);
                    if let Some(ms) = ms {
                        sleep_ms(*ms);
                        set_stick(i, 0, 0, false);
                    }
                }
                Step::Capture => {
                    let k = NEXT_PICTURE.fetch_add(1, Ordering::Relaxed);
                    CAPTURE.store(k, Ordering::Release);
                    log_raw(format_args!("[input] picture frame_{k}.bmp asked for"));
                    sleep_ms(200);
                }
                Step::Log(text) => log_raw(format_args!("[input] {text}")),
            }
        }
        BUTTONS.store(0, Ordering::Relaxed);
        set_stick(0, 0, 0, false);
        set_stick(1, 0, 0, false);
        log_raw(format_args!(
            "[input] script done at frame {} (reads {} changed {} ids 0x{:x})",
            present_count(),
            READS.load(Ordering::Relaxed),
            CHANGED.load(Ordering::Relaxed),
            IDS_SEEN.load(Ordering::Relaxed)
        ));
    }

    /// Starts the script thread, if [`super::register`] read a script.
    pub unsafe fn start() {
        if (*core::ptr::addr_of!(STEPS)).is_empty() {
            return;
        }
        let thr = core::ptr::addr_of_mut!(THREAD);
        let stack = core::ptr::addr_of_mut!(STACK).cast::<c_void>();
        let mut rc = 1;
        for prio in [0x1C, 0x2C, 0x3B] {
            rc = threadCreate(thr, run, core::ptr::null_mut(), stack, 0x8000, prio, -2);
            if rc == 0 {
                rc = threadStart(thr);
                break;
            }
        }
        let cores_rc = if rc == 0 { crate::bootwd::allow_all_cores(thr) } else { 0 };
        log_rust(format_args!("[input] script thread rc=0x{rc:x} cores_rc=0x{cores_rc:x}"));
    }
}

/// Starts the script thread, if [`register`] read a script.
///
/// # Safety
/// Call once, on the loader's main thread, after the log is open and the modules are linked.
pub unsafe fn start() {
    #[cfg(target_os = "none")]
    device::start();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_parses_into_steps() {
        let text = "# go to the fight\nframes 60\nwait 2000\npress A\npress A+R 300  # both\nhold ZR\nrelease\n\
                    stick L 0 32767 500\nstick R 32767 0\ncapture\nlog in the rules menu\n";
        let steps = parse(text).unwrap();
        assert_eq!(
            steps,
            [
                Step::Frames(60),
                Step::Wait(2000),
                Step::Press { buttons: 1, ms: 100 },
                Step::Press { buttons: 1 | 1 << 7, ms: 300 },
                Step::Hold(1 << 9),
                Step::Release,
                Step::Stick { right: false, x: 0, y: 32767, ms: Some(500) },
                Step::Stick { right: true, x: 32767, y: 0, ms: None },
                Step::Capture,
                Step::Log(String::from("in the rules menu")),
            ]
        );
    }

    #[test]
    fn a_wrong_line_is_named() {
        assert_eq!(parse("wait 10\npress Q\n").unwrap_err(), "line 2: unknown button 'Q'");
        assert_eq!(parse("stick L 0 40000\n").unwrap_err(), "line 1: y 40000 is outside -32767..32767");
        assert_eq!(parse("jump\n").unwrap_err(), "line 1: unknown step 'jump'");
        assert_eq!(parse("wait 10 20\n").unwrap_err(), "line 1: '20' is too much");
    }

    fn state(id_connected: bool, buttons: u64) -> [u8; STATE_SIZE] {
        let mut s = [0u8; STATE_SIZE];
        s[OFF_BUTTONS..OFF_BUTTONS + 8].copy_from_slice(&buttons.to_le_bytes());
        s[OFF_STICK[0]..OFF_STICK[0] + 4].copy_from_slice(&100i32.to_le_bytes());
        if id_connected {
            s[OFF_ATTRIBUTES] = 1;
        }
        s
    }

    #[test]
    fn handheld_script_does_not_join_a_second_player_on_the_usb_pad() {
        let mut pad = state(true, 0);
        let mut handheld = pad;
        let steps = parse("target handheld\npress A\ntarget default").unwrap();
        assert_eq!(steps[0], Step::HandheldOnly(true));
        assert_eq!(steps[2], Step::HandheldOnly(false));
        HANDHELD_ONLY.store(true, Ordering::Relaxed);
        BUTTONS.store(1, Ordering::Relaxed);
        unsafe {
            inject(pad.as_mut_ptr(), 1, &NPAD_NO1);
            inject(handheld.as_mut_ptr(), 1, &NPAD_HANDHELD);
        }
        BUTTONS.store(0, Ordering::Relaxed);
        HANDHELD_ONLY.store(false, Ordering::Relaxed);
        assert_eq!(pad, state(true, 0));
        assert_eq!(handheld, state(true, 1));
    }

    #[test]
    fn script_input_joins_the_players_own_input() {
        let mut s = state(true, 1 << 1);
        assert!(apply(&mut s, NPAD_NO1, 1, [None, Some((5, -7))]));
        assert_eq!(u64::from_le_bytes(s[8..16].try_into().unwrap()), 0b11);
        // The left stick keeps the player's value, the right one takes the script's.
        assert_eq!(i32::from_le_bytes(s[16..20].try_into().unwrap()), 100);
        assert_eq!(i32::from_le_bytes(s[24..28].try_into().unwrap()), 5);
        assert_eq!(i32::from_le_bytes(s[28..32].try_into().unwrap()), -7);
        let mut h = state(true, 0);
        assert!(apply(&mut h, NPAD_HANDHELD, 1 << 7, [None, None]));
        assert_eq!(u64::from_le_bytes(h[8..16].try_into().unwrap()), 1 << 7);
    }

    #[test]
    fn no_input_for_other_players_or_absent_controllers() {
        let mut s = state(true, 0);
        assert!(!apply(&mut s, 1, 1, [None, None]), "player 2");
        let mut s = state(false, 0);
        assert!(!apply(&mut s, NPAD_NO1, 1, [None, None]), "not connected");
        assert_eq!(s, state(false, 0));
        let mut s = state(true, 0);
        assert!(!apply(&mut s, NPAD_NO1, 0, [None, None]), "nothing to add");
        assert!(!apply(&mut [0u8; 8], NPAD_NO1, 1, [None, None]), "short state");
    }

    #[test]
    fn stick_values_pack_and_unpack() {
        for (x, y) in [(0, 0), (32767, -32767), (-1, 1)] {
            assert_eq!(unpack_stick(pack_stick(x, y)), (x, y));
        }
    }

    #[test]
    fn a_capture_is_taken_once() {
        CAPTURE.store(3, Ordering::Release);
        assert_eq!(take_capture(), Some(3));
        assert_eq!(take_capture(), None);
    }
}
