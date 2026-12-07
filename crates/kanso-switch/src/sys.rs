//! Switch 2 system services (`PlatformSys`), donor TID/NPDM resolution,
//! `applet` / `env` launching, and `/kanso/autolaunch.txt` polling.

use alloc::format;
use alloc::string::String;

use crate::ffi::{
    NcmStorageId, NCM_STORAGE_ID_BUILT_IN_USER, NCM_STORAGE_ID_GAME_CARD, NCM_STORAGE_ID_SD_CARD,
};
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
    use alloc::vec;
    use alloc::vec::Vec;
    use core::ffi::{c_char, c_void};
    use core::sync::atomic::{AtomicBool, Ordering};

    use kanso_core::platform::{
        PlatformSys, UnpackStatus, UsbMtpState, UsbMtpStatus,
    };

    use crate::ffi::{
        appletRequestLaunchApplication, appletRestartProgram, close, envHasNextLoad,
        envSetNextLoad, fsFileClose, fsFileGetSize, fsFileRead, fsFsClose, fsFsOpenFile,
        fsldrExit, fsldrInitialize, fsldrOpenCodeFileSystem, fsync, lrExit, lrInitialize,
        lrLrResolveProgramPath, lrOpenLocationResolver, lrOpenRegisteredLocationResolver,
        lrRegLrResolveProgramPath, nsExit, nsInitialize, nsListApplicationContentMetaStatus,
        nsListApplicationRecord, open, r_failed, r_succeeded, service_close, svcGetInfo, write,
        FsCodeInfo, NsApplicationContentMetaStatus, NsApplicationRecord, Service,
        CUR_PROCESS_HANDLE, FS_CONTENT_ATTRIBUTES_NONE, FS_MAX_PATH, FS_OPEN_MODE_READ,
        FS_READ_OPTION_NONE, INFO_TYPE_PROGRAM_ID, NCM_CONTENT_META_TYPE_APPLICATION, O_APPEND,
        O_WRONLY,
    };
    use crate::fs::{
        cstr_from_bytes, sd_create_dir_all, sd_is_dir, sd_read_file, sd_remove_file,
        sd_write_file, to_cstr,
    };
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
            let lfd = open(
                c"sdmc:/kanso/launch.log".as_ptr(),
                O_WRONLY | O_APPEND,
                0o666u32,
            );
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

    pub fn pick_donor_tid_impl(game_tid: u64, is_switch2: bool) -> Option<Result<u64, String>> {
        let want_hi: u8 = if is_switch2 || (game_tid >> 56) == 0x04 {
            0x04
        } else {
            0x01
        };
        let host = current_program_id_impl();
        if host >= 0x0100_0000_0001_0000 && ((host >> 56) as u8) == want_hi {
            return Some(Ok(host));
        }

        let tid = unsafe {
            if r_failed(nsInitialize()) {
                0
            } else {
                let mut recs = [NsApplicationRecord::default(); 64];
                let mut offset = 0i32;
                let mut scanned = 0usize;
                let mut best = 0u64;
                let mut self_match = 0u64;

                while scanned < 512 && best == 0 {
                    let mut got = 0i32;
                    if r_failed(nsListApplicationRecord(
                        recs.as_mut_ptr(),
                        64,
                        offset,
                        &mut got,
                    )) || got <= 0
                    {
                        break;
                    }
                    for rec in recs.iter().take(got as usize) {
                        if scanned >= 512 {
                            break;
                        }
                        scanned += 1;
                        let id = rec.application_id;
                        if id < 0x0100_0000_0001_0000 || ((id >> 56) as u8) != want_hi {
                            continue;
                        }
                        let mut st = [NsApplicationContentMetaStatus::default(); 16];
                        let mut st_n = 0i32;
                        if r_failed(nsListApplicationContentMetaStatus(
                            id,
                            0,
                            st.as_mut_ptr(),
                            16,
                            &mut st_n,
                        )) {
                            continue;
                        }
                        let installed = st.iter().take(st_n.max(0) as usize).any(|item| {
                            item.meta_type == NCM_CONTENT_META_TYPE_APPLICATION
                                && (item.storage_id == NCM_STORAGE_ID_BUILT_IN_USER
                                    || item.storage_id == NCM_STORAGE_ID_SD_CARD)
                        });
                        if !installed {
                            continue;
                        }
                        if (id & !0xFFF) != (game_tid & !0xFFF) {
                            best = id;
                            break;
                        } else if self_match == 0 {
                            self_match = id;
                        }
                    }
                    offset += got;
                }
                nsExit();
                if best != 0 {
                    best
                } else {
                    self_match
                }
            }
        };

        if tid != 0 {
            Some(Ok(tid))
        } else if is_switch2 || (game_tid >> 56) == 0x04 {
            Some(Err(String::from(
                "No installed Switch 2 donor title found on console/SD",
            )))
        } else {
            Some(Err(String::from(
                "No installed Switch 1 donor title found (install any Switch 1 title or free demo)",
            )))
        }
    }

    pub fn read_donor_npdm_impl(donor_tid: u64) -> Option<Vec<u8>> {
        if donor_tid < 0x0100_0000_0001_0000 {
            return None;
        }

        let mut path_buf = [0u8; FS_MAX_PATH];
        let mut storage_id = NCM_STORAGE_ID_BUILT_IN_USER;
        let mut resolved = false;

        let lr_rc = unsafe { lrInitialize() };
        let mut reg_rc = 0u32;
        let mut loc_rc = 0u32;
        let mut ldr_rc = 0u32;
        let mut code_rc = 0u32;
        let mut open_rc = 0u32;
        let mut sz_rc = 0u32;
        let mut rd_rc = 0u32;
        let mut npdm_sz = 0i64;
        let mut got = 0u64;

        unsafe {
            if r_succeeded(lr_rc) {
                let mut reg = Service::default();
                reg_rc = lrOpenRegisteredLocationResolver(&mut reg);
                if r_succeeded(reg_rc) {
                    reg_rc = lrRegLrResolveProgramPath(
                        &mut reg,
                        donor_tid,
                        path_buf.as_mut_ptr() as *mut c_char,
                    );
                    if r_succeeded(reg_rc) && path_buf[0] != 0 {
                        storage_id = infer_storage_from_nca_path(
                            cstr_from_bytes(&path_buf),
                            NCM_STORAGE_ID_BUILT_IN_USER,
                        );
                        resolved = true;
                    }
                    service_close(&mut reg);
                }
                if !resolved {
                    let storages = [
                        NCM_STORAGE_ID_SD_CARD,
                        NCM_STORAGE_ID_BUILT_IN_USER,
                        NCM_STORAGE_ID_GAME_CARD,
                    ];
                    for st_id in storages {
                        if resolved {
                            break;
                        }
                        let mut lr = Service::default();
                        loc_rc = lrOpenLocationResolver(st_id, &mut lr);
                        if r_succeeded(loc_rc) {
                            loc_rc = lrLrResolveProgramPath(
                                &mut lr,
                                donor_tid,
                                path_buf.as_mut_ptr() as *mut c_char,
                            );
                            if r_succeeded(loc_rc) && path_buf[0] != 0 {
                                storage_id =
                                    infer_storage_from_nca_path(cstr_from_bytes(&path_buf), st_id);
                                resolved = true;
                            }
                            service_close(&mut lr);
                        }
                    }
                }
                lrExit();
            }
        }

        let mut out_buf: Option<Vec<u8>> = None;
        if resolved && path_buf[0] != 0 {
            unsafe {
                ldr_rc = fsldrInitialize();
                if r_succeeded(ldr_rc) {
                    let mut code_info = FsCodeInfo::default();
                    let mut code_fs = Service::default();
                    code_rc = fsldrOpenCodeFileSystem(
                        &mut code_info,
                        donor_tid,
                        storage_id,
                        path_buf.as_ptr() as *const c_char,
                        FS_CONTENT_ATTRIBUTES_NONE,
                        &mut code_fs,
                    );
                    if r_succeeded(code_rc) {
                        let mut file = Service::default();
                        open_rc = fsFsOpenFile(
                            &mut code_fs,
                            c"/main.npdm".as_ptr(),
                            FS_OPEN_MODE_READ,
                            &mut file,
                        );
                        if r_succeeded(open_rc) {
                            sz_rc = fsFileGetSize(&mut file, &mut npdm_sz);
                            if r_succeeded(sz_rc) && (0x80..=0x4000).contains(&npdm_sz) {
                                let mut tmp = vec![0u8; npdm_sz as usize];
                                rd_rc = fsFileRead(
                                    &mut file,
                                    0,
                                    tmp.as_mut_ptr() as *mut c_void,
                                    npdm_sz as u64,
                                    FS_READ_OPTION_NONE,
                                    &mut got,
                                );
                                if r_succeeded(rd_rc) && got >= 0x80 && &tmp[..4] == b"META" {
                                    tmp.truncate(got as usize);
                                    out_buf = Some(tmp);
                                }
                            }
                            fsFileClose(&mut file);
                        }
                        fsFsClose(&mut code_fs);
                    }
                    fsldrExit();
                }
            }
        }

        let _ = sd_create_dir_all("/kanso");
        let _ = sd_create_dir_all("/kanso/donor_npdm");
        let resolved_path = cstr_from_bytes(&path_buf);
        let path_str = if resolved_path.is_empty() {
            "(empty)"
        } else {
            resolved_path
        };
        let log_line = format!(
            "donor={donor_tid:016x} resolved={} storage={storage_id} path={path_str} lr=0x{lr_rc:x} reg=0x{reg_rc:x} loc=0x{loc_rc:x} ldr=0x{ldr_rc:x} code=0x{code_rc:x} open=0x{open_rc:x} sz_rc=0x{sz_rc:x} sz={npdm_sz} rd=0x{rd_rc:x} got={got} ok={}\n",
            i32::from(resolved),
            i32::from(out_buf.is_some()),
        );
        let _ = sd_write_file("/kanso/donor_npdm/last.log", log_line.as_bytes());

        out_buf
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
            Err(format!(
                "appletRequestLaunchApplication failed: {:#x}",
                rc as i32
            ))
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
        let rc = unsafe {
            envSetNextLoad(
                sd_c.as_ptr() as *const c_char,
                argv_c.as_ptr() as *const c_char,
            )
        };

        let _ = sd_create_dir_all("/kanso");
        let host = current_program_id_impl();
        let launch_log = format!(
            "build=v6 host={host:016x} path={sd_path} argv={final_argv} rc=0x{rc:x}\n"
        );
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
            Self {
                uptime: 0.0,
                poll_accum: 0.0,
            }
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

        fn start_unpack(
            &self,
            base_path: &str,
            update_path: Option<&str>,
            out_dir: &str,
        ) -> Result<(), String> {
            workers::start_unpack(base_path, update_path, out_dir)
        }

        fn poll_unpack(&self) -> Option<UnpackStatus> {
            workers::poll_unpack()
        }

        fn cancel_unpack(&self) {
            workers::cancel_unpack();
        }

        fn pick_donor_tid(&self, game_tid: u64, is_switch2: bool) -> Option<Result<u64, String>> {
            pick_donor_tid_impl(game_tid, is_switch2)
        }

        fn supports_async_cover_decode(&self) -> bool {
            true
        }

        fn submit_cover_decode(
            &self,
            gen: u32,
            slot: usize,
            path: Option<&str>,
            embedded: Option<&[u8]>,
        ) -> bool {
            workers::submit_cover_decode(gen, slot, path, embedded)
        }

        fn poll_cover_decode(
            &self,
        ) -> Option<(u32, usize, Option<kanso_core::image::RgbaImage>)> {
            workers::poll_cover_decode()
        }

        fn set_usb_mtp_enabled(&self, enabled: bool) {
            mtp_bridge::set_enabled(enabled);
        }

        fn poll_usb_mtp(&self) -> UsbMtpStatus {
            mtp_bridge::poll_status()
        }

        fn read_donor_npdm(&self, donor_tid: u64) -> Option<Vec<u8>> {
            read_donor_npdm_impl(donor_tid)
        }
    }
}

#[cfg(target_os = "none")]
pub use imp::*;
