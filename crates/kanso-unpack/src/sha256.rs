//! SHA-256 (FIPS 180-4), streaming, for checking the files of a `.nup` container while they are written.

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// A running SHA-256.
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    block: [u8; 64],
    fill: usize,
    total: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub const fn new() -> Self {
        Self {
            h: H0,
            block: [0; 64],
            fill: 0,
            total: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.fill > 0 {
            let take = (64 - self.fill).min(data.len());
            let (head, rest) = data.split_at(take);
            if let Some(dst) = self.block.get_mut(self.fill..self.fill + take) {
                dst.copy_from_slice(head);
            }
            self.fill += take;
            data = rest;
            if self.fill == 64 {
                let block = self.block;
                compress_blocks(&mut self.h, &block);
                self.fill = 0;
            }
        }
        let full = data.len() & !63;
        if full > 0 {
            if let Some((bulk, rest)) = data.split_at_checked(full) {
                compress_blocks(&mut self.h, bulk);
                data = rest;
            }
        }
        if !data.is_empty() {
            if let Some(dst) = self.block.get_mut(..data.len()) {
                dst.copy_from_slice(data);
                self.fill = data.len();
            }
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        if self.fill > 56 {
            let pad = 64 - self.fill;
            self.update(&[0u8; 64][..pad]);
        }
        let pad = 56 - self.fill;
        if pad > 0 {
            self.update(&[0u8; 56][..pad]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 32];
        for (dst, word) in out.chunks_exact_mut(4).zip(self.h.iter()) {
            dst.copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn compress_blocks(state: &mut [u32; 8], blocks: &[u8]) {
    #[cfg(all(target_arch = "aarch64", target_feature = "sha2"))]
    {
        // SAFETY: Compile-time cfg guarantees AArch64 + SHA2 crypto extensions.
        unsafe {
            compress_blocks_sha2(state, blocks);
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_feature = "sha2")))]
    {
        compress_blocks_scalar(state, blocks);
    }
}

#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "sha2"))))]
fn compress_blocks_scalar(state: &mut [u32; 8], blocks: &[u8]) {
    for block in blocks.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (hv, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *hv = hv.wrapping_add(v);
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "sha2"))]
#[target_feature(enable = "sha2")]
unsafe fn compress_blocks_sha2(state: &mut [u32; 8], blocks: &[u8]) {
    use core::arch::aarch64::{
        uint32x4_t, vaddq_u32, vld1q_u32, vld1q_u8, vreinterpretq_u32_u8, vrev32q_u8,
        vsha256h2q_u32, vsha256hq_u32, vsha256su0q_u32, vsha256su1q_u32, vst1q_u32,
    };
    // SAFETY: `state` has 8 `u32` elements and each `block` chunk is 64 bytes (`vld1q_u8` accepts unaligned).
    unsafe {
        let mut abcd = vld1q_u32(state.as_ptr());
        let mut efgh = vld1q_u32(state.as_ptr().add(4));

        for block in blocks.chunks_exact(64) {
            let abcd_orig = abcd;
            let efgh_orig = efgh;

            let p = block.as_ptr();
            let mut m0 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p)));
            let mut m1 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(16))));
            let mut m2 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(32))));
            let mut m3 = vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(48))));

            macro_rules! round4 {
                ($k_idx:expr, $m:expr) => {{
                    let wk = vaddq_u32($m, vld1q_u32(K.as_ptr().add($k_idx)));
                    let t = vsha256hq_u32(abcd, efgh, wk);
                    efgh = vsha256h2q_u32(efgh, abcd, wk);
                    abcd = t;
                }};
            }
            macro_rules! schedule_step {
                ($w0:expr, $w1:expr, $w2:expr, $w3:expr) => {
                    $w0 = vsha256su1q_u32(vsha256su0q_u32($w0, $w1), $w2, $w3);
                };
            }

            let _: uint32x4_t = m0;
            round4!(0, m0);
            round4!(4, m1);
            round4!(8, m2);
            round4!(12, m3);

            schedule_step!(m0, m1, m2, m3);
            round4!(16, m0);
            schedule_step!(m1, m2, m3, m0);
            round4!(20, m1);
            schedule_step!(m2, m3, m0, m1);
            round4!(24, m2);
            schedule_step!(m3, m0, m1, m2);
            round4!(28, m3);

            schedule_step!(m0, m1, m2, m3);
            round4!(32, m0);
            schedule_step!(m1, m2, m3, m0);
            round4!(36, m1);
            schedule_step!(m2, m3, m0, m1);
            round4!(40, m2);
            schedule_step!(m3, m0, m1, m2);
            round4!(44, m3);

            schedule_step!(m0, m1, m2, m3);
            round4!(48, m0);
            schedule_step!(m1, m2, m3, m0);
            round4!(52, m1);
            schedule_step!(m2, m3, m0, m1);
            round4!(56, m2);
            schedule_step!(m3, m0, m1, m2);
            round4!(60, m3);

            abcd = vaddq_u32(abcd, abcd_orig);
            efgh = vaddq_u32(efgh, efgh_orig);
        }

        vst1q_u32(state.as_mut_ptr(), abcd);
        vst1q_u32(state.as_mut_ptr().add(4), efgh);
    }
}

#[cfg(test)]
pub(crate) fn sha256_scalar(data: &[u8]) -> [u8; 32] {
    let mut h = H0;
    let full = data.len() & !63;
    compress_blocks_scalar(&mut h, &data[..full]);
    let mut tail = [0u8; 128];
    let rem = data.len() - full;
    tail[..rem].copy_from_slice(&data[full..]);
    tail[rem] = 0x80;
    let total_len = if rem + 1 + 8 <= 64 { 64 } else { 128 };
    let bits = (data.len() as u64).wrapping_mul(8);
    tail[total_len - 8..total_len].copy_from_slice(&bits.to_be_bytes());
    compress_blocks_scalar(&mut h, &tail[..total_len]);
    let mut out = [0u8; 32];
    for (dst, word) in out.chunks_exact_mut(4).zip(h.iter()) {
        dst.copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// SHA-256 of `data` in one call.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut s = Sha256::new();
    s.update(data);
    s.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8; 32]) -> alloc::string::String {
        use core::fmt::Write;
        let mut s = alloc::string::String::new();
        for x in b {
            let _ = write!(s, "{x:02x}");
        }
        s
    }

    #[test]
    fn known_digests() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn streaming_equals_one_call() {
        let data: alloc::vec::Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        let mut s = Sha256::new();
        for part in data.chunks(37) {
            s.update(part);
        }
        assert_eq!(s.finish(), sha256(&data));
    }

    #[test]
    fn hardware_and_streaming_match_scalar_across_lengths() {
        let max = 16384usize;
        let buf: alloc::vec::Vec<u8> = (0..max).map(|i| ((i * 131 + 17) & 0xff) as u8).collect();
        for len in [0, 1, 55, 56, 63, 64, 65, 127, 128, 129, 1000, max] {
            let expected = sha256_scalar(&buf[..len]);
            assert_eq!(sha256(&buf[..len]), expected, "one-shot len={len}");
            for chunk in [1, 7, 37, 64, 131] {
                let mut s = Sha256::new();
                for part in buf[..len].chunks(chunk) {
                    s.update(part);
                }
                assert_eq!(s.finish(), expected, "stream len={len} chunk={chunk}");
            }
        }
    }
}
