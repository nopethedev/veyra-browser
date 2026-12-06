//! Compare two screenshots and write a contact sheet of where they differ.
//!
//!   cargo run --release -p veyra-paint --example shotdiff -- \
//!       chrome.png veyra.png artifacts/out-prefix [--pad] [--no-contact]
//!
//! `--pad` fills the shorter image with white to the larger dimensions so a
//! full-page capture whose document height differs can still be compared.
//! `--no-contact` skips the (potentially huge) contact sheet.
//!
//! Prints one line per ranked region and writes `<prefix>-contact.png`:
//! Chromium, Veyra, and an amplified difference image side by side, with the
//! worst regions outlined in red. Regions come from 32x32 cells whose pixels
//! differ by more than a small antialiasing tolerance; neighbouring cells are
//! merged and the clusters are ranked by the number of differing pixels.
//!
//! This is deliberately a picture tool, not a test: it highlights what a human
//! eye should look at, and exits nonzero only when the two inputs cannot be
//! compared at all (different sizes, unreadable file).
use std::path::Path;

use veyra_common::{Color, Rect};
use veyra_paint::Canvas;

const CELL: usize = 32;
/// A channel difference above this is visible, not just rounding.
const TOLERANCE: u8 = 24;

fn load(path: &str) -> (usize, usize, Vec<u8>) {
    let image = image::open(path)
        .unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
        .to_rgba8();
    let (w, h) = image.dimensions();
    (w as usize, h as usize, image.into_raw())
}

#[derive(Clone)]
struct Region {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    pixels: usize,
    worst: u8,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let pad = args.iter().any(|a| a == "--pad");
    let contact = !args.iter().any(|a| a == "--no-contact");
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if positional.len() < 3 {
        eprintln!("usage: shotdiff <a.png> <b.png> <out-prefix> [--pad] [--no-contact]");
        std::process::exit(2);
    }
    let (aw, ah, mut a) = load(positional[0]);
    let (bw, bh, mut b) = load(positional[1]);
    if (aw, ah) != (bw, bh) && !pad {
        eprintln!(
            "different sizes: {} is {}x{}, {} is {}x{}",
            positional[0], aw, ah, positional[1], bw, bh
        );
        std::process::exit(1);
    }
    let (w, h) = (aw.max(bw), ah.max(bh));
    if (aw, ah) != (w, h) {
        a = pad_image(&a, aw, ah, w, h);
    }
    if (bw, bh) != (w, h) {
        b = pad_image(&b, bw, bh, w, h);
    }
    let gw = (w + CELL - 1) / CELL;
    let gh = (h + CELL - 1) / CELL;
    let mut counts = vec![0u32; gw * gh];
    let mut total = 0usize;
    let mut canvas = Canvas::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 4;
            let delta = (0..3)
                .map(|k| a[i + k].abs_diff(b[i + k]))
                .max()
                .unwrap_or(0);
            if delta > TOLERANCE {
                counts[(y / CELL) * gw + x / CELL] += 1;
                total += 1;
            }
            // Difference image: white where equal, red where different.
            let v = 255u8.saturating_sub(delta.saturating_mul(3));
            canvas.pixels[i..i + 4].copy_from_slice(&[255, v, v, 255]);
        }
    }

    // Merge neighbouring cells into regions by flood fill over the selected
    // cells. A region is only worth reporting if it has real area behind it.
    let min_cell = (CELL * CELL / 16) as u32;
    let mut seen = vec![false; gw * gh];
    let mut regions: Vec<Region> = Vec::new();
    for cy in 0..gh {
        for cx in 0..gw {
            let start = cy * gw + cx;
            if seen[start] || counts[start] < min_cell {
                continue;
            }
            let mut queue = vec![(cx, cy)];
            seen[start] = true;
            let (mut x0, mut y0, mut x1, mut y1) = (cx, cy, cx, cy);
            let mut pixels = 0usize;
            while let Some((x, y)) = queue.pop() {
                pixels += counts[y * gw + x] as usize;
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
                for (nx, ny) in [
                    (x.wrapping_sub(1), y),
                    (x + 1, y),
                    (x, y.wrapping_sub(1)),
                    (x, y + 1),
                ] {
                    if nx < gw && ny < gh {
                        let at = ny * gw + nx;
                        if !seen[at] && counts[at] >= min_cell {
                            seen[at] = true;
                            queue.push((nx, ny));
                        }
                    }
                }
            }
            let rx = x0 * CELL;
            let ry = y0 * CELL;
            let rw = ((x1 + 1) * CELL).min(w) - rx;
            let rh = ((y1 + 1) * CELL).min(h) - ry;
            let mut worst = 0u8;
            for y in ry..ry + rh {
                for x in rx..rx + rw {
                    let i = (y * w + x) * 4;
                    worst = worst.max((0..3).map(|k| a[i + k].abs_diff(b[i + k])).max().unwrap_or(0));
                }
            }
            regions.push(Region { x: rx, y: ry, w: rw, h: rh, pixels, worst });
        }
    }
    regions.sort_by(|p, q| q.pixels.cmp(&p.pixels));
    regions.truncate(12);

    println!(
        "{} vs {}: {}x{}, {:.2}% of pixels differ by more than {TOLERANCE}",
        positional[0],
        positional[1],
        w,
        h,
        total as f64 * 100.0 / (w * h).max(1) as f64
    );
    for (rank, r) in regions.iter().enumerate() {
        println!(
            "  #{:<2} x={:<5} y={:<5} w={:<4} h={:<4} pixels={:<6} worst_delta={}",
            rank + 1,
            r.x,
            r.y,
            r.w,
            r.h,
            r.pixels,
            r.worst
        );
    }

    if contact {
        // Contact sheet: Chromium | Veyra | difference, with the regions boxed.
        let gap = 8usize;
        let sheet_w = w * 3 + gap * 2;
        let mut sheet = Canvas::new(sheet_w, h);
        sheet.fill(Color::rgb(32, 32, 32));
        blit(&mut sheet, &a, w, h, 0, 0);
        blit(&mut sheet, &b, w, h, w + gap, 0);
        blit(&mut sheet, &canvas.pixels, w, h, (w + gap) * 2, 0);
        let red = Color::rgb(255, 48, 48);
        for r in &regions {
            for (x, y) in [(0, 0), (w + gap, 0), ((w + gap) * 2, 0)] {
                outline(&mut sheet, Rect::new(x as f32 + r.x as f32, r.y as f32, r.w as f32, r.h as f32), red);
            }
        }
        let out = format!("{}-contact.png", positional[2]);
        sheet
            .save_png(Path::new(&out))
            .unwrap_or_else(|e| panic!("cannot write {out}: {e}"));
        println!("wrote {out}");
    }
}

fn pad_image(src: &[u8], sw: usize, sh: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![255u8; w * h * 4];
    for y in 0..h {
        if y >= sh {
            break;
        }
        let src_start = y * sw * 4;
        let dst_start = y * w * 4;
        out[dst_start..dst_start + sw * 4].copy_from_slice(&src[src_start..src_start + sw * 4]);
    }
    out
}

fn blit(dst: &mut Canvas, src: &[u8], sw: usize, sh: usize, dx: usize, dy: usize) {
    for y in 0..sh {
        let src_start = y * sw * 4;
        let dst_start = ((dy + y) * dst.width + dx) * 4;
        dst.pixels[dst_start..dst_start + sw * 4]
            .copy_from_slice(&src[src_start..src_start + sw * 4]);
    }
}

fn outline(canvas: &mut Canvas, rect: Rect, color: Color) {
    let clip = canvas.bounds();
    canvas.fill_rect(Rect::new(rect.x, rect.y, rect.w, 2.0), color, clip);
    canvas.fill_rect(Rect::new(rect.x, rect.y + rect.h - 2.0, rect.w, 2.0), color, clip);
    canvas.fill_rect(Rect::new(rect.x, rect.y, 2.0, rect.h), color, clip);
    canvas.fill_rect(Rect::new(rect.x + rect.w - 2.0, rect.y, 2.0, rect.h), color, clip);
}
