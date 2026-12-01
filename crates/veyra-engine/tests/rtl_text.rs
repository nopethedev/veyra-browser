//! Right-to-left text: words are placed from the line's right edge and Arabic
//! letters are shaped into their joined forms.

use veyra_engine::{LoadOptions, Page};

fn page() -> Page {
    Page::load("veyra://newtab", LoadOptions::default())
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

#[test]
fn right_to_left_words_are_placed_from_the_right() {
    // Arabic words in a left-to-right paragraph keep their own order: the first
    // logical word sits furthest right and the line reads right to left.
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML = '<div id="p" style="width:200px;font:16px/20px sans-serif"><span>مرحبا</span> <span>بالعالم</span></div>';
            const p = document.getElementById('p');
            const spans = Array.from(document.querySelectorAll('#p span'));
            const xs = spans.map((s) => Math.round(s.getBoundingClientRect().x));
            return JSON.stringify([xs[0] > xs[1], Math.round(p.getBoundingClientRect().height)]);
        })();
        "#,
    );
    assert_eq!(out, "[true,20]");
}
