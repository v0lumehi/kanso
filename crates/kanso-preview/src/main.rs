//! macOS Native Preview & Headless PNG Snapshot Binary for Kanso.

use std::ffi::c_void;
use std::fs;
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;

use kanso_core::app::{KansoApp, Screen};
use kanso_core::platform::{DirEntry, DiskSpace, FrameInput, InputAction, PlatformFs, PlatformSys};
use kanso_core::views::common::HomeMode;
use kanso_gl::gl_api::GlApi;
use kanso_gl::renderer::GlRenderer;

extern "C" {
    fn kanso_fill_macos_gl(table: *mut GlApi);
    fn kanso_macos_headless_init(width: i32, height: i32, out_fbo: *mut u32) -> bool;
    fn kanso_macos_headless_readback(width: i32, height: i32, out_rgba: *mut u8);
    fn kanso_macos_headless_shutdown();
    fn kanso_macos_run_window(
        ctx: *mut c_void,
        on_init: extern "C" fn(*mut c_void, i32, i32, *const i32, i32, f32, f32, bool),
        on_tick: extern "C" fn(*mut c_void, i32, i32, *const i32, i32, f32, f32, bool),
    );
}

struct HostFs;
impl PlatformFs for HostFs {
    fn exists(&self, _path: &str) -> bool {
        false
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
    /// A sample 256 GB card, so the file browser shows its space card. `KANSO_PREVIEW_SD_FREE_GB` sets the free space.
    fn disk_space(&self, _path: &str) -> Option<DiskSpace> {
        const GB: u64 = 1024 * 1024 * 1024;
        let free_gb: u64 = std::env::var("KANSO_PREVIEW_SD_FREE_GB").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
        let total = 238 * GB + GB / 5;
        Some(DiskSpace { total, free: (free_gb * GB).min(total) })
    }
}

struct HostSys;
impl PlatformSys for HostSys {
    fn log(&self, msg: &str) {
        eprintln!("[kanso] {msg}");
    }
    fn launch_application(&self, tid: u64) -> Result<(), String> {
        Err(format!("Preview mode: would launch application {tid:016x}"))
    }
    fn launch_homebrew(&self, path: &str, _argv: &str) -> Result<(), String> {
        Err(format!("Preview mode: would run {path}"))
    }
    fn request_exit(&self) {
        std::process::exit(0);
    }
}

struct PreviewHost {
    app: KansoApp,
    renderer: Option<GlRenderer>,
    fs: HostFs,
    sys: HostSys,
    last: Instant,
}

extern "C" fn cb_init(
    ctx: *mut c_void,
    _w: i32,
    _h: i32,
    _keys: *const i32,
    _klen: i32,
    _tx: f32,
    _ty: f32,
    _has_tap: bool,
) {
    unsafe {
        let host = &mut *(ctx as *mut PreviewHost);
        let mut gl_uninit = core::mem::MaybeUninit::<GlApi>::zeroed();
        kanso_fill_macos_gl(gl_uninit.as_mut_ptr());
        let gl = gl_uninit.assume_init();
        let mut r = GlRenderer::new(gl);
        host.app.textures = r.sync_textures(&host.app.cover_images);
        host.renderer = Some(r);
        host.last = Instant::now();
    }
}

extern "C" fn cb_tick(ctx: *mut c_void, w: i32, h: i32, keys: *const i32, klen: i32, tx: f32, ty: f32, has_tap: bool) {
    unsafe {
        let host = &mut *(ctx as *mut PreviewHost);
        let now = Instant::now();
        let dt = now.duration_since(host.last).as_secs_f32();
        host.last = now;

        let mut events = Vec::new();
        if !keys.is_null() && klen > 0 {
            for &code in core::slice::from_raw_parts(keys, klen as usize) {
                if let Some(ev) = match code {
                    1 => Some(InputAction::Left),
                    2 => Some(InputAction::Right),
                    3 => Some(InputAction::Up),
                    4 => Some(InputAction::Down),
                    5 => Some(InputAction::Activate),
                    6 => Some(InputAction::Back),
                    7 => Some(InputAction::Options),
                    8 => Some(InputAction::Play),
                    9 => Some(InputAction::PrevTab),
                    10 => Some(InputAction::NextTab),
                    11 => Some(InputAction::QuickMenu),
                    12 => Some(InputAction::Menu),
                    _ => None,
                } {
                    events.push(ev);
                }
            }
        }

        let input = FrameInput {
            dt,
            width: w as f32,
            height: h as f32,
            clock_hour: 1,
            clock_minute: 42,
            controllers_connected: 1,
            battery_percent: Some(88),
            charging: false,
            is_handheld: false,
            events,
            tap: if has_tap { Some((tx, ty)) } else { None },
            touch: None,
        };

        host.app.update(&input, &host.fs, &host.sys);
        if let Some(r) = host.renderer.as_mut() {
            if let Some(total) = host.app.pending_texture_reset.take() {
                r.reserve_texture_slots(total);
            }
            for (slot, img) in host.app.pending_texture_uploads.drain(..) {
                r.upload_texture_slot(slot, &img);
            }
            if host.app.textures_dirty {
                r.reset_textures();
                let texs = r.sync_textures(&host.app.cover_images);
                host.app.apply_synced_textures(texs);
            }
            r.render(&host.app.draw_list, &mut host.app.fonts, w, h, 0);
        }
    }
}

/// The Launch tab row of "Import Save" for the selected game (row 0 when the game has none).
fn import_save_row(app: &KansoApp, select: usize) -> usize {
    use kanso_core::views::game_page::{launch_row_index, LaunchRow};
    app.games.get(select).and_then(|g| launch_row_index(g, LaunchRow::ImportSave)).unwrap_or(0)
}

fn render_snapshot(out_path: &str, view: &str, select: usize, is_handheld: bool) {
    let w = 1920i32;
    let h = 1080i32;
    let mut fbo = 0u32;
    unsafe {
        assert!(kanso_macos_headless_init(w, h, &mut fbo), "Failed to initialize headless CGL 3.2 Core context");
    }
    let gl: GlApi = unsafe {
        let mut gl_uninit = core::mem::MaybeUninit::<GlApi>::zeroed();
        kanso_fill_macos_gl(gl_uninit.as_mut_ptr());
        gl_uninit.assume_init()
    };
    let mut renderer = GlRenderer::new(gl);
    let fs = HostFs;
    let sys = HostSys;

    let mut app = KansoApp::new(&fs, &sys, true);
    let texs = renderer.sync_textures(&app.cover_images);
    app.apply_synced_textures(texs);
    app.select_game(select, true);
    // `KANSO_PREVIEW_KIND=gba` shows the selected game as a game of that console.
    if let Ok(kind) = std::env::var("KANSO_PREVIEW_KIND") {
        use kanso_core::library::GameKind;
        let kind = match kind.as_str() {
            "switch1" => GameKind::Switch1,
            "switch2" => GameKind::Switch2,
            "enhanced" => GameKind::EnhancedEdition,
            "gba" => GameKind::Gba,
            "gbc" => GameKind::Gbc,
            "nds" => GameKind::Nds,
            "psp" => GameKind::Psp,
            "gamecube" => GameKind::GameCube,
            _ => GameKind::Homebrew,
        };
        if let Some(game) = app.games.get_mut(select) {
            game.kind = kind;
        }
    }
    // `KANSO_PREVIEW_TITLE=...` gives the selected game another title, for example one that needs two lines.
    if let Ok(title) = std::env::var("KANSO_PREVIEW_TITLE") {
        if let Some(game) = app.games.get_mut(select) {
            game.title = title;
        }
    }
    let mut events = Vec::new();
    match view {
        "home" => {
            app.screen = Screen::Home;
            app.home_mode = HomeMode::ConsoleHome;
        }
        "coverflow" => {
            app.screen = Screen::Home;
            app.home_mode = HomeMode::CoverFlow;
            events.push(InputAction::Down);
        }
        "apps" => {
            app.screen = Screen::Apps;
        }
        "default_prompt" => {
            app.screen = Screen::Home;
            app.home_mode = HomeMode::CoverFlow;
            app.modal = Some(kanso_core::app::ModalState::DefaultLauncherPrompt { focused: 0 });
        }
        "unpack" => {
            app.screen = Screen::Home;
            app.home_mode = HomeMode::CoverFlow;
            events.push(InputAction::Activate);
        }
        "unpack_progress" => {
            app.screen = Screen::Home;
            app.home_mode = HomeMode::CoverFlow;
            app.modal = Some(kanso_core::app::ModalState::UnpackProgress {
                game_idx: select,
                title: app.games.get(select).map(|g| g.title.clone()).unwrap_or_default(),
                target_dir: String::from("/games/switch1/Octopath Traveler"),
                delete_source: true,
                source_paths: Vec::new(),
                bytes_done: 1_940_000_000,
                bytes_total: 3_120_000_000,
                phase: String::from("Extracting RomFS + Update (BKTR)"),
                cancelling: false,
            });
        }
        "launch" => {
            app.screen = Screen::Home;
            app.home_mode = HomeMode::ConsoleHome;
            events.push(InputAction::Activate);
        }
        "gamepage" => {
            app.screen = Screen::GamePage;
        }
        "mods" => {
            app.screen = Screen::GamePage;
            app.game_tab = kanso_core::views::game_page::GameTab::Mods;
        }
        "settings" => {
            app.screen = Screen::Settings;
        }
        // The Launch tab with the "Import Save" row focused.
        "launchtab" => {
            app.screen = Screen::GamePage;
            app.game_tab = kanso_core::views::game_page::GameTab::Launch;
            app.game_row = import_save_row(&app, select);
        }
        // The file browser picking a save for the selected game ("Import Save" on the Launch tab).
        "savepick" => {
            app.screen = Screen::GamePage;
            app.game_tab = kanso_core::views::game_page::GameTab::Launch;
            app.game_row = import_save_row(&app, select);
            events.push(InputAction::Activate);
        }
        other => panic!("Unknown view: {other}"),
    }

    let input = FrameInput {
        dt: 1.0 / 60.0,
        width: w as f32,
        height: h as f32,
        clock_hour: 1,
        clock_minute: 42,
        controllers_connected: 1,
        battery_percent: Some(88),
        charging: false,
        is_handheld,
        events,
        tap: None,
        touch: None,
    };
    app.update(&input, &fs, &sys);
    if view == "savepick" {
        // Let the page transition to the file browser end.
        let later = FrameInput { events: Vec::new(), ..input.clone() };
        for _ in 0..60 {
            app.update(&later, &fs, &sys);
        }
    }
    if view == "launch" {
        // The launch screen fades in from black: show it near the end of the fade, before the game starts.
        let later = FrameInput { events: Vec::new(), ..input };
        for _ in 0..6 {
            app.update(&later, &fs, &sys);
        }
    }
    renderer.render(&app.draw_list, &mut app.fonts, w, h, fbo);

    let mut pixels = vec![0u8; (w * h * 4) as usize];
    unsafe {
        kanso_macos_headless_readback(w, h, pixels.as_mut_ptr());
        kanso_macos_headless_shutdown();
    }

    if let Some(parent) = Path::new(out_path).parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let file = fs::File::create(out_path).unwrap();
    let mut enc = png::Encoder::new(BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
    println!("Wrote snapshot {out_path} ({w}x{h})");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--snap") {
        let out_path = args.get(pos + 1).expect("Missing --snap path");
        let view =
            args.iter().position(|a| a == "--view").and_then(|i| args.get(i + 1)).map(String::as_str).unwrap_or("home");
        let select = args
            .iter()
            .position(|a| a == "--select")
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let is_handheld = args.iter().any(|a| a == "--handheld");
        render_snapshot(out_path, view, select, is_handheld);
        return;
    }

    let fs = HostFs;
    let sys = HostSys;
    let app = KansoApp::new(&fs, &sys, true);
    let mut host = Box::new(PreviewHost { app, renderer: None, fs: HostFs, sys: HostSys, last: Instant::now() });
    let ptr: *mut PreviewHost = &mut *host;
    unsafe {
        kanso_macos_run_window(ptr as *mut c_void, cb_init, cb_tick);
    }
}
