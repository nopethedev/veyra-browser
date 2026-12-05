//! Canvas 2D: a real software-backed drawing surface.
//!
//! The context keeps the Canvas2D state (styles, transforms, path) and
//! rasterises each operation into a `veyra_paint::Canvas`. The backing pixels
//! are handed to layout painting through `DomState::canvas_images`, so a
//! `<canvas>` is composited at its layout position like an image.

use std::cell::RefCell;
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
    font: String,
    text_align: String,
    text_baseline: String,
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
            font: "10px sans-serif".into(),
            text_align: "start".into(),
            text_baseline: "alphabetic".into(),
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }
}

pub struct CanvasSurface {
    canvas: Canvas,
    state: CtxState,
    stack: Vec<CtxState>,
    path: Vec<SubPath>,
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

    fn paint_color(&self, paint: &Paint, x: f32, y: f32) -> Color {
        match paint {
            Paint::Color(c) => *c,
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
                    self.canvas.blend(x, y, color, alpha);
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
                    self.canvas.blend(x, y, color, cov);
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
                    self.canvas.blend(x, y, color, alpha);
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

fn paint_value(it: &mut Interp, value: &Value, fallback: &Paint) -> Paint {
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

fn sync(state: &Rc<RefCell<DomState>>, node: veyra_dom::NodeId, surface: &Rc<RefCell<CanvasSurface>>) {
    let s = surface.borrow();
    let image = Image::from_rgba(s.canvas.width, s.canvas.height, s.canvas.pixels.clone());
    drop(s);
    let mut st = state.borrow_mut();
    st.canvas_images.insert(node, Arc::new(image));
    st.dirty = true;
    st.mutation_seq = st.mutation_seq.wrapping_add(1);
    st.geom_epoch = st.geom_epoch.wrapping_add(1);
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
        let paint = paint_value(it, &v, &old);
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
                _ => s.state.miter_limit = it.to_string(&v)?.parse::<f32>().unwrap_or(10.0),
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

    macro_rules! method {
        ($name:literal, $f:expr) => {{
            let state = state.clone();
            let surface = surface.clone();
            define(&o, $name, it.native($name, 0, move |it, _, args| {
                let mut s = surface.borrow_mut();
                let r = ($f)(it, &state, &mut s, args);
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
        if m[1].abs() < 0.0001 && m[2].abs() < 0.0001 && m[0] > 0.0 && m[3] > 0.0 {
            let (x0, y0) = s.map(x, y);
            let (x1, y1) = s.map(x + w, y + h);
            match &paint {
                Paint::Color(c) => {
                    let mut c = *c;
                    c.a = (c.a as f32 * alpha) as u8;
                    s.canvas.fill_rect(Rect::new(x0, y0, x1 - x0, y1 - y0), c, s.clip());
                }
                Paint::Gradient(_) => {
                    s.path.clear();
                    s.rect(x, y, w, h);
                    s.fill_polygons(false, &paint, alpha);
                }
            }
        } else {
            s.path.clear();
            s.rect(x, y, w, h);
            s.fill_polygons(false, &paint, alpha);
        }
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
    for name in ["setLineDash", "arcTo", "ellipse", "clip", "createPattern", "drawFocusIfNeeded", "transform"] {
        define(&o, name, it.native(name, 0, |_, _, _| Ok(Value::Undefined)));
    }
    state.borrow_mut().canvas_contexts.insert(node, obj.clone());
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
