//! The host command line the game's own SDK reads at start (`nn::os::GetHostArgc` / `GetHostArgv`).
//!
//! `nn::init::Start` takes the address of a program-arguments block as its second parameter. The SDK asks the kernel
//! about that address (`QueryMemory`) and reads the block only when the memory is read-write. It then splits the text
//! at white space, writes the pieces behind the text and the `argv` pointers behind the pieces, all inside the block.
//! So the block must be writable and larger than the text. Layout (SDK 12.3.2, `nnosInitialize`):
//!
//! ```text
//! +0x00  u32  size of the whole block
//! +0x04  u32  length of the text
//! +0x08       reserved (0x18 bytes)
//! +0x20       the text, then room for the pieces and the pointers
//! ```

use core::cell::UnsafeCell;

/// Where the text starts in the block.
pub const TEXT_OFFSET: usize = 0x20;
/// Size of the loader's block.
pub const BLOCK_SIZE: usize = 0x1000;
/// `argv[0]`. A game skips it and reads its arguments from `argv[1]` on.
pub const PROGRAM_NAME: &str = "game";

#[repr(C, align(16))]
struct Block(UnsafeCell<[u8; BLOCK_SIZE]>);

// SAFETY: written once by the main thread before the game starts; after that only the game's SDK touches it.
unsafe impl Sync for Block {}

static BLOCK: Block = Block(UnsafeCell::new([0; BLOCK_SIZE]));

/// The bytes the SDK needs for `text` with at most `pieces` arguments: header, text, the copy of the pieces, the
/// alignment of the pointer array and `pieces + 1` pointers (the last one is null).
pub const fn needed(text_len: usize, pieces: usize) -> usize {
    TEXT_OFFSET + text_len + text_len + 1 + 8 + (pieces + 1) * 8
}

/// Writes the program-arguments block for `PROGRAM_NAME` followed by `args` into `block`.
///
/// Returns the length of the text, or `None` when `args` is empty, has a quote or the block is too small for it.
/// The SDK also splits at quotes, without white space between the pieces: the count of pieces here, and so the room
/// for the pointers, holds only for text without quotes.
pub fn fill(block: &mut [u8], args: &str) -> Option<usize> {
    let args = args.trim();
    if args.is_empty() || args.contains('"') {
        return None;
    }
    let text_len = PROGRAM_NAME.len() + 1 + args.len();
    let pieces = 1 + args.split_whitespace().count();
    if needed(text_len, pieces) > block.len() || block.len() > u32::MAX as usize {
        return None;
    }
    let size = block.len() as u32;
    block.fill(0);
    block[0..4].copy_from_slice(&size.to_le_bytes());
    block[4..8].copy_from_slice(&(text_len as u32).to_le_bytes());
    let text = &mut block[TEXT_OFFSET..TEXT_OFFSET + text_len];
    text[..PROGRAM_NAME.len()].copy_from_slice(PROGRAM_NAME.as_bytes());
    text[PROGRAM_NAME.len()] = b' ';
    text[PROGRAM_NAME.len() + 1..].copy_from_slice(args.as_bytes());
    Some(text_len)
}

/// Prepares the loader's block for `args` and returns its address for `nn::init::Start`, or 0 when there are no
/// arguments (the SDK then sees no host command line, as before).
///
/// # Safety
/// Call once, from the main thread, before the game starts.
pub unsafe fn prepare(args: &str) -> usize {
    let block = &mut *BLOCK.0.get();
    match fill(block, args) {
        Some(_) => block.as_ptr() as usize,
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `nnosInitialize` of SDK 12.3.2 does with a block, read from its code: the pieces and the pointer array
    /// go behind the text, and the number of arguments is limited by the room that is left for pointers.
    fn sdk_split(block: &mut [u8]) -> Vec<String> {
        let size = u32::from_le_bytes([block[0], block[1], block[2], block[3]]) as usize;
        let text_len = u32::from_le_bytes([block[4], block[5], block[6], block[7]]) as usize;
        let text_end = TEXT_OFFSET + text_len;
        let argv_at = (text_end + text_len + 9) & !7;
        let max_args = (size as isize - argv_at as isize) / 8;
        let text = block[TEXT_OFFSET..text_end].to_vec();
        let mut out = Vec::new();
        let mut write = text_end;
        for piece in text
            .split(|b| b.is_ascii_whitespace())
            .filter(|p| !p.is_empty())
        {
            if out.len() as isize >= max_args {
                break;
            }
            block[write..write + piece.len()].copy_from_slice(piece);
            block[write + piece.len()] = 0;
            write += piece.len() + 1;
            assert!(write <= argv_at, "the pieces run into the pointer array");
            out.push(String::from_utf8_lossy(piece).into_owned());
        }
        assert!(
            argv_at + (out.len() + 1) * 8 <= size,
            "the pointer array leaves the block"
        );
        out
    }

    #[test]
    fn the_sdk_reads_the_program_name_and_every_argument() {
        let mut block = [0xAAu8; BLOCK_SIZE];
        assert_eq!(
            fill(&mut block, "-nothreadtimeout"),
            Some("game -nothreadtimeout".len())
        );
        assert_eq!(sdk_split(&mut block), ["game", "-nothreadtimeout"]);

        let mut block = [0u8; BLOCK_SIZE];
        assert!(fill(&mut block, "  -a   -b=1 -c ").is_some());
        assert_eq!(sdk_split(&mut block), ["game", "-a", "-b=1", "-c"]);
    }

    #[test]
    fn no_arguments_and_a_block_that_is_too_small_give_no_block() {
        let mut block = [0u8; BLOCK_SIZE];
        assert_eq!(fill(&mut block, ""), None);
        assert_eq!(fill(&mut block, "   "), None);
        assert_eq!(fill(&mut block, "-a=\"b c\""), None);
        let mut small = [0u8; 0x40];
        assert_eq!(fill(&mut small, "-nothreadtimeout"), None);
        let exact = needed("game -x".len(), 2);
        let mut fits = vec![0u8; exact];
        assert!(fill(&mut fits, "-x").is_some());
        assert_eq!(sdk_split(&mut fits), ["game", "-x"]);
        let mut short = vec![0u8; exact - 1];
        assert_eq!(fill(&mut short, "-x"), None);
    }

    #[test]
    fn the_loader_block_is_aligned_for_the_sdk() {
        // SAFETY: the test owns the block; no game runs.
        let addr = unsafe { prepare("-nothreadtimeout") };
        assert_ne!(addr, 0);
        assert_eq!(addr % 8, 0);
        assert_eq!(unsafe { prepare("") }, 0);
    }
}
