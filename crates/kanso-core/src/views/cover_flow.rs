//! NX2Apple iOS Cover Flow view (`CoverFlowView`):
//! GPU-blurred cover backdrop, "YOUR GAMES  1 of N" top bar, 3D perspective carousel
//! (`stride = cover * 0.64`, `rotY = -near * 24 deg`, `scale = 1 - |near| * 0.22`),
//! centered 32px title + status + Play & Settings pills.

use alloc::format;
use alloc::vec::Vec;

use crate::draw::{DrawCmd, DrawList, GradientDir, Rect, TextAlign, TextureId};
use crate::font::{FontAtlas, FontWeight};
use crate::library::{GameEntry, GameStatus};
use crate::platform::FrameInput;
use crate::tokens::{color, console, space, Color};
use crate::views::common::{
    draw_hint_bar, draw_status_chip, draw_top_bar, HintItem, HomeMode, TopBarHits,
};

pub struct CoverFlowHits {
    pub top_bar: TopBarHits,
    pub apps_pill: Option<Rect>,
    pub settings_pill: Option<Rect>,
    pub play_pill: Rect,
    pub details_pill: Rect,
    pub cards: Vec<(usize, Rect)>,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_cover_flow(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    input: &FrameInput,
    games: &[GameEntry],
    textures: &[TextureId],
    selected: usize,
    flow_pos: f32,
    top_focus: Option<usize>,
    action_focus: Option<usize>,
) -> CoverFlowHits {
    let w = dl.width;
    let h = dl.height;
    let inset = space::GUTTER;

    // 1. Background canvas + darkened blurred cover backdrop
    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, color::BACKGROUND);
    if let Some(&tex) = textures.get(selected) {
        dl.cmds.push(DrawCmd::BlurredBackdrop {
            texture: tex,
            rect: Rect::new(0.0, 0.0, w, h),
            blur_amount: 1.0,
            darken: 0.56,
            opacity: 1.0,
        });
        dl.gradient(
            Rect::new(0.0, h * 0.25, w, h * 0.75),
            0.0,
            color::BACKGROUND.with_alpha(0.0),
            color::BACKGROUND.with_alpha(0.96),
            GradientDir::Vertical,
        );
    }

    // 2. Top Bar ("YOUR GAMES   1 of N" + glass chips)
    let top_bar = draw_top_bar(
        dl,
        fonts,
        input,
        HomeMode::CoverFlow,
        games.len(),
        selected,
        top_focus,
        inset,
    );

    if games.is_empty() {
        let hints = draw_hint_bar(
            dl,
            fonts,
            h - 76.0,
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
        return CoverFlowHits {
            top_bar,
            apps_pill: hints.left.first().copied(),
            settings_pill: hints.right.first().copied(),
            play_pill: Rect::default(),
            details_pill: Rect::default(),
            cards: Vec::new(),
        };
    }

    // 3. Carousel Geometry (matching CoverFlowView.swift, adaptive for Handheld 864p vs Docked 1080p+)
    let compact = h < 960.0;
    let raw_w = (w * 0.44).clamp(460.0, 820.0);
    let cover_h = (raw_w * 9.0 / 16.0).min(if compact { h * 0.39 } else { h * 0.44 });
    let cover_w = cover_h * 16.0 / 9.0;
    let stride = cover_w * 0.64;
    let center_x = w * 0.5;
    let center_y = if compact { h * 0.37 } else { h * 0.42 };

    // Draw back-to-front so centered card overlaps neighbours cleanly
    let mut order: Vec<(usize, f32)> = (0..games.len())
        .map(|i| (i, (i as f32 - flow_pos).abs()))
        .collect();
    order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(core::cmp::Ordering::Equal));

    let mut card_hits = Vec::new();
    for (idx, dist) in order {
        if dist > 4.2 {
            continue;
        }
        let place = idx as f32 - flow_pos;
        let near = place.clamp(-1.0, 1.0);
        let far = if place > 1.0 {
            place - 1.0
        } else if place < -1.0 {
            place + 1.0
        } else {
            0.0
        };

        let rot_deg = -near * 24.0;
        let scale = (1.0 - near.abs() * 0.22 - far.abs() * 0.04).max(0.52);
        let card_w = cover_w * scale;
        let card_h = cover_h * scale;
        let cx = center_x + place * stride;
        let cy = center_y;
        let brightness = -near.abs() * 0.25 - far.abs().min(1.0) * 0.12;
        let card_radius = cover_w * 0.03;

        let game = &games[idx];
        let saturation = if game.status == GameStatus::Ready || idx == selected {
            1.0
        } else {
            0.25
        };

        if let Some(&tex) = textures.get(idx) {
            dl.image_perspective_y(
                tex,
                cx,
                cy,
                card_w,
                card_h,
                rot_deg,
                0.35,
                card_radius,
                1.0,
                saturation,
                brightness,
            );
        }

        // Centered card badge + cream focus border
        if dist < 0.35 {
            let flat = Rect::new(cx - card_w * 0.5, cy - card_h * 0.5, card_w, card_h);
            draw_status_chip(dl, fonts, flat.x + 14.0, flat.y + 14.0, game, false);
            if top_focus.is_none() && action_focus.is_none() {
                dl.stroked_rect(
                    flat,
                    card_radius,
                    Color::rgba_u8(0, 0, 0, 0),
                    color::ACCENT.with_alpha(0.9),
                    3.0,
                );
            }
            if !game.has_artwork() {
                dl.text_box(
                    game.title.as_str(),
                    flat.x + 28.0,
                    flat.bottom() - 88.0,
                    28.0,
                    -0.4,
                    color::ACCENT.with_alpha(0.92),
                    flat.w - 56.0,
                    2,
                    TextAlign::Left,
                );
            }
        }
        card_hits.push((idx, Rect::new(cx - card_w * 0.5, cy - card_h * 0.5, card_w, card_h)));
    }

    // 4. Centered Title, Metadata & Action Pills under the Cover Flow deck
    let info_y = center_y + cover_h * 0.5 + if compact { 20.0 } else { 34.0 };
    let game = &games[selected];

    let title_lines = fonts.layout_lines(&game.title, console::TITLE_SIZE, -0.6, FontWeight::ExtraBold, 860.0, 2);
    let mut ty = info_y;
    for line in &title_lines {
        dl.text_box(
            line.as_str(),
            center_x - 430.0,
            ty,
            console::TITLE_SIZE,
            -0.6,
            color::TEXT_PRIMARY,
            860.0,
            1,
            TextAlign::Center,
        );
        ty += 38.0;
    }

    let meta = if game.version.is_empty() {
        format!("{}  ·  {}", game.kind.label(), game.format.label())
    } else {
        format!(
            "{}  ·  {}  ·  {}",
            game.version,
            game.kind.label(),
            game.format.label()
        )
    };
    dl.text_box(
        meta,
        center_x - 360.0,
        ty + 4.0,
        console::CALLOUT_SIZE,
        0.0,
        color::TEXT_SECONDARY,
        720.0,
        1,
        TextAlign::Center,
    );

    // Cream Play/Unpack pill + Details pill centered underneath
    let pill_y = ty + if compact { 32.0 } else { 40.0 };
    let play_w = 210.0;
    let details_w = 180.0;
    let pill_h = 52.0;
    let total_w = play_w + space::M + details_w;
    let play_rect = Rect::new(center_x - total_w * 0.5, pill_y, play_w, pill_h);
    let details_rect = Rect::new(play_rect.right() + space::M, pill_y, details_w, pill_h);

    let play_label = if game.status == GameStatus::Ready {
        "Play"
    } else {
        "Unpack"
    };
    dl.rect(play_rect, pill_h * 0.5, color::ACCENT);
    if action_focus == Some(0) {
        dl.stroked_rect(
            Rect::new(play_rect.x - 4.0, play_rect.y - 4.0, play_rect.w + 8.0, play_rect.h + 8.0),
            (pill_h + 8.0) * 0.5,
            Color::rgba_u8(0, 0, 0, 0),
            color::ACCENT,
            console::FOCUS_RING,
        );
    }
    let play_ty = fonts.center_y_in(play_rect.y, play_rect.h, console::BODY_SIZE, FontWeight::SemiBold);
    dl.text_weighted(
        play_label,
        play_rect.x,
        play_ty,
        console::BODY_SIZE,
        0.0,
        FontWeight::SemiBold,
        color::ACCENT_ON,
        play_rect.w,
        1,
        TextAlign::Center,
    );

    let details_focused = action_focus == Some(1);
    dl.stroked_rect(
        details_rect,
        pill_h * 0.5,
        if details_focused { color::SURFACE_RAISED } else { color::GLASS_FILL },
        if details_focused { color::ACCENT } else { color::GLASS_BORDER },
        if details_focused { console::FOCUS_RING } else { 1.0 },
    );
    let details_ty = fonts.center_y_in(details_rect.y, details_rect.h, console::BODY_SIZE, FontWeight::SemiBold);
    dl.text_weighted(
        "Game Details",
        details_rect.x,
        details_ty,
        console::BODY_SIZE,
        0.0,
        FontWeight::SemiBold,
        color::TEXT_PRIMARY,
        details_rect.w,
        1,
        TextAlign::Center,
    );

    // 5. Bottom Hint Bar
    let hints = draw_hint_bar(
        dl,
        fonts,
        h - 76.0,
        inset,
        &[
            HintItem {
                key: "A",
                label: play_label,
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

    CoverFlowHits {
        top_bar,
        apps_pill: hints.left.get(2).copied(),
        settings_pill: hints.right.first().copied(),
        play_pill: play_rect,
        details_pill: details_rect,
        cards: card_hits,
    }
}
