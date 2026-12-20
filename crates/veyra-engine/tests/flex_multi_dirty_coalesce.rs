//! Two dirty roots under the same flex ancestor must be laid out once, not
//! once per promoted group, and the result must equal a fresh full layout.

use std::path::PathBuf;

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn page_named(name: &str) -> Page {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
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

fn page() -> Page {
    page_named("flex_multi_dirty_coalesce.html")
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

fn flush_stats(page: &Page) -> (u64, u64) {
    let s = page.state.borrow();
    let tree = &s.flush_tree.as_ref().expect("flush tree").1;
    (tree.layout_frames, tree.boxes_laid)
}

#[test]
fn two_dirty_roots_promoted_to_same_flex_ancestor_lay_out_once_and_match_full() {
    let mut page = page();
    let y0 = eval(&mut page, "String(document.getElementById('tail').getBoundingClientRect().y)");
    assert_exact(&mut page, "initial");

    let (frames0, boxes0) = flush_stats(&page);
    let y = eval(&mut page, "window.__two()");
    let (frames1, boxes1) = flush_stats(&page);
    assert_ne!(y, y0, "tail must move when both flex items grow");
    assert_eq!(
        frames1 - frames0,
        1,
        "two dirty roots promoting to one flex ancestor must lay out once"
    );
    assert!(
        boxes1 - boxes0 < 30,
        "expected one small flex subtree layout, got {} boxes",
        boxes1 - boxes0
    );
    assert_exact(&mut page, "two dirty roots");

    // A same-height text change inside one flex item must stay on the inner
    // candidate and not promote to the whole flex container.
    let (frames_same0, boxes_same0) = flush_stats(&page);
    let ys = eval(&mut page, "window.__same()");
    let (frames_same1, boxes_same1) = flush_stats(&page);
    assert_eq!(ys, y, "same-height text change must not move the tail");
    assert_eq!(frames_same1 - frames_same0, 1, "same-height inner update lays out once");
    assert!(
        boxes_same1 - boxes_same0 <= 2,
        "same-height inner update must not reflow the flex container (laid {} boxes)",
        boxes_same1 - boxes_same0
    );
    assert_exact(&mut page, "same-height inner update");

    let (frames2, _) = flush_stats(&page);
    let y2 = eval(&mut page, "window.__twoBack()");
    let (frames3, _) = flush_stats(&page);
    assert_eq!(y2, y0, "tail position after both changes revert");
    assert_eq!(frames3 - frames2, 1, "revert must also coalesce to one layout");
    assert_exact(&mut page, "two dirty roots back");
}

#[test]
fn unchanged_transform_candidate_lays_out_incrementally_and_matches_full() {
    let mut page = page_named("transform_candidate_incremental.html");
    let y0 = eval(&mut page, "String(document.getElementById('tail').getBoundingClientRect().y)");
    assert_exact(&mut page, "transform initial");
    let s0 = page.state.borrow().flush_layout_full;
    let y = eval(&mut page, "window.__grow()");
    assert_ne!(y, y0, "tail must move when the transformed block grows");
    assert_eq!(page.state.borrow().flush_layout_full, s0, "unchanged transform fell back to full layout");
    assert_exact(&mut page, "transform grow");
    let y2 = eval(&mut page, "window.__shrink()");
    assert_eq!(y2, y0, "tail must return after shrink");
    assert_eq!(page.state.borrow().flush_layout_full, s0, "unchanged transform shrink fell back to full layout");
    assert_exact(&mut page, "transform shrink");
}

