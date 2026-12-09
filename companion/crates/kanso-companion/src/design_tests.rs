//! Interaction and layout coverage for the native Companion, without a USB device.

use super::*;
use rune::{Env, Runtime};
use worker::WorkerCmd;

fn runtime(size: (f32, f32), scene: fn(&mut CompanionState)) -> Runtime<CompanionState> {
    let mut state = init_state();
    scene(&mut state);
    let mut rt = Runtime::new(state, render, size, Env::new(true, 1.0));
    for font in theme::FONTS {
        rt.add_font(*font);
    }
    rt.set_font_families("Manrope", "ui-monospace");
    rt.frame(0.0);
    rt
}

fn updating(s: &mut CompanionState) {
    scene_apps(s);
    s.busy = true;
    s.progress_frac = 0.42;
    s.progress_label = String::from("Updating NS2xUSBDirect…");
}

fn scene_wizard_connect(s: &mut CompanionState) {
    scene_setup(s);
    s.setup_wizard = Some(SetupWizardState { step: SetupStep::Connect, completed: false });
}

fn scene_wizard_apps(s: &mut CompanionState) {
    scene_setup(s);
    s.setup_wizard = Some(SetupWizardState { step: SetupStep::Apps, completed: false });
}

fn scene_wizard_review(s: &mut CompanionState) {
    scene_setup(s);
    s.setup_wizard = Some(SetupWizardState { step: SetupStep::Review, completed: false });
}

#[test]
fn all_views_fit_the_minimum_and_default_windows() {
    for size in [(800.0, 640.0), (1080.0, 840.0), (1440.0, 900.0)] {
        for scene in [
            scene_transfer,
            scene_build,
            scene_apps,
            updating,
            scene_wizard_connect,
            scene_setup,
            scene_wizard_apps,
            scene_wizard_review,
        ] {
            let rt = runtime(size, scene);
            for element in rt.elements() {
                let [x, _, w, _] = element.rect;
                assert!(
                    x >= -0.5 && x + w <= size.0 + 0.5,
                    "{:?} at {size:?} overflows horizontally: {:?}",
                    element.text.as_deref().or(element.key.as_deref()),
                    element.rect
                );
            }
            for key in ["report-issue", "scan-device", "pick-sd"] {
                let (x, y) = rt.find(key).expect("persistent shell control");
                assert!(x > 0.0 && x < size.0 && y > 0.0 && y < size.1, "{key}");
            }
            if rt.state.setup_wizard.is_some() {
                for key in ["setup-close-btn", "wizard-pill"] {
                    let (x, y) = rt.find(key).expect("wizard shell control");
                    assert!(x > 0.0 && x < size.0 && y > 0.0 && y < size.1, "{key}");
                }
            } else {
                for key in ["nav-transfer", "nav-build", "nav-apps", "setup-wizard-btn"] {
                    let (x, y) = rt.find(key).expect("main shell control");
                    assert!(x > 0.0 && x < size.0 && y > 0.0 && y < size.1, "{key}");
                }
            }
            let (page, _) = rt.presented("page-content").unwrap();
            assert!(page[2] <= theme::CONTENT_WIDTH + 0.5);
            assert!((page[0] - (size.0 - page[2]) / 2.0).abs() <= 0.5);
        }
    }
}

#[test]
fn updating_shows_progress_and_keeps_navigation_available() {
    let mut rt = runtime((800.0, 640.0), updating);
    assert!(rt.find("update-progress").is_some());
    rt.click("update-kanso");
    assert_eq!(rt.state.progress_frac, 0.42);
    rt.click("nav-transfer");
    assert_eq!(rt.state.tab, NavTab::Transfer);
    rt.click("nav-apps");
    assert!(rt.find("update-progress").is_some());
}

#[test]
fn setup_wizard_guides_through_all_steps_and_controls() {
    let mut rt = runtime((1080.0, 840.0), scene_transfer);
    rt.click("setup-wizard-btn");
    assert_eq!(rt.state.setup_wizard, Some(SetupWizardState { step: SetupStep::Connect, completed: false }));
    rt.click("wizard-next-btn");
    assert_eq!(rt.state.setup_wizard.as_ref().unwrap().step, SetupStep::System);

    rt.click("kaihen-entrypoint/segment1");
    assert_eq!(rt.state.kaihen_entrypoint, KaiHenEntrypoint::SmileBasic);
    rt.click("default-hbmenu-switch");
    assert!(!rt.state.set_default_launcher);

    rt.click("wizard-next-btn");
    assert_eq!(rt.state.setup_wizard.as_ref().unwrap().step, SetupStep::Apps);

    rt.click("wizard-next-btn");
    assert_eq!(rt.state.setup_wizard.as_ref().unwrap().step, SetupStep::Review);
    assert!(rt.find("wizard-install-btn").is_some());

    rt.click("setup-close-btn");
    assert!(rt.state.setup_wizard.is_none());
}

#[test]
fn navigation_preserves_the_queue_and_cover_selection() {
    let mut rt = runtime((800.0, 640.0), scene_transfer);
    rt.click("sync-covers-switch");
    assert!(!rt.state.sync_covers);
    rt.click("nav-apps");
    assert_eq!(rt.state.tab, NavTab::Apps);
    rt.click("nav-transfer");
    assert_eq!(rt.state.tab, NavTab::Transfer);
    assert_eq!(rt.state.queue.len(), 6);
    assert!(!rt.state.sync_covers);
    rt.click("remove-queue-0");
    assert_eq!(rt.state.queue.len(), 5);
}

#[test]
fn transfer_dispatches_the_visible_options_and_locks_the_queue() {
    let mut rt = runtime((1080.0, 840.0), scene_transfer);
    let (tx, rx) = mpsc::channel();
    rt.update(|s, _| s.cmd_tx = Some(tx));
    rt.click("sync-covers-switch");
    rt.click("start-transfer-btn");
    assert!(rt.state.busy);
    let WorkerCmd::Transfer { target, items, sync_covers } = rx.try_recv().unwrap() else {
        panic!("expected a transfer command");
    };
    assert_eq!(target, DeviceTarget::UsbSwitch2);
    assert_eq!(items.len(), 6);
    assert!(!sync_covers);
    rt.click("remove-queue-0");
    assert_eq!(rt.state.queue.len(), 6);
}

#[test]
fn disconnected_actions_do_not_start_operations() {
    for (scene, key) in [
        (scene_wizard_review as fn(&mut CompanionState), "wizard-install-btn"),
        (scene_transfer, "start-transfer-btn"),
        (scene_apps, "update-all-btn"),
        (scene_apps, "update-kanso"),
    ] {
        let mut rt = runtime((1080.0, 840.0), scene);
        rt.update(|s, _| s.target = DeviceTarget::None);
        rt.click(key);
        assert!(!rt.state.busy, "{key} requires a connected console or SD card");
    }
}

fn assert_header_clear(rt: &Runtime<CompanionState>, insets: rune::ChromeInsets, width: f32) {
    let elements = rt.elements();
    let header = elements.iter().find(|e| e.key.as_deref() == Some("top-bar")).unwrap();
    for element in elements.iter().filter(|e| e.path.starts_with(&header.path) && (e.text.is_some() || e.role == "tab"))
    {
        let [x, y, w, h] = element.rect;
        assert!(y >= insets.top, "header is under the revealed system titlebar: {:?}", element.text);
        if y < insets.top + insets.height && y + h > insets.top {
            if insets.leading > 0.0 {
                assert!(
                    x >= insets.leading + 12.0,
                    "header overlaps left window controls: {:?} {:?}",
                    element.text,
                    element.rect
                );
            }
            if insets.trailing > 0.0 {
                assert!(
                    x + w <= width - insets.trailing - 12.0,
                    "header overlaps right window controls: {:?} {:?}",
                    element.text,
                    element.rect
                );
            }
        }
    }
}

#[test]
fn header_respects_window_controls_on_either_side_and_fullscreen_overlay() {
    for scene in [scene_transfer as fn(&mut CompanionState), scene_setup] {
        for size in [(800.0, 640.0), (1080.0, 840.0)] {
            let mut rt = runtime(size, scene);
            for (leading, trailing, height, top) in [
                (78.0, 0.0, 76.0, 0.0),
                (0.0, 138.0, 76.0, 0.0),
                (138.0, 0.0, 76.0, 0.0),
                (184.0, 44.0, 76.0, 0.0),
                (0.0, 0.0, 0.0, 0.0),
                (0.0, 0.0, 76.0, 37.0),
                (82.5, 144.5, 96.0, 0.0),
            ] {
                let mut insets = rune::ChromeInsets::default();
                insets.leading = leading;
                insets.trailing = trailing;
                insets.height = height;
                insets.top = top;
                rt.set_chrome_insets(insets);
                rt.frame(1.0 / 60.0);
                assert_header_clear(&rt, insets, size.0);
            }
        }
    }
}

#[test]
fn apps_show_all_packages_without_scrolling() {
    for size in [(800.0, 640.0), (1080.0, 760.0)] {
        let rt = runtime(size, scene_apps);
        let (view, _) = rt.presented("apps-viewport").unwrap();
        let (items, _) = rt.presented("apps-packages").unwrap();
        assert!(
            items[1] + items[3] <= view[1] + view[3] + 0.5,
            "apps-packages needs scrolling at {size:?}: content {items:?}, viewport {view:?}"
        );
    }
}

#[test]
fn tab_changes_are_immediate_without_fading_old_content() {
    let mut rt = runtime((1080.0, 760.0), scene_transfer);
    rt.click("nav-apps");
    assert!(!rt.elements().iter().any(|e| e.exiting));
    assert_eq!(rt.presented("apps-packages").unwrap().1, 1.0);
    rt.click("nav-transfer");
    assert!(!rt.elements().iter().any(|e| e.exiting));
    assert_eq!(rt.presented("drop-zone").unwrap().1, 1.0);
}

#[test]
fn companion_update_banner_and_sync_covers_fit_all_windows() {
    fn with_update(s: &mut CompanionState) {
        scene_transfer(s);
        s.companion_update = Some(kanso_sync::CompanionUpdateInfo {
            latest_version: String::from("0.2.0"),
            asset_name: String::from("kanso-companion-macos-arm64.zip"),
            download_url: String::from("https://example.invalid/update.zip"),
            release_url: String::from("https://example.invalid/release"),
            notes: String::new(),
        });
    }

    for size in [(800.0, 640.0), (1080.0, 840.0), (1440.0, 900.0)] {
        let rt = runtime(size, with_update);
        assert!(rt.find("companion-update-banner").is_some());
        assert!(rt.find("companion-update-btn").is_some());
        assert!(rt.find("sync-covers-btn").is_some());
        for element in rt.elements() {
            let [x, _, w, _] = element.rect;
            assert!(
                x >= -0.5 && x + w <= size.0 + 0.5,
                "{:?} at {size:?} overflows horizontally: {:?}",
                element.text.as_deref().or(element.key.as_deref()),
                element.rect
            );
        }
    }

    let mut rt = runtime((1080.0, 840.0), with_update);
    let (tx, rx) = mpsc::channel();
    rt.update(|s, _| s.cmd_tx = Some(tx));
    rt.click("sync-covers-btn");
    assert!(rt.state.busy);
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::SyncCovers { .. }));
    rt.update(|s, _| s.busy = false);
    rt.click("companion-update-dismiss");
    assert!(rt.state.companion_update.is_none());
}

#[test]
fn build_tab_configures_options_and_dispatches_switch2_build() {
    let mut rt = runtime((1080.0, 840.0), scene_transfer);
    rt.click("nav-build");
    assert_eq!(rt.state.tab, NavTab::Build);

    let (tx, rx) = mpsc::channel();
    rt.update(|s, _| {
        s.cmd_tx = Some(tx);
        s.target = DeviceTarget::UsbSwitch2;
        s.build.input_path = Some(PathBuf::from("/tmp/Celeste"));
        s.build.nxb_path = Some(PathBuf::from("/usr/local/bin/nxb"));
        s.build.copy_game = false;
    });

    rt.click("build-copy-game");
    assert!(rt.state.build.copy_game);

    rt.click("build-start-btn");
    assert!(rt.state.busy);

    let WorkerCmd::BuildSwitch2 { opts, deploy_target, copy_game, .. } = rx.try_recv().unwrap() else {
        panic!("expected a BuildSwitch2 command");
    };
    assert_eq!(opts.resolution, kanso_sync::ResolutionPreset::Ultra2x);
    assert_eq!(opts.fps, kanso_sync::FpsPreset::Fps60);
    assert!(!opts.auto_analyze);
    assert_eq!(deploy_target, Some(DeviceTarget::UsbSwitch2));
    assert!(copy_game);
}

#[test]
fn build_tab_states_the_graphics_api_and_blocks_games_without_a_shader_pack() {
    for scene in [scene_build_vulkan, scene_build_opengl] {
        let mut rt = runtime((1080.0, 840.0), scene);
        assert!(rt.find("build-api-callout").is_some());
        let (tx, rx) = mpsc::channel();
        rt.update(|s, _| s.cmd_tx = Some(tx));
        rt.click("build-start-btn");
        assert!(!rt.state.busy);
        assert!(rx.try_recv().is_err());
    }
    let rt = runtime((1080.0, 840.0), scene_build);
    assert_eq!(rt.state.build.input_graphics.as_ref().map(|g| g.api), Some(kanso_sync::GraphicsApi::Nvn));
}

#[test]
fn build_tab_offers_a_newer_nxb_release_and_dispatches_the_download() {
    let mut rt = runtime((1080.0, 840.0), scene_build_nxb_update);
    assert!(rt.find("build-nxb-release").is_some());
    let (tx, rx) = mpsc::channel();
    rt.update(|s, _| s.cmd_tx = Some(tx));
    rt.click("build-nxb-download");
    assert!(rt.state.busy);
    let WorkerCmd::InstallNxb(rel) = rx.try_recv().unwrap() else {
        panic!("expected an InstallNxb command");
    };
    assert_eq!(rel.version, "0.18.1");

    rt.update(|s, _| {
        s.busy = false;
        s.build.nxb_latest = Some(kanso_sync::NxbReleaseStatus::NoBuildForPlatform {
            version: String::from("0.18.1"),
            platform: String::from("windows-x86_64"),
        });
    });
    rt.frame(1.0);
    assert!(rt.find("build-nxb-release").is_some(), "the row says why there is no download");
    assert!(rt.find("build-nxb-download").is_none());
}

#[test]
fn a_picked_nxb_stays_when_the_search_finishes_later() {
    let mut rt = runtime((1080.0, 840.0), scene_build);
    let picked = PathBuf::from("/tmp/picked/nxb");
    rt.update(|s, _| {
        s.build.nxb_choice =
            Some(kanso_sync::NxbChoice { path: picked.clone(), source: kanso_sync::NxbSource::Picked, version: None });
        s.build.nxb_path = Some(picked.clone());
    });
    let found = kanso_sync::NxbChoice {
        path: PathBuf::from("/tmp/release/nxb"),
        source: kanso_sync::NxbSource::Release,
        version: Some(String::from("0.18.1")),
    };
    rt.update(move |s, _| apply_worker_msg(s, WorkerMsg::NxbDetected { choice: Some(found), installed: None }));
    assert_eq!(rt.state.build.nxb_path, Some(picked));
    assert!(!rt.state.build.nxb_detecting);
}

fn nxb_release(version: &str) -> kanso_sync::NxbRelease {
    kanso_sync::NxbRelease {
        version: String::from(version),
        tag: format!("v{version}"),
        asset_name: format!("nxb-v{version}-macos-arm64.zip"),
        zip_url: String::from("https://example.invalid/nxb.zip"),
        sums_url: String::from("https://example.invalid/SHA256SUMS"),
        sig_url: String::from("https://example.invalid/SHA256SUMS.sig"),
    }
}

/// The Apps scene with a downloaded nxb 0.18.0 in use and nxkit 0.18.1 on GitHub.
fn scene_apps_nxb_update(s: &mut CompanionState) {
    scene_apps(s);
    let nxb = PathBuf::from("/tmp/kanso-nxb/v0.18.0/nxb");
    s.build.nxb_installed = Some(kanso_sync::InstalledNxb {
        version: String::from("0.18.0"),
        tag: String::from("v0.18.0"),
        nxb: nxb.clone(),
    });
    s.build.nxb_choice = Some(kanso_sync::NxbChoice {
        path: nxb.clone(),
        source: kanso_sync::NxbSource::Release,
        version: Some(String::from("0.18.0")),
    });
    s.build.nxb_path = Some(nxb);
    s.build.nxb_latest = Some(kanso_sync::NxbReleaseStatus::Available(nxb_release("0.18.1")));
}

#[test]
fn grid_columns_split_by_count_with_the_odd_row_on_the_left() {
    for (rows, left) in [(0, 0), (1, 1), (2, 1), (10, 5), (11, 6), (12, 6), (13, 7)] {
        assert_eq!(views::left_column_len(rows), left, "{rows} rows");
    }
}

#[test]
fn apps_grid_has_an_nxb_row_and_balanced_columns() {
    let rt = runtime((1080.0, 760.0), scene_apps);
    let row_ids: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|e| e.key.as_deref())
        .filter(|k| k.starts_with("update-row-") || *k == "install-nro-row")
        .map(String::from)
        .collect();
    assert_eq!(row_ids.len(), 12, "{row_ids:?}");
    let (grid, _) = rt.presented("apps-packages").unwrap();
    let mid = grid[0] + grid[2] / 2.0;
    let mut left = Vec::new();
    let mut right = Vec::new();
    for id in &row_ids {
        let (r, _) = rt.presented(id).unwrap();
        if r[0] < mid { left.push((r[1], id.clone())) } else { right.push((r[1], id.clone())) }
    }
    left.sort_by(|a, b| a.0.total_cmp(&b.0));
    right.sort_by(|a, b| a.0.total_cmp(&b.0));
    let names = |col: &[(f32, String)]| col.iter().map(|(_, id)| id.clone()).collect::<Vec<_>>();
    assert_eq!(
        names(&left),
        ["kaihen", "kanso", "ouncevk", "hbmenu", "ns2xusbdirect", "nxb"].map(|id| format!("update-row-{id}"))
    );
    assert_eq!(
        names(&right),
        [
            "update-row-mgba",
            "update-row-melonds",
            "update-row-ppsspp",
            "update-row-dolphin",
            "update-row-retroarch",
            "install-nro-row"
        ]
    );
}

#[test]
fn update_all_counts_nxb_and_runs_both_jobs_before_the_window_is_free() {
    let mut rt = runtime((1080.0, 760.0), scene_apps_nxb_update);
    let (tx, rx) = mpsc::channel();
    rt.update(|s, _| s.cmd_tx = Some(tx));
    rt.click("update-all-btn");
    assert!(rt.state.busy);
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::Install { .. }));
    let WorkerCmd::InstallNxb(rel) = rx.try_recv().unwrap() else {
        panic!("Update all must also update nxb");
    };
    assert_eq!(rel.version, "0.18.1");

    rt.update(|s, _| {
        apply_worker_msg(s, WorkerMsg::InstallFinished(Err(String::from("USB went away."))));
    });
    assert!(rt.state.busy, "the nxb download still runs");
    let rec = kanso_sync::InstalledNxb {
        version: String::from("0.18.1"),
        tag: String::from("v0.18.1"),
        nxb: PathBuf::from("/tmp/kanso-nxb/v0.18.1/nxb"),
    };
    rt.update(move |s, _| apply_worker_msg(s, WorkerMsg::NxbInstallFinished(Ok((rec, None)))));
    assert!(!rt.state.busy);
    let (variant, title, desc) = rt.state.status_banner.clone().unwrap();
    assert_eq!((variant, title.as_str()), (CalloutVariant::Danger, "Installation Failed"));
    assert!(desc.contains("USB went away.") && desc.contains("nxkit 0.18.1"), "{desc}");
}

#[test]
fn update_all_updates_nxb_without_a_console() {
    fn offline(s: &mut CompanionState) {
        scene_apps_nxb_update(s);
        s.target = DeviceTarget::None;
    }
    let mut rt = runtime((1080.0, 760.0), offline);
    let (tx, rx) = mpsc::channel();
    rt.update(|s, _| s.cmd_tx = Some(tx));
    rt.click("update-all-btn");
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::InstallNxb(_)));
    assert!(rx.try_recv().is_err(), "the Switch apps need the console");
    assert_eq!(rt.state.jobs_left, 0);

    rt.update(|s, _| s.busy = false);
    rt.click("update-nxb");
    assert!(matches!(rx.try_recv().unwrap(), WorkerCmd::InstallNxb(_)));
}
