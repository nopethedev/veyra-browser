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

/// Contiguous rows that contain horizontal edges, with one- or two-row gaps
/// bridged. A text line is a run; a line of small text is usually 8-20 rows.
/// This is deliberately only a line detector: it does not try to read glyphs.
fn line_runs(
    data: &[u8],
    w: usize,
    h: usize,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start = None;
    let mut last = y0;
    for y in y0..y1.min(h) {
        let edges = edge_count(data, w, x0, x1, y, y + 1);
        if edges > 0 {
            if start.is_none() {
                start = Some(y);
            }
            last = y;
        } else if let Some(s) = start {
            if y > last + 2 {
                runs.push((s, last + 1));
                start = None;
            }
        }
    }
    if let Some(s) = start {
        runs.push((s, last + 1));
    }
    runs
}

/// First and last column with a horizontal edge inside a band. This is the
/// visible text extent; glyph rasterisation changes interior pixels but not
/// where a line starts or ends, while an advance error moves the right edge.
fn horizontal_extent(
    data: &[u8],
    w: usize,
    h: usize,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> Option<(usize, usize)> {
    let mut lo = None;
    let mut hi = None;
    for x in x0..x1.min(w) {
        let e = edge_count(data, w, x, (x + 2).min(w), y0, y1.min(h));
        if std::env::var_os("DIFF_CLASSES_DEBUG_PIX").is_some() && (x == 308 || x == 494) {
            eprintln!("x={x} y={y0}-{y1} edges={e}");
        }
        if e > 0 {
            lo.get_or_insert(x);
            hi = Some(x);
        }
    }
    match (lo, hi) {
        (Some(lo), Some(hi)) if hi > lo => Some((lo, hi)),
        _ => None,
    }
}

fn median_pitch(runs: &[(usize, usize)]) -> Option<f32> {
    if runs.len() < 2 {
        return None;
    }
    let mut gaps: Vec<f32> = runs.windows(2).map(|p| (p[1].0 - p[0].0) as f32).collect();
    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(gaps[gaps.len() / 2])
}

/// Split the old catch-all `text-size-weight` band by measurable geometry.
///
/// The four sub-classes answer different questions, in this order:
/// - line height/pitch changed: a genuine font-size (or used metrics) mismatch;
/// - line count changed without a scale change: a wrap breakpoint moved;
/// - left edge held but the right edge moved: advance widths differ;
/// - both extents held but interior pixels changed: a different glyph face
///   (fallback) if the deltas are strong, otherwise glyph rasterisation.
/// A band can contain both text and an icon; the extent test keeps those out of
/// the advance bucket unless the text itself changed width.
fn classify_text(
    a: &[u8],
    aw: usize,
    ah: usize,
    b: &[u8],
    bw: usize,
    bh: usize,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    hard_ratio: f32,
) -> &'static str {
    let runs_a = line_runs(a, aw, ah, x0, x1, y0, y1);
    let runs_b = line_runs(b, bw, bh, x0, x1, y0, y1);
    let height_a = if runs_a.is_empty() {
        0.0
    } else {
        runs_a.iter().map(|r| (r.1 - r.0) as f32).sum::<f32>() / runs_a.len() as f32
    };
    let height_b = if runs_b.is_empty() {
        0.0
    } else {
        runs_b.iter().map(|r| (r.1 - r.0) as f32).sum::<f32>() / runs_b.len() as f32
    };
    let height_ratio = if height_a > 0.0 {
        (height_b / height_a).clamp(0.5, 2.0)
    } else {
        1.0
    };
    let height_delta = (height_b - height_a).abs();
    let pitch_a = median_pitch(&runs_a);
    let pitch_b = median_pitch(&runs_b);
    let (pitch_ratio, pitch_delta) = match (pitch_a, pitch_b) {
        (Some(p0), Some(p1)) if p0 > 0.0 => ((p1 / p0).clamp(0.5, 2.0), (p1 - p0).abs()),
        _ => (1.0, 0.0),
    };

    let ext_a = horizontal_extent(a, aw, ah, x0, x1, y0, y1);
    let ext_b = horizontal_extent(b, bw, bh, x0, x1, y0, y1);
    // A glyph face that is missing takes a different geometry path; the sweep
    // has only DejaVu faces installed, so geometry alone cannot show a
    // fallback. Same-position bands with high-contrast edges are rasterisation
    // differences (FreeType hinting vs fontdue outlines), not another face.
    let class = if runs_a.is_empty() || runs_b.is_empty() {
        "text-rasterisation"
    } else if runs_a.len() == runs_b.len()
        && ((height_ratio - 1.0).abs() > 0.12 && height_delta >= 4.0
            || (pitch_ratio - 1.0).abs() > 0.08 && pitch_delta >= 2.0)
    {
        "genuine-size-mismatch"
    } else if runs_a.len() != runs_b.len() {
        "line-wrap-breakpoint"
    } else if let (Some((la, ra)), Some((lb, rb))) = (ext_a, ext_b) {
        let span_a = (ra - la).max(1) as f32;
        let span_diff = (rb as f32 - lb as f32) - span_a;
        let left_diff = lb as f32 - la as f32;
        // A moved left edge with the same span is a block offset, already
        // caught before this point. A width change shows up at the right edge.
        if span_diff.abs() >= 4.0 || (span_diff.abs() >= 3.0 && left_diff.abs() <= 1.0) {
            "advance-width"
        } else {
            "text-rasterisation"
        }
    } else if hard_ratio > 0.35 {
        "font-fallback"
    } else {
        "text-rasterisation"
    };
    if std::env::var_os("DIFF_CLASSES_DEBUG").is_some() {
        eprintln!(
            "y={y0}-{y1} x={x0}-{x1} runs={}/{} h={:.1}/{:.1} pitch={:.1}/{:.1} ext={ext_a:?}/{ext_b:?} hard={hard_ratio:.2} => {class}",
            runs_a.len(),
            runs_b.len(),
            height_a,
            height_b,
            pitch_a.unwrap_or(0.0),
            pitch_b.unwrap_or(0.0),
        );
    }
    class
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
        let mut hard = 0usize;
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
                    if dc > 80 {
                        hard += 1;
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
            classify_text(
                &a,
                aw,
                ah,
                &b,
                bw,
                bh,
                bx0,
                bx1,
                y0,
                y1,
                hard as f32 / count as f32,
            )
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
