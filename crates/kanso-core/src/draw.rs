//! Retained-style draw primitives consumed by `kanso-gl`.

use alloc::string::String;
use alloc::vec::Vec;

use crate::font::FontWeight;
use crate::tokens::Color;

#[derive(Copy, Clone, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextureId(pub u32);

#[derive(Copy, Clone, Debug)]
pub enum GradientDir {
    Vertical,
    DiagonalTopLeftToBottomRight,
}

#[derive(Clone, Debug)]
pub enum DrawCmd {
    RoundedRect {
        rect: Rect,
        radius: f32,
        fill: Color,
        border_color: Color,
        border_width: f32,
    },
    LinearGradient {
        rect: Rect,
        radius: f32,
        top: Color,
        bottom: Color,
        dir: GradientDir,
    },
    ImageQuad {
        texture: TextureId,
        /// Perspective-projected 4 corners in screen space: TopLeft, TopRight, BottomRight, BottomLeft.
        corners: [(f32, f32); 4],
        /// Reciprocal clip W for perspective-correct interpolation (1.0 for flat quads).
        inv_w: [f32; 4],
        /// Quad bounding size for corner rounding in UV space.
        size: (f32, f32),
        radius: f32,
        opacity: f32,
        saturation: f32,
        brightness: f32,
        tint: Color,
    },
    BlurredBackdrop {
        texture: TextureId,
        rect: Rect,
        blur_amount: f32,
        darken: f32,
        opacity: f32,
    },
    Text {
        text: String,
        x: f32,
        y: f32,
        size: f32,
        tracking: f32,
        weight: FontWeight,
        color: Color,
        max_width: f32,
        max_lines: u16,
        align: TextAlign,
    },
    PushClip(Rect),
    PopClip,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Default)]
pub struct DrawList {
    pub width: f32,
    pub height: f32,
    pub cmds: Vec<DrawCmd>,
}

impl DrawList {
    pub fn clear(&mut self, width: f32, height: f32) {
        self.width = width;
        self.height = height;
        self.cmds.clear();
    }

    pub fn rect(&mut self, rect: Rect, radius: f32, fill: Color) {
        self.cmds.push(DrawCmd::RoundedRect {
            rect,
            radius,
            fill,
            border_color: Color::rgba_u8(0, 0, 0, 0),
            border_width: 0.0,
        });
    }

    pub fn stroked_rect(
        &mut self,
        rect: Rect,
        radius: f32,
        fill: Color,
        border_color: Color,
        border_width: f32,
    ) {
        self.cmds.push(DrawCmd::RoundedRect {
            rect,
            radius,
            fill,
            border_color,
            border_width,
        });
    }

    pub fn gradient(&mut self, rect: Rect, radius: f32, top: Color, bottom: Color, dir: GradientDir) {
        self.cmds.push(DrawCmd::LinearGradient {
            rect,
            radius,
            top,
            bottom,
            dir,
        });
    }

    pub fn image_flat(
        &mut self,
        texture: TextureId,
        rect: Rect,
        radius: f32,
        opacity: f32,
        saturation: f32,
        brightness: f32,
    ) {
        self.cmds.push(DrawCmd::ImageQuad {
            texture,
            corners: [
                (rect.x, rect.y),
                (rect.x + rect.w, rect.y),
                (rect.x + rect.w, rect.y + rect.h),
                (rect.x, rect.y + rect.h),
            ],
            inv_w: [1.0; 4],
            size: (rect.w, rect.h),
            radius,
            opacity,
            saturation,
            brightness,
            tint: Color::rgba_u8(255, 255, 255, 255),
        });
    }

    /// 3D Y-rotated perspective card around its center, matching SwiftUI's rotation3DEffect.
    #[allow(clippy::too_many_arguments)]
    pub fn image_perspective_y(
        &mut self,
        texture: TextureId,
        cx: f32,
        cy: f32,
        w: f32,
        h: f32,
        angle_deg: f32,
        perspective: f32,
        radius: f32,
        opacity: f32,
        saturation: f32,
        brightness: f32,
    ) {
        let rad = angle_deg * core::f32::consts::PI / 180.0;
        let cos_a = libm::cosf(rad);
        let sin_a = libm::sinf(rad);
        let hw = w * 0.5;
        let hh = h * 0.5;
        let focal = w.max(h) / perspective.max(0.05);

        let proj = |lx: f32, ly: f32| -> ((f32, f32), f32) {
            let rx = lx * cos_a;
            let rz = -lx * sin_a;
            let w_clip = (1.0 + rz / focal).max(0.25);
            let sx = cx + rx / w_clip;
            let sy = cy + ly / w_clip;
            ((sx, sy), 1.0 / w_clip)
        };

        let (p0, w0) = proj(-hw, -hh);
        let (p1, w1) = proj(hw, -hh);
        let (p2, w2) = proj(hw, hh);
        let (p3, w3) = proj(-hw, hh);

        self.cmds.push(DrawCmd::ImageQuad {
            texture,
            corners: [p0, p1, p2, p3],
            inv_w: [w0, w1, w2, w3],
            size: (w, h),
            radius,
            opacity,
            saturation,
            brightness,
            tint: Color::rgba_u8(255, 255, 255, 255),
        });
    }

    pub fn text(
        &mut self,
        text: impl Into<String>,
        x: f32,
        y: f32,
        size: f32,
        color: Color,
    ) {
        self.cmds.push(DrawCmd::Text {
            text: text.into(),
            x,
            y,
            size,
            tracking: 0.0,
            weight: default_weight_for_size(size),
            color,
            max_width: 0.0,
            max_lines: 1,
            align: TextAlign::Left,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text_box(
        &mut self,
        text: impl Into<String>,
        x: f32,
        y: f32,
        size: f32,
        tracking: f32,
        color: Color,
        max_width: f32,
        max_lines: u16,
        align: TextAlign,
    ) {
        self.cmds.push(DrawCmd::Text {
            text: text.into(),
            x,
            y,
            size,
            tracking,
            weight: default_weight_for_size(size),
            color,
            max_width,
            max_lines,
            align,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text_weighted(
        &mut self,
        text: impl Into<String>,
        x: f32,
        y: f32,
        size: f32,
        tracking: f32,
        weight: FontWeight,
        color: Color,
        max_width: f32,
        max_lines: u16,
        align: TextAlign,
    ) {
        self.cmds.push(DrawCmd::Text {
            text: text.into(),
            x,
            y,
            size,
            tracking,
            weight,
            color,
            max_width,
            max_lines,
            align,
        });
    }

    /// Translates foreground draw commands from `start_idx..` by `(dx, dy)` and scales
    /// opacity by `alpha`. Full-bleed backdrops/scrims fade cleanly without shifting edges,
    /// and text keeps its exact font size so the glyph cache stays hot.
    pub fn transform_range(&mut self, start_idx: usize, dx: f32, dy: f32, alpha: f32) {
        let start = start_idx.min(self.cmds.len());
        let alpha = alpha.clamp(0.0, 1.0);
        let w = self.width;
        let h = self.height;

        for cmd in &mut self.cmds[start..] {
            match cmd {
                DrawCmd::RoundedRect {
                    rect,
                    radius,
                    fill,
                    border_color,
                    ..
                } => {
                    let is_full_bleed = *radius == 0.0
                        && rect.x <= 0.5
                        && rect.y <= 0.5
                        && rect.w >= w - 1.0
                        && rect.h >= h - 1.0;
                    if !is_full_bleed {
                        rect.x += dx;
                        rect.y += dy;
                    }
                    *fill = fill.with_alpha(alpha);
                    *border_color = border_color.with_alpha(alpha);
                }
                DrawCmd::LinearGradient {
                    rect,
                    radius,
                    top,
                    bottom,
                    ..
                } => {
                    let is_full_width = *radius == 0.0 && rect.x <= 0.5 && rect.w >= w - 1.0;
                    if !is_full_width {
                        rect.x += dx;
                        rect.y += dy;
                    }
                    *top = top.with_alpha(alpha);
                    *bottom = bottom.with_alpha(alpha);
                }
                DrawCmd::ImageQuad {
                    corners,
                    radius,
                    opacity,
                    ..
                } => {
                    let is_full_width = *radius == 0.0
                        && corners[0].0 <= 0.5
                        && (corners[1].0 - corners[0].0) >= w - 1.0;
                    if !is_full_width {
                        for c in corners.iter_mut() {
                            c.0 += dx;
                            c.1 += dy;
                        }
                    }
                    *opacity *= alpha;
                }
                DrawCmd::BlurredBackdrop { opacity, .. } => {
                    *opacity *= alpha;
                }
                DrawCmd::Text { x, y, color, .. } => {
                    *x += dx;
                    *y += dy;
                    *color = color.with_alpha(alpha);
                }
                DrawCmd::PushClip(rect) => {
                    rect.x += dx;
                    rect.y += dy;
                }
                DrawCmd::PopClip => {}
            }
        }
    }
}

pub fn default_weight_for_size(size: f32) -> FontWeight {
    if size >= 30.0 {
        FontWeight::ExtraBold
    } else if size >= 19.5 {
        FontWeight::SemiBold
    } else {
        FontWeight::Medium
    }
}
