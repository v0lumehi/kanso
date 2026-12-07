//! The engine family of a title: one answer for the loader and the Companion.
//!
//! It comes from, in order: a Kanso title override, the engine id of nxkit's title module mapped to a Kanso family
//! ([`families::from_nxkit_engine`]), and otherwise [`EngineFamily::Unknown`]. Kanso has a family only for an engine
//! it holds a fact about, so most of nxkit's engine ids map to `Unknown`; [`nxkit_engine`] still names them.

use kanso_abi::EngineFamily;

use crate::families;
use crate::nxkit;
use crate::titles;

/// The engine id nxkit's title module names for `title_id`, for example `unreal`.
pub const fn nxkit_engine(title_id: u64) -> Option<&'static str> {
    match nxkit::lookup(title_id) {
        Some(t) => Some(t.engine),
        None => None,
    }
}

/// The engine family Kanso knows for `title_id` without looking at the game's code.
pub const fn engine_family(title_id: u64) -> EngineFamily {
    if let Some(entry) = titles::lookup(title_id) {
        if let Some(family) = entry.overrides.engine_family {
            return family;
        }
    }
    match nxkit_engine(title_id) {
        Some(id) => families::from_nxkit_engine(id),
        None => EngineFamily::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nxkit_titles::NXKIT_TITLES;

    #[test]
    fn families_come_from_nxkit_engine_ids() {
        assert_eq!(nxkit_engine(0x0100_a350_1946_e000), Some("unreal"));
        assert_eq!(
            engine_family(0x0100_a350_1946_e000),
            EngineFamily::UnrealEngine4
        );
        assert_eq!(engine_family(0x0100_99c0_22b9_6000), EngineFamily::Hagi);
        assert_eq!(engine_family(0x0100_0000_11d9_0000), EngineFamily::Unity); // Pokémon Brilliant Diamond
        assert_eq!(nxkit_engine(0x0100_abf0_0896_8000), Some("trinity")); // Pokémon Sword
        assert_eq!(
            engine_family(0x0100_abf0_0896_8000),
            EngineFamily::GameFreak
        );
        assert_eq!(nxkit_engine(0x0100_dead_beef_0000), None);
        assert_eq!(engine_family(0x0100_dead_beef_0000), EngineFamily::Unknown);
    }

    #[test]
    fn an_engine_without_a_kanso_family_keeps_its_nxkit_id() {
        let t = NXKIT_TITLES
            .iter()
            .find(|t| families::from_nxkit_engine(t.engine) == EngineFamily::Unknown)
            .expect("nxkit names engines Kanso has no family for");
        assert_eq!(engine_family(t.title_id), EngineFamily::Unknown);
        assert_eq!(nxkit_engine(t.title_id), Some(t.engine));
    }
}
