//! Unreal Engine 4 family profile.
//!
//! UE4 titles on Switch rely heavily on virtual/alias address-space reservations
//! (e.g. Octopath Traveler / Octopath Traveler II), requiring the physical heap
//! ceiling to shrink so the virtual/alias pool fits within the budget.

use kanso_abi::EngineFamily;

use crate::evidence::Fact;
use crate::layers::PartialProfile;

/// The engine ids of nxkit's title modules that this family covers. nxkit's `unreal` is Unreal Engine 4 and 5.
pub const NXKIT_ENGINES: &[&str] = &["unreal"];

/// Engine-level profile truths shared by Unreal Engine 4 titles.
pub const PROFILE: PartialProfile = PartialProfile {
    engine_family: Some(EngineFamily::UnrealEngine4),
    shrink_heap_for_phys_mb: Some(Fact::unverified(
        4096,
        "seen on Octopath Traveler and Octopath Traveler II only, and no device log is named for it. A run of a \
         third Unreal game with and without the limit checks it",
    )),
    ..PartialProfile::EMPTY
};
