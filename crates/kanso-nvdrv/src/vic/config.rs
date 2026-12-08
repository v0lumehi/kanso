//! The configuration struct that VIC reads from memory on execute.
//!
//! The layout (a list of bit fields in 64-bit words) is the `ConfigStruct` of Ryujinx
//! (`Ryujinx.Graphics.Vic/Types/*.cs`, MIT license) and of libdrm (`tests/tegra/vic40.h`, MIT license). The
//! bit positions are absolute inside each sub-struct. Everything is read with bounds checks.

use super::regs::SLOTS;

/// Size of the configuration struct in bytes: pipe 16, output 16, output surface 16, output matrix 32, four
/// clear rectangles 64, eight slots of 176.
pub const CONFIG_SIZE: usize = 144 + SLOTS * SLOT_SIZE;
const SLOT_SIZE: usize = 176;

/// Pixel formats (`PixelFormat` of Ryujinx, the numbers of the hardware).
pub mod fmt {
    pub const A8B8G8R8: u32 = 31;
    pub const A8R8G8B8: u32 = 32;
    pub const X8B8G8R8: u32 = 35;
    pub const X8R8G8B8: u32 = 36;
    pub const Y8_U8V8_N420: u32 = 67;
    /// "NV12": luma plane, then interleaved U, V.
    pub const Y8_V8U8_N420: u32 = 68;
    pub const Y8_U8_V8_N420: u32 = 72;
}

/// Reads `n` (at most 32) bits at bit `lo` of the sub-struct at byte `base`, little endian.
pub fn bits(buf: &[u8], base: usize, lo: u32, n: u32) -> u32 {
    let mut v = 0u64;
    for i in 0..n {
        let bit = lo + i;
        let byte = buf.get(base + (bit / 8) as usize).copied().unwrap_or(0);
        v |= (((byte >> (bit % 8)) & 1) as u64) << i;
    }
    v as u32
}

/// Like [`bits`], sign extended from `n` bits.
fn sbits(buf: &[u8], base: usize, lo: u32, n: u32) -> i32 {
    let v = bits(buf, base, lo, n);
    ((v << (32 - n)) as i32) >> (32 - n)
}

/// A colour matrix (`MatrixStruct`): `out = ((c0 * x + c1 * y + c2 * z) >> shift) + c3`, then `>> 8`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Matrix {
    pub enable: bool,
    pub shift: u32,
    /// `coeff[row][column]`: column 0..3 are the factors of the three input channels, column 3 the constant.
    pub coeff: [[i32; 4]; 3],
}

fn matrix(buf: &[u8], base: usize) -> Matrix {
    let c = |lo| sbits(buf, base, lo, 20);
    Matrix {
        enable: bits(buf, base, 127, 1) != 0,
        shift: bits(buf, base, 60, 4),
        coeff: [
            [c(0), c(64), c(128), c(192)],
            [c(20), c(84), c(148), c(212)],
            [c(40), c(104), c(168), c(232)],
        ],
    }
}

/// Output side of the config.
#[derive(Clone, Copy, Debug, Default)]
pub struct OutputCfg {
    pub background: [u32; 4],
    /// Target rectangle (inclusive): left, right, top, bottom.
    pub target: [u32; 4],
    pub format: u32,
    pub block_kind: u32,
    pub block_height: u32,
    pub width: u32,
    pub height: u32,
    pub luma_width: u32,
    pub luma_height: u32,
    pub chroma_width: u32,
    pub chroma_height: u32,
}

/// One input slot.
#[derive(Clone, Copy, Debug, Default)]
pub struct SlotCfg {
    pub enable: bool,
    pub frame_format: u32,
    pub constant_alpha: bool,
    pub planar_alpha: u32,
    pub clamp_low: u32,
    pub clamp_high: u32,
    /// Source rectangle in 16.16 fixed point: left, right, top, bottom.
    pub src: [u32; 4],
    /// Destination rectangle in pixels (inclusive): left, right, top, bottom.
    pub dst: [u32; 4],
    pub format: u32,
    pub block_kind: u32,
    pub block_height: u32,
    pub width: u32,
    pub height: u32,
    pub luma_width: u32,
    pub luma_height: u32,
    pub chroma_width: u32,
    pub chroma_height: u32,
    pub matrix: Matrix,
}

/// The parsed config. Values are the raw field values (sizes are "minus one" as in the hardware: the
/// `width` fields hold the width less one).
#[derive(Clone, Copy, Debug, Default)]
pub struct Config {
    pub out: OutputCfg,
    pub slots: [SlotCfg; SLOTS],
}

impl Config {
    /// Parses a config struct. `raw` shorter than [`CONFIG_SIZE`] reads missing bytes as zero.
    pub fn parse(raw: &[u8]) -> Config {
        let b = |base, lo, n| bits(raw, base, lo, n);
        let mut cfg = Config::default();
        let o = &mut cfg.out;
        o.background = [b(16, 6, 10), b(16, 16, 10), b(16, 26, 10), b(16, 36, 10)];
        o.target = [b(16, 64, 14), b(16, 80, 14), b(16, 96, 14), b(16, 112, 14)];
        o.format = b(32, 0, 7);
        o.block_kind = b(32, 11, 4);
        o.block_height = b(32, 15, 4);
        o.width = b(32, 32, 14);
        o.height = b(32, 46, 14);
        o.luma_width = b(32, 64, 14);
        o.luma_height = b(32, 78, 14);
        o.chroma_width = b(32, 96, 14);
        o.chroma_height = b(32, 110, 14);
        for (i, s) in cfg.slots.iter_mut().enumerate() {
            let base = 144 + i * SLOT_SIZE;
            s.enable = b(base, 0, 1) != 0;
            s.frame_format = b(base, 16, 4);
            s.planar_alpha = b(base, 160, 10);
            s.constant_alpha = b(base, 170, 1) != 0;
            s.clamp_low = b(base, 128, 10);
            s.clamp_high = b(base, 138, 10);
            s.src = [b(base, 256, 30), b(base, 288, 30), b(base, 320, 30), b(base, 352, 30)];
            s.dst = [b(base, 384, 14), b(base, 400, 14), b(base, 416, 14), b(base, 432, 14)];
            let sf = base + 64;
            s.format = b(sf, 0, 7);
            s.block_kind = b(sf, 11, 4);
            s.block_height = b(sf, 15, 4);
            s.width = b(sf, 32, 14);
            s.height = b(sf, 46, 14);
            s.luma_width = b(sf, 64, 14);
            s.luma_height = b(sf, 78, 14);
            s.chroma_width = b(sf, 96, 14);
            s.chroma_height = b(sf, 110, 14);
            s.matrix = matrix(raw, base + 96);
        }
        cfg
    }
}
