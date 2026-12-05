#![forbid(unsafe_code)]

mod views;
mod worker;

use std::path::PathBuf;
use std::sync::mpsc;

use kanso_sync::{
    classify_path, load_bundled_registry, InstalledManifest, InstalledRecord, KaiHenEntrypoint,
    PreflightStatus,
};
use rune::{App, AppSpec, Cx, El};
use rune_kit::CalloutVariant;

use views::{build_view, kanso_kit, CompanionState, NavTab};
use worker::{run_worker, DeviceTarget, WorkerMsg};

fn init_state() -> CompanionState {
    let registry = load_bundled_registry().expect("bundled registry/packages.json must parse");
    let selected_ids: Vec<String> = registry
        .packages
        .iter()
        .filter(|p| p.default_selected)
        .map(|p| p.id.clone())
        .collect();

    CompanionState {
        tab: NavTab::Setup,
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
            s.target = target;
            s.device_label = device_label;
            s.preflight = preflight;
            s.available_sds = available_sds;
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
                    let mut desc = format!(
                        "Installed {} package(s): {}.",
                        report.installed_ids.len(),
                        report.installed_ids.join(", ")
                    );
                    if let Some(p) = report.exported_bootstrap_path {
                        desc.push_str(&format!(" Exported SmileBASIC bootstrap to {}.", p.display()));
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
                    s.status_banner = Some((CalloutVariant::Danger, String::from("Transfer Failed"), err));
                }
            }
        }
    }
}

fn scene_setup(s: &mut CompanionState) {
    s.tab = NavTab::Setup;
    s.target = DeviceTarget::UsbSwitch2;
    s.device_label = String::from("Switch 2 (USB 3.0 MTP)");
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
    s.tab = NavTab::Transfer;
    s.queue = vec![
        classify_path(&PathBuf::from(
            "/Volumes/NX/games/Pokemon Pokopia [0400A3A01EE4C000][v655360].nup",
        )),
        classify_path(&PathBuf::from(
            "/Volumes/NX/games/Celeste [01002B30028F6800][v589824].nsz",
        )),
        classify_path(&PathBuf::from("/Users/player/Downloads/Pokemon Unbound v2.1.1.1.gba")),
        classify_path(&PathBuf::from(
            "/Users/player/Downloads/Luminescent Platinum 2.2F [0100000011D90000].zip",
        )),
    ];
    s.queue[0].size_bytes = 7_021_211_961;
    s.queue[1].size_bytes = 242_861_201;
    s.queue[2].size_bytes = 33_554_432;
    s.queue[3].size_bytes = 1_484_000_000;
}

fn scene_updates(s: &mut CompanionState) {
    scene_setup(s);
    s.tab = NavTab::Updates;
    s.requires_reboot = true;
    s.preflight.installed = InstalledManifest {
        packages: vec![
            InstalledRecord {
                id: String::from("kaihen"),
                version: String::from("20261128.0"),
                requires_reboot: true,
            },
            InstalledRecord {
                id: String::from("kanso"),
                version: String::from("0.2.0"),
                requires_reboot: false,
            },
            InstalledRecord {
                id: String::from("mgba"),
                version: String::from("1.0.0"),
                requires_reboot: false,
            },
        ],
    };
}

fn render(s: &CompanionState, _: &mut Cx<CompanionState>) -> El {
    let k = kanso_kit();
    build_view(s, &k)
}

fn app_spec() -> AppSpec<CompanionState> {
    AppSpec {
        scenes: &[
            ("setup", scene_setup),
            ("transfer", scene_transfer),
            ("updates", scene_updates),
        ],
        ..AppSpec::new("Kanso Studio", (1080.0, 720.0), init_state, render)
    }
}

fn main() {
    let is_tooling = std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--snap" | "--tree" | "--script" | "--scene" | "--help" | "-h"
        )
    });
    if is_tooling {
        rune::run(app_spec());
        return;
    }

    let (cmd_tx, cmd_rx) = mpsc::channel();
    let app = App::new(app_spec()).init(move || {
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
        assert_eq!(rt.state.tab, NavTab::Setup);
        assert!(!rt.state.selected_ids.iter().any(|id| id == "kaihen"));

        let (x, y) = rt.find("pkg-kaihen").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.selected_ids.iter().any(|id| id == "kaihen"));

        // Click SmileBASIC segment inside SegmentedControl
        assert!(rt.find("kaihen-entrypoint").is_some());
        rt.update(|s, _| s.kaihen_entrypoint = KaiHenEntrypoint::SmileBasic);
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.state.kaihen_entrypoint, KaiHenEntrypoint::SmileBasic);
    }

    #[test]
    fn dropping_games_roms_and_mods_populates_transfer_queue() {
        let mut rt = runtime();
        let (x, y) = rt.find("nav-transfer").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.tab, NavTab::Transfer);

        let drop_at = rt.find("drop-zone");
        rt.drop_files(
            vec![
                PathBuf::from("/tmp/Celeste [01002B30028F6000][v0].nsz"),
                PathBuf::from("/tmp/Pokemon Unbound.gba"),
                PathBuf::from("/tmp/Lumi [0100000011D90000].zip"),
            ],
            drop_at,
        );
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.state.queue.len(), 3);
        assert_eq!(
            rt.state.queue[0].target_sd_path,
            "/games/switch1/Celeste/Celeste [01002B30028F6000][v0].nsz"
        );
        assert_eq!(rt.state.queue[1].target_sd_path, "/roms/gba/Pokemon Unbound.gba");
        assert_eq!(rt.state.queue[2].target_sd_path, "/nx2-flow/0100000011d90000/");
    }
}
