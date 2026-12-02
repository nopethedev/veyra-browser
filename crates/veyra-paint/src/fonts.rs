//! Font loading, shaping (advance-width based) and glyph rasterisation.
//!
//! Veyra ships DejaVu fonts so that pages render identically regardless of
//! what the operating system provides.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use fontdue::{Font, FontSettings};
use veyra_layout::{FontMetrics, FontSpec, TextMeasure};

const REGULAR: &[u8] = include_bytes!("../../../assets/fonts/DejaVuSans.ttf");
const BOLD: &[u8] = include_bytes!("../../../assets/fonts/DejaVuSans-Bold.ttf");
const OBLIQUE: &[u8] = include_bytes!("../../../assets/fonts/DejaVuSans-Oblique.ttf");
const SERIF: &[u8] = include_bytes!("../../../assets/fonts/DejaVuSerif.ttf");
const MONO: &[u8] = include_bytes!("../../../assets/fonts/DejaVuSansMono.ttf");

#[derive(Debug, Clone)]
pub struct Glyph {
    pub width: usize,
    pub height: usize,
    pub xmin: i32,
    pub ymin: i32,
    pub advance: f32,
    pub bitmap: Vec<u8>,
}

/// A font downloaded from a page's `@font-face` rule.
pub struct WebFace {
    pub family: String,
    pub weight: u16,
    pub italic: bool,
    font: Font,
}

pub struct FontSystem {
    fonts: Vec<Font>,
    /// Faces registered from `@font-face` rules, in load order.
    web: RwLock<Vec<WebFace>>,
    /// Resolved face per (family list, weight, italic), so layout does not
    /// re-walk the family list for every measured word.
    resolved: Mutex<HashMap<(String, u16, bool), usize>>,
    cache: Mutex<HashMap<(u32, u32, u32), Arc<Glyph>>>,
}

impl FontSystem {
    pub fn new() -> FontSystem {
        let load = |bytes: &[u8]| {
            Font::from_bytes(bytes, FontSettings::default()).expect("embedded font must parse")
        };
        FontSystem {
            fonts: vec![load(REGULAR), load(BOLD), load(OBLIQUE), load(SERIF), load(MONO)],
            web: RwLock::new(Vec::new()),
            resolved: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Registers a downloadable font. Accepts WOFF2, WOFF and raw TrueType or
    /// OpenType, which is what `@font-face` sources look like on real sites.
    /// Returns whether the bytes produced a usable face.
    pub fn add_web_font(&self, family: &str, weight: u16, italic: bool, data: &[u8]) -> bool {
        let sfnt = if data.starts_with(b"wOF2") {
            match wuff::decompress_woff2(data) {
                Ok(v) => v,
                Err(_) => return false,
            }
        } else if data.starts_with(b"wOFF") {
            match wuff::decompress_woff1(data) {
                Ok(v) => v,
                Err(_) => return false,
            }
        } else {
            data.to_vec()
        };
        let Ok(font) = Font::from_bytes(sfnt, FontSettings::default()) else {
            return false;
        };
        let family = normalize_family(family);
        if family.is_empty() {
            return false;
        }
        {
            let mut web = self.web.write().unwrap();
            match web.iter_mut().find(|f| {
                f.family == family && f.weight == weight && f.italic == italic
            }) {
                Some(existing) => existing.font = font,
                None => web.push(WebFace { family: family.clone(), weight, italic, font }),
            }
        }
        self.resolved.lock().unwrap().clear();
        true
    }

    /// Number of downloaded faces currently registered.
    pub fn web_font_count(&self) -> usize {
        self.web.read().unwrap().len()
    }

    fn base_index(&self, spec: &FontSpec) -> usize {
        let family = spec.family.to_ascii_lowercase();
        let mono = family.contains("mono") || family.contains("courier") || family.contains("consolas") || family.contains("menlo");
        if mono {
            return 4;
        }
        let generic_serif = family.contains("serif") && !family.contains("sans-serif");
        let generic_sans = family.contains("sans-serif") || family.contains("arial") || family.contains("helvetica");
        if spec.italic {
            if spec.bold() {
                return 1;
            }
            return 2;
        }
        if spec.bold() {
            return 1;
        }
        if generic_serif && !generic_sans {
            return 3;
        }
        0
    }

    /// First downloaded face that matches one of the requested families, best
    /// weight/italic variant first. `ch` is checked so a subset (a Latin-only
    /// WOFF2, or a symbol font) falls back to the embedded fonts for glyphs it
    /// does not cover instead of painting a missing-glyph box.
    fn web_face(&self, web: &[WebFace], spec: &FontSpec, ch: Option<char>) -> Option<usize> {
        for family in spec.family.split(',') {
            let family = normalize_family(family);
            if family.is_empty() {
                continue;
            }
            let mut best: Option<(usize, i32)> = None;
            for (i, face) in web.iter().enumerate() {
                if face.family != family {
                    continue;
                }
                let mut score = (face.weight as i32 - spec.weight as i32).abs();
                if face.italic != spec.italic {
                    score += 1000;
                }
                if best.map(|(_, s)| score < s).unwrap_or(true) {
                    best = Some((i, score));
                }
            }
            if let Some((i, _)) = best {
                if let Some(c) = ch {
                    if web[i].font.lookup_glyph_index(c) == 0 {
                        // The family matched but this face does not cover the
                        // character; the embedded fallback handles it.
                        return None;
                    }
                }
                return Some(i);
            }
        }
        None
    }

    pub fn font_index(&self, spec: &FontSpec) -> usize {
        let key = (spec.family.clone(), spec.weight, spec.italic);
        if let Some(idx) = self.resolved.lock().unwrap().get(&key) {
            return *idx;
        }
        let idx = {
            let web = self.web.read().unwrap();
            match self.web_face(&web, spec, None) {
                Some(i) => self.fonts.len() + i,
                None => self.base_index(spec),
            }
        };
        self.resolved.lock().unwrap().insert(key, idx);
        idx
    }

    /// The face that covers `ch`, as an index into the combined face list.
    fn face_for(&self, web: &[WebFace], spec: &FontSpec, ch: char) -> usize {
        if web.is_empty() {
            return self.font_index(spec);
        }
        match self.web_face(web, spec, Some(ch)) {
            Some(i) => self.fonts.len() + i,
            None => self.base_index(spec),
        }
    }

    pub fn glyph(&self, spec: &FontSpec, ch: char) -> Arc<Glyph> {
        let size_q = ((spec.size.max(1.0)) * 2.0).round().clamp(2.0, 800.0) as u32;
        let web = self.web.read().unwrap();
        let idx = self.face_for(&web, spec, ch) as u32;
        let key = (idx, ch as u32, size_q);
        if let Some(g) = self.cache.lock().unwrap().get(&key) {
            return g.clone();
        }
        let font = if (idx as usize) < self.fonts.len() {
            &self.fonts[idx as usize]
        } else {
            &web[idx as usize - self.fonts.len()].font
        };
        let px = size_q as f32 / 2.0;
        let (metrics, bitmap) = font.rasterize(ch, px);
        let glyph = Arc::new(Glyph {
            width: metrics.width,
            height: metrics.height,
            xmin: metrics.xmin,
            ymin: metrics.ymin,
            advance: metrics.advance_width,
            bitmap,
        });
        drop(web);
        self.cache.lock().unwrap().insert(key, glyph.clone());
        glyph
    }

    pub fn glyph_count(&self) -> usize {
        self.cache.lock().unwrap().len()
    }

    /// Kerning between two adjacent characters, as a browser applies it for
    /// `font-kerning: auto`. Both characters must resolve to the same face;
    /// a face boundary has no pair to look up.
    pub fn kern(&self, spec: &FontSpec, left: char, right: char) -> f32 {
        let web = self.web.read().unwrap();
        let a = self.face_for(&web, spec, left);
        let b = self.face_for(&web, spec, right);
        if a != b {
            return 0.0;
        }
        let base = self.fonts.len();
        let font = if a < base {
            &self.fonts[a]
        } else {
            &web[a - base].font
        };
        kern(font, left, right, spec.size.max(0.1))
    }

    pub fn ascent_descent(&self, spec: &FontSpec) -> (f32, f32) {
        let idx = self.font_index(spec);
        let web = self.web.read().unwrap();
        let font = if idx < self.fonts.len() {
            &self.fonts[idx]
        } else {
            &web[idx - self.fonts.len()].font
        };
        match font.horizontal_line_metrics(spec.size.max(1.0)) {
            Some(m) => (m.ascent, -m.descent),
            None => (spec.size * 0.8, spec.size * 0.2),
        }
    }
}

/// Kerning adjustment for a pair in `font`, in pixels.
fn kern(font: &Font, left: char, right: char, px: f32) -> f32 {
    font.horizontal_kern(left, right, px).unwrap_or(0.0)
}

fn normalize_family(family: &str) -> String {
    family
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_ascii_lowercase()
}

impl Default for FontSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl TextMeasure for FontSystem {
    fn measure(&self, text: &str, spec: &FontSpec) -> f32 {
        // Resolve the face once and only pay for per-character coverage when
        // the page supplied its own font (a subset may lack some glyphs).
        let primary = self.font_index(spec);
        let size = spec.size.max(0.1);
        let web = self.web.read().unwrap();
        let base = self.fonts.len();
        let primary_font = if primary < base { Some(&self.fonts[primary]) } else { None };
        let mut width = 0.0;
        let mut prev: Option<(char, bool)> = None;
        for ch in text.chars() {
            // Embedded faces are hinted system fonts: a browser lays their
            // advances out on the pixel grid (DejaVu's `a` is 9.80px unhinted
            // but 10px as Chromium measures it), and measuring them with the
            // raw floats makes every line ~1% too wide. Downloaded web fonts
            // carry no hinting, so Chromium keeps their advances fractional —
            // rounding those instead inflates every heading by several percent
            // and drags the whole document's layout with it.
            let (font, hinted) = match primary_font {
                Some(f) => (f, true),
                None => {
                    let face = &web[primary - base];
                    if face.font.lookup_glyph_index(ch) != 0 {
                        (&face.font, false)
                    } else {
                        (&self.fonts[self.base_index(spec)], true)
                    }
                }
            };
            let m = font.metrics(ch, size);
            if let Some((p, prev_hinted)) = prev {
                let k = kern(font, p, ch, size);
                width += if hinted && prev_hinted { k.round() } else { k };
            }
            width += (if hinted { m.advance_width.round() } else { m.advance_width })
                + spec.letter_spacing;
            prev = Some((ch, hinted));
        }
        width
    }

    fn shape(&self, text: &str, spec: &FontSpec) -> String {
        // Only shapes when the resolved face can draw the positional forms, so
        // a Latin-only web font never turns Arabic into missing-glyph boxes.
        let idx = self.font_index(spec);
        let web = self.web.read().unwrap();
        let font = if idx < self.fonts.len() {
            &self.fonts[idx]
        } else {
            &web[idx - self.fonts.len()].font
        };
        crate::shape::shape(text, |c| font.lookup_glyph_index(c) != 0)
    }

    fn metrics(&self, spec: &FontSpec) -> FontMetrics {
        let idx = self.font_index(spec);
        let web = self.web.read().unwrap();
        let font = if idx < self.fonts.len() {
            &self.fonts[idx]
        } else {
            &web[idx - self.fonts.len()].font
        };
        match font.horizontal_line_metrics(spec.size.max(0.1)) {
            Some(m) => FontMetrics {
                ascent: m.ascent,
                descent: -m.descent,
                line_gap: m.line_gap,
            },
            None => FontMetrics {
                ascent: spec.size * 0.8,
                descent: spec.size * 0.2,
                line_gap: 0.0,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(size: f32) -> FontSpec {
        FontSpec { family: "DejaVu Sans".into(), size, weight: 400, italic: false, letter_spacing: 0.0 }
    }

    #[test]
    fn measures_and_rasterises() {
        let fonts = FontSystem::new();
        let w = fonts.measure("hello", &spec(16.0));
        assert!(w > 30.0 && w < 60.0, "width {w}");
        let g = fonts.glyph(&spec(16.0), 'A');
        assert!(g.advance > 5.0);
        assert!(!g.bitmap.is_empty());
        let m = fonts.metrics(&spec(16.0));
        assert!(m.ascent > 10.0 && m.descent > 0.0);
    }

    #[test]
    fn web_fonts_keep_fractional_advances() {
        let fonts = FontSystem::new();
        // The same bytes registered as a page font: hinting is a property of
        // the face's origin, not of the glyphs, so the widths must differ.
        assert!(fonts.add_web_font("Fixture Sans", 400, false, REGULAR));
        let mut web = spec(14.0);
        web.family = "Fixture Sans".into();
        let embedded = fonts.measure("Handgloves", &spec(14.0));
        let downloaded = fonts.measure("Handgloves", &web);
        assert!(downloaded < embedded, "downloaded={downloaded} embedded={embedded}");
        assert!(embedded - downloaded > 0.2, "rounding difference vanished");
    }

    #[test]
    fn resolves_families() {
        let fonts = FontSystem::new();
        let mut s = spec(14.0);
        s.family = "monospace".into();
        assert_eq!(fonts.font_index(&s), 4);
        s.family = "serif".into();
        assert_eq!(fonts.font_index(&s), 3);
        s.family = "Inter, sans-serif".into();
        s.weight = 700;
        assert_eq!(fonts.font_index(&s), 1);
    }
}
