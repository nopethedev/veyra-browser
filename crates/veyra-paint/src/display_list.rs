//! A recorded frame: the drawing operations the painter issued, in order,
//! instead of the pixels they produce.
//!
//! A [`Canvas`](crate::Canvas) created with [`Canvas::recording`] appends one
//! [`DrawOp`] per primitive. A GPU renderer replays the list with the same
//! geometry and coverage rules as the software rasteriser, so the painter's
//! layout walking, clipping, text shaping and image decoding are shared by
//! both paths and only the pixel work moves.
//!
//! Every coordinate is in device pixels of the target the list was recorded
//! for, after the painter's scroll, offset and scale were applied.

use std::sync::Arc;

use veyra_common::{Color, ColorSpace, HueInterpolation, Rect};
use veyra_css::values::GradientPaintStop;

use crate::fonts::Glyph;
use crate::images::Image;

#[derive(Clone, Debug, Default)]
pub struct DisplayList {
    pub width: usize,
    pub height: usize,
    pub ops: Vec<DrawOp>,
}

/// Where a composited layer's pixels come from.
#[derive(Clone, Debug)]
pub enum LayerSource {
    /// A recorded sub-list, rendered into its own transparent target first.
    List(Arc<DisplayList>),
    /// Pixels the software rasteriser produced (straight alpha), for the few
    /// effects that need per-pixel CPU work, such as `background-clip: text`.
    Pixels(Arc<Image>),
}

#[derive(Clone, Debug)]
pub enum DrawOp {
    /// Every pixel becomes `color` (no blending).
    Fill(Color),
    /// `Canvas::fill_rect`; `r` is already intersected with the clip.
    Rect { r: Rect, color: Color },
    /// `Canvas::fill_round_rect` with `radius > 0.5` (already clamped).
    RoundRect { r: Rect, radius: f32, color: Color, clip: Rect },
    /// `Canvas::stroke_round_rect` (radius already clamped).
    StrokeRoundRect { r: Rect, radius: f32, width: f32, color: Color, clip: Rect },
    Circle { cx: f32, cy: f32, radius: f32, color: Color, clip: Rect },
    Line { x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Color, clip: Rect },
    /// `Canvas::fill_gradient`; `stops` are sorted and span 0..=1.
    Gradient { r: Rect, angle_deg: f32, stops: Arc<[(f32, Color)]>, clip: Rect, radius: f32 },
    /// `Canvas::fill_gradient_style`: kind 0 linear, 1 radial, 2 conic; params are
    /// `[dir.x, dir.y, half, 0]`, `[cx, cy, rx, ry]` or `[cx, cy, from_rad, 0]`.
    CssGradient {
        r: Rect,
        kind: u8,
        params: [f32; 4],
        stops: Arc<[GradientPaintStop]>,
        space: ColorSpace,
        hue: HueInterpolation,
        repeating: bool,
        first: f32,
        period: f32,
        clip: Rect,
        radius: f32,
    },
    Image { image: Arc<Image>, dst: Rect, clip: Rect, radius: f32, opacity: f32, smooth: bool },
    Glyph { glyph: Arc<Glyph>, x: i32, y: i32, color: Color, clip: Rect, opacity: f32 },
    /// `Canvas::composite`: nearest-neighbour mapping of the source onto `dst`.
    Layer { source: LayerSource, width: usize, height: usize, dst: Rect, opacity: f32, clip: Rect },
    /// A layer drawn through an affine map from device pixel centres to
    /// layer pixels (CSS transforms). Only pixels whose centre lies inside
    /// `area` are written.
    TransformedLayer {
        source: LayerSource,
        width: usize,
        height: usize,
        /// `u = m[0]*x + m[1]*y + m[2]`, `v = m[3]*x + m[4]*y + m[5]`.
        map: [f32; 6],
        area: Rect,
        opacity: f32,
    },
}

impl DisplayList {
    pub fn new(width: usize, height: usize) -> DisplayList {
        DisplayList { width: width.max(1), height: height.max(1), ops: Vec::new() }
    }

    /// Number of operations, counting those inside layers.
    pub fn len_deep(&self) -> usize {
        self.ops
            .iter()
            .map(|op| match op {
                DrawOp::Layer { source: LayerSource::List(l), .. }
                | DrawOp::TransformedLayer { source: LayerSource::List(l), .. } => 1 + l.len_deep(),
                _ => 1,
            })
            .sum()
    }
}
