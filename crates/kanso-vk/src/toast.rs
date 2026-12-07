//! Software 5x7 toast, performance HUD, and live debug log rasterizer (`ovk_vk_toast.c`).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use crate::font5x7::glyph_columns;

pub const TOAST_W: usize = 620;
pub const TOAST_H: usize = 48;
pub const TOAST_CAP: usize = 4;

pub const HUD_W: usize = 480;
pub const HUD_H: usize = 48;
pub const HUD_HIST: usize = 48;

pub const LOG_W: usize = 1120;
pub const LOG_H: usize = 248;
pub const LOG_LINES: usize = 12;
pub const LOG_COLS: usize = 88;

pub const fn rgba_u32(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((b as u32) << 16) | ((g as u32) << 8) | (r as u32)
}

pub const fn accent_for_level(lvl: u8) -> u32 {
    match lvl {
        1 => rgba_u32(52, 211, 153, 255),
        2 => rgba_u32(251, 191, 36, 255),
        3 => rgba_u32(248, 113, 113, 255),
        _ => rgba_u32(56, 189, 248, 255),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_rect(fb: &mut [u32], bw: i32, bh: i32, x: i32, y: i32, w: i32, h: i32, col: u32) {
    if bw <= 0 || bh <= 0 || w <= 0 || h <= 0 {
        return;
    }
    let x0 = i64::from(x).max(0);
    let y0 = i64::from(y).max(0);
    let x1 = i64::from(x).saturating_add(i64::from(w)).min(i64::from(bw));
    let y1 = i64::from(y).saturating_add(i64::from(h)).min(i64::from(bh));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let bw_u = bw as usize;
    for j in y0..y1 {
        let row = (j as usize) * bw_u;
        for i in x0..x1 {
            let idx = row + (i as usize);
            if idx < fb.len() {
                fb[idx] = col;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_text_2x(
    fb: &mut [u32],
    bw: i32,
    bh: i32,
    mut x: i32,
    y: i32,
    text: &str,
    col: u32,
    max_x: i32,
) {
    for &b in text.as_bytes() {
        if i64::from(x) + 10 > i64::from(max_x) {
            break;
        }
        let cols = glyph_columns(b);
        for (cx, &bits) in cols.iter().enumerate() {
            for cy in 0..7 {
                if (bits & (1u8 << cy)) != 0 {
                    draw_rect(
                        fb,
                        bw,
                        bh,
                        x.saturating_add((cx as i32) * 2),
                        y.saturating_add(cy * 2),
                        2,
                        2,
                        col,
                    );
                }
            }
        }
        x = x.saturating_add(12);
    }
}

pub fn draw_card_frame(fb: &mut [u32], w: i32, h: i32, accent: u32, bar_w: i32) {
    let bg = rgba_u32(18, 23, 34, 255);
    let border = rgba_u32(52, 65, 90, 255);
    draw_rect(fb, w, h, 0, 0, w, h, bg);
    draw_rect(fb, w, h, 0, 0, w, 1, border);
    draw_rect(fb, w, h, 0, h - 1, w, 1, border);
    draw_rect(fb, w, h, 0, 0, 1, h, border);
    draw_rect(fb, w, h, w - 1, 0, 1, h, border);
    draw_rect(fb, w, h, 0, 0, bar_w, h, accent);
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToastMsg {
    pub text: String,
    pub frames: u32,
    pub accent: u8,
}

#[derive(Clone, Debug, Default)]
pub struct ToastQueue {
    queue: [Option<ToastMsg>; TOAST_CAP],
    head: usize,
    count: usize,
    current: ToastMsg,
    dirty: bool,
}

impl ToastQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn show(&mut self, text: &str, duration_frames: u32, accent: u8) {
        if text.is_empty() {
            return;
        }
        let truncated: String = text.chars().take(63).collect();
        let frames = if duration_frames > 0 { duration_frames } else { 180 };
        let msg = ToastMsg {
            text: truncated,
            frames,
            accent,
        };
        if self.current.frames == 0 || msg.text.starts_with("Compiling shaders") {
            self.current = msg;
            self.dirty = true;
        } else if self.current.text == msg.text {
            self.current.frames = msg.frames;
            self.current.accent = msg.accent;
            self.dirty = true;
        } else if self.count < TOAST_CAP {
            let tail = (self.head + self.count) % TOAST_CAP;
            self.queue[tail] = Some(msg);
            self.count += 1;
        }
    }

    /// Advances one frame; returns `(active_msg, upload_needed)`.
    pub fn step_frame(&mut self) -> (Option<ToastMsg>, bool) {
        if self.current.frames == 0 && self.count > 0 {
            if let Some(next) = self.queue[self.head].take() {
                self.current = next;
                self.head = (self.head + 1) % TOAST_CAP;
                self.count -= 1;
                self.dirty = true;
            }
        }
        if self.current.frames > 0 {
            let snapshot = self.current.clone();
            let upload = self.dirty;
            self.dirty = false;
            self.current.frames -= 1;
            (Some(snapshot), upload)
        } else {
            (None, false)
        }
    }

    pub fn clear(&mut self) {
        self.queue = Default::default();
        self.head = 0;
        self.count = 0;
        self.current.frames = 0;
        self.dirty = false;
    }
}

pub fn rasterize_toast(fb: &mut [u32], msg: &ToastMsg) {
    let w = TOAST_W as i32;
    let h = TOAST_H as i32;
    let accent = accent_for_level(msg.accent);
    draw_card_frame(fb, w, h, accent, 6);
    draw_text_2x(fb, w, h, 16, 17, "KANSO", accent, 82);
    draw_rect(fb, w, h, 84, 12, 2, h - 24, rgba_u32(52, 65, 90, 255));
    draw_text_2x(
        fb,
        w,
        h,
        96,
        17,
        &msg.text,
        rgba_u32(241, 245, 249, 255),
        w - 10,
    );
}

#[derive(Clone, Debug)]
pub struct HudState {
    pub text: String,
    pub hist: [f32; HUD_HIST],
    pub hist_pos: usize,
    pub level: u8,
    pub has_data: bool,
    pub dirty: bool,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            text: String::new(),
            hist: [0.0; HUD_HIST],
            hist_pos: 0,
            level: 0,
            has_data: false,
            dirty: false,
        }
    }
}

impl HudState {
    pub fn update(&mut self, fps: f64, dt_ms: f64, src_w: i32, src_h: i32, swap_w: u32, swap_h: u32) {
        self.text.clear();
        if swap_w > 0 && swap_h > 0 && (swap_w as i32 != src_w || swap_h as i32 != src_h) {
            let _ = write!(self.text, "{fps:.1} FPS {dt_ms:.1}ms {src_h}p>{swap_h}p");
        } else {
            let _ = write!(self.text, "{fps:.1} FPS {dt_ms:.1}ms {src_w}x{src_h}");
        }
        self.hist[self.hist_pos % HUD_HIST] = dt_ms as f32;
        self.hist_pos = (self.hist_pos + 1) % HUD_HIST;
        self.level = if fps >= 55.0 {
            0
        } else if fps >= 38.0 {
            1
        } else {
            2
        };
        self.has_data = true;
        self.dirty = true;
    }
}

pub fn rasterize_hud(fb: &mut [u32], hud: &HudState) {
    let w = HUD_W as i32;
    let h = HUD_H as i32;
    let accent = accent_for_level(if hud.level == 0 {
        1
    } else if hud.level == 1 {
        2
    } else {
        3
    });
    draw_card_frame(fb, w, h, accent, 4);
    draw_text_2x(
        fb,
        w,
        h,
        12,
        17,
        &hud.text,
        rgba_u32(241, 245, 249, 255),
        358,
    );
    draw_rect(
        fb,
        w,
        h,
        362,
        8,
        (HUD_HIST * 2 + 4) as i32,
        32,
        rgba_u32(12, 16, 24, 255),
    );
    for i in 0..HUD_HIST {
        let dt = hud.hist[(hud.hist_pos + i) % HUD_HIST];
        if dt <= 0.1 {
            continue;
        }
        let bh = ((dt * 0.85) as i32).clamp(2, 28);
        let col = if dt <= 18.0 {
            rgba_u32(52, 211, 153, 255)
        } else if dt <= 26.0 {
            rgba_u32(251, 191, 36, 255)
        } else {
            rgba_u32(248, 113, 113, 255)
        };
        draw_rect(fb, w, h, 364 + (i as i32) * 2, 38 - bh, 2, bh, col);
    }
}

pub fn log_line_color(s: &str) -> u32 {
    if s.contains("FAIL")
        || s.contains("ERR")
        || s.contains("STALL")
        || s.contains("OOM")
        || s.contains("crash")
        || s.contains("abort")
    {
        rgba_u32(248, 113, 113, 255)
    } else if s.contains("pipelines=") || s.contains("ready") || s.contains("saved") {
        rgba_u32(52, 211, 153, 255)
    } else {
        rgba_u32(226, 232, 240, 255)
    }
}

#[derive(Clone, Debug, Default)]
pub struct LogRing {
    ring: [String; LOG_LINES],
    head: usize,
    count: usize,
    pub dirty: bool,
}

impl LogRing {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, line: &str) {
        if line.is_empty() {
            return;
        }
        let mut tmp = String::new();
        for &b in line.as_bytes() {
            if b == b'\r' || b == b'\n' || tmp.len() >= LOG_COLS - 1 {
                break;
            }
            let ch = if (32..=126).contains(&b) { b as char } else { ' ' };
            tmp.push(ch);
        }
        let trimmed = tmp.trim_end_matches(' ');
        if trimmed.is_empty() {
            return;
        }
        self.ring[self.head] = String::from(trimmed);
        self.head = (self.head + 1) % LOG_LINES;
        if self.count < LOG_LINES {
            self.count += 1;
        }
        self.dirty = true;
    }

    pub fn snapshot(&self) -> Vec<String> {
        let start = (self.head + LOG_LINES - self.count) % LOG_LINES;
        let mut out = Vec::with_capacity(self.count);
        for i in 0..self.count {
            out.push(self.ring[(start + i) % LOG_LINES].clone());
        }
        out
    }
}

pub fn rasterize_log(fb: &mut [u32], lines: &[String]) {
    let w = LOG_W as i32;
    let h = LOG_H as i32;
    let accent = rgba_u32(56, 189, 248, 255);
    draw_card_frame(fb, w, h, accent, 4);
    draw_text_2x(fb, w, h, 14, 8, "KANSO LIVE LOG", accent, 260);
    draw_rect(fb, w, h, 10, 26, w - 20, 1, rgba_u32(52, 65, 90, 255));
    for (i, line) in lines.iter().take(LOG_LINES).enumerate() {
        draw_text_2x(
            fb,
            w,
            h,
            14,
            32 + (i as i32) * 18,
            line,
            log_line_color(line),
            w - 12,
        );
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OverlayBlitRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub fn overlay_blit_rect(
    surf_w: u32,
    surf_h: u32,
    swap_w: u32,
    swap_h: u32,
    align_right: bool,
    align_bottom: bool,
) -> Option<OverlayBlitRect> {
    if swap_w == 0 || swap_h == 0 || surf_w == 0 || surf_h == 0 {
        return None;
    }
    let sc = (swap_h as f32 / 1080.0).max(0.5);
    let margin = (24.0 * sc as f64) as i64;
    let mut dw = (surf_w as f64 * sc as f64) as i64;
    let mut dh = (surf_h as f64 * sc as f64) as i64;
    let sw = i64::from(swap_w);
    let sh = i64::from(swap_h);
    let mut dx = if align_right {
        sw - margin - dw
    } else {
        margin
    };
    if dx < 0 {
        dx = 0;
    }
    if dx.saturating_add(dw) > sw {
        dw = sw - dx;
    }
    let mut dy = if align_bottom {
        sh - margin - dh
    } else {
        margin
    };
    if dy < 0 {
        dy = 0;
    }
    if dy.saturating_add(dh) > sh {
        dh = sh - dy;
    }
    if dw <= 0 || dh <= 0 || dx >= sw || dy >= sh {
        None
    } else {
        Some(OverlayBlitRect {
            x: dx.min(i64::from(i32::MAX)) as i32,
            y: dy.min(i64::from(i32::MAX)) as i32,
            w: dw.min(i64::from(i32::MAX)) as i32,
            h: dh.min(i64::from(i32::MAX)) as i32,
        })
    }
}
