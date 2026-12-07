#![no_std]

use core::ffi::{c_char, c_void, CStr};

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OvkFormatInfo {
    pub vk_fmt: u32,
    pub bytes_per_block: u8,
    pub block_w: u8,
    pub block_h: u8,
    pub is_depth: bool,
    pub is_stencil: bool,
    pub is_compressed: bool,
    pub valid: bool,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OvkTexLayout {
    pub size: usize,
    pub layer_size: usize,
    pub align: u32,
    pub layers: u32,
    pub tile_h: u32,
    pub tile_d: u32,
    pub linear: bool,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OvkLevelGeom {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub row_bytes: u32,
    pub rows: u32,
    pub slices: u32,
    pub laid_out_row_bytes: u32,
    pub gobs_x: u32,
    pub tile_h: u32,
    pub tile_d: u32,
    pub base_offset: usize,
    pub linear_bytes: usize,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OvkTexDesc {
    pub target: i32,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    pub levels: i32,
    pub format: i32,
    pub samples: i32,
    pub flags: i32,
    pub stride: u32,
    pub has_packaged_layout: u8,
    pub packaged_block: u8,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OvkSparseTileLayout {
    pub num_tile_levels: i32,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
}

const _: () = assert!(core::mem::size_of::<OvkSparseTileLayout>() == 16);

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct NvnMappingRequest {
    pub phys_pool: *mut c_void,
    pub phys_off: i64,
    pub virt_off: i64,
    pub size: usize,
    pub storage_class: i32,
    pub _pad: i32,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(core::mem::size_of::<NvnMappingRequest>() == 40);

#[repr(C)]
#[derive(Copy, Clone)]
pub struct OvkProcEntry {
    pub name: *const c_char,
    pub fn_ptr: *mut c_void,
}

unsafe impl Sync for OvkProcEntry {}

#[repr(u8)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GraphicsApi {
    #[default]
    Unknown = 0,
    Nvn = 1,
    Vulkan = 2,
    Switch2Native = 3,
    /// OpenGL (ES) through the SDK's EGL and GL driver. Kanso has no OpenGL layer yet.
    OpenGl = 4,
}

#[repr(u8)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum EngineFamily {
    #[default]
    Unknown = 0,
    UnrealEngine4 = 1,
    Hagi = 2,
    Unity = 3,
    Supergiant = 4,
    GameFreak = 5,
    Monogame = 6,
    Switch2Native = 7,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeProfile {
    pub graphics_api: GraphicsApi,
    pub engine_family: EngineFamily,
    pub pin_default_core0: bool,
    pub vk_unaligned_stride_fix: bool,
    pub shrink_heap_for_phys_mb: u32,
    pub stock_fps: u16,
}

impl GraphicsApi {
    /// Every API, in discriminant order.
    pub const ALL: [GraphicsApi; 5] = [
        GraphicsApi::Unknown,
        GraphicsApi::Nvn,
        GraphicsApi::Vulkan,
        GraphicsApi::Switch2Native,
        GraphicsApi::OpenGl,
    ];

    /// The API of a raw discriminant (a value that crossed the C boundary); an unknown one is `Unknown`.
    pub const fn from_u8(v: u8) -> Self {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i] as u8 == v {
                return Self::ALL[i];
            }
            i += 1;
        }
        GraphicsApi::Unknown
    }
}

impl EngineFamily {
    /// Every family, in discriminant order.
    pub const ALL: [EngineFamily; 8] = [
        EngineFamily::Unknown,
        EngineFamily::UnrealEngine4,
        EngineFamily::Hagi,
        EngineFamily::Unity,
        EngineFamily::Supergiant,
        EngineFamily::GameFreak,
        EngineFamily::Monogame,
        EngineFamily::Switch2Native,
    ];

    /// The family of a raw discriminant (a value that crossed the C boundary); an unknown one is `Unknown`.
    pub const fn from_u8(v: u8) -> Self {
        let mut i = 0;
        while i < Self::ALL.len() {
            if Self::ALL[i] as u8 == v {
                return Self::ALL[i];
            }
            i += 1;
        }
        EngineFamily::Unknown
    }
}

/// The family's name as a C string. [`family_name`] is the same text without the NUL.
pub const fn family_cname(f: EngineFamily) -> &'static CStr {
    match f {
        EngineFamily::Unknown => c"unknown",
        EngineFamily::UnrealEngine4 => c"ue4",
        EngineFamily::Hagi => c"hagi",
        EngineFamily::Unity => c"unity",
        EngineFamily::Supergiant => c"supergiant",
        EngineFamily::GameFreak => c"gamefreak",
        EngineFamily::Monogame => c"monogame",
        EngineFamily::Switch2Native => c"switch2_native",
    }
}

pub const fn family_name(f: EngineFamily) -> &'static str {
    cstr_text(family_cname(f))
}

/// The API's name as a C string. [`api_name`] is the same text without the NUL.
pub const fn api_cname(a: GraphicsApi) -> &'static CStr {
    match a {
        GraphicsApi::Unknown => c"unknown",
        GraphicsApi::Nvn => c"nvn",
        GraphicsApi::Vulkan => c"vulkan",
        GraphicsApi::Switch2Native => c"switch2_native",
        GraphicsApi::OpenGl => c"opengl",
    }
}

pub const fn api_name(a: GraphicsApi) -> &'static str {
    cstr_text(api_cname(a))
}

/// The text of one of the ASCII name literals above.
const fn cstr_text(c: &'static CStr) -> &'static str {
    match core::str::from_utf8(c.to_bytes()) {
        Ok(s) => s,
        Err(_) => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_discriminants_round_trip_and_unknown_ones_fall_back() {
        for f in EngineFamily::ALL {
            assert_eq!(EngineFamily::from_u8(f as u8), f);
            assert_eq!(family_cname(f).to_str(), Ok(family_name(f)));
        }
        for a in GraphicsApi::ALL {
            assert_eq!(GraphicsApi::from_u8(a as u8), a);
            assert_eq!(api_cname(a).to_str(), Ok(api_name(a)));
        }
        assert_eq!(EngineFamily::from_u8(200), EngineFamily::Unknown);
        assert_eq!(GraphicsApi::from_u8(200), GraphicsApi::Unknown);
        assert_eq!(family_name(EngineFamily::UnrealEngine4), "ue4");
        assert_eq!(api_name(GraphicsApi::Switch2Native), "switch2_native");
    }
}
