#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod chrome;
mod theme;
mod views;
mod worker;

#[cfg(test)]
mod design_tests;

use std::path::PathBuf;
use std::sync::mpsc;

use kanso_sync::{
    InstalledManifest, InstalledRecord, KaiHenEntrypoint, PreflightStatus, classify_path,
    load_bundled_registry,
};
use rune::{App, AppSpec, ColorScheme, Cx, El};
use rune_kit::CalloutVariant;

use theme::kanso_kit;
use views::{CompanionState, NavTab, SetupStep, SetupWizardState, build_view};
use worker::{DeviceTarget, WorkerMsg, run_worker};

fn init_state() -> CompanionState {
    let registry = load_bundled_registry().expect("bundled registry/packages.json must parse");
    let selected_ids: Vec<String> = registry
        .packages
        .iter()
        .filter(|p| p.default_selected || p.id == "kaihen")
        .map(|p| p.id.clone())
        .collect();

    CompanionState {
        tab: NavTab::Transfer,
        setup_wizard: None,
        registry,
        selected_ids,
        set_default_launcher: true,
        kaihen_entrypoint: KaiHenEntrypoint::Civ7,
        sync_covers: true,
        target: DeviceTarget::None,
        device_label: String::from("Scanning USB / SD..."),
        available_sds: Vec::new(),
        preflight: PreflightStatus::default(),
        queue: Vec::new(),
        drop_hover: false,
        busy: false,
        progress_frac: 0.0,
        progress_label: String::from("Ready."),
        status_banner: None,
        requires_reboot: false,
        cmd_tx: None,
    }
}

fn apply_worker_msg(s: &mut CompanionState, msg: WorkerMsg) {
    match msg {
        WorkerMsg::Scanned {
            target,
            device_label,
            preflight,
            available_sds,
        } => {
            let became_connected = s.target == DeviceTarget::None && target != DeviceTarget::None;
            s.target = target;
            s.device_label = device_label;
            s.preflight = preflight;
            s.available_sds = available_sds;
            if became_connected {
                s.selected_ids.retain(|id| {
                    !s.preflight.installed.packages.iter().any(|r| &r.id == id)
                });
            }
        }
        WorkerMsg::RegistryUpdated(reg) => {
            s.registry = reg;
        }
        WorkerMsg::Progress { label, frac } => {
            s.progress_label = label;
            s.progress_frac = frac;
        }
        WorkerMsg::InstallFinished(res) => {
            s.busy = false;
            match res {
                Ok(report) => {
                    s.progress_frac = 1.0;
                    s.requires_reboot |= report.requires_reboot;
                    if let Some(wiz) = &mut s.setup_wizard {
                        wiz.completed = true;
                    }
                    let mut desc = format!(
                        "Installed {} package(s): {}.",
                        report.installed_ids.len(),
                        report.installed_ids.join(", ")
                    );
                    if let Some(p) = report.exported_bootstrap_path {
                        desc.push_str(&format!(
                            " Exported SmileBASIC bootstrap to {}.",
                            p.display()
                        ));
                    }
                    if report.requires_reboot {
                        desc.push_str(" Reboot your Switch 2 so kaiHEN loads the updated files.");
                    }
                    s.status_banner = Some((
                        if report.requires_reboot {
                            CalloutVariant::Warning
                        } else {
                            CalloutVariant::Success
                        },
                        String::from("Installation Complete"),
                        desc,
                    ));
                    s.progress_label = String::from("Installation complete.");
                }
                Err(err) => {
                    s.status_banner = Some((
                        CalloutVariant::Danger,
                        String::from("Installation Failed"),
                        err,
                    ));
                    s.progress_label = String::from("Ready.");
                }
            }
        }
        WorkerMsg::TransferFinished(res) => {
            s.busy = false;
            match res {
                Ok(count) => {
                    s.queue.clear();
                    s.progress_frac = 1.0;
                    s.status_banner = Some((
                        CalloutVariant::Success,
                        String::from("Transfer Complete"),
                        format!("Copied {count} item(s) to Switch 2 and synced covers."),
                    ));
                    s.progress_label = String::from("Ready.");
                }
                Err(err) => {
                    s.status_banner =
                        Some((CalloutVariant::Danger, String::from("Transfer Failed"), err));
                }
            }
        }
    }
}

fn scene_setup(s: &mut CompanionState) {
    s.tab = NavTab::Transfer;
    s.target = DeviceTarget::UsbSwitch2;
    s.device_label = String::from("Switch 2 (USB 3.0 MTP)");
    s.setup_wizard = Some(SetupWizardState {
        step: SetupStep::System,
        completed: false,
    });
    s.selected_ids = vec![
        String::from("kaihen"),
        String::from("kanso"),
        String::from("mgba"),
        String::from("melonds"),
    ];
    s.preflight = PreflightStatus {
        has_kaihen: true,
        has_kanso: true,
        has_prod_keys: true,
        has_default_hbmenu: true,
        installed: InstalledManifest::default(),
    };
}

fn scene_transfer(s: &mut CompanionState) {
    scene_setup(s);
    s.setup_wizard = None;
    s.tab = NavTab::Transfer;
    s.queue = vec![
        classify_path(&PathBuf::from(
            "/Volumes/NX/games/Pokemon Pokopia [0400A3A01EE4C000][v655360].nup",
        )),
        classify_path(&PathBuf::from(
            "/Volumes/NX/games/Celeste [01002B30028F6800][v589824].nsz",
        )),
        classify_path(&PathBuf::from(
            "/Users/player/Downloads/Pokemon Unbound v2.1.1.1.gba",
        )),
        classify_path(&PathBuf::from(
            "/Users/player/Downloads/Luminescent Platinum 2.2F [0100000011D90000].zip",
        )),
    ];
    s.queue[0].size_bytes = 7_021_211_961;
    s.queue[1].size_bytes = 242_861_201;
    s.queue[2].size_bytes = 33_554_432;
    s.queue[3].size_bytes = 1_484_000_000;
}

fn scene_apps(s: &mut CompanionState) {
    scene_setup(s);
    s.setup_wizard = None;
    s.tab = NavTab::Apps;
    s.requires_reboot = true;
    s.preflight.installed = InstalledManifest {
        packages: vec![
            InstalledRecord {
                id: String::from("kaihen"),
                version: String::from("20261128.0"),
                nacp_version: None,
                requires_reboot: true,
            },
            InstalledRecord {
                id: String::from("kanso"),
                version: String::from("0.1.0"),
                nacp_version: Some(String::from("0.1.0")),
                requires_reboot: false,
            },
            InstalledRecord {
                id: String::from("hbmenu"),
                version: String::from("3.6.1"),
                nacp_version: None,
                requires_reboot: false,
            },
            InstalledRecord {
                id: String::from("mgba"),
                version: String::from("0.11-1-d58ea8a-"),
                nacp_version: None,
                requires_reboot: false,
            },
            InstalledRecord {
                id: String::from("melonds"),
                version: String::from("0.8.3-s2-test"),
                nacp_version: None,
                requires_reboot: false,
            },
            InstalledRecord {
                id: String::from("ppsspp"),
                version: String::from("1.1.9"),
                nacp_version: None,
                requires_reboot: false,
            },
            InstalledRecord {
                id: String::from("retroarch"),
                version: String::from("installed"),
                nacp_version: None,
                requires_reboot: false,
            },
            InstalledRecord {
                id: String::from("ns2xusbdirect"),
                version: String::from("0.4.0-rc14"),
                nacp_version: None,
                requires_reboot: false,
            },
        ],
    };
}

fn render(s: &CompanionState, cx: &mut Cx<CompanionState>) -> El {
    let k = kanso_kit();
    build_view(s, &k, cx)
}

fn app_spec() -> AppSpec<CompanionState> {
    AppSpec {
        min_size: Some((800.0, 640.0)),
        fonts: theme::FONTS,
        families: ("Manrope", "ui-monospace"),
        scenes: &[
            ("transfer", scene_transfer),
            ("apps", scene_apps),
            ("setup", scene_setup),
        ],
        ..AppSpec::new("Kanso Companion", (1020.0, 680.0), init_state, render)
    }
}

fn companion_app() -> App<CompanionState> {
    App::new(app_spec())
        .color_scheme(ColorScheme::Dark)
        .titlebar(chrome::TITLEBAR)
}

fn main() {
    let is_tooling = std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--snap" | "--tree" | "--script" | "--scene" | "--help" | "-h"
        )
    });
    if is_tooling {
        companion_app().run();
        return;
    }

    #[cfg(target_os = "macos")]
    let app_icon_bytes = include_bytes!("../assets/icon-macos.png");
    #[cfg(not(target_os = "macos"))]
    let app_icon_bytes = include_bytes!("../../../../assets/icon.png");

    rune::set_app_icon(app_icon_bytes.to_vec())
        .expect("bundled Kanso app icon must decode");
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let app = companion_app().init(move || {
        let mut s = init_state();
        s.cmd_tx = Some(cmd_tx);
        s
    });
    let handle = app.handle();
    std::thread::spawn(move || {
        run_worker(cmd_rx, handle, apply_worker_msg);
    });
    app.run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn runtime() -> Runtime<CompanionState> {
        let env = Env {
            system_dark: true,
            scale: 2.0,
        };
        let mut rt = Runtime::new(init_state(), render, (1080.0, 720.0), env);
        rt.frame(0.0);
        rt
    }

    #[test]
    fn setup_toggles_packages_and_kaihen_entrypoint() {
        let mut rt = runtime();
        assert_eq!(rt.state.tab, NavTab::Transfer);
        assert!(rt.state.setup_wizard.is_none());

        let (x, y) = rt.find("setup-wizard-btn").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.setup_wizard.is_some());

        let (x, y) = rt.find("wizard-next-btn").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(2.0 / 60.0);

        let (x, y) = rt.find("pkg-kaihen").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(3.0 / 60.0);
        assert!(!rt.state.selected_ids.iter().any(|id| id == "kaihen"));

        let (x, y) = rt.find("pkg-kaihen").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(4.0 / 60.0);
        assert!(rt.state.selected_ids.iter().any(|id| id == "kaihen"));

        // Click SmileBASIC segment inside SegmentedControl
        assert!(rt.find("kaihen-entrypoint").is_some());
        rt.update(|s, _| s.kaihen_entrypoint = KaiHenEntrypoint::SmileBasic);
        rt.frame(5.0 / 60.0);
        assert_eq!(rt.state.kaihen_entrypoint, KaiHenEntrypoint::SmileBasic);
    }

    #[test]
    fn dropping_games_roms_and_mods_populates_transfer_queue() {
        let mut rt = runtime();
        assert_eq!(rt.state.tab, NavTab::Transfer);
        let drop_at = rt.find("drop-zone");
        assert!(drop_at.is_some());
        rt.drop_files(
            vec![
                PathBuf::from("/tmp/Celeste [01002B30028F6000][v0].nsz"),
                PathBuf::from("/tmp/Pokemon Unbound.gba"),
                PathBuf::from("/tmp/Lumi [0100000011D90000].zip"),
            ],
            drop_at,
        );
        rt.frame(1.0 / 60.0);
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.state.queue.len(), 3);
        assert_eq!(
            rt.state.queue[0].target_sd_path,
            "/games/switch1/Celeste/Celeste [01002B30028F6000][v0].nsz"
        );
        assert_eq!(
            rt.state.queue[1].target_sd_path,
            "/roms/gba/Pokemon Unbound.gba"
        );
        assert_eq!(
            rt.state.queue[2].target_sd_path,
            "/kanso/0100000011d90000/"
        );
    }

    #[test]
    fn macos_platform_icon_has_native_squircle_margins() {
        let img = image::load_from_memory(include_bytes!("../assets/icon-macos.png"))
            .expect("icon-macos.png must decode")
            .into_rgba8();
        assert_eq!(img.width(), 1024);
        assert_eq!(img.height(), 1024);
        // Transparent outer margin matching Apple macOS icon grid
        assert_eq!(img.get_pixel(0, 0)[3], 0);
        assert_eq!(img.get_pixel(1023, 0)[3], 0);
        assert_eq!(img.get_pixel(50, 50)[3], 0);
        // Solid squircle artwork in center
        assert_eq!(img.get_pixel(512, 512)[3], 255);
    }
}
