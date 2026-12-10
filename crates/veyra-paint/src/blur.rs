//! Separable box blur shared by canvas shadows and SVG filters.
//!
//! A triangle-kernel approximation is plenty for a shadow or a blur filter,
//! and keeping one implementation means both paths soften the same way.

/// Blurs a single-channel alpha/colour plane in place.
pub fn box_blur_alpha(alpha: &mut [f32], width: usize, height: usize, radius: i32) {
    box_blur_alpha_xy(alpha, width, height, radius, radius);
}

/// One box pass: a whole-pixel radius `r`, plus `frac` of the pass with radius
/// `r + 1`. A radius that lands between two pixels is needed whenever the blur
/// is small: a 1 px blur at 1x device scale is sigma 0.5, and whole-pixel radii
/// there give either no blur at all or a three-pixel one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxPass {
    pub r: i32,
    pub frac: f32,
}

impl BoxPass {
    pub fn whole(r: i32) -> BoxPass {
        BoxPass { r, frac: 0.0 }
    }

    /// Variance one pass of this kernel adds, `((2r+1)^2 - 1) / 12` for a whole
    /// radius and the linear blend of the two neighbours otherwise.
    pub fn variance(&self) -> f32 {
        let v = |r: i32| (((2 * r + 1) * (2 * r + 1) - 1) as f32) / 12.0;
        v(self.r) * (1.0 - self.frac) + v(self.r + 1) * self.frac
    }
}

/// Several box passes over one plane, horizontal and vertical per pass, reusing
/// one scratch plane and multiplying by the reciprocal window instead of
/// dividing per pixel. Same zero-padded window as `box_blur_alpha_xy`; it exists
/// separately because a shadow rebuild runs it repeatedly over a padded plane
/// and the divisions there were most of the cost.
pub fn box_passes(alpha: &mut [f32], width: usize, height: usize, passes: &[BoxPass]) {
    if width == 0 || height == 0 || passes.is_empty() || alpha.len() < width * height {
        return;
    }
    let mut tmp = vec![0.0f32; width * height];
    for pass in passes {
        let frac = pass.frac.clamp(0.0, 1.0);
        if frac <= 0.0 {
            integer_pass(alpha, &mut tmp, width, height, pass.r.max(0));
        } else if frac >= 1.0 {
            integer_pass(alpha, &mut tmp, width, height, pass.r.max(0) + 1);
        } else {
            // Blend the two neighbouring whole-radius passes.
            let mut lo = alpha.to_vec();
            integer_pass(&mut lo, &mut tmp, width, height, pass.r.max(0));
            let mut hi = alpha.to_vec();
            integer_pass(&mut hi, &mut tmp, width, height, pass.r.max(0) + 1);
            let a = 1.0 - frac;
            for i in 0..alpha.len() {
                alpha[i] = lo[i] * a + hi[i] * frac;
            }
        }
    }
}

/// A true separable Gaussian, zero padded at the edges, for the small sigmas
/// where three box passes are not a Gaussian at all. At sigma 0.5 the box
/// approximation puts almost all of its mass in the centre pixel, so a 1 px
/// shadow came out as a hard edge. The kernel is short there (three sigma is
/// at most six pixels), so the exact kernel is the cheap option.
pub fn gaussian_blur(alpha: &mut [f32], width: usize, height: usize, sigma: f32) {
    if sigma <= 0.0 || width == 0 || height == 0 || alpha.len() < width * height {
        return;
    }
    let reach = (3.0 * sigma).ceil() as i32;
    let mut kernel: Vec<f32> = (-reach..=reach)
        .map(|i| (-(i as f32).powi(2) / (2.0 * sigma * sigma)).exp())
        .collect();
    let sum: f32 = kernel.iter().sum();
    for k in kernel.iter_mut() {
        *k /= sum;
    }
    let w = width as isize;
    let h = height as isize;
    let mut tmp = vec![0.0f32; width * height];
    for y in 0..h {
        let row = y as usize * width;
        for x in 0..w {
            let mut acc = 0.0f32;
            for (k, weight) in kernel.iter().enumerate() {
                let sx = x + k as isize - reach as isize;
                if sx >= 0 && sx < w {
                    acc += alpha[row + sx as usize] * weight;
                }
            }
            tmp[row + x as usize] = acc;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut acc = 0.0f32;
            for (k, weight) in kernel.iter().enumerate() {
                let sy = y + k as isize - reach as isize;
                if sy >= 0 && sy < h {
                    acc += tmp[sy as usize * width + x as usize] * weight;
                }
            }
            alpha[y as usize * width + x as usize] = acc;
        }
    }
}

/// One whole-pixel box pass, horizontal then vertical, in place.
fn integer_pass(alpha: &mut [f32], tmp: &mut [f32], width: usize, height: usize, radius: i32) {
    let r = radius as isize;
    if r <= 0 {
        return;
    }
    let w = width as isize;
    let h = height as isize;
    {
        let inv = 1.0 / (2 * r + 1) as f32;
        // Horizontal: the window slides along a row, so every read is in cache.
        for y in 0..h {
            let row = y as usize * width;
            let mut sum = 0.0f32;
            for x in 0..=r.min(w - 1) {
                sum += alpha[row + x as usize];
            }
            for x in 0..w {
                tmp[row + x as usize] = sum * inv;
                let out = x - r;
                if out >= 0 {
                    sum -= alpha[row + out as usize];
                }
                let add = x + r + 1;
                if add < w {
                    sum += alpha[row + add as usize];
                }
            }
        }
        // Vertical: keep one running sum per column and walk the rows, so the
        // plane is read in order instead of striding down a column.
        let mut acc = vec![0.0f32; width];
        for y in 0..=r.min(h - 1) {
            let row = y as usize * width;
            for x in 0..width {
                acc[x] += tmp[row + x];
            }
        }
        for y in 0..h {
            let row = y as usize * width;
            for x in 0..width {
                alpha[row + x] = acc[x] * inv;
            }
            let out = y - r;
            if out >= 0 {
                let out = out as usize * width;
                for x in 0..width {
                    acc[x] -= tmp[out + x];
                }
            }
            let add = y + r + 1;
            if add < h {
                let add = add as usize * width;
                for x in 0..width {
                    acc[x] += tmp[add + x];
                }
            }
        }
    }
}

/// Separable box blur with independent horizontal and vertical radii. SVG
/// `primitiveUnits="objectBoundingBox"` scales the two `stdDeviation`
/// components by the object's width and height, so a square blur is not
/// generally correct.
pub fn box_blur_alpha_xy(
    alpha: &mut [f32],
    width: usize,
    height: usize,
    radius_x: i32,
    radius_y: i32,
) {
    if (radius_x <= 0 && radius_y <= 0) || width == 0 || height == 0 {
        return;
    }
    let mut tmp = vec![0.0f32; alpha.len()];
    let r = radius_x.max(0) as isize;
    for y in 0..height {
        let mut sum = 0.0f32;
        for x in -r..=r {
            if x >= 0 && (x as usize) < width {
                sum += alpha[y * width + x as usize];
            }
        }
        for x in 0..width {
            tmp[y * width + x] = sum / (r * 2 + 1) as f32;
            let out = x as isize - r;
            let add = x as isize + r + 1;
            if out >= 0 {
                sum -= alpha[y * width + out as usize];
            }
            if add < width as isize {
                sum += alpha[y * width + add as usize];
            }
        }
    }
    let r = radius_y.max(0) as isize;
    for x in 0..width {
        let mut sum = 0.0f32;
        for y in -r..=r {
            if y >= 0 && (y as usize) < height {
                sum += tmp[y as usize * width + x];
            }
        }
        for y in 0..height {
            alpha[y * width + x] = sum / (r * 2 + 1) as f32;
            let out = y as isize - r;
            let add = y as isize + r + 1;
            if out >= 0 {
                sum -= tmp[out as usize * width + x];
            }
            if add < height as isize {
                sum += tmp[add as usize * width + x];
            }
        }
    }
}
