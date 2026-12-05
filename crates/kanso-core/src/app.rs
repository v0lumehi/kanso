//! Core application state machine, controller navigation, and view coordinator.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draw::{DrawList, TextAlign, TextureId};
use crate::font::FontAtlas;
use crate::image::RgbaImage;
use crate::layeredfs::{find_unpacker_nro, launch_game, restore_previous, LaunchMode};
use crate::library::{load_cover_or_placeholder, preview_sample_library, scan_library, GameEntry, GameStatus};
use crate::platform::{FrameInput, InputAction, PlatformFs, PlatformSys};
use crate::tokens::{color, console};
use crate::views::common::{draw_modal_dialog, draw_toast, HomeMode};
use crate::views::console_home::draw_console_home;
use crate::views::cover_flow::draw_cover_flow;
use crate::views::game_page::{draw_game_page, GameTab};
use crate::views::settings::draw_settings_page;
use crate::motion::{AnimValue, SpringValue};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Home,
    GamePage,
    Settings,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HomeFocus {
    TopBar(usize),
    Cards,
    CoverActions(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModalState {
    UnpackPrompt {
        game_idx: usize,
        focused: usize,
        unpacker: Option<(&'static str, &'static str)>,
    },
    DeletePackagesConfirm {
        game_idx: usize,
        focused: usize,
    },
}

pub struct KansoApp {
    pub games: Vec<GameEntry>,
    pub cover_images: Vec<RgbaImage>,
    pub textures: Vec<TextureId>,
    pub screen: Screen,
    pub home_mode: HomeMode,
    pub selected: usize,
    pub prev_selected: usize,
    pub home_focus: HomeFocus,
    pub modal: Option<ModalState>,
    pub game_tab: GameTab,
    pub game_row: usize,
    pub settings_row: usize,
    pub launch_mode: LaunchMode,
    pub games_root: String,
    pub donor_tid: String,
    pub show_fps: bool,
    pub show_homebrew: bool,
    pub sample_fallback: bool,
    pub toast_msg: String,
    pub toast_timer: f32,
    pub fonts: FontAtlas,
    pub draw_list: DrawList,

    // Smooth NX2Apple animations
    pub row_offset: AnimValue,
    pub art_fade: AnimValue,
    pub focus_scale: AnimValue,
    pub cover_flow_pos: SpringValue,
    fps_smooth: f32,
}

impl KansoApp {
    pub fn new(fs: &dyn PlatformFs, sys: &dyn PlatformSys, sample_fallback: bool) -> Self {
        let games_root = String::from("/games");
        let host_pid = sys.current_program_id();
        let donor_tid = if host_pid != 0 {
            format!("{host_pid:016x}")
        } else {
            String::from("0100000000010000")
        };

        let show_homebrew = false;
        let mut games = scan_library(fs, &games_root, show_homebrew);
        if games.is_empty() && sample_fallback {
            games = preview_sample_library();
        }
        let cover_images: Vec<RgbaImage> = games
            .iter()
            .map(|g| load_cover_or_placeholder(fs, g))
            .collect();

        Self {
            games,
            cover_images,
            textures: Vec::new(),
            screen: Screen::Home,
            home_mode: HomeMode::ConsoleHome,
            selected: 0,
            prev_selected: 0,
            home_focus: HomeFocus::Cards,
            modal: None,
            game_tab: GameTab::Overview,
            game_row: 0,
            settings_row: 0,
            launch_mode: LaunchMode::Auto,
            games_root,
            donor_tid,
            show_fps: false,
            show_homebrew,
            sample_fallback,
            toast_msg: String::new(),
            toast_timer: 0.0,
            fonts: FontAtlas::new(),
            draw_list: DrawList::default(),
            row_offset: AnimValue::new(0.0, console::MOTION_ROW),
            art_fade: AnimValue::new(1.0, console::MOTION_ARTWORK),
            focus_scale: AnimValue::new(console::FOCUS_SCALE, console::MOTION_ROW),
            cover_flow_pos: SpringValue::new(0.0, 0.24, 0.12),
            fps_smooth: 60.0,
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast_msg = msg.into();
        self.toast_timer = 3.5;
    }

    pub fn select_game(&mut self, index: usize, immediate: bool) {
        if self.games.is_empty() {
            return;
        }
        let clamped = index.min(self.games.len() - 1);
        if clamped != self.selected {
            self.prev_selected = self.selected;
            self.selected = clamped;
            if immediate {
                self.art_fade.set_immediate(1.0);
            } else {
                self.art_fade.set_immediate(0.0);
                self.art_fade.set_target(1.0, console::MOTION_ARTWORK);
            }
        }
        if immediate {
            self.row_offset.set_immediate(clamped as f32);
            self.cover_flow_pos.set_immediate(clamped as f32);
        } else {
            self.row_offset.set_target(clamped as f32, console::MOTION_ROW);
            self.cover_flow_pos.set_target(clamped as f32);
        }
    }

    pub fn rescan(&mut self, fs: &dyn PlatformFs, sample_fallback: bool) {
        let mut games = scan_library(fs, &self.games_root, self.show_homebrew);
        if games.is_empty() && sample_fallback {
            games = preview_sample_library();
        }
        self.cover_images = games
            .iter()
            .map(|g| load_cover_or_placeholder(fs, g))
            .collect();
        self.games = games;
        self.textures.clear();
        self.modal = None;
        self.home_focus = HomeFocus::Cards;
        self.select_game(0, true);
        self.set_toast(format!("Library scanned: {} item(s)", self.games.len()));
    }

    pub fn update(&mut self, input: &FrameInput, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        let dt = input.dt.clamp(0.001, 0.05);
        self.row_offset.step(dt);
        self.art_fade.step(dt);
        self.focus_scale.step(dt);
        self.cover_flow_pos.step(dt);

        if input.dt > 0.0005 {
            let inst = 1.0 / input.dt;
            self.fps_smooth = self.fps_smooth * 0.9 + inst * 0.1;
        }

        if self.toast_timer > 0.0 {
            self.toast_timer -= dt;
            if self.toast_timer <= 0.0 {
                self.toast_msg.clear();
            }
        }

        for &ev in &input.events {
            self.handle_action(ev, fs, sys);
        }

        // Virtual coordinate space: responsive 1536x864 Handheld / 1920x1080+ Docked TV
        let (vw, vh) = virtual_canvas(input.width, input.height, input.is_handheld);
        self.draw_list.clear(vw, vh);

        let mut home_hits = None;
        let mut flow_hits = None;
        let mut game_hits = None;
        let mut settings_hits = None;
        let top_focus = match self.home_focus {
            HomeFocus::TopBar(i) => Some(i),
            _ => None,
        };
        let action_focus = match self.home_focus {
            HomeFocus::CoverActions(i) => Some(i),
            _ => None,
        };

        match self.screen {
            Screen::Home => match self.home_mode {
                HomeMode::ConsoleHome => {
                    home_hits = Some(draw_console_home(
                        &mut self.draw_list,
                        &mut self.fonts,
                        input,
                        &self.games,
                        &self.textures,
                        self.selected,
                        self.prev_selected,
                        self.art_fade.current,
                        self.row_offset.current,
                        if self.home_focus == HomeFocus::Cards { self.focus_scale.current } else { 1.0 },
                        top_focus,
                    ));
                }
                HomeMode::CoverFlow => {
                    flow_hits = Some(draw_cover_flow(
                        &mut self.draw_list,
                        &mut self.fonts,
                        input,
                        &self.games,
                        &self.textures,
                        self.selected,
                        self.cover_flow_pos.value,
                        top_focus,
                        action_focus,
                    ));
                }
            },
            Screen::GamePage => {
                if let Some(game) = self.games.get(self.selected) {
                    let tex = self.textures.get(self.selected).copied();
                    game_hits = Some(draw_game_page(
                        &mut self.draw_list,
                        &mut self.fonts,
                        game,
                        tex,
                        self.game_tab,
                        self.game_row,
                        self.launch_mode,
                        &self.donor_tid,
                    ));
                }
            }
            Screen::Settings => {
                let tex = self.textures.get(self.selected).copied();
                settings_hits = Some(draw_settings_page(
                    &mut self.draw_list,
                    &mut self.fonts,
                    tex,
                    self.games.len(),
                    self.home_mode,
                    &self.games_root,
                    &self.donor_tid,
                    self.show_fps,
                    self.show_homebrew,
                    input.width.max(1.0) as u32,
                    input.height.max(1.0) as u32,
                    input.is_handheld,
                    self.settings_row,
                ));
            }
        }

        let modal_hits = self.draw_active_modal();

        if let Some((tx_raw, ty_raw)) = input.tap {
            let sx = vw / input.width.max(1.0);
            let sy = vh / input.height.max(1.0);
            let tx = tx_raw * sx;
            let ty = ty_raw * sy;
            self.handle_tap(tx, ty, modal_hits, home_hits, flow_hits, game_hits, settings_hits, fs, sys);
        }

        if self.show_fps {
            let fps_txt = format!(
                "{:.0} FPS  ·  {}x{}",
                self.fps_smooth,
                input.width.max(1.0) as u32,
                input.height.max(1.0) as u32
            );
            self.draw_list.text_box(
                fps_txt,
                vw - 260.0,
                14.0,
                15.0,
                0.0,
                color::STATUS_READY,
                240.0,
                1,
                TextAlign::Right,
            );
        }

        if !self.toast_msg.is_empty() {
            draw_toast(&mut self.draw_list, &mut self.fonts, &self.toast_msg);
        }
    }

    fn draw_active_modal(&mut self) -> Option<crate::views::common::ModalHits> {
        let modal = self.modal.as_ref()?;
        match modal {
            ModalState::UnpackPrompt {
                game_idx,
                focused,
                unpacker,
            } => {
                let game = self.games.get(*game_idx)?;
                let sub = format!("{}  ·  {}", game.title, game.format.label());
                let body = if unpacker.is_some() {
                    format!(
                        "\"{}\" is a compressed/encrypted {} package. Unpack it to an exefs/ + romfs folder to play via kaiHEN LayeredFS. After unpacking succeeds, you can free space in Game Details -> Launch Options.",
                        game.title,
                        game.format.label()
                    )
                } else {
                    format!(
                        "\"{}\" is an encrypted {} package that must be unpacked on Switch or PC (with prod.keys) into exefs/ + romfs. Place nx2-flow.nro, sphaira.nro, or dbi.nro in /switch/ to launch an unpacker directly.",
                        game.title,
                        game.format.label()
                    )
                };
                if let Some((_, label)) = unpacker {
                    Some(draw_modal_dialog(
                        &mut self.draw_list,
                        &mut self.fonts,
                        "Unpack Required",
                        sub.as_str(),
                        body.as_str(),
                        &[(label, true, false), ("Game Details", false, false), ("Cancel", false, false)],
                        *focused,
                    ))
                } else {
                    Some(draw_modal_dialog(
                        &mut self.draw_list,
                        &mut self.fonts,
                        "Unpack Required",
                        sub.as_str(),
                        body.as_str(),
                        &[("Game Details", true, false), ("Close", false, false)],
                        *focused,
                    ))
                }
            }
            ModalState::DeletePackagesConfirm { game_idx, focused } => {
                let game = self.games.get(*game_idx)?;
                let sub = format!("{} redundant file(s)", game.redundant_packages.len());
                let body = format!(
                    "\"{}\" is already unpacked as a LayeredFS GameFolder. Delete the redundant source archive(s) to reclaim SD space?",
                    game.title
                );
                Some(draw_modal_dialog(
                    &mut self.draw_list,
                    &mut self.fonts,
                    "Delete Source Packages?",
                    sub.as_str(),
                    body.as_str(),
                    &[("Delete", false, true), ("Cancel", true, false)],
                    *focused,
                ))
            }
        }
    }

    fn handle_modal_action(&mut self, action: InputAction, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        let Some(modal) = self.modal.clone() else {
            return;
        };
        let btn_count = match &modal {
            ModalState::UnpackPrompt { unpacker, .. } => {
                if unpacker.is_some() { 3 } else { 2 }
            }
            ModalState::DeletePackagesConfirm { .. } => 2,
        };
        match action {
            InputAction::Left | InputAction::Up => {
                if let Some(m) = &mut self.modal {
                    let f = match m {
                        ModalState::UnpackPrompt { focused, .. } => focused,
                        ModalState::DeletePackagesConfirm { focused, .. } => focused,
                    };
                    *f = f.saturating_sub(1);
                }
            }
            InputAction::Right | InputAction::Down => {
                if let Some(m) = &mut self.modal {
                    let f = match m {
                        ModalState::UnpackPrompt { focused, .. } => focused,
                        ModalState::DeletePackagesConfirm { focused, .. } => focused,
                    };
                    *f = (*f + 1).min(btn_count - 1);
                }
            }
            InputAction::Back => {
                self.modal = None;
            }
            InputAction::Activate => {
                let focused = match &modal {
                    ModalState::UnpackPrompt { focused, .. } => *focused,
                    ModalState::DeletePackagesConfirm { focused, .. } => *focused,
                };
                self.activate_modal_button(focused, fs, sys);
            }
            _ => {}
        }
    }

    fn activate_modal_button(&mut self, btn_idx: usize, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        match modal {
            ModalState::UnpackPrompt {
                game_idx,
                unpacker,
                ..
            } => {
                if let Some((path, _)) = unpacker {
                    match btn_idx {
                        0 => {
                            if let Err(err) = sys.launch_homebrew(path, path) {
                                self.set_toast(err);
                            }
                        }
                        1 => {
                            self.selected = game_idx.min(self.games.len().saturating_sub(1));
                            self.game_tab = GameTab::Overview;
                            self.game_row = 0;
                            self.screen = Screen::GamePage;
                        }
                        _ => {}
                    }
                } else if btn_idx == 0 {
                    self.selected = game_idx.min(self.games.len().saturating_sub(1));
                    self.game_tab = GameTab::Overview;
                    self.game_row = 0;
                    self.screen = Screen::GamePage;
                }
            }
            ModalState::DeletePackagesConfirm { game_idx, .. } => {
                if btn_idx == 0 {
                    if let Some(game) = self.games.get(game_idx).cloned() {
                        let mut removed = 0usize;
                        for path in &game.redundant_packages {
                            if fs.remove_file(path) {
                                removed += 1;
                            }
                        }
                        self.rescan(fs, self.sample_fallback);
                        self.set_toast(format!("Deleted {removed} redundant package file(s)"));
                    }
                }
            }
        }
    }

    fn handle_action(&mut self, action: InputAction, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        if self.modal.is_some() {
            self.handle_modal_action(action, fs, sys);
            return;
        }
        match self.screen {
            Screen::Home => match action {
                InputAction::Left => match self.home_focus {
                    HomeFocus::TopBar(tf) => {
                        if tf > 0 {
                            self.home_focus = HomeFocus::TopBar(tf - 1);
                        }
                    }
                    HomeFocus::CoverActions(af) => {
                        if af > 0 {
                            self.home_focus = HomeFocus::CoverActions(af - 1);
                        }
                    }
                    HomeFocus::Cards => {
                        if self.selected > 0 {
                            self.select_game(self.selected - 1, false);
                        }
                    }
                },
                InputAction::Right => match self.home_focus {
                    HomeFocus::TopBar(tf) => {
                        if tf < 1 {
                            self.home_focus = HomeFocus::TopBar(tf + 1);
                        }
                    }
                    HomeFocus::CoverActions(af) => {
                        if af < 1 {
                            self.home_focus = HomeFocus::CoverActions(af + 1);
                        }
                    }
                    HomeFocus::Cards => {
                        if self.selected + 1 < self.games.len() {
                            self.select_game(self.selected + 1, false);
                        }
                    }
                },
                InputAction::Up => match self.home_focus {
                    HomeFocus::CoverActions(_) => self.home_focus = HomeFocus::Cards,
                    HomeFocus::Cards => self.home_focus = HomeFocus::TopBar(0),
                    HomeFocus::TopBar(_) => {}
                },
                InputAction::Down => match self.home_focus {
                    HomeFocus::TopBar(_) => self.home_focus = HomeFocus::Cards,
                    HomeFocus::Cards => {
                        if self.home_mode == HomeMode::CoverFlow && !self.games.is_empty() {
                            self.home_focus = HomeFocus::CoverActions(0);
                        }
                    }
                    HomeFocus::CoverActions(_) => {}
                },
                InputAction::PrevTab | InputAction::NextTab | InputAction::QuickMenu => {
                    self.home_mode = self.home_mode.toggle();
                    self.home_focus = HomeFocus::Cards;
                }
                InputAction::Options => {
                    if !self.games.is_empty() {
                        self.game_tab = GameTab::Overview;
                        self.game_row = 0;
                        self.screen = Screen::GamePage;
                    }
                }
                InputAction::Menu => {
                    self.settings_row = 0;
                    self.screen = Screen::Settings;
                }
                InputAction::Activate => match self.home_focus {
                    HomeFocus::TopBar(0) => {
                        self.home_mode = self.home_mode.toggle();
                        self.home_focus = HomeFocus::Cards;
                    }
                    HomeFocus::TopBar(1) => {
                        self.settings_row = 0;
                        self.screen = Screen::Settings;
                    }
                    HomeFocus::CoverActions(1) => {
                        if !self.games.is_empty() {
                            self.game_tab = GameTab::Overview;
                            self.game_row = 0;
                            self.screen = Screen::GamePage;
                        }
                    }
                    HomeFocus::TopBar(_) | HomeFocus::Cards | HomeFocus::CoverActions(_) => {
                        self.trigger_primary(fs, sys);
                    }
                },
                InputAction::Play => {
                    self.trigger_primary(fs, sys);
                }
                InputAction::Back => {
                    if self.home_focus != HomeFocus::Cards {
                        self.home_focus = HomeFocus::Cards;
                    }
                }
            },
            Screen::GamePage => match action {
                InputAction::PrevTab | InputAction::Left => {
                    self.game_tab = self.game_tab.prev();
                    self.game_row = 0;
                }
                InputAction::NextTab | InputAction::Right => {
                    self.game_tab = self.game_tab.next();
                    self.game_row = 0;
                }
                InputAction::Up => {
                    self.game_row = self.game_row.saturating_sub(1);
                }
                InputAction::Down => {
                    let max_row = if self.game_tab == GameTab::Launch
                        && self
                            .games
                            .get(self.selected)
                            .is_some_and(|g| !g.redundant_packages.is_empty())
                    {
                        3
                    } else {
                        2
                    };
                    self.game_row = (self.game_row + 1).min(max_row);
                }
                InputAction::Play => self.trigger_primary(fs, sys),
                InputAction::Activate => self.activate_game_page_row(fs, sys),
                InputAction::Back => self.screen = Screen::Home,
                InputAction::Menu => {
                    self.settings_row = 0;
                    self.screen = Screen::Settings;
                }
                _ => {}
            },
            Screen::Settings => match action {
                InputAction::Up => {
                    self.settings_row = self.settings_row.saturating_sub(1);
                }
                InputAction::Down => {
                    self.settings_row = (self.settings_row + 1).min(6);
                }
                InputAction::Left | InputAction::Right if self.settings_row == 0 => {
                    self.home_mode = self.home_mode.toggle();
                }
                InputAction::Left | InputAction::Right if self.settings_row == 3 => {
                    self.show_fps = !self.show_fps;
                }
                InputAction::Left | InputAction::Right if self.settings_row == 4 => {
                    self.show_homebrew = !self.show_homebrew;
                    self.rescan(fs, self.sample_fallback);
                }
                InputAction::Activate => self.activate_settings_row(fs),
                InputAction::Back | InputAction::Menu => self.screen = Screen::Home,
                _ => {}
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_tap(
        &mut self,
        tx: f32,
        ty: f32,
        modal_hits: Option<crate::views::common::ModalHits>,
        home_hits: Option<crate::views::console_home::ConsoleHomeHits>,
        flow_hits: Option<crate::views::cover_flow::CoverFlowHits>,
        game_hits: Option<crate::views::game_page::GamePageHits>,
        settings_hits: Option<crate::views::settings::SettingsHits>,
        fs: &dyn PlatformFs,
        sys: &dyn PlatformSys,
    ) {
        if let Some(mh) = modal_hits {
            for (idx, r) in mh.buttons.iter().enumerate() {
                if r.contains(tx, ty) {
                    self.activate_modal_button(idx, fs, sys);
                    return;
                }
            }
            if !mh.card.contains(tx, ty) {
                self.modal = None;
            }
            return;
        }
        if let Some(h) = home_hits {
            if h.top_bar.toggle_mode.contains(tx, ty) {
                self.home_mode = self.home_mode.toggle();
                self.home_focus = HomeFocus::Cards;
                return;
            }
            if h.top_bar.settings.contains(tx, ty) {
                self.screen = Screen::Settings;
                return;
            }
            for (idx, rect) in h.tiles {
                if rect.contains(tx, ty) {
                    if idx == self.selected {
                        self.trigger_primary(fs, sys);
                    } else {
                        self.select_game(idx, false);
                    }
                    return;
                }
            }
        } else if let Some(h) = flow_hits {
            if h.top_bar.toggle_mode.contains(tx, ty) {
                self.home_mode = self.home_mode.toggle();
                self.home_focus = HomeFocus::Cards;
                return;
            }
            if h.top_bar.settings.contains(tx, ty) {
                self.screen = Screen::Settings;
                return;
            }
            if h.play_pill.contains(tx, ty) {
                self.trigger_primary(fs, sys);
                return;
            }
            if h.details_pill.contains(tx, ty) {
                self.game_tab = GameTab::Overview;
                self.game_row = 0;
                self.screen = Screen::GamePage;
                return;
            }
            for (idx, rect) in h.cards.into_iter().rev() {
                if rect.contains(tx, ty) {
                    if idx == self.selected {
                        self.trigger_primary(fs, sys);
                    } else {
                        self.select_game(idx, false);
                    }
                    return;
                }
            }
        } else if let Some(h) = game_hits {
            for (idx, r) in h.tabs.iter().enumerate() {
                if r.contains(tx, ty) {
                    self.game_tab = GameTab::ALL[idx];
                    self.game_row = 0;
                    return;
                }
            }
            for (idx, r) in h.rows.iter().enumerate() {
                if r.contains(tx, ty) {
                    self.game_row = idx;
                    self.activate_game_page_row(fs, sys);
                    return;
                }
            }
        } else if let Some(h) = settings_hits {
            for (idx, r) in h.rows.iter().enumerate() {
                if r.contains(tx, ty) {
                    self.settings_row = idx;
                    self.activate_settings_row(fs);
                    return;
                }
            }
        }
    }

    fn trigger_primary(&mut self, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        let Some(game) = self.games.get(self.selected).cloned() else {
            return;
        };
        if game.status == GameStatus::NeedsExtract {
            self.modal = Some(ModalState::UnpackPrompt {
                game_idx: self.selected,
                focused: 0,
                unpacker: find_unpacker_nro(fs),
            });
            return;
        }
        match launch_game(fs, sys, &game, &self.donor_tid, self.launch_mode) {
            Ok(()) => self.set_toast(format!("Launching {}...", game.title)),
            Err(err) => self.set_toast(err),
        }
    }

    fn activate_game_page_row(&mut self, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        match (self.game_tab, self.game_row) {
            (GameTab::Overview, 0) => self.trigger_primary(fs, sys),
            (GameTab::Overview, 1) => self.launch_mode = self.launch_mode.next(),
            (GameTab::Overview, 2) => self.game_tab = GameTab::Mods,
            (GameTab::Launch, 0) => self.launch_mode = self.launch_mode.next(),
            (GameTab::Launch, 2) => match restore_previous(fs) {
                Ok(true) => self.set_toast("Restored previous LayeredFS game files"),
                Ok(false) => self.set_toast("No active LayeredFS staging found"),
                Err(e) => self.set_toast(e),
            },
            (GameTab::Launch, 3) => {
                if self
                    .games
                    .get(self.selected)
                    .is_some_and(|g| !g.redundant_packages.is_empty())
                {
                    self.modal = Some(ModalState::DeletePackagesConfirm {
                        game_idx: self.selected,
                        focused: 1,
                    });
                }
            }
            _ => {}
        }
    }

    fn activate_settings_row(&mut self, fs: &dyn PlatformFs) {
        match self.settings_row {
            0 => self.home_mode = self.home_mode.toggle(),
            1 => {
                self.games_root = if self.games_root == "/games" {
                    String::from("/nx2-flow/games")
                } else {
                    String::from("/games")
                };
            }
            3 => self.show_fps = !self.show_fps,
            4 => {
                self.show_homebrew = !self.show_homebrew;
                self.rescan(fs, self.sample_fallback);
            }
            5 => self.rescan(fs, self.sample_fallback),
            6 => match restore_previous(fs) {
                Ok(true) => self.set_toast("Restored active kaiHEN LayeredFS files"),
                Ok(false) => self.set_toast("Nothing to restore"),
                Err(e) => self.set_toast(e),
            },
            _ => {}
        }
    }
}

pub fn virtual_canvas(width: f32, height: f32, is_handheld: bool) -> (f32, f32) {
    let aspect = (width / height.max(1.0)).clamp(1.2, 2.4);
    let base_h = if is_handheld { 864.0 } else { 1080.0 };
    (base_h * aspect, base_h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{DirEntry, PlatformFs, PlatformSys};

    struct DummyFs {
        has_nx2_flow: bool,
    }

    impl PlatformFs for DummyFs {
        fn exists(&self, path: &str) -> bool {
            self.has_nx2_flow && path == "/switch/nx2-flow/nx2-flow.nro"
        }
        fn is_dir(&self, _path: &str) -> bool {
            false
        }
        fn read_dir(&self, _path: &str) -> Vec<DirEntry> {
            Vec::new()
        }
        fn read_file(&self, _path: &str) -> Option<Vec<u8>> {
            None
        }
        fn write_file(&self, _path: &str, _data: &[u8]) -> bool {
            false
        }
        fn create_dir_all(&self, _path: &str) -> bool {
            false
        }
        fn remove_file(&self, _path: &str) -> bool {
            false
        }
        fn remove_dir_all(&self, _path: &str) -> bool {
            false
        }
        fn rename(&self, _from: &str, _to: &str) -> bool {
            false
        }
    }

    struct DummySys;
    impl PlatformSys for DummySys {
        fn log(&self, _msg: &str) {}
        fn launch_application(&self, _title_id: u64) -> Result<(), String> {
            Ok(())
        }
        fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
            Ok(())
        }
        fn request_exit(&self) {}
    }

    #[test]
    fn cover_flow_down_reaches_game_details_button() {
        let fs = DummyFs { has_nx2_flow: true };
        let sys = DummySys;
        let mut app = KansoApp::new(&fs, &sys, true);
        app.home_mode = HomeMode::CoverFlow;

        let mut input = FrameInput::default();
        input.events = alloc::vec![InputAction::Down, InputAction::Right, InputAction::Activate];
        app.update(&input, &fs, &sys);

        assert_eq!(app.home_focus, HomeFocus::CoverActions(1));
        assert_eq!(app.screen, Screen::GamePage);
    }

    #[test]
    fn activating_needs_extract_game_opens_unpack_modal() {
        let fs = DummyFs { has_nx2_flow: true };
        let sys = DummySys;
        let mut app = KansoApp::new(&fs, &sys, true);
        let nsz_idx = app
            .games
            .iter()
            .position(|g| g.status == GameStatus::NeedsExtract)
            .expect("sample library should contain NeedsExtract entry");
        app.select_game(nsz_idx, true);

        let mut input = FrameInput::default();
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);

        assert!(matches!(
            app.modal,
            Some(ModalState::UnpackPrompt {
                game_idx,
                focused: 0,
                unpacker: Some(("/switch/nx2-flow/nx2-flow.nro", _)),
            }) if game_idx == nsz_idx
        ));
    }
}
