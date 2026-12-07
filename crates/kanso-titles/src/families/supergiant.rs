//! Supergiant Games engine family profile.

use kanso_abi::EngineFamily;

use crate::layers::PartialProfile;

/// The engine ids of nxkit's title modules that this family covers.
pub const NXKIT_ENGINES: &[&str] = &["supergiant"];

/// Engine-level profile truths shared by Supergiant Games titles.
pub const PROFILE: PartialProfile = PartialProfile {
    engine_family: Some(EngineFamily::Supergiant),
    ..PartialProfile::EMPTY
};
