//! `classList` changes restyle only as far as the loaded selectors can carry
//! the changed class (`StyleEngine::class_reach`). These pin the cases where a
//! narrower restyle would be wrong: sibling combinators, `:not()`/`:has()`
//! arguments, descendant selectors and inherited values.

use veyra_engine::{LoadOptions, Page};

fn page_with(name: &str, html: &str) -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-class-inval-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.html"));
    std::fs::write(&path, html).unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page
}

/// Changes classes, lets the page rebuild, then reads computed colors.
fn colors_after(page: &mut Page, change: &str, ids: &[&str]) -> Vec<String> {
    page.paint();
    page.js.eval_script(change).expect("change failed");
    page.pump();
    page.paint();
    ids.iter()
        .map(|id| {
            let v = page
                .js
                .eval_script(&format!("getComputedStyle(document.getElementById('{id}')).color"))
                .expect("read failed");
            page.js.to_string(&v).unwrap()
        })
        .collect()
}

const RED: &str = "rgb(255, 0, 0)";
const GREEN: &str = "rgb(0, 128, 0)";

#[test]
fn sibling_combinator_restyles_the_following_sibling() {
    let mut page = page_with(
        "sibling",
        "<style>p{color:red}.on + p{color:green}</style><div><p id=a>a</p><p id=b>b</p></div>",
    );
    let got = colors_after(&mut page, "document.getElementById('a').classList.add('on')", &["a", "b"]);
    assert_eq!(got, [RED, GREEN]);
}

#[test]
fn descendant_selector_restyles_the_subtree() {
    let mut page = page_with(
        "descendant",
        "<style>span{color:red}.on span{color:green}</style><div id=d><p><span id=s>x</span></p></div>",
    );
    let got = colors_after(&mut page, "document.getElementById('d').classList.add('on')", &["s"]);
    assert_eq!(got, [GREEN]);
}

#[test]
fn subject_class_reaches_descendants_through_inheritance() {
    let mut page = page_with(
        "inherit",
        "<style>body{color:red}.on{color:green}</style><body><div><p id=p>x</p></div></body>",
    );
    let got = colors_after(&mut page, "document.body.classList.toggle('on')", &["p"]);
    assert_eq!(got, [GREEN]);
}

#[test]
fn class_inside_not_is_tested_on_the_element() {
    let mut page = page_with(
        "not",
        "<style>.t{color:green}.t:not(.off){color:red}</style><p id=p class='t'>x</p>",
    );
    let got = colors_after(&mut page, "document.getElementById('p').classList.add('off')", &["p"]);
    assert_eq!(got, [GREEN]);
}

#[test]
fn class_inside_has_restyles_the_parent() {
    let mut page = page_with(
        "has",
        "<style>div{color:red}div:has(> .on){color:green}</style><div id=d><p id=p>x</p></div>",
    );
    let got = colors_after(&mut page, "document.getElementById('p').classList.add('on')", &["d"]);
    assert_eq!(got, [GREEN]);
}

#[test]
fn unused_class_changes_nothing_and_later_rules_still_apply() {
    let mut page = page_with(
        "unused",
        "<style>p{color:red}</style><p id=p>x</p>",
    );
    let got = colors_after(&mut page, "document.getElementById('p').classList.add('nobody-uses-this')", &["p"]);
    assert_eq!(got, [RED]);
    // A sheet added afterwards that does use the class must take effect.
    let got = colors_after(
        &mut page,
        "const s=document.createElement('style');s.textContent='.later{color:green}';document.head.appendChild(s);\
         document.getElementById('p').classList.add('later')",
        &["p"],
    );
    assert_eq!(got, [GREEN]);
}

#[test]
fn first_class_on_an_element_reaches_not_class_attribute_selectors() {
    let mut page = page_with(
        "attr",
        "<style>p:not([class]){color:red}p{color:green}</style><p id=p>x</p>",
    );
    let got = colors_after(&mut page, "document.getElementById('p').classList.add('x')", &["p"]);
    assert_eq!(got, [GREEN]);
}
