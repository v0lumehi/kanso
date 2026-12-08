//! NX2Apple Console Home view (`ConsoleHomeView` + `ConsoleTiles`):
//! Full-bleed cross-fading backdrop + obsidian scrim, live clock top-left, glass top bar pills,
//! 52px Manrope largeTitle, and a flat PS5-style 1.8:1 row with fixed leading focused slot.

use alloc::vec::Vec;

use crate::draw::{DrawList, GradientDir, Rect, TextAlign, TextureId};
use crate::font::{FontAtlas, FontWeight};
use crate::library::GameEntry;
use crate::platform::{FrameInput, UsbMtpStatus};
use crate::tokens::{color, console, radius, space, Color};
use crate::views::common::{
    draw_console_mark, draw_hint_bar, draw_status_chip, draw_top_bar, HintItem, HomeMode, TopBarHits,
};

pub struct ConsoleHomeHits {
    pub top_bar: TopBarHits,
    pub apps_pill: Option<Rect>,
    pub settings_pill: Option<Rect>,
    pub tiles: Vec<(usize, Rect)>,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_console_home(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    input: &FrameInput,
    usb: &UsbMtpStatus,
    games: &[GameEntry],
    textures: &[TextureId],
    selected: usize,
    prev_selected: usize,
    art_fade: f32,
    row_offset: f32,
    focus_scale: f32,
    top_focus: Option<usize>,
) -> ConsoleHomeHits {
    let w = dl.width;
    let h = dl.height;
    let inset = space::HOME_INSET;

    // 1. Background canvas (#0E0E0F)
    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, color::BACKGROUND);

    // 2. Full-bleed cross-fading hero artwork + soft seamless obsidian scrim into #0E0E0F
    if !games.is_empty() {
        let hero_h = h * 0.78;
        if prev_selected < textures.len() && prev_selected != selected && art_fade < 1.0 {
            dl.image_flat(
                textures[prev_selected],
                Rect::new(0.0, 0.0, w, hero_h),
                0.0,
                0.78 * (1.0 - art_fade),
                1.0,
                -0.16,
            );
        }
        if selected < textures.len() {
            dl.image_flat(
                textures[selected],
                Rect::new(0.0, 0.0, w, hero_h),
                0.0,
                0.88 * art_fade,
                1.0,
                -0.16,
            );
        }

        // Top subtle vignette for top-bar legibility
        dl.gradient(
            Rect::new(0.0, 0.0, w, 240.0),
            0.0,
            color::BACKGROUND.with_alpha(0.72),
            color::BACKGROUND.with_alpha(0.0),
            GradientDir::Vertical,
        );
        // Bottom full-width seamless fade into #0E0E0F above the game shelf
        dl.gradient(
            Rect::new(0.0, hero_h * 0.25, w, hero_h * 0.75 + 4.0),
            0.0,
            color::BACKGROUND.with_alpha(0.0),
            color::BACKGROUND,
            GradientDir::Vertical,
        );
    }

    // 3. Top Bar
    let top_bar = draw_top_bar(
        dl,
        fonts,
        input,
        usb,
        HomeMode::ConsoleHome,
        games.len(),
        selected,
        top_focus,
        inset,
    );

    if games.is_empty() {
        dl.text_box(
            "No games found in /games",
            inset,
            h * 0.44,
            console::TITLE_SIZE,
            -0.4,
            color::TEXT_PRIMARY,
            w - inset * 2.0,
            1,
            TextAlign::Center,
        );
        dl.text_box(
            "Add game folders, .nup, or .nsp files on SD, then open Settings to change your games path.",
            inset,
            h * 0.50,
            console::BODY_SIZE,
            0.0,
            color::TEXT_SECONDARY,
            w - inset * 2.0,
            2,
            TextAlign::Center,
        );
        let hints = draw_hint_bar(
            dl,
            fonts,
            h - console::HINT_BAR_HEIGHT - 16.0,
            inset,
            &[HintItem {
                key: "-",
                label: "Apps",
                primary: false,
            }],
            &[HintItem {
                key: "+",
                label: "Settings",
                primary: false,
            }],
        );
        return ConsoleHomeHits {
            top_bar,
            apps_pill: hints.left.first().copied(),
            settings_pill: hints.right.first().copied(),
            tiles: Vec::new(),
        };
    }

    // 4. Focused Game 52px Large Title & subtitle (fixed anchor above the home row)
    let tile_w = 420.0;
    let tile_h = tile_w / console::TILE_ASPECT; // 233.33px
    let hint_y = h - 76.0;
    let row_y = hint_y - tile_h - 68.0;
    // The title row ends this far above the game row, so that the title and the logo have air below them.
    let title_bottom_y = row_y - 40.0;

    if let Some(game) = games.get(selected) {
        // The title keeps clear of the console logo, which stands at the right edge on its last line.
        let lines = fonts.layout_lines(
            &game.title,
            console::LARGE_TITLE_SIZE,
            -1.2,
            FontWeight::ExtraBold,
            w - inset * 2.0 - 360.0,
            2,
        );
        let line_h = 58.0;
        let start_y = title_bottom_y - (lines.len() as f32) * line_h;
        // The logo stands at the middle of the whole title: of its one row, or between the two rows.
        let (mark_y, mark_h) = title_mark_rows(title_bottom_y, line_h, lines.len());
        draw_console_mark(
            dl,
            fonts,
            &game.kind.mark(),
            w - inset,
            mark_y,
            mark_h,
            console::MARK_TITLE_SIZE,
            color::TEXT_PRIMARY,
        );
        // Each line stands with the middle of its small letters at the middle of its row, where the middle of
        // the logo is in the last row: to the eye the title and the logo are then at one height.
        for (idx, line) in lines.iter().enumerate() {
            let line_y = fonts.center_x_height_y_in(
                start_y + idx as f32 * line_h,
                line_h,
                console::LARGE_TITLE_SIZE,
                FontWeight::ExtraBold,
            );
            dl.text_box(
                line.as_str(),
                inset,
                line_y,
                console::LARGE_TITLE_SIZE,
                -1.2,
                color::TEXT_PRIMARY,
                w - inset * 2.0,
                1,
                TextAlign::Left,
            );
        }
    }

    // 5. Flat 1.8:1 Horizontal Game Row (leading focused slot like PS5 / NX2Apple ConsoleHomeView)
    let step = tile_w + 28.0;
    let mut tile_hits = Vec::new();
    let clip_rect = Rect::new(0.0, row_y - 36.0, w, tile_h + 96.0);
    dl.cmds.push(crate::draw::DrawCmd::PushClip(clip_rect));

    for (idx, game) in games.iter().enumerate() {
        let rel = idx as f32 - row_offset;
        let x = inset + rel * step;
        if x + tile_w < -60.0 || x > w + 60.0 {
            continue;
        }
        let is_selected = idx == selected && top_focus.is_none();
        let scale = if is_selected { focus_scale } else { 1.0 };
        let scaled_w = tile_w * scale;
        let scaled_h = tile_h * scale;
        let draw_x = x - (scaled_w - tile_w) * 0.5;
        let draw_y = row_y - (scaled_h - tile_h) * 0.5;
        let card_rect = Rect::new(draw_x, draw_y, scaled_w, scaled_h);

        let brightness = if idx == selected { 0.0 } else { -0.45 };
        let saturation = if game.status == crate::library::GameStatus::Ready || idx == selected {
            1.0
        } else {
            0.25
        };

        if let Some(&tex) = textures.get(idx) {
            dl.image_flat(
                tex,
                card_rect,
                radius::CONSOLE_ART,
                1.0,
                saturation,
                brightness,
            );
        } else {
            dl.rect(card_rect, radius::CONSOLE_ART, color::SURFACE);
        }

        // If no cover file or embedded icon exists, draw a quiet title inside the gradient cover like NX2Apple ConsolePlaceholder
        if !game.has_artwork() {
            let alpha = if idx == selected { 0.92 } else { 0.45 };
            dl.text_box(
                game.title.as_str(),
                card_rect.x + 20.0,
                card_rect.bottom() - 78.0,
                22.0,
                -0.3,
                color::ACCENT.with_alpha(alpha),
                card_rect.w - 40.0,
                2,
                TextAlign::Left,
            );
        }

        // Top-left status chip. The console of the game stands under the large title, not on each card.
        draw_status_chip(
            dl,
            fonts,
            card_rect.x + 12.0,
            card_rect.y + 12.0,
            game,
            idx != selected,
        );

        // 4px Cream focus ring on focused card, 1px hairline on unfocused
        let border_col = if is_selected {
            color::ACCENT
        } else {
            color::SEPARATOR
        };
        let border_w = if is_selected { console::FOCUS_RING } else { 1.0 };
        dl.stroked_rect(
            card_rect,
            radius::CONSOLE_ART,
            Color::rgba_u8(0, 0, 0, 0),
            border_col,
            border_w,
        );

        // Caption below visible tiles (hidden for tiles slid left off the leading slot)
        if x >= inset - 8.0 && x + tile_w <= w + 12.0 {
            dl.text_box(
                game.title.as_str(),
                x + 4.0,
                row_y + tile_h + 14.0,
                console::CALLOUT_SIZE,
                0.0,
                if idx == selected {
                    color::TEXT_PRIMARY
                } else {
                    color::TEXT_SECONDARY
                },
                tile_w - 8.0,
                1,
                TextAlign::Left,
            );
        }

        tile_hits.push((idx, card_rect));
    }
    dl.cmds.push(crate::draw::DrawCmd::PopClip);

    // 6. Bottom Hint Bar
    let hints = draw_hint_bar(
        dl,
        fonts,
        hint_y,
        inset,
        &[
            HintItem {
                key: "A",
                label: "Play",
                primary: true,
            },
            HintItem {
                key: "Y",
                label: "Game Details",
                primary: false,
            },
            HintItem {
                key: "-",
                label: "Apps",
                primary: false,
            },
        ],
        &[HintItem {
            key: "+",
            label: "Settings",
            primary: false,
        }],
    );

    ConsoleHomeHits {
        top_bar,
        apps_pill: hints.left.get(2).copied(),
        settings_pill: hints.right.first().copied(),
        tiles: tile_hits,
    }
}

/// The rows in which the console logo is centred: the top and the height of the whole title, which ends at
/// `title_bottom_y` and has `lines` rows of `line_h`. A title with no line counts as one row.
///
/// With one row the logo is at the middle of that row. With two rows it is between them, at the middle of
/// the title, not at the middle of the last row.
pub fn title_mark_rows(title_bottom_y: f32, line_h: f32, lines: usize) -> (f32, f32) {
    let h = lines.max(1) as f32 * line_h;
    (title_bottom_y - h, h)
}

#[cfg(test)]
mod tests {
    use super::title_mark_rows;

    #[test]
    fn the_logo_is_centred_on_the_whole_title() {
        // One row of 58 that ends at 550: the logo is centred at 521, as the row is.
        let (y, h) = title_mark_rows(550.0, 58.0, 1);
        assert_eq!((y, h), (492.0, 58.0));
        assert_eq!(y + h * 0.5, 521.0);
        // Two rows: the middle is the line between the rows, not the middle of the last row.
        let (y, h) = title_mark_rows(550.0, 58.0, 2);
        assert_eq!((y, h), (434.0, 116.0));
        assert_eq!(y + h * 0.5, 492.0);
        // A game with an empty title has its logo where a title with one row has it.
        assert_eq!(title_mark_rows(550.0, 58.0, 0), title_mark_rows(550.0, 58.0, 1));
    }
}
