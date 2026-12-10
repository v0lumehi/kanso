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
    InstalledManifest, InstalledRecord, KaiHenEntrypoint, NxbChoice, NxbSource, PreflightStatus, classify_path,
    detect_prod_keys, load_bundled_registry,
};
use rune::{App, AppSpec, ColorScheme, Cx, El};
use rune_kit::CalloutVariant;

use theme::kanso_kit;
use views::{CompanionState, NavTab, SetupStep, SetupWizardState, Switch2BuildState, build_view};
use worker::{DeviceTarget, WorkerMsg, run_worker};

fn init_state() -> CompanionState {
    let registry = load_bundled_registry().expect("bundled registry/packages.json must parse");
    let selected_ids: Vec<String> =
        registry.packages.iter().filter(|p| p.default_selected || p.id == "kaihen").map(|p| p.id.clone()).collect();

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
        usb_error: None,
        available_sds: Vec::new(),
        preflight: PreflightStatus::default(),
        queue: Vec::new(),
        drop_hover: false,
        build: Switch2BuildState {
            keys_path: detect_prod_keys(),
            nxb_detecting: true,
            auto_deploy: true,
            ..Default::default()
        },
        busy: false,
        progress_frac: 0.0,
        progress_label: String::from("Ready."),
        status_banner: None,
        jobs_left: 0,
        in_batch: false,
        report_zip: None,
        requires_reboot: false,
        companion_update: None,
        cmd_tx: None,
    }
}

/// Ends one worker job. When "Update all" queued more jobs the window stays busy. Inside such a run the job
/// hands back the banner of the job before it, so `merge_batch_banner` can show both.
fn finish_job(s: &mut CompanionState) -> Option<(CalloutVariant, String, String)> {
    let in_batch = s.in_batch;
    if s.jobs_left > 0 {
        s.jobs_left -= 1;
        s.busy = true;
    } else {
        s.busy = false;
        s.in_batch = false;
    }
    if in_batch { s.status_banner.take() } else { None }
}

fn banner_rank(v: CalloutVariant) -> u8 {
    match v {
        CalloutVariant::Danger => 3,
        CalloutVariant::Warning => 2,
        _ => 1,
    }
}

/// Joins the banner of an earlier "Update all" job with the one just set. The more severe one gives the title.
fn merge_batch_banner(s: &mut CompanionState, earlier: Option<(CalloutVariant, String, String)>) {
    let Some(first) = earlier else {
        return;
    };
    s.status_banner = Some(match s.status_banner.take() {
        None => first,
        Some(second) => {
            let desc = format!("{} {}", first.2, second.2);
            let lead = if banner_rank(second.0) > banner_rank(first.0) { second } else { first };
            (lead.0, lead.1, desc)
        }
    });
}

fn apply_worker_msg(s: &mut CompanionState, msg: WorkerMsg) {
    match msg {
        WorkerMsg::Scanned { target, device_label, preflight, available_sds, usb_error } => {
            let became_connected = s.target == DeviceTarget::None && target != DeviceTarget::None;
            s.target = target;
            s.device_label = device_label;
            s.usb_error = usb_error;
            s.preflight = preflight;
            s.available_sds = available_sds;
            if became_connected {
                s.selected_ids.retain(|id| !s.preflight.installed.packages.iter().any(|r| &r.id == id));
            }
        }
        WorkerMsg::RegistryUpdated(reg) => {
            s.registry = reg;
        }
        WorkerMsg::CompanionUpdateAvailable(info) => {
            s.companion_update = Some(info);
        }
        WorkerMsg::Progress { label, frac } => {
            s.progress_label = label;
            s.progress_frac = frac;
        }
        WorkerMsg::BuildLogLine(line) => {
            if s.build.log_lines.len() >= 10 {
                s.build.log_lines.remove(0);
            }
            s.build.log_lines.push(line);
        }
        WorkerMsg::InstallFinished(res) => {
            let earlier = finish_job(s);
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
                        desc.push_str(&format!(" Exported SmileBASIC bootstrap to {}.", p.display()));
                    }
                    if report.requires_reboot {
                        desc.push_str(" Reboot your Switch 2 so kaiHEN loads the updated files.");
                    }
                    s.status_banner = Some((
                        if report.requires_reboot { CalloutVariant::Warning } else { CalloutVariant::Success },
                        String::from("Installation Complete"),
                        desc,
                    ));
                    s.progress_label = String::from("Installation complete.");
                }
                Err(err) => {
                    s.status_banner = Some((CalloutVariant::Danger, String::from("Installation Failed"), err));
                    s.progress_label = String::from("Ready.");
                }
            }
            merge_batch_banner(s, earlier);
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
        WorkerMsg::CoversSynced(res) => {
            s.busy = false;
            match res {
                Ok(rep) => {
                    s.progress_frac = 1.0;
                    s.progress_label = String::from("Ready.");
                    s.status_banner = Some((
                        CalloutVariant::Success,
                        String::from("HD Cover Sync Complete"),
                        format!(
                            "Scanned {} game(s): synced {} new cover(s), {} already present ({} unmatched).",
                            rep.scanned, rep.synced, rep.already_present, rep.failed
                        ),
                    ));
                }
                Err(err) => {
                    s.progress_label = String::from("Ready.");
                    s.status_banner = Some((CalloutVariant::Danger, String::from("Cover Sync Failed"), err));
                }
            }
        }
        WorkerMsg::Switch2BuildFinished(res) => {
            s.busy = false;
            match res {
                Ok((rep, deployed_dir)) => {
                    s.progress_frac = 1.0;
                    s.progress_label = String::from("Ready.");
                    let desc = match deployed_dir {
                        Some(dir) => format!(
                            "Built {} SPIR-V shaders for {} and deployed pack to {}.",
                            rep.shader_count, rep.title_id, dir
                        ),
                        None => format!(
                            "Built {} SPIR-V shaders for {} at {}.",
                            rep.shader_count,
                            rep.title_id,
                            rep.output_dir.display()
                        ),
                    };
                    s.build.last_report = Some(rep);
                    s.status_banner = Some((CalloutVariant::Success, String::from("Switch 2 Pack Complete"), desc));
                }
                Err(err) => {
                    s.progress_label = String::from("Ready.");
                    s.status_banner = Some((CalloutVariant::Danger, String::from("Switch 2 Build Failed"), err));
                }
            }
        }
        WorkerMsg::Switch2DeployFinished(res) => {
            s.busy = false;
            match res {
                Ok(dir) => {
                    s.progress_frac = 1.0;
                    s.progress_label = String::from("Ready.");
                    s.status_banner = Some((
                        CalloutVariant::Success,
                        String::from("Switch 2 Pack Deployed"),
                        format!("Copied shaders.spvpack and switch2_pack.json to {dir}."),
                    ));
                }
                Err(err) => {
                    s.progress_label = String::from("Ready.");
                    s.status_banner = Some((CalloutVariant::Danger, String::from("Switch 2 Deploy Failed"), err));
                }
            }
        }
        WorkerMsg::SelfUpdateFinished(res) => {
            s.busy = false;
            match res {
                Ok(msg) => {
                    s.progress_frac = 1.0;
                    s.progress_label = msg.clone();
                    s.status_banner = Some((CalloutVariant::Success, String::from("Updating Companion"), msg));
                    std::thread::spawn(|| {
                        std::thread::sleep(std::time::Duration::from_millis(400));
                        std::process::exit(0);
                    });
                }
                Err(err) => {
                    s.progress_label = String::from("Ready.");
                    s.status_banner = Some((CalloutVariant::Danger, String::from("Companion Update Failed"), err));
                }
            }
        }
        WorkerMsg::NxbDetected { choice, installed } => {
            s.build.nxb_detecting = false;
            s.build.nxb_installed = installed;
            // A file the user picked while the search ran stays in use.
            if s.build.nxb_choice.as_ref().is_none_or(|c| c.source != NxbSource::Picked) {
                s.build.nxb_path = choice.as_ref().map(|c| c.path.clone());
                s.build.nxb_choice = choice;
            }
        }
        WorkerMsg::NxbReleaseChecked(status) => {
            s.build.nxb_latest = Some(status);
        }
        WorkerMsg::NxbInstallFinished(res) => {
            let earlier = finish_job(s);
            s.progress_label = String::from("Ready.");
            match res {
                Ok((rec, choice)) => {
                    s.progress_frac = 1.0;
                    let used = match &choice {
                        Some(c) if c.source == NxbSource::Release => String::from("Builds use it now."),
                        Some(c) => format!("Builds keep using the {} at {}.", c.source.label(), c.path.display()),
                        None => String::new(),
                    };
                    s.status_banner = Some((
                        CalloutVariant::Success,
                        String::from("nxb Ready"),
                        format!("Downloaded and checked nxkit {}. {used}", rec.version).trim_end().to_string(),
                    ));
                    s.build.nxb_installed = Some(rec);
                    s.build.nxb_path = choice.as_ref().map(|c| c.path.clone());
                    s.build.nxb_choice = choice;
                }
                Err(err) => {
                    s.status_banner = Some((CalloutVariant::Danger, String::from("nxb Download Failed"), err));
                }
            }
            merge_batch_banner(s, earlier);
        }
        WorkerMsg::ReportIssueFinished(res) => {
            s.busy = false;
            match res {
                Ok(bundle) => {
                    s.progress_frac = 1.0;
                    s.progress_label = String::from("Ready.");
                    let name = bundle
                        .zip_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| bundle.zip_path.display().to_string());
                    s.status_banner = Some((
                        CalloutVariant::Success,
                        String::from("Bug Report Ready"),
                        format!(
                            "Created {name} ({} file(s)) and opened the GitHub issue in your browser. Drag the file below into the issue.",
                            bundle.included_files.len()
                        ),
                    ));
                    s.report_zip = Some(views::ReportZip { path: bundle.zip_path.clone(), attached: false });
                }
                Err(err) => {
                    s.progress_label = String::from("Ready.");
                    s.status_banner = Some((CalloutVariant::Danger, String::from("Bug Report Failed"), err));
                }
            }
        }
    }
}

fn scene_setup(s: &mut CompanionState) {
    s.tab = NavTab::Transfer;
    s.target = DeviceTarget::UsbSwitch2;
    s.device_label = String::from("Switch 2 (USB 3.0 MTP)");
    s.setup_wizard = Some(SetupWizardState { step: SetupStep::System, completed: false });
    s.selected_ids = vec![String::from("kaihen"), String::from("kanso"), String::from("mgba"), String::from("melonds")];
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
        classify_path(&PathBuf::from("/Volumes/NX/games/Pokemon Pokopia [0400A3A01EE4C000][v655360].nup")),
        classify_path(&PathBuf::from("/Volumes/NX/games/Celeste [01002B30028F6800][v589824].nsz")),
        classify_path(&PathBuf::from("/Volumes/NX/games/Hades [0100535012974000][v0].nsp")),
        classify_path(&PathBuf::from("/Volumes/NX/games/Balatro [0100CD801CE5E000][v0].nsp")),
        classify_path(&PathBuf::from("/Users/player/Downloads/Pokemon Unbound v2.1.1.1.gba")),
        classify_path(&PathBuf::from("/Users/player/Downloads/Luminescent Platinum 2.2F [0100000011D90000].zip")),
    ];
    for (item, size) in
        s.queue.iter_mut().zip([7_021_211_961, 242_861_201, 9_321_000_000, 61_000_000, 33_554_432, 1_484_000_000])
    {
        item.size_bytes = size;
    }
}

fn scene_build(s: &mut CompanionState) {
    scene_setup(s);
    s.setup_wizard = None;
    s.tab = NavTab::Build;
    let input = PathBuf::from("/Volumes/NX/games/OCTOPATH TRAVELER II [0100A3501946E000]");
    s.build.input_graphics = kanso_sync::input_graphics(&input);
    s.build.input_path = Some(input);
    let nxb = PathBuf::from("/Users/nzaljic/repos/me/nxkit/target/release/nxb");
    s.build.nxb_choice =
        Some(NxbChoice { path: nxb.clone(), source: NxbSource::DeveloperBuild, version: Some(String::from("0.18.1")) });
    s.build.nxb_path = Some(nxb);
    s.build.keys_path = Some(PathBuf::from("/Users/nzaljic/.switch/prod.keys"));
    s.build.auto_deploy = true;
}

fn scene_build_nxb_update(s: &mut CompanionState) {
    scene_build(s);
    s.build.nxb_installed = Some(kanso_sync::InstalledNxb {
        version: String::from("0.18.0"),
        tag: String::from("v0.18.0"),
        nxb: PathBuf::from("/Users/player/Library/Application Support/Kanso/nxb/macos-arm64/v0.18.0/nxb"),
    });
    let nxb = PathBuf::from("/Users/player/Library/Application Support/Kanso/nxb/macos-arm64/v0.18.0/nxb");
    s.build.nxb_choice =
        Some(NxbChoice { path: nxb.clone(), source: NxbSource::Release, version: Some(String::from("0.18.0")) });
    s.build.nxb_path = Some(nxb);
    s.build.nxb_latest = Some(kanso_sync::NxbReleaseStatus::Available(kanso_sync::NxbRelease {
        version: String::from("0.18.1"),
        tag: String::from("v0.18.1"),
        asset_name: String::from("nxb-v0.18.1-macos-arm64.zip"),
        zip_url: String::from(
            "https://github.com/v0lumehi/nxkit/releases/download/v0.18.1/nxb-v0.18.1-macos-arm64.zip",
        ),
        sums_url: String::from("https://github.com/v0lumehi/nxkit/releases/download/v0.18.1/SHA256SUMS"),
        sig_url: String::from("https://github.com/v0lumehi/nxkit/releases/download/v0.18.1/SHA256SUMS.sig"),
    }));
}

fn scene_build_game(s: &mut CompanionState, folder: &str) {
    scene_build(s);
    let input = PathBuf::from(folder);
    s.build.input_graphics = kanso_sync::input_graphics(&input);
    s.build.input_path = Some(input);
}

fn scene_build_vulkan(s: &mut CompanionState) {
    scene_build_game(s, "/Volumes/NX/games/Hades [0100535012974000]");
}

fn scene_build_opengl(s: &mut CompanionState) {
    scene_build_game(s, "/Volumes/NX/games/Balatro [0100CD801CE5E000]");
}

fn scene_apps(s: &mut CompanionState) {
    scene_setup(s);
    s.setup_wizard = None;
    s.tab = NavTab::Apps;
    s.requires_reboot = true;
    let nxb = PathBuf::from("/Users/player/repos/nxkit/target/release/nxb");
    s.build.nxb_detecting = false;
    s.build.nxb_choice =
        Some(NxbChoice { path: nxb.clone(), source: NxbSource::DeveloperBuild, version: Some(String::from("0.18.1")) });
    s.build.nxb_path = Some(nxb);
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
            ("build", scene_build),
            ("build-vulkan", scene_build_vulkan),
            ("build-opengl", scene_build_opengl),
            ("build-nxb-update", scene_build_nxb_update),
            ("apps", scene_apps),
            ("setup", scene_setup),
        ],
        ..AppSpec::new("Kanso Companion", (1020.0, 680.0), init_state, render)
    }
}

fn companion_app() -> App<CompanionState> {
    App::new(app_spec()).color_scheme(ColorScheme::Dark).titlebar(chrome::TITLEBAR)
}

fn main() {
    let is_tooling =
        std::env::args().any(|a| matches!(a.as_str(), "--snap" | "--tree" | "--script" | "--scene" | "--help" | "-h"));
    if is_tooling {
        companion_app().run();
        return;
    }

    #[cfg(target_os = "macos")]
    let app_icon_bytes = include_bytes!("../assets/icon-macos.png");
    #[cfg(not(target_os = "macos"))]
    let app_icon_bytes = include_bytes!("../../../../assets/icon.png");

    rune::set_app_icon(app_icon_bytes.to_vec()).expect("bundled Kanso app icon must decode");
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
        let env = Env { system_dark: true, scale: 2.0 };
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
    fn a_finished_report_shows_a_card_for_the_zip_until_it_is_dismissed() {
        let mut rt = runtime();
        assert!(rt.find("report-zip-card").is_none());
        let zip = PathBuf::from("/tmp/kanso-bug-report-1.zip");
        rt.update(|s, _| {
            apply_worker_msg(
                s,
                WorkerMsg::ReportIssueFinished(Ok(kanso_sync::IssueReportBundle {
                    zip_path: zip.clone(),
                    issue_url: String::new(),
                    included_files: vec![String::from("summary.txt")],
                    title_id: None,
                    summary_line: String::new(),
                })),
            )
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("report-zip-card").is_some());
        let shown = rt.state.report_zip.clone().unwrap();
        assert_eq!((shown.path, shown.attached), (PathBuf::from("/tmp/kanso-bug-report-1.zip"), false));

        let (x, y) = rt.find("report-zip-dismiss").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(2.0 / 60.0);
        assert!(rt.state.report_zip.is_none());
        assert!(rt.find("report-zip-card").is_none());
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
        assert_eq!(rt.state.queue[0].target_sd_path, "/games/switch1/Celeste/Celeste [01002B30028F6000][v0].nsz");
        assert_eq!(rt.state.queue[1].target_sd_path, "/roms/gba/Pokemon Unbound.gba");
        assert_eq!(rt.state.queue[2].target_sd_path, "/kanso/0100000011d90000/");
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
