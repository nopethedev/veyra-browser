//! A compact SVG rasteriser: shapes, paths, transforms, groups and `<use>`.
//!
//! Veyra renders SVG the way Chromium does for icons and logos: the document's
//! `viewBox` is mapped into the element's box, geometry is flattened to
//! polygons and filled with antialiased scanline coverage. Text, filters and
//! masking are not part of the drawing model yet; those elements are skipped so
//! the rest of the artwork still renders.

use std::collections::HashMap;

use std::rc::Rc;

use veyra_common::Color;
use veyra_css::values::parse_color_value;
use veyra_layout::{FontSpec, TextMeasure};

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

    fn number(&self, node: usize, name: &str) -> Option<f32> {
        self.attr(node, name).and_then(parse_number)
    }
}

/// Collapses the ASCII whitespace SVG strips by default (`xml:space`
/// `default`): runs become one space and the ends are trimmed. U+00A0 is not
/// whitespace here — `&nbsp;` is a glyph with an advance and must stay.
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

    /// Scale that maps a viewBox into a viewport, honouring `meet` centring.
    fn view_box(vb: (f32, f32, f32, f32), vw: f32, vh: f32, stretch: bool) -> Affine {
        let (x, y, w, h) = vb;
        if w <= 0.0 || h <= 0.0 {
            return Affine::identity();
        }
        let (sx, sy) = (vw / w, vh / h);
        let (sx, sy) = if stretch { (sx, sy) } else { let s = sx.min(sy); (s, s) };
        let tx = -x * sx + (vw - w * sx) / 2.0;
        let ty = -y * sy + (vh - h * sy) / 2.0;
        Affine([sx, 0.0, 0.0, sy, tx, ty])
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
                    None => break,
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
                let large = num!() != 0.0;
                let sweep = num!() != 0.0;
                let x = num!();
                let y = num!();
                let (x, y) = if rel { (cur.0 + x, cur.1 + y) } else { (x, y) };
                let from = cur;
                let mut pts = Vec::new();
                flatten_arc(from, (x, y), rx, ry, rot, large, sweep, &mut pts);
                for p in pts {
                    out.push(Cmd::Line(p.0, p.1));
                }
                cur = (x, y);
                prev_ctrl = None;
            }
            b'Z' => {
                out.push(Cmd::Close);
                cur = start;
                prev_ctrl = None;
            }
            _ => break,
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
    out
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
    fill_opacity: f32,
    stroke: Option<Color>,
    stroke_opacity: f32,
    stroke_width: f32,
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
}

/// Where a text run sits relative to the anchor point, `text-anchor`.
#[derive(Clone, Copy, PartialEq)]
enum Anchor {
    Start,
    Middle,
    End,
}

impl Style {
    fn initial() -> Style {
        Style {
            fill: Some(Color::BLACK),
            fill_opacity: 1.0,
            stroke: None,
            stroke_opacity: 1.0,
            stroke_width: 1.0,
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
        }
    }

    /// Replaces the font properties with a computed style the engine resolved,
    /// which is how `font-size: 24px` from a stylesheet reaches an SVG run.
    fn apply_font(&mut self, f: &SvgFont) {
        if f.size > 0.0 {
            self.font_size = f.size;
        }
        if !f.family.is_empty() {
            self.font_family = f.family.clone();
        }
        if f.weight > 0 {
            self.font_weight = f.weight;
        }
        self.font_italic = f.italic;
        self.letter_spacing = f.letter_spacing;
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

    /// Applies the presentation attributes and inline `style` of one element.
    fn apply(&mut self, doc: &XmlDoc, node: usize, current: Color) {
        let mut set = |name: &str, value: &str| match name {
            "fill" => {
                self.fill = if value.trim() == "none" {
                    None
                } else {
                    parse_color_value(value, current)
                }
            }
            "stroke" => {
                self.stroke = if value.trim() == "none" {
                    None
                } else {
                    parse_color_value(value, current)
                }
            }
            "stroke-width" => {
                if let Some(v) = parse_number(value) {
                    self.stroke_width = v;
                }
            }
            "fill-opacity" => {
                if let Some(v) = parse_number(value) {
                    self.fill_opacity = v.clamp(0.0, 1.0);
                }
            }
            "stroke-opacity" => {
                if let Some(v) = parse_number(value) {
                    self.stroke_opacity = v.clamp(0.0, 1.0);
                }
            }
            "opacity" => {
                if let Some(v) = parse_number(value) {
                    self.opacity = v.clamp(0.0, 1.0);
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
                if let Some(v) = keyword_font_size(value.trim()).or_else(|| parse_number(value)) {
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
                if let Some(v) = parse_number(value) {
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
            _ => {}
        };
        for name in [
            "fill",
            "fill-opacity",
            "stroke",
            "stroke-width",
            "stroke-opacity",
            "opacity",
            "fill-rule",
            "stroke-linecap",
            "font-size",
            "font-family",
            "font-weight",
            "font-style",
            "letter-spacing",
            "text-anchor",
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
                let c = self.cov[py * self.width + px];
                if c > 0.002 {
                    self.blend_pixel(px, py, color, c.min(1.0) * alpha);
                }
            }
        }
    }

    fn stroke_polys(&mut self, polys: &[Vec<(f32, f32)>], width: f32, cap: LineCap, color: Color, alpha: f32) {
        let hw = (width / 2.0).max(0.35);
        for poly in polys {
            for i in 0..poly.len().saturating_sub(1) {
                let a = poly[i];
                let b = poly[i + 1];
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy);
                if len < 1e-5 {
                    continue;
                }
                let (nx, ny) = (-dy / len * hw, dx / len * hw);
                let quad = vec![
                    (a.0 + nx, a.1 + ny),
                    (b.0 + nx, b.1 + ny),
                    (b.0 - nx, b.1 - ny),
                    (a.0 - nx, a.1 - ny),
                ];
                self.fill_polys(&[quad], color, false, alpha);
                if matches!(cap, LineCap::Round) {
                    self.fill_polys(&[circle_poly(b.0, b.1, hw)], color, false, alpha);
                }
            }
            if matches!(cap, LineCap::Round) {
                for p in poly {
                    self.fill_polys(&[circle_poly(p.0, p.1, hw)], color, false, alpha);
                }
            }
        }
    }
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

fn view_box_of(doc: &XmlDoc, node: usize) -> Option<(f32, f32, f32, f32)> {
    let n = number_list(doc.attr(node, "viewbox")?);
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

struct Renderer<'a> {
    doc: &'a XmlDoc,
    raster: Raster,
    current: Color,
    depth: u32,
}

impl<'a> Renderer<'a> {
    fn render_nodes(&mut self, node: usize, style: &Style, ctm: Affine) {
        for child in self.doc.nodes[node].children.clone() {
            self.render_node(child, style, ctm);
        }
    }

    fn render_node(&mut self, node: usize, parent: &Style, ctm: Affine) {
        if self.depth > 48 {
            return;
        }
        let tag = self.doc.nodes[node].tag.clone();
        if SKIP.contains(&tag.as_str()) {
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
        let mut ctm = ctm;
        if let Some(t) = self.doc.attr(node, "transform") {
            ctm = ctm.multiply(&parse_transform(t));
        }
        match tag.as_str() {
            "g" | "a" | "svg" | "switch" => {
                if tag == "svg" {
                    let x = self.doc.number(node, "x").unwrap_or(0.0);
                    let y = self.doc.number(node, "y").unwrap_or(0.0);
                    ctm = ctm.multiply(&Affine::translate(x, y));
                }
                self.depth += 1;
                self.render_nodes(node, &style, ctm);
                self.depth -= 1;
            }
            "use" => self.render_use(node, &style, ctm),
            _ => self.render_shape(node, &tag, &style, ctm),
        }
    }

    fn render_use(&mut self, node: usize, style: &Style, ctm: Affine) {
        let href = self
            .doc
            .attr(node, "href")
            .or_else(|| self.doc.attr(node, "xlink:href"))
            .unwrap_or("");
        let Some(id) = href.split('#').nth(1) else { return };
        let Some(&target) = self.doc.ids.get(id) else { return };
        let x = self.doc.number(node, "x").unwrap_or(0.0);
        let y = self.doc.number(node, "y").unwrap_or(0.0);
        let mut ctm = ctm.multiply(&Affine::translate(x, y));
        let mut style = style.clone();
        style.apply(self.doc, node, self.current);
        let w = self.doc.number(node, "width");
        let h = self.doc.number(node, "height");
        if let (Some(vb), Some(w), Some(h)) = (view_box_of(self.doc, target), w, h) {
            if w > 0.0 && h > 0.0 {
                ctm = ctm.multiply(&Affine::view_box(vb, w, h, false));
            }
        } else if let (Some(vb), Some(w)) = (view_box_of(self.doc, target), w) {
            ctm = ctm.multiply(&Affine::view_box(vb, w, w * vb.3 / vb.2, false));
        } else if let (Some(vb), Some(h)) = (view_box_of(self.doc, target), h) {
            ctm = ctm.multiply(&Affine::view_box(vb, h * vb.2 / vb.3, h, false));
        }
        self.depth += 1;
        self.render_node(target, &style, ctm);
        self.depth -= 1;
    }

    fn render_shape(&mut self, node: usize, tag: &str, style: &Style, ctm: Affine) {
        let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
        let num = |name: &str, default: f32| self.doc.number(node, name).unwrap_or(default);
        match tag {
            "path" => {
                if let Some(d) = self.doc.attr(node, "d") {
                    polys = flatten_path(d);
                }
            }
            "rect" => {
                let x = num("x", 0.0);
                let y = num("y", 0.0);
                let w = num("width", 0.0);
                let h = num("height", 0.0);
                if w > 0.0 && h > 0.0 {
                    let rx = self.doc.number(node, "rx").unwrap_or(0.0);
                    let ry = self.doc.number(node, "ry").unwrap_or(rx);
                    polys.push(rect_poly(x, y, w, h, rx, ry));
                }
            }
            "circle" => {
                let r = num("r", 0.0);
                if r > 0.0 {
                    polys.push(ellipse_poly(num("cx", 0.0), num("cy", 0.0), r, r));
                }
            }
            "ellipse" => {
                let rx = num("rx", 0.0);
                let ry = num("ry", 0.0);
                if rx > 0.0 && ry > 0.0 {
                    polys.push(ellipse_poly(num("cx", 0.0), num("cy", 0.0), rx, ry));
                }
            }
            "line" => {
                polys.push(vec![
                    (num("x1", 0.0), num("y1", 0.0)),
                    (num("x2", 0.0), num("y2", 0.0)),
                ]);
            }
            "polyline" | "polygon" => {
                if let Some(pts) = self.doc.attr(node, "points") {
                    let n = number_list(pts);
                    let mut poly = Vec::with_capacity(n.len() / 2);
                    let mut i = 0;
                    while i + 1 < n.len() {
                        poly.push((n[i], n[i + 1]));
                        i += 2;
                    }
                    if tag == "polygon" && poly.len() > 2 {
                        poly.push(poly[0]);
                    }
                    polys.push(poly);
                }
            }
            _ => return,
        }
        if polys.is_empty() {
            return;
        }
        // Map every point into device space once.
        let mut mapped: Vec<Vec<(f32, f32)>> = Vec::with_capacity(polys.len());
        for poly in polys {
            mapped.push(poly.into_iter().map(|(x, y)| ctm.apply(x, y)).collect());
        }
        let alpha = style.opacity;
        if let Some(fill) = style.fill {
            if tag != "line" && tag != "polyline" {
                if (style.fill_opacity - 1.0).abs() > 0.001 {
                    let c = fill;
                    let f = style.fill_opacity;
                    let faded = Color::rgba(c.r, c.g, c.b, (c.a as f32 * f) as u8);
                    self.raster.fill_polys(&mapped, faded, style.even_odd, alpha);
                } else {
                    self.raster.fill_polys(&mapped, fill, style.even_odd, alpha);
                }
            }
        }
        if let Some(stroke) = style.stroke {
            if style.stroke_width > 0.0 {
                let scale = ctm.0[0].abs().max(ctm.0[3].abs()).max(0.01);
                let c = stroke;
                let a = style.stroke_opacity;
                let col = Color::rgba(c.r, c.g, c.b, (c.a as f32 * a) as u8);
                self.raster
                    .stroke_polys(&mapped, style.stroke_width * scale, style.cap, col, alpha);
            }
        }
    }
}

/// Renders SVG markup into an RGBA image of the given pixel size.
pub fn render(markup: &str, width: usize, height: usize, current: Color) -> Option<Image> {
    if width == 0 || height == 0 {
        return None;
    }
    let doc = XmlDoc::parse(markup)?;
    let root = doc.root;
    let vb = view_box_of(&doc, root).or_else(|| {
        let w = doc.number(root, "width")?;
        let h = doc.number(root, "height")?;
        if w > 0.0 && h > 0.0 {
            Some((0.0, 0.0, w, h))
        } else {
            None
        }
    })?;
    let stretch = doc
        .attr(root, "preserveaspectratio")
        .map(|v| v.trim().starts_with("none"))
        .unwrap_or(false);
    let raster = Raster::new(width, height);
    let mut root_style = Style::initial();
    root_style.apply(&doc, root, current);
    let ctm = Affine::view_box(vb, width as f32, height as f32, stretch);
    let mut renderer = Renderer { doc: &doc, raster, current, depth: 0 };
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

/// An attribute as a positive pixel length: a percentage gives no intrinsic
/// size of its own.
fn absolute_length(doc: &XmlDoc, node: usize, name: &str) -> Option<f32> {
    let raw = doc.attr(node, name)?;
    if raw.trim().ends_with('%') {
        return None;
    }
    doc.number(node, name).filter(|v| *v > 0.0)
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
/// reaches measurement when the engine passes it in; `size == 0` means "no
/// computed style here, use the presentation attributes".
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
    /// Depth inside a subtree that renders nothing (a definition container, or
    /// an element hidden with `display`/`visibility`). Its descendants still
    /// take slots, so the pre-order keeps matching the DOM, but their boxes
    /// stay empty the way Chromium reports them.
    hidden: u32,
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
            .unwrap_or(false)
            || self
                .doc
                .attr(node, "visibility")
                .map(|v| matches!(v.trim(), "hidden" | "collapse"))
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
                "g" | "a" | "switch" | "svg" => {
                    if tag == "svg" {
                        let x = self.doc.number(node, "x").unwrap_or(0.0);
                        let y = self.doc.number(node, "y").unwrap_or(0.0);
                        ctm = ctm.multiply(&Affine::translate(x, y));
                    }
                    self.depth += 1;
                    for child in self.doc.nodes[node].children.clone() {
                        bounds = union(bounds, self.measure(child, ctm, record, &style));
                    }
                    self.depth -= 1;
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
                            let x = self.doc.number(node, "x").unwrap_or(0.0);
                            let y = self.doc.number(node, "y").unwrap_or(0.0);
                            let mut t = ctm.multiply(&Affine::translate(x, y));
                            let w = self.doc.number(node, "width");
                            let h = self.doc.number(node, "height");
                            if let (Some(vb), Some(w), Some(h)) =
                                (view_box_of(self.doc, target), w, h)
                            {
                                if w > 0.0 && h > 0.0 {
                                    t = t.multiply(&Affine::view_box(vb, w, h, false));
                                }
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
                _ => bounds = self.shape(node, &tag, ctm),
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
                    Some(v) => parse_number(v).unwrap_or(0.0),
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
        if let Some(x) = self.doc.number(node, "x") {
            pen.x = x;
            if pen.path.is_some() {
                pen.consumed = x;
            }
        }
        if let Some(y) = self.doc.number(node, "y") {
            pen.baseline = y;
        }
        if let Some(dx) = self.doc.number(node, "dx") {
            pen.x += dx;
            pen.consumed += dx;
        }
        if let Some(dy) = self.doc.number(node, "dy") {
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
        if let Some(tl) = self.doc.number(node, "textlength") {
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
                width += fonts.measure(&ch.to_string(), &spec) + style.letter_spacing;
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
            let adv = fonts.measure(&ch.to_string(), &spec) + style.letter_spacing;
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

    fn shape(&self, node: usize, tag: &str, ctm: Affine) -> Option<Bounds> {
        let mut out: Option<Bounds> = None;
        for poly in self.shape_points(node, tag) {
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

    fn shape_points(&self, node: usize, tag: &str) -> Vec<Vec<(f32, f32)>> {
        let mut polys: Vec<Vec<(f32, f32)>> = Vec::new();
        let num = |name: &str, default: f32| self.doc.number(node, name).unwrap_or(default);
        match tag {
            "path" => {
                if let Some(d) = self.doc.attr(node, "d") {
                    polys = flatten_path(d);
                }
            }
            "rect" => {
                let (x, y) = (num("x", 0.0), num("y", 0.0));
                let (w, h) = (num("width", 0.0), num("height", 0.0));
                if w > 0.0 && h > 0.0 {
                    let rx = self.doc.number(node, "rx").unwrap_or(0.0);
                    let ry = self.doc.number(node, "ry").unwrap_or(rx);
                    polys.push(rect_poly(x, y, w, h, rx, ry));
                }
            }
            "circle" => {
                let r = num("r", 0.0);
                if r > 0.0 {
                    polys.push(ellipse_poly(num("cx", 0.0), num("cy", 0.0), r, r));
                }
            }
            "ellipse" => {
                let (rx, ry) = (num("rx", 0.0), num("ry", 0.0));
                if rx > 0.0 && ry > 0.0 {
                    polys.push(ellipse_poly(num("cx", 0.0), num("cy", 0.0), rx, ry));
                }
            }
            "line" => {
                polys.push(vec![
                    (num("x1", 0.0), num("y1", 0.0)),
                    (num("x2", 0.0), num("y2", 0.0)),
                ]);
            }
            "polyline" | "polygon" => {
                if let Some(pts) = self.doc.attr(node, "points") {
                    let n = number_list(pts);
                    let mut poly = Vec::with_capacity(n.len() / 2);
                    let mut i = 0;
                    while i + 1 < n.len() {
                        poly.push((n[i], n[i + 1]));
                        i += 2;
                    }
                    polys.push(poly);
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
    if width <= 0.0 || height <= 0.0 {
        return Vec::new();
    }
    let Some(doc) = XmlDoc::parse(markup) else {
        return Vec::new();
    };
    let root = doc.root;
    let vb = view_box_of(&doc, root).or_else(|| {
        let w = doc.number(root, "width")?;
        let h = doc.number(root, "height")?;
        if w > 0.0 && h > 0.0 {
            Some((0.0, 0.0, w, h))
        } else {
            None
        }
    });
    let Some(vb) = vb else {
        return Vec::new();
    };
    let stretch = doc
        .attr(root, "preserveaspectratio")
        .map(|v| v.trim().starts_with("none"))
        .unwrap_or(false);
    let ctm = Affine::view_box(vb, width, height, stretch);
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
    };
    m.measure(root, ctm, true, &Style::initial());
    if let Some(first) = m.out.first_mut() {
        *first = SvgBox { x: 0.0, y: 0.0, w: width, h: height };
    }
    m.out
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
}
