//! The objects a trace records and the collector state.

use super::*;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrMem {
    pub mem: u64,
    pub size: u64,
    pub map_off: u64,
    pub map_sz: u64,
    pub mt: u32,
    pub ptr: u64,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrBuf {
    pub buf: u64,
    pub size: u64,
    pub mem_off: u64,
    pub usage: u32,
    pub mem: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrShd {
    pub mod_h: u64,
    pub stage: u8,
    pub used: bool,
    pub dumped: bool,
    pub code: Vec<u32>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TrPipe {
    pub pipe: u64,
    pub topo: u8,
    pub restart: u8,
    pub discard: u8,
    pub has_gs: u8,
    pub vb_cnt: u8,
    pub va_cnt: u8,
    pub vs_idx: i16,
    pub gs_idx: i16,
    pub vb_stride: [u16; 8],
    pub va_loc: [u8; 16],
    pub va_bind: [u8; 16],
    pub va_fmt: [u8; 16],
    pub va_off: [u16; 16],
}

impl Default for TrPipe {
    fn default() -> Self {
        Self {
            pipe: 0,
            topo: 0,
            restart: 0,
            discard: 0,
            has_gs: 0,
            vb_cnt: 0,
            va_cnt: 0,
            vs_idx: -1,
            gs_idx: -1,
            vb_stride: [0; 8],
            va_loc: [0; 16],
            va_bind: [0; 16],
            va_fmt: [0; 16],
            va_off: [0; 16],
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TrBoundState {
    pub pipe: u64,
    pub vb: [u64; 8],
    pub vb_off: [u64; 8],
    pub ib: u64,
    pub ib_off: u64,
    pub ib_ty: u32,
    pub ds: [u64; 4],
    pub ds_doff: [[u32; DS_SLOTS]; 4],
    pub ds_dcnt: [u8; 4],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TracePresentAction {
    None,
    Started { cap_idx: u32, frame_num: u32 },
    Finished { cap_idx: u32, frame_num: u32, draws: u32, flushes: u32, text: String },
}

#[derive(Clone, Debug, Default)]
pub struct TraceCollector {
    pub armed: bool,
    pub active: bool,
    pub cap_idx: u32,
    pub draws: u32,
    pub flushes: u32,
    pub log: String,
    pub mems: Vec<TrMem>,
    pub bufs: Vec<TrBuf>,
    pub shds: Vec<TrShd>,
    pub pipes: Vec<TrPipe>,
    pub dss: DsTable,
    pub bound: TrBoundState,
    /// Frames between two traces; 0: the frames in [`TRIGGER_FRAMES`].
    pub every: u32,
    /// How many traces `every` gives.
    pub count: u32,
}
