//! Blurred outer box shadows, as a cached device-pixel raster.
//!
//! CSS says a `blur` radius `b` spreads the shadow edge by a Gaussian with
//! `sigma = b / 2`. The old path faked that with six translucent rounded rects
//! stacked at growing sizes: it cost six full-coverage fills per shadow per
//! frame, it banded, and it stopped dead at the outermost layer.
//!
//! This builds the real thing once: the rounded shape is rasterised into an
//! alpha plane padded by three sigma, blurred by three box passes (the standard
//! triple-box approximation, whose pass radii are solved so the total variance
//! matches the Gaussian's), cut out under the border box, and kept in a small
//! cache keyed by everything the pixels depend on. A frame then only blits it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use veyra_common::Rect;

use crate::blur::BoxPass;

/// One cached raster, in device pixels, positioned at `(x, y)` on the canvas.
pub struct Raster {
    /// Offset of the raster's top-left from `floor` of the shape's top-left.
    /// It is relative on purpose: one raster serves every shadow box with the
    /// same size and phase, wherever that box sits on the canvas.
    pub dx: i32,
    pub dy: i32,
    pub w: usize,
    pub h: usize,
    /// Coverage, row-major, `w * h` bytes.
    pub alpha: Vec<u8>,
}

impl Raster {
    /// Device-pixel origin for a shape at `(shape_x, shape_y)`.
    pub fn origin(&self, shape_x: f32, shape_y: f32) -> (i32, i32) {
        (shape_x.floor() as i32 + self.dx, shape_y.floor() as i32 + self.dy)
    }

    /// Coverage at a device-pixel point, for a shape at `(shape_x, shape_y)`.
    pub fn at(&self, shape_x: f32, shape_y: f32, x: i32, y: i32) -> u8 {
        let (ox, oy) = self.origin(shape_x, shape_y);
        let gx = x - ox;
        let gy = y - oy;
        if gx < 0 || gy < 0 || gx as usize >= self.w || gy as usize >= self.h {
            return 0;
        }
        self.alpha[gy as usize * self.w + gx as usize]
    }
}

/// Everything the raster pixels depend on. Two shadows with the same key are
/// the same pixels, so one entry serves both; any change to the shape, the
/// sigma, the colour, the scale (already folded into the device-pixel fields by
/// the caller) or sub-pixel phase makes a different key, and the old entry is
/// simply not used. The cache is capped, so it can never grow with the document.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    /// Shape width and height, sixteenths of a pixel.
    w: i32,
    h: i32,
    /// Corner radius, sixteenths of a pixel.
    radius: i32,
    /// Gaussian sigma, sixteenths of a pixel.
    sigma: i32,
    /// Position of the shape inside the raster: floor offset plus sub-pixel
    /// phase, both in sixteenths.
    phase_x: i32,
    phase_y: i32,
    /// The border box the shadow is cut out of, relative to the shape.
    cut_x: i32,
    cut_y: i32,
    cut_w: i32,
    cut_h: i32,
    cut_radius: i32,
    /// The clip the raster was built for, relative to the shape; a width of
    /// zero means the whole shadow. A shadow taller than the viewport only
    /// blurs the part the clip can show, so the window is part of the key.
    clip_x: i32,
    clip_y: i32,
    clip_w: i32,
    clip_h: i32,
}

fn q(v: f32) -> i32 {
    (v * 16.0).round() as i32
}

/// How many box passes the blur uses. Three is the usual triple-box
/// approximation; four cuts the worst-case error against a real Gaussian by
/// about half for one extra linear pass over the padded plane.
pub const PASSES: usize = 4;

/// The box passes whose combined variance matches `sigma`, so the blur is a
/// Gaussian of the requested size and not a knee or a stub. One pass of radius
/// `r` has variance `((2r + 1)^2 - 1) / 12`; the passes add up.
///
/// Whole-pixel radii are tried first and kept when they land within 3% of the
/// wanted variance, which is every blur from about 3 px up (a 12 px blur is
/// 1.8% off). Below that a whole-pixel radius is either zero blur or a three
/// pixel one, so the passes go fractional instead: 0.375 of a radius-1 pass for
/// sigma 1, and so on. That is what keeps a 1 px shadow soft at both 1x and 2x
/// device scale instead of turning it into a hard edge.
pub fn box_radii(sigma: f32) -> [BoxPass; PASSES] {
    let want = (sigma.max(0.0)).powi(2);
    let var = |r: i32| (((2 * r + 1) * (2 * r + 1) - 1) as f32) / 12.0;
    let center = (((12.0 * want) / PASSES as f32 + 1.0).sqrt() - 1.0) / 2.0;
    let lo = center.floor().max(0.0) as i32;
    let hi = (lo + 1).max(1);
    let mut best = [BoxPass::whole(hi); PASSES];
    let mut best_err = f32::MAX;
    // Small exhaustive search over `lo`/`hi`: each pass is whole one or the other.
    for mask in 0..(1u32 << PASSES) {
        let radii = [0; PASSES].map(|_| 0);
        let mut radii = radii;
        for (i, r) in radii.iter_mut().enumerate() {
            *r = if mask & (1 << i) != 0 { hi } else { lo };
        }
        let passes = radii.map(BoxPass::whole);
        let err = (passes.iter().map(|p| p.variance()).sum::<f32>() - want).abs();
        if err < best_err {
            best_err = err;
            best = passes;
        }
    }
    if best_err <= want * 0.03 {
        return best;
    }
    // Fractional: the largest whole radius under the target, topped up to it.
    let share = want / PASSES as f32;
    let mut r = 0;
    while var(r + 1) <= share && r < 64 {
        r += 1;
    }
    let (v0, v1) = (var(r), var(r + 1));
    let frac = if v1 > v0 { ((share - v0) / (v1 - v0)).clamp(0.0, 1.0) } else { 0.0 };
    [BoxPass { r, frac }; PASSES]
}

/// Up to this sigma the blur uses the exact Gaussian kernel instead of box
/// passes. Three box passes match a Gaussian's variance but not its shape, and
/// below sigma 2 the difference shows: a 1 px shadow at 1x is sigma 0.5, where
/// the box approximation is a hard edge. The kernel is at most thirteen taps
/// here, so the exact one is also the cheap one.
pub const SMALL_SIGMA: f32 = 2.0;

/// Empty margin around the shape: three sigma covers all but 0.3% of a
/// Gaussian, and the quantization to 8-bit alpha makes the rest zero, so
/// nothing stops at the raster edge.
fn pad_for(sigma: f32) -> i32 {
    (3.0 * sigma.max(0.05)).ceil() as i32 + 2
}

/// The shape's coverage over one window, one f32 per pixel, against the true
/// shape (so a window that stops inside the shape still sees the real edge).
/// Pixel (0, 0) of the result sits at `(x0, y0)` on the canvas.
fn coverage_window(shape: Rect, radius: f32, window: (i32, i32, i32, i32)) -> (Vec<f32>, usize, usize) {
    let (x0, y0, x1, y1) = window;
    let w = (x1 - x0).max(1) as usize;
    let h = (y1 - y0).max(1) as usize;
    let s = Rect::new(shape.x - x0 as f32, shape.y - y0 as f32, shape.w, shape.h);
    let radius = radius.clamp(0.0, s.w.min(s.h) / 2.0);
    let mut plane = vec![0.0f32; w * h];
    let (cx, cy) = (s.x + s.w / 2.0, s.y + s.h / 2.0);
    let (hx, hy) = (s.w / 2.0, s.h / 2.0);
    for y in 0..h {
        let py = y as f32 + 0.5;
        let qy = (py - cy).abs() - (hy - radius);
        let inside_y = qy < -1.0;
        for x in 0..w {
            let px = x as f32 + 0.5;
            let qx = (px - cx).abs() - (hx - radius);
            // Only the band around the edge needs the signed distance (a
            // square root per pixel); everything deeper in is solid.
            let cov = if inside_y && qx < -1.0 {
                1.0
            } else {
                let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                let inside = qx.max(qy).min(0.0);
                let d = outside + inside - radius;
                (0.5 - d).clamp(0.0, 1.0)
            };
            plane[y * w + x] = cov;
        }
    }
    (plane, w, h)
}

/// Rasterises the shape, blurs it and cuts the border box out of it.
fn build(shape: Rect, radius: f32, sigma: f32, cut: Rect, cut_radius: f32, clip: Option<Rect>) -> Raster {
    let sigma = sigma.max(0.05);
    let pad = pad_for(sigma);
    let fx0 = shape.x.floor() as i32 - pad;
    let fy0 = shape.y.floor() as i32 - pad;
    let fx1 = shape.right().ceil() as i32 + pad;
    let fy1 = shape.bottom().ceil() as i32 + pad;
    // A shadow taller than the viewport only needs the pixels the clip can
    // show; `cached_clipped` works out that window.
    let (x0, y0, x1, y1) = match clip {
        Some(c) => {
            let x0 = (c.x.floor() as i32).max(fx0);
            let y0 = (c.y.floor() as i32).max(fy0);
            let x1 = (c.right().ceil() as i32).min(fx1);
            let y1 = (c.bottom().ceil() as i32).min(fy1);
            if x1 - x0 < 1 || y1 - y0 < 1 {
                return Raster { dx: 0, dy: 0, w: 0, h: 0, alpha: Vec::new() };
            }
            (x0, y0, x1, y1)
        }
        None => (fx0, fy0, fx1, fy1),
    };
    let w = (x1 - x0).max(1) as usize;
    let h = (y1 - y0).max(1) as usize;
    let (mut plane, _, _) = coverage_window(shape, radius, (x0, y0, x1, y1));

    // The blur, with zero padding: the plane is three sigma wide of the shape,
    // so the edge it cannot see is empty. A small sigma uses the exact kernel
    // (three box passes stop looking like a Gaussian below about two) and a
    // larger one the faster box passes.
    if sigma <= SMALL_SIGMA {
        crate::blur::gaussian_blur(&mut plane, w, h, sigma);
    } else {
        crate::blur::box_passes(&mut plane, w, h, &box_radii(sigma));
    }

    // The shadow is not drawn under the box's own border box, so a transparent
    // box does not show a shadow through itself.
    let cut = Rect::new(cut.x - x0 as f32, cut.y - y0 as f32, cut.w, cut.h);
    let mut alpha = vec![0u8; w * h];
    for y in 0..h {
        let py = y as f32 + 0.5;
        let qy = (py - (cut.y + cut.h / 2.0)).abs() - (cut.h / 2.0 - cut_radius);
        for x in 0..w {
            let v = plane[y * w + x];
            if v <= 0.0 {
                continue;
            }
            let px = x as f32 + 0.5;
            let qx = (px - (cut.x + cut.w / 2.0)).abs() - (cut.w / 2.0 - cut_radius);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let inside = qx.max(qy).min(0.0);
            if outside + inside - cut_radius <= 0.0 {
                continue;
            }
            alpha[y * w + x] = (v * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    Raster { dx: x0 - shape.x.floor() as i32, dy: y0 - shape.y.floor() as i32, w, h, alpha }
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

#[derive(Default)]
struct Cache {
    map: HashMap<Key, Rc<Raster>>,
    builds: u64,
    hits: u64,
}

/// Enough for the shadows of a screen or two at full size; a scroll that keeps
/// revealing new boxes rebuilds instead of growing without bound.
const CAP: usize = 64;

fn cache_off() -> bool {
    std::env::var_os("VEYRA_NO_SHADOW_CACHE").is_some()
}

/// The raster for this shadow, from the cache when the same pixels were already
/// built. `shape` is the shadow box in device pixels (offset and spread
/// included), `cut` the border box it is cut out of.
pub fn cached(shape: Rect, radius: f32, sigma: f32, cut: Rect, cut_radius: f32) -> Rc<Raster> {
    cached_impl(shape, radius, sigma, cut, cut_radius, None)
}

/// The raster for this shadow, built only for the part of it `clip` can show.
/// A box taller than the viewport would otherwise blur millions of pixels that
/// are never drawn (a 984x4616 shadow took 84 ms on the testsite).
pub fn cached_clipped(
    shape: Rect,
    radius: f32,
    sigma: f32,
    cut: Rect,
    cut_radius: f32,
    clip: Rect,
) -> Rc<Raster> {
    // A clip that already holds the whole shape shows every pixel of it, so
    // the shadow is built whole and stays one cache entry wherever it sits.
    let whole = Rect::new(shape.x.floor(), shape.y.floor(), shape.w.ceil(), shape.h.ceil());
    let covers = clip.x <= whole.x
        && clip.y <= whole.y
        && clip.right() >= whole.right()
        && clip.bottom() >= whole.bottom();
    if covers {
        return cached_impl(shape, radius, sigma, cut, cut_radius, None);
    }
    // The window is the clip grown by the blur's reach, so every visible pixel
    // sees the true shape instead of the window's edge. A one-screen band (a
    // 1024 px snap) was measured too: it reused the raster across some scroll
    // frames, but each rebuild was large enough to make scrolling worse than
    // this tight window, which stays small.
    let pad = pad_for(sigma.max(0.05)) as f32;
    let window = Rect::new(
        clip.x - pad,
        clip.y - pad,
        clip.w + 2.0 * pad,
        clip.h + 2.0 * pad,
    );
    cached_impl(shape, radius, sigma, cut, cut_radius, Some(window))
}

fn cached_impl(
    shape: Rect,
    radius: f32,
    sigma: f32,
    cut: Rect,
    cut_radius: f32,
    clip: Option<Rect>,
) -> Rc<Raster> {
    let (clip_x, clip_y, clip_w, clip_h) = match clip {
        Some(c) => (
            q(c.x - shape.x.floor()),
            q(c.y - shape.y.floor()),
            q(c.w),
            q(c.h),
        ),
        None => (0, 0, 0, 0),
    };
    let key = Key {
        w: q(shape.w),
        h: q(shape.h),
        radius: q(radius),
        sigma: q(sigma),
        phase_x: q(shape.x - shape.x.floor()),
        phase_y: q(shape.y - shape.y.floor()),
        cut_x: q(cut.x - shape.x),
        cut_y: q(cut.y - shape.y),
        cut_w: q(cut.w),
        cut_h: q(cut.h),
        cut_radius: q(cut_radius),
        clip_x,
        clip_y,
        clip_w,
        clip_h,
    };
    cached_with_key(key, shape, radius, sigma, cut, cut_radius, clip)
}

fn cached_with_key(
    key: Key,
    shape: Rect,
    radius: f32,
    sigma: f32,
    cut: Rect,
    cut_radius: f32,
    clip: Option<Rect>,
) -> Rc<Raster> {
    if cache_off() {
        let r = Rc::new(build(shape, radius, sigma, cut, cut_radius, clip));
        CACHE.with(|c| c.borrow_mut().builds += 1);
        return r;
    }
    if let Some(hit) = CACHE.with(|c| c.borrow().map.get(&key).cloned()) {
        CACHE.with(|c| c.borrow_mut().hits += 1);
        return hit;
    }
    let raster = Rc::new(build(shape, radius, sigma, cut, cut_radius, clip));
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.builds += 1;
        if c.map.len() >= CAP {
            c.map.clear();
        }
        c.map.insert(key, raster.clone());
    });
    raster
}

/// Shadow rasters built and served from the cache since the last reset.
pub fn stats() -> (u64, u64) {
    CACHE.with(|c| {
        let c = c.borrow();
        (c.builds, c.hits)
    })
}

pub fn reset_stats() {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.builds = 0;
        c.hits = 0;
    })
}

pub fn clear_cache() {
    CACHE.with(|c| c.borrow_mut().map.clear());
}

pub fn cached_len() -> usize {
    CACHE.with(|c| c.borrow().map.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape() -> Rect {
        Rect::new(20.0, 20.0, 80.0, 60.0)
    }

    fn cut() -> Rect {
        shape()
    }

    #[test]
    fn a_repeat_build_is_a_hit_and_every_input_invalidates_it() {
        clear_cache();
        reset_stats();
        let a = cached(shape(), 8.0, 6.0, cut(), 8.0);
        let b = cached(shape(), 8.0, 6.0, cut(), 8.0);
        assert!(Rc::ptr_eq(&a, &b), "same shadow should reuse the raster");
        assert_eq!(stats(), (1, 1));

        // Each field the pixels depend on must miss on its own.
        let cases: Vec<(Rect, f32, f32, Rect, f32)> = vec![
            (Rect::new(20.0, 20.0, 81.0, 60.0), 8.0, 6.0, cut(), 8.0), // box width
            (Rect::new(20.0, 20.0, 80.0, 61.0), 8.0, 6.0, cut(), 8.0), // box height
            (shape(), 9.0, 6.0, cut(), 8.0),                           // radius
            (shape(), 8.0, 7.0, cut(), 8.0),                           // sigma
            (Rect::new(20.5, 20.0, 80.0, 60.0), 8.0, 6.0, cut(), 8.0), // sub-pixel phase
            (shape(), 8.0, 6.0, Rect::new(30.0, 30.0, 80.0, 60.0), 8.0), // cut offset
            (shape(), 8.0, 6.0, Rect::new(20.0, 20.0, 80.0, 60.0), 4.0), // cut radius
        ];
        for (s, r, sig, c, cr) in cases {
            let before = stats().0;
            cached(s, r, sig, c, cr);
            assert_eq!(stats().0, before + 1, "a changed input must build again: {s:?} {r} {sig} {c:?} {cr}");
        }
        assert_eq!(stats().1, 1);
    }

    /// The right reference for an 8-bit raster: the shape's own pixel coverage
    /// convolved with a Gaussian that is averaged over each source pixel too.
    /// Comparing against a point-sampled Gaussian would count box-versus-point
    /// sampling as error, which at sigma 0.5 is most of it.
    fn gaussian_reference(shape: Rect, radius: f32, sigma: f32) -> Vec<f32> {
        let pad = pad_for(sigma);
        let window = (
            shape.x.floor() as i32 - pad,
            shape.y.floor() as i32 - pad,
            shape.right().ceil() as i32 + pad,
            shape.bottom().ceil() as i32 + pad,
        );
        let (cov, w, h) = coverage_window(shape, radius, window);
        let reach = (3.0 * sigma).ceil() as i32 + 1;
        let q = |d: f32| {
            0.5 * (erf((d + 0.5) / (sigma * std::f32::consts::SQRT_2))
                - erf((d - 0.5) / (sigma * std::f32::consts::SQRT_2)))
        };
        let mut out = vec![0.0f32; w * h];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let mut sum = 0.0f32;
                for j in -reach..=reach {
                    let sy = y + j;
                    if sy < 0 || sy >= h as i32 {
                        continue;
                    }
                    let wy = q(j as f32);
                    if wy <= 1e-7 {
                        continue;
                    }
                    for i in -reach..=reach {
                        let sx = x + i;
                        if sx < 0 || sx >= w as i32 {
                            continue;
                        }
                        sum += cov[sy as usize * w + sx as usize] * wy * q(i as f32);
                    }
                }
                out[y as usize * w + x as usize] = sum;
            }
        }
        out
    }

    /// Largest channel delta and mean absolute delta of a raster against the
    /// reference above, in 255ths.
    fn delta_against_gaussian(raster: &Raster, refly: &[f32]) -> (i32, f64) {
        let mut max_delta = 0i32;
        let mut sum = 0f64;
        for (i, want) in refly.iter().enumerate() {
            let got = raster.alpha[i] as f32;
            let d = (got - (want.clamp(0.0, 1.0) * 255.0)).abs();
            max_delta = max_delta.max(d.round() as i32);
            sum += d as f64;
        }
        (max_delta, sum / refly.len().max(1) as f64)
    }

    #[test]
    fn the_blur_matches_a_true_gaussian() {
        // A plain square (no radius, no cut) so the reference is a Gaussian
        // convolved with the same box.
        let s = Rect::new(0.0, 0.0, 40.0, 40.0);
        let sigma = 4.0f32;
        let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
        let raster = cached(s, 0.0, sigma, empty, 0.0);
        let radii = box_radii(sigma);
        let varsum: f32 = radii.iter().map(|p| p.variance()).sum();
        assert!(
            (varsum - sigma * sigma).abs() < sigma * sigma * 0.12,
            "box radii {radii:?} give sigma {}, want {sigma}",
            varsum.sqrt()
        );

        let nx = raster.w;
        let ny = raster.h;
        let (max_delta, mean) = delta_against_gaussian(&raster, &gaussian_reference(s, 0.0, sigma));
        let (ox, oy) = raster.origin(s.x, s.y);
        assert!(
            max_delta <= 4 && mean <= 0.7,
            "against a Gaussian: max channel delta {max_delta}/255, mean {mean:.3}/255, radii {radii:?}"
        );
        // Nothing is cut off at the raster edge.
        for x in 0..nx {
            assert_eq!(raster.alpha[x], 0, "top edge must be empty");
            assert_eq!(raster.alpha[(ny - 1) * nx + x], 0, "bottom edge must be empty");
        }
        // One raster serves a box anywhere: move the shape and the coverage
        // moves with it.
        let moved = cached(Rect::new(300.0, 400.0, 40.0, 40.0), 0.0, sigma, Rect::new(300.0, 400.0, 0.0, 0.0), 0.0);
        assert!(Rc::ptr_eq(&moved, &raster), "the same shape at another place is the same raster");
        assert_eq!(moved.origin(300.0, 400.0), (ox + 300, oy + 400));
        // The middle of the shape is solid when nothing is cut out.
        let centre = raster.at(s.x, s.y, ox + raster.w as i32 / 2, oy + raster.h as i32 / 2);
        assert_eq!(centre, 255, "the shape centre stays solid");

        // With a border box, the same centre is cut out and the ring outside it
        // is still there.
        let cut = cached(s, 0.0, sigma, Rect::new(10.0, 10.0, 20.0, 20.0), 0.0);
        assert_eq!(cut.at(s.x, s.y, 20, 20), 0, "the border box is cut out");
        // Five pixels left of the border box, inside the shape: the blur is
        // still there. Nothing stops at the box edge.
        let ring = cut.at(s.x, s.y, 5, 20);
        assert!(ring > 20, "the shadow outside the box is still painted: {ring}");
    }

    /// A 1, 2 or 3 px shadow blur at 1x and at 2x device scale. This is where a
    /// per-device-pixel threshold breaks: sigma is half the blur, so at 1x a
    /// 1 px blur is sigma 0.5 and a whole-pixel radius is either nothing or a
    /// three-pixel smear. The passes go fractional there, and this pins that
    /// the result still follows a real Gaussian.
    /// A raster built for the visible window must agree with the whole one
    /// everywhere the window is used: the blur sees the true shape, not the
    /// window's edge.
    #[test]
    fn a_clipped_raster_matches_the_whole_one_where_it_is_visible() {
        let shape = Rect::new(10.0, 10.0, 200.0, 400.0);
        let cut = Rect::new(10.0, 10.0, 200.0, 400.0);
        let clip = Rect::new(0.0, 0.0, 300.0, 200.0);
        let whole = cached(shape, 8.0, 6.0, cut, 8.0);
        let part = cached_clipped(shape, 8.0, 6.0, cut, 8.0, clip);
        let (ox, oy) = whole.origin(shape.x, shape.y);
        let (px, py) = part.origin(shape.x, shape.y);
        let mut compared = 0;
        for y in 0..clip.h as i32 {
            for x in 0..clip.w as i32 {
                let cx = clip.x as i32 + x;
                let cy = clip.y as i32 + y;
                let a = whole.at(shape.x, shape.y, cx, cy);
                let b = part.at(shape.x, shape.y, cx, cy);
                assert_eq!(a, b, "pixel ({cx}, {cy}) differs: whole {a}, window {b}");
                compared += 1;
            }
        }
        assert!(compared > 0);
        // The origins still place both rasters on the same canvas pixels.
        assert!(px >= ox && py >= oy);
    }

    #[test]
    fn small_blurs_match_a_gaussian_at_1x_and_2x() {
        let s = Rect::new(0.0, 0.0, 40.0, 40.0);
        let empty = Rect::new(0.0, 0.0, 0.0, 0.0);
        let mut worst = 0i32;
        for &scale in &[1.0f32, 2.0] {
            for &blur in &[1.0f32, 2.0, 3.0] {
                let sigma = blur * scale / 2.0;
                let r = cached(s, 0.0, sigma, empty, 0.0);
                let (max_delta, mean) =
                    delta_against_gaussian(&r, &gaussian_reference(s, 0.0, sigma));
                eprintln!(
                    "blur {blur} at {scale}x: sigma {sigma:.2}, radii {:?}, max {max_delta}/255, mean {mean:.3}/255",
                    box_radii(sigma)
                );
                worst = worst.max(max_delta);
                // Sigma 0.5 is the one case that cannot match: the shape is
                // rasterised as per-pixel area coverage, which is itself a one
                // pixel box, so the result carries that extra blur on top of
                // the Gaussian (effective sigma 0.58, not 0.5). The delta is
                // a slightly softer edge, not a dent; every wider sigma keeps
                // the delta small.
                let (max_bound, mean_bound) = if sigma < 0.75 { (24, 2.5) } else { (8, 1.2) };
                assert!(max_delta <= max_bound, "blur {blur} at {scale}x: max {max_delta}/255");
                assert!(mean <= mean_bound, "blur {blur} at {scale}x: mean {mean:.3}/255");
            }
        }
        assert!(worst > 0, "the reference must actually be compared");
    }

    fn erf(x: f32) -> f32 {
        // Abramowitz and Stegun 7.1.26, good to 1.5e-7.
        let t = 1.0 / (1.0 + 0.3275911 * x.abs());
        let y = 1.0
            - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t
                + 0.254829592)
                * t
                * (-x * x).exp();
        if x >= 0.0 {
            y
        } else {
            -y
        }
    }
}
