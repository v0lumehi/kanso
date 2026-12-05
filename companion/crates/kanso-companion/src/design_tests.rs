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
    scene_updates(s);
    s.busy = true;
    s.progress_frac = 0.42;
    s.progress_label = String::from("Downloading Kanso Launcher…");
}

#[test]
fn all_views_fit_the_minimum_and_default_windows() {
    for size in [(800.0, 640.0), (1080.0, 840.0), (1440.0, 900.0)] {
        for scene in [scene_setup, scene_transfer, scene_updates, updating] {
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
            for key in [
                "nav-setup",
                "nav-transfer",
                "nav-updates",
                "scan-device",
                "pick-sd",
            ] {
                let (x, y) = rt.find(key).expect("persistent shell control");
                assert!(x > 0.0 && x < size.0 && y > 0.0 && y < size.1, "{key}");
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
    rt.click("nav-updates");
    assert!(rt.find("update-progress").is_some());
}

#[test]
fn setup_entrypoint_uses_the_segment_control() {
    let mut rt = runtime((1080.0, 840.0), scene_setup);
    rt.click("kaihen-entrypoint/segment1");
    assert_eq!(rt.state.kaihen_entrypoint, KaiHenEntrypoint::SmileBasic);
    rt.click("default-hbmenu-switch");
    assert!(!rt.state.set_default_launcher);
}

#[test]
fn navigation_preserves_the_queue_and_cover_selection() {
    let mut rt = runtime((800.0, 640.0), scene_transfer);
    rt.click("sync-covers-switch");
    assert!(!rt.state.sync_covers);
    rt.click("nav-updates");
    assert_eq!(rt.state.tab, NavTab::Updates);
    rt.click("nav-setup");
    assert_eq!(rt.state.tab, NavTab::Setup);
    rt.click("nav-transfer");
    assert_eq!(rt.state.queue.len(), 4);
    assert!(!rt.state.sync_covers);
    rt.click("remove-queue-0");
    assert_eq!(rt.state.queue.len(), 3);
}

#[test]
fn transfer_dispatches_the_visible_options_and_locks_the_queue() {
    let mut rt = runtime((1080.0, 840.0), scene_transfer);
    let (tx, rx) = mpsc::channel();
    rt.update(|s, _| s.cmd_tx = Some(tx));
    rt.click("sync-covers-switch");
    rt.click("start-transfer-btn");
    assert!(rt.state.busy);
    let WorkerCmd::Transfer {
        target,
        items,
        sync_covers,
    } = rx.try_recv().unwrap()
    else {
        panic!("expected a transfer command");
    };
    assert_eq!(target, DeviceTarget::UsbSwitch2);
    assert_eq!(items.len(), 4);
    assert!(!sync_covers);
    rt.click("remove-queue-0");
    assert_eq!(rt.state.queue.len(), 4);
}

#[test]
fn disconnected_actions_do_not_start_operations() {
    for (scene, key) in [
        (scene_setup as fn(&mut CompanionState), "install-btn"),
        (scene_transfer, "start-transfer-btn"),
        (scene_updates, "update-all-btn"),
        (scene_updates, "update-kanso"),
    ] {
        let mut rt = runtime((1080.0, 840.0), scene);
        rt.update(|s, _| s.target = DeviceTarget::None);
        rt.click(key);
        assert!(
            !rt.state.busy,
            "{key} requires a connected console or SD card"
        );
    }
}

fn assert_header_clear(rt: &Runtime<CompanionState>, insets: rune::ChromeInsets, width: f32) {
    let elements = rt.elements();
    let header = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("top-bar"))
        .unwrap();
    for element in elements
        .iter()
        .filter(|e| e.path.starts_with(&header.path) && (e.text.is_some() || e.role == "tab"))
    {
        let [x, y, w, h] = element.rect;
        assert!(
            y >= insets.top,
            "header is under the revealed system titlebar: {:?}",
            element.text
        );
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
    for size in [(800.0, 640.0), (1080.0, 840.0)] {
        let mut rt = runtime(size, scene_setup);
        // macOS, Windows, mirrored controls, Linux left/right layouts, native frame,
        // and a revealed macOS full-screen menu/titlebar. All are in logical points.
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

#[test]
fn setup_and_updates_show_all_packages_without_scrolling() {
    for size in [(800.0, 640.0), (1080.0, 760.0)] {
        for (scene, viewport, content) in [
            (
                scene_setup as fn(&mut CompanionState),
                "setup-viewport",
                "setup-packages",
            ),
            (scene_updates, "updates-viewport", "updates-packages"),
        ] {
            let rt = runtime(size, scene);
            let (view, _) = rt.presented(viewport).unwrap();
            let (items, _) = rt.presented(content).unwrap();
            assert!(
                items[1] + items[3] <= view[1] + view[3] + 0.5,
                "{content} needs scrolling at {size:?}: content {items:?}, viewport {view:?}"
            );
        }
    }
}

#[test]
fn tab_changes_are_immediate_without_fading_old_content() {
    let mut rt = runtime((1080.0, 760.0), scene_setup);
    rt.click("nav-transfer");
    assert!(!rt.elements().iter().any(|e| e.exiting));
    assert_eq!(rt.presented("drop-zone").unwrap().1, 1.0);
    rt.click("nav-updates");
    assert!(!rt.elements().iter().any(|e| e.exiting));
    assert_eq!(rt.presented("updates-packages").unwrap().1, 1.0);
}
