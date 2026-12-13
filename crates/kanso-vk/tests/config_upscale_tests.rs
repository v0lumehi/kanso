use kanso_vk::config::{
    compute_window_dims, effective_present_interval, fnv1a64, language_index, operation_mode_for_game, parse_caps_line,
    parse_runtime_line, parse_runtime_text, parse_settings_line, title_file_paths, CapsInfo, CustomUpscaler,
    GraphicsPreset, OutputRes, PackConfig, RuntimeConfig, SettingsConfig, WindowDims, LANGUAGE_CODES,
};
use kanso_vk::upscale::{
    calc_tex_extent, pass_select_upscaler, rcas_attenuation, upscale_select_mode, TexExtentInput, TexExtentOutput,
    UpscaleMode,
};

#[test]
fn config_parsing_window_dims_and_present_interval() {
    let mut cfg = RuntimeConfig::default();
    parse_runtime_line(&mut cfg, "fps_mode=120");
    assert_eq!(cfg.pack.target_fps, 120);
    assert_eq!(cfg.pack.present_interval, 0);

    parse_runtime_line(&mut cfg, "fps_mode=stock");
    assert_eq!(cfg.pack.target_fps, 30);
    assert_eq!(cfg.pack.present_interval, -1);

    parse_runtime_line(&mut cfg, "display_mode=handheld");
    assert!(cfg.force_handheld);

    parse_runtime_line(&mut cfg, "graphics_preset=custom");
    assert_eq!(cfg.gfx_preset, GraphicsPreset::Custom);
    parse_runtime_line(&mut cfg, "upscaler=tensor_3d");
    assert_eq!(cfg.custom_upscaler, CustomUpscaler::Tensor3D);
    parse_runtime_line(&mut cfg, "fsr_sharpness=crisp");
    assert_eq!(cfg.custom_fsr_sharp, 0.1);
    parse_runtime_line(&mut cfg, "render_scale=1.5");
    assert_eq!(cfg.custom_render_scale, 1.5);
    parse_runtime_line(&mut cfg, "output_res=1080p");
    assert_eq!(cfg.custom_output_res, OutputRes::P1080);

    assert_eq!(
        compute_window_dims(&cfg),
        WindowDims { handheld_w: 1920, handheld_h: 1080, docked_w: 1920, docked_h: 1080 }
    );

    let mut caps = CapsInfo::default();
    parse_caps_line(&mut caps, "stock_fps=30");
    parse_caps_line(&mut caps, "max_fps=60");
    parse_caps_line(&mut caps, "tested_120=1");
    assert_eq!(caps.stock_fps, 30);
    assert_eq!(caps.max_fps, 60);
    assert!(caps.tested_120);

    let mut settings = SettingsConfig::default();
    parse_settings_line(&mut settings, "show_fps=true");
    parse_settings_line(&mut settings, "show_log=1");
    assert!(settings.show_perf_hud);
    assert!(settings.show_debug_log);

    let mut obs = CapsInfo::default();
    let pack = PackConfig::default();
    assert_eq!(effective_present_interval(&mut obs, &pack, 2), 1);
    assert_eq!(obs.stock_fps, 30);
    assert_eq!(obs.observed_game_interval, 2);

    assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
    assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_ne!(fnv1a64(b"kanso"), fnv1a64(b"nxkit"));
}

#[test]
fn upscaler_selection_and_rcas_attenuation() {
    let mut cfg = RuntimeConfig::default();
    assert_eq!(pass_select_upscaler(&cfg, true, true), UpscaleMode::Tensor3D);
    assert_eq!(pass_select_upscaler(&cfg, false, true), UpscaleMode::Fsr1);
    assert_eq!(pass_select_upscaler(&cfg, false, false), UpscaleMode::PixelSharp);

    assert_eq!(upscale_select_mode(&cfg, true, true, true, 1280, 720, 3840, 2160), UpscaleMode::Tensor3D);
    // Equal or downscale guard forces Off.
    assert_eq!(upscale_select_mode(&cfg, true, true, true, 3840, 2160, 3840, 2160), UpscaleMode::Off);
    // Quality preset bypasses swapchain upscaler.
    cfg.gfx_preset = GraphicsPreset::Quality;
    assert_eq!(upscale_select_mode(&cfg, true, true, true, 1280, 720, 3840, 2160), UpscaleMode::Off);

    cfg.gfx_preset = GraphicsPreset::Custom;
    cfg.custom_fsr_sharp = 0.5;
    assert!((rcas_attenuation(&cfg) - core::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
    cfg.custom_fsr_sharp = 0.0;
    assert_eq!(rcas_attenuation(&cfg), 1.0);
}

#[test]
fn calc_tex_extent_guards_and_scaling() {
    let mut cfg = RuntimeConfig::default();
    let base = TexExtentInput {
        width: 1280,
        height: 720,
        target: 1,
        levels: 1,
        layers: 1,
        is_window_tex: true,
        ..TexExtentInput::default()
    };

    // UHD + Auto without tensor -> 2.0x (2560x1440)
    assert_eq!(
        calc_tex_extent(&base, &cfg, 2160, false, false),
        TexExtentOutput { width: 2560, height: 1440, scaled: true }
    );
    // UHD + Auto with tensor -> 1.5x (1920x1080)
    assert_eq!(
        calc_tex_extent(&base, &cfg, 2160, true, false),
        TexExtentOutput { width: 1920, height: 1080, scaled: true }
    );
    // Quality UHD at 720p -> 3.0x (3840x2160)
    cfg.gfx_preset = GraphicsPreset::Quality;
    assert_eq!(
        calc_tex_extent(&base, &cfg, 2160, false, false),
        TexExtentOutput { width: 3840, height: 2160, scaled: true }
    );

    // Pin native / linear / compressed / non-RT / <640x360 stay unscaled.
    let mut small = base;
    small.width = 512;
    assert!(!calc_tex_extent(&small, &cfg, 2160, false, false).scaled);
    let mut lin = base;
    lin.is_linear = true;
    assert!(!calc_tex_extent(&lin, &cfg, 2160, false, false).scaled);
    let mut non_rt =
        TexExtentInput { width: 1280, height: 720, target: 1, levels: 1, layers: 1, ..TexExtentInput::default() };
    assert!(!calc_tex_extent(&non_rt, &cfg, 2160, false, false).scaled);
    non_rt.is_depth = true;
    assert!(calc_tex_extent(&non_rt, &cfg, 2160, false, false).scaled);
}

#[test]
fn a_title_file_is_looked_for_where_the_menu_writes_it_first() {
    let paths = title_file_paths("0100a3501946e000", "runtime.ini");
    // The menu writes `/kanso/<title id>/switch2/runtime.ini`.
    assert_eq!(paths[0], "sdmc:/kanso/0100a3501946e000/switch2/runtime.ini");
    assert_eq!(paths[1], "sdmc:/kanso/0100a3501946e000/runtime.ini");
}

#[test]
fn the_upscaler_the_menu_turns_off_is_off_in_the_loader() {
    // The lines the menu writes for "Off (Bilinear)".
    let mut cfg = RuntimeConfig::default();
    for line in ["fps_mode=60", "upscaler=off"] {
        parse_runtime_line(&mut cfg, line);
    }
    assert_eq!(cfg.custom_upscaler, CustomUpscaler::Bilinear);
    assert_eq!(pass_select_upscaler(&cfg, true, true), UpscaleMode::Off);
}

#[test]
fn a_title_set_to_handheld_is_told_handheld_also_when_the_console_is_docked() {
    let mut cfg = RuntimeConfig::default();
    // No setting: the game is told what the console reports.
    assert_eq!(operation_mode_for_game(&cfg, 0), 0);
    assert_eq!(operation_mode_for_game(&cfg, 1), 1);
    // The text the menu writes for "Handheld (720p, touch)".
    parse_runtime_text(&mut cfg, "fps_mode=stock\r\ndisplay_mode=handheld\n");
    assert_eq!(operation_mode_for_game(&cfg, 0), 0);
    assert_eq!(operation_mode_for_game(&cfg, 1), 0);
}

#[test]
fn the_language_the_menu_sets_for_a_title_is_read_and_auto_or_unknown_keeps_the_console_language() {
    let mut cfg = RuntimeConfig::default();
    assert_eq!(cfg.language, None);
    // The text the menu writes for "Language: Russian".
    parse_runtime_text(&mut cfg, "fps_mode=60\nlanguage=ru\n");
    assert_eq!(cfg.language, Some(11));
    parse_runtime_line(&mut cfg, "language=zh-Hans");
    assert_eq!(cfg.language, Some(14));
    parse_runtime_line(&mut cfg, "language=PT-br");
    assert_eq!(cfg.language, Some(15));
    parse_runtime_line(&mut cfg, "language=auto");
    assert_eq!(cfg.language, None);
    parse_runtime_line(&mut cfg, "language=en-US");
    parse_runtime_line(&mut cfg, "language=klingon");
    assert_eq!(cfg.language, None);

    for (i, code) in LANGUAGE_CODES.iter().enumerate() {
        assert_eq!(language_index(code), Some(i as u8));
    }
    assert_eq!(language_index(""), None);
}

#[test]
fn the_handheld_window_has_the_size_of_the_screen_also_without_a_shader_pack() {
    // A title without a pack: scale 1 and a 1280x720 picture. Measured on Super Mario Galaxy: a 1280x720
    // window was shown in the top left corner of the screen and the rest stayed black.
    let cfg = RuntimeConfig::default();
    let dims = compute_window_dims(&cfg);
    assert_eq!((dims.handheld_w, dims.handheld_h), (1920, 1080));

    // A pack with scale 2 gave this size before; it stays.
    let mut scaled = RuntimeConfig::default();
    scaled.pack.resolution_scale = 2.0;
    let dims = compute_window_dims(&scaled);
    assert_eq!((dims.handheld_w, dims.handheld_h), (1920, 1080));
}
