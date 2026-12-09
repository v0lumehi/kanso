//! Host platform abstractions for filesystem, controller input, system info, and launching.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InputAction {
    Left,
    Right,
    Up,
    Down,
    Activate,  // A / Enter
    Back,      // B / Esc
    Options,   // Y / Settings for game
    Play,      // X / Quick play
    PrevTab,   // L
    NextTab,   // R
    QuickMenu, // Minus (-) / Tab (switch view on home)
    Menu,      // Plus (+) / Global Settings
}

#[derive(Clone, Debug)]
pub struct FrameInput {
    pub dt: f32,
    pub width: f32,
    pub height: f32,
    pub clock_hour: u8,
    pub clock_minute: u8,
    pub controllers_connected: u8,
    pub battery_percent: Option<u8>,
    pub charging: bool,
    pub is_handheld: bool,
    pub events: Vec<InputAction>,
    pub tap: Option<(f32, f32)>,
    pub touch: Option<(f32, f32)>,
}

impl Default for FrameInput {
    fn default() -> Self {
        Self {
            dt: 1.0 / 60.0,
            width: 1920.0,
            height: 1080.0,
            clock_hour: 1,
            clock_minute: 38,
            controllers_connected: 1,
            battery_percent: Some(86),
            charging: false,
            is_handheld: false,
            events: Vec::new(),
            tap: None,
            touch: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Size and free space of a file system, in bytes.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct DiskSpace {
    pub total: u64,
    pub free: u64,
}

impl DiskSpace {
    /// Bytes in use. Never more than `total`.
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    /// Share in use, from 0.0 to 1.0. 0.0 for an empty or unknown size.
    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        (self.used() as f64 / self.total as f64).clamp(0.0, 1.0) as f32
    }
}

pub trait PlatformFs {
    fn exists(&self, path: &str) -> bool;
    fn is_dir(&self, path: &str) -> bool;
    fn read_dir(&self, path: &str) -> Vec<DirEntry>;
    fn read_file(&self, path: &str) -> Option<Vec<u8>>;
    fn read_range(&self, path: &str, offset: u64, len: usize) -> Option<Vec<u8>> {
        let data = self.read_file(path)?;
        let start = usize::try_from(offset).ok()?;
        if start >= data.len() {
            return None;
        }
        let end = start.saturating_add(len).min(data.len());
        Some(data[start..end].to_vec())
    }
    fn write_file(&self, path: &str, data: &[u8]) -> bool;
    fn create_dir_all(&self, path: &str) -> bool;
    fn remove_file(&self, path: &str) -> bool;
    fn remove_dir_all(&self, path: &str) -> bool;
    fn rename(&self, from: &str, to: &str) -> bool;
    /// Lists a folder like `read_dir`, but fills `size` for files.
    /// `read_dir` may leave `size` at 0 to stay fast; the file browser needs real sizes.
    fn read_dir_sized(&self, path: &str) -> Vec<DirEntry> {
        self.read_dir(path)
    }
    /// Size and free space of the file system that holds `path`. `None` if the host cannot tell.
    fn disk_space(&self, _path: &str) -> Option<DiskSpace> {
        None
    }
    /// Removes one file. The error text says why it failed.
    fn delete_file(&self, path: &str) -> Result<(), String> {
        if self.remove_file(path) {
            Ok(())
        } else {
            Err(String::from("could not remove the file"))
        }
    }
    /// Removes one empty folder. The error text says why it failed.
    fn delete_empty_dir(&self, path: &str) -> Result<(), String> {
        if !self.read_dir(path).is_empty() {
            return Err(String::from("folder is not empty"));
        }
        if self.remove_dir_all(path) {
            Ok(())
        } else {
            Err(String::from("could not remove the folder"))
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UnpackState {
    Idle,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct UnpackStatus {
    pub state: UnpackState,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub phase: String,
    pub error: String,
    pub out_dir: String,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum UsbMtpState {
    #[default]
    Off,
    Starting,
    WaitingCable,
    Connected,
    Session,
    Transferring,
    Error,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum UsbMtpDir {
    #[default]
    None,
    ToPc,
    ToSwitch,
    Copy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsbMtpStatus {
    pub state: UsbMtpState,
    pub speed_mps: u32,
    pub dir: UsbMtpDir,
    pub done: u64,
    pub total: u64,
    pub speed_kbs: u32,
    pub files_received: u32,
    /// Files and folders deleted, moved or renamed over USB this session.
    pub sd_changes: u32,
    pub name: String,
}

pub trait PlatformSys {
    fn log(&self, msg: &str);
    fn current_program_id(&self) -> u64 {
        0
    }
    fn launch_application(&self, title_id: u64) -> Result<(), String>;
    fn launch_homebrew(&self, path: &str, argv: &str) -> Result<(), String>;
    fn request_exit(&self);
    fn start_unpack(&self, _base_path: &str, _update_path: Option<&str>, _out_dir: &str) -> Result<(), String> {
        Err(String::from("On-console unpacker is only available on Switch 2"))
    }
    fn poll_unpack(&self) -> Option<UnpackStatus> {
        None
    }
    fn cancel_unpack(&self) {}
    /// Picks a compatible installed donor Title ID (`0x01...` for Switch 1, `0x04...` for Switch 2).
    /// Returns `None` on desktop/test hosts (fall back to `donor_tid_hex`),
    /// `Some(Ok(tid))` when a compatible installed donor is found, or `Some(Err(msg))` if none is installed.
    fn pick_donor_tid(&self, _game_tid: u64, _is_switch2: bool) -> Option<Result<u64, String>> {
        None
    }
    fn supports_async_cover_decode(&self) -> bool {
        false
    }
    fn submit_cover_decode(&self, _gen: u32, _slot: usize, _path: Option<&str>, _embedded: Option<&[u8]>) -> bool {
        false
    }
    fn poll_cover_decode(&self) -> Option<(u32, usize, Option<crate::image::RgbaImage>)> {
        None
    }
    fn set_usb_mtp_enabled(&self, _enabled: bool) {}
    fn poll_usb_mtp(&self) -> UsbMtpStatus {
        UsbMtpStatus::default()
    }
    /// Reads the clean signed `main.npdm` of an installed donor Title ID (`0x01...` / `0x04...`).
    fn read_donor_npdm(&self, _donor_tid: u64) -> Option<Vec<u8>> {
        None
    }
}
