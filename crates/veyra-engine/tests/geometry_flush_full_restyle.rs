//! A geometry read that triggers a full restyle (>256 dirty roots) must still
//! return exact sizes after layout-affecting changes, reflow only the nodes
//! whose computed style actually changed, and avoid a layout completely when
//! the full restyle changed paint-only properties.

use std::path::PathBuf;

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn load_fixture() -> Page {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/geometry_flush_full_restyle.html");
    let url = format!("file://{}", path.display());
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

fn assert_exact(page: &mut Page, label: &str) {
    page.paint();
    let check = page.box_check();
    assert!(
        check.contains("exact_diff=0")
            && check.contains("boxes_diff=0")
            && check.contains("metrics_diff=0")
            && check.contains("text_diff=0")
            && check.contains("content_diff=0"),
        "{label}: layout differs from full layout: {check}"
    );
}

#[test]
fn geometry_read_after_full_restyle_is_exact_and_skips_paint_only_layout() {
    let mut page = load_fixture();
    assert_eq!(eval(&mut page, "String(document.getElementById('box').clientWidth)"), "320");

    // 300 paint-only dirty roots plus one real fixed-height change force the
    // full cascade inside the geometry read; only #box needs to reflow.
    let before = {
        let s = page.state.borrow();
        (s.flush_layout_calls, s.flush_layout_full)
    };
    assert_eq!(eval(&mut page, "String(window.__mixed())"), "70");
    assert_exact(&mut page, "mixed resize");
    let after_resize = {
        let s = page.state.borrow();
        (s.flush_layout_calls, s.flush_layout_full)
    };
    assert!(
        after_resize.0 > before.0,
        "geometry read did not flush after a real style change"
    );
    assert!(
        after_resize.1 == before.1,
        "full restyle geometry read fell back to full layout: before={before:?} after={after_resize:?}"
    );

    assert_eq!(eval(&mut page, "String(window.__mixedBack())"), "40");
    assert_exact(&mut page, "mixed resize back");

    // A full restyle that only changes paint properties must not lay out.
    let before_paint_only = {
        let s = page.state.borrow();
        (s.flush_layout_calls, s.flush_layout_full)
    };
    assert_eq!(eval(&mut page, "String(window.__paintOnly())"), "320");
    let after_paint_only = {
        let s = page.state.borrow();
        (s.flush_layout_calls, s.flush_layout_full)
    };
    assert_eq!(
        before_paint_only, after_paint_only,
        "paint-only full restyle ran layout on a clientWidth read"
    );

    // A detached dirty root has no layout box; a read must not run layout.
    let before_detached = {
        let s = page.state.borrow();
        (s.flush_layout_calls, s.flush_layout_full)
    };
    assert_eq!(eval(&mut page, "String(window.__detachedRead())"), "320");
    let after_detached = {
        let s = page.state.borrow();
        (s.flush_layout_calls, s.flush_layout_full)
    };
    assert_eq!(
        before_detached, after_detached,
        "detached dirty root ran layout on a clientWidth read"
    );

    // A full restyle outside the read that changes no layout property must not
    // run layout when the geometry read arrives.
    page.state.borrow_mut().mark_dirty();
    let before_mark = {
        let s = page.state.borrow();
        (s.flush_layout_calls, s.flush_layout_full)
    };
    assert_eq!(eval(&mut page, "String(window.__markDirtyRead())"), "320");
    let after_mark = {
        let s = page.state.borrow();
        (s.flush_layout_calls, s.flush_layout_full)
    };
    assert_eq!(
        before_mark, after_mark,
        "paint-only full restyle outside the read ran layout"
    );
}
