//! Scripted controller input for runs without hands on the console.
//!
//! With the file `sdmc:/kanso/input_script` the loader attaches a virtual Pro Controller through the system's
//! `hid:dbg` service (HDLS, as `hiddbgAttachHdlsVirtualDevice` in libounce) and plays the steps of the file on
//! it. The game sees an ordinary controller: nothing in the game or its SDK is changed. A run can so reach a
//! place deep in a game (Super Smash Bros. Ultimate ends 1.5 s into a fight, after the rules menu and the
//! character select) while the Mac runs the loop and the Pico watchdog brings the console back after a crash.
//!
//! The file has one step per line; `#` starts a comment. Times are in milliseconds.
//!
//! ```text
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
use core::sync::atomic::{AtomicU32, Ordering};

/// The script file. Missing file: no virtual controller.
pub const SCRIPT_PATH: &str = "sdmc:/kanso/input_script";

/// How long `press` holds the buttons when the step gives no time.
const DEFAULT_PRESS_MS: u32 = 100;
/// The largest stick value (`JOYSTICK_MAX`).
const STICK_MAX: i32 = 0x7FFF;

/// One step of the script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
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

#[cfg(target_os = "none")]
mod device {
    //! The virtual controller and the thread that plays the script.

    use core::ffi::c_void;
    use core::sync::atomic::{AtomicU32, Ordering};

    use super::{Step, CAPTURE};
    use crate::ffi_switch::{svcSleepThread, threadCreate, threadStart, Thread};
    use crate::shims::core::log_rust;

    #[repr(C)]
    #[derive(Default)]
    struct HdlsSessionId {
        id: u64,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct HdlsHandle {
        handle: u64,
    }

    /// `HiddbgHdlsDeviceInfo` (9.0.0+).
    #[repr(C)]
    struct HdlsDeviceInfo {
        device_type: u8,
        npad_interface_type: u8,
        pad: [u8; 2],
        single_color_body: u32,
        single_color_buttons: u32,
        color_left_grip: u32,
        color_right_grip: u32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct AnalogStick {
        x: i32,
        y: i32,
    }

    /// `HiddbgHdlsState` (12.0.0+).
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct HdlsState {
        battery_level: u32,
        flags: u32,
        buttons: u64,
        stick_l: AnalogStick,
        stick_r: AnalogStick,
        accel: [f32; 3],
        angle: [f32; 3],
        attribute: u32,
        indicator: u8,
        pad: [u8; 3],
    }

    const _: () = assert!(core::mem::size_of::<HdlsDeviceInfo>() == 20);
    const _: () = assert!(core::mem::size_of::<HdlsState>() == 64);

    unsafe extern "C" {
        fn hiddbgInitialize() -> u32;
        fn hiddbgAttachHdlsWorkBuffer(session: *mut HdlsSessionId, buffer: *mut c_void, size: usize) -> u32;
        fn hiddbgAttachHdlsVirtualDevice(handle: *mut HdlsHandle, info: *const HdlsDeviceInfo) -> u32;
        fn hiddbgSetHdlsState(handle: HdlsHandle, state: *const HdlsState) -> u32;
    }

    /// `HidDeviceType_FullKey3`: a Pro Controller.
    const DEVICE_FULL_KEY: u8 = 3;
    /// `HidNpadInterfaceType_Bluetooth`: a controller of its own, not merged with another.
    const INTERFACE_BLUETOOTH: u8 = 1;
    const WORK_SIZE: usize = 0x1000;

    #[repr(C, align(4096))]
    struct WorkBuffer([u8; WORK_SIZE]);
    static mut WORK: WorkBuffer = WorkBuffer([0; WORK_SIZE]);

    static mut THREAD: Thread = unsafe { core::mem::zeroed() };
    #[repr(C, align(16))]
    struct Stack([u8; 0x8000]);
    static mut STACK: Stack = Stack([0; 0x8000]);
    /// The steps, made on the main thread before the script thread starts; read by that thread only.
    static mut STEPS: alloc::vec::Vec<Step> = alloc::vec::Vec::new();
    static NEXT_PICTURE: AtomicU32 = AtomicU32::new(1);

    fn sleep_ms(ms: u32) {
        unsafe { svcSleepThread(i64::from(ms) * 1_000_000) };
    }

    struct Pad {
        handle: HdlsHandle,
        state: HdlsState,
    }

    impl Pad {
        fn send(&self) -> u32 {
            unsafe { hiddbgSetHdlsState(self.handle, &self.state) }
        }
    }

    fn attach() -> Option<Pad> {
        unsafe {
            let rc = hiddbgInitialize();
            if rc != 0 {
                log_rust(format_args!("[input] hid:dbg refused: rc=0x{rc:x}; no virtual controller"));
                return None;
            }
            let mut session = HdlsSessionId::default();
            let work = core::ptr::addr_of_mut!(WORK).cast::<c_void>();
            let rc = hiddbgAttachHdlsWorkBuffer(&mut session, work, WORK_SIZE);
            if rc != 0 {
                log_rust(format_args!("[input] AttachHdlsWorkBuffer failed: rc=0x{rc:x}"));
                return None;
            }
            let info = HdlsDeviceInfo {
                device_type: DEVICE_FULL_KEY,
                npad_interface_type: INTERFACE_BLUETOOTH,
                pad: [0; 2],
                single_color_body: 0xFF32_3232,
                single_color_buttons: 0xFFE6_E6E6,
                color_left_grip: 0xFF32_3232,
                color_right_grip: 0xFF32_3232,
            };
            let mut handle = HdlsHandle::default();
            let rc = hiddbgAttachHdlsVirtualDevice(&mut handle, &info);
            if rc != 0 {
                log_rust(format_args!("[input] AttachHdlsVirtualDevice failed: rc=0x{rc:x}"));
                return None;
            }
            let pad = Pad { handle, state: HdlsState { battery_level: 4, flags: 1, ..HdlsState::default() } };
            let rc = pad.send();
            log_rust(format_args!(
                "[input] virtual Pro Controller attached: session=0x{:x} handle=0x{:x} first state rc=0x{rc:x}",
                session.id, handle.handle
            ));
            Some(pad)
        }
    }

    /// Frames shown so far: NVN titles count in `present`, Vulkan titles in `pass_present`.
    fn present_count() -> u32 {
        crate::ovk_vk::present::present_count().wrapping_add(crate::ovk_vk::pass_present::pass_present_count())
    }

    unsafe extern "C" fn run(_: *mut c_void) {
        // The game first: the virtual controller comes when the game shows its first frame, or after 30 s.
        let mut waited = 0;
        while present_count() == 0 && waited < 30_000 {
            sleep_ms(100);
            waited += 100;
        }
        let Some(mut pad) = attach() else {
            return;
        };
        // Give the system and the game a moment to see the new controller.
        sleep_ms(1000);
        let steps = &*core::ptr::addr_of!(STEPS);
        for (i, step) in steps.iter().enumerate() {
            log_rust(format_args!("[input] step {}/{}: {step:?} (frame {})", i + 1, steps.len(), present_count()));
            match step {
                Step::Wait(ms) => sleep_ms(*ms),
                Step::Frames(n) => {
                    let until = present_count().wrapping_add(*n);
                    while present_count().wrapping_sub(until) as i32 <= 0 && present_count() != until {
                        sleep_ms(5);
                    }
                }
                Step::Press { buttons, ms } => {
                    pad.state.buttons |= buttons;
                    pad.send();
                    sleep_ms(*ms);
                    pad.state.buttons &= !buttons;
                    pad.send();
                }
                Step::Hold(buttons) => {
                    pad.state.buttons |= buttons;
                    pad.send();
                }
                Step::Release => {
                    pad.state.buttons = 0;
                    pad.send();
                }
                Step::Stick { right, x, y, ms } => {
                    let set = |pad: &mut Pad, x: i32, y: i32| {
                        let s = if *right { &mut pad.state.stick_r } else { &mut pad.state.stick_l };
                        s.x = x;
                        s.y = y;
                    };
                    set(&mut pad, *x, *y);
                    pad.send();
                    if let Some(ms) = ms {
                        sleep_ms(*ms);
                        set(&mut pad, 0, 0);
                        pad.send();
                    }
                }
                Step::Capture => {
                    let k = NEXT_PICTURE.fetch_add(1, Ordering::Relaxed);
                    CAPTURE.store(k, Ordering::Release);
                    log_rust(format_args!("[input] picture frame_{k}.bmp asked for"));
                    sleep_ms(200);
                }
                Step::Log(text) => log_rust(format_args!("[input] {text}")),
            }
        }
        log_rust(format_args!("[input] script done at frame {}", present_count()));
    }

    /// Reads the script and starts its thread. Called once on the loader's main thread.
    pub unsafe fn start() {
        let Some(raw) = crate::nso_loader::read_file_bytes(super::SCRIPT_PATH) else {
            return;
        };
        let text = core::str::from_utf8(&raw).unwrap_or("");
        let steps = match super::parse(text) {
            Ok(s) => s,
            Err(e) => {
                log_rust(format_args!("[input] {}: {e}; the script does not run", super::SCRIPT_PATH));
                return;
            }
        };
        log_rust(format_args!("[input] script with {} steps", steps.len()));
        *core::ptr::addr_of_mut!(STEPS) = steps;
        let stack = core::ptr::addr_of_mut!(STACK).cast::<c_void>();
        let rc = threadCreate(core::ptr::addr_of_mut!(THREAD), run, core::ptr::null_mut(), stack, 0x8000, 0x2C, -2);
        let rc = if rc == 0 { threadStart(core::ptr::addr_of_mut!(THREAD)) } else { rc };
        if rc != 0 {
            log_rust(format_args!("[input] script thread failed: rc=0x{rc:x}"));
        }
    }
}

/// Reads `sdmc:/kanso/input_script` and starts the virtual controller, if the file is there.
///
/// # Safety
/// Call once, on the loader's main thread, after the log is open.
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

    #[test]
    fn a_capture_is_taken_once() {
        CAPTURE.store(3, Ordering::Release);
        assert_eq!(take_capture(), Some(3));
        assert_eq!(take_capture(), None);
    }
}
