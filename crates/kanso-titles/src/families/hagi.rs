//! NERD Hagi Wii emulation layer family profile.
//!
//! Hagi titles (e.g. Super Mario Galaxy) require core-0 default affinity
//! pinning and emit unaligned vertex buffer strides that need
//! the Vulkan unaligned stride fixup.

use kanso_abi::EngineFamily;

use crate::evidence::Fact;
use crate::layers::PartialProfile;

/// The engine ids of nxkit's title modules that this family covers.
pub const NXKIT_ENGINES: &[&str] = &["hagi"];

/// Engine-level profile truths shared by Hagi titles.
pub const PROFILE: PartialProfile = PartialProfile {
    engine_family: Some(EngineFamily::Hagi),
    pin_default_core0: Some(Fact::carried_over(true)),
    vk_unaligned_stride_fix: Some(Fact::carried_over(true)),
    ..PartialProfile::EMPTY
};
