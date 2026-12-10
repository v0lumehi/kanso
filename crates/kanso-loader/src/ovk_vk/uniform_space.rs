//! The space a uniform buffer takes in the upload buffer, and the range its descriptor gets.
//!
//! A uniform buffer that a draw reads from pool memory (and a program's constants) is copied into the upload
//! buffer. It used to take the size its shader declares, often 64 KiB, even when the game bound a few hundred bytes.
//! Run 2026-12-10-ssbu31 (Super Smash Bros. Ultimate, fight): about 2300 such binds per frame took about 140 MiB of
//! a 40 MiB slot, so the draw path flushed and waited for the GPU about four times per frame (the `sync` phase), and
//! fps fell to 19..37. Only the bound bytes and at most [`ZERO_TAIL`] bytes of zeros were ever written.
//!
//! Now a uniform buffer takes its data and the zeros behind it, at most the declared size. Its descriptor keeps the
//! declared size, cut at the end of the upload buffer, so a shader that reads its whole declared block reads defined
//! memory: zeros right behind the data as before, other upload data after that (it was stale upload data before).

/// The zeros written behind the data of an upload that asks for more space than it has data.
pub const ZERO_TAIL: usize = 4096;

const ALIGN: usize = 256;

fn align_up(v: usize) -> usize {
    v.div_ceil(ALIGN) * ALIGN
}

/// The bytes a uniform buffer with `bound` bytes of data takes when its shader declares `declared` bytes.
pub fn reserve(bound: usize, declared: usize) -> usize {
    let data = align_up(bound.max(1));
    align_up(declared.max(ALIGN)).min(data + ZERO_TAIL).max(data)
}

/// The descriptor range for that uniform buffer at `off` in an upload buffer of `cap` bytes: the declared size (at
/// least the data), at most to the end of the buffer.
pub fn range(bound: usize, declared: usize, off: usize, cap: usize) -> u64 {
    align_up(bound.max(declared).max(1)).min(cap.saturating_sub(off)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: usize = 80 << 20;

    #[test]
    fn a_small_bind_of_a_64_kib_block_takes_its_data_and_the_zeros() {
        // Smash binds about 0x100..0x300 bytes of a block that its shader declares with 64 KiB.
        assert_eq!(reserve(0x100, 0x10000), 0x100 + ZERO_TAIL);
        assert_eq!(reserve(0x2c0, 0x10000), 0x300 + ZERO_TAIL);
        assert_eq!(range(0x100, 0x10000, 0x1000, CAP), 0x10000);
    }

    #[test]
    fn a_bind_never_takes_less_than_its_data_or_more_than_the_declared_block() {
        assert_eq!(reserve(0x8000, 0x400), 0x8000);
        assert_eq!(reserve(0x100, 0x400), 0x400);
        assert_eq!(reserve(0, 0), ALIGN);
        assert_eq!(range(0x8000, 0x400, 0, CAP), 0x8000);
    }

    #[test]
    fn the_range_stops_at_the_end_of_the_upload_buffer() {
        let off = CAP - 0x2000;
        assert_eq!(range(0x100, 0x10000, off, CAP), 0x2000);
        assert!(range(0x100, 0x10000, off, CAP) >= reserve(0x100, 0x10000) as u64);
    }
}
