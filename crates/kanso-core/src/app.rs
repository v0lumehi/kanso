//! Core application state machine, controller navigation, and view coordinator.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::draw::{DrawList, TextAlign, TextureId};
use crate::font::FontAtlas;
use crate::image::RgbaImage;
use crate::layeredfs::{launch_game, restore_previous, LaunchMode};
use crate::library::{load_cover_or_placeholder, preview_sample_library, scan_library, GameEntry, GameKind, GameStatus};
use crate::platform::{FrameInput, InputAction, PlatformFs, PlatformSys, UnpackState};
use crate::tokens::{color, console};
use crate::views::common::{draw_modal_dialog, draw_progress_modal, draw_toast, HomeMode};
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
    },
    UnpackProgress {
        game_idx: usize,
        title: String,
        target_dir: String,
        delete_source: bool,
        source_paths: Vec<String>,
        bytes_done: u64,
        bytes_total: u64,
        phase: String,
        cancelling: bool,
    },
    UnpackComplete {
        game_idx: usize,
        focused: usize,
        deleted_count: usize,
    },
    UnpackError {
        title: String,
        error: String,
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

        // Automatically return any active LayeredFS game back to its folder on startup.
        let _ = restore_previous(fs);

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

        enum UnpackDoneAction {
            Success {
                unpacked_dir: String,
                delete_source: bool,
                source_paths: Vec<String>,
            },
            Failed {
                title: String,
                error: String,
            },
            Cancelled,
        }
        let mut unpack_done_action = None;

        if let Some(ModalState::UnpackProgress {
            title,
            target_dir,
            delete_source,
            source_paths,
            bytes_done,
            bytes_total,
            phase,
            ..
        }) = &mut self.modal
        {
            if let Some(st) = sys.poll_unpack() {
                match st.state {
                    UnpackState::Running => {
                        *bytes_done = st.bytes_done;
                        *bytes_total = st.bytes_total;
                        if !st.phase.is_empty() {
                            *phase = st.phase;
                        }
                    }
                    UnpackState::Done => {
                        let unpacked_dir = if !st.out_dir.is_empty() {
                            st.out_dir
                        } else {
                            target_dir.clone()
                        };
                        unpack_done_action = Some(UnpackDoneAction::Success {
                            unpacked_dir,
                            delete_source: *delete_source,
                            source_paths: source_paths.clone(),
                        });
                    }
                    UnpackState::Failed => {
                        let t = title.clone();
                        let err = if st.error.is_empty() {
                            String::from("Unknown unpack error")
                        } else {
                            st.error
                        };
                        unpack_done_action = Some(UnpackDoneAction::Failed { title: t, error: err });
                    }
                    UnpackState::Cancelled => {
                        unpack_done_action = Some(UnpackDoneAction::Cancelled);
                    }
                    UnpackState::Idle => {}
                }
            }
        }

        if let Some(done) = unpack_done_action {
            match done {
                UnpackDoneAction::Success {
                    unpacked_dir,
                    delete_source,
                    source_paths,
                } => {
                    let deleted_count = if delete_source {
                        remove_redundant_packages(fs, &self.games_root, &source_paths)
                    } else {
                        0
                    };
                    let match_tid = self
                        .games
                        .get(self.selected)
                        .map(|g| g.title_id)
                        .unwrap_or(0);
                    self.rescan(fs, self.sample_fallback);
                    let new_idx = self
                        .games
                        .iter()
                        .position(|g| g.path == unpacked_dir)
                        .or_else(|| {
                            if match_tid != 0 {
                                self.games.iter().position(|g| g.title_id == match_tid)
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    self.select_game(new_idx, true);
                    self.modal = Some(ModalState::UnpackComplete {
                        game_idx: self.selected,
                        focused: 0,
                        deleted_count,
                    });
                }
                UnpackDoneAction::Failed { title, error } => {
                    self.modal = Some(ModalState::UnpackError { title, error });
                }
                UnpackDoneAction::Cancelled => {
                    self.modal = None;
                    self.set_toast("Unpack cancelled");
                }
            }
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
            ModalState::UnpackPrompt { game_idx, focused } => {
                let game = self.games.get(*game_idx)?;
                let upd_note = if game.update_path.is_some() {
                    " (+ Update merge)"
                } else {
                    ""
                };
                let sub = format!("{}  ·  {}{}", game.title, game.format.label(), upd_note);
                let body = format!(
                    "\"{}\" is an encrypted {} package. Unpack directly on console using prod.keys into exefs/ + romfs.bin for kaiHEN LayeredFS. \"Unpack & Clean Up\" deletes the source archive(s) after a verified unpack.",
                    game.title,
                    game.format.label()
                );
                Some(draw_modal_dialog(
                    &mut self.draw_list,
                    &mut self.fonts,
                    "Unpack Required",
                    sub.as_str(),
                    body.as_str(),
                    &[
                        ("Unpack & Clean Up", true, false),
                        ("Keep Source", false, false),
                        ("Cancel", false, false),
                    ],
                    *focused,
                ))
            }
            ModalState::UnpackProgress {
                title,
                bytes_done,
                bytes_total,
                phase,
                cancelling,
                ..
            } => Some(draw_progress_modal(
                &mut self.draw_list,
                &mut self.fonts,
                title.as_str(),
                phase.as_str(),
                *bytes_done,
                *bytes_total,
                *cancelling,
            )),
            ModalState::UnpackComplete {
                game_idx,
                focused,
                deleted_count,
            } => {
                let game = self.games.get(*game_idx)?;
                let sub = format!("{}  ·  READY TO PLAY", game.title);
                let has_red = !game.redundant_packages.is_empty();
                let body = if *deleted_count > 0 && has_red {
                    format!(
                        "Unpacked cleanly into \"{}\", removed {deleted_count} source archive(s), and {} extra package(s) remain.",
                        game.path,
                        game.redundant_packages.len()
                    )
                } else if *deleted_count > 0 {
                    format!(
                        "Unpacked cleanly into \"{}\" and removed {deleted_count} source archive(s) to free SD space.",
                        game.path
                    )
                } else if has_red {
                    format!(
                        "Unpacked cleanly into \"{}\". {} redundant source archive(s) can be deleted to save SD space.",
                        game.path,
                        game.redundant_packages.len()
                    )
                } else {
                    format!("Unpacked cleanly into \"{}\".", game.path)
                };
                if has_red {
                    Some(draw_modal_dialog(
                        &mut self.draw_list,
                        &mut self.fonts,
                        "Unpack Complete",
                        sub.as_str(),
                        body.as_str(),
                        &[
                            ("Play Now", true, false),
                            ("Delete Archives", false, true),
                            ("Done", false, false),
                        ],
                        *focused,
                    ))
                } else {
                    Some(draw_modal_dialog(
                        &mut self.draw_list,
                        &mut self.fonts,
                        "Unpack Complete",
                        sub.as_str(),
                        body.as_str(),
                        &[("Play Now", true, false), ("Done", false, false)],
                        *focused,
                    ))
                }
            }
            ModalState::UnpackError { title, error } => {
                let sub = format!("{title}  ·  Unpack Failed");
                Some(draw_modal_dialog(
                    &mut self.draw_list,
                    &mut self.fonts,
                    "Unpack Failed",
                    sub.as_str(),
                    error.as_str(),
                    &[("OK", true, false)],
                    0,
                ))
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
        if matches!(modal, ModalState::UnpackProgress { .. }) {
            if matches!(action, InputAction::Activate | InputAction::Back) {
                sys.cancel_unpack();
                if let Some(ModalState::UnpackProgress { cancelling, .. }) = &mut self.modal {
                    *cancelling = true;
                }
            }
            return;
        }
        let btn_count = match &modal {
            ModalState::UnpackPrompt { .. } => 3,
            ModalState::UnpackComplete { game_idx, .. } => {
                let has_red = self
                    .games
                    .get(*game_idx)
                    .is_some_and(|g| !g.redundant_packages.is_empty());
                if has_red { 3 } else { 2 }
            }
            ModalState::UnpackError { .. } => 1,
            ModalState::DeletePackagesConfirm { .. } => 2,
            ModalState::UnpackProgress { .. } => 1,
        };
        match action {
            InputAction::Left | InputAction::Up => {
                if let Some(m) = &mut self.modal {
                    let f = match m {
                        ModalState::UnpackPrompt { focused, .. }
                        | ModalState::UnpackComplete { focused, .. }
                        | ModalState::DeletePackagesConfirm { focused, .. } => Some(focused),
                        _ => None,
                    };
                    if let Some(f) = f {
                        *f = f.saturating_sub(1);
                    }
                }
            }
            InputAction::Right | InputAction::Down => {
                if let Some(m) = &mut self.modal {
                    let f = match m {
                        ModalState::UnpackPrompt { focused, .. }
                        | ModalState::UnpackComplete { focused, .. }
                        | ModalState::DeletePackagesConfirm { focused, .. } => Some(focused),
                        _ => None,
                    };
                    if let Some(f) = f {
                        *f = (*f + 1).min(btn_count - 1);
                    }
                }
            }
            InputAction::Back => {
                self.modal = None;
            }
            InputAction::Activate => {
                let focused = match &modal {
                    ModalState::UnpackPrompt { focused, .. }
                    | ModalState::UnpackComplete { focused, .. }
                    | ModalState::DeletePackagesConfirm { focused, .. } => *focused,
                    _ => 0,
                };
                self.activate_modal_button(focused, fs, sys);
            }
            _ => {}
        }
    }

    fn activate_modal_button(&mut self, btn_idx: usize, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        if matches!(self.modal, Some(ModalState::UnpackProgress { .. })) {
            sys.cancel_unpack();
            if let Some(ModalState::UnpackProgress { cancelling, .. }) = &mut self.modal {
                *cancelling = true;
            }
            return;
        }
        let Some(modal) = self.modal.take() else {
            return;
        };
        match modal {
            ModalState::UnpackPrompt { game_idx, .. } => {
                if btn_idx == 0 || btn_idx == 1 {
                    let delete_source = btn_idx == 0;
                    if let Some(game) = self.games.get(game_idx).cloned() {
                        let out_dir = unpack_target_dir(&self.games_root, &game);
                        let mut source_paths = Vec::new();
                        if !game.path.is_empty() {
                            source_paths.push(game.path.clone());
                        }
                        if let Some(upd) = &game.update_path {
                            source_paths.push(upd.clone());
                        }
                        for red in &game.redundant_packages {
                            source_paths.push(red.clone());
                        }
                        match sys.start_unpack(&game.path, game.update_path.as_deref(), &out_dir) {
                            Ok(()) => {
                                self.modal = Some(ModalState::UnpackProgress {
                                    game_idx,
                                    title: game.title,
                                    target_dir: out_dir,
                                    delete_source,
                                    source_paths,
                                    bytes_done: 0,
                                    bytes_total: 0,
                                    phase: String::from("Starting unpack..."),
                                    cancelling: false,
                                });
                            }
                            Err(err) => {
                                self.modal = Some(ModalState::UnpackError {
                                    title: game.title,
                                    error: err,
                                });
                            }
                        }
                    }
                }
            }
            ModalState::UnpackComplete { game_idx, .. } => {
                let has_red = self
                    .games
                    .get(game_idx)
                    .is_some_and(|g| !g.redundant_packages.is_empty());
                if btn_idx == 0 {
                    self.selected = game_idx.min(self.games.len().saturating_sub(1));
                    self.trigger_primary(fs, sys);
                } else if has_red && btn_idx == 1 {
                    self.modal = Some(ModalState::DeletePackagesConfirm {
                        game_idx,
                        focused: 1,
                    });
                }
            }
            ModalState::UnpackError { .. } | ModalState::UnpackProgress { .. } => {}
            ModalState::DeletePackagesConfirm { game_idx, .. } => {
                if btn_idx == 0 {
                    if let Some(game) = self.games.get(game_idx).cloned() {
                        let removed = remove_redundant_packages(
                            fs,
                            &self.games_root,
                            &game.redundant_packages,
                        );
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
                    HomeFocus::TopBar(_) => {}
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
            if h.settings_pill.is_some_and(|r| r.contains(tx, ty)) {
                self.settings_row = 0;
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
            if h.settings_pill.is_some_and(|r| r.contains(tx, ty)) {
                self.settings_row = 0;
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

pub fn unpack_target_dir(games_root: &str, game: &GameEntry) -> String {
    let sub = if game.kind == GameKind::Switch2 || game.kind == GameKind::EnhancedEdition {
        "switch2"
    } else {
        "switch1"
    };
    let clean: String = game
        .title
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            _ => c,
        })
        .collect();
    let trimmed = clean.trim();
    let name = if trimmed.is_empty() { "Game" } else { trimmed };
    let candidate = format!("{}/{}/{}", games_root.trim_end_matches('/'), sub, name);
    let parent_dir = game.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    if parent_dir == candidate {
        format!("{candidate} [Unpacked]")
    } else {
        candidate
    }
}

pub fn virtual_canvas(width: f32, height: f32, is_handheld: bool) -> (f32, f32) {
    let aspect = (width / height.max(1.0)).clamp(1.2, 2.4);
    let base_h = if is_handheld { 864.0 } else { 1080.0 };
    (base_h * aspect, base_h)
}

fn is_removable_source_dir(dir: &str, root: &str) -> bool {
    let root = root.trim_end_matches('/');
    if dir.is_empty()
        || dir == "/"
        || dir == root
        || !dir.starts_with(root)
        || dir.as_bytes().get(root.len()) != Some(&b'/')
    {
        return false;
    }
    let rel = &dir[root.len()..];
    !matches!(rel, "/switch1" | "/switch2" | "/homebrew")
}

pub fn remove_redundant_packages(
    fs: &dyn PlatformFs,
    games_root: &str,
    paths: &[String],
) -> usize {
    let mut removed = 0usize;
    let mut seen: Vec<&str> = Vec::new();
    let mut candidate_dirs: Vec<String> = Vec::new();

    for path in paths {
        let p = path.trim();
        if p.is_empty() || seen.iter().any(|&s| s == p) {
            continue;
        }
        seen.push(p);
        if fs.remove_file(p) {
            removed += 1;
            let mut cur = p.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            for _ in 0..2 {
                if !is_removable_source_dir(cur, games_root) {
                    break;
                }
                if !candidate_dirs.iter().any(|d| d == cur) {
                    candidate_dirs.push(String::from(cur));
                }
                cur = cur.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            }
        }
    }

    // Check deepest folders first so newly emptied parent folders are also removed.
    candidate_dirs.sort_by(|a, b| b.len().cmp(&a.len()));
    for dir in candidate_dirs {
        if fs.is_dir(&dir) && fs.read_dir(&dir).is_empty() {
            fs.remove_dir_all(&dir);
        }
    }
    removed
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

    struct DummySys {
        poll_state: core::cell::Cell<u8>, // 0=none, 1=running, 2=done, 3=failed
    }
    impl DummySys {
        fn new() -> Self {
            Self {
                poll_state: core::cell::Cell::new(0),
            }
        }
    }
    impl PlatformSys for DummySys {
        fn log(&self, _msg: &str) {}
        fn launch_application(&self, _title_id: u64) -> Result<(), String> {
            Ok(())
        }
        fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
            Ok(())
        }
        fn request_exit(&self) {}
        fn start_unpack(&self, _base_path: &str, _update_path: Option<&str>, _out_dir: &str) -> Result<(), String> {
            self.poll_state.set(1);
            Ok(())
        }
        fn poll_unpack(&self) -> Option<crate::platform::UnpackStatus> {
            match self.poll_state.get() {
                1 => Some(crate::platform::UnpackStatus {
                    state: UnpackState::Running,
                    bytes_done: 50,
                    bytes_total: 100,
                    phase: String::from("Extracting RomFS"),
                    error: String::new(),
                    out_dir: String::from("/games/switch1/Octopath Traveler"),
                }),
                2 => {
                    self.poll_state.set(0);
                    Some(crate::platform::UnpackStatus {
                        state: UnpackState::Done,
                        bytes_done: 100,
                        bytes_total: 100,
                        phase: String::from("Complete"),
                        error: String::new(),
                        out_dir: String::from("/games/switch1/Octopath Traveler"),
                    })
                }
                3 => {
                    self.poll_state.set(0);
                    Some(crate::platform::UnpackStatus {
                        state: UnpackState::Failed,
                        bytes_done: 0,
                        bytes_total: 0,
                        phase: String::from("Loading prod.keys"),
                        error: String::from("prod.keys not found"),
                        out_dir: String::new(),
                    })
                }
                _ => None,
            }
        }
    }

    #[test]
    fn cover_flow_down_reaches_game_details_button() {
        let fs = DummyFs { has_nx2_flow: true };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        app.home_mode = HomeMode::CoverFlow;

        let mut input = FrameInput::default();
        input.events = alloc::vec![InputAction::Down, InputAction::Right, InputAction::Activate];
        app.update(&input, &fs, &sys);

        assert_eq!(app.home_focus, HomeFocus::CoverActions(1));
        assert_eq!(app.screen, Screen::GamePage);
    }

    #[test]
    fn activating_needs_extract_game_runs_unpack_prompt_to_complete_and_error() {
        let fs = DummyFs { has_nx2_flow: true };
        let sys = DummySys::new();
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
        assert!(matches!(app.modal, Some(ModalState::UnpackPrompt { .. })));

        // Activate "Unpack Now" -> enters UnpackProgress
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert!(matches!(
            app.modal,
            Some(ModalState::UnpackProgress {
                bytes_done: 50,
                bytes_total: 100,
                ..
            })
        ));

        // Transition to Done -> UnpackComplete
        sys.poll_state.set(2);
        input.events.clear();
        app.update(&input, &fs, &sys);
        assert!(matches!(app.modal, Some(ModalState::UnpackComplete { .. })));

        // Failed case -> UnpackError
        app.modal = None;
        app.select_game(nsz_idx, true);
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        sys.poll_state.set(3);
        input.events.clear();
        app.update(&input, &fs, &sys);
        assert!(matches!(
            &app.modal,
            Some(ModalState::UnpackError { error, .. }) if error == "prod.keys not found"
        ));
    }

    #[test]
    fn unpack_and_clean_up_deletes_sources_on_done_and_preserves_on_error() {
        use core::cell::RefCell;

        struct CleanupFs {
            files: RefCell<Vec<String>>,
            dirs: RefCell<Vec<String>>,
            removed_files: RefCell<Vec<String>>,
            removed_dirs: RefCell<Vec<String>>,
        }
        impl CleanupFs {
            fn new() -> Self {
                Self {
                    files: RefCell::new(alloc::vec![
                        String::from("/games/switch1/TestPkg/base.nsz"),
                        String::from("/games/switch1/TestPkg/upd.nsz"),
                    ]),
                    dirs: RefCell::new(alloc::vec![
                        String::from("/games/switch1"),
                        String::from("/games/switch1/TestPkg"),
                    ]),
                    removed_files: RefCell::new(Vec::new()),
                    removed_dirs: RefCell::new(Vec::new()),
                }
            }
        }
        impl PlatformFs for CleanupFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|f| f == path)
            }
            fn is_dir(&self, path: &str) -> bool {
                self.dirs.borrow().iter().any(|d| d == path)
            }
            fn read_dir(&self, path: &str) -> Vec<DirEntry> {
                let prefix = format!("{path}/");
                let mut entries = Vec::new();
                for f in self.files.borrow().iter() {
                    if let Some(rest) = f.strip_prefix(&prefix) {
                        if !rest.contains('/') {
                            entries.push(DirEntry {
                                name: String::from(rest),
                                is_dir: false,
                                size: 1024,
                            });
                        }
                    }
                }
                for d in self.dirs.borrow().iter() {
                    if let Some(rest) = d.strip_prefix(&prefix) {
                        if !rest.is_empty() && !rest.contains('/') {
                            entries.push(DirEntry {
                                name: String::from(rest),
                                is_dir: true,
                                size: 0,
                            });
                        }
                    }
                }
                entries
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
            fn remove_file(&self, path: &str) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some(pos) = files.iter().position(|f| f == path) {
                    files.remove(pos);
                    self.removed_files.borrow_mut().push(String::from(path));
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, path: &str) -> bool {
                let mut dirs = self.dirs.borrow_mut();
                if let Some(pos) = dirs.iter().position(|d| d == path) {
                    dirs.remove(pos);
                    self.removed_dirs.borrow_mut().push(String::from(path));
                    return true;
                }
                false
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        // Case 1: Failed unpack preserves source archives
        let fs_fail = CleanupFs::new();
        let sys_fail = DummySys::new();
        let mut app_fail = KansoApp::new(&fs_fail, &sys_fail, true);
        app_fail.modal = Some(ModalState::UnpackProgress {
            game_idx: 0,
            title: String::from("Test Game"),
            target_dir: String::from("/games/switch1/Test Game"),
            delete_source: true,
            source_paths: alloc::vec![
                String::from("/games/switch1/TestPkg/base.nsz"),
                String::from("/games/switch1/TestPkg/upd.nsz"),
            ],
            bytes_done: 10,
            bytes_total: 100,
            phase: String::from("Extracting"),
            cancelling: false,
        });
        sys_fail.poll_state.set(3);
        app_fail.update(&FrameInput::default(), &fs_fail, &sys_fail);
        assert!(matches!(app_fail.modal, Some(ModalState::UnpackError { .. })));
        assert!(fs_fail.removed_files.borrow().is_empty());
        assert_eq!(fs_fail.files.borrow().len(), 2);

        // Case 2: Successful unpack removes source archives and newly empty parent directory
        let fs_ok = CleanupFs::new();
        let sys_ok = DummySys::new();
        let mut app_ok = KansoApp::new(&fs_ok, &sys_ok, true);
        app_ok.modal = Some(ModalState::UnpackProgress {
            game_idx: 0,
            title: String::from("Test Game"),
            target_dir: String::from("/games/switch1/Test Game"),
            delete_source: true,
            source_paths: alloc::vec![
                String::from("/games/switch1/TestPkg/base.nsz"),
                String::from("/games/switch1/TestPkg/upd.nsz"),
            ],
            bytes_done: 100,
            bytes_total: 100,
            phase: String::from("Complete"),
            cancelling: false,
        });
        sys_ok.poll_state.set(2);
        app_ok.update(&FrameInput::default(), &fs_ok, &sys_ok);
        assert!(matches!(
            app_ok.modal,
            Some(ModalState::UnpackComplete { deleted_count: 2, .. })
        ));
        assert_eq!(fs_ok.removed_files.borrow().len(), 2);
        assert_eq!(
            fs_ok.removed_dirs.borrow().as_slice(),
            &[String::from("/games/switch1/TestPkg")]
        );
        assert!(fs_ok.is_dir("/games/switch1"));
    }
}
