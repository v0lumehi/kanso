use kanso_abi::OvkFormatInfo;

// Vulkan VkFormat numeric constants (Vulkan 1.3 core specification).
pub const VK_FORMAT_UNDEFINED: u32 = 0;
pub const VK_FORMAT_R4G4B4A4_UNORM_PACK16: u32 = 2;
pub const VK_FORMAT_R5G6B5_UNORM_PACK16: u32 = 4;
pub const VK_FORMAT_B5G6R5_UNORM_PACK16: u32 = 5;
pub const VK_FORMAT_R5G5B5A1_UNORM_PACK16: u32 = 6;
pub const VK_FORMAT_B5G5R5A1_UNORM_PACK16: u32 = 7;
pub const VK_FORMAT_A1R5G5B5_UNORM_PACK16: u32 = 8;
pub const VK_FORMAT_R8_UNORM: u32 = 9;
pub const VK_FORMAT_R8_SNORM: u32 = 10;
pub const VK_FORMAT_R8_USCALED: u32 = 11;
pub const VK_FORMAT_R8_SSCALED: u32 = 12;
pub const VK_FORMAT_R8_UINT: u32 = 13;
pub const VK_FORMAT_R8_SINT: u32 = 14;
pub const VK_FORMAT_R8G8_UNORM: u32 = 16;
pub const VK_FORMAT_R8G8_SNORM: u32 = 17;
pub const VK_FORMAT_R8G8_USCALED: u32 = 18;
pub const VK_FORMAT_R8G8_SSCALED: u32 = 19;
pub const VK_FORMAT_R8G8_UINT: u32 = 20;
pub const VK_FORMAT_R8G8_SINT: u32 = 21;
pub const VK_FORMAT_R8G8B8_UNORM: u32 = 23;
pub const VK_FORMAT_R8G8B8_SNORM: u32 = 24;
pub const VK_FORMAT_R8G8B8_USCALED: u32 = 25;
pub const VK_FORMAT_R8G8B8_SSCALED: u32 = 26;
pub const VK_FORMAT_R8G8B8_UINT: u32 = 27;
pub const VK_FORMAT_R8G8B8_SINT: u32 = 28;
pub const VK_FORMAT_R8G8B8A8_UNORM: u32 = 37;
pub const VK_FORMAT_R8G8B8A8_SNORM: u32 = 38;
pub const VK_FORMAT_R8G8B8A8_USCALED: u32 = 39;
pub const VK_FORMAT_R8G8B8A8_SSCALED: u32 = 40;
pub const VK_FORMAT_R8G8B8A8_UINT: u32 = 41;
pub const VK_FORMAT_R8G8B8A8_SINT: u32 = 42;
pub const VK_FORMAT_R8G8B8A8_SRGB: u32 = 43;
pub const VK_FORMAT_B8G8R8A8_UNORM: u32 = 44;
pub const VK_FORMAT_B8G8R8A8_SRGB: u32 = 50;
pub const VK_FORMAT_A2B10G10R10_UNORM_PACK32: u32 = 64;
pub const VK_FORMAT_A2B10G10R10_SNORM_PACK32: u32 = 65;
pub const VK_FORMAT_A2B10G10R10_USCALED_PACK32: u32 = 66;
pub const VK_FORMAT_A2B10G10R10_SSCALED_PACK32: u32 = 67;
pub const VK_FORMAT_A2B10G10R10_UINT_PACK32: u32 = 68;
pub const VK_FORMAT_A2B10G10R10_SINT_PACK32: u32 = 69;
pub const VK_FORMAT_R16_UNORM: u32 = 70;
pub const VK_FORMAT_R16_SNORM: u32 = 71;
pub const VK_FORMAT_R16_USCALED: u32 = 72;
pub const VK_FORMAT_R16_SSCALED: u32 = 73;
pub const VK_FORMAT_R16_UINT: u32 = 74;
pub const VK_FORMAT_R16_SINT: u32 = 75;
pub const VK_FORMAT_R16_SFLOAT: u32 = 76;
pub const VK_FORMAT_R16G16_UNORM: u32 = 77;
pub const VK_FORMAT_R16G16_SNORM: u32 = 78;
pub const VK_FORMAT_R16G16_USCALED: u32 = 79;
pub const VK_FORMAT_R16G16_SSCALED: u32 = 80;
pub const VK_FORMAT_R16G16_UINT: u32 = 81;
pub const VK_FORMAT_R16G16_SINT: u32 = 82;
pub const VK_FORMAT_R16G16_SFLOAT: u32 = 83;
pub const VK_FORMAT_R16G16B16_UNORM: u32 = 84;
pub const VK_FORMAT_R16G16B16_SNORM: u32 = 85;
pub const VK_FORMAT_R16G16B16_USCALED: u32 = 86;
pub const VK_FORMAT_R16G16B16_SSCALED: u32 = 87;
pub const VK_FORMAT_R16G16B16_UINT: u32 = 88;
pub const VK_FORMAT_R16G16B16_SINT: u32 = 89;
pub const VK_FORMAT_R16G16B16_SFLOAT: u32 = 90;
pub const VK_FORMAT_R16G16B16A16_UNORM: u32 = 91;
pub const VK_FORMAT_R16G16B16A16_SNORM: u32 = 92;
pub const VK_FORMAT_R16G16B16A16_USCALED: u32 = 93;
pub const VK_FORMAT_R16G16B16A16_SSCALED: u32 = 94;
pub const VK_FORMAT_R16G16B16A16_UINT: u32 = 95;
pub const VK_FORMAT_R16G16B16A16_SINT: u32 = 96;
pub const VK_FORMAT_R16G16B16A16_SFLOAT: u32 = 97;
pub const VK_FORMAT_R32_UINT: u32 = 98;
pub const VK_FORMAT_R32_SINT: u32 = 99;
pub const VK_FORMAT_R32_SFLOAT: u32 = 100;
pub const VK_FORMAT_R32G32_UINT: u32 = 101;
pub const VK_FORMAT_R32G32_SINT: u32 = 102;
pub const VK_FORMAT_R32G32_SFLOAT: u32 = 103;
pub const VK_FORMAT_R32G32B32_UINT: u32 = 104;
pub const VK_FORMAT_R32G32B32_SINT: u32 = 105;
pub const VK_FORMAT_R32G32B32_SFLOAT: u32 = 106;
pub const VK_FORMAT_R32G32B32A32_UINT: u32 = 107;
pub const VK_FORMAT_R32G32B32A32_SINT: u32 = 108;
pub const VK_FORMAT_R32G32B32A32_SFLOAT: u32 = 109;
pub const VK_FORMAT_B10G11R11_UFLOAT_PACK32: u32 = 122;
pub const VK_FORMAT_E5B9G9R9_UFLOAT_PACK32: u32 = 123;
pub const VK_FORMAT_D16_UNORM: u32 = 124;
pub const VK_FORMAT_D32_SFLOAT: u32 = 126;
pub const VK_FORMAT_S8_UINT: u32 = 127;
pub const VK_FORMAT_D32_SFLOAT_S8_UINT: u32 = 130;
pub const VK_FORMAT_BC1_RGBA_UNORM_BLOCK: u32 = 133;
pub const VK_FORMAT_BC1_RGBA_SRGB_BLOCK: u32 = 134;
pub const VK_FORMAT_BC2_UNORM_BLOCK: u32 = 135;
pub const VK_FORMAT_BC2_SRGB_BLOCK: u32 = 136;
pub const VK_FORMAT_BC3_UNORM_BLOCK: u32 = 137;
pub const VK_FORMAT_BC3_SRGB_BLOCK: u32 = 138;
pub const VK_FORMAT_BC4_UNORM_BLOCK: u32 = 139;
pub const VK_FORMAT_BC4_SNORM_BLOCK: u32 = 140;
pub const VK_FORMAT_BC5_UNORM_BLOCK: u32 = 141;
pub const VK_FORMAT_BC5_SNORM_BLOCK: u32 = 142;
pub const VK_FORMAT_BC6H_UFLOAT_BLOCK: u32 = 143;
pub const VK_FORMAT_BC6H_SFLOAT_BLOCK: u32 = 144;
pub const VK_FORMAT_BC7_UNORM_BLOCK: u32 = 145;
pub const VK_FORMAT_BC7_SRGB_BLOCK: u32 = 146;
pub const VK_FORMAT_ASTC_4X4_UNORM_BLOCK: u32 = 157;

// Vulkan VkComponentSwizzle constants.
pub const VK_COMPONENT_SWIZZLE_IDENTITY: u32 = 0;
pub const VK_COMPONENT_SWIZZLE_ZERO: u32 = 1;
pub const VK_COMPONENT_SWIZZLE_ONE: u32 = 2;
pub const VK_COMPONENT_SWIZZLE_R: u32 = 3;
pub const VK_COMPONENT_SWIZZLE_G: u32 = 4;
pub const VK_COMPONENT_SWIZZLE_B: u32 = 5;
pub const VK_COMPONENT_SWIZZLE_A: u32 = 6;

const ASTC_WH: [(u8, u8); 14] = [
    (4, 4),
    (5, 4),
    (5, 5),
    (6, 5),
    (6, 6),
    (8, 5),
    (8, 6),
    (8, 8),
    (10, 5),
    (10, 6),
    (10, 8),
    (10, 10),
    (12, 10),
    (12, 12),
];

/// Table of `NVNformat` `0x01..=0x30` (1..=4 components, 12 sub-formats per component count)
/// mapping to `(vk_fmt, bytes_per_block)`.
const CORE_1_TO_4: [(u32, u8); 48] = [
    // 0x01..=0x0C: R
    (VK_FORMAT_R8_UNORM, 1),
    (VK_FORMAT_R8_SNORM, 1),
    (VK_FORMAT_R8_UINT, 1),
    (VK_FORMAT_R8_SINT, 1),
    (VK_FORMAT_R16_SFLOAT, 2),
    (VK_FORMAT_R16_UNORM, 2),
    (VK_FORMAT_R16_SNORM, 2),
    (VK_FORMAT_R16_UINT, 2),
    (VK_FORMAT_R16_SINT, 2),
    (VK_FORMAT_R32_SFLOAT, 4),
    (VK_FORMAT_R32_UINT, 4),
    (VK_FORMAT_R32_SINT, 4),
    // 0x0D..=0x18: RG
    (VK_FORMAT_R8G8_UNORM, 2),
    (VK_FORMAT_R8G8_SNORM, 2),
    (VK_FORMAT_R8G8_UINT, 2),
    (VK_FORMAT_R8G8_SINT, 2),
    (VK_FORMAT_R16G16_SFLOAT, 4),
    (VK_FORMAT_R16G16_UNORM, 4),
    (VK_FORMAT_R16G16_SNORM, 4),
    (VK_FORMAT_R16G16_UINT, 4),
    (VK_FORMAT_R16G16_SINT, 4),
    (VK_FORMAT_R32G32_SFLOAT, 8),
    (VK_FORMAT_R32G32_UINT, 8),
    (VK_FORMAT_R32G32_SINT, 8),
    // 0x19..=0x24: RGB
    (VK_FORMAT_R8G8B8_UNORM, 3),
    (VK_FORMAT_R8G8B8_SNORM, 3),
    (VK_FORMAT_R8G8B8_UINT, 3),
    (VK_FORMAT_R8G8B8_SINT, 3),
    (VK_FORMAT_R16G16B16_SFLOAT, 6),
    (VK_FORMAT_R16G16B16_UNORM, 6),
    (VK_FORMAT_R16G16B16_SNORM, 6),
    (VK_FORMAT_R16G16B16_UINT, 6),
    (VK_FORMAT_R16G16B16_SINT, 6),
    (VK_FORMAT_R32G32B32_SFLOAT, 12),
    (VK_FORMAT_R32G32B32_UINT, 12),
    (VK_FORMAT_R32G32B32_SINT, 12),
    // 0x25..=0x30: RGBA
    (VK_FORMAT_R8G8B8A8_UNORM, 4),
    (VK_FORMAT_R8G8B8A8_SNORM, 4),
    (VK_FORMAT_R8G8B8A8_UINT, 4),
    (VK_FORMAT_R8G8B8A8_SINT, 4),
    (VK_FORMAT_R16G16B16A16_SFLOAT, 8),
    (VK_FORMAT_R16G16B16A16_UNORM, 8),
    (VK_FORMAT_R16G16B16A16_SNORM, 8),
    (VK_FORMAT_R16G16B16A16_UINT, 8),
    (VK_FORMAT_R16G16B16A16_SINT, 8),
    (VK_FORMAT_R32G32B32A32_SFLOAT, 16),
    (VK_FORMAT_R32G32B32A32_UINT, 16),
    (VK_FORMAT_R32G32B32A32_SINT, 16),
];

/// Scaled UI2F/I2F formats `0x51..=0x68` (paired unsigned/signed scaled per component/width).
const SCALED_51_TO_68: [(u32, u8); 24] = [
    (VK_FORMAT_R8_USCALED, 1),
    (VK_FORMAT_R8_SSCALED, 1),
    (VK_FORMAT_R16_USCALED, 2),
    (VK_FORMAT_R16_SSCALED, 2),
    (VK_FORMAT_R32_UINT, 4),
    (VK_FORMAT_R32_SINT, 4),
    (VK_FORMAT_R8G8_USCALED, 2),
    (VK_FORMAT_R8G8_SSCALED, 2),
    (VK_FORMAT_R16G16_USCALED, 4),
    (VK_FORMAT_R16G16_SSCALED, 4),
    (VK_FORMAT_R32G32_UINT, 8),
    (VK_FORMAT_R32G32_SINT, 8),
    (VK_FORMAT_R8G8B8_USCALED, 3),
    (VK_FORMAT_R8G8B8_SSCALED, 3),
    (VK_FORMAT_R16G16B16_USCALED, 6),
    (VK_FORMAT_R16G16B16_SSCALED, 6),
    (VK_FORMAT_R32G32B32_UINT, 12),
    (VK_FORMAT_R32G32B32_SINT, 12),
    (VK_FORMAT_R8G8B8A8_USCALED, 4),
    (VK_FORMAT_R8G8B8A8_SSCALED, 4),
    (VK_FORMAT_R16G16B16A16_USCALED, 8),
    (VK_FORMAT_R16G16B16A16_SSCALED, 8),
    (VK_FORMAT_R32G32B32A32_UINT, 16),
    (VK_FORMAT_R32G32B32A32_SINT, 16),
];

const fn plain(vk_fmt: u32, bytes_per_block: u8) -> OvkFormatInfo {
    OvkFormatInfo {
        vk_fmt,
        bytes_per_block,
        block_w: 1,
        block_h: 1,
        is_depth: false,
        is_stencil: false,
        is_compressed: false,
        valid: true,
    }
}

const fn block(vk_fmt: u32, bytes_per_block: u8, block_w: u8, block_h: u8) -> OvkFormatInfo {
    OvkFormatInfo {
        vk_fmt,
        bytes_per_block,
        block_w,
        block_h,
        is_depth: false,
        is_stencil: false,
        is_compressed: true,
        valid: true,
    }
}

/// Maps a Switch 1 `NVNformat` value to its Vulkan format ID and Tegra X1 storage geometry.
///
/// Unknown formats return `valid = false` with safe non-zero fallback block dimensions
/// (`vk_fmt = VK_FORMAT_R8G8B8A8_UNORM`, `bytes_per_block = 4`, `block_w = 1`, `block_h = 1`)
/// matching `ovk_nvn_format_info` so layout math cannot divide by zero.
pub fn nvn_format_info(nvn_fmt: i32) -> OvkFormatInfo {
    match nvn_fmt {
        0x01..=0x30 => {
            if let Some(&(vk_fmt, bpb)) = CORE_1_TO_4.get((nvn_fmt - 1) as usize) {
                return plain(vk_fmt, bpb);
            }
        }
        0x31 => {
            return OvkFormatInfo {
                is_stencil: true,
                ..plain(VK_FORMAT_S8_UINT, 1)
            };
        }
        0x32 => {
            return OvkFormatInfo {
                is_depth: true,
                ..plain(VK_FORMAT_D16_UNORM, 2)
            };
        }
        0x33 | 0x34 => {
            return OvkFormatInfo {
                is_depth: true,
                ..plain(VK_FORMAT_D32_SFLOAT, 4)
            };
        }
        0x35 => {
            // Switch 1 D24S8 is 4 bytes/texel in NVN storage, widened to D32_SFLOAT_S8_UINT on Vulkan.
            return OvkFormatInfo {
                is_depth: true,
                is_stencil: true,
                ..plain(VK_FORMAT_D32_SFLOAT_S8_UINT, 4)
            };
        }
        0x36 => {
            return OvkFormatInfo {
                is_depth: true,
                is_stencil: true,
                ..plain(VK_FORMAT_D32_SFLOAT_S8_UINT, 8)
            };
        }
        0x37 | 0x38 => return plain(VK_FORMAT_R8G8B8A8_SRGB, 4),
        0x39 => return plain(VK_FORMAT_R4G4B4A4_UNORM_PACK16, 2),
        0x3A | 0x3B => return plain(VK_FORMAT_R5G5B5A1_UNORM_PACK16, 2),
        0x3C => return plain(VK_FORMAT_B5G6R5_UNORM_PACK16, 2),
        0x3D => return plain(VK_FORMAT_A2B10G10R10_UNORM_PACK32, 4),
        0x3E => return plain(VK_FORMAT_A2B10G10R10_UINT_PACK32, 4),
        0x3F => return plain(VK_FORMAT_B10G11R11_UFLOAT_PACK32, 4),
        0x40 => return plain(VK_FORMAT_E5B9G9R9_UFLOAT_PACK32, 4),
        0x41 | 0x42 => return block(VK_FORMAT_BC1_RGBA_UNORM_BLOCK, 8, 4, 4),
        0x43 => return block(VK_FORMAT_BC2_UNORM_BLOCK, 16, 4, 4),
        0x44 => return block(VK_FORMAT_BC3_UNORM_BLOCK, 16, 4, 4),
        0x45 | 0x46 => return block(VK_FORMAT_BC1_RGBA_SRGB_BLOCK, 8, 4, 4),
        0x47 => return block(VK_FORMAT_BC2_SRGB_BLOCK, 16, 4, 4),
        0x48 => return block(VK_FORMAT_BC3_SRGB_BLOCK, 16, 4, 4),
        0x49 => return block(VK_FORMAT_BC4_UNORM_BLOCK, 8, 4, 4),
        0x4A => return block(VK_FORMAT_BC4_SNORM_BLOCK, 8, 4, 4),
        0x4B => return block(VK_FORMAT_BC5_UNORM_BLOCK, 16, 4, 4),
        0x4C => return block(VK_FORMAT_BC5_SNORM_BLOCK, 16, 4, 4),
        0x4D => return block(VK_FORMAT_BC7_UNORM_BLOCK, 16, 4, 4),
        0x4E => return block(VK_FORMAT_BC7_SRGB_BLOCK, 16, 4, 4),
        0x4F => return block(VK_FORMAT_BC6H_SFLOAT_BLOCK, 16, 4, 4),
        0x50 => return block(VK_FORMAT_BC6H_UFLOAT_BLOCK, 16, 4, 4),
        0x51..=0x68 => {
            if let Some(&(vk_fmt, bpb)) = SCALED_51_TO_68.get((nvn_fmt - 0x51) as usize) {
                return plain(vk_fmt, bpb);
            }
        }
        0x69 => return plain(VK_FORMAT_A2B10G10R10_SNORM_PACK32, 4),
        0x6A => return plain(VK_FORMAT_A2B10G10R10_USCALED_PACK32, 4),
        0x6B => return plain(VK_FORMAT_A2B10G10R10_SSCALED_PACK32, 4),
        0x6C => return plain(VK_FORMAT_A2B10G10R10_SINT_PACK32, 4),
        // 0x6D..=0x78: RGBX mirrors RGBA storage starting at 0x25.
        0x6D..=0x78 => {
            let rgba_idx = (nvn_fmt - 0x6D + 0x24) as usize;
            if let Some(&(vk_fmt, bpb)) = CORE_1_TO_4.get(rgba_idx) {
                return plain(vk_fmt, bpb);
            }
        }
        0x79..=0x94 => {
            let rel = (nvn_fmt - 0x79) as usize;
            let idx = rel % 14;
            let is_srgb = rel >= 14;
            if let Some(&(bw, bh)) = ASTC_WH.get(idx) {
                let vk_fmt = VK_FORMAT_ASTC_4X4_UNORM_BLOCK + (idx as u32) * 2 + u32::from(is_srgb);
                return block(vk_fmt, 16, bw, bh);
            }
        }
        0x95 => return plain(VK_FORMAT_R5G6B5_UNORM_PACK16, 2),
        0x96..=0x98 => return plain(VK_FORMAT_A1R5G5B5_UNORM_PACK16, 2),
        0x99 | 0x9A => return plain(VK_FORMAT_B8G8R8A8_UNORM, 4),
        0x9B | 0x9C => return plain(VK_FORMAT_B8G8R8A8_SRGB, 4),
        _ => {}
    }
    OvkFormatInfo {
        vk_fmt: VK_FORMAT_R8G8B8A8_UNORM,
        bytes_per_block: 4,
        block_w: 1,
        block_h: 1,
        is_depth: false,
        is_stencil: false,
        is_compressed: false,
        valid: false,
    }
}

/// Returns the Vulkan `VkFormat` numeric ID for `nvn_fmt`, or `0` (`VK_FORMAT_UNDEFINED`) if unknown.
pub fn vk_fmt_from_nvn(nvn_fmt: u32) -> u32 {
    let Ok(id) = i32::try_from(nvn_fmt) else {
        return VK_FORMAT_UNDEFINED;
    };
    let info = nvn_format_info(id);
    if info.valid {
        info.vk_fmt
    } else {
        VK_FORMAT_UNDEFINED
    }
}

/// Maps an NVN vertex attribute format to its Vulkan `VkFormat` numeric ID.
pub fn nvn_to_vk_vertex_format(nvn_fmt: u32) -> u32 {
    match nvn_fmt {
        0x3D => VK_FORMAT_A2B10G10R10_UNORM_PACK32,
        0x3F => VK_FORMAT_B10G11R11_UFLOAT_PACK32,
        0x69 => VK_FORMAT_A2B10G10R10_SNORM_PACK32,
        0x9A => VK_FORMAT_B8G8R8A8_UNORM,
        0x01..=0x30 => CORE_1_TO_4
            .get((nvn_fmt - 1) as usize)
            .map_or(VK_FORMAT_UNDEFINED, |&(vk, _)| vk),
        _ => VK_FORMAT_UNDEFINED,
    }
}

/// Maps an NVN texture component swizzle enum (`0..=5`) to `VkComponentSwizzle`.
pub fn nvn_swizzle_to_vk(s: u8) -> u32 {
    match s {
        0 => VK_COMPONENT_SWIZZLE_ZERO,
        1 => VK_COMPONENT_SWIZZLE_ONE,
        2 => VK_COMPONENT_SWIZZLE_R,
        3 => VK_COMPONENT_SWIZZLE_G,
        4 => VK_COMPONENT_SWIZZLE_B,
        5 => VK_COMPONENT_SWIZZLE_A,
        _ => VK_COMPONENT_SWIZZLE_IDENTITY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_color_and_bgra_formats() {
        let rgba8 = nvn_format_info(0x25);
        assert!(rgba8.valid);
        assert_eq!(rgba8.vk_fmt, 37);
        assert_eq!((rgba8.bytes_per_block, rgba8.block_w, rgba8.block_h), (4, 1, 1));
        assert!(!rgba8.is_depth && !rgba8.is_stencil && !rgba8.is_compressed);

        let rgba8_srgb = nvn_format_info(0x37);
        assert!(rgba8_srgb.valid);
        assert_eq!(rgba8_srgb.vk_fmt, 43);
        assert_eq!(rgba8_srgb.bytes_per_block, 4);

        let bgra8 = nvn_format_info(0x9A);
        assert!(bgra8.valid);
        assert_eq!(bgra8.vk_fmt, 44);
        assert_eq!(nvn_format_info(0x99).vk_fmt, 44);
        assert_eq!(nvn_format_info(0x9B).vk_fmt, 50);
        assert_eq!(nvn_format_info(0x9C).vk_fmt, 50);

        assert_eq!(vk_fmt_from_nvn(0x25), 37);
        assert_eq!(vk_fmt_from_nvn(0x37), 43);
        assert_eq!(vk_fmt_from_nvn(0x9A), 44);
    }

    #[test]
    fn packed_formats_match_vulkan() {
        assert_eq!(nvn_format_info(0x39).vk_fmt, 2);
        assert_eq!(nvn_format_info(0x3D).vk_fmt, 64);
        assert_eq!(nvn_format_info(0x3E).vk_fmt, 68);
        assert_eq!(nvn_format_info(0x3F).vk_fmt, 122);
        assert_eq!(nvn_format_info(0x40).vk_fmt, 123);
        assert_eq!(nvn_format_info(0x95).vk_fmt, 4);
        assert_eq!(nvn_format_info(0x97).vk_fmt, 8);
        assert_eq!(nvn_format_info(0x98).vk_fmt, 8);
    }

    #[test]
    fn bc_compressed_formats() {
        let expected = [
            (0x41, 133, 8),
            (0x42, 133, 8),
            (0x43, 135, 16),
            (0x44, 137, 16),
            (0x45, 134, 8),
            (0x46, 134, 8),
            (0x47, 136, 16),
            (0x48, 138, 16),
            (0x49, 139, 8),
            (0x4A, 140, 8),
            (0x4B, 141, 16),
            (0x4C, 142, 16),
            (0x4D, 145, 16),
            (0x4E, 146, 16),
            (0x4F, 144, 16),
            (0x50, 143, 16),
        ];
        for (nvn, vk, bpb) in expected {
            let fi = nvn_format_info(nvn);
            assert!(fi.valid, "format {nvn:#x}");
            assert!(fi.is_compressed);
            assert_eq!((fi.vk_fmt, fi.bytes_per_block, fi.block_w, fi.block_h), (vk, bpb, 4, 4));
        }
    }

    #[test]
    fn astc_ldr_and_srgb_formats() {
        for i in 0..14i32 {
            let ldr = nvn_format_info(0x79 + i);
            let srgb = nvn_format_info(0x87 + i);
            let (ew, eh) = ASTC_WH[i as usize];
            assert!(ldr.valid && ldr.is_compressed);
            assert!(srgb.valid && srgb.is_compressed);
            assert_eq!((ldr.bytes_per_block, ldr.block_w, ldr.block_h), (16, ew, eh));
            assert_eq!((srgb.bytes_per_block, srgb.block_w, srgb.block_h), (16, ew, eh));
            assert_eq!(ldr.vk_fmt, 157 + (i as u32) * 2);
            assert_eq!(srgb.vk_fmt, 158 + (i as u32) * 2);
        }
        assert_eq!(nvn_format_info(0x94).vk_fmt, 184);
        assert_eq!((nvn_format_info(0x94).block_w, nvn_format_info(0x94).block_h), (12, 12));
    }

    #[test]
    fn depth_and_stencil_formats() {
        let s8 = nvn_format_info(0x31);
        assert_eq!((s8.vk_fmt, s8.bytes_per_block, s8.is_depth, s8.is_stencil), (127, 1, false, true));

        let d16 = nvn_format_info(0x32);
        assert_eq!((d16.vk_fmt, d16.bytes_per_block, d16.is_depth, d16.is_stencil), (124, 2, true, false));

        for fmt in [0x33, 0x34] {
            let d = nvn_format_info(fmt);
            assert_eq!((d.vk_fmt, d.bytes_per_block, d.is_depth, d.is_stencil), (126, 4, true, false));
        }

        let d24s8 = nvn_format_info(0x35);
        assert_eq!((d24s8.vk_fmt, d24s8.bytes_per_block, d24s8.is_depth, d24s8.is_stencil), (130, 4, true, true));

        let d32s8 = nvn_format_info(0x36);
        assert_eq!((d32s8.vk_fmt, d32s8.bytes_per_block, d32s8.is_depth, d32s8.is_stencil), (130, 8, true, true));
    }

    #[test]
    fn unknown_and_negative_formats_are_safe() {
        for bad in [-1, 0, 0x9D, 0x4000, i32::MIN, i32::MAX] {
            let fi = nvn_format_info(bad);
            assert!(!fi.valid);
            assert_eq!((fi.bytes_per_block, fi.block_w, fi.block_h), (4, 1, 1));
        }
        assert_eq!(vk_fmt_from_nvn(0), 0);
        assert_eq!(vk_fmt_from_nvn(u32::MAX), 0);
    }
}
