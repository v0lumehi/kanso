//! What a game's graphics API means for the user, before anything is built.
//!
//! The API comes from `kanso-titles` (nxkit's title modules plus Kanso's own
//! titles). For a game neither knows, nxb reads it from the game's code during
//! the build and refuses a non-NVN game with `(found <api>)`; that answer is
//! parsed here too, so the user always sees the same plain message.

use std::path::Path;

pub use kanso_titles::GraphicsApi;

use crate::classifier::{canonical_base_tid, classify_path, extract_title_id};
use crate::recomp::collect_game_packages;

/// The game an input folder holds and the API Kanso knows for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputGraphics {
    pub title_id: String,
    pub name: String,
    pub api: GraphicsApi,
}

/// The API Kanso knows for a title ID in hex (an update's ID maps to its base game).
pub fn api_for_tid_hex(tid_hex: &str) -> GraphicsApi {
    u64::from_str_radix(&canonical_base_tid(tid_hex), 16)
        .map(kanso_titles::graphics_api)
        .unwrap_or(GraphicsApi::Unknown)
}

/// The title and API of the game in a build input folder (folder name first, then its packages).
pub fn input_graphics(input: &Path) -> Option<InputGraphics> {
    let from_dir = input
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|n| extract_title_id(n).map(|t| (t, crate::classifier::clean_display_title(n))));
    let found = from_dir.or_else(|| {
        collect_game_packages(input).into_iter().find_map(|pkg| {
            let item = classify_path(&pkg);
            item.title_id.map(|t| (t, item.clean_title))
        })
    })?;
    let (tid, fallback_name) = found;
    let base = canonical_base_tid(&tid);
    let name = u64::from_str_radix(&base, 16)
        .ok()
        .and_then(kanso_titles::nxkit_lookup)
        .map(|(_, n)| n.to_string())
        .unwrap_or(fallback_name);
    Some(InputGraphics {
        api: api_for_tid_hex(&base),
        title_id: base,
        name,
    })
}

/// A short label for a badge.
pub fn api_label(api: GraphicsApi) -> &'static str {
    match api {
        GraphicsApi::Nvn => "NVN",
        GraphicsApi::Vulkan => "Vulkan",
        GraphicsApi::OpenGl => "OpenGL",
        GraphicsApi::Switch2Native => "Switch 2",
        GraphicsApi::Unknown => "API ?",
    }
}

/// `true` when the Switch 2 shader build applies to a game on `api`. An unknown game is
/// built, and nxb reads its API from the code.
pub fn needs_shader_pack(api: GraphicsApi) -> bool {
    matches!(api, GraphicsApi::Nvn | GraphicsApi::Unknown)
}

/// What the user does with a game on `api`, in one plain sentence.
pub fn api_guidance(api: GraphicsApi, name: &str) -> String {
    match api {
        GraphicsApi::Nvn => format!(
            "{name} renders with NVN. Kanso recompiles its shaders for Switch 2: build the shader pack here."
        ),
        GraphicsApi::Vulkan => format!(
            "{name} renders with Vulkan. It runs on Switch 2 without a shader pack: transfer it directly in the Transfer tab."
        ),
        GraphicsApi::OpenGl => format!(
            "{name} renders with OpenGL. Kanso cannot run OpenGL games yet, so there is nothing to build or transfer."
        ),
        GraphicsApi::Switch2Native => format!(
            "{name} is a Switch 2 game. It runs natively: transfer it directly in the Transfer tab."
        ),
        GraphicsApi::Unknown => format!(
            "Kanso has no entry for {name}. The build reads the graphics API from the game's code and tells you what it found."
        ),
    }
}

/// The API nxb names when it refuses a non-NVN game:
/// `unsupported: --platform switch2 requires an NVN title (found vulkan)`.
pub fn api_from_nxb_refusal(tail: &[String]) -> Option<GraphicsApi> {
    tail.iter().find_map(|line| {
        let low = line.to_ascii_lowercase();
        if !low.contains("requires an nvn title") {
            return None;
        }
        let rest = &low[low.find("(found ")? + "(found ".len()..];
        let api = &rest[..rest.find(')')?];
        Some(match api.trim() {
            "vulkan" => GraphicsApi::Vulkan,
            "opengl" => GraphicsApi::OpenGl,
            "nvn" => GraphicsApi::Nvn,
            _ => GraphicsApi::Unknown,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_titles_map_to_their_api() {
        assert_eq!(api_for_tid_hex("0100535012974000"), GraphicsApi::Vulkan); // Hades
        assert_eq!(api_for_tid_hex("0100A3501946E800"), GraphicsApi::Nvn); // Octopath II update
        assert_eq!(api_for_tid_hex("0100cd801ce5e000"), GraphicsApi::OpenGl); // Balatro
        assert_eq!(
            api_for_tid_hex("0400a3a01ee4c000"),
            GraphicsApi::Switch2Native
        );
        assert_eq!(api_for_tid_hex("0100deadbeef0000"), GraphicsApi::Unknown);
        assert_eq!(api_for_tid_hex("nope"), GraphicsApi::Unknown);
    }

    #[test]
    fn input_folder_name_gives_title_and_api() {
        let dir = std::env::temp_dir().join(format!("kanso-gfx-{}", std::process::id()));
        let input = dir.join("Balatro [0100CD801CE5E000]");
        std::fs::create_dir_all(&input).unwrap();
        let g = input_graphics(&input).unwrap();
        assert_eq!(g.title_id, "0100cd801ce5e000");
        assert_eq!(g.name, "Balatro");
        assert_eq!(g.api, GraphicsApi::OpenGl);
        assert!(!needs_shader_pack(g.api));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nxb_refusal_names_the_api() {
        let line = |s: &str| vec![s.to_string()];
        assert_eq!(
            api_from_nxb_refusal(&line(
                "nxb: error: unsupported: --platform switch2 requires an NVN title (found vulkan)"
            )),
            Some(GraphicsApi::Vulkan)
        );
        assert_eq!(
            api_from_nxb_refusal(&line(
                "unsupported: --platform switch2 requires an NVN title (found opengl)"
            )),
            Some(GraphicsApi::OpenGl)
        );
        assert_eq!(api_from_nxb_refusal(&line("nxb: error: other")), None);
    }

    #[test]
    fn guidance_never_asks_the_user_what_the_game_uses() {
        for api in [
            GraphicsApi::Nvn,
            GraphicsApi::Vulkan,
            GraphicsApi::OpenGl,
            GraphicsApi::Switch2Native,
            GraphicsApi::Unknown,
        ] {
            let msg = api_guidance(api, "Game");
            assert!(!msg.to_ascii_lowercase().contains("if this game"), "{msg}");
        }
    }
}
