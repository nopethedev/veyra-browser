//! Text selection geometry over laid-out text fragments.
//!
//! Selection positions are flat character indices into the selectable
//! fragments of a layout tree: fragment 0's characters, then fragment 1's,
//! and so on in paint order. Nothing here touches the DOM or the state; the
//! page passes the fragments it already filtered for `user-select`, disabled
//! controls and hidden content. Rectangles stay in page coordinates, so a
//! scroll offset moves the highlight with the glyphs.

use veyra_common::{Point, Rect};
use veyra_dom::NodeId;
use veyra_layout::{LayoutTree, TextFragment, TextMeasure};
use veyra_paint::FontSystem;

#[derive(Clone, Debug)]
pub struct MapFrag {
    /// Index into `LayoutTree::texts`.
    pub layout_index: usize,
    pub node: Option<NodeId>,
    pub owner: Option<NodeId>,
    pub start: usize,
    pub len: usize,
    pub rect: Rect,
    pub baseline: f32,
    pub rtl: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct CharBox {
    pub frag: usize,
    pub idx: usize,
    pub ch: char,
    pub x0: f32,
    pub x1: f32,
}

/// An active page text selection: flat char boundaries plus the map
/// signature they were made against.
#[derive(Clone, Copy, Debug)]
pub struct PageSelection {
    pub anchor: usize,
    pub focus: usize,
    pub sig: u64,
}

#[derive(Clone, Debug, Default)]
pub struct TextMap {
    pub frags: Vec<MapFrag>,
    pub chars: Vec<CharBox>,
    /// Hash of the fragment sequence (node ids and text), used to notice
    /// when a relayout changed the text under an existing selection.
    pub sig: u64,
}

impl TextMap {
    pub fn is_empty(&self) -> bool {
        self.frags.is_empty()
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }
}

fn mix(h: &mut u64, v: u64) {
    let x = *h;
    *h ^= v
        .wrapping_add(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(x << 6)
        .wrapping_add(x >> 2);
}

/// Builds the character map. `wanted` returns true for fragments that can be
/// selected (the page applies `user-select`, disabled control and content
/// filters there).
pub fn build_map(
    fonts: &FontSystem,
    layout: &LayoutTree,
    wanted: impl Fn(&TextFragment) -> bool,
) -> TextMap {
    let mut map = TextMap::default();
    let mut sig = 0x517c_c1b7_2722_0a95u64;
    for (layout_index, frag) in layout.texts.iter().enumerate() {
        if frag.is_marker || frag.text.is_empty() || !wanted(frag) {
            continue;
        }
        let chars: Vec<char> = frag.text.chars().collect();
        if chars.is_empty() {
            continue;
        }
        let start = map.chars.len();
        let mut prefix = String::new();
        let mut pen = 0.0f32;
        for (idx, ch) in chars.iter().enumerate() {
            prefix.push(*ch);
            let w = TextMeasure::measure(fonts, &prefix, &frag.font);
            let x0 = frag.rect.x + pen;
            let x1 = frag.rect.x + w;
            map.chars.push(CharBox { frag: map.frags.len(), idx, ch: *ch, x0, x1 });
            pen = w;
        }
        mix(&mut sig, frag.node.map(|n| n.0 as u64).unwrap_or(0));
        mix(&mut sig, frag.owner.map(|n| n.0 as u64).unwrap_or(0));
        for ch in &chars {
            mix(&mut sig, *ch as u64);
        }
        map.frags.push(MapFrag {
            layout_index,
            node: frag.node,
            owner: frag.owner,
            start,
            len: chars.len(),
            rect: frag.rect,
            baseline: frag.baseline,
            rtl: frag.rtl,
        });
    }
    map.sig = sig;
    map
}

/// Flat map for an element's own text (contenteditable), restricted to the
/// fragments whose DOM node lies under `root`.
pub fn build_map_under(
    fonts: &FontSystem,
    layout: &LayoutTree,
    doc: &veyra_dom::Document,
    root: NodeId,
) -> TextMap {
    build_map(fonts, layout, |frag| {
        let Some(start) = frag.node.or(frag.owner) else { return false };
        let mut cur = Some(start);
        while let Some(n) = cur {
            if n == root {
                return true;
            }
            cur = doc.parent(n);
        }
        false
    })
}

/// Nearest boundary to `point` on a fragment's line. `clamp` lets a drag
/// beyond the text snap to the closest line instead of ending the selection.
fn nearest_in_line(
    map: &TextMap,
    line_y: f32,
    point_x: f32,
) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32, f32)> = None;
    for (fi, f) in map.frags.iter().enumerate() {
        if (f.rect.y - line_y).abs() > 0.5 {
            continue;
        }
        // Boundaries 0..=len: the character boxes give every prefix x.
        for i in 0..=f.len {
            let x = if i == 0 {
                f.rect.x
            } else {
                map.chars[f.start + i - 1].x1
            };
            let d = (x - point_x).abs();
            let pos = f.start + i;
            // Prefer the earlier boundary on ties inside gaps; favour a
            // fragment that actually contains the point.
            let inside = point_x >= f.rect.x - 0.5 && point_x <= f.rect.x + f.rect.w + 0.5;
            let score = d - if inside { 0.25 } else { 0.0 };
            if best.is_none_or(|(_, _, bd)| score < bd) {
                best = Some((pos, x, score));
            }
            let _ = fi;
        }
    }
    best.map(|(pos, x, _)| (pos, x))
}

/// Boundary x for flat position `pos`, and the line it is on.
pub fn pos_geometry(map: &TextMap, pos: usize) -> Option<(f32, f32, f32)> {
    if map.chars.is_empty() {
        return None;
    }
    let pos = pos.min(map.chars.len());
    if pos < map.chars.len() {
        let c = &map.chars[pos];
        let f = &map.frags[c.frag];
        return Some((c.x0, f.rect.y, f.rect.h));
    }
    let c = map.chars.last().unwrap();
    let f = &map.frags[c.frag];
    Some((c.x1, f.rect.y, f.rect.h))
}

/// Hit test in page coordinates. Returns a flat boundary index.
pub fn hit_test(fonts: &FontSystem, map: &TextMap, point: Point, clamp: bool) -> Option<usize> {
    let _ = fonts;
    if map.frags.is_empty() {
        return None;
    }
    // Pick the line: prefer one whose rect vertically contains the point;
    // otherwise the nearest line when clamping.
    let mut lines: Vec<f32> = Vec::new();
    for f in &map.frags {
        if !lines.iter().any(|y| (*y - f.rect.y).abs() <= 0.5) {
            lines.push(f.rect.y);
        }
    }
    lines.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut chosen: Option<f32> = None;
    for y in &lines {
        let f = map.frags.iter().find(|f| (f.rect.y - *y).abs() <= 0.5)?;
        if point.y >= f.rect.y - 1.0 && point.y <= f.rect.bottom() + 1.0 {
            chosen = Some(*y);
            // Among lines that contain the point, take the first in reading
            // order (a click picks the line it is on).
            break;
        }
    }
    if chosen.is_none() && clamp {
        let mut best = (f32::INFINITY, 0.0f32);
        for y in &lines {
            let f = map.frags.iter().find(|f| (f.rect.y - *y).abs() <= 0.5)?;
            let cy = f.rect.y + f.rect.h * 0.5;
            let d = (point.y - cy).abs();
            if d < best.0 {
                best = (d, *y);
            }
        }
        chosen = Some(best.1);
    }
    let line_y = chosen?;
    nearest_in_line(map, line_y, point.x).map(|(p, _)| p)
}

/// Picks the nearest one of `map`'s fragments to a layout fragment index.
pub fn frag_for_layout(map: &TextMap, layout_index: usize) -> Option<usize> {
    map.frags.iter().position(|f| f.layout_index == layout_index)
}

/// Highlight rectangles for the selection `[a, b)` in page coordinates.
pub fn selection_rects(map: &TextMap, a: usize, b: usize) -> Vec<Rect> {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let n = map.chars.len();
    let (lo, hi) = (lo.min(n), hi.min(n));
    if lo >= hi {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Group selected characters by visual line so a line of several text
    // fragments (inline link, bold word) becomes one continuous highlight
    // with no gaps between the words.
    let mut lines: Vec<(f32, f32, f32, f32, f32)> = Vec::new(); // top, bottom, x0, x1, last_x1
    for f in &map.frags {
        let f_lo = f.start;
        let f_hi = f.start + f.len;
        let s = lo.max(f_lo);
        let e = hi.min(f_hi);
        if s >= e {
            continue;
        }
        let mut x0 = f32::INFINITY;
        let mut x1 = f32::NEG_INFINITY;
        for c in &map.chars[s..e] {
            if c.ch.is_whitespace() {
                continue;
            }
            if c.x0 < x0 {
                x0 = c.x0;
            }
            if c.x1 > x1 {
                x1 = c.x1;
            }
        }
        if !x0.is_finite() || !x1.is_finite() {
            continue;
        }
        let top = f.rect.y;
        let bottom = f.rect.bottom();
        if let Some(l) = lines.iter_mut().find(|l| (l.0 - top).abs() <= 2.0) {
            l.0 = l.0.min(top);
            l.1 = l.1.max(bottom);
            l.2 = l.2.min(x0);
            l.3 = l.3.max(x1);
        } else {
            lines.push((top, bottom, x0, x1, x1));
        }
    }
    for (top, bottom, x0, x1, _) in lines {
        out.push(Rect::new(x0, top, (x1 - x0).max(1.0), (bottom - top).max(1.0)));
    }
    out
}

/// Caret rectangle at flat position `pos` in page coordinates.
pub fn caret_rect(map: &TextMap, pos: usize) -> Option<Rect> {
    let (x, y, h) = pos_geometry(map, pos)?;
    Some(Rect::new(x, y, 1.0, h.max(1.0)))
}

/// Copy text for `[a, b)`. Line breaks separate lines and a space fills a gap
/// between fragments on the same line.
pub fn selection_text(map: &TextMap, a: usize, b: usize) -> String {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let n = map.chars.len();
    let (lo, hi) = (lo.min(n), hi.min(n));
    if lo >= hi {
        return String::new();
    }
    let mut out = String::new();
    let mut prev: Option<&MapFrag> = None;
    for f in &map.frags {
        let s = lo.max(f.start);
        let e = hi.min(f.start + f.len);
        if s >= e {
            continue;
        }
        if let Some(p) = prev {
            if (f.rect.y - p.rect.y).abs() > 0.5 {
                out.push('\n');
            } else if f.rect.x > p.rect.x + p.rect.w + 0.5 {
                out.push(' ');
            }
        }
        for c in &map.chars[s..e] {
            out.push(c.ch);
        }
        prev = Some(f);
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\''
}

/// Double-click range: the word (or whitespace run) around a boundary/char.
pub fn word_range(map: &TextMap, pos: usize) -> (usize, usize) {
    let n = map.chars.len();
    if n == 0 {
        return (0, 0);
    }
    let mut i = pos.min(n.saturating_sub(1));
    if pos >= n {
        i = n - 1;
    }
    // At a boundary between a word and a space, prefer the word side.
    if i + 1 < n {
        let cur = map.chars[i];
        let next = map.chars[i + 1];
        if !is_word_char(cur.ch) && is_word_char(next.ch) && !cur.ch.is_whitespace() {
            i += 1;
        }
    }
    let ch = map.chars[i].ch;
    let word = is_word_char(ch);
    let mut a = i;
    while a > 0 {
        let prev = map.chars[a - 1];
        let same_line = map.frags[prev.frag].rect.y == map.frags[map.chars[i].frag].rect.y;
        if !same_line {
            break;
        }
        if (is_word_char(prev.ch) && word) || (!is_word_char(prev.ch) && !word && prev.ch.is_whitespace() == ch.is_whitespace()) {
            a -= 1;
        } else {
            break;
        }
    }
    let mut b = i + 1;
    while b < n {
        let cur = map.chars[b];
        let same_line = map.frags[cur.frag].rect.y == map.frags[map.chars[i].frag].rect.y;
        if !same_line {
            break;
        }
        if (is_word_char(cur.ch) && word) || (!is_word_char(cur.ch) && !word && cur.ch.is_whitespace() == ch.is_whitespace()) {
            b += 1;
        } else {
            break;
        }
    }
    (a, b)
}

/// Triple-click range: the visual line around a boundary.
pub fn line_range(map: &TextMap, pos: usize) -> (usize, usize) {
    let n = map.chars.len();
    if n == 0 {
        return (0, 0);
    }
    let i = pos.min(n - 1);
    let f = &map.frags[map.chars[i].frag];
    let y = f.rect.y;
    let mut a = usize::MAX;
    let mut b = 0usize;
    for fr in &map.frags {
        if (fr.rect.y - y).abs() <= 0.5 {
            a = a.min(fr.start);
            b = b.max(fr.start + fr.len);
        }
    }
    if a == usize::MAX {
        (0, 0)
    } else {
        (a, b)
    }
}

/// Nearest boundary on a line `delta` lines away from `pos`'s line, keeping
/// the horizontal column when possible.
pub fn move_line(map: &TextMap, pos: usize, delta: i32, keep_x: Option<f32>) -> Option<(usize, f32)> {
    if map.chars.is_empty() {
        return None;
    }
    let n = map.chars.len();
    let p = pos.min(n.saturating_sub(1));
    let frag = &map.frags[map.chars[p].frag];
    let cur_y = frag.rect.y;
    let x = keep_x.unwrap_or_else(|| {
        if pos >= n {
            map.chars[n - 1].x1
        } else {
            map.chars[pos].x0
        }
    });
    let mut lines: Vec<f32> = Vec::new();
    for f in &map.frags {
        if !lines.iter().any(|y| (*y - f.rect.y).abs() <= 0.5) {
            lines.push(f.rect.y);
        }
    }
    lines.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let cur_line = lines.iter().position(|y| (*y - cur_y).abs() <= 0.5)?;
    let target = (cur_line as i32 + delta).clamp(0, lines.len() as i32 - 1) as usize;
    let (p, x) = nearest_in_line(map, lines[target], x)?;
    Some((p, x))
}

/// Start and end of the visual line that contains `pos`.
pub fn line_bounds(map: &TextMap, pos: usize) -> (usize, usize) {
    line_range(map, pos)
}

/// Moves `pos` horizontally by characters, clamped to the map.
pub fn move_horizontal(map: &TextMap, pos: usize, delta: i32) -> usize {
    let n = map.chars.len();
    if delta < 0 {
        pos.saturating_sub((-delta) as usize).min(n)
    } else {
        (pos + delta as usize).min(n)
    }
}

/// Start or end of the word for Ctrl+arrow movement.
pub fn move_word(map: &TextMap, pos: usize, dir: i32) -> usize {
    let n = map.chars.len();
    let mut p = pos.min(n);
    if dir < 0 {
        while p > 0 && !is_word_char(map.chars[p - 1].ch) {
            p -= 1;
        }
        while p > 0 && is_word_char(map.chars[p - 1].ch) {
            p -= 1;
        }
    } else {
        while p < n && !is_word_char(map.chars[p].ch) {
            p += 1;
        }
        while p < n && is_word_char(map.chars[p].ch) {
            p += 1;
        }
    }
    p
}
