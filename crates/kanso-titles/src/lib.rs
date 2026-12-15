//! Title and engine-family catalog for Kanso (`domain` layer).
//!
//! Resolves per-title [`RuntimeProfile`] values via a four-layer precedence stack:
//! `Title -> EngineFamily -> GraphicsApi -> CoreDefault`.

#![cfg_attr(target_os = "none", no_std)]

pub mod api;
pub mod catalog;
pub mod engine;
pub mod evidence;
pub mod families;
pub mod graphics;
pub mod layers;
pub mod nxkit;
pub mod nxkit_titles;
pub mod titles;

pub use api::{detect, graphics_api, nxkit_lookup};
pub use catalog::{explain_profile, is_switch2_title_id, resolve_profile};
pub use engine::{engine_family, nxkit_engine};
pub use evidence::{Evidence, Fact};
pub use kanso_abi::{api_name, family_name, EngineFamily, GraphicsApi, RuntimeProfile};
pub use layers::{compose, compose_with_default, Explained, Layer, PartialProfile, Sourced};
pub use nxkit::NxkitTitle;
pub use titles::{lookup, TitleEntry, KNOWN_TITLES};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_title_beats_family_beats_api_beats_default() {
        let api = PartialProfile {
            graphics_api: Some(GraphicsApi::Vulkan),
            engine_family: Some(EngineFamily::Unknown),
            pin_default_core0: Some(Fact::carried_over(false)),
            vk_unaligned_stride_fix: Some(Fact::carried_over(false)),
            shrink_heap_for_phys_mb: Some(Fact::carried_over(1024)),
            stock_fps: Some(Fact::carried_over(30)),
            host_args: None,
            s2_full_process_total: None,
        };
        let family = PartialProfile {
            graphics_api: Some(GraphicsApi::Nvn),
            engine_family: Some(EngineFamily::UnrealEngine4),
            pin_default_core0: Some(Fact::carried_over(true)),
            shrink_heap_for_phys_mb: Some(Fact::carried_over(4096)),
            ..PartialProfile::EMPTY
        };
        let title = PartialProfile {
            stock_fps: Some(Fact::carried_over(60)),
            pin_default_core0: Some(Fact::carried_over(false)),
            ..PartialProfile::EMPTY
        };

        let resolved = compose(title, family, api);
        assert_eq!(resolved.graphics_api, GraphicsApi::Nvn);
        assert_eq!(resolved.engine_family, EngineFamily::UnrealEngine4);
        assert!(!resolved.pin_default_core0);
        assert!(!resolved.vk_unaligned_stride_fix);
        assert_eq!(resolved.shrink_heap_for_phys_mb, 4096);
        assert_eq!(resolved.stock_fps, 60);
    }

    #[test]
    fn empty_layers_fall_through_to_core_default() {
        let bare = compose(PartialProfile::EMPTY, PartialProfile::EMPTY, PartialProfile::EMPTY);
        assert_eq!(bare, RuntimeProfile::default());

        let core_s1 = PartialProfile { pin_default_core0: Some(Fact::carried_over(true)), ..PartialProfile::EMPTY };
        let with_core = compose_with_default(
            PartialProfile::EMPTY,
            PartialProfile::EMPTY,
            graphics::for_api(GraphicsApi::Vulkan),
            core_s1,
        );
        assert_eq!(with_core.graphics_api, GraphicsApi::Vulkan);
        assert_eq!(with_core.engine_family, EngineFamily::Unknown);
        assert!(with_core.pin_default_core0);
        assert!(!with_core.vk_unaligned_stride_fix);
        assert_eq!(with_core.shrink_heap_for_phys_mb, 0);
        assert_eq!(with_core.stock_fps, 0);
    }

    #[test]
    fn api_layer_overrides_core_default_when_family_and_title_are_silent() {
        let core_s1 = PartialProfile { pin_default_core0: Some(Fact::carried_over(true)), ..PartialProfile::EMPTY };
        let resolved = compose_with_default(
            PartialProfile::EMPTY,
            PartialProfile::EMPTY,
            graphics::for_api(GraphicsApi::Switch2Native),
            core_s1,
        );
        assert_eq!(resolved.graphics_api, GraphicsApi::Switch2Native);
        assert!(!resolved.pin_default_core0);
    }

    #[test]
    fn resolves_octopath_traveler_and_octopath_ii() {
        for tid in [0x0100_57d0_0649_2000u64, 0x0100_a350_1946_e000u64] {
            let p = resolve_profile(tid, false);
            assert_eq!(p.engine_family, EngineFamily::UnrealEngine4);
            assert_eq!(p.graphics_api, GraphicsApi::Nvn);
            assert_eq!(p.shrink_heap_for_phys_mb, 4096);
            assert!(p.pin_default_core0);
            assert!(!p.vk_unaligned_stride_fix);
            assert_eq!(p.stock_fps, 0);
        }
    }

    #[test]
    fn resolves_super_mario_galaxy() {
        let p = resolve_profile(0x0100_99c0_22b9_6000, false);
        assert_eq!(p.engine_family, EngineFamily::Hagi);
        assert_eq!(p.graphics_api, GraphicsApi::Vulkan);
        assert!(p.pin_default_core0);
        assert!(p.vk_unaligned_stride_fix);
        assert_eq!(p.shrink_heap_for_phys_mb, 0);
        assert_eq!(p.stock_fps, 0);
    }

    #[test]
    fn resolves_hades() {
        let p = resolve_profile(0x0100_5350_1297_4000, false);
        assert_eq!(p.engine_family, EngineFamily::Supergiant);
        assert_eq!(p.graphics_api, GraphicsApi::Vulkan);
        assert_eq!(p.stock_fps, 60);
        assert!(p.pin_default_core0);
        assert!(!p.vk_unaligned_stride_fix);
        assert_eq!(p.shrink_heap_for_phys_mb, 0);
    }

    #[test]
    fn resolves_celeste_and_gamefreak_titles() {
        let celeste = resolve_profile(0x0100_2b30_028f_6000, false);
        assert_eq!(celeste.engine_family, EngineFamily::Monogame);
        assert_eq!(celeste.graphics_api, GraphicsApi::Nvn);
        assert!(celeste.pin_default_core0);

        for tid in [0x0100_abf0_0896_8000u64, 0x0100_a3d0_08c5_c000u64] {
            let pk = resolve_profile(tid, false);
            assert_eq!(pk.engine_family, EngineFamily::GameFreak);
            assert_eq!(pk.graphics_api, GraphicsApi::Nvn);
            assert!(pk.pin_default_core0);
        }
    }

    #[test]
    fn resolves_unknown_switch1_with_core0_pin_invariant() {
        let p = resolve_profile(0x0100_dead_beef_0000, false);
        assert_eq!(p.engine_family, EngineFamily::Unknown);
        assert_eq!(p.graphics_api, GraphicsApi::Unknown);
        assert!(p.pin_default_core0);
        assert!(!p.vk_unaligned_stride_fix);
        assert_eq!(p.shrink_heap_for_phys_mb, 0);
        assert_eq!(p.stock_fps, 0);
    }

    #[test]
    fn resolves_switch2_titles_by_prefix_or_flag() {
        let by_prefix = resolve_profile(0x0400_a3a0_1ee4_c000, false);
        assert_eq!(by_prefix.engine_family, EngineFamily::Switch2Native);
        assert_eq!(by_prefix.graphics_api, GraphicsApi::Switch2Native);
        assert!(!by_prefix.pin_default_core0);
        assert!(!by_prefix.vk_unaligned_stride_fix);
        assert_eq!(by_prefix.shrink_heap_for_phys_mb, 0);

        let by_flag = resolve_profile(0x0100_dead_beef_0000, true);
        assert_eq!(by_flag, by_prefix);
    }

    #[test]
    fn known_titles_have_unique_ids_and_nonempty_names() {
        for (i, a) in KNOWN_TITLES.iter().enumerate() {
            assert!(!a.name.is_empty());
            assert_ne!(a.title_id, 0);
            for b in &KNOWN_TITLES[i + 1..] {
                assert_ne!(a.title_id, b.title_id);
            }
        }
    }

    #[test]
    fn family_modules_expose_expected_engine_truths() {
        let unity = families::for_family(EngineFamily::Unity);
        assert_eq!(unity.engine_family, Some(EngineFamily::Unity));
        assert_eq!(unity.pin_default_core0.map(|f| f.value), Some(true));

        let ue4 = families::for_family(EngineFamily::UnrealEngine4);
        assert_eq!(ue4.shrink_heap_for_phys_mb.map(|f| f.value), Some(4096));

        let hagi = families::for_family(EngineFamily::Hagi);
        assert_eq!(hagi.graphics_api, None, "the API is a title fact, not an engine fact");
        assert_eq!(hagi.pin_default_core0.map(|f| f.value), Some(true));
        assert_eq!(hagi.vk_unaligned_stride_fix.map(|f| f.value), Some(true));
    }

    #[test]
    fn a_family_fact_holds_for_a_game_kanso_has_no_entry_for() {
        // Any nxkit `unreal` title that is not in KNOWN_TITLES.
        let t = nxkit_titles::NXKIT_TITLES
            .iter()
            .find(|t| t.engine == "unreal" && lookup(t.title_id).is_none())
            .expect("nxkit knows Unreal games Kanso has no entry for");
        let p = resolve_profile(t.title_id, false);
        assert_eq!(p.engine_family, EngineFamily::UnrealEngine4, "{}", t.name);
        assert_eq!(p.graphics_api, t.api);
        assert_eq!(p.shrink_heap_for_phys_mb, resolve_profile(0x0100_a350_1946_e000, false).shrink_heap_for_phys_mb);
    }

    #[test]
    fn the_host_arguments_are_a_fact_of_the_one_title_they_were_seen_on() {
        let octo2 = explain_profile(0x0100_a350_1946_e000, false);
        assert_eq!(octo2.host_args.value, "-nothreadtimeout");
        let (layer, evidence) = octo2.host_args.from.expect("the title states it");
        assert_eq!(layer, Layer::Title);
        assert_eq!(evidence.kind(), "recorded");
        // The other game of the same engine family gets none.
        let octo1 = explain_profile(0x0100_57d0_0649_2000, false);
        assert_eq!(octo1.engine_family, octo2.engine_family);
        assert_eq!(octo1.host_args.value, "");

        let hades = explain_profile(0x0100_5350_1297_4000, false);
        assert_eq!(hades.host_args.value, "");
        assert_eq!(hades.host_args.from, None);
        let unknown = explain_profile(0x0100_ffff_ffff_f000, false);
        assert_eq!(unknown.host_args.value, "");
    }

    #[test]
    fn every_value_names_its_layer_and_its_evidence() {
        let hades = explain_profile(0x0100_5350_1297_4000, false);
        assert_eq!(hades.stock_fps.value, 60);
        assert!(matches!(hades.stock_fps.from, Some((Layer::Title, _))));
        assert!(matches!(hades.pin_default_core0.from, Some((Layer::Core, _))));
        assert_eq!(hades.shrink_heap_for_phys_mb.from, None, "no layer has an opinion");
        assert_eq!(hades.profile(), resolve_profile(0x0100_5350_1297_4000, false));

        let octo2 = explain_profile(0x0100_a350_1946_e000, false);
        let (layer, evidence) = octo2.shrink_heap_for_phys_mb.from.expect("the family states it");
        assert_eq!(layer, Layer::Engine);
        assert_eq!(evidence.kind(), "unverified");
        assert!(matches!(octo2.vk_unaligned_stride_fix.from, Some((Layer::Graphics, _))));

        let galaxy = explain_profile(0x0100_99c0_22b9_6000, false);
        assert!(matches!(galaxy.pin_default_core0.from, Some((Layer::Engine, _))));
        assert!(galaxy.vk_unaligned_stride_fix.value);
    }

    /// The rule of the layers, checked on the source text: a family depends on no other family and on no title, and
    /// a title depends on no family. So a fact has one place, and a layer can change without the others.
    #[test]
    fn a_family_knows_no_title_and_no_other_family_and_a_title_knows_no_family() {
        let families: [(&str, &str); 6] = [
            ("gamefreak", include_str!("families/gamefreak.rs")),
            ("hagi", include_str!("families/hagi.rs")),
            ("monogame", include_str!("families/monogame.rs")),
            ("supergiant", include_str!("families/supergiant.rs")),
            ("ue4", include_str!("families/ue4.rs")),
            ("unity", include_str!("families/unity.rs")),
        ];
        let code = |src: &str| -> String {
            src.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n")
        };
        for (name, src) in families {
            let src = code(src);
            for banned in
                ["crate::titles", "KNOWN_TITLES", "TitleEntry", "super::", "crate::families", "title_id", "0x0100"]
            {
                assert!(!src.contains(banned), "families/{name}.rs names `{banned}`");
            }
            for (other, _) in families {
                assert!(
                    other == name || !src.contains(&format!("{other}::")),
                    "families/{name}.rs names the family `{other}`"
                );
            }
        }
        let titles = code(include_str!("titles.rs"));
        for banned in ["crate::families", "families::", "EngineFamily::"] {
            // A title may state `engine_family` only as an override of nxkit's answer, and none does today.
            assert!(!titles.contains(banned), "titles.rs names `{banned}`");
        }
    }

    #[test]
    fn oot_s2_full_process_total_keeps_switch2_native_profile() {
        let oot = explain_profile(0x0400_4860_24de_c000, true);
        assert_eq!(oot.engine_family, EngineFamily::Switch2Native);
        assert_eq!(oot.graphics_api, GraphicsApi::Switch2Native);
        assert!(oot.s2_full_process_total.value);
        let (layer, evidence) = oot.s2_full_process_total.from.expect("OoT overrides s2_full_process_total");
        assert_eq!(layer, Layer::Title);
        assert_eq!(evidence.kind(), "recorded");

        let few = explain_profile(0x0400_7ef0_1f8a_e000, true);
        assert!(!few.s2_full_process_total.value);
        assert_eq!(few.s2_full_process_total.from, None);
    }
}
