//! NX2Apple's desktop design language, shared across every Companion view.
//! Values follow NX2Apple/frontend/design-tokens/tokens.json: one cream accent,
//! Manrope, 36-point capsule controls and quiet grouped surfaces.

use std::sync::OnceLock;

use rune::{Color, Pixels, TextStyle};
use rune_kit::{
    ButtonMetrics, BySize, CheckboxColors, Elevation, Kit, PaletteFocus, PaletteSeed,
    ProgressMetrics, SegmentedMetrics, StateColors, SwitchLook,
};

pub const FONTS: &[&[u8]] = &[
    include_bytes!("../../../../assets/fonts/Manrope.ttf"),
    include_bytes!("../../../../assets/fonts/Manrope-Medium.ttf"),
    include_bytes!("../../../../assets/fonts/Manrope-SemiBold.ttf"),
    include_bytes!("../../../../assets/fonts/Manrope-ExtraBold.ttf"),
];

pub const PAGE_TITLE: TextStyle = TextStyle::new(24.0, 700.0).tracking(-0.5);
pub const BRAND: TextStyle = TextStyle::new(19.0, 700.0).tracking(-0.4);
pub const HEADLINE: TextStyle = TextStyle::new(14.0, 600.0).lh(20.0);
pub const BODY: TextStyle = TextStyle::new(13.0, 400.0).lh(20.0);
pub const BODY_STRONG: TextStyle = TextStyle::new(13.0, 600.0).lh(20.0);
pub const CAPTION: TextStyle = TextStyle::new(12.0, 400.0).lh(18.0);
pub const FOOTNOTE: TextStyle = TextStyle::new(11.0, 400.0).lh(16.0);
pub const CARD_RADIUS: f32 = 14.0;
pub const CONTENT_WIDTH: f32 = 960.0;

pub fn color(hex: &str) -> Color {
    rune::color::hex(hex).expect("valid Companion design token")
}

pub fn brand_icon() -> &'static Pixels {
    static ICON: OnceLock<Pixels> = OnceLock::new();
    ICON.get_or_init(|| {
        let rgba = image::load_from_memory(include_bytes!("../../../../assets/icon.jpg"))
            .expect("bundled Kanso icon must decode")
            .into_rgba8();
        Pixels::from_rgba(rgba.width(), rgba.height(), rgba.into_raw())
    })
}

fn status(hex: &str) -> StateColors {
    let fg = color(hex);
    StateColors {
        fg,
        icon: fg,
        bg: fg.alpha(0.08),
        border: fg.alpha(0.18),
    }
}

pub fn kanso_kit() -> Kit {
    let bg = color("#0E0E0F");
    let surface = color("#17171A");
    let raised = color("#202024");
    let cream = color("#FFF0D6");
    let primary = Color::WHITE.alpha(0.92);
    let secondary = Color::WHITE.alpha(0.62);
    let tertiary = Color::WHITE.alpha(0.42);
    let rule = Color::WHITE.alpha(0.11);
    let mut k = Kit::from_palette_focus(
        PaletteSeed {
            bg,
            fg: primary,
            accent: cream,
        },
        PaletteFocus::Accent,
    );
    let c = &mut k.c;
    c.page = bg;
    c.bg_base = bg;
    c.bg_deep = bg;
    c.layer_01 = surface;
    c.layer_02 = raised;
    c.layer_03 = raised;
    c.bg_contrast = cream;
    c.bg_accent = cream;
    c.bg_button_neutral = raised;
    c.bg_icon_button_contrast = cream;
    c.text_base = primary;
    c.std_text = primary;
    c.text_strong = primary;
    c.text_muted = secondary;
    c.text_weak = secondary;
    c.text_faint = tertiary;
    c.text_contrast = Color::BLACK;
    c.text_accent = cream;
    c.icon_base = secondary;
    c.icon_muted = secondary;
    c.icon_faint = tertiary;
    c.icon_contrast = Color::BLACK;
    c.icon_accent = cream;
    c.surface_base = surface;
    c.surface_weak = raised;
    c.surface_raised = raised;
    c.surface_raised_base = raised;
    c.surface_disabled = raised;
    c.surface_hover = raised;
    c.border_base = rule;
    c.border_muted = rule;
    c.border_weak = Color::WHITE.alpha(0.07);
    c.border_focus = cream;
    c.border_active = cream;
    c.border_strong = Color::WHITE.alpha(0.16);
    c.std_border = rule;
    c.std_icon = primary;
    c.hover = Color::WHITE.alpha(0.06);
    c.pressed = Color::WHITE.alpha(0.12);
    c.contrast_hover = Color::BLACK.alpha(0.04);
    c.contrast_pressed = Color::BLACK.alpha(0.10);
    c.success = status("#40D678");
    c.warning = status("#FFC73D");
    c.danger = status("#FF6B66");
    c.info = status("#FFF0D6");
    c.knob_on = Color::BLACK;
    k.elevation = Elevation::default();
    k.ring = None;
    // Kanso's utility UI responds immediately, without sliding or spring effects.
    k.motion.control = rune::Spring::NONE;
    k.motion.overlay = rune::Spring::NONE;
    k.motion.disclosure = rune::Spring::NONE;
    k.motion.hover = Some((rune::Anim::INSTANT, rune::Anim::INSTANT));
    k.motion.press = Some((rune::Anim::INSTANT, rune::Anim::INSTANT));
    k.ty.ui = BODY;
    k.ty.ui_medium = BODY_STRONG;
    k.ty.ui_compact = BODY;
    k.ty.body = BODY;
    k.ty.body_medium = BODY_STRONG;
    k.ty.text_small = BODY;
    k.ty.text_small_medium = BODY_STRONG;
    k.ty.text_xsmall = CAPTION;
    k.ty.text_xsmall_medium = CAPTION;
    k.ty.small = FOOTNOTE;
    k.ty.small_medium = FOOTNOTE;
    k.radius.sm = 4.0;
    k.radius.md = 8.0;
    k.radius.lg = CARD_RADIUS;
    k.radius.xl = 18.0;
    let button = |height, padding_x| ButtonMetrics {
        height,
        padding_x,
        radius: height / 2.0,
        icon: 16.0,
    };
    k.metrics.button = Some(BySize {
        mini: button(28.0, 10.0),
        small: button(32.0, 12.0),
        regular: button(36.0, 15.0),
        large: button(40.0, 20.0),
        extra_large: button(44.0, 24.0),
    });
    k.metrics.checkbox = Some(CheckboxColors {
        fill: cream,
        border: cream,
        mark: Color::BLACK,
    });
    k.metrics.switch_look = Some(SwitchLook::flat(&k));
    k.metrics.segmented = Some(SegmentedMetrics {
        height: 36.0,
        padding_x: 12.0,
        radius: 18.0,
        inset: 3.0,
        gap: 2.0,
    });
    k.metrics.progress = Some(ProgressMetrics {
        height: 4.0,
        border_width: 0.0,
        fill_radius: 2.0,
    });
    k
}

/// A separate kit lets the existing accessible segmented control use a cream pill.
pub fn segment_kit(k: &Kit) -> Kit {
    let mut segments = k.clone();
    segments.c.bg_base = k.c.bg_accent;
    segments.c.text_base = Color::BLACK;
    segments
}
