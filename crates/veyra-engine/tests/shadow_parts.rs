//! `::part()` from the document stylesheet styles exposed parts inside a
//! shadow tree, and nothing else; shadow-scoped and unexposed content keeps its
//! own styles.
use std::time::Duration;

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

#[test]
fn document_part_rules_cross_the_shadow_boundary() {
    let url = format!(
        "file://{}/../../tests/fixtures/part.html",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut page = Page::load(
        &url,
        LoadOptions {
            viewport: Size::new(800.0, 600.0),
            scripts: true,
            max_script_bytes: 1_000_000,
            dpr: 1.0,
            storage_dir: None,
            extensions: Vec::new(),
            ..LoadOptions::default()
        },
    );
    page.pump_for(Duration::from_millis(150));
    page.rebuild();
    let out = page
        .run_js(
            "JSON.stringify({btn:getComputedStyle(window.btn).color,\
             label:getComputedStyle(window.label).color,\
             light:getComputedStyle(window.light).color,\
             btnText:window.btn.textContent})",
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["btn"], "rgb(11, 22, 33)", "{out}");
    assert_eq!(v["label"], "rgb(44, 55, 66)", "{out}");
    assert_eq!(v["light"], "rgb(1, 1, 1)", "document styles must not leak into the shadow tree: {out}");
    assert_eq!(v["btnText"], "Button");
}
