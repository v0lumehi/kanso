//! NX2Apple two-column Global Settings page for Kanso.

use alloc::vec::Vec;

use crate::draw::{DrawCmd, DrawList, Rect, TextAlign, TextureId};
use crate::font::FontAtlas;
use crate::layeredfs::GameSortOrder;
use crate::platform::{UsbMtpState, UsbMtpStatus};
use crate::tokens::{color, console, space};
use crate::views::common::{draw_grouped_row, draw_hint_bar, draw_stats_card, HintItem, HomeMode};

pub struct SettingsHits {
    pub rows: Vec<Rect>,
}

/// The rows of the settings page.
const SETTINGS_ROWS: usize = 11;

#[allow(clippy::too_many_arguments)]
pub fn draw_settings_page(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    backdrop: Option<TextureId>,
    games_count: usize,
    home_mode: HomeMode,
    sort_order: GameSortOrder,
    games_root: &str,
    donor_tid: &str,
    show_fps: bool,
    show_log: bool,
    kanso_is_default: bool,
    usb_mtp_enabled: bool,
    usb_status: &UsbMtpStatus,
    fb_width: u32,
    fb_height: u32,
    is_handheld: bool,
    focused_row: usize,
) -> SettingsHits {
    let w = dl.width;
    let h = dl.height;
    let compact = h < 960.0;
    let gutter = space::GUTTER;

    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, color::BACKGROUND);
    if let Some(tex) = backdrop {
        dl.cmds.push(DrawCmd::BlurredBackdrop {
            texture: tex,
            rect: Rect::new(0.0, 0.0, w, h),
            blur_amount: 1.0,
            darken: 0.80,
            opacity: 0.9,
        });
    }

    let art_col_w = w * console::ART_COLUMN_SHARE - gutter;
    let right_x = w * console::ART_COLUMN_SHARE + 32.0;
    let right_w = (w - right_x - gutter).min(console::CONTENT_WIDTH);

    // Left Context Column
    dl.text_box(
        "KANSO",
        gutter,
        84.0,
        console::FOOTNOTE_SIZE,
        1.2,
        color::ACCENT,
        art_col_w,
        1,
        TextAlign::Left,
    );
    dl.text_box(
        "Settings",
        gutter,
        112.0,
        console::LARGE_TITLE_SIZE,
        -1.2,
        color::TEXT_PRIMARY,
        art_w_clamp(art_col_w),
        1,
        TextAlign::Left,
    );
    dl.text_box(
        "Configure library scanning, default home presentation, and kaiHEN LayeredFS recovery.",
        gutter,
        186.0,
        console::CALLOUT_SIZE,
        0.0,
        color::TEXT_SECONDARY,
        art_col_w - 40.0,
        3,
        TextAlign::Left,
    );

    let card_rect = Rect::new(gutter, 290.0, (art_col_w - 32.0).max(320.0), 88.0);
    let count_str = alloc::format!("{games_count}");
    let res_str = alloc::format!(
        "{fb_width}x{fb_height} {}",
        if is_handheld { "HH" } else { "TV" }
    );
    draw_stats_card(
        dl,
        fonts,
        card_rect,
        &[
            ("Version", "0.1.1"),
            ("Output", res_str.as_str()),
            ("Library", count_str.as_str()),
        ],
    );

    // Right Column Grouped Settings Rows
    let row_gap = if compact { 6.0 } else { 8.0 };
    let mut cy = if compact { 68.0 } else { 88.0 };
    // The rows keep their height where the canvas has room; on a lower canvas they get lower, so that the
    // last row ends above the hint bar.
    let wanted_h = if compact { console::ROW_HEIGHT_COMPACT } else { console::ROW_HEIGHT };
    let room = h - 76.0 - 20.0 - cy;
    let row_h = wanted_h.min((room + row_gap) / SETTINGS_ROWS as f32 - row_gap);
    let mut rows = Vec::new();

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "Home Layout",
        "Switch between Console Home and 3D Cover Flow",
        Some(home_mode.label()),
        focused_row == 0,
        false,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "Sort Games",
        "Order library by most recently played (Switch style) or A-Z",
        Some(sort_order.label()),
        focused_row == 1,
        false,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "Games Folder",
        "Scans depth 3 for game folders, .nup, .nsp, and .nsz",
        Some(games_root),
        focused_row == 2,
        false,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "Default Donor Title ID",
        "Installed title used by kaiHEN LayeredFS (or hold R on tile)",
        Some(donor_tid),
        focused_row == 3,
        false,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "Frame Rate Counter",
        "Show live render cadence in the top corner",
        Some(if show_fps { "On" } else { "Off" }),
        focused_row == 4,
        false,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "On-Screen Debug Log",
        "Show live loader log overlay during boot and gameplay",
        Some(if show_log { "On" } else { "Off" }),
        focused_row == 5,
        false,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "Default Launcher",
        "Replace /hbmenu.nro with Kanso (reversible any time; hbmenu stays in Apps)",
        Some(if kanso_is_default { "Kanso" } else { "hbmenu" }),
        focused_row == 6,
        false,
    ));
    cy += row_h + row_gap;

    let usb_label = if !usb_mtp_enabled {
        "Off"
    } else {
        match usb_status.state {
            UsbMtpState::Off => "Off",
            UsbMtpState::Starting => "Starting",
            UsbMtpState::WaitingCable => "Waiting Cable",
            UsbMtpState::Connected | UsbMtpState::Session => {
                if usb_status.speed_mps >= 1024 {
                    "USB 3.0 Ready"
                } else {
                    "USB 2.0 Ready"
                }
            }
            UsbMtpState::Transferring => "Transferring",
            UsbMtpState::Error => "USB Error",
        }
    };
    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "USB File Transfer (MTP)",
        "Mount SD card over USB 3.0 SuperSpeed (Windows, macOS, Linux)",
        Some(usb_label),
        focused_row == 7,
        false,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "Rescan Library",
        "Refresh games, NACP metadata, covers, and mods on SD card",
        Some("Scan"),
        focused_row == 8,
        false,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "Restore Staged LayeredFS Files",
        "Undo active /kaihen/contents/ redirection safely",
        Some("Restore"),
        focused_row == 9,
        true,
    ));
    cy += row_h + row_gap;

    rows.push(draw_grouped_row(
        dl,
        fonts,
        Rect::new(right_x, cy, right_w, row_h),
        "SD Card Files",
        "Browse the SD card and delete files or folders on the console",
        Some("Open"),
        focused_row == 10,
        false,
    ));

    draw_hint_bar(
        dl,
        fonts,
        h - 76.0,
        gutter,
        &[HintItem {
            key: "A",
            label: "Activate",
            primary: true,
        }],
        &[HintItem {
            key: "B",
            label: "Back",
            primary: false,
        }],
    );

    SettingsHits { rows }
}

fn art_w_clamp(w: f32) -> f32 {
    if w > 100.0 { w } else { 100.0 }
}
