//! Canvas 2D: a real software-backed drawing surface.
//!
//! The context keeps the Canvas2D state (styles, transforms, path) and
//! rasterises each operation into a `veyra_paint::Canvas`. The backing pixels
//! are handed to layout painting through `DomState::canvas_images`, so a
//! `<canvas>` is composited at its layout position like an image.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use veyra_common::{Color, Rect};
use veyra_js::value::{array_values, define, define_accessor};
use veyra_js::{Interp, JsError, Value};
use veyra_layout::FontSpec;
use veyra_paint::canvas::{sample_stops, Canvas};
use veyra_paint::fonts::{FontSystem, Glyph};
use veyra_paint::images::Image;

use crate::bindings::{arg, node_of};
use crate::state::DomState;

#[derive(Clone)]
enum Paint {
    Color(Color),
    Gradient(Gradient),
    Pattern(PatternPaint),
}

#[derive(Clone)]
struct PatternPaint {
    image: Arc<Image>,
    /// 0 both axes, 1 x only, 2 y only, 3 no repetition.
    repeat: u8,
}

#[derive(Clone)]
struct Gradient {
    kind: u8,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    r0: f32,
    r1: f32,
    stops: Vec<(f32, Color)>,
}

#[derive(Clone)]
struct SubPath {
    points: Vec<(f32, f32)>,
    closed: bool,
}

#[derive(Clone)]
struct CtxState {
    fill: Paint,
    stroke: Paint,
    fill_css: Value,
    stroke_css: Value,
    alpha: f32,
    line_width: f32,
    line_cap: String,
    line_join: String,
    miter_limit: f32,
    line_dash: Vec<f32>,
    line_dash_offset: f32,
    composite: String,
    shadow_color: Color,
    shadow_color_css: Value,
    shadow_blur: f32,
    shadow_offset_x: f32,
    shadow_offset_y: f32,
    /// Per-pixel clip coverage, 0 or 255, in device pixels. `None` means the
    /// full backing store is visible. Saved/restored with the context state.
    clip: Option<Arc<Vec<u8>>>,
    font: String,
    text_align: String,
    text_baseline: String,
    /// A CSS filter list applied to each drawing operation, as in
    /// `CanvasRenderingContext2D.filter`.
    filter: String,
    transform: [f32; 6],
}

impl CtxState {
    fn new() -> CtxState {
        let black = Color::rgb(0, 0, 0);
        CtxState {
            fill: Paint::Color(black),
            stroke: Paint::Color(black),
            fill_css: Value::string("#000000"),
            stroke_css: Value::string("#000000"),
            alpha: 1.0,
            line_width: 1.0,
            line_cap: "butt".into(),
            line_join: "miter".into(),
            miter_limit: 10.0,
            line_dash: Vec::new(),
            line_dash_offset: 0.0,
            composite: "source-over".into(),
            shadow_color: Color::TRANSPARENT,
            shadow_color_css: Value::string("rgba(0, 0, 0, 0)"),
            shadow_blur: 0.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            clip: None,
            font: "10px sans-serif".into(),
            text_align: "start".into(),
            text_baseline: "alphabetic".into(),
            filter: "none".into(),
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }
}

pub struct CanvasSurface {
    canvas: Canvas,
    state: CtxState,
    stack: Vec<CtxState>,
    path: Vec<SubPath>,
    patterns: HashMap<u32, PatternPaint>,
    next_pattern: u32,
    width: usize,
    height: usize,
}

impl CanvasSurface {
    pub fn new(width: usize, height: usize) -> CanvasSurface {
        CanvasSurface {
            canvas: Canvas::transparent(width, height),
            state: CtxState::new(),
            stack: Vec::new(),
            path: Vec::new(),
            patterns: HashMap::new(),
            next_pattern: 1,
            width,
            height,
        }
    }

    fn map(&self, x: f32, y: f32) -> (f32, f32) {
        let m = self.state.transform;
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }

    fn clip(&self) -> Rect {
        self.canvas.bounds()
    }

    /// Applies the active clip mask and composite operator to one pixel.
    /// Shapes keep their source-over path through `Canvas::blend`; only the
    /// comparatively rare non-default modes walk the straight-alpha maths.
    fn blend(&mut self, x: i32, y: i32, color: Color, coverage: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let mut cov = coverage.clamp(0.0, 1.0);
        if let Some(mask) = &self.state.clip {
            let m = mask[y as usize * self.width + x as usize] as f32 / 255.0;
            cov *= m;
        }
        if cov <= 0.0 {
            return;
        }
        match self.state.composite.as_str() {
            "destination-out" => {
                let i = (y as usize * self.width + x as usize) * 4;
                let dst_a = self.canvas.pixels[i + 3] as f32 / 255.0;
                self.canvas.pixels[i + 3] =
                    ((dst_a * (1.0 - cov * color.a as f32 / 255.0)) * 255.0).round() as u8;
            }
            "multiply" | "lighter" => {
                let i = (y as usize * self.width + x as usize) * 4;
                let sa = cov * color.a as f32 / 255.0;
                let da = self.canvas.pixels[i + 3] as f32 / 255.0;
                let out_a = if self.state.composite == "lighter" {
                    (sa + da).min(1.0)
                } else {
                    sa + da - sa * da
                };
                if out_a <= 0.0 {
                    self.canvas.pixels[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                    return;
                }
                for k in 0..3 {
                    let s = [color.r, color.g, color.b][k] as f32 / 255.0;
                    let d = self.canvas.pixels[i + k] as f32 / 255.0;
                    let co = if self.state.composite == "lighter" {
                        s * sa + d * da
                    } else {
                        sa * (1.0 - da) * s + sa * da * (s * d) + (1.0 - sa) * da * d
                    };
                    self.canvas.pixels[i + k] = ((co / out_a) * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                self.canvas.pixels[i + 3] = (out_a * 255.0).round() as u8;
            }
            _ => self.canvas.blend(x, y, color, cov),
        }
    }

    /// Snapshot before a drawing operation when a clip is active; the wrapper
    /// restores everything outside the mask afterwards. This keeps clipping
    /// independent of each primitive's own rasterisation path (strokes,
    /// images and glyphs included) without cloning for the unclipped case.
    fn snapshot_clip(&self) -> Option<Vec<u8>> {
        self.state.clip.as_ref().map(|_| self.canvas.pixels.clone())
    }

    fn restore_outside_clip(&mut self, before: Option<Vec<u8>>) {
        let (Some(before), Some(mask)) = (before, self.state.clip.clone()) else { return };
        for (i, m) in mask.iter().enumerate() {
            if *m == 0 {
                let at = i * 4;
                self.canvas.pixels[at..at + 4].copy_from_slice(&before[at..at + 4]);
            }
        }
    }

    fn path_contains(path: &[SubPath], px: f32, py: f32, evenodd: bool) -> bool {
        let mut winding = 0i32;
        let mut crossings = 0i32;
        for sub in path {
            let pts = &sub.points;
            if pts.len() < 3 {
                continue;
            }
            let n = pts.len();
            for i in 0..n {
                let (ax, ay) = pts[i];
                let (bx, by) = pts[(i + 1) % n];
                if (ay <= py && by > py) || (by <= py && ay > py) {
                    let t = (py - ay) / (by - ay);
                    let ix = ax + t * (bx - ax);
                    if ix > px {
                        crossings += 1;
                        if by > ay {
                            winding += 1;
                        } else {
                            winding -= 1;
                        }
                    }
                }
            }
        }
        if evenodd { crossings % 2 != 0 } else { winding != 0 }
    }

    fn clip_path(&mut self, evenodd: bool) {
        if self.path.is_empty() {
            return;
        }
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for sub in &self.path {
            for p in &sub.points {
                min_x = min_x.min(p.0);
                min_y = min_y.min(p.1);
                max_x = max_x.max(p.0);
                max_y = max_y.max(p.1);
            }
        }
        let (x0, x1) = ((min_x.floor() as i32).max(0), (max_x.ceil() as i32).min(self.width as i32));
        let (y0, y1) = ((min_y.floor() as i32).max(0), (max_y.ceil() as i32).min(self.height as i32));
        let mut mask = vec![0u8; self.width * self.height];
        for y in y0..y1 {
            for x in x0..x1 {
                if Self::path_contains(&self.path, x as f32 + 0.5, y as f32 + 0.5, evenodd) {
                    mask[y as usize * self.width + x as usize] = 255;
                }
            }
        }
        if let Some(old) = &self.state.clip {
            for (i, m) in mask.iter_mut().enumerate() {
                *m = (*m).min(old[i]);
            }
        }
        self.state.clip = Some(Arc::new(mask));
    }


    fn paint_shadow(&mut self, evenodd: bool, alpha: f32) {
        if self.state.shadow_color.a == 0 {
            return;
        }
        let blur = self.state.shadow_blur.max(0.0);
        if blur == 0.0 && self.state.shadow_offset_x == 0.0 && self.state.shadow_offset_y == 0.0 {
            return;
        }
        let mut mask = vec![0.0f32; self.width * self.height];
        for y in 0..self.height {
            for x in 0..self.width {
                if Self::path_contains(&self.path, x as f32 + 0.5, y as f32 + 0.5, evenodd) {
                    mask[y * self.width + x] = 1.0;
                }
            }
        }
        veyra_paint::blur::box_blur_alpha(&mut mask, self.width, self.height, (blur * 0.5).round() as i32);
        let ox = self.state.shadow_offset_x.round() as i32;
        let oy = self.state.shadow_offset_y.round() as i32;
        let color = self.state.shadow_color;
        for y in 0..self.height as i32 {
            for x in 0..self.width as i32 {
                let cov = mask[y as usize * self.width + x as usize];
                if cov > 0.0 {
                    self.blend(x + ox, y + oy, color, cov * alpha);
                }
            }
        }
    }

    fn stroke_dashed(&mut self, paint: &Paint, width: f32, alpha: f32, path: &[SubPath]) {
        let pattern: Vec<f32> = self.state.line_dash.iter().copied().filter(|v| *v > 0.0).collect();
        if pattern.is_empty() {
            return;
        }
        let clip = self.clip();
        let mut phase = self.state.line_dash_offset.rem_euclid(pattern.iter().sum::<f32>().max(0.001));
        let mut index = 0usize;
        while phase >= pattern[index] {
            phase -= pattern[index];
            index = (index + 1) % pattern.len();
        }
        for sub in path {
            for pair in sub.points.windows(2) {
                let (x0, y0) = pair[0];
                let (x1, y1) = pair[1];
                let dx = x1 - x0;
                let dy = y1 - y0;
                let len = (dx * dx + dy * dy).sqrt();
                if len <= 0.0001 {
                    continue;
                }
                let (ux, uy) = (dx / len, dy / len);
                let mut t = 0.0f32;
                while t < len {
                    let remaining = pattern[index] - phase;
                    let take = remaining.min(len - t);
                    if index % 2 == 0 {
                        let mut color = self.paint_color(paint, x0 + ux * t, y0 + uy * t);
                        color.a = (color.a as f32 * alpha) as u8;
                        self.canvas.draw_line(
                            x0 + ux * t, y0 + uy * t,
                            x0 + ux * (t + take), y0 + uy * (t + take),
                            width, color, clip,
                        );
                    }
                    t += take;
                    phase = 0.0;
                    index = (index + 1) % pattern.len();
                }
            }
        }
    }

    fn paint_color(&self, paint: &Paint, x: f32, y: f32) -> Color {
        match paint {
            Paint::Color(c) => *c,
            Paint::Pattern(p) => {
                let iw = p.image.width as f32;
                let ih = p.image.height as f32;
                if iw <= 0.0 || ih <= 0.0 {
                    return Color::TRANSPARENT;
                }
                let inside = match p.repeat {
                    1 => y >= 0.0 && y < ih,
                    2 => x >= 0.0 && x < iw,
                    3 => x >= 0.0 && x < iw && y >= 0.0 && y < ih,
                    _ => true,
                };
                if !inside {
                    return Color::TRANSPARENT;
                }
                let u = if p.repeat == 2 { x } else { x.rem_euclid(iw) };
                let v = if p.repeat == 1 { y } else { y.rem_euclid(ih) };
                p.image.sample_bilinear(u, v)
            }
            Paint::Gradient(g) => {
                let t = match g.kind {
                    0 => {
                        let dx = g.x1 - g.x0;
                        let dy = g.y1 - g.y0;
                        let len2 = dx * dx + dy * dy;
                        if len2 <= 0.0001 {
                            0.0
                        } else {
                            ((x - g.x0) * dx + (y - g.y0) * dy) / len2
                        }
                    }
                    _ => {
                        let d = ((x - g.x0).powi(2) + (y - g.y0).powi(2)).sqrt();
                        let span = (g.r1 - g.r0).max(0.0001);
                        (d - g.r0) / span
                    }
                }
                .clamp(0.0, 1.0);
                sample_stops(&g.stops, t)
            }
        }
    }

    fn fill_polygons(&mut self, evenodd: bool, paint: &Paint, alpha: f32) {
        if self.path.is_empty() {
            return;
        }
        self.paint_shadow(evenodd, alpha);
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for sub in &self.path {
            for p in &sub.points {
                min_x = min_x.min(p.0);
                min_y = min_y.min(p.1);
                max_x = max_x.max(p.0);
                max_y = max_y.max(p.1);
            }
        }
        if min_x > max_x {
            return;
        }
        let clip = self.clip();
        let x0 = (min_x.floor() as i32).max(clip.x as i32);
        let x1 = (max_x.ceil() as i32).min(clip.right() as i32);
        let y0 = (min_y.floor() as i32).max(clip.y as i32);
        let y1 = (max_y.ceil() as i32).min(clip.bottom() as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let mut winding = 0i32;
                let mut crossings = 0i32;
                for sub in &self.path {
                    let pts = &sub.points;
                    if pts.len() < 3 {
                        continue;
                    }
                    let n = pts.len();
                    for i in 0..n {
                        let (ax, ay) = pts[i];
                        let (bx, by) = pts[(i + 1) % n];
                        if (ay <= py && by > py) || (by <= py && ay > py) {
                            let t = (py - ay) / (by - ay);
                            let ix = ax + t * (bx - ax);
                            if ix > px {
                                crossings += 1;
                                if by > ay {
                                    winding += 1;
                                } else {
                                    winding -= 1;
                                }
                            }
                        }
                    }
                }
                let inside = if evenodd {
                    crossings % 2 != 0
                } else {
                    winding != 0
                };
                if inside {
                    let color = self.paint_color(paint, px, py);
                    self.blend(x, y, color, alpha);
                }
            }
        }
    }

    fn stroke_path(&mut self, paint: &Paint, width: f32, alpha: f32) {
        let clip = self.clip();
        let line_width = width.max(0.1);
        let radius = line_width / 2.0;
        let cap = self.state.line_cap.clone();
        let join = self.state.line_join.clone();
        let miter_limit = self.state.miter_limit.max(1.0);
        let path = self.path.clone();
        if !self.state.line_dash.is_empty() {
            self.stroke_dashed(paint, line_width, alpha, &path);
            return;
        }
        for sub in &path {
            let pts = &sub.points;
            if pts.len() < 2 {
                continue;
            }
            for i in 0..pts.len() - 1 {
                let mut c = self.paint_color(paint, pts[i].0, pts[i].1);
                c.a = (c.a as f32 * alpha) as u8;
                self.canvas
                    .draw_line(pts[i].0, pts[i].1, pts[i + 1].0, pts[i + 1].1, line_width, c, clip);
            }
            if sub.closed {
                let a = pts[pts.len() - 1];
                let b = pts[0];
                let mut c = self.paint_color(paint, a.0, a.1);
                c.a = (c.a as f32 * alpha) as u8;
                self.canvas.draw_line(a.0, a.1, b.0, b.1, line_width, c, clip);
                for i in 0..pts.len() {
                    let prev = pts[(i + pts.len() - 1) % pts.len()];
                    let next = pts[(i + 1) % pts.len()];
                    self.stroke_join(prev, pts[i], next, paint, radius, &join, miter_limit, alpha);
                }
            } else {
                for i in 1..pts.len() - 1 {
                    self.stroke_join(pts[i - 1], pts[i], pts[i + 1], paint, radius, &join, miter_limit, alpha);
                }
                let first = pts[0];
                let second = pts[1];
                self.stroke_cap(first, first.0 - second.0, first.1 - second.1, paint, radius, &cap, alpha);
                let last = pts[pts.len() - 1];
                let before = pts[pts.len() - 2];
                self.stroke_cap(last, last.0 - before.0, last.1 - before.1, paint, radius, &cap, alpha);
            }
        }
    }

    fn stroke_cap(&mut self, at: (f32, f32), dx: f32, dy: f32, paint: &Paint, r: f32, cap: &str, alpha: f32) {
        let len = (dx * dx + dy * dy).sqrt();
        if cap == "round" {
            self.fill_disc(at.0, at.1, r, paint, alpha);
        } else if cap == "square" && len > 0.0001 {
            let (dx, dy) = (dx / len, dy / len);
            let (nx, ny) = (-dy, dx);
            let p0 = at;
            let p1 = (at.0 + nx * r, at.1 + ny * r);
            let p2 = (at.0 + dx * r + nx * r, at.1 + dy * r + ny * r);
            let p3 = (at.0 + dx * r, at.1 + dy * r);
            self.fill_tri(p0, p1, p2, paint, alpha);
            self.fill_tri(p0, p2, p3, paint, alpha);
        }
    }

    fn stroke_join(
        &mut self,
        prev: (f32, f32),
        at: (f32, f32),
        next: (f32, f32),
        paint: &Paint,
        r: f32,
        join: &str,
        miter_limit: f32,
        alpha: f32,
    ) {
        let d1 = (at.0 - prev.0, at.1 - prev.1);
        let d2 = (next.0 - at.0, next.1 - at.1);
        let l1 = (d1.0 * d1.0 + d1.1 * d1.1).sqrt();
        let l2 = (d2.0 * d2.0 + d2.1 * d2.1).sqrt();
        if l1 < 0.0001 || l2 < 0.0001 {
            return;
        }
        let (d1, d2) = ((d1.0 / l1, d1.1 / l1), (d2.0 / l2, d2.1 / l2));
        let cross = d1.0 * d2.1 - d1.1 * d2.0;
        if cross.abs() < 0.0001 {
            return;
        }
        if join == "round" {
            self.fill_disc(at.0, at.1, r, paint, alpha);
            return;
        }
        // The outer side of the turn is opposite the cross product's sign.
        let sign = if cross > 0.0 { -1.0 } else { 1.0 };
        let n1 = (sign * -d1.1, sign * d1.0);
        let n2 = (sign * -d2.1, sign * d2.0);
        let a = (at.0 + n1.0 * r, at.1 + n1.1 * r);
        let b = (at.0 + n2.0 * r, at.1 + n2.1 * r);
        if join == "miter" {
            let denom = d1.0 * d2.1 - d1.1 * d2.0;
            if denom.abs() > 0.0001 {
                let t = ((b.0 - a.0) * d2.1 - (b.1 - a.1) * d2.0) / denom;
                let m = (a.0 + d1.0 * t, a.1 + d1.1 * t);
                let miter = ((m.0 - at.0).powi(2) + (m.1 - at.1).powi(2)).sqrt() / r;
                if miter <= miter_limit {
                    self.fill_tri(at, a, m, paint, alpha);
                    self.fill_tri(at, m, b, paint, alpha);
                    return;
                }
            }
        }
        // Bevel, and the fallback when the miter would exceed miterLimit.
        self.fill_tri(at, a, b, paint, alpha);
    }

    fn fill_disc(&mut self, cx: f32, cy: f32, r: f32, paint: &Paint, alpha: f32) {
        let clip = self.clip();
        let x0 = ((cx - r).floor() as i32).max(clip.x as i32);
        let x1 = ((cx + r).ceil() as i32).min(clip.right() as i32);
        let y0 = ((cy - r).floor() as i32).max(clip.y as i32);
        let y1 = ((cy + r).ceil() as i32).min(clip.bottom() as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.0 {
                    let color = self.paint_color(paint, px, py);
                    self.blend(x, y, color, cov);
                }
            }
        }
    }

    fn stroke_glyph(&mut self, g: &Glyph, gx: i32, gy: i32, color: Color, alpha: f32, r: f32) {
        let clip = self.clip();
        let pad = r.ceil() as i32 + 1;
        let ri = r.ceil() as i32;
        for y in 0..g.height as i32 {
            for x in 0..g.width as i32 {
                let cov = g.bitmap[y as usize * g.width + x as usize];
                if cov == 0 {
                    continue;
                }
                let mut edge = false;
                for dy in -ri..=ri {
                    for dx in -ri..=ri {
                        if (dx * dx + dy * dy) as f32 > r * r + 0.5 {
                            continue;
                        }
                        let nx = x + dx;
                        let ny = y + dy;
                        let inside = nx >= 0
                            && ny >= 0
                            && (nx as usize) < g.width
                            && (ny as usize) < g.height
                            && g.bitmap[ny as usize * g.width + nx as usize] > 0;
                        if !inside {
                            edge = true;
                        }
                    }
                }
                let px = gx + x;
                let py = gy + y;
                if edge && px + pad >= clip.x as i32 && py + pad >= clip.y as i32 {
                    let a = alpha * (cov as f32 / 255.0);
                    self.canvas.blend(px, py, color, a);
                }
            }
        }
    }

    fn fill_tri(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), paint: &Paint, alpha: f32) {
        let clip = self.clip();
        let min_x = a.0.min(b.0).min(c.0).floor() as i32;
        let max_x = a.0.max(b.0).max(c.0).ceil() as i32;
        let min_y = a.1.min(b.1).min(c.1).floor() as i32;
        let max_y = a.1.max(b.1).max(c.1).ceil() as i32;
        let area = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        if area.abs() < 0.0001 {
            return;
        }
        for y in min_y.max(clip.y as i32)..max_y.min(clip.bottom() as i32) {
            for x in min_x.max(clip.x as i32)..max_x.min(clip.right() as i32) {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let w0 = ((b.0 - px) * (c.1 - py) - (b.1 - py) * (c.0 - px)) / area;
                let w1 = ((c.0 - px) * (a.1 - py) - (c.1 - py) * (a.0 - px)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                    let color = self.paint_color(paint, px, py);
                    self.blend(x, y, color, alpha);
                }
            }
        }
    }

    fn clear_polygon(&mut self) {
        let clip = self.clip();
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for sub in &self.path {
            for p in &sub.points {
                min_x = min_x.min(p.0);
                min_y = min_y.min(p.1);
                max_x = max_x.max(p.0);
                max_y = max_y.max(p.1);
            }
        }
        let x0 = (min_x.floor() as i32).max(clip.x as i32);
        let x1 = (max_x.ceil() as i32).min(clip.right() as i32);
        let y0 = (min_y.floor() as i32).max(clip.y as i32);
        let y1 = (max_y.ceil() as i32).min(clip.bottom() as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let i = (y as usize * self.canvas.width + x as usize) * 4;
                if i + 3 < self.canvas.pixels.len() {
                    self.canvas.pixels[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
    }

    fn add_line(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        if self.path.is_empty() {
            self.path.push(SubPath { points: vec![p], closed: false });
        } else if let Some(last) = self.path.last_mut() {
            last.points.push(p);
        }
    }

    fn start(&mut self, x: f32, y: f32) {
        self.path.push(SubPath { points: vec![self.map(x, y)], closed: false });
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let pts = [self.map(x, y), self.map(x + w, y), self.map(x + w, y + h), self.map(x, y + h)];
        self.path.push(SubPath { points: pts.to_vec(), closed: true });
    }
}

fn parse_gradient(it: &mut Interp, value: &Value) -> Option<Gradient> {
    let kind = match it.get_member(value.clone(), "_gkind").ok()? { Value::Number(n) => n as u8, _ => 0 };
    let num = |it: &mut Interp, name: &str| -> f32 {
        it.get_member(value.clone(), name)
            .ok()
            .and_then(|v| match v { Value::Number(n) => Some(n), _ => None })
            .unwrap_or(0.0) as f32
    };
    let mut stops = Vec::new();
    if let Ok(list) = it.get_member(value.clone(), "_stops") {
        if let Some(items) = array_values(&list) {
            for item in items {
                let offset = it
                    .get_member(item.clone(), "offset")
                    .ok()
                    .and_then(|v| match v { Value::Number(n) => Some(n), _ => None })
                    .unwrap_or(0.0) as f32;
                let css = it
                    .get_member(item.clone(), "color")
                    .ok()
                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                    .unwrap_or_default();
                if let Some(color) = veyra_css::values::parse_color_value(&css, Color::rgb(0, 0, 0)) {
                    stops.push((offset, color));
                }
            }
        }
    }
    if stops.is_empty() {
        stops.push((0.0, Color::rgb(0, 0, 0)));
    }
    Some(Gradient {
        kind,
        x0: num(it, "_x0"),
        y0: num(it, "_y0"),
        x1: num(it, "_x1"),
        y1: num(it, "_y1"),
        r0: num(it, "_r0"),
        r1: num(it, "_r1"),
        stops,
    })
}

fn paint_value(
    it: &mut Interp,
    value: &Value,
    fallback: &Paint,
    patterns: &HashMap<u32, PatternPaint>,
) -> Paint {
    if value.as_object().is_some() {
        if let Ok(Value::Number(id)) = it.get_member(value.clone(), "_patternId") {
            if let Some(pattern) = patterns.get(&(id as u32)) {
                return Paint::Pattern(pattern.clone());
            }
        }
    }
    if let Some(s) = value.as_str() {
        if let Some(c) = veyra_css::values::parse_color_value(s, Color::rgb(0, 0, 0)) {
            return Paint::Color(c);
        }
        return fallback.clone();
    }
    if value.as_object().is_some() {
        if let Some(g) = parse_gradient(it, value) {
            return Paint::Gradient(g);
        }
    }
    fallback.clone()
}

fn resolve_image(state: &Rc<RefCell<DomState>>, node: veyra_dom::NodeId) -> Option<Arc<Image>> {
    state.borrow_mut().flush_gl_canvases();
    let s = state.borrow();
    if let Some(img) = s.canvas_images.get(&node) {
        return Some(img.clone());
    }
    let src = s.doc.attr(node, "src")?;
    let url = s.resolve(src);
    s.images.get(&url)
}

fn font_spec(font: &str) -> FontSpec {
    let mut size = 10.0f32;
    let mut family = "sans-serif".to_string();
    let mut weight = 400u16;
    let mut italic = false;
    let mut seen_size = false;
    for token in font.split_whitespace() {
        if let Some(px) = token.strip_suffix("px") {
            if let Ok(v) = px.parse::<f32>() {
                size = v.max(0.1);
                seen_size = true;
                continue;
            }
        }
        if token.eq_ignore_ascii_case("bold") {
            weight = 700;
        } else if token.eq_ignore_ascii_case("italic") {
            italic = true;
        } else if seen_size {
            if !family.is_empty() && family != "sans-serif" {
                family.push(' ');
            } else {
                family.clear();
            }
            family.push_str(token.trim_matches('"').trim_matches('\''));
        }
    }
    FontSpec { family, size, weight, italic, letter_spacing: 0.0 }
}

fn text_width(fonts: &FontSystem, text: &str, font: &str) -> f32 {
    use veyra_layout::TextMeasure;
    let spec = font_spec(font);
    fonts.measure(text, &spec)
}

#[derive(Clone, Copy)]
enum FilterOp {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    HueRotate(f32),
    DropShadow {
        dx: f32,
        dy: f32,
        blur: f32,
        color: Color,
    },
}

/// Parses the filter functions Canvas 2D implements. An unknown function makes
/// the whole value invalid, as in Chromium (`ctx.filter = 'url(#x)'` without a
/// resolver falls back to `none`), so pages never get a partially wrong filter
/// silently.
fn parse_filter(spec: &str) -> Option<Vec<FilterOp>> {
    let trimmed = spec.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    let mut ops = Vec::new();
    let mut rest = trimmed;
    while !rest.trim_start().is_empty() {
        let s = rest.trim_start();
        let bytes = s.as_bytes();
        let mut name_end = 0usize;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'-')
        {
            name_end += 1;
        }
        if name_end == 0 || bytes.get(name_end) != Some(&b'(') {
            return None;
        }
        // Find the matching close parenthesis: colour arguments contain their
        // own parentheses, e.g. drop-shadow(0 2px 4px rgba(0, 0, 0, .5)).
        let mut depth = 0usize;
        let mut close = None;
        for (offset, ch) in s[name_end..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(name_end + offset);
                        break;
                    }
                }
                _ => {}
            }
        }
        let close = close?;
        let name = s[..name_end].to_ascii_lowercase();
        let raw = s[(name_end + 1)..close].trim();
        ops.push(parse_filter_function(&name, raw)?);
        rest = &s[(close + 1)..];
    }
    Some(ops)
}

/// One filter function. Percentages are resolved against 1, as CSS does.
fn parse_filter_function(name: &str, raw: &str) -> Option<FilterOp> {
    match name {
        "blur" => {
            let radius = parse_length(raw)?;
            if radius < 0.0 {
                return None;
            }
            Some(FilterOp::Blur(radius))
        }
        "brightness" | "contrast" | "grayscale" | "invert" | "opacity" | "saturate" | "sepia" => {
            let amount = parse_amount(raw)?;
            if amount < 0.0 {
                return None;
            }
            Some(match name {
                "brightness" => FilterOp::Brightness(amount),
                "contrast" => FilterOp::Contrast(amount),
                "grayscale" => FilterOp::Grayscale(amount.clamp(0.0, 1.0)),
                "invert" => FilterOp::Invert(amount.clamp(0.0, 1.0)),
                "opacity" => FilterOp::Opacity(amount.clamp(0.0, 1.0)),
                "saturate" => FilterOp::Saturate(amount),
                _ => FilterOp::Sepia(amount.clamp(0.0, 1.0)),
            })
        }
        "hue-rotate" => Some(FilterOp::HueRotate(parse_angle(raw)?)),
        "drop-shadow" => {
            let parts = split_ws_top_level(raw)?;
            let mut lengths = Vec::new();
            let mut color = None;
            for part in parts {
                if lengths.len() < 3 {
                    if let Some(v) = parse_length(part) {
                        lengths.push(v);
                        continue;
                    }
                }
                if color.is_none() {
                    if let Some(c) = Color::parse(part) {
                        color = Some(c);
                        continue;
                    }
                }
                return None;
            }
            if lengths.len() < 2 || lengths.get(2).copied().unwrap_or(0.0) < 0.0 {
                return None;
            }
            Some(FilterOp::DropShadow {
                dx: lengths[0],
                dy: lengths[1],
                blur: lengths.get(2).copied().unwrap_or(0.0),
                // CSS' initial currentColor is black here: the canvas filter
                // has no element colour to inherit from.
                color: color.unwrap_or(Color::BLACK),
            })
        }
        // SVG filter references need the document's filter graph, which the
        // canvas surface does not own; they stay invalid rather than painting
        // the unfiltered source as if it had worked.
        _ => None,
    }
}

fn parse_amount(raw: &str) -> Option<f32> {
    let (number, percent) = if let Some(v) = raw.strip_suffix('%') {
        (v.trim().parse::<f32>().ok()?, true)
    } else {
        (raw.trim().parse::<f32>().ok()?, false)
    };
    number.is_finite().then_some(if percent { number / 100.0 } else { number })
}

fn parse_length(raw: &str) -> Option<f32> {
    let raw = raw.trim();
    let value = if raw == "0" {
        0.0
    } else {
        raw.strip_suffix("px")?.trim().parse::<f32>().ok()?
    };
    value.is_finite().then_some(value)
}

fn parse_angle(raw: &str) -> Option<f32> {
    let raw = raw.trim();
    let (number, factor) = if let Some(v) = raw.strip_suffix("deg") {
        (v.trim().parse::<f32>().ok()?, 1.0)
    } else if let Some(v) = raw.strip_suffix("grad") {
        (v.trim().parse::<f32>().ok()?, 0.9)
    } else if let Some(v) = raw.strip_suffix("rad") {
        (v.trim().parse::<f32>().ok()?, 180.0 / std::f32::consts::PI)
    } else if let Some(v) = raw.strip_suffix("turn") {
        (v.trim().parse::<f32>().ok()?, 360.0)
    } else {
        (raw.parse::<f32>().ok()?, 1.0)
    };
    number.is_finite().then_some(number * factor)
}

/// Whitespace-separated arguments, ignoring spaces inside `rgba(...)`.
fn split_ws_top_level(s: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if i > start {
                    out.push(&s[start..i]);
                }
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    Some(out)
}

/// Three box-blur passes approximate the Gaussian CSS filters specify. The
/// pixels are filtered in premultiplied alpha so transparent edges do not drag
/// black into the blurred colour.
fn blur_pixels(pixels: &mut [u8], width: usize, height: usize, radius: f32) {
    let r = radius.round() as usize;
    if r == 0 || width == 0 || height == 0 {
        return;
    }
    let mut data: Vec<[f32; 4]> = pixels
        .chunks_exact(4)
        .map(|p| {
            let a = p[3] as f32 / 255.0;
            [p[0] as f32 * a, p[1] as f32 * a, p[2] as f32 * a, a]
        })
        .collect();
    let mut next = data.clone();
    let window = (r * 2 + 1) as f32;
    for _ in 0..3 {
        for y in 0..height {
            for x in 0..width {
                let mut sum = [0f32; 4];
                for dx in -(r as isize)..=(r as isize) {
                    let sx = x as isize + dx;
                    if sx < 0 || sx >= width as isize {
                        continue;
                    }
                    let p = data[y * width + sx as usize];
                    for k in 0..4 {
                        sum[k] += p[k];
                    }
                }
                next[y * width + x] = [sum[0] / window, sum[1] / window, sum[2] / window, sum[3] / window];
            }
        }
        for y in 0..height {
            for x in 0..width {
                let mut sum = [0f32; 4];
                for dy in -(r as isize)..=(r as isize) {
                    let sy = y as isize + dy;
                    if sy < 0 || sy >= height as isize {
                        continue;
                    }
                    let p = next[sy as usize * width + x];
                    for k in 0..4 {
                        sum[k] += p[k];
                    }
                }
                data[y * width + x] = [sum[0] / window, sum[1] / window, sum[2] / window, sum[3] / window];
            }
        }
    }
    for (i, p) in data.iter().enumerate() {
        let a = p[3].clamp(0.0, 1.0);
        let at = i * 4;
        if a <= 0.0 {
            pixels[at..at + 4].fill(0);
            continue;
        }
        for k in 0..3 {
            pixels[at + k] = (p[k] / a).clamp(0.0, 255.0).round() as u8;
        }
        pixels[at + 3] = (a * 255.0).round() as u8;
    }
}

/// Applies a parsed filter list to a layer rasterised for one drawing call.
fn filter_canvas(mut canvas: Canvas, spec: &str) -> Canvas {
    let Some(ops) = parse_filter(spec) else { return canvas };
    for op in ops {
        match op {
            FilterOp::Blur(radius) => {
                blur_pixels(&mut canvas.pixels, canvas.width, canvas.height, radius)
            }
            FilterOp::Brightness(factor) => {
                for p in canvas.pixels.chunks_exact_mut(4) {
                    for v in &mut p[..3] {
                        *v = (*v as f32 * factor).clamp(0.0, 255.0) as u8;
                    }
                }
            }
            FilterOp::Contrast(amount) => {
                let offset = 0.5 - 0.5 * amount;
                for p in canvas.pixels.chunks_exact_mut(4) {
                    for v in &mut p[..3] {
                        *v = (((*v as f32 / 255.0 - 0.5) * amount + offset).clamp(0.0, 1.0)
                            * 255.0) as u8;
                    }
                }
            }
            FilterOp::Grayscale(amount) => {
                for p in canvas.pixels.chunks_exact_mut(4) {
                    let l = 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
                    for v in &mut p[..3] {
                        *v = (*v as f32 + (l - *v as f32) * amount).clamp(0.0, 255.0).round() as u8;
                    }
                }
            }
            FilterOp::Invert(amount) => {
                for p in canvas.pixels.chunks_exact_mut(4) {
                    for v in &mut p[..3] {
                        let c = *v as f32 / 255.0;
                        *v = (((1.0 - amount) * c + amount * (1.0 - c)).clamp(0.0, 1.0)
                            * 255.0) as u8;
                    }
                }
            }
            FilterOp::Opacity(amount) => {
                for p in canvas.pixels.chunks_exact_mut(4) {
                    p[3] = (p[3] as f32 * amount).clamp(0.0, 255.0).round() as u8;
                }
            }
            FilterOp::Saturate(amount) => {
                let m = [
                    [0.213 + 0.787 * amount, 0.715 - 0.715 * amount, 0.072 - 0.072 * amount],
                    [0.213 - 0.213 * amount, 0.715 + 0.285 * amount, 0.072 - 0.072 * amount],
                    [0.213 - 0.213 * amount, 0.715 - 0.715 * amount, 0.072 + 0.928 * amount],
                ];
                apply_color_matrix(&mut canvas.pixels, m);
            }
            FilterOp::Sepia(amount) => {
                let a = amount;
                let m = [
                    [0.393 * a + (1.0 - a), 0.769 * a, 0.189 * a],
                    [0.349 * a, 0.686 * a + (1.0 - a), 0.168 * a],
                    [0.272 * a, 0.534 * a, 0.131 * a + (1.0 - a)],
                ];
                apply_color_matrix(&mut canvas.pixels, m);
            }
            FilterOp::HueRotate(degrees) => {
                let angle = degrees.to_radians();
                let (sin, cos) = angle.sin_cos();
                let m = [
                    [
                        0.213 + cos * 0.787 - sin * 0.213,
                        0.715 - cos * 0.715 - sin * 0.715,
                        0.072 - cos * 0.072 + sin * 0.928,
                    ],
                    [
                        0.213 - cos * 0.213 + sin * 0.143,
                        0.715 + cos * 0.285 + sin * 0.140,
                        0.072 - cos * 0.072 - sin * 0.283,
                    ],
                    [
                        0.213 - cos * 0.213 - sin * 0.787,
                        0.715 - cos * 0.715 + sin * 0.715,
                        0.072 + cos * 0.928 + sin * 0.072,
                    ],
                ];
                apply_color_matrix(&mut canvas.pixels, m);
            }
            FilterOp::DropShadow { dx, dy, blur, color } => {
                drop_shadow(&mut canvas, dx, dy, blur, color)
            }
        }
    }
    canvas
}

/// Applies a 3x3 colour matrix to straight-alpha sRGB pixels. Canvas filter
/// functions use the sRGB matrices from Filter Effects, not linear RGB.
fn apply_color_matrix(pixels: &mut [u8], m: [[f32; 3]; 3]) {
    for p in pixels.chunks_exact_mut(4) {
        let r = p[0] as f32;
        let g = p[1] as f32;
        let b = p[2] as f32;
        // Chromium rounds colour-matrix outputs (sepia red's green is 89, not
        // 88); the scalar shorthand filters below truncate instead.
        p[0] = (m[0][0] * r + m[0][1] * g + m[0][2] * b).clamp(0.0, 255.0).round() as u8;
        p[1] = (m[1][0] * r + m[1][1] * g + m[1][2] * b).clamp(0.0, 255.0).round() as u8;
        p[2] = (m[2][0] * r + m[2][1] * g + m[2][2] * b).clamp(0.0, 255.0).round() as u8;
    }
}

/// Paints the filtered source's alpha as a shadow colour, blurs that shadow,
/// offsets it, then composites the source over it. The drawing layer spans the
/// whole canvas, so the shadow can fall outside the original draw rectangle.
fn drop_shadow(canvas: &mut Canvas, dx: f32, dy: f32, blur: f32, color: Color) {
    let w = canvas.width;
    let h = canvas.height;
    if w == 0 || h == 0 {
        return;
    }
    let mut shadow = vec![0u8; w * h * 4];
    let shadow_alpha = color.a as f32 / 255.0;
    for (i, src) in canvas.pixels.chunks_exact(4).enumerate() {
        let a = src[3] as f32 / 255.0 * shadow_alpha;
        if a > 0.0 {
            let at = i * 4;
            shadow[at] = color.r;
            shadow[at + 1] = color.g;
            shadow[at + 2] = color.b;
            shadow[at + 3] = (a * 255.0).round() as u8;
        }
    }
    if blur > 0.0 {
        blur_pixels(&mut shadow, w, h, blur);
    }
    let ox = dx.round() as isize;
    let oy = dy.round() as isize;
    let src = canvas.pixels.clone();
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let at = (y * w + x) * 4;
            let sx = x as isize - ox;
            let sy = y as isize - oy;
            let sh = if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                let si = (sy as usize * w + sx as usize) * 4;
                [shadow[si], shadow[si + 1], shadow[si + 2], shadow[si + 3]]
            } else {
                [0; 4]
            };
            let sa = src[at + 3] as f32 / 255.0;
            let ba = sh[3] as f32 / 255.0;
            let oa = sa + ba * (1.0 - sa);
            if oa <= 0.0 {
                continue;
            }
            for k in 0..3 {
                let v = (src[at + k] as f32 * sa + sh[k] as f32 * ba * (1.0 - sa)) / oa;
                out[at + k] = v.clamp(0.0, 255.0).round() as u8;
            }
            out[at + 3] = (oa * 255.0).round() as u8;
        }
    }
    canvas.pixels = out;
}

fn sync(state: &Rc<RefCell<DomState>>, node: veyra_dom::NodeId, surface: &Rc<RefCell<CanvasSurface>>) {
    let s = surface.borrow();
    let image = Image::from_rgba(s.canvas.width, s.canvas.height, s.canvas.pixels.clone());
    drop(s);
    let mut st = state.borrow_mut();
    st.canvas_images.insert(node, Arc::new(image));
    st.dirty = true;
    st.mutation_seq = st.mutation_seq.wrapping_add(1);
    st.geom_epoch = st.geom_epoch.wrapping_add(1);
    st.layout_full = true;
}

fn property(
    it: &mut Interp,
    obj: &veyra_js::ObjRef,
    name: &str,
    surface: &Rc<RefCell<CanvasSurface>>,
    fill: bool,
) {
    let s = surface.clone();
    let get = it.native(name, 0, move |_, _, _| {
        let s = s.borrow();
        Ok(if fill { s.state.fill_css.clone() } else { s.state.stroke_css.clone() })
    });
    let s = surface.clone();
    let set = it.native(name, 1, move |it, _, args| {
        let v = arg(&args, 0);
        let mut s = s.borrow_mut();
        let old = if fill { s.state.fill.clone() } else { s.state.stroke.clone() };
        let paint = paint_value(it, &v, &old, &s.patterns);
        if fill {
            s.state.fill = paint;
            s.state.fill_css = v;
        } else {
            s.state.stroke = paint;
            s.state.stroke_css = v;
        }
        Ok(Value::Undefined)
    });
    define_accessor(obj, name, Some(get), Some(set), false);
}

pub fn make_canvas_context(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    node: veyra_dom::NodeId,
) -> Value {
    if let Some(cached) = state.borrow().canvas_contexts.get(&node).cloned() {
        return cached;
    }
    let s = state.borrow();
    let width = s.doc.attr(node, "width").and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(300).max(1);
    let height = s.doc.attr(node, "height").and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(150).max(1);
    drop(s);
    let surface = Rc::new(RefCell::new(CanvasSurface::new(width, height)));
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return obj };
    define(&o, "canvas", Value::Undefined);
    define(&o, "width", Value::Number(width as f64));
    define(&o, "height", Value::Number(height as f64));
    property(it, &o, "fillStyle", &surface, true);
    property(it, &o, "strokeStyle", &surface, false);
    for (name, default) in [
        ("globalAlpha", 1.0),
        ("lineWidth", 1.0),
        ("lineCap", 0.0),
        ("lineJoin", 0.0),
        ("miterLimit", 10.0),
        ("lineDashOffset", 0.0),
        ("shadowBlur", 0.0),
        ("shadowOffsetX", 0.0),
        ("shadowOffsetY", 0.0),
    ] {
        let _ = default;
        let s = surface.clone();
        let get = it.native(name, 0, move |_, _, _| {
            let s = s.borrow();
            Ok(match name {
                "globalAlpha" => Value::Number(s.state.alpha as f64),
                "lineWidth" => Value::Number(s.state.line_width as f64),
                "lineCap" => Value::string(s.state.line_cap.clone()),
                "lineJoin" => Value::string(s.state.line_join.clone()),
                "lineDashOffset" => Value::Number(s.state.line_dash_offset as f64),
                "shadowBlur" => Value::Number(s.state.shadow_blur as f64),
                "shadowOffsetX" => Value::Number(s.state.shadow_offset_x as f64),
                "shadowOffsetY" => Value::Number(s.state.shadow_offset_y as f64),
                _ => Value::Number(s.state.miter_limit as f64),
            })
        });
        let s = surface.clone();
        let set = it.native(name, 1, move |it, _, args| {
            let v = arg(&args, 0);
            let mut s = s.borrow_mut();
            match name {
                "globalAlpha" => s.state.alpha = it.to_string(&v)?.parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0),
                "lineWidth" => s.state.line_width = it.to_string(&v)?.parse::<f32>().unwrap_or(1.0).max(0.0),
                "lineCap" => s.state.line_cap = it.to_string(&v)?,
                "lineJoin" => s.state.line_join = it.to_string(&v)?,
                "lineDashOffset" => s.state.line_dash_offset = it.to_string(&v)?.parse::<f32>().unwrap_or(0.0),
                "shadowBlur" => s.state.shadow_blur = it.to_string(&v)?.parse::<f32>().unwrap_or(0.0).max(0.0),
                "shadowOffsetX" => s.state.shadow_offset_x = it.to_string(&v)?.parse::<f32>().unwrap_or(0.0),
                "shadowOffsetY" => s.state.shadow_offset_y = it.to_string(&v)?.parse::<f32>().unwrap_or(0.0),
                _ => s.state.miter_limit = it.to_string(&v)?.parse::<f32>().unwrap_or(10.0),
            }
            Ok(Value::Undefined)
        });
        define_accessor(&o, name, Some(get), Some(set), false);
    }
    for name in ["globalCompositeOperation", "shadowColor"] {
        let s = surface.clone();
        let get = it.native(name, 0, move |_, _, _| {
            let s = s.borrow();
            Ok(if name == "globalCompositeOperation" {
                Value::string(s.state.composite.clone())
            } else {
                s.state.shadow_color_css.clone()
            })
        });
        let s = surface.clone();
        let set = it.native(name, 1, move |it, _, args| {
            let v = arg(&args, 0);
            let text = it.to_string(&v)?;
            let mut s = s.borrow_mut();
            if name == "globalCompositeOperation" {
                let allowed = ["source-over", "destination-out", "multiply", "lighter"];
                s.state.composite = if allowed.contains(&text.as_str()) { text } else { "source-over".into() };
            } else {
                if let Some(c) = veyra_css::values::parse_color_value(&text, Color::TRANSPARENT) {
                    s.state.shadow_color = c;
                    s.state.shadow_color_css = v;
                }
            }
            Ok(Value::Undefined)
        });
        define_accessor(&o, name, Some(get), Some(set), false);
    }
    for (name, default) in [("font", "10px sans-serif"), ("textAlign", "start"), ("textBaseline", "alphabetic")] {
        let s = surface.clone();
        let get = it.native(name, 0, move |_, _, _| {
            let s = s.borrow();
            Ok(Value::string(match name {
                "font" => s.state.font.clone(),
                "textAlign" => s.state.text_align.clone(),
                _ => s.state.text_baseline.clone(),
            }))
        });
        let s = surface.clone();
        let set = it.native(name, 1, move |it, _, args| {
            let v = it.to_string(&arg(&args, 0))?;
            let mut s = s.borrow_mut();
            match name {
                "font" => s.state.font = v,
                "textAlign" => s.state.text_align = v,
                _ => s.state.text_baseline = v,
            }
            Ok(Value::Undefined)
        });
        let _ = default;
        define_accessor(&o, name, Some(get), Some(set), false);
    }
    {
        let s = surface.clone();
        let get = it.native("filter", 0, move |_, _, _| {
            Ok(Value::string(s.borrow().state.filter.clone()))
        });
        let s = surface.clone();
        let set = it.native("filter", 1, move |it, _, args| {
            let v = it.to_string(&arg(&args, 0))?;
            let mut s = s.borrow_mut();
            if parse_filter(&v).is_some() {
                s.state.filter = v.trim().to_string();
            } else {
                s.state.filter = "none".into();
            }
            Ok(Value::Undefined)
        });
        define_accessor(&o, "filter", Some(get), Some(set), false);
    }

    macro_rules! method {
        ($name:literal, $f:expr) => {{
            let state = state.clone();
            let surface = surface.clone();
            define(&o, $name, it.native($name, 0, move |it, _, args| {
                let mut s = surface.borrow_mut();
                let filter = s.state.filter.clone();
                if $name != "putImageData" && filter != "none" {
                    // CSS filters apply to the source of one drawing call, not
                    // to what is already on the canvas. Rasterise the call into
                    // a transparent layer, filter that layer, then composite
                    // it, which also keeps a blur from smearing earlier pixels.
                    let w = s.canvas.width.max(1);
                    let h = s.canvas.height.max(1);
                    let saved = std::mem::replace(&mut s.canvas, Canvas::transparent(w, h));
                    let layer_before = s.snapshot_clip();
                    let r = ($f)(it, &state, &mut s, args);
                    s.restore_outside_clip(layer_before);
                    let layer = std::mem::replace(&mut s.canvas, saved);
                    let layer = filter_canvas(layer, &filter);
                    let clip = s.canvas.bounds();
                    s.canvas.composite(&layer, clip, 1.0, clip);
                    drop(s);
                    sync(&state, node, &surface);
                    return r;
                }
                // `putImageData` is defined to ignore clipping; every other
                // drawing call must be constrained by the active mask.
                let before = if $name == "putImageData" { None } else { s.snapshot_clip() };
                let r = ($f)(it, &state, &mut s, args);
                if $name != "putImageData" {
                    s.restore_outside_clip(before);
                }
                drop(s);
                sync(&state, node, &surface);
                r
            }));
        }};
    }

    method!("save", |_, _, s: &mut CanvasSurface, _: Vec<Value>| {
        s.stack.push(s.state.clone());
        Ok(Value::Undefined)
    });
    method!("restore", |_, _, s: &mut CanvasSurface, _: Vec<Value>| {
        if let Some(st) = s.stack.pop() {
            s.state = st;
        }
        Ok(Value::Undefined)
    });
    method!("translate", |it, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let x = arg(&a, 0).to_number() as f32;
        let y = arg(&a, 1).to_number() as f32;
        s.state.transform[4] += s.state.transform[0] * x + s.state.transform[2] * y;
        s.state.transform[5] += s.state.transform[1] * x + s.state.transform[3] * y;
        let _ = it;
        Ok(Value::Undefined)
    });
    method!("scale", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let x = arg(&a, 0).to_number() as f32;
        let y = arg(&a, 1).to_number() as f32;
        s.state.transform[0] *= x;
        s.state.transform[1] *= x;
        s.state.transform[2] *= y;
        s.state.transform[3] *= y;
        Ok(Value::Undefined)
    });
    method!("rotate", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let angle = arg(&a, 0).to_number() as f32;
        let (sin, cos) = angle.sin_cos();
        let m = s.state.transform;
        s.state.transform[0] = m[0] * cos + m[2] * sin;
        s.state.transform[1] = m[1] * cos + m[3] * sin;
        s.state.transform[2] = m[0] * -sin + m[2] * cos;
        s.state.transform[3] = m[1] * -sin + m[3] * cos;
        Ok(Value::Undefined)
    });
    method!("setTransform", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        s.state.transform = [
            arg(&a, 0).to_number() as f32,
            arg(&a, 1).to_number() as f32,
            arg(&a, 2).to_number() as f32,
            arg(&a, 3).to_number() as f32,
            arg(&a, 4).to_number() as f32,
            arg(&a, 5).to_number() as f32,
        ];
        Ok(Value::Undefined)
    });
    method!("resetTransform", |_, _, s: &mut CanvasSurface, _: Vec<Value>| {
        s.state.transform = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        Ok(Value::Undefined)
    });
    method!("beginPath", |_, _, s: &mut CanvasSurface, _: Vec<Value>| {
        s.path.clear();
        Ok(Value::Undefined)
    });
    method!("closePath", |_, _, s: &mut CanvasSurface, _: Vec<Value>| {
        if let Some(last) = s.path.last_mut() {
            last.closed = true;
        }
        Ok(Value::Undefined)
    });
    method!("moveTo", |it, _, s: &mut CanvasSurface, a: Vec<Value>| {
        s.start(arg(&a, 0).to_number() as f32, arg(&a, 1).to_number() as f32);
        let _ = it;
        Ok(Value::Undefined)
    });
    method!("lineTo", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        s.add_line(arg(&a, 0).to_number() as f32, arg(&a, 1).to_number() as f32);
        Ok(Value::Undefined)
    });
    method!("rect", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        s.rect(
            arg(&a, 0).to_number() as f32,
            arg(&a, 1).to_number() as f32,
            arg(&a, 2).to_number() as f32,
            arg(&a, 3).to_number() as f32,
        );
        Ok(Value::Undefined)
    });
    method!("arc", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let cx = arg(&a, 0).to_number() as f32;
        let cy = arg(&a, 1).to_number() as f32;
        let r = arg(&a, 2).to_number() as f32;
        let start = arg(&a, 3).to_number() as f32;
        let end = arg(&a, 4).to_number() as f32;
        let anticlockwise = arg(&a, 5).truthy();
        let steps = 40;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let angle = if anticlockwise { end + (start - end) * t } else { start + (end - start) * t };
            let p = s.map(cx + r * angle.cos(), cy + r * angle.sin());
            if s.path.is_empty() { s.path.push(SubPath { points: vec![p], closed: false }); }
            else { s.path.last_mut().unwrap().points.push(p); }
        }
        Ok(Value::Undefined)
    });
    method!("arcTo", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let r = arg(&a, 4).to_number() as f32;
        let p1 = s.map(arg(&a, 0).to_number() as f32, arg(&a, 1).to_number() as f32);
        let p2 = s.map(arg(&a, 2).to_number() as f32, arg(&a, 3).to_number() as f32);
        if r < 0.0 {
            return Err(JsError::range_error("The radius provided is negative."));
        }
        let Some(p0) = s.path.last().and_then(|p| p.points.last().copied()) else {
            // With no current point, arcTo behaves as moveTo(x1, y1).
            s.path.push(SubPath { points: vec![p1], closed: false });
            return Ok(Value::Undefined);
        };
        let d1 = (p1.0 - p0.0, p1.1 - p0.1);
        let d2 = (p2.0 - p1.0, p2.1 - p1.1);
        let l1 = (d1.0 * d1.0 + d1.1 * d1.1).sqrt();
        let l2 = (d2.0 * d2.0 + d2.1 * d2.1).sqrt();
        if l1 < 0.0001 || l2 < 0.0001 || r < 0.0001 {
            s.path.last_mut().unwrap().points.push(p1);
            return Ok(Value::Undefined);
        }
        let u1 = (d1.0 / l1, d1.1 / l1);
        let u2 = (d2.0 / l2, d2.1 / l2);
        let dot = (u1.0 * u2.0 + u1.1 * u2.1).clamp(-1.0, 1.0);
        let theta = dot.acos();
        if theta < 0.0001 || (std::f32::consts::PI - theta).abs() < 0.0001 {
            s.path.last_mut().unwrap().points.push(p1);
            return Ok(Value::Undefined);
        }
        let dist = r / (theta / 2.0).tan();
        let t1 = (p1.0 - u1.0 * dist, p1.1 - u1.1 * dist);
        let t2 = (p1.0 + u2.0 * dist, p1.1 + u2.1 * dist);
        s.path.last_mut().unwrap().points.push(t1);
        for i in 1..=16 {
            let t = i as f32 / 16.0;
            let u = 1.0 - t;
            s.path.last_mut().unwrap().points.push((
                u * u * t1.0 + 2.0 * u * t * p1.0 + t * t * t2.0,
                u * u * t1.1 + 2.0 * u * t * p1.1 + t * t * t2.1,
            ));
        }
        Ok(Value::Undefined)
    });
    method!("ellipse", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let cx = arg(&a, 0).to_number() as f32;
        let cy = arg(&a, 1).to_number() as f32;
        let rx = arg(&a, 2).to_number() as f32;
        let ry = arg(&a, 3).to_number() as f32;
        let rotation = arg(&a, 4).to_number() as f32;
        let start = arg(&a, 5).to_number() as f32;
        let end = arg(&a, 6).to_number() as f32;
        let anticlockwise = arg(&a, 7).truthy();
        if rx < 0.0 || ry < 0.0 {
            return Err(JsError::range_error("The radii provided are negative."));
        }
        let steps = 48;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let angle = if anticlockwise { end + (start - end) * t } else { start + (end - start) * t };
            let (sin_r, cos_r) = rotation.sin_cos();
            let x = cx + rx * angle.cos() * cos_r - ry * angle.sin() * sin_r;
            let y = cy + rx * angle.cos() * sin_r + ry * angle.sin() * cos_r;
            let p = s.map(x, y);
            if s.path.is_empty() { s.start(x, y); }
            else { s.path.last_mut().unwrap().points.push(p); }
        }
        Ok(Value::Undefined)
    });
    method!("bezierCurveTo", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let (x0, y0) = s.map(arg(&a, 0).to_number() as f32, arg(&a, 1).to_number() as f32);
        let (x1, y1) = s.map(arg(&a, 2).to_number() as f32, arg(&a, 3).to_number() as f32);
        let (x2, y2) = s.map(arg(&a, 4).to_number() as f32, arg(&a, 5).to_number() as f32);
        let (sx, sy) = s.path.last().and_then(|p| p.points.last().copied()).unwrap_or((0.0, 0.0));
        for i in 1..=16 {
            let t = i as f32 / 16.0;
            let u = 1.0 - t;
            s.path.last_mut().unwrap().points.push((
                u * u * u * sx + 3.0 * u * u * t * x0 + 3.0 * u * t * t * x1 + t * t * t * x2,
                u * u * u * sy + 3.0 * u * u * t * y0 + 3.0 * u * t * t * y1 + t * t * t * y2,
            ));
        }
        Ok(Value::Undefined)
    });
    method!("quadraticCurveTo", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let (cx, cy) = s.map(arg(&a, 0).to_number() as f32, arg(&a, 1).to_number() as f32);
        let (x1, y1) = s.map(arg(&a, 2).to_number() as f32, arg(&a, 3).to_number() as f32);
        let (sx, sy) = s.path.last().and_then(|p| p.points.last().copied()).unwrap_or((0.0, 0.0));
        for i in 1..=16 {
            let t = i as f32 / 16.0;
            let u = 1.0 - t;
            s.path.last_mut().unwrap().points.push((
                u * u * sx + 2.0 * u * t * cx + t * t * x1,
                u * u * sy + 2.0 * u * t * cy + t * t * y1,
            ));
        }
        Ok(Value::Undefined)
    });
    method!("fill", |it: &mut Interp, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let evenodd = a.first().map(|v| it.to_string(v).map(|s| s == "evenodd").unwrap_or(false)).unwrap_or(false);
        let paint = s.state.fill.clone();
        let alpha = s.state.alpha;
        s.fill_polygons(evenodd, &paint, alpha);
        Ok(Value::Undefined)
    });
    method!("stroke", |_, _, s: &mut CanvasSurface, _: Vec<Value>| {
        let paint = s.state.stroke.clone();
        let width = s.state.line_width;
        let alpha = s.state.alpha;
        s.stroke_path(&paint, width, alpha);
        Ok(Value::Undefined)
    });
    method!("fillRect", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let x = arg(&a, 0).to_number() as f32;
        let y = arg(&a, 1).to_number() as f32;
        let w = arg(&a, 2).to_number() as f32;
        let h = arg(&a, 3).to_number() as f32;
        let paint = s.state.fill.clone();
        let alpha = s.state.alpha;
        let m = s.state.transform;
        let shadowed = s.state.shadow_color.a > 0
            && (s.state.shadow_blur > 0.0 || s.state.shadow_offset_x != 0.0 || s.state.shadow_offset_y != 0.0);
        let fast = m[1].abs() < 0.0001
            && m[2].abs() < 0.0001
            && m[0] > 0.0
            && m[3] > 0.0
            && !shadowed
            && s.state.clip.is_none()
            && s.state.composite == "source-over";
        if fast {
            if let Paint::Color(c) = &paint {
                let (x0, y0) = s.map(x, y);
                let (x1, y1) = s.map(x + w, y + h);
                let mut c = *c;
                c.a = (c.a as f32 * alpha) as u8;
                s.canvas.fill_rect(Rect::new(x0, y0, x1 - x0, y1 - y0), c, s.clip());
                return Ok(Value::Undefined);
            }
        }
        s.path.clear();
        s.rect(x, y, w, h);
        s.fill_polygons(false, &paint, alpha);
        Ok(Value::Undefined)
    });
    method!("strokeRect", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let x = arg(&a, 0).to_number() as f32;
        let y = arg(&a, 1).to_number() as f32;
        let w = arg(&a, 2).to_number() as f32;
        let h = arg(&a, 3).to_number() as f32;
        s.path.clear();
        s.rect(x, y, w, h);
        let paint = s.state.stroke.clone();
        let width = s.state.line_width;
        s.stroke_path(&paint, width, s.state.alpha);
        Ok(Value::Undefined)
    });
    method!("clearRect", |_, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let x = arg(&a, 0).to_number() as f32;
        let y = arg(&a, 1).to_number() as f32;
        let w = arg(&a, 2).to_number() as f32;
        let h = arg(&a, 3).to_number() as f32;
        s.path.clear();
        s.rect(x, y, w, h);
        s.clear_polygon();
        Ok(Value::Undefined)
    });
    method!("fillText", |it: &mut Interp, state: &Rc<RefCell<DomState>>, s: &mut CanvasSurface, a: Vec<Value>| {
        let text = it.to_string(&arg(&a, 0))?;
        let x = arg(&a, 1).to_number() as f32;
        let y = arg(&a, 2).to_number() as f32;
        let paint = s.state.fill.clone();
        let fonts = state.borrow().canvas_fonts.clone();
        let Some(fonts) = fonts else { return Ok(Value::Undefined) };
        draw_text(it, &fonts, s, &text, x, y, &paint, s.state.alpha, false);
        Ok(Value::Undefined)
    });
    method!("strokeText", |it: &mut Interp, state: &Rc<RefCell<DomState>>, s: &mut CanvasSurface, a: Vec<Value>| {
        let text = it.to_string(&arg(&a, 0))?;
        let x = arg(&a, 1).to_number() as f32;
        let y = arg(&a, 2).to_number() as f32;
        let paint = s.state.stroke.clone();
        let fonts = state.borrow().canvas_fonts.clone();
        let Some(fonts) = fonts else { return Ok(Value::Undefined) };
        draw_text(it, &fonts, s, &text, x, y, &paint, s.state.alpha, true);
        Ok(Value::Undefined)
    });
    {
        let state = state.clone();
        let surface = surface.clone();
        define(&o, "measureText", it.native("measureText", 1, move |it, _, args| {
            let text = it.to_string(&arg(&args, 0))?;
            let s = surface.borrow();
            let fonts = state.borrow().canvas_fonts.clone();
            let width = fonts.as_ref().map(|f| text_width(f, &text, &s.state.font)).unwrap_or(text.chars().count() as f32 * 6.0);
            let m = it.object();
            if let Some(mo) = m.as_object() {
                let ascent = fonts.as_ref().map(|f| {
                    use veyra_layout::TextMeasure;
                    f.metrics(&font_spec(&s.state.font)).ascent
                }).unwrap_or(8.0);
                define(mo, "width", Value::Number(width as f64));
                define(mo, "actualBoundingBoxAscent", Value::Number(ascent as f64));
                define(mo, "actualBoundingBoxDescent", Value::Number(2.0));
            }
            Ok(m)
        }));
    }
    {
        let surface = surface.clone();
        define(&o, "createLinearGradient", it.native("createLinearGradient", 4, move |it, _, args| {
            let g = it.object();
            if let Some(go) = g.as_object() {
                define(go, "_gkind", Value::Number(0.0));
                define(go, "_x0", Value::Number(arg(&args, 0).to_number()));
                define(go, "_y0", Value::Number(arg(&args, 1).to_number()));
                define(go, "_x1", Value::Number(arg(&args, 2).to_number()));
                define(go, "_y1", Value::Number(arg(&args, 3).to_number()));
                define(go, "_stops", it.array_from(vec![]));
                let stops = g.clone();
                define(go, "addColorStop", it.native("addColorStop", 2, move |it, _, a| {
                    let offset = arg(&a, 0).to_number() as f32;
                    let color = it.to_string(&arg(&a, 1))?;
                    if let (Ok(list), Some(o)) = (it.get_member(stops.clone(), "_stops"), stops.as_object()) {
                        let mut items = array_values(&list).unwrap_or_default();
                        let stop = it.object();
                        if let Some(so) = stop.as_object() {
                            define(so, "offset", Value::Number(offset as f64));
                            define(so, "color", Value::string(color));
                        }
                        items.push(stop);
                        define(o, "_stops", it.array_from(items));
                    }
                    Ok(Value::Undefined)
                }));
            }
            Ok(g)
        }));
        let _ = surface;
    }
    {
        let surface = surface.clone();
        define(&o, "createRadialGradient", it.native("createRadialGradient", 6, move |it, _, args| {
            let g = it.object();
            if let Some(go) = g.as_object() {
                define(go, "_gkind", Value::Number(1.0));
                define(go, "_x0", Value::Number(arg(&args, 0).to_number()));
                define(go, "_y0", Value::Number(arg(&args, 1).to_number()));
                define(go, "_r0", Value::Number(arg(&args, 2).to_number()));
                define(go, "_x1", Value::Number(arg(&args, 3).to_number()));
                define(go, "_y1", Value::Number(arg(&args, 4).to_number()));
                define(go, "_r1", Value::Number(arg(&args, 5).to_number()));
                define(go, "_stops", it.array_from(vec![]));
                let stops = g.clone();
                define(go, "addColorStop", it.native("addColorStop", 2, move |it, _, a| {
                    let offset = arg(&a, 0).to_number() as f32;
                    let color = it.to_string(&arg(&a, 1))?;
                    if let (Ok(list), Some(o)) = (it.get_member(stops.clone(), "_stops"), stops.as_object()) {
                        let mut items = array_values(&list).unwrap_or_default();
                        let stop = it.object();
                        if let Some(so) = stop.as_object() {
                            define(so, "offset", Value::Number(offset as f64));
                            define(so, "color", Value::string(color));
                        }
                        items.push(stop);
                        define(o, "_stops", it.array_from(items));
                    }
                    Ok(Value::Undefined)
                }));
            }
            Ok(g)
        }));
        let _ = surface;
    }
    {
        let state = state.clone();
        let surface = surface.clone();
        define(&o, "drawImage", it.native("drawImage", 3, move |it, _, args| {
            let src = arg(&args, 0);
            let source_node = match node_of(it, &src) {
                Ok(n) => n,
                Err(_) => return Ok(Value::Undefined),
            };
            let Some(img) = resolve_image(&state, source_node) else { return Ok(Value::Undefined) };
            let (sx, sy, sw, sh, dx, dy, dw, dh) = if args.len() >= 9 {
                (arg(&args, 1).to_number() as f32, arg(&args, 2).to_number() as f32,
                 (arg(&args, 3).to_number() as f32).max(0.0), (arg(&args, 4).to_number() as f32).max(0.0),
                 arg(&args, 5).to_number() as f32, arg(&args, 6).to_number() as f32,
                 (arg(&args, 7).to_number() as f32).max(0.0), (arg(&args, 8).to_number() as f32).max(0.0))
            } else if args.len() >= 5 {
                (0.0, 0.0, img.width as f32, img.height as f32,
                 arg(&args, 1).to_number() as f32, arg(&args, 2).to_number() as f32,
                 (arg(&args, 3).to_number() as f32).max(0.0), (arg(&args, 4).to_number() as f32).max(0.0))
            } else {
                (0.0, 0.0, img.width as f32, img.height as f32,
                 arg(&args, 1).to_number() as f32, arg(&args, 2).to_number() as f32,
                 img.width as f32, img.height as f32)
            };
            let mut s = surface.borrow_mut();
            let filter = s.state.filter.clone();
            let saved = if filter != "none" {
                let w = s.canvas.width.max(1);
                let h = s.canvas.height.max(1);
                Some(std::mem::replace(&mut s.canvas, Canvas::transparent(w, h)))
            } else {
                None
            };
            let (x0, y0) = s.map(dx, dy);
            let (x1, y1) = s.map(dx + dw, dy + dh);
            let clip = s.canvas.bounds();
            let alpha = s.state.alpha;
            if args.len() >= 9 {
                // A source rectangle needs sampling; the fast path can only
                // blit the whole texture.
                if dw > 0.0 && dh > 0.0 && sw > 0.0 && sh > 0.0 {
                    let r = Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
                    let left = r.x.max(clip.x) as i32;
                    let top = r.y.max(clip.y) as i32;
                    let right = (r.x + r.w).min(clip.x + clip.w) as i32;
                    let bottom = (r.y + r.h).min(clip.y + clip.h) as i32;
                    for py in top..bottom {
                        for px in left..right {
                            let u = sx + ((px as f32 + 0.5 - r.x) / r.w) * sw;
                            let v = sy + ((py as f32 + 0.5 - r.y) / r.h) * sh;
                            let mut color = img.sample_bilinear(u, v);
                            color.a = (color.a as f32 * alpha) as u8;
                            s.canvas.blend(px, py, color, 1.0);
                        }
                    }
                }
            } else {
                s.canvas.draw_image_shared(&img, Rect::new(x0, y0, x1 - x0, y1 - y0), clip, 0.0, alpha, true);
            }
            if let Some(saved) = saved {
                let layer = std::mem::replace(&mut s.canvas, saved);
                let layer = filter_canvas(layer, &filter);
                let clip = s.canvas.bounds();
                s.canvas.composite(&layer, clip, 1.0, clip);
            }
            drop(s);
            sync(&state, node, &surface);
            Ok(Value::Undefined)
        }));
    }
    {
        let state = state.clone();
        let surface = surface.clone();
        define(&o, "getImageData", it.native("getImageData", 4, move |it, _, args| {
            let x = arg(&args, 0).to_number() as i32;
            let y = arg(&args, 1).to_number() as i32;
            let w = arg(&args, 2).to_number().max(0.0) as usize;
            let h = arg(&args, 3).to_number().max(0.0) as usize;
            let s = surface.borrow();
            let mut data = Vec::with_capacity(w * h * 4);
            for py in 0..h {
                for px in 0..w {
                    let sx = x + px as i32;
                    let sy = y + py as i32;
                    if sx >= 0 && sy >= 0 && (sx as usize) < s.canvas.width && (sy as usize) < s.canvas.height {
                        let i = (sy as usize * s.canvas.width + sx as usize) * 4;
                        data.extend(s.canvas.pixels[i..i + 4].iter().map(|b| Value::Number(*b as f64)));
                    } else {
                        data.extend([Value::Number(0.0), Value::Number(0.0), Value::Number(0.0), Value::Number(0.0)]);
                    }
                }
            }
            let out = it.object();
            if let Some(oo) = out.as_object() {
                define(oo, "data", it.array_from(data));
                define(oo, "width", Value::Number(w as f64));
                define(oo, "height", Value::Number(h as f64));
            }
            let _ = &state;
            Ok(out)
        }));
    }
    {
        let state = state.clone();
        let surface = surface.clone();
        define(&o, "putImageData", it.native("putImageData", 3, move |it, _, args| {
            let data = arg(&args, 0);
            let dx = arg(&args, 1).to_number() as i32;
            let dy = arg(&args, 2).to_number() as i32;
            let items = array_values(&it.get_member(data.clone(), "data").unwrap_or(Value::Undefined))
                .or_else(|| array_values(&data))
                .unwrap_or_default();
            let mut s = surface.borrow_mut();
            let image_width = it.get_member(data.clone(), "width")
                .ok()
                .map(|v| v.to_number().max(1.0) as usize)
                .unwrap_or(s.width);
            for (i, v) in items.iter().enumerate() {
                let px = dx + (i / 4) as i32 % image_width as i32;
                let py = dy + (i / 4) as i32 / image_width as i32;
                if px >= 0 && py >= 0 && (px as usize) < s.canvas.width && (py as usize) < s.canvas.height {
                    let at = (py as usize * s.canvas.width + px as usize) * 4 + i % 4;
                    s.canvas.pixels[at] = v.to_index() as u8;
                }
            }
            drop(s);
            sync(&state, node, &surface);
            Ok(Value::Undefined)
        }));
    }
    {
        let surface = surface.clone();
        define(&o, "createImageData", it.native("createImageData", 2, move |it, _, args| {
            let w = arg(&args, 0).to_number().max(0.0) as usize;
            let h = arg(&args, 1).to_number().max(0.0) as usize;
            let _ = surface;
            let out = it.object();
            if let Some(oo) = out.as_object() {
                define(oo, "data", it.array_from(vec![Value::Number(0.0); w * h * 4]));
                define(oo, "width", Value::Number(w as f64));
                define(oo, "height", Value::Number(h as f64));
            }
            Ok(out)
        }));
    }
    method!("clip", |it: &mut Interp, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let evenodd = a.first().map(|v| it.to_string(v).map(|s| s == "evenodd").unwrap_or(false)).unwrap_or(false);
        s.clip_path(evenodd);
        Ok(Value::Undefined)
    });
    method!("setLineDash", |it: &mut Interp, _, s: &mut CanvasSurface, a: Vec<Value>| {
        let values = array_values(&arg(&a, 0)).unwrap_or_default();
        let mut dash: Vec<f32> = values
            .iter()
            .map(|v| v.to_number() as f32)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .collect();
        if dash.len() % 2 == 1 {
            let copy = dash.clone();
            dash.extend(copy);
        }
        s.state.line_dash = dash;
        let _ = it;
        Ok(Value::Undefined)
    });
    {
        let surface = surface.clone();
        define(&o, "getLineDash", it.native("getLineDash", 0, move |it, _, _| {
            let s = surface.borrow();
            Ok(it.array_from(s.state.line_dash.iter().map(|v| Value::Number(*v as f64)).collect()))
        }));
    }
    {
        let state = state.clone();
        let surface = surface.clone();
        define(&o, "createPattern", it.native("createPattern", 2, move |it, _, args| {
            let source = arg(&args, 0);
            let node = match node_of(it, &source) {
                Ok(n) => n,
                Err(_) => return Ok(Value::Null),
            };
            let Some(image) = resolve_image(&state, node) else { return Ok(Value::Null) };
            let repeat = it.to_string(&arg(&args, 1)).unwrap_or_default();
            let repeat = match repeat.as_str() {
                "repeat-x" => 1,
                "repeat-y" => 2,
                "no-repeat" => 3,
                _ => 0,
            };
            let mut s = surface.borrow_mut();
            let id = s.next_pattern;
            s.next_pattern = s.next_pattern.wrapping_add(1).max(1);
            s.patterns.insert(id, PatternPaint { image, repeat });
            let pattern = it.object();
            if let Some(po) = pattern.as_object() {
                define(po, "_patternId", Value::Number(id as f64));
                define(po, "setTransform", it.native("setTransform", 1, |_, _, _| Ok(Value::Undefined)));
            }
            Ok(pattern)
        }));
    }
    for name in ["drawFocusIfNeeded", "transform"] {
        define(&o, name, it.native(name, 0, |_, _, _| Ok(Value::Undefined)));
    }
    // Publish the initial transparent backing store too: `toDataURL()` on a
    // context that has not drawn yet still has to describe a real canvas, not
    // a 1x1 placeholder.
    sync(state, node, &surface);
    let mut st = state.borrow_mut();
    st.canvas_contexts.insert(node, obj.clone());
    st.canvas_context_types.insert(node, "2d".into());
    drop(st);
    obj
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    _it: &mut Interp,
    fonts: &FontSystem,
    s: &mut CanvasSurface,
    text: &str,
    x: f32,
    y: f32,
    paint: &Paint,
    alpha: f32,
    stroke: bool,
) {
    use veyra_layout::TextMeasure;
    let spec = font_spec(&s.state.font);
    let width = fonts.measure(text, &spec);
    let (x0, _) = s.map(x, y);
    let align = s.state.text_align.as_str();
    let x0 = if align == "center" {
        x0 - width / 2.0
    } else if align == "right" || align == "end" {
        x0 - width
    } else {
        x0
    };
    let metrics = fonts.metrics(&spec);
    let baseline = if s.state.text_baseline == "top" {
        y + metrics.ascent
    } else if s.state.text_baseline == "middle" {
        y + metrics.ascent / 2.0
    } else if s.state.text_baseline == "bottom" {
        y - metrics.descent
    } else {
        y
    };
    let mut pen = x0;
    let shaped = fonts.shaped_advances(text, &spec);
    for (i, ch) in text.chars().enumerate() {
        if ch == '\n' {
            continue;
        }
        let g = fonts.glyph(&spec, ch);
        let gx = (pen + g.xmin as f32).round() as i32;
        let gy = (baseline - g.ymin as f32 - g.height as f32).round() as i32;
        let color = s.paint_color(paint, pen, baseline);
        if stroke {
            let width = s.state.line_width.max(1.0);
            s.stroke_glyph(&g, gx, gy, color, alpha, width / 2.0);
        } else {
            s.canvas.draw_glyph(&g, gx, gy, color, s.clip(), alpha);
        }
        pen += shaped.as_ref().and_then(|a| a.get(i).copied()).unwrap_or(g.advance);
    }
}
