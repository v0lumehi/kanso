//! SD card file browser page (`Screen::Files`), opened from Settings.
//! Same two-column layout as the Settings page. State is in `file_browser`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draw::{DrawCmd, DrawList, Rect, TextAlign, TextureId};
use crate::file_browser::{
    display_path, format_size, is_protected, join_path, parent_path, space_is_low, space_text, FileBrowser, FilesDialog,
};
use crate::font::FontAtlas;
use crate::platform::DiskSpace;
use crate::tokens::{color, console, radius, space};
use crate::views::common::{
    draw_grouped_row_with_tone, draw_hint_bar, draw_modal_dialog, draw_stats_card, HintItem, ModalHits, RowTone,
};

/// Height of the SD card space card at the bottom of the left column.
pub const SPACE_CARD_HEIGHT: f32 = 104.0;
/// Gap between the space card and the hint bar.
const SPACE_CARD_GAP: f32 = 24.0;
/// Top of the status line in the left column.
const STATUS_Y: f32 = 496.0;
/// Line height of the status text (callout size).
const STATUS_LINE_H: f32 = 22.0;

pub struct FilesHits {
    /// List rows as (entry index, rect).
    pub rows: Vec<(usize, Rect)>,
    /// Set while the confirm or progress dialog is open.
    pub dialog: Option<ModalHits>,
}

pub fn draw_files_page(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    backdrop: Option<TextureId>,
    browser: &FileBrowser,
) -> FilesHits {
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

    // Left context column
    dl.text_box("KANSO", gutter, 84.0, console::FOOTNOTE_SIZE, 1.2, color::ACCENT, art_col_w, 1, TextAlign::Left);
    let (page_title, page_body) = match &browser.pick_for {
        Some(game) => (
            "Import Save",
            format!(
                "Pick the save of \"{game}\": open the folder that holds its files (from nx2-flow, JKSV, Checkpoint or another launcher) and press Y. Kanso copies it; the folder stays as it is."
            ),
        ),
        None => (
            "Files",
            String::from("Browse the SD card and delete leftovers, for example from an unpack that did not finish."),
        ),
    };
    dl.text_box(
        page_title,
        gutter,
        112.0,
        console::LARGE_TITLE_SIZE,
        -1.2,
        color::TEXT_PRIMARY,
        art_col_w.max(100.0),
        1,
        TextAlign::Left,
    );
    dl.text_box(
        page_body.as_str(),
        gutter,
        186.0,
        console::CALLOUT_SIZE,
        0.0,
        color::TEXT_SECONDARY,
        art_col_w - 40.0,
        4,
        TextAlign::Left,
    );

    let folders = browser.entries.iter().filter(|e| e.is_dir).count();
    let files = browser.entries.len() - folders;
    let folders_str = format!("{folders}");
    let files_str = format!("{files}");
    let pos_str = if browser.entries.is_empty() {
        alloc::string::String::from("0")
    } else {
        format!("{} / {}", browser.focused + 1, browser.entries.len())
    };
    let card_w = (art_col_w - 32.0).max(320.0);
    draw_stats_card(
        dl,
        fonts,
        Rect::new(gutter, 290.0, card_w, 88.0),
        &[("Folders", folders_str.as_str()), ("Files", files_str.as_str()), ("Item", pos_str.as_str())],
    );

    dl.text_box(
        "Location",
        gutter,
        402.0,
        console::FOOTNOTE_SIZE,
        0.0,
        color::TEXT_SECONDARY,
        card_w,
        1,
        TextAlign::Left,
    );
    dl.text_box(
        display_path(&browser.dir),
        gutter,
        426.0,
        console::BODY_SIZE,
        0.0,
        color::TEXT_PRIMARY,
        card_w,
        2,
        TextAlign::Left,
    );
    // Right column list
    let hint_y = h - 76.0;

    // SD card space at the bottom of the left column. The status line gets the room above it.
    let mut status_lines = 4u16;
    if let Some(sd) = &browser.space {
        let card_y = hint_y - SPACE_CARD_GAP - SPACE_CARD_HEIGHT;
        let room = (card_y - space::M - STATUS_Y) / STATUS_LINE_H;
        // The cast drops the part of a line that does not fit.
        status_lines = room.clamp(1.0, 4.0) as u16;
        draw_space_card(dl, Rect::new(gutter, card_y, card_w, SPACE_CARD_HEIGHT), sd);
    }
    if let Some(st) = &browser.status {
        let col = if st.is_error { color::STATUS_ERROR } else { color::STATUS_READY };
        dl.text_box(
            st.text.as_str(),
            gutter,
            STATUS_Y,
            console::CALLOUT_SIZE,
            0.0,
            col,
            card_w,
            status_lines,
            TextAlign::Left,
        );
    }

    let row_h = if compact { console::ROW_HEIGHT_COMPACT } else { console::ROW_HEIGHT };
    let row_gap = if compact { 6.0 } else { 8.0 };
    let mut cy = if compact { 68.0 } else { 88.0 };
    let mut rows = Vec::new();

    if browser.entries.is_empty() {
        draw_grouped_row_with_tone(
            dl,
            fonts,
            Rect::new(right_x, cy, right_w, row_h),
            "Empty Folder",
            "Nothing to show here",
            Some(""),
            true,
            RowTone::Inactive,
        );
    } else {
        let step = row_h + row_gap;
        let max_list_h = (hint_y - 20.0 - cy).max(row_h);
        let max_vis = (((max_list_h + row_gap) / step) as usize).max(1);
        let total = browser.entries.len();
        let start = if total <= max_vis { 0 } else { browser.focused.saturating_sub(max_vis / 2).min(total - max_vis) };
        let end = (start + max_vis).min(total);
        for idx in start..end {
            let Some(e) = browser.entries.get(idx) else {
                break;
            };
            let path = join_path(&browser.dir, &e.name);
            let protected = is_protected(&path, &browser.protected);
            let size_str = format_size(e.size);
            let (subtitle, trailing) = if e.is_dir {
                ("Folder", None)
            } else if protected {
                ("Needed by the system", Some(size_str.as_str()))
            } else {
                ("File", Some(size_str.as_str()))
            };
            let tone = if protected { RowTone::Inactive } else { RowTone::Normal };
            let r = draw_grouped_row_with_tone(
                dl,
                fonts,
                Rect::new(right_x, cy, right_w, row_h),
                &e.name,
                subtitle,
                trailing,
                idx == browser.focused,
                tone,
            );
            rows.push((idx, r));
            cy += step;
        }
    }

    let focused_is_dir = browser.focused_entry().is_some_and(|e| e.is_dir);
    let mut left = Vec::new();
    if focused_is_dir {
        left.push(HintItem { key: "A", label: "Open", primary: true });
    }
    if browser.is_picking() {
        left.push(HintItem { key: "Y", label: "Use This Folder", primary: !focused_is_dir });
    } else if browser.focused_entry().is_some() {
        left.push(HintItem { key: "Y", label: "Delete", primary: false });
    }
    let back_label = if parent_path(&browser.dir).is_some() { "Up" } else { "Back" };
    draw_hint_bar(
        dl,
        fonts,
        hint_y,
        gutter,
        &left,
        &[
            HintItem { key: "L/R", label: "Page", primary: false },
            HintItem { key: "B", label: back_label, primary: false },
        ],
    );

    let dialog = draw_files_dialog(dl, fonts, browser);
    FilesHits { rows, dialog }
}

/// The "SD Card" card: used of total, free space, and a bar for the used share.
fn draw_space_card(dl: &mut DrawList, card: Rect, sd: &DiskSpace) {
    dl.stroked_rect(card, radius::CONSOLE_CARD, color::SURFACE, color::SEPARATOR, 1.0);
    let pad = space::L;
    let inner_w = card.w - pad * 2.0;
    let (used_line, free_line) = space_text(sd);
    let low = space_is_low(sd);

    dl.text_box(
        "SD Card",
        card.x + pad,
        card.y + 18.0,
        console::FOOTNOTE_SIZE,
        0.0,
        color::TEXT_SECONDARY,
        inner_w,
        1,
        TextAlign::Left,
    );
    let free_col = if low { color::STATUS_WARNING } else { color::TEXT_SECONDARY };
    dl.text_box(
        free_line,
        card.x + pad,
        card.y + 18.0,
        console::FOOTNOTE_SIZE,
        0.0,
        free_col,
        inner_w,
        1,
        TextAlign::Right,
    );
    dl.text_box(
        used_line,
        card.x + pad,
        card.y + 42.0,
        console::BODY_SIZE,
        0.0,
        color::TEXT_PRIMARY,
        inner_w,
        1,
        TextAlign::Left,
    );

    let bar_h = 8.0;
    let track = Rect::new(card.x + pad, card.y + card.h - 18.0 - bar_h, inner_w, bar_h);
    dl.rect(track, bar_h * 0.5, color::SEPARATOR);
    let frac = sd.used_fraction();
    if frac > 0.0 {
        let fill = if low { color::STATUS_WARNING } else { color::ACCENT };
        dl.rect(Rect::new(track.x, track.y, (inner_w * frac).max(bar_h), bar_h), bar_h * 0.5, fill);
    }
}

fn draw_files_dialog(dl: &mut DrawList, fonts: &mut FontAtlas, browser: &FileBrowser) -> Option<ModalHits> {
    match browser.dialog.as_ref()? {
        FilesDialog::Confirm { target, focused } => {
            let (title, body) = if target.is_dir {
                (
                    "Delete Folder?",
                    format!(
                        "\"{}\" and everything in it (all files and folders) will be deleted from the SD card. This cannot be undone.",
                        target.name
                    ),
                )
            } else {
                (
                    "Delete File?",
                    format!("\"{}\" will be deleted from the SD card. This cannot be undone.", target.name),
                )
            };
            let sub = display_path(&target.path);
            Some(draw_modal_dialog(
                dl,
                fonts,
                title,
                sub.as_str(),
                body.as_str(),
                &[("Delete", false, true), ("Cancel", true, false)],
                *focused,
            ))
        }
        FilesDialog::Deleting => {
            let job = browser.job()?;
            let stopping = job.report.stopped;
            let body = if stopping {
                format!("Stopping... {} item(s) removed.", job.report.removed)
            } else {
                format!("{} item(s) removed so far. Do not turn off the console.", job.report.removed)
            };
            let sub = display_path(&job.target.path);
            Some(draw_modal_dialog(
                dl,
                fonts,
                "Deleting...",
                sub.as_str(),
                body.as_str(),
                &[(if stopping { "Stopping..." } else { "Stop" }, false, false)],
                0,
            ))
        }
    }
}
