//! VIC register numbers (THI METHOD0 value; the byte offset is `number * 4`).
//!
//! Source: the `VicRegisters` struct of Ryujinx (`Ryujinx.Graphics.Vic/VicRegisters.cs`, MIT license) and the
//! Tegra tests of libdrm (`tests/tegra/vic40.c`, MIT license). Byte offsets: SetApplicationID 0x200,
//! Execute 0x300, SetSurface(slot, index) 0x400 + (slot * 8 + index) * 12, SetConfigStructOffset 0x708,
//! SetFilterStructOffset 0x70C, SetOutputSurface 0x720.

/// `SetApplicationID` (byte offset 0x200).
pub const SET_APPLICATION_ID: u32 = 0x80;
/// `Execute` (byte offset 0x300): runs the command.
pub const EXECUTE: u32 = 0xC0;
/// First `SetSurfacexSlotx` register (byte offset 0x400): luma, chroma U, chroma V offsets of slot 0, index 0.
pub const SET_SURFACE_BASE: u32 = 0x100;
/// `SetConfigStructOffset` (byte offset 0x708).
pub const SET_CONFIG_STRUCT_OFFSET: u32 = 0x1C2;
/// `SetFilterStructOffset` (byte offset 0x70C).
pub const SET_FILTER_STRUCT_OFFSET: u32 = 0x1C3;
/// `SetOutputSurface` luma offset (byte offset 0x720); chroma U and V follow.
pub const SET_OUTPUT_SURFACE: u32 = 0x1C8;
/// Number of input slots.
pub const SLOTS: usize = 8;
/// Number of registers that the engine keeps (methods at or above this are ignored).
pub const REG_COUNT: usize = 0x200;

/// Register number of plane `plane` (0 luma, 1 chroma U, 2 chroma V) of input slot `slot`, surface index
/// `index` (0 is the current picture).
pub const fn surface_reg(slot: usize, index: usize, plane: usize) -> u32 {
    SET_SURFACE_BASE + ((slot * 8 + index) * 3 + plane) as u32
}
