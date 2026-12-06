//! Classify a Chrome/Veyra screenshot pair into cause buckets.
//!
//!   cargo run --release -p veyra-paint --example diff_classes -- \
//!       chrome.png veyra.png > classes.json
//!
//! This is deliberately a coarse tool. It bands the page into 24px strips and
//! uses local shift matching plus ink/colour tests, because a pixel diff alone
//! cannot tell a missing table from a one-pixel baseline shift. Rows are
//! stitched into short ranges in the JSON so a human can inspect the worst
//! examples. Areas are approximate: a band's differing-pixel count is assigned
//! whole to its dominant class.
use std::collections::BTreeMap;

const TOLERANCE: u8 = 24;
const BAND: usize = 24;
const SHIFT: i32 = 10;

fn load(path: &str) -> (usize, usize, Vec<u8>) {
    let image = image::open(path)
        .unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
        .to_rgba8();
    let (w, h) = image.dimensions();
    (w as usize, h as usize, image.into_raw())
}

fn px(data: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] {
    let i = (y * w + x) * 4;
    [data[i], data[i + 1], data[i + 2], data[i + 3]]
}

fn diff(a: [u8; 4], b: [u8; 4]) -> bool {
    a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1])).max(a[2].abs_diff(b[2])) > TOLERANCE
        || a[3].abs_diff(b[3]) > TOLERANCE
}

fn lum(p: [u8; 4]) -> i32 {
    (p[0] as i32 * 299 + p[1] as i32 * 587 + p[2] as i32 * 114) / 1000
}

/// Count edges in a band: neighbouring luminance delta above 24. Text has many
/// edges; a flat colour or an image gradient has fewer per pixel.
fn edge_count(data: &[u8], w: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> usize {
    let mut n = 0;
    let h = data.len() / (w * 4);
    for y in y0..y1.min(h) {
        for x in x0..x1.saturating_sub(1).min(w) {
            if (lum(px(data, w, x, y)) - lum(px(data, w, x + 1, y))).abs() > 24 {
                n += 1;
            }
        }
    }
    n
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: diff_classes <chrome.png> <veyra.png>");
        std::process::exit(2);
    }
    let (aw, ah, a) = load(&args[0]);
    let (bw, bh, b) = load(&args[1]);
    let w = aw.max(bw);
    let h = ah.max(bh);
    let get = |data: &[u8], dw: usize, dh: usize, x: usize, y: usize| -> [u8; 4] {
        if x < dw && y < dh {
            px(data, dw, x, y)
        } else {
            [255, 255, 255, 255]
        }
    };

    struct Stat {
        pixels: usize,
        bands: usize,
        rows: Vec<(usize, usize)>,
    }
    let mut classes: BTreeMap<&'static str, Stat> = BTreeMap::new();
    let mut total = 0usize;

    let mut y0 = 0usize;
    while y0 < h {
        let y1 = (y0 + BAND).min(h);
        let mut count = 0usize;
        let mut minx = w;
        let mut maxx = 0usize;
        let mut lum_close = 0usize;
        let mut color_diff = 0usize;
        for y in y0..y1 {
            for x in 0..w {
                let pa = get(&a, aw, ah, x, y);
                let pb = get(&b, bw, bh, x, y);
                if diff(pa, pb) {
                    count += 1;
                    minx = minx.min(x);
                    maxx = maxx.max(x);
                    let dl = (lum(pa) - lum(pb)).abs();
                    let dc = pa[0]
                        .abs_diff(pb[0])
                        .max(pa[1].abs_diff(pb[1]))
                        .max(pa[2].abs_diff(pb[2]));
                    if dl < 12 && dc > TOLERANCE {
                        lum_close += 1;
                    }
                    if dc > TOLERANCE {
                        color_diff += 1;
                    }
                }
            }
        }
        if count < 20 {
            y0 = y1;
            continue;
        }
        total += count;
        let bx0 = minx.saturating_sub(8);
        let bx1 = (maxx + 9).min(w);
        let sy0 = y0.saturating_sub(SHIFT as usize);
        let sy1 = (y1 + SHIFT as usize).min(h);
        let sx0 = bx0.saturating_sub(SHIFT as usize);
        let sx1 = (bx1 + SHIFT as usize).min(w);

        // Row and column ink projections. A baseline/leading shift moves the
        // text rows; a spacing/advance error moves the columns.
        let row_profile = |data: &[u8], dw: usize, dh: usize| -> Vec<i32> {
            (sy0..sy1)
                .map(|y| edge_count(data, dw, sx0, sx1, y, (y + 1).min(dh)) as i32)
                .collect()
        };
        let ca = row_profile(&a, aw, ah);
        let cb = row_profile(&b, bw, bh);
        let width = sx1.saturating_sub(sx0).max(1) as f32;
        let mut best_dy = 0i32;
        let mut best_dy_gain = 0f32;
        let base_dy: f32 = ca.iter().map(|v| *v as f32).sum::<f32>() / width;
        for dy in -(SHIFT as i32)..=(SHIFT as i32) {
            if dy == 0 {
                continue;
            }
            let mut sad = 0f32;
            let mut n = 0f32;
            for (i, va) in ca.iter().enumerate() {
                let j = i as i32 + dy;
                if j >= 0 && (j as usize) < cb.len() {
                    sad += (*va - cb[j as usize]).abs() as f32;
                    n += 1.0;
                }
            }
            if n == 0.0 {
                continue;
            }
            let gain = 1.0 - (sad / n) / base_dy.max(1.0);
            if gain > best_dy_gain {
                best_dy_gain = gain;
                best_dy = dy;
            }
        }
        let col_profile = |data: &[u8], dw: usize| -> Vec<i32> {
            (sx0..sx1)
                .map(|x| edge_count(data, dw, x, (x + 1).min(dw), sy0, sy1) as i32)
                .collect()
        };
        let va = col_profile(&a, aw);
        let vb = col_profile(&b, bw);
        let height = sy1.saturating_sub(sy0).max(1) as f32;
        let mut best_dx = 0i32;
        let mut best_dx_gain = 0f32;
        let base_dx: f32 = va.iter().map(|v| *v as f32).sum::<f32>() / height;
        for dx in -(SHIFT as i32)..=(SHIFT as i32) {
            if dx == 0 {
                continue;
            }
            let mut sad = 0f32;
            let mut n = 0f32;
            for (i, va) in va.iter().enumerate() {
                let j = i as i32 + dx;
                if j >= 0 && (j as usize) < vb.len() {
                    sad += (*va - vb[j as usize]).abs() as f32;
                    n += 1.0;
                }
            }
            if n == 0.0 {
                continue;
            }
            let gain = 1.0 - (sad / n) / base_dx.max(1.0);
            if gain > best_dx_gain {
                best_dx_gain = gain;
                best_dx = dx;
            }
        }

        // A projection peak can be spurious. Verify the candidate on pixels:
        // how much does the band difference fall when moved by (dx,dy)?
        let shifted_match = |dx: i32, dy: i32| -> f32 {
            let mut same = 0usize;
            let mut seen = 0usize;
            for y in sy0..sy1 {
                for x in sx0..sx1 {
                    let xb = x as i32 + dx;
                    let yb = y as i32 + dy;
                    if xb < 0 || yb < 0 || xb as usize >= bw || yb as usize >= bh {
                        continue;
                    }
                    seen += 1;
                    if !diff(get(&a, aw, ah, x, y), get(&b, bw, bh, xb as usize, yb as usize)) {
                        same += 1;
                    }
                }
            }
            if seen == 0 {
                1.0
            } else {
                same as f32 / seen as f32
            }
        };
        let base_match = shifted_match(0, 0);
        let dy_match = if best_dy != 0 {
            shifted_match(0, best_dy)
        } else {
            base_match
        };
        let dx_match = if best_dx != 0 {
            shifted_match(best_dx, 0)
        } else {
            base_match
        };
        let dy_gain = dy_match - base_match;
        let dx_gain = dx_match - base_match;

        let ink_a = edge_count(&a, aw, bx0, bx1, y0, y1);
        let ink_b = edge_count(&b, bw, bx0, bx1, y0, y1);
        let area = (bx1 - bx0).max(1) * (y1 - y0).max(1);
        let max_ink = ink_a.max(ink_b) as f32;
        let min_ink = ink_a.min(ink_b) as f32;
        let edge_density = max_ink / area as f32;
        let color_only = lum_close as f32 / count as f32;
        let class = if dy_gain > 0.18 && dy_gain >= dx_gain && best_dy != 0 {
            if edge_density < 0.008 {
                "block-offset"
            } else {
                "text-vertical-shift"
            }
        } else if dx_gain > 0.18 && best_dx != 0 {
            "text-horizontal-shift"
        } else if color_only > 0.5 && color_diff as f32 / count as f32 > 0.8 {
            "colour-background"
        } else if min_ink < max_ink * 0.15 && max_ink > 40.0 {
            if edge_density > 0.006 {
                if ink_a > ink_b {
                    "missing-text"
                } else {
                    "extra-text"
                }
            } else if ink_a > ink_b {
                "missing-content"
            } else {
                "extra-content"
            }
        } else if edge_density < 0.006 && count > 80 {
            "wrong-image-icon"
        } else if dy_gain > 0.08 && best_dy != 0 {
            "block-offset"
        } else if dx_gain > 0.08 && best_dx != 0 {
            "text-horizontal-shift"
        } else {
            "text-size-weight"
        };
        let entry = classes.entry(class).or_insert(Stat {
            pixels: 0,
            bands: 0,
            rows: Vec::new(),
        });
        entry.pixels += count;
        entry.bands += 1;
        if entry.rows.last() != Some(&(y0, y1)) {
            entry.rows.push((y0, y1));
        }
        y0 = y1;
    }

    let mut out = format!("{{\"width\":{w},\"height\":{h},\"totalDiff\":{total},\"classes\":{{");
    for (i, (name, stat)) in classes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "\"{name}\":{{\"pixels\":{},\"bands\":{},\"rows\":[",
            stat.pixels, stat.bands
        ));
        for (j, (a, b)) in stat.rows.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str(&format!("[{a},{b}]"));
        }
        out.push_str("]}");
    }
    out.push_str("}}");
    println!("{out}");
}
