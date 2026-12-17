//! Regression fixtures for layout blockers found by the real-page sweep.
//!
//! Each fixture is a small page under `tests/fixtures` whose expected geometry
//! was read from Chromium at the same viewport.

use veyra_engine::{LoadOptions, Page};

fn fixture(name: &str) -> Page {
    let path = format!(
        "{}/../../tests/fixtures/{}",
        env!("CARGO_MANIFEST_DIR"),
        name
    );
    let mut page = Page::load(&format!("file://{path}"), LoadOptions::default());
    page.pump();
    page
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

#[test]
fn flex_automatic_minimum_is_capped_by_max_width() {
    let mut page = fixture("flex-max-width.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const row = document.getElementById('row');
            const main = document.getElementById('main');
            const side = document.getElementById('side');
            const r = row.getBoundingClientRect();
            const m = main.getBoundingClientRect();
            const s = side.getBoundingClientRect();
            return JSON.stringify([r.width, m.width, s.x, s.width]);
        })();
        "#,
    );
    // Chromium: 960px row, 720px main, sidebar at 720px and 240px wide.
    assert_eq!(out, "[960,720,720,240]", "flex max-width floor");
}

#[test]
fn legacy_grid_gap_aliases_size_tracks_and_spacing() {
    let mut page = fixture("grid-legacy-gap.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const list = document.getElementById('list');
            const a = document.getElementById('a').getBoundingClientRect();
            const b = document.getElementById('b').getBoundingClientRect();
            const c = document.getElementById('c').getBoundingClientRect();
            const cs = getComputedStyle(list);
            return JSON.stringify([
                cs.rowGap, cs.columnGap,
                Math.round(a.width), Math.round(a.x),
                Math.round(b.x), Math.round(b.y),
                Math.round(c.x), Math.round(c.y),
            ]);
        })();
        "#,
    );
    // Two 434px tracks with a 32px column gap; the third item wraps below the
    // 20px row gap (Chromium's boxes for the same markup).
    assert_eq!(
        out,
        r#"["20px","32px",434,0,466,0,0,40]"#,
        "legacy grid-gap"
    );
}

#[test]
fn inline_anchor_holding_a_block_child_keeps_its_bottom_margin() {
    let mut page = fixture("inline-block-container.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const figure = document.getElementById('figure').getBoundingClientRect();
            const anchor = document.getElementById('anchor').getBoundingClientRect();
            const image = document.getElementById('image').getBoundingClientRect();
            return JSON.stringify([
                Math.round(figure.height),
                Math.round(anchor.height),
                Math.round(image.height),
            ]);
        })();
        "#,
    );
    // Chromium: figure 226 = 200px image + the anchor's 26px bottom margin;
    // the anchor and image boxes themselves are 200px tall.
    assert_eq!(out, "[226,200,200]", "inline block container margin");
}

#[test]
fn finite_animation_runs_on_the_clock_and_fills_forward() {
    let mut page = fixture("animation-final-state.html");
    let start = eval(
        &mut page,
        r#"
        (function () {
            return JSON.stringify([
                Math.round(parseFloat(getComputedStyle(document.getElementById('box')).opacity) * 100),
                Math.round(parseFloat(getComputedStyle(document.getElementById('spin')).opacity) * 100),
            ]);
        })();
        "#,
    );
    let nums: Vec<f64> = start
        .trim_matches(&['[', ']'][..])
        .split(',')
        .map(|s| s.trim().parse().unwrap_or(-1.0))
        .collect();
    assert!((0.0..=15.0).contains(&nums[0]), "finite fade starts at from: {start}");
    assert!((19.0..=35.0).contains(&nums[1]), "infinite spinner starts at from: {start}");
    page.run_event_loop_for(700);
    let end = eval(
        &mut page,
        r#"
        (function () {
            return JSON.stringify([
                Math.round(parseFloat(getComputedStyle(document.getElementById('box')).opacity) * 100),
                Math.round(parseFloat(getComputedStyle(document.getElementById('spin')).opacity) * 100),
            ]);
        })();
        "#,
    );
    let nums: Vec<f64> = end
        .trim_matches(&['[', ']'][..])
        .split(',')
        .map(|s| s.trim().parse().unwrap_or(-1.0))
        .collect();
    assert_eq!(nums[0], 100.0, "forwards fill holds final keyframe: {end}");
    assert!(nums[1] > 50.0, "infinite animation advanced with the clock: {end}");
}

#[test]
fn image_width_percentage_attribute_is_resolved_against_the_container() {
    let mut page = fixture("img-width-percent.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = document.getElementById('pic').getBoundingClientRect();
            return JSON.stringify([Math.round(r.width), Math.round(r.height)]);
        })();
        "#,
    );
    // 20% of the 400px containing block, and the square intrinsic ratio.
    assert_eq!(out, "[80,80]", "image width attribute percentage");
}

#[test]
fn normal_line_height_uses_integer_font_metrics() {
    let mut page = fixture("line-height-normal.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const h = (id) => Math.round(document.getElementById(id).getBoundingClientRect().height * 10) / 10;
            return JSON.stringify([h('normal'), h('explicit'), h('serif-normal')]);
        })();
        "#,
    );
    // DejaVu Sans 16px: ceil(14.85) + ceil(3.77) = 19; an explicit 1.2 is
    // computed as 19.2 (19.1875 after the 1/64px truncation, rounded to one
    // decimal here); DejaVu Serif 100px: 93 + 24 = 117.
    assert_eq!(out, "[19,19.2,117]", "normal line height");
}
