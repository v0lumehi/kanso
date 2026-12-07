//! Switch 2 HID pad/stick auto-repeat, touch scaling, clock, and battery polling.

use alloc::vec::Vec;

use kanso_core::platform::InputAction;

use crate::ffi::{
    HidAnalogStickState, HID_NPAD_BUTTON_A, HID_NPAD_BUTTON_B, HID_NPAD_BUTTON_DOWN,
    HID_NPAD_BUTTON_L, HID_NPAD_BUTTON_LEFT, HID_NPAD_BUTTON_MINUS, HID_NPAD_BUTTON_PLUS,
    HID_NPAD_BUTTON_R, HID_NPAD_BUTTON_RIGHT, HID_NPAD_BUTTON_UP, HID_NPAD_BUTTON_X,
    HID_NPAD_BUTTON_Y, HID_NPAD_BUTTON_ZL, HID_NPAD_BUTTON_ZR,
};

pub const STICK_DEADZONE: i32 = 16000;
pub const REPEAT_INITIAL_DELAY: f32 = 0.28;
pub const REPEAT_INTERVAL: f32 = 0.11;

pub struct InputState {
    pub stick_dir_x: i32,
    pub stick_dir_y: i32,
    pub stick_timer_x: f32,
    pub stick_timer_y: f32,
    pub prev_touch_down: bool,
    pub last_touch_x: f32,
    pub last_touch_y: f32,
}

impl InputState {
    pub const fn new() -> Self {
        Self {
            stick_dir_x: 0,
            stick_dir_y: 0,
            stick_timer_x: 0.0,
            stick_timer_y: 0.0,
            prev_touch_down: false,
            last_touch_x: 0.0,
            last_touch_y: 0.0,
        }
    }

    pub fn step_actions(
        &mut self,
        down: u64,
        held: u64,
        stick: HidAnalogStickState,
        dt: f32,
    ) -> Vec<InputAction> {
        let mut events = Vec::with_capacity(16);
        let mut push_ev = |act: InputAction| {
            if events.len() < 32 {
                events.push(act);
            }
        };

        if (down & HID_NPAD_BUTTON_LEFT) != 0 {
            push_ev(InputAction::Left);
        }
        if (down & HID_NPAD_BUTTON_RIGHT) != 0 {
            push_ev(InputAction::Right);
        }
        if (down & HID_NPAD_BUTTON_UP) != 0 {
            push_ev(InputAction::Up);
        }
        if (down & HID_NPAD_BUTTON_DOWN) != 0 {
            push_ev(InputAction::Down);
        }
        if (down & HID_NPAD_BUTTON_A) != 0 {
            push_ev(InputAction::Activate);
        }
        if (down & HID_NPAD_BUTTON_B) != 0 {
            push_ev(InputAction::Back);
        }
        if (down & HID_NPAD_BUTTON_Y) != 0 {
            push_ev(InputAction::Options);
        }
        if (down & HID_NPAD_BUTTON_X) != 0 {
            push_ev(InputAction::Play);
        }
        if (down & (HID_NPAD_BUTTON_L | HID_NPAD_BUTTON_ZL)) != 0 {
            push_ev(InputAction::PrevTab);
        }
        if (down & (HID_NPAD_BUTTON_R | HID_NPAD_BUTTON_ZR)) != 0 {
            push_ev(InputAction::NextTab);
        }
        if (down & HID_NPAD_BUTTON_MINUS) != 0 {
            push_ev(InputAction::QuickMenu);
        }
        if (down & HID_NPAD_BUTTON_PLUS) != 0 {
            push_ev(InputAction::Menu);
        }

        let dir_x = if (held & HID_NPAD_BUTTON_RIGHT) != 0 {
            1
        } else if (held & HID_NPAD_BUTTON_LEFT) != 0 {
            -1
        } else if stick.x > STICK_DEADZONE {
            1
        } else if stick.x < -STICK_DEADZONE {
            -1
        } else {
            0
        };
        if dir_x != 0 {
            if dir_x != self.stick_dir_x {
                let dpad_just_pressed = (dir_x < 0 && (down & HID_NPAD_BUTTON_LEFT) != 0)
                    || (dir_x > 0 && (down & HID_NPAD_BUTTON_RIGHT) != 0);
                if !dpad_just_pressed {
                    push_ev(if dir_x < 0 {
                        InputAction::Left
                    } else {
                        InputAction::Right
                    });
                }
                self.stick_dir_x = dir_x;
                self.stick_timer_x = REPEAT_INITIAL_DELAY;
            } else {
                self.stick_timer_x -= dt;
                if self.stick_timer_x <= 0.0 {
                    push_ev(if dir_x < 0 {
                        InputAction::Left
                    } else {
                        InputAction::Right
                    });
                    self.stick_timer_x = REPEAT_INTERVAL;
                }
            }
        } else {
            self.stick_dir_x = 0;
        }

        let dir_y = if (held & HID_NPAD_BUTTON_UP) != 0 {
            1
        } else if (held & HID_NPAD_BUTTON_DOWN) != 0 {
            -1
        } else if stick.y > STICK_DEADZONE {
            1
        } else if stick.y < -STICK_DEADZONE {
            -1
        } else {
            0
        };
        if dir_y != 0 {
            if dir_y != self.stick_dir_y {
                let dpad_just_pressed = (dir_y > 0 && (down & HID_NPAD_BUTTON_UP) != 0)
                    || (dir_y < 0 && (down & HID_NPAD_BUTTON_DOWN) != 0);
                if !dpad_just_pressed {
                    push_ev(if dir_y > 0 {
                        InputAction::Up
                    } else {
                        InputAction::Down
                    });
                }
                self.stick_dir_y = dir_y;
                self.stick_timer_y = REPEAT_INITIAL_DELAY;
            } else {
                self.stick_timer_y -= dt;
                if self.stick_timer_y <= 0.0 {
                    push_ev(if dir_y > 0 {
                        InputAction::Up
                    } else {
                        InputAction::Down
                    });
                    self.stick_timer_y = REPEAT_INTERVAL;
                }
            }
        } else {
            self.stick_dir_y = 0;
        }

        events
    }

    pub fn update_touch(&mut self, touch: Option<(u32, u32)>, cur_w: u32, cur_h: u32) {
        match touch {
            Some((x, y)) => {
                self.prev_touch_down = true;
                self.last_touch_x = (x as f32) * ((cur_w as f32) / 1280.0);
                self.last_touch_y = (y as f32) * ((cur_h as f32) / 720.0);
            }
            None => {
                self.prev_touch_down = false;
            }
        }
    }
}

impl Default for InputState {
    fn default() -> Self {
        Self::new()
    }
}

pub fn clamp_frame_dt(ns: u64) -> f32 {
    let dt = ((ns as f64) / 1e9) as f32;
    if dt <= 0.0001 || dt > 0.1 {
        1.0 / 60.0
    } else {
        dt
    }
}

#[cfg(target_os = "none")]
mod imp {
    use super::*;
    use kanso_core::platform::FrameInput;

    use crate::ffi::{
        appletGetOperationMode, hidGetTouchScreenStates, localtime, padUpdate,
        pad_get_buttons, pad_get_buttons_down, pad_get_stick_pos,
        psmGetBatteryChargePercentage, psmGetChargerType, r_succeeded, time, HidTouchScreenState,
        PadState, APPLET_OPERATION_MODE_HANDHELD, PSM_CHARGER_TYPE_UNCONNECTED,
    };

    pub fn poll_frame_input(
        state: &mut InputState,
        pad: &mut PadState,
        dt: f32,
        cur_w: u32,
        cur_h: u32,
        has_psm: bool,
    ) -> FrameInput {
        unsafe {
            padUpdate(pad);
        }
        let down = pad_get_buttons_down(pad);
        let held = pad_get_buttons(pad);
        let stick = pad_get_stick_pos(pad, 0);
        let events = state.step_actions(down, held, stick, dt);

        let mut touch_state = HidTouchScreenState::default();
        if unsafe { hidGetTouchScreenStates(&mut touch_state, 1) } > 0 {
            if touch_state.count > 0 {
                let t = touch_state.touches[0];
                state.update_touch(Some((t.x, t.y)), cur_w, cur_h);
            } else {
                state.update_touch(None, cur_w, cur_h);
            }
        }

        let (clock_hour, clock_minute) = unsafe {
            let now_t = time(core::ptr::null_mut());
            let tm_ptr = localtime(&now_t);
            if tm_ptr.is_null() {
                (12u8, 0u8)
            } else {
                ((*tm_ptr).tm_hour as u8, (*tm_ptr).tm_min as u8)
            }
        };

        let mut battery_percent: Option<u8> = None;
        let mut charging = false;
        if has_psm {
            let mut pct = 0u32;
            let mut ctype = PSM_CHARGER_TYPE_UNCONNECTED;
            unsafe {
                if r_succeeded(psmGetBatteryChargePercentage(&mut pct)) {
                    battery_percent = Some(pct.min(100) as u8);
                }
                if r_succeeded(psmGetChargerType(&mut ctype)) {
                    charging = ctype != PSM_CHARGER_TYPE_UNCONNECTED;
                }
            }
        }

        let is_handheld =
            unsafe { appletGetOperationMode() } == APPLET_OPERATION_MODE_HANDHELD;

        FrameInput {
            dt,
            width: cur_w as f32,
            height: cur_h as f32,
            clock_hour,
            clock_minute,
            controllers_connected: 1,
            battery_percent,
            charging,
            is_handheld,
            events,
            tap: None,
            touch: if state.prev_touch_down {
                Some((state.last_touch_x, state.last_touch_y))
            } else {
                None
            },
        }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;
