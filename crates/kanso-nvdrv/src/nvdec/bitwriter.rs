//! A bit writer for the headers of H.264 (ITU-T H.264 clause 7.2 and 9.1).
//!
//! The writer makes the raw payload of a NAL unit (RBSP). [`push_nal`] puts a payload into an Annex B stream:
//! start code, NAL header, and the payload with the emulation prevention bytes of clause 7.4.1.

use alloc::vec::Vec;

/// Writes bits from the most significant bit of each byte.
#[derive(Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    current: u8,
    used: u32,
}

impl BitWriter {
    /// An empty writer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Writes one bit.
    pub fn put_bit(&mut self, bit: bool) {
        self.current = (self.current << 1) | u8::from(bit);
        self.used += 1;
        if self.used == 8 {
            self.bytes.push(self.current);
            self.current = 0;
            self.used = 0;
        }
    }

    /// Writes the low `count` bits of `value`, the most significant of them first (`u(n)`). `count` above 32
    /// writes zero bits before the value.
    pub fn put_bits(&mut self, value: u32, count: u32) {
        for shift in (0..count).rev() {
            self.put_bit(shift < 32 && (value >> shift) & 1 != 0);
        }
    }

    /// Writes an unsigned Exp-Golomb code (`ue(v)`).
    pub fn put_ue(&mut self, value: u32) {
        let code = u64::from(value) + 1;
        let length = 64 - code.leading_zeros();
        for _ in 1..length {
            self.put_bit(false);
        }
        for shift in (0..length).rev() {
            self.put_bit((code >> shift) & 1 != 0);
        }
    }

    /// Writes a signed Exp-Golomb code (`se(v)`): 0, 1, -1, 2, -2, ... are the codes 0, 1, 2, 3, 4, ...
    pub fn put_se(&mut self, value: i32) {
        let wide = i64::from(value);
        let code = if wide > 0 { 2 * wide - 1 } else { -2 * wide };
        self.put_ue(u32::try_from(code).unwrap_or(u32::MAX));
    }

    /// Number of bits written.
    pub fn bit_len(&self) -> usize {
        self.bytes.len() * 8 + self.used as usize
    }

    /// Ends the payload: the stop bit, then zero bits up to the next byte (`rbsp_trailing_bits`).
    pub fn finish(mut self) -> Vec<u8> {
        self.put_bit(true);
        while self.used != 0 {
            self.put_bit(false);
        }
        self.bytes
    }

    /// Ends a header that has no stop bit: zero bits up to the next byte.
    pub fn finish_aligned(mut self) -> Vec<u8> {
        while self.used != 0 {
            self.put_bit(false);
        }
        self.bytes
    }
}

/// The start code that this crate writes before each NAL unit.
pub const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Appends one NAL unit to an Annex B stream: start code, the header byte, and `rbsp` with an emulation
/// prevention byte (3) after each two zero bytes that a byte of 0 to 3 follows.
pub fn push_nal(out: &mut Vec<u8>, header: u8, rbsp: &[u8]) {
    out.extend_from_slice(&START_CODE);
    out.push(header);
    let mut zeros = 0;
    for &byte in rbsp {
        if zeros >= 2 && byte <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_fill_bytes_from_the_top() {
        let mut w = BitWriter::new();
        w.put_bits(0b101, 3);
        w.put_bits(0x1F, 5);
        w.put_bits(0xABCD, 16);
        assert_eq!(w.bit_len(), 24);
        assert_eq!(w.finish(), [0xBF, 0xAB, 0xCD, 0x80]);
    }

    #[test]
    fn finish_adds_the_stop_bit_and_aligns() {
        let mut w = BitWriter::new();
        w.put_bits(0b11, 2);
        assert_eq!(w.finish(), [0b1110_0000]);
        assert_eq!(BitWriter::new().finish(), [0x80]);
    }

    /// The codes of H.264 table 9-2: 0 is `1`, 1 is `010`, 2 is `011`, 3 is `00100`, 7 is `0001000`.
    #[test]
    fn unsigned_exp_golomb() {
        let mut w = BitWriter::new();
        for v in [0, 1, 2, 3, 7] {
            w.put_ue(v);
        }
        // 1 010 011 00100 0001000 + stop bit: 1010_0110 0100_0001 0001_0000
        assert_eq!(w.finish(), [0xA6, 0x41, 0x10]);

        let mut w = BitWriter::new();
        w.put_ue(u32::MAX);
        // 2^32 is a 33 bit code: 32 zero bits, then 1 and 32 zero bits.
        assert_eq!(w.bit_len(), 65);
        assert_eq!(w.finish(), [0, 0, 0, 0, 0x80, 0, 0, 0, 0x40]);
    }

    /// The mapping of H.264 table 9-3: 0, 1, -1, 2, -2 are the unsigned codes 0, 1, 2, 3, 4.
    #[test]
    fn signed_exp_golomb() {
        let mut w = BitWriter::new();
        for v in [0, 1, -1, 2, -2] {
            w.put_se(v);
        }
        // 1 010 011 00100 00101 + stop bit: 1010_0110 0100_0010 1100_0000
        assert_eq!(w.finish(), [0xA6, 0x42, 0xC0]);

        let mut w = BitWriter::new();
        w.put_se(-8);
        // -8 is the unsigned code 16: 0000 10001.
        assert_eq!(w.finish(), [0x08, 0xC0]);
    }

    #[test]
    fn nal_gets_emulation_prevention_bytes() {
        let mut out = Vec::new();
        push_nal(&mut out, 0x67, &[0, 0, 1, 0, 0, 0, 0, 5, 0, 0, 4]);
        assert_eq!(out, [0, 0, 0, 1, 0x67, 0, 0, 3, 1, 0, 0, 3, 0, 0, 5, 0, 0, 4]);
    }
}
