//! NVN guest shadow structures, 48-byte inline buffer ABI, and hardware truth math.

use core::mem::{offset_of, size_of};

use kanso_abi::OvkTexDesc;

pub const OVK_BUF_MAGIC: u32 = 0x0046_5542; // 'B','U','F',0
pub const OVK_SAMPLER_MAGIC: u32 = 0x534D_5030; // 'S','M','P','0'
pub const NVN_SPARSE_TILE_LAYOUT_BYTES: usize = 32;

pub const OVK_TEX_FLAG_LINEAR: i32 = 0x10;
pub const OVK_TEX_FLAG_SPARSE: i32 = 0x20;
pub const OVK_TEX_FLAG_LINEAR_RT: i32 = 0x40;
pub const OVK_TEX_FLAG_MINIMAL: i32 = 0x200;

pub const OVK_VIEW_HAS_LEVELS: u8 = 0x01;
pub const OVK_VIEW_HAS_LAYERS: u8 = 0x02;
pub const OVK_VIEW_HAS_FORMAT: u8 = 0x04;
pub const OVK_VIEW_HAS_TARGET: u8 = 0x08;
pub const OVK_VIEW_HAS_SWIZZLE: u8 = 0x10;
pub const OVK_VIEW_HAS_DS_MODE: u8 = 0x20;

pub const IDENTITY_SWIZZLE: [u8; 4] = [2, 3, 4, 5];

/// Inline 48-byte (`0x30`) guest `NVNbuffer` representation.
///
/// Game ring allocators mutate `offset` (`+0x18`) and `size` (`+0x20`) directly in
/// guest memory, so `gpu_address()` computes `gpu_addr + offset` from live fields.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NvnBufferInline {
    pub magic: u32,
    pub _pad: u32,
    pub pool_obj: u64,
    pub gpu_addr: u64,
    pub offset: i64,
    pub size: u64,
    pub _reserved: u64,
}

const _: () = assert!(size_of::<NvnBufferInline>() == 0x30);
const _: () = assert!(offset_of!(NvnBufferInline, magic) == 0x00);
const _: () = assert!(offset_of!(NvnBufferInline, pool_obj) == 0x08);
const _: () = assert!(offset_of!(NvnBufferInline, gpu_addr) == 0x10);
const _: () = assert!(offset_of!(NvnBufferInline, offset) == 0x18);
const _: () = assert!(offset_of!(NvnBufferInline, size) == 0x20);

impl NvnBufferInline {
    pub fn init(&mut self, pool_obj: u64, pool_gpu_addr: u64, offset: i64, size: u64) {
        self.magic = OVK_BUF_MAGIC;
        self._pad = 0;
        self.pool_obj = pool_obj;
        self.gpu_addr = pool_gpu_addr;
        self.offset = offset;
        self.size = size;
        self._reserved = 0;
    }

    pub fn finalize(&mut self) {
        *self = Self::default();
    }

    pub const fn is_valid(&self) -> bool {
        self.magic == OVK_BUF_MAGIC
    }

    pub const fn gpu_address(&self) -> u64 {
        if self.magic == OVK_BUF_MAGIC && self.gpu_addr != 0 {
            self.gpu_addr.wrapping_add(self.offset as u64)
        } else {
            0
        }
    }

    pub const fn pool(&self) -> u64 {
        if self.magic == OVK_BUF_MAGIC {
            self.pool_obj
        } else {
            0
        }
    }

    pub const fn offset(&self) -> i64 {
        if self.magic == OVK_BUF_MAGIC {
            self.offset
        } else {
            0
        }
    }

    pub const fn size(&self) -> u64 {
        if self.magic == OVK_BUF_MAGIC {
            self.size
        } else {
            0
        }
    }
}

/// Shadow state for `NVNbufferBuilder` (`nvnBufferBuilderSetDefaults` preserves `device`).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NvnBufBuilderShadow {
    pub device: u64,
    pub pool: u64,
    pub offset: i64,
    pub size: u64,
}

impl NvnBufBuilderShadow {
    pub fn set_defaults(&mut self) {
        let dev = self.device;
        *self = Self::default();
        self.device = dev;
    }

    pub fn set_storage(&mut self, pool: u64, offset: i64, size: u64) {
        self.pool = pool;
        self.offset = offset;
        self.size = size;
    }
}

/// Shadow state for `NVNtextureBuilder` (`<= 0x50` bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct NvnTexBuilderShadow {
    pub device: u64,
    pub pool: u64,
    pub offset: i64,
    pub packaged_data: u64,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    pub levels: i32,
    pub format: i32,
    pub flags: i32,
    pub stride: u32,
    pub target: u8,
    pub samples: u8,
    pub depth_stencil_mode: u8,
    pub has_packaged_layout: u8,
    pub packaged_block: u8,
    pub swizzle: [u8; 4],
}

const _: () = assert!(size_of::<NvnTexBuilderShadow>() <= 0x50);

impl Default for NvnTexBuilderShadow {
    fn default() -> Self {
        Self {
            device: 0,
            pool: 0,
            offset: 0,
            packaged_data: 0,
            width: 1,
            height: 1,
            depth: 1,
            levels: 1,
            format: 0x25,
            flags: 0,
            stride: 0,
            target: 1,
            samples: 0,
            depth_stencil_mode: 0,
            has_packaged_layout: 0,
            packaged_block: 0,
            swizzle: IDENTITY_SWIZZLE,
        }
    }
}

impl NvnTexBuilderShadow {
    /// Preserves `self.device` per Octopath UE4.18 fix, resetting all other fields to defaults.
    pub fn set_defaults(&mut self) {
        let dev = self.device;
        *self = Self::default();
        self.device = dev;
    }

    /// Passing `None` clears `has_packaged_layout` and `packaged_block`.
    pub fn set_packaged_layout(&mut self, block: Option<u8>) {
        match block {
            Some(b) => {
                self.has_packaged_layout = 1;
                self.packaged_block = b;
            }
            None => {
                self.has_packaged_layout = 0;
                self.packaged_block = 0;
            }
        }
    }

    pub fn to_ovk_tex_desc(&self) -> OvkTexDesc {
        OvkTexDesc {
            target: i32::from(self.target),
            width: self.width.max(1),
            height: self.height.max(1),
            depth: self.depth.max(1),
            levels: self.levels.max(1),
            format: self.format,
            samples: i32::from(self.samples),
            flags: self.flags,
            stride: self.stride,
            has_packaged_layout: self.has_packaged_layout,
            packaged_block: self.packaged_block,
        }
    }
}

/// Shadow state for `NVNtextureView` (exact 16 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NvnTexViewShadow {
    pub flags: u8,
    pub target: u8,
    pub min_level: u8,
    pub num_levels: u8,
    pub format: u16,
    pub min_layer: u16,
    pub num_layers: u16,
    pub swizzle: [u8; 4],
    pub depth_stencil: u8,
    pub _pad: u8,
}

const _: () = assert!(size_of::<NvnTexViewShadow>() == 16);

impl NvnTexViewShadow {
    pub fn set_defaults(&mut self) {
        *self = Self::default();
    }

    pub fn set_levels(&mut self, min_level: u8, num_levels: u8) {
        self.flags |= OVK_VIEW_HAS_LEVELS;
        self.min_level = min_level;
        self.num_levels = num_levels;
    }

    pub fn set_layers(&mut self, min_layer: u16, num_layers: u16) {
        self.flags |= OVK_VIEW_HAS_LAYERS;
        self.min_layer = min_layer;
        self.num_layers = num_layers;
    }

    pub fn set_format(&mut self, format: u16) {
        self.flags |= OVK_VIEW_HAS_FORMAT;
        self.format = format;
    }

    pub fn set_target(&mut self, target: u8) {
        self.flags |= OVK_VIEW_HAS_TARGET;
        self.target = target;
    }

    pub fn set_swizzle(&mut self, swizzle: [u8; 4]) {
        self.flags |= OVK_VIEW_HAS_SWIZZLE;
        self.swizzle = swizzle;
    }

    pub fn set_depth_stencil_mode(&mut self, mode: u8) {
        self.flags |= OVK_VIEW_HAS_DS_MODE;
        self.depth_stencil = mode;
    }

    pub fn compare(&self, other: &Self) -> bool {
        if ((self.flags ^ other.flags) & 0x3F) != 0 {
            return false;
        }
        if (self.flags & OVK_VIEW_HAS_LEVELS) != 0
            && (self.min_level != other.min_level || self.num_levels != other.num_levels)
        {
            return false;
        }
        if (self.flags & OVK_VIEW_HAS_LAYERS) != 0
            && (self.min_layer != other.min_layer || self.num_layers != other.num_layers)
        {
            return false;
        }
        if (self.flags & OVK_VIEW_HAS_FORMAT) != 0 && self.format != other.format {
            return false;
        }
        if (self.flags & OVK_VIEW_HAS_TARGET) != 0 && self.target != other.target {
            return false;
        }
        if (self.flags & OVK_VIEW_HAS_DS_MODE) != 0 && self.depth_stencil != other.depth_stencil {
            return false;
        }
        if (self.flags & OVK_VIEW_HAS_SWIZZLE) != 0 && self.swizzle != other.swizzle {
            return false;
        }
        true
    }
}

/// Sampler parameters (`NVNsamplerBuilder+8` / `NVNsampler+4`): exact 40 bytes.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct NvnSamplerParams {
    pub min_filter: u8,
    pub mag_filter: u8,
    pub wrap_s: u8,
    pub wrap_t: u8,
    pub wrap_r: u8,
    pub compare_mode: u8,
    pub compare_func: u8,
    pub reduction: u8,
    pub lod_min: f32,
    pub lod_max: f32,
    pub lod_bias: f32,
    pub max_anisotropy: f32,
    pub border: [f32; 4],
}

const _: () = assert!(size_of::<NvnSamplerParams>() == 40);

impl Default for NvnSamplerParams {
    fn default() -> Self {
        Self {
            min_filter: 4,
            mag_filter: 1,
            wrap_s: 1,
            wrap_t: 1,
            wrap_r: 1,
            compare_mode: 0,
            compare_func: 2,
            reduction: 0,
            lod_min: 0.0,
            lod_max: 1000.0,
            lod_bias: 0.0,
            max_anisotropy: 1.0,
            border: [0.0; 4],
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct NvnSamplerBuilderShadow {
    pub device: u64,
    pub params: NvnSamplerParams,
}

impl NvnSamplerBuilderShadow {
    pub fn set_defaults(&mut self) {
        self.device = 0;
        self.params = NvnSamplerParams::default();
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct NvnSamplerShadow {
    pub magic: u32,
    pub params: NvnSamplerParams,
}

impl NvnSamplerShadow {
    pub fn init(&mut self, builder: &NvnSamplerBuilderShadow) {
        self.magic = OVK_SAMPLER_MAGIC;
        self.params = builder.params;
    }

    pub fn finalize(&mut self) {
        self.magic = 0;
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NvnCopyRegion {
    pub xoffset: i32,
    pub yoffset: i32,
    pub zoffset: i32,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
}

const _: () = assert!(size_of::<NvnCopyRegion>() == 24);

/// `nv::GraphicsMemoryInfo` (32 bytes / `0x20` for HOS SDK <= 10).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NvGraphicsMemoryInfo {
    pub total_size: u64,
    pub free_size: u64,
    pub reserved_size: u64,
    pub largest_free_block: u64,
}

const _: () = assert!(size_of::<NvGraphicsMemoryInfo>() == 0x20);

/// Returns ZCull storage size: `((tiles * 8 + 0xff) & !0xff).max(0x100)` where
/// `tiles = ceil(width / 32) * ceil(height / 32) * depth.max(1)`.
pub const fn zcull_storage_size(width: u32, height: u32, depth: u32) -> u64 {
    let w_tiles = width.div_ceil(32) as u64;
    let h_tiles = height.div_ceil(32) as u64;
    let d = if depth > 0 { depth } else { 1 } as u64;
    let tiles = w_tiles.saturating_mul(h_tiles).saturating_mul(d);
    if tiles == 0 {
        0x100
    } else {
        let aligned = (tiles.saturating_mul(8).saturating_add(0xFF)) & !0xFF;
        if aligned < 0x100 {
            0x100
        } else {
            aligned
        }
    }
}

pub fn zcull_storage_size_for_desc(d: &OvkTexDesc) -> u64 {
    let w = if d.width > 0 { d.width as u32 } else { 0 };
    let h = if d.height > 0 { d.height as u32 } else { 0 };
    let dp = if d.depth > 0 { d.depth as u32 } else { 1 };
    zcull_storage_size(w, h, dp)
}

pub const fn texture_storage_class() -> i32 {
    0
}

pub const fn texture_raw_storage_class() -> i32 {
    1
}

pub const fn register_fast_clear_color_supported() -> bool {
    true
}

pub const fn register_fast_clear_depth_supported() -> bool {
    true
}

/// Physical memory pool range for `ovk_cpu_ptr_range` resolution (`ovk_vk_core.c:56-74`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PoolCpuRange {
    pub gpu_addr: u64,
    pub size: u64,
    pub storage_cpu: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ResolvedCpuRange {
    PhysicalPool { cpu_addr: u64, avail: usize },
    VirtualMap { cpu_addr: u64, avail: usize },
    DirectGuest { cpu_addr: u64, avail: usize },
}

/// Resolves a guest GPU address into a host CPU address & available byte count:
/// 1) active physical pools, 2) virtual pool mapping fallback, 3) direct guest range (`0x100_0000..0x80_0000_0000`).
pub fn resolve_cpu_ptr_range<F>(
    gpu_addr: u64,
    pools: &[PoolCpuRange],
    vmap_lookup: F,
) -> Option<ResolvedCpuRange>
where
    F: FnOnce(u64) -> Option<(u64, usize)>,
{
    if gpu_addr == 0 {
        return None;
    }
    for p in pools {
        if p.storage_cpu == 0 {
            continue;
        }
        let end = p.gpu_addr.saturating_add(p.size);
        if gpu_addr >= p.gpu_addr && gpu_addr < end {
            let off = gpu_addr - p.gpu_addr;
            return Some(ResolvedCpuRange::PhysicalPool {
                cpu_addr: p.storage_cpu.wrapping_add(off),
                avail: (end - gpu_addr) as usize,
            });
        }
    }
    if let Some((cpu_addr, avail)) = vmap_lookup(gpu_addr) {
        if cpu_addr != 0 {
            return Some(ResolvedCpuRange::VirtualMap { cpu_addr, avail });
        }
    }
    if (0x0100_0000..0x80_0000_0000).contains(&gpu_addr) {
        return Some(ResolvedCpuRange::DirectGuest {
            cpu_addr: gpu_addr,
            avail: 0x10_0000,
        });
    }
    None
}

