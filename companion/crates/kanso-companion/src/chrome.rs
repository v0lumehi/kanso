//! The shared top navigation and connection bar, matching NX2Apple's desktop shell.

use rune::{
    ChromeInsets, Color, Cursor, El, FileDialogOptions, Orientation, Titlebar, Tx, col, el, row,
    spacer, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, State};

use crate::theme::{BODY_STRONG, BRAND, FOOTNOTE, brand_icon};
use crate::views::{CompanionState, NavTab};
use crate::worker::{DeviceTarget, WorkerCmd, send_cmd};

pub const TITLEBAR_HEIGHT: f32 = 76.0;
pub const TITLEBAR: Titlebar = Titlebar::new(TITLEBAR_HEIGHT).traffic_lights(18.0, 31.0);
const NAV_WIDTH: f32 = 288.0;

pub fn top_bar(s: &CompanionState, k: &Kit, insets: ChromeInsets, width: f32) -> El {
    let c = &k.c;
    let brand = row()
        .key("brand")
        .w(120.0)
        .gap(10.0)
        .center_y()
        .window_drag()
        .child(el().size(32.0, 32.0).radius(8.0).pixels(brand_icon()))
        .child(text("Kanso").font(BRAND).color(c.std_text));

    let mut nav = row()
        .key("navigation")
        .w(NAV_WIDTH)
        .role("tablist")
        .focus_group()
        .orientation(Orientation::Horizontal)
        .label("Companion navigation")
        .padding(3.0)
        .gap(2.0)
        .radius(22.0)
        .fill(c.surface_raised)
        .border(1.0, c.border_weak);
    for (tab, key) in [
        (NavTab::Setup, "nav-setup"),
        (NavTab::Transfer, "nav-transfer"),
        (NavTab::Updates, "nav-updates"),
    ] {
        let active = s.tab == tab;
        let button = el()
            .key(key)
            .role("tab")
            .label(tab.label())
            .checked(active)
            .focus_selected(active)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .h(36.0)
            .w(0.0)
            .grow(1.0)
            .px(16.0)
            .center()
            .radius(18.0)
            .fill(if active {
                c.bg_accent
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |st: &mut CompanionState| st.tab = tab)
            .child(text(tab.label()).font(BODY_STRONG).color(if active {
                Color::BLACK
            } else {
                c.text_weak
            }));
        nav = nav.child(k.focus_ring(k.interactive(button), 2.0, -2.0));
    }

    // Rune reports logical-point control bounds for the current host and desktop
    // button layout. Native Linux frames report zero because they sit outside content.
    let left = (insets.leading + 12.0).max(24.0);
    let right = (insets.trailing + 12.0).max(24.0);
    let wing = (left + 120.0).max(right);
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
                .child(nav)
                .child(spacer())
                .child(el().w(wing)),
        )
    } else {
        // Unusual Linux layouts can reserve both ends. Put navigation below the
        // caption band rather than squeezing it into the OS controls or the brand.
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
                    .child(brand),
            )
            .child(el().w_full().h(56.0).center().window_drag().child(nav))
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
            .h(56.0)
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
                            "Ready for setup and transfers"
                        } else {
                            "Connect over USB or select your microSD card"
                        })
                        .font(FOOTNOTE)
                        .color(c.text_weak)
                        .truncate(),
                    ),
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
                        tx.open_folder(opts, |st: &mut CompanionState, res, _| {
                            if let Ok(Some(path)) = res {
                                send_cmd(&st.cmd_tx, WorkerCmd::Scan(Some(path)));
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
