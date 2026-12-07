//! Names of the trace channels and the parser for the channel list file.
//!
//! A trace channel is a named group of diagnostic log lines (like a Wine debug channel). The player
//! writes a text file to the SD card (`sdmc:/kanso/trace_channels`) and the loader turns on the channels it
//! names, without a rebuild. This module only knows names and bits. It has no loader dependency, so
//! the host tests can run it, and it never allocates.
//!
//! File format: one name per line, or names separated by commas or spaces. Case does not matter.
//! `#` starts a comment that runs to the end of the line. `all` turns every channel on. A leading
//! `-` removes a channel again, so `all,-draw` is every channel except `draw`. Tokens are applied
//! from left to right. Names that are not known are counted and skipped.

/// One group of diagnostic output. Each channel is one bit of a `u32` mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Channel {
    /// Guest thread create, start, exit and join.
    Thread = 0,
    /// Waits for the global shim lock and other long lock waits.
    Lock,
    /// Supervisor calls and IPC messages of the game.
    Svc,
    /// File opens and reads through the loader file system.
    Fs,
    /// NVN entry points, including lookups that fall back to a slow path.
    Nvn,
    /// Draw and dispatch calls.
    Draw,
    /// Pipeline creation and cache hits and misses.
    Pipeline,
    /// Shader pack lookups and misses.
    Shader,
    /// Texture and sampler creation and uploads.
    Texture,
    /// Frame present and swapchain events.
    Present,
    /// Audio service calls and mixer events.
    Audio,
    /// Title layer decisions (config, patches, fixes).
    Titles,
}

impl Channel {
    /// Every channel, in bit order.
    pub const ALL: [Channel; 12] = [
        Channel::Thread,
        Channel::Lock,
        Channel::Svc,
        Channel::Fs,
        Channel::Nvn,
        Channel::Draw,
        Channel::Pipeline,
        Channel::Shader,
        Channel::Texture,
        Channel::Present,
        Channel::Audio,
        Channel::Titles,
    ];

    /// The mask with the bit of every channel set.
    pub const ALL_MASK: u32 = (1u32 << Channel::ALL.len() as u32) - 1;

    /// The bit of this channel in a mask.
    #[inline]
    pub const fn bit(self) -> u32 {
        1u32 << (self as u32)
    }

    /// The lower-case name, as written in the file and in the `[trace:<name>]` log prefix.
    pub const fn name(self) -> &'static str {
        match self {
            Channel::Thread => "thread",
            Channel::Lock => "lock",
            Channel::Svc => "svc",
            Channel::Fs => "fs",
            Channel::Nvn => "nvn",
            Channel::Draw => "draw",
            Channel::Pipeline => "pipeline",
            Channel::Shader => "shader",
            Channel::Texture => "texture",
            Channel::Present => "present",
            Channel::Audio => "audio",
            Channel::Titles => "titles",
        }
    }

    /// Finds a channel by name. Case does not matter. `None` for an unknown name (and for `all`).
    pub fn from_name(name: &str) -> Option<Channel> {
        Channel::ALL
            .iter()
            .copied()
            .find(|c| c.name().eq_ignore_ascii_case(name))
    }
}

/// One word of the file: a name and whether it removes the channel.
struct Token<'a> {
    name: &'a str,
    remove: bool,
}

/// Splits the text into tokens. Comments are cut off, separators are commas and white space.
/// A leading byte order mark (some Windows editors write one) is skipped: it is not white space,
/// so it would otherwise make the first name unknown.
fn tokens(text: &str) -> impl Iterator<Item = Token<'_>> {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .flat_map(|line| line.split(|c: char| c == ',' || c.is_whitespace()))
        .filter(|w| !w.is_empty())
        .filter_map(|w| match w.strip_prefix('-') {
            Some("") => None,
            Some(rest) => Some(Token {
                name: rest,
                remove: true,
            }),
            None => Some(Token {
                name: w,
                remove: false,
            }),
        })
}

/// The bits a name stands for: one channel, all of them for `all`, or `None` if unknown.
fn bits_of(name: &str) -> Option<u32> {
    if name.eq_ignore_ascii_case("all") {
        return Some(Channel::ALL_MASK);
    }
    Channel::from_name(name).map(Channel::bit)
}

/// Turns the text of the channel file into a mask. The second value is the number of unknown names.
pub fn parse_mask(text: &str) -> (u32, usize) {
    let mut mask = 0u32;
    let mut unknown = 0usize;
    for t in tokens(text) {
        match bits_of(t.name) {
            Some(bits) if t.remove => mask &= !bits,
            Some(bits) => mask |= bits,
            None => unknown += 1,
        }
    }
    (mask, unknown)
}

/// The names in the text that are not channels, in file order (a leading `-` is not part of the name).
/// The loader logs them so that a typo in the file is visible.
pub fn unknown_names(text: &str) -> impl Iterator<Item = &str> {
    tokens(text)
        .filter(|t| bits_of(t.name).is_none())
        .map(|t| t.name)
}
