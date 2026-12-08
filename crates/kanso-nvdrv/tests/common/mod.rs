//! A fake platform for the tests: a byte array as the memory of the process, counted events and handles, and
//! the log and the dumps kept in vectors. Plus helpers that send commands to the service.
#![allow(dead_code)]

use core::fmt;

use kanso_nvdrv::platform::{EventPair, NvPlatform};
use kanso_nvdrv::request::{Buf, Reply, Request};
use kanso_nvdrv::service::NvDrv;
use kanso_nvdrv::video::{Codec, DecodeError, DecodedFrame};

/// Base of the fake memory: wider than 32 bits, like the addresses of the process.
pub const BASE: u64 = 0x80_0000_0000;
/// Size of the fake memory.
pub const MEM_SIZE: usize = 8 << 20;
/// Where the helpers put the path of Open.
pub const PATH_AT: u64 = BASE;
/// Where the helpers put the input struct of an ioctl.
pub const IN_AT: u64 = BASE + 0x1000;
/// Where the helpers let the service write the output struct.
pub const OUT_AT: u64 = BASE + 0x6000;
/// First byte of memory that tests use for their own buffers.
pub const GAME_AT: u64 = BASE + 0x10000;
/// Where `alloc` takes memory from.
pub const HEAP_AT: u64 = BASE + (4 << 20);

pub struct FakePlat {
    pub mem: Vec<u8>,
    pub heap_next: u64,
    pub allocs: Vec<(u64, u64)>,
    pub freed: Vec<(u64, u64)>,
    pub next_handle: u32,
    pub signaled: Vec<u32>,
    pub cleared: Vec<u32>,
    pub closed: Vec<u32>,
    pub logs: Vec<String>,
    pub dumps: Vec<(String, Vec<u8>)>,
    pub trace: bool,
    pub refuse_events: bool,
    pub resets: usize,
}

impl FakePlat {
    pub fn new() -> Self {
        Self {
            mem: vec![0; MEM_SIZE],
            heap_next: HEAP_AT,
            allocs: Vec::new(),
            freed: Vec::new(),
            next_handle: 0x100,
            signaled: Vec::new(),
            cleared: Vec::new(),
            closed: Vec::new(),
            logs: Vec::new(),
            dumps: Vec::new(),
            trace: false,
            refuse_events: false,
            resets: 0,
        }
    }

    fn range(&self, addr: u64, len: usize) -> Option<std::ops::Range<usize>> {
        let start = usize::try_from(addr.checked_sub(BASE)?).ok()?;
        let end = start.checked_add(len)?;
        (end <= self.mem.len()).then_some(start..end)
    }

    pub fn put(&mut self, addr: u64, data: &[u8]) {
        let r = self
            .range(addr, data.len())
            .expect("test write out of the fake memory");
        self.mem[r].copy_from_slice(data);
    }

    pub fn put_words(&mut self, addr: u64, words: &[u32]) {
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        self.put(addr, &bytes);
    }

    pub fn get(&self, addr: u64, len: usize) -> Vec<u8> {
        let r = self
            .range(addr, len)
            .expect("test read out of the fake memory");
        self.mem[r].to_vec()
    }

    pub fn word(&self, addr: u64) -> u32 {
        u32::from_le_bytes(self.get(addr, 4).try_into().unwrap())
    }

    /// Log lines that contain `needle`.
    pub fn logged(&self, needle: &str) -> usize {
        self.logs.iter().filter(|l| l.contains(needle)).count()
    }
}

impl NvPlatform for FakePlat {
    fn read(&self, addr: u64, out: &mut [u8]) -> bool {
        match self.range(addr, out.len()) {
            Some(r) => {
                out.copy_from_slice(&self.mem[r]);
                true
            }
            None => false,
        }
    }

    fn write(&mut self, addr: u64, data: &[u8]) -> bool {
        match self.range(addr, data.len()) {
            Some(r) => {
                self.mem[r].copy_from_slice(data);
                true
            }
            None => false,
        }
    }

    fn alloc(&mut self, size: u64, align: u64) -> Option<u64> {
        let addr = (self.heap_next + align - 1) & !(align - 1);
        self.range(addr, size as usize)?;
        self.heap_next = addr + size;
        self.allocs.push((addr, size));
        Some(addr)
    }

    fn free(&mut self, addr: u64, size: u64, _align: u64) {
        self.freed.push((addr, size));
    }

    fn create_event(&mut self) -> Option<EventPair> {
        if self.refuse_events {
            return None;
        }
        let writable = self.next_handle;
        self.next_handle += 2;
        Some(EventPair {
            writable,
            readable: writable + 1,
        })
    }

    fn signal_event(&mut self, writable: u32) {
        self.signaled.push(writable);
    }

    fn clear_event(&mut self, writable: u32) {
        self.cleared.push(writable);
    }

    fn close_handle(&mut self, handle: u32) {
        self.closed.push(handle);
    }

    fn decode(&mut self, _codec: Codec, _data: &[u8]) -> Result<Option<DecodedFrame>, DecodeError> {
        Err(DecodeError::Unsupported)
    }

    fn reset_decoder(&mut self) {
        self.resets += 1;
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

    fn now_ns(&self) -> u64 {
        0
    }
}

pub fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

pub fn word_at(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap())
}

/// Sends a command with raw data and no buffers.
pub fn cmd(
    drv: &mut NvDrv,
    plat: &mut FakePlat,
    cmd: u32,
    data: &[u8],
    copy_handles: &[u32],
) -> Reply {
    let req = Request {
        cmd,
        data,
        in_bufs: &[],
        out_bufs: &[],
        copy_handles,
        pid: None,
    };
    drv.handle(&req, plat)
}

/// Open: returns (fd, NvResult).
pub fn open(drv: &mut NvDrv, plat: &mut FakePlat, path: &str) -> (u32, u32) {
    let mut bytes = path.as_bytes().to_vec();
    bytes.push(0);
    plat.put(PATH_AT, &bytes);
    let in_bufs = [Buf {
        addr: PATH_AT,
        size: bytes.len() as u64,
    }];
    let req = Request {
        cmd: 0,
        data: &[],
        in_bufs: &in_bufs,
        out_bufs: &[],
        copy_handles: &[],
        pid: None,
    };
    let rep = drv.handle(&req, plat);
    assert_eq!(rep.result, 0);
    assert_eq!(rep.data.len(), 8, "Open answers fd and NvResult");
    (word_at(&rep.data, 0), word_at(&rep.data, 1))
}

/// Open that must work.
pub fn open_ok(drv: &mut NvDrv, plat: &mut FakePlat, path: &str) -> u32 {
    let (fd, r) = open(drv, plat, path);
    assert_eq!(r, 0, "open {path}");
    fd
}

/// Ioctl (command `cmd_id` 1, 11 or 12) with `args` as input; the buffers have the size of the struct.
pub fn ioctl_cmd(
    drv: &mut NvDrv,
    plat: &mut FakePlat,
    cmd_id: u32,
    fd: u32,
    code: u32,
    args: &[u8],
) -> (u32, Vec<u8>) {
    let size = ((code >> 16) & 0x3FFF) as usize;
    let mut input = args.to_vec();
    input.resize(size.max(args.len()), 0);
    plat.put(IN_AT, &input);
    plat.put(OUT_AT, &vec![0xEE; size]);
    let in_bufs = [
        Buf {
            addr: IN_AT,
            size: size as u64,
        },
        Buf::default(),
    ];
    let out_bufs = [
        Buf {
            addr: OUT_AT,
            size: size as u64,
        },
        Buf::default(),
    ];
    let data = words(&[fd, code]);
    let req = Request {
        cmd: cmd_id,
        data: &data,
        in_bufs: &in_bufs,
        out_bufs: &out_bufs,
        copy_handles: &[],
        pid: None,
    };
    let rep = drv.handle(&req, plat);
    assert_eq!(rep.result, 0);
    assert_eq!(rep.data.len(), 4, "Ioctl answers one NvResult");
    (word_at(&rep.data, 0), plat.get(OUT_AT, size))
}

/// Ioctl (command 1).
pub fn ioctl(
    drv: &mut NvDrv,
    plat: &mut FakePlat,
    fd: u32,
    code: u32,
    args: &[u8],
) -> (u32, Vec<u8>) {
    ioctl_cmd(drv, plat, 1, fd, code, args)
}

/// A code for a variable-size ioctl (submit, map): direction in/out, `size` bytes.
pub fn rw_code(kind_nr: u32, size: usize) -> u32 {
    0xC000_0000 | ((size as u32) << 16) | kind_nr
}

pub const NVMAP_CREATE: u32 = 0xC008_0101;
pub const NVMAP_FROM_ID: u32 = 0xC008_0103;
pub const NVMAP_ALLOC: u32 = 0xC020_0104;
pub const NVMAP_FREE: u32 = 0xC018_0105;
pub const NVMAP_PARAM: u32 = 0xC00C_0109;
pub const NVMAP_GET_ID: u32 = 0xC008_010E;

/// Creates an nvmap handle of `size` bytes on the memory at `addr` (0: memory of the platform).
pub fn nvmap_handle(
    drv: &mut NvDrv,
    plat: &mut FakePlat,
    nvmap_fd: u32,
    size: u32,
    addr: u64,
) -> u32 {
    let (r, out) = ioctl(drv, plat, nvmap_fd, NVMAP_CREATE, &words(&[size, 0]));
    assert_eq!(r, 0);
    let handle = word_at(&out, 1);
    let mut alloc = words(&[handle, 0, 0, 0x1000, 0, 0]);
    alloc.extend_from_slice(&addr.to_le_bytes());
    let (r, _) = ioctl(drv, plat, nvmap_fd, NVMAP_ALLOC, &alloc);
    assert_eq!(r, 0);
    handle
}
