//! Where two copies of the same bytes differ.
//!
//! A measurement of the loader keeps the bytes that a draw reads (a uniform buffer, vertex data) on two
//! sides: in the memory of the game and in the buffer that the GPU reads. When the two sides differ, the
//! place and the size of the difference say what wrote there: one field, one block, or the whole range.

/// The difference between two byte ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteDifference {
    /// The number of bytes that differ (the bytes that only the longer range has are not counted).
    pub count: usize,
    /// The index of the first byte that differs; 0 when no byte differs.
    pub first: usize,
    /// The index of the last byte that differs; 0 when no byte differs.
    pub last: usize,
}

/// Compares `a` and `b` byte for byte, over the length of the shorter one.
pub fn byte_difference(a: &[u8], b: &[u8]) -> ByteDifference {
    let mut d = ByteDifference { count: 0, first: 0, last: 0 };
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        if x != y {
            if d.count == 0 {
                d.first = i;
            }
            d.last = i;
            d.count += 1;
        }
    }
    d
}
