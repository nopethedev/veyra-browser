//! Separable box blur shared by canvas shadows and SVG filters.
//!
//! A triangle-kernel approximation is plenty for a shadow or a blur filter,
//! and keeping one implementation means both paths soften the same way.

/// Blurs a single-channel alpha/colour plane in place.
pub fn box_blur_alpha(alpha: &mut [f32], width: usize, height: usize, radius: i32) {
    if radius <= 0 || width == 0 || height == 0 {
        return;
    }
    let mut tmp = vec![0.0f32; alpha.len()];
    let r = radius as isize;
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
