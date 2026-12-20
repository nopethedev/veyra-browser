//! Incremental reflow must match a fresh full layout exactly for fixed-height
//! in-place height changes (absolute and in-flow), and transform changes must
//! stay on the full-layout path. The fixture exercises all cases in one page
//! with a geometry read after each case, then this test compares boxes,
//! metrics, scroll sizes, text runs and pixels against full layout on every
//! tick.

use std::path::PathBuf;

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn load_fixture() -> Page {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/fixed_height_bench.html");
    let url = format!("file://{}#manual", path.display());
    let mut page = Page::load(
        &url,
        LoadOptions {
            viewport: Size::new(1024.0, 768.0),
            scripts: true,
            max_script_bytes: 1_000_000,
            ..LoadOptions::default()
        },
    );
    page.pump();
    page
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

#[test]
fn fixed_height_and_transform_ticks_match_full_layout_exactly() {
    let mut page = load_fixture();
    assert_eq!(eval(&mut page, "String(window.__rounds)"), "0");
    for tick in 1..=15 {
        let h = eval(&mut page, "String(window.__tick())");
        assert!(!h.is_empty() && h != "NaN", "tick {tick}: bad geometry read {h}");
        // Paint once to bring the page layout in sync, then assert the
        // incremental tree is bit-for-bit identical to a fresh full layout.
        page.paint();
        let check = page.box_check();
        assert!(
            check.contains("boxes_diff=0")
                && check.contains("table_diff=0")
                && check.contains("metrics_diff=0")
                && check.contains("text_diff=0")
                && check.contains("image_diff=0")
                && check.contains("content_diff=0")
                && check.contains("exact_diff=0"),
            "tick {tick}: incremental layout differs from full layout: {check}"
        );
        let incremental = page.paint().pixels.clone();
        page.invalidate_paint();
        let full = page.paint().pixels.clone();
        assert_eq!(
            incremental.len(),
            full.len(),
            "tick {tick}: canvas size changed between incremental and full paint"
        );
        if incremental != full {
            let mut count = 0usize;
            let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
            let mut first = None;
            let w = 1024usize;
            for (i, (a, b)) in incremental.chunks_exact(4).zip(full.chunks_exact(4)).enumerate() {
                if a != b {
                    count += 1;
                    let (x, y) = (i % w, i / w);
                    x0 = x0.min(x); y0 = y0.min(y); x1 = x1.max(x); y1 = y1.max(y);
                    if first.is_none() { first = Some((x, y, a.to_vec(), b.to_vec())); }
                }
            }
            let f = first.unwrap();
            panic!(
                "tick {tick}: {count} pixels differ, bbox=({x0},{y0})-({x1},{y1}), first=({},{}) inc={:?} full={:?}",
                f.0, f.1, f.2, f.3
            );
        }
    }
    assert_eq!(eval(&mut page, "String(window.__done)"), "true");
    let final_check = page.box_check();
    assert!(final_check.contains("exact_diff=0"), "final: {final_check}");
}
