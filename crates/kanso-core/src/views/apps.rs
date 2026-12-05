//! Square-tile Apps & Emulators browser view (`Screen::Apps`), opened via `-`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draw::{DrawCmd, DrawList, GradientDir, Rect, TextAlign, TextureId};
use crate::font::{FontAtlas, FontWeight};
use crate::library::{is_emulator_tool, GameEntry};
use crate::platform::{FrameInput, UsbMtpStatus};
use crate::tokens::{color, console, space, Color};
use crate::views::common::{draw_battery_pill, draw_hint_bar, draw_usb_pill, HintItem};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AppsFilter {
    All,
    Emulators,
}

impl AppsFilter {
    pub fn toggle(self) -> Self {
        match self {
            AppsFilter::All => AppsFilter::Emulators,
            AppsFilter::Emulators => AppsFilter::All,
        }
    }
}

pub struct AppsHits {
    pub filter_pills: [Rect; 2],
    /// Maps visible tile tap rect -> index into the full `tools` slice.
    pub tiles: Vec<(usize, Rect)>,
    pub settings_pill: Option<Rect>,
    pub cols: usize,
    pub visible_indices: Vec<usize>,
    pub current_scroll: f32,
    pub max_scroll: f32,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_apps_page(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    input: &FrameInput,
    usb: &UsbMtpStatus,
    tools: &[GameEntry],
    tool_textures: &[TextureId],
    filter: AppsFilter,
    selected: usize,
    scroll_override: Option<f32>,
) -> AppsHits {
    let w = dl.width;
    let h = dl.height;
    let inset = space::GUTTER;

    let visible_indices: Vec<usize> = tools
        .iter()
        .enumerate()
        .filter(|(_, entry)| match filter {
            AppsFilter::All => true,
            AppsFilter::Emulators => is_emulator_tool(entry),
        })
        .map(|(i, _)| i)
        .collect();

    let sel_vis_pos = visible_indices
        .iter()
        .position(|&idx| idx == selected)
        .unwrap_or(0);
    let active_tool_idx = visible_indices.get(sel_vis_pos).copied().unwrap_or(selected);

    // 1. Dark background + subtle blurred backdrop from focused app icon
    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, color::BACKGROUND);
    if let Some(&tex) = tool_textures.get(active_tool_idx) {
        dl.cmds.push(DrawCmd::BlurredBackdrop {
            texture: tex,
            rect: Rect::new(0.0, 0.0, w, h),
            blur_amount: 1.0,
            darken: 0.84,
            opacity: 0.75,
        });
        dl.gradient(
            Rect::new(0.0, 0.0, w, h),
            0.0,
            color::BACKGROUND.with_alpha(0.35),
            color::BACKGROUND.with_alpha(0.96),
            GradientDir::Vertical,
        );
    }

    // 2. Top Header: "Apps  |  N apps" + right battery pill
    let top_y = 40.0;
    let title = "Apps";
    dl.text_weighted(
        title,
        inset,
        top_y + 6.0,
        38.0,
        -0.8,
        FontWeight::ExtraBold,
        color::TEXT_PRIMARY,
        240.0,
        1,
        TextAlign::Left,
    );
    let tw = fonts.measure_line(title, 38.0, -0.8, FontWeight::ExtraBold);
    dl.rect(
        Rect::new(inset + tw + 20.0, top_y + 15.0, 1.5, 26.0),
        0.75,
        color::SEPARATOR,
    );
    let count_lbl = if visible_indices.len() == 1 {
        String::from("1 app")
    } else {
        format!("{} apps", visible_indices.len())
    };
    dl.text_box(
        count_lbl,
        inset + tw + 40.0,
        top_y + 18.0,
        18.0,
        0.0,
        color::TEXT_SECONDARY,
        200.0,
        1,
        TextAlign::Left,
    );

    let bat_rect = draw_battery_pill(dl, fonts, input, w - inset, top_y, 58.0);
    draw_usb_pill(dl, fonts, usb, bat_rect.x - 14.0, top_y, 58.0);

    // 3. Filter pills: [All apps] [Emulators]
    let pill_y = 106.0;
    let pill_h = 42.0;
    let mut fx = inset;
    let mut filter_pills = [Rect::default(); 2];
    for (i, (fkind, label)) in [
        (AppsFilter::All, "All apps"),
        (AppsFilter::Emulators, "Emulators"),
    ]
    .iter()
    .enumerate()
    {
        let active = filter == *fkind;
        let lw = fonts.measure_line(label, 16.0, 0.0, FontWeight::SemiBold);
        let pw = lw + 36.0;
        let r = Rect::new(fx, pill_y, pw, pill_h);
        if active {
            dl.rect(r, pill_h * 0.5, color::ACCENT);
        } else {
            dl.stroked_rect(
                r,
                pill_h * 0.5,
                Color::rgba_u8(255, 255, 255, 16),
                color::GLASS_BORDER,
                1.0,
            );
        }
        let ty = fonts.center_y_in(r.y, r.h, 16.0, FontWeight::SemiBold);
        dl.text_weighted(
            *label,
            r.x,
            ty,
            16.0,
            0.0,
            FontWeight::SemiBold,
            if active { color::ACCENT_ON } else { color::TEXT_SECONDARY },
            r.w,
            1,
            TextAlign::Center,
        );
        filter_pills[i] = r;
        fx += pw + 12.0;
    }

    // 4. Scrollable 1:1 square icon grid
    let cols = if w >= 1700.0 { 5usize } else { 4usize };
    let hint_y = h - 76.0;
    let grid_top = 172.0;
    let grid_bottom = hint_y - 18.0;
    let view_h = (grid_bottom - grid_top).max(200.0);

    let gap_x = 28.0;
    let label_h = 56.0;
    let gap_y = 22.0;
    let avail_w = w - inset * 2.0;
    let tile_s = ((avail_w - gap_x * (cols as f32 - 1.0)) / cols as f32).min(276.0);
    let grid_total_w = cols as f32 * tile_s + (cols as f32 - 1.0) * gap_x;
    let start_x = inset + ((avail_w - grid_total_w) * 0.5).max(0.0);
    let row_step = tile_s + label_h + gap_y;

    let total_rows = visible_indices.len().div_ceil(cols).max(1);
    let focused_row = sel_vis_pos / cols;
    let max_scroll = ((total_rows as f32 * row_step - gap_y) - view_h).max(0.0);
    let auto_scroll = (focused_row as f32 * row_step - (view_h - tile_s - label_h) * 0.35)
        .clamp(0.0, max_scroll);
    let target_scroll = scroll_override.unwrap_or(auto_scroll).clamp(0.0, max_scroll);

    let mut tile_hits = Vec::with_capacity(visible_indices.len());
    if visible_indices.is_empty() {
        dl.text_box(
            "No apps or emulators found in /switch",
            inset,
            grid_top + view_h * 0.4,
            console::HEADLINE_SIZE,
            0.0,
            color::TEXT_SECONDARY,
            avail_w,
            1,
            TextAlign::Center,
        );
    } else {
        dl.cmds.push(DrawCmd::PushClip(Rect::new(
            0.0,
            grid_top - 8.0,
            w,
            view_h + 16.0,
        )));

        for (vis_idx, &tool_idx) in visible_indices.iter().enumerate() {
            let col = vis_idx % cols;
            let row = vis_idx / cols;
            let x = start_x + col as f32 * (tile_s + gap_x);
            let y = grid_top + row as f32 * row_step - target_scroll;
            if y + tile_s + label_h < grid_top - 40.0 || y > grid_bottom + 20.0 {
                continue;
            }
            let rect = Rect::new(x, y, tile_s, tile_s);
            let is_focused = tool_idx == active_tool_idx;
            let entry = &tools[tool_idx];

            if let Some(&tex) = tool_textures.get(tool_idx) {
                dl.image_flat(tex, rect, 20.0, 1.0, 1.0, 0.0);
            } else {
                dl.rect(rect, 20.0, color::SURFACE);
            }

            if is_focused {
                dl.stroked_rect(
                    rect,
                    20.0,
                    Color::rgba_u8(0, 0, 0, 0),
                    color::ACCENT,
                    console::FOCUS_RING,
                );
            } else {
                dl.stroked_rect(
                    rect,
                    20.0,
                    Color::rgba_u8(0, 0, 0, 0),
                    color::GLASS_BORDER,
                    1.0,
                );
            }

            // Subtle corner badge for hbmenu / emulators
            let badge = if entry.path.to_ascii_lowercase().contains("hbmenu") {
                Some(("HBMENU", true))
            } else if is_emulator_tool(entry) {
                Some(("EMU", false))
            } else {
                None
            };
            if let Some((btxt, accent)) = badge {
                let bw = fonts.measure_line(btxt, 12.0, 0.2, FontWeight::SemiBold) + 18.0;
                let bh = 24.0;
                let br = Rect::new(rect.x + 12.0, rect.y + 12.0, bw, bh);
                dl.stroked_rect(
                    br,
                    12.0,
                    color::CHIP_DARK,
                    if accent { color::ACCENT.with_alpha(0.55) } else { color::GLASS_BORDER },
                    1.0,
                );
                let bty = fonts.center_y_in(br.y, br.h, 12.0, FontWeight::SemiBold);
                dl.text_weighted(
                    btxt,
                    br.x,
                    bty,
                    12.0,
                    0.2,
                    FontWeight::SemiBold,
                    if accent { color::ACCENT } else { color::TEXT_PRIMARY },
                    br.w,
                    1,
                    TextAlign::Center,
                );
            }

            // App title + version/author below square icon
            dl.text_weighted(
                entry.title.as_str(),
                x + 4.0,
                rect.bottom() + 10.0,
                18.0,
                0.0,
                FontWeight::SemiBold,
                if is_focused { color::TEXT_PRIMARY } else { color::TEXT_SECONDARY },
                tile_s - 8.0,
                1,
                TextAlign::Left,
            );
            let sub = if !entry.version.is_empty() {
                format!("{}  ·  {}", entry.publisher, entry.version)
            } else {
                entry.publisher.clone()
            };
            dl.text_box(
                sub,
                x + 4.0,
                rect.bottom() + 34.0,
                14.0,
                0.0,
                color::TEXT_TERTIARY,
                tile_s - 8.0,
                1,
                TextAlign::Left,
            );

            tile_hits.push((tool_idx, rect));
        }

        dl.cmds.push(DrawCmd::PopClip);
    }

    // 5. Bottom Hint Bar
    let hints = draw_hint_bar(
        dl,
        fonts,
        hint_y,
        inset,
        &[
            HintItem {
                key: "A",
                label: "Launch",
                primary: true,
            },
            HintItem {
                key: "L/R",
                label: "Filter",
                primary: false,
            },
            HintItem {
                key: "B",
                label: "Games",
                primary: false,
            },
        ],
        &[HintItem {
            key: "+",
            label: "Settings",
            primary: false,
        }],
    );

    AppsHits {
        filter_pills,
        tiles: tile_hits,
        settings_pill: hints.right.first().copied(),
        cols,
        visible_indices,
        current_scroll: target_scroll,
        max_scroll,
    }
}
