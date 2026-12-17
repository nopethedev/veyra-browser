//! A software RGBA rasteriser with anti-aliased rectangles, rounded corners,
//! gradients, images, text glyph blitting and damage diffing.

use std::cell::RefCell;
use std::sync::Arc;

use veyra_common::{Color, Rect};
use veyra_css::values::{gradient_repeat_range, sample_gradient_stops, GradientStop, GradientStyle, RadialShape, RadialSize};

use crate::display_list::{DisplayList, DrawOp, LayerSource};
use crate::fonts::Glyph;
use crate::images::Image;

/// Writes opaque RGBA pixels for a whole span. On x86-64 SSE2 stores 16 bytes
/// at a time; the scalar fallback is shaped so the compiler can vectorise it.
#[inline]
fn fill_span(pixels: &mut [u8], color: Color) {
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("sse2") {
            // SAFETY: SSE2 is present (checked above), and the loop bounds keep
            // the 16-byte stores inside `pixels`.
            unsafe { fill_span_sse2(pixels, color) };
            return;
        }
    }
    let px = [color.r, color.g, color.b, 255];
    for chunk in pixels.chunks_exact_mut(4) {
        chunk.copy_from_slice(&px);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn fill_span_sse2(pixels: &mut [u8], color: Color) {
    use std::arch::x86_64::*;
    let pattern = u32::from_le_bytes([color.r, color.g, color.b, 255]) as i32;
    let value = _mm_set1_epi32(pattern);
    let mut offset = 0;
    while offset + 16 <= pixels.len() {
        _mm_storeu_si128(pixels.as_mut_ptr().add(offset) as *mut __m128i, value);
        offset += 16;
    }
    let px = [color.r, color.g, color.b, 255];
    for chunk in pixels[offset..].chunks_exact_mut(4) {
        chunk.copy_from_slice(&px);
    }
}

#[derive(Debug, Clone)]
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    /// Set on a recording canvas: drawing appends operations here and
    /// `pixels` stays empty (see `display_list`).
    pub rec: Option<Vec<DrawOp>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PaintFrameStats {
    pub rects: u64,
    pub area_px: u64,
    pub overdraw_px: u64,
    pub overdraw_extra_px: u64,
}

struct PaintStatsState {
    active: bool,
    width: usize,
    height: usize,
    words: usize,
    covered: Vec<u64>,
    multi: Vec<u64>,
    rects: u64,
    area_px: u64,
    overdraw_px: u64,
    overdraw_extra_px: u64,
}

impl Default for PaintStatsState {
    fn default() -> Self {
        PaintStatsState {
            active: false,
            width: 0,
            height: 0,
            words: 0,
            covered: Vec::new(),
            multi: Vec::new(),
            rects: 0,
            area_px: 0,
            overdraw_px: 0,
            overdraw_extra_px: 0,
        }
    }
}

thread_local! {
    static PAINT_STATS: RefCell<PaintStatsState> = RefCell::new(PaintStatsState::default());
}

/// Start a new paint frame's counters for a target of `width` x `height`.
pub fn paint_stats_reset(width: usize, height: usize) {
    PAINT_STATS.with(|cell| {
        let mut s = cell.borrow_mut();
        s.active = true;
        s.width = width.max(1);
        s.height = height.max(1);
        s.words = (s.width + 63) / 64;
        let n = s.words * s.height;
        s.covered.clear();
        s.covered.resize(n, 0);
        s.multi.clear();
        s.multi.resize(n, 0);
        s.rects = 0;
        s.area_px = 0;
        s.overdraw_px = 0;
        s.overdraw_extra_px = 0;
    });
}

/// Read and stop the current paint frame's counters.
pub fn paint_stats_take() -> PaintFrameStats {
    PAINT_STATS.with(|cell| {
        let mut s = cell.borrow_mut();
        s.active = false;
        PaintFrameStats {
            rects: s.rects,
            area_px: s.area_px,
            overdraw_px: s.overdraw_px,
            overdraw_extra_px: s.overdraw_extra_px,
        }
    })
}

fn record_painted_rect(
    r: Rect,
    canvas_width: usize,
    canvas_height: usize,
    area: bool,
    overlap: bool,
) {
    if r.w <= 0.0 || r.h <= 0.0 {
        return;
    }
    PAINT_STATS.with(|cell| {
        let mut s = cell.borrow_mut();
        if !s.active {
            return;
        }
        let x0 = r.x.floor().max(0.0).min(s.width as f32) as usize;
        let y0 = r.y.floor().max(0.0).min(s.height as f32) as usize;
        let x1 = r.right().ceil().max(0.0).min(s.width as f32) as usize;
        let y1 = r.bottom().ceil().max(0.0).min(s.height as f32) as usize;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let w = x1 - x0;
        let h = y1 - y0;
        if area {
            s.rects += 1;
            s.area_px += (w * h) as u64;
        }
        if !overlap {
            return;
        }
        // Offscreen layers have their own coordinates: count their area and
        // primitives, but only track overlap on the main viewport target.
        if canvas_width != s.width || canvas_height != s.height {
            return;
        }
        for y in y0..y1 {
            let row = y * s.words;
            let mut x = x0;
            while x < x1 {
                let wi = x >> 6;
                let bit = x & 63;
                let end = ((wi + 1) << 6).min(x1);
                let count = end - x;
                let mask = if count == 64 {
                    u64::MAX
                } else {
                    ((1u64 << count) - 1) << bit
                };
                let idx = row + wi;
                let cur = s.covered[idx];
                let both = cur & mask;
                let multi = s.multi[idx];
                s.overdraw_px += (both & !multi).count_ones() as u64;
                s.overdraw_extra_px += both.count_ones() as u64;
                s.multi[idx] = multi | both;
                s.covered[idx] = cur | mask;
                x = end;
            }
        }
    });
}

/// The parts of `r` outside `k`, as at most four disjoint rects.
fn hole_pieces(r: Rect, k: &Rect) -> Vec<Rect> {
    let i = r.intersection(k);
    if i.is_empty() {
        return vec![r];
    }
    let mut out = Vec::with_capacity(4);
    let (r_bottom, i_bottom) = (r.y + r.h, i.y + i.h);
    if i.y > r.y {
        out.push(Rect::new(r.x, r.y, r.w, i.y - r.y));
    }
    if i_bottom < r_bottom {
        out.push(Rect::new(r.x, i_bottom, r.w, r_bottom - i_bottom));
    }
    if i.x > r.x {
        out.push(Rect::new(r.x, i.y, i.x - r.x, i.h));
    }
    if i.x + i.w < r.x + r.w {
        out.push(Rect::new(i.x + i.w, i.y, r.x + r.w - (i.x + i.w), i.h));
    }
    out
}

impl Canvas {
    #[inline]
    fn track_paint(&self, r: Rect) {
        if self.rec.is_none() {
            record_painted_rect(r, self.width, self.height, true, true);
        }
    }

    #[inline]
    fn track_area(&self, r: Rect) {
        if self.rec.is_none() {
            record_painted_rect(r, self.width, self.height, true, false);
        }
    }

    #[inline]
    fn track_overlap(&self, r: Rect) {
        if self.rec.is_none() {
            record_painted_rect(r, self.width, self.height, false, true);
        }
    }

    pub fn new(width: usize, height: usize) -> Canvas {
        let width = width.max(1);
        let height = height.max(1);
        Canvas {
            width,
            height,
            pixels: vec![255; width * height * 4],
            rec: None,
        }
    }

    /// A canvas that records drawing operations instead of rasterising them.
    /// `opaque` starts it white like `new`; otherwise it starts transparent.
    pub fn recording(width: usize, height: usize, opaque: bool) -> Canvas {
        let mut ops = Vec::new();
        if opaque {
            ops.push(DrawOp::Fill(Color::WHITE));
        }
        Canvas { width: width.max(1), height: height.max(1), pixels: Vec::new(), rec: Some(ops) }
    }

    pub fn is_recording(&self) -> bool {
        self.rec.is_some()
    }

    /// A transparent canvas for an offscreen layer: recording when this one
    /// records, so a layer's contents reach the GPU as operations too.
    pub fn new_layer(&self, width: usize, height: usize) -> Canvas {
        if self.is_recording() {
            Canvas::recording(width, height, false)
        } else {
            Canvas::transparent(width, height)
        }
    }

    /// The operations a recording canvas collected.
    pub fn into_display_list(self) -> DisplayList {
        DisplayList { width: self.width, height: self.height, ops: self.rec.unwrap_or_default() }
    }

    /// This canvas's contents as a layer source: its operations when it
    /// records, otherwise a copy of its pixels.
    fn layer_source(&self) -> LayerSource {
        match &self.rec {
            Some(ops) => LayerSource::List(Arc::new(DisplayList { width: self.width, height: self.height, ops: ops.clone() })),
            None => LayerSource::Pixels(Arc::new(Image::from_rgba(self.width, self.height, self.pixels.clone()))),
        }
    }

    /// Draws a shared image; a recording canvas keeps a handle instead of
    /// copying the pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_shared(&mut self, img: &Arc<Image>, dst: Rect, clip: Rect, radius: f32, opacity: f32, smooth: bool) {
        if let Some(ops) = self.rec.as_mut() {
            if dst.intersection(&clip).is_empty() || img.width == 0 || img.height == 0 || opacity <= 0.0 {
                return;
            }
            let radius = radius.min(dst.w / 2.0).min(dst.h / 2.0);
            ops.push(DrawOp::Image { image: img.clone(), dst, clip, radius, opacity, smooth });
            return;
        }
        // A large image drawn at a size other than its own is resampled per
        // pixel on every paint; scrolling a product grid re-ran the bilinear
        // filter for every visible image on every frame (Dawn: 7-19 ms each).
        // Keep the resampled pixels for that size and sub-pixel phase.
        if smooth && dst.w * dst.h >= 4096.0 && dst.w <= 4096.0 && dst.h <= 4096.0 {
            if let Some(grid) = scaled_grid(img, dst) {
                self.draw_scaled_grid(&grid, dst, clip, radius, opacity);
                return;
            }
        }
        self.draw_image(img, dst, clip, radius, opacity, smooth);
    }

    fn draw_scaled_grid(&mut self, grid: &ScaledGrid, dst: Rect, clip: Rect, radius: f32, opacity: f32) {
        let area = dst.intersection(&clip);
        if area.is_empty() {
            return;
        }
        self.track_paint(area);
        let radius = radius.min(dst.w / 2.0).min(dst.h / 2.0);
        let (ox, oy) = (dst.x.floor() as i32, dst.y.floor() as i32);
        for y in (area.y.floor() as i32)..(area.bottom().ceil() as i32) {
            let j = (y - oy) as usize;
            if j >= grid.h {
                continue;
            }
            for x in (area.x.floor() as i32)..(area.right().ceil() as i32) {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                if px < area.x || px > area.right() || py < area.y || py > area.bottom() {
                    continue;
                }
                let i = (x - ox) as usize;
                if i >= grid.w {
                    continue;
                }
                let cov = if radius > 0.5 {
                    let d = rounded_sdf(px, py, dst, radius);
                    (0.5 - d).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                if cov <= 0.0 {
                    continue;
                }
                let color = grid.pixels[j * grid.w + i];
                if color.a > 0 {
                    self.blend(x, y, color, cov * opacity);
                }
            }
        }
    }

    /// Draws a shared glyph at integer pixel position `(x, y)`.
    pub fn draw_glyph(&mut self, g: &Arc<Glyph>, x: i32, y: i32, color: Color, clip: Rect, opacity: f32) {
        if let Some(ops) = self.rec.as_mut() {
            if g.width == 0 || g.height == 0 || color.a == 0 || opacity <= 0.0 {
                return;
            }
            let gx1 = x.saturating_add(g.width as i32);
            let gy1 = y.saturating_add(g.height as i32);
            if gx1 <= clip.x as i32 || x >= clip.right() as i32 || gy1 <= clip.y as i32 || y >= clip.bottom() as i32 {
                return;
            }
            ops.push(DrawOp::Glyph { glyph: g.clone(), x, y, color, clip, opacity });
            return;
        }
        self.blit_glyph(&g.bitmap, g.width, g.height, x, y, color, clip, opacity);
    }

    pub fn transparent(width: usize, height: usize) -> Canvas {
        let width = width.max(1);
        let height = height.max(1);
        Canvas {
            width,
            height,
            pixels: vec![0; width * height * 4],
            rec: None,
        }
    }

    pub fn fill(&mut self, color: Color) {
        if let Some(ops) = self.rec.as_mut() {
            ops.clear();
            ops.push(DrawOp::Fill(color));
            return;
        }
        self.track_paint(self.bounds());
        if color.a == 255 {
            fill_span(&mut self.pixels, color);
            return;
        }
        for px in self.pixels.chunks_exact_mut(4) {
            px[0] = color.r;
            px[1] = color.g;
            px[2] = color.b;
            px[3] = color.a;
        }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0.0, 0.0, self.width as f32, self.height as f32)
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, color: Color, coverage: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        if let Some(ops) = self.rec.as_mut() {
            let a = (color.a as f32 * coverage.clamp(0.0, 1.0)).round() as u8;
            if a > 0 {
                let c = Color::rgba(color.r, color.g, color.b, a);
                ops.push(DrawOp::Rect { r: Rect::new(x as f32, y as f32, 1.0, 1.0), color: c });
            }
            return;
        }
        let a = (color.a as f32 / 255.0) * coverage.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let idx = (y as usize * self.width + x as usize) * 4;
        // Opaque source over an opaque pixel: the overwhelmingly common case
        // while scrolling a page (backgrounds, borders, glyph interiors). The
        // general path below divides by the resulting alpha, which is exactly
        // 1 here; skipping it is bit-identical and avoids three divisions.
        if color.a == 255 && self.pixels[idx + 3] == 255 {
            if a >= 1.0 {
                self.pixels[idx] = color.r;
                self.pixels[idx + 1] = color.g;
                self.pixels[idx + 2] = color.b;
                return;
            }
            let inv = 1.0 - a;
            let px = &mut self.pixels[idx..idx + 3];
            for (k, src) in [color.r, color.g, color.b].into_iter().enumerate() {
                let s = src as f32 / 255.0;
                let d = px[k] as f32 / 255.0;
                px[k] = ((s * a + d * inv) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            return;
        }
        let dst_a = self.pixels[idx + 3] as f32 / 255.0;
        let out_a = a + dst_a * (1.0 - a);
        if out_a <= 0.0 {
            self.pixels[idx] = 0;
            self.pixels[idx + 1] = 0;
            self.pixels[idx + 2] = 0;
            self.pixels[idx + 3] = 0;
            return;
        }
        for (k, src) in [color.r, color.g, color.b].iter().enumerate() {
            let s = *src as f32 / 255.0;
            let d = self.pixels[idx + k] as f32 / 255.0;
            let out = (s * a + d * dst_a * (1.0 - a)) / out_a;
            self.pixels[idx + k] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        self.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    #[inline]
    pub fn get(&self, x: usize, y: usize) -> Color {
        if x >= self.width || y >= self.height || self.rec.is_some() {
            return Color::TRANSPARENT;
        }
        let i = (y * self.width + x) * 4;
        Color::rgba(self.pixels[i], self.pixels[i + 1], self.pixels[i + 2], self.pixels[i + 3])
    }

    #[inline]
    fn coverage_rect(&self, r: Rect) -> (i32, i32, i32, i32) {
        (
            r.x.floor() as i32,
            r.y.floor() as i32,
            r.right().ceil() as i32,
            r.bottom().ceil() as i32,
        )
    }

    pub fn fill_rect(&mut self, r: Rect, color: Color, clip: Rect) {
        let r = r.intersection(&clip);
        if r.is_empty() || color.a == 0 {
            return;
        }
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::Rect { r, color });
            return;
        }
        self.track_paint(r);
        let (x0, y0, x1, y1) = self.coverage_rect(r);
        for y in y0..y1 {
            let py = Rect::new(r.x, y as f32, r.w, 1.0);
            let cov_y = overlap(py.y, py.bottom(), y as f32, y as f32 + 1.0);
            if cov_y <= 0.0 {
                continue;
            }
            // Backgrounds and borders are opaque axis-aligned boxes. Their
            // fully covered middle span can be one hardware-accelerated store
            // per 16 bytes instead of two float coverage checks and an alpha
            // blend per pixel; only the fractional edges need the slow path.
            if color.a == 255 && cov_y >= 1.0 {
                let solid_start = (py.x.ceil() as i32).max(x0);
                let solid_end = (py.right().floor() as i32).min(x1);
                for x in x0..solid_start {
                    let cov_x = overlap(py.x, py.right(), x as f32, x as f32 + 1.0);
                    if cov_x > 0.0 {
                        self.blend(x, y, color, cov_x);
                    }
                }
                if solid_start < solid_end {
                    let start = (y as usize * self.width + solid_start as usize) * 4;
                    let end = (y as usize * self.width + solid_end as usize) * 4;
                    fill_span(&mut self.pixels[start..end], color);
                }
                for x in solid_end..x1 {
                    let cov_x = overlap(py.x, py.right(), x as f32, x as f32 + 1.0);
                    if cov_x > 0.0 {
                        self.blend(x, y, color, cov_x);
                    }
                }
                continue;
            }
            for x in x0..x1 {
                let cov_x = overlap(py.x, py.right(), x as f32, x as f32 + 1.0);
                if cov_x <= 0.0 {
                    continue;
                }
                self.blend(x, y, color, cov_x * cov_y);
            }
        }
    }

    pub fn fill_round_rect(&mut self, r: Rect, radius: f32, color: Color, clip: Rect) {
        if radius <= 0.5 {
            self.fill_rect(r, color, clip);
            return;
        }
        let area = r.intersection(&clip);
        if area.is_empty() || color.a == 0 {
            return;
        }
        // Geometry comes from the box, not from its intersection with the
        // clip: anti-aliasing must not change because only part of a box is
        // being repainted, or an incremental repaint of a band would show a
        // different edge than a full repaint.
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::RoundRect { r, radius, color, clip });
            return;
        }
        self.track_paint(area);
        let rect = r;
        let (x0, y0, x1, y1) = self.coverage_rect(area);
        // Only the four corner squares can have fractional coverage. Most of a
        // rounded box (a card, a button, a panel) is one solid span, and the
        // signed-distance field costs a square root and several multiplies per
        // pixel, which made a page of rounded cards dominate paint time.
        let inner_x0 = (rect.x + radius).floor() as i32;
        let inner_x1 = (rect.right() - radius).ceil() as i32;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let solid_row = py >= rect.y + radius && py <= rect.bottom() - radius;
            if solid_row {
                let solid_end = inner_x1.clamp(x0, x1);
                for x in x0..inner_x0.clamp(x0, x1) {
                    let d = rounded_sdf(x as f32 + 0.5, py, rect, radius);
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.blend(x, y, color, cov);
                    }
                }
                if solid_end > inner_x0.max(x0) {
                    for x in inner_x0.max(x0)..solid_end {
                        self.blend(x, y, color, 1.0);
                    }
                }
                for x in solid_end..x1 {
                    let d = rounded_sdf(x as f32 + 0.5, py, rect, radius);
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.blend(x, y, color, cov);
                    }
                }
                continue;
            }
            for x in x0..x1 {
                let d = rounded_sdf(x as f32 + 0.5, py, rect, radius);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, color, cov);
                }
            }
        }
    }

    /// Fills a rounded box and strokes its rounded border in one pass for an
    /// opaque background and opaque solid border. A pixel the border covers
    /// fully is written once (border colour) instead of painting the background
    /// and covering it. Partial border pixels keep the usual background then
    /// border blend, so antialias pixels stay identical.
    pub fn fill_round_rect_with_border(
        &mut self,
        r: Rect,
        radius: f32,
        color: Color,
        width: f32,
        border_color: Color,
        clip: Rect,
    ) {
        if width <= 0.0 || border_color.a == 0 {
            self.fill_round_rect(r, radius, color, clip);
            return;
        }
        let area = r.intersection(&clip);
        if area.is_empty() || color.a == 0 {
            return;
        }
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::RoundRect { r, radius, color, clip });
            ops.push(DrawOp::StrokeRoundRect { r, radius, width, color: border_color, clip });
            return;
        }
        // Paint each clipped piece once as background plus border. The
        // separate stroke area is recorded once by the caller.
        self.track_paint(area);
        let opaque_border = border_color.a == 255;
        let rect = r;
        let (x0, y0, x1, y1) = self.coverage_rect(area);
        let inner_x0 = (rect.x + radius).floor() as i32;
        let inner_x1 = (rect.right() - radius).ceil() as i32;
        let fast_inner = width < radius + 0.25;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let solid_row = py >= rect.y + radius && py <= rect.bottom() - radius;
            if solid_row && fast_inner {
                let solid_start = inner_x0.max(x0);
                let solid_end = inner_x1.clamp(x0, x1);
                for x in x0..solid_start {
                    self.blend_fill_border_pixel(x, y, py, rect, radius, width, color, border_color, opaque_border);
                }
                for x in solid_start..solid_end {
                    self.blend(x, y, color, 1.0);
                }
                for x in solid_end..x1 {
                    self.blend_fill_border_pixel(x, y, py, rect, radius, width, color, border_color, opaque_border);
                }
                continue;
            }
            for x in x0..x1 {
                self.blend_fill_border_pixel(x, y, py, rect, radius, width, color, border_color, opaque_border);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn blend_fill_border_pixel(
        &mut self,
        x: i32,
        y: i32,
        py: f32,
        rect: Rect,
        radius: f32,
        width: f32,
        color: Color,
        border_color: Color,
        opaque_border: bool,
    ) {
        let d = rounded_sdf(x as f32 + 0.5, py, rect, radius);
        let border = if d <= 0.0 && d > -width {
            (0.5 - d).clamp(0.0, 1.0).min((d + width + 0.5).clamp(0.0, 1.0))
        } else {
            0.0
        };
        if opaque_border && border >= 1.0 {
            self.blend(x, y, border_color, 1.0);
            return;
        }
        let cov = (0.5 - d).clamp(0.0, 1.0);
        if cov > 0.0 {
            self.blend(x, y, color, cov);
        }
        if border > 0.0 {
            self.blend(x, y, border_color, border);
        }
    }

    /// Records the painted bounding area of a border stroke once, when the
    /// border was painted together with its background.
    pub fn track_stroke_area(&self, r: Rect) {
        self.track_area(r);
    }

    pub fn stroke_round_rect(&mut self, r: Rect, radius: f32, width: f32, color: Color, clip: Rect) {
        if width <= 0.0 || color.a == 0 {
            return;
        }
        let outer = r.intersection(&clip);
        if outer.is_empty() {
            return;
        }
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::StrokeRoundRect { r, radius, width, color, clip });
            return;
        }
        self.track_area(outer);
        // Iterate the clipped area, not the whole box: the geometry above stays
        // the box's, but a caller painting a region must not write outside it.
        let (x0, y0, x1, y1) = self.coverage_rect(r.intersection(&clip));
        // A stroke only covers the border band (plus the corner arcs). Walking
        // the whole box made every 1px rounded border cost a full-box SDF pass.
        let corner = radius + width + 1.5;
        let top_end = ((r.y + corner).ceil() as i32).max(y0).min(y1);
        let bottom_start = ((r.bottom() - corner).floor() as i32).max(y0).min(y1);
        self.track_overlap(Rect::new(x0 as f32, y0 as f32, (x1 - x0) as f32, (top_end - y0) as f32));
        self.track_overlap(Rect::new(x0 as f32, bottom_start as f32, (x1 - x0) as f32, (y1 - bottom_start) as f32));
        let mid_h = (bottom_start - top_end).max(0) as f32;
        let left_end_t = ((r.x + corner).ceil() as i32).min(x1).max(x0);
        let right_start_t = ((r.right() - corner).floor() as i32).max(left_end_t).min(x1);
        self.track_overlap(Rect::new(x0 as f32, top_end as f32, (left_end_t - x0) as f32, mid_h));
        self.track_overlap(Rect::new(right_start_t as f32, top_end as f32, (x1 - right_start_t) as f32, mid_h));
        let left_end = ((r.x + corner).ceil() as i32).min(x1);
        // A box narrower than its corner radius has no middle band; keeping the
        // bands disjoint means no pixel is blended twice.
        let right_start = ((r.right() - corner).floor() as i32).max(left_end);
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let corner_row = py <= r.y + corner || py >= r.bottom() - corner;
            if corner_row {
                for x in x0..x1 {
                    let d = rounded_sdf(x as f32 + 0.5, py, r, radius);
                    if d <= 0.0 && d > -width {
                        let cov = (0.5 - d).clamp(0.0, 1.0);
                        let cov2 = (d + width + 0.5).clamp(0.0, 1.0);
                        self.blend(x, y, color, cov.min(cov2));
                    }
                }
                continue;
            }
            for x in x0..left_end {
                let d = rounded_sdf(x as f32 + 0.5, py, r, radius);
                if d <= 0.0 && d > -width {
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    let cov2 = (d + width + 0.5).clamp(0.0, 1.0);
                    self.blend(x, y, color, cov.min(cov2));
                }
            }
            for x in right_start..x1 {
                let d = rounded_sdf(x as f32 + 0.5, py, r, radius);
                if d <= 0.0 && d > -width {
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    let cov2 = (d + width + 0.5).clamp(0.0, 1.0);
                    self.blend(x, y, color, cov.min(cov2));
                }
            }
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color, clip: Rect) {
        if radius <= 0.0 || color.a == 0 {
            return;
        }
        let b = Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0).intersection(&clip);
        if b.is_empty() {
            return;
        }
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::Circle { cx, cy, radius, color, clip });
            return;
        }
        self.track_paint(b);
        for y in (b.y.floor() as i32)..(b.bottom().ceil() as i32) {
            for x in (b.x.floor() as i32)..(b.right().ceil() as i32) {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let d = (dx * dx + dy * dy).sqrt() - radius;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, color, cov);
                }
            }
        }
    }

    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Color, clip: Rect) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = dx * dx + dy * dy;
        if len2 < 0.0001 || color.a == 0 {
            return;
        }
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::Line { x0, y0, x1, y1, width, color, clip });
            return;
        }
        let pad = width / 2.0 + 1.0;
        let b = Rect::new(x0.min(x1) - pad, y0.min(y1) - pad, (x1 - x0).abs() + pad * 2.0, (y1 - y0).abs() + pad * 2.0)
            .intersection(&clip);
        self.track_paint(b);
        for y in (b.y.floor() as i32)..(b.bottom().ceil() as i32) {
            for x in (b.x.floor() as i32)..(b.right().ceil() as i32) {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
                let qx = x0 + t * dx;
                let qy = y0 + t * dy;
                let d = ((px - qx).powi(2) + (py - qy).powi(2)).sqrt() - width / 2.0;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(x, y, color, cov);
                }
            }
        }
    }

    pub fn fill_gradient(
        &mut self,
        r: Rect,
        angle_deg: f32,
        stops: &[GradientStop],
        clip: Rect,
        radius: f32,
    ) {
        if stops.is_empty() {
            return;
        }
        let area = r.intersection(&clip);
        if area.is_empty() {
            return;
        }
        // The gradient's axis is fixed by the box; clipping only limits which
        // pixels are written, so a partially repainted box keeps its ramp.
        // CSS angles: 0deg points up, 90deg points right.
        let rad = angle_deg.to_radians();
        let dir = (rad.sin(), -rad.cos());
        let center = r.center();
        let (cx, cy) = (center.x, center.y);
        let half = (r.w * dir.0.abs() + r.h * dir.1.abs()) / 2.0;
        if half <= 0.0 {
            return;
        }
        let mut sorted: Vec<(f32, Color)> = stops.iter().map(|s| (s.position.unwrap_or(0.0), s.color)).collect();
        let mut prev = 0.0f32;
        for (i, s) in sorted.iter_mut().enumerate() {
            if stops[i].position.is_none() {
                s.0 = prev;
            }
            prev = s.0;
        }
        if sorted[0].0 > 0.0 {
            sorted[0].0 = 0.0;
        }
        let last = sorted.len() - 1;
        if sorted[last].0 < 1.0 {
            sorted[last].0 = 1.0;
        }
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::Gradient { r, angle_deg, stops: sorted.into(), clip, radius });
            return;
        }
        self.track_paint(area);
        for y in (area.y.floor() as i32)..(area.bottom().ceil() as i32) {
            for x in (area.x.floor() as i32)..(area.right().ceil() as i32) {
                let cov = if radius > 0.5 {
                    let d = rounded_sdf(x as f32 + 0.5, y as f32 + 0.5, r, radius);
                    (0.5 - d).clamp(0.0, 1.0)
                } else {
                    let cx0 = x as f32;
                    let cy0 = y as f32;
                    overlap(r.x, r.right(), cx0, cx0 + 1.0) * overlap(r.y, r.bottom(), cy0, cy0 + 1.0)
                };
                if cov <= 0.0 {
                    continue;
                }
                let t = (((x as f32 + 0.5 - cx) * dir.0 + (y as f32 + 0.5 - cy) * dir.1) / (half * 2.0) + 0.5)
                    .clamp(0.0, 1.0);
                let color = sample_stops(&sorted, t);
                self.blend(x, y, color, cov);
            }
        }
    }

    /// CSS gradient with colour-space interpolation, repeating spans, hue
    /// paths and radial/conic geometry.
    pub fn fill_gradient_style(&mut self, r: Rect, style: &GradientStyle, clip: Rect, radius: f32) {
        if style.stops.is_empty() {
            return;
        }
        let area = r.intersection(&clip);
        if area.is_empty() {
            return;
        }
        let (cx, cy) = (r.x + style.center.0.resolve(r.w), r.y + style.center.1.resolve(r.h));
        let (kind, params): (u8, [f32; 4]) = match style.kind {
            veyra_css::values::GradientKind::Linear => {
                let rad = style.angle.to_radians();
                let dir = (rad.sin(), -rad.cos());
                let half = (r.w * dir.0.abs() + r.h * dir.1.abs()) / 2.0;
                if half <= 0.0 {
                    return;
                }
                (0, [dir.0, dir.1, half, 0.0])
            }
            veyra_css::values::GradientKind::Radial => {
                let left = cx - r.x;
                let right = r.right() - cx;
                let top = cy - r.y;
                let bottom = r.bottom() - cy;
                let corners = [
                    (left, top),
                    (right, top),
                    (right, bottom),
                    (left, bottom),
                ];
                let (mut rx, mut ry) = match style.shape {
                    RadialShape::Circle => {
                        let dist = |dx: f32, dy: f32| (dx * dx + dy * dy).sqrt();
                        let rad = match style.size {
                            RadialSize::FarthestCorner => corners.iter().map(|(dx, dy)| dist(*dx, *dy)).fold(0.0f32, f32::max),
                            RadialSize::ClosestCorner => corners.iter().map(|(dx, dy)| dist(*dx, *dy)).fold(f32::INFINITY, f32::min),
                            RadialSize::FarthestSide => left.max(right).max(top).max(bottom),
                            RadialSize::ClosestSide => left.min(right).min(top).min(bottom),
                            RadialSize::Explicit(v, _) => v.resolve(r.w.min(r.h)),
                        };
                        (rad, rad)
                    }
                    RadialShape::Ellipse => match style.size {
                        RadialSize::Explicit(fx, fy) => (fx.resolve(r.w), fy.resolve(r.h)),
                        RadialSize::ClosestSide => (left.min(right), top.min(bottom)),
                        RadialSize::FarthestSide => (left.max(right), top.max(bottom)),
                        RadialSize::ClosestCorner => {
                            let rx0 = left.min(right).max(1e-3);
                            let ry0 = top.min(bottom).max(1e-3);
                            let scale = corners
                                .iter()
                                .map(|(dx, dy)| ((dx / rx0).powi(2) + (dy / ry0).powi(2)).sqrt())
                                .fold(f32::INFINITY, f32::min);
                            (rx0 * scale, ry0 * scale)
                        }
                        RadialSize::FarthestCorner => {
                            let rx0 = left.max(right).max(1e-3);
                            let ry0 = top.max(bottom).max(1e-3);
                            let scale = corners
                                .iter()
                                .map(|(dx, dy)| ((dx / rx0).powi(2) + (dy / ry0).powi(2)).sqrt())
                                .fold(0.0f32, f32::max);
                            (rx0 * scale, ry0 * scale)
                        }
                    },
                };
                if rx <= 1e-5 {
                    rx = 1.0;
                }
                if ry <= 1e-5 {
                    ry = 1.0;
                }
                (1, [cx, cy, rx, ry])
            }
            veyra_css::values::GradientKind::Conic => (2, [cx, cy, style.from_deg.to_radians(), 0.0]),
        };
        let repeating = style.repeating;
        let (first, period) = gradient_repeat_range(&style.stops, repeating);
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::CssGradient {
                r,
                kind,
                params,
                stops: style.stops.clone().into(),
                space: style.space,
                hue: style.hue,
                repeating,
                first,
                period,
                clip,
                radius,
            });
            return;
        }
        self.track_paint(area);
        for y in (area.y.floor() as i32)..(area.bottom().ceil() as i32) {
            for x in (area.x.floor() as i32)..(area.right().ceil() as i32) {
                let cov = if radius > 0.5 {
                    let d = rounded_sdf(x as f32 + 0.5, y as f32 + 0.5, r, radius);
                    (0.5 - d).clamp(0.0, 1.0)
                } else {
                    let cx0 = x as f32;
                    let cy0 = y as f32;
                    overlap(r.x, r.right(), cx0, cx0 + 1.0) * overlap(r.y, r.bottom(), cy0, cy0 + 1.0)
                };
                if cov <= 0.0 {
                    continue;
                }
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let t = match kind {
                    0 => {
                        let dx = px - (r.x + r.w * 0.5);
                        let dy = py - (r.y + r.h * 0.5);
                        ((dx * params[0] + dy * params[1]) / (params[2] * 2.0) + 0.5).clamp(0.0, 1.0)
                    }
                    1 => {
                        let dx = (px - params[0]) / params[2];
                        let dy = (py - params[1]) / params[3];
                        (dx * dx + dy * dy).sqrt()
                    }
                    _ => {
                        let dx = px - params[0];
                        let dy = py - params[1];
                        let a = dy.atan2(dx) + std::f32::consts::FRAC_PI_2 - params[2];
                        (a.rem_euclid(std::f32::consts::TAU)) / std::f32::consts::TAU
                    }
                };
                let color = sample_gradient_stops(&style.stops, t, style.space, style.hue, repeating);
                self.blend(x, y, color, cov);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_image(
        &mut self,
        img: &crate::images::Image,
        dst: Rect,
        clip: Rect,
        radius: f32,
        opacity: f32,
        smooth: bool,
    ) {
        let area = dst.intersection(&clip);
        if area.is_empty() || img.width == 0 || img.height == 0 {
            return;
        }
        if self.rec.is_some() {
            // Callers with a shared handle use `draw_image_shared`.
            self.draw_image_shared(&Arc::new(img.clone()), dst, clip, radius, opacity, smooth);
            return;
        }
        self.track_paint(area);
        let radius = radius.min(dst.w / 2.0).min(dst.h / 2.0);
        for y in (area.y.floor() as i32)..(area.bottom().ceil() as i32) {
            for x in (area.x.floor() as i32)..(area.right().ceil() as i32) {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                if px < area.x || px > area.right() || py < area.y || py > area.bottom() {
                    continue;
                }
                let cov = if radius > 0.5 {
                    let d = rounded_sdf(px, py, dst, radius);
                    (0.5 - d).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                if cov <= 0.0 {
                    continue;
                }
                let u = ((px - dst.x) / dst.w).clamp(0.0, 1.0) * (img.width - 1) as f32;
                let v = ((py - dst.y) / dst.h).clamp(0.0, 1.0) * (img.height - 1) as f32;
                let color = if smooth {
                    img.sample_bilinear(u, v)
                } else {
                    img.sample(u.round() as usize, v.round() as usize)
                };
                if color.a > 0 {
                    self.blend(x, y, color, cov * opacity);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn blit_glyph(
        &mut self,
        bitmap: &[u8],
        gw: usize,
        gh: usize,
        x: i32,
        y: i32,
        color: Color,
        clip: Rect,
        opacity: f32,
    ) {
        self.blit_bitmap(bitmap, gw, gh, x, y, color, clip, opacity, None);
    }

    /// A shadow blit: the pixels inside the box's rounded cut-out are
    /// transparent, so the paint counters skip that interior instead of
    /// charging the whole raster rectangle as painted.
    #[allow(clippy::too_many_arguments)]
    pub fn blit_shadow(
        &mut self,
        bitmap: &[u8],
        gw: usize,
        gh: usize,
        x: i32,
        y: i32,
        color: Color,
        clip: Rect,
        opacity: f32,
        cut: Rect,
        cut_radius: f32,
    ) {
        self.blit_bitmap(bitmap, gw, gh, x, y, color, clip, opacity, Some((cut, cut_radius)));
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_bitmap(
        &mut self,
        bitmap: &[u8],
        gw: usize,
        gh: usize,
        x: i32,
        y: i32,
        color: Color,
        clip: Rect,
        opacity: f32,
        cut: Option<(Rect, f32)>,
    ) {
        if gw == 0 || gh == 0 {
            return;
        }
        if self.rec.is_some() {
            let glyph = Arc::new(Glyph { width: gw, height: gh, xmin: 0, ymin: 0, advance: 0.0, bitmap: bitmap[..gw * gh].to_vec() });
            self.draw_glyph(&glyph, x, y, color, clip, opacity);
            return;
        }
        let bounds = Rect::new(x as f32, y as f32, gw as f32, gh as f32).intersection(&clip);
        self.track_area(bounds);
        // A shadow raster is cut out under the border box's rounded shape.
        // Its guaranteed transparent interior is the central cross of that
        // rounded rectangle: a full-height band between the left and right
        // corner squares, plus a full-width band between the top and bottom
        // corner squares. Only corner squares and the outside can hold shadow.
        let cut_cross = cut.map(|(c, r)| {
            let rad = r.max(0.0).min(c.w.min(c.h) * 0.5);
            let inset = rad.ceil();
            let ix0 = (c.x + inset).ceil();
            let ix1 = (c.right() - inset).floor();
            let iy0 = (c.y + inset).ceil();
            let iy1 = (c.bottom() - inset).floor();
            let v = if ix1 > ix0 {
                Rect::new(ix0, c.y, ix1 - ix0, c.h)
            } else {
                Rect::new(0.0, 0.0, 0.0, 0.0)
            };
            let h = if iy1 > iy0 {
                Rect::new(c.x, iy0, c.w, iy1 - iy0)
            } else {
                Rect::new(0.0, 0.0, 0.0, 0.0)
            };
            (v, h)
        });
        if let Some((v, h)) = cut_cross {
            let mut pieces = vec![bounds];
            for strip in [v, h] {
                if strip.w > 0.0 && strip.h > 0.0 {
                    pieces = pieces
                        .into_iter()
                        .flat_map(|p| hole_pieces(p, &strip))
                        .collect();
                    if pieces.is_empty() {
                        break;
                    }
                }
            }
            for piece in pieces {
                self.track_overlap(piece);
            }
        } else {
            self.track_overlap(bounds);
        }
        for gy in 0..gh {
            let py = y.saturating_add(gy as i32);
            if py < clip.y as i32 || py >= clip.bottom() as i32 {
                continue;
            }
            let pyc = py as f32 + 0.5;
            // Pixel columns in this row that lie in the transparent cut-out
            // cross, as an interval of source columns to jump over.
            let mut skip: Option<(usize, usize)> = None;
            if let Some((c, r)) = cut {
                let rad = r.max(0.0).min(c.w.min(c.h) * 0.5);
                let inset = rad.ceil();
                let ix0 = (c.x + inset).ceil();
                let ix1 = (c.right() - inset).floor();
                let iy0 = (c.y + inset).ceil();
                let iy1 = (c.bottom() - inset).floor();
                let (sx0, sx1) = if pyc >= c.y && pyc < c.bottom() {
                    if pyc >= iy0 && pyc < iy1 {
                        (c.x, c.right())
                    } else {
                        (ix0, ix1)
                    }
                } else {
                    (0.0, 0.0)
                };
                if sx1 > sx0 {
                    let lo = ((sx0 - 0.5 - x as f32).ceil() as i64).clamp(0, gw as i64) as usize;
                    let hi = ((sx1 - 0.5 - x as f32).ceil() as i64).clamp(0, gw as i64) as usize;
                    if hi > lo {
                        skip = Some((lo, hi));
                    }
                }
            }
            let mut gx = 0usize;
            while gx < gw {
                if let Some((lo, hi)) = skip {
                    if gx == lo {
                        gx = hi;
                        continue;
                    }
                }
                let px = x.saturating_add(gx as i32);
                if px >= clip.x as i32 && px < clip.right() as i32 {
                    let cov = bitmap[gy * gw + gx] as f32 / 255.0;
                    if cov > 0.0 {
                        self.blend(px, py, color, cov * opacity);
                    }
                }
                gx += 1;
            }
        }
    }

    /// Composites `other` at `dst` (nearest-neighbour scaling, used for layers).
    pub fn composite(&mut self, other: &Canvas, dst: Rect, opacity: f32, clip: Rect) {
        let area = dst.intersection(&clip);
        if area.is_empty() {
            return;
        }
        if self.rec.is_some() {
            if opacity <= 0.0 {
                return;
            }
            let source = other.layer_source();
            if let Some(ops) = self.rec.as_mut() {
                ops.push(DrawOp::Layer { source, width: other.width, height: other.height, dst, opacity, clip });
            }
            return;
        }
        self.track_paint(area);
        // The shell composites a page canvas at its native size and integer
        // position on every frame. Going through the generic sampler did a
        // float divide, a scale and a `get` per pixel (~6.7 ms a frame at
        // 1280x700); an opaque 1:1 source is a row copy instead.
        if opacity >= 1.0
            && dst.x.fract() == 0.0
            && dst.y.fract() == 0.0
            && (dst.w - other.width as f32).abs() < 0.001
            && (dst.h - other.height as f32).abs() < 0.001
            && other.is_opaque()
        {
            let ox = dst.x as i32;
            let oy = dst.y as i32;
            let x0 = (area.x.floor() as i32).max(ox).max(0);
            let y0 = (area.y.floor() as i32).max(oy).max(0);
            let x1 = (area.right().ceil() as i32)
                .min(ox + other.width as i32)
                .min(self.width as i32);
            let y1 = (area.bottom().ceil() as i32)
                .min(oy + other.height as i32)
                .min(self.height as i32);
            if x1 > x0 && y1 > y0 {
                let run = (x1 - x0) as usize * 4;
                for y in y0..y1 {
                    let src = (((y - oy) as usize) * other.width + (x0 - ox) as usize) * 4;
                    let dst = ((y as usize) * self.width + x0 as usize) * 4;
                    self.pixels[dst..dst + run].copy_from_slice(&other.pixels[src..src + run]);
                }
            }
            return;
        }
        for y in (area.y.floor() as i32)..(area.bottom().ceil() as i32) {
            for x in (area.x.floor() as i32)..(area.right().ceil() as i32) {
                let u = ((x as f32 + 0.5 - dst.x) / dst.w * other.width as f32).floor() as i32;
                let v = ((y as f32 + 0.5 - dst.y) / dst.h * other.height as f32).floor() as i32;
                if u < 0 || v < 0 || u >= other.width as i32 || v >= other.height as i32 {
                    continue;
                }
                let c = other.get(u as usize, v as usize);
                if c.a > 0 {
                    self.blend(x, y, c, opacity);
                }
            }
        }
    }

    /// Composites a recorded display list (another page, say) at `dst`.
    pub fn composite_list(&mut self, list: Arc<DisplayList>, dst: Rect, opacity: f32, clip: Rect) {
        if dst.intersection(&clip).is_empty() || opacity <= 0.0 {
            return;
        }
        let (width, height) = (list.width, list.height);
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::Layer { source: LayerSource::List(list), width, height, dst, opacity, clip });
        }
    }

    /// Records `layer` drawn through `map` (device pixel centre to layer
    /// pixel) into `area`; see `DrawOp::TransformedLayer`.
    pub fn record_transformed_layer(&mut self, layer: &Canvas, map: [f32; 6], area: Rect, opacity: f32) {
        if opacity <= 0.0 || area.is_empty() {
            return;
        }
        let source = layer.layer_source();
        if let Some(ops) = self.rec.as_mut() {
            ops.push(DrawOp::TransformedLayer { source, width: layer.width, height: layer.height, map, area, opacity });
        }
    }

    pub fn to_rgba_bytes(&self) -> &[u8] {
        &self.pixels
    }

    /// True when every pixel is fully opaque, which lets a 1:1 composite copy
    /// bytes instead of blending each one.
    pub fn is_opaque(&self) -> bool {
        if self.rec.is_some() {
            return false;
        }
        self.pixels.chunks_exact(4).all(|px| px[3] == 255)
    }

    /// Converts to the `0x00RRGGBB` words a window framebuffer takes, reusing
    /// the caller's buffer: the shell converts one full frame per repaint, and
    /// a fresh multi-megabyte `Vec` each time was pure allocator churn.
    pub fn to_u32_buffer(&self, out: &mut Vec<u32>) {
        out.clear();
        out.reserve(self.width * self.height);
        out.extend(self.pixels.chunks_exact(4).map(|px| {
            ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | px[2] as u32
        }));
    }

    /// Shifts the canvas contents by `(dx, dy)` pixels, filling the exposed
    /// edges with `background`. This is the scroll fast path: moving painted
    /// pixels is a few memmoves, where repainting the viewport costs a full
    /// rasterisation.
    pub fn scroll_blit(&mut self, dx: i32, dy: i32, background: Color) {
        let (dx, dy) = (dx as i64, dy as i64);
        let w = self.width as i64;
        let h = self.height as i64;
        if dx.abs() >= w || dy.abs() >= h {
            self.fill(background);
            return;
        }
        let x_start = dx.max(0);
        let x_end = (w + dx).min(w);
        let y_start = dy.max(0);
        let y_end = (h + dy).min(h);
        if x_end <= x_start || y_end <= y_start {
            self.fill(background);
            return;
        }
        let copy_w = (x_end - x_start) as usize;
        // Destination rows overwrite source rows, so walk from the far edge
        // when scrolling down.
        let rows = y_start..y_end;
        if dy >= 0 {
            for y in rows.rev() {
                let src = ((y - dy) * w + (x_start - dx)) as usize * 4;
                let dst = (y * w + x_start) as usize * 4;
                self.pixels.copy_within(src..src + copy_w * 4, dst);
            }
        } else {
            for y in rows {
                let src = ((y - dy) * w + (x_start - dx)) as usize * 4;
                let dst = (y * w + x_start) as usize * 4;
                self.pixels.copy_within(src..src + copy_w * 4, dst);
            }
        }
        let bg = [background.r, background.g, background.b, background.a];
        let fill_rows = |canvas: &mut Canvas, y0: i64, y1: i64, x0: i64, x1: i64| {
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y as usize * canvas.width + x as usize) * 4;
                    canvas.pixels[i..i + 4].copy_from_slice(&bg);
                }
            }
        };
        // Vertical band left behind by a vertical scroll.
        if dy > 0 {
            fill_rows(self, 0, dy, 0, w);
        } else if dy < 0 {
            fill_rows(self, h + dy, h, 0, w);
        }
        // Horizontal band, only across the rows that survived the shift.
        if dx > 0 {
            fill_rows(self, y_start, y_end, 0, dx);
        } else if dx < 0 {
            fill_rows(self, y_start, y_end, w + dx, w);
        }
    }

    pub fn to_png(&self) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width as u32, self.height as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("png header");
            writer.write_image_data(&self.pixels).expect("png data");
        }
        out
    }

    pub fn save_png(&self, path: &std::path::Path) -> std::io::Result<()> {
        std::fs::write(path, self.to_png())
    }

    /// Returns rectangles covering pixels that differ between two canvases.
    pub fn damage(&self, other: &Canvas) -> Vec<Rect> {
        if self.width != other.width || self.height != other.height {
            return vec![self.bounds()];
        }
        let mut rects = Vec::new();
        let mut y = 0usize;
        while y < self.height {
            let row_start = y * self.width * 4;
            let row_end = row_start + self.width * 4;
            if self.pixels[row_start..row_end] != other.pixels[row_start..row_end] {
                let start_y = y;
                let mut end_y = y + 1;
                let mut ny = y + 1;
                while ny < self.height {
                    let s = ny * self.width * 4;
                    let e = s + self.width * 4;
                    if self.pixels[s..e] != other.pixels[s..e] {
                        end_y = ny + 1;
                        ny += 1;
                    } else {
                        break;
                    }
                }
                rects.push(Rect::new(0.0, start_y as f32, self.width as f32, (end_y - start_y) as f32));
                y = end_y;
                let _ = start_y;
            } else {
                y += 1;
            }
        }
        merge_vertical(rects)
    }
}

fn merge_vertical(rects: Vec<Rect>) -> Vec<Rect> {
    // Merge adjacent full-width row bands.
    let mut out: Vec<Rect> = Vec::new();
    for r in rects {
        if let Some(last) = out.last_mut() {
            if (last.bottom() - r.y).abs() < 0.01 {
                last.h += r.h;
                continue;
            }
        }
        out.push(r);
    }
    out
}

fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

fn rounded_sdf(px: f32, py: f32, r: Rect, radius: f32) -> f32 {
    let hx = r.w / 2.0;
    let hy = r.h / 2.0;
    let cx = r.x + hx;
    let cy = r.y + hy;
    let qx = (px - cx).abs() - (hx - radius);
    let qy = (py - cy).abs() - (hy - radius);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - radius
}

/// Colour of a sorted gradient ramp at `t` (0..=1), as `fill_gradient` draws it.
pub fn sample_stops(stops: &[(f32, Color)], t: f32) -> Color {
    if stops.is_empty() {
        return Color::TRANSPARENT;
    }
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let (p0, c0) = w[0];
        let (p1, c1) = w[1];
        if t >= p0 && t <= p1 {
            let span = (p1 - p0).max(0.0001);
            let f = (t - p0) / span;
            return c0.mix(c1, f);
        }
    }
    stops[stops.len() - 1].1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_gradient_space_hue_and_radial_conic_rendering() {
        let bounds = Rect::new(0.0, 0.0, 101.0, 101.0);
        let mut srgb = Canvas::new(101, 101);
        let s = veyra_css::values::parse_gradient("linear-gradient(90deg, red, blue)", None).unwrap();
        srgb.fill_gradient_style(bounds, &s, bounds, 0.0);
        let mid_srgb = srgb.get(50, 50);
        let mut oklch = Canvas::new(101, 101);
        let o = veyra_css::values::parse_gradient("linear-gradient(90deg in oklch, red, blue)", None).unwrap();
        oklch.fill_gradient_style(bounds, &o, bounds, 0.0);
        let mid_oklch = oklch.get(50, 50);
        assert_eq!(mid_srgb, Color::rgb(128, 0, 128));
        assert!((mid_oklch.r as i32 - 186).abs() <= 3 && (mid_oklch.b as i32 - 194).abs() <= 3, "{mid_oklch:?}");
        assert_ne!(mid_srgb, mid_oklch);
        let mut radial = Canvas::new(101, 101);
        let r = veyra_css::values::parse_gradient("radial-gradient(circle, red, blue)", None).unwrap();
        radial.fill_gradient_style(bounds, &r, bounds, 0.0);
        assert_eq!(radial.get(50, 50).r, 255);
        assert!(radial.get(50, 50).b < 10);
        let corner = radial.get(0, 99);
        assert!(corner.b > 200 && corner.r < 60, "{corner:?}");
        let mut conic = Canvas::new(101, 101);
        let c = veyra_css::values::parse_gradient("conic-gradient(red, blue)", None).unwrap();
        conic.fill_gradient_style(bounds, &c, bounds, 0.0);
        let top = conic.get(50, 2);
        let bottom = conic.get(50, 98);
        assert!(top.r > bottom.r, "top {top:?} bottom {bottom:?}");
        // Absolute-length radial centre and radii: 50px x 30px centred at
        // (20px, 10px) on a 101px box puts the first stop at (20, 10).
        let mut absolute = Canvas::new(101, 101);
        let a = veyra_css::values::parse_gradient(
            "radial-gradient(50px 30px at 20px 10px, red, blue)", None
        ).unwrap();
        absolute.fill_gradient_style(bounds, &a, bounds, 0.0);
        let centre = absolute.get(20, 10);
        assert!(centre.r >= 250 && centre.b <= 5, "absolute radial centre {centre:?}");
        let far = absolute.get(75, 10);
        assert!(far.b > far.r, "absolute radial edge {far:?}");
        // Hints shift the 50% colour blend to the hint position.
        let mut hinted = Canvas::new(101, 101);
        let h = veyra_css::values::parse_gradient(
            "linear-gradient(90deg, red, 25%, blue)", None
        ).unwrap();
        hinted.fill_gradient_style(bounds, &h, bounds, 0.0);
        let quarter = hinted.get(25, 50);
        assert!((quarter.r as i32 - 128).abs() <= 2 && (quarter.b as i32 - 128).abs() <= 2, "hint midpoint {quarter:?}");
    }

    #[test]
    fn blending_and_fill() {
        let mut c = Canvas::new(10, 10);
        c.fill(Color::WHITE);
        c.fill_rect(Rect::new(2.0, 2.0, 4.0, 4.0), Color::rgb(255, 0, 0), c.bounds());
        assert_eq!(c.get(3, 3), Color::rgb(255, 0, 0));
        assert_eq!(c.get(0, 0), Color::WHITE);
        let mut d = Canvas::new(10, 10);
        d.fill(Color::WHITE);
        d.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::rgba(0, 0, 0, 128), d.bounds());
        let mid = d.get(5, 5);
        assert!(mid.r > 120 && mid.r < 135);
    }

    #[test]
    fn opaque_fractional_rect_keeps_edge_coverage() {
        // The opaque fast path writes the solid middle span in bulk; fractional
        // edges still go through `blend` and must match a pixel-by-pixel pass.
        let mut fast = Canvas::new(8, 6);
        fast.fill(Color::WHITE);
        let mut reference = fast.clone();
        let r = Rect::new(1.5, 1.25, 5.0, 3.5);
        let color = Color::rgb(20, 40, 200);
        fast.fill_rect(r, color, fast.bounds());
        let (x0, y0, x1, y1) = fast.coverage_rect(r);
        for y in y0..y1 {
            for x in x0..x1 {
                // `fill_rect` walks whole rows between its floored/ceiled
                // bounds, so only horizontal fractional coverage is applied.
                let cov_x = overlap(r.x, r.right(), x as f32, x as f32 + 1.0);
                reference.blend(x, y, color, cov_x);
            }
        }
        assert_eq!(fast.pixels, reference.pixels);
    }

    #[test]
    fn one_to_one_composite_copies_the_source() {
        let mut source = Canvas::new(4, 3);
        source.fill(Color::rgb(10, 20, 30));
        let mut frame = Canvas::new(6, 5);
        frame.fill(Color::WHITE);
        frame.composite(
            &source,
            Rect::new(1.0, 1.0, 4.0, 3.0),
            1.0,
            frame.bounds(),
        );
        assert_eq!(frame.get(1, 1), Color::rgb(10, 20, 30));
        assert_eq!(frame.get(4, 3), Color::rgb(10, 20, 30));
        assert_eq!(frame.get(0, 0), Color::WHITE);
        assert_eq!(frame.get(5, 4), Color::WHITE);
    }

    #[test]
    fn rounded_corners_are_transparent() {
        let mut c = Canvas::transparent(20, 20);
        c.fill_round_rect(Rect::new(0.0, 0.0, 20.0, 20.0), 8.0, Color::rgb(0, 0, 255), c.bounds());
        assert!(c.get(0, 0).a < 40);
        assert_eq!(c.get(10, 10), Color::rgb(0, 0, 255));
    }

    #[test]
    fn gradients_interpolate() {
        let mut c = Canvas::new(20, 4);
        let stops = vec![
            GradientStop { color: Color::BLACK, position: Some(0.0) },
            GradientStop { color: Color::WHITE, position: Some(1.0) },
        ];
        c.fill_gradient(Rect::new(0.0, 0.0, 20.0, 4.0), 90.0, &stops, c.bounds(), 0.0);
        let left = c.get(0, 2);
        let right = c.get(19, 2);
        assert!(left.r < 60, "{left:?}");
        assert!(right.r > 200, "{right:?}");
    }

    #[test]
    fn damage_reports_changed_rows() {
        let a = Canvas::new(10, 10);
        let mut b = Canvas::new(10, 10);
        b.fill_rect(Rect::new(0.0, 3.0, 10.0, 2.0), Color::BLACK, b.bounds());
        let d = a.damage(&b);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].y, 3.0);
        assert_eq!(d[0].h, 2.0);
    }

    #[test]
    fn png_encoding() {
        let c = Canvas::new(4, 4);
        let png = c.to_png();
        assert_eq!(&png[1..4], b"PNG");
    }
}

/// An image resampled to one drawn size and sub-pixel phase: the colour of
/// every device pixel of the destination box, indexed from its top-left
/// whole pixel.
struct ScaledGrid {
    w: usize,
    h: usize,
    pixels: Vec<Color>,
}

thread_local! {
    static SCALED: std::cell::RefCell<(std::collections::HashMap<(usize, u32, u32, u32, u32), (std::sync::Weak<Image>, Arc<ScaledGrid>)>, usize)> =
        std::cell::RefCell::new((std::collections::HashMap::new(), 0));
}

/// The cached resampling of `img` for `dst`'s size and fractional offset,
/// computed with the same bilinear filter `draw_image` uses. None when the
/// grid would be too large to keep.
fn scaled_grid(img: &Arc<Image>, dst: Rect) -> Option<Arc<ScaledGrid>> {
    const BUDGET: usize = 96 << 20;
    if img.width == 0 || img.height == 0 {
        return None;
    }
    let (fx, fy) = (dst.x - dst.x.floor(), dst.y - dst.y.floor());
    let key = (Arc::as_ptr(img) as usize, dst.w.to_bits(), dst.h.to_bits(), fx.to_bits(), fy.to_bits());
    let found = SCALED.with(|c| {
        let c = c.borrow();
        c.0.get(&key).and_then(|(weak, grid)| weak.upgrade().filter(|live| Arc::ptr_eq(live, img)).map(|_| grid.clone()))
    });
    if found.is_some() {
        return found;
    }
    let w = (fx + dst.w).ceil() as usize + 1;
    let h = (fy + dst.h).ceil() as usize + 1;
    let bytes = w * h * 4;
    if bytes > BUDGET / 4 {
        return None;
    }
    let mut pixels = Vec::with_capacity(w * h);
    for j in 0..h {
        let py = j as f32 + 0.5 - fy;
        let v = (py / dst.h).clamp(0.0, 1.0) * (img.height - 1) as f32;
        for i in 0..w {
            let px = i as f32 + 0.5 - fx;
            let u = (px / dst.w).clamp(0.0, 1.0) * (img.width - 1) as f32;
            pixels.push(img.sample_bilinear(u, v));
        }
    }
    let grid = Arc::new(ScaledGrid { w, h, pixels });
    SCALED.with(|c| {
        let mut c = c.borrow_mut();
        if c.1 + bytes > BUDGET {
            c.0.retain(|_, (weak, _)| weak.strong_count() > 0);
            c.1 = c.0.values().map(|(_, g)| g.w * g.h * 4).sum();
            if c.1 + bytes > BUDGET {
                c.0.clear();
                c.1 = 0;
            }
        }
        c.0.insert(key, (Arc::downgrade(img), grid.clone()));
        c.1 += bytes;
    });
    Some(grid)
}
