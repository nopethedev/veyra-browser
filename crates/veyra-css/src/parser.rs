//! CSS stylesheet parsing: rules, declarations, at-rules and media queries.

use std::time::Instant;

use veyra_common::Url;
use veyra_dom::Selector;

use crate::values::{parse_length, strip_quotes, Length, MediaEnv};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    UserAgent,
    User,
    Author,
}

#[derive(Debug, Clone)]
pub struct Declaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    All,
    Screen,
    Print,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MediaCondition {
    MinWidth(f32),
    MaxWidth(f32),
    MinHeight(f32),
    MaxHeight(f32),
    /// Viewport width / height compared with one ratio. `None` when the
    /// feature was written with a ratio this parser could not read.
    AspectRatio(Option<f32>),
    MinAspectRatio(Option<f32>),
    MaxAspectRatio(Option<f32>),
    Landscape,
    Portrait,
    PrefersDark,
    PrefersLight,
    ReducedMotion,
    NoPreferenceReducedMotion,
    Hover,
    AnyHover,
    FinePointer,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct MediaQuery {
    pub negated: bool,
    pub kind: MediaKind,
    pub conditions: Vec<MediaCondition>,
    /// Queries of `@media` blocks nested inside this one. Nested media is an
    /// AND: `@media (width > 1044px) { @media (width <= 1104px) { ... } }`
    /// must only match in the 1045–1104px window. Flattening the two lists into
    /// one OR'd list (what the parser used to do) made MDN's icon buttons render
    /// their narrow-screen labels at 1280px.
    pub nested: Vec<MediaQuery>,
}

impl MediaQuery {
    pub fn matches(&self, env: &MediaEnv) -> bool {
        if !media_matches(&self.nested, env) {
            return false;
        }
        let kind_ok = match self.kind {
            MediaKind::All => true,
            MediaKind::Screen => !env.print,
            MediaKind::Print => env.print,
        };
        let cond_ok = self.conditions.iter().all(|c| match c {
            MediaCondition::MinWidth(v) => env.viewport.w >= *v,
            MediaCondition::MaxWidth(v) => env.viewport.w <= *v,
            MediaCondition::MinHeight(v) => env.viewport.h >= *v,
            MediaCondition::MaxHeight(v) => env.viewport.h <= *v,
            MediaCondition::AspectRatio(r) => match (r, viewport_ratio(env)) {
                (Some(want), Some(actual)) => (actual - want).abs() < 0.001,
                _ => false,
            },
            MediaCondition::MinAspectRatio(r) => match (r, viewport_ratio(env)) {
                (Some(want), Some(actual)) => actual >= want - 0.0005,
                _ => false,
            },
            MediaCondition::MaxAspectRatio(r) => match (r, viewport_ratio(env)) {
                (Some(want), Some(actual)) => actual <= want + 0.0005,
                _ => false,
            },
            MediaCondition::Landscape => env.viewport.w > env.viewport.h,
            MediaCondition::Portrait => env.viewport.h >= env.viewport.w,
            MediaCondition::PrefersDark => env.prefers_dark,
            MediaCondition::PrefersLight => !env.prefers_dark,
            MediaCondition::ReducedMotion => env.reduced_motion,
            MediaCondition::NoPreferenceReducedMotion => !env.reduced_motion,
            MediaCondition::Hover | MediaCondition::AnyHover | MediaCondition::FinePointer => true,
            MediaCondition::Unknown => false,
        });
        let result = kind_ok && cond_ok;
        if self.negated {
            !result
        } else {
            result
        }
    }
}

pub fn media_matches(queries: &[MediaQuery], env: &MediaEnv) -> bool {
    queries.is_empty() || queries.iter().any(|q| q.matches(env))
}

/// The viewport's width/height ratio, `None` for a zero-height viewport.
fn viewport_ratio(env: &MediaEnv) -> Option<f32> {
    if env.viewport.h > 0.0 {
        Some(env.viewport.w / env.viewport.h)
    } else {
        None
    }
}

/// `16/9` or a plain number, as media queries write aspect ratios.
fn media_ratio(value: &str) -> Option<f32> {
    let v = value.trim();
    match v.split_once('/') {
        Some((w, h)) => {
            let w: f32 = w.trim().parse().ok()?;
            let h: f32 = h.trim().parse().ok()?;
            if h == 0.0 {
                None
            } else {
                Some(w / h)
            }
        }
        None => v.parse::<f32>().ok(),
    }
}

#[derive(Debug, Clone)]
pub struct StyleRule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
    pub order: u32,
    pub media: Vec<MediaQuery>,
    pub selector_text: String,
    /// Index into `Stylesheet::layers` for a rule inside `@layer`, `None` for
    /// an unlayered rule. Unlayered rules beat every layer, so the cascade has
    /// to know this at match time rather than relying on source order.
    pub layer: Option<usize>,
    /// `@container` guard for this rule. Container sizes only exist after
    /// layout, so matching happens at cascade time, not parse time.
    pub container: Option<ContainerQuery>,
}

/// The prelude of `@container name (min-width: 30rem)`.
#[derive(Debug, Clone)]
pub struct ContainerQuery {
    /// Container name to match, `None` for the nearest query container.
    pub name: Option<String>,
    pub conditions: Vec<MediaCondition>,
}

#[derive(Debug, Clone)]
pub struct ImportRule {
    pub url: String,
    pub media: Vec<MediaQuery>,
}

/// One `@font-face` rule. The engine fetches `urls` in order and registers the
/// first one it can decode under `family`.
#[derive(Debug, Clone)]
pub struct KeyframeStep {
    /// Keyframe selectors: `from` is 0.0, `to` is 1.0, percentages are n/100.
    pub offsets: Vec<f32>,
    pub declarations: Vec<Declaration>,
    /// Keyframe-level composite operation (`None` uses the effect default).
    pub composite: Option<crate::style::CompositeOperation>,
}

#[derive(Debug, Clone)]
pub struct KeyframesRule {
    pub name: String,
    pub steps: Vec<KeyframeStep>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FontFaceRule {
    pub family: String,
    pub urls: Vec<String>,
    pub weight: Option<u16>,
    /// `font-weight: 100 900` on a variable face: the range it serves.
    /// `None` when the rule names a single weight (see `weight`).
    pub weight_range: Option<(u16, u16)>,
    pub italic: bool,
    /// `unicode-range` as inclusive code point ranges; empty means all.
    pub unicode_range: Vec<(u32, u32)>,
    /// `size-adjust` as a factor (95% -> 0.95).
    pub size_adjust: Option<f32>,
}

/// One `@position-try --name { ... }` rule.
#[derive(Debug, Clone)]
pub struct PositionTryRule {
    pub name: String,
    pub declarations: Vec<Declaration>,
}

/// The `src` of an `@color-profile` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColorProfileSrc {
    Local(String),
    Url(String),
}

/// One `@color-profile --name { ... }` rule. Rules with `local(...)` naming a
/// built-in profile can be used; `url()` sources are kept but not loaded
/// because this engine does not parse ICC files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorProfileRule {
    pub name: String,
    pub src: Option<ColorProfileSrc>,
    pub rendering_intent: Option<String>,
}

impl ColorProfileRule {
    /// The built-in profile this rule names, if any.
    pub fn builtin(&self) -> Option<veyra_common::BuiltinProfile> {
        match &self.src {
            Some(ColorProfileSrc::Local(name)) => veyra_common::BuiltinProfile::from_name(name),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Stylesheet {
    pub rules: Vec<StyleRule>,
    pub imports: Vec<ImportRule>,
    pub font_faces: Vec<FontFaceRule>,
    pub keyframes: Vec<KeyframesRule>,
    pub position_try: Vec<PositionTryRule>,
    pub color_profiles: Vec<ColorProfileRule>,
    pub origin: Origin,
    pub base_url: Url,
    pub errors: Vec<String>,
    pub bytes: usize,
    pub parse_ms: u64,
    /// Cascade layers in first-appearance order, each as its component path.
    /// A layer's prefixes are registered before it (`a` before `a.b`), so the
    /// cascade can rebuild the nesting that decides which layer wins.
    pub layers: Vec<Vec<String>>,
}

impl Stylesheet {
    pub fn empty(origin: Origin) -> Stylesheet {
        Stylesheet {
            rules: Vec::new(),
            imports: Vec::new(),
            font_faces: Vec::new(),
            keyframes: Vec::new(),
            position_try: Vec::new(),
            color_profiles: Vec::new(),
            origin,
            base_url: Url::parse("about:blank").unwrap(),
            errors: Vec::new(),
            bytes: 0,
            parse_ms: 0,
            layers: Vec::new(),
        }
    }

    /// Registers `path` (and every prefix of it) if it is new and returns its
    /// index. Registration order is the layer order: `@layer a, b;` followed by
    /// `@layer b, a;` keeps `a` first, because only first appearance counts.
    pub fn layer_index(&mut self, path: &[String]) -> usize {
        for len in 1..=path.len() {
            let prefix = &path[..len];
            if !self.layers.iter().any(|p| p.as_slice() == prefix) {
                self.layers.push(prefix.to_vec());
            }
        }
        self.layers
            .iter()
            .position(|p| p.as_slice() == path)
            .unwrap_or(0)
    }
}

pub fn parse_stylesheet(text: &str, base_url: &Url, origin: Origin) -> Stylesheet {
    let started = Instant::now();
    let mut sheet = Stylesheet {
        rules: Vec::new(),
        imports: Vec::new(),
        font_faces: Vec::new(),
        keyframes: Vec::new(),
        position_try: Vec::new(),
        color_profiles: Vec::new(),
        origin,
        base_url: base_url.clone(),
        errors: Vec::new(),
        bytes: text.len(),
        parse_ms: 0,
        layers: Vec::new(),
    };
    let mut scanner = Scanner::new(text);
    scanner.parse_rules(&[], 0, &mut sheet);
    sheet.rules.sort_by_key(|r| r.order);
    for (i, rule) in sheet.rules.iter_mut().enumerate() {
        rule.order = i as u32;
    }
    sheet.parse_ms = started.elapsed().as_millis() as u64;
    sheet
}

/// Removes `/* ... */` comments while leaving quoted strings untouched, so a
/// comment sitting between two declarations cannot swallow the second one.
fn strip_comments(text: &str) -> String {
    if !text.contains("/*") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut quote: Option<char> = None;
    let mut i = 0usize;
    while i < text.len() {
        if quote.is_none() && text[i..].starts_with("/*") {
            match text[i + 2..].find("*/") {
                Some(end) => {
                    i = i + 2 + end + 2;
                    continue;
                }
                None => break,
            }
        }
        let ch = text[i..].chars().next().unwrap();
        if let Some(q) = quote {
            if ch == '\\' {
                let pair: String = text[i..].chars().take(2).collect();
                i += pair.len();
                out.push_str(&pair);
                continue;
            }
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Parses a `style="..."` attribute.
pub fn parse_declarations(text: &str) -> Vec<Declaration> {
    let stripped = strip_comments(text);
    let text = stripped.as_str();
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == b'\\' {
                    i += 1;
                } else if b == q {
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => depth += 1,
                b')' => depth -= 1,
                b';' if depth <= 0 => {
                    if let Some(d) = parse_one(&text[start..i]) {
                        out.push(d);
                    }
                    start = i + 1;
                }
                _ => {}
            },
        }
        i += 1;
    }
    if let Some(d) = parse_one(&text[start..]) {
        out.push(d);
    }
    out
}

fn parse_one(text: &str) -> Option<Declaration> {
    let text = text.trim();
    if text.is_empty() || text.starts_with("/*") {
        return None;
    }
    let colon = find_top_level_colon(text)?;
    let raw_name = text[..colon].trim();
    // Custom property names are case-sensitive; normal properties are not.
    let name = if raw_name.starts_with("--") {
        raw_name.to_string()
    } else {
        raw_name.to_ascii_lowercase()
    };
    // A property name is an identifier: a letter, a custom `--name`, or a
    // vendor-prefixed `-webkit-…`/`-moz-…`. Rejecting every name that starts
    // with `-` dropped `-webkit-mask-*`, `-webkit-line-clamp` and
    // `-webkit-text-fill-color`, which pages rely on.
    let ident_start = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphabetic());
    let vendor = name.starts_with('-') && ident_start(name.chars().nth(1));
    if name.is_empty() || !(name.starts_with("--") || vendor || ident_start(name.chars().next())) {
        return None;
    }
    let mut value = text[colon + 1..].trim().to_string();
    let mut important = false;
    let lower = value.to_ascii_lowercase();
    if let Some(idx) = lower.rfind("!important") {
        if lower[idx + 10..].trim().is_empty() {
            important = true;
            value = value[..idx].trim().to_string();
        }
    }
    // `--x: ;` is a valid custom property whose value is empty (polyfills
    // use it as an "on" switch: `var(--x) red` then reads as ` red`). Any
    // other property needs a value.
    if value.is_empty() && !name.starts_with("--") {
        return None;
    }
    Some(Declaration { name, value: normalize_whitespace(&value), important })
}

fn find_top_level_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    for (i, b) in bytes.iter().enumerate() {
        match quote {
            Some(q) => {
                if *b == q {
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some(*b),
                b'(' => depth += 1,
                b')' => depth -= 1,
                b':' if depth == 0 => return Some(i),
                _ => {}
            },
        }
    }
    None
}

fn normalize_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut quote: Option<char> = None;
    let mut last_space = false;
    for c in value.chars() {
        match quote {
            Some(q) => {
                out.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                    out.push(c);
                    last_space = false;
                } else if c.is_whitespace() {
                    if !last_space {
                        out.push(' ');
                        last_space = true;
                    }
                } else {
                    out.push(c);
                    last_space = false;
                }
            }
        }
    }
    out.trim().to_string()
}

/// Splits a style rule's block into declarations and nested rules or
/// at-rules. Declarations are rejoined for `parse_declarations`; each nested
/// entry keeps the prelude and the block text so it can be parsed as a rule in
/// the context of the parent selector.
fn split_style_block(text: &str) -> (String, Vec<(String, String)>) {
    let bytes = text.as_bytes();
    let mut declarations = String::new();
    let mut nested = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut depth = 0i32;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\\' {
            i += 2;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            if let Some(end) = text[i + 2..].find("*/") {
                i += 2 + end + 2;
                continue;
            }
            break;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b';' if depth <= 0 => {
                let segment = &text[start..i];
                if !segment.trim().is_empty() {
                    if !declarations.is_empty() {
                        declarations.push(';');
                    }
                    declarations.push_str(segment);
                }
                start = i + 1;
            }
            b'{' if depth <= 0 => {
                let prelude = text[start..i].trim().to_string();
                let (inner, next) = read_braced(text, i);
                if !prelude.is_empty() {
                    nested.push((prelude, inner));
                }
                i = next;
                start = next;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    let segment = &text[start..];
    if !segment.trim().is_empty() {
        if !declarations.is_empty() {
            declarations.push(';');
        }
        declarations.push_str(segment);
    }
    (declarations, nested)
}

/// Reads a `{ ... }` block starting at `open`, respecting quotes, comments and
/// nested braces. Returns the inner text and the index just after the close.
fn read_braced(text: &str, open: usize) -> (String, usize) {
    let bytes = text.as_bytes();
    let start = open + 1;
    let mut i = start;
    let mut depth = 1i32;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\\' {
            i += 2;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            if let Some(end) = text[i + 2..].find("*/") {
                i += 2 + end + 2;
                continue;
            }
            break;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return (text[start..i].to_string(), i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    (text[start..].to_string(), bytes.len())
}

/// Splits a selector list on top-level commas.
fn split_selector_list(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b',' if depth <= 0 => {
                    out.push(&text[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    out.push(&text[start..]);
    out
}

/// Expands a CSS nested selector against its parent selector. `&` is
/// replaced by the parent wrapped in `:is()`, and a child without `&` is a
/// descendant of the parent, as CSS Nesting specifies.
fn expand_nested_selector(parent: &str, child: &str) -> String {
    let parent = parent.trim();
    let child = child.trim();
    let wrapped = format!(":is({})", parent);
    let has_amp = {
        let bytes = child.as_bytes();
        let mut i = 0usize;
        let mut found = false;
        let mut quote: Option<u8> = None;
        let mut bracket = 0i32;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == b'\\' {
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
            } else {
                match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'[' => bracket += 1,
                    b']' => bracket -= 1,
                    b'&' if bracket <= 0 => {
                        found = true;
                        break;
                    }
                    _ => {}
                }
            }
            i += 1;
        }
        found
    };
    if has_amp {
        let mut out = String::new();
        let bytes = child.as_bytes();
        let mut i = 0usize;
        let mut quote: Option<u8> = None;
        let mut bracket = 0i32;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                out.push(b as char);
                if b == b'\\' && i + 1 < bytes.len() {
                    out.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
                if b == q {
                    quote = None;
                }
            } else {
                match b {
                    b'"' | b'\'' => {
                        quote = Some(b);
                        out.push(b as char);
                    }
                    b'[' => {
                        bracket += 1;
                        out.push('[');
                    }
                    b']' => {
                        bracket -= 1;
                        out.push(']');
                    }
                    b'&' if bracket <= 0 => out.push_str(&wrapped),
                    _ => out.push(b as char),
                }
            }
            i += 1;
        }
        return out;
    }
    split_selector_list(child)
        .into_iter()
        .map(|part| format!("{} {}", wrapped, part.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

struct Scanner<'a> {
    s: &'a str,
    b: &'a [u8],
    pos: usize,
    order: u32,
    /// Layer this scanner's rules belong to, and the path used to name a
    /// nested `@layer` inside it.
    layer: Option<usize>,
    layer_path: Vec<String>,
    /// `@container` guard inherited from an enclosing block.
    container: Option<ContainerQuery>,
    /// Expanded selector of an enclosing style rule, for CSS nesting.
    nest: Option<String>,
}

impl<'a> Scanner<'a> {
    fn new(s: &'a str) -> Scanner<'a> {
        Scanner {
            s,
            b: s.as_bytes(),
            pos: 0,
            order: 0,
            layer: None,
            layer_path: Vec::new(),
            container: None,
            nest: None,
        }
    }

    /// A scanner over a nested block that stays in the same layer.
    fn nested<'b>(&self, s: &'b str) -> Scanner<'b> {
        Scanner {
            s,
            b: s.as_bytes(),
            pos: 0,
            order: self.order,
            layer: self.layer,
            layer_path: self.layer_path.clone(),
            container: self.container.clone(),
            nest: self.nest.clone(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn skip_ws_comments(&mut self) {
        loop {
            while matches!(self.peek(), Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'\x0c')) {
                self.pos += 1;
            }
            if self.b[self.pos..].starts_with(b"/*") {
                if let Some(end) = self.s[self.pos + 2..].find("*/") {
                    self.pos += 2 + end + 2;
                    continue;
                }
                self.pos = self.b.len();
                return;
            }
            break;
        }
    }

    fn read_until(&mut self, stop: &[u8]) -> String {
        let start = self.pos;
        let mut depth = 0i32;
        let mut quote: Option<u8> = None;
        while self.pos < self.b.len() {
            let b = self.b[self.pos];
            match quote {
                Some(q) => {
                    if b == b'\\' {
                        self.pos += 2;
                        continue;
                    }
                    if b == q {
                        quote = None;
                    }
                }
                None => {
                    // CSS escapes (Tailwind emits class names such as `.content-\[\'\\{\'\]`)
                    // must not affect brace depth.
                    if b == b'\\' {
                        self.pos += 2;
                        continue;
                    }
                    if b == b'/' && self.b.get(self.pos + 1) == Some(&b'*') {
                        if let Some(end) = self.s[self.pos + 2..].find("*/") {
                            self.pos += 2 + end + 2;
                            continue;
                        }
                        self.pos = self.b.len();
                        break;
                    }
                    if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'(' || b == b'[' {
                        depth += 1;
                    } else if b == b')' || b == b']' {
                        depth -= 1;
                    } else if depth <= 0 && stop.contains(&b) {
                        break;
                    }
                }
            }
            self.pos += 1;
        }
        self.s[start..self.pos].trim().to_string()
    }

    fn read_block(&mut self) -> String {
        // Consumes an opening '{' and returns the inner text.
        if self.peek() == Some(b'{') {
            self.pos += 1;
        }
        let start = self.pos;
        let mut depth = 1;
        let mut quote: Option<u8> = None;
        while self.pos < self.b.len() {
            let b = self.b[self.pos];
            match quote {
                Some(q) => {
                    if b == b'\\' {
                        self.pos += 2;
                        continue;
                    }
                    if b == q {
                        quote = None;
                    }
                }
                None => {
                    // CSS escapes (Tailwind emits class names such as `.content-\[\'\\{\'\]`)
                    // must not affect brace depth.
                    if b == b'\\' {
                        self.pos += 2;
                        continue;
                    }
                    if b == b'/' && self.b.get(self.pos + 1) == Some(&b'*') {
                        if let Some(end) = self.s[self.pos + 2..].find("*/") {
                            self.pos += 2 + end + 2;
                            continue;
                        }
                        self.pos = self.b.len();
                        break;
                    }
                    if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'{' {
                        depth += 1;
                    } else if b == b'}' {
                        depth -= 1;
                        if depth == 0 {
                            let inner = self.s[start..self.pos].to_string();
                            self.pos += 1;
                            return inner;
                        }
                    }
                }
            }
            self.pos += 1;
        }
        self.s[start..].to_string()
    }

    fn parse_rules(&mut self, media: &[MediaQuery], depth: usize, sheet: &mut Stylesheet) {
        if depth > 8 {
            return;
        }
        loop {
            self.skip_ws_comments();
            if self.pos >= self.b.len() {
                return;
            }
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return;
            }
            if self.peek() == Some(b'@') {
                self.at_rule(media, depth, sheet);
                continue;
            }
            let prelude = self.read_until(b"{");
            if self.peek() != Some(b'{') {
                return;
            }
            let block = self.read_block();
            let selector_text = match &self.nest {
                Some(parent) => expand_nested_selector(parent, &prelude),
                None => prelude.clone(),
            };
            let selectors = match Selector::parse_list(&selector_text) {
                Some(list) => list,
                None => {
                    sheet.errors.push(format!("unsupported selector: {}", truncate(&selector_text, 80)));
                    continue;
                }
            };
            let (declaration_text, nested_blocks) = split_style_block(&block);
            let declarations = parse_declarations(&declaration_text);
            if !declarations.is_empty() {
                sheet.rules.push(StyleRule {
                    selectors,
                    declarations,
                    order: self.order,
                    media: media.to_vec(),
                    selector_text: selector_text.clone(),
                    layer: self.layer,
                    container: self.container.clone(),
                });
                self.order += 1;
            }
            // A nested style rule is parsed as its own rule with this rule's
            // expanded selector as its parent; nested conditional at-rules keep
            // that parent through the scanner as well.
            for (nested_prelude, nested_block) in nested_blocks {
                if nested_prelude.trim().is_empty() {
                    continue;
                }
                let source = format!("{} {{{}}}", nested_prelude, nested_block);
                let mut inner = self.nested(&source);
                inner.nest = Some(selector_text.clone());
                inner.parse_rules(media, depth + 1, sheet);
                self.order = inner.order;
            }
        }
    }

    fn at_rule(&mut self, media: &[MediaQuery], depth: usize, sheet: &mut Stylesheet) {
        self.pos += 1; // '@'
        let name_start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'-' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let name = self.s[name_start..self.pos].to_ascii_lowercase();
        let prelude = self.read_until(b"{;");
        match self.peek() {
            Some(b';') => {
                self.pos += 1;
                if name == "import" {
                    let (url, media_text) = split_import(&prelude);
                    if !url.is_empty() {
                        let mq = parse_media_list(&media_text);
                        sheet.imports.push(ImportRule { url, media: mq });
                    }
                } else if name == "layer" {
                    // `@layer base, components;` only fixes the layer order; it
                    // has no rules of its own.
                    for mut path in parse_layer_names(&prelude) {
                        let mut full = self.layer_path.clone();
                        full.append(&mut path);
                        sheet.layer_index(&full);
                    }
                }
                return;
            }
            Some(b'{') => {
                let block = self.read_block();
                match name.as_str() {
                    "media" => {
                        let own = parse_media_list(&prelude);
                        let combined = if media.is_empty() {
                            own
                        } else {
                            // Nesting is an AND, so each outer query carries the
                            // inner list instead of being merged into one OR'd
                            // list.
                            let mut outer = media.to_vec();
                            for q in &mut outer {
                                q.nested.extend(own.iter().cloned());
                            }
                            outer
                        };
                        let mut inner = self.nested(&block);
                        inner.parse_rules(&combined, depth + 1, sheet);
                        self.order = inner.order;
                    }
                    "supports" => {
                        if supports_condition(&prelude) {
                            let mut inner = self.nested(&block);
                            inner.parse_rules(media, depth + 1, sheet);
                            self.order = inner.order;
                        }
                    }
                    "layer" => {
                        // `@layer name { ... }` / `@layer { ... }`. Layers nest
                        // (`@layer primer.components.x`) and an anonymous layer
                        // still takes a slot in the order.
                        let mut path = self.layer_path.clone();
                        match parse_layer_names(&prelude).first() {
                            Some(name) => path.extend(name.iter().cloned()),
                            None => path.push(format!("\u{0}anon{}", sheet.layers.len())),
                        }
                        let idx = sheet.layer_index(&path);
                        let mut inner = self.nested(&block);
                        inner.layer = Some(idx);
                        inner.layer_path = path;
                        inner.parse_rules(media, depth + 1, sheet);
                        self.order = inner.order;
                    }
                    "font-face" => {
                        if let Some(face) = parse_font_face(&block, &sheet.base_url) {
                            sheet.font_faces.push(face);
                        }
                    }
                    // @keyframes, @page, @property, @container and other
                    // at-rules are recorded as unsupported.
                    "container" => {
                        // `@container [name] (<size condition>)`: the condition
                        // can only be evaluated once layout has measured the
                        // container, so the rules carry it to the cascade.
                        if let Some(query) = parse_container_query(&prelude) {
                            let mut inner = self.nested(&block);
                            inner.container = Some(match (&self.container, query) {
                                // Nested container queries are an AND: keep the
                                // outer name and both condition lists.
                                (Some(outer), mut inner_q) => {
                                    if inner_q.name.is_none() {
                                        inner_q.name = outer.name.clone();
                                    }
                                    inner_q.conditions.splice(0..0, outer.conditions.iter().cloned());
                                    inner_q
                                }
                                (None, q) => q,
                            });
                            inner.parse_rules(media, depth + 1, sheet);
                            self.order = inner.order;
                        }
                    }
                    "keyframes" | "-webkit-keyframes" => {
                        let name = prelude
                            .trim()
                            .trim_matches(|c| c == '"' || c == '\'')
                            .to_string();
                        let steps = parse_keyframe_steps(&block);
                        if !name.is_empty() && !steps.is_empty() {
                            sheet.keyframes.push(KeyframesRule { name, steps });
                        }
                    }
                    "position-try" => {
                        let name = prelude.trim().to_string();
                        if name.starts_with("--") {
                            let declarations = parse_declarations(&block);
                            if !declarations.is_empty() {
                                sheet.position_try.push(PositionTryRule { name, declarations });
                            }
                        }
                    }
                    "color-profile" => {
                        if let Some(rule) = parse_color_profile_rule(&prelude, &block) {
                            sheet.color_profiles.push(rule);
                        }
                    }
                    "page" | "property" | "counter-style" => {
                        sheet.errors.push(format!("unsupported at-rule: @{}", name));
                    }
                    _ => {}
                }
                return;
            }
            _ => return,
        }
    }
}

/// Reads an `@color-profile --name { src: local(...) | url(...);
/// rendering-intent: ...; }` rule.
fn parse_color_profile_rule(prelude: &str, block: &str) -> Option<ColorProfileRule> {
    let name = prelude.trim().to_string();
    if name.len() <= 2 || !name.starts_with("--") || name.chars().any(char::is_whitespace) {
        return None;
    }
    let mut src = None;
    let mut rendering_intent = None;
    for declaration in parse_declarations(block) {
        match declaration.name.as_str() {
            "src" => src = parse_color_profile_src(&declaration.value),
            "rendering-intent" => {
                rendering_intent = Some(declaration.value.trim().to_ascii_lowercase())
            }
            _ => {}
        }
    }
    Some(ColorProfileRule { name, src, rendering_intent })
}

fn parse_color_profile_src(value: &str) -> Option<ColorProfileSrc> {
    let v = value.trim();
    let lower = v.to_ascii_lowercase();
    let inner_of = |prefix: &str| -> Option<String> {
        let open = v.find('(')?;
        if !lower.starts_with(prefix) || !v.ends_with(')') {
            return None;
        }
        let inner = v[open + 1..v.len() - 1]
            .trim()
            .trim_matches(|c| c == '"' || c == '\'');
        if inner.is_empty() {
            None
        } else {
            Some(inner.to_string())
        }
    };
    if lower.starts_with("local(") {
        return inner_of("local(").map(ColorProfileSrc::Local);
    }
    if lower.starts_with("url(") {
        return inner_of("url(").map(ColorProfileSrc::Url);
    }
    None
}

/// Parses every step of an `@keyframes` block: selectors may be `from`, `to`,
/// percentages, or comma-separated lists of them.
fn parse_keyframe_steps(block: &str) -> Vec<KeyframeStep> {
    let bytes = block.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(open_rel) = block[i..].find('{') else { break };
        let open = i + open_rel;
        let selector = block[i..open].trim();
        let mut depth = 0i32;
        let mut quote: Option<u8> = None;
        let mut close = None;
        let mut j = open;
        while j < bytes.len() {
            let b = bytes[j];
            match quote {
                Some(q) => {
                    if b == b'\\' {
                        j += 1;
                    } else if b == q {
                        quote = None;
                    }
                }
                None => match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    _ => {}
                },
            }
            j += 1;
        }
        let Some(close) = close else { break };
        let offsets: Vec<f32> = selector
            .split(',')
            .filter_map(|part| {
                let s = part.trim().to_ascii_lowercase();
                if s == "from" {
                    Some(0.0)
                } else if s == "to" {
                    Some(1.0)
                } else if let Some(num) = s.strip_suffix('%') {
                    num.trim().parse::<f32>().ok().map(|n| (n / 100.0).clamp(0.0, 1.0))
                } else {
                    None
                }
            })
            .collect();
        if !offsets.is_empty() {
            let declarations = parse_declarations(&block[open + 1..close]);
            if !declarations.is_empty() {
                out.push(KeyframeStep { offsets, declarations, composite: None });
            }
        }
        i = close + 1;
    }
    out
}

/// Finds every `@font-face` rule in a stylesheet so the engine can fetch the
/// fonts it needs. `base` must be the stylesheet's own URL: `src` values are
/// relative to it, not to the document.
pub fn parse_font_faces(text: &str, base: &Url) -> Vec<FontFaceRule> {
    let mut out = Vec::new();
    let lower = text.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(found) = lower[pos..].find("@font-face") {
        let after = pos + found + "@font-face".len();
        let Some(open) = text[after..].find('{') else { break };
        let start = after + open + 1;
        let Some(end) = block_end(text, start) else { break };
        if let Some(face) = parse_font_face(&text[start..end], base) {
            out.push(face);
        }
        pos = end + 1;
    }
    out
}

/// Index of the `}` that closes the block whose body starts at `start`.
fn block_end(text: &str, start: usize) -> Option<usize> {
    let mut depth = 1i32;
    let mut quote: Option<char> = None;
    for (i, ch) in text[start..].char_indices() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(start + i);
                    }
                }
                _ => {}
            },
        }
    }
    None
}

/// Reads a `@font-face` declaration block into a rule the engine can load.
fn parse_font_face(block: &str, base: &Url) -> Option<FontFaceRule> {
    let mut family = None;
    let mut urls = Vec::new();
    let mut weight = None;
    let mut weight_range = None;
    let mut italic = false;
    let mut unicode_range = Vec::new();
    let mut size_adjust = None;
    for decl in parse_declarations(block) {
        match decl.name.as_str() {
            "font-family" => {
                let name = strip_quotes(&decl.value).trim().to_string();
                if !name.is_empty() {
                    family = Some(name);
                }
            }
            "src" => urls = font_urls(&decl.value, base),
            "font-weight" => {
                weight = parse_font_weight(&decl.value);
                let parts: Vec<u16> = decl
                    .value
                    .split_whitespace()
                    .filter_map(|p| match p.to_ascii_lowercase().as_str() {
                        "normal" => Some(400),
                        "bold" => Some(700),
                        other => other.parse::<f32>().ok().map(|w| w.clamp(1.0, 1000.0) as u16),
                    })
                    .collect();
                if parts.len() == 2 {
                    weight_range = Some((parts[0].min(parts[1]), parts[0].max(parts[1])));
                }
            }
            "unicode-range" => unicode_range = parse_unicode_range(&decl.value),
            "size-adjust" => {
                let v = decl.value.trim();
                size_adjust = v
                    .strip_suffix('%')
                    .and_then(|n| n.trim().parse::<f32>().ok())
                    .map(|p| p / 100.0)
                    .filter(|f| *f > 0.0);
            }
            "font-style" => {
                let v = decl.value.to_ascii_lowercase();
                italic = v.contains("italic") || v.contains("oblique");
            }
            _ => {}
        }
    }
    let family = family?;
    if urls.is_empty() {
        return None;
    }
    Some(FontFaceRule { family, urls, weight, weight_range, italic, unicode_range, size_adjust })
}

/// `unicode-range: U+0025-00FF, u+4??, U+20AC` as inclusive ranges.
pub fn parse_unicode_range(value: &str) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for part in value.split(',') {
        let p = part.trim();
        let Some(hex) = p.strip_prefix("U+").or_else(|| p.strip_prefix("u+")) else { continue };
        if let Some((a, b)) = hex.split_once('-') {
            if let (Ok(a), Ok(b)) = (u32::from_str_radix(a.trim(), 16), u32::from_str_radix(b.trim(), 16)) {
                out.push((a.min(b), a.max(b)));
            }
        } else if hex.contains('?') {
            let lo = hex.replace('?', "0");
            let hi = hex.replace('?', "F");
            if let (Ok(a), Ok(b)) = (u32::from_str_radix(&lo, 16), u32::from_str_radix(&hi, 16)) {
                out.push((a, b));
            }
        } else if let Ok(a) = u32::from_str_radix(hex, 16) {
            out.push((a, a));
        }
    }
    out
}

/// Every `url(...)` of a `src` list, in source order (`local()` entries are
/// skipped, as they only name fonts already installed).
fn font_urls(value: &str, base: &Url) -> Vec<String> {
    let lower = value.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = lower[pos..].find("url(") {
        let start = pos + found;
        let Some(close) = value[start..].find(')') else { break };
        let end = start + close;
        if let Some(url) = parse_url_value(&value[start..=end], base) {
            out.push(url.to_string());
        }
        pos = end + 1;
    }
    out
}

fn parse_font_weight(value: &str) -> Option<u16> {
    let first = value.split_whitespace().next()?;
    match first.to_ascii_lowercase().as_str() {
        "normal" => Some(400),
        "bold" => Some(700),
        other => other.parse::<u16>().ok().map(|w| w.clamp(1, 1000)),
    }
}

/// Conservative `@supports` evaluation. We advertise only features the style
/// engine can actually paint, so modern fallback stacks keep their simpler
/// declarations in Veyra. `CSS.supports()` answers from the same function, so
/// the stylesheet condition and the scripted question cannot disagree.
pub fn supports_condition(text: &str) -> bool {
    let t = strip_outer_parens(text.trim());
    if let Some(rest) = t.strip_prefix("not ") {
        return !supports_condition(rest);
    }
    if let Some(parts) = split_support_op(t, " or ") {
        return parts.iter().any(|p| supports_condition(p));
    }
    if let Some(parts) = split_support_op(t, " and ") {
        return parts.iter().all(|p| supports_condition(p));
    }
    let Some((prop, value)) = split_support_decl(t) else {
        return false;
    };
    supports_declaration(prop, value)
}

/// Whether one `property: value` pair is something the style engine applies.
/// Properties it never parses and values it deliberately ignores (flexible
/// colour syntax, anchors, size interpolation) are not supported.
pub fn supports_declaration(property: &str, value: &str) -> bool {
    let prop = property.trim().to_ascii_lowercase();
    let value = value.trim().to_ascii_lowercase();
    if prop.is_empty() || value.is_empty() {
        return false;
    }
    if prop.starts_with("--") || value.contains("var(") {
        return true;
    }
    if [
        "margin-trim",
        "-webkit-hyphens",
        "-moz-orient",
        "-webkit-box-orient",
        "offset-path",
        "offset-distance",
        "offset-rotate",
        "offset-anchor",
        "font-variation-settings",
        "mask-composite",
        "field-sizing",
        "view-transition-name",
        "view-transition-class",
        "font-palette",
        "text-box-trim",
        "text-box-edge",
    ]
    .contains(&prop.as_str())
    {
        return false;
    }
    for unsupported in [
        "calc-size(",
        "image-set(",
        "cross-fade(",
        "interpolate-size",
    ] {
        if value.contains(unsupported) {
            return false;
        }
    }
    if value.contains("subgrid")
        && !matches!(prop.as_str(), "grid-template-columns" | "grid-template-rows" | "grid-template")
    {
        return false;
    }
    if (value.contains("anchor(") || value.contains("anchor-size("))
        && !matches!(
            prop.as_str(),
            "top"
                | "right"
                | "bottom"
                | "left"
                | "inset"
                | "margin"
                | "margin-top"
                | "margin-right"
                | "margin-bottom"
                | "margin-left"
                | "width"
                | "height"
                | "min-width"
                | "min-height"
                | "max-width"
                | "max-height"
        )
    {
        return false;
    }
    let modern_color = ["color-mix(", "lab(", "lch(", "oklab(", "oklch(", "color(", "hwb(", "rgb(from ", "hsl(from ", "hwb(from "]
        .iter()
        .any(|f| value.contains(f));
    if modern_color
        && (prop == "color"
            || prop.ends_with("-color")
            || matches!(prop.as_str(), "fill" | "stroke" | "caret-color" | "accent-color"))
        && value != "currentcolor"
        && veyra_common::Color::parse(&value).is_none()
    {
        return false;
    }
    keyword_value_valid(&prop, &value)
}

/// For properties whose values are plain keywords, checks the value is one
/// browsers accept, so `CSS.supports("display", "nonsense")` is false. Other
/// properties are not validated here.
fn keyword_value_valid(prop: &str, value: &str) -> bool {
    if matches!(value, "inherit" | "initial" | "unset" | "revert" | "revert-layer") {
        return true;
    }
    let single: &[&str] = match prop {
        "position" => &["static", "relative", "absolute", "fixed", "sticky", "-webkit-sticky"],
        "float" => &["none", "left", "right", "inline-start", "inline-end"],
        "clear" => &["none", "left", "right", "both", "inline-start", "inline-end"],
        "visibility" => &["visible", "hidden", "collapse"],
        "object-fit" => &["fill", "contain", "cover", "none", "scale-down"],
        "box-sizing" => &["content-box", "border-box"],
        "flex-direction" => &["row", "row-reverse", "column", "column-reverse"],
        "flex-wrap" => &["nowrap", "wrap", "wrap-reverse"],
        "pointer-events" => &[
            "auto", "none", "visiblepainted", "visiblefill", "visiblestroke", "visible",
            "painted", "fill", "stroke", "all", "bounding-box",
        ],
        "text-transform" => &["none", "capitalize", "uppercase", "lowercase", "full-width", "full-size-kana"],
        "font-style" => &["normal", "italic", "oblique"],
        "white-space" => &["normal", "nowrap", "pre", "pre-wrap", "pre-line", "break-spaces"],
        "table-layout" => &["auto", "fixed"],
        "border-collapse" => &["collapse", "separate"],
        "resize" => &["none", "both", "horizontal", "vertical", "block", "inline"],
        _ => {
            if prop == "display" {
                const DISPLAY: &[&str] = &[
                    "none", "contents", "block", "inline", "inline-block", "flex", "inline-flex",
                    "grid", "inline-grid", "flow", "flow-root", "table", "inline-table",
                    "table-row", "table-cell", "table-row-group", "table-header-group",
                    "table-footer-group", "table-column", "table-column-group", "table-caption",
                    "list-item", "run-in", "ruby", "ruby-base", "ruby-text", "ruby-base-container",
                    "ruby-text-container", "-webkit-box", "-webkit-inline-box", "math",
                ];
                let parts: Vec<&str> = value.split_whitespace().collect();
                return !parts.is_empty() && parts.len() <= 3 && parts.iter().all(|p| DISPLAY.contains(p));
            }
            return true;
        }
    };
    single.contains(&value)
}

fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        if !(s.starts_with('(') && s.ends_with(')')) {
            return s;
        }
        let mut depth = 0i32;
        let mut wraps = true;
        for (i, ch) in s.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 != s.len() {
                        wraps = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps {
            s = s[1..s.len() - 1].trim();
        } else {
            return s;
        }
    }
}

fn split_support_op<'a>(text: &'a str, op: &str) -> Option<Vec<&'a str>> {
    let mut depth = 0i32;
    let mut parts = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if depth == 0 && text[i..].starts_with(op) {
            parts.push(text[start..i].trim());
            i += op.len();
            start = i;
            continue;
        }
        i += 1;
    }
    if parts.is_empty() {
        None
    } else {
        parts.push(text[start..].trim());
        Some(parts)
    }
}

fn split_support_decl(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    for (i, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            ':' if depth == 0 => return Some((&text[..i], &text[i + 1..])),
            _ => {}
        }
    }
    None
}

/// `@container [name] (min-width: 30rem)` prelude → a guard the cascade can
/// evaluate against the matched container's size.
fn parse_container_query(prelude: &str) -> Option<ContainerQuery> {
    let text = prelude.trim();
    let (name, rest) = if text.starts_with('(') {
        (None, text)
    } else {
        let mut parts = text.splitn(2, char::is_whitespace);
        let first = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim();
        // `style(...)`, `scroll-state(...)` and `not (...)` are not size
        // queries; leaving them unmatched is safer than matching everything.
        if first.contains('(') || first == "not" || rest.is_empty() {
            return None;
        }
        (Some(first.to_string()), rest)
    };
    if !rest.contains('(') {
        return None;
    }
    let list = parse_media_list(rest);
    let conditions = list.into_iter().next()?.conditions;
    if conditions.is_empty() {
        return None;
    }
    Some(ContainerQuery { name, conditions })
}

/// `@layer a.b, c;` / `@layer a.b {` prelude → component paths (`[a, b]`).
fn parse_layer_names(prelude: &str) -> Vec<Vec<String>> {
    prelude
        .split(',')
        .map(|part| {
            part.trim()
                .split('.')
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .collect::<Vec<String>>()
        })
        .filter(|path| !path.is_empty())
        .collect()
}

fn split_import(prelude: &str) -> (String, String) {
    let trimmed = prelude.trim();
    let (url, rest) = if trimmed.to_ascii_lowercase().starts_with("url(") {
        let open = trimmed.find('(').unwrap_or(0);
        let close = trimmed[open..].find(')').map(|i| i + open).unwrap_or(trimmed.len());
        let inner = trimmed[open + 1..close].trim().trim_matches(|c| c == '"' || c == '\'');
        (inner.to_string(), trimmed.get(close + 1..).unwrap_or("").trim().to_string())
    } else if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        let quote = trimmed.chars().next().unwrap();
        let body = &trimmed[1..];
        match body.find(quote) {
            Some(end) => (body[..end].to_string(), body[end + 1..].trim().to_string()),
            None => (body.to_string(), String::new()),
        }
    } else {
        let end = trimmed.find([' ', '\t']).unwrap_or(trimmed.len());
        (trimmed[..end].to_string(), trimmed[end..].trim().to_string())
    };
    (url, rest)
}

pub fn parse_media_list(text: &str) -> Vec<MediaQuery> {
    let mut out = Vec::new();
    for part in split_top_level_commas(text) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let lower = part.to_ascii_lowercase();
        let mut negated = false;
        let mut rest = lower.as_str();
        if let Some(r) = rest.strip_prefix("not ") {
            negated = true;
            rest = r.trim();
        }
        if let Some(r) = rest.strip_prefix("only ") {
            rest = r.trim();
        }
        let mut kind = MediaKind::All;
        if rest.starts_with("screen") {
            kind = MediaKind::Screen;
        } else if rest.starts_with("print") {
            kind = MediaKind::Print;
        } else if rest.starts_with("all") {
            kind = MediaKind::All;
        } else if !rest.starts_with('(') && !rest.is_empty() {
            out.push(MediaQuery {
                negated,
                kind: MediaKind::All,
                conditions: vec![MediaCondition::Unknown],
                nested: Vec::new(),
            });
            continue;
        }
        let mut conditions = Vec::new();
        let mut idx = 0;
        let bytes = rest.as_bytes();
        while idx < bytes.len() {
            if bytes[idx] == b'(' {
                // Match the outer parenthesis, not the first `)`: a condition
                // such as `width < calc(1rem * 2 + (15rem + 2rem) * 2)` has
                // nested parentheses, and cutting at the first one truncated
                // the calc and dropped the whole media block.
                let mut depth = 0i32;
                let mut close = None;
                for (off, b) in bytes[idx..].iter().enumerate() {
                    match b {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                close = Some(idx + off);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let Some(close) = close else { break };
                let cond = &rest[idx + 1..close];
                conditions.extend(parse_media_conditions(cond));
                idx = close + 1;
            } else {
                idx += 1;
            }
        }
        out.push(MediaQuery { negated, kind, conditions, nested: Vec::new() });
    }
    out
}

/// Parses one parenthesised media condition. Range syntax (`width > 1044px`,
/// `400px <= width <= 800px`) expands to the equivalent min/max conditions.
fn parse_media_conditions(cond: &str) -> Vec<MediaCondition> {
    if let Some(range) = parse_media_range(cond) {
        return range;
    }
    vec![parse_media_condition(cond)]
}

/// Splits a media condition into tokens around comparison operators.
/// CSS does not require spaces: `(width>=1012px)` is the same condition as
/// `(width >= 1012px)`, and GitHub and MDN both write it without spaces. A
/// plain `split_whitespace()` produced one token and the query silently
/// matched nothing, so 1280px missed every desktop rule (`--brand-text-size-900`
/// stayed at 2.25rem and the hero heading rendered 20px small).
fn range_tokens(cond: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = cond.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' | '>' => {
                let t = cur.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
                cur.clear();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    out.push(format!("{c}="));
                } else {
                    out.push(c.to_string());
                }
            }
            _ => cur.push(c),
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_string());
    }
    out
}

fn parse_media_range(cond: &str) -> Option<Vec<MediaCondition>> {
    let tokens: Vec<String> = range_tokens(cond);
    if tokens.len() < 3 || !tokens.iter().any(|t| is_comparison(t)) {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 < tokens.len() {
        let (left, op, right) = (tokens[i].as_str(), tokens[i + 1].as_str(), tokens[i + 2].as_str());
        if !is_comparison(op) {
            return None;
        }
        let (dim, op, value) = if is_dimension(left) && !is_dimension(right) {
            (left, op, right)
        } else if is_dimension(right) && !is_dimension(left) {
            // `1044px >= width` reads the same as `width <= 1044px`.
            (right, flip_comparison(op), left)
        } else {
            return None;
        };
        let px = media_px(value)?;
        let horizontal = dim == "width" || dim == "inline-size";
        // Strict comparisons are approximated by half a pixel so that the
        // boundary itself goes to the exclusive side.
        match op {
            "<" | "<=" => {
                let limit = if op == "<" { px - 0.5 } else { px };
                out.push(if horizontal { MediaCondition::MaxWidth(limit) } else { MediaCondition::MaxHeight(limit) });
            }
            ">" | ">=" => {
                let limit = if op == ">" { px + 0.5 } else { px };
                out.push(if horizontal { MediaCondition::MinWidth(limit) } else { MediaCondition::MinHeight(limit) });
            }
            _ => return None,
        }
        i += 2;
    }
    if out.is_empty() { None } else { Some(out) }
}

fn is_comparison(t: &str) -> bool {
    matches!(t, "<" | "<=" | ">" | ">=" | "=" )
}

fn flip_comparison(t: &str) -> &str {
    match t {
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        _ => "=",
    }
}

fn is_dimension(t: &str) -> bool {
    matches!(t, "width" | "height" | "inline-size" | "block-size")
}

fn media_px(value: &str) -> Option<f32> {
    let v = value.trim();
    // Media queries resolve `em`/`rem` against the initial font size, not the
    // document root. A viewport unit in a media condition needs the viewport,
    // which the stylesheet parser does not have yet; leave it unmatched rather
    // than resolving it against a made-up size.
    let lower = v.to_ascii_lowercase();
    if ["vw", "vh", "vmin", "vmax"].iter().any(|u| lower.contains(u)) {
        return None;
    }
    let length = parse_length(v, 16.0, 16.0, veyra_common::Size::new(0.0, 0.0))?;
    match length {
        Length::Px(px) => Some(px),
        Length::Calc { px, pct } if pct == 0.0 => Some(px),
        Length::Clamped { min, max, px, pct } if pct == 0.0 => Some(px.min(max).max(min)),
        _ => None,
    }
}

fn parse_media_condition(cond: &str) -> MediaCondition {
    let c = cond.trim();
    let (name, value) = match c.split_once(':') {
        Some((n, v)) => (n.trim(), v.trim()),
        None => (c, ""),
    };
    let px = |v: &str| -> f32 { media_px(v).unwrap_or(0.0) };
    match name {
        "min-width" => MediaCondition::MinWidth(px(value)),
        "max-width" => MediaCondition::MaxWidth(px(value)),
        "min-height" => MediaCondition::MinHeight(px(value)),
        "max-height" => MediaCondition::MaxHeight(px(value)),
        "aspect-ratio" => MediaCondition::AspectRatio(media_ratio(value)),
        "min-aspect-ratio" => MediaCondition::MinAspectRatio(media_ratio(value)),
        "max-aspect-ratio" => MediaCondition::MaxAspectRatio(media_ratio(value)),
        "orientation" => {
            if value == "landscape" {
                MediaCondition::Landscape
            } else {
                MediaCondition::Portrait
            }
        }
        "prefers-color-scheme" => {
            if value == "dark" {
                MediaCondition::PrefersDark
            } else if value == "light" {
                MediaCondition::PrefersLight
            } else {
                MediaCondition::Unknown
            }
        }
        "prefers-reduced-motion" => {
            if value == "reduce" {
                MediaCondition::ReducedMotion
            } else {
                MediaCondition::NoPreferenceReducedMotion
            }
        }
        "hover" => MediaCondition::Hover,
        "any-hover" => MediaCondition::AnyHover,
        "pointer" => MediaCondition::FinePointer,
        _ => MediaCondition::Unknown,
    }
}

fn split_top_level_commas(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '(' => {
                depth += 1;
                current.push(c);
            }
            ')' => {
                depth -= 1;
                current.push(c);
            }
            ',' if depth == 0 => {
                out.push(current.clone());
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}…", &s[..n])
    }
}

/// Resolves `url(...)` values, which may be quoted.
pub fn parse_url_value(value: &str, base: &Url) -> Option<Url> {
    let v = value.trim();
    let inner = if let Some(rest) = v.strip_prefix("url(").or_else(|| v.strip_prefix("URL(")) {
        rest.trim_end_matches(')').trim().trim_matches(|c| c == '"' || c == '\'')
    } else {
        return None;
    };
    if inner.is_empty() {
        return None;
    }
    let url = base.resolve(inner);
    // A page opened from disk must be able to reference its own resources, so
    // `file:` belongs next to the network schemes (it used to be dropped here,
    // which made every saved page fall back to the embedded fonts and lose its
    // CSS background images).
    if url.scheme == "data" || url.scheme == "file" || url.is_http() {
        Some(url)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://example.com/css/site.css").unwrap()
    }

    #[test]
    fn parses_color_profile_rules() {
        let sheet = parse_stylesheet(
            "@color-profile --brand { src: local(--display-p3); rendering-intent: perceptual; }\
             @color-profile --icc { src: url(\"https://example.com/profile.icc\"); rendering-intent: relative-colorimetric; }\
             @color-profile --quoted { src: local('--rec2020'); }",
            &base(),
            Origin::Author,
        );
        assert_eq!(sheet.color_profiles.len(), 3);
        let brand = &sheet.color_profiles[0];
        assert_eq!(brand.name, "--brand");
        assert_eq!(brand.src, Some(ColorProfileSrc::Local("--display-p3".into())));
        assert_eq!(brand.rendering_intent.as_deref(), Some("perceptual"));
        assert_eq!(brand.builtin(), Some(veyra_common::BuiltinProfile::DisplayP3));
        let icc = &sheet.color_profiles[1];
        assert_eq!(icc.name, "--icc");
        assert_eq!(
            icc.src,
            Some(ColorProfileSrc::Url("https://example.com/profile.icc".into()))
        );
        assert_eq!(icc.rendering_intent.as_deref(), Some("relative-colorimetric"));
        assert_eq!(icc.builtin(), None);
        assert_eq!(
            sheet.color_profiles[2].builtin(),
            Some(veyra_common::BuiltinProfile::Rec2020)
        );
    }

    #[test]
    fn parses_media_range_syntax() {
        let q = parse_media_list("(width > 1044px)");
        assert_eq!(q[0].conditions, vec![MediaCondition::MinWidth(1044.5)]);
        let q = parse_media_list("(width <= 1044px)");
        assert_eq!(q[0].conditions, vec![MediaCondition::MaxWidth(1044.0)]);
        let q = parse_media_list("(1000px < width <= 1400px)");
        assert_eq!(
            q[0].conditions,
            vec![MediaCondition::MinWidth(1000.5), MediaCondition::MaxWidth(1400.0)]
        );
        let q = parse_media_list("(40em >= width)");
        assert_eq!(q[0].conditions, vec![MediaCondition::MaxWidth(640.0)]);
        let q = parse_media_list("(height >= 500px)");
        assert_eq!(q[0].conditions, vec![MediaCondition::MinHeight(500.0)]);
    }

    #[test]
    fn media_range_evaluates_calc_like_chromium() {
        // MDN hides its left sidebar below
        // `calc(1rem * 2 + (15rem + 2rem) * 2 + 31rem)` = 1072px.
        let sheet = parse_stylesheet(
            "@media (width < calc(1rem * 2 + (15rem + 2rem) * 2 + 31rem)) { #s { display: none } }",
            &base(),
            Origin::Author,
        );
        let mut env = MediaEnv { viewport: veyra_common::Size::new(1024.0, 768.0), ..Default::default() };
        assert!(media_matches(&sheet.rules[0].media, &env), "1024px is below 1072px");
        env.viewport = veyra_common::Size::new(1080.0, 768.0);
        assert!(!media_matches(&sheet.rules[0].media, &env), "1080px is above 1072px");
    }

    #[test]
    fn parses_rules_and_media() {
        let css = r#"
            /* comment */
            body { margin: 8px; color: #333 }
            @media screen and (min-width: 600px) {
              .wide { display: flex; gap: 10px }
            }
            a:hover, a:focus { text-decoration: underline !important }
        "#;
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        assert_eq!(sheet.rules.len(), 3);
        assert_eq!(sheet.rules[0].selectors.len(), 1);
        assert_eq!(sheet.rules[1].media.len(), 1);
        assert!(sheet.rules[2].declarations[0].important);
        let env = MediaEnv { viewport: veyra_common::Size::new(800.0, 600.0), ..Default::default() };
        assert!(media_matches(&sheet.rules[1].media, &env));
        let env_small = MediaEnv { viewport: veyra_common::Size::new(400.0, 600.0), ..Default::default() };
        assert!(!media_matches(&sheet.rules[1].media, &env_small));
    }

    #[test]
    fn parses_imports() {
        let css = "@import url(\"reset.css\"); @import 'base.css' screen; body{color:red}";
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        assert_eq!(sheet.imports.len(), 2);
        assert_eq!(sheet.imports[0].url, "reset.css");
        assert_eq!(sheet.imports[1].url, "base.css");
        assert_eq!(sheet.rules.len(), 1);
    }

    #[test]
    fn declarations_handle_functions_and_important() {
        let decls = parse_declarations("background: rgb(1, 2, 3); font-family: \"A B\", sans-serif; color: red !important");
        assert_eq!(decls.len(), 3);
        assert_eq!(decls[0].value, "rgb(1, 2, 3)");
        assert_eq!(decls[1].value, "\"A B\", sans-serif");
        assert!(decls[2].important);
        assert_eq!(decls[2].value, "red");
    }

    #[test]
    fn skips_unsupported_selectors() {
        let sheet = parse_stylesheet("div::-moz-thing { color: red } p { color: blue }", &base(), Origin::Author);
        assert_eq!(sheet.rules.len(), 2);
    }

    #[test]
    fn supports_keeps_only_supported_features() {
        let css = r#"
            a { color: red }
            @supports (display: grid) { a { display: grid } }
            @supports (color: lab(50% 0 0)) { a { color: lab(50% 0 0) } }
            @supports not (color: lab(50% 0 0)) { a { color: blue } }
            @supports (color: oklch(from red l c h)) { a { color: green } }
            @supports not (color: oklch(50% 0.1)) { a { color: purple } }
            @supports not (display: subgrid) { a { display: block } }
        "#;
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        let values: Vec<&str> = sheet.rules.iter().flat_map(|r| r.declarations.iter().map(|d| d.value.as_str())).collect();
        assert!(values.contains(&"grid"));
        assert!(values.contains(&"lab(50% 0 0)"));
        assert!(values.contains(&"green"));
        assert!(values.contains(&"purple"));
        assert!(values.contains(&"block"));
        assert!(!values.contains(&"blue"));
        assert!(supports_declaration("color", "oklch(from red l c h)"));
        assert!(!values.contains(&"oklch(50% 0.1)"));
        assert!(!values.contains(&"subgrid"));
        assert!(supports_declaration("grid-template-columns", "subgrid [a] [b]"));
        assert!(!supports_declaration("display", "subgrid"));
        assert!(supports_declaration("color", "color-mix(in srgb, red, blue)"));
        assert!(supports_declaration("background-color", "oklch(0.7 0.1 120)"));
        assert!(!supports_declaration("color", "color-mix(in srgb, red)"));
    }

    #[test]
    fn escaped_braces_do_not_swallow_following_rules() {
        let css = r#".content-\['\{'\] { content: "{" } .after { color: green }"#;
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].declarations[0].name, "color");
        assert_eq!(sheet.rules[0].declarations[0].value, "green");
    }

    #[test]
    fn parses_unicode_ranges_and_weight_ranges() {
        let base = Url::parse("https://example.com/").unwrap();
        let sheet = parse_stylesheet(
            "@font-face{font-family:Inter;font-weight:100 900;size-adjust:95%;src:url(a.woff2);unicode-range:u+00??,U+0131,u+0152-0153}",
            &base,
            Origin::Author,
        );
        let f = &sheet.font_faces[0];
        assert_eq!(f.weight_range, Some((100, 900)));
        assert_eq!(f.unicode_range, vec![(0, 0xff), (0x131, 0x131), (0x152, 0x153)]);
        assert_eq!(f.size_adjust, Some(0.95));
    }

    #[test]
    fn parses_font_faces() {
        let css = r#"
            @font-face {
              font-family: "Mona Sans";
              font-style: normal;
              font-weight: 100 900;
              src: local("Mona Sans"), url(../fonts/mona.woff2) format("woff2"),
                   url(../fonts/mona.woff) format("woff");
            }
            body { font-family: "Mona Sans", sans-serif }
        "#;
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        assert_eq!(sheet.font_faces.len(), 1);
        let face = &sheet.font_faces[0];
        assert_eq!(face.family, "Mona Sans");
        assert_eq!(
            face.urls,
            vec!["https://example.com/fonts/mona.woff2", "https://example.com/fonts/mona.woff"]
        );
        assert_eq!(face.weight, Some(100));
        assert!(!face.italic);
        assert_eq!(sheet.rules.len(), 1);
        let scanned = parse_font_faces(css, &base());
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].urls, face.urls);
    }

    #[test]
    fn layer_blocks_register_prefixes_and_rules() {
        let css = "@layer a { @layer b { #x { color: red } } #y { color: blue } }";
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        assert_eq!(sheet.layers, vec![vec!["a".to_string()], vec!["a".to_string(), "b".to_string()]]);
        assert_eq!(sheet.rules.len(), 2);
        // The inner rule belongs to `a.b`, the outer one to `a` itself; `a` must
        // rank above its sub-layer, which the cascade derives from this path.
        assert_eq!(sheet.rules[0].layer, Some(1));
        assert_eq!(sheet.rules[1].layer, Some(0));
    }

    #[test]
    fn layer_statements_fix_the_order_without_rules() {
        let css = "@layer base, comp, utils; @layer utils { a { color: red } }";
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        let names: Vec<&str> = sheet.layers.iter().map(|p| p[0].as_str()).collect();
        assert_eq!(names, vec!["base", "comp", "utils"]);
        assert_eq!(sheet.rules[0].layer, Some(2));
    }

    #[test]
    fn unlayered_rules_have_no_layer() {
        let sheet = parse_stylesheet("a { color: red } @layer x { b { color: blue } }", &base(), Origin::Author);
        assert_eq!(sheet.rules[0].layer, None);
        assert_eq!(sheet.rules[1].layer, Some(0));
    }

    #[test]
    fn container_queries_keep_their_name_and_conditions() {
        let sheet = parse_stylesheet(
            "@container (min-width: 400px) { a { color: red } }\n\
             @container card (width <= 30rem) { b { color: blue } }",
            &base(),
            Origin::Author,
        );
        assert_eq!(sheet.rules.len(), 2);
        let first = sheet.rules[0].container.as_ref().unwrap();
        assert_eq!(first.name, None);
        assert_eq!(first.conditions, vec![MediaCondition::MinWidth(400.0)]);
        let second = sheet.rules[1].container.as_ref().unwrap();
        assert_eq!(second.name.as_deref(), Some("card"));
        assert_eq!(second.conditions, vec![MediaCondition::MaxWidth(480.0)]);
    }

    #[test]
    fn nests_selectors_and_conditional_rules() {
        let css = r#"
            .card {
              padding: 10px;
              & > .title { color: red }
              .body { color: blue; & .leaf { color: green } }
              @media (min-width: 10px) { & .wide { display: block } }
              &.active { border: 0 }
            }
        "#;
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        assert_eq!(sheet.errors, Vec::<String>::new());
        let texts: Vec<&str> = sheet.rules.iter().map(|r| r.selector_text.as_str()).collect();
        assert_eq!(texts, vec![
            ".card",
            ":is(.card) > .title",
            ":is(.card) .body",
            ":is(:is(.card) .body) .leaf",
            ":is(.card) .wide",
            ":is(.card).active",
        ]);
        assert_eq!(sheet.rules[0].declarations[0].value, "10px");
        assert_eq!(sheet.rules[1].declarations[0].value, "red");
        assert_eq!(sheet.rules[3].declarations[0].value, "green");
        assert_eq!(sheet.rules[4].media.len(), 1);
        assert_eq!(sheet.rules[5].declarations[0].name, "border");
    }

    #[test]
    fn nested_selector_lists_expand_each_child() {
        let css = r#"
            .a, .b {
              &.on { width: 10px }
              .x, .y { height: 5px }
              color: red;
              .z { color: blue }
              background: white;
            }
        "#;
        let sheet = parse_stylesheet(css, &base(), Origin::Author);
        assert_eq!(sheet.errors, Vec::<String>::new());
        let texts: Vec<&str> = sheet.rules.iter().map(|r| r.selector_text.as_str()).collect();
        assert_eq!(texts, vec![
            ".a, .b",
            ":is(.a, .b).on",
            ":is(.a, .b) .x, :is(.a, .b) .y",
            ":is(.a, .b) .z",
        ]);
        let parent: Vec<&str> = sheet.rules[0].declarations.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(parent, vec!["color", "background"]);
        assert_eq!(sheet.rules[1].declarations[0].value, "10px");
    }

    #[test]
    fn urls() {
        let u = parse_url_value("url(../img/a.png)", &base()).unwrap();
        assert_eq!(u.to_string(), "https://example.com/img/a.png");
    }
}
