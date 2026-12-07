//! FIPS-197 AES-128 (scalar + AArch64 NEON crypto), AES-CTR, AES-ECB, and Nintendo AES-XTS.

use core::sync::atomic::{compiler_fence, Ordering};

/// Overwrites `buf` with zeroes using volatile stores and a compiler fence.
pub fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned mutable reference to a single byte in `buf`.
        unsafe {
            core::ptr::write_volatile(b as *mut u8, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

#[rustfmt::skip]
const AES_SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

#[rustfmt::skip]
const AES_INV_SBOX: [u8; 256] = [
    0x52,0x09,0x6a,0xd5,0x30,0x36,0xa5,0x38,0xbf,0x40,0xa3,0x9e,0x81,0xf3,0xd7,0xfb,
    0x7c,0xe3,0x39,0x82,0x9b,0x2f,0xff,0x87,0x34,0x8e,0x43,0x44,0xc4,0xde,0xe9,0xcb,
    0x54,0x7b,0x94,0x32,0xa6,0xc2,0x23,0x3d,0xee,0x4c,0x95,0x0b,0x42,0xfa,0xc3,0x4e,
    0x08,0x2e,0xa1,0x66,0x28,0xd9,0x24,0xb2,0x76,0x5b,0xa2,0x49,0x6d,0x8b,0xd1,0x25,
    0x72,0xf8,0xf6,0x64,0x86,0x68,0x98,0x16,0xd4,0xa4,0x5c,0xcc,0x5d,0x65,0xb6,0x92,
    0x6c,0x70,0x48,0x50,0xfd,0xed,0xb9,0xda,0x5e,0x15,0x46,0x57,0xa7,0x8d,0x9d,0x84,
    0x90,0xd8,0xab,0x00,0x8c,0xbc,0xd3,0x0a,0xf7,0xe4,0x58,0x05,0xb8,0xb3,0x45,0x06,
    0xd0,0x2c,0x1e,0x8f,0xca,0x3f,0x0f,0x02,0xc1,0xaf,0xbd,0x03,0x01,0x13,0x8a,0x6b,
    0x3a,0x91,0x11,0x41,0x4f,0x67,0xdc,0xea,0x97,0xf2,0xcf,0xce,0xf0,0xb4,0xe6,0x73,
    0x96,0xac,0x74,0x22,0xe7,0xad,0x35,0x85,0xe2,0xf9,0x37,0xe8,0x1c,0x75,0xdf,0x6e,
    0x47,0xf1,0x1a,0x71,0x1d,0x29,0xc5,0x89,0x6f,0xb7,0x62,0x0e,0xaa,0x18,0xbe,0x1b,
    0xfc,0x56,0x3e,0x4b,0xc6,0xd2,0x79,0x20,0x9a,0xdb,0xc0,0xfe,0x78,0xcd,0x5a,0xf4,
    0x1f,0xdd,0xa8,0x33,0x88,0x07,0xc7,0x31,0xb1,0x12,0x10,0x59,0x27,0x80,0xec,0x5f,
    0x60,0x51,0x7f,0xa9,0x19,0xb5,0x4a,0x0d,0x2d,0xe5,0x7a,0x9f,0x93,0xc9,0x9c,0xef,
    0xa0,0xe0,0x3b,0x4d,0xae,0x2a,0xf5,0xb0,0xc8,0xeb,0xbb,0x3c,0x83,0x53,0x99,0x61,
    0x17,0x2b,0x04,0x7e,0xba,0x77,0xd6,0x26,0xe1,0x69,0x14,0x63,0x55,0x21,0x0c,0x7d,
];

#[inline]
const fn xtime(x: u8) -> u8 {
    (x << 1) ^ if (x & 0x80) != 0 { 0x1b } else { 0x00 }
}

#[inline]
fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

#[inline]
fn add_round_key(s: &mut [u8; 16], rk: &[u8; 16]) {
    for i in 0..16 {
        s[i] ^= rk[i];
    }
}

/// Expanded AES-128 round key schedule (zeroized on drop).
#[derive(Clone)]
pub struct Aes128Ctx {
    rk: [[u8; 16]; 11],
}

impl Drop for Aes128Ctx {
    fn drop(&mut self) {
        for round in self.rk.iter_mut() {
            zeroize_bytes(round);
        }
    }
}

impl Aes128Ctx {
    /// Expands a 16-byte AES-128 key into 11 round keys.
    pub fn new(key: &[u8; 16]) -> Self {
        let mut rk = [[0u8; 16]; 11];
        rk[0] = *key;
        let mut rcon = 1u8;
        for r in 1..=10 {
            let prev = rk[r - 1];
            let mut cur = [0u8; 16];
            let t = [
                AES_SBOX[prev[13] as usize] ^ rcon,
                AES_SBOX[prev[14] as usize],
                AES_SBOX[prev[15] as usize],
                AES_SBOX[prev[12] as usize],
            ];
            rcon = xtime(rcon);
            for i in 0..4 {
                cur[i] = prev[i] ^ t[i];
            }
            for i in 4..16 {
                cur[i] = prev[i] ^ cur[i - 4];
            }
            rk[r] = cur;
        }
        Self { rk }
    }

    /// Encrypts a single 16-byte block in place using the scalar FIPS-197 path.
    pub fn encrypt_block_scalar(&self, b: &mut [u8; 16]) {
        add_round_key(b, &self.rk[0]);
        for (r, rk_round) in self.rk.iter().enumerate().skip(1) {
            for byte in b.iter_mut() {
                *byte = AES_SBOX[*byte as usize];
            }
            let t = b[1];
            b[1] = b[5];
            b[5] = b[9];
            b[9] = b[13];
            b[13] = t;

            b.swap(2, 10);
            b.swap(6, 14);

            let t = b[15];
            b[15] = b[11];
            b[11] = b[7];
            b[7] = b[3];
            b[3] = t;

            if r < 10 {
                for c in 0..4 {
                    let i = c * 4;
                    let (a0, a1, a2, a3) = (b[i], b[i + 1], b[i + 2], b[i + 3]);
                    let al = a0 ^ a1 ^ a2 ^ a3;
                    b[i] ^= al ^ xtime(a0 ^ a1);
                    b[i + 1] ^= al ^ xtime(a1 ^ a2);
                    b[i + 2] ^= al ^ xtime(a2 ^ a3);
                    b[i + 3] ^= al ^ xtime(a3 ^ a0);
                }
            }
            add_round_key(b, rk_round);
        }
    }

    /// Encrypts a single 16-byte block in place (uses AArch64 NEON AES when enabled).
    pub fn encrypt_block(&self, b: &mut [u8; 16]) {
        #[cfg(all(target_arch = "aarch64", target_feature = "aes"))]
        {
            // SAFETY: Compile-time cfg guarantees AArch64 + AES crypto extensions.
            unsafe {
                encrypt_block_neon(&self.rk, b);
            }
        }
        #[cfg(not(all(target_arch = "aarch64", target_feature = "aes")))]
        {
            self.encrypt_block_scalar(b);
        }
    }

    /// Decrypts a single 16-byte block in place.
    pub fn decrypt_block(&self, b: &mut [u8; 16]) {
        add_round_key(b, &self.rk[10]);
        for r in (0..=9).rev() {
            let t = b[13];
            b[13] = b[9];
            b[9] = b[5];
            b[5] = b[1];
            b[1] = t;

            b.swap(2, 10);
            b.swap(6, 14);

            let t = b[3];
            b[3] = b[7];
            b[7] = b[11];
            b[11] = b[15];
            b[15] = t;

            for byte in b.iter_mut() {
                *byte = AES_INV_SBOX[*byte as usize];
            }
            add_round_key(b, &self.rk[r]);
            if r > 0 {
                for c in 0..4 {
                    let i = c * 4;
                    let (a0, a1, a2, a3) = (b[i], b[i + 1], b[i + 2], b[i + 3]);
                    b[i] = gmul(a0, 0x0e) ^ gmul(a1, 0x0b) ^ gmul(a2, 0x0d) ^ gmul(a3, 0x09);
                    b[i + 1] = gmul(a0, 0x09) ^ gmul(a1, 0x0e) ^ gmul(a2, 0x0b) ^ gmul(a3, 0x0d);
                    b[i + 2] = gmul(a0, 0x0d) ^ gmul(a1, 0x09) ^ gmul(a2, 0x0e) ^ gmul(a3, 0x0b);
                    b[i + 3] = gmul(a0, 0x0b) ^ gmul(a1, 0x0d) ^ gmul(a2, 0x09) ^ gmul(a3, 0x0e);
                }
            }
        }
    }

    /// Decrypts full 16-byte blocks in `data` in ECB mode.
    pub fn decrypt_ecb(&self, data: &mut [u8]) {
        let (chunks, _) = data.as_chunks_mut::<16>();
        for chunk in chunks {
            self.decrypt_block(chunk);
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "aes"))]
#[target_feature(enable = "aes")]
unsafe fn encrypt_block_neon(rk: &[[u8; 16]; 11], b: &mut [u8; 16]) {
    use core::arch::aarch64::{vaeseq_u8, vaesmcq_u8, veorq_u8, vld1q_u8, vst1q_u8};
    // SAFETY: `b` and `rk[*]` point to valid 16-byte aligned/unaligned byte arrays.
    unsafe {
        let mut s = vld1q_u8(b.as_ptr());
        for round in rk.iter().take(9) {
            s = vaeseq_u8(s, vld1q_u8(round.as_ptr()));
            s = vaesmcq_u8(s);
        }
        s = vaeseq_u8(s, vld1q_u8(rk[9].as_ptr()));
        s = veorq_u8(s, vld1q_u8(rk[10].as_ptr()));
        vst1q_u8(b.as_mut_ptr(), s);
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "aes"))]
#[target_feature(enable = "aes")]
unsafe fn ctr_apply_4blocks_neon(
    rk: &[[u8; 16]; 11],
    upper: &[u8; 8],
    block: &mut u64,
    data: &mut [u8],
    pos: &mut usize,
) {
    use core::arch::aarch64::{uint8x16_t, vaeseq_u8, vaesmcq_u8, veorq_u8, vld1q_u8, vst1q_u8};
    // SAFETY: `rk` holds 11 16-byte round keys, and loop checks `data.len() - *pos >= 64`.
    unsafe {
        let rk_v: [uint8x16_t; 11] = [
            vld1q_u8(rk[0].as_ptr()),
            vld1q_u8(rk[1].as_ptr()),
            vld1q_u8(rk[2].as_ptr()),
            vld1q_u8(rk[3].as_ptr()),
            vld1q_u8(rk[4].as_ptr()),
            vld1q_u8(rk[5].as_ptr()),
            vld1q_u8(rk[6].as_ptr()),
            vld1q_u8(rk[7].as_ptr()),
            vld1q_u8(rk[8].as_ptr()),
            vld1q_u8(rk[9].as_ptr()),
            vld1q_u8(rk[10].as_ptr()),
        ];

        while data.len().saturating_sub(*pos) >= 64 {
            let mut c0 = [0u8; 16];
            let mut c1 = [0u8; 16];
            let mut c2 = [0u8; 16];
            let mut c3 = [0u8; 16];
            c0[..8].copy_from_slice(upper);
            c0[8..].copy_from_slice(&block.to_be_bytes());
            c1[..8].copy_from_slice(upper);
            c1[8..].copy_from_slice(&block.wrapping_add(1).to_be_bytes());
            c2[..8].copy_from_slice(upper);
            c2[8..].copy_from_slice(&block.wrapping_add(2).to_be_bytes());
            c3[..8].copy_from_slice(upper);
            c3[8..].copy_from_slice(&block.wrapping_add(3).to_be_bytes());

            let mut s0 = vld1q_u8(c0.as_ptr());
            let mut s1 = vld1q_u8(c1.as_ptr());
            let mut s2 = vld1q_u8(c2.as_ptr());
            let mut s3 = vld1q_u8(c3.as_ptr());

            for &rk_r in rk_v.iter().take(9) {
                s0 = vaesmcq_u8(vaeseq_u8(s0, rk_r));
                s1 = vaesmcq_u8(vaeseq_u8(s1, rk_r));
                s2 = vaesmcq_u8(vaeseq_u8(s2, rk_r));
                s3 = vaesmcq_u8(vaeseq_u8(s3, rk_r));
            }
            s0 = veorq_u8(vaeseq_u8(s0, rk_v[9]), rk_v[10]);
            s1 = veorq_u8(vaeseq_u8(s1, rk_v[9]), rk_v[10]);
            s2 = veorq_u8(vaeseq_u8(s2, rk_v[9]), rk_v[10]);
            s3 = veorq_u8(vaeseq_u8(s3, rk_v[9]), rk_v[10]);

            let p = data.as_mut_ptr().add(*pos);
            vst1q_u8(p, veorq_u8(vld1q_u8(p), s0));
            vst1q_u8(p.add(16), veorq_u8(vld1q_u8(p.add(16)), s1));
            vst1q_u8(p.add(32), veorq_u8(vld1q_u8(p.add(32)), s2));
            vst1q_u8(p.add(48), veorq_u8(vld1q_u8(p.add(48)), s3));

            *pos += 64;
            *block = block.wrapping_add(4);
        }
    }
}

#[inline]
fn make_ctr_block(upper: &[u8; 8], block: u64) -> [u8; 16] {
    let mut ks = [0u8; 16];
    ks[..8].copy_from_slice(upper);
    ks[8..].copy_from_slice(&block.to_be_bytes());
    ks
}

fn aes128_ctr_apply_impl(
    ctx: &Aes128Ctx,
    upper: &[u8; 8],
    offset: u64,
    data: &mut [u8],
    use_neon: bool,
) {
    let mut block = offset / 16;
    let skip = (offset % 16) as usize;
    let mut pos = 0usize;

    if skip > 0 && !data.is_empty() {
        let mut ks = make_ctr_block(upper, block);
        if use_neon {
            ctx.encrypt_block(&mut ks);
        } else {
            ctx.encrypt_block_scalar(&mut ks);
        }
        let n = (16 - skip).min(data.len());
        if let (Some(dst), Some(src)) = (data.get_mut(..n), ks.get(skip..skip + n)) {
            for (d, s) in dst.iter_mut().zip(src.iter()) {
                *d ^= *s;
            }
        }
        pos += n;
        block = block.wrapping_add(1);
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "aes"))]
    if use_neon && data.len().saturating_sub(pos) >= 64 {
        // SAFETY: Compile-time cfg guarantees AArch64 + AES crypto extensions.
        unsafe {
            ctr_apply_4blocks_neon(&ctx.rk, upper, &mut block, data, &mut pos);
        }
    }

    while pos < data.len() {
        let mut ks = make_ctr_block(upper, block);
        if use_neon {
            ctx.encrypt_block(&mut ks);
        } else {
            ctx.encrypt_block_scalar(&mut ks);
        }
        let n = (data.len() - pos).min(16);
        if let (Some(dst), Some(src)) = (data.get_mut(pos..pos + n), ks.get(..n)) {
            for (d, s) in dst.iter_mut().zip(src.iter()) {
                *d ^= *s;
            }
        }
        pos += n;
        block = block.wrapping_add(1);
    }
}

/// Applies AES-128-CTR starting at byte `offset` with `upper[8] || u64be(offset / 16)`.
pub fn aes128_ctr_apply(ctx: &Aes128Ctx, upper: &[u8; 8], offset: u64, data: &mut [u8]) {
    aes128_ctr_apply_impl(ctx, upper, offset, data, true);
}

/// Scalar-only AES-128-CTR implementation for cross-validation tests.
pub fn aes128_ctr_apply_scalar(ctx: &Aes128Ctx, upper: &[u8; 8], offset: u64, data: &mut [u8]) {
    aes128_ctr_apply_impl(ctx, upper, offset, data, false);
}

/// Decrypts `data` in place using Nintendo AES-128-XTS (`sector_size` = `0x200`).
pub fn xts_decrypt_nintendo(
    k1: &Aes128Ctx,
    k2: &Aes128Ctx,
    data: &mut [u8],
    sector_size: usize,
    first_sector: u64,
) {
    if sector_size == 0 {
        return;
    }
    let mut sec_idx = first_sector;
    for sector in data.chunks_mut(sector_size) {
        let mut tweak = [0u8; 16];
        tweak[8..].copy_from_slice(&sec_idx.to_be_bytes());
        k2.encrypt_block(&mut tweak);

        let (blocks, _) = sector.as_chunks_mut::<16>();
        for blk in blocks {
            let mut tmp = [0u8; 16];
            for j in 0..16 {
                tmp[j] = blk[j] ^ tweak[j];
            }
            k1.decrypt_block(&mut tmp);
            for j in 0..16 {
                blk[j] = tmp[j] ^ tweak[j];
            }

            let mut carry = 0u8;
            for byte in tweak.iter_mut() {
                let nc = *byte >> 7;
                *byte = (*byte << 1) | carry;
                carry = nc;
            }
            if carry != 0 {
                tweak[0] ^= 0x87;
            }
        }
        sec_idx = sec_idx.wrapping_add(1);
    }
}
