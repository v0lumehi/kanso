//! Pure-Rust Switch 2 (`libounce` + EGL/GLES2 + `kanso-usbmtp` MTP + `kanso-unpack`) runtime.

#![cfg_attr(target_os = "none", no_std)]

extern crate alloc;

pub mod ffi;
pub mod fs;
pub mod gl;
pub mod input;
pub mod mtp_bridge;
pub mod sys;
pub mod unpack_io;
pub mod workers;

#[cfg(target_os = "none")]
pub mod entry;

#[cfg(target_os = "none")]
pub use entry::{main, userAppExit};

#[cfg(all(not(test), target_os = "none"))]
mod switch_alloc {
    use core::alloc::{GlobalAlloc, Layout};
    use core::ffi::c_void;
    use core::panic::PanicInfo;

    extern "C" {
        fn malloc(size: usize) -> *mut c_void;
        fn realloc(ptr: *mut c_void, new_size: usize) -> *mut c_void;
        fn free(ptr: *mut c_void);
    }

    struct LibcAllocator;

    unsafe impl GlobalAlloc for LibcAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if layout.align() <= core::mem::align_of::<u128>() {
                malloc(layout.size().max(1)) as *mut u8
            } else {
                let extra = layout.align() + core::mem::size_of::<usize>();
                let raw = malloc(layout.size() + extra) as usize;
                if raw == 0 {
                    return core::ptr::null_mut();
                }
                let aligned = (raw + extra) & !(layout.align() - 1);
                *((aligned - core::mem::size_of::<usize>()) as *mut usize) = raw;
                aligned as *mut u8
            }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            if ptr.is_null() {
                return;
            }
            if layout.align() <= core::mem::align_of::<u128>() {
                free(ptr as *mut c_void);
            } else {
                let raw = *((ptr as usize - core::mem::size_of::<usize>()) as *const usize);
                free(raw as *mut c_void);
            }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            if layout.align() <= core::mem::align_of::<u128>() {
                realloc(ptr as *mut c_void, new_size.max(1)) as *mut u8
            } else {
                let new_ptr =
                    self.alloc(Layout::from_size_align_unchecked(new_size, layout.align()));
                if !new_ptr.is_null() {
                    core::ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size));
                    self.dealloc(ptr, layout);
                }
                new_ptr
            }
        }
    }

    #[global_allocator]
    static ALLOCATOR: LibcAllocator = LibcAllocator;

    #[panic_handler]
    fn panic(_info: &PanicInfo) -> ! {
        loop {}
    }
}

#[cfg(test)]
mod tests {
    use kanso_core::platform::{InputAction, UsbMtpDir, UsbMtpState};
    use kanso_mtp::{AppState, XferDir};

    use crate::ffi::*;
    use crate::fs::to_sd_path;
    use crate::input::{clamp_frame_dt, InputState};
    use crate::mtp_bridge::{compute_speed_kbs, map_app_state, map_xfer_dir};
    use crate::sys::{
        format_homebrew_argv, infer_storage_from_nca_path, parse_autolaunch_line, AutolaunchTarget,
    };

    #[test]
    fn to_sd_path_normalizes_prefixes() {
        assert_eq!(to_sd_path("sdmc:/kanso/cfg.txt"), "sdmc:/kanso/cfg.txt");
        assert_eq!(to_sd_path("/kanso/cfg.txt"), "sdmc:/kanso/cfg.txt");
        assert_eq!(to_sd_path("games/zelda"), "sdmc:/games/zelda");
        assert_eq!(to_sd_path(""), "sdmc:/");
    }

    #[test]
    fn autolaunch_line_parsing() {
        assert_eq!(
            parse_autolaunch_line(b"nro:  \t /switch/hb.nro \r\n"),
            Some(AutolaunchTarget::Nro("/switch/hb.nro".into()))
        );
        assert_eq!(
            parse_autolaunch_line(b"  \"/games/zelda\"  \nsecond line"),
            Some(AutolaunchTarget::GameDir("sdmc:/games/zelda".into()))
        );
        assert_eq!(
            parse_autolaunch_line(b"games/octopath"),
            Some(AutolaunchTarget::GameDir("sdmc:/games/octopath".into()))
        );
        assert_eq!(parse_autolaunch_line(b"   \t\r\n"), None);
        assert_eq!(parse_autolaunch_line(b"nro:   "), None);
        assert_eq!(parse_autolaunch_line(&[0xFF, 0xFE]), None);
    }

    #[test]
    fn nca_storage_and_homebrew_argv_helpers() {
        assert_eq!(
            infer_storage_from_nca_path("@SdCardContent:/registered/01.nca", 4),
            NCM_STORAGE_ID_SD_CARD
        );
        assert_eq!(
            infer_storage_from_nca_path("@UserContent:/registered/01.nca", 5),
            NCM_STORAGE_ID_BUILT_IN_USER
        );
        assert_eq!(
            infer_storage_from_nca_path("@GameCardContent:/01.nca", 4),
            NCM_STORAGE_ID_GAME_CARD
        );
        assert_eq!(infer_storage_from_nca_path("/unknown/01.nca", 5), 5);

        assert_eq!(
            format_homebrew_argv("/switch/a.nro", "sdmc:/switch/a.nro", ""),
            "\"sdmc:/switch/a.nro\""
        );
        assert_eq!(
            format_homebrew_argv("/switch/a.nro", "sdmc:/switch/a.nro", "/switch/a.nro"),
            "\"sdmc:/switch/a.nro\""
        );
        assert_eq!(
            format_homebrew_argv(
                "/switch/a.nro",
                "sdmc:/switch/a.nro",
                "\"sdmc:/switch/a.nro\" arg1"
            ),
            "\"sdmc:/switch/a.nro\" arg1"
        );
    }

    #[test]
    fn stick_repeat_and_dpad_dedupe() {
        let mut st = InputState::new();
        let neutral = HidAnalogStickState { x: 0, y: 0 };

        // Just-pressed D-pad Left must emit only once, not twice from repeat logic.
        let evs = st.step_actions(HID_NPAD_BUTTON_LEFT, HID_NPAD_BUTTON_LEFT, neutral, 0.016);
        assert_eq!(evs, &[InputAction::Left]);

        // Holding for less than initial 0.28s does not repeat.
        assert!(st
            .step_actions(0, HID_NPAD_BUTTON_LEFT, neutral, 0.20)
            .is_empty());
        // Crossing 0.28s triggers first repeat.
        assert_eq!(
            st.step_actions(0, HID_NPAD_BUTTON_LEFT, neutral, 0.10),
            &[InputAction::Left]
        );
        // Subsequent repeat at 0.11s.
        assert!(st
            .step_actions(0, HID_NPAD_BUTTON_LEFT, neutral, 0.05)
            .is_empty());
        assert_eq!(
            st.step_actions(0, HID_NPAD_BUTTON_LEFT, neutral, 0.07),
            &[InputAction::Left]
        );

        // Release resets direction; stick past deadzone triggers immediately.
        assert!(st.step_actions(0, 0, neutral, 0.016).is_empty());
        let stick_up = HidAnalogStickState { x: 1000, y: 20000 };
        assert_eq!(
            st.step_actions(0, 0, stick_up, 0.016),
            &[InputAction::Up]
        );
    }

    #[test]
    fn touch_scaling_and_dt_clamp() {
        let mut st = InputState::new();
        st.update_touch(Some((640, 360)), 1920, 1080);
        assert!(st.prev_touch_down);
        assert!((st.last_touch_x - 960.0).abs() < 0.01);
        assert!((st.last_touch_y - 540.0).abs() < 0.01);
        st.update_touch(None, 1920, 1080);
        assert!(!st.prev_touch_down);

        assert!((clamp_frame_dt(0) - (1.0 / 60.0)).abs() < 1e-6);
        assert!((clamp_frame_dt(200_000_000) - (1.0 / 60.0)).abs() < 1e-6);
        assert!((clamp_frame_dt(16_000_000) - 0.016).abs() < 1e-6);
    }

    #[test]
    fn mtp_status_mapping_helpers() {
        assert_eq!(map_app_state(AppState::Starting), UsbMtpState::Starting);
        assert_eq!(map_app_state(AppState::Transfer), UsbMtpState::Transferring);
        assert_eq!(map_app_state(AppState::Error), UsbMtpState::Error);
        assert_eq!(map_xfer_dir(XferDir::ToSwitch), UsbMtpDir::ToSwitch);

        // 10 MiB in 1000 ms = 10240 KiB/s
        assert_eq!(compute_speed_kbs(10 * 1024 * 1024, 500, 1500), 10240);
        assert_eq!(compute_speed_kbs(1024, 0, 1500), 0);
    }

    #[test]
    fn tick_and_pad_inline_helpers() {
        assert_eq!(arm_ticks_to_ns(10), 320);
        assert_eq!(arm_ticks_to_ms(31_250), 1);
        let pad = PadState {
            buttons_cur: HID_NPAD_BUTTON_A | HID_NPAD_BUTTON_PLUS,
            buttons_old: HID_NPAD_BUTTON_A,
            sticks: [
                HidAnalogStickState { x: 123, y: -456 },
                HidAnalogStickState { x: 0, y: 0 },
            ],
            ..PadState::default()
        };
        assert_eq!(pad_get_buttons(&pad), HID_NPAD_BUTTON_A | HID_NPAD_BUTTON_PLUS);
        assert_eq!(pad_get_buttons_down(&pad), HID_NPAD_BUTTON_PLUS);
        assert_eq!(pad_get_stick_pos(&pad, 0).x, 123);
    }
}
