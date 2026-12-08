//! The NVIDIA driver service (`nvdrv`) of a Switch 1 game, answered by Kanso.
//!
//! On a Switch 1 the SDK of a game talks to the driver service `nvdrv` with HIPC messages. The graphics of
//! the game run on OunceVK, so Kanso does not need that service for them. But the video library of the SDK
//! (NvMM in `subsdk0`, used by `nn::movie`) opens the video decoder (NVDEC), the video image converter (VIC),
//! the memory device (`/dev/nvmap`) and the syncpoint device (`/dev/nvhost-ctrl`) through it. A program on a
//! Switch 2 cannot reach these devices (measured, commit becf04a). This crate answers the service like the
//! Switch 1 driver would: it keeps the devices, reads the command streams that the SDK submits, forwards NVDEC
//! frames to the platform video decoder (Switch 2 hardware viddec on the device), and runs VIC (colour
//! conversion) on the CPU.
//!
//! The crate is pure: the platform (memory of the process, kernel events, the video decoder, the log) is
//! the trait [`platform::NvPlatform`], implemented by the loader. All of it can be tested on the host.
//!
//! Parts:
//! - [`service`]: the commands of the service (Open, Ioctl, Close, Initialize, QueryEvent, ...) and the table
//!   of open devices.
//! - `nvmap`, `ctrl`, `channel`, `iova`, `host1x`: the devices and the host1x command stream.
//! - [`nvdec`]: the NVDEC engine (class 0xF0).
//! - [`vic`]: the VIC engine (class 0x5D).
//! - [`engine`], [`video`], [`request`], [`result`], [`platform`]: the shared interfaces.

#![cfg_attr(target_os = "none", no_std)]

extern crate alloc;

pub mod channel;
pub mod ctrl;
pub mod engine;
pub mod host1x;
pub mod ioctl;
pub mod iova;
pub mod nvdec;
pub mod nvmap;
pub mod platform;
pub mod request;
pub mod result;
pub mod service;
pub mod surface;
pub mod vic;
pub mod video;
