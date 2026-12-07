//! Profile resolution composing `Title -> EngineFamily -> GraphicsApi -> CoreDefault`.

use kanso_abi::{EngineFamily, GraphicsApi, RuntimeProfile};

use crate::api;
use crate::engine;
use crate::evidence::Fact;
use crate::families;
use crate::graphics;
use crate::layers::{explain_layers, Explained, PartialProfile};
use crate::titles;

/// Returns `true` when `title_id` carries the Switch 2 native `0x04...` prefix.
pub const fn is_switch2_title_id(title_id: u64) -> bool {
    (title_id >> 56) == 0x04
}

/// Core default layer for Switch 1 vs Switch 2 execution.
///
/// Switch 1 unknown/compat titles keep `pin_default_core0 = true` as a safe
/// single-core invariant.
const fn core_default(is_switch2: bool) -> PartialProfile {
    PartialProfile {
        pin_default_core0: Some(Fact::carried_over(!is_switch2)),
        ..PartialProfile::EMPTY
    }
}

/// Resolve the runtime profile for `title_id` and keep the layer and the evidence of every value.
///
/// A title Kanso has no entry for still gets its engine family and graphics API from nxkit's title modules, so a
/// family fact holds for every game of the engine and not only for the games in [`titles::KNOWN_TITLES`].
pub const fn explain_profile(title_id: u64, is_switch2: bool) -> Explained {
    let s2 = is_switch2 || is_switch2_title_id(title_id);
    let known = titles::lookup(title_id);
    if known.is_none() && s2 {
        return explain_layers(
            PartialProfile::EMPTY,
            families::for_family(EngineFamily::Switch2Native),
            graphics::for_api(GraphicsApi::Switch2Native),
            core_default(true),
        );
    }
    let title_layer = match known {
        Some(entry) => entry.overrides,
        None => PartialProfile::EMPTY,
    };
    explain_layers(
        title_layer,
        families::for_family(engine::engine_family(title_id)),
        graphics::for_api(api::graphics_api(title_id)),
        core_default(s2),
    )
}

/// Resolve the runtime profile for `title_id` by composing
/// `Title -> EngineFamily -> GraphicsApi -> CoreDefault`.
pub const fn resolve_profile(title_id: u64, is_switch2: bool) -> RuntimeProfile {
    explain_profile(title_id, is_switch2).profile()
}
