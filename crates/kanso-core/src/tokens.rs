//! Exact NX2Apple Design Tokens (from frontend/design-tokens/tokens.json & DS.Console).

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn rgba_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba_u8(r, g, b, 255)
    }

    pub const fn with_alpha(self, alpha: f32) -> Self {
        Self {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a * alpha,
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }
}

pub mod color {
    use super::Color;

    // #0E0E0F
    pub const BACKGROUND: Color = Color::rgb(0x0E, 0x0E, 0x0F);
    // #1A1A1C
    pub const SURFACE: Color = Color::rgb(0x1A, 0x1A, 0x1C);
    // #202023
    pub const SURFACE_RAISED: Color = Color::rgb(0x20, 0x20, 0x23);
    // #FFFFFF1A (~10%)
    pub const SEPARATOR: Color = Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x1A);

    // Text & symbols
    pub const TEXT_PRIMARY: Color = Color::rgba_u8(0xFF, 0xFF, 0xFF, 0xE6);
    pub const TEXT_SECONDARY: Color = Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x99);
    pub const TEXT_TERTIARY: Color = Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x66);
    pub const SYMBOL_DEFAULT: Color = TEXT_SECONDARY;

    // Cream accent (#FFF0D6) & black foreground
    pub const ACCENT: Color = Color::rgb(0xFF, 0xF0, 0xD6);
    pub const ACCENT_ON: Color = Color::rgb(0x00, 0x00, 0x00);

    // Semantic status
    pub const STATUS_READY: Color = Color::rgb(0x40, 0xD6, 0x78);
    pub const STATUS_WARNING: Color = Color::rgb(0xFF, 0xC7, 0x3D);
    pub const STATUS_ERROR: Color = Color::rgb(0xFF, 0x6B, 0x66);
    pub const STATUS_ERROR_FILL: Color = Color::rgb(0xD2, 0x3B, 0x36);
    pub const STATUS_ERROR_ON: Color = Color::rgb(0xFF, 0xFF, 0xFF);
    pub const STATUS_INFO: Color = ACCENT;
    pub const STATUS_SUCCESS: Color = STATUS_READY;

    // Glass pill surfaces matching NX2Apple ConsoleTopSurface & CoverFlow
    pub const GLASS_FILL: Color = Color::rgba_u8(0x26, 0x26, 0x29, 0xCC);
    pub const GLASS_FILL_STRONG: Color = Color::rgba_u8(0x30, 0x30, 0x34, 0xE0);
    pub const GLASS_BORDER: Color = Color::rgba_u8(0xFF, 0xFF, 0xFF, 0x22);
    pub const CHIP_DARK: Color = Color::rgba_u8(0x0E, 0x0E, 0x0F, 0xBE);
}

pub mod space {
    pub const XS: f32 = 8.0;
    pub const S: f32 = 12.0;
    pub const M: f32 = 16.0;
    pub const L: f32 = 24.0;
    pub const XL: f32 = 32.0;
    pub const XXL: f32 = 48.0;
    pub const GUTTER: f32 = 64.0;
    pub const HOME_INSET: f32 = 70.0;
}

pub mod radius {
    pub const CHIP: f32 = 6.0;
    pub const CONTROL: f32 = 18.0;
    pub const CARD: f32 = 12.0;
    pub const SHEET: f32 = 16.0;
    pub const CONSOLE_ROW: f32 = 16.0;
    pub const CONSOLE_CARD: f32 = 20.0;
    pub const CONSOLE_ART: f32 = 16.0;
}

/// Times of the screen that the menu shows while a game starts.
pub mod launch {
    /// Seconds the launch screen fades in from black, and out to black before the game starts.
    pub const FADE: f32 = 0.35;
    /// Seconds the launch screen stays for a game that an emulator or the game itself shows at once, so
    /// that the console logo can be seen.
    pub const HOLD: f32 = 2.6;
    /// Seconds the launch screen stays for a Switch title. The loader shows its own screen with the same
    /// logo while it loads the title, so the menu only fades in.
    pub const HOLD_TITLE: f32 = FADE;
}

pub mod console {
    // Typography sizes (Manrope, calibrated for 1920x1080 virtual canvas)
    pub const LARGE_TITLE_SIZE: f32 = 52.0;
    pub const TITLE_SIZE: f32 = 32.0;
    pub const HEADLINE_SIZE: f32 = 24.0;
    pub const BODY_SIZE: f32 = 20.0;
    pub const CALLOUT_SIZE: f32 = 17.0;
    pub const FOOTNOTE_SIZE: f32 = 15.0;

    // Controls
    pub const ROW_HEIGHT: f32 = 72.0;
    /// The console logo at the lower right of the cover flow and of the launch screen: the row it stands in
    /// (the row of the hint bar) and its text size.
    pub const MARK_ROW_FROM_BOTTOM: f32 = 76.0;
    pub const MARK_ROW_HEIGHT: f32 = 48.0;
    pub const MARK_SIZE: f32 = 34.0;
    /// Text size of the console logo beside the large title on the home screen.
    pub const MARK_TITLE_SIZE: f32 = 40.0;

    /// Row height on the handheld canvas (864 high): eleven settings rows end above the hint bar.
    pub const ROW_HEIGHT_COMPACT: f32 = 58.0;
    pub const SEGMENT_HEIGHT: f32 = 52.0;
    pub const TOP_BAR_HEIGHT: f32 = 52.0;
    pub const FOCUS_RING: f32 = 4.0;
    pub const VALUE_BAR: f32 = 4.0;
    pub const CONTENT_WIDTH: f32 = 860.0;
    pub const HINT_BAR_HEIGHT: f32 = 72.0;
    pub const FOCUS_SCALE: f32 = 1.04;
    pub const ART_COLUMN_SHARE: f32 = 0.45;
    pub const TILE_ASPECT: f32 = 1.8;

    // Motion durations (seconds)
    pub const MOTION_ROW: f32 = 0.14;
    pub const MOTION_ARTWORK: f32 = 0.20;
    pub const MOTION_TILE_GRID: f32 = 0.22;
}
