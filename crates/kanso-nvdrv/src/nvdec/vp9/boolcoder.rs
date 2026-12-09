//! The arithmetic coder of the VP9 compressed header ("boolean encoder") and the coding of a probability
//! change.
//!
//! The decoding side is in the VP9 specification: section 9.2 (boolean decoding, the same arithmetic as VP8,
//! RFC 6386 section 7) and sections 6.3.3 to 6.3.6 (`diff_update_prob`, `decode_term_subexp`,
//! `inv_remap_prob`). This file is the reverse of them.

use alloc::vec::Vec;

/// Writes symbols with given probabilities.
pub struct BoolEncoder {
    out: Vec<u8>,
    range: u32,
    bottom: u32,
    bit_count: u32,
}

impl Default for BoolEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl BoolEncoder {
    /// An encoder that has written the marker bit (a zero) with which each VP9 partition begins.
    pub fn new() -> Self {
        let mut encoder = Self { out: Vec::new(), range: 255, bottom: 0, bit_count: 24 };
        encoder.put(128, false);
        encoder
    }

    /// Adds one to the bytes already written (a carry).
    fn carry(&mut self) {
        for byte in self.out.iter_mut().rev() {
            if *byte == 255 {
                *byte = 0;
            } else {
                *byte += 1;
                return;
            }
        }
    }

    /// Writes `bit`; `prob` (1 to 255) is the probability of a zero, in units of 1/256.
    pub fn put(&mut self, prob: u8, bit: bool) {
        let split = 1 + (((self.range - 1) * u32::from(prob.max(1))) >> 8);
        if bit {
            self.bottom = self.bottom.wrapping_add(split);
            self.range -= split;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.range <<= 1;
            if self.bottom & (1 << 31) != 0 {
                self.carry();
            }
            self.bottom <<= 1;
            self.bit_count -= 1;
            if self.bit_count == 0 {
                self.out.push((self.bottom >> 24) as u8);
                self.bottom &= 0x00FF_FFFF;
                self.bit_count = 8;
            }
        }
    }

    /// Writes the low `count` bits of `value` with probability 1/2 each, the most significant first.
    pub fn put_literal(&mut self, value: u32, count: u32) {
        for shift in (0..count).rev() {
            self.put(128, (value >> shift) & 1 != 0);
        }
    }

    /// Ends the partition and gives its bytes.
    pub fn finish(mut self) -> Vec<u8> {
        // Push out all bits that the decoder can still look at (libvpx writes 32 zero bits; some more make
        // sure that the last of them leave the work register).
        for _ in 0..40 {
            self.put(128, false);
        }
        self.out
    }
}

/// The table of `inv_remap_prob`: the first 20 changes are the coarse steps 7, 20, ..., 254; the others
/// follow in rising order.
fn inv_map(index: u32) -> u32 {
    if index < 20 {
        return 7 + index * 13;
    }
    // The values 1..=253 without the 19 coarse steps below 254: `rank` of them are before the value.
    let rank = index - 20;
    // Each run of 12 values is followed by one coarse step; the first run (1..=6) has 6 values.
    let value = rank + 1 + (rank + 6) / 12;
    value.min(253)
}

fn inv_recenter_nonneg(v: u32, m: u32) -> u32 {
    if v > 2 * m {
        v
    } else if v & 1 != 0 {
        m - ((v + 1) >> 1)
    } else {
        m + (v >> 1)
    }
}

/// `inv_remap_prob` of the specification: the probability that the change `delta` makes of `old`.
pub fn inv_remap_prob(delta: u32, old: u8) -> u8 {
    let v = inv_map(delta.min(253));
    let m = u32::from(old.max(1)) - 1;
    let new = if (m << 1) <= 255 { 1 + inv_recenter_nonneg(v, m) } else { 255 - inv_recenter_nonneg(v, 254 - m) };
    new as u8
}

/// The change that makes `new` of `old`. `None` when there is none (`new` is `old`, or one of them is 0).
pub fn delta_for(old: u8, new: u8) -> Option<u32> {
    if old == 0 || new == 0 || old == new {
        return None;
    }
    (0..254).find(|&delta| inv_remap_prob(delta, old) == new)
}

/// Writes one `diff_update_prob`: the flag and, when `new` is not `old`, the change. `false` when the
/// change cannot be written; then the flag says "no change".
pub fn put_diff_update(encoder: &mut BoolEncoder, old: u8, new: u8) -> bool {
    let Some(delta) = delta_for(old, new) else {
        encoder.put(252, false);
        return old == new;
    };
    encoder.put(252, true);
    // `decode_term_subexp` in reverse.
    if delta < 16 {
        encoder.put_literal(0, 1);
        encoder.put_literal(delta, 4);
    } else if delta < 32 {
        encoder.put_literal(0b10, 2);
        encoder.put_literal(delta - 16, 4);
    } else if delta < 64 {
        encoder.put_literal(0b110, 3);
        encoder.put_literal(delta - 32, 5);
    } else {
        encoder.put_literal(0b111, 3);
        // `decode_uniform` in reverse: values below 65 take 7 bits, the others 8.
        let value = delta - 64;
        if value < 65 {
            encoder.put_literal(value, 7);
        } else {
            encoder.put_literal((value + 65) >> 1, 7);
            encoder.put_literal((value + 65) & 1, 1);
        }
    }
    true
}

/// Writes one `update_mv_prob`: a motion vector probability can only become an odd value (7 bits, then a
/// one). `false` when `new` is not `old` and not odd; then the flag says "no change".
pub fn put_mv_update(encoder: &mut BoolEncoder, old: u8, new: u8) -> bool {
    if new == old || new & 1 == 0 {
        encoder.put(252, false);
        return new == old;
    }
    encoder.put(252, true);
    encoder.put_literal(u32::from(new >> 1), 7);
    true
}

/// The boolean decoder of the specification (section 9.2): the reverse of [`BoolEncoder`], for checks and
/// for tools that read a stream.
pub struct BoolDecoder<'a> {
    data: &'a [u8],
    position: usize,
    value: u64,
    range: u32,
    bits: i32,
}

impl<'a> BoolDecoder<'a> {
    /// Starts a partition; `None` when the marker bit is not zero.
    pub fn new(data: &'a [u8]) -> Option<Self> {
        let mut decoder = Self { data, position: 0, value: 0, range: 255, bits: 0 };
        (!decoder.get(128)).then_some(decoder)
    }

    /// Reads one bit; `prob` is the probability of a zero.
    pub fn get(&mut self, prob: u8) -> bool {
        // Keep at least 8 bits below the top byte of the window.
        while self.bits < 8 {
            let byte = self.data.get(self.position).copied().unwrap_or(0);
            self.position += 1;
            self.value = (self.value << 8) | u64::from(byte);
            self.bits += 8;
        }
        let split = 1 + (((self.range - 1) * u32::from(prob.max(1))) >> 8);
        let big_split = u64::from(split) << (self.bits - 8);
        let bit = if self.value >= big_split {
            self.value -= big_split;
            self.range -= split;
            true
        } else {
            self.range = split;
            false
        };
        while self.range < 128 {
            self.range <<= 1;
            self.bits -= 1;
        }
        bit
    }

    /// Reads `count` bits with probability 1/2 each.
    pub fn literal(&mut self, count: u32) -> u32 {
        (0..count).fold(0, |value, _| (value << 1) | u32::from(self.get(128)))
    }

    /// `diff_update_prob` of the specification.
    pub fn diff_update(&mut self, prob: &mut u8) {
        if !self.get(252) {
            return;
        }
        let delta = if !self.get(128) {
            self.literal(4)
        } else if !self.get(128) {
            self.literal(4) + 16
        } else if !self.get(128) {
            self.literal(5) + 32
        } else {
            let v = self.literal(7);
            64 + if v < 65 { v } else { (v << 1) - 65 + self.literal(1) }
        };
        *prob = inv_remap_prob(delta, *prob);
    }

    /// `update_mv_prob` of the specification.
    pub fn mv_update(&mut self, prob: &mut u8) {
        if self.get(252) {
            *prob = ((self.literal(7) << 1) | 1) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table of libvpx (`vp9_dsubexp.c`), at the places where the pattern changes.
    #[test]
    fn inv_map_is_the_table_of_the_specification() {
        let expect = [(0, 7), (19, 254), (20, 1), (25, 6), (26, 8), (37, 19), (38, 21), (252, 252), (253, 253)];
        for (index, value) in expect {
            assert_eq!(inv_map(index), value, "index {index}");
        }
        // All values are different, but the last two.
        let mut seen = [false; 256];
        for index in 0..253 {
            let value = inv_map(index) as usize;
            assert!(!seen[value], "value {value} twice");
            seen[value] = true;
        }
    }

    #[test]
    fn every_change_of_a_probability_has_a_code() {
        for old in 1..=255u8 {
            for new in 1..=255u8 {
                if old != new {
                    let delta = delta_for(old, new).unwrap_or_else(|| panic!("no change {old} -> {new}"));
                    assert_eq!(inv_remap_prob(delta, old), new);
                }
            }
        }
        assert_eq!(delta_for(7, 7), None);
        assert_eq!(delta_for(0, 7), None);
    }

    #[test]
    fn decoder_reads_what_the_encoder_wrote() {
        let mut encoder = BoolEncoder::new();
        let mut state = 0x1234_5678u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state >> 8
        };
        let mut symbols = Vec::new();
        for _ in 0..20_000 {
            let prob = (next() % 255 + 1) as u8;
            // Mostly the likely symbol, so that long carries happen.
            let bit = (next() % 256) as u8 >= prob;
            symbols.push((prob, bit));
            encoder.put(prob, bit);
        }
        let data = encoder.finish();
        let mut decoder = BoolDecoder::new(&data).unwrap();
        for (i, (prob, bit)) in symbols.into_iter().enumerate() {
            assert_eq!(decoder.get(prob), bit, "symbol {i}");
        }
    }

    #[test]
    fn updates_come_back_from_the_decoder() {
        let mut encoder = BoolEncoder::new();
        let pairs: Vec<(u8, u8)> =
            (1..=255u8).flat_map(|old| [1, 2, 64, 128, 200, 254, 255].map(|new| (old, new))).collect();
        for &(old, new) in &pairs {
            assert!(put_diff_update(&mut encoder, old, new));
            assert_eq!(put_mv_update(&mut encoder, old, new), new == old || new & 1 == 1);
        }
        assert!(!put_diff_update(&mut encoder, 5, 0));
        let data = encoder.finish();
        let mut decoder = BoolDecoder::new(&data).unwrap();
        for &(old, new) in &pairs {
            let mut prob = old;
            decoder.diff_update(&mut prob);
            assert_eq!(prob, new);
            let mut prob = old;
            decoder.mv_update(&mut prob);
            assert_eq!(prob, if new & 1 == 1 { new } else { old });
        }
    }
}
