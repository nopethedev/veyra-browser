//! Separable box blur shared by canvas shadows and SVG filters.
//!
//! A triangle-kernel approximation is plenty for a shadow or a blur filter,
//! and keeping one implementation means both paths soften the same way.

/// Blurs a single-channel alpha/colour plane in place.
pub fn box_blur_alpha(alpha: &mut [f32], width: usize, height: usize, radius: i32) {
    box_blur_alpha_xy(alpha, width, height, radius, radius);
}

/// Several box passes over one plane, horizontal and vertical per pass, reusing
/// one scratch plane and multiplying by the reciprocal window instead of
/// dividing per pixel. Same zero-padded window as `box_blur_alpha_xy`; it exists
/// separately because a shadow rebuild runs it eight times over a padded plane
/// and the divisions there were most of the cost.
pub fn box_passes(alpha: &mut [f32], width: usize, height: usize, radii: &[i32]) {
    if width == 0 || height == 0 || radii.is_empty() || alpha.len() < width * height {
        return;
    }
    let w = width as isize;
    let h = height as isize;
    let mut tmp = vec![0.0f32; width * height];
    for &radius in radii {
        let r = radius.max(0) as isize;
        if r == 0 {
            continue;
        }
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
