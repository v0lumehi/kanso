//! Graphics-API layer defaults (`GraphicsApi -> PartialProfile`).

use kanso_abi::GraphicsApi;

use crate::evidence::Fact;
use crate::layers::PartialProfile;

/// Return the graphics-API layer defaults for `api`.
///
/// Only facts inherent to the graphics backend itself belong here;
/// engine and title quirks belong in higher layers.
pub const fn for_api(api: GraphicsApi) -> PartialProfile {
    match api {
        GraphicsApi::Nvn => PartialProfile {
            graphics_api: Some(GraphicsApi::Nvn),
            vk_unaligned_stride_fix: Some(Fact::carried_over(false)),
            ..PartialProfile::EMPTY
        },
        GraphicsApi::Vulkan => PartialProfile {
            graphics_api: Some(GraphicsApi::Vulkan),
            ..PartialProfile::EMPTY
        },
        GraphicsApi::Switch2Native => PartialProfile {
            graphics_api: Some(GraphicsApi::Switch2Native),
            pin_default_core0: Some(Fact::carried_over(false)),
            vk_unaligned_stride_fix: Some(Fact::carried_over(false)),
            shrink_heap_for_phys_mb: Some(Fact::carried_over(0)),
            ..PartialProfile::EMPTY
        },
        GraphicsApi::OpenGl => PartialProfile {
            graphics_api: Some(GraphicsApi::OpenGl),
            ..PartialProfile::EMPTY
        },
        GraphicsApi::Unknown => PartialProfile::EMPTY,
    }
}
