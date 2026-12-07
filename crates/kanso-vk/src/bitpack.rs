//! Bitfield packing/unpacking and NVN texture/sampler handle encoding.

/// Packs `width` bits of `val` into `word` starting at `bit`.
pub const fn ovk_pack64(word: u64, bit: u32, width: u32, val: u32) -> u64 {
    if bit >= 64 || width == 0 {
        return word;
    }
    let mask = if width >= 64 { !0u64 } else { (1u64 << width) - 1 };
    (word & !(mask << bit)) | (((val as u64) & mask) << bit)
}

/// Unpacks `width` bits from `word` starting at `bit`.
pub const fn ovk_unpack64(word: u64, bit: u32, width: u32) -> u32 {
    if bit >= 64 || width == 0 {
        return 0;
    }
    let mask = if width >= 64 { !0u64 } else { (1u64 << width) - 1 };
    ((word >> bit) & mask) as u32
}

/// Packs `width` bits of `val` into a 32-bit `word` starting at `bit`.
pub const fn ovk_pack32(word: u32, bit: u32, width: u32, val: u32) -> u32 {
    if bit >= 32 || width == 0 {
        return word;
    }
    let mask = if width >= 32 { !0u32 } else { (1u32 << width) - 1 };
    (word & !(mask << bit)) | ((val & mask) << bit)
}

/// Unpacks `width` bits from a 32-bit `word` starting at `bit`.
pub const fn ovk_unpack32(word: u32, bit: u32, width: u32) -> u32 {
    if bit >= 32 || width == 0 {
        return 0;
    }
    let mask = if width >= 32 { !0u32 } else { (1u32 << width) - 1 };
    (word >> bit) & mask
}

/// Encodes a combined `(tex_id, samp_id)` NVN texture handle:
/// bits `[0..20)` = `tex_id`, bits `[20..32)` = `samp_id`.
pub const fn encode_tex_handle(tex_id: u32, samp_id: u32) -> u64 {
    ((tex_id as u64) & 0xF_FFFF) | (((samp_id as u64) & 0xFFF) << 20)
}

/// Encodes a separate NVN texture handle (`nvnDeviceGetSeparateTextureHandle`).
pub const fn encode_sep_tex_handle(tex_id: u32) -> u64 {
    tex_id as u64
}

/// Encodes a separate NVN sampler handle (`nvnDeviceGetSeparateSamplerHandle`).
pub const fn encode_sep_samp_handle(samp_id: u32) -> u64 {
    samp_id as u64
}

/// Adjusts a raw combined NVN texture handle with command-buffer pool bases into
/// `(adjusted_tex_id as u64) | ((adjusted_samp_id as u64) << 32)`.
pub const fn adjust_tex_handle(tex_pool_base: u32, samp_pool_base: u32, raw: u64) -> u64 {
    let tid = ((raw as u32) & 0xF_FFFF).wrapping_add(tex_pool_base);
    let sid = (((raw >> 20) as u32) & 0xFFF).wrapping_add(samp_pool_base);
    (tid as u64) | ((sid as u64) << 32)
}

/// Decodes an adjusted combined handle back into `(tex_slot, samp_slot)`.
pub const fn decode_tex_handle(adjusted: u64) -> (u32, u32) {
    (adjusted as u32, (adjusted >> 32) as u32)
}

/// Adjusts a separate texture or image handle by `tex_pool_base`.
pub const fn adjust_sep_tex_handle(tex_pool_base: u32, raw: u64) -> u64 {
    (((raw as u32) & 0xF_FFFF).wrapping_add(tex_pool_base)) as u64
}

/// Adjusts a separate sampler handle by `samp_pool_base`.
pub const fn adjust_sep_samp_handle(samp_pool_base: u32, raw: u64) -> u64 {
    (((raw as u32) & 0xF_FFFF).wrapping_add(samp_pool_base)) as u64
}
