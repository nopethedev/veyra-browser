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

/// One glyph of a shaped run: what to rasterise, where it sits relative to the
/// pen, and how far the pen moves after it. Drawing these directly is what
/// lets a ligature (`fi`) paint as its single substituted glyph instead of a
/// missing `i` under the next character.
#[derive(Debug, Clone, Copy)]
pub struct ShapedGlyph {
    /// Index into the combined embedded + downloaded face list.
    pub face: usize,
    pub glyph_id: u32,
    pub x_advance: f32,
    pub x_offset: f32,
    pub y_offset: f32,
}

/// A font downloaded from a page's `@font-face` rule.
pub struct WebFace {
    pub family: String,
    pub weight: u16,
    pub italic: bool,
    /// Descriptor ranges of the `@font-face` rule that registered the face.
    pub desc: FaceDescriptor,
    font: Font,
    /// The decoded sfnt, kept for shaping: fontdue only knows the font's
    /// default instance, while a page's text uses the axes its styles ask for.
    data: Arc<Vec<u8>>,
}

/// What an `@font-face` rule says about the face it loads, beyond its family.
#[derive(Debug, Clone, PartialEq)]
pub struct FaceDescriptor {
    /// Weights the face serves; a static face has `min == max`.
    pub weight_min: u16,
    pub weight_max: u16,
    pub italic: bool,
    /// `unicode-range`, inclusive; empty covers everything.
    pub ranges: Vec<(u32, u32)>,
    /// `size-adjust` factor applied to the used font size.
    pub size_adjust: f32,
}

impl FaceDescriptor {
    pub fn simple(weight: u16, italic: bool) -> FaceDescriptor {
        FaceDescriptor { weight_min: weight, weight_max: weight, italic, ranges: Vec::new(), size_adjust: 1.0 }
    }

    fn covers(&self, ch: char) -> bool {
        let c = ch as u32;
        self.ranges.is_empty() || self.ranges.iter().any(|(a, b)| c >= *a && c <= *b)
    }

    /// Distance from the requested style, CSS Fonts §5.2 simplified: zero
    /// inside the weight range, else the gap to it, and a style mismatch
    /// outranks any weight difference.
    fn score(&self, weight: u16, italic: bool) -> i32 {
        let w = weight as i32;
        let (lo, hi) = (self.weight_min as i32, self.weight_max as i32);
        let mut d = if w < lo { lo - w } else if w > hi { w - hi } else { 0 };
        // Prefer lighter faces for weights below 400 and heavier ones above
        // 500, as the matching algorithm does, by a small tie-break.
        if (w <= 500 && lo > w) || (w > 500 && hi < w) {
            d += 1;
        }
        if self.italic != italic {
            d += 10_000;
        }
        d
    }
}

// Parsed embedded faces, shared by every `FontSystem` on this thread.
//
// Parsing DejaVu copies the tables fontdue needs and costs ~70 MB of
// resident memory per set of five faces, which a browser should pay once per
// process, not once per page: every navigation used to allocate (and, while
// a page's Rc cycle lived, keep) a fresh 70 MB copy.
thread_local! {
    static BASE_FONTS: std::cell::RefCell<Option<Vec<Arc<Font>>>> =
        const { std::cell::RefCell::new(None) };
}

fn base_fonts() -> Vec<Arc<Font>> {
    BASE_FONTS.with(|cell| {
        if let Some(fonts) = cell.borrow().as_ref() {
            return fonts.clone();
        }
        let load = |bytes: &[u8]| {
            Arc::new(
                Font::from_bytes(bytes, FontSettings::default())
                    .expect("embedded font must parse"),
            )
        };
        // Five DejaVu faces take about 115 ms to parse in series, which was
        // three quarters of the cost of loading a one-line page. The parses
        // are independent, so they run on the free cores and the page waits
        // for the slowest one instead of the sum.
        let bytes = [REGULAR, BOLD, OBLIQUE, SERIF, MONO];
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(bytes.len());
        // Hand the faces out largest first: the wall clock is the makespan, so
        // the biggest parse must not be the one that starts last.
        let mut order: Vec<usize> = (0..bytes.len()).collect();
        order.sort_by_key(|i| std::cmp::Reverse(bytes[*i].len()));
        let debug = std::env::var_os("VEYRA_DEBUG_STARTUP").is_some();
        let started = std::time::Instant::now();
        let fonts = if workers > 1 {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<Arc<Font>>>> =
                (0..bytes.len()).map(|_| std::sync::Mutex::new(None)).collect();
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    let order = &order;
                    let next = &next;
                    let slots = &slots;
                    scope.spawn(move || loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(&i) = order.get(k) else { break };
                        let t = std::time::Instant::now();
                        let font = load(bytes[i]);
                        if debug {
                            eprintln!("FONT face={i} bytes={} ms={}", bytes[i].len(), t.elapsed().as_millis());
                        }
                        *slots[i].lock().unwrap() = Some(font);
                    });
                }
            });
            slots
                .into_iter()
                .map(|slot| slot.into_inner().unwrap().expect("embedded font must load"))
                .collect::<Vec<_>>()
        } else {
            bytes.iter().map(|bytes| load(bytes)).collect::<Vec<_>>()
        };
        if debug {
            eprintln!("FONT all faces ready ms={}", started.elapsed().as_millis());
        }
        *cell.borrow_mut() = Some(fonts.clone());
        fonts
    })
}

/// Bounds the per-page caches. A feed that renders an hour of changing text
/// would otherwise keep every rasterised glyph and every resolved family list
/// alive for the lifetime of the tab.
const GLYPH_CACHE_LIMIT: usize = 12_000;
const RESOLVED_LIMIT: usize = 4_096;

pub struct FontSystem {
    fonts: Vec<Arc<Font>>,
    /// Faces registered from `@font-face` rules, in load order.
    web: RwLock<Vec<WebFace>>,
    /// Resolved face per (family list, weight, italic), so layout does not
    /// re-walk the family list for every measured word.
    resolved: Mutex<HashMap<(String, u16, bool), usize>>,
    cache: Mutex<HashMap<(u32, u32, u32), Arc<Glyph>>>,
    /// Compiled rustybuzz shape plans per face and segment properties.
    /// Building a plan walks the font's GSUB/GPOS lookups; doing it for
    /// every measured word was about a seventh of IANA's load time.
    plans: Mutex<HashMap<PlanKey, Arc<rustybuzz::ShapePlan>>>,
    /// Measured widths. Layout measures the same words many times per pass
    /// (intrinsic sizes, then the real layout, then every re-layout a script
    /// forces); on IANA's TLD table measuring was 30% of the load.
    widths: Mutex<HashMap<u64, Vec<WidthEntry>>>,
    /// Parsed rustybuzz faces with their variation coordinates set, per
    /// (face index, weight, size in quarter pixels). Parsing walks the
    /// font's GSUB/GPOS lookups; doing it per shaped run was 7% of a load.
    shape_faces: Mutex<HashMap<(usize, u16, u32), Arc<ShapeFace>>>,
    /// Per embedded face: whether FreeType hints it at whole-pixel sizes.
    embedded_integer_ppem: std::sync::OnceLock<Vec<bool>>,
    /// The embedded faces' bytes as shaping input (`embedded_shaped_glyphs`).
    embedded_bytes: std::sync::OnceLock<Vec<Arc<Vec<u8>>>>,
}

/// A parsed face that borrows its font bytes from the `Arc` it keeps.
struct ShapeFace {
    // Declared before `_data` so it is dropped first.
    face: rustybuzz::Face<'static>,
    _data: Arc<Vec<u8>>,
}

const WIDTH_CACHE_LIMIT: usize = 200_000;

/// One measured width. The map is keyed by a hash and these entries are
/// compared against it, so a cache hit costs no allocation at all: layout
/// measures the same word several times per pass and the old key built two
/// `String`s for every one of those lookups.
struct WidthEntry {
    text: String,
    family: String,
    size_bits: u32,
    weight: u16,
    italic: bool,
    ls_bits: u32,
    width: f32,
}

impl WidthEntry {
    fn matches(&self, text: &str, spec: &FontSpec) -> bool {
        self.size_bits == spec.size.to_bits()
            && self.weight == spec.weight
            && self.italic == spec.italic
            && self.ls_bits == spec.letter_spacing.to_bits()
            && self.family == spec.family
            && self.text == text
    }
}

/// FNV-1a over the text, the family and the numbers that pick a face.
fn width_hash(text: &str, spec: &FontSpec) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    };
    eat(text.as_bytes());
    eat(b"\0");
    eat(spec.family.as_bytes());
    eat(&spec.size.to_bits().to_le_bytes());
    eat(&spec.weight.to_le_bytes());
    eat(&[spec.italic as u8]);
    eat(&spec.letter_spacing.to_bits().to_le_bytes());
    h
}

/// (face index, weight, size in quarter pixels, direction, script tag, language).
type PlanKey = (usize, u16, u32, u8, u32, String);

impl FontSystem {
    pub fn new() -> FontSystem {
        FontSystem {
            fonts: base_fonts(),
            web: RwLock::new(Vec::new()),
            resolved: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
            plans: Mutex::new(HashMap::new()),
            widths: Mutex::new(HashMap::new()),
            shape_faces: Mutex::new(HashMap::new()),
            embedded_integer_ppem: std::sync::OnceLock::new(),
            embedded_bytes: std::sync::OnceLock::new(),
        }
    }

    /// Registers a downloadable font. Accepts WOFF2, WOFF and raw TrueType or
    /// OpenType, which is what `@font-face` sources look like on real sites.
    /// Returns whether the bytes produced a usable face.
    pub fn add_web_font(&self, family: &str, weight: u16, italic: bool, data: &[u8]) -> bool {
        self.add_web_face(family, FaceDescriptor::simple(weight, italic), data)
    }

    /// Registers a downloadable font with its full `@font-face` descriptors.
    /// Faces of one family that differ only in `unicode-range` are separate
    /// segments of one composite font (MDN splits Inter into latin,
    /// latin-extended and cyrillic files with identical weight and style);
    /// they must all stay registered, or the last subset loaded replaces the
    /// one that actually has the Latin letters.
    pub fn add_web_face(&self, family: &str, desc: FaceDescriptor, data: &[u8]) -> bool {
        let weight = desc.weight_min.max(1).min(desc.weight_max.max(1));
        let italic = desc.italic;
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
        let Ok(font) = Font::from_bytes(sfnt.clone(), FontSettings::default()) else {
            return false;
        };
        let family = normalize_family(family);
        if family.is_empty() {
            return false;
        }
        {
            let data = Arc::new(sfnt);
            let mut web = self.web.write().unwrap();
            match web.iter_mut().find(|f| f.family == family && f.desc == desc) {
                Some(existing) => {
                    existing.font = font;
                    existing.data = data;
                }
                None => web.push(WebFace {
                    family: family.clone(),
                    weight,
                    italic,
                    desc,
                    font,
                    data,
                }),
            }
        }
        self.resolved.lock().unwrap().clear();
        self.widths.lock().unwrap().clear();
        true
    }

    /// Number of downloaded faces currently registered.
    pub fn web_font_count(&self) -> usize {
        self.web.read().unwrap().len()
    }

    /// Embedded face for `spec`. Fontconfig matches the family before the
    /// style, so a family without a bold or italic face keeps its regular
    /// face and the style is synthesised (see `synthetic_style`): bold serif
    /// is DejaVu Serif emboldened, not DejaVu Sans Bold, and sans bold italic
    /// is the oblique face emboldened. Switching faces instead measured
    /// `<em><strong>` 18px and bold serif 15px wider than Chromium.
    fn base_index(&self, spec: &FontSpec) -> usize {
        let family = spec.family.to_ascii_lowercase();
        let mono = family.contains("mono") || family.contains("courier") || family.contains("consolas") || family.contains("menlo");
        if mono {
            return 4;
        }
        let generic_serif = family.contains("serif") && !family.contains("sans-serif");
        let generic_sans = family.contains("sans-serif") || family.contains("arial") || family.contains("helvetica");
        if generic_serif && !generic_sans {
            return 3;
        }
        if spec.italic {
            return 2;
        }
        if spec.bold() {
            return 1;
        }
        0
    }

    /// The bold and italic that face `idx` has to fake for `spec`, as
    /// FreeType/Skia do when the matched face lacks them: (embolden, skew).
    /// Only embedded faces are synthesised; downloaded faces are drawn as
    /// declared.
    fn synthetic_style(&self, idx: usize, spec: &FontSpec) -> (bool, bool) {
        if idx >= self.fonts.len() {
            return (false, false);
        }
        let has_bold = idx == 1;
        let has_italic = idx == 2;
        (spec.bold() && !has_bold, spec.italic && !has_italic)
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
            // Style matching picks one set of faces (all segments sharing the
            // best weight/style score); the character then picks a segment.
            let best = web
                .iter()
                .filter(|f| f.family == family)
                .map(|f| f.desc.score(spec.weight, spec.italic))
                .min();
            let Some(best) = best else { continue };
            // Later rules are checked first when unicode ranges overlap.
            let segments = web
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, f)| f.family == family && f.desc.score(spec.weight, spec.italic) == best);
            let probe = ch.unwrap_or('a');
            let mut fallback = None;
            for (i, face) in segments {
                if fallback.is_none() {
                    fallback = Some(i);
                }
                if face.desc.covers(probe) && face.font.lookup_glyph_index(probe) != 0 {
                    return Some(i);
                }
            }
            // No segment of this family draws the character: try the next
            // family (or the embedded fallback) for it.
            if ch.is_some() {
                continue;
            }
            if let Some(i) = fallback {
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
        let mut resolved = self.resolved.lock().unwrap();
        if resolved.len() >= RESOLVED_LIMIT {
            resolved.clear();
        }
        resolved.insert(key, idx);
        idx
    }

    /// The parsed face for web face `face_idx` at `weight` and optical size
    /// `size`, from the cache when it has been parsed before.
    fn shape_face(&self, face_idx: usize, data: &Arc<Vec<u8>>, weight: u16, size: f32) -> Option<Arc<ShapeFace>> {
        use rustybuzz::ttf_parser::Tag;
        let key = (face_idx, weight, (size * 4.0).round() as u32);
        if let Some(f) = self.shape_faces.lock().unwrap().get(&key) {
            return Some(f.clone());
        }
        // SAFETY: the bytes live in the `Arc<Vec<u8>>` stored alongside the
        // face and are never mutated; the face is dropped before them.
        let bytes: &'static [u8] = unsafe { std::slice::from_raw_parts(data.as_ptr(), data.len()) };
        let mut face = rustybuzz::Face::from_slice(bytes, 0)?;
        // `font-optical-sizing: auto` maps opsz to the used size, and the
        // weight axis follows font-weight; other axes keep their default.
        face.set_variations(&[
            rustybuzz::Variation { tag: Tag::from_bytes(b"wght"), value: weight as f32 },
            rustybuzz::Variation { tag: Tag::from_bytes(b"opsz"), value: size },
        ]);
        let f = Arc::new(ShapeFace { face, _data: data.clone() });
        let mut faces = self.shape_faces.lock().unwrap();
        if faces.len() > 256 {
            faces.clear();
        }
        faces.insert(key, f.clone());
        Some(f)
    }

    /// `rustybuzz::shape`, with the plan compiled once per face and segment
    /// properties instead of once per call.
    fn shape_cached(
        &self,
        face_idx: usize,
        rb: &rustybuzz::Face,
        weight: u16,
        size: f32,
        text: &str,
    ) -> rustybuzz::GlyphBuffer {
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(text);
        buf.guess_segment_properties();
        let dir = buf.direction();
        let script = buf.script();
        // `script()` reports an unguessed script (digits, punctuation) as
        // Unknown; the plan `shape` would build sees None.
        let script_opt = (script != rustybuzz::script::UNKNOWN).then_some(script);
        let lang = buf.language();
        let key: PlanKey = (
            face_idx,
            weight,
            (size * 4.0).round() as u32,
            match dir {
                rustybuzz::Direction::LeftToRight => 0,
                rustybuzz::Direction::RightToLeft => 1,
                rustybuzz::Direction::TopToBottom => 2,
                rustybuzz::Direction::BottomToTop => 3,
                rustybuzz::Direction::Invalid => 4,
            },
            u32::from_be_bytes(script.tag().to_bytes()),
            lang.as_ref().map(|l| l.as_str().to_string()).unwrap_or_default(),
        );
        let cached = self.plans.lock().unwrap().get(&key).cloned();
        let plan = match cached {
            Some(p) => p,
            None => {
                let p = Arc::new(rustybuzz::ShapePlan::new(rb, dir, script_opt, lang.as_ref(), &[]));
                let mut plans = self.plans.lock().unwrap();
                if plans.len() > RESOLVED_LIMIT {
                    plans.clear();
                }
                plans.insert(key, p.clone());
                p
            }
        };
        rustybuzz::shape_with_plan(rb, &plan, buf)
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

    /// Pen advance after each character of `text`, as shaping places it, when
    /// the whole run is drawn by one downloaded face. Layout measures such
    /// runs by shaping at the requested weight and optical size, while the
    /// rasteriser only knows the font's default instance; painting with the
    /// default instance's wider advances ran MDN's 24px Inter words into
    /// their spaces ("Resourcesfor Developers"). `None` means the caller
    /// should use the glyphs' own advances.
    pub fn shaped_advances(&self, text: &str, spec: &FontSpec) -> Option<Vec<f32>> {
        let web = self.web.read().unwrap();
        if web.is_empty() || text.is_empty() {
            return None;
        }
        let base = self.fonts.len();
        let mut face = None;
        for ch in text.chars() {
            let f = self.face_for(&web, spec, ch);
            if f < base || face.map(|x| x != f).unwrap_or(false) {
                return None;
            }
            face = Some(f);
        }
        let wf = &web[face? - base];
        let adjust = wf.desc.size_adjust;
        let size = (spec.size * adjust).max(0.1);
        let sf = self.shape_face(face?, &wf.data, spec.weight, size)?;
        let rb = &sf.face;
        let upem = rb.units_per_em() as f32;
        if upem <= 0.0 {
            return None;
        }
        let shaped = self.shape_cached(face?, rb, spec.weight, size, text);
        // Byte offset of each char -> its index, so cluster advances land on
        // the first character of their cluster.
        let starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        let mut out = vec![0.0f32; starts.len()];
        for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            let idx = starts.partition_point(|b| *b < info.cluster as usize).min(out.len().saturating_sub(1));
            out[idx] += hinted_advance(rb, info.glyph_id, pos.x_advance, upem, size);
        }
        for v in out.iter_mut() {
            *v += spec.letter_spacing;
        }
        Some(out)
    }

    /// The shaped glyphs of a run entirely drawn by one downloaded face, in
    /// visual order. `None` means the caller should keep the per-character
    /// embedded-font path. Layout and painting both use rustybuzz here, so a
    /// standard ligature is one glyph in both the advance and the bitmap.
    pub fn shaped_glyphs(&self, text: &str, spec: &FontSpec) -> Option<Vec<ShapedGlyph>> {
        let web = self.web.read().unwrap();
        if web.is_empty() || text.is_empty() {
            return None;
        }
        let base = self.fonts.len();
        let mut face = None;
        for ch in text.chars() {
            let f = self.face_for(&web, spec, ch);
            if f < base || face.map(|x| x != f).unwrap_or(false) {
                return None;
            }
            face = Some(f);
        }
        let face = face?;
        let wf = &web[face - base];
        let size = (spec.size * wf.desc.size_adjust).max(0.1);
        let sf = self.shape_face(face, &wf.data, spec.weight, size)?;
        let rb = &sf.face;
        let upem = rb.units_per_em() as f32;
        if upem <= 0.0 {
            return None;
        }
        let shaped = self.shape_cached(face, rb, spec.weight, size, text);
        let mut out = Vec::with_capacity(shaped.len());
        for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            out.push(ShapedGlyph {
                face,
                glyph_id: info.glyph_id,
                x_advance: hinted_advance(&rb, info.glyph_id, pos.x_advance, upem, size)
                    + spec.letter_spacing,
                x_offset: pos.x_offset as f32 / upem * size,
                // Positive y offsets move the glyph up, away from the baseline.
                y_offset: pos.y_offset as f32 / upem * size,
            });
        }
        Some(out)
    }

    /// Rasterises one glyph id from a shaped downloaded-face run.
    pub fn glyph_by_id(&self, spec: &FontSpec, face: usize, glyph_id: u32) -> Arc<Glyph> {
        let size_q = ((spec.size.max(1.0)) * 2.0).round().clamp(2.0, 800.0) as u32;
        let web = self.web.read().unwrap();
        let base = self.fonts.len();
        if face < base {
            drop(web);
            return self.embedded_glyph_by_id(spec, face, glyph_id, size_q);
        }
        if face - base >= web.len() {
            return self.glyph(spec, '\u{FFFD}');
        }
        let cache_key = (face as u32, 0x8000_0000 | (glyph_id & 0x7fff_ffff), size_q);
        if let Some(g) = self.cache.lock().unwrap().get(&cache_key) {
            return g.clone();
        }
        let wf = &web[face - base];
        let px = size_q as f32 / 2.0 * wf.desc.size_adjust;
        let (metrics, bitmap) = wf.font.rasterize_indexed(glyph_id as u16, px);
        let glyph = Arc::new(Glyph {
            width: metrics.width,
            height: metrics.height,
            xmin: metrics.xmin,
            ymin: metrics.ymin,
            advance: metrics.advance_width,
            bitmap,
        });
        drop(web);
        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= GLYPH_CACHE_LIMIT {
            cache.retain(|_, g| Arc::strong_count(g) > 1);
            if cache.len() >= GLYPH_CACHE_LIMIT {
                cache.clear();
            }
        }
        cache.insert(cache_key, glyph.clone());
        glyph
    }

    /// A glyph id from an embedded face (a ligature from
    /// `embedded_shaped_glyphs`), with the same synthetic bold/oblique the
    /// per-character path applies.
    fn embedded_glyph_by_id(&self, spec: &FontSpec, face: usize, glyph_id: u32, size_q: u32) -> Arc<Glyph> {
        let (fake_bold, fake_italic) = self.synthetic_style(face, spec);
        let key = (
            face as u32 | if fake_bold { 0x4000_0000 } else { 0 } | if fake_italic { 0x2000_0000 } else { 0 },
            0x8000_0000 | (glyph_id & 0x7fff_ffff),
            size_q,
        );
        if let Some(g) = self.cache.lock().unwrap().get(&key) {
            return g.clone();
        }
        let px = size_q as f32 / 2.0;
        let (metrics, bitmap) = self.fonts[face].rasterize_indexed(glyph_id as u16, px);
        let mut g = Glyph {
            width: metrics.width,
            height: metrics.height,
            xmin: metrics.xmin,
            ymin: metrics.ymin,
            advance: metrics.advance_width,
            bitmap,
        };
        if fake_bold {
            g = embolden(g, px);
        }
        if fake_italic {
            g = skew_oblique(g);
        }
        let glyph = Arc::new(g);
        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= GLYPH_CACHE_LIMIT {
            cache.retain(|_, g| Arc::strong_count(g) > 1);
            if cache.len() >= GLYPH_CACHE_LIMIT {
                cache.clear();
            }
        }
        cache.insert(key, glyph.clone());
        glyph
    }

    /// The shaped glyphs of a run drawn entirely by one embedded face, when
    /// it contains an `f` ligature (`ff`, `fi`, `fl`, `ffi`, `ffl`) and no
    /// letter-spacing. Chromium shapes the embedded DejaVu faces with
    /// HarfBuzz, so `ff` is one 11px glyph at 16px, not two 6px `f`s: every
    /// "office" and "different" was a pixel wider than Chromium's. Other runs
    /// keep the per-character path. Layout measures with the same glyphs.
    pub fn embedded_shaped_glyphs(&self, text: &str, spec: &FontSpec) -> Option<Vec<ShapedGlyph>> {
        if !has_f_ligature(text) {
            return None;
        }
        let web = self.web.read().unwrap();
        let mut face = None;
        for ch in text.chars() {
            let f = self.face_for(&web, spec, ch);
            if f >= self.fonts.len() || face.is_some_and(|x| x != f) {
                return None;
            }
            face = Some(f);
        }
        drop(web);
        self.embedded_ligature_run(face?, text, spec)
    }

    fn embedded_ligature_run(&self, face: usize, text: &str, spec: &FontSpec) -> Option<Vec<ShapedGlyph>> {
        if spec.letter_spacing != 0.0 || !has_f_ligature(text) {
            return None;
        }
        let data = self
            .embedded_bytes
            .get_or_init(|| [REGULAR, BOLD, OBLIQUE, SERIF, MONO].iter().map(|d| Arc::new(d.to_vec())).collect())
            .get(face)?
            .clone();
        let size = spec.size.max(0.1);
        let sf = self.shape_face(face, &data, 400, size)?;
        let rb = &sf.face;
        let upem = rb.units_per_em() as f32;
        if upem <= 0.0 {
            return None;
        }
        let integer_ppem = forces_integer_ppem(rb);
        let shaped = self.shape_cached(face, rb, 400, size, text);
        let mut out = Vec::with_capacity(shaped.len());
        for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            let raw = rb.glyph_hor_advance(rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16)).unwrap_or(0) as f32;
            // Embedded faces kern on the pixel grid, as the per-character
            // path does.
            let kern = ((pos.x_advance as f32 - raw) / upem * size).round();
            out.push(ShapedGlyph {
                face,
                glyph_id: info.glyph_id,
                x_advance: freetype_hinted_advance(raw as i64, upem as i64, size, integer_ppem) + kern,
                x_offset: pos.x_offset as f32 / upem * size,
                y_offset: pos.y_offset as f32 / upem * size,
            });
        }
        Some(out)
    }

    pub fn glyph(&self, spec: &FontSpec, ch: char) -> Arc<Glyph> {
        let size_q = ((spec.size.max(1.0)) * 2.0).round().clamp(2.0, 800.0) as u32;
        let web = self.web.read().unwrap();
        let idx = self.face_for(&web, spec, ch) as u32;
        let (fake_bold, fake_italic) = self.synthetic_style(idx as usize, spec);
        let key = (
            idx | if fake_bold { 0x4000_0000 } else { 0 } | if fake_italic { 0x2000_0000 } else { 0 },
            ch as u32,
            size_q,
        );
        if let Some(g) = self.cache.lock().unwrap().get(&key) {
            return g.clone();
        }
        let (font, adjust): (&Font, f32) = if (idx as usize) < self.fonts.len() {
            (&self.fonts[idx as usize], 1.0)
        } else {
            let f = &web[idx as usize - self.fonts.len()];
            (&f.font, f.desc.size_adjust)
        };
        let px = size_q as f32 / 2.0 * adjust;
        let (metrics, bitmap) = font.rasterize(ch, px);
        let mut g = Glyph {
            width: metrics.width,
            height: metrics.height,
            xmin: metrics.xmin,
            ymin: metrics.ymin,
            advance: metrics.advance_width,
            bitmap,
        };
        if fake_bold {
            g = embolden(g, px);
        }
        if fake_italic {
            g = skew_oblique(g);
        }
        let glyph = Arc::new(g);
        drop(web);
        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= GLYPH_CACHE_LIMIT {
            // Glyphs still held by a caller survive; only cache-only entries
            // are dropped, so this never invalidates a glyph in use.
            cache.retain(|_, g| Arc::strong_count(g) > 1);
            if cache.len() >= GLYPH_CACHE_LIMIT {
                cache.clear();
            }
        }
        cache.insert(key, glyph.clone());
        glyph
    }

    pub fn glyph_count(&self) -> usize {
        self.cache.lock().unwrap().len()
    }

    /// Releases the rasterised glyphs and downloaded faces.
    ///
    /// A closed page's font system can still be referenced by a leaked JS
    /// closure; its glyph bitmaps and web-font bytes are the largest thing it
    /// owns, so a finished page drops them explicitly.
    pub fn clear(&self) {
        self.cache.lock().unwrap().clear();
        self.resolved.lock().unwrap().clear();
        self.widths.lock().unwrap().clear();
        self.shape_faces.lock().unwrap().clear();
        self.web.write().unwrap().clear();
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
        let font: &Font = if a < base {
            &self.fonts[a]
        } else {
            &web[a - base].font
        };
        kern(font, left, right, spec.size.max(0.1))
    }

    pub fn ascent_descent(&self, spec: &FontSpec) -> (f32, f32) {
        let idx = self.font_index(spec);
        let web = self.web.read().unwrap();
        let (font, adjust): (&Font, f32) = if idx < self.fonts.len() {
            (&*self.fonts[idx], 1.0)
        } else {
            let f = &web[idx - self.fonts.len()];
            (&f.font, f.desc.size_adjust)
        };
        match font.horizontal_line_metrics((spec.size * adjust).max(1.0)) {
            Some(m) => (m.ascent, -m.descent),
            None => (spec.size * 0.8, spec.size * 0.2),
        }
    }

    /// Width of a run of characters that all resolve to `face`.
    fn measure_run(
        &self,
        web: &[WebFace],
        run: &str,
        face: usize,
        spec: &FontSpec,
        size: f32,
    ) -> f32 {
        let base = self.fonts.len();
        if face >= base {
            let web_face = &web[face - base];
            let adjust = web_face.desc.size_adjust;
            let adjusted;
            let spec = if (adjust - 1.0).abs() > f32::EPSILON {
                adjusted = FontSpec { size: spec.size * adjust, ..spec.clone() };
                &adjusted
            } else {
                spec
            };
            if let Some(w) = self.shape_width(face, &web_face.data, run, spec) {
                return w;
            }
            return run
                .chars()
                .map(|c| web_face.font.metrics(c, size * adjust).advance_width + spec.letter_spacing)
                .sum();
        }
        // Embedded faces are hinted system fonts: a browser lays their
        // advances out on the pixel grid (DejaVu's `a` is 9.80px unhinted but
        // 10px as Chromium measures it), and measuring them with the raw
        // floats makes every line ~1% too wide. Downloadable fonts carry no
        // hinting, so their rendering path above keeps the fractional values.
        if let Some(glyphs) = self.embedded_ligature_run(face, run, spec) {
            return glyphs.iter().map(|g| g.x_advance).sum();
        }
        let font = &self.fonts[face];
        let mut width = 0.0f32;
        let mut prev: Option<char> = None;
        for ch in run.chars() {
            if let Some(p) = prev {
                width += kern(font, p, ch, size).round();
            }
            width += self.embedded_advance(face, ch, size) + spec.letter_spacing;
            prev = Some(ch);
        }
        width
    }

    /// An embedded face's advance for `ch` on the pixel grid, with
    /// FreeType's arithmetic (`freetype_hinted_advance`). Layout and paint
    /// both use this, so glyphs land where the line was measured.
    fn embedded_advance(&self, face: usize, ch: char, size: f32) -> f32 {
        let font = &self.fonts[face];
        let upem = font.units_per_em();
        let raw = font.metrics(ch, upem).advance_width.round() as i64;
        let integer_ppem = *self.embedded_integer_ppem.get_or_init(|| {
            [REGULAR, BOLD, OBLIQUE, SERIF, MONO].iter().map(|d| data_forces_integer_ppem(d)).collect()
        })
        .get(face)
        .unwrap_or(&false);
        freetype_hinted_advance(raw, upem as i64, size, integer_ppem)
    }

    /// The pixel-grid advance painting uses for `ch` when it is drawn from an
    /// embedded face; `None` for a downloaded face.
    pub fn grid_advance(&self, spec: &FontSpec, ch: char) -> Option<f32> {
        let web = self.web.read().unwrap();
        let face = self.face_for(&web, spec, ch);
        drop(web);
        (face < self.fonts.len()).then(|| self.embedded_advance(face, ch, spec.size.max(0.1)))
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

/// Advance width of `text` in a downloaded face, as Chromium lays it out.
///
/// fontdue only measures a font's default instance and only knows the legacy
/// `kern` table, while a page's styles pick a position in the variable font's
/// design space (`font-weight: 440`, or the automatic `opsz` of a 56px
/// heading) and the font kerns through GPOS. Shaping the run applies all
/// three: the axes, the pair adjustments and any ligature. Returns `None` when
/// the bytes do not shape, so the caller can fall back to fontdue.
impl FontSystem {
fn shape_width(&self, face_idx: usize, data: &Arc<Vec<u8>>, text: &str, spec: &FontSpec) -> Option<f32> {
    let size = spec.size.max(0.1);
    let sf = self.shape_face(face_idx, data, spec.weight, size)?;
    let face = &sf.face;
    let upem = face.units_per_em() as f32;
    if upem <= 0.0 {
        return None;
    }
    let glyphs = self.shape_cached(face_idx, face, spec.weight, size, text);
    let mut width = 0.0f32;
    for (info, pos) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()) {
        width += hinted_advance(face, info.glyph_id, pos.x_advance, upem, size);
    }
    Some(width + spec.letter_spacing * text.chars().count() as f32)
}
}

/// One glyph's advance as Chromium lays it out.
///
/// FreeType hints the base advance to a whole pixel at 1x, while GPOS kerning
/// remains fractional. On Assistant 16px that is `T=9`, `h=9`, `i=4`, `s=7`
/// (raw 8.528/8.64/3.872/6.656), and the per-word sums are what Chromium's wrap
/// points are built from. Rounding only the run total, or keeping every
/// advance fractional, made a paragraph 6px narrower and wrapped it one line
/// early.
fn hinted_advance(
    face: &rustybuzz::Face,
    glyph_id: u32,
    shaped_advance: i32,
    upem: f32,
    size: f32,
) -> f32 {
    let raw = face
        .glyph_hor_advance(rustybuzz::ttf_parser::GlyphId(glyph_id as u16))
        .unwrap_or(0) as f32;
    let base = freetype_hinted_advance(raw as i64, upem as i64, size, forces_integer_ppem(face));
    let kern = (shaped_advance as f32 - raw) / upem * size;
    base + kern
}

fn has_f_ligature(text: &str) -> bool {
    text.as_bytes().windows(2).any(|w| w[0] == b'f' && matches!(w[1], b'f' | b'i' | b'l'))
}

/// `head.flags` bit 3: the font asks for integer ppem sizes, so FreeType
/// hints it at the size rounded to whole pixels (DejaVu sets it).
fn forces_integer_ppem(face: &rustybuzz::Face) -> bool {
    let raw = face.raw_face();
    // FreeType rounds the ppem in its TrueType driver only; CFF fonts keep
    // the fractional size whatever their `head` says.
    raw.table(rustybuzz::ttf_parser::Tag::from_bytes(b"glyf")).is_some()
        && raw
            .table(rustybuzz::ttf_parser::Tag::from_bytes(b"head"))
            .and_then(|head| head.get(16..18))
            .is_some_and(|flags| flags[1] & 0x08 != 0)
}

/// The same flag read from a font file's bytes (embedded faces are fontdue
/// fonts without a parsed rustybuzz face).
fn data_forces_integer_ppem(data: &[u8]) -> bool {
    rustybuzz::Face::from_slice(data, 0).is_some_and(|f| forces_integer_ppem(&f))
}

/// FreeType's hinted advance in whole pixels, with its fixed-point steps:
/// the size goes to 26.6 (to whole pixels when the font forces integer
/// ppem), the scale is a rounded 16.16 division, the scaled advance is
/// rounded to 1/64 px and then to a pixel. Rounding the float advance once
/// differs on halves: DejaVu `K` is 10.492 px at 16px, FreeType's 10.5 rounds
/// to 11 as Chromium measures it; at 13.33px (form controls, `small`)
/// Chromium measures DejaVu at 13 ppem, which a float rounding missed on 43 of
/// 368 ASCII glyphs.
fn freetype_hinted_advance(raw: i64, upem: i64, size: f32, integer_ppem: bool) -> f32 {
    if upem <= 0 {
        return 0.0;
    }
    let mut size26 = (size * 64.0).round() as i64;
    if integer_ppem {
        size26 = (size26 + 32) & !63;
    }
    let x_scale = ((size26 << 16) + upem / 2) / upem;
    let adv26 = (raw * x_scale + 0x8000) >> 16;
    ((adv26 + 32) & !63) as f32 / 64.0
}

#[cfg(test)]
mod hinted_advance_tests {
    use super::freetype_hinted_advance;

    #[test]
    fn matches_freetype_rounding_on_dejavu() {
        // DejaVu Sans (upem 2048): K = 1343, M = 1767, F = 1178, i = 569.
        assert_eq!(freetype_hinted_advance(1343, 2048, 16.0, true), 11.0);
        assert_eq!(freetype_hinted_advance(569, 2048, 16.0, true), 4.0);
        assert_eq!(freetype_hinted_advance(1767, 2048, 13.333, true), 11.0);
        assert_eq!(freetype_hinted_advance(1178, 2048, 13.333, true), 7.0);
        // Without integer ppem the fractional size is kept.
        assert_eq!(freetype_hinted_advance(1767, 2048, 13.333, false), 12.0);
    }
}

impl TextMeasure for FontSystem {
    fn measure(&self, text: &str, spec: &FontSpec) -> f32 {
        let hash = width_hash(text, spec);
        {
            let widths = self.widths.lock().unwrap();
            if let Some(bucket) = widths.get(&hash) {
                for entry in bucket {
                    if entry.matches(text, spec) {
                        return entry.width;
                    }
                }
            }
        }
        let w = self.measure_uncached(text, spec);
        let mut widths = self.widths.lock().unwrap();
        if widths.len() >= WIDTH_CACHE_LIMIT {
            widths.clear();
        }
        widths.entry(hash).or_default().push(WidthEntry {
            text: text.to_string(),
            family: spec.family.clone(),
            size_bits: spec.size.to_bits(),
            weight: spec.weight,
            italic: spec.italic,
            ls_bits: spec.letter_spacing.to_bits(),
            width: w,
        });
        w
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

    fn char_widths(&self, spec: &FontSpec) -> Option<(f32, f32)> {
        let idx = self.font_index(spec);
        let web = self.web.read().unwrap();
        let (data, adjust): (&[u8], f32) = if idx < self.fonts.len() {
            ([REGULAR, BOLD, OBLIQUE, SERIF, MONO].get(idx).copied()?, 1.0)
        } else {
            let f = &web[idx - self.fonts.len()];
            (&f.data[..], f.desc.size_adjust)
        };
        let face = rustybuzz::ttf_parser::Face::parse(data, 0).ok()?;
        let os2 = face.raw_face().table(rustybuzz::ttf_parser::Tag::from_bytes(b"OS/2"))?;
        let avg = i16::from_be_bytes([*os2.get(2)?, *os2.get(3)?]) as f32;
        let upem = face.units_per_em() as f32;
        if avg <= 0.0 || upem <= 0.0 {
            return None;
        }
        let bbox = face.global_bounding_box();
        let scale = spec.size * adjust / upem;
        Some((avg * scale, (bbox.x_max as f32 - bbox.x_min as f32) * scale))
    }

    fn metrics(&self, spec: &FontSpec) -> FontMetrics {
        let idx = self.font_index(spec);
        let web = self.web.read().unwrap();
        let (font, adjust): (&Font, f32) = if idx < self.fonts.len() {
            (&*self.fonts[idx], 1.0)
        } else {
            let f = &web[idx - self.fonts.len()];
            (&f.font, f.desc.size_adjust)
        };
        match font.horizontal_line_metrics((spec.size * adjust).max(0.1)) {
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

impl FontSystem {
    fn measure_uncached(&self, text: &str, spec: &FontSpec) -> f32 {
        let web = self.web.read().unwrap();
        let size = spec.size.max(0.1);
        // Split the text into runs by resolved face so each run can be shaped
        // on its own; a page font usually covers the whole string, and the
        // embedded faces keep their independently rounded advances.
        let mut width = 0.0f32;
        let mut run = String::new();
        let mut run_face = usize::MAX;
        for ch in text.chars() {
            let face = self.face_for(&web, spec, ch);
            if face != run_face {
                if !run.is_empty() {
                    width += self.measure_run(&web, &run, run_face, spec, size);
                    run.clear();
                }
                run_face = face;
            }
            run.push(ch);
        }
        if !run.is_empty() {
            width += self.measure_run(&web, &run, run_face, spec, size);
        }
        width
    }
}


/// Synthetic bold, as Skia asks FreeType for it: the outline grows by
/// ppem/24 (`FT_Outline_Embolden`), the advance stays the same. Here the
/// coverage is dilated right and up by that amount, the fractional part
/// weighted, so the glyph keeps its origin and baseline.
fn embolden(g: Glyph, ppem: f32) -> Glyph {
    let strength = (ppem / 24.0).clamp(0.0, 4.0);
    if g.width == 0 || g.height == 0 || strength <= 0.0 {
        return g;
    }
    let reach = strength.ceil() as usize;
    let frac = strength - strength.floor();
    let weight = |d: usize| -> f32 {
        if (d as f32) <= strength.floor() {
            1.0
        } else {
            frac
        }
    };
    let (w, h) = (g.width + reach, g.height + reach);
    // Horizontal pass: each pixel takes the strongest coverage up to `reach`
    // pixels to its left.
    let mut horiz = vec![0f32; g.height * w];
    for y in 0..g.height {
        for x in 0..w {
            let mut v = 0f32;
            for d in 0..=reach {
                if x >= d && x - d < g.width {
                    v = v.max(g.bitmap[y * g.width + x - d] as f32 * weight(d));
                }
            }
            horiz[y * w + x] = v;
        }
    }
    // Vertical pass: rows grow upwards, so the new rows go on top and the
    // bottom edge (and `ymin`) is unchanged.
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut v = 0f32;
            for d in 0..=reach {
                // Output row y corresponds to source row y - reach; a source
                // row below it (larger index) spreads upwards into it.
                let src = y as isize - reach as isize + d as isize;
                if src >= 0 && (src as usize) < g.height {
                    v = v.max(horiz[src as usize * w + x] * weight(d));
                }
            }
            out[y * w + x] = v.round().clamp(0.0, 255.0) as u8;
        }
    }
    Glyph { width: w, height: h, xmin: g.xmin, ymin: g.ymin, advance: g.advance, bitmap: out }
}

/// Synthetic oblique: Skia's fake italic shears by 1/4 (x += y/4 above the
/// baseline), resampled per row with linear weights.
fn skew_oblique(g: Glyph) -> Glyph {
    const SKEW: f32 = 0.25;
    if g.width == 0 || g.height == 0 {
        return g;
    }
    // Height of a row's centre above the baseline, in pixels.
    let rise = |row: usize| g.ymin as f32 + (g.height - 1 - row) as f32 + 0.5;
    let min_shift = SKEW * rise(g.height - 1);
    let max_shift = SKEW * rise(0);
    let base = min_shift.floor();
    let w = g.width + (max_shift - base).ceil() as usize + 1;
    let mut out = vec![0f32; w * g.height];
    for row in 0..g.height {
        let shift = SKEW * rise(row) - base;
        let whole = shift.floor() as usize;
        let f = shift - shift.floor();
        for x in 0..g.width {
            let c = g.bitmap[row * g.width + x] as f32;
            out[row * w + x + whole] += c * (1.0 - f);
            if x + whole + 1 < w {
                out[row * w + x + whole + 1] += c * f;
            }
        }
    }
    Glyph {
        width: w,
        height: g.height,
        xmin: g.xmin + base as i32,
        ymin: g.ymin,
        advance: g.advance,
        bitmap: out.into_iter().map(|v| v.round().clamp(0.0, 255.0) as u8).collect(),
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
    fn missing_styles_are_synthesised_in_the_requested_family() {
        let fonts = FontSystem::new();
        let with = |family: &str, weight: u16, italic: bool| FontSpec {
            family: family.into(),
            size: 16.0,
            weight,
            italic,
            letter_spacing: 0.0,
        };
        let text = "really important";
        // Bold serif keeps DejaVu Serif's advances (Chromium: 131px), and
        // bold italic sans keeps the oblique face's (128px).
        let serif = fonts.measure(text, &with("serif", 400, false));
        assert_eq!(fonts.measure(text, &with("serif", 700, false)), serif);
        assert_eq!(fonts.measure(text, &with("serif", 400, true)), serif);
        let oblique = fonts.measure(text, &with("sans-serif", 400, true));
        assert_eq!(fonts.measure(text, &with("sans-serif", 700, true)), oblique);
        // The faked glyph is drawn heavier (and sheared) but advances the same.
        let plain = fonts.glyph(&with("serif", 400, false), 'H');
        let bold = fonts.glyph(&with("serif", 700, false), 'H');
        let ink = |g: &Glyph| g.bitmap.iter().map(|&v| v as u32).sum::<u32>();
        assert!(ink(&bold) > ink(&plain) * 11 / 10);
        assert_eq!(bold.advance, plain.advance);
        let italic = fonts.glyph(&with("serif", 400, true), 'H');
        assert!(italic.width > plain.width);
    }

    #[test]
    fn web_fonts_use_hinted_base_advances() {
        let fonts = FontSystem::new();
        // Chromium hints base advances to whole pixels for downloaded faces
        // too, so the same bytes must measure almost the same either way; only
        // the fractional GPOS kern may differ from the embedded kern rounding.
        assert!(fonts.add_web_font("Fixture Sans", 400, false, REGULAR));
        let mut web = spec(14.0);
        web.family = "Fixture Sans".into();
        let embedded = fonts.measure("Handgloves", &spec(14.0));
        let downloaded = fonts.measure("Handgloves", &web);
        assert!(
            (downloaded - embedded).abs() < 0.5,
            "downloaded={downloaded} embedded={embedded}"
        );
    }

    #[test]
    fn embedded_faces_use_f_ligatures_and_freetype_advances() {
        // Chromium (HarfBuzz + FreeType) on DejaVu Sans at 16px: `ff` is one
        // 11px glyph, `office` 44px, `K` 11px (10.49 rounds via 1/64 px).
        let fonts = FontSystem::new();
        let s = spec(16.0);
        assert_eq!(fonts.measure("ff", &s), 11.0);
        assert_eq!(fonts.measure("office", &s), 44.0);
        assert_eq!(fonts.measure("K", &s), 11.0);
        let glyphs = fonts.embedded_shaped_glyphs("ff", &s).expect("ligature run");
        assert_eq!(glyphs.len(), 1);
        // Letter-spacing turns ligatures off, as in browsers.
        let mut spaced = spec(16.0);
        spaced.letter_spacing = 1.0;
        assert!(fonts.embedded_shaped_glyphs("ff", &spaced).is_none());
    }

    #[test]
    fn shaped_glyphs_keep_standard_ligatures_as_one_glyph() {
        let fonts = FontSystem::new();
        assert!(fonts.add_web_font("Ligature Fixture", 400, false, REGULAR));
        let mut s = spec(16.0);
        s.family = "Ligature Fixture".into();
        let glyphs = fonts.shaped_glyphs("fi", &s).expect("shaped run");
        assert_eq!(glyphs.len(), 1, "liga should substitute one glyph for fi");
        let g = fonts.glyph_by_id(&s, glyphs[0].face, glyphs[0].glyph_id);
        assert!(!g.bitmap.is_empty(), "ligature glyph should rasterise");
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

    #[test]
    fn generic_families_resolve_to_the_same_faces_as_the_harness_fontconfig() {
        let fonts = FontSystem::new();
        let index = |family: &str| {
            let mut s = spec(16.0);
            s.family = family.into();
            fonts.font_index(&s)
        };
        // 0 = DejaVu Sans, 3 = DejaVu Serif, 4 = DejaVu Sans Mono: the faces
        // artifacts/fonts.conf aliases these requests to for Chromium.
        for family in ["sans-serif", "Arial", "Helvetica", "Times New Roman"] {
            assert_eq!(index(family), 0, "{family}");
        }
        for family in ["serif", "Times New Roman, serif", "Unknown XYZ, serif"] {
            assert_eq!(index(family), 3, "{family}");
        }
        for family in ["monospace", "NoSuchFont, monospace", "Courier New"] {
            assert_eq!(index(family), 4, "{family}");
        }
    }
}
