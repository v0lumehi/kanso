#![allow(dead_code)]

use core::sync::atomic::{AtomicBool, Ordering};

use kanso_vk::font5x7::FONT_5X7;

use crate::ffi_switch::{
    framebufferBegin, framebufferClose, framebufferCreate, framebufferEnd, framebufferMakeLinear,
    nwindowGetDefault, r_failed, rgba8_maxalpha, Framebuffer, PIXEL_FORMAT_RGBA_8888,
};
use crate::prof::SpinLock;

const SPLASH_W: usize = 1280;
const SPLASH_H: usize = 720;

/// The console logos as greyscale pictures (PGM, type P5): the grey value is how much white a pixel gets.
/// Made from `assets/logos/switch1.png` and `switch2.png`; `THIRD_PARTY.md` has the sources.
static LOGO_SWITCH1: &[u8] = include_bytes!("../../../assets/logos/loader/switch1.pgm");
static LOGO_SWITCH2: &[u8] = include_bytes!("../../../assets/logos/loader/switch2.pgm");

/// Where the logo stands, as on the menu's launch screen: its right edge and its vertical middle.
const LOGO_RIGHT: i32 = 1227;
const LOGO_MID_Y: i32 = 677;

/// The status line: its left edge (the logo's distance from the right edge) and the size of a font pixel.
const STATUS_LEFT: i32 = SPLASH_W as i32 - LOGO_RIGHT;
const STATUS_SCALE: i32 = 2;

struct SplashState {
    fb: Framebuffer,
    logo: &'static [u8],
}

/// Width, height and pixels of a binary PGM picture with 8 bits for each pixel.
fn parse_pgm(pgm: &[u8]) -> Option<(usize, usize, &[u8])> {
    let mut pos = 0usize;
    let field = |pos: &mut usize| -> Option<&[u8]> {
        while pgm.get(*pos)?.is_ascii_whitespace() {
            *pos += 1;
        }
        let start = *pos;
        while !pgm.get(*pos)?.is_ascii_whitespace() {
            *pos += 1;
        }
        Some(&pgm[start..*pos])
    };
    let num = |f: &[u8]| core::str::from_utf8(f).ok()?.parse::<usize>().ok();
    if field(&mut pos)? != b"P5" {
        return None;
    }
    let w = num(field(&mut pos)?)?;
    let h = num(field(&mut pos)?)?;
    if num(field(&mut pos)?)? != 255 {
        return None;
    }
    let px = pgm.get(pos + 1..)?;
    (w > 0 && h > 0 && px.len() >= w.checked_mul(h)?).then_some((w, h, px))
}

/// Draws the logo in white on the black screen, its right edge at `LOGO_RIGHT`.
unsafe fn draw_logo(buf: *mut u32, stride_px: usize, logo: &[u8]) {
    let Some((w, h, px)) = parse_pgm(logo) else {
        return;
    };
    let x0 = LOGO_RIGHT - w as i32;
    let y0 = LOGO_MID_Y - (h as i32) / 2;
    if x0 < 0 || y0 < 0 || LOGO_RIGHT as usize > SPLASH_W || y0 as usize + h > SPLASH_H {
        return;
    }
    for row in 0..h {
        let row_ptr = buf.add((y0 as usize + row) * stride_px + x0 as usize);
        for col in 0..w {
            let a = px[row * w + col];
            *row_ptr.add(col) = rgba8_maxalpha(a, a, a);
        }
    }
}

unsafe impl Send for SplashState {}

static SPLASH: SpinLock<Option<SplashState>> = SpinLock::new_ranked(None, "SPLASH", 35);
static SPLASH_ACTIVE: AtomicBool = AtomicBool::new(false);

fn glyph_cols(ch: u8) -> &'static [u8; 5] {
    if (32..=126).contains(&ch) {
        &FONT_5X7[(ch - 32) as usize]
    } else {
        &FONT_5X7[0]
    }
}

unsafe fn fill_rect(buf: *mut u32, stride_px: usize, x: i32, y: i32, w: i32, h: i32, color: u32) {
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = (x + w).min(SPLASH_W as i32).max(0) as usize;
    let y1 = (y + h).min(SPLASH_H as i32).max(0) as usize;
    for row in y0..y1 {
        let row_ptr = buf.add(row * stride_px);
        for col in x0..x1 {
            *row_ptr.add(col) = color;
        }
    }
}

unsafe fn draw_text_scaled(
    buf: *mut u32,
    stride_px: usize,
    mut x: i32,
    y: i32,
    text: &[u8],
    scale: i32,
    color: u32,
) {
    for &b in text {
        if b == 0 {
            break;
        }
        let cols = glyph_cols(b);
        for (cx, &col_bits) in cols.iter().enumerate() {
            for ry in 0..7i32 {
                if (col_bits & (1 << ry)) != 0 {
                    fill_rect(
                        buf,
                        stride_px,
                        x + (cx as i32) * scale,
                        y + ry * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
        x += 6 * scale;
    }
}

unsafe fn render_frame(st: &mut SplashState, status: &str) {
    let mut stride_bytes = 0u32;
    let raw = framebufferBegin(&mut st.fb, &mut stride_bytes);
    if raw.is_null() {
        return;
    }
    let stride_px = (stride_bytes as usize / 4).max(SPLASH_W);
    let px = raw as *mut u32;

    // Black with the console logo, as the menu's launch screen: the one goes over into the other.
    let bg = rgba8_maxalpha(0x00, 0x00, 0x00);
    let dim = rgba8_maxalpha(0x9A, 0x9A, 0x9A);
    fill_rect(px, stride_px, 0, 0, SPLASH_W as i32, SPLASH_H as i32, bg);

    // What the loader does now, small at the lower left on the line of the logo.
    let sb = status.as_bytes();
    if !sb.is_empty() {
        let y = LOGO_MID_Y - (7 * STATUS_SCALE) / 2;
        draw_text_scaled(px, stride_px, STATUS_LEFT, y, sb, STATUS_SCALE, dim);
    }

    draw_logo(px, stride_px, st.logo);

    framebufferEnd(&mut st.fb);
}

/// Shows the loading screen. `switch2` selects the console logo at the lower right.
pub fn show(switch2: bool, status: &str) {
    unsafe {
        let mut g = SPLASH.lock();
        if g.is_none() {
            let win = nwindowGetDefault();
            if win.is_null() {
                return;
            }
            let mut fb = Framebuffer::default();
            if r_failed(framebufferCreate(
                &mut fb,
                win,
                SPLASH_W as u32,
                SPLASH_H as u32,
                PIXEL_FORMAT_RGBA_8888,
                2,
            )) {
                return;
            }
            if r_failed(framebufferMakeLinear(&mut fb)) {
                framebufferClose(&mut fb);
                return;
            }
            *g = Some(SplashState {
                fb,
                logo: if switch2 { LOGO_SWITCH2 } else { LOGO_SWITCH1 },
            });
            SPLASH_ACTIVE.store(true, Ordering::Release);
        }
        if let Some(ref mut st) = *g {
            render_frame(st, status);
        }
    }
}

/// Shows a new status line. The screen has no progress bar: `_pct` is the share of the work that is done,
/// which the callers know and the screen does not show.
pub fn update(status: &str, _pct: i32) {
    unsafe {
        if !SPLASH_ACTIVE.load(Ordering::Acquire) {
            return;
        }
        let mut g = SPLASH.lock();
        if let Some(ref mut st) = *g {
            render_frame(st, status);
        }
    }
}

pub fn close() {
    unsafe {
        if !SPLASH_ACTIVE.swap(false, Ordering::AcqRel) {
            return;
        }
        let mut g = SPLASH.lock();
        if let Some(mut st) = g.take() {
            framebufferClose(&mut st.fb);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_pgm, LOGO_MID_Y, LOGO_RIGHT, LOGO_SWITCH1, LOGO_SWITCH2, SPLASH_H, SPLASH_W};

    #[test]
    fn both_logos_parse_and_fit_on_the_screen() {
        for logo in [LOGO_SWITCH1, LOGO_SWITCH2] {
            let (w, h, px) = parse_pgm(logo).expect("a P5 picture");
            assert_eq!(px.len(), w * h);
            assert!(px.iter().any(|&a| a > 200), "the logo has white pixels");
            assert!(LOGO_RIGHT as usize <= SPLASH_W && w < LOGO_RIGHT as usize);
            assert!(LOGO_MID_Y as usize + h / 2 < SPLASH_H);
        }
    }

    #[test]
    fn a_picture_with_missing_pixels_is_refused() {
        assert!(parse_pgm(b"P5\n4 4\n255\n1234").is_none());
        assert!(parse_pgm(b"P6\n1 1\n255\n1").is_none());
        assert_eq!(parse_pgm(b"P5\n2 1\n255\nab"), Some((2, 1, &b"ab"[..])));
    }
}
