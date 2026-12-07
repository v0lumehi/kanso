//! Shared top navigation bar (with top-right Setup wizard entry) and bottom connection strip.

use kanso_sync::diff_updates;
use rune::{
    ChromeInsets, Color, Cursor, El, FileDialogOptions, Orientation, Titlebar, Tx, col, el, row,
    spacer, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, State};

use crate::theme::{BODY_STRONG, BRAND, CAPTION, FOOTNOTE, brand_icon};
use crate::views::{CompanionState, NavTab, SetupStep, open_setup_wizard};
use crate::worker::{DeviceTarget, WorkerCmd, send_cmd};

pub const TITLEBAR_HEIGHT: f32 = 72.0;
pub const TITLEBAR: Titlebar = Titlebar::new(TITLEBAR_HEIGHT).traffic_lights(18.0, 29.0);
const NAV_WIDTH: f32 = 276.0;
const RIGHT_ACTION_WIDTH: f32 = 160.0;

pub fn top_bar(s: &CompanionState, k: &Kit, insets: ChromeInsets, width: f32) -> El {
    let c = &k.c;
    let brand = row()
        .key("brand")
        .w(112.0)
        .gap(10.0)
        .center_y()
        .window_drag()
        .child(el().size(30.0, 30.0).radius(8.0).pixels(brand_icon()))
        .child(text("Kanso").font(BRAND).color(c.std_text));

    let outdated_count = diff_updates(&s.registry, &s.preflight.installed)
        .into_iter()
        .filter(|u| u.needs_update)
        .count();

    let center_nav = if let Some(wiz) = &s.setup_wizard {
        let step_num = match wiz.step {
            SetupStep::Connect => 1,
            SetupStep::System => 2,
            SetupStep::Apps => 3,
            SetupStep::Review => 4,
        };
        row()
            .key("wizard-pill")
            .w(NAV_WIDTH)
            .h(38.0)
            .px(14.0)
            .gap(8.0)
            .center()
            .radius(19.0)
            .fill(c.surface_raised)
            .border(1.0, c.border_weak)
            .child(
                text(if wiz.completed {
                    String::from("Console Setup · Done")
                } else {
                    format!("Console Setup · {step_num} / 4")
                })
                .font(CAPTION)
                .color(c.text_weak),
            )
    } else {
        let mut nav = row()
            .key("navigation")
            .w(NAV_WIDTH)
            .role("tablist")
            .focus_group()
            .orientation(Orientation::Horizontal)
            .label("Companion navigation")
            .padding(3.0)
            .gap(2.0)
            .radius(20.0)
            .fill(c.surface_raised)
            .border(1.0, c.border_weak);
        for (tab, key) in [
            (NavTab::Transfer, "nav-transfer"),
            (NavTab::Build, "nav-build"),
            (NavTab::Apps, "nav-apps"),
        ] {
            let active = s.tab == tab;
            let mut tab_content = row()
                .gap(6.0)
                .center_y()
                .child(text(tab.label()).font(BODY_STRONG).color(if active {
                    Color::BLACK
                } else {
                    c.text_weak
                }));
            if tab == NavTab::Apps && outdated_count > 0 {
                tab_content = tab_content.child(
                    el().size(6.0, 6.0)
                        .radius(3.0)
                        .fill(if active { Color::BLACK } else { c.warning.fg }),
                );
            }
            let button = el()
                .key(key)
                .role("tab")
                .label(tab.label())
                .checked(active)
                .focus_selected(active)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(32.0)
                .w(0.0)
                .grow(1.0)
                .px(14.0)
                .center()
                .radius(16.0)
                .fill(if active {
                    c.bg_accent
                } else {
                    Color::TRANSPARENT
                })
                .on_press(move |st: &mut CompanionState| st.tab = tab)
                .child(tab_content);
            nav = nav.child(k.focus_ring(k.interactive(button), 2.0, -2.0));
        }
        nav
    };

    let right_action = if s.setup_wizard.is_some() {
        Button::new("Close setup")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .state(if s.busy { State::Disabled } else { State::Rest })
            .on_press(|st: &mut CompanionState| {
                st.setup_wizard = None;
                st.status_banner = None;
            })
            .build(k)
            .key("setup-close-btn")
    } else {
        Button::new("Setup New Switch")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .state(if s.busy { State::Disabled } else { State::Rest })
            .on_press(|st: &mut CompanionState| {
                open_setup_wizard(st);
            })
            .build(k)
            .key("setup-wizard-btn")
    };

    let left = (insets.leading + 12.0).max(24.0);
    let right = (insets.trailing + 12.0).max(24.0);
    let left_wing = left + 112.0;
    let right_wing = right + RIGHT_ACTION_WIDTH;
    let wing = left_wing.max(right_wing);
    let height = TITLEBAR_HEIGHT.max(insets.height);

    let frame = if 2.0 * wing + NAV_WIDTH <= width {
        col().w_full().child(
            row()
                .key("titlebar-row")
                .w_full()
                .h(height)
                .center_y()
                .window_drag()
                .child(el().w(wing).pl(left).child(brand))
                .child(spacer())
                .child(center_nav)
                .child(spacer())
                .child(
                    row()
                        .w(wing)
                        .pr(right)
                        .center_y()
                        .child(spacer())
                        .child(right_action),
                ),
        )
    } else {
        col()
            .w_full()
            .child(
                row()
                    .key("titlebar-row")
                    .w_full()
                    .h(height)
                    .pl(left)
                    .pr(right)
                    .center_y()
                    .window_drag()
                    .child(brand)
                    .child(spacer())
                    .child(right_action),
            )
            .child(
                el().w_full()
                    .h(52.0)
                    .center()
                    .window_drag()
                    .child(center_nav),
            )
    };
    col()
        .key("top-bar")
        .w_full()
        .pt(insets.top)
        .child(frame)
        .child(rule(k))
}

pub fn connection_bar(s: &CompanionState, k: &Kit) -> El {
    let c = &k.c;
    let connected = s.target != DeviceTarget::None;
    let state = if s.busy { State::Disabled } else { State::Rest };
    let label = if connected {
        &s.device_label
    } else {
        "No console connected"
    };
    col().w_full().child(rule(k)).child(
        row()
            .key("connection-bar")
            .w_full()
            .h(54.0)
            .px(24.0)
            .gap(12.0)
            .center_y()
            .child(el().size(7.0, 7.0).radius(3.5).fill(if connected {
                c.success.fg
            } else {
                c.text_faint
            }))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(0.0)
                    .child(text(label).font(BODY_STRONG).color(c.std_text).truncate())
                    .child(
                        text(if s.busy {
                            &s.progress_label
                        } else if connected {
                            "Ready for transfers and updates"
                        } else {
                            "Connect Switch 2 over USB or select your microSD folder"
                        })
                        .font(FOOTNOTE)
                        .color(c.text_weak)
                        .truncate(),
                    ),
            )
            .child(
                Button::new("Report Issue")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .state(if s.busy || !connected {
                        State::Disabled
                    } else {
                        State::Rest
                    })
                    .on_press(|st: &mut CompanionState| {
                        st.busy = true;
                        st.progress_frac = 0.08;
                        st.progress_label = String::from("Collecting logs…");
                        st.status_banner = None;
                        send_cmd(
                            &st.cmd_tx,
                            WorkerCmd::ReportIssue {
                                target: st.target.clone(),
                            },
                        );
                    })
                    .build(k)
                    .key("report-issue"),
            )
            .child(
                Button::new("Scan")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .state(state)
                    .on_press(|st: &mut CompanionState| {
                        send_cmd(&st.cmd_tx, WorkerCmd::Scan(None));
                    })
                    .build(k)
                    .key("scan-device"),
            )
            .child(
                Button::new("Select SD…")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .state(state)
                    .on_press_tx(|_: &mut CompanionState, tx: &mut Tx| {
                        let opts = FileDialogOptions {
                            title: String::from("Select Switch 2 microSD root folder"),
                            ..Default::default()
                        };
                        tx.open_folder(opts, |st: &mut CompanionState, res, _| match res {
                            Ok(Some(path)) => {
                                send_cmd(&st.cmd_tx, WorkerCmd::Scan(Some(path)));
                            }
                            Ok(None) => {}
                            Err(err) => {
                                crate::views::report_dialog_error(st, err);
                            }
                        });
                    })
                    .build(k)
                    .key("pick-sd"),
            ),
    )
}

pub fn rule(k: &Kit) -> El {
    el().w_full().h(1.0).fill(k.c.border_weak)
}
