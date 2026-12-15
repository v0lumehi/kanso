//! Layered partial profile representation and pure composition.
//!
//! Precedence order from highest to lowest:
//! `Title -> EngineFamily -> GraphicsApi -> CoreDefault`.
//!
//! `None` in any [`PartialProfile`] field means "no opinion" and falls through
//! cleanly to the next lower layer.

use kanso_abi::{EngineFamily, GraphicsApi, RuntimeProfile};

use crate::evidence::{Evidence, Fact};

/// A partial runtime profile where `None` means "no opinion".
///
/// `graphics_api` and `engine_family` say what the game is. The other fields say how the loader treats it, and each
/// carries its [`Evidence`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PartialProfile {
    pub graphics_api: Option<GraphicsApi>,
    pub engine_family: Option<EngineFamily>,
    pub pin_default_core0: Option<Fact<bool>>,
    pub vk_unaligned_stride_fix: Option<Fact<bool>>,
    pub shrink_heap_for_phys_mb: Option<Fact<u32>>,
    pub stock_fps: Option<Fact<u16>>,
    /// Arguments the game reads as its host command line (`nn::os::GetHostArgv`), without the program name.
    pub host_args: Option<Fact<&'static str>>,
    /// On Switch 2, report the console's process memory total (`total_mem_bytes - program`)
    /// before `SetHeapSize` so titles that subtract a fixed VAM reserve fit their static heaps.
    pub s2_full_process_total: Option<Fact<bool>>,
}

impl PartialProfile {
    /// An empty partial profile with no opinions on any field.
    pub const EMPTY: Self = Self {
        graphics_api: None,
        engine_family: None,
        pin_default_core0: None,
        vk_unaligned_stride_fix: None,
        shrink_heap_for_phys_mb: None,
        stock_fps: None,
        host_args: None,
        s2_full_process_total: None,
    };
}

/// The layer that answered.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Layer {
    Title,
    Engine,
    Graphics,
    Core,
}

impl Layer {
    pub const fn name(self) -> &'static str {
        match self {
            Layer::Title => "title",
            Layer::Engine => "engine",
            Layer::Graphics => "graphics",
            Layer::Core => "core",
        }
    }
}

/// A resolved value and where it came from. `from` is `None` when no layer has an opinion: the value is then the
/// built-in zero (`false`, `0` or the empty text).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Sourced<T> {
    pub value: T,
    pub from: Option<(Layer, Evidence)>,
}

/// A resolved profile with the source of every behaviour value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Explained {
    pub graphics_api: GraphicsApi,
    pub engine_family: EngineFamily,
    pub pin_default_core0: Sourced<bool>,
    pub vk_unaligned_stride_fix: Sourced<bool>,
    pub shrink_heap_for_phys_mb: Sourced<u32>,
    pub stock_fps: Sourced<u16>,
    /// Not part of [`RuntimeProfile`]: the loader reads it from here before the game starts.
    pub host_args: Sourced<&'static str>,
    /// Not part of [`RuntimeProfile`]: the loader reads it before `SetHeapSize`.
    pub s2_full_process_total: Sourced<bool>,
}

impl Explained {
    /// The values alone, as the loader reads them.
    pub const fn profile(&self) -> RuntimeProfile {
        RuntimeProfile {
            graphics_api: self.graphics_api,
            engine_family: self.engine_family,
            pin_default_core0: self.pin_default_core0.value,
            vk_unaligned_stride_fix: self.vk_unaligned_stride_fix.value,
            shrink_heap_for_phys_mb: self.shrink_heap_for_phys_mb.value,
            stock_fps: self.stock_fps.value,
        }
    }
}

/// The first layer with an opinion on `$field`, from the title down, or `$zero` from no layer.
macro_rules! first_opinion {
    ($field:ident, $zero:expr, $(($layer:expr, $profile:expr)),+ $(,)?) => {
        'found: {
            $(
                if let Some(fact) = $profile.$field {
                    break 'found Sourced {
                        value: fact.value,
                        from: Some(($layer, fact.evidence)),
                    };
                }
            )+
            Sourced {
                value: $zero,
                from: None,
            }
        }
    };
}

/// The first layer that names `$field`, from the title down.
macro_rules! first_identity {
    ($field:ident, $unknown:expr, $($profile:expr),+ $(,)?) => {
        'found: {
            $(
                if let Some(v) = $profile.$field {
                    break 'found v;
                }
            )+
            $unknown
        }
    };
}

/// Compose `Title -> EngineFamily -> GraphicsApi -> CoreDefault` and keep the source of every value.
pub const fn explain_layers(
    title: PartialProfile,
    family: PartialProfile,
    api: PartialProfile,
    core_default: PartialProfile,
) -> Explained {
    macro_rules! behaviour {
        ($field:ident, $zero:expr) => {
            first_opinion!(
                $field,
                $zero,
                (Layer::Title, title),
                (Layer::Engine, family),
                (Layer::Graphics, api),
                (Layer::Core, core_default),
            )
        };
    }
    Explained {
        graphics_api: first_identity!(graphics_api, GraphicsApi::Unknown, title, family, api, core_default),
        engine_family: first_identity!(engine_family, EngineFamily::Unknown, title, family, api, core_default),
        pin_default_core0: behaviour!(pin_default_core0, false),
        vk_unaligned_stride_fix: behaviour!(vk_unaligned_stride_fix, false),
        shrink_heap_for_phys_mb: behaviour!(shrink_heap_for_phys_mb, 0),
        stock_fps: behaviour!(stock_fps, 0),
        host_args: behaviour!(host_args, ""),
        s2_full_process_total: behaviour!(s2_full_process_total, false),
    }
}

/// Compose `Title -> EngineFamily -> GraphicsApi` with an explicit `CoreDefault` fallback.
pub const fn compose_with_default(
    title: PartialProfile,
    family: PartialProfile,
    api: PartialProfile,
    core_default: PartialProfile,
) -> RuntimeProfile {
    explain_layers(title, family, api, core_default).profile()
}

/// Compose `Title -> EngineFamily -> GraphicsApi`, falling back to `RuntimeProfile::default()`.
pub const fn compose(title: PartialProfile, family: PartialProfile, api: PartialProfile) -> RuntimeProfile {
    compose_with_default(title, family, api, PartialProfile::EMPTY)
}
