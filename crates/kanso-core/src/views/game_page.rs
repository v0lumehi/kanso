//! NX2Apple two-column ConsoleGamePage (`45%` art column + segmented tabs + grouped list).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draw::{DrawCmd, DrawList, Rect, TextAlign, TextureId};
use crate::font::{FontAtlas, FontWeight};
use crate::game_settings::{
    GameDisplayMode, GameFpsCaps, GameFpsMode, GameGraphicsPreset, GameLanguage, GameUpscaler, Switch2LaunchMode,
};
use crate::launch::RomEmulator;
use crate::library::{GameEntry, GameFormat, GameKind, GameStatus};
use crate::tokens::{color, console, radius, space, Color};
use crate::views::common::{
    draw_grouped_row, draw_grouped_row_with_tone, draw_hint_bar, draw_stats_card, draw_tag_pill, HintItem, RowTone,
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GameTab {
    Overview,
    Mods,
    Launch,
}

impl GameTab {
    pub const ALL: [GameTab; 3] = [GameTab::Overview, GameTab::Mods, GameTab::Launch];

    pub fn label(self) -> &'static str {
        match self {
            GameTab::Overview => "Overview",
            GameTab::Mods => "Mods & Patches",
            GameTab::Launch => "Launch Options",
        }
    }

    pub fn next(self) -> Self {
        match self {
            GameTab::Overview => GameTab::Mods,
            GameTab::Mods => GameTab::Launch,
            GameTab::Launch => GameTab::Overview,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            GameTab::Overview => GameTab::Launch,
            GameTab::Mods => GameTab::Overview,
            GameTab::Launch => GameTab::Mods,
        }
    }
}

pub fn launch_tab_shows_fps(game: &GameEntry) -> bool {
    game.kind == crate::library::GameKind::Switch1
        && game.format != crate::library::GameFormat::Rom
        && game.format != crate::library::GameFormat::Nro
}

/// The Launch tab has the "Language" row for the Switch games the Kanso loader starts (Switch 1 and Switch 2).
pub fn launch_tab_shows_language(game: &GameEntry) -> bool {
    matches!(game.kind, GameKind::Switch1 | GameKind::Switch2 | GameKind::EnhancedEdition)
        && game.format != GameFormat::Rom
        && game.format != GameFormat::Nro
}

/// A row of the Overview tab.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OverviewRow {
    Play,
    /// The emulator preference of a ROM.
    Emulator,
    Mods,
    /// Deletes the game folder and its shader files; the save stays.
    DeleteGame,
}

/// The rows of the Overview tab, top to bottom. "Delete Game" is for game folders in `/games/switch1/` and
/// `/games/switch2/`.
pub fn overview_rows(game: &GameEntry) -> Vec<OverviewRow> {
    let mut rows = alloc::vec![OverviewRow::Play];
    if game.format == GameFormat::Rom {
        rows.push(OverviewRow::Emulator);
    }
    rows.push(OverviewRow::Mods);
    if crate::game_delete::can_delete_game(game) {
        rows.push(OverviewRow::DeleteGame);
    }
    rows
}

/// Where a row is on the Overview tab of a game, if the game has it.
pub fn overview_row_index(game: &GameEntry, row: OverviewRow) -> Option<usize> {
    overview_rows(game).iter().position(|r| *r == row)
}

/// A row of the Launch tab.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LaunchRow {
    /// The emulator preference of a ROM.
    Emulator,
    Switch2LaunchMode,
    FrameRate,
    Graphics,
    Upscaler,
    Display,
    Language,
    ImportSave,
    DeletePackages,
}

/// The rows of the Launch tab, top to bottom. Switch 2 game folders offer the optional LayeredFS
/// donor fallback; Switch 1 game folders show the runtime rows and "Import Save"; both have "Language".
pub fn launch_rows(game: &GameEntry) -> Vec<LaunchRow> {
    let mut rows = Vec::new();
    if game.format == GameFormat::Rom {
        rows.push(LaunchRow::Emulator);
    }
    if game.kind == GameKind::Switch2 && game.format == GameFormat::GameFolder {
        rows.push(LaunchRow::Switch2LaunchMode);
    }
    if launch_tab_shows_fps(game) {
        rows.extend([
            LaunchRow::FrameRate,
            LaunchRow::Graphics,
            LaunchRow::Upscaler,
            LaunchRow::Display,
            LaunchRow::Language,
            LaunchRow::ImportSave,
        ]);
    } else if launch_tab_shows_language(game) {
        rows.push(LaunchRow::Language);
    }
    if !game.redundant_packages.is_empty() {
        rows.push(LaunchRow::DeletePackages);
    }
    rows
}

/// Where a row is on the Launch tab of a game, if the game has it.
pub fn launch_row_index(game: &GameEntry, row: LaunchRow) -> Option<usize> {
    launch_rows(game).iter().position(|r| *r == row)
}

pub struct GamePageHits {
    pub tabs: [Rect; 3],
    pub rows: Vec<(usize, Rect)>,
}

fn upscaler_row_display(preset: GameGraphicsPreset, upscaler: GameUpscaler) -> (&'static str, &'static str, RowTone) {
    if preset.bypasses_upscaler() {
        ("Bypassed in Quality (Native 4K) · renders at 2× resolution", "Bypassed (2× Native)", RowTone::Inactive)
    } else {
        ("Choose Tensor AI (3D / 2D), AMD FSR 1, Pixel-Sharp, or Off", upscaler.label(), RowTone::Normal)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_game_page(
    dl: &mut DrawList,
    fonts: &mut FontAtlas,
    game: &GameEntry,
    texture: Option<TextureId>,
    tab: GameTab,
    focused_row: usize,
    rom_emulator: RomEmulator,
    game_fps_mode: GameFpsMode,
    game_fps_caps: GameFpsCaps,
    game_display_mode: GameDisplayMode,
    game_graphics_preset: GameGraphicsPreset,
    game_upscaler: GameUpscaler,
    switch2_launch_mode: Switch2LaunchMode,
    game_language: GameLanguage,
) -> GamePageHits {
    let w = dl.width;
    let h = dl.height;
    let gutter = space::GUTTER;

    // 1. Dark blurred backdrop + heavy obsidian overlay (90%)
    dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, color::BACKGROUND);
    if let Some(tex) = texture {
        dl.cmds.push(DrawCmd::BlurredBackdrop {
            texture: tex,
            rect: Rect::new(0.0, 0.0, w, h),
            blur_amount: 1.0,
            darken: 0.78,
            opacity: 0.9,
        });
    }

    let hint_y = h - 76.0;
    let art_col_w = w * console::ART_COLUMN_SHARE - gutter;
    let right_x = w * console::ART_COLUMN_SHARE + 32.0;
    let right_w = (w - right_x - gutter).min(console::CONTENT_WIDTH);

    // 2. Left Column: Artwork + Tags + 52px Large Title + Subtitle
    let art_w = art_col_w;
    let art_h = art_w / console::TILE_ASPECT;
    let art_rect = Rect::new(gutter, 84.0, art_w, art_h);
    if let Some(tex) = texture {
        dl.image_flat(tex, art_rect, radius::CONSOLE_ART, 1.0, 1.0, 0.0);
    } else {
        dl.rect(art_rect, radius::CONSOLE_ART, color::SURFACE);
    }
    dl.stroked_rect(art_rect, radius::CONSOLE_ART, Color::rgba_u8(0, 0, 0, 0), color::SEPARATOR, 1.5);

    // Pills under artwork
    let tags_y = art_rect.bottom() + 24.0;
    // The console of the game: its logo, without a box.
    let kind_mark = game.kind.mark();
    let mark_size = 22.0;
    let mark_w = fonts.measure_line(&kind_mark, mark_size, 0.0, FontWeight::SemiBold);
    let mark_y = fonts.center_y_in(tags_y, 28.0, mark_size, FontWeight::SemiBold);
    dl.text_weighted(
        kind_mark,
        gutter,
        mark_y,
        mark_size,
        0.0,
        FontWeight::SemiBold,
        color::TEXT_PRIMARY,
        art_w,
        1,
        TextAlign::Left,
    );
    if let Some(format) = game.format.badge() {
        let tx = gutter + mark_w + 16.0;
        let fmt_w = fonts.measure_line(format, 14.0, 0.0, FontWeight::SemiBold) + 22.0;
        draw_tag_pill(dl, fonts, tx + fmt_w, tags_y, format, true);
    }

    // 52px Game Title
    let mut ly = tags_y + 42.0;
    let lines = fonts.layout_lines(&game.title, 44.0, -1.0, FontWeight::ExtraBold, art_w, 3);
    for line in &lines {
        dl.text_box(line.as_str(), gutter, ly, 44.0, -1.0, color::TEXT_PRIMARY, art_w, 1, TextAlign::Left);
        ly += 50.0;
    }

    let mut tid_parts = Vec::new();
    if game.title_id != 0 {
        tid_parts.push(format!("Title ID {}", game.title_id_hex()));
    }
    if game.update_path.is_some() {
        tid_parts.push(String::from("+ Update"));
    }
    if game.dlc_count > 0 {
        tid_parts.push(format!("+ {} DLC", game.dlc_count));
    }
    // A game that is ready needs no status text: only a state that asks for an action is shown.
    if game.status != GameStatus::Ready {
        tid_parts.push(String::from(game.status.label()));
    }
    let tid_line = tid_parts.join("  ·  ");
    dl.text_box(
        tid_line,
        gutter,
        ly + 8.0,
        console::CALLOUT_SIZE,
        0.0,
        color::TEXT_SECONDARY,
        art_w,
        2,
        TextAlign::Left,
    );

    // 3. Right Column: Segmented Tabs (Overview | Mods | Launch)
    let seg_y = 84.0;
    let seg_rect = Rect::new(right_x, seg_y, right_w, console::SEGMENT_HEIGHT);
    dl.stroked_rect(seg_rect, seg_rect.h * 0.5, color::SURFACE, color::SEPARATOR, 1.0);

    let tab_w = (right_w - 8.0) / 3.0;
    let mut tab_rects = [Rect::default(); 3];
    for (idx, t) in GameTab::ALL.iter().enumerate() {
        let r = Rect::new(right_x + 4.0 + idx as f32 * tab_w, seg_y + 4.0, tab_w, seg_rect.h - 8.0);
        let active = *t == tab;
        if active {
            dl.rect(r, r.h * 0.5, color::ACCENT);
        }
        let tab_ty = fonts.center_y_in(r.y, r.h, console::BODY_SIZE, FontWeight::Medium);
        dl.text_box(
            t.label(),
            r.x,
            tab_ty,
            console::BODY_SIZE,
            0.0,
            if active { color::ACCENT_ON } else { color::TEXT_SECONDARY },
            r.w,
            1,
            TextAlign::Center,
        );
        tab_rects[idx] = r;
    }

    // 4. Right Column Body
    let mut cy = seg_y + console::SEGMENT_HEIGHT + space::XL;
    let mut row_hits = Vec::new();

    match tab {
        GameTab::Overview => {
            let stats_rect = Rect::new(right_x, cy, right_w, 88.0);
            let tid_str = game.title_id_hex();
            draw_stats_card(
                dl,
                fonts,
                stats_rect,
                &[
                    ("Last played", game.last_played.as_str()),
                    ("Play time", game.play_time.as_str()),
                    ("Title ID", tid_str.as_str()),
                ],
            );
            cy += 88.0 + space::L;

            let (play_title, play_sub) = if game.status == GameStatus::NeedsExtract {
                (
                    "Unpack Package",
                    if game.format == GameFormat::Nup {
                        "Unpacks the .nup once into a game folder"
                    } else {
                        "Opens unpack options for encrypted .nsp/.nsz packages"
                    },
                )
            } else if game.format == GameFormat::Rom {
                ("Play ROM", game.last_played.as_str())
            } else if game.format == GameFormat::GameFolder {
                let sub = if game.kind == GameKind::Switch2 && switch2_launch_mode == Switch2LaunchMode::LayeredFs {
                    "Starts via kaiHEN LayeredFS using an installed Switch 2 donor"
                } else {
                    "Starts the game folder with Kanso Direct"
                };
                ("Play Game", sub)
            } else {
                ("Play Game", "Direct homebrew / package action")
            };
            let mod_summary = match &game.mods {
                Some(m) => format!("{} installed", m.items.len()),
                None => String::from("None detected"),
            };
            for (row_idx, row) in overview_rows(game).iter().enumerate() {
                let (title, sub, val) = match row {
                    OverviewRow::Play => (play_title, play_sub, "A"),
                    OverviewRow::Emulator => {
                        ("Emulator Core", "Standalone emulator or RetroArch core first", rom_emulator.label())
                    }
                    OverviewRow::Mods => (
                        "Mods & Patches",
                        game.mods.as_ref().map(|m| m.mod_dir.as_str()).unwrap_or("Place mods in /kanso/<tid>/mods/"),
                        mod_summary.as_str(),
                    ),
                    OverviewRow::DeleteGame => {
                        ("Delete Game", "Deletes the game folder and its shader files · the save stays", "Delete")
                    }
                };
                row_hits.push((
                    row_idx,
                    draw_grouped_row(
                        dl,
                        fonts,
                        Rect::new(right_x, cy, right_w, console::ROW_HEIGHT),
                        title,
                        sub,
                        Some(val),
                        focused_row == row_idx,
                        *row == OverviewRow::DeleteGame,
                    ),
                ));
                cy += console::ROW_HEIGHT + space::S;
            }
        }
        GameTab::Mods => {
            if let Some(mods) = &game.mods {
                let step = console::ROW_HEIGHT + space::S;
                let max_list_h = (hint_y - 20.0 - cy).max(console::ROW_HEIGHT);
                let max_vis = (((max_list_h + space::S) / step) as usize).max(1);
                let total_rows = mods.items.len() + 1;
                let start = if total_rows <= max_vis {
                    0
                } else {
                    focused_row.saturating_sub(max_vis / 2).min(total_rows - max_vis)
                };
                let end = (start + max_vis).min(total_rows);

                for row_idx in start..end {
                    let r = Rect::new(right_x, cy, right_w, console::ROW_HEIGHT);
                    if row_idx == 0 {
                        let total = mods.items.len();
                        let status_val = format!("{total}");
                        let sub = format!("{}  ·  {} installed", mods.mod_dir, total);
                        row_hits.push((
                            0,
                            draw_grouped_row(
                                dl,
                                fonts,
                                r,
                                "All Mods & Patches",
                                &sub,
                                Some(&status_val),
                                focused_row == 0,
                                false,
                            ),
                        ));
                    } else if let Some(item) = mods.items.get(row_idx - 1) {
                        row_hits.push((
                            row_idx,
                            draw_grouped_row(
                                dl,
                                fonts,
                                r,
                                &item.name,
                                &item.subtitle,
                                None,
                                focused_row == row_idx,
                                false,
                            ),
                        ));
                    }
                    cy += step;
                }
            } else {
                row_hits.push((
                    0,
                    draw_grouped_row(
                        dl,
                        fonts,
                        Rect::new(right_x, cy, right_w, console::ROW_HEIGHT),
                        "No Mods Installed",
                        "Place mods in /kanso/<tid>/mods/ or exefs_patches/",
                        Some("Empty"),
                        focused_row == 0,
                        false,
                    ),
                ));
            }
        }
        GameTab::Launch => {
            struct RowView<'a> {
                title: &'a str,
                sub: String,
                val: String,
                tone: RowTone,
            }
            let mut rows: Vec<RowView<'_>> = Vec::new();
            for row in launch_rows(game) {
                rows.push(match row {
                    LaunchRow::Emulator => RowView {
                        title: "Emulator Preference",
                        sub: String::from("Standalone emulator or RetroArch core first"),
                        val: String::from(rom_emulator.label()),
                        tone: RowTone::Normal,
                    },
                    LaunchRow::Switch2LaunchMode => RowView {
                        title: "Launch Mode",
                        sub: String::from("Kanso Direct (default) · LayeredFS (Donor) fallback via kaiHEN"),
                        val: String::from(switch2_launch_mode.label()),
                        tone: RowTone::Normal,
                    },
                    LaunchRow::FrameRate => RowView {
                        title: "Frame Rate Target",
                        sub: String::from(game_fps_caps.subtitle()),
                        val: String::from(game_fps_caps.label_for(game_fps_mode)),
                        tone: RowTone::Normal,
                    },
                    LaunchRow::Graphics => RowView {
                        title: "Graphics",
                        sub: String::from("Auto: Tensor AI · Quality: 4K · Performance · Pixel-Art · Off"),
                        val: String::from(game_graphics_preset.label()),
                        tone: RowTone::Normal,
                    },
                    LaunchRow::Upscaler => {
                        let (sub, val, tone) = upscaler_row_display(game_graphics_preset, game_upscaler);
                        RowView { title: "Upscaler", sub: String::from(sub), val: String::from(val), tone }
                    }
                    LaunchRow::Display => RowView {
                        title: "Display Profile",
                        sub: String::from("Simulate Docked for native 1080p · Switch to Handheld if Touch is needed"),
                        val: String::from(game_display_mode.label()),
                        tone: RowTone::Normal,
                    },
                    LaunchRow::Language => {
                        // The loader tells the language; a Switch 2 game started through a donor does not go
                        // through it.
                        let donor = game.kind == GameKind::Switch2
                            && game.format == GameFormat::GameFolder
                            && switch2_launch_mode == Switch2LaunchMode::LayeredFs;
                        RowView {
                            title: "Language",
                            sub: String::from(if donor {
                                "Kanso Direct only · not used in LayeredFS (Donor) mode"
                            } else {
                                "Auto: console language · a language the game lacks falls back to a close one"
                            }),
                            val: String::from(game_language.label()),
                            tone: if donor { RowTone::Inactive } else { RowTone::Normal },
                        }
                    }
                    LaunchRow::ImportSave => RowView {
                        title: "Import Save",
                        sub: String::from("Pick a save folder on the SD card: nx2-flow, JKSV, Checkpoint …"),
                        val: String::from("Browse"),
                        tone: RowTone::Normal,
                    },
                    LaunchRow::DeletePackages => RowView {
                        title: "Delete Source Packages",
                        sub: format!(
                            "{} redundant archive(s) — game is already unpacked",
                            game.redundant_packages.len()
                        ),
                        val: String::from("Free Space"),
                        tone: RowTone::Destructive,
                    },
                });
            }
            if rows.is_empty() {
                rows.push(RowView {
                    title: "No Launch Options",
                    sub: String::from("This title has no per-game settings"),
                    val: String::new(),
                    tone: RowTone::Inactive,
                });
            }

            let step = console::ROW_HEIGHT + space::S;
            let max_list_h = (hint_y - 20.0 - cy).max(console::ROW_HEIGHT);
            let max_vis = (((max_list_h + space::S) / step) as usize).max(1);
            let total_rows = rows.len();
            let start = if total_rows <= max_vis {
                0
            } else {
                focused_row.saturating_sub(max_vis / 2).min(total_rows - max_vis)
            };
            let end = (start + max_vis).min(total_rows);
            for (row_idx, row) in rows.iter().enumerate().take(end).skip(start) {
                let r = Rect::new(right_x, cy, right_w, console::ROW_HEIGHT);
                row_hits.push((
                    row_idx,
                    draw_grouped_row_with_tone(
                        dl,
                        fonts,
                        r,
                        row.title,
                        row.sub.as_str(),
                        (!row.val.is_empty()).then_some(row.val.as_str()),
                        focused_row == row_idx,
                        row.tone,
                    ),
                ));
                cy += step;
            }
        }
    }

    // 5. Hint Bar. The Mods tab is a list to read: A does nothing there.
    let mut hints = Vec::new();
    hints.push(HintItem { key: "X", label: "Play", primary: true });
    if tab != GameTab::Mods {
        hints.push(HintItem { key: "A", label: "Select", primary: false });
    }
    hints.push(HintItem { key: "L/R", label: "Switch Tab", primary: false });
    draw_hint_bar(dl, fonts, hint_y, gutter, &hints, &[HintItem { key: "B", label: "Back", primary: false }]);

    GamePageHits { tabs: tab_rects, rows: row_hits }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::preview_sample_library;

    fn render_launch_tab(preset: GameGraphicsPreset, upscaler: GameUpscaler) -> DrawList {
        let games = preview_sample_library();
        let game = games.iter().find(|g| launch_tab_shows_fps(g)).expect("sample library has Switch 1 title");
        let mut dl = DrawList::default();
        dl.clear(1920.0, 1080.0);
        let mut fonts = FontAtlas::new();
        draw_game_page(
            &mut dl,
            &mut fonts,
            game,
            None,
            GameTab::Launch,
            2,
            RomEmulator::default(),
            GameFpsMode::Fps60,
            GameFpsCaps::default(),
            GameDisplayMode::Docked,
            preset,
            upscaler,
            Switch2LaunchMode::Direct,
            GameLanguage::Auto,
        );
        dl
    }

    fn find_text_color(dl: &DrawList, needle: &str) -> Option<Color> {
        dl.cmds.iter().find_map(|cmd| match cmd {
            DrawCmd::Text { text, color, .. } if text == needle => Some(*color),
            _ => None,
        })
    }

    /// Only Switch 2 unpacked game folders offer the optional LayeredFS (Donor) launch mode;
    /// Switch 1 titles, ROMs, NROs, and packages never offer a launch mode or donor.
    #[test]
    fn only_switch2_folders_offer_launch_mode_fallback() {
        let mut fonts = FontAtlas::new();
        for game in &preview_sample_library() {
            let is_s2_folder = game.kind == GameKind::Switch2 && game.format == GameFormat::GameFolder;
            let launch_mode_rows = launch_rows(game).iter().filter(|r| **r == LaunchRow::Switch2LaunchMode).count();
            assert_eq!(launch_mode_rows, usize::from(is_s2_folder), "{}", game.title);

            if !is_s2_folder {
                for tab in GameTab::ALL {
                    let mut dl = DrawList::default();
                    dl.clear(1920.0, 1080.0);
                    draw_game_page(
                        &mut dl,
                        &mut fonts,
                        game,
                        None,
                        tab,
                        0,
                        RomEmulator::default(),
                        GameFpsMode::Fps60,
                        GameFpsCaps::default(),
                        GameDisplayMode::Docked,
                        GameGraphicsPreset::Auto,
                        GameUpscaler::Auto,
                        Switch2LaunchMode::LayeredFs,
                        GameLanguage::Auto,
                    );
                    for cmd in &dl.cmds {
                        if let DrawCmd::Text { text, .. } = cmd {
                            let lower = text.to_ascii_lowercase();
                            assert!(
                                !lower.contains("donor")
                                    && !lower.contains("layeredfs")
                                    && !lower.contains("launch mode"),
                                "{}: {text}",
                                game.title
                            );
                        }
                    }
                }
            }
            let emulator_rows = launch_rows(game).iter().filter(|r| **r == LaunchRow::Emulator).count();
            assert_eq!(emulator_rows, usize::from(game.format == GameFormat::Rom), "{}", game.title);
        }
    }

    /// Switch 1 and Switch 2 titles have the "Language" row; ROMs and homebrew do not.
    #[test]
    fn switch_titles_have_the_language_row() {
        for game in &preview_sample_library() {
            let rows = launch_rows(game);
            let language_rows = rows.iter().filter(|r| **r == LaunchRow::Language).count();
            assert_eq!(language_rows, usize::from(launch_tab_shows_language(game)), "{}", game.title);
            if launch_tab_shows_fps(game) {
                assert_eq!(
                    launch_row_index(game, LaunchRow::Language),
                    launch_row_index(game, LaunchRow::Display).map(|i| i + 1),
                    "{}",
                    game.title
                );
            }
            if matches!(game.format, GameFormat::Rom | GameFormat::Nro) || game.kind == GameKind::Homebrew {
                assert_eq!(language_rows, 0, "{}", game.title);
            }
        }

        let mut s2 = preview_sample_library()
            .into_iter()
            .find(|g| g.kind == GameKind::Switch2)
            .expect("sample library has a Switch 2 title");
        s2.format = GameFormat::GameFolder;
        s2.redundant_packages.clear();
        assert_eq!(launch_rows(&s2), alloc::vec![LaunchRow::Switch2LaunchMode, LaunchRow::Language]);

        // The value column shows the chosen language; a donor launch does not use it.
        let mut fonts = FontAtlas::new();
        for (mode, sub) in [
            (Switch2LaunchMode::Direct, "Auto: console language · a language the game lacks falls back to a close one"),
            (Switch2LaunchMode::LayeredFs, "Kanso Direct only · not used in LayeredFS (Donor) mode"),
        ] {
            let mut dl = DrawList::default();
            dl.clear(1920.0, 1080.0);
            draw_game_page(
                &mut dl,
                &mut fonts,
                &s2,
                None,
                GameTab::Launch,
                0,
                RomEmulator::default(),
                GameFpsMode::Fps60,
                GameFpsCaps::default(),
                GameDisplayMode::Docked,
                GameGraphicsPreset::Auto,
                GameUpscaler::Auto,
                mode,
                GameLanguage::Russian,
            );
            let texts: Vec<&str> = dl
                .cmds
                .iter()
                .filter_map(|c| match c {
                    DrawCmd::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(texts.contains(&"Language"));
            assert!(texts.contains(&"Russian"));
            assert!(texts.contains(&sub), "{texts:?}");
        }
    }

    #[test]
    fn quality_preset_displays_bypassed_dimmed_upscaler_row() {
        let dl = render_launch_tab(GameGraphicsPreset::Quality, GameUpscaler::Fsr1);
        assert_eq!(find_text_color(&dl, "Bypassed (2× Native)"), Some(color::TEXT_TERTIARY));
        assert_eq!(find_text_color(&dl, GameUpscaler::Fsr1.label()), None);
        assert_eq!(find_text_color(&dl, "Upscaler"), Some(color::TEXT_SECONDARY));
    }

    #[test]
    fn non_quality_presets_display_active_upscaler_row() {
        for preset in [
            GameGraphicsPreset::Auto,
            GameGraphicsPreset::Performance,
            GameGraphicsPreset::PixelArt,
            GameGraphicsPreset::Off,
        ] {
            let dl = render_launch_tab(preset, GameUpscaler::Fsr1);
            assert_eq!(find_text_color(&dl, "Bypassed (2× Native)"), None);
            assert_eq!(find_text_color(&dl, GameUpscaler::Fsr1.label()), Some(color::ACCENT));
            assert_eq!(find_text_color(&dl, "Upscaler"), Some(color::TEXT_PRIMARY));
        }
    }
}
