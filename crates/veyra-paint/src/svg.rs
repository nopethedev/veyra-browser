//! A compact SVG rasteriser: shapes, paths, transforms, groups and `<use>`.
//!
//! Veyra renders SVG the way Chromium does for icons and logos: the document's
//! `viewBox` is mapped into the element's box, geometry is flattened to
//! polygons and filled with antialiased scanline coverage. Text, filters,
//! clip paths, masks, gradients and markers have their own paint paths; only
//! unsupported SVG animation/scripting is skipped.

use std::collections::HashMap;

use std::rc::Rc;

use veyra_common::Color;
use veyra_css::values::parse_color_value;
use veyra_layout::{FontSpec, SvgStyleOverride, TextMeasure};

use crate::fonts::FontSystem;
use crate::images::Image;

// ---------------------------------------------------------------------------
// Document model
// ---------------------------------------------------------------------------

struct XmlNode {
    tag: String,
    attrs: HashMap<String, String>,
    children: Vec<usize>,
    /// Character data directly inside this element, entities decoded, each
    /// chunk tagged with the number of child elements that preceded it. Text
    /// is interleaved with elements (`A<tspan>B</tspan>C`), so a bare string
    /// would lose the order the runs are laid out in.
    text: Vec<(usize, String)>,
}

struct XmlDoc {
    nodes: Vec<XmlNode>,
    ids: HashMap<String, usize>,
    root: usize,
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == '&' {
            let mut j = i + 1;
            while j < bytes.len() && j - i < 12 && bytes[j] != ';' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == ';' {
                let name: String = bytes[i + 1..j].iter().collect();
                let rep = match name.as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some('\u{a0}'),
                    _ => {
                        if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                        } else if let Some(dec) = name.strip_prefix('#') {
                            dec.parse::<u32>().ok().and_then(char::from_u32)
                        } else {
                            None
                        }
                    }
                };
                if let Some(c) = rep {
                    out.push(c);
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

impl XmlDoc {
    fn parse(src: &str) -> Option<XmlDoc> {
        let mut nodes: Vec<XmlNode> = Vec::new();
        let mut ids = HashMap::new();
        let mut stack: Vec<usize> = Vec::new();
        let bytes = src.as_bytes();
        let mut i = 0;
        let mut root = None;
        while i < bytes.len() {
            if bytes[i] != b'<' {
                // Character data belongs to the element that is open right
                // now. `<text>` needs it: its own run is the text between its
                // child elements, and its box is measured from it.
                let start = i;
                while i < bytes.len() && bytes[i] != b'<' {
                    i += 1;
                }
                if let Some(&top) = stack.last() {
                    if let Ok(chunk) = std::str::from_utf8(&bytes[start..i]) {
                        let decoded = decode_entities(chunk);
                        let pos = nodes[top].children.len();
                        match nodes[top].text.last_mut() {
                            Some((p, s)) if *p == pos => s.push_str(&decoded),
                            _ => nodes[top].text.push((pos, decoded)),
                        }
                    }
                }
                continue;
            }
            // Comments, CDATA, doctype and processing instructions carry no
            // geometry.
            if src[i..].starts_with("<!--") {
                match src[i + 4..].find("-->") {
                    Some(k) => i += 4 + k + 3,
                    None => break,
                }
                continue;
            }
            if src[i..].starts_with("<![CDATA[") {
                match src[i + 9..].find("]]>") {
                    Some(k) => i += 9 + k + 3,
                    None => break,
                }
                continue;
            }
            if src[i..].starts_with("<?") || src[i..].starts_with("<!") {
                match src[i..].find('>') {
                    Some(k) => i += k + 1,
                    None => break,
                }
                continue;
            }
            if src[i..].starts_with("</") {
                if let Some(k) = src[i..].find('>') {
                    let name: String = src[i + 2..i + k].trim().to_lowercase();
                    while let Some(top) = stack.pop() {
                        let tag = nodes[top].tag.clone();
                        if tag == name {
                            break;
                        }
                    }
                    i += k + 1;
                } else {
                    break;
                }
                continue;
            }
            // Start tag.
            let mut j = i + 1;
            let mut name = String::new();
            while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' && bytes[j] != b'/' {
                name.push(bytes[j] as char);
                j += 1;
            }
            let mut attrs = HashMap::new();
            let mut self_closing = false;
            loop {
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= bytes.len() {
                    break;
                }
                if bytes[j] == b'>' {
                    j += 1;
                    break;
                }
                if bytes[j] == b'/' {
                    self_closing = true;
                    j += 1;
                    continue;
                }
                let mut key = String::new();
                while j < bytes.len()
                    && !bytes[j].is_ascii_whitespace()
                    && bytes[j] != b'='
                    && bytes[j] != b'>'
                    && bytes[j] != b'/'
                {
                    key.push(bytes[j] as char);
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let mut value = String::new();
                if j < bytes.len() && bytes[j] == b'=' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                        let quote = bytes[j];
                        j += 1;
                        let start = j;
                        while j < bytes.len() && bytes[j] != quote {
                            j += 1;
                        }
                        value = decode_entities(&src[start..j]);
                        j += 1;
                    } else {
                        let start = j;
                        while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                            j += 1;
                        }
                        value = decode_entities(&src[start..j]);
                    }
                }
                if !key.is_empty() {
                    attrs.insert(key.to_lowercase(), value);
                }
            }
            if !name.is_empty() {
                let tag = name.to_lowercase();
                let idx = nodes.len();
                if let Some(id) = attrs.get("id") {
                    if !id.is_empty() {
                        ids.insert(id.clone(), idx);
                    }
                }
                nodes.push(XmlNode { tag, attrs, children: Vec::new(), text: Vec::new() });
                if let Some(&parent) = stack.last() {
                    nodes[parent].children.push(idx);
                } else if root.is_none() {
                    root = Some(idx);
                }
                if !self_closing {
                    stack.push(idx);
                }
            }
            i = j;
        }
        let root = root?;
        Some(XmlDoc { nodes, ids, root })
    }

    fn attr(&self, node: usize, name: &str) -> Option<&str> {
        self.nodes[node].attrs.get(name).map(|s| s.as_str())
    }
}

/// Folds stylesheet declarations into a parsed SVG fragment's attributes.
/// Entries follow document pre-order; attributes absent from the list keep the
/// markup's presentation attribute.
fn apply_style_overrides(doc: &mut XmlDoc, overrides: &[SvgStyleOverride]) {
    if overrides.is_empty() {
        return;
    }
    let mut order = Vec::new();
    let mut stack = vec![doc.root];
    while let Some(node) = stack.pop() {
        order.push(node);
        for child in doc.nodes[node].children.iter().rev() {
            stack.push(*child);
        }
    }
    for (node, ov) in order.into_iter().zip(overrides) {
        for (name, value) in &ov.attrs {
            doc.nodes[node].attrs.insert(name.clone(), value.clone());
        }
    }
}

impl XmlDoc {
    fn number(&self, node: usize, name: &str) -> Option<f32> {
        self.attr(node, name).and_then(parse_number)
    }
}

/// Collapses the ASCII whitespace SVG strips by default (`xml:space`
/// `default`): runs become one space and the ends are trimmed. U+00A0 is not
/// whitespace here — `&nbsp;` is a glyph with an advance and must stay.
/// SVG's default whitespace handling: collapse runs, but keep one space at
/// either edge of a text chunk. A trailing space before a `<tspan>` is how
/// authors write `SVG <tspan>Text</tspan>`, and trimming it closes the gap.
fn collapse_text_ws(text: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            space = true;
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(ch);
        }
    }
    if space {
        out.push(' ');
    }
    out
}

fn collapse_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_ascii_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(ch);
    }
    out
}

/// `font-size: large` and friends, as the CSS absolute-size keywords.
fn keyword_font_size(value: &str) -> Option<f32> {
    match value {
        "xx-small" => Some(9.0),
        "x-small" => Some(10.0),
        "small" => Some(13.0),
        "medium" => Some(16.0),
        "large" => Some(18.0),
        "x-large" => Some(24.0),
        "xx-large" => Some(32.0),
        _ => None,
    }
}

fn font_weight(value: &str) -> Option<u16> {
    match value {
        "normal" => Some(400),
        "bold" | "bolder" => Some(700),
        "lighter" => Some(300),
        _ => value.parse::<u16>().ok().filter(|w| *w > 0),
    }
}

/// Parses a leading number, ignoring a trailing unit (`24px`, `100%`).
fn parse_number(text: &str) -> Option<f32> {
    let t = text.trim();
    let end = t
        .char_indices()
        .find(|(i, c)| {
            !(*c).is_ascii_digit()
                && *c != '.'
                && *c != '-'
                && *c != '+'
                && !((*c == 'e' || *c == 'E') && *i > 0)
        })
        .map(|(i, _)| i)
        .unwrap_or(t.len());
    t[..end].parse::<f32>().ok()
}

/// Splits a CSS/SVG length into its numeric part and its unit suffix.
fn length_parts(text: &str) -> Option<(f32, &str)> {
    let t = text.trim();
    let bytes = t.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut digits = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let save = i;
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            i = save;
        }
    }
    let value = t[..i].parse::<f32>().ok()?;
    Some((value, t[i..].trim()))
}

/// Resolves an SVG/CSS length to user units. A percentage uses `percent_basis`
/// (viewport width or height for shapes, or the normalized diagonal for
/// stroke widths). Unknown units are invalid and return `default`.
fn length_value(text: &str, default: f32, percent_basis: f32, font_size: f32) -> f32 {
    let Some((value, unit)) = length_parts(text) else { return default };
    let unit = unit.to_ascii_lowercase();
    match unit.as_str() {
        "%" => value / 100.0 * percent_basis,
        "" | "px" => value,
        "em" => value * font_size,
        "ex" => value * font_size * 0.5,
        "rem" => value * 16.0,
        "pt" => value * 4.0 / 3.0,
        "pc" => value * 16.0,
        "in" => value * 96.0,
        "cm" => value * 96.0 / 2.54,
        "mm" => value * 96.0 / 25.4,
        _ => default,
    }
}

/// Parses a non-percentage CSS length with units.
fn unit_length(text: &str, font_size: f32) -> Option<f32> {
    let (value, unit) = length_parts(text)?;
    let scale = match unit.to_ascii_lowercase().as_str() {
        "" | "px" => 1.0,
        "em" => font_size,
        "ex" => font_size * 0.5,
        "rem" => 16.0,
        "pt" => 4.0 / 3.0,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        _ => return None,
    };
    Some(value * scale)
}

/// Resolves a text positioning attribute (`x`, `y`, `dx`, `dy`,
/// `textLength`): percentages use the viewport axis, CSS units use the
/// element's font size.
fn text_length_attr(
    doc: &XmlDoc,
    node: usize,
    name: &str,
    viewport: (f32, f32),
    font_size: f32,
) -> Option<f32> {
    let raw = doc.attr(node, name)?;
    let basis = if matches!(name, "x" | "dx" | "textlength") { viewport.0 } else { viewport.1 };
    Some(length_value(raw, 0.0, basis, font_size))
}

/// Opacity accepts a number or a CSS percentage, clamped to 0..1.
fn parse_opacity(value: &str) -> Option<f32> {
    let t = value.trim();
    let v = if let Some(p) = t.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? / 100.0
    } else {
        t.parse::<f32>().ok()?
    };
    Some(v.clamp(0.0, 1.0))
}

/// SVG `points` is a list of bare numbers only (no percentages or CSS units,
/// matching Chromium); any invalid token makes the whole list invalid.
fn point_list(text: &str) -> Option<Vec<(f32, f32)>> {
    let mut vals = Vec::new();
    for tok in text.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()) {
        let v = tok.trim().parse::<f32>().ok().filter(|v| v.is_finite())?;
        vals.push(v);
    }
    if vals.len() % 2 != 0 {
        return None;
    }
    Some(vals.chunks_exact(2).map(|p| (p[0], p[1])).collect())
}

// ---------------------------------------------------------------------------
// Transforms
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Affine([f32; 6]);

impl Affine {
    fn identity() -> Affine {
        Affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }

    fn multiply(&self, o: &Affine) -> Affine {
        let [a, b, c, d, e, f] = self.0;
        let [a2, b2, c2, d2, e2, f2] = o.0;
        Affine([
            a * a2 + c * b2,
            b * a2 + d * b2,
            a * c2 + c * d2,
            b * c2 + d * d2,
            a * e2 + c * f2 + e,
            b * e2 + d * f2 + f,
        ])
    }

    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    fn translate(x: f32, y: f32) -> Affine {
        Affine([1.0, 0.0, 0.0, 1.0, x, y])
    }

    fn scale(x: f32, y: f32) -> Affine {
        Affine([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    fn rotate(deg: f32, cx: f32, cy: f32) -> Affine {
        let r = deg.to_radians();
        let (s, c) = (r.sin(), r.cos());
        Affine::translate(cx, cy)
            .multiply(&Affine([c, s, -s, c, 0.0, 0.0]))
            .multiply(&Affine::translate(-cx, -cy))
    }

    /// Inverse of a 2D affine transform, or identity for a singular matrix.
    fn inverse(&self) -> Affine {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if det.abs() < 1e-9 {
            return Affine::identity();
        }
        let id = 1.0 / det;
        Affine([
            d * id,
            -b * id,
            -c * id,
            a * id,
            (c * f - d * e) * id,
            (b * e - a * f) * id,
        ])
    }

    fn axis_scale(&self) -> f32 {
        self.0[0].abs().max(self.0[3].abs()).max(0.01)
    }

}

/// Parsed SVG `preserveAspectRatio`: alignment, meet/slice and `none`.
#[derive(Clone, Copy)]
struct PreserveAspect {
    ax: f32,
    ay: f32,
    slice: bool,
    stretch: bool,
}

impl Default for PreserveAspect {
    fn default() -> Self {
        PreserveAspect { ax: 0.5, ay: 0.5, slice: false, stretch: false }
    }
}

fn parse_preserve_aspect(raw: Option<&str>) -> PreserveAspect {
    let Some(raw) = raw else { return PreserveAspect::default() };
    let mut tokens = raw.split_whitespace();
    let mut first = tokens.next().unwrap_or("");
    if first.eq_ignore_ascii_case("defer") {
        first = tokens.next().unwrap_or("");
    }
    if first.eq_ignore_ascii_case("none") {
        return PreserveAspect { ax: 0.0, ay: 0.0, slice: false, stretch: true };
    }
    let ax = if first.starts_with("xMin") {
        0.0
    } else if first.starts_with("xMax") {
        1.0
    } else {
        0.5
    };
    let ay = if first.contains("YMin") {
        0.0
    } else if first.contains("YMax") {
        1.0
    } else {
        0.5
    };
    let valid = (first.starts_with("xMin") || first.starts_with("xMid") || first.starts_with("xMax"))
        && (first.contains("YMin") || first.contains("YMid") || first.contains("YMax"));
    if !valid {
        return PreserveAspect::default();
    }
    let slice = tokens.next().map(|t| t.eq_ignore_ascii_case("slice")).unwrap_or(false);
    PreserveAspect { ax, ay, slice, stretch: false }
}

fn view_box_affine(vb: (f32, f32, f32, f32), vw: f32, vh: f32, ratio: PreserveAspect) -> Affine {
    let (x, y, w, h) = vb;
    if w <= 0.0 || h <= 0.0 {
        return Affine::identity();
    }
    let (sx, sy) = (vw / w, vh / h);
    let (sx, sy) = if ratio.stretch {
        (sx, sy)
    } else {
        let s = if ratio.slice { sx.max(sy) } else { sx.min(sy) };
        (s, s)
    };
    let tx = -x * sx + (vw - w * sx) * ratio.ax;
    let ty = -y * sy + (vh - h * sy) * ratio.ay;
    Affine([sx, 0.0, 0.0, sy, tx, ty])
}

/// Maps a viewBox using the `preserveAspectRatio` attribute of `node`.
fn view_box_mapped(
    doc: &XmlDoc,
    node: usize,
    vb: (f32, f32, f32, f32),
    vw: f32,
    vh: f32,
) -> Affine {
    view_box_affine(vb, vw, vh, parse_preserve_aspect(doc.attr(node, "preserveaspectratio")))
}

#[derive(Clone)]
struct GradientStop {
    offset: f32,
    color: Color,
}

#[derive(Clone)]
enum GradientKind {
    Linear { x1: f32, y1: f32, x2: f32, y2: f32 },
    Radial { cx: f32, cy: f32, r: f32, fx: f32, fy: f32 },
}

#[derive(Clone, Copy, PartialEq)]
enum Spread {
    Pad,
    Repeat,
    Reflect,
}

#[derive(Clone)]
struct GradientPaint {
    kind: GradientKind,
    stops: Vec<GradientStop>,
    /// Device pixel -> gradient coordinate system.
    inverse: Affine,
    spread: Spread,
}

#[derive(Clone)]
struct PatternPaint {
    tile: Rc<Raster>,
    /// Device pixel -> tile pixel coordinate.
    inverse: Affine,
    width: usize,
    height: usize,
}

#[derive(Clone)]
enum Paint {
    Solid(Color),
    Gradient(GradientPaint),
    Pattern(PatternPaint),
}

fn spread_offset(t: f32, spread: Spread) -> f32 {
    match spread {
        Spread::Pad => t.clamp(0.0, 1.0),
        Spread::Repeat => t - t.floor(),
        Spread::Reflect => {
            let u = t - 2.0 * (t / 2.0).floor();
            if u > 1.0 { 2.0 - u } else { u }
        }
    }
}

fn gradient_color(stops: &[GradientStop], t: f32) -> Color {
    if stops.is_empty() {
        return Color::TRANSPARENT;
    }
    if t <= stops[0].offset {
        return stops[0].color;
    }
    for pair in stops.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if t <= b.offset {
            let span = (b.offset - a.offset).max(1e-6);
            let f = ((t - a.offset) / span).clamp(0.0, 1.0);
            let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * f).round() as u8;
            return Color::rgba(
                mix(a.color.r, b.color.r),
                mix(a.color.g, b.color.g),
                mix(a.color.b, b.color.b),
                mix(a.color.a, b.color.a),
            );
        }
    }
    stops[stops.len() - 1].color
}

impl Paint {
    fn sample(&self, x: f32, y: f32) -> Color {
        match self {
            Paint::Solid(color) => *color,
            Paint::Gradient(g) => {
                let (x, y) = g.inverse.apply(x, y);
                let t = match g.kind {
                    GradientKind::Linear { x1, y1, x2, y2 } => {
                        let (dx, dy) = (x2 - x1, y2 - y1);
                        let len2 = dx * dx + dy * dy;
                        if len2 < 1e-9 {
                            0.0
                        } else {
                            ((x - x1) * dx + (y - y1) * dy) / len2
                        }
                    }
                    GradientKind::Radial { cx, cy, r, fx, fy } => {
                        let r = r.max(1e-4);
                        // Parameter along the ray from the focus: 0 at the
                        // focus, 1 where the ray meets the gradient circle.
                        // Solving the quadratic is what makes the highlight
                        // sit at (fx, fy) instead of bending around it.
                        let dx = x - fx;
                        let dy = y - fy;
                        let a = dx * dx + dy * dy;
                        if a < 1e-8 {
                            0.0
                        } else {
                            let ox = fx - cx;
                            let oy = fy - cy;
                            let b = 2.0 * (ox * dx + oy * dy);
                            let c = ox * ox + oy * oy - r * r;
                            let disc = b * b - 4.0 * a * c;
                            if disc < 0.0 {
                                1.0
                            } else {
                                let t = (-b + disc.sqrt()) / (2.0 * a);
                                if t > 1e-4 { 1.0 / t } else { 1.0 }
                            }
                        }
                    }
                };
                gradient_color(&g.stops, spread_offset(t, g.spread))
            }
            Paint::Pattern(p) => {
                if p.width == 0 || p.height == 0 {
                    return Color::TRANSPARENT;
                }
                let (x, y) = p.inverse.apply(x, y);
                let mut tx = x.floor() as i64 % p.width as i64;
                let mut ty = y.floor() as i64 % p.height as i64;
                if tx < 0 { tx += p.width as i64; }
                if ty < 0 { ty += p.height as i64; }
                let ix = (tx as usize).min(p.width - 1);
                let iy = (ty as usize).min(p.height - 1);
                let i = (iy * p.width + ix) * 4;
                Color::rgba(
                    (p.tile.pixels[i].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (p.tile.pixels[i + 1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (p.tile.pixels[i + 2].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (p.tile.pixels[i + 3].clamp(0.0, 1.0) * 255.0).round() as u8,
                )
            }
        }
    }

    fn alpha(&self) -> f32 {
        match self {
            Paint::Solid(c) => c.a as f32 / 255.0,
            _ => 1.0,
        }
    }
}

fn parse_transform(text: &str) -> Affine {
    let mut out = Affine::identity();
    let bytes: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_whitespace() || bytes[i] == ',') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_alphabetic()) {
            i += 1;
        }
        if start == i {
            i += 1;
            continue;
        }
        let name: String = bytes[start..i].iter().collect::<String>().to_lowercase();
        while i < bytes.len() && bytes[i] != '(' {
            i += 1;
        }
        i += 1;
        let arg_start = i;
        while i < bytes.len() && bytes[i] != ')' {
            i += 1;
        }
        let args: Vec<f32> = bytes[arg_start..i.min(bytes.len())]
            .iter()
            .collect::<String>()
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(parse_number)
            .collect();
        i += 1;
        let t = match name.as_str() {
            "matrix" if args.len() >= 6 => Affine([args[0], args[1], args[2], args[3], args[4], args[5]]),
            "translate" if !args.is_empty() => Affine::translate(args[0], *args.get(1).unwrap_or(&0.0)),
            "scale" if !args.is_empty() => Affine::scale(args[0], *args.get(1).unwrap_or(&args[0])),
            "rotate" if !args.is_empty() => {
                Affine::rotate(args[0], *args.get(1).unwrap_or(&0.0), *args.get(2).unwrap_or(&0.0))
            }
            "skewx" if !args.is_empty() => Affine([1.0, 0.0, args[0].to_radians().tan(), 1.0, 0.0, 0.0]),
            "skewy" if !args.is_empty() => Affine([1.0, args[0].to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            _ => Affine::identity(),
        };
        out = out.multiply(&t);
    }
    out
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Cmd {
    Move(f32, f32),
    Line(f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Quad(f32, f32, f32, f32),
    /// Elliptical arc from the current point to `(x, y)`. Kept as one command
    /// so marker vertices do not follow its flattened samples.
    Arc { rx: f32, ry: f32, rot: f32, large: bool, sweep: bool, x: f32, y: f32 },
    Close,
}

struct PathScanner<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> PathScanner<'a> {
    fn new(s: &'a str) -> Self {
        PathScanner { s: s.as_bytes(), i: 0 }
    }

    fn skip_sep(&mut self) {
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c.is_ascii_whitespace() || c == b',' {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_sep();
        self.s.get(self.i).copied()
    }

    /// SVG path arc flags are single characters, not numbers: in
    /// `a3 3 0 116 0` the two flags are `1` and `1` and the endpoint is `6 0`.
    /// Reading them with `number()` consumed `116` as the large-arc flag and
    /// lost the endpoint, collapsing minified icons to a dot.
    fn flag(&mut self) -> Option<bool> {
        self.skip_sep();
        match self.s.get(self.i) {
            Some(b'0') => {
                self.i += 1;
                Some(false)
            }
            Some(b'1') => {
                self.i += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn number(&mut self) -> Option<f32> {
        self.skip_sep();
        let start = self.i;
        if self.i < self.s.len() && (self.s[self.i] == b'-' || self.s[self.i] == b'+') {
            self.i += 1;
        }
        let mut seen_dot = false;
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !seen_dot {
                seen_dot = true;
                self.i += 1;
            } else if c == b'e' || c == b'E' {
                self.i += 1;
                if self.i < self.s.len() && (self.s[self.i] == b'-' || self.s[self.i] == b'+') {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
        if start == self.i {
            return None;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse::<f32>().ok()
    }
}

fn flatten_cubic(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), out: &mut Vec<(f32, f32)>) {
    let approx = (p0.0 - p1.0).hypot(p0.1 - p1.1)
        + (p1.0 - p2.0).hypot(p1.1 - p2.1)
        + (p2.0 - p3.0).hypot(p2.1 - p3.1);
    let steps = ((approx / 3.0).ceil() as usize).clamp(4, 48);
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let mt = 1.0 - t;
        let x = mt * mt * mt * p0.0 + 3.0 * mt * mt * t * p1.0 + 3.0 * mt * t * t * p2.0 + t * t * t * p3.0;
        let y = mt * mt * mt * p0.1 + 3.0 * mt * mt * t * p1.1 + 3.0 * mt * t * t * p2.1 + t * t * t * p3.1;
        out.push((x, y));
    }
}

fn flatten_quad(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), out: &mut Vec<(f32, f32)>) {
    let approx = (p0.0 - p1.0).hypot(p0.1 - p1.1) + (p1.0 - p2.0).hypot(p1.1 - p2.1);
    let steps = ((approx / 3.0).ceil() as usize).clamp(4, 40);
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let mt = 1.0 - t;
        let x = mt * mt * p0.0 + 2.0 * mt * t * p1.0 + t * t * p2.0;
        let y = mt * mt * p0.1 + 2.0 * mt * t * p1.1 + t * t * p2.1;
        out.push((x, y));
    }
}

/// Endpoint-parameterisation elliptical arc, flattened (SVG 1.1 F.6).
#[allow(clippy::too_many_arguments)]
fn flatten_arc(
    from: (f32, f32),
    to: (f32, f32),
    rx: f32,
    ry: f32,
    rotation: f32,
    large_arc: bool,
    sweep: bool,
    out: &mut Vec<(f32, f32)>,
) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || (from.0 == to.0 && from.1 == to.1) {
        out.push(to);
        return;
    }
    let phi = rotation.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();
    let dx2 = (from.0 - to.0) / 2.0;
    let dy2 = (from.1 - to.1) / 2.0;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = if den > 0.0 { (num.max(0.0) / den).sqrt() } else { 0.0 };
    if large_arc == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos_phi * cxp - sin_phi * cyp + (from.0 + to.0) / 2.0;
    let cy = sin_phi * cxp + cos_phi * cyp + (from.1 + to.1) / 2.0;
    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let dot = ux * vx + uy * vy;
        let len = (ux.hypot(uy) * vx.hypot(vy)).max(1e-6);
        let mut a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };
    let theta1 = angle(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dtheta = angle((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f32::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f32::consts::TAU;
    }
    let steps = ((dtheta.abs() / (std::f32::consts::PI / 24.0)).ceil() as usize).clamp(2, 64);
    for i in 1..=steps {
        let t = theta1 + dtheta * (i as f32 / steps as f32);
        let (sin_t, cos_t) = t.sin_cos();
        let x = cx + rx * cos_t * cos_phi - ry * sin_t * sin_phi;
        let y = cy + rx * cos_t * sin_phi + ry * sin_t * cos_phi;
        out.push((x, y));
    }
}

/// Flattens a `d` attribute into polylines in user space.
fn flatten_path(d: &str) -> Vec<Vec<(f32, f32)>> {
    let cmds = parse_path(d);
    let mut out: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut cur = (0.0f32, 0.0f32);
    let mut start = (0.0f32, 0.0f32);
    let mut last_ctrl: Option<(f32, f32)> = None;
    for cmd in cmds {
        match cmd {
            Cmd::Move(x, y) => {
                out.push(vec![(x, y)]);
                cur = (x, y);
                start = cur;
                last_ctrl = None;
            }
            Cmd::Line(x, y) => {
                if out.is_empty() {
                    out.push(vec![cur]);
                }
                out.last_mut().unwrap().push((x, y));
                cur = (x, y);
                last_ctrl = None;
            }
            Cmd::Cubic(x1, y1, x2, y2, x, y) => {
                if out.is_empty() {
                    out.push(vec![cur]);
                }
                let mut pts = Vec::new();
                flatten_cubic(cur, (x1, y1), (x2, y2), (x, y), &mut pts);
                out.last_mut().unwrap().extend(pts);
                last_ctrl = Some((x2, y2));
                cur = (x, y);
            }
            Cmd::Quad(x1, y1, x, y) => {
                if out.is_empty() {
                    out.push(vec![cur]);
                }
                let mut pts = Vec::new();
                flatten_quad(cur, (x1, y1), (x, y), &mut pts);
                out.last_mut().unwrap().extend(pts);
                last_ctrl = Some((x1, y1));
                cur = (x, y);
            }
            Cmd::Arc { rx, ry, rot, large, sweep, x, y } => {
                if out.is_empty() {
                    out.push(vec![cur]);
                }
                let mut pts = Vec::new();
                flatten_arc(cur, (x, y), rx, ry, rot, large, sweep, &mut pts);
                out.last_mut().unwrap().extend(pts);
                last_ctrl = None;
                cur = (x, y);
            }
            Cmd::Close => {
                if let Some(first) = out.last().and_then(|p| p.first().copied()) {
                    if out.last().map(|p| p.len() > 1).unwrap_or(false) {
                        out.last_mut().unwrap().push(first);
                    }
                    cur = start;
                }
                last_ctrl = None;
            }
        }
    }
    let _ = last_ctrl;
    out
}

fn parse_path(d: &str) -> Vec<Cmd> {
            let mut s = PathScanner::new(d);
        let mut out = Vec::new();
        let mut cur = (0.0f32, 0.0f32);
        let mut start = (0.0f32, 0.0f32);
        let mut prev_ctrl: Option<(f32, f32)> = None;
        let mut last_cmd = b'M';
        let mut bad = false;
    loop {
        let Some(mut c) = s.peek() else { break };
        if c.is_ascii_alphabetic() {
            s.i += 1;
        } else {
            c = match last_cmd {
                b'M' => b'L',
                b'm' => b'l',
                other => other,
            };
        }
        last_cmd = c;
        let rel = c.is_ascii_lowercase();
        let cmd = c.to_ascii_uppercase();
        macro_rules! num {
            () => {
                match s.number() {
                    Some(v) => v,
                    None => { bad = true; break; }
                }
            };
        }
        macro_rules! flag {
            () => {
                match s.flag() {
                    Some(v) => v,
                    None => { bad = true; break; }
                }
            };
        }
        match cmd {
            b'M' => {
                let x = num!();
                let y = num!();
                let (x, y) = if rel { (cur.0 + x, cur.1 + y) } else { (x, y) };
                cur = (x, y);
                start = cur;
                out.push(Cmd::Move(x, y));
                prev_ctrl = None;
            }
            b'L' => {
                let x = num!();
                let y = num!();
                let (x, y) = if rel { (cur.0 + x, cur.1 + y) } else { (x, y) };
                cur = (x, y);
                out.push(Cmd::Line(x, y));
                prev_ctrl = None;
            }
            b'H' => {
                let x = num!();
                let x = if rel { cur.0 + x } else { x };
                cur = (x, cur.1);
                out.push(Cmd::Line(x, cur.1));
                prev_ctrl = None;
            }
            b'V' => {
                let y = num!();
                let y = if rel { cur.1 + y } else { y };
                cur = (cur.0, y);
                out.push(Cmd::Line(cur.0, y));
                prev_ctrl = None;
            }
            b'C' => {
                let x1 = num!();
                let y1 = num!();
                let x2 = num!();
                let y2 = num!();
                let x = num!();
                let y = num!();
                let (x1, y1, x2, y2, x, y) = if rel {
                    (cur.0 + x1, cur.1 + y1, cur.0 + x2, cur.1 + y2, cur.0 + x, cur.1 + y)
                } else {
                    (x1, y1, x2, y2, x, y)
                };
                out.push(Cmd::Cubic(x1, y1, x2, y2, x, y));
                prev_ctrl = Some((x2, y2));
                cur = (x, y);
            }
            b'S' => {
                let x2 = num!();
                let y2 = num!();
                let x = num!();
                let y = num!();
                let (x2, y2, x, y) = if rel {
                    (cur.0 + x2, cur.1 + y2, cur.0 + x, cur.1 + y)
                } else {
                    (x2, y2, x, y)
                };
                let (x1, y1) = match prev_ctrl {
                    Some((px, py)) => (2.0 * cur.0 - px, 2.0 * cur.1 - py),
                    None => cur,
                };
                out.push(Cmd::Cubic(x1, y1, x2, y2, x, y));
                prev_ctrl = Some((x2, y2));
                cur = (x, y);
            }
            b'Q' => {
                let x1 = num!();
                let y1 = num!();
                let x = num!();
                let y = num!();
                let (x1, y1, x, y) = if rel {
                    (cur.0 + x1, cur.1 + y1, cur.0 + x, cur.1 + y)
                } else {
                    (x1, y1, x, y)
                };
                out.push(Cmd::Quad(x1, y1, x, y));
                prev_ctrl = Some((x1, y1));
                cur = (x, y);
            }
            b'T' => {
                let x = num!();
                let y = num!();
                let (x, y) = if rel { (cur.0 + x, cur.1 + y) } else { (x, y) };
                let (x1, y1) = match prev_ctrl {
                    Some((px, py)) => (2.0 * cur.0 - px, 2.0 * cur.1 - py),
                    None => cur,
                };
                out.push(Cmd::Quad(x1, y1, x, y));
                prev_ctrl = Some((x1, y1));
                cur = (x, y);
            }
            b'A' => {
                let rx = num!();
                let ry = num!();
                let rot = num!();
                let large = flag!();
                let sweep = flag!();
                let x = num!();
                let y = num!();
                let (x, y) = if rel { (cur.0 + x, cur.1 + y) } else { (x, y) };
                out.push(Cmd::Arc { rx, ry, rot, large, sweep, x, y });
                cur = (x, y);
                prev_ctrl = None;
            }
            b'Z' => {
                out.push(Cmd::Close);
                cur = start;
                prev_ctrl = None;
            }
            _ => { bad = true; break; }
        }
        // A command letter is optional between coordinate sets; `peek` handles
        // that by reusing the last command.
        if s.peek() == Some(b'Z') || s.peek() == Some(b'z') {
            s.i += 1;
            out.push(Cmd::Close);
            cur = start;
            prev_ctrl = None;
        }
    }
    if bad { Vec::new() } else { out }
}

// ---------------------------------------------------------------------------
// Style
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Clone)]
struct Style {
    fill: Option<Color>,
    /// `fill="url(#id)"`: resolved against the document at paint time, when
    /// the shape's user-space box is known.
    fill_url: Option<String>,
    fill_opacity: f32,
    stroke: Option<Color>,
    stroke_url: Option<String>,
    stroke_opacity: f32,
    stroke_width: f32,
    /// A percentage `stroke-width`, relative to the viewport's normalized
    /// diagonal. Kept separate because the viewport is only known at paint
    /// time (and changes inside nested `<svg>` elements).
    stroke_width_pct: Option<f32>,
    /// Raw `stroke-dasharray` and `stroke-dashoffset` values; percentages and
    /// units resolve at paint time against the active viewport.
    dasharray: Option<String>,
    dashoffset: Option<String>,
    even_odd: bool,
    opacity: f32,
    cap: LineCap,
    // Text. These inherit down the tree exactly like the paint properties, so
    // a `<tspan>` with no `font-size` measures with its `<text>`'s.
    font_size: f32,
    font_family: String,
    font_weight: u16,
    font_italic: bool,
    letter_spacing: f32,
    anchor: Anchor,
    /// Non-inherited paint effects. `render_node` captures these on the
    /// element that declares them and clears them before walking children.
    clip_path: Option<String>,
    mask: Option<String>,
    filter: Option<String>,
    /// Marker properties inherit, so a `<g marker-mid="url(#dot)">` applies
    /// to every path in the group.
    marker_start: Option<String>,
    marker_mid: Option<String>,
    marker_end: Option<String>,
}

/// Where a text run sits relative to the anchor point, `text-anchor`.
#[derive(Clone, Copy, PartialEq)]
enum Anchor {
    Start,
    Middle,
    End,
}

/// Extracts the id from `url(#id)` in a paint or effect attribute.
fn paint_url(value: &str) -> Option<String> {
    let v = value.trim();
    if !v.starts_with("url(") {
        return None;
    }
    let inner = v[4..].trim_start().strip_prefix('#')?;
    let end = inner.find(')').unwrap_or(inner.len());
    let id = inner[..end].trim();
    if id.is_empty() { None } else { Some(id.to_string()) }
}

impl Style {
    fn initial() -> Style {
        Style {
            fill: Some(Color::BLACK),
            fill_url: None,
            fill_opacity: 1.0,
            stroke: None,
            stroke_url: None,
            stroke_opacity: 1.0,
            stroke_width: 1.0,
            stroke_width_pct: None,
            dasharray: None,
            dashoffset: None,
            even_odd: false,
            opacity: 1.0,
            cap: LineCap::Butt,
            // The CSS initial font size. A page's own cascade usually
            // overrides it; `element_boxes_with` passes those values in.
            font_size: 16.0,
            font_family: String::new(),
            font_weight: 400,
            font_italic: false,
            letter_spacing: 0.0,
            anchor: Anchor::Start,
            clip_path: None,
            mask: None,
            filter: None,
            marker_start: None,
            marker_mid: None,
            marker_end: None,
        }
    }

    /// Replaces the font properties with a computed style the engine resolved,
    /// which is how `font-size: 24px` from a stylesheet reaches an SVG run.
    fn apply_font(&mut self, f: &SvgFont) {
        if f.flags & SvgFont::FONT_SIZE != 0 {
            self.font_size = f.size;
        }
        if f.flags & SvgFont::FAMILY != 0 && !f.family.is_empty() {
            self.font_family = f.family.clone();
        }
        if f.flags & SvgFont::WEIGHT != 0 && f.weight > 0 {
            self.font_weight = f.weight;
        }
        if f.flags & SvgFont::ITALIC != 0 {
            self.font_italic = f.italic;
        }
        if f.flags & SvgFont::LETTER_SPACING != 0 {
            self.letter_spacing = f.letter_spacing;
        }
        self.anchor = match f.anchor {
            1 => Anchor::Middle,
            2 => Anchor::End,
            3 => self.anchor,
            _ => Anchor::Start,
        };
    }

    fn font_spec(&self) -> FontSpec {
        FontSpec {
            family: self.font_family.clone(),
            size: self.font_size.max(0.1),
            weight: self.font_weight,
            italic: self.font_italic,
            letter_spacing: self.letter_spacing,
        }
    }

    /// Resolves `stroke-width` for the current viewport: percentage widths use
    /// the SVG normalized diagonal, `sqrt(w^2 + h^2) / sqrt(2)`.
    fn resolved_stroke_width(&self, viewport: (f32, f32)) -> f32 {
        if let Some(p) = self.stroke_width_pct {
            let diag = (viewport.0 * viewport.0 + viewport.1 * viewport.1).sqrt() / 2.0f32.sqrt();
            p / 100.0 * diag
        } else {
            self.stroke_width
        }
    }

    /// Resolves a dash pattern and offset against the current viewport. An odd
    /// token count repeats to make an even list, as SVG requires; invalid,
    /// negative or all-zero patterns draw a solid stroke.
    fn resolved_dash(&self, viewport: (f32, f32), font_size: f32) -> (Option<Vec<f32>>, f32) {
        let diag = (viewport.0 * viewport.0 + viewport.1 * viewport.1).sqrt() / 2.0f32.sqrt();
        let offset = self
            .dashoffset
            .as_deref()
            .and_then(|raw| {
                let v = length_value(raw, f32::NAN, diag, font_size);
                v.is_finite().then_some(v)
            })
            .unwrap_or(0.0);
        let pattern = self.dasharray.as_deref().and_then(|raw| {
            let text = raw.trim();
            if text.eq_ignore_ascii_case("none") {
                return None;
            }
            let mut vals: Vec<f32> = Vec::new();
            for tok in text.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()) {
                let v = length_value(tok, f32::NAN, diag, font_size);
                if !v.is_finite() || v < 0.0 {
                    return None;
                }
                vals.push(v);
            }
            if vals.is_empty() {
                return None;
            }
            if vals.len() % 2 == 1 {
                let copy = vals.clone();
                vals.extend(copy);
            }
            if vals.iter().sum::<f32>() <= 1e-6 {
                return None;
            }
            Some(vals)
        });
        (pattern, offset)
    }

    /// Applies the presentation attributes and inline `style` of one element.
    fn apply(&mut self, doc: &XmlDoc, node: usize, current: Color) {
        let mut set = |name: &str, value: &str| match name {
            "fill" => {
                if let Some(id) = paint_url(value) {
                    self.fill_url = Some(id);
                    self.fill = None;
                } else {
                    self.fill_url = None;
                    self.fill = if value.trim() == "none" {
                        None
                    } else {
                        parse_color_value(value, current)
                    };
                }
            }
            "stroke" => {
                if let Some(id) = paint_url(value) {
                    self.stroke_url = Some(id);
                    self.stroke = None;
                } else {
                    self.stroke_url = None;
                    self.stroke = if value.trim() == "none" {
                        None
                    } else {
                        parse_color_value(value, current)
                    };
                }
            }
            "stroke-width" => {
                let t = value.trim();
                if let Some(p) = t.strip_suffix('%') {
                    if let Some(v) = p.trim().parse::<f32>().ok().filter(|v| *v >= 0.0) {
                        self.stroke_width_pct = Some(v);
                        self.stroke_width = 0.0;
                    }
                } else if let Some(v) = unit_length(t, self.font_size).filter(|v| *v >= 0.0) {
                    self.stroke_width = v;
                    self.stroke_width_pct = None;
                }
            }
            "stroke-dasharray" => {
                let t = value.trim();
                self.dasharray = if t.eq_ignore_ascii_case("none") {
                    None
                } else {
                    Some(t.to_string())
                };
            }
            "stroke-dashoffset" => {
                let t = value.trim();
                self.dashoffset = if t.eq_ignore_ascii_case("none") { None } else { Some(t.to_string()) };
            }
            "fill-opacity" => {
                if let Some(v) = parse_opacity(value) {
                    self.fill_opacity = v;
                }
            }
            "stroke-opacity" => {
                if let Some(v) = parse_opacity(value) {
                    self.stroke_opacity = v;
                }
            }
            "opacity" => {
                if let Some(v) = parse_opacity(value) {
                    self.opacity = v;
                }
            }
            "fill-rule" => self.even_odd = value.trim() == "evenodd",
            "stroke-linecap" => {
                self.cap = match value.trim() {
                    "round" => LineCap::Round,
                    "square" => LineCap::Square,
                    _ => LineCap::Butt,
                }
            }
            "font-size" => {
                let t = value.trim();
                let parsed = if let Some(v) = keyword_font_size(t) {
                    Some(v)
                } else if let Some(p) = t.strip_suffix('%') {
                    p.trim().parse::<f32>().ok().map(|v| self.font_size * v / 100.0)
                } else {
                    unit_length(t, self.font_size)
                };
                if let Some(v) = parsed {
                    if v > 0.0 {
                        self.font_size = v;
                    }
                }
            }
            "font-family" => {
                let family = value.split(',').next().unwrap_or("").trim().trim_matches('"').trim_matches('\'');
                if !family.is_empty() {
                    self.font_family = family.to_string();
                }
            }
            "font-weight" => {
                if let Some(v) = font_weight(value.trim()) {
                    self.font_weight = v;
                }
            }
            "font-style" => self.font_italic = matches!(value.trim(), "italic" | "oblique"),
            "letter-spacing" => {
                let t = value.trim();
                if t.eq_ignore_ascii_case("normal") {
                    self.letter_spacing = 0.0;
                } else if let Some(v) = unit_length(t, self.font_size) {
                    self.letter_spacing = v;
                }
            }
            "text-anchor" => {
                self.anchor = match value.trim() {
                    "middle" => Anchor::Middle,
                    "end" => Anchor::End,
                    _ => Anchor::Start,
                }
            }
            "clip-path" => self.clip_path = paint_url(value),
            "mask" => self.mask = paint_url(value),
            "filter" => self.filter = paint_url(value),
            "marker" => {
                let id = paint_url(value);
                if value.trim() == "none" {
                    self.marker_start = None;
                    self.marker_mid = None;
                    self.marker_end = None;
                } else {
                    self.marker_start = id.clone();
                    self.marker_mid = id.clone();
                    self.marker_end = id;
                }
            }
            "marker-start" => self.marker_start = paint_url(value),
            "marker-mid" => self.marker_mid = paint_url(value),
            "marker-end" => self.marker_end = paint_url(value),
            _ => {}
        };
        for name in [
            "fill",
            "fill-opacity",
            "stroke",
            "stroke-width",
            "stroke-opacity",
            "stroke-dasharray",
            "stroke-dashoffset",
            "opacity",
            "fill-rule",
            "stroke-linecap",
            "font-size",
            "font-family",
            "font-weight",
            "font-style",
            "letter-spacing",
            "text-anchor",
            "clip-path",
            "mask",
            "filter",
            "marker",
            "marker-start",
            "marker-mid",
            "marker-end",
        ] {
            if let Some(v) = doc.attr(node, name) {
                set(name, v);
            }
        }
        if let Some(style) = doc.attr(node, "style") {
            for decl in style.split(';') {
                let mut parts = decl.splitn(2, ':');
                let key = parts.next().unwrap_or("").trim();
                let value = parts.next().unwrap_or("").trim();
                if !key.is_empty() && !value.is_empty() {
                    set(key, value);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Rasteriser
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Raster {
    width: usize,
    height: usize,
    pixels: Vec<f32>,
    cov: Vec<f32>,
}

impl Raster {
    fn new(width: usize, height: usize) -> Raster {
        Raster {
            width,
            height,
            pixels: vec![0.0; width * height * 4],
            cov: vec![0.0; width * height],
        }
    }

    /// Source-over composite of a same-sized offscreen raster, optionally
    /// multiplied by a clip or mask alpha bitmap.
    fn composite(&mut self, src: &Raster, mask: Option<&[f32]>) {
        if src.width != self.width || src.height != self.height {
            return;
        }
        for i in 0..self.width * self.height {
            let mut sa = src.pixels[i * 4 + 3];
            if let Some(m) = mask {
                sa *= m[i];
            }
            if sa <= 0.0001 {
                continue;
            }
            let da = self.pixels[i * 4 + 3];
            let oa = sa + da * (1.0 - sa);
            if oa <= 0.0 {
                continue;
            }
            for c in 0..3 {
                let sc = src.pixels[i * 4 + c];
                let dc = self.pixels[i * 4 + c];
                self.pixels[i * 4 + c] = (sc * sa + dc * da * (1.0 - sa)) / oa;
            }
            self.pixels[i * 4 + 3] = oa;
        }
        self.cov.iter_mut().for_each(|c| *c = 0.0);
    }

    /// Source-over composite of `src` into this raster at device offset
    /// `(dx, dy)`. Marker viewports render into a small offscreen raster so a
    /// marker's clip costs its own bounds, not a full-canvas pass.
    fn composite_at(&mut self, dx: i32, dy: i32, src: &Raster) {
        self.composite_at_masked(dx, dy, src, None);
    }

    /// Source-over composite of an offscreen raster at a device offset,
    /// optionally clipped by a same-sized alpha mask (used by nested `<svg>`
    /// viewports, including ones under a rotation or skew transform).
    fn composite_at_masked(&mut self, dx: i32, dy: i32, src: &Raster, mask: Option<&[f32]>) {
        for sy in 0..src.height as i32 {
            let ty = sy + dy;
            if ty < 0 || ty >= self.height as i32 {
                continue;
            }
            for sx in 0..src.width as i32 {
                let tx = sx + dx;
                if tx < 0 || tx >= self.width as i32 {
                    continue;
                }
                let sp = sy as usize * src.width + sx as usize;
                let mut sa = src.pixels[sp * 4 + 3];
                if let Some(m) = mask {
                    sa *= m[sp];
                }
                if sa <= 0.0001 {
                    continue;
                }
                let si = sp * 4;
                let di = (ty as usize * self.width + tx as usize) * 4;
                let da = self.pixels[di + 3];
                let oa = sa + da * (1.0 - sa);
                if oa <= 0.0 {
                    continue;
                }
                for c in 0..3 {
                    let sc = src.pixels[si + c];
                    let dc = self.pixels[di + c];
                    self.pixels[di + c] = (sc * sa + dc * da * (1.0 - sa)) / oa;
                }
                self.pixels[di + 3] = oa;
            }
        }
    }

    /// Clears every pixel outside the half-open device rectangle. Used for
    /// the filter region, which is a canvas clip in SVG.
    fn mask_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        for y in 0..self.height {
            for x in 0..self.width {
                if (x as i32) < x0 || (x as i32) >= x1 || (y as i32) < y0 || (y as i32) >= y1 {
                    let i = (y * self.width + x) * 4;
                    self.pixels[i] = 0.0;
                    self.pixels[i + 1] = 0.0;
                    self.pixels[i + 2] = 0.0;
                    self.pixels[i + 3] = 0.0;
                }
            }
        }
    }

    fn alpha_bounds(&self) -> Option<(f32, f32, f32, f32)> {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for y in 0..self.height {
            for x in 0..self.width {
                if self.pixels[(y * self.width + x) * 4 + 3] > 0.004 {
                    x0 = x0.min(x as f32);
                    y0 = y0.min(y as f32);
                    x1 = x1.max(x as f32 + 1.0);
                    y1 = y1.max(y as f32 + 1.0);
                }
            }
        }
        if x0 == f32::MAX { None } else { Some((x0, y0, x1, y1)) }
    }

    fn as_alpha_mask(&self) -> Vec<f32> {
        self.pixels.chunks_exact(4).map(|p| p[3].clamp(0.0, 1.0)).collect()
    }

    fn as_luminance_mask(&self) -> Vec<f32> {
        self.pixels
            .chunks_exact(4)
            .map(|p| {
                let lum = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
                (lum * p[3]).clamp(0.0, 1.0)
            })
            .collect()
    }

    fn clone_pixels(&self) -> Raster {
        Raster { width: self.width, height: self.height, pixels: self.pixels.clone(), cov: vec![0.0; self.width * self.height] }
    }

    fn alpha_only(&self) -> Raster {
        let mut out = Raster::new(self.width, self.height);
        for i in 0..self.width * self.height {
            let a = self.pixels[i * 4 + 3];
            out.pixels[i * 4] = a;
            out.pixels[i * 4 + 1] = a;
            out.pixels[i * 4 + 2] = a;
            out.pixels[i * 4 + 3] = a;
        }
        out
    }

    fn flood(width: usize, height: usize, color: Color, alpha: f32) -> Raster {
        let mut out = Raster::new(width, height);
        for p in out.pixels.chunks_exact_mut(4) {
            p[0] = color.r as f32 / 255.0;
            p[1] = color.g as f32 / 255.0;
            p[2] = color.b as f32 / 255.0;
            p[3] = color.a as f32 / 255.0 * alpha;
        }
        out
    }

    fn shifted(&self, dx: i32, dy: i32) -> Raster {
        let mut out = Raster::new(self.width, self.height);
        for y in 0..self.height as i32 {
            let sy = y - dy;
            if sy < 0 || sy >= self.height as i32 {
                continue;
            }
            for x in 0..self.width as i32 {
                let sx = x - dx;
                if sx < 0 || sx >= self.width as i32 {
                    continue;
                }
                let si = (sy as usize * self.width + sx as usize) * 4;
                let di = (y as usize * self.width + x as usize) * 4;
                out.pixels[di..di + 4].copy_from_slice(&self.pixels[si..si + 4]);
            }
        }
        out
    }

    fn blurred_xy(&self, radius_x: i32, radius_y: i32) -> Raster {
        if radius_x <= 0 && radius_y <= 0 {
            return self.clone_pixels();
        }
        let n = self.width * self.height;
        let mut planes = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];
        for i in 0..n {
            let a = self.pixels[i * 4 + 3];
            planes[0][i] = self.pixels[i * 4] * a;
            planes[1][i] = self.pixels[i * 4 + 1] * a;
            planes[2][i] = self.pixels[i * 4 + 2] * a;
            planes[3][i] = a;
        }
        for plane in &mut planes {
            crate::blur::box_blur_alpha_xy(plane, self.width, self.height, radius_x, radius_y);
        }
        let mut out = Raster::new(self.width, self.height);
        for i in 0..n {
            let a = planes[3][i].clamp(0.0, 1.0);
            if a <= 0.0001 {
                continue;
            }
            out.pixels[i * 4] = (planes[0][i] / a).clamp(0.0, 1.0);
            out.pixels[i * 4 + 1] = (planes[1][i] / a).clamp(0.0, 1.0);
            out.pixels[i * 4 + 2] = (planes[2][i] / a).clamp(0.0, 1.0);
            out.pixels[i * 4 + 3] = a;
        }
        out
    }

    fn blend_pixel(&mut self, x: usize, y: usize, color: Color, alpha: f32) {
        if alpha <= 0.0 || x >= self.width || y >= self.height {
            return;
        }
        let a = (alpha * color.a as f32 / 255.0).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let i = (y * self.width + x) * 4;
        let dst_a = self.pixels[i + 3];
        let out_a = a + dst_a * (1.0 - a);
        if out_a <= 0.0 {
            return;
        }
        for c in 0..3 {
            let src = match c {
                0 => color.r,
                1 => color.g,
                _ => color.b,
            } as f32
                / 255.0;
            let dst = self.pixels[i + c];
            self.pixels[i + c] = (src * a + dst * dst_a * (1.0 - a)) / out_a;
        }
        self.pixels[i + 3] = out_a;
    }

    /// Adds horizontal span coverage `[x0, x1)` to one sub-scanline row.
    fn add_span(&mut self, y: i32, x0: f32, x1: f32, weight: f32) {
        if y < 0 || y as usize >= self.height {
            return;
        }
        let x0 = x0.max(0.0);
        let x1 = x1.min(self.width as f32);
        if x1 <= x0 {
            return;
        }
        let row = y as usize * self.width;
        let start = x0.floor() as usize;
        let end = (x1.ceil() as usize).min(self.width);
        for px in start..end {
            let l = (px as f32).max(x0);
            let r = ((px + 1) as f32).min(x1);
            if r > l {
                self.cov[row + px] += (r - l) * weight;
            }
        }
    }

    fn fill_polys(&mut self, polys: &[Vec<(f32, f32)>], color: Color, even_odd: bool, alpha: f32) {
        let paint = Paint::Solid(color);
        self.fill_polys_paint(polys, &paint, even_odd, alpha, None);
    }

    /// Fills polygons with a paint server, optionally multiplied by a clip or
    /// mask alpha bitmap. The paint is sampled in device space, so gradients
    /// and patterns are already mapped through their units and transforms.
    fn fill_polys_paint(
        &mut self,
        polys: &[Vec<(f32, f32)>],
        paint: &Paint,
        even_odd: bool,
        alpha: f32,
        mask: Option<&[f32]>,
    ) {
        self.cov.iter_mut().for_each(|c| *c = 0.0);
        let mut edges: Vec<(f32, f32, f32, f32, i32)> = Vec::new();
        for poly in polys {
            if poly.len() < 2 {
                continue;
            }
            for i in 0..poly.len() {
                let a = poly[i];
                let b = poly[(i + 1) % poly.len()];
                if (a.1 - b.1).abs() < 1e-6 {
                    continue;
                }
                let dir = if b.1 > a.1 { 1 } else { -1 };
                edges.push((a.0, a.1, b.0, b.1, dir));
            }
        }
        if edges.is_empty() {
            return;
        }
        let min_y = edges.iter().map(|e| e.1.min(e.3)).fold(f32::MAX, f32::min).max(0.0);
        let max_y = edges
            .iter()
            .map(|e| e.1.max(e.3))
            .fold(f32::MIN, f32::max)
            .min(self.height as f32);
        if max_y <= min_y {
            return;
        }
        const SUB: i32 = 4;
        let weight = 1.0 / SUB as f32;
        let mut xs: Vec<(f32, i32)> = Vec::new();
        let mut y = min_y.floor() as i32;
        while (y as f32) < max_y {
            for k in 0..SUB {
                let sy = y as f32 + (k as f32 + 0.5) / SUB as f32;
                xs.clear();
                for e in &edges {
                    let (x0, y0, x1, y1, dir) = *e;
                    if (y0 <= sy) != (y1 <= sy) {
                        let t = (sy - y0) / (y1 - y0);
                        xs.push((x0 + t * (x1 - x0), dir));
                    }
                }
                if xs.len() < 2 {
                    continue;
                }
                xs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                let mut winding = 0;
                let mut span_start = 0.0f32;
                for (x, dir) in &xs {
                    let was_inside = if even_odd { winding % 2 != 0 } else { winding != 0 };
                    winding += dir;
                    let inside = if even_odd { winding % 2 != 0 } else { winding != 0 };
                    if !was_inside && inside {
                        span_start = *x;
                    } else if was_inside && !inside {
                        self.add_span(y, span_start, *x, weight);
                    }
                }
            }
            y += 1;
        }
        for py in 0..self.height {
            for px in 0..self.width {
                let mut c = self.cov[py * self.width + px].min(1.0);
                if let Some(m) = mask {
                    c *= m[py * self.width + px];
                }
                if c > 0.002 {
                    let color = paint.sample(px as f32 + 0.5, py as f32 + 0.5);
                    self.blend_pixel(px, py, color, c * alpha * paint.alpha());
                }
            }
        }
    }

    fn stroke_polys_dashed_paint(
        &mut self,
        polys: &[Vec<(f32, f32)>],
        width: f32,
        cap: LineCap,
        paint: &Paint,
        alpha: f32,
        mask: Option<&[f32]>,
        pattern: &[f32],
        offset: f32,
    ) {
        let dashed = dash_polylines(polys, pattern, offset);
        self.stroke_polys_paint(&dashed, width, cap, paint, alpha, mask);
    }

    fn stroke_polys_paint(
        &mut self,
        polys: &[Vec<(f32, f32)>],
        width: f32,
        cap: LineCap,
        paint: &Paint,
        alpha: f32,
        mask: Option<&[f32]>,
    ) {
        let hw = (width / 2.0).max(0.35);
        for poly in polys {
            // Closed shapes repeat their first point. Their endpoints are joins,
            // not caps, so square caps must not extend past the closing seam.
            let closed = poly.len() > 2
                && (poly[0].0 - poly[poly.len() - 1].0).abs() < 1e-4
                && (poly[0].1 - poly[poly.len() - 1].1).abs() < 1e-4;
            for i in 0..poly.len().saturating_sub(1) {
                let mut a = poly[i];
                let mut b = poly[i + 1];
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy);
                if len < 1e-5 {
                    continue;
                }
                if matches!(cap, LineCap::Square) && !closed {
                    let (ux, uy) = (dx / len, dy / len);
                    if i == 0 {
                        a = (a.0 - ux * hw, a.1 - uy * hw);
                    }
                    if i + 2 == poly.len() {
                        b = (b.0 + ux * hw, b.1 + uy * hw);
                    }
                }
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy);
                let (nx, ny) = (-dy / len * hw, dx / len * hw);
                let quad = vec![
                    (a.0 + nx, a.1 + ny),
                    (b.0 + nx, b.1 + ny),
                    (b.0 - nx, b.1 - ny),
                    (a.0 - nx, a.1 - ny),
                ];
                self.fill_polys_paint(&[quad], paint, false, alpha, mask);
                if matches!(cap, LineCap::Round) {
                    self.fill_polys_paint(&[circle_poly(b.0, b.1, hw)], paint, false, alpha, mask);
                }
            }
            if matches!(cap, LineCap::Round) {
                for p in poly {
                    self.fill_polys_paint(&[circle_poly(p.0, p.1, hw)], paint, false, alpha, mask);
                }
            }
        }
    }
}

/// Splits polylines into dash pieces along the repeated pattern, starting each
/// subpath at `offset` into the pattern. Pattern values and the offset are in
/// the same (device) units as the mapped points.
fn dash_polylines(polys: &[Vec<(f32, f32)>], pattern: &[f32], offset: f32) -> Vec<Vec<(f32, f32)>> {
    let n = pattern.len();
    if n == 0 {
        return polys.to_vec();
    }
    let total: f32 = pattern.iter().sum();
    if total <= 1e-6 {
        return polys.to_vec();
    }
    let mut out = Vec::new();
    for poly in polys {
        if poly.len() < 2 {
            continue;
        }
        let mut off = offset.rem_euclid(total);
        let mut idx = 0usize;
        let mut on = true;
        loop {
            let seg = pattern[idx];
            if off < seg - 1e-6 {
                break;
            }
            off -= seg;
            idx = (idx + 1) % n;
            on = !on;
        }
        let mut rem = pattern[idx] - off;
        while rem <= 1e-6 {
            idx = (idx + 1) % n;
            on = !on;
            rem = pattern[idx];
        }
        let mut cur: Vec<(f32, f32)> = Vec::new();
        if on {
            cur.push(poly[0]);
        }
        for w in poly.windows(2) {
            let a = w[0];
            let b = w[1];
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            if len <= 1e-5 {
                continue;
            }
            let mut walked = 0.0f32;
            while walked < len - 1e-5 {
                let take = (len - walked).min(rem);
                walked += take;
                rem -= take;
                let t = (walked / len).clamp(0.0, 1.0);
                let px = a.0 + (b.0 - a.0) * t;
                let py = a.1 + (b.1 - a.1) * t;
                if on {
                    let repeat = cur
                        .last()
                        .map(|p| (p.0 - px).abs() <= 1e-5 && (p.1 - py).abs() <= 1e-5)
                        .unwrap_or(false);
                    if !repeat {
                        cur.push((px, py));
                    }
                }
                if rem <= 1e-6 {
                    if on {
                        if cur.len() >= 2 {
                            out.push(std::mem::take(&mut cur));
                        } else {
                            cur.clear();
                        }
                    }
                    loop {
                        idx = (idx + 1) % n;
                        on = !on;
                        rem = pattern[idx];
                        if rem > 1e-6 {
                            break;
                        }
                    }
                    if on {
                        cur.clear();
                        cur.push((px, py));
                    }
                }
            }
        }
        if on && cur.len() >= 2 {
            out.push(cur);
        }
    }
    out
}

fn circle_poly(cx: f32, cy: f32, r: f32) -> Vec<(f32, f32)> {
    let steps = if r < 3.0 { 10 } else { 24 };
    (0..steps)
        .map(|i| {
            let t = i as f32 / steps as f32 * std::f32::consts::TAU;
            (cx + r * t.cos(), cy + r * t.sin())
        })
        .collect()
}

fn rect_poly(x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) -> Vec<(f32, f32)> {
    let rx = rx.min(w / 2.0).max(0.0);
    let ry = ry.min(h / 2.0).max(0.0);
    if rx <= 0.0 || ry <= 0.0 {
        return vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    }
    let mut out = Vec::new();
    let corners = [
        (x + w - rx, y + ry, -std::f32::consts::FRAC_PI_2),
        (x + w - rx, y + h - ry, 0.0),
        (x + rx, y + h - ry, std::f32::consts::FRAC_PI_2),
        (x + rx, y + ry, std::f32::consts::PI),
    ];
    for (cx, cy, start) in corners {
        for i in 0..=6 {
            let t = start + (i as f32 / 6.0) * std::f32::consts::FRAC_PI_2;
            out.push((cx + rx * t.cos(), cy + ry * t.sin()));
        }
    }
    out
}

fn ellipse_poly(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<(f32, f32)> {
    let steps = 32;
    (0..steps)
        .map(|i| {
            let t = i as f32 / steps as f32 * std::f32::consts::TAU;
            (cx + rx * t.cos(), cy + ry * t.sin())
        })
        .collect()
}

fn number_list(text: &str) -> Vec<f32> {
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .filter_map(parse_number)
        .collect()
}

/// A circle radius: a percentage is relative to the viewport's normalized
/// diagonal, `sqrt(w^2 + h^2) / sqrt(2)` (SVG 1.1 §7.10).
fn percent_radius(
    doc: &XmlDoc,
    node: usize,
    name: &str,
    default: f32,
    viewport: (f32, f32),
    font_size: f32,
) -> f32 {
    let Some(raw) = doc.attr(node, name) else { return default };
    let diag = (viewport.0 * viewport.0 + viewport.1 * viewport.1).sqrt() / 2.0f32.sqrt();
    length_value(raw, default, diag, font_size)
}

/// Nested SVG elements clip to their viewport unless `overflow` is visible
/// (attribute or inline style). The root's overflow visibility is handled by
/// the caller's box, so this is only consulted for nested elements.
fn svg_overflow_visible(doc: &XmlDoc, node: usize) -> bool {
    if doc
        .attr(node, "overflow")
        .map(|v| v.trim().eq_ignore_ascii_case("visible"))
        .unwrap_or(false)
    {
        return true;
    }
    doc.attr(node, "style")
        .map(|style| {
            style.split(';').any(|decl| {
                let mut parts = decl.splitn(2, ':');
                let name = parts.next().unwrap_or("").trim();
                let value = parts.next().unwrap_or("").trim();
                name.eq_ignore_ascii_case("overflow") && value.eq_ignore_ascii_case("visible")
            })
        })
        .unwrap_or(false)
}

fn view_box_of(doc: &XmlDoc, node: usize) -> Option<(f32, f32, f32, f32)> {
    // HTML parsers adjust the SVG spelling to `viewBox`, but the XML parser
    // also feeds us source that literally says `viewbox` (Dawn's search
    // symbol). Both spellings name the same attribute.
    let n = number_list(doc.attr(node, "viewBox").or_else(|| doc.attr(node, "viewbox"))?);
    if n.len() == 4 && n[2] > 0.0 && n[3] > 0.0 {
        Some((n[0], n[1], n[2], n[3]))
    } else {
        None
    }
}

/// Containers whose contents are definitions, not rendered content. Their
/// subtree has no boxes; only a `<use>` gives the shapes geometry.
const NON_RENDERED: &[&str] = &[
    "defs",
    "symbol",
    "clippath",
    "mask",
    "pattern",
    "marker",
    "lineargradient",
    "radialgradient",
    "filter",
];

const SKIP: &[&str] = &[
    "defs",
    "symbol",
    "clippath",
    "mask",
    "lineargradient",
    "radialgradient",
    "pattern",
    "filter",
    "style",
    "script",
    "title",
    "desc",
    "metadata",
    "marker",
];

#[derive(Clone, Copy)]
struct MarkerAnchor {
    p: (f32, f32),
    /// Tangent of the segment arriving at this vertex.
    inc: Option<(f32, f32)>,
    /// Tangent of the segment leaving this vertex.
    out: Option<(f32, f32)>,
}

struct MarkerSubpath {
    anchors: Vec<MarkerAnchor>,
    closed: bool,
}

fn marker_dir(from: (f32, f32), to: (f32, f32)) -> Option<(f32, f32)> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let len = dx.hypot(dy);
    if len < 1e-5 {
        None
    } else {
        Some((dx / len, dy / len))
    }
}

/// Vertices of a `d` path in marker terms: one subpath per `M`, with the
/// incoming and outgoing tangent at each command endpoint. Curve control
/// points affect the tangents but are not marker vertices themselves.
fn marker_path_subpaths(d: &str) -> Vec<MarkerSubpath> {
    let cmds = parse_path(d);
    let mut out: Vec<MarkerSubpath> = Vec::new();
    let mut anchors: Vec<MarkerAnchor> = Vec::new();
    let mut cur = (0.0f32, 0.0f32);
    let mut start = cur;
    let flush = |anchors: &mut Vec<MarkerAnchor>, out: &mut Vec<MarkerSubpath>| {
        if anchors.len() >= 2 {
            out.push(MarkerSubpath { anchors: std::mem::take(anchors), closed: false });
        } else {
            anchors.clear();
        }
    };
    for cmd in cmds {
        match cmd {
            Cmd::Move(x, y) => {
                flush(&mut anchors, &mut out);
                cur = (x, y);
                start = cur;
                anchors.push(MarkerAnchor { p: cur, inc: None, out: None });
            }
            Cmd::Line(x, y) => {
                if anchors.is_empty() {
                    anchors.push(MarkerAnchor { p: cur, inc: None, out: None });
                }
                let end = (x, y);
                let dir = marker_dir(cur, end);
                if let Some(last) = anchors.last_mut() {
                    last.out = dir;
                }
                anchors.push(MarkerAnchor { p: end, inc: dir, out: None });
                cur = end;
            }
            Cmd::Cubic(x1, y1, x2, y2, x, y) => {
                if anchors.is_empty() {
                    anchors.push(MarkerAnchor { p: cur, inc: None, out: None });
                }
                let end = (x, y);
                let out_dir = marker_dir(cur, (x1, y1)).or_else(|| marker_dir(cur, end));
                let in_dir = marker_dir((x2, y2), end).or_else(|| marker_dir(cur, end));
                if let Some(last) = anchors.last_mut() {
                    last.out = out_dir;
                }
                anchors.push(MarkerAnchor { p: end, inc: in_dir, out: None });
                cur = end;
            }
            Cmd::Quad(x1, y1, x, y) => {
                if anchors.is_empty() {
                    anchors.push(MarkerAnchor { p: cur, inc: None, out: None });
                }
                let end = (x, y);
                let out_dir = marker_dir(cur, (x1, y1)).or_else(|| marker_dir(cur, end));
                let in_dir = marker_dir((x1, y1), end).or_else(|| marker_dir(cur, end));
                if let Some(last) = anchors.last_mut() {
                    last.out = out_dir;
                }
                anchors.push(MarkerAnchor { p: end, inc: in_dir, out: None });
                cur = end;
            }
            Cmd::Arc { rx, ry, rot, large, sweep, x, y } => {
                if anchors.is_empty() {
                    anchors.push(MarkerAnchor { p: cur, inc: None, out: None });
                }
                let end = (x, y);
                let mut pts = Vec::new();
                flatten_arc(cur, end, rx, ry, rot, large, sweep, &mut pts);
                let first = pts.first().copied().unwrap_or(end);
                let last = pts.last().copied().unwrap_or(cur);
                let out_dir = marker_dir(cur, first).or_else(|| marker_dir(cur, end));
                let in_dir = marker_dir(last, end).or_else(|| marker_dir(cur, end));
                if let Some(anchor) = anchors.last_mut() {
                    anchor.out = out_dir;
                }
                anchors.push(MarkerAnchor { p: end, inc: in_dir, out: None });
                cur = end;
            }
            Cmd::Close => {
                if anchors.len() >= 2 {
                    let first = anchors[0].p;
                    let last = anchors.last().unwrap().p;
                    let dir = marker_dir(last, first);
                    anchors[0].inc = dir;
                    if let Some(back) = anchors.last_mut() {
                        back.out = dir;
                    }
                    // A closed subpath has no extra vertex at the join; the
                    // first point is both the start and the geometric end.
                    out.push(MarkerSubpath { anchors: std::mem::take(&mut anchors), closed: true });
                }
                cur = start;
            }
        }
    }
    flush(&mut anchors, &mut out);
    out
}

fn marker_point_subpaths(points: &[(f32, f32)], closed: bool) -> Vec<MarkerSubpath> {
    let mut pts = points.to_vec();
    if closed && pts.len() > 1 && pts.first() == pts.last() {
        pts.pop();
    }
    if pts.len() < 2 {
        return Vec::new();
    }
    let mut anchors: Vec<MarkerAnchor> = Vec::with_capacity(pts.len());
    for (i, p) in pts.iter().enumerate() {
        let inc = if i == 0 {
            if closed { marker_dir(*pts.last().unwrap(), *p) } else { None }
        } else {
            marker_dir(pts[i - 1], *p)
        };
        let out = if i + 1 < pts.len() {
            marker_dir(*p, pts[i + 1])
        } else if closed {
            marker_dir(*p, pts[0])
        } else {
            None
        };
        anchors.push(MarkerAnchor { p: *p, inc, out });
    }
    vec![MarkerSubpath { anchors, closed }]
}

struct Renderer<'a> {
    doc: &'a XmlDoc,
    raster: Raster,
    current: Color,
    depth: u32,
    /// Page fonts, so SVG text uses the same face and metrics as HTML text.
    fonts: Option<&'a FontSystem>,
    /// The SVG viewport in the root user coordinate system, for percentage
    /// lengths in `userSpaceOnUse` paint servers.
    viewport: (f32, f32),
    /// Temporary rasterisation of a clipPath: every shape contributes its
    /// geometry, regardless of the fill or stroke it declares.
    clip_mode: bool,
}

impl<'a> Renderer<'a> {
    fn render_nodes(&mut self, node: usize, style: &Style, ctm: Affine) {
        for child in self.doc.nodes[node].children.clone() {
            self.render_node(child, style, ctm);
        }
    }

    fn render_node(&mut self, node: usize, parent: &Style, ctm: Affine) {
        self.render_node_inner(node, parent, ctm, true, false);
    }

    fn new_like(&self, raster: Raster) -> Renderer<'a> {
        Renderer {
            doc: self.doc,
            raster,
            current: self.current,
            depth: self.depth,
            fonts: self.fonts,
            viewport: self.viewport,
            clip_mode: self.clip_mode,
        }
    }

    fn render_node_inner(
        &mut self,
        node: usize,
        parent: &Style,
        ctm: Affine,
        decorations: bool,
        force: bool,
    ) {
        if self.depth > 48 {
            return;
        }
        let tag = self.doc.nodes[node].tag.clone();
        if SKIP.contains(&tag.as_str()) && !force {
            return;
        }
        let mut style = parent.clone();
        style.apply(self.doc, node, self.current);
        if self.doc.attr(node, "display").map(|v| v.trim() == "none").unwrap_or(false)
            || self
                .doc
                .attr(node, "visibility")
                .map(|v| matches!(v.trim(), "hidden" | "collapse"))
                .unwrap_or(false)
        {
            return;
        }
        let own_clip = style.clip_path.take();
        let own_mask = style.mask.take();
        let own_filter = style.filter.take();
        let parent_ctm = ctm;
        let mut ctm = ctm;
        if let Some(t) = self.doc.attr(node, "transform") {
            ctm = ctm.multiply(&parse_transform(t));
        }
        if decorations && (own_clip.is_some() || own_mask.is_some() || own_filter.is_some()) {
            let (w, h) = (self.raster.width, self.raster.height);
            let mut off = self.new_like(Raster::new(w, h));
            off.depth = self.depth;
            off.render_node_inner(node, parent, parent_ctm, false, force);
            let mut source = off.raster;
            let bbox = source
                .alpha_bounds()
                .map(|(x0, y0, x1, y1)| {
                    let inv = ctm.inverse();
                    let (ux0, uy0) = inv.apply(x0, y0);
                    let (ux1, uy1) = inv.apply(x1, y1);
                    (ux0.min(ux1), uy0.min(uy1), (ux1 - ux0).abs(), (uy1 - uy0).abs())
                })
                .unwrap_or((0.0, 0.0, 1.0, 1.0));
            let mut combined: Option<Vec<f32>> = None;
            let add_mask = |m: Vec<f32>, combined: &mut Option<Vec<f32>>| {
                if let Some(existing) = combined {
                    for (a, b) in existing.iter_mut().zip(m) {
                        *a *= b;
                    }
                } else {
                    *combined = Some(m);
                }
            };
            if let Some(id) = own_clip {
                if let Some(m) = self.clip_mask(&id, bbox, ctm) {
                    add_mask(m, &mut combined);
                }
            }
            if let Some(id) = own_mask {
                if let Some(m) = self.mask_alpha(&id, bbox, ctm) {
                    add_mask(m, &mut combined);
                }
            }
            if let Some(id) = own_filter {
                source = self.apply_filter(&id, source, bbox, ctm);
            }
            self.raster.composite(&source, combined.as_deref());
            return;
        }
        match tag.as_str() {
            "g" | "a" | "switch" | "symbol" | "defs" => {
                self.depth += 1;
                if tag == "switch" {
                    self.render_switch(node, &style, ctm);
                } else {
                    self.render_nodes(node, &style, ctm);
                }
                self.depth -= 1;
            }
            "svg" => self.render_nested_svg(node, &style, ctm),
            "use" => self.render_use(node, &style, ctm),
            "text" | "tspan" | "textpath" | "tref" => self.render_text(node, &style, ctm),
            "image" => self.render_image(node, &style, ctm),
            _ => self.render_shape(node, &tag, &style, ctm),
        }
    }

    /// A nested `<svg>` establishes its own viewport. Its `x`/`y` and
    /// `width`/`height` resolve against the parent viewport (percentages
    /// included), a `viewBox` maps into that new viewport with
    /// `preserveAspectRatio`, child percentages use the new viewport, and
    /// descendants are clipped to the viewport unless `overflow` is visible.
    fn render_nested_svg(&mut self, node: usize, style: &Style, ctm: Affine) {
        let font_size = style.font_size;
        let x = self.coord_fs(node, "x", 0.0, false, 0, font_size);
        let y = self.coord_fs(node, "y", 0.0, false, 1, font_size);
        let w = if self.doc.attr(node, "width").is_some() {
            self.coord_fs(node, "width", 0.0, false, 0, font_size)
        } else {
            self.viewport.0
        };
        let h = if self.doc.attr(node, "height").is_some() {
            self.coord_fs(node, "height", 0.0, false, 1, font_size)
        } else {
            self.viewport.1
        };
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let vb = view_box_of(self.doc, node);
        let base = ctm.multiply(&Affine::translate(x, y));
        let child_ctm = match vb {
            Some(v) => base.multiply(&view_box_mapped(self.doc, node, v, w, h)),
            None => base,
        };
        let previous_viewport = self.viewport;
        self.viewport = vb.map(|v| (v.2, v.3)).unwrap_or((w, h));
        if svg_overflow_visible(self.doc, node) {
            self.depth += 1;
            self.render_nodes(node, style, child_ctm);
            self.depth -= 1;
        } else {
            self.render_clipped_svg(node, style, base, child_ctm, w, h);
        }
        self.viewport = previous_viewport;
    }

    /// Renders a nested `<svg>` into an offscreen raster and composites it
    /// through a mask of its viewport rectangle, so overflow is clipped even
    /// when the element is rotated or skewed.
    fn render_clipped_svg(
        &mut self,
        node: usize,
        style: &Style,
        base: Affine,
        child_ctm: Affine,
        w: f32,
        h: f32,
    ) {
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(px, py)| base.apply(px, py));
        let x0 = corners.iter().fold(f32::MAX, |a, p| a.min(p.0));
        let y0 = corners.iter().fold(f32::MAX, |a, p| a.min(p.1));
        let x1 = corners.iter().fold(f32::MIN, |a, p| a.max(p.0));
        let y1 = corners.iter().fold(f32::MIN, |a, p| a.max(p.1));
        let bx0 = (x0.floor() as i32).max(0);
        let by0 = (y0.floor() as i32).max(0);
        let bx1 = (x1.ceil() as i32).min(self.raster.width as i32);
        let by1 = (y1.ceil() as i32).min(self.raster.height as i32);
        if bx1 <= bx0 || by1 <= by0 {
            return;
        }
        let bw = (bx1 - bx0) as usize;
        let bh = (by1 - by0) as usize;
        let mut off = self.new_like(Raster::new(bw, bh));
        off.depth = self.depth + 1;
        off.viewport = self.viewport;
        let shift = Affine::translate(-(bx0 as f32), -(by0 as f32));
        off.render_nodes(node, style, shift.multiply(&child_ctm));
        let local: Vec<(f32, f32)> = corners
            .iter()
            .map(|&(px, py)| (px - bx0 as f32, py - by0 as f32))
            .collect();
        let mut mask_raster = Raster::new(bw, bh);
        mask_raster.fill_polys(&[local], Color::WHITE, false, 1.0);
        let mask = mask_raster.as_alpha_mask();
        self.raster.composite_at_masked(bx0, by0, &off.raster, Some(&mask));
    }

    fn render_switch(&mut self, node: usize, style: &Style, ctm: Affine) {
        for &child in &self.doc.nodes[node].children {
            let tag = self.doc.nodes[child].tag.as_str();
            if tag == "defs" || tag == "style" || tag == "script" {
                continue;
            }
            if let Some(ext) = self.doc.attr(child, "requiredextensions") {
                if !ext.trim().is_empty() {
                    continue;
                }
            }
            if let Some(features) = self.doc.attr(child, "requiredfeatures") {
                // Veyra implements none of the optional feature strings.
                if !features.trim().is_empty() {
                    continue;
                }
            }
            if let Some(lang) = self.doc.attr(child, "systemlanguage") {
                if !lang
                    .split(',')
                    .any(|l| l.trim().is_empty() || l.trim().to_ascii_lowercase().starts_with("en"))
                {
                    continue;
                }
            }
            self.render_node(child, style, ctm);
            break;
        }
    }

    fn clip_mask(&self, id: &str, bbox: (f32, f32, f32, f32), ctm: Affine) -> Option<Vec<f32>> {
        let node = *self.doc.ids.get(id)?;
        if self.doc.nodes[node].tag != "clippath" {
            return None;
        }
        let object = self
            .doc
            .attr(node, "clippathunits")
            .map(|v| v.trim().eq_ignore_ascii_case("objectboundingbox"))
            .unwrap_or(false);
        let units = if object {
            Affine::translate(bbox.0, bbox.1).multiply(&Affine::scale(bbox.2.max(1e-4), bbox.3.max(1e-4)))
        } else {
            Affine::identity()
        };
        let transform = self.doc.attr(node, "transform").map(parse_transform).unwrap_or_else(Affine::identity);
        let mut mask = self.new_like(Raster::new(self.raster.width, self.raster.height));
        mask.clip_mode = true;
        let mut style = Style::initial();
        style.fill = Some(Color::WHITE);
        style.stroke = None;
        mask.render_nodes(node, &style, ctm.multiply(&units).multiply(&transform));
        Some(mask.raster.as_alpha_mask())
    }

    fn mask_alpha(&self, id: &str, bbox: (f32, f32, f32, f32), ctm: Affine) -> Option<Vec<f32>> {
        let node = *self.doc.ids.get(id)?;
        if self.doc.nodes[node].tag != "mask" {
            return None;
        }
        let object = self
            .doc
            .attr(node, "maskcontentunits")
            .map(|v| v.trim().eq_ignore_ascii_case("objectboundingbox"))
            .unwrap_or(false);
        let units = if object {
            Affine::translate(bbox.0, bbox.1).multiply(&Affine::scale(bbox.2.max(1e-4), bbox.3.max(1e-4)))
        } else {
            Affine::identity()
        };
        let mut mask = self.new_like(Raster::new(self.raster.width, self.raster.height));
        let style = Style::initial();
        mask.render_nodes(node, &style, ctm.multiply(&units));
        Some(mask.raster.as_luminance_mask())
    }

    fn render_use(&mut self, node: usize, style: &Style, ctm: Affine) {
        let href = self
            .doc
            .attr(node, "href")
            .or_else(|| self.doc.attr(node, "xlink:href"))
            .unwrap_or("");
        let Some(id) = href.split('#').nth(1) else { return };
        let Some(&target) = self.doc.ids.get(id) else { return };
        let x = self.coord_fs(node, "x", 0.0, false, 0, style.font_size);
        let y = self.coord_fs(node, "y", 0.0, false, 1, style.font_size);
        let mut ctm = ctm.multiply(&Affine::translate(x, y));
        let mut style = style.clone();
        style.apply(self.doc, node, self.current);
        let opt_len = |name: &str, axis: usize| -> Option<f32> {
            let raw = self.doc.attr(node, name)?;
            let basis = if axis == 0 { self.viewport.0 } else { self.viewport.1 };
            Some(length_value(raw, 0.0, basis, style.font_size))
        };
        let w = opt_len("width", 0);
        let h = opt_len("height", 1);
        let aspect = parse_preserve_aspect(
            self.doc
                .attr(target, "preserveaspectratio")
                .or_else(|| self.doc.attr(node, "preserveaspectratio")),
        );
        if let (Some(vb), Some(w), Some(h)) = (view_box_of(self.doc, target), w, h) {
            if w > 0.0 && h > 0.0 {
                ctm = ctm.multiply(&view_box_affine(vb, w, h, aspect));
            }
        } else if let (Some(vb), Some(w)) = (view_box_of(self.doc, target), w) {
            ctm = ctm.multiply(&view_box_affine(vb, w, w * vb.3 / vb.2, aspect));
        } else if let (Some(vb), Some(h)) = (view_box_of(self.doc, target), h) {
            ctm = ctm.multiply(&view_box_affine(vb, h * vb.2 / vb.3, h, aspect));
        }
        self.depth += 1;
        self.render_node_inner(target, &style, ctm, true, true);
        self.depth -= 1;
    }

    /// Advance width and glyph count of a text subtree, used for
    /// `text-anchor` and `textLength`.
    fn text_metrics(&self, node: usize, style: &Style) -> (f32, usize) {
        let Some(fonts) = self.fonts else { return (0.0, 0) };
        let spec = style.font_spec();
        let mut width = 0.0;
        let mut count = 0;
        for (_, chunk) in &self.doc.nodes[node].text {
            for ch in collapse_text_ws(chunk).chars() {
                width += fonts.measure(&ch.to_string(), &spec);
                count += 1;
            }
        }
        for &child in &self.doc.nodes[node].children {
            let tag = self.doc.nodes[child].tag.as_str();
            if !matches!(tag, "text" | "tspan" | "textpath" | "tref" | "a") {
                continue;
            }
            let mut child_style = style.clone();
            child_style.apply(self.doc, child, self.current);
            let (w, n) = self.text_metrics(child, &child_style);
            width += w;
            count += n;
        }
        (width, count)
    }

    fn draw_glyph(
        &mut self,
        glyph: &crate::fonts::Glyph,
        origin: (f32, f32),
        ctm: Affine,
        paint: &Paint,
        alpha: f32,
        mask: Option<&[f32]>,
    ) {
        if glyph.width == 0 || glyph.height == 0 || alpha <= 0.0 {
            return;
        }
        let corners = [
            ctm.apply(origin.0, origin.1),
            ctm.apply(origin.0 + glyph.width as f32, origin.1),
            ctm.apply(origin.0, origin.1 + glyph.height as f32),
            ctm.apply(origin.0 + glyph.width as f32, origin.1 + glyph.height as f32),
        ];
        let min_x = corners.iter().fold(f32::MAX, |a, p| a.min(p.0)).floor().max(0.0) as usize;
        let min_y = corners.iter().fold(f32::MAX, |a, p| a.min(p.1)).floor().max(0.0) as usize;
        let max_x = corners.iter().fold(f32::MIN, |a, p| a.max(p.0)).ceil().min(self.raster.width as f32) as usize;
        let max_y = corners.iter().fold(f32::MIN, |a, p| a.max(p.1)).ceil().min(self.raster.height as f32) as usize;
        let inverse = ctm.inverse();
        for py in min_y..max_y {
            for px in min_x..max_x {
                let (ux, uy) = inverse.apply(px as f32 + 0.5, py as f32 + 0.5);
                let gx = (ux - origin.0).floor() as i32;
                let gy = (uy - origin.1).floor() as i32;
                if gx < 0 || gy < 0 || gx >= glyph.width as i32 || gy >= glyph.height as i32 {
                    continue;
                }
                let coverage = glyph.bitmap[gy as usize * glyph.width + gx as usize] as f32 / 255.0;
                if coverage <= 0.002 {
                    continue;
                }
                let mut a = coverage * alpha * paint.alpha();
                if let Some(m) = mask {
                    a *= m[py * self.raster.width + px];
                }
                if a <= 0.002 {
                    continue;
                }
                let color = paint.sample(px as f32 + 0.5, py as f32 + 0.5);
                self.raster.blend_pixel(px, py, color, a);
            }
        }
    }

    fn render_text(&mut self, node: usize, style: &Style, ctm: Affine) {
        if self.fonts.is_none() {
            return;
        }
        let mut pen = (
            text_length_attr(self.doc, node, "x", self.viewport, style.font_size).unwrap_or(0.0),
            text_length_attr(self.doc, node, "y", self.viewport, style.font_size).unwrap_or(0.0),
        );
        let (width, count) = self.text_metrics(node, style);
        if style.anchor != Anchor::Start {
            pen.0 -= match style.anchor {
                Anchor::Middle => width / 2.0,
                Anchor::End => width,
                Anchor::Start => 0.0,
            };
        }
        let extra = text_length_attr(self.doc, node, "textlength", self.viewport, style.font_size)
            .filter(|_| count > 1 && width > 0.0)
            .map(|length| (length - width) / (count - 1) as f32)
            .unwrap_or(0.0);
        self.render_text_subtree(node, style, ctm, &mut pen, extra, true);
    }

    fn render_text_subtree(
        &mut self,
        node: usize,
        style: &Style,
        ctm: Affine,
        pen: &mut (f32, f32),
        extra: f32,
        top: bool,
    ) {
        let Some(fonts) = self.fonts else { return };
        let mut style = style.clone();
        style.apply(self.doc, node, self.current);
        if !top {
            if let Some(x) = text_length_attr(self.doc, node, "x", self.viewport, style.font_size) {
                pen.0 = x;
            }
            if let Some(y) = text_length_attr(self.doc, node, "y", self.viewport, style.font_size) {
                pen.1 = y;
            }
            if let Some(dx) = text_length_attr(self.doc, node, "dx", self.viewport, style.font_size) {
                pen.0 += dx;
            }
            if let Some(dy) = text_length_attr(self.doc, node, "dy", self.viewport, style.font_size) {
                pen.1 += dy;
            }
        }
        let spec = style.font_spec();
        let metrics = fonts.metrics(&spec);
        let bbox = (pen.0, pen.1 - metrics.ascent, self.raster.width as f32, metrics.ascent + metrics.descent);
        let fill_paint = self.shape_paint(&style, &style.fill_url, style.fill, bbox, ctm);
        let stroke_paint = self.shape_paint(&style, &style.stroke_url, style.stroke, bbox, ctm);
        if fill_paint.is_none() && stroke_paint.is_none() {
            return;
        }
        let alpha = style.opacity;
        let stroke_width = style.resolved_stroke_width(self.viewport);
        let stroke_radius = (stroke_width * ctm.axis_scale() / 2.0).max(0.0);
        let children = self.doc.nodes[node].children.clone();
        let chunks = self.doc.nodes[node].text.clone();
        let mut next_chunk = 0;
        for pos in 0..=children.len() {
            while next_chunk < chunks.len() && chunks[next_chunk].0 <= pos {
                let run = collapse_text_ws(&chunks[next_chunk].1);
                next_chunk += 1;
                for ch in run.chars() {
                    let g = fonts.glyph(&spec, ch);
                    let origin = (pen.0 + g.xmin as f32, pen.1 - g.ymin as f32 - g.height as f32);
                    // SVG text strokes the glyph outline. Drawing the glyph
                    // around a small circle first approximates that outline;
                    // fill goes on top and keeps its crisp interior.
                    if let Some(paint) = &stroke_paint {
                        if stroke_radius > 0.0 && stroke_width >= 0.75 {
                            let r = stroke_radius / ctm.axis_scale().max(0.01);
                            let step = r.max(0.6);
                            for (ox, oy) in [
                                (-step, 0.0), (step, 0.0), (0.0, -step), (0.0, step),
                                (-step * 0.7, -step * 0.7), (step * 0.7, -step * 0.7),
                                (-step * 0.7, step * 0.7), (step * 0.7, step * 0.7),
                            ] {
                                self.draw_glyph(
                                    &g,
                                    (origin.0 + ox, origin.1 + oy),
                                    ctm,
                                    paint,
                                    alpha * style.stroke_opacity * 0.5,
                                    None,
                                );
                            }
                        }
                    }
                    if let Some(paint) = &fill_paint {
                        self.draw_glyph(&g, origin, ctm, paint, alpha * style.fill_opacity, None);
                    } else if stroke_radius <= 0.0 {
                        if let Some(paint) = &stroke_paint {
                            self.draw_glyph(&g, origin, ctm, paint, alpha * style.stroke_opacity, None);
                        }
                    }
                    pen.0 += fonts.measure(&ch.to_string(), &spec) + extra;
                }
            }
            if pos < children.len() {
                let child = children[pos];
                let tag = self.doc.nodes[child].tag.as_str();
                if matches!(tag, "tspan" | "textpath" | "tref" | "a") {
                    self.render_text_subtree(child, &style, ctm, pen, extra, false);
                }
            }
        }
    }

    fn coord(
        &self,
        node: usize,
        name: &str,
        default: f32,
        object_units: bool,
        axis: usize,
    ) -> f32 {
        self.coord_fs(node, name, default, object_units, axis, 16.0)
    }

    fn coord_fs(
        &self,
        node: usize,
        name: &str,
        default: f32,
        object_units: bool,
        axis: usize,
        font_size: f32,
    ) -> f32 {
        let Some(raw) = self.doc.attr(node, name) else { return default };
        if object_units {
            let (value, unit) = length_parts(raw).unwrap_or((default, ""));
            if unit == "%" {
                return value / 100.0;
            }
            return length_value(raw, default, 1.0, font_size);
        }
        let basis = if axis == 0 { self.viewport.0 } else { self.viewport.1 };
        length_value(raw, default, basis, font_size)
    }

    /// Resolves `url(#id)` into a gradient, pattern or solid fallback. The
    /// bounding box is the shape's user-space box, which is what
    /// `gradientUnits="objectBoundingBox"` maps through.
    fn resolve_paint(&mut self, url: &str, bbox: (f32, f32, f32, f32), ctm: Affine, style: &Style) -> Option<Paint> {
        let id = url.strip_prefix('#')?;
        let node = *self.doc.ids.get(id)?;
        match self.doc.nodes[node].tag.as_str() {
            "lineargradient" | "radialgradient" => self.gradient(node, bbox, ctm),
            "pattern" => self.pattern(node, bbox, ctm, style),
            _ => None,
        }
    }

    fn gradient(&self, node: usize, bbox: (f32, f32, f32, f32), ctm: Affine) -> Option<Paint> {
        let object_units = self
            .doc
            .attr(node, "gradientunits")
            .map(|v| !v.trim().eq_ignore_ascii_case("userspaceonuse"))
            .unwrap_or(true);
        let units = if object_units {
            Affine::translate(bbox.0, bbox.1).multiply(&Affine::scale(bbox.2.max(1e-4), bbox.3.max(1e-4)))
        } else {
            Affine::identity()
        };
        let grad_transform = self
            .doc
            .attr(node, "gradienttransform")
            .map(parse_transform)
            .unwrap_or_else(Affine::identity);
        let transform = ctm.multiply(&units).multiply(&grad_transform);
        let kind = if self.doc.nodes[node].tag == "lineargradient" {
            let x1 = self.coord(node, "x1", 0.0, object_units, 0);
            let y1 = self.coord(node, "y1", 0.0, object_units, 1);
            let x2 = self.coord(node, "x2", if object_units { 1.0 } else { self.viewport.0 }, object_units, 0);
            let y2 = self.coord(node, "y2", 0.0, object_units, 1);
            GradientKind::Linear { x1, y1, x2, y2 }
        } else {
            let cx = self.coord(node, "cx", if object_units { 0.5 } else { self.viewport.0 * 0.5 }, object_units, 0);
            let cy = self.coord(node, "cy", if object_units { 0.5 } else { self.viewport.1 * 0.5 }, object_units, 1);
            let r_default = if object_units { 0.5 } else { self.viewport.0.max(self.viewport.1) * 0.5 };
            let r = self.coord(node, "r", r_default, object_units, 0).abs();
            let fx = self.coord(node, "fx", cx, object_units, 0);
            let fy = self.coord(node, "fy", cy, object_units, 1);
            GradientKind::Radial { cx, cy, r, fx, fy }
        };
        let mut stops = Vec::new();
        for &child in &self.doc.nodes[node].children {
            if self.doc.nodes[child].tag != "stop" {
                continue;
            }
            let offset = self
                .doc
                .attr(child, "offset")
                .map(|v| {
                    let n = parse_number(v).unwrap_or(0.0);
                    if v.trim().ends_with('%') { n / 100.0 } else { n }
                })
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let color = self
                .doc
                .attr(child, "stop-color")
                .and_then(|v| parse_color_value(v, self.current))
                .unwrap_or(Color::BLACK);
            let alpha = self
                .doc
                .attr(child, "stop-opacity")
                .and_then(parse_number)
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            stops.push(GradientStop {
                offset,
                color: Color::rgba(color.r, color.g, color.b, (color.a as f32 * alpha).round() as u8),
            });
        }
        if stops.is_empty() {
            return None;
        }
        stops.sort_by(|a, b| a.offset.partial_cmp(&b.offset).unwrap_or(std::cmp::Ordering::Equal));
        let spread = match self.doc.attr(node, "spreadmethod").unwrap_or("").trim() {
            v if v.eq_ignore_ascii_case("repeat") => Spread::Repeat,
            v if v.eq_ignore_ascii_case("reflect") => Spread::Reflect,
            _ => Spread::Pad,
        };
        Some(Paint::Gradient(GradientPaint { kind, stops, inverse: transform.inverse(), spread }))
    }

    fn pattern(&mut self, node: usize, bbox: (f32, f32, f32, f32), ctm: Affine, _style: &Style) -> Option<Paint> {
        let object_units = self
            .doc
            .attr(node, "patternunits")
            .map(|v| !v.trim().eq_ignore_ascii_case("userspaceonuse"))
            .unwrap_or(true);
        let units = if object_units {
            Affine::translate(bbox.0, bbox.1).multiply(&Affine::scale(bbox.2.max(1e-4), bbox.3.max(1e-4)))
        } else {
            Affine::identity()
        };
        let x = self.coord(node, "x", 0.0, object_units, 0);
        let y = self.coord(node, "y", 0.0, object_units, 1);
        let w = self.coord(node, "width", if object_units { 0.25 } else { self.viewport.0 * 0.25 }, object_units, 0).abs();
        let h = self.coord(node, "height", if object_units { 0.25 } else { self.viewport.1 * 0.25 }, object_units, 1).abs();
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let pattern_transform = self.doc.attr(node, "patterntransform").map(parse_transform).unwrap_or_else(Affine::identity);
        let tile_to_device = ctm.multiply(&units).multiply(&pattern_transform);
        let scale = tile_to_device.axis_scale();
        let tw = (w * scale).round().clamp(1.0, 2048.0) as usize;
        let th = (h * scale).round().clamp(1.0, 2048.0) as usize;
        let content_object = self
            .doc
            .attr(node, "patterncontentunits")
            .map(|v| !v.trim().eq_ignore_ascii_case("userspaceonuse"))
            .unwrap_or(false);
        let content_units = if content_object {
            Affine::scale(tw as f32, th as f32)
        } else {
            Affine::scale(tw as f32 / w, th as f32 / h)
        };
        let content_ctm = content_units.multiply(&Affine::translate(-x, -y));
        let mut tile = Raster::new(tw, th);
        {
            let mut renderer = Renderer {
                doc: self.doc,
                raster: std::mem::replace(&mut tile, Raster::new(1, 1)),
                current: self.current,
                depth: self.depth,
                fonts: self.fonts,
                viewport: self.viewport,
                clip_mode: false,
            };
            let pattern_style = Style::initial();
            renderer.render_nodes(node, &pattern_style, content_ctm);
            tile = std::mem::replace(&mut renderer.raster, Raster::new(1, 1));
        }
        // Device -> pattern user -> tile pixels.
        let inv = Affine::scale(tw as f32 / w, th as f32 / h)
            .multiply(&Affine::translate(-x, -y))
            .multiply(&tile_to_device.inverse());
        Some(Paint::Pattern(PatternPaint { tile: Rc::new(tile), inverse: inv, width: tw, height: th }))
    }

    fn shape_paint(&mut self, style: &Style, url: &Option<String>, color: Option<Color>, bbox: (f32, f32, f32, f32), ctm: Affine) -> Option<Paint> {
        if let Some(id) = url {
            if let Some(paint) = self.resolve_paint(&format!("#{id}"), bbox, ctm, style) {
                return Some(paint);
            }
        }
        color.map(Paint::Solid)
    }

    fn render_image(&mut self, node: usize, style: &Style, ctm: Affine) {
        let href = self
            .doc
            .attr(node, "href")
            .or_else(|| self.doc.attr(node, "xlink:href"))
            .unwrap_or("");
        let bytes = if href.trim_start().starts_with("data:") {
            match veyra_common::util::parse_data_url(href) {
                Some(data) => data.bytes,
                None => return,
            }
        } else {
            // Resource loading lives in the page layer; an inline SVG cannot
            // fetch external files synchronously.
            return;
        };
        let Some(image) = Image::decode(&bytes) else { return };
        let fs = style.font_size;
        let x = self.coord_fs(node, "x", 0.0, false, 0, fs);
        let y = self.coord_fs(node, "y", 0.0, false, 1, fs);
        let (iw, ih) = image.layout_size();
        let w = if self.doc.attr(node, "width").is_some() {
            self.coord_fs(node, "width", 0.0, false, 0, fs)
        } else {
            iw
        };
        let h = if self.doc.attr(node, "height").is_some() {
            self.coord_fs(node, "height", 0.0, false, 1, fs)
        } else {
            ih
        };
        if w <= 0.0 || h <= 0.0 || iw <= 0.0 || ih <= 0.0 {
            return;
        }
        let aspect = parse_preserve_aspect(self.doc.attr(node, "preserveaspectratio"));
        let (dx, dy, dw, dh) = if aspect.stretch {
            (x, y, w, h)
        } else {
            let sx = w / iw;
            let sy = h / ih;
            let s = if aspect.slice { sx.max(sy) } else { sx.min(sy) };
            let dw = iw * s;
            let dh = ih * s;
            (x + (w - dw) * aspect.ax, y + (h - dh) * aspect.ay, dw, dh)
        };
        let corners = [
            ctm.apply(dx, dy),
            ctm.apply(dx + dw, dy),
            ctm.apply(dx, dy + dh),
            ctm.apply(dx + dw, dy + dh),
        ];
        let min_x = corners.iter().fold(f32::MAX, |a, p| a.min(p.0)).floor().max(0.0) as usize;
        let min_y = corners.iter().fold(f32::MAX, |a, p| a.min(p.1)).floor().max(0.0) as usize;
        let max_x = corners.iter().fold(f32::MIN, |a, p| a.max(p.0)).ceil().min(self.raster.width as f32) as usize;
        let max_y = corners.iter().fold(f32::MIN, |a, p| a.max(p.1)).ceil().min(self.raster.height as f32) as usize;
        let inverse = ctm.inverse();
        let nearest = self
            .doc
            .attr(node, "image-rendering")
            .map(|v| v.trim().eq_ignore_ascii_case("pixelated") || v.trim().eq_ignore_ascii_case("crisp-edges"))
            .unwrap_or(false);
        for py in min_y..max_y {
            for px in min_x..max_x {
                let (ux, uy) = inverse.apply(px as f32 + 0.5, py as f32 + 0.5);
                if ux < dx || uy < dy || ux >= dx + dw || uy >= dy + dh {
                    continue;
                }
                let sx = (ux - dx) / dw * image.width as f32;
                let sy = (uy - dy) / dh * image.height as f32;
                let color = if nearest {
                    image.sample(sx as usize, sy as usize)
                } else {
                    image.sample_bilinear(sx - 0.5, sy - 0.5)
                };
                self.raster.blend_pixel(px, py, color, style.opacity);
            }
        }
    }

    /// Applies an SVG filter graph. Primitives read `in`/`in2` from the named
    /// results (or the previous primitive). The filter element's region is a
    /// real canvas clip: primitives see the whole source, but only the declared
    /// region survives.
    fn apply_filter(&mut self, id: &str, source: Raster, bbox: (f32, f32, f32, f32), ctm: Affine) -> Raster {
        let Some(&node) = self.doc.ids.get(id) else { return source };
        if self.doc.nodes[node].tag != "filter" {
            return source;
        }
        let object_units = self
            .doc
            .attr(node, "filterunits")
            .map(|v| !v.trim().eq_ignore_ascii_case("userSpaceOnUse"))
            .unwrap_or(true);
        let primitive_object = self
            .doc
            .attr(node, "primitiveunits")
            .map(|v| v.trim().eq_ignore_ascii_case("objectBoundingBox"))
            .unwrap_or(false);
        let axis = |size: f32| size.max(1e-4);
        let length = |name: &str, default: &str, bbox_size: f32, viewport_size: f32| -> f32 {
            let raw = self.doc.attr(node, name).unwrap_or(default).trim();
            let value = parse_number(raw).unwrap_or(0.0);
            let percent = raw.ends_with('%');
            if object_units {
                bbox_size * if percent { value / 100.0 } else { value }
            } else if percent {
                viewport_size * value / 100.0
            } else {
                value
            }
        };
        let bw = axis(bbox.2);
        let bh = axis(bbox.3);
        let (rx, ry, rw, rh) = if object_units {
            (
                bbox.0 + length("x", "-10%", bw, 1.0),
                bbox.1 + length("y", "-10%", bh, 1.0),
                length("width", "120%", bw, 1.0),
                length("height", "120%", bh, 1.0),
            )
        } else {
            (
                length("x", "-10%", 1.0, self.viewport.0),
                length("y", "-10%", 1.0, self.viewport.1),
                length("width", "120%", 1.0, self.viewport.0),
                length("height", "120%", 1.0, self.viewport.1),
            )
        };
        let mut dx0 = f32::MAX;
        let mut dy0 = f32::MAX;
        let mut dx1 = f32::MIN;
        let mut dy1 = f32::MIN;
        for (x, y) in [(rx, ry), (rx + rw, ry), (rx, ry + rh), (rx + rw, ry + rh)] {
            let (px, py) = ctm.apply(x, y);
            dx0 = dx0.min(px);
            dy0 = dy0.min(py);
            dx1 = dx1.max(px);
            dy1 = dy1.max(py);
        }
        let fx0 = (dx0.floor().max(0.0) as i32).min( self.raster.width as i32);
        let fy0 = (dy0.floor().max(0.0) as i32).min(self.raster.height as i32);
        let fx1 = (dx1.ceil().max(0.0) as i32).min(self.raster.width as i32);
        let fy1 = (dy1.ceil().max(0.0) as i32).min(self.raster.height as i32);
        if rw <= 0.0 || rh <= 0.0 || fx1 <= fx0 || fy1 <= fy0 {
            return Raster::new(source.width, source.height);
        }
        let source = Rc::new(source);
        let mut results: HashMap<String, Rc<Raster>> = HashMap::new();
        results.insert("SourceGraphic".to_string(), source.clone());
        results.insert("SourceAlpha".to_string(), Rc::new(source.alpha_only()));
        let mut last = "SourceGraphic".to_string();
        let mut made: HashMap<String, usize> = HashMap::new();
        for &child in &self.doc.nodes[node].children {
            let tag = self.doc.nodes[child].tag.as_str();
            if !tag.starts_with("fe") {
                continue;
            }
            let input_name = self.doc.attr(child, "in").unwrap_or(&last).to_string();
            let input = results
                .get(&input_name)
                .cloned()
                .unwrap_or_else(|| source.clone());
            let result_name = self.doc.attr(child, "result").map(str::to_string);
            let out = match tag {
                "fegaussianblur" => {
                    let raw = self.doc.attr(child, "stddeviation").unwrap_or("0");
                    let mut vals = number_list(raw).into_iter();
                    let mut sx = vals.next().unwrap_or(0.0).abs();
                    let mut sy = vals.next().unwrap_or(sx).abs();
                    if primitive_object {
                        sx *= bw;
                        sy *= bh;
                    }
                    let scale = ctm.axis_scale();
                    // A box of radius r has variance r^2/3; 1.6 sigma is
                    // closer to a Gaussian than the old 2 sigma (which made
                    // narrow shapes lose their solid centre).
                    let rx = ((sx * scale * 1.6).round() as i32).max(0);
                    let ry = ((sy * scale * 1.6).round() as i32).max(0);
                    Rc::new((*input).blurred_xy(rx, ry))
                }
                "feoffset" => {
                    let scale = ctm.axis_scale();
                    let mut dx = self.doc.number(child, "dx").unwrap_or(0.0);
                    let mut dy = self.doc.number(child, "dy").unwrap_or(0.0);
                    if primitive_object {
                        dx *= bw;
                        dy *= bh;
                    }
                    dx *= scale;
                    dy *= scale;
                    Rc::new((*input).shifted(dx.round() as i32, dy.round() as i32))
                }
                "feflood" => {
                    let color = self
                        .doc
                        .attr(child, "flood-color")
                        .and_then(|v| parse_color_value(v, self.current))
                        .unwrap_or(Color::BLACK);
                    let alpha = self.doc.number(child, "flood-opacity").unwrap_or(1.0).clamp(0.0, 1.0);
                    Rc::new(Raster::flood(source.width, source.height, color, alpha))
                }
                "fecomposite" => {
                    let second = self
                        .doc
                        .attr(child, "in2")
                        .and_then(|name| results.get(name))
                        .cloned()
                        .unwrap_or_else(|| source.clone());
                    let op = self.doc.attr(child, "operator").unwrap_or("over");
                    if op.trim().eq_ignore_ascii_case("arithmetic") {
                        let k = [
                            self.doc.number(child, "k1").unwrap_or(0.0),
                            self.doc.number(child, "k2").unwrap_or(0.0),
                            self.doc.number(child, "k3").unwrap_or(0.0),
                            self.doc.number(child, "k4").unwrap_or(0.0),
                        ];
                        Rc::new(arithmetic_raster(&input, &second, k))
                    } else {
                        Rc::new(composite_raster(&input, &second, op))
                    }
                }
                "feblend" => {
                    let second = self
                        .doc
                        .attr(child, "in2")
                        .and_then(|name| results.get(name))
                        .cloned()
                        .unwrap_or_else(|| source.clone());
                    let mode = self.doc.attr(child, "mode").unwrap_or("normal");
                    Rc::new(blend_raster(&input, &second, mode))
                }
                "femerge" => {
                    let mut merged = Raster::new(source.width, source.height);
                    for &merge_node in &self.doc.nodes[child].children {
                        if self.doc.nodes[merge_node].tag != "femergenode" {
                            continue;
                        }
                        let name = self.doc.attr(merge_node, "in").unwrap_or("SourceGraphic");
                        if let Some(item) = results.get(name) {
                            merged.composite(item, None);
                        }
                    }
                    Rc::new(merged)
                }
                "fecolormatrix" => Rc::new(color_matrix(&input, self.doc.attr(child, "type").unwrap_or("matrix"), self.doc.attr(child, "values").unwrap_or(""))),
                _ => continue,
            };
            let key = if let Some(name) = result_name {
                results.insert(name.clone(), out.clone());
                name
            } else {
                let n = made.entry(tag.to_string()).or_insert(0);
                *n += 1;
                let key = format!("{tag}-{n}");
                results.insert(key.clone(), out);
                key
            };
            last = key;
        }
        let mut out = results
            .get(&last)
            .map(|r| (**r).clone())
            .unwrap_or_else(|| (*source).clone());
        out.mask_rect(fx0, fy0, fx1, fy1);
        out
    }

    /// Places `marker-start`, `marker-mid` and `marker-end` at the vertices of
    /// each subpath. A mid marker at a corner points along the bisector of the
    /// incoming and outgoing tangents, which is what Chromium does.
    fn render_markers(
        &mut self,
        _node: usize,
        style: &Style,
        ctm: Affine,
        subpaths: &[MarkerSubpath],
    ) {
        if style.marker_start.is_none() && style.marker_mid.is_none() && style.marker_end.is_none() {
            return;
        }
        for sub in subpaths {
            let n = sub.anchors.len();
            if n < 2 {
                continue;
            }
            for (i, anchor) in sub.anchors.iter().enumerate() {
                let id = if i == 0 {
                    style.marker_start.as_deref()
                } else if i + 1 == n {
                    style.marker_end.as_deref()
                } else {
                    style.marker_mid.as_deref()
                };
                let Some(id) = id else { continue };
                let dir = if sub.closed {
                    // A closed subpath has a segment on both sides of every
                    // vertex, including the first and last. Chromium orients
                    // all three marker kinds on the bisector there.
                    match (anchor.inc, anchor.out) {
                        (Some(a), Some(b)) => {
                            let mut x = a.0 + b.0;
                            let mut y = a.1 + b.1;
                            let len = x.hypot(y);
                            if len < 1e-4 {
                                x = b.0;
                                y = b.1;
                            } else {
                                x /= len;
                                y /= len;
                            }
                            Some((x, y))
                        }
                        (a, b) => a.or(b),
                    }
                } else if i == 0 {
                    anchor.out.or(anchor.inc)
                } else if i + 1 == n {
                    anchor.inc.or(anchor.out)
                } else {
                    match (anchor.inc, anchor.out) {
                        (Some(a), Some(b)) => {
                            let mut x = a.0 + b.0;
                            let mut y = a.1 + b.1;
                            let len = x.hypot(y);
                            if len < 1e-4 {
                                x = b.0;
                                y = b.1;
                            } else {
                                x /= len;
                                y /= len;
                            }
                            Some((x, y))
                        }
                        (a, b) => a.or(b),
                    }
                };
                let Some(dir) = dir else { continue };
                let angle = dir.1.atan2(dir.0).to_degrees();
                self.render_marker(id, anchor.p, angle, i == 0, style, ctm);
            }
        }
    }

    fn render_marker(
        &mut self,
        id: &str,
        at: (f32, f32),
        path_angle: f32,
        is_start: bool,
        style: &Style,
        ctm: Affine,
    ) {
        let Some(&node) = self.doc.ids.get(id) else { return };
        if self.doc.nodes[node].tag != "marker" {
            return;
        }
        let user_units = self
            .doc
            .attr(node, "markerunits")
            .map(|v| v.trim().eq_ignore_ascii_case("userSpaceOnUse"))
            .unwrap_or(false);
        let unit = if user_units { 1.0 } else { style.resolved_stroke_width(self.viewport) };
        if unit <= 0.0 {
            return;
        }
        let mw = self.doc.number(node, "markerwidth").unwrap_or(3.0).max(0.0);
        let mh = self.doc.number(node, "markerheight").unwrap_or(3.0).max(0.0);
        if mw <= 0.0 || mh <= 0.0 {
            return;
        }
        let refx = self.doc.number(node, "refx").unwrap_or(0.0);
        let refy = self.doc.number(node, "refy").unwrap_or(0.0);
        let vb = view_box_of(self.doc, node);
        let viewbox = vb
            .map(|v| view_box_mapped(self.doc, node, v, mw, mh))
            .unwrap_or_else(Affine::identity);
        // The reference point is in marker content coordinates, so it must
        // pass through the viewBox mapping (including letterbox centring)
        // before the viewport is moved onto the path vertex.
        let (ref_view_x, ref_view_y) = viewbox.apply(refx, refy);
        let orient_raw = self.doc.attr(node, "orient").unwrap_or("0").trim();
        let auto = orient_raw.eq_ignore_ascii_case("auto");
        let reverse = orient_raw.eq_ignore_ascii_case("auto-start-reverse");
        let mut angle = if auto || reverse {
            path_angle
        } else {
            parse_number(orient_raw).unwrap_or(0.0)
        };
        if reverse && is_start {
            angle += 180.0;
        }
        let pre = ctm
            .multiply(&Affine::translate(at.0, at.1))
            .multiply(&Affine::rotate(angle, 0.0, 0.0))
            .multiply(&Affine::scale(unit, unit));
        let clip_ctm = pre.multiply(&Affine::translate(-ref_view_x, -ref_view_y));
        let content_ctm = clip_ctm.multiply(&viewbox);
        let mut marker_style = Style::initial();
        marker_style.apply(self.doc, node, self.current);
        let overflow = self
            .doc
            .attr(node, "overflow")
            .map(|v| v.trim().eq_ignore_ascii_case("visible"))
            .unwrap_or(false);
        if overflow {
            self.depth += 1;
            self.render_nodes(node, &marker_style, content_ctm);
            self.depth -= 1;
            return;
        }
        let corners = [(0.0, 0.0), (mw, 0.0), (0.0, mh), (mw, mh)];
        let mut x0 = f32::MAX;
        let mut y0 = f32::MAX;
        let mut x1 = f32::MIN;
        let mut y1 = f32::MIN;
        for (x, y) in corners {
            let (px, py) = clip_ctm.apply(x, y);
            x0 = x0.min(px);
            y0 = y0.min(py);
            x1 = x1.max(px);
            y1 = y1.max(py);
        }
        let bx0 = (x0.floor() as i32).max(0);
        let by0 = (y0.floor() as i32).max(0);
        let bx1 = (x1.ceil() as i32).min(self.raster.width as i32);
        let by1 = (y1.ceil() as i32).min(self.raster.height as i32);
        if bx1 <= bx0 || by1 <= by0 {
            return;
        }
        let mut off = self.new_like(Raster::new((bx1 - bx0) as usize, (by1 - by0) as usize));
        off.depth = self.depth + 1;
        let shifted = Affine::translate(-(bx0 as f32), -(by0 as f32)).multiply(&content_ctm);
        off.render_nodes(node, &marker_style, shifted);
        self.raster.composite_at(bx0, by0, &off.raster);
    }

    fn render_shape(&mut self, node: usize, tag: &str, style: &Style, ctm: Affine) {
        let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut marker_paths: Vec<MarkerSubpath> = Vec::new();
        match tag {
            "path" => {
                if let Some(d) = self.doc.attr(node, "d") {
                    polys = flatten_path(d);
                    marker_paths = marker_path_subpaths(d);
                }
            }
            "rect" => {
                let fs = style.font_size;
                let x = self.coord_fs(node, "x", 0.0, false, 0, fs);
                let y = self.coord_fs(node, "y", 0.0, false, 1, fs);
                let w = self.coord_fs(node, "width", 0.0, false, 0, fs);
                let h = self.coord_fs(node, "height", 0.0, false, 1, fs);
                if w > 0.0 && h > 0.0 {
                    let rx = self.coord_fs(node, "rx", 0.0, false, 0, fs);
                    let ry = if self.doc.attr(node, "ry").is_some() {
                        self.coord_fs(node, "ry", 0.0, false, 1, fs)
                    } else {
                        rx
                    };
                    polys.push(rect_poly(x, y, w, h, rx, ry));
                }
            }
            "circle" => {
                let r = percent_radius(self.doc, node, "r", 0.0, self.viewport, style.font_size);
                if r > 0.0 {
                    let fs = style.font_size;
                    polys.push(ellipse_poly(
                        self.coord_fs(node, "cx", 0.0, false, 0, fs),
                        self.coord_fs(node, "cy", 0.0, false, 1, fs),
                        r,
                        r,
                    ));
                }
            }
            "ellipse" => {
                let fs = style.font_size;
                let rx = self.coord_fs(node, "rx", 0.0, false, 0, fs);
                let ry = self.coord_fs(node, "ry", 0.0, false, 1, fs);
                if rx > 0.0 && ry > 0.0 {
                    polys.push(ellipse_poly(
                        self.coord_fs(node, "cx", 0.0, false, 0, fs),
                        self.coord_fs(node, "cy", 0.0, false, 1, fs),
                        rx,
                        ry,
                    ));
                }
            }
            "line" => {
                let fs = style.font_size;
                let a = (
                    self.coord_fs(node, "x1", 0.0, false, 0, fs),
                    self.coord_fs(node, "y1", 0.0, false, 1, fs),
                );
                let b = (
                    self.coord_fs(node, "x2", 0.0, false, 0, fs),
                    self.coord_fs(node, "y2", 0.0, false, 1, fs),
                );
                polys.push(vec![a, b]);
                marker_paths = marker_point_subpaths(&[a, b], false);
            }
            "polyline" | "polygon" => {
                if let Some(pts) = self.doc.attr(node, "points") {
                    if let Some(mut poly) = point_list(pts) {
                        if tag == "polygon" && poly.len() > 2 {
                            marker_paths = marker_point_subpaths(&poly, true);
                            poly.push(poly[0]);
                        } else {
                            marker_paths = marker_point_subpaths(&poly, false);
                        }
                        polys.push(poly);
                    }
                }
            }
            _ => return,
        }
        if polys.is_empty() {
            return;
        }
        let mut bbox = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for poly in &polys {
            for &(x, y) in poly {
                bbox.0 = bbox.0.min(x);
                bbox.1 = bbox.1.min(y);
                bbox.2 = bbox.2.max(x);
                bbox.3 = bbox.3.max(y);
            }
        }
        let bbox = (bbox.0, bbox.1, bbox.2 - bbox.0, bbox.3 - bbox.1);
        // Map every point into device space once.
        let mut mapped: Vec<Vec<(f32, f32)>> = Vec::with_capacity(polys.len());
        for poly in polys {
            mapped.push(poly.into_iter().map(|(x, y)| ctm.apply(x, y)).collect());
        }
        let alpha = style.opacity;
        if self.clip_mode {
            self.raster.fill_polys(&mapped, Color::WHITE, style.even_odd, 1.0);
            return;
        }
        if tag != "line" && tag != "polyline" {
            if let Some(paint) = self.shape_paint(style, &style.fill_url, style.fill, bbox, ctm) {
                self.raster.fill_polys_paint(
                    &mapped,
                    &paint,
                    style.even_odd,
                    alpha * style.fill_opacity,
                    None,
                );
            }
        }
        // Closed shapes need their first point repeated so the stroke (and a
        // dash pattern running around the outline) covers the closing edge.
        if matches!(tag, "rect" | "circle" | "ellipse" | "polygon") {
            for poly in &mut mapped {
                if let (Some(&first), Some(&last)) = (poly.first(), poly.last()) {
                    if (first.0 - last.0).abs() > 1e-5 || (first.1 - last.1).abs() > 1e-5 {
                        poly.push(first);
                    }
                }
            }
        }
        let stroke_width = style.resolved_stroke_width(self.viewport);
        if stroke_width > 0.0 {
            if let Some(paint) = self.shape_paint(style, &style.stroke_url, style.stroke, bbox, ctm) {
                let scale = ctm.0[0].abs().max(ctm.0[3].abs()).max(0.01);
                let (dash, offset) = style.resolved_dash(self.viewport, style.font_size);
                if let Some(pattern) = dash {
                    let scaled: Vec<f32> = pattern.iter().map(|v| v * scale).collect();
                    self.raster.stroke_polys_dashed_paint(
                        &mapped,
                        stroke_width * scale,
                        style.cap,
                        &paint,
                        alpha * style.stroke_opacity,
                        None,
                        &scaled,
                        offset * scale,
                    );
                } else {
                    self.raster.stroke_polys_paint(
                        &mapped,
                        stroke_width * scale,
                        style.cap,
                        &paint,
                        alpha * style.stroke_opacity,
                        None,
                    );
                }
            }
        }
        self.render_markers(node, style, ctm, &marker_paths);
    }
}

/// Renders SVG markup into an RGBA image of the given pixel size.
pub fn render(markup: &str, width: usize, height: usize, current: Color) -> Option<Image> {
    render_with_fonts(markup, width, height, current, None)
}

/// Renders SVG with the page font stack, so `<text>` shares HTML's metrics
/// and fallbacks. External SVG images have no page context and pass `None`.
pub fn render_with_fonts(
    markup: &str,
    width: usize,
    height: usize,
    current: Color,
    fonts: Option<&FontSystem>,
) -> Option<Image> {
    render_with_fonts_styles(markup, width, height, current, fonts, &[])
}

/// Rasterises SVG markup with stylesheet declarations folded into its
/// presentation attributes. `overrides` follows document pre-order.
pub fn render_with_fonts_styles(
    markup: &str,
    width: usize,
    height: usize,
    current: Color,
    fonts: Option<&FontSystem>,
    overrides: &[SvgStyleOverride],
) -> Option<Image> {
    if width == 0 || height == 0 {
        return None;
    }
    let mut doc = XmlDoc::parse(markup)?;
    apply_style_overrides(&mut doc, overrides);
    let root = doc.root;
    let vb = view_box_of(&doc, root)
        .or_else(|| {
            let w = doc.number(root, "width")?;
            let h = doc.number(root, "height")?;
            if w > 0.0 && h > 0.0 {
                Some((0.0, 0.0, w, h))
            } else {
                None
            }
        })
        // An inline SVG sized only by CSS (Lobsters' logo has neither a
        // viewBox nor width/height attributes) uses its painted box as the
        // viewport, so percentage shapes in it have a basis.
        .unwrap_or((0.0, 0.0, width as f32, height as f32));
    let raster = Raster::new(width, height);
    let mut root_style = Style::initial();
    root_style.apply(&doc, root, current);
    let ctm = view_box_mapped(&doc, root, vb, width as f32, height as f32);
    let mut renderer = Renderer {
        doc: &doc,
        raster,
        current,
        depth: 0,
        fonts,
        viewport: (vb.2, vb.3),
        clip_mode: false,
    };
    renderer.render_nodes(root, &root_style, ctm);
    let mut raster = renderer.raster;
    let mut pixels = vec![0u8; width * height * 4];
    for i in 0..width * height {
        let a = raster.pixels[i * 4 + 3].clamp(0.0, 1.0);
        if a <= 0.0 {
            continue;
        }
        pixels[i * 4] = (raster.pixels[i * 4].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixels[i * 4 + 1] = (raster.pixels[i * 4 + 1].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixels[i * 4 + 2] = (raster.pixels[i * 4 + 2].clamp(0.0, 1.0) * 255.0).round() as u8;
        pixels[i * 4 + 3] = (a * 255.0).round() as u8;
    }
    raster.pixels = Vec::new();
    Some(Image::from_rgba(width, height, pixels))
}

/// Intrinsic size of an SVG image: the root's `width`/`height`, the way a
/// browser sizes it. When one is missing (or a percentage) the other is
/// derived from the `viewBox` ratio, and with neither the viewBox size is used.
pub fn intrinsic_size(markup: &str) -> Option<(f32, f32)> {
    let doc = XmlDoc::parse(markup)?;
    let root = doc.root;
    let w = absolute_length(&doc, root, "width");
    let h = absolute_length(&doc, root, "height");
    let vb = view_box_of(&doc, root);
    match (w, h, vb) {
        (Some(w), Some(h), _) => Some((w, h)),
        (Some(w), None, Some((_, _, vw, vh))) if vw > 0.0 => Some((w, w * vh / vw)),
        (None, Some(h), Some((_, _, vw, vh))) if vh > 0.0 => Some((h * vw / vh, h)),
        (None, None, Some((_, _, vw, vh))) => Some((vw, vh)),
        _ => None,
    }
}

/// CSS intrinsic metadata for an SVG image: absolute dimensions when the root
/// declares them, plus the intrinsic aspect ratio. An SVG with only a
/// `viewBox` has no intrinsic dimensions but does have a ratio: Chromium fills
/// the containing block with it (40x20 viewBox in a 400px box is 400x200).
pub fn intrinsic_layout(markup: &str) -> (Option<(f32, f32)>, Option<f32>) {
    let Some(doc) = XmlDoc::parse(markup) else { return (None, None) };
    let root = doc.root;
    let w = absolute_length(&doc, root, "width");
    let h = absolute_length(&doc, root, "height");
    let vb = view_box_of(&doc, root);
    match (w, h, vb) {
        (Some(w), Some(h), _) if w > 0.0 && h > 0.0 => (Some((w, h)), Some(w / h)),
        (Some(w), None, Some((_, _, vw, vh))) if vw > 0.0 => {
            let h = w * vh / vw;
            (Some((w, h)), Some(w / h))
        }
        (None, Some(h), Some((_, _, vw, vh))) if vh > 0.0 => {
            let w = h * vw / vh;
            (Some((w, h)), Some(w / h))
        }
        (None, None, Some((_, _, vw, vh))) if vw > 0.0 && vh > 0.0 => (None, Some(vw / vh)),
        _ => (None, None),
    }
}

/// An attribute as a positive pixel length: a percentage gives no intrinsic
/// size of its own.
fn absolute_length(doc: &XmlDoc, node: usize, name: &str) -> Option<f32> {
    let raw = doc.attr(node, name)?;
    if raw.trim().ends_with('%') {
        return None;
    }
    // An external SVG image has no page font context; CSS absolute units and
    // em/ex/rem against the initial 16px font decide its intrinsic size.
    unit_length(raw, 16.0).filter(|v| *v > 0.0)
}

// ---------------------------------------------------------------------------
// Geometry for `getBoundingClientRect` inside an SVG
// ---------------------------------------------------------------------------

/// An element's box inside an SVG, in the SVG's own pixels with the origin at
/// the root's top-left corner.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct SvgBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy)]
struct Bounds {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl Bounds {
    fn add(&mut self, o: Bounds) {
        self.x0 = self.x0.min(o.x0);
        self.y0 = self.y0.min(o.y0);
        self.x1 = self.x1.max(o.x1);
        self.y1 = self.y1.max(o.y1);
    }

    fn boxed(&self) -> SvgBox {
        SvgBox {
            x: self.x0,
            y: self.y0,
            w: (self.x1 - self.x0).max(0.0),
            h: (self.y1 - self.y0).max(0.0),
        }
    }
}

fn union(a: Option<Bounds>, b: Option<Bounds>) -> Option<Bounds> {
    match (a, b) {
        (Some(mut a), Some(b)) => {
            a.add(b);
            Some(a)
        }
        (a, b) => a.or(b),
    }
}

/// Font properties the caller's cascade resolved for one SVG element. The
/// rasteriser cannot see a stylesheet, so `font-size: 24px` on `<text>` only
/// reaches measurement when the engine passes it in. Each property has its
/// own `flags` bit, so a stylesheet that sets only `font-size` does not erase
/// a `letter-spacing` or `font-style` presentation attribute.
#[derive(Clone, Debug, Default)]
pub struct SvgFont {
    pub family: String,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub letter_spacing: f32,
    /// `text-anchor`: 0 start, 1 middle, 2 end, 3 "not resolved, keep the
    /// presentation attribute".
    pub anchor: u8,
    /// Which fields above the cascade resolved; 0 means none.
    pub flags: u8,
}

impl SvgFont {
    pub const FONT_SIZE: u8 = 1;
    pub const FAMILY: u8 = 2;
    pub const WEIGHT: u8 = 4;
    pub const ITALIC: u8 = 8;
    pub const LETTER_SPACING: u8 = 16;
}

/// A path a `<textPath>` runs along: the flattened polyline plus the distance
/// from the start to each point, so a pen position maps to a point and angle.
struct PathGeom {
    pts: Vec<(f32, f32)>,
    cum: Vec<f32>,
    len: f32,
}

impl PathGeom {
    fn from_d(d: &str) -> Option<PathGeom> {
        // Text runs along one continuous subpath. A path like
        // `M337.5,337.5 m-320,0 a…` opens with a bare moveto and draws the ring
        // in the second subpath, so taking the longest subpath — rather than
        // gluing every subpath together, which would add the jump between them
        // to the length — puts the text where the ink is.
        let mut pts: Vec<(f32, f32)> = Vec::new();
        let mut best = 0.0f32;
        for poly in flatten_path(d) {
            let mut sub: Vec<(f32, f32)> = Vec::with_capacity(poly.len());
            for p in poly {
                if sub.last().map(|l| (l.0 - p.0).abs() + (l.1 - p.1).abs() < 1e-4).unwrap_or(false) {
                    continue;
                }
                sub.push(p);
            }
            let len: f32 = sub
                .windows(2)
                .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
                .sum();
            if len > best {
                best = len;
                pts = sub;
            }
        }
        if pts.len() < 2 {
            return None;
        }
        let mut cum = Vec::with_capacity(pts.len());
        let mut acc = 0.0f32;
        cum.push(0.0);
        for w in pts.windows(2) {
            acc += (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
            cum.push(acc);
        }
        Some(PathGeom { pts, cum, len: acc })
    }

    /// Point and tangent angle at `dist` along the path.
    fn at(&self, dist: f32) -> ((f32, f32), f32) {
        let d = dist.clamp(0.0, self.len);
        let i = match self.cum.binary_search_by(|c| c.partial_cmp(&d).unwrap_or(std::cmp::Ordering::Less)) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let i = i.min(self.pts.len() - 2);
        let (a, b) = (self.pts[i], self.pts[i + 1]);
        let seg = (self.cum[i + 1] - self.cum[i]).max(1e-6);
        let t = ((d - self.cum[i]) / seg).clamp(0.0, 1.0);
        let x = a.0 + (b.0 - a.0) * t;
        let y = a.1 + (b.1 - a.1) * t;
        ((x, y), (b.1 - a.1).atan2(b.0 - a.0))
    }
}

/// The position of a text run: horizontal runs use `x`/`baseline`, a run on a
/// path uses `consumed` (distance along it) and `lift` (how far off the path,
/// which is what `dy` does on a `<textPath>`).
#[derive(Clone)]
struct TextPen {
    x: f32,
    baseline: f32,
    consumed: f32,
    lift: f32,
    /// Extra advance per glyph from `textLength`.
    extra: f32,
    /// Glyphs of the `textLength` run still to be laid out, so the extra space
    /// goes *between* them and not after the last one.
    remaining: usize,
    path: Option<Rc<PathGeom>>,
}

impl TextPen {
    fn origin() -> TextPen {
        TextPen { x: 0.0, baseline: 0.0, consumed: 0.0, lift: 0.0, extra: 0.0, remaining: 0, path: None }
    }
}

/// Walks the document the way the renderer does, but collects each element's
/// bounding box instead of drawing it.
struct Measurer<'a> {
    doc: &'a XmlDoc,
    depth: u32,
    out: Vec<SvgBox>,
    /// Fonts to measure text with. Without them a text run has no box, as
    /// before this measured anything but shapes.
    fonts: Option<&'a FontSystem>,
    /// Per-slot computed fonts, supplied by the caller's cascade.
    styles: &'a [SvgFont],
    /// The run being measured, inside a `<text>` subtree.
    pen: Option<TextPen>,
    /// Path geometry per `<textPath>` node, built once (and cached as `None`
    /// when the reference does not resolve).
    paths: HashMap<usize, Option<Rc<PathGeom>>>,
    /// Index of the SVG root, the start of the pre-order the slots follow.
    root: usize,
    /// Depth inside a subtree that lays nothing out (a definition container or
    /// an element with `display: none`). Its descendants still take slots, so
    /// the pre-order keeps matching the DOM, but their boxes stay empty the way
    /// Chromium reports them. `visibility: hidden` keeps geometry boxes, as
    /// Chromium does; only painting hides those elements.
    hidden: u32,
    /// SVG viewport in user units, for percentage shape lengths.
    viewport: (f32, f32),
}

impl<'a> Measurer<'a> {
    /// Records a slot for every element it visits, in document order, so the
    /// caller can match slots to its own DOM walk. `record` is false while
    /// measuring a `<use>` target, which lives elsewhere in the tree and
    /// already has its own slots.
    fn measure(&mut self, node: usize, ctm: Affine, record: bool, inherited: &Style) -> Option<Bounds> {
        if self.depth > 48 {
            return None;
        }
        let slot = if record {
            let i = self.out.len();
            self.out.push(SvgBox::default());
            Some(i)
        } else {
            None
        };
        let tag = self.doc.nodes[node].tag.clone();
        let mut style = inherited.clone();
        style.apply(self.doc, node, Color::BLACK);
        if let Some(i) = slot {
            if let Some(f) = self.styles.get(i) {
                if f.size > 0.0 {
                    style.apply_font(f);
                }
            }
        }
        let hidden = self
            .doc
            .attr(node, "display")
            .map(|v| v.trim() == "none")
            .unwrap_or(false);
        let mut bounds: Option<Bounds> = None;
        // `<defs>`, `<clipPath>` and friends paint nothing and lay nothing
        // out: Chromium reports an empty rect for every element inside them,
        // even when the shape has real geometry (a `<path>` in `<defs>` is
        // 0x0 there, not its 623x623 outline). The rasteriser still draws their
        // contents through `<use>`.
        let unrendered = NON_RENDERED.contains(&tag.as_str());
        if hidden || unrendered || self.hidden > 0 {
            let saved = self.hidden;
            self.hidden = saved + 1;
            for child in self.doc.nodes[node].children.clone() {
                self.measure(child, ctm, record, &style);
            }
            self.hidden = saved;
        } else {
            let mut ctm = ctm;
            if let Some(t) = self.doc.attr(node, "transform") {
                ctm = ctm.multiply(&parse_transform(t));
            }
            match tag.as_str() {
                "g" | "a" | "switch" => {
                    self.depth += 1;
                    for child in self.doc.nodes[node].children.clone() {
                        bounds = union(bounds, self.measure(child, ctm, record, &style));
                    }
                    self.depth -= 1;
                }
                "svg" if node == self.root => {
                    self.depth += 1;
                    for child in self.doc.nodes[node].children.clone() {
                        bounds = union(bounds, self.measure(child, ctm, record, &style));
                    }
                    self.depth -= 1;
                }
                "svg" => {
                    let len = |name: &str, axis: usize, default: f32| -> f32 {
                        let Some(raw) = self.doc.attr(node, name) else { return default };
                        let basis = if axis == 0 { self.viewport.0 } else { self.viewport.1 };
                        length_value(raw, default, basis, style.font_size)
                    };
                    let x = len("x", 0, 0.0);
                    let y = len("y", 1, 0.0);
                    let w = len("width", 0, self.viewport.0);
                    let h = len("height", 1, self.viewport.1);
                    if w <= 0.0 || h <= 0.0 {
                        let saved = self.hidden;
                        self.hidden = saved + 1;
                        for child in self.doc.nodes[node].children.clone() {
                            self.measure(child, ctm, record, &style);
                        }
                        self.hidden = saved;
                    } else {
                        let vb = view_box_of(self.doc, node);
                        let base = ctm.multiply(&Affine::translate(x, y));
                        let child_ctm = match vb {
                            Some(v) => base.multiply(&view_box_mapped(self.doc, node, v, w, h)),
                            None => base,
                        };
                        let previous_viewport = self.viewport;
                        self.viewport = vb.map(|v| (v.2, v.3)).unwrap_or((w, h));
                        self.depth += 1;
                        for child in self.doc.nodes[node].children.clone() {
                            bounds = union(bounds, self.measure(child, child_ctm, record, &style));
                        }
                        self.depth -= 1;
                        self.viewport = previous_viewport;
                    }
                }
                "text" | "tspan" | "textpath" | "tref" => {
                    bounds = self.text_node(node, &tag, &style, ctm);
                }
                "use" => {
                    let href = self
                        .doc
                        .attr(node, "href")
                        .or_else(|| self.doc.attr(node, "xlink:href"))
                        .unwrap_or("");
                    if let Some(id) = href.split('#').nth(1) {
                        if let Some(&target) = self.doc.ids.get(id) {
                            let len = |name: &str, axis: usize| -> Option<f32> {
                                let raw = self.doc.attr(node, name)?;
                                let basis = if axis == 0 { self.viewport.0 } else { self.viewport.1 };
                                Some(length_value(raw, 0.0, basis, style.font_size))
                            };
                            let x = len("x", 0).unwrap_or(0.0);
                            let y = len("y", 1).unwrap_or(0.0);
                            let mut t = ctm.multiply(&Affine::translate(x, y));
                            let w = len("width", 0);
                            let h = len("height", 1);
                            let aspect = parse_preserve_aspect(
                                self.doc
                                    .attr(target, "preserveaspectratio")
                                    .or_else(|| self.doc.attr(node, "preserveaspectratio")),
                            );
                            if let (Some(vb), Some(w), Some(h)) = (view_box_of(self.doc, target), w, h) {
                                if w > 0.0 && h > 0.0 {
                                    t = t.multiply(&view_box_affine(vb, w, h, aspect));
                                }
                            } else if let (Some(vb), Some(w)) = (view_box_of(self.doc, target), w) {
                                t = t.multiply(&view_box_affine(vb, w, w * vb.3 / vb.2, aspect));
                            } else if let (Some(vb), Some(h)) = (view_box_of(self.doc, target), h) {
                                t = t.multiply(&view_box_affine(vb, h * vb.2 / vb.3, h, aspect));
                            }
                            self.depth += 1;
                            bounds = self.measure(target, t, false, &style);
                            self.depth -= 1;
                        }
                    }
                }
                // Not drawn, but the shapes it holds still have geometry a
                // script can ask for. Its own box stays empty, like Chromium's.
                _ if SKIP.contains(&tag.as_str()) => {
                    self.depth += 1;
                    for child in self.doc.nodes[node].children.clone() {
                        self.measure(child, ctm, record, &style);
                    }
                    self.depth -= 1;
                }
                _ => bounds = self.shape(node, &tag, ctm, style.font_size),
            }
        }
        if let Some(i) = slot {
            if let Some(b) = bounds {
                self.out[i] = b.boxed();
            }
        }
        bounds
    }

    /// A text run and everything nested in it. Chromium reports the union of
    /// the glyph boxes a run occupies, so a `<text>` box covers its `<tspan>`s
    /// and each `<tspan>` gets the box of its own glyphs.
    fn text_node(&mut self, node: usize, tag: &str, style: &Style, ctm: Affine) -> Option<Bounds> {
        // Where the run starts: the pen left by the enclosing run, or the
        // origin for a top-level `<text>`.
        let mut pen = self.pen.take().unwrap_or_else(TextPen::origin);
        if tag == "textpath" {
            if let Some(path) = self.text_path_geometry(node) {
                let start = match self.doc.attr(node, "startoffset") {
                    Some(v) if v.trim().ends_with('%') => {
                        path.len * parse_number(v).unwrap_or(0.0) / 100.0
                    }
                    Some(v) => unit_length(v, style.font_size).unwrap_or(0.0),
                    None => 0.0,
                };
                pen.consumed = start;
                pen.x = 0.0;
                // A run placed on a path keeps the offset the text had before
                // it (`<text dy="70">` on a ring moves the text inward, not
                // down the page), so the baseline becomes a lift.
                pen.lift += pen.baseline;
                pen.baseline = 0.0;
                pen.path = Some(path);
            }
        }
        // `x`/`y` start a new run at an absolute position; `dx`/`dy` offset it.
        if let Some(x) = text_length_attr(self.doc, node, "x", self.viewport, style.font_size) {
            pen.x = x;
            if pen.path.is_some() {
                pen.consumed = x;
            }
        }
        if let Some(y) = text_length_attr(self.doc, node, "y", self.viewport, style.font_size) {
            pen.baseline = y;
        }
        if let Some(dx) = text_length_attr(self.doc, node, "dx", self.viewport, style.font_size) {
            pen.x += dx;
            pen.consumed += dx;
        }
        if let Some(dy) = text_length_attr(self.doc, node, "dy", self.viewport, style.font_size) {
            if pen.path.is_some() {
                // On a path, `dy` moves the run off the path rather than down
                // the page: it is the local y of the glyph boxes.
                pen.lift += dy;
            } else {
                pen.baseline += dy;
            }
        }
        // `textLength` stretches the run to a length by adding space between
        // glyphs (`lengthAdjust: spacing`, the default). The glyph boxes keep
        // their own advances, exactly like Chromium's.
        let (total, glyphs) = self.natural_run(node, style);
        if let Some(tl) = text_length_attr(self.doc, node, "textlength", self.viewport, style.font_size) {
            if glyphs > 1 && tl >= 0.0 {
                pen.extra = (tl - total) / (glyphs - 1) as f32;
                pen.remaining = glyphs;
            }
        }
        // `text-anchor` moves the whole run relative to its start point.
        if style.anchor != Anchor::Start {
            let shift = match style.anchor {
                Anchor::Middle => total / 2.0,
                Anchor::End => total,
                Anchor::Start => 0.0,
            };
            if pen.path.is_some() {
                pen.consumed = (pen.consumed - shift).max(0.0);
            } else {
                pen.x -= shift;
            }
        }
        // Text chunks and child elements interleave in document order, so each
        // chunk is laid out just before the child it precedes.
        let children = self.doc.nodes[node].children.clone();
        let chunks = self.doc.nodes[node].text.clone();
        let mut next_chunk = 0usize;
        let mut bounds: Option<Bounds> = None;
        for pos in 0..=children.len() {
            while next_chunk < chunks.len() && chunks[next_chunk].0 <= pos {
                let run = collapse_ws(&chunks[next_chunk].1);
                next_chunk += 1;
                if run.is_empty() {
                    continue;
                }
                let mut remaining = pen.remaining;
                let (b, advance, _) = self.run_bounds(&run, style, &pen, &ctm, &mut remaining);
                pen.remaining = remaining;
                bounds = union(bounds, b);
                pen.consumed += advance;
            }
            if pos == children.len() {
                break;
            }
            self.pen = Some(pen.clone());
            bounds = union(bounds, self.measure(children[pos], ctm, true, style));
            // The child leaves the pen where its own run ended.
            if let Some(after) = self.pen.take() {
                pen = after;
            }
        }
        self.pen = Some(pen);
        bounds
    }

    /// Total advance and glyph count of a text element's whole subtree, used
    /// for `textLength` and `text-anchor`. It walks without recording slots.
    fn natural_run(&self, node: usize, style: &Style) -> (f32, usize) {
        let Some(fonts) = self.fonts else {
            return (0.0, 0);
        };
        let spec = style.font_spec();
        let mut width = 0.0f32;
        let mut count = 0usize;
        for (_, chunk) in &self.doc.nodes[node].text {
            for ch in collapse_ws(chunk).chars() {
                width += fonts.measure(&ch.to_string(), &spec);
                count += 1;
            }
        }
        for &child in &self.doc.nodes[node].children {
            let tag = self.doc.nodes[child].tag.as_str();
            if !matches!(tag, "text" | "tspan" | "textpath" | "tref" | "a") {
                continue;
            }
            let mut cs = style.clone();
            cs.apply(self.doc, child, Color::BLACK);
            if let Some(f) = self.styles.get(self.slot_of(child)) {
                if f.size > 0.0 {
                    cs.apply_font(f);
                }
            }
            let (cw, cn) = self.natural_run(child, &cs);
            width += cw;
            count += cn;
        }
        (width, count)
    }

    /// The slot a node's element occupies in `out`, for the style list. Only
    /// used by `natural_run`, which runs once per text element.
    fn slot_of(&self, node: usize) -> usize {
        let mut idx = 0usize;
        let mut stack = vec![self.root];
        while let Some(n) = stack.pop() {
            if n == node {
                return idx;
            }
            idx += 1;
            for &child in self.doc.nodes[n].children.iter().rev() {
                stack.push(child);
            }
        }
        usize::MAX
    }

    /// Union of the glyph boxes of one run of text, and how far it advances.
    fn run_bounds(
        &self,
        text: &str,
        style: &Style,
        pen: &TextPen,
        ctm: &Affine,
        remaining: &mut usize,
    ) -> (Option<Bounds>, f32, usize) {
        let Some(fonts) = self.fonts else {
            return (None, 0.0, 0);
        };
        if text.is_empty() {
            return (None, 0.0, 0);
        }
        let spec = style.font_spec();
        let m = fonts.metrics(&spec);
        let mut acc: Option<Bounds> = None;
        let mut dist = pen.consumed;
        let mut count = 0usize;
        for ch in text.chars() {
            let adv = fonts.measure(&ch.to_string(), &spec);
            let quad = match &pen.path {
                Some(path) => {
                    let (p, ang) = path.at(dist);
                    let (sin, cos) = ang.sin_cos();
                    let mut b: Option<Bounds> = None;
                    for (lx, ly) in [
                        (0.0, pen.lift - m.ascent),
                        (adv, pen.lift - m.ascent),
                        (adv, pen.lift + m.descent),
                        (0.0, pen.lift + m.descent),
                    ] {
                        let (x, y) = ctm.apply(p.0 + lx * cos - ly * sin, p.1 + lx * sin + ly * cos);
                        b = union(b, Some(Bounds { x0: x, y0: y, x1: x, y1: y }));
                    }
                    b
                }
                None => {
                    let (x0, y0) = ctm.apply(pen.x + dist, pen.baseline + pen.lift - m.ascent);
                    let (x1, y1) = ctm.apply(pen.x + dist + adv, pen.baseline + pen.lift + m.descent);
                    Some(Bounds {
                        x0: x0.min(x1),
                        y0: y0.min(y1),
                        x1: x0.max(x1),
                        y1: y0.max(y1),
                    })
                }
            };
            acc = union(acc, quad);
            // `textLength` adds space *between* glyphs, so the last glyph's own
            // advance closes the stretched run. Runs are per text node, so the
            // count of glyphs left lives in the pen, not in this run.
            dist += adv;
            *remaining = remaining.saturating_sub(1);
            if *remaining > 0 {
                dist += pen.extra;
            }
            count += 1;
        }
        (acc, dist - pen.consumed, count)
    }

    /// The path a `<textPath>` follows, resolved through its `href`.
    fn text_path_geometry(&mut self, node: usize) -> Option<Rc<PathGeom>> {
        if let Some(hit) = self.paths.get(&node) {
            return hit.clone();
        }
        let href = self
            .doc
            .attr(node, "href")
            .or_else(|| self.doc.attr(node, "xlink:href"))
            .unwrap_or("");
        let geom = href
            .split('#')
            .nth(1)
            .and_then(|id| self.doc.ids.get(id).copied())
            .and_then(|target| self.doc.attr(target, "d"))
            .and_then(PathGeom::from_d)
            .map(Rc::new);
        self.paths.insert(node, geom.clone());
        geom
    }

    fn shape(&self, node: usize, tag: &str, ctm: Affine, font_size: f32) -> Option<Bounds> {
        let mut out: Option<Bounds> = None;
        for poly in self.shape_points(node, tag, font_size) {
            for (x, y) in poly {
                let (px, py) = ctm.apply(x, y);
                out = match out {
                    Some(mut b) => {
                        b.x0 = b.x0.min(px);
                        b.y0 = b.y0.min(py);
                        b.x1 = b.x1.max(px);
                        b.y1 = b.y1.max(py);
                        Some(b)
                    }
                    None => Some(Bounds { x0: px, y0: py, x1: px, y1: py }),
                };
            }
        }
        out
    }

    fn shape_points(&self, node: usize, tag: &str, font_size: f32) -> Vec<Vec<(f32, f32)>> {
        let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
        let coord = |name: &str, default: f32, axis: usize| {
            let Some(raw) = self.doc.attr(node, name) else { return default };
            let basis = if axis == 0 { self.viewport.0 } else { self.viewport.1 };
            length_value(raw, default, basis, font_size)
        };
        match tag {
            "path" => {
                if let Some(d) = self.doc.attr(node, "d") {
                    polys = flatten_path(d);
                }
            }
            "rect" => {
                let (x, y) = (coord("x", 0.0, 0), coord("y", 0.0, 1));
                let (w, h) = (coord("width", 0.0, 0), coord("height", 0.0, 1));
                if w > 0.0 && h > 0.0 {
                    let rx = coord("rx", 0.0, 0);
                    let ry = if self.doc.attr(node, "ry").is_some() {
                        coord("ry", 0.0, 1)
                    } else {
                        rx
                    };
                    polys.push(rect_poly(x, y, w, h, rx, ry));
                }
            }
            "circle" => {
                let r = percent_radius(self.doc, node, "r", 0.0, self.viewport, font_size);
                if r > 0.0 {
                    polys.push(ellipse_poly(
                        coord("cx", 0.0, 0),
                        coord("cy", 0.0, 1),
                        r,
                        r,
                    ));
                }
            }
            "ellipse" => {
                let (rx, ry) = (coord("rx", 0.0, 0), coord("ry", 0.0, 1));
                if rx > 0.0 && ry > 0.0 {
                    polys.push(ellipse_poly(
                        coord("cx", 0.0, 0),
                        coord("cy", 0.0, 1),
                        rx,
                        ry,
                    ));
                }
            }
            "line" => {
                polys.push(vec![
                    (coord("x1", 0.0, 0), coord("y1", 0.0, 1)),
                    (coord("x2", 0.0, 0), coord("y2", 0.0, 1)),
                ]);
            }
            "polyline" | "polygon" => {
                if let Some(pts) = self.doc.attr(node, "points") {
                    if let Some(poly) = point_list(pts) {
                        polys.push(poly);
                    }
                }
            }
            _ => {}
        }
        polys
    }
}

/// Bounding box of every element under an SVG root, in document order, in the
/// root's own pixels, measured without font metrics: text elements come back
/// empty. Callers that can measure text use [`element_boxes_with`].
pub fn element_boxes(markup: &str, width: f32, height: f32) -> Vec<SvgBox> {
    element_boxes_with(markup, width, height, None, &[])
}

/// Bounding box of every element under an SVG root, in document order, in the
/// root's own pixels.
///
/// `fonts` supplies text metrics: with it, `<text>`, `<tspan>` and `<textPath>`
/// report the union of the glyph boxes they occupy, the way Chromium does.
/// `styles` carries the computed font of each element (indexed by the same
/// pre-order as the result) so a `font-size` from a stylesheet is honoured;
/// without an entry the presentation attributes decide.
pub fn element_boxes_with(
    markup: &str,
    width: f32,
    height: f32,
    fonts: Option<&FontSystem>,
    styles: &[SvgFont],
) -> Vec<SvgBox> {
    element_boxes_with_styles(markup, width, height, fonts, styles, &[])
}

pub fn element_boxes_with_styles(
    markup: &str,
    width: f32,
    height: f32,
    fonts: Option<&FontSystem>,
    styles: &[SvgFont],
    overrides: &[SvgStyleOverride],
) -> Vec<SvgBox> {
    if width <= 0.0 || height <= 0.0 {
        return Vec::new();
    }
    let Some(mut doc) = XmlDoc::parse(markup) else {
        return Vec::new();
    };
    apply_style_overrides(&mut doc, overrides);
    let root = doc.root;
    // Like the rasteriser, an inline SVG with no viewBox or numeric size
    // uses its rendered box as the viewport, so child boxes and percentage
    // geometry still resolve.
    let vb = view_box_of(&doc, root)
        .or_else(|| {
            let w = doc.number(root, "width")?;
            let h = doc.number(root, "height")?;
            if w > 0.0 && h > 0.0 {
                Some((0.0, 0.0, w, h))
            } else {
                None
            }
        })
        .unwrap_or((0.0, 0.0, width, height));
    let ctm = view_box_mapped(&doc, root, vb, width, height);
    let mut m = Measurer {
        doc: &doc,
        depth: 0,
        out: Vec::new(),
        fonts,
        styles,
        pen: None,
        paths: HashMap::new(),
        root,
        hidden: 0,
        viewport: (vb.2, vb.3),
    };
    m.measure(root, ctm, true, &Style::initial());
    if let Some(first) = m.out.first_mut() {
        *first = SvgBox { x: 0.0, y: 0.0, w: width, h: height };
    }
    m.out
}

fn arithmetic_raster(a: &Raster, b: &Raster, k: [f32; 4]) -> Raster {
    let mut out = Raster::new(a.width, a.height);
    for i in 0..a.width * a.height {
        for c in 0..4 {
            let av = a.pixels[i * 4 + c];
            let bv = b.pixels[i * 4 + c];
            out.pixels[i * 4 + c] = (k[0] * av * bv + k[1] * av + k[2] * bv + k[3]).clamp(0.0, 1.0);
        }
    }
    out
}

fn composite_raster(a: &Raster, b: &Raster, op: &str) -> Raster {
    let mut out = Raster::new(a.width, a.height);
    let n = a.width * a.height;
    let op = op.trim().to_ascii_lowercase();
    for i in 0..n {
        let aa = a.pixels[i * 4 + 3];
        let ba = b.pixels[i * 4 + 3];
        let (fa, fb) = match op.as_str() {
            "in" => (ba, 0.0),
            "out" => (1.0 - ba, 0.0),
            "atop" => (ba, 1.0 - aa),
            "xor" => (1.0 - ba, 1.0 - aa),
            "arithmetic" => (1.0, 1.0),
            _ => (1.0, 1.0),
        };
        let mut out_a = aa * fa + ba * fb;
        if op == "arithmetic" {
            out_a = (aa + ba).clamp(0.0, 1.0);
        }
        out_a = out_a.clamp(0.0, 1.0);
        if out_a <= 0.0001 {
            continue;
        }
        for c in 0..3 {
            let av = a.pixels[i * 4 + c];
            let bv = b.pixels[i * 4 + c];
            out.pixels[i * 4 + c] = match op.as_str() {
                "in" | "out" => av,
                "atop" => (av * ba + bv * (1.0 - aa)) / out_a.max(0.001),
                "xor" => (av * (1.0 - ba) + bv * (1.0 - aa)) / out_a.max(0.001),
                "arithmetic" => (av + bv).clamp(0.0, 1.0),
                _ => (av * aa + bv * ba * (1.0 - aa)) / out_a.max(0.001),
            };
        }
        out.pixels[i * 4 + 3] = out_a;
    }
    out
}

fn blend_channel(a: f32, b: f32, mode: &str) -> f32 {
    match mode {
        "multiply" => a * b,
        "screen" => 1.0 - (1.0 - a) * (1.0 - b),
        "darken" => a.min(b),
        "lighten" => a.max(b),
        "overlay" => if a < 0.5 { 2.0 * a * b } else { 1.0 - 2.0 * (1.0 - a) * (1.0 - b) },
        "hard-light" => if b < 0.5 { 2.0 * a * b } else { 1.0 - 2.0 * (1.0 - a) * (1.0 - b) },
        "soft-light" => {
            if b <= 0.5 { a - (1.0 - 2.0 * b) * a * (1.0 - a) } else { a + (2.0 * b - 1.0) * ((if a <= 0.25 { ((16.0 * a - 12.0) * a + 4.0) * a } else { a.sqrt() }) - a) }
        }
        "difference" => (a - b).abs(),
        "exclusion" => a + b - 2.0 * a * b,
        "color-dodge" => if b >= 1.0 { 1.0 } else { (a / (1.0 - b)).min(1.0) },
        "color-burn" => if b <= 0.0 { 0.0 } else { 1.0 - ((1.0 - a) / b).min(1.0) },
        _ => a,
    }
}

fn blend_raster(a: &Raster, b: &Raster, mode: &str) -> Raster {
    let mut out = Raster::new(a.width, a.height);
    let mode = mode.trim().to_ascii_lowercase();
    for i in 0..a.width * a.height {
        let aa = a.pixels[i * 4 + 3];
        let ba = b.pixels[i * 4 + 3];
        let oa = aa + ba * (1.0 - aa);
        if oa <= 0.0001 {
            continue;
        }
        for c in 0..3 {
            let av = a.pixels[i * 4 + c];
            let bv = b.pixels[i * 4 + c];
            let blended = blend_channel(av, bv, &mode);
            out.pixels[i * 4 + c] = (blended * ba + av * (1.0 - ba)).clamp(0.0, 1.0);
        }
        out.pixels[i * 4 + 3] = oa.min(1.0);
    }
    out
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

fn color_matrix(source: &Raster, kind: &str, values: &str) -> Raster {
    let mut m = [0.0f32; 20];
    let n = number_list(values);
    let kind = kind.trim().to_ascii_lowercase();
    match kind.as_str() {
        "huerotate" => {
            let angle = n.first().copied().unwrap_or(0.0).to_radians();
            let (s, c) = angle.sin_cos();
            let (lr, lg, lb) = (0.213f32, 0.715f32, 0.072f32);
            m = [
                lr + c * (1.0 - lr) + s * -lr,
                lg + c * -lg + s * -lg,
                lb + c * -lb + s * (1.0 - lb),
                0.0, 0.0,
                lr + c * -lr + s * 0.143,
                lg + c * (1.0 - lg) + s * 0.140,
                lb + c * -lb + s * -0.283,
                0.0, 0.0,
                lr + c * -lr + s * -(1.0 - lr),
                lg + c * -lg + s * lg,
                lb + c * (1.0 - lb) + s * lb,
                0.0, 0.0,
                0.0, 0.0, 0.0, 1.0, 0.0,
            ];
        }
        "saturate" => {
            let s = n.first().copied().unwrap_or(1.0);
            let (lr, lg, lb) = (0.213f32, 0.715f32, 0.072f32);
            m = [
                lr + (1.0 - lr) * s, lg - lg * s, lb - lb * s, 0.0, 0.0,
                lr - lr * s, lg + (1.0 - lg) * s, lb - lb * s, 0.0, 0.0,
                lr - lr * s, lg - lg * s, lb + (1.0 - lb) * s, 0.0, 0.0,
                0.0, 0.0, 0.0, 1.0, 0.0,
            ];
        }
        "luminancetoalpha" => {
            m = [0.0; 20];
            m[3] = 1.0;
            m[8] = 1.0;
            m[13] = 1.0;
            m[18] = 0.0;
            m[15] = 0.2126;
            m[16] = 0.7152;
            m[17] = 0.0722;
            m[19] = 1.0;
        }
        _ => {
            for (i, v) in n.iter().take(20).enumerate() {
                m[i] = *v;
            }
            if n.len() < 20 {
                m = [
                    1.0, 0.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 0.0, 1.0, 0.0,
                ];
            }
        }
    }
    if kind == "luminancetoalpha" {
        let mut out = Raster::new(source.width, source.height);
        for i in 0..source.width * source.height {
            let r = to_linear(source.pixels[i * 4]);
            let g = to_linear(source.pixels[i * 4 + 1]);
            let b = to_linear(source.pixels[i * 4 + 2]);
            out.pixels[i * 4 + 3] = (0.2126 * r + 0.7152 * g + 0.0722 * b) * source.pixels[i * 4 + 3];
        }
        return out;
    }
    let mut out = Raster::new(source.width, source.height);
    for i in 0..source.width * source.height {
        let r = source.pixels[i * 4];
        let g = source.pixels[i * 4 + 1];
        let b = source.pixels[i * 4 + 2];
        let a = source.pixels[i * 4 + 3];
        // SVG filters default to linearRGB; colour matrices on sRGB values
        // (especially hueRotate) otherwise look muddy and brown.
        let (lr, lg, lb) = (to_linear(r), to_linear(g), to_linear(b));
        let nr = m[0] * lr + m[1] * lg + m[2] * lb + m[3] * a + m[4] / 255.0;
        let ng = m[5] * lr + m[6] * lg + m[7] * lb + m[8] * a + m[9] / 255.0;
        let nb = m[10] * lr + m[11] * lg + m[12] * lb + m[13] * a + m[14] / 255.0;
        let na = m[15] * lr + m[16] * lg + m[17] * lb + m[18] * a + m[19] / 255.0;
        out.pixels[i * 4] = from_linear(nr);
        out.pixels[i * 4 + 1] = from_linear(ng);
        out.pixels[i * 4 + 2] = from_linear(nb);
        out.pixels[i * 4 + 3] = na.clamp(0.0, 1.0);
    }
    out
}

/// Sniffs whether a resource is an SVG document.
pub fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    head.windows(5).any(|w| w.eq_ignore_ascii_case(b"<svg ")) || head.windows(4).any(|w| w.eq_ignore_ascii_case(b"<svg"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ink(img: &Image) -> usize {
        img.pixels.chunks_exact(4).filter(|p| p[3] > 0).count()
    }

    #[test]
    fn fills_a_rect_and_a_path() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
            <rect x="1" y="1" width="4" height="4" fill="#f00"/>
            <path d="M5 5 L9 5 L9 9 Z" fill="rgb(0,0,255)"/>
        </svg>"##;
        let img = render(svg, 20, 20, Color::BLACK).expect("render");
        assert!(ink(&img) > 40, "ink {}", ink(&img));
        assert_eq!(img.sample(4, 4), Color::rgb(255, 0, 0));
        let blue = img.sample(17, 17);
        assert!(blue.b > 180 && blue.r < 60, "blue pixel {blue:?}");
    }

    #[test]
    fn a_mask_multiplies_by_luminance() {
        let svg = r##"<svg width="320" height="240" viewBox="0 0 320 240"><defs><linearGradient id="fade" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#000"/></linearGradient><mask id="fm" maskUnits="userSpaceOnUse" x="0" y="0" width="320" height="240"><rect width="320" height="240" fill="url(#fade)"/></mask></defs><g mask="url(#fm)" transform="translate(0 150)"><rect x="10" y="0" width="300" height="66" fill="#059669"/></g></svg>"##;
        let img = render(svg, 320, 240, Color::BLACK).expect("render");
        let left = img.sample(20, 180);
        let right = img.sample(300, 180);
        assert_eq!(left.g, 150, "left {left:?}");
        assert!(left.a > 200, "left alpha {left:?}");
        assert!(right.a < left.a / 4, "right should fade out: {right:?}");
    }

    #[test]
    fn a_pattern_repeats_its_tile() {
        let svg = r##"<svg width="320" height="240" viewBox="0 0 320 240"><defs><pattern id="dots" patternUnits="userSpaceOnUse" width="20" height="20"><rect width="20" height="20" fill="#e0e7ff"/><circle cx="6" cy="6" r="3.5" fill="#4338ca"/></pattern></defs><rect x="10" y="10" width="100" height="80" fill="url(#dots)"/></svg>"##;
        let img = render(svg, 320, 240, Color::BLACK).expect("render");
        for (x, y) in [(26, 26), (46, 26), (26, 46), (46, 46)] {
            let c = img.sample(x, y);
            assert!(c.b > 150 && c.b as i32 > c.r as i32 + 60, "dot at {x},{y}: {c:?}");
        }
        let bg = img.sample(31, 31);
        assert!(bg.r > 200 && bg.b > 240, "background between dots {bg:?}");
    }

    #[test]
    fn a_linear_gradient_uses_the_shapes_bounding_box() {
        let svg = r##"<svg width="100" height="20" viewBox="0 0 100 20"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#ff0000"/><stop offset="1" stop-color="#0000ff"/></linearGradient></defs><rect width="100" height="20" fill="url(#g)"/></svg>"##;
        let img = render(svg, 100, 20, Color::BLACK).expect("render");
        let left = img.sample(3, 10);
        let mid = img.sample(50, 10);
        let right = img.sample(96, 10);
        assert!(left.r > 200 && left.b < 40, "left {left:?}");
        assert!(mid.r > 80 && mid.r < 190 && mid.b > 80, "mid {mid:?}");
        assert!(right.b > 200 && right.r < 40, "right {right:?}");
    }

    #[test]
    fn a_clip_path_limits_the_drawn_area() {
        let svg = r##"<svg width="100" height="100" viewBox="0 0 100 100"><defs><clipPath id="c"><rect x="25" y="25" width="50" height="50"/></clipPath></defs><rect width="100" height="100" fill="#e11d48" clip-path="url(#c)"/></svg>"##;
        let img = render(svg, 100, 100, Color::BLACK).expect("render");
        assert_eq!(img.sample(50, 50).r, 225);
        assert_eq!(img.sample(10, 10).a, 0);
        assert_eq!(img.sample(90, 90).a, 0);
    }

    #[test]
    fn a_gaussian_blur_softens_the_edge() {
        let svg = r##"<svg width="100" height="100" viewBox="0 0 100 100"><defs><filter id="b" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="4"/></filter></defs><circle cx="50" cy="50" r="20" fill="#2563eb" filter="url(#b)"/></svg>"##;
        let img = render(svg, 100, 100, Color::BLACK).expect("render");
        let center = img.sample(50, 50);
        assert!(center.a > 240 && center.b > 180, "center {center:?}");
        let edge = img.sample(73, 50);
        assert!(edge.a > 10 && edge.a < 200, "blurred edge {edge:?}");
        assert_eq!(img.sample(2, 50).a, 0);
    }

    #[test]
    fn text_paints_glyphs_with_fill_and_tspan_colour() {
        let svg = r##"<svg width="200" height="60" viewBox="0 0 200 60"><text x="5" y="30" font-family="DejaVu Sans" font-size="24" fill="#1d4ed8">SVG <tspan fill="#dc2626">Text</tspan></text></svg>"##;
        let fonts = FontSystem::new();
        let img = render_with_fonts(svg, 200, 60, Color::BLACK, Some(&fonts)).expect("render");
        assert!(ink(&img) > 150, "text ink {}", ink(&img));
        let mut blue = 0;
        let mut red = 0;
        for p in img.pixels.chunks_exact(4) {
            if p[3] > 128 && p[2] > 150 && p[0] < 100 { blue += 1; }
            if p[3] > 128 && p[0] > 150 && p[2] < 100 { red += 1; }
        }
        assert!(blue > 20, "blue glyphs {blue}");
        assert!(red > 20, "red tspan glyphs {red}");
    }

    #[test]
    fn honours_viewbox_scaling_and_current_colour() {
        let svg = r##"<svg viewBox="0 0 24 24"><path d="M2 2h20v20H2z" fill="currentColor"/></svg>"##;
        let img = render(svg, 48, 48, Color::rgb(10, 120, 200)).expect("render");
        let c = img.sample(24, 24);
        assert!(c.b > 150 && c.r < 60, "currentColor {c:?}");
        assert_eq!(intrinsic_size(svg), Some((24.0, 24.0)));
    }

    #[test]
    fn intrinsic_size_uses_width_and_height_before_the_viewbox() {
        // Hacker News' triangle.svg: a 32x32 image whose 32x16 viewBox is
        // letterboxed, so `background-size: 10px` resolves to 10x10.
        let svg = r##"<svg width="32" height="32" viewBox="0 0 32 16"><path d="m2 27 14-29 14 29z"/></svg>"##;
        assert_eq!(intrinsic_size(svg), Some((32.0, 32.0)));
        let one_axis = r##"<svg width="32" viewBox="0 0 32 16"></svg>"##;
        assert_eq!(intrinsic_size(one_axis), Some((32.0, 16.0)));
        let percent = r##"<svg width="100%" height="100%" viewBox="0 0 24 24"></svg>"##;
        assert_eq!(intrinsic_size(percent), Some((24.0, 24.0)));
    }

    #[test]
    fn css_sized_svg_without_viewbox_uses_its_box_as_viewport() {
        let svg = r##"<svg><rect width="100%" height="100%" fill="#550000"/></svg>"##;
        let img = render(svg, 18, 18, Color::BLACK).expect("render");
        let p = img.sample(9, 9);
        assert!(p.a > 240 && p.r > 70 && p.g < 20, "red square pixel {p:?}");
        let boxes = element_boxes(svg, 18.0, 18.0);
        assert_eq!(boxes.len(), 2, "root and rect boxes");
        assert_eq!((boxes[0].w, boxes[0].h), (18.0, 18.0), "root box");
        assert_eq!(
            (boxes[1].x, boxes[1].y, boxes[1].w, boxes[1].h),
            (0.0, 0.0, 18.0, 18.0),
            "percentage rect box"
        );
    }

    #[test]
    fn percentage_shape_geometry_uses_the_viewport() {
        let svg = r##"<svg width="100" height="50"><rect x="50%" y="20%" width="50%" height="60%" fill="#0a0"/></svg>"##;
        let img = render(svg, 100, 50, Color::BLACK).expect("render");
        assert_eq!(img.sample(25, 20).a, 0, "left of percentage rect");
        assert!(img.sample(75, 30).g > 120, "inside percentage rect");
        assert_eq!(img.sample(75, 5).a, 0, "above percentage rect");
        let symbol = r##"<svg width="20" height="10"><defs><symbol id="s" viewBox="0 0 10 10"><rect width="10" height="10"/></symbol></defs><use href="#s" x="0%" y="0%" width="100%" height="100%" fill="#f00"/></svg>"##;
        let img = render(symbol, 20, 10, Color::BLACK).expect("render use");
        // `meet` letterboxes the 1:1 symbol in the 20x10 viewport at 10x10.
        assert_eq!(ink(&img), 100, "percentage use fills the viewport height");
    }

    #[test]
    fn symbol_accepts_the_html_adjusted_lowercase_viewbox() {
        let svg = r##"<svg width="20" height="20"><symbol id="s" viewbox="0 0 20 20"><circle cx="10" cy="10" r="8" fill="#000"/></symbol><use href="#s"/></svg>"##;
        let img = render(svg, 80, 80, Color::BLACK).expect("render");
        assert!(ink(&img) > 1500, "lowercase viewbox symbol ink {}", ink(&img));
    }

    #[test]
    fn compact_arc_flags_do_not_consume_the_endpoint() {
        // Dawn's account/search icons use `a3 3 0 116 0`: the flags are `1`
        // and `1`, then the endpoint `6 0`. Treating `116` as one number left
        // the path without an endpoint and painted only a dot.
        let svg = r##"<svg width="20" height="20" viewBox="0 0 20 20"><path d="M2 10a8 8 0 1116 0 8 8 0 01-16 0" fill="#000"/></svg>"##;
        let img = render(svg, 80, 80, Color::BLACK).expect("render");
        assert!(ink(&img) > 1500, "compact arc ink {}", ink(&img));
    }

    #[test]
    fn a_path_may_paint_past_its_viewbox_inside_the_image() {
        // The arrow path reaches above and below the viewBox; at 10x10 the
        // triangle must fill about 8x9 pixels, as it does in Chromium.
        let svg = r##"<svg width="32" height="32" viewBox="0 0 32 16"><path d="m2 27 14-29 14 29z" fill="#999"/></svg>"##;
        let img = render(svg, 10, 10, Color::BLACK).expect("render");
        assert!(ink(&img) > 20, "arrow ink {}", ink(&img));
        assert!(img.sample(5, 8).a > 200, "arrow should reach row 8: {:?}", img.sample(5, 8));
        assert!(img.sample(5, 3).a > 0, "arrow should start above row 5: {:?}", img.sample(5, 3));
    }

    #[test]
    fn resolves_use_references() {
        let svg = r##"<svg viewBox="0 0 10 10">
            <defs><path id="tri" d="M0 0 L10 0 L5 10 Z" fill="#0f0"/></defs>
            <use href="#tri"/>
        </svg>"##;
        let img = render(svg, 20, 20, Color::BLACK).expect("render");
        assert!(ink(&img) > 30, "use should paint: {}", ink(&img));
    }

    #[test]
    fn markers_sit_on_path_vertices_not_every_flattened_sample() {
        let svg = r##"<svg width="300" height="120" viewBox="0 0 300 120"><defs>
            <marker id="sq" markerWidth="10" markerHeight="10" refX="5" refY="5" markerUnits="userSpaceOnUse">
              <rect width="10" height="10" fill="#f00"/></marker></defs>
            <polyline points="20,20 120,20 220,20" fill="none" stroke="#000" stroke-width="2"
              marker-start="url(#sq)" marker-mid="url(#sq)" marker-end="url(#sq)"/>
            <path d="M20 80 L120 80 C160 20 200 140 240 80 L280 80" fill="none" stroke="#000"
              stroke-width="2" marker-start="url(#sq)" marker-mid="url(#sq)" marker-end="url(#sq)"/>
        </svg>"##;
        let img = render(svg, 300, 120, Color::BLACK).expect("render");
        for x in [20, 120, 220] {
            let c = img.sample(x, 20);
            assert!(c.r > 200 && c.g < 80, "square marker at {x},20: {c:?}");
        }
        let between = img.sample(70, 20);
        assert!(between.r < 80, "no mid marker between vertices: {between:?}");
        for x in [20, 120, 240, 280] {
            let c = img.sample(x, 80);
            assert!(c.r > 200 && c.g < 80, "curve endpoint marker at {x},80: {c:?}");
        }
        // The flattened curve's midpoint is a line pixel, not a marker vertex.
        let curve_mid = img.sample(180, 80);
        assert!(curve_mid.r < 120 && curve_mid.g < 120, "curve midpoint {curve_mid:?}");
    }

    #[test]
    fn marker_overflow_clips_at_the_marker_viewport() {
        let svg = r##"<svg width="120" height="80" viewBox="0 0 120 80"><defs>
            <marker id="m" markerWidth="10" markerHeight="10" refX="5" refY="5" markerUnits="userSpaceOnUse" orient="auto">
              <rect x="-5" y="-5" width="30" height="30" fill="#f00"/></marker></defs>
            <line x1="20" y1="40" x2="60" y2="40" stroke="#000" stroke-width="1" marker-end="url(#m)"/>
        </svg>"##;
        let img = render(svg, 120, 80, Color::BLACK).expect("render");
        assert!(img.sample(60, 40).r > 200, "centre paints: {:?}", img.sample(60, 40));
        // Viewport is 55..65 around the vertex; the oversized square is clipped.
        assert_eq!(img.sample(68, 40).a, 0, "right overflow clipped");
        assert_eq!(img.sample(60, 32).a, 0, "top overflow clipped");
    }

    #[test]
    fn marker_ref_is_mapped_through_a_letterboxed_viewbox() {
        let svg = r##"<svg width="160" height="100" viewBox="0 0 160 100"><defs>
            <marker id="m" viewBox="0 0 10 20" markerWidth="20" markerHeight="20"
                    refX="5" refY="10" markerUnits="userSpaceOnUse" orient="auto">
              <circle cx="5" cy="10" r="4" fill="#f00"/></marker></defs>
            <line x1="20" y1="50" x2="100" y2="50" stroke="#000" stroke-width="2" marker-end="url(#m)"/>
        </svg>"##;
        let img = render(svg, 160, 100, Color::BLACK).expect("render");
        assert!(img.sample(100, 50).r > 200, "ref point lands on the vertex: {:?}", img.sample(100, 50));
        assert_eq!(img.sample(108, 50).a, 0, "letterboxing must not shift the ref point right");
    }

    #[test]
    fn an_arc_is_one_marker_segment_not_its_flattened_samples() {
        let svg = r##"<svg width="160" height="140" viewBox="0 0 160 140"><defs>
            <marker id="sq" markerWidth="10" markerHeight="10" refX="5" refY="5" markerUnits="userSpaceOnUse">
              <rect width="10" height="10" fill="#f00"/></marker></defs>
            <path d="M20 120 A60 60 0 0 1 140 120" fill="none" stroke="#000" marker-mid="url(#sq)"/>
        </svg>"##;
        let img = render(svg, 160, 140, Color::BLACK).expect("render");
        let red = img.pixels.chunks_exact(4).filter(|p| p[0] > 200 && p[1] < 80).count();
        assert_eq!(red, 0, "an arc has no interior marker vertices");
    }

    #[test]
    fn stroke_width_marker_units_scale_the_whole_viewport() {
        let svg = r##"<svg width="160" height="80" viewBox="0 0 160 80"><defs>
            <marker id="m" markerWidth="4" markerHeight="4" refX="2" refY="2" orient="auto">
              <rect width="4" height="4" fill="#f00"/></marker></defs>
            <line x1="20" y1="40" x2="100" y2="40" stroke="#000" stroke-width="8" marker-end="url(#m)"/>
        </svg>"##;
        let img = render(svg, 160, 80, Color::BLACK).expect("render");
        // 4 marker units x 8px stroke = a 32px viewport around the endpoint.
        assert!(img.sample(112, 40).r > 200, "marker body: {:?}", img.sample(112, 40));
        assert_eq!(img.sample(117, 40).a, 0, "viewport ends at 116");
        assert_eq!(img.sample(100, 22).a, 0, "viewport ends near row 24");
    }

    #[test]
    fn userspace_filter_percentages_are_relative_to_the_viewport() {
        let svg = r##"<svg width="320" height="240" viewBox="0 0 320 240"><defs>
            <filter id="u" filterUnits="userSpaceOnUse" x="10%" y="10%" width="50%" height="50%">
              <feGaussianBlur stdDeviation="2"/></filter></defs>
            <rect x="0" y="0" width="300" height="200" fill="#16a34a" filter="url(#u)"/>
        </svg>"##;
        let img = render(svg, 320, 240, Color::BLACK).expect("render");
        assert!(img.sample(40, 40).g > 120, "inside percentage region: {:?}", img.sample(40, 40));
        assert_eq!(img.sample(20, 40).a, 0, "left of the region");
        assert_eq!(img.sample(200, 40).a, 0, "right of the region");
        assert_eq!(img.sample(40, 10).a, 0, "above the region");
    }

    #[test]
    fn filter_regions_clip_object_and_userspace_units() {
        let svg = r##"<svg width="320" height="240" viewBox="0 0 320 240"><defs>
            <filter id="middle" x="25%" y="25%" width="50%" height="50%"><feGaussianBlur stdDeviation="4"/></filter>
            <filter id="user" filterUnits="userSpaceOnUse" x="20" y="100" width="60" height="40"><feGaussianBlur stdDeviation="4"/></filter>
          </defs>
          <rect x="20" y="20" width="120" height="60" fill="#2563eb" filter="url(#middle)"/>
          <rect x="20" y="100" width="120" height="60" fill="#dc2626" filter="url(#user)"/>
        </svg>"##;
        let img = render(svg, 320, 240, Color::BLACK).expect("render");
        assert!(img.sample(80, 50).b > 180, "object region centre: {:?}", img.sample(80, 50));
        for (x, y) in [(40, 50), (112, 50), (80, 30), (80, 70)] {
            assert_eq!(img.sample(x, y).a, 0, "outside object region at {x},{y}");
        }
        assert!(img.sample(50, 120).r > 150, "user region centre: {:?}", img.sample(50, 120));
        for (x, y) in [(15, 120), (85, 120), (50, 95), (50, 145)] {
            assert_eq!(img.sample(x, y).a, 0, "outside user region at {x},{y}");
        }
    }

    #[test]
    fn object_bbox_primitive_units_keep_the_blurred_centre_solid() {
        let svg = r##"<svg width="320" height="240" viewBox="0 0 320 240"><defs>
            <filter id="p" x="-50%" y="-50%" width="200%" height="200%" primitiveUnits="objectBoundingBox">
              <feGaussianBlur stdDeviation="0.15"/></filter></defs>
            <rect x="180" y="100" width="120" height="60" fill="#7e22ce" filter="url(#p)"/>
        </svg>"##;
        let img = render(svg, 320, 240, Color::BLACK).expect("render");
        let centre = img.sample(240, 130);
        assert!(centre.a > 235, "blurred centre should stay solid: {centre:?}");
        assert!(centre.b > 180 && centre.r < 180, "purple centre: {centre:?}");
        assert!(img.sample(150, 130).a < 100, "horizontal falloff: {:?}", img.sample(150, 130));
    }

    #[test]
    fn strokes_lines() {
        let svg = r##"<svg viewBox="0 0 10 10"><line x1="1" y1="5" x2="9" y2="5" stroke="#000" stroke-width="2"/></svg>"##;
        let img = render(svg, 20, 20, Color::BLACK).expect("render");
        assert!(img.sample(10, 10).a > 200, "stroke pixel {:?}", img.sample(10, 10));
    }

    // ------------------------------------------------------------------
    // Text geometry
    // ------------------------------------------------------------------

    fn text_boxes(svg: &str, w: f32, h: f32) -> Vec<SvgBox> {
        let fonts = crate::fonts::FontSystem::new();
        element_boxes_with(svg, w, h, Some(&fonts), &[])
    }

    /// A run's box starts at its anchor, is as wide as its advance and as tall
    /// as ascent+descent, with the top above the baseline — Chromium's model.
    #[test]
    fn measures_a_text_run_from_real_metrics() {
        let svg = r##"<svg viewBox="0 0 100 100" font-family="DejaVu Sans">
            <text x="10" y="50" font-size="20">Hello</text>
        </svg>"##;
        let boxes = text_boxes(svg, 100.0, 100.0);
        assert_eq!(boxes.len(), 2, "svg and text only: {boxes:?}");
        let t = boxes[1];
        assert!((t.x - 10.0).abs() < 0.5, "starts at the anchor: {t:?}");
        assert!(t.w > 35.0 && t.w < 70.0, "advance of Hello at 20px: {t:?}");
        assert!(t.h > 15.0 && t.h < 30.0, "ascent+descent at 20px: {t:?}");
        assert!(t.y < 50.0 - 10.0 && t.y > 50.0 - 25.0, "top above the baseline: {t:?}");
        assert!((t.y + t.h - 50.0).abs() < 12.0, "bottom near the baseline: {t:?}");
    }

    /// `textLength` stretches the run's advance without growing the glyphs.
    #[test]
    fn text_length_stretches_the_advance() {
        let svg = r##"<svg viewBox="0 0 300 100" font-family="DejaVu Sans">
            <text x="0" y="50" font-size="20" textLength="200">AB</text>
        </svg>"##;
        let boxes = text_boxes(svg, 300.0, 100.0);
        let t = boxes[1];
        assert!((t.w - 200.0).abs() < 1.0, "textLength decides the width: {t:?}");
    }

    /// A `<tspan>` gets its own box, offset by the advance of the run before
    /// it, and the `<text>` covers both.
    #[test]
    fn tspan_boxes_follow_the_pen() {
        let svg = r##"<svg viewBox="0 0 200 100" font-family="DejaVu Sans">
            <text x="0" y="50" font-size="20">A<tspan>BC</tspan></text>
        </svg>"##;
        let boxes = text_boxes(svg, 200.0, 100.0);
        let (text, span) = (boxes[1], boxes[2]);
        assert!(span.x > text.x, "the span starts after the A: {span:?}");
        assert!(span.w > 20.0, "BC at 20px: {span:?}");
        assert!(text.w > span.w, "the text covers both runs: {text:?} {span:?}");
        assert!((text.y - span.y).abs() < 0.01, "same baseline: {text:?} {span:?}");
    }

    /// The arc form a ring of text uses must flatten to the whole circle, or
    /// text put on it is spread over a fraction of the ring.
    #[test]
    fn circle_path_flattens_to_its_circumference() {
        let p = PathGeom::from_d("M337.5,337.5 m-320,0 a320,320 0 1,1 640,0 a320,320 0 1,1 -640,0")
            .expect("path");
        let ring = std::f32::consts::TAU * 320.0;
        assert!((p.len - ring).abs() < ring * 0.02, "circumference {} vs {ring}", p.len);
        let (start, _) = p.at(0.0);
        assert!((start.0 - 17.5).abs() < 1.0, "start {start:?}");
        assert!((start.1 - 337.5).abs() < 1.0, "start {start:?}");
    }

    /// Text on a path sits on the path and turns with it: a vertical path makes
    /// the run tall, not wide.
    #[test]
    fn text_path_runs_along_the_path() {
        let svg = r##"<svg viewBox="0 0 200 200" font-family="DejaVu Sans" font-size="20">
            <defs>
                <path id="h" d="M20 50 H180"/>
                <path id="v" d="M100 100 V190"/>
            </defs>
            <text><textPath href="#h">AB</textPath></text>
            <text><textPath href="#v">AB</textPath></text>
        </svg>"##;
        let boxes = text_boxes(svg, 200.0, 200.0);
        // svg, defs, path, path, text, textPath, text, textPath
        assert_eq!(boxes.len(), 8, "{boxes:?}");
        let flat = boxes[5];
        let turned = boxes[7];
        assert!((flat.x - 20.0).abs() < 0.5, "starts at the path start: {flat:?}");
        assert!(flat.w > flat.h, "a horizontal path lays the run flat: {flat:?}");
        assert!(turned.h > turned.w, "a vertical path turns the run: {turned:?}");
        assert!((turned.x - 100.0).abs() < 20.0, "on the path's x: {turned:?}");
        assert!((turned.y - 100.0).abs() < 0.5, "starts at the path start: {turned:?}");
    }

    #[test]
    fn nested_svg_viewports_map_viewbox_and_clip_overflow() {
        let svg = r##"<svg width="100" height="60" viewBox="0 0 100 60"><svg x="25%" y="25%" width="50%" height="50%" viewBox="0 0 10 10"><rect x="-5" y="-5" width="30" height="30" fill="#dd0000"/></svg></svg>"##;
        let img = render(svg, 100, 60, Color::WHITE).expect("render");
        let inside = img.sample(50, 30);
        assert!(inside.a > 240 && inside.r > 180 && inside.g < 40, "nested viewport content {inside:?}");
        assert_eq!(img.sample(20, 30).a, 0, "left of nested viewport is clipped");
        assert_eq!(img.sample(80, 30).a, 0, "right of nested viewport is clipped");
        let boxes = element_boxes(svg, 100.0, 60.0);
        assert_eq!(boxes.len(), 3, "root, nested svg and rect: {boxes:?}");
        let b = boxes[1];
        assert!((b.x - 20.0).abs() < 0.6 && (b.y - 0.0).abs() < 0.6, "unclipped nested box {b:?}");
        assert!((b.w - 90.0).abs() < 0.6 && (b.h - 90.0).abs() < 0.6, "unclipped nested box {b:?}");
    }

    #[test]
    fn nested_svg_overflow_visible_and_percentage_viewport() {
        let visible = r##"<svg width="100" height="60" viewBox="0 0 100 60"><svg x="40" y="20" width="20" height="20" style="overflow:visible" viewBox="0 0 10 10"><rect x="0" y="0" width="20" height="20" fill="#00aa00"/></svg></svg>"##;
        let img = render(visible, 100, 60, Color::WHITE).expect("render");
        let out = img.sample(75, 25);
        assert!(out.a > 240 && out.g > 120 && out.r < 30, "overflow visible paints outside {out:?}");
        let boxes = element_boxes(visible, 100.0, 60.0);
        assert_eq!(boxes.len(), 3, "root, nested svg and rect: {boxes:?}");
        let inner = boxes[1];
        assert_eq!((inner.x, inner.y, inner.w, inner.h), (40.0, 20.0, 40.0, 40.0));

        let pct = r##"<svg width="100" height="60"><svg x="10" y="5" width="50" height="25%"><rect width="100%" height="100%" fill="#0000aa"/></svg></svg>"##;
        let img = render(pct, 100, 60, Color::WHITE).expect("render");
        let inside = img.sample(20, 10);
        assert!(inside.a > 240 && inside.b > 120 && inside.r < 30, "percentage nested viewport {inside:?}");
        assert_eq!(img.sample(80, 10).a, 0, "outside percentage nested viewport");
        let boxes = element_boxes(pct, 100.0, 60.0);
        let inner = boxes[1];
        assert_eq!((inner.x, inner.y, inner.w, inner.h), (10.0, 5.0, 50.0, 15.0));
        let rect = boxes[2];
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (10.0, 5.0, 50.0, 15.0));
    }

    #[test]
    fn svg_percentage_stroke_width_and_css_lengths() {
        let svg = r##"<svg width="100" height="60"><line x1="0" y1="30" x2="100" y2="30" stroke="#aa00aa" stroke-width="10%"/></svg>"##;
        let img = render(svg, 100, 60, Color::WHITE).expect("render");
        let thickness = (0..60).filter(|&y| img.sample(50, y).a > 128).count();
        assert!((7..=9).contains(&thickness), "10% stroke thickness {thickness}");
        let em = r##"<svg width="100" height="60" font-size="10"><rect x="1em" y="1em" width="2em" height="2em" fill="#008800"/></svg>"##;
        let img = render(em, 100, 60, Color::WHITE).expect("render");
        assert!(img.sample(15, 15).a > 240, "em coordinates paint");
        assert_eq!(img.sample(5, 5).a, 0, "em offset respected");
        let boxes = element_boxes(em, 100.0, 60.0);
        let rect = boxes[1];
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (10.0, 10.0, 20.0, 20.0));
    }

    #[test]
    fn invalid_unit_points_and_paths_are_rejected_like_chromium() {
        let polygon = r##"<svg width="100" height="60"><polygon points="10%,10% 90%,10% 50%,90%" fill="#aa00aa"/></svg>"##;
        assert_eq!(render(polygon, 100, 60, Color::WHITE).expect("render").sample(50, 30).a, 0);
        let polyline = r##"<svg width="100" height="60"><polyline points="0,0 10em,0 10em,30" fill="none" stroke="#aa00aa" stroke-width="4"/></svg>"##;
        assert_eq!(render(polyline, 100, 60, Color::WHITE).expect("render").sample(50, 5).a, 0);
        let path = r##"<svg width="100" height="60"><path d="M 0 0 L 40 0 L 40 40 L 10% 10% Z" fill="#aa6600"/></svg>"##;
        assert_eq!(render(path, 100, 60, Color::WHITE).expect("render").sample(20, 10).a, 0);
        let valid = r##"<svg width="100" height="60"><polygon points="10,10 90,10 50,50" fill="#aa00aa"/></svg>"##;
        let img = render(valid, 100, 60, Color::WHITE).expect("render");
        let p = img.sample(50, 25);
        assert!(p.a > 240 && p.r > 120 && p.b > 120, "valid polygon still paints {p:?}");
    }

    #[test]
    fn intrinsic_layout_separates_dimensions_from_ratio() {
        let viewbox_only = r##"<svg viewBox="0 0 40 20"><rect width="40" height="20"/></svg>"##;
        assert_eq!(intrinsic_layout(viewbox_only), (None, Some(2.0)));
        assert_eq!(intrinsic_size(viewbox_only), Some((40.0, 20.0)));
        let sized = r##"<svg width="32" height="16" viewBox="0 0 1 1"></svg>"##;
        assert_eq!(intrinsic_layout(sized), (Some((32.0, 16.0)), Some(2.0)));
        let none = r##"<svg><rect width="10" height="10"/></svg>"##;
        assert_eq!(intrinsic_layout(none), (None, None));
        let percent = r##"<svg width="100%" height="100%" viewBox="0 0 24 24"></svg>"##;
        assert_eq!(intrinsic_layout(percent), (None, Some(1.0)));
        let em = r##"<svg width="2em" height="1em" viewBox="0 0 64 32"></svg>"##;
        assert_eq!(intrinsic_layout(em), (Some((32.0, 16.0)), Some(2.0)));
        let units = r##"<svg width="1in" height="72pt"></svg>"##;
        assert_eq!(intrinsic_layout(units), (Some((96.0, 96.0)), Some(1.0)));
    }

    #[test]
    fn preserve_aspect_ratio_aligns_and_slices() {
        let min = r##"<svg width="100" height="80" viewBox="0 0 20 10" preserveAspectRatio="xMinYMin meet"><rect width="20" height="10" fill="#dd0000"/></svg>"##;
        let img = render(min, 100, 80, Color::WHITE).expect("render");
        assert!(img.sample(50, 10).r > 180, "xMinYMin paints the top band");
        assert_eq!(img.sample(50, 70).a, 0, "xMinYMin leaves the bottom empty");
        let max = r##"<svg width="100" height="80" viewBox="0 0 20 10" preserveAspectRatio="xMaxYMax meet"><rect width="20" height="10" fill="#dd0000"/></svg>"##;
        let img = render(max, 100, 80, Color::WHITE).expect("render");
        assert_eq!(img.sample(50, 10).a, 0, "xMaxYMax leaves the top empty");
        assert!(img.sample(50, 70).r > 180, "xMaxYMax paints the bottom band");
        let slice = r##"<svg width="100" height="80" viewBox="0 0 20 10" preserveAspectRatio="xMidYMid slice"><rect width="10" height="10" fill="#0000dd"/></svg>"##;
        let img = render(slice, 100, 80, Color::WHITE).expect("render");
        assert!(img.sample(10, 40).b > 180, "slice fills the height and crops the sides");
        assert_eq!(img.sample(70, 40).a, 0, "slice crops the right half");
        let boxes = element_boxes(slice, 100.0, 80.0);
        let rect = boxes[1];
        assert_eq!((rect.x, rect.y, rect.w, rect.h), (-30.0, 0.0, 80.0, 80.0));
    }

    #[test]
    fn stroke_dasharray_and_offset_draw_dashes() {
        let plain = r##"<svg width="100" height="20"><line x1="0" y1="10" x2="100" y2="10" stroke="#000" stroke-width="4" stroke-dasharray="10 10"/></svg>"##;
        let img = render(plain, 100, 20, Color::WHITE).expect("render");
        assert!(img.sample(5, 10).a > 200, "first dash paints");
        assert_eq!(img.sample(15, 10).a, 0, "gap stays empty");
        assert!(img.sample(25, 10).a > 200, "second dash paints");
        let offset = r##"<svg width="100" height="20"><line x1="0" y1="10" x2="100" y2="10" stroke="#000" stroke-width="4" stroke-dasharray="10 10" stroke-dashoffset="5"/></svg>"##;
        let img = render(offset, 100, 20, Color::WHITE).expect("render");
        assert!(img.sample(2, 10).a > 200, "offset keeps the first half dash");
        assert_eq!(img.sample(8, 10).a, 0, "offset opens a gap early");
        assert!(img.sample(18, 10).a > 200, "offset shifts the next dash");
        let odd = r##"<svg width="100" height="20"><line x1="0" y1="10" x2="100" y2="10" stroke="#000" stroke-width="4" stroke-dasharray="5"/></svg>"##;
        let img = render(odd, 100, 20, Color::WHITE).expect("render");
        assert!(img.sample(2, 10).a > 200, "odd pattern repeats");
        assert_eq!(img.sample(7, 10).a, 0, "odd pattern repeats its gap");
        assert!(img.sample(12, 10).a > 200, "odd pattern repeats its dash");
        let pct = r##"<svg width="100" height="40"><line x1="0" y1="20" x2="100" y2="20" stroke="#000" stroke-width="4" stroke-dasharray="10% 10%"/></svg>"##;
        let img = render(pct, 100, 40, Color::WHITE).expect("render");
        assert!(img.sample(3, 20).a > 200, "percentage dash paints");
        assert_eq!(img.sample(12, 20).a, 0, "percentage gap stays empty");
        assert!(img.sample(19, 20).a > 200, "percentage pattern repeats");
    }

    #[test]
    fn percentage_opacities_and_units_resolve() {
        let opacity = r##"<svg width="100" height="40"><rect width="100" height="40" fill="#000" opacity="50%"/></svg>"##;
        let img = render(opacity, 100, 40, Color::WHITE).expect("render");
        let a = img.sample(50, 20).a;
        assert!((110..=145).contains(&a), "50% opacity alpha {a}");
        let fill = r##"<svg width="100" height="40"><rect width="100" height="40" fill="#000" fill-opacity="25%" stroke="#000" stroke-width="4" stroke-opacity="50%"/></svg>"##;
        let img = render(fill, 100, 40, Color::WHITE).expect("render");
        let interior = img.sample(50, 20).a;
        assert!((50..=80).contains(&interior), "25% fill alpha {interior}");
        let edge = img.sample(1, 20).a;
        assert!((140..=180).contains(&edge), "50% stroke over 25% fill alpha {edge}");
        let doc = XmlDoc::parse(
            r##"<svg><g font-size="20" letter-spacing="0.5em" opacity="50%" stroke-dasharray="10% 10%" stroke-dashoffset="5px"><text font-size="150%"/></g></svg>"##,
        )
        .expect("xml");
        let g = doc.nodes[doc.root].children[0];
        let text = doc.nodes[g].children[0];
        let mut style = Style::initial();
        style.apply(&doc, g, Color::BLACK);
        assert_eq!(style.font_size, 20.0);
        assert_eq!(style.letter_spacing, 10.0);
        assert_eq!(style.opacity, 0.5);
        let (pattern, offset) = style.resolved_dash((100.0, 40.0), 16.0);
        let diag = (100.0f32 * 100.0 + 40.0 * 40.0).sqrt() / 2.0f32.sqrt();
        let pattern = pattern.expect("dash pattern");
        assert_eq!(pattern.len(), 2);
        assert!((pattern[0] - diag * 0.1).abs() < 0.01);
        assert!((offset - 5.0).abs() < 0.01);
        let mut child = style.clone();
        child.apply(&doc, text, Color::BLACK);
        assert_eq!(child.font_size, 30.0, "150% of the parent font size");
        let text_doc = XmlDoc::parse(
            r##"<svg width="200" height="100"><text x="50%" y="25%" dx="1em" dy="10%" textLength="2em" font-size="10"/></svg>"##,
        )
        .expect("xml");
        let t = text_doc.nodes[text_doc.root].children[0];
        let mut ts = Style::initial();
        ts.apply(&text_doc, t, Color::BLACK);
        assert_eq!(text_length_attr(&text_doc, t, "x", (200.0, 100.0), ts.font_size), Some(100.0));
        assert_eq!(text_length_attr(&text_doc, t, "y", (200.0, 100.0), ts.font_size), Some(25.0));
        assert_eq!(text_length_attr(&text_doc, t, "dx", (200.0, 100.0), ts.font_size), Some(10.0));
        assert_eq!(text_length_attr(&text_doc, t, "dy", (200.0, 100.0), ts.font_size), Some(10.0));
        assert_eq!(text_length_attr(&text_doc, t, "textlength", (200.0, 100.0), ts.font_size), Some(20.0));
    }

    #[test]
    fn style_overrides_fold_into_renderer_and_measurer() {
        let markup = r##"<svg width="100" height="40"><g><rect x="0" y="10" width="20" height="20" fill="#dd0000"/><rect x="25" y="10" width="20" height="20" fill="#dd0000"/></g></svg>"##;
        let overrides = vec![
            SvgStyleOverride::default(),
            SvgStyleOverride {
                attrs: vec![("fill".into(), "#008800".into())],
            },
            SvgStyleOverride {
                attrs: vec![
                    ("x".into(), "60px".into()),
                    ("fill".into(), "#0000dd".into()),
                ],
            },
            SvgStyleOverride::default(),
        ];
        let img = render_with_fonts_styles(markup, 100, 40, Color::WHITE, None, &overrides)
            .expect("render");
        let old_pos = img.sample(10, 20);
        assert_eq!(old_pos.a, 0, "override moved the rect: {old_pos:?}");
        let moved = img.sample(70, 20);
        assert!(moved.a > 200 && moved.b > 150 && moved.r < 80, "override fill and x: {moved:?}");
        let untouched = img.sample(35, 20);
        assert!(untouched.a > 200 && untouched.r > 180 && untouched.b < 80, "markup fill remains: {untouched:?}");
        let boxes = element_boxes_with_styles(markup, 100.0, 40.0, None, &[], &overrides);
        assert_eq!(boxes.len(), 4, "svg, g and two rects: {boxes:?}");
        assert!((boxes[2].x - 60.0).abs() < 0.5 && (boxes[2].w - 20.0).abs() < 0.5, "measured x override: {:?}", boxes[2]);
        assert!((boxes[3].x - 25.0).abs() < 0.5 && (boxes[3].w - 20.0).abs() < 0.5, "untouched rect box: {:?}", boxes[3]);

        let percent = r##"<svg><rect width="50%" height="100%" fill="#00aa00"/><rect x="50%" width="50%" height="100%" fill="#0000dd"/></svg>"##;
        let root_size = vec![
            SvgStyleOverride {
                attrs: vec![("width".into(), "40px".into()), ("height".into(), "40px".into())],
            },
            SvgStyleOverride::default(),
            SvgStyleOverride::default(),
        ];
        let img = render_with_fonts_styles(percent, 100, 40, Color::WHITE, None, &root_size)
            .expect("render");
        let margin = img.sample(10, 20);
        assert_eq!(margin.a, 0, "root size narrows viewport: {margin:?}");
        let left = img.sample(40, 20);
        assert!(left.a > 200 && left.g > 100 && left.b < 80, "percentage rect in override viewport: {left:?}");
        let right = img.sample(60, 20);
        assert!(right.a > 200 && right.b > 150 && right.r < 80, "second percentage rect: {right:?}");
    }

    #[test]
    fn square_caps_extend_open_subpaths_not_closed_shapes() {
        let square = r##"<svg width="100" height="40"><line x1="30" y1="20" x2="70" y2="20" stroke="#000" stroke-width="10" stroke-linecap="square"/></svg>"##;
        let img = render(square, 100, 40, Color::WHITE).expect("render");
        assert!(img.sample(26, 20).a > 200, "square cap extends past the start: {:?}", img.sample(26, 20));
        assert!(img.sample(74, 20).a > 200, "square cap extends past the end: {:?}", img.sample(74, 20));
        assert_eq!(img.sample(23, 20).a, 0, "square cap stops at half the stroke width");
        let butt = r##"<svg width="100" height="40"><line x1="30" y1="20" x2="70" y2="20" stroke="#000" stroke-width="10" stroke-linecap="butt"/></svg>"##;
        let img = render(butt, 100, 40, Color::WHITE).expect("render");
        assert_eq!(img.sample(26, 20).a, 0, "butt cap does not extend");
        assert!(img.sample(34, 20).a > 200, "butt line still paints");
        let dashed = r##"<svg width="100" height="40"><line x1="30" y1="20" x2="70" y2="20" stroke="#000" stroke-width="10" stroke-linecap="square" stroke-dasharray="10 10"/></svg>"##;
        let img = render(dashed, 100, 40, Color::WHITE).expect("render");
        assert!(img.sample(28, 20).a > 200, "dash start cap extends left: {:?}", img.sample(28, 20));
        assert_eq!(img.sample(24, 20).a, 0, "dash piece starts half a width out");
        let closed = r##"<svg width="100" height="40"><rect x="30" y="10" width="40" height="20" fill="none" stroke="#000" stroke-width="10" stroke-linecap="square"/></svg>"##;
        let img = render(closed, 100, 40, Color::WHITE).expect("render");
        assert_eq!(img.sample(23, 10).a, 0, "closed shape has no square cap past its outer edge");
        assert!(img.sample(30, 10).a > 200, "closed shape stroke paints");
    }

    #[test]
    fn visibility_hidden_keeps_svg_boxes_but_display_none_does_not() {
        let markup = r##"<svg width="100" height="40"><rect x="10" y="5" width="20" height="10" visibility="hidden" fill="#00aa00"/><rect x="50" y="5" width="20" height="10" display="none" fill="#00aa00"/></svg>"##;
        let boxes = element_boxes_with(markup, 100.0, 40.0, None, &[]);
        assert_eq!(boxes.len(), 3, "svg and two rects: {boxes:?}");
        assert_eq!((boxes[1].x, boxes[1].y, boxes[1].w, boxes[1].h), (10.0, 5.0, 20.0, 10.0), "visibility hidden keeps geometry: {:?}", boxes[1]);
        assert_eq!((boxes[2].x, boxes[2].y, boxes[2].w, boxes[2].h), (0.0, 0.0, 0.0, 0.0), "display none has no box: {:?}", boxes[2]);
        let img = render(markup, 100, 40, Color::WHITE).expect("render");
        assert_eq!(img.sample(15, 8).a, 0, "visibility hidden does not paint");
        assert_eq!(img.sample(55, 8).a, 0, "display none does not paint");
    }
}
