//! Game Freak engine family profile.
//!
//! Game Freak Switch titles (both pre-Trinity and Trinity) rely on Switch 1 single-core default pinning.

use kanso_abi::EngineFamily;

use crate::evidence::Fact;
use crate::layers::PartialProfile;

/// The engine ids of nxkit's title modules that this family covers. nxkit splits Game Freak's engines: `gamefreak`
/// (Pokémon: Let's Go) and `trinity` (Pokémon Sword and later). Kanso holds the same one fact for both.
pub const NXKIT_ENGINES: &[&str] = &["gamefreak", "trinity"];

/// Engine-level profile truths shared by Game Freak titles.
pub const PROFILE: PartialProfile = PartialProfile {
    engine_family: Some(EngineFamily::GameFreak),
    pin_default_core0: Some(Fact::carried_over(true)),
    ..PartialProfile::EMPTY
};
