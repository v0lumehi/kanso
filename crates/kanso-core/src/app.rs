//! Core application state machine, controller navigation, and view coordinator.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::draw::{DrawList, Rect, TextAlign, TextureId};
use crate::file_browser::{protected_paths, FileBrowser, FilesDialog, FilesOutcome};
use crate::font::FontAtlas;
use crate::game_settings::{
    load_game_display_mode, load_game_fps_caps, load_game_fps_mode, load_game_graphics_preset, load_game_language,
    load_game_upscaler, load_switch2_launch_mode, save_game_display_mode, save_game_fps_mode,
    save_game_graphics_preset, save_game_language, save_game_upscaler, save_switch2_launch_mode, GameDisplayMode,
    GameFpsCaps, GameFpsMode, GameGraphicsPreset, GameLanguage, GameUpscaler, Switch2LaunchMode,
};
use crate::image::RgbaImage;
use crate::launch::{find_emulator_for_rom, launch_game, RomEmulator};
use crate::legacy_staging::revert_legacy_staging;
use crate::library::{
    is_emulator_tool, load_cover_or_placeholder, preview_sample_library, preview_sample_tools, scan_library,
    scan_tools, GameEntry, GameFormat, GameKind, GameStatus,
};
use crate::menu_settings::{
    game_history_key, is_kanso_default_launcher, load_play_history, load_settings, record_play_history,
    restore_hbmenu_default, save_settings, set_kanso_as_default, sync_default_launcher_if_needed, GameSortOrder,
    KansoSettings,
};
use crate::motion::{AnimValue, SpringValue};
use crate::platform::{FrameInput, InputAction, PlatformFs, PlatformSys, UnpackState, UsbMtpState, UsbMtpStatus};
use crate::save_import;
use crate::tokens::{color, console, launch, Color};
use crate::views::apps::{draw_apps_page, AppsFilter};
use crate::views::common::{
    draw_launch_screen, draw_modal_dialog, draw_modal_dialog_ex, draw_progress_modal, draw_startup_screen, draw_toast,
    draw_usb_hud, HomeMode,
};
use crate::views::console_home::draw_console_home;
use crate::views::cover_flow::draw_cover_flow;
use crate::views::files::draw_files_page;
use crate::views::game_page::{draw_game_page, launch_rows, overview_rows, GameTab, LaunchRow, OverviewRow};
use crate::views::settings::draw_settings_page;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ViewId {
    ConsoleHome,
    CoverFlow,
    Apps,
    GamePage,
    Settings,
    Files,
}

#[derive(Copy, Clone, Debug)]
struct ScreenTransition {
    from: ViewId,
    #[cfg_attr(not(test), allow(dead_code))]
    to: ViewId,
    elapsed: f32,
    duration: f32,
    in_dx: f32,
    in_dy: f32,
    out_dx: f32,
    out_dy: f32,
}

#[derive(Default)]
struct ViewHits {
    home_hits: Option<crate::views::console_home::ConsoleHomeHits>,
    flow_hits: Option<crate::views::cover_flow::CoverFlowHits>,
    apps_hits: Option<crate::views::apps::AppsHits>,
    game_hits: Option<crate::views::game_page::GamePageHits>,
    settings_hits: Option<crate::views::settings::SettingsHits>,
    files_hits: Option<crate::views::files::FilesHits>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum StartupStage {
    SplashFrame,
    ScanLibrary,
    DecodeCovers { next_idx: usize },
    Ready,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PendingLaunchKind {
    Game(usize),
    Tool(usize),
}

#[derive(Clone, Debug)]
struct PendingLaunch {
    kind: PendingLaunchKind,
    title: String,
    subtitle: String,
    /// The console of the game as `GameKind::mark` gives it; empty for an app.
    console_mark: String,
    texture: Option<TextureId>,
    is_square: bool,
    frames_left: u8,
    elapsed: f32,
    /// Seconds the launch screen stays before the game or app starts. Zero: it starts at once, without a
    /// fade.
    hold: f32,
    /// Whether the launch screen fades out to black before the start.
    fade_out: bool,
}

impl PendingLaunch {
    /// How much of the launch screen black covers at this moment, from 0.0 (nothing) to 1.0 (all).
    fn dim(&self) -> f32 {
        if self.hold <= 0.0 {
            return 0.0;
        }
        let mut shown = (self.elapsed / launch::FADE).min(1.0);
        if self.fade_out {
            shown = shown.min(((self.hold - self.elapsed) / launch::FADE).clamp(0.0, 1.0));
        }
        1.0 - shown
    }

    fn draw(&self, dl: &mut DrawList, fonts: &mut FontAtlas) {
        draw_launch_screen(
            dl,
            fonts,
            &self.title,
            &self.subtitle,
            &self.console_mark,
            self.texture,
            self.is_square,
            self.elapsed,
        );
        let dim = self.dim();
        if dim > 0.0 {
            let (w, h) = (dl.width, dl.height);
            dl.rect(Rect::new(0.0, 0.0, w, h), 0.0, Color::rgb(0, 0, 0).with_alpha(dim));
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Home,
    Apps,
    GamePage,
    Settings,
    Files,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HomeFocus {
    TopBar(usize),
    Cards,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModalState {
    DefaultLauncherPrompt {
        focused: usize,
    },
    UnpackPrompt {
        game_idx: usize,
        delete_source: bool,
        focus_checkbox: bool,
        focused_btn: usize,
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
    /// "Delete Game" on the game page: the game folder and its shader files go, the save stays.
    DeleteGameConfirm {
        game_idx: usize,
        focused: usize,
    },
    /// Kanso has a save for the game; the user picked another one in the file browser.
    ReplaceSaveConfirm {
        game_idx: usize,
        title_id: u64,
        from: String,
        focused: usize,
    },
}

#[derive(Copy, Clone, Debug, Default)]
struct TouchGesture {
    active: bool,
    start_x: f32,
    start_y: f32,
    last_x: f32,
    last_y: f32,
    max_dist: f32,
    vel_x: f32,
    vel_y: f32,
    dragging: bool,
    drag_start_pos: f32,
    drag_start_scroll: f32,
}

pub struct KansoApp {
    pub games: Vec<GameEntry>,
    pub tools: Vec<GameEntry>,
    pub cover_images: Vec<RgbaImage>,
    pub textures: Vec<TextureId>,
    pub tool_textures: Vec<TextureId>,
    pub textures_dirty: bool,
    pub pending_texture_reset: Option<usize>,
    pub pending_texture_uploads: Vec<(usize, RgbaImage)>,
    cover_loaded: Vec<bool>,
    cover_inflight: Option<usize>,
    cover_generation: u32,
    startup_initial_count: usize,
    pub screen: Screen,
    pub home_mode: HomeMode,
    pub sort_order: GameSortOrder,
    play_history: Vec<String>,
    pub selected: usize,
    pub prev_selected: usize,
    pub home_focus: HomeFocus,
    pub apps_filter: AppsFilter,
    pub apps_selected: usize,
    apps_cols: usize,
    apps_scroll_y: Option<f32>,
    apps_last_scroll: f32,
    apps_max_scroll: f32,
    touch_gesture: TouchGesture,
    pub modal: Option<ModalState>,
    pub game_tab: GameTab,
    pub game_row: usize,
    pub settings_row: usize,
    pub files: FileBrowser,
    /// Which kind of emulator a ROM starts with.
    pub rom_emulator: RomEmulator,
    pub game_fps_mode: GameFpsMode,
    pub game_fps_caps: GameFpsCaps,
    pub game_display_mode: GameDisplayMode,
    pub game_graphics_preset: GameGraphicsPreset,
    pub game_upscaler: GameUpscaler,
    pub switch2_launch_mode: Switch2LaunchMode,
    pub game_language: GameLanguage,
    pub games_root: String,
    pub show_fps: bool,
    pub show_log: bool,
    pub kanso_is_default: bool,
    pub default_prompted: bool,
    pub delete_after_unpack: bool,
    pub usb_mtp_enabled: bool,
    pub usb_status: UsbMtpStatus,
    usb_last_files_received: u32,
    usb_last_sd_changes: u32,
    /// The pending rescan was caused by a received file (else by a delete, move or rename).
    usb_rescan_received: bool,
    usb_needs_rescan: bool,
    pub sample_fallback: bool,
    pub toast_msg: String,
    pub toast_timer: f32,
    pub fonts: FontAtlas,
    pub draw_list: DrawList,

    // Smooth NX2Apple animations & shoulder-button debouncing
    pub row_offset: AnimValue,
    pub art_fade: AnimValue,
    pub focus_scale: AnimValue,
    pub cover_flow_pos: SpringValue,
    transition: Option<ScreenTransition>,
    pending_launch: Option<PendingLaunch>,
    startup_stage: StartupStage,
    startup_fade: Option<f32>,
    mode_toggle_cooldown: f32,
    fps_smooth: f32,
}

impl KansoApp {
    pub fn new(fs: &dyn PlatformFs, sys: &dyn PlatformSys, sample_fallback: bool) -> Self {
        let games_root = String::from("/games");
        // A game that an older Kanso staged into kaiHEN's contents goes back to its folder.
        revert_legacy_staging(fs);

        let settings = load_settings(fs);
        let play_history = load_play_history(fs);
        sys.set_usb_mtp_enabled(settings.usb_mtp_enabled);
        sync_default_launcher_if_needed(fs);
        let kanso_is_default = is_kanso_default_launcher(fs);
        let modal = if fs.exists("/switch/kanso/kanso.nro") && !settings.default_prompted && !kanso_is_default {
            Some(ModalState::DefaultLauncherPrompt { focused: 0 })
        } else {
            None
        };

        let mut games = scan_library(fs, &games_root, false);
        if games.is_empty() && sample_fallback {
            games = preview_sample_library();
        }
        sort_games_vec(&mut games, settings.sort_order, &play_history);
        let mut tools = scan_tools(fs);
        if tools.is_empty() && sample_fallback {
            tools = preview_sample_tools();
        }
        let mut cover_images: Vec<RgbaImage> = games.iter().map(|g| load_cover_or_placeholder(fs, g)).collect();
        for t in &tools {
            cover_images.push(load_cover_or_placeholder(fs, t));
        }

        let total_covers = cover_images.len();
        Self {
            games,
            tools,
            cover_images,
            textures: Vec::new(),
            tool_textures: Vec::new(),
            textures_dirty: true,
            pending_texture_reset: None,
            pending_texture_uploads: Vec::new(),
            cover_loaded: vec![true; total_covers],
            cover_inflight: None,
            cover_generation: 0,
            startup_initial_count: 0,
            screen: Screen::Home,
            home_mode: settings.home_mode,
            sort_order: settings.sort_order,
            play_history,
            selected: 0,
            prev_selected: 0,
            home_focus: HomeFocus::Cards,
            apps_filter: AppsFilter::All,
            apps_selected: 0,
            apps_cols: 5,
            apps_scroll_y: None,
            apps_last_scroll: 0.0,
            apps_max_scroll: 0.0,
            touch_gesture: TouchGesture::default(),
            modal,
            game_tab: GameTab::Overview,
            game_row: 0,
            settings_row: 0,
            files: FileBrowser::new(),
            rom_emulator: settings.rom_emulator,
            game_fps_mode: GameFpsMode::Fps60,
            game_fps_caps: GameFpsCaps::default(),
            game_display_mode: GameDisplayMode::Docked,
            game_graphics_preset: GameGraphicsPreset::Auto,
            game_upscaler: GameUpscaler::Auto,
            switch2_launch_mode: Switch2LaunchMode::Direct,
            game_language: GameLanguage::Auto,
            games_root,
            show_fps: settings.show_fps,
            show_log: settings.show_log,
            kanso_is_default,
            default_prompted: settings.default_prompted,
            delete_after_unpack: settings.delete_after_unpack,
            usb_mtp_enabled: settings.usb_mtp_enabled,
            usb_status: UsbMtpStatus::default(),
            usb_last_files_received: 0,
            usb_last_sd_changes: 0,
            usb_rescan_received: false,
            usb_needs_rescan: false,
            sample_fallback,
            toast_msg: String::new(),
            toast_timer: 0.0,
            fonts: FontAtlas::new(),
            draw_list: DrawList::default(),
            row_offset: AnimValue::new(0.0, console::MOTION_ROW),
            art_fade: AnimValue::new(1.0, console::MOTION_ARTWORK),
            focus_scale: AnimValue::new(console::FOCUS_SCALE, console::MOTION_ROW),
            cover_flow_pos: SpringValue::new(0.0, 0.24, 0.12),
            transition: None,
            pending_launch: None,
            startup_stage: StartupStage::Ready,
            startup_fade: None,
            mode_toggle_cooldown: 0.0,
            fps_smooth: 60.0,
        }
    }

    /// Lightweight constructor for Switch 2: shows the startup screen on Frame 0
    /// and incrementally scans + decodes covers before uploading GPU textures.
    pub fn new_deferred(_sys: &dyn PlatformSys, sample_fallback: bool) -> Self {
        let games_root = String::from("/games");
        Self {
            games: Vec::new(),
            tools: Vec::new(),
            cover_images: Vec::new(),
            textures: Vec::new(),
            tool_textures: Vec::new(),
            textures_dirty: false,
            pending_texture_reset: None,
            pending_texture_uploads: Vec::new(),
            cover_loaded: Vec::new(),
            cover_inflight: None,
            cover_generation: 0,
            startup_initial_count: 0,
            screen: Screen::Home,
            home_mode: HomeMode::ConsoleHome,
            sort_order: GameSortOrder::RecentlyPlayed,
            play_history: Vec::new(),
            selected: 0,
            prev_selected: 0,
            home_focus: HomeFocus::Cards,
            apps_filter: AppsFilter::All,
            apps_selected: 0,
            apps_cols: 5,
            apps_scroll_y: None,
            apps_last_scroll: 0.0,
            apps_max_scroll: 0.0,
            touch_gesture: TouchGesture::default(),
            modal: None,
            game_tab: GameTab::Overview,
            game_row: 0,
            settings_row: 0,
            files: FileBrowser::new(),
            rom_emulator: RomEmulator::Standalone,
            game_fps_mode: GameFpsMode::Fps60,
            game_fps_caps: GameFpsCaps::default(),
            game_display_mode: GameDisplayMode::Docked,
            game_graphics_preset: GameGraphicsPreset::Auto,
            game_upscaler: GameUpscaler::Auto,
            switch2_launch_mode: Switch2LaunchMode::Direct,
            game_language: GameLanguage::Auto,
            games_root,
            show_fps: false,
            show_log: false,
            kanso_is_default: false,
            default_prompted: false,
            delete_after_unpack: true,
            usb_mtp_enabled: true,
            usb_status: UsbMtpStatus::default(),
            usb_last_files_received: 0,
            usb_last_sd_changes: 0,
            usb_rescan_received: false,
            usb_needs_rescan: false,
            sample_fallback,
            toast_msg: String::new(),
            toast_timer: 0.0,
            fonts: FontAtlas::new(),
            draw_list: DrawList::default(),
            row_offset: AnimValue::new(0.0, console::MOTION_ROW),
            art_fade: AnimValue::new(1.0, console::MOTION_ARTWORK),
            focus_scale: AnimValue::new(console::FOCUS_SCALE, console::MOTION_ROW),
            cover_flow_pos: SpringValue::new(0.0, 0.24, 0.12),
            transition: None,
            pending_launch: None,
            startup_stage: StartupStage::SplashFrame,
            startup_fade: None,
            mode_toggle_cooldown: 0.0,
            fps_smooth: 60.0,
        }
    }

    pub fn current_view_id(&self) -> ViewId {
        match self.screen {
            Screen::Home => match self.home_mode {
                HomeMode::ConsoleHome => ViewId::ConsoleHome,
                HomeMode::CoverFlow => ViewId::CoverFlow,
            },
            Screen::Apps => ViewId::Apps,
            Screen::GamePage => ViewId::GamePage,
            Screen::Settings => ViewId::Settings,
            Screen::Files => ViewId::Files,
        }
    }

    fn start_transition(&mut self, from: ViewId, to: ViewId) {
        if from == to {
            return;
        }
        let (in_dx, in_dy, out_dx, out_dy) = match (from, to) {
            (ViewId::ConsoleHome, ViewId::CoverFlow) => (0.0, 14.0, 0.0, -10.0),
            (ViewId::CoverFlow, ViewId::ConsoleHome) => (0.0, -14.0, 0.0, 10.0),
            (_, ViewId::Apps) => (0.0, 20.0, 0.0, -12.0),
            (ViewId::Apps, ViewId::ConsoleHome | ViewId::CoverFlow) => (0.0, -14.0, 0.0, 18.0),
            (ViewId::ConsoleHome | ViewId::CoverFlow, ViewId::GamePage | ViewId::Settings)
            | (ViewId::Apps | ViewId::GamePage, ViewId::Settings)
            | (ViewId::Settings, ViewId::Files) => (22.0, 0.0, -14.0, 0.0),
            (ViewId::GamePage | ViewId::Settings, ViewId::ConsoleHome | ViewId::CoverFlow)
            | (ViewId::Files, ViewId::Settings) => (-16.0, 0.0, 20.0, 0.0),
            _ => (0.0, 12.0, 0.0, -8.0),
        };
        self.transition =
            Some(ScreenTransition { from, to, elapsed: 0.0, duration: 0.17, in_dx, in_dy, out_dx, out_dy });
    }

    fn navigate_to(&mut self, next: Screen) {
        let from = self.current_view_id();
        self.screen = next;
        let to = self.current_view_id();
        self.start_transition(from, to);
    }

    pub fn apply_synced_textures(&mut self, all: Vec<TextureId>) {
        let split = self.games.len().min(all.len());
        self.textures = all[..split].to_vec();
        self.tool_textures = all[split..].to_vec();
        self.textures_dirty = false;
    }

    fn persist_settings(&self, fs: &dyn PlatformFs) {
        let _ = save_settings(
            fs,
            &KansoSettings {
                default_prompted: self.default_prompted,
                home_mode: self.home_mode,
                sort_order: self.sort_order,
                show_fps: self.show_fps,
                show_log: self.show_log,
                delete_after_unpack: self.delete_after_unpack,
                usb_mtp_enabled: self.usb_mtp_enabled,
                rom_emulator: self.rom_emulator,
            },
        );
    }

    fn toggle_sort_order(&mut self, fs: &dyn PlatformFs) {
        self.sort_order = self.sort_order.toggle();
        self.persist_settings(fs);
        if !self.games.is_empty() {
            let order = sorted_game_indices(&self.games, self.sort_order, &self.play_history);
            let old_sel = self.selected.min(self.games.len() - 1);
            let new_sel = order.iter().position(|&idx| idx == old_sel).unwrap_or(0);
            let old_games = core::mem::take(&mut self.games);
            let mut game_slots: Vec<Option<GameEntry>> = old_games.into_iter().map(Some).collect();
            self.games = order.iter().filter_map(|&idx| game_slots[idx].take()).collect();

            let t_len = self.tools.len();
            if self.cover_images.len() == order.len() + t_len {
                let old_imgs = core::mem::take(&mut self.cover_images);
                let mut img_slots: Vec<Option<RgbaImage>> = old_imgs.into_iter().map(Some).collect();
                let mut new_imgs: Vec<RgbaImage> = order.iter().filter_map(|&idx| img_slots[idx].take()).collect();
                new_imgs.extend(img_slots[order.len()..].iter_mut().filter_map(Option::take));
                self.cover_images = new_imgs;
            }
            if self.textures.len() == order.len() {
                let old_tex = core::mem::take(&mut self.textures);
                self.textures = order.iter().map(|&idx| old_tex[idx]).collect();
            }
            if self.cover_loaded.len() == order.len() + t_len {
                let old_loaded = core::mem::take(&mut self.cover_loaded);
                let mut new_loaded: Vec<bool> = order.iter().map(|&idx| old_loaded[idx]).collect();
                new_loaded.extend_from_slice(&old_loaded[order.len()..]);
                self.cover_loaded = new_loaded;
            }
            self.cover_generation = self.cover_generation.wrapping_add(1);
            self.cover_inflight = None;
            self.pending_texture_uploads.clear();
            self.select_game(new_sel, true);
        }
        self.set_toast(format!("Sorted by {}", self.sort_order.label()));
    }

    fn toggle_home_mode(&mut self, fs: &dyn PlatformFs) {
        if self.mode_toggle_cooldown > 0.0 {
            return;
        }
        let from = self.current_view_id();
        self.home_mode = self.home_mode.toggle();
        self.mode_toggle_cooldown = 0.20;
        self.home_focus = HomeFocus::Cards;
        self.row_offset.set_immediate(self.selected as f32);
        self.cover_flow_pos.set_immediate(self.selected as f32);
        self.start_transition(from, self.current_view_id());
        self.persist_settings(fs);
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast_msg = msg.into();
        self.toast_timer = 3.5;
    }

    /// A toast that stays longer than [`App::set_toast`], for advice the user must read.
    pub fn set_long_toast(&mut self, msg: impl Into<String>) {
        self.toast_msg = msg.into();
        self.toast_timer = 10.0;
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

    fn assign_texture_slots(&mut self, fs: &dyn PlatformFs, initial_games: usize) {
        let g_len = self.games.len();
        let t_len = self.tools.len();
        let total = g_len + t_len;
        self.textures = (0..g_len).map(|i| TextureId(i as u32)).collect();
        self.tool_textures = (0..t_len).map(|i| TextureId((g_len + i) as u32)).collect();
        self.cover_images.clear();
        self.textures_dirty = false;
        self.pending_texture_reset = Some(total);
        self.pending_texture_uploads.clear();
        self.cover_loaded = vec![false; total];
        self.cover_inflight = None;
        self.cover_generation = self.cover_generation.wrapping_add(1);

        let count = initial_games.min(g_len);
        for i in 0..count {
            self.cover_loaded[i] = true;
            let img = load_cover_or_placeholder(fs, &self.games[i]);
            self.pending_texture_uploads.push((i, img));
        }
    }

    fn slot_entry(&self, slot: usize) -> Option<&crate::library::GameEntry> {
        if slot < self.games.len() {
            self.games.get(slot)
        } else {
            self.tools.get(slot - self.games.len())
        }
    }

    fn decode_slot(&self, fs: &dyn PlatformFs, slot: usize) -> Option<RgbaImage> {
        self.slot_entry(slot).map(|entry| load_cover_or_placeholder(fs, entry))
    }

    fn find_nearest_unloaded(&self, start: usize, len: usize, focus: usize) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let center = focus.min(len - 1);
        for d in 0..len {
            let right = center + d;
            if right < len && !self.cover_loaded.get(start + right).copied().unwrap_or(true) {
                return Some(start + right);
            }
            if d > 0 && center >= d {
                let left = center - d;
                if !self.cover_loaded.get(start + left).copied().unwrap_or(true) {
                    return Some(start + left);
                }
            }
        }
        None
    }

    fn next_priority_unloaded_slot(&self) -> Option<usize> {
        let g_len = self.games.len();
        let t_len = self.tools.len();
        if self.screen == Screen::Apps {
            self.find_nearest_unloaded(g_len, t_len, self.apps_selected)
                .or_else(|| self.find_nearest_unloaded(0, g_len, self.selected))
        } else {
            self.find_nearest_unloaded(0, g_len, self.selected)
                .or_else(|| self.find_nearest_unloaded(g_len, t_len, self.apps_selected))
        }
    }

    fn stream_next_cover(&mut self, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        let g_len = self.games.len();
        let t_len = self.tools.len();
        if self.cover_loaded.len() != g_len + t_len {
            return;
        }
        if sys.supports_async_cover_decode() {
            if let Some((gen, slot, maybe_img)) = sys.poll_cover_decode() {
                self.cover_inflight = None;
                if gen == self.cover_generation && slot < self.cover_loaded.len() && !self.cover_loaded[slot] {
                    self.cover_loaded[slot] = true;
                    if let Some(img) =
                        maybe_img.or_else(|| self.slot_entry(slot).map(|e| RgbaImage::placeholder_for_title(&e.title)))
                    {
                        self.pending_texture_uploads.push((slot, img));
                    }
                }
            }
            if self.cover_inflight.is_none() && self.pending_texture_uploads.is_empty() {
                if let Some(slot) = self.next_priority_unloaded_slot() {
                    if let Some(entry) = self.slot_entry(slot) {
                        if entry.cover_path.is_some() || entry.embedded_icon.is_some() {
                            if sys.submit_cover_decode(
                                self.cover_generation,
                                slot,
                                entry.cover_path.as_deref(),
                                entry.embedded_icon.as_deref(),
                            ) {
                                self.cover_inflight = Some(slot);
                            }
                        } else {
                            let img = RgbaImage::placeholder_for_title(&entry.title);
                            self.cover_loaded[slot] = true;
                            self.pending_texture_uploads.push((slot, img));
                        }
                    }
                }
            }
            return;
        }

        if let Some(slot) = self.next_priority_unloaded_slot() {
            self.cover_loaded[slot] = true;
            if let Some(img) = self.decode_slot(fs, slot) {
                self.pending_texture_uploads.push((slot, img));
            }
        }
    }

    pub fn rescan(&mut self, fs: &dyn PlatformFs, sample_fallback: bool) {
        let mut games = scan_library(fs, &self.games_root, false);
        if games.is_empty() && sample_fallback {
            games = preview_sample_library();
        }
        let mut tools = scan_tools(fs);
        if tools.is_empty() && sample_fallback {
            tools = preview_sample_tools();
        }
        self.play_history = load_play_history(fs);
        sort_games_vec(&mut games, self.sort_order, &self.play_history);
        self.games = games;
        self.tools = tools;
        let initial = self.games.len().min(5);
        self.assign_texture_slots(fs, initial);
        self.kanso_is_default = is_kanso_default_launcher(fs);
        self.modal = None;
        self.home_focus = HomeFocus::Cards;
        self.apps_selected = self.apps_selected.min(self.tools.len().saturating_sub(1));
        self.select_game(0, true);
        self.set_toast(format!("Scanned {} game(s), {} app(s)", self.games.len(), self.tools.len()));
    }

    pub fn is_startup_ready(&self) -> bool {
        self.startup_stage == StartupStage::Ready
    }

    pub fn update(&mut self, input: &FrameInput, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        let dt = input.dt.clamp(0.001, 0.05);
        let (vw, vh) = virtual_canvas(input.width, input.height, input.is_handheld);

        if self.startup_stage != StartupStage::Ready {
            self.draw_list.clear(vw, vh);
            match self.startup_stage {
                StartupStage::SplashFrame => {
                    draw_startup_screen(&mut self.draw_list, &mut self.fonts, "Starting...", 0.08);
                    self.startup_stage = StartupStage::ScanLibrary;
                }
                StartupStage::ScanLibrary => {
                    revert_legacy_staging(fs);
                    let settings = load_settings(fs);
                    let play_history = load_play_history(fs);
                    sync_default_launcher_if_needed(fs);
                    let kanso_is_default = is_kanso_default_launcher(fs);
                    self.home_mode = settings.home_mode;
                    self.sort_order = settings.sort_order;
                    self.play_history = play_history;
                    self.show_fps = settings.show_fps;
                    self.show_log = settings.show_log;
                    self.kanso_is_default = kanso_is_default;
                    self.default_prompted = settings.default_prompted;
                    self.delete_after_unpack = settings.delete_after_unpack;
                    self.usb_mtp_enabled = settings.usb_mtp_enabled;
                    self.rom_emulator = settings.rom_emulator;
                    sys.set_usb_mtp_enabled(self.usb_mtp_enabled);
                    if let Some(advice) = host_title_advice(sys.current_program_id()) {
                        self.set_long_toast(advice);
                    }
                    self.modal =
                        if fs.exists("/switch/kanso/kanso.nro") && !settings.default_prompted && !kanso_is_default {
                            Some(ModalState::DefaultLauncherPrompt { focused: 0 })
                        } else {
                            None
                        };

                    let mut games = scan_library(fs, &self.games_root, false);
                    if games.is_empty() && self.sample_fallback {
                        games = preview_sample_library();
                    }
                    sort_games_vec(&mut games, self.sort_order, &self.play_history);
                    let mut tools = scan_tools(fs);
                    if tools.is_empty() && self.sample_fallback {
                        tools = preview_sample_tools();
                    }
                    self.games = games;
                    self.tools = tools;
                    self.assign_texture_slots(fs, 0);
                    self.startup_initial_count = self.games.len().min(5);
                    if self.startup_initial_count == 0 {
                        self.startup_stage = StartupStage::Ready;
                        self.startup_fade = Some(0.0);
                        draw_startup_screen(&mut self.draw_list, &mut self.fonts, "Preparing display...", 1.0);
                    } else {
                        self.startup_stage = StartupStage::DecodeCovers { next_idx: 0 };
                        draw_startup_screen(&mut self.draw_list, &mut self.fonts, "Scanning library...", 0.24);
                    }
                }
                StartupStage::DecodeCovers { next_idx } => {
                    let total = self.startup_initial_count;
                    let end = (next_idx + 3).min(total);
                    for idx in next_idx..end {
                        self.cover_loaded[idx] = true;
                        let img = load_cover_or_placeholder(fs, &self.games[idx]);
                        self.pending_texture_uploads.push((idx, img));
                    }
                    if end >= total {
                        self.startup_stage = StartupStage::Ready;
                        self.startup_fade = Some(0.0);
                        draw_startup_screen(&mut self.draw_list, &mut self.fonts, "Preparing display...", 1.0);
                    } else {
                        self.startup_stage = StartupStage::DecodeCovers { next_idx: end };
                        let frac = 0.24 + 0.72 * (end as f32 / total.max(1) as f32);
                        let msg = format!("Loading covers ({end} / {total})...");
                        draw_startup_screen(&mut self.draw_list, &mut self.fonts, &msg, frac);
                    }
                }
                StartupStage::Ready => {}
            }
            return;
        }

        if let Some(f) = &mut self.startup_fade {
            *f += dt;
            if *f >= 0.30 {
                self.startup_fade = None;
            }
        }
        let actively_scrubbing_home = self.touch_gesture.active
            && self.touch_gesture.dragging
            && self.screen == Screen::Home
            && self.modal.is_none();
        if !actively_scrubbing_home {
            self.row_offset.step(dt);
            self.cover_flow_pos.step(dt);
        }
        self.art_fade.step(dt);
        self.focus_scale.step(dt);
        if self.mode_toggle_cooldown > 0.0 {
            self.mode_toggle_cooldown = (self.mode_toggle_cooldown - dt).max(0.0);
        }
        if let Some(tr) = &mut self.transition {
            tr.elapsed += dt;
            if tr.elapsed >= tr.duration {
                self.transition = None;
            }
        }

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

        if let Some(pl) = &mut self.pending_launch {
            pl.elapsed += dt;
            if pl.frames_left == 0 && pl.elapsed >= pl.hold {
                let pending = self.pending_launch.take().unwrap();
                let launch_res = match pending.kind {
                    PendingLaunchKind::Game(idx) => {
                        if let Some(game) = self.games.get(idx).cloned() {
                            self.play_history = record_play_history(fs, &game_history_key(&game));
                            launch_game(fs, sys, &game, self.rom_emulator)
                        } else {
                            Err(String::from("Game entry missing"))
                        }
                    }
                    PendingLaunchKind::Tool(idx) => {
                        if let Some(tool) = self.tools.get(idx) {
                            let argv = format!("\"sdmc:{}\"", tool.path);
                            sys.launch_homebrew(&tool.path, &argv)
                        } else {
                            Err(String::from("App entry missing"))
                        }
                    }
                };
                match launch_res {
                    Ok(()) => {
                        self.draw_list.clear(vw, vh);
                        pending.draw(&mut self.draw_list, &mut self.fonts);
                        return;
                    }
                    Err(err) => self.set_toast(err),
                }
            } else {
                pl.frames_left = pl.frames_left.saturating_sub(1);
                self.draw_list.clear(vw, vh);
                pl.draw(&mut self.draw_list, &mut self.fonts);
                return;
            }
        }

        for &ev in &input.events {
            self.handle_action(ev, fs, sys);
        }

        // The file browser deletes a few items per frame so the UI stays live.
        if let Some(msg) = self.files.tick(fs) {
            self.set_toast(msg);
        }
        // Deleted files can be library entries. Rescan once the browser is closed.
        if self.screen != Screen::Files && self.files.changed {
            self.files.changed = false;
            self.rescan(fs, self.sample_fallback);
        }

        let (released_tap, released_swipe) = self.process_touch_input(dt, vw, vh, input);

        enum UnpackDoneAction {
            Success { title: String, unpacked_dir: String, delete_source: bool, source_paths: Vec<String> },
            Failed { title: String, error: String },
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
                        let unpacked_dir = if !st.out_dir.is_empty() { st.out_dir } else { target_dir.clone() };
                        unpack_done_action = Some(UnpackDoneAction::Success {
                            title: title.clone(),
                            unpacked_dir,
                            delete_source: *delete_source,
                            source_paths: source_paths.clone(),
                        });
                    }
                    UnpackState::Failed => {
                        let t = title.clone();
                        let err = if st.error.is_empty() { String::from("Unknown unpack error") } else { st.error };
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
                UnpackDoneAction::Success { title, unpacked_dir, delete_source, source_paths } => {
                    // The title id of the package, to find the game folder when its path differs.
                    let package_tid = self.games.get(self.selected).map(|g| g.title_id).unwrap_or(0);
                    let unpacked_tid = unpacked_title_id(fs, &unpacked_dir).unwrap_or(package_tid);
                    self.rescan(fs, self.sample_fallback);
                    // The package is deleted only when the game list shows the unpacked game. Before, the
                    // package was deleted first, and a game folder that the list did not show made "Play Now"
                    // start the first game of the list (Pokopia started Mario Kart World, 2026-12-09).
                    let found = find_unpacked_game(&self.games, &unpacked_dir, unpacked_tid);
                    match found {
                        Some(_) => {
                            let deleted_count = if delete_source {
                                remove_redundant_packages(fs, &self.games_root, &source_paths)
                            } else {
                                0
                            };
                            if deleted_count > 0 {
                                self.rescan(fs, self.sample_fallback);
                            }
                            let idx = find_unpacked_game(&self.games, &unpacked_dir, unpacked_tid).unwrap_or(0);
                            self.select_game(idx, true);
                            self.modal =
                                Some(ModalState::UnpackComplete { game_idx: self.selected, focused: 0, deleted_count });
                        }
                        None => {
                            self.modal = Some(ModalState::UnpackError {
                                title,
                                error: format!(
                                    "The unpack finished, but the game list does not show a game in \"{unpacked_dir}\". \
                                     The package was kept."
                                ),
                            });
                        }
                    }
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

        if self.pending_launch.is_none() {
            let next_usb = sys.poll_usb_mtp();
            if next_usb.files_received > self.usb_last_files_received {
                self.usb_last_files_received = next_usb.files_received;
                self.usb_needs_rescan = true;
                self.usb_rescan_received = true;
            }
            // A game deleted, moved or renamed on the computer must leave the library too.
            if next_usb.sd_changes > self.usb_last_sd_changes {
                self.usb_last_sd_changes = next_usb.sd_changes;
                self.usb_needs_rescan = true;
            }
            if self.usb_needs_rescan && next_usb.state != UsbMtpState::Transferring {
                self.usb_needs_rescan = false;
                self.rescan(fs, self.sample_fallback);
                if core::mem::take(&mut self.usb_rescan_received) {
                    self.set_toast("USB transfer complete — library refreshed");
                } else {
                    self.set_toast("SD card changed over USB — library refreshed");
                }
            }
            self.usb_status = next_usb;
            self.stream_next_cover(fs, sys);
        }

        // Virtual coordinate space: responsive 1536x864 Handheld / 1920x1080+ Docked TV
        self.draw_list.clear(vw, vh);

        let fade_start = if self.startup_fade.is_some() {
            self.draw_list.rect(
                Rect::new(0.0, 0.0, vw, vh),
                0.0,
                crate::tokens::Color::rgba_u8(0x00, 0x00, 0x00, 0xFF),
            );
            Some(self.draw_list.cmds.len())
        } else {
            None
        };

        let hits = if let Some(tr) = self.transition {
            let t = (tr.elapsed / tr.duration).clamp(0.0, 1.0);
            let inv = 1.0 - t;
            let eased = 1.0 - inv * inv * inv;

            self.draw_list.rect(Rect::new(0.0, 0.0, vw, vh), 0.0, color::BACKGROUND);

            let out_start = self.draw_list.cmds.len();
            let _ = self.draw_view_only(tr.from, input, false);
            self.draw_list.transform_range(out_start, tr.out_dx * eased, tr.out_dy * eased, 1.0 - eased * 0.55);

            let in_start = self.draw_list.cmds.len();
            let active_view = self.current_view_id();
            let active_hits = self.draw_view_only(active_view, input, true);
            self.draw_list.transform_range(in_start, tr.in_dx * (1.0 - eased), tr.in_dy * (1.0 - eased), eased);
            active_hits
        } else {
            let active_view = self.current_view_id();
            self.draw_view_only(active_view, input, true)
        };
        let home_hits = hits.home_hits;
        let flow_hits = hits.flow_hits;
        let apps_hits = hits.apps_hits;
        let game_hits = hits.game_hits;
        let settings_hits = hits.settings_hits;
        let files_hits = hits.files_hits;

        let modal_hits = self.draw_active_modal();

        if let (Some(f), Some(start_idx)) = (self.startup_fade, fade_start) {
            let t = (f / 0.30).clamp(0.0, 1.0);
            let inv = 1.0 - t;
            let eased = 1.0 - inv * inv * inv;
            self.draw_list.transform_range(start_idx, 0.0, 10.0 * (1.0 - eased), eased);
        }

        if let Some((start_x, _start_y, dx, dy, vx, _vy)) = released_swipe {
            self.handle_swipe_release(vw, vh, start_x, dx, dy, vx);
        } else {
            let tap_pt = released_tap.or_else(|| {
                input.tap.map(|(rx, ry)| (rx * (vw / input.width.max(1.0)), ry * (vh / input.height.max(1.0))))
            });
            if let Some((tx, ty)) = tap_pt {
                if let (Some(fh), None) = (files_hits, &self.modal) {
                    self.handle_files_tap(tx, ty, fh, fs);
                } else {
                    self.handle_tap(
                        tx,
                        ty,
                        modal_hits,
                        home_hits,
                        flow_hits,
                        apps_hits,
                        game_hits,
                        settings_hits,
                        fs,
                        sys,
                    );
                }
            }
        }

        if let Some(pl) = &self.pending_launch {
            self.draw_list.clear(vw, vh);
            pl.draw(&mut self.draw_list, &mut self.fonts);
            return;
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

        draw_usb_hud(&mut self.draw_list, &mut self.fonts, &self.usb_status);

        if !self.toast_msg.is_empty() {
            draw_toast(&mut self.draw_list, &mut self.fonts, &self.toast_msg);
        }
    }

    fn draw_view_only(&mut self, view: ViewId, input: &FrameInput, update_apps_metrics: bool) -> ViewHits {
        let mut hits = ViewHits::default();
        let top_focus = match self.home_focus {
            HomeFocus::TopBar(i) => Some(i),
            _ => None,
        };

        match view {
            ViewId::ConsoleHome => {
                hits.home_hits = Some(draw_console_home(
                    &mut self.draw_list,
                    &mut self.fonts,
                    input,
                    &self.usb_status,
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
            ViewId::CoverFlow => {
                hits.flow_hits = Some(draw_cover_flow(
                    &mut self.draw_list,
                    &mut self.fonts,
                    input,
                    &self.usb_status,
                    &self.games,
                    &self.textures,
                    self.selected,
                    self.cover_flow_pos.value,
                    top_focus,
                ));
            }
            ViewId::Apps => {
                let scroll_arg = if update_apps_metrics { self.apps_scroll_y } else { Some(self.apps_last_scroll) };
                let ah = draw_apps_page(
                    &mut self.draw_list,
                    &mut self.fonts,
                    input,
                    &self.usb_status,
                    &self.tools,
                    &self.tool_textures,
                    self.apps_filter,
                    self.apps_selected,
                    scroll_arg,
                );
                if update_apps_metrics {
                    self.apps_cols = ah.cols.max(1);
                    self.apps_last_scroll = ah.current_scroll;
                    self.apps_max_scroll = ah.max_scroll;
                }
                hits.apps_hits = Some(ah);
            }
            ViewId::GamePage => {
                if let Some(game) = self.games.get(self.selected) {
                    let tex = self.textures.get(self.selected).copied();
                    hits.game_hits = Some(draw_game_page(
                        &mut self.draw_list,
                        &mut self.fonts,
                        game,
                        tex,
                        self.game_tab,
                        self.game_row,
                        self.rom_emulator,
                        self.game_fps_mode,
                        self.game_fps_caps,
                        self.game_display_mode,
                        self.game_graphics_preset,
                        self.game_upscaler,
                        self.switch2_launch_mode,
                        self.game_language,
                    ));
                }
            }
            ViewId::Settings => {
                let tex = self.textures.get(self.selected).copied();
                hits.settings_hits = Some(draw_settings_page(
                    &mut self.draw_list,
                    &mut self.fonts,
                    tex,
                    self.games.len(),
                    self.home_mode,
                    self.sort_order,
                    &self.games_root,
                    self.show_fps,
                    self.show_log,
                    self.kanso_is_default,
                    self.usb_mtp_enabled,
                    &self.usb_status,
                    input.width.max(1.0) as u32,
                    input.height.max(1.0) as u32,
                    input.is_handheld,
                    self.settings_row,
                ));
            }
            ViewId::Files => {
                let tex = self.textures.get(self.selected).copied();
                hits.files_hits = Some(draw_files_page(&mut self.draw_list, &mut self.fonts, tex, &self.files));
            }
        }
        hits
    }

    fn draw_active_modal(&mut self) -> Option<crate::views::common::ModalHits> {
        let modal = self.modal.as_ref()?;
        match modal {
            ModalState::DefaultLauncherPrompt { focused } => Some(draw_modal_dialog(
                &mut self.draw_list,
                &mut self.fonts,
                "Set Kanso as Default Launcher?",
                "",
                "Sets Kanso as /hbmenu.nro so Album and exiting emulators return straight here. Original hbmenu stays accessible in Apps and can be restored with one click in Settings.",
                &[
                    ("Set as Default", true, false),
                    ("Keep hbmenu", false, false),
                ],
                *focused,
            )),
            ModalState::UnpackPrompt {
                game_idx,
                delete_source,
                focus_checkbox,
                focused_btn,
            } => {
                let game = self.games.get(*game_idx)?;
                let body = if game.format == GameFormat::Nup {
                    format!(
                        "\"{}\" is a NUP package. Unpack it once on the console into exefs/ + romfs.bin; no keys are needed. Kanso then starts the game folder directly.",
                        game.title
                    )
                } else {
                    format!(
                        "\"{}\" is an encrypted {} package. Unpack it once on the console with prod.keys into exefs/ + romfs.bin. Kanso then starts the game folder directly.",
                        game.title,
                        game.format.label()
                    )
                };
                Some(draw_modal_dialog_ex(
                    &mut self.draw_list,
                    &mut self.fonts,
                    "Unpack Required",
                    "",
                    body.as_str(),
                    Some(("Delete source files after extract", *delete_source, *focus_checkbox)),
                    &[("Unpack", true, false), ("Cancel", false, false)],
                    *focused_btn,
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
                        "",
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
                        "",
                        body.as_str(),
                        &[("Play Now", true, false), ("Done", false, false)],
                        *focused,
                    ))
                }
            }
            ModalState::UnpackError { title, error } => {
                Some(draw_modal_dialog(
                    &mut self.draw_list,
                    &mut self.fonts,
                    "Unpack Failed",
                    title.as_str(),
                    error.as_str(),
                    &[("OK", true, false)],
                    0,
                ))
            }
            ModalState::DeletePackagesConfirm { game_idx, focused } => {
                let game = self.games.get(*game_idx)?;
                let sub = format!("{} redundant file(s)", game.redundant_packages.len());
                let body = format!(
                    "\"{}\" is already unpacked as a game folder. Delete the redundant source archive(s) to reclaim SD space?",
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
            ModalState::DeleteGameConfirm { game_idx, focused } => {
                let game = self.games.get(*game_idx)?;
                let body = format!(
                    "Deletes the game folder {} and its shader files (shader pack and caches in {}/). The save and mods stay.",
                    crate::file_browser::display_path(&game.path),
                    crate::game_delete::title_dir(game.title_id)
                );
                Some(draw_modal_dialog(
                    &mut self.draw_list,
                    &mut self.fonts,
                    "Delete Game?",
                    game.title.as_str(),
                    body.as_str(),
                    &[("Delete", false, true), ("Cancel", true, false)],
                    *focused,
                ))
            }
            ModalState::ReplaceSaveConfirm { game_idx, title_id, from, focused } => {
                let game = self.games.get(*game_idx)?;
                let sub = crate::file_browser::display_path(from);
                let body = format!(
                    "Kanso already has a save for \"{}\". It is kept as a backup in sdmc:/kanso/{:016x}/ and the picked save is used from now on.",
                    game.title, title_id
                );
                Some(draw_modal_dialog(
                    &mut self.draw_list,
                    &mut self.fonts,
                    "Replace Kanso's Save?",
                    sub.as_str(),
                    body.as_str(),
                    &[("Replace", false, true), ("Cancel", true, false)],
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
            ModalState::DefaultLauncherPrompt { .. } => 2,
            ModalState::UnpackPrompt { .. } => 2,
            ModalState::UnpackComplete { game_idx, .. } => {
                let has_red = self.games.get(*game_idx).is_some_and(|g| !g.redundant_packages.is_empty());
                if has_red {
                    3
                } else {
                    2
                }
            }
            ModalState::UnpackError { .. } => 1,
            ModalState::DeletePackagesConfirm { .. } => 2,
            ModalState::DeleteGameConfirm { .. } => 2,
            ModalState::ReplaceSaveConfirm { .. } => 2,
            ModalState::UnpackProgress { .. } => 1,
        };
        if let ModalState::UnpackPrompt { delete_source, focus_checkbox, focused_btn, .. } = modal {
            match action {
                InputAction::Up => {
                    if let Some(ModalState::UnpackPrompt { focus_checkbox: fc, .. }) = &mut self.modal {
                        *fc = true;
                    }
                }
                InputAction::Down => {
                    if let Some(ModalState::UnpackPrompt { focus_checkbox: fc, .. }) = &mut self.modal {
                        *fc = false;
                    }
                }
                InputAction::Left => {
                    if let Some(ModalState::UnpackPrompt { focus_checkbox: fc, focused_btn: fb, .. }) = &mut self.modal
                    {
                        *fc = false;
                        *fb = fb.saturating_sub(1);
                    }
                }
                InputAction::Right => {
                    if let Some(ModalState::UnpackPrompt { focus_checkbox: fc, focused_btn: fb, .. }) = &mut self.modal
                    {
                        *fc = false;
                        *fb = (*fb + 1).min(1);
                    }
                }
                InputAction::Back => {
                    self.modal = None;
                }
                InputAction::Activate => {
                    if focus_checkbox {
                        let new_val = !delete_source;
                        self.delete_after_unpack = new_val;
                        self.persist_settings(fs);
                        if let Some(ModalState::UnpackPrompt { delete_source: ds, .. }) = &mut self.modal {
                            *ds = new_val;
                        }
                    } else {
                        self.activate_modal_button(focused_btn, fs, sys);
                    }
                }
                _ => {}
            }
            return;
        }
        match action {
            InputAction::Left | InputAction::Up => {
                if let Some(m) = &mut self.modal {
                    let f = match m {
                        ModalState::DefaultLauncherPrompt { focused }
                        | ModalState::UnpackComplete { focused, .. }
                        | ModalState::DeletePackagesConfirm { focused, .. }
                        | ModalState::DeleteGameConfirm { focused, .. }
                        | ModalState::ReplaceSaveConfirm { focused, .. } => Some(focused),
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
                        ModalState::DefaultLauncherPrompt { focused }
                        | ModalState::UnpackComplete { focused, .. }
                        | ModalState::DeletePackagesConfirm { focused, .. }
                        | ModalState::DeleteGameConfirm { focused, .. }
                        | ModalState::ReplaceSaveConfirm { focused, .. } => Some(focused),
                        _ => None,
                    };
                    if let Some(f) = f {
                        *f = (*f + 1).min(btn_count - 1);
                    }
                }
            }
            InputAction::Back => {
                if matches!(self.modal, Some(ModalState::DefaultLauncherPrompt { .. })) {
                    self.default_prompted = true;
                    self.persist_settings(fs);
                }
                self.modal = None;
            }
            InputAction::Activate => {
                let focused = match &modal {
                    ModalState::DefaultLauncherPrompt { focused }
                    | ModalState::UnpackComplete { focused, .. }
                    | ModalState::DeletePackagesConfirm { focused, .. }
                    | ModalState::DeleteGameConfirm { focused, .. }
                    | ModalState::ReplaceSaveConfirm { focused, .. } => *focused,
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
            ModalState::DefaultLauncherPrompt { .. } => {
                self.default_prompted = true;
                self.persist_settings(fs);
                if btn_idx == 0 {
                    match set_kanso_as_default(fs) {
                        Ok(msg) => {
                            self.rescan(fs, self.sample_fallback);
                            self.set_toast(msg);
                        }
                        Err(err) => self.set_toast(err),
                    }
                } else {
                    self.set_toast("Keeping hbmenu as default (changeable in Settings)");
                }
            }
            ModalState::UnpackPrompt { game_idx, delete_source, .. } => {
                if btn_idx == 0 {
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
                                self.modal = Some(ModalState::UnpackError { title: game.title, error: err });
                            }
                        }
                    }
                }
            }
            ModalState::UnpackComplete { game_idx, .. } => {
                let has_red = self.games.get(game_idx).is_some_and(|g| !g.redundant_packages.is_empty());
                if btn_idx == 0 {
                    self.selected = game_idx.min(self.games.len().saturating_sub(1));
                    self.trigger_primary(fs, sys);
                } else if has_red && btn_idx == 1 {
                    self.modal = Some(ModalState::DeletePackagesConfirm { game_idx, focused: 1 });
                }
            }
            ModalState::UnpackError { .. } | ModalState::UnpackProgress { .. } => {}
            ModalState::DeletePackagesConfirm { game_idx, .. } => {
                if btn_idx == 0 {
                    if let Some(game) = self.games.get(game_idx).cloned() {
                        let removed = remove_redundant_packages(fs, &self.games_root, &game.redundant_packages);
                        self.rescan(fs, self.sample_fallback);
                        self.set_toast(format!("Deleted {removed} redundant package file(s)"));
                    }
                }
            }
            ModalState::DeleteGameConfirm { game_idx, .. } => {
                if btn_idx == 0 {
                    if let Some(game) = self.games.get(game_idx).cloned() {
                        self.delete_game(fs, &game);
                    }
                }
            }
            ModalState::ReplaceSaveConfirm { game_idx, title_id, from, .. } => {
                // Cancel stays in the file browser, so another folder can be picked.
                if btn_idx == 0 {
                    self.finish_save_import(fs, game_idx, title_id, &from, true);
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
                    HomeFocus::Cards => {
                        if self.selected > 0 {
                            self.select_game(self.selected - 1, false);
                        }
                    }
                },
                InputAction::Right => match self.home_focus {
                    HomeFocus::TopBar(_) => {}
                    HomeFocus::Cards => {
                        if self.selected + 1 < self.games.len() {
                            self.select_game(self.selected + 1, false);
                        }
                    }
                },
                InputAction::Up => match self.home_focus {
                    HomeFocus::Cards => self.home_focus = HomeFocus::TopBar(0),
                    HomeFocus::TopBar(_) => {}
                },
                InputAction::Down => match self.home_focus {
                    HomeFocus::TopBar(_) => self.home_focus = HomeFocus::Cards,
                    HomeFocus::Cards => {}
                },
                InputAction::PrevTab | InputAction::NextTab => {
                    self.toggle_home_mode(fs);
                }
                InputAction::QuickMenu => {
                    self.navigate_to(Screen::Apps);
                }
                InputAction::Options => {
                    if !self.games.is_empty() {
                        self.game_tab = GameTab::Overview;
                        self.game_row = 0;
                        self.refresh_selected_game_fps(fs);
                        self.navigate_to(Screen::GamePage);
                    }
                }
                InputAction::Menu => {
                    self.settings_row = 0;
                    self.navigate_to(Screen::Settings);
                }
                InputAction::Activate => match self.home_focus {
                    HomeFocus::TopBar(0) => {
                        self.toggle_home_mode(fs);
                    }
                    HomeFocus::TopBar(_) | HomeFocus::Cards => {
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
            Screen::Apps => {
                let visible = self.visible_app_indices();
                let pos = visible.iter().position(|&i| i == self.apps_selected).unwrap_or(0);
                match action {
                    InputAction::Left => {
                        if pos > 0 {
                            self.apps_scroll_y = None;
                            self.apps_selected = visible[pos - 1];
                        }
                    }
                    InputAction::Right => {
                        if pos + 1 < visible.len() {
                            self.apps_scroll_y = None;
                            self.apps_selected = visible[pos + 1];
                        }
                    }
                    InputAction::Up => {
                        let cols = self.apps_cols.max(1);
                        if pos >= cols {
                            self.apps_scroll_y = None;
                            self.apps_selected = visible[pos - cols];
                        }
                    }
                    InputAction::Down => {
                        let cols = self.apps_cols.max(1);
                        if !visible.is_empty() {
                            self.apps_scroll_y = None;
                            let next = (pos + cols).min(visible.len() - 1);
                            self.apps_selected = visible[next];
                        }
                    }
                    InputAction::PrevTab | InputAction::NextTab => {
                        if self.mode_toggle_cooldown <= 0.0 {
                            self.apps_scroll_y = None;
                            self.apps_filter = self.apps_filter.toggle();
                            self.mode_toggle_cooldown = 0.20;
                            let new_vis = self.visible_app_indices();
                            if !new_vis.contains(&self.apps_selected) {
                                if let Some(&first) = new_vis.first() {
                                    self.apps_selected = first;
                                }
                            }
                        }
                    }
                    InputAction::Activate | InputAction::Play => {
                        self.queue_tool_launch(self.apps_selected);
                    }
                    InputAction::Back | InputAction::QuickMenu => self.navigate_to(Screen::Home),
                    InputAction::Menu => {
                        self.settings_row = 0;
                        self.navigate_to(Screen::Settings);
                    }
                    _ => {}
                }
            }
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
                    let game = self.games.get(self.selected);
                    let max_row = match self.game_tab {
                        GameTab::Overview => game.map(|g| overview_rows(g).len().saturating_sub(1)).unwrap_or(0),
                        GameTab::Mods => game.and_then(|g| g.mods.as_ref()).map(|m| m.items.len()).unwrap_or(0),
                        GameTab::Launch => game.map(|g| launch_rows(g).len().saturating_sub(1)).unwrap_or(0),
                    };
                    self.game_row = (self.game_row + 1).min(max_row);
                }
                InputAction::Play => self.trigger_primary(fs, sys),
                InputAction::Activate => self.activate_game_page_row(fs, sys),
                InputAction::Back => self.navigate_to(Screen::Home),
                InputAction::Menu => {
                    self.settings_row = 0;
                    self.navigate_to(Screen::Settings);
                }
                _ => {}
            },
            Screen::Settings => match action {
                InputAction::Up => {
                    self.settings_row = self.settings_row.saturating_sub(1);
                }
                InputAction::Down => {
                    self.settings_row = (self.settings_row + 1).min(SETTINGS_FILES_ROW);
                }
                InputAction::Left | InputAction::Right if self.settings_row == 0 => {
                    self.toggle_home_mode(fs);
                }
                InputAction::Left | InputAction::Right if self.settings_row == 1 => {
                    self.toggle_sort_order(fs);
                }
                InputAction::Left | InputAction::Right if self.settings_row == 3 => {
                    self.show_fps = !self.show_fps;
                    self.persist_settings(fs);
                }
                InputAction::Left | InputAction::Right if self.settings_row == 4 => {
                    self.show_log = !self.show_log;
                    self.persist_settings(fs);
                }
                InputAction::Left | InputAction::Right if self.settings_row == 5 => {
                    self.toggle_default_launcher(fs);
                }
                InputAction::Left | InputAction::Right if self.settings_row == 6 => {
                    self.toggle_usb_mtp(fs, sys);
                }
                InputAction::Activate => self.activate_settings_row(fs, sys),
                InputAction::Back | InputAction::Menu => self.navigate_to(Screen::Home),
                _ => {}
            },
            Screen::Files => match self.files.handle_action(action, fs) {
                FilesOutcome::Stay => {}
                FilesOutcome::Leave if self.files.is_picking() => self.navigate_to(Screen::GamePage),
                FilesOutcome::Leave => self.navigate_to(Screen::Settings),
                FilesOutcome::Toast(msg) => self.set_toast(msg),
                FilesOutcome::Picked(dir) => self.pick_save_folder(fs, &dir),
            },
        }
    }

    fn open_files(&mut self, fs: &dyn PlatformFs) {
        self.files.open(fs, protected_paths());
        self.navigate_to(Screen::Files);
    }

    /// Opens the file browser to pick a save for the selected game, at its nx2-flow folder when there is one.
    fn open_save_picker(&mut self, fs: &dyn PlatformFs) {
        let Some(game) = self.games.get(self.selected) else {
            return;
        };
        let tid = save_import::save_title_id(fs, &game.path, game.title_id);
        if tid == 0 {
            self.set_toast("This game has no title id, so Kanso has no save folder for it");
            return;
        }
        let title = game.title.clone();
        self.files.open_pick(fs, &format!("/nx2-flow/{tid:016x}"), &title);
        self.navigate_to(Screen::Files);
    }

    /// The user picked `dir` in the file browser as the selected game's save.
    fn pick_save_folder(&mut self, fs: &dyn PlatformFs, dir: &str) {
        let game_idx = self.selected;
        let Some(game) = self.games.get(game_idx) else {
            return;
        };
        let title_id = save_import::save_title_id(fs, &game.path, game.title_id);
        let from = match save_import::resolve_picked_save(fs, dir) {
            Ok(from) => from,
            Err(msg) => {
                self.files.set_status(msg.clone(), true);
                self.set_toast(msg);
                return;
            }
        };
        if save_import::kanso_has_save(fs, title_id) {
            self.modal = Some(ModalState::ReplaceSaveConfirm { game_idx, title_id, from, focused: 1 });
        } else {
            self.finish_save_import(fs, game_idx, title_id, &from, false);
        }
    }

    fn finish_save_import(&mut self, fs: &dyn PlatformFs, game_idx: usize, title_id: u64, from: &str, replace: bool) {
        match save_import::import_save_from(fs, title_id, from, replace) {
            Ok(done) => {
                let mut msg = format!(
                    "Imported save ({} file(s)) from {}",
                    done.files,
                    crate::file_browser::display_path(&done.from)
                );
                if let Some(bak) = &done.backup {
                    msg.push_str(&format!(" · old save kept in {}", crate::file_browser::display_path(bak)));
                }
                self.set_toast(msg);
                self.selected = game_idx;
                self.navigate_to(Screen::GamePage);
            }
            Err(msg) => {
                self.files.set_status(msg.clone(), true);
                self.set_toast(msg);
            }
        }
    }

    fn handle_files_tap(&mut self, tx: f32, ty: f32, hits: crate::views::files::FilesHits, fs: &dyn PlatformFs) {
        if let Some(mh) = hits.dialog {
            for (idx, r) in mh.buttons.iter().enumerate() {
                if r.contains(tx, ty) {
                    self.files.activate_dialog_button(idx);
                    return;
                }
            }
            // A tap outside the confirm dialog cancels it. The progress dialog stays.
            if !mh.card.contains(tx, ty) && matches!(self.files.dialog, Some(FilesDialog::Confirm { .. })) {
                self.files.dialog = None;
            }
            return;
        }
        for (idx, r) in hits.rows {
            if r.contains(tx, ty) {
                self.files.tap_row(idx, fs);
                return;
            }
        }
    }

    fn visible_app_indices(&self) -> Vec<usize> {
        self.tools
            .iter()
            .enumerate()
            .filter(|(_, e)| match self.apps_filter {
                AppsFilter::All => true,
                AppsFilter::Emulators => is_emulator_tool(e),
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn home_drag_stride(&self, vw: f32, vh: f32) -> f32 {
        match self.home_mode {
            HomeMode::CoverFlow => {
                let compact = vh < 960.0;
                let raw_w = (vw * 0.44).clamp(460.0, 820.0);
                let cover_h = (raw_w * 9.0 / 16.0).min(if compact { vh * 0.39 } else { vh * 0.44 });
                let cover_w = cover_h * 16.0 / 9.0;
                (cover_w * 0.64).max(160.0)
            }
            HomeMode::ConsoleHome => 444.0,
        }
    }

    #[allow(clippy::type_complexity)]
    fn process_touch_input(
        &mut self,
        dt: f32,
        vw: f32,
        vh: f32,
        input: &FrameInput,
    ) -> (Option<(f32, f32)>, Option<(f32, f32, f32, f32, f32, f32)>) {
        let touch_virt =
            input.touch.map(|(rx, ry)| (rx * (vw / input.width.max(1.0)), ry * (vh / input.height.max(1.0))));

        match (self.touch_gesture.active, touch_virt) {
            (false, Some((x, y))) => {
                let start_pos = match self.home_mode {
                    HomeMode::CoverFlow => self.cover_flow_pos.value,
                    HomeMode::ConsoleHome => self.row_offset.current,
                };
                self.touch_gesture = TouchGesture {
                    active: true,
                    start_x: x,
                    start_y: y,
                    last_x: x,
                    last_y: y,
                    max_dist: 0.0,
                    vel_x: 0.0,
                    vel_y: 0.0,
                    dragging: false,
                    drag_start_pos: start_pos,
                    drag_start_scroll: self.apps_scroll_y.unwrap_or(self.apps_last_scroll),
                };
                (None, None)
            }
            (true, Some((x, y))) => {
                let step_dx = x - self.touch_gesture.last_x;
                let step_dy = y - self.touch_gesture.last_y;
                self.touch_gesture.last_x = x;
                self.touch_gesture.last_y = y;

                let dx = x - self.touch_gesture.start_x;
                let dy = y - self.touch_gesture.start_y;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq > self.touch_gesture.max_dist {
                    self.touch_gesture.max_dist = dist_sq;
                }
                if dt > 0.0005 {
                    self.touch_gesture.vel_x = self.touch_gesture.vel_x * 0.45 + (step_dx / dt) * 0.55;
                    self.touch_gesture.vel_y = self.touch_gesture.vel_y * 0.45 + (step_dy / dt) * 0.55;
                }
                if self.touch_gesture.max_dist > 18.0 * 18.0 {
                    self.touch_gesture.dragging = true;
                }

                if self.touch_gesture.dragging && self.modal.is_none() {
                    if self.screen == Screen::Home && !self.games.is_empty() && dx.abs() > dy.abs() * 0.8 {
                        let stride = self.home_drag_stride(vw, vh);
                        let raw_pos = (self.touch_gesture.drag_start_pos - dx / stride)
                            .clamp(-0.35, (self.games.len() - 1) as f32 + 0.35);
                        match self.home_mode {
                            HomeMode::CoverFlow => self.cover_flow_pos.set_immediate(raw_pos),
                            HomeMode::ConsoleHome => self.row_offset.set_immediate(raw_pos),
                        }
                        let snapped = ((raw_pos.max(0.0) + 0.5) as usize).min(self.games.len() - 1);
                        if snapped != self.selected {
                            self.prev_selected = self.selected;
                            self.selected = snapped;
                            self.art_fade.set_immediate(0.0);
                            self.art_fade.set_target(1.0, console::MOTION_ARTWORK);
                        }
                    } else if self.screen == Screen::Apps && dy.abs() >= dx.abs() * 0.8 {
                        let next_scroll = (self.touch_gesture.drag_start_scroll - dy).clamp(0.0, self.apps_max_scroll);
                        self.apps_scroll_y = Some(next_scroll);
                    }
                }
                (None, None)
            }
            (true, None) => {
                let g = self.touch_gesture;
                self.touch_gesture.active = false;
                self.touch_gesture.dragging = false;
                if g.dragging {
                    let dx = g.last_x - g.start_x;
                    let dy = g.last_y - g.start_y;
                    (None, Some((g.start_x, g.start_y, dx, dy, g.vel_x, g.vel_y)))
                } else {
                    (Some((g.last_x, g.last_y)), None)
                }
            }
            (false, None) => (None, None),
        }
    }

    fn handle_swipe_release(&mut self, vw: f32, vh: f32, start_x: f32, dx: f32, dy: f32, vx: f32) {
        if self.modal.is_some() || (self.screen == Screen::Files && self.files.is_busy()) {
            return;
        }
        if !matches!(self.screen, Screen::Home) && start_x < 80.0 && dx > 120.0 && dx.abs() > dy.abs() * 1.4 {
            self.navigate_to(Screen::Home);
            return;
        }
        match self.screen {
            Screen::Home => {
                if self.games.is_empty() {
                    return;
                }
                let stride = self.home_drag_stride(vw, vh);
                let cur_pos = match self.home_mode {
                    HomeMode::CoverFlow => self.cover_flow_pos.value,
                    HomeMode::ConsoleHome => self.row_offset.current,
                };
                let max_idx = (self.games.len() - 1) as isize;
                let round_pos = |v: f32| -> isize {
                    if v >= 0.0 {
                        (v + 0.5) as isize
                    } else {
                        (v - 0.5) as isize
                    }
                };
                let projected = round_pos(cur_pos - (vx * 0.14) / stride).clamp(0, max_idx);
                let start_idx = round_pos(self.touch_gesture.drag_start_pos).clamp(0, max_idx);
                let clamped = projected.clamp(start_idx - 3, start_idx + 3).clamp(0, max_idx) as usize;
                self.select_game(clamped, false);
            }
            Screen::GamePage => {
                if dx.abs() > 80.0 && dx.abs() > dy.abs() * 1.4 {
                    if dx < 0.0 {
                        self.game_tab = self.game_tab.next();
                    } else {
                        self.game_tab = self.game_tab.prev();
                    }
                    self.game_row = 0;
                }
            }
            Screen::Apps => {
                if dx.abs() > 90.0 && dx.abs() > dy.abs() * 1.5 {
                    self.apps_scroll_y = None;
                    self.apps_filter = self.apps_filter.toggle();
                    let vis = self.visible_app_indices();
                    if !vis.contains(&self.apps_selected) {
                        if let Some(&first) = vis.first() {
                            self.apps_selected = first;
                        }
                    }
                }
            }
            Screen::Settings | Screen::Files => {}
        }
    }

    fn toggle_default_launcher(&mut self, fs: &dyn PlatformFs) {
        self.default_prompted = true;
        self.persist_settings(fs);
        let res = if self.kanso_is_default { restore_hbmenu_default(fs) } else { set_kanso_as_default(fs) };
        match res {
            Ok(msg) => {
                self.rescan(fs, self.sample_fallback);
                self.set_toast(msg);
            }
            Err(err) => self.set_toast(err),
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
        apps_hits: Option<crate::views::apps::AppsHits>,
        game_hits: Option<crate::views::game_page::GamePageHits>,
        settings_hits: Option<crate::views::settings::SettingsHits>,
        fs: &dyn PlatformFs,
        sys: &dyn PlatformSys,
    ) {
        if let Some(mh) = modal_hits {
            if let Some(chk) = mh.checkbox {
                if chk.contains(tx, ty) {
                    let new_val = !self.delete_after_unpack;
                    self.delete_after_unpack = new_val;
                    self.persist_settings(fs);
                    if let Some(ModalState::UnpackPrompt { delete_source, focus_checkbox, .. }) = &mut self.modal {
                        *delete_source = new_val;
                        *focus_checkbox = true;
                    }
                    return;
                }
            }
            for (idx, r) in mh.buttons.iter().enumerate() {
                if r.contains(tx, ty) {
                    self.activate_modal_button(idx, fs, sys);
                    return;
                }
            }
            if !mh.card.contains(tx, ty) {
                if matches!(self.modal, Some(ModalState::DefaultLauncherPrompt { .. })) {
                    self.default_prompted = true;
                    self.persist_settings(fs);
                }
                self.modal = None;
            }
            return;
        }
        if let Some(h) = home_hits {
            if h.top_bar.toggle_mode.contains(tx, ty) {
                self.toggle_home_mode(fs);
                return;
            }
            if h.apps_pill.is_some_and(|r| r.contains(tx, ty)) {
                self.navigate_to(Screen::Apps);
                return;
            }
            if h.settings_pill.is_some_and(|r| r.contains(tx, ty)) {
                self.settings_row = 0;
                self.navigate_to(Screen::Settings);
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
                self.toggle_home_mode(fs);
                return;
            }
            if h.apps_pill.is_some_and(|r| r.contains(tx, ty)) {
                self.navigate_to(Screen::Apps);
                return;
            }
            if h.settings_pill.is_some_and(|r| r.contains(tx, ty)) {
                self.settings_row = 0;
                self.navigate_to(Screen::Settings);
                return;
            }
            if h.play_pill.contains(tx, ty) {
                self.trigger_primary(fs, sys);
                return;
            }
            if h.details_pill.contains(tx, ty) {
                self.game_tab = GameTab::Overview;
                self.game_row = 0;
                self.refresh_selected_game_fps(fs);
                self.navigate_to(Screen::GamePage);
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
        } else if let Some(h) = apps_hits {
            for (i, r) in h.filter_pills.iter().enumerate() {
                if r.contains(tx, ty) {
                    self.apps_filter = if i == 0 { AppsFilter::All } else { AppsFilter::Emulators };
                    let vis = self.visible_app_indices();
                    if !vis.contains(&self.apps_selected) {
                        if let Some(&first) = vis.first() {
                            self.apps_selected = first;
                        }
                    }
                    return;
                }
            }
            if h.settings_pill.is_some_and(|r| r.contains(tx, ty)) {
                self.settings_row = 0;
                self.navigate_to(Screen::Settings);
                return;
            }
            for (tool_idx, rect) in h.tiles {
                if rect.contains(tx, ty) {
                    if tool_idx == self.apps_selected {
                        self.queue_tool_launch(tool_idx);
                    } else {
                        self.apps_selected = tool_idx;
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
            for (row_idx, r) in h.rows {
                if r.contains(tx, ty) {
                    self.game_row = row_idx;
                    self.activate_game_page_row(fs, sys);
                    return;
                }
            }
        } else if let Some(h) = settings_hits {
            for (idx, r) in h.rows.iter().enumerate() {
                if r.contains(tx, ty) {
                    self.settings_row = idx;
                    self.activate_settings_row(fs, sys);
                    return;
                }
            }
        }
    }

    fn queue_tool_launch(&mut self, tool_idx: usize) {
        let Some(tool) = self.tools.get(tool_idx) else {
            return;
        };
        self.pending_launch = Some(PendingLaunch {
            kind: PendingLaunchKind::Tool(tool_idx),
            title: tool.title.clone(),
            subtitle: String::from("Starting app…"),
            console_mark: String::new(),
            texture: self.tool_textures.get(tool_idx).copied(),
            is_square: true,
            frames_left: 1,
            elapsed: 0.0,
            hold: 0.0,
            fade_out: false,
        });
    }

    fn trigger_primary(&mut self, fs: &dyn PlatformFs, _sys: &dyn PlatformSys) {
        let Some(game) = self.games.get(self.selected).cloned() else {
            return;
        };
        if game.status == GameStatus::NeedsExtract {
            self.modal = Some(ModalState::UnpackPrompt {
                game_idx: self.selected,
                delete_source: self.delete_after_unpack,
                focus_checkbox: false,
                focused_btn: 0,
            });
            return;
        }
        let subtitle = if game.format == GameFormat::Rom {
            if let Some((_, emu_name)) = find_emulator_for_rom(fs, game.kind, self.rom_emulator) {
                format!("Launching with {emu_name}…")
            } else {
                String::from("Launching…")
            }
        } else {
            String::from("Launching…")
        };
        // The loader shows its own screen while it loads a Switch title. Every other game is on the display
        // at once, so the launch screen stays long enough for the console logo to be seen.
        let loader_title = game.format != GameFormat::Rom
            && matches!(game.kind, GameKind::Switch1 | GameKind::Switch2 | GameKind::EnhancedEdition);
        self.pending_launch = Some(PendingLaunch {
            kind: PendingLaunchKind::Game(self.selected),
            console_mark: game.kind.mark(),
            title: game.title,
            subtitle,
            texture: self.textures.get(self.selected).copied(),
            is_square: false,
            frames_left: 1,
            elapsed: 0.0,
            hold: if loader_title { launch::HOLD_TITLE } else { launch::HOLD },
            fade_out: !loader_title,
        });
    }

    fn selected_title_id_hex(&self) -> Option<String> {
        self.games.get(self.selected).filter(|g| g.title_id != 0).map(|g| g.title_id_hex())
    }

    fn refresh_selected_game_fps(&mut self, fs: &dyn PlatformFs) {
        let tid = self.selected_title_id_hex();
        let caps = tid.as_deref().map(|t| load_game_fps_caps(fs, t)).unwrap_or_default();
        self.game_fps_caps = caps;
        self.game_fps_mode =
            tid.as_deref().map(|t| caps.clamp_mode(load_game_fps_mode(fs, t))).unwrap_or(GameFpsMode::Fps60);
        self.game_display_mode =
            tid.as_deref().map(|t| load_game_display_mode(fs, t)).unwrap_or(GameDisplayMode::Docked);
        self.game_graphics_preset =
            tid.as_deref().map(|t| load_game_graphics_preset(fs, t)).unwrap_or(GameGraphicsPreset::Auto);
        self.game_upscaler = tid.as_deref().map(|t| load_game_upscaler(fs, t)).unwrap_or(GameUpscaler::Auto);
        self.switch2_launch_mode =
            tid.as_deref().map(|t| load_switch2_launch_mode(fs, t)).unwrap_or(Switch2LaunchMode::Direct);
        self.game_language = tid.as_deref().map(|t| load_game_language(fs, t)).unwrap_or(GameLanguage::Auto);
    }

    fn activate_game_page_row(&mut self, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        let Some(game) = self.games.get(self.selected) else {
            return;
        };
        match self.game_tab {
            GameTab::Overview => match overview_rows(game).get(self.game_row).copied() {
                Some(OverviewRow::Play) => self.trigger_primary(fs, sys),
                Some(OverviewRow::Emulator) => self.toggle_rom_emulator(fs),
                Some(OverviewRow::Mods) => {
                    self.game_tab = GameTab::Mods;
                    self.game_row = 0;
                }
                Some(OverviewRow::DeleteGame) => {
                    self.modal = Some(ModalState::DeleteGameConfirm { game_idx: self.selected, focused: 1 });
                }
                None => {}
            },
            // The Mods tab lists what is installed; the loader takes every mod it finds.
            GameTab::Mods => {}
            GameTab::Launch => {
                let Some(row) = launch_rows(game).get(self.game_row).copied() else {
                    return;
                };
                self.activate_launch_row(fs, row);
            }
        }
    }

    fn toggle_rom_emulator(&mut self, fs: &dyn PlatformFs) {
        self.rom_emulator = self.rom_emulator.toggle();
        self.persist_settings(fs);
        self.set_toast(format!("ROMs start with: {}", self.rom_emulator.label()));
    }

    fn activate_launch_row(&mut self, fs: &dyn PlatformFs, row: LaunchRow) {
        match row {
            LaunchRow::Emulator => self.toggle_rom_emulator(fs),
            LaunchRow::Switch2LaunchMode => {
                let next = self.switch2_launch_mode.toggle();
                self.switch2_launch_mode = next;
                if let Some(tid) = self.selected_title_id_hex() {
                    save_switch2_launch_mode(fs, &tid, next);
                }
                self.set_toast(format!("Launch mode: {}", next.label()));
            }
            LaunchRow::FrameRate => {
                let next = self.game_fps_caps.next_mode(self.game_fps_mode);
                if next == self.game_fps_mode {
                    let msg = if self.game_fps_caps.hw_120 == Some(false) {
                        "Locked to 60 FPS (60 Hz display/NVK)"
                    } else {
                        "Locked to 60 FPS (verified game cap)"
                    };
                    self.set_toast(msg);
                } else {
                    self.game_fps_mode = next;
                    if let Some(tid) = self.selected_title_id_hex() {
                        save_game_fps_mode(fs, &tid, next);
                    }
                    self.set_toast(format!("Frame rate target: {}", self.game_fps_caps.label_for(next)));
                }
            }
            LaunchRow::Graphics => {
                let next = self.game_graphics_preset.next();
                self.game_graphics_preset = next;
                if let Some(tid) = self.selected_title_id_hex() {
                    save_game_graphics_preset(fs, &tid, next);
                }
                self.set_toast(format!("Graphics: {}", next.label()));
            }
            LaunchRow::Upscaler => {
                if self.game_graphics_preset.bypasses_upscaler() {
                    self.set_toast("Upscaler bypassed in Quality (2× Native)");
                } else {
                    let next = self.game_upscaler.next();
                    self.game_upscaler = next;
                    if let Some(tid) = self.selected_title_id_hex() {
                        save_game_upscaler(fs, &tid, next);
                    }
                    self.set_toast(format!("Upscaler: {}", next.label()));
                }
            }
            LaunchRow::Display => {
                let next = self.game_display_mode.toggle();
                self.game_display_mode = next;
                if let Some(tid) = self.selected_title_id_hex() {
                    save_game_display_mode(fs, &tid, next);
                }
                self.set_toast(format!("Display profile: {}", next.label()));
            }
            LaunchRow::Language => {
                let next = self.game_language.next();
                self.game_language = next;
                if let Some(tid) = self.selected_title_id_hex() {
                    save_game_language(fs, &tid, next);
                }
                self.set_toast(format!("Language: {}", next.label()));
            }
            LaunchRow::ImportSave => self.open_save_picker(fs),
            LaunchRow::DeletePackages => {
                self.modal = Some(ModalState::DeletePackagesConfirm { game_idx: self.selected, focused: 1 });
            }
        }
    }

    /// Deletes a game folder and its shader files, scans the library again and goes back to it.
    fn delete_game(&mut self, fs: &dyn PlatformFs, game: &GameEntry) {
        let result = crate::game_delete::delete_game(fs, game);
        self.rescan(fs, self.sample_fallback);
        self.navigate_to(Screen::Home);
        match result {
            Ok(deleted) => {
                self.set_toast(format!("Deleted {} and {} shader file(s)", game.title, deleted.shader_files.len()))
            }
            Err(err) => self.set_toast(err),
        }
    }

    fn toggle_usb_mtp(&mut self, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        self.usb_mtp_enabled = !self.usb_mtp_enabled;
        sys.set_usb_mtp_enabled(self.usb_mtp_enabled);
        self.persist_settings(fs);
        if self.usb_mtp_enabled {
            self.set_toast("USB File Transfer enabled");
        } else {
            self.usb_status = UsbMtpStatus::default();
            self.set_toast("USB File Transfer disabled");
        }
    }

    fn activate_settings_row(&mut self, fs: &dyn PlatformFs, sys: &dyn PlatformSys) {
        match self.settings_row {
            0 => self.toggle_home_mode(fs),
            1 => self.toggle_sort_order(fs),
            2 => {
                self.games_root =
                    if self.games_root == "/games" { String::from("/kanso/games") } else { String::from("/games") };
            }
            3 => {
                self.show_fps = !self.show_fps;
                self.persist_settings(fs);
            }
            4 => {
                self.show_log = !self.show_log;
                self.persist_settings(fs);
            }
            5 => self.toggle_default_launcher(fs),
            6 => self.toggle_usb_mtp(fs, sys),
            7 => self.rescan(fs, self.sample_fallback),
            SETTINGS_FILES_ROW => self.open_files(fs),
            _ => {}
        }
    }
}

/// Settings row that opens the SD card file browser. It is the last row.
const SETTINGS_FILES_ROW: usize = 8;

fn history_rank(game: &GameEntry, history: &[String]) -> Option<usize> {
    let key = game_history_key(game);
    history.iter().position(|k| k.eq_ignore_ascii_case(&key))
}

fn compare_games_by_order(
    a: &GameEntry,
    b: &GameEntry,
    order: GameSortOrder,
    history: &[String],
) -> core::cmp::Ordering {
    if order == GameSortOrder::RecentlyPlayed {
        match (history_rank(a, history), history_rank(b, history)) {
            (Some(ra), Some(rb)) => {
                let ord = ra.cmp(&rb);
                if ord != core::cmp::Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), None) => return core::cmp::Ordering::Less,
            (None, Some(_)) => return core::cmp::Ordering::Greater,
            (None, None) => {}
        }
    }
    a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()).then_with(|| a.title_id.cmp(&b.title_id))
}

fn sorted_game_indices(games: &[GameEntry], order: GameSortOrder, history: &[String]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..games.len()).collect();
    idx.sort_by(|&ia, &ib| compare_games_by_order(&games[ia], &games[ib], order, history));
    idx
}

fn sort_games_vec(games: &mut [GameEntry], order: GameSortOrder, history: &[String]) {
    games.sort_by(|a, b| compare_games_by_order(a, b, order, history));
}

/// The folder an unpack writes the game to.
///
/// - A package in its own folder (`/games/switch2/Pokopia [NUP]/p.nup`, the way games are copied to the card):
///   next to that folder, named after it, as `<name> [Unpacked]` (`/games/switch2/Pokopia [Unpacked]`). Bracket
///   tags at the end of the folder name (`[NUP]`, `[NSP]`, a title id) are left out.
/// - A package straight in a games folder: `<games root>/switch1|switch2/<title>`.
///
/// The name has only ASCII letters: after an unpack to "Pokémon Pokopia" neither the game list nor the USB view
/// showed a game folder (2026-12-09); the "é" is the likely cause, not proved. Accented letters lose the accent,
/// other letters become `_`.
pub fn unpack_target_dir(games_root: &str, game: &GameEntry) -> String {
    let root = games_root.trim_end_matches('/');
    let sub =
        if game.kind == GameKind::Switch2 || game.kind == GameKind::EnhancedEdition { "switch2" } else { "switch1" };
    let parent_dir = game.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let games_dirs = [
        String::from(root),
        format!("{root}/switch1"),
        format!("{root}/switch2"),
        format!("{root}/homebrew"),
        String::from("/kanso/games"),
    ];
    if !games_dirs.iter().any(|d| d == parent_dir) {
        if let Some((grand, folder)) = parent_dir.rsplit_once('/') {
            let name = ascii_folder_name(strip_bracket_tags(folder));
            if !grand.is_empty() && !name.is_empty() {
                return format!("{grand}/{name} [Unpacked]");
            }
        }
    }
    let name = ascii_folder_name(&game.title);
    let name = if name.is_empty() { String::from("Game") } else { name };
    format!("{root}/{sub}/{name}")
}

/// `name` without the bracket tags at its end: "Pokopia [NUP]" and "Hades [0100535012974000]" give "Pokopia" and
/// "Hades".
fn strip_bracket_tags(name: &str) -> &str {
    let mut s = name.trim_end();
    while s.ends_with(']') {
        match s.rfind('[') {
            Some(open) if open > 0 => s = s[..open].trim_end(),
            _ => break,
        }
    }
    s
}

/// A folder name from `name` with only printable ASCII: accented Latin letters lose the accent, characters that
/// FAT forbids become a space, other characters `_`; spaces at both ends are removed.
fn ascii_folder_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push(' '),
            ' '..='~' => out.push(c),
            '™' | '®' | '©' => {}
            _ => match ascii_letter(c) {
                Some(s) => out.push_str(s),
                None => out.push('_'),
            },
        }
    }
    String::from(out.trim().trim_end_matches('.'))
}

/// The ASCII letter(s) of an accented Latin letter.
fn ascii_letter(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => "a",
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => "A",
        'æ' => "ae",
        'Æ' => "AE",
        'ç' => "c",
        'Ç' => "C",
        'è' | 'é' | 'ê' | 'ë' => "e",
        'È' | 'É' | 'Ê' | 'Ë' => "E",
        'ì' | 'í' | 'î' | 'ï' => "i",
        'Ì' | 'Í' | 'Î' | 'Ï' => "I",
        'ñ' => "n",
        'Ñ' => "N",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => "o",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => "O",
        'ù' | 'ú' | 'û' | 'ü' => "u",
        'Ù' | 'Ú' | 'Û' | 'Ü' => "U",
        'ý' | 'ÿ' => "y",
        'Ý' => "Y",
        'ß' => "ss",
        _ => return None,
    })
}

pub fn virtual_canvas(width: f32, height: f32, is_handheld: bool) -> (f32, f32) {
    let aspect = (width / height.max(1.0)).clamp(1.2, 2.4);
    let base_h = if is_handheld { 864.0 } else { 1080.0 };
    (base_h * aspect, base_h)
}

/// The `title_id=` of the `info.txt` in the unpacked game folder `dir`, when there is one.
fn unpacked_title_id(fs: &dyn PlatformFs, dir: &str) -> Option<u64> {
    let bytes = fs.read_file(&format!("{}/info.txt", dir.trim_end_matches('/')))?;
    let text = core::str::from_utf8(&bytes).ok()?;
    text.lines()
        .find_map(|l| l.trim().strip_prefix("title_id="))
        .and_then(|v| u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).ok())
        .filter(|&t| t != 0)
}

/// The index of the unpacked game in `games`: the entry at `dir`, else an unpacked entry (not a package that
/// still needs unpacking) with title id `tid`. `None` when the list does not show it.
fn find_unpacked_game(games: &[GameEntry], dir: &str, tid: u64) -> Option<usize> {
    let dir = dir.trim_end_matches('/');
    games.iter().position(|g| g.path.trim_end_matches('/') == dir).or_else(|| {
        if tid == 0 {
            return None;
        }
        games.iter().position(|g| g.title_id == tid && g.status != GameStatus::NeedsExtract)
    })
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

pub fn remove_redundant_packages(fs: &dyn PlatformFs, games_root: &str, paths: &[String]) -> usize {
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

/// Advice when Kanso was started from a title that gives large games too little: a Switch 1 title gives about
/// 6.7 GiB and, for Super Smash Bros. Ultimate's donor of run ssbu46, 2 MiB of page tables, too little for it; a
/// Switch 2 title gives about 9 GiB (and 24 MiB of page tables for the one of run ssbu39). The loader stops a game
/// that does not fit with its own message; this only says which title to start Kanso from. One line: the toast
/// does not wrap.
pub(crate) fn host_title_advice(program_id: u64) -> Option<&'static str> {
    (program_id >> 56 == 0x01).then_some("Big games need more memory: start Kanso from a Switch 2 game.")
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_switch_1_host_title_gets_the_advice_to_use_a_switch_2_title() {
        assert!(host_title_advice(0x0100_c360_1518_c000).is_some_and(|a| a.contains("Switch 2")));
        assert_eq!(host_title_advice(0x0400_4860_24de_c000), None);
        assert_eq!(host_title_advice(0), None, "no title known (the preview)");
    }

    use super::*;
    use crate::platform::{DirEntry, PlatformFs, PlatformSys};

    struct DummyFs {
        has_nup_loader: bool,
    }

    impl PlatformFs for DummyFs {
        fn exists(&self, path: &str) -> bool {
            self.has_nup_loader && path == "/switch/nx2-flow/nx2-game.nro"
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
        launched_app: core::cell::RefCell<Option<u64>>,
        launched_homebrew: core::cell::RefCell<Option<String>>,
    }
    impl DummySys {
        fn new() -> Self {
            Self {
                poll_state: core::cell::Cell::new(0),
                launched_app: core::cell::RefCell::new(None),
                launched_homebrew: core::cell::RefCell::new(None),
            }
        }
    }
    impl PlatformSys for DummySys {
        fn log(&self, _msg: &str) {}
        fn launch_application(&self, title_id: u64) -> Result<(), String> {
            *self.launched_app.borrow_mut() = Some(title_id);
            Ok(())
        }
        fn launch_homebrew(&self, path: &str, _argv: &str) -> Result<(), String> {
            *self.launched_homebrew.borrow_mut() = Some(String::from(path));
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
    fn cover_flow_options_opens_game_details_and_down_keeps_cards_focus() {
        let fs = DummyFs { has_nup_loader: true };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        app.home_mode = HomeMode::CoverFlow;

        let mut input = FrameInput::default();
        input.events = alloc::vec![InputAction::Down, InputAction::Options];
        app.update(&input, &fs, &sys);

        assert_eq!(app.home_focus, HomeFocus::Cards);
        assert_eq!(app.screen, Screen::GamePage);
    }

    #[test]
    fn activating_needs_extract_game_runs_unpack_prompt_to_complete_and_error() {
        let fs = DummyFs { has_nup_loader: true };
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
        assert!(matches!(app.modal, Some(ModalState::UnpackProgress { bytes_done: 50, bytes_total: 100, .. })));

        // Done, but this file system has no game folder: an error, never another game's "Play Now".
        // (The way to UnpackComplete is in successful_unpack_cleans_up_source_files_only_on_success.)
        sys.poll_state.set(2);
        input.events.clear();
        app.update(&input, &fs, &sys);
        assert!(matches!(app.modal, Some(ModalState::UnpackError { .. })));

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
                        String::from("/games"),
                        String::from("/games/switch1"),
                        String::from("/games/switch1/TestPkg"),
                        // The game folder the unpack made (DummySys reports this out_dir).
                        String::from("/games/switch1/Octopath Traveler"),
                        String::from("/games/switch1/Octopath Traveler/exefs"),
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
                            entries.push(DirEntry { name: String::from(rest), is_dir: false, size: 1024 });
                        }
                    }
                }
                for d in self.dirs.borrow().iter() {
                    if let Some(rest) = d.strip_prefix(&prefix) {
                        if !rest.is_empty() && !rest.contains('/') {
                            entries.push(DirEntry { name: String::from(rest), is_dir: true, size: 0 });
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
        assert!(matches!(app_ok.modal, Some(ModalState::UnpackComplete { deleted_count: 2, .. })));
        assert_eq!(fs_ok.removed_files.borrow().len(), 2);
        assert_eq!(fs_ok.removed_dirs.borrow().as_slice(), &[String::from("/games/switch1/TestPkg")]);
        assert!(fs_ok.is_dir("/games/switch1"));
        // "Play Now" starts the unpacked game, not the first game of the list.
        let ModalState::UnpackComplete { game_idx, .. } = app_ok.modal.clone().expect("modal") else {
            panic!("no UnpackComplete");
        };
        assert_eq!(app_ok.games[game_idx].path, "/games/switch1/Octopath Traveler");

        // Case 3: Done, but the game list does not show the unpacked game. Before 2026-12-09 the source was
        // deleted and "Play Now" started the first game of the list (Pokopia started Mario Kart World).
        let fs_gone = CleanupFs::new();
        fs_gone.dirs.borrow_mut().retain(|d| !d.contains("Octopath"));
        let sys_gone = DummySys::new();
        let mut app_gone = KansoApp::new(&fs_gone, &sys_gone, true);
        app_gone.modal = Some(ModalState::UnpackProgress {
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
        sys_gone.poll_state.set(2);
        app_gone.update(&FrameInput::default(), &fs_gone, &sys_gone);
        assert!(matches!(app_gone.modal, Some(ModalState::UnpackError { .. })));
        assert!(fs_gone.removed_files.borrow().is_empty());
        assert_eq!(fs_gone.files.borrow().len(), 2);
    }

    #[test]
    fn unpack_goes_next_to_the_package_folder_with_an_ascii_name() {
        let mut g = preview_sample_library()[0].clone();
        g.kind = GameKind::Switch2;
        g.title = String::from("Pokémon Pokopia");

        // In its own folder: next to it, named after the folder (2026-12-09: no "Pokémon Pokopia" folder was seen).
        g.path = String::from("/games/switch2/Pok_mon Pokopia [NUP]/Pokopia [0400][Base].nup");
        assert_eq!(unpack_target_dir("/games", &g), "/games/switch2/Pok_mon Pokopia [Unpacked]");
        g.path = String::from("/games/switch2/Pokémon Pokopia [NUP]/p.nup");
        assert_eq!(unpack_target_dir("/games/", &g), "/games/switch2/Pokemon Pokopia [Unpacked]");
        g.kind = GameKind::Switch1;
        g.path = String::from("/games/switch1/Celeste/Celeste.nsp");
        assert_eq!(unpack_target_dir("/games", &g), "/games/switch1/Celeste [Unpacked]");
        g.path = String::from("/games/switch1/Hades [0100535012974000]/h.nsz");
        assert_eq!(unpack_target_dir("/games", &g), "/games/switch1/Hades [Unpacked]");

        // Straight in a games folder: games root, by title, ASCII only.
        g.kind = GameKind::Switch2;
        g.path = String::from("/games/switch2/p.nup");
        assert_eq!(unpack_target_dir("/games", &g), "/games/switch2/Pokemon Pokopia");
        g.path = String::from("/games/p.nup");
        g.title = String::from("ぽこ あ ポケモン: Test™");
        assert_eq!(unpack_target_dir("/games", &g), "/games/switch2/__ _ ____  Test");
        g.title = String::from("…");
        assert_eq!(unpack_target_dir("/games", &g), "/games/switch2/_");
        g.title = String::from("  ");
        assert_eq!(unpack_target_dir("/games", &g), "/games/switch2/Game");
    }

    #[test]
    fn find_unpacked_game_takes_the_folder_or_an_unpacked_entry_with_the_title_id() {
        let mut folder = preview_sample_library()[0].clone();
        folder.path = String::from("/games/switch2/Pokopia");
        folder.title_id = 0x0400_0000_1234_0000;
        folder.status = GameStatus::Ready;
        let mut package = folder.clone();
        package.path = String::from("/games/switch2/Pokopia [NUP]/p.nup");
        package.status = GameStatus::NeedsExtract;
        let mut other = folder.clone();
        other.path = String::from("/games/Mario Kart World");
        other.title_id = 0x0400_c3f0_0006_e000;

        let games = alloc::vec![other.clone(), package.clone(), folder.clone()];
        assert_eq!(find_unpacked_game(&games, "/games/switch2/Pokopia/", 0), Some(2));
        assert_eq!(find_unpacked_game(&games, "/games/switch2/Elsewhere", folder.title_id), Some(2));
        // Only the package has the title id: not found (Play Now would open the unpack prompt again).
        let games = alloc::vec![other, package];
        assert_eq!(find_unpacked_game(&games, "/games/switch2/Pokopia", 0x0400_0000_1234_0000), None);
        assert_eq!(find_unpacked_game(&games, "/games/switch2/Pokopia", 0), None);
    }

    #[test]
    fn simultaneous_and_rapid_l_r_presses_toggle_mode_cleanly_once() {
        let fs = DummyFs { has_nup_loader: false };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        assert_eq!(app.home_mode, HomeMode::ConsoleHome);

        // Both L and R pressed in the exact same frame -> toggle ONCE to CoverFlow
        let mut input = FrameInput::default();
        input.dt = 1.0 / 120.0;
        input.events = alloc::vec![InputAction::PrevTab, InputAction::NextTab];
        app.update(&input, &fs, &sys);
        assert_eq!(app.home_mode, HomeMode::CoverFlow);

        // Next frame (8ms later at 120 Hz): bounced shoulder release/second finger -> ignored by cooldown
        input.events = alloc::vec![InputAction::NextTab];
        app.update(&input, &fs, &sys);
        assert_eq!(app.home_mode, HomeMode::CoverFlow);

        // After 0.25s cooldown expires -> L/R toggles cleanly back to ConsoleHome
        for _ in 0..16 {
            input.events.clear();
            input.dt = 0.02;
            app.update(&input, &fs, &sys);
        }
        input.events = alloc::vec![InputAction::PrevTab];
        app.update(&input, &fs, &sys);
        assert_eq!(app.home_mode, HomeMode::ConsoleHome);
    }

    #[test]
    fn unpack_prompt_checkbox_toggles_delete_source_flag() {
        let fs = DummyFs { has_nup_loader: false };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        let nsz_idx = app.games.iter().position(|g| g.status == GameStatus::NeedsExtract).unwrap();
        app.select_game(nsz_idx, true);

        let mut input = FrameInput::default();
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert!(matches!(
            app.modal,
            Some(ModalState::UnpackPrompt { delete_source: true, focus_checkbox: false, focused_btn: 0, .. })
        ));

        // Up focuses checkbox, Activate unchecks it, Down moves back to Unpack button, Activate starts unpack
        input.events = alloc::vec![InputAction::Up, InputAction::Activate, InputAction::Down, InputAction::Activate,];
        app.update(&input, &fs, &sys);
        assert!(matches!(app.modal, Some(ModalState::UnpackProgress { delete_source: false, .. })));
    }

    #[test]
    fn touch_swipe_scrubs_cover_flow_without_triggering_tap_and_supports_edge_back() {
        let fs = DummyFs { has_nup_loader: false };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        app.home_mode = HomeMode::CoverFlow;
        assert_eq!(app.selected, 0);

        // Drag finger horizontally left by >450px across 3 frames -> advances selection without opening modal/toast
        let mut input = FrameInput::default();
        input.touch = Some((1200.0, 420.0));
        app.update(&input, &fs, &sys);
        input.touch = Some((700.0, 425.0));
        app.update(&input, &fs, &sys);
        input.touch = None;
        app.update(&input, &fs, &sys);
        assert!(app.selected >= 1);
        assert!(app.modal.is_none());

        // Short tap (<18px) on centered NeedsExtract card triggers primary unpack modal
        let needs_extract_idx = app
            .games
            .iter()
            .position(|g| g.status == GameStatus::NeedsExtract)
            .expect("sample library must include a NeedsExtract title");
        app.select_game(needs_extract_idx, true);
        input.touch = Some((960.0, 420.0));
        app.update(&input, &fs, &sys);
        input.touch = Some((965.0, 422.0));
        app.update(&input, &fs, &sys);
        input.touch = None;
        app.update(&input, &fs, &sys);
        assert!(matches!(app.modal, Some(ModalState::UnpackPrompt { .. })));

        // Close modal, open GamePage, swipe horizontally -> Next tab, then left-edge swipe right -> Home
        app.modal = None;
        app.screen = Screen::GamePage;
        assert_eq!(app.game_tab, GameTab::Overview);
        input.touch = Some((1100.0, 500.0));
        app.update(&input, &fs, &sys);
        input.touch = Some((900.0, 505.0));
        app.update(&input, &fs, &sys);
        input.touch = None;
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_tab, GameTab::Mods);

        input.touch = Some((30.0, 500.0));
        app.update(&input, &fs, &sys);
        input.touch = Some((260.0, 510.0));
        app.update(&input, &fs, &sys);
        input.touch = None;
        app.update(&input, &fs, &sys);
        assert_eq!(app.screen, Screen::Home);
    }

    #[test]
    fn screen_and_mode_transitions_animate_and_never_block_input() {
        let fs = DummyFs { has_nup_loader: false };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        app.home_mode = HomeMode::ConsoleHome;
        assert!(app.transition.is_none());

        // Switch ConsoleHome -> CoverFlow
        let mut input = FrameInput::default();
        input.dt = 0.016;
        input.events = alloc::vec![InputAction::NextTab];
        app.update(&input, &fs, &sys);
        let tr1 = app.transition.expect("expected HomeMode transition");
        assert_eq!(tr1.from, ViewId::ConsoleHome);
        assert_eq!(tr1.to, ViewId::CoverFlow);

        // Interrupt immediately mid-transition with QuickMenu -> Apps (never blocked)
        input.events = alloc::vec![InputAction::QuickMenu];
        app.update(&input, &fs, &sys);
        assert_eq!(app.screen, Screen::Apps);
        let tr2 = app.transition.expect("expected Screen::Apps transition");
        assert_eq!(tr2.from, ViewId::CoverFlow);
        assert_eq!(tr2.to, ViewId::Apps);

        // Step past 170ms duration -> settles cleanly with no active transition
        input.events.clear();
        input.dt = 0.05;
        for _ in 0..4 {
            app.update(&input, &fs, &sys);
        }
        assert!(app.transition.is_none());

        // Press Back -> transitions back to CoverFlow
        input.events = alloc::vec![InputAction::Back];
        app.update(&input, &fs, &sys);
        assert_eq!(app.screen, Screen::Home);
        let tr3 = app.transition.expect("expected Back transition");
        assert_eq!(tr3.from, ViewId::Apps);
        assert_eq!(tr3.to, ViewId::CoverFlow);
    }

    #[test]
    fn launching_game_renders_launch_screen_before_executing_handoff() {
        struct LaunchFs;
        impl PlatformFs for LaunchFs {
            fn exists(&self, path: &str) -> bool {
                path == "/switch/kanso/kanso-loader.nro" || path.ends_with("/shaders.spvpack")
            }
            fn is_dir(&self, path: &str) -> bool {
                path.ends_with("/exefs")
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
                true
            }
            fn remove_file(&self, _path: &str) -> bool {
                false
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                false
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                true
            }
        }
        let fs = LaunchFs;
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        let ready_idx =
            app.games.iter().position(|g| g.status == GameStatus::Ready && g.format == GameFormat::GameFolder).unwrap();
        app.select_game(ready_idx, true);

        // Frame 0: Activate queues pending_launch and renders launch screen immediately without launching yet
        let mut input = FrameInput::default();
        input.dt = 0.05;
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert!(app.pending_launch.is_some());
        assert!(sys.launched_homebrew.borrow().is_none());

        // Frame 1: renders 2nd frame of launch screen (frames_left 1 -> 0)
        input.events.clear();
        app.update(&input, &fs, &sys);
        assert!(app.pending_launch.is_some());
        assert!(sys.launched_homebrew.borrow().is_none());

        // The handoff comes when the launch screen of a Switch title has faded in, not before.
        let fade_frames = (crate::tokens::launch::HOLD_TITLE / input.dt) as usize;
        for _ in 2..fade_frames {
            app.update(&input, &fs, &sys);
            assert!(sys.launched_homebrew.borrow().is_none());
        }
        for _ in 0..3 {
            app.update(&input, &fs, &sys);
        }
        assert!(app.pending_launch.is_none());
        // A game folder starts through the loader, never through an installed title.
        assert_eq!(sys.launched_homebrew.borrow().as_deref(), Some("/switch/kanso/kanso-loader.nro"));
        assert!(sys.launched_app.borrow().is_none());
    }

    fn pending(hold: f32, fade_out: bool, elapsed: f32) -> PendingLaunch {
        PendingLaunch {
            kind: PendingLaunchKind::Game(0),
            title: String::new(),
            subtitle: String::new(),
            console_mark: String::new(),
            texture: None,
            is_square: false,
            frames_left: 0,
            elapsed,
            hold,
            fade_out,
        }
    }

    #[test]
    fn launch_screen_fades_in_and_out_for_a_game_that_starts_at_once() {
        use crate::tokens::launch::{FADE, HOLD};
        assert_eq!(pending(HOLD, true, 0.0).dim(), 1.0);
        assert_eq!(pending(HOLD, true, FADE).dim(), 0.0);
        assert_eq!(pending(HOLD, true, HOLD * 0.5).dim(), 0.0);
        assert!(pending(HOLD, true, HOLD - FADE * 0.5).dim() > 0.4);
        assert_eq!(pending(HOLD, true, HOLD).dim(), 1.0);
        // A Switch title: the loader's screen follows, so the menu's screen stays visible to the end.
        assert_eq!(pending(FADE, false, FADE).dim(), 0.0);
        // An app starts at once, without a fade.
        assert_eq!(pending(0.0, false, 0.0).dim(), 0.0);
        assert!(HOLD >= 2.0 && HOLD <= 3.0, "the user asked for two to three seconds");
    }

    #[test]
    fn deferred_startup_progresses_cleanly_to_ready() {
        let fs = DummyFs { has_nup_loader: false };
        let sys = DummySys::new();
        let mut app = KansoApp::new_deferred(&sys, true);
        assert_eq!(app.startup_stage, StartupStage::SplashFrame);
        assert!(app.games.is_empty());

        let input = FrameInput::default();
        let mut frames = 0;
        while app.startup_stage != StartupStage::Ready && frames < 40 {
            app.update(&input, &fs, &sys);
            frames += 1;
        }
        assert_eq!(app.startup_stage, StartupStage::Ready);
        assert!(frames >= 3 && frames <= 10, "unexpected frame count {frames}");
        assert!(!app.games.is_empty());
        assert_eq!(app.textures.len(), app.games.len());
        assert_eq!(app.tool_textures.len(), app.tools.len());
        assert_eq!(app.pending_texture_reset, Some(app.games.len() + app.tools.len()));
        assert_eq!(app.pending_texture_uploads.len(), app.games.len().min(5));
        assert!(app.startup_fade.is_some());

        // Background progressive streaming loads remaining covers 1 per frame cleanly
        app.pending_texture_uploads.clear();
        let mut stream_frames = 0;
        while app.cover_loaded.iter().any(|&loaded| !loaded) && stream_frames < 40 {
            app.update(&input, &fs, &sys);
            stream_frames += 1;
        }
        assert!(app.cover_loaded.iter().all(|&loaded| loaded));
        assert_eq!(app.pending_texture_uploads.len(), app.tools.len());
    }

    #[test]
    fn mods_tab_lists_installed_mods_and_stores_no_mod_state() {
        use core::cell::RefCell;

        struct ModToggleFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl PlatformFs for ModToggleFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut f = self.files.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f[pos].1 = data.to_vec();
                } else {
                    f.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, path: &str) -> bool {
                let mut f = self.files.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f.remove(pos);
                    return true;
                }
                false
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        let fs = ModToggleFs { files: RefCell::new(Vec::new()) };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        let ot2_idx = app
            .games
            .iter()
            .position(|g| g.title_id == 0x0100A3501946E000)
            .expect("sample library includes Octopath Traveler II");
        app.select_game(ot2_idx, true);
        app.screen = Screen::GamePage;
        app.game_tab = GameTab::Mods;
        app.game_row = 0;

        // The loader takes every mod it finds, so the tab is a list: the rows can be walked, A changes nothing.
        let mut input = FrameInput::default();
        input.events = alloc::vec![InputAction::Down, InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_row, 1);
        input.events = alloc::vec![InputAction::Down, InputAction::Down, InputAction::Down, InputAction::Down];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_row, 3, "the summary row and the three mods");
        assert_eq!(app.games[ot2_idx].mods.as_ref().unwrap().items.len(), 3);
        assert!(fs.files.borrow().iter().all(|(p, _)| !p.starts_with("/kanso/mods_state")));
        assert!(app.draw_list.cmds.iter().any(|cmd| matches!(
            cmd,
            crate::draw::DrawCmd::Text { text, .. } if text.contains("3 installed")
        )));
    }

    #[test]
    fn launch_tab_cycles_per_game_fps_mode_and_persists_runtime_ini() {
        use core::cell::RefCell;

        struct FpsTestFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl PlatformFs for FpsTestFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut f = self.files.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f[pos].1 = data.to_vec();
                } else {
                    f.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, _path: &str) -> bool {
                true
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        let fs = FpsTestFs { files: RefCell::new(Vec::new()) };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        let sw1_idx = app
            .games
            .iter()
            .position(|g| crate::views::game_page::launch_tab_shows_fps(g) && g.title_id != 0)
            .expect("sample library includes a Switch 1 title with title_id");
        let tid = app.games[sw1_idx].title_id_hex();

        app.select_game(sw1_idx, true);
        app.refresh_selected_game_fps(&fs);
        app.screen = Screen::GamePage;
        app.game_tab = GameTab::Launch;
        app.game_row = 0;
        assert_eq!(app.game_fps_mode, GameFpsMode::Fps60);

        let mut input = FrameInput::default();
        // Row 0 ("Frame Rate Target"): cycle 60 -> 120
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_row, 0);
        assert_eq!(app.game_fps_mode, GameFpsMode::Fps120);
        assert_eq!(crate::game_settings::load_game_fps_mode(&fs, &tid), GameFpsMode::Fps120);

        // Cycle 120 -> Stock (30 FPS)
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_fps_mode, GameFpsMode::Stock);
        assert_eq!(crate::game_settings::load_game_fps_mode(&fs, &tid), GameFpsMode::Stock);

        // Cycle Stock -> 60
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_fps_mode, GameFpsMode::Fps60);
        assert_eq!(crate::game_settings::load_game_fps_mode(&fs, &tid), GameFpsMode::Fps60);

        // Move to row 2 ("Upscaler") and cycle all modes
        app.game_row = 2;
        for (expected, expected_ini) in [
            (GameUpscaler::Tensor3D, Some("upscaler=tensor_3d")),
            (GameUpscaler::Tensor2D, Some("upscaler=tensor_2d")),
            (GameUpscaler::Fsr1, Some("upscaler=fsr1")),
            (GameUpscaler::PixelSharp, Some("upscaler=pixel_sharp")),
            (GameUpscaler::Off, Some("upscaler=off")),
            (GameUpscaler::Auto, None),
        ] {
            input.events = alloc::vec![InputAction::Activate];
            app.update(&input, &fs, &sys);
            assert_eq!(app.game_upscaler, expected);
            assert_eq!(crate::game_settings::load_game_upscaler(&fs, &tid), expected);
            let ini_path = alloc::format!("/kanso/{tid}/switch2/runtime.ini");
            let ini_bytes = fs.read_file(&ini_path).unwrap();
            let ini_str = core::str::from_utf8(&ini_bytes).unwrap();
            if let Some(needle) = expected_ini {
                assert!(ini_str.contains(needle));
            } else {
                assert!(!ini_str.contains("upscaler="));
            }
        }
    }

    #[test]
    fn launch_tab_cycles_per_game_language_and_persists_runtime_ini() {
        use core::cell::RefCell;

        struct LangTestFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl PlatformFs for LangTestFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut f = self.files.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f[pos].1 = data.to_vec();
                } else {
                    f.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, _path: &str) -> bool {
                true
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        let fs = LangTestFs { files: RefCell::new(Vec::new()) };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        let sw1_idx = app
            .games
            .iter()
            .position(|g| crate::views::game_page::launch_tab_shows_fps(g) && g.title_id != 0)
            .expect("sample library includes a Switch 1 title with title_id");
        let tid = app.games[sw1_idx].title_id_hex();
        let ini = || {
            let bytes = fs.read_file(&alloc::format!("/kanso/{tid}/switch2/runtime.ini")).unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        };

        app.select_game(sw1_idx, true);
        app.refresh_selected_game_fps(&fs);
        app.screen = Screen::GamePage;
        app.game_tab = GameTab::Launch;
        let lang_row = crate::views::game_page::launch_row_index(&app.games[sw1_idx], LaunchRow::Language)
            .expect("Switch 1 titles have the Language row");
        app.game_row = lang_row;
        assert_eq!(app.game_language, GameLanguage::Auto);

        // A on "Language": Auto -> English (US) -> English (UK) -> Japanese, each saved at once.
        let mut input = FrameInput::default();
        for expected in [GameLanguage::EnglishUs, GameLanguage::EnglishUk, GameLanguage::Japanese] {
            input.events = alloc::vec![InputAction::Activate];
            app.update(&input, &fs, &sys);
            assert_eq!(app.game_row, lang_row);
            assert_eq!(app.game_language, expected);
            assert_eq!(crate::game_settings::load_game_language(&fs, &tid), expected);
        }
        assert!(ini().contains("language=ja\n"));
        assert!(app.draw_list.cmds.iter().any(|cmd| matches!(
            cmd,
            crate::draw::DrawCmd::Text { text, .. } if text == "Japanese"
        )));

        // Row 0 ("Frame Rate Target"): changing the frame rate keeps the language.
        app.game_row = 0;
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_fps_mode, GameFpsMode::Fps120);
        assert!(ini().contains("fps_mode=120\n"));
        assert_eq!(crate::game_settings::load_game_language(&fs, &tid), GameLanguage::Japanese);

        // Cycling on comes back to Auto, which writes no line; the frame rate stays.
        app.game_row = lang_row;
        for _ in 3..GameLanguage::ALL.len() {
            input.events = alloc::vec![InputAction::Activate];
            app.update(&input, &fs, &sys);
        }
        assert_eq!(app.game_language, GameLanguage::Auto);
        assert!(!ini().contains("language="));
        assert!(ini().contains("fps_mode=120\n"));

        // The game page reads the saved language when the title is opened again.
        assert!(crate::game_settings::save_game_language(&fs, &tid, GameLanguage::Russian));
        app.refresh_selected_game_fps(&fs);
        assert_eq!(app.game_language, GameLanguage::Russian);
    }

    #[test]
    fn quality_preset_bypasses_and_locks_upscaler_preserving_choice() {
        use core::cell::RefCell;

        struct RuntimeIniFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl PlatformFs for RuntimeIniFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut f = self.files.borrow_mut();
                if let Some(pos) = f.iter().position(|(p, _)| p == path) {
                    f[pos].1 = data.to_vec();
                } else {
                    f.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn remove_file(&self, _path: &str) -> bool {
                true
            }
            fn remove_dir_all(&self, _path: &str) -> bool {
                true
            }
            fn rename(&self, _from: &str, _to: &str) -> bool {
                false
            }
        }

        let fs = RuntimeIniFs { files: RefCell::new(Vec::new()) };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        let sw1_idx = app
            .games
            .iter()
            .position(|g| crate::views::game_page::launch_tab_shows_fps(g) && g.title_id != 0)
            .expect("sample library includes a Switch 1 title with title_id");
        let tid = app.games[sw1_idx].title_id_hex();

        app.select_game(sw1_idx, true);
        app.refresh_selected_game_fps(&fs);
        app.screen = Screen::GamePage;
        app.game_tab = GameTab::Launch;

        // Pick an explicit upscaler first: Auto -> Tensor3D -> Tensor2D -> Fsr1
        app.game_row = 2;
        let mut input = FrameInput::default();
        for expected in [GameUpscaler::Tensor3D, GameUpscaler::Tensor2D, GameUpscaler::Fsr1] {
            input.events = alloc::vec![InputAction::Activate];
            app.update(&input, &fs, &sys);
            assert_eq!(app.game_upscaler, expected);
        }

        // Switch Graphics preset (row 1) Auto -> Quality (Native 4K)
        app.game_row = 1;
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_graphics_preset, GameGraphicsPreset::Quality);
        assert_eq!(app.game_upscaler, GameUpscaler::Fsr1);
        assert_eq!(crate::game_settings::load_game_upscaler(&fs, &tid), GameUpscaler::Fsr1);

        // UI renders "Bypassed (2× Native)" instead of the upscaler label
        input.events.clear();
        app.update(&input, &fs, &sys);
        assert!(app.draw_list.cmds.iter().any(|cmd| matches!(
            cmd,
            crate::draw::DrawCmd::Text { text, .. } if text == "Bypassed (2× Native)"
        )));

        // Pressing Activate on Upscaler row (row 2) while Quality is active does NOT mutate game_upscaler
        app.game_row = 2;
        for _ in 0..3 {
            input.events = alloc::vec![InputAction::Activate];
            app.update(&input, &fs, &sys);
            assert_eq!(app.game_upscaler, GameUpscaler::Fsr1);
            assert_eq!(crate::game_settings::load_game_upscaler(&fs, &tid), GameUpscaler::Fsr1);
            assert_eq!(app.toast_msg.as_str(), "Upscaler bypassed in Quality (2× Native)");
        }

        // Switching Graphics preset Quality -> Performance restores normal Upscaler selection
        app.game_row = 1;
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_graphics_preset, GameGraphicsPreset::Performance);
        assert_eq!(app.game_upscaler, GameUpscaler::Fsr1);
        assert!(app.draw_list.cmds.iter().any(|cmd| matches!(
            cmd,
            crate::draw::DrawCmd::Text { text, .. } if text == GameUpscaler::Fsr1.label()
        )));

        // Cycling Upscaler in Performance advances Fsr1 -> PixelSharp
        app.game_row = 2;
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_upscaler, GameUpscaler::PixelSharp);
        assert_eq!(crate::game_settings::load_game_upscaler(&fs, &tid), GameUpscaler::PixelSharp);

        // Switching to Off (Native) (Performance -> PixelArt -> Off) keeps Upscaler selectable
        app.game_row = 1;
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_graphics_preset, GameGraphicsPreset::PixelArt);
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_graphics_preset, GameGraphicsPreset::Off);

        app.game_row = 2;
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.game_upscaler, GameUpscaler::Off);
        assert_eq!(crate::game_settings::load_game_upscaler(&fs, &tid), GameUpscaler::Off);
    }

    #[test]
    fn async_cover_decode_handles_stale_generations_and_failures() {
        use core::cell::RefCell;

        struct AsyncSys {
            pending: RefCell<Option<(u32, usize, Option<RgbaImage>)>>,
            submit_count: RefCell<usize>,
        }
        impl AsyncSys {
            fn new() -> Self {
                Self { pending: RefCell::new(None), submit_count: RefCell::new(0) }
            }
        }
        impl PlatformSys for AsyncSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> {
                Ok(())
            }
            fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_exit(&self) {}
            fn supports_async_cover_decode(&self) -> bool {
                true
            }
            fn submit_cover_decode(&self, gen: u32, slot: usize, path: Option<&str>, _embedded: Option<&[u8]>) -> bool {
                *self.submit_count.borrow_mut() += 1;
                let res = if path == Some("/fail.jpg") {
                    None
                } else {
                    Some(RgbaImage { width: 2, height: 2, pixels: alloc::vec![255; 16] })
                };
                *self.pending.borrow_mut() = Some((gen, slot, res));
                true
            }
            fn poll_cover_decode(&self) -> Option<(u32, usize, Option<RgbaImage>)> {
                self.pending.borrow_mut().take()
            }
        }

        let fs = DummyFs { has_nup_loader: false };
        let sys = AsyncSys::new();
        let mut app = KansoApp::new_deferred(&sys, true);
        let input = FrameInput::default();
        while app.startup_stage != StartupStage::Ready {
            app.update(&input, &fs, &sys);
        }
        // Inject cover paths on two remaining unloaded tool slots: one succeeding, one failing
        let g_len = app.games.len();
        app.tools[0].cover_path = Some(String::from("/fail.jpg"));
        app.tools[1].cover_path = Some(String::from("/ok.jpg"));
        app.pending_texture_uploads.clear();

        // Next Ready frame submits slot g_len (/fail.jpg)
        app.update(&input, &fs, &sys);
        assert_eq!(*sys.submit_count.borrow(), 1);
        assert_eq!(app.cover_inflight, Some(g_len));

        // Poll delivers None -> falls back to placeholder and pushes upload
        app.update(&input, &fs, &sys);
        assert!(app.cover_loaded[g_len]);
        assert_eq!(app.pending_texture_uploads.len(), 1);
        assert_eq!(app.pending_texture_uploads[0].0, g_len);
        assert_eq!(app.pending_texture_uploads[0].1.width, 480);

        // Stale generation result from an old generation is ignored cleanly
        app.pending_texture_uploads.clear();
        let old_gen = app.cover_generation.wrapping_sub(1);
        let target_slot = g_len + 1;
        *sys.pending.borrow_mut() =
            Some((old_gen, target_slot, Some(RgbaImage { width: 4, height: 4, pixels: alloc::vec![1; 64] })));
        app.update(&input, &fs, &sys);
        assert!(!app.cover_loaded[target_slot]);
        assert!(app.pending_texture_uploads.is_empty());
    }

    #[test]
    fn usb_mtp_settings_toggle_and_live_transfer_hud_refreshes_library() {
        use crate::platform::UsbMtpDir;
        use core::cell::RefCell;

        struct UsbSys {
            enabled_calls: RefCell<Vec<bool>>,
            status: RefCell<UsbMtpStatus>,
        }
        impl UsbSys {
            fn new() -> Self {
                Self { enabled_calls: RefCell::new(Vec::new()), status: RefCell::new(UsbMtpStatus::default()) }
            }
        }
        impl PlatformSys for UsbSys {
            fn log(&self, _msg: &str) {}
            fn launch_application(&self, _title_id: u64) -> Result<(), String> {
                Ok(())
            }
            fn launch_homebrew(&self, _path: &str, _argv: &str) -> Result<(), String> {
                Ok(())
            }
            fn request_exit(&self) {}
            fn set_usb_mtp_enabled(&self, enabled: bool) {
                self.enabled_calls.borrow_mut().push(enabled);
            }
            fn poll_usb_mtp(&self) -> UsbMtpStatus {
                self.status.borrow().clone()
            }
        }

        let fs = DummyFs { has_nup_loader: false };
        let sys = UsbSys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        assert_eq!(sys.enabled_calls.borrow().as_slice(), &[true]);

        // Simulate active USB 3.0 transfer in flight
        *sys.status.borrow_mut() = UsbMtpStatus {
            state: UsbMtpState::Transferring,
            speed_mps: 1024,
            dir: UsbMtpDir::ToSwitch,
            done: 128 * 1024 * 1024,
            total: 512 * 1024 * 1024,
            speed_kbs: 40960,
            files_received: 0,
            sd_changes: 0,
            name: String::from("Celeste.nsz"),
        };
        let mut input = FrameInput::default();
        app.update(&input, &fs, &sys);
        assert_eq!(app.usb_status.state, UsbMtpState::Transferring);
        assert_eq!(app.usb_status.name, "Celeste.nsz");

        // Transfer completes -> auto-rescan & toast notification
        *sys.status.borrow_mut() = UsbMtpStatus {
            state: UsbMtpState::Session,
            speed_mps: 1024,
            dir: UsbMtpDir::None,
            done: 0,
            total: 0,
            speed_kbs: 0,
            files_received: 1,
            sd_changes: 0,
            name: String::new(),
        };
        app.update(&input, &fs, &sys);
        assert!(app.toast_msg.contains("USB transfer complete"));

        // A delete over USB rescans the library too.
        app.toast_msg.clear();
        sys.status.borrow_mut().sd_changes = 1;
        app.update(&input, &fs, &sys);
        assert!(app.toast_msg.contains("SD card changed over USB"), "{}", app.toast_msg);

        // Navigate to Settings row 6 (USB File Transfer) and toggle OFF
        app.screen = Screen::Settings;
        app.settings_row = 6;
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert!(!app.usb_mtp_enabled);
        assert_eq!(sys.enabled_calls.borrow().last().copied(), Some(false));
    }

    #[test]
    fn sort_order_defaults_to_recently_played_and_toggles_alphabetical() {
        use core::cell::RefCell;

        struct SortFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl SortFs {
            fn new() -> Self {
                Self {
                    files: RefCell::new(alloc::vec![(
                        String::from("/kanso/play_history.txt"),
                        b"01007ef00011e000\n0100a3501946e000\n".to_vec(),
                    )]),
                }
            }
        }
        impl PlatformFs for SortFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, d)| d.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some((_, existing)) = files.iter_mut().find(|(p, _)| p == path) {
                    *existing = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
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

        let fs = SortFs::new();
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        assert_eq!(app.sort_order, GameSortOrder::RecentlyPlayed);
        // Most recent title in history (`01007ef00011e000` Breath of the Wild) comes first, then OT2!
        assert_eq!(app.games[0].title_id, 0x0100_7EF0_0011_E000);
        assert_eq!(app.games[1].title_id, 0x0100_A350_1946_E000);

        // Selecting row 1 in Settings toggles to Alphabetical while preserving focus
        let selected_tid = app.games[0].title_id;
        app.screen = Screen::Settings;
        app.settings_row = 1;
        let mut input = FrameInput::default();
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);
        assert_eq!(app.sort_order, GameSortOrder::Alphabetical);
        assert_eq!(app.games[app.selected].title_id, selected_tid);
        assert!(app.games[0].title.to_ascii_lowercase() <= app.games[1].title.to_ascii_lowercase());
    }

    #[test]
    fn usb_companion_pill_renders_label_for_session_and_syncing_states() {
        let mut fonts = crate::font::FontAtlas::new();

        let has_text = |dl: &crate::draw::DrawList, needle: &str| {
            dl.cmds.iter().any(|c| match c {
                crate::draw::DrawCmd::Text { text, .. } => text == needle,
                _ => false,
            })
        };

        let mut dl_connected = crate::draw::DrawList::default();
        dl_connected.clear(1920.0, 1080.0);
        let usb_connected = UsbMtpStatus { state: UsbMtpState::Connected, ..UsbMtpStatus::default() };
        let rect_c =
            crate::views::common::draw_usb_pill(&mut dl_connected, &mut fonts, &usb_connected, 1600.0, 40.0, 58.0)
                .expect("Connected state renders compact USB pill");
        assert!((rect_c.w - 58.0).abs() < 0.01);
        assert!(!has_text(&dl_connected, "Companion"));

        let mut dl_session = crate::draw::DrawList::default();
        dl_session.clear(1920.0, 1080.0);
        let usb_session = UsbMtpStatus { state: UsbMtpState::Session, speed_mps: 512, ..UsbMtpStatus::default() };
        let rect_s = crate::views::common::draw_usb_pill(&mut dl_session, &mut fonts, &usb_session, 1600.0, 40.0, 58.0)
            .expect("Session state renders Companion pill");
        assert!(rect_s.w > 58.0);
        assert!(has_text(&dl_session, "Companion"));

        let mut dl_session_usb3 = crate::draw::DrawList::default();
        dl_session_usb3.clear(1920.0, 1080.0);
        let usb3_session = UsbMtpStatus { state: UsbMtpState::Session, speed_mps: 1024, ..UsbMtpStatus::default() };
        let _ =
            crate::views::common::draw_usb_pill(&mut dl_session_usb3, &mut fonts, &usb3_session, 1600.0, 40.0, 58.0)
                .expect("USB 3.0 Session renders Companion 3.0 pill");
        assert!(has_text(&dl_session_usb3, "Companion 3.0"));

        let mut dl_syncing = crate::draw::DrawList::default();
        dl_syncing.clear(1920.0, 1080.0);
        let usb_sync = UsbMtpStatus { state: UsbMtpState::Transferring, speed_mps: 512, ..UsbMtpStatus::default() };
        let _ = crate::views::common::draw_usb_pill(&mut dl_syncing, &mut fonts, &usb_sync, 1600.0, 40.0, 58.0)
            .expect("Transferring state renders Syncing pill");
        assert!(has_text(&dl_syncing, "Syncing"));

        let mut dl_syncing_usb3 = crate::draw::DrawList::default();
        dl_syncing_usb3.clear(1920.0, 1080.0);
        let usb3_sync = UsbMtpStatus { state: UsbMtpState::Transferring, speed_mps: 1024, ..UsbMtpStatus::default() };
        let _ = crate::views::common::draw_usb_pill(&mut dl_syncing_usb3, &mut fonts, &usb3_sync, 1600.0, 40.0, 58.0)
            .expect("USB 3.0 Transferring renders Syncing 3.0 pill");
        assert!(has_text(&dl_syncing_usb3, "Syncing 3.0"));
    }

    #[test]
    fn settings_row_4_toggles_on_screen_debug_log_and_persists_ini() {
        use core::cell::RefCell;

        struct SettingsMemFs {
            files: RefCell<Vec<(String, Vec<u8>)>>,
        }
        impl PlatformFs for SettingsMemFs {
            fn exists(&self, path: &str) -> bool {
                self.files.borrow().iter().any(|(p, _)| p == path)
            }
            fn is_dir(&self, _path: &str) -> bool {
                false
            }
            fn read_dir(&self, _path: &str) -> Vec<crate::platform::DirEntry> {
                Vec::new()
            }
            fn read_file(&self, path: &str) -> Option<Vec<u8>> {
                self.files.borrow().iter().find(|(p, _)| p == path).map(|(_, b)| b.clone())
            }
            fn write_file(&self, path: &str, data: &[u8]) -> bool {
                let mut files = self.files.borrow_mut();
                if let Some((_, b)) = files.iter_mut().find(|(p, _)| p == path) {
                    *b = data.to_vec();
                } else {
                    files.push((String::from(path), data.to_vec()));
                }
                true
            }
            fn create_dir_all(&self, _path: &str) -> bool {
                true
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

        let fs = SettingsMemFs { files: RefCell::new(Vec::new()) };
        let sys = DummySys::new();
        let mut app = KansoApp::new(&fs, &sys, true);
        assert!(!app.show_log);
        app.screen = Screen::Settings;
        app.settings_row = 4;

        let mut input = FrameInput::default();
        input.events = alloc::vec![InputAction::Activate];
        app.update(&input, &fs, &sys);

        assert!(app.show_log);
        let raw = fs.read_file("/kanso/settings.ini").expect("settings.ini saved");
        let text = core::str::from_utf8(&raw).unwrap();
        assert!(text.contains("show_log=1\n"));

        let mut dl = crate::draw::DrawList::default();
        dl.clear(1280.0, 720.0);
        let hits = draw_settings_page(
            &mut dl,
            &mut app.fonts,
            None,
            0,
            app.home_mode,
            app.sort_order,
            &app.games_root,
            app.show_fps,
            app.show_log,
            app.kanso_is_default,
            app.usb_mtp_enabled,
            &app.usb_status,
            1280,
            720,
            true,
            4,
        );
        assert_eq!(hits.rows.len(), 9);
        assert!(hits.rows[8].y + hits.rows[8].h < 720.0 - 76.0);
    }
}
