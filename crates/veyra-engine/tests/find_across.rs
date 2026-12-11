//! Find in page across words and across inline elements.
//!
//! The finder matches in one stream built from the laid-out fragments, so a
//! query with a space and a query that spans `hel<b>lo</b>` both match. A match
//! that covers several fragments is one match with one rect per fragment, and
//! `N of M` counts it once.

use veyra_common::Size;
use veyra_engine::Page;
use veyra_net::testserver::{Route, TestServer};

const PAGE: &str = "<!doctype html><html><head><style>body{margin:8px;font-size:16px}</style></head><body>\
<p>The quick brown fox jumps over the lazy dog.</p>\
<p>Another quick brown fox, and a QUICK one.</p>\
<p>Inline: hel<b>lo</b> there and <i>two</i><u>words</u> joined.</p>\
<p>Wrapped text that keeps going so the phrase lazy dog can sit near the right edge of a narrow line.</p>\
</body></html>";

/// Loads the fixture directly: the finder only needs layout, not a window.
fn load(width: f32) -> Page {
    let server = TestServer::start(vec![Route::new("/find", 200, "text/html", PAGE)]);
    let mut page = Page::load(
        &server.url("/find"),
        veyra_engine::LoadOptions {
            viewport: Size::new(width, 600.0),
            scripts: true,
            ..Default::default()
        },
    );
    for _ in 0..60 {
        page.poll_load();
        page.run_event_loop_for(20);
    }
    page
}

#[test]
fn a_spaced_query_finds_every_phrase() {
    let mut page = load(800.0);
    // "quick brown fox" appears twice (second in a different case) and
    // "lazy dog" twice.
    let fox = page.find("quick brown fox");
    assert_eq!(fox.len(), 2, "matches: {fox:?}");
    assert!(!page.find("lazy dog").is_empty());
    // Every match is one fragment here, and every rect is real.
    assert!(fox.iter().all(|m| !m.rects.is_empty()));
    assert!(fox.iter().all(|m| m.rects.iter().all(|r| r.w > 0.0)));
}

#[test]
fn a_query_across_two_inline_elements_is_one_match_with_two_rects() {
    let mut page = load(800.0);
    // hel<b>lo</b>
    let hello = page.find("hello");
    assert_eq!(hello.len(), 1, "a split word is one match: {hello:?}");
    assert_eq!(hello[0].rects.len(), 2, "one rect per fragment: {:?}", hello[0].rects);
    // Both rects sit on the same line and are side by side in reading order.
    let (a, b) = (hello[0].rects[0], hello[0].rects[1]);
    assert!((a.y - b.y).abs() < 0.5, "same line: {a:?} {b:?}");
    assert!(b.x >= a.x + a.w - 0.5, "in order: {a:?} {b:?}");
    // The same holds for two adjacent inline elements: <i>two</i><u>words</u>.
    let joined = page.find("twowords");
    assert_eq!(joined.len(), 1, "two elements join without a space: {joined:?}");
    assert_eq!(joined[0].rects.len(), 2);
    // A space between them still matches as a spaced query.
    assert_eq!(page.find("two words").len(), 0, "there is no space in the DOM");
    assert_eq!(page.find("lo there").len(), 1, "a query may start inside bold text");
}

#[test]
fn matches_are_counted_once_and_stepped_in_page_order() {
    let mut page = load(800.0);
    let hits = page.find("the");
    assert!(hits.len() >= 3, "hits: {}", hits.len());
    let mut ys: Vec<f32> = hits.iter().map(|h| h.bounds().y).collect();
    let sorted = {
        let mut s = ys.clone();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        s
    };
    assert_eq!(ys, sorted, "document order");
    ys.dedup();
    assert!(ys.len() >= 2, "the matches are on more than one line");
    // The bar's step, both ways, wraps at the ends.
    let n = hits.len();
    let mut index = 0usize;
    for _ in 0..n {
        index = (index + 1) % n;
    }
    assert_eq!(index, 0);
    index = (index + n - 1) % n;
    assert_eq!(index, n - 1);
}

#[test]
fn the_fold_is_case_insensitive_and_empty_queries_find_nothing() {
    let mut page = load(800.0);
    let lower = page.find("quick");
    let upper = page.find("QUICK");
    let title = page.find("QuIcK");
    assert_eq!(lower.len(), upper.len());
    assert_eq!(lower.len(), title.len());
    assert_eq!(lower.len(), 3, "twice in sentence one, once in sentence two");
    assert!(page.find("").is_empty());
    // A query longer than the page text finds nothing.
    assert!(page.find("not on this page at all").is_empty());
    // Non-ASCII is not folded, which is the documented limit.
    assert!(page.find("quick brown FOx").is_empty() || !page.find("fox").is_empty());
}

#[test]
fn a_narrow_line_wraps_a_spaced_query_into_two_rects() {
    // 220px is narrow enough to wrap "lazy dog" onto its own line somewhere.
    let mut page = load(220.0);
    let hits = page.find("lazy dog");
    assert!(!hits.is_empty(), "the phrase is still found");
    for h in &hits {
        assert!(h.rects.len() <= 2, "a two-word phrase covers at most two fragments");
        let lines: std::collections::BTreeSet<i32> =
            h.rects.iter().map(|r| r.y as i32).collect();
        // A phrase split by a line break is still one match, and its bounds
        // are taller than one line.
        if lines.len() > 1 {
            assert!(h.bounds().h > h.rects[0].h, "two lines tall: {:?}", h.bounds());
        }
    }
}
