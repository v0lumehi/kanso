//! The graphics API of a title: one answer for the loader and the Companion.
//!
//! The API is a fact of the title, not of its engine. It comes from, in order:
//! a Switch 2 title ID (`0x04…`), a Kanso title override, nxkit's title modules
//! ([`crate::nxkit_titles`]), and otherwise [`GraphicsApi::Unknown`]; an unknown
//! game is then read from its code with [`detect`].

use kanso_abi::GraphicsApi;

use crate::catalog::is_switch2_title_id;
use crate::nxkit;
use crate::titles;

/// The nxkit title module entry for `title_id`, as `(graphics API, name)`.
pub const fn nxkit_lookup(title_id: u64) -> Option<(GraphicsApi, &'static str)> {
    match nxkit::lookup(title_id) {
        Some(t) => Some((t.api, t.name)),
        None => None,
    }
}

/// The graphics API Kanso knows for `title_id` without looking at the game's code.
pub const fn graphics_api(title_id: u64) -> GraphicsApi {
    if is_switch2_title_id(title_id) {
        return GraphicsApi::Switch2Native;
    }
    if let Some(entry) = titles::lookup(title_id) {
        if let Some(api) = entry.overrides.graphics_api {
            return api;
        }
    }
    match nxkit_lookup(title_id) {
        Some((api, _)) => api,
        None => GraphicsApi::Unknown,
    }
}

/// The API a game asks for by name, from the read-only data of its code modules
/// (`main`, `subsdk*`, `sdk`, decompressed). A game on NVN carries
/// `nvnBootstrapLoader`, a game on Vulkan `vkCreateInstance`, a game on OpenGL
/// `eglGetProcAddress` or `glGetString`. The same rule as nxkit's build.
pub fn detect<'a>(modules: impl IntoIterator<Item = &'a [u8]> + Clone) -> GraphicsApi {
    let has = |needle: &[u8]| {
        modules
            .clone()
            .into_iter()
            .any(|d| d.windows(needle.len()).any(|w| w == needle))
    };
    if has(b"nvnBootstrapLoader\0") {
        GraphicsApi::Nvn
    } else if has(b"vkCreateInstance\0") {
        GraphicsApi::Vulkan
    } else if has(b"eglGetProcAddress\0") || has(b"glGetString\0") {
        GraphicsApi::OpenGl
    } else {
        GraphicsApi::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nxkit_lookup_gives_the_api_and_the_name() {
        assert_eq!(
            nxkit_lookup(0x0100_a350_1946_e000),
            Some((GraphicsApi::Nvn, "OCTOPATH TRAVELER II"))
        );
        assert_eq!(nxkit_lookup(0x0100_dead_beef_0000), None);
    }

    #[test]
    fn known_titles_agree_with_nxkit() {
        assert_eq!(graphics_api(0x0100_5350_1297_4000), GraphicsApi::Vulkan); // Hades
        assert_eq!(graphics_api(0x0100_99c0_22b9_6000), GraphicsApi::Vulkan); // Super Mario Galaxy
        assert_eq!(graphics_api(0x0100_cd80_1ce5_e000), GraphicsApi::OpenGl); // Balatro
        assert_eq!(graphics_api(0x0100_a350_1946_e000), GraphicsApi::Nvn); // Octopath Traveler II
        assert_eq!(
            graphics_api(0x0400_a3a0_1ee4_c000),
            GraphicsApi::Switch2Native
        );
        assert_eq!(graphics_api(0x0100_dead_beef_0000), GraphicsApi::Unknown);
        for t in titles::KNOWN_TITLES {
            assert_ne!(graphics_api(t.title_id), GraphicsApi::Unknown, "{}", t.name);
        }
    }

    #[test]
    fn detect_reads_the_api_names() {
        let one = |s: &'static [u8]| [s];
        assert_eq!(detect(one(b"x\0nvnBootstrapLoader\0")), GraphicsApi::Nvn);
        assert_eq!(detect(one(b"vkCreateInstance\0")), GraphicsApi::Vulkan);
        assert_eq!(detect(one(b"eglGetProcAddress\0")), GraphicsApi::OpenGl);
        assert_eq!(detect(one(b"glGetString\0")), GraphicsApi::OpenGl);
        assert_eq!(detect(one(b"vkCreateInstanceX")), GraphicsApi::Unknown);
        let both: [&[u8]; 2] = [b"vkCreateInstance\0", b"nvnBootstrapLoader\0"];
        assert_eq!(detect(both), GraphicsApi::Nvn);
    }
}
