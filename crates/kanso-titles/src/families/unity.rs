//! Unity engine family profile.
//!
//! Switch 1 Unity builds (including Unity 2018 `ThreadedStreamBuffer` render
//! workers) require safe core-0 default pinning to avoid cross-core render
//! stream stalls.

use kanso_abi::EngineFamily;

use crate::evidence::Fact;
use crate::layers::PartialProfile;

/// The engine ids of nxkit's title modules that this family covers.
pub const NXKIT_ENGINES: &[&str] = &["unity"];

/// Engine-level profile truths shared by Unity titles.
pub const PROFILE: PartialProfile = PartialProfile {
    engine_family: Some(EngineFamily::Unity),
    pin_default_core0: Some(Fact::carried_over(true)),
    ..PartialProfile::EMPTY
};
