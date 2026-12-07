//! Engine-family profiles (`EngineFamily -> PartialProfile`).
//!
//! Each family module captures only the truths inherent to that engine family;
//! game-specific overrides live in [`crate::titles`]. A family depends on no other
//! family and on no title, and it names the engine ids of nxkit's title modules
//! that it covers (`NXKIT_ENGINES`), so a fact of the family holds for every game
//! of the engine. Kanso has a family only for an engine it holds a fact about.

pub mod gamefreak;
pub mod hagi;
pub mod monogame;
pub mod supergiant;
pub mod ue4;
pub mod unity;

use kanso_abi::{EngineFamily, GraphicsApi};

use crate::evidence::Fact;
use crate::layers::PartialProfile;

/// Switch 2 native family profile (no Switch 1 core-0 pinning or compat quirks).
const SWITCH2_NATIVE: PartialProfile = PartialProfile {
    engine_family: Some(EngineFamily::Switch2Native),
    graphics_api: Some(GraphicsApi::Switch2Native),
    pin_default_core0: Some(Fact::carried_over(false)),
    vk_unaligned_stride_fix: Some(Fact::carried_over(false)),
    shrink_heap_for_phys_mb: Some(Fact::carried_over(0)),
    ..PartialProfile::EMPTY
};

/// Return the engine-family layer profile for `family`.
pub const fn for_family(family: EngineFamily) -> PartialProfile {
    match family {
        EngineFamily::Unknown => PartialProfile::EMPTY,
        EngineFamily::UnrealEngine4 => ue4::PROFILE,
        EngineFamily::Hagi => hagi::PROFILE,
        EngineFamily::Unity => unity::PROFILE,
        EngineFamily::Supergiant => supergiant::PROFILE,
        EngineFamily::GameFreak => gamefreak::PROFILE,
        EngineFamily::Monogame => monogame::PROFILE,
        EngineFamily::Switch2Native => SWITCH2_NATIVE,
    }
}

/// The families that cover engine ids of nxkit's title modules.
const NXKIT_FAMILIES: &[(EngineFamily, &[&str])] = &[
    (EngineFamily::UnrealEngine4, ue4::NXKIT_ENGINES),
    (EngineFamily::Hagi, hagi::NXKIT_ENGINES),
    (EngineFamily::Unity, unity::NXKIT_ENGINES),
    (EngineFamily::Supergiant, supergiant::NXKIT_ENGINES),
    (EngineFamily::GameFreak, gamefreak::NXKIT_ENGINES),
    (EngineFamily::Monogame, monogame::NXKIT_ENGINES),
];

const fn same_id(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The Kanso family that covers the nxkit engine id `id`, or `Unknown` when Kanso holds no fact about that engine.
pub const fn from_nxkit_engine(id: &str) -> EngineFamily {
    let mut f = 0;
    while f < NXKIT_FAMILIES.len() {
        let (family, ids) = NXKIT_FAMILIES[f];
        let mut i = 0;
        while i < ids.len() {
            if same_id(ids[i], id) {
                return family;
            }
            i += 1;
        }
        f += 1;
    }
    EngineFamily::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nxkit_titles::NXKIT_TITLES;

    #[test]
    fn every_engine_id_of_a_family_is_one_nxkit_uses_and_no_two_families_share_one() {
        let mut seen: [&str; 32] = [""; 32];
        let mut n = 0;
        for (family, ids) in NXKIT_FAMILIES {
            assert!(!ids.is_empty(), "{family:?} names no nxkit engine");
            for id in *ids {
                assert!(
                    NXKIT_TITLES.iter().any(|t| t.engine == *id),
                    "no nxkit title module names the engine `{id}` ({family:?}): renamed in nxkit?"
                );
                assert!(!seen[..n].contains(id), "`{id}` is in two families");
                seen[n] = id;
                n += 1;
                assert_eq!(from_nxkit_engine(id), *family);
                assert_eq!(for_family(*family).engine_family, Some(*family));
            }
        }
        assert_eq!(from_nxkit_engine("no-such-engine"), EngineFamily::Unknown);
        assert_eq!(from_nxkit_engine("unrea"), EngineFamily::Unknown);
    }
}
