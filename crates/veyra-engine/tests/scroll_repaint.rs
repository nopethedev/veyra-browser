//! Scrolling reuses the previously painted frame and repaints only the band
//! that scrolled into view. That is only allowed to save work, never to change
//! pixels: every step must match a full repaint of the same document at the
//! same scroll offset.

use std::path::PathBuf;

use veyra_common::{Point, Size};
use veyra_engine::{LoadOptions, Page};

fn fixture(name: &str, html: &str) -> String {
    let mut path = PathBuf::from(std::env::temp_dir());
    path.push(format!("veyra-scroll-{name}.html"));
    std::fs::write(&path, html).expect("fixture");
    format!("file://{}", path.display())
}

fn cards(count: usize) -> String {
    let mut out = String::new();
    for i in 0..count {
        out.push_str(&format!(
            "<div class=\"card\" id=\"c{i}\"><h3>Card {i}</h3>\
             <p>Body text for card {i} that wraps onto more than one line in \
             the column so layout and text painting both do real work.</p>\
             <span class=\"tag\">tag{}</span></div>",
            i % 7
        ));
    }
    out
}

fn load(name: &str, html: &str) -> Page {
    let url = fixture(name, html);
    let mut page = Page::load(
        &url,
        LoadOptions {
            viewport: Size::new(1000.0, 700.0),
            scripts: true,
            max_script_bytes: 1_000_000,
        },
    );
    page.pump();
    page
}

/// Captures the incrementally painted frame, forces a full repaint and reports
/// the first pixel that differs.
fn compare(page: &mut Page, label: &str) {
    let incremental = page.paint().pixels.clone();
    page.invalidate_paint();
    let full = page.paint().pixels.clone();
    assert_eq!(
        incremental.len(),
        full.len(),
        "{label}: canvas size changed between incremental and full paint"
    );
    if let Some(pos) = incremental.iter().zip(full.iter()).position(|(a, b)| a != b) {
        let pixel = pos / 4;
        let (x, y) = (pixel % 1000, pixel / 1000);
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                let (px, py) = ((x as i32 + dx) as usize, (y as i32 + dy) as usize);
                if px >= 1000 || py >= 700 { continue; }
                let i = (py * 1000 + px) * 4;
                eprintln!("  ({px},{py}) inc={:?} full={:?}", &incremental[i..i+4], &full[i..i+4]);
            }
        }
        let at = pos - pos % 4;
        panic!(
            "{label}: pixel ({x},{y}) differs: incremental {:?} vs full {:?}",
            &incremental[at..at + 4],
            &full[at..at + 4]
        );
    }
}

fn scroll_through(page: &mut Page, steps: &[(f32, f32)], label: &str) {
    for (i, (x, y)) in steps.iter().enumerate() {
        page.set_scroll(Point::new(*x, *y));
        compare(page, &format!("{label} step {i} -> ({x},{y})"));
    }
}

#[test]
fn scroll_repaint_matches_a_full_repaint() {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
         body{{margin:0;font-family:system-ui;font-size:14px;background:#eef1f5}}\
         .grid{{display:grid;grid-template-columns:repeat(3,1fr);gap:14px;padding:18px}}\
         .card{{background:#fff;border:1px solid #d4d8de;border-radius:10px;padding:12px}}\
         .card h3{{margin:0 0 6px;font-size:15px}} .card p{{margin:0;color:#445}}\
         .tag{{display:inline-block;margin-top:8px;padding:2px 8px;border-radius:10px;\
         background:#e8ecff;color:#334;font-size:11px}}\
         .hero{{height:120px;background:linear-gradient(120deg,#123,#8ab)}}\
         </style></head><body><div class=\"hero\"></div>\
         <div class=\"grid\">{}</div></body></html>",
        cards(60)
    );
    let mut page = load("plain", &html);
    let steps: Vec<(f32, f32)> = vec![
        (0.0, 60.0),
        (0.0, 180.0),
        (0.0, 300.0),
        (0.0, 300.0),
        (0.0, 900.0),
        (0.0, 540.0),
        (0.0, 0.0),
        (0.0, 47.0),
        (0.0, 411.0),
        (0.0, 1000.0),
        (0.0, 2000.0),
    ];
    scroll_through(&mut page, &steps, "plain");
}

#[test]
fn scroll_repaint_matches_a_full_repaint_with_shadows_and_fixed_boxes() {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
         body{{margin:0;font-family:system-ui;font-size:14px;background:#fff}}\
         header{{position:fixed;top:0;left:0;right:0;height:52px;background:rgba(17,20,26,.86);\
         color:#fff;padding:16px 22px;box-shadow:0 8px 24px rgba(0,0,0,.35);z-index:5}}\
         footer{{position:fixed;bottom:0;left:0;right:0;height:38px;background:rgba(240,242,246,.9);\
         border-top:1px solid #ccd;padding:10px 22px;z-index:5}}\
         main{{padding:70px 18px 60px}}\
         .card{{background:#fff;border:1px solid #ddd;border-radius:12px;padding:12px;\
         margin-bottom:14px;box-shadow:0 10px 30px rgba(20,30,50,.18)}}\
         .glow{{box-shadow:0 0 90px 40px rgba(80,140,255,.25)}}\
         .nested{{height:120px;overflow:auto;border:1px solid #ccd;border-radius:8px}}\
         .nested div{{height:40px;border-bottom:1px solid #eef}}\
         </style></head><body><header>Fixed header</header><main>{}\
         <div class=\"nested\">{}</div></main><footer>Fixed footer</footer></body></html>",
        cards(40),
        "<div>nested row</div>".repeat(20)
    );
    let mut page = load("fixed", &html);
    let steps: Vec<(f32, f32)> = vec![
        (0.0, 80.0),
        (0.0, 90.0),
        (0.0, 250.0),
        (0.0, 260.0),
        (0.0, 1200.0),
        (0.0, 40.0),
        (0.0, 100.0),
        (0.0, 1000.0),
    ];
    scroll_through(&mut page, &steps, "fixed");
}

#[test]
fn scroll_repaint_matches_a_full_repaint_horizontally() {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
         body{{margin:0;font-family:system-ui;font-size:14px;background:#fafbfc}}\
         .wide{{width:2400px;display:flex;gap:12px;padding:16px}}\
         .card{{width:280px;flex:none;background:#fff;border:1px solid #dde;border-radius:8px;\
         padding:12px;box-shadow:0 4px 12px rgba(0,0,0,.12)}}\
         </style></head><body><div class=\"wide\">{}</div></body></html>",
        cards(30)
    );
    let mut page = load("wide", &html);
    let steps: Vec<(f32, f32)> = vec![
        (40.0, 0.0),
        (120.0, 30.0),
        (121.0, 31.0),
        (300.0, 30.0),
        (90.0, 0.0),
        (0.0, 0.0),
    ];
    scroll_through(&mut page, &steps, "wide");
}

#[test]
fn scroll_repaint_matches_a_full_repaint_on_a_data_image() {
    // 3x2 red PNG, so an image actually reaches the canvas.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAYAAACddGYaAAAAFUlEQVR4nGP8z8Dwn4GBgYGRgQEADRsCAaHQ0dUAAAAASUVORK5CYII=";
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
         body{{margin:0;background:#fff;font-family:system-ui}}\
         img{{display:block;width:120px;height:80px;image-rendering:pixelated}}\
         .row{{padding:10px;border-bottom:1px solid #eee}}\
         </style></head><body>{}<div style=\"height:900px\"></div></body></html>",
        format!("<div class=\"row\"><img src=\"data:image/png;base64,{png}\"></div>").repeat(6)
    );
    let mut page = load("image", &html);
    let steps: Vec<(f32, f32)> = vec![(0.0, 55.0), (0.0, 110.0), (0.0, 30.0)];
    scroll_through(&mut page, &steps, "image");
}

/// The scroll fast path copies pixels, which is only valid when painting the
/// same document at a different offset produces the same pixels. This pins
/// that invariant down on its own: a clip or a primitive that leaks into
/// anti-aliasing shows up here as a diff, without involving the blit at all.
#[test]
fn full_repaint_is_scroll_invariant() {
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
         body{{margin:0;font-family:system-ui;font-size:14px;background:#eef1f5}}\
         .grid{{display:grid;grid-template-columns:repeat(3,1fr);gap:14px;padding:18px}}\
         .card{{background:#fff;border:1px solid #d4d8de;border-radius:10px;padding:12px}}\
         </style></head><body><div class=\"grid\">{}</div></body></html>",
        cards(60)
    );
    let mut page = load("debug", &html);
    page.set_scroll(Point::new(0.0, 0.0));
    let a = page.paint().pixels.clone();
    page.set_scroll(Point::new(0.0, 10.0));
    page.invalidate_paint();
    let b = page.paint().pixels.clone();
    let mut diffs = 0;
    for y in 0..660usize {
        for x in 0..1000usize {
            let (ai, bi) = ((y + 10) * 1000 * 4 + x * 4, y * 1000 * 4 + x * 4);
            if a[ai..ai + 4] != b[bi..bi + 4] {
                if diffs == 0 {
                    println!(
                        "diff ({x},{y}): scrolled10={:?} scrolled0_at+10={:?}",
                        &b[bi..bi + 4],
                        &a[ai..ai + 4]
                    );
                }
                diffs += 1;
            }
        }
    }
    assert_eq!(diffs, 0, "painting is not translation-invariant");
}

#[test]
fn needs_paint_tracks_scrolling_and_document_changes() {
    let mut page = load("needs", "<!doctype html><style>body{height:2000px}</style><p>text</p>");
    page.paint();
    assert!(!page.needs_paint(), "freshly painted page should be idle");
    page.scroll_by(0.0, 40.0);
    assert!(page.needs_paint(), "a scroll offset changes the next frame");
    page.paint();
    assert!(!page.needs_paint());
    page.run_js("document.body.style.background = '#f00'").expect("mutation");
    assert!(page.needs_paint(), "a DOM change changes the next frame");
}
