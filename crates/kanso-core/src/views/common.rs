//! Shared NX2Apple UI components: TopBar, HintBar, StatusChip, PlatformTag, StatsCard, ListRow.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draw::{DrawList, Rect, TextAlign};
use crate::font::{FontAtlas, FontWeight};
use crate::library::{GameEntry, GameStatus};
use crate::platform::FrameInput;
use crate::tokens::{color, console, radius, space, Color};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HomeMode {
    ConsoleHome,
    CoverFlow,
}

impl HomeMode {
    pub fn label(self) -> &'static str {
        match self {
            HomeMode::ConsoleHome => "Console Home",
            HomeMode::CoverFlow => "Cover Flow",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            HomeMode::ConsoleHome => HomeMode::CoverFlow,
            HomeMode::CoverFlow => HomeMode::ConsoleHome,
        }
    }
}

pub struct TopBarHits {
    pub toggle_mode: Rect,
    pub settings: Rect,
}

pub fn draw_top_bar(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    input: &FrameInput,
    mode: HomeMode,
    total_games: usize,
    selected_idx: usize,
    top_focus: Option<usize>, // 0 = mode pill, 1 = settings btn
    inset: f32,
) -> TopBarHits {
    let y = 44.0;
    let h = console::TOP_BAR_HEIGHT;

    match mode {
        HomeMode::ConsoleHome => {
            let clock = format!("{:02}:{:02}", input.clock_hour, input.clock_minute);
            dl.text_weighted(
                clock,
                inset,
                y + 2.0,
                44.0,
                -0.8,
                FontWeight::Medium,
                color::TEXT_PRIMARY,
                220.0,
                1,
                TextAlign::Left,
            );
        }
        HomeMode::CoverFlow => {
            let heading = "YOUR GAMES";
            let hy = fonts.center_y_in(y, h, console::HEADLINE_SIZE, FontWeight::SemiBold);
            dl.text_weighted(
                heading,
                inset,
                hy,
                console::HEADLINE_SIZE,
                0.8,
                FontWeight::SemiBold,
                color::TEXT_PRIMARY,
                260.0,
                1,
                TextAlign::Left,
            );
            let hw = fonts.measure_line(heading, console::HEADLINE_SIZE, 0.8, FontWeight::SemiBold);
            let counter = if total_games > 0 {
                format!("{} of {}", selected_idx + 1, total_games)
            } else {
                String::from("0 games")
            };
            let cy = fonts.center_y_in(y, h, console::CALLOUT_SIZE, FontWeight::Medium);
            dl.text_box(
                counter,
                inset + hw + 18.0,
                cy,
                console::CALLOUT_SIZE,
                0.0,
                color::TEXT_SECONDARY,
                160.0,
                1,
                TextAlign::Left,
            );
        }
    }

    // Right cluster: Settings circle button (rightmost) + Controller pill + View toggle pill
    let right_x = dl.width - inset;

    // Settings circle button (52x52)
    let settings_rect = Rect::new(right_x - h, y, h, h);
    draw_glass_pill(dl, settings_rect, h * 0.5, top_focus == Some(1));
    // Crisp minimalist gear / sliders lines inside circle
    draw_sliders_glyph(
        dl,
        settings_rect.x + 15.0,
        settings_rect.y + 16.0,
        22.0,
        color::TEXT_PRIMARY,
    );

    // Controller chip: "P1  86%"
    let ctrl_label = if let Some(bat) = input.battery_percent {
        format!("P{}  {}%", input.controllers_connected.max(1), bat)
    } else {
        format!("P{}", input.controllers_connected.max(1))
    };
    let ctrl_w = fonts.measure_line(&ctrl_label, console::FOOTNOTE_SIZE, 0.0, FontWeight::Medium) + 46.0;
    let ctrl_rect = Rect::new(settings_rect.x - space::S - ctrl_w, y, ctrl_w, h);
    draw_glass_pill(dl, ctrl_rect, h * 0.5, false);
    draw_pad_glyph(dl, ctrl_rect.x + 16.0, ctrl_rect.y + 18.0, color::SYMBOL_DEFAULT);
    let ctrl_ty = fonts.center_y_in(ctrl_rect.y, ctrl_rect.h, console::FOOTNOTE_SIZE, FontWeight::Medium);
    dl.text_box(
        ctrl_label,
        ctrl_rect.x + 36.0,
        ctrl_ty,
        console::FOOTNOTE_SIZE,
        0.0,
        color::TEXT_PRIMARY,
        ctrl_w - 40.0,
        1,
        TextAlign::Left,
    );

    // Mode toggle pill: "Home  |  Cover Flow"
    let mode_text = if mode == HomeMode::ConsoleHome {
        "Cover Flow"
    } else {
        "Console Home"
    };
    let pill_w = fonts.measure_line(mode_text, console::FOOTNOTE_SIZE, 0.0, FontWeight::Medium) + 56.0;
    let mode_rect = Rect::new(ctrl_rect.x - space::S - pill_w, y, pill_w, h);
    draw_glass_pill(dl, mode_rect, h * 0.5, top_focus == Some(0));
    let lr_ty = fonts.center_y_in(mode_rect.y, mode_rect.h, 13.0, FontWeight::Medium);
    let mode_ty = fonts.center_y_in(mode_rect.y, mode_rect.h, console::FOOTNOTE_SIZE, FontWeight::Medium);
    dl.text_box(
        "L/R",
        mode_rect.x + 14.0,
        lr_ty,
        13.0,
        0.0,
        color::ACCENT,
        40.0,
        1,
        TextAlign::Left,
    );
    dl.text_box(
        mode_text,
        mode_rect.x + 44.0,
        mode_ty,
        console::FOOTNOTE_SIZE,
        0.0,
        color::TEXT_PRIMARY,
        pill_w - 50.0,
        1,
        TextAlign::Left,
    );

    TopBarHits {
        toggle_mode: mode_rect,
        settings: settings_rect,
    }
}

pub fn draw_glass_pill(dl: &mut DrawList, rect: Rect, r: f32, focused: bool) {
    let border_w = if focused { console::FOCUS_RING } else { 1.0 };
    let border_col = if focused { color::ACCENT } else { color::GLASS_BORDER };
    dl.stroked_rect(rect, r, color::GLASS_FILL, border_col, border_w);
}

fn draw_sliders_glyph(dl: &mut DrawList, x: f32, y: f32, w: f32, col: Color) {
    for (row, knob) in [(0.0, 0.35), (8.5, 0.72), (17.0, 0.45)] {
        dl.rect(Rect::new(x, y + row, w, 2.2), 1.1, col.with_alpha(0.6));
        dl.rect(Rect::new(x + w * knob - 3.0, y + row - 2.0, 6.0, 6.2), 3.0, col);
    }
}

fn draw_pad_glyph(dl: &mut DrawList, x: f32, y: f32, col: Color) {
    dl.stroked_rect(Rect::new(x, y + 2.0, 14.0, 11.0), 4.0, Color::rgba_u8(0, 0, 0, 0), col, 1.8);
    dl.rect(Rect::new(x + 3.0, y + 6.5, 4.0, 2.0), 0.5, col);
    dl.rect(Rect::new(x + 9.0, y + 6.5, 2.5, 2.5), 1.25, color::ACCENT);
}

pub fn draw_status_chip(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    x: f32,
    y: f32,
    game: &GameEntry,
    dot_only: bool,
) {
    let dot_col = match game.status {
        GameStatus::Ready => color::STATUS_READY,
        GameStatus::NeedsExtract => color::STATUS_WARNING,
        GameStatus::NeedsDonor => color::STATUS_WARNING,
    };

    if dot_only {
        dl.stroked_rect(
            Rect::new(x, y, 24.0, 24.0),
            12.0,
            color::CHIP_DARK,
            color::GLASS_BORDER,
            1.0,
        );
        dl.rect(Rect::new(x + 6.5, y + 6.5, 11.0, 11.0), 5.5, dot_col);
        return;
    }

    let label = game.status.label();
    let tw = fonts.measure_line(label, 14.0, 0.2, FontWeight::SemiBold);
    let w = tw + 36.0;
    let h = 28.0;
    dl.stroked_rect(Rect::new(x, y, w, h), radius::CHIP + 4.0, color::CHIP_DARK, color::GLASS_BORDER, 1.0);
    dl.rect(Rect::new(x + 11.0, y + 9.0, 10.0, 10.0), 5.0, dot_col);
    let ty = fonts.center_y_in(y, h, 14.0, FontWeight::SemiBold);
    dl.text_weighted(label, x + 27.0, ty, 14.0, 0.2, FontWeight::SemiBold, color::TEXT_PRIMARY, tw + 8.0, 1, TextAlign::Left);
}

pub fn draw_tag_pill(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    right_x: f32,
    y: f32,
    label: &str,
    emphasized: bool,
) -> f32 {
    let tw = fonts.measure_line(label, 14.0, 0.0, FontWeight::SemiBold);
    let w = tw + 22.0;
    let h = 28.0;
    let x = right_x - w;
    let fill = if emphasized {
        color::ACCENT.with_alpha(0.18)
    } else {
        color::CHIP_DARK
    };
    let border = if emphasized {
        color::ACCENT.with_alpha(0.45)
    } else {
        color::GLASS_BORDER
    };
    let text_col = if emphasized { color::ACCENT } else { color::TEXT_PRIMARY };
    dl.stroked_rect(Rect::new(x, y, w, h), radius::CHIP + 2.0, fill, border, 1.0);
    let ty = fonts.center_y_in(y, h, 14.0, FontWeight::SemiBold);
    dl.text_weighted(label, x, ty, 14.0, 0.0, FontWeight::SemiBold, text_col, w, 1, TextAlign::Center);
    x
}

pub struct HintItem<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub primary: bool,
}

pub fn draw_hint_bar(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    y: f32,
    inset: f32,
    left_hints: &[HintItem<'_>],
    right_hints: &[HintItem<'_>],
) {
    let pill_h = 48.0;
    let mut x = inset;
    for h in left_hints {
        x += draw_single_hint(dl, fonts, x, y, pill_h, h, false) + space::M;
    }
    let mut rx = dl.width - inset;
    for h in right_hints.iter().rev() {
        let w = measure_hint(fonts, h);
        rx -= w;
        draw_single_hint(dl, fonts, rx, y, pill_h, h, true);
        rx -= space::M;
    }
}

fn measure_hint(fonts: &mut FontAtlas, h: &HintItem<'_>) -> f32 {
    let kw = fonts.measure_line(h.key, 14.0, 0.0, FontWeight::SemiBold) + 18.0;
    let lw = fonts.measure_line(h.label, console::BODY_SIZE, 0.0, FontWeight::SemiBold);
    let pad = if h.primary { 40.0 } else { 22.0 };
    kw + lw + pad + 10.0
}

fn draw_single_hint(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    x: f32,
    y: f32,
    h: f32,
    item: &HintItem<'_>,
    _right: bool,
) -> f32 {
    let w = measure_hint(fonts, item);
    let rect = Rect::new(x, y, w, h);
    if item.primary {
        dl.rect(rect, h * 0.5, color::ACCENT);
    } else {
        dl.rect(rect, h * 0.5, Color::rgba_u8(255, 255, 255, 18));
    }

    let key_w = fonts.measure_line(item.key, 14.0, 0.0, FontWeight::SemiBold) + 16.0;
    let key_x = x + if item.primary { 16.0 } else { 10.0 };
    let key_rect = Rect::new(key_x, y + (h - 28.0) * 0.5, key_w, 28.0);
    let key_ty = fonts.center_y_in(key_rect.y, key_rect.h, 14.0, FontWeight::SemiBold);
    if item.primary {
        dl.rect(key_rect, 14.0, color::ACCENT_ON.with_alpha(0.16));
        dl.text_weighted(item.key, key_rect.x, key_ty, 14.0, 0.0, FontWeight::SemiBold, color::ACCENT_ON, key_w, 1, TextAlign::Center);
    } else {
        dl.stroked_rect(key_rect, 14.0, Color::rgba_u8(255, 255, 255, 20), color::GLASS_BORDER, 1.0);
        dl.text_weighted(item.key, key_rect.x, key_ty, 14.0, 0.0, FontWeight::SemiBold, color::TEXT_PRIMARY, key_w, 1, TextAlign::Center);
    }

    let text_col = if item.primary { color::ACCENT_ON } else { color::TEXT_PRIMARY.with_alpha(0.88) };
    let tx = key_rect.right() + 10.0;
    let label_ty = fonts.center_y_in(y, h, console::BODY_SIZE, FontWeight::SemiBold);
    dl.text_weighted(
        item.label,
        tx,
        label_ty,
        console::BODY_SIZE,
        0.0,
        FontWeight::SemiBold,
        text_col,
        w - (tx - x) - 10.0,
        1,
        TextAlign::Left,
    );
    w
}

pub fn draw_stats_card(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    rect: Rect,
    items: &[(&str, &str)],
) {
    dl.stroked_rect(rect, radius::CONSOLE_CARD, color::SURFACE, color::SEPARATOR, 1.0);
    if items.is_empty() {
        return;
    }
    let (y1, y2) = fonts.pair_y_in(
        rect.y,
        rect.h,
        console::FOOTNOTE_SIZE,
        FontWeight::Medium,
        console::BODY_SIZE,
        FontWeight::Medium,
        12.0,
    );
    let col_w = rect.w / items.len() as f32;
    for (i, (label, val)) in items.iter().enumerate() {
        let cx = rect.x + col_w * i as f32 + space::L;
        if i > 0 {
            dl.rect(
                Rect::new(rect.x + col_w * i as f32, rect.y + 18.0, 1.0, rect.h - 36.0),
                0.0,
                color::SEPARATOR,
            );
        }
        dl.text_box(
            *label,
            cx,
            y1,
            console::FOOTNOTE_SIZE,
            0.0,
            color::TEXT_SECONDARY,
            col_w - space::L * 1.5,
            1,
            TextAlign::Left,
        );
        dl.text_box(
            *val,
            cx,
            y2,
            console::BODY_SIZE,
            0.0,
            color::TEXT_PRIMARY,
            col_w - space::L * 1.5,
            1,
            TextAlign::Left,
        );
    }
}

pub fn draw_grouped_row(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    rect: Rect,
    title: &str,
    subtitle: &str,
    trailing_value: Option<&str>,
    focused: bool,
    destructive: bool,
) -> Rect {
    let fill = if destructive {
        color::STATUS_ERROR_FILL.with_alpha(if focused { 0.35 } else { 0.16 })
    } else if focused {
        color::SURFACE_RAISED
    } else {
        color::SURFACE
    };
    let border_w = if focused { console::FOCUS_RING } else { 1.0 };
    let border_col = if focused {
        if destructive { color::STATUS_ERROR } else { color::ACCENT }
    } else {
        color::SEPARATOR
    };
    dl.stroked_rect(rect, radius::CONSOLE_ROW, fill, border_col, border_w);

    let left_x = rect.x + space::L;
    if subtitle.is_empty() {
        let ty = fonts.center_y_in(rect.y, rect.h, console::BODY_SIZE, FontWeight::Medium);
        dl.text_box(
            title,
            left_x,
            ty,
            console::BODY_SIZE,
            0.0,
            if destructive { color::STATUS_ERROR_ON } else { color::TEXT_PRIMARY },
            rect.w - 280.0,
            1,
            TextAlign::Left,
        );
    } else {
        let (y1, y2) = fonts.pair_y_in(
            rect.y,
            rect.h,
            console::BODY_SIZE,
            FontWeight::Medium,
            console::CALLOUT_SIZE,
            FontWeight::Medium,
            10.0,
        );
        dl.text_box(
            title,
            left_x,
            y1,
            console::BODY_SIZE,
            0.0,
            if destructive { color::STATUS_ERROR_ON } else { color::TEXT_PRIMARY },
            rect.w - 300.0,
            1,
            TextAlign::Left,
        );
        dl.text_box(
            subtitle,
            left_x,
            y2,
            console::CALLOUT_SIZE,
            0.0,
            color::TEXT_SECONDARY,
            rect.w - 300.0,
            1,
            TextAlign::Left,
        );
    }

    if let Some(val) = trailing_value {
        let val_ty = fonts.center_y_in(rect.y, rect.h, console::BODY_SIZE, FontWeight::Medium);
        dl.text_box(
            val,
            rect.right() - 280.0,
            val_ty,
            console::BODY_SIZE,
            0.0,
            if destructive { color::STATUS_ERROR_ON } else { color::ACCENT },
            256.0,
            1,
            TextAlign::Right,
        );
    } else {
        let chev_ty = fonts.center_y_in(rect.y, rect.h, 22.0, FontWeight::Medium);
        dl.text_box(
            ">",
            rect.right() - 46.0,
            chev_ty,
            22.0,
            0.0,
            color::TEXT_SECONDARY,
            24.0,
            1,
            TextAlign::Right,
        );
    }
    rect
}

pub struct ModalHits {
    pub card: Rect,
    pub buttons: Vec<Rect>,
}

pub fn draw_modal_dialog(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    title: &str,
    subtitle: &str,
    body: &str,
    buttons: &[(&str, bool, bool)],
    focused_btn: usize,
) -> ModalHits {
    let w = dl.width;
    let h = dl.height;
    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, color::BACKGROUND.with_alpha(0.76));

    let card_w = (w - 120.0).min(780.0);
    let pad = 32.0;
    let body_w = card_w - pad * 2.0;
    let title_lines = fonts.layout_lines(title, 28.0, -0.4, FontWeight::ExtraBold, body_w, 2);
    let body_lines = fonts.layout_lines(body, console::CALLOUT_SIZE, 0.0, FontWeight::Medium, body_w, 6);

    let title_h = (title_lines.len() as f32) * 34.0;
    let sub_h = if subtitle.is_empty() { 0.0 } else { 26.0 };
    let body_h = (body_lines.len() as f32) * 24.0;
    let btn_h = 50.0;
    let card_h = pad + title_h + sub_h + 16.0 + body_h + 28.0 + btn_h + pad;

    let card = Rect::new((w - card_w) * 0.5, (h - card_h) * 0.5, card_w, card_h);
    dl.stroked_rect(card, 22.0, color::SURFACE, color::GLASS_BORDER, 1.5);

    let mut cy = card.y + pad;
    for line in &title_lines {
        dl.text_weighted(
            line.as_str(),
            card.x + pad,
            cy,
            28.0,
            -0.4,
            FontWeight::ExtraBold,
            color::TEXT_PRIMARY,
            body_w,
            1,
            TextAlign::Left,
        );
        cy += 34.0;
    }
    if !subtitle.is_empty() {
        dl.text_weighted(
            subtitle,
            card.x + pad,
            cy,
            14.0,
            0.2,
            FontWeight::SemiBold,
            color::ACCENT,
            body_w,
            1,
            TextAlign::Left,
        );
        cy += sub_h;
    }
    cy += 16.0;
    for line in &body_lines {
        dl.text_box(
            line.as_str(),
            card.x + pad,
            cy,
            console::CALLOUT_SIZE,
            0.0,
            color::TEXT_SECONDARY,
            body_w,
            1,
            TextAlign::Left,
        );
        cy += 24.0;
    }

    let btn_y = card.bottom() - pad - btn_h;
    let mut btn_widths = Vec::with_capacity(buttons.len());
    let mut total_w = 0.0;
    for (idx, (label, _, _)) in buttons.iter().enumerate() {
        let bw = (fonts.measure_line(label, console::BODY_SIZE, 0.0, FontWeight::SemiBold) + 44.0).max(120.0);
        btn_widths.push(bw);
        total_w += bw;
        if idx > 0 {
            total_w += space::M;
        }
    }

    let mut bx = card.x + card.w - pad - total_w;
    if bx < card.x + pad {
        bx = card.x + (card.w - total_w) * 0.5;
    }

    let mut hits = Vec::with_capacity(buttons.len());
    for (idx, &(label, primary, destructive)) in buttons.iter().enumerate() {
        let bw = btn_widths[idx];
        let br = Rect::new(bx, btn_y, bw, btn_h);
        let is_focused = idx == focused_btn;
        let fill = if destructive {
            color::STATUS_ERROR_FILL.with_alpha(if is_focused { 0.55 } else { 0.25 })
        } else if primary {
            color::ACCENT
        } else if is_focused {
            color::SURFACE_RAISED
        } else {
            color::GLASS_FILL
        };
        let text_col = if destructive {
            color::STATUS_ERROR_ON
        } else if primary {
            color::ACCENT_ON
        } else {
            color::TEXT_PRIMARY
        };
        if primary {
            dl.rect(br, btn_h * 0.5, fill);
            if is_focused {
                dl.stroked_rect(
                    Rect::new(br.x - 4.0, br.y - 4.0, br.w + 8.0, br.h + 8.0),
                    (btn_h + 8.0) * 0.5,
                    Color::rgba_u8(0, 0, 0, 0),
                    color::ACCENT,
                    3.0,
                );
            }
        } else {
            let border = if is_focused {
                if destructive { color::STATUS_ERROR } else { color::ACCENT }
            } else {
                color::GLASS_BORDER
            };
            dl.stroked_rect(
                br,
                btn_h * 0.5,
                fill,
                border,
                if is_focused { console::FOCUS_RING } else { 1.0 },
            );
        }
        let ty = fonts.center_y_in(br.y, br.h, console::BODY_SIZE, FontWeight::SemiBold);
        dl.text_weighted(
            label,
            br.x,
            ty,
            console::BODY_SIZE,
            0.0,
            FontWeight::SemiBold,
            text_col,
            br.w,
            1,
            TextAlign::Center,
        );
        hits.push(br);
        bx += bw + space::M;
    }

    ModalHits { card, buttons: hits }
}

pub fn draw_toast(dl: &mut DrawList, fonts: &mut FontAtlas, msg: &str) {
    if msg.is_empty() {
        return;
    }
    let w = (fonts.measure_line(msg, console::CALLOUT_SIZE, 0.0, FontWeight::Medium) + 56.0).clamp(260.0, 960.0);
    let h = 48.0;
    let rect = Rect::new((dl.width - w) * 0.5, 108.0, w, h);
    dl.stroked_rect(rect, 24.0, color::SURFACE_RAISED, color::ACCENT.with_alpha(0.6), 1.5);
    let ty = fonts.center_y_in(rect.y, rect.h, console::CALLOUT_SIZE, FontWeight::Medium);
    dl.text_box(msg, rect.x + 16.0, ty, console::CALLOUT_SIZE, 0.0, color::TEXT_PRIMARY, w - 32.0, 1, TextAlign::Center);
}
