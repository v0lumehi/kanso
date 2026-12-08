//! One command of the service as the loader hands it over, and the answer.

use alloc::vec::Vec;

/// A buffer of the message: CPU address and size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buf {
    pub addr: u64,
    pub size: u64,
}

/// One command of the service.
///
/// The loader parses the HIPC/CMIF message. The commands of `nvdrv` use "auto select" buffers (types 0x21
/// and 0x22): the client sends an A and an X buffer for each input, and a B and a C buffer for each output,
/// one of each pair with size 0. The loader hands over the one that has a size (or the A/B one when both are
/// empty), in the order of the command: `in_bufs[0]` is the first input, `out_bufs[0]` the first output.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// CMIF command id (0 Open, 1 Ioctl, 2 Close, 3 Initialize, 4 QueryEvent, ...).
    pub cmd: u32,
    /// The raw data of the command after the CMIF header (the arguments), little endian.
    pub data: &'a [u8],
    pub in_bufs: &'a [Buf],
    pub out_bufs: &'a [Buf],
    /// Handles that the client copied into the message (for example the transfer memory of Initialize).
    pub copy_handles: &'a [u32],
    /// Process id of the client when the message sent one.
    pub pid: Option<u64>,
}

/// The answer to one command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    /// CMIF result (0 is success). The NVIDIA result of a command is part of `data`.
    pub result: u32,
    /// The raw data of the answer after the CMIF header, little endian.
    pub data: Vec<u8>,
    /// Handles to copy to the client (for example the event of QueryEvent).
    pub copy_handles: Vec<u32>,
}
