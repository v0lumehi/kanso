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
}

pub fn draw_top_bar(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    input: &FrameInput,
    mode: HomeMode,
    total_games: usize,
    selected_idx: usize,
    top_focus: Option<usize>, // 0 = mode toggle pill
    inset: f32,
) -> TopBarHits {
    let y = 40.0;
    let h = 58.0;

    match mode {
        HomeMode::ConsoleHome => {
            let clock = format!("{:02}:{:02}", input.clock_hour, input.clock_minute);
            dl.text_weighted(
                clock,
                inset,
                y + 4.0,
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
            let heading = "KANSO";
            let hy = fonts.center_y_in(y, h, 26.0, FontWeight::SemiBold);
            dl.text_weighted(
                heading,
                inset,
                hy,
                26.0,
                0.8,
                FontWeight::SemiBold,
                color::TEXT_PRIMARY,
                220.0,
                1,
                TextAlign::Left,
            );
            let hw = fonts.measure_line(heading, 26.0, 0.8, FontWeight::SemiBold);
            let counter = if total_games > 0 {
                format!("{} of {}", selected_idx + 1, total_games)
            } else {
                String::from("0 games")
            };
            let cy = fonts.center_y_in(y, h, 18.0, FontWeight::Medium);
            dl.text_box(
                counter,
                inset + hw + 18.0,
                cy,
                18.0,
                0.0,
                color::TEXT_SECONDARY,
                160.0,
                1,
                TextAlign::Left,
            );
        }
    }

    // Right cluster: [Home / Cover Flow] pill + [Battery %] pill
    let right_x = dl.width - inset;
    let pill_text_size = 20.0;
    let pill_gap = 14.0;
    let pill_fill = Color::rgba_u8(0x16, 0x16, 0x19, 0xD4);
    let pill_border = Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x26);

    // 1. Rightmost pill: Battery ([🔋 88%])
    let bat_label = if let Some(bat) = input.battery_percent {
        format!("{bat}%")
    } else {
        String::from("--%")
    };
    let bat_tw = fonts.measure_line(&bat_label, pill_text_size, 0.0, FontWeight::Medium);
    let bat_icon_w = 29.0;
    let bat_w = 20.0 + bat_icon_w + 12.0 + bat_tw + 22.0;
    let bat_rect = Rect::new(right_x - bat_w, y, bat_w, h);
    dl.stroked_rect(bat_rect, h * 0.5, pill_fill, pill_border, 1.2);
    draw_battery_glyph(
        dl,
        bat_rect.x + 20.0,
        bat_rect.y + (h - 14.0) * 0.5,
        input.battery_percent,
        input.charging,
        color::TEXT_PRIMARY,
    );
    let bat_ty = fonts.center_y_in(bat_rect.y, bat_rect.h, pill_text_size, FontWeight::Medium);
    dl.text_weighted(
        bat_label,
        bat_rect.x + 20.0 + bat_icon_w + 12.0,
        bat_ty,
        pill_text_size,
        0.0,
        FontWeight::Medium,
        color::TEXT_PRIMARY,
        bat_tw + 10.0,
        1,
        TextAlign::Left,
    );

    // 2. Left pill: View Toggle ([🏠 Home] / [◫ Cover Flow])
    let mode_text = if mode == HomeMode::ConsoleHome {
        "Cover Flow"
    } else {
        "Home"
    };
    let mode_tw = fonts.measure_line(mode_text, pill_text_size, 0.0, FontWeight::Medium);
    let mode_icon_w = if mode == HomeMode::CoverFlow { 20.0 } else { 22.0 };
    let mode_w = 22.0 + mode_icon_w + 12.0 + mode_tw + 24.0;
    let mode_rect = Rect::new(bat_rect.x - pill_gap - mode_w, y, mode_w, h);
    let mode_focused = top_focus == Some(0);
    dl.stroked_rect(
        mode_rect,
        h * 0.5,
        if mode_focused { color::SURFACE_RAISED } else { pill_fill },
        if mode_focused { color::ACCENT } else { pill_border },
        if mode_focused { console::FOCUS_RING } else { 1.2 },
    );
    let glyph_col = if mode_focused { color::ACCENT } else { color::TEXT_PRIMARY };
    if mode == HomeMode::CoverFlow {
        draw_home_glyph(dl, mode_rect.x + 22.0, mode_rect.y + (h - 19.0) * 0.5, glyph_col);
    } else {
        draw_coverflow_glyph(dl, mode_rect.x + 22.0, mode_rect.y + (h - 16.0) * 0.5, glyph_col);
    }
    let mode_ty = fonts.center_y_in(mode_rect.y, mode_rect.h, pill_text_size, FontWeight::Medium);
    dl.text_weighted(
        mode_text,
        mode_rect.x + 22.0 + mode_icon_w + 12.0,
        mode_ty,
        pill_text_size,
        0.0,
        FontWeight::Medium,
        color::TEXT_PRIMARY,
        mode_tw + 10.0,
        1,
        TextAlign::Left,
    );

    TopBarHits {
        toggle_mode: mode_rect,
    }
}

pub fn draw_glass_pill(dl: &mut DrawList, rect: Rect, r: f32, focused: bool) {
    let border_w = if focused { console::FOCUS_RING } else { 1.0 };
    let border_col = if focused { color::ACCENT } else { color::GLASS_BORDER };
    dl.stroked_rect(rect, r, color::GLASS_FILL, border_col, border_w);
}

fn draw_home_glyph(dl: &mut DrawList, x: f32, y: f32, col: Color) {
    // Crisp pitched roof using dense SDF circles along left and right slopes
    let steps = 12;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let ly = y + 1.5 + 8.0 * t;
        let lx = x + 10.0 - 8.5 * t;
        let rx = x + 10.0 + 8.5 * t;
        dl.rect(Rect::new(lx - 1.05, ly - 1.05, 2.1, 2.1), 1.05, col);
        dl.rect(Rect::new(rx - 1.05, ly - 1.05, 2.1, 2.1), 1.05, col);
    }
    // Left, right, and bottom house frame
    dl.rect(Rect::new(x + 3.2, y + 8.0, 2.0, 10.5), 1.0, col);
    dl.rect(Rect::new(x + 14.8, y + 8.0, 2.0, 10.5), 1.0, col);
    dl.rect(Rect::new(x + 3.2, y + 16.5, 13.6, 2.0), 1.0, col);
    // Outlined doorway
    dl.stroked_rect(
        Rect::new(x + 7.4, y + 11.2, 5.2, 7.2),
        1.2,
        Color::rgba_u8(0, 0, 0, 0),
        col,
        1.5,
    );
}

fn draw_coverflow_glyph(dl: &mut DrawList, x: f32, y: f32, col: Color) {
    dl.stroked_rect(
        Rect::new(x, y + 3.0, 5.0, 10.0),
        1.2,
        Color::rgba_u8(0, 0, 0, 0),
        col.with_alpha(0.68),
        1.6,
    );
    dl.stroked_rect(
        Rect::new(x + 6.5, y + 1.0, 9.0, 14.0),
        2.0,
        Color::rgba_u8(0, 0, 0, 0),
        col,
        1.8,
    );
    dl.stroked_rect(
        Rect::new(x + 17.0, y + 3.0, 5.0, 10.0),
        1.2,
        Color::rgba_u8(0, 0, 0, 0),
        col.with_alpha(0.68),
        1.6,
    );
}

fn draw_battery_glyph(
    dl: &mut DrawList,
    x: f32,
    y: f32,
    pct: Option<u8>,
    charging: bool,
    outline_col: Color,
) {
    dl.stroked_rect(
        Rect::new(x, y, 25.5, 14.0),
        3.5,
        Color::rgba_u8(0, 0, 0, 0),
        outline_col.with_alpha(0.88),
        1.8,
    );
    dl.rect(
        Rect::new(x + 26.5, y + 4.0, 2.5, 6.0),
        1.2,
        outline_col.with_alpha(0.75),
    );
    if let Some(p) = pct {
        let level = p.min(100) as f32 / 100.0;
        let fill_w = (19.5 * level).max(2.5);
        let fill_col = if charging {
            color::STATUS_READY
        } else if p <= 15 {
            color::STATUS_ERROR
        } else {
            color::TEXT_PRIMARY
        };
        dl.rect(Rect::new(x + 3.0, y + 3.0, fill_w, 8.0), 1.5, fill_col);
    }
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
) -> Option<Rect> {
    let pill_h = 48.0;
    let mut x = inset;
    for h in left_hints {
        x += draw_single_hint(dl, fonts, x, y, pill_h, h, false) + space::M;
    }
    let mut rx = dl.width - inset;
    let mut rightmost: Option<Rect> = None;
    for h in right_hints.iter().rev() {
        let w = measure_hint(fonts, h);
        rx -= w;
        draw_single_hint(dl, fonts, rx, y, pill_h, h, true);
        if rightmost.is_none() {
            rightmost = Some(Rect::new(rx, y, w, pill_h));
        }
        rx -= space::M;
    }
    rightmost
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

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        let tenths = (bytes * 10) / (1024 * 1024 * 1024);
        format!("{}.{} GB", tenths / 10, tenths % 10)
    } else if bytes >= 1024 * 1024 {
        let mb = bytes / (1024 * 1024);
        format!("{mb} MB")
    } else {
        let kb = bytes / 1024;
        format!("{kb} KB")
    }
}

pub fn draw_progress_modal(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    title: &str,
    phase: &str,
    bytes_done: u64,
    bytes_total: u64,
    cancelling: bool,
) -> ModalHits {
    let w = dl.width;
    let h = dl.height;
    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, color::BACKGROUND.with_alpha(0.78));

    let card_w = (w - 120.0).min(780.0);
    let pad = 32.0;
    let inner_w = card_w - pad * 2.0;
    let btn_h = 50.0;
    let bar_h = 14.0;
    let card_h = pad + 36.0 + 28.0 + 24.0 + bar_h + 18.0 + 28.0 + 24.0 + btn_h + pad;

    let card = Rect::new((w - card_w) * 0.5, (h - card_h) * 0.5, card_w, card_h);
    dl.stroked_rect(card, 22.0, color::SURFACE, color::GLASS_BORDER, 1.5);

    let mut cy = card.y + pad;
    dl.text_weighted(
        title,
        card.x + pad,
        cy,
        28.0,
        -0.4,
        FontWeight::ExtraBold,
        color::TEXT_PRIMARY,
        inner_w,
        1,
        TextAlign::Left,
    );
    cy += 36.0;

    let phase_label = if cancelling { "Cancelling..." } else { phase };
    dl.text_weighted(
        phase_label,
        card.x + pad,
        cy,
        console::CALLOUT_SIZE,
        0.0,
        FontWeight::Medium,
        color::ACCENT,
        inner_w,
        1,
        TextAlign::Left,
    );
    cy += 28.0 + 24.0;

    let track = Rect::new(card.x + pad, cy, inner_w, bar_h);
    dl.stroked_rect(track, bar_h * 0.5, color::SURFACE_RAISED, color::SEPARATOR, 1.0);
    let frac = if bytes_total > 0 {
        (bytes_done as f32 / bytes_total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if frac > 0.005 {
        let fill_w = (inner_w * frac).max(bar_h);
        dl.rect(Rect::new(track.x, track.y, fill_w, bar_h), bar_h * 0.5, color::ACCENT);
    }
    cy += bar_h + 18.0;

    let stat_line = if bytes_total > 0 {
        let pct = ((bytes_done * 100) / bytes_total).min(100);
        format!("{} / {}  ·  {}%", format_bytes(bytes_done), format_bytes(bytes_total), pct)
    } else {
        String::from("Preparing...")
    };
    dl.text_box(
        stat_line,
        card.x + pad,
        cy,
        console::CALLOUT_SIZE,
        0.0,
        color::TEXT_SECONDARY,
        inner_w,
        1,
        TextAlign::Left,
    );

    let btn_w = 180.0;
    let br = Rect::new(card.x + (card.w - btn_w) * 0.5, card.bottom() - pad - btn_h, btn_w, btn_h);
    dl.stroked_rect(
        br,
        btn_h * 0.5,
        color::SURFACE_RAISED,
        color::ACCENT,
        console::FOCUS_RING,
    );
    let label = if cancelling { "Stopping..." } else { "Cancel" };
    let ty = fonts.center_y_in(br.y, br.h, console::BODY_SIZE, FontWeight::SemiBold);
    dl.text_weighted(
        label,
        br.x,
        ty,
        console::BODY_SIZE,
        0.0,
        FontWeight::SemiBold,
        color::TEXT_PRIMARY,
        br.w,
        1,
        TextAlign::Center,
    );

    ModalHits {
        card,
        buttons: alloc::vec![br],
    }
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
