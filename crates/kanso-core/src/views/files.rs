//! SD card file browser page (`Screen::Files`), opened from Settings.
//! Same two-column layout as the Settings page. State is in `file_browser`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draw::{DrawCmd, DrawList, Rect, TextAlign, TextureId};
use crate::file_browser::{
    display_path, format_size, is_protected, join_path, parent_path, FileBrowser, FilesDialog,
};
use crate::font::FontAtlas;
use crate::tokens::{color, console, space};
use crate::views::common::{
    draw_grouped_row_with_tone, draw_hint_bar, draw_modal_dialog, draw_stats_card, HintItem,
    ModalHits, RowTone,
};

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
        &[
            ("Folders", folders_str.as_str()),
            ("Files", files_str.as_str()),
            ("Item", pos_str.as_str()),
        ],
    );

    dl.text_box("Location", gutter, 402.0, console::FOOTNOTE_SIZE, 0.0, color::TEXT_SECONDARY, card_w, 1, TextAlign::Left);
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
    if let Some(st) = &browser.status {
        let col = if st.is_error { color::STATUS_ERROR } else { color::STATUS_READY };
        dl.text_box(
            st.text.as_str(),
            gutter,
            496.0,
            console::CALLOUT_SIZE,
            0.0,
            col,
            card_w,
            4,
            TextAlign::Left,
        );
    }

    // Right column list
    let hint_y = h - 76.0;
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
        let start = if total <= max_vis {
            0
        } else {
            browser.focused.saturating_sub(max_vis / 2).min(total - max_vis)
        };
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
                format!(
                    "{} item(s) removed so far. Do not turn off the console.",
                    job.report.removed
                )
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
