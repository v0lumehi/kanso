//! NVIDIA results (`NvResult`), the first word of the answer of most commands of the service.

pub const SUCCESS: u32 = 0x0;
pub const NOT_IMPLEMENTED: u32 = 0x1;
pub const NOT_SUPPORTED: u32 = 0x2;
pub const NOT_INITIALIZED: u32 = 0x3;
pub const BAD_PARAMETER: u32 = 0x4;
pub const TIMEOUT: u32 = 0x5;
pub const INSUFFICIENT_MEMORY: u32 = 0x6;
pub const READ_ONLY_ATTRIBUTE: u32 = 0x7;
pub const INVALID_STATE: u32 = 0x8;
pub const INVALID_ADDRESS: u32 = 0x9;
pub const INVALID_SIZE: u32 = 0xA;
pub const BAD_VALUE: u32 = 0xB;
pub const ALREADY_ALLOCATED: u32 = 0xD;
pub const BUSY: u32 = 0xE;
pub const RESOURCE_ERROR: u32 = 0xF;
pub const COUNT_MISMATCH: u32 = 0x10;
pub const FILE_OPERATION_FAILED: u32 = 0x30003;
pub const IOCTL_FAILED: u32 = 0x3000F;
pub const ACCESS_DENIED: u32 = 0x30010;
pub const FILE_NOT_FOUND: u32 = 0x30013;
pub const MODULE_NOT_PRESENT: u32 = 0xA000E;
