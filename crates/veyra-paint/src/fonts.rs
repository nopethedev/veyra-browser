//! Font loading, shaping and glyph rasterisation.
//!
//! Veyra ships DejaVu fonts so that pages render identically regardless of
//! what the operating system provides. Text is shaped with native HarfBuzz
//! (kerning, ligatures, complex scripts and variable-font axes) and glyphs are
//! rasterised and measured with native FreeType (hinting, metrics and
//! outlines), matching the stack Chromium uses.

use std::collections::HashMap;
use std::ffi::c_char;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use freetype_sys as ft;
use harfbuzz_sys as hb;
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
    /// The decoded sfnt, shared by FreeType and HarfBuzz.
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

/// The bundled DejaVu faces, copied once per process. FreeType and HarfBuzz
/// only read them; they are small (about 2.8 MB for all five) and shared.
fn base_bytes() -> &'static Vec<Arc<Vec<u8>>> {
    static BASE: OnceLock<Vec<Arc<Vec<u8>>>> = OnceLock::new();
    BASE.get_or_init(|| {
        [REGULAR, BOLD, OBLIQUE, SERIF, MONO]
            .iter()
            .map(|b| Arc::new(b.to_vec()))
            .collect()
    })
}

fn ft_tag(s: &[u8; 4]) -> u64 {
    ((s[0] as u64) << 24) | ((s[1] as u64) << 16) | ((s[2] as u64) << 8) | s[3] as u64
}

fn hb_tag(s: &[u8; 4]) -> u32 {
    ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | s[3] as u32
}

/// One FreeType face, kept alive with the bytes it reads from.
struct FtFace {
    face: ft::FT_Face,
    _data: Arc<Vec<u8>>,
}

impl Drop for FtFace {
    fn drop(&mut self) {
        unsafe {
            ft::FT_Done_Face(self.face);
        }
    }
}
unsafe impl Send for FtFace {}

/// FreeType state for one [`FontSystem`]. Every call holds the mutex; faces
/// are created lazily from the font bytes and reused for all sizes.
struct FtState {
    lib: ft::FT_Library,
    faces: HashMap<usize, FtFace>,
    /// Variable-axis tags per face, read once from `FT_Get_MM_Var`.
    axes: HashMap<usize, Vec<u64>>,
    /// Last size/variation prepared on a face, to skip redundant calls.
    prepared: HashMap<usize, (u16, u32)>,
}

impl Drop for FtState {
    fn drop(&mut self) {
        self.faces.clear();
        unsafe {
            ft::FT_Done_FreeType(self.lib);
        }
    }
}
unsafe impl Send for FtState {}

impl FtState {
    fn new() -> Option<FtState> {
        let mut lib: ft::FT_Library = null_mut();
        let err = unsafe { ft::FT_Init_FreeType(&mut lib) };
        if err != 0 || lib.is_null() {
            return None;
        }
        Some(FtState {
            lib,
            faces: HashMap::new(),
            axes: HashMap::new(),
            prepared: HashMap::new(),
        })
    }

    fn ensure_face(&mut self, face_idx: usize, data: &Arc<Vec<u8>>) -> Option<ft::FT_Face> {
        if let Some(entry) = self.faces.get(&face_idx) {
            return Some(entry.face);
        }
        let mut face: ft::FT_Face = null_mut();
        let err = unsafe {
            ft::FT_New_Memory_Face(
                self.lib,
                data.as_ptr(),
                data.len() as ft::FT_Long,
                0,
                &mut face,
            )
        };
        if err != 0 || face.is_null() {
            return None;
        }
        self.faces.insert(
            face_idx,
            FtFace {
                face,
                _data: data.clone(),
            },
        );
        Some(face)
    }

    /// Reads the design-space axes of a variable face, once.
    fn face_axes(&mut self, face_idx: usize, face: ft::FT_Face) -> Vec<u64> {
        if let Some(axes) = self.axes.get(&face_idx) {
            return axes.clone();
        }
        let mut axes = Vec::new();
        let flags = unsafe { (*face).face_flags };
        if flags & ft::FT_FACE_FLAG_MULTIPLE_MASTERS != 0 {
            let mut mm: *mut ft::FT_MM_Var = null_mut();
            if unsafe { ft::FT_Get_MM_Var(face, &mut mm) } == 0 && !mm.is_null() {
                let n = unsafe { (*mm).num_axis } as usize;
                let ptr = unsafe { (*mm).axis };
                for i in 0..n {
                    axes.push(unsafe { (*ptr.add(i)).tag as u64 });
                }
                unsafe {
                    ft::FT_Done_MM_Var(self.lib, mm);
                }
            }
        }
        self.axes.insert(face_idx, axes.clone());
        axes
    }

    /// Sets pixel size (from a 1/64 px key) and variable axes (`wght`, `opsz`)
    /// before loading glyphs or reading metrics.
    fn prepare(&mut self, face_idx: usize, face: ft::FT_Face, weight: u16, size_q: u32) {
        if self.prepared.get(&face_idx) == Some(&(weight, size_q)) {
            return;
        }
        let size = (size_q as f32 / 64.0).max(0.01);
        let char_height = ((size * 64.0).round() as ft::FT_Long).max(1);
        unsafe {
            ft::FT_Set_Char_Size(face, 0, char_height as ft::FT_F26Dot6, 72, 72);
        }
        let axes = self.face_axes(face_idx, face);
        if !axes.is_empty() {
            let mut coords: Vec<ft::FT_Fixed> = Vec::with_capacity(axes.len());
            for tag in &axes {
                // Until we read the defaults below, start from the requested
                // values only for the two axes CSS sets.
                let v = if *tag == ft_tag(b"wght") {
                    weight as f32
                } else if *tag == ft_tag(b"opsz") {
                    size
                } else {
                    f32::NAN
                };
                coords.push(if v.is_nan() { 0 } else { (v * 65536.0).round() as ft::FT_Fixed });
            }
            // Keep the font's default for every axis we do not set.
            let mut mm: *mut ft::FT_MM_Var = null_mut();
            if unsafe { ft::FT_Get_MM_Var(face, &mut mm) } == 0 && !mm.is_null() {
                let ptr = unsafe { (*mm).axis };
                for (i, tag) in axes.iter().enumerate() {
                    if *tag != ft_tag(b"wght") && *tag != ft_tag(b"opsz") {
                        coords[i] = unsafe { (*ptr.add(i)).def };
                    }
                }
                unsafe {
                    ft::FT_Done_MM_Var(self.lib, mm);
                }
            }
            unsafe {
                ft::FT_Set_Var_Design_Coordinates(face, axes.len() as ft::FT_UInt, coords.as_ptr());
            }
        }
        self.prepared.insert(face_idx, (weight, size_q));
    }

    fn char_index(&mut self, face_idx: usize, data: &Arc<Vec<u8>>, ch: char) -> Option<u32> {
        let face = self.ensure_face(face_idx, data)?;
        let gi = unsafe { ft::FT_Get_Char_Index(face, ch as ft::FT_ULong) };
        Some(gi as u32)
    }

    /// Loads one glyph and returns its FreeType hinted advance and its
    /// linear (unhinted) advance in pixels, without rasterising it.
    fn load_advance(
        &mut self,
        face_idx: usize,
        data: &Arc<Vec<u8>>,
        weight: u16,
        size_q: u32,
        glyph_id: u32,
    ) -> Option<(f32, f32)> {
        let face = self.ensure_face(face_idx, data)?;
        self.prepare(face_idx, face, weight, size_q);
        let err = unsafe { ft::FT_Load_Glyph(face, glyph_id as ft::FT_UInt, ft::FT_LOAD_DEFAULT) };
        if err != 0 {
            return None;
        }
        let slot = unsafe { (*face).glyph };
        if slot.is_null() {
            return None;
        }
        let adv = unsafe { (*slot).advance.x as f32 / 64.0 };
        let linear = unsafe { (*slot).linearHoriAdvance as f32 / 65536.0 };
        Some((adv, linear))
    }

    /// Rasterises one glyph with FreeType's normal grayscale hinting.
    fn rasterize(
        &mut self,
        face_idx: usize,
        data: &Arc<Vec<u8>>,
        weight: u16,
        size_q: u32,
        glyph_id: u32,
    ) -> Option<Glyph> {
        let face = self.ensure_face(face_idx, data)?;
        self.prepare(face_idx, face, weight, size_q);
        let err = unsafe { ft::FT_Load_Glyph(face, glyph_id as ft::FT_UInt, ft::FT_LOAD_DEFAULT) };
        if err != 0 {
            return None;
        }
        let slot = unsafe { (*face).glyph };
        if slot.is_null() {
            return None;
        }
        let advance = unsafe { (*slot).advance.x as f32 / 64.0 };
        let err = unsafe { ft::FT_Render_Glyph(slot, ft::FT_RENDER_MODE_NORMAL) };
        if err != 0 {
            return Some(Glyph { width: 0, height: 0, xmin: 0, ymin: 0, advance, bitmap: Vec::new() });
        }
        let bitmap = unsafe { &(*slot).bitmap };
        let width = bitmap.width.max(0) as usize;
        let height = bitmap.rows.max(0) as usize;
        let mut out = Vec::with_capacity(width * height);
        if width > 0 && height > 0 && !bitmap.buffer.is_null() && bitmap.pixel_mode as i32 == ft::FT_PIXEL_MODE_GRAY as i32 {
            let pitch = bitmap.pitch;
            for y in 0..height {
                let row = if pitch >= 0 {
                    unsafe { bitmap.buffer.offset((y as isize) * pitch as isize) }
                } else {
                    unsafe { bitmap.buffer.offset((height as isize - 1 - y as isize) * -(pitch as isize)) }
                };
                let slice = unsafe { std::slice::from_raw_parts(row, width) };
                out.extend_from_slice(slice);
            }
        } else {
            out.resize(width * height, 0);
        }
        let xmin = unsafe { (*slot).bitmap_left };
        let top = unsafe { (*slot).bitmap_top };
        let ymin = top - height as i32;
        Some(Glyph { width, height, xmin, ymin, advance, bitmap: out })
    }
}

/// One HarfBuzz font, kept alive with the bytes its face reads from.
struct HbFont {
    font: *mut hb::hb_font_t,
    _data: Arc<Vec<u8>>,
}

impl Drop for HbFont {
    fn drop(&mut self) {
        unsafe {
            hb::hb_font_destroy(self.font);
        }
    }
}
unsafe impl Send for HbFont {}

/// HarfBuzz state for one [`FontSystem`]: cached fonts per face/variation and
/// one reusable shape buffer (the mutex serialises access).
struct HbState {
    fonts: HashMap<(usize, u16, u32), HbFont>,
    buffer: *mut hb::hb_buffer_t,
}

impl Drop for HbState {
    fn drop(&mut self) {
        self.fonts.clear();
        unsafe {
            hb::hb_buffer_destroy(self.buffer);
        }
    }
}
unsafe impl Send for HbState {}

impl HbState {
    fn new() -> HbState {
        HbState {
            fonts: HashMap::new(),
            buffer: unsafe { hb::hb_buffer_create() },
        }
    }

    fn ensure_font(
        &mut self,
        face_idx: usize,
        data: &Arc<Vec<u8>>,
        weight: u16,
        size_q: u32,
        upem: u32,
    ) -> Option<*mut hb::hb_font_t> {
        let key = (face_idx, weight, size_q);
        if let Some(f) = self.fonts.get(&key) {
            return Some(f.font);
        }
        let font = unsafe {
            let blob = hb::hb_blob_create(
                data.as_ptr() as *const c_char,
                data.len() as u32,
                hb::HB_MEMORY_MODE_READONLY,
                null_mut(),
                None,
            );
            if blob.is_null() {
                return None;
            }
            let face = hb::hb_face_create(blob, 0);
            hb::hb_blob_destroy(blob);
            if face.is_null() {
                return None;
            }
            let font = hb::hb_font_create(face);
            hb::hb_face_destroy(face);
            if font.is_null() {
                return None;
            }
            hb::hb_ot_font_set_funcs(font);
            hb::hb_font_set_scale(font, upem as i32, upem as i32);
            let size = size_q as f32 / 64.0;
            let variations = [
                hb::hb_variation_t { tag: hb_tag(b"wght"), value: weight as f32 },
                hb::hb_variation_t { tag: hb_tag(b"opsz"), value: size },
            ];
            hb::hb_font_set_variations(font, variations.as_ptr(), variations.len() as u32);
            font
        };
        if self.fonts.len() >= 256 {
            self.fonts.clear();
        }
        self.fonts.insert(
            key,
            HbFont {
                font,
                _data: data.clone(),
            },
        );
        Some(font)
    }
}

/// Bounds the per-page caches. A feed that renders an hour of changing text
/// would otherwise keep every rasterised glyph and every resolved family list
/// alive for the lifetime of the tab.
const GLYPH_CACHE_LIMIT: usize = 12_000;
const RESOLVED_LIMIT: usize = 4_096;
const WIDTH_CACHE_LIMIT: usize = 200_000;
const ADVANCE_CACHE_LIMIT: usize = 100_000;

pub struct FontSystem {
    base: &'static Vec<Arc<Vec<u8>>>,
    /// Faces registered from `@font-face` rules, in load order.
    web: RwLock<Vec<WebFace>>,
    /// Resolved face per (family list, weight, italic), so layout does not
    /// re-walk the family list for every measured word.
    resolved: Mutex<HashMap<(String, u16, bool), usize>>,
    /// Rasterised glyph bitmaps keyed by (face/flags, glyph id, 1/64 px size,
    /// weight).
    cache: Mutex<HashMap<(u32, u32, u32, u32), Arc<Glyph>>>,
    /// Measured widths. Layout measures the same words many times per pass
    /// (intrinsic sizes, then the real layout, then every re-layout a script
    /// forces); on IANA's TLD table measuring was 30% of the load.
    widths: Mutex<HashMap<u64, Vec<WidthEntry>>>,
    /// Whether a face's cmap covers a character.
    coverage: Mutex<HashMap<(usize, char), bool>>,
    /// FreeType hinted advances per (face, weight, 1/64 px size, glyph id).
    advances: Mutex<HashMap<(usize, u16, u32, u32), f32>>,
    ft: Mutex<Option<FtState>>,
    hb: Mutex<HbState>,
}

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

/// Raw glyph from HarfBuzz before FreeType's hinted base advance is added.
struct RawGlyph {
    glyph_id: u32,
    cluster: u32,
    /// Shaped advance minus the glyph's own advance, in pixels.
    delta: f32,
    x_offset: f32,
    y_offset: f32,
}

fn size_q64(px: f32) -> u32 {
    ((px.max(0.1)) * 64.0).round().clamp(1.0, 400.0 * 64.0) as u32
}

impl FontSystem {
    pub fn new() -> FontSystem {
        FontSystem {
            base: base_bytes(),
            web: RwLock::new(Vec::new()),
            resolved: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
            widths: Mutex::new(HashMap::new()),
            coverage: Mutex::new(HashMap::new()),
            advances: Mutex::new(HashMap::new()),
            ft: Mutex::new(FtState::new()),
            hb: Mutex::new(HbState::new()),
        }
    }

    fn base_len(&self) -> usize {
        self.base.len()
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
        let family = normalize_family(family);
        if family.is_empty() {
            return false;
        }
        let data = Arc::new(sfnt);
        // Prove FreeType can open the bytes before keeping the face.
        {
            let mut ft_state = self.ft.lock().unwrap();
            let Some(state) = ft_state.as_mut() else { return false };
            let mut face: ft::FT_Face = null_mut();
            let err = unsafe {
                ft::FT_New_Memory_Face(
                    state.lib,
                    data.as_ptr(),
                    data.len() as ft::FT_Long,
                    0,
                    &mut face,
                )
            };
            if err != 0 || face.is_null() {
                return false;
            }
            unsafe {
                ft::FT_Done_Face(face);
            }
        }
        {
            let mut web = self.web.write().unwrap();
            match web.iter_mut().find(|f| f.family == family && f.desc == desc) {
                Some(existing) => {
                    existing.weight = weight;
                    existing.italic = italic;
                    existing.data = data;
                }
                None => web.push(WebFace {
                    family: family.clone(),
                    weight,
                    italic,
                    desc,
                    data,
                }),
            }
        }
        // Face indices may be reused, so every per-index cache starts fresh.
        self.resolved.lock().unwrap().clear();
        self.widths.lock().unwrap().clear();
        self.cache.lock().unwrap().clear();
        self.coverage.lock().unwrap().clear();
        self.advances.lock().unwrap().clear();
        self.reset_native_caches();
        true
    }

    fn reset_native_caches(&self) {
        if let Some(state) = self.ft.lock().unwrap().as_mut() {
            state.faces.clear();
            state.axes.clear();
            state.prepared.clear();
        }
        self.hb.lock().unwrap().fonts.clear();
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
        if idx >= self.base_len() {
            return (false, false);
        }
        let has_bold = idx == 1;
        let has_italic = idx == 2;
        (spec.bold() && !has_bold, spec.italic && !has_italic)
    }

    fn base_data(&self, idx: usize) -> Option<(Arc<Vec<u8>>, f32)> {
        self.base.get(idx).map(|d| (d.clone(), 1.0))
    }

    fn global_data(&self, face: usize) -> Option<(Arc<Vec<u8>>, f32)> {
        if face < self.base_len() {
            return self.base_data(face);
        }
        let web = self.web.read().unwrap();
        let wf = web.get(face - self.base_len())?;
        Some((wf.data.clone(), wf.desc.size_adjust))
    }

    fn has_char_data(&self, face: usize, data: &Arc<Vec<u8>>, ch: char) -> bool {
        if let Some(&hit) = self.coverage.lock().unwrap().get(&(face, ch)) {
            return hit;
        }
        let hit = {
            let mut ft_state = self.ft.lock().unwrap();
            ft_state
                .as_mut()
                .and_then(|s| s.char_index(face, data, ch))
                .is_some_and(|g| g != 0)
        };
        let mut coverage = self.coverage.lock().unwrap();
        if coverage.len() >= 60_000 {
            coverage.clear();
        }
        coverage.insert((face, ch), hit);
        hit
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
            let base = self.base_len();
            let mut fallback = None;
            for (i, face) in segments {
                if fallback.is_none() {
                    fallback = Some(i);
                }
                if face.desc.covers(probe) && self.has_char_data(base + i, &face.data, probe) {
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
                Some(i) => self.base_len() + i,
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

    /// The face that covers `ch`, as an index into the combined face list.
    fn face_for(&self, web: &[WebFace], spec: &FontSpec, ch: char) -> usize {
        if web.is_empty() {
            return self.font_index(spec);
        }
        match self.web_face(web, spec, Some(ch)) {
            Some(i) => self.base_len() + i,
            None => self.base_index(spec),
        }
    }

    /// FreeType char index for a face; `None` when the face cannot be opened.
    fn char_index(&self, face: usize, data: &Arc<Vec<u8>>, ch: char) -> Option<u32> {
        let mut ft_state = self.ft.lock().unwrap();
        ft_state.as_mut()?.char_index(face, data, ch)
    }

    /// A face's hinted advance for one glyph id, cached. This is the base
    /// advance Chromium's FreeType measures with; HarfBuzz's kerning and
    /// ligature positioning is added on top in `shape_segment`.
    fn advance_cached(
        &self,
        face: usize,
        data: &Arc<Vec<u8>>,
        weight: u16,
        size_q: u32,
        glyph_id: u32,
    ) -> f32 {
        let key = (face, weight, size_q, glyph_id);
        if let Some(&adv) = self.advances.lock().unwrap().get(&key) {
            return adv;
        }
        let adv = {
            let mut ft_state = self.ft.lock().unwrap();
            ft_state
                .as_mut()
                .and_then(|s| s.load_advance(face, data, weight, size_q, glyph_id))
                .map(|(a, _)| a)
                .unwrap_or(0.0)
        };
        let mut advances = self.advances.lock().unwrap();
        if advances.len() >= ADVANCE_CACHE_LIMIT {
            advances.clear();
        }
        advances.insert(key, adv);
        adv
    }

    /// Shapes one run drawn by one face. `size` is the used font size in
    /// pixels (after `size-adjust`). Returns HarfBuzz glyphs with FreeType
    /// hinted base advances plus HarfBuzz's GPOS deltas.
    fn raw_shape(
        &self,
        face: usize,
        data: &Arc<Vec<u8>>,
        weight: u16,
        size: f32,
        text: &str,
        rtl: bool,
        letter_spacing: f32,
    ) -> Vec<RawGlyph> {
        if text.is_empty() {
            return Vec::new();
        }
        let size_q = size_q64(size);
        let upem = {
            let mut ft_state = self.ft.lock().unwrap();
            let Some(state) = ft_state.as_mut() else { return Vec::new() };
            let Some(ft_face) = state.ensure_face(face, data) else { return Vec::new() };
            let u = unsafe { (*ft_face).units_per_EM } as u32;
            u.max(1)
        };
        let mut hb_state = self.hb.lock().unwrap();
        let Some(font) = hb_state.ensure_font(face, data, weight, size_q, upem) else {
            return Vec::new();
        };
        let upem_f = upem as f32;
        let mut out = Vec::new();
        unsafe {
            let buf = hb_state.buffer;
            if buf.is_null() {
                return out;
            }
            hb::hb_buffer_clear_contents(buf);
            hb::hb_buffer_add_utf8(
                buf,
                text.as_ptr() as *const c_char,
                text.len() as i32,
                0,
                text.len() as i32,
            );
            hb::hb_buffer_guess_segment_properties(buf);
            hb::hb_buffer_set_direction(
                buf,
                if rtl { hb::HB_DIRECTION_RTL } else { hb::HB_DIRECTION_LTR },
            );
            let mut features = Vec::new();
            if letter_spacing != 0.0 {
                // Browsers turn standard ligatures off under letter-spacing.
                features.push(hb::hb_feature_t {
                    tag: hb_tag(b"liga"),
                    value: 0,
                    start: 0,
                    end: u32::MAX,
                });
                features.push(hb::hb_feature_t {
                    tag: hb_tag(b"clig"),
                    value: 0,
                    start: 0,
                    end: u32::MAX,
                });
            }
            hb::hb_shape(font, buf, features.as_ptr(), features.len() as u32);
            let mut len = 0u32;
            let infos = hb::hb_buffer_get_glyph_infos(buf, &mut len);
            let positions = hb::hb_buffer_get_glyph_positions(buf, &mut len);
            if infos.is_null() || positions.is_null() {
                return out;
            }
            out.reserve(len as usize);
            for i in 0..len as usize {
                let info = &*infos.add(i);
                let pos = &*positions.add(i);
                let gid = info.codepoint;
                let raw_adv = hb::hb_font_get_glyph_h_advance(font, gid) as i64;
                let delta = (pos.x_advance as i64 - raw_adv) as f32 / upem_f * size;
                out.push(RawGlyph {
                    glyph_id: gid,
                    cluster: info.cluster,
                    delta,
                    x_offset: pos.x_offset as f32 / upem_f * size,
                    y_offset: pos.y_offset as f32 / upem_f * size,
                });
            }
        }
        out
    }

    /// Finishes shaped glyphs with FreeType hinted advances and letter spacing.
    /// Chromium's 1x FreeType path grid-fits each shaped glyph advance to a
    /// whole pixel before letter-spacing is added; without this rounding the
    /// fractional GPOS kern (e.g. `Square`'s `r` at 6.66 px) shortens runs by
    /// a fraction and breaks Chromium-matched boxes.
    fn finish_shape(
        &self,
        face: usize,
        data: &Arc<Vec<u8>>,
        weight: u16,
        size: f32,
        letter_spacing: f32,
        raw: Vec<RawGlyph>,
    ) -> Vec<(ShapedGlyph, u32)> {
        let size_q = size_q64(size);
        raw.into_iter()
            .map(|g| {
                let base = self.advance_cached(face, data, weight, size_q, g.glyph_id);
                (
                    ShapedGlyph {
                        face,
                        glyph_id: g.glyph_id,
                        x_advance: (base + g.delta).round() + letter_spacing,
                        x_offset: g.x_offset,
                        y_offset: g.y_offset,
                    },
                    g.cluster,
                )
            })
            .collect()
    }

    /// Shapes a whole run for painting. Handles fallback between faces, so a
    /// ligature across a subset boundary is still split at the right glyphs.
    /// Glyphs are returned in visual order (left to right, positive advances),
    /// including for right-to-left runs.
    pub fn shape_run(&self, text: &str, spec: &FontSpec, rtl: bool) -> Vec<ShapedGlyph> {
        if text.is_empty() {
            return Vec::new();
        }
        let web = self.web.read().unwrap();
        // Split by resolved face (and, for measuring through `measure`, by
        // direction). Painting passes a run that is already one direction.
        let mut segments: Vec<(usize, String)> = Vec::new();
        let mut cur_face = usize::MAX;
        let mut cur = String::new();
        for ch in text.chars() {
            let face = self.face_for(&web, spec, ch);
            if face != cur_face {
                if !cur.is_empty() {
                    segments.push((cur_face, std::mem::take(&mut cur)));
                }
                cur_face = face;
            }
            cur.push(ch);
        }
        if !cur.is_empty() {
            segments.push((cur_face, cur));
        }
        drop(web);
        if rtl {
            segments.reverse();
        }
        let mut out = Vec::new();
        for (face, seg) in segments {
            let Some((data, adjust)) = self.global_data(face) else { continue };
            let size = (spec.size * adjust).max(0.1);
            let raw = self.raw_shape(face, &data, spec.weight, size, &seg, rtl, spec.letter_spacing);
            out.extend(self.finish_shape(face, &data, spec.weight, size, spec.letter_spacing, raw).into_iter().map(|(g, _)| g));
        }
        out
    }

    /// Measures one single-face segment, splitting mixed-direction text the
    /// same way the paint walk does so Arabic inside Latin text shapes right.
    fn measure_run(
        &self,
        face: usize,
        data: &Arc<Vec<u8>>,
        text: &str,
        spec: &FontSpec,
        size: f32,
    ) -> f32 {
        let mut width = 0.0f32;
        let mut start = 0usize;
        let mut cur_rtl: Option<bool> = None;
        for (i, ch) in text.char_indices() {
            let rtl = veyra_layout::bidi::level_for(ch, 0) % 2 == 1;
            match cur_rtl {
                Some(r) if r == rtl => {}
                Some(r) => {
                    let seg = &text[start..i];
                    let raw = self.raw_shape(face, data, spec.weight, size, seg, r, spec.letter_spacing);
                    let shaped = self.finish_shape(face, data, spec.weight, size, spec.letter_spacing, raw);
                    width += shaped.iter().map(|(g, _)| g.x_advance).sum::<f32>();
                    start = i;
                    cur_rtl = Some(rtl);
                }
                None => cur_rtl = Some(rtl),
            }
        }
        if let Some(r) = cur_rtl {
            let seg = &text[start..];
            let raw = self.raw_shape(face, data, spec.weight, size, seg, r, spec.letter_spacing);
            let shaped = self.finish_shape(face, data, spec.weight, size, spec.letter_spacing, raw);
            width += shaped.iter().map(|(g, _)| g.x_advance).sum::<f32>();
        }
        width
    }

    /// Pen advance after each character of `text`, as shaping places it.
    /// Ligature advances land on the first character of their cluster and the
    /// rest of the cluster gets zero. Used by canvas text drawing.
    pub fn shaped_advances(&self, text: &str, spec: &FontSpec) -> Option<Vec<f32>> {
        if text.is_empty() {
            return Some(Vec::new());
        }
        let web = self.web.read().unwrap();
        let mut starts: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        starts.push(text.len());
        let mut out = vec![0.0f32; text.chars().count()];
        let mut cur_face = usize::MAX;
        let mut seg_start = 0usize;
        let mut seg_chars: Vec<char> = Vec::new();
        let flush = |out: &mut Vec<f32>,
                     face: usize,
                     seg: &str,
                     seg_chars: &[char],
                     spec: &FontSpec,
                     base_byte: usize| {
            let Some((data, adjust)) = self.global_data(face) else { return };
            let size = (spec.size * adjust).max(0.1);
            let rtl = seg_chars.first().is_some_and(|c| veyra_layout::bidi::level_for(*c, 0) % 2 == 1);
            let raw = self.raw_shape(face, &data, spec.weight, size, seg, rtl, spec.letter_spacing);
            let shaped = self.finish_shape(face, &data, spec.weight, size, spec.letter_spacing, raw);
            for (g, cluster) in shaped {
                let abs_byte = base_byte + cluster as usize;
                let idx = starts.partition_point(|b| *b <= abs_byte).saturating_sub(1);
                if idx < out.len() {
                    out[idx] += g.x_advance;
                }
            }
        };
        for (byte_i, ch) in text.char_indices() {
            let face = self.face_for(&web, spec, ch);
            if face != cur_face {
                if !seg_chars.is_empty() {
                    let seg: String = seg_chars.iter().collect();
                    flush(&mut out, cur_face, &seg, &seg_chars, spec, seg_start);
                    seg_chars.clear();
                }
                cur_face = face;
                seg_start = byte_i;
            }
            seg_chars.push(ch);
        }
        if !seg_chars.is_empty() {
            let seg: String = seg_chars.iter().collect();
            flush(&mut out, cur_face, &seg, &seg_chars, spec, seg_start);
        }
        // The closure captured `starts` by value above? No: it borrows it; keep
        // the borrow ending here.
        drop(web);
        Some(out)
    }

    /// The shaped glyphs of a run entirely drawn by one downloaded face, in
    /// visual order. `None` means another face is involved.
    pub fn shaped_glyphs(&self, text: &str, spec: &FontSpec) -> Option<Vec<ShapedGlyph>> {
        let web = self.web.read().unwrap();
        if web.is_empty() || text.is_empty() {
            return None;
        }
        let base = self.base_len();
        let mut face = None;
        for ch in text.chars() {
            let f = self.face_for(&web, spec, ch);
            if f < base || face.map(|x| x != f).unwrap_or(false) {
                return None;
            }
            face = Some(f);
        }
        drop(web);
        Some(self.shape_run(text, spec, false))
    }

    /// The shaped glyphs of a run drawn entirely by one embedded face when it
    /// contains an `f` ligature (`ff`, `fi`, `fl`, `ffi`, `ffl`) and no
    /// letter-spacing. Kept for callers that ask for the embedded ligature
    /// path explicitly; painting now uses `shape_run` for every face.
    pub fn embedded_shaped_glyphs(&self, text: &str, spec: &FontSpec) -> Option<Vec<ShapedGlyph>> {
        if !has_f_ligature(text) || spec.letter_spacing != 0.0 {
            return None;
        }
        let web = self.web.read().unwrap();
        let mut face = None;
        for ch in text.chars() {
            let f = self.face_for(&web, spec, ch);
            if f >= self.base_len() || face.is_some_and(|x| x != f) {
                return None;
            }
            face = Some(f);
        }
        drop(web);
        Some(self.shape_run(text, spec, false))
    }

    /// Rasterises one glyph id, from either an embedded or a downloaded face.
    pub fn glyph_by_id(&self, spec: &FontSpec, face: usize, glyph_id: u32) -> Arc<Glyph> {
        let Some((data, adjust)) = self.global_data(face) else {
            return self.glyph(spec, '\u{FFFD}');
        };
        let (fake_bold, fake_italic) = self.synthetic_style(face, spec);
        let px = (spec.size * adjust).max(0.1);
        let size_q = size_q64(px);
        let key = (
            face as u32 | if fake_bold { 0x4000_0000 } else { 0 } | if fake_italic { 0x2000_0000 } else { 0 },
            0x8000_0000 | (glyph_id & 0x7fff_ffff),
            size_q,
            spec.weight as u32,
        );
        if let Some(g) = self.cache.lock().unwrap().get(&key) {
            return g.clone();
        }
        let weight = spec.weight;
        let mut g = {
            let mut ft_state = self.ft.lock().unwrap();
            ft_state
                .as_mut()
                .and_then(|s| s.rasterize(face, &data, weight, size_q, glyph_id))
                .unwrap_or(Glyph {
                    width: 0,
                    height: 0,
                    xmin: 0,
                    ymin: 0,
                    advance: 0.0,
                    bitmap: Vec::new(),
                })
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

    pub fn glyph(&self, spec: &FontSpec, ch: char) -> Arc<Glyph> {
        let web = self.web.read().unwrap();
        let idx = self.face_for(&web, spec, ch);
        drop(web);
        let Some((data, adjust)) = self.global_data(idx) else {
            return Arc::new(Glyph { width: 0, height: 0, xmin: 0, ymin: 0, advance: 0.0, bitmap: Vec::new() });
        };
        let glyph_id = self.char_index(idx, &data, ch).unwrap_or(0);
        let _ = adjust;
        self.glyph_by_id(spec, idx, glyph_id)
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
        self.coverage.lock().unwrap().clear();
        self.advances.lock().unwrap().clear();
        self.web.write().unwrap().clear();
        self.reset_native_caches();
    }

    /// Kerning between two adjacent characters is handled by HarfBuzz when a
    /// run is shaped (`shape_run` / `measure`); this per-pair entry point is
    /// kept for compatibility and reports the shaped adjustment of a pair.
    pub fn kern(&self, spec: &FontSpec, left: char, right: char) -> f32 {
        if spec.letter_spacing != 0.0 {
            return 0.0;
        }
        let mut pair = String::with_capacity(8);
        pair.push(left);
        pair.push(right);
        let widths = self.measure(&left.to_string(), spec)
            + self.measure(&right.to_string(), spec);
        let both = self.measure(&pair, spec);
        both - widths
    }

    /// FreeType face metrics scaled to `spec`'s size.
    fn face_metrics(&self, spec: &FontSpec) -> Option<(f32, f32, f32)> {
        let idx = self.font_index(spec);
        let (data, adjust) = self.global_data(idx)?;
        let mut ft_state = self.ft.lock().unwrap();
        let state = ft_state.as_mut()?;
        let face = state.ensure_face(idx, &data)?;
        let upem = unsafe { (*face).units_per_EM } as f32;
        if upem <= 0.0 {
            return None;
        }
        let asc = unsafe { (*face).ascender } as f32;
        let desc = unsafe { (*face).descender } as f32;
        let height = unsafe { (*face).height } as f32;
        let scale = (spec.size * adjust).max(0.1) / upem;
        let ascent = asc * scale;
        let descent = -desc * scale;
        let line_gap = (height + desc - asc) * scale;
        Some((ascent, descent, line_gap.max(0.0)))
    }

    pub fn ascent_descent(&self, spec: &FontSpec) -> (f32, f32) {
        match self.face_metrics(spec) {
            Some((asc, desc, _)) => (asc, desc),
            None => (spec.size * 0.8, spec.size * 0.2),
        }
    }

    /// The pixel-grid advance painting uses for `ch` when it is drawn from an
    /// embedded face; `None` for a downloaded face.
    pub fn grid_advance(&self, spec: &FontSpec, ch: char) -> Option<f32> {
        let web = self.web.read().unwrap();
        let face = self.face_for(&web, spec, ch);
        drop(web);
        if face >= self.base_len() {
            return None;
        }
        let (data, adjust) = self.base_data(face)?;
        let glyph_id = self.char_index(face, &data, ch)?;
        let size_q = size_q64((spec.size * adjust).max(0.1));
        Some(self.advance_cached(face, &data, 400, size_q, glyph_id))
    }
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

fn has_f_ligature(text: &str) -> bool {
    text.as_bytes().windows(2).any(|w| w[0] == b'f' && matches!(w[1], b'f' | b'i' | b'l'))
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

    fn shape(&self, text: &str, _spec: &FontSpec) -> String {
        // HarfBuzz shapes the original Unicode text at measure and paint time;
        // pre-substituting Arabic presentation forms would stop OpenType
        // joining and ligatures from working.
        text.to_string()
    }

    fn char_widths(&self, spec: &FontSpec) -> Option<(f32, f32)> {
        let idx = self.font_index(spec);
        let (data, adjust) = self.global_data(idx)?;
        let mut ft_state = self.ft.lock().unwrap();
        let state = ft_state.as_mut()?;
        let face = state.ensure_face(idx, &data)?;
        let upem = unsafe { (*face).units_per_EM } as f32;
        if upem <= 0.0 {
            return None;
        }
        let os2 = unsafe { ft::FT_Get_Sfnt_Table(face, ft::FT_SFNT_OS2) as *const ft::TT_OS2 };
        if os2.is_null() {
            return None;
        }
        let avg = unsafe { (*os2).xAvgCharWidth } as f32;
        let bbox = unsafe { (*face).bbox };
        let bbox_w = (bbox.xMax - bbox.xMin) as f32;
        let scale = spec.size * adjust / upem;
        Some((avg * scale, bbox_w * scale))
    }

    fn metrics(&self, spec: &FontSpec) -> FontMetrics {
        match self.face_metrics(spec) {
            Some((ascent, descent, line_gap)) => FontMetrics { ascent, descent, line_gap },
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
        // on its own; a page font usually covers the whole string.
        let mut width = 0.0f32;
        let mut run = String::new();
        let mut run_face = usize::MAX;
        for ch in text.chars() {
            let face = self.face_for(&web, spec, ch);
            if face != run_face {
                if !run.is_empty() {
                    width += self.measure_face_run(&web, &run, run_face, spec, size);
                    run.clear();
                }
                run_face = face;
            }
            run.push(ch);
        }
        if !run.is_empty() {
            width += self.measure_face_run(&web, &run, run_face, spec, size);
        }
        width
    }

    fn measure_face_run(
        &self,
        web: &[WebFace],
        run: &str,
        face: usize,
        spec: &FontSpec,
        size: f32,
    ) -> f32 {
        let base = self.base_len();
        let (data, adjust): (Arc<Vec<u8>>, f32) = if face < base {
            match self.base_data(face) {
                Some(v) => v,
                None => return 0.0,
            }
        } else {
            let Some(wf) = web.get(face - base) else { return 0.0 };
            (wf.data.clone(), wf.desc.size_adjust)
        };
        // `size_adjust` scales the used font size; letter-spacing is in CSS px.
        self.measure_run(face, &data, run, spec, (size * adjust).max(0.1))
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
        let spaced_run = fonts.shape_run("ff", &spaced, false);
        assert_eq!(spaced_run.len(), 2);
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
    fn harfbuzz_joins_arabic_and_keeps_visual_order() {
        let fonts = FontSystem::new();
        let s = spec(16.0);
        // `لا` collapses to one lam-alef glyph, and a right-to-left run is
        // returned in left-to-right draw order.
        let lig = fonts.shape_run("لا", &s, true);
        assert_eq!(lig.len(), 1);
        let word = fonts.shape_run("مرحبا", &s, true);
        assert_eq!(word.len(), 5);
        // HarfBuzz returns the RTL glyphs in visual (left-to-right) order:
        // alef (last logical letter) is drawn first, meem last. These are the
        // DejaVu Sans glyph ids for the joined forms of `مرحبا`.
        assert_eq!(word[0].glyph_id, 5253, "visual order starts at alef");
        assert_eq!(word[4].glyph_id, 5338, "visual order ends at meem");
        for g in &word {
            assert!(!fonts.glyph_by_id(&s, g.face, g.glyph_id).bitmap.is_empty());
        }
    }

    #[test]
    fn kerning_comes_from_harfbuzz() {
        let fonts = FontSystem::new();
        let s = spec(32.0);
        let av = fonts.shape_run("AV", &s, false);
        assert_eq!(av.len(), 2);
        let sum: f32 = av.iter().map(|g| g.x_advance).sum();
        let a = fonts.measure("A", &s);
        let v = fonts.measure("V", &s);
        assert!(sum < a + v, "AV should kern tighter than its parts: {sum} vs {}", a + v);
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
