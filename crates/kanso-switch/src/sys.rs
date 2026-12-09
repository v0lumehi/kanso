//! Switch 2 system services (`PlatformSys`), `applet` / `env` launching, and `/kanso/autolaunch.txt` polling.

use alloc::format;
use alloc::string::String;

use crate::ffi::{NcmStorageId, NCM_STORAGE_ID_BUILT_IN_USER, NCM_STORAGE_ID_GAME_CARD, NCM_STORAGE_ID_SD_CARD};
use crate::fs::to_sd_path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutolaunchTarget {
    Nro(String),
    GameDir(String),
}

pub fn infer_storage_from_nca_path(path: &str, fallback: NcmStorageId) -> NcmStorageId {
    if path.starts_with("@SdCardContent") {
        NCM_STORAGE_ID_SD_CARD
    } else if path.starts_with("@UserContent") {
        NCM_STORAGE_ID_BUILT_IN_USER
    } else if path.starts_with("@GameCardContent") {
        NCM_STORAGE_ID_GAME_CARD
    } else {
        fallback
    }
}

pub fn format_homebrew_argv(path: &str, sd_path: &str, argv: &str) -> String {
    if argv.is_empty() || argv == path || argv == sd_path {
        format!("\"{sd_path}\"")
    } else {
        String::from(argv)
    }
}

pub fn parse_autolaunch_line(raw: &[u8]) -> Option<AutolaunchTarget> {
    let text = core::str::from_utf8(raw).ok()?;
    let first_line = text.split(['\r', '\n']).next().unwrap_or("");
    let mut trimmed = first_line.trim_matches([' ', '\t']);
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed = &trimmed[1..trimmed.len() - 1];
    }
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("nro:") {
        let target = rest.trim_start_matches([' ', '\t']);
        if target.is_empty() {
            None
        } else {
            Some(AutolaunchTarget::Nro(String::from(target)))
        }
    } else {
        Some(AutolaunchTarget::GameDir(to_sd_path(trimmed)))
    }
}

#[cfg(target_os = "none")]
mod imp {
    use super::*;
    use core::ffi::{c_char, c_void};
    use core::sync::atomic::{AtomicBool, Ordering};

    use kanso_core::platform::{PlatformSys, UnpackStatus, UsbMtpState, UsbMtpStatus};

    use crate::ffi::{
        appletRequestLaunchApplication, appletRestartProgram, close, envHasNextLoad, envSetNextLoad, fsync, open,
        r_succeeded, svcGetInfo, write, CUR_PROCESS_HANDLE, INFO_TYPE_PROGRAM_ID, O_APPEND, O_WRONLY,
    };
    use crate::fs::{sd_create_dir_all, sd_is_dir, sd_read_file, sd_remove_file, sd_write_file, to_cstr};
    use crate::mtp_bridge;
    use crate::workers;

    pub static SHOULD_EXIT: AtomicBool = AtomicBool::new(false);
    pub static SHOULD_EXIT_FLAG: AtomicBool = AtomicBool::new(false);

    pub fn should_exit() -> bool {
        SHOULD_EXIT.load(Ordering::Acquire)
    }

    pub fn request_exit() {
        SHOULD_EXIT.store(true, Ordering::Release);
    }

    pub fn set_exit_flag() {
        SHOULD_EXIT_FLAG.store(true, Ordering::Release);
    }

    pub fn append_launch_log(msg: &str) {
        if !SHOULD_EXIT_FLAG.load(Ordering::Acquire) || msg.is_empty() {
            return;
        }
        unsafe {
            let lfd = open(c"sdmc:/kanso/launch.log".as_ptr(), O_WRONLY | O_APPEND, 0o666u32);
            if lfd >= 0 {
                let _ = write(lfd, msg.as_ptr() as *const c_void, msg.len());
                let _ = fsync(lfd);
                let _ = close(lfd);
            }
        }
    }

    pub fn current_program_id_impl() -> u64 {
        let mut pid = 0u64;
        let rc = unsafe { svcGetInfo(&mut pid, INFO_TYPE_PROGRAM_ID, CUR_PROCESS_HANDLE, 0) };
        if r_succeeded(rc) {
            pid
        } else {
            0
        }
    }

    pub fn launch_application_impl(title_id: u64) -> Result<(), String> {
        let host = current_program_id_impl();
        if host != 0 && (title_id & !0xFFF) == (host & !0xFFF) {
            mtp_bridge::shutdown();
            let rc = unsafe { appletRestartProgram(core::ptr::null(), 0) };
            if r_succeeded(rc) {
                request_exit();
                return Ok(());
            }
        }
        mtp_bridge::shutdown();
        let rc = unsafe { appletRequestLaunchApplication(title_id, core::ptr::null_mut()) };
        if r_succeeded(rc) {
            request_exit();
            Ok(())
        } else {
            Err(format!("appletRequestLaunchApplication failed: {:#x}", rc as i32))
        }
    }

    pub fn launch_homebrew_impl(path: &str, argv: &str) -> Result<(), String> {
        if !unsafe { envHasNextLoad() } {
            return Err(format!("envSetNextLoad failed: {:#x}", -2i32));
        }
        mtp_bridge::shutdown();
        let sd_path = to_sd_path(path);
        let final_argv = format_homebrew_argv(path, &sd_path, argv);

        let sd_c = to_cstr(&sd_path);
        let argv_c = to_cstr(&final_argv);
        let rc = unsafe { envSetNextLoad(sd_c.as_ptr() as *const c_char, argv_c.as_ptr() as *const c_char) };

        let _ = sd_create_dir_all("/kanso");
        let host = current_program_id_impl();
        let launch_log = format!("build=v6 host={host:016x} path={sd_path} argv={final_argv} rc=0x{rc:x}\n");
        let _ = sd_write_file("/kanso/launch.log", launch_log.as_bytes());

        if r_succeeded(rc) {
            request_exit();
            Ok(())
        } else {
            Err(format!("envSetNextLoad failed: {:#x}", rc as i32))
        }
    }

    pub struct AutolaunchPoller {
        uptime: f32,
        poll_accum: f32,
    }

    impl AutolaunchPoller {
        pub const fn new() -> Self {
            Self { uptime: 0.0, poll_accum: 0.0 }
        }

        pub fn poll(&mut self, dt: f32) {
            self.uptime += dt;
            self.poll_accum += dt;
            if self.uptime < 1.0 || self.poll_accum < 0.5 {
                return;
            }
            self.poll_accum = 0.0;

            if mtp_bridge::poll_status().state == UsbMtpState::Transferring {
                return;
            }

            let path = "sdmc:/kanso/autolaunch.txt";
            if sd_is_dir(path) {
                return;
            }
            let Some(raw) = sd_read_file(path) else {
                return;
            };

            // Unlink immediately before parsing/launching to avoid boot loops on malformed lines or crashes.
            let _ = sd_remove_file(path);

            match parse_autolaunch_line(&raw) {
                Some(AutolaunchTarget::Nro(target)) => {
                    let _ = launch_homebrew_impl(&target, "");
                }
                Some(AutolaunchTarget::GameDir(sd_game_dir)) => {
                    let argv = format!(
                        "\"sdmc:/switch/kanso/kanso-loader.nro\" \"{sd_game_dir}\" menu=sdmc:/switch/kanso/kanso.nro"
                    );
                    let _ = launch_homebrew_impl("/switch/kanso/kanso-loader.nro", &argv);
                }
                None => {}
            }
        }
    }

    impl Default for AutolaunchPoller {
        fn default() -> Self {
            Self::new()
        }
    }

    pub struct SwitchSys;

    impl PlatformSys for SwitchSys {
        fn log(&self, _msg: &str) {}

        fn current_program_id(&self) -> u64 {
            current_program_id_impl()
        }

        fn launch_application(&self, title_id: u64) -> Result<(), String> {
            launch_application_impl(title_id)
        }

        fn launch_homebrew(&self, path: &str, argv: &str) -> Result<(), String> {
            launch_homebrew_impl(path, argv)
        }

        fn request_exit(&self) {
            request_exit();
        }

        fn start_unpack(&self, base_path: &str, update_path: Option<&str>, out_dir: &str) -> Result<(), String> {
            workers::start_unpack(base_path, update_path, out_dir)
        }

        fn poll_unpack(&self) -> Option<UnpackStatus> {
            workers::poll_unpack()
        }

        fn cancel_unpack(&self) {
            workers::cancel_unpack();
        }

        fn supports_async_cover_decode(&self) -> bool {
            true
        }

        fn submit_cover_decode(&self, gen: u32, slot: usize, path: Option<&str>, embedded: Option<&[u8]>) -> bool {
            workers::submit_cover_decode(gen, slot, path, embedded)
        }

        fn poll_cover_decode(&self) -> Option<(u32, usize, Option<kanso_core::image::RgbaImage>)> {
            workers::poll_cover_decode()
        }

        fn set_usb_mtp_enabled(&self, enabled: bool) {
            mtp_bridge::set_enabled(enabled);
        }

        fn poll_usb_mtp(&self) -> UsbMtpStatus {
            mtp_bridge::poll_status()
        }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;
