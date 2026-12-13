//! The language a game is told to use (`nn::oe::GetDesiredLanguage`).
//!
//! The console's own answer is one of the languages the game supports (the `SupportedLanguageFlag` of its
//! `control.nacp`): the system language when the game has it, else a close one, else English. Answering the
//! system language as it is made a game without it look for files that are not there: Xenoblade Chronicles:
//! Definitive Edition on a console set to Russian opened `bdat/ru/...` and `bdat/sortkey_ru.bin`, which it does
//! not ship, and stopped with a data abort (2168-0002) while loading.
//!
//! The menu can set a language for a title (`language=` in its `runtime.ini`). That language then takes the place
//! of the system language and goes through the same choice: a game without it is told a close one.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// `SupportedLanguageFlag` in `control.nacp`.
const NACP_SUPPORTED_LANGUAGES: usize = 0x302C;

/// The game's supported languages (bit = index in [`CODES`]); 0 when not known.
static SUPPORTED: AtomicU32 = AtomicU32::new(0);

/// The language the menu set for this title (a code of [`CODES`]); 0 when the console's is used.
static TITLE_LANGUAGE: AtomicU64 = AtomicU64::new(0);

/// The language codes in the order of the NACP's bits.
const NAMES: [&str; 16] = kanso_vk::config::LANGUAGE_CODES;

const fn code(name: &[u8]) -> u64 {
    let mut b = [0u8; 8];
    let mut i = 0;
    while i < name.len() && i < 8 {
        b[i] = name[i];
        i += 1;
    }
    u64::from_le_bytes(b)
}

const CODES: [u64; 16] = {
    let mut out = [0u64; 16];
    let mut i = 0;
    while i < 16 {
        out[i] = code(NAMES[i].as_bytes());
        i += 1;
    }
    out
};

/// For each language, the one taken first when the game does not have it.
const CLOSE: [usize; 16] = [1, 0, 0, 9, 0, 6, 5, 0, 0, 3, 15, 0, 0, 14, 13, 10];

/// Keeps the supported languages of the game's `control.nacp` (nothing when it is too short).
pub fn set_supported_languages(nacp: &[u8]) {
    let flags = nacp
        .get(NACP_SUPPORTED_LANGUAGES..NACP_SUPPORTED_LANGUAGES + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_le_bytes);
    SUPPORTED.store(flags & 0xFFFF, Ordering::Release);
}

/// The language to tell a game whose supported languages are `flags`, on a console set to `system`.
pub fn desired_language(system: u64, flags: u32) -> u64 {
    if flags == 0 {
        return system;
    }
    let has = |i: usize| flags >> i & 1 != 0;
    if let Some(i) = CODES.iter().position(|&c| c == system) {
        if has(i) {
            return system;
        }
        if has(CLOSE[i]) {
            return CODES[CLOSE[i]];
        }
    }
    (0..16).find(|&i| has(i)).map_or(system, |i| CODES[i])
}

/// The language to start the choice from: the one set for the title (an index in [`CODES`]), else the system's.
pub fn start_language(system: u64, title: Option<u8>) -> u64 {
    title.and_then(|i| CODES.get(usize::from(i)).copied()).unwrap_or(system)
}

/// Keeps the language the menu set for this title (`None`: the console's).
pub fn set_title_language(title: Option<u8>) {
    TITLE_LANGUAGE.store(start_language(0, title), Ordering::Release);
}

/// The language the menu set for this title, if it set one.
pub fn title_language() -> Option<u64> {
    Some(TITLE_LANGUAGE.load(Ordering::Acquire)).filter(|&c| c != 0)
}

/// The game's supported languages, as kept (0: not known).
pub fn supported() -> u32 {
    SUPPORTED.load(Ordering::Acquire)
}

/// [`desired_language`] for this game.
pub fn desired_for_game(system: u64) -> u64 {
    desired_language(system, SUPPORTED.load(Ordering::Acquire))
}

#[cfg(test)]
mod tests {
    use super::{code, desired_language, start_language, CODES};

    /// Xenoblade Chronicles: Definitive Edition (Switch 2 Edition): no Russian.
    const XENOBLADE: u32 = 0x72ff;

    #[test]
    fn a_game_without_the_system_language_is_told_a_close_one_or_english() {
        assert_eq!(desired_language(code(b"ru"), XENOBLADE), code(b"en-US"));
        assert_eq!(desired_language(code(b"nl"), XENOBLADE), code(b"en-US"));
        assert_eq!(desired_language(code(b"pt-BR"), XENOBLADE), code(b"en-US"));
        assert_eq!(desired_language(code(b"pt-BR"), 1 << 10 | 1), code(b"pt"));
        assert_eq!(desired_language(code(b"en-GB"), 1), code(b"en-US"));
        assert_eq!(desired_language(code(b"ru"), 1 << 2), code(b"ja"));
    }

    #[test]
    fn a_game_with_the_system_language_or_no_list_is_told_it() {
        assert_eq!(desired_language(code(b"ru"), XENOBLADE | 1 << 11), code(b"ru"));
        assert_eq!(desired_language(code(b"fr"), XENOBLADE), code(b"fr"));
        assert_eq!(desired_language(code(b"ru"), 0), code(b"ru"));
        assert_eq!(CODES[0], 0x0000_0053_552D_6E65);
    }

    #[test]
    fn a_language_set_for_the_title_takes_the_place_of_the_system_language() {
        // Not set: the system language.
        assert_eq!(start_language(code(b"ru"), None), code(b"ru"));
        assert_eq!(desired_language(start_language(code(b"ru"), None), XENOBLADE | 1 << 11), code(b"ru"));
        // Set to German (index 4) on a console set to Russian: the game has German.
        assert_eq!(start_language(code(b"ru"), Some(4)), code(b"de"));
        assert_eq!(desired_language(start_language(code(b"ru"), Some(4)), XENOBLADE), code(b"de"));
        // Set to Japanese (index 2) for a game that has every language.
        assert_eq!(desired_language(start_language(code(b"en-US"), Some(2)), 0xFFFF), code(b"ja"));
        // An index that is not a language keeps the system language.
        assert_eq!(start_language(code(b"fr"), Some(16)), code(b"fr"));
    }

    #[test]
    fn a_language_set_for_the_title_that_the_game_lacks_falls_back_like_the_system_language() {
        // Russian (11) for Xenoblade, which has no Russian: English.
        assert_eq!(desired_language(start_language(code(b"de"), Some(11)), XENOBLADE), code(b"en-US"));
        // Canadian French (9) for a game with French only: French.
        assert_eq!(desired_language(start_language(code(b"en-US"), Some(9)), 1 | 1 << 3), code(b"fr"));
        // Brazilian Portuguese (15) for a game with Portuguese: Portuguese.
        assert_eq!(desired_language(start_language(code(b"en-US"), Some(15)), 1 | 1 << 10), code(b"pt"));
        // No list of languages: the set one as it is.
        assert_eq!(desired_language(start_language(code(b"en-US"), Some(11)), 0), code(b"ru"));
    }
}
