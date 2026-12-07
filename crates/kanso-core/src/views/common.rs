//! Shared NX2Apple UI components: TopBar, HintBar, StatusChip, PlatformTag, StatsCard, ListRow.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draw::{DrawList, Rect, TextAlign, TextureId};
use crate::font::{FontAtlas, FontWeight};
use crate::library::{GameEntry, GameStatus};
use crate::platform::{FrameInput, UsbMtpDir, UsbMtpState, UsbMtpStatus};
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

#[allow(clippy::too_many_arguments)]
pub fn draw_top_bar(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    input: &FrameInput,
    usb: &UsbMtpStatus,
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
            let heading = "YOUR GAMES";
            let hy = fonts.center_y_in(y, h, 18.0, FontWeight::SemiBold);
            dl.text_weighted(
                heading,
                inset,
                hy,
                18.0,
                2.2,
                FontWeight::SemiBold,
                color::TEXT_PRIMARY,
                260.0,
                1,
                TextAlign::Left,
            );
            let hw = fonts.measure_line(heading, 18.0, 2.2, FontWeight::SemiBold);
            let counter = if total_games > 0 {
                format!("{} of {}", selected_idx + 1, total_games)
            } else {
                String::from("0 games")
            };
            let cy = fonts.center_y_in(y, h, 18.0, FontWeight::Medium);
            dl.text_box(
                counter,
                inset + hw + 14.0,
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
    let bat_rect = draw_battery_pill(dl, fonts, input, right_x, y, h);

    // 2. Left pill: View Toggle ([🏠 Home  L/R] / [◫ Cover Flow  L/R])
    let mode_text = if mode == HomeMode::ConsoleHome {
        "Cover Flow"
    } else {
        "Home"
    };
    let mode_tw = fonts.measure_line(mode_text, pill_text_size, 0.0, FontWeight::Medium);
    let lr_kw = fonts.measure_line("L/R", 13.0, 0.0, FontWeight::SemiBold) + 16.0;
    let mode_icon_w = if mode == HomeMode::CoverFlow { 20.0 } else { 22.0 };
    let mode_w = 20.0 + mode_icon_w + 10.0 + mode_tw + 12.0 + lr_kw + 16.0;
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
        draw_home_glyph(dl, mode_rect.x + 20.0, mode_rect.y + (h - 19.0) * 0.5, glyph_col);
    } else {
        draw_coverflow_glyph(dl, mode_rect.x + 20.0, mode_rect.y + (h - 16.0) * 0.5, glyph_col);
    }
    let mode_ty = fonts.center_y_in(mode_rect.y, mode_rect.h, pill_text_size, FontWeight::Medium);
    let text_x = mode_rect.x + 20.0 + mode_icon_w + 10.0;
    dl.text_weighted(
        mode_text,
        text_x,
        mode_ty,
        pill_text_size,
        0.0,
        FontWeight::Medium,
        color::TEXT_PRIMARY,
        mode_tw + 10.0,
        1,
        TextAlign::Left,
    );
    let lr_rect = Rect::new(
        mode_rect.right() - 16.0 - lr_kw,
        mode_rect.y + (h - 28.0) * 0.5,
        lr_kw,
        28.0,
    );
    dl.stroked_rect(
        lr_rect,
        14.0,
        Color::rgba_u8(255, 255, 255, 22),
        color::GLASS_BORDER,
        1.0,
    );
    let lr_ty = fonts.center_y_in(lr_rect.y, lr_rect.h, 13.0, FontWeight::SemiBold);
    dl.text_weighted(
        "L/R",
        lr_rect.x,
        lr_ty,
        13.0,
        0.0,
        FontWeight::SemiBold,
        color::TEXT_SECONDARY,
        lr_kw,
        1,
        TextAlign::Center,
    );

    draw_usb_pill(dl, fonts, usb, mode_rect.x - pill_gap, y, h);

    TopBarHits {
        toggle_mode: mode_rect,
    }
}

pub fn draw_usb_pill(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    usb: &UsbMtpStatus,
    right_x: f32,
    y: f32,
    h: f32,
) -> Option<Rect> {
    if !matches!(
        usb.state,
        UsbMtpState::Connected | UsbMtpState::Session | UsbMtpState::Transferring
    ) {
        return None;
    }

    let pill_fill = Color::rgba_u8(0x16, 0x16, 0x19, 0xD4);
    let pill_border = Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x26);
    let transferring = usb.state == UsbMtpState::Transferring;
    let session_active = matches!(usb.state, UsbMtpState::Session | UsbMtpState::Transferring);
    let is_usb3 = usb.speed_mps >= 1024;
    let dot_col = if transferring || is_usb3 {
        color::ACCENT
    } else {
        color::STATUS_READY
    };
    let icon_col = if is_usb3 {
        color::ACCENT
    } else {
        color::TEXT_PRIMARY
    };
    let border_col = if transferring || is_usb3 {
        color::ACCENT.with_alpha(0.75)
    } else if session_active {
        color::STATUS_READY.with_alpha(0.55)
    } else {
        pill_border
    };

    if !session_active {
        let usb_w = h;
        let usb_rect = Rect::new(right_x - usb_w, y, usb_w, h);
        dl.stroked_rect(usb_rect, h * 0.5, pill_fill, border_col, 1.2);
        let ix = snap_px(usb_rect.x + (usb_w - 22.0) * 0.5);
        let iy = snap_px(usb_rect.y + (h - 22.0) * 0.5);
        if is_usb3 {
            draw_usb3_bolt_glyph(dl, ix, iy, icon_col);
        } else {
            draw_usb_glyph(dl, ix, iy, icon_col);
        }
        dl.rect(
            Rect::new(usb_rect.right() - 15.0, usb_rect.y + 10.0, 7.0, 7.0),
            3.5,
            dot_col,
        );
        return Some(usb_rect);
    }

    let label = match (transferring, is_usb3) {
        (true, true) => "Syncing 3.0",
        (true, false) => "Syncing",
        (false, true) => "Companion 3.0",
        (false, false) => "Companion",
    };
    let label_size = 18.0;
    let label_w = fonts.measure_line(label, label_size, 0.0, FontWeight::SemiBold);
    let pad_l = 18.0;
    let dot_d = 8.0;
    let icon_w = 22.0;
    let pad_r = 20.0;
    let pill_w = pad_l + dot_d + 10.0 + icon_w + 8.0 + label_w + pad_r;
    let usb_rect = Rect::new(right_x - pill_w, y, pill_w, h);
    dl.stroked_rect(usb_rect, h * 0.5, pill_fill, border_col, 1.4);

    let dot_x = usb_rect.x + pad_l;
    let dot_y = usb_rect.y + (h - dot_d) * 0.5;
    dl.rect(Rect::new(dot_x, dot_y, dot_d, dot_d), dot_d * 0.5, dot_col);

    let icon_x = snap_px(dot_x + dot_d + 10.0);
    let icon_y = snap_px(usb_rect.y + (h - icon_w) * 0.5);
    if is_usb3 {
        draw_usb3_bolt_glyph(dl, icon_x, icon_y, icon_col);
    } else {
        draw_usb_glyph(dl, icon_x, icon_y, icon_col);
    }

    let text_x = icon_x + icon_w + 8.0;
    let text_y = fonts.center_y_in(usb_rect.y, usb_rect.h, label_size, FontWeight::SemiBold);
    dl.text_weighted(
        label,
        text_x,
        text_y,
        label_size,
        0.0,
        FontWeight::SemiBold,
        color::TEXT_PRIMARY,
        label_w + 10.0,
        1,
        TextAlign::Left,
    );

    Some(usb_rect)
}

pub fn draw_battery_pill(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    input: &FrameInput,
    right_x: f32,
    y: f32,
    h: f32,
) -> Rect {
    let pill_text_size = 20.0;
    let pill_fill = Color::rgba_u8(0x16, 0x16, 0x19, 0xD4);
    let pill_border = Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x26);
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
    bat_rect
}

pub fn draw_glass_pill(dl: &mut DrawList, rect: Rect, r: f32, focused: bool) {
    let border_w = if focused { console::FOCUS_RING } else { 1.0 };
    let border_col = if focused { color::ACCENT } else { color::GLASS_BORDER };
    dl.stroked_rect(rect, r, color::GLASS_FILL, border_col, border_w);
}

fn snap_px(v: f32) -> f32 {
    if v >= 0.0 {
        ((v + 0.5) as i32) as f32
    } else {
        ((v - 0.5) as i32) as f32
    }
}

fn draw_usb_glyph(dl: &mut DrawList, x: f32, y: f32, col: Color) {
    let x = snap_px(x);
    let y = snap_px(y);
    // Central vertical trunk
    dl.rect(Rect::new(x + 10.0, y + 4.0, 2.0, 13.0), 0.5, col);
    // Crisp stepped top arrowhead
    dl.rect(Rect::new(x + 10.0, y + 1.0, 2.0, 2.0), 0.5, col);
    dl.rect(Rect::new(x + 8.0, y + 3.0, 6.0, 2.0), 0.5, col);
    // Crisp bottom plug dot
    dl.rect(Rect::new(x + 8.0, y + 16.0, 6.0, 6.0), 3.0, col);
    // Crisp orthogonal left branch + circular node
    dl.rect(Rect::new(x + 4.0, y + 13.0, 6.0, 2.0), 0.5, col);
    dl.rect(Rect::new(x + 4.0, y + 9.0, 2.0, 6.0), 0.5, col);
    dl.rect(Rect::new(x + 2.5, y + 6.0, 5.0, 5.0), 2.5, col);
    // Crisp orthogonal right branch + square node
    dl.rect(Rect::new(x + 12.0, y + 11.0, 6.0, 2.0), 0.5, col);
    dl.rect(Rect::new(x + 16.0, y + 7.0, 2.0, 6.0), 0.5, col);
    dl.rect(Rect::new(x + 15.0, y + 4.0, 4.0, 4.0), 0.8, col);
}

fn draw_usb3_bolt_glyph(dl: &mut DrawList, x: f32, y: f32, col: Color) {
    let x = snap_px(x);
    let y = snap_px(y);
    // Compact 16px-tall bolt silhouette centered vertically to match coverflow icon scale
    for i in 0..=8 {
        let t = i as f32 / 8.0;
        let lx = x + 12.2 + (5.8 - 12.2) * t;
        let rx = if t < 0.85 {
            x + 13.4 + (11.2 - 13.4) * (t / 0.85)
        } else {
            x + 11.2 + (16.2 - 11.2) * ((t - 0.85) / 0.15)
        };
        dl.rect(
            Rect::new(lx, y + 3.0 + i as f32, (rx - lx).max(1.4), 1.25),
            0.4,
            col,
        );
    }
    for i in 0..=8 {
        let t = i as f32 / 8.0;
        let lx = if t < 0.12 {
            x + 5.8 + (10.6 - 5.8) * (t / 0.12)
        } else {
            x + 10.6 + (8.6 - 10.6) * ((t - 0.12) / 0.88)
        };
        let rx = x + 16.2 + (9.8 - 16.2) * t;
        dl.rect(
            Rect::new(lx, y + 11.0 + i as f32, (rx - lx).max(1.4), 1.25),
            0.4,
            col,
        );
    }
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

pub struct HintBarHits {
    pub left: Vec<Rect>,
    pub right: Vec<Rect>,
}

pub fn draw_hint_bar(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    y: f32,
    inset: f32,
    left_hints: &[HintItem<'_>],
    right_hints: &[HintItem<'_>],
) -> HintBarHits {
    let pill_h = 48.0;
    let mut x = inset;
    let mut left = Vec::with_capacity(left_hints.len());
    for h in left_hints {
        let w = draw_single_hint(dl, fonts, x, y, pill_h, h, false);
        left.push(Rect::new(x, y, w, pill_h));
        x += w + space::M;
    }
    let mut rx = dl.width - inset;
    let mut right = Vec::with_capacity(right_hints.len());
    for h in right_hints.iter().rev() {
        let w = measure_hint(fonts, h);
        rx -= w;
        draw_single_hint(dl, fonts, rx, y, pill_h, h, true);
        right.push(Rect::new(rx, y, w, pill_h));
        rx -= space::M;
    }
    right.reverse();
    HintBarHits { left, right }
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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RowTone {
    Normal,
    Destructive,
    Inactive,
}

#[allow(clippy::too_many_arguments)]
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
    let tone = if destructive {
        RowTone::Destructive
    } else {
        RowTone::Normal
    };
    draw_grouped_row_with_tone(
        dl,
        fonts,
        rect,
        title,
        subtitle,
        trailing_value,
        focused,
        tone,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn draw_grouped_row_with_tone(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    rect: Rect,
    title: &str,
    subtitle: &str,
    trailing_value: Option<&str>,
    focused: bool,
    tone: RowTone,
) -> Rect {
    let fill = match tone {
        RowTone::Destructive => {
            color::STATUS_ERROR_FILL.with_alpha(if focused { 0.35 } else { 0.16 })
        }
        RowTone::Inactive => {
            if focused {
                color::SURFACE_RAISED.with_alpha(0.72)
            } else {
                color::SURFACE.with_alpha(0.65)
            }
        }
        RowTone::Normal => {
            if focused {
                color::SURFACE_RAISED
            } else {
                color::SURFACE
            }
        }
    };
    let border_w = if focused { console::FOCUS_RING } else { 1.0 };
    let border_col = if focused {
        match tone {
            RowTone::Destructive => color::STATUS_ERROR,
            RowTone::Inactive => color::TEXT_SECONDARY,
            RowTone::Normal => color::ACCENT,
        }
    } else {
        color::SEPARATOR
    };
    dl.stroked_rect(rect, radius::CONSOLE_ROW, fill, border_col, border_w);

    let title_col = match tone {
        RowTone::Destructive => color::STATUS_ERROR_ON,
        RowTone::Inactive => color::TEXT_SECONDARY,
        RowTone::Normal => color::TEXT_PRIMARY,
    };
    let subtitle_col = match tone {
        RowTone::Inactive => color::TEXT_TERTIARY,
        RowTone::Destructive | RowTone::Normal => color::TEXT_SECONDARY,
    };
    let val_col = match tone {
        RowTone::Destructive => color::STATUS_ERROR_ON,
        RowTone::Inactive => color::TEXT_TERTIARY,
        RowTone::Normal => color::ACCENT,
    };

    let left_x = rect.x + space::L;
    if subtitle.is_empty() {
        let ty = fonts.center_y_in(rect.y, rect.h, console::BODY_SIZE, FontWeight::Medium);
        dl.text_box(
            title,
            left_x,
            ty,
            console::BODY_SIZE,
            0.0,
            title_col,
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
            7.0,
        );
        dl.text_box(
            title,
            left_x,
            y1,
            console::BODY_SIZE,
            0.0,
            title_col,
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
            subtitle_col,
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
            val_col,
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
            subtitle_col,
            24.0,
            1,
            TextAlign::Right,
        );
    }
    rect
}

pub struct ModalHits {
    pub card: Rect,
    pub checkbox: Option<Rect>,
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
    draw_modal_dialog_ex(dl, fonts, title, subtitle, body, None, buttons, focused_btn)
}

#[allow(clippy::too_many_arguments)]
pub fn draw_modal_dialog_ex(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    title: &str,
    subtitle: &str,
    body: &str,
    checkbox: Option<(&str, bool, bool)>,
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
    let chk_h = if checkbox.is_some() { 52.0 } else { 0.0 };
    let chk_gap = if checkbox.is_some() { 18.0 } else { 0.0 };
    let btn_h = 50.0;
    let card_h = pad + title_h + sub_h + 16.0 + body_h + chk_gap + chk_h + 28.0 + btn_h + pad;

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

    let mut chk_hit = None;
    if let Some((chk_label, checked, chk_focused)) = checkbox {
        cy += chk_gap;
        let chk_rect = Rect::new(card.x + pad, cy, body_w, chk_h);
        dl.stroked_rect(
            chk_rect,
            14.0,
            if chk_focused { color::SURFACE_RAISED } else { color::GLASS_FILL },
            if chk_focused { color::ACCENT } else { color::SEPARATOR },
            if chk_focused { console::FOCUS_RING } else { 1.0 },
        );
        let box_rect = Rect::new(chk_rect.x + 16.0, chk_rect.y + (chk_h - 24.0) * 0.5, 24.0, 24.0);
        if checked {
            dl.rect(box_rect, 6.0, color::ACCENT);
            draw_check_glyph(dl, box_rect.x + 5.0, box_rect.y + 7.0, color::ACCENT_ON);
        } else {
            dl.stroked_rect(
                box_rect,
                6.0,
                Color::rgba_u8(0, 0, 0, 0),
                color::GLASS_BORDER,
                1.8,
            );
        }
        let lbl_ty = fonts.center_y_in(chk_rect.y, chk_rect.h, 18.0, FontWeight::Medium);
        dl.text_weighted(
            chk_label,
            box_rect.right() + 14.0,
            lbl_ty,
            18.0,
            0.0,
            FontWeight::Medium,
            color::TEXT_PRIMARY,
            chk_rect.w - 64.0,
            1,
            TextAlign::Left,
        );
        chk_hit = Some(chk_rect);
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
    let suppress_btn_ring = checkbox.is_some_and(|(_, _, chk_f)| chk_f);
    for (idx, &(label, primary, destructive)) in buttons.iter().enumerate() {
        let bw = btn_widths[idx];
        let br = Rect::new(bx, btn_y, bw, btn_h);
        let is_focused = !suppress_btn_ring && idx == focused_btn;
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

    ModalHits {
        card,
        checkbox: chk_hit,
        buttons: hits,
    }
}

fn draw_check_glyph(dl: &mut DrawList, x: f32, y: f32, col: Color) {
    // Downward left leg (0,5) -> (5,10), upward right leg (5,10) -> (14,1)
    for i in 0..=6 {
        let t = i as f32 / 6.0;
        dl.rect(Rect::new(x + 4.5 * t - 1.15, y + 4.5 + 4.5 * t - 1.15, 2.3, 2.3), 1.15, col);
    }
    for i in 0..=10 {
        let t = i as f32 / 10.0;
        dl.rect(Rect::new(x + 4.5 + 9.0 * t - 1.15, y + 9.0 - 9.0 * t - 1.15, 2.3, 2.3), 1.15, col);
    }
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
        checkbox: None,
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

/// The screen the menu leaves on the display while a game or an app starts. `console_mark` is the console of
/// the game as [`crate::library::GameKind::mark`] gives it (its logo), or empty: it stands at the lower right
/// edge, where the console shows its own logo when it starts a game.
#[allow(clippy::too_many_arguments)]
pub fn draw_launch_screen(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    title: &str,
    subtitle: &str,
    console_mark: &str,
    texture: Option<TextureId>,
    is_square: bool,
    elapsed: f32,
) {
    let w = dl.width;
    let h = dl.height;

    // Black, as the console's own screen when it starts a game.
    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, Color::rgba_u8(0x00, 0x00, 0x00, 0xFF));

    let (card_w, card_h, rad) = if is_square {
        (200.0, 200.0, 28.0)
    } else {
        let cw = (w * 0.30).clamp(380.0, 560.0);
        (cw, cw * 9.0 / 16.0, 18.0)
    };
    let card_x = (w - card_w) * 0.5;
    let card_y = (h * 0.41 - card_h * 0.5).max(88.0);
    let card_rect = Rect::new(card_x, card_y, card_w, card_h);

    dl.rect(card_rect.inset(-3.0, -3.0), rad + 2.0, color::SURFACE);
    if let Some(tex) = texture {
        dl.image_flat(tex, card_rect, rad, 1.0, 1.0, 0.0);
    }
    dl.stroked_rect(
        card_rect,
        rad,
        Color::rgba_u8(0, 0, 0, 0),
        color::ACCENT.with_alpha(0.32),
        2.0,
    );

    let title_y = card_rect.bottom() + 34.0;
    let text_w = (w * 0.75).min(1100.0);
    let text_x = (w - text_w) * 0.5;
    dl.text_weighted(
        title,
        text_x,
        title_y,
        34.0,
        -0.4,
        FontWeight::ExtraBold,
        color::TEXT_PRIMARY,
        text_w,
        2,
        TextAlign::Center,
    );

    let lines = if title.len() > 38 { 2.0 } else { 1.0 };
    let sub_y = title_y + 42.0 * lines + 10.0;
    dl.text_weighted(
        subtitle,
        text_x,
        sub_y,
        20.0,
        0.0,
        FontWeight::Medium,
        color::TEXT_SECONDARY,
        text_w,
        1,
        TextAlign::Center,
    );

    let track_w = 220.0;
    let track_h = 5.0;
    let track_x = (w - track_w) * 0.5;
    let track_y = sub_y + 38.0;
    dl.rect(
        Rect::new(track_x, track_y, track_w, track_h),
        track_h * 0.5,
        Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x24),
    );

    let mut cycle = if elapsed > 0.0 { elapsed * 1.45 } else { 0.0 };
    while cycle >= 2.0 {
        cycle -= 2.0;
    }
    let t = if cycle <= 1.0 { cycle } else { 2.0 - cycle };
    let eased = t * t * (3.0 - 2.0 * t);
    let bar_w = 84.0;
    let bar_x = track_x + (track_w - bar_w) * eased;
    dl.rect(
        Rect::new(bar_x, track_y, bar_w, track_h),
        track_h * 0.5,
        color::ACCENT,
    );

    // At the lower right, in the row where the cover flow shows it: the logo stays in its place when a game
    // starts.
    draw_console_mark(
        dl,
        fonts,
        console_mark,
        w - space::GUTTER,
        h - console::MARK_ROW_FROM_BOTTOM,
        console::MARK_ROW_HEIGHT,
        console::MARK_SIZE,
        Color::rgba_u8(0xFF, 0xFF, 0xFF, 0xFF),
    );
}

/// Draws the console of a game as [`crate::library::GameKind::mark`] gives it (its logo), with its right edge
/// at `right_x` and in the middle of the row from `row_y` that is `row_h` high. A logo that has colours gets
/// them; every other mark is drawn in `tone`.
#[allow(clippy::too_many_arguments)]
pub fn draw_console_mark(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    mark: &str,
    right_x: f32,
    row_y: f32,
    row_h: f32,
    size: f32,
    tone: Color,
) {
    if mark.is_empty() {
        return;
    }
    let mark_w = 900.0f32.min(right_x);
    let y = fonts.center_y_in(row_y, row_h, size, FontWeight::Medium);
    let mut chars = mark.chars();
    let layers = match (chars.next(), chars.next()) {
        (Some(ch), None) => crate::logo_glyphs::color_layers(ch),
        _ => &[],
    };
    let mut draw = |text: alloc::string::String, col: Color| {
        dl.text_weighted(
            text,
            right_x - mark_w,
            y,
            size,
            0.0,
            FontWeight::Medium,
            col,
            mark_w,
            1,
            TextAlign::Right,
        );
    };
    if layers.is_empty() {
        draw(alloc::string::String::from(mark), tone);
    }
    for layer in layers {
        let (r, g, b) = layer.rgb;
        draw(alloc::string::String::from(layer.ch), Color::rgba_u8(r, g, b, 0xFF));
    }
}

pub fn draw_startup_screen(
    dl: &mut DrawList,
    _fonts: &mut FontAtlas,
    status: &str,
    progress: f32,
) {
    let w = dl.width;
    let h = dl.height;

    // Pure OLED black matches Horizon OS's Nintendo / Switch launch splash cleanly
    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, Color::rgba_u8(0x00, 0x00, 0x00, 0xFF));

    let wordmark_y = (h * 0.40 - 30.0).max(160.0);
    dl.text_weighted(
        "KANSO",
        0.0,
        wordmark_y,
        54.0,
        8.0,
        FontWeight::ExtraBold,
        color::ACCENT,
        w,
        1,
        TextAlign::Center,
    );

    let track_w = 260.0;
    let track_h = 5.0;
    let track_x = (w - track_w) * 0.5;
    let track_y = wordmark_y + 84.0;
    dl.rect(
        Rect::new(track_x, track_y, track_w, track_h),
        track_h * 0.5,
        Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x22),
    );
    let fill_w = (track_w * progress.clamp(0.04, 1.0)).max(track_h);
    dl.rect(
        Rect::new(track_x, track_y, fill_w, track_h),
        track_h * 0.5,
        color::ACCENT,
    );

    dl.text_weighted(
        status,
        0.0,
        track_y + 26.0,
        18.0,
        0.0,
        FontWeight::Medium,
        color::TEXT_SECONDARY,
        w,
        1,
        TextAlign::Center,
    );
}

pub fn draw_usb_hud(
    dl: &mut DrawList,
    _fonts: &mut FontAtlas,
    usb: &UsbMtpStatus,
) {
    if usb.state != UsbMtpState::Transferring {
        return;
    }

    let w = dl.width;
    let h = dl.height;
    let is_ss = usb.speed_mps >= 1024;
    let speed_tag = if is_ss { "USB 3.0" } else { "USB 2.0" };

    // Floating bottom-right USB transfer progress card (above footer hint bar)
    let card_w = 440.0;
    let card_h = 104.0;
    let card_x = w - space::GUTTER - card_w;
    let card_y = h - 76.0 - card_h - 14.0;
    let card_rect = Rect::new(card_x, card_y, card_w, card_h);
    dl.stroked_rect(
        card_rect,
        radius::CARD,
        Color::rgba_u8(0x14, 0x14, 0x18, 0xEC),
        color::GLASS_BORDER,
        1.2,
    );

    let dir_txt = match usb.dir {
        UsbMtpDir::ToSwitch => "Copying to Switch",
        UsbMtpDir::ToPc => "Copying to PC",
        UsbMtpDir::Copy => "Copying on SD",
        UsbMtpDir::None => "USB Transfer",
    };
    let title_str = format!("{speed_tag}  ·  {dir_txt}");
    dl.text_weighted(
        title_str,
        card_x + 18.0,
        card_y + 14.0,
        15.0,
        0.0,
        FontWeight::SemiBold,
        color::TEXT_SECONDARY,
        260.0,
        1,
        TextAlign::Left,
    );

    if usb.speed_kbs > 0 {
        let mb_s = usb.speed_kbs as f32 / 1024.0;
        let spd_str = format!("{mb_s:.1} MB/s");
        dl.text_weighted(
            spd_str,
            card_x + card_w - 138.0,
            card_y + 14.0,
            15.0,
            0.0,
            FontWeight::SemiBold,
            color::ACCENT,
            120.0,
            1,
            TextAlign::Right,
        );
    }

    let file_label = if usb.name.is_empty() {
        "Transferring file..."
    } else {
        usb.name.as_str()
    };
    dl.text_weighted(
        file_label,
        card_x + 18.0,
        card_y + 38.0,
        18.0,
        0.0,
        FontWeight::SemiBold,
        color::TEXT_PRIMARY,
        card_w - 36.0,
        1,
        TextAlign::Left,
    );

    let bar_x = card_x + 18.0;
    let bar_y = card_y + 72.0;
    let bar_w = card_w - 168.0;
    let bar_h = 8.0;
    dl.rect(Rect::new(bar_x, bar_y, bar_w, bar_h), 4.0, Color::rgba_u8(255, 255, 255, 28));
    let frac = if usb.total > 0 && usb.total != u64::MAX {
        (usb.done as f32 / usb.total as f32).clamp(0.02, 1.0)
    } else {
        0.35
    };
    dl.rect(Rect::new(bar_x, bar_y, (bar_w * frac).max(8.0), bar_h), 4.0, color::ACCENT);

    let done_mb = usb.done as f64 / (1024.0 * 1024.0);
    let bytes_txt = if usb.total > 0 && usb.total != u64::MAX {
        let total_mb = usb.total as f64 / (1024.0 * 1024.0);
        format!("{done_mb:.0} / {total_mb:.0} MiB")
    } else {
        format!("{done_mb:.1} MiB")
    };
    dl.text_box(
        bytes_txt,
        card_x + card_w - 142.0,
        card_y + 66.0,
        14.0,
        0.0,
        color::TEXT_SECONDARY,
        124.0,
        1,
        TextAlign::Right,
    );
}
