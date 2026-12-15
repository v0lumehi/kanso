//! Declarative table of known Switch 1 and Switch 2 titles.
//!
//! Each entry declares only the title's identity and what is true for this one
//! game, on top of its engine family and graphics API. A title names no family:
//! its engine and API come from nxkit's title modules ([`crate::nxkit`]). For a
//! game nxkit does not know, or where Kanso disagrees, the entry states
//! `engine_family` or `graphics_api` in `overrides`.

use crate::evidence::{Evidence, Fact};
use crate::layers::PartialProfile;

/// Declarative metadata and title-layer overrides for a known title.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TitleEntry {
    pub title_id: u64,
    pub name: &'static str,
    pub overrides: PartialProfile,
}

/// Unreal ends the process on purpose when its game thread shows no life for 25 s. `-nothreadtimeout` keeps that
/// detector from starting. It does not make a slow load faster: the loader's heartbeat still shows a load that
/// never ends.
///
/// The argument is a fact of this title and not of the engine family, as in nxkit. It goes in front of the engine's
/// own command line, and an Unreal executable that takes its project from the first argument would not start with
/// it. A second Unreal game that ends in the same way is the reason to move it to the family, after a look at that
/// game's start code.
const OCTO2_NO_HANG_DETECTOR: Evidence = Evidence::Recorded {
    source: "nxkit titles/games/0100A3501946E000/src/lib.rs at fa6c203b: the detector ended the game during the \
             first load, and the argument keeps it from starting. Kanso device log of 2026-12-07: the game ended \
             25 s after its last present. The game's start code puts the host arguments in front of \
             rom:/UE4CommandLine.txt and finds its project without the first argument",
    read: "2026-12-07",
};

const ACNH_STOCK_30FPS: Evidence = Evidence::Recorded {
    source: "kanso-loader run acnh-83 (2026-12-13): nvnWindowInitialize sets interval=2 (30 FPS fixed-timestep); \
             presenting at 60 Hz ran game logic at 2x speed",
    read: "2026-12-13",
};

const OOT_S2_FULL_PROCESS_TOTAL: Evidence = Evidence::Recorded {
    source:
        "kanso-loader runs oot-wd3 & oot-bringup5 (2026-12-15) and Product.Nin_Ounce_NVN2.HeapDef.byml: \
             OoT requires 6125 MiB inside SetHeapSize plus a fixed 2802 MiB VirtualAddressMemory reserve; \
             reporting process total before SetHeapSize avoids Foliage sead::ExpHeap NULL dereference at main+0x2c00854",
    read: "2026-12-15",
};

/// Static table of known titles.
pub const KNOWN_TITLES: &[TitleEntry] = &[
    TitleEntry { title_id: 0x0100_57d0_0649_2000, name: "Octopath Traveler", overrides: PartialProfile::EMPTY },
    TitleEntry {
        title_id: 0x0100_6f80_0232_6000,
        name: "Animal Crossing: New Horizons",
        overrides: PartialProfile { stock_fps: Some(Fact::new(30, ACNH_STOCK_30FPS)), ..PartialProfile::EMPTY },
    },
    TitleEntry {
        title_id: 0x0100_a350_1946_e000,
        name: "Octopath Traveler II",
        overrides: PartialProfile {
            host_args: Some(Fact::new("-nothreadtimeout", OCTO2_NO_HANG_DETECTOR)),
            ..PartialProfile::EMPTY
        },
    },
    TitleEntry { title_id: 0x0100_99c0_22b9_6000, name: "Super Mario Galaxy", overrides: PartialProfile::EMPTY },
    TitleEntry {
        title_id: 0x0100_5350_1297_4000,
        name: "Hades",
        overrides: PartialProfile { stock_fps: Some(Fact::carried_over(60)), ..PartialProfile::EMPTY },
    },
    TitleEntry { title_id: 0x0100_2b30_028f_6000, name: "Celeste", overrides: PartialProfile::EMPTY },
    TitleEntry { title_id: 0x0100_abf0_0896_8000, name: "Pokemon Sword", overrides: PartialProfile::EMPTY },
    TitleEntry { title_id: 0x0100_a3d0_08c5_c000, name: "Pokemon Scarlet", overrides: PartialProfile::EMPTY },
    TitleEntry {
        title_id: 0x0400_4860_24de_c000,
        name: "The Legend of Zelda: Ocarina of Time",
        overrides: PartialProfile {
            s2_full_process_total: Some(Fact::new(true, OOT_S2_FULL_PROCESS_TOTAL)),
            ..PartialProfile::EMPTY
        },
    },
];

/// Look up a known title entry by its 64-bit title ID.
pub const fn lookup(title_id: u64) -> Option<&'static TitleEntry> {
    let mut i = 0;
    while i < KNOWN_TITLES.len() {
        if KNOWN_TITLES[i].title_id == title_id {
            return Some(&KNOWN_TITLES[i]);
        }
        i += 1;
    }
    None
}
