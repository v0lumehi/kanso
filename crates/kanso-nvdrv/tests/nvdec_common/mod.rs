//! Shared parts of the NVDEC tests: a fake `EngineHost` (memory as buffers at device addresses, a decoder
//! that records its input), helpers that write registers, and helpers that run `ffmpeg` for the checks
//! against a real decoder.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use kanso_nvdrv::engine::{Engine, EngineHost, FrameStore};
use kanso_nvdrv::nvdec::{regs, Nvdec};
use kanso_nvdrv::video::{Codec, DecodeError, DecodedFrame};

pub mod h264_sdk;
pub mod vp9_sdk;

/// What the fake decoder gives for a frame.
pub type DecodeFn = Box<dyn FnMut(Codec, &[u8]) -> Result<Option<DecodedFrame>, DecodeError>>;

pub struct FakeHost {
    /// Buffers by their device address.
    pub buffers: BTreeMap<u64, Vec<u8>>,
    /// What the engine gave the decoder.
    pub decoded: Vec<(Codec, Vec<u8>)>,
    pub logs: Vec<String>,
    pub dumps: Vec<(String, Vec<u8>)>,
    pub trace: bool,
    pub decoder: DecodeFn,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self {
            buffers: BTreeMap::new(),
            decoded: Vec::new(),
            logs: Vec::new(),
            dumps: Vec::new(),
            trace: false,
            // A picture whose first luma byte is the number of the decode call.
            decoder: Box::new(|_, _| Ok(Some(DecodedFrame { width: 16, height: 16, ..DecodedFrame::default() }))),
        }
    }
}

impl FakeHost {
    fn buffer_at(&mut self, iova: u64, len: usize) -> Option<&mut [u8]> {
        let (&base, buffer) = self.buffers.range_mut(..=iova).next_back()?;
        let start = usize::try_from(iova - base).ok()?;
        buffer.get_mut(start..start.checked_add(len)?)
    }

    pub fn dump(&self, name: &str) -> Option<&[u8]> {
        self.dumps.iter().find(|(n, _)| n == name).map(|(_, d)| d.as_slice())
    }
}

impl EngineHost for FakeHost {
    fn read(&mut self, iova: u64, out: &mut [u8]) -> bool {
        match self.buffer_at(iova, out.len()) {
            Some(data) => {
                out.copy_from_slice(data);
                true
            }
            None => false,
        }
    }

    fn write(&mut self, iova: u64, data: &[u8]) -> bool {
        match self.buffer_at(iova, data.len()) {
            Some(slot) => {
                slot.copy_from_slice(data);
                true
            }
            None => false,
        }
    }

    fn decode(&mut self, codec: Codec, data: &[u8]) -> Result<Option<DecodedFrame>, DecodeError> {
        self.decoded.push((codec, data.to_vec()));
        (self.decoder)(codec, data)
    }

    fn log(&mut self, args: fmt::Arguments<'_>) {
        self.logs.push(args.to_string());
    }

    fn trace(&self) -> bool {
        self.trace
    }

    fn dump(&mut self, name: &str, data: &[u8]) {
        self.dumps.push((name.to_string(), data.to_vec()));
    }
}

/// An engine with its host and frame store.
#[derive(Default)]
pub struct Rig {
    pub nvdec: Nvdec,
    pub host: FakeHost,
    pub frames: FrameStore,
}

impl Rig {
    pub fn write(&mut self, method: u32, value: u32) {
        self.nvdec.write_method(method, value, &mut self.host, &mut self.frames);
    }

    /// Puts `data` at the device address `iova` (a multiple of 256) and writes the address register.
    pub fn buffer(&mut self, method: u32, iova: u64, data: Vec<u8>) {
        assert_eq!(iova & 0xFF, 0);
        self.host.buffers.insert(iova, data);
        self.write(method, (iova >> 8) as u32);
    }

    /// Writes the luma register of the picture `index`.
    pub fn luma(&mut self, index: u32, iova: u64) {
        self.write(regs::SET_PICTURE_LUMA_OFFSET0 + index, (iova >> 8) as u32);
    }

    pub fn execute(&mut self) {
        self.write(regs::EXECUTE, 1);
    }
}

pub const FFMPEG: &str = "/opt/homebrew/bin/ffmpeg";

/// A fresh directory for the files of one test.
pub fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kanso-nvdec-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs `ffmpeg` with `args`; panics with its output when it fails.
pub fn ffmpeg(args: &[&str]) -> String {
    let output = Command::new(FFMPEG)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args(args)
        .output()
        .expect("ffmpeg (Homebrew) is needed for this test");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success() && stderr.trim().is_empty(), "ffmpeg {args:?} failed or complained:\n{stderr}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The MD5 of each picture that `ffmpeg` decodes from `file`, in output order. `single_thread` and no
/// frame threads, so the order is the order of the frames in the file.
pub fn frame_md5s(file: &Path, input_format: &str) -> Vec<String> {
    let file = file.to_str().unwrap();
    let out =
        ffmpeg(&["-threads", "1", "-f", input_format, "-i", file, "-fps_mode", "passthrough", "-f", "framemd5", "-"]);
    out.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.rsplit(',').next())
        .map(|m| m.trim().to_string())
        .collect()
}

/// The frames of an IVF file.
pub fn read_ivf(data: &[u8]) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut at = 32;
    while at + 12 <= data.len() {
        let size = u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        frames.push(data[at + 12..at + 12 + size].to_vec());
        at += 12 + size;
    }
    frames
}

/// An IVF file with `frames`, one per time stamp.
pub fn write_ivf(fourcc: &[u8; 4], width: u16, height: u16, frames: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"DKIF");
    out.extend_from_slice(&[0, 0, 32, 0]);
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&30u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(frames.len() as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    for (i, frame) in frames.iter().enumerate() {
        out.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        out.extend_from_slice(&(i as u64).to_le_bytes());
        out.extend_from_slice(frame);
    }
    out
}
