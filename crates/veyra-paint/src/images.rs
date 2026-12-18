//! Decoded image storage and sampling.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use veyra_common::{Color, Url};

#[derive(Debug, Clone)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    /// RGBA8, straight alpha.
    pub pixels: Vec<u8>,
    /// CSS size the resource declares for itself. An SVG is rasterised larger
    /// than its declared size so it stays crisp when scaled, so layout must
    /// read these instead of the bitmap dimensions.
    pub intrinsic: Option<(f32, f32)>,
    /// Intrinsic aspect ratio without absolute dimensions (an SVG with only a
    /// `viewBox`). Bitmaps leave this `None`.
    pub ratio: Option<f32>,
}

impl Image {
    pub fn from_rgba(width: usize, height: usize, pixels: Vec<u8>) -> Image {
        Image { width, height, pixels, intrinsic: None, ratio: None }
    }

    /// Size used for layout: the declared intrinsic size when the source has
    /// one, otherwise the bitmap's pixel dimensions.
    pub fn layout_size(&self) -> (f32, f32) {
        self.intrinsic.unwrap_or((self.width as f32, self.height as f32))
    }

    pub fn decode(bytes: &[u8]) -> Option<Image> {
        if crate::svg::looks_like_svg(bytes) {
            return decode_svg(bytes);
        }
        let img = image::load_from_memory(bytes).ok()?;
        let (w, h) = (img.width() as usize, img.height() as usize);
        if w == 0 || h == 0 || w > 12_000 || h > 12_000 {
            return None;
        }
        let rgba = img.to_rgba8();
        Some(Image::from_rgba(w, h, rgba.into_raw()))
    }

    #[inline]
    pub fn sample(&self, x: usize, y: usize) -> Color {
        if x >= self.width || y >= self.height {
            return Color::TRANSPARENT;
        }
        let i = (y * self.width + x) * 4;
        Color::rgba(
            self.pixels[i],
            self.pixels[i + 1],
            self.pixels[i + 2],
            self.pixels[i + 3],
        )
    }

    pub fn sample_bilinear(&self, x: f32, y: f32) -> Color {
        if self.width == 0 || self.height == 0 {
            return Color::TRANSPARENT;
        }
        let x = x.clamp(0.0, (self.width - 1) as f32);
        let y = y.clamp(0.0, (self.height - 1) as f32);
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let c00 = self.sample(x0, y0);
        let c10 = self.sample(x1, y0);
        let c01 = self.sample(x0, y1);
        let c11 = self.sample(x1, y1);
        let top = c00.mix(c10, fx);
        let bottom = c01.mix(c11, fx);
        top.mix(bottom, fy)
    }

    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }
}

/// Rasterises an SVG resource. The bitmap is rendered a few times the
/// declared size (bounded) so icons stay sharp when CSS scales them up; the
/// declared size is kept for layout.
fn decode_svg(bytes: &[u8]) -> Option<Image> {
    let mut text = std::str::from_utf8(bytes).ok()?;
    text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (intrinsic, ratio) = crate::svg::intrinsic_layout(text);
    let (iw, ih) = crate::svg::intrinsic_size(text).unwrap_or((300.0, 150.0));
    if iw <= 0.0 || ih <= 0.0 {
        return None;
    }
    let side = iw.max(ih);
    let scale = (256.0 / side).clamp(1.0, 8.0);
    let width = ((iw * scale).round() as usize).clamp(1, 2048);
    let height = ((ih * scale).round() as usize).clamp(1, 2048);
    if width.saturating_mul(height) > 8_000_000 {
        return None;
    }
    let mut img = crate::svg::render(text, width, height, Color::BLACK)?;
    img.intrinsic = intrinsic;
    img.ratio = ratio;
    Some(img)
}

/// Decoded images a page keeps at once. A feed that scrolls for an hour decodes
/// every image it passes; without a ceiling the cache became the browser's
/// largest allocation by far (a few hundred full-size photos is gigabytes).
const IMAGE_BUDGET_BYTES: usize = 96 * 1024 * 1024;

pub struct ImageCache {
    entries: HashMap<String, Arc<Image>>,
    failures: HashSet<String>,
    bytes: usize,
    budget: usize,
    tick: Cell<u64>,
    used: RefCell<HashMap<String, u64>>,
}

impl Default for ImageCache {
    fn default() -> Self {
        ImageCache::new()
    }
}

impl ImageCache {
    pub fn new() -> ImageCache {
        ImageCache {
            entries: HashMap::new(),
            failures: HashSet::new(),
            bytes: 0,
            budget: IMAGE_BUDGET_BYTES,
            tick: Cell::new(0),
            used: RefCell::new(HashMap::new()),
        }
    }

    pub fn insert(&mut self, key: &str, image: Arc<Image>) {
        if let Some(old) = self.entries.insert(key.to_string(), image.clone()) {
            self.bytes = self.bytes.saturating_sub(old.byte_len());
        }
        self.bytes += image.byte_len();
        let tick = self.tick.get() + 1;
        self.tick.set(tick);
        self.used.borrow_mut().insert(key.to_string(), tick);
        // A failed URL list is also unbounded on a page that keeps swapping
        // image sources; keeping the most recent ones is enough to avoid
        // retrying every relayout.
        if self.failures.len() > 4096 {
            self.failures.clear();
        }
        self.evict_to_budget();
    }

    fn evict_to_budget(&mut self) {
        while self.bytes > self.budget && self.entries.len() > 1 {
            let victim = {
                let used = self.used.borrow();
                self.entries
                    .keys()
                    .min_by_key(|k| used.get(*k).copied().unwrap_or(0))
                    .cloned()
            };
            let Some(victim) = victim else { break };
            if let Some(old) = self.entries.remove(&victim) {
                self.bytes = self.bytes.saturating_sub(old.byte_len());
                if std::env::var_os("VEYRA_DEBUG_IMAGES").is_some() {
                    eprintln!("IMG evict {victim} ({} bytes, cache {} bytes)", old.byte_len(), self.bytes);
                }
            }
            self.used.borrow_mut().remove(&victim);
        }
    }

    /// Decodes and stores an image. Returns false when the format is not
    /// decodable (including SVG, which needs a vector renderer).
    pub fn insert_bytes(&mut self, key: &str, bytes: &[u8]) -> bool {
        match Image::decode(bytes) {
            Some(img) => {
                self.insert(key, Arc::new(img));
                true
            }
            None => {
                self.failures.insert(key.to_string());
                false
            }
        }
    }

    pub fn get(&self, url: &Url) -> Option<Arc<Image>> {
        self.get_str(&url.to_string())
    }

    pub fn get_str(&self, key: &str) -> Option<Arc<Image>> {
        let image = self.entries.get(key)?.clone();
        let tick = self.tick.get() + 1;
        self.tick.set(tick);
        self.used.borrow_mut().insert(key.to_string(), tick);
        Some(image)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.failures.clear();
        self.bytes = 0;
        self.used.borrow_mut().clear();
    }

    pub fn failed(&self, key: &str) -> bool {
        self.failures.contains(key)
    }

    /// Remembers a URL that failed to download or decode so it is not retried
    /// on every relayout.
    pub fn mark_failed(&mut self, key: &str) {
        self.failures.insert(key.to_string());
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_and_scales() {
        let img = Image::from_rgba(2, 2, vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255]);
        assert_eq!(img.sample(0, 0), Color::rgb(255, 0, 0));
        assert_eq!(img.sample(9, 9), Color::TRANSPARENT);
        let mid = img.sample_bilinear(0.5, 0.0);
        assert!(mid.r > 100 && mid.g > 100);
    }

    #[test]
    fn decodes_png() {
        let canvas = crate::canvas::Canvas::new(3, 2);
        let png = canvas.to_png();
        let img = Image::decode(&png).expect("png decodes");
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(img.sample(1, 1), Color::rgb(255, 255, 255));
    }

    #[test]
    fn decodes_svg_into_a_bitmap() {
        let img = Image::decode(
            br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" fill="#0a0"/></svg>"##,
        )
        .expect("svg decodes");
        // A viewBox-only SVG has an intrinsic ratio but no intrinsic
        // dimensions; layout fills its containing block at that ratio.
        assert_eq!((img.intrinsic, img.ratio), (None, Some(1.0)));
        assert!(img.width > 96, "rasterised for crispness: {}", img.width);
        assert!(img.sample(img.width / 2, img.height / 2).g > 100);
    }
}
