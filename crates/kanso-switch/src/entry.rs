//! Switch 2 `libounce` application entry (`main`) and exit hook (`userAppExit`).

use kanso_core::app::KansoApp;
use kanso_gl::renderer::GlRenderer;

use crate::ffi::{
    appletMainLoop, arm_get_system_tick, arm_ticks_to_ns, hidInitializeTouchScreen, padConfigureInput,
    pad_initialize_default, psmExit, psmInitialize, r_succeeded, PadState, HID_NPAD_STYLE_SET_NPAD_STANDARD,
};
use crate::fs::SwitchFs;
use crate::gl::{build_gles_api, EglState};
use crate::input::{clamp_frame_dt, poll_frame_input, InputState};
use crate::mtp_bridge;
use crate::sys::{self, AutolaunchPoller, SwitchSys};
use crate::workers;

#[no_mangle]
pub extern "C" fn userAppExit() {
    sys::append_launch_log("userAppExit=1\n");
}

#[no_mangle]
pub extern "C" fn main(_argc: i32, _argv: *const *const u8) -> i32 {
    core::hint::black_box(userAppExit as *const ());

    unsafe {
        padConfigureInput(1, HID_NPAD_STYLE_SET_NPAD_STANDARD);
    }
    let mut pad = PadState::default();
    unsafe {
        pad_initialize_default(&mut pad);
        hidInitializeTouchScreen();
    }
    let has_psm = unsafe { r_succeeded(psmInitialize()) };

    let Some(mut egl) = EglState::init() else {
        if has_psm {
            unsafe {
                psmExit();
            }
        }
        return 1;
    };

    let fs = SwitchFs;
    let sys = SwitchSys;
    // The console's reports of programs it closed for an error: the only record of a Switch 2 game's fault.
    let status = match crate::erpt::copy_new_reports() {
        Ok(n) => alloc::format!("copied {n} new report(s)\n"),
        Err(why) => alloc::format!("{why}\n"),
    };
    let _ = crate::fs::sd_write_file("/kanso/reports/status.txt", status.as_bytes());
    workers::unpack_worker_init();
    workers::cover_worker_init();

    let mut renderer = GlRenderer::new(build_gles_api());
    let mut app = KansoApp::new_deferred(&sys, false);

    let mut prev_tick = unsafe { arm_get_system_tick() };
    let mut input_state = InputState::new();
    let mut autolaunch = AutolaunchPoller::new();

    while unsafe { appletMainLoop() } && !sys::should_exit() {
        if !egl.maybe_resize() {
            break;
        }

        let now_tick = unsafe { arm_get_system_tick() };
        let ns = arm_ticks_to_ns(now_tick.wrapping_sub(prev_tick));
        prev_tick = now_tick;
        let dt = clamp_frame_dt(ns);

        let frame_input = poll_frame_input(&mut input_state, &mut pad, dt, egl.cur_w, egl.cur_h, has_psm);

        app.update(&frame_input, &fs, &sys);
        if let Some(total) = app.pending_texture_reset.take() {
            renderer.reserve_texture_slots(total);
        }
        for (slot, img) in app.pending_texture_uploads.drain(..) {
            renderer.upload_texture_slot(slot, &img);
        }
        if app.textures_dirty {
            renderer.reset_textures();
            let texs = renderer.sync_textures(&app.cover_images);
            app.apply_synced_textures(texs);
        }
        renderer.render(&app.draw_list, &mut app.fonts, egl.cur_w as i32, egl.cur_h as i32, 0);

        if !sys::should_exit() {
            autolaunch.poll(dt);
        }
        if sys::should_exit() {
            break;
        }
        egl.swap_buffers();
    }

    workers::cover_worker_shutdown();
    workers::unpack_worker_shutdown();
    mtp_bridge::shutdown();
    drop(app);
    drop(renderer);
    egl.shutdown();
    if has_psm {
        unsafe {
            psmExit();
        }
    }
    if sys::should_exit() {
        sys::set_exit_flag();
        sys::append_launch_log("exit=0\n");
    }
    0
}
